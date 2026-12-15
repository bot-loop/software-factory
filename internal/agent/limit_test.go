package agent

import (
	"context"
	"errors"
	"regexp"
	"strings"
	"testing"
	"time"

	"software-factory/internal/runner"
)

// 에이전트 명령이 0이 아닌 코드로 끝나고 출력의 한 줄이 한도 패턴에 맞으면 사용량 한도 오류다. 그 줄을 오류에 담는다.
func TestCommand_DetectsUsageLimit(t *testing.T) {
	limit := []*regexp.Regexp{regexp.MustCompile(DefaultLimitPatterns[0])}
	cases := []struct {
		name, script string
		line         string // 한도면 담길 줄. 비어 있으면 한도가 아님
		failed       bool
	}{
		{"세션 한도", `echo 작업 중; echo "You've hit your session limit · resets 2:20pm"; exit 1`, "You've hit your session limit · resets 2:20pm", true},
		{"주간 한도", `echo "You've hit your weekly limit" >&2; exit 1`, "You've hit your weekly limit", true},
		{"다른 오류", `echo boom; exit 1`, "", true},
		{"성공한 출력의 같은 글", `echo "hit your usage limit"`, "", false},
	}
	for _, c := range cases {
		_, err := Command{Argv: []string{"sh", "-c", c.script}, Runner: runner.Host{}, LimitPatterns: limit}.Run(context.Background(), t.TempDir(), "")
		if (err != nil) != c.failed || errors.Is(err, ErrUsageLimit) != (c.line != "") {
			t.Errorf("%s: 오류 = %v", c.name, err)
			continue
		}
		var le *LimitError
		if c.line != "" && (!errors.As(err, &le) || le.Line != c.line) {
			t.Errorf("%s: 한도 줄 = %+v", c.name, le)
		}
	}
}

// claude 2.1.346 `-p --output-format json`이 5시간 한도에 걸렸을 때 낸 출력이다(2026-12-15, 비용·사용량 필드는 줄임).
const fiveHourLimit = `{"type":"result","subtype":"success","is_error":true,"num_turns":1,` +
	`"api_error_status":429,"api_error_type":"rate_limit_error","api_error":"usage_limit_reached",` +
	`"terminal_reason":"api_error","result":"You've hit your 5-hour limit · resets 6:30pm (Asia/Seoul)"}`

func defaultLimits() []*regexp.Regexp {
	var out []*regexp.Regexp
	for _, p := range DefaultLimitPatterns {
		out = append(out, regexp.MustCompile(p))
	}
	return out
}

// JSON 출력은 오류 결과("is_error": true)의 subtype·errors·api_error·api_error_type에만 한도 패턴을 맞춘다.
// 답 글(result)은 에이전트가 쓴 글이라 보지 않는다. 한도는 다시 부르지 않는다.
func TestCommand_UsageLimitFromJSONErrorFields(t *testing.T) {
	cases := []struct {
		name, line string
		limitLine  string // 한도면 담길 글. 비어 있으면 한도가 아님
	}{
		{"5시간 한도의 실제 출력", fiveHourLimit, "usage_limit_reached"},
		{"오류 결과의 errors", `{"subtype":"error_during_execution","is_error":true,"errors":["hit your weekly limit"]}`, "hit your weekly limit"},
		{"오류 아닌 결과의 답 글", `{"type":"result","subtype":"success","is_error":false,"result":"You have hit your usage limit · usage_limit_reached"}`, ""},
		{"오류 결과의 답 글", `{"subtype":"error_during_execution","is_error":true,"result":"hit your session limit, usage_limit_reached"}`, ""},
		{"오류 아닌 결과의 api_error", `{"subtype":"success","is_error":false,"api_error":"usage_limit_reached","result":"x"}`, ""},
		{"한도가 아닌 429", `{"subtype":"success","is_error":true,"api_error_status":429,"api_error_type":"rate_limit_error","api_error":"rate_limited","result":"x"}`, ""},
	}
	for _, c := range cases {
		argv, calls := failing(t, 9, strings.ReplaceAll(c.line, `'`, `'\''`))
		cmd := Command{Argv: argv, Runner: runner.Host{}, LimitPatterns: defaultLimits(), Retries: 2, TransientPatterns: transient(),
			Sleep: func(context.Context, time.Duration) error { return nil }}
		_, err := cmd.Run(context.Background(), t.TempDir(), "")
		if err == nil || errors.Is(err, ErrUsageLimit) != (c.limitLine != "") || calls() != 1 {
			t.Errorf("%s: 오류 = %v, 호출 %d회", c.name, err, calls())
			continue
		}
		var le *LimitError
		if c.limitLine != "" && (!errors.As(err, &le) || le.Line != c.limitLine) {
			t.Errorf("%s: 한도 글 = %+v", c.name, le)
		}
	}
}

// api_error와 api_error_type은 한도 패턴에만 쓴다. 일시 오류 패턴은 전처럼 subtype과 errors만 본다.
func TestCommand_APIErrorFieldsNotTransient(t *testing.T) {
	argv, calls := failing(t, 1, `{"subtype":"success","is_error":true,"api_error_type":"overloaded_error","api_error":"overloaded","result":"x"}`)
	cmd := Command{Argv: argv, Runner: runner.Host{}, LimitPatterns: defaultLimits(), Retries: 2, TransientPatterns: transient(),
		Sleep: func(context.Context, time.Duration) error { return nil }}
	if _, err := cmd.Run(context.Background(), t.TempDir(), ""); err == nil || calls() != 1 {
		t.Errorf("오류 = %v, 호출 %d회", err, calls())
	}
}
