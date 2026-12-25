package notify

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"reflect"
	"strings"
	"testing"
	"time"
)

// Rust crates/factory가 같은 파일을 읽어 같은 요청을 보내고 같은 오류를 내는지 본다(crates/factory/tests/http.rs).
// 기대값(requests, waits, error)은 UPDATE_FACTORY_CASES=1일 때 Go가 다시 쓴다. Rust로는 쓰지 않는다.
const sharedFile = "../../testdata/factory/http/webhook.json"

// textPart는 Text를 Times번 되풀이한 글이다. 0이면 한 번이다. 긴 글을 짧게 적는다.
type textPart struct {
	Text  string `json:"text"`
	Times int    `json:"times,omitempty"`
}

type sharedAnswer struct {
	Status int               `json:"status"`
	Header map[string]string `json:"header,omitempty"`
	Body   string            `json:"body,omitempty"`
}

type sharedRequest struct {
	Method      string `json:"method"`
	URI         string `json:"uri"`
	ContentType string `json:"content_type"`
	Body        string `json:"body"`
}

type webhookCase struct {
	Name     string          `json:"name"`
	Format   string          `json:"format"`
	Path     string          `json:"path"` // 웹훅 주소에서 호스트 뒤
	Message  []textPart      `json:"message"`
	Answers  []sharedAnswer  `json:"answers"` // 다 쓰면 마지막 것을 되풀이한다
	Requests []sharedRequest `json:"requests"`
	Waits    []string        `json:"waits"` // 보내기 사이의 기다림
	Error    string          `json:"error"`
}

func runWebhookCase(t *testing.T, c webhookCase) webhookCase {
	t.Helper()
	c.Requests, c.Waits, c.Error = []sharedRequest{}, []string{}, ""
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(r.Body)
		if err != nil {
			t.Error(err)
		}
		a := c.Answers[min(len(c.Requests), len(c.Answers)-1)]
		c.Requests = append(c.Requests, sharedRequest{r.Method, r.RequestURI, r.Header.Get("Content-Type"), string(body)})
		for k, v := range a.Header {
			w.Header().Set(k, v)
		}
		w.WriteHeader(a.Status)
		_, _ = io.WriteString(w, a.Body)
	}))
	defer srv.Close()
	prev := sleep
	sleep = func(_ context.Context, d time.Duration) error {
		c.Waits = append(c.Waits, d.String())
		return nil
	}
	defer func() { sleep = prev }()

	var msg strings.Builder
	for _, p := range c.Message {
		msg.WriteString(strings.Repeat(p.Text, max(p.Times, 1)))
	}
	if err := (Webhook{URL: srv.URL + c.Path, Format: c.Format}).Notify(t.Context(), msg.String()); err != nil {
		c.Error = err.Error()
	}
	return c
}

func TestWebhook_SharedCases(t *testing.T) {
	raw, err := os.ReadFile(sharedFile)
	if err != nil {
		t.Fatal(err)
	}
	var cases []webhookCase
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&cases); err != nil {
		t.Fatalf("%s: %v", sharedFile, err)
	}
	if len(cases) < 30 {
		t.Fatalf("%s: 사례가 %d개뿐임", sharedFile, len(cases))
	}
	got := make([]webhookCase, len(cases))
	for i, c := range cases {
		got[i] = runWebhookCase(t, c)
	}
	if os.Getenv("UPDATE_FACTORY_CASES") == "1" {
		var out bytes.Buffer
		enc := json.NewEncoder(&out)
		enc.SetEscapeHTML(false)
		enc.SetIndent("", "  ")
		if err := enc.Encode(got); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(sharedFile, out.Bytes(), 0o644); err != nil {
			t.Fatal(err)
		}
		return
	}
	for i := range cases {
		if !reflect.DeepEqual(got[i], cases[i]) {
			t.Errorf("%s\n적힌 값 %+v\nGo 결과 %+v", cases[i].Name, cases[i], got[i])
		}
	}
}
