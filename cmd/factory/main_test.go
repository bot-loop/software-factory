package main

import (
	"bytes"
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"software-factory/internal/agent"
	"software-factory/internal/core"
	"software-factory/internal/github"
	"software-factory/internal/journal"
	"software-factory/internal/runner"
)

// 그대로 build를 통과하는 설정이다. 각 테스트는 여기서 sandbox 부분만 바꿔 쓴다.
const validRest = `
repo:
  url: https://example.com/repo.git
  base: main
tracker:
  kind: localmd
publisher:
  kind: local
notifier:
  kind: log
agent:
  command: ["true"]
`

func writeConfig(t *testing.T, body string) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "factory.yaml")
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
	return path
}

func TestStateDir(t *testing.T) {
	root := filepath.Join(string(filepath.Separator), "proj")
	absolute := filepath.Join(string(filepath.Separator), "var", "factory")
	cases := []struct {
		name    string
		workDir string
		want    string
	}{
		{"work_dir 없음", "", filepath.Join(root, ".factory")},
		{"절대 경로", absolute, absolute},
		{"상대 경로", filepath.Join("state", "f"), filepath.Join(root, "state", "f")},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			if got := stateDir(config{WorkDir: c.workDir}, root); got != c.want {
				t.Errorf("stateDir(work_dir=%q) = %q, 기대 %q", c.workDir, got, c.want)
			}
		})
	}
}

func TestLoadConfig(t *testing.T) {
	path := writeConfig(t, "sandbox:\n  kind: host\nwork_dir: state\n"+validRest)
	cfg, root, err := loadConfig(path)
	if err != nil {
		t.Fatalf("올바른 설정을 읽지 못했습니다: %v", err)
	}
	if cfg.Sandbox.Kind != "host" || cfg.WorkDir != "state" || cfg.Repo.Base != "main" {
		t.Errorf("읽은 값이 다릅니다: %+v", cfg)
	}
	if want := filepath.Dir(path); root != want {
		t.Errorf("root = %q, 기대 %q", root, want)
	}
}

func TestLoadConfigRejectsUnknownField(t *testing.T) {
	cases := map[string]string{
		"최상위":       "sandbox:\n  kind: host\nno_such_field: 1\n" + validRest,
		"sandbox 안": "sandbox:\n  kind: host\n  agent_netwrok: true\n" + validRest,
	}
	for name, body := range cases {
		t.Run(name, func(t *testing.T) {
			path := writeConfig(t, body)
			_, _, err := loadConfig(path)
			if err == nil {
				t.Fatal("모르는 항목이 든 설정을 받아들였습니다")
			}
			if !strings.Contains(err.Error(), "not found in type") {
				t.Errorf("모르는 항목 때문에 난 오류가 아닙니다: %v", err)
			}
			if !strings.Contains(err.Error(), path) {
				t.Errorf("오류에 설정 파일 경로가 없습니다: %v", err)
			}
		})
	}
}

// 수정 요청을 낼 사람은 GitHub 계정이다. Jira 창구의 allowed_authors(accountId)로 갈음하면 안 된다.
func TestBuild_JiraTrackerNeedsGitHubReviewers(t *testing.T) {
	t.Setenv(tokenEnv, "tok")
	t.Setenv(jiraEmailEnv, "me@example.com")
	t.Setenv(jiraTokenEnv, "tok")
	base := `repo: {url: "https://github.com/o/r", base: main}
tracker:
  kind: jira
  site: https://example.atlassian.net
  project: ABC
  statuses: {ready: Ready, in_progress: In Progress, review: In Review}
  owner: o
  repo: r
  allowed_authors: ["5b10a2844c20165700ede21g"]
notifier: {kind: log}
sandbox: {kind: host}
agent: {command: [true]}
`
	cfg, root, err := loadConfig(writeConfig(t, base+"publisher: {kind: github}\n"))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := build(cfg, root, nil, ""); err == nil || !strings.Contains(err.Error(), "publisher.reviewers") {
		t.Errorf("reviewers 없이 받아들임: %v", err)
	}
	cfg, root, err = loadConfig(writeConfig(t, base+"publisher: {kind: github, reviewers: [octocat]}\n"))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	if got := deps.Publisher.(github.Publisher).Reviewers; !slices.Equal(got, []string{"octocat"}) {
		t.Errorf("reviewers = %v", got)
	}
}

func TestBuild(t *testing.T) {
	// 환경에 토큰이 있든 없든 같은 결과가 나오게 한다. 이 설정들은 github를 쓰지 않는다.
	t.Setenv(tokenEnv, "")

	cases := []struct {
		name    string
		sandbox string
		wantErr string // 비어 있으면 성공해야 한다
	}{
		{"host", "sandbox:\n  kind: host\n", ""},
		{"docker", "sandbox:\n  kind: docker\n  image: img\n  agent_env: [OTHER_KEY]\n", ""},
		{"sandbox.kind 없음", "", `sandbox.kind ""를 모릅니다`},
		{"agent_env에 GITHUB_TOKEN", "sandbox:\n  kind: docker\n  image: img\n  agent_env: [OTHER_KEY, GITHUB_TOKEN]\n",
			"sandbox.agent_env에 GITHUB_TOKEN를 넣을 수 없습니다"},
		{"agent_env에 JIRA_API_TOKEN", "sandbox:\n  kind: docker\n  image: img\n  agent_env: [JIRA_API_TOKEN]\n",
			"sandbox.agent_env에 JIRA_API_TOKEN를 넣을 수 없습니다"},
		{"agent_env에 구독 토큰만", "sandbox:\n  kind: docker\n  image: img\n  agent_env: [CLAUDE_CODE_OAUTH_TOKEN]\n", ""},
		{"agent_env에 API 키와 구독 토큰", "sandbox:\n  kind: docker\n  image: img\n  agent_env: [CLAUDE_CODE_OAUTH_TOKEN, ANTHROPIC_API_KEY]\n",
			"sandbox.agent_env에 ANTHROPIC_API_KEY와 CLAUDE_CODE_OAUTH_TOKEN을 함께 넣을 수 없습니다"},
		{"review_reminder_days 음수", "sandbox:\n  kind: host\nlimits: {review_reminder_days: -1}\n",
			"limits.review_reminder_days는 0보다 커야 합니다"},
		{"host에 agent_allow", "sandbox:\n  kind: host\n  agent_allow: [example.com]\n",
			"sandbox.kind가 host면"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			cfg, root, err := loadConfig(writeConfig(t, c.sandbox+validRest))
			if err != nil {
				t.Fatal(err)
			}
			_, err = build(cfg, root, nil, "")
			if c.wantErr == "" {
				if err != nil {
					t.Fatalf("올바른 설정을 거절했습니다: %v", err)
				}
				return
			}
			if err == nil {
				t.Fatal("거절해야 할 설정을 받아들였습니다")
			}
			if !strings.Contains(err.Error(), c.wantErr) {
				t.Errorf("오류 = %q, %q가 들어 있어야 합니다", err, c.wantErr)
			}
		})
	}
}

// agent_env에 적은 환경변수가 비어 있으면 run과 poll은 컨테이너를 만들기 전에 멈춘다.
func TestRunProject_EmptyAgentEnv(t *testing.T) {
	t.Setenv(tokenEnv, "")
	t.Setenv("FACTORY_TEST_AGENT_KEY", "")
	path := writeConfig(t, "sandbox:\n  kind: docker\n  image: img\n  agent_env: [FACTORY_TEST_AGENT_KEY]\n"+validRest)
	for _, args := range [][]string{{"run", "1"}, {"poll"}} {
		err := runProject(t.Context(), path, args, io.Discard, "")
		if want := "환경변수 FACTORY_TEST_AGENT_KEY가 비어 있습니다"; err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%v: 오류 = %v, %q가 들어 있어야 합니다", args, err, want)
		}
	}
}

// review_reminder_days는 날수다. 적지 않으면 0이고 알리지 않는다.
// 격리 없는 방식에서 claude를 돌리는데 셸에 API 키가 있으면 doctor가 알린다. 값은 글에 넣지 않는다.
func TestHostAPIKeyNotice(t *testing.T) {
	const secret = "sk-ant-test-value"
	with := func(sandbox string, agent, reviewer []string) config {
		var cfg config
		cfg.Sandbox.Kind = sandbox
		cfg.Agent.Command = agent
		cfg.Reviewer.Command = reviewer
		return cfg
	}
	claude, other := []string{"claude", "-p"}, []string{"sh", "-c", "claude -p"}
	for name, c := range map[string]struct {
		cfg  config
		key  string
		want bool
	}{
		"host, 에이전트가 claude":     {with("host", claude, nil), secret, true},
		"host, 리뷰어만 claude":      {with("host", other, claude), secret, true},
		"host, 경로로 적은 claude":    {with("host", []string{"/opt/homebrew/bin/claude", "-p"}, nil), secret, true},
		"host, 키 없음":             {with("host", claude, claude), "", false},
		"host, 다른 명령":            {with("host", other, nil), secret, false},
		"docker는 agent_env만 넘긴다": {with("docker", claude, claude), secret, false},
	} {
		t.Setenv(apiKeyEnv, c.key)
		got := hostAPIKeyNotice(c.cfg)
		if (got != "") != c.want {
			t.Errorf("%s: 알림 = %q, 기대 %v", name, got, c.want)
		}
		if strings.Contains(got, secret) {
			t.Errorf("%s: 알림에 환경변수의 값이 들어갔습니다: %q", name, got)
		}
		if c.want && !strings.HasPrefix(got, "알림\t환경변수 "+apiKeyEnv+"\t") {
			t.Errorf("%s: 알림 = %q", name, got)
		}
	}
}

func TestBuild_ReviewReminderDays(t *testing.T) {
	for limits, want := range map[string]time.Duration{"": 0, "limits: {review_reminder_days: 3}\n": 72 * time.Hour} {
		cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+limits+validRest))
		if err != nil {
			t.Fatal(err)
		}
		deps, err := build(cfg, root, nil, "")
		if err != nil || deps.ReviewReminder != want {
			t.Errorf("%q: ReviewReminder = %s, 기대 %s, 오류 = %v", limits, deps.ReviewReminder, want, err)
		}
	}
}

// max_runs_per_day는 하루에 새로 시작하는 실행 수다. 적지 않으면 0이고 제한이 없다. 음수는 설정 오류다.
func TestConfig_RejectsNegativeDailyLimit(t *testing.T) {
	for limits, want := range map[string]int{"": 0, "limits: {max_runs_per_day: 3}\n": 3} {
		cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+limits+validRest))
		if err != nil {
			t.Fatal(err)
		}
		deps, err := build(cfg, root, nil, "")
		if err != nil || deps.MaxRunsPerDay != want {
			t.Errorf("%q: MaxRunsPerDay = %d, 기대 %d, 오류 = %v", limits, deps.MaxRunsPerDay, want, err)
		}
	}
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\nlimits: {max_runs_per_day: -1}\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := build(cfg, root, nil, ""); err == nil || !strings.Contains(err.Error(), "limits.max_runs_per_day는 0 이상이어야 합니다") {
		t.Errorf("오류 = %v", err)
	}
}

// 결과물 창구가 검토 요청의 결말을 알 수 없으면 병합률을 보이지 않는다.
func TestPrintStats_MergeRateOnlyWhenKnown(t *testing.T) {
	s := journal.Stats{Published: 4, FirstTry: 3, Merged: 2, ClosedUnmerged: 1, InReview: 1}
	var known, unknown strings.Builder
	printStats(&known, s, true)
	printStats(&unknown, s, false)
	if !strings.Contains(known.String(), "검토 요청: 병합 2, 병합 없이 닫힘 1, 검토 중 1\n병합률: 2/3 (67%)") {
		t.Errorf("출력:\n%s", known.String())
	}
	if strings.Contains(unknown.String(), "병합") || !strings.Contains(unknown.String(), "첫 시도에 올라감: 3/4 (75%)") {
		t.Errorf("출력:\n%s", unknown.String())
	}
}

// 비용이 적힌 올라간 실행이 있으면 평균 비용을 한 줄로 보인다. 없으면 줄을 내지 않는다.
func TestPrintStats_AverageCost(t *testing.T) {
	var with, without strings.Builder
	printStats(&with, journal.Stats{Published: 3, PublishedWithCost: 2, PublishedCostMicros: 400000}, false)
	printStats(&without, journal.Stats{Published: 3}, false)
	if !strings.Contains(with.String(), "올라간 실행당 평균 비용 $0.20\n") {
		t.Errorf("출력:\n%s", with.String())
	}
	if strings.Contains(without.String(), "비용") {
		t.Errorf("출력:\n%s", without.String())
	}
}

// 병합 시점 head를 아는 병합이 있으면 병합 수 옆에 손대지 않은 수를 보인다.
func TestPrintStats_UntouchedMerges(t *testing.T) {
	var out strings.Builder
	printStats(&out, journal.Stats{Published: 4, Merged: 3, MergedKnown: 2, MergedUntouched: 1, ClosedUnmerged: 1}, true)
	if !strings.Contains(out.String(), "검토 요청: 병합 3 (손대지 않음 1), 병합 없이 닫힘 1, 검토 중 0\n병합률: 3/4 (75%)") {
		t.Errorf("출력:\n%s", out.String())
	}
}

func TestMergedNote(t *testing.T) {
	merged := []journal.Entry{{MergedHead: journal.MergedHeadSame}, {MergedHead: journal.MergedHeadChanged}, {}}
	if got := mergedNote(merged); got != " (손대지 않음 1)" {
		t.Errorf("병합 옆 = %q", got)
	}
	if got := mergedNote([]journal.Entry{{}}); got != "" {
		t.Errorf("head를 모르는 병합만 있는데 = %q", got)
	}
}

// agent.limit_patterns를 적지 않으면 기본 패턴을 쓴다. 적으면 그것을 구현과 리뷰 명령 모두에 쓰고, 정규식이 틀리면 설정 오류다.
func TestBuild_LimitPatterns(t *testing.T) {
	withAgent := func(agentConf string) string {
		return "sandbox:\n  kind: host\nreviewer: {command: [sh]}\n" + strings.Replace(validRest, "agent:\n  command: [\"true\"]\n", agentConf, 1)
	}
	patterns := func(a core.Agent) []string {
		var out []string
		for _, re := range a.(agent.Command).LimitPatterns {
			out = append(out, re.String())
		}
		return out
	}
	for agentConf, want := range map[string]string{
		"agent: {command: [sh]}\n":                                       agent.DefaultLimitPatterns[0],
		"agent: {command: [sh], limit_patterns: ['(?i)rate limited']}\n": "(?i)rate limited",
	} {
		cfg, root, err := loadConfig(writeConfig(t, withAgent(agentConf)))
		if err != nil {
			t.Fatal(err)
		}
		deps, err := build(cfg, root, nil, "")
		if err != nil {
			t.Fatal(err)
		}
		if got := patterns(deps.Agent); len(got) != 1 || got[0] != want {
			t.Errorf("%q: 구현 패턴 = %q", agentConf, got)
		}
		if got := patterns(deps.Reviewer); len(got) != 1 || got[0] != want {
			t.Errorf("%q: 리뷰 패턴 = %q", agentConf, got)
		}
	}
	cfg, root, err := loadConfig(writeConfig(t, withAgent("agent: {command: [sh], limit_patterns: ['(']}\n")))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := build(cfg, root, nil, ""); err == nil || !strings.Contains(err.Error(), "agent.limit_patterns") {
		t.Errorf("오류 = %v", err)
	}
}

func TestParseSince(t *testing.T) {
	now := time.Date(2026, 12, 9, 15, 30, 0, 0, time.FixedZone("KST", 9*60*60))
	cases := []struct {
		args []string
		want time.Time
	}{
		{nil, time.Time{}},
		{[]string{"-since", "7d"}, now.AddDate(0, 0, -7)},
		{[]string{"-since=1d"}, now.AddDate(0, 0, -1)},
		{[]string{"-since", "2026-12-01"}, time.Date(2026, 12, 1, 0, 0, 0, 0, now.Location())},
	}
	for _, c := range cases {
		if got, err := parseSince("stats", c.args, now); err != nil || !got.Equal(c.want) {
			t.Errorf("%v = %s, 기대 %s, 오류 = %v", c.args, got, c.want, err)
		}
	}
	for _, args := range [][]string{
		{"-since", "0d"}, {"-since", "-3d"}, {"-since", "7"}, {"-since", "week"}, {"-since", "2026-13-01"},
		{"-since", "w"}, {"-since", "-1w"}, {"-since", "+1w"}, {"-since", "1.5w"}, {"-since", "1W"}, {"-since", "65536w"}, {"-since", "1wd"},
		{"-since"}, {"-until", "7d"}, {"7d"},
	} {
		if got, err := parseSince("stats", args, now); err == nil {
			t.Errorf("%v를 받아들였습니다: %s", args, got)
		}
	}
}

// stats -since는 그 뒤에 시작한 실행만 세고 기간을 첫 줄에 적는다. -since가 없으면 출력이 전과 같다.
// 주의 수는 그만큼 앞선 주의 월요일 0시다. 지금이 주의 어디든 같은 월요일이고 0w는 이번 주 월요일이다.
// ontology의 시각 조건(4w)과 같은 때를 가리켜야 한다.
func TestParseSince_Weeks(t *testing.T) {
	kst := time.FixedZone("KST", 9*60*60)
	la, err := time.LoadLocation("America/Los_Angeles")
	if err != nil {
		t.Fatal(err)
	}
	at := func(loc *time.Location, year int, month time.Month, day, hour, minute int) time.Time {
		return time.Date(year, month, day, hour, minute, 0, 0, loc)
	}
	wednesday := at(kst, 2026, 12, 9, 15, 30)
	for _, c := range []struct {
		value     string
		now, want time.Time
	}{
		{"4w", wednesday, at(kst, 2026, 11, 9, 0, 0)},
		{"1w", wednesday, at(kst, 2026, 11, 30, 0, 0)},
		{"0w", wednesday, at(kst, 2026, 12, 7, 0, 0)},
		{"0w", at(kst, 2026, 12, 7, 0, 0), at(kst, 2026, 12, 7, 0, 0)},    // 월요일 0시
		{"0w", at(kst, 2026, 12, 13, 23, 59), at(kst, 2026, 12, 7, 0, 0)}, // 일요일의 끝
		{"1w", at(kst, 2026, 12, 13, 23, 59), at(kst, 2026, 11, 30, 0, 0)},
		{"6w", at(kst, 2026, 2, 2, 9, 0), at(kst, 2025, 12, 22, 0, 0)}, // 해를 넘는다
		// 서쪽 시간대의 일요일 저녁은 UTC로 월요일이다. 주는 그 시간대의 달력으로 정한다.
		{"0w", at(la, 2026, 12, 13, 20, 0), at(la, 2026, 12, 7, 0, 0)},
		{"1w", at(la, 2026, 12, 13, 20, 0), at(la, 2026, 11, 30, 0, 0)},
		// 서머타임이 바뀐 주에도 월요일 0시다. 2026년에는 3월 8일에 시작해 11월 1일에 끝났다.
		{"1w", at(la, 2026, 11, 4, 12, 0), at(la, 2026, 10, 26, 0, 0)},
		{"0w", at(la, 2026, 11, 1, 1, 30), at(la, 2026, 10, 26, 0, 0)},
		{"1w", at(la, 2026, 3, 11, 12, 0), at(la, 2026, 3, 2, 0, 0)},
	} {
		got, err := parseSince("stats", []string{"-since", c.value}, c.now)
		if err != nil || !got.Equal(c.want) {
			t.Errorf("%s(지금 %s) = %s, 기대 %s, 오류 = %v", c.value, c.now, got, c.want, err)
		}
	}
	// 11월 4일 정오에서 10월 26일 0시까지는 달력으로 9일 12시간이고 그 사이 하루가 25시간이었다.
	now := at(la, 2026, 11, 4, 12, 0)
	if got, err := parseSince("digest", []string{"-since", "1w"}, now); err != nil || now.Sub(got) != 229*time.Hour {
		t.Errorf("서머타임이 끝난 주의 1w = %s, 오류 = %v", got, err)
	}
	// 날수의 뜻은 그대로다. 7d는 지금에서 7일 전의 이 시각이고 1w와 다른 때다.
	if got, err := parseSince("stats", []string{"-since", "7d"}, wednesday); err != nil || !got.Equal(at(kst, 2026, 12, 2, 15, 30)) {
		t.Errorf("7d = %s, 오류 = %v", got, err)
	}
}

func TestRunProject_StatsSince(t *testing.T) {
	path := writeConfig(t, "sandbox:\n  kind: host\n"+validRest)
	dir := filepath.Join(filepath.Dir(path), ".factory")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	j, err := journal.Open(filepath.Join(dir, "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	for task, started := range map[string]time.Time{"T-1": now.AddDate(0, 0, -10), "T-2": now.Add(-time.Hour)} {
		run, err := j.Start(task, task, false, started)
		if err != nil {
			t.Fatal(err)
		}
		if err := j.Finish(run, "published", 1, "", "", started.Add(time.Minute)); err != nil {
			t.Fatal(err)
		}
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}

	var whole, week strings.Builder
	if err := runProject(t.Context(), path, []string{"stats"}, &whole, ""); err != nil {
		t.Fatal(err)
	}
	if err := runProject(t.Context(), path, []string{"stats", "-since", "7d"}, &week, ""); err != nil {
		t.Fatal(err)
	}
	if strings.Contains(whole.String(), "기간") || !strings.Contains(whole.String(), "published\t2\t") {
		t.Errorf("전체 출력:\n%s", whole.String())
	}
	if !strings.HasPrefix(week.String(), "기간: ") || !strings.Contains(week.String(), "published\t1\t") {
		t.Errorf("7일 출력:\n%s", week.String())
	}
	if err := runProject(t.Context(), path, []string{"stats", "-since", "soon"}, &week, ""); err == nil {
		t.Error("읽을 수 없는 -since를 받아들였습니다")
	}
}

func TestDigestMessage(t *testing.T) {
	now := time.Date(2026, 12, 9, 9, 0, 0, 0, time.UTC)
	since := now.AddDate(0, 0, -7)
	news := journal.Digest{
		Published: []journal.Entry{{TaskID: "T-2", Title: "새 기능", URL: "https://example.com/pr/2"}},
		Handed:    []journal.Entry{{TaskID: "T-3", Title: "막힌 일", Outcome: "escalated"}},
		Waiting:   []journal.Entry{{TaskID: "T-1", Title: "오래된 요청", URL: "https://example.com/pr/1", Ended: now.Add(-5*24*time.Hour - time.Hour)}},
		Merged:    []journal.Entry{{TaskID: "T-0", Title: "끝난 일", URL: "https://example.com/pr/0"}},
		Closed:    []journal.Entry{{TaskID: "T-4", Title: "버린 일", URL: "https://example.com/pr/4"}},
	}
	msg, ok := digestMessage(since, now, []projectDigest{
		{name: "app-a", digest: news, settles: true},
		{name: "app-b", err: errors.New("저널을 열지 못함")},
		{name: "app-c", settles: true},
		{name: "app-d", digest: news},
	})
	want := `[요약] 2026-12-02 09:00 이후 (프로젝트 4개)

app-a: 올라감 1, 사람에게 넘어감 1, 검토 대기 1, 병합 1, 닫힘 1
app-b: 읽지 못함 (저널을 열지 못함)
app-d: 올라감 1, 사람에게 넘어감 1

== app-a
올라감
- T-2 새 기능 https://example.com/pr/2
사람에게 넘어감
- T-3 막힌 일 (escalated)
검토 대기
- T-1 오래된 요청 5일째 https://example.com/pr/1
병합
- T-0 끝난 일 https://example.com/pr/0
닫힘
- T-4 버린 일 https://example.com/pr/4

== app-d
올라감
- T-2 새 기능 https://example.com/pr/2
사람에게 넘어감
- T-3 막힌 일 (escalated)`
	if !ok || msg != want {
		t.Errorf("ok = %v, 글:\n%s", ok, msg)
	}

	// 결말을 모르는 창구의 검토 대기, 병합, 닫힘만 있으면 소식이 없는 것이다.
	quiet := []projectDigest{{name: "app-c", settles: true}, {name: "app-d", digest: journal.Digest{Waiting: news.Waiting, Merged: news.Merged, Closed: news.Closed}}}
	if msg, ok := digestMessage(since, now, quiet); ok {
		t.Errorf("소식이 없는데 글을 만들었습니다:\n%s", msg)
	}
}

// seedProject는 dir/name에 프로젝트 설정을 두고 저널에 실행을 넣는다.
func seedProject(t *testing.T, dir, name, config string, fill func(j *journal.Journal)) {
	t.Helper()
	state := filepath.Join(dir, name, ".factory")
	if err := os.MkdirAll(state, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, name, "factory.yaml"), []byte(config), 0o644); err != nil {
		t.Fatal(err)
	}
	if fill == nil {
		return
	}
	j, err := journal.Open(filepath.Join(state, "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	fill(j)
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
}

// digest는 프로젝트들의 소식을 메시지 하나로 모아 -C 폴더의 digest.yaml에 적힌 곳으로 보낸다. 프로젝트의 notifier로는 보내지 않는다.
func TestDigest(t *testing.T) {
	t.Setenv(tokenEnv, "tok")
	local := "sandbox:\n  kind: host\n" + validRest
	github := strings.Replace(local, "publisher:\n  kind: local", "publisher:\n  kind: github\n  reviewers: [me]", 1)
	github = strings.Replace(github, "tracker:\n  kind: localmd", "tracker:\n  kind: localmd\n  owner: me\n  repo: app", 1)
	now := time.Date(2026, 12, 9, 9, 0, 0, 0, time.UTC)
	published := func(j *journal.Journal, task string, started time.Time) {
		t.Helper()
		run, err := j.Start(task, task+" 제목", false, started)
		if err != nil {
			t.Fatal(err)
		}
		if err := j.Finish(run, "published", 1, "cr://"+task, "", started.Add(time.Minute)); err != nil {
			t.Fatal(err)
		}
	}
	dir := t.TempDir()
	seedProject(t, dir, "app-a", github, func(j *journal.Journal) {
		published(j, "T-0", now.AddDate(0, 0, -15))
		published(j, "T-1", now.AddDate(0, 0, -20))
		published(j, "T-2", now.AddDate(0, 0, -1))
		if err := errors.Join(j.Settle("T-0", "closed", "", now.AddDate(0, 0, -1)), j.Settle("T-1", "merged", "", now.AddDate(0, 0, -2))); err != nil {
			t.Fatal(err)
		}
	})
	seedProject(t, dir, "app-b", local, nil)
	configs, err := filepath.Glob(filepath.Join(dir, "*", "factory.yaml"))
	if err != nil {
		t.Fatal(err)
	}
	args := []string{"-since", "7d"}
	logPath := filepath.Join(dir, "digest.log")
	sent := func() string {
		t.Helper()
		raw, err := os.ReadFile(logPath)
		if err != nil && !os.IsNotExist(err) {
			t.Fatal(err)
		}
		return string(raw)
	}

	var out strings.Builder
	if err := digest(t.Context(), dir, configs, args, &out, now); err == nil || !strings.Contains(err.Error(), "digest.yaml") {
		t.Fatalf("보낼 곳이 없는데 오류 = %v", err)
	}
	if err := os.WriteFile(filepath.Join(dir, "digest.yaml"), []byte("notifier: {kind: log}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := digest(t.Context(), dir, configs, nil, &out, now); err == nil || !strings.Contains(err.Error(), "-since") {
		t.Fatalf("-since가 없는데 오류 = %v", err)
	}
	if got := sent(); got != "" {
		t.Fatalf("거절한 호출이 알림을 보냈습니다:\n%s", got)
	}

	if err := digest(t.Context(), dir, configs, args, &out, now); err != nil {
		t.Fatal(err)
	}
	got := sent()
	for _, want := range []string{
		"app-a: 올라감 1, 사람에게 넘어감 0, 검토 대기 1, 병합 1, 닫힘 1",
		"올라감\n- T-2 T-2 제목 cr://T-2",
		"검토 대기\n- T-2 T-2 제목 0일째 cr://T-2",
		"병합\n- T-1 T-1 제목 cr://T-1",
		"닫힘\n- T-0 T-0 제목 cr://T-0",
	} {
		if !strings.Contains(got, want) {
			t.Errorf("보낸 글에 %q가 없습니다:\n%s", want, got)
		}
	}
	if strings.Contains(got, "app-b") {
		t.Errorf("소식이 없는 프로젝트가 글에 들어갔습니다:\n%s", got)
	}
	if !strings.Contains(out.String(), "app-a: 올라감 1") {
		t.Errorf("보낸 글을 출력하지 않았습니다:\n%s", out.String())
	}
	for _, name := range []string{"app-a", "app-b"} {
		if _, err := os.Stat(filepath.Join(dir, name, ".factory", "notify.log")); !os.IsNotExist(err) {
			t.Errorf("%s의 notifier로 보냈습니다: %v", name, err)
		}
	}

	// 소식이 없는 기간에는 보내지 않고 성공으로 끝난다.
	if err := os.Remove(logPath); err != nil {
		t.Fatal(err)
	}
	out.Reset()
	if err := digest(t.Context(), dir, configs[1:], args, &out, now); err != nil {
		t.Fatal(err)
	}
	if got := sent(); got != "" || !strings.Contains(out.String(), "보내지 않았습니다") {
		t.Errorf("소식이 없는데 보낸 글:\n%s\n출력:\n%s", got, out.String())
	}

	// 읽지 못한 프로젝트는 글에 적어 보내고 오류로 끝난다.
	seedProject(t, dir, "app-c", "no_such_field: 1\n", nil)
	configs = append(configs, filepath.Join(dir, "app-c", "factory.yaml"))
	err = digest(t.Context(), dir, configs, args, &out, now)
	if err == nil || !strings.Contains(err.Error(), "app-c") {
		t.Errorf("읽지 못한 프로젝트가 있는데 오류 = %v", err)
	}
	if got := sent(); !strings.Contains(got, "app-c: 읽지 못함") || !strings.Contains(got, "app-a: 올라감 1") {
		t.Errorf("보낸 글:\n%s", got)
	}
}

// host 방식 runner는 검증 단계에 GitHub 토큰을 넘기지 않고, 에이전트 단계에는 Claude 인증만 넘긴다.
func TestBuild_HostDropsSecrets(t *testing.T) {
	t.Setenv(tokenEnv, "dummy-token-1234")
	t.Setenv("GH_TOKEN", "dummy-token-5678")
	t.Setenv(oauthTokenEnv, "dummy-oauth-1234")
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	check := `test -z "$GITHUB_TOKEN" && test -z "$GH_TOKEN"`
	if out, exit, err := deps.Runner.Run(t.Context(), t.TempDir(), runner.PhaseVerify, []string{"sh", "-c", check}, ""); err != nil || exit != 0 {
		t.Errorf("검증 단계에 토큰이 넘어감: exit=%d err=%v out=%q", exit, err, out)
	}
	agentCheck := check + ` && test "$CLAUDE_CODE_OAUTH_TOKEN" = dummy-oauth-1234`
	if out, exit, err := deps.Runner.Run(t.Context(), t.TempDir(), runner.PhaseAgent, []string{"sh", "-c", agentCheck}, ""); err != nil || exit != 0 {
		t.Errorf("에이전트 단계 환경이 다름: exit=%d err=%v out=%q", exit, err, out)
	}
}

// gh CLI가 읽는 토큰 이름(GH_ENTERPRISE_TOKEN, GITHUB_ENTERPRISE_TOKEN 포함)도 비밀값이고 host 방식의 모든 단계에서 지운다.
func TestBuild_HostDropsGitHubCLITokens(t *testing.T) {
	names := []string{"GH_TOKEN", "GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"}
	for _, name := range names {
		t.Setenv(name, "dummy-"+strings.ToLower(name))
	}
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range names {
		if deps.Secrets[name] != "dummy-"+strings.ToLower(name) {
			t.Errorf("비밀값에 %s가 없습니다", name)
		}
		for _, phase := range []runner.Phase{runner.PhaseSetup, runner.PhaseAgent, runner.PhaseVerify} {
			if out, exit, err := deps.Runner.Run(t.Context(), t.TempDir(), phase, []string{"sh", "-c", `test -z "$` + name + `"`}, ""); err != nil || exit != 0 {
				t.Errorf("단계 %v에 %s가 넘어감: exit=%d err=%v out=%q", phase, name, exit, err, out)
			}
		}
	}
}

// host 방식이면 doctor가 같은 사용자의 토큰과 로그인 정보를 막지 못한다고 알린다. 실패로 세지 않는다.
func TestHostAccessNotice(t *testing.T) {
	var cfg config
	cfg.Sandbox.Kind = "host"
	if got := hostAccessNotice(cfg); !strings.HasPrefix(got, "알림\tsandbox.kind host\t") || !strings.Contains(got, "docker 방식") {
		t.Errorf("host 알림 = %q", got)
	}
	cfg.Sandbox.Kind = "docker"
	if got := hostAccessNotice(cfg); got != "" {
		t.Errorf("docker인데 알림 = %q", got)
	}
}

// min_free_mb가 바이트로 바꿀 때 넘치는 값이면 설정 오류다 (넘치면 하한이 0이나 작은 값이 되어 조용히 꺼진다).
func TestBuild_MinFreeMBOverflow(t *testing.T) {
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\nlimits: {min_free_mb: 17592186044416}\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "")
	if err == nil || !strings.Contains(err.Error(), "limits.min_free_mb") {
		t.Errorf("오류 = %v, MinFreeBytes = %d", err, deps.MinFreeBytes)
	}
}

// doctor 출력에 host 알림 줄이 붙는다.
func TestDoctor_HostAccessNotice(t *testing.T) {
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	d, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	_ = doctor(context.Background(), &out, cfg, d, t.TempDir())
	if !strings.Contains(out.String(), hostAccessNotice(cfg)+"\n") {
		t.Errorf("doctor 출력에 host 알림이 없음:\n%s", out.String())
	}
}

// host 방식에서 verify_offline을 켜지 않으면 알리고, 켜거나 docker면 알리지 않는다.
func TestHostOfflineNotice(t *testing.T) {
	var cfg config
	cfg.Sandbox.Kind = "host"
	if got := hostOfflineNotice(cfg); !strings.HasPrefix(got, "알림\tsandbox.verify_offline\t") {
		t.Errorf("꺼진 host 알림 = %q", got)
	}
	cfg.Sandbox.VerifyOffline = true
	if got := hostOfflineNotice(cfg); got != "" {
		t.Errorf("켠 host 알림 = %q", got)
	}
	cfg.Sandbox.Kind, cfg.Sandbox.VerifyOffline = "docker", false
	if got := hostOfflineNotice(cfg); got != "" {
		t.Errorf("docker 알림 = %q", got)
	}
	built, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n  verify_offline: true\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	d, err := build(built, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	if h, ok := d.Runner.(runner.Host); !ok || !h.Offline {
		t.Errorf("verify_offline이 host 러너에 들어가지 않음: %#v", d.Runner)
	}
}
