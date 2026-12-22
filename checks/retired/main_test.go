package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

const fixtureList = `
notice_days: 30
expired_days: 30
exclude: [testdata/, "**/*_test.go", checks/retired/list.yaml]
retirements:
  - {provider: openai, date: 2027-01-14, replacement: gpt-6-luna, ids: [gpt-4o]}
  - {provider: openai, date: 2027-01-14, replacement: gpt-6-luna, ids: [gpt-4.1]}
  - {provider: anthropic, date: 2026-11-30, replacement: claude-sonnet-5-6, ids: [claude-sonnet-4-5]}
  - {provider: anthropic, date: 2027-03-01, replacement: x, ids: [far-model]}
  - {provider: anthropic, date: 2026-01-01, replacement: x, ids: [old-model]}
`

var day = time.Date(2026, 12, 22, 15, 0, 0, 0, time.UTC)

// repo는 목록과 files를 담은 git 저장소를 만들고 그 안으로 옮긴다.
func repo(t *testing.T, list string, files map[string]string) {
	t.Helper()
	t.Chdir(t.TempDir())
	if out, err := exec.Command("git", "init", "-q").CombinedOutput(); err != nil {
		t.Fatalf("git init: %v: %s", err, out)
	}
	write(t, listPath, list)
	for path, body := range files {
		write(t, path, body)
	}
}

func write(t *testing.T, path, body string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(body), 0o755); err != nil {
		t.Fatal(err)
	}
}

func read(t *testing.T, path string) string {
	t.Helper()
	raw, err := os.ReadFile(path)
	if err != nil && !os.IsNotExist(err) {
		t.Fatal(err)
	}
	return string(raw)
}

func exe(args ...string) (int, string) {
	var out strings.Builder
	code := run(args, day, &out, &out)
	return code, out.String()
}

func TestScan(t *testing.T) {
	cases := []struct {
		name  string
		files map[string]string
		code  int
		want  string
	}{
		{"실행 코드의 ID", map[string]string{"cmd/a.go": "x\nm := \"claude-sonnet-4-5\"\n"}, 1, "cmd/a.go:2: claude-sonnet-4-5 (anthropic 은퇴 2026-11-30, 대체: claude-sonnet-5-6)"},
		{"설정의 ID", map[string]string{"app.yaml": "model: openai/gpt-4o\n"}, 1, "app.yaml:1: gpt-4o"},
		{"테스트 자료", map[string]string{"testdata/a.json": `"gpt-4o"`, "internal/a_test.go": `"claude-sonnet-4-5"`, "ok.go": "package a"}, 0, "은퇴 대상 없음"},
		{"더 긴 이름", map[string]string{"a.go": "gpt-4o-next gpt-4.1.5 my-gpt-4o gpt-4ox"}, 0, "은퇴 대상 없음"},
		{"바이너리", map[string]string{"a.bin": "\x00gpt-4o", "ok.go": "package a"}, 0, "은퇴 대상 없음"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			repo(t, fixtureList, c.files)
			code, out := exe("scan")
			if code != c.code || !strings.Contains(out, c.want) {
				t.Errorf("code %d, 출력 %q, 원한 것 %d %q", code, out, c.code, c.want)
			}
		})
	}
}

// 테스트 자료가 통과하는 까닭은 제외 목록뿐이다. 목록에서 빼면 걸려야 한다.
func TestScan_ExcludeOnlyFromList(t *testing.T) {
	list := strings.Replace(fixtureList, `[testdata/, "**/*_test.go", checks/retired/list.yaml]`, `[checks/retired/list.yaml]`, 1)
	repo(t, list, map[string]string{"testdata/a.json": `"gpt-4o"`, "a_test.go": `"gpt-4.1"`})
	code, out := exe("scan")
	if code != 1 || !strings.Contains(out, "testdata/a.json:1: gpt-4o") || !strings.Contains(out, "a_test.go:1: gpt-4.1") {
		t.Errorf("code %d, 출력 %q", code, out)
	}
}

func TestContains(t *testing.T) {
	cases := []struct {
		line, id string
		want     bool
	}{
		{"gpt-5", "gpt-5", true},
		{"use gpt-5.", "gpt-5", true},
		{"gpt-5.5", "gpt-5", false},
		{"gpt-5-mini", "gpt-5", false},
		{"gpt-5.5, gpt-5", "gpt-5", true},
		{"cmd --temperature=1", "temperature", true},
		{`{"top_p": 1}`, "top_p", true},
		{"max_top_p", "top_p", false},
		{"https://api.openai.com/v1/prompts", "v1/prompts", true},
		{"us.anthropic.claude-sonnet-4-5-20250929-v1:0", "claude-sonnet-4-5-20250929", true},
		{`"anthropic.claude-3-5-sonnet-20241022-v2:0"`, "claude-3-5-sonnet-20241022", true},
		{"anthropic.claude-3-haiku-20240307-v1:0:48k", "claude-3-haiku-20240307", true},
		{"anthropic.claude-sonnet-4-5-20250929-v1:0", "claude-sonnet-4-5", false},
		{"gpt-5-v1", "gpt-5", false},
		{"gpt-5-v1:0x", "gpt-5", false},
	}
	for _, c := range cases {
		if got := contains(c.line, c.id); got != c.want {
			t.Errorf("contains(%q, %q) = %v", c.line, c.id, got)
		}
	}
}

func TestBadList(t *testing.T) {
	for name, list := range map[string]string{
		"빈 목록":       "notice_days: 1\nexpired_days: 1\n",
		"모르는 항목":     fixtureList + "excludes: [a]\n",
		"날짜 형식":      strings.Replace(fixtureList, "2027-01-14", "2027-1-14", 1),
		"빈 ID":       strings.Replace(fixtureList, "[gpt-4o]", `[""]`, 1),
		"빈 공급사":      strings.Replace(fixtureList, "provider: openai", `provider: ""`, 1),
		"읽을 수 없는 규칙": strings.Replace(fixtureList, "testdata/", "/testdata", 1),
		"기한 일수 없음":   strings.Replace(fixtureList, "notice_days: 30", "notice_days: 0", 1),
	} {
		repo(t, list, map[string]string{"a.go": "package a"})
		if code, out := exe("scan"); code != 2 {
			t.Errorf("%s: code %d, 출력 %q", name, code, out)
		}
	}
}

// 심볼릭 링크는 따라가지 않는다. 링크가 가리키는 제외 경로의 내용이 걸리면 안 된다.
func TestScan_SkipsSymlink(t *testing.T) {
	repo(t, fixtureList, map[string]string{"testdata/a.json": `"gpt-4o"`, "ok.go": "package a"})
	if err := os.Symlink("testdata/a.json", "link.json"); err != nil {
		t.Fatal(err)
	}
	if code, out := exe("scan"); code != 0 {
		t.Errorf("code %d, 출력 %q", code, out)
	}
}

// 지웠지만 아직 index에 있는 파일은 건너뛴다.
func TestScan_SkipsDeleted(t *testing.T) {
	repo(t, fixtureList, map[string]string{"gone.go": "package a", "ok.go": "package a"})
	if out, err := exec.Command("git", "add", "gone.go").CombinedOutput(); err != nil {
		t.Fatalf("git add: %v: %s", err, out)
	}
	if err := os.Remove("gone.go"); err != nil {
		t.Fatal(err)
	}
	if code, out := exe("scan"); code != 0 {
		t.Errorf("code %d, 출력 %q", code, out)
	}
}

// 저장소의 목록으로 검색하면 Claude 1.x와 Instant ID, Bedrock 접미사가 붙은 ID에서 실패한다.
func TestScan_RepoList(t *testing.T) {
	list := read(t, "list.yaml")
	for _, id := range []string{
		"claude-1.0", "claude-1.1", "claude-1.2", "claude-1.3",
		"claude-instant-1.0", "claude-instant-1.1", "claude-instant-1.2",
		"anthropic.claude-sonnet-4-5-20250929-v1:0",
	} {
		t.Run(id, func(t *testing.T) {
			repo(t, list, map[string]string{"app.yaml": "model: " + id + "\n"})
			if code, out := exe("scan"); code != 1 || !strings.Contains(out, "app.yaml:1: ") {
				t.Errorf("code %d, 출력 %q", code, out)
			}
		})
	}
}

// 읽은 파일이 없으면 통과가 아니라 오류다.
func TestScan_NothingToRead(t *testing.T) {
	repo(t, fixtureList, nil)
	if code, out := exe("scan"); code != 2 {
		t.Errorf("code %d, 출력 %q", code, out)
	}
}

// fakeGh는 만든 이슈의 제목을 파일에 쌓고 목록에 돌려주는 가짜 gh를 PATH 앞에 둔다.
// existing은 처음부터 있는 닫힌 이슈의 제목이다. 닫힌 이슈는 --state all일 때만 나온다.
// 만든 본문은 bodies 파일에 쌓인다.
func fakeGh(t *testing.T, existing ...string) (titles, bodies string) {
	t.Helper()
	dir := t.TempDir()
	titles = filepath.Join(dir, "titles")
	bodies = filepath.Join(dir, "bodies")
	write(t, titles, strings.Join(append(existing, ""), "\n"))
	write(t, filepath.Join(dir, "gh"), `#!/bin/sh
case "$1 $2" in
"issue list")
  case "$*" in *"--state all"*) ;; *) echo "[]"; exit 0 ;; esac
  awk 'BEGIN { printf "[" } NF { printf "%s{\"title\":\"%s\"}", sep, $0; sep = "," } END { print "]" }' "`+titles+`" ;;
"issue create")
  printf '%s\n' "$4" >> "`+titles+`"
  cat >> "`+bodies+`" ;;
*) exit 1 ;;
esac
`)
	t.Setenv("PATH", dir+string(os.PathListSeparator)+os.Getenv("PATH"))
	return titles, bodies
}

func TestIssues_Once(t *testing.T) {
	repo(t, fixtureList, nil)
	titles, bodies := fakeGh(t)
	for range 2 {
		if code, out := exe("issues"); code != 0 {
			t.Fatalf("code %d, 출력 %q", code, out)
		}
	}
	// 22일 지난 것과 23일 남은 것만. 먼 것과 오래 지난 것은 빠지고, 같은 공급사·날짜는 한 이슈
	want := "[점검] anthropic 은퇴 기한 2026-11-30\n[점검] openai 은퇴 기한 2027-01-14\n"
	if got := strings.TrimPrefix(read(t, titles), "\n"); got != want {
		t.Errorf("이슈 제목 %q, 원한 것 %q", got, want)
	}
	body := read(t, bodies)
	for _, s := range []string{"`gpt-4o`", "`gpt-4.1`", "`claude-sonnet-4-5`", "gpt-6-luna"} {
		if !strings.Contains(body, s) {
			t.Errorf("본문에 %s 없음: %s", s, body)
		}
	}
}

// 사람이 닫은 이슈는 다시 만들지 않는다.
func TestIssues_Closed(t *testing.T) {
	repo(t, fixtureList, nil)
	titles, bodies := fakeGh(t, "[점검] anthropic 은퇴 기한 2026-11-30", "[점검] openai 은퇴 기한 2027-01-14")
	before := read(t, titles)
	code, out := exe("issues")
	if code != 0 || read(t, titles) != before || read(t, bodies) != "" {
		t.Errorf("code %d, 출력 %q, 제목 %q", code, out, read(t, titles))
	}
}

func TestIssues_GhFails(t *testing.T) {
	repo(t, fixtureList, nil)
	dir := t.TempDir()
	write(t, filepath.Join(dir, "gh"), "#!/bin/sh\necho 권한없음 >&2\nexit 1\n")
	t.Setenv("PATH", dir+string(os.PathListSeparator)+os.Getenv("PATH"))
	if code, out := exe("issues"); code != 2 || !strings.Contains(out, "권한없음") {
		t.Errorf("code %d, 출력 %q", code, out)
	}
}

// 이슈 생성이 실패하면 명령이 실패하고, 만들었다고 적지 않는다.
func TestIssues_CreateFails(t *testing.T) {
	repo(t, fixtureList, nil)
	dir := t.TempDir()
	write(t, filepath.Join(dir, "gh"), `#!/bin/sh
case "$1 $2" in
"issue list") echo "[]" ;;
*) echo 생성거부 >&2; exit 1 ;;
esac
`)
	t.Setenv("PATH", dir+string(os.PathListSeparator)+os.Getenv("PATH"))
	code, out := exe("issues")
	if code != 2 || !strings.Contains(out, "gh issue create") || !strings.Contains(out, "생성거부") || strings.Contains(out, "이슈 생성:") {
		t.Errorf("code %d, 출력 %q", code, out)
	}
}

// 저장소의 목록이 읽히고, 이슈 #22 기한 표의 이름을 그 날짜로 담고 있어야 한다.
func TestRepoList(t *testing.T) {
	c, err := load("list.yaml")
	if err != nil {
		t.Fatal(err)
	}
	dates := map[string]string{}
	for _, r := range c.Retirements {
		for _, id := range r.IDs {
			dates[id] = r.Date
		}
	}
	for id, date := range map[string]string{
		"claude-1.0": "2024-11-06", "claude-1.3": "2024-11-06", "claude-instant-1.0": "2024-11-06", "claude-instant-1.2": "2024-11-06",
		"claude-sonnet-4-5": "2026-11-30", "v1/prompts": "2026-11-30", "v1/evals": "2026-11-30",
		"gpt-5": "2026-12-11", "o3": "2026-12-11",
		"temperature": "2026-10-21", "top_p": "2026-10-21", "top_k": "2026-10-21",
		"gpt-4o": "2027-01-14", "gpt-4o-mini": "2027-01-14", "gpt-4.1": "2027-01-14", "gpt-4.1-mini": "2027-01-14",
		"claude-opus-4-5": "2027-01-22", "gpt-5.1": "2027-04-01", "gpt-5.3-codex": "2027-04-01",
	} {
		if dates[id] != date {
			t.Errorf("%s: 날짜 %q, 원한 것 %q", id, dates[id], date)
		}
	}
}
