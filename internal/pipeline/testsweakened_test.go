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

const (
	keptTest    = "package pkg\n\nimport \"testing\"\n\nfunc TestOld(t *testing.T) {\n\tif 1 != 1 {\n\t\tt.Fatal(\"x\")\n\t}\n}\n"
	skippedTest = "package pkg\n\nimport \"testing\"\n\nfunc TestOld(t *testing.T) {\n\tt.Skip(\"나중에\")\n\tif 1 != 1 {\n\t\tt.Fatal(\"x\")\n\t}\n}\n"
	// 단언 줄만 줄인 것. 지우지도 건너뛰지도 않았다.
	loosenedTest = "package pkg\n\nimport \"testing\"\n\nfunc TestOld(t *testing.T) {\n}\n"
)

// commitTest는 대상 레포의 base에 pkg/old_test.go를 둔다.
func commitTest(t *testing.T, f *fakes) {
	t.Helper()
	path := filepath.Join(f.origin, "pkg", "old_test.go")
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(keptTest), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, f.origin, "add", "-A")
	git(t, f.origin, "commit", "--quiet", "-m", "테스트 추가")
}

// deletingAgent는 hello.txt를 쓰고, 처음 deletes번의 시도에서는 pkg/old_test.go를 지운다. 그 뒤 시도는 지운 파일을 되살린다.
func deletingAgent(f *fakes, deletes int) core.Agent {
	return core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		if err := os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644); err != nil {
			return "", err
		}
		path := filepath.Join(dir, "pkg", "old_test.go")
		if len(f.prompts) > deletes {
			return "", os.WriteFile(path, []byte(keptTest), 0o644)
		}
		if err := os.Remove(path); err != nil && !os.IsNotExist(err) {
			return "", err
		}
		return "", nil
	})
}

func recordedCause(t *testing.T, d Deps) string {
	t.Helper()
	st, err := d.Journal.Stats(time.Time{})
	if err != nil || len(st.Causes) != 1 {
		t.Fatalf("원인 = %+v, 오류 = %v", st.Causes, err)
	}
	return st.Causes[0].Cause
}

func TestRun_DeletedTestFileIsSentBackThenPublishes(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	db := costJournal(t, &d)
	commitTest(t, f)
	d.Agent = deletingAgent(f, 1)

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if !strings.Contains(f.prompts[1], "지운 테스트 파일을 되살린다: `pkg/old_test.go`") {
		t.Errorf("두 번째 지시에 되돌리라는 말과 파일 이름이 없음:\n%s", f.prompts[1])
	}
	if got := stepResults(t, db, journal.StepVerify); len(got) != 1 {
		t.Errorf("검증 단계 = %v, 테스트를 지운 시도는 검증하지 않아야 함", got)
	}
	if got := git(t, f.origin, "diff", "--name-status", "main", "factory/T-1"); got != "A\thello.txt" {
		t.Errorf("올라간 변경 = %q, 테스트 파일이 지워진 채 올라가면 안 됨", got)
	}
}

func TestRun_DeletedTestFileExhaustedRecordsCause(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitTest(t, f)
	d.Agent = deletingAgent(f, 3)

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || res.Attempts != 3 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if !strings.Contains(res.Detail, "pkg/old_test.go") {
		t.Errorf("사유 = %q, 지운 파일 이름이 있어야 함", res.Detail)
	}
	if got := recordedCause(t, d); got != core.CauseTestsWeakened {
		t.Errorf("원인 = %s, 기대 %s", got, core.CauseTestsWeakened)
	}
	noPush(t, f)
}

func TestRun_AddedSkipIsSentBackThenPublishes(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitTest(t, f)
	d.Agent = attemptsAgent(f,
		map[string]string{"hello.txt": "ok\n", "pkg/old_test.go": skippedTest},
		map[string]string{"hello.txt": "ok\n", "pkg/old_test.go": keptTest})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if !strings.Contains(f.prompts[1], "건너뛰기 표시(빌드 제약 포함)를 없앤다: `pkg/old_test.go`") {
		t.Errorf("두 번째 지시에 건너뛰기를 없애라는 말과 파일 이름이 없음:\n%s", f.prompts[1])
	}
}

func TestRun_AddedSkipExhaustedRecordsCause(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitTest(t, f)
	d.Agent = attemptsAgent(f, map[string]string{"hello.txt": "ok\n", "pkg/old_test.go": skippedTest})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || res.Attempts != 3 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if !strings.Contains(res.Detail, "pkg/old_test.go") {
		t.Errorf("사유 = %q, 건너뛰기를 더한 파일 이름이 있어야 함", res.Detail)
	}
	if got := recordedCause(t, d); got != core.CauseTestsWeakened {
		t.Errorf("원인 = %s, 기대 %s", got, core.CauseTestsWeakened)
	}
	noPush(t, f)
}

// 일감 본문이 허용하면 판정을 건너뛰고 전처럼 경고만 넣어 올린다.
func TestRun_TaskBodyAllowsTestDeletion(t *testing.T) {
	t.Parallel()
	for name, agent := range map[string]func(*fakes) core.Agent{
		"삭제": func(f *fakes) core.Agent { return deletingAgent(f, 3) },
		"건너뛰기": func(f *fakes) core.Agent {
			return attemptsAgent(f, map[string]string{"hello.txt": "ok\n", "pkg/old_test.go": skippedTest})
		},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			d, f := setup(t, ready("T-1"))
			f.tracker.tasks["T-1"].Body += "\n## 범위\n\n- 테스트 삭제 허용: 낡은 패키지를 걷어냄\n"
			commitTest(t, f)
			d.Agent = agent(f)

			res, err := Run(context.Background(), d, "T-1")
			if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 1 {
				t.Fatalf("결과 = %+v, 오류 = %v", res, err)
			}
			if len(f.opened) != 1 || !strings.Contains(f.opened[0].Body, "테스트가 약해졌을 수 있습니다") {
				t.Errorf("검토 요청 본문에 경고가 없음: %+v", f.opened)
			}
		})
	}
}

// 단언 줄만 줄어든 변경은 전처럼 경고만 넣고 올린다.
func TestRun_RemovedAssertsOnlyWarn(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitTest(t, f)
	d.Agent = attemptsAgent(f, map[string]string{"hello.txt": "ok\n", "pkg/old_test.go": loosenedTest})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if len(f.opened) != 1 || !strings.Contains(f.opened[0].Body, "테스트가 약해졌을 수 있습니다") {
		t.Errorf("검토 요청 본문에 경고가 없음: %+v", f.opened)
	}
}

func TestAllowsTestDeletion(t *testing.T) {
	t.Parallel()
	for _, c := range []struct {
		body string
		want bool
	}{
		{"테스트 삭제 허용", true},
		{"## 범위\n\n- 테스트 삭제 허용: 낡은 패키지 제거", true},
		{"  * [x] 테스트 삭제 허용", true},
		{"", false},
		{"- 일감 본문에 `테스트 삭제 허용` 줄이 있으면 판정을 건너뜀", false},
		{"- `테스트 삭제 허용`", false},
		{"테스트 삭제는 허용하지 않음", false},
	} {
		if got := AllowsTestDeletion(c.body); got != c.want {
			t.Errorf("AllowsTestDeletion(%q) = %v, 기대 %v", c.body, got, c.want)
		}
	}
}

func TestTestChange_Removed(t *testing.T) {
	t.Parallel()
	for _, c := range []TestChange{
		{},
		{Files: 1, AssertsRemoved: 3},
		{HarnessFiles: 1, HarnessPaths: []string{"Makefile"}},
	} {
		if _, _, hit := c.Removed(); hit {
			t.Errorf("삭제도 건너뛰기도 없는데 판정함: %+v", c)
		}
	}
	diff := "diff --git a/a_test.go b/a_test.go\n--- a/a_test.go\n+++ b/a_test.go\n+\tt.Skip()\n+\tt.Skipf(\"x\")\n" +
		"diff --git a/b_test.go b/b_test.go\ndeleted file mode 100644\n--- a/b_test.go\n+++ /dev/null\n-package b\n"
	reason, feedback, hit := CountTestChanges(diff).Removed()
	if !hit {
		t.Fatal("판정하지 않음")
	}
	for _, text := range []string{reason, feedback} {
		if !strings.Contains(text, "a_test.go") || !strings.Contains(text, "b_test.go") || strings.Count(text, "a_test.go") != 1 {
			t.Errorf("두 파일 이름이 한 번씩 있어야 함:\n%s", text)
		}
	}
}
