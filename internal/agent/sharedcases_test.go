package agent

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"regexp"
	"testing"
)

// Rust crates/factory가 같은 파일을 읽어 Go와 같은 판정을 내는지 본다(crates/factory/tests/shared.rs).
// 기대값은 UPDATE_FACTORY_CASES=1일 때 Go가 다시 쓴다. Rust로는 쓰지 않는다.
const sharedDir = "../../testdata/factory/judge"

// sharedCases는 사례마다 want로 기대값을 구해 적힌 값과 견준다. want는 사례의 기대값 칸을 채운 사본을 돌려준다.
func sharedCases[C any](t *testing.T, name string, atLeast int, want func(c C) C) {
	t.Helper()
	path := filepath.Join(sharedDir, name)
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var cases []C
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&cases); err != nil {
		t.Fatalf("%s: %v", path, err)
	}
	if len(cases) < atLeast {
		t.Fatalf("%s: 사례가 %d개뿐임. %d개 이상이어야 함", path, len(cases), atLeast)
	}
	got := make([]C, len(cases))
	for i, c := range cases {
		got[i] = want(c)
	}
	if os.Getenv("UPDATE_FACTORY_CASES") == "1" {
		var out bytes.Buffer
		enc := json.NewEncoder(&out)
		enc.SetEscapeHTML(false)
		enc.SetIndent("", "  ")
		if err := enc.Encode(got); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, out.Bytes(), 0o644); err != nil {
			t.Fatal(err)
		}
		return
	}
	for i := range cases {
		if !reflect.DeepEqual(got[i], cases[i]) {
			t.Errorf("%s: %d번째 사례\n적힌 값 %+v\nGo 결과 %+v", name, i+1, cases[i], got[i])
		}
	}
}

type parseCase struct {
	Name          string `json:"name"`
	Output        string `json:"output"`
	EarlierCost   int64  `json:"earlier_cost,omitempty"`
	EarlierTurns  int    `json:"earlier_turns,omitempty"`
	Text          string `json:"text"`
	CostMicros    int64  `json:"cost_micros"`
	Turns         int    `json:"turns"`
	Subtype       string `json:"subtype"`
	Model         string `json:"model"`
	TransientLine string `json:"transient_line"`
	LimitLine     string `json:"limit_line"`
	WithEarlier   string `json:"with_earlier"`
}

type patternCase struct {
	Kind  string   `json:"kind"`
	Words []string `json:"words"`
}

func compiled(sources []string) []*regexp.Regexp {
	var out []*regexp.Regexp
	for _, s := range sources {
		out = append(out, regexp.MustCompile(s))
	}
	return out
}

func TestParse_SharedCases(t *testing.T) {
	t.Run("agent", func(t *testing.T) {
		transient, limits := compiled(DefaultTransientPatterns), compiled(DefaultLimitPatterns)
		sharedCases(t, "agent.json", 40, func(c parseCase) parseCase {
			r := Parse(c.Output)
			c.Text, c.CostMicros, c.Turns, c.Subtype, c.Model = r.Text, r.CostMicros, r.Turns, r.Subtype, r.Model
			c.TransientLine, c.LimitLine = transientLine(c.Output, transient), limitLine(c.Output, limits)
			c.WithEarlier = withEarlier(c.Output, Result{CostMicros: c.EarlierCost, Turns: c.EarlierTurns})
			return c
		})
	})
	t.Run("words", func(t *testing.T) {
		sharedCases(t, "agent-words.json", 3, func(c patternCase) patternCase {
			switch c.Kind {
			case "transient":
				c.Words = DefaultTransientPatterns
			case "limit":
				c.Words = DefaultLimitPatterns
			case "subtype":
				c.Words = []string{SubtypeMaxBudget, SubtypeMaxTurns}
			default:
				t.Fatalf("모르는 종류 %q", c.Kind)
			}
			return c
		})
	})
}
