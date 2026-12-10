package journal

import (
	"path/filepath"
	"testing"
	"time"

	"software-factory/internal/core"
)

// 일감마다 마지막으로 올린 실행으로 병합 커밋을 아는 병합과 그중 되돌려진 것을 센다.
func TestStats_CountsReverts(t *testing.T) {
	j, err := Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	at := time.UnixMilli(1000)
	publish := func(task string) int64 {
		t.Helper()
		run, err := j.Start(task, "제목 "+task, false, at)
		if err == nil {
			err = j.Finish(run, core.OutcomePublished, 1, "cr://"+task, "", at)
		}
		if err != nil {
			t.Fatal(err)
		}
		return run
	}
	publish("T-1")
	last := publish("T-1") // 재작업으로 다시 올림
	publish("T-2")
	publish("T-3")
	for _, task := range []string{"T-1", "T-2", "T-3"} {
		if err := j.Settle(task, core.ReviewMerged, "", at.Add(time.Hour)); err != nil {
			t.Fatal(err)
		}
	}
	for task, sha := range map[string]string{"T-1": "m1", "T-2": "m2"} {
		if err := j.MergeSHA(task, sha); err != nil {
			t.Fatal(err)
		}
	}
	watched, err := j.Watched(at)
	if err != nil || len(watched) != 2 || watched[0].Run != last || watched[0].MergeSHA != "m1" || watched[0].URL != "cr://T-1" ||
		watched[0].Title != "제목 T-1" || !watched[0].Settled.Equal(at.Add(time.Hour)) {
		t.Fatalf("지켜볼 실행 = %+v, 오류 = %v", watched, err)
	}
	if later, err := j.Watched(at.Add(2 * time.Hour)); err != nil || len(later) != 0 {
		t.Errorf("기간 밖 = %+v, 오류 = %v", later, err)
	}
	if err := j.Reverted(last, at.Add(2*time.Hour)); err != nil {
		t.Fatal(err)
	}
	if watched, err := j.Watched(at); err != nil || len(watched) != 1 || watched[0].TaskID != "T-2" {
		t.Errorf("되돌린 뒤 지켜볼 실행 = %+v, 오류 = %v", watched, err)
	}
	st, err := j.Stats(time.Time{})
	if err != nil || st.Merged != 3 || st.MergeKnown != 2 || st.Reverted != 1 {
		t.Errorf("집계 = 병합 %d, 병합 커밋 앎 %d, 되돌림 %d, 오류 = %v", st.Merged, st.MergeKnown, st.Reverted, err)
	}
}

func TestOpen_AddsRevertColumnsToOlderJournal(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	for _, q := range []string{`ALTER TABLE runs DROP COLUMN merge_sha`, `ALTER TABLE runs DROP COLUMN reverted_at`} {
		if _, err := j.db.Exec(q); err != nil {
			t.Fatal(err)
		}
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
	if j, err = Open(path); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	run, err := j.Start("T-1", "x", false, time.UnixMilli(1))
	if err == nil {
		err = j.Finish(run, core.OutcomePublished, 1, "", "", time.UnixMilli(2))
	}
	if err == nil {
		err = j.MergeSHA("T-1", "m1")
	}
	if err == nil {
		err = j.Reverted(run, time.UnixMilli(3))
	}
	if err == nil {
		_, err = j.Watched(time.Time{})
	}
	if err == nil {
		_, err = j.Stats(time.Time{})
	}
	if err != nil {
		t.Errorf("옛 저널에 적지 못함: %v", err)
	}
}
