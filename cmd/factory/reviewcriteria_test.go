package main

import (
	"strings"
	"testing"
)

func TestBuild_ReviewCriteria(t *testing.T) {
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\nreviewer:\n  command: [sh]\n  criteria: true\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	d, err := build(cfg, root, nil, "")
	if err != nil || !d.ReviewCriteria {
		t.Fatalf("ReviewCriteria = %v, 오류 = %v", d.ReviewCriteria, err)
	}

	cfg, root, err = loadConfig(writeConfig(t, "sandbox:\n  kind: host\nreviewer:\n  criteria: true\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := build(cfg, root, nil, ""); err == nil || !strings.Contains(err.Error(), "reviewer.criteria를 쓰려면 reviewer.command가 필요합니다") {
		t.Errorf("오류 = %v", err)
	}
}
