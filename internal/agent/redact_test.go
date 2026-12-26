package agent

import (
	"context"
	"strings"
	"testing"

	"software-factory/internal/runner"
)

// 오류에 싣는 출력은 가린 뒤에 자른다. 먼저 자르면 자르는 자리에 걸린 비밀값의 뒤 조각이 남는다.
func TestRun_ErrorTailIsRedactedBeforeCut(t *testing.T) {
	const secret = "Zq7!Xv9#Kp2$Lm4&Rt6*" // 뒤의 x, y와 겹치는 글자가 없는 가짜 값
	redact := func(s string) string { return strings.ReplaceAll(s, secret, "***") }
	tail := func(s string) string { return s[max(0, len(s)-errTail):] }
	// straddling은 먼저 자르면 비밀값의 뒤 keep바이트가 남는 출력이다
	straddling := func(keep int) string {
		return strings.Repeat("x", 100) + secret + strings.Repeat("y", errTail-keep)
	}
	type row struct{ name, out, want string }
	rows := []row{
		{"상한보다 짧은 글", "실패 " + secret + " 끝", "실패 *** 끝"},
		{"비밀값이 없는 긴 글", " " + strings.Repeat("x", 100) + strings.Repeat("y", errTail) + "\n", strings.Repeat("y", errTail)},
	}
	for name, keep := range map[string]int{"경계가 값의 앞": len(secret) - 1, "경계가 값의 가운데": len(secret) / 2, "경계가 값의 뒤": 1} {
		out := straddling(keep)
		rows = append(rows, row{name, out, tail(redact(out))})
	}
	for _, r := range rows {
		c := Command{Argv: []string{"sh", "-c", `printf %s "$1"; exit 1`, "sh", r.out}, Runner: runner.Host{}, Redact: redact}
		_, err := c.Run(context.Background(), t.TempDir(), "")
		if err == nil {
			t.Fatalf("%s: 실패한 명령이 오류 없이 끝났습니다", r.name)
		}
		_, got, _ := strings.Cut(err.Error(), "끝났습니다: ")
		if got != r.want {
			t.Errorf("%s: 오류의 출력 = %q, 기대 %q", r.name, got, r.want)
		}
		if strings.ContainsAny(got, "ZqXvKpLmRt!#$&") {
			t.Errorf("%s: 비밀값의 조각이 남았습니다: %q", r.name, got)
		}
	}
}
