package workspace

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"os"
	"reflect"
	"testing"
)

// Rust crates/factory의 judge::paths가 같은 파일을 읽어 Go와 같은 판정을 내는지 본다(crates/factory/tests/shared.rs).
// 기대값은 UPDATE_FACTORY_CASES=1일 때 Go가 다시 쓴다. Rust로는 쓰지 않는다.
const pathsFile = "../../testdata/factory/judge/paths.json"

type pathCase struct {
	Name    string   `json:"name"`
	Default bool     `json:"default,omitempty"` // 규칙이 DefaultProtected임. rules를 Go가 채운다
	Rules   []string `json:"rules"`
	Files   []string `json:"files"`
	Errors  []string `json:"errors"`  // 규칙마다 CheckPathRule의 오류. 없으면 빈 값
	Inside  []string `json:"inside"`  // ProtectedChanges와 InsidePaths
	Outside []string `json:"outside"` // OutsidePaths
}

func (c pathCase) judge(t *testing.T) pathCase {
	t.Helper()
	if c.Default {
		c.Rules = DefaultProtected
	}
	c.Errors = []string{}
	for _, rule := range c.Rules {
		text := ""
		if err := CheckPathRule(rule); err != nil {
			text = err.Error()
		}
		c.Errors = append(c.Errors, text)
	}
	c.Inside = append([]string{}, InsidePaths(c.Rules, c.Files)...)
	c.Outside = append([]string{}, OutsidePaths(c.Rules, c.Files)...)
	protected := append([]string{}, (&Workspace{Protected: c.Rules}).ProtectedChanges(c.Files)...)
	if !reflect.DeepEqual(protected, c.Inside) {
		t.Errorf("%s: 보호 경로 = %q, InsidePaths = %q", c.Name, protected, c.Inside)
	}
	return c
}

func TestPathRules_SharedCases(t *testing.T) {
	sharedCases(t, pathsFile, 30, pathCase.judge)
}

// sharedCases는 사례마다 Go의 결과를 적힌 것과 견준다. UPDATE_FACTORY_CASES=1이면 견주지 않고 다시 쓴다.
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
	got := make([]T, len(cases))
	for i, c := range cases {
		got[i] = judge(c, t)
	}
	if os.Getenv("UPDATE_FACTORY_CASES") == "1" {
		var out bytes.Buffer
		enc := json.NewEncoder(&out)
		enc.SetEscapeHTML(false)
		enc.SetIndent("", "  ")
		if err := enc.Encode(got); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(file, out.Bytes(), 0o644); err != nil {
			t.Fatal(err)
		}
		return
	}
	for i := range cases {
		if !reflect.DeepEqual(got[i], cases[i]) {
			t.Errorf("%d번째 사례\n적힌 값 %+v\nGo 결과 %+v", i+1, cases[i], got[i])
		}
	}
}

// Rust crates/factory의 config가 같은 파일을 읽는다(crates/factory/tests/workspace.rs).
const repoConfigFile = "../../testdata/factory/judge/repo-config.json"

type repoConfigCase struct {
	Name   string            `json:"name"`
	Text   string            `json:"text"`
	Syntax bool              `json:"syntax,omitempty"` // YAML 문법 오류. 문구는 해석기마다 달라 앞부분만 견준다
	Error  string            `json:"error"`
	Config *sharedRepoConfig `json:"config,omitempty"` // 오류가 없을 때 읽은 값
}

type sharedRepoConfig struct {
	Setup            []string      `json:"setup"`
	Verify           []string      `json:"verify"`
	ProtectedPaths   []string      `json:"protected_paths"`
	RefreshSetupOn   []string      `json:"refresh_setup_on"`
	Checks           []sharedCheck `json:"checks"`
	ChecksFullEvery  int           `json:"checks_full_every"`
	RequiredSections []string      `json:"required_sections"`
	VerifyBaseline   bool          `json:"verify_baseline"`
	VerifyRerun      bool          `json:"verify_rerun"`
	MaxChangedFiles  int           `json:"max_changed_files"`
	RequireTestsFor  []string      `json:"require_tests_for"`
	ThreatModel      string        `json:"threat_model"`
}

type sharedCheck struct {
	Name    string   `json:"name"`
	Run     string   `json:"run"`
	Network bool     `json:"network"`
	Done    []string `json:"done"`
	Scope   []string `json:"scope"`
	Every   int      `json:"every"`
	Paths   []string `json:"paths"` // 적지 않은 것(null)과 빈 목록을 가른다
}

func (c repoConfigCase) judge(t *testing.T) repoConfigCase {
	t.Helper()
	cfg, err := readConfig(context.Background(), configRepo(t, map[string]string{ConfigPath: c.Text}), "HEAD")
	c.Error, c.Config = "", nil
	if err != nil {
		if !errors.Is(err, ErrConfig) {
			t.Errorf("%s: 설정 오류가 아님: %v", c.Name, err)
		}
		c.Error = err.Error()
		return c
	}
	list := func(l []string) []string { return append([]string{}, l...) }
	c.Config = &sharedRepoConfig{
		Setup: list(cfg.Setup), Verify: list(cfg.Verify), ProtectedPaths: list(cfg.ProtectedPaths), RefreshSetupOn: list(cfg.RefreshSetupOn),
		Checks: []sharedCheck{}, ChecksFullEvery: cfg.ChecksFullEvery, RequiredSections: list(cfg.RequiredSections),
		VerifyBaseline: cfg.VerifyBaseline, VerifyRerun: cfg.VerifyRerun, MaxChangedFiles: cfg.MaxChangedFiles,
		RequireTestsFor: list(cfg.RequireTestsFor), ThreatModel: cfg.ThreatModel,
	}
	for _, k := range cfg.Checks {
		c.Config.Checks = append(c.Config.Checks, sharedCheck{k.Name, k.Run, k.Network, list(k.Done), list(k.Scope), k.Every, k.Paths})
	}
	return c
}

func TestRepoConfig_SharedCases(t *testing.T) {
	sharedCases(t, repoConfigFile, 60, repoConfigCase.judge)
}
