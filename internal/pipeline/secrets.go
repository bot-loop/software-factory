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

// minPieceBytes는 여러 줄 비밀값의 조각으로 찾는 가장 짧은 길이다. 비밀값으로 치는 가장 짧은 길이(SPEC §4)와 같다.
// 이보다 짧은 줄은 `}`나 PEM의 마지막 줄처럼 다른 코드에도 흔해서 혼자서는 찾지 않는다.
const minPieceBytes = 8

// leakedSecrets는 diff의 추가 줄에 든 비밀값의 이름을 이름순으로 돌려준다. 아래 셋 중 하나면 든 것으로 본다.
//   - 추가 줄 하나에 값 전체가 글자 그대로 있음
//   - 추가 줄 하나에 값의 한 줄(secretPieces)이 있음. 들여쓰거나 일부만 옮겨 적은 값을 찾는다
//   - 추가 줄이 낀 이어진 줄에 값의 모든 줄이 차례로 있음. 짧은 줄로만 된 값을 찾는다
func leakedSecrets(diff string, secrets map[string]string) []string {
	hunks := newSides(diff)
	names := []string{}
	for name, value := range secrets {
		if value != "" && inDiff(diff, hunks, value) {
			names = append(names, name)
		}
	}
	sort.Strings(names)
	return names
}

func inDiff(diff string, hunks []newSide, value string) bool {
	lines := trimmedLines(value)
	pieces := append(secretPieces(lines), value)
	for kind, line := range diffLines(diff) {
		if kind == diffAdded && slices.ContainsFunc(pieces, func(p string) bool { return strings.Contains(line, p) }) {
			return true
		}
	}
	whole := strings.Join(lines, "\n")
	return len(whole) >= minPieceBytes && slices.ContainsFunc(hunks, func(h newSide) bool { return h.adds(whole) })
}

// secretPieces는 비밀값의 줄 가운데 혼자 있어도 유출로 보는 줄이다. 짧은 줄과 PEM 머리·꼬리 줄은 뺀다.
func secretPieces(lines []string) []string {
	var pieces []string
	for _, line := range lines {
		if len(line) >= minPieceBytes && !pemBoundary(line) {
			pieces = append(pieces, line)
		}
	}
	return pieces
}

// pemBoundary는 `-----BEGIN …-----`, `-----END …-----` 줄인지 본다. 키마다 같은 글이라 비밀이 아니고 키를 읽는 코드에도 나온다.
func pemBoundary(line string) bool {
	return (strings.HasPrefix(line, "-----BEGIN ") || strings.HasPrefix(line, "-----END ")) && strings.HasSuffix(line, "-----")
}

// trimmedLines는 s의 줄에서 앞뒤 공백을 떼고 빈 줄을 뺀 것이다. LF, CRLF, CR을 모두 줄바꿈으로 읽는다.
func trimmedLines(s string) []string {
	var lines []string
	for line := range strings.SplitSeq(lfNewlines.Replace(s), "\n") {
		if line = strings.TrimSpace(line); line != "" {
			lines = append(lines, line)
		}
	}
	return lines
}

// newSide는 hunk 하나를 바꾼 뒤의 줄이다. 앞뒤 공백을 떼고 빈 줄을 뺀다.
type newSide struct {
	lines []string
	added []bool // lines의 줄마다 추가 줄인지
}

// newSides는 diff의 hunk마다 문맥 줄과 추가 줄을 모은다. git은 비밀값의 가운데 줄이 전부터 있던 줄과 같으면 문맥 줄로 적는다.
func newSides(diff string) []newSide {
	hunks := []newSide{{}}
	for kind, line := range diffLines(diff) {
		switch {
		case strings.HasPrefix(line, "@@"):
			hunks = append(hunks, newSide{})
		case kind == diffAdded, strings.HasPrefix(line, " "):
			h := &hunks[len(hunks)-1]
			for _, l := range trimmedLines(line[1:]) {
				h.lines = append(h.lines, l)
				h.added = append(h.added, kind == diffAdded)
			}
		}
	}
	return hunks
}

// adds는 whole이 추가 줄을 하나라도 끼고 들어 있는지 본다. 문맥 줄에만 있는 값은 이번 변경이 올리는 것이 아니다.
func (h newSide) adds(whole string) bool {
	text := strings.Join(h.lines, "\n")
	span := strings.Count(whole, "\n") + 1
	for from := 0; ; {
		i := strings.Index(text[from:], whole)
		if i < 0 {
			return false
		}
		first := strings.Count(text[:from+i], "\n")
		if slices.Contains(h.added[first:first+span], true) {
			return true
		}
		from += i + 1
	}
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
