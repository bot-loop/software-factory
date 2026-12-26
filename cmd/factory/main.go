// factory: 일감을 받아 에이전트로 구현하고 검증한 뒤 검토 요청까지 올린다.
package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"math"
	"os"
	"os/signal"
	"path/filepath"
	"regexp"
	"runtime/debug"
	"slices"
	"sort"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	"gopkg.in/yaml.v3"

	"software-factory/internal/agent"
	"software-factory/internal/core"
	"software-factory/internal/github"
	"software-factory/internal/gitx"
	"software-factory/internal/jira"
	"software-factory/internal/journal"
	"software-factory/internal/localmd"
	"software-factory/internal/notify"
	"software-factory/internal/pipeline"
	"software-factory/internal/runner"
	"software-factory/internal/state"
)

// config는 프로젝트 설정 파일(factory.yaml)이다. 비밀값은 여기 적지 않고 환경변수로 준다.
type config struct {
	Repo struct {
		URL  string `yaml:"url"`
		Base string `yaml:"base"`
	} `yaml:"repo"`
	Tracker struct {
		Kind       string `yaml:"kind"` // localmd | github | jira
		Dir        string `yaml:"dir"`
		Owner      string `yaml:"owner"`
		Repo       string `yaml:"repo"`
		ReadyLabel string `yaml:"ready_label"`
		Milestone  string `yaml:"milestone"`
		// jira: 사이트 주소, 프로젝트 키, 세 단계에 해당하는 상태 이름, 점검 일감의 이슈 유형
		Site     string `yaml:"site"`
		Project  string `yaml:"project"`
		Statuses struct {
			Ready      string `yaml:"ready"`
			InProgress string `yaml:"in_progress"`
			Review     string `yaml:"review"`
		} `yaml:"statuses"`
		IssueType string `yaml:"issue_type"`
		// 이 사람들이 쓴 일감만 받는다. github에서는 꼭 적어야 한다 (공개 레포는 누구나 이슈를 쓸 수 있다).
		AllowedAuthors []string `yaml:"allowed_authors"`
	} `yaml:"tracker"`
	Publisher struct {
		Kind string `yaml:"kind"` // local | github
		Dir  string `yaml:"dir"`
		// github: 수정 요청을 낼 수 있는 GitHub 계정. 일감 창구도 github면 비워 두면 allowed_authors를 쓴다
		Reviewers []string `yaml:"reviewers"`
		// github: 참이면 poll이 검토 요청이 base와 충돌할 때 알린다
		NotifyConflicts bool `yaml:"notify_conflicts"`
	} `yaml:"publisher"`
	Notifier notifierConfig `yaml:"notifier"`
	// poll 한 바퀴가 끝날 때마다 이 환경변수에 든 Healthchecks식 주소로 성공(주소 그대로)이나 실패(<주소>/fail)를 알린다
	Heartbeat struct {
		URLEnv string `yaml:"url_env"`
	} `yaml:"heartbeat"`
	Sandbox struct {
		Kind         string   `yaml:"kind"` // docker | host (host는 격리 없음)
		Image        string   `yaml:"image"`
		Memory       string   `yaml:"memory"`
		CPUs         string   `yaml:"cpus"`
		AgentNetwork bool     `yaml:"agent_network"` // 에이전트 단계에 네트워크를 전부 연다
		AgentAllow   []string `yaml:"agent_allow"`   // 에이전트 단계에 이 호스트들로만 나가게 한다 (proxy_image 필요)
		ProxyImage   string   `yaml:"proxy_image"`
		AgentEnv     []string `yaml:"agent_env"`
		// host 방식에서 검증 단계에 언어 도구의 오프라인 환경변수(runner.OfflineEnv)를 넣는다. docker 방식은 늘 넣는다
		VerifyOffline bool `yaml:"verify_offline"`
	} `yaml:"sandbox"`
	Agent struct {
		Command []string `yaml:"command"`
		// 에이전트 명령이 실패했을 때 출력의 한 줄이 이 정규식 중 하나에 맞으면 사용량 한도로 본다. 적지 않으면 agent.DefaultLimitPatterns
		LimitPatterns []string `yaml:"limit_patterns"`
		// 에이전트 명령이 일시 오류(transient_patterns, 적지 않으면 agent.DefaultTransientPatterns)로 끝나면
		// retry_delay_seconds(적지 않으면 60) 뒤 retries번까지 다시 부른다. retries를 적지 않으면 다시 부르지 않는다
		Retries           int      `yaml:"retries"`
		RetryDelaySeconds int      `yaml:"retry_delay_seconds"`
		TransientPatterns []string `yaml:"transient_patterns"`
		// 참이면 에이전트가 완료 조건만으로 정할 수 없는 선택을 FACTORY_QUESTION으로 묻고 멈출 수 있다
		AskQuestions bool `yaml:"ask_questions"`
		// subscription이면 claude 명령이 Claude 구독(로그인이나 setup-token 토큰)으로만 인증하게 한다. 비우면 셸의 인증을 그대로 쓴다
		Auth string `yaml:"auth"`
	} `yaml:"agent"`
	Reviewer struct {
		Command []string `yaml:"command"`
		// 참이면 리뷰어가 완료 조건 항목마다 충족 여부를 답한다
		Criteria bool `yaml:"criteria"`
	} `yaml:"reviewer"`
	// 첫 리뷰어가 승인한 시도를 완료 조건 밖의 결함만 보는 지시로 다시 리뷰한다
	SecondReviewer struct {
		Command []string `yaml:"command"`
		// 이 날(YYYY-MM-DD, 이 컴퓨터 시간대 0시) 전에는 두 번째 리뷰의 수정 요청을 기록만 하고 막지 않는다
		ObserveUntil string `yaml:"observe_until"`
	} `yaml:"second_reviewer"`
	// 구현 전에 별도 세션이 일감과 코드를 대조해 빈칸을 질문으로 남긴다. command가 비어 있으면 검사하지 않는다
	SpecCheck struct {
		Command []string `yaml:"command"`
	} `yaml:"spec_check"`
	// 참이면 처음 올릴 때 「자동 병합했다면」 판정을 저널에 적는다. 병합은 하지 않는다
	ShadowMerge bool `yaml:"shadow_merge"`
	Memory      struct {
		Dir      string `yaml:"dir"`
		MaxBytes int    `yaml:"max_bytes"`
	} `yaml:"memory"`
	Limits struct {
		MaxAttempts     int `yaml:"max_attempts"`
		MaxMinutes      int `yaml:"max_minutes"`
		MaxTasksPerPoll int `yaml:"max_tasks_per_poll"`
		MaxInReview     int `yaml:"max_in_review"`
		MaxRunsPerDay   int `yaml:"max_runs_per_day"`
		// 실행 하나의 에이전트 비용 상한(미국 달러). 닿으면 다음 시도를 하지 않는다. 0이면 없음
		MaxCostUSD float64 `yaml:"max_cost_usd"`
		// 일감 하나에서 실패한 check로 여는 재작업의 상한. 0이면 check를 보지 않는다
		MaxCIReworks int `yaml:"max_ci_reworks"`
		// 병합을 확인한 뒤 이 날수 동안 병합 커밋이 base에서 되돌려졌는지 본다. 0이면 보지 않는다
		RevertWatchDays int `yaml:"revert_watch_days"`
		// 올린 뒤 이 날수를 넘겨 review인 일감을 poll이 알린다. 0이면 알리지 않는다
		ReviewReminderDays int `yaml:"review_reminder_days"`
		// 0보다 크면 scout가 점검 실패 일감 본문에 이 날수 안에 병합을 확인한 팩토리 검토 요청을 붙인다
		ScoutMergedDays int `yaml:"scout_merged_days"`
		// 0보다 크면 상태 폴더가 있는 파일 시스템의 남은 공간이 이 MB보다 적을 때 poll이 새 일감과 재작업을 시작하지 않는다
		MinFreeMB int `yaml:"min_free_mb"`
	} `yaml:"limits"`
	Record struct {
		// 0보다 크면 에이전트 단계마다 지시 글을 <상태 폴더>/prompts에 이 바이트까지 남긴다. 0이면 남기지 않는다
		PromptMaxBytes int `yaml:"prompt_max_bytes"`
	} `yaml:"record"`
	WorkDir string `yaml:"work_dir"`

	// mode는 설정 파일에서 읽지 않는다(내보내지 않은 필드).
	mode openMode
}

// openMode는 설정 파일에 적을 수 없는 여는 방법이다.
type openMode struct {
	readOnly bool // 저널만 읽는 명령(status, stats). 일감 창구를 부르지 않으므로 GitHub 토큰을 요구하지 않는다
	control  bool // replay run -control
	quiet    bool // 진행 로그를 버림. 재생의 test 묶음에서 씀
	folder   bool // -C로 여러 프로젝트를 돌림. Rust factory가 쓰는 저널은 오류 없이 건너뛴다
}

// notifierConfig는 알림을 보낼 곳이다. 프로젝트 설정과 요약 설정(digest.yaml)이 같은 모양을 쓴다.
type notifierConfig struct {
	Kind   string `yaml:"kind"` // log | webhook
	Path   string `yaml:"path"`
	URLEnv string `yaml:"url_env"`
	Format string `yaml:"format"` // slack | discord
}

const (
	tokenEnv     = "GITHUB_TOKEN"
	jiraEmailEnv = "JIRA_EMAIL"
	jiraTokenEnv = "JIRA_API_TOKEN"
	// Claude Code의 인증 환경변수. claude -p는 API 키가 있으면 구독 토큰을 쓰지 않는다.
	apiKeyEnv     = "ANTHROPIC_API_KEY"
	authTokenEnv  = "ANTHROPIC_AUTH_TOKEN"
	oauthTokenEnv = "CLAUDE_CODE_OAUTH_TOKEN"
	// OpenAI Codex CLI의 API 키 환경변수. 있으면 ChatGPT 로그인을 두고 API로 과금될 수 있다.
	openaiKeyEnv = "OPENAI_API_KEY"
	codexKeyEnv  = "CODEX_API_KEY"
	// 데몬 factoryd(crates/factoryd)의 토큰. 팩토리는 쓰지 않고 가리고 지우기만 한다
	factorydTokenEnv = "FACTORYD_TOKEN"
	// agent.auth의 값. claude와 codex가 구독(Claude 구독, ChatGPT 로그인)으로만 인증하게 한다.
	subscriptionAuth = "subscription"
)

// claudeRouteEnvs는 claude가 구독 로그인과 구독 토큰을 두고 다른 인증이나 다른 주소로 요청을 보내게 하는 환경변수다.
// 인증 우선순위는 https://code.claude.com/docs/en/authentication 「Authentication precedence」.
var claudeRouteEnvs = []string{
	apiKeyEnv, authTokenEnv, "ANTHROPIC_BASE_URL", "ANTHROPIC_PROFILE",
	"CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY",
}

// codexRouteEnvs는 codex가 ChatGPT 로그인을 두고 API 키나 다른 주소를 쓰게 하는 환경변수다 (https://learn.chatgpt.com/docs/auth).
var codexRouteEnvs = []string{openaiKeyEnv, codexKeyEnv, "OPENAI_BASE_URL"}

// 이보다 짧은 비밀값은 비밀값 검사와 가림에서 뺀다. `1`, `true` 같은 값이 모든 글에 걸리기 때문이다.
const minSecretBytes = 8

// ghTokenEnvs는 gh CLI가 GITHUB_TOKEN 말고도 읽는 토큰 이름이다 (gh help environment).
var ghTokenEnvs = []string{"GH_TOKEN", "GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"}

// secretNames는 팩토리가 비밀값으로 다루는 환경변수 이름이다: 에이전트에 넘기는 값, GitHub(gh CLI 포함)·Jira 토큰, Claude 인증, 데몬(factoryd) 토큰, 웹훅 주소, 살아 있음 신호 주소.
// 가림과 올릴 내용 검사(secrets), host 방식이 자식 프로세스에서 지우는 이름이 이 목록 하나를 쓴다.
func secretNames(cfg config) []string {
	names := append([]string{tokenEnv}, ghTokenEnvs...)
	names = append(names, jiraTokenEnv, apiKeyEnv, authTokenEnv, oauthTokenEnv, openaiKeyEnv, codexKeyEnv, factorydTokenEnv)
	names = append(names, cfg.Sandbox.AgentEnv...)
	for _, name := range []string{cfg.Notifier.URLEnv, cfg.Heartbeat.URLEnv} {
		if name != "" {
			names = append(names, name)
		}
	}
	return names
}

// repoSecretNames는 repo.url에 든 비밀번호를 부르는 이름이다: 적힌 그대로의 값, % 인코딩을 푼 값.
var repoSecretNames = []string{"repo.url의 비밀번호", "repo.url의 비밀번호(% 인코딩을 푼 값)"}

// secrets는 팩토리가 아는 비밀값이다(이름 → 값): secretNames의 환경변수와 repo.url에 든 비밀번호.
// 값이 비었거나 minSecretBytes보다 짧으면 넣지 않는다.
func secrets(cfg config) map[string]string {
	out := map[string]string{}
	for _, name := range secretNames(cfg) {
		if v := os.Getenv(name); len(v) >= minSecretBytes {
			out[name] = v
		}
	}
	for i, v := range gitx.Credentials(cfg.Repo.URL) {
		if len(v) >= minSecretBytes {
			out[repoSecretNames[i]] = v
		}
	}
	return out
}

// limits.max_minutes를 적지 않았을 때의 구현 한 번의 시간 상한.
const defaultMaxDuration = time.Hour

// sandbox.memory·sandbox.cpus를 적지 않았을 때 Docker 컨테이너에 거는 상한. "0"을 적으면 걸지 않는다.
const (
	defaultMemory = "4g"
	defaultCPUs   = "2"
)

// resourceLimit은 설정의 자원 상한 값을 docker run에 넘길 값으로 바꾼다. 비었으면 fallback, "0"이면 빈 값(상한 없음)이다.
func resourceLimit(value, fallback string) string {
	switch value {
	case "":
		return fallback
	case "0":
		return ""
	default:
		return value
	}
}

// agent.retry_delay_seconds를 적지 않았을 때 일시 오류 뒤 다시 부르기까지 기다리는 시간.
const defaultRetryDelay = time.Minute

// readYAML은 설정 파일을 읽는다. 모르는 항목이 있으면 오류다.
func readYAML(path string, into any) error {
	f, err := os.Open(path)
	if err != nil {
		return err
	}
	defer func() { _ = f.Close() }() // 읽기만 한 파일
	dec := yaml.NewDecoder(f)
	dec.KnownFields(true)
	if err := dec.Decode(into); err != nil {
		return fmt.Errorf("%s: %w", path, err)
	}
	return nil
}

func loadConfig(path string) (config, string, error) {
	var cfg config
	if err := readYAML(path, &cfg); err != nil {
		return cfg, "", err
	}
	root, err := filepath.Abs(filepath.Dir(path))
	return cfg, root, err
}

// buildNotifier는 설정에 적힌 종류의 알림 창구를 만든다. logPath는 kind가 log일 때 쓸 파일이다.
func buildNotifier(n notifierConfig, logPath string) (core.Notifier, error) {
	switch n.Kind {
	case "log":
		return notify.Log{Path: logPath, Now: time.Now}, nil
	case "webhook":
		url := os.Getenv(n.URLEnv)
		if n.URLEnv == "" || url == "" {
			return nil, errors.New("webhook 알림은 notifier.url_env에 적은 환경변수에 주소가 있어야 합니다")
		}
		if n.Format != notify.FormatSlack && n.Format != notify.FormatDiscord {
			return nil, fmt.Errorf("notifier.format %q를 모릅니다 (%s, %s)", n.Format, notify.FormatSlack, notify.FormatDiscord)
		}
		return notify.Webhook{URL: url, Format: n.Format}, nil
	default:
		return nil, fmt.Errorf("notifier.kind %q를 모릅니다 (log, webhook)", n.Kind)
	}
}

// stateDir는 저널·잠금·작업 폴더를 두는 곳이다. 상대 경로는 설정 파일이 있는 폴더 기준이다.
func stateDir(cfg config, root string) string {
	switch {
	case cfg.WorkDir == "":
		return filepath.Join(root, ".factory")
	case filepath.IsAbs(cfg.WorkDir):
		return cfg.WorkDir
	default:
		return filepath.Join(root, cfg.WorkDir)
	}
}

// lock은 같은 상태 폴더로 factory가 둘 뜨지 않게 한다. 프로세스가 끝나면 운영체제가 푼다.
func lock(dir string) (*os.File, error) {
	f, err := os.OpenFile(filepath.Join(dir, "lock"), os.O_CREATE|os.O_RDWR, 0o644)
	if err != nil {
		return nil, err
	}
	if err := syscall.Flock(int(f.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		return nil, errors.Join(fmt.Errorf("다른 factory가 %s에서 돌고 있습니다: %w", dir, err), f.Close())
	}
	return f, nil
}

// effectiveMaxAttempts는 설정이 실제로 쓰는 시도 상한이다. 적지 않으면 3이다.
func effectiveMaxAttempts(cfg config) int {
	if cfg.Limits.MaxAttempts == 0 {
		return 3
	}
	return cfg.Limits.MaxAttempts
}

// build는 설정에 적힌 종류대로 역할을 채운다. 상대 경로는 설정 파일이 있는 폴더 기준이다.
// logPrefix는 여러 프로젝트를 함께 돌릴 때 진행 로그가 어느 프로젝트의 것인지 알리는 머리말이다.
func build(cfg config, root string, j *journal.Journal, logPrefix string) (pipeline.Deps, error) {
	abs := func(p, fallback string) string {
		if p == "" {
			p = fallback
		}
		if filepath.IsAbs(p) {
			return p
		}
		return filepath.Join(root, p)
	}
	d := pipeline.Deps{
		Journal:        j,
		MaxDuration:    time.Duration(cfg.Limits.MaxMinutes) * time.Minute,
		AllowedAuthors: cfg.Tracker.AllowedAuthors,
		Secrets:        secrets(cfg),
		RepoURL:        cfg.Repo.URL,
		Base:           cfg.Repo.Base,
		WorkRoot:       filepath.Join(stateDir(cfg, root), "work"),
		MaxAttempts:    effectiveMaxAttempts(cfg),
		MaxInReview:    cfg.Limits.MaxInReview,
		MaxRunsPerDay:  cfg.Limits.MaxRunsPerDay,
		ReviewReminder: time.Duration(cfg.Limits.ReviewReminderDays) * 24 * time.Hour,
		Now:            time.Now,
		Logf:           func(format string, args ...any) { fmt.Fprintf(os.Stderr, logPrefix+format+"\n", args...) },
		Reported:       state.File{Path: filepath.Join(stateDir(cfg, root), "state.json")},
	}
	d.Logf = pipeline.RedactLogf(d.Secrets, d.Logf)
	// 글을 먼저 자르는 창구와 에이전트 명령에 넘긴다
	redact := func(s string) string { return pipeline.Redact(d.Secrets, s) }
	if cfg.mode.quiet {
		d.Logf = func(string, ...any) {}
	}
	d.ControlArm = cfg.mode.control
	if d.RepoURL == "" || d.Base == "" {
		return d, errors.New("repo.url과 repo.base가 필요합니다")
	}
	if cfg.Limits.MaxRunsPerDay < 0 {
		return d, errors.New("limits.max_runs_per_day는 0 이상이어야 합니다 (0이면 제한 없음)")
	}
	if cfg.Limits.MaxCostUSD < 0 {
		return d, errors.New("limits.max_cost_usd는 0 이상이어야 합니다 (0이면 상한 없음)")
	}
	d.MaxCostMicros = int64(math.Round(cfg.Limits.MaxCostUSD * 1e6))
	if cfg.Limits.MaxCIReworks < 0 {
		return d, errors.New("limits.max_ci_reworks는 0 이상이어야 합니다 (0이면 check를 보지 않음)")
	}
	d.MaxCIReworks = cfg.Limits.MaxCIReworks
	d.NotifyConflicts = cfg.Publisher.NotifyConflicts
	if cfg.Limits.RevertWatchDays < 0 {
		return d, errors.New("limits.revert_watch_days는 0 이상이어야 합니다 (0이면 되돌림을 보지 않음)")
	}
	d.RevertWatch = time.Duration(cfg.Limits.RevertWatchDays) * 24 * time.Hour
	if cfg.Limits.ScoutMergedDays < 0 {
		return d, errors.New("limits.scout_merged_days는 0 이상이어야 합니다 (0이면 붙이지 않음)")
	}
	d.ScoutMerged = time.Duration(cfg.Limits.ScoutMergedDays) * 24 * time.Hour
	if cfg.Limits.MinFreeMB < 0 {
		return d, errors.New("limits.min_free_mb는 0 이상이어야 합니다 (0이면 남은 디스크를 보지 않음)")
	}
	if uint64(cfg.Limits.MinFreeMB) > math.MaxUint64>>20 {
		return d, errors.New("limits.min_free_mb가 너무 큽니다 (바이트로 바꾸면 넘칩니다)")
	}
	d.MinFreeBytes = uint64(cfg.Limits.MinFreeMB) << 20
	d.FreeBytes = func() (uint64, error) { return freeBytes(stateDir(cfg, root)) }
	if cfg.Record.PromptMaxBytes < 0 {
		return d, errors.New("record.prompt_max_bytes는 0 이상이어야 합니다 (0이면 지시 글을 남기지 않음)")
	}
	d.PromptMaxBytes = cfg.Record.PromptMaxBytes
	d.PromptDir = filepath.Join(stateDir(cfg, root), "prompts")
	d.CheckBaseline = &pipeline.CheckBaseline{Path: filepath.Join(stateDir(cfg, root), "checks-baseline.json")}
	if cfg.Limits.ReviewReminderDays < 0 {
		return d, errors.New("limits.review_reminder_days는 0보다 커야 합니다")
	}
	switch {
	case cfg.Limits.MaxMinutes < 0:
		return d, errors.New("limits.max_minutes는 0보다 커야 합니다")
	case cfg.Limits.MaxMinutes == 0:
		d.MaxDuration = defaultMaxDuration
	}

	switch cfg.Agent.Auth {
	case "", subscriptionAuth:
	default:
		return d, fmt.Errorf("agent.auth %q를 모릅니다 (비우거나 %s)", cfg.Agent.Auth, subscriptionAuth)
	}
	subscription := cfg.Agent.Auth == subscriptionAuth
	if subscription && len(claudeCommands(cfg))+len(codexCommands(cfg)) == 0 {
		return d, errors.New("agent.auth subscription은 에이전트나 리뷰어 명령이 claude나 codex일 때만 씁니다 (claude 명령도 codex 명령도 없습니다)")
	}

	switch cfg.Sandbox.Kind {
	case "docker":
		if cfg.Sandbox.Image == "" {
			return d, errors.New("sandbox.kind가 docker면 sandbox.image가 필요합니다")
		}
		if len(cfg.Sandbox.AgentAllow) > 0 && (cfg.Sandbox.AgentNetwork || cfg.Sandbox.ProxyImage == "") {
			return d, errors.New("sandbox.agent_allow를 쓰려면 sandbox.proxy_image가 있어야 하고 agent_network는 꺼야 합니다")
		}
		for _, secret := range []string{tokenEnv, jiraTokenEnv} {
			if slices.Contains(cfg.Sandbox.AgentEnv, secret) {
				return d, fmt.Errorf("sandbox.agent_env에 %s를 넣을 수 없습니다 (에이전트가 레포나 일감 창구에 직접 쓸 수 있게 됩니다)", secret)
			}
		}
		if slices.Contains(cfg.Sandbox.AgentEnv, apiKeyEnv) && slices.Contains(cfg.Sandbox.AgentEnv, oauthTokenEnv) {
			return d, fmt.Errorf("sandbox.agent_env에 %s와 %s을 함께 넣을 수 없습니다 (claude -p는 API 키가 있으면 구독 토큰을 두고 API 키로 과금합니다)", apiKeyEnv, oauthTokenEnv)
		}
		if subscription {
			if len(codexCommands(cfg)) > 0 {
				return d, errors.New("agent.auth가 subscription이면 docker 방식에서 codex를 쓸 수 없습니다 (컨테이너는 이 컴퓨터의 ChatGPT 로그인을 읽지 못합니다)")
			}
			for _, name := range append(slices.Clone(claudeRouteEnvs), codexRouteEnvs...) {
				if slices.Contains(cfg.Sandbox.AgentEnv, name) {
					return d, fmt.Errorf("agent.auth가 subscription이면 sandbox.agent_env에 %s를 넣을 수 없습니다 (claude가 구독을 두고 다른 인증이나 주소를 씁니다)", name)
				}
			}
			if len(claudeCommands(cfg)) > 0 && !slices.Contains(cfg.Sandbox.AgentEnv, oauthTokenEnv) {
				return d, fmt.Errorf("agent.auth가 subscription이고 sandbox.kind가 docker면 sandbox.agent_env에 %s가 있어야 합니다 (컨테이너는 이 컴퓨터의 로그인을 읽지 못합니다)", oauthTokenEnv)
			}
		}
		d.Runner = runner.Docker{
			Logf:   d.Logf,
			Owner:  fmt.Sprintf("%x", sha256.Sum256([]byte(stateDir(cfg, root))))[:16],
			Image:  cfg.Sandbox.Image,
			Memory: resourceLimit(cfg.Sandbox.Memory, defaultMemory), CPUs: resourceLimit(cfg.Sandbox.CPUs, defaultCPUs),
			AgentNetwork: cfg.Sandbox.AgentNetwork, AgentEnv: cfg.Sandbox.AgentEnv,
			AgentAllow: cfg.Sandbox.AgentAllow, ProxyImage: cfg.Sandbox.ProxyImage,
		}
	case "host":
		if cfg.Sandbox.AgentNetwork || len(cfg.Sandbox.AgentAllow) > 0 || len(cfg.Sandbox.AgentEnv) > 0 {
			return d, errors.New("sandbox.kind가 host면 agent_network, agent_allow, agent_env는 쓸 수 없습니다 (격리가 없어 적용되지 않습니다)")
		}
		// 비밀값 이름(agent_env는 여기서 늘 비어 있다)을 자식 프로세스에서 지운다. 같은 사용자 권한이라 막는 장치는 아니다(runner.Host).
		host := runner.Host{Drop: secretNames(cfg), AgentKeep: []string{apiKeyEnv, authTokenEnv, oauthTokenEnv, openaiKeyEnv, codexKeyEnv},
			Offline: cfg.Sandbox.VerifyOffline}
		if subscription {
			// 구독으로 가지 않게 하는 이름은 비밀값이 아니어도 모든 단계에서 지운다. 설정 파일의 apiKeyHelper는 여기서 못 막아 run·poll이 claude auth status로 본다.
			host.Drop = append(append(host.Drop, claudeRouteEnvs...), codexRouteEnvs...)
			host.AgentKeep = []string{oauthTokenEnv}
		}
		d.Runner = host
	default:
		return d, fmt.Errorf("sandbox.kind %q를 모릅니다 (docker, host). host는 에이전트와 검증 명령을 격리 없이 이 컴퓨터에서 돌립니다", cfg.Sandbox.Kind)
	}

	gh := &github.Client{Token: os.Getenv(tokenEnv), Owner: cfg.Tracker.Owner, Repo: cfg.Tracker.Repo}
	needGitHub := func() error {
		if gh.Owner == "" || gh.Repo == "" {
			return errors.New("github를 쓰려면 tracker.owner와 tracker.repo가 필요합니다")
		}
		if gh.Token == "" && !cfg.mode.readOnly {
			return fmt.Errorf("github를 쓰려면 환경변수 %s가 필요합니다", tokenEnv)
		}
		return nil
	}

	switch cfg.Tracker.Kind {
	case "localmd":
		d.Tracker = localmd.Tracker{Dir: abs(cfg.Tracker.Dir, "tasks"), Now: time.Now}
	case "github":
		if err := needGitHub(); err != nil {
			return d, err
		}
		if len(d.AllowedAuthors) == 0 {
			return d, errors.New("github 일감을 받으려면 tracker.allowed_authors가 필요합니다 (이슈 글이 에이전트에게 그대로 들어갑니다)")
		}
		ready := cfg.Tracker.ReadyLabel
		if ready == "" {
			ready = "ready"
		}
		d.Tracker = github.Tracker{Client: gh, ReadyLabel: ready, Milestone: cfg.Tracker.Milestone}
	case "jira":
		st := cfg.Tracker.Statuses
		if cfg.Tracker.Site == "" || cfg.Tracker.Project == "" || st.Ready == "" || st.InProgress == "" || st.Review == "" {
			return d, errors.New("jira를 쓰려면 tracker.site, tracker.project, tracker.statuses의 ready·in_progress·review가 필요합니다")
		}
		email, token := os.Getenv(jiraEmailEnv), os.Getenv(jiraTokenEnv)
		if email == "" || token == "" {
			return d, fmt.Errorf("jira를 쓰려면 환경변수 %s와 %s가 필요합니다", jiraEmailEnv, jiraTokenEnv)
		}
		if len(d.AllowedAuthors) == 0 {
			return d, errors.New("jira 일감을 받으려면 tracker.allowed_authors에 보고자의 accountId가 필요합니다 (이슈 글이 에이전트에게 그대로 들어갑니다)")
		}
		d.Tracker = jira.Tracker{
			Client:  &jira.Client{Site: cfg.Tracker.Site, Email: email, Token: token},
			Project: cfg.Tracker.Project, IssueType: cfg.Tracker.IssueType,
			Statuses: jira.Statuses{Ready: st.Ready, InProgress: st.InProgress, Review: st.Review},
		}
	default:
		return d, fmt.Errorf("tracker.kind %q를 모릅니다 (localmd, github, jira)", cfg.Tracker.Kind)
	}

	switch cfg.Publisher.Kind {
	case "local":
		d.Publisher = localmd.Publisher{Dir: abs(cfg.Publisher.Dir, "changes")}
	case "github":
		if err := needGitHub(); err != nil {
			return d, err
		}
		// allowed_authors는 일감 창구의 이름이다. Jira면 accountId라서 GitHub 계정과 견줄 수 없다.
		reviewers := cfg.Publisher.Reviewers
		if len(reviewers) == 0 && cfg.Tracker.Kind == "github" {
			reviewers = cfg.Tracker.AllowedAuthors
		}
		if len(reviewers) == 0 {
			return d, errors.New("publisher.kind가 github면 publisher.reviewers가 필요합니다 (이 GitHub 계정들의 수정 요청만 반영합니다. 일감 창구도 github면 tracker.allowed_authors로 갈음합니다)")
		}
		d.Publisher = github.Publisher{Client: gh, Reviewers: reviewers, ClosesIssue: cfg.Tracker.Kind == "github", Redact: redact}
	default:
		return d, fmt.Errorf("publisher.kind %q를 모릅니다 (local, github)", cfg.Publisher.Kind)
	}

	notifier, err := buildNotifier(cfg.Notifier, abs(cfg.Notifier.Path, ".factory/notify.log"))
	if err != nil {
		return d, err
	}
	d.Notifier = notifier
	if cfg.Heartbeat.URLEnv != "" && os.Getenv(cfg.Heartbeat.URLEnv) == "" {
		return d, fmt.Errorf("heartbeat.url_env에 적은 환경변수 %s가 비어 있습니다", cfg.Heartbeat.URLEnv)
	}

	if len(cfg.Agent.Command) == 0 {
		return d, errors.New("agent.command가 필요합니다")
	}
	limits, err := compilePatterns("agent.limit_patterns", cfg.Agent.LimitPatterns, agent.DefaultLimitPatterns)
	if err != nil {
		return d, err
	}
	transient, err := compilePatterns("agent.transient_patterns", cfg.Agent.TransientPatterns, agent.DefaultTransientPatterns)
	if err != nil {
		return d, err
	}
	if cfg.Agent.Retries < 0 || cfg.Agent.RetryDelaySeconds < 0 {
		return d, errors.New("agent.retries와 agent.retry_delay_seconds는 0 이상이어야 합니다")
	}
	delay := time.Duration(cfg.Agent.RetryDelaySeconds) * time.Second
	if delay == 0 {
		delay = defaultRetryDelay
	}
	command := func(argv []string) agent.Command {
		return agent.Command{Argv: argv, Runner: d.Runner, LimitPatterns: limits,
			Retries: cfg.Agent.Retries, RetryDelay: delay, TransientPatterns: transient, Logf: d.Logf, Redact: redact}
	}
	d.Agent = command(cfg.Agent.Command)
	info, _ := debug.ReadBuildInfo()
	d.FactoryVersion = factoryVersion(info)
	d.AgentVersion = agentVersion(d.Runner, cfg.Agent.Command)
	d.AskQuestions = cfg.Agent.AskQuestions
	if len(cfg.Reviewer.Command) > 0 {
		if err := codexTrustCheck("reviewer.command", cfg.Reviewer.Command); err != nil {
			return d, err
		}
		d.Reviewer = command(cfg.Reviewer.Command)
		// 지문 짓기는 판정이 아니라 이름 붙이기라 첫 리뷰어 명령을 그대로 쓴다
		d.Keyer = d.Reviewer
	} else if cfg.Reviewer.Criteria {
		return d, errors.New("reviewer.criteria를 쓰려면 reviewer.command가 필요합니다")
	}
	d.ReviewCriteria = cfg.Reviewer.Criteria
	if len(cfg.SecondReviewer.Command) > 0 {
		if d.Reviewer == nil {
			return d, errors.New("second_reviewer를 쓰려면 reviewer.command가 필요합니다 (첫 리뷰어가 승인한 뒤에 돕니다)")
		}
		if err := codexTrustCheck("second_reviewer.command", cfg.SecondReviewer.Command); err != nil {
			return d, err
		}
		d.SecondReviewer = command(cfg.SecondReviewer.Command)
	}
	if until := cfg.SecondReviewer.ObserveUntil; until != "" {
		if len(cfg.SecondReviewer.Command) == 0 {
			return d, errors.New("second_reviewer.observe_until을 쓰려면 second_reviewer.command가 필요합니다")
		}
		t, err := time.ParseInLocation("2006-01-02", until, time.Local)
		if err != nil {
			return d, fmt.Errorf("second_reviewer.observe_until %q는 YYYY-MM-DD 꼴이어야 합니다", until)
		}
		d.SecondObserveUntil = t
	}
	if len(cfg.SpecCheck.Command) > 0 {
		if err := codexTrustCheck("spec_check.command", cfg.SpecCheck.Command); err != nil {
			return d, err
		}
		d.SpecChecker = command(cfg.SpecCheck.Command)
	}
	d.ShadowMerge = cfg.ShadowMerge
	if cfg.Memory.Dir != "" {
		d.Memory = localmd.Memory{Dir: abs(cfg.Memory.Dir, ""), MaxBytes: cfg.Memory.MaxBytes, Project: filepath.Base(root)}
	}
	return d, nil
}

// codexTrustCheck는 리뷰어나 명세 검사에 적은 codex exec 명령에 --skip-git-repo-check가 있는지 본다. key는 오류에 적을 설정 키다.
// 이 단계들은 Git 저장소가 아닌 폴더에서 돌아 이 옵션이 없으면 codex가 신뢰 확인에서 끝나므로, 구현·검증을 돌리기 전에 막는다.
// exec가 없는 codex 명령(대화형)은 여기에 쓸 수 없어 다른 오류로 드러나므로 판단하지 않는다.
func codexTrustCheck(key string, argv []string) error {
	if filepath.Base(argv[0]) != "codex" || !slices.Contains(argv[1:], "exec") || slices.Contains(argv[1:], "--skip-git-repo-check") {
		return nil
	}
	return fmt.Errorf("%s의 codex exec에 --skip-git-repo-check가 필요합니다 (이 단계는 Git 저장소가 아닌 폴더에서 돌아 이 옵션이 없으면 codex가 신뢰 확인에서 끝납니다)", key)
}

// freeBytes는 dir가 있는 파일 시스템에서 일반 사용자가 쓸 수 있는 바이트다.
func freeBytes(dir string) (uint64, error) {
	var st syscall.Statfs_t
	if err := syscall.Statfs(dir, &st); err != nil {
		return 0, err
	}
	return st.Bavail * uint64(st.Bsize), nil
}

// compilePatterns는 설정의 정규식 목록을 읽는다. 비어 있으면 fallback을 쓴다. key는 오류에 적을 설정 키다.
func compilePatterns(key string, sources, fallback []string) ([]*regexp.Regexp, error) {
	if len(sources) == 0 {
		sources = fallback
	}
	var out []*regexp.Regexp
	for _, src := range sources {
		re, err := regexp.Compile(src)
		if err != nil {
			return nil, fmt.Errorf("%s의 %q를 정규식으로 읽지 못했습니다: %w", key, src, err)
		}
		out = append(out, re)
	}
	return out, nil
}

// say는 결과 한 줄을 쓴다. 표준 출력이나 메모리에 쓰는 것이라 쓰기 실패를 따로 다루지 않는다.
func say(out io.Writer, format string, args ...any) {
	_, _ = fmt.Fprintf(out, format+"\n", args...)
}

// printBoard는 지금 사람이 알아야 할 일감을 세 묶음으로 낸다. 빈 묶음도 머리 줄은 내서 "없음"이 보이게 한다.
func printBoard(out io.Writer, running, blocked, waiting []journal.BoardRow, now time.Time) {
	for _, g := range []struct {
		head string
		rows []journal.BoardRow
	}{
		{"사람 차례", blocked},
		{"검토 대기", waiting},
		{"도는 중", running},
	} {
		say(out, "%s %d", g.head, len(g.rows))
		for _, r := range g.rows {
			what := r.Outcome
			if r.Cause != "" {
				what += "(" + r.Cause + ")"
			}
			if what == "" {
				what = "-"
			}
			say(out, "  %s\t%s\t%s\t%s\t%s", r.TaskID, what, age(now.Sub(r.Since)), r.Title, r.URL)
		}
	}
}

// age는 지난 시간을 가장 큰 단위 하나로 적는다.
func age(d time.Duration) string {
	switch {
	case d >= 24*time.Hour:
		return fmt.Sprintf("%d일", int(d.Hours())/24)
	case d >= time.Hour:
		return fmt.Sprintf("%d시간", int(d.Hours()))
	default:
		return fmt.Sprintf("%d분", max(int(d.Minutes()), 0))
	}
}

func printResult(out io.Writer, id string, r pipeline.Result) {
	outcome := r.Outcome
	if outcome == "" {
		outcome = "끝나지 않음 (다음 poll에서 이어 감)"
	}
	line := fmt.Sprintf("%s: %s (시도 %d회)", id, outcome, r.Attempts)
	if r.URL != "" {
		line += " " + r.URL
	}
	say(out, "%s", line)
	if r.Detail != "" {
		say(out, "  %s", r.Detail)
	}
}

// run -exit-code의 종료 코드. 0은 올라감, 1은 오류(결과를 내지 못함), 2는 쓰지 않는다. SPEC.md §2-4와 같아야 한다.
var outcomeCodes = map[string]int{
	core.OutcomePublished:   0,
	core.OutcomeNoChange:    10,
	core.OutcomeSkipped:     11,
	core.OutcomeWaiting:     12,
	core.OutcomeEscalated:   13,
	core.OutcomeBlocked:     14,
	core.OutcomeFailed:      15,
	core.OutcomeInterrupted: 16,
}

// 결과가 비었거나(끝나지 않아 다음 poll에서 이어 감) 표에 없는 결과의 코드. 모르는 결과를 올라간 것으로 읽지 않게 한다.
const codeUnfinished = 17

func outcomeCode(outcome string) int {
	if code, ok := outcomeCodes[outcome]; ok {
		return code
	}
	return codeUnfinished
}

// outcomeExit는 run -exit-code가 올라가지 않은 결과를 종료 코드로 알리는 오류다. 결과는 이미 찍었다.
type outcomeExit struct {
	code    int
	outcome string
}

func (e *outcomeExit) Error() string {
	return fmt.Sprintf("결과 %q (종료 코드 %d)", e.outcome, e.code)
}

// printResultJSON은 결과를 JSON 객체 한 줄로 쓴다. 키는 SPEC.md §2-4에 적은 다섯 개다.
func printResultJSON(out io.Writer, id string, r pipeline.Result) error {
	raw, err := json.Marshal(struct {
		Task     string `json:"task"`
		Outcome  string `json:"outcome"`
		Attempts int    `json:"attempts"`
		URL      string `json:"url"`
		Detail   string `json:"detail"`
	}{id, r.Outcome, r.Attempts, r.URL, r.Detail})
	if err != nil {
		return err
	}
	_, err = fmt.Fprintf(out, "%s\n", raw)
	return err
}

// settles는 결과물 창구가 검토 요청의 결말을 알 수 있는지다. 알 수 없으면 병합률을 보이지 않는다.
func printStats(out io.Writer, s journal.Stats, settles bool) {
	rate := func(part, total int) string {
		if total == 0 {
			return "기록 없음"
		}
		return fmt.Sprintf("%d/%d (%.0f%%)", part, total, 100*float64(part)/float64(total))
	}
	say(out, "결과\t실행\t평균 시도\t평균 시간")
	for _, o := range s.Outcomes {
		say(out, "%s\t%d\t%.1f\t%s", o.Outcome, o.Runs, o.AvgAttempts, time.Duration(o.AvgSeconds*float64(time.Second)).Round(time.Second))
	}
	if len(s.Causes) > 0 {
		say(out, "원인\t실행")
		for _, c := range s.Causes {
			say(out, "%s\t%d", c.Cause, c.Runs)
		}
	}
	say(out, "닫히지 않은 실행: %d\n검증 통과: %s\n리뷰 승인: %s\n첫 시도에 올라감: %s",
		s.Unfinished, rate(s.VerifyPassed, s.VerifyTotal), rate(s.ReviewApproved, s.ReviewTotal), rate(s.FirstTry, s.Published))
	if s.TimeoutVerifyTotal > 0 {
		say(out, "시간 초과 뒤 검증 통과: %d/%d", s.TimeoutVerifyPassed, s.TimeoutVerifyTotal)
	}
	if settles {
		say(out, "검토 요청: 병합 %d%s, 병합 없이 닫힘 %d, 검토 중 %d\n병합률: %s",
			s.Merged, untouched(s.MergedKnown, s.MergedUntouched), s.ClosedUnmerged, s.InReview, rate(s.Merged, s.Merged+s.ClosedUnmerged))
	}
	if settles && len(s.Shadow) > 0 {
		say(out, "그림자 병합\t판정\t그대로 병합\t수정 뒤 병합\t닫힘\t검토 중\t병합(head 모름)")
		for _, g := range s.Shadow {
			judged := "보류"
			if g.Merge {
				judged = "병합"
			}
			say(out, "%s\t%s\t%d\t%d\t%d\t%d\t%d", g.Risk, judged, g.Untouched, g.Changed, g.Closed, g.InReview, g.MergeUnknown)
		}
	}
	if s.MergeKnown > 0 {
		say(out, "병합 뒤 되돌림: %d/%d", s.Reverted, s.MergeKnown)
	}
	if s.PublishedWithCost > 0 {
		say(out, "올라간 실행당 평균 비용 $%.2f", float64(s.PublishedCostMicros)/float64(s.PublishedWithCost)/1e6)
	}
	if s.Bugs.Runs > 0 {
		say(out, "결함 일감이 올라감: %s\n그 밖의 일감이 올라감: %s",
			rate(s.Bugs.Published, s.Bugs.Runs), rate(s.Others.Published, s.Others.Runs))
	}
}

// untouched는 병합 수 옆에 붙일 "(손대지 않음 M)"이다. 병합 시점 head를 아는 병합이 없으면(로컬 창구, 이 기록이 생기기 전의 병합) 붙이지 않는다.
func untouched(known, same int) string {
	if known == 0 {
		return ""
	}
	return fmt.Sprintf(" (손대지 않음 %d)", same)
}

// parseSince는 명령 뒤의 -since를 읽는다. "7d"는 now에서 7일 전이고 "2026-12-01"은 그날 0시(now의 시간대)다.
// "4w"는 now에서 28일 전이 든 주의 월요일 0시다. 그때부터 지금까지가 온 주 넷과 이번 주다. "0w"는 이번 주 월요일 0시다.
// ontology 레포의 시각 조건이 같은 표기를 같은 때로 읽는다.
// -since가 없으면 zero를 돌려준다.
func parseSince(cmd string, args []string, now time.Time) (time.Time, error) {
	fs := flag.NewFlagSet(cmd, flag.ContinueOnError)
	fs.SetOutput(io.Discard) // 오류는 돌려주는 값으로 알린다
	value := fs.String("since", "", "")
	if err := fs.Parse(args); err != nil {
		return time.Time{}, fmt.Errorf("%s: %w", cmd, err)
	}
	if fs.NArg() > 0 {
		return time.Time{}, fmt.Errorf("%s에 모르는 인자 %q가 있습니다", cmd, fs.Arg(0))
	}
	if *value == "" {
		return time.Time{}, nil
	}
	if days, ok := strings.CutSuffix(*value, "d"); ok {
		if n, err := strconv.Atoi(days); err == nil && n > 0 {
			return now.AddDate(0, 0, -n), nil
		}
	}
	if weeks, ok := strings.CutSuffix(*value, "w"); ok {
		// 16비트로 읽어 부호가 붙은 수와 날짜 계산이 넘치는 큰 수를 거른다.
		if n, err := strconv.ParseUint(weeks, 10, 16); err == nil {
			y, m, d := now.Date()
			sinceMonday := (int(now.Weekday()) + 6) % 7
			return time.Date(y, m, d-7*int(n)-sinceMonday, 0, 0, 0, 0, now.Location()), nil
		}
	}
	if day, err := time.ParseInLocation(time.DateOnly, *value, now.Location()); err == nil {
		return day, nil
	}
	return time.Time{}, fmt.Errorf("-since %q를 읽을 수 없습니다 (7d 같은 날수, 4w 같은 주의 수, 2026-12-01 같은 날짜)", *value)
}

const usage = `사용법: factory [-c factory.yaml | -C 프로젝트들의 폴더 [-j 함께 돌릴 수]] <명령>
  init <레포 주소> [폴더]   레포를 살펴보고 프로젝트 설정과 대상 레포 설정의 초안을 만든다 (-c, -C와 무관)
  list        준비된 일감 목록 (읽기만)
  run [-json] [-exit-code] <ID>   일감 하나 처리. -json이면 결과를 JSON 한 줄로, -exit-code면 결과마다 다른 종료 코드로
  poll        멈춘 실행을 이어 가고, 검토에서 나온 수정 요청을 반영하고, 검토를 오래 기다린 일감을 알리고, 준비된 일감을 우선순위 순으로 처리
  scout       대상 레포가 정한 점검을 돌리고 실패한 점검을 draft 일감으로 만든다
  clean       결말이 난(검토 요청이 병합되거나 닫힌) 일감의 작업 폴더를 지운다
  status      지금 사람 차례인 일감(멈춘 것), 검토를 기다리는 것, 도는 중인 것. 일감마다 가장 나중 실행만 본다 (읽기만)
  stats [-since 7d|4w|2026-12-01]   실행 집계. -since를 주면 그 뒤에 시작한 실행만 (읽기만)
  digest -since 7d|4w|2026-12-01    -C와 함께. 프로젝트마다 그 뒤에 올라간 것, 사람에게 넘어간 것, 검토 대기, 병합, 병합 없이 닫힌 것을 메시지 하나로 모아 -C 폴더의 digest.yaml에 적힌 곳으로 보낸다
  replay run -label <이름> [-cases 폴더] [-n 횟수] [-split dev|test] [-only 이름,이름] [-control] [-out CSV] [-work 폴더]   고정해 둔 일감(사례)을 -c의 설정으로 다시 돌려 결과를 CSV에 덧붙인다. 끝난 칸은 건너뛴다 (실제 일감 창구에는 닿지 않는다)
  replay compare -a <기준> -b <후보> [-split dev|test] [-alpha 유의 수준] <결과 CSV>      두 설정(이름표나 정체의 앞부분)의 성공 수, 거짓 성공, 시도 수, 비용, Fisher 정확 검정. 후보가 유의하게 나쁘면 3으로 끝난다
  replay extract [-out 폴더] [-since 7d|4w|2026-12-01]   사람이 수정을 요청했거나 병합 없이 닫은 팩토리 PR을 사례 초안으로 꺼낸다 (저널, PR, 일감은 읽기만)
  doctor      일감을 돌리기 전에 갖춰야 할 것(docker, 이미지, 환경변수, 대상 레포, 일감 창구, 에이전트 명령, 작업 폴더 쓰기, 대상 레포의 준비·검증·점검 명령이 부르는 도구)을 확인 (읽기만)

-since의 7d는 지금에서 7일 전의 이 시각, 4w는 28일 전이 든 주의 월요일 0시(온 주 넷과 이번 주), 0w는 이번 주 월요일 0시다.

-C를 주면 그 폴더 바로 아래의 폴더 중 factory.yaml이 있는 것마다 같은 명령을 돌린다.
-j를 주면 그만큼의 프로젝트를 함께 돌린다. 결과는 모두 끝난 뒤 폴더 이름 순으로 찍고, 진행 로그에는 프로젝트 이름이 붙는다.`

func run(ctx context.Context, args []string) error {
	fs := flag.NewFlagSet("factory", flag.ContinueOnError)
	cfgPath := fs.String("c", "factory.yaml", "프로젝트 설정 파일")
	all := fs.String("C", "", "프로젝트 폴더들이 든 폴더")
	jobs := fs.Int("j", 1, "-C일 때 함께 돌릴 프로젝트 수")
	fs.Usage = func() { fmt.Fprintln(os.Stderr, usage) }
	if err := fs.Parse(args); err != nil {
		return err
	}
	if fs.NArg() == 0 {
		fs.Usage()
		return errors.New("명령이 없습니다")
	}
	if fs.Arg(0) == "init" {
		return initProject(ctx, fs.Args()[1:])
	}
	if fs.Arg(0) == "replay" {
		if *all != "" {
			return errors.New("replay는 -C와 함께 쓰지 않습니다 (-c로 견줄 설정 하나를 줍니다)")
		}
		return replayCmd(ctx, *cfgPath, fs.Args()[1:], os.Stdout)
	}
	if *all == "" {
		if fs.Arg(0) == "digest" {
			return errors.New("digest는 -C로 프로젝트들의 폴더를 주어야 합니다 (보낼 곳을 그 폴더의 digest.yaml에서 읽습니다)")
		}
		return runProject(ctx, *cfgPath, fs.Args(), os.Stdout, "")
	}
	beats := &heartbeats{}
	defer beats.send(ctx, stderrLogf)
	configs, err := filepath.Glob(filepath.Join(*all, "*", "factory.yaml"))
	if err != nil {
		return err
	}
	if len(configs) == 0 {
		return fmt.Errorf("%s 아래에 factory.yaml이 든 폴더가 없습니다", *all)
	}
	if fs.Arg(0) == "digest" {
		return digest(ctx, *all, configs, fs.Args()[1:], os.Stdout, time.Now())
	}
	// 프로젝트마다 상태 폴더와 잠금이 따로라서 함께 돌려도 서로 닿지 않는다.
	// 하나씩 돌릴 때는 결과를 바로 찍고, 함께 돌릴 때는 프로젝트별로 모았다가 폴더 이름 순으로 찍는다.
	together := *jobs > 1
	type result struct {
		out bytes.Buffer
		err error
	}
	results := make([]result, len(configs))
	slots := make(chan struct{}, max(*jobs, 1))
	var wg sync.WaitGroup
	for i, path := range configs {
		slots <- struct{}{} // 자리가 날 때까지 기다린다. 그래서 시작 순서는 폴더 이름 순이다
		if ctx.Err() != nil {
			<-slots
			results[i].err = ctx.Err()
			continue
		}
		name := filepath.Base(filepath.Dir(path))
		var out io.Writer = &results[i].out
		if !together {
			fmt.Printf("== %s\n", name)
			out = os.Stdout
		}
		wg.Add(1)
		go func() {
			defer wg.Done()
			defer func() { <-slots }()
			results[i].err = projectRun(ctx, path, fs.Args(), out, name+": ", beats, openMode{folder: true})
		}()
		if !together {
			wg.Wait()
		}
	}
	wg.Wait()
	var failed error
	for i, path := range configs {
		name := filepath.Base(filepath.Dir(path))
		if together {
			fmt.Printf("== %s\n%s", name, results[i].out.String())
		}
		if err := results[i].err; err != nil {
			fmt.Fprintf(os.Stderr, "%s 오류: %v\n", name, err)
			failed = errors.Join(failed, fmt.Errorf("%s: %w", name, err))
		}
	}
	return failed
}

// openProject는 설정 파일을 읽고 저널을 열고 역할을 채운다. dir는 상태 폴더다. 저널(deps.Journal)은 부른 쪽이 닫는다.
func openProject(cfgPath, logPrefix string) (cfg config, deps pipeline.Deps, dir string, err error) {
	return openProjectAs(cfgPath, logPrefix, openMode{})
}

// openProjectAs는 openProject와 같고 mode대로 연다.
func openProjectAs(cfgPath, logPrefix string, mode openMode) (cfg config, deps pipeline.Deps, dir string, err error) {
	cfg, root, err := loadConfig(cfgPath)
	if err != nil {
		return cfg, deps, "", err
	}
	cfg.mode = mode
	dir = stateDir(cfg, root)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return cfg, deps, dir, err
	}
	j, err := journal.Open(filepath.Join(dir, "journal.db"))
	if err != nil {
		return cfg, deps, dir, err
	}
	deps, err = build(cfg, root, j, logPrefix)
	if err != nil {
		return cfg, deps, dir, errors.Join(err, j.Close())
	}
	return cfg, deps, dir, nil
}

func stderrLogf(format string, args ...any) { fmt.Fprintf(os.Stderr, format+"\n", args...) }

// runProject는 설정 파일 하나에 대해 명령 하나를 돌리고, poll이면 끝에 살아 있음 신호를 보낸다.
// 결과는 out에, 진행 로그는 logPrefix를 붙여 표준 오류에 쓴다.
func runProject(ctx context.Context, cfgPath string, args []string, out io.Writer, logPrefix string) error {
	beats := &heartbeats{}
	defer beats.send(ctx, stderrLogf)
	return projectRun(ctx, cfgPath, args, out, logPrefix, beats, openMode{})
}

// redactedError는 글에서 비밀값을 가린 오류다. 원래 오류의 종류는 그대로 찾을 수 있다.
type redactedError struct {
	text string
	err  error
}

func (e *redactedError) Error() string { return e.text }
func (e *redactedError) Unwrap() error { return e.err }

// redactError는 오류 글에 비밀값이 들었으면 가린 오류로 바꾼다. 없으면 그대로 준다.
func redactError(secrets map[string]string, err error) error {
	if err == nil {
		return nil
	}
	text := err.Error()
	if shown := pipeline.Redact(secrets, text); shown != text {
		return &redactedError{text: shown, err: err}
	}
	return err
}

// projectRun은 runProject의 본체다. poll이면 살아 있음 신호를 beats에 모으고 보내지는 않는다(-C면 모든 프로젝트가 끝난 뒤 한 번).
func projectRun(ctx context.Context, cfgPath string, args []string, out io.Writer, logPrefix string, beats *heartbeats, mode openMode) (err error) {
	if len(args) > 0 && (args[0] == "status" || args[0] == "stats") {
		mode.readOnly = true
	}
	cfg, deps, dir, err := openProjectAs(cfgPath, logPrefix, mode)
	if err != nil {
		return err
	}
	cmd := args[0]
	handedOver := false
	if cmd == "poll" && cfg.Heartbeat.URLEnv != "" {
		// 저널 닫기보다 먼저 걸어 두어 닫기 오류까지 본다.
		defer func() {
			if handedOver || errors.Is(err, syscall.EWOULDBLOCK) {
				return // 넘긴 저널이거나 다른 factory가 돌고 있다. 그 poll이 끝날 때 보낸다
			}
			beats.add(os.Getenv(cfg.Heartbeat.URLEnv), err != nil)
		}()
	}
	defer func() { err = redactError(deps.Secrets, err) }() // 저널을 닫은 오류까지 본다
	j := deps.Journal
	defer func() { err = errors.Join(err, j.Close()) }()
	writes := cmd == "run" || cmd == "poll" || cmd == "scout" || cmd == "clean"
	var lockErr error
	if writes {
		held, err := lock(dir)
		if err == nil {
			defer func() { _ = held.Close() }() // 잠금만 쥐던 파일
		}
		lockErr = err
		// 넘기기는 같은 잠금을 쥐고 하므로 잠근 뒤에 본다. 잠그지 못했어도 Rust factory가 도는 중이면 오류가 아니라 넘긴 저널이다.
		if handedOver, err = j.HandedOver(); err != nil {
			return errors.Join(lockErr, err)
		}
		if handedOver {
			if mode.folder {
				stderrLogf("건너뜀\t%s\tRust factory가 쓰는 저널", filepath.Base(filepath.Dir(cfgPath)))
				return nil
			}
			return fmt.Errorf("%s: Rust factory가 쓰는 저널입니다", filepath.Join(dir, "journal.db"))
		}
	}
	if cmd == "run" || cmd == "poll" {
		// docker run -e 이름은 값이 없어도 오류 없이 컨테이너를 띄운다.
		for _, name := range cfg.Sandbox.AgentEnv {
			if os.Getenv(name) == "" {
				return fmt.Errorf("sandbox.agent_env에 적은 환경변수 %s가 비어 있습니다 (에이전트 컨테이너에 값이 들어가지 않습니다)", name)
			}
		}
	}
	if lockErr != nil {
		return lockErr
	}
	if writes {
		// 잠금을 쥐었으니 이 상태 폴더의 실행은 지금 없다. 죽은 실행이 남긴 컨테이너와 네트워크를 치운다.
		if box, ok := deps.Runner.(runner.Docker); ok {
			if err := box.Sweep(ctx); err != nil {
				return err
			}
		}
	}
	if (cmd == "run" || cmd == "poll") && hostSubscription(cfg) {
		if err := errors.Join(subscriptionLogin(ctx, deps.Runner, dir, claudeCommands(cfg), claudeLogin),
			subscriptionLogin(ctx, deps.Runner, dir, codexCommands(cfg), codexLogin)); err != nil {
			return fmt.Errorf("agent.auth subscription: %w", err)
		}
	}

	switch cmd {
	case "list":
		tasks, err := deps.Tracker.ListReady(ctx)
		if err != nil {
			return err
		}
		for _, t := range tasks {
			say(out, "%s\t우선순위 %d\t%s\t%s", t.ID, t.Priority, t.Milestone, t.Title)
		}
		return nil
	case "stats":
		since, err := parseSince(cmd, args[1:], time.Now())
		if err != nil {
			return err
		}
		stats, err := j.Stats(since)
		if err != nil {
			return err
		}
		if !since.IsZero() {
			say(out, "기간: %s 이후에 시작한 실행", since.Format(timeLayout))
		}
		_, settles := deps.Publisher.(core.Settler)
		printStats(out, stats, settles)
		return nil
	case "status":
		running, blocked, waiting, err := j.Board()
		if err != nil {
			return err
		}
		printBoard(out, running, blocked, waiting, time.Now())
		return nil
	case "doctor":
		return doctor(ctx, out, cfg, deps, dir)
	case "clean":
		removed, err := pipeline.Clean(ctx, deps)
		for _, name := range removed {
			say(out, "지움\t%s", name)
		}
		if err == nil && len(removed) == 0 {
			say(out, "지울 작업 폴더가 없습니다")
		}
		return err
	case "scout":
		results, err := pipeline.Scout(ctx, deps)
		for _, r := range results {
			switch {
			case r.Skipped != "":
				say(out, "건너뜀\t%s\t%s", r.Name, r.Skipped)
			case r.Passed:
				say(out, "통과\t%s", r.Name)
				for _, w := range r.Warnings {
					say(out, "경고\t%s\t%s", r.Name, strings.TrimLeft(strings.TrimPrefix(w, "경고"), ":\t "))
				}
			case r.Same:
				say(out, "실패\t%s\t지난 점검과 같아 일감을 만들지 않았습니다 (일감 %s)", r.Name, r.TaskID)
			case r.Created:
				say(out, "실패\t%s\t일감 %s를 만들었습니다 (draft)", r.Name, r.TaskID)
			default:
				say(out, "실패\t%s\t일감 %s가 이미 열려 있습니다", r.Name, r.TaskID)
			}
		}
		if err == nil && len(results) == 0 {
			say(out, "대상 레포의 .factory.yaml에 checks가 없습니다")
		}
		return err
	case "run":
		rfs := flag.NewFlagSet("run", flag.ContinueOnError)
		rfs.SetOutput(io.Discard)
		asJSON := rfs.Bool("json", false, "결과를 JSON 한 줄로")
		exitCode := rfs.Bool("exit-code", false, "결과마다 다른 종료 코드로 끝난다")
		if err := rfs.Parse(args[1:]); err != nil || rfs.NArg() != 1 {
			return errors.New("run에는 일감 ID 하나가 필요합니다 (run [-json] [-exit-code] <ID>)")
		}
		id := rfs.Arg(0)
		res, err := pipeline.Run(ctx, deps, id)
		if err != nil {
			return err
		}
		if *asJSON {
			if err := printResultJSON(out, id, res); err != nil {
				return err
			}
		} else {
			printResult(out, id, res)
		}
		if code := outcomeCode(res.Outcome); *exitCode && code != 0 {
			return &outcomeExit{code: code, outcome: res.Outcome}
		}
		return nil
	case "poll":
		results, err := pipeline.Poll(ctx, deps, cfg.Limits.MaxTasksPerPoll)
		ids := make([]string, 0, len(results))
		for id := range results {
			ids = append(ids, id)
		}
		sort.Strings(ids)
		for _, id := range ids {
			printResult(out, id, results[id])
		}
		return err
	default:
		fmt.Fprintln(os.Stderr, usage)
		return fmt.Errorf("명령 %q를 모릅니다", cmd)
	}
}

// exitFor는 오류를 종료 코드로 바꾼다. run -exit-code의 결과 코드는 오류 글 없이 그 코드로, 나머지는 글을 적고 1이다.
// -C에서 다른 오류와 섞였으면 오류가 우선이라 1이다.
func exitFor(err error, stderr io.Writer) int {
	if oe, ok := err.(*outcomeExit); ok {
		return oe.code
	}
	say(stderr, "오류: %v", err)
	return 1
}

func main() {
	// cron·launchd·kill이 보내는 신호에도 컨테이너와 네트워크를 치우고 끝나게 한다.
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM, syscall.SIGHUP)
	defer stop()
	if err := run(ctx, os.Args[1:]); err != nil {
		os.Exit(exitFor(err, os.Stderr))
	}
}
