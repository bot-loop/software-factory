package main

import (
	"regexp"
	"strings"
)

type document struct {
	name   string // 저장소 기준 경로
	lines  []line // 코드 블록 밖의 줄
	blocks []block
}

type line struct {
	no   int
	text string
}

// block은 울타리 코드 블록이다.
type block struct {
	no     int // 여는 울타리의 줄 번호
	lang   string
	body   string
	marked bool // 바로 앞 줄이 runMarker
}

const runMarker = "<!-- doccheck:run -->"

var fence = regexp.MustCompile("^[ \t]*(`{3,}|~{3,})[ \t]*([^`]*)$")

func parseDocument(name, text string) document {
	d := document{name: name}
	lines := strings.Split(strings.ReplaceAll(text, "\r\n", "\n"), "\n")
	for i := 0; i < len(lines); i++ {
		open := fence.FindStringSubmatch(lines[i])
		if open == nil {
			d.lines = append(d.lines, line{i + 1, lines[i]})
			continue
		}
		b := block{no: i + 1, marked: i > 0 && strings.TrimSpace(lines[i-1]) == runMarker}
		if info := strings.Fields(open[2]); len(info) > 0 {
			b.lang = info[0]
		}
		indent := len(lines[i]) - len(strings.TrimLeft(lines[i], " \t"))
		var body strings.Builder
		for i++; i < len(lines); i++ {
			if closing := strings.TrimSpace(lines[i]); strings.HasPrefix(closing, open[1]) && strings.Trim(closing, open[1][:1]) == "" {
				break
			}
			l := lines[i]
			for n := 0; n < indent && len(l) > 0 && (l[0] == ' ' || l[0] == '\t'); n++ {
				l = l[1:]
			}
			body.WriteString(l + "\n")
		}
		b.body = body.String()
		d.blocks = append(d.blocks, b)
	}
	return d
}

// splitSpans는 줄을 인라인 코드와 그 밖의 글로 나눈다. 밖의 글에서 인라인 코드 자리는 빈칸 하나다.
func splitSpans(s string) (outside string, spans []string) {
	var out strings.Builder
	for {
		i := strings.IndexByte(s, '`')
		if i < 0 {
			break
		}
		n := len(s[i:]) - len(strings.TrimLeft(s[i:], "`"))
		rest := s[i+n:]
		end := closingRun(rest, n)
		if end < 0 {
			out.WriteString(s[:i+n])
			s = rest
			continue
		}
		out.WriteString(s[:i] + " ")
		spans = append(spans, strings.TrimSpace(rest[:end]))
		s = rest[end+n:]
	}
	out.WriteString(s)
	return out.String(), spans
}

// closingRun은 s에서 길이가 정확히 n인 백틱 묶음의 위치다.
func closingRun(s string, n int) int {
	for i := 0; i < len(s); {
		if s[i] != '`' {
			i++
			continue
		}
		j := i
		for j < len(s) && s[j] == '`' {
			j++
		}
		if j-i == n {
			return i
		}
		i = j
	}
	return -1
}
