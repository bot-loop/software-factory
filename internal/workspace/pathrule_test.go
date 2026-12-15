package workspace

import (
	"context"
	"errors"
	"path"
	"slices"
	"strings"
	"testing"
)

// 경로 규칙은 보호 경로, require_tests_for, refresh_setup_on, 일감이 정한 고쳐도 되는 경로가 함께 쓴다.
func TestPathRuleShapes(t *testing.T) {
	cases := []struct {
		rule string
		hit  []string
		miss []string
	}{
		{"app", []string{"app", "app/z.go", "app/x/z.go", "src/app/z.go"}, []string{"apps/z.go", "z.go"}},
		{"app/", []string{"app", "app/z.go", "app/x/z.go"}, []string{"src/app/z.go", "apps/z.go"}},
		{"app/**", []string{"app", "app/z.go", "app/x/y/z.go"}, []string{"src/app/z.go", "apps/z.go"}},
		{"app/**/*.go", []string{"app/z.go", "app/x/y/z.go"}, []string{"app/z.md", "src/app/z.go"}},
		{"app/*.go", []string{"app/z.go"}, []string{"app/x/z.go"}},
		{"**/MANIFEST", []string{"MANIFEST", "raw/MANIFEST", "a/b/MANIFEST", "raw/MANIFEST/x"}, []string{"MANIFEST.md"}},
		{"*.lock", []string{"yarn.lock", "web/yarn.lock"}, []string{"yarn.lock.md"}},
		{"raw/MANIFEST", []string{"raw/MANIFEST"}, []string{"sub/raw/MANIFEST"}},
	}
	for _, c := range cases {
		if err := CheckPathRule(c.rule); err != nil {
			t.Errorf("규칙 %q: %v", c.rule, err)
		}
		w := &Workspace{Protected: []string{c.rule}}
		if got := InsidePaths([]string{c.rule}, c.hit); !slices.Equal(got, c.hit) {
			t.Errorf("규칙 %q: 맞은 것 %v, 기대 %v", c.rule, got, c.hit)
		}
		// 보호 경로도 같은 규칙으로 막는다.
		if got := w.ProtectedChanges(c.hit); !slices.Equal(got, c.hit) {
			t.Errorf("보호 경로 %q: 막은 것 %v, 기대 %v", c.rule, got, c.hit)
		}
		if got := InsidePaths([]string{c.rule}, c.miss); len(got) > 0 {
			t.Errorf("규칙 %q: 맞지 않아야 할 %v가 맞음", c.rule, got)
		}
		if got := w.ProtectedChanges(c.miss); len(got) > 0 {
			t.Errorf("보호 경로 %q: 막지 않아야 할 %v를 막음", c.rule, got)
		}
	}
}

func TestCheckPathRule_RejectsUnsupportedShapes(t *testing.T) {
	for _, rule := range []string{"", "/app", "app//x", "app/[x", `app\`, "app/**.go", "a**/x", "./app", "app/../x"} {
		if err := CheckPathRule(rule); err == nil {
			t.Errorf("규칙 %q를 받음", rule)
		}
	}
}

// legacyProtects는 이 변경 전의 규칙 판정이다. 새 판정은 이것이 맞힌 것을 모두 맞혀야 한다(보호 경로가 좁아지지 않음).
func legacyProtects(rule, file string) bool {
	if dir, ok := strings.CutSuffix(rule, "/"); ok {
		return file == dir || strings.HasPrefix(file, rule)
	}
	target := file
	if !strings.Contains(rule, "/") {
		target = path.Base(file)
	}
	ok, err := path.Match(rule, target)
	return err == nil && ok
}

func TestPathRule_WidensLegacy(t *testing.T) {
	rules := append(slices.Clone(DefaultProtected), "norms/", "raw/MANIFEST", "*.lock", "docs/*", "*", "a/*/c", "?.go", "[ab].txt", "x/y/")
	files := []string{".github/workflows/ci.yml", ".github", ".claude", ".claude/settings.json", "docs/AGENTS.md", "AGENTS.md",
		"pkg/.gitattributes", "raw/MANIFEST", "sub/raw/MANIFEST", "web/yarn.lock", "norms", "norms/a.md", "norms.md",
		"docs/a", "docs/a/b", "a/b/c", "a/b/c/d", "b.go", "x/b.go", "a.txt", "x/y", "x/y/z", ".factory.yaml", "sub/.factory.yaml"}
	for _, rule := range rules {
		for _, f := range files {
			if legacyProtects(rule, f) && !protects(rule, f) {
				t.Errorf("규칙 %q가 전에는 %q를 맞혔는데 지금은 아님", rule, f)
			}
		}
	}
}

// 지원하지 않는 모양을 protected_paths, require_tests_for, refresh_setup_on에 적으면 설정 오류다.
// 전에는 아무것도 맞히지 않아 조용히 꺼졌다.
func TestReadConfig_RejectsUnsupportedPathRule(t *testing.T) {
	for _, key := range []string{"protected_paths", "require_tests_for", "refresh_setup_on"} {
		cfg := "verify:\n  - true\n" + key + ":\n  - \"app/**.go\"\n"
		_, err := readConfig(context.Background(), configRepo(t, map[string]string{ConfigPath: cfg}), "HEAD")
		if !errors.Is(err, ErrConfig) || !strings.Contains(err.Error(), key) {
			t.Errorf("%s: 오류 = %v", key, err)
		}
	}
}

// 일감이 정한 고쳐도 되는 경로(범위 검사)는 옛 판정보다 넓어지지 않는다. 막는 쪽만 넓힌다.
// 옛 판정이 범위 밖으로 본 조합은 새 판정도 범위 밖이다. **를 적은 규칙은 뜻이 바뀌어 뺀다.
func TestOutsidePaths_NoWiderThanLegacy(t *testing.T) {
	rules := []string{"internal/*", "internal", "internal/", "docs/", "raw/MANIFEST", "*.lock", "docs/*", "*", "a/*/c", "?.go", "[ab].txt", "x/y/", "AGENTS.md"}
	files := []string{"internal/a.go", "internal/a/b.go", "internal", "x/internal/a.go", "docs", "docs/a", "docs/a/b", "raw/MANIFEST",
		"raw/MANIFEST/x", "sub/raw/MANIFEST", "web/yarn.lock", "web/yarn.lock/x", "a/b/c", "a/b/c/d", "b.go", "x/b.go", "a.txt",
		"x/y", "x/y/z", "AGENTS.md", "docs/AGENTS.md", "AGENTS.md/x"}
	for _, rule := range rules {
		for _, f := range files {
			if !legacyProtects(rule, f) && len(OutsidePaths([]string{rule}, []string{f})) == 0 {
				t.Errorf("규칙 %q가 전에는 %q를 범위 밖으로 봤는데 지금은 범위 안", rule, f)
			}
		}
	}
	// **를 적으면 여러 단계를 허용한다.
	if got := OutsidePaths([]string{"internal/**"}, []string{"internal/a.go", "internal/a/b.go", "cmd/x.go"}); !slices.Equal(got, []string{"cmd/x.go"}) {
		t.Errorf("internal/**의 범위 밖 = %v", got)
	}
}
