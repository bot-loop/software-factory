package runner

import (
	"context"
	"os"
	"slices"
	"strings"
	"testing"
)

func value(args []string, flag string) string {
	if i := slices.Index(args, flag); i >= 0 && i+1 < len(args) {
		return args[i+1]
	}
	return ""
}

func TestDockerArgs_NetworkAndSecretsPerPhase(t *testing.T) {
	d := Docker{Image: "img", Memory: "2g", AgentEnv: []string{"API_KEY"}}
	for phase, wantNet := range map[Phase]string{PhaseSetup: "bridge", PhaseAgent: "none", PhaseVerify: "none"} {
		args := d.Args("n", "/w/tree", phase, []string{"sh", "-c", "true"}, nil)
		if got := value(args, "--network"); got != wantNet {
			t.Errorf("단계 %d 네트워크 = %s, 기대 %s", phase, got, wantNet)
		}
		if hasKey := slices.Contains(args, "API_KEY"); hasKey != (phase == PhaseAgent) {
			t.Errorf("단계 %d에 API_KEY 전달 = %v", phase, hasKey)
		}
		joined := strings.Join(args, " ")
		for _, want := range []string{"--cap-drop ALL", "--security-opt no-new-privileges", "--memory 2g", "-v /w/tree:/work", "img sh -c true"} {
			if !strings.Contains(joined, want) {
				t.Errorf("단계 %d 인자에 %q 없음: %s", phase, want, joined)
			}
		}
		if strings.Contains(joined, "docker.sock") || strings.Contains(joined, "--privileged") {
			t.Errorf("단계 %d가 호스트 Docker나 특권을 넘김: %s", phase, joined)
		}
	}
	d.AgentNetwork = true
	if got := value(d.Args("n", "/w/tree", PhaseAgent, []string{"x"}, nil), "--network"); got != "bridge" {
		t.Errorf("agent_network를 켰는데 네트워크 = %s", got)
	}
}

func TestDockerArgs_AllowlistUsesIsolatedNetworkAndProxy(t *testing.T) {
	d := Docker{Image: "img", AgentAllow: []string{"api.example.com"}}
	args := d.Args("n", "/w/tree", PhaseAgent, []string{"x"}, &egress{network: "net1", proxy: "proxy1"})
	if got := value(args, "--network"); got != "net1" {
		t.Errorf("네트워크 = %s", got)
	}
	if !slices.Contains(args, "HTTPS_PROXY=http://proxy1:8888") {
		t.Errorf("프록시 환경변수 없음: %v", args)
	}
}

func TestHost_ReportsExitCodeAndStdin(t *testing.T) {
	out, exit, err := Host{}.Run(context.Background(), t.TempDir(), PhaseVerify, []string{"sh", "-c", "cat; exit 3"}, "입력")
	if err != nil || exit != 3 || out != "입력" {
		t.Errorf("out=%q exit=%d err=%v", out, exit, err)
	}
	if _, _, err := (Host{}).Run(context.Background(), t.TempDir(), PhaseVerify, []string{"없는-명령-factory"}, ""); err == nil {
		t.Error("없는 명령인데 오류가 없음")
	}
}

// host 방식도 단계마다 비밀값 이름을 지운다. 에이전트 단계는 Claude 인증만 남기고, 다른 환경변수는 그대로 넘긴다.
func TestHostDropsSecretsByPhase(t *testing.T) {
	drop := []string{"GITHUB_TOKEN", "GH_TOKEN", "JIRA_API_TOKEN", "HOOK_URL", "ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"}
	for _, name := range drop {
		t.Setenv(name, "dummy-"+name)
	}
	t.Setenv("KEEP_ME", "kept")
	h := Host{Drop: drop, AgentKeep: []string{"ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"}}
	want := map[Phase][]string{
		PhaseSetup:  nil,
		PhaseVerify: nil,
		PhaseAgent:  {"ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"},
	}
	for phase, keep := range want {
		out, exit, err := h.Run(context.Background(), t.TempDir(), phase, []string{"env"}, "")
		if err != nil || exit != 0 {
			t.Fatalf("단계 %d: exit=%d err=%v", phase, exit, err)
		}
		lines := strings.Split(out, "\n")
		for _, name := range drop {
			has := slices.Contains(lines, name+"=dummy-"+name)
			if has != slices.Contains(keep, name) {
				t.Errorf("단계 %d: %s 있음=%v, 남길 이름=%v", phase, name, has, keep)
			}
		}
		for _, line := range []string{"KEEP_ME=kept", "PATH=" + os.Getenv("PATH"), "HOME=" + os.Getenv("HOME")} {
			if !slices.Contains(lines, line) {
				t.Errorf("단계 %d: %q가 넘어가지 않음", phase, line)
			}
		}
	}
}

// Offline이면 검증 단계에만 오프라인 환경변수가 들어가고, 이 컴퓨터에 같은 이름이 있어도 덮어쓴다. 끄면 그대로 넘긴다.
func TestHostOfflineVerify(t *testing.T) {
	t.Setenv("GOPROXY", "https://proxy.example")
	for _, c := range []struct {
		h     Host
		phase Phase
		want  bool
	}{
		{Host{Offline: true}, PhaseVerify, true},
		{Host{Offline: true, Drop: []string{"X_SECRET"}}, PhaseVerify, true},
		{Host{Offline: true}, PhaseSetup, false},
		{Host{Offline: true}, PhaseAgent, false},
		{Host{}, PhaseVerify, false},
	} {
		out, exit, err := c.h.Run(context.Background(), t.TempDir(), c.phase, []string{"env"}, "")
		if err != nil || exit != 0 {
			t.Fatalf("exit=%d err=%v", exit, err)
		}
		lines := strings.Split(out, "\n")
		for _, kv := range OfflineEnv {
			if slices.Contains(lines, kv) != c.want {
				t.Errorf("%+v 단계 %d: %s 있음=%v, 기대 %v", c.h, c.phase, kv, !c.want, c.want)
			}
		}
		if got := slices.Contains(lines, "GOPROXY=https://proxy.example"); got == c.want {
			t.Errorf("%+v 단계 %d: 원래 GOPROXY 있음=%v", c.h, c.phase, got)
		}
	}
}
