package main

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"

	"software-factory/internal/gitx"
	"software-factory/internal/pipeline"
	"software-factory/internal/runner"
	"software-factory/internal/workspace"

	"mvdan.cc/sh/v3/syntax"
)

// quiet는 명령을 돌리고, 실패하면 그 출력을 오류에 담는다. 출력에 든 주소의 사용자 정보는 지운다.
func quiet(ctx context.Context, name string, args ...string) error {
	out, err := exec.CommandContext(ctx, name, args...).CombinedOutput()
	if msg := strings.TrimSpace(string(out)); err != nil && msg != "" {
		return fmt.Errorf("%w: %s", err, gitx.StripUserinfo(msg))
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

// workDirWritable은 에이전트가 돌 실행 환경에서 상태 폴더 아래 작업 폴더에 파일을 쓸 수 있는지 본다.
// Docker 엔진이 VM 안에 있으면 공유 폴더마다 소유자를 다르게 보여 줄 수 있다. 2026-12-18 이 컴퓨터에서 /Users 아래는
// 컨테이너 안에서도 이 사용자 소유였지만 /private/tmp 아래는 root 소유로 보여, 에이전트가 파일을 하나도 쓰지 못하고 실패했다.
func workDirWritable(ctx context.Context, r runner.Runner, stateDir string) (err error) {
	dir, err := os.MkdirTemp(stateDir, "doctor-")
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, workspace.RemoveAll(dir), workspace.RemoveAll(dir+".home")) }()
	if box, ok := r.(runner.Docker); ok {
		box.Owner = ""
		r = box
	}
	out, exit, err := r.Run(ctx, dir, runner.PhaseVerify, []string{"sh", "-c", "touch .factory-doctor && rm .factory-doctor"}, "")
	if err == nil && exit != 0 {
		err = fmt.Errorf("실행 환경이 %s 아래에 파일을 쓰지 못합니다 (%s). Docker가 이 폴더를 이 사용자 소유로 공유하는지 봅니다. 홈 폴더 아래로 옮기면 되는 경우가 많습니다", stateDir, strings.TrimSpace(out))
	}
	return err
}

// missingCommands는 names 가운데 에이전트가 돌 실행 환경(컨테이너나 이 컴퓨터)에 없는 것이다. 컨테이너를 한 번만 띄운다.
func missingCommands(ctx context.Context, r runner.Runner, stateDir string, names []string) (missing []string, err error) {
	dir, err := os.MkdirTemp(stateDir, "doctor-")
	if err != nil {
		return nil, err
	}
	defer func() { err = errors.Join(err, workspace.RemoveAll(dir), workspace.RemoveAll(dir+".home")) }()
	if box, ok := r.(runner.Docker); ok {
		box.Owner = ""
		r = box
	}
	script := `for c do command -v "$c" >/dev/null 2>&1 || echo "$c"; done`
	out, exit, err := r.Run(ctx, dir, runner.PhaseVerify, append([]string{"sh", "-c", script, "sh"}, names...), "")
	if err != nil {
		return nil, err
	}
	if exit != 0 {
		return nil, fmt.Errorf("확인 명령이 %d로 끝났습니다: %s", exit, strings.TrimSpace(out))
	}
	want := map[string]bool{}
	for _, n := range names {
		want[n] = true
	}
	for _, line := range strings.Split(out, "\n") {
		if n := strings.TrimSpace(line); want[n] {
			missing = append(missing, n)
		}
	}
	return missing, nil
}

// notCommands는 명령 자리에 와도 PATH에서 찾지 않는 셸 내장이다.
var notCommands = map[string]bool{"test": true, "[": true, "cd": true, "echo": true, "printf": true, "true": true, "false": true,
	"exit": true, "export": true, "set": true, "unset": true, ":": true, ".": true, "source": true, "read": true, "shift": true,
	"return": true, "wait": true, "trap": true, "local": true, "eval": true, "break": true, "continue": true, "type": true,
	"hash": true, "umask": true, "ulimit": true, "let": true, "declare": true, "typeset": true, "readonly": true, "alias": true,
	"getopts": true, "shopt": true, "builtin": true, "pwd": true}

// commandNames는 셸 명령 글에서 명령 자리에 오는 이름을 순서대로 한 번씩 뽑는다.
// 셸 파서(mvdan.cc/sh)로 읽는다. heredoc 본문, 주석, 산술식, 따옴표 안 공백을 명령으로 잘못 읽지 않기 위해서다.
// 레포 안 파일(./gradlew 같은 / 든 이름), 변수나 따옴표로 된 이름, 셸 내장, 글 안에서 정의한 함수는 뺀다.
// 파서가 읽지 못하는 글은 판단하지 않고 빈 목록을 돌려준다. 없는 도구를 놓치는 쪽이 doctor를 잘못 실패시키는 쪽보다 낫다.
// 그때와 bash 문법일 때는 shellNote가 알릴 글을 낸다.
func commandNames(script string) []string {
	f, _ := parseShell(script)
	if f == nil {
		return nil
	}
	funcs := map[string]bool{}
	syntax.Walk(f, func(n syntax.Node) bool {
		if fd, ok := n.(*syntax.FuncDecl); ok {
			funcs[fd.Name.Value] = true
		}
		return true
	})
	var names []string
	seen := map[string]bool{}
	syntax.Walk(f, func(n syntax.Node) bool {
		call, ok := n.(*syntax.CallExpr)
		if !ok {
			return true
		}
		w := commandWord(call.Args)
		// \go, {go,make}, *.sh처럼 셸이 바꿔 읽는 글자가 든 낱말은 그대로 찾을 수 없다
		if w != "" && !notCommands[w] && !funcs[w] && !seen[w] && !strings.ContainsAny(w, "/\\{}*?[]~") {
			seen[w] = true
			names = append(names, w)
		}
		return true
	})
	return names
}

// parseShell은 검증 명령 글을 POSIX 셸로 읽고, 안 되면 bash로 읽는다. 명령은 sh -c로 돌고 리눅스와 Docker 이미지의 sh는 dash다.
// bash로만 읽히면 note가 "bash"이고, 둘 다 안 되면 파일이 nil이고 note가 "unreadable"이다.
func parseShell(script string) (f *syntax.File, note string) {
	if f, err := syntax.NewParser(syntax.Variant(syntax.LangPOSIX)).Parse(strings.NewReader(script), ""); err == nil {
		return f, ""
	}
	if f, err := syntax.NewParser(syntax.Variant(syntax.LangBash)).Parse(strings.NewReader(script), ""); err == nil {
		return f, "bash"
	}
	return nil, "unreadable"
}

// shellNote는 doctor가 알릴 글이다. 도구를 확인하지 못했거나 dash에서 실패할 수 있는 글이면 비어 있지 않다.
func shellNote(script string) string {
	line, _, _ := strings.Cut(strings.TrimSpace(script), "\n")
	switch _, note := parseShell(script); note {
	case "bash":
		return fmt.Sprintf("알림\t대상 레포 명령\tbash 문법이라 sh가 dash인 곳(리눅스, Docker 이미지)에서 실패할 수 있습니다: %s", line)
	case "unreadable":
		return fmt.Sprintf("알림\t대상 레포 명령\t셸 글을 읽지 못해 부르는 도구를 확인하지 않았습니다: %s", line)
	}
	return ""
}

// commandWord는 한 명령의 낱말들에서 실제로 실행되는 이름을 고른다. 앞에 붙는 감싸개(env, timeout 등)는 건너뛴다.
// 이름이 변수나 따옴표처럼 글자 그대로가 아니면 빈 글이다. command -v 같은 찾기는 실행이 아니라서 빈 글이다.
func commandWord(args []*syntax.Word) string {
	skipFlags := func(a []*syntax.Word, valued ...string) []*syntax.Word {
		for len(a) > 0 && strings.HasPrefix(a[0].Lit(), "-") {
			takes := slices.Contains(valued, a[0].Lit())
			a = a[1:]
			if takes && len(a) > 0 {
				a = a[1:]
			}
		}
		return a
	}
	for len(args) > 0 {
		w := args[0].Lit()
		switch w {
		case "command":
			if len(args) > 1 && (args[1].Lit() == "-v" || args[1].Lit() == "-V") {
				return ""
			}
			args = skipFlags(args[1:])
		case "exec":
			args = skipFlags(args[1:], "-a")
		case "nohup", "time":
			args = skipFlags(args[1:])
		case "env":
			args = args[1:]
			for len(args) > 0 && (strings.HasPrefix(args[0].Lit(), "-") || isAssignment(args[0].Lit())) {
				if slices.Contains([]string{"-u", "-C", "-S", "--unset", "--chdir", "--split-string"}, args[0].Lit()) && len(args) > 1 {
					args = args[1:]
				}
				args = args[1:]
			}
		case "nice":
			args = skipFlags(args[1:], "-n")
		case "timeout":
			args = skipFlags(args[1:], "-k", "-s")
			if len(args) > 0 {
				args = args[1:] // 시간
			}
		default:
			return w
		}
	}
	return ""
}

// isAssignment는 명령 앞의 환경변수 지정(CGO_ENABLED=0)인지다.
func isAssignment(w string) bool {
	eq := strings.IndexByte(w, '=')
	if eq <= 0 {
		return false
	}
	for i, r := range w[:eq] {
		letter := r == '_' || r >= 'A' && r <= 'Z' || r >= 'a' && r <= 'z'
		digit := i > 0 && r >= '0' && r <= '9'
		if !letter && !digit {
			return false
		}
	}
	return true
}

// targetConfig는 대상 레포의 base 브랜치에 설정 파일이 있고 올바른지 보고, 그 설정이 돌리는 셸 명령 글을 돌려준다.
func targetConfig(ctx context.Context, cfg config, stateDir string) (cmds []string, err error) {
	tmp, err := os.MkdirTemp(stateDir, "doctor-")
	if err != nil {
		return nil, err
	}
	defer func() { err = errors.Join(err, os.RemoveAll(tmp)) }()
	peek, err := workspace.Look(ctx, cfg.Repo.URL, cfg.Repo.Base, filepath.Join(tmp, "repo"))
	if err != nil {
		return nil, err
	}
	return peek.Commands(ctx)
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

// hostOfflineNotice는 host 방식에서 verify_offline을 켜지 않았으면 검증 명령이 의존성을 받을 수 있다는 알림 글을 돌려준다.
// 켜면 동작이 바뀌어(준비 단계에서 받지 않은 의존성은 검증에서 실패) 기본으로 켜지 않고 알리기만 한다.
func hostOfflineNotice(cfg config) string {
	if cfg.Sandbox.Kind != "host" || cfg.Sandbox.VerifyOffline {
		return ""
	}
	return "알림\tsandbox.verify_offline\t꺼져 있어 검증 명령이 빠진 의존성이나 툴체인을 네트워크로 받아 통과할 수 있습니다. 의존성을 준비 단계에서 받는 저장소면 켭니다"
}

// doctor는 일감을 돌리기 전에 갖춰야 할 것을 하나씩 확인한다. 아무것도 바꾸지 않는다.
// 설정 파일 자체의 오류는 여기 오기 전에 build가 잡는다.
// API 키 알림과 host 방식 알림은 실패로 세지 않는다. 키로 돌리는 것도 정상 쓰임이고, 로그인된 구독이 있는지는 여기서 알 수 없다.
func doctor(ctx context.Context, out io.Writer, cfg config, deps pipeline.Deps, stateDir string) error {
	failed := 0
	report := func(name string, err error) bool {
		if err != nil {
			failed++
			say(out, "실패\t%s\t%s", name, pipeline.Redact(deps.Secrets, err.Error()))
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

	var repoCmds []string
	if report("대상 레포의 "+cfg.Repo.Base+" 브랜치",
		quiet(ctx, "git", "ls-remote", "--exit-code", "--heads", "--", cfg.Repo.URL, cfg.Repo.Base)) {
		var err error
		repoCmds, err = targetConfig(ctx, cfg, stateDir)
		report("대상 레포의 "+workspace.ConfigPath, err)
	}
	_, err := deps.Tracker.ListReady(ctx)
	report("일감 창구", err)

	if canRun {
		seen := map[string]bool{}
		for _, argv := range [][]string{cfg.Agent.Command, cfg.SpecCheck.Command, cfg.Reviewer.Command, cfg.SecondReviewer.Command} {
			if len(argv) == 0 || seen[argv[0]] {
				continue
			}
			seen[argv[0]] = true
			report("명령 "+argv[0], hasCommand(ctx, deps.Runner, stateDir, argv[0]))
		}
	}

	if canRun {
		report("작업 폴더 쓰기", workDirWritable(ctx, deps.Runner, stateDir))
	}

	// 검증 명령이 부르는 도구가 없으면 에이전트가 시도를 다 쓰고서야 드러난다.
	var names []string
	seenName := map[string]bool{}
	for _, c := range repoCmds {
		if note := shellNote(c); note != "" {
			say(out, "%s", note)
		}
		for _, n := range commandNames(c) {
			if !seenName[n] {
				seenName[n] = true
				names = append(names, n)
			}
		}
	}
	if canRun && len(names) > 0 {
		missing, err := missingCommands(ctx, deps.Runner, stateDir, names)
		if err == nil && len(missing) > 0 {
			err = fmt.Errorf("실행 환경에 없습니다: %s", strings.Join(missing, ", "))
		}
		report("대상 레포 명령 "+strings.Join(names, ", "), err)
	}

	if canRun && hostSubscription(cfg) {
		if bins := claudeCommands(cfg); len(bins) > 0 {
			report("Claude 구독 로그인", subscriptionLogin(ctx, deps.Runner, stateDir, bins, claudeLogin))
		}
		if bins := codexCommands(cfg); len(bins) > 0 {
			report("ChatGPT 로그인", subscriptionLogin(ctx, deps.Runner, stateDir, bins, codexLogin))
		}
	}

	for _, notice := range append([]string{hostAccessNotice(cfg), hostOfflineNotice(cfg), hostAPIKeyNotice(cfg)}, hostOpenAIKeyNotices(cfg)...) {
		if notice != "" {
			say(out, "%s", notice)
		}
	}

	if failed > 0 {
		return fmt.Errorf("점검 %d개가 실패했습니다", failed)
	}
	return nil
}
