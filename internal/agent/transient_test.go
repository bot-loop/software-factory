package agent

import (
	"context"
	"testing"
	"time"

	"software-factory/internal/runner"
)

// 일시 오류 패턴은 표준 오류 같은 JSON 아닌 줄과 오류 결과의 subtype·errors에만 맞춘다. 답 글(result)에 든 낱말로는 다시 부르지 않는다.
func TestCommand_TransientOnlyFromErrorFields(t *testing.T) {
	cases := []struct {
		name, line string
		calls      int
	}{
		{"답 글의 낱말", `{"subtype":"error_during_execution","is_error":true,"result":"Refactored the overloaded constructors but tool failed"}`, 1},
		{"오류 아닌 결과의 답 글", `{"subtype":"success","is_error":false,"result":"socket hang up handling added"}`, 1},
		{"오류 결과의 errors", `{"subtype":"error_during_execution","is_error":true,"result":"x","errors":["API Error: 529 Overloaded"]}`, 2},
		{"JSON 아닌 줄", `API Error: 503 upstream`, 2},
	}
	for _, c := range cases {
		argv, calls := failing(t, 1, c.line)
		cmd := Command{Argv: argv, Runner: runner.Host{}, Retries: 2, TransientPatterns: transient(),
			Sleep: func(context.Context, time.Duration) error { return nil }}
		if _, err := cmd.Run(context.Background(), t.TempDir(), ""); calls() != c.calls {
			t.Errorf("%s: 호출 %d회, 기대 %d회, 오류 = %v", c.name, calls(), c.calls, err)
		}
	}
}
