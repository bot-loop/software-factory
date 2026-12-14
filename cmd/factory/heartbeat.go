package main

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"strings"
	"time"
)

// heartbeatTimeout은 살아 있음 신호 요청 하나의 상한이다. 응답하지 않는 수신기가 poll을 붙잡지 않게 한다.
const heartbeatTimeout = 10 * time.Second

var heartbeatClient = &http.Client{Timeout: heartbeatTimeout}

// sendHeartbeat는 poll 한 바퀴의 결과를 Healthchecks식 ping 주소로 GET 한 번 알린다. failed면 주소 끝에 /fail을 붙인다.
// 다시 보내지 않는다. 놓친 신호는 다음 poll이 채우고, 받는 쪽은 유예 시간으로 버틴다.
// ctx가 취소돼도(SIGTERM) 보낸다. 오류 글에는 주소(비밀값)를 넣지 않는다.
func sendHeartbeat(ctx context.Context, url string, failed bool) error {
	if failed {
		url = strings.TrimSuffix(url, "/") + "/fail"
	}
	ctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), heartbeatTimeout)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, url, nil)
	if err != nil {
		return errors.New("살아 있음 신호 주소(heartbeat.url_env)를 읽지 못했습니다")
	}
	resp, err := heartbeatClient.Do(req)
	if err != nil {
		return errors.New("살아 있음 신호를 보내지 못했습니다 (연결 오류나 시간 초과)")
	}
	defer func() { _ = resp.Body.Close() }() // 응답 본문은 쓰지 않는다
	if resp.StatusCode < 200 || resp.StatusCode > 299 {
		return fmt.Errorf("살아 있음 신호에 HTTP %d가 돌아왔습니다", resp.StatusCode)
	}
	return nil
}
