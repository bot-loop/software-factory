package pipeline

import (
	"strings"
)

// fileHead는 diff에서 파일 하나의 머리(`diff --git`부터 첫 `@@` 전까지)를 읽은 것이다. 경로는 따옴표 표기를 푼 것이다.
// 머리를 읽지 못했으면 unreadable에 `diff --git` 줄이 그대로 있고 경로는 비어 있다.
type fileHead struct {
	from, to   string // 바뀌기 전과 뒤의 경로. 이름을 바꾸거나 베낀 파일만 둘이 다르다
	renamed    bool
	created    bool
	deleted    bool
	unreadable string
}

// fileHeads는 diff의 파일 머리를 나온 순서대로 읽는다. diffLines의 diffFile 줄과 하나씩 짝이 맞는다.
func fileHeads(diff string) []fileHead {
	var heads []fileHead
	var block []string
	flush := func() {
		if len(block) > 0 {
			heads = append(heads, readHead(block))
		}
		block = nil
	}
	for kind, line := range diffLines(diff) {
		switch {
		case kind == diffFile:
			flush()
			block = []string{line}
		case strings.HasPrefix(line, "@@"):
			flush()
		case kind == diffOther && len(block) > 0:
			block = append(block, line)
		}
	}
	flush()
	return heads
}

func readHead(block []string) fileHead {
	names, _ := strings.CutPrefix(block[0], "diff --git ")
	var h fileHead
	var from, to string // git이 적은 그대로의 경로
	for _, line := range block[1:] {
		if name, ok := strings.CutPrefix(line, "rename from "); ok {
			from, h.renamed = name, true
		} else if name, ok := strings.CutPrefix(line, "copy from "); ok {
			from = name
		} else if name, ok := strings.CutPrefix(line, "rename to "); ok {
			to = name
		} else if name, ok := strings.CutPrefix(line, "copy to "); ok {
			to = name
		}
		h.created = h.created || strings.HasPrefix(line, "new file mode")
		h.deleted = h.deleted || strings.HasPrefix(line, "deleted file mode")
	}
	if from == "" && to == "" {
		// 두 이름이 같으므로 줄의 길이로 나눈다. 이름에 ` b/`가 들어 있어도 갈리지 않는다: `a/이름 b/이름`, `"a/이름" "b/이름"`
		if half := len(names) / 2; strings.HasPrefix(names, `"`) {
			from, _ = strings.CutPrefix(names[:half], `"a/`)
			from = `"` + from
		} else {
			from, _ = strings.CutPrefix(names[:half], "a/")
		}
		to = from
	}
	var okFrom, okTo bool
	h.from, okFrom = unquotePath(from)
	h.to, okTo = unquotePath(to)
	// 읽은 경로를 다시 적은 것이 머리 줄과 같아야 믿는다
	if !okFrom || !okTo || names != prefixed("a/", from)+" "+prefixed("b/", to) {
		return fileHead{unreadable: block[0]}
	}
	return h
}

// prefixed는 git이 머리 줄에 적는 꼴이다. 앞에 붙는 글자는 따옴표 안에 들어간다.
func prefixed(prefix, name string) string {
	if inner, ok := strings.CutPrefix(name, `"`); ok {
		return `"` + prefix + inner
	}
	return prefix + name
}

// pathEscapes는 git이 경로에서 백슬래시 뒤에 한 글자로 적는 것이다. 나머지는 세 자리 8진수다.
var pathEscapes = map[byte]byte{
	'a': '\a', 'b': '\b', 't': '\t', 'n': '\n', 'v': '\v', 'f': '\f', 'r': '\r', '"': '"', '\\': '\\',
}

// unquotePath는 git이 따옴표로 감싼 경로를 원래 바이트로 푼다. 따옴표가 없으면 그대로다.
func unquotePath(name string) (string, bool) {
	if !strings.HasPrefix(name, `"`) {
		return name, name != ""
	}
	if len(name) < 3 || !strings.HasSuffix(name, `"`) {
		return "", false
	}
	inner := name[1 : len(name)-1]
	var out []byte
	for i := 0; i < len(inner); i++ {
		if inner[i] == '"' {
			return "", false
		}
		if inner[i] != '\\' {
			out = append(out, inner[i])
			continue
		}
		rest := inner[i+1:]
		if rest == "" {
			return "", false
		}
		if c, ok := pathEscapes[rest[0]]; ok {
			out = append(out, c)
			i++
			continue
		}
		if len(rest) < 3 || rest[0] > '3' {
			return "", false
		}
		var c byte
		for _, digit := range []byte(rest[:3]) {
			if digit < '0' || digit > '7' {
				return "", false
			}
			c = c<<3 | (digit - '0')
		}
		out = append(out, c)
		i += 3
	}
	return string(out), true
}
