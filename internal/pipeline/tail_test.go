package pipeline

import (
	"strings"
	"testing"
	"unicode/utf8"
)

// tail은 검증 출력의 끝을 지시와 코멘트에 싣는다. 한글(3바이트)을 글자 중간에서 자르면
// 리뷰 에이전트가 지시를 UTF-8이 아니라며 거부한다(2026-12-18 실제 운영에서 일어남).
func TestTail_KeepsRuneBoundary(t *testing.T) {
	s := strings.Repeat("가", 10) // 30바이트
	for n := 1; n <= 31; n++ {
		got := tail(s, n)
		if !utf8.ValidString(got) {
			t.Errorf("tail(_, %d) = %q, UTF-8이 아님", n, got)
		}
		if len(strings.TrimPrefix(got, "…")) > n {
			t.Errorf("tail(_, %d)이 %d바이트를 넘겨 냄: %q", n, n, got)
		}
	}
	if got := tail("abc", 5); got != "abc" {
		t.Errorf("짧은 글은 그대로여야 함: %q", got)
	}
}
