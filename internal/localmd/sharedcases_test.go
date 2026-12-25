package localmd

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"gopkg.in/yaml.v3"
)

// Rust crates/gocompat가 같은 파일을 읽어 Go와 같은 글을 내는지 본다(crates/gocompat/tests/shared.rs).
// 기대값은 UPDATE_FACTORY_CASES=1일 때 Go가 다시 쓴다. Rust로는 쓰지 않는다.
const sharedDir = "../../testdata/gocompat"

// sharedCases는 사례마다 want로 기대값을 구해 적힌 값과 견준다. want는 사례의 기대값 칸을 채운 사본을 돌려준다.
func sharedCases[C any](t *testing.T, name string, atLeast int, want func(t *testing.T, c C) C) {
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
		got[i] = want(t, c)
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

type frontmatterCase struct {
	Title     string   `json:"title"`
	Status    string   `json:"status"`
	Priority  string   `json:"priority,omitempty"`
	Milestone string   `json:"milestone,omitempty"`
	BlockedBy []string `json:"blocked_by,omitempty"`
	Kind      string   `json:"kind,omitempty"`
	YAML      string   `json:"yaml"`
}

func TestFrontmatter_SharedCases(t *testing.T) {
	sharedCases(t, "frontmatter.json", 40, func(t *testing.T, c frontmatterCase) frontmatterCase {
		fm := frontmatter{Title: c.Title, Status: c.Status, Priority: c.Priority,
			Milestone: c.Milestone, BlockedBy: c.BlockedBy, Kind: c.Kind}
		tr := Tracker{Dir: t.TempDir(), Now: fixedNow}
		if err := tr.write("T-1", fm, []byte("본문\n")); err != nil {
			t.Fatal(err)
		}
		raw, err := os.ReadFile(filepath.Join(tr.Dir, "T-1.md"))
		if err != nil {
			t.Fatal(err)
		}
		head, ok := strings.CutSuffix(strings.TrimPrefix(string(raw), fence), fence+"본문\n")
		if !ok {
			t.Fatalf("머리말을 떼지 못함: %q", raw)
		}
		c.YAML = head
		return c
	})
}

type valueCase struct {
	Name  string          `json:"name"`
	Value json.RawMessage `json:"value"`
	YAML  string          `json:"yaml"`
}

// goValue는 JSON 글을 yaml.v3가 factory.yaml을 풀 때와 같은 Go 값으로 바꾼다. 점이나 지수가 없는 수는 정수다.
func goValue(t *testing.T, raw json.RawMessage) any {
	t.Helper()
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.UseNumber()
	var v any
	if err := dec.Decode(&v); err != nil {
		t.Fatal(err)
	}
	var walk func(any) any
	walk = func(v any) any {
		switch v := v.(type) {
		case json.Number:
			if n, err := v.Int64(); err == nil {
				return n
			}
			f, err := v.Float64()
			if err != nil {
				t.Fatal(err)
			}
			return f
		case []any:
			for i := range v {
				v[i] = walk(v[i])
			}
		case map[string]any:
			for k := range v {
				v[k] = walk(v[k])
			}
		}
		return v
	}
	return walk(v)
}

func TestYAMLValues_SharedCases(t *testing.T) {
	sharedCases(t, "yaml.json", 20, func(t *testing.T, c valueCase) valueCase {
		out, err := yaml.Marshal(goValue(t, c.Value))
		if err != nil {
			t.Fatalf("%s: %v", c.Name, err)
		}
		c.YAML = string(out)
		return c
	})
}

type jsonCase struct {
	Name     string          `json:"name"`
	Value    json.RawMessage `json:"value"`
	Compact  string          `json:"compact"`  // Encoder, HTML 이스케이프 끔
	Marshal  string          `json:"marshal"`  // json.Marshal
	Indented string          `json:"indented"` // json.MarshalIndent
}

func TestJSON_SharedCases(t *testing.T) {
	sharedCases(t, "json.json", 5, func(t *testing.T, c jsonCase) jsonCase {
		v := goValue(t, c.Value)
		var line bytes.Buffer
		enc := json.NewEncoder(&line)
		enc.SetEscapeHTML(false)
		if err := enc.Encode(v); err != nil {
			t.Fatal(err)
		}
		short, err := json.Marshal(v)
		if err != nil {
			t.Fatal(err)
		}
		long, err := json.MarshalIndent(v, "", "  ")
		if err != nil {
			t.Fatal(err)
		}
		c.Compact, c.Marshal, c.Indented = line.String(), string(short), string(long)
		return c
	})
}

type durationCase struct {
	Nanos int64  `json:"nanos"`
	Text  string `json:"text"`
}

func TestDuration_SharedCases(t *testing.T) {
	sharedCases(t, "duration.json", 20, func(_ *testing.T, c durationCase) durationCase {
		c.Text = fmt.Sprint(time.Duration(c.Nanos))
		return c
	})
}

type lowerCase struct {
	Text  string `json:"text"`
	Lower string `json:"lower"`
}

func TestLower_SharedCases(t *testing.T) {
	sharedCases(t, "lower.json", 10, func(_ *testing.T, c lowerCase) lowerCase {
		c.Lower = strings.ToLower(c.Text)
		return c
	})
}
