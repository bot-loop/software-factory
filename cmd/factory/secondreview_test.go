package main

import (
	"strings"
	"testing"
)

func TestBuild_SecondReviewer(t *testing.T) {
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\nreviewer:\n  command: [sh]\nsecond_reviewer:\n  command: [cat]\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	d, err := build(cfg, root, nil, "")
	if err != nil || d.SecondReviewer == nil {
		t.Fatalf("SecondReviewer = %v, 오류 = %v", d.SecondReviewer, err)
	}

	cfg, root, err = loadConfig(writeConfig(t, "sandbox:\n  kind: host\nsecond_reviewer:\n  command: [cat]\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := build(cfg, root, nil, ""); err == nil || !strings.Contains(err.Error(), "second_reviewer를 쓰려면 reviewer.command가 필요합니다") {
		t.Errorf("오류 = %v", err)
	}
}
