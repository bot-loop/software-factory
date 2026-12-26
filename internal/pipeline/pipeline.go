// Package pipeline은 일감 하나를 접수부터 검토 요청까지 처리하는 흐름이다.
// 바깥 도구는 core의 역할로만 부른다.
package pipeline

import (
	"cmp"
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"sort"
	"strings"
	"time"
	"unicode/utf8"

	"software-factory/internal/agent"
	"software-factory/internal/core"
	"software-factory/internal/journal"
	"software-factory/internal/runner"
	"software-factory/internal/workspace"
)

// Reporter는 같은 일감에 같은 사유를 두 번 알리지 않게 한다 (폴링할 때마다 코멘트가 쌓이지 않도록).
type Reporter interface {
	FirstTime(taskID, reason string) (bool, error)
}

// Deps는 흐름이 쓰는 바깥 역할과 설정이다.
type Deps struct {
	Tracker   core.Tracker
	Publisher core.Publisher
	Notifier  core.Notifier
	Agent     core.Agent
	Reviewer  core.Agent // nil이면 리뷰 단계를 건너뛴다
	// SecondReviewer가 있으면 Reviewer가 승인한 시도를 완료 조건 밖의 결함만 보는 지시로 한 번 더 리뷰한다
	SecondReviewer core.Agent
	// 이 시각 전에는 두 번째 리뷰의 보안 지적을 기록만 하고 막지 않는다. 처음 켠 저장소에서 지적이 맞는지 사람이 먼저 보는 기간이다
	SecondObserveUntil time.Time
	// SpecChecker가 있으면 구현 전에 별도 세션이 일감과 코드를 대조해 빈칸을 질문으로 남긴다. nil이면 검사하지 않는다
	SpecChecker core.Agent
	// TimeoutVerify는 시간 상한을 넘긴 실행을 닫기 전에 도는 검증의 상한이다. 0이면 defaultTimeoutVerify
	TimeoutVerify time.Duration
	// ShadowMerge가 참이면 처음 올릴 때 「자동 병합했다면」 판정을 저널에 적는다. 병합은 하지 않는다
	ShadowMerge bool
	// Keyer가 있으면 리뷰가 반려한 지적마다 근본 원인 지문을 따로 짓게 한다. 리뷰 지시에는 지문을 적게 하지 않는다(findingkeys.go)
	Keyer core.Agent
	// AskQuestions가 참이면 구현 에이전트가 완료 조건만으로 정할 수 없는 선택을 질문으로 남기고 멈출 수 있다. 재작업에는 쓰지 않는다
	AskQuestions bool
	// ControlArm이 참이면 구현 지시를 ControlPrompt로 만들고 문맥을 읽지 않는다. replay run -control만 켠다. 재작업에는 쓰지 않는다
	ControlArm bool
	// ReviewCriteria가 참이면 리뷰어에게 완료 조건 항목마다 충족 여부를 받는다
	ReviewCriteria bool
	Memory         core.Memory // nil이면 문맥 없이 돈다
	Reported       Reporter
	Journal        *journal.Journal
	Runner         runner.Runner // 준비·검증 명령을 실행할 곳

	RepoURL        string
	Base           string
	WorkRoot       string
	MaxAttempts    int
	MaxInReview    int           // 검토를 기다리는 일감이 이만큼이면 새 일감을 시작하지 않는다. 0이면 없음
	MaxRunsPerDay  int           // 오늘(Now의 시간대로 0시부터) 시작한 실행이 이만큼이면 poll이 새 일감과 재작업을 시작하지 않는다. 0이면 없음
	MaxDuration    time.Duration // 구현 한 번의 시간 상한. 0이면 없음
	MaxCostMicros  int64         // 실행 하나의 에이전트 비용 상한(미국 달러 × 1,000,000). 닿으면 다음 시도를 하지 않는다. 0이면 없음
	MaxCIReworks   int           // 일감 하나에서 실패한 check로 여는 재작업의 상한. 0이면 check를 보지 않는다
	ReviewReminder time.Duration // 올린 뒤 이만큼 지나도 review인 일감을 알린다. 그 뒤로도 이만큼마다 다시 알린다. 0이면 알리지 않는다
	AllowedAuthors []string      // 비어 있지 않으면 여기 있는 사람이 쓴 일감만 받는다
	Now            func() time.Time
	Logf           func(format string, args ...any)

	// Secrets는 팩토리가 아는 비밀값이다(환경변수 이름 → 값). 바뀐 내용에 들어 있으면 멈추고 사람에게 가는 글에서는 가린다
	Secrets map[string]string

	// PromptMaxBytes가 0보다 크면 에이전트 단계마다 지시 글을 PromptDir에 이 바이트까지 남긴다
	PromptDir      string
	PromptMaxBytes int

	// NotifyConflicts가 참이면 poll이 검토 요청의 base 충돌을 head 커밋마다 한 번 알린다
	NotifyConflicts bool
	// ScoutMerged가 있으면 scout가 점검 실패 일감 본문에 이 기간 안에 병합을 확인한 팩토리 검토 요청을 늘어놓는다
	ScoutMerged time.Duration
	// CheckBaseline이 있으면 scout가 점검마다 지난 결과를 남기고, 같은 실패는 일감 창구를 부르지 않는다. nil이면 없음
	CheckBaseline *CheckBaseline
	// RevertWatch가 있으면 병합을 확인한 뒤 이만큼 동안 poll이 병합 커밋이 base에서 되돌려졌는지 본다
	RevertWatch time.Duration
	// MinFreeBytes가 0보다 크고 FreeBytes가 이보다 작으면 poll이 새 일감과 재작업을 시작하지 않는다
	MinFreeBytes uint64
	FreeBytes    func() (uint64, error) // 상태 폴더가 있는 파일 시스템에서 쓸 수 있는 바이트

	// FactoryVersion은 이 바이너리의 버전이다. 실행마다 runs.factory_version에 적는다
	FactoryVersion string
	// AgentVersion이 있으면 실행마다 dir에서 에이전트 명령의 버전을 재 runs.agent_version에 적는다
	AgentVersion func(ctx context.Context, dir string) (string, error)
}

// Result는 실행 한 번의 결과다.
type Result struct {
	Outcome  string
	Attempts int
	URL      string
	Detail   string
}

const outputTail = 4000

// tail은 s의 끝 n바이트를 앞에 …를 붙여 낸다. 한글처럼 여러 바이트인 글자 중간에서 자르지 않도록
// 자르는 자리를 다음 글자의 시작까지 민다. 그래서 n보다 짧을 수 있다.
func tail(s string, n int) string {
	if len(s) <= n {
		return s
	}
	cut := len(s) - n
	for cut < len(s) && !utf8.RuneStart(s[cut]) {
		cut++
	}
	return "…" + s[cut:]
}

// tail은 비밀값을 가린 뒤 끝 n바이트를 낸다. 먼저 자르면 자르는 자리에 걸린 비밀값의 남은 조각을 찾을 수 없다.
func (d Deps) tail(s string, n int) string { return tail(d.redact(s), n) }

const (
	headSkipped  = "작업하지 않음"
	headWaiting  = "대기"
	headEscalate = "사람 확인 필요"
	headBlocked  = "요구사항 확인 필요"
	headQuestion = "질문"
	headFailed   = "실패"
)

// Run은 준비된 일감 하나를 처리한다.
func Run(ctx context.Context, d Deps, taskID string) (Result, error) {
	task, err := d.Tracker.Get(ctx, taskID)
	if err != nil {
		return Result{}, err
	}
	if task.Status != core.StatusReady {
		return Result{}, fmt.Errorf("일감 %s의 상태가 %s입니다 (ready만 시작)", task.ID, task.Status)
	}
	task = visible(task)

	if len(d.AllowedAuthors) > 0 && !slices.Contains(d.AllowedAuthors, task.Author) {
		detail := fmt.Sprintf("작성자 %q가 허용 목록에 없습니다.", task.Author)
		return d.stop(ctx, task, 0, 0, core.OutcomeSkipped, "", headSkipped, detail), nil
	}
	// 명세 검사를 켜면 여기서 거르지 않고 실행을 연 뒤 implement가 같은 문제를 질문으로 남긴다.
	if d.SpecChecker == nil {
		if problem := SpecProblem(task.Body, d.requiredSections(ctx, task)); problem != "" {
			return d.stop(ctx, task, 0, 0, core.OutcomeSkipped, "", headSkipped, problem), nil
		}
	}
	waiting, err := d.unfinishedBlockers(ctx, task)
	if err != nil {
		return Result{}, err
	}
	if len(waiting) > 0 {
		detail := "선행 일감이 끝나지 않았습니다: " + strings.Join(waiting, ", ")
		return d.stop(ctx, task, 0, 0, core.OutcomeWaiting, "", headWaiting, detail), nil
	}

	return d.start(ctx, task, "", true, "")
}

// requiredSections는 대상 레포 base의 .factory.yaml이 정한 필수 절이다.
// 읽지 못하면 로그만 남기고 검사하지 않는다. 설정이 없거나 틀린 것은 작업 폴더를 만들 때 전처럼 사람에게 넘긴다.
func (d Deps) requiredSections(ctx context.Context, task core.Task) []string {
	required, err := workspace.RequiredSections(ctx, d.RepoURL, d.Base, d.WorkRoot)
	if err != nil {
		d.Logf("%s 필수 절 검사를 건너뜀 (base의 %s를 읽지 못함): %v", task.ID, workspace.ConfigPath, err)
		return nil
	}
	return required
}

// visible은 일감에서 사람 눈에 안 보이는 글을 지운다. 관문과 지시가 사람이 본 것과 같은 글을 보게 한다.
// 제목은 Markdown으로 그리지 않아 링크 정의 꼴의 글도 화면에 나오므로 남긴다.
// 화면에 보이는 범위 절을 지키지 못한 일감은 AllowedPathProblem이 멈추게 표시를 남긴다(keepScope).
func visible(task core.Task) core.Task {
	task.Title, task.Body = StripHidden(task.Title), keepScope(task.Body, Sanitize(task.Body))
	return task
}

func (d Deps) unfinishedBlockers(ctx context.Context, task core.Task) ([]string, error) {
	var waiting []string
	for _, id := range task.BlockedBy {
		blocker, err := d.Tracker.Get(ctx, id)
		if err != nil {
			return nil, fmt.Errorf("선행 일감 %s 조회: %w", id, err)
		}
		if blocker.Status != core.StatusDone {
			waiting = append(waiting, id)
		}
	}
	return waiting, nil
}

// start는 일감의 실행을 열고 끝까지 간다. human이 있으면 이미 올린 브랜치에서 이어 가는 재작업이다.
// accept면 일감을 in_progress로 바꾼다. 저널을 먼저 열어서, 그 사이에 죽어도 일감이 기록 없이 in_progress에 남지 않는다.
// ctx가 끊기면(사람이 멈춤) 실행을 닫지 않고 둔다. 다음에 Resume이 이어 간다.
func (d Deps) start(ctx context.Context, task core.Task, human string, accept bool, ciSHA string) (Result, error) {
	run, err := d.Journal.Start(task.ID, task.Title, task.Bug, d.Now())
	if err != nil {
		return Result{}, fmt.Errorf("저널: %w", err)
	}
	if ciSHA != "" {
		if err := d.Journal.CIRework(run, ciSHA); err != nil {
			d.Logf("%s 저널에 CI 재작업을 적지 못함: %v", task.ID, err)
		}
	}
	if accept {
		if err := d.Tracker.SetStatus(ctx, task.ID, core.StatusInProgress); err != nil {
			if ferr := d.finishRun(run, core.OutcomeFailed, core.CauseError, 0, "", err.Error()); ferr != nil {
				d.Logf("%s 저널 닫기 실패: %v", task.ID, ferr)
			}
			return Result{}, err
		}
	}
	d.step(run, 0, journal.StepAccept, d.Now(), true, "")

	workCtx, cancel := ctx, context.CancelFunc(func() {})
	if d.MaxDuration > 0 {
		workCtx, cancel = context.WithTimeout(ctx, d.MaxDuration)
	}
	defer cancel()
	w, err := d.implement(workCtx, task, run, human)
	if human != "" {
		w.notes = append([]string{d.runNote(noteHuman, human)}, w.notes...)
	}
	switch {
	case ctx.Err() != nil:
		// 멈춘 뒤에 나온 결과는 멈춤 때문일 수 있다(설정 읽기가 끊긴 것 등). 닫지 않고 다음 실행이 이어 가게 둔다.
		return Result{Attempts: w.attempts}, fmt.Errorf("멈춤 (다음 실행에서 이어 감): %w", cmp.Or(err, ctx.Err()))
	case err == nil && w.outcome == "":
		return d.publish(ctx, task, run, w, human != "")
	case err == nil:
		return d.stop(ctx, task, run, w.attempts, w.outcome, w.cause, w.headline, w.detail, w.notes...), nil
	case errors.Is(err, agent.ErrUsageLimit):
		return d.usageLimited(ctx, task, run, human == "", err), err
	case errors.Is(err, agent.ErrBudget):
		subtype := agent.SubtypeMaxBudget
		var be *agent.BudgetError
		if errors.As(err, &be) {
			subtype = be.Subtype
		}
		detail := fmt.Sprintf("에이전트가 자기 상한(%s)에 닿아 멈췄습니다.", subtype)
		return d.stop(ctx, task, run, w.attempts, core.OutcomeEscalated, core.CauseBudget, headEscalate, detail, w.notes...), nil
	case errors.Is(workCtx.Err(), context.DeadlineExceeded):
		checked := d.verifyTimedOut(ctx, task, run, w)
		if ctx.Err() != nil {
			return Result{Attempts: w.attempts}, fmt.Errorf("멈춤 (다음 실행에서 이어 감): %w", ctx.Err())
		}
		detail := fmt.Sprintf("시간 상한 %s을 넘겨 멈췄습니다.\n%s", d.MaxDuration, checked)
		return d.stop(ctx, task, run, w.attempts, core.OutcomeEscalated, core.CauseTimeout, headEscalate, detail, w.notes...), nil
	default:
		cause := w.cause
		if cause == "" {
			cause = core.CauseError
		}
		return d.stop(ctx, task, run, w.attempts, core.OutcomeFailed, cause, headFailed, err.Error(), w.notes...), err
	}
}

// usageLimited는 에이전트가 사용량 한도로 끝난 실행을 닫는다. 일감의 문제가 아니라서 시도 수를 세지 않고 interrupted로 닫는다.
// requeue면(새 일감과 처음부터 다시 하는 실행) 일감을 ready로 되돌려 사람이 손대지 않아도 다음 poll이 다시 시작하게 한다.
// 재작업은 review 그대로 둔다. interrupted 실행은 수정 요청을 처리한 것으로 세지 않으므로 다음 poll이 같은 요청을 다시 반영한다.
// 알림은 하루 한 번이다. 한도는 프로젝트 전체의 일이라 일감마다 알리지 않는다.
func (d Deps) usageLimited(ctx context.Context, task core.Task, run int64, requeue bool, err error) Result {
	if ferr := d.finishRun(run, core.OutcomeInterrupted, core.CauseUsageLimit, 0, "", err.Error()); ferr != nil {
		d.Logf("%s 저널 닫기 실패: %v", task.ID, ferr)
	}
	if requeue {
		if serr := d.Tracker.SetStatus(ctx, task.ID, core.StatusReady); serr != nil {
			d.Logf("%s 상태를 ready로 되돌리지 못함: %v", task.ID, serr)
		}
	}
	line := err.Error()
	var le *agent.LimitError
	if errors.As(err, &le) {
		line = le.Line
	}
	d.Logf("사용량 한도로 멈춤: %s", line)
	first, rerr := d.Reported.FirstTime(usageLimitKey, d.Now().Format(time.DateOnly))
	if rerr != nil {
		d.Logf("알림 기록 실패: %v", rerr)
	}
	if first {
		d.notify(ctx, fmt.Sprintf("[사용량 한도] %s %s에서 멈췄습니다. 남은 일감은 다음 poll에 시작합니다.\n%s", task.ID, task.Title, line))
	}
	return Result{Outcome: core.OutcomeInterrupted, Detail: d.redact(err.Error())}
}

// usageLimitKey는 사용량 한도 알림을 하루 한 번만 보내려고 Reported에 쓰는 열쇠다. 일감 ID 자리에 둔다.
const usageLimitKey = "사용량 한도"

// work는 구현 단계의 결과다. outcome이 비어 있으면 올릴 변경이 Clean에 스테이징돼 있다.
type work struct {
	attempts int
	outcome  string
	cause    string // 멈춘 원인 (core.Cause…). 오류로 끝날 때도 원인을 아는 자리면 채운다
	headline string
	detail   string
	ws       *workspace.Workspace // 올릴 때와, 오류로 끝났으면 준비를 마친 작업 폴더
	// refreshed는 준비 명령이 다시 써서 올릴 내용에 들어간 파일이다. 오류로 끝난 실행의 범위 검사에서 뺀다
	refreshed []string
	shadow    ShadowInput // 올릴 변경에서 기계로 센 값
	body      string      // 검토 요청 본문
	notes     []string    // 실행 기록에 남길 메모 (runNote)
}

func halted(attempts int, outcome, cause, headline, detail string) work {
	return work{attempts: attempts, outcome: outcome, cause: cause, headline: headline, detail: detail}
}

func (d Deps) implement(ctx context.Context, task core.Task, run int64, human string) (w work, err error) {
	var reviews []string              // 리뷰가 고칠 점을 낸 시도마다 하나. 어느 결과로 끝나든 실행 기록에 남긴다
	var prepared *workspace.Workspace // 준비 명령까지 마친 작업 폴더
	var refreshed []string            // 준비 명령이 다시 써서 올릴 내용에 들어간 파일. 범위 검사에서 뺀다
	mismatch := ""                    // 구현 에이전트의 마지막 답에 있던 문서 불일치 줄
	defer func() {
		w.notes = reviews
		if mismatch != "" {
			w.notes = append(w.notes, d.runNote(noteMismatch, mismatch))
		}
		if err != nil {
			w.ws, w.refreshed = prepared, refreshed // 시간 초과 뒤 검증이 읽는다
		}
	}()
	ws, err := workspace.Prepare(ctx, d.Runner, d.RepoURL, d.Base, d.WorkRoot, task.ID, human != "")
	if errors.Is(err, workspace.ErrConfig) {
		return halted(0, core.OutcomeEscalated, core.CauseConfig, headEscalate, err.Error()), nil
	}
	if err != nil {
		return work{}, err
	}
	if err := d.Journal.BaseSHA(run, ws.BaseSHA); err != nil {
		d.Logf("저널에 base 커밋을 적지 못함: %v", err)
	}
	agentVersion := ""
	if d.AgentVersion != nil {
		if agentVersion, err = d.AgentVersion(ctx, ws.Scratch); err != nil {
			d.Logf("에이전트 버전을 읽지 못함: %v", err)
		}
	}
	if err := d.Journal.Versions(run, d.FactoryVersion, agentVersion); err != nil {
		d.Logf("저널에 버전을 적지 못함: %v", err)
	}
	// 빈 명세에 준비와 기준선 검증 시간을 쓰지 않게 준비 전에 본다. 재작업은 사람이 이미 지적을 남긴 실행이라 묻지 않는다.
	if d.SpecChecker != nil && human == "" {
		if halt, err := d.specCheck(ctx, task, run, ws); err != nil || halt.outcome != "" {
			return halt, err
		}
	}
	// 새 일감은 위의 관문들이 먼저 거른다. 재작업과 처음부터 다시 하는 실행은 그 관문을 지나지 않아 여기서 멈춘다.
	if problem := AllowedPathProblem(task.Body); problem != "" {
		return halted(0, core.OutcomeBlocked, core.CauseBlocked, headBlocked, problem), nil
	}
	started := d.Now()
	ok, failed, output, err := ws.RunSetup(ctx)
	if err != nil {
		return work{}, err
	}
	if len(ws.Setup) > 0 {
		d.step(run, 0, journal.StepSetup, started, ok, failed)
	}
	if !ok {
		detail := fmt.Sprintf("준비 명령 `%s`이 실패했습니다.\n```\n%s\n```", failed, d.tail(output, outputTail))
		return halted(0, core.OutcomeEscalated, core.CauseSetup, headEscalate, detail), nil
	}
	prepared = ws
	// 점검 일감은 base 실패가 전제이고, 재작업은 처음 실행에서 이미 기준선을 지났다.
	if ws.Baseline && human == "" && !strings.HasPrefix(task.Title, checkTitlePrefix) {
		started := d.Now()
		ok, failed, output, err := ws.RunVerifyOnBase(ctx, nil)
		if err != nil {
			return work{}, err
		}
		d.step(run, 0, journal.StepBaseline, started, ok, failed)
		if !ok && ws.Rerun {
			// 검증 단계와 같게 한 번 더 돌려 플래키한 실패로는 멈추지 않는다.
			started = d.Now()
			if ok, failed, output, err = ws.RunVerifyOnBase(ctx, nil); err != nil {
				return work{}, err
			}
			d.step(run, 0, journal.StepVerifyRerun, started, ok, failed)
		}
		if !ok {
			detail := fmt.Sprintf("base에서 검증 명령 `%s`이 이미 실패해 에이전트를 부르지 않았습니다.\n```\n%s\n```", failed, d.tail(output, outputTail))
			return halted(0, core.OutcomeEscalated, core.CauseBaseBroken, headEscalate, detail), nil
		}
	}
	memo := ""
	var used, dropped []string // 지시에 넣은 문맥 페이지와 상한 때문에 뺀 페이지. 저널과 검토 요청 본문에 적는다
	control := d.ControlArm && human == ""
	if d.Memory != nil && !control {
		if memo, used, dropped, err = d.Memory.Context(ctx, task); err != nil {
			return work{}, fmt.Errorf("문맥 읽기: %w", err)
		}
		if len(dropped) > 0 {
			d.Logf("%s 문맥 상한(memory.max_bytes)을 넘어 지시에 넣지 못한 페이지: %s", task.ID, strings.Join(dropped, ", "))
		}
		if err := d.Journal.ContextPages(run, used, dropped); err != nil {
			d.Logf("%s 저널에 문맥 페이지를 적지 못함: %v", task.ID, err)
		}
	}

	feedback, reason := "", "" // feedback은 다음 지시에 넣을 글, reason은 사람에게 보일 글
	exhausted := ""            // 시도를 다 쓰면 적을 원인. 마지막으로 진 단계다
	undeleted := ""            // 지난 시도의 삭제 표시 가운데 지우지 않은 줄과 사유. 다음 지시의 feedback에 붙인다
	allowed := AllowedPaths(task.Body)
	// 테스트 삭제와 건너뛰기 추가의 허용은 사람이 쓴 일감 본문에서만 받는다.
	keepTests := !AllowsTestDeletion(task.Body)
	for attempt := 1; attempt <= d.MaxAttempts; attempt++ {
		if d.MaxCostMicros > 0 {
			spent, err := d.Journal.RunCost(run)
			if err != nil {
				return work{attempts: attempt - 1}, fmt.Errorf("저널: %w", err)
			}
			if spent >= d.MaxCostMicros {
				detail := fmt.Sprintf("이번 실행의 에이전트 비용 $%.2f이 상한 $%.2f에 닿아 다음 시도를 하지 않았습니다.",
					float64(spent)/1e6, float64(d.MaxCostMicros)/1e6)
				return halted(attempt-1, core.OutcomeEscalated, core.CauseBudget, headEscalate, detail), nil
			}
		}
		d.Logf("%s 구현 %d/%d", task.ID, attempt, d.MaxAttempts)
		started := d.Now()
		ask := d.AskQuestions && human == "" // 재작업은 사람이 이미 지적을 남긴 실행이라 묻지 않는다
		next := strings.TrimSpace(feedback + "\n\n" + undeleted)
		prompt := ImplementPrompt(task, memo, human, next, ws.Protected, ask)
		if control {
			prompt = ControlPrompt(task, next)
		}
		raw, err := d.Agent.Run(ctx, ws.Tree, prompt)
		answer := agent.Parse(raw)
		// 오류로 끝난 답도 마지막 답이다. 실패를 알리기 전에 적은 불일치 줄을 남긴다.
		mismatch = d.docMismatch(answer.Text)
		if err != nil {
			detail := strings.TrimSpace(err.Error() + "\n" + mismatch)
			d.agentStep(run, attempt, journal.StepAgent, started, false, detail, prompt, answer)
			return work{attempts: attempt, cause: core.CauseAgentError}, fmt.Errorf("구현 에이전트: %w", err)
		}
		d.agentStep(run, attempt, journal.StepAgent, started, true, mismatch, prompt, answer)
		if reason, blocked := BlockedReason(answer.Text); blocked {
			return halted(attempt, core.OutcomeBlocked, core.CauseBlocked, headBlocked, "에이전트가 요구사항을 충족할 수 없다고 알렸습니다: "+reason), nil
		}
		if questions := Questions(answer.Text); ask && len(questions) > 0 {
			detail := "에이전트가 " + questionGuide + strings.Join(questions, "\n- ")
			return halted(attempt, core.OutcomeBlocked, core.CauseQuestion, headQuestion, detail), nil
		}
		// 삭제 표시는 멈춤과 질문 뒤에 본다. 멈추는 답은 파일을 바꾸지 않는다.
		// 지운 파일은 Collect의 diff에 삭제로 나와 아래 보호 경로·범위·비밀값 검사를 그대로 거친다.
		undeleted = d.deleteMarked(task.ID, ws, answer.Text)
		diff, files, changed, err := ws.Collect(ctx)
		if err != nil {
			return work{attempts: attempt}, err
		}
		if !changed {
			return halted(attempt, core.OutcomeNoChange, core.CauseNoChange, "변경 없음", "에이전트가 파일을 바꾸지 않았습니다. 일감 설명을 보완해 주세요."), nil
		}
		if hit := ws.ProtectedChanges(files); len(hit) > 0 {
			detail := "에이전트가 보호 경로를 바꿔서 멈췄습니다. 이 경로는 사람이 직접 고칩니다: " + strings.Join(hit, ", ")
			return halted(attempt, core.OutcomeEscalated, core.CauseProtected, headEscalate, detail), nil
		}
		if len(allowed) > 0 {
			outside := slices.DeleteFunc(workspace.OutsidePaths(allowed, files), func(f string) bool { return slices.Contains(refreshed, f) })
			if len(outside) > 0 {
				detail := "에이전트가 일감이 정한 범위 밖을 바꿔서 멈췄습니다: " + strings.Join(outside, ", ")
				return halted(attempt, core.OutcomeEscalated, core.CauseOutOfScope, headEscalate, detail), nil
			}
		}
		if ws.MaxFiles > 0 {
			counted, err := ws.Counted(ctx)
			if err != nil {
				return work{attempts: attempt}, err
			}
			// 준비 명령이 다시 쓴 잠금 파일은 에이전트가 바꾼 것이 아니라서 세지 않는다.
			n := len(slices.DeleteFunc(counted, func(f string) bool { return slices.Contains(refreshed, f) }))
			if n > ws.MaxFiles {
				detail := fmt.Sprintf("에이전트가 파일 %d개를 바꿔 상한 %d개(max_changed_files)를 넘었습니다. 일감을 더 작게 나눠 주세요.", n, ws.MaxFiles)
				return halted(attempt, core.OutcomeEscalated, core.CauseTooLarge, headEscalate, detail), nil
			}
		}
		if halt, leaked, err := d.secretLeak(ctx, attempt, ws); err != nil {
			return work{attempts: attempt}, err
		} else if leaked {
			return halt, nil
		}
		if keepTests {
			// 검증 전에 diff 글자만 보고 판정한다. 테스트를 지우거나 건너뛰면 검증 통과가 뜻을 잃는다.
			if why, todo, hit := CountTestChanges(diff).Removed(); hit {
				exhausted = core.CauseTestsWeakened
				reason, feedback = why, todo
				continue
			}
		}
		if len(ws.RequireTests) > 0 {
			// 검증 전에 본다. 테스트를 더해야 하는 시도에 검증 시간을 쓰지 않는다.
			started = d.Now()
			kept, err := ws.Kept(ctx)
			if err != nil {
				return work{attempts: attempt}, err
			}
			untested := untestedCode(ws.RequireTests, files, kept, refreshed)
			d.step(run, attempt, journal.StepRequireTests, started, len(untested) == 0, strings.Join(untested, ", "))
			if len(untested) > 0 {
				exhausted = core.CauseTestsMissing
				reason = "테스트가 따라야 하는 경로(require_tests_for)의 파일을 바꿨지만 바뀐 테스트 파일이 없습니다: " + strings.Join(untested, ", ")
				feedback = feedbackTestsMissing(untested)
				continue
			}
		}

		// 의존성 선언을 바꿨으면 검증 전에 그 선언으로 의존성을 다시 받는다. 검증은 네트워크가 닫혀 있다.
		started = d.Now()
		if r, err := ws.RefreshSetup(ctx, files); err != nil {
			return work{attempts: attempt}, err
		} else if r.Ran {
			d.step(run, attempt, journal.StepSetup, started, r.OK, r.Failed)
			if !r.OK {
				out := d.tail(r.Output, outputTail)
				exhausted = core.CauseRefreshExhausted
				reason = fmt.Sprintf("의존성 선언을 바꾼 뒤 준비 명령 `%s`이 실패했습니다.\n```\n%s\n```", r.Failed, out)
				feedback = feedbackSetup(r.Failed, out)
				continue
			}
			for _, f := range r.Files {
				if !slices.Contains(files, f) && !slices.Contains(refreshed, f) {
					refreshed = append(refreshed, f)
				}
			}
			diff, files = r.Diff, r.Files // 준비 명령이 다시 쓴 잠금 파일이 들어갔을 수 있다
			if halt, leaked, err := d.secretLeak(ctx, attempt, ws); err != nil {
				return work{attempts: attempt}, err
			} else if leaked {
				return halt, nil
			}
		}

		started = d.Now()
		ok, failed, output, err := ws.RunVerify(ctx)
		if err != nil {
			return work{attempts: attempt}, err
		}
		d.step(run, attempt, journal.StepVerify, started, ok, failed)
		flaky := "" // 첫 실행에서 실패했다가 다시 돌려 통과한 검증 명령
		if !ok && ws.Rerun {
			first := failed
			started = d.Now()
			if ok, failed, output, err = ws.RunVerify(ctx); err != nil {
				return work{attempts: attempt}, err
			}
			d.step(run, attempt, journal.StepVerifyRerun, started, ok, failed)
			if ok {
				flaky = first
			}
		}
		if !ok {
			out := d.tail(output, outputTail)
			exhausted = core.CauseVerifyExhausted
			reason = fmt.Sprintf("검증 명령 `%s`이 실패했습니다.\n```\n%s\n```", failed, out)
			feedback = feedbackVerify(failed, out)
			continue
		}

		tests := CountTestChanges(diff)
		testNote := tests.Summary()
		if task.Bug {
			// 고친 뒤에 통과하는 것만으로는 테스트가 그 결함을 잡는지 알 수 없다. 고치기 전 코드에 얹어 실패하는지 본다.
			started = d.Now()
			reproduced, err := d.reproduces(ctx, ws, files)
			if err != nil {
				return work{attempts: attempt}, err
			}
			d.step(run, attempt, journal.StepRepro, started, reproduced, "")
			if !reproduced {
				exhausted = core.CauseReproExhausted
				reason = "결함을 드러내는 테스트가 없습니다. 바뀐 테스트가 없거나, 고치기 전 코드에서도 검증을 통과합니다."
				feedback = feedbackRepro()
				continue
			}
			testNote += "\n재현 확인: 바뀐 테스트 파일만 고치기 전 코드에 얹었을 때 검증 명령이 실패함 (파이프라인이 직접 실행). " +
				"컴파일 실패도 실패로 센 것이므로, 테스트가 일감의 증상을 실제로 확인하는지는 따로 본다."
		}
		baseNote := ""
		if !task.Bug && testsWithCode(files) {
			// 결함 일감이 아니어도 바뀐 테스트가 이번 변경을 확인하는지 사람과 리뷰어가 보게 한다. 결과로 막거나 다시 시키지 않는다.
			// 기존 동작을 고정하는 테스트는 고치기 전 코드에서도 통과하는 것이 맞기 때문이다.
			started = d.Now()
			failsOnBase, err := d.reproduces(ctx, ws, files)
			if err != nil {
				return work{attempts: attempt}, err
			}
			d.step(run, attempt, journal.StepRepro, started, failsOnBase, "")
			baseNote = baseCheckPassed
			if failsOnBase {
				baseNote = baseCheckFailed
			}
			testNote += "\n" + baseNote
		}
		secondApproved := false
		// 관찰 기간이라 막지 않은 두 번째 리뷰의 보안 지적. 올리는 변경을 본 리뷰의 것만 본문에 싣도록 시도마다 새로 모은다.
		// 앞 시도의 지적은 저널과 실행 기록에 남는다.
		var observed []string
		if d.Reviewer != nil {
			var criteria []string
			if d.ReviewCriteria {
				criteria = Criteria(task.Body)
			}
			verifyTail := d.tail(output, outputTail)
			observing := d.Now().Before(d.SecondObserveUntil)
			passes := []reviewPass{{journal.StepReview, d.Reviewer, ReviewPrompt(task, diff, verifyTail, testNote, criteria), criteria}}
			if d.SecondReviewer != nil {
				// 첫 리뷰어가 승인한 뒤에만 돈다. 첫 리뷰어의 답은 주지 않는다.
				passes = append(passes, reviewPass{journal.StepReview2, d.SecondReviewer, SecondReviewPrompt(task, diff, verifyTail, testNote, ws.ThreatModel, observing), nil})
			}
			noted := ""
			issues, rejected := "", false
			for _, p := range passes {
				scratch, err := ws.EmptyScratch()
				if err != nil {
					return work{attempts: attempt}, err
				}
				started = d.Now()
				raw, err := p.agent.Run(ctx, scratch, p.prompt)
				answer := agent.Parse(raw)
				if err != nil {
					d.agentStep(run, attempt, p.step, started, false, err.Error(), p.prompt, answer)
					return work{attempts: attempt, cause: core.CauseAgentError}, fmt.Errorf("리뷰 에이전트: %w", err)
				}
				review, err := ParseReviewCriteria(answer.Text, p.criteria)
				if err != nil {
					d.agentStep(run, attempt, p.step, started, false, err.Error(), p.prompt, answer)
					return work{attempts: attempt, cause: core.CauseReviewUnreadable}, err
				}
				joined := strings.Join(review.Issues, "\n- ")
				d.agentStep(run, attempt, p.step, started, review.Verdict == VerdictApprove, joined, p.prompt, answer)
				secondApproved = p.step == journal.StepReview2 && review.Verdict == VerdictApprove
				if review.Verdict == VerdictRequestChanges {
					keys := d.issueKeys(ctx, ws, run, attempt, task.ID, review.Issues)
					if err := d.writeFindings(run, attempt, p.step, keys, review.Issues); err != nil {
						d.Logf("%s 리뷰 지적 기록 실패: %v", task.ID, err)
					}
					if p.step == journal.StepReview2 && observing {
						held, rest := d.holdSecurity(review.Issues, keys)
						observed = held
						if len(rest) == 0 {
							reviews = append(reviews, d.runNote(fmt.Sprintf(noteReview, attempt), keyedIssues(review.Issues, keys)))
							d.Logf("%s 두 번째 리뷰의 보안 지적을 관찰 기간이라 막지 않음", task.ID)
							continue
						}
						// 보안이 아닌 지적은 막는다. 다음 지시에는 그것만 넣는다
						joined = strings.Join(rest, "\n- ")
					}
					issues, noted, rejected = joined, keyedIssues(review.Issues, keys), true
					break
				}
			}
			if rejected {
				reviews = append(reviews, d.runNote(fmt.Sprintf(noteReview, attempt), noted))
				exhausted = core.CauseReviewExhausted
				reason = "리뷰에서 고칠 점이 나왔습니다.\n- " + issues
				feedback = feedbackReview(issues)
				continue
			}
		}
		body := dependencyNote(files) + d.changeBody(task, attempt, tests, DiffSize(diff)) + contextNote(used, dropped)
		if baseNote != "" {
			body += "\n\n" + baseNote
		}
		if flaky != "" {
			body += "\n\n" + fmt.Sprintf(flakyNote, flaky)
		}
		if mismatch != "" {
			// 에이전트가 쓴 글이라 코드 블록에 넣고 언급과 이슈 참조를 끊는다.
			// 줄마다 MismatchMarker로 시작하므로 블록을 닫지 못한다.
			body += "\n\n" + mismatchNote + "\n```\n" + cutRefs(mismatch) + "\n```"
		}
		if len(observed) > 0 {
			// 지적은 한 줄이고 `- `로 시작하므로 블록을 닫지 못한다.
			body += "\n\n" + fmt.Sprintf(observedNote, d.SecondObserveUntil.Format("2006-01-02")) + "```\n" + strings.Join(observed, "\n") + "\n```"
		}
		if task.Bug {
			body += "\n\n재현 확인: 바뀐 테스트 파일만 고치기 전 코드에 얹었을 때 검증 명령이 실패했습니다. " +
				"그 테스트가 일감의 증상을 실제로 확인하는지 먼저 봐 주세요."
		}
		shadow := ShadowInput{Files: files, Size: DiffSize(diff), Tests: tests, Attempt: attempt, Flaky: flaky != "",
			Reviewed: d.Reviewer != nil, SecondReviewed: secondApproved}
		return work{attempts: attempt, ws: ws, body: body, shadow: shadow}, nil
	}
	detail := fmt.Sprintf("%d번 구현했지만 통과하지 못했습니다.\n마지막 사유:\n%s", d.MaxAttempts, reason)
	return halted(d.MaxAttempts, core.OutcomeEscalated, exhausted, headEscalate, detail), nil
}

// mismatchNote는 에이전트가 보고한 문서 불일치 줄을 검토 요청 본문에 붙일 때 앞에 둔다.
const mismatchNote = "에이전트가 마지막 답에 적은 문서 불일치입니다. 맞는지 확인해 주세요."

// docMismatch는 답의 문서 불일치 줄을 줄바꿈으로 이은 것이다. 없으면 빈 값이다.
// 검토 요청 본문, 저널, 실행 기록에 같은 줄이 남도록 비밀값을 가리고 noteMaxRunes에서 자른 뒤에 나눠 쓴다. 본문에는 cutRefs로 끊어 넣는다.
// 여러 줄인 비밀값은 줄로 나누면 첫 줄만 남아 찾을 수 없어 나누기 전에 가리고, 숨은 글이 갈라놓은 비밀값은 DocMismatches가 숨은 글을 지운 뒤에 가린다.
func (d Deps) docMismatch(answer string) string {
	return clipNote(d.redact(strings.Join(DocMismatches(d.redact(answer)), "\n")))
}

// observedNote는 관찰 기간에 막지 않은 두 번째 리뷰의 보안 지적을 검토 요청 본문에 붙일 때 앞에 둔다. %s는 관찰이 끝나는 날이다.
const observedNote = "두 번째 리뷰가 보안 지적을 냈지만 관찰 기간(%s까지)이라 막지 않았습니다. 지적이 맞는지 봐 주세요.\n"

// holdSecurity는 지적을 막지 않을 보안 지적과 막을 나머지로 가른다. 표시가 없는 지적은 막는다.
// held는 검토 요청 본문에 넣을 목록 줄이다. 지문을 붙이고 bodyLine으로 다듬었으며, 지문을 뺀 글이 같은 지적은 한 번만 남긴다.
func (d Deps) holdSecurity(issues, keys []string) (held, rest []string) {
	seen := map[string]bool{}
	for i, issue := range issues {
		if !strings.HasPrefix(strings.TrimSpace(issue), securityMark) {
			rest = append(rest, issue)
			continue
		}
		text := d.bodyLine(issue)
		if seen[text] {
			continue
		}
		seen[text] = true
		held = append(held, d.bodyLine(keyedIssues([]string{issue}, keys[min(i, len(keys)):])))
	}
	return held, rest
}

// issueRef는 GitHub이 이슈나 PR 참조로 읽는 꼴이다: #1, owner/repo#1, GH-1, 이슈 주소.
var issueRef = regexp.MustCompile(`(?i)(#|\bGH-|/(?:issues|pull)/)(\d)`)

// cutRefs는 언급과 이슈 참조를 빈칸으로 끊는다. 끊는 빈칸이 비밀값을 갈라놓을 수 있어 비밀값을 가린 글에만 쓴다.
// 본문은 스쿼시 병합의 커밋 메시지가 될 수 있어서 코드 블록에 넣더라도 끊어 둔다. 커밋 메시지는 Markdown이 아니라 코드 블록이 막아 주지 못한다.
func cutRefs(s string) string {
	return issueRef.ReplaceAllString(strings.ReplaceAll(s, "@", "@ "), "$1 $2")
}

// bodyLine은 모델이 쓴 글을 검토 요청 본문에 넣을 한 줄로 만든다. 숨은 글을 지우고, 비밀값을 가리고, 언급과 이슈 참조를 끊는다.
// 숨은 글이 비밀값을 갈라놓을 수 있어 먼저 지운 뒤에 가린다.
func (d Deps) bodyLine(s string) string {
	return strings.Join(strings.Fields(cutRefs(d.redact(StripHidden(s)))), " ")
}

// reviewPass는 리뷰 한 번이다. 첫 리뷰어와 두 번째 리뷰어가 같은 길로 돈다.
type reviewPass struct {
	step     string
	agent    core.Agent
	prompt   string
	criteria []string // 항목별 판정을 받을 완료 조건 항목. 없으면 판정만 읽는다
}

// secretLeak은 스테이징된 변경에 비밀값이 들었으면 멈출 결과다. 이진 파일의 내용과 새 파일 이름도 본다.
// 에이전트가 바꾼 내용과 의존성 갱신으로 바뀐 내용을 모두 봐야 해서 Collect 뒤마다 부른다.
// 값이 든 사유를 다음 지시에 넣게 되므로 다시 시키지 않는다. 사유에는 이름만 적는다.
func (d Deps) secretLeak(ctx context.Context, attempt int, ws *workspace.Workspace) (work, bool, error) {
	text, err := ws.StagedText(ctx)
	if err != nil {
		return work{}, false, err
	}
	names := leakedSecrets(text, d.Secrets)
	if len(names) == 0 {
		return work{}, false, nil
	}
	detail := "에이전트가 바꾼 내용에 비밀값이 들어 있어 멈췄습니다: " + strings.Join(names, ", ")
	return halted(attempt, core.OutcomeEscalated, core.CauseSecretLeak, headEscalate, detail), true, nil
}

// flakyNote는 검증이 첫 실행에서 실패했다가 다시 돌려 통과했을 때 검토 요청 본문에 넣는 줄이다.
const flakyNote = "검증 명령 `%s`이 첫 실행에서 실패했고 다시 돌려 통과했습니다."

// 결함 일감이 아닌 변경에서 바뀐 테스트 파일만 base 코드에 얹어 본 결과. 검토 요청 본문과 리뷰 지시에 같은 줄로 넣는다.
const (
	baseCheckFailed = "변경 전 확인: 바뀐 테스트 파일만 고치기 전 코드에 얹었을 때 검증 명령이 실패했습니다."
	baseCheckPassed = "변경 전 확인: 바뀐 테스트 파일만 고치기 전 코드에 얹어도 검증 명령이 통과했습니다. 새 테스트가 이번 변경을 확인하는지 봐 주세요."
)

// untestedCode는 테스트를 요구하는 규칙에 맞게 바뀐 파일이다. 더하거나 고친 테스트 파일(kept 중)이 하나라도 있으면 빈 값이다.
// 지운 테스트 파일은 세지 않는다. 테스트를 지우는 것으로는 바꾼 코드를 확인하지 못한다.
// 테스트 파일 자체와 준비 명령이 다시 쓴 잠금 파일은 에이전트가 바꾼 코드로 세지 않는다.
func untestedCode(patterns, files, kept, refreshed []string) []string {
	tests := TestFiles(kept)
	if len(tests) > 0 {
		return nil
	}
	return slices.DeleteFunc(workspace.InsidePaths(patterns, files), func(f string) bool { return slices.Contains(refreshed, f) })
}

// testsWithCode는 바뀐 파일에 테스트 파일과 테스트 아닌 파일이 둘 다 있는지다. 문서만, 테스트만 바꾼 변경은 base에 얹어 볼 것이 없다.
func testsWithCode(files []string) bool {
	n := len(TestFiles(files))
	return n > 0 && n < len(files)
}

// reproduces는 바뀐 테스트 파일만 base 코드에 얹었을 때 검증이 실패하는지다.
func (d Deps) reproduces(ctx context.Context, ws *workspace.Workspace, files []string) (bool, error) {
	testFiles := TestFiles(files)
	if len(testFiles) == 0 {
		return false, nil
	}
	passed, _, _, err := ws.RunVerifyOnBase(ctx, testFiles)
	return !passed, err
}

func (d Deps) changeBody(task core.Task, attempt int, tests TestChange, size Size) string {
	body := fmt.Sprintf("일감 %s를 구현했습니다 (시도 %d회, 검증 통과).\n\n테스트 변경: %s\n%s", task.ID, attempt, tests.Summary(), size.Summary())
	if tests.Weakened() {
		body += "\n\n**주의: 테스트가 약해졌을 수 있습니다. 병합 전에 테스트 변경을 직접 확인해 주세요.**"
	}
	if d.Reviewer == nil {
		body += "\n\nAI 리뷰는 설정되지 않아 건너뛰었습니다."
	}
	return body
}

// publish는 스테이징된 변경을 올리고 검토 요청까지 연다.
func (d Deps) publish(ctx context.Context, task core.Task, run int64, w work, rework bool) (Result, error) {
	started := d.Now()
	subject := task.Title
	if rework {
		subject += " (수정 요청 반영)"
	}
	sha, err := w.ws.CommitAndPush(ctx, fmt.Sprintf("%s\n\nTask: %s", subject, task.ID))
	if err != nil {
		d.step(run, w.attempts, journal.StepPush, started, false, err.Error())
		if ctx.Err() != nil {
			return Result{Attempts: w.attempts}, fmt.Errorf("멈춤 (다음 실행에서 이어 감): %w", err)
		}
		return d.stop(ctx, task, run, w.attempts, core.OutcomeFailed, core.CauseError, headFailed, err.Error(), w.notes...), err
	}
	// SHA를 push 단계보다 먼저 적는다. push 단계가 성공으로 남은 실행은 이어 갈 때 다시 올리지 않기 때문이다.
	if err := d.Journal.Pushed(run, sha); err != nil {
		return Result{Attempts: w.attempts}, fmt.Errorf("저널: %w", err)
	}
	// 판정은 처음 올릴 때 한 번만 한다. 자동 병합이 있었다면 재작업 전에 이미 병합됐을 것이다.
	if d.ShadowMerge && !rework {
		v := JudgeShadow(w.shadow)
		if err := d.Journal.ShadowMerge(run, v.Risk, v.Merge, v.Reason, d.Now()); err != nil {
			d.Logf("%s 저널에 그림자 병합 판정을 적지 못함: %v", task.ID, err)
		}
	}
	if err := d.writeStep(run, w.attempts, journal.StepPush, true, w.body, started, journal.Usage{}); err != nil {
		return Result{Attempts: w.attempts}, fmt.Errorf("저널: %w", err)
	}
	note := noteOpened
	if rework {
		note = noteReworked
	}
	return d.afterPush(ctx, task, run, w.attempts, w.body, note, w.notes)
}

const (
	noteOpened   = "검토 요청을 올렸습니다: "
	noteReworked = "검토에서 나온 수정 요청을 반영해 다시 올렸습니다: "
)

// afterPush는 브랜치를 올린 뒤의 단계다. 여기서 오류가 나면 실행을 닫지 않고 둔다.
// 이미 끝낸 단계는 저널에 있으므로, Resume이 남은 단계부터 이어 간다. notes는 실행 기록에 남길 메모다.
func (d Deps) afterPush(ctx context.Context, task core.Task, run int64, attempts int, body, note string, notes []string) (Result, error) {
	res := Result{Attempts: attempts}
	url, err := d.once(run, attempts, journal.StepOpenCR, func() (string, error) {
		return d.Publisher.Open(ctx, core.ChangeRequest{
			TaskID: task.ID, Branch: workspace.BranchFor(task.ID), Base: d.Base,
			Title: task.Title, Body: body, Milestone: task.Milestone,
		})
	})
	if err != nil {
		return res, fmt.Errorf("검토 요청 열기: %w", err)
	}
	if _, err := d.once(run, attempts, journal.StepComment, func() (string, error) {
		return "", d.Tracker.Comment(ctx, task.ID, note+url)
	}); err != nil {
		return res, err
	}
	if _, err := d.once(run, attempts, journal.StepSetReview, func() (string, error) {
		return "", d.Tracker.SetStatus(ctx, task.ID, core.StatusReview)
	}); err != nil {
		return res, err
	}
	if err := d.finishRun(run, core.OutcomePublished, "", attempts, url, ""); err != nil {
		return res, fmt.Errorf("저널: %w", err)
	}
	d.notify(ctx, fmt.Sprintf("[완료] %s %s\n%s", task.ID, task.Title, url))
	d.record(ctx, task, core.OutcomePublished, attempts, url, notes)
	return Result{Outcome: core.OutcomePublished, Attempts: attempts, URL: url}, nil
}

// once는 이 실행에서 아직 성공한 적 없는 단계만 실행한다. 이미 했으면 그때 남긴 값을 돌려준다.
// 성공을 저널에 적지 못하면 오류다: 적지 못한 단계는 다음에 또 실행되기 때문이다.
func (d Deps) once(run int64, attempt int, name string, fn func() (string, error)) (string, error) {
	prev, done, err := d.Journal.Done(run, name)
	if err != nil {
		return "", fmt.Errorf("저널: %w", err)
	}
	if done {
		return prev.Detail, nil
	}
	started := d.Now()
	detail, err := fn()
	if err != nil {
		d.step(run, attempt, name, started, false, err.Error())
		return "", err
	}
	if err := d.writeStep(run, attempt, name, true, detail, started, journal.Usage{}); err != nil {
		return "", fmt.Errorf("저널: %w", err)
	}
	return detail, nil
}

// step은 판정에 쓰지 않는 단계 기록을 남긴다. 적지 못하면 로그로 알린다.
func (d Deps) step(run int64, attempt int, name string, started time.Time, ok bool, detail string) {
	if err := d.writeStep(run, attempt, name, ok, detail, started, journal.Usage{}); err != nil {
		d.Logf("저널에 %s 단계를 적지 못함: %v", name, err)
	}
}

// writeStep은 단계를 저널에 적는다. 단계를 적는 길은 모두 여기를 지나며 사유의 비밀값을 가린다.
func (d Deps) writeStep(run int64, attempt int, name string, ok bool, detail string, started time.Time, u journal.Usage) error {
	return d.Journal.StepWith(run, attempt, name, ok, d.redact(detail), started, d.Now(), u)
}

// finishRun은 실행을 닫는다. 실행을 닫는 길은 모두 여기를 지나며 사유의 비밀값을 가린다.
func (d Deps) finishRun(run int64, outcome, cause string, attempts int, url, detail string) error {
	return d.Journal.FinishCause(run, outcome, cause, attempts, url, d.redact(detail), d.Now())
}

// writeFindings는 리뷰 지적을 지문과 함께 저널에 적는다. 지적을 적는 길은 모두 여기를 지나며 지적의 비밀값을 가린다.
// 비밀값이 든 지문은 빈 값으로 적는다. 가린 꼴은 지문의 꼴이 아니고, 서로 다른 원인이 같은 지문으로 세어진다.
func (d Deps) writeFindings(run int64, attempt int, step string, keys, issues []string) error {
	keys = slices.Clone(keys)
	for i, k := range keys {
		if d.redact(k) != k {
			keys[i] = ""
		}
	}
	return d.Journal.Findings(run, attempt, step, keys, d.redactAll(issues), d.Now())
}

// agentStep은 에이전트를 부른 단계를 그 답의 비용, 턴 수, 모델과 지시 글의 해시와 함께 적는다.
// PromptMaxBytes가 있으면 지시 글도 상태 폴더에 남긴다.
func (d Deps) agentStep(run int64, attempt int, name string, started time.Time, ok bool, detail, prompt string, answer agent.Result) {
	u := journal.Usage{CostMicros: answer.CostMicros, Turns: answer.Turns, Model: answer.Model,
		PromptSHA: fmt.Sprintf("%x", sha256.Sum256([]byte(prompt)))}
	if err := d.writeStep(run, attempt, name, ok, detail, started, u); err != nil {
		d.Logf("저널에 %s 단계를 적지 못함: %v", name, err)
	}
	if d.PromptMaxBytes > 0 {
		if err := d.savePrompt(run, attempt, name, prompt); err != nil {
			d.Logf("%s 단계의 지시 글을 남기지 못함: %v", name, err)
		}
	}
}

// promptCut은 상한을 넘겨 자른 지시 글 끝에 붙이는 표시다.
const promptCut = "\n…(잘림)"

// savePrompt는 비밀값을 가린 지시 글을 PromptDir/<실행>-<시도>-<단계>.txt에 쓴다. PromptMaxBytes를 넘으면 앞에서 그만큼(UTF-8 글자 경계)만 쓴다.
func (d Deps) savePrompt(run int64, attempt int, name, prompt string) error {
	text := d.redact(prompt)
	if len(text) > d.PromptMaxBytes {
		cut := d.PromptMaxBytes
		for cut > 0 && !utf8.RuneStart(text[cut]) {
			cut--
		}
		text = text[:cut] + promptCut
	}
	if err := os.MkdirAll(d.PromptDir, 0o755); err != nil {
		return err
	}
	return os.WriteFile(filepath.Join(d.PromptDir, fmt.Sprintf("%d-%d-%s.txt", run, attempt, name)), []byte(text), 0o644)
}

// Settle은 올린 검토 요청이 병합됐는지 병합 없이 닫혔는지 확인해 저널에 적는다.
// 결과물 창구가 결말을 알 수 없으면 아무것도 하지 않는다. 한 일감을 확인하지 못해도 나머지는 계속한다.
func Settle(ctx context.Context, d Deps) error {
	settler, ok := d.Publisher.(core.Settler)
	if !ok {
		return nil
	}
	ids, err := d.Journal.Unsettled()
	if err != nil {
		return err
	}
	for _, id := range ids {
		result, head, err := settler.Settled(ctx, workspace.BranchFor(id))
		if err != nil {
			d.Logf("%s 검토 요청의 결말을 확인하지 못했습니다: %v", id, err)
			continue
		}
		if result == "" {
			continue
		}
		if err := d.Journal.Settle(id, result, head, d.Now()); err != nil {
			return err
		}
		d.Logf("%s 검토 요청: %s", id, result)
	}
	return nil
}

// Reverts는 RevertWatch가 있고 결과물 창구가 되돌림을 알 수 있으면 RevertWatch 안에 병합을 확인한 실행마다
// 그 병합 커밋이 base에서 되돌려졌는지 묻는다. 되돌려졌으면 저널에 적고 알린다. 적은 실행은 다시 묻지 않는다.
// 병합 커밋을 아직 모르는 실행은 먼저 그것을 묻는다. 묻지 못하면 다음 poll에서 다시 묻는다.
// 되돌림은 병합한 때 뒤의 커밋에서 찾는다. 병합을 확인하기 전에 되돌린 커밋도 보기 위해서다. 병합한 때를 모르면 확인한 때부터 본다.
// 한 실행을 묻지 못해도 나머지는 계속한다.
func Reverts(ctx context.Context, d Deps) error {
	watcher, ok := d.Publisher.(core.RevertWatcher)
	if d.RevertWatch <= 0 || !ok {
		return nil
	}
	since := d.Now().Add(-d.RevertWatch)
	unknown, err := d.Journal.MergeUnknown(since)
	if err != nil {
		return fmt.Errorf("저널: %w", err)
	}
	for _, w := range unknown {
		sha, mergedAt, err := watcher.MergeCommit(ctx, workspace.BranchFor(w.TaskID))
		if err != nil {
			d.Logf("%s 병합 커밋을 확인하지 못했습니다: %v", w.TaskID, err)
			continue
		}
		if sha == "" {
			continue
		}
		if err := d.Journal.MergeSHA(w.TaskID, sha, mergedAt); err != nil {
			return fmt.Errorf("저널: %w", err)
		}
	}
	watched, err := d.Journal.Watched(since)
	if err != nil {
		return fmt.Errorf("저널: %w", err)
	}
	for _, w := range watched {
		from := w.MergedAt
		if from.IsZero() {
			from = w.Settled
		}
		reverted, err := watcher.Reverted(ctx, d.Base, w.MergeSHA, from)
		if err != nil {
			d.Logf("%s 되돌림 확인 실패: %v", w.TaskID, err)
			continue
		}
		if !reverted {
			continue
		}
		if err := d.Journal.Reverted(w.Run, d.Now()); err != nil {
			return fmt.Errorf("저널: %w", err)
		}
		short := w.MergeSHA
		if len(short) > 12 {
			short = short[:12]
		}
		d.notify(ctx, fmt.Sprintf("[%s] %s %s\n병합 커밋 %s이 base에서 되돌려졌습니다: %s", headReverted, w.TaskID, w.Title, short, w.URL))
	}
	return nil
}

// 되돌림 알림의 머리.
const headReverted = "되돌림"

// Resume은 닫히지 않은 실행을 이어 간다. 브랜치를 올린 실행은 남은 단계만 하고,
// 올리기 전에 멈춘 실행은 닫은 뒤 일감이 아직 진행 중이면 처음부터 다시 한다.
func Resume(ctx context.Context, d Deps) (map[string]Result, error) {
	runs, err := d.Journal.Unfinished()
	if err != nil {
		return nil, fmt.Errorf("저널: %w", err)
	}
	results := map[string]Result{}
	for _, r := range runs {
		task, err := d.Tracker.Get(ctx, r.TaskID)
		if err != nil {
			d.Logf("%s 이어 가기 실패: %v", r.TaskID, err)
			continue
		}
		task = visible(task)
		push, pushed, err := d.Journal.Done(r.ID, journal.StepPush)
		if err != nil {
			return results, fmt.Errorf("저널: %w", err)
		}
		var res Result
		switch {
		case pushed:
			d.Logf("%s 올린 뒤 단계부터 이어 감", task.ID)
			// 문서 불일치 줄은 저널의 에이전트 단계에서 다시 읽어 실행 기록에 남긴다.
			answered, _, derr := d.Journal.Done(r.ID, journal.StepAgent)
			if derr != nil {
				return results, fmt.Errorf("저널: %w", derr)
			}
			var notes []string
			if answered.Detail != "" {
				notes = []string{d.runNote(noteMismatch, answered.Detail)}
			}
			res, err = d.afterPush(ctx, task, r.ID, push.Attempt, push.Detail, noteOpened, notes)
		default:
			if err := d.finishRun(r.ID, core.OutcomeInterrupted, "", 0, "", ""); err != nil {
				return results, fmt.Errorf("저널: %w", err)
			}
			if task.Status != core.StatusInProgress {
				continue
			}
			d.Logf("%s 처음부터 다시 함", task.ID)
			res, err = d.start(ctx, task, "", false, "")
		}
		if errors.Is(err, agent.ErrUsageLimit) {
			results[task.ID] = res
			return results, err
		}
		if err != nil {
			d.Logf("%s 실패: %v", task.ID, err)
			d.notifyOnce(ctx, task, "이어 가기 실패: "+err.Error())
		}
		results[task.ID] = res
	}
	return results, nil
}

// Rework는 검토 중인 일감의 검토 요청에 사람이 수정을 요청했으면, 올려 둔 브랜치에서 이어서 고쳐 다시 올린다.
// 그 일감의 마지막 실행이 시작된 뒤에 나온 요청만 본다. 일감 상태는 review 그대로다.
func Rework(ctx context.Context, d Deps) (map[string]Result, error) {
	tasks, err := d.Tracker.ListReview(ctx)
	if err != nil {
		return nil, err
	}
	open, err := d.Journal.Unfinished()
	if err != nil {
		return nil, fmt.Errorf("저널: %w", err)
	}
	results := map[string]Result{}
	for _, task := range tasks {
		// 닫히지 않은 실행이 있으면 그 실행이 다루던 요청이 아직 처리 중이다. 같은 요청을 또 반영하지 않는다.
		if slices.ContainsFunc(open, func(r journal.Run) bool { return r.TaskID == task.ID }) {
			continue
		}
		since, err := d.Journal.LastHandled(task.ID)
		if err != nil {
			return results, fmt.Errorf("저널: %w", err)
		}
		items, err := d.Publisher.ChangesRequested(ctx, task.ID, workspace.BranchFor(task.ID), since)
		if err != nil {
			d.Logf("%s 수정 요청 조회 실패: %v", task.ID, err)
			continue
		}
		ciSHA := ""
		if len(items) == 0 {
			// 사람의 수정 요청이 없을 때만 CI 실패를 본다. 사람이 지적한 회차에는 함께 넣지 않는다.
			if items, ciSHA, err = d.failedChecks(ctx, task); err != nil {
				d.Logf("%s check 조회 실패: %v", task.ID, err)
				continue
			}
		}
		if len(items) == 0 {
			continue
		}
		if full, err := d.dailyLimitReached("재작업"); err != nil || full {
			return results, err
		}
		if low, err := d.diskLow(ctx, "재작업"); err != nil || low {
			return results, err
		}
		if ciSHA != "" {
			d.Logf("%s 실패한 check %d개 반영 (%s)", task.ID, len(items), ciSHA)
		} else {
			d.Logf("%s 수정 요청 %d건 반영", task.ID, len(items))
		}
		res, err := d.start(ctx, visible(task), FormatFeedback(items), false, ciSHA)
		if errors.Is(err, agent.ErrUsageLimit) {
			results[task.ID] = res
			return results, err
		}
		if err != nil {
			d.Logf("%s 실패: %v", task.ID, err)
		}
		results[task.ID] = res
	}
	return results, nil
}

// failedChecks는 MaxCIReworks가 있고 결과물 창구가 CI를 읽을 수 있을 때 일감 브랜치의 실패한 check와 그 head 커밋이다.
// 그 head 커밋으로 이미 재작업을 열었으면 아무것도 돌려주지 않는다. 상한에 닿았으면 head 커밋마다 한 번 알리고 아무것도 돌려주지 않는다.
func (d Deps) failedChecks(ctx context.Context, task core.Task) ([]core.Feedback, string, error) {
	reader, ok := d.Publisher.(core.CheckReader)
	if d.MaxCIReworks <= 0 || !ok {
		return nil, "", nil
	}
	branch := workspace.BranchFor(task.ID)
	head, failed, err := reader.FailedChecks(ctx, branch)
	if err != nil || len(failed) == 0 {
		return nil, "", err
	}
	handled, total, err := d.Journal.CIReworks(task.ID, head)
	if err != nil || handled {
		return nil, "", err
	}
	if total >= d.MaxCIReworks {
		first, err := d.Reported.FirstTime(ciLimitKey+task.ID, head)
		if err != nil {
			d.Logf("%s 알림 기록 실패: %v", task.ID, err)
		}
		if first {
			d.notify(ctx, fmt.Sprintf("[%s] %s %s\ncheck 실패가 남았지만 CI 재작업 상한 %d회에 닿았습니다: %s",
				headCILimit, task.ID, task.Title, d.MaxCIReworks, branch))
		}
		return nil, "", nil
	}
	return failed, head, nil
}

// CI 재작업 상한 알림의 머리와 Reported 열쇠의 앞부분. 열쇠는 일감 ID 앞에 붙여 그 일감의 다른 알림과 섞이지 않게 한다.
const (
	headCILimit = "CI 재작업 상한"
	ciLimitKey  = "CI 상한:"
)

// dailyLimitReached는 오늘(Now의 시간대로 0시부터) 시작한 실행이 MaxRunsPerDay에 닿았는지다. 닿았으면 what을 시작하지 않는다고 로그에 남긴다.
// 저널로 센다. poll은 매번 새 프로세스로 뜨기 때문이다. 새 일감과 재작업은 실행을 새로 열어 세지고, 이어 가기는 열지 않아 세지지 않는다.
func (d Deps) dailyLimitReached(what string) (bool, error) {
	if d.MaxRunsPerDay <= 0 {
		return false, nil
	}
	now := d.Now()
	n, err := d.Journal.StartedSince(time.Date(now.Year(), now.Month(), now.Day(), 0, 0, 0, 0, now.Location()))
	if err != nil {
		return false, fmt.Errorf("저널: %w", err)
	}
	if n < d.MaxRunsPerDay {
		return false, nil
	}
	d.Logf("오늘 시작한 실행이 %d개라 %s을 시작하지 않습니다 (상한 %d)", n, what, d.MaxRunsPerDay)
	return true, nil
}

// 충돌 알림의 머리와 Reported 열쇠의 앞부분. 열쇠는 일감 ID 앞에 붙여 관문 사유 알림과 섞이지 않게 한다.
const (
	headConflict = "base와 충돌"
	conflictKey  = "충돌:"
)

// Conflicts는 NotifyConflicts가 켜져 있고 결과물 창구가 충돌을 알 수 있으면 검토를 기다리는 일감마다 검토 요청이 base와 충돌하는지 묻는다.
// 충돌이면 head 커밋마다 한 번 알린다. 한 일감을 묻지 못해도 나머지는 계속한다.
func Conflicts(ctx context.Context, d Deps) error {
	checker, ok := d.Publisher.(core.ConflictChecker)
	if !d.NotifyConflicts || !ok {
		return nil
	}
	tasks, err := d.Tracker.ListReview(ctx)
	if err != nil {
		return err
	}
	for _, task := range tasks {
		pending, ok, err := d.Journal.PendingReview(task.ID)
		if err != nil {
			return fmt.Errorf("저널: %w", err)
		}
		if !ok {
			continue
		}
		conflicted, head, err := checker.Conflicted(ctx, workspace.BranchFor(task.ID))
		if err != nil {
			d.Logf("%s 충돌 확인 실패: %v", task.ID, err)
			continue
		}
		if !conflicted {
			continue
		}
		first, err := d.Reported.FirstTime(conflictKey+task.ID, head)
		if err != nil {
			d.Logf("%s 알림 기록 실패: %v", task.ID, err)
		}
		if first {
			d.notify(ctx, fmt.Sprintf("[%s] %s %s\n검토 요청이 base와 충돌해 병합할 수 없습니다: %s", headConflict, task.ID, task.Title, pending.URL))
		}
	}
	return nil
}

// Remind는 올린 뒤 ReviewReminder를 넘겨 검토를 기다리는 일감을 알린다. 같은 일감은 ReviewReminder마다 한 번만 알린다.
// 기다린 시간은 마지막으로 올린 때부터 센다. 재작업으로 다시 올리면 처음부터 다시 센다.
// 알렸다는 기억은 저널에 둔다. poll은 매번 새 프로세스로 뜨기 때문이다.
// 저널에 올린 기록이 없는 일감(사람이 직접 review로 바꾼 것)과 검토 요청의 결말이 난 일감은 알리지 않는다.
func Remind(ctx context.Context, d Deps) error {
	if d.ReviewReminder <= 0 {
		return nil
	}
	tasks, err := d.Tracker.ListReview(ctx)
	if err != nil {
		return err
	}
	for _, task := range tasks {
		pending, ok, err := d.Journal.PendingReview(task.ID)
		if err != nil {
			return fmt.Errorf("저널: %w", err)
		}
		if !ok {
			continue
		}
		now, last := d.Now(), pending.Published
		if pending.Reminded.After(last) {
			last = pending.Reminded
		}
		if now.Sub(last) < d.ReviewReminder {
			continue
		}
		task = visible(task)
		days := int(now.Sub(pending.Published).Hours() / 24)
		msg := fmt.Sprintf("[검토 대기] %s %s\n검토 요청이 %d일째 기다리고 있습니다: %s", task.ID, task.Title, days, pending.URL)
		// 알림이 가지 않았으면 알렸다고 적지 않는다. 다음 poll이 다시 알린다.
		if err := d.Notifier.Notify(ctx, msg); err != nil {
			d.Logf("%s 검토 대기 알림 실패: %v", task.ID, err)
			continue
		}
		if err := d.Journal.Remind(pending.Run, now); err != nil {
			return fmt.Errorf("저널: %w", err)
		}
		d.Logf("%s 검토 대기 %d일째를 알림", task.ID, days)
	}
	return nil
}

// CheckResult는 점검 하나의 결과다. 실패했으면 TaskID가 그 일감이고, Created는 이번에 새로 만들었는지다.
type CheckResult struct {
	Name     string
	Passed   bool
	TaskID   string
	Created  bool
	Same     bool     // 지난 점검과 같은 실패라 일감 창구를 부르지 않음
	Skipped  string   // 돌리지 않은 까닭. 돌렸으면 빈 값
	Warnings []string // 통과한 점검의 출력에서 경고로 시작하는 줄. 20개까지
}

// checkTitlePrefix는 점검이 만드는 일감의 제목 머리다. 기준선 검증이 이 머리로 점검 일감을 가린다.
const checkTitlePrefix = "[점검] "

// 일감 창구가 방금 만든 일감을 목록에 내주기까지 걸리는 시간을 넉넉히 잡은 것이다 (GitHub에서 몇 초).
// 이 안에 같은 점검이 또 실패하면 창구에 묻지 않고 저널에 적어 둔 일감으로 본다.
const checkGrace = 10 * time.Minute

// Scout는 대상 레포가 정한 점검을 base에서 돌리고, 실패한 점검마다 draft 일감을 만든다.
// 같은 점검의 일감이 이미 열려 있으면 또 만들지 않는다. 맡길지는 사람이 정한다.
// 기준선이 있으면 간격과 바뀐 경로에 따라 건너뛰고, 지난번과 같은 실패는 다음 전체 점검까지 일감 창구에 묻지 않는다.
func Scout(ctx context.Context, d Deps) ([]CheckResult, error) {
	ws, err := workspace.PrepareScout(ctx, d.Runner, d.RepoURL, d.Base, d.WorkRoot)
	if err != nil {
		return nil, err
	}
	if len(ws.Checks) == 0 {
		return nil, nil
	}
	var base checkRecords
	if d.CheckBaseline != nil {
		if base, err = d.CheckBaseline.load(); err != nil {
			return nil, err
		}
	}
	merges, err := d.recentMerges()
	if err != nil {
		return nil, fmt.Errorf("저널: %w", err)
	}
	changed := func(sha string) ([]string, bool, error) { return ws.ChangedSince(ctx, sha) }
	ready := false // 돌릴 점검이 하나라도 있을 때만 준비 명령을 돌린다
	var results []CheckResult
	for _, c := range ws.Checks {
		var sha string
		var prev checkRecord
		var plan checkPlan
		if d.CheckBaseline != nil {
			if sha, err = commandSHA(c); err != nil {
				return results, err
			}
			var found bool
			prev, found = base.Checks[c.Name]
			if plan, err = planCheck(c, sha, ws.FullEvery, prev, found, d.Now(), changed); err != nil {
				return results, fmt.Errorf("점검 %s: %w", c.Name, err)
			}
		}
		if plan.skip != "" {
			results = append(results, CheckResult{Name: c.Name, Skipped: plan.skip})
			continue
		}
		if !ready {
			if ok, failed, output, err := ws.RunSetup(ctx); err != nil {
				return results, err
			} else if !ok {
				return results, fmt.Errorf("준비 명령 `%s` 실패: %s", d.redact(failed), d.tail(output, outputTail))
			}
			ready = true
		}
		ok, output, err := ws.RunCheck(ctx, c)
		if err != nil {
			return results, err
		}
		res := CheckResult{Name: c.Name, Passed: ok}
		var fingerprint string
		if ok {
			res.Warnings = d.checkWarnings(output)
		} else {
			fingerprint = checkFingerprint(output, ws.Tree)
			// prev.CommandSHA는 planCheck가 다르면 전체로 돌리므로 여기서는 같다
			res.Same = d.CheckBaseline != nil && !plan.full && !prev.Passed && prev.Fingerprint == fingerprint
			if res.Same {
				res.TaskID = prev.TaskID
			} else if err := d.reportCheck(ctx, c, output, merges, &res); err != nil {
				return results, err
			}
		}
		if d.CheckBaseline != nil {
			now := d.Now().UTC()
			record := checkRecord{CommandSHA: sha, BaseSHA: ws.BaseSHA, Passed: ok, Fingerprint: fingerprint, TaskID: res.TaskID, RanAt: now, FullAt: prev.FullAt}
			if plan.full {
				record.FullAt = now
			}
			base.Checks[c.Name] = record
			if err := d.CheckBaseline.save(base); err != nil {
				return results, err
			}
		}
		results = append(results, res)
	}
	return results, nil
}

// reportCheck는 실패한 점검의 일감을 만들거나 이미 있는 일감을 res에 적는다.
func (d Deps) reportCheck(ctx context.Context, c workspace.Check, output, merges string, res *CheckResult) error {
	output = d.redact(output) // 자르기 전에 가린다. 자르는 자리가 비밀값의 중간이면 남은 조각은 찾을 수 없다
	body := d.redact(checkBody(d.Base, c, tail(output, outputTail)) + merges)
	recent, at, found, err := d.Journal.CheckTask(c.Name)
	if err != nil {
		return fmt.Errorf("저널: %w", err)
	}
	if found && d.Now().Sub(at) < checkGrace {
		res.TaskID = recent
	} else if res.TaskID, res.Created, err = d.Tracker.Create(ctx, checkTitlePrefix+c.Name, body); err != nil {
		return fmt.Errorf("점검 %s의 일감 만들기: %w", c.Name, err)
	}
	if res.Created {
		if err := d.Journal.RecordCheck(c.Name, res.TaskID, d.Now()); err != nil {
			return fmt.Errorf("저널: %w", err)
		}
		d.notify(ctx, fmt.Sprintf("[점검 실패] %s → 일감 %s (draft)", c.Name, res.TaskID))
	}
	return nil
}

// maxCheckWarnings는 통과한 점검 하나에서 보이는 경고 줄의 상한이다.
const maxCheckWarnings = 20

// checkWarnings는 비밀값을 가린 점검 출력에서 "경고"로 시작하는 줄이다. 상한을 넘으면 마지막에 남은 개수를 적는다.
// 여러 줄인 비밀값도 찾도록 줄로 나누기 전에 가린다.
func (d Deps) checkWarnings(output string) []string {
	var out []string
	more := 0
	for _, line := range strings.Split(d.redact(output), "\n") {
		switch {
		case !strings.HasPrefix(line, "경고"):
		case len(out) < maxCheckWarnings:
			out = append(out, strings.TrimRight(line, "\r"))
		default:
			more++
		}
	}
	if more > 0 {
		out = append(out, fmt.Sprintf("경고\t그 밖 %d개", more))
	}
	return out
}

// checkBody는 실패한 점검의 일감 본문이다. output은 가린 출력의 끝이다.
func checkBody(base string, c workspace.Check, output string) string {
	return fmt.Sprintf("%s 브랜치에서 점검 `%s`이 실패했습니다.\n\n```\n%s\n```\n\n## 완료 조건\n\n- `%s`이 0으로 끝난다\n",
		base, c.Run, insideBlock(output), c.Run) + checkExtras(c)
}

var fenceRun = regexp.MustCompile("`{3,}|~{3,}")

// insideBlock은 출력을 본문의 코드 블록 안에 가둔다. 코드 블록을 닫을 수 있는 글자의 줄과,
// 숨은 글로 지워지면서 뒤의 완료 조건과 범위 절까지 가져갈 주석의 머리를 빈칸으로 끊는다.
// 울타리의 글자를 둘 다 끊는다. Jira로 옮길 때는 두 가지 모두 {noformat}이 된다.
func insideBlock(output string) string {
	output = fenceRun.ReplaceAllStringFunc(output, func(run string) string {
		return strings.TrimSuffix(strings.Repeat(run[:1]+" ", len(run)), " ")
	})
	return strings.ReplaceAll(output, "<!--", "<! --")
}

// checkExtras는 점검이 정한 추가 완료 조건과 범위 절이다. 완료 조건 절 바로 뒤에 이어 붙는다.
func checkExtras(c workspace.Check) string {
	var b strings.Builder
	for _, item := range c.Done {
		b.WriteString("- " + strings.TrimSpace(item) + "\n")
	}
	if len(c.Scope) > 0 {
		b.WriteString("\n## 범위\n\n- 고쳐도 되는 경로: `" + strings.Join(c.Scope, "`, `") + "`\n")
	}
	return b.String()
}

// recentMerges는 점검 실패 일감 본문 끝에 붙일 최근 병합 목록이다. ScoutMerged가 0이거나 그 기간에 병합이 없으면 빈 글이다.
// 원인을 판정하지 않고 사람이 볼 후보만 늘어놓는다. 병합은 결말을 아는 창구(GitHub PR)에서만 저널에 남는다.
func (d Deps) recentMerges() (string, error) {
	if d.ScoutMerged <= 0 {
		return "", nil
	}
	dg, err := d.Journal.Digest(d.Now().Add(-d.ScoutMerged))
	if err != nil || len(dg.Merged) == 0 {
		return "", err
	}
	var b strings.Builder
	fmt.Fprintf(&b, "\n## 최근 병합한 팩토리 검토 요청\n\n최근 %d일 안에 병합을 확인한 것입니다. 이 실패의 원인인지는 확인하지 않았습니다.\n\n", int(d.ScoutMerged.Hours()/24))
	// 저널은 실행 순서로 돌려준다. 원인 후보를 볼 때는 병합을 확인한 순서가 쓸모 있다.
	slices.SortStableFunc(dg.Merged, func(a, b journal.Entry) int { return a.Settled.Compare(b.Settled) })
	for _, e := range dg.Merged {
		fmt.Fprintf(&b, "- %s %s %s\n", e.TaskID, e.Title, e.URL)
	}
	return b.String(), nil
}

// stop은 흐름을 멈추는 결과를 일감·알림·기억·저널에 남긴다. 알림과 기억이 실패해도 결과는 그대로다.
// 접수하지 않은 일감(run 0)은 폴링할 때마다 다시 보게 되므로 같은 사유를 한 번만 알린다.
// notes는 사유 다음에 실행 기록에만 남길 메모다. cause는 저널에 적을 원인이고 접수하지 않은 일감(run 0)에는 쓰지 않는다.
func (d Deps) stop(ctx context.Context, task core.Task, run int64, attempts int, outcome, cause, headline, detail string, notes ...string) Result {
	detail = d.redact(detail)
	res := Result{Outcome: outcome, Attempts: attempts, Detail: detail}
	if run == 0 {
		first, err := d.Reported.FirstTime(task.ID, headline+": "+detail)
		if err != nil {
			d.Logf("%s 알림 기록 실패: %v", task.ID, err)
		}
		if !first {
			return res
		}
	} else if err := d.finishRun(run, outcome, cause, attempts, "", detail); err != nil {
		d.Logf("%s 저널 닫기 실패: %v", task.ID, err)
	}
	if err := d.Tracker.Comment(ctx, task.ID, headline+"\n\n"+detail); err != nil {
		d.Logf("%s 코멘트 실패: %v", task.ID, err)
	}
	if outcome != core.OutcomeWaiting {
		d.notify(ctx, fmt.Sprintf("[%s] %s %s\n%s", headline, task.ID, task.Title, tail(detail, 1000)))
	}
	d.record(ctx, task, outcome, attempts, "", append([]string{detail}, notes...))
	return res
}

// notifyOnce는 폴링할 때마다 되풀이될 수 있는 사유를 일감마다 한 번만 알린다.
func (d Deps) notifyOnce(ctx context.Context, task core.Task, reason string) {
	reason = d.redact(reason) // 알린 사유는 파일에 남고, 알림은 끝부분만 잘라 보낸다
	first, err := d.Reported.FirstTime(task.ID, reason)
	if err != nil {
		d.Logf("%s 알림 기록 실패: %v", task.ID, err)
	}
	if first {
		d.notify(ctx, fmt.Sprintf("[%s] %s %s\n%s", headFailed, task.ID, task.Title, tail(reason, 1000)))
	}
}

func (d Deps) notify(ctx context.Context, msg string) {
	if err := d.Notifier.Notify(ctx, d.redact(msg)); err != nil {
		d.Logf("알림 실패: %v", err)
	}
}

// 실행 기록 메모의 머리. localmd.Memory.Context가 이 머리로 시작하는 메모를 문맥에서 뺀다(runNoteHead). 바꾸면 그쪽도 고친다.
const (
	noteHuman    = "사람의 수정 요청:"
	noteReview   = "시도 %d 리뷰 지적:"
	noteMismatch = "문서 불일치 보고:"
	noteMaxRunes = 2000
)

// runNote는 실행 기록에 남길 메모 하나를 만든다. 머리 줄 아래에 글의 줄을 두 칸 들여 쓰고 빈 줄은 뺀다.
// 기록 파일은 빈 줄로 메모를, `### `로 실행을 나누므로 사람이나 리뷰어가 쓴 글이 그 경계를 만들지 못하게 한다.
// 2000자를 넘으면 2000자까지 남기고 끝에 …를 붙인다.
// 비밀값은 줄로 나누기 전에 가린다. 들여 쓴 여러 줄 값과 자르는 자리에 걸린 값은 record의 가림이 찾을 수 없다.
func (d Deps) runNote(head, text string) string {
	var b strings.Builder
	b.WriteString(head)
	for _, line := range strings.Split(d.redact(text), "\n") {
		if line = strings.TrimRight(line, " \t\r"); strings.TrimSpace(line) != "" {
			b.WriteString("\n  " + line)
		}
	}
	return clipNote(b.String())
}

// clipNote는 noteMaxRunes를 넘는 글을 거기까지 남기고 끝에 …를 붙인다. 비밀값을 가린 글에만 쓴다.
func clipNote(s string) string {
	if r := []rune(s); len(r) > noteMaxRunes {
		return string(r[:noteMaxRunes]) + "…"
	}
	return s
}

func (d Deps) record(ctx context.Context, task core.Task, outcome string, attempts int, url string, notes []string) {
	if d.Memory == nil {
		return
	}
	err := d.Memory.Record(ctx, core.RunRecord{
		TaskID: task.ID, Title: task.Title, Outcome: outcome,
		Attempts: attempts, Notes: d.redactAll(notes), URL: url, At: d.Now(),
	})
	if err != nil {
		d.Logf("%s 기억 기록 실패: %v", task.ID, err)
	}
}

// Poll은 먼저 멈춘 실행을 이어 가고, 검토에서 나온 수정 요청을 반영하고, 검토를 오래 기다린 일감을 알린 뒤,
// 준비된 일감을 우선순위 순으로 limit개까지 차례로 처리한다 (limit 0은 제한 없음).
// 접수하지 않은 일감(작업하지 않음·대기)과 이어 가다 끝내지 못한 실행은 개수에 세지 않는다.
// 에이전트가 사용량 한도에 걸리면 그 뒤로 에이전트를 부르는 일(이어 가기, 재작업, 새 일감)은 하지 않고 결말 확인과 검토 알림만 한다.
func Poll(ctx context.Context, d Deps, limit int) (map[string]Result, error) {
	results, err := Resume(ctx, d)
	limited := errors.Is(err, agent.ErrUsageLimit)
	if err != nil && !limited {
		return nil, err
	}
	if err := Settle(ctx, d); err != nil {
		return results, err
	}
	if err := Reverts(ctx, d); err != nil {
		return results, err
	}
	if !limited {
		reworked, err := Rework(ctx, d)
		for id, res := range reworked {
			results[id] = res
		}
		limited = errors.Is(err, agent.ErrUsageLimit)
		if err != nil && !limited {
			return results, err
		}
	}
	if err := Remind(ctx, d); err != nil {
		return results, err
	}
	if err := Conflicts(ctx, d); err != nil {
		return results, err
	}
	if limited {
		return results, nil
	}
	tasks, err := d.Tracker.ListReady(ctx)
	if err != nil {
		return results, err
	}
	sort.SliceStable(tasks, func(i, j int) bool {
		if tasks[i].Priority != tasks[j].Priority {
			return tasks[i].Priority < tasks[j].Priority
		}
		return tasks[i].ID < tasks[j].ID
	})
	started := 0
	for _, res := range results {
		if res.Outcome != "" {
			started++
		}
	}
	// 사람이 검토할 수 있는 양보다 많이 만들면 검토 요청이 쌓여 방치된다. 쌓인 만큼 새 일감을 미룬다.
	waiting := 0
	if d.MaxInReview > 0 && len(tasks) > 0 {
		inReview, err := d.Tracker.ListReview(ctx)
		if err != nil {
			return results, err
		}
		waiting = len(inReview)
	}
	for _, task := range tasks {
		if limit > 0 && started >= limit {
			break
		}
		if d.MaxInReview > 0 && waiting >= d.MaxInReview {
			d.Logf("검토를 기다리는 일감이 %d개라 새 일감을 시작하지 않습니다 (상한 %d)", waiting, d.MaxInReview)
			break
		}
		if full, err := d.dailyLimitReached("새 일감"); err != nil {
			return results, err
		} else if full {
			break
		}
		if low, err := d.diskLow(ctx, "새 일감"); err != nil {
			return results, err
		} else if low {
			break
		}
		res, err := Run(ctx, d, task.ID)
		results[task.ID] = res
		if errors.Is(err, agent.ErrUsageLimit) {
			break
		}
		if err != nil {
			d.Logf("%s 실패: %v", task.ID, err)
		}
		if res.Outcome != core.OutcomeSkipped && res.Outcome != core.OutcomeWaiting {
			started++
		}
		if res.Outcome == core.OutcomePublished {
			waiting++
		}
	}
	return results, nil
}

// deleteMarked는 에이전트 답의 삭제 표시(DeleteMarker)가 가리키는 파일을 작업 폴더에서 지운다.
// 지우지 않은 줄이 있으면 다음 시도의 지시에 넣을 글을 돌려주고, 없으면 빈 문자열이다.
func (d Deps) deleteMarked(taskID string, ws *workspace.Workspace, answer string) string {
	var refused []string
	for _, p := range Deletes(answer) {
		if err := ws.Delete(p); err != nil {
			d.Logf("%s 삭제 표시 `%s`를 지우지 않음: %v", taskID, p, err)
			refused = append(refused, fmt.Sprintf("- `%s`: %v", p, err))
		}
	}
	if len(refused) == 0 {
		return ""
	}
	return "지난 답의 `" + DeleteMarker + "` 줄 가운데 다음은 지우지 않았다. 지울 수 있는 것은 이 저장소 안의 일반 파일뿐이다.\n" + strings.Join(refused, "\n")
}
