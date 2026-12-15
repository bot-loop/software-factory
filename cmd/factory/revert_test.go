package main

import (
	"strings"
	"testing"
	"time"

	"software-factory/internal/journal"
)

func TestPrintStats_Reverts(t *testing.T) {
	var out strings.Builder
	printStats(&out, journal.Stats{Merged: 3, MergeKnown: 2, Reverted: 1}, true)
	if !strings.Contains(out.String(), "\n병합 뒤 되돌림: 1/2\n") {
		t.Errorf("출력:\n%s", out.String())
	}
	out.Reset()
	printStats(&out, journal.Stats{Merged: 3}, true)
	if strings.Contains(out.String(), "되돌림") {
		t.Errorf("병합 커밋을 아는 병합이 없는데 되돌림 줄이 나옴:\n%s", out.String())
	}
}

func TestBuild_RevertWatchDays(t *testing.T) {
	for limits, want := range map[string]time.Duration{"": 0, "limits: {revert_watch_days: 14}\n": 14 * 24 * time.Hour, "limits: {revert_watch_days: -1}\n": -1} {
		cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+limits+validRest))
		if err != nil {
			t.Fatal(err)
		}
		deps, err := build(cfg, root, nil, "")
		if want < 0 {
			if err == nil || !strings.Contains(err.Error(), "limits.revert_watch_days") {
				t.Errorf("%q: 오류 = %v", limits, err)
			}
			continue
		}
		if err != nil || deps.RevertWatch != want {
			t.Errorf("%q: 기간 = %v, 오류 = %v", limits, deps.RevertWatch, err)
		}
	}
}
