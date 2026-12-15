package main

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"runtime/debug"
	"strings"
	"testing"
	"time"

	"software-factory/internal/runner"
)

func TestFactoryVersion(t *testing.T) {
	setting := func(kv ...string) []debug.BuildSetting {
		var out []debug.BuildSetting
		for i := 0; i < len(kv); i += 2 {
			out = append(out, debug.BuildSetting{Key: kv[i], Value: kv[i+1]})
		}
		return out
	}
	for name, c := range map[string]struct {
		info *debug.BuildInfo
		want string
	}{
		"커밋":     {&debug.BuildInfo{Main: debug.Module{Version: "(devel)"}, Settings: setting("vcs.revision", "abc123", "vcs.modified", "false")}, "abc123"},
		"더러운 트리": {&debug.BuildInfo{Settings: setting("vcs.revision", "abc123", "vcs.modified", "true")}, "abc123-dirty"},
		"VCS 없음": {&debug.BuildInfo{Main: debug.Module{Version: "(devel)"}}, "(devel)"},
		"정보 없음":  {nil, ""},
	} {
		if got := factoryVersion(c.info); got != c.want {
			t.Errorf("%s: %q, 기대 %q", name, got, c.want)
		}
	}
}

// 에이전트 버전은 agent.command의 첫 낱말에 --version만 붙여 검증 단계로 돌린 출력의 첫 줄이다.
func TestAgentVersion(t *testing.T) {
	bin := t.TempDir()
	fake := filepath.Join(bin, "fake-agent")
	script := "#!/bin/sh\nif [ \"$1\" = --version ] && [ $# -eq 1 ]; then echo '9.9.9 (Fake)'; echo second; exit 0; fi\nexit 3\n"
	if err := os.WriteFile(fake, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	long := filepath.Join(bin, "long-agent")
	if err := os.WriteFile(long, []byte("#!/bin/sh\nprintf '%0300d\\n' 0\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	silent := filepath.Join(bin, "silent-agent")
	if err := os.WriteFile(silent, []byte("#!/bin/sh\nexit 0\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	host := runner.Host{}
	if got, err := agentVersion(host, []string{fake, "-p", "--model", "x"})(t.Context(), t.TempDir()); err != nil || got != "9.9.9 (Fake)" {
		t.Errorf("버전 = %q, 오류 = %v", got, err)
	}
	if got, err := agentVersion(host, []string{long})(t.Context(), t.TempDir()); err != nil || len(got) != 200 {
		t.Errorf("긴 출력: 길이 %d, 오류 = %v", len(got), err)
	}
	for name, argv := range map[string][]string{"0 아닌 종료": {filepath.Join(bin, "missing")}, "빈 출력": {silent}} {
		if got, err := agentVersion(host, argv)(t.Context(), t.TempDir()); err == nil || got != "" {
			t.Errorf("%s: 버전 = %q, 오류 = %v", name, got, err)
		}
	}
}

// runnerFunc는 Run을 함수로 대신하는 실행 환경이다.
type runnerFunc func(ctx context.Context, dir string, phase runner.Phase, argv []string, stdin string) (string, int, error)

func (f runnerFunc) Run(ctx context.Context, dir string, phase runner.Phase, argv []string, stdin string) (string, int, error) {
	return f(ctx, dir, phase, argv, stdin)
}

// 버전 명령은 검증 단계 권한(네트워크·비밀값 없음)으로, 실행 상한과 따로 짧은 상한을 걸고 돈다.
func TestAgentVersion_PhaseAndTimeout(t *testing.T) {
	var phase runner.Phase = -1
	var left time.Duration
	r := runnerFunc(func(ctx context.Context, _ string, p runner.Phase, _ []string, _ string) (string, int, error) {
		phase = p
		deadline, ok := ctx.Deadline()
		if !ok {
			return "", -1, errors.New("상한 없음")
		}
		left = time.Until(deadline)
		<-ctx.Done() // 멈춘 버전 명령
		return "", -1, ctx.Err()
	})
	timeout := 100 * time.Millisecond
	started := time.Now()
	got, err := agentVersionWithin(r, []string{"claude", "-p"}, timeout)(t.Context(), t.TempDir())
	if err == nil || got != "" {
		t.Errorf("멈춘 버전 명령: 버전 = %q, 오류 = %v", got, err)
	}
	if phase != runner.PhaseVerify {
		t.Errorf("단계 = %v, 기대 검증 단계", phase)
	}
	if left <= 0 || left > timeout || time.Since(started) > 5*time.Second {
		t.Errorf("남은 상한 %s, 걸린 시간 %s", left, time.Since(started))
	}
	if agentVersionTimeout != 30*time.Second {
		t.Errorf("버전 명령 상한 = %s, 기대 30초", agentVersionTimeout)
	}
}

// 0이 아닌 종료면 출력이 있어도 버전으로 적지 않는다.
func TestAgentVersion_NonZeroExitIgnoresOutput(t *testing.T) {
	r := runnerFunc(func(context.Context, string, runner.Phase, []string, string) (string, int, error) {
		return "9.9.9 (Fake)\n", 2, nil
	})
	if got, err := agentVersion(r, []string{"claude"})(t.Context(), t.TempDir()); err == nil || got != "" {
		t.Errorf("버전 = %q, 오류 = %v", got, err)
	}
}

// build는 팩토리 버전과 에이전트 버전을 재는 함수를 채운다.
func TestBuild_Versions(t *testing.T) {
	fake := filepath.Join(t.TempDir(), "fake-agent")
	if err := os.WriteFile(fake, []byte("#!/bin/sh\necho '9.9.9 (Fake)'\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+strings.Replace(validRest, `["true"]`, `["`+fake+`", "-p"]`, 1)))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	info, _ := debug.ReadBuildInfo()
	if want := factoryVersion(info); deps.FactoryVersion == "" || deps.FactoryVersion != want {
		t.Errorf("팩토리 버전 = %q, 기대 %q", deps.FactoryVersion, want)
	}
	if deps.AgentVersion == nil {
		t.Fatal("에이전트 버전을 재는 함수가 없습니다")
	}
	if got, err := deps.AgentVersion(t.Context(), t.TempDir()); err != nil || got != "9.9.9 (Fake)" {
		t.Errorf("에이전트 버전 = %q, 오류 = %v", got, err)
	}
}
