package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
	"software-factory/internal/journal"
	"software-factory/internal/pipeline"
)

// 결과 코드는 0(올라감) 하나만 성공이고, 오류의 1과 사용법의 2를 쓰지 않으며 서로 겹치지 않는다.
func TestOutcomeCodes(t *testing.T) {
	all := []string{core.OutcomePublished, core.OutcomeNoChange, core.OutcomeSkipped, core.OutcomeWaiting,
		core.OutcomeEscalated, core.OutcomeBlocked, core.OutcomeFailed, core.OutcomeInterrupted}
	seen := map[int]string{}
	for _, outcome := range all {
		code, ok := outcomeCodes[outcome]
		if !ok {
			t.Errorf("결과 %q의 코드가 없습니다", outcome)
			continue
		}
		if (code == 0) != (outcome == core.OutcomePublished) || code == 1 || code == 2 {
			t.Errorf("결과 %q의 코드 %d", outcome, code)
		}
		if other, dup := seen[code]; dup {
			t.Errorf("코드 %d를 %q와 %q가 함께 씁니다", code, other, outcome)
		}
		seen[code] = outcome
	}
	if len(outcomeCodes) != len(all) {
		t.Errorf("표의 결과 %d개, 이 테스트가 아는 결과 %d개", len(outcomeCodes), len(all))
	}
	for _, outcome := range []string{"", "새로 생긴 결과"} {
		if got := outcomeCode(outcome); got != codeUnfinished {
			t.Errorf("outcomeCode(%q) = %d, 기대 %d", outcome, got, codeUnfinished)
		}
	}
	if _, dup := seen[codeUnfinished]; dup {
		t.Errorf("끝나지 않음의 코드 %d가 다른 결과와 겹칩니다", codeUnfinished)
	}
}

func TestExitFor(t *testing.T) {
	var stderr bytes.Buffer
	if got := exitFor(&outcomeExit{code: 13, outcome: core.OutcomeEscalated}, &stderr); got != 13 || stderr.Len() != 0 {
		t.Errorf("결과 코드: %d, 오류 글 %q", got, stderr.String())
	}
	// -C에서 다른 프로젝트의 오류와 섞이면 오류가 우선이다.
	joined := errors.Join(fmt.Errorf("a: %w", &outcomeExit{code: 13, outcome: core.OutcomeEscalated}), errors.New("b: 설정 오류"))
	if got := exitFor(joined, &stderr); got != 1 || !strings.Contains(stderr.String(), "설정 오류") {
		t.Errorf("섞인 오류: %d, 오류 글 %q", got, stderr.String())
	}
	stderr.Reset()
	if got := exitFor(errors.New("설정 오류"), &stderr); got != 1 || !strings.HasPrefix(stderr.String(), "오류: ") {
		t.Errorf("오류: %d, 오류 글 %q", got, stderr.String())
	}
}

func TestPrintResultJSON(t *testing.T) {
	var out bytes.Buffer
	res := pipeline.Result{Outcome: core.OutcomeEscalated, Attempts: 3, Detail: "검증 실패\n둘째 줄 \"따옴표\""}
	if err := printResultJSON(&out, "T-1", res); err != nil {
		t.Fatal(err)
	}
	if strings.Count(out.String(), "\n") != 1 || !strings.HasSuffix(out.String(), "\n") {
		t.Fatalf("한 줄이 아닙니다: %q", out.String())
	}
	var got map[string]any
	if err := json.Unmarshal(out.Bytes(), &got); err != nil {
		t.Fatal(err)
	}
	want := map[string]any{"task": "T-1", "outcome": "escalated", "attempts": float64(3), "url": "", "detail": res.Detail}
	if fmt.Sprint(got) != fmt.Sprint(want) || len(got) != len(want) {
		t.Errorf("JSON = %v, 기대 %v", got, want)
	}
}

// 로컬 일감, 격리 없는 방식, 셸 스크립트 에이전트로 run을 끝까지 돌려 출력과 종료 코드를 본다.
func TestRunProject_JSONAndExitCode(t *testing.T) {
	gitIdentity(t)
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	write := func(rel, body string, mode os.FileMode) string {
		t.Helper()
		p := filepath.Join(root, rel)
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(body), mode); err != nil {
			t.Fatal(err)
		}
		return p
	}
	// 프로젝트마다 대상 레포를 따로 둔다. 같은 레포를 쓰면 앞 실행이 올린 factory/T-1 브랜치가 다음 실행에 보인다.
	newTarget := func(name string) string {
		t.Helper()
		target := filepath.Join(root, name, "target")
		write(name+"/target/.factory.yaml", "verify:\n  - test -f done.txt\n", 0o644)
		for _, args := range [][]string{{"init", "-q", "-b", "main"}, {"add", "."},
			{"-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "init"}} {
			cmd := exec.Command("git", args...)
			cmd.Dir = target
			if out, err := cmd.CombinedOutput(); err != nil {
				t.Fatalf("git %v: %v\n%s", args, err, out)
			}
		}
		return target
	}
	task := "---\ntitle: done 파일 만들기\nstatus: ready\n---\n## 완료 조건\n\n- done.txt가 있다\n"
	project := func(name, agentBody string) string {
		target := newTarget(name)
		agent := write(name+"/agent.sh", "#!/bin/sh\ncat >/dev/null\n"+agentBody, 0o755)
		write(name+"/tasks/T-1.md", task, 0o644)
		return write(name+"/factory.yaml", "repo: {url: "+target+", base: main}\ntracker: {kind: localmd, dir: tasks}\n"+
			"publisher: {kind: local, dir: changes}\nnotifier: {kind: log}\nsandbox: {kind: host}\n"+
			"agent:\n  command: [\""+agent+"\"]\nlimits: {max_attempts: 1, max_minutes: 5}\n", 0o644)
	}
	decode := func(out bytes.Buffer) map[string]any {
		t.Helper()
		var got map[string]any
		if err := json.Unmarshal(out.Bytes(), &got); err != nil {
			t.Fatalf("JSON이 아닙니다: %v\n%s", err, out.String())
		}
		return got
	}

	// 올라간 실행: JSON 한 줄, 오류 없음.
	var out bytes.Buffer
	if err := runProject(t.Context(), project("good", "echo ok > done.txt\n"), []string{"run", "-json", "-exit-code", "T-1"}, &out, ""); err != nil {
		t.Fatalf("올라간 실행이 오류를 냈습니다: %v\n%s", err, out.String())
	}
	if got := decode(out); got["task"] != "T-1" || got["outcome"] != core.OutcomePublished || got["attempts"] != float64(1) || got["url"] == "" {
		t.Errorf("올라간 실행의 JSON: %v", got)
	}

	// 올라가지 않은 실행: 검증이 실패하는 변경. -exit-code가 없으면 전처럼 오류가 아니다.
	bad := project("bad", "echo x > other.txt\n")
	out.Reset()
	if err := runProject(t.Context(), bad, []string{"run", "-json", "T-1"}, &out, ""); err != nil {
		t.Fatalf("-exit-code 없이 오류를 냈습니다: %v", err)
	}
	outcome, _ := decode(out)["outcome"].(string)
	if outcome == core.OutcomePublished || outcome == "" {
		t.Fatalf("검증이 실패하는 변경의 결과가 %q입니다\n%s", outcome, out.String())
	}

	// 같은 실행을 -exit-code로: 결과에 맞는 코드를 든 outcomeExit.
	out.Reset()
	err = runProject(t.Context(), project("bad2", "echo x > other.txt\n"), []string{"run", "-exit-code", "T-1"}, &out, "")
	var oe *outcomeExit
	if !errors.As(err, &oe) {
		t.Fatalf("outcomeExit가 아닙니다: %v", err)
	}
	if oe.outcome != outcome || oe.code != outcomeCodes[outcome] || oe.code == 0 {
		t.Errorf("결과 %q, 코드 %d (앞 실행의 결과 %q)", oe.outcome, oe.code, outcome)
	}
	if !strings.Contains(out.String(), "T-1: "+outcome) {
		t.Errorf("-json 없이는 사람용 줄이 나와야 합니다: %q", out.String())
	}

	// 사용법 오류는 일감을 돌리지 않는다.
	for _, args := range [][]string{{"run"}, {"run", "-json"}, {"run", "T-1", "T-2"}, {"run", "-nope", "T-1"}} {
		if err := runProject(t.Context(), bad, args, &out, ""); err == nil || errors.As(err, &oe) && err == error(oe) {
			t.Errorf("%v: 오류 = %v", args, err)
		}
	}
}

// gitIdentity는 팩토리가 띄우는 git이 커밋할 작성자를 준다. CI 러너에는 git 사용자 설정이 없다.
func gitIdentity(t *testing.T) {
	t.Helper()
	for _, k := range []string{"GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"} {
		t.Setenv(k, "t")
	}
	for _, k := range []string{"GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"} {
		t.Setenv(k, "t@example.com")
	}
}

func TestPrintBoard(t *testing.T) {
	now := time.Date(2026, 12, 17, 12, 0, 0, 0, time.UTC)
	var out strings.Builder
	printBoard(&out,
		[]journal.BoardRow{{TaskID: "T-3", Title: "도는 일감", Since: now.Add(-5 * time.Minute)}},
		[]journal.BoardRow{{TaskID: "T-2", Title: "막힌 일감", Outcome: "escalated", Cause: "question", Since: now.Add(-50 * time.Hour)}},
		nil, now)
	want := "사람 차례 1\n  T-2\tescalated(question)\t2일\t막힌 일감\t\n검토 대기 0\n도는 중 1\n  T-3\t-\t5분\t도는 일감\t\n"
	if out.String() != want {
		t.Errorf("출력:\n%q\n기대:\n%q", out.String(), want)
	}
	for d, want := range map[time.Duration]string{90 * time.Minute: "1시간", -time.Second: "0분", 24 * time.Hour: "1일"} {
		if got := age(d); got != want {
			t.Errorf("age(%v) = %q, 기대 %q", d, got, want)
		}
	}
}
