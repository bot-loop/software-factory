package pipeline

import (
	"cmp"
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

// leakedSecrets는 diff가 새로 올리는 비밀값의 이름을 이름순으로 돌려준다. 추가 줄과 새로 생긴 파일 이름(newNames)을 본다.
// 이진 파일의 내용까지 보려면 workspace의 StagedText가 만든 diff를 넘긴다. 아래 셋 중 하나면 든 것으로 본다.
//   - 추가 줄 하나에 값 전체가 글자 그대로 있음
//   - 추가 줄 하나에 값의 한 줄(secretPieces)이 있음. 들여쓰거나 일부만 옮겨 적은 값을 찾는다
//   - 추가 줄이 낀 이어진 줄에 값의 모든 줄이 차례로 있음. 짧은 줄로만 된 값을 찾는다
func leakedSecrets(diff string, secrets map[string]string) []string {
	diff += newNames(diff)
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

// newNames는 만들거나 옮기거나 베낀 파일의 새 이름을 추가 줄로 적은 hunk들이다. 이름을 읽지 못했으면 머리 줄을 그대로 적는다.
// 전부터 있던 이름과 지운 파일의 이름은 이번 변경이 올리는 것이 아니다.
func newNames(diff string) string {
	var out strings.Builder
	for _, h := range fileHeads(diff) {
		name := h.unreadable
		if h.created || h.from != h.to {
			name = h.to
		}
		if name != "" {
			out.WriteString("\n@@\n+" + strings.ReplaceAll(name, "\n", "\n+"))
		}
	}
	return out.String()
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
	// 길이가 같으면 글자 순서로 바꾼다. 겹친 두 값이 돌릴 때마다 다르게 가려지지 않는다
	slices.SortFunc(values, func(a, b string) int { return cmp.Or(len(b)-len(a), strings.Compare(a, b)) })
	for _, v := range values {
		s = strings.ReplaceAll(s, v, redacted)
	}
	return s
}

// lfNewlines는 줄바꿈을 LF로 통일한다.
var lfNewlines = strings.NewReplacer("\r\n", "\n", "\r", "\n")

// secretForms는 비밀값 하나가 글에 나타날 수 있는 꼴이다.
//   - 원래 값과 StripHidden한 값. StripHidden을 거친 글에는 비밀값도 CR 같은 제어 문자가 빠진 꼴로 남는다.
//   - 그 둘의 줄바꿈을 LF나 CRLF로 통일한 값. 모델이 다른 줄바꿈으로 옮겨 적을 수 있다.
//   - 앞의 모든 값에서 끝 공백을 뗀 값. 파일을 그대로 읽은 값의 끝 줄바꿈은 옮겨 적을 때 빠지기 쉽다.
//   - 원래 값과 StripHidden한 값의 줄 하나하나. 올릴 내용에서 찾는 조각(secretPieces)과 같다.
//   - 앞의 모든 꼴을 JSON 문자열 안에 적은 것. 줄바꿈이 글자 \n이 된다.
//
// 빈 값은 뺀다. 빈 글자를 바꾸면 모든 글자 사이에 ***가 들어간다.
func secretForms(secret string) []string {
	var forms []string
	add := func(form string) {
		if form != "" && !slices.Contains(forms, form) {
			forms = append(forms, form)
		}
	}
	for _, v := range []string{secret, StripHidden(secret)} {
		lf := lfNewlines.Replace(v)
		for _, form := range []string{v, lf, strings.ReplaceAll(lf, "\n", "\r\n")} {
			add(form)
			add(strings.TrimRightFunc(form, unicode.IsSpace))
		}
		for _, piece := range secretPieces(trimmedLines(v)) {
			add(piece)
		}
	}
	for _, form := range slices.Clone(forms) {
		add(jsonEscapes.Replace(form))
	}
	return forms
}

// jsonEscapes는 글을 JSON 문자열 안에 적는 꼴로 바꾼다. JSON이 꼭 바꾸게 한 글자만 바꾼다. Rust serde_json과 같다.
var jsonEscapes = func() *strings.Replacer {
	pairs := []string{`"`, `\"`, `\`, `\\`, "\b", `\b`, "\t", `\t`, "\n", `\n`, "\f", `\f`, "\r", `\r`}
	for c := range byte(0x20) {
		if !slices.Contains(pairs, string(rune(c))) {
			pairs = append(pairs, string(rune(c)), fmt.Sprintf(`\u%04x`, c))
		}
	}
	return strings.NewReplacer(pairs...)
}()

// RedactLogf는 글에 든 비밀값을 가린 뒤 logf로 남기는 진행 로그 함수다.
func RedactLogf(secrets map[string]string, logf func(format string, args ...any)) func(format string, args ...any) {
	d := Deps{Secrets: secrets}
	return func(format string, args ...any) { logf("%s", d.redact(fmt.Sprintf(format, args...))) }
}
