package github

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

// fakeAPI는 요청을 "메서드 경로?쿼리 본문"으로 적어 두고, 정해 둔 응답을 돌려준다.
type fakeAPI struct {
	t         *testing.T
	calls     []string
	responses map[string]string // "메서드 경로" → JSON
	status    map[string]int
}

func (f *fakeAPI) client() *Client {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		if r.Header.Get("Authorization") != "Bearer tok" {
			f.t.Errorf("인증 헤더 = %q", r.Header.Get("Authorization"))
		}
		key := r.Method + " " + strings.TrimPrefix(r.URL.Path, "/repos/o/r")
		line := key
		if r.URL.RawQuery != "" {
			line += "?" + r.URL.RawQuery
		}
		f.calls = append(f.calls, strings.TrimSpace(line+" "+string(body)))
		if code, ok := f.status[key]; ok {
			w.WriteHeader(code)
		}
		if resp, ok := f.responses[key]; ok {
			_, _ = io.WriteString(w, resp)
		}
	}))
	f.t.Cleanup(srv.Close)
	return &Client{BaseURL: srv.URL, Token: "tok", Owner: "o", Repo: "r"}
}

func (f *fakeAPI) called(want string) bool {
	for _, c := range f.calls {
		if c == want {
			return true
		}
	}
	return false
}

func TestTracker_ListReadyFiltersByMilestoneAndStatus(t *testing.T) {
	issues := []map[string]any{
		{"number": 1, "title": "준비됨", "state": "open", "body": "Blocked by #7, #8\n", "html_url": "u1",
			"labels": []map[string]string{{"name": "ready"}, {"name": "priority:high"}, {"name": "bug"}}, "milestone": map[string]any{"number": 3, "title": "v1"}},
		{"number": 2, "title": "진행 중", "state": "open", "labels": []map[string]string{{"name": "ready"}, {"name": "status:in-progress"}}},
		{"number": 3, "title": "PR", "state": "open", "labels": []map[string]string{{"name": "ready"}}, "pull_request": map[string]string{"url": "x"}},
	}
	raw, _ := json.Marshal(issues)
	f := &fakeAPI{t: t, responses: map[string]string{
		"GET /milestones": `[{"number":2,"title":"v0"},{"number":3,"title":"v1"}]`,
		"GET /issues":     string(raw),
	}}
	tr := Tracker{Client: f.client(), ReadyLabel: "ready", Milestone: "v1"}

	tasks, err := tr.ListReady(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if len(tasks) != 1 {
		t.Fatalf("일감 = %+v", tasks)
	}
	got := tasks[0]
	if got.ID != "1" || got.Priority != 2 || got.Milestone != "v1" || strings.Join(got.BlockedBy, ",") != "7,8" || !got.Bug {
		t.Errorf("일감 = %+v", got)
	}
	if !f.called("GET /issues?labels=ready&milestone=3&page=1&per_page=100&state=open") {
		t.Errorf("마일스톤 번호로 거르지 않음: %v", f.calls)
	}
}

func TestTracker_UnknownMilestoneIsError(t *testing.T) {
	f := &fakeAPI{t: t, responses: map[string]string{"GET /milestones": `[]`}}
	tr := Tracker{Client: f.client(), ReadyLabel: "ready", Milestone: "v9"}
	if _, err := tr.ListReady(context.Background()); err == nil {
		t.Fatal("없는 마일스톤인데 오류가 없음")
	}
}

func TestTracker_GetMapsClosedToDone(t *testing.T) {
	f := &fakeAPI{t: t, responses: map[string]string{"GET /issues/7": `{"number":7,"state":"closed","labels":[{"name":"status:review"}]}`}}
	task, err := Tracker{Client: f.client()}.Get(context.Background(), "7")
	if err != nil || task.Status != core.StatusDone {
		t.Fatalf("일감 = %+v, 오류 = %v", task, err)
	}
}

func TestTracker_SetStatusSwapsLabels(t *testing.T) {
	f := &fakeAPI{t: t, status: map[string]int{"DELETE /issues/1/labels/status:review": http.StatusNotFound}}
	tr := Tracker{Client: f.client()}
	if err := tr.SetStatus(context.Background(), "1", core.StatusReview); err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{
		"DELETE /issues/1/labels/status:in-progress",
		"DELETE /issues/1/labels/status:review",
		`POST /issues/1/labels {"labels":["status:review"]}`,
	} {
		if !f.called(want) {
			t.Errorf("호출 %q가 없음: %v", want, f.calls)
		}
	}
}

func TestTracker_SetStatusFailsOnServerError(t *testing.T) {
	f := &fakeAPI{t: t, status: map[string]int{"DELETE /issues/1/labels/status:in-progress": http.StatusForbidden}}
	if err := (Tracker{Client: f.client()}).SetStatus(context.Background(), "1", core.StatusReview); err == nil {
		t.Fatal("403인데 오류가 없음")
	}
}

func TestPublisher_OpensPullRequestWithMilestone(t *testing.T) {
	f := &fakeAPI{t: t, responses: map[string]string{
		"POST /pulls":     `{"number":12,"html_url":"https://example.test/pull/12"}`,
		"GET /milestones": `[{"number":3,"title":"v1"}]`,
	}, status: map[string]int{"POST /pulls": http.StatusCreated}}
	p := Publisher{Client: f.client(), ClosesIssue: true}

	url, err := p.Open(context.Background(), core.ChangeRequest{TaskID: "5", Branch: "factory/5", Base: "main", Title: "제목", Body: "본문", Milestone: "v1"})
	if err != nil || url != "https://example.test/pull/12" {
		t.Fatalf("주소 = %q, 오류 = %v", url, err)
	}
	if !f.called(`POST /pulls {"base":"main","body":"본문\n\nCloses #5","head":"factory/5","title":"제목"}`) {
		t.Errorf("PR 요청이 다름: %v", f.calls)
	}
	if !f.called(`PATCH /issues/12 {"milestone":3}`) {
		t.Errorf("PR에 마일스톤을 걸지 않음: %v", f.calls)
	}
}

func TestPublisher_ReusesOpenPullRequest(t *testing.T) {
	f := &fakeAPI{t: t, responses: map[string]string{
		"POST /pulls": `{"message":"A pull request already exists"}`,
		"GET /pulls":  `[{"number":9,"html_url":"https://example.test/pull/9"}]`,
	}, status: map[string]int{"POST /pulls": http.StatusUnprocessableEntity}}

	url, err := Publisher{Client: f.client()}.Open(context.Background(), core.ChangeRequest{TaskID: "T-1", Branch: "factory/T-1", Base: "main", Title: "t", Body: "b"})
	if err != nil || url != "https://example.test/pull/9" {
		t.Fatalf("주소 = %q, 오류 = %v", url, err)
	}
	if !f.called("GET /pulls?head=o%3Afactory%2FT-1&state=open") {
		t.Errorf("열린 PR을 찾지 않음: %v", f.calls)
	}
}

func TestTracker_UnlabelledIssueIsDraft(t *testing.T) {
	api := &fakeAPI{t: t, responses: map[string]string{
		"GET /issues/9": `{"number":9,"title":"아직","state":"open","user":{"login":"me"},"labels":[{"name":"bug"}]}`,
	}}
	task, err := Tracker{Client: api.client(), ReadyLabel: "ready"}.Get(context.Background(), "9")
	if err != nil || task.Status != core.StatusDraft || task.Author != "me" {
		t.Fatalf("일감 = %+v, 오류 = %v", task, err)
	}
}

func TestTracker_CreateOpensCheckIssueOnce(t *testing.T) {
	api := &fakeAPI{t: t, responses: map[string]string{
		"GET /issues":  `[{"number":4,"title":"[점검] 다른 것","state":"open"}]`,
		"POST /issues": `{"number":12}`,
	}}
	tr := Tracker{Client: api.client(), ReadyLabel: "ready"}
	id, created, err := tr.Create(context.Background(), "[점검] 의존성", "본문")
	if err != nil || id != "12" || !created {
		t.Fatalf("id=%s created=%v err=%v", id, created, err)
	}
	if !api.called(`POST /issues {"body":"본문","labels":["factory-check"],"title":"[점검] 의존성"}`) {
		t.Errorf("호출 = %v", api.calls)
	}

	id, created, err = tr.Create(context.Background(), "[점검] 다른 것", "본문")
	if err != nil || id != "4" || created {
		t.Errorf("이미 열린 점검 이슈가 있는데 id=%s created=%v err=%v", id, created, err)
	}
}

func TestPublisher_ChangesRequestedOnlyFromReviewersAfterSince(t *testing.T) {
	since := time.Date(2026, 12, 8, 9, 0, 0, 0, time.UTC)
	api := &fakeAPI{t: t, responses: map[string]string{
		"GET /pulls": `[{"number":5,"html_url":"u"}]`,
		"GET /pulls/5/reviews": `[
			{"id":1,"state":"CHANGES_REQUESTED","body":"지난번 지적","submitted_at":"2026-12-08T08:00:00Z","user":{"login":"me"}},
			{"id":2,"state":"CHANGES_REQUESTED","body":"남의 지적","submitted_at":"2026-12-08T10:00:00Z","user":{"login":"stranger"}},
			{"id":3,"state":"COMMENTED","body":"그냥 의견","submitted_at":"2026-12-08T10:00:00Z","user":{"login":"me"}},
			{"id":4,"state":"CHANGES_REQUESTED","body":"이름을 바꿔 주세요","submitted_at":"2026-12-08T10:00:00Z","user":{"login":"me"}}]`,
		"GET /pulls/5/comments": `[
			{"body":"여기요","path":"a.go","line":7,"pull_request_review_id":4,"created_at":"2026-12-08T08:30:00Z","user":{"login":"me"}},
			{"body":"남의 줄 코멘트","path":"a.go","line":1,"pull_request_review_id":2,"created_at":"2026-12-08T10:00:00Z","user":{"login":"stranger"}},
			{"body":"옛 코멘트","path":"a.go","line":2,"pull_request_review_id":1,"created_at":"2026-12-08T08:00:00Z","user":{"login":"me"}}]`,
	}}
	p := Publisher{Client: api.client(), Reviewers: []string{"me"}}

	got, err := p.ChangesRequested(context.Background(), "1", "factory/1", since)
	want := []core.Feedback{{Author: "me", Body: "이름을 바꿔 주세요"}, {Author: "me", Body: "여기요", Path: "a.go", Line: 7}}
	if err != nil || len(got) != 2 || got[0] != want[0] || got[1] != want[1] {
		t.Fatalf("지적 = %+v, 오류 = %v", got, err)
	}
	if !api.called("GET /pulls?head=o%3Afactory%2F1&state=open") {
		t.Errorf("호출 = %v", api.calls)
	}

	later, err := p.ChangesRequested(context.Background(), "1", "factory/1", since.Add(2*time.Hour))
	if err != nil || len(later) != 0 {
		t.Errorf("새 수정 요청이 없는데 지적 = %+v, 오류 = %v", later, err)
	}
}

func TestPublisher_NoClosesLineWhenTaskIsNotAnIssue(t *testing.T) {
	f := &fakeAPI{t: t, responses: map[string]string{
		"POST /pulls": `{"number":12,"html_url":"u"}`,
	}, status: map[string]int{"POST /pulls": http.StatusCreated}}
	p := Publisher{Client: f.client()}

	if _, err := p.Open(context.Background(), core.ChangeRequest{TaskID: "5", Branch: "factory/5", Base: "main", Title: "제목", Body: "본문"}); err != nil {
		t.Fatal(err)
	}
	if !f.called(`POST /pulls {"base":"main","body":"본문","head":"factory/5","title":"제목"}`) {
		t.Errorf("로컬 일감 ID가 숫자라고 이슈를 닫는 줄이 붙음: %v", f.calls)
	}
}

// 자기 PR에는 "Request changes"를 낼 수 없으므로, /rework로 시작하는 일반 리뷰도 수정 요청으로 받는다.
func TestPublisher_CommentReviewStartingWithReworkCounts(t *testing.T) {
	api := &fakeAPI{t: t, responses: map[string]string{
		"GET /pulls": `[{"number":5,"html_url":"u"}]`,
		"GET /pulls/5/reviews": `[
			{"id":1,"state":"COMMENTED","body":"그냥 의견","submitted_at":"2026-12-08T10:00:00Z","user":{"login":"me"}},
			{"id":2,"state":"COMMENTED","body":"/rework\n이름을 바꿔 주세요","submitted_at":"2026-12-08T10:00:00Z","user":{"login":"me"}},
			{"id":3,"state":"COMMENTED","body":"/rework 남의 요청","submitted_at":"2026-12-08T10:00:00Z","user":{"login":"stranger"}},
			{"id":4,"state":"APPROVED","body":"/rework 승인하면서 쓴 말","submitted_at":"2026-12-08T10:00:00Z","user":{"login":"me"}}]`,
		"GET /pulls/5/comments": `[{"body":"여기요","path":"a.go","line":7,"pull_request_review_id":2,"user":{"login":"me"}}]`,
	}}
	p := Publisher{Client: api.client(), Reviewers: []string{"me"}}

	got, err := p.ChangesRequested(context.Background(), "1", "factory/1", time.Date(2026, 12, 8, 9, 0, 0, 0, time.UTC))
	want := []core.Feedback{{Author: "me", Body: "이름을 바꿔 주세요"}, {Author: "me", Body: "여기요", Path: "a.go", Line: 7}}
	if err != nil || len(got) != 2 || got[0] != want[0] || got[1] != want[1] {
		t.Fatalf("지적 = %+v, 오류 = %v", got, err)
	}
}

// 병합된 PR이면 병합 시점 head의 SHA(head.sha)를 함께 돌려준다. 병합되지 않았으면 빈 값이다.
func TestPublisher_SettledReturnsHeadSHA(t *testing.T) {
	for body, want := range map[string]string{
		`[{"number":5,"state":"closed","merged_at":"2026-12-09T01:00:00Z","head":{"sha":"abc123"}}]`: "abc123",
		`[{"number":5,"state":"closed","merged_at":null,"head":{"sha":"abc123"}}]`:                   "",
		`[{"number":5,"state":"closed","merged_at":"2026-12-09T01:00:00Z"}]`:                         "",
	} {
		f := &fakeAPI{t: t, responses: map[string]string{"GET /pulls": body}}
		_, head, err := Publisher{Client: f.client()}.Settled(context.Background(), "factory/7")
		if err != nil || head != want {
			t.Errorf("%s: head = %q, 오류 = %v", body, head, err)
		}
	}
}

func TestPublisher_Settled(t *testing.T) {
	for body, want := range map[string]string{
		`[]`: "",
		`[{"number":5,"state":"open","merged_at":null}]`:                     "",
		`[{"number":5,"state":"closed","merged_at":null}]`:                   core.ReviewClosed,
		`[{"number":5,"state":"closed","merged_at":"2026-12-09T01:00:00Z"}]`: core.ReviewMerged,
	} {
		f := &fakeAPI{t: t, responses: map[string]string{"GET /pulls": body}}
		got, _, err := Publisher{Client: f.client()}.Settled(context.Background(), "factory/7")
		if err != nil || got != want {
			t.Errorf("%s: 결말 = %q, 오류 = %v", body, got, err)
		}
		if !f.called("GET /pulls?direction=desc&head=o%3Afactory%2F7&per_page=1&sort=created&state=all") {
			t.Errorf("호출 = %v", f.calls)
		}
	}
}
