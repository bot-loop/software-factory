package main

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"gopkg.in/yaml.v3"
)

func TestSuggest(t *testing.T) {
	cases := []struct {
		name    string
		files   []string
		scripts []string
		setup   []string
		verify  []string
	}{
		{"Go", []string{"go.mod", "main.go"}, nil, []string{"go mod download"}, []string{`test -z "$("$(go env GOROOT)/bin/gofmt" -l . | tee /dev/stderr)"`, "go vet ./...", "go test ./..."}},
		{"pnpm은 있는 스크립트만", []string{"package.json", "pnpm-lock.yaml"}, []string{"test", "dev", "lint"},
			[]string{"pnpm install --frozen-lockfile"}, []string{"pnpm run lint", "pnpm run test"}},
		{"npm에 스크립트가 없으면 검증이 빔", []string{"package.json"}, nil, []string{"npm ci"}, nil},
		{"Gradle", []string{"gradlew", "build.gradle.kts"}, nil, []string{"./gradlew --no-daemon testClasses"}, []string{"./gradlew --no-daemon --offline test"}},
		{"모르는 레포", []string{"README.md"}, nil, nil, nil},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			got := suggest(c.files, c.scripts)
			if !slices.Equal(got.Setup, c.setup) || !slices.Equal(got.Verify, c.verify) {
				t.Errorf("준비 = %q, 검증 = %q", got.Setup, got.Verify)
			}
		})
	}
}

func gitIn(t *testing.T, dir string, args ...string) {
	t.Helper()
	cmd := exec.Command("git", append([]string{"-c", "user.name=t", "-c", "user.email=t@example.com"}, args...)...)
	cmd.Dir = dir
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("git %v: %v: %s", args, err, out)
	}
}

func TestInitProject(t *testing.T) {
	t.Setenv("GIT_CONFIG_GLOBAL", os.DevNull)
	t.Setenv("GIT_CONFIG_SYSTEM", os.DevNull)
	origin := filepath.Join(t.TempDir(), "my-service")
	if err := os.MkdirAll(origin, 0o755); err != nil {
		t.Fatal(err)
	}
	gitIn(t, origin, "init", "--quiet", "-b", "develop")
	if err := os.WriteFile(filepath.Join(origin, "go.mod"), []byte("module x\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	gitIn(t, origin, "add", "-A")
	gitIn(t, origin, "commit", "--quiet", "-m", "init")
	dir := filepath.Join(t.TempDir(), "proj")

	if err := initProject(context.Background(), []string{origin, dir}); err != nil {
		t.Fatal(err)
	}
	cfg, _, err := loadConfig(filepath.Join(dir, "factory.yaml"))
	if err != nil {
		t.Fatalf("만든 프로젝트 설정을 읽지 못함: %v", err)
	}
	if cfg.Repo.URL != origin || cfg.Repo.Base != "develop" || cfg.Tracker.Kind != "localmd" || cfg.Sandbox.Kind != "docker" {
		t.Errorf("설정 = %+v", cfg)
	}
	raw, err := os.ReadFile(filepath.Join(dir, "target.factory.yaml"))
	if err != nil {
		t.Fatal(err)
	}
	var target struct {
		Setup  []string `yaml:"setup"`
		Verify []string `yaml:"verify"`
	}
	if err := yaml.Unmarshal(raw, &target); err != nil || len(target.Verify) != 3 || target.Verify[0] != `test -z "$("$(go env GOROOT)/bin/gofmt" -l . | tee /dev/stderr)"` {
		t.Errorf("대상 레포 초안 = %+v, 오류 = %v\n%s", target, err, raw)
	}

	if err := initProject(context.Background(), []string{origin, dir}); err == nil || !strings.Contains(err.Error(), "이미 있습니다") {
		t.Errorf("이미 있는 설정을 덮어쓰려 함: %v", err)
	}
}

func TestProjectConfigForGitHubRepo(t *testing.T) {
	for _, url := range []string{"https://github.com/someone/thing.git", "git@github.com:someone/thing.git", "https://github.com/someone/thing"} {
		var cfg config
		if err := yaml.Unmarshal([]byte(projectConfig(url, "main")), &cfg); err != nil {
			t.Fatal(err)
		}
		if cfg.Tracker.Kind != "github" || cfg.Tracker.Owner != "someone" || cfg.Tracker.Repo != "thing" || cfg.Publisher.Kind != "github" {
			t.Errorf("%s: 설정 = %+v", url, cfg.Tracker)
		}
	}
}

// 브랜치나 계정 이름이 YAML에서 다른 뜻으로 읽히는 글자여도 설정이 그대로 읽혀야 한다.
func TestProjectConfig_QuotesNames(t *testing.T) {
	for _, base := range []string{"release,1", "a{b}", "@next", "null"} {
		path := filepath.Join(t.TempDir(), "factory.yaml")
		if err := os.WriteFile(path, []byte(projectConfig("https://github.com/null/true", base)), 0o644); err != nil {
			t.Fatal(err)
		}
		cfg, _, err := loadConfig(path)
		if err != nil || cfg.Repo.Base != base || cfg.Tracker.Owner != "null" || cfg.Tracker.Repo != "true" {
			t.Errorf("base %q: 설정 = %+v %+v, 오류 = %v", base, cfg.Repo, cfg.Tracker.Owner, err)
		}
	}
}

func TestInitProject_NeedsFolderWhenNameIsUnusable(t *testing.T) {
	t.Chdir(t.TempDir())
	for _, repo := range []string{".", "..", "/"} {
		if err := initProject(context.Background(), []string{repo}); err == nil || !strings.Contains(err.Error(), "폴더 이름") {
			t.Errorf("%q: 오류 = %v", repo, err)
		}
	}
	if entries, _ := os.ReadDir("."); len(entries) != 0 {
		t.Errorf("현재 폴더에 무언가 씀: %v", entries)
	}
}
