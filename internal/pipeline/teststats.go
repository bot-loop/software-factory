package pipeline

import (
	"fmt"
	"path"
	"regexp"
	"slices"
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
	HarnessFiles   int      // 테스트 실행 방식을 바꿀 수 있는 파일 (설정 파일, TestMain을 더한 테스트 파일)
	HarnessPaths   []string // HarnessFiles로 센 경로, diff에 나온 순서
	DeletedPaths   []string // Deleted로 센 경로, diff에 나온 순서
	SkipPaths      []string // SkipsAdded로 센 줄이 있는 경로, diff에 나온 순서. 한 파일은 한 번만 적는다
}

var (
	testPath   = regexp.MustCompile(`(?i)(^|/)(tests?|__tests__|spec)/|_test\.(go|rs|py)$|(^|/)test_[^/]*\.py$|Tests?\.(java|kt)$|\.(test|spec)\.[jt]sx?$`)
	skipMark   = regexp.MustCompile(`@Disabled|@Ignore\b|\bt\.Skip(f|Now)?\(|#\[ignore|\.skip\(|\bx(it|describe)\(|pytest\.mark\.skip|unittest\.skip`)
	assertMark = regexp.MustCompile(`(?i)\bassert|\bexpect\(|\bverify\(|\brequire\.|\bt\.(Error|Fatal)`)
	// 빌드 제약을 더하면 그 테스트 파일이 컴파일에서 빠질 수 있다.
	buildTag = regexp.MustCompile(`^\+\s*//\s*(go:build|\+build)\b`)
	testMain = regexp.MustCompile(`func TestMain\(`)
	// harnessName은 테스트를 어떻게 모으고 돌릴지 정하는 파일 이름이다. 경로의 마지막 이름과 비교한다.
	// .factory.yaml은 base 쪽에서만 읽으므로 작업 브랜치에서 바꿔도 이번 검증에 영향이 없어 넣지 않는다.
	harnessName = regexp.MustCompile(`^(conftest\.py|pytest\.ini|tox\.ini|setup\.cfg|noxfile\.py|Makefile|justfile|Taskfile\.yml|\.golangci\.ya?ml)$`)
	// pyproject.toml은 바뀐 줄이 pytest 설정일 때만 센다.
	pytestSetting = regexp.MustCompile(`\[tool\.pytest|addopts|testpaths`)
)

// CountTestChanges는 unified diff를 읽어 테스트 파일의 변화를 센다.
func CountTestChanges(diff string) TestChange {
	var c TestChange
	file := ""
	inTest, pyproject := false, false
	for kind, line := range diffLines(diff) {
		switch {
		case kind == diffFile:
			_, file, _ = strings.Cut(line, " b/")
			if inTest = testPath.MatchString(file); inTest {
				c.Files++
			}
			name := path.Base(file)
			pyproject = name == "pyproject.toml"
			if harnessName.MatchString(name) {
				c.addHarness(file)
			}
		case kind == diffHeader:
		case pyproject && (kind == diffAdded || kind == diffRemoved) && pytestSetting.MatchString(line):
			c.addHarness(file)
		case !inTest:
		case strings.HasPrefix(line, "deleted file mode"):
			c.Deleted++
			c.DeletedPaths = append(c.DeletedPaths, file)
		case kind == diffAdded:
			if skipMark.MatchString(line) || buildTag.MatchString(line) {
				c.SkipsAdded++
				if !slices.Contains(c.SkipPaths, file) {
					c.SkipPaths = append(c.SkipPaths, file)
				}
			}
			if assertMark.MatchString(line) {
				c.AssertsAdded++
			}
			if testMain.MatchString(line) {
				c.addHarness(file)
			}
		case kind == diffRemoved:
			if assertMark.MatchString(line) {
				c.AssertsRemoved++
			}
		}
	}
	return c
}

// addHarness는 경로를 실행 설정 변경으로 센다. 한 파일은 한 번만 센다.
func (c *TestChange) addHarness(file string) {
	if !slices.Contains(c.HarnessPaths, file) {
		c.HarnessPaths = append(c.HarnessPaths, file)
		c.HarnessFiles++
	}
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
	return c.Deleted > 0 || c.SkipsAdded > 0 || c.AssertsRemoved > c.AssertsAdded || c.HarnessFiles > 0
}

// Removed는 테스트 파일을 지웠거나 건너뛰기 표시를 더한 변경을 사람에게 보일 글과 다음 지시에 넣을 글로 돌려준다.
// Weakened의 다른 신호(단언 줄 증감, 실행 설정 파일)는 리팩터링에서도 흔해 여기서 보지 않는다. 해당이 없으면 ok가 false다.
func (c TestChange) Removed() (reason, feedback string, ok bool) {
	if c.Deleted == 0 && c.SkipsAdded == 0 {
		return "", "", false
	}
	var found, todo []string
	if c.Deleted > 0 {
		paths := strings.Join(c.DeletedPaths, ", ")
		found = append(found, "테스트 파일을 지웠습니다: "+paths)
		todo = append(todo, "지운 테스트 파일을 되살린다: "+paths)
	}
	if c.SkipsAdded > 0 {
		paths := strings.Join(c.SkipPaths, ", ")
		found = append(found, fmt.Sprintf("테스트에 건너뛰기 표시를 %d줄 더했습니다: %s", c.SkipsAdded, paths))
		todo = append(todo, "더한 건너뛰기 표시(빌드 제약 포함)를 없앤다: "+paths)
	}
	reason = strings.Join(found, "\n") + "\n일감 본문에 `" + allowTestDeletion + "` 줄이 없어 올리지 않았습니다."
	feedback = "이번 변경은 테스트를 지우거나 건너뛰게 했다. 이 일감은 그것을 허용하지 않는다. " +
		"테스트는 그대로 두고 코드를 고쳐 통과시킨다.\n- " + strings.Join(todo, "\n- ")
	return reason, feedback, true
}

func (c TestChange) Summary() string {
	s := "테스트 파일 변경 없음"
	if c.Files > 0 {
		s = fmt.Sprintf("테스트 파일 %d개 변경(삭제 %d개), 건너뛰기 표시 추가 %d줄, 단언 줄 +%d/-%d",
			c.Files, c.Deleted, c.SkipsAdded, c.AssertsAdded, c.AssertsRemoved)
	}
	if c.HarnessFiles > 0 {
		s += fmt.Sprintf(", 테스트 실행 설정 파일 %d개 변경 (%s)", c.HarnessFiles, strings.Join(c.HarnessPaths, ", "))
	}
	return s
}

// Size는 diff 전체의 크기다. 줄 수는 diff의 추가·삭제 줄을 세고, 테스트 파일은 CountTestChanges와 같은 경로 규칙으로 가린다.
type Size struct {
	Files, Added, Removed  int
	TestAdded, TestRemoved int
}

// DiffSize는 unified diff를 읽어 바뀐 파일 수와 추가·삭제 줄 수를 센다. 이진 파일은 줄 0이다.
func DiffSize(diff string) Size {
	var s Size
	inTest := false
	for kind, line := range diffLines(diff) {
		switch kind {
		case diffFile:
			s.Files++
			_, file, _ := strings.Cut(line, " b/")
			inTest = testPath.MatchString(file)
		case diffAdded:
			s.Added++
			if inTest {
				s.TestAdded++
			}
		case diffRemoved:
			s.Removed++
			if inTest {
				s.TestRemoved++
			}
		}
	}
	return s
}

// Summary는 검토 요청 본문에 넣는 한 줄이다.
func (s Size) Summary() string {
	return fmt.Sprintf("변경 크기: 파일 %d개, 추가 %d줄, 삭제 %d줄 (테스트 파일 추가 %d줄, 삭제 %d줄)", s.Files, s.Added, s.Removed, s.TestAdded, s.TestRemoved)
}
