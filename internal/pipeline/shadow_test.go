package pipeline

import (
	"context"
	"fmt"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/core"
)

func approved(files []string, added int) ShadowInput {
	return ShadowInput{Files: files, Size: Size{Files: len(files), Added: added}, Attempt: 1, Reviewed: true, SecondReviewed: true}
}

func many(n int) []string {
	var out []string
	for i := range n {
		out = append(out, fmt.Sprintf("a%d.go", i))
	}
	return out
}

func TestJudgeShadow_HighNeverMerges(t *testing.T) {
	t.Parallel()
	weakened := approved([]string{"a_test.go"}, 1)
	weakened.Tests = TestChange{SkipsAdded: 1}
	deleted := approved([]string{"a.go"}, 1)
	deleted.Size.Removed = 400
	for name, in := range map[string]ShadowInput{
		"의존성":        approved([]string{"sub/go.mod"}, 1),
		"테스트 약화":     weakened,
		"sql":        approved([]string{"db/a.sql"}, 1),
		"migrations": approved([]string{"db/migrations/1.go"}, 1),
		"Dockerfile": approved([]string{"img/Dockerfile.dev"}, 1),
		"파일 21개":     approved(many(21), 1),
		"줄 401":      deleted,
	} {
		if got := JudgeShadow(in); got != (ShadowVerdict{Risk: RiskHigh, Reason: "high_risk"}) {
			t.Errorf("%s: %+v", name, got)
		}
	}
}

func TestJudgeShadow_Grades(t *testing.T) {
	t.Parallel()
	noSecond := func(in ShadowInput) ShadowInput { in.SecondReviewed = false; return in }
	retried := approved([]string{"a.md"}, 1)
	retried.Attempt, retried.Flaky, retried.Reviewed = 2, true, false
	for name, c := range map[string]struct {
		in   ShadowInput
		want ShadowVerdict
	}{
		"문서만":         {noSecond(approved([]string{"a.md", "docs/b.md"}, 400)), ShadowVerdict{Risk: RiskLow, Merge: true}},
		"테스트만":        {noSecond(approved([]string{"a_test.go"}, 400)), ShadowVerdict{Risk: RiskLow, Merge: true}},
		"테스트가 함께":     {noSecond(approved([]string{"a.go", "b.go", "a_test.go"}, 50)), ShadowVerdict{Risk: RiskLow, Merge: true}},
		"51줄":         {approved([]string{"a.go", "a_test.go"}, 51), ShadowVerdict{Risk: RiskMedium, Merge: true}},
		"파일 4개":       {approved([]string{"a.go", "b.go", "c.go", "a_test.go"}, 5), ShadowVerdict{Risk: RiskMedium, Merge: true}},
		"테스트 없음":      {approved([]string{"a.go"}, 5), ShadowVerdict{Risk: RiskMedium, Merge: true}},
		"파일 20개":      {approved(many(20), 400), ShadowVerdict{Risk: RiskMedium, Merge: true}},
		"중간, 두 번째 없음": {noSecond(approved([]string{"a.go"}, 5)), ShadowVerdict{Risk: RiskMedium, Reason: "no_second_review"}},
		"낮음, 까닭 셋":    {retried, ShadowVerdict{Risk: RiskLow, Reason: "no_review,retried,flaky"}},
	} {
		if got := JudgeShadow(c.in); got != c.want {
			t.Errorf("%s: %+v, 기대 %+v", name, got, c.want)
		}
	}
}

func shadowRows(t *testing.T, d *Deps, rework bool) []string {
	t.Helper()
	db := withJournalFile(t, d)
	if res, err := Run(context.Background(), *d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if rework {
		if res, err := d.start(context.Background(), ready("T-1"), "- 사람: 고쳐 주세요", false, ""); err != nil || res.Outcome != core.OutcomePublished {
			t.Fatalf("재작업 결과 = %+v, 오류 = %v", res, err)
		}
	}
	rows, err := db.Query(`SELECT run_id || ' ' || risk || ' ' || would_merge || ' ' || reason FROM shadow_merges ORDER BY run_id`)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = rows.Close() }()
	var out []string
	for rows.Next() {
		var line string
		if err := rows.Scan(&line); err != nil {
			t.Fatal(err)
		}
		out = append(out, line)
	}
	if err := rows.Err(); err != nil {
		t.Fatal(err)
	}
	return out
}

func approving() core.Agent {
	return core.AgentFunc(func(context.Context, string, string) (string, error) {
		return `{"verdict":"approve","issues":[]}`, nil
	})
}

// 처음 올린 것만 판정한다. 꺼져 있으면 적지 않는다.
func TestShadowMerge_RecordsFirstPublishOnly(t *testing.T) {
	t.Parallel()
	for name, c := range map[string]struct {
		on   bool
		want []string
	}{"켬": {true, []string{"1 medium 1 "}}, "끔": {false, nil}} {
		d, f := setup(t, ready("T-1"))
		d.ShadowMerge = c.on
		d.Agent = writer(f, "ok\n", "ok\nmore\n")
		d.Reviewer, d.SecondReviewer = approving(), approving()
		if got := shadowRows(t, &d, true); !slices.Equal(got, c.want) {
			t.Errorf("%s: %q, 기대 %q", name, got, c.want)
		}
	}
}

// 관찰 기간이라 막지 않은 보안 지적이 있으면 두 번째 리뷰어가 승인한 것이 아니다. 다시 돌린 검증과 두 번째 시도도 센다.
func TestShadowMerge_CountsReviewAndRetry(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.ShadowMerge = true
	d.Agent = writer(f, "bad\n", "ok\n")
	d.Reviewer = approving()
	d.SecondReviewer = core.AgentFunc(func(context.Context, string, string) (string, error) {
		return `{"verdict":"request_changes","issues":["보안: 경로를 검사하지 않음"]}`, nil
	})
	d.SecondObserveUntil = d.Now().AddDate(0, 0, 1)
	if got := shadowRows(t, &d, false); !slices.Equal(got, []string{"1 medium 0 no_second_review,retried"}) {
		t.Errorf("%q", got)
	}
}

func TestShadowMerge_IsNotShownToReviewers(t *testing.T) {
	t.Parallel()
	seen := func(on bool) string {
		d, f := setup(t, ready("T-1"))
		d.ShadowMerge = on
		d.Agent = writer(f, "ok\n")
		d.Reviewer = approving()
		if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
			t.Fatalf("결과 = %+v, 오류 = %v", res, err)
		}
		return fmt.Sprintf("%q %q %q", f.opened, f.tracker.comments, f.notified)
	}
	on, off := seen(true), seen(false)
	if on != off || strings.Contains(on, "그림자") {
		t.Errorf("판정이 사람이 보는 글에 나옴:\n켬 %s\n끔 %s", on, off)
	}
}
