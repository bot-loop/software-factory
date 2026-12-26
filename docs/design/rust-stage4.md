# Rust 이전 4단계 설계: 팩토리 본체

- 이슈: #8. #11의 남은 부분도 단위 13에서 함께 함
- 기준 커밋: `8e9f8e3`
- 배경: `docs/러스트-이전.md`(모양, 단계, 규칙), `docs/design/rust-stage3.md`(`journal`, `redact`, `factoryd`의 경계)
- 동작의 기준 문서는 `SPEC.md`이고, 거기에 적히지 않은 출력은 Go 구현이 기준임. 여기서는 Rust 쪽 계약과 고칠 파일을 정함
- 표기: [미확인]은 원문이나 실행으로 확인하지 못한 것, [가정]은 근거 자료 없이 이 문서가 정한 값, [실측]은 이 설계를 쓰며 직접 돌려 본 것
- 근거 번호 `[1]`~`[9]`는 「참고」의 순서임

## 목표

| 끝나면 되는 것 | 확인하는 법 |
|---|---|
| Rust `factory`가 Go `factory`의 명령을 모두 받음 | 명령마다 Go와 Rust를 같은 폴더에서 돌려 표준 출력, 종료 코드, 쓴 파일이 같음 |
| 같은 재생 사례에서 단계별 기록이 같음 | `factory replay run`을 두 바이너리로 돌려 저널 표 여섯과 쓴 파일을 견줌. 다른 것은 허용 차이 목록에만 있음 |
| Go의 안전장치가 같은 사례로 막음 | 「안전장치와 테스트」의 테스트가 모두 통과함 |
| 프로젝트 하나씩 Go에서 Rust로 넘기고 되돌릴 수 있음 | `factory journal adopt`와 `release` 뒤에 두 바이너리 가운데 하나만 그 저널에 씀 |

## 범위 밖

| 하지 않는 것 | 이유 |
|---|---|
| Go `factory`의 은퇴와 운영 전체 전환 | 6단계(#9)의 일임. 4단계는 프로젝트를 넘기는 명령까지 만듦 |
| 취약점 패치 PR과 종료기(#23) | 새 기능임. 걸릴 자리만 「#23이 걸릴 자리」에 적음 |
| Go의 결함 고치기(#57~#64) | 그 이슈들이 고침. Rust는 병합된 시점의 Go 동작을 따름 |
| ontology 저장소의 `schema.yaml` | 다른 저장소임. 단위 13이 표를 만들고 객체는 그쪽 이슈로 남김 |
| `factoryd`로 파이프라인 옮기기 | `poll`은 데몬이 꺼져도 돌아야 함. 「저널」에 이유를 적음 |
| Windows | Go도 clone 복제와 잠금을 macOS와 리눅스에만 둠 |

## 지금의 Go 패키지

크기는 테스트를 뺀 줄 수와 테스트 줄 수임(`wc -l`, 기준 커밋). 의존 방향은 아래에서 위로만 있고 순환이 없음.

| Go 패키지 | 크기 | 테스트 | 기대는 패키지(저장소 안) | 바깥 의존 |
|---|---|---|---|---|
| `internal/core` | 211 | 0 | 없음 | 없음 |
| `internal/gitx` | 31 | 0 | 없음 | `git` 프로세스 |
| `internal/state` | 42 | 26 | 없음 | 파일 |
| `internal/runner` | 299 | 446 | 없음 | `docker`와 호스트 프로세스 |
| `internal/notify` | 239 | 345 | 없음 | HTTP, 파일 |
| `internal/agent` | 341 | 439 | `runner` | 없음 |
| `internal/github` | 594 | 564 | `core` | HTTP |
| `internal/jira` | 399 | 237 | `core` | HTTP |
| `internal/journal` | 891 | 1,223 | `core` | `modernc.org/sqlite` |
| `internal/localmd` | 407 | 333 | `core` | `yaml.v3`, `x/text`, 파일 |
| `internal/workspace` | 1,224 | 1,232 | `gitx`, `runner` | `yaml.v3`, `x/sys/unix`, 파일 |
| `internal/pipeline` | 3,259 | 7,673 | `agent`, `core`, `journal`, `runner`, `workspace` | 파일 |
| `cmd/factory` | 3,773 | 4,978 | `gitx`만 빼고 전부 | `yaml.v3`, `x/text`, `mvdan.cc/sh`, `git`·`docker` 프로세스 |

- `gh`는 `cmd`와 `internal` 어디에서도 부르지 않음. GitHub는 HTTP로만 씀. `gh`를 부르는 곳은 `examples/personal/poll.sh`와 `checks/retired`뿐임
- `pipeline`은 순수 판정(명세 관문, 지시 글, 답 읽기, diff 세기, 비밀값 검사)과 입출력이 한 패키지에 섞여 있음. Rust에서 나누는 것이 이 부분임

## 크레이트와 모듈

| 크레이트 | 하는 일 | 4단계가 하는 것 |
|---|---|---|
| `gocompat`(새로) | Go 표준 라이브러리와 `yaml.v3`의 출력을 그대로 내는 순수 함수 | `ontology`의 `flags`, `gofmt`, `yaml`, `json`을 옮겨 두 크레이트가 함께 씀 |
| `factory`(새로) | 팩토리 본체. 라이브러리와 실행 파일 | 전부 |
| `journal`(3단계) | 저널 표와 쓰기 | Go 표의 정의와 쓰기, 넘기기, 판정 표를 더함 |
| `redact`(3단계) | 비밀값 가림 | 값만 가리는 생성자를 더함 |
| `shellnames`(있음) | 셸 글의 명령 이름 | 바꾸지 않음. `doctor`가 부름 |
| `parity`(있음) | 대조 하네스 | 두 바이너리를 차례로 돌리는 함수와 저널 견주기를 더함 |
| `ontology`(있음) | 저널 질의 | 옮겨 간 네 모듈을 `pub use`로 다시 내보냄. 동작은 그대로 |

- 크레이트를 판정과 입출력으로 둘로 쪼개지 않고 `factory` 안에서 모듈로 나눔. 판정을 쓰는 크레이트가 `factory` 하나이고, 경계는 소스를 읽는 테스트로 지킴
- `factory`는 `factoryd`를 모르고 `factoryd`도 `factory`를 모름

### `factory`의 모듈

| 모듈 | 하는 일 | 아는 입출력 |
|---|---|---|
| `core` | 일감, 상태, 결과, 원인 enum. 자료형만 | 없음 |
| `judge::spec` | 완료 조건 관문, 숨은 글 지우기, 허용 경로 | 없음 |
| `judge::prompt` | 구현, 리뷰, 명세 검사, 지문, 대조 지시 글 | 없음 |
| `judge::answer` | 멈춤·질문·삭제·문서 불일치 표시, 리뷰 판정, 지문, 에이전트 출력(claude JSON, codex 이벤트) 읽기 | 없음 |
| `judge::paths` | 경로 규칙, 보호 경로, 범위 밖 경로 | 없음 |
| `judge::diff` | diff 줄 읽기, 크기, 테스트 변경 세기, 비밀값 검사 | 없음 |
| `judge::outgoing` | 나가는 글의 가림과 정리. `Masked`를 만드는 유일한 곳 | 없음 |
| `judge::plan` | 점검 주기와 지문, 그림자 병합, 재작업과 다시 볼 일감 고르기, 요약 글, `init`의 제안 | 없음 |
| `judge::replay` | 사례 읽기와 검사, 정체, 사례 해시, 고르기, 비교, Fisher 검정 | 없음 |
| `config` | 설정 글을 자료형으로 풀고 검사 | 없음. 글과 환경변수 표를 인자로 받음 |
| `roles` | Tracker, Publisher, Notifier, Agent, Memory, Runner 트레이트와 `Cancel` | 시계(상한 계산). 파일, 프로세스, 네트워크는 모름 |
| `io::proc` | 자식 프로세스 띄우기. `Command::new`가 있는 유일한 곳 | 프로세스 |
| `io::git` | `git` 부르기 | `io::proc`으로 |
| `io::runner` | Host와 Docker Runner | `io::proc`으로 |
| `io::agent` | 에이전트 명령, 재시도 | `io::runner`로 |
| `io::workspace` | 작업 폴더, 사본, 검증 폴더, 커밋과 push | 파일, `io::git`, `io::runner` |
| `io::http` | HTTP 클라이언트를 만드는 유일한 곳 | 네트워크 |
| `io::github`, `io::jira`, `io::notify`, `io::heartbeat` | 어댑터 | `io::http`로 |
| `io::localmd`, `io::state` | 로컬 일감·결과물·기억, 한 번만 알리기 | 파일 |
| `io::host` | 환경변수, 시계, 남은 디스크, 잠금, 신호 | 운영체제 |
| `pipeline` | 흐름. 역할 트레이트, `journal`, `io::workspace`를 순서대로 부름 | 직접 여는 것은 없음 |
| `cli` | 명령줄 읽기, 역할 채우기, 출력, 종료 코드 | 표준 출력과 표준 오류 |

- 의존 방향은 `cli` → `pipeline` → `io` → `roles`·`judge` → `core`임. `judge`, `core`, `config`는 `io`, `pipeline`, `cli`를 부르지 않음
- 판정 모듈이 쓰지 못하는 이름: `std::fs`, `std::process`, `std::net`, `std::env`, `std::thread`, `SystemTime`, `Instant::now`, `Zoned::now`, `reqwest`, `rustix`, `rusqlite`, `crate::io`, `crate::pipeline`, `crate::cli`. `std::path`는 글로 다루는 함수만 씀(`exists`, `canonicalize` 같은 메서드는 금지)
- 시각과 시간대는 인자로 받음(`now: jiff::Zoned`)

### Go 패키지별 대응

| Go | Rust | 옮기며 달라지는 것 |
|---|---|---|
| `internal/core` | `factory::core`, `factory::roles` | 결과와 원인이 글자 상수에서 enum이 됨. 저널에 적는 글자는 같음 |
| `internal/gitx` | `factory::io::git` | 없음 |
| `internal/state` | `factory::io::state` | 없음. `state.json`의 모양이 같음 |
| `internal/runner` | `factory::io::runner`, `factory::io::proc` | 인자를 만드는 부분(`docker_args`)이 순수 함수로 남음 |
| `internal/agent` | `factory::judge::answer`(출력 읽기, 패턴), `factory::io::agent`(부르기, 재시도) | |
| `internal/workspace` | `factory::io::workspace`, 경로 규칙은 `factory::judge::paths`, 대상 레포 설정 해석은 `factory::config` | |
| `internal/journal` | `journal::core` | 같은 SQL. 여는 방법이 셋으로 나뉨(「저널」) |
| `internal/github` | `factory::io::github` | |
| `internal/jira` | `factory::io::jira`, 표기 바꾸기는 `factory::judge::markup` | |
| `internal/localmd` | `factory::io::localmd` | |
| `internal/notify` | `factory::io::notify`, 글 나누기는 `factory::judge::outgoing` | |
| `internal/pipeline` | `prompts.go`·`instructions.go`·`speccheck.go`는 `judge::prompt`·`judge::answer`, `teststats.go`·`diffline.go`·`depnote.go`는 `judge::diff`, `secrets.go`·`contextnote.go`는 `judge::outgoing`과 `judge::diff`, `shadow.go`·`checkbaseline.go`·`disk.go`는 `judge::plan`과 `pipeline`, `findingkeys.go`는 `judge::prompt`·`judge::answer`, `pipeline.go`·`timeoutverify.go`는 `pipeline` | |
| `cmd/factory` `main.go`, `auth.go`, `version.go`, `heartbeat.go` | `cli`, `config`, `io::host`, `io::heartbeat` | 버전 앞에 `rs-`가 붙음 |
| `cmd/factory/doctor.go` | `cli::doctor` | 명령 이름은 `shellnames::command_names`, 셸 문법 알림은 `shellnames::dialect`를 부름. `doctor` 안에 셸 해석을 두지 않음 |
| `cmd/factory/init.go`, `digest.go` | `cli::init`, `cli::digest`, 판정은 `judge::plan` | |
| `cmd/factory/replay*.go`, `fisher.go` | `cli::replay`, `judge::replay` | |

### 고정할 버전

| 크레이트 | 버전 | 기능(feature) | 쓰는 곳과 이유 |
|---|---|---|---|
| `reqwest` | `0.13` | `default-features = false`, `blocking`, `rustls` | `io::http`. 흐름이 차례대로라 비동기로 짜지 않음 [1] |
| `rustix` | `1` | `fs`, `process` | 남은 디스크(`statfs`), 사용자 번호. 작업 공간이 `unsafe`를 금지해 libc를 직접 부르지 못함 [2] |
| `reflink-copy` | `0.1` | 기본 | 내용을 복사하지 않는 파일 사본(APFS, btrfs, xfs) [3] |
| `cap-std` | `4` | 기본 | holdout 파일을 폴더 안에만 씀. Go의 `os.Root` 자리 [4] |
| `signal-hook` | `0.4` | 기본 | `SIGINT`, `SIGTERM`, `SIGHUP` [5] |
| `caseless` | `0.2` | 기본 | 폴더 이름의 대소문자 접기. Go `cases.Fold` 자리 |
| `csv` | `1` | 기본 | 재생 결과 읽기와 쓰기 |
| `rusqlite` | `0.44` | `bundled` | `journal`만 기댐. 3단계 단위 1이 올림 |

- `jiff` 0.2, `regex` 1, `serde_json` 1, `sha2` 0.10, `unicode-normalization` 0.1, `saphyr-parser` 0.3은 저장소의 다른 크레이트가 이미 쓰는 버전임
- 위 새 크레이트들을 `unsafe_code = "forbid"`인 실험 크레이트 하나에 넣어 `rustc` 1.100.0으로 빌드하고 불러 봄 [실측, macOS]
  - `reflink`, `statvfs`, `https` GET이 됨
  - `cap-std`가 폴더 밖을 가리키는 링크로 쓰기를 오류로 막음
  - Rust `File::try_lock`을 쥔 동안 Go `syscall.Flock(LOCK_EX|LOCK_NB)`가 실패함. 두 구현이 같은 `lock` 파일로 서로를 막을 수 있음
- `reqwest`의 `rustls` 기능은 `aws-lc-sys`를 함께 빌드해 C 컴파일러가 있어야 함. `rusqlite`의 `bundled`도 이미 그러함

### CLI 해석기

- `docs/러스트-이전.md`는 CLI를 `clap`으로 적지만 `factory`는 `gocompat::flags`를 씀. `ontology`가 이미 이 해석기를 쓰고 있음
- 이유: `run -json`, `-exit-code`, `-since 7d`처럼 대시 하나에 긴 이름이 붙은 옵션을 cron 스크립트, systemd 예시, README가 쓰고 있음. `clap` 4는 `--json`만 정의한 명령에 `-json`을 주면 「unexpected argument '-j'」로 거절함 [6][실측]
- 단위 1이 `docs/러스트-이전.md`의 그 줄을 「새 실행 파일은 `clap`, Go를 옮긴 실행 파일은 `gocompat::flags`」로 고침

## 공개 인터페이스

아래 이름과 형식이 단위 사이의 계약임. 안쪽 함수는 구현이 정함.

### `core`와 `roles`

```rust
pub enum Status { Draft, Ready, InProgress, Review, Done }
pub struct Task { /* Go core.Task와 같은 필드. id, title, body, status, priority, milestone, blocked_by, url, author, bug */ }
/// as_str()이 저널과 CLI에 적는 글자다. Go 상수와 같다.
pub enum Outcome { Published, Skipped, Waiting, NoChange, Escalated, Blocked, Failed, Interrupted }
pub enum Cause { /* Go core.Cause 22종 */ }
impl Cause { pub const ALL: &'static [Cause]; pub fn as_str(self) -> &'static str; }

/// 신호와 시간 상한. 자식 프로세스 기다리기, 잠자기, HTTP 부르기가 모두 받는다.
#[derive(Clone)]
pub struct Cancel { /* 신호 표시, 끝나는 때 */ }
impl Cancel {
    pub fn within(&self, limit: Duration) -> Cancel;     // 부모의 상한을 넘지 않음
    pub fn reason(&self) -> Option<Stop>;                // Signal | Deadline
    pub fn sleep(&self, d: Duration) -> Result<(), Stop>;
}

pub trait Tracker: Send + Sync {
    fn list_ready(&self, cx: &Cancel) -> Result<Vec<Task>, RoleError>;
    fn list_review(&self, cx: &Cancel) -> Result<Vec<Task>, RoleError>;
    fn get(&self, cx: &Cancel, id: &str) -> Result<Task, RoleError>;
    fn create(&self, cx: &Cancel, title: &Masked, body: &Masked) -> Result<Created, RoleError>;
    fn set_status(&self, cx: &Cancel, id: &str, s: Status) -> Result<(), RoleError>;
    fn comment(&self, cx: &Cancel, id: &str, body: &Masked) -> Result<(), RoleError>;
}
pub trait Publisher: Send + Sync {
    fn open(&self, cx: &Cancel, cr: &ChangeRequest) -> Result<String, RoleError>;   // title과 body가 Masked
    fn changes_requested(&self, cx: &Cancel, task: &str, branch: &str, since: Timestamp) -> Result<Vec<Feedback>, RoleError>;
    // Go의 선택 인터페이스. 없는 어댑터는 None
    fn settler(&self) -> Option<&dyn Settler> { None }
    fn checks(&self) -> Option<&dyn CheckReader> { None }
    fn conflicts(&self) -> Option<&dyn ConflictChecker> { None }
    fn reverts(&self) -> Option<&dyn RevertWatcher> { None }
    fn reviews(&self) -> Option<&dyn ReviewReader> { None }
}
pub trait Notifier: Send + Sync { fn notify(&self, cx: &Cancel, msg: &Masked) -> Result<(), RoleError>; }
pub trait Agent: Send + Sync { fn run(&self, cx: &Cancel, dir: &Path, prompt: &str) -> Result<AgentAnswer, AgentError>; }
pub trait Memory: Send + Sync {
    fn context(&self, t: &Task) -> Result<Context, RoleError>;      // 글, 넣은 페이지, 뺀 페이지
    fn record(&self, r: &RunRecord) -> Result<(), RoleError>;       // notes가 Vec<Masked>
}
pub enum Phase { Setup, Agent, Verify }
pub trait Runner: Send + Sync {
    /// 글은 표준 출력과 표준 오류를 나온 순서대로 합친 것이다.
    fn run(&self, cx: &Cancel, dir: &Path, phase: Phase, argv: &[String], stdin: &str) -> Result<Ran, RunnerError>;
}
pub struct Ran { pub output: String, pub code: i32 }
```

### 나가는 글(`judge::outgoing`)

```rust
/// 가림을 거친 글. 필드가 비공개라 Masker로만 만들 수 있다.
pub struct Masked(String);
pub struct Masker { /* redact::Redactor */ }
impl Masker {
    pub fn new(secrets: &Secrets) -> Masker;
    pub fn text(&self, s: &str) -> Masked;        // Go Redact
    pub fn body_line(&self, s: &str) -> Masked;   // Go bodyLine: 숨은 글, 가림, 언급과 이슈 참조 끊기, 공백 줄이기
    pub fn cut_refs(&self, s: &Masked) -> Masked; // Go cutRefs: 언급과 이슈 참조만 끊음. 줄바꿈과 공백은 그대로
    pub fn clip(&self, s: &str, max: usize) -> Masked;   // Go clipNote: 가린 뒤에 앞의 max글자
    pub fn tail(&self, s: &str, max: usize) -> Masked;   // Go tail: 가린 뒤에 끝의 max바이트
}
impl Masked {
    pub fn literal(s: &'static str) -> Masked;    // 소스에 적힌 고정 글
    pub fn join(parts: &[Masked], sep: &'static str) -> Masked;
    pub fn as_str(&self) -> &str;
}
```

- 검토 요청 본문의 문서 불일치 줄은 `cut_refs`로 끊음. `body_line`을 쓰면 여러 줄이 한 줄로 합쳐짐. 저널과 실행 기록에는 끊기 전의 글을 적음(`SPEC.md` §6)
- `cut_refs`가 `&Masked`를 받는 이유: 끊는 빈칸이 비밀값을 갈라놓으면 그 뒤의 가림이 값을 찾지 못함. 가리지 않은 글을 넘기면 컴파일되지 않음
- `body_line`은 숨은 글 지우기, 가림, `cut_refs`, 공백 줄이기 차례임. 끊는 규칙은 `cut_refs` 한 곳에만 둠
- `Tracker`, `Publisher`, `Notifier`, `Memory`가 글을 `Masked`로만 받으므로 가림을 빠뜨린 호출은 컴파일되지 않음
- 저널은 `journal`이 `factory`의 자료형을 모르므로 `pipeline::Recorder` 하나가 `Masked`를 풀어 적음. 진행 로그는 `pipeline::Log`가 같은 일을 함
- 가림은 값만 봄. `redact::Redactor::values_only(values)`를 단위 3이 더함. 3단계의 모양 규칙(GitHub 토큰 모양 등)은 켜지 않음. 켜면 Go와 다른 글이 저널과 PR에 남아 대조가 깨짐. 켤지는 Go 은퇴 뒤에 정함
- `values_only`는 병합된 Go `Redact`와 같음. 값마다 찾는 꼴도 Go `secretForms`와 같음: 숨은 글을 지운 꼴, 줄바꿈을 LF나 CRLF로 통일한 꼴, 끝 공백을 뗀 꼴, 여러 줄 값의 한 줄, 이것들을 JSON 문자열 안에 적은 꼴

### `io::proc`과 `io::runner`

```rust
/// 이름이 정해진 프로그램은 여기 있는 것뿐이다.
pub enum Program { Git, Docker }
pub struct Spawn<'a> {
    pub argv: &'a [OsString],            // argv[0]이 프로그램. 셸을 거치지 않음
    pub dir: Option<&'a Path>,
    pub env: EnvPlan,                    // 뺄 이름들과 더할 값. 기본값은 그대로 물려줌
    pub stdin: &'a [u8],
    pub streams: Streams,                // Merged(한 파이프) | StdoutOnly
}
pub fn run(cx: &Cancel, s: Spawn) -> Result<Exit, ProcError>;
pub fn program(p: Program, args: &[impl AsRef<OsStr>]) -> Vec<OsString>;
/// Git과 Docker를 부르고 앞뒤 공백을 뺀 출력을 돌려준다. 실패의 글은 Go gitx와 같다
pub fn call(cx: &Cancel, p: Program, args, dir, env, streams) -> Result<String, CallError>;

/// 순수 함수. Go Docker.Args와 같은 순서의 인자를 낸다.
pub fn docker_args(d: &Docker, name: &str, dir: &Path, phase: Phase, argv: &[String], via: Option<&Egress>) -> Vec<String>;
```

- 표준 출력과 표준 오류는 `std::io::pipe()` 하나를 나눠 줘서 나온 순서가 지켜짐 [7][실측]
- 취소되면 직접 띄운 프로세스에 `SIGKILL`을 보내고, 손자 프로세스가 파이프를 쥐고 있으면 10초까지만 기다림(Go의 `WaitDelay`와 같은 값). 손자를 남긴 채 돌아오는 것을 실험으로 봄 [실측]
- Docker는 취소 때 `docker kill` 뒤 `docker rm -f`를 부르고, 그 실패를 오류에 붙임. 종료 코드 125는 docker 자신의 실패라 오류임
- 셸은 대상 레포의 `setup`·`verify`·`checks`와 사례의 `holdout`에 적힌 명령을 Runner에 줄 때만 씀. `["sh", "-c", <적힌 글 그대로>]`이고 팩토리가 값을 이어 붙이지 않음. `doctor`의 도구 찾기는 고정 글에 이름을 위치 인자로 넘김(Go와 같음)
- 이슈 #8은 `gh`도 자식 프로세스로 부른다고 적지만 Go가 `gh`를 부르지 않으므로 `Program`에 넣지 않음. 필요해지면 `Program::Gh`로 더함

단위 4를 구현하며 더하거나 바꾼 것은 아래임.

- 취소 때 docker 명령을 먼저 끝내고 `docker kill`, `docker rm -f`를 부름. Go는 `docker kill`이 먼저임. 프로세스를 끝내는 곳을 `io::proc` 하나로 둔 결과이고, 컨테이너와 네트워크가 남지 않는 것은 같음
- `docker rm -f`가 됐거나 컨테이너가 이미 없으면(`--rm`이 먼저 지움) `docker kill`의 실패는 붙이지 않음. 남은 것이 없음
- `RunnerError`와 `AgentError`가 멈추기 전까지의 출력과 답을 함께 가짐. 실패한 실행에도 든 비용이 있고 Go도 오류와 출력을 함께 돌려줌
- `docker_args`가 순수 함수로 남도록 사용자 번호를 `Docker`의 필드(`user`)로 둠. `Docker::new`가 채움
- `RunRecord`의 제목도 `Masked`임. 일감 제목에 비밀값이 들 수 있음
- 파이프를 만들고 띄우는 동안 잠금을 쥠. macOS에서 다른 스레드가 띄운 자식이 파이프를 물려받는 틈을 막음(Go의 `ForkLock` 자리)

### `io::workspace`

```rust
pub struct Workspace<'a> { /* Go Workspace와 같은 폴더 셋(clean, tree, setup)과 대상 레포 설정 */ }
impl<'a> Workspace<'a> {
    pub fn prepare(cx: &Cancel, r: &'a dyn Runner, repo: &RepoRef, root: &Path, task: &str, continued: bool) -> Result<Workspace<'a>, WorkspaceError>;
    pub fn collect(&self, cx: &Cancel) -> Result<Collected, WorkspaceError>;          // diff, 파일 목록, 바뀌었는지
    pub fn delete(&self, path: &str) -> Result<(), WorkspaceError>;
    pub fn run_setup(&mut self, cx: &Cancel) -> Result<Ran3, WorkspaceError>;          // 됐는지, 실패한 명령, 출력
    pub fn refresh_setup(&mut self, cx: &Cancel, files: &[String]) -> Result<Refreshed, WorkspaceError>;
    pub fn run_verify(&self, cx: &Cancel) -> Result<Ran3, WorkspaceError>;
    pub fn run_verify_on_base(&self, cx: &Cancel, overlay: &[String]) -> Result<Ran3, WorkspaceError>;
    pub fn commit_and_push(&self, cx: &Cancel, message: &Masked) -> Result<String, WorkspaceError>;
}
/// 규칙 판정은 judge::paths가 함. 보호 경로, require_tests_for, 점검의 paths가 같은 판정(inside)을 씀
pub fn inside<'a>(rules: &Rules, files: &'a [String]) -> Vec<&'a str>;
/// 일감이 정한 고쳐도 되는 경로 밖
pub fn outside<'a>(rules: &Rules, files: &'a [String]) -> Vec<&'a str>;
```

단위 5를 구현하며 더하거나 바꾼 것은 아래임.

- `Workspace`가 실행기를 빌려 쥠. 뒤의 메서드가 실행기를 다시 받지 않으므로 수명 인자가 붙음
- `run_setup`이 `&mut self`임. 준비 명령이 만든 파일의 목록을 적어 두고, 다시 준비할 때 에이전트의 폴더에서 그것을 지움
- `Refreshed`는 `NotNeeded`, `Failed(Ran3)`, `Done(Collected)`임. Go는 돌았는지와 성공했는지를 논리값 둘로 돌려줌
- 원격 주소 앞에 늘 `--`를 둠. Go `Prepare`의 `git clone`에는 없음
- 홈 폴더를 옮길 때 받는 쪽에 같은 이름이 있으면 지우고 새로 씀. 에이전트가 자기 홈 폴더에 심은 링크를 따라 폴더 밖에 쓰지 않게 함
- `clean`, `tree`, 홈 폴더 자리에 링크가 놓였으면 따라가지 않고 `WorkspaceError`로 멈춤
- `sh -c`를 쓰는 정해진 두 곳 가운데 이 단위에는 `io::workspace` 하나만 있음. `doctor`는 단위 12가 `tests/boundary.rs`의 `SHELL_SITES`에 더함
- `gocompat::yaml::Decoder`에 `int`와 `boolean`을 더함. 대상 레포 설정에 정수와 논리값 칸이 있음

### 저널(`journal::core`)

```rust
/// 상태 폴더의 잠금을 쥔 동안만 만든다. 닫을 때까지 연결 하나를 쓴다.
pub struct CoreJournal { /* Mutex<Connection> */ }
impl CoreJournal {
    /// 파일이 있으면 Exists. 표를 모두 만들고 journal_parts에 ('core', 1)을 적는다.
    pub fn create(path: &Path) -> Result<CoreJournal, JournalError>;
    /// journal_parts에 core가 없으면 NotHandedOver, 1보다 크면 TooNew. 아무 표도 만들지 않는다.
    pub fn open(path: &Path) -> Result<CoreJournal, JournalError>;
    /// Go 저널을 넘겨받는다. 닫히지 않은 실행이 있으면 UnfinishedRuns(목록)이고 아무것도 바꾸지 않는다.
    pub fn adopt(path: &Path) -> Result<CoreJournal, JournalError>;
    /// core 줄을 지워 Go에 돌려준다. 닫히지 않은 실행이 있으면 UnfinishedRuns.
    pub fn release(path: &Path) -> Result<(), JournalError>;
    // Go Journal과 같은 이름의 쓰기와 읽기: start, step, finish, context_pages, findings, record_check,
    // shadow_merge, versions, base_sha, pushed, settle, merge_sha, reverted, remind, ci_rework, unfinished, …
}
/// 읽기 전용. status, stats, digest, replay extract가 씀. 넘기기 전의 Go 저널도 읽는다.
impl Reader { pub fn stats(&self, since: i64) -> …; pub fn digest(&self, since: i64) -> …; pub fn last_run(&self) -> …; pub fn extractable(&self, since: i64) -> …; }
```

`JournalError`에 `Exists(PathBuf)`, `NotHandedOver(PathBuf)`, `UnfinishedRuns(Vec<String>)`를 더함.

단위 6을 구현하며 더하거나 바꾼 것은 아래임.

- `JournalError::NoRun(i64)`: 없는 실행 번호에 적으려 하면 냄. Go는 `context_pages`에서만 오류이고 나머지는 소리 없이 지나감. 결과나 `pushed_sha`를 잃은 채 이어 가지 않게 모든 쓰기에서 같게 함
- Go의 `Step`·`StepUsage`·`StepWith`는 `step` 하나, `Finish`·`FinishCause`는 `finish` 하나로 합치고 인자를 구조체로 받음. `findings`는 지문과 글을 쌍으로 받아 길이가 다를 수 없음

### CLI

- 명령과 옵션은 Go와 같음: `init`, `list`, `run [-json] [-exit-code]`, `poll`, `scout`, `clean`, `status`, `stats [-since]`, `digest [-since]`, `doctor`, `replay run|compare|extract`, 전역 `-c`, `-C`, `-j`
- Rust에만 있는 명령
  - `journal adopt`, `journal release`: 저널을 넘겨받고 돌려줌
  - `findings [-key 지문]`, `findings judge -verdict <값> [-reason 글] <지문>`, `findings rate <재생 작업 폴더>`: 「지적 판정」
  - `version`: 빌드 커밋
- 종료 코드는 `SPEC.md` 2-4와 같음: 0, 1, `replay compare`의 3, `-exit-code`의 10~17. 2는 쓰지 않음
- 실행 파일은 `target/release/factory`이고, Go 바이너리와 한 컴퓨터에 둘 때는 `factory-rs`라는 이름으로 설치함. 이름을 `factory`로 바꾸는 때는 6단계임

단위 9를 구현하며 더하거나 바꾼 것은 아래임.

- `build.rs`는 `crates/factory/build.rs` 하나임. 작업 공간의 뿌리에는 패키지가 없어 빌드 스크립트를 둘 자리가 없음. git이 없는 곳에서 빌드하면 `rs-unknown`임
- `Sink`에 `Reported`(`state.json`의 사유), `Printed`(표준 출력의 결과), `Commit`을 더함. 바깥으로 글이 나가는 자리인데 표에 없었음
- `pipeline::Recorder`만 `CoreJournal`을 앎. 글은 `Masked`로 받아 여기서 풀어 적음. 진행 로그는 `pipeline::Log`가 줄마다 가린 뒤 내보내고, 실행기와 에이전트도 같은 것을 받음
- 실행의 제목, 커밋 메시지, 검토 요청의 제목과 본문 전체를 가림. Go는 가리지 않음. 역할이 `Masked`만 받으므로 가리지 않는 길이 없음
- `-C`로 돌 때 진행 로그의 머리인 프로젝트 이름도 가림. 머리는 `pipeline::Log`가 가린 줄 앞에 붙어 그 가림을 거치지 않음
- 저널은 설정 검사와 `lock` 뒤에 엶. Go의 차례로 열면 넘기지 않은 저널인지 보기 전에 빈 저널을 만들 수 있음
- `journal adopt`와 `release`는 `-C`를 받지 않음. 프로젝트를 하나씩 확인하며 넘기게 함
- 명령과 인자를 프로젝트를 열기 전에 봄. 틀린 명령으로 상태 폴더가 생기지 않음
- `-exit-code`는 `SPEC.md` 2-4를 따름. 기준 커밋의 Go는 `errors.Join`으로 묶인 결과를 알아보지 못해 1로 끝남
- 시간 상한과 신호는 `Cancel::reason`으로 가름. Go는 오류의 종류로 가르므로 상한 직전에 난 다른 오류의 결과는 때에 따라 갈릴 수 있음
- 상태 폴더의 경로는 Go `filepath.Abs`처럼 `PWD`를 씀. 컨테이너의 임자 표가 이 경로의 해시라서, Go가 남긴 컨테이너를 넘겨받은 뒤에도 찾아 치움
- `io::state`에 `PromptDir`, `io::host`에 설정 읽기와 프로젝트 찾기, `gocompat::yaml`에 실수 읽기를 더함. `cli`와 `pipeline`은 파일을 직접 열지 않음
- 이 단위의 명령에 없는 것(`poll`, `list` 등)은 모르는 명령으로 거절함

단위 10을 구현하며 더하거나 바꾼 것은 아래임.

- `crates/factory/src/io/replay.rs`를 더함. `cli`와 `judge`는 파일을 열지 못하므로 사례 폴더 읽기, 재생용 프로젝트 폴더, `holdout` 얹기, 결과 CSV를 여기에 둠. 얹기는 `cap-std`의 `Dir` 안에서만 써서 올라간 커밋의 링크가 폴더 밖을 가리켜도 따라가지 않음
- 결과 CSV의 해석기는 직접 둠. `csv` 크레이트는 어긋난 따옴표를 받아들이고 Go `encoding/csv`는 줄과 열을 적은 오류로 거부함
- Fisher 정확 검정은 `lgamma` 대신 로그의 누적합으로 셈. 표준 라이브러리에 `lgamma`가 없고, 화면에 나오는 세 자리까지 같음
- `io::workspace::run_command`를 뽑아 `holdout` 명령이 검증 명령과 같은 자리에서 셸을 부름
- `journal::Reader::table`이 표 하나를 통째로 읽음. 열 이름을 코드에 다시 적지 않아서 열이 늘면 대조에 바로 들어감
- `context_pages`는 넣은 페이지를 앞에, 뺀 페이지를 뒤에 놓고 견줌. Go `ContextPages`가 맵을 돌며 적어 두 묶음의 앞뒤가 돌릴 때마다 다름 [실측]. 같은 묶음 안의 순서는 그대로 견줌
- 파일은 정해 둔 목록 대신 사례의 프로젝트 폴더 전부를 견줌. `.git`과 저널만 빼고, `origin.git`은 브랜치마다의 커밋으로 견줌. 지시 글(`.factory/prompts`)과 검증 폴더에 남은 내용도 여기에 들어감
- 보호 경로나 비밀값으로 멈춘 실행은 표, 파일, 결과 줄의 어느 차이도 목록으로 넘기지 못함
- 한 구현이 쓴 결과 CSV를 다른 구현에 주면 모든 칸을 건너뛰는지도 봄. 정체나 사례 해시가 어긋나면 드러남
- 가림의 시험에 쓰는 값은 host 방식이면 `GITHUB_TOKEN`, docker 방식이면 `agent_env`로 줌. host 방식은 `agent_env`를 받지 않음
- 두 구현이 함께 가진 결함이 하나 있음. 견줄 설정의 `observe_until`을 따옴표 없이 적으면 재생용 설정에 시각(`2027-01-05T00:00:00Z`)으로 옮겨져 설정 오류로 끝남 [실측]. 정체를 같게 두려고 Go를 따랐고, 따옴표를 붙이면 됨
- Go와 다르게 거절하는 것이 셋 있음
  - 이름이 UTF-8이 아닌 사례 폴더
  - `/`뿐인 `-label`. Go는 받아들여 작업 폴더의 뿌리에 씀
  - `-split test`에서 `/x/.git/`처럼 빗금으로 끝나는 레포의 부모 폴더 안에 있는 사례. Go는 `.git` 안만 막음

단위 11을 구현하며 더하거나 바꾼 것은 아래임.

- `Deps`에 `cycle: Cycle`을 더함. 상한, 날수, 남은 디스크를 재는 함수, 점검 기준선처럼 `poll`과 `scout`만 보는 값을 모음. `run`만 부르는 쪽은 `Cycle::off`를 줌
- `poll`, `scout`, `clean`은 그때까지의 결과와 끝난 꼴을 함께 돌려줌. 중간에 오류가 나도 앞에서 끝낸 일감을 찍음
- `Recorder::done`은 단계의 글과 함께 몇 번째 시도였는지도 줌. 올린 뒤를 이어 갈 때 시도 수가 필요함
- 점검의 경고 줄과 일감 본문, `-since` 읽기, 지난 시간 적기는 `judge::plan`에 둠. 파일과 시계를 쓰지 않는 판정임
- 점검 기준선 파일은 `io::state::BaselineFile`, 작업 폴더의 이름 목록은 `io::workspace::folders`에 둠
- 신호를 받은 뒤에는 다음 일감을 열지 않음. Go는 남은 일감마다 실행을 열고 곧바로 멈춰, 다음 `poll`이 그만큼 이어 감(`a_signal_opens_no_new_run`)
- 저널만 읽는 `status`와 `stats`는 GitHub 토큰을 요구하지 않고, `list`까지 셋은 저널을 만들지 않음
- 살아 있음 신호는 모든 프로젝트가 끝난 뒤 주소마다 한 번 보냄. 넘겨받지 않은 저널과 다른 `factory`가 잠근 상태 폴더는 신호에 넣지 않음. 그 폴더를 맡은 쪽이 멈춘 것을 이 신호가 가리게 됨(`poll_reports_that_it_is_alive`)
- 명령 대조의 차례는 `testdata/factory/scenarios/steps/*.txt`에 한 줄에 하나씩 적음. `factory <종료 코드> <인자>`, 앞 출력에 있어야 할 글(`sees`), 셸(`sh`), 저널에 돌리는 SQL(`sql`)임. `sees`가 없으면 양쪽이 똑같이 엉뚱한 곳에서 끝나도 통과함
- 죽은 실행은 에이전트가 부모 프로세스를 `kill -9`로 죽여 만들고, 날수가 지난 것은 저널의 시각을 SQL로 옮겨 만듦
- `factory` 명령은 GitHub의 주소를 바꿀 수 없음. 결말, 되돌림, CI 재작업, 충돌은 `testdata/factory/scenarios/github/main.go`(Go `pipeline.Poll`)와 Rust `pipeline::poll`을 같은 가짜 서버에 붙여 결과, 진행 로그, 보낸 요청, 저널을 견줌(`github_polls_match_go`)
- 명령 대조에서만 정해진 글로 바꾸거나 정렬하는 것은 아래임
  - 남은 디스크의 MB, `stats`의 1분이 안 되는 평균 시간
  - 지시 글의 구역 이름과 `steps.prompt_sha`. 로컬 일감 파일의 코멘트에 시각이 들어 해시가 달라짐. 지시의 글은 에이전트가 받아 적은 `prompts.log`로 견줌
  - 함께 도는 프로젝트(`-j`)의 진행 로그는 줄을 정렬해 견줌
- 재생 사례와 허용 차이는 늘지 않음

단위 12를 구현하며 더하거나 바꾼 것은 아래임.

- `io::draft`를 더함. `init`의 설정 초안과 `replay extract`의 사례 초안을 쓰는 자리임. `cli`는 파일을 직접 열지 못함
- 초안의 글 짓기와 레포 주소에서 비밀번호 지우기는 `judge::replay`, `package.json`의 scripts 읽기는 `judge::plan`에 둠. 초안의 글과 지운 주소는 공유 사례(`replay-draft.json`, `repo-url.json`)로 Go와 견줌
- `doctor`는 저널을 만들지 않고, 있으면 열리는지만 봄. `digest`와 `replay extract`도 저널과 상태 폴더를 만들지 않음. Go는 셋 다 빈 저널을 만듦
- `doctor`가 띄우는 컨테이너에는 임자 표를 붙이지 않음(Go와 같음). 잠금 없이 돌아서 표가 있으면 같은 프로젝트의 `poll`이 시작하며 지움
- `doctor`의 셸 글 셋은 `&'static str`만 받는 함수 하나로 돌고 레포에서 온 이름은 인자로 넘김. `tests/boundary.rs`가 이 꼴을 지킴
- `digest`의 가림은 늘 가리는 환경변수, 모든 프로젝트의 비밀값, `digest.yaml`의 웹훅 주소를 합쳐 만듦. 한 메시지에 여러 프로젝트의 글이 들어감
- `case.yaml`의 `source`와 `repo`도 가림. Go는 제목, 본문, 리뷰만 가림
- 비밀번호를 지울 때 경로는 적힌 글자 그대로 둠. Go는 주소를 다시 써서 한글 경로가 `%`로 인코딩됨. 가리키는 레포는 같음
- 명령 대조에 줄 종류 `env <이름>=<값>`을 더함. API 키 알림, GitHub 토큰, 가짜 `docker`·`claude`·`codex`가 든 `PATH`를 줄 때 씀. 화면에 나온 차례의 폴더는 `<폴더>`로 바꿔 견줌
- 허용 차이가 둘 늘어남: `&>`의 bash 문법 알림(`shellnames`), `package.json` 오류의 문구(`library_text`)
- `replay extract`가 GitHub에서 읽은 뒤의 갈래(반려 고르기, 있는 초안 두기, 실패 뒤 이어 가기)는 `cli/extract.rs`의 단위 테스트가 정해진 답을 하는 창구로 봄. `factory` 명령은 GitHub의 주소를 바꿀 수 없음

## 저널

### 데몬을 거치지 않는 이유

Rust `factory`는 `factoryd`에 부탁하지 않고 `journal` 크레이트로 직접 씀.

- `poll`은 systemd 타이머가 부르고, 데몬이 꺼진 때에도 돌아야 함
- 재생은 사례마다 새 저널을 만듦. 데몬은 정해 둔 프로젝트 폴더의 저널만 앎
- 파이프라인은 적은 줄을 바로 다시 읽어 판단함(비용 합, 이어 갈 자리). 배치로 모아 적는 데몬의 큐와 맞지 않음
- 3단계의 WAL, `BEGIN IMMEDIATE`, 5초 기다리기, 고쳐진 SQLite를 그대로 써서 데몬과 함께 쓰는 것은 이미 정해진 규칙 안임

### 누가 쓰는지

| 표 | 넘기기 전 | 넘긴 뒤 |
|---|---|---|
| `runs`, `steps`, `context_pages`, `findings`, `checks`, `shadow_merges` | Go `factory` | Rust `factory` |
| `finding_verdicts`(새로) | Rust `factory findings judge` | 같음 |
| `daemon_samples`, `hook_events` | `factoryd` | `factoryd` |
| `journal_parts` | `factoryd`가 자기 줄, `adopt`가 `core` 줄 | 같음 |

- 표의 정의는 `crates/journal/src/core.sql`에 두고 3단계의 `testdata/journal/go-schema.sql`과 같은지 테스트로 봄
- `adopt`는 옛 저널에 없는 열을 Go `Open`과 같은 목록으로 더한 뒤 `core` 줄을 적음. 한 트랜잭션임

### 넘기기와 되돌리기

`poll.sh`는 `factory -C .`로 폴더의 프로젝트를 모두 돌리므로 한 프로젝트만 넘기면 Go의 `poll`이 넘긴 프로젝트도 엶. `flock`은 같은 때만 막고 번갈아 쓰는 것은 막지 못함. 그래서 두 쪽이 모두 `core` 줄을 봄.

| 명령 | `core` 줄이 있는 저널 | 없는 저널 |
|---|---|---|
| Go `run`, `poll`, `scout`, `clean` | `-C`면 `건너뜀\t<프로젝트>\tRust factory가 쓰는 저널` 한 줄을 표준 오류에 내고 성공으로 침. `-c`면 오류와 종료 코드 1 | 지금 그대로 |
| Rust `run`, `poll`, `scout`, `clean` | 돎 | `-C`면 같은 모양의 건너뜀 줄, `-c`면 `NotHandedOver`와 종료 코드 1 |
| 두 쪽의 `status`, `stats`, `digest`, `list`, `doctor` | 읽음 | 읽음 |

- Go에 더하는 것은 이 검사 하나임(`Journal.HandedOver`). `core` 줄이 없는 저널에서는 출력도 동작도 전과 같음
  - `lock`을 쥐려고 해 본 뒤에 봄. 먼저 보면 보고 나서 잠그기까지 사이에 `adopt`가 끼어들 수 있음. 잠그지 못했어도 `core` 줄이 있으면 건너뜀. Rust가 오래 도는 동안 Go 타이머가 잠금 오류를 되풀이하지 않게 함
  - 건너뛴 `poll`은 살아 있음 신호를 보내지 않음. Go가 보낸 성공이 Rust가 멈춘 것을 가리게 됨
- 저널 파일이 없는 새 프로젝트에서는 먼저 돈 쪽이 만듦. Rust가 만들면 `core` 줄이 있음
- 넘기는 차례: `factory-rs -c <설정> journal adopt` → Rust 타이머가 그 프로젝트를 다음 `poll`부터 맡음. Go 타이머를 멈출 필요가 없음. 3단계 문서의 「타이머를 멈춤」보다 약한 조건이고, 두 타이머가 함께 도는 동안 한 저널을 하나만 씀
- 되돌리는 차례: `factory-rs -c <설정> journal release` → 다음 Go `poll`이 맡음
- `adopt`와 `release`는 상태 폴더의 `lock`을 쥐고 돎. `poll`이 도는 중이면 「다른 factory가 돌고 있음」과 종료 코드 1

### 재생용 저널

- `replay run`은 `<작업>/<이름표>/<사례>/<회차>/.factory/journal.db`를 `CoreJournal::create`로 만듦. 운영 저널의 경로를 받는 인자가 없음
- 재생의 설정 바꾸기가 `work_dir`을 지우므로 운영 상태 폴더에 닿지 않음(Go와 같음)

## Go와 어긋나기 쉬운 자리

| 자리 | 정한 것 |
|---|---|
| 정규식의 `\b`, `\d`, `\s`, `\w` | Go는 ASCII만 봄. `regex`는 기본이 유니코드라 `낱말임`처럼 한글이 붙은 글에서 결과가 갈림 [8][실측]. `(?-u:\b)`, `[0-9]`, `[\t\n\f\r ]`로 적음. `judge`에서 `\b`, `\d`, `\s`, `\w`를 그대로 쓰면 테스트가 실패함 |
| JSON | 재생의 정체와 사례 해시는 `encoding/json`의 바이트로 셈. `<`, `>`, `&`, U+2028, U+2029를 이스케이프함. `gocompat::json`에 HTML 이스케이프를 켠 모양을 더함. `run -json`은 Go가 쓰는 설정과 같은 쪽을 씀 |
| YAML 읽기 | `gocompat::yaml`이 모르는 키, 형이 다른 값, 중복 키의 오류 글을 `yaml.v3`와 같게 냄(1단계에서 확인한 것). 문법 오류의 문구만 다름 |
| YAML 쓰기 | 로컬 일감의 머리말과 재생의 `factory.yaml`. 글, 목록, 맵, 수, 논리값만 쓰는 작은 쓰기 함수를 `gocompat::yaml_out`에 둠. 따옴표를 붙이는 규칙은 공유 사례로 맞춤 |
| `%q`, 실수, 기간, 시각 | `gocompat::gofmt`를 씀. `time.Duration`의 글(`1h0m0s`)을 더함 |
| 글자 자르기 | 바이트 상한에서 자르고 깨진 글자를 지움(`strings.ToValidUTF8`) |
| 소문자, 정규화 | `strings.ToLower`는 글자마다 하나로 바꾸는 단순 매핑이라 `str::to_lowercase`와 다름(`İ`는 Go가 `i`, Rust가 두 글자. 낱말 끝 `Σ`는 Go가 `σ`, Rust가 `ς`) [실측]. `gocompat::gofmt::to_lower`로 둠 |
| 목록의 순서 | Go 맵을 돌며 내는 곳(문맥 페이지의 넣음·뺌, 살아 있음 신호)은 순서가 정해져 있지 않음. Rust는 넣음 먼저, 주소순으로 하고 대조는 정렬해서 견줌 |
| UTF-8이 아닌 바이트 | Go 글은 아무 바이트나 담음. Rust는 자식 프로세스의 출력을 `io::proc`에서 U+FFFD로 바꿈. 파일 이름이 UTF-8이 아니면 「허용 차이」대로 멈춤 |

- `poll -C -j`의 나란히 돌리기는 `std::thread::scope`로 하고 출력 순서는 Go처럼 폴더 이름순임. 한 프로젝트의 스레드가 패닉하면 그 프로젝트의 오류로 바꾸고 나머지는 끝까지 돎

## 오류와 실패 때 동작

| 오류 | 뜻 | 동작 |
|---|---|---|
| `ConfigError` | 설정 파일이나 대상 레포의 `.factory.yaml`이 틀림 | 명령이면 종료 코드 1. 실행 중 대상 레포 설정이면 `escalated`(`config_invalid`) |
| `RoleError::Http { at, status, body }` | 일감·결과물 창구가 2xx가 아닌 답을 냄. 글에는 상태와 앞부분만 있고 주소와 토큰은 없음 | 실행을 열기 전이면 명령의 오류. 접수(상태 바꾸기)와 구현 단계면 `failed`(`error`). 올린 뒤(검토 요청 열기, 상태 바꾸기)면 실행을 열어 두고 다음 `poll`이 push를 다시 하지 않고 이어 감 |
| `RoleError::Transport` | 연결 실패, 시간 초과 | 위와 같음 |
| `RoleError::MergeRefused` | 병합 경로로 가는 GET 아닌 요청 | 보내지 않음. 부르는 코드가 생기면 테스트에서 드러남 |
| `AgentError::UsageLimit` | 사용량 한도 | 실행을 `interrupted`(`usage_limit`)로 닫고 새 일감이면 `ready`로 되돌림. 이번 `poll`의 남은 일감은 시작하지 않고 알림은 하루 한 번 |
| `AgentError::Budget`, `AgentError::Failed` | 자기 상한, 그 밖의 실패 | `escalated`(`budget`), `failed`(`agent_error`) |
| `RunnerError::Docker` | 컨테이너를 띄우지 못함(125), 지우지 못함 | `failed`(`error`). 지우지 못한 것은 다음 명령의 청소가 치움 |
| `ProcError::Stopped(Stop)` | 신호나 상한으로 자식을 끝냄 | 신호면 실행을 열어 두고 다음 `poll`이 이어 감. 상한이면 남은 변경을 검증만 해 보고 `escalated`(`timeout`) |
| `ProcError::Spawn` | 프로그램이 없거나 띄우지 못함 | 실행 중이면 `failed`(`error`나 `agent_error`). 검증 실패로 세지 않음 |
| `WorkspaceError` | git, 폴더, 하위 저장소, 지우기 거절 | `failed`(`error`). 지우기 거절은 다음 시도의 지시로 넘어감 |
| `JournalError` | 저널을 열거나 적지 못함 | 결과를 정하는 쓰기(실행 열기, `pushed_sha`, 비용 합 읽기)면 오류로 멈춤. 참고 자료(버전, base 커밋, 문맥 페이지, 지적, 그림자 병합)면 진행 로그에 알리고 계속함 |

- 오류 글은 바깥으로 나가기 전에 `Masker`를 거침. 종료 직전 `오류:` 줄도 같음
- 위 표는 기준 커밋의 Go `pipeline.go`(`start`, `usageLimited`, `publish`, `Resume`)를 읽고 옮긴 것임. 어긋나면 Go가 맞고 재생 대조와 명령 대조에서 드러남
- 청소(폴더 지우기, 컨테이너 지우기, 임시 네트워크)의 실패는 앞선 오류에 붙여 함께 냄. 버리지 않음
- 삼키는 오류는 Go가 이유를 적고 버리는 곳뿐임. Rust도 그 자리에 이유를 적음. `let _ =`는 이유 주석 없이 쓰지 않음

## HTTP

- 클라이언트는 `io::http::Client` 하나로 만듦. 요청마다 60초 [가정], 연결 10초 [가정]. 웹훅은 30초, 살아 있음 신호는 10초로 Go와 같음
- Go의 GitHub와 Jira 클라이언트에는 시간 상한이 없고 취소가 바로 먹음. `reqwest`의 blocking 클라이언트는 도중에 끊지 못하므로 상한을 둠. 남은 실행 시간이 더 짧으면 그 값을 씀
- 신호를 받으면 도는 요청 하나가 끝난 뒤 멈춤. 가장 길어도 60초임. systemd의 기본 정지 상한 90초보다 짧음 [미확인: 배포판마다 바꾼 값]
- 리다이렉트는 Go와 같이 첫 요청을 합쳐 요청 10번까지임. 열 번째 리다이렉트에서 멈춤. 호스트나 포트가 다른 곳으로 가면 인증 헤더를 뺌
- 다시 보내기는 웹훅의 429, 502, 503, 504 한 번뿐임. GitHub와 Jira는 다시 보내지 않음

단위 7을 구현하며 더하거나 바꾼 것은 아래임.

- `RoleError::Http`에 `at`(어느 요청인지)을 더함. Go의 오류 글(`웹훅 HTTP 503: …`, `GitHub GET /issues: HTTP 404: …`)이 창구마다 달라 상태와 본문만으로는 같은 글을 낼 수 없음
- `Cancel::left`를 더함. 요청의 상한을 남은 실행 시간으로 줄일 때 씀. 그 상한에 닿으면 `RoleError::Stopped(Deadline)`임
- `reqwest`의 오류 글은 쓰지 않고 정해진 글로 바꿈. 주소가 들어 있음
- 2xx가 아닌 답의 본문에서 요청 주소와 인증 값을 `***`로 지운 뒤 300바이트로 자름. 주소 자체가 비밀값인 요청(웹훅, 살아 있음 신호)은 경로와 질의의 여덟 바이트 이상인 조각도 지움. Go는 지우지 않고 저널과 로그의 가림에만 기댐
- 리다이렉트한 곳에 `Referer`를 보내지 않음. Go는 앞 주소를 보내 웹훅 주소가 다른 호스트에 알려질 수 있음
- `User-Agent`는 `software-factory`임. `reqwest`는 기본으로 보내지 않고 GitHub API는 없는 요청을 거절함
- JSON 본문은 `gocompat::json::marshal`로 만들어 `reqwest`의 `json` 기능을 켜지 않음
- 웹훅이 기다리다 멈추면 `RoleError::Stopped`임. 부르는 쪽이 신호와 상한을 가를 수 있게 Go의 `웹훅을 다시 보내려고 기다리다 멈춤:` 머리말은 붙이지 않음
- 남은 디스크는 `statvfs` 대신 Go와 같은 `statfs`로 잼. macOS의 `statvfs`는 블록 수가 32비트라 16TiB부터 넘침

## 대조

### 층

| 층 | 견주는 것 | 방법 |
|---|---|---|
| 판정 | 지시 글, 답 읽기, 경로 규칙, 가림, diff 세기, 설정 오류, 재생 비교 | `testdata/factory/judge/*.json`을 Go 테스트와 Rust 테스트가 함께 읽음 |
| 어댑터 | GitHub, Jira, 웹훅의 요청과 결과 | `testdata/factory/http/*.json`(부르기, 주고받은 요청과 답, 결과)을 양쪽의 가짜 서버가 읽음 |
| 실행기 | docker 인자, 환경변수, 에이전트 다시 부르기 | `testdata/factory/judge/`의 `docker-args.json`, `host-env.json`, `agent-run.json`, PATH 앞의 가짜 `docker` |
| 명령 | `list`, `run`, `poll`, `scout`, `clean`, `status`, `stats`, `digest`, `init`, `doctor` | `testdata/factory/scenarios/`의 차례를 두 바이너리로 돌림 |
| 재생 | 실행의 모든 단계 | `testdata/factory/replay/`의 사례를 두 바이너리의 `replay run`으로 돌림 |

- 판정과 어댑터의 기대값은 Go 테스트가 `UPDATE_FACTORY_CASES=1`일 때만 씀. Rust로 쓰지 않음(`docs/러스트-이전.md`의 규칙)
- `testdata/golden.json`(명세 관문, 숨은 글, 리뷰, 멈춤)과 3단계의 `testdata/redact/cases.json`은 그대로 함께 읽음

### 재생 대조의 방법

1. `setup.sh`가 빈 폴더에 대상 레포(커밋 시각과 작성자를 고정), 사례, 가짜 에이전트, 설정을 만듦
2. Go 바이너리로 `replay run -n 1`을 돌리고 작업 폴더의 이름을 바꿔 둠
3. 같은 경로에서 Rust 바이너리로 똑같이 돌림. 경로가 같아야 지시 글의 해시, 재생의 정체, 저널의 주소가 글자 그대로 같음
4. 사례마다 저널의 표 여섯, `origin.git`의 브랜치별 트리 해시와 커밋 글, `tasks/`, `changes/`, `memory/runs/`, `.factory/notify.log`, `state.json`, `factory.log`, `holdout.log`, 결과 CSV를 견줌

Go 바이너리를 같은 경로에서 두 번 돌려 스스로 달라지는 값을 재 봄(사례 넷: 올림, 멈춤, 보호 경로, 시도 소진). 달라진 것은 아래뿐이고 `prompt_sha`, `detail`, `url`, `agent_version`, 정체, 사례 해시, 트리 해시는 같았음 [실측].

| 달라지는 값 | 대조에서 하는 것 |
|---|---|
| `runs.started_at`·`ended_at`, `steps.started_at`·`ended_at`, `context_pages.started_at`, `shadow_merges.created_at`(그 밖의 `*_at`도) | 0인지 아닌지만 견줌. 시작이 끝보다 늦지 않은지 봄 |
| `runs.pushed_sha` | 커밋 시각이 들어 있어 달라짐. 그 커밋의 트리 해시, 부모, 글로 바꿔 견줌 |
| CSV의 `seconds` | 수인지만 봄 |
| `notify.log`, `memory/runs/`, 일감 코멘트의 시각 | 정해진 시각 꼴을 `<시각>`으로 바꿔 견줌 |
| `context_pages`에서 넣은 묶음과 뺀 묶음의 앞뒤 | 넣은 것을 앞에 두고 견줌 |
| 가짜 `docker`가 받은 컨테이너와 네트워크의 이름 | 이름 끝의 무작위 글자를 `<이름>`으로 바꿔 견줌 |

- 여기에 구현이 달라서 다른 `factory_version` 하나를 더함. Go는 커밋, Rust는 `rs-커밋`임
- 위 값의 목록은 `parity::journal::NORMALIZED`에 두고, 그 밖의 열은 줄 수와 순서까지 같아야 함
- 저널은 사본을 보통 연결로 열어 읽음. 닫힌 WAL 저널을 `sqlite3 -readonly`로 열면 「unable to open database file」이 났음 [실측, macOS의 sqlite3]
- 대조기가 아무것도 안 보는 일을 막으려고, 표의 열마다 값 하나를 바꾼 저널을 주면 다르다고 답하는지 테스트함(`comparison_notices_every_column`)

### 재생 사례

- 가짜 에이전트는 지시 글에서 일감 제목을 보고 정해진 파일과 답을 내는 셸 스크립트임. LLM도 네트워크도 쓰지 않음
- 사례는 결과와 원인마다 하나 이상 있어야 함. `every_cause_has_a_case`가 `Cause::ALL`과 사례 목록을 견줌
- 재생으로 만들 수 없는 원인은 `testdata/factory/replay/exempt.json`에 이유와 대신 보는 테스트 이름을 적음. 지금 정한 것은 `timeout`(가장 짧은 상한이 1분), `error`(git이나 저널의 고장), `usage_limit`(재생이 줄을 쓰지 않고 1로 끝남. 명령 층의 `run` 차례로 봄) 셋임
- 원인 말고도 넣을 사례: 삭제 표시, 문서 불일치 보고(언급과 이슈 참조가 든 두 줄 이상. 본문은 끊기고 저널과 실행 기록은 그대로인지 봄), 한글 파일 이름, 하위 저장소를 심은 폴더, 두 번째 리뷰, 명세 검사의 질문, 지적 지문, 비밀값이 든 답, `holdout` 실패
- Docker 방식은 가짜 `docker`로 인자를 견주고, 진짜 컨테이너로는 단위 14에서 사례 둘(올림, 네트워크를 쓰는 검증)을 돌림

### 허용 차이

`testdata/factory/expected-diff.json`에 사례, 자리(표와 열 또는 파일), Go 값, Rust 값, 이유, 이슈를 적음.

- 적힌 두 값이 실제와 글자 그대로 같을 때만 넘어감. 값이 바뀌면 실패함
- 쓰이지 않은 줄이 있으면 실패함. Go가 고쳐지면 목록에서 지우게 됨
- 받아들이는 이유는 넷뿐임
  - Go의 결함이고 이슈가 있음
  - 파서나 라이브러리가 달라 문구만 다르고 결과와 종료 코드가 같음
  - 옮긴 `shellnames`의 정해진 차이 셋(`testdata/shellnames/differences.json`)
  - 이 문서의 「처음부터 아는 차이」
- 가림은 Rust가 더 가리는 차이만 받음. Go가 가린 값이 Rust에 남는 차이는 목록에 적어도 실패함(`allowed_difference_never_unmasks`)
- 결과(`outcome`), 원인(`cause`), 보호 경로와 비밀값 단계의 차이는 목록에 적을 수 없음

처음부터 아는 차이는 아래임.

| 자리 | Go | Rust | 이유 |
|---|---|---|---|
| `factory_version` | 커밋 | `rs-커밋` | 저널에서 어느 구현이 돌렸는지 가름 |
| `status`, `stats`를 저널 없는 폴더에서 부름 | 빈 저널을 만들고 0건을 보임 | 만들지 않고 0건을 보임 | 읽는 명령이 파일을 만들지 않게 함 |
| YAML 문법 오류의 문구 | libyaml 문구 | `saphyr-parser` 문구 | 1단계와 같음. 오류라는 것과 종료 코드는 같음. 줄 번호도 다를 수 있음 [미확인] |
| 자식 출력의 깨진 UTF-8 | 바이트 그대로 저널에 남음 | U+FFFD | Rust 글은 UTF-8만 담음 |
| 이름이 UTF-8이 아닌 파일을 바꿈 | 그대로 올림 | `failed`(`error`) | 경로 규칙과 저널에 이름을 정확히 적을 수 없음. 드묾 |
| 값이 UTF-8이 아닌 비밀값 | 그대로 가림 | 시작하지 않고 종료 코드 1 | 가리지 못한 채 돌지 않게 함 |
| `git`과 짧은 `docker` 명령이 남긴 손자가 출력을 쥐고 있음 | 손자가 놓을 때까지 기다림 | 10초 뒤 멈춤. 명령이 성공했어도 출력을 다 받지 못한 오류임 | 자식을 기다리는 길이 하나임. Go도 에이전트와 검증 명령에는 같은 상한을 둠 |
| 에이전트 답의 JSON에서 같은 열쇠가 되풀이되고 뒤 목록에 `null`이 있음 | 앞 목록의 같은 자리 값이 남음(`"criteria":[true],"criteria":[null]`이 `true`) | `null` 자리는 빈 글이나 `false` | Go가 배열 메모리를 다시 써서 생기는 값임. 남은 `true`를 충족으로 읽지 않게 함 |
| 에이전트 출력의 비용이나 턴 수가 64비트를 넘침 | 음수로 돎 | 최댓값에 멈춤 | 비용 상한을 피해 가지 않게 함. 실제로 나올 수 없는 값임 |
| 에이전트 답의 JSON이 만 겹 넘게 겹침 | 읽지 못함 | 읽음 | `serde_json`이 읽지 않는 값의 깊이를 세지 않음 |
| 유니코드 17에 새로 든 글자가 의존성 파일이나 테스트 변경 줄의 경로에 있음 | 검토 요청 본문과 사유에 그대로 적음 | `\u088f`처럼 이스케이프해 적음 | Go 1.27은 유니코드 17, `regex` 1.13은 16의 표를 씀. 모르는 글자를 보이지 않는 글자로 침 |
| 다시 준비할 때 에이전트의 홈 폴더에 같은 이름의 링크가 있음 | 링크를 옮기는 중이면 오류로 멈추고, 파일을 옮기는 중이면 링크 너머에 씀 | 링크를 지우고 새로 씀 | 폴더 밖의 파일을 고치지 않게 함. 준비 명령이 홈 폴더에 링크를 만들어도 다시 준비가 됨 |
| 웹훅이 받은 오류 답에 주소의 조각이 들어 있음 | 그대로 둠 | `***` | 주소가 비밀값임. Rust가 더 가리는 차이임 |
| HTTP 요청 중 신호 | 바로 끊음 | 그 요청이 끝난 뒤(60초까지) | blocking 클라이언트의 한계 |

- `factory_version`은 `NORMALIZED`에 있어 허용 차이 파일에 적지 않음
- 홈 폴더의 링크는 컨테이너에서만 나와 재생 사례로 만들지 않고 `the_home_folder_is_copied_without_following_links`로 봄
- `git`의 손자는 재생 사례로 만들지 않고 `grandchildren_holding_the_output_do_not_hang_the_run`으로 봄
- 이름이나 값이 UTF-8이 아닌 둘과 HTTP 신호는 재생 사례로 만들지 않고 Rust 테스트로만 봄: `non_utf8_file_name_stops_the_run`(단위 5), `non_utf8_secret_refuses_to_start`(단위 9), `signal_waits_for_the_running_request`(단위 7)

단위 8을 구현하며 더하거나 바꾼 것은 아래임.

- `io::http`에 `Client::call`(보내고 2xx의 본문 받기), `segment`(Go `url.PathEscape`), `query`(Go `url.Values.Encode`), `encode`, `decode`를 더함. GitHub와 Jira가 함께 씀. Go는 두 패키지가 같은 `do`를 따로 가짐
- 병합 경로 거절은 `io::http` 대신 `io::github::Client::call`에 둠. 모든 GitHub 요청이 지나는 곳이고 레포 아래의 경로를 앎. `io::http`는 웹훅과 Jira의 주소도 보내서 어느 경로가 병합인지 모름
- 병합 거절의 글은 `RoleError::MergeRefused`의 것임. Go는 `GitHub PUT /pulls/7/merge: 병합은 사람만 합니다. 이 요청은 보내지 않습니다`
- 빈 글, `.`, `..`인 일감 ID는 요청을 보내지 않고 오류임. `reqwest`가 주소의 `..`을 접어 `DELETE /issues/../labels/…`가 레포의 레이블을 지우는 요청이 됨. Go는 접지 않고 그대로 보냄
- 답의 JSON을 읽지 못하면 `RoleError::Transport`이고 글은 `GitHub GET /issues/1: 답의 JSON을 읽지 못함: …`임. 까닭의 글은 Go `encoding/json`과 다름
- 연결 실패와 시간 초과의 글 앞에 어느 요청인지를 붙임
- `null`인 필드는 없는 필드로 봄. Go와 갈리는 것은 `"pull_request": null` 하나임. Go는 PR로 보고 Rust는 이슈로 봄. GitHub는 이슈에 이 필드를 싣지 않음
- 필드 이름의 대소문자를 가림. Go는 가리지 않음. GitHub와 Jira의 답은 이름이 정해져 있음
- `merge_commit`은 병합됐어도 SHA가 비면 `None`임. 부르는 Go 쪽도 빈 SHA를 건너뜀

## 안전장치와 테스트

장치를 빼면 실패해야 하는 테스트임. Rust 테스트는 `crates/factory`에 있고, 다른 곳이면 적음.

### 판정은 파일, 프로세스, 네트워크를 모름

| 장치 | 테스트 |
|---|---|
| `judge`, `core`, `config`에 입출력 이름이 없고 `roles`에는 시계만 있음 | `judge_modules_have_no_io`(「`factory`의 모듈」의 금지 목록을 소스에서 찾음. `io`에서 같은 목록이 1건 이상 나오는지도 봐서 찾기가 헛돌지 않게 함) |
| 새 판정 파일이 목록에서 빠지지 않음 | `every_source_file_belongs_to_a_layer`(`src` 아래 파일마다 층이 하나 정해져 있음) |
| 판정이 유니코드 `\b`·`\d`를 쓰지 않음 | `judge_patterns_are_ascii` |
| `gocompat`과 `shellnames`가 순수함 | `gocompat_has_no_io`(`crates/gocompat`) |

### 재생에서 단계별 기록이 같음

| 장치 | 테스트 |
|---|---|
| Go와 Rust의 재생 기록이 같음 | `replay_records_match_go`(`FACTORY_GO_BIN`이 있을 때. CI가 늘 주고, `CI`가 있는데 이 값이 없으면 실패함) |
| 대조기가 열을 빠뜨리지 않음 | `comparison_notices_every_column`(`crates/parity`) |
| 원인마다 사례가 있음 | `every_cause_has_a_case` |
| 낡은 허용 차이가 남지 않음 | `stale_allowed_difference_fails`(`crates/parity`) |
| 허용 차이로 결과나 가림을 덮지 못함 | `allowed_difference_never_changes_outcome`, `allowed_difference_never_unmasks`(`crates/parity`) |
| 정체와 사례 해시가 Go와 같음 | `replay_identity_matches_go`, `case_hash_matches_go` |
| 재생이 운영 저널과 상태 폴더에 쓰지 않음 | `replay_leaves_the_production_state_alone` |

### Go의 안전장치가 같은 사례로 막음

| 장치 | 테스트 |
|---|---|
| 보호 경로를 바꾸면 `escalated`(`protected_path`)이고 올리지 않음 | `protected_change_stops_like_go`(기본 여덟 개와 대상 레포가 더한 `testdata/`. 이름 바꾸기, 지우기, 링크로 바꾸기, 한글 이름) |
| 경로 규칙이 Go와 같음 | `path_rules_match_go`, Go `TestPathRules_SharedCases` |
| 설정과 검증 명령은 base의 것 | `verify_uses_the_base_config`(에이전트가 `.factory.yaml`을 바꾼 사례) |
| 검증 단계의 컨테이너는 네트워크가 없음 | `docker_args_match_go`(단계마다. 검증이면 `--network none`이고 비밀값 이름이 없음), `verify_container_cannot_reach_the_network`(진짜 docker. `FACTORY_DOCKER_IMAGE`가 있을 때) |
| 호스트 검증에 비밀값과 온라인 설정이 가지 않음 | `host_env_matches_go`(단계마다 지우는 이름과 오프라인 환경변수) |
| 비밀값이 든 변경을 올리지 않음 | `secret_in_diff_stops_like_go`(`+`로 시작하는 줄, 지운 줄, CR이 든 값, 여러 줄 값) |
| 숨은 글이 관문과 에이전트에 보이지 않음 | `hidden_text_is_removed_like_go` |
| 허용한 작성자의 일감만 받음 | `unknown_author_is_skipped` |
| 에이전트가 심은 git 훅과 하위 저장소가 호스트에서 돌거나 올라가지 않음 | `planted_hooks_do_not_run`, `nested_repository_is_refused` |
| 지우기와 폴더 비우기가 링크를 따라가지 않음 | `delete_stays_inside_the_tree`, `clean_does_not_follow_links` |
| holdout 파일이 폴더 밖에 쓰이지 않음 | `holdout_overlay_stays_inside` |
| 병합하지 않음 | `merge_endpoints_are_refused`(PR 병합과 `/merges`에 GET 아닌 요청), `source_has_no_merge_call`(Go `TestSource_HasNoMergeCall`의 Rust 쪽) |
| 같은 상태 폴더에서 둘이 돌지 않음 | `state_lock_is_shared_with_go`(Go 바이너리가 쥔 동안 Rust가 거절하고, 반대도 같음) |
| 넘긴 저널에 Go가 쓰지 않고 안 넘긴 저널에 Rust가 쓰지 않음 | Go `TestProjectRun_SkipsHandedOverJournal`, `core_refuses_a_journal_go_still_owns`(`crates/journal`) |
| 실행이 열린 저널을 넘기지 않음 | `adopt_refuses_unfinished_runs`(`crates/journal`) |
| 표의 정의가 Go와 같음 | `core_schema_matches_go`, `adopt_upgrades_old_journals_like_go`(`crates/journal`) |

### 나가는 글의 가림

| 장치 | 테스트 |
|---|---|
| 값의 가림이 Go와 같음 | `values_only_matches_go`(`crates/redact`, 3단계의 공유 사례) |
| 본문 줄의 언급(`@이름`), 이슈 참조(`#12`, `GH-12`, 주소), 공백 처리가 Go와 같음 | `body_lines_match_go`, Go `TestBodyLine_SharedCases` |
| 문서 불일치 줄은 언급과 이슈 참조만 끊기고 줄바꿈과 공백이 Go와 같게 남음 | `cut_refs_matches_go`, Go `TestCutRefs_SharedCases`. 여러 줄, 빈 줄, 들여쓰기, 이어진 공백, 한글에 붙은 `GH-12`가 든 사례를 넣음 |
| 나가는 곳 모두에 비밀값이 남지 않음 | `every_sink_masks_planted_secrets`. 비밀값을 일감 제목, 에이전트 답, 검증 출력, 리뷰 지적, 오류 글에 심고 저널 파일, 일감 코멘트, PR 제목과 본문, 알림, 실행 기록, 남긴 지시 글, 진행 로그, 표준 오류를 찾음. `Sink::ALL`에 있는데 사례가 없으면 실패함 |
| 자르기 전에 가림 | `masking_happens_before_clipping`(값이 자르는 경계에 걸침) |
| `Masked`를 다른 곳에서 만들지 못함 | 비공개 필드라 컴파일이 막음. `masked_literal_takes_only_source_text`가 `Masked::literal`에 `&'static str`만 받는지 봄(`Box::leak`이 소스에 없음) |
| 저널에 쓰는 길이 하나임 | `only_the_recorder_writes_text`(`pipeline::Recorder` 밖에서 `CoreJournal`의 글 쓰기 메서드를 부르지 않음) |
| 웹훅 주소와 토큰이 오류 글에 없음 | `http_errors_hide_urls_and_tokens` |
| 네트워크로 나가는 곳이 `io::http` 하나임 | `only_http_reaches_the_network` |

### 자식 프로세스

| 장치 | 테스트 |
|---|---|
| 프로세스를 띄우는 곳이 `io::proc` 하나임 | `only_proc_spawns`(`Command::new`가 `io/proc.rs`에만 있고 거기서 1건 이상) |
| 인자가 셸을 거치지 않음 | `arguments_reach_the_child_untouched`(공백, `;`, `$(…)`, 따옴표, 줄바꿈이 든 일감 ID·브랜치·파일 이름·이미지 이름) |
| `sh -c`는 저장소가 적은 명령에만 씀 | `shell_is_used_only_for_repository_commands`(`"-c"`가 나오는 소스 위치가 정해진 두 곳뿐) |
| `-`로 시작하는 주소와 브랜치가 옵션이 되지 않음 | `git_operands_follow_a_separator` |
| 멈추면 컨테이너와 네트워크가 남지 않음 | `cancel_removes_container_and_network`(가짜 `docker`의 부르기 기록) |

## 지적 판정(#11)

### 이미 있는 것과 남은 것

| #11의 항목 | 지금 | 4단계 |
|---|---|---|
| 지적마다 지문 | Go가 `findings.key`에 적음(#225) | 그대로 옮김(단위 9) |
| 되풀이된 지문 보기 | 표만 있음 | `factory findings`(단위 13) |
| 판정과 기각 사유 | 없음 | 표 `finding_verdicts`와 `findings judge`(단위 13) |
| 기각한 지문을 리뷰에 넣을지 재기 | 없음 | 설정 하나와 `findings rate`(단위 13) |
| ontology의 Finding 객체 | 없음 | ontology 저장소의 이슈로 남김. 읽을 표와 열은 이 절이 계약임 |

### 표와 명령

```sql
CREATE TABLE IF NOT EXISTS finding_verdicts (
	id         INTEGER PRIMARY KEY,
	key        TEXT    NOT NULL,
	verdict    TEXT    NOT NULL CHECK (verdict IN ('confirmed', 'needs_check', 'rejected')),
	reason     TEXT    NOT NULL DEFAULT '',
	created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS finding_verdicts_key ON finding_verdicts(key, id);
```

- 판정은 사람이 지문마다 함. 같은 지문의 마지막 줄이 지금의 판정임. 줄이 없으면 「검증 필요」로 보임
- `rejected`는 사유가 있어야 함. 사유는 `Masker`를 거쳐 적음
- 리뷰어에게 판정을 시키지 않음. 지문을 함께 적게 했을 때 리뷰가 일감을 막는 쪽으로 기운 일이 있음(#225). 리뷰 지시는 그대로 둠
- `factory findings`는 지문, 서로 다른 실행 수, 서로 다른 일감 수, 마지막 때, 판정을 실행 수가 많은 순서로 냄. 두 번 이상이면 「되풀이」를 붙임
- Rust가 소유한 표라 넘기기 전의 저널에도 적음. Go의 표는 건드리지 않음
- Finding 객체가 읽을 것: `findings`(열 전부)와 `finding_verdicts`를 `key`로, 일감과 PR은 `runs.task_id`와 `runs.url`로 이음

### 리뷰에 넣는 실험

- 설정 `reviewer.rejected_keys: true`일 때만 리뷰 지시 끝에 기각된 지문과 사유를 태그 안 자료로 넣음(최근 30개까지 [가정]). 기본은 꺼짐이고 꺼진 때의 지시 글은 Go와 글자 그대로 같음
- Go는 이 키를 모르므로 설정 오류로 거절함. 넘긴 프로젝트에서만 씀
- 재생의 정체에는 켠 때에만 지시 글과 지문 목록이 들어감. 켜고 끈 두 설정을 `replay compare`로 견줄 수 있음
- `findings rate <작업>/<이름표>`는 그 이름표의 재생 저널에서 두 비율을 냄. 판정은 `-c`로 준 프로젝트의 저널에서 읽음
  - 기각 재등장: 기각한 지문이 다시 나온 실행의 비율. 낮아져야 함
  - 확인 유지: 확인한 지문이 나와야 하는 사례에서 다시 나온 실행의 비율. 떨어지면 켜지 않음
- 확인한 지문이 나와야 하는 사례는 `case.yaml`에 새 키를 더하지 않고, 기준 이름표에서 그 지문이 한 번이라도 나온 사례로 정함
- 운영 기본값을 켤지는 잰 값을 보고 사람이 정함

단위 13을 구현하며 더하거나 바꾼 것은 아래임.

- `findings rate`에 `-base <작업>/<기준 이름표>`를 더함. 폴더 하나만 받으면 확인한 지문이 나와야 하는 사례를 정할 기준 이름표를 줄 자리가 없음. 적지 않으면 그 이름표 자신이 기준임
- 두 비율의 분모는 리뷰가 판정을 낸 실행임. 리뷰에 닿지 못한 실행을 넣으면 에이전트 오류가 많은 쪽의 비율이 낮게 나옴
- `journal_parts`에 `verdicts` 줄(버전 1)을 적음. 다른 Rust 표처럼 저널이 더 새것이면 적지 않음
- 두 번째 리뷰의 지시에도 기각한 지문을 넣음. `findings`에는 두 리뷰의 지적이 함께 있어 한쪽에만 넣으면 다른 쪽의 기각한 지적이 줄지 않음
- `replay run`은 견줄 설정의 저널에서 지문 목록을 한 번 읽어 칸마다 넘김. 재생 저널은 새것이라 판정이 없음
- 지적에 없는 지문에도 판정을 적고 알림을 냄. 재생에서만 나온 지문을 판정할 수 있어야 함
- 설정 묶음의 Go 필드 이름을 비우면 오류 글의 형에서 빠짐. `reviewer`의 오류 글이 Go와 그대로 같음
- `io/replay.rs`(칸 목록), `judge/prompt.rs`(기각한 지적 절), `judge/replay.rs`(정체), `config.rs`, `pipeline`, `cli/replay.rs`도 고침. 파일 목록에는 없지만 설정과 정체가 거기 있음

## #23이 걸릴 자리

구현하지 않음. 뒤에 더할 때 아래 자리에 붙고, 지금의 형식을 바꾸지 않아도 됨.

| 하는 일 | 걸릴 자리 |
|---|---|
| 의존성 버전만 올리는 PR | `judge::plan`의 점검 결과 → 일감 글을 만드는 함수. 바꿔도 되는 경로를 `go.mod` 같은 선언 파일로 좁히는 것은 `judge::paths`의 허용 경로가 이미 함 |
| 병합은 사람 | `io::github`의 병합 경로 거절이 그대로 막음 |
| 배포된 빌드에 커밋이 있는지 | bot-loop/deploy-check#15. 팩토리는 `runs.merge_sha`를 넘겨주기만 함 |
| 티켓 종료 | bot-loop/bot-guard#7. `Tracker`에 종료 메서드를 더하지 않음. 팩토리가 `done`으로 바꾸지 않는 규칙(`SPEC.md` 1)을 지킴 |

## 파일별 변경 목록

구현 작업은 이 목록을 수정 범위로 삼음. 단위 번호는 「작업 단위」에 있음. `Cargo.lock`은 의존성을 바꾸는 단위마다 함께 바뀜.

### Rust

| 파일 | 단위 | 바꾸는 것 |
|---|---|---|
| `crates/gocompat/Cargo.toml`, `crates/gocompat/src/lib.rs` | 1 | 새 크레이트 |
| `crates/gocompat/src/flags.rs`, `gofmt.rs`, `yaml.rs`, `json.rs` | 1 | `ontology`에서 옮김. `flags::parse`가 옵션 목록을 인자로 받음. 기간의 글, 단순 소문자, HTML 이스케이프 |
| `crates/gocompat/src/yaml_out.rs` | 1 | YAML 쓰기 |
| `crates/gocompat/tests/shared.rs` | 1 | 공유 사례, `gocompat_has_no_io` |
| `crates/ontology/Cargo.toml`, `crates/ontology/src/lib.rs`, `cli.rs`, `flags.rs`, `gofmt.rs`, `yaml.rs`, `json.rs` | 1 | 옮긴 모듈을 다시 내보내고 `Related`에 기대는 부분만 남김 |
| `crates/factory/Cargo.toml`, `crates/factory/src/lib.rs`, `crates/factory/src/core.rs`, `crates/factory/src/judge/mod.rs` | 2 | 새 크레이트. 의존성은 쓰는 단위가 더함 |
| `crates/factory/src/judge/spec.rs`, `prompt.rs`, `answer.rs` | 2 | 관문, 지시, 답 |
| `crates/factory/tests/shared.rs` | 2, 3, 4, 7, 8, 10 | 공유 사례를 읽는 테스트 |
| `crates/factory/tests/boundary.rs` | 2~12 | 층 경계. 단위마다 새 파일의 층을 더함 |
| `crates/factory/src/judge/paths.rs`, `diff.rs`, `outgoing.rs`, `plan.rs` | 3 | 나머지 판정. `plan.rs`는 11, 12도 고침 |
| `crates/redact/src/lib.rs`, `crates/redact/tests/shared.rs` | 3 | `values_only`와 대조 |
| `crates/factory/src/roles.rs` | 4 | 트레이트, `Cancel` |
| `crates/factory/src/io/mod.rs`, `proc.rs`, `git.rs`, `runner.rs`, `agent.rs` | 4 | 프로세스, 실행기, 에이전트 |
| `crates/factory/tests/runner.rs` | 4 | 가짜 `docker`, 취소, 인자 |
| `crates/factory/src/config.rs` | 5, 9 | 5가 대상 레포 설정, 9가 프로젝트 설정 |
| `crates/factory/src/io/workspace.rs`, `crates/factory/tests/workspace.rs` | 5 | 작업 폴더와 그 테스트 |
| `crates/journal/src/core.sql`, `core.rs`, `crates/journal/src/lib.rs`, `error.rs`, `reader.rs` | 6 | Go 표의 정의와 쓰기, 읽기 메서드, 새 오류 |
| `crates/journal/tests/core.rs` | 6 | 표 정의, 넘기기, Go 바이너리와 번갈아 쓰기 |
| `crates/journal/tests/boundary.rs` | 6, 9 | 6이 `only_journal_opens_writable_connections`의 예외에 `core.rs`를 더함. 9가 `only_factoryd_depends_on_journal`을 `only_factory_and_factoryd_depend_on_journal`로 바꾸고 `factoryd_does_not_use_the_core_journal`을 더함 |
| `crates/journal/src/writer.rs` | 바꾸지 않음 | `writer_does_not_create_a_missing_journal`은 그대로 통과함. 만드는 길은 `CoreJournal::create`로만 엶 |
| `crates/factory/src/io/localmd.rs`, `state.rs`, `host.rs` | 7 | 로컬 어댑터, 시계, 환경변수, 디스크, 잠금, 신호 |
| `crates/factory/src/io/http.rs`, `notify.rs`, `heartbeat.rs` | 7 | HTTP 출구, 웹훅, 살아 있음 신호 |
| `crates/factory/src/io/github.rs`, `jira.rs`, `crates/factory/src/judge/markup.rs` | 8 | 어댑터와 Jira 표기 |
| `crates/factory/tests/http.rs` | 7, 8 | 가짜 서버로 주고받은 요청 견주기 |
| `crates/factory/src/pipeline/mod.rs`, `run.rs`, `publish.rs`, `recorder.rs` | 9 | 실행 하나의 흐름, 기록 |
| `crates/factory/src/main.rs`, `crates/factory/src/cli/mod.rs`, `build.rs`, `crates/factory/build.rs` | 9 | 명령줄, 역할 채우기, 빌드 커밋. `cli/mod.rs`는 10~13도 명령을 더함 |
| `crates/factory/tests/pipeline.rs` | 9, 11 | 실행 흐름, 비밀값 심기, 원인마다의 결과 |
| `crates/factory/src/judge/replay.rs`, `crates/factory/src/io/replay.rs`, `crates/factory/src/cli/replay.rs` | 10 | 재생. `extract`는 12 |
| `crates/parity/Cargo.toml`, `crates/parity/src/lib.rs`, `crates/parity/src/journal.rs`, `crates/parity/src/pair.rs` | 10 | 저널 견주기, 두 바이너리 차례로 돌리기, 허용 차이 |
| `crates/factory/tests/replay_parity.rs` | 10, 11 | 재생 대조, 원인마다의 사례 |
| `crates/factory/src/pipeline/poll.rs`, `resume.rs`, `rework.rs`, `settle.rs`, `scout.rs` | 11 | 주기 실행 |
| `crates/factory/src/cli/status.rs`, `crates/factory/tests/scenarios.rs` | 11 | `list`, `status`, `stats`, `clean`과 명령 대조 |
| `crates/factory/src/cli/doctor.rs`, `init.rs`, `digest.rs`, `extract.rs`, `crates/factory/src/io/draft.rs` | 12 | 나머지 명령과 초안 쓰기 |
| `crates/journal/src/verdicts.rs`, `crates/journal/src/verdicts.sql`, `crates/factory/src/cli/findings.rs`, `crates/factory/tests/findings.rs` | 13 | 판정 표와 명령 |

- `parity`는 `rusqlite`에 기대지 않고 `journal::Reader`에 표를 통째로 읽는 메서드를 두어 씀. 그래서 `only_factory_and_factoryd_depend_on_journal`은 개발용 의존인 `parity`를 이름으로 뺌

### Go와 함께 읽는 자료

| 파일 | 단위 | 바꾸는 것 |
|---|---|---|
| `testdata/gocompat/*.json`, `internal/localmd/sharedcases_test.go` | 1, 7 | 소문자, 기간, YAML 쓰기의 사례. 7이 로컬 일감과 문맥 고르기의 사례를 더함 |
| `testdata/factory/judge/*.json` | 2, 3, 4, 5, 9, 10, 12 | 판정 사례와 Go의 결과 |
| `internal/pipeline/sharedcases_test.go` | 2, 3 | `TestJudge_SharedCases`, `TestBodyLine_SharedCases`, `TestCutRefs_SharedCases` |
| `internal/workspace/sharedcases_test.go` | 3, 5 | `TestPathRules_SharedCases`, 대상 레포 설정의 오류 글 |
| `internal/runner/sharedcases_test.go`, `internal/agent/sharedcases_test.go` | 2, 4 | docker 인자, 호스트 환경변수, 에이전트 출력 |
| `internal/journal/journal.go`, `internal/journal/handover_test.go` | 6 | `HandedOver` |
| `cmd/factory/main.go`, `cmd/factory/handover_test.go` | 6 | 넘긴 저널 건너뛰기, `TestProjectRun_SkipsHandedOverJournal` |
| `testdata/factory/http/*.json`, `internal/github/sharedcases_test.go`, `internal/jira/sharedcases_test.go`, `internal/notify/sharedcases_test.go` | 7, 8 | 주고받은 요청 |
| `cmd/factory/sharedcases_test.go` | 9, 10, 12 | 설정 오류 글, 정체, 사례 해시, 비교, 사례 초안, 레포 주소 |
| `testdata/factory/replay/`(`setup.sh`, 사례, 가짜 에이전트, `exempt.json`), `testdata/factory/expected-diff.json` | 10, 11, 12 | 재생 사례와 허용 차이 |
| `testdata/factory/scenarios/` | 11, 12 | 명령의 차례 |

### CI, 문서, 예시

| 파일 | 단위 | 바꾸는 것 |
|---|---|---|
| `.github/workflows/ci.yml` | 6, 10 | `rust` 작업에 `go build -o "$RUNNER_TEMP/factory-go" ./cmd/factory`와 `FACTORY_GO_BIN`, git 사용자 이름, 타임아웃 30분. `setup-go`는 3단계 단위 2가 더한 것을 씀 |
| `SPEC.md` | 6, 9, 13 | §3에 `core` 줄과 넘기기, 새 표. §4에 Rust의 알려진 차이. §2-5에 `reviewer.rejected_keys` |
| `docs/지도.md` | 2, 6, 9 | 크레이트와 저널을 쓰는 쪽 |
| `docs/위협.md` | 9 | 안전장치마다 Rust의 이름 |
| `docs/결정.md` | 6, 13 | 데몬을 거치지 않는 이유, 판정을 사람이 하는 이유 |
| `docs/운영.md` | 14 | 넘기기, 되돌리기, 두 타이머를 함께 돌리는 동안 보는 것 |
| `docs/러스트-이전.md` | 1~14 | 1이 CLI 줄, 단위마다 「진행」 한 줄, 14에서 4단계 끝남 |
| `README.md` | 14 | Rust 바이너리 빌드와 `factory-rs` |
| `examples/personal/poll.sh`, `cmd/factory/pollscript_test.go` | 14 | `exec "${FACTORY_BIN:-factory}"`. 기본은 지금과 같음. 테스트에 `FACTORY_BIN` 사례 |
| `examples/personal/systemd/factory-rs-poll.service`, `factory-rs-poll.timer` | 14 | Rust 타이머 예시 |

- 기대값이 달라지는 기존 Go 테스트는 없음. 더하는 검사는 `core` 줄이 있는 저널에서만 돎 [미확인: 단위 6에서 `go test ./...`로 확인]
- 기대값이 달라지는 기존 Rust 테스트는 3단계의 둘(`only_factoryd_depends_on_journal`, `only_journal_opens_writable_connections`)임
- `internal/github/nomerge_test.go`처럼 소스를 훑는 Go 테스트는 `cmd`와 `internal`만 봄. `crates`는 Rust 테스트가 맡음
- `SPEC.md`와 `testdata/`는 팩토리 에이전트의 보호 경로임. 사람이 맡긴 구현이라 위 목록에 있는 것만 고침

### 다른 작업과 겹치는 파일

| 파일 | 겹치는 작업 | 나누는 법 |
|---|---|---|
| `internal/pipeline/secrets.go`, `pipeline.go` | #57(PR #65), #58, #59, #60, #61 | 그 이슈가 고침. 4단계는 이 파일을 고치지 않음. 고친 PR이 병합되면 그 뒤 단위가 `UPDATE_FACTORY_CASES=1`로 사례를 다시 쓰고 Rust를 맞춤. 먼저 옮긴 뒤면 허용 차이에 이슈 번호로 적음 |
| `cmd/factory/replaycase.go`, `replay.go` | #62, #63 | 위와 같음 |
| `cmd/factory/main.go` | 3단계 단위 4(`secretNames`) | 단위 6은 `projectRun`의 검사만 더함 |
| `crates/journal`, `crates/redact` | 3단계 단위 2, 3 | 3단계가 만들고 4단계가 더함. `daemon.sql`과 `Writer`는 고치지 않음 |
| `crates/ontology/Cargo.toml` | 3단계 단위 1 | 먼저 병합된 쪽 위에 얹음. 고치는 줄이 다름 |
| `crates/factoryd` | 3단계 단위 4~7 | 4단계는 고치지 않음 |
| `.github/workflows/ci.yml` | 3단계 단위 2 | `setup-go`는 3단계 것 하나만 둠 |
| `SPEC.md`, `docs/러스트-이전.md` | 3단계 | 각자의 절만 고침 |

## 공통 검증 명령

CI의 `check`, `rust` 작업과 같음. 단위마다 이것을 먼저 돌림.

```sh
test -z "$(gofmt -l .)" && go vet ./... && golangci-lint run ./... && go test ./... && go run ./checks/retired scan
cargo fmt --all --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked
```

- 대조에 쓰는 Go 바이너리는 같은 커밋에서 만듦: `go build -o /tmp/factory-go ./cmd/factory`
- 작업 폴더마다 `CARGO_TARGET_DIR`을 따로 둠
- 판정을 옮긴 단위는 공유 사례를 다시 써도 바뀌는 것이 없어야 함: `UPDATE_FACTORY_CASES=1 go test ./... && git diff --exit-code testdata/factory`

## 확인하지 못하는 것

- 실제 LLM을 부르는 실행의 대조. 답이 매번 달라 단계별 기록을 견줄 수 없음. 가짜 에이전트로 갈음하고, 운영에서의 차이는 6단계가 나란히 돌려 봄
- 실제 GitHub와 Jira의 답. 가짜 서버로만 견줌. Jira는 Go도 실제 연결을 확인하지 못했음(#1)
- 리눅스의 `reflink-copy`, `statvfs`, `aws-lc-sys` 빌드. 실측은 macOS에서 함. 단위 5와 7의 CI에서 드러남
- 격리 안에서 도는 실제 Claude Code(#2). 단위 14는 네트워크를 막는지와 파일이 올라가는지만 봄
- `brush-parser`가 앞으로 새 셸 꼴에서 Go와 갈리는 것. 지금 아는 차이 셋만 목록에 있음
- 손으로 `core` 줄을 지우거나 옛 Go 바이너리를 쓰는 것. 단위 6 이전에 만든 Go 바이너리는 `core` 줄을 보지 않음. 넘기기 전에 Go 바이너리를 먼저 새로 깔아야 함
- 바로 부른 프로세스가 남긴 손자 프로세스. Go와 같이 끝내지 않음
- HTTP 상한 60초와 연결 10초, 판정 지문 30개가 알맞은지. 근거 없이 정한 값임

## 참고

확인한 날은 2026-12-24임.

1. `reqwest` 0.13의 기능과 blocking 클라이언트: https://docs.rs/reqwest/0.13.5/reqwest/
2. `rustix` 1: https://docs.rs/rustix/1.1.7/rustix/
3. `reflink-copy` 0.1: https://docs.rs/reflink-copy/0.1.34/reflink_copy/
4. `cap-std` 4: https://docs.rs/cap-std/4.0.3/cap_std/
5. `signal-hook` 0.4: https://docs.rs/signal-hook/0.4.6/signal_hook/
6. `clap` 4: https://docs.rs/clap/4.6.10/clap/
7. `std::io::pipe`: https://doc.rust-lang.org/std/io/fn.pipe.html
8. `regex`의 유니코드와 `(?-u:…)`: https://docs.rs/regex/1.13.2/regex/#unicode, Go의 문법: https://pkg.go.dev/regexp/syntax
9. 버전과 배포일: https://crates.io/api/v1/crates/{이름}

## 작업 단위

앞 단위만 병합돼도 main이 빌드되고 Go의 동작은 그대로임. 단위 6이 Go에 더하는 검사도 넘긴 저널에서만 돎. PR 본문 첫 줄은 1~12가 `Refs #8`, 13이 `Refs #11`, 14가 `Closes #8`. #11은 ontology 저장소의 Finding 객체까지 끝난 뒤 사람이 닫음.

| 단위 | 이슈 제목 안 | 범위 | 범위 밖 | 선행 |
|---|---|---|---|---|
| 1 | [Rust 이전] Go 출력 호환 gocompat 크레이트 분리 | `ontology`의 네 모듈 옮기기, YAML 쓰기, 기간과 소문자 | `ontology`의 동작 변경 | 없음 |
| 2 | [Rust 이전] factory 명세 관문·지시·답 판정 구현 | `factory` 크레이트, `core`, `judge::{spec, prompt, answer}`, 공유 사례의 틀, 층 경계 테스트 | 입출력 | 1 |
| 3 | [Rust 이전] factory 경로 규칙·diff·가림 판정 구현 | `judge::{paths, diff, outgoing, plan}`, `redact::values_only` | 모양으로 가리기 | 2, 3단계 단위 3 |
| 4 | [Rust 이전] factory 프로세스·Docker·에이전트 실행 구현 | `roles`, `io::{proc, git, runner, agent}` | 작업 폴더 | 3 |
| 5 | [Rust 이전] factory 작업 폴더와 검증 폴더 구현 | `io::workspace`, 대상 레포 설정 | 파이프라인 | 4 |
| 6 | [Rust 이전] journal의 Go 표 쓰기와 넘기기 구현 | `CoreJournal`, 읽기 메서드, Go의 건너뛰기 검사 | `factory` 명령 | 3단계 단위 2 |
| 7 | [Rust 이전] factory 로컬 창구와 웹훅 알림 구현 | `io::{localmd, state, host, http, notify, heartbeat}` | GitHub, Jira | 4 |
| 8 | [Rust 이전] factory GitHub·Jira 어댑터 구현 | `io::{github, jira}`, 병합 경로 거절 | 새 API | 7 |
| 9 | [Rust 이전] factory run 파이프라인과 CLI 구현 | 일감 하나의 처음부터 올리기까지, 설정, `run`, `journal adopt`·`release`, `version` | `poll`, 재작업 | 5, 6, 8 |
| 10 | [Rust 이전] factory replay와 Go 재생 대조 구현 | `replay run`·`compare`, 저널 견주기, 허용 차이, 재생 사례 | `replay extract` | 9 |
| 11 | [Rust 이전] factory poll·재작업·scout 구현 | 주기 실행의 모든 갈래, `list`, `status`, `stats`, `clean`, 명령 대조 | `digest` | 10 |
| 12 | [Rust 이전] factory doctor·digest·extract 구현 | 남은 명령, `shellnames` 부르기 | 새 점검 | 11 |
| 13 | [Rust 이전] 리뷰 지적 판정 기록과 재생 측정 구현 | `finding_verdicts`, `findings` 명령, `reviewer.rejected_keys` | ontology의 Finding 객체, 기본값 켜기 | 12 |
| 14 | [Rust 이전] factory 재생 대조 확인과 넘기기 문서화 | Docker로 돌린 재생, 프로젝트 하나 넘기고 되돌리기, 문서, 타이머 예시 | 코드 변경. 결함이 나오면 새 이슈. 전체 전환(#9) | 12 |

- 6은 1~5와 함께, 7은 5와 함께 해도 됨. 13은 14와 순서를 바꿔도 됨
- 단위마다 새로 만들거나 고칠 파일은 「파일별 변경 목록」의 단위 열을 따름. 아래 명령은 공통 검증 명령 다음에 돌리고, 따로 적지 않으면 기대는 종료 코드 0임

### 단위 1

```sh
cargo test --locked -p gocompat -p ontology
ONTOLOGY_GO_BIN=<Go ontology 바이너리> cargo test --locked -p ontology parity_with_go
go test ./internal/localmd -run TestFrontmatter_SharedCases -count=1 -v
git diff --exit-code origin/main -- testdata/ontology      # 골든이 바뀌지 않음
```

- 안전장치: `gocompat_has_no_io`, `yaml_out_matches_go`(사례는 콜론, 따옴표, `yes`, 숫자 꼴, 빈 글, 줄바꿈이 든 제목), `duration_text_matches_go`

### 단위 2

```sh
cargo test --locked -p factory
go test ./internal/pipeline ./internal/agent -run 'TestGolden|TestJudge_SharedCases|TestParse_SharedCases' -count=1 -v
UPDATE_FACTORY_CASES=1 go test ./internal/pipeline ./internal/agent && git diff --exit-code testdata/factory
```

- 기대: 지시 글이 Go와 글자 그대로 같음(지시 종류 전부와 재작업, 되풀이 시도의 사유 글). `testdata/golden.json`의 절 넷을 Rust도 통과함
- 안전장치: `judge_modules_have_no_io`, `every_source_file_belongs_to_a_layer`, `judge_patterns_are_ascii`, `hidden_text_is_removed_like_go`

### 단위 3

```sh
cargo test --locked -p factory -p redact
go test ./internal/pipeline ./internal/workspace -run 'SharedCases' -count=1 -v
```

- 요약 글과 `init`의 제안은 Go 함수가 `cmd/factory`에 있어 이 단위에 공유 사례가 없음. Go의 출력을 옮겨 적은 `digest_message_has_counts_before_lists`, `init_drafts_follow_the_build_tool`로 보고, 명령 대조는 단위 12가 함
- 안전장치: `path_rules_match_go`, `values_only_matches_go`, `body_lines_match_go`, `cut_refs_matches_go`, `masking_happens_before_clipping`, `masked_literal_takes_only_source_text`. diff의 비밀값 검사는 `secret_scan_matches_go`(실행까지 막는 것은 단위 9)

### 단위 4

```sh
cargo test --locked -p factory --test runner
go test ./internal/runner -run TestDockerArgs_SharedCases -count=1 -v
```

- 기대: 단계 셋과 네트워크 방식 셋(닫힘, 허용 호스트, 전부 열림)의 docker 인자가 Go와 같음
- 안전장치: `only_proc_spawns`, `arguments_reach_the_child_untouched`, `docker_args_match_go`, `host_env_matches_go`, `cancel_removes_container_and_network`

### 단위 5

```sh
cargo test --locked -p factory --test workspace
go test ./internal/workspace -run 'SharedCases' -count=1 -v
```

- 기대: Go `internal/workspace`의 테스트마다 같은 뜻의 Rust 테스트가 있음. 옮기지 않은 것은 PR에 이유를 적음
- 안전장치: `verify_uses_the_base_config`, `planted_hooks_do_not_run`, `nested_repository_is_refused`, `delete_stays_inside_the_tree`, `clean_does_not_follow_links`, `git_operands_follow_a_separator`, `shell_is_used_only_for_repository_commands`

### 단위 6

```sh
go build -o /tmp/factory-go ./cmd/factory
FACTORY_GO_BIN=/tmp/factory-go cargo test --locked -p journal
go test ./internal/journal ./cmd/factory -run 'HandedOver|TestSchema_MatchesSharedDump' -count=1 -v
```

- 기대: Go가 만든 저널을 `adopt`하고 Rust가 실행 하나를 적은 뒤 `release`하면 Go `status`와 `stats`가 그 실행을 셈. 넘긴 동안 Go `poll`은 건너뜀 줄을 내고 0으로 끝남
- 안전장치: `core_schema_matches_go`, `adopt_upgrades_old_journals_like_go`, `adopt_refuses_unfinished_runs`, `core_refuses_a_journal_go_still_owns`, Go `TestProjectRun_SkipsHandedOverJournal`
- 단위 6이 병합돼도 `adopt`를 부르는 명령이 아직 없어 운영 저널은 바뀌지 않음

### 단위 7

```sh
cargo test --locked -p factory --test http --test shared
go test ./internal/notify ./internal/localmd -run 'SharedCases' -count=1 -v
```

- 안전장치: `http_errors_hide_urls_and_tokens`, `signal_waits_for_the_running_request`, `state_lock_is_shared_with_go`(`FACTORY_GO_BIN`의 `clean`이 잠금에서 실패하는지로 봄)

### 단위 8

```sh
cargo test --locked -p factory --test http
go test ./internal/github ./internal/jira -run 'SharedCases|NoMergeCall|RefusesMergeEndpoints' -count=1 -v
```

- 기대: 부르기마다 메서드, 경로, 질의, 본문과 결과가 Go와 같음. 쪽 넘기기, 라벨 바꾸기, 작성자 거르기를 넣음
- 안전장치: `merge_endpoints_are_refused`, `source_has_no_merge_call`

### 단위 9

```sh
cargo test --locked -p factory
cargo build --locked --release -p factory
target/release/factory -c <로컬 일감 설정> run -json T-1       # {"task":"T-1","outcome":"published",…}
/tmp/factory-go -c <같은 모양의 다른 폴더> run -json T-1        # url의 폴더 이름만 다름
target/release/factory -c <Go가 쓰던 프로젝트> run T-1          # 넘기지 않은 저널이라 종료 코드 1
```

- 안전장치: `non_utf8_file_name_stops_the_run`, `non_utf8_secret_refuses_to_start`, `protected_change_stops_like_go`, `secret_in_diff_stops_like_go`, `unknown_author_is_skipped`, `every_sink_masks_planted_secrets`, `only_the_recorder_writes_text`, `only_factory_and_factoryd_depend_on_journal`, `factoryd_does_not_use_the_core_journal`

### 단위 10

```sh
go build -o /tmp/factory-go ./cmd/factory
FACTORY_GO_BIN=/tmp/factory-go cargo test --locked -p factory --test replay_parity -- --nocapture
cargo test --locked -p parity
target/release/factory replay compare -a base -b cand <결과 CSV>      # Go의 출력, 종료 코드와 같음
```

- 기대: 사례마다 `같음`이나 허용 차이 번호가 나오고, 견준 표의 줄 수가 0이 아님. CI 로그에서 이 테스트가 건너뛰지 않고 돈 것을 확인함
- 안전장치: `replay_records_match_go`, `comparison_notices_every_column`, `every_cause_has_a_case`, `stale_allowed_difference_fails`, `allowed_difference_never_changes_outcome`, `allowed_difference_never_unmasks`, `replay_identity_matches_go`, `case_hash_matches_go`, `replay_leaves_the_production_state_alone`, `holdout_overlay_stays_inside`

### 단위 11

```sh
FACTORY_GO_BIN=/tmp/factory-go cargo test --locked -p factory --test scenarios --test pipeline
```

- 기대: 차례마다 두 바이너리의 표준 출력, 종료 코드, 저널, 일감 파일이 같음. 넣을 차례는 `poll` 두 번(접수 뒤 결말), 죽은 실행 이어 가기(올리기 전과 뒤), 수정 요청 재작업, 하루 상한, 디스크 부족, `scout`의 실패·기준선·주기, `-C -j 2`
- 안전장치: 재작업에서도 막는지 `protected_change_stops_like_go`와 `every_sink_masks_planted_secrets`에 사례를 더함. `resume_does_not_repeat_a_push`(올린 뒤 죽은 실행을 이어 갈 때 다시 올리지 않음)

### 단위 12

```sh
FACTORY_GO_BIN=/tmp/factory-go cargo test --locked -p factory --test scenarios
diff <(target/release/factory -c <설정> doctor) <(/tmp/factory-go -c <설정> doctor)
```

- 기대: `diff` 출력 없음. `&>`가 든 검증 명령은 허용 차이대로 알림이 빠짐
- 안전장치: `doctor_uses_shellnames`(`cli/doctor.rs`에 셸 해석이 없고 `shellnames::`를 부름), `every_go_command_exists`(Go 사용법 글의 명령을 모두 받음), 단위 2의 `hidden_text_is_removed_like_go`에 `extract`의 초안 사례

### 단위 13

```sh
cargo test --locked -p journal -p factory --test findings
target/release/factory -c <설정> findings judge -verdict rejected missing-check       # 사유가 없어 종료 코드 1
target/release/factory -c <설정> findings judge -verdict rejected -reason '의도한 동작' missing-check
target/release/factory -c <설정> findings                                               # 그 지문에 「기각」
FACTORY_GO_BIN=/tmp/factory-go cargo test --locked -p factory --test replay_parity    # 꺼진 때의 지시가 Go와 같음
```

- 견줄 옛 구현은 없음. 기본 설정의 재생 대조가 그대로 통과하는 것으로 기존 동작을 지킴
- 안전장치: `rejected_verdict_needs_a_reason`, `rejected_keys_are_off_by_default`, `verdict_reason_is_masked`, `verdicts_leave_go_tables_unchanged`
- 비율을 재는 실제 재생은 LLM을 부르므로 사람이 비용을 정한 뒤 돌림. 못 돌리면 PR의 「미확인」에 적음

### 단위 14

```sh
FACTORY_GO_BIN=/tmp/factory-go cargo test --locked -p factory --test replay_parity
mkdir ~/.cache/impl/docker.lock && trap 'rmdir ~/.cache/impl/docker.lock' EXIT && \
  FACTORY_DOCKER_IMAGE=<이미지> cargo test --locked -p factory verify_container_cannot_reach_the_network
target/release/factory -c <연습 프로젝트> journal adopt
/tmp/factory-go -C <프로젝트들의 폴더> poll          # 그 프로젝트는 건너뜀
target/release/factory -C <프로젝트들의 폴더> poll   # 그 프로젝트만 돎
target/release/factory -c <연습 프로젝트> journal release
go test ./cmd/factory -run TestExamples_PollScript -count=1
```

- 컨테이너 잠금은 한 셸 명령 안에서 잡고 `trap`으로 풂
- 기대: 재생 대조의 사례가 모두 같거나 허용 차이에 있음. 이것이 #8의 끝난 기준임
- 안전장치: 새로 더하지 않음. `verify_container_cannot_reach_the_network`를 진짜 docker로 한 번 돌린 출력을 PR에 붙임
- 사례 수, 허용 차이 수, 두 구현의 실행 파일 크기와 최대 RSS를 `docs/러스트-이전.md` 「진행」에 적고 4단계를 끝냄
