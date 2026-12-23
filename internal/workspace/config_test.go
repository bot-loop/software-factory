package workspace

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
)

func gitIn(t *testing.T, dir string, args ...string) {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	cmd.Env = append(os.Environ(), "GIT_CONFIG_GLOBAL="+os.DevNull, "GIT_CONFIG_SYSTEM="+os.DevNull,
		"GIT_AUTHOR_NAME=t", "GIT_AUTHOR_EMAIL=t@example.com", "GIT_COMMITTER_NAME=t", "GIT_COMMITTER_EMAIL=t@example.com")
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("git %v: %v: %s", args, err, out)
	}
}

// configRepo는 HEAD에 files를 커밋한 저장소를 만든다.
func configRepo(t *testing.T, files map[string]string) string {
	t.Helper()
	dir := t.TempDir()
	gitIn(t, dir, "init", "--quiet", "-b", "main")
	for name, body := range files {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	gitIn(t, dir, "add", "-A")
	gitIn(t, dir, "commit", "--quiet", "--allow-empty", "-m", "init")
	return dir
}

// 멈춤이나 시간 상한으로 git이 끝나면 설정 오류가 아니라 그 ctx 오류다.
func TestReadConfig_StoppedIsNotConfigError(t *testing.T) {
	dir := configRepo(t, map[string]string{ConfigPath: "verify:\n  - true\n"})
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	_, err := readConfig(ctx, dir, "HEAD")
	if errors.Is(err, ErrConfig) || !errors.Is(err, context.Canceled) {
		t.Errorf("오류 = %v", err)
	}
}

// 파일이 정말 없을 때만 설정 오류다.
func TestReadConfig_MissingFileIsConfigError(t *testing.T) {
	dir := configRepo(t, map[string]string{"a.txt": "a\n"})
	if _, err := readConfig(context.Background(), dir, "HEAD"); !errors.Is(err, ErrConfig) {
		t.Errorf("오류 = %v", err)
	}
	if _, err := readConfig(context.Background(), configRepo(t, map[string]string{ConfigPath: "verify:\n  - true\n"}), "HEAD"); err != nil {
		t.Errorf("있는 설정을 읽지 못함: %v", err)
	}
}

// 점검의 done은 한 줄이어야 하고 scope는 읽을 수 있는 경로 규칙이어야 한다.
func TestReadConfig_CheckDoneAndScope(t *testing.T) {
	base := "verify:\n  - \"true\"\nchecks:\n  - name: 보강\n    run: \"true\"\n"
	for extra, wantErr := range map[string]bool{
		"    done: [기준을 낮추지 않는다]\n    scope: [\"internal/**\", \"*_test.go\"]\n": false,
		"    done: [\"\"]\n":            true,
		"    done: [\"한 줄\\n두 줄\"]\n":   true,
		"    scope: [\"a`b\"]\n":        true,
		"    scope: [\"internal/[\"]\n": true,
	} {
		cfg, err := readConfig(context.Background(), configRepo(t, map[string]string{ConfigPath: base + extra}), "HEAD")
		if (err != nil) != wantErr || (err != nil && !errors.Is(err, ErrConfig)) {
			t.Errorf("%q: 오류 = %v, 기대 오류 %v", extra, err, wantErr)
		}
		if err == nil && (len(cfg.Checks[0].Done) != 1 || len(cfg.Checks[0].Scope) != 2) {
			t.Errorf("읽은 점검 = %+v", cfg.Checks[0])
		}
	}
}

// 전체 점검 주기와 점검의 every, paths는 정해진 범위 안이어야 한다.
func TestReadConfig_CheckSchedule(t *testing.T) {
	base := "verify:\n  - \"true\"\nchecks:\n  - name: 점검\n    run: \"true\"\n"
	for extra, wantErr := range map[string]bool{
		"    every: 365\n    paths: [\"*.go\"]\n": false,
		"    every: 0\nchecks_full_every: 365\n":  false,
		"    every: -1\n":                         true,
		"    every: 366\n":                        true,
		"    paths: [\"a/../b\"]\n":               true,
		"checks_full_every: -1\n":                 true,
		"checks_full_every: 366\n":                true,
	} {
		_, err := readConfig(context.Background(), configRepo(t, map[string]string{ConfigPath: base + extra}), "HEAD")
		if (err != nil) != wantErr || (err != nil && !errors.Is(err, ErrConfig)) {
			t.Errorf("%q: 오류 = %v, 기대 오류 %v", extra, err, wantErr)
		}
	}
}
