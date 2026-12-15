package agent

import (
	"context"
	"errors"
	"regexp"
	"testing"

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
