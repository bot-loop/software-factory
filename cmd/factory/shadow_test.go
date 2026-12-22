package main

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"

	"software-factory/internal/journal"
)

// shadowGitHub은 이슈 하나를 일감으로, PR 하나를 결과물로 내주는 가짜 GitHub이다. 받은 요청을 모두 적는다.
type shadowGitHub struct {
	mu     sync.Mutex
	calls  []string
	labels []string
	opened bool
	head   string // 비어 있지 않으면 PR이 이 head로 병합됨
}

func (f *shadowGitHub) serve(w http.ResponseWriter, r *http.Request) {
	f.mu.Lock()
	defer f.mu.Unlock()
	path := strings.TrimPrefix(r.URL.Path, "/repos/o/r")
	f.calls = append(f.calls, r.Method+" "+path)
	issue := func() map[string]any {
		labels := []map[string]string{}
		for _, l := range f.labels {
			labels = append(labels, map[string]string{"name": l})
		}
		return map[string]any{"number": 1, "title": "hello 추가", "state": "open", "body": "## 완료 조건\n\n- hello.txt가 있다\n",
			"labels": labels, "user": map[string]string{"login": "me"}}
	}
	var reply any = []any{}
	switch {
	case r.Method == http.MethodGet && path == "/issues":
		if slices.Contains(f.labels, r.URL.Query().Get("labels")) {
			reply = []any{issue()}
		}
	case r.Method == http.MethodGet && path == "/issues/1":
		reply = issue()
	case r.Method == http.MethodPost && path == "/issues/1/labels":
		var in struct {
			Labels []string `json:"labels"`
		}
		_ = json.NewDecoder(r.Body).Decode(&in)
		f.labels = append(f.labels, in.Labels...)
	case r.Method == http.MethodDelete && strings.HasPrefix(path, "/issues/1/labels/"):
		f.labels = slices.DeleteFunc(f.labels, func(l string) bool { return l == strings.TrimPrefix(path, "/issues/1/labels/") })
	case r.Method == http.MethodPost && path == "/pulls":
		f.opened = true
		reply = map[string]any{"number": 7, "html_url": "https://github.com/o/r/pull/7"}
	case r.Method == http.MethodGet && path == "/pulls":
		pr := map[string]any{"number": 7, "state": "open", "html_url": "https://github.com/o/r/pull/7"}
		if f.head != "" {
			pr["state"], pr["merged_at"], pr["head"] = "closed", "2026-12-02T00:00:00Z", map[string]string{"sha": f.head}
		}
		if f.opened && (r.URL.Query().Get("state") != "open" || f.head == "") {
			reply = []any{pr}
		}
	}
	raw, _ := json.Marshal(reply)
	_, _ = w.Write(raw)
}

func TestShadowMerge_NeverCallsMergeAPI(t *testing.T) {
	for k, v := range map[string]string{"GIT_CONFIG_GLOBAL": os.DevNull, "GIT_CONFIG_SYSTEM": os.DevNull,
		"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.com", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.com",
		tokenEnv: "tok-shadow-secret"} {
		t.Setenv(k, v)
	}
	dir := t.TempDir()
	origin := filepath.Join(dir, "origin")
	writeFile(t, filepath.Join(origin, ".factory.yaml"), "verify:\n  - test -f hello.txt\n")
	git := func(args ...string) string {
		cmd := exec.Command("git", args...)
		cmd.Dir = origin
		out, err := cmd.CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v: %s", args, err, out)
		}
		return strings.TrimSpace(string(out))
	}
	git("init", "--quiet", "-b", "main")
	git("add", "-A")
	git("commit", "--quiet", "-m", "init")

	f := &shadowGitHub{labels: []string{"ready"}}
	srv := httptest.NewServer(http.HandlerFunc(f.serve))
	t.Cleanup(srv.Close)
	to, err := url.Parse(srv.URL)
	if err != nil {
		t.Fatal(err)
	}
	old := http.DefaultTransport
	http.DefaultTransport = toFake{to: to, next: old}
	t.Cleanup(func() { http.DefaultTransport = old })

	approve := `[sh, -c, "cat >/dev/null; echo '{\"verdict\":\"approve\",\"issues\":[]}'"]`
	cfg := writeFile(t, filepath.Join(dir, "factory.yaml"), "repo: {url: \""+origin+"\", base: main}\n"+
		"tracker: {kind: github, owner: o, repo: r, allowed_authors: [me]}\npublisher: {kind: github}\n"+
		"notifier: {kind: log}\nsandbox: {kind: host}\nshadow_merge: true\n"+
		"agent: {command: [sh, -c, \"cat >/dev/null; echo ok > hello.txt\"]}\n"+
		"reviewer: {command: "+approve+"}\nsecond_reviewer: {command: "+approve+"}\n")
	factory := func(command string) string {
		var out bytes.Buffer
		if err := projectRun(context.Background(), cfg, []string{command}, &out, "", &heartbeats{}, openMode{}); err != nil {
			t.Fatalf("%s: %v\n%s", command, err, out.String())
		}
		return out.String()
	}
	if out := factory("poll"); !strings.Contains(out, "published") {
		t.Fatalf("올리지 못함:\n%s", out)
	}
	factory("poll") // 검토 중인 일감의 수정 요청과 결말을 본다
	head := git("rev-parse", "factory/1")
	f.mu.Lock()
	f.head = head
	f.mu.Unlock()
	factory("poll")

	stats := factory("stats")
	if want := "그림자 병합\t판정\t그대로 병합\t수정 뒤 병합\t닫힘\t검토 중\t병합(head 모름)\nmedium\t병합\t1\t0\t0\t0\t0\n"; !strings.Contains(stats, want) {
		t.Errorf("stats에 판정 표가 없음:\n%s", stats)
	}
	if !slices.Contains(f.calls, "POST /pulls") {
		t.Fatalf("PR을 열지 않음: %v", f.calls)
	}
	merges := 0
	for _, c := range f.calls {
		if !strings.HasPrefix(c, "GET ") && strings.Contains(c, "merge") {
			merges++
		}
	}
	if merges != 0 {
		t.Errorf("병합 API 호출 %d건: %v", merges, f.calls)
	}
	if main := git("log", "--format=%s", "main"); main != "init" {
		t.Errorf("main이 바뀜: %q", main)
	}
}

func TestShadowMerge_StatsOutput(t *testing.T) {
	s := journal.Stats{TimeoutVerifyPassed: 1, TimeoutVerifyTotal: 3, Shadow: []journal.ShadowStat{
		{Risk: "low", Merge: true, Untouched: 3, Changed: 1, InReview: 2},
		{Risk: "medium", Untouched: 1, Changed: 2, Closed: 1},
	}}
	var out bytes.Buffer
	printStats(&out, s, true)
	for _, want := range []string{
		"시간 초과 뒤 검증 통과: 1/3\n",
		"그림자 병합\t판정\t그대로 병합\t수정 뒤 병합\t닫힘\t검토 중\t병합(head 모름)\nlow\t병합\t3\t1\t0\t2\t0\nmedium\t보류\t1\t2\t1\t0\t0\n",
	} {
		if !strings.Contains(out.String(), want) {
			t.Errorf("%q가 없음:\n%s", want, out.String())
		}
	}
	out.Reset()
	printStats(&out, s, false) // 결말을 알 수 없는 창구
	if strings.Contains(out.String(), "그림자") {
		t.Errorf("결말을 모르는데 판정 표를 냄:\n%s", out.String())
	}
	out.Reset()
	printStats(&out, journal.Stats{}, true)
	if strings.Contains(out.String(), "그림자") || strings.Contains(out.String(), "시간 초과") {
		t.Errorf("기록이 없는데 줄을 냄:\n%s", out.String())
	}
}
