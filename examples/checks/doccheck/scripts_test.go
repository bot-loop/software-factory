package main

import (
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
)

// withFakeGo는 PATH 앞의 가짜 go가 body를 돌리는 채로 셸 점검을 부른다.
func withFakeGo(t *testing.T, body string, script string, args ...string) (int, string) {
	t.Helper()
	bin := t.TempDir()
	if err := os.WriteFile(filepath.Join(bin, "go"), []byte("#!/bin/sh\n"+body), 0o755); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command("sh", append([]string{filepath.Join("..", script)}, args...)...)
	cmd.Env = append(os.Environ(), "PATH="+bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	out, err := cmd.Output()
	var exit *exec.ExitError
	if errors.As(err, &exit) {
		return exit.ExitCode(), string(out)
	}
	if err != nil {
		t.Fatal(err)
	}
	return 0, string(out)
}

func TestDeadcodeScript_OutputMeansFailure(t *testing.T) {
	if code, out := withFakeGo(t, "echo 'a.go:1:1: unreachable func: F'\n", "go-deadcode.sh"); code != 1 || out != "a.go:1:1: unreachable func: F\n" {
		t.Errorf("찾음: 코드 %d, 출력 %q", code, out)
	}
	if code, out := withFakeGo(t, "exit 0\n", "go-deadcode.sh"); code != 0 || out != "" {
		t.Errorf("없음: 코드 %d, 출력 %q", code, out)
	}
	if code, _ := withFakeGo(t, "exit 3\n", "go-deadcode.sh"); code == 0 {
		t.Error("도구 실패가 통과함")
	}
}

func TestFlakyScript(t *testing.T) {
	failing := `printf -- '-test.shuffle 123\n    --- FAIL: TestB/x (0.01s)\n--- FAIL: TestA (0.00s)\n--- FAIL: TestA (0.02s)\nFAIL\nFAIL\texample/p\t0.5s\nok\texample/q\t0.1s\n'; exit 1`
	code, out := withFakeGo(t, failing, "go-flaky.sh", "5")
	if code != 1 || out != "--- FAIL: TestA\n--- FAIL: TestB/x\nFAIL\texample/p\n" {
		t.Errorf("진 테스트: 코드 %d, 출력 %q", code, out)
	}
	build := `printf -- '-test.shuffle 123\n# example/p\np/a.go:3:2: undefined: x\nFAIL\texample/p [build failed]\n'; exit 1`
	code, out = withFakeGo(t, build, "go-flaky.sh", "2")
	if code != 1 || !strings.Contains(out, "undefined: x") || strings.Contains(out, "shuffle") {
		t.Errorf("컴파일 실패: 코드 %d, 출력 %q", code, out)
	}
	if code, out := withFakeGo(t, `[ "$2" = -count=50 ] && [ "$3" = -shuffle=on ]`, "go-flaky.sh", "50"); code != 0 {
		t.Errorf("통과: 코드 %d, 출력 %q", code, out)
	}
	for _, args := range [][]string{{}, {"1"}, {"51"}, {"x"}, {"-3"}} {
		if code, _ := withFakeGo(t, "exit 0\n", "go-flaky.sh", args...); code != 2 {
			t.Errorf("%v: 코드 %d", args, code)
		}
	}
}

var unpinned = regexp.MustCompile(`@latest|\b(curl|wget)\b[^\n]*\|\s*(sudo\s+)?(ba|z)?sh\b`)

// 점검 명령과 실행 예시는 판을 고정한 도구만 쓴다.
func TestCheckCommands_ArePinned(t *testing.T) {
	root := filepath.Join("..", "..", "..")
	read := func(path string) string {
		raw, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		return string(raw)
	}
	texts := map[string]string{".factory.yaml": read(filepath.Join(root, ".factory.yaml"))}
	scripts, err := filepath.Glob(filepath.Join("..", "*.sh"))
	if err != nil || len(scripts) == 0 {
		t.Fatalf("셸 점검 = %v, %v", scripts, err)
	}
	for _, s := range scripts {
		texts[s] = read(s)
	}
	for _, md := range []string{filepath.Join(root, "README.md"), filepath.Join("..", "README.md")} {
		for _, b := range parseDocument(md, read(md)).blocks {
			texts[md] += b.body
		}
	}
	for name, text := range texts {
		if found := unpinned.FindString(text); found != "" {
			t.Errorf("%s: %q", name, found)
		}
	}
}
