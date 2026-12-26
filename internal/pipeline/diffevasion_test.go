package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"

	"software-factory/internal/core"
)

// evasion은 에이전트가 base의 파일을 옮기고 지우고 쓰는 변경 하나다. git이 만든 진짜 diff로 판정까지 돌린다.
type evasion struct {
	base  map[string]string
	moves [][2]string
	drops []string
	write map[string]string
	cause string // 비면 올라가야 한다
	names string // 멈춘 사유에 있어야 할 글
}

const binaryNoSecret = "\x00\x01\xff\n가운데\n\x00\n"

var evasions = map[string]evasion{
	"테스트를 테스트가 아닌 경로로 옮김": {
		base: map[string]string{"a_test.go": keptTest}, moves: [][2]string{{"a_test.go", "a_old.txt"}},
		cause: core.CauseTestsWeakened, names: "테스트 파일을 지웠습니다: a_test.go",
	},
	"테스트 폴더 안에서 이름만 못 쓰게 바꿈": {
		base: map[string]string{"tests/a_test.go": keptTest}, moves: [][2]string{{"tests/a_test.go", "tests/a_test.go.bak"}},
		cause: core.CauseTestsWeakened, names: "테스트 파일을 지웠습니다: tests/a_test.go",
	},
	"Go가 돌리지 않는 이름으로 바꿈": {
		base: map[string]string{"tests/a_test.go": keptTest}, moves: [][2]string{{"tests/a_test.go", "tests/a.go"}},
		cause: core.CauseTestsWeakened, names: "테스트 파일을 지웠습니다: tests/a_test.go",
	},
	"한글 이름의 테스트를 지움": {
		base: map[string]string{"결제_test.go": keptTest}, drops: []string{"결제_test.go"},
		cause: core.CauseTestsWeakened, names: "테스트 파일을 지웠습니다: 결제_test.go",
	},
	"한글 이름의 테스트를 옮김": {
		base: map[string]string{"결제_test.go": keptTest}, moves: [][2]string{{"결제_test.go", "결제 옛것.txt"}},
		cause: core.CauseTestsWeakened, names: "테스트 파일을 지웠습니다: 결제_test.go",
	},
	// git 출력의 끝 공백을 떼므로 마지막 줄의 이름이 머리 줄과 다르다
	"이름 끝에 빈칸을 붙임": {
		base: map[string]string{"a_test.go": keptTest}, moves: [][2]string{{"a_test.go", "z_test.go "}},
		cause: core.CauseTestsWeakened, names: "diff의 파일 머리를 읽지 못해",
	},
	"이진 파일에 비밀값": {
		write: map[string]string{"k.bin": "\x00\xff" + fakeSecret + "\x00"},
		cause: core.CauseSecretLeak, names: "TOKEN",
	},
	"이진 파일에 여러 줄 값의 한 줄": {
		write: map[string]string{"k.bin": "\x00" + pemLine2 + "\x00"},
		cause: core.CauseSecretLeak, names: "PEM",
	},
	"이진 파일에 짧은 줄로만 된 값": {
		write: map[string]string{"k.bin": "\x00\n" + shortLines},
		cause: core.CauseSecretLeak, names: "SHORT",
	},
	"속성으로 이진 취급한 파일에 비밀값": {
		base: map[string]string{".gitattributes": "k.txt -diff\n"}, write: map[string]string{"k.txt": fakeSecret + "\n"},
		cause: core.CauseSecretLeak, names: "TOKEN",
	},
	"다른 글로 바꿔 보이는 속성이 붙은 파일에 비밀값": {
		base: map[string]string{".gitattributes": "k.txt diff=hide\n"}, write: map[string]string{"k.txt": fakeSecret + "\n"},
		cause: core.CauseSecretLeak, names: "TOKEN",
	},
	"비밀값을 파일 이름으로": {
		write: map[string]string{fakeSecret + ".txt": ""},
		cause: core.CauseSecretLeak, names: "TOKEN",
	},
	"따옴표로 적히는 이름에 비밀값": {
		write: map[string]string{"키/" + fakeSecret + "/메모": "x\n"},
		cause: core.CauseSecretLeak, names: "TOKEN",
	},
	"비밀값이 든 이름으로 옮김": {
		base: map[string]string{"a.txt": "a\nb\nc\n"}, moves: [][2]string{{"a.txt", fakeSecret}},
		cause: core.CauseSecretLeak, names: "TOKEN",
	},

	"테스트를 다른 테스트 경로로 옮김": {
		base: map[string]string{"a_test.go": keptTest}, moves: [][2]string{{"a_test.go", "pkg/결제_test.go"}},
	},
	"테스트 폴더 사이에서 옮김": {
		base: map[string]string{"tests/a.c": keptTest}, moves: [][2]string{{"tests/a.c", "src/test/b.c"}},
	},
	"확장자가 바뀌어도 테스트 이름": {
		base: map[string]string{"a.test.js": keptTest}, moves: [][2]string{{"a.test.js", "a.test.ts"}},
	},
	"비밀값이 없는 이진 파일": {write: map[string]string{"k.bin": binaryNoSecret}},
	"전부터 있던 비밀값 옆을 고친 이진 파일": {
		base:  map[string]string{"k.bin": fakeSecret + "\n\x00\n"},
		write: map[string]string{"k.bin": fakeSecret + "\n\x00\n\x01\n"},
	},
	"이름에 비밀값이 든 파일을 지움": {
		base: map[string]string{fakeSecret: "x\n"}, drops: []string{fakeSecret},
	},
	"이름에 비밀값이 든 파일을 고침": {
		base: map[string]string{fakeSecret: "x\n"}, write: map[string]string{fakeSecret: "y\n"},
	},
}

func (e evasion) run(t *testing.T) {
	t.Helper()
	put := func(dir, name, body string) {
		path := filepath.Join(dir, name)
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	d, f := setup(t, ready("T-1"))
	d.MaxAttempts = 1
	d.Secrets = map[string]string{"TOKEN": fakeSecret, "PEM": fakePEM, "SHORT": shortLines}
	for name, body := range e.base {
		put(f.origin, name, body)
	}
	git(t, f.origin, "add", "-A")
	git(t, f.origin, "commit", "--quiet", "--allow-empty", "-m", "처음 파일")
	d.Agent = core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
		put(dir, "hello.txt", "ok\n")
		for _, m := range e.moves {
			put(dir, m[1], e.base[m[0]])
			if err := os.Remove(filepath.Join(dir, m[0])); err != nil {
				return "", err
			}
		}
		for _, name := range e.drops {
			if err := os.Remove(filepath.Join(dir, name)); err != nil {
				return "", err
			}
		}
		for name, body := range e.write {
			put(dir, name, body)
		}
		return "", nil
	})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil {
		t.Fatal(err)
	}
	if e.cause == "" {
		if res.Outcome != core.OutcomePublished {
			t.Fatalf("올라가야 하는데 결과 = %+v", res)
		}
		return
	}
	if res.Outcome != core.OutcomeEscalated || len(f.opened) != 0 {
		t.Fatalf("멈춰야 하는데 결과 = %+v, 검토 요청 %d개", res, len(f.opened))
	}
	if got := recordedCause(t, d); got != e.cause {
		t.Errorf("원인 = %q, 기대 %q", got, e.cause)
	}
	if !strings.Contains(res.Detail, e.names) {
		t.Errorf("사유에 %q가 없음: %q", e.names, res.Detail)
	}
}

func TestRun_DiffNotationDoesNotHideChanges(t *testing.T) {
	t.Parallel()
	for name, e := range evasions {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			e.run(t)
		})
	}
}

// 팩토리를 돌리는 사람의 git 설정이 diff의 표기를 바꿔도 판정은 같다. 환경변수를 바꾸므로 나란히 돌리지 않는다.
func TestRun_GitConfigDoesNotChangeTheVerdict(t *testing.T) {
	settings := [][2]string{
		{"diff.renames", "false"}, {"diff.noprefix", "true"}, {"diff.external", "false"}, {"color.ui", "always"},
		{"diff.hide.textconv", "true"},
	}
	t.Setenv("GIT_CONFIG_COUNT", strconv.Itoa(len(settings)))
	for i, s := range settings {
		n := strconv.Itoa(i)
		t.Setenv("GIT_CONFIG_KEY_"+n, s[0])
		t.Setenv("GIT_CONFIG_VALUE_"+n, s[1])
	}
	for _, name := range []string{"테스트를 테스트가 아닌 경로로 옮김", "테스트를 다른 테스트 경로로 옮김", "이진 파일에 비밀값", "다른 글로 바꿔 보이는 속성이 붙은 파일에 비밀값"} {
		t.Run(name, func(t *testing.T) { evasions[name].run(t) })
	}
}
