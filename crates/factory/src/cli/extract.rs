//! `replay extract`. 사람이 반려한 팩토리 PR을 재생 사례의 초안으로 꺼낸다(`SPEC.md` §2-5). Go `cmd/factory/replayextract.go`.
//!
//! 저널, 결과물 창구, 일감 창구를 읽기만 하고 에이전트를 부르지 않는다. 읽은 글은 초안 파일에만 쓴다.

use std::io::Write;
use std::path::Path;

use gocompat::flags::{self, Def};
use journal::ExtractRow;

use super::status::read_journal;
use super::{print, read_since, value, Ended, Failure, Opening, Project, Quiet};
use crate::io::workspace::branch_for;
use crate::io::{draft, host, replay as files};
use crate::judge::outgoing::Masker;
use crate::judge::replay::{self, Rejected};
use crate::roles::{Cancel, ReviewEnd, ReviewReader, Tracker};

const EXTRACT: &[Def] = &[value("out"), value("since")];
const USAGE: &str =
    "쓰는 법: factory -c <설정> replay extract [-out 폴더] [-since 7d|4w|2026-12-01]";

pub(super) fn command(
    cx: &Cancel,
    config: &Path,
    args: &[String],
    out: &mut dyn Write,
    masker: &Masker,
) -> Result<(), Failure> {
    let fail = |why: &str| Failure::Error(masker.text(why));
    let given = flags::parse(args, EXTRACT, "", &mut Quiet).ok();
    let given = given.filter(|f| f.narg() == 0).ok_or_else(|| fail(USAGE))?;
    let dir = match given.is_set("out") {
        true => given.string("out"),
        false => "drafts",
    };
    let since = read_since(given.string("since"), &host::now()).map_err(|e| fail(&e))?;
    let from = since.map_or(i64::MIN, |at| at.timestamp().as_millisecond());
    let project = Project::read(config, &Opening::default()).map_err(|e| fail(&e))?;
    let done = project.extract(cx, Path::new(dir), from, out);
    done.map_err(|e| e.masked(&project.masker))
}

impl Project {
    fn extract(
        &self,
        cx: &Cancel,
        dir: &Path,
        from: i64,
        out: &mut dyn Write,
    ) -> Result<(), Ended> {
        let c = &self.config;
        if c.publisher.kind != "github" {
            return Err("replay extract는 publisher.kind가 github여야 합니다 (로컬 기록은 반려를 알 수 없습니다)".to_string().into());
        }
        let repo = replay::strip_credentials(&c.repo.url)?;
        let memory = self.memory_dir();
        let memory = memory.as_ref().map(|dir| dir.to_string_lossy());
        let places = replay::readable(memory.as_deref(), [c.repo.url.as_str()]);
        if let Some(place) = files::inside(dir, &places).map_err(|e| e.to_string())? {
            let dir = dir.display();
            let why = format!("-out {dir}가 에이전트가 읽는 {place} 안에 있어 꺼내지 않습니다");
            return Err(why.into());
        }
        let checked = self.checked()?;
        let (publisher, tracker) = (self.publisher(&checked.reviewers)?, self.tracker()?);
        let reader = publisher.reviews();
        let reader = reader.ok_or("이 결과물 창구는 리뷰를 읽지 못합니다".to_string())?;
        let rows = read_journal(&self.journal(), |journal| journal.extractable(from))?;
        let extractor = Extractor {
            cx,
            reader,
            tracker: tracker.as_ref(),
            masker: &self.masker,
            repo: &repo,
            dir,
        };
        extractor.run(&rows, out)
    }
}

struct Extractor<'a> {
    cx: &'a Cancel,
    reader: &'a dyn ReviewReader,
    tracker: &'a dyn Tracker,
    masker: &'a Masker,
    /// `case.yaml`에 적을 주소
    repo: &'a str,
    /// 초안을 둘 폴더
    dir: &'a Path,
}

/// 일감 하나에서 꺼낸 것이다.
enum Picked {
    /// 반려된 PR이 없다
    Nothing,
    /// 이미 있는 초안. 사람이 holdout을 썼을 수 있어 건드리지 않는다
    Kept(String),
    Drafted(String),
}

impl Extractor<'_> {
    /// 한 일감의 실패가 나머지를 막지 않는다. 실패가 있으면 끝에 오류다.
    fn run(&self, rows: &[ExtractRow], out: &mut dyn Write) -> Result<(), Ended> {
        let mut say = |line: String| print(out, &line, self.masker);
        let (mut found, mut failed) = (0, 0);
        for row in rows {
            if let Some(why) = self.cx.reason() {
                return Err(why.to_string().into());
            }
            let task = &row.task_id;
            if row.base_sha.is_empty() {
                say(format!("건너뜀\t{task}\tbase_sha 없음"))?;
                continue;
            }
            match self.draft(row) {
                Ok(Picked::Nothing) => continue,
                Ok(Picked::Kept(name)) => say(format!("이미 있음\t{name}"))?,
                Ok(Picked::Drafted(name)) => say(format!("초안\t{name}\t{task}"))?,
                Err(why) => {
                    failed += 1;
                    // 줄을 합치는 것이 비밀값을 갈라놓을 수 있어 먼저 가린다
                    let why = self.masker.text(&why);
                    let why: Vec<&str> = why.as_str().split_whitespace().collect();
                    say(format!("실패\t{task}\t{}", why.join(" ")))?;
                    continue;
                }
            }
            found += 1;
        }
        if failed > 0 {
            return Err(format!("일감 {failed}개를 꺼내지 못했습니다").into());
        }
        if found == 0 {
            say("꺼낼 PR이 없습니다".into())?;
        }
        Ok(())
    }

    /// 가장 최근 PR이 반려된 것이면 초안을 쓴다. 병합 없이 닫혔거나 수정 요청이 있으면 반려로 본다.
    fn draft(&self, row: &ExtractRow) -> Result<Picked, String> {
        let text = |e: crate::roles::RoleError| e.to_string();
        let change = self.reader.reviewed(self.cx, &branch_for(&row.task_id));
        let rejected = change
            .map_err(text)?
            .filter(|change| change.end == Some(ReviewEnd::Closed) || !change.feedback.is_empty());
        let Some(change) = rejected else {
            return Ok(Picked::Nothing);
        };
        // 폴더 이름은 API의 정수로만 짓는다. 브랜치 이름이나 제목은 경로에 쓰지 않는다
        let number = change.number;
        if number < 1 {
            return Err(format!("PR 번호 {number}가 올바르지 않습니다"));
        }
        let name = format!("pr-{number}");
        let dst = self.dir.join(&name);
        if draft::taken(&dst)? {
            return Ok(Picked::Kept(name));
        }
        if !change.url.starts_with("https://") {
            return Err(format!("PR {number}의 주소가 https://로 시작하지 않습니다"));
        }
        let task = self.tracker.get(self.cx, &row.task_id).map_err(text)?;
        let draft = replay::draft(
            self.masker,
            &Rejected {
                repo: self.repo,
                base_sha: &row.base_sha,
                url: &change.url,
                task: &task,
                feedback: &change.feedback,
            },
        );
        let files = [
            ("case.yaml", draft.case.as_str()),
            ("task.md", &draft.task),
            ("review.md", &draft.review),
        ];
        draft::write_folder(&dst, &files)?;
        Ok(Picked::Drafted(name))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다
mod tests {
    use super::*;
    use crate::core::Feedback;
    use crate::io::localmd;
    use crate::roles::{ReviewedChange, RoleError};

    const SECRET: &str = "test-secret-value";

    /// 브랜치마다 정해 둔 답을 하는 결과물 창구다.
    struct Reviews(Vec<(&'static str, Result<ReviewedChange, &'static str>)>);

    impl ReviewReader for Reviews {
        fn reviewed(&self, _: &Cancel, branch: &str) -> Result<Option<ReviewedChange>, RoleError> {
            let found = self.0.iter().find(|(task, _)| branch_for(task) == branch);
            let found = found.map(|(_, change)| change.clone()).transpose();
            found.map_err(|why| RoleError::Local(why.into()))
        }
    }

    fn change(number: i64, end: Option<ReviewEnd>, asked: &str) -> ReviewedChange {
        let feedback = |body: &str| Feedback {
            body: body.into(),
            ..Feedback::default()
        };
        ReviewedChange {
            number,
            url: format!("https://github.example/o/r/pull/{number}"),
            end,
            feedback: (!asked.is_empty())
                .then(|| feedback(asked))
                .into_iter()
                .collect(),
        }
    }

    fn row(task: &str) -> ExtractRow {
        ExtractRow {
            task_id: task.into(),
            title: "제목".into(),
            base_sha: "abc123".into(),
        }
    }

    /// `drafts`에 꺼내고 찍은 글과 오류를 돌려준다.
    fn extract(at: &Path, reviews: Reviews, rows: &[ExtractRow]) -> (String, String) {
        let cx = Cancel::new();
        let secrets = [("TOKEN".to_string(), SECRET.to_string())];
        let masker = Masker::new(&secrets.into_iter().collect());
        let tracker = localmd::Tracker {
            dir: at.join("tasks"),
            now: host::now,
        };
        let extractor = Extractor {
            cx: &cx,
            reader: &reviews,
            tracker: &tracker,
            masker: &masker,
            repo: "https://github.example/o/r.git",
            dir: &at.join("drafts"),
        };
        let mut out = Vec::new();
        let ended = extractor.run(rows, &mut out);
        let why = ended.err().map(|e| e.masked(&masker).to_string());
        (String::from_utf8(out).unwrap(), why.unwrap_or_default())
    }

    /// 일감 파일 `ids`가 있는 임시 폴더에서 `f`를 돌린다.
    fn with_tasks(ids: &[&str], f: impl FnOnce(&Path)) {
        host::in_temp_dir("factory-extract-", |at| {
            draft::make_project(at)?;
            for id in ids {
                let text = format!("---\ntitle: 일감 {id}\nstatus: review\n---\n본문\n");
                draft::write(&at.join(format!("tasks/{id}.md")), &text)?;
            }
            f(at);
            Ok(())
        })
        .unwrap();
    }

    fn read(at: &Path, name: &str) -> String {
        host::read_config(&at.join("drafts").join(name)).unwrap()
    }

    #[test]
    fn only_rejected_changes_become_drafts() {
        with_tasks(&["T-1", "T-2", "T-3", "T-4", "T-5"], |at| {
            let reviews = Reviews(vec![
                ("T-1", Ok(change(1, Some(ReviewEnd::Merged), ""))),
                ("T-2", Ok(change(2, Some(ReviewEnd::Closed), ""))),
                ("T-3", Ok(change(3, None, "고쳐 주세요"))),
                ("T-4", Ok(change(4, None, ""))),
                // 병합됐어도 수정 요청이 있었으면 반려된 적이 있는 것이다
                ("T-5", Ok(change(5, Some(ReviewEnd::Merged), "이름"))),
            ]);
            let rows = ["T-1", "T-2", "T-3", "T-4", "T-5", "PR이 없는 일감"].map(row);
            let said = extract(at, reviews, &rows);
            let want = "초안\tpr-2\tT-2\n초안\tpr-3\tT-3\n초안\tpr-5\tT-5\n";
            assert_eq!(said, (want.into(), String::new()));
            assert!(draft::missing(&at.join("drafts/pr-1")));
            let case = read(at, "pr-3/case.yaml");
            assert!(case.contains("draft: true\n"), "{case}");
            assert!(case.contains("holdout: []\n"), "{case}");
            assert!(read(at, "pr-3/task.md").contains("title: 일감 T-3"));
            assert!(read(at, "pr-3/review.md").contains("고쳐 주세요"));
        });
    }

    #[test]
    fn an_edited_draft_is_kept() {
        with_tasks(&["T-1"], |at| {
            let reviews = || Reviews(vec![("T-1", Ok(change(1, Some(ReviewEnd::Closed), "")))]);
            extract(at, reviews(), &[row("T-1")]);
            draft::write(&at.join("drafts/pr-1/case.yaml"), "사람이 고침").unwrap();
            let said = extract(at, reviews(), &[row("T-1")]);
            assert_eq!(said, ("이미 있음\tpr-1\n".into(), String::new()));
            assert_eq!(read(at, "pr-1/case.yaml"), "사람이 고침");
        });
    }

    #[test]
    fn nothing_to_extract_is_said() {
        with_tasks(&[], |at| {
            let said = extract(at, Reviews(Vec::new()), &[]);
            assert_eq!(said, ("꺼낼 PR이 없습니다\n".into(), String::new()));
            assert!(draft::missing(&at.join("drafts")));
        });
    }

    #[test]
    fn a_failure_is_reported_and_the_rest_goes_on() {
        with_tasks(&["T-1", "T-2", "T-3", "T-6"], |at| {
            let closed = Some(ReviewEnd::Closed);
            let mut plain = change(3, closed, "");
            plain.url = format!("http://github.example/{SECRET}");
            let reviews = Reviews(vec![
                ("T-1", Err("첫 줄\n둘째\ttest-secret-value")),
                ("T-2", Ok(change(0, closed, ""))),
                ("T-3", Ok(plain)),
                ("일감 없음", Ok(change(4, closed, ""))),
                ("T-6", Ok(change(6, closed, ""))),
            ]);
            let mut old = row("T-5");
            old.base_sha.clear();
            let rows = [row("T-1"), row("T-2"), row("T-3"), row("일감 없음"), old];
            let rows: Vec<ExtractRow> = rows.into_iter().chain([row("T-6")]).collect();
            let (out, why) = extract(at, reviews, &rows);
            assert_eq!(why, "일감 4개를 꺼내지 못했습니다");
            assert!(!out.contains(SECRET), "{out}");
            let lines: Vec<&str> = out.lines().collect();
            assert_eq!(lines.len(), 6, "{out}");
            assert!(lines[0].starts_with("실패\tT-1\t첫 줄 둘째 "), "{out}");
            assert_eq!(lines[1], "실패\tT-2\tPR 번호 0가 올바르지 않습니다");
            let want = "실패\tT-3\tPR 3의 주소가 https://로 시작하지 않습니다";
            assert_eq!(lines[2], want);
            assert!(lines[3].starts_with("실패\t일감 없음\t"), "{out}");
            assert_eq!(lines[4], "건너뜀\tT-5\tbase_sha 없음");
            assert_eq!(lines[5], "초안\tpr-6\tT-6");
        });
    }
}
