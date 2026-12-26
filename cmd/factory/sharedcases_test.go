package main

import (
	"bytes"
	"context"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"maps"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/agent"
	"software-factory/internal/core"
	"software-factory/internal/github"
	"software-factory/internal/gitx"
	"software-factory/internal/journal"
	"software-factory/internal/runner"
)

// Rust crates/factory의 config가 같은 파일을 읽어 Go와 같은 오류와 값을 내는지 본다(crates/factory/tests/pipeline.rs).
// 기대값은 UPDATE_FACTORY_CASES=1일 때 Go가 다시 쓴다. Rust로는 쓰지 않는다.
const projectConfigFile = "../../testdata/factory/judge/project-config.json"

type projectConfigCase struct {
	Name string            `json:"name"`
	Text string            `json:"text"`
	Env  map[string]string `json:"env,omitempty"`
	// SameUntil이 있으면 오류 글을 여기까지만 견준다. 그 뒤는 YAML 해석기나 정규식의 문구라 구현마다 다르다
	SameUntil string               `json:"same_until,omitempty"`
	Error     string               `json:"error"`
	Built     *sharedProjectConfig `json:"built,omitempty"` // 오류가 없을 때 설정에서 나온 값
}

type sharedProjectConfig struct {
	StateDir          string   `json:"state_dir"`
	Secrets           []string `json:"secrets"` // 비밀값의 이름
	MaxAttempts       int      `json:"max_attempts"`
	MaxDuration       string   `json:"max_duration"`
	MaxCostMicros     int64    `json:"max_cost_micros"`
	LimitPatterns     []string `json:"limit_patterns"` // 적지 않은 기본값은 빈 목록
	TransientPatterns []string `json:"transient_patterns"`
	Retries           int      `json:"retries"`
	RetryDelay        string   `json:"retry_delay"`
	Reviewers         []string `json:"reviewers"`
	ObserveUntil      string   `json:"observe_until"`
	Memory            string   `json:"memory"` // Docker가 아니면 빈 값
	CPUs              string   `json:"cpus"`
	Claude            []string `json:"claude"`
	Codex             []string `json:"codex"`
}

func (c projectConfigCase) judge(t *testing.T) projectConfigCase {
	t.Helper()
	clearSecretEnv(t)
	t.Setenv(jiraEmailEnv, "")
	for name, value := range c.Env {
		t.Setenv(name, value)
	}
	path := writeConfig(t, c.Text)
	c.Error, c.Built = "", nil
	fail := func(err error) projectConfigCase {
		c.Error = strings.ReplaceAll(err.Error(), path, "factory.yaml")
		if head, _, cut := strings.Cut(c.Error, c.SameUntil); c.SameUntil != "" && cut {
			c.Error = head + c.SameUntil
		}
		return c
	}
	cfg, root, err := loadConfig(path)
	if err != nil {
		return fail(err)
	}
	d, err := build(cfg, root, nil, "")
	if err != nil {
		return fail(err)
	}
	list := func(l []string) []string { return append([]string{}, l...) }
	command := d.Agent.(agent.Command)
	built := sharedProjectConfig{
		StateDir: strings.ReplaceAll(stateDir(cfg, root), root, "<폴더>"), Secrets: slices.Sorted(maps.Keys(d.Secrets)),
		MaxAttempts: d.MaxAttempts, MaxDuration: d.MaxDuration.String(), MaxCostMicros: d.MaxCostMicros,
		LimitPatterns: list(cfg.Agent.LimitPatterns), TransientPatterns: list(cfg.Agent.TransientPatterns),
		Retries: command.Retries, RetryDelay: command.RetryDelay.String(),
		Reviewers: []string{}, Claude: list(claudeCommands(cfg)), Codex: list(codexCommands(cfg)),
	}
	if built.Secrets == nil {
		built.Secrets = []string{}
	}
	if gh, ok := d.Publisher.(github.Publisher); ok {
		built.Reviewers = list(gh.Reviewers)
	}
	if box, ok := d.Runner.(runner.Docker); ok {
		built.Memory, built.CPUs = box.Memory, box.CPUs
	}
	if !d.SecondObserveUntil.IsZero() {
		built.ObserveUntil = d.SecondObserveUntil.Format("2006-01-02")
	}
	c.Built = &built
	return c
}

func TestProjectConfig_SharedCases(t *testing.T) {
	sharedCases(t, projectConfigFile, 60, projectConfigCase.judge)
}

// replayCaseCase는 사례 폴더 하나다. 폴더 이름은 「사례」다.
type replayCaseCase struct {
	Name    string            `json:"name"`
	YAML    string            `json:"yaml"`
	Task    string            `json:"task,omitempty"`
	TaskHex string            `json:"task_hex,omitempty"` // UTF-8이 아닌 task.md
	Files   map[string]string `json:"files,omitempty"`    // holdout/ 아래의 파일
	Notice  string            `json:"notice"`             // 모르는 키의 알림
	Error   string            `json:"error"`
	Case    *sharedReplayCase `json:"case,omitempty"`
	SHA     string            `json:"sha,omitempty"` // task.md까지 읽은 사례 해시
	Ready   string            `json:"ready,omitempty"`
	OpenErr string            `json:"open_error,omitempty"`
}

type sharedReplayCase struct {
	Repo    string   `json:"repo"`
	BaseSHA string   `json:"base_sha"`
	Expect  string   `json:"expect"`
	Split   string   `json:"split"`
	Holdout []string `json:"holdout"`
	Draft   bool     `json:"draft"`
	Source  string   `json:"source"`
}

func (c replayCaseCase) judge(t *testing.T) replayCaseCase {
	t.Helper()
	cases := t.TempDir()
	dir := filepath.Join(cases, "사례")
	writeFile(t, filepath.Join(dir, "case.yaml"), c.YAML)
	task := c.Task
	if c.TaskHex != "" {
		raw, err := hex.DecodeString(c.TaskHex)
		if err != nil {
			t.Fatal(err)
		}
		task = string(raw)
	}
	if task != "" {
		writeFile(t, filepath.Join(dir, "task.md"), task)
	}
	for name, body := range c.Files {
		writeFile(t, filepath.Join(dir, "holdout", filepath.FromSlash(name)), body)
	}
	c.Notice, c.Error, c.Case, c.SHA, c.Ready, c.OpenErr = "", "", nil, "", "", ""
	var out bytes.Buffer
	read, err := replayLoadCases(cases, &out)
	c.Notice = out.String()
	if err != nil {
		c.Error = err.Error()
		return c
	}
	r := read[0]
	c.Case = &sharedReplayCase{r.Repo, r.BaseSHA, r.Expect, r.Split, append([]string{}, r.Holdout...), r.Draft, r.Source}
	if task == "" {
		return c
	}
	ready, sha, err := r.open()
	if err != nil {
		c.OpenErr = err.Error()
		return c
	}
	c.SHA, c.Ready = sha, hex.EncodeToString(ready)
	return c
}

func TestReplayCase_SharedCases(t *testing.T) {
	sharedCases(t, "../../testdata/factory/judge/replay-case.json", 40, replayCaseCase.judge)
}

// replayIdentityCase는 설정과 문맥 페이지로 센 재생의 정체다.
type replayIdentityCase struct {
	Name    string            `json:"name"`
	Config  string            `json:"config"`
	Memory  map[string]string `json:"memory,omitempty"` // 설정 파일 옆 mem/ 아래의 파일
	Control bool              `json:"control,omitempty"`
	// SameUntil이 있으면 오류 글을 여기까지만 견준다. 그 뒤는 YAML 해석기의 문구다
	SameUntil string `json:"same_until,omitempty"`
	SHA       string `json:"sha"`
	Error     string `json:"error"`
}

func (c replayIdentityCase) judge(t *testing.T) replayIdentityCase {
	t.Helper()
	path := writeFile(t, filepath.Join(t.TempDir(), "factory.yaml"), c.Config)
	for name, body := range c.Memory {
		writeFile(t, filepath.Join(filepath.Dir(path), "mem", filepath.FromSlash(name)), body)
	}
	sha, err := replayIdentityOf(path, c.Control)
	c.SHA, c.Error = sha, ""
	if err != nil {
		c.Error = strings.ReplaceAll(err.Error(), path, "factory.yaml")
		if head, _, cut := strings.Cut(c.Error, c.SameUntil); c.SameUntil != "" && cut {
			c.Error = head + c.SameUntil
		}
	}
	return c
}

func TestReplayIdentity_SharedCases(t *testing.T) {
	sharedCases(t, "../../testdata/factory/judge/replay-identity.json", 25, replayIdentityCase.judge)
}

// replayCompareCase는 `factory replay compare` 한 번이다. Args의 {csv}는 결과 파일의 경로다.
type replayCompareCase struct {
	Name   string   `json:"name"`
	CSV    string   `json:"csv"`
	Args   []string `json:"args"`
	Stdout string   `json:"stdout"`
	Stderr string   `json:"stderr"`
	Code   int      `json:"code"`
}

func (c replayCompareCase) judge(t *testing.T) replayCompareCase {
	t.Helper()
	path := writeFile(t, filepath.Join(t.TempDir(), "r.csv"), c.CSV)
	args := []string{"compare"}
	for _, a := range c.Args {
		args = append(args, strings.ReplaceAll(a, "{csv}", path))
	}
	var out, said bytes.Buffer
	err := replayCmd(context.Background(), "", args, &out)
	c.Code = 0
	if err != nil {
		c.Code = exitFor(err, &said)
	}
	c.Stdout = out.String()
	c.Stderr = strings.ReplaceAll(said.String(), path, "{csv}")
	return c
}

func TestReplayCompare_SharedCases(t *testing.T) {
	sharedCases(t, "../../testdata/factory/judge/replay-compare.json", 34, replayCompareCase.judge)
}

// replayDraftCase는 반려된 PR 하나에서 만든 초안 파일의 글이다.
type replayDraftCase struct {
	Name     string            `json:"name"`
	Secrets  map[string]string `json:"secrets,omitempty"`
	Source   string            `json:"source"`
	Repo     string            `json:"repo"`
	BaseSHA  string            `json:"base_sha"`
	Title    string            `json:"title"`
	Body     string            `json:"body"`
	Bug      bool              `json:"bug,omitempty"`
	Feedback []draftFeedback   `json:"feedback,omitempty"`
	CaseYAML string            `json:"case_yaml"`
	TaskMD   string            `json:"task_md"`
	ReviewMD string            `json:"review_md"`
}

type draftFeedback struct {
	Path string `json:"path,omitempty"`
	Line int    `json:"line,omitempty"`
	Body string `json:"body"`
	// Repeat이 있으면 Body를 그만큼 되풀이한다. 상한을 넘는 글을 사례 파일에 통째로 적지 않는다
	Repeat int `json:"repeat,omitempty"`
}

func (c replayDraftCase) judge(t *testing.T) replayDraftCase {
	t.Helper()
	change := core.ReviewedChange{URL: c.Source}
	for _, f := range c.Feedback {
		change.Feedback = append(change.Feedback, core.Feedback{Path: f.Path, Line: f.Line, Body: strings.Repeat(f.Body, max(f.Repeat, 1))})
	}
	x := extractor{secrets: c.Secrets, repo: c.Repo}
	files, err := x.files(journal.ExtractRow{BaseSHA: c.BaseSHA}, change, core.Task{Title: c.Title, Body: c.Body, Bug: c.Bug})
	if err != nil {
		t.Fatal(err)
	}
	c.CaseYAML, c.TaskMD, c.ReviewMD = string(files["case.yaml"]), string(files["task.md"]), string(files["review.md"])
	if len(files["review.md"]) > 1<<10 {
		// 긴 글은 길이와 끝으로 견준다
		c.ReviewMD = fmt.Sprintf("%d바이트 …%s", len(c.ReviewMD), c.ReviewMD[len(c.ReviewMD)-len("가가")-len(reviewCut):])
	}
	return c
}

func TestReplayDraft_SharedCases(t *testing.T) {
	sharedCases(t, "../../testdata/factory/judge/replay-draft.json", 10, replayDraftCase.judge)
}

// repoURLCase는 repo.url에서 비밀번호를 지운 주소다.
type repoURLCase struct {
	Name  string `json:"name"`
	URL   string `json:"url"`
	Clean string `json:"clean"`
	Error string `json:"error"`
}

func (c repoURLCase) judge(*testing.T) repoURLCase {
	clean, err := stripCredentials(c.URL)
	c.Clean, c.Error = clean, ""
	if err != nil {
		c.Error = err.Error()
	}
	return c
}

func TestRepoURL_SharedCases(t *testing.T) {
	sharedCases(t, "../../testdata/factory/judge/repo-url.json", 20, repoURLCase.judge)
}

// addressCase는 글 속 주소의 사용자 정보를 지운 글과, 글을 주소로 읽었을 때의 비밀번호다.
type addressCase struct {
	Name        string   `json:"name"`
	Text        string   `json:"text"`
	Clean       string   `json:"clean"`
	Credentials []string `json:"credentials"`
}

func (c addressCase) judge(*testing.T) addressCase {
	c.Clean, c.Credentials = gitx.StripUserinfo(c.Text), append([]string{}, gitx.Credentials(c.Text)...)
	return c
}

func TestAddress_SharedCases(t *testing.T) {
	sharedCases(t, "../../testdata/factory/judge/address.json", 25, addressCase.judge)
}

// sharedCases는 사례마다 Go의 결과를 적힌 것과 견준다. UPDATE_FACTORY_CASES=1이면 견주지 않고 다시 쓴다.
// internal/workspace의 것과 같고, 사례가 환경변수를 바꾸므로 하위 테스트로 돌린다.
func sharedCases[T any](t *testing.T, file string, atLeast int, judge func(T, *testing.T) T) {
	t.Helper()
	raw, err := os.ReadFile(file)
	if err != nil {
		t.Fatal(err)
	}
	var cases []T
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&cases); err != nil {
		t.Fatalf("%s: %v", file, err)
	}
	if len(cases) < atLeast {
		t.Fatalf("%s: 사례가 %d개뿐임", file, len(cases))
	}
	update := os.Getenv("UPDATE_FACTORY_CASES") == "1"
	got := make([]T, len(cases))
	for i, c := range cases {
		t.Run("", func(t *testing.T) {
			got[i] = judge(c, t)
			if !update && !reflect.DeepEqual(got[i], c) {
				t.Errorf("%d번째 사례\n적힌 값 %+v\nGo 결과 %+v", i+1, c, got[i])
			}
		})
	}
	if !update {
		return
	}
	var out bytes.Buffer
	enc := json.NewEncoder(&out)
	enc.SetEscapeHTML(false)
	enc.SetIndent("", "  ")
	if err := enc.Encode(got); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Clean(file), out.Bytes(), 0o644); err != nil {
		t.Fatal(err)
	}
}
