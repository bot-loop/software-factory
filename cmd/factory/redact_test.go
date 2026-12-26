package main

import (
	"io"
	"os"
	"strings"
	"testing"

	"software-factory/internal/agent"
	"software-factory/internal/github"
)

// 진행 로그(표준 오류)에서도 팩토리가 아는 비밀값을 가린다.
func TestBuild_LogfRedactsSecrets(t *testing.T) {
	const value = "fake-secret-value-0123"
	t.Setenv(tokenEnv, value)
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "[p] ")
	if err != nil {
		t.Fatal(err)
	}
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	stderr := os.Stderr
	os.Stderr = w
	deps.Logf("T-1 실패: %v", "HTTP 401 token="+value)
	os.Stderr = stderr
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}
	out, err := io.ReadAll(r)
	if err != nil {
		t.Fatal(err)
	}
	if got := string(out); got != "[p] T-1 실패: HTTP 401 token=***\n" {
		t.Errorf("로그 = %q", got)
	}
}

// 창구와 에이전트 명령은 글을 자르므로, 만들 때 가림을 받는다.
func TestBuild_CuttingAdaptersRedact(t *testing.T) {
	const secret = "fake-cut-secret-0001"
	t.Setenv(tokenEnv, secret)
	cfg, root, err := loadConfig(writeConfig(t, `repo: {url: "https://github.com/o/r", base: main}
tracker: {kind: github, owner: o, repo: r, allowed_authors: [octocat]}
publisher: {kind: github}
notifier: {kind: log}
sandbox: {kind: host}
agent: {command: [sh, -c, "printf %s fake-cut-secret-0001; exit 1"]}
reviewer: {command: [sh, -c, "printf %s fake-cut-secret-0001; exit 1"]}
`))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	if redact := deps.Publisher.(github.Publisher).Redact; redact == nil || redact(secret) != "***" {
		t.Error("GitHub 결과물 창구가 비밀값을 가리지 않습니다")
	}
	for name, a := range map[string]any{"구현": deps.Agent, "리뷰": deps.Reviewer} {
		_, err := a.(agent.Command).Run(t.Context(), t.TempDir(), "")
		if err == nil || strings.Contains(err.Error(), secret) || !strings.HasSuffix(err.Error(), "***") {
			t.Errorf("%s 명령의 오류 = %v", name, err)
		}
	}
}
