package agent

import (
	"context"
	"errors"
	"testing"

	"software-factory/internal/runner"
)

const budgetOut = `{"type":"result","subtype":"error_max_budget_usd","is_error":true,"total_cost_usd":0.0844,"num_turns":3,"errors":["Reached maximum budget ($0.01)"]}`

// result가 없어도 오류 결과면 비용, 턴 수, subtype을 읽는다. 답은 출력 그대로다.
func TestParse_ErrorResult(t *testing.T) {
	want := Result{Text: budgetOut, CostMicros: 84400, Turns: 3, Subtype: SubtypeMaxBudget}
	if got := Parse(budgetOut); got != want {
		t.Errorf("%+v, 기대 %+v", got, want)
	}
	if got := Parse(`{"is_error":false,"total_cost_usd":1}`); got.CostMicros != 0 {
		t.Errorf("오류가 아닌데 비용을 읽음: %+v", got)
	}
	if got := Parse(`{"result":"끝","subtype":"success"}`); got.Subtype != "success" {
		t.Errorf("subtype = %q", got.Subtype)
	}
}

// 자기 상한으로 끝난 명령은 ErrBudget이다. 사용량 한도 패턴이 먼저다.
func TestCommand_BudgetError(t *testing.T) {
	for script, want := range map[string]string{
		"printf '%s\\n' '" + budgetOut + "'; exit 1":                          SubtypeMaxBudget,
		`echo '{"subtype":"error_max_turns","is_error":true}'; exit 1`:        SubtypeMaxTurns,
		`echo '{"subtype":"error_during_execution","is_error":true}'; exit 1`: "",
	} {
		_, err := Command{Argv: []string{"sh", "-c", script}, Runner: runner.Host{}}.Run(context.Background(), t.TempDir(), "")
		var be *BudgetError
		if err == nil || errors.Is(err, ErrBudget) != (want != "") || (want != "" && (!errors.As(err, &be) || be.Subtype != want)) {
			t.Errorf("%s: 오류 = %v", script, err)
		}
	}
}
