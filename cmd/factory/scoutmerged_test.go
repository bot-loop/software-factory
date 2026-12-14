package main

import (
	"strings"
	"testing"
	"time"
)

func TestBuild_ScoutMergedDays(t *testing.T) {
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\nlimits: {scout_merged_days: 7}\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	d, err := build(cfg, root, nil, "")
	if err != nil || d.ScoutMerged != 7*24*time.Hour {
		t.Fatalf("ScoutMerged = %s, 오류 = %v", d.ScoutMerged, err)
	}

	cfg, root, err = loadConfig(writeConfig(t, "sandbox:\n  kind: host\nlimits: {scout_merged_days: -1}\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := build(cfg, root, nil, ""); err == nil || !strings.Contains(err.Error(), "limits.scout_merged_days는 0 이상이어야 합니다") {
		t.Errorf("오류 = %v", err)
	}
}
