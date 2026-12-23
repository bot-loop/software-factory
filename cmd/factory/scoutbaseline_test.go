package main

import (
	"bytes"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// scoutProject는 로컬 저장소를 대상으로 하는 프로젝트 설정을 만든다. checks는 대상 레포의 .factory.yaml에 붙는다.
func scoutProject(t *testing.T, checks string) string {
	t.Helper()
	t.Setenv("GIT_CONFIG_GLOBAL", os.DevNull)
	t.Setenv("GIT_CONFIG_SYSTEM", os.DevNull)
	dir := t.TempDir()
	origin := filepath.Join(dir, "origin")
	if err := os.MkdirAll(origin, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(origin, ".factory.yaml"), []byte("verify:\n  - \"true\"\n"+checks), 0o644); err != nil {
		t.Fatal(err)
	}
	for _, args := range [][]string{{"init", "--quiet", "-b", "main"}, {"add", "-A"},
		{"-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "init"}} {
		cmd := exec.Command("git", args...)
		cmd.Dir = origin
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v: %s", args, err, out)
		}
	}
	if err := os.MkdirAll(filepath.Join(dir, "tasks"), 0o755); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, "factory.yaml")
	cfg := "sandbox:\n  kind: host\nrepo: {url: " + origin + ", base: main}\ntracker: {kind: localmd, dir: tasks}\n" +
		"publisher: {kind: local, dir: out}\nnotifier: {kind: log}\nagent:\n  command: [\"true\"]\n"
	if err := os.WriteFile(path, []byte(cfg), 0o644); err != nil {
		t.Fatal(err)
	}
	return path
}

func scoutOutput(t *testing.T, project string) string {
	t.Helper()
	var out bytes.Buffer
	if err := runProject(t.Context(), project, []string{"scout"}, &out, ""); err != nil {
		t.Fatal(err)
	}
	return out.String()
}

func TestScoutOutput_ShowsWarnings(t *testing.T) {
	project := scoutProject(t, "checks:\n  - {name: 낡은 참조, run: \"printf '경고\\\\tREADME.md:12\\\\t함수 없음\\\\n참조 1개\\\\n'\"}\n")
	want := "통과\t낡은 참조\n경고\t낡은 참조\tREADME.md:12\t함수 없음\n"
	if got := scoutOutput(t, project); got != want {
		t.Errorf("출력 = %q", got)
	}
}

func TestScoutOutput_SecondRunSkipsAndKeepsSameFailure(t *testing.T) {
	project := scoutProject(t, "checks:\n  - {name: 주간, run: \"true\", every: 7}\n  - {name: 실패, run: \"false\"}\n")
	first := scoutOutput(t, project)
	if !strings.HasPrefix(first, "통과\t주간\n실패\t실패\t일감 ") || !strings.Contains(first, "만들었습니다 (draft)") {
		t.Fatalf("첫 출력 = %q", first)
	}
	second := scoutOutput(t, project)
	if !strings.HasPrefix(second, "건너뜀\t주간\t주기 전\n실패\t실패\t지난 점검과 같아 일감을 만들지 않았습니다 (일감 ") {
		t.Errorf("두 번째 출력 = %q", second)
	}
	if _, err := os.Stat(filepath.Join(filepath.Dir(project), ".factory", "checks-baseline.json")); err != nil {
		t.Errorf("기준선 파일: %v", err)
	}
}
