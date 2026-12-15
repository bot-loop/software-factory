package notify

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestLog_Appends(t *testing.T) {
	path := filepath.Join(t.TempDir(), "sub", "notify.log")
	l := Log{Path: path, Now: func() time.Time { return time.Date(2026, 12, 8, 9, 0, 0, 0, time.UTC) }}
	for _, msg := range []string{"첫 알림", "둘째 알림"} {
		if err := l.Notify(context.Background(), msg); err != nil {
			t.Fatal(err)
		}
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if want := "[2026-12-08T09:00:00Z] 첫 알림\n[2026-12-08T09:00:00Z] 둘째 알림\n"; string(raw) != want {
		t.Errorf("로그 = %q", raw)
	}
}

func TestWebhook_Formats(t *testing.T) {
	var got string
	code := http.StatusOK
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		got = string(body)
		w.WriteHeader(code)
	}))
	defer srv.Close()
	ctx := context.Background()

	if err := (Webhook{URL: srv.URL, Format: FormatSlack}).Notify(ctx, "안녕"); err != nil || got != `{"text":"안녕"}` {
		t.Errorf("slack 본문 = %s, 오류 = %v", got, err)
	}
	long := strings.Repeat("가", 3000)
	if err := (Webhook{URL: srv.URL, Format: FormatDiscord}).Notify(ctx, long); err != nil {
		t.Fatal(err)
	}
	if n := len([]rune(got)); n > 2000 || !strings.HasPrefix(got, `{"content":"가`) {
		t.Errorf("discord 본문 길이 %d, 앞부분 %.20s", n, got)
	}
	if err := (Webhook{URL: srv.URL, Format: "teams"}).Notify(ctx, "x"); err == nil {
		t.Error("모르는 형식인데 오류가 없음")
	}
	code = http.StatusNotFound
	if err := (Webhook{URL: srv.URL, Format: FormatSlack}).Notify(ctx, "x"); err == nil {
		t.Error("404인데 오류가 없음")
	}
}

func TestWebhook_ErrorHidesURL(t *testing.T) {
	err := Webhook{URL: "http://127.0.0.1:1/secret-token", Format: FormatSlack}.Notify(context.Background(), "x")
	if err == nil || strings.Contains(err.Error(), "secret-token") {
		t.Errorf("오류 = %v", err)
	}
}

// Discord는 메시지 하나가 2000자까지다. 긴 글은 자르지 않고 여러 메시지로 차례로 보낸다.
// 빈 줄에서 나눠 요약의 프로젝트 묶음이 한 메시지에 남게 하고, 메시지 수 상한을 넘는 뒤쪽만 자른다.
func TestWebhook_DiscordSplitsLongMessages(t *testing.T) {
	var got []string
	fail := 0 // 이 번째 요청에 500을 돌려준다. 0이면 모두 성공
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var body struct {
			Content string `json:"content"`
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Error(err)
		}
		got = append(got, body.Content)
		if len(got) == fail {
			w.WriteHeader(http.StatusInternalServerError)
		}
	}))
	defer srv.Close()
	hook := Webhook{URL: srv.URL, Format: FormatDiscord}
	block := func(name string, lines int) string {
		list := make([]string, lines)
		for i := range list {
			list[i] = fmt.Sprintf("- %d %s", i, strings.Repeat("가", 80))
		}
		return "== " + name + "\n" + strings.Join(list, "\n")
	}

	// 짧은 글은 전처럼 한 번에 간다.
	if err := hook.Notify(t.Context(), "짧은 글"); err != nil || len(got) != 1 || got[0] != "짧은 글" {
		t.Fatalf("짧은 글 = %q, 오류 = %v", got, err)
	}

	// 묶음 셋이 한 메시지에 다 들어가지 않으면 빈 줄에서 나눈다. 이어 붙이면 원래 글이다.
	got = nil
	digest := strings.Join([]string{"[요약]\n\napp-a: 올라감 10", block("app-a", 10), block("app-b", 10), block("app-c", 10)}, "\n\n")
	if err := hook.Notify(t.Context(), digest); err != nil {
		t.Fatal(err)
	}
	if len(got) != 2 || strings.Join(got, "\n\n") != digest || !strings.HasPrefix(got[1], "== app-c\n") {
		t.Errorf("메시지 %d개, 둘째의 앞부분 %.20q", len(got), got[min(1, len(got)-1)])
	}
	for i, m := range got {
		if n := len([]rune(m)); n > discordLimit {
			t.Errorf("메시지 %d가 %d자입니다", i, n)
		}
	}

	// 빈 줄이 없는 긴 묶음은 줄에서 나누고, 한 줄이 상한보다 길면 그 줄을 끊는다.
	got = nil
	lines := block("app-a", 40) + "\n" + strings.Repeat("나", 2500)
	if err := hook.Notify(t.Context(), lines); err != nil {
		t.Fatal(err)
	}
	if len(got) != 4 || !strings.HasPrefix(got[1], "- ") || strings.Join(got[:3], "\n")+got[3] != lines {
		t.Errorf("메시지 %d개", len(got))
	}

	// 묶음 하나가 상한보다 길면 머리말 뒤의 빈 줄에서 나누지 않는다. 머리말만 든 메시지가 따로 나가지 않는다.
	got = nil
	if err := hook.Notify(t.Context(), "[요약]\n\n"+block("app-a", 30)); err != nil {
		t.Fatal(err)
	}
	if len(got) != 2 || !strings.HasPrefix(got[0], "[요약]\n\n== app-a\n- 0 ") || len([]rune(got[0])) < discordLimit/2 {
		t.Errorf("메시지 %d개, 첫 메시지 %d자", len(got), len([]rune(got[0])))
	}

	// 메시지 수 상한을 넘으면 마지막 메시지 끝에 잘렸다는 표시를 둔다.
	got = nil
	if err := hook.Notify(t.Context(), block("app-a", 300)); err != nil {
		t.Fatal(err)
	}
	if len(got) != discordMaxMessages || !strings.HasSuffix(got[len(got)-1], "…") || strings.HasSuffix(got[0], "…") {
		t.Errorf("메시지 %d개, 마지막의 끝 %q", len(got), got[len(got)-1][len(got[len(got)-1])-10:])
	}

	// 도중에 실패하면 남은 메시지를 보내지 않고 몇 번째에서 멈췄는지 알린다.
	got, fail = nil, 2
	err := hook.Notify(t.Context(), digest+"\n\n"+block("app-d", 30))
	if err == nil || len(got) != 2 || !strings.Contains(err.Error(), "2/") {
		t.Errorf("보낸 메시지 %d개, 오류 = %v", len(got), err)
	}
}

// Discord는 wait=true가 없으면 저장 실패를 204 뒤에 숨기고, allowed_mentions가 없으면 본문의 멘션을 부른다.
// 웹훅 주소에 이미 있는 질의(thread_id)는 그대로 두고 wait=true를 덧붙인다.
func TestWebhook_DiscordWaitsAndSuppressesMentions(t *testing.T) {
	var query url.Values
	var body map[string]json.RawMessage
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		query = r.URL.Query()
		body = nil
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Error(err)
		}
		_, _ = io.WriteString(w, `{"id":"1"}`)
	}))
	defer srv.Close()

	for _, hookURL := range []string{srv.URL, srv.URL + "/?thread_id=42"} {
		if err := (Webhook{URL: hookURL, Format: FormatDiscord}).Notify(t.Context(), "@everyone 실패 <b>&"); err != nil {
			t.Fatal(err)
		}
		if query.Get("wait") != "true" {
			t.Errorf("%s: 질의 = %q", hookURL, query.Encode())
		}
		if strings.Contains(hookURL, "thread_id") && query.Get("thread_id") != "42" {
			t.Errorf("%s: thread_id가 사라짐, 질의 = %q", hookURL, query.Encode())
		}
		if got := string(body["allowed_mentions"]); got != `{"parse":[]}` {
			t.Errorf("allowed_mentions = %s", got)
		}
		var content string
		if err := json.Unmarshal(body["content"], &content); err != nil || content != "@everyone 실패 <b>&" {
			t.Errorf("content = %q, 오류 = %v", content, err)
		}
	}
}

// Slack mrkdwn은 &, <, >를 제어 문자로 읽는다. 세 글자를 엔터티로 바꿔 글자 그대로 보이게 한다.
func TestWebhook_SlackEscapesControlCharacters(t *testing.T) {
	var text string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var body struct {
			Text string `json:"text"`
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Error(err)
		}
		text = body.Text
		_, _ = io.WriteString(w, "ok")
	}))
	defer srv.Close()

	if err := (Webhook{URL: srv.URL, Format: FormatSlack}).Notify(t.Context(), "a <b> & c <!channel> &amp;"); err != nil {
		t.Fatal(err)
	}
	if want := "a &lt;b&gt; &amp; c &lt;!channel&gt; &amp;amp;"; text != want {
		t.Errorf("text = %q, 바람 %q", text, want)
	}
}

// realSleep는 TestMain이 바꿔 끼우기 전의 sleep이다. ctx가 끝나면 기다림을 멈추는지 볼 때 쓴다.
var realSleep = sleep

// 테스트는 재시도와 메시지 사이 기다림을 실제로 기다리지 않는다. 기다림을 보는 테스트는 기록하는 sleep을 다시 끼운다.
func TestMain(m *testing.M) {
	sleep = func(ctx context.Context, _ time.Duration) error { return ctx.Err() }
	os.Exit(m.Run())
}

// recordSleep는 sleep을 기다린 시간을 기록하는 함수로 바꾸고 그 기록을 돌려준다.
func recordSleep(t *testing.T) *[]time.Duration {
	t.Helper()
	var waits []time.Duration
	prev := sleep
	sleep = func(ctx context.Context, d time.Duration) error {
		waits = append(waits, d)
		return ctx.Err()
	}
	t.Cleanup(func() { sleep = prev })
	return &waits
}

// statusServer는 요청마다 codes의 다음 응답 코드를 돌려주고(다 쓰면 마지막 것) 받은 요청 수를 센다.
func statusServer(t *testing.T, header http.Header, body string, codes ...int) (*httptest.Server, *int) {
	t.Helper()
	n := 0
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		code := codes[min(n, len(codes)-1)]
		n++
		for k, v := range header {
			w.Header()[k] = v
		}
		w.WriteHeader(code)
		_, _ = io.WriteString(w, body)
	}))
	t.Cleanup(srv.Close)
	return srv, &n
}

func TestWebhook_RetriesOnceAfterRateLimit(t *testing.T) {
	waits := recordSleep(t)
	srv, n := statusServer(t, http.Header{"Retry-After": {"0"}}, "", http.StatusTooManyRequests, http.StatusOK)
	if err := (Webhook{URL: srv.URL, Format: FormatSlack}).Notify(t.Context(), "x"); err != nil || *n != 2 {
		t.Errorf("요청 %d회, 오류 = %v", *n, err)
	}
	if len(*waits) != 1 || (*waits)[0] != 0 {
		t.Errorf("기다림 = %v", *waits)
	}

	// 헤더가 없으면 Discord 본문의 retry_after(초, 실수)를, 둘 다 없으면 1초를 기다린다.
	*waits = nil
	srv, _ = statusServer(t, nil, `{"retry_after":0.5}`, http.StatusTooManyRequests, http.StatusOK)
	if err := (Webhook{URL: srv.URL, Format: FormatDiscord}).Notify(t.Context(), "x"); err != nil {
		t.Fatal(err)
	}
	srv, _ = statusServer(t, nil, "", http.StatusBadGateway, http.StatusOK)
	if err := (Webhook{URL: srv.URL, Format: FormatSlack}).Notify(t.Context(), "x"); err != nil {
		t.Fatal(err)
	}
	if want := []time.Duration{500 * time.Millisecond, time.Second}; fmt.Sprint(*waits) != fmt.Sprint(want) {
		t.Errorf("기다림 = %v, 바람 %v", *waits, want)
	}
}

func TestWebhook_GivesUpAfterSecondFailure(t *testing.T) {
	recordSleep(t)
	srv, n := statusServer(t, nil, "", http.StatusServiceUnavailable)
	err := (Webhook{URL: srv.URL, Format: FormatSlack}).Notify(t.Context(), "x")
	if err == nil || *n != 2 || !strings.Contains(err.Error(), "웹훅 HTTP 503") {
		t.Errorf("요청 %d회, 오류 = %v", *n, err)
	}
}

func TestWebhook_DoesNotRetryClientErrors(t *testing.T) {
	waits := recordSleep(t)
	for _, code := range []int{http.StatusBadRequest, http.StatusUnauthorized, http.StatusNotFound} {
		srv, n := statusServer(t, nil, "", code)
		if err := (Webhook{URL: srv.URL, Format: FormatSlack}).Notify(t.Context(), "x"); err == nil || *n != 1 {
			t.Errorf("%d: 요청 %d회, 오류 = %v", code, *n, err)
		}
	}
	// 연결 오류도 다시 보내지 않는다. 서버가 받았는지 모르는 POST를 다시 보내면 같은 알림이 두 번 갈 수 있다.
	if err := (Webhook{URL: "http://127.0.0.1:1/x", Format: FormatSlack}).Notify(t.Context(), "x"); err == nil {
		t.Error("연결 오류인데 오류가 없음")
	}
	if len(*waits) != 0 {
		t.Errorf("기다림 = %v", *waits)
	}
}

func TestWebhook_RetryAfterAboveCapFailsFast(t *testing.T) {
	waits := recordSleep(t)
	srv, n := statusServer(t, http.Header{"Retry-After": {"120"}}, "", http.StatusTooManyRequests)
	err := (Webhook{URL: srv.URL, Format: FormatSlack}).Notify(t.Context(), "x")
	if err == nil || *n != 1 || len(*waits) != 0 {
		t.Errorf("요청 %d회, 기다림 %v, 오류 = %v", *n, *waits, err)
	}
}

func TestWebhook_StopsWaitingWhenContextEnds(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	prev := sleep
	sleep = func(ctx context.Context, d time.Duration) error {
		cancel() // 기다림이 시작된 뒤에 ctx가 끝난다
		return realSleep(ctx, d)
	}
	t.Cleanup(func() { sleep = prev })
	srv, _ := statusServer(t, http.Header{"Retry-After": {"30"}}, "", http.StatusTooManyRequests)
	start := time.Now()
	err := (Webhook{URL: srv.URL, Format: FormatSlack}).Notify(ctx, "x")
	if !errors.Is(err, context.Canceled) || time.Since(start) > 5*time.Second {
		t.Errorf("%s 뒤 오류 = %v", time.Since(start), err)
	}
}

// Discord에서 여러 메시지를 보낼 때 둘째 메시지부터 보내기 전에 1초를 둔다.
func TestWebhook_DiscordPausesBetweenMessages(t *testing.T) {
	waits := recordSleep(t)
	srv, n := statusServer(t, nil, "", http.StatusOK)
	if err := (Webhook{URL: srv.URL, Format: FormatDiscord}).Notify(t.Context(), strings.Repeat("가", 5000)); err != nil {
		t.Fatal(err)
	}
	if want := []time.Duration{time.Second, time.Second}; *n != 3 || fmt.Sprint(*waits) != fmt.Sprint(want) {
		t.Errorf("요청 %d회, 기다림 %v", *n, *waits)
	}
}

func TestWebhook_DefaultClientHasTimeout(t *testing.T) {
	if defaultClient.Timeout != 30*time.Second {
		t.Errorf("시간 상한 = %s", defaultClient.Timeout)
	}
}
