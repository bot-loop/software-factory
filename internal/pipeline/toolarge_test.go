package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

// 대상 레포가 정한 상한보다 많은 파일을 바꾸면 다시 시키지 않고 사람에게 넘긴다.
func TestRun_StopsWhenChangedFilesExceedLimit(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitConfig(t, f.origin, "max_changed_files: 2\nverify:\n  - grep -q ok hello.txt\n", "")
	d.Agent = filesAgent(f, map[string]string{"hello.txt": "ok\n", "a.txt": "a\n", "b.txt": "b\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || res.Attempts != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if want := "에이전트가 파일 3개를 바꿔 상한 2개(max_changed_files)를 넘었습니다."; !strings.Contains(res.Detail, want) {
		t.Errorf("사유 = %q, %q가 있어야 함", res.Detail, want)
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != core.CauseTooLarge {
		t.Errorf("원인 = %+v, 기대 %s, 오류 = %v", st.Causes, core.CauseTooLarge, err)
	}
	if len(f.prompts) != 1 {
		t.Errorf("에이전트를 %d번 부름, 한 번이어야 함", len(f.prompts))
	}
	noPush(t, f)
}

// 상한과 같은 수는 통과한다. 적지 않으면(0) 세지 않는다.
func TestRun_ChangedFilesAtLimitOrUnsetArePublished(t *testing.T) {
	t.Parallel()
	for _, cfg := range []string{"max_changed_files: 3\n", ""} {
		d, f := setup(t, ready("T-1"))
		commitConfig(t, f.origin, cfg+"verify:\n  - grep -q ok hello.txt\n", "")
		d.Agent = filesAgent(f, map[string]string{"hello.txt": "ok\n", "a.txt": "a\n", "b.txt": "b\n"})

		if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
			t.Fatalf("설정 %q: 결과 = %+v, 오류 = %v", cfg, res, err)
		}
	}
}

// 준비 명령이 다시 쓴 잠금 파일은 에이전트가 바꾼 파일로 세지 않는다. 둘째 시도에서는 그 파일이 이미 작업 폴더에 있다.
func TestRun_LockFileRewrittenBySetupIsNotCounted(t *testing.T) {
	t.Parallel()
	d, f, _ := depsRepo(t, "")
	commitConfig(t, f.origin, "max_changed_files: 2\nsetup:\n  - sh prepare.sh\nrefresh_setup_on:\n  - deps.txt\n  - deps.lock\nverify:\n  - grep -q locked-b deps.lock\n  - grep -q ok hello.txt\n", "deps/\n")
	d.Agent = depsAgent(f, [2]string{"a\nb\n", "no\n"}, [2]string{"a\nb\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}

func TestPrepare_RejectsNegativeMaxChangedFiles(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitConfig(t, f.origin, "max_changed_files: -1\nverify:\n  - \"true\"\n", "")
	d.Agent = writer(f, "ok\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || !strings.Contains(res.Detail, "max_changed_files는 0 이상") {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}

// 이름 바꾸기 한 건은 파일 하나로 센다. 보호 경로 검사는 지금처럼 원래 이름도 본다.
func TestRun_RenameCountsAsOneFile(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	if err := os.WriteFile(filepath.Join(f.origin, "old.txt"), []byte("같은 내용\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	commitConfig(t, f.origin, "max_changed_files: 1\nverify:\n  - \"true\"\n", "")
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		return "", os.Rename(filepath.Join(dir, "old.txt"), filepath.Join(dir, "new.txt"))
	})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}
