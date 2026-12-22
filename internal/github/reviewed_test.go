package github

import (
	"context"
	"os"
	"reflect"
	"strings"
	"testing"

	"software-factory/internal/core"
)

func reviewedFixture(t *testing.T, name string) string {
	t.Helper()
	raw, err := os.ReadFile("testdata/reviewed/" + name)
	if err != nil {
		t.Fatal(err)
	}
	return string(raw)
}

func reviewedAPI(t *testing.T, pulls string) *fakeAPI {
	t.Helper()
	return &fakeAPI{t: t, responses: map[string]string{
		"GET /pulls":             pulls,
		"GET /pulls/12/reviews":  reviewedFixture(t, "reviews.json"),
		"GET /pulls/12/comments": reviewedFixture(t, "comments.json"),
	}}
}

func TestPublisher_ReviewedIgnoresOutsiders(t *testing.T) {
	f := reviewedAPI(t, reviewedFixture(t, "pulls.json"))
	change, ok, err := Publisher{Client: f.client(), Reviewers: []string{"example-reviewer"}}.Reviewed(context.Background(), "factory/7")
	if err != nil || !ok {
		t.Fatalf("ok = %v, 오류 = %v", ok, err)
	}
	want := []core.Feedback{
		{Author: "example-reviewer", Body: "빈 입력을 처리하지 않습니다"},
		{Author: "example-reviewer", Body: "오류 글을 고쳐 주세요"},
		{Author: "example-reviewer", Body: "먼저 단 줄 코멘트", Path: "a.go", Line: 3},
		{Author: "example-reviewer", Body: "뒤에 단 줄 코멘트", Path: "b.go", Line: 7},
	}
	if !reflect.DeepEqual(change.Feedback, want) {
		t.Errorf("지적 = %+v", change.Feedback)
	}
	if !f.called("GET /pulls?direction=desc&head=o%3Afactory%2F7&per_page=1&sort=created&state=all") {
		t.Errorf("호출 = %v", f.calls)
	}
	var _ core.ReviewReader = Publisher{}
}

func TestPublisher_ReviewedReadsClosedAndMerged(t *testing.T) {
	closed := reviewedFixture(t, "pulls.json")
	for pulls, want := range map[string]string{
		closed: core.ReviewClosed,
		strings.Replace(closed, `"merged_at": null`, `"merged_at": "2026-12-02T00:00:00Z"`, 1): core.ReviewMerged,
		strings.Replace(closed, `"state": "closed"`, `"state": "open"`, 1):                     "",
	} {
		f := reviewedAPI(t, pulls)
		change, ok, err := Publisher{Client: f.client(), Reviewers: []string{"example-reviewer"}}.Reviewed(context.Background(), "factory/7")
		if err != nil || !ok || change.State != want || change.Number != 12 || change.URL != "https://github.com/o/r/pull/12" || len(change.Feedback) != 4 {
			t.Errorf("%q: %+v, ok = %v, 오류 = %v", want, change, ok, err)
		}
	}
	f := reviewedAPI(t, `[]`)
	if _, ok, err := (Publisher{Client: f.client()}).Reviewed(context.Background(), "factory/7"); ok || err != nil {
		t.Errorf("PR이 없을 때 ok = %v, 오류 = %v", ok, err)
	}
}
