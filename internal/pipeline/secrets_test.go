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

// 파일을 그대로 읽은 비밀값에는 끝 줄바꿈이 있고, 모델은 끝 줄바꿈을 빼거나 줄바꿈 방식을 바꿔 적는다.
func TestRedact_TrailingSpaceAndNewlineForms(t *testing.T) {
	t.Parallel()
	for name, c := range map[string]struct{ secret, text string }{
		"끝 줄바꿈 없이 적음":         {"a\nb-key\n", "a\nb-key"},
		"끝 공백 여러 개":           {"a\nb-key \t\r\n\n", "a\nb-key"},
		"한 줄 값의 끝 줄바꿈":        {"one-line-key\n", "one-line-key"},
		"LF 값을 CRLF로":         {"a\nb-lf", "a\r\nb-lf"},
		"CRLF 값을 LF로":         {"a\r\nb-crlf", "a\nb-crlf"},
		"섞인 값을 LF로":           {"a\r\nb\nc-mix", "a\nb\nc-mix"},
		"섞인 값을 CRLF로":         {"a\r\nb\nc-mix", "a\r\nb\r\nc-mix"},
		"CR 값을 LF로":           {"a\rb-cr", "a\nb-cr"},
		"CR 값을 CRLF로":         {"a\rb-cr", "a\r\nb-cr"},
		"끝 줄바꿈 없이 CRLF로":      {"a\nb-key\n", "a\r\nb-key"},
		"숨은 글 뒤의 끝 줄바꿈":       {"a\nb-key\n\u200b", "a\nb-key"},
		"숨은 글이 빠진 값을 CRLF로":   {"a\u200b\nb-key", "a\r\nb-key"},
		"끝 줄바꿈까지 적으면 줄바꿈도 가림": {"a\nb-key\n", "a\nb-key\n"},
	} {
		if got := Redact(map[string]string{"KEY": c.secret}, "x "+c.text+" y"); got != "x *** y" {
			t.Errorf("%s: %q를 가린 글 = %q", name, c.text, got)
		}
	}
	// 끝 공백을 떼면 비는 값이 모든 글자 사이에 ***를 넣지 않는다.
	if got := Redact(map[string]string{"KEY": " \n\n\n\n\n\n\n"}, "ab"); got != "ab" {
		t.Errorf("공백뿐인 값 = %q", got)
	}
}

// PEM 파일을 그대로 읽은 비밀값은 모델이 끝 줄바꿈을 빼거나 CRLF로 적어도 본문 한 줄에 남지 않는다.
func TestBodyLine_RedactsPEMWithTrailingNewline(t *testing.T) {
	t.Parallel()
	const pem = "-----BEGIN FAKE KEY-----\nZmFrZS1saW5lLTE=\nZmFrZS1saW5lLTI=\n-----END FAKE KEY-----"
	for _, eol := range []string{"\n", "\r\n"} {
		d := Deps{Secrets: map[string]string{"KEY": pem + "\n"}}
		text := strings.ReplaceAll(pem, "\n", eol)
		if got := d.bodyLine("보안: 키 " + text + " 노출"); got != "보안: 키 *** 노출" {
			t.Errorf("줄바꿈 %q: 본문 줄 = %q", eol, got)
		}
	}
}
