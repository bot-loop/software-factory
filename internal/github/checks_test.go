package github

import (
	"context"
	"strings"
	"testing"

	"software-factory/internal/core"
)

func TestPublisher_FailedChecks(t *testing.T) {
	long := strings.Repeat("가", 2100)
	cases := []struct {
		name, pulls, checks string
		head                string
		want                []core.Feedback
	}{
		{"열린 PR 없음", `[]`, ``, "", nil},
		{"끝나지 않은 check", `[{"number":5,"head":{"sha":"abc"}}]`,
			`{"check_runs":[{"name":"lint","status":"completed","conclusion":"failure"},{"name":"test","status":"in_progress","conclusion":null}]}`, "abc", nil},
		{"실패와 시간 초과", `[{"number":5,"head":{"sha":"abc"}}]`,
			`{"check_runs":[{"name":"lint","status":"completed","conclusion":"success"},` +
				`{"name":"test","status":"completed","conclusion":"failure","output":{"title":"2 failed","summary":"TestX"}},` +
				`{"name":"e2e","status":"completed","conclusion":"timed_out","output":{"title":"","summary":"` + long + `"}},` +
				`{"name":"opt","status":"completed","conclusion":"neutral"}]}`,
			"abc", []core.Feedback{{Author: "CI test", Body: "2 failed\nTestX"}, {Author: "CI e2e", Body: strings.Repeat("가", 2000)}}},
	}
	for _, c := range cases {
		f := &fakeAPI{t: t, responses: map[string]string{"GET /pulls": c.pulls, "GET /commits/abc/check-runs": c.checks}}
		head, failed, err := Publisher{Client: f.client()}.FailedChecks(context.Background(), "factory/7")
		if err != nil || head != c.head || len(failed) != len(c.want) {
			t.Errorf("%s: head = %q, 실패 = %+v, 오류 = %v", c.name, head, failed, err)
			continue
		}
		for i := range failed {
			if failed[i] != c.want[i] {
				t.Errorf("%s: %d번 = %+v, 기대 %+v", c.name, i, failed[i], c.want[i])
			}
		}
		if c.head != "" && !f.called("GET /commits/abc/check-runs?per_page=100") {
			t.Errorf("%s: 호출 = %v", c.name, f.calls)
		}
	}
	var _ core.CheckReader = Publisher{}
}

// check의 글은 가린 뒤에 자른다. 먼저 자르면 자르는 자리에 걸린 비밀값의 앞 조각이 남는다.
func TestPublisher_FailedChecksRedactsBeforeCut(t *testing.T) {
	const secret = "Zq7!Xv9#Kp2$Lm4&Rt6*" // 채우는 글자와 겹치지 않는 가짜 값
	redact := func(s string) string { return strings.ReplaceAll(s, secret, "***") }
	// straddling은 먼저 자르면 비밀값의 앞 keep글자가 남는 글이다
	straddling := func(keep int) string {
		return strings.Repeat("가", checkBodyMax-keep) + secret + strings.Repeat("나", 100)
	}
	cut := func(s string) string { return string([]rune(s)[:min(len([]rune(s)), checkBodyMax)]) }
	cases := []struct{ name, summary, want string }{
		{"상한보다 짧은 글", "실패 " + secret + " 끝", "실패 *** 끝"},
		{"비밀값이 없는 긴 글", strings.Repeat("가", checkBodyMax+100), strings.Repeat("가", checkBodyMax)},
		{"경계가 값의 앞", straddling(1), cut(redact(straddling(1)))},
		{"경계가 값의 가운데", straddling(len(secret) / 2), cut(redact(straddling(len(secret) / 2)))},
		{"경계가 값의 뒤", straddling(len(secret) - 1), cut(redact(straddling(len(secret) - 1)))},
	}
	for _, c := range cases {
		f := &fakeAPI{t: t, responses: map[string]string{
			"GET /pulls":                  `[{"number":5,"head":{"sha":"abc"}}]`,
			"GET /commits/abc/check-runs": `{"check_runs":[{"name":"test","status":"completed","conclusion":"failure","output":{"title":"","summary":"` + c.summary + `"}}]}`,
		}}
		_, failed, err := Publisher{Client: f.client(), Redact: redact}.FailedChecks(context.Background(), "factory/7")
		if err != nil || len(failed) != 1 {
			t.Fatalf("%s: 실패 = %+v, 오류 = %v", c.name, failed, err)
		}
		if failed[0].Body != c.want {
			t.Errorf("%s: 글의 끝 = %q", c.name, failed[0].Body[max(0, len(failed[0].Body)-60):])
		}
		if strings.ContainsAny(failed[0].Body, "ZqXvKpLmRt!#$&") {
			t.Errorf("%s: 비밀값의 조각이 남았습니다", c.name)
		}
	}
}
