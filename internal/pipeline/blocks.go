package pipeline

import (
	"iter"
	"regexp"
	"slices"
	"strings"
)

// lineKind는 GitHub 화면에서 그 줄이 코드 블록과 어떤 사이인지다.
type lineKind int

const (
	lineProse  lineKind = iota // 코드 블록 밖
	lineCode                   // 코드 블록 안
	lineOpens                  // 울타리를 여는 줄
	lineCloses                 // 울타리를 닫는 줄
)

// blockReader.nest에서 인용과 각주를 뜻한다. 목록 항목은 안쪽 글의 들여쓰기(1 이상)로 적는다.
const (
	quoteBlock = 0
	noteBlock  = -1
)

// noteIndent는 각주 안쪽 글의 들여쓰기다.
const noteIndent = 4

// maxOpens는 GitHub이 목록 항목과 각주를 더 열지 않는, 한 줄에서 연 블록 수다. 인용도 이 수에 들지만 인용은 계속 열린다.
const maxOpens = 99

// blockReader는 Markdown을 한 줄씩 읽어 코드 블록 안의 줄을 가린다. 빈 값이 글의 시작이다.
// 블록의 규칙은 CommonMark(https://spec.commonmark.org/0.31.2/#blocks-and-inlines)와 GitHub의 각주를 따른다.
// 인용이나 목록 항목이 끝나면 그 안의 코드 블록도 끝나므로 감싼 블록을 함께 센다.
type blockReader struct {
	nest      []int          // 열린 인용, 각주, 목록 항목. 바깥 것이 앞이다
	empty     bool           // 마지막 목록 항목이 아직 기호뿐이다. 다음 줄이 비면 항목이 끝난다
	fence     string         // 열린 코드 블록의 울타리
	html      *regexp.Regexp // 열린 HTML 블록이 끝나는 줄
	pre       bool           // 그 HTML 블록이 <pre>처럼 안의 글을 그대로 둔다
	paragraph bool           // 앞줄이 문단이다
	columns   int            // 그 문단의 마지막 줄을 표의 머리로 볼 때의 칸 수
	table     bool           // 앞줄이 표다. 문단과 달리 들여쓴 줄이 이어지지 않는다
	raw       bool           // 방금 읽은 줄이 HTML 블록의 줄이다
	join      bool           // 방금 읽은 줄이 앞줄의 문단이나 HTML 블록에 이어진다
}

var (
	atxHeading    = regexp.MustCompile(`^#{1,6}(?: |$)`)
	setextLine    = regexp.MustCompile(`^(?:=+|-+) *$`)
	thematicBreak = regexp.MustCompile(`^(?:(?:\* *){3,}|(?:- *){3,}|(?:_ *){3,})$`)
	listMarker    = regexp.MustCompile(`^(?:[-+*]|([0-9]{1,9})[.)])( +|$)`)
	tableRule     = regexp.MustCompile(`^\|? *:?-+:? *(?:\| *:?-+:? *)*\|? *$`)
	footnoteHead  = regexp.MustCompile(`^\[\^[^\] ]+\]: *`)
	rawHTML       = regexp.MustCompile(`(?i)^<(?:script|pre|style|textarea)(?:[ >]|$)`)
	blankEnd      = regexp.MustCompile(`^ *$`)
	// 여는 꼴과 그 블록이 끝나는 줄. 앞의 것부터 본다
	htmlBlocks = []struct{ start, end *regexp.Regexp }{
		{rawHTML, regexp.MustCompile(`(?i)</(?:script|pre|style|textarea)>`)},
		{regexp.MustCompile(`^<!--`), regexp.MustCompile(`-->`)},
		{regexp.MustCompile(`^<\?`), regexp.MustCompile(`\?>`)},
		{regexp.MustCompile(`^<!\[CDATA\[`), regexp.MustCompile(`\]\]>`)},
		{regexp.MustCompile(`^<![A-Za-z]`), regexp.MustCompile(`>`)},
		{regexp.MustCompile(`(?i)^</?(?:address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|nav|noframes|ol|optgroup|option|p|param|search|section|source|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?: |/?>|$)`), blankEnd},
	}
	// 태그 하나뿐인 줄도 HTML 블록을 열지만 문단을 끊지는 못한다
	htmlTagLine = regexp.MustCompile(`^(?:<[A-Za-z][A-Za-z0-9-]*(?: +[A-Za-z_:][A-Za-z0-9_.:-]*(?: *= *(?:[^ "'=<>` + "`" + `]+|'[^']*'|"[^"]*"))?)* */?>|</[A-Za-z][A-Za-z0-9-]* *>) *$`)
)

// next는 다음 줄을 읽는다.
func (b *blockReader) next(line string) lineKind {
	rest := expandTabs(strings.TrimSuffix(line, "\r"))
	b.raw, b.join = false, false
	depth := 0
	for ; depth < len(b.nest); depth++ {
		inner, ok := b.inside(rest, b.nest[depth], b.empty && depth == len(b.nest)-1)
		if !ok {
			break
		}
		rest = inner
	}
	b.empty = b.empty && depth == len(b.nest) && strings.TrimLeft(rest, " ") == ""
	if depth < len(b.nest) {
		b.fence, b.html = "", nil // 감싼 블록과 함께 끝난다
	}
	switch {
	case b.fence != "" && closesFence(rest, b.fence):
		b.fence = ""
		return lineCloses
	case b.fence != "":
		return lineCode
	case b.html != nil:
		b.raw, b.join = true, true
		kind := lineProse
		if b.pre {
			kind = lineCode
		}
		if b.html.MatchString(rest) {
			b.html = nil
		}
		return kind
	}

	paragraph := b.paragraph // 이 줄이 이어 쓸 수 있는 문단이 있다
	table := b.table && depth == len(b.nest)
	b.paragraph, b.table = false, false
	opened := 0 // 이 줄에서 연 블록 수
	open := func(width int) {
		b.nest = append(b.nest[:depth], width)
		depth++
		paragraph, table = false, false
		opened++
	}
	for {
		body := strings.TrimLeft(rest, " ")
		indent := len(rest) - len(body)
		interrupts := paragraph && depth == len(b.nest)
		if body == "" {
			b.nest = b.nest[:depth]
			return lineProse
		}
		if indent >= 4 {
			if paragraph {
				break
			}
			b.nest = b.nest[:depth]
			return lineCode
		}
		if body[0] == '>' {
			open(quoteBlock)
			rest = strings.TrimPrefix(body[1:], " ")
			continue
		}
		if m := fenceLine.FindStringSubmatch(body); m != nil {
			b.nest, b.fence = b.nest[:depth], m[1]+m[2]
			return lineOpens
		}
		if b.opensHTML(body, interrupts) {
			b.nest, b.raw = b.nest[:depth], true
			return lineProse
		}
		if interrupts && setextLine.MatchString(body) {
			return lineProse
		}
		if atxHeading.MatchString(body) || thematicBreak.MatchString(body) {
			b.nest = b.nest[:depth]
			return lineProse
		}
		if m := footnoteHead.FindString(body); m != "" && opened < maxOpens {
			open(noteBlock)
			rest = body[len(m):]
			continue
		}
		m := listMarker.FindStringSubmatch(body)
		if m == nil || opened >= maxOpens {
			table = table || interrupts && b.columns == columns(body) && tableRule.MatchString(body)
			break
		}
		inner := body[len(m[0]):]
		if interrupts && (inner == "" || m[1] != "" && strings.TrimLeft(m[1], "0") != "1") {
			break
		}
		width := indent + len(m[0])
		if spaces := len(m[2]); inner == "" || spaces > 4 {
			// 기호 뒤의 빈칸 하나까지가 항목의 것이고 나머지는 안쪽 글이다
			width -= max(spaces, 1) - 1
			if spaces == 0 {
				width++
			}
			inner = strings.Repeat(" ", max(spaces-1, 0)) + inner
		}
		open(width)
		rest, b.empty = inner, strings.TrimLeft(inner, " ") == ""
	}
	if table {
		b.table = true
		return lineProse
	}
	// 문단이다. 감싼 블록의 표시가 없어도 문단은 이어진다
	if !paragraph {
		b.nest = b.nest[:depth]
	}
	b.join, b.paragraph, b.columns = paragraph, true, columns(rest)
	return lineProse
}

// inNote는 방금 읽은 줄이 각주 안인지다. 각주를 여는 줄도 안이다.
func (b *blockReader) inNote() bool { return slices.Contains(b.nest, noteBlock) }

// columns는 표의 한 줄로 볼 때의 칸 수다. `|` 하나뿐인 줄은 표의 머리가 되지 못한다.
func columns(line string) int {
	if strings.TrimSpace(line) == "|" {
		return 0
	}
	line = strings.TrimPrefix(strings.ReplaceAll(strings.TrimSpace(line), `\|`, ""), "|")
	return strings.Count(strings.TrimSuffix(line, "|"), "|") + 1
}

// inside는 감싼 블록 하나의 표시를 떼어 낸 글이다. 줄이 그 블록 밖이면 ok가 거짓이다.
func (b *blockReader) inside(line string, width int, empty bool) (rest string, ok bool) {
	body := strings.TrimLeft(line, " ")
	indent := len(line) - len(body)
	if width == quoteBlock {
		rest, ok = strings.CutPrefix(body, ">")
		return strings.TrimPrefix(rest, " "), ok && indent < 4
	}
	if width == noteBlock {
		width = noteIndent
	}
	if indent >= width {
		return line[width:], true
	}
	return "", body == "" && !empty
}

// opensHTML은 줄이 HTML 블록을 여는지다. 같은 줄에서 끝나지 않으면 끝나는 꼴을 적어 둔다.
func (b *blockReader) opensHTML(body string, interrupts bool) bool {
	if body[0] != '<' {
		return false
	}
	for _, h := range htmlBlocks {
		if h.start.MatchString(body) {
			if !h.end.MatchString(body) {
				b.html, b.pre = h.end, h.start == rawHTML
			}
			return true
		}
	}
	if interrupts || !htmlTagLine.MatchString(body) {
		return false
	}
	b.html, b.pre = blankEnd, false
	return true
}

// expandTabs는 탭을 네 칸 자리까지의 빈칸으로 바꾼다.
func expandTabs(line string) string {
	if !strings.Contains(line, "\t") {
		return line
	}
	var out strings.Builder
	column := 0
	for _, r := range line {
		if r == '\t' {
			n := 4 - column%4
			out.WriteString("    "[:n])
			column += n
			continue
		}
		out.WriteRune(r)
		column++
	}
	return out.String()
}

// proseLines는 코드 블록과 각주 밖의 줄이다. 일감 글에서 권한과 조건을 읽는 자리는 모두 이것을 거친다.
// GitHub은 부르지 않는 각주와 이름이 같은 둘째 각주를 화면에 내지 않는다. 부르는 각주도 읽지 않는다.
// 닫히지 않은 블록은 그것을 감싼 블록의 끝까지, 감싼 것이 없으면 글의 끝까지다.
func proseLines(body string) iter.Seq[string] {
	return func(yield func(string) bool) {
		var b blockReader
		for line := range strings.SplitSeq(body, "\n") {
			if b.next(line) == lineProse && !b.inNote() && !yield(line) {
				return
			}
		}
	}
}

// noteLines는 각주 안의 줄에서 코드 블록을 뺀 것이다. 권한은 읽지 않고, 범위를 적었는지만 본다(scopeInNote).
func noteLines(body string) iter.Seq[string] {
	return func(yield func(string) bool) {
		var b blockReader
		for line := range strings.SplitSeq(body, "\n") {
			if b.next(line) == lineProse && b.inNote() && !yield(line) {
				return
			}
		}
	}
}

// codeMark는 숨은 글을 지워 코드 블록이나 각주 밖으로 나온 줄의 머리다. 제목, 목록 항목, 울타리, 「테스트 삭제 허용」 줄로 읽히지 않게 한다.
const codeMark = "| "

// keepInCode는 숨은 글을 지우기 전에 코드 블록이나 각주 안이던 줄이 지운 뒤 밖으로 나왔으면 앞에 codeMark를 붙인다.
// 지운 글이 울타리나 각주 머리를 삼키거나 울타리 앞의 글이 지워지면 화면의 코드 블록이 지운 글에서는 다른 자리에서 닫힌다.
// 읽는 데 상관없는 줄은 그대로 둔다.
// raw는 원래 글, removed는 지운 바이트, clean은 지운 뒤의 글이다.
func keepInCode(raw string, removed []bool, clean string) string {
	if raw == clean {
		return clean
	}
	text := normalizeNewlines(raw)
	shown := readLines(text)
	// 지운 뒤의 줄마다 원래 글의 코드 블록 안, 여는 줄, HTML 블록, 각주에서 온 글자가 있는지
	type origin struct{ code, opens, raw, note bool }
	from, line := []origin{{}}, 0
	for i, r := range raw {
		last := &from[len(from)-1]
		switch {
		case removed[i]:
		case r == '\n':
			from = append(from, origin{})
		case r != ' ' && r != '\t' && !invisible(r):
			last.code = last.code || shown[line].kind == lineCode
			last.opens = last.opens || shown[line].kind == lineOpens
			last.raw = last.raw || shown[line].raw
			last.note = last.note || shown[line].note
		}
		if text[i] == '\n' {
			line++
		}
	}
	lines := strings.Split(clean, "\n")
	var reader blockReader
	for i, line := range lines {
		before := reader
		before.nest = slices.Clone(reader.nest)
		kind := reader.next(line)
		pre := reader.raw && !reader.join && reader.html != nil && reader.pre // 이 줄이 <pre>를 열었다
		read := kind == lineProse && !reader.inNote() && grants(line)         // 권한으로 읽히는 줄이다
		code := from[i].code && (kind == lineCloses || pre || read)
		if code || from[i].note && read || kind == lineOpens && !from[i].opens || pre && !from[i].raw {
			reader, lines[i] = before, codeMark+line
			reader.next(lines[i])
		}
	}
	return strings.Join(lines, "\n")
}

// grants는 코드 블록과 각주 밖에서 제목, 목록 항목, 「테스트 삭제 허용」으로 읽히는 줄인지다.
func grants(line string) bool {
	text := strings.TrimSpace(line)
	return headingLine.MatchString(text) || listItem.MatchString(line) || strings.HasPrefix(text, allowTestDeletion)
}
