package pipeline

import (
	"fmt"
	"regexp"
	"strings"
)

// TestChange는 diff에서 테스트가 어떻게 바뀌었는지 센 값이다.
// 에이전트의 설명이 아니라 diff 글자만 보고 센다. 정확한 분석이 아니라 사람이 볼 곳을 짚는 신호다.
type TestChange struct {
	Files          int // 바뀐 테스트 파일
	Deleted        int // 그중 지워진 파일
	SkipsAdded     int // 건너뛰기 표시가 추가된 줄
	AssertsAdded   int
	AssertsRemoved int
}

var (
	testPath   = regexp.MustCompile(`(?i)(^|/)(tests?|__tests__|spec)/|_test\.(go|rs|py)$|(^|/)test_[^/]*\.py$|Tests?\.(java|kt)$|\.(test|spec)\.[jt]sx?$`)
	skipMark   = regexp.MustCompile(`@Disabled|@Ignore\b|\bt\.Skip(f|Now)?\(|#\[ignore|\.skip\(|\bx(it|describe)\(|pytest\.mark\.skip|unittest\.skip`)
	assertMark = regexp.MustCompile(`(?i)\bassert|\bexpect\(|\bverify\(|\brequire\.|\bt\.(Error|Fatal)`)
)

// CountTestChanges는 unified diff를 읽어 테스트 파일의 변화를 센다.
func CountTestChanges(diff string) TestChange {
	var c TestChange
	inTest := false
	for _, line := range strings.Split(diff, "\n") {
		switch {
		case strings.HasPrefix(line, "diff --git "):
			_, path, _ := strings.Cut(line, " b/")
			if inTest = testPath.MatchString(path); inTest {
				c.Files++
			}
		case !inTest || strings.HasPrefix(line, "+++") || strings.HasPrefix(line, "---"):
		case strings.HasPrefix(line, "deleted file mode"):
			c.Deleted++
		case strings.HasPrefix(line, "+"):
			if skipMark.MatchString(line) {
				c.SkipsAdded++
			}
			if assertMark.MatchString(line) {
				c.AssertsAdded++
			}
		case strings.HasPrefix(line, "-"):
			if assertMark.MatchString(line) {
				c.AssertsRemoved++
			}
		}
	}
	return c
}

// TestFiles는 경로 중 테스트 파일로 보이는 것을 고른다.
func TestFiles(paths []string) []string {
	var out []string
	for _, p := range paths {
		if testPath.MatchString(p) {
			out = append(out, p)
		}
	}
	return out
}

// Weakened는 테스트가 약해졌을 수 있다는 신호가 있는지다.
func (c TestChange) Weakened() bool {
	return c.Deleted > 0 || c.SkipsAdded > 0 || c.AssertsRemoved > c.AssertsAdded
}

func (c TestChange) Summary() string {
	if c.Files == 0 {
		return "테스트 파일 변경 없음"
	}
	return fmt.Sprintf("테스트 파일 %d개 변경(삭제 %d개), 건너뛰기 표시 추가 %d줄, 단언 줄 +%d/-%d",
		c.Files, c.Deleted, c.SkipsAdded, c.AssertsAdded, c.AssertsRemoved)
}
