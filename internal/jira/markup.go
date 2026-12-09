package jira

import (
	"regexp"
	"strings"
)

// Jira REST v2는 이슈 설명과 댓글을 위키 마크업 문자열로 주고받는다.
// 여기서는 일감 글의 관문과 지시에 필요한 것만 바꾼다: 제목, 코드 블록, 인라인 코드, 굵게, 번호 목록.

var (
	wikiHeading = regexp.MustCompile(`^h([1-6])\.\s+(.*)$`)
	wikiCode    = regexp.MustCompile(`^\{(code|noformat)(:[^}]*)?\}$`)
	wikiInline  = regexp.MustCompile(`\{\{([^}]+)\}\}`)
	wikiList    = regexp.MustCompile(`^([*#-]+)\s+(.*)$`)
	mdInline    = regexp.MustCompile("`([^`\n]+)`")
	mdBold      = regexp.MustCompile(`\*\*([^*\n]+)\*\*`)
	mdHeading   = regexp.MustCompile(`^(#{1,6})\s+(.*)$`)
)

// toMarkdown은 Jira 위키 마크업을 마크다운으로 바꾼다. 코드 블록 안은 건드리지 않는다.
func toMarkdown(wiki string) string {
	var out []string
	inCode := false
	for _, line := range strings.Split(strings.ReplaceAll(wiki, "\r\n", "\n"), "\n") {
		trimmed := strings.TrimSpace(line)
		switch {
		case wikiCode.MatchString(trimmed):
			inCode = !inCode
			out = append(out, "```")
		case inCode:
			out = append(out, line)
		default:
			if m := wikiHeading.FindStringSubmatch(trimmed); m != nil {
				line = strings.Repeat("#", int(m[1][0]-'0')) + " " + m[2]
			} else if m := wikiList.FindStringSubmatch(trimmed); m != nil {
				// 표시를 겹쳐 쓴 것이 중첩이다 ("**", "##", "*#"). 그대로 두면 "##"가 마크다운 제목으로 읽힌다.
				marker := "- "
				if strings.HasSuffix(m[1], "#") {
					marker = "1. "
				}
				line = strings.Repeat("  ", len(m[1])-1) + marker + m[2]
			}
			out = append(out, wikiInline.ReplaceAllString(line, "`$1`"))
		}
	}
	return strings.Join(out, "\n")
}

// toWiki는 이 프로그램이 쓰는 마크다운(코멘트, 점검 일감 본문)을 Jira 위키 마크업으로 바꾼다.
func toWiki(markdown string) string {
	var out []string
	inCode := false
	for _, line := range strings.Split(markdown, "\n") {
		trimmed := strings.TrimSpace(line)
		switch {
		case strings.HasPrefix(trimmed, "```") || strings.HasPrefix(trimmed, "~~~"):
			inCode = !inCode
			out = append(out, "{noformat}")
		case inCode:
			out = append(out, line)
		default:
			if m := mdHeading.FindStringSubmatch(trimmed); m != nil {
				line = "h" + string(rune('0'+len(m[1]))) + ". " + m[2]
			}
			line = mdBold.ReplaceAllString(line, "*$1*")
			out = append(out, mdInline.ReplaceAllString(line, "{{$1}}"))
		}
	}
	return strings.Join(out, "\n")
}
