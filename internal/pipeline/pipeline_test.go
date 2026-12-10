package pipeline

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
	"software-factory/internal/journal"
	"software-factory/internal/runner"
)

const goodBody = "설명\n\n## 완료 조건\n\n- hello.txt 파일이 있다\n"

type memTracker struct {
	tasks    map[string]*core.Task
	comments map[string][]string
}

func (m *memTracker) ListReady(context.Context) ([]core.Task, error) {
	var out []core.Task
	for _, t := range m.tasks {
		if t.Status == core.StatusReady {
			out = append(out, *t)
		}
	}
	return out, nil
}

func (m *memTracker) ListReview(context.Context) ([]core.Task, error) {
	var out []core.Task
	for _, t := range m.tasks {
		if t.Status == core.StatusReview {
			out = append(out, *t)
		}
	}
	return out, nil
}

func (m *memTracker) Create(_ context.Context, title, body string) (string, bool, error) {
	for _, t := range m.tasks {
		if t.Title == title && t.Status != core.StatusDone {
			return t.ID, false, nil
		}
	}
	id := fmt.Sprintf("CHK-%d", len(m.tasks)+1)
	m.tasks[id] = &core.Task{ID: id, Title: title, Body: body, Status: core.StatusDraft}
	return id, true, nil
}

func (m *memTracker) Get(_ context.Context, id string) (core.Task, error) {
	t, ok := m.tasks[id]
	if !ok {
		return core.Task{}, fmt.Errorf("일감 %s 없음", id)
	}
	return *t, nil
}

func (m *memTracker) SetStatus(_ context.Context, id string, s core.Status) error {
	m.tasks[id].Status = s
	return nil
}

func (m *memTracker) Comment(_ context.Context, id, body string) error {
	m.comments[id] = append(m.comments[id], body)
	return nil
}

type memReporter map[string]string

func (m memReporter) FirstTime(id, reason string) (bool, error) {
	if m[id] == reason {
		return false, nil
	}
	m[id] = reason
	return true, nil
}

type fakes struct {
	tracker  *memTracker
	opened   []core.ChangeRequest
	notified []string
	records  []core.RunRecord
	prompts  []string
	origin   string
	openErr  error // 있으면 다음 Open 한 번이 이 오류로 실패한다
	feedback []core.Feedback
	settled  map[string]string // 브랜치 → 검토 요청의 결말
	heads    map[string]string // 브랜치 → 병합 시점 head SHA
	asked    []time.Time       // ChangesRequested가 받은 since
	dropped  []string          // Context가 상한 때문에 뺐다고 알릴 페이지
}

func (f *fakes) ChangesRequested(_ context.Context, _, _ string, since time.Time) ([]core.Feedback, error) {
	f.asked = append(f.asked, since)
	out := f.feedback
	f.feedback = nil
	return out, nil
}

func (f *fakes) Open(_ context.Context, cr core.ChangeRequest) (string, error) {
	if err := f.openErr; err != nil {
		f.openErr = nil
		return "", err
	}
	f.opened = append(f.opened, cr)
	return "cr://" + cr.Branch, nil
}

func (f *fakes) Notify(_ context.Context, msg string) error {
	f.notified = append(f.notified, msg)
	return nil
}

func (f *fakes) Context(context.Context, core.Task) (string, []string, []string, error) {
	return "기억: 줄 끝은 LF", nil, f.dropped, nil
}

func (f *fakes) Record(_ context.Context, r core.RunRecord) error {
	f.records = append(f.records, r)
	return nil
}

func git(t *testing.T, dir string, args ...string) string {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git %v: %v: %s", args, err, out)
	}
	return strings.TrimSpace(string(out))
}

// setup은 검증 명령이 "hello.txt가 있고 내용이 ok"인 대상 레포와 대역을 만든다.
func setup(t *testing.T, tasks ...core.Task) (Deps, *fakes) {
	t.Helper()
	t.Setenv("GIT_CONFIG_GLOBAL", os.DevNull)
	t.Setenv("GIT_CONFIG_SYSTEM", os.DevNull)
	for _, kv := range []string{"GIT_AUTHOR_NAME=t", "GIT_AUTHOR_EMAIL=t@example.com", "GIT_COMMITTER_NAME=t", "GIT_COMMITTER_EMAIL=t@example.com"} {
		k, v, _ := strings.Cut(kv, "=")
		t.Setenv(k, v)
	}
	origin := filepath.Join(t.TempDir(), "origin")
	if err := os.MkdirAll(origin, 0o755); err != nil {
		t.Fatal(err)
	}
	git(t, origin, "init", "--quiet", "-b", "main")
	cfg := "verify:\n  - test -f hello.txt\n  - grep -q ok hello.txt\n"
	if err := os.WriteFile(filepath.Join(origin, ".factory.yaml"), []byte(cfg), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, origin, "add", "-A")
	git(t, origin, "commit", "--quiet", "-m", "init")

	f := &fakes{tracker: &memTracker{tasks: map[string]*core.Task{}, comments: map[string][]string{}}, origin: origin}
	for i := range tasks {
		task := tasks[i]
		f.tracker.tasks[task.ID] = &task
	}
	j, err := journal.Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = j.Close() })
	d := Deps{
		Journal: j, Runner: runner.Host{},
		Tracker: f.tracker, Publisher: f, Notifier: f, Memory: f, Reported: memReporter{},
		RepoURL: origin, Base: "main", WorkRoot: filepath.Join(t.TempDir(), "work"), MaxAttempts: 3,
		Now:  func() time.Time { return time.Date(2026, 12, 8, 9, 0, 0, 0, time.UTC) },
		Logf: t.Logf,
	}
	return d, f
}

// writer는 시도마다 정해 둔 내용을 hello.txt에 쓰는 에이전트다. 빈 문자열이면 아무것도 쓰지 않는다.
func writer(f *fakes, contents ...string) core.Agent {
	return core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		n := len(f.prompts)
		f.prompts = append(f.prompts, prompt)
		if contents[n] == "" {
			return "", nil
		}
		return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte(contents[n]), 0o644)
	})
}

func ready(id string) core.Task {
	return core.Task{ID: id, Title: "hello 추가", Body: goodBody, Status: core.StatusReady, Milestone: "v1"}
}

func TestRun_PublishesAfterVerifyPasses(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil {
		t.Fatal(err)
	}
	if res.Outcome != core.OutcomePublished || res.Attempts != 1 || res.URL != "cr://factory/T-1" {
		t.Fatalf("결과 = %+v", res)
	}
	if got := f.tracker.tasks["T-1"].Status; got != core.StatusReview {
		t.Errorf("상태 = %s, review여야 함", got)
	}
	if got := git(t, f.origin, "show", "factory/T-1:hello.txt"); got != "ok" {
		t.Errorf("원격 브랜치의 hello.txt = %q", got)
	}
	if msg := git(t, f.origin, "log", "-1", "--format=%B", "factory/T-1"); !strings.Contains(msg, "Task: T-1") {
		t.Errorf("커밋 메시지에 일감 ID가 없음: %q", msg)
	}
	if len(f.opened) != 1 || f.opened[0].Milestone != "v1" || f.opened[0].Base != "main" {
		t.Errorf("검토 요청 = %+v", f.opened)
	}
	if !strings.Contains(f.prompts[0], "기억: 줄 끝은 LF") {
		t.Error("구현 지시에 기억의 문맥이 없음")
	}
	if len(f.records) != 1 || f.records[0].Outcome != core.OutcomePublished {
		t.Errorf("기억 기록 = %+v", f.records)
	}
}

// 문맥 상한 때문에 지시에 들어가지 못한 페이지는 실행 로그에 이름을 남긴다.
func TestRun_LogsPagesDroppedFromContext(t *testing.T) {
	d, f := setup(t, ready("T-1"), ready("T-2"))
	d.Agent = writer(f, "ok\n", "ok\n")
	var logged []string
	d.Logf = func(format string, args ...any) { logged = append(logged, fmt.Sprintf(format, args...)) }
	about := func() []string {
		var out []string
		for _, line := range logged {
			if strings.Contains(line, "memory.max_bytes") {
				out = append(out, line)
			}
		}
		return out
	}

	if _, err := Run(context.Background(), d, "T-1"); err != nil {
		t.Fatal(err)
	}
	if got := about(); len(got) != 0 {
		t.Errorf("빠진 페이지가 없는데 알림: %q", got)
	}
	f.dropped = []string{"배포 절차.md", "runs/T-2.md"}
	if _, err := Run(context.Background(), d, "T-2"); err != nil {
		t.Fatal(err)
	}
	if got := about(); len(got) != 1 || !strings.HasPrefix(got[0], "T-2 ") || !strings.HasSuffix(got[0], ": 배포 절차.md, runs/T-2.md") {
		t.Errorf("로그 = %q", got)
	}
}

func TestRun_RetriesWithVerifyFeedback(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "bad\n", "ok\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil {
		t.Fatal(err)
	}
	if res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v", res)
	}
	if !strings.Contains(f.prompts[1], "grep -q ok hello.txt") {
		t.Errorf("두 번째 지시에 실패한 검증 명령이 없음:\n%s", f.prompts[1])
	}
}

func TestRun_EscalatesAfterMaxAttempts(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "bad\n", "bad\n", "bad\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil {
		t.Fatal(err)
	}
	if res.Outcome != core.OutcomeEscalated || res.Attempts != 3 {
		t.Fatalf("결과 = %+v", res)
	}
	if len(f.opened) != 0 {
		t.Error("통과하지 못했는데 검토 요청을 열었음")
	}
	if out, err := exec.Command("git", "-C", f.origin, "rev-parse", "--verify", "--quiet", "factory/T-1").Output(); err == nil {
		t.Errorf("통과하지 못했는데 브랜치를 올렸음: %s", out)
	}
	if len(f.notified) != 1 || !strings.Contains(f.notified[0], "사람 확인 필요") {
		t.Errorf("알림 = %v", f.notified)
	}
}

func TestRun_ReviewRequestsChangesThenApproves(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n", "ok ok\n")
	answers := []string{
		`살펴봤습니다. {"verdict":"request_changes","issues":["ok를 두 번 적어야 함"]}`,
		`{"verdict":"approve","issues":[]}`,
	}
	reviews := 0
	d.Reviewer = core.AgentFunc(func(_ context.Context, _, prompt string) (string, error) {
		if !strings.Contains(prompt, "+ok") {
			t.Errorf("리뷰 지시에 diff가 없음")
		}
		reviews++
		return answers[reviews-1], nil
	})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil {
		t.Fatal(err)
	}
	if res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v", res)
	}
	if !strings.Contains(f.prompts[1], "ok를 두 번 적어야 함") {
		t.Error("두 번째 지시에 리뷰 지적이 없음")
	}
}

func TestRun_UnreadableReviewFailsInsteadOfPassing(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	d.Reviewer = core.AgentFunc(func(context.Context, string, string) (string, error) { return "좋아 보입니다", nil })

	res, err := Run(context.Background(), d, "T-1")
	if err == nil || res.Outcome != core.OutcomeFailed {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if len(f.opened) != 0 {
		t.Error("판정을 읽지 못했는데 검토 요청을 열었음")
	}
	if c := f.tracker.comments["T-1"]; len(c) != 1 || !strings.HasPrefix(c[0], "실패") {
		t.Errorf("코멘트 = %v", c)
	}
}

func TestRun_SkipsTaskWithoutCriteriaAndReportsOnce(t *testing.T) {
	task := ready("T-1")
	task.Body = "완료 조건 없이 설명만"
	d, f := setup(t, task)
	d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
		return "", errors.New("에이전트를 부르면 안 됨")
	})

	for range 2 {
		res, err := Run(context.Background(), d, "T-1")
		if err != nil || res.Outcome != core.OutcomeSkipped {
			t.Fatalf("결과 = %+v, 오류 = %v", res, err)
		}
	}
	if got := f.tracker.tasks["T-1"].Status; got != core.StatusReady {
		t.Errorf("상태 = %s, ready 그대로여야 함", got)
	}
	if len(f.tracker.comments["T-1"]) != 1 || len(f.notified) != 1 {
		t.Errorf("두 번 돌렸는데 코멘트 %d개, 알림 %d개", len(f.tracker.comments["T-1"]), len(f.notified))
	}
}

func TestRun_WaitsForBlockers(t *testing.T) {
	blocked := ready("T-2")
	blocked.BlockedBy = []string{"T-1"}
	blocker := ready("T-1")
	blocker.Status = core.StatusReview
	d, f := setup(t, blocker, blocked)
	d.Agent = writer(f, "ok\n")

	res, err := Run(context.Background(), d, "T-2")
	if err != nil || res.Outcome != core.OutcomeWaiting {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if len(f.notified) != 0 {
		t.Error("대기는 알리지 않아야 함")
	}

	f.tracker.tasks["T-1"].Status = core.StatusDone
	res, err = Run(context.Background(), d, "T-2")
	if err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("선행 일감이 끝난 뒤 결과 = %+v, 오류 = %v", res, err)
	}
}

func TestRun_NoChange(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeNoChange {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}

func TestRun_EscalatesWhenRepoHasNoConfig(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	git(t, f.origin, "rm", "--quiet", ".factory.yaml")
	git(t, f.origin, "commit", "--quiet", "-m", "설정 삭제")
	d.Agent = writer(f, "ok\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || len(f.prompts) != 0 {
		t.Fatalf("결과 = %+v, 오류 = %v, 에이전트 호출 %d회", res, err, len(f.prompts))
	}
}

func TestPoll_OrdersByPriorityAndCountsOnlyAccepted(t *testing.T) {
	low, high, bad := ready("T-1"), ready("T-2"), ready("T-0")
	low.Priority, high.Priority, bad.Priority = 4, 2, 1
	bad.Body = "완료 조건 없음"
	d, f := setup(t, low, high, bad)
	d.Agent = writer(f, "ok\n", "ok\n")

	results, err := Poll(context.Background(), d, 1)
	if err != nil {
		t.Fatal(err)
	}
	if results["T-0"].Outcome != core.OutcomeSkipped || results["T-2"].Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v", results)
	}
	if _, started := results["T-1"]; started {
		t.Error("한도 1인데 우선순위 낮은 T-1까지 시작함")
	}
}

// 검토를 기다리는 일감이 상한만큼 쌓이면 새 일감을 시작하지 않는다. 방금 올린 것도 센다.
func TestPoll_StopsWhenReviewQueueIsFull(t *testing.T) {
	waiting := ready("T-0")
	waiting.Status = core.StatusReview
	d, f := setup(t, waiting, ready("T-1"), ready("T-2"))
	d.MaxInReview = 2
	d.Agent = writer(f, "ok\n", "ok\n")

	results, err := Poll(context.Background(), d, 0)
	if err != nil {
		t.Fatal(err)
	}
	if results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("자리가 하나 남았는데 T-1을 올리지 않음: %+v", results)
	}
	if _, started := results["T-2"]; started {
		t.Error("검토 대기가 상한인데 T-2를 시작함")
	}
}

func (f *fakes) Settled(_ context.Context, branch string) (string, string, error) {
	return f.settled[branch], f.heads[branch], nil
}

// poll은 올린 검토 요청이 병합됐는지 닫혔는지 저널에 적는다. 아직 열려 있는 것은 그대로 둔다.
func TestPoll_RecordsHowReviewsEnded(t *testing.T) {
	d, f := setup(t, ready("T-1"), ready("T-2"), ready("T-3"))
	d.Agent = writer(f, "ok\n", "ok\n", "ok\n")
	if _, err := Poll(context.Background(), d, 0); err != nil {
		t.Fatal(err)
	}
	f.settled = map[string]string{"factory/T-1": core.ReviewMerged, "factory/T-2": core.ReviewClosed}

	if _, err := Poll(context.Background(), d, 0); err != nil {
		t.Fatal(err)
	}
	st, err := d.Journal.Stats(time.Time{})
	if err != nil || st.Merged != 1 || st.ClosedUnmerged != 1 || st.InReview != 1 {
		t.Errorf("집계 = %+v, 오류 = %v", st, err)
	}
	if left, err := d.Journal.Unsettled(); err != nil || len(left) != 1 || left[0] != "T-3" {
		t.Errorf("결말을 적지 않은 일감 = %v, 오류 = %v", left, err)
	}
}

// poll은 병합을 확인한 때를 저널에 적는다. 요약은 올린 때가 아니라 그때로 기간 안의 병합을 고른다.
func TestPoll_RecordsWhenMergeWasSeen(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	advance := clock(&d)
	if _, err := Poll(context.Background(), d, 0); err != nil {
		t.Fatal(err)
	}
	advance(10 * day)
	f.settled = map[string]string{"factory/T-1": core.ReviewMerged}
	if _, err := Poll(context.Background(), d, 0); err != nil {
		t.Fatal(err)
	}

	week, err := d.Journal.Digest(d.Now().Add(-7 * day))
	if err != nil || len(week.Merged) != 1 || week.Merged[0].TaskID != "T-1" || len(week.Published) != 0 || len(week.Waiting) != 0 {
		t.Errorf("지난 7일 = %+v, 오류 = %v", week, err)
	}
	later, err := d.Journal.Digest(d.Now().Add(time.Minute))
	if err != nil || len(later.Merged) != 0 {
		t.Errorf("병합을 확인한 뒤의 기간 = %+v, 오류 = %v", later, err)
	}
}

// 대상 레포 base의 .factory.yaml이 정한 절이 일감에 없으면 상태를 바꾸기 전에 건너뛴다.
func TestRun_SkipsTaskMissingRequiredSection(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	cfg := "verify:\n  - test -f hello.txt\nrequired_sections: [검증]\n"
	if err := os.WriteFile(filepath.Join(f.origin, ".factory.yaml"), []byte(cfg), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, f.origin, "commit", "--quiet", "-am", "필수 절")
	d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
		return "", errors.New("에이전트를 부르면 안 됨")
	})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeSkipped || res.Detail != "설명에 `## 검증` 절이 없습니다." {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := f.tracker.tasks["T-1"].Status; got != core.StatusReady {
		t.Errorf("상태 = %s, ready 그대로여야 함", got)
	}
	if entries, err := os.ReadDir(d.WorkRoot); err != nil || len(entries) != 0 {
		t.Errorf("작업 폴더에 남은 것 = %v, 오류 = %v", entries, err)
	}

	task := ready("T-2")
	task.Body += "\n## 검증\n\n- `go test ./...`\n"
	f.tracker.tasks["T-2"] = &task
	d.Agent = writer(f, "ok\n")
	if res, err := Run(context.Background(), d, "T-2"); err != nil || res.Outcome != core.OutcomePublished {
		t.Errorf("절이 있는 일감 = %+v, 오류 = %v", res, err)
	}
}
