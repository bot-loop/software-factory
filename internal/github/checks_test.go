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
