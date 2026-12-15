package agent

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"testing"
	"time"

	"software-factory/internal/runner"
)

// failing은 부를 때마다 count 파일에 세고, 처음 fails번은 line을 찍고 1로 끝나는 명령이다.
func failing(t *testing.T, fails int, line string) (argv []string, calls func() int) {
	t.Helper()
	count := filepath.Join(t.TempDir(), "n")
	script := `n=$(cat ` + count + ` 2>/dev/null || echo 0); n=$((n+1)); echo $n > ` + count +
		`; if [ $n -le ` + strconv.Itoa(fails) + ` ]; then echo '` + line + `'; exit 1; fi; echo done`
	return []string{"sh", "-c", script}, func() int {
		raw, _ := os.ReadFile(count)
		n, _ := strconv.Atoi(strings.TrimSpace(string(raw))) // 한 번도 안 불렸으면 0
		return n
	}
}

func transient() []*regexp.Regexp {
	var out []*regexp.Regexp
	for _, p := range DefaultTransientPatterns {
		out = append(out, regexp.MustCompile(p))
	}
	return out
}

const overloaded = `API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}`

func TestCommand_RetriesTransientError(t *testing.T) {
	argv, calls := failing(t, 1, overloaded)
	var waited []time.Duration
	var logged []string
	c := Command{Argv: argv, Runner: runner.Host{}, Retries: 2, RetryDelay: time.Minute, TransientPatterns: transient(),
		Sleep: func(_ context.Context, d time.Duration) error { waited = append(waited, d); return nil },
		Logf:  func(format string, args ...any) { logged = append(logged, format) }}
	out, err := c.Run(context.Background(), t.TempDir(), "")
	if err != nil || strings.TrimSpace(out) != "done" || calls() != 2 || len(waited) != 1 || waited[0] != time.Minute || len(logged) != 1 {
		t.Errorf("출력 = %q, 오류 = %v, 호출 %d회, 기다림 %v, 로그 %v", out, err, calls(), waited, logged)
	}
}

func TestCommand_GivesUpAfterRetries(t *testing.T) {
	argv, calls := failing(t, 9, overloaded)
	c := Command{Argv: argv, Runner: runner.Host{}, Retries: 2, TransientPatterns: transient(),
		Sleep: func(context.Context, time.Duration) error { return nil }}
	_, err := c.Run(context.Background(), t.TempDir(), "")
	if err == nil || !strings.Contains(err.Error(), "에이전트 명령이 코드 1로 끝났습니다 (일시 오류로 2번 다시 불렀음): API Error: 529") || calls() != 3 {
		t.Errorf("오류 = %v, 호출 %d회", err, calls())
	}

	// 기다리는 동안 멈추면 그 오류를 돌려준다.
	argv, _ = failing(t, 9, overloaded)
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	c = Command{Argv: argv, Runner: runner.Host{}, Retries: 2, RetryDelay: time.Hour, TransientPatterns: transient()}
	if _, err := c.Run(ctx, t.TempDir(), ""); !errors.Is(err, context.Canceled) {
		t.Errorf("멈춘 뒤 오류 = %v", err)
	}
}

func TestCommand_NoRetryForOtherErrors(t *testing.T) {
	limit := []*regexp.Regexp{regexp.MustCompile(DefaultLimitPatterns[0])}
	for line, want := range map[string]error{
		"boom": nil,
		"Claude: hit your session limit · overloaded":                              ErrUsageLimit,
		`{"subtype":"error_max_turns","is_error":true,"result_note":"overloaded"}`: ErrBudget,
	} {
		argv, calls := failing(t, 9, line)
		c := Command{Argv: argv, Runner: runner.Host{}, Retries: 2, TransientPatterns: transient(), LimitPatterns: limit,
			Sleep: func(context.Context, time.Duration) error { return nil }}
		_, err := c.Run(context.Background(), t.TempDir(), "")
		if err == nil || calls() != 1 || (want != nil && !errors.Is(err, want)) {
			t.Errorf("%s: 오류 = %v, 호출 %d회", line, err, calls())
		}
	}
}
