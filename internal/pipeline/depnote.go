package pipeline

import (
	"path"
	"slices"
	"strconv"
	"strings"
	"unicode"
)

// dependencyNames는 의존성 선언이나 잠금 파일의 이름이다. 폴더 깊이와 상관없이 경로의 마지막 이름으로 맞춘다.
var dependencyNames = []string{
	"go.mod", "go.sum",
	"package.json", "package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock",
	"pyproject.toml", "uv.lock", "poetry.lock", "Pipfile", "Pipfile.lock",
	"Cargo.toml", "Cargo.lock",
	"Gemfile", "Gemfile.lock",
	"build.gradle", "build.gradle.kts", "gradle.lockfile", "pom.xml",
}

// dependencyWarning은 검토 요청 본문의 의존성 변경 절 첫 줄이다.
const dependencyWarning = "의존성 선언이나 잠금 파일이 바뀌었습니다. 새 패키지 이름과 받는 주소를 병합 전에 직접 확인해 주세요."

// dependencyFiles는 바뀐 파일 중 의존성 파일을 이름 순으로 돌려준다. requirements*.txt도 맞춘다.
func dependencyFiles(files []string) []string {
	var out []string
	for _, f := range files {
		name := path.Base(f)
		if slices.Contains(dependencyNames, name) || (strings.HasPrefix(name, "requirements") && strings.HasSuffix(name, ".txt")) {
			out = append(out, f)
		}
	}
	slices.Sort(out)
	return out
}

// dependencyNote는 검토 요청 본문 맨 앞에 둘 의존성 변경 절이다. 의존성 파일이 없으면 빈 값이다. 막지는 않는다.
func dependencyNote(files []string) string {
	deps := dependencyFiles(files)
	if len(deps) == 0 {
		return ""
	}
	var b strings.Builder
	b.WriteString("## 의존성 변경\n\n" + dependencyWarning + "\n\n")
	for _, f := range deps {
		b.WriteString("- " + codeSpan(f) + "\n")
	}
	b.WriteString("\n")
	return b.String()
}

// codeSpan은 에이전트가 정한 경로를 마크다운 인라인 코드 하나로 적는다.
// 출력되지 않는 문자(줄바꿈 등)가 있으면 Go 따옴표 표기로 바꿔 한 줄로 두고, 경로 안의 가장 긴 백틱보다 하나 긴 백틱으로 감싸
// 경로가 코드 밖으로 나가 제목·링크로 보이지 않게 한다 (CommonMark 코드 스팬).
func codeSpan(s string) string {
	if strings.ContainsFunc(s, func(r rune) bool { return !unicode.IsPrint(r) }) {
		s = strconv.Quote(s)
	}
	longest, run := 0, 0
	for _, r := range s {
		if r == '`' {
			run++
			longest = max(longest, run)
		} else {
			run = 0
		}
	}
	if longest == 0 {
		return "`" + s + "`"
	}
	fence := strings.Repeat("`", longest+1)
	return fence + " " + s + " " + fence
}

// codeSpans는 경로들을 저마다 인라인 코드로 적어 한 줄로 잇는다.
func codeSpans(paths []string) string {
	spans := make([]string, len(paths))
	for i, p := range paths {
		spans[i] = codeSpan(p)
	}
	return strings.Join(spans, ", ")
}
