package main

import (
	"bytes"
	"io/fs"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// repo는 files를 담고 git에 올린 임시 저장소를 만든다.
func repo(t *testing.T, files map[string]string) string {
	t.Helper()
	dir := t.TempDir()
	for name, text := range files {
		full := filepath.Join(dir, filepath.FromSlash(name))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	for _, args := range [][]string{{"init", "--quiet"}, {"add", "-A"}} {
		cmd := exec.Command("git", args...)
		cmd.Dir = dir
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v: %s", args, err, out)
		}
	}
	return dir
}

// fixture는 testdata의 폴더를 임시 저장소로 복사한다.
func fixture(t *testing.T, name string) string {
	t.Helper()
	files := map[string]string{}
	root := os.DirFS(filepath.Join("testdata", name))
	err := fs.WalkDir(root, ".", func(p string, d fs.DirEntry, err error) error {
		if err != nil || d.IsDir() {
			return err
		}
		raw, err := fs.ReadFile(root, p)
		files[p] = string(raw)
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	return repo(t, files)
}

func doccheck(t *testing.T, root string, args ...string) (int, string) {
	t.Helper()
	var out, errOut bytes.Buffer
	code := run(append(args, "-root", root), &out, &errOut)
	return code, out.String() + errOut.String()
}

func TestRefs_MissingFunctionWarnsWithExitZero(t *testing.T) {
	code, out := doccheck(t, fixture(t, "refs"), "refs")
	want := "경고\tAGENTS.md:4\t`NoSuchFunc()`\t함수 없음\n참조 2개, 경고 1개\n"
	if code != 0 || out != want {
		t.Errorf("코드 %d, 출력 %q", code, out)
	}
}

func TestRefs_Shapes(t *testing.T) {
	root := repo(t, map[string]string{
		"pkg/a.go": "package pkg\n\ntype T struct{}\n\nfunc (T) M() {}\n\ntype I interface{ N() }\n",
		"tool.py":  "def helper():\n    pass\n",
		"docs/a.md": strings.Join([]string{
			"`pkg.M()` `T.M()` `I.N()` `helper()` `len()` `other.Gone()` `M`",
			"`pkg/a.go` `pkg/a.go:3` `pkg/<이름>.go` `pkg/*.go` `nowhere/x.go` `github.com/a/b` `https://example.com/pkg/x`",
			"`go run ./pkg` `sh pkg/a.go` `go run ./...` `sh -c x`",
			"```",
			"`Gone()` `pkg/in-block.go`",
			"```",
			"`pkg.Gone()` `T.Gone()` `pkg/gone.go` `go run ./gone -x` `sh gone.sh` ``pkg/gone2.go``",
		}, "\n"),
		"docs/design/d.md":   "`Gone()`\n",
		"testdata/README.md": "`Gone()`\n",
	})
	code, out := doccheck(t, root, "refs")
	want := "경고\tdocs/a.md:7\t`pkg.Gone()`\t함수 없음\n" +
		"경고\tdocs/a.md:7\t`T.Gone()`\t함수 없음\n" +
		"경고\tdocs/a.md:7\t`pkg/gone.go`\t파일 없음\n" +
		"경고\tdocs/a.md:7\t`go run ./gone -x`\t실행 대상 없음\n" +
		"경고\tdocs/a.md:7\t`sh gone.sh`\t실행 대상 없음\n" +
		"경고\tdocs/a.md:7\t`pkg/gone2.go`\t파일 없음\n" +
		"참조 14개, 경고 6개\n"
	if code != 0 || out != want {
		t.Errorf("코드 %d, 출력\n%s", code, out)
	}
	if _, out := doccheck(t, root, "refs", "-ignore", "pkg/gone.go", "-ignore", "gone.sh"); !strings.HasSuffix(out, "경고 4개\n") {
		t.Errorf("-ignore 뒤 출력\n%s", out)
	}
}

func TestSkills_FourWarnsThreeDoesNot(t *testing.T) {
	root := fixture(t, "skills")
	code, out := doccheck(t, root, "skills")
	if code != 0 || out != "경고\t.claude/skills\t스킬 4개\t한 작업에 3개까지를 권함\n" {
		t.Errorf("4개: 코드 %d, 출력 %q", code, out)
	}
	rm := exec.Command("git", "rm", "--quiet", "-r", "-f", ".claude/skills/four")
	rm.Dir = root
	if out, err := rm.CombinedOutput(); err != nil {
		t.Fatalf("%v: %s", err, out)
	}
	if code, out := doccheck(t, root, "skills"); code != 0 || out != "" {
		t.Errorf("3개: 코드 %d, 출력 %q", code, out)
	}
}

func TestCommands_RunsOnlyMarkedBlocks(t *testing.T) {
	root := repo(t, map[string]string{"README.md": "<!-- doccheck:run -->\n```sh\ntouch marked\n```\n\n```sh\ntouch unmarked\n```\n"})
	code, out := doccheck(t, root, "commands")
	if code != 0 || out != "예시 1개 실행, 실패 0개, 표시하지 않은 sh 블록 1개\n" {
		t.Errorf("코드 %d, 출력 %q", code, out)
	}
	if _, err := os.Stat(filepath.Join(root, "marked")); err != nil {
		t.Errorf("표시한 예시를 실행하지 않음: %v", err)
	}
	if _, err := os.Stat(filepath.Join(root, "unmarked")); err == nil {
		t.Error("표시하지 않은 예시를 실행함")
	}
}

func TestCommands_NoMarkedBlockFails(t *testing.T) {
	root := repo(t, map[string]string{"README.md": "```sh\ntrue\n```\n<!-- doccheck:run -->\n\n```sh\ntrue\n```\n"})
	if code, out := doccheck(t, root, "commands"); code != 1 || !strings.Contains(out, "표시한 예시가 없습니다") {
		t.Errorf("코드 %d, 출력 %q", code, out)
	}
}

func TestCommands_FailingBlockFails(t *testing.T) {
	root := repo(t, map[string]string{"README.md": "- 예\n  <!-- doccheck:run -->\n  ```sh\n  false\n  echo 뒤\n  ```\n"})
	code, out := doccheck(t, root, "commands")
	if code != 1 || !strings.Contains(out, "실패\tREADME.md:3\t") || strings.Contains(out, "뒤\n") {
		t.Errorf("코드 %d, 출력 %q", code, out)
	}
}

func TestCommands_Timeout(t *testing.T) {
	old := commandTimeout
	commandTimeout = 200 * time.Millisecond
	defer func() { commandTimeout = old }()
	root := repo(t, map[string]string{"README.md": "<!-- doccheck:run -->\n```sh\nsleep 30; true\n```\n"})
	start := time.Now()
	code, out := doccheck(t, root, "commands")
	if code != 1 || !strings.Contains(out, "시간 상한") || time.Since(start) > 8*time.Second {
		t.Errorf("코드 %d, %s, 출력 %q", code, time.Since(start), out)
	}
}

func TestLinks_Local(t *testing.T) {
	root := repo(t, map[string]string{
		"README.md": strings.Join([]string{
			"[a](docs/a.md) [b](docs/a.md#첫-절-x) [c](docs) ![d](<docs/a.md> \"제목\") [e](#여기) [f](https://example.com/no) [g](/docs/a.md#첫-절-x-1)",
			"`[x](code.md)`",
			"## 여기",
			"```",
			"[x](block.md)",
			"```",
		}, "\n"),
		"docs/a.md": "## 첫 절 (x)\n\n## 첫 절 (x)\n\n[위](../README.md)\n",
	})
	code, out := doccheck(t, root, "links")
	if code != 0 || out != "링크 7개, 없음 0개, 경고 0개\n" {
		t.Errorf("코드 %d, 출력 %q", code, out)
	}
	root = repo(t, map[string]string{"README.md": "[a](gone.md) [b](#없는-절) [c](../밖.md)\n\n[d]: docs/gone.md\n"})
	code, out = doccheck(t, root, "links")
	want := "없음\tREADME.md:1\tgone.md\n경고\tREADME.md:1\t#없는-절\t제목 없음\n없음\tREADME.md:1\t../밖.md\n" +
		"없음\tREADME.md:3\tdocs/gone.md\n링크 4개, 없음 3개, 경고 1개\n"
	if code != 1 || out != want {
		t.Errorf("코드 %d, 출력 %q", code, out)
	}
}

func TestLinks_External(t *testing.T) {
	old := externalTimeout
	externalTimeout = 200 * time.Millisecond
	defer func() { externalTimeout = old }()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/gone":
			w.WriteHeader(http.StatusGone)
		case "/missing":
			w.WriteHeader(http.StatusNotFound)
		case "/broken":
			w.WriteHeader(http.StatusInternalServerError)
		case "/slow":
			<-r.Context().Done()
		}
	}))
	defer srv.Close()
	links := func(paths ...string) string {
		var b strings.Builder
		for _, p := range paths {
			b.WriteString("[x](" + srv.URL + p + ")\n")
		}
		return b.String()
	}
	code, out := doccheck(t, repo(t, map[string]string{"README.md": links("/ok", "/ok#a", "/broken", "/slow") + "[y](gone.md)\n"}), "links", "-external")
	if code != 0 || strings.Count(out, "확인 못 함\t") != 2 || !strings.HasSuffix(out, "바깥 주소 3개, 없음 0개, 확인 못 함 2개\n") {
		t.Errorf("코드 %d, 출력 %q", code, out)
	}
	for _, p := range []string{"/gone", "/missing"} {
		if code, out := doccheck(t, repo(t, map[string]string{"README.md": links(p)}), "links", "-external"); code != 1 {
			t.Errorf("%s: 코드 %d, 출력 %q", p, code, out)
		}
	}
}

func TestRun_UsageAndNoDocumentsAreTwo(t *testing.T) {
	root := repo(t, map[string]string{"a.txt": "a\n"})
	for _, args := range [][]string{{"links"}, {"refs"}, {"commands"}, {"nope"}, {"refs", "-ignore", "a/../b"}, {"refs", "extra"}} {
		var out, errOut bytes.Buffer
		if code := run(append([]string{args[0], "-root", root}, args[1:]...), &out, &errOut); code != 2 {
			t.Errorf("%v: 코드 %d, %s%s", args, code, out.String(), errOut.String())
		}
	}
}
