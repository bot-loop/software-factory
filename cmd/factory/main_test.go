package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// 그대로 build를 통과하는 설정이다. 각 테스트는 여기서 sandbox 부분만 바꿔 쓴다.
const validRest = `
repo:
  url: https://example.com/repo.git
  base: main
tracker:
  kind: localmd
publisher:
  kind: local
notifier:
  kind: log
agent:
  command: ["true"]
`

func writeConfig(t *testing.T, body string) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "factory.yaml")
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
	return path
}

func TestStateDir(t *testing.T) {
	root := filepath.Join(string(filepath.Separator), "proj")
	absolute := filepath.Join(string(filepath.Separator), "var", "factory")
	cases := []struct {
		name    string
		workDir string
		want    string
	}{
		{"work_dir 없음", "", filepath.Join(root, ".factory")},
		{"절대 경로", absolute, absolute},
		{"상대 경로", filepath.Join("state", "f"), filepath.Join(root, "state", "f")},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			if got := stateDir(config{WorkDir: c.workDir}, root); got != c.want {
				t.Errorf("stateDir(work_dir=%q) = %q, 기대 %q", c.workDir, got, c.want)
			}
		})
	}
}

func TestLoadConfig(t *testing.T) {
	path := writeConfig(t, "sandbox:\n  kind: host\nwork_dir: state\n"+validRest)
	cfg, root, err := loadConfig(path)
	if err != nil {
		t.Fatalf("올바른 설정을 읽지 못했습니다: %v", err)
	}
	if cfg.Sandbox.Kind != "host" || cfg.WorkDir != "state" || cfg.Repo.Base != "main" {
		t.Errorf("읽은 값이 다릅니다: %+v", cfg)
	}
	if want := filepath.Dir(path); root != want {
		t.Errorf("root = %q, 기대 %q", root, want)
	}
}

func TestLoadConfigRejectsUnknownField(t *testing.T) {
	cases := map[string]string{
		"최상위":       "sandbox:\n  kind: host\nno_such_field: 1\n" + validRest,
		"sandbox 안": "sandbox:\n  kind: host\n  agent_netwrok: true\n" + validRest,
	}
	for name, body := range cases {
		t.Run(name, func(t *testing.T) {
			path := writeConfig(t, body)
			_, _, err := loadConfig(path)
			if err == nil {
				t.Fatal("모르는 항목이 든 설정을 받아들였습니다")
			}
			if !strings.Contains(err.Error(), "not found in type") {
				t.Errorf("모르는 항목 때문에 난 오류가 아닙니다: %v", err)
			}
			if !strings.Contains(err.Error(), path) {
				t.Errorf("오류에 설정 파일 경로가 없습니다: %v", err)
			}
		})
	}
}

func TestBuild(t *testing.T) {
	// 환경에 토큰이 있든 없든 같은 결과가 나오게 한다. 이 설정들은 github를 쓰지 않는다.
	t.Setenv(tokenEnv, "")

	cases := []struct {
		name    string
		sandbox string
		wantErr string // 비어 있으면 성공해야 한다
	}{
		{"host", "sandbox:\n  kind: host\n", ""},
		{"docker", "sandbox:\n  kind: docker\n  image: img\n  agent_env: [OTHER_KEY]\n", ""},
		{"sandbox.kind 없음", "", `sandbox.kind ""를 모릅니다`},
		{"agent_env에 GITHUB_TOKEN", "sandbox:\n  kind: docker\n  image: img\n  agent_env: [OTHER_KEY, GITHUB_TOKEN]\n",
			"sandbox.agent_env에 GITHUB_TOKEN를 넣을 수 없습니다"},
		{"agent_env에 JIRA_API_TOKEN", "sandbox:\n  kind: docker\n  image: img\n  agent_env: [JIRA_API_TOKEN]\n",
			"sandbox.agent_env에 JIRA_API_TOKEN를 넣을 수 없습니다"},
		{"host에 agent_allow", "sandbox:\n  kind: host\n  agent_allow: [example.com]\n",
			"sandbox.kind가 host면"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			cfg, root, err := loadConfig(writeConfig(t, c.sandbox+validRest))
			if err != nil {
				t.Fatal(err)
			}
			_, err = build(cfg, root, nil, "")
			if c.wantErr == "" {
				if err != nil {
					t.Fatalf("올바른 설정을 거절했습니다: %v", err)
				}
				return
			}
			if err == nil {
				t.Fatal("거절해야 할 설정을 받아들였습니다")
			}
			if !strings.Contains(err.Error(), c.wantErr) {
				t.Errorf("오류 = %q, %q가 들어 있어야 합니다", err, c.wantErr)
			}
		})
	}
}
