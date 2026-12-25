package localmd

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"gopkg.in/yaml.v3"

	"software-factory/internal/core"
	"software-factory/internal/state"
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

// 아래 사례는 Rust crates/factory가 읽는다(crates/factory/tests/shared.rs).

// tempMark는 결과 글에 든 임시 폴더의 자리다. 폴더 이름은 돌릴 때마다 다르다.
const tempMark = "<폴더>"

// localCall은 로컬 창구를 한 번 부르는 것과 그 결과다. Do가 무엇을 부를지 정하고 나머지 칸은 그 인자다.
type localCall struct {
	Do        string   `json:"do"`
	ID        string   `json:"id,omitempty"`
	Title     string   `json:"title,omitempty"`
	Text      string   `json:"text,omitempty"`
	Status    string   `json:"status,omitempty"`
	Branch    string   `json:"branch,omitempty"`
	Base      string   `json:"base,omitempty"`
	Milestone string   `json:"milestone,omitempty"`
	Outcome   string   `json:"outcome,omitempty"`
	Attempts  int      `json:"attempts,omitempty"`
	Notes     []string `json:"notes,omitempty"`
	URL       string   `json:"url,omitempty"`
	Got       any      `json:"got,omitempty"`
	Error     string   `json:"error,omitempty"`
}

type localCase struct {
	Name     string            `json:"name"`
	Project  string            `json:"project,omitempty"`
	MaxBytes int               `json:"max_bytes,omitempty"`
	Files    map[string]string `json:"files"`
	Calls    []localCall       `json:"calls"`
	After    map[string]string `json:"after"` // 부른 뒤의 파일 전부
}

type sharedTask struct {
	ID        string   `json:"id"`
	Title     string   `json:"title"`
	Body      string   `json:"body"`
	Status    string   `json:"status"`
	Priority  int      `json:"priority"`
	Milestone string   `json:"milestone"`
	BlockedBy []string `json:"blocked_by"`
	URL       string   `json:"url"`
	Bug       bool     `json:"bug"`
}

type sharedCreated struct {
	ID      string `json:"id"`
	Created bool   `json:"created"`
}

type sharedContext struct {
	Memo    string   `json:"memo"`
	Used    []string `json:"used"`
	Dropped []string `json:"dropped"`
}

func sharedTasks(tasks ...core.Task) []sharedTask {
	out := []sharedTask{}
	for _, t := range tasks {
		out = append(out, sharedTask{ID: t.ID, Title: t.Title, Body: t.Body, Status: string(t.Status), Priority: t.Priority,
			Milestone: t.Milestone, BlockedBy: append([]string{}, t.BlockedBy...), URL: t.URL, Bug: t.Bug})
	}
	return out
}

// localResult는 부르기 하나의 결과다. 임시 폴더 dir 아래에서 부른다.
func localResult(t *testing.T, c localCase, call localCall, dir string) (any, error) {
	t.Helper()
	ctx := t.Context()
	tr := Tracker{Dir: dir, Now: fixedNow}
	pub := Publisher{Dir: filepath.Join(dir, "changes")}
	mem := Memory{Dir: dir, MaxBytes: c.MaxBytes, Project: c.Project}
	switch call.Do {
	case "list_ready":
		tasks, err := tr.ListReady(ctx)
		return sharedTasks(tasks...), err
	case "list_review":
		tasks, err := tr.ListReview(ctx)
		return sharedTasks(tasks...), err
	case "get":
		task, err := tr.Get(ctx, call.ID)
		return sharedTasks(task), err
	case "create":
		id, created, err := tr.Create(ctx, call.Title, call.Text)
		return sharedCreated{id, created}, err
	case "set_status":
		return nil, tr.SetStatus(ctx, call.ID, core.Status(call.Status))
	case "comment":
		return nil, tr.Comment(ctx, call.ID, call.Text)
	case "open":
		return pub.Open(ctx, core.ChangeRequest{TaskID: call.ID, Branch: call.Branch, Base: call.Base, Title: call.Title, Body: call.Text, Milestone: call.Milestone})
	case "context":
		memo, used, dropped, err := mem.Context(ctx, core.Task{ID: call.ID, Title: call.Title, Body: call.Text})
		return sharedContext{memo, append([]string{}, used...), append([]string{}, dropped...)}, err
	case "record":
		return nil, mem.Record(ctx, core.RunRecord{TaskID: call.ID, Title: call.Title, Outcome: call.Outcome, Attempts: call.Attempts, Notes: call.Notes, URL: call.URL, At: fixedNow()})
	}
	t.Fatalf("%s: 모르는 부르기 %q", c.Name, call.Do)
	return nil, nil
}

func filesUnder(t *testing.T, dir string) map[string]string {
	t.Helper()
	out := map[string]string{}
	err := filepath.WalkDir(dir, func(path string, d fs.DirEntry, err error) error {
		if err != nil || d.IsDir() {
			return err
		}
		raw, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(dir, path)
		out[filepath.ToSlash(rel)] = string(raw)
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	return out
}

// 일감 읽기와 고치기, 검토 요청 기록, 문맥 고르기, 실행 기록이 쓴 파일과 돌려준 값이다.
func TestLocal_SharedCases(t *testing.T) {
	sharedCases(t, "localmd.json", 40, func(t *testing.T, c localCase) localCase {
		dir := t.TempDir()
		for name, text := range c.Files {
			writeFile(t, filepath.Join(dir, name), text)
		}
		calls := make([]localCall, len(c.Calls))
		for i, call := range c.Calls {
			got, err := localResult(t, c, call, dir)
			call.Got, call.Error = nil, ""
			if err != nil {
				call.Error = strings.ReplaceAll(err.Error(), dir, tempMark)
			} else if got != nil {
				raw, err := json.Marshal(got)
				if err != nil {
					t.Fatal(err)
				}
				// 적힌 값은 JSON으로 읽은 것이라 같은 꼴로 바꿔 견준다
				if err := json.Unmarshal(bytes.ReplaceAll(raw, []byte(dir), []byte(tempMark)), &call.Got); err != nil {
					t.Fatal(err)
				}
			}
			calls[i] = call
		}
		c.Calls, c.After = calls, filesUnder(t, dir)
		return c
	})
}

type stateCase struct {
	Name   string `json:"name"`
	Before string `json:"before,omitempty"` // 비면 파일이 없다
	Task   string `json:"task"`
	Reason string `json:"reason"`
	First  bool   `json:"first"`
	After  string `json:"after"`
}

// state.json은 두 구현이 번갈아 쓸 수 있어 글자 하나까지 같아야 한다.
func TestState_SharedCases(t *testing.T) {
	sharedCases(t, "state.json", 8, func(t *testing.T, c stateCase) stateCase {
		f := state.File{Path: filepath.Join(t.TempDir(), "sub", "state.json")}
		if c.Before != "" {
			writeFile(t, f.Path, c.Before)
		}
		first, err := f.FirstTime(c.Task, c.Reason)
		if err != nil {
			t.Fatalf("%s: %v", c.Name, err)
		}
		raw, err := os.ReadFile(f.Path)
		if err != nil {
			t.Fatal(err)
		}
		c.First, c.After = first, string(raw)
		return c
	})
}
