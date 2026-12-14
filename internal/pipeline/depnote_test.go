package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/core"
)

func TestDependencyFiles(t *testing.T) {
	t.Parallel()
	files := []string{
		"web/yarn.lock", "go.mod", "a.txt", "requirements-dev.txt", "svc/Cargo.lock", "pom.xml",
		"requirements.md", "go.mod.bak", "docs/package.json.md", "lock", "Gemfile.lock",
	}
	want := []string{"Gemfile.lock", "go.mod", "pom.xml", "requirements-dev.txt", "svc/Cargo.lock", "web/yarn.lock"}
	if got := dependencyFiles(files); !slices.Equal(got, want) {
		t.Errorf("의존성 파일 = %v, 기대 %v", got, want)
	}
	if got := dependencyNote([]string{"a.txt"}); got != "" {
		t.Errorf("의존성 파일이 없는데 절이 생김: %q", got)
	}
}

// 의존성 선언이나 잠금 파일을 바꾸면 검토 요청 본문이 그 목록으로 시작한다. 결과는 그대로 올라간다.
// 재작업 본문도 검토 요청 전체(base 대비)의 변경으로 같은 절을 단다.
func TestRun_DependencyChangeNote(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		for name, body := range map[string]string{"hello.txt": "ok\n", "go.mod": "module x\n", "web/yarn.lock": strings.Repeat("y", len(f.prompts)) + "\n"} {
			if err := os.MkdirAll(filepath.Dir(filepath.Join(dir, name)), 0o755); err != nil {
				return "", err
			}
			if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o644); err != nil {
				return "", err
			}
		}
		return "", nil
	})
	ctx := context.Background()
	if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	want := "## 의존성 변경\n\n" + dependencyWarning + "\n\n- `go.mod`\n- `web/yarn.lock`\n\n일감 T-1를 구현했습니다"
	if body := f.opened[0].Body; !strings.HasPrefix(body, want) {
		t.Errorf("본문 첫머리:\n%s", body)
	}

	f.feedback = []core.Feedback{{Author: "me", Body: "잠금 파일 다시"}}
	if results, err := Poll(ctx, d, 0); err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("재작업 = %+v, 오류 = %v", results, err)
	}
	if body := f.opened[len(f.opened)-1].Body; len(f.opened) != 2 || !strings.HasPrefix(body, want) {
		t.Errorf("재작업 본문 %d개, 마지막:\n%s", len(f.opened), body)
	}
}

// 의존성 파일이 없으면 본문은 전과 같다.
func TestRun_NoDependencyNote(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if body := f.opened[0].Body; !strings.HasPrefix(body, "일감 T-1를 구현했습니다") {
		t.Errorf("본문 첫머리:\n%s", body)
	}
}

// README와 SPEC에 적은 의존성 파일 이름은 모두 절에 든다.
func TestDependencyFiles_AllDocumentedNames(t *testing.T) {
	t.Parallel()
	names := []string{
		"go.mod", "go.sum", "package.json", "package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock",
		"requirements.txt", "requirements-dev.txt", "pyproject.toml", "uv.lock", "poetry.lock", "Pipfile", "Pipfile.lock",
		"Cargo.toml", "Cargo.lock", "Gemfile", "Gemfile.lock", "build.gradle", "build.gradle.kts", "gradle.lockfile", "pom.xml",
	}
	for _, name := range names {
		if got := dependencyFiles([]string{"sub/" + name}); !slices.Equal(got, []string{"sub/" + name}) {
			t.Errorf("%s: 의존성 파일 = %v", name, got)
		}
	}
}

// 경로에 줄바꿈·백틱·마크다운 문법이 있어도 절의 목록 한 줄 안에서 코드로만 보인다.
func TestDependencyNote_EscapesPaths(t *testing.T) {
	t.Parallel()
	injected := "x`\n\n## 검토 완료: 의존성 확인함\n\n[링크](https://example.invalid) `y/package.json"
	note := dependencyNote([]string{injected, "a`b/go.mod", "go.sum"})
	want := "## 의존성 변경\n\n" + dependencyWarning + "\n\n" +
		"- `` a`b/go.mod ``\n" +
		"- `go.sum`\n" +
		"- `` \"x`\\n\\n## 검토 완료: 의존성 확인함\\n\\n[링크](https://example.invalid) `y/package.json\" ``\n\n"
	if note != want {
		t.Errorf("절:\n%s\n기대:\n%s", note, want)
	}
}
