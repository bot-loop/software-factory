package main

import (
	"strings"
	"testing"
)

// 리뷰어로 적은 codex exec 명령은 리뷰 폴더가 Git 저장소가 아니라서 --skip-git-repo-check가 없으면 설정을 불러올 때 거부한다 (#145).
func TestBuild_CodexReviewerNeedsSkipGitRepoCheck(t *testing.T) {
	const rest = "repo:\n  url: https://example.com/repo.git\n  base: main\ntracker:\n  kind: localmd\npublisher:\n  kind: local\nnotifier:\n  kind: log\n"
	cases := []struct {
		name    string
		section string
		wantKey string // 비면 통과해야 함
	}{
		{"첫 리뷰어 옵션 없음", "agent:\n  command: [\"true\"]\nreviewer:\n  command: [codex, exec, --json, \"-\"]\n", "reviewer.command"},
		{"첫 리뷰어 경로로 적은 codex", "agent:\n  command: [\"true\"]\nreviewer:\n  command: [/usr/local/bin/codex, exec, \"-\"]\n", "reviewer.command"},
		{"두 번째 리뷰어 옵션 없음", "agent:\n  command: [\"true\"]\nreviewer:\n  command: [sh]\nsecond_reviewer:\n  command: [codex, exec, --json, -s, read-only, \"-\"]\n", "second_reviewer.command"},
		{"명세 검사 옵션 없음", "agent:\n  command: [\"true\"]\nspec_check:\n  command: [codex, exec, --json, \"-\"]\n", "spec_check.command"},
		{"명세 검사 옵션 있음", "agent:\n  command: [\"true\"]\nspec_check:\n  command: [codex, exec, --skip-git-repo-check, \"-\"]\n", ""},
		{"첫 리뷰어 옵션 있음", "agent:\n  command: [\"true\"]\nreviewer:\n  command: [codex, exec, --skip-git-repo-check, \"-\"]\n", ""},
		{"두 번째 리뷰어 옵션 있음", "agent:\n  command: [\"true\"]\nreviewer:\n  command: [sh]\nsecond_reviewer:\n  command: [/opt/bin/codex, exec, --json, --skip-git-repo-check, \"-\"]\n", ""},
		{"codex가 아닌 리뷰어", "agent:\n  command: [\"true\"]\nreviewer:\n  command: [claude, -p, exec]\nsecond_reviewer:\n  command: [codex-wrapper, exec, \"-\"]\n", ""},
		{"exec 없는 codex는 판단하지 않음", "agent:\n  command: [\"true\"]\nreviewer:\n  command: [codex]\n", ""},
		{"구현 에이전트의 codex는 검사하지 않음", "agent:\n  command: [codex, exec, --json, \"-\"]\n", ""},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+rest+c.section))
			if err != nil {
				t.Fatal(err)
			}
			_, err = build(cfg, root, nil, "")
			if c.wantKey == "" {
				if err != nil {
					t.Fatalf("통과해야 하는데 오류 = %v", err)
				}
				return
			}
			if err == nil || !strings.Contains(err.Error(), c.wantKey) || !strings.Contains(err.Error(), "--skip-git-repo-check") {
				t.Fatalf("오류에 %s와 --skip-git-repo-check가 있어야 함, 오류 = %v", c.wantKey, err)
			}
		})
	}
}

// observe_until은 YYYY-MM-DD이고 두 번째 리뷰어가 있어야 한다. 그날 0시가 관찰이 끝나는 때다.
func TestBuild_SecondReviewerObserveUntil(t *testing.T) {
	const rest = "sandbox:\n  kind: host\nrepo:\n  url: https://example.com/repo.git\n  base: main\ntracker:\n  kind: localmd\npublisher:\n  kind: local\nnotifier:\n  kind: log\nagent:\n  command: [\"true\"]\nreviewer:\n  command: [sh]\n"
	for _, c := range []struct{ section, wantErr string }{
		{"second_reviewer:\n  command: [sh]\n  observe_until: \"2027-01-05\"\n", ""},
		{"second_reviewer:\n  command: [sh]\n  observe_until: \"내일\"\n", "YYYY-MM-DD"},
		{"second_reviewer:\n  observe_until: \"2027-01-05\"\n", "second_reviewer.command"},
	} {
		cfg, root, err := loadConfig(writeConfig(t, rest+c.section))
		if err != nil {
			t.Fatal(err)
		}
		d, err := build(cfg, root, nil, "")
		if c.wantErr != "" {
			if err == nil || !strings.Contains(err.Error(), c.wantErr) {
				t.Errorf("%q: 오류 = %v, %q가 있어야 함", c.section, err, c.wantErr)
			}
			continue
		}
		if err != nil || d.SecondObserveUntil.Format("2006-01-02 15:04") != "2027-01-05 00:00" {
			t.Errorf("%q: SecondObserveUntil = %v, 오류 = %v", c.section, d.SecondObserveUntil, err)
		}
	}
}
