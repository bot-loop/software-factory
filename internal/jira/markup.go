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
	// 줄 머리, 인용, 목록 기호 뒤에서 마크다운의 울타리, HTML 블록, 각주를 여는 글. 둘째 묶음 앞에 역슬래시를 붙이면 글자가 된다.
	mdOpener = regexp.MustCompile("^((?:[ \t]*(?:>|(?:[-*+]|[0-9]{1,9}[.)])(?:[ \t]|$)))*[ \t]*)" +
		"(```|~~~|\\[\\^[^\\] \t]+\\]:|<(?:/?[A-Za-z][A-Za-z0-9-]*(?:[ \t/>]|$)|[?]|![A-Za-z\\[]))")
)

// maxIndent는 마크다운에서 코드 블록이 되지 않는 가장 깊은 들여쓰기다.
const maxIndent = 3

// toMarkdown은 Jira 위키 마크업을 마크다운으로 바꾼다. 코드 블록 안은 건드리지 않는다.
// 블록은 연 것과 이름이 같은 표시에서만 닫고, 마크다운의 울타리는 안에 든 백틱보다 길게 쓴다.
// 안의 글이 블록을 먼저 닫으면 화면의 코드가 일감의 범위나 완료 조건으로 읽힌다.
// 코드 블록 밖의 글은 Jira에서 글자일 뿐이라 마크다운의 울타리, HTML 블록, 주석, 각주를 열지 못하게 한다(plainText).
func toMarkdown(wiki string) string {
	var out []string
	code, opened, fence := "", 0, "" // 열린 블록의 이름, 연 줄의 자리, 울타리
	inList := false                  // 앞줄이 목록 항목이다
	for _, line := range strings.Split(newlines.Replace(wiki), "\n") {
		trimmed := strings.TrimSpace(line)
		block, list := wikiCode.FindStringSubmatch(trimmed), wikiList.FindStringSubmatch(trimmed)
		afterItem := inList
		inList = code == "" && list != nil
		switch {
		case code != "" && trimmed == "{"+code+"}":
			code = ""
			out = append(out, fence)
		case code != "":
			for strings.Contains(line, fence) {
				fence += "`"
			}
			out[opened] = fence
			out = append(out, line)
		case block != nil:
			code, opened, fence = block[1], len(out), "```"
			out = append(out, fence)
		default:
			if m := wikiHeading.FindStringSubmatch(trimmed); m != nil {
				line = strings.Repeat("#", int(m[1][0]-'0')) + " " + m[2]
			} else if list != nil {
				// 표시를 겹쳐 쓴 것이 중첩이다 ("**", "##", "*#"). 그대로 두면 "##"가 마크다운 제목으로 읽힌다.
				marker := "- "
				if strings.HasSuffix(list[1], "#") {
					marker = "1. "
				}
				// 네 칸부터는 마크다운의 코드 블록이라 세 칸까지만 들여 쓴다. 앞 항목의 글이 제목이나 가로줄이면 문단이 이어지지 않는다.
				// 감쌀 항목이 앞에 없으면 들여 쓰지 않는다.
				if afterItem {
					marker = strings.Repeat(" ", min(2*(len(list[1])-1), maxIndent)) + marker
				}
				line = marker + list[2]
			}
			out = append(out, plainText(wikiInline.ReplaceAllString(line, "`$1`")))
		}
	}
	return strings.Join(out, "\n")
}

// newlines는 마크다운이 줄바꿈으로 읽는 것을 모두 LF로 맞춘다.
var newlines = strings.NewReplacer("\r\n", "\n", "\r", "\n")

// plainText는 코드 블록 밖의 한 줄이 마크다운의 블록이나 주석을 열지 못하게 한다.
// 숨은 글 지우기는 역슬래시를 붙인 주석도 지우므로 `<!--`는 점검 출력처럼 빈칸으로 끊는다.
func plainText(line string) string {
	return mdOpener.ReplaceAllString(strings.ReplaceAll(line, "<!--", "<! --"), `$1\$2`)
}

// toWiki는 이 프로그램이 쓰는 마크다운(코멘트, 점검 일감 본문)을 Jira 위키 마크업으로 바꾼다.
// 코드 블록 안의 {noformat}은 블록을 닫지 못하게 끊는다.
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
			out = append(out, strings.ReplaceAll(line, "{noformat", "{ noformat"))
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
