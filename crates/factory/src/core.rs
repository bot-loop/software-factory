//! 파이프라인이 아는 값. Go `internal/core`의 자료형이다. 바깥 도구가 맞출 역할은 `roles`에 둔다.

use gocompat::gofmt::to_lower;

/// 글자가 정해진 enum을 만든다. `as_str`과 `ALL`이 같은 목록에서 나와 하나만 빠지지 않는다.
macro_rules! named {
    ($(#[$doc:meta])* $name:ident { $($(#[$item_doc:meta])* $item:ident = $text:literal,)+ }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name { $($(#[$item_doc])* $item,)+ }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$item,)+];

            pub fn as_str(self) -> &'static str {
                match self { $($name::$item => $text,)+ }
            }
        }
    };
}

named! {
    /// 도구마다 다른 상태 모델을 줄인 다섯 단계다. 어댑터가 자기 도구의 상태와 잇는다.
    Status {
        /// 사람이 아직 맡겨도 된다고 하지 않은 일감
        Draft = "draft",
        Ready = "ready",
        InProgress = "in_progress",
        Review = "review",
        Done = "done",
    }
}

named! {
    /// 실행 결과 종류. `as_str`이 저널과 CLI에 적는 글자다.
    Outcome {
        Published = "published",
        Skipped = "skipped",
        Waiting = "waiting",
        NoChange = "no_change",
        Escalated = "escalated",
        /// 에이전트가 요구사항이 모순이거나 불가능하다고 알리고 멈춤
        Blocked = "blocked",
        Failed = "failed",
        /// 도중에 멈춘 실행. 올린 것이 없어 처음부터 다시 한다
        Interrupted = "interrupted",
    }
}

named! {
    /// 실행이 멈춘 원인. 코드가 갈라지는 자리마다 하나로 정해 저널(runs.cause)에 적는다.
    /// 올라간 실행과 이어 가기가 닫은 실행에는 원인이 없다.
    Cause {
        /// 대상 레포 설정이 없거나 잘못됨
        Config = "config_invalid",
        /// 처음 준비 명령 실패
        Setup = "setup_failed",
        /// 에이전트의 멈춤 표시
        Blocked = "blocked",
        /// 에이전트가 파일을 바꾸지 않음
        NoChange = "no_change",
        /// 보호 경로를 바꿈
        Protected = "protected_path",
        /// 일감이 정한 범위 밖을 바꿈
        OutOfScope = "out_of_scope",
        /// 시도 소진. 마지막 시도가 검증에서 짐
        VerifyExhausted = "verify_exhausted",
        /// 시도 소진. 마지막 시도가 리뷰에서 짐
        ReviewExhausted = "review_exhausted",
        /// 시도 소진. 마지막 시도가 결함 재현 확인에서 짐
        ReproExhausted = "repro_exhausted",
        /// 시도 소진. 마지막 시도가 의존성 선언을 바꾼 뒤 준비 명령에서 짐
        RefreshExhausted = "refresh_exhausted",
        /// 시간 상한
        Timeout = "timeout",
        /// 구현·리뷰 에이전트 명령 실패
        AgentError = "agent_error",
        /// 리뷰 판정을 읽지 못함
        ReviewUnreadable = "review_unreadable",
        /// 에이전트 사용량 한도
        UsageLimit = "usage_limit",
        /// 그 밖의 오류 (git, 작업 폴더, push, 상태 바꾸기)
        Error = "error",
        /// 바뀐 내용에 팩토리가 아는 비밀값이 들어 있음
        SecretLeak = "secret_leak",
        /// 에이전트의 자기 상한이나 실행당 비용 상한
        Budget = "budget",
        /// 에이전트를 부르기 전 base에서 검증이 이미 실패함
        BaseBroken = "base_broken",
        /// 바꾼 파일 수가 대상 레포가 정한 상한을 넘음
        TooLarge = "too_large",
        /// 시도 소진. 마지막 시도가 테스트가 따라야 하는 경로를 바꾸고 테스트를 바꾸지 않음
        TestsMissing = "tests_missing",
        /// 시도 소진. 마지막 시도가 테스트 파일을 지웠거나 건너뛰기 표시를 더함
        TestsWeakened = "tests_weakened",
        /// 에이전트가 답이 필요한 질문을 남김 (agent.ask_questions)
        Question = "question",
    }
}

/// 일감 하나다. `body`는 마크다운이다(다른 형식은 어댑터가 바꿔서 준다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub body: String,
    pub status: Status,
    /// `priority_rank` 값. 작을수록 먼저
    pub priority: i32,
    pub milestone: String,
    pub blocked_by: Vec<String>,
    pub url: String,
    /// 일감을 쓴 사람. 로컬 파일처럼 알 수 없으면 빈 값
    pub author: String,
    /// 결함을 고치는 일감. 결함을 드러내는 테스트가 고치기 전 코드에서 실패해야 올린다
    pub bug: bool,
}

/// 사람이 검토 요청에 남긴 지적 하나다. `path`가 있으면 그 파일의 `line` 줄에 단 것이다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Feedback {
    pub author: String,
    pub body: String,
    pub path: String,
    pub line: i64,
}

/// 도구마다 다른 우선순위 이름을 순서로 바꾼다. 없거나 모르는 이름은 보통(3)이다.
pub fn priority_rank(name: &str) -> i32 {
    match to_lower(name.trim()).as_str() {
        "highest" | "urgent" | "blocker" => 1,
        "high" | "critical" => 2,
        "low" | "minor" => 4,
        "lowest" | "trivial" => 5,
        _ => 3,
    }
}
