package jira

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/core"
)

// fakeJira는 요청을 "메서드 경로?쿼리 본문"으로 적어 두고, 정해 둔 응답을 차례로 돌려준다.
type fakeJira struct {
	t         *testing.T
	calls     []string
	responses map[string][]string // "메서드 경로" → 호출 순서대로의 JSON. 마지막 것은 되풀이된다
	status    map[string]int
}

func (f *fakeJira) tracker() Tracker {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		if user, pass, ok := r.BasicAuth(); !ok || user != "me@example.com" || pass != "tok" {
			f.t.Errorf("인증 = %q %q %v", user, pass, ok)
		}
		key := r.Method + " " + strings.TrimPrefix(r.URL.Path, "/rest/api/2")
		line := key
		if q := r.URL.Query(); len(q) > 0 {
			line += "?" + q.Encode()
		}
		f.calls = append(f.calls, strings.TrimSpace(line+" "+string(body)))
		if code, ok := f.status[key]; ok {
			w.WriteHeader(code)
		}
		if list := f.responses[key]; len(list) > 0 {
			_, _ = io.WriteString(w, list[0])
			if len(list) > 1 {
				f.responses[key] = list[1:]
			}
		}
	}))
	f.t.Cleanup(srv.Close)
	return Tracker{
		Client:  &Client{Site: srv.URL, Email: "me@example.com", Token: "tok"},
		Project: "PROJ", Statuses: Statuses{Ready: "Ready", InProgress: "In Progress", Review: "In Review"},
	}
}

const sampleIssue = `{"key":"PROJ-7","fields":{
	"summary":"나눗셈 추가",
	"description":"h2. 완료 조건\n\n* {{divide}}가 있다\n\n{code:python}\nh2. 코드 안은 그대로\n{code}",
	"status":{"name":"ready","statusCategory":{"key":"new"}},
	"priority":{"name":"High"},
	"issuetype":{"name":"Bug"},
	"reporter":{"accountId":"acc-1"},
	"fixVersions":[{"name":"v1"}],
	"issuelinks":[
		{"type":{"inward":"is blocked by","outward":"blocks"},"inwardIssue":{"key":"PROJ-3"}},
		{"type":{"inward":"is blocked by","outward":"blocks"},"outwardIssue":{"key":"PROJ-9"}},
		{"type":{"inward":"relates to","outward":"relates to"},"inwardIssue":{"key":"PROJ-4"}}]}}`

func TestGet_MapsIssueToTask(t *testing.T) {
	f := &fakeJira{t: t, responses: map[string][]string{"GET /issue/PROJ-7": {sampleIssue}}}
	tr := f.tracker()

	task, err := tr.Get(context.Background(), "PROJ-7")
	if err != nil {
		t.Fatal(err)
	}
	wantBody := "## 완료 조건\n\n- `divide`가 있다\n\n```\nh2. 코드 안은 그대로\n```"
	if task.ID != "PROJ-7" || task.Title != "나눗셈 추가" || task.Body != wantBody || task.Status != core.StatusReady ||
		task.Priority != 2 || !task.Bug || task.Author != "acc-1" || task.Milestone != "v1" || !slices.Equal(task.BlockedBy, []string{"PROJ-3"}) ||
		!strings.HasSuffix(task.URL, "/browse/PROJ-7") {
		t.Errorf("일감 = %+v", task)
	}
}

func TestStatus_DoneCategoryAndUnknownNames(t *testing.T) {
	tr := Tracker{Statuses: Statuses{Ready: "Ready", InProgress: "In Progress", Review: "In Review"}}
	for name, c := range map[string]struct {
		category string
		want     core.Status
	}{
		"Backlog": {"new", core.StatusDraft}, "Ready": {"new", core.StatusReady}, "In Progress": {"indeterminate", core.StatusInProgress},
		"In Review": {"indeterminate", core.StatusReview}, "Closed": {"done", core.StatusDone}, "Blocked": {"indeterminate", core.StatusDraft},
	} {
		var i issue
		i.Fields.Status.Name, i.Fields.Status.Category.Key = name, c.category
		if got := tr.status(i); got != c.want {
			t.Errorf("%s(%s) = %s, 기대 %s", name, c.category, got, c.want)
		}
	}
}

func TestListReady_UsesBoundedJQLAndFollowsPages(t *testing.T) {
	f := &fakeJira{t: t, responses: map[string][]string{"GET /search/jql": {
		`{"issues":[` + sampleIssue + `],"nextPageToken":"p2"}`,
		`{"issues":[{"key":"PROJ-8","fields":{"summary":"둘째","status":{"name":"Ready","statusCategory":{"key":"new"}}}}]}`,
	}}}
	tr := f.tracker()

	tasks, err := tr.ListReady(context.Background())
	if err != nil || len(tasks) != 2 || tasks[0].ID != "PROJ-7" || tasks[1].ID != "PROJ-8" || tasks[1].Priority != 3 {
		t.Fatalf("일감 = %+v, 오류 = %v", tasks, err)
	}
	if len(f.calls) != 2 || !strings.Contains(f.calls[0], "jql=project+%3D+%22PROJ%22+AND+status+%3D+%22Ready%22+ORDER+BY+key") ||
		!strings.Contains(f.calls[0], "fields=summary%2Cdescription") || !strings.Contains(f.calls[1], "nextPageToken=p2") {
		t.Errorf("호출 = %v", f.calls)
	}
}

func TestSetStatus_FindsTransitionByTargetName(t *testing.T) {
	transitions := `{"transitions":[{"id":"11","to":{"name":"In Progress"}},{"id":"21","to":{"name":"In Review"}}]}`
	f := &fakeJira{t: t, responses: map[string][]string{"GET /issue/PROJ-7/transitions": {transitions},
		"GET /issue/PROJ-7": {`{"key":"PROJ-7","fields":{"status":{"name":"Backlog","statusCategory":{"key":"new"}}}}`}},
		status: map[string]int{"POST /issue/PROJ-7/transitions": http.StatusNoContent}}
	tr := f.tracker()

	if err := tr.SetStatus(context.Background(), "PROJ-7", core.StatusReview); err != nil {
		t.Fatal(err)
	}
	if got := f.calls[len(f.calls)-1]; got != `POST /issue/PROJ-7/transitions {"transition":{"id":"21"}}` {
		t.Errorf("전이 요청 = %s", got)
	}
	err := tr.SetStatus(context.Background(), "PROJ-7", core.StatusReady)
	if err == nil || !strings.Contains(err.Error(), "In Progress, In Review") {
		t.Errorf("전이가 없는데 오류 = %v", err)
	}
	if err := tr.SetStatus(context.Background(), "PROJ-7", core.StatusDone); err == nil {
		t.Error("done으로 바꾸는 것을 받아들임")
	}
}

func TestComment_ConvertsMarkdownToWiki(t *testing.T) {
	f := &fakeJira{t: t, status: map[string]int{"POST /issue/PROJ-7/comment": http.StatusCreated}}
	tr := f.tracker()

	if err := tr.Comment(context.Background(), "PROJ-7", "사람 확인 필요\n\n검증 명령 `go test`이 **실패**했습니다.\n```\n`그대로` **둔다**\n```"); err != nil {
		t.Fatal(err)
	}
	want := `POST /issue/PROJ-7/comment {"body":"사람 확인 필요\n\n검증 명령 {{go test}}이 *실패*했습니다.\n{noformat}\n` + "`그대로` **둔다**" + `\n{noformat}"}`
	if f.calls[0] != want {
		t.Errorf("댓글 요청 = %s", f.calls[0])
	}
}

func TestCreate_SkipsWhenOpenCheckIssueHasSameTitle(t *testing.T) {
	open := `{"issues":[{"key":"PROJ-5","fields":{"summary":"[점검] 테스트","status":{"name":"Backlog","statusCategory":{"key":"new"}}}}]}`
	f := &fakeJira{t: t,
		responses: map[string][]string{
			"GET /search/jql":    {open},
			"POST /issue":        {`{"key":"PROJ-12"}`},
			"GET /issue/PROJ-12": {`{"key":"PROJ-12","fields":{"summary":"[점검] 의존성","status":{"name":"Backlog","statusCategory":{"key":"new"}}}}`},
		},
		status: map[string]int{"POST /issue": http.StatusCreated}}
	tr := f.tracker()

	if id, created, err := tr.Create(context.Background(), "[점검] 테스트", "본문"); err != nil || id != "PROJ-5" || created {
		t.Fatalf("id=%s created=%v err=%v", id, created, err)
	}
	id, created, err := tr.Create(context.Background(), "[점검] 의존성", "## 완료 조건\n\n- `x`가 0으로 끝난다")
	if err != nil || id != "PROJ-12" || !created {
		t.Fatalf("id=%s created=%v err=%v", id, created, err)
	}
	want := `POST /issue {"fields":{"description":"h2. 완료 조건\n\n- {{x}}가 0으로 끝난다","issuetype":{"name":"Task"},"labels":["factory-check"],"project":{"key":"PROJ"},"summary":"[점검] 의존성"}}`
	if !slices.Contains(f.calls, want) {
		t.Errorf("호출 = %v", f.calls)
	}
}

func TestCreate_HoldsIssueBornReady(t *testing.T) {
	f := &fakeJira{t: t,
		responses: map[string][]string{
			"GET /search/jql":    {`{"issues":[]}`},
			"POST /issue":        {`{"key":"PROJ-12"}`},
			"GET /issue/PROJ-12": {`{"key":"PROJ-12","fields":{"summary":"x","status":{"name":"Ready","statusCategory":{"key":"new"}}}}`},
		},
		status: map[string]int{"POST /issue": http.StatusCreated, "PUT /issue/PROJ-12": http.StatusNoContent}}

	id, created, err := f.tracker().Create(context.Background(), "[점검] x", "본문")
	if err != nil || id != "PROJ-12" || !created {
		t.Fatalf("id=%s created=%v err=%v", id, created, err)
	}
	if want := `PUT /issue/PROJ-12 {"update":{"labels":[{"add":"factory-hold"}]}}`; !slices.Contains(f.calls, want) {
		t.Errorf("보류 레이블을 붙이지 않음: %v", f.calls)
	}
}

// 보류 레이블이 붙은 이슈는 준비 상태여도 받지 않는다.
func TestListReady_SkipsHeldIssues(t *testing.T) {
	f := &fakeJira{t: t, responses: map[string][]string{"GET /search/jql": {`{"issues":[
		{"key":"PROJ-1","fields":{"summary":"보류","labels":["factory-check","factory-hold"],"status":{"name":"Ready","statusCategory":{"key":"new"}}}},
		{"key":"PROJ-2","fields":{"summary":"확인됨","labels":["factory-check"],"status":{"name":"Ready","statusCategory":{"key":"new"}}}}]}`}}}

	tasks, err := f.tracker().ListReady(context.Background())
	if err != nil || len(tasks) != 1 || tasks[0].ID != "PROJ-2" {
		t.Errorf("일감 = %+v, 오류 = %v", tasks, err)
	}
}

// 재작업은 review인 일감을 다시 review로 둔다. 같은 상태로 가는 전이는 없으므로 전이를 찾지 않아야 한다.
func TestSetStatus_LeavesIssueAlreadyThereOrDone(t *testing.T) {
	for _, status := range []string{`{"name":"In Review","statusCategory":{"key":"indeterminate"}}`, `{"name":"Closed","statusCategory":{"key":"done"}}`} {
		f := &fakeJira{t: t, responses: map[string][]string{"GET /issue/PROJ-7": {`{"key":"PROJ-7","fields":{"status":` + status + `}}`}}}
		if err := f.tracker().SetStatus(context.Background(), "PROJ-7", core.StatusReview); err != nil {
			t.Errorf("%s: %v", status, err)
		}
		if len(f.calls) != 1 {
			t.Errorf("%s: 호출 = %v", status, f.calls)
		}
	}
}

// 중첩 목록이 마크다운 제목이나 맨 글로 읽히면 완료 조건 절이 거기서 끊겨 미정 항목이 관문을 지난다.
func TestToMarkdown_NestedListsStayListItems(t *testing.T) {
	got := toMarkdown("h2. 완료 조건\n# 로그인이 된다\n## 토큰 방식은 미정\n* 화면\n** 세부는 TBD\n*# 섞인 것")
	want := "## 완료 조건\n1. 로그인이 된다\n  1. 토큰 방식은 미정\n- 화면\n  - 세부는 TBD\n  1. 섞인 것"
	if got != want {
		t.Errorf("변환 = %q", got)
	}
	if got := toMarkdown("**굵게 쓴 글**과 #해시"); got != "**굵게 쓴 글**과 #해시" {
		t.Errorf("목록이 아닌 줄을 바꿈: %q", got)
	}
}

func TestMarkupRoundTripKeepsCriteriaReadable(t *testing.T) {
	md := "## 완료 조건\n\n- `a`가 **된다**\n```\nh1. 그대로\n```"
	if got := toMarkdown(toWiki(md)); got != "## 완료 조건\n\n- `a`가 *된다*\n```\nh1. 그대로\n```" {
		t.Errorf("되돌린 글 = %q", got)
	}
	if got := toMarkdown("# 첫째\n# 둘째"); got != "1. 첫째\n1. 둘째" {
		t.Errorf("번호 목록 = %q", got)
	}
}
