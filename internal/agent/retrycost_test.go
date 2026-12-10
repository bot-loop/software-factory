package agent

import (
	"context"
	"path/filepath"
	"testing"
	"time"

	"software-factory/internal/runner"
)

// sequence는 부를 때마다 outs의 다음 줄을 찍고 마지막 줄만 0으로, 나머지는 1로 끝나는 명령이다.
func sequence(t *testing.T, outs ...string) []string {
	t.Helper()
	count := filepath.Join(t.TempDir(), "n")
	script := `n=$(cat ` + count + ` 2>/dev/null || echo 0); n=$((n+1)); echo $n > ` + count + `; case $n in`
	for i, out := range outs {
		exit := "1"
		if i == len(outs)-1 {
			exit = "0"
		}
		script += ` ` + string(rune('1'+i)) + `) echo '` + out + `'; exit ` + exit + `;;`
	}
	return []string{"sh", "-c", script + ` esac`}
}

// 일시 오류로 다시 부르면 앞 호출의 비용과 턴 수를 마지막 출력에 더한다. 비용 상한이 실제 지출로 센다.
func TestCommand_RetryKeepsEarlierUsage(t *testing.T) {
	failed := `{"subtype":"error_during_execution","is_error":true,"total_cost_usd":0.5,"num_turns":3,"errors":["API Error: 529 Overloaded"]}`
	c := Command{Runner: runner.Host{}, Retries: 2, TransientPatterns: transient(),
		Sleep: func(context.Context, time.Duration) error { return nil }}

	c.Argv = sequence(t, failed, `{"subtype":"success","result":"done <a&b>","total_cost_usd":0.25,"num_turns":2}`)
	out, err := c.Run(context.Background(), t.TempDir(), "")
	if r := Parse(out); err != nil || r.Text != "done <a&b>" || r.CostMicros != 750000 || r.Turns != 5 || r.Subtype != "success" {
		t.Errorf("결과 = %+v, 오류 = %v", r, err)
	}

	// 다시 불러도 끝내 실패하면 실패한 호출들의 합이다.
	c.Argv = sequence(t, failed, failed, failed, "unused")
	out, err = c.Run(context.Background(), t.TempDir(), "")
	if r := Parse(out); err == nil || r.CostMicros != 1500000 || r.Turns != 9 {
		t.Errorf("결과 = %+v, 오류 = %v", r, err)
	}
}
