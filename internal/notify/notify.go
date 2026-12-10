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
	"net/url"
	"os"
	"path/filepath"
	"strconv"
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

// discordGap은 Discord에 여러 메시지를 보낼 때 둘째 메시지부터 앞에 두는 간격이다.
// Discord는 웹훅별 속도 제한 수치를 공개하지 않는다. 알려진 비공식 수치(2초에 5건)를 넘지 않는 값이다.
const discordGap = time.Second

// 다시 보내기 전 기다림. retryDefault는 서버가 기다릴 시간을 알려 주지 않을 때의 값이고,
// retryMax를 넘는 기다림을 요구하면 다시 보내지 않는다. poll이 10분마다 도는 전제에서 알림 하나가 잡아 둘 수 있는 시간이다.
const (
	retryDefault = time.Second
	retryMax     = 60 * time.Second
)

// defaultClient는 Webhook.HTTP가 nil일 때 쓴다. 응답하지 않는 서버가 poll을 붙잡지 않게 요청마다 30초 상한을 둔다.
var defaultClient = &http.Client{Timeout: 30 * time.Second}

// sleep은 d만큼 기다리고, 그 전에 ctx가 끝나면 ctx.Err()를 돌려준다. 테스트가 바꿔 끼운다.
var sleep = func(ctx context.Context, d time.Duration) error {
	t := time.NewTimer(d)
	defer t.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-t.C:
		return nil
	}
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
		return w.post(ctx, w.URL, slackPayload{Text: slackEscaper.Replace(msg)})
	case FormatDiscord:
		target, err := discordURL(w.URL)
		if err != nil {
			return err
		}
		parts := split(msg, discordLimit, discordMaxMessages)
		for i, part := range parts {
			if i > 0 {
				if err := sleep(ctx, discordGap); err != nil {
					return fmt.Errorf("메시지 %d/%d를 보내기 전에 멈춤: %w", i+1, len(parts), err)
				}
			}
			if err := w.post(ctx, target, discordPayload{Content: part, AllowedMentions: allowedMentions{Parse: []string{}}}); err != nil {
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

// slackPayload는 Slack incoming webhook 본문이다. Text는 slackEscaper를 거친 글이다.
type slackPayload struct {
	Text string `json:"text"`
}

// slackEscaper는 Slack mrkdwn이 제어 문자로 읽는 세 글자를 엔터티로 바꾼다.
// strings.Replacer는 한 번 훑으며 바꾸므로 바꿔 넣은 &lt;의 &가 다시 바뀌지 않는다.
var slackEscaper = strings.NewReplacer("&", "&amp;", "<", "&lt;", ">", "&gt;")

// discordPayload는 Discord webhook 본문이다. AllowedMentions의 빈 Parse(nil이면 null이 되어 안 됨)는 본문의 멘션(@everyone, 사용자, 역할)을 아무도 부르지 않게 한다.
type discordPayload struct {
	Content         string          `json:"content"`
	AllowedMentions allowedMentions `json:"allowed_mentions"`
}

type allowedMentions struct {
	Parse []string `json:"parse"`
}

// discordURL은 웹훅 주소에 wait=true를 덧붙인다. 있으면 Discord가 저장을 마친 뒤 200으로 답하고, 없으면 저장 실패를 204 뒤에 숨긴다.
// 주소에 이미 있는 질의(thread_id 등)는 그대로 둔다.
func discordURL(raw string) (string, error) {
	u, err := url.Parse(raw)
	if err != nil {
		return "", fmt.Errorf("웹훅 주소를 읽지 못함") // 오류 글에 웹훅 주소(비밀값)가 들어가지 않게 한다
	}
	q := u.Query()
	q.Set("wait", "true")
	u.RawQuery = q.Encode()
	return u.String(), nil
}

// post는 본문을 JSON으로 보낸다. 2xx면 응답 본문(Discord의 메시지 JSON, Slack의 ok)은 쓰지 않는다.
// 429, 502, 503, 504면 서버가 알려 준 시간만큼 기다렸다 한 번만 다시 보낸다.
// 연결 오류와 시간 초과는 서버가 받았는지 알 수 없어 다시 보내지 않는다. 같은 알림이 두 번 갈 수 있다.
func (w Webhook) post(ctx context.Context, target string, payload any) error {
	raw, err := json.Marshal(payload)
	if err != nil {
		return err
	}
	wait, retry, err := w.send(ctx, target, raw)
	if !retry {
		return err
	}
	if err := sleep(ctx, wait); err != nil {
		return fmt.Errorf("웹훅을 다시 보내려고 기다리다 멈춤: %w", err)
	}
	_, _, err = w.send(ctx, target, raw)
	return err
}

// send는 요청 한 번을 보낸다. 다시 보내도 되는 실패면 retry가 참이고 wait가 기다릴 시간이다.
func (w Webhook) send(ctx context.Context, target string, raw []byte) (wait time.Duration, retry bool, err error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, target, bytes.NewReader(raw))
	if err != nil {
		return 0, false, err
	}
	req.Header.Set("Content-Type", "application/json")
	client := w.HTTP
	if client == nil {
		client = defaultClient
	}
	resp, err := client.Do(req)
	if err != nil {
		return 0, false, fmt.Errorf("웹훅 호출 실패") // 오류 글에 웹훅 주소(비밀값)가 들어가지 않게 한다
	}
	defer func() { _ = resp.Body.Close() }()
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 300))
	if resp.StatusCode >= 200 && resp.StatusCode <= 299 {
		return 0, false, nil
	}
	err = fmt.Errorf("웹훅 HTTP %d: %s", resp.StatusCode, body)
	switch resp.StatusCode {
	case http.StatusTooManyRequests, http.StatusBadGateway, http.StatusServiceUnavailable, http.StatusGatewayTimeout:
	default:
		return 0, false, err
	}
	wait = retryAfter(resp.Header.Get("Retry-After"), body)
	if wait > retryMax {
		return 0, false, fmt.Errorf("%w (다시 보내려면 %s를 기다려야 해서 그만둠)", err, wait)
	}
	return wait, true, err
}

// retryAfter는 기다릴 시간을 읽는다. Retry-After 헤더(초, Slack), 없으면 JSON 본문의 retry_after(초, 실수, Discord), 둘 다 없으면 retryDefault.
func retryAfter(header string, body []byte) time.Duration {
	if sec, err := strconv.ParseFloat(strings.TrimSpace(header), 64); err == nil && sec >= 0 {
		return time.Duration(sec * float64(time.Second))
	}
	var v struct {
		RetryAfter *float64 `json:"retry_after"`
	}
	if json.Unmarshal(body, &v) == nil && v.RetryAfter != nil && *v.RetryAfter >= 0 {
		return time.Duration(*v.RetryAfter * float64(time.Second))
	}
	return retryDefault
}
