package workspace

import (
	"context"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/gitx"
	"software-factory/internal/runner"
)

// isolateGit은 이 프로그램이 돌리는 git 명령이 사용자 설정(서명, 훅 등)을 읽지 않고 커밋할 수 있게 한다.
func isolateGit(t *testing.T) {
	t.Helper()
	for k, v := range map[string]string{
		"GIT_CONFIG_GLOBAL": os.DevNull, "GIT_CONFIG_SYSTEM": os.DevNull,
		"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.com",
		"GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.com",
	} {
		t.Setenv(k, v)
	}
}

// remoteRepo는 main 브랜치에 files를 커밋한 bare 저장소를 만들어 원격 주소로 쓴다. 네트워크 없이 로컬 경로로 받는다.
func remoteRepo(t *testing.T, files map[string]string) string {
	t.Helper()
	src := configRepo(t, files)
	bare := filepath.Join(t.TempDir(), "remote.git")
	gitIn(t, filepath.Dir(bare), "clone", "--quiet", "--bare", src, bare)
	return bare
}

func writeFile(t *testing.T, path, body string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}

func readFile(t *testing.T, path string) string {
	t.Helper()
	b, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return string(b)
}

const flowConfig = `setup:
  - mkdir -p deps && cp deps.txt deps/lib.txt
verify:
  - test -f deps/lib.txt
  - test ! -e ignored.log
  - grep -qx changed app.txt
protected_paths: [norms/]
refresh_setup_on: [deps.txt]
verify_baseline: true
verify_rerun: true
max_changed_files: 5
require_tests_for: ["*.go"]
checks:
  - name: deps
    run: test -f deps/lib.txt
`

func flowRemote(t *testing.T) string {
	return remoteRepo(t, map[string]string{
		ConfigPath:   flowConfig,
		".gitignore": "deps/\n*.log\n",
		"app.txt":    "base\n",
		"old.txt":    "old\n",
		"deps.txt":   "v1\n",
	})
}

// 작업 폴더를 받아 준비·점검·수집·검증을 거쳐 원격에 올리고, 다음 실행이 그 브랜치에서 이어 가는 흐름.
func TestPrepareCollectVerifyAndPush(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote, root := flowRemote(t), t.TempDir()

	w, err := Prepare(ctx, runner.Host{}, remote, "main", root, "task/1 x", false)
	if err != nil {
		t.Fatal(err)
	}
	if w.Branch != "factory/task-1-x" || w.Base != "main" || len(w.BaseSHA) != 40 {
		t.Errorf("branch=%q base=%q sha=%q", w.Branch, w.Base, w.BaseSHA)
	}
	if !slices.Equal(w.Verify, []string{"test -f deps/lib.txt", "test ! -e ignored.log", "grep -qx changed app.txt"}) {
		t.Errorf("verify = %q", w.Verify)
	}
	if !slices.Equal(w.Protected, append(slices.Clone(DefaultProtected), "norms/")) {
		t.Errorf("보호 경로 = %v", w.Protected)
	}
	if !w.Baseline || !w.Rerun || w.MaxFiles != 5 || !slices.Equal(w.RequireTests, []string{"*.go"}) || len(w.Checks) != 1 {
		t.Errorf("설정 = baseline %v rerun %v max %d tests %v checks %v", w.Baseline, w.Rerun, w.MaxFiles, w.RequireTests, w.Checks)
	}
	if got := readFile(t, filepath.Join(w.Tree, "app.txt")); got != "base\n" {
		t.Errorf("사본의 app.txt = %q", got)
	}
	if _, err := os.Stat(filepath.Join(w.Tree, ".git")); err != nil {
		t.Errorf("사본에 에이전트용 저장소가 없음: %v", err)
	}

	ok, failed, _, err := w.RunSetup(ctx)
	if err != nil || !ok || failed != "" {
		t.Fatalf("준비: ok=%v failed=%q err=%v", ok, failed, err)
	}
	if got := readFile(t, filepath.Join(w.Tree, "deps", "lib.txt")); got != "v1\n" {
		t.Errorf("준비 명령이 만든 것이 사본에 오지 않음: %q", got)
	}

	if ok, _, err := w.RunCheck(ctx, w.Checks[0]); err != nil || !ok {
		t.Errorf("점검 통과여야 함: ok=%v err=%v", ok, err)
	}
	if ok, out, err := w.RunCheck(ctx, Check{Name: "x", Run: "echo bad; exit 4", Network: true}); err != nil || ok || out != "bad\n" {
		t.Errorf("실패한 점검: ok=%v out=%q err=%v", ok, out, err)
	}

	// 에이전트의 변경: 고치기, 더하기, 지우기, 링크, 하위 저장소, 올리지 않을 파일
	writeFile(t, filepath.Join(w.Tree, "app.txt"), "changed\n")
	writeFile(t, filepath.Join(w.Tree, "new.txt"), "new file\n")
	writeFile(t, filepath.Join(w.Tree, "sub", "x.txt"), "x\n")
	writeFile(t, filepath.Join(w.Tree, "sub", ".git", "config"), "[core]\n")
	writeFile(t, filepath.Join(w.Tree, "ignored.log"), "log\n")
	if err := os.Remove(filepath.Join(w.Tree, "old.txt")); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("app.txt", filepath.Join(w.Tree, "link")); err != nil {
		t.Fatal(err)
	}

	diff, files, changed, err := w.Collect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if want := []string{"app.txt", "link", "new.txt", "old.txt", "sub/x.txt"}; !slices.Equal(files, want) || !changed {
		t.Errorf("바뀐 파일 = %v changed=%v, 기대 %v", files, changed, want)
	}
	if !strings.Contains(diff, "+changed") || !strings.Contains(diff, "-old") {
		t.Errorf("diff에 변경이 없음:\n%s", diff)
	}
	if _, err := os.Stat(filepath.Join(w.Clean, "sub", ".git")); !errors.Is(err, fs.ErrNotExist) {
		t.Errorf("하위 .git이 Clean으로 복사됨: %v", err)
	}
	if info, err := os.Lstat(filepath.Join(w.Clean, "link")); err != nil || info.Mode()&fs.ModeSymlink == 0 {
		t.Errorf("링크가 링크로 옮겨지지 않음: %v %v", info, err)
	}

	if kept, err := w.Kept(ctx); err != nil || !slices.Equal(kept, []string{"app.txt", "link", "new.txt", "sub/x.txt"}) {
		t.Errorf("Kept = %v, %v", kept, err)
	}
	if counted, err := w.Counted(ctx); err != nil || !slices.Equal(counted, files) {
		t.Errorf("Counted = %v, %v", counted, err)
	}

	ok, failed, out, err := w.RunVerify(ctx)
	if err != nil || !ok || failed != "" || !strings.Contains(out, "$ grep -qx changed app.txt\n") {
		t.Errorf("검증: ok=%v failed=%q out=%q err=%v", ok, failed, out, err)
	}
	// base 코드에 새 파일만 얹으면 app.txt가 base 그대로라 마지막 검증에서 실패한다
	ok, failed, _, err = w.RunVerifyOnBase(ctx, []string{"new.txt"})
	if err != nil || ok || failed != "grep -qx changed app.txt" {
		t.Errorf("base 검증: ok=%v failed=%q err=%v", ok, failed, err)
	}

	writeFile(t, filepath.Join(w.Scratch, "left.txt"), "x")
	scratch, err := w.EmptyScratch()
	if err != nil || scratch != w.Scratch {
		t.Fatalf("EmptyScratch = %q, %v", scratch, err)
	}
	if entries, err := os.ReadDir(scratch); err != nil || len(entries) != 0 {
		t.Errorf("리뷰 폴더가 비지 않음: %v %v", entries, err)
	}

	sha, err := w.CommitAndPush(ctx, "작업")
	if err != nil {
		t.Fatal(err)
	}
	if got, err := gitx.Run(ctx, remote, "rev-parse", w.Branch); err != nil || got != sha {
		t.Errorf("원격 %s = %q, 올린 커밋 %q (%v)", w.Branch, got, sha, err)
	}
	if _, _, changed, err := w.Collect(ctx); err != nil || changed {
		t.Errorf("올린 뒤 다시 모으면 바뀐 것이 없어야 함: changed=%v err=%v", changed, err)
	}

	again, err := Prepare(ctx, runner.Host{}, remote, "main", root, "task/1 x", true)
	if err != nil {
		t.Fatal(err)
	}
	if got := readFile(t, filepath.Join(again.Tree, "app.txt")); got != "changed\n" || again.BaseSHA != w.BaseSHA {
		t.Errorf("이어 가는 사본 app.txt=%q base=%s (처음 %s)", got, again.BaseSHA, w.BaseSHA)
	}
}

func TestPrepare_Refuses(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote, root := flowRemote(t), t.TempDir()
	if _, err := Prepare(ctx, runner.Host{}, remote, "main", root, "///", false); err == nil || !strings.Contains(err.Error(), "작업 폴더 이름") {
		t.Errorf("이름을 만들 수 없는 ID: %v", err)
	}
	if _, err := Prepare(ctx, runner.Host{}, remote, "main", root, "nobranch", true); err == nil || !strings.Contains(err.Error(), "factory/nobranch") {
		t.Errorf("재작업인데 작업 브랜치가 없음: %v", err)
	}
	if _, err := Prepare(ctx, runner.Host{}, filepath.Join(root, "없는-원격.git"), "main", root, "t", false); err == nil {
		t.Error("없는 원격인데 오류가 없음")
	}
	noConfig := remoteRepo(t, map[string]string{"a.txt": "a\n"})
	if _, err := Prepare(ctx, runner.Host{}, noConfig, "main", root, "t", false); !errors.Is(err, ErrConfig) {
		t.Errorf("설정 없는 레포: %v", err)
	}
}

// 의존성 선언을 바꾸면 준비 명령을 다시 돌리고, 준비 명령이 다시 쓴 선언 파일(잠금 파일)을 올릴 내용에 넣는다.
func TestRefreshSetup(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote := remoteRepo(t, map[string]string{
		ConfigPath: `setup:
  - mkdir -p deps && cp deps.txt deps/lib.txt && cp deps.txt deps.lock
verify:
  - cmp deps.txt deps/lib.txt
refresh_setup_on: [deps.txt, "*.lock"]
`,
		".gitignore": "deps/\n",
		"app.txt":    "a\n",
		"deps.txt":   "v1\n",
		"deps.lock":  "v1\n",
	})
	w, err := Prepare(ctx, runner.Host{}, remote, "main", t.TempDir(), "r", false)
	if err != nil {
		t.Fatal(err)
	}
	if ok, _, _, err := w.RunSetup(ctx); err != nil || !ok {
		t.Fatalf("준비: ok=%v err=%v", ok, err)
	}
	if r, err := w.RefreshSetup(ctx, []string{"app.txt"}); err != nil || r.Ran {
		t.Errorf("선언 파일을 바꾸지 않았는데 다시 돌림: %+v %v", r, err)
	}

	writeFile(t, filepath.Join(w.Tree, "deps.txt"), "v2\n")
	_, files, _, err := w.Collect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	r, err := w.RefreshSetup(ctx, files)
	if err != nil || !r.Ran || !r.OK {
		t.Fatalf("다시 준비: %+v %v", r, err)
	}
	if !slices.Equal(r.Files, []string{"deps.lock", "deps.txt"}) || !strings.Contains(r.Diff, "+v2") {
		t.Errorf("다시 쓴 잠금 파일이 올릴 내용에 없음: files=%v\n%s", r.Files, r.Diff)
	}
	if got := readFile(t, filepath.Join(w.Tree, "deps.lock")); got != "v2\n" {
		t.Errorf("사본의 잠금 파일 = %q", got)
	}
	// 검증 폴더의 의존성은 새 선언으로 받은 것이다
	if ok, failed, out, err := w.RunVerify(ctx); err != nil || !ok {
		t.Errorf("검증: ok=%v failed=%q out=%q err=%v", ok, failed, out, err)
	}
	if again, err := w.RefreshSetup(ctx, r.Files); err != nil || again.Ran {
		t.Errorf("선언이 지난번과 같은데 다시 돌림: %+v %v", again, err)
	}

	link := filepath.Join(w.Tree, "deps.txt")
	if err := os.Remove(link); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("app.txt", link); err != nil {
		t.Fatal(err)
	}
	if _, files, _, err = w.Collect(ctx); err != nil {
		t.Fatal(err)
	}
	if _, err := w.RefreshSetup(ctx, files); err == nil || !strings.Contains(err.Error(), "심볼릭 링크") {
		t.Errorf("링크인 선언 파일: %v", err)
	}
}

// 다시 돌린 준비 명령이 실패하면 그 명령과 출력을 알리고, 다음에는 준비 폴더를 다시 만든다.
func TestRefreshSetup_Failure(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote := remoteRepo(t, map[string]string{
		ConfigPath: "setup:\n  - grep -qx v1 deps.txt || { echo 깨짐; exit 1; }\nverify:\n  - \"true\"\nrefresh_setup_on: [deps.txt]\n",
		"deps.txt": "v1\n",
	})
	w, err := Prepare(ctx, runner.Host{}, remote, "main", t.TempDir(), "f", false)
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(w.Tree, "deps.txt"), "v2\n")
	_, files, _, err := w.Collect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	for i := 0; i < 2; i++ {
		r, err := w.RefreshSetup(ctx, files)
		if err != nil || !r.Ran || r.OK || !strings.HasPrefix(r.Failed, "grep") || r.Output != "깨짐\n" {
			t.Errorf("%d번째: %+v %v", i+1, r, err)
		}
	}
}

func TestLookAndRequiredSections(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote := remoteRepo(t, map[string]string{
		ConfigPath: "setup: [s]\nverify: [v]\nchecks:\n  - name: c\n    run: r\nrequired_sections: [범위]\n",
		"a.txt":    "내용\n",
	})

	root := filepath.Join(t.TempDir(), "peek")
	sections, err := RequiredSections(ctx, remote, "main", root)
	if err != nil || !slices.Equal(sections, []string{"범위"}) {
		t.Errorf("RequiredSections = %v, %v", sections, err)
	}
	if entries, err := os.ReadDir(root); err != nil || len(entries) != 0 {
		t.Errorf("받아 온 레포가 남음: %v %v", entries, err)
	}

	p, err := Look(ctx, remote, "", filepath.Join(t.TempDir(), "repo"))
	if err != nil {
		t.Fatal(err)
	}
	if p.Branch != "main" {
		t.Errorf("기본 브랜치 = %q", p.Branch)
	}
	if err := p.CheckConfig(ctx); err != nil {
		t.Errorf("CheckConfig: %v", err)
	}
	if cmds, err := p.Commands(ctx); err != nil || !slices.Equal(cmds, []string{"s", "v", "r"}) {
		t.Errorf("Commands = %v, %v", cmds, err)
	}
	if names, err := p.RootFiles(ctx); err != nil || !slices.Equal(names, []string{ConfigPath, "a.txt"}) {
		t.Errorf("RootFiles = %v, %v", names, err)
	}
	if body, err := p.File(ctx, "a.txt"); err != nil || body != "내용" {
		t.Errorf("File = %q, %v", body, err)
	}
	if _, err := p.File(ctx, "없음.txt"); err == nil {
		t.Error("없는 파일인데 오류가 없음")
	}

	if _, err := Look(ctx, remote, "없는-브랜치", filepath.Join(t.TempDir(), "repo")); err == nil {
		t.Error("없는 브랜치인데 오류가 없음")
	}
	if _, err := RequiredSections(ctx, remote, "없는-브랜치", t.TempDir()); err == nil {
		t.Error("없는 브랜치인데 RequiredSections 오류가 없음")
	}

	bare, err := Look(ctx, remoteRepo(t, map[string]string{"a.txt": "a\n"}), "main", filepath.Join(t.TempDir(), "repo"))
	if err != nil {
		t.Fatal(err)
	}
	if err := bare.CheckConfig(ctx); !errors.Is(err, ErrConfig) {
		t.Errorf("설정 없는 레포 CheckConfig = %v", err)
	}
	if _, err := bare.Commands(ctx); !errors.Is(err, ErrConfig) {
		t.Errorf("설정 없는 레포 Commands = %v", err)
	}
}

// 대상 레포 설정의 잘못된 값은 모두 설정 오류다.
func TestReadConfig_Invalid(t *testing.T) {
	for _, c := range []struct{ name, body string }{
		{"verify 없음", "setup: [x]\n"},
		{"모르는 키", "verify: [x]\nunknown: 1\n"},
		{"음수 상한", "verify: [x]\nmax_changed_files: -1\n"},
		{"점검 run 없음", "verify: [x]\nchecks:\n  - name: c\n"},
		{"잘못된 보호 경로", "verify: [x]\nprotected_paths: [\"/abs\"]\n"},
		{"잘못된 테스트 규칙", "verify: [x]\nrequire_tests_for: [\"a/**b\"]\n"},
		{"잘못된 다시 준비 규칙", "verify: [x]\nrefresh_setup_on: [\"../x\"]\n"},
	} {
		_, err := readConfig(context.Background(), configRepo(t, map[string]string{ConfigPath: c.body}), "HEAD")
		if !errors.Is(err, ErrConfig) {
			t.Errorf("%s: 오류 = %v", c.name, err)
		}
	}
}

// 준비 폴더에서 옮길 때는 base의 파일과 받는 쪽에 이미 있는 것을 건드리지 않는다.
func TestCopyTree_KeepExistingAndSkip(t *testing.T) {
	src, dst := t.TempDir(), t.TempDir()
	writeFile(t, filepath.Join(src, "tracked.txt"), "setup\n")
	writeFile(t, filepath.Join(src, "made", "new.txt"), "new\n")
	writeFile(t, filepath.Join(src, "made", "mine.txt"), "setup\n")
	writeFile(t, filepath.Join(src, ".GIT", "config"), "x\n")
	writeFile(t, filepath.Join(dst, "made", "mine.txt"), "agent\n")

	err := copyTree(src, dst, copyOptions{skipGit: true, keepExisting: true, skip: func(rel string) bool { return rel == "tracked.txt" }})
	if err != nil {
		t.Fatal(err)
	}
	if got := readFile(t, filepath.Join(dst, "made", "new.txt")); got != "new\n" {
		t.Errorf("새 파일 = %q", got)
	}
	if got := readFile(t, filepath.Join(dst, "made", "mine.txt")); got != "agent\n" {
		t.Errorf("이미 있는 파일을 덮어씀: %q", got)
	}
	for _, name := range []string{"tracked.txt", ".GIT"} {
		if _, err := os.Lstat(filepath.Join(dst, name)); !errors.Is(err, fs.ErrNotExist) {
			t.Errorf("%s를 옮김: %v", name, err)
		}
	}
	if err := copyTree(filepath.Join(src, "없음"), dst, copyOptions{}); err == nil {
		t.Error("없는 원본인데 오류가 없음")
	}
	if err := copyIfExists(filepath.Join(src, "없음"), dst); err != nil {
		t.Errorf("없는 원본은 건너뛰어야 함: %v", err)
	}
}

func TestChangedSince(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote := remoteRepo(t, map[string]string{ConfigPath: "verify:\n  - \"true\"\n", "a.txt": "a\n"})
	w, err := Prepare(ctx, runner.Host{}, remote, "main", t.TempDir(), "scout", false)
	if err != nil {
		t.Fatal(err)
	}
	if w.FullEvery != defaultFullEvery {
		t.Errorf("FullEvery = %d", w.FullEvery)
	}
	old := w.BaseSHA
	push := t.TempDir()
	gitIn(t, push, "clone", "--quiet", remote, "repo")
	push = filepath.Join(push, "repo")
	gitIn(t, push, "mv", "a.txt", "b.txt")
	gitIn(t, push, "commit", "--quiet", "-m", "rename")
	gitIn(t, push, "push", "--quiet")
	w, err = Prepare(ctx, runner.Host{}, remote, "main", t.TempDir(), "scout", false)
	if err != nil {
		t.Fatal(err)
	}
	files, known, err := w.ChangedSince(ctx, old)
	if err != nil || !known || !slices.Equal(files, []string{"a.txt", "b.txt"}) {
		t.Errorf("바뀐 파일 = %v, known = %v, 오류 = %v", files, known, err)
	}
	if files, known, err := w.ChangedSince(ctx, w.BaseSHA); err != nil || !known || len(files) != 0 {
		t.Errorf("지금 sha = %v, %v, %v", files, known, err)
	}
	for _, sha := range []string{strings.Repeat("0", 40), "", "--output=x", "main"} {
		if _, known, err := w.ChangedSince(ctx, sha); err != nil || known {
			t.Errorf("%q: known = %v, 오류 = %v", sha, known, err)
		}
	}
}

// 원격에 이름이 origin/main인 태그가 있어도 base는 main 브랜치다. 작업 브랜치를 이어 가는 실행도 같다.
func TestPrepare_IgnoresTagNamedLikeBase(t *testing.T) {
	isolateGit(t)
	src := configRepo(t, map[string]string{ConfigPath: "verify:\n  - base의 명령\n"})
	want, err := gitx.Run(t.Context(), src, "rev-parse", "main")
	if err != nil {
		t.Fatal(err)
	}
	gitIn(t, src, "checkout", "--quiet", "-b", BranchFor("t"))
	writeFile(t, filepath.Join(src, ConfigPath), "verify:\n  - 태그의 명령\n")
	gitIn(t, src, "commit", "--quiet", "-a", "-m", "head")
	gitIn(t, src, "tag", "origin/main")
	gitIn(t, src, "checkout", "--quiet", "main")
	for _, continued := range []bool{true, false} {
		w, err := Prepare(context.Background(), runner.Host{}, src, "main", t.TempDir(), "t", continued)
		if err != nil {
			t.Fatal(err)
		}
		if w.BaseSHA != want || !slices.Equal(w.Verify, []string{"base의 명령"}) {
			t.Errorf("BaseSHA = %s, Verify = %q", w.BaseSHA, w.Verify)
		}
	}
}
