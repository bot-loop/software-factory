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

// claudeCommands는 에이전트, 리뷰어, 두 번째 리뷰어 명령 가운데 첫 낱말이 claude인 것을 겹치지 않게 돌려준다.
func claudeCommands(cfg config) []string {
	var bins []string
	for _, argv := range [][]string{cfg.Agent.Command, cfg.Reviewer.Command, cfg.SecondReviewer.Command} {
		if len(argv) > 0 && filepath.Base(argv[0]) == "claude" && !slices.Contains(bins, argv[0]) {
			bins = append(bins, argv[0])
		}
	}
	return bins
}

// hostSubscription은 run·poll·doctor가 claude auth status로 구독 인증을 확인할 설정인지 본다.
// Docker는 agent_env 허용 목록과 새 홈 폴더만 넘겨서 build의 이름 검사로 충분하다.
func hostSubscription(cfg config) bool {
	return cfg.Sandbox.Kind == "host" && cfg.Agent.Auth == subscriptionAuth
}

// subscriptionLogin은 claude 명령마다 claude auth status를 에이전트 단계 환경으로 돌려 구독으로 인증하는지 본다.
// 환경변수를 지워도 설정 파일의 apiKeyHelper나 /login에 저장된 API 키는 남으므로 claude가 실제로 고르는 인증 방식을 묻는다.
func subscriptionLogin(ctx context.Context, r runner.Runner, stateDir string, bins []string) (err error) {
	dir, err := os.MkdirTemp(stateDir, "auth-")
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, os.RemoveAll(dir)) }()
	for _, bin := range bins {
		if err := authStatus(ctx, r, dir, bin); err != nil {
			return fmt.Errorf("%s: %w", bin, err)
		}
	}
	return nil
}

// authStatus는 claude auth status의 JSON에서 authMethod만 본다. 출력의 다른 내용(계정 등)은 오류에 넣지 않는다.
func authStatus(ctx context.Context, r runner.Runner, dir, bin string) error {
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
