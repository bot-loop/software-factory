package workspace

import (
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"testing"
)

func TestProtectedChanges(t *testing.T) {
	w := &Workspace{Protected: append(append([]string{}, DefaultProtected...), "norms/", "raw/MANIFEST", "*.lock")}
	files := []string{
		".github/workflows/ci.yml", // 폴더 아래
		".claude",                  // 폴더 자리에 놓은 심볼릭 링크
		"docs/AGENTS.md",           // 하위 폴더의 규칙 파일
		"pkg/.gitattributes",       // diff를 감출 수 있는 파일
		"raw/MANIFEST",             // 경로 전체 규칙
		"web/yarn.lock",            // 이름 glob
		"src/main.go",
		"sub/raw/MANIFEST", // 경로 전체 규칙은 다른 위치에 안 걸린다
		"norms.md",
		"tools/cfg/settings.json",
	}
	want := []string{".github/workflows/ci.yml", ".claude", "docs/AGENTS.md", "pkg/.gitattributes", "raw/MANIFEST", "web/yarn.lock"}
	if got := w.ProtectedChanges(files); !slices.Equal(got, want) {
		t.Errorf("보호 경로 = %v\n기대 = %v", got, want)
	}
}

// Codex CLI는 저장소 안 .codex/config.toml의 설정을 그대로 실행한다(CVE-2025-61260).
// 대상 레포 설정에 적지 않아도 기본 보호 경로로 멈춘다.
func TestProtectedChanges_CodexConfig(t *testing.T) {
	w := &Workspace{Protected: append([]string{}, DefaultProtected...)}
	files := []string{".codex/config.toml", ".codex", "src/.codex.go"}
	want := []string{".codex/config.toml", ".codex"}
	if got := w.ProtectedChanges(files); !slices.Equal(got, want) {
		t.Errorf("보호 경로 = %v\n기대 = %v", got, want)
	}
}

// 일감의 고쳐도 되는 경로는 보호 경로와 같은 규칙으로 맞춘다.
func TestOutsidePaths(t *testing.T) {
	patterns := []string{"docs/", "raw/MANIFEST", "*.lock"}
	files := []string{"docs", "docs/a/b.md", "raw/MANIFEST", "web/yarn.lock", "sub/raw/MANIFEST", "docs.md", "app/b.txt"}
	want := []string{"sub/raw/MANIFEST", "docs.md", "app/b.txt"}
	if got := OutsidePaths(patterns, files); !slices.Equal(got, want) {
		t.Errorf("범위 밖 = %v\n기대 = %v", got, want)
	}
}

func TestRemoveAll_ReadOnlyDirectories(t *testing.T) {
	root := filepath.Join(t.TempDir(), "top")
	deep := filepath.Join(root, "home", "go", "pkg", "mod", "x@v1")
	if err := os.MkdirAll(deep, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(deep, "f.go"), nil, 0o444); err != nil {
		t.Fatal(err)
	}
	for _, d := range []string{deep, filepath.Dir(deep)} {
		if err := os.Chmod(d, 0o555); err != nil {
			t.Fatal(err)
		}
	}
	if err := RemoveAll(root); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(root); !errors.Is(err, fs.ErrNotExist) {
		t.Errorf("남아 있음: %v", err)
	}
	if err := RemoveAll(root); err != nil {
		t.Errorf("없는 폴더: %v", err)
	}
}

// 에이전트가 쓰던 폴더에 파일을 쓸 때 심어 둔 링크를 따라 폴더 밖에 쓰면 안 된다.
func TestReplaceFile_DoesNotWriteThroughSymlinks(t *testing.T) {
	root, outside := t.TempDir(), t.TempDir()
	victim := filepath.Join(outside, "victim")
	if err := os.WriteFile(victim, []byte("keep"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(victim, filepath.Join(root, "go.sum")); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(root, "sub")); err != nil {
		t.Fatal(err)
	}

	if err := replaceFile(root, "go.sum", []byte("new"), 0o644); err != nil {
		t.Fatal(err)
	}
	if got, _ := os.ReadFile(filepath.Join(root, "go.sum")); string(got) != "new" {
		t.Errorf("go.sum = %q", got)
	}
	if err := replaceFile(root, "sub/victim", []byte("new"), 0o644); err == nil {
		t.Error("링크인 폴더 너머로 썼는데 오류가 없음")
	}
	if got, _ := os.ReadFile(victim); string(got) != "keep" {
		t.Errorf("폴더 밖의 파일이 바뀜: %q", got)
	}
}
