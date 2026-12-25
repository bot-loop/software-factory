//! 저널 쓰기 큐. 요청은 큐에 넣기만 하고 쓰기 스레드 하나가 모아서 적는다.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use journal::{JournalError, Record, Writer};

use crate::{projects, rss, Log};

const QUEUE: usize = 1024;
const FLUSH_EVERY: Duration = Duration::from_secs(1);
const FLUSH_ROWS: usize = 100;
/// 한 번에 적는 가장 많은 줄 수. `journal`의 트랜잭션 크기와 같다.
const MAX_ROWS: usize = 1000;

const PRUNE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const KEEP_MILLIS: i64 = 30 * 24 * 60 * 60 * 1000;

const WRITER_GONE: &str = "쓰기 스레드가 먼저 끝남";

struct Entry {
    project: String,
    record: Record,
}

/// 큐가 받지 않은 까닭.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    Full,
    Closing,
}

/// 쓰기 스레드가 부르는 저장소. 테스트가 느린 것과 실패하는 것으로 바꾼다.
trait Store: Send + 'static {
    fn append(&mut self, project: &str, records: &[Record]) -> Result<(), JournalError>;
    /// `before`(밀리초) 앞의 기록을 지운다. 프로젝트마다 실패한 것을 돌려준다.
    fn prune(&mut self, before: i64) -> Vec<(String, String)>;
}

/// 저널 파일. `prune`은 데몬이 적는 프로젝트만 본다. 남의 저널에 데몬의 표를 만들지 않기 위해서다.
struct Journals {
    projects_dir: PathBuf,
    owned: Vec<String>,
}

impl Store for Journals {
    fn append(&mut self, project: &str, records: &[Record]) -> Result<(), JournalError> {
        let path = projects::journal_path(&self.projects_dir, project);
        Writer::new(path).append(records).map(|_| ())
    }

    fn prune(&mut self, before: i64) -> Vec<(String, String)> {
        let found = match projects::find(&self.projects_dir) {
            Ok(found) => found,
            Err(e) => return vec![("projects_dir".to_string(), e.to_string())],
        };
        let mut failed = Vec::new();
        for p in found.into_iter().filter(|p| self.owned.contains(&p.name)) {
            let writer = Writer::new(p.journal);
            loop {
                match writer.prune(before, MAX_ROWS) {
                    Ok(gone) if gone < MAX_ROWS => break,
                    Ok(_) => {}
                    Err(e) => {
                        failed.push((p.name, e.to_string()));
                        break;
                    }
                }
            }
        }
        failed
    }
}

/// 데몬을 켠 뒤로 적지 못한 것의 수. 200으로 답한 기록이 저널에 없을 때 까닭을 찾는 자리다.
#[derive(Debug, Default)]
pub struct Status {
    queued: AtomicU64,
    dropped: AtomicU64,
    write_errors: AtomicU64,
    last_error: Mutex<Option<String>>,
}

impl Status {
    /// 받았지만 아직 적기를 마치지 않은 기록의 수.
    pub fn queued(&self) -> u64 {
        self.queued.load(Ordering::Relaxed)
    }

    /// 큐가 가득 차 받지 않은 기록의 수.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// 실패한 쓰기의 수. 버린 배치마다 하나다.
    pub fn write_errors(&self) -> u64 {
        self.write_errors.load(Ordering::Relaxed)
    }

    /// 가리지 않은 글이다. 밖으로 낼 때는 `Outgoing`을 거친다.
    pub fn last_error(&self) -> Option<String> {
        locked(&self.last_error).clone()
    }

    /// 같은 까닭이 이어지면 표준 오류에는 처음 한 번만 적는다.
    fn fail(&self, log: &Log, error: String) {
        self.write_errors.fetch_add(1, Ordering::Relaxed);
        let mut last = locked(&self.last_error);
        if last.as_ref() != Some(&error) {
            log.line(&format!("저널에 적지 못함: {error}"));
            *last = Some(error);
        }
    }
}

pub struct Recorder {
    /// 닫으면 `None`이다. 넣는 동안 잠그므로 닫은 뒤에 받았다고 답하는 기록이 없다.
    queue: Mutex<Option<SyncSender<Entry>>>,
    status: Arc<Status>,
    log: Log,
}

/// 쓰기 스레드. 기다리지 않고 버리면 큐에 남은 것을 잃는다.
#[must_use]
pub struct Worker(JoinHandle<()>);

impl Recorder {
    /// `owned`는 데몬이 적는 프로젝트의 이름이다.
    pub fn start(
        projects_dir: PathBuf,
        owned: Vec<String>,
        log: Log,
    ) -> std::io::Result<(Arc<Recorder>, Worker)> {
        let store = Journals {
            projects_dir,
            owned,
        };
        Recorder::with_store(store, log)
    }

    fn with_store(store: impl Store, log: Log) -> std::io::Result<(Arc<Recorder>, Worker)> {
        let (tx, rx) = sync_channel(QUEUE);
        let status = Arc::new(Status::default());
        let worker = {
            let (status, log) = (status.clone(), log.clone());
            thread::Builder::new()
                .name("journal-writer".to_string())
                .spawn(move || write_loop(&rx, store, &status, &log))?
        };
        let recorder = Recorder {
            queue: Mutex::new(Some(tx)),
            status,
            log,
        };
        Ok((Arc::new(recorder), Worker(worker)))
    }

    /// 기다리지 않는다. `Ok`는 큐에 넣었다는 뜻이고 저널에 적혔다는 뜻이 아니다.
    pub fn record(&self, project: &str, record: Record) -> Result<(), Rejected> {
        let queue = locked(&self.queue);
        let Some(sender) = queue.as_ref() else {
            return Err(Rejected::Closing);
        };
        let entry = Entry {
            project: project.to_string(),
            record,
        };
        // 넣은 뒤에 세면 쓰기 스레드가 먼저 빼서 0 아래로 내려갈 수 있다
        self.status.queued.fetch_add(1, Ordering::Relaxed);
        let sent = sender.try_send(entry);
        if sent.is_err() {
            self.status.queued.fetch_sub(1, Ordering::Relaxed);
        }
        match sent {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.status.dropped.fetch_add(1, Ordering::Relaxed);
                Err(Rejected::Full)
            }
            // 닫기 전에 받는 쪽이 사라졌으면 쓰기 스레드가 패닉한 것이다
            Err(TrySendError::Disconnected(_)) => {
                self.fail(WRITER_GONE);
                Err(Rejected::Closing)
            }
        }
    }

    /// 큐를 거치지 않고 난 기록 실패를 센다.
    pub fn fail(&self, error: &str) {
        self.status.fail(&self.log, error.to_string());
    }

    pub fn status(&self) -> Arc<Status> {
        self.status.clone()
    }

    /// 새 기록을 막고, 남은 것 뒤에 `last`를 적고 돌아온다. 자리가 날 때까지 기다린다.
    pub fn finish(&self, worker: Worker, last: Option<(&str, Record)>) {
        let queue = locked(&self.queue).take();
        if let (Some(queue), Some((project, record))) = (queue, last) {
            let project = project.to_string();
            self.status.queued.fetch_add(1, Ordering::Relaxed);
            if queue.send(Entry { project, record }).is_err() {
                self.fail(WRITER_GONE);
            }
        }
        if worker.0.join().is_err() {
            self.fail("쓰기 스레드가 패닉으로 끝남");
        }
    }
}

fn write_loop(rx: &Receiver<Entry>, mut store: impl Store, status: &Status, log: &Log) {
    let mut next_prune = Instant::now();
    loop {
        let (batch, open) = collect(rx);
        let taken = batch.len() as u64;
        write_batch(batch, &mut store, status, log);
        status.queued.fetch_sub(taken, Ordering::Relaxed);
        if !open {
            return;
        }
        // 5분마다 오는 표본이 이 자리를 깨운다
        if Instant::now() >= next_prune {
            for (project, error) in store.prune(rss::now_millis() - KEEP_MILLIS) {
                status.fail(log, format!("{project}: 지난 기록 지우기: {error}"));
            }
            next_prune = Instant::now() + PRUNE_EVERY;
        }
    }
}

/// 첫 기록부터 1초 동안 또는 100개가 될 때까지 모은다. 큐가 닫히고 비었으면 `false`를 함께 돌려준다.
fn collect(rx: &Receiver<Entry>) -> (Vec<Entry>, bool) {
    let Ok(first) = rx.recv() else {
        return (Vec::new(), false);
    };
    let deadline = Instant::now() + FLUSH_EVERY;
    let mut batch = vec![first];
    while batch.len() < FLUSH_ROWS {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(entry) => batch.push(entry),
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => return (batch, false),
        }
    }
    // 밀린 것을 함께 적는다. 저널이 잠겨 배치마다 5초를 기다릴 때 끝내기가 길어지지 않는다
    batch.extend(rx.try_iter().take(MAX_ROWS - batch.len()));
    (batch, true)
}

/// 프로젝트별로 나눠 적는다. 실패한 배치는 버린다. 다시 넣으면 저널이 없는 프로젝트의 기록이 끝없이 쌓인다.
fn write_batch(batch: Vec<Entry>, store: &mut impl Store, status: &Status, log: &Log) {
    let mut groups: Vec<(String, Vec<Record>)> = Vec::new();
    for Entry { project, record } in batch {
        match groups.iter_mut().find(|(name, _)| *name == project) {
            Some((_, records)) => records.push(record),
            None => groups.push((project, vec![record])),
        }
    }
    for (project, records) in groups {
        if let Err(e) = store.append(&project, &records) {
            status.fail(log, format!("{project}: {e}"));
        }
    }
}

/// 잠근 채 패닉한 스레드가 있어도 값은 온전하다.
fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use journal::HookEvent;
    use std::sync::mpsc::{channel, Sender};

    /// 적은 배치를 알리고 신호를 받을 때까지 멈추는 저장소.
    struct Fake {
        wrote: Sender<(String, Vec<i64>)>,
        go: Option<Receiver<()>>,
        fail: bool,
    }

    impl Store for Fake {
        fn append(&mut self, project: &str, records: &[Record]) -> Result<(), JournalError> {
            let ids = records.iter().map(id).collect();
            self.wrote.send((project.to_string(), ids)).unwrap();
            if let Some(go) = &self.go {
                go.recv().unwrap();
            }
            if self.fail {
                return Err(JournalError::Busy);
            }
            Ok(())
        }

        fn prune(&mut self, _: i64) -> Vec<(String, String)> {
            Vec::new()
        }
    }

    fn hook(id: i64) -> Record {
        Record::Hook(HookEvent {
            created_at: id,
            session_id: String::new(),
            event: "PostToolUse".into(),
            tool: String::new(),
            decision: String::new(),
            duration_ms: 0,
        })
    }

    fn id(r: &Record) -> i64 {
        match r {
            Record::Hook(h) => h.created_at,
            Record::Sample(s) => s.created_at,
        }
    }

    fn log() -> Log {
        Log::new(redact::Redactor::new(Vec::<String>::new()))
    }

    #[test]
    fn writes_per_project_and_drains_on_finish() {
        let (wrote, seen) = channel();
        let store = Fake {
            wrote,
            go: None,
            fail: false,
        };
        let (rec, worker) = Recorder::with_store(store, log()).unwrap();
        for i in 0..250 {
            let project = if i % 2 == 0 { "a" } else { "b" };
            rec.record(project, hook(i)).unwrap();
        }
        rec.finish(worker, Some(("a", hook(999))));
        assert_eq!(rec.record("a", hook(1000)), Err(Rejected::Closing));

        let batches: Vec<_> = seen.try_iter().collect();
        let of = |name: &str| -> Vec<i64> {
            let mine = batches.iter().filter(|(p, _)| p == name);
            mine.flat_map(|(_, ids)| ids.clone()).collect()
        };
        let mut a: Vec<i64> = (0..250).step_by(2).collect();
        a.push(999);
        assert_eq!(of("a"), a);
        assert_eq!(of("b"), (1..250).step_by(2).collect::<Vec<_>>());
        assert_eq!(
            (
                rec.status().queued(),
                rec.status().dropped(),
                rec.status().write_errors()
            ),
            (0, 0, 0)
        );
    }

    #[test]
    fn a_full_queue_refuses_and_counts() {
        let (wrote, seen) = channel();
        let (go, wait) = channel();
        let store = Fake {
            wrote,
            go: Some(wait),
            fail: false,
        };
        let (rec, worker) = Recorder::with_store(store, log()).unwrap();
        rec.record("a", hook(0)).unwrap();
        // 쓰기 스레드가 저장소에서 멈춘 뒤에 채워야 큐에 남는 수가 정해진다
        seen.recv().unwrap();
        for i in 0..QUEUE as i64 {
            rec.record("a", hook(i)).unwrap();
        }
        for _ in 0..3 {
            assert_eq!(rec.record("a", hook(-1)), Err(Rejected::Full));
        }
        assert_eq!(rec.status().dropped(), 3);
        // 쓰는 중인 하나와 큐에 든 것이다. 받지 않은 셋은 세지 않는다
        assert_eq!(rec.status().queued(), QUEUE as u64 + 1);

        drop(seen);
        drop(go);
        // 저장소가 패닉하므로 끝내기가 그것을 숨기지 않는지도 본다
        rec.finish(worker, None);
        assert!(rec.status().last_error().unwrap().contains("패닉"));
    }

    #[test]
    fn failed_batches_are_dropped_and_counted() {
        let (wrote, seen) = channel();
        let store = Fake {
            wrote,
            go: None,
            fail: true,
        };
        let (rec, worker) = Recorder::with_store(store, log()).unwrap();
        rec.record("a", hook(1)).unwrap();
        rec.record("b", hook(2)).unwrap();
        rec.finish(worker, None);

        let batches: Vec<_> = seen.try_iter().collect();
        assert_eq!(batches, [("a".into(), vec![1]), ("b".into(), vec![2])]);
        assert_eq!(rec.status().write_errors(), 2);
        let last = rec.status().last_error().unwrap();
        assert!(last.starts_with("b: "), "{last}");
    }

    #[test]
    fn a_hundred_rows_do_not_wait_a_second() {
        let (tx, rx) = channel_with(FLUSH_ROWS + 20);
        let begin = Instant::now();
        let (batch, open) = collect(&rx);
        assert!(begin.elapsed() < FLUSH_EVERY);
        assert_eq!((batch.len(), open), (FLUSH_ROWS + 20, true));

        // 모자라면 1초를 기다린다
        tx.send(entry(0)).unwrap();
        let begin = Instant::now();
        assert_eq!(collect(&rx).0.len(), 1);
        assert!(begin.elapsed() >= FLUSH_EVERY);
    }

    #[test]
    fn one_batch_stays_within_a_transaction() {
        let (_tx, rx) = channel_with(QUEUE);
        assert_eq!(collect(&rx).0.len(), MAX_ROWS);
        assert_eq!(collect(&rx).0.len(), QUEUE - MAX_ROWS);
    }

    fn entry(id: i64) -> Entry {
        Entry {
            project: "a".into(),
            record: hook(id),
        }
    }

    fn channel_with(n: usize) -> (SyncSender<Entry>, Receiver<Entry>) {
        let (tx, rx) = sync_channel(QUEUE);
        for i in 0..n {
            tx.try_send(entry(i as i64)).unwrap();
        }
        (tx, rx)
    }
}
