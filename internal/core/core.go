// Package core는 파이프라인이 아는 값과 바깥 도구가 맞춰야 할 역할(인터페이스)을 정한다.
// 파이프라인은 Jira·Linear·GitHub·Slack·Discord 같은 도구 이름을 모른다.
package core

import (
	"context"
	"strings"
	"time"
)

// Status는 도구마다 다른 상태 모델을 줄인 다섯 단계다. 어댑터가 자기 도구의 상태와 잇는다.
type Status string

const (
	StatusDraft      Status = "draft" // 사람이 아직 맡겨도 된다고 하지 않은 일감
	StatusReady      Status = "ready"
	StatusInProgress Status = "in_progress"
	StatusReview     Status = "review"
	StatusDone       Status = "done"
)

// Task는 일감 하나다. Body는 마크다운이다(다른 형식은 어댑터가 바꿔서 준다).
type Task struct {
	ID        string
	Title     string
	Body      string
	Status    Status
	Priority  int // PriorityRank 값. 작을수록 먼저
	Milestone string
	BlockedBy []string
	URL       string
	Author    string // 일감을 쓴 사람. 로컬 파일처럼 알 수 없으면 빈 값
	Bug       bool   // 결함을 고치는 일감. 결함을 드러내는 테스트가 고치기 전 코드에서 실패해야 올린다
}

// Tracker는 일감 창구다 (Jira, Linear, GitHub Issues, 로컬 md).
type Tracker interface {
	ListReady(ctx context.Context) ([]Task, error)
	// ListReview는 검토 요청이 올라가 사람을 기다리는 일감이다.
	ListReview(ctx context.Context) ([]Task, error)
	// Create는 draft 일감을 만든다. 끝나지 않은 일감 중 제목이 같은 것이 있으면 만들지 않고 그 ID를 돌려준다.
	Create(ctx context.Context, title, body string) (id string, created bool, err error)
	Get(ctx context.Context, id string) (Task, error)
	SetStatus(ctx context.Context, id string, s Status) error
	Comment(ctx context.Context, id, body string) error
}

// ChangeRequest는 올린 브랜치를 검토 요청으로 여는 데 필요한 값이다.
type ChangeRequest struct {
	TaskID    string
	Branch    string
	Base      string
	Title     string
	Body      string
	Milestone string
}

// Feedback은 사람이 검토 요청에 남긴 지적 하나다. Path가 있으면 그 파일의 Line 줄에 단 것이다.
type Feedback struct {
	Author string
	Body   string
	Path   string
	Line   int
}

// Publisher는 결과물 창구다 (GitHub PR, 로컬 기록).
type Publisher interface {
	Open(ctx context.Context, cr ChangeRequest) (url string, err error)
	// ChangesRequested는 그 브랜치의 검토 요청에 since 뒤로 사람이 수정을 요청했으면 지적을 돌려준다. 없으면 빈 목록이다.
	ChangesRequested(ctx context.Context, taskID, branch string, since time.Time) ([]Feedback, error)
}

// 검토 요청의 결말.
const (
	ReviewMerged = "merged" // 병합됨
	ReviewClosed = "closed" // 병합 없이 닫힘
)

// ReviewedChange는 사람이 본 검토 요청 하나다.
type ReviewedChange struct {
	Number   int
	URL      string
	State    string     // ReviewMerged, ReviewClosed. 열려 있으면 빈 값
	Feedback []Feedback // 리뷰의 글, 그 뒤에 줄 코멘트. 각각 오래된 것부터
}

// ReviewReader는 끝난 검토 요청에서도 사람의 지적을 읽을 수 있는 결과물 창구다.
type ReviewReader interface {
	// Reviewed는 그 브랜치의 가장 최근 검토 요청과 사람의 수정 요청이다. 검토 요청이 없으면 ok가 거짓이다.
	Reviewed(ctx context.Context, branch string) (change ReviewedChange, ok bool, err error)
}

// CheckReader는 검토 요청 브랜치의 CI 결과를 읽을 수 있는 결과물 창구다. 로컬 기록처럼 CI가 없는 창구는 구현하지 않는다.
type CheckReader interface {
	// FailedChecks는 그 브랜치의 열린 검토 요청 head 커밋과 그 커밋에서 실패한 check다.
	// 열린 검토 요청이 없으면 head가 빈 값이다. 끝나지 않은 check가 하나라도 있으면 실패 목록은 비어 있다.
	FailedChecks(ctx context.Context, branch string) (head string, failed []Feedback, err error)
}

// ConflictChecker는 검토 요청이 base와 충돌하는지 알 수 있는 결과물 창구다. 로컬 기록처럼 알 수 없는 창구는 구현하지 않는다.
type ConflictChecker interface {
	// Conflicted는 그 브랜치의 열린 검토 요청이 base와 충돌해 병합할 수 없는지와 그 head 커밋이다.
	// 열린 검토 요청이 없거나 아직 계산되지 않았으면 거짓이다.
	Conflicted(ctx context.Context, branch string) (conflicted bool, head string, err error)
}

// RevertWatcher는 병합된 검토 요청의 병합 커밋과 그 커밋이 base에서 되돌려졌는지 알 수 있는 결과물 창구다.
// Settler의 시그니처를 두고 따로 둔다. 로컬 기록처럼 알 수 없는 창구는 구현하지 않는다.
type RevertWatcher interface {
	// MergeCommit은 그 브랜치의 가장 최근 검토 요청이 병합됐으면 그 병합 커밋의 SHA와 병합한 때다. 아니면 빈 값이다.
	MergeCommit(ctx context.Context, branch string) (sha string, mergedAt time.Time, err error)
	// Reverted는 since 뒤로 base에 mergeSHA를 되돌린 커밋이 있는지다.
	Reverted(ctx context.Context, base, mergeSHA string, since time.Time) (bool, error)
}

// Settler는 검토 요청이 어떻게 끝났는지 알 수 있는 결과물 창구다. 로컬 기록처럼 알 수 없는 창구는 구현하지 않는다.
type Settler interface {
	// Settled는 그 브랜치의 가장 최근 검토 요청의 결말이다. 아직 열려 있거나 검토 요청이 없으면 빈 값이다.
	// head는 병합됐을 때 병합 시점 브랜치 머리의 커밋 SHA다. 모르면 빈 값이다.
	Settled(ctx context.Context, branch string) (result, head string, err error)
}

// Notifier는 알림 창구다 (Slack, Discord, 로컬 로그).
type Notifier interface {
	Notify(ctx context.Context, msg string) error
}

// Agent는 작업 폴더에서 지시를 수행하고 답을 돌려준다. 구현과 리뷰가 같은 역할을 쓴다.
type Agent interface {
	Run(ctx context.Context, dir, prompt string) (string, error)
}

// AgentFunc는 함수를 Agent로 쓰게 한다.
type AgentFunc func(ctx context.Context, dir, prompt string) (string, error)

func (f AgentFunc) Run(ctx context.Context, dir, prompt string) (string, error) {
	return f(ctx, dir, prompt)
}

// 실행 결과 종류.
const (
	OutcomePublished   = "published"
	OutcomeSkipped     = "skipped"
	OutcomeWaiting     = "waiting"
	OutcomeNoChange    = "no_change"
	OutcomeEscalated   = "escalated"
	OutcomeBlocked     = "blocked" // 에이전트가 요구사항이 모순이거나 불가능하다고 알리고 멈춤
	OutcomeFailed      = "failed"
	OutcomeInterrupted = "interrupted" // 도중에 멈춘 실행. 올린 것이 없어 처음부터 다시 한다
)

// 실행이 멈춘 원인. 코드가 갈라지는 자리마다 하나로 정해 저널(runs.cause)에 적는다.
// 올라간 실행과 이어 가기가 닫은 실행은 원인이 빈 값이다.
const (
	CauseConfig           = "config_invalid"    // 대상 레포 설정이 없거나 잘못됨
	CauseSetup            = "setup_failed"      // 처음 준비 명령 실패
	CauseBlocked          = "blocked"           // 에이전트의 멈춤 표시
	CauseNoChange         = "no_change"         // 에이전트가 파일을 바꾸지 않음
	CauseProtected        = "protected_path"    // 보호 경로를 바꿈
	CauseOutOfScope       = "out_of_scope"      // 일감이 정한 범위 밖을 바꿈
	CauseVerifyExhausted  = "verify_exhausted"  // 시도 소진. 마지막 시도가 검증에서 짐
	CauseReviewExhausted  = "review_exhausted"  // 시도 소진. 마지막 시도가 리뷰에서 짐
	CauseReproExhausted   = "repro_exhausted"   // 시도 소진. 마지막 시도가 결함 재현 확인에서 짐
	CauseRefreshExhausted = "refresh_exhausted" // 시도 소진. 마지막 시도가 의존성 선언을 바꾼 뒤 준비 명령에서 짐
	CauseTimeout          = "timeout"           // 시간 상한
	CauseAgentError       = "agent_error"       // 구현·리뷰 에이전트 명령 실패
	CauseReviewUnreadable = "review_unreadable" // 리뷰 판정을 읽지 못함
	CauseUsageLimit       = "usage_limit"       // 에이전트 사용량 한도
	CauseError            = "error"             // 그 밖의 오류 (git, 작업 폴더, push, 상태 바꾸기)
	CauseSecretLeak       = "secret_leak"       // 바뀐 내용에 팩토리가 아는 비밀값이 들어 있음
	CauseBudget           = "budget"            // 에이전트의 자기 상한이나 실행당 비용 상한
	CauseBaseBroken       = "base_broken"       // 에이전트를 부르기 전 base에서 검증이 이미 실패함
	CauseTooLarge         = "too_large"         // 바꾼 파일 수가 대상 레포가 정한 상한을 넘음
	CauseTestsMissing     = "tests_missing"     // 시도 소진. 마지막 시도가 테스트가 따라야 하는 경로를 바꾸고 테스트를 바꾸지 않음
	CauseTestsWeakened    = "tests_weakened"    // 시도 소진. 마지막 시도가 테스트 파일을 지웠거나 건너뛰기 표시를 더함
	CauseQuestion         = "question"          // 에이전트가 답이 필요한 질문을 남김 (agent.ask_questions)
)

// RunRecord는 실행 한 번의 결과다. 기억(Memory)에 원본으로 쌓인다.
type RunRecord struct {
	TaskID   string
	Title    string
	Outcome  string
	Attempts int
	Notes    []string
	URL      string
	At       time.Time
}

// Memory는 기억이다: 일감에 맞는 문맥을 주고, 실행 결과를 받아 쌓는다.
type Memory interface {
	// Context는 일감에 맞는 문맥이다. used는 문맥에 넣은 것의 이름, dropped는 맞는 것인데 크기 상한 때문에 넣지 못한 것의 이름이다.
	Context(ctx context.Context, t Task) (memo string, used, dropped []string, err error)
	Record(ctx context.Context, r RunRecord) error
}

// PriorityRank는 도구마다 다른 우선순위 이름을 순서로 바꾼다. 없거나 모르는 이름은 보통(3)이다.
func PriorityRank(name string) int {
	switch strings.ToLower(strings.TrimSpace(name)) {
	case "highest", "urgent", "blocker":
		return 1
	case "high", "critical":
		return 2
	case "low", "minor":
		return 4
	case "lowest", "trivial":
		return 5
	default:
		return 3
	}
}
