package notify

import (
	"context"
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
