package workspace

import (
	"bytes"
	"encoding/json"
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
	raw, err := os.ReadFile(pathsFile)
	if err != nil {
		t.Fatal(err)
	}
	var cases []pathCase
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&cases); err != nil {
		t.Fatalf("%s: %v", pathsFile, err)
	}
	if len(cases) < 30 {
		t.Fatalf("%s: 사례가 %d개뿐임", pathsFile, len(cases))
	}
	got := make([]pathCase, len(cases))
	for i, c := range cases {
		got[i] = c.judge(t)
	}
	if os.Getenv("UPDATE_FACTORY_CASES") == "1" {
		var out bytes.Buffer
		enc := json.NewEncoder(&out)
		enc.SetEscapeHTML(false)
		enc.SetIndent("", "  ")
		if err := enc.Encode(got); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(pathsFile, out.Bytes(), 0o644); err != nil {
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
