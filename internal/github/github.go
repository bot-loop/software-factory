// Package github는 GitHub 이슈·마일스톤을 일감 창구로, PR을 결과물 창구로 쓴다.
//
// 상태는 이슈가 열림·닫힘뿐이라 레이블로 잇는다: 레이블이 없으면 draft, 접수 레이블(기본 ready)만 있으면 ready,
// status:in-progress, status:review, 닫힘은 done. 선행 일감은 본문의 "Blocked by #12" 줄에서 읽는다.
package github

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"

	"software-factory/internal/core"
)

const (
	labelInProgress = "status:in-progress"
	labelReview     = "status:review"
	labelCheck      = "factory-check" // 점검이 만든 이슈
	priorityPrefix  = "priority:"
	labelBug        = "bug"
	perPage         = 100
)

// Client는 레포 하나에 대한 REST 호출이다.
type Client struct {
	BaseURL string // 기본 https://api.github.com
	Token   string
	Owner   string
	Repo    string
	HTTP    *http.Client
}

// StatusError는 2xx가 아닌 응답이다.
type StatusError struct {
	Method, Path string
	Code         int
	Body         string
}

func (e *StatusError) Error() string {
	return fmt.Sprintf("GitHub %s %s: HTTP %d: %s", e.Method, e.Path, e.Code, e.Body)
}

// mergeEndpointPattern은 PR 병합(PUT /pulls/{번호}/merge)과 브랜치 병합(POST /merges) 경로다.
const mergeEndpointPattern = `^/(pulls/[^/]+/merge|merges)/?$`

var mergeEndpoint = regexp.MustCompile(mergeEndpointPattern)

// do는 모든 GitHub 요청이 지나는 곳이다. 병합은 사람만 하므로 병합 경로로 가는 GET 아닌 요청은 보내지 않는다.
func (c *Client) do(ctx context.Context, method, path string, in, out any) error {
	if route, _, _ := strings.Cut(path, "?"); method != http.MethodGet && mergeEndpoint.MatchString(route) {
		return fmt.Errorf("GitHub %s %s: 병합은 사람만 합니다. 이 요청은 보내지 않습니다", method, path)
	}
	var body io.Reader
	if in != nil {
		raw, err := json.Marshal(in)
		if err != nil {
			return err
		}
		body = bytes.NewReader(raw)
	}
	base := strings.TrimRight(c.BaseURL, "/")
	if base == "" {
		base = "https://api.github.com"
	}
	full := fmt.Sprintf("%s/repos/%s/%s%s", base, c.Owner, c.Repo, path)
	req, err := http.NewRequestWithContext(ctx, method, full, body)
	if err != nil {
		return err
	}
	req.Header.Set("Accept", "application/vnd.github+json")
	if c.Token != "" {
		req.Header.Set("Authorization", "Bearer "+c.Token)
	}
	if in != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	client := c.HTTP
	if client == nil {
		client = http.DefaultClient
	}
	resp, err := client.Do(req)
	if err != nil {
		return err
	}
	defer func() { _ = resp.Body.Close() }()
	raw, err := io.ReadAll(io.LimitReader(resp.Body, 4<<20))
	if err != nil {
		return err
	}
	if resp.StatusCode < 200 || resp.StatusCode > 299 {
		snippet := string(raw)
		if len(snippet) > 300 {
			snippet = snippet[:300]
		}
		return &StatusError{Method: method, Path: path, Code: resp.StatusCode, Body: snippet}
	}
	if out == nil || len(raw) == 0 {
		return nil
	}
	return json.Unmarshal(raw, out)
}

func statusCode(err error) int {
	if se, ok := err.(*StatusError); ok {
		return se.Code
	}
	return 0
}

type milestone struct {
	Number int    `json:"number"`
	Title  string `json:"title"`
}

type issue struct {
	Number      int             `json:"number"`
	Title       string          `json:"title"`
	Body        string          `json:"body"`
	State       string          `json:"state"`
	HTMLURL     string          `json:"html_url"`
	Labels      []label         `json:"labels"`
	Milestone   *milestone      `json:"milestone"`
	PullRequest json.RawMessage `json:"pull_request"`
	User        struct {
		Login string `json:"login"`
	} `json:"user"`
}

type label struct {
	Name string `json:"name"`
}

// milestoneNumber는 열린 마일스톤을 제목으로 찾는다.
func (c *Client) milestoneNumber(ctx context.Context, title string) (int, error) {
	for page := 1; ; page++ {
		var list []milestone
		q := url.Values{"state": {"open"}, "per_page": {strconv.Itoa(perPage)}, "page": {strconv.Itoa(page)}}
		if err := c.do(ctx, http.MethodGet, "/milestones?"+q.Encode(), nil, &list); err != nil {
			return 0, err
		}
		for _, m := range list {
			if m.Title == title {
				return m.Number, nil
			}
		}
		if len(list) < perPage {
			return 0, fmt.Errorf("열린 마일스톤 %q가 없습니다", title)
		}
	}
}

var blockedBy = regexp.MustCompile(`(?im)^\s*(?:[-*]\s*)?blocked by:?\s*(.+)$`)
var issueRef = regexp.MustCompile(`#(\d+)`)

// task는 이슈를 일감으로 바꾼다. 접수 레이블도 상태 레이블도 없는 열린 이슈는 draft다.
func (i issue) task(readyLabel string) core.Task {
	t := core.Task{
		ID: strconv.Itoa(i.Number), Title: i.Title, Body: i.Body,
		Status: core.StatusDraft, Priority: core.PriorityRank(""), URL: i.HTMLURL, Author: i.User.Login,
	}
	if i.Milestone != nil {
		t.Milestone = i.Milestone.Title
	}
	ready, inProgress, review := false, false, false
	for _, l := range i.Labels {
		switch {
		case l.Name == readyLabel:
			ready = true
		case l.Name == labelInProgress:
			inProgress = true
		case l.Name == labelReview:
			review = true
		case l.Name == labelBug:
			t.Bug = true
		case strings.HasPrefix(l.Name, priorityPrefix):
			t.Priority = core.PriorityRank(strings.TrimPrefix(l.Name, priorityPrefix))
		}
	}
	switch {
	case i.State == "closed":
		t.Status = core.StatusDone
	case review:
		t.Status = core.StatusReview
	case inProgress:
		t.Status = core.StatusInProgress
	case ready:
		t.Status = core.StatusReady
	}
	for _, line := range blockedBy.FindAllStringSubmatch(i.Body, -1) {
		for _, ref := range issueRef.FindAllStringSubmatch(line[1], -1) {
			t.BlockedBy = append(t.BlockedBy, ref[1])
		}
	}
	return t
}

// Tracker는 이슈를 일감으로 쓴다. Milestone을 주면 그 마일스톤의 이슈만 가져온다.
type Tracker struct {
	Client     *Client
	ReadyLabel string
	Milestone  string
}

// ListReady는 접수 레이블이 붙은 열린 이슈 중 아직 접수하지 않은 것을 돌려준다.
func (t Tracker) ListReady(ctx context.Context) ([]core.Task, error) {
	return t.list(ctx, t.ReadyLabel, core.StatusReady)
}

// ListReview는 검토 레이블이 붙은 열린 이슈를 돌려준다.
func (t Tracker) ListReview(ctx context.Context) ([]core.Task, error) {
	return t.list(ctx, labelReview, core.StatusReview)
}

// Create는 점검 레이블만 붙인 이슈를 연다. 접수 레이블은 사람이 붙인다.
// 같은 제목의 열린 점검 이슈가 있으면 만들지 않는다.
func (t Tracker) Create(ctx context.Context, title, body string) (string, bool, error) {
	q := url.Values{"state": {"open"}, "labels": {labelCheck}, "per_page": {strconv.Itoa(perPage)}}
	for page := 1; ; page++ {
		q.Set("page", strconv.Itoa(page))
		var list []issue
		if err := t.Client.do(ctx, http.MethodGet, "/issues?"+q.Encode(), nil, &list); err != nil {
			return "", false, err
		}
		for _, i := range list {
			if i.PullRequest == nil && i.Title == title {
				return strconv.Itoa(i.Number), false, nil
			}
		}
		if len(list) < perPage {
			break
		}
	}
	var created issue
	err := t.Client.do(ctx, http.MethodPost, "/issues", map[string]any{"title": title, "body": body, "labels": []string{labelCheck}}, &created)
	return strconv.Itoa(created.Number), err == nil, err
}

func (t Tracker) list(ctx context.Context, label string, want core.Status) ([]core.Task, error) {
	q := url.Values{"state": {"open"}, "labels": {label}, "per_page": {strconv.Itoa(perPage)}}
	if t.Milestone != "" {
		number, err := t.Client.milestoneNumber(ctx, t.Milestone)
		if err != nil {
			return nil, err
		}
		q.Set("milestone", strconv.Itoa(number))
	}
	var tasks []core.Task
	for page := 1; ; page++ {
		q.Set("page", strconv.Itoa(page))
		var list []issue
		if err := t.Client.do(ctx, http.MethodGet, "/issues?"+q.Encode(), nil, &list); err != nil {
			return nil, err
		}
		for _, i := range list {
			if i.PullRequest != nil { // 이슈 목록 API는 PR도 함께 준다
				continue
			}
			if task := i.task(t.ReadyLabel); task.Status == want {
				tasks = append(tasks, task)
			}
		}
		if len(list) < perPage {
			return tasks, nil
		}
	}
}

// Get은 이슈 하나를 읽는다.
func (t Tracker) Get(ctx context.Context, id string) (core.Task, error) {
	var i issue
	if err := t.Client.do(ctx, http.MethodGet, "/issues/"+url.PathEscape(id), nil, &i); err != nil {
		return core.Task{}, err
	}
	return i.task(t.ReadyLabel), nil
}

// SetStatus는 상태 레이블을 바꾼다. done은 이슈를 닫는다.
func (t Tracker) SetStatus(ctx context.Context, id string, s core.Status) error {
	path := "/issues/" + url.PathEscape(id)
	for _, name := range []string{labelInProgress, labelReview} {
		err := t.Client.do(ctx, http.MethodDelete, path+"/labels/"+url.PathEscape(name), nil, nil)
		if err != nil && statusCode(err) != http.StatusNotFound { // 없는 레이블은 404
			return err
		}
	}
	switch s {
	case core.StatusReady:
		return nil
	case core.StatusInProgress:
		return t.Client.do(ctx, http.MethodPost, path+"/labels", map[string][]string{"labels": {labelInProgress}}, nil)
	case core.StatusReview:
		return t.Client.do(ctx, http.MethodPost, path+"/labels", map[string][]string{"labels": {labelReview}}, nil)
	case core.StatusDone:
		return t.Client.do(ctx, http.MethodPatch, path, map[string]string{"state": "closed"}, nil)
	default:
		return fmt.Errorf("상태 %q를 모릅니다", s)
	}
}

// Comment는 이슈에 코멘트를 단다.
func (t Tracker) Comment(ctx context.Context, id, body string) error {
	return t.Client.do(ctx, http.MethodPost, "/issues/"+url.PathEscape(id)+"/comments", map[string]string{"body": body}, nil)
}

// Publisher는 올라간 브랜치로 PR을 연다.
type Publisher struct {
	Client *Client
	// Reviewers가 남긴 수정 요청만 재작업의 근거로 쓴다. PR에는 누구나 글을 쓸 수 있기 때문이다.
	Reviewers []string
	// ClosesIssue면 일감 ID가 이 레포의 이슈 번호다. PR 본문에 "Closes #<번호>"를 넣는다.
	ClosesIssue bool
	// Redact는 글에 든 비밀값을 가린다. 실패한 check의 글은 가린 뒤에 자른다. 뒤에서 가리면 자르는 자리에 걸린 값의 조각이 남는다.
	// nil이면 가리지 않는다
	Redact func(string) string
}

type review struct {
	ID          int64     `json:"id"`
	State       string    `json:"state"`
	Body        string    `json:"body"`
	SubmittedAt time.Time `json:"submitted_at"`
	User        struct {
		Login string `json:"login"`
	} `json:"user"`
}

type reviewComment struct {
	Body     string `json:"body"`
	Path     string `json:"path"`
	Line     int    `json:"line"`
	ReviewID int64  `json:"pull_request_review_id"`
	User     struct {
		Login string `json:"login"`
	} `json:"user"`
}

// ReworkMarker로 시작하는 일반 리뷰(Comment)도 수정 요청으로 받는다.
// GitHub는 자기 PR에 "Request changes"를 내지 못하게 해서, 토큰의 주인과 검토하는 사람이 같으면 이 방법뿐이다.
const ReworkMarker = "/rework"

// requested는 리뷰가 수정 요청이면 그 글을 돌려준다.
func requested(r review) (string, bool) {
	if r.State == "CHANGES_REQUESTED" {
		return r.Body, true
	}
	if rest, ok := strings.CutPrefix(strings.TrimSpace(r.Body), ReworkMarker); ok && r.State == "COMMENTED" {
		return strings.TrimSpace(rest), true
	}
	return "", false
}

// ChangesRequested는 그 브랜치의 열린 PR에 Reviewers가 since 뒤로 수정 요청 리뷰를 냈으면,
// 그 리뷰의 글과 그 리뷰에 딸린 줄 코멘트를 돌려준다. 줄 코멘트는 최근 100개까지만 본다.
func (p Publisher) ChangesRequested(ctx context.Context, _, branch string, since time.Time) ([]core.Feedback, error) {
	var open []pull
	q := url.Values{"state": {"open"}, "head": {p.Client.Owner + ":" + branch}}
	if err := p.Client.do(ctx, http.MethodGet, "/pulls?"+q.Encode(), nil, &open); err != nil || len(open) == 0 {
		return nil, err
	}
	bodies, lines, err := p.feedbackOf(ctx, open[0].Number, since)
	return append(bodies, lines...), err
}

// feedbackOf는 PR 하나에서 Reviewers가 since 뒤로 낸 수정 요청 리뷰의 글(오래된 것부터)과
// 그 리뷰에 딸린 줄 코멘트(최근 것부터, 100개까지)다. 수정 요청이 없으면 둘 다 빈 목록이다.
func (p Publisher) feedbackOf(ctx context.Context, number int, since time.Time) (bodies, lines []core.Feedback, err error) {
	base := "/pulls/" + strconv.Itoa(number)
	page := "?per_page=" + strconv.Itoa(perPage)
	accepted := map[int64]bool{}
	// 리뷰는 오래된 것부터 온다. 새 리뷰를 놓치지 않게 끝 쪽까지 넘겨 본다.
	for n := 1; ; n++ {
		var reviews []review
		if err := p.Client.do(ctx, http.MethodGet, base+"/reviews"+page+"&page="+strconv.Itoa(n), nil, &reviews); err != nil {
			return nil, nil, err
		}
		for _, r := range reviews {
			body, ok := requested(r)
			if ok && r.SubmittedAt.After(since) && slices.Contains(p.Reviewers, r.User.Login) {
				accepted[r.ID] = true
				bodies = append(bodies, core.Feedback{Author: r.User.Login, Body: body})
			}
		}
		if len(reviews) < perPage {
			break
		}
	}
	if len(bodies) == 0 {
		return nil, nil, nil
	}
	var comments []reviewComment
	if err := p.Client.do(ctx, http.MethodGet, base+"/comments"+page+"&sort=created&direction=desc", nil, &comments); err != nil {
		return nil, nil, err
	}
	for _, c := range comments {
		// 줄 코멘트는 리뷰를 내기 전에 써 둘 수 있어서 쓴 시각이 아니라 딸린 리뷰로 고른다.
		if accepted[c.ReviewID] {
			lines = append(lines, core.Feedback{Author: c.User.Login, Body: c.Body, Path: c.Path, Line: c.Line})
		}
	}
	return bodies, lines, nil
}

// Reviewed는 그 브랜치로 연 가장 최근 PR과 거기에 Reviewers가 낸 수정 요청이다. 닫히거나 병합된 PR도 읽는다.
func (p Publisher) Reviewed(ctx context.Context, branch string) (core.ReviewedChange, bool, error) {
	pr, ok, err := p.latestPull(ctx, branch)
	if err != nil || !ok {
		return core.ReviewedChange{}, false, err
	}
	bodies, lines, err := p.feedbackOf(ctx, pr.Number, time.Time{})
	if err != nil {
		return core.ReviewedChange{}, false, err
	}
	slices.Reverse(lines)
	change := core.ReviewedChange{Number: pr.Number, URL: pr.HTMLURL, Feedback: append(bodies, lines...)}
	switch {
	case pr.MergedAt != nil:
		change.State = core.ReviewMerged
	case pr.State == "closed":
		change.State = core.ReviewClosed
	}
	return change, true, nil
}

type pull struct {
	Number    int        `json:"number"`
	Mergeable *bool      `json:"mergeable"` // 목록 API에는 없고 PR 하나를 읽을 때만 있다. 계산 중이면 null
	HTMLURL   string     `json:"html_url"`
	State     string     `json:"state"`
	MergedAt  *time.Time `json:"merged_at"`
	// 병합 커밋(squash, rebase 병합이면 base에 생긴 마지막 커밋). 병합되지 않았으면 의미가 없다
	MergeCommitSHA string `json:"merge_commit_sha"`
	Head           struct {
		SHA string `json:"sha"`
	} `json:"head"`
}

// latestPull은 그 브랜치로 연 가장 최근 PR이다. 없으면 ok가 false다.
func (p Publisher) latestPull(ctx context.Context, branch string) (pr pull, ok bool, err error) {
	var pulls []pull
	q := url.Values{"state": {"all"}, "head": {p.Client.Owner + ":" + branch}, "sort": {"created"}, "direction": {"desc"}, "per_page": {"1"}}
	if err := p.Client.do(ctx, http.MethodGet, "/pulls?"+q.Encode(), nil, &pulls); err != nil || len(pulls) == 0 {
		return pull{}, false, err
	}
	return pulls[0], true, nil
}

// MergeCommit은 그 브랜치로 연 가장 최근 PR이 병합됐으면 merge_commit_sha와 merged_at이다. 아니면 빈 값이다.
func (p Publisher) MergeCommit(ctx context.Context, branch string) (string, time.Time, error) {
	pr, ok, err := p.latestPull(ctx, branch)
	if err != nil || !ok || pr.MergedAt == nil {
		return "", time.Time{}, err
	}
	return pr.MergeCommitSHA, *pr.MergedAt, nil
}

// revertNote는 git revert가 커밋 메시지에 넣는 기본 문구다. 뒤에 되돌린 커밋의 전체 SHA가 온다.
const revertNote = "This reverts commit "

// Reverted는 base 브랜치에서 since 뒤의 커밋 첫 쪽(perPage개) 중 메시지에 mergeSHA를 되돌린다는 git 기본 문구가 든 것이 있는지다.
func (p Publisher) Reverted(ctx context.Context, base, mergeSHA string, since time.Time) (bool, error) {
	var commits []struct {
		Commit struct {
			Message string `json:"message"`
		} `json:"commit"`
	}
	q := url.Values{"sha": {base}, "since": {since.UTC().Format(time.RFC3339)}, "per_page": {strconv.Itoa(perPage)}}
	if err := p.Client.do(ctx, http.MethodGet, "/commits?"+q.Encode(), nil, &commits); err != nil {
		return false, err
	}
	for _, c := range commits {
		if strings.Contains(c.Commit.Message, revertNote+mergeSHA) {
			return true, nil
		}
	}
	return false, nil
}

// Settled는 그 브랜치로 연 가장 최근 PR이 병합됐는지, 병합 없이 닫혔는지다. 병합됐으면 병합 시점 head의 SHA(head.sha)를 함께 돌려준다.
func (p Publisher) Settled(ctx context.Context, branch string) (result, head string, err error) {
	pr, ok, err := p.latestPull(ctx, branch)
	if err != nil || !ok {
		return "", "", err
	}
	switch {
	case pr.MergedAt != nil:
		return core.ReviewMerged, pr.Head.SHA, nil
	case pr.State == "closed":
		return core.ReviewClosed, "", nil
	default:
		return "", "", nil
	}
}

type checkRun struct {
	Name       string `json:"name"`
	Status     string `json:"status"`
	Conclusion string `json:"conclusion"`
	Output     struct {
		Title   string `json:"title"`
		Summary string `json:"summary"`
	} `json:"output"`
}

// checkBodyMax는 실패한 check 하나의 글(제목과 요약)을 지적으로 넘길 때의 상한(글자)이다. 가린 글에 건다.
const checkBodyMax = 2000

// FailedChecks는 그 브랜치의 열린 PR head 커밋의 check-runs 첫 쪽(perPage개)에서 failure나 timed_out으로 끝난 것이다.
// 끝나지 않은 check가 있으면 결과가 다 나올 때까지 실패 목록을 비워 둔다. 열린 PR이 없으면 head도 비어 있다.
func (p Publisher) FailedChecks(ctx context.Context, branch string) (head string, failed []core.Feedback, err error) {
	var open []pull
	q := url.Values{"state": {"open"}, "head": {p.Client.Owner + ":" + branch}}
	if err := p.Client.do(ctx, http.MethodGet, "/pulls?"+q.Encode(), nil, &open); err != nil || len(open) == 0 {
		return "", nil, err
	}
	head = open[0].Head.SHA
	var runs struct {
		CheckRuns []checkRun `json:"check_runs"`
	}
	if err := p.Client.do(ctx, http.MethodGet, "/commits/"+head+"/check-runs?per_page="+strconv.Itoa(perPage), nil, &runs); err != nil {
		return head, nil, err
	}
	for _, r := range runs.CheckRuns {
		if r.Status != "completed" {
			return head, nil, nil
		}
		if r.Conclusion == "failure" || r.Conclusion == "timed_out" {
			text := r.Output.Title + "\n" + r.Output.Summary
			if p.Redact != nil {
				text = p.Redact(text)
			}
			body := []rune(strings.TrimSpace(text))
			if len(body) > checkBodyMax {
				body = body[:checkBodyMax]
			}
			failed = append(failed, core.Feedback{Author: "CI " + r.Name, Body: string(body)})
		}
	}
	return head, failed, nil
}

// Conflicted는 그 브랜치의 열린 PR을 읽어 mergeable이 false인지다. null(계산 중)이거나 열린 PR이 없으면 거짓이다.
func (p Publisher) Conflicted(ctx context.Context, branch string) (conflicted bool, head string, err error) {
	var open []pull
	q := url.Values{"state": {"open"}, "head": {p.Client.Owner + ":" + branch}}
	if err := p.Client.do(ctx, http.MethodGet, "/pulls?"+q.Encode(), nil, &open); err != nil || len(open) == 0 {
		return false, "", err
	}
	var pr pull
	if err := p.Client.do(ctx, http.MethodGet, "/pulls/"+strconv.Itoa(open[0].Number), nil, &pr); err != nil {
		return false, "", err
	}
	return pr.Mergeable != nil && !*pr.Mergeable, pr.Head.SHA, nil
}

// Open은 PR을 열고 주소를 돌려준다. 같은 브랜치의 열린 PR이 이미 있으면 그 PR을 쓴다.
// 일감이 이 레포의 이슈면 본문에 "Closes #<이슈>"를 넣어 머지할 때 닫히게 하고, 일감의 마일스톤을 PR에도 건다.
func (p Publisher) Open(ctx context.Context, cr core.ChangeRequest) (string, error) {
	body := cr.Body
	if p.ClosesIssue {
		body += "\n\nCloses #" + cr.TaskID
	}
	var pr pull
	err := p.Client.do(ctx, http.MethodPost, "/pulls", map[string]string{
		"title": cr.Title, "head": cr.Branch, "base": cr.Base, "body": body,
	}, &pr)
	if statusCode(err) == http.StatusUnprocessableEntity {
		var open []pull
		q := url.Values{"state": {"open"}, "head": {p.Client.Owner + ":" + cr.Branch}}
		if listErr := p.Client.do(ctx, http.MethodGet, "/pulls?"+q.Encode(), nil, &open); listErr != nil {
			return "", listErr
		}
		if len(open) == 0 {
			return "", err
		}
		pr = open[0]
	} else if err != nil {
		return "", err
	}
	if cr.Milestone != "" {
		number, err := p.Client.milestoneNumber(ctx, cr.Milestone)
		if err != nil {
			return pr.HTMLURL, err
		}
		// PR의 마일스톤은 이슈 API로 건다
		err = p.Client.do(ctx, http.MethodPatch, "/issues/"+strconv.Itoa(pr.Number), map[string]int{"milestone": number}, nil)
		if err != nil {
			return pr.HTMLURL, err
		}
	}
	return pr.HTMLURL, nil
}
