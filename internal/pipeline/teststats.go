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
	Unreadable     []string // 경로를 읽지 못한 파일의 diff --git 줄. 테스트 파일인지 알 수 없어 약해진 것으로 본다
}

var (
	// testName은 폴더와 상관없이 테스트로 보는 파일 이름이다.
	testName   = regexp.MustCompile(`(?i)_test\.(go|rs|py)$|(^|/)test_[^/]*\.py$|Tests?\.(java|kt)$|\.(test|spec)\.[jt]sx?$`)
	testPath   = regexp.MustCompile(`(?i)(^|/)(tests?|__tests__|spec)/|` + strings.TrimPrefix(testName.String(), "(?i)"))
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

// movedTest는 테스트 파일 from을 to로 옮겨도 테스트로 남는지 본다.
// 테스트 폴더 안이라도 확장자가 바뀌면(a_test.go.bak) 돌지 않을 수 있어, 이름이 테스트 꼴일 때만 옮긴 것으로 본다.
// Go는 _test.go만 돌리므로 _test.go는 _test.go로 옮겨야 한다(movedGoTest).
func movedTest(from, to string) bool {
	if strings.HasSuffix(from, "_test.go") {
		return movedGoTest(from, to)
	}
	return testName.MatchString(to) || testPath.MatchString(to) && path.Ext(from) == path.Ext(to)
}

// movedGoTest는 _test.go 파일 from을 to로 옮겨도 전에 돌던 곳에서 그대로 도는지 본다.
// 돌지 않는 자리(goSkips)로 옮기거나 빌드 대상(goPlatform)이 새로 붙거나 바뀌면 아니다.
// 전부터 돌지 않는 자리에 있던 파일은 그런 자리 안에서 옮겨도 잃는 것이 없다.
func movedGoTest(from, to string) bool {
	if !strings.HasSuffix(to, "_test.go") {
		return false
	}
	if goSkips(to) {
		return goSkips(from)
	}
	platform := goPlatform(to)
	return platform == "" || platform == goPlatform(from)
}

// CountTestChanges는 unified diff를 읽어 테스트 파일의 변화를 센다.
// 이름 바꾸기는 지우기와 만들기로 풀어 본다. 테스트 파일을 다른 테스트 경로로 옮긴 것(movedTest)만 지운 것으로 세지 않는다.
func CountTestChanges(diff string) TestChange {
	var c TestChange
	file := ""
	inTest, pyproject := false, false
	heads := fileHeads(diff)
	for kind, line := range diffLines(diff) {
		switch {
		case kind == diffFile:
			head := heads[0]
			heads = heads[1:]
			if head.unreadable != "" {
				c.Unreadable = append(c.Unreadable, head.unreadable)
			}
			file = head.to
			inTest = testPath.MatchString(file)
			lost := ""
			switch {
			case head.deleted && inTest:
				lost = file
			case head.renamed && testPath.MatchString(head.from) && !movedTest(head.from, file):
				lost = head.from
			}
			if inTest || lost != "" {
				c.Files++
			}
			if lost != "" {
				c.Deleted++
				c.DeletedPaths = append(c.DeletedPaths, lost)
			}
			if head.renamed && harnessName.MatchString(path.Base(head.from)) {
				c.addHarness(head.from)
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
	return c.Deleted > 0 || len(c.Unreadable) > 0 || c.SkipsAdded > 0 || c.AssertsRemoved > c.AssertsAdded || c.HarnessFiles > 0
}

// Removed는 테스트 파일을 지웠거나 건너뛰기 표시를 더한 변경을 사람에게 보일 글과 다음 지시에 넣을 글로 돌려준다.
// 경로를 읽지 못한 파일이 있어도 테스트를 지웠는지 알 수 없으므로 같게 본다.
// Weakened의 다른 신호(단언 줄 증감, 실행 설정 파일)는 리팩터링에서도 흔해 여기서 보지 않는다. 해당이 없으면 ok가 false다.
func (c TestChange) Removed() (reason, feedback string, ok bool) {
	if c.Deleted == 0 && c.SkipsAdded == 0 && len(c.Unreadable) == 0 {
		return "", "", false
	}
	var found, todo []string
	if c.Deleted > 0 {
		paths := codeSpans(c.DeletedPaths)
		found = append(found, "테스트 파일을 지웠습니다: "+paths)
		todo = append(todo, "지운 테스트 파일을 되살린다: "+paths)
	}
	if c.SkipsAdded > 0 {
		paths := codeSpans(c.SkipPaths)
		found = append(found, fmt.Sprintf("테스트에 건너뛰기 표시를 %d줄 더했습니다: %s", c.SkipsAdded, paths))
		todo = append(todo, "더한 건너뛰기 표시(빌드 제약 포함)를 없앤다: "+paths)
	}
	if len(c.Unreadable) > 0 {
		lines := codeSpans(c.Unreadable)
		found = append(found, "diff의 파일 머리를 읽지 못해 테스트를 지웠는지 확인하지 못했습니다: "+lines)
		todo = append(todo, "이름을 읽지 못한 파일은 끝 빈칸 같은 글자가 없는 이름으로 바꾼다: "+lines)
	}
	reason = strings.Join(found, "\n") + "\n일감 본문에 `" + allowTestDeletion + "` 줄이 없어 올리지 않았습니다."
	feedback = "이번 변경은 테스트를 지우거나 건너뛰게 했다. 이 일감은 그것을 허용하지 않는다. " +
		"테스트는 그대로 두고 코드를 고쳐 통과시킨다.\n- " + strings.Join(todo, "\n- ")
	return reason, feedback, true
}

// Summary는 검토 요청 본문과 리뷰 지시에 넣는 한 줄이다.
func (c TestChange) Summary() string {
	s := "테스트 파일 변경 없음"
	if c.Files > 0 {
		s = fmt.Sprintf("테스트 파일 %d개 변경(삭제 %d개), 건너뛰기 표시 추가 %d줄, 단언 줄 +%d/-%d",
			c.Files, c.Deleted, c.SkipsAdded, c.AssertsAdded, c.AssertsRemoved)
	}
	if c.HarnessFiles > 0 {
		s += fmt.Sprintf(", 테스트 실행 설정 파일 %d개 변경 (%s)", c.HarnessFiles, codeSpans(c.HarnessPaths))
	}
	if len(c.Unreadable) > 0 {
		s += fmt.Sprintf(", 이름을 읽지 못한 파일 %d개", len(c.Unreadable))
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
	heads := fileHeads(diff)
	for kind := range diffLines(diff) {
		switch kind {
		case diffFile:
			inTest = testPath.MatchString(heads[s.Files].to)
			s.Files++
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
