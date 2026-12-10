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

// discordMaxMessages는 긴 글 하나를 나눠 보낼 때의 메시지 수 상한이다. 넘는 뒤쪽은 자른다.
// 검증 출력이 긴 알림 하나가 채널을 메시지 수십 개로 채우지 않게 한다.
const discordMaxMessages = 5

// split은 글을 limit자 이하의 조각으로 나눠 most개까지 돌려준다.
// 조각의 뒤쪽 절반에 빈 줄이 있으면 거기서 나누고(요약의 프로젝트 묶음이 한 조각에 남는다), 없으면 줄에서, 한 줄이 limit보다 길면 그 줄을 끊는다.
// 앞쪽 절반의 빈 줄에서는 나누지 않는다. 묶음 하나가 limit보다 길 때 머리말만 든 짧은 조각이 먼저 나가기 때문이다.
// 나눈 자리의 줄바꿈은 조각에 넣지 않는다. most개에 다 담지 못하면 마지막 조각의 끝을 "…"로 바꾼다.
func split(msg string, limit, most int) []string {
	rest := []rune(msg)
	var out []string
	for len(rest) > limit {
		if len(out) == most-1 {
			return append(out, string(rest[:limit-1])+"…")
		}
		cut, skip := limit, 0
		for i := limit; i > limit/2 && skip == 0; i-- {
			if rest[i] == '\n' && rest[i-1] == '\n' {
				cut, skip = i-1, 2
			}
		}
		for i := limit; i > 0 && skip == 0; i-- {
			if rest[i] == '\n' {
				cut, skip = i, 1
			}
		}
		out = append(out, string(rest[:cut]))
		rest = rest[cut+skip:]
	}
	return append(out, string(rest))
}

// Webhook은 Slack incoming webhook이나 Discord webhook 주소로 글을 올린다.
type Webhook struct {
	URL    string
	Format string
	HTTP   *http.Client
}

// Notify는 글을 올린다. Discord에서 글이 메시지 하나의 상한을 넘으면 여러 메시지로 차례로 보내고,
// 도중에 실패하면 남은 것을 보내지 않고 오류로 끝낸다.
func (w Webhook) Notify(ctx context.Context, msg string) error {
	switch w.Format {
	case FormatSlack:
		return w.post(ctx, map[string]string{"text": msg})
	case FormatDiscord:
		parts := split(msg, discordLimit, discordMaxMessages)
		for i, part := range parts {
			if err := w.post(ctx, map[string]string{"content": part}); err != nil {
				if len(parts) > 1 {
					return fmt.Errorf("메시지 %d/%d에서 멈춤: %w", i+1, len(parts), err)
				}
				return err
			}
		}
		return nil
	default:
		return fmt.Errorf("웹훅 형식 %q를 모릅니다 (slack, discord)", w.Format)
	}
}

func (w Webhook) post(ctx context.Context, payload map[string]string) error {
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
