package pipeline

import (
	"bytes"
	"context"
	"encoding/json"
	"go/ast"
	"go/parser"
	"go/token"
	"os"
	"path/filepath"
	"reflect"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"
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
	Title     string   `json:"title"` // 같은 글을 제목으로 넣었을 때
	// Seen은 숨은 글을 지운 글에서 읽은 값이다. 원래 글에서 읽은 것과 다를 때만 적는다
	Seen *specGrants `json:"seen,omitempty"`
}

type specGrants struct {
	Criteria  []string `json:"criteria"`
	Allowed   []string `json:"allowed_paths"`
	MayDelete bool     `json:"allows_test_deletion"`
	Problem   string   `json:"problem,omitempty"` // 고쳐도 되는 경로의 문제
}

func grantsOf(body string) specGrants {
	return specGrants{list(Criteria(body)), list(AllowedPaths(body)), AllowsTestDeletion(body), AllowedPathProblem(body)}
}

func list(s []string) []string { return append([]string{}, s...) }

type hiddenRange struct {
	First rune `json:"first"`
	Last  rune `json:"last"`
}

type hiddenCase struct {
	Ranges []hiddenRange `json:"ranges"`
	Emoji  []hiddenRange `json:"emoji"`
}

// runeRanges는 found가 참인 글자를 이어진 구간으로 묶는다.
func runeRanges(found func(rune) bool) []hiddenRange {
	var ranges []hiddenRange
	for r := rune(0); r <= utf8.MaxRune; r++ {
		if !utf8.ValidRune(r) || !found(r) {
			continue
		}
		if n := len(ranges); n > 0 && ranges[n-1].Last == r-1 {
			ranges[n-1].Last = r
		} else {
			ranges = append(ranges, hiddenRange{r, r})
		}
	}
	return ranges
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
		sharedCases(t, "spec.json", 193, func(_ *testing.T, c specCase) specCase {
			raw := grantsOf(c.Body)
			c.Problem, c.Criteria = SpecProblem(c.Body, c.Required), raw.Criteria
			c.Allowed, c.MayDelete, c.Seen = raw.Allowed, raw.MayDelete, nil
			seen := visible(core.Task{Title: c.Body, Body: c.Body})
			c.Sanitized, c.Title = seen.Body, seen.Title
			if clean := grantsOf(seen.Body); !reflect.DeepEqual(clean, raw) {
				c.Seen = &clean
			}
			return c
		})
	})
	// 글자 하나씩 넣어 Sanitize가 지우는 글자와, 뒤에 이모지 모양 문자를 남기는 글자의 구간을 모두 적는다. 사례의 칸은 결과뿐이다.
	t.Run("hidden", func(t *testing.T) {
		sharedCases(t, "hidden.json", 1, func(_ *testing.T, _ hiddenCase) hiddenCase {
			return hiddenCase{
				Ranges: runeRanges(func(r rune) bool { return Sanitize(string(r)) == "" }),
				Emoji:  runeRanges(func(r rune) bool { return strings.HasSuffix(Sanitize(string(r)+"\uFE0F"), "\uFE0F") }),
			}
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
		sharedCases(t, "answer.json", 100, func(_ *testing.T, c answerCase) answerCase { return c.read() })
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

// maskCase는 비밀값과 글이다. 뒤의 칸이 Go의 결과다.
type maskCase struct {
	Name    string   `json:"name"`
	Secrets []string `json:"secrets,omitempty"`
	Text    string   `json:"text"`
	Masked  string   `json:"masked"`
	Line    string   `json:"line"` // bodyLine
	Cut     string   `json:"cut"`  // 가린 글을 cutRefs로 끊은 것
}

func secretsOf(values []string) map[string]string {
	secrets := map[string]string{}
	for i, v := range values {
		secrets["S"+strconv.Itoa(i)] = v
	}
	return secrets
}

func (c maskCase) fill() maskCase {
	d := Deps{Secrets: secretsOf(c.Secrets)}
	c.Masked, c.Line, c.Cut = d.redact(c.Text), d.bodyLine(c.Text), cutRefs(d.redact(c.Text))
	return c
}

// crates/redact의 values_only도 이 사례를 읽는다. testdata/redact/cases.json과 달리 Rust의 모양 규칙이라면 가릴 글도 넣는다.
func TestRedactValuesOnly_SharedCases(t *testing.T) {
	sharedCases(t, "mask.json", 10, func(_ *testing.T, c maskCase) maskCase { return c.fill() })
}

func TestBodyLine_SharedCases(t *testing.T) {
	sharedCases(t, "body-line.json", 20, func(_ *testing.T, c maskCase) maskCase { return c.fill() })
}

func TestCutRefs_SharedCases(t *testing.T) {
	sharedCases(t, "cut-refs.json", 15, func(_ *testing.T, c maskCase) maskCase { return c.fill() })
}

func TestClip_SharedCases(t *testing.T) {
	type clipCase struct {
		Name    string   `json:"name"`
		Secrets []string `json:"secrets,omitempty"`
		Pad     int      `json:"pad"` // 글 앞에 붙이는 「가」의 수
		Text    string   `json:"text"`
		Bytes   int      `json:"bytes"`   // 끝에서 남길 바이트
		Clipped string   `json:"clipped"` // clipNote의 결과에서 앞에 붙인 글을 뺀 것
		Tail    string   `json:"tail"`
	}
	sharedCases(t, "clip.json", 8, func(t *testing.T, c clipCase) clipCase {
		d := Deps{Secrets: secretsOf(c.Secrets)}
		pad := strings.Repeat("가", c.Pad)
		clipped, ok := strings.CutPrefix(clipNote(d.redact(pad+c.Text)), pad)
		if !ok {
			t.Fatalf("%s: 앞에 붙인 글이 잘림. pad를 %d까지로 줄임", c.Name, noteMaxRunes)
		}
		c.Clipped, c.Tail = clipped, d.tail(pad+c.Text, c.Bytes)
		return c
	})
}

func TestContextNote_SharedCases(t *testing.T) {
	type noteCase struct {
		Used    []string `json:"used,omitempty"`
		Dropped []string `json:"dropped,omitempty"`
		Note    string   `json:"note"`
	}
	sharedCases(t, "context-note.json", 4, func(_ *testing.T, c noteCase) noteCase {
		c.Note = contextNote(c.Used, c.Dropped)
		return c
	})
}

type removal struct {
	Reason   string `json:"reason"`
	Feedback string `json:"feedback"`
}

type diffCase struct {
	Name        string            `json:"name"`
	Secrets     map[string]string `json:"secrets,omitempty"`
	Diff        string            `json:"diff"`
	Leaked      []string          `json:"leaked"`
	TestFiles   int               `json:"test_files"`
	Deleted     []string          `json:"deleted"`
	Skips       int               `json:"skips"`
	Skipped     []string          `json:"skipped"`
	Asserts     [2]int            `json:"asserts"` // 추가, 삭제
	Harness     []string          `json:"harness"`
	Weakened    bool              `json:"weakened"`
	Removed     *removal          `json:"removed"`
	TestSummary string            `json:"test_summary"`
	Size        [5]int            `json:"size"` // 파일, 추가, 삭제, 테스트 추가, 테스트 삭제
	SizeSummary string            `json:"size_summary"`
}

func (c diffCase) read(t *testing.T) diffCase {
	c.Leaked = list(leakedSecrets(c.Diff, c.Secrets))
	tests := CountTestChanges(c.Diff)
	if tests.Deleted != len(tests.DeletedPaths) || tests.HarnessFiles != len(tests.HarnessPaths) {
		t.Fatalf("%s: 센 수와 경로 수가 다름: %+v", c.Name, tests)
	}
	c.TestFiles, c.Deleted, c.Skips, c.Skipped = tests.Files, list(tests.DeletedPaths), tests.SkipsAdded, list(tests.SkipPaths)
	c.Asserts, c.Harness = [2]int{tests.AssertsAdded, tests.AssertsRemoved}, list(tests.HarnessPaths)
	c.Weakened, c.TestSummary, c.Removed = tests.Weakened(), tests.Summary(), nil
	if reason, feedback, ok := tests.Removed(); ok {
		c.Removed = &removal{reason, feedback}
	}
	size := DiffSize(c.Diff)
	c.Size = [5]int{size.Files, size.Added, size.Removed, size.TestAdded, size.TestRemoved}
	c.SizeSummary = size.Summary()
	return c
}

func TestSecretScan_SharedCases(t *testing.T) {
	sharedCases(t, "secret-diff.json", 35, func(t *testing.T, c diffCase) diffCase { return c.read(t) })
}

func TestDiff_SharedCases(t *testing.T) {
	sharedCases(t, "diff.json", 20, func(t *testing.T, c diffCase) diffCase { return c.read(t) })
}

func TestChangedFiles_SharedCases(t *testing.T) {
	type filesCase struct {
		Name  string   `json:"name"`
		Files []string `json:"files"`
		Tests []string `json:"tests"`
		Deps  []string `json:"deps"`
		Note  string   `json:"note"`
	}
	sharedCases(t, "files.json", 8, func(_ *testing.T, c filesCase) filesCase {
		c.Tests, c.Deps, c.Note = list(TestFiles(c.Files)), list(dependencyFiles(c.Files)), dependencyNote(c.Files)
		return c
	})
}

func TestShadow_SharedCases(t *testing.T) {
	type shadowCase struct {
		Name     string   `json:"name"`
		Files    []string `json:"files"`
		More     int      `json:"more,omitempty"` // files 뒤에 더할 a0.go, a1.go, … 의 수
		Added    int      `json:"added"`
		Removed  int      `json:"removed"`
		Skips    int      `json:"skips,omitempty"`
		Attempt  int      `json:"attempt"`
		Flaky    bool     `json:"flaky"`
		Reviewed bool     `json:"reviewed"`
		Second   bool     `json:"second"`
		Risk     string   `json:"risk"`
		Merge    bool     `json:"merge"`
		Reason   string   `json:"reason"`
	}
	sharedCases(t, "shadow.json", 20, func(_ *testing.T, c shadowCase) shadowCase {
		v := JudgeShadow(ShadowInput{
			Files: append(list(c.Files), many(c.More)...), Size: Size{Added: c.Added, Removed: c.Removed},
			Tests: TestChange{SkipsAdded: c.Skips}, Attempt: c.Attempt, Flaky: c.Flaky, Reviewed: c.Reviewed, SecondReviewed: c.Second,
		})
		c.Risk, c.Merge, c.Reason = v.Risk, v.Merge, v.Reason
		return c
	})
}

func TestCheckPlan_SharedCases(t *testing.T) {
	type last struct {
		Changed bool      `json:"command_changed"` // 기록의 명령 해시가 지금과 다름
		RanAt   time.Time `json:"ran_at"`
		FullAt  time.Time `json:"full_at"`
	}
	type planCase struct {
		Name      string    `json:"name"`
		Run       string    `json:"run"`
		Network   bool      `json:"network"`
		Paths     []string  `json:"paths"` // null과 빈 목록의 해시가 다름
		Every     int       `json:"every"`
		FullEvery int       `json:"full_every"`
		Last      *last     `json:"last"`
		Now       time.Time `json:"now"`
		Files     []string  `json:"changed"` // null이면 지난 커밋을 모름
		SHA       string    `json:"sha"`
		Asked     bool      `json:"asked"` // 바뀐 파일을 물었는지
		Plan      string    `json:"plan"`
	}
	sharedCases(t, "check-plan.json", 15, func(t *testing.T, c planCase) planCase {
		check := workspace.Check{Run: c.Run, Network: c.Network, Paths: c.Paths, Every: c.Every}
		sha, err := commandSHA(check)
		if err != nil {
			t.Fatal(err)
		}
		var prev checkRecord
		if c.Last != nil {
			prev = checkRecord{CommandSHA: sha, BaseSHA: "base-1", RanAt: c.Last.RanAt, FullAt: c.Last.FullAt}
			if c.Last.Changed {
				prev.CommandSHA = "다른 명령"
			}
		}
		c.SHA, c.Asked = sha, false
		plan, err := planCheck(check, sha, c.FullEvery, prev, c.Last != nil, c.Now, func(sha string) ([]string, bool, error) {
			c.Asked = true
			if sha != "base-1" {
				t.Errorf("%s: 물은 커밋 = %q", c.Name, sha)
			}
			return c.Files, c.Files != nil, nil
		})
		if err != nil {
			t.Fatal(err)
		}
		c.Plan = plan.skip
		switch {
		case plan.full:
			c.Plan = "full"
		case plan.skip == "":
			c.Plan = "run"
		}
		return c
	})
}

func TestCheckBody_SharedCases(t *testing.T) {
	type bodyCase struct {
		Name   string   `json:"name"`
		Base   string   `json:"base"`
		Run    string   `json:"run"`
		Output string   `json:"output"`
		Done   []string `json:"done"`
		Scope  []string `json:"scope"`
		Body   string   `json:"body"`
	}
	sharedCases(t, "check-body.json", 6, func(_ *testing.T, c bodyCase) bodyCase {
		c.Body = checkBody(c.Base, workspace.Check{Run: c.Run, Done: c.Done, Scope: c.Scope}, c.Output)
		return c
	})
}

// output의 {work}는 작업 폴더, {real}은 그 폴더의 링크를 따라간 경로다.
func TestCheckFingerprint_SharedCases(t *testing.T) {
	type printCase struct {
		Name   string `json:"name"`
		Output string `json:"output"`
		SHA    string `json:"sha"`
	}
	real, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	work := filepath.Join(t.TempDir(), "link")
	if err := os.Symlink(real, work); err != nil {
		t.Fatal(err)
	}
	sharedCases(t, "fingerprint.json", 20, func(_ *testing.T, c printCase) printCase {
		c.SHA = checkFingerprint(strings.NewReplacer("{work}", work, "{real}", real).Replace(c.Output), work)
		return c
	})
}

// poll이 준비된 일감을 보는 차례다. 완료 조건이 없는 일감이라 접수하지 않고 알림만 남는다.
func TestReadyOrder_SharedCases(t *testing.T) {
	type orderCase struct {
		Tasks []struct {
			ID       string `json:"id"`
			Priority int    `json:"priority"`
		} `json:"tasks"`
		Order []string `json:"order"`
	}
	sharedCases(t, "order.json", 2, func(t *testing.T, c orderCase) orderCase {
		var tasks []core.Task
		for _, i := range c.Tasks {
			tasks = append(tasks, core.Task{ID: i.ID, Title: "제목", Status: core.StatusReady, Priority: i.Priority})
		}
		d, f := setup(t, tasks...)
		if _, err := Poll(context.Background(), d, 0); err != nil {
			t.Fatal(err)
		}
		c.Order = nil
		for _, msg := range f.notified {
			id, ok := strings.CutPrefix(msg, "["+headSkipped+"] ")
			if id, _, _ = strings.Cut(id, " "); !ok {
				t.Fatalf("알림 = %q", msg)
			}
			c.Order = append(c.Order, id)
		}
		return c
	})
}

// askedPublisher는 수정 요청을 물어본 일감을 적는다.
type askedPublisher struct {
	*fakes
	tasks []string
}

func (p *askedPublisher) ChangesRequested(_ context.Context, task, _ string, _ time.Time) ([]core.Feedback, error) {
	p.tasks = append(p.tasks, task)
	return nil, nil
}

func TestReworkCandidates_SharedCases(t *testing.T) {
	type candidateCase struct {
		Review     []string `json:"in_review"`
		Unfinished []string `json:"unfinished"`
		Candidates []string `json:"candidates"`
	}
	sharedCases(t, "rework.json", 3, func(t *testing.T, c candidateCase) candidateCase {
		var tasks []core.Task
		for _, id := range c.Review {
			tasks = append(tasks, core.Task{ID: id, Status: core.StatusReview})
		}
		d, f := setup(t, tasks...)
		p := &askedPublisher{fakes: f}
		d.Publisher = p
		for _, id := range c.Unfinished {
			if _, err := d.Journal.Start(id, "제목", false, d.Now()); err != nil {
				t.Fatal(err)
			}
		}
		if _, err := Rework(context.Background(), d); err != nil {
			t.Fatal(err)
		}
		slices.Sort(p.tasks) // 가짜 창구가 맵을 돌아 순서가 없음
		c.Candidates = list(p.tasks)
		return c
	})
}

func TestCIRework_SharedCases(t *testing.T) {
	type ciCase struct {
		Name    string   `json:"name"`
		Max     int      `json:"max"`
		Failed  int      `json:"failed"`
		Heads   []string `json:"heads"` // 이미 연 CI 재작업의 head 커밋. 지금 head는 now
		Verdict string   `json:"verdict"`
	}
	sharedCases(t, "ci-rework.json", 8, func(t *testing.T, c ciCase) ciCase {
		task := core.Task{ID: "T-1", Title: "제목", Status: core.StatusReview}
		d, f := setup(t, task)
		d.MaxCIReworks = c.Max
		d.Publisher = &ciFakes{fakes: f, head: "now", failed: make([]core.Feedback, c.Failed)}
		for _, head := range c.Heads {
			run, err := d.Journal.Start(task.ID, task.Title, false, d.Now())
			if err != nil {
				t.Fatal(err)
			}
			if err := d.Journal.CIRework(run, head); err != nil {
				t.Fatal(err)
			}
		}
		failed, _, err := d.failedChecks(context.Background(), task)
		if err != nil {
			t.Fatal(err)
		}
		switch {
		case len(failed) > 0:
			c.Verdict = "start"
		case len(f.notified) > 0:
			c.Verdict = "limit"
		default:
			c.Verdict = "nothing"
		}
		return c
	})
}

var waitedDays = regexp.MustCompile(`검토 요청이 (-?\d+)일째`)

func TestReminder_SharedCases(t *testing.T) {
	type reminderCase struct {
		Name      string     `json:"name"`
		Published time.Time  `json:"published"`
		Reminded  *time.Time `json:"reminded"`
		Hours     int        `json:"every_hours"`
		Now       time.Time  `json:"now"`
		Days      *int       `json:"days"` // 알리지 않으면 null
	}
	sharedCases(t, "reminder.json", 8, func(t *testing.T, c reminderCase) reminderCase {
		task := core.Task{ID: "T-1", Title: "제목", Status: core.StatusReview}
		d, f := setup(t, task)
		d.ReviewReminder = time.Duration(c.Hours) * time.Hour
		d.Now = func() time.Time { return c.Now }
		run, err := d.Journal.Start(task.ID, task.Title, false, c.Published)
		if err != nil {
			t.Fatal(err)
		}
		if err := d.Journal.Finish(run, core.OutcomePublished, 1, "cr://1", "", c.Published); err != nil {
			t.Fatal(err)
		}
		if c.Reminded != nil {
			if err := d.Journal.Remind(run, *c.Reminded); err != nil {
				t.Fatal(err)
			}
		}
		if err := Remind(context.Background(), d); err != nil {
			t.Fatal(err)
		}
		c.Days = nil
		if len(f.notified) > 0 {
			m := waitedDays.FindStringSubmatch(f.notified[0])
			if m == nil {
				t.Fatalf("알림 = %q", f.notified[0])
			}
			days, err := strconv.Atoi(m[1])
			if err != nil {
				t.Fatal(err)
			}
			c.Days = &days
		}
		return c
	})
}
