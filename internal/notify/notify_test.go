package notify

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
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
