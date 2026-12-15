package main

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"

	"software-factory/internal/pipeline"
	"software-factory/internal/runner"
	"software-factory/internal/workspace"
)

// quiet는 명령을 돌리고, 실패하면 그 출력을 오류에 담는다.
func quiet(ctx context.Context, name string, args ...string) error {
	out, err := exec.CommandContext(ctx, name, args...).CombinedOutput()
	if msg := strings.TrimSpace(string(out)); err != nil && msg != "" {
		return fmt.Errorf("%w: %s", err, msg)
	}
	return err
}

// hasCommand는 에이전트가 돌 실행 환경(컨테이너나 이 컴퓨터)에 그 명령이 있는지 본다.
func hasCommand(ctx context.Context, r runner.Runner, stateDir, bin string) (err error) {
	dir, err := os.MkdirTemp(stateDir, "doctor-")
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, workspace.RemoveAll(dir), workspace.RemoveAll(dir+".home")) }()
	// doctor는 잠금 없이 돈다. 소유 표를 붙이면 같은 프로젝트의 poll이 시작하며 이 컨테이너를 지운다.
	if box, ok := r.(runner.Docker); ok {
		box.Owner = ""
		r = box
	}
	_, exit, err := r.Run(ctx, dir, runner.PhaseVerify, []string{"sh", "-c", `command -v "$0"`, bin}, "")
	if err == nil && exit != 0 {
		err = errors.New("실행 환경에 없습니다")
	}
	return err
}

// targetConfig는 대상 레포의 base 브랜치에 설정 파일이 있고 올바른지 본다.
func targetConfig(ctx context.Context, cfg config, stateDir string) (err error) {
	tmp, err := os.MkdirTemp(stateDir, "doctor-")
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, os.RemoveAll(tmp)) }()
	peek, err := workspace.Look(ctx, cfg.Repo.URL, cfg.Repo.Base, filepath.Join(tmp, "repo"))
	if err != nil {
		return err
	}
	return peek.CheckConfig(ctx)
}

// hostAPIKeyNotice는 격리 없는 방식에서 claude가 로그인된 구독을 두고 API 키로 과금하게 되는 환경이면 알릴 글을 돌려준다.
// 격리 없는 방식은 이 프로세스의 환경변수를 그대로 넘기고, claude -p는 API 키가 있으면 항상 그 키를 쓴다.
// 환경변수는 있는지만 본다. 값은 글에 넣지 않는다.
// agent.auth가 subscription이면 키가 claude에 넘어가지 않으므로 알리지 않는다.
func hostAPIKeyNotice(cfg config) string {
	if cfg.Sandbox.Kind != "host" || cfg.Agent.Auth == subscriptionAuth || os.Getenv(apiKeyEnv) == "" || len(claudeCommands(cfg)) == 0 {
		return ""
	}
	return fmt.Sprintf("알림\t환경변수 %s\t값이 있습니다. claude는 이 컴퓨터에 로그인된 구독을 두고 이 키로 과금합니다 (구독으로 돌리려면 이 변수를 지운 셸에서 돌리거나 agent.auth: subscription을 적습니다)", apiKeyEnv)
}

// hostOpenAIKeyNotices는 격리 없는 방식에서 codex가 ChatGPT 로그인을 두고 API 키로 과금할 수 있는 환경이면 값이 있는 이름마다 알릴 글을 돌려준다.
// codex가 키와 로그인 가운데 무엇을 먼저 쓰는지는 문서에 없어 "할 수 있습니다"로 쓴다.
// 환경변수는 있는지만 본다. 값은 글에 넣지 않는다.
// agent.auth가 subscription이면 키가 codex에 넘어가지 않으므로 알리지 않는다.
func hostOpenAIKeyNotices(cfg config) []string {
	if cfg.Sandbox.Kind != "host" || cfg.Agent.Auth == subscriptionAuth || len(codexCommands(cfg)) == 0 {
		return nil
	}
	var notices []string
	for _, name := range []string{openaiKeyEnv, codexKeyEnv} {
		if os.Getenv(name) != "" {
			notices = append(notices, fmt.Sprintf("알림\t환경변수 %s\t값이 있습니다. codex가 ChatGPT 로그인을 두고 이 키로 과금할 수 있습니다 (ChatGPT로 돌리려면 이 변수를 지운 셸에서 돌리거나 agent.auth: subscription을 적습니다)", name))
		}
	}
	return notices
}

// hostAccessNotice는 host 방식이면 같은 사용자의 비밀값을 막지 못한다는 알림 글을 돌려준다.
// 자식 환경에서 이름을 지워도 같은 사용자의 프로세스 환경(ps -E, /proc/<pid>/environ)과 gh 로그인·키체인은 읽힌다.
func hostAccessNotice(cfg config) string {
	if cfg.Sandbox.Kind != "host" {
		return ""
	}
	return "알림\tsandbox.kind host\t에이전트와 검증 명령이 이 컴퓨터 사용자의 토큰과 로그인 정보를 읽을 수 있습니다. 믿지 못하는 일감 글이 들어오는 저장소는 docker 방식으로 돌립니다"
}

// doctor는 일감을 돌리기 전에 갖춰야 할 것을 하나씩 확인한다. 아무것도 바꾸지 않는다.
// 설정 파일 자체의 오류는 여기 오기 전에 build가 잡는다.
// API 키 알림과 host 방식 알림은 실패로 세지 않는다. 키로 돌리는 것도 정상 쓰임이고, 로그인된 구독이 있는지는 여기서 알 수 없다.
func doctor(ctx context.Context, out io.Writer, cfg config, deps pipeline.Deps, stateDir string) error {
	failed := 0
	report := func(name string, err error) bool {
		if err != nil {
			failed++
			say(out, "실패\t%s\t%v", name, err)
			return false
		}
		say(out, "통과\t%s", name)
		return true
	}

	canRun := true
	if cfg.Sandbox.Kind == "docker" {
		canRun = report("docker 데몬", quiet(ctx, "docker", "version", "--format", "{{.Server.Version}}"))
		images := []string{cfg.Sandbox.Image}
		if len(cfg.Sandbox.AgentAllow) > 0 {
			images = append(images, cfg.Sandbox.ProxyImage)
		}
		for _, image := range images {
			if canRun && !report("이미지 "+image, quiet(ctx, "docker", "image", "inspect", "--format", "{{.Id}}", image)) {
				canRun = false
			}
		}
		for _, name := range cfg.Sandbox.AgentEnv {
			var err error
			if os.Getenv(name) == "" {
				err = errors.New("비어 있습니다")
			}
			report("환경변수 "+name, err)
		}
	}

	if report("대상 레포의 "+cfg.Repo.Base+" 브랜치",
		quiet(ctx, "git", "ls-remote", "--exit-code", "--heads", "--", cfg.Repo.URL, cfg.Repo.Base)) {
		report("대상 레포의 "+workspace.ConfigPath, targetConfig(ctx, cfg, stateDir))
	}
	_, err := deps.Tracker.ListReady(ctx)
	report("일감 창구", err)

	if canRun {
		seen := map[string]bool{}
		for _, argv := range [][]string{cfg.Agent.Command, cfg.Reviewer.Command, cfg.SecondReviewer.Command} {
			if len(argv) == 0 || seen[argv[0]] {
				continue
			}
			seen[argv[0]] = true
			report("명령 "+argv[0], hasCommand(ctx, deps.Runner, stateDir, argv[0]))
		}
	}

	if canRun && hostSubscription(cfg) {
		if bins := claudeCommands(cfg); len(bins) > 0 {
			report("Claude 구독 로그인", subscriptionLogin(ctx, deps.Runner, stateDir, bins, claudeLogin))
		}
		if bins := codexCommands(cfg); len(bins) > 0 {
			report("ChatGPT 로그인", subscriptionLogin(ctx, deps.Runner, stateDir, bins, codexLogin))
		}
	}

	for _, notice := range append([]string{hostAccessNotice(cfg), hostAPIKeyNotice(cfg)}, hostOpenAIKeyNotices(cfg)...) {
		if notice != "" {
			say(out, "%s", notice)
		}
	}

	if failed > 0 {
		return fmt.Errorf("점검 %d개가 실패했습니다", failed)
	}
	return nil
}
