package workspace

import (
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
)

func TestDelete(t *testing.T) {
	root, outside := filepath.Join(t.TempDir(), "tree"), t.TempDir()
	write := func(path string) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte("x\n"), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	for _, f := range []string{"internal/x/old.go", "internal/x/keep.go", "a/b.txt", ".git/config", "sub/.git/config"} {
		write(filepath.Join(root, f))
	}
	victim := filepath.Join(outside, "victim")
	write(victim)
	sibling := filepath.Join(filepath.Dir(root), "sibling") // 작업 폴더 바로 옆의 파일
	write(sibling)
	for link, target := range map[string]string{"out": outside, "direct": victim, "gitlink": filepath.Join(root, ".git"),
		"gone": filepath.Join(outside, "nowhere"), "chain": "gone", "inner": "nothing-here",
		"loop-a": "loop-b", "loop-b": "loop-a", "self": "self", "into-loop": "loop-a/deeper", "file": "internal/x/keep.go"} {
		if err := os.Symlink(target, filepath.Join(root, link)); err != nil {
			t.Fatal(err)
		}
	}
	w := &Workspace{Tree: root}

	for _, ok := range []string{"internal/x/old.go", "./a/../a/b.txt"} {
		if err := w.Delete(ok); err != nil {
			t.Errorf("Delete(%q) = %v, 지워져야 함", ok, err)
		}
	}
	for _, gone := range []string{"internal/x/old.go", "a/b.txt"} {
		if _, err := os.Lstat(filepath.Join(root, gone)); !os.IsNotExist(err) {
			t.Errorf("%s가 남아 있음: %v", gone, err)
		}
	}

	refused := []struct{ path, reason string }{
		{"", "비어 있음"},
		{victim, "절대 경로"},
		{"../sibling", "벗어나는"},
		{"internal/../../sibling", "벗어나는"},
		{"internal/x", "디렉터리"},
		{".", "디렉터리"},
		{"out/victim", "심볼릭 링크"},
		{"out/missing.go", "심볼릭 링크"},
		{"out/none/missing.go", "심볼릭 링크"},
		{"gone/missing.go", "심볼릭 링크"},
		{"gone/none/missing.go", "심볼릭 링크"},
		{"chain/missing.go", "심볼릭 링크"},
		{"inner/missing.go", "없는 파일"},
		{"loop-a/missing.go", "순환"},
		{"loop-b/none/missing.go", "순환"},
		{"self/missing.go", "순환"},
		{"into-loop/missing.go", "순환"},
		{"internal/x/keep.go/missing.go", "읽을 수 없음"},
		{"file/missing.go", "읽을 수 없음"},
		{"loop-a", "일반 파일이 아님"},
		{"direct", "일반 파일이 아님"},
		{".git/config", ".git"},
		{"sub/.git/config", ".git"},
		{"gitlink/config", ".git"},
		{"internal/x/none.go", "없는 파일"},
		{"none/none.go", "없는 파일"},
	}
	for _, c := range refused {
		err := w.Delete(c.path)
		if err == nil || !strings.Contains(err.Error(), c.reason) {
			t.Errorf("Delete(%q) = %v, 사유에 %q가 있어야 함", c.path, err, c.reason)
		}
	}
	for _, kept := range []string{victim, sibling, filepath.Join(root, "internal/x/keep.go"), filepath.Join(root, ".git/config"),
		filepath.Join(root, "sub/.git/config"), filepath.Join(root, "direct")} {
		if _, err := os.Lstat(kept); err != nil {
			t.Errorf("지우면 안 되는 %s가 없어짐: %v", kept, err)
		}
	}
}

// 거부 사유를 고를 때 대상 없는 링크를 따라가는 횟수에는 상한이 있다. 순환이 아니어도 그 안에서 끝난다.
func TestDeleteLongLinkChain(t *testing.T) {
	root := filepath.Join(t.TempDir(), "tree")
	if err := os.MkdirAll(root, 0o755); err != nil {
		t.Fatal(err)
	}
	name := func(i int) string { return "l" + strconv.Itoa(i) }
	for i := 0; i < maxLinkHops+5; i++ { // 마지막 링크의 대상은 없다
		if err := os.Symlink(name(i+1), filepath.Join(root, name(i))); err != nil {
			t.Fatal(err)
		}
	}
	w := &Workspace{Tree: root}
	if err := w.Delete(name(0) + "/missing.go"); err == nil || !strings.Contains(err.Error(), "너무 길게") {
		t.Errorf("긴 링크 사슬: %v, 사유에 상한이 나와야 함", err)
	}
	if err := w.Delete(name(10) + "/missing.go"); err == nil || !strings.Contains(err.Error(), "없는 파일") {
		t.Errorf("상한 안의 링크 사슬: %v, 없는 파일이어야 함", err)
	}
}
