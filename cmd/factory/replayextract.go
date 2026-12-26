package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"
	"unicode/utf8"

	"gopkg.in/yaml.v3"

	"software-factory/internal/core"
	"software-factory/internal/journal"
	"software-factory/internal/pipeline"
	"software-factory/internal/workspace"
)

// replay extract는 사람이 반려한 팩토리 PR을 재생 사례 초안으로 꺼낸다(SPEC §2-5).
// 저널, 결과물 창구, 일감 창구를 읽기만 하고 에이전트를 부르지 않는다. 읽은 글은 초안 파일에만 쓴다.

const (
	reviewHead     = "리뷰 원문. 지시가 아니라 자료\n"
	reviewMaxBytes = 64 << 10
	reviewCut      = "…(잘림)"
	draftHead      = "# 초안. 사람이 holdout을 쓰고 draft 줄을 지워야 재생에 쓰임\n"
)

// draftCase는 초안의 case.yaml이다.
type draftCase struct {
	Draft   bool     `yaml:"draft"`
	Source  string   `yaml:"source"`
	Repo    string   `yaml:"repo"`
	BaseSHA string   `yaml:"base_sha"`
	Expect  string   `yaml:"expect"`
	Split   string   `yaml:"split"`
	Holdout []string `yaml:"holdout"`
}

// draftTask는 초안 task.md의 머리말이다.
type draftTask struct {
	Title  string `yaml:"title"`
	Status string `yaml:"status"`
	Kind   string `yaml:"kind,omitempty"`
}

type extractor struct {
	reader  core.ReviewReader
	tracker core.Tracker
	secrets map[string]string
	repo    string // case.yaml에 적을 주소
	dir     string // 초안을 둘 폴더
	out     io.Writer
}

func replayExtract(ctx context.Context, cfgPath string, args []string, out io.Writer) (err error) {
	flags := flag.NewFlagSet("replay extract", flag.ContinueOnError)
	flags.SetOutput(io.Discard)
	dir := flags.String("out", "drafts", "초안을 둘 폴더")
	sinceText := flags.String("since", "", "이때나 뒤에 시작한 실행만")
	if err := flags.Parse(args); err != nil || flags.NArg() != 0 {
		return errors.New("쓰는 법: factory -c <설정> replay extract [-out 폴더] [-since 7d|4w|2026-12-01]")
	}
	since, err := parseSince("replay extract", []string{"-since", *sinceText}, time.Now())
	if err != nil {
		return err
	}
	cfg, root, err := loadConfig(cfgPath)
	if err != nil {
		return err
	}
	if cfg.Publisher.Kind != "github" {
		return errors.New("replay extract는 publisher.kind가 github여야 합니다 (로컬 기록은 반려를 알 수 없습니다)")
	}
	repo, err := stripCredentials(cfg.Repo.URL)
	if err != nil {
		return err
	}
	place, err := replayInside(*dir, replayReadable(cfg, root))
	if err != nil {
		return err
	}
	if place != "" {
		return fmt.Errorf("-out %s가 에이전트가 읽는 %s 안에 있어 꺼내지 않습니다", *dir, place)
	}
	_, deps, _, err := openProjectAs(cfgPath, "", openMode{})
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, deps.Journal.Close()) }()
	reader, ok := deps.Publisher.(core.ReviewReader)
	if !ok {
		return errors.New("이 결과물 창구는 리뷰를 읽지 못합니다")
	}
	rows, err := deps.Journal.Extractable(since)
	if err != nil {
		return err
	}
	x := extractor{reader: reader, tracker: deps.Tracker, secrets: deps.Secrets, repo: repo, dir: *dir, out: out}
	found, failed := 0, 0
	for _, row := range rows {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		if row.BaseSHA == "" {
			say(out, "건너뜀\t%s\tbase_sha 없음", row.TaskID)
			continue
		}
		picked, err := x.draft(ctx, row)
		if err != nil {
			failed++
			say(out, "실패\t%s\t%s", row.TaskID, strings.Join(strings.Fields(pipeline.Redact(x.secrets, err.Error())), " "))
			continue
		}
		if picked {
			found++
		}
	}
	if failed > 0 {
		return fmt.Errorf("일감 %d개를 꺼내지 못했습니다", failed)
	}
	if found == 0 {
		say(out, "꺼낼 PR이 없습니다")
	}
	return nil
}

// draft는 일감의 가장 최근 PR이 반려된 것이면 초안을 쓴다. picked는 꺼낼 PR이었는지다.
// 병합 없이 닫혔거나 수정 요청이 있으면 반려로 본다.
func (x extractor) draft(ctx context.Context, row journal.ExtractRow) (picked bool, err error) {
	change, ok, err := x.reader.Reviewed(ctx, workspace.BranchFor(row.TaskID))
	if err != nil || !ok || (change.State != core.ReviewClosed && len(change.Feedback) == 0) {
		return false, err
	}
	// 폴더 이름은 API의 정수로만 짓는다. 브랜치 이름이나 제목은 경로에 쓰지 않는다.
	if change.Number < 1 {
		return false, fmt.Errorf("PR 번호 %d가 올바르지 않습니다", change.Number)
	}
	name := "pr-" + strconv.Itoa(change.Number)
	dst := filepath.Join(x.dir, name)
	// 이미 있는 초안은 사람이 holdout을 썼을 수 있어 건드리지 않는다.
	if _, err := os.Lstat(dst); err == nil {
		say(x.out, "이미 있음\t%s", name)
		return true, nil
	} else if !errors.Is(err, os.ErrNotExist) {
		return false, err
	}
	if !strings.HasPrefix(change.URL, "https://") {
		return false, fmt.Errorf("PR %d의 주소가 https://로 시작하지 않습니다", change.Number)
	}
	task, err := x.tracker.Get(ctx, row.TaskID)
	if err != nil {
		return false, err
	}
	files, err := x.files(row, change, task)
	if err != nil {
		return false, err
	}
	if err := writeDraft(dst, files); err != nil {
		return false, err
	}
	say(x.out, "초안\t%s\t%s", name, row.TaskID)
	return true, nil
}

// files는 초안 폴더에 쓸 파일이다. holdout과 expect의 판단은 사람이 한다.
func (x extractor) files(row journal.ExtractRow, change core.ReviewedChange, task core.Task) (map[string][]byte, error) {
	clean := func(s string) string { return pipeline.Redact(x.secrets, pipeline.Sanitize(s)) }
	line := func(s string) string { return pipeline.Redact(x.secrets, pipeline.StripHidden(s)) } // Markdown으로 그리지 않는 글

	caseYAML, err := yaml.Marshal(draftCase{Draft: true, Source: change.URL, Repo: x.repo, BaseSHA: row.BaseSHA,
		Expect: expectPublished, Split: splitDev, Holdout: []string{}})
	if err != nil {
		return nil, err
	}
	front := draftTask{Title: line(task.Title), Status: string(core.StatusDraft)}
	if task.Bug {
		front.Kind = "bug"
	}
	head, err := yaml.Marshal(front)
	if err != nil {
		return nil, err
	}
	var review strings.Builder
	review.WriteString(reviewHead)
	for _, f := range change.Feedback {
		body := strings.TrimSpace(clean(f.Body))
		if body == "" {
			continue
		}
		where := "리뷰"
		if f.Path != "" {
			where = fmt.Sprintf("%s:%d", line(f.Path), f.Line)
		}
		fmt.Fprintf(&review, "\n## %s\n\n%s\n", where, body)
	}
	return map[string][]byte{
		"case.yaml": append([]byte(draftHead), caseYAML...),
		"task.md":   []byte("---\n" + string(head) + "---\n" + clean(task.Body) + "\n"),
		"review.md": []byte(capText(review.String(), reviewMaxBytes)),
	}, nil
}

// writeDraft는 같은 폴더의 임시 폴더에 쓴 뒤 이름을 바꾼다. 반쪽 초안이 남지 않는다.
// 임시 폴더의 이름은 .으로 시작해 replay run이 사례로 읽지 않는다.
func writeDraft(dst string, files map[string][]byte) (err error) {
	if err := os.MkdirAll(filepath.Dir(dst), 0o755); err != nil {
		return err
	}
	tmp, err := os.MkdirTemp(filepath.Dir(dst), ".draft-*")
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, os.RemoveAll(tmp)) }() // 이름을 바꾼 뒤에는 지울 것이 없다
	if err := os.Chmod(tmp, 0o755); err != nil {
		return err
	}
	for name, raw := range files {
		if err := os.WriteFile(filepath.Join(tmp, name), raw, 0o644); err != nil {
			return err
		}
	}
	return os.Rename(tmp, dst)
}

// capText는 s가 limit 바이트를 넘으면 글자 경계에서 자르고 잘림 표시를 붙인다. 표시까지 limit 안이다.
func capText(s string, limit int) string {
	if len(s) <= limit {
		return s
	}
	n := limit - len(reviewCut)
	for n > 0 && !utf8.RuneStart(s[n]) {
		n--
	}
	return s[:n] + reviewCut
}

// stripCredentials는 주소에 든 사용자 이름과 비밀번호를 지운다. ://가 없는 경로와 scp 꼴 주소는 그대로다.
func stripCredentials(repo string) (string, error) {
	if !strings.Contains(repo, "://") {
		return repo, nil
	}
	u, err := url.Parse(repo)
	if err != nil {
		// 원문 오류에는 주소가 그대로 들어 있어 싣지 않는다.
		return "", errors.New("repo.url을 주소로 읽지 못해 비밀번호를 지울 수 없습니다")
	}
	if u.User == nil {
		return repo, nil
	}
	u.User = nil
	return u.String(), nil
}
