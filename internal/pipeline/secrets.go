package pipeline

import (
	"fmt"
	"slices"
	"sort"
	"strings"
	"unicode"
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

// Redact는 s에 든 비밀값(이름 → 값)을 ***로 바꾼다. 값마다 secretForms의 꼴을 모두 찾는다.
// 한 값이 다른 값을 품을 수 있어 긴 값부터 바꾼다.
func Redact(secrets map[string]string, s string) string {
	var values []string
	for _, secret := range secrets {
		values = append(values, secretForms(secret)...)
	}
	sort.Slice(values, func(i, j int) bool { return len(values[i]) > len(values[j]) })
	for _, v := range values {
		s = strings.ReplaceAll(s, v, redacted)
	}
	return s
}

// lfNewlines는 줄바꿈을 LF로 통일한다.
var lfNewlines = strings.NewReplacer("\r\n", "\n", "\r", "\n")

// secretForms는 비밀값 하나가 글에 나타날 수 있는 꼴이다.
//   - 원래 값과 Sanitize한 값. Sanitize를 거친 글에는 비밀값도 CR 같은 제어 문자가 빠진 꼴로 남는다.
//   - 그 둘의 줄바꿈을 LF나 CRLF로 통일한 값. 모델이 다른 줄바꿈으로 옮겨 적을 수 있다.
//   - 앞의 모든 값에서 끝 공백을 뗀 값. 파일을 그대로 읽은 값의 끝 줄바꿈은 옮겨 적을 때 빠지기 쉽다.
//
// 빈 값은 뺀다. 빈 글자를 바꾸면 모든 글자 사이에 ***가 들어간다.
func secretForms(secret string) []string {
	var forms []string
	for _, v := range []string{secret, Sanitize(secret)} {
		lf := lfNewlines.Replace(v)
		for _, form := range []string{v, lf, strings.ReplaceAll(lf, "\n", "\r\n")} {
			for _, f := range []string{form, strings.TrimRightFunc(form, unicode.IsSpace)} {
				if f != "" && !slices.Contains(forms, f) {
					forms = append(forms, f)
				}
			}
		}
	}
	return forms
}

// RedactLogf는 글에 든 비밀값을 가린 뒤 logf로 남기는 진행 로그 함수다.
func RedactLogf(secrets map[string]string, logf func(format string, args ...any)) func(format string, args ...any) {
	d := Deps{Secrets: secrets}
	return func(format string, args ...any) { logf("%s", d.redact(fmt.Sprintf(format, args...))) }
}
