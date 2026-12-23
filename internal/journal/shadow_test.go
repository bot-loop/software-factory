package journal

import (
	"database/sql"
	"path/filepath"
	"slices"
	"testing"
	"time"

	"software-factory/internal/core"
)

func openTemp(t *testing.T, path string) *Journal {
	t.Helper()
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = j.Close() })
	return j
}

// publish는 올라간 실행 하나를 적는다. risk가 비어 있지 않으면 판정도 적는다.
func publish(t *testing.T, j *Journal, task, sha, risk string, merge bool, at time.Time) int64 {
	t.Helper()
	run, err := j.Start(task, task, false, at)
	if err != nil {
		t.Fatal(err)
	}
	if err := j.Pushed(run, sha); err != nil {
		t.Fatal(err)
	}
	if risk != "" {
		if err := j.ShadowMerge(run, risk, merge, "", at); err != nil {
			t.Fatal(err)
		}
	}
	if err := j.Finish(run, core.OutcomePublished, 1, "", "", at); err != nil {
		t.Fatal(err)
	}
	return run
}

func settle(t *testing.T, j *Journal, task, result, head string) {
	t.Helper()
	if err := j.Settle(task, result, head, time.Now()); err != nil {
		t.Fatal(err)
	}
}

func shadowOf(t *testing.T, j *Journal, since time.Time) []ShadowStat {
	t.Helper()
	s, err := j.Stats(since)
	if err != nil {
		t.Fatal(err)
	}
	return s.Shadow
}

func TestJournal_ShadowStatsCountsReworkAsChanged(t *testing.T) {
	j := openTemp(t, filepath.Join(t.TempDir(), "j.db"))
	old, now := time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC), time.Date(2026, 12, 20, 0, 0, 0, 0, time.UTC)

	publish(t, j, "same", "a", "low", true, now)
	settle(t, j, "same", core.ReviewMerged, "a")
	// 재작업 뒤 병합: 마지막 SHA가 같아도 수정 뒤 병합이다. 재작업 실행의 판정은 세지 않는다
	publish(t, j, "rework", "a", "low", true, now)
	publish(t, j, "rework", "b", "high", false, now)
	settle(t, j, "rework", core.ReviewMerged, "b")
	publish(t, j, "edited", "a", "low", true, now)
	settle(t, j, "edited", core.ReviewMerged, "z")
	publish(t, j, "closed", "a", "medium", false, now)
	settle(t, j, "closed", core.ReviewClosed, "")
	publish(t, j, "open", "a", "medium", true, now)
	publish(t, j, "unknown", "a", "high", false, now)
	settle(t, j, "unknown", core.ReviewMerged, "")
	// 처음 올린 실행에 판정이 없으면 나중 실행의 판정은 세지 않는다
	publish(t, j, "late", "a", "", false, now)
	publish(t, j, "late", "b", "medium", true, now)
	publish(t, j, "old", "a", "low", true, old)

	want := []ShadowStat{
		{Risk: "low", Merge: true, Untouched: 1, Changed: 2},
		{Risk: "medium", Merge: true, InReview: 1},
		{Risk: "medium", Closed: 1},
		{Risk: "high", MergeUnknown: 1},
	}
	if got := shadowOf(t, j, now); !slices.Equal(got, want) {
		t.Errorf("%+v, 기대 %+v", got, want)
	}
	if got := shadowOf(t, j, time.Time{}); got[0].InReview != 1 {
		t.Errorf("기간 없이: %+v", got)
	}
}

func TestJournal_ShadowMergeReplaces(t *testing.T) {
	j := openTemp(t, filepath.Join(t.TempDir(), "j.db"))
	run := publish(t, j, "t", "a", "high", false, time.Now())
	if err := j.ShadowMerge(run, "medium", true, "", time.Now()); err != nil {
		t.Fatal(err)
	}
	if got := shadowOf(t, j, time.Time{}); !slices.Equal(got, []ShadowStat{{Risk: "medium", Merge: true, InReview: 1}}) {
		t.Errorf("%+v", got)
	}
}

func TestStats_TimeoutVerifyIsSeparate(t *testing.T) {
	j := openTemp(t, filepath.Join(t.TempDir(), "j.db"))
	at := time.Now()
	run, err := j.Start("t", "t", false, at)
	if err != nil {
		t.Fatal(err)
	}
	for _, s := range []struct {
		name string
		ok   bool
	}{{StepVerify, false}, {StepTimeoutVerify, true}, {StepTimeoutVerify, false}, {StepTimeoutVerify, false}} {
		if err := j.Step(run, 1, s.name, s.ok, "", at, at); err != nil {
			t.Fatal(err)
		}
	}
	s, err := j.Stats(time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	if s.VerifyPassed != 0 || s.VerifyTotal != 1 || s.TimeoutVerifyPassed != 1 || s.TimeoutVerifyTotal != 3 {
		t.Errorf("검증 %d/%d, 시간 초과 뒤 %d/%d", s.VerifyPassed, s.VerifyTotal, s.TimeoutVerifyPassed, s.TimeoutVerifyTotal)
	}
}

func TestOpen_AddsShadowMergesToOlderJournal(t *testing.T) {
	path := filepath.Join(t.TempDir(), "j.db")
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	run := publish(t, j, "t", "a", "", false, time.Now())
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
	db, err := sql.Open("sqlite", path)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := db.Exec(`DROP TABLE shadow_merges`); err != nil {
		t.Fatal(err)
	}
	if err := db.Close(); err != nil {
		t.Fatal(err)
	}
	j = openTemp(t, path)
	if err := j.ShadowMerge(run, "low", true, "", time.Now()); err != nil {
		t.Fatal(err)
	}
}
