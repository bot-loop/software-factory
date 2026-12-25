package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

// examples/personal/poll.sh는 cron, systemd 타이머, launchd가 부르는 유일한 입구다.
// 가짜 factory와 gh를 PATH 앞에 두고 돌려, 토큰을 어디서 읽는지와 명령·로그 파일이 맞는지 본다.
func TestExamples_PollScript(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("sh가 필요하다")
	}
	src, err := os.ReadFile(filepath.Join("..", "..", "examples", "personal", "poll.sh"))
	if err != nil {
		t.Fatal(err)
	}

	setup := func(t *testing.T, ghToken string) (home, seen string, run func(args ...string) error) {
		home = t.TempDir()
		bin := filepath.Join(home, "bin")
		proj := filepath.Join(home, "factory-projects")
		for _, d := range []string{bin, proj} {
			if err := os.MkdirAll(d, 0o755); err != nil {
				t.Fatal(err)
			}
		}
		seen = filepath.Join(home, "seen")
		// 가짜 factory: 받은 인자와 환경을 적는다.
		writeExec(t, filepath.Join(bin, "factory"), "#!/bin/sh\n"+
			"{ echo \"args=$*\"; echo \"gh=${GITHUB_TOKEN:-}\"; echo \"hook=${DIGEST_WEBHOOK:-}\"; echo \"api=${ANTHROPIC_API_KEY:-}\"; echo \"pwd=$(pwd)\"; echo \"user=${USER:-}\"; echo \"claude=${CLAUDE_CODE_OAUTH_TOKEN:-}\"; } > \""+seen+"\"\n")
		gh := "#!/bin/sh\nexit 1\n"
		if ghToken != "" {
			gh = "#!/bin/sh\n[ \"$*\" = \"auth token -u me\" ] && echo " + ghToken + " && exit 0\nexit 1\n"
		}
		writeExec(t, filepath.Join(bin, "gh"), gh)
		script := filepath.Join(proj, "poll.sh")
		if err := os.WriteFile(script, []byte(strings.ReplaceAll(string(src), "<계정>", "me")), 0o644); err != nil {
			t.Fatal(err)
		}
		run = func(args ...string) error {
			cmd := exec.Command("sh", append([]string{script}, args...)...)
			cmd.Env = []string{"HOME=" + home, "PATH=" + bin + ":/usr/bin:/bin", "ANTHROPIC_API_KEY=sk-should-be-dropped"}
			return cmd.Run()
		}
		return home, seen, run
	}
	readSeen := func(t *testing.T, path string) string {
		t.Helper()
		b, err := os.ReadFile(path)
		if err != nil {
			t.Fatalf("factory가 불리지 않았습니다: %v", err)
		}
		return string(b)
	}

	t.Run("토큰 파일이 gh보다 먼저", func(t *testing.T) {
		home, seen, run := setup(t, "from-gh")
		conf := filepath.Join(home, ".config", "factory")
		if err := os.MkdirAll(conf, 0o700); err != nil {
			t.Fatal(err)
		}
		for name, v := range map[string]string{"github-token": "from-file", "digest-webhook": "https://example.com/hook"} {
			if err := os.WriteFile(filepath.Join(conf, name), []byte(v+"\n"), 0o600); err != nil {
				t.Fatal(err)
			}
		}
		if err := run(); err != nil {
			t.Fatal(err)
		}
		got := readSeen(t, seen)
		// 환경에 USER가 없어도 claude가 로그인을 읽도록 poll.sh가 채운다
		if strings.Contains(got, "user=\n") {
			t.Errorf("USER를 채우지 않았습니다:\n%s", got)
		}
		for _, want := range []string{"args=-C . poll\n", "gh=from-file\n", "hook=https://example.com/hook\n", "api=\n", "pwd=" + filepath.Join(home, "factory-projects")} {
			if !strings.Contains(got, want) {
				t.Errorf("%q가 없습니다:\n%s", want, got)
			}
		}
	})

	t.Run("파일이 없으면 gh 계정 토큰, 명령별 로그", func(t *testing.T) {
		home, seen, run := setup(t, "from-gh")
		if err := run("digest", "-since", "7d"); err != nil {
			t.Fatal(err)
		}
		got := readSeen(t, seen)
		for _, want := range []string{"args=-C . digest -since 7d\n", "gh=from-gh\n"} {
			if !strings.Contains(got, want) {
				t.Errorf("%q가 없습니다:\n%s", want, got)
			}
		}
		if _, err := os.Stat(filepath.Join(home, "factory-projects", "digest-cron.log")); err != nil {
			t.Errorf("digest의 로그가 digest-cron.log가 아닙니다: %v", err)
		}
	})

	t.Run("토큰이 어디에도 없으면 로그를 남기고 멈춤", func(t *testing.T) {
		home, seen, run := setup(t, "")
		if err := run(); err == nil {
			t.Fatal("종료 코드 0으로 끝났습니다")
		}
		if _, err := os.Stat(seen); err == nil {
			t.Error("토큰 없이 factory를 불렀습니다")
		}
		log, _ := os.ReadFile(filepath.Join(home, "factory-projects", "poll.log"))
		if !strings.Contains(string(log), "GitHub 토큰이 없습니다") {
			t.Errorf("poll.log에 까닭이 없습니다: %q", log)
		}
	})
}

// 2026-12-18 QA. 토큰 파일을 윈도 편집기나 클립보드로 만들면 CR이 붙고, 빈 파일이면 gh 대체를 건너뛰었다.
// 읽지 못하는 파일은 로그 재지정 전에 멈춰 cron에서 까닭이 사라졌다.
func TestExamples_PollScriptTokenFiles(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("sh가 필요하다")
	}
	src, err := os.ReadFile(filepath.Join("..", "..", "examples", "personal", "poll.sh"))
	if err != nil {
		t.Fatal(err)
	}
	setup := func(t *testing.T, files map[string]string) (home, seen string, run func() error) {
		home = t.TempDir()
		bin := filepath.Join(home, "bin")
		proj := filepath.Join(home, "factory-projects")
		conf := filepath.Join(home, ".config", "factory")
		for _, d := range []string{bin, proj, conf} {
			if err := os.MkdirAll(d, 0o755); err != nil {
				t.Fatal(err)
			}
		}
		for name, v := range files {
			if err := os.WriteFile(filepath.Join(conf, name), []byte(v), 0o600); err != nil {
				t.Fatal(err)
			}
		}
		seen = filepath.Join(home, "seen")
		writeExec(t, filepath.Join(bin, "factory"), "#!/bin/sh\n{ echo \"gh=${GITHUB_TOKEN:-}\"; echo \"claude=${CLAUDE_CODE_OAUTH_TOKEN:-}\"; } > \""+seen+"\"\n")
		writeExec(t, filepath.Join(bin, "gh"), "#!/bin/sh\n[ \"$*\" = \"auth token -u me\" ] && echo from-gh && exit 0\nexit 1\n")
		script := filepath.Join(proj, "poll.sh")
		if err := os.WriteFile(script, []byte(strings.ReplaceAll(string(src), "<계정>", "me")), 0o644); err != nil {
			t.Fatal(err)
		}
		return home, seen, func() error {
			cmd := exec.Command("sh", script)
			cmd.Env = []string{"HOME=" + home, "PATH=" + bin + ":/usr/bin:/bin"}
			return cmd.Run()
		}
	}

	t.Run("CR과 공백을 지우고 빈 파일은 없는 것으로", func(t *testing.T) {
		_, seen, run := setup(t, map[string]string{"claude-oauth-token": " tok123\r\n", "github-token": "\n"})
		if err := run(); err != nil {
			t.Fatal(err)
		}
		got, err := os.ReadFile(seen)
		if err != nil {
			t.Fatalf("factory가 불리지 않았습니다: %v", err)
		}
		for _, want := range []string{"claude=tok123\n", "gh=from-gh\n"} {
			if !strings.Contains(string(got), want) {
				t.Errorf("%q가 없습니다: %q", want, got)
			}
		}
	})

	t.Run("읽지 못하는 토큰 파일은 로그에 남기고 멈춤", func(t *testing.T) {
		if os.Geteuid() == 0 {
			t.Skip("root는 권한과 상관없이 읽는다")
		}
		home, seen, run := setup(t, map[string]string{"github-token": "x\n"})
		if err := os.Chmod(filepath.Join(home, ".config", "factory", "github-token"), 0); err != nil {
			t.Fatal(err)
		}
		if err := run(); err == nil {
			t.Fatal("종료 코드 0으로 끝났습니다")
		}
		if _, err := os.Stat(seen); err == nil {
			t.Error("토큰을 읽지 못했는데 factory를 불렀습니다")
		}
		log, _ := os.ReadFile(filepath.Join(home, "factory-projects", "poll.log"))
		if !strings.Contains(string(log), "github-token") {
			t.Errorf("poll.log에 까닭이 없습니다: %q", log)
		}
	})
}

// crontab, systemd 유닛, launchd plist는 factory를 직접 부르지 않고 poll.sh를 거쳐야 토큰 처리가 한 곳에 모인다.
// factory를 부르지 않는 상시 데몬 factoryd.service만 데몬을 바로 띄우고 토큰은 EnvironmentFile로 받는다.
func TestExamples_SchedulersCallPollScript(t *testing.T) {
	dir := filepath.Join("..", "..", "examples", "personal")
	files := []string{"crontab"}
	for _, pat := range []string{"systemd/*.service", "launchd/*.plist"} {
		m, _ := filepath.Glob(filepath.Join(dir, pat))
		if len(m) == 0 {
			t.Fatalf("%s가 없습니다", pat)
		}
		for _, p := range m {
			rel, _ := filepath.Rel(dir, p)
			files = append(files, rel)
		}
	}
	for _, f := range files {
		raw, err := os.ReadFile(filepath.Join(dir, f))
		if err != nil {
			t.Fatal(err)
		}
		for _, line := range strings.Split(string(raw), "\n") {
			trim := strings.TrimSpace(line)
			if trim == "" || strings.HasPrefix(trim, "#") || strings.HasPrefix(trim, "<!--") {
				continue
			}
			if strings.Contains(trim, "factory -C") || strings.Contains(trim, "GITHUB_TOKEN=") || strings.Contains(trim, "FACTORYD_TOKEN=") {
				t.Errorf("%s: poll.sh를 거치지 않는 줄: %s", f, trim)
			}
		}
		wants := []string{"poll.sh"}
		if f == filepath.Join("systemd", "factoryd.service") {
			wants = []string{"/factoryd serve -c ", "\nEnvironmentFile="}
		}
		for _, want := range wants {
			if !strings.Contains(string(raw), want) {
				t.Errorf("%s에 %q가 없습니다", f, want)
			}
		}
	}
}

func writeExec(t *testing.T, path, body string) {
	t.Helper()
	if err := os.WriteFile(path, []byte(body), 0o755); err != nil {
		t.Fatal(err)
	}
}
