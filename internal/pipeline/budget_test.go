package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"testing"
	"time"

	"software-factory/internal/agent"
	"software-factory/internal/core"
)

// 에이전트가 자기 상한으로 끝나면 사람에게 넘기고 그 단계의 비용을 남긴다.
func TestRun_BudgetErrorEscalates(t *testing.T) {
	t.Parallel()
	d, _ := setup(t, ready("T-1"))
	d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
		return `{"subtype":"error_max_budget_usd","is_error":true,"total_cost_usd":0.0844,"num_turns":3}`,
			&agent.BudgetError{Subtype: agent.SubtypeMaxBudget}
	})
	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || res.Detail != "에이전트가 자기 상한(error_max_budget_usd)에 닿아 멈췄습니다." {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if cost, err := d.Journal.RunCost(1); err != nil || cost != 84400 {
		t.Errorf("비용 = %d, 오류 = %v", cost, err)
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != core.CauseBudget {
		t.Errorf("원인 = %+v, 오류 = %v", st.Causes, err)
	}
}

// 실행의 비용 합이 상한에 닿으면 다음 시도를 하지 않는다.
func TestRun_StopsAtMaxCost(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.MaxCostMicros = 1_000_000
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		return `{"result":"done","total_cost_usd":0.6,"num_turns":2}`, os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("x\n"), 0o644)
	})
	res, err := Run(context.Background(), d, "T-1")
	want := "이번 실행의 에이전트 비용 $1.20이 상한 $1.00에 닿아 다음 시도를 하지 않았습니다."
	if err != nil || res.Outcome != core.OutcomeEscalated || res.Attempts != 2 || len(f.prompts) != 2 || res.Detail != want {
		t.Fatalf("결과 = %+v, 오류 = %v, 에이전트 호출 %d회", res, err, len(f.prompts))
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != core.CauseBudget {
		t.Errorf("원인 = %+v, 오류 = %v", st.Causes, err)
	}
}

// 비용 합이 상한과 같아도 닿은 것으로 보고 다음 시도를 하지 않는다.
func TestRun_StopsAtMaxCostExactly(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.MaxCostMicros = 1_000_000
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		return `{"result":"done","total_cost_usd":0.5,"num_turns":1}`, os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("x\n"), 0o644)
	})
	res, err := Run(context.Background(), d, "T-1")
	want := "이번 실행의 에이전트 비용 $1.00이 상한 $1.00에 닿아 다음 시도를 하지 않았습니다."
	if err != nil || res.Attempts != 2 || len(f.prompts) != 2 || res.Detail != want {
		t.Fatalf("결과 = %+v, 오류 = %v, 에이전트 호출 %d회", res, err, len(f.prompts))
	}
}
