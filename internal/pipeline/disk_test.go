package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

// 남은 공간이 min_free_mb보다 적으면 poll은 새 일감을 시작하지 않고, 알림은 부족해질 때마다 한 번 보낸다.
func TestPoll_LowDisk(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	d.MinFreeBytes = 100 << 20
	free := uint64(10 << 20)
	d.FreeBytes = func() (uint64, error) { return free, nil }
	lines := logs(&d)
	ctx := context.Background()

	for range 2 {
		results, err := Poll(ctx, d, 0)
		if err != nil {
			t.Fatal(err)
		}
		if _, started := results["T-1"]; started || len(f.prompts) != 0 {
			t.Fatalf("디스크가 부족한데 T-1을 시작함: %+v", results)
		}
	}
	if len(f.notified) != 1 || !strings.Contains(f.notified[0], "디스크") {
		t.Errorf("두 번 돌렸는데 알림 = %q, 디스크 알림 한 번이어야 합니다", f.notified)
	}
	if want := "남은 디스크가 10MB라 새 일감을 시작하지 않습니다 (하한 100MB)"; !slices.Contains(*lines, want) {
		t.Errorf("로그 = %q", *lines)
	}

	// 공간이 돌아오면 시작하고, 다시 부족해지면 한 번 더 알린다.
	free = 200 << 20
	if results, err := Poll(ctx, d, 0); err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("공간이 충분한데 T-1을 올리지 않음: %+v, 오류 = %v", results, err)
	}
	free = 10 << 20
	t2 := ready("T-2")
	f.tracker.tasks["T-2"] = &t2
	if _, err := Poll(ctx, d, 0); err != nil {
		t.Fatal(err)
	}
	if len(f.notified) != 3 { // 디스크, 올림, 다시 디스크
		t.Errorf("알림 = %q", f.notified)
	}
}

// MinFreeBytes가 0이면 남은 공간을 재지 않는다.
func TestPoll_DiskCheckOff(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	d.FreeBytes = func() (uint64, error) { t.Fatal("하한이 없는데 남은 공간을 쟀습니다"); return 0, nil }
	if results, err := Poll(context.Background(), d, 0); err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Errorf("결과 = %+v, 오류 = %v", results, err)
	}
}

// Clean은 결말이 난 일감의 작업 폴더만 지운다.
func TestClean(t *testing.T) {
	t.Parallel()
	d, _ := setup(t)
	at := time.Date(2026, 12, 8, 9, 0, 0, 0, time.UTC)
	finished := func(id, outcome string) int64 {
		run, err := d.Journal.Start(id, id, false, at)
		if err == nil {
			err = d.Journal.Finish(run, outcome, 1, "", "", at)
		}
		if err != nil {
			t.Fatal(err)
		}
		return run
	}
	settle := func(id, result string) {
		if err := d.Journal.Settle(id, result, "", at); err != nil {
			t.Fatal(err)
		}
	}
	finished("merged", core.OutcomePublished)
	settle("merged", core.ReviewMerged)
	finished("closed", core.OutcomePublished)
	settle("closed", core.ReviewClosed)
	finished("waiting", core.OutcomePublished) // 검토 대기
	finished("escalated", core.OutcomeEscalated)
	if _, err := d.Journal.Start("open", "open", false, at); err != nil { // 닫히지 않은 실행
		t.Fatal(err)
	}
	finished("again", core.OutcomePublished) // 병합 뒤 다시 열린 일감
	settle("again", core.ReviewMerged)
	if _, err := d.Journal.Start("again", "again", false, at); err != nil {
		t.Fatal(err)
	}
	finished("A/1", core.OutcomePublished) // A/1과 A-1은 같은 폴더 A-1을 쓴다
	settle("A/1", core.ReviewMerged)
	finished("A-1", core.OutcomeEscalated)

	names := []string{"merged", "closed", "waiting", "escalated", "open", "again", "A-1", "scout", "unknown"}
	for _, name := range names {
		if err := os.MkdirAll(filepath.Join(d.WorkRoot, name, "repo"), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	// 준비 명령이 남긴 읽기 전용 폴더도 지운다.
	locked := filepath.Join(d.WorkRoot, "merged", "repo", "mod")
	if err := os.MkdirAll(locked, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(locked, "x"), nil, 0o444); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(locked, 0o555); err != nil {
		t.Fatal(err)
	}

	removed, err := Clean(context.Background(), d)
	if err != nil {
		t.Fatal(err)
	}
	if want := []string{"closed", "merged"}; !slices.Equal(removed, want) {
		t.Errorf("지운 폴더 = %v, 기대 %v", removed, want)
	}
	left, err := os.ReadDir(d.WorkRoot)
	if err != nil {
		t.Fatal(err)
	}
	var got []string
	for _, e := range left {
		got = append(got, e.Name())
	}
	if want := []string{"A-1", "again", "escalated", "open", "scout", "unknown", "waiting"}; !slices.Equal(got, want) {
		t.Errorf("남은 폴더 = %v, 기대 %v", got, want)
	}
}

// 작업 폴더가 아직 없으면 지울 것이 없다.
func TestClean_NoWorkRoot(t *testing.T) {
	t.Parallel()
	d, _ := setup(t)
	if removed, err := Clean(context.Background(), d); err != nil || len(removed) != 0 {
		t.Errorf("지운 폴더 = %v, 오류 = %v", removed, err)
	}
}

// 남은 공간이 하한과 같으면 부족으로 보지 않는다.
func TestPoll_DiskAtLimitStarts(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	d.MinFreeBytes = 100 << 20
	d.FreeBytes = func() (uint64, error) { return 100 << 20, nil }
	if results, err := Poll(context.Background(), d, 0); err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Errorf("남은 공간이 하한과 같은데 결과 = %+v, 오류 = %v", results, err)
	}
}

// 남은 공간이 부족하면 재작업도 시작하지 않는다.
func TestRework_LowDisk(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n", "ok ok\n")
	ctx := context.Background()
	if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	d.MinFreeBytes = 100 << 20
	d.FreeBytes = func() (uint64, error) { return 10 << 20, nil }
	lines := logs(&d)
	f.feedback = []core.Feedback{{Author: "me", Body: "두 번 적어 주세요"}}
	results, err := Poll(ctx, d, 0)
	if err != nil || len(results) != 0 || len(f.prompts) != 1 {
		t.Errorf("디스크가 부족한데 재작업함: %+v, 오류 = %v, 에이전트 호출 %d번", results, err, len(f.prompts))
	}
	if want := "남은 디스크가 10MB라 재작업을 시작하지 않습니다 (하한 100MB)"; !slices.Contains(*lines, want) {
		t.Errorf("로그 = %q", *lines)
	}
}

// 결말이 난 일감 이름의 파일과 심볼릭 링크는 작업 폴더가 아니므로 두고, 링크 너머도 건드리지 않는다.
func TestClean_SkipsNonDirectories(t *testing.T) {
	t.Parallel()
	d, _ := setup(t)
	at := time.Date(2026, 12, 8, 9, 0, 0, 0, time.UTC)
	for _, id := range []string{"FILE", "LINK", "DONE"} {
		run, err := d.Journal.Start(id, id, false, at)
		if err == nil {
			err = d.Journal.Finish(run, core.OutcomePublished, 1, "", "", at)
		}
		if err == nil {
			err = d.Journal.Settle(id, core.ReviewMerged, "", at)
		}
		if err != nil {
			t.Fatal(err)
		}
	}
	outside := filepath.Join(t.TempDir(), "keep")
	if err := os.MkdirAll(filepath.Join(d.WorkRoot, "DONE"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(outside, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(outside, "precious"), []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(d.WorkRoot, "FILE"), []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(d.WorkRoot, "LINK")); err != nil {
		t.Fatal(err)
	}
	removed, err := Clean(context.Background(), d)
	if err != nil || !slices.Equal(removed, []string{"DONE"}) {
		t.Errorf("지운 폴더 = %v, 오류 = %v", removed, err)
	}
	for _, name := range []string{filepath.Join(d.WorkRoot, "FILE"), filepath.Join(d.WorkRoot, "LINK"), filepath.Join(outside, "precious")} {
		if _, err := os.Lstat(name); err != nil {
			t.Errorf("%s가 없어졌습니다: %v", name, err)
		}
	}
}
