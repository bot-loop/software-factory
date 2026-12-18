package workspace

import (
	"context"
	"os"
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

// 재작업에서 준비 명령을 다시 돌려도 준비 명령이 다시 쓰지 않은 선언 파일은 가져오지 않는다.
// 2026-12-18 QA. 준비 폴더는 base 끝에서 꺼내므로, 그사이 남이 base에서 바꾼 선언 파일(extra.lock)을
// 이 일감의 폴더로 가져오고 이 일감의 변경으로 셌다.
func TestRefreshSetup_ReworkTakesOnlyRewritten(t *testing.T) {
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

}

// pushToBase는 다른 사람이 main에 files를 올린 것처럼 원격을 앞으로 보낸다.
func pushToBase(t *testing.T, remote string, files map[string]string) {
	t.Helper()
	other := filepath.Join(t.TempDir(), "other")
	gitIn(t, filepath.Dir(other), "clone", "--quiet", remote, other)
	for name, body := range files {
		writeFile(t, filepath.Join(other, filepath.FromSlash(name)), body)
	}
	gitIn(t, other, "add", "-A")
	gitIn(t, other, "commit", "--quiet", "-m", "다른 변경")
	gitIn(t, other, "push", "--quiet", "origin", "main")
}

// firstAttemptPushed는 T-1의 첫 시도가 app.txt를 고쳐 작업 브랜치를 올린 상태를 만든다.
func firstAttemptPushed(t *testing.T, remote, root string) {
	t.Helper()
	w, err := Prepare(context.Background(), runner.Host{}, remote, "main", root, "T-1", false)
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(w.Tree, "app.txt"), "changed\n")
	if _, _, _, err := w.Collect(context.Background()); err != nil {
		t.Fatal(err)
	}
	if _, err := w.CommitAndPush(context.Background(), "첫 시도"); err != nil {
		t.Fatal(err)
	}
}

// 준비 명령은 base 끝의 설정으로 돌므로 준비 폴더도 base 끝의 파일로 만든다.
// 2026-12-18 2차 QA. 준비 폴더를 갈림점에서 꺼내자, base에서 설정과 함께 생긴 준비 스크립트가 없어 재작업이 멈췄다.
func TestRunSetup_ReworkAfterBaseChangedSetup(t *testing.T) {
	isolateGit(t)
	remote, root := remoteRepo(t, map[string]string{ConfigPath: "setup:\n  - echo old\nverify:\n  - test -f app.txt\n", "app.txt": "a\n"}), t.TempDir()
	firstAttemptPushed(t, remote, root)
	pushToBase(t, remote, map[string]string{
		ConfigPath:        "setup:\n  - sh scripts/boot.sh\nverify:\n  - test -f app.txt\n",
		"scripts/boot.sh": "mkdir -p deps && echo ok > deps/x\n",
	})
	again, err := Prepare(context.Background(), runner.Host{}, remote, "main", root, "T-1", true)
	if err != nil {
		t.Fatal(err)
	}
	if ok, failed, out, err := again.RunSetup(context.Background()); err != nil || !ok {
		t.Errorf("재작업의 준비 실패 %q: %s %v", failed, out, err)
	}
}

// 기준선 확인은 지금의 base가 이미 깨졌는지를 본다. 남은 작업 브랜치에서 다시 시작해도 base 끝으로 본다.
// 2026-12-18 2차 QA. 갈림점으로 보자 base에서 이미 고쳐진 실패로 에이전트를 부르지 않고 멈췄다.
func TestRunVerifyOnBase_UsesBaseTipWhenBranchExists(t *testing.T) {
	isolateGit(t)
	remote, root := remoteRepo(t, map[string]string{ConfigPath: "verify:\n  - test -f ok.flag\nverify_baseline: true\n", "app.txt": "a\n"}), t.TempDir()
	firstAttemptPushed(t, remote, root)
	pushToBase(t, remote, map[string]string{"ok.flag": "x\n"})
	again, err := Prepare(context.Background(), runner.Host{}, remote, "main", root, "T-1", false)
	if err != nil {
		t.Fatal(err)
	}
	if ok, _, _, err := again.RunSetup(context.Background()); err != nil || !ok {
		t.Fatal(ok, err)
	}
	if ok, failed, out, err := again.RunVerifyOnBase(context.Background(), nil); err != nil || !ok {
		t.Errorf("base 끝은 통과하는데 기준선이 실패 %q: %s %v", failed, out, err)
	}
}

// 준비 명령을 다시 돌려 받은 의존성은 다음 시도부터 에이전트의 폴더에도 보인다(SPEC §8).
// 2026-12-18 QA. 처음 준비 때 만든 파일을 덮어쓰지 않아, 에이전트는 계속 옛 의존성으로 일했다.
func TestRefreshSetup_UpdatesAgentTree(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote := remoteRepo(t, map[string]string{
		ConfigPath:   "setup:\n  - mkdir -p deps && cp deps.txt deps/lib.txt\nverify:\n  - test -f deps/lib.txt\nrefresh_setup_on: [deps.txt]\n",
		".gitignore": "deps/\n", "deps.txt": "v1\n",
	})
	w, err := Prepare(ctx, runner.Host{}, remote, "main", t.TempDir(), "T-1", false)
	if err != nil {
		t.Fatal(err)
	}
	if ok, _, _, err := w.RunSetup(ctx); err != nil || !ok {
		t.Fatal(ok, err)
	}
	writeFile(t, filepath.Join(w.Tree, "deps.txt"), "v2\n")
	writeFile(t, filepath.Join(w.Tree, "mine.txt"), "에이전트가 만든 파일\n")
	_, files, _, err := w.Collect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if r, err := w.RefreshSetup(ctx, files); err != nil || !r.Ran || !r.OK {
		t.Fatalf("Refresh = %+v, %v", r, err)
	}
	if got := readFile(t, filepath.Join(w.Tree, "deps", "lib.txt")); got != "v2\n" {
		t.Errorf("에이전트 폴더의 의존성 = %q, 다시 받은 것(v2)이어야 함", got)
	}
	if got := readFile(t, filepath.Join(w.Tree, "mine.txt")); got != "에이전트가 만든 파일\n" {
		t.Errorf("에이전트가 만든 파일이 바뀜: %q", got)
	}
}

// 에이전트가 의존성 폴더를 폴더 밖을 가리키는 링크로 바꿔 둬도, 다시 준비할 때 링크 너머의 파일을 지우지 않는다.
func TestRefreshSetup_DoesNotFollowAgentSymlink(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote := remoteRepo(t, map[string]string{
		ConfigPath:   "setup:\n  - mkdir -p deps && cp deps.txt deps/lib.txt\nverify:\n  - true\nrefresh_setup_on: [deps.txt]\n",
		".gitignore": "deps\n", "deps.txt": "v1\n",
	})
	w, err := Prepare(ctx, runner.Host{}, remote, "main", t.TempDir(), "T-1", false)
	if err != nil {
		t.Fatal(err)
	}
	if ok, _, _, err := w.RunSetup(ctx); err != nil || !ok {
		t.Fatal(ok, err)
	}
	outside := t.TempDir()
	writeFile(t, filepath.Join(outside, "lib.txt"), "폴더 밖\n")
	if err := os.RemoveAll(filepath.Join(w.Tree, "deps")); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(w.Tree, "deps")); err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(w.Tree, "deps.txt"), "v2\n")
	_, files, _, err := w.Collect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := w.RefreshSetup(ctx, files); err != nil {
		t.Fatal(err)
	}
	if got := readFile(t, filepath.Join(outside, "lib.txt")); got != "폴더 밖\n" {
		t.Errorf("링크 너머의 파일이 바뀜: %q", got)
	}
}
