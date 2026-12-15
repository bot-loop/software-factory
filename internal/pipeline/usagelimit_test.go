package pipeline

import (
	"context"
	"errors"
	"fmt"
	"testing"

	"software-factory/internal/agent"
	"software-factory/internal/core"
)

// 에이전트가 사용량 한도로 끝나면 실행을 interrupted로 닫고 일감을 ready로 되돌린다. 그 poll의 남은 일감은 시작하지 않는다.
func TestPoll_UsageLimitRequeuesTask(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"), ready("T-2"))
	db := costJournal(t, &d)
	calls := 0
	d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
		calls++
		return "", fmt.Errorf("에이전트 명령이 코드 1로 끝났습니다: %w", &agent.LimitError{Line: "You've hit your session limit · resets 2:20pm"})
	})

	for range 2 { // 같은 날 두 번 돌아도 알림은 한 번
		results, err := Poll(context.Background(), d, 0)
		if err != nil {
			t.Fatal(err)
		}
		if res := results["T-1"]; res.Outcome != core.OutcomeInterrupted {
			t.Errorf("T-1 결과 = %+v", res)
		}
		if _, started := results["T-2"]; started {
			t.Errorf("한도에 걸린 뒤 T-2를 시작함: %+v", results)
		}
	}
	if calls != 2 {
		t.Errorf("에이전트를 %d번 부름", calls)
	}
	if got := f.tracker.tasks["T-1"].Status; got != core.StatusReady {
		t.Errorf("T-1 상태 = %s, ready여야 함", got)
	}
	if got := f.tracker.tasks["T-2"].Status; got != core.StatusReady {
		t.Errorf("T-2 상태 = %s", got)
	}
	if len(f.notified) != 1 {
		t.Errorf("알림 %d개: %q", len(f.notified), f.notified)
	}
	rows, err := db.Query(`SELECT outcome, attempts FROM runs`)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = rows.Close() }()
	for rows.Next() {
		var outcome string
		var attempts int
		if err := rows.Scan(&outcome, &attempts); err != nil {
			t.Fatal(err)
		}
		if outcome != core.OutcomeInterrupted || attempts != 0 {
			t.Errorf("실행 = %s, 시도 %d", outcome, attempts)
		}
	}
}

// 한도가 아닌 에이전트 오류는 지금처럼 failed로 닫고 다음 일감을 시작한다.
func TestPoll_OtherAgentErrorsStillFail(t *testing.T) {
	t.Parallel()
	d, _ := setup(t, ready("T-1"), ready("T-2"))
	d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
		return "", errors.New("에이전트 명령이 코드 1로 끝났습니다: boom")
	})
	results, err := Poll(context.Background(), d, 0)
	if err != nil {
		t.Fatal(err)
	}
	for _, id := range []string{"T-1", "T-2"} {
		if res := results[id]; res.Outcome != core.OutcomeFailed {
			t.Errorf("%s 결과 = %+v", id, res)
		}
	}
}
