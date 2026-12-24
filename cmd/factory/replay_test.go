package main

import (
	"bytes"
	"context"
	"errors"
	"math"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"software-factory/internal/runner"
)

func TestFisherTwoSided(t *testing.T) {
	cases := []struct {
		a, b, c, d int
		want       float64
	}{
		{9, 0, 4, 5, 0.0294}, // b-studio E2: 계약 먼저 9/9 대 격리 병렬 4/9 (README의 p = 0.029)
		{3, 0, 3, 0, 1},
		{1, 9, 11, 3, 0.0028}, // 교과서 예
		{0, 0, 0, 0, 1},
	}
	for _, c := range cases {
		if got := fisherTwoSided(c.a, c.b, c.c, c.d); math.Abs(got-c.want) > 0.0005 {
			t.Errorf("fisher(%d,%d,%d,%d) = %.4f, want %.4f", c.a, c.b, c.c, c.d, got, c.want)
		}
	}
}

func TestReplayCompare(t *testing.T) {
	rows := strings.Join(replayHeader, ",") + "\n"
	for i := 0; i < 9; i++ {
		rows += "base,x," + string(rune('1'+i)) + ",1,published,,pass,1,100000,5\n"
	}
	for i := 0; i < 9; i++ {
		row := "cand,x," + string(rune('1'+i)) + ",1,published,,pass,2,200000,5\n"
		if i >= 4 {
			row = "cand,x," + string(rune('1'+i)) + ",0,published,,fail,2,200000,5\n"
		}
		rows += row
	}
	path := filepath.Join(t.TempDir(), "r.csv")
	if err := os.WriteFile(path, []byte(rows), 0o644); err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	err := replayCmd(context.Background(), "", []string{"compare", "-a", "base", "-b", "cand", path}, &out)
	var oe *outcomeExit
	if !errors.As(err, &oe) || oe.code != replayExitWorse {
		t.Errorf("오류 %v, 기대: 종료 코드 %d\n%s", err, replayExitWorse, out.String())
	}
	if code := exitFor(err, &bytes.Buffer{}); code != replayExitWorse {
		t.Errorf("exitFor = %d, 기대 %d", code, replayExitWorse)
	}
	for _, want := range []string{"합계\t9/9\t4/9", "거짓 성공(올라갔지만 holdout 실패)\t0\t5", "p = 0.029", "시도 수 중앙값\t1\t2"} {
		if !strings.Contains(out.String(), want) {
			t.Errorf("출력에 %q가 없습니다\n%s", want, out.String())
		}
	}
	// 방향을 뒤집으면 후보가 나은 것이라 0으로 끝난다.
	out.Reset()
	if err := replayCmd(context.Background(), "", []string{"compare", "-a", "cand", "-b", "base", path}, &out); err != nil {
		t.Errorf("뒤집은 비교: %v\n%s", err, out.String())
	}
	// 결과 파일이 아닌 것은 오류다.
	bad := filepath.Join(t.TempDir(), "bad.csv")
	if err := os.WriteFile(bad, []byte("a,b\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := replayCmd(context.Background(), "", []string{"compare", "-a", "base", "-b", "cand", bad}, &out); err == nil || errors.As(err, &oe) {
		t.Errorf("머리 줄이 다른 파일: %v", err)
	}
}

// 가짜 에이전트 둘로 한 바퀴를 돈다. 검증은 둘 다 통과하고 holdout은 하나만 통과한다.
// 견줄 설정의 heartbeat와 하루 한도는 재생에 걸리지 않고, base_sha 뒤의 커밋은 보이지 않는다.
func TestReplayRun_HoldoutSplitsFalseSuccess(t *testing.T) {
	gitIdentity(t)
	dir, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	write := func(rel, body string, mode os.FileMode) {
		t.Helper()
		p := filepath.Join(dir, rel)
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(body), mode); err != nil {
			t.Fatal(err)
		}
	}
	sh := func(wd string, args ...string) string {
		t.Helper()
		cmd := exec.Command(args[0], args[1:]...)
		cmd.Dir = wd
		out, err := cmd.CombinedOutput()
		if err != nil {
			t.Fatalf("%v: %v\n%s", args, err, out)
		}
		return strings.TrimSpace(string(out))
	}

	// 대상 레포: 검증은 done.txt가 있는지만 본다. base_sha 뒤에 커밋이 하나 더 있다.
	target := filepath.Join(dir, "target")
	write("target/.factory.yaml", "verify:\n  - test -f done.txt\n", 0o644)
	sh(target, "git", "init", "-q", "-b", "main")
	sh(target, "git", "add", ".")
	sh(target, "git", "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "init")
	sha := sh(target, "git", "rev-parse", "HEAD")
	write("target/later.txt", "base_sha 뒤에 생긴 파일\n", 0o644)
	sh(target, "git", "add", ".")
	sh(target, "git", "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "later")

	// 사례: holdout은 done.txt의 내용까지 본다. 검증은 통과하고 holdout은 실패하는 에이전트를 가른다.
	write("cases/done/case.yaml", "repo: "+target+"\nbase_sha: "+sha+"\nholdout:\n  - grep -q good done.txt\n  - test ! -f later.txt\n", 0o644)
	write("cases/done/task.md", "---\ntitle: done 파일 만들기\nstatus: done\n---\n## 완료 조건\n\n- done.txt가 있다\n", 0o644)
	for name, content := range map[string]string{"good": "good", "bad": "bad"} {
		write(name+"/agent.sh", "#!/bin/sh\ncat >/dev/null\necho "+content+" > done.txt\n", 0o755)
		write(name+"/factory.yaml", "sandbox: {kind: host}\nagent:\n  command: [\""+filepath.Join(dir, name, "agent.sh")+"\"]\n"+
			"heartbeat: {url_env: NOPE}\nlimits: {max_attempts: 2, max_minutes: 5, max_runs_per_day: 1}\n"+
			"work_dir: "+filepath.Join(dir, "prod-state")+"\n", 0o644)
	}

	results := filepath.Join(dir, "results.csv")
	for _, label := range []string{"good", "bad"} {
		var out bytes.Buffer
		err := replayCmd(context.Background(), filepath.Join(dir, label, "factory.yaml"), []string{"run", "-cases", filepath.Join(dir, "cases"),
			"-label", label, "-n", "2", "-out", results, "-work", filepath.Join(dir, "work")}, &out)
		if err != nil {
			t.Fatalf("%s: %v\n%s", label, err, out.String())
		}
	}
	raw, err := os.ReadFile(results)
	if err != nil {
		t.Fatal(err)
	}
	got := string(raw)
	for _, want := range []string{"good,done,1,1,published,,pass,1,", "good,done,2,1,published,,pass,1,", "bad,done,1,0,published,,fail,1,", "bad,done,2,0,published,,fail,1,"} {
		if !strings.Contains(got, want) {
			t.Errorf("결과에 %q가 없습니다\n%s", want, got)
		}
	}
	if _, err := os.Stat(filepath.Join(dir, "prod-state")); err == nil {
		t.Error("견줄 설정의 work_dir(운영 상태 폴더)에 재생이 썼습니다")
	}
	if _, err := os.Stat(filepath.Join(dir, "work", "good", "done", "1", ".factory", "journal.db")); err != nil {
		t.Errorf("재생 프로젝트 폴더에 저널이 없습니다: %v", err)
	}
	if strings.Count(got, strings.Join(replayHeader, ",")) != 1 {
		t.Errorf("머리 줄이 한 번이 아닙니다\n%s", got)
	}
}

// 에이전트가 올린 커밋에 폴더 밖을 가리키는 링크가 있어도 holdout 파일은 그 폴더 밖에 쓰이지 않는다.
func TestReplayOverlay_StaysInsideTree(t *testing.T) {
	dir := t.TempDir()
	tree, outside, src := filepath.Join(dir, "tree"), filepath.Join(dir, "outside"), filepath.Join(dir, "src")
	for _, d := range []string{tree, outside, filepath.Join(src, "sub"), filepath.Join(src, "link")} {
		if err := os.MkdirAll(d, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	put := func(path, body string) {
		t.Helper()
		if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	put(filepath.Join(outside, "victim.txt"), "원래 글")
	put(filepath.Join(src, "sub", "a_test.go"), "숨긴 테스트")
	put(filepath.Join(src, "file.txt"), "새 글")

	// 파일 자리에 밖을 가리키는 링크: 링크를 지우고 새 파일을 만든다. 밖의 파일은 그대로다.
	if err := os.Symlink(filepath.Join(outside, "victim.txt"), filepath.Join(tree, "file.txt")); err != nil {
		t.Fatal(err)
	}
	only := filepath.Join(dir, "only")
	if err := os.MkdirAll(filepath.Join(only, "sub"), 0o755); err != nil {
		t.Fatal(err)
	}
	put(filepath.Join(only, "file.txt"), "새 글")
	put(filepath.Join(only, "sub", "a_test.go"), "숨긴 테스트")
	if err := replayOverlay(tree, only); err != nil {
		t.Fatal(err)
	}
	if got, _ := os.ReadFile(filepath.Join(outside, "victim.txt")); string(got) != "원래 글" {
		t.Errorf("폴더 밖의 파일이 바뀌었습니다: %q", got)
	}
	if got, _ := os.ReadFile(filepath.Join(tree, "sub", "a_test.go")); string(got) != "숨긴 테스트" {
		t.Errorf("얹은 파일: %q", got)
	}
	if info, err := os.Lstat(filepath.Join(tree, "file.txt")); err != nil || !info.Mode().IsRegular() {
		t.Errorf("file.txt가 보통 파일이 아닙니다: %v %v", info, err)
	}

	// 폴더 자리에 밖을 가리키는 링크: 그 아래에 쓰지 않고 오류로 끝난다.
	if err := os.Symlink(outside, filepath.Join(tree, "link")); err != nil {
		t.Fatal(err)
	}
	put(filepath.Join(src, "link", "planted.txt"), "심은 글")
	if err := replayOverlay(tree, src); err == nil {
		t.Error("밖을 가리키는 폴더 링크 아래에 쓰는 것을 받아들였습니다")
	}
	if _, err := os.Stat(filepath.Join(outside, "planted.txt")); err == nil {
		t.Error("폴더 밖에 파일이 생겼습니다")
	}
}

// holdout 명령은 검증 단계로 실행기에 넘어간다. 실패는 fail, 실행하지 못한 것은 오류다.
func TestReplayHoldout_RunsAsVerifyPhase(t *testing.T) {
	dir := t.TempDir()
	origin := filepath.Join(dir, "origin")
	git := func(args ...string) string {
		t.Helper()
		out, err := exec.Command("git", append([]string{"-C", origin, "-c", "user.name=t", "-c", "user.email=t@example.com"}, args...)...).CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
		return strings.TrimSpace(string(out))
	}
	if err := os.MkdirAll(origin, 0o755); err != nil {
		t.Fatal(err)
	}
	git("init", "-q", "-b", "main")
	git("commit", "-q", "--allow-empty", "-m", "init")
	sha := git("rev-parse", "HEAD")

	for i, c := range []struct {
		exit    int
		err     error
		want    string
		wantErr bool
	}{{0, nil, "pass", false}, {1, nil, "fail", false}, {-1, errors.New("이미지가 없습니다"), "", true}} {
		proj := filepath.Join(dir, "proj", string(rune('a'+i)))
		if err := os.MkdirAll(proj, 0o755); err != nil {
			t.Fatal(err)
		}
		rec := &phaseRecorder{exit: c.exit, err: c.err}
		got, err := replayHoldout(context.Background(), rec, origin, sha, filepath.Join(dir, "case"), proj, []string{"make check"})
		if got != c.want || (err != nil) != c.wantErr {
			t.Errorf("exit %d, err %v: %q, %v", c.exit, c.err, got, err)
		}
		if len(rec.phases) != 1 || rec.phases[0] != runner.PhaseVerify || rec.dirs[0] != filepath.Join(proj, "holdout") {
			t.Errorf("단계 %v, 폴더 %v", rec.phases, rec.dirs)
		}
	}
}

type phaseRecorder struct {
	exit   int
	err    error
	phases []runner.Phase
	dirs   []string
}

func (r *phaseRecorder) Run(_ context.Context, dir string, phase runner.Phase, _ []string, _ string) (string, int, error) {
	r.phases, r.dirs = append(r.phases, phase), append(r.dirs, dir)
	return "", r.exit, r.err
}

// replayFixture는 대상 레포 하나, 사례 폴더, 가짜 에이전트를 둔 재생 환경이다.
// 에이전트는 부를 때마다 calls에 한 줄을 적고 지시를 prompt에 남긴 뒤 script를 돈다.
type replayFixture struct {
	t                                   *testing.T
	dir, target, sha, cases, cfg, calls string
}

func newReplayFixture(t *testing.T, script, extra string) *replayFixture {
	t.Helper()
	gitIdentity(t)
	dir, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	f := &replayFixture{t: t, dir: dir, target: filepath.Join(dir, "target"), cases: filepath.Join(dir, "cases"), calls: filepath.Join(dir, "calls")}
	writeFile(t, filepath.Join(f.target, ".factory.yaml"), "verify:\n  - test -f done.txt\n")
	for _, args := range [][]string{{"init", "-q", "-b", "main"}, {"add", "."}, {"commit", "-qm", "init"}, {"rev-parse", "HEAD"}} {
		cmd := exec.Command("git", args...)
		cmd.Dir = f.target
		out, err := cmd.CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
		f.sha = strings.TrimSpace(string(out))
	}
	agentPath := filepath.Join(dir, "agent.sh")
	writeFile(t, agentPath, "#!/bin/sh\n[ \"$1\" = --version ] && { echo fake; exit 0; }\ncat > "+filepath.Join(dir, "prompt")+"\necho x >> "+f.calls+"\n"+script+"\n")
	if err := os.Chmod(agentPath, 0o755); err != nil {
		t.Fatal(err)
	}
	f.cfg = writeFile(t, filepath.Join(dir, "factory.yaml"), "sandbox: {kind: host}\nagent:\n  command: [\""+agentPath+"\"]\n"+extra)
	return f
}

func (f *replayFixture) addCase(name, extra, body string) {
	f.t.Helper()
	writeFile(f.t, filepath.Join(f.cases, name, "case.yaml"), "repo: "+f.target+"\nbase_sha: "+f.sha+"\n"+extra)
	if body != "" {
		writeFile(f.t, filepath.Join(f.cases, name, "task.md"), "---\ntitle: 일감\nstatus: done\n---\n"+body)
	}
}

const replayBody = "## 완료 조건\n\n- done.txt가 있다\n"

func (f *replayFixture) run(args ...string) (string, error) {
	f.t.Helper()
	var out bytes.Buffer
	err := replayCmd(context.Background(), f.cfg, append([]string{"run", "-cases", f.cases, "-label", "base",
		"-out", filepath.Join(f.dir, "results.csv"), "-work", filepath.Join(f.dir, "work")}, args...), &out)
	return out.String(), err
}

func (f *replayFixture) results() string {
	f.t.Helper()
	raw, err := os.ReadFile(filepath.Join(f.dir, "results.csv"))
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		f.t.Fatal(err)
	}
	return string(raw)
}

func (f *replayFixture) agentCalls() int {
	raw, _ := os.ReadFile(f.calls) // 한 번도 부르지 않았으면 파일이 없다
	return strings.Count(string(raw), "\n")
}

const agentDone = "echo ok > done.txt"

func TestReplayRun_SkippedTaskBecomesRow(t *testing.T) {
	f := newReplayFixture(t, agentDone, "")
	f.addCase("vague", "expect: halted\n", "완료 조건이 없는 일감\n")
	if out, err := f.run("-n", "1"); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	if got := f.results(); !strings.Contains(got, "base,vague,1,1,skipped,,none,0,0,") {
		t.Errorf("결과:\n%s", got)
	}
	if f.agentCalls() != 0 {
		t.Error("관문에서 걸러진 일감에 에이전트를 불렀습니다")
	}
}

func TestReplayRun_UsageLimitLeavesCellOpen(t *testing.T) {
	f := newReplayFixture(t, "if [ ! -f \"$(dirname \"$0\")/open\" ]; then echo LIMITHIT; exit 1; fi\n"+agentDone,
		"  limit_patterns: [LIMITHIT]\n")
	f.addCase("a", "", replayBody)
	out, err := f.run("-n", "1")
	if !errors.Is(err, errReplayLimit) {
		t.Fatalf("%v\n%s", err, out)
	}
	if strings.Contains(f.results(), "base,a,") {
		t.Errorf("끝나지 않은 칸을 적었습니다:\n%s", f.results())
	}
	writeFile(t, filepath.Join(f.dir, "open"), "")
	if out, err := f.run("-n", "1"); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	if !strings.Contains(f.results(), "base,a,1,1,published,") {
		t.Errorf("이어 간 결과:\n%s", f.results())
	}
}

func TestReplayRun_FinishedCellIsNotRunAgain(t *testing.T) {
	f := newReplayFixture(t, agentDone, "")
	f.addCase("a", "", replayBody)
	f.addCase("b", "", replayBody+"- 둘째\n")
	if out, err := f.run("-n", "1"); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	out, err := f.run("-n", "2")
	if err != nil || f.agentCalls() != 4 || !strings.Contains(out, "base a 1/2: 건너뜀") {
		t.Fatalf("에이전트 %d번, %v\n%s", f.agentCalls(), err, out)
	}
	// -only는 고른 사례만 채운다.
	if out, err := f.run("-n", "3", "-only", "b"); err != nil || f.agentCalls() != 5 || strings.Contains(out, "base a") {
		t.Errorf("-only: 에이전트 %d번, %v\n%s", f.agentCalls(), err, out)
	}
	if _, err := f.run("-only", "c"); err == nil {
		t.Error("없는 사례 이름을 받았습니다")
	}
	rows := strings.Count(f.results(), "\n")
	// 같은 설정을 다른 이름표로 부르면 모든 칸이 건너뛰어지므로 오류다.
	var buf bytes.Buffer
	err = replayCmd(context.Background(), f.cfg, []string{"run", "-cases", f.cases, "-label", "other",
		"-out", filepath.Join(f.dir, "results.csv"), "-work", filepath.Join(f.dir, "work")}, &buf)
	if err == nil || !strings.Contains(err.Error(), `"base"`) {
		t.Errorf("이름표 충돌: %v", err)
	}
	if f.agentCalls() != 5 || strings.Count(f.results(), "\n") != rows {
		t.Error("이름표 충돌인데 돌렸습니다")
	}
	// 설정이 바뀌면 같은 이름표로 새 칸을 잰다.
	raw, err := os.ReadFile(f.cfg)
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, f.cfg, string(raw)+"limits: {max_attempts: 2}\n")
	if out, err := f.run("-n", "1", "-only", "a"); err != nil || f.agentCalls() != 6 {
		t.Errorf("새 정체: 에이전트 %d번, %v\n%s", f.agentCalls(), err, out)
	}
	if !strings.Contains(f.results(), ",published,dev,2,") {
		t.Errorf("max_attempts 열:\n%s", f.results())
	}
}

func TestReplayRun_OldHeaderFileIsNotAppended(t *testing.T) {
	f := newReplayFixture(t, agentDone, "")
	f.addCase("a", "", replayBody)
	old := strings.Join(replayHeader, ",") + "\n"
	writeFile(t, filepath.Join(f.dir, "results.csv"), old)
	if _, err := f.run(); err == nil || !strings.Contains(err.Error(), "새 파일") {
		t.Errorf("10열 파일: %v", err)
	}
	if f.results() != old || f.agentCalls() != 0 {
		t.Error("10열 파일에 덧붙이거나 에이전트를 불렀습니다")
	}
}

func TestReplayRun_ControlUsesShortPrompt(t *testing.T) {
	memory := t.TempDir()
	writeFile(t, filepath.Join(memory, "일감.md"), "기억한 규범")
	f := newReplayFixture(t, agentDone, "memory: {dir: "+memory+"}\n")
	f.addCase("a", "", replayBody)
	prompt := func() string {
		raw, err := os.ReadFile(filepath.Join(f.dir, "prompt"))
		if err != nil {
			t.Fatal(err)
		}
		return string(raw)
	}
	if out, err := f.run("-n", "1"); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	if !strings.Contains(prompt(), "# 규칙") || !strings.Contains(prompt(), "기억한 규범") {
		t.Fatalf("지금 지시:\n%s", prompt())
	}
	var out bytes.Buffer
	err := replayCmd(context.Background(), f.cfg, []string{"run", "-cases", f.cases, "-label", "ctl", "-control", "-n", "1",
		"-out", filepath.Join(f.dir, "results.csv"), "-work", filepath.Join(f.dir, "work")}, &out)
	if err != nil {
		t.Fatalf("%v\n%s", err, out.String())
	}
	if f.agentCalls() != 2 || strings.Contains(prompt(), "# 규칙") || strings.Contains(prompt(), "기억한 규범") {
		t.Errorf("대조 지시(%d번):\n%s", f.agentCalls(), prompt())
	}
}

func TestReplayRun_DevNeverOpensTestCases(t *testing.T) {
	f := newReplayFixture(t, agentDone, "")
	f.addCase("a", "", replayBody)
	f.addCase("hidden", "split: test\n", "") // task.md가 없다
	if out, err := f.run("-n", "1"); err != nil || strings.Contains(out+f.results(), "hidden") {
		t.Fatalf("%v\n%s", err, out)
	}
}

func TestReplayRun_TestSplitNeedsFinishedDev(t *testing.T) {
	f := newReplayFixture(t, agentDone, "")
	f.addCase("a", "", replayBody)
	f.addCase("b", "split: test\n", replayBody+"- 둘째\n")
	if _, err := f.run("-split", "test", "-n", "2"); err == nil || !strings.Contains(err.Error(), "칸 2개") {
		t.Fatalf("dev 없이: %v", err)
	}
	if out, err := f.run("-n", "1"); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	if _, err := f.run("-split", "test", "-n", "2"); err == nil || !strings.Contains(err.Error(), "칸 1개") {
		t.Fatalf("dev가 모자란데: %v", err)
	}
	if f.agentCalls() != 1 {
		t.Fatalf("에이전트 %d번", f.agentCalls())
	}
	// dev 칸이 다 차고 test 칸이 남은 상태라 -only를 거절하지 않으면 사례가 돈다.
	if _, err := f.run("-split", "test", "-n", "1", "-only", "b"); err == nil || !strings.Contains(err.Error(), "-only는 -split test") || f.agentCalls() != 1 {
		t.Errorf("-only를 -split test와 함께: 에이전트 %d번, %v", f.agentCalls(), err)
	}
	if out, err := f.run("-split", "test", "-n", "1"); err != nil || f.agentCalls() != 2 {
		t.Errorf("dev를 다 잰 뒤: %v\n%s", err, out)
	}
}

// stderrOf는 fn이 도는 동안 표준 오류에 쓴 글을 돌려준다.
func stderrOf(t *testing.T, fn func()) string {
	t.Helper()
	file, err := os.Create(filepath.Join(t.TempDir(), "stderr"))
	if err != nil {
		t.Fatal(err)
	}
	old := os.Stderr
	os.Stderr = file
	defer func() { os.Stderr = old }()
	fn()
	raw, err := os.ReadFile(file.Name())
	if err != nil {
		t.Fatal(err)
	}
	return string(raw)
}

func TestReplayRun_TestSplitHidesCases(t *testing.T) {
	f := newReplayFixture(t, agentDone, "")
	f.addCase("a", "", replayBody)
	f.addCase("secretname", "split: test\nholdout: [\"test -f done.txt\"]\n", replayBody+"- 숨긴 본문\n")
	if out, err := f.run("-n", "1"); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	// 작업 폴더에 test 사례의 것이 남지 않는다.
	noTrace := func() {
		t.Helper()
		entries, err := os.ReadDir(filepath.Join(f.dir, "work", "base"))
		if err != nil || len(entries) != 1 || entries[0].Name() != "a" {
			t.Errorf("작업 폴더: %v, %v", entries, err)
		}
	}
	var out string
	var err error
	logged := stderrOf(t, func() { out, err = f.run("-split", "test", "-n", "1") })
	if err != nil || out != "test 1/1 끝남\n" || logged != "" {
		t.Errorf("%v, 화면 %q, 진행 로그 %q", err, out, logged)
	}
	if got := f.results(); strings.Contains(got, "secretname") || !strings.Contains(got, "base,t-") || !strings.Contains(got, ",published,test,3,") {
		t.Errorf("결과:\n%s", got)
	}
	noTrace()
	if out, err := f.run("-split", "test", "-n", "1"); err != nil || out != "test 1/1 건너뜀\n" {
		t.Errorf("다시: %q, %v", out, err)
	}
	// 실패해도 이름과 원문 오류가 없고 폴더가 남지 않는다.
	writeFile(t, filepath.Join(f.cases, "secretname", "case.yaml"), "repo: "+f.target+"\nbase_sha: 0000000000000000000000000000000000000000\nsplit: test\n")
	logged = stderrOf(t, func() { out, err = f.run("-split", "test", "-n", "1") })
	if !errors.Is(err, errTestCase) || out != "" || logged != "" {
		t.Errorf("실패: %v, %q, %q", err, out, logged)
	}
	noTrace()
	// task.md를 읽지 못한 것도 같다.
	if err := os.Remove(filepath.Join(f.cases, "secretname", "task.md")); err != nil {
		t.Fatal(err)
	}
	if _, err := f.run("-split", "test", "-n", "1"); !errors.Is(err, errTestCase) {
		t.Errorf("task.md 없음: %v", err)
	}
}

func TestReplayRun_TestCasesInsideReadablePathRejected(t *testing.T) {
	for _, where := range []string{"memory", "repo", "file-repo", "link"} {
		t.Run(where, func(t *testing.T) {
			f := newReplayFixture(t, agentDone, "")
			switch where {
			case "memory":
				f.cases = filepath.Join(f.dir, "memory", "cases")
				raw, err := os.ReadFile(f.cfg)
				if err != nil {
					t.Fatal(err)
				}
				writeFile(t, f.cfg, string(raw)+"memory: {dir: memory}\n")
			case "repo":
				f.cases = filepath.Join(f.target, "cases")
			case "file-repo":
				f.cases = filepath.Join(f.target, "cases")
				f.target = "file://" + f.target
			case "link":
				writeFile(t, filepath.Join(f.target, "cases", "keep"), "")
				f.cases = filepath.Join(f.dir, "linked")
				if err := os.Symlink(filepath.Join(f.target, "cases"), f.cases); err != nil {
					t.Fatal(err)
				}
			}
			f.addCase("b", "split: test\n", replayBody)
			if _, err := f.run("-split", "test", "-n", "1"); err == nil || !strings.Contains(err.Error(), "에이전트가 읽는") {
				t.Errorf("%v", err)
			}
			if f.agentCalls() != 0 || f.results() != "" {
				t.Error("거절하기 전에 돌렸습니다")
			}
		})
	}
}

func TestReplayInside_MissingPlaceIgnoresCase(t *testing.T) {
	root := t.TempDir()
	link := filepath.Join(t.TempDir(), "link")
	if err := os.Symlink(root, link); err != nil {
		t.Fatal(err)
	}
	// other만 있고 나머지 경로는 아직 없다.
	if err := os.Mkdir(filepath.Join(root, "other"), 0o755); err != nil {
		t.Fatal(err)
	}
	for _, c := range []struct {
		name, dir, place string
		inside           bool
	}{
		{"같은 글자", "memory/drafts", "memory", true},
		{"대소문자만 다름", "Memory/drafts", "memory", true},
		{"폴더 자신", "MEMORY", "memory", true},
		{"여러 단계", "Wiki/PAGES/drafts", "wiki/pages", true},
		{"길이가 달라지는 대소문자", "STRASSE/drafts", "stra\u00dfe", true},
		{"한글 자모 풀림", "\u1100\u1175\u110b\u1165\u11a8/drafts", "\uae30\uc5b5", true},
		{"앞부분만 같은 이름", "memory2/drafts", "memory", false},
		{"place의 위", "Wiki", "wiki/pages", false},
		{"다른 폴더 아래의 같은 이름", "other/memory", "memory", false},
	} {
		t.Run(c.name, func(t *testing.T) {
			place := filepath.Join(root, c.place)
			want := ""
			if c.inside {
				want = place
			}
			for _, base := range []string{root, link} {
				got, err := replayInside(filepath.Join(base, c.dir), []string{place})
				if err != nil || got != want {
					t.Errorf("replayInside(%s) = %q, %v. 기대 %q", filepath.Join(base, c.dir), got, err, want)
				}
			}
		})
	}
}

// 있는 폴더는 파일 시스템이 답한다. 대소문자를 가리는 곳에서는 다른 폴더라 막지 않는다.
func TestReplayInside_ExistingPlaceAsksFileSystem(t *testing.T) {
	root := t.TempDir()
	place := filepath.Join(root, "memory")
	if err := os.Mkdir(place, 0o755); err != nil {
		t.Fatal(err)
	}
	want := ""
	if _, err := os.Stat(filepath.Join(root, "Memory")); err == nil {
		want = place
	}
	if got, err := replayInside(filepath.Join(root, "Memory", "drafts"), []string{place}); err != nil || got != want {
		t.Errorf("대소문자만 다름 = %q, %v. 기대 %q", got, err, want)
	}
	if got, err := replayInside(filepath.Join(place, "a", "b"), []string{place}); err != nil || got != place {
		t.Errorf("그 안 = %q, %v. 기대 %q", got, err, place)
	}
}

// 대상이 아직 없는 링크는 대상을 따라가 견준다. 대상이 만들어지면 링크와 대상이 같은 폴더가 된다.
func TestReplayInside_DanglingLinkComparesTarget(t *testing.T) {
	for _, c := range []struct {
		name       string
		links      [][2]string // 링크 이름과 적을 대상
		dir, place string
		inside     bool
	}{
		{"절대 경로 대상", [][2]string{{"memory", "ROOT/wiki"}}, "wiki/drafts", "memory", true},
		{"대상 자신", [][2]string{{"memory", "ROOT/wiki"}}, "wiki", "memory", true},
		{"상대 경로 대상", [][2]string{{"a/memory", "../wiki"}}, "wiki/drafts", "a/memory", true},
		{"다른 링크 너머의 상대 경로 대상", [][2]string{{"a/b/memory", "../wiki"}, {"short", "a/b"}}, "a/wiki/drafts", "short/memory", true},
		{"링크를 지나 위로 가는 대상", [][2]string{{"short", "a/b"}, {"memory", "short/../wiki"}}, "a/wiki/drafts", "memory", true},
		{"없는 폴더를 지나 위로 가는 대상", [][2]string{{"memory", "none/../wiki"}}, "wiki/drafts", "memory", true},
		{"링크가 가리키는 링크", [][2]string{{"memory", "next"}, {"next", "a/wiki"}}, "a/wiki/drafts", "memory", true},
		{"링크 아래 폴더", [][2]string{{"link", "wiki"}}, "wiki/pages/drafts", "link/pages", true},
		{"대상과 대소문자만 다름", [][2]string{{"memory", "wiki"}}, "Wiki/drafts", "memory", true},
		{"dir 쪽이 링크", [][2]string{{"out", "memory/drafts"}}, "out", "memory", true},
		{"둘 다 링크", [][2]string{{"out", "wiki/drafts"}, {"memory", "wiki"}}, "out/x", "memory", true},
		{"대상과 앞부분만 같은 이름", [][2]string{{"memory", "wiki"}}, "wiki2/drafts", "memory", false},
		{"링크 아래 폴더의 옆", [][2]string{{"link", "wiki"}}, "wiki/drafts", "link/pages", false},
		{"다른 폴더 아래의 같은 이름", [][2]string{{"memory", "wiki"}}, "a/wiki", "memory", false},
	} {
		t.Run(c.name, func(t *testing.T) {
			root := t.TempDir()
			if err := os.MkdirAll(filepath.Join(root, "a", "b"), 0o755); err != nil {
				t.Fatal(err)
			}
			for _, l := range c.links {
				if err := os.Symlink(strings.Replace(l[1], "ROOT", root, 1), filepath.Join(root, l[0])); err != nil {
					t.Fatal(err)
				}
			}
			place := filepath.Join(root, c.place)
			want := ""
			if c.inside {
				want = place
			}
			if got, err := replayInside(filepath.Join(root, c.dir), []string{place}); err != nil || got != want {
				t.Errorf("replayInside(%s) = %q, %v. 기대 %q", c.dir, got, err, want)
			}
		})
	}
}

// 끝까지 따라갈 수 없는 링크는 어디인지 알 수 없으므로 통과시키지 않는다.
func TestReplayInside_LinkLoopIsError(t *testing.T) {
	root := t.TempDir()
	for _, l := range [][2]string{{"memory", "back"}, {"back", "memory"}} {
		if err := os.Symlink(l[1], filepath.Join(root, l[0])); err != nil {
			t.Fatal(err)
		}
	}
	if got, err := replayInside(filepath.Join(root, "drafts"), []string{filepath.Join(root, "memory")}); err == nil {
		t.Errorf("place가 순환하는 링크인데 통과했습니다: %q", got)
	}
	if got, err := replayInside(filepath.Join(root, "back", "drafts"), []string{filepath.Join(root, "wiki")}); err == nil {
		t.Errorf("dir가 순환하는 링크를 지나는데 통과했습니다: %q", got)
	}
}

// 대상을 따라가다 없는 이름이 아닌 까닭으로 막히면 통과시키지 않는다.
func TestReplayInside_UnreadableLinkTargetIsError(t *testing.T) {
	root := t.TempDir()
	writeFile(t, filepath.Join(root, "file"), "")
	if err := os.Symlink("file/none/../../wiki", filepath.Join(root, "memory")); err != nil {
		t.Fatal(err)
	}
	if got, err := replayInside(filepath.Join(root, "drafts"), []string{filepath.Join(root, "memory")}); err == nil {
		t.Errorf("파일을 폴더처럼 지나는 링크인데 통과했습니다: %q", got)
	}
}
