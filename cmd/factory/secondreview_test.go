package main

import (
	"bytes"
	"context"
	"path/filepath"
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

// doctor는 두 번째 리뷰어 명령도 실행 환경에 있는지 본다.
func TestDoctor_ChecksSecondReviewerCommand(t *testing.T) {
	missing := filepath.Join(t.TempDir(), "none")
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\nrepo:\n  url: "+missing+"\n  base: main\n"+
		"tracker:\n  kind: localmd\npublisher:\n  kind: local\nnotifier:\n  kind: log\nagent:\n  command: [\"true\"]\n"+
		"reviewer:\n  command: [sh]\nsecond_reviewer:\n  command: [sf-no-such-second-reviewer]\n"))
	if err != nil {
		t.Fatal(err)
	}
	d, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	_ = doctor(context.Background(), &out, cfg, d, t.TempDir())
	if !strings.Contains(out.String(), "실패\t명령 sf-no-such-second-reviewer") {
		t.Errorf("doctor 출력에 두 번째 리뷰어 명령 확인이 없음:\n%s", out.String())
	}
}

// 두 번째 리뷰어만 claude여도 격리 없는 방식에서 API 키를 알린다.
func TestHostAPIKeyNotice_SecondReviewer(t *testing.T) {
	var cfg config
	cfg.Sandbox.Kind = "host"
	cfg.Agent.Command = []string{"sh"}
	cfg.Reviewer.Command = []string{"sh"}
	cfg.SecondReviewer.Command = []string{"claude", "-p"}
	t.Setenv(apiKeyEnv, "sk-ant-test-value")
	if got := hostAPIKeyNotice(cfg); got == "" {
		t.Error("두 번째 리뷰어가 claude인데 알리지 않음")
	}
}
