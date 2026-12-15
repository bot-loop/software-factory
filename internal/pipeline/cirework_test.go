package pipeline

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"software-factory/internal/agent"
	"software-factory/internal/core"
)

// ciFakes는 결과물 창구에 CI 결과를 더한다. head와 failed를 바꿔 가며 check 상태를 흉내 낸다.
type ciFakes struct {
	*fakes
	head   string
	failed []core.Feedback
}

func (c *ciFakes) FailedChecks(context.Context, string) (string, []core.Feedback, error) {
	return c.head, c.failed, nil
}

// ciSetup은 T-1을 한 번 올린 뒤 결과물 창구를 CI를 읽는 것으로 바꾼다. 에이전트는 부를 때마다 hello.txt를 다르게 쓴다.
func ciSetup(t *testing.T, maxCI int) (Deps, *ciFakes) {
	t.Helper()
	d, f := setup(t, ready("T-1"))
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte(strings.Repeat("ok", len(f.prompts))+"\n"), 0o644)
	})
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	c := &ciFakes{fakes: f, head: "sha1", failed: []core.Feedback{{Author: "CI test", Body: "2 failed\nTestX"}}}
	d.Publisher = c
	d.MaxCIReworks = maxCI
	return d, c
}

func TestRework_StartsOnFailedChecks(t *testing.T) {
	t.Parallel()
	d, c := ciSetup(t, 2)
	results, err := Rework(context.Background(), d)
	if err != nil || results["T-1"].Outcome != core.OutcomePublished || len(c.prompts) != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v, 에이전트 호출 %d회", results, err, len(c.prompts))
	}
	if !strings.Contains(c.prompts[1], "CI test: 2 failed") {
		t.Errorf("재작업 지시:\n%s", c.prompts[1])
	}
	if handled, total, err := d.Journal.CIReworks("T-1", "sha1"); err != nil || !handled || total != 1 {
		t.Errorf("CI 재작업 = %v %d, 오류 = %v", handled, total, err)
	}

	// 사람의 수정 요청이 있으면 그것만 반영한다.
	c.head = "sha2"
	c.feedback = []core.Feedback{{Author: "me", Body: "이름을 바꿔 주세요"}}
	if results, err := Rework(context.Background(), d); err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", results, err)
	}
	if p := c.prompts[2]; !strings.Contains(p, "이름을 바꿔 주세요") || strings.Contains(p, "CI test") {
		t.Errorf("사람 요청 회차 지시:\n%s", p)
	}
	if handled, _, err := d.Journal.CIReworks("T-1", "sha2"); err != nil || handled {
		t.Errorf("사람 요청 회차를 CI 재작업으로 적음: %v %v", handled, err)
	}
}

// 같은 head 커밋의 check 실패로는 한 번만 재작업한다.
func TestRework_SameHeadOnce(t *testing.T) {
	t.Parallel()
	d, c := ciSetup(t, 3)
	for i := 0; i < 2; i++ {
		if _, err := Rework(context.Background(), d); err != nil {
			t.Fatal(err)
		}
	}
	if len(c.prompts) != 2 {
		t.Errorf("에이전트 호출 %d회, 기대 2회(첫 실행과 재작업 한 번)", len(c.prompts))
	}
}

// 상한에 닿으면 재작업하지 않고 head 커밋마다 한 번 알린다.
func TestRework_CILimitNotifiesOnce(t *testing.T) {
	t.Parallel()
	d, c := ciSetup(t, 1)
	if _, err := Rework(context.Background(), d); err != nil {
		t.Fatal(err)
	}
	c.head = "sha2"
	before := len(c.notified)
	for i := 0; i < 2; i++ {
		if results, err := Rework(context.Background(), d); err != nil || len(results) != 0 {
			t.Fatalf("상한인데 재작업함: %+v %v", results, err)
		}
	}
	want := "[CI 재작업 상한] T-1 hello 추가\ncheck 실패가 남았지만 CI 재작업 상한 1회에 닿았습니다: factory/T-1"
	if got := c.notified[before:]; len(got) != 1 || got[0] != want {
		t.Errorf("알림 = %q", got)
	}
	c.head = "sha3"
	if _, err := Rework(context.Background(), d); err != nil || len(c.notified) != before+2 {
		t.Errorf("새 head에 다시 알리지 않음: %q %v", c.notified[before:], err)
	}
}

// 상한을 적지 않으면 check를 보지 않는다.
func TestRework_CIOffByDefault(t *testing.T) {
	t.Parallel()
	d, c := ciSetup(t, 0)
	if results, err := Rework(context.Background(), d); err != nil || len(results) != 0 || len(c.prompts) != 1 {
		t.Errorf("결과 = %+v, 오류 = %v, 에이전트 호출 %d회", results, err, len(c.prompts))
	}
}

// CI 재작업이 사용량 한도로 멈추면(interrupted) 처리한 것으로 세지 않고 다음에 같은 head로 다시 한다.
func TestRework_CIReworkInterruptedRunsAgain(t *testing.T) {
	t.Parallel()
	d, c := ciSetup(t, 2)
	next := d.Agent
	d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
		return "", &agent.LimitError{Line: "You've hit your session limit"}
	})
	if results, err := Rework(context.Background(), d); !errors.Is(err, agent.ErrUsageLimit) || results["T-1"].Outcome != core.OutcomeInterrupted {
		t.Fatalf("결과 = %+v, 오류 = %v", results, err)
	}
	d.Agent = next
	if results, err := Rework(context.Background(), d); err != nil || results["T-1"].Outcome != core.OutcomePublished || len(c.prompts) != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v, 에이전트 호출 %d회", results, err, len(c.prompts))
	}
}
