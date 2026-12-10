package main

import (
	"io"
	"os"
	"testing"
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
