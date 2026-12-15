package github

import (
	"context"
	"testing"
	"time"

	"software-factory/internal/core"
)

func TestPublisher_MergeCommit(t *testing.T) {
	merged := time.Date(2026, 12, 9, 1, 0, 0, 0, time.UTC)
	for body, want := range map[string]string{
		`[{"number":5,"state":"closed","merged_at":"2026-12-09T01:00:00Z","merge_commit_sha":"m123"}]`: "m123",
		`[{"number":5,"state":"closed","merged_at":null,"merge_commit_sha":"m123"}]`:                   "",
		`[]`: "",
	} {
		f := &fakeAPI{t: t, responses: map[string]string{"GET /pulls": body}}
		got, at, err := Publisher{Client: f.client()}.MergeCommit(context.Background(), "factory/7")
		if err != nil || got != want || (want != "") != at.Equal(merged) {
			t.Errorf("%s: 병합 커밋 = %q, 병합한 때 = %v, 오류 = %v", body, got, at, err)
		}
		if !f.called("GET /pulls?direction=desc&head=o%3Afactory%2F7&per_page=1&sort=created&state=all") {
			t.Errorf("호출 = %v", f.calls)
		}
	}
	var _ core.RevertWatcher = Publisher{}
}

func TestPublisher_Reverted(t *testing.T) {
	since := time.Date(2026, 12, 9, 10, 0, 0, 0, time.FixedZone("KST", 9*3600))
	sha := "f2d7c2303c2dac86aebba8ed2351daa0b8f8a006"
	for body, want := range map[string]bool{
		`[{"commit":{"message":"Revert \"two\"\n\nThis reverts commit ` + sha + `."}}]`:                              true,
		`[{"commit":{"message":"Revert \"two\"\n\nThis reverts commit 0000000000000000000000000000000000000000."}}]`: false,
		`[{"commit":{"message":"` + sha + ` 언급"}}]`:                                                                  false,
		`[]`: false,
	} {
		f := &fakeAPI{t: t, responses: map[string]string{"GET /commits": body}}
		got, err := Publisher{Client: f.client()}.Reverted(context.Background(), "main", sha, since)
		if err != nil || got != want {
			t.Errorf("%s: 되돌림 = %v, 오류 = %v", body, got, err)
		}
		if !f.called("GET /commits?per_page=100&sha=main&since=2026-12-09T01%3A00%3A00Z") {
			t.Errorf("호출 = %v", f.calls)
		}
	}
}
