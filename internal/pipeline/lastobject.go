package pipeline

import (
	"encoding/json"
	"regexp"
	"strings"
)

// keyedBrace는 이름과 쌍점이 이어져 객체의 시작으로 보는 `{`다. 이름의 따옴표가 틀린 것도 객체로 본다.
// `{중괄호}`나 `if x {`처럼 설명 글에 든 중괄호는 맞지 않는다.
var keyedBrace = regexp.MustCompile(`^\{[ \t\r\n]*(?:"(?:[^"\\]|\\[^\n])*"|["']?[A-Za-z_][A-Za-z0-9_]*["']?)[ \t\r\n]*:`)

// lastObject는 답을 끝맺는 가장 바깥의 JSON 객체다. 없으면 빈 글이다.
// 앞에서부터 읽으며 객체를 통째로 넘겨서 안쪽 객체와 문자열 속의 `{`를 시작으로 세지 않는다.
// 마지막 객체가 잘렸거나 해석되지 않거나 뒤에 다른 글이 있으면 앞이나 안쪽의 객체를 대신 쓰지 않는다.
// 뒤에는 공백과 코드 블록을 닫는 기호만 올 수 있다. Rust judge::answer의 last_object와 같다.
func lastObject(answer string) string {
	last, rest := "", answer
	for {
		start := strings.IndexByte(rest, '{')
		if start < 0 {
			break
		}
		rest = rest[start:]
		var object json.RawMessage
		if json.NewDecoder(strings.NewReader(rest)).Decode(&object) == nil {
			last, rest = string(object), rest[len(object):]
			continue
		}
		if !keyedBrace.MatchString(rest) {
			// `{` 바로 뒤에서 잘린 객체일 수 있어 앞에서 읽은 것을 버린다
			last, rest = "", rest[1:]
			continue
		}
		end := closingBrace(rest)
		if end < 0 {
			return "" // 잘린 객체다. 뒤에 읽히는 객체가 있어도 그 안쪽이다
		}
		last, rest = "", rest[end:]
	}
	if strings.Trim(rest, " \t\r\n`~") != "" {
		return ""
	}
	return last
}

// closingBrace는 text 맨 앞의 `{`를 닫는 `}`의 바로 뒤 자리다. 큰따옴표 안의 중괄호는 세지 않는다. 닫히지 않으면 -1이다.
func closingBrace(text string) int {
	depth, quoted, escaped := 0, false, false
	for i := range len(text) {
		c := text[i]
		switch {
		case escaped:
			escaped = false
		case quoted && c == '\\':
			escaped = true
		case c == '"':
			quoted = !quoted
		case quoted:
		case c == '{':
			depth++
		case c == '}':
			if depth--; depth == 0 {
				return i + 1
			}
		}
	}
	return -1
}
