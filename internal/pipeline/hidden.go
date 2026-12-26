package pipeline

import (
	"cmp"
	"regexp"
	"slices"
	"strings"
	"unicode"
	"unicode/utf8"
)

// span은 글의 한 구간 [start, end)이다. 바이트로 센다.
type span struct{ start, end int }

var htmlComment = regexp.MustCompile(`(?s)<!--.*?(-->|\z)`)

// StripHidden은 어디에 적든 사람 눈에 보이지 않는 글을 지운다: HTML 주석, 폭 없는 문자·방향 제어 같은 서식 문자,
// 유니코드가 화면에 그리지 말라고 정한 문자(기본 무시 문자), 제어 문자.
// 일감 제목이나 비밀값처럼 Markdown으로 그리지 않는 글에 쓴다.
func StripHidden(s string) string {
	return stripInvisible(cut(s, comments(s)))
}

// Sanitize는 Markdown으로 그리는 글에서 사람 눈에 보이지 않는 글을 지운다.
// StripHidden이 지우는 것에 더해 화면에 나오지 않는 링크 정의를 지운다.
// 일감 화면에서 안 보이는 글이 에이전트에게만 읽히는 일을 막는다.
// 코드 블록과 인라인 코드 안의 `<!--`는 화면에 나오므로 주석으로 보지 않는다(markdownComments).
// 화면에서 코드 블록 안이던 줄은 지운 뒤에도 코드 블록 밖의 글로 읽히지 않는다(keepInCode).
func Sanitize(s string) string {
	text := normalizeNewlines(s)
	var hidden []span
	for _, c := range markdownComments(text, readLines(text)) {
		hidden = append(hidden, c.span)
	}
	// 주석과 링크 정의는 둘 다 원래 글에서 찾아 함께 지운다. 하나를 먼저 지우면 겹친 자리에서 나머지의 모양이 깨져 숨은 글이 남는다.
	spans := append(hiddenDefinitions(text, hidden), hidden...)
	removed := make([]bool, len(s))
	for _, sp := range spans {
		for i := sp.start; i < sp.end; i++ {
			removed[i] = true
		}
	}
	return keepInCode(s, removed, stripInvisible(cut(s, spans)))
}

func comments(s string) []span {
	var out []span
	for _, m := range htmlComment.FindAllStringIndex(s, -1) {
		out = append(out, span{m[0], m[1]})
	}
	return out
}

// cut은 구간들을 뺀 글이다. 구간은 겹쳐도 된다.
func cut(s string, spans []span) string {
	spans = slices.Clone(spans)
	slices.SortFunc(spans, func(a, b span) int { return cmp.Compare(a.start, b.start) })
	var b strings.Builder
	at := 0
	for _, sp := range spans {
		if sp.start > at {
			b.WriteString(s[at:sp.start])
		}
		at = max(at, sp.end)
	}
	b.WriteString(s[at:])
	return b.String()
}

const (
	textSelector  = '\uFE0E'
	emojiSelector = '\uFE0F'
	keycap        = '\u20E3'
)

// stripInvisible은 보이지 않는 문자를 지운다. 이모지의 모양을 고르는 문자는 이모지 바로 뒤의 하나만 남긴다.
// 아무 데나 남기면 두 선택 문자를 늘어놓아 숨은 글을 적을 수 있다.
func stripInvisible(s string) string {
	var b strings.Builder
	prev := rune(-1)
	for i, r := range s {
		if !invisible(r) || selects(prev, r, s[i:]) {
			b.WriteRune(r)
		}
		prev = r
	}
	return b.String()
}

func invisible(r rune) bool {
	if r == '\n' || r == '\t' {
		return false
	}
	return unicode.In(r, unicode.Cf, unicode.Cc, unicode.Other_Default_Ignorable_Code_Point, unicode.Variation_Selector)
}

// selects는 r이 바로 앞 글자의 이모지 모양을 고르는 문자인지다. rest는 r부터의 글이다.
func selects(prev, r rune, rest string) bool {
	switch {
	case r != textSelector && r != emojiSelector:
		return false
	case strings.ContainsRune("0123456789#*", prev):
		return strings.HasPrefix(rest, string(emojiSelector)+string(keycap))
	}
	return emojiBase(prev)
}

// emojiBase는 이모지 모양을 고를 수 있는 글자가 든 구간이다(유니코드 emoji-variation-sequences.txt).
// 화살표와 기호 구간은 통째로 넣는다. 표의 판이 달라도 Go와 Rust가 같게 읽는다.
func emojiBase(r rune) bool {
	switch r {
	case 0xA9, 0xAE, 0x203C, 0x2049, 0x2122, 0x2139, 0x24C2, 0x3030, 0x303D, 0x3297, 0x3299:
		return true
	}
	return 0x2190 <= r && r <= 0x23FF || 0x25A0 <= r && r <= 0x27BF || 0x2900 <= r && r <= 0x297F ||
		0x2B00 <= r && r <= 0x2BFF || 0x1F000 <= r && r <= 0x1FAFF
}

var (
	// 줄 앞의 들여쓰기, 인용 표시, 목록 기호, 각주 머리. 링크 정의는 이 안쪽에서도 화면에 나오지 않는다.
	blockPrefix = regexp.MustCompile(`^(?:[ \t]*(?:>|(?:[-*+]|[0-9]{1,9}[.)])(?:[ \t]|$)|\[\^[^\] \t]+\]:))*[ \t]*`)
	fenceLine   = regexp.MustCompile("^(?:(`{3,})[^`]*|(~{3,}).*)$")
	// 링크 정의 하나: 이름, 주소, 있으면 제목. 이름과 제목은 여러 줄이어도 되고, 뒤에 다른 글이 있으면 정의가 아니다.
	definition = regexp.MustCompile(`^\[((?:\\(?s:.)|[^\[\]\\])+)\]:[ \t]*(?:\n[ \t>]*)?` +
		`(<(?:\\[^\n]|[^<>\\\n])*>|[^ \t\n<][^ \t\n]*)` +
		`(?:(?:[ \t]+(?:\n[ \t>]*)?|\n[ \t>]*)(?:` + quoted(`"`, `"`, `"`) + `|` + quoted(`'`, `'`, `'`) + `|` + quoted(`\(`, `()`, `\)`) + `))?` +
		`[ \t]*(?:\n|\z)`)
	blankLine = regexp.MustCompile(`\n[ \t>]*\n`)
	reference = regexp.MustCompile(`\[((?:\\(?s:.)|[^\[\]\\])+)\]`)
)

// quoted는 링크 정의의 제목 하나를 읽는 정규식이다. marks는 안에서 역슬래시를 붙여야 하는 글자다. 빈 줄은 담지 못한다.
func quoted(open, marks, end string) string {
	escaped := `\\[` + marks + `]`
	return open + `(?:` + escaped + `|[^\n` + marks + `]|\n[ \t>]*(?:` + escaped + `|[^ \t\n` + marks + `]))*(?:\n[ \t>]*)?` + end
}

// linkDefinition은 글에서 찾은 링크 정의다. address는 주소가 끝나는 자리다.
type linkDefinition struct {
	span
	label   string
	address int
}

// hiddenDefinitions는 링크 정의에서 화면에 나오지 않는 구간이다.
// 다른 곳에서 쓰는 이름의 첫 정의는 주소까지 남기고 제목만 지운다. 나머지 정의는 통째로 지운다.
// text는 줄바꿈을 LF로 맞춘 글이다.
func hiddenDefinitions(text string, comments []span) []span {
	defs := definitions(text, comments)
	if len(defs) == 0 {
		return nil
	}
	whole := slices.Clone(comments)
	for _, d := range defs {
		whole = append(whole, d.span)
	}
	used := map[string]bool{}
	for _, m := range reference.FindAllStringSubmatch(cut(text, whole), -1) {
		used[foldLabel(m[1])] = true
	}
	var out []span
	for _, d := range defs {
		label := foldLabel(d.label)
		if used[label] {
			d.start = d.address
			used[label] = false // 같은 이름은 첫 정의만 쓰인다
		}
		out = append(out, d.span)
	}
	return out
}

func foldLabel(label string) string {
	return strings.ToLower(strings.Join(strings.Fields(label), " "))
}

// normalizeNewlines는 줄바꿈을 길이를 바꾸지 않고 LF로 맞춘다. CRLF의 CR은 줄 끝의 빈칸이 된다.
func normalizeNewlines(s string) string {
	b := []byte(s)
	for i, c := range b {
		if c != '\r' {
			continue
		}
		b[i] = '\n'
		if i+1 < len(b) && b[i+1] == '\n' {
			b[i] = ' '
		}
	}
	return string(b)
}

// definitions는 GitHub이 링크 정의로 읽어 화면에 내지 않는 자리를 찾는다. 코드 블록 안과 문단 가운데의 같은 글은 화면에 나오므로 뺀다.
// Markdown 전체를 읽지는 않는다. 코드 블록이나 문단인지 확실하지 않으면 정의로 본다(보이는 글이 지워질 수는 있어도 숨은 글은 남지 않는다).
func definitions(text string, comments []span) []linkDefinition {
	var out []linkDefinition
	fence := ""        // 열린 코드 블록의 울타리
	paragraph := false // 앞줄이 문단이다. 정의는 문단을 끊지 못한다
	nested := false    // 목록이나 인용이 나왔다. 그 뒤의 들여쓰기는 코드 블록이 아닐 수 있다
	unsure := false    // 울타리의 짝을 믿을 수 없다. 이 뒤로는 코드 블록으로 보지 않는다
	until := 0         // 마지막으로 찾은 정의의 다음 줄. 정의 바로 뒤의 들여쓴 줄은 코드 블록을 열지 못한다
	for at := 0; at < len(text); {
		line, _, _ := strings.Cut(text[at:], "\n")
		prefix := blockPrefix.FindString(line)
		body := line[len(prefix):]
		start := at + len(prefix)
		inParagraph, afterDefinition := paragraph, 0 < until && at <= until
		paragraph = false
		at += len(line) + 1

		if fence != "" {
			if closesFence(line, fence) {
				fence = ""
			}
			continue
		}
		// 여러 줄인 정의도 다음 줄부터 다시 본다. 울타리나 목록이 정의를 끊었으면 그 줄이 새 블록을 연다.
		read := func() {
			if d, next, ok := readDefinition(text, start); ok {
				out, until = append(out, d), max(until, next)
			}
		}
		opens := strings.HasPrefix(body, "[")
		marked := strings.Trim(prefix, " \t") != ""
		nested = nested || marked
		fenced := fenceLine.FindStringSubmatch(body)
		if i := slices.IndexFunc(comments, func(c span) bool { return c.start <= start && start < c.end }); i >= 0 {
			// 주석으로 보인 것이 GitHub에서는 주석이 아닐 수 있다(`<!-->`, 문장 뒤의 `<!--`).
			// 그러면 정의가 주석 밖까지 이어지고, 여기서 열린 울타리나 HTML 블록이 뒤쪽 울타리의 짝을 바꾼다.
			if opens {
				read()
			}
			unsure = unsure || fenced != nil || strings.HasPrefix(body, "<") && comments[i].start < start
			continue
		}
		inParagraph = inParagraph && !marked
		if blank(body) {
			continue
		}
		if !nested && !afterDefinition && (len(prefix) >= 4 || strings.Contains(prefix, "\t")) {
			paragraph = inParagraph && !strings.Contains(body, ">")
			continue
		}
		if fenced != nil {
			// 들여쓴 울타리는 목록이나 HTML 안의 것일 수 있어 어디서 닫히는지 알 수 없다.
			unsure = unsure || prefix != ""
			if !unsure {
				fence = fenced[1] + fenced[2]
			}
			continue
		}
		if body[0] == '<' {
			unsure = true // HTML 블록 안의 울타리는 코드 블록을 열지 않는다
			continue
		}
		if opens && !inParagraph {
			read()
		}
		first, _ := utf8.DecodeRuneInString(body)
		// 들여쓴 줄과 기호 뒤의 글은 목록이나 인용 안의 코드일 수 있고, `>`가 든 줄은 HTML 블록을 닫는 줄일 수 있다. 그 뒤는 새 블록이다.
		paragraph = at > until && !strings.Contains(body, ">") && (prefix == "" && unicode.IsLetter(first) || inParagraph && opens)
	}
	return out
}

// readDefinition은 start에서 시작하는 링크 정의를 읽는다. end는 다음 줄의 자리다.
func readDefinition(text string, start int) (d linkDefinition, end int, ok bool) {
	m := definition.FindStringSubmatchIndex(text[start:])
	if m == nil {
		return d, 0, false
	}
	label := text[start+m[2] : start+m[3]]
	if blank(label) || blankLine.MatchString(label) {
		return d, 0, false
	}
	end = start + m[1]
	last := end
	if text[last-1] == '\n' {
		last--
	}
	return linkDefinition{span{start, last}, label, start + m[5]}, end, true
}

func closesFence(line, fence string) bool {
	inner := strings.TrimLeft(line, " ")
	rest := strings.TrimLeft(inner, fence[:1])
	return len(line)-len(inner) < 4 && len(inner)-len(rest) >= len(fence) && strings.Trim(rest, " \t") == ""
}
