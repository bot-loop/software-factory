package pipeline

import (
	"iter"
	"slices"
	"strings"
)

// textLine은 원래 글의 한 줄이다. 줄바꿈은 넣지 않는다.
type textLine struct {
	span
	kind lineKind
	raw  bool // HTML 블록의 줄이다. 적은 HTML이 그대로 화면의 HTML이 된다
	join bool // 앞줄과 같은 문단이나 HTML 블록에 든다
	note bool // 각주 안이다
}

// readLines는 줄바꿈을 LF로 맞춘 글의 줄마다 블록을 읽는다.
func readLines(text string) []textLine {
	var out []textLine
	var b blockReader
	at := 0
	for line := range strings.SplitSeq(text, "\n") {
		kind := b.next(line)
		out = append(out, textLine{span{at, at + len(line)}, kind, b.raw, b.join, b.inNote()})
		at += len(line) + 1
	}
	return out
}

// comment는 주석으로 보고 지우는 구간이다. shown은 그 가운데 GitHub 화면에서도 지워지는 것이 확실한 끝이다.
// 확실하지 않으면 start와 같다.
type comment struct {
	span
	shown int
}

const (
	commentOpen  = "<!--"
	commentClose = "-->"
)

// markdownComments는 Markdown으로 그리는 글에서 HTML 주석의 구간을 찾는다. 코드 블록과 인라인 코드 안의 `<!--`는 화면에 나오는 글자라 주석이 아니다.
// 문장 안에서 짝이 없는 `<!--`도 화면에는 나오지만 주석으로 보고 지운다. 그래서 범위 절이 달라지면 keepScope가 일감을 멈춘다.
func markdownComments(text string, lines []textLine) []comment {
	code, sure := inlineCode(text, lines)
	var out []comment
	n := 0
	for at := 0; ; {
		i := strings.Index(text[at:], commentOpen)
		if i < 0 {
			return out
		}
		start := at + i
		for lines[n].end < start {
			n++
		}
		line := lines[n]
		c := comment{span: span{start, len(text)}, shown: start}
		inside := slices.IndexFunc(code, func(s span) bool { return s.start <= start && start < s.end })
		switch {
		case line.raw:
			c.end = rawCommentEnd(text, lines[n:], start)
			c.shown = min(c.end, blockEnd(lines[n:]))
		case line.kind == lineCode:
			at = start + len(commentOpen)
			continue
		case line.kind == lineOpens:
			// 여는 울타리 뒤의 글은 화면에 나오지 않는다
			c.end = line.end
			if j := strings.Index(text[start+len(commentOpen):line.end], commentClose); j >= 0 {
				c.end = start + len(commentOpen) + j + len(commentClose)
			}
			c.shown = c.end
		case inside >= 0:
			at = code[inside].end
			continue
		default:
			if j := strings.Index(text[start+len(commentOpen):], commentClose); j >= 0 {
				c.end = start + len(commentOpen) + j + len(commentClose)
			}
			if slices.Contains(sure, c.span) {
				c.shown = c.end
				break
			}
			// 사이에 HTML 블록의 주석이 있으면 거기까지다. 그 주석은 여기서 찾은 `-->`로 닫히지 않을 수 있다
			c.end = rawCommentStart(text, lines[n:], c.end)
		}
		out, at = append(out, c), c.end
	}
}

// rawCommentEnd는 HTML 블록에서 연 주석의 끝이다. 문장이나 코드에 적은 `-->`는 화면의 HTML에서 `--&gt;`가 되어 주석을 닫지 못한다.
// GitHub은 각주를 글의 끝으로 옮기거나 내지 않으므로 각주의 `-->`는 본문의 주석을, 본문의 `-->`는 각주의 주석을 닫지 못한다.
// 다른 각주와의 순서는 부르는 차례라서 각주의 주석은 같은 블록 안에서만 닫힌 것으로 본다.
// lines의 첫 줄에 start가 있다.
func rawCommentEnd(text string, lines []textLine, start int) int {
	for _, whole := range []string{"<!-->", "<!--->"} {
		if strings.HasPrefix(text[start:], whole) {
			return start + len(whole)
		}
	}
	at := start + len(commentOpen)
	for i, l := range lines {
		if lines[0].note && i > 0 && !l.join {
			break
		}
		if from := max(l.start, at); l.raw && l.note == lines[0].note && from <= l.end {
			if j := strings.Index(text[from:l.end], commentClose); j >= 0 {
				return from + j + len(commentClose)
			}
		}
	}
	return len(text)
}

// rawCommentStart는 end 앞의 HTML 블록에서 처음 여는 주석의 자리다. 없으면 end다.
func rawCommentStart(text string, lines []textLine, end int) int {
	for _, l := range lines {
		if l.start >= end {
			break
		}
		if i := strings.Index(text[l.start:l.end], commentOpen); l.raw && i >= 0 {
			return l.start + i
		}
	}
	return end
}

// blockEnd는 첫 줄이 든 문단이나 HTML 블록이 끝나는 자리다.
func blockEnd(lines []textLine) int {
	n := 1
	for n < len(lines) && lines[n].join {
		n++
	}
	return lines[n-1].end
}

// inlineCode는 인라인 코드가 확실한 구간과, 한 문단 안에서 닫혀 주석이 확실한 구간을 찾는다.
func inlineCode(text string, lines []textLine) (code, sure []span) {
	for n := 0; n < len(lines); {
		end := blockEnd(lines[n:])
		if l := lines[n]; l.kind == lineProse && !l.raw {
			c, s := scanInline(text, span{l.start, end})
			code, sure = append(code, c...), append(sure, s...)
		}
		for n++; n < len(lines) && lines[n].join; n++ {
		}
	}
	return code, sure
}

// maxBackticks보다 긴 백틱 묶음은 GitHub이 코드로 읽지 않는다.
const maxBackticks = 80

// scanInline은 문단 하나를 앞에서부터 읽는다. 태그, 링크 주소, 표의 칸처럼 백틱보다 먼저 읽히는 것이 나오면
// 그 뒤로는 어느 백틱이 짝인지 확실하지 않아 멈춘다. 코드로 잘못 보면 숨은 글이 남기 때문이다.
func scanInline(text string, p span) (code, sure []span) {
	for at := p.start; at < p.end; {
		rest := text[at:p.end]
		switch {
		case rest[0] == '\\' && len(rest) > 1 && isPunct(rest[1]):
			at += 2
		case rest[0] == '`':
			n := backticks(rest)
			size := codeSize(rest, n)
			// 짝이 없는 백틱 뒤에서는 GitHub이 같은 길이의 둘째 코드부터 글자로 읽는다
			if size == n || n > maxBackticks || strings.ContainsAny(rest[:size], "\n|") {
				return code, sure
			}
			code = append(code, span{at, at + size})
			at += size
		case strings.HasPrefix(rest, commentOpen):
			j := strings.Index(rest[len(commentOpen):], commentClose)
			size := len(commentOpen) + j + len(commentClose)
			// `--->`에서는 GitHub이 주석을 닫지 않고 뒤의 `-->`까지 HTML로 읽는다
			if j < 0 || j > 0 && rest[len(commentOpen)+j-1] == '-' || strings.HasPrefix(rest, "<!-->") || strings.HasPrefix(rest, "<!--->") || strings.Contains(rest[:size], "|") {
				return code, sure
			}
			sure = append(sure, span{at, at + size})
			at += size
		case rest[0] == '<' || linkNext(rest):
			return code, sure
		case strings.HasPrefix(rest, "://") || strings.HasPrefix(rest, "www."):
			// 주소는 빈칸이나 `<`까지다
			size := len(rest)
			if i := strings.IndexAny(rest, " \t\n<"); i >= 0 {
				size = i
			}
			if strings.ContainsAny(rest[:size], "`]\\") {
				return code, sure
			}
			at += size
		default:
			at++
		}
	}
	return code, sure
}

func isPunct(c byte) bool {
	return '!' <= c && c <= '/' || ':' <= c && c <= '@' || '[' <= c && c <= '`' || '{' <= c && c <= '~'
}

// linkNext는 `]` 뒤에 링크의 주소나 이름이 오는지다.
func linkNext(s string) bool {
	return len(s) > 1 && s[0] == ']' && strings.IndexByte("([:", s[1]) >= 0
}

func backticks(s string) int { return len(s) - len(strings.TrimLeft(s, "`")) }

// codeSize는 백틱 n개로 연 인라인 코드의 길이다. 같은 길이의 백틱이 뒤에 없으면 코드가 아니고 n이다.
func codeSize(s string, n int) int {
	for at := n; at < len(s); {
		i := strings.IndexByte(s[at:], '`')
		if i < 0 {
			break
		}
		at += i
		m := backticks(s[at:])
		at += m
		if m == n {
			return at
		}
	}
	return n
}

// lostScopeItem은 화면에 보이는 범위 절을 숨은 글을 지운 글에 그대로 남기지 못했다는 항목이다. 이 항목이 있는 일감은 AllowedPathProblem이 멈춘다.
const (
	lostScopeItem    = "고쳐도 되는 경로: (화면과 다름)"
	lostScopeSection = "## 범위\n\n- " + lostScopeItem + "\n\n"
	// noteScopeSection은 지운 글에 각주의 범위가 남지 않았을 때 앞에 붙여 scopeInNote가 알아보게 한다.
	noteScopeSection = "[^범위]:\n    - 고쳐도 되는 경로: (각주에 있음)\n\n"
)

// keepScope는 clean의 범위가 화면에 보이는 것과 다르면 lostScopeSection을 앞에 붙인다.
// 허용 경로가 사라지면 범위를 검사하지 않으므로, 사람이 본 제한이 풀린 채로 구현이 돌게 된다.
func keepScope(raw, clean string) string {
	text := normalizeNewlines(raw)
	// 화면의 각주에 있던 범위가 지운 뒤에는 각주 밖의 `| ` 줄이 되어도 멈춘다
	if scopeInNote(shownLines(text, true)) && !scopeInNote(noteLines(clean)) {
		return noteScopeSection + clean
	}
	shown, problem := scopeOf(shownLines(text, false))
	if len(shown) == 0 && problem == "" {
		return clean
	}
	paths, after := scopeOf(proseLines(clean))
	if slices.Equal(paths, shown) && after == problem {
		return clean
	}
	return lostScopeSection + clean
}

// shownLines는 화면에서 코드 블록 밖에 있는 줄이다. inNote면 각주 안의 줄만, 아니면 각주 밖의 줄만이다. 화면에서 지워지는 것이 확실한 주석만 뺀다.
// 제목과 목록 항목은 문장 안의 주석을 끊으므로 짝이 없는 `<!--` 뒤에서도 화면에 나온다.
func shownLines(text string, inNote bool) iter.Seq[string] {
	return func(yield func(string) bool) {
		lines := readLines(text)
		var cuts []span
		for _, c := range markdownComments(text, lines) {
			cuts = append(cuts, span{c.start, c.shown})
		}
		for n := 0; n < len(lines); n++ {
			first := lines[n]
			end := first.end
			// 주석이 삼킨 줄바꿈은 앞뒤 줄을 잇는다
			for _, c := range cuts {
				for c.start <= end && end < c.end {
					n++
					end = lines[n].end
				}
			}
			if first.kind != lineProse || first.note != inNote {
				continue
			}
			var here []span
			for _, c := range cuts {
				if first.start <= c.start && c.end <= end {
					here = append(here, span{c.start - first.start, c.end - first.start})
				}
			}
			line := stripInvisible(cut(text[first.start:end], here))
			// 숨은 글을 지운 뒤에야 제목이나 항목이 되는 줄은 화면에서는 문장이다
			if grants(line) && !grants(text[first.start:first.end]) {
				continue
			}
			if !yield(line) {
				return
			}
		}
	}
}
