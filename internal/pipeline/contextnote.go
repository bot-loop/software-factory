package pipeline

import "strings"

// contextNote는 검토 요청 본문에 붙일 문맥 페이지 줄이다. 지시에 넣은 페이지와 문맥 상한 때문에 뺀 페이지를 한 줄씩 적고, 둘 다 없으면 빈 값이다.
func contextNote(used, dropped []string) string {
	names := func(pages []string) string { return "`" + strings.Join(pages, "`, `") + "`" }
	var lines []string
	if len(used) > 0 {
		lines = append(lines, "지시에 넣은 문맥 페이지: "+names(used))
	}
	if len(dropped) > 0 {
		lines = append(lines, "문맥 상한(memory.max_bytes) 때문에 넣지 못한 페이지: "+names(dropped))
	}
	if len(lines) == 0 {
		return ""
	}
	return "\n\n" + strings.Join(lines, "\n")
}
