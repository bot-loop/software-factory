package journal

import (
	"path/filepath"
	"reflect"
	"testing"
	"time"
)

func TestJournal_ResumePointAndStats(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	t0 := time.Date(2026, 12, 8, 9, 0, 0, 0, time.UTC)
	done, err := j.Start("T-1", "끝난 일감", true, t0)
	if err != nil {
		t.Fatal(err)
	}
	open, err := j.Start("T-2", "멈춘 일감", false, t0)
	if err != nil {
		t.Fatal(err)
	}
	steps := []struct {
		run     int64
		attempt int
		name    string
		ok      bool
		detail  string
	}{
		{done, 1, StepVerify, false, "go test"},
		{done, 2, StepVerify, true, ""},
		{done, 2, StepReview, true, ""},
		{open, 1, StepVerify, true, ""},
		{open, 1, StepPush, false, "네트워크 오류"},
		{open, 1, StepPush, true, "본문"},
	}
	for _, s := range steps {
		if err := j.Step(s.run, s.attempt, s.name, s.ok, s.detail, t0, t0.Add(time.Second)); err != nil {
			t.Fatal(err)
		}
	}
	if err := j.Finish(done, "published", 2, "cr://1", "", t0.Add(90*time.Second)); err != nil {
		t.Fatal(err)
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}

	j, err = Open(path) // 프로세스가 다시 뜬 상황
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	runs, err := j.Unfinished()
	if err != nil || len(runs) != 1 || runs[0].ID != open || runs[0].TaskID != "T-2" {
		t.Fatalf("끝나지 않은 실행 = %+v, 오류 = %v", runs, err)
	}
	if s, ok, err := j.Done(open, StepPush); err != nil || !ok || s.Detail != "본문" || s.Attempt != 1 {
		t.Errorf("push 단계 = %+v %v %v", s, ok, err)
	}
	if _, ok, err := j.Done(open, StepOpenCR); err != nil || ok {
		t.Errorf("하지 않은 단계가 끝난 것으로 나옴: %v %v", ok, err)
	}
	st, err := j.Stats(time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	if st.Unfinished != 1 || st.VerifyPassed != 2 || st.VerifyTotal != 3 || st.ReviewApproved != 1 || st.ReviewTotal != 1 {
		t.Errorf("집계 = %+v", st)
	}
	if st.Published != 1 || st.FirstTry != 0 || st.Bugs != (KindStat{Runs: 1, Published: 1}) || st.Others != (KindStat{}) {
		t.Errorf("올라간 실행 집계 = %+v", st)
	}
	if len(st.Outcomes) != 1 || st.Outcomes[0] != (OutcomeStat{Outcome: "published", Runs: 1, AvgAttempts: 2, AvgSeconds: 90}) {
		t.Errorf("결과별 집계 = %+v", st.Outcomes)
	}
}

// 열이 늘기 전에 만든 저널도 열리고, 그때의 실행은 결함 일감이 아니고 검토 대기를 알린 적 없는 것으로 센다.
func TestOpen_AddsColumnsToOlderJournal(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	for _, column := range []string{"bug", "reminded_at"} {
		if _, err := j.db.Exec(`ALTER TABLE runs DROP COLUMN ` + column); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := j.db.Exec(`INSERT INTO runs (task_id, title, started_at, ended_at, outcome, attempts) VALUES ('T-1', '옛 실행', 1, 2, 'published', 1)`); err != nil {
		t.Fatal(err)
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}

	j, err = Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	st, err := j.Stats(time.Time{})
	if err != nil || st.FirstTry != 1 || st.Others != (KindStat{Runs: 1, Published: 1}) || st.Bugs.Runs != 0 {
		t.Errorf("집계 = %+v, 오류 = %v", st, err)
	}
	if p, ok, err := j.PendingReview("T-1"); err != nil || !ok || !p.Reminded.IsZero() {
		t.Errorf("옛 실행의 검토 대기 = %+v %v, 오류 = %v", p, ok, err)
	}
}

// 검토 대기를 알린 때는 저널 파일에 남아서, 프로세스가 다시 떠도 읽힌다. 결말이 난 검토 요청은 기다리는 것이 아니다.
func TestPendingReview_RemembersReminderAcrossOpen(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	t0 := time.Date(2026, 12, 1, 9, 0, 0, 0, time.UTC)
	if _, ok, err := j.PendingReview("T-1"); err != nil || ok {
		t.Fatalf("올린 적 없는 일감이 기다리는 것으로 나옴: %v %v", ok, err)
	}
	run, err := j.Start("T-1", "올린 일감", false, t0)
	if err != nil {
		t.Fatal(err)
	}
	if err := j.Finish(run, "published", 1, "cr://1", "", t0.Add(time.Minute)); err != nil {
		t.Fatal(err)
	}
	p, ok, err := j.PendingReview("T-1")
	if err != nil || !ok || p.Run != run || p.URL != "cr://1" || !p.Published.Equal(t0.Add(time.Minute)) || !p.Reminded.IsZero() {
		t.Fatalf("기다리는 실행 = %+v %v %v", p, ok, err)
	}
	reminded := t0.Add(72 * time.Hour)
	if err := j.Remind(run, reminded); err != nil {
		t.Fatal(err)
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}

	j, err = Open(path) // 다음 poll
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	if p, ok, err := j.PendingReview("T-1"); err != nil || !ok || !p.Reminded.Equal(reminded) {
		t.Fatalf("다시 연 뒤 = %+v %v %v", p, ok, err)
	}
	if err := j.Settle("T-1", "merged"); err != nil {
		t.Fatal(err)
	}
	if _, ok, err := j.PendingReview("T-1"); err != nil || ok {
		t.Errorf("병합된 검토 요청이 기다리는 것으로 나옴: %v %v", ok, err)
	}
}

// 기간을 주면 그 뒤에 시작한 실행과 그 실행의 단계, 검토 요청의 결말만 센다.
func TestStats_Since(t *testing.T) {
	j, err := Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	since := time.Date(2026, 12, 2, 0, 0, 0, 0, time.UTC)
	runs := []struct {
		task    string
		started time.Time
		outcome string // 비면 닫지 않는다
		verify  bool
	}{
		{"T-1", since.Add(-time.Hour), "published", true},
		{"T-2", since.Add(-time.Minute), "", true},
		{"T-3", since, "published", true},
		{"T-4", since.Add(time.Hour), "escalated", false},
		{"T-5", since.Add(2 * time.Hour), "", true},
	}
	for _, r := range runs {
		run, err := j.Start(r.task, r.task, r.task == "T-4", r.started)
		if err != nil {
			t.Fatal(err)
		}
		if err := j.Step(run, 1, StepVerify, r.verify, "", r.started, r.started.Add(time.Second)); err != nil {
			t.Fatal(err)
		}
		if r.outcome == "" {
			continue
		}
		if err := j.Finish(run, r.outcome, 1, "cr://"+r.task, "", r.started.Add(time.Minute)); err != nil {
			t.Fatal(err)
		}
	}
	for _, task := range []string{"T-1", "T-3"} {
		if err := j.Settle(task, "merged"); err != nil {
			t.Fatal(err)
		}
	}

	st, err := j.Stats(since)
	if err != nil {
		t.Fatal(err)
	}
	want := Stats{
		Outcomes: []OutcomeStat{
			{Outcome: "escalated", Runs: 1, AvgAttempts: 1, AvgSeconds: 60},
			{Outcome: "published", Runs: 1, AvgAttempts: 1, AvgSeconds: 60},
		},
		Published: 1, FirstTry: 1, Merged: 1, Unfinished: 1,
		Bugs: KindStat{Runs: 1}, Others: KindStat{Runs: 1, Published: 1},
		VerifyPassed: 2, VerifyTotal: 3,
	}
	if !reflect.DeepEqual(st, want) {
		t.Errorf("기간 집계 = %+v\n기대 %+v", st, want)
	}
	all, err := j.Stats(time.Time{})
	if err != nil || all.Published != 2 || all.Merged != 2 || all.Unfinished != 2 || all.VerifyTotal != 5 {
		t.Errorf("전체 집계 = %+v, 오류 = %v", all, err)
	}
}
