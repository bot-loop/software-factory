package jira

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"reflect"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/core"
	"software-factory/internal/pipeline"
)

// Rust crates/factory가 같은 파일을 읽어 같은 요청을 보내고 같은 결과를 내는지 본다(crates/factory/tests/http.rs).
// 기대값(requests, result, error)은 UPDATE_FACTORY_CASES=1일 때 Go가 다시 쓴다. Rust로는 쓰지 않는다.
const sharedFile = "../../testdata/factory/http/jira.json"

// textPart는 Text를 Times번 되풀이한 글이다. 0이면 한 번이다. 가득 찬 쪽을 짧게 적는다.
type textPart struct {
	Text  string `json:"text"`
	Times int    `json:"times,omitempty"`
}

type sharedAnswer struct {
	Status int        `json:"status"`
	Body   []textPart `json:"body,omitempty"`
}

type sharedRequest struct {
	Method        string `json:"method"`
	URI           string `json:"uri"`
	Authorization string `json:"authorization"`
	Accept        string `json:"accept"`
	ContentType   string `json:"content_type,omitempty"`
	Body          string `json:"body,omitempty"`
}

type sharedSetup struct {
	Project    string `json:"project"`
	Ready      string `json:"ready"`
	InProgress string `json:"in_progress"`
	Review     string `json:"review"`
	IssueType  string `json:"issue_type,omitempty"`
}

type sharedArgs struct {
	ID     string `json:"id,omitempty"`
	Title  string `json:"title,omitempty"`
	Body   string `json:"body,omitempty"`
	Status string `json:"status,omitempty"`
}

type sharedCase struct {
	Name     string          `json:"name"`
	Setup    sharedSetup     `json:"setup"`
	Call     string          `json:"call"`
	Args     sharedArgs      `json:"args"`
	Answers  []sharedAnswer  `json:"answers"` // 다 쓰면 마지막 것을 되풀이한다
	Requests []sharedRequest `json:"requests"`
	Result   any             `json:"result"`
	Error    string          `json:"error"`
}

type sharedTask struct {
	ID        string      `json:"id"`
	Title     string      `json:"title"`
	Body      string      `json:"body"`
	Status    core.Status `json:"status"`
	Priority  int         `json:"priority"`
	Milestone string      `json:"milestone"`
	BlockedBy []string    `json:"blocked_by"`
	URL       string      `json:"url"`
	Author    string      `json:"author"`
	Bug       bool        `json:"bug"`
}

func sharedTaskOf(t core.Task) sharedTask {
	return sharedTask{t.ID, t.Title, t.Body, t.Status, t.Priority, t.Milestone, append([]string{}, t.BlockedBy...), t.URL, t.Author, t.Bug}
}

func sharedTasksOf(tasks []core.Task) []sharedTask {
	out := []sharedTask{}
	for _, t := range tasks {
		out = append(out, sharedTaskOf(t))
	}
	return out
}

// callShared는 사례의 call을 부른다. 사이트 주소의 끝에 /를 붙여 떼는지도 본다.
func callShared(t *testing.T, c sharedCase, url string) (any, error) {
	t.Helper()
	ctx, a, s := t.Context(), c.Args, c.Setup
	tr := Tracker{
		Client:  &Client{Site: url + "/", Email: "me@example.com", Token: "tok"},
		Project: s.Project, IssueType: s.IssueType,
		Statuses: Statuses{Ready: s.Ready, InProgress: s.InProgress, Review: s.Review},
	}
	switch c.Call {
	case "list_ready":
		tasks, err := tr.ListReady(ctx)
		return sharedTasksOf(tasks), err
	case "list_review":
		tasks, err := tr.ListReview(ctx)
		return sharedTasksOf(tasks), err
	case "get":
		task, err := tr.Get(ctx, a.ID)
		return sharedTaskOf(task), err
	case "create":
		id, created, err := tr.Create(ctx, a.Title, a.Body)
		return map[string]any{"id": id, "created": created}, err
	case "set_status":
		return nil, tr.SetStatus(ctx, a.ID, core.Status(a.Status))
	case "comment":
		return nil, tr.Comment(ctx, a.ID, a.Body)
	default:
		t.Fatalf("%s: 모르는 call %q", c.Name, c.Call)
		return nil, nil
	}
}

// runSharedCase는 정해 둔 답을 차례로 주는 서버에 창구를 물려 한 번 부르고, 받은 요청과 결과를 채운 사례를 돌려준다.
func runSharedCase(t *testing.T, c sharedCase) sharedCase {
	t.Helper()
	c.Requests, c.Result, c.Error = []sharedRequest{}, nil, ""
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(r.Body)
		if err != nil {
			t.Error(err)
		}
		a := c.Answers[min(len(c.Requests), len(c.Answers)-1)]
		c.Requests = append(c.Requests, sharedRequest{r.Method, r.RequestURI, r.Header.Get("Authorization"), r.Header.Get("Accept"), r.Header.Get("Content-Type"), string(body)})
		w.WriteHeader(a.Status)
		for _, p := range a.Body {
			_, _ = io.WriteString(w, strings.Repeat(p.Text, max(p.Times, 1)))
		}
	}))
	defer srv.Close()
	result, err := callShared(t, c, srv.URL)
	if err != nil {
		c.Error = err.Error()
		return c
	}
	raw, err := json.Marshal(result)
	if err != nil {
		t.Fatal(err)
	}
	// 파일에서 읽은 값과 형을 맞춘다. 서버의 주소는 돌 때마다 다르다
	raw = bytes.ReplaceAll(raw, []byte(srv.URL), []byte("http://server"))
	if err := json.Unmarshal(raw, &c.Result); err != nil {
		t.Fatal(err)
	}
	return c
}

func TestJira_SharedCases(t *testing.T) {
	raw, err := os.ReadFile(sharedFile)
	if err != nil {
		t.Fatal(err)
	}
	var cases []sharedCase
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&cases); err != nil {
		t.Fatalf("%s: %v", sharedFile, err)
	}
	if len(cases) < 91 {
		t.Fatalf("%s: 사례가 %d개뿐임", sharedFile, len(cases))
	}
	got := make([]sharedCase, len(cases))
	for i, c := range cases {
		got[i] = runSharedCase(t, c)
	}
	if os.Getenv("UPDATE_FACTORY_CASES") == "1" {
		var out bytes.Buffer
		enc := json.NewEncoder(&out)
		enc.SetEscapeHTML(false)
		enc.SetIndent("", "  ")
		if err := enc.Encode(got); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(sharedFile, out.Bytes(), 0o644); err != nil {
			t.Fatal(err)
		}
		return
	}
	for i := range cases {
		if !reflect.DeepEqual(got[i], cases[i]) {
			t.Errorf("%s\n적힌 값 %+v\nGo 결과 %+v", cases[i].Name, cases[i], got[i])
		}
	}
	// 「코드 블록의 권한」과 「중첩 목록의 권한」 사례는 범위가 docs/, 완료 조건이 a인 이슈다. 코드 블록 앞에 무엇을 적어도 그대로 읽힌다.
	seen := 0
	for _, c := range got {
		if !strings.HasPrefix(c.Name, "코드 블록의 권한: ") && !strings.HasPrefix(c.Name, "중첩 목록의 권한: ") {
			continue
		}
		seen++
		body := pipeline.Sanitize(c.Result.(map[string]any)["body"].(string))
		paths, criteria := pipeline.AllowedPaths(body), pipeline.Criteria(body)
		want := []string{"a"}
		if strings.HasPrefix(c.Name, "중첩 목록의 권한: ") {
			want = []string{"---", "a"} // 앞 항목의 가로줄도 줄 단위로는 항목이다
		}
		if !slices.Equal(paths, []string{"docs/"}) || !slices.Equal(criteria, want) || pipeline.AllowsTestDeletion(body) {
			t.Errorf("%s: 경로 %q, 완료 조건 %q, 테스트 삭제 %v", c.Name, paths, criteria, pipeline.AllowsTestDeletion(body))
		}
	}
	if seen < 45 {
		t.Errorf("코드 블록의 권한 사례가 %d개뿐임", seen)
	}
}
