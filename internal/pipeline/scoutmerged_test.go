package pipeline

import (
	"context"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

// merged는 저널에 일감 하나를 올린 실행으로 적고 at에 병합을 확인한 것으로 적는다.
func merged(t *testing.T, d Deps, taskID, title, url string, at time.Time) {
	t.Helper()
	run, err := d.Journal.Start(taskID, title, false, at.Add(-time.Hour))
	if err != nil {
		t.Fatal(err)
	}
	if err := d.Journal.FinishCause(run, core.OutcomePublished, "", 1, url, "", at.Add(-time.Hour)); err != nil {
		t.Fatal(err)
	}
	if err := d.Journal.Settle(taskID, core.ReviewMerged, "", at); err != nil {
		t.Fatal(err)
	}
}

const scoutConfig = "verify:\n  - \"true\"\nchecks:\n  - {name: 라이선스, run: test -f LICENSE}\n"

func TestScout_ListsRecentMerges(t *testing.T) {
	t.Parallel()
	d, f := setup(t)
	commitConfig(t, f.origin, scoutConfig, "")
	d.ScoutMerged = 7 * 24 * time.Hour
	now := d.Now()
	merged(t, d, "40", "오래된 일", "https://example.com/pull/40", now.Add(-10*24*time.Hour))
	merged(t, d, "42", "로그인 고치기", "https://example.com/pull/42", now.Add(-3*24*time.Hour))
	merged(t, d, "43", "설정 읽기", "https://example.com/pull/43", now.Add(-24*time.Hour))

	results, err := Scout(context.Background(), d)
	if err != nil || len(results) != 1 || !results[0].Created {
		t.Fatalf("결과 = %+v, 오류 = %v", results, err)
	}
	body := f.tracker.tasks[results[0].TaskID].Body
	want := "\n## 최근 병합한 팩토리 검토 요청\n\n최근 7일 안에 병합을 확인한 것입니다. 이 실패의 원인인지는 확인하지 않았습니다.\n\n" +
		"- 42 로그인 고치기 https://example.com/pull/42\n- 43 설정 읽기 https://example.com/pull/43\n"
	if !strings.HasSuffix(body, want) {
		t.Errorf("본문 끝이 다름:\n%s", body)
	}
	if strings.Contains(body, "오래된 일") {
		t.Errorf("기간 밖의 병합이 들어감:\n%s", body)
	}
	if problem := SpecProblem(body, nil); problem != "" {
		t.Errorf("관문 = %q", problem)
	}
	if got := Criteria(body); len(got) != 1 {
		t.Errorf("완료 조건 항목 = %q, 하나여야 함", got)
	}
}

// 끄거나 기간 안에 병합이 없으면 본문이 전과 같다.
func TestScout_NoMergeSectionWhenOffOrEmpty(t *testing.T) {
	t.Parallel()
	for _, window := range []time.Duration{0, 24 * time.Hour} {
		d, f := setup(t)
		commitConfig(t, f.origin, scoutConfig, "")
		d.ScoutMerged = window
		merged(t, d, "42", "로그인 고치기", "https://example.com/pull/42", d.Now().Add(-3*24*time.Hour))

		results, err := Scout(context.Background(), d)
		if err != nil || len(results) != 1 {
			t.Fatalf("결과 = %+v, 오류 = %v", results, err)
		}
		if body := f.tracker.tasks[results[0].TaskID].Body; strings.Contains(body, "최근 병합") || !strings.HasSuffix(body, "## 완료 조건\n\n- `test -f LICENSE`이 0으로 끝난다\n") {
			t.Errorf("기간 %s: 본문 =\n%s", window, body)
		}
	}
}

// 목록은 병합을 확인한 순서다. 먼저 연 일감이 나중에 병합되면 뒤에 나온다.
func TestScout_RecentMergesInSettledOrder(t *testing.T) {
	t.Parallel()
	d, f := setup(t)
	commitConfig(t, f.origin, scoutConfig, "")
	d.ScoutMerged = 7 * 24 * time.Hour
	now := d.Now()
	merged(t, d, "50", "먼저 연 일감", "u50", now.Add(-24*time.Hour))
	merged(t, d, "51", "나중에 연 일감", "u51", now.Add(-3*24*time.Hour))

	results, err := Scout(context.Background(), d)
	if err != nil || len(results) != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", results, err)
	}
	body := f.tracker.tasks[results[0].TaskID].Body
	if want := "- 51 나중에 연 일감 u51\n- 50 먼저 연 일감 u50\n"; !strings.HasSuffix(body, want) {
		t.Errorf("본문 끝이 다름:\n%s", body)
	}
}

// 0이면 지금 확인한 병합이 있어도 절을 붙이지 않는다.
func TestScout_ZeroDaysListsNothingEvenNow(t *testing.T) {
	t.Parallel()
	d, f := setup(t)
	commitConfig(t, f.origin, scoutConfig, "")
	merged(t, d, "60", "방금 병합", "u60", d.Now())

	results, err := Scout(context.Background(), d)
	if err != nil || len(results) != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", results, err)
	}
	if body := f.tracker.tasks[results[0].TaskID].Body; strings.Contains(body, "최근 병합한") {
		t.Errorf("0일인데 병합 목록이 붙음:\n%s", body)
	}
}
