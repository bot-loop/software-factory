package github

import (
	"context"
	"testing"

	"software-factory/internal/core"
)

func TestPublisher_Conflicted(t *testing.T) {
	cases := []struct {
		name, pulls, pull string
		conflicted        bool
		head              string
	}{
		{"열린 PR 없음", `[]`, ``, false, ""},
		{"충돌", `[{"number":5}]`, `{"number":5,"mergeable":false,"head":{"sha":"abc"}}`, true, "abc"},
		{"병합 가능", `[{"number":5}]`, `{"number":5,"mergeable":true,"head":{"sha":"abc"}}`, false, "abc"},
		{"계산 중", `[{"number":5}]`, `{"number":5,"mergeable":null,"head":{"sha":"abc"}}`, false, "abc"},
	}
	for _, c := range cases {
		f := &fakeAPI{t: t, responses: map[string]string{"GET /pulls": c.pulls, "GET /pulls/5": c.pull}}
		conflicted, head, err := Publisher{Client: f.client()}.Conflicted(context.Background(), "factory/7")
		if err != nil || conflicted != c.conflicted || head != c.head {
			t.Errorf("%s: 충돌 = %v, head = %q, 오류 = %v", c.name, conflicted, head, err)
		}
		if !f.called("GET /pulls?head=o%3Afactory%2F7&state=open") {
			t.Errorf("%s: 호출 = %v", c.name, f.calls)
		}
	}
	var _ core.ConflictChecker = Publisher{}
}
