package journal

import (
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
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
	for _, column := range []string{"bug", "reminded_at", "settled_at"} {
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
	if err := j.Settle("T-1", "merged", "", time.UnixMilli(3)); err != nil {
		t.Fatal(err)
	}
	if d, err := j.Digest(time.UnixMilli(0)); err != nil || len(d.Merged) != 1 {
		t.Errorf("옛 저널에 적은 병합 = %+v, 오류 = %v", d, err)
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
	if err := j.Settle("T-1", "merged", "", t0); err != nil {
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
		if err := j.Settle(task, "merged", "", since); err != nil {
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

// 요약은 기간 안에 올라간 것, 사람이 봐야 하는 결과로 멈춘 것, 지금 검토를 기다리는 것, 기간 안에 병합이나 닫힘이 확인된 것을 일감 단위로 고른다.
func TestDigest(t *testing.T) {
	j, err := Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	since := time.Date(2026, 12, 2, 0, 0, 0, 0, time.UTC)
	before, after := since.Add(-240*time.Hour), since.Add(time.Hour)
	run := func(task string, started time.Time, outcome string) {
		t.Helper()
		id, err := j.Start(task, task+" 제목", false, started)
		if err != nil {
			t.Fatal(err)
		}
		if outcome == "" {
			return
		}
		if err := j.Finish(id, outcome, 1, "cr://"+task, "", started.Add(time.Minute)); err != nil {
			t.Fatal(err)
		}
	}
	settle := func(task, result string, at time.Time) {
		t.Helper()
		if err := j.Settle(task, result, "", at); err != nil {
			t.Fatal(err)
		}
	}
	run("전에 올리고 기간에 병합", before, "published")
	settle("전에 올리고 기간에 병합", "merged", after)
	run("전에 올리고 전에 병합", before, "published")
	settle("전에 올리고 전에 병합", "merged", since.Add(-time.Hour))
	run("전에 올리고 기간에 닫힘", before, "published")
	settle("전에 올리고 기간에 닫힘", "closed", after)
	run("전에 올리고 전에 닫힘", before, "published")
	settle("전에 올리고 전에 닫힘", "closed", since.Add(-time.Hour))
	run("전에 올리고 아직 대기", before, "published")
	run("기간에 올림", after, "published")
	run("기간에 넘어감", after, "escalated")
	run("전에 넘어감", before, "blocked")
	run("넘어갔다가 올라감", after, "failed")
	run("넘어갔다가 올라감", after.Add(time.Hour), "published")
	run("넘어갔다가 다시 도는 중", after, "no_change")
	run("넘어갔다가 다시 도는 중", after.Add(time.Hour), "")
	run("넘어간 뒤 버려진 실행", after, "blocked")
	run("넘어간 뒤 버려진 실행", after.Add(time.Hour), "interrupted")
	run("닫혔다가 다시 올림", before, "published")
	settle("닫혔다가 다시 올림", "closed", after)
	run("닫혔다가 다시 올림", after.Add(time.Hour), "published")

	d, err := j.Digest(since)
	if err != nil {
		t.Fatal(err)
	}
	ids := func(entries []Entry) []string {
		var out []string
		for _, e := range entries {
			out = append(out, e.TaskID+"/"+e.Outcome)
		}
		return out
	}
	for name, c := range map[string]struct {
		got  []Entry
		want []string
	}{
		"올라감":   {d.Published, []string{"기간에 올림/published", "넘어갔다가 올라감/published", "닫혔다가 다시 올림/published"}},
		"넘어감":   {d.Handed, []string{"기간에 넘어감/escalated", "넘어간 뒤 버려진 실행/blocked"}},
		"검토 대기": {d.Waiting, []string{"전에 올리고 아직 대기/published", "기간에 올림/published", "넘어갔다가 올라감/published", "닫혔다가 다시 올림/published"}},
		"병합":    {d.Merged, []string{"전에 올리고 기간에 병합/published"}},
		"닫힘":    {d.Closed, []string{"전에 올리고 기간에 닫힘/published"}},
	} {
		if got := ids(c.got); !reflect.DeepEqual(got, c.want) {
			t.Errorf("%s = %v, 기대 %v", name, got, c.want)
		}
	}
	if w := d.Waiting[0]; w.Title != "전에 올리고 아직 대기 제목" || w.URL != "cr://전에 올리고 아직 대기" || !w.Ended.Equal(before.Add(time.Minute)) {
		t.Errorf("검토 대기 항목 = %+v", w)
	}
}

// 올라간 실행당 평균 비용은 비용이 적힌(0이 아닌) 올라간 실행으로 낸다. 실행의 비용은 닫을 때 그 단계들의 합이다.
func TestStats_AverageCostOfPublishedRuns(t *testing.T) {
	j, err := Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	at := time.UnixMilli(1000)
	for _, r := range []struct {
		outcome string
		costs   []int64
	}{
		{core.OutcomePublished, []int64{100000, 50000}},
		{core.OutcomePublished, []int64{250000}},
		{core.OutcomePublished, []int64{0}}, // 글자 출력이라 비용을 모름
		{core.OutcomeEscalated, []int64{900000}},
	} {
		run, err := j.Start("T-1", "x", false, at)
		if err != nil {
			t.Fatal(err)
		}
		for i, c := range r.costs {
			if err := j.StepUsage(run, i+1, StepAgent, true, "", at, at, c, 3); err != nil {
				t.Fatal(err)
			}
		}
		if err := j.Finish(run, r.outcome, 1, "", "", at); err != nil {
			t.Fatal(err)
		}
	}
	st, err := j.Stats(time.Time{})
	if err != nil || st.PublishedWithCost != 2 || st.PublishedCostMicros != 400000 {
		t.Errorf("집계 = %+v, 오류 = %v", st, err)
	}
}

func TestOpen_AddsCostColumnsToOlderJournal(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	for _, drop := range []string{"steps DROP COLUMN cost_micros", "steps DROP COLUMN turns", "runs DROP COLUMN cost_micros"} {
		if _, err := j.db.Exec(`ALTER TABLE ` + drop); err != nil {
			t.Fatal(err)
		}
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
	j, err = Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	run, err := j.Start("T-1", "x", false, time.UnixMilli(1))
	if err == nil {
		err = j.StepUsage(run, 1, StepAgent, true, "", time.UnixMilli(1), time.UnixMilli(2), 5, 1)
	}
	if err == nil {
		err = j.Finish(run, core.OutcomePublished, 1, "", "", time.UnixMilli(3))
	}
	if st, serr := j.Stats(time.Time{}); err != nil || serr != nil || st.PublishedCostMicros != 5 {
		t.Errorf("집계 = %+v, 오류 = %v %v", st, err, serr)
	}
}

// context_pages 표가 생기기 전에 만든 저널을 열면 표가 생긴다.
func TestOpen_AddsContextPagesToOldJournal(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := j.db.Exec(`DROP TABLE IF EXISTS context_pages`); err != nil {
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
	var n int
	if err := j.db.QueryRow(`SELECT COUNT(*) FROM sqlite_master WHERE name IN ('context_pages', 'context_pages_run')`).Scan(&n); err != nil || n != 2 {
		t.Errorf("표와 색인 %d개, 오류 = %v", n, err)
	}
}

// 문맥 페이지 행마다 key(id)가 따로 있고, 실행의 시작 시각을 같이 적어 기간으로 거를 수 있다.
func TestContextPages_RecordsIDAndRunStart(t *testing.T) {
	j, err := Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	run, err := j.Start("T-1", "x", false, time.UnixMilli(1234))
	if err == nil {
		err = j.ContextPages(run, []string{"a.md"}, []string{"b.md"})
	}
	if err != nil {
		t.Fatal(err)
	}
	rows, err := j.db.Query(`SELECT c.id, c.started_at, r.started_at FROM context_pages c JOIN runs r ON r.id = c.run_id ORDER BY c.id`)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = rows.Close() }()
	ids := map[int64]bool{}
	for rows.Next() {
		var id, at, runAt int64
		if err := rows.Scan(&id, &at, &runAt); err != nil {
			t.Fatal(err)
		}
		ids[id] = true
		if at != runAt || at != 1234 {
			t.Errorf("행 %d의 started_at = %d, 실행의 started_at = %d", id, at, runAt)
		}
	}
	if err := rows.Err(); err != nil {
		t.Fatal(err)
	}
	if len(ids) != 2 {
		t.Errorf("서로 다른 id %d개, 기대 2개", len(ids))
	}
	if err := j.ContextPages(run+1, []string{"a.md"}, nil); err == nil {
		t.Error("저널에 없는 실행의 문맥 페이지를 오류 없이 넘김")
	}
}

// started_at 열이 생기기 전의 context_pages가 있는 저널을 열면 열이 더해지고 그 뒤로 시각을 적는다.
func TestOpen_AddsContextPagesStartedAtToOlderJournal(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := j.db.Exec(`DROP TABLE context_pages;
CREATE TABLE context_pages (
	run_id  INTEGER NOT NULL REFERENCES runs(id),
	page    TEXT    NOT NULL,
	dropped INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX context_pages_run ON context_pages(run_id);`); err != nil {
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
	run, err := j.Start("T-1", "x", false, time.UnixMilli(77))
	if err == nil {
		err = j.ContextPages(run, []string{"a.md"}, nil)
	}
	if err != nil {
		t.Fatal(err)
	}
	var at int64
	if err := j.db.QueryRow(`SELECT started_at FROM context_pages`).Scan(&at); err != nil || at != 77 {
		t.Errorf("started_at = %d, 오류 = %v", at, err)
	}
}

// 손대지 않은 병합은 일감마다 마지막으로 올린 실행으로 센다. 재작업 전에 올린 실행의 SHA는 병합 시점 head와 견주지 않는다.
func TestStats_CountsUntouchedMerges(t *testing.T) {
	j, err := Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	at := time.UnixMilli(1000)
	publish := func(task, sha string) {
		t.Helper()
		run, err := j.Start(task, "x", false, at)
		if err == nil {
			err = j.Pushed(run, sha)
		}
		if err == nil {
			err = j.Finish(run, core.OutcomePublished, 1, "", "", at)
		}
		if err != nil {
			t.Fatal(err)
		}
	}
	publish("T-1", "a1")
	publish("T-1", "a2") // 재작업
	publish("T-2", "b1")
	publish("T-3", "c1")
	publish("T-4", "") // 이 열이 생기기 전에 올린 실행
	for task, head := range map[string]string{"T-1": "a2", "T-2": "b9", "T-3": "", "T-4": "d1"} {
		if err := j.Settle(task, core.ReviewMerged, head, at); err != nil {
			t.Fatal(err)
		}
	}
	rows, err := j.db.Query(`SELECT task_id, merged_head FROM runs ORDER BY id`)
	if err != nil {
		t.Fatal(err)
	}
	var got []string
	for rows.Next() {
		var task, head string
		if err := rows.Scan(&task, &head); err != nil {
			t.Fatal(err)
		}
		got = append(got, task+"="+head)
	}
	_ = rows.Close()
	if want := []string{"T-1=", "T-1=same", "T-2=changed", "T-3=", "T-4="}; !reflect.DeepEqual(got, want) {
		t.Errorf("merged_head = %q, 기대 %q", got, want)
	}
	st, err := j.Stats(time.Time{})
	if err != nil || st.Merged != 4 || st.MergedKnown != 2 || st.MergedUntouched != 1 {
		t.Errorf("집계 = %+v, 오류 = %v", st, err)
	}
	d, err := j.Digest(time.Time{})
	if err != nil || len(d.Merged) != 4 || d.Merged[0].MergedHead != "same" || d.Merged[1].MergedHead != "changed" {
		t.Errorf("요약의 병합 = %+v, 오류 = %v", d.Merged, err)
	}
}

func TestOpen_AddsMergedHeadColumnsToOlderJournal(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	for _, column := range []string{"pushed_sha", "merged_head"} {
		if _, err := j.db.Exec(`ALTER TABLE runs DROP COLUMN ` + column); err != nil {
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
		err = j.Pushed(run, "a1")
	}
	if err != nil {
		t.Errorf("옛 저널에 SHA를 적지 못함: %v", err)
	}
}

// 버전 열이 없던 저널을 열면 두 열을 더하고 값을 적을 수 있다.
func TestOpen_AddsVersionColumnsToOlderJournal(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	old, err := j.Start("T-0", "x", false, time.UnixMilli(1))
	if err != nil {
		t.Fatal(err)
	}
	for _, column := range []string{"factory_version", "agent_version"} {
		if _, err := j.db.Exec(`ALTER TABLE runs DROP COLUMN ` + column); err != nil {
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
	run, err := j.Start("T-1", "x", false, time.UnixMilli(2))
	if err == nil {
		err = j.Versions(run, "abc123", "9.9.9 (Fake)")
	}
	if err != nil {
		t.Fatalf("옛 저널에 버전을 적지 못함: %v", err)
	}
	for id, want := range map[int64][2]string{old: {"", ""}, run: {"abc123", "9.9.9 (Fake)"}} {
		var factory, agent string
		if err := j.db.QueryRow(`SELECT factory_version, agent_version FROM runs WHERE id = ?`, id).Scan(&factory, &agent); err != nil || factory != want[0] || agent != want[1] {
			t.Errorf("실행 %d: 팩토리 %q, 에이전트 %q, 오류 %v", id, factory, agent, err)
		}
	}
}

func TestJournal_LastRun(t *testing.T) {
	j, err := Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		if err := j.Close(); err != nil {
			t.Error(err)
		}
	}()
	if _, ok, err := j.LastRun(); err != nil || ok {
		t.Fatalf("빈 저널: ok=%v, err=%v", ok, err)
	}
	t0 := time.Date(2026, 12, 17, 9, 0, 0, 0, time.UTC)
	first, err := j.Start("T-1", "앞 실행", false, t0)
	if err != nil {
		t.Fatal(err)
	}
	if err := j.Finish(first, core.OutcomePublished, 1, "", "", t0); err != nil {
		t.Fatal(err)
	}
	last, err := j.Start("T-1", "뒤 실행", false, t0.Add(time.Minute))
	if err != nil {
		t.Fatal(err)
	}
	if err := j.StepUsage(last, 1, StepAgent, true, "", t0, t0, 250000, 3); err != nil {
		t.Fatal(err)
	}
	if err := j.Pushed(last, "abc123"); err != nil {
		t.Fatal(err)
	}
	if err := j.FinishCause(last, core.OutcomeEscalated, "too_large", 2, "", "사유", t0.Add(2*time.Minute)); err != nil {
		t.Fatal(err)
	}
	got, ok, err := j.LastRun()
	if err != nil || !ok {
		t.Fatalf("ok=%v, err=%v", ok, err)
	}
	want := LastRun{Outcome: core.OutcomeEscalated, Cause: "too_large", Attempts: 2, CostMicros: 250000, PushedSHA: "abc123"}
	if got != want {
		t.Errorf("LastRun = %+v, 기대 %+v", got, want)
	}
}

// 일감마다 가장 나중 실행만 본다. 멈췄다가 다시 돌려 올라간 일감은 사람 차례가 아니다.
func TestJournal_Board(t *testing.T) {
	j, err := Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		if err := j.Close(); err != nil {
			t.Error(err)
		}
	}()
	t0 := time.Date(2026, 12, 17, 9, 0, 0, 0, time.UTC)
	end := func(task, outcome, cause string) int64 {
		t.Helper()
		id, err := j.Start(task, task+" 제목", false, t0)
		if err != nil {
			t.Fatal(err)
		}
		if outcome != "" {
			if err := j.FinishCause(id, outcome, cause, 1, "https://example.com/"+task, "", t0.Add(time.Hour)); err != nil {
				t.Fatal(err)
			}
		}
		return id
	}
	end("T-1", core.OutcomeEscalated, core.CauseVerifyExhausted) // 멈췄다가
	end("T-1", core.OutcomePublished, "")                        // 다시 돌려 올라감: 검토 대기
	end("T-2", core.OutcomeEscalated, core.CauseQuestion)        // 사람 차례
	end("T-3", "", "")                                           // 도는 중
	end("T-4", core.OutcomePublished, "")                        // 병합됨: 어디에도 없음
	if err := j.Settle("T-4", "merged", "", t0.Add(2*time.Hour)); err != nil {
		t.Fatal(err)
	}
	end("T-5", core.OutcomeNoChange, core.CauseNoChange) // 어디에도 없음

	running, blocked, waiting, err := j.Board()
	if err != nil {
		t.Fatal(err)
	}
	ids := func(rows []BoardRow) []string {
		var out []string
		for _, r := range rows {
			out = append(out, r.TaskID+":"+r.Cause)
		}
		return out
	}
	if got := ids(running); !reflect.DeepEqual(got, []string{"T-3:"}) || !running[0].Since.Equal(t0) {
		t.Errorf("도는 중 = %v %v", got, running)
	}
	if got := ids(blocked); !reflect.DeepEqual(got, []string{"T-2:question"}) || !blocked[0].Since.Equal(t0.Add(time.Hour)) {
		t.Errorf("사람 차례 = %v", got)
	}
	if got := ids(waiting); !reflect.DeepEqual(got, []string{"T-1:"}) || waiting[0].URL != "https://example.com/T-1" {
		t.Errorf("검토 대기 = %v", got)
	}
}

func TestFindings_KeysNewestFirstWithoutRepeats(t *testing.T) {
	t.Parallel()
	j, err := Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = j.Close() })
	at := time.Unix(1000, 0)
	run, err := j.Start("T-1", "t", false, at)
	if err != nil {
		t.Fatal(err)
	}
	if err := j.Findings(run, 1, StepReview, []string{"a-b", "", "c-d"}, []string{"x", "y", "z"}, at); err != nil {
		t.Fatal(err)
	}
	if err := j.Findings(run, 2, StepReview2, []string{"a-b"}, []string{"x again"}, at); err != nil {
		t.Fatal(err)
	}
	if err := j.Findings(run, 3, StepReview, []string{"a"}, []string{"x", "y"}, at); err == nil {
		t.Error("지적과 지문의 수가 달라도 기록함")
	}
	keys, err := j.FindingKeys(10)
	if err != nil || strings.Join(keys, ",") != "a-b,c-d" {
		t.Errorf("FindingKeys = %q, %v", keys, err)
	}
	if keys, _ := j.FindingKeys(1); len(keys) != 1 {
		t.Errorf("FindingKeys(1) = %q", keys)
	}
}

func TestJournal_ExtractableUsesFirstPublishedRun(t *testing.T) {
	j, err := Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	day := func(d int) time.Time { return time.Date(2026, 12, d, 9, 0, 0, 0, time.UTC) }
	for _, r := range []struct {
		task, base, outcome string
		at                  time.Time
	}{
		{"T-1", "failed", core.OutcomeEscalated, day(1)},
		{"T-1", "first", core.OutcomePublished, day(2)},
		{"T-2", "other", core.OutcomePublished, day(5)},
		{"T-1", "rework", core.OutcomePublished, day(6)},
		{"T-3", "none", core.OutcomeBlocked, day(6)},
	} {
		run, err := j.Start(r.task, "제목 "+r.task, false, r.at)
		if err != nil {
			t.Fatal(err)
		}
		if err := j.BaseSHA(run, r.base); err != nil {
			t.Fatal(err)
		}
		if err := j.Finish(run, r.outcome, 1, "", "", r.at); err != nil {
			t.Fatal(err)
		}
	}
	first := ExtractRow{TaskID: "T-1", Title: "제목 T-1", BaseSHA: "first"}
	second := ExtractRow{TaskID: "T-2", Title: "제목 T-2", BaseSHA: "other"}
	for since, want := range map[time.Time][]ExtractRow{
		{}:     {first, second},
		day(2): {first, second},
		day(3): {second}, // T-1은 처음 올린 때로 견준다
		day(7): nil,
	} {
		got, err := j.Extractable(since)
		if err != nil || !reflect.DeepEqual(got, want) {
			t.Errorf("since %v: %+v, 오류 = %v", since, got, err)
		}
	}
}
