package main

import (
	"bytes"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"software-factory/internal/runner"
)

// fakeClaude는 claude auth status만 흉내 내는 스크립트를 만들고 경로를 돌려준다.
// FAKE_AUTH가 있으면 그 값을, 없으면 Claude Code의 인증 우선순위대로 환경변수를 보고 authMethod를 낸다.
// FAKE_TOKEN_ONLY가 있으면 키체인 로그인이 없는 컴퓨터처럼 구독 토큰이 없을 때 none을 낸다.
// FAKE_RAW가 있으면 JSON 대신 그 글을 낸다. authMethod가 none이면 1로 끝난다(문서: 로그인돼 있지 않으면 1).
func fakeClaude(t *testing.T) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "claude")
	script := `#!/bin/sh
[ "$1 $2" = "auth status" ] || exit 9
if [ -n "$FAKE_RAW" ]; then echo "$FAKE_RAW"; exit 0; fi
if [ -n "$FAKE_AUTH" ]; then m=$FAKE_AUTH
elif [ -n "$CLAUDE_CODE_USE_BEDROCK" ]; then m=third_party
elif [ -n "$ANTHROPIC_AUTH_TOKEN" ] || [ -n "$ANTHROPIC_API_KEY" ]; then m=api_key
elif [ -n "$CLAUDE_CODE_OAUTH_TOKEN" ]; then m=oauth_token
elif [ -n "$FAKE_TOKEN_ONLY" ]; then m=none
else m=claude.ai; fi
printf '{"loggedIn": true, "authMethod": "%s"}\n' "$m"
[ "$m" = none ] && exit 1
exit 0
`
	if err := os.WriteFile(path, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	return path
}

// subscriptionConfig는 agent.auth: subscription이고 에이전트 명령이 bin인 설정이다.
func subscriptionConfig(sandbox, bin string) string {
	return sandbox + `
repo: {url: https://example.com/repo.git, base: main}
tracker: {kind: localmd}
publisher: {kind: local}
notifier: {kind: log}
agent:
  command: ["` + bin + `", "-p"]
  auth: subscription
`
}

// 구독으로 돌리지 않게 하는 환경변수를 모두 비운다. 이 테스트를 돌리는 셸의 값이 섞이지 않게 한다.
func clearClaudeAuth(t *testing.T) {
	t.Helper()
	for _, name := range append([]string{oauthTokenEnv, "FAKE_AUTH", "FAKE_RAW", "FAKE_TOKEN_ONLY"}, claudeRouteEnvs...) {
		t.Setenv(name, "")
		if err := os.Unsetenv(name); err != nil {
			t.Fatal(err)
		}
	}
}

func TestBuild_AgentAuth(t *testing.T) {
	clearClaudeAuth(t)
	for name, c := range map[string]struct {
		body string
		want string // 비었으면 통과
	}{
		"모르는 값":           {"sandbox:\n  kind: host\n" + strings.Replace(validRest, `["true"]`, `["claude"]`+"\n  auth: api", 1), "agent.auth"},
		"claude 명령 없음":    {"sandbox:\n  kind: host\n" + strings.Replace(validRest, `["true"]`, `["true"]`+"\n  auth: subscription", 1), "claude 명령"},
		"host":            {subscriptionConfig("sandbox:\n  kind: host", "claude"), ""},
		"리뷰어만 claude":     {"sandbox:\n  kind: host\nreviewer:\n  command: [/usr/local/bin/claude, -p]\n" + strings.Replace(validRest, `["true"]`, `["true"]`+"\n  auth: subscription", 1), ""},
		"docker, 토큰":      {subscriptionConfig("sandbox:\n  kind: docker\n  image: img\n  agent_env: [CLAUDE_CODE_OAUTH_TOKEN]", "claude"), ""},
		"docker, 토큰 없음":   {subscriptionConfig("sandbox:\n  kind: docker\n  image: img", "claude"), "CLAUDE_CODE_OAUTH_TOKEN"},
		"docker, 주소 바꿈":   {subscriptionConfig("sandbox:\n  kind: docker\n  image: img\n  agent_env: [CLAUDE_CODE_OAUTH_TOKEN, ANTHROPIC_BASE_URL]", "claude"), "ANTHROPIC_BASE_URL"},
		"docker, Bedrock": {subscriptionConfig("sandbox:\n  kind: docker\n  image: img\n  agent_env: [CLAUDE_CODE_OAUTH_TOKEN, CLAUDE_CODE_USE_BEDROCK]", "claude"), "CLAUDE_CODE_USE_BEDROCK"},
		"docker, API 토큰":  {subscriptionConfig("sandbox:\n  kind: docker\n  image: img\n  agent_env: [CLAUDE_CODE_OAUTH_TOKEN, ANTHROPIC_AUTH_TOKEN]", "claude"), "ANTHROPIC_AUTH_TOKEN"},
		"적지 않으면 지금 동작 그대로": {"sandbox:\n  kind: host\n" + validRest, ""},
	} {
		cfg, root, err := loadConfig(writeConfig(t, c.body))
		if err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		_, err = build(cfg, root, nil, "")
		switch {
		case c.want == "" && err != nil:
			t.Errorf("%s: 오류 = %v", name, err)
		case c.want != "" && (err == nil || !strings.Contains(err.Error(), c.want)):
			t.Errorf("%s: 오류 = %v, %q가 들어 있어야 합니다", name, err, c.want)
		}
	}
}

// subscription이면 host 방식이 구독을 두고 다른 인증으로 가게 하는 환경변수를 모든 단계에서 지우고, 에이전트 단계에 구독 토큰만 남긴다.
// 적지 않으면 지금처럼 에이전트 단계에 API 키도 넘긴다.
func TestBuild_SubscriptionHostEnv(t *testing.T) {
	clearClaudeAuth(t)
	for _, name := range claudeRouteEnvs {
		t.Setenv(name, "dummy-"+strings.ToLower(name))
	}
	t.Setenv(oauthTokenEnv, "dummy-oauth-1234")
	empty := make([]string, 0, len(claudeRouteEnvs))
	for _, name := range claudeRouteEnvs {
		empty = append(empty, `test -z "$`+name+`"`)
	}
	none := strings.Join(empty, " && ")

	cfg, root, err := loadConfig(writeConfig(t, subscriptionConfig("sandbox:\n  kind: host", "claude")))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	for phase, check := range map[runner.Phase]string{
		runner.PhaseSetup:  none + ` && test -z "$CLAUDE_CODE_OAUTH_TOKEN"`,
		runner.PhaseVerify: none + ` && test -z "$CLAUDE_CODE_OAUTH_TOKEN"`,
		runner.PhaseAgent:  none + ` && test "$CLAUDE_CODE_OAUTH_TOKEN" = dummy-oauth-1234`,
	} {
		if out, exit, err := deps.Runner.Run(t.Context(), t.TempDir(), phase, []string{"sh", "-c", check}, ""); err != nil || exit != 0 {
			t.Errorf("subscription, 단계 %v의 환경이 다름: exit=%d err=%v out=%q", phase, exit, err, out)
		}
	}

	cfg, root, err = loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	deps, err = build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	keep := `test "$ANTHROPIC_API_KEY" = dummy-anthropic_api_key && test "$ANTHROPIC_BASE_URL" = dummy-anthropic_base_url`
	if out, exit, err := deps.Runner.Run(t.Context(), t.TempDir(), runner.PhaseAgent, []string{"sh", "-c", keep}, ""); err != nil || exit != 0 {
		t.Errorf("agent.auth를 적지 않았는데 에이전트 단계 환경이 바뀜: exit=%d err=%v out=%q", exit, err, out)
	}
}

// claude auth status의 authMethod가 구독(claude.ai, oauth_token)일 때만 통과한다. 오류에 출력의 다른 내용은 넣지 않는다.
func TestSubscriptionLogin(t *testing.T) {
	clearClaudeAuth(t)
	bin := fakeClaude(t)
	host := runner.Host{}
	for name, c := range map[string]struct {
		auth, raw string
		want      string // 비었으면 통과
	}{
		"구독 로그인":        {"claude.ai", "", ""},
		"구독 토큰":         {"oauth_token", "", ""},
		"API 키":         {"api_key", "", "api_key"},
		"apiKeyHelper":  {"api_key_helper", "", "api_key_helper"},
		"클라우드":          {"third_party", "", "third_party"},
		"로그인 안 됨":       {"none", "", "로그인돼 있지 않습니다"},
		"JSON이 아님":      {"", "Logged in as someone@example.com", "읽지 못했습니다"},
		"authMethod 없음": {"", `{"loggedIn": true}`, "로그인돼 있지 않습니다"},
	} {
		t.Setenv("FAKE_AUTH", c.auth)
		t.Setenv("FAKE_RAW", c.raw)
		err := subscriptionLogin(t.Context(), host, t.TempDir(), []string{bin})
		switch {
		case c.want == "" && err != nil:
			t.Errorf("%s: 오류 = %v", name, err)
		case c.want != "" && (err == nil || !strings.Contains(err.Error(), c.want)):
			t.Errorf("%s: 오류 = %v, %q가 들어 있어야 합니다", name, err, c.want)
		}
		if err != nil && strings.Contains(err.Error(), "someone@example.com") {
			t.Errorf("%s: 오류에 auth status 출력이 들어감: %v", name, err)
		}
	}
}

// subscription이면 run과 poll은 일감을 받기 전에 claude auth status를 에이전트 단계 환경으로 보고, 구독이 아니면 멈춘다.
// 셸의 API 키는 에이전트 단계에 넘어가지 않으므로 구독 로그인으로 판정된다.
func TestRunProject_SubscriptionCheck(t *testing.T) {
	clearClaudeAuth(t)
	t.Setenv(tokenEnv, "")
	bin := fakeClaude(t)
	path := writeConfig(t, subscriptionConfig("sandbox:\n  kind: host", bin))

	t.Setenv("FAKE_AUTH", "api_key_helper")
	for _, args := range [][]string{{"run", "1"}, {"poll"}} {
		err := runProject(t.Context(), path, args, io.Discard, "")
		if want := "agent.auth subscription"; err == nil || !strings.Contains(err.Error(), want) || !strings.Contains(err.Error(), "api_key_helper") {
			t.Errorf("%v: 오류 = %v, %q와 api_key_helper가 들어 있어야 합니다", args, err, want)
		}
	}

	t.Setenv("FAKE_AUTH", "")
	t.Setenv(apiKeyEnv, "dummy-api-key-1234")
	if err := runProject(t.Context(), path, []string{"poll"}, io.Discard, ""); err != nil && strings.Contains(err.Error(), "agent.auth subscription") {
		t.Errorf("셸의 API 키가 에이전트 단계에 넘어감: %v", err)
	}

	// 키체인 로그인이 없고 구독 토큰만 있는 컴퓨터(cron, launchd). 토큰은 에이전트 단계에만 넘어가므로 그 환경으로 물어야 통과한다.
	t.Setenv("FAKE_TOKEN_ONLY", "1")
	t.Setenv(oauthTokenEnv, "dummy-oauth-1234")
	if err := runProject(t.Context(), path, []string{"poll"}, io.Discard, ""); err != nil && strings.Contains(err.Error(), "agent.auth subscription") {
		t.Errorf("구독 토큰이 auth status에 넘어가지 않음: %v", err)
	}
	t.Setenv(oauthTokenEnv, "")
	if err := runProject(t.Context(), path, []string{"poll"}, io.Discard, ""); err == nil || !strings.Contains(err.Error(), "로그인돼 있지 않습니다") {
		t.Errorf("로그인도 토큰도 없는데 오류 = %v", err)
	}
}

// doctor는 subscription이면 구독 로그인을 한 줄로 보고하고, 넘어가지 않는 API 키는 알리지 않는다.
func TestDoctor_SubscriptionLogin(t *testing.T) {
	clearClaudeAuth(t)
	t.Setenv(apiKeyEnv, "dummy-api-key-1234")
	bin := fakeClaude(t)
	cfg, root, err := loadConfig(writeConfig(t, subscriptionConfig("sandbox:\n  kind: host", bin)))
	if err != nil {
		t.Fatal(err)
	}
	d, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	_ = doctor(t.Context(), &out, cfg, d, t.TempDir())
	if !strings.Contains(out.String(), "통과\tClaude 구독 로그인\n") {
		t.Errorf("doctor 출력에 구독 로그인 통과 줄이 없음:\n%s", out.String())
	}
	if strings.Contains(out.String(), "환경변수 "+apiKeyEnv) {
		t.Errorf("subscription인데 API 키 알림이 붙음:\n%s", out.String())
	}

	t.Setenv("FAKE_AUTH", "api_key")
	out.Reset()
	if err := doctor(t.Context(), &out, cfg, d, t.TempDir()); err == nil || !strings.Contains(out.String(), "실패\tClaude 구독 로그인\t") {
		t.Errorf("오류 = %v, 출력:\n%s", err, out.String())
	}
}
