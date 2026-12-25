package github

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"reflect"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

// Rust crates/factory가 같은 파일을 읽어 같은 요청을 보내고 같은 결과를 내는지 본다(crates/factory/tests/http.rs).
// 기대값(requests, result, error)은 UPDATE_FACTORY_CASES=1일 때 Go가 다시 쓴다. Rust로는 쓰지 않는다.
const sharedFile = "../../testdata/factory/http/github.json"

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
	Token       string   `json:"token"`
	ReadyLabel  string   `json:"ready_label,omitempty"`
	Milestone   string   `json:"milestone,omitempty"`
	Reviewers   []string `json:"reviewers,omitempty"`
	ClosesIssue bool     `json:"closes_issue,omitempty"`
}

type sharedArgs struct {
	ID        string    `json:"id,omitempty"`
	Title     string    `json:"title,omitempty"`
	Body      string    `json:"body,omitempty"`
	Status    string    `json:"status,omitempty"`
	Branch    string    `json:"branch,omitempty"`
	Base      string    `json:"base,omitempty"`
	Milestone string    `json:"milestone,omitempty"`
	SHA       string    `json:"sha,omitempty"`
	Since     time.Time `json:"since,omitzero"`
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

type sharedFeedback struct {
	Author string `json:"author"`
	Body   string `json:"body"`
	Path   string `json:"path"`
	Line   int    `json:"line"`
}

func sharedFeedbackOf(list []core.Feedback) []sharedFeedback {
	out := []sharedFeedback{}
	for _, f := range list {
		out = append(out, sharedFeedback{f.Author, f.Body, f.Path, f.Line})
	}
	return out
}

// callShared는 사례의 call을 부른다. Go가 빈 값으로 알리는 「없음」은 null로 적는다(Rust는 Option이다).
func callShared(t *testing.T, c sharedCase, url string) (any, error) {
	t.Helper()
	ctx, a := t.Context(), c.Args
	client := &Client{BaseURL: url, Token: c.Setup.Token, Owner: "o", Repo: "r"}
	tr := Tracker{Client: client, ReadyLabel: c.Setup.ReadyLabel, Milestone: c.Setup.Milestone}
	p := Publisher{Client: client, Reviewers: c.Setup.Reviewers, ClosesIssue: c.Setup.ClosesIssue}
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
	case "open":
		return p.Open(ctx, core.ChangeRequest{TaskID: a.ID, Branch: a.Branch, Base: a.Base, Title: a.Title, Body: a.Body, Milestone: a.Milestone})
	case "changes_requested":
		list, err := p.ChangesRequested(ctx, a.ID, a.Branch, a.Since)
		return sharedFeedbackOf(list), err
	case "settled":
		end, head, err := p.Settled(ctx, a.Branch)
		if end == "" {
			return nil, err
		}
		return map[string]any{"end": end, "head": head}, err
	case "failed_checks":
		head, failed, err := p.FailedChecks(ctx, a.Branch)
		if head == "" {
			return nil, err
		}
		return map[string]any{"head": head, "failed": sharedFeedbackOf(failed)}, err
	case "conflicted":
		conflicted, head, err := p.Conflicted(ctx, a.Branch)
		if !conflicted {
			return nil, err
		}
		return head, err
	case "merge_commit":
		sha, at, err := p.MergeCommit(ctx, a.Branch)
		if sha == "" {
			return nil, err
		}
		return map[string]any{"sha": sha, "merged_at": at.UTC()}, err
	case "reverted":
		return p.Reverted(ctx, a.Base, a.SHA, a.Since)
	case "reviewed":
		change, ok, err := p.Reviewed(ctx, a.Branch)
		if !ok {
			return nil, err
		}
		return map[string]any{"number": change.Number, "url": change.URL, "end": change.State, "feedback": sharedFeedbackOf(change.Feedback)}, err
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

func TestGitHub_SharedCases(t *testing.T) {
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
	if len(cases) < 60 {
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
}
