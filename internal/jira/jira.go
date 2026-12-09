// Package jira는 Jira Cloud의 이슈를 일감 창구로 쓴다. REST API v2를 쓴다 (설명과 댓글이 문자열).
//
// 상태: 설정의 Statuses에 적은 이름이 ready·in_progress·review다. 상태 범주가 done이면 done, 그 밖은 draft다.
// 선행 일감은 "is blocked by" 링크에서, 마일스톤은 첫 번째 수정 버전에서 읽는다. 작성자는 보고자의 accountId다.
package jira

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"slices"
	"strings"

	"software-factory/internal/core"
)

const (
	labelCheck = "factory-check"
	// labelHold가 붙은 이슈는 준비 상태여도 받지 않는다. 사람이 이 레이블을 떼는 것이 확인이다.
	labelHold   = "factory-hold"
	issueFields = "summary,description,status,priority,reporter,issuelinks,fixVersions,labels,issuetype"
	blockedBy   = "is blocked by"
	pageSize    = 50
)

// Client는 Jira 사이트 하나에 대한 REST 호출이다.
type Client struct {
	Site  string // 예: https://example.atlassian.net
	Email string
	Token string
	HTTP  *http.Client
}

// StatusError는 2xx가 아닌 응답이다.
type StatusError struct {
	Method, Path string
	Code         int
	Body         string
}

func (e *StatusError) Error() string {
	return fmt.Sprintf("Jira %s %s: HTTP %d: %s", e.Method, e.Path, e.Code, e.Body)
}

func (c *Client) do(ctx context.Context, method, path string, in, out any) error {
	var body io.Reader
	if in != nil {
		raw, err := json.Marshal(in)
		if err != nil {
			return err
		}
		body = bytes.NewReader(raw)
	}
	req, err := http.NewRequestWithContext(ctx, method, strings.TrimRight(c.Site, "/")+"/rest/api/2"+path, body)
	if err != nil {
		return err
	}
	req.SetBasicAuth(c.Email, c.Token)
	req.Header.Set("Accept", "application/json")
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
	defer func() { _ = resp.Body.Close() }() // 읽기만 한 응답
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

// Statuses는 이 프로젝트의 워크플로에서 세 단계에 해당하는 상태 이름이다.
type Statuses struct {
	Ready      string
	InProgress string
	Review     string
}

// Tracker는 Jira 프로젝트 하나의 이슈를 일감으로 쓴다.
type Tracker struct {
	Client    *Client
	Project   string // 프로젝트 키
	Statuses  Statuses
	IssueType string // 점검 일감을 만들 때의 이슈 유형. 기본 Task
}

type issue struct {
	Key    string `json:"key"`
	Fields struct {
		Summary     string `json:"summary"`
		Description string `json:"description"`
		Status      struct {
			Name     string `json:"name"`
			Category struct {
				Key string `json:"key"`
			} `json:"statusCategory"`
		} `json:"status"`
		Priority *struct {
			Name string `json:"name"`
		} `json:"priority"`
		Reporter *struct {
			AccountID string `json:"accountId"`
		} `json:"reporter"`
		Links []struct {
			Type struct {
				Inward string `json:"inward"`
			} `json:"type"`
			InwardIssue *struct {
				Key string `json:"key"`
			} `json:"inwardIssue"`
		} `json:"issuelinks"`
		FixVersions []struct {
			Name string `json:"name"`
		} `json:"fixVersions"`
		Labels    []string `json:"labels"`
		IssueType struct {
			Name string `json:"name"`
		} `json:"issuetype"`
	} `json:"fields"`
}

func (t Tracker) status(i issue) core.Status {
	name := i.Fields.Status.Name
	switch {
	case i.Fields.Status.Category.Key == "done":
		return core.StatusDone
	case strings.EqualFold(name, t.Statuses.Ready):
		if slices.Contains(i.Fields.Labels, labelHold) {
			return core.StatusDraft
		}
		return core.StatusReady
	case strings.EqualFold(name, t.Statuses.InProgress):
		return core.StatusInProgress
	case strings.EqualFold(name, t.Statuses.Review):
		return core.StatusReview
	default:
		return core.StatusDraft
	}
}

func (t Tracker) task(i issue) core.Task {
	task := core.Task{
		ID: i.Key, Title: i.Fields.Summary, Body: toMarkdown(i.Fields.Description), Status: t.status(i),
		Bug:      strings.EqualFold(i.Fields.IssueType.Name, "Bug"),
		Priority: core.PriorityRank(""), URL: strings.TrimRight(t.Client.Site, "/") + "/browse/" + i.Key,
	}
	if i.Fields.Priority != nil {
		task.Priority = core.PriorityRank(i.Fields.Priority.Name)
	}
	if i.Fields.Reporter != nil {
		task.Author = i.Fields.Reporter.AccountID
	}
	if len(i.Fields.FixVersions) > 0 {
		task.Milestone = i.Fields.FixVersions[0].Name
	}
	for _, l := range i.Fields.Links {
		if l.InwardIssue != nil && strings.EqualFold(l.Type.Inward, blockedBy) {
			task.BlockedBy = append(task.BlockedBy, l.InwardIssue.Key)
		}
	}
	return task
}

// quote는 JQL 문자열 값이다.
func quote(s string) string {
	return `"` + strings.NewReplacer(`\`, `\\`, `"`, `\"`).Replace(s) + `"`
}

// search는 JQL에 맞는 이슈를 끝 쪽까지 읽는다. 예전 /search는 없어지는 중이라 /search/jql을 쓴다.
func (t Tracker) search(ctx context.Context, jql string) ([]issue, error) {
	var all []issue
	q := url.Values{"jql": {jql}, "fields": {issueFields}, "maxResults": {fmt.Sprint(pageSize)}}
	for {
		var page struct {
			Issues        []issue `json:"issues"`
			NextPageToken string  `json:"nextPageToken"`
		}
		if err := t.Client.do(ctx, http.MethodGet, "/search/jql?"+q.Encode(), nil, &page); err != nil {
			return nil, err
		}
		all = append(all, page.Issues...)
		if page.NextPageToken == "" {
			return all, nil
		}
		q.Set("nextPageToken", page.NextPageToken)
	}
}

func (t Tracker) listByStatus(ctx context.Context, name string, want core.Status) ([]core.Task, error) {
	issues, err := t.search(ctx, fmt.Sprintf("project = %s AND status = %s ORDER BY key", quote(t.Project), quote(name)))
	if err != nil {
		return nil, err
	}
	tasks := make([]core.Task, 0, len(issues))
	for _, i := range issues {
		if task := t.task(i); task.Status == want {
			tasks = append(tasks, task)
		}
	}
	return tasks, nil
}

// ListReady는 준비 상태의 이슈다.
func (t Tracker) ListReady(ctx context.Context) ([]core.Task, error) {
	return t.listByStatus(ctx, t.Statuses.Ready, core.StatusReady)
}

// ListReview는 검토 상태의 이슈다.
func (t Tracker) ListReview(ctx context.Context) ([]core.Task, error) {
	return t.listByStatus(ctx, t.Statuses.Review, core.StatusReview)
}

// Get은 이슈 하나를 읽는다.
func (t Tracker) Get(ctx context.Context, id string) (core.Task, error) {
	var i issue
	if err := t.Client.do(ctx, http.MethodGet, "/issue/"+url.PathEscape(id)+"?fields="+issueFields, nil, &i); err != nil {
		return core.Task{}, err
	}
	return t.task(i), nil
}

// SetStatus는 그 상태로 가는 전이를 찾아 실행한다. 워크플로에 그런 전이가 없으면 오류다.
// 이미 그 상태거나 사람이 끝낸 이슈는 그대로 둔다 (재작업은 review인 일감을 다시 review로 둔다).
func (t Tracker) SetStatus(ctx context.Context, id string, s core.Status) error {
	var target string
	switch s {
	case core.StatusReady:
		target = t.Statuses.Ready
	case core.StatusInProgress:
		target = t.Statuses.InProgress
	case core.StatusReview:
		target = t.Statuses.Review
	default:
		return fmt.Errorf("이슈를 %s 상태로 바꾸는 것은 jira 일감 창구에서 지원하지 않습니다", s)
	}
	var now issue
	if err := t.Client.do(ctx, http.MethodGet, "/issue/"+url.PathEscape(id)+"?fields=status", nil, &now); err != nil {
		return err
	}
	if strings.EqualFold(now.Fields.Status.Name, target) || now.Fields.Status.Category.Key == "done" {
		return nil
	}
	path := "/issue/" + url.PathEscape(id) + "/transitions"
	var list struct {
		Transitions []struct {
			ID string `json:"id"`
			To struct {
				Name string `json:"name"`
			} `json:"to"`
		} `json:"transitions"`
	}
	if err := t.Client.do(ctx, http.MethodGet, path, nil, &list); err != nil {
		return err
	}
	var reachable []string
	for _, tr := range list.Transitions {
		if strings.EqualFold(tr.To.Name, target) {
			return t.Client.do(ctx, http.MethodPost, path, map[string]any{"transition": map[string]string{"id": tr.ID}}, nil)
		}
		reachable = append(reachable, tr.To.Name)
	}
	return fmt.Errorf("이슈 %s에서 %q 상태로 가는 전이가 없습니다 (갈 수 있는 상태: %s)", id, target, strings.Join(reachable, ", "))
}

// Comment는 이슈에 댓글을 단다.
func (t Tracker) Comment(ctx context.Context, id, body string) error {
	return t.Client.do(ctx, http.MethodPost, "/issue/"+url.PathEscape(id)+"/comment", map[string]string{"body": toWiki(body)}, nil)
}

// Create는 점검 레이블을 붙인 이슈를 만든다. 끝나지 않은 같은 제목의 점검 이슈가 있으면 만들지 않는다.
// 새 이슈의 상태는 워크플로의 첫 상태다. 그 상태가 준비 상태면 사람의 확인 없이 접수되므로 보류 레이블을 붙인다.
func (t Tracker) Create(ctx context.Context, title, body string) (string, bool, error) {
	open, err := t.search(ctx, fmt.Sprintf("project = %s AND labels = %s AND statusCategory != Done ORDER BY key", quote(t.Project), quote(labelCheck)))
	if err != nil {
		return "", false, err
	}
	for _, i := range open {
		if i.Fields.Summary == title {
			return i.Key, false, nil
		}
	}
	issueType := t.IssueType
	if issueType == "" {
		issueType = "Task"
	}
	var created struct {
		Key string `json:"key"`
	}
	err = t.Client.do(ctx, http.MethodPost, "/issue", map[string]any{"fields": map[string]any{
		"project": map[string]string{"key": t.Project}, "summary": title, "description": toWiki(body),
		"issuetype": map[string]string{"name": issueType}, "labels": []string{labelCheck},
	}}, &created)
	if err != nil {
		return "", false, err
	}
	made, err := t.Get(ctx, created.Key)
	if err != nil {
		return created.Key, true, err
	}
	if made.Status == core.StatusReady {
		hold := map[string]any{"update": map[string]any{"labels": []map[string]string{{"add": labelHold}}}}
		if err := t.Client.do(ctx, http.MethodPut, "/issue/"+url.PathEscape(created.Key), hold, nil); err != nil {
			return created.Key, true, fmt.Errorf("준비 상태로 만들어진 이슈 %s에 %s 레이블을 붙이지 못했습니다: %w", created.Key, labelHold, err)
		}
	}
	return created.Key, true, nil
}
