package pipeline

import (
	"context"
	"testing"
	"time"

	"software-factory/internal/core"
)

// 올린 커밋 SHA를 저널에 적고, 병합 시점 head가 그것과 같으면 same, 다르면 changed, 모르면 빈 값을 적는다.
func TestSettle_RecordsWhetherMergedHeadMatches(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"), ready("T-2"), ready("T-3"))
	db := costJournal(t, &d)
	d.Agent = writer(f, "ok\n", "ok\n", "ok\n")
	if _, err := Poll(context.Background(), d, 0); err != nil {
		t.Fatal(err)
	}
	pushed := map[string]string{}
	for _, id := range []string{"T-1", "T-2", "T-3"} {
		pushed[id] = git(t, f.origin, "rev-parse", "factory/"+id)
	}
	f.settled = map[string]string{"factory/T-1": core.ReviewMerged, "factory/T-2": core.ReviewMerged, "factory/T-3": core.ReviewMerged}
	f.heads = map[string]string{"factory/T-1": pushed["T-1"], "factory/T-2": "0123456789abcdef0123456789abcdef01234567"}
	if _, err := Poll(context.Background(), d, 0); err != nil {
		t.Fatal(err)
	}

	for id, want := range map[string]string{"T-1": "same", "T-2": "changed", "T-3": ""} {
		var sha, head string
		if err := db.QueryRow(`SELECT pushed_sha, merged_head FROM runs WHERE task_id = ?`, id).Scan(&sha, &head); err != nil {
			t.Fatal(err)
		}
		if sha != pushed[id] || head != want {
			t.Errorf("%s: pushed_sha = %q (올린 것 %q), merged_head = %q, 기대 %q", id, sha, pushed[id], head, want)
		}
	}
	st, err := d.Journal.Stats(time.Time{})
	if err != nil || st.Merged != 3 || st.MergedKnown != 2 || st.MergedUntouched != 1 {
		t.Errorf("집계 = %+v, 오류 = %v", st, err)
	}
}
