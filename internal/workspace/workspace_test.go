package workspace

import (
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
