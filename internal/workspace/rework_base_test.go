package workspace

import (
	"context"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/runner"
)

// 재작업은 검토 중인 브랜치에서 다시 시작한다. 그사이 base가 앞으로 가도 남의 변경은 이 일감의 변경으로 세지 않는다.
// 2026-12-18 실제 운영에서 llm-wiki #124의 재작업이, 같은 날 main에 병합된 README 변경 때문에 범위 밖(out_of_scope)으로 멈췄다.
func TestCollect_ReworkIgnoresBaseMovedSince(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote, root := flowRemote(t), t.TempDir()

	w, err := Prepare(ctx, runner.Host{}, remote, "main", root, "T-1", false)
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(w.Tree, "app.txt"), "changed\n")
	if _, _, _, err := w.Collect(ctx); err != nil {
		t.Fatal(err)
	}
	if _, err := w.CommitAndPush(ctx, "첫 시도"); err != nil {
		t.Fatal(err)
	}

	// 검토를 기다리는 동안 사람이 main에 다른 변경을 올린다. 하나는 보호 경로다
	other := filepath.Join(t.TempDir(), "other")
	gitIn(t, filepath.Dir(other), "clone", "--quiet", remote, other)
	writeFile(t, filepath.Join(other, "old.txt"), "사람이 고침\n")
	writeFile(t, filepath.Join(other, "norms", "새 규범.md"), "규범\n")
	gitIn(t, other, "add", "-A")
	gitIn(t, other, "commit", "--quiet", "-m", "다른 변경")
	gitIn(t, other, "push", "--quiet", "origin", "main")

	again, err := Prepare(ctx, runner.Host{}, remote, "main", root, "T-1", false)
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(again.Tree, "new.txt"), "수정 요청 반영\n")
	diff, files, changed, err := again.Collect(ctx)
	if err != nil || !changed {
		t.Fatalf("changed=%v err=%v", changed, err)
	}
	if want := []string{"app.txt", "new.txt"}; !slices.Equal(files, want) {
		t.Errorf("변경 파일 = %q, 기대 %q (base가 앞으로 간 만큼이 섞이면 안 됨)", files, want)
	}
	if hit := again.ProtectedChanges(files); len(hit) > 0 {
		t.Errorf("남이 main에 올린 보호 경로가 이 일감의 변경으로 잡힘: %q", hit)
	}
	if strings.Contains(diff, "old.txt") || strings.Contains(diff, "norms/") {
		t.Errorf("리뷰어에게 줄 diff에 남의 변경이 섞임:\n%s", diff)
	}
	if counted, err := again.Counted(ctx); err != nil || !slices.Equal(counted, []string{"app.txt", "new.txt"}) {
		t.Errorf("Counted = %q, %v", counted, err)
	}
}

// 재작업에서 준비 명령을 다시 돌릴 때도 브랜치가 갈라진 시점을 기준으로 한다.
// 2026-12-18 QA. 준비 폴더를 base 끝으로 만들어, 그사이 남이 base에서 바꾼 선언 파일(extra.lock)을
// 이 일감의 폴더로 가져오고 이 일감의 변경으로 셌다.
func TestRefreshSetup_ReworkUsesForkPoint(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote := remoteRepo(t, map[string]string{
		ConfigPath:   "setup:\n  - mkdir -p deps && cp deps.txt deps/lib.txt\nverify:\n  - test -f deps/lib.txt\nrefresh_setup_on: [deps.txt, extra.lock]\n",
		".gitignore": "deps/\n", "app.txt": "a\n", "deps.txt": "v1\n", "extra.lock": "old\n",
	})
	root := t.TempDir()
	w, err := Prepare(ctx, runner.Host{}, remote, "main", root, "T-1", false)
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(w.Tree, "deps.txt"), "v2\n")
	if _, _, _, err := w.Collect(ctx); err != nil {
		t.Fatal(err)
	}
	if _, err := w.CommitAndPush(ctx, "첫 시도"); err != nil {
		t.Fatal(err)
	}

	other := filepath.Join(t.TempDir(), "other")
	gitIn(t, filepath.Dir(other), "clone", "--quiet", remote, other)
	writeFile(t, filepath.Join(other, "extra.lock"), "남이 바꿈\n")
	gitIn(t, other, "add", "-A")
	gitIn(t, other, "commit", "--quiet", "-m", "다른 변경")
	gitIn(t, other, "push", "--quiet", "origin", "main")

	again, err := Prepare(ctx, runner.Host{}, remote, "main", root, "T-1", true)
	if err != nil {
		t.Fatal(err)
	}
	if ok, failed, out, err := again.RunSetup(ctx); err != nil || !ok {
		t.Fatalf("준비 실패 %s: %s %v", failed, out, err)
	}
	writeFile(t, filepath.Join(again.Tree, "app.txt"), "수정 요청 반영\n")
	_, files, _, err := again.Collect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	r, err := again.RefreshSetup(ctx, files)
	if err != nil || !r.Ran || !r.OK {
		t.Fatalf("Refresh = %+v, %v", r, err)
	}
	if want := []string{"app.txt", "deps.txt"}; !slices.Equal(r.Files, want) {
		t.Errorf("다시 준비한 뒤 변경 파일 = %q, 기대 %q", r.Files, want)
	}
	if got := readFile(t, filepath.Join(again.Tree, "extra.lock")); got != "old\n" {
		t.Errorf("extra.lock = %q, 브랜치의 것(old)이어야 함", got)
	}
	if got := readFile(t, filepath.Join(again.afterSetup, "deps", "lib.txt")); got != "v2\n" {
		t.Errorf("준비 명령이 브랜치의 선언(v2)으로 돌지 않음: %q", got)
	}
	if got := readFile(t, filepath.Join(again.afterSetup, "extra.lock")); got != "old\n" {
		t.Errorf("준비 폴더의 extra.lock = %q, 갈림점의 것(old)이어야 함", got)
	}
}
