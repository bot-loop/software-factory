package main

import (
	"bytes"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
)

const (
	repoWithPassword = "http://user:p%40ss-word-1@git.example/team/repo.git"
	repoWithToken    = "http://fake-token-0123@git.example/team/repo.git"
	repoShown        = "http://git.example/team/repo.git"
)

// noRepoSecret은 text에 위 주소의 비밀번호나 토큰이 없는지 본다.
func noRepoSecret(t *testing.T, where, text string) {
	t.Helper()
	for _, secret := range []string{"ss-word-1", "fake-token-0123"} {
		if strings.Contains(text, secret) {
			t.Errorf("%s에 주소의 비밀값 %s이 있습니다:\n%s", where, secret, text)
		}
	}
}

// deafGit은 ls-remote만 되고 clone은 실패하는 git을 PATH 앞에 둔다.
// 실패할 때 git이 묻는 글처럼 토큰이 든 주소를, 그 뒤에 extra를 찍는다.
func deafGit(t *testing.T, extra string) {
	t.Helper()
	dir := t.TempDir()
	script := "#!/bin/sh\n[ \"$1\" = ls-remote ] && exit 0\n" +
		"echo \"fatal: could not read Password for 'http://fake-token-0123@git.example': " + extra + "\"\nexit 128\n"
	if err := os.WriteFile(filepath.Join(dir, "git"), []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", dir+string(os.PathListSeparator)+os.Getenv("PATH"))
}

// commandOutput은 명령 하나의 표준 출력, 진행 로그, 오류를 이은 글이다.
func commandOutput(t *testing.T, config string, args []string) string {
	t.Helper()
	logs, err := os.Create(filepath.Join(t.TempDir(), "stderr"))
	if err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	stderr := os.Stderr
	os.Stderr = logs
	err = runProject(t.Context(), config, args, &out, "")
	os.Stderr = stderr
	if err != nil {
		exitFor(err, &out)
	}
	if err := logs.Close(); err != nil {
		t.Fatal(err)
	}
	raw, err := os.ReadFile(logs.Name())
	if err != nil {
		t.Fatal(err)
	}
	return out.String() + string(raw)
}

func TestInitProject_RefusesPasswordInAddress(t *testing.T) {
	clearSecretEnv(t)
	t.Chdir(t.TempDir())
	deafGit(t, "")
	for _, repo := range []string{
		repoWithPassword, repoWithToken,
		"https://user:short@git.example/r", "ssh://git:p%40ss-word-1@git.example/r",
	} {
		for _, args := range [][]string{{repo}, {repo, "made"}} {
			err := initProject(t.Context(), args)
			if err == nil || err.Error() != credentialsInAddress {
				t.Errorf("%q: 오류 = %v", args, err)
			}
		}
	}
	if entries, err := os.ReadDir("."); err != nil || len(entries) != 0 {
		t.Errorf("파일을 만들었습니다: %v, 오류 = %v", entries, err)
	}
	// 비밀번호가 없는 주소는 거절하지 않고 git을 부른다
	for _, repo := range []string{"git@git.example:team/repo.git", "ssh://git@git.example/team/repo.git", repoShown} {
		err := initProject(t.Context(), []string{repo, "made"})
		if err == nil || !strings.HasPrefix(err.Error(), "git clone ") {
			t.Errorf("%s: 오류 = %v", repo, err)
		}
	}
}

// 레포에 닿지 못한 명령의 출력, 알림, 댓글, 실행 기록, 저널에 주소의 비밀번호가 없다.
func TestCommands_HideRepoPassword(t *testing.T) {
	// 비밀번호의 인코딩을 푼 값은 주소 밖에 있어도 가린다
	for repo, extra := range map[string]string{repoWithPassword: "p@ss-word-1", repoWithToken: ""} {
		clearSecretEnv(t)
		deafGit(t, extra)
		dir := t.TempDir()
		path := writeFile(t, filepath.Join(dir, "factory.yaml"), "repo: {url: \""+repo+"\", base: main}\n"+
			"tracker: {kind: localmd}\npublisher: {kind: local}\nnotifier: {kind: log}\nsandbox: {kind: host}\n"+
			"agent: {command: [\"true\"]}\nmemory: {dir: memory}\n")
		for _, args := range [][]string{{"doctor"}, {"poll"}, {"run", "run"}, {"scout"}} {
			writeFile(t, filepath.Join(dir, "tasks", args[0]+".md"),
				"---\ntitle: 닿지 못하는 레포\nstatus: ready\npriority: high\n---\n설명\n\n## 완료 조건\n\n- 된다\n")
			said := commandOutput(t, path, args)
			if !strings.Contains(said, repoShown) {
				t.Errorf("%q의 출력에 비밀번호를 지운 주소가 없습니다: %s", args, said)
			}
			noRepoSecret(t, strings.Join(args, " "), said)
		}
		shown := map[string]bool{}
		err := filepath.WalkDir(dir, func(file string, e fs.DirEntry, err error) error {
			if err != nil || e.IsDir() || file == path {
				return err
			}
			raw, err := os.ReadFile(file)
			noRepoSecret(t, file, string(raw))
			shown[e.Name()] = strings.Contains(string(raw), repoShown)
			return err
		})
		if err != nil {
			t.Fatal(err)
		}
		if !shown["notify.log"] || !shown["run.md"] {
			t.Errorf("알림과 댓글에 실패한 까닭이 없습니다: %v", shown)
		}
	}
}

// ls-remote의 실패는 인자를 싣지 않지만 git이 묻는 글에는 토큰이 든 주소가 있다.
func TestQuiet_HidesToken(t *testing.T) {
	deafGit(t, "")
	err := quiet(t.Context(), "git", "clone")
	if err == nil || !strings.Contains(err.Error(), "'http://git.example'") {
		t.Fatalf("오류 = %v", err)
	}
	noRepoSecret(t, "quiet의 오류", err.Error())
}

func TestReplayClone_HidesToken(t *testing.T) {
	deafGit(t, "")
	_, err := replayOnce(t.Context(), replayOpts{work: t.TempDir(), label: "x"},
		replayPlan{replayCase: replayCase{Repo: repoWithToken}, name: "one"}, 1)
	if err == nil || !strings.Contains(err.Error(), "'http://git.example'") {
		t.Fatalf("오류 = %v", err)
	}
	noRepoSecret(t, "재생의 오류", err.Error())
}

// 가린 오류도 종류로 찾을 수 있어야 poll이 다른 factory가 도는 것을 알아본다.
func TestRedactError_KeepsKind(t *testing.T) {
	secrets := map[string]string{"K": "fake-secret-1"}
	err := redactError(secrets, errors.Join(errors.New("fake-secret-1 실패"), syscall.EWOULDBLOCK))
	if !errors.Is(err, syscall.EWOULDBLOCK) || strings.Contains(err.Error(), "fake-secret-1") {
		t.Errorf("오류 = %v", err)
	}
	done := &outcomeExit{code: 13, outcome: "escalated"}
	if got := redactError(secrets, done); got != error(done) {
		t.Errorf("비밀값이 없는 오류가 바뀌었습니다: %v", got)
	}
	if err := redactError(secrets, nil); err != nil {
		t.Errorf("오류 = %v", err)
	}
}
