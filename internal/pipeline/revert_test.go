package pipeline

import (
	"context"
	"errors"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

// revertFakes는 결과물 창구에 병합 커밋과 되돌림 여부를 더한다.
type revertFakes struct {
	*fakes
	merge    string
	reverted bool
	err      error
	asked    []time.Time // Reverted에 넘긴 since
	mergeErr error       // 있으면 MergeCommit 한 번이 이 오류로 실패한다
	merges   int         // MergeCommit을 부른 수
	mergedAt time.Time   // MergeCommit이 알릴 병합한 때. 영값이면 모름
}

func (r *revertFakes) MergeCommit(context.Context, string) (string, time.Time, error) {
	r.merges++
	if err := r.mergeErr; err != nil {
		r.mergeErr = nil
		return "", time.Time{}, err
	}
	return r.merge, r.mergedAt, nil
}

func (r *revertFakes) Reverted(_ context.Context, base, sha string, since time.Time) (bool, error) {
	if base != "main" || sha != r.merge {
		return false, errors.New("다른 base나 커밋을 물음: " + base + " " + sha)
	}
	r.asked = append(r.asked, since)
	return r.reverted, r.err
}

func revertAlerts(f *fakes) []string {
	var out []string
	for _, msg := range f.notified {
		if strings.HasPrefix(msg, "[되돌림]") {
			out = append(out, msg)
		}
	}
	return out
}

func revertSetup(t *testing.T, days int) (Deps, *revertFakes, func(time.Duration)) {
	t.Helper()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	advance := clock(&d)
	r := &revertFakes{fakes: f, merge: "f2d7c2303c2dac86aebba8ed2351daa0b8f8a006"}
	d.Publisher = r
	d.RevertWatch = time.Duration(days) * day
	if _, err := Poll(context.Background(), d, 0); err != nil {
		t.Fatal(err)
	}
	f.settled = map[string]string{"factory/T-1": core.ReviewMerged}
	return d, r, advance
}

// 병합을 확인한 poll부터 날수 안에서 되돌림을 묻고, 되돌려졌으면 한 번 적고 알린다.
func TestPoll_RecordsRevertOnce(t *testing.T) {
	t.Parallel()
	d, r, advance := revertSetup(t, 14)
	ctx := context.Background()
	if _, err := Poll(ctx, d, 0); err != nil || len(r.asked) != 1 || !r.asked[0].Equal(d.Now()) {
		t.Fatalf("병합을 확인한 poll에서 물음 %v, 오류 %v", r.asked, err)
	}
	r.err = errors.New("서버 오류")
	if _, err := Poll(ctx, d, 0); err != nil {
		t.Errorf("묻다가 난 오류로 poll이 멈춤: %v", err)
	}
	r.err = nil
	r.reverted = true
	advance(day)
	for i := 0; i < 2; i++ {
		if _, err := Poll(ctx, d, 0); err != nil {
			t.Fatal(err)
		}
	}
	want := "[되돌림] T-1 hello 추가\n병합 커밋 f2d7c2303c2d이 base에서 되돌려졌습니다: cr://factory/T-1"
	if got := revertAlerts(r.fakes); len(got) != 1 || got[0] != want {
		t.Errorf("알림 = %q", got)
	}
	if len(r.asked) != 3 {
		t.Errorf("적은 뒤에도 물음: %d회", len(r.asked))
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || st.MergeKnown != 1 || st.Reverted != 1 {
		t.Errorf("집계 = %d/%d, 오류 = %v", st.Reverted, st.MergeKnown, err)
	}
}

// 날수가 지나면 묻지 않는다.
func TestPoll_RevertWatchEnds(t *testing.T) {
	t.Parallel()
	d, r, advance := revertSetup(t, 14)
	if _, err := Poll(context.Background(), d, 0); err != nil {
		t.Fatal(err)
	}
	advance(14*day + time.Minute)
	if _, err := Poll(context.Background(), d, 0); err != nil || len(r.asked) != 1 {
		t.Errorf("날수가 지났는데 물음: %d회, 오류 %v", len(r.asked), err)
	}
}

// 키를 적지 않으면 병합 커밋을 적지도 묻지도 않는다.
func TestPoll_RevertWatchOffByDefault(t *testing.T) {
	t.Parallel()
	d, r, _ := revertSetup(t, 0)
	if _, err := Poll(context.Background(), d, 0); err != nil || len(r.asked) != 0 {
		t.Errorf("물음 %d회, 오류 %v", len(r.asked), err)
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || st.Merged != 1 || st.MergeKnown != 0 {
		t.Errorf("집계 = %+v, 오류 = %v", st, err)
	}
}

// 병합 커밋을 묻다가 실패하면 다음 poll에서 다시 묻고, 알게 되면 되돌림을 본다.
func TestPoll_AsksMergeCommitAgain(t *testing.T) {
	t.Parallel()
	d, r, _ := revertSetup(t, 14)
	r.mergeErr = errors.New("서버 오류")
	r.reverted = true
	for i := 0; i < 2; i++ {
		if _, err := Poll(context.Background(), d, 0); err != nil {
			t.Fatal(err)
		}
	}
	if got := revertAlerts(r.fakes); len(got) != 1 || r.merges != 2 {
		t.Errorf("알림 = %q, 병합 커밋을 물은 수 %d", got, r.merges)
	}
}

// 병합 없이 닫힌 검토 요청은 병합 커밋을 묻지 않는다.
func TestPoll_ClosedDoesNotAskMergeCommit(t *testing.T) {
	t.Parallel()
	d, r, _ := revertSetup(t, 14)
	r.settled = map[string]string{"factory/T-1": core.ReviewClosed}
	if _, err := Poll(context.Background(), d, 0); err != nil || r.merges != 0 || len(r.asked) != 0 {
		t.Errorf("병합 커밋 %d회, 되돌림 %d회 물음, 오류 %v", r.merges, len(r.asked), err)
	}
}

// 되돌림은 병합한 때 뒤의 커밋에서 찾는다. 병합을 확인하기 전에 되돌린 커밋도 보인다.
func TestPoll_RevertSinceMergedAt(t *testing.T) {
	t.Parallel()
	d, r, _ := revertSetup(t, 14)
	r.mergedAt = d.Now().Add(-30 * time.Minute)
	if _, err := Poll(context.Background(), d, 0); err != nil || len(r.asked) != 1 || !r.asked[0].Equal(r.mergedAt) {
		t.Errorf("물은 since = %v, 기대 %v, 오류 = %v", r.asked, r.mergedAt, err)
	}
}
