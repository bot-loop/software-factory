package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"software-factory/internal/runner"
)

// authStatusTimeout은 claude auth status 하나의 상한이다. 버전 확인과 같다.
const authStatusTimeout = 30 * time.Second

// subscriptionMethods는 claude auth status의 authMethod 가운데 Claude 구독인 값이다: /login 로그인, claude setup-token 토큰.
var subscriptionMethods = []string{"claude.ai", "oauth_token"}

// claudeCommands는 에이전트, 명세 검사, 리뷰어, 두 번째 리뷰어 명령 가운데 첫 낱말이 claude인 것을 겹치지 않게 돌려준다.
func claudeCommands(cfg config) []string { return commandsNamed(cfg, "claude") }

// codexCommands는 첫 낱말이 codex인 것이다.
func codexCommands(cfg config) []string { return commandsNamed(cfg, "codex") }

func commandsNamed(cfg config, name string) []string {
	var bins []string
	for _, argv := range [][]string{cfg.Agent.Command, cfg.SpecCheck.Command, cfg.Reviewer.Command, cfg.SecondReviewer.Command} {
		if len(argv) > 0 && filepath.Base(argv[0]) == name && !slices.Contains(bins, argv[0]) {
			bins = append(bins, argv[0])
		}
	}
	return bins
}

// hostSubscription은 run·poll·doctor가 claude auth status와 codex login status로 구독 인증을 확인할 설정인지 본다.
// Docker는 agent_env 허용 목록과 새 홈 폴더만 넘겨서 build의 이름 검사로 충분하다.
func hostSubscription(cfg config) bool {
	return cfg.Sandbox.Kind == "host" && cfg.Agent.Auth == subscriptionAuth
}

// subscriptionLogin은 명령마다 check를 에이전트 단계 환경으로 돌려 구독으로 인증하는지 본다. bins가 비었으면 아무것도 하지 않는다.
// 환경변수를 지워도 설정 파일의 apiKeyHelper나 저장된 API 키 로그인은 남으므로 명령이 실제로 고르는 인증 방식을 묻는다.
func subscriptionLogin(ctx context.Context, r runner.Runner, stateDir string, bins []string, check func(context.Context, runner.Runner, string, string) error) (err error) {
	if len(bins) == 0 {
		return nil
	}
	dir, err := os.MkdirTemp(stateDir, "auth-")
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, os.RemoveAll(dir)) }()
	for _, bin := range bins {
		if err := check(ctx, r, dir, bin); err != nil {
			return fmt.Errorf("%s: %w", bin, err)
		}
	}
	return nil
}

// claudeLogin은 claude auth status의 JSON에서 authMethod만 본다. 출력의 다른 내용(계정 등)은 오류에 넣지 않는다.
func claudeLogin(ctx context.Context, r runner.Runner, dir, bin string) error {
	ctx, cancel := context.WithTimeout(ctx, authStatusTimeout)
	defer cancel()
	out, exit, err := r.Run(ctx, dir, runner.PhaseAgent, []string{bin, "auth", "status"}, "")
	if err != nil {
		return err
	}
	var status struct {
		AuthMethod string `json:"authMethod"`
	}
	if err := json.Unmarshal([]byte(strings.TrimSpace(out)), &status); err != nil {
		return fmt.Errorf("auth status의 출력을 JSON으로 읽지 못했습니다 (종료 코드 %d. auth status가 없는 판이면 claude를 올립니다)", exit)
	}
	switch {
	case status.AuthMethod == "" || status.AuthMethod == "none":
		return errors.New("로그인돼 있지 않습니다 (claude에서 /login 하거나 claude setup-token 토큰을 CLAUDE_CODE_OAUTH_TOKEN으로 줍니다)")
	case !slices.Contains(subscriptionMethods, status.AuthMethod):
		return fmt.Errorf("인증 방식이 %s입니다. 구독(%s)이 아니라서 돌리지 않습니다", status.AuthMethod, strings.Join(subscriptionMethods, ", "))
	case exit != 0:
		return fmt.Errorf("auth status가 %d로 끝났습니다", exit)
	}
	return nil
}

// codexChatGPTLine은 ChatGPT로 로그인했을 때 codex login status가 내는 줄이다 (codex-cli 0.160.1에서 확인).
const codexChatGPTLine = "Logged in using ChatGPT"

// codexLogin은 codex login status가 ChatGPT 로그인이라고 답하는지 본다. API 키 로그인은 출력에 키 일부가 들어 있어 오류에 넣지 않는다.
func codexLogin(ctx context.Context, r runner.Runner, dir, bin string) error {
	ctx, cancel := context.WithTimeout(ctx, authStatusTimeout)
	defer cancel()
	out, exit, err := r.Run(ctx, dir, runner.PhaseAgent, []string{bin, "login", "status"}, "")
	if err != nil {
		return err
	}
	if !slices.Contains(strings.Split(strings.TrimSpace(out), "\n"), codexChatGPTLine) {
		return fmt.Errorf("ChatGPT 로그인이 아닙니다 (codex login으로 ChatGPT에 로그인합니다. login status 종료 코드 %d)", exit)
	}
	if exit != 0 {
		return fmt.Errorf("login status가 %d로 끝났습니다", exit)
	}
	return nil
}
