package pipeline

import (
	"context"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/core"
)

const (
	pemLine1 = "ZmFrZS1saW5lLTE="
	pemLine2 = "ZmFrZS1saW5lLTI="
	fakePEM  = "-----BEGIN FAKE KEY-----\n" + pemLine1 + "\n" + pemLine2 + "\nZmFr\n-----END FAKE KEY-----\n"
	// shortLines는 모든 줄이 8바이트보다 짧은 값이다.
	shortLines = "ab12\ncd34\nef56\n"
)

// hunk는 줄 앞에 +, -, 빈칸을 이미 붙인 줄로 hunk 하나짜리 diff를 만든다.
func hunk(lines ...string) string {
	return "diff --git a/k b/k\n--- a/k\n+++ b/k\n@@ -1,9 +1,9 @@ func f() {\n" + strings.Join(lines, "\n") + "\n"
}

// added는 글의 줄마다 prefix를 붙여 전부 추가 줄로 만든 diff다.
func added(text, prefix string) string {
	lines := strings.Split(strings.TrimSuffix(text, "\n"), "\n")
	for i := range lines {
		lines[i] = "+" + prefix + lines[i]
	}
	return hunk(lines...)
}

func TestLeakedSecrets_MultiLine(t *testing.T) {
	t.Parallel()
	for name, c := range map[string]struct {
		secret, diff string
		want         bool
	}{
		"PEM 그대로":            {fakePEM, added(fakePEM, ""), true},
		"PEM 들여쓰기":           {fakePEM, added(fakePEM, "    "), true},
		"PEM을 CRLF로":         {fakePEM, added(strings.ReplaceAll(fakePEM, "\n", "\r\n"), ""), true},
		"CRLF PEM을 LF로":      {strings.ReplaceAll(fakePEM, "\n", "\r\n"), added(fakePEM, ""), true},
		"PEM 한 줄만":           {fakePEM, hunk("+key = \"" + pemLine2 + "\""), true},
		"PEM을 \\n으로 이은 한 줄":  {fakePEM, hunk("+K=" + strings.ReplaceAll(fakePEM, "\n", `\n`)), true},
		"한 줄 값의 끝 줄바꿈":       {fakeSecret + "\n", hunk("+token=" + fakeSecret), true},
		"8바이트 줄":             {"12345678\nab", hunk("+x 12345678"), true},
		"7바이트 줄":             {"1234567\nab", hunk("+x 1234567"), false},
		"PEM 머리와 꼬리만":        {fakePEM, hunk("+-----BEGIN FAKE KEY-----", "+-----END FAKE KEY-----"), false},
		"PEM의 짧은 줄만":         {fakePEM, hunk("+ZmFr"), false},
		"지운 PEM":             {fakePEM, strings.ReplaceAll(added(fakePEM, ""), "\n+", "\n-"), false},
		"문맥의 PEM":            {fakePEM, hunk(" "+pemLine1, "+ok"), false},
		"짧은 줄 전체":            {shortLines, added(shortLines, ""), true},
		"짧은 줄 들여쓰기":          {shortLines, added(shortLines, "\t"), true},
		"짧은 줄을 CRLF로":        {shortLines, added(strings.ReplaceAll(shortLines, "\n", "\r\n"), ""), true},
		"짧은 줄 사이 빈 줄":        {shortLines, hunk("+ab12", "+", "+cd34", "+ef56"), true},
		"따옴표 안의 짧은 줄":        {shortLines, hunk("+k = `ab12", "+cd34", "+ef56`"), true},
		"짧은 줄의 가운데가 문맥 줄":    {shortLines, hunk("+ab12", " cd34", "+ef56"), true},
		"짧은 줄 사이의 지운 줄":      {shortLines, hunk("+ab12", "-old", "+cd34", "+ef56"), true},
		"문맥에 있고 뒤에 다시 더함":    {shortLines, hunk(" ab12", " cd34", " ef56", "+ab12", "+cd34", "+ef56"), true},
		"짧은 줄이 모두 문맥":        {shortLines, hunk("+ok", " ab12", " cd34", " ef56", "+ok"), false},
		"짧은 줄 일부만":           {shortLines, hunk("+ab12", "+cd34"), false},
		"짧은 줄이 떨어져 있음":       {shortLines, hunk("+ab12", "+cd34", "+x", "+ef56"), false},
		"짧은 줄이 다른 hunk에 나뉨":  {shortLines, hunk("+ab12", "+cd34", "@@ -90 +90 @@", "+ef56"), false},
		"공백을 떼면 8바이트보다 짧은 값": {"abc\n\n\n\n\n", hunk("+abc"), false},
		"짧은 줄 CR 값을 LF로":     {"ab12\rcd34\ref56", added(shortLines, ""), true},
		"8바이트보다 짧은 한 줄 값":    {"ab1", hunk("+x=ab1"), true},
		"빈 값":                {"", hunk("+ok"), false},
		"공백뿐인 값":             {"\n\n\n\n\n\n\n\n", hunk("+ok", "+"), false},
	} {
		got := leakedSecrets(c.diff, map[string]string{"KEY": c.secret, "OTHER": "unused-value-9876"})
		var want []string
		if c.want {
			want = []string{"KEY"}
		}
		if !slices.Equal(got, want) {
			t.Errorf("%s: 찾은 이름 = %v, 기대 %v", name, got, want)
		}
	}
}

// 에이전트가 PEM 키나 짧은 줄로만 된 값을 파일에 쓰면 올리지 않고 멈춘다. git이 만든 진짜 diff로 본다.
func TestRun_StopsOnMultiLineSecretInDiff(t *testing.T) {
	t.Parallel()
	for name, secret := range map[string]string{"PEM": fakePEM, "짧은 줄": shortLines} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			d, f := setup(t, ready("T-1"))
			d.Secrets = map[string]string{"DEPLOY_KEY": secret}
			d.Agent = writer(f, "ok\n"+secret)

			res, err := Run(context.Background(), d, "T-1")
			if err != nil || res.Outcome != core.OutcomeEscalated || len(f.opened) != 0 || len(f.prompts) != 1 {
				t.Fatalf("결과 = %+v, 오류 = %v, 검토 요청 %d개, 에이전트 호출 %d회", res, err, len(f.opened), len(f.prompts))
			}
			if want := "에이전트가 바꾼 내용에 비밀값이 들어 있어 멈췄습니다: DEPLOY_KEY"; res.Detail != want {
				t.Errorf("사유 = %q", res.Detail)
			}
		})
	}
}
