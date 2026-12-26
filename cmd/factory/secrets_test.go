package main

import (
	"maps"
	"os"
	"reflect"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/runner"
)

// clearSecretEnv는 팩토리가 늘 비밀값으로 읽는 환경변수를 테스트 동안 비운다.
// 셸에 GH_TOKEN 같은 값이 있어도 CI와 같은 결과가 나오게 한다.
func clearSecretEnv(t *testing.T) {
	t.Helper()
	for _, name := range secretNames(config{}) {
		t.Setenv(name, "")
	}
}

// secretMismatch는 두 비밀값 맵이 어떻게 다른지 이름만으로 적는다. 값은 찍지 않는다.
func secretMismatch(got, want map[string]string) string {
	var differ []string
	for name, v := range want {
		if g, ok := got[name]; ok && g != v {
			differ = append(differ, name)
		}
	}
	slices.Sort(differ)
	return "이름 " + strings.Join(slices.Sorted(maps.Keys(got)), ",") +
		", 기대한 이름 " + strings.Join(slices.Sorted(maps.Keys(want)), ",") +
		", 값이 다른 이름 " + strings.Join(differ, ",")
}

func TestBuild_Secrets(t *testing.T) {
	clearSecretEnv(t)
	t.Setenv(tokenEnv, "ghp-fake-0123456789")
	t.Setenv(apiKeyEnv, "short") // 8바이트보다 짧으면 뺀다
	t.Setenv("OTHER_KEY", "other-fake-value")
	t.Setenv("HOOK_URL", "https://hooks.example.com/fake")
	conf := "sandbox:\n  kind: docker\n  image: img\n  agent_env: [OTHER_KEY]\n" +
		strings.Replace(validRest, "notifier:\n  kind: log\n", "notifier: {kind: webhook, url_env: HOOK_URL, format: slack}\n", 1)
	cfg, root, err := loadConfig(writeConfig(t, conf))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	want := map[string]string{tokenEnv: "ghp-fake-0123456789", "OTHER_KEY": "other-fake-value", "HOOK_URL": "https://hooks.example.com/fake"}
	if !reflect.DeepEqual(deps.Secrets, want) {
		t.Errorf("비밀값이 다릅니다: %s", secretMismatch(deps.Secrets, want))
	}
}

// Rust의 redact 크레이트가 같은 이름을 가린다. secretNames의 고정 이름을 바꾸면 env-names.txt도 같이 바꾼다.
func TestSecretNames_MatchRustList(t *testing.T) {
	raw, err := os.ReadFile("../../crates/redact/src/env-names.txt")
	if err != nil {
		t.Fatal(err)
	}
	rust := strings.Split(strings.TrimSuffix(string(raw), "\n"), "\n")
	if names := secretNames(config{}); !slices.Equal(rust, names) {
		t.Errorf("env-names.txt = %q, secretNames = %q", rust, names)
	}
}

// 데몬의 토큰은 저널을 읽는 도구를 부를 수 있는 값이라 에이전트에 넘기지 않고 저널과 로그에서 가린다.
func TestSecrets_IncludesFactorydToken(t *testing.T) {
	clearSecretEnv(t)
	const token = "factoryd-fake-token-0123456789abcdef"
	t.Setenv("FACTORYD_TOKEN", token)
	if secrets(config{})["FACTORYD_TOKEN"] != token {
		t.Error("secrets에 FACTORYD_TOKEN이 없습니다")
	}
	conf := "sandbox: {kind: host}\n" + validRest
	cfg, root, err := loadConfig(writeConfig(t, conf))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	host, ok := deps.Runner.(runner.Host)
	if !ok {
		t.Fatalf("Runner = %T, 기대 runner.Host", deps.Runner)
	}
	if !slices.Contains(host.Drop, "FACTORYD_TOKEN") || slices.Contains(host.AgentKeep, "FACTORYD_TOKEN") {
		t.Errorf("호스트 Runner가 FACTORYD_TOKEN을 지우지 않습니다: Drop %q, AgentKeep %q", host.Drop, host.AgentKeep)
	}
}

// agent.auth를 적지 않은 host 방식에서 Claude의 API 인증 둘은 똑같이 다룬다.
// 비밀값 목록에 있고, 준비와 검증 단계에서 지워지고, 에이전트 단계에는 값이 그대로 간다.
func TestBuild_HostClaudeKeysAreSecrets(t *testing.T) {
	clearSecretEnv(t)
	cfg, root, err := loadConfig(writeConfig(t, "sandbox: {kind: host}\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"} {
		value := "fake-value-of-" + name
		t.Setenv(name, value)
		deps, err := build(cfg, root, nil, "")
		if err != nil {
			t.Fatal(err)
		}
		if deps.Secrets[name] != value {
			t.Errorf("비밀값 목록에 %s가 없습니다", name)
		}
		for phase, want := range map[runner.Phase]string{runner.PhaseSetup: "", runner.PhaseVerify: "", runner.PhaseAgent: value} {
			out, exit, err := deps.Runner.Run(t.Context(), t.TempDir(), phase, []string{"sh", "-c", `printf %s "$` + name + `"`}, "")
			if err != nil || exit != 0 || out != want {
				t.Errorf("단계 %v의 %s = %q, 기대 %q (exit=%d err=%v)", phase, name, out, want, exit, err)
			}
		}
	}
}

// 구독 인증을 피하는 이름은 값이 비밀이면 비밀값 목록에도 있어야 한다.
// 새 이름을 더하면 비밀값 목록이나 아래의 비밀이 아닌 이름 가운데 한쪽에 적어야 통과한다.
func TestRouteEnvs_SecretOnesAreListed(t *testing.T) {
	plain := []string{
		"ANTHROPIC_BASE_URL", "ANTHROPIC_PROFILE",
		"CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY", "OPENAI_BASE_URL",
	}
	names := secretNames(config{})
	for _, name := range slices.Concat(claudeRouteEnvs, codexRouteEnvs) {
		if slices.Contains(names, name) == slices.Contains(plain, name) {
			t.Errorf("%s: 비밀값 목록과 비밀이 아닌 이름 가운데 한쪽에만 있어야 합니다", name)
		}
	}
}
