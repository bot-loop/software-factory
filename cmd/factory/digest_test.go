package main

import (
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"software-factory/internal/journal"
)

var digestNow = time.Date(2026, 12, 9, 9, 0, 0, 0, time.UTC)

// titled는 제목이 title인 올라간 일감 하나를 저널에 적는다.
func titled(t *testing.T, title string) func(j *journal.Journal) {
	return func(j *journal.Journal) {
		t.Helper()
		run, err := j.Start("T-1", title, false, digestNow.Add(-time.Hour))
		if err != nil {
			t.Fatal(err)
		}
		if err := j.Finish(run, "published", 1, "cr://T-1", "", digestNow); err != nil {
			t.Fatal(err)
		}
	}
}

// runDigest는 dir의 프로젝트 모두에 digest를 돌리고 표준 출력, 보낸 글, 오류 글을 준다. 웹훅 주소는 DIGEST_WEBHOOK에 둔다.
func runDigest(t *testing.T, dir string, status int) (out, sent, failed, hook string) {
	t.Helper()
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(r.Body)
		if err != nil {
			t.Error(err)
		}
		sent += string(body)
		w.WriteHeader(status)
	}))
	defer server.Close()
	hook = server.URL + "/services/test-secret-path"
	t.Setenv("DIGEST_WEBHOOK", hook)
	yaml := "notifier: {kind: webhook, url_env: DIGEST_WEBHOOK, format: slack}\n"
	if err := os.WriteFile(filepath.Join(dir, "digest.yaml"), []byte(yaml), 0o644); err != nil {
		t.Fatal(err)
	}
	configs, err := filepath.Glob(filepath.Join(dir, "*", "factory.yaml"))
	if err != nil {
		t.Fatal(err)
	}
	var printed strings.Builder
	if err := digest(t.Context(), dir, configs, []string{"-since", "7d"}, &printed, digestNow); err != nil {
		failed = err.Error()
	}
	return printed.String(), sent, failed, hook
}

func withRepo(url string) string {
	return strings.Replace("sandbox:\n  kind: host\n"+validRest, "https://example.com/repo.git", url, 1)
}

// 제목에 든 늘 가리는 환경변수와 모든 프로젝트의 비밀값은 요약과 출력에 남지 않는다.
func TestDigest_HidesSecrets(t *testing.T) {
	const (
		token  = "dummy-github-token-1234"
		first  = "first-repo-password"
		second = "second-repo-password"
		agent  = "dummy-agent-secret"
		// 8바이트보다 짧아 프로젝트의 비밀값에는 없고 늘 가리는 환경변수로만 가려진다
		short = "sh-tok"
	)
	t.Setenv(tokenEnv, token)
	t.Setenv("GH_TOKEN", short)
	t.Setenv("DIGEST_AGENT_SECRET", agent)
	dir := t.TempDir()
	seedProject(t, dir, "app-a", withRepo("https://bot:"+first+"@example.com/a.git"),
		titled(t, "토큰 "+token+" 비밀 "+first+" "+second+" "+agent+" "+short))
	other := strings.Replace(withRepo("https://bot:"+second+"@example.com/b.git"), "kind: host", "kind: docker\n  image: img\n  agent_env: [DIGEST_AGENT_SECRET]", 1)
	seedProject(t, dir, "app-b", other, nil)

	out, sent, failed, hook := runDigest(t, dir, http.StatusOK)
	if failed != "" {
		t.Fatal(failed)
	}
	for _, text := range []string{out, sent} {
		if !strings.Contains(text, "- T-1 토큰 *** 비밀 *** *** *** ***") {
			t.Errorf("가린 제목이 없습니다:\n%s", text)
		}
		for _, secret := range []string{token, first, second, agent, short, hook} {
			if strings.Contains(text, secret) {
				t.Errorf("%q가 남았습니다:\n%s", secret, text)
			}
		}
	}
}

// 제목에 웹훅 주소가 들어도 요약과 출력에 남지 않고, 보내지 못한 오류에도 남지 않는다.
func TestDigest_HidesWebhookAndSendError(t *testing.T) {
	const hook = "http://127.0.0.1:1/services/test-secret-path"
	t.Setenv("DIGEST_WEBHOOK", hook)
	dir := t.TempDir()
	seedProject(t, dir, "app-a", withRepo("https://example.com/a.git"), titled(t, "주소 "+hook))
	yaml := "notifier: {kind: webhook, url_env: DIGEST_WEBHOOK, format: slack}\n"
	if err := os.WriteFile(filepath.Join(dir, "digest.yaml"), []byte(yaml), 0o644); err != nil {
		t.Fatal(err)
	}
	var out strings.Builder
	err := digest(t.Context(), dir, []string{filepath.Join(dir, "app-a", "factory.yaml")}, []string{"-since", "7d"}, &out, digestNow)
	if err == nil || !strings.Contains(err.Error(), "보내지 못했습니다") {
		t.Fatalf("오류 = %v", err)
	}
	if !strings.Contains(out.String(), "- T-1 주소 ***") {
		t.Errorf("출력:\n%s", out.String())
	}
	for _, text := range []string{out.String(), err.Error()} {
		if strings.Contains(text, "test-secret-path") {
			t.Errorf("웹훅 주소가 남았습니다:\n%s", text)
		}
	}
}

// 저널이나 창구를 열지 못한 프로젝트의 비밀값도 가리고, 그 오류 글에 든 비밀값은 글과 오류에서 가린다.
func TestDigest_HidesSecretsOfUnopenedProject(t *testing.T) {
	const (
		token    = "dummy-github-token-1234"
		password = "unopened-repo-password"
	)
	t.Setenv(tokenEnv, token)
	dir := t.TempDir()
	seedProject(t, dir, "app-a", withRepo("https://example.com/a.git"), titled(t, "비밀 "+password))
	broken := strings.Replace(withRepo("https://bot:"+password+"@example.com/b.git"), "publisher:\n  kind: local", "publisher:\n  kind: "+token, 1)
	seedProject(t, dir, "app-b", broken, nil)

	out, sent, failed, _ := runDigest(t, dir, http.StatusOK)
	for _, text := range []string{out, sent} {
		if !strings.Contains(text, "- T-1 비밀 ***") || !strings.Contains(text, "app-b: 읽지 못함 (publisher.kind") {
			t.Errorf("글:\n%s", text)
		}
	}
	if !strings.Contains(failed, `publisher.kind \"***\"`) && !strings.Contains(failed, `publisher.kind "***"`) {
		t.Errorf("오류 = %s", failed)
	}
	for _, text := range []string{out, sent, failed} {
		if strings.Contains(text, token) || strings.Contains(text, password) {
			t.Errorf("비밀값이 남았습니다:\n%s", text)
		}
	}
}

// 설정을 읽지 못한 프로젝트가 있으면 그 비밀값을 알 수 없어 제목과 주소 없이 건수와 안내만 보낸다.
func TestDigest_WithholdsEntriesWithoutSecretList(t *testing.T) {
	const password = "broken-repo-password"
	dir := t.TempDir()
	seedProject(t, dir, "app-a", withRepo("https://example.com/a.git"), titled(t, "비밀 "+password))
	seedProject(t, dir, "app-b", withRepo("https://bot:"+password+"@example.com/b.git")+"no_such_field: 1\n", nil)

	out, sent, failed, _ := runDigest(t, dir, http.StatusOK)
	if !strings.Contains(failed, "app-b") || !strings.Contains(failed, "no_such_field") {
		t.Errorf("오류 = %s", failed)
	}
	for _, text := range []string{out, sent} {
		for _, want := range []string{"app-a: 올라감 1", "app-b: 읽지 못함", "비밀값 목록을 만들지 못한"} {
			if !strings.Contains(text, want) {
				t.Errorf("%q가 없습니다:\n%s", want, text)
			}
		}
		for _, gone := range []string{password, "T-1", "cr://", "no_such_field", "== app-a"} {
			if strings.Contains(text, gone) {
				t.Errorf("%q가 남았습니다:\n%s", gone, text)
			}
		}
	}
}

// 소식도 오류도 없는 프로젝트만 있으면 안내를 만들지 않는다.
func TestDigestMessage_WithholdingNeedsAProject(t *testing.T) {
	msg, ok := digestMessage(digestNow, digestNow, []projectDigest{{name: "a", unlisted: true, err: errors.New("x")}})
	if !ok || !strings.HasSuffix(msg, "a: 읽지 못함\n\n"+withheldNote) {
		t.Errorf("글 = %q, %t", msg, ok)
	}
}
