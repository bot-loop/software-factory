package main

import (
	"bytes"
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"
	"unicode/utf8"

	"software-factory/internal/core"
	"software-factory/internal/journal"
	"software-factory/internal/localmd"
)

const extractToken = "tok-extract-secret"

// fakePR은 가짜 GitHub의 PR 하나다. review가 비어 있지 않으면 수정 요청 리뷰가 하나 있다.
type fakePR struct {
	number int
	state  string
	merged bool
	url    string // 비면 https 주소
	review string // JSON 문자열의 안쪽
}

type extractFixture struct {
	t        *testing.T
	dir, cfg string
	prs      map[string]fakePR // 일감 ID → PR
}

type toFake struct {
	to   *url.URL
	next http.RoundTripper
}

func (f toFake) RoundTrip(r *http.Request) (*http.Response, error) {
	if r.URL.Host == "api.github.com" {
		r = r.Clone(r.Context())
		r.URL.Scheme, r.URL.Host, r.Host = f.to.Scheme, f.to.Host, f.to.Host
	}
	return f.next.RoundTrip(r)
}

// newExtractFixture는 로컬 md 일감, 진짜 저널, github 결과물 창구를 쓰는 프로젝트다. api.github.com 호출은 가짜 서버가 받는다.
func newExtractFixture(t *testing.T, repoURL string) *extractFixture {
	t.Helper()
	f := &extractFixture{t: t, dir: t.TempDir(), prs: map[string]fakePR{}}
	t.Setenv(tokenEnv, extractToken)
	srv := httptest.NewServer(http.HandlerFunc(f.serve))
	t.Cleanup(srv.Close)
	to, err := url.Parse(srv.URL)
	if err != nil {
		t.Fatal(err)
	}
	old := http.DefaultTransport
	http.DefaultTransport = toFake{to: to, next: old}
	t.Cleanup(func() { http.DefaultTransport = old })
	f.cfg = writeFile(t, filepath.Join(f.dir, "factory.yaml"), "repo: {url: \""+repoURL+"\", base: main}\n"+
		"tracker: {kind: localmd, dir: tasks, owner: o, repo: r}\npublisher: {kind: github, reviewers: [example-reviewer]}\n"+
		"notifier: {kind: log}\nsandbox: {kind: host}\nagent: {command: [\"true\"]}\nmemory: {dir: memory}\n")
	return f
}

func (f *extractFixture) serve(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		f.t.Errorf("읽기가 아닌 호출: %s %s", r.Method, r.URL)
	}
	path := strings.TrimPrefix(r.URL.Path, "/repos/o/r")
	reply := "[]"
	for task, pr := range f.prs {
		address := pr.url
		if address == "" {
			address = "https://github.com/o/r/pull/" + strconv.Itoa(pr.number)
		}
		switch {
		case path == "/pulls" && r.URL.Query().Get("head") == "o:factory/"+task:
			merged := "null"
			if pr.merged {
				merged = `"2026-12-02T00:00:00Z"`
			}
			reply = `[{"number":` + strconv.Itoa(pr.number) + `,"state":"` + pr.state + `","merged_at":` + merged + `,"html_url":"` + address + `"}]`
		case path == "/pulls/"+strconv.Itoa(pr.number)+"/reviews" && pr.review != "":
			reply = `[{"id":1,"state":"CHANGES_REQUESTED","body":"` + pr.review + `","submitted_at":"2026-12-01T00:00:00Z","user":{"login":"example-reviewer"}}]`
		}
	}
	_, _ = io.WriteString(w, reply)
}

// publish는 일감이 base에서 올라간 실행을 저널에 적고 그 일감의 PR을 둔다.
func (f *extractFixture) publish(task, base string, pr fakePR) {
	f.t.Helper()
	if err := os.MkdirAll(filepath.Join(f.dir, ".factory"), 0o755); err != nil {
		f.t.Fatal(err)
	}
	j, err := journal.Open(filepath.Join(f.dir, ".factory", "journal.db"))
	if err != nil {
		f.t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	run, err := j.Start(task, "제목", false, time.Now())
	if err != nil {
		f.t.Fatal(err)
	}
	if err := j.BaseSHA(run, base); err != nil {
		f.t.Fatal(err)
	}
	if err := j.Finish(run, core.OutcomePublished, 1, "", "", time.Now()); err != nil {
		f.t.Fatal(err)
	}
	f.prs[task] = pr
}

func (f *extractFixture) task(id, head, body string) {
	f.t.Helper()
	writeFile(f.t, filepath.Join(f.dir, "tasks", id+".md"), "---\n"+head+"status: review\n---\n"+body)
}

func (f *extractFixture) extract(args ...string) (string, error) {
	f.t.Helper()
	var out bytes.Buffer
	err := replayCmd(context.Background(), f.cfg, append([]string{"extract", "-out", filepath.Join(f.dir, "drafts")}, args...), &out)
	return out.String(), err
}

func (f *extractFixture) read(name string) string {
	f.t.Helper()
	raw, err := os.ReadFile(filepath.Join(f.dir, "drafts", name))
	if err != nil {
		f.t.Fatal(err)
	}
	return string(raw)
}

func (f *extractFixture) drafts() []string {
	f.t.Helper()
	entries, err := os.ReadDir(filepath.Join(f.dir, "drafts"))
	if err != nil && !os.IsNotExist(err) {
		f.t.Fatal(err)
	}
	var names []string
	for _, e := range entries {
		names = append(names, e.Name())
	}
	return names
}

var closedPR = fakePR{number: 12, state: "closed", review: "빈 입력을 처리하지 않습니다"}

func TestReplayExtract_LeavesHoldoutEmpty(t *testing.T) {
	f := newExtractFixture(t, "https://github.com/o/r.git")
	f.publish("T-1", "3f2a9c1", closedPR)
	f.task("T-1", "title: 로그인 안내\nkind: bug\n", "## 완료 조건\n\n- 안내가 나온다\n")
	out, err := f.extract()
	if err != nil || out != "초안\tpr-12\tT-1\n" {
		t.Fatalf("%v\n%s", err, out)
	}
	want := draftHead + "draft: true\nsource: https://github.com/o/r/pull/12\nrepo: https://github.com/o/r.git\n" +
		"base_sha: 3f2a9c1\nexpect: published\nsplit: dev\nholdout: []\n"
	if got := f.read("pr-12/case.yaml"); got != want {
		t.Errorf("case.yaml:\n%s", got)
	}
	if got := f.read("pr-12/task.md"); got != "---\ntitle: 로그인 안내\nstatus: draft\nkind: bug\n---\n## 완료 조건\n\n- 안내가 나온다\n\n" {
		t.Errorf("task.md:\n%q", got)
	}
	if got := f.read("pr-12/review.md"); got != reviewHead+"\n## 리뷰\n\n빈 입력을 처리하지 않습니다\n" {
		t.Errorf("review.md:\n%q", got)
	}
	var notes bytes.Buffer
	cases, err := replayLoadCases(filepath.Join(f.dir, "drafts"), &notes)
	if err != nil || len(cases) != 1 || !cases[0].Draft || notes.Len() != 0 {
		t.Errorf("초안을 읽은 결과: %+v, %v, %q", cases, err, notes.String())
	}
}

func TestReplayExtract_PicksOnlyRejected(t *testing.T) {
	f := newExtractFixture(t, "https://github.com/o/r.git")
	for task, pr := range map[string]fakePR{
		"closed-silent": {number: 1, state: "closed"},
		"open-asked":    {number: 2, state: "open", review: "고쳐 주세요"},
		"merged-asked":  {number: 3, state: "closed", merged: true, review: "고쳐 주세요"},
		"open-silent":   {number: 4, state: "open"},
		"merged-silent": {number: 5, state: "closed", merged: true},
	} {
		f.publish(task, "abc", pr)
		f.task(task, "title: 일감\n", "본문\n")
	}
	f.publish("no-pr", "abc", fakePR{})
	delete(f.prs, "no-pr")
	f.publish("old", "", fakePR{number: 6, state: "closed"})
	out, err := f.extract()
	if err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	if got := strings.Join(f.drafts(), ","); got != "pr-1,pr-2,pr-3" {
		t.Errorf("초안 = %s\n%s", got, out)
	}
	if !strings.Contains(out, "건너뜀\told\tbase_sha 없음\n") || strings.Contains(out, "no-pr") {
		t.Errorf("출력:\n%s", out)
	}
}

func TestReplayExtract_NothingToExtract(t *testing.T) {
	f := newExtractFixture(t, "https://github.com/o/r.git")
	f.publish("T-1", "abc", fakePR{number: 4, state: "open"})
	out, err := f.extract()
	if err != nil || out != "꺼낼 PR이 없습니다\n" || len(f.drafts()) != 0 {
		t.Errorf("%v, %v\n%s", err, f.drafts(), out)
	}
	// 그 뒤에 시작한 실행이 없으면 PR을 읽지 않는다.
	f.prs["T-1"] = closedPR
	out, err = f.extract("-since", time.Now().AddDate(0, 0, 1).Format(time.DateOnly))
	if err != nil || out != "꺼낼 PR이 없습니다\n" {
		t.Errorf("-since: %v\n%s", err, out)
	}
}

func TestReplayExtract_KeepsEditedDraft(t *testing.T) {
	f := newExtractFixture(t, "https://github.com/o/r.git")
	f.publish("T-1", "abc", closedPR)
	f.task("T-1", "title: 일감\n", "본문\n")
	if out, err := f.extract(); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	edited := "repo: r\nbase_sha: abc\nholdout: [go test ./...]\n"
	writeFile(t, filepath.Join(f.dir, "drafts", "pr-12", "case.yaml"), edited)
	out, err := f.extract()
	if err != nil || out != "이미 있음\tpr-12\n" || f.read("pr-12/case.yaml") != edited {
		t.Errorf("%v\n%s\n%s", err, out, f.read("pr-12/case.yaml"))
	}
}

func TestReplayExtract_TitleCannotInjectFrontmatter(t *testing.T) {
	f := newExtractFixture(t, "https://github.com/o/r.git")
	f.publish("T-1", "abc", closedPR)
	f.task("T-1", `title: "제목\n---\nstatus: ready\nkind: bug"`+"\n", "본문\n")
	if out, err := f.extract(); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	task, err := localmd.Tracker{Dir: filepath.Join(f.dir, "drafts", "pr-12")}.Get(context.Background(), "task")
	if err != nil || task.Title != "제목\n---\nstatus: ready\nkind: bug" || task.Status != core.StatusDraft || task.Bug || task.Body != "본문\n\n" {
		t.Errorf("%+v, %v\n%s", task, err, f.read("pr-12/task.md"))
	}
}

func TestReplayExtract_SanitizesAndRedacts(t *testing.T) {
	f := newExtractFixture(t, "https://github.com/o/r.git")
	f.publish("T-1", "abc", fakePR{number: 12, state: "closed",
		review: `리뷰<!-- 숨긴 리뷰 -->\u200b ` + extractToken + " " + strings.Repeat("가", 30000)})
	f.task("T-1", "title: 제목<!-- 숨긴 제목 --> "+extractToken+"\n", "본문<!-- 숨긴 본문 --> "+extractToken+"\n")
	if out, err := f.extract(); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	for _, name := range []string{"pr-12/task.md", "pr-12/review.md"} {
		got := f.read(name)
		for _, bad := range []string{"숨긴", "\u200b", extractToken} {
			if strings.Contains(got, bad) {
				t.Errorf("%s에 %q가 남았습니다", name, bad)
			}
		}
		if !strings.Contains(got, "***") {
			t.Errorf("%s에 가린 자리가 없습니다", name)
		}
	}
	review := f.read("pr-12/review.md")
	if len(review) > reviewMaxBytes || len(review) < reviewMaxBytes-utf8.UTFMax || !strings.HasSuffix(review, reviewCut) || !utf8.ValidString(review) {
		t.Errorf("review.md 길이 %d, 끝 %q", len(review), review[len(review)-20:])
	}
}

func TestReplayExtract_StripsURLCredentials(t *testing.T) {
	f := newExtractFixture(t, "https://someone:hunter2pass@github.com/o/r.git")
	f.publish("T-1", "abc", closedPR)
	f.task("T-1", "title: 일감\n", "본문\n")
	if out, err := f.extract(); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	got := f.read("pr-12/case.yaml")
	if !strings.Contains(got, "repo: https://github.com/o/r.git\n") || strings.Contains(got, "hunter2pass") || strings.Contains(got, "someone") {
		t.Errorf("case.yaml:\n%s", got)
	}
	if _, err := stripCredentials("https://a:bad%zzpass@host/x"); err == nil || strings.Contains(err.Error(), "bad") {
		t.Errorf("읽지 못하는 주소: %v", err)
	}
}

func TestReplayExtract_ReportsFailureAndContinues(t *testing.T) {
	f := newExtractFixture(t, "https://github.com/o/r.git")
	f.publish("no-file", "abc", fakePR{number: 1, state: "closed"})
	f.publish("plain-url", "abc", fakePR{number: 2, state: "closed", url: "javascript:alert(1)"})
	f.task("plain-url", "title: 일감\n", "본문\n")
	f.publish("ok", "abc", fakePR{number: 3, state: "closed"})
	f.task("ok", "title: 일감\n", "본문\n")
	out, err := f.extract()
	if err == nil || !strings.Contains(err.Error(), "2개") {
		t.Errorf("오류 = %v", err)
	}
	if !strings.Contains(out, "실패\tno-file\t") || !strings.Contains(out, "실패\tplain-url\t") {
		t.Errorf("출력:\n%s", out)
	}
	if got := strings.Join(f.drafts(), ","); got != "pr-3" {
		t.Errorf("초안 = %s", got)
	}
}

// PR 번호로 초안 폴더 이름을 지으므로 1보다 작은 번호는 쓰지 않는다.
func TestReplayExtract_RejectsZeroPRNumber(t *testing.T) {
	f := newExtractFixture(t, "https://github.com/o/r.git")
	f.publish("T-1", "abc", fakePR{number: 0, state: "closed"})
	f.task("T-1", "title: 일감\n", "본문\n")
	out, err := f.extract()
	if err == nil || !strings.Contains(out, "PR 번호 0가 올바르지") {
		t.Errorf("%v\n%s", err, out)
	}
	if got := f.drafts(); len(got) != 0 {
		t.Errorf("초안 = %v", got)
	}
}

func TestReplayExtract_RejectsBeforeReading(t *testing.T) {
	f := newExtractFixture(t, "https://github.com/o/r.git")
	// memory.dir은 아직 없어도 그 안에는 쓰지 않는다.
	if _, err := f.extract("-out", filepath.Join(f.dir, "memory", "drafts")); err == nil || !strings.Contains(err.Error(), "에이전트가 읽는") {
		t.Errorf("memory.dir 안: %v", err)
	}
	if _, err := os.Stat(filepath.Join(f.dir, "memory")); !os.IsNotExist(err) {
		t.Errorf("memory.dir을 만들었습니다: %v", err)
	}
	// 대소문자만 다른 표기는 memory.dir이 만들어지면 그 안이 될 수 있다.
	if _, err := f.extract("-out", filepath.Join(f.dir, "Memory", "drafts")); err == nil || !strings.Contains(err.Error(), "에이전트가 읽는") {
		t.Errorf("대소문자만 다른 memory.dir 안: %v", err)
	}
	if _, err := os.Stat(filepath.Join(f.dir, "Memory")); !os.IsNotExist(err) {
		t.Errorf("Memory를 만들었습니다: %v", err)
	}
	target := t.TempDir()
	local := newExtractFixture(t, target)
	link := filepath.Join(local.dir, "link")
	if err := os.Symlink(target, link); err != nil {
		t.Fatal(err)
	}
	if _, err := local.extract("-out", filepath.Join(link, "drafts")); err == nil || !strings.Contains(err.Error(), "에이전트가 읽는") {
		t.Errorf("대상 레포 안: %v", err)
	}
	writeFile(t, f.cfg, "repo: {url: r, base: main}\npublisher: {kind: local}\n")
	if _, err := f.extract(); err == nil || !strings.Contains(err.Error(), "github여야") {
		t.Errorf("로컬 결과물 창구: %v", err)
	}
}

// memory.dir이 아직 없는 폴더를 가리키는 링크면 그 폴더를 직접 적은 -out도 거절한다.
func TestReplayExtract_RejectsDanglingMemoryTarget(t *testing.T) {
	f := newExtractFixture(t, "https://github.com/o/r")
	target := filepath.Join(f.dir, "wiki")
	if err := os.Symlink(target, filepath.Join(f.dir, "memory")); err != nil {
		t.Fatal(err)
	}
	if _, err := f.extract("-out", filepath.Join(target, "drafts")); err == nil || !strings.Contains(err.Error(), "에이전트가 읽는") {
		t.Errorf("memory.dir이 가리키는 폴더 안: %v", err)
	}
	if _, err := os.Lstat(target); !os.IsNotExist(err) {
		t.Errorf("memory.dir이 가리키는 폴더를 만들었습니다: %v", err)
	}
}
