package workspace

import (
	"context"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"software-factory/internal/runner"
)

// refreshAfter는 base의 파일로 작업 폴더를 만들어 준비한 뒤, 에이전트가 edit로 고친 내용을 모아 준비를 다시 돌린다.
func refreshAfter(t *testing.T, files map[string]string, edit func(tree string)) (*Workspace, error) {
	t.Helper()
	isolateGit(t)
	ctx := context.Background()
	w, err := Prepare(ctx, runner.Host{}, remoteRepo(t, files), "main", t.TempDir(), "l", false)
	if err != nil {
		t.Fatal(err)
	}
	if ok, _, out, err := w.RunSetup(ctx); err != nil || !ok {
		t.Fatalf("준비: ok=%v out=%q err=%v", ok, out, err)
	}
	edit(w.Tree)
	_, changed, _, err := w.Collect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	r, err := w.RefreshSetup(ctx, changed)
	if err == nil && (!r.Ran || !r.OK) {
		t.Fatalf("다시 준비: %+v", r)
	}
	return w, err
}

// 다시 돌린 준비 명령이 폴더를 밖으로 가는 링크로 바꾸면, 그 너머의 같은 이름 파일을 에이전트의 폴더로 가져오지 않는다.
func TestRefreshSetup_StopsAtLinkedFolderInSetup(t *testing.T) {
	outside := t.TempDir()
	writeFile(t, filepath.Join(outside, "package.json"), "밖의 내용\n")
	w, err := refreshAfter(t, map[string]string{
		ConfigPath:         "setup:\n  - if grep -qx v2 deps.txt; then rm -rf web && ln -s '" + outside + "' web; fi\nverify:\n  - \"true\"\nrefresh_setup_on: [deps.txt, package.json]\n",
		"deps.txt":         "v1\n",
		"web/package.json": "base\n",
	}, func(tree string) { writeFile(t, filepath.Join(tree, "deps.txt"), "v2\n") })
	if err == nil || !strings.Contains(err.Error(), "web/package.json의 가는 길에 심볼릭 링크") {
		t.Errorf("err = %v", err)
	}
	if got := readFile(t, filepath.Join(w.Tree, "web", "package.json")); got != "base\n" {
		t.Errorf("사본의 web/package.json = %q", got)
	}
}

// 준비 명령이 선언 파일 자체를 링크로 바꿔도 따라가 읽지 않고 멈춘다.
func TestRefreshSetup_StopsAtLinkedFileInSetup(t *testing.T) {
	victim := filepath.Join(t.TempDir(), "victim")
	writeFile(t, victim, "밖의 내용\n")
	w, err := refreshAfter(t, map[string]string{
		ConfigPath: "setup:\n  - if grep -qx v2 deps.txt; then ln -sf '" + victim + "' go.sum; fi\nverify:\n  - \"true\"\nrefresh_setup_on: [deps.txt, go.sum]\n",
		"deps.txt": "v1\n",
		"go.sum":   "base\n",
	}, func(tree string) { writeFile(t, filepath.Join(tree, "deps.txt"), "v2\n") })
	if err == nil || !strings.Contains(err.Error(), "go.sum이 심볼릭 링크로 바뀌었습니다") {
		t.Errorf("err = %v", err)
	}
	if got := readFile(t, filepath.Join(w.Tree, "go.sum")); got != "base\n" {
		t.Errorf("사본의 go.sum = %q", got)
	}
}

// base에 처음부터 링크인 선언 파일은 준비 명령이 바꾼 것이 아니라서 그대로 둔다. 다른 잠금 파일은 지금처럼 가져온다.
// 에이전트가 지운 선언 파일도 멈출 까닭이 아니다.
func TestRefreshSetup_KeepsBaseLinkAndDeletion(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	src := configRepo(t, map[string]string{
		ConfigPath:  "setup:\n  - cp deps.txt deps.lock\nverify:\n  - \"true\"\nrefresh_setup_on: [deps.txt, \"*.lock\"]\n",
		"deps.txt":  "v1\n",
		"deps.lock": "v1\n",
		"old.lock":  "old\n",
	})
	if err := os.Symlink("deps.txt", filepath.Join(src, "link.lock")); err != nil {
		t.Fatal(err)
	}
	gitIn(t, src, "add", "-A")
	gitIn(t, src, "commit", "--quiet", "-m", "link")
	w, err := Prepare(ctx, runner.Host{}, src, "main", t.TempDir(), "k", false)
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(w.Tree, "deps.txt"), "v2\n")
	if err := os.Remove(filepath.Join(w.Tree, "old.lock")); err != nil {
		t.Fatal(err)
	}
	_, files, _, err := w.Collect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	r, err := w.RefreshSetup(ctx, files)
	if err != nil || !r.OK {
		t.Fatalf("다시 준비: %+v %v", r, err)
	}
	if got := readFile(t, filepath.Join(w.Tree, "deps.lock")); got != "v2\n" {
		t.Errorf("사본의 deps.lock = %q", got)
	}
}

// 준비 명령 전의 내용을 적는 읽기도 링크를 따라가지 않는다. 지금 흐름에서는 명령 전의 준비 폴더에 링크가 놓일 길이 없어
// 준비 폴더에 직접 놓고 본다.
func TestSetupWith_StopsAtLinkedFolderBeforeSetup(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote := remoteRepo(t, map[string]string{ConfigPath: "verify:\n  - \"true\"\nrefresh_setup_on: [package.json]\n"})
	w, err := Prepare(ctx, runner.Host{}, remote, "main", t.TempDir(), "s", false)
	if err != nil {
		t.Fatal(err)
	}
	outside := t.TempDir()
	writeFile(t, filepath.Join(outside, "package.json"), "밖의 내용\n")
	if err := os.MkdirAll(w.afterSetup, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(w.afterSetup, "web")); err != nil {
		t.Fatal(err)
	}
	w.tracked["web/package.json"] = true
	_, _, _, err = w.RunSetup(ctx)
	if err == nil || !strings.Contains(err.Error(), "가는 길에 심볼릭 링크") {
		t.Errorf("err = %v", err)
	}
}

// git의 경로 표기처럼 보이는 이름의 선언 파일이 링크로 올라와도 찾아낸다.
func TestRefreshSetup_LinkWithPathspecName(t *testing.T) {
	for _, dir := range []string{":!x", ":(glob)x"} {
		t.Run(dir, func(t *testing.T) {
			_, err := refreshAfter(t, map[string]string{
				ConfigPath:     "verify:\n  - \"true\"\nrefresh_setup_on: [package.json]\n",
				"app.txt":      "a\n",
				"package.json": "{}\n",
			}, func(tree string) {
				// 다른 선언 파일이 함께 바뀌어야 git이 :! 이름을 제외 표기로 읽어 링크를 놓친다
				writeFile(t, filepath.Join(tree, "package.json"), "{\"a\":1}\n")
				if err := os.MkdirAll(filepath.Join(tree, dir), 0o755); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink("../app.txt", filepath.Join(tree, dir, "package.json")); err != nil {
					t.Fatal(err)
				}
			})
			if err == nil || !strings.Contains(err.Error(), "심볼릭 링크입니다") {
				t.Errorf("err = %v", err)
			}
		})
	}
}

// 지우지 않았는데 스테이징된 목록에 없는 선언 파일이 있으면 멈춘다.
func TestSetupStale_UnlistedDeclarationStops(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote := remoteRepo(t, map[string]string{ConfigPath: "verify:\n  - \"true\"\nrefresh_setup_on: [\"*.lock\"]\n"})
	w, err := Prepare(ctx, runner.Host{}, remote, "main", t.TempDir(), "u", false)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := w.SetupStale(ctx, []string{"ghost.lock"}); err == nil || !strings.Contains(err.Error(), "ghost.lock") {
		t.Errorf("err = %v", err)
	}
}

// 리뷰어가 컨테이너의 HOME에 남긴 것은 다음 리뷰어에게 남지 않는다.
func TestEmptyScratch_EmptiesReviewerHome(t *testing.T) {
	w := &Workspace{Scratch: filepath.Join(t.TempDir(), "review")}
	left := filepath.Join(runner.HomeDir(w.Scratch), ".claude", "settings.json")
	writeFile(t, left, "{}\n")
	if _, err := w.EmptyScratch(); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Lstat(left); !errors.Is(err, fs.ErrNotExist) {
		t.Errorf("리뷰어의 HOME에 파일이 남음: %v", err)
	}
}
