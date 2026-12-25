# Rust 이전 3단계 설계: 상시 데몬, MCP 읽기 도구, 훅

- 이슈: #7
- 기준 커밋: `c7c1585`
- 배경: `docs/러스트-이전.md`(모양, 단계, 규칙), `docs/결정.md` 「세 도구를 Rust 앱 하나로 옮김」
- 동작의 기준 문서는 `SPEC.md`임. 이 문서는 3단계가 더할 계약과 고칠 파일을 정함. 구현이 끝난 뒤 둘이 다르면 `SPEC.md`가 맞음
- 표기: [미확인]은 원문이나 실행으로 확인하지 못한 것, [가정]은 근거 자료 없이 이 문서가 정한 값, [실측]은 이 설계를 쓰며 직접 돌려 본 것
- 근거 번호 `[1]`~`[9]`는 「참고」의 순서임

## 목표

| 끝나면 되는 것 | 확인하는 법 |
|---|---|
| Claude Code가 저널 질의, 저널 상태, 위키 점검, 위키 검색을 MCP 도구로 부름 | `/mcp`에 도구 넷이 보이고, 같은 인자의 Go·Python 출력과 같음 |
| Claude Code 훅이 데몬으로 감 | 도구 호출이 저널의 `hook_events`에 남고, 저널을 직접 고치려는 편집이 막힘 |
| 데몬 메모리가 저널에 남음 | `daemon_samples`에 5분마다 한 줄 |
| Rust 쪽에서 저널에 쓰는 프로세스가 `factoryd` 하나임 | 두 번째 데몬이 시작하지 못하고, 다른 크레이트는 쓰기 연결을 열지 않음 |

## 범위 밖

| 하지 않는 것 | 이유 |
|---|---|
| MCP 쓰기 도구(위키 원본 등록, 일감 만들기 등) | 이 단계는 읽기만 엶. 더할 때의 자리만 「MCP 읽기 도구」 끝에 정함 |
| Go가 쓰는 표(`runs`, `steps` 등)의 쓰기를 Rust로 옮기기 | 4단계 일임. 넘기는 절차만 「저널 공존 규칙」에 정함 |
| `cmd/factory`의 동작 변경 | Go 구현은 6단계까지 그대로 둠. 비밀값 이름 하나만 더함 |
| 에이전트를 부르는 `poll` 안에서 훅 쓰기 | 에이전트 컨테이너에서는 호스트의 루프백에 닿지 못함. 사람이 쓰는 체크아웃에만 둠 |
| `Bash` 명령의 내용을 보고 막기 | 셸 글로는 어느 파일을 고칠지 알 수 없음. 막는 척하게 되므로 하지 않음 |
| ontology 저장소의 `schema.yaml`에 새 표 더하기 | 다른 저장소임. 3단계가 끝난 뒤 그쪽 이슈로 남김 |
| launchd 설정 | 주기 실행과 상시 실행은 리눅스 서버에서 함(`docs/결정.md`) |

## 크레이트 경계

| 크레이트 | 하는 일 | 아는 입출력 | 기대는 크레이트 |
|---|---|---|---|
| `redact`(새로) | 글에서 비밀값을 `***`로 바꾸는 판정 | 없음 | 없음 |
| `journal`(새로) | Rust가 소유한 저널 표의 정의와 쓰기, 저널 상태 읽기 | 저널 파일 | 없음 |
| `factoryd`(새로) | 데몬. HTTP, MCP, 훅, RSS 표본 | 소켓, 설정 파일, 환경변수, 시계 | `journal`, `redact`, `ontology`, `wiki` |
| `ontology`(있음) | 저널 질의. 읽기 전용 연결만 엶 | 저널 파일, 스키마 파일 | 바뀌지 않음 |
| `wiki`(있음) | 위키 점검. 검색을 더함 | `Store` 트레이트로만 | 바뀌지 않음 |

- `journal`에 기대는 크레이트는 3단계에서 `factoryd` 하나임. `ontology`와 `wiki`는 `journal`을 모름
- `factoryd` 안에서도 판정과 입출력을 나눔. `config`, `guard`, `hooks::judge`는 파일과 소켓을 모르는 순수 함수임

### 고정할 버전

| 크레이트 | 버전 | 기능(feature) | 이유 |
|---|---|---|---|
| `rmcp` | `=3.17.0`(2026-12-22 배포) [1] | `default-features = false`, `macros`, `server`, `transport-streamable-http-server` | 이슈가 버전 고정을 요구함. 기본 기능의 `chrono`는 권고(RUSTSEC-2026-0543)가 있어 SDK 문서가 빼는 법을 적어 둠 [2] |
| `rusqlite` | `0.44`(지금 0.37) | `bundled` | 아래 「SQLite 버전」 |
| `axum` | `0.8` | `default-features = false`, `http1`, `json`, `tokio` | b-studio와 같은 계열. `rmcp`의 HTTP 서비스가 tower 서비스라 그대로 붙음 |
| `tokio` | `1` | `rt-multi-thread`, `net`, `signal`, `macros`, `sync`, `time` | |
| `memory-stats` | `1.2` | 없음 | 리눅스는 `/proc/self/smaps`, macOS는 `task_info`를 읽음(소스 확인). 작업 공간이 `unsafe`를 금지해 직접 부르지 못함 |
| `toml` | `1` | 기본 | 설정 파일. 모르는 키를 `serde`의 `deny_unknown_fields`로 거절함 |
| `clap` | `4` | `derive` | `docs/러스트-이전.md`가 CLI를 `clap`으로 정함 |
| `subtle` | `2` | 기본 | 토큰을 시간 차 없이 견줌 |
| `http-body-util` | `0.1` | 기본 | 경로마다 다른 본문 상한을 거르기 층에서 걺. `axum`이 이미 쓰는 크레이트임. 단위 4에서 더함 |

- `schemars` 1, `serde` 1, `serde_json` 1, `tokio-util` 0.7도 직접 기댐
- 위 조합으로 도구 하나와 훅 입구를 가진 서버를 만들어 `rustc` 1.100.0에서 빌드하고 `initialize`, `tools/list`, `tools/call`을 불러 봄 [실측]. 실행 파일 8.7MB, 한가할 때 RSS 5~6MB(macOS)

### SQLite 버전

- SQLite 3.7.0~3.51.2에는 WAL 모드 파일에 두 연결이 같은 때에 쓰거나 체크포인트하면 드물게 파일이 깨지는 결함이 있음. 3.51.3, 3.50.7, 3.44.6에서 고쳐짐 [3]
- 지금 Rust 쪽 `rusqlite` 0.37은 SQLite 3.50.2를 함께 빌드하므로 걸림. Go 쪽 `modernc.org/sqlite` v1.64.0은 3.54.1이라 걸리지 않음(소스의 `SQLITE_VERSION`으로 확인)
- 지금까지 Rust는 읽기만 해서 드러나지 않음. 데몬이 두 번째 쓰기 연결이 되므로 쓰기를 넣기 전에 먼저 올림
- `rusqlite` 0.44는 SQLite 3.55.0을 함께 빌드함. `extended_code`가 `NonZero<i32>`로 바뀌어 `crates/ontology/src/store.rs` 세 곳을 `.get()`으로 고쳐야 함. 고친 사본에서 `cargo test -p ontology`(단위 95개, 대조 5개)가 통과함 [실측]

## 데몬(`factoryd`)

### 명령과 종료 코드

| 명령 | 하는 일 |
|---|---|
| `factoryd serve -c <설정 파일>` | 데몬을 앞에서(foreground) 돌림. 시작하면 표준 오류에 듣는 주소 한 줄 |
| `factoryd check -c <설정 파일>` | 설정, 토큰, 폴더를 확인하고 읽은 값을 찍음. 소켓을 열지 않고 토큰 값을 찍지 않음 |
| `factoryd version` | 버전 한 줄 |

| 종료 코드 | 뜻 |
|---|---|
| 0 | `SIGTERM`·`SIGINT`로 정리하고 끝남, 또는 `check` 통과 |
| 1 | 잠금 실패, 포트 열기 실패, 도는 중의 오류 |
| 2 | 인자나 설정이 틀림. 소켓을 열기 전에 끝남 |

### 설정 파일

```toml
listen = "127.0.0.1:7410"
projects_dir = "/home/me/factory-projects"    # factory -C, ontology -C와 같은 폴더
home = "software-factory"                     # 데몬 표본을 적을 프로젝트(projects_dir 바로 아래 폴더 이름)
schema = "/home/me/src/ontology/schema.yaml"
wiki = "/home/me/src/llm-wiki"
secret_env = ["DIGEST_WEBHOOK"]               # 기본 이름 말고 더 가릴 환경변수

[checkouts]                                   # 훅의 cwd가 어느 프로젝트인지
software-factory = ["/home/me/src/software-factory"]
```

| 키 | 규칙 |
|---|---|
| `listen` | IP와 포트로만 적음. 안 적으면 `127.0.0.1:7410` [가정]. 호스트 이름은 거절(이름 풀이 결과가 바깥 주소일 수 있음) |
| `projects_dir`, `schema`, `wiki` | 절대 경로. 없으면 설정 오류 |
| `home` | `projects_dir` 바로 아래에 그 폴더가 있어야 함. 저널 파일은 아직 없어도 시작함 |
| `secret_env` | 적은 이름의 환경변수가 비었거나 8바이트보다 짧으면 설정 오류. 값을 모르면 가릴 수 없음 |
| `checkouts` | 이름은 `projects_dir` 아래 폴더여야 하고 경로는 절대 경로 |

- 모르는 키는 설정 오류임
- 프로젝트는 `projects_dir/*/.factory/journal.db`이고 요청마다 다시 찾음. `ontology -C`와 같은 규칙이라 `work_dir`을 바꾼 프로젝트는 보이지 않음
- `factory.yaml`은 읽지 않음. 설정 해석기를 두 벌 두지 않기 위해서임. `agent_env`나 웹훅 환경변수는 `secret_env`에 적음

### 토큰

- 환경변수 `FACTORYD_TOKEN`으로 받음. 32자 이상, `[A-Za-z0-9_-]`만. 아니면 종료 코드 2
- 모든 요청에 `Authorization: Bearer <토큰>`이 있어야 함. `GET /healthz`만 예외이고 답은 `ok`뿐임
- 루프백은 같은 컴퓨터의 다른 사용자와 브라우저도 닿으므로 토큰을 함께 둠. MCP 규격도 `Origin` 검증, 루프백 바인드, 인증을 함께 적음 [4]
- `cmd/factory/main.go`의 `secretNames`에 `FACTORYD_TOKEN`을 더함. 호스트 방식 에이전트의 환경에서 지워지고 저널과 로그에서 가려짐

### 여는 주소

| 경로 | 하는 일 | 본문 상한 |
|---|---|---|
| `POST /mcp` | MCP(Streamable HTTP) | 1MiB [가정] |
| `POST /hooks` | Claude Code 훅 | 8MiB [가정]. `PostToolUse`에는 도구 결과가 통째로 실림 |
| `GET /healthz` | 살아 있는지 | 없음 |

요청은 아래 순서로 거름. 모든 경로에 같은 층을 씀. `rmcp`도 `Host`와 `Origin`을 보지만 `/mcp`에만 걸려서 `/hooks`는 직접 봐야 함 [실측]

1. `Host`가 `127.0.0.1`, `localhost`, `[::1]`(포트는 있어도 됨)이 아니면 403
2. `Origin` 헤더가 있으면 403. Claude Code는 브라우저가 아니라서 보낼 일이 없음 [미확인: 실제 요청의 헤더]
3. 토큰이 틀리면 401
4. 본문이 상한을 넘으면 413

- 듣는 소켓은 루프백만 받음. `listen`의 IP가 루프백이 아니면 `ConfigError::NotLoopback`(종료 코드 2)이고, 연 뒤에도 실제 주소를 다시 봄
- 유닉스 소켓은 쓰지 않음. Claude Code의 `http` 훅과 MCP `http` 서버가 URL을 받고, 소켓 파일을 가리키는 법은 문서에 없음 [5][6]

### 프로세스 하나

- 시작할 때 `projects_dir/.factoryd.lock`을 `std::fs::File::try_lock`으로 잡고 끝날 때까지 쥠. 이미 잡혀 있으면 「다른 factoryd가 돌고 있음」과 종료 코드 1
- 표준 라이브러리의 `try_lock`은 Rust 1.89부터 있어 작업 공간의 `rust-version`과 맞음 [7]
- 프로세스가 죽으면 운영체제가 잠금을 풀므로 잠금 파일을 지우지 않음

### 쓰기 큐와 끝내기

- 훅과 표본은 크기 1,024의 큐로 들어가고 쓰기 스레드 하나가 1초마다 또는 100개가 모이면 프로젝트별로 나눠 적음 [가정]
- 큐가 가득 차면 새 훅을 503으로 거절하고 버린 수를 셈
- 쓰기가 실패하면 그 배치를 버리고 `write_errors`와 마지막 오류를 남김. 큐에 다시 넣지 않음. 저널이 없는 프로젝트에서 메모리가 끝없이 느는 것을 막음
- 버린 수와 쓰기 오류는 `journal_status`에 나옴. 기다리는 수(`queued`)는 받은 뒤 적기를 마칠 때까지 셈(단위 5에서 정함)
- `SIGTERM`·`SIGINT`를 받으면 새 연결을 받지 않고, 5초 안에 도는 요청을 끝내고, 큐를 비우고, 마지막 표본을 적음

### RSS 표본

- 시작할 때, 5분마다 [가정], 끝낼 때 한 줄씩 `home` 프로젝트의 `daemon_samples`에 적음. 하루 288줄
  - 시작 표본은 `들음` 로그보다 먼저 큐에 넣고 주기 표본은 5분 뒤부터 적음. 뜨자마자 신호를 받아도 시작과 끝의 두 줄이 남음(#139에서 정함)
- 값은 `memory_stats::memory_stats()`의 `physical_mem`(바이트). `None`이면 적지 않고 `write_errors`를 올림. 0으로 적지 않음
- 표본과 훅 기록은 30일 [가정] 지나면 지움. 시작할 때와 하루 한 번, 한 트랜잭션에 1,000줄까지
  - 지난 줄이 없어질 때까지 트랜잭션을 되풀이함. 하루 1,000줄만 지우면 훅이 그보다 많은 날부터 쌓임(단위 4에서 정함)
  - `home`과 `checkouts`에 적은 프로젝트만 봄. `Writer::prune`은 표가 없으면 만들므로 데몬이 적지 않는 저널은 열지 않음(단위 4에서 정함)
- 늘어나는지는 같은 `pid` 안에서 시작 한 시간 뒤와 지금을 견줌. 시작 직후는 할당이 덜 끝나 기준으로 쓰지 않음

```sh
sqlite3 -readonly "$P/software-factory/.factory/journal.db" \
  "select datetime(created_at/1000,'unixepoch'), pid, rss_bytes/1024 from daemon_samples order by id desc limit 12"
```

## 저널 공존 규칙

Go `factory`와 Rust `factoryd`는 6단계까지 같은 `journal.db`를 함께 씀.

### 표의 소유

| 표 | 만드는 쪽 | 쓰는 쪽 | 읽는 쪽 |
|---|---|---|---|
| `runs`, `steps`, `context_pages`, `findings`, `checks`, `shadow_merges` | Go `internal/journal` | Go만 | 모두 |
| `daemon_samples`, `hook_events`, `journal_parts` | Rust `journal` | `factoryd`만 | 모두 |

- Rust는 Go의 표에 DDL도 DML도 하지 않음. Go는 Rust의 표를 모름. 이름을 적어 읽으므로 표가 늘어도 동작이 같음
- 저널 파일은 Go만 만듦. Rust는 `SQLITE_OPEN_READ_WRITE`로만 열고 `CREATE`를 주지 않음. 파일이 없으면 `JournalError::Missing`
- 저널에 쓰는 두 프로세스가 4단계 전까지 있음. 「쓰는 곳은 factoryd 하나」는 Rust 쪽의 규칙이고 Go 표까지 넘어온 뒤에 전체의 규칙이 됨

### Rust가 소유한 표

`crates/journal/src/daemon.sql`에 두고 Rust는 `include_str!`로, Go 테스트는 파일로 읽음.

```sql
CREATE TABLE IF NOT EXISTS journal_parts (
	name    TEXT    PRIMARY KEY,
	version INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS daemon_samples (
	id         INTEGER PRIMARY KEY,
	created_at INTEGER NOT NULL,
	started_at INTEGER NOT NULL,
	pid        INTEGER NOT NULL,
	rss_bytes  INTEGER NOT NULL,
	version    TEXT    NOT NULL
);
CREATE INDEX IF NOT EXISTS daemon_samples_created ON daemon_samples(created_at);
CREATE TABLE IF NOT EXISTS hook_events (
	id          INTEGER PRIMARY KEY,
	created_at  INTEGER NOT NULL,
	session_id  TEXT    NOT NULL,
	event       TEXT    NOT NULL,
	tool        TEXT    NOT NULL DEFAULT '',
	decision    TEXT    NOT NULL DEFAULT '',
	duration_ms INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS hook_events_created ON hook_events(created_at);
```

- 시각은 Go 표와 같은 유닉스 밀리초이고 열 이름은 `_at`으로 끝남. ontology가 시각 열로 읽는 모양과 같음
- `hook_events`에는 도구 인자, 결과, 오류 글, `cwd`를 적지 않음. 비밀값이 들어올 길을 줄임

### 잠금

- 두 쪽 모두 WAL이고 `busy_timeout`은 5초임. Go는 `Open`이 이미 그렇게 엶
- Rust의 쓰기는 `BEGIN IMMEDIATE` 하나로 하고 그 안에서 표 준비, 버전 확인, 삽입을 함. 한 트랜잭션은 1,000줄까지
- 연결은 배치마다 열고 닫음. 오래 쥔 연결이 없어 Go의 저널 파일을 지우거나 옮긴 뒤에도 지워진 파일에 계속 쓰지 않음
- 트랜잭션 안에서 HTTP, 자식 프로세스, 다른 저널 열기를 하지 않음
- Rust는 `journal_mode`를 바꾸지 않음. WAL이 아니면 `JournalError::NotWal`로 쓰지 않음. `VACUUM`과 `wal_checkpoint`도 부르지 않음
- Go 프로세스 둘(각각 열기와 닫기 100번, 삽입 4,000번)과 Rust 프로세스 둘(각각 열기와 닫기 400번, 50줄씩 삽입)을 같은 파일에 함께 돌림. 오류 0, `runs` 4,020줄(처음의 20줄 포함), `hook_events` 40,000줄, `integrity_check`는 `ok` [실측, macOS]

### 버전 올리기

- `PRAGMA user_version`은 쓰지 않음. 파일 하나에 값이 하나라 두 구현이 나눠 가질 수 없음. Go는 열이 있는지로 판단하고 이 값을 읽지 않음
- Rust 표의 버전은 `journal_parts`의 `('daemon', 1)`로 둠
- 저널의 버전이 바이너리보다 크면 `JournalError::TooNew`로 쓰지 않음. 읽기는 함
- 저널의 버전이 작으면 같은 트랜잭션에서 올리고 버전을 고침
- Go가 은퇴할 때까지는 더하기(새 표, 기본값 있는 새 열)만 함. 이름 바꾸기, 지우기, 타입 바꾸기를 하지 않음
- Go의 표가 바뀌면 `testdata/journal/go-schema.sql`이 어긋나 Go 테스트가 실패함. 파일을 다시 쓰면 Rust 테스트가 새 모양으로 돎

### Go 표를 넘기는 절차(4단계가 따름)

1. `journal` 크레이트가 Go 표의 정의와 쓰기를 갖추고 `go-schema.sql`과 같은지 테스트로 봄
2. 프로젝트마다 Go `factory`의 타이머를 멈추고 닫히지 않은 실행이 없는지 확인함
3. 첫 Rust 쓰기가 `journal_parts`에 `('core', 1)`을 적음
4. 되돌릴 때는 그 프로젝트의 Rust `factory`를 멈추고 Go를 다시 켬. 더하기만 했으므로 Go가 그대로 엶

- 같은 저널의 `runs`를 두 구현이 함께 쓰는 때는 두지 않음. 이어 가기가 서로의 실행을 닫을 수 있음
- Rust `factory`가 `factoryd`를 거칠지, 재생용 임시 저널을 어떻게 만들지는 4단계 설계가 정함. 어느 쪽이든 `journal` 크레이트를 거침

### 공개 인터페이스

```rust
/// 배치마다 연결을 열고 닫는다. factoryd만 쓴다.
pub struct Writer { /* 경로 */ }
impl Writer {
    pub fn new(path: impl Into<PathBuf>) -> Writer;
    pub fn append(&self, records: &[Record]) -> Result<usize, JournalError>;
    /// Rust가 소유한 표에서 before(밀리초) 앞의 줄을 limit개까지 지운다.
    pub fn prune(&self, before: i64, limit: usize) -> Result<usize, JournalError>;
}

pub enum Record { Sample(DaemonSample), Hook(HookEvent) }

/// SQLITE_OPEN_READ_ONLY와 PRAGMA query_only=ON으로 연다. 쓰는 메서드가 없다.
pub struct Reader { /* 연결 */ }
impl Reader {
    pub fn open(path: &Path) -> Result<Reader, JournalError>;
    /// Go의 Journal.Board와 같다.
    pub fn board(&self) -> Result<Board, JournalError>;
    /// 표가 아직 없으면 빈 목록이다.
    pub fn samples(&self, since: i64) -> Result<Vec<DaemonSample>, JournalError>;
}

pub enum JournalError {
    Missing(PathBuf),
    NotAJournal(PathBuf),                      // SQLite가 아니거나 runs 표가 없음
    NotWal(String),
    TooNew { part: String, found: i64, known: i64 },
    Busy,                                      // 5초를 기다려도 잠금을 얻지 못함
    Sqlite(rusqlite::Error),
}
```

- WAL 저널을 읽기 전용으로 열면 옆에 `-wal`, `-shm` 파일이 생길 수 있고 읽기 연결은 닫을 때 이것을 치우지 않음 [3][실측]. `journal.db`의 내용은 그대로이고, 다음에 쓰기 연결이 닫힐 때 없어짐. 지금의 `ontology`도 같음

## 비밀값 가림(`redact`)

```rust
pub struct Redactor { /* 값의 변형들, 긴 것부터 */ }
impl Redactor {
    pub fn new<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Redactor;
    pub fn text(&self, s: &str) -> String;
    /// text와 같게 가리고 뒤의 줄 번호를 지킨다(단위 6)
    pub fn text_keeping_lines(&self, s: &str) -> String;
}
/// Go secretNames의 고정 이름과 같은 목록. crates/redact/src/env-names.txt를 읽는다.
pub fn base_env_names() -> impl Iterator<Item = &'static str>;
```

- 값으로 가림: Go `Redact`와 같이 긴 값부터 `***`로 바꿈. 8바이트보다 짧은 값은 Go처럼 넣지 않음
- 값마다 변형을 함께 넣음
  - Go `secretForms`의 꼴: 숨은 글(SPEC §5)을 지운 것, 줄바꿈을 LF나 CRLF로 통일한 것, 끝 공백을 뗀 것. 이 문서를 쓴 뒤 Go에 더해져(#94) 단위 3이 맞춤
  - 공백을 하나로 줄인 것. `ontology`의 표 출력이 값을 한 줄로 줄임
  - 여러 줄 값은 앞뒤 공백을 떼고 8바이트 이상인 줄마다. `-----BEGIN …-----`과 `-----END …-----` 줄은 뺌. 키마다 같은 글이고, 이 줄만 가리면 글에 든 다른 개인 키의 머리가 사라져 모양 규칙이 그 키를 놓침
  - JSON 문자열로 이스케이프한 것
- 모양으로 가림: `wiki::rules::secret_hits`가 찾는 종류(GitHub 토큰, `sk-` 키, Slack 토큰, AWS 액세스 키, 개인 키, 비밀번호 대입, 주소 안 자격 증명)를 `***`로 바꿈. 데몬이 값을 모르는 비밀값을 위한 두 번째 층임
- 값을 먼저, 모양을 나중에 바꿈. 모양을 먼저 바꾸면 아는 값의 일부만 가려져 나머지가 남음
- 비밀번호 대입은 값만, 주소 안 자격 증명은 비밀번호 자리만 바꿈(`password=***`, `postgres://u:***@…`). `secret_hits`가 넘기는 예시 도메인과 로컬 주소는 여기서도 넘김
- 데몬이 아는 값: `base_env_names()`와 `secret_env`의 환경변수, `FACTORYD_TOKEN`. 기본 이름 가운데 비어 있는 것은 시작할 때 이름만 표준 오류에 적음
- 개인 키는 `-----BEGIN`부터 `-----END` 줄까지, 끝 줄이 없으면 글 끝까지 바꿈

### 나가는 글의 입구

- MCP 결과와 훅 응답은 `factoryd::outgoing::Outgoing`으로만 만들 수 있음. 생성자가 `Redactor`를 받아 JSON 값의 문자열과 객체 키를 모두 가림
- 순서는 가리기, 자르기, 직렬화임. 자른 뒤에 가리면 앞부분만 남은 비밀값을 못 찾고, 직렬화한 뒤에 가리면 이스케이프된 값을 놓침
- 도구와 훅이 내는 오류 글도 같은 입구를 거침. 표준 오류의 로그도 `Redactor::text`를 거침
- 예외는 `rmcp`가 입력을 읽다가 내는 오류 글임. 부른 쪽이 보낸 값만 되돌리고 저널은 아직 읽기 전임

## MCP 읽기 도구

- 전송은 Streamable HTTP임. `StreamableHttpService`에 `NeverSessionManager`를 주고 `with_legacy_session_mode(false)`, `with_json_response(true)`, `enforce_origin_validation()`을 켬. 세션을 두지 않아 데몬을 다시 켜도 클라이언트가 이어서 부를 수 있음
- 서버 이름은 `factoryd`, 버전은 크레이트 버전. 적지 않으면 `rmcp`로 나감 [실측]
- 도구는 넷이고 모두 `readOnlyHint: true`, `openWorldHint: false`. Claude Code는 `readOnlyHint`인 도구를 함께 부르고, 끊긴 호출을 한 번 다시 부름 [6]
- 입력 타입은 모두 `#[serde(deny_unknown_fields)]`. 경로를 받는 인자는 없음
- 결과는 `CallToolResult::structured`(글과 `structuredContent` 둘 다)로 냄
- 읽기는 `spawn_blocking`에서 돌리고 함께 도는 수는 4개까지 [가정], 기다리는 시간은 10초까지 [가정]. 시간을 넘긴 일은 끝날 때까지 자리를 쥠
- 결과 글은 40,000자까지 [가정]. Claude Code가 50,000자를 넘는 결과를 파일로 옮기므로 그 아래로 둠 [6]. 글은 줄, 목록은 원소 경계에서 자르고 `truncated: true`를 냄

### `ontology_query`

입력

| 필드 | 타입 | 뜻 |
|---|---|---|
| `args` | 글 목록(1~32개, 하나에 500자까지) | `ontology` 명령줄에서 `-s`, `-d`, `-C`, `-json`을 뺀 나머지. 예: `["q", "merge-rate"]`, `["list", "run", "outcome=escalated"]` |
| `project` | 글, 선택 | 있으면 그 프로젝트의 저널(`-d`), 없으면 전체(`-C projects_dir`) |
| `format` | `text`(기본) 또는 `json` | `json`이면 `-json`을 앞에 더함 |

- 허용하는 옵션: `-sum`, `-wide`, `-share`, `-delta`, `-stat <값>`, `-ratio <조건>`
- 허용하는 명령: `types`, `list`, `count`, `show`, `q`, `check`, `report`
- 그 밖(`-s`, `-d`, `-C`, `-json`, `-csv`, `-fail`, `act`, `version`)은 `arg_not_allowed`. 파일을 고르는 옵션이 막히므로 다른 파일을 읽게 할 수 없음
- `ontology::cli::cli`를 그대로 부름. 스키마는 요청마다 읽으므로 고친 뒤 데몬을 다시 켤 일이 없음

출력: `{"exit_code": 0, "format": "text", "output": "...", "truncated": false}`. `json`이면 `output`이 JSON 값임. 종료 코드가 0이 아니면 `query_failed`이고 `message`는 CLI의 표준 오류에서 사용법을 뺀 글임

- 읽지 못한 옵션(값이 없는 `-stat` 등)도 `arg_not_allowed`임. 받는 옵션만 아는 해석기의 오류를 모두 거절로 보아, 해석기의 글이 바뀌어도 막힌 옵션이 지나가지 않음(단위 5에서 정함)

### `journal_status`

입력: `project`(선택). 없으면 모든 프로젝트.

출력

```json
{
  "projects": [{
    "project": "software-factory",
    "blocked": {"total": 1, "rows": [{"task_id": "42", "title": "...", "outcome": "escalated", "cause": "review_exhausted", "url": "", "since": "2026-12-24T01:02:03Z"}], "truncated": false},
    "waiting": {"total": 0, "rows": [], "truncated": false},
    "running": {"total": 0, "rows": [], "truncated": false}
  }],
  "daemon": {
    "version": "0.1.0", "pid": 4242, "started_at": "2026-12-23T00:00:00Z",
    "rss_bytes": 5242880, "rss_after_hour_bytes": 5111808, "rss_max_day_bytes": 5308416,
    "samples_error": "",
    "queued": 0, "dropped": 0, "write_errors": 0, "last_write_error": ""
  }
}
```

- 세 묶음의 뜻은 `SPEC §2-3` 「지금 상태」와 같음. 줄은 묶음마다 새것부터 50개까지, `total`은 전체 수
- 저널 하나를 읽지 못하면 그 프로젝트 자리에 `{"project": "...", "error": {"code": "...", "message": "..."}}`를 내고 나머지는 그대로 냄. 모두 실패하면 도구 오류임
- `rss_after_hour_bytes`는 시작 한 시간이 지나지 않았으면 `null`
- 아래는 단위 5에서 정함
  - 40,000자는 세 묶음의 `rows`가 차례로 나눠 씀. 프로젝트 목록을 원소째 자르면 `total`까지 없어지므로 묶음마다 `rows`를 자르고 `truncated`를 냄
  - `rss_after_hour_bytes`와 `rss_max_day_bytes`는 이 프로세스가 적은 표본만 봄. 뒤의 것은 지금 값도 넣어 견줌
  - `samples_error`는 `home` 저널의 표본을 읽지 못한 까닭임. `null`이 아직 한 시간이 안 된 것인지 읽지 못한 것인지를 가름
  - 끝난 때가 저널에 없는 줄은 `since`가 `null`임

### `wiki_check`

입력

| 필드 | 타입 | 뜻 |
|---|---|---|
| `check` | enum | `structure`, `uncited`, `stale_norms`, `repeated_findings`, `retire_candidates`, `conflicts`, `candidates`, `compression`, `similar`, `orphans`, `cold`, `newer_sources`, `superseded`, `weak_norms`, `overdue`, `co_trigger` |
| `days` | 정수, 선택 | `cold`의 날수. 다른 점검에 주면 `bad_input` |
| `since_days` | 정수, 선택 | `retire_candidates`에만 |
| `max_bytes` | 정수, 선택 | `co_trigger`에만 |

- `lint.py`의 옵션으로 바꿔 `wiki::cli::cli`를 부름(`structure`는 옵션 없음)
- 쓰는 점검(`--add-raw`, `--collect-runs`)과 파일을 받는 점검(`--unused-norms`, `--norm-effect`)은 enum에 없음
- 저장소는 `wiki::store::ReadOnly`로 감싸 넘김. `write`와 `append`가 늘 오류임

출력: `{"found": true, "lines": ["..."], "truncated": false}`. `found`는 종료 코드 1(적을 것이 있음)이고 도구 오류가 아님. 표준 오류가 있으면 `wiki_unavailable`

- 아래는 단위 6에서 정함
  - 저장소 폴더를 열지 못하면 `wiki_unavailable`. 점검은 없는 폴더를 빈 폴더로 보아 찾은 것이 없다고 답함
  - 저장소 안의 파일만 읽음. 링크와 `..`를 모두 따라간 위치가 밖이면 읽기, 크기, 존재 확인, 목록에서 모두 없는 파일로 다룸. 밖에 그 파일이 있는지에 따라 답이 갈리지 않음
    - 페이지가 밖으로 나가는 링크면 `wiki_unavailable`. `wiki/`, `norms/`, `raw/` 폴더가 그런 링크여도 같음
    - `raw/`의 원본, 원본 목록, `README.md` 같은 나머지 파일이 그런 링크면 없는 것으로 점검함
  - 모든 점검이 가린 글을 읽음. 본문을 80자나 300자에서 자르거나 줄을 `repr` 꼴로 적은 뒤에는 비밀값을 찾지 못함. 해시와 바이트 수만 `Store::original`로 원래 파일에서 구함
  - 페이지의 제목도 가린 이름으로 견줌. 이름에 비밀값이 든 파일은 근거나 원본 목록에 적힌 경로와 맞지 않아 없는 파일로 나올 수 있음
  - 1MiB를 넘는 파일과 이름 있는 파이프는 읽지 않고 `wiki_unavailable`. 상한은 해시와 바이트 수를 구할 때도 같음
  - `since_days`는 쓰인 규범의 목록이 있을 때만 쓰는 값이라 이 도구의 결과를 바꾸지 않음(`lint.py`도 같음)

### `wiki_search`

옛 구현이 없는 새 기능임.

입력: `query`(1~200자), `in`(`all` 기본, `wiki`, `norms`), `limit`(1~50, 기본 10)

- 찾는 곳은 `wiki/*.md`와 `norms/*.md`. `wiki/index.md`는 목차라 뺌. `raw/`와 `norms/runs/`는 찾지 않음
- `query`를 NFC로 바꾸고 소문자로 만든 뒤 공백으로 나눔(8개까지). 낱말이 모두 든 페이지만 고름. 파일 이름과 글 전체를 봄. 글자 그대로 찾고 형태소는 나누지 않음
- 차례는 제목에 든 낱말 수(많은 것부터), 나온 횟수(많은 것부터), 경로
- 저장소 밖으로 나가는 링크(`Store::escapes`)와 UTF-8이 아닌 파일은 읽지 않고 `skipped`에 경로를 적음

출력: `{"total": 3, "matches": [{"path": "wiki/셸 스크립트.md", "title": "셸 스크립트", "superseded": false, "hits": 5, "lines": [{"line": 12, "text": "..."}]}], "skipped": []}`. 줄은 페이지마다 셋까지, 한 줄은 200자까지. 가린 뒤에 자름

- 아래는 단위 6에서 정함
  - 글, 제목, 경로를 모두 가린 것에서 찾고 가린 것을 돌려줌. 그대로 찾으면 비밀값의 조각을 넣어 보며 `total`로 값을 알아낼 수 있음. 여러 줄이 `***` 하나로 바뀌면 빈 줄을 채워 줄 번호를 지킴
  - 낱말이 8개를 넘으면 `bad_input`. 같은 낱말은 한 번만 셈
  - `skipped`에는 파일이 아닌 것, 1MiB를 넘는 파일, 읽지 못한 파일도 적음
  - 결과가 상한을 넘으면 `truncated`가 참임. `matches`가 36,000자, `skipped`가 4,000자까지 씀

```rust
// crates/wiki/src/search.rs. 파일을 직접 열지 않는다
pub struct Query { /* 정규화한 낱말 */ }
impl Query { pub fn parse(text: &str) -> Result<Query, String>; }
pub enum Scope { All, Wiki, Norms }
pub fn search(st: &dyn Store, root: &Path, q: &Query, scope: Scope) -> Found;
```

### 도구 오류

도구 오류는 `isError: true`와 `{"error": {"code": "...", "message": "...", "truncated": false}}`로 냄. `message`도 40,000자에서 자름. 프로토콜 오류(없는 도구, JSON-RPC 모양)는 `rmcp`가 냄. 타입이 틀린 입력은 `rmcp`가 `isError: true`인 글로 냄 [실측]

| 코드 | 언제 | 부른 쪽이 할 일 |
|---|---|---|
| `bad_input` | 범위를 넘은 값, 점검에 맞지 않는 인자 | 고쳐서 다시 부름 |
| `arg_not_allowed` | `ontology_query`의 막힌 옵션이나 명령 | 고쳐서 다시 부름 |
| `unknown_project` | `projects_dir`에 없는 이름. `message`에 아는 이름을 적음 | 고쳐서 다시 부름 |
| `query_failed` | `ontology`가 0이 아닌 코드로 끝남 | 글을 보고 고침 |
| `journal_unavailable` | `JournalError`의 `Missing`, `NotAJournal`, `Sqlite` | 사람이 봄 |
| `wiki_unavailable` | 위키 파일을 읽지 못함 | 사람이 봄 |
| `busy` | 네 자리가 다 찼거나 `JournalError::Busy` | 잠시 뒤 다시 부름 |
| `timeout` | 10초를 넘김 | 범위를 줄임 |

### 쓰기 도구를 더할 때의 자리

- `/mcp`에는 읽기 도구만 둠. 쓰기 도구는 `/mcp/write`에 따로 열고 토큰도 `FACTORYD_WRITE_TOKEN`으로 나눔
- 읽기 도구의 타입 `ReadTools`는 `ReadState`(경로, `Redactor`, 데몬 상태의 읽기 손잡이)만 가짐. `Writer`와 쓰기 큐를 넣을 필드가 없음

## 훅

### `http`를 고른 이유

| | `http` | `mcp_tool` |
|---|---|---|
| 데몬이 꺼졌을 때 | 연결 실패가 곧 훅 실패 | MCP 서버가 연결된 상태여야 함 |
| 실패의 신호 | 2xx가 아닌 상태, 연결 실패, 타임아웃 | 도구 오류. 답이 너무 크면 따로 다룸 |
| `onFailure`가 있는 버전 | Claude Code 2.1.295부터 | 2.1.328부터 |
| 읽기 도구와의 관계 | 섞이지 않음 | 기록하는 도구를 `/mcp`에 열어야 함 |

- 네 줄 모두 `http`가 맞음. 특히 마지막 줄은 「읽기 도구만 엶」과 어긋남 [5]

### 종류별 요청, 응답, 실패 때 동작

| 이벤트 | matcher | 데몬이 하는 일 | 성공 응답 | `timeout` | `onFailure` | 데몬에 닿지 못하면 |
|---|---|---|---|---|---|---|
| `PreToolUse` | `Edit\|Write\|NotebookEdit` | 저널이 있는 폴더를 고치는지 판정하고 기록 | 200 빈 본문(의견 없음) 또는 200 거절 JSON | 5초 | `block` | 막음 |
| `PostToolUse` | 없음(모두) | 기록 | 200 빈 본문 | 2초 | `continue` | 지나감. 기록만 빠짐 |
| `PostToolUseFailure` | 없음(모두) | 기록 | 200 빈 본문 | 2초 | `continue` | 지나감. 기록만 빠짐 |
| `SessionEnd` | 없음(모두) | 기록 | 200 빈 본문 | 1초 | `continue` | 지나감. 이 이벤트는 막을 수 없음 |

- 실패는 연결 실패, 2xx가 아닌 상태, 타임아웃, 읽지 못하는 본문임 [5]
- `PreToolUse`를 막는 쪽으로 둔 까닭: 이 훅은 저널을 지키는 장치임. 데몬이 꺼졌을 때 지나가면 가장 필요한 때에 장치가 없음. 대가로 데몬이 꺼지면 그 체크아웃에서 편집이 모두 막힘. 푸는 법은 데몬을 켜거나 그 세션에서 훅을 끄는 것임(`claude --settings '{"disableAllHooks": true}'`)
- 나머지는 이미 일어난 일의 기록이라 막을 것이 없음
- 데몬이 `allow`를 내는 일은 없음. `allow`는 사용자의 권한 확인을 건너뜀 [5]
- `SessionStart`는 `http` 훅을 받지 않고 `Stop`은 `onFailure`가 듣지 않아 쓰지 않음 [5]
- 요구 버전은 Claude Code 2.1.295 이상임. 더 낮은 버전에서 `onFailure`를 어떻게 다루는지는 문서에 없음 [미확인]

### 요청에서 읽는 필드

| 필드 | 쓰는 곳 |
|---|---|
| `hook_event_name` | 분기. 표에 없는 값이면 400 `unknown_event` |
| `session_id` | 기록(64자까지) |
| `cwd` | 어느 프로젝트의 저널에 적을지. 저장하지 않음 |
| `tool_name` | 기록(가린 뒤 200자까지)과 판정 |
| `tool_input.file_path`, `tool_input.notebook_path` | `PreToolUse`의 판정. 저장하지 않음 |
| `duration_ms` | 기록 |

- 다른 필드는 읽지 않고 버림. 훅 입력에는 필드가 계속 늘어 모르는 필드를 거절하지 않음
- `NotebookEdit`의 경로 필드 이름은 훅 문서에 없음 [미확인: `notebook_path`]. `Edit`, `Write`, `NotebookEdit`인데 경로가 하나도 없으면 400이고 `block`이라 막힘

### `PreToolUse` 판정

```rust
// 판정. 파일을 모른다
pub enum Verdict { NoOpinion, Deny(&'static str) }
pub fn decide(target: &Path, state_dirs: &[PathBuf]) -> Verdict;
```

1. 경로에 `..`이 있으면 풀지 않고 거절. 없으면 실제 위치로 풂: 있는 폴더까지 `canonicalize`하고 아직 없는 나머지를 붙임. 상대 경로면 거절
2. `projects_dir/*/.factory`를 모두 `canonicalize`해 `state_dirs`로 둠
3. 상태 폴더 자체이거나 그 아래면 거절. 다만 `.factory/work/` 아래는 의견 없음. 에이전트가 일하는 폴더임
4. 그 밖은 의견 없음

거절 응답

```json
{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny",
 "permissionDecisionReason": "factoryd: 팩토리의 상태 폴더(.factory)는 직접 고치지 않습니다. 저널은 factory와 factoryd만 씁니다"}}
```

- 이유 글은 고정임. 요청의 경로나 내용을 되돌려 주지 않음
- `Bash`로 저널을 고치는 것, 상태 폴더 밖에서 저널에 건 하드 링크는 막지 못함
- 아래는 단위 7에서 정함
  - 경로를 푸는 일은 `hooks.rs`가 하고 `guard.rs`는 푼 경로만 견줌. `guard`를 순수 함수로 두기 위해서임
  - 풀 수 없는 경로는 이유 글을 따로 둠. 상대 경로 말고도 끊어진 링크, 읽지 못하는 폴더, 목록을 읽지 못하는 `projects_dir`이 여기에 듦. 끊어진 링크에 쓰면 링크가 가리키는 자리에 파일이 생김
  - `..`은 처음에 없는 폴더 뒤의 것만 거절하려 했으나 모두 거절함. `canonicalize`는 링크를 따라간 뒤 `..`을 처리하고 편집 도구는 글자로 먼저 정리할 수 있음. 링크 뒤에 `..`이 오면 둘이 다른 파일이라 판정이 저널을 놓침. Claude Code가 어느 쪽으로 여는지는 확인하지 않음 [미확인]
  - `..`의 이유 글은 `..` 없는 절대 경로로 다시 부르라고 적음. 설정의 `projects_dir`에 든 `..`은 풀어서 씀
  - 아직 없는 `.factory`도 지킴. `file_path`와 `notebook_path`가 모두 있으면 둘 다 봄
  - 판정할 도구는 `HOOKS` 표의 matcher에서 읽음. matcher를 넓힌 설정에서 온 다른 도구는 의견 없이 기록함. `tool_name`이 없으면 400

### 기록

- `cwd`를 `canonicalize`해 `checkouts`의 경로 가운데 가장 긴 것에 맞춤. 맞는 것이 없으면 적지 않고 200
- `decision`은 `PreToolUse`에서 `none` 또는 `deny`, `PostToolUse`는 `ok`, `PostToolUseFailure`는 `failed`, `SessionEnd`는 빈 값
- 200은 큐에 넣었다는 뜻임. 저널에 적혔다는 뜻이 아님. 쓰기 실패는 `journal_status`의 `write_errors`로 봄
- 큐가 가득 차면 503. `PreToolUse`는 기록하지 못해도 판정은 그대로 냄

### 훅 응답 상태

| 상태 | 언제 |
|---|---|
| 200 | 처리함 |
| 400 | JSON이 아님, `unknown_event`, 편집 도구인데 경로가 없음 |
| 401, 403, 413 | 「여는 주소」의 거르기 |
| 503 | 큐가 가득 참, 끝내는 중(`PreToolUse`는 끝내는 중일 때만) |

- `Content-Type`은 보지 않고 본문을 JSON으로 읽음
- 400과 503의 본문은 MCP 도구 오류와 같은 `{"error": {"code", "message", "truncated"}}`임. `unknown_event`만 받은 이벤트 이름을 가려서 옮겨 적음(단위 7에서 정함)
- `closing`은 큐를 닫은 뒤에만 나옴. 신호를 받고 도는 요청을 기다리는 5초 동안은 평소대로 판정하고 기록함(단위 7에서 정함)

### 설정 예시와 두는 곳

`examples/personal/factoryd/claude-settings.json`

```json
{
  "hooks": {
    "PreToolUse": [{"matcher": "Edit|Write|NotebookEdit", "hooks": [{
      "type": "http", "url": "http://127.0.0.1:7410/hooks", "timeout": 5, "onFailure": "block",
      "headers": {"Authorization": "Bearer $FACTORYD_TOKEN"}, "allowedEnvVars": ["FACTORYD_TOKEN"]}]}],
    "PostToolUse": [{"hooks": [{
      "type": "http", "url": "http://127.0.0.1:7410/hooks", "timeout": 2, "onFailure": "continue",
      "headers": {"Authorization": "Bearer $FACTORYD_TOKEN"}, "allowedEnvVars": ["FACTORYD_TOKEN"]}]}],
    "PostToolUseFailure": [{"hooks": [{
      "type": "http", "url": "http://127.0.0.1:7410/hooks", "timeout": 2, "onFailure": "continue",
      "headers": {"Authorization": "Bearer $FACTORYD_TOKEN"}, "allowedEnvVars": ["FACTORYD_TOKEN"]}]}],
    "SessionEnd": [{"hooks": [{
      "type": "http", "url": "http://127.0.0.1:7410/hooks", "timeout": 1, "onFailure": "continue",
      "headers": {"Authorization": "Bearer $FACTORYD_TOKEN"}, "allowedEnvVars": ["FACTORYD_TOKEN"]}]}]
  }
}
```

- 두는 곳은 사람이 쓰는 체크아웃의 `.claude/settings.local.json`임. 팩토리는 저장소를 새로 clone하므로 커밋하지 않은 이 파일이 에이전트에게 가지 않음
- `.claude/settings.json`에 커밋하지 않음. 에이전트 컨테이너에서는 데몬에 닿지 못해 `block`인 훅이 편집을 모두 막음
- `~/.claude/settings.json`에도 두지 않음. 호스트 방식 에이전트는 `FACTORYD_TOKEN`이 지워진 환경에서 돌아 401을 받고 편집이 모두 막힘
- MCP 서버 등록도 저장소의 `.mcp.json`에 두지 않음. `claude -p`는 묻지 않고 그 서버를 읽음 [6]. 체크아웃의 local 범위에 더함

`examples/personal/factoryd/mcp.json`

```json
{"type": "http", "url": "http://127.0.0.1:7410/mcp", "headers": {"Authorization": "Bearer ${FACTORYD_TOKEN}"}}
```

```sh
claude mcp add-json factoryd "$(cat examples/personal/factoryd/mcp.json)" --scope local
```

## 안전장치와 테스트

장치를 빼면 실패해야 하는 테스트임. 파일 이름은 「파일별 변경 목록」에 있음.

| 안전장치 | 테스트 |
|---|---|
| Rust에서 저널에 쓰는 곳은 `journal`을 거친 `factoryd` 하나 | `only_factoryd_depends_on_journal`(모든 `crates/*/Cargo.toml`을 읽음) |
| 다른 크레이트가 쓰기 연결을 열지 않음 | `only_journal_opens_writable_connections`(`crates/*/src`에서 `SQLITE_OPEN_READ_WRITE`, `Connection::open(`을 찾음. `journal/src/writer.rs`와 `#[cfg(test)]` 아래는 뺌) |
| 두 번째 데몬이 시작하지 못함 | `second_daemon_is_refused` |
| `Reader`로 쓸 수 없음 | `reader_connection_rejects_writes` |
| Rust가 저널 파일을 만들지 않음 | `writer_does_not_create_a_missing_journal` |
| Rust가 Go의 표를 바꾸지 않음 | `append_leaves_go_tables_unchanged`(앞뒤로 `sqlite_master`의 Go 표와 행을 견줌) |
| WAL이 아닌 저널에 쓰지 않음 | `writer_refuses_non_wal_journal` |
| 새 버전의 표에 옛 바이너리가 쓰지 않음 | `writer_refuses_newer_part_version` |
| 결함이 있는 SQLite를 쓰지 않음 | `bundled_sqlite_has_the_wal_reset_fix`(`rusqlite::version_number() >= 3_051_003`) |
| Go가 Rust 표가 든 저널을 그대로 엶 | Go `TestOpen_KeepsRustTables` |
| Go 표의 정의가 바뀌면 드러남 | Go `TestSchema_MatchesSharedDump` |
| Go와 Rust가 함께 써도 잃는 줄이 없음 | `go_and_rust_write_side_by_side`(`JOURNAL_GO_BIN`이 있을 때. CI가 늘 줌) |
| MCP 도구가 모두 읽기 표시를 가짐 | `every_tool_is_marked_read_only` |
| MCP 도구가 저널, 위키, 작업 폴더를 바꾸지 않음 | `tools_leave_projects_and_wiki_unchanged`(도구마다 성공과 실패를 부르고 앞뒤 파일 해시를 견줌. `-wal`, `-shm`은 뺌) |
| 읽기 도구가 쓰기 손잡이를 갖지 못함 | `read_state_has_no_writer`(`mcp.rs`와 `tools/`에 `Writer`, `Recorder`가 나오지 않음) |
| 위키의 읽기 전용 저장소가 쓰기를 거절 | `read_only_store_refuses_writes` |
| 쓰는 점검과 파일을 받는 점검이 도구에 없음 | `wiki_check_has_no_writing_or_file_check` |
| 위키 도구가 저장소 밖을 읽지 않음 | `wiki_tools_stay_inside_the_repository`(페이지, 원본, 목록, 폴더의 링크와 근거의 `..`. 점검 16개와 검색) |
| 검색으로 파일 이름의 비밀값을 알아내지 못함 | `names_do_not_reveal_secrets_to_search` |
| 가림 시간이 글 크기에 비례함 | `keeping_lines_takes_time_in_proportion_to_size` |
| 큰 파일과 파이프가 도구를 멈추지 못함 | `huge_wiki_files_are_reported_not_read`, `wiki_pipes_are_reported_not_read` |
| 가려 읽어도 해시와 바이트 수가 파일과 같음 | `hashes_and_sizes_come_from_the_file` |
| `ontology_query`로 다른 파일을 고르지 못함 | `ontology_query_refuses_path_options`(`-s`, `--s`, `-d=x`, `-C`, `-ratio` 값 뒤에 숨긴 것) |
| 데몬이 루프백이 아닌 주소로 시작하지 않음 | `refuses_non_loopback_listen`(`0.0.0.0`, `[::]`, 사설 주소, 호스트 이름. 종료 코드 2이고 소켓을 열지 않음) |
| 토큰 없이 부르지 못함 | `every_route_needs_the_token`(`/healthz`만 예외) |
| 다른 `Host`나 `Origin`을 거절 | `foreign_host_and_origin_are_refused`(`/mcp`와 `/hooks` 둘 다) |
| 훅 종류마다 실패 때 동작이 정해져 있음 | `settings_example_matches_the_hook_table`(예시 JSON의 이벤트, `timeout`, `onFailure`를 코드의 `HOOKS` 표와 견줌. 한쪽에만 있는 이벤트도 실패) |
| 판정하지 못한 편집 훅이 2xx로 나가지 않음 | `unjudged_edit_is_not_a_success`(깨진 JSON, 경로 없음, 토큰 없음, 끝내는 중) |
| 상태 폴더 편집을 거절 | `edits_under_a_state_dir_are_denied`(심볼릭 링크, 링크 뒤의 것을 포함한 `..`, 아직 없는 파일, `.factory/work/`는 의견 없음) |
| 데몬이 `allow`를 내지 않음 | `hook_never_answers_allow` |
| MCP 결과에 비밀값이 남지 않음 | `every_tool_masks_planted_secrets`(저널의 제목·주소, 위키 페이지, 스키마 오류에 심음. `tools/list`의 이름마다 사례가 없으면 실패) |
| 훅 응답과 기록에 비밀값이 남지 않음 | `hooks_mask_planted_secrets`(`tool_name`, 경로, `session_id`에 심고 응답 본문과 `hook_events`를 봄) |
| 자르기 전에 가림 | `secrets_are_masked_before_cutting`(값이 자르는 경계에 걸침) |
| Go와 같은 값을 같은 글로 가림 | `matches_go_on_shared_cases`, Go `TestRedact_SharedCases` |
| 모양 규칙이 위키 점검보다 좁지 않음 | `masks_every_shape_wiki_flags`(가린 글에 `secret_hits`가 0) |
| 가릴 이름이 Go와 같음 | Go `TestSecretNames_MatchRustList` |
| `FACTORYD_TOKEN`이 에이전트에 가지 않음 | Go `TestSecrets_IncludesFactorydToken` |
| 쓰기 실패가 성공으로 보이지 않음 | `write_errors_show_up_in_status` |

- 소스를 글로 찾는 테스트 셋은 지우기 쉬운 장치라 이름이 바뀌어도 걸리게 0건이면 실패하는 반대쪽 단언을 함께 둠(예: `writer.rs`에서는 1건 이상 나와야 함)
- `only_factoryd_depends_on_journal`은 단위 2에서 의존하는 크레이트가 0개인지 보고, 단위 4가 `factoryd` 하나인지로 바꿈

## 대조

| 도구 | 견주는 상대 | 방법 |
|---|---|---|
| `ontology_query` | Go `ontology`가 쓴 골든 | `testdata/ontology/cases.txt`에서 도구로 적을 수 있는 사례(허용한 옵션과 명령, 기본 스키마, 저널 `alpha.db`·`beta.db`나 `projects`)를 골라 부르고 종료 코드와 표준 출력을 견줌. 단위 5의 구현이 578개를 고르고 500개보다 적게 고르면 실패 |
| `journal_status` | Go `Journal.Board` | `testdata/journal/fixture.sql`로 만든 저널을 Go와 Rust가 읽고 같은 `board.json`과 견줌 |
| `wiki_check` | Python `lint.py` | 도구가 부르는 `wiki::cli::cli`는 2단계 대조가 이미 봄. 도구 쪽은 enum마다 바뀐 인자와 결과가 `wiki::cli::cli`에 `lint.py`의 옵션을 준 것과 같은지 `testdata/wiki/golden.json`의 폴더에서 봄 |
| `wiki_search` | 없음 | 새 기능. 고정 폴더의 기대 결과로 봄 |
| 가림 | Go `Redact` | `testdata/redact/cases.json`을 두 쪽이 읽음 |

- `testdata/ontology/golden/expected-diff.txt`의 허용 차이는 도구에도 그대로 적용함
- `board.json`과 `go-schema.sql`은 Go 테스트가 `UPDATE_JOURNAL_GOLDEN=1`일 때만 씀. Rust로 쓰지 않음(`docs/러스트-이전.md`의 규칙)

## 파일별 변경 목록

구현 작업은 이 목록을 수정 범위로 삼음. 단위 번호는 「작업 단위」에 있음. `Cargo.lock`은 의존성을 바꾸는 단위마다 함께 바뀜.

| 파일 | 단위 | 바꾸는 것 |
|---|---|---|
| `crates/ontology/Cargo.toml` | 1 | `rusqlite` 0.44 |
| `crates/ontology/src/store.rs` | 1 | `extended_code` 세 곳에 `.get()`, SQLite 버전 테스트 |
| `crates/journal/Cargo.toml` | 2 | 새 크레이트. `rusqlite` 0.44 |
| `crates/journal/src/lib.rs`, `crates/journal/src/error.rs` | 2 | 공개 인터페이스, `JournalError` |
| `crates/journal/src/daemon.sql` | 2 | Rust가 소유한 표 |
| `crates/journal/src/writer.rs`, `crates/journal/src/reader.rs` | 2 | 쓰기, 읽기 |
| `crates/journal/tests/coexist.rs`, `crates/journal/tests/boundary.rs` | 2 | Go와 함께 쓰기, 크레이트 경계 |
| `internal/journal/rustshare_test.go` | 2 | `TestSchema_MatchesSharedDump`, `TestOpen_KeepsRustTables`, `TestBoard_MatchesSharedGolden` |
| `internal/journal/testdata/writer/main.go` | 2 | 대조용으로 저널에 쓰는 작은 Go 프로그램 |
| `testdata/journal/go-schema.sql`, `testdata/journal/fixture.sql`, `testdata/journal/board.json` | 2 | 두 구현이 함께 읽는 자료 |
| `.github/workflows/ci.yml` | 2 | `rust` 작업에 `setup-go`와 대조용 Go 프로그램 빌드, `JOURNAL_GO_BIN` |
| `SPEC.md` | 2, 4, 5, 6, 7 | §3에 Rust가 소유한 표와 공존 규칙, 데몬과 훅 절. 5가 MCP 읽기 도구 절, 6이 위키 도구 둘 |
| `docs/지도.md` | 2, 8 | 저널을 쓰는 쪽과 데몬 줄 |
| `crates/redact/Cargo.toml`, `crates/redact/src/lib.rs`, `crates/redact/src/shapes.rs` | 3, 6 | 새 크레이트. 6이 `text_keeping_lines`를 더함 |
| `crates/redact/src/env-names.txt` | 3, 4 | 가릴 환경변수의 기본 이름. 4가 `FACTORYD_TOKEN`을 더함(`TestSecretNames_MatchRustList`가 Go와 같은 목록인지 봄) |
| `crates/redact/tests/shared.rs` | 3 | Go와의 대조, `wiki` 규칙과의 대조 |
| `testdata/redact/cases.json` | 3 | 두 구현이 함께 읽는 사례 |
| `internal/pipeline/redactshare_test.go` | 3 | `TestRedact_SharedCases` |
| `cmd/factory/secrets_test.go` | 3, 4 | `TestSecretNames_MatchRustList`, `TestSecrets_IncludesFactorydToken` |
| `cmd/factory/main.go` | 4 | `secretNames`에 `FACTORYD_TOKEN` |
| `crates/factoryd/Cargo.toml` | 4, 5, 6 | 새 크레이트. `rmcp`와 `ontology`는 5, `wiki`는 6에서 더함 |
| `crates/factoryd/src/main.rs`, `crates/factoryd/src/lib.rs` | 4, 5, 6, 7 | 명령, 종료 코드. 5가 `lib.rs`에서 도구가 읽을 것을 라우터에 넘기고 6이 위키 경로, 7이 훅이 쓸 것을 더함 |
| `crates/factoryd/src/config.rs`, `crates/factoryd/src/projects.rs`, `crates/factoryd/src/lock.rs` | 4 | 설정, 프로젝트 찾기, 잠금 |
| `crates/factoryd/src/http.rs` | 4, 5, 7 | 라우터와 거르기. 5가 `/mcp`, 7이 `/hooks`를 더함 |
| `crates/factoryd/src/outgoing.rs` | 4 | 나가는 글의 입구 |
| `crates/factoryd/src/recorder.rs`, `crates/factoryd/src/rss.rs` | 4 | 쓰기 큐, 표본, 지우기. 5가 `recorder.rs`에 기다리는 수를 더함 |
| `crates/factoryd/tests/serve.rs` | 4, 5, 7 | 시작 거절, 토큰, 잠금, 끝내기, 표본. 5에서 `/mcp`의 404가 406(`Accept` 없음), 7에서 `/hooks`의 404가 400(JSON이 아님)이 됨 |
| `examples/personal/factoryd/factoryd.toml`, `examples/personal/systemd/factoryd.service` | 4 | 설정 예시, 사용자 서비스 |
| `crates/factoryd/src/mcp.rs` | 5, 6 | 서버와 도구 목록 |
| `crates/factoryd/src/tools/mod.rs`, `crates/factoryd/src/tools/ontology.rs`, `crates/factoryd/src/tools/status.rs` | 5, 6 | 공통(자르기, 동시 실행 수, 오류)과 도구 둘. 6이 `mod.rs`에 위키 경로와 `wiki_unavailable`을 더함 |
| `crates/factoryd/tests/mcp.rs` | 5, 6 | 도구 테스트와 대조 |
| `examples/personal/factoryd/mcp.json` | 5 | 서버 등록 예시 |
| `crates/wiki/src/store.rs`, `crates/wiki/src/lib.rs` | 6 | `ReadOnly`, `Store::original`과 `Store::shown`, 모듈 등록 |
| `crates/wiki/src/search.rs`, `crates/wiki/src/lint.rs` | 6 | 검색, `glob_md`를 `pub(crate)`로. 해시와 바이트 수는 `original`, 제목은 `shown`으로 |
| `crates/factoryd/src/tools/wiki.rs` | 6 | 도구 둘 |
| `crates/factoryd/src/hooks.rs`, `crates/factoryd/src/guard.rs` | 7 | 훅 표와 응답, 편집 판정 |
| `crates/factoryd/tests/hooks.rs` | 7 | 훅 테스트 |
| `examples/personal/factoryd/claude-settings.json` | 7 | 훅 설정 예시 |
| `docs/위협.md` | 4, 7 | 로컬 데몬으로 들어오는 길과 막지 못하는 것 |
| `docs/운영.md` | 4, 5, 7 | 데몬 켜기와 끄기, 토큰, 편집이 막혔을 때. 5가 지금 있는 기능의 한 줄 |
| `docs/결정.md` | 2, 7 | 같은 파일을 함께 쓰는 까닭, `http` 훅과 `block`을 고른 까닭 |
| `docs/러스트-이전.md` | 1~8 | 「진행」에 단위마다 한 줄, 8에서 3단계 끝남 |
| `README.md` | 8 | 「상시 데몬」 절 |

- 기대값이 달라지는 기존 테스트는 단위 4의 `cmd/factory/pollscript_test.go` 하나임. `systemd/*.service`가 모두 `poll.sh`를 부른다고 보던 것에서 `factoryd.service`를 갈라 데몬 명령과 `EnvironmentFile`을 봄. `rusqlite`를 올린 사본에서 `ontology`의 기존 테스트가 그대로 통과함 [실측]. `secretNames`에 이름을 더해도 `cmd/factory/secrets_test.go`의 `clearSecretEnv`가 목록을 읽어 비우므로 기존 단언은 그대로임 [미확인: 단위 4에서 `go test ./...`로 확인]
- `SPEC.md`, `testdata/`는 팩토리 에이전트의 보호 경로임. 사람이 맡긴 구현이라 위 목록에 있는 것만 고침

### 다른 작업과 겹치는 파일

| 파일 | 겹치는 작업 | 나누는 법 |
|---|---|---|
| `internal/pipeline/secrets.go` | #57(CR이 든 비밀값), #58(자르기 전에 가리기) | 그 이슈가 고침. 3단계는 고치지 않음. `cases.json`에는 두 구현이 지금 같은 사례만 두고, #57이 병합되면 그 PR이 CR 사례를 더함 |
| `internal/journal/journal.go` | #61(지적의 비밀값 가림)과 표를 더하는 작업 | 그 작업이 고침. 표 정의가 바뀌면 같은 PR이 `testdata/journal/go-schema.sql`을 다시 씀 |
| `crates/journal` | 4단계(#8) | 3단계가 만들고 4단계가 Go 표의 쓰기를 더함 |
| `docs/러스트-이전.md`, `SPEC.md` | 4단계(#8) | 3단계의 절만 고침 |

## 공통 검증 명령

CI의 `check`, `rust` 작업과 같음. 단위마다 이것을 먼저 돌림.

```sh
test -z "$(gofmt -l .)" && go vet ./... && golangci-lint run ./... && go test ./... && go run ./checks/retired scan
cargo fmt --all --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked
```

- `rust` 작업의 타임아웃은 20분임. 크레이트가 늘어 15분을 넘기면 그 단위에서 30분으로 올림

## 확인하지 못하는 것

- 실제 Claude Code가 `http` 훅과 이 MCP 서버를 부르는 것. 형식과 실패 처리는 공식 문서로만 확인함. 단위 7과 8에서 확인함
- `NotebookEdit` 훅 입력의 경로 필드 이름. 문서에 없음
- Claude Code가 HTTP 요청에 `Origin`을 넣는지. 넣으면 403이 되어 단위 5에서 바로 드러남
- 리눅스에서의 함께 쓰기와 RSS. 실측은 macOS에서 함. 단위 2의 CI와 단위 8에서 확인함
- SQLite의 WAL 결함을 Rust와 Go가 함께 쓸 때 다시 만들어 보는 것. 고쳐진 버전을 쓰는 것으로 갈음함
- 큐 크기, 표본 간격, 보관 날수, 자르는 길이가 알맞은지. 근거 없이 정한 값이고 운영 기록을 본 뒤 고침
- 인코딩하거나 쪼갠 비밀값, Go가 이미 잘라 적어 앞부분만 남은 비밀값(#58), 데몬이 이름도 모양도 모르는 비밀값은 가리지 못함
- 같은 사용자 권한의 프로세스가 토큰을 읽어 데몬을 부르는 것은 막지 못함. 얻는 것은 읽기와 훅 기록뿐임

## 참고

확인한 날은 2026-12-24임.

1. `rmcp` 버전과 배포일: https://crates.io/api/v1/crates/rmcp, API: https://docs.rs/rmcp/3.17.0/rmcp/
2. `rmcp` 기능 목록과 `chrono`를 빼는 법: https://docs.rs/crate/rmcp/3.17.0
3. SQLite WAL, 결함은 11절, 읽기 전용 열기는 5절, `SQLITE_BUSY`는 9절: https://sqlite.org/wal.html
4. MCP 전송의 보안 절(`Origin`, 루프백, 인증): https://modelcontextprotocol.io/specification/2025-11-25/basic/transports
5. Claude Code 훅(`http`와 `mcp_tool` 필드, `onFailure`, HTTP 응답, 이벤트별 형식과 지원하는 훅 타입): https://code.claude.com/docs/en/hooks
6. Claude Code MCP(HTTP 서버와 헤더, 결과 크기, `readOnlyHint`, 범위): https://code.claude.com/docs/en/mcp
7. `File::try_lock`: https://doc.rust-lang.org/std/fs/struct.File.html#method.try_lock
8. `rusqlite` 0.44: https://docs.rs/rusqlite/0.44.0/rusqlite/
9. `memory-stats` 1.2: https://docs.rs/memory-stats/1.2.0/memory_stats/

## 작업 단위

앞 단위만 병합돼도 main이 빌드되고 Go의 동작은 그대로임. 1부터 8까지 차례로 하고, 3은 1과 함께 해도 됨. PR 본문 첫 줄은 1~7이 `Refs #7`, 8이 `Closes #7`.

| 단위 | 이슈 제목 안 | 범위 | 범위 밖 | 선행 |
|---|---|---|---|---|
| 1 | [Rust 이전] SQLite WAL 결함 수정 버전으로 업그레이드 | `rusqlite` 0.44와 그에 따른 `ontology` 수정 | 쓰기, 새 크레이트 | 없음 |
| 2 | [Rust 이전] journal 크레이트와 Go 저널 공존 구현 | `journal` 크레이트, 공존 규칙의 테스트와 CI | 데몬, Go 표 쓰기 | 1 |
| 3 | [Rust 이전] 비밀값 가림 redact 크레이트 구현 | `redact` 크레이트, Go와 함께 읽는 사례 | Go의 가림 고치기(#57, #58, #61) | 없음 |
| 4 | [Rust 이전] factoryd 상시 데몬과 RSS 기록 구현 | 설정, 루프백과 토큰, 잠금, 쓰기 큐, 표본, `/healthz`, systemd 예시 | `/mcp`, `/hooks` | 2, 3 |
| 5 | [Rust 이전] MCP 저널 질의·상태 도구 구현 | `/mcp`, `ontology_query`, `journal_status` | 위키 도구, 쓰기 도구 | 4 |
| 6 | [Rust 이전] MCP 위키 점검·검색 도구 구현 | `ReadOnly` 저장소, `wiki_check`, `wiki_search` | `raw/` 검색, 원본 등록 | 5 |
| 7 | [Rust 이전] Claude Code 훅 수신과 저널 보호 구현 | `/hooks`, 편집 판정, 기록, 설정 예시 | `Bash` 판정, 팩토리 에이전트의 훅 | 4, 6 |
| 8 | [Rust 이전] factoryd 24시간 실행과 연결 확인 | 서버에서 하루 돌린 결과, 실제 Claude Code 연결, 문서 마무리 | 코드 변경. 결함이 나오면 새 이슈 | 6, 7 |

단위마다 고칠 파일은 「파일별 변경 목록」의 단위 열을 따름. 아래 명령은 공통 검증 명령 다음에 돌리고, 따로 적지 않으면 기대는 종료 코드 0임.

### 단위 1

```sh
cargo test --locked -p ontology
cargo tree --locked -i libsqlite3-sys        # 0.41.0 하나만 나옴
ONTOLOGY_GO_BIN=<Go ontology 바이너리> cargo test --locked -p ontology parity_with_go
```

- 안전장치: `bundled_sqlite_has_the_wal_reset_fix`. `rusqlite`를 0.37로 되돌리면 실패
- Go 바이너리는 ontology 저장소에서 `go build`로 만듦. 골든을 쓴 뒤 Go 쪽이 바뀌었으면 골든 대조(`ONTOLOGY_GO_BIN` 없이)가 기준임

### 단위 2

```sh
go build -o /tmp/journalwriter ./internal/journal/testdata/writer
JOURNAL_GO_BIN=/tmp/journalwriter cargo test --locked -p journal
go test ./internal/journal -run 'TestSchema_MatchesSharedDump|TestOpen_KeepsRustTables|TestBoard_MatchesSharedGolden' -count=1 -v
```

- 기대: `go_and_rust_write_side_by_side`가 Go 프로세스 둘과 Rust 쓰기 둘을 함께 돌려 오류 0, 줄 수 일치, `integrity_check`가 `ok`
- CI의 `rust` 작업 로그에서 이 테스트가 건너뛰지 않고 돈 것을 확인함
- 안전장치: 「안전장치와 테스트」의 첫 줄부터 `go_and_rust_write_side_by_side`까지에서 `second_daemon_is_refused`(단위 4)와 `bundled_sqlite_has_the_wal_reset_fix`(단위 1)를 뺀 것

### 단위 3

```sh
cargo test --locked -p redact
go test ./internal/pipeline ./cmd/factory -run 'TestRedact_SharedCases|TestSecretNames_MatchRustList' -count=1 -v
```

- 안전장치: `matches_go_on_shared_cases`, `masks_every_shape_wiki_flags`, `TestRedact_SharedCases`, `TestSecretNames_MatchRustList`

### 단위 4

```sh
cargo test --locked -p factoryd
go test ./cmd/factory -run TestSecrets -count=1
cargo build --locked --release -p factoryd
FACTORYD_TOKEN=$(openssl rand -hex 32) target/release/factoryd serve -c <설정 파일> &
curl -s http://127.0.0.1:7410/healthz                    # ok
curl -s -o /dev/null -w '%{http_code}\n' -X POST http://127.0.0.1:7410/mcp    # 401
sqlite3 -readonly <home 저널> 'select pid, rss_bytes from daemon_samples order by id desc limit 1'
ps -o rss= -p <pid>                                      # KiB. 위 값과 견줌
factory -C <projects_dir> status                         # 데몬이 도는 동안에도 전과 같음
```

- 기대: 표본의 `pid`가 데몬의 것이고 `rss_bytes/1024`가 `ps`의 값과 2배 안쪽. 재는 법이 달라 같은 값은 아님(실측에서 6.0MiB와 4.9MiB)
- `listen`을 `0.0.0.0:7410`으로 바꾸면 종료 코드 2
- 안전장치: `second_daemon_is_refused`, `refuses_non_loopback_listen`, `every_route_needs_the_token`, `foreign_host_and_origin_are_refused`, `TestSecrets_IncludesFactorydToken`
- 5와 7이 경로를 더하기 전에도 거르기 층은 없는 경로에 걸림. 토큰 없이 부르면 404보다 401이 먼저 나옴

### 단위 5

```sh
cargo test --locked -p factoryd --test mcp
call() { curl -s -H "Authorization: Bearer $FACTORYD_TOKEN" -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' -d "$1" http://127.0.0.1:7410/mcp; }
call '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' | jq -r '.result.tools[].name'
diff <(call '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ontology_query","arguments":{"args":["q","merge-rate"]}}}' \
        | jq -rj .result.structuredContent.output) \
     <(<Go ontology 바이너리> -s <schema> -C <projects_dir> q merge-rate)
call '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"journal_status","arguments":{}}}' \
  | jq '.result.structuredContent.projects[] | {project, blocked: .blocked.total, waiting: .waiting.total, running: .running.total}'
factory -C <projects_dir> status                         # 묶음마다 수가 위와 같음
```

- 기대: 도구 이름 둘, `diff` 출력 없음, 골든 대조 사례 500개 이상
- 안전장치: `every_tool_is_marked_read_only`, `tools_leave_projects_and_wiki_unchanged`, `read_state_has_no_writer`, `ontology_query_refuses_path_options`, `every_tool_masks_planted_secrets`, `secrets_are_masked_before_cutting`, `write_errors_show_up_in_status`

### 단위 6

```sh
cargo test --locked -p wiki -p factoryd
WIKI_LINT_REPO=<llm-wiki 저장소> cargo test --locked -p wiki --test parity
diff <(call '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"wiki_check","arguments":{"check":"orphans"}}}' \
        | jq -r '.result.structuredContent.lines[]') \
     <(python3 <llm-wiki 저장소>/tools/lint.py --orphans)
call '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"wiki_search","arguments":{"query":"셸","limit":50}}}' \
  | jq '.result.structuredContent.total'
git -C <llm-wiki 저장소> status --porcelain              # 부르기 전과 같음
```

- `call`은 단위 5의 것임. 기대: `diff` 출력 없음, 도구 이름 넷
- 안전장치: `read_only_store_refuses_writes`, `wiki_check_has_no_writing_or_file_check`. `tools_leave_projects_and_wiki_unchanged`와 `every_tool_masks_planted_secrets`에 새 도구의 사례를 더함. 저장소 밖, 파일 이름, 가림 시간, 크기 상한, 원래 바이트의 테스트는 「안전장치와 테스트」의 표에 있음

### 단위 7

```sh
cargo test --locked -p factoryd --test hooks
hook() { curl -s -w '\n%{http_code}\n' -H "Authorization: Bearer $FACTORYD_TOKEN" -d "$1" http://127.0.0.1:7410/hooks; }
hook '{"hook_event_name":"PreToolUse","session_id":"s","cwd":"<체크아웃>","tool_name":"Write","tool_input":{"file_path":"<projects_dir>/software-factory/.factory/journal.db"}}'   # deny, 200
hook '{"hook_event_name":"PreToolUse","session_id":"s","cwd":"<체크아웃>","tool_name":"Write","tool_input":{"file_path":"<체크아웃>/README.md"}}'    # 빈 본문, 200
hook '{"hook_event_name":"PreToolUse","session_id":"s","cwd":"<체크아웃>","tool_name":"Write","tool_input":{}}'                                      # 400
sleep 2; sqlite3 -readonly <저널> 'select event, tool, decision from hook_events order by id desc limit 2'
```

- 실제 Claude Code로 한 번: 예시 설정을 체크아웃의 `.claude/settings.local.json`에 두고, 데몬이 켜진 때의 편집은 되고 끈 때의 편집은 `onFailure is "block"` 오류로 막히는지 봄. 못 돌리면 PR의 「미확인」에 적고 단위 8에서 함
- 견줄 옛 구현은 없음
- 안전장치: `settings_example_matches_the_hook_table`, `unjudged_edit_is_not_a_success`, `edits_under_a_state_dir_are_denied`, `hook_never_answers_allow`, `hooks_mask_planted_secrets`, `foreign_host_and_origin_are_refused`에 `/hooks` 사례

### 단위 8

```sh
systemctl --user enable --now factoryd.service
sqlite3 -readonly <home 저널> "select count(*), min(rss_bytes), max(rss_bytes) from daemon_samples where pid = <pid>"
sqlite3 -readonly <home 저널> 'pragma integrity_check'
claude mcp list                                          # factoryd가 연결됨
```

- 기대: 24시간에 표본 280개 이상, 시작 한 시간 뒤와 마지막의 RSS 차이가 2MB 안쪽 [가정], `integrity_check`가 `ok`, `write_errors`와 `dropped`가 0
- 그동안 `factory-poll.timer`를 함께 돌려 Go의 `poll.log`에 저널 잠금 오류가 없는지 봄
- 단위 7에서 못 한 실제 훅 확인(편집 허용, 상태 폴더 거절, 데몬이 꺼졌을 때 막힘)과 `NotebookEdit` 한 번
- 결과 숫자를 `docs/러스트-이전.md` 「진행」에 적고 3단계를 끝냄. 안전장치 테스트는 더하지 않음
- 서버와 구독 계정이 있어야 하는 일이라 사람이 함께 함
