package main

import (
	"bytes"
	"io"
	"os"
	"path/filepath"
	"slices"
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
		err := subscriptionLogin(t.Context(), host, t.TempDir(), []string{bin}, claudeLogin)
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

// fakeCodex는 codex login status만 흉내 내는 스크립트를 만들고 경로를 돌려준다.
// API 키 환경변수가 있으면 키 로그인으로, FAKE_CODEX가 있으면 그 글(종료 코드 FAKE_CODEX_EXIT)로, 아니면 ChatGPT 로그인으로 답한다.
// ChatGPT 로그인 글은 codex-cli 0.160.1의 실제 출력이다.
func fakeCodex(t *testing.T) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "codex")
	script := `#!/bin/sh
[ "$1 $2" = "login status" ] || exit 9
if [ -n "$OPENAI_API_KEY$CODEX_API_KEY" ]; then echo "Logged in using an API key - sk-proj-fake***"; exit 0; fi
if [ -n "$FAKE_CODEX" ]; then echo "$FAKE_CODEX"; exit "${FAKE_CODEX_EXIT:-0}"; fi
echo "Logged in using ChatGPT"
`
	if err := os.WriteFile(path, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	return path
}

// clearCodexAuth는 codex의 인증과 가짜 스크립트의 환경변수를 비운다.
func clearCodexAuth(t *testing.T) {
	t.Helper()
	for _, name := range append([]string{"FAKE_CODEX", "FAKE_CODEX_EXIT"}, codexRouteEnvs...) {
		t.Setenv(name, "")
		if err := os.Unsetenv(name); err != nil {
			t.Fatal(err)
		}
	}
}

// codexReviewerConfig는 구현이 claude, 두 번째 리뷰어가 codex인 subscription 설정이다.
func codexReviewerConfig(sandbox, claude, codex string) string {
	return subscriptionConfig(sandbox, claude) + `reviewer:
  command: ["` + claude + `", "-p"]
second_reviewer:
  command: ["` + codex + `", "exec", "--json", "--skip-git-repo-check", "-"]
`
}

func TestBuild_AgentAuthCodex(t *testing.T) {
	clearClaudeAuth(t)
	clearCodexAuth(t)
	onlyCodex := "sandbox:\n  kind: host\nreviewer:\n  command: [codex, exec, --json, --skip-git-repo-check, \"-\"]\n" + strings.Replace(validRest, `["true"]`, `["true"]`+"\n  auth: subscription", 1)
	for name, c := range map[string]struct {
		body string
		want string // 비었으면 통과
	}{
		"host, 리뷰어만 codex":    {onlyCodex, ""},
		"host, claude와 codex": {codexReviewerConfig("sandbox:\n  kind: host", "claude", "codex"), ""},
		"docker, codex":       {codexReviewerConfig("sandbox:\n  kind: docker\n  image: img\n  agent_env: [CLAUDE_CODE_OAUTH_TOKEN]", "claude", "codex"), "codex"},
		"docker, OpenAI 키":    {subscriptionConfig("sandbox:\n  kind: docker\n  image: img\n  agent_env: [CLAUDE_CODE_OAUTH_TOKEN, OPENAI_API_KEY]", "claude"), "OPENAI_API_KEY"},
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

// OpenAI 키는 비밀값이다. host 방식은 준비·검증 단계에서 지우고 에이전트 단계에는 넘긴다. subscription이면 모든 단계에서 지운다.
func TestBuild_CodexHostEnv(t *testing.T) {
	clearClaudeAuth(t)
	clearCodexAuth(t)
	clearSecretEnv(t)
	for _, name := range codexRouteEnvs {
		t.Setenv(name, "dummy-"+strings.ToLower(name))
	}
	empty := make([]string, 0, len(codexRouteEnvs))
	for _, name := range codexRouteEnvs {
		empty = append(empty, `test -z "$`+name+`"`)
	}
	none := strings.Join(empty, " && ")
	keys := `test "$OPENAI_API_KEY" = dummy-openai_api_key && test "$CODEX_API_KEY" = dummy-codex_api_key`

	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"OPENAI_API_KEY", "CODEX_API_KEY"} {
		if deps.Secrets[name] != "dummy-"+strings.ToLower(name) {
			t.Errorf("비밀값에 %s가 없습니다", name)
		}
	}
	for phase, check := range map[runner.Phase]string{
		runner.PhaseSetup:  `test -z "$OPENAI_API_KEY" && test -z "$CODEX_API_KEY"`,
		runner.PhaseVerify: `test -z "$OPENAI_API_KEY" && test -z "$CODEX_API_KEY"`,
		runner.PhaseAgent:  keys,
	} {
		if out, exit, err := deps.Runner.Run(t.Context(), t.TempDir(), phase, []string{"sh", "-c", check}, ""); err != nil || exit != 0 {
			t.Errorf("기본, 단계 %v의 환경이 다름: exit=%d err=%v out=%q", phase, exit, err, out)
		}
	}

	cfg, root, err = loadConfig(writeConfig(t, codexReviewerConfig("sandbox:\n  kind: host", "claude", "codex")))
	if err != nil {
		t.Fatal(err)
	}
	deps, err = build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	for _, phase := range []runner.Phase{runner.PhaseSetup, runner.PhaseAgent, runner.PhaseVerify} {
		if out, exit, err := deps.Runner.Run(t.Context(), t.TempDir(), phase, []string{"sh", "-c", none}, ""); err != nil || exit != 0 {
			t.Errorf("subscription, 단계 %v에 OpenAI 인증이 넘어감: exit=%d err=%v out=%q", phase, exit, err, out)
		}
	}
}

// codex login status가 ChatGPT 로그인이라고 답할 때만 통과한다. 오류에 출력(키 일부 등)을 넣지 않는다.
func TestCodexLogin(t *testing.T) {
	clearCodexAuth(t)
	bin := fakeCodex(t)
	for name, c := range map[string]struct {
		key, text, exit string
		want            string // 비었으면 통과
	}{
		"ChatGPT 로그인": {"", "", "", ""},
		"API 키":       {"dummy-key-0000", "", "", "ChatGPT 로그인이 아닙니다"},
		"로그인 안 됨":     {"", "Not logged in", "1", "ChatGPT 로그인이 아닙니다"},
		"글은 맞고 코드가 1": {"", "Logged in using ChatGPT", "1", "1로 끝났습니다"},
	} {
		t.Setenv("OPENAI_API_KEY", c.key)
		t.Setenv("FAKE_CODEX", c.text)
		t.Setenv("FAKE_CODEX_EXIT", c.exit)
		err := subscriptionLogin(t.Context(), runner.Host{}, t.TempDir(), []string{bin}, codexLogin)
		switch {
		case c.want == "" && err != nil:
			t.Errorf("%s: 오류 = %v", name, err)
		case c.want != "" && (err == nil || !strings.Contains(err.Error(), c.want)):
			t.Errorf("%s: 오류 = %v, %q가 들어 있어야 합니다", name, err, c.want)
		}
		if err != nil && strings.Contains(err.Error(), "sk-") {
			t.Errorf("%s: 오류에 login status 출력이 들어감: %v", name, err)
		}
	}
}

// subscription이면 run·poll은 codex 명령도 일감을 받기 전에 확인한다. 셸의 OpenAI 키는 넘어가지 않으므로 ChatGPT 로그인으로 판정된다.
// doctor는 「ChatGPT 로그인」 한 줄로 보고한다.
func TestRunProject_CodexLoginCheck(t *testing.T) {
	clearClaudeAuth(t)
	clearCodexAuth(t)
	t.Setenv(tokenEnv, "")
	path := writeConfig(t, codexReviewerConfig("sandbox:\n  kind: host", fakeClaude(t), fakeCodex(t)))

	t.Setenv("FAKE_CODEX", "Not logged in")
	t.Setenv("FAKE_CODEX_EXIT", "1")
	if err := runProject(t.Context(), path, []string{"poll"}, io.Discard, ""); err == nil || !strings.Contains(err.Error(), "agent.auth subscription") || !strings.Contains(err.Error(), "ChatGPT 로그인이 아닙니다") {
		t.Errorf("로그인 안 된 codex인데 오류 = %v", err)
	}

	clearCodexAuth(t)
	t.Setenv("OPENAI_API_KEY", "dummy-key-0000")
	if err := runProject(t.Context(), path, []string{"poll"}, io.Discard, ""); err != nil && strings.Contains(err.Error(), "agent.auth subscription") {
		t.Errorf("셸의 OpenAI 키가 에이전트 단계에 넘어감: %v", err)
	}

	cfg, root, err := loadConfig(path)
	if err != nil {
		t.Fatal(err)
	}
	d, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	_ = doctor(t.Context(), &out, cfg, d, t.TempDir())
	for _, want := range []string{"통과\tClaude 구독 로그인\n", "통과\tChatGPT 로그인\n"} {
		if !strings.Contains(out.String(), want) {
			t.Errorf("doctor 출력에 %q가 없음:\n%s", want, out.String())
		}
	}
}

func TestClaudeCommands_IncludesSpecCheck(t *testing.T) {
	var cfg config
	cfg.Agent.Command = []string{"codex", "exec"}
	cfg.SpecCheck.Command = []string{"/usr/local/bin/claude", "-p"}
	if got := claudeCommands(cfg); !slices.Equal(got, []string{"/usr/local/bin/claude"}) {
		t.Errorf("claude 명령 = %v", got)
	}
	cfg.SpecCheck.Command = []string{"codex", "exec"}
	cfg.Agent.Command = []string{"true"}
	if got := codexCommands(cfg); !slices.Equal(got, []string{"codex"}) {
		t.Errorf("codex 명령 = %v", got)
	}
}
