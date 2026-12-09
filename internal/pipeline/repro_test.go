package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
	"software-factory/internal/journal"
)

// bugRepo는 value.txt가 bad인 결함이 있는 저장소다. 검증은 tests/ 아래의 스크립트를 모두 돌린다.
func bugRepo(t *testing.T) (Deps, *fakes) {
	t.Helper()
	task := ready("T-1")
	task.Bug = true
	d, f := setup(t, task)
	cfg := "verify:\n  - 'for f in tests/*.sh; do [ -e \"$f\" ] || continue; sh \"$f\" || exit 1; done'\n"
	for name, content := range map[string]string{".factory.yaml": cfg, "value.txt": "bad\n"} {
		if err := os.WriteFile(filepath.Join(f.origin, name), []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	git(t, f.origin, "add", "-A")
	git(t, f.origin, "commit", "--quiet", "-m", "결함")
	return d, f
}

// fixer는 시도마다 value.txt를 고치고, tests[시도]가 비어 있지 않으면 그 내용으로 tests/check.sh를 쓴다.
func fixer(f *fakes, tests ...string) core.Agent {
	return core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		n := len(f.prompts)
		f.prompts = append(f.prompts, prompt)
		if err := os.WriteFile(filepath.Join(dir, "value.txt"), []byte("good\n"), 0o644); err != nil {
			return "", err
		}
		if n >= len(tests) || tests[n] == "" {
			return "", nil
		}
		if err := os.MkdirAll(filepath.Join(dir, "tests"), 0o755); err != nil {
			return "", err
		}
		return "", os.WriteFile(filepath.Join(dir, "tests", "check.sh"), []byte(tests[n]), 0o644)
	})
}

// 결함 일감은 고치기만 해서는 올라가지 않는다. 고치기 전 코드에서 실패하는 테스트가 있어야 한다.
func TestRun_BugTaskNeedsTestThatFailsBeforeFix(t *testing.T) {
	d, f := bugRepo(t)
	d.Agent = fixer(f, "", "grep -q good value.txt\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if !strings.Contains(f.prompts[1], "고치기 전에는 실패하고") {
		t.Errorf("두 번째 지시에 재현 테스트 요구가 없음:\n%s", f.prompts[1])
	}
	if !strings.Contains(f.opened[0].Body, "재현 확인") {
		t.Errorf("검토 요청에 재현 확인이 없음:\n%s", f.opened[0].Body)
	}
	if tree := git(t, f.origin, "ls-tree", "-r", "--name-only", "factory/T-1"); !strings.Contains(tree, "tests/check.sh") {
		t.Errorf("테스트가 올라가지 않음:\n%s", tree)
	}
	stats, err := d.Journal.Stats(time.Time{})
	if err != nil || stats.VerifyTotal != 2 {
		t.Errorf("재현 확인이 검증 횟수에 섞임: %+v, 오류 = %v", stats, err)
	}
	if step, ok, err := d.Journal.Done(1, journal.StepRepro); err != nil || !ok || step.Attempt != 2 {
		t.Errorf("재현 단계 기록 = %+v %v %v", step, ok, err)
	}
}

// 고치기 전 코드에서도 통과하는 테스트는 결함을 드러내지 못한다.
func TestRun_BugTaskWithTestPassingBeforeFixEscalates(t *testing.T) {
	d, f := bugRepo(t)
	d.MaxAttempts = 2
	d.Agent = fixer(f, "test -f value.txt\n", "test -f value.txt\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || !strings.Contains(res.Detail, "결함을 드러내는 테스트가 없습니다") {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	noPush(t, f)
}

// 결함 일감이 아니면 테스트 없이 고쳐도 올라간다.
func TestRun_OrdinaryTaskSkipsReproduction(t *testing.T) {
	d, f := bugRepo(t)
	f.tracker.tasks["T-1"].Bug = false
	d.Agent = fixer(f)

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}
