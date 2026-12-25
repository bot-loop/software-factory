package pipeline

import (
	"bytes"
	"encoding/json"
	"go/ast"
	"go/parser"
	"go/token"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"testing"
	"unicode/utf8"

	"software-factory/internal/core"
	"software-factory/internal/workspace"
)

// Rust crates/factory가 같은 파일을 읽어 Go와 같은 판정을 내는지 본다(crates/factory/tests/shared.rs).
// 기대값은 UPDATE_FACTORY_CASES=1일 때 Go가 다시 쓴다. Rust로는 쓰지 않는다.
const sharedDir = "../../testdata/factory/judge"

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

// specCase의 want 칸은 omitempty가 없어 빈 목록과 없음이 같은 []로 적힌다(list).
type specCase struct {
	Name      string   `json:"name"`
	Body      string   `json:"body"`
	Required  []string `json:"required,omitempty"`
	Problem   string   `json:"problem"`
	Criteria  []string `json:"criteria"`
	Allowed   []string `json:"allowed_paths"`
	MayDelete bool     `json:"allows_test_deletion"`
	Sanitized string   `json:"sanitized"`
}

func list(s []string) []string { return append([]string{}, s...) }

type hiddenRange struct {
	First rune `json:"first"`
	Last  rune `json:"last"`
}

type wordCase struct {
	Kind  string   `json:"kind"`
	Words []string `json:"words"`
}

type rankCase struct {
	Name string `json:"name"`
	Rank int    `json:"rank"`
}

type feedbackItem struct {
	Author string `json:"author"`
	Body   string `json:"body"`
	Path   string `json:"path,omitempty"`
	Line   int    `json:"line,omitempty"`
}

type refusal struct {
	Path   string `json:"path"`
	Reason string `json:"reason"`
}

type promptCase struct {
	Name         string              `json:"name"`
	Kind         string              `json:"kind"`
	ID           string              `json:"id,omitempty"`
	Title        string              `json:"title,omitempty"`
	Body         string              `json:"body,omitempty"`
	Memo         string              `json:"memo,omitempty"`
	Human        string              `json:"human,omitempty"`
	Feedback     string              `json:"feedback,omitempty"`
	Protected    []string            `json:"protected,omitempty"`
	Ask          bool                `json:"ask,omitempty"`
	Diff         string              `json:"diff,omitempty"`
	Verify       string              `json:"verify,omitempty"`
	TestChanges  string              `json:"test_changes,omitempty"`
	Criteria     []string            `json:"criteria,omitempty"`
	ThreatModel  string              `json:"threat_model,omitempty"`
	MarkSecurity bool                `json:"mark_security,omitempty"`
	Issues       []string            `json:"issues,omitempty"`
	Known        []string            `json:"known,omitempty"`
	Command      string              `json:"command,omitempty"`
	Output       string              `json:"output,omitempty"`
	Files        []string            `json:"files,omitempty"`
	Skipped      []string            `json:"skipped,omitempty"`
	Answer       string              `json:"answer,omitempty"`
	Refused      []refusal           `json:"refused,omitempty"` // answer의 삭제 표시를 Go가 거절한 사유. Rust의 입력이다
	Items        []feedbackItem      `json:"items,omitempty"`
	Options      *InstructionOptions `json:"options,omitempty"`
	Instructions []Instruction       `json:"instructions,omitempty"`
	Text         string              `json:"text"`
}

// prompt는 사례의 지시 글을 Go로 짓는다.
func (c promptCase) prompt(t *testing.T) promptCase {
	t.Helper()
	task := core.Task{ID: c.ID, Title: c.Title, Body: c.Body}
	switch c.Kind {
	case "implement":
		c.Text = ImplementPrompt(task, c.Memo, c.Human, c.Feedback, c.Protected, c.Ask)
	case "control":
		c.Text = ControlPrompt(task, c.Feedback)
	case "review":
		c.Text = ReviewPrompt(task, c.Diff, c.Verify, c.TestChanges, c.Criteria)
	case "second_review":
		c.Text = SecondReviewPrompt(task, c.Diff, c.Verify, c.TestChanges, c.ThreatModel, c.MarkSecurity)
	case "spec_check":
		c.Text = SpecCheckPrompt(task)
	case "keys":
		c.Text = KeysPrompt(c.Issues, c.Known)
	case "feedback_setup":
		c.Text = feedbackSetup(c.Command, c.Output)
	case "feedback_verify":
		c.Text = feedbackVerify(c.Command, c.Output)
	case "feedback_tests_missing":
		c.Text = feedbackTestsMissing(c.Files)
	case "feedback_tests_weakened":
		_, c.Text, _ = TestChange{Deleted: len(c.Files), DeletedPaths: c.Files,
			SkipsAdded: len(c.Skipped), SkipPaths: c.Skipped}.Removed()
	case "feedback_repro":
		c.Text = feedbackRepro()
	case "feedback_review":
		c.Text = feedbackReview(strings.Join(c.Issues, "\n- "))
	case "feedback_undeleted":
		ws := &workspace.Workspace{Tree: t.TempDir()}
		c.Refused = nil
		for _, p := range Deletes(c.Answer) {
			err := ws.Delete(p)
			if err == nil {
				t.Fatalf("%s: 빈 폴더에서 %q를 지웠음", c.Name, p)
			}
			c.Refused = append(c.Refused, refusal{p, err.Error()})
		}
		c.Text = Deps{Logf: t.Logf}.deleteMarked("T-1", ws, c.Answer)
	case "format_feedback":
		var items []core.Feedback
		for _, i := range c.Items {
			items = append(items, core.Feedback{Author: i.Author, Body: i.Body, Path: i.Path, Line: i.Line})
		}
		c.Text = FormatFeedback(items)
	case "instructions":
		if c.Options == nil {
			t.Fatalf("%s: options가 없음", c.Name)
		}
		c.Protected = workspace.DefaultProtected
		c.Instructions = Instructions(*c.Options)
	default:
		t.Fatalf("%s: 모르는 지시 종류 %q", c.Name, c.Kind)
	}
	return c
}

// verdict는 답 하나의 판정이다. 읽지 못했으면 Error만 있다.
type verdict struct {
	Verdict  string   `json:"verdict,omitempty"`
	Issues   []string `json:"issues,omitempty"`
	Criteria []bool   `json:"criteria,omitempty"`
	Error    string   `json:"error,omitempty"`
}

func verdictOf(r Review, err error) verdict {
	if err != nil {
		return verdict{Error: err.Error()}
	}
	v := verdict{Verdict: r.Verdict}
	if len(r.Issues) > 0 { // 적힌 사례를 읽으면 빈 목록이 nil이라 맞춘다
		v.Issues = r.Issues
	}
	if len(r.Criteria) > 0 {
		v.Criteria = r.Criteria
	}
	return v
}

type specVerdict struct {
	Ready     bool     `json:"ready"`
	Questions []string `json:"questions"`
	Error     string   `json:"error,omitempty"`
}

type answerCase struct {
	Name       string      `json:"name"`
	Answer     string      `json:"answer"`
	Items      []string    `json:"items,omitempty"` // 완료 조건 항목
	N          int         `json:"n,omitempty"`     // 지적 수
	Blocked    *string     `json:"blocked"`         // 멈춤 표시가 없으면 null
	Questions  []string    `json:"questions"`
	Deletes    []string    `json:"deletes"`
	Mismatches []string    `json:"mismatches"`
	Review     verdict     `json:"review"`
	ByItem     verdict     `json:"review_by_item"`
	SpecCheck  specVerdict `json:"spec_check"`
	Keys       []string    `json:"keys"`
	Keyed      string      `json:"keyed"` // 지적이 "지적"뿐일 때의 실행 기록 줄
}

func (c answerCase) read() answerCase {
	c.Blocked = nil
	if reason, ok := BlockedReason(c.Answer); ok {
		c.Blocked = &reason
	}
	c.Questions, c.Deletes, c.Mismatches = list(Questions(c.Answer)), list(Deletes(c.Answer)), list(DocMismatches(c.Answer))
	c.Review = verdictOf(ParseReview(c.Answer))
	c.ByItem = verdictOf(ParseReviewCriteria(c.Answer, c.Items))
	spec, err := ParseSpecCheck(c.Answer)
	c.SpecCheck = specVerdict{Ready: spec.Ready, Questions: list(spec.Questions)}
	if err != nil {
		c.SpecCheck.Error = err.Error()
	}
	c.Keys = list(ParseKeys(c.Answer, c.N))
	issues := make([]string, c.N+1) // 하나가 많아 지문이 모자란 자리도 본다
	for i := range issues {
		issues[i] = "지적"
	}
	c.Keyed = keyedIssues(issues, c.Keys)
	return c
}

// coreWords는 internal/core의 소스에서 이름이 prefix로 시작하는 글자 상수를 적힌 순서대로 읽는다.
// 상수를 손으로 옮겨 적으면 새 상수가 빠진 것을 알 수 없다.
func coreWords(t *testing.T, prefix string) []string {
	t.Helper()
	file, err := parser.ParseFile(token.NewFileSet(), "../core/core.go", nil, 0)
	if err != nil {
		t.Fatal(err)
	}
	var words []string
	ast.Inspect(file, func(n ast.Node) bool {
		spec, ok := n.(*ast.ValueSpec)
		if !ok || !strings.HasPrefix(spec.Names[0].Name, prefix) {
			return true
		}
		lit, ok := spec.Values[0].(*ast.BasicLit)
		if !ok {
			t.Fatalf("%s의 값이 글자가 아님", spec.Names[0].Name)
		}
		word, err := strconv.Unquote(lit.Value)
		if err != nil {
			t.Fatal(err)
		}
		words = append(words, word)
		return true
	})
	return words
}

func TestJudge_SharedCases(t *testing.T) {
	t.Run("spec", func(t *testing.T) {
		sharedCases(t, "spec.json", 25, func(_ *testing.T, c specCase) specCase {
			c.Problem, c.Criteria = SpecProblem(c.Body, c.Required), list(Criteria(c.Body))
			c.Allowed, c.MayDelete = list(AllowedPaths(c.Body)), AllowsTestDeletion(c.Body)
			c.Sanitized = Sanitize(c.Body)
			return c
		})
	})
	// 글자 하나씩 넣어 Sanitize가 지우는 글자의 구간을 모두 적는다. 사례의 칸은 결과뿐이다.
	t.Run("hidden", func(t *testing.T) {
		var ranges []hiddenRange
		for r := rune(0); r <= utf8.MaxRune; r++ {
			if !utf8.ValidRune(r) || Sanitize(string(r)) != "" {
				continue
			}
			if n := len(ranges); n > 0 && ranges[n-1].Last == r-1 {
				ranges[n-1].Last = r
			} else {
				ranges = append(ranges, hiddenRange{r, r})
			}
		}
		sharedCases(t, "hidden.json", 1, func(_ *testing.T, _ struct {
			Ranges []hiddenRange `json:"ranges"`
		}) struct {
			Ranges []hiddenRange `json:"ranges"`
		} {
			return struct {
				Ranges []hiddenRange `json:"ranges"`
			}{ranges}
		})
	})
	t.Run("words", func(t *testing.T) {
		sharedCases(t, "words.json", 4, func(t *testing.T, c wordCase) wordCase {
			switch c.Kind {
			case "Status", "Outcome", "Cause":
				c.Words = coreWords(t, c.Kind)
			case "Marker":
				c.Words = []string{BlockedMarker, QuestionMarker, DeleteMarker, MismatchMarker, securityMark, allowTestDeletion, NoIssueGiven}
			default:
				t.Fatalf("모르는 종류 %q", c.Kind)
			}
			return c
		})
	})
	t.Run("rank", func(t *testing.T) {
		sharedCases(t, "rank.json", 10, func(_ *testing.T, c rankCase) rankCase {
			c.Rank = core.PriorityRank(c.Name)
			return c
		})
	})
	t.Run("prompt", func(t *testing.T) {
		sharedCases(t, "prompt.json", 30, func(t *testing.T, c promptCase) promptCase { return c.prompt(t) })
	})
	t.Run("answer", func(t *testing.T) {
		sharedCases(t, "answer.json", 60, func(_ *testing.T, c answerCase) answerCase { return c.read() })
	})
}

// 지시의 종류가 사례에서 빠지지 않게 한다. Instructions가 내는 이름마다 같은 종류의 사례가 있어야 한다.
func TestJudge_SharedCasesCoverEveryInstruction(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(sharedDir, "prompt.json"))
	if err != nil {
		t.Fatal(err)
	}
	var cases []promptCase
	if err := json.Unmarshal(raw, &cases); err != nil {
		t.Fatal(err)
	}
	for _, i := range Instructions(InstructionOptions{SpecCheck: true, Review: true, ReviewCriteria: true, SecondReview: true}) {
		kind := i.Name
		if kind == "review2" {
			kind = "second_review"
		}
		if !slices.ContainsFunc(cases, func(c promptCase) bool { return c.Kind == kind }) {
			t.Errorf("지시 %s의 사례가 없음", i.Name)
		}
	}
}
