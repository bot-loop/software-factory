package main

import (
	"os"
	"path/filepath"
	"runtime/debug"
	"testing"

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
