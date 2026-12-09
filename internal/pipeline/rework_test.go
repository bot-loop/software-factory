package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

func TestRework_AppliesRequestedChangesOnSameBranch(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		path := filepath.Join(dir, "hello.txt")
		if len(f.prompts) == 1 {
			return "", os.WriteFile(path, []byte("ok\n"), 0o644)
		}
		if got, err := os.ReadFile(path); err != nil || string(got) != "ok\n" {
			t.Errorf("재작업이 올려 둔 브랜치에서 시작하지 않음: %q %v", got, err)
		}
		return "", os.WriteFile(path, []byte("ok ok\n"), 0o644)
	})
	ctx := context.Background()
	if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	if results, err := Poll(ctx, d, 0); err != nil || len(results) != 0 {
		t.Fatalf("수정 요청이 없는데 처리함: %+v %v", results, err)
	}

	f.feedback = []core.Feedback{{Author: "me", Body: "두 번 적어 주세요<!-- 숨김 -->", Path: "hello.txt", Line: 1}}
	results, err := Poll(ctx, d, 0)
	if err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("재작업 = %+v, 오류 = %v", results, err)
	}
	if got := git(t, f.origin, "show", "factory/T-1:hello.txt"); got != "ok ok" {
		t.Errorf("원격 브랜치의 hello.txt = %q", got)
	}
	if subject := git(t, f.origin, "log", "-1", "--format=%s", "factory/T-1"); !strings.HasSuffix(subject, "(수정 요청 반영)") {
		t.Errorf("재작업 커밋 제목 = %q", subject)
	}
	if got := git(t, f.origin, "rev-list", "--count", "main..factory/T-1"); got != "2" {
		t.Errorf("브랜치 커밋 수 = %s (기존 커밋 위에 하나 더여야 함)", got)
	}
	p := f.prompts[1]
	if !strings.Contains(p, "me (hello.txt:1): 두 번 적어 주세요") || strings.Contains(p, "숨김") {
		t.Errorf("재작업 지시:\n%s", p)
	}
	c := f.tracker.comments["T-1"]
	if len(c) != 2 || !strings.HasPrefix(c[1], noteReworked) || f.tracker.tasks["T-1"].Status != core.StatusReview {
		t.Errorf("코멘트 = %v, 상태 = %s", c, f.tracker.tasks["T-1"].Status)
	}
	if last := f.asked[len(f.asked)-1]; last.IsZero() {
		t.Error("첫 실행 뒤인데 since가 비어 있음")
	}
}

func TestRework_NoChangeLeavesBranchAlone(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n", "ok\n")
	ctx := context.Background()
	if _, err := Run(ctx, d, "T-1"); err != nil {
		t.Fatal(err)
	}
	before := git(t, f.origin, "rev-parse", "factory/T-1")
	f.feedback = []core.Feedback{{Author: "me", Body: "다시 봐 주세요"}}

	results, err := Rework(ctx, d)
	if err != nil || results["T-1"].Outcome != core.OutcomeNoChange {
		t.Fatalf("결과 = %+v, 오류 = %v", results, err)
	}
	if after := git(t, f.origin, "rev-parse", "factory/T-1"); after != before {
		t.Error("바뀐 것이 없는데 브랜치가 움직임")
	}
}

func TestScout_FailedCheckBecomesOneDraftTask(t *testing.T) {
	d, f := setup(t)
	cfg := "verify:\n  - \"true\"\nchecks:\n  - name: 낡은 파일\n    run: test ! -f stale.txt\n  - name: 설정 있음\n    run: test -f .factory.yaml\n"
	if err := os.WriteFile(filepath.Join(f.origin, ".factory.yaml"), []byte(cfg), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(f.origin, "stale.txt"), []byte("x\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, f.origin, "add", "-A")
	git(t, f.origin, "commit", "--quiet", "-m", "점검 추가")

	results, err := Scout(context.Background(), d)
	if err != nil || len(results) != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", results, err)
	}
	failed, passed := results[0], results[1]
	if failed.Passed || !failed.Created || !passed.Passed || passed.TaskID != "" {
		t.Fatalf("결과 = %+v", results)
	}
	task := f.tracker.tasks[failed.TaskID]
	if task.Status != core.StatusDraft || task.Title != "[점검] 낡은 파일" || SpecProblem(task.Body) != "" {
		t.Errorf("만든 일감 = %+v (완료 조건 문제: %q)", task, SpecProblem(task.Body))
	}
	if len(f.notified) != 1 {
		t.Errorf("알림 = %v", f.notified)
	}

	again, err := Scout(context.Background(), d)
	if err != nil || again[0].Created || again[0].TaskID != failed.TaskID || len(f.notified) != 1 {
		t.Errorf("같은 점검으로 일감을 또 만들었거나 또 알림: %+v %v, 알림 %d개", again, err, len(f.notified))
	}
}

// laggy는 방금 만든 일감을 목록에 내주지 않는 일감 창구다. 물을 때마다 새로 만든다.
type laggy struct {
	*memTracker
	created int
}

func (l *laggy) Create(context.Context, string, string) (string, bool, error) {
	l.created++
	return "N-" + strconv.Itoa(l.created), true, nil
}

func TestScout_DoesNotCreateTwiceWhenTrackerLags(t *testing.T) {
	d, f := setup(t)
	commitConfig(t, f.origin, "verify:\n  - \"true\"\nchecks:\n  - {name: 라이선스, run: test -f LICENSE}\n", "")
	tracker := &laggy{memTracker: f.tracker}
	d.Tracker = tracker

	first, err := Scout(context.Background(), d)
	if err != nil || len(first) != 1 || !first[0].Created || first[0].TaskID != "N-1" {
		t.Fatalf("첫 점검 = %+v, 오류 = %v", first, err)
	}
	again, err := Scout(context.Background(), d)
	if err != nil || again[0].Created || again[0].TaskID != "N-1" || tracker.created != 1 {
		t.Fatalf("바로 다시 = %+v, 만든 수 = %d, 오류 = %v", again, tracker.created, err)
	}

	later := d.Now().Add(checkGrace)
	d.Now = func() time.Time { return later }
	if _, err := Scout(context.Background(), d); err != nil || tracker.created != 2 {
		t.Fatalf("시간이 지난 뒤에는 창구에 다시 물어야 함: 만든 수 = %d, 오류 = %v", tracker.created, err)
	}
}
