// Package localmd는 네트워크 없이 로컬 마크다운 파일로 일감·결과물·기억 역할을 채운다.
package localmd

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"time"

	"gopkg.in/yaml.v3"

	"software-factory/internal/core"
)

// 일감 파일 <Dir>/<ID>.md 의 머리말.
type frontmatter struct {
	Title     string   `yaml:"title"`
	Status    string   `yaml:"status"`
	Priority  string   `yaml:"priority,omitempty"`
	Milestone string   `yaml:"milestone,omitempty"`
	BlockedBy []string `yaml:"blocked_by,omitempty"`
	Kind      string   `yaml:"kind,omitempty"` // bug면 결함을 고치는 일감
}

const (
	fence   = "---\n"
	kindBug = "bug"
)

// splitFrontmatter는 파일을 머리말(YAML)과 본문으로 나눈다.
func splitFrontmatter(raw []byte) (head, body []byte, err error) {
	if !bytes.HasPrefix(raw, []byte(fence)) {
		return nil, nil, errors.New("머리말(---)로 시작하지 않습니다")
	}
	rest := raw[len(fence):]
	end := bytes.Index(rest, []byte("\n"+fence))
	if end < 0 {
		return nil, nil, errors.New("머리말이 닫히지 않았습니다")
	}
	return rest[:end+1], rest[end+1+len(fence):], nil
}

// Tracker는 폴더의 md 파일을 일감으로 쓴다. 파일 이름(확장자 제외)이 일감 ID다.
type Tracker struct {
	Dir string
	Now func() time.Time
}

func (t Tracker) path(id string) (string, error) {
	if id == "" || id != filepath.Base(id) || strings.HasPrefix(id, ".") {
		return "", fmt.Errorf("일감 ID %q가 올바르지 않습니다", id)
	}
	return filepath.Join(t.Dir, id+".md"), nil
}

func (t Tracker) read(id string) (frontmatter, []byte, error) {
	var fm frontmatter
	path, err := t.path(id)
	if err != nil {
		return fm, nil, err
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		return fm, nil, err
	}
	head, body, err := splitFrontmatter(raw)
	if err != nil {
		return fm, nil, fmt.Errorf("%s: %w", path, err)
	}
	dec := yaml.NewDecoder(bytes.NewReader(head))
	dec.KnownFields(true)
	if err := dec.Decode(&fm); err != nil {
		return fm, nil, fmt.Errorf("%s: %w", path, err)
	}
	return fm, body, nil
}

func (t Tracker) write(id string, fm frontmatter, body []byte) error {
	path, err := t.path(id)
	if err != nil {
		return err
	}
	head, err := yaml.Marshal(fm)
	if err != nil {
		return err
	}
	out := append([]byte(fence), head...)
	out = append(out, fence...)
	return os.WriteFile(path, append(out, body...), 0o644)
}

// Get은 일감 하나를 읽는다. status가 비어 있으면 ready로 본다.
func (t Tracker) Get(_ context.Context, id string) (core.Task, error) {
	fm, body, err := t.read(id)
	if err != nil {
		return core.Task{}, err
	}
	status := core.Status(fm.Status)
	switch status {
	case "":
		status = core.StatusReady
	case core.StatusDraft, core.StatusReady, core.StatusInProgress, core.StatusReview, core.StatusDone:
	default:
		return core.Task{}, fmt.Errorf("일감 %s의 status %q를 모릅니다", id, fm.Status)
	}
	path, _ := t.path(id)
	return core.Task{
		ID: id, Title: fm.Title, Body: string(body), Status: status,
		Priority: core.PriorityRank(fm.Priority), Milestone: fm.Milestone, Bug: fm.Kind == kindBug,
		BlockedBy: fm.BlockedBy, URL: path,
	}, nil
}

// ListReady는 status가 ready인 일감을 ID 순으로 돌려준다.
func (t Tracker) ListReady(ctx context.Context) ([]core.Task, error) {
	return t.list(ctx, func(task core.Task) bool { return task.Status == core.StatusReady })
}

// ListReview는 status가 review인 일감을 ID 순으로 돌려준다.
func (t Tracker) ListReview(ctx context.Context) ([]core.Task, error) {
	return t.list(ctx, func(task core.Task) bool { return task.Status == core.StatusReview })
}

const createdPrefix = "CHK-"

// Create는 draft 일감 파일 CHK-<번호>.md를 만든다. 끝나지 않은 일감 중 제목이 같은 것이 있으면 만들지 않는다.
func (t Tracker) Create(ctx context.Context, title, body string) (string, bool, error) {
	all, err := t.list(ctx, func(core.Task) bool { return true })
	if err != nil {
		return "", false, err
	}
	next := 1
	for _, task := range all {
		if task.Title == title && task.Status != core.StatusDone {
			return task.ID, false, nil
		}
		if n, err := strconv.Atoi(strings.TrimPrefix(task.ID, createdPrefix)); err == nil && n >= next {
			next = n + 1
		}
	}
	id := createdPrefix + strconv.Itoa(next)
	fm := frontmatter{Title: title, Status: string(core.StatusDraft)}
	return id, true, t.write(id, fm, []byte(strings.TrimSpace(body)+"\n"))
}

func (t Tracker) list(ctx context.Context, keep func(core.Task) bool) ([]core.Task, error) {
	entries, err := os.ReadDir(t.Dir)
	if err != nil {
		return nil, err
	}
	var tasks []core.Task
	for _, e := range entries {
		name := e.Name()
		if e.IsDir() || !strings.HasSuffix(name, ".md") || strings.HasPrefix(name, ".") {
			continue
		}
		task, err := t.Get(ctx, strings.TrimSuffix(name, ".md"))
		if err != nil {
			return nil, err
		}
		if keep(task) {
			tasks = append(tasks, task)
		}
	}
	sort.Slice(tasks, func(i, j int) bool { return tasks[i].ID < tasks[j].ID })
	return tasks, nil
}

// SetStatus는 머리말의 status를 바꾼다.
func (t Tracker) SetStatus(_ context.Context, id string, s core.Status) error {
	fm, body, err := t.read(id)
	if err != nil {
		return err
	}
	fm.Status = string(s)
	return t.write(id, fm, body)
}

// Comment는 본문 끝에 코멘트 절을 덧붙인다.
func (t Tracker) Comment(_ context.Context, id, text string) error {
	fm, body, err := t.read(id)
	if err != nil {
		return err
	}
	note := fmt.Sprintf("\n## 코멘트 %s\n\n%s\n", t.Now().Format("2006-01-02 15:04"), strings.TrimSpace(text))
	body = append(bytes.TrimRight(body, "\n"), '\n')
	return t.write(id, fm, append(body, note...))
}

// Publisher는 검토 요청을 <Dir>/<일감 ID>.md 파일로 남긴다. 브랜치는 이미 원격에 올라가 있다.
type Publisher struct {
	Dir string
}

// Open은 검토 요청 기록을 쓰고 그 경로를 돌려준다. 같은 일감이면 덮어쓴다.
func (p Publisher) Open(_ context.Context, cr core.ChangeRequest) (string, error) {
	if cr.TaskID == "" || cr.TaskID != filepath.Base(cr.TaskID) {
		return "", fmt.Errorf("일감 ID %q가 올바르지 않습니다", cr.TaskID)
	}
	if err := os.MkdirAll(p.Dir, 0o755); err != nil {
		return "", err
	}
	path := filepath.Join(p.Dir, cr.TaskID+".md")
	text := fmt.Sprintf("# %s\n\n- 일감: %s\n- 브랜치: %s → %s\n", cr.Title, cr.TaskID, cr.Branch, cr.Base)
	if cr.Milestone != "" {
		text += "- 마일스톤: " + cr.Milestone + "\n"
	}
	text += "\n" + cr.Body + "\n"
	return path, os.WriteFile(path, []byte(text), 0o644)
}

// ChangesRequested는 <Dir>/<일감 ID>.review.md 파일을 사람의 수정 요청으로 읽는다.
// 파일이 since 뒤에 고쳐졌을 때만 돌려준다.
func (p Publisher) ChangesRequested(_ context.Context, taskID, _ string, since time.Time) ([]core.Feedback, error) {
	if taskID == "" || taskID != filepath.Base(taskID) {
		return nil, fmt.Errorf("일감 ID %q가 올바르지 않습니다", taskID)
	}
	path := filepath.Join(p.Dir, taskID+".review.md")
	info, err := os.Stat(path)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil || !info.ModTime().After(since) {
		return nil, err
	}
	raw, err := os.ReadFile(path)
	if err != nil || strings.TrimSpace(string(raw)) == "" {
		return nil, err
	}
	return []core.Feedback{{Author: "local", Body: strings.TrimSpace(string(raw))}}, nil
}
