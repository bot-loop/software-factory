// Package notify는 알림 창구 구현이다: 로컬 로그 파일, Slack·Discord 웹훅.
package notify

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"
)

// Log는 알림을 파일에 한 덩어리씩 덧붙인다.
type Log struct {
	Path string
	Now  func() time.Time
}

func (l Log) Notify(_ context.Context, msg string) error {
	if err := os.MkdirAll(filepath.Dir(l.Path), 0o755); err != nil {
		return err
	}
	f, err := os.OpenFile(l.Path, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644)
	if err != nil {
		return err
	}
	_, writeErr := fmt.Fprintf(f, "[%s] %s\n", l.Now().Format(time.RFC3339), strings.TrimSpace(msg))
	return errors.Join(writeErr, f.Close())
}

// 웹훅 본문 형식.
const (
	FormatSlack   = "slack"
	FormatDiscord = "discord"
)

// discordLimit는 Discord 메시지 글자 수 상한(2000)보다 조금 작게 둔 값이다.
const discordLimit = 1900

// Webhook은 Slack incoming webhook이나 Discord webhook 주소로 글을 올린다.
type Webhook struct {
	URL    string
	Format string
	HTTP   *http.Client
}

func (w Webhook) Notify(ctx context.Context, msg string) error {
	var payload map[string]string
	switch w.Format {
	case FormatSlack:
		payload = map[string]string{"text": msg}
	case FormatDiscord:
		if r := []rune(msg); len(r) > discordLimit {
			msg = string(r[:discordLimit]) + "…"
		}
		payload = map[string]string{"content": msg}
	default:
		return fmt.Errorf("웹훅 형식 %q를 모릅니다 (slack, discord)", w.Format)
	}
	raw, err := json.Marshal(payload)
	if err != nil {
		return err
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, w.URL, bytes.NewReader(raw))
	if err != nil {
		return err
	}
	req.Header.Set("Content-Type", "application/json")
	client := w.HTTP
	if client == nil {
		client = http.DefaultClient
	}
	resp, err := client.Do(req)
	if err != nil {
		return fmt.Errorf("웹훅 호출 실패") // 오류 글에 웹훅 주소(비밀값)가 들어가지 않게 한다
	}
	defer func() { _ = resp.Body.Close() }()
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 300))
	if resp.StatusCode < 200 || resp.StatusCode > 299 {
		return fmt.Errorf("웹훅 HTTP %d: %s", resp.StatusCode, body)
	}
	return nil
}
