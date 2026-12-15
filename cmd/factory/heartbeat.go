package main

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"sync"
	"time"
)

// heartbeatTimeout은 살아 있음 신호 요청 하나의 상한이다. 응답하지 않는 수신기가 poll을 붙잡지 않게 한다.
const heartbeatTimeout = 10 * time.Second

// heartbeats는 poll 한 번(-C면 모든 프로젝트)이 보낼 살아 있음 신호를 주소별로 모은다. 같은 주소를 쓰는 프로젝트 중 하나라도 실패면 실패다.
// 프로젝트마다 보내면 Healthchecks가 마지막 신호로 상태를 정해서 앞 프로젝트의 실패가 뒤 프로젝트의 성공에 덮인다.
type heartbeats struct {
	mu     sync.Mutex
	failed map[string]bool // 주소 → 실패
}

func (h *heartbeats) add(pingURL string, failed bool) {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.failed == nil {
		h.failed = map[string]bool{}
	}
	h.failed[pingURL] = h.failed[pingURL] || failed
}

// send는 모은 주소마다 신호를 한 번 보낸다. 보내지 못한 것은 logf로 남기고 poll의 결과는 바꾸지 않는다.
func (h *heartbeats) send(ctx context.Context, logf func(format string, args ...any)) {
	h.mu.Lock()
	defer h.mu.Unlock()
	for pingURL, failed := range h.failed {
		if err := sendHeartbeat(ctx, pingURL, failed); err != nil {
			logf("%v", err)
		}
	}
}

// sendHeartbeat는 poll의 결과를 Healthchecks식 ping 주소로 GET 한 번 알린다. failed면 주소의 경로 끝에 /fail을 붙인다(쿼리는 그대로).
// 다시 보내지 않는다. 놓친 신호는 다음 poll이 채우고, 받는 쪽은 유예 시간으로 버틴다.
// 오류 글에는 주소(비밀값)를 넣지 않는다.
func sendHeartbeat(ctx context.Context, pingURL string, failed bool) error {
	if failed {
		u, err := url.Parse(pingURL)
		if err != nil {
			return errors.New("살아 있음 신호 주소(heartbeat.url_env)를 읽지 못했습니다")
		}
		pingURL = u.JoinPath("fail").String()
	}
	return ping(ctx, pingURL, heartbeatTimeout)
}

// ping은 주소로 GET 한 번을 timeout 안에 보낸다. ctx가 취소돼도(SIGTERM) 보낸다.
func ping(ctx context.Context, pingURL string, timeout time.Duration) error {
	ctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), timeout)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, pingURL, nil)
	if err != nil {
		return errors.New("살아 있음 신호 주소(heartbeat.url_env)를 읽지 못했습니다")
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return errors.New("살아 있음 신호를 보내지 못했습니다 (연결 오류나 시간 초과)")
	}
	defer func() { _ = resp.Body.Close() }() // 응답 본문은 쓰지 않는다
	if resp.StatusCode < 200 || resp.StatusCode > 299 {
		return fmt.Errorf("살아 있음 신호에 HTTP %d가 돌아왔습니다", resp.StatusCode)
	}
	return nil
}
