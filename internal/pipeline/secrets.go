package pipeline

import (
	"fmt"
	"sort"
	"strings"
)

// redacted는 비밀값 자리에 넣는 글이다.
const redacted = "***"

// leakedSecrets는 diff의 추가 줄에 글자 그대로 든 비밀값의 이름을 이름순으로 돌려준다.
func leakedSecrets(diff string, secrets map[string]string) []string {
	found := map[string]bool{}
	for kind, line := range diffLines(diff) {
		if kind != diffAdded {
			continue
		}
		for name, value := range secrets {
			if value != "" && strings.Contains(line, value) {
				found[name] = true
			}
		}
	}
	names := make([]string, 0, len(found))
	for name := range found {
		names = append(names, name)
	}
	sort.Strings(names)
	return names
}

func (d Deps) redact(s string) string { return Redact(d.Secrets, s) }

// redactAll은 글마다 비밀값을 가린 새 목록이다. 받은 목록은 바꾸지 않는다.
func (d Deps) redactAll(texts []string) []string {
	out := make([]string, len(texts))
	for i, s := range texts {
		out[i] = d.redact(s)
	}
	return out
}

// Redact는 s에 든 비밀값(이름 → 값)을 ***로 바꾼다. 한 값이 다른 값을 품을 수 있어 긴 값부터 바꾼다.
// Sanitize를 거친 글에는 비밀값도 CR 같은 제어 문자가 빠진 꼴로 남으므로 같은 정리를 한 값도 함께 찾는다.
// 빈 값은 건너뛴다. 빈 글자를 바꾸면 모든 글자 사이에 ***가 들어간다.
func Redact(secrets map[string]string, s string) string {
	values := make([]string, 0, 2*len(secrets))
	for _, secret := range secrets {
		for _, v := range []string{secret, Sanitize(secret)} {
			if v != "" {
				values = append(values, v)
			}
		}
	}
	sort.Slice(values, func(i, j int) bool { return len(values[i]) > len(values[j]) })
	for _, v := range values {
		s = strings.ReplaceAll(s, v, redacted)
	}
	return s
}

// RedactLogf는 글에 든 비밀값을 가린 뒤 logf로 남기는 진행 로그 함수다.
func RedactLogf(secrets map[string]string, logf func(format string, args ...any)) func(format string, args ...any) {
	d := Deps{Secrets: secrets}
	return func(format string, args ...any) { logf("%s", d.redact(fmt.Sprintf(format, args...))) }
}
