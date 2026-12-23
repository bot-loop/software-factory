package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

const fakeSecret = "fake-secret-value-0123"

// 에이전트가 비밀값을 파일에 쓰면 올리지 않고 멈춘다. 사유와 알림에는 이름만 남는다.
func TestRun_StopsOnSecretInDiff(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret, "OTHER": "unused-value-9876"}
	d.Agent = writer(f, "ok\n"+fakeSecret+"\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || len(f.opened) != 0 || len(f.prompts) != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v, 검토 요청 %d개, 에이전트 호출 %d회", res, err, len(f.opened), len(f.prompts))
	}
	if want := "에이전트가 바꾼 내용에 비밀값이 들어 있어 멈췄습니다: GITHUB_TOKEN"; res.Detail != want {
		t.Errorf("사유 = %q", res.Detail)
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != core.CauseSecretLeak {
		t.Errorf("원인 = %+v, 오류 = %v", st.Causes, err)
	}
	for _, msg := range append(f.notified, f.tracker.comments["T-1"]...) {
		if strings.Contains(msg, fakeSecret) {
			t.Errorf("값이 남은 글: %q", msg)
		}
	}
}

// 검증 출력에 든 비밀값은 코멘트, 알림, 실행 기록, 사유에서 가려진다.
func TestRun_RedactsSecretsInStopDetail(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	cfg := "verify:\n  - echo token=" + fakeSecret + "; false\n"
	if err := os.WriteFile(filepath.Join(f.origin, ".factory.yaml"), []byte(cfg), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, f.origin, "commit", "--quiet", "-am", "검증이 값을 찍음")
	d.MaxAttempts = 1
	d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret}
	d.Agent = writer(f, "ok\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	texts := append([]string{res.Detail}, f.notified...)
	texts = append(texts, f.tracker.comments["T-1"]...)
	for _, r := range f.records {
		texts = append(texts, r.Notes...)
	}
	for _, s := range texts {
		if strings.Contains(s, fakeSecret) {
			t.Errorf("값이 남은 글: %q", s)
		}
	}
	if !strings.Contains(res.Detail, "token=***") {
		t.Errorf("사유에 가린 자리가 없음: %q", res.Detail)
	}
}

func TestRedact_LongerValueFirst(t *testing.T) {
	t.Parallel()
	d := Deps{Secrets: map[string]string{"A": "abcdefgh", "B": "abcdefgh-longer", "C": ""}}
	if got := d.redact("x abcdefgh-longer y abcdefgh"); got != "x *** y ***" {
		t.Errorf("가린 글 = %q", got)
	}
}

func TestRedact_EmptyValueAndNilMap(t *testing.T) {
	t.Parallel()
	if got := Redact(map[string]string{"A": ""}, "ab"); got != "ab" {
		t.Errorf("빈 값 = %q", got)
	}
	if got := Redact(nil, "ab"); got != "ab" {
		t.Errorf("nil = %q", got)
	}
	if got := Redact(map[string]string{"A": "abcdefgh"}, "x=abcdefgh"); got != "x=***" {
		t.Errorf("가린 글 = %q", got)
	}
}

// Sanitize를 거친 글에는 비밀값의 제어·서식 문자도 빠져 있다. 원래 값과 정리한 값을 모두 가린다.
func TestRedact_SanitizedForm(t *testing.T) {
	t.Parallel()
	for name, secret := range map[string]string{
		"CRLF":    "a\r\nb-crlf",
		"CR":      "a\rb-crlf",
		"제어 문자":   "a\x00b-crlf",
		"폭 없는 문자": "a\u200bb-crlf",
	} {
		for _, text := range []string{secret, Sanitize(secret)} {
			if got := Redact(map[string]string{"KEY": secret}, "x "+text+" y"); got != "x *** y" {
				t.Errorf("%s: %q를 가린 글 = %q", name, text, got)
			}
		}
	}
	if got := Redact(map[string]string{"KEY": "\u200b\u200b\u200b"}, "ab"); got != "ab" {
		t.Errorf("정리하면 비는 값 = %q", got)
	}
}
