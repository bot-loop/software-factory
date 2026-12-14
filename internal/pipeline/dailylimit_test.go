package pipeline

import (
	"context"
	"fmt"
	"slices"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

// logs는 d.Logf가 남긴 줄을 모은다.
func logs(d *Deps) *[]string {
	var out []string
	d.Logf = func(format string, args ...any) { out = append(out, fmt.Sprintf(format, args...)) }
	return &out
}

// startedRun은 at에 시작해 바로 끝난 실행 하나를 저널에 적는다.
func startedRun(t *testing.T, d Deps, taskID string, at time.Time) {
	t.Helper()
	run, err := d.Journal.Start(taskID, "x", false, at)
	if err == nil {
		err = d.Journal.Finish(run, core.OutcomeEscalated, 1, "", "", at)
	}
	if err != nil {
		t.Fatal(err)
	}
}

// 오늘 이미 상한만큼 실행을 시작했으면 poll은 새 일감을 시작하지 않고 그 사실을 로그에 남긴다.
func TestPoll_StopsAtDailyRunLimit(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	d.MaxRunsPerDay = 2
	lines := logs(&d)
	today := d.Now()
	for _, h := range []int{1, 2} {
		startedRun(t, d, fmt.Sprintf("T-%d0", h), today.Add(-time.Duration(h)*time.Hour))
	}

	results, err := Poll(context.Background(), d, 0)
	if err != nil {
		t.Fatal(err)
	}
	if _, started := results["T-1"]; started || len(f.prompts) != 0 {
		t.Errorf("상한에 닿았는데 T-1을 시작함: %+v", results)
	}
	if want := "오늘 시작한 실행이 2개라 새 일감을 시작하지 않습니다 (상한 2)"; !slices.Contains(*lines, want) {
		t.Errorf("로그 = %q", *lines)
	}
}

// 「오늘」은 Now의 시간대로 오늘 0시부터다. 어제 23시에 시작한 실행은 세지 않는다.
func TestPoll_DailyLimitCountsFromLocalMidnight(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	kst := time.FixedZone("KST", 9*60*60)
	d.Now = func() time.Time { return time.Date(2026, 12, 8, 9, 0, 0, 0, kst) }
	d.Agent = writer(f, "ok\n")
	d.MaxRunsPerDay = 2
	for _, at := range []time.Time{time.Date(2026, 12, 7, 23, 0, 0, 0, kst), time.Date(2026, 12, 8, 0, 30, 0, 0, kst)} {
		startedRun(t, d, "T-0", at)
	}

	results, err := Poll(context.Background(), d, 0)
	if err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Errorf("오늘 시작한 실행이 하나뿐인데 T-1을 올리지 않음: %+v, 오류 = %v", results, err)
	}
}

// 재작업도 하루 상한에 든다. 상한에 닿으면 수정 요청이 있어도 반영하지 않는다.
func TestPoll_DailyLimitStopsRework(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n", "ok ok\n")
	ctx := context.Background()
	if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	d.MaxRunsPerDay = 1
	lines := logs(&d)
	f.feedback = []core.Feedback{{Author: "me", Body: "두 번 적어 주세요"}}

	results, err := Poll(ctx, d, 0)
	if err != nil || len(results) != 0 || len(f.prompts) != 1 {
		t.Errorf("상한에 닿았는데 재작업함: %+v, 오류 = %v", results, err)
	}
	if !slices.ContainsFunc(*lines, func(l string) bool { return strings.HasPrefix(l, "오늘 시작한 실행이 1개라 재작업을") }) {
		t.Errorf("로그 = %q", *lines)
	}
}
