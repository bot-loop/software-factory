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

// baselineRepo는 대상 레포 설정에 verify_baseline을 켠다. setup의 레포는 base에 hello.txt가 없어 base에서 검증이 실패한다.
func baselineRepo(t *testing.T, f *fakes) {
	t.Helper()
	cfg := "verify:\n  - test -f hello.txt\n  - grep -q ok hello.txt\nverify_baseline: true\n"
	if err := os.WriteFile(filepath.Join(f.origin, ".factory.yaml"), []byte(cfg), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, f.origin, "commit", "--quiet", "-am", "기준선 켬")
}

func TestRun_BaselineFailureStopsBeforeAgent(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	baselineRepo(t, f)
	d.Agent = writer(f, "ok\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || res.Attempts != 0 || len(f.prompts) != 0 {
		t.Fatalf("결과 = %+v, 오류 = %v, 에이전트 호출 %d회", res, err, len(f.prompts))
	}
	if !strings.HasPrefix(res.Detail, "base에서 검증 명령 `test -f hello.txt`이 이미 실패해 에이전트를 부르지 않았습니다.") {
		t.Errorf("사유 = %q", res.Detail)
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != core.CauseBaseBroken {
		t.Errorf("원인 = %+v, 오류 = %v", st.Causes, err)
	}
}

// 점검이 만든 일감은 base 실패가 전제라 기준선 검증을 하지 않는다.
func TestRun_BaselineSkipsCheckTask(t *testing.T) {
	t.Parallel()
	task := ready("T-1")
	task.Title = checkTitlePrefix + "기본 브랜치 테스트"
	d, f := setup(t, task)
	baselineRepo(t, f)
	d.Agent = writer(f, "ok\n")

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}

// 키를 적지 않은 레포는 지금처럼 에이전트를 부른다.
func TestRun_BaselineOffByDefault(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished || len(f.prompts) != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}

// countedBaseline은 countedVerify에 verify_rerun과 verify_baseline을 켠 레포 설정을 쓴다.
func countedBaseline(t *testing.T, f *fakes, passFrom int) {
	t.Helper()
	countedVerify(t, f, passFrom, true)
	cfg, err := os.ReadFile(filepath.Join(f.origin, ".factory.yaml"))
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(f.origin, ".factory.yaml"), append(cfg, "verify_baseline: true\n"...), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, f.origin, "commit", "--quiet", "-am", "기준선 켬")
}

// verify_rerun을 켜면 기준선 검증이 실패해도 한 번 다시 돌린다. 다시 돌려 통과하면 플래키로 보고 에이전트를 부른다.
func TestRun_BaselineRerunsFlakyVerify(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	countedBaseline(t, f, 2)
	d.Agent = writer(f, "ok\n")

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished || len(f.prompts) != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v, 에이전트 호출 %d회", res, err, len(f.prompts))
	}
}

// 다시 돌려도 실패하면 지금처럼 base_broken으로 멈춘다.
func TestRun_BaselineRerunStillFailing(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	countedBaseline(t, f, 99)
	d.Agent = writer(f, "ok\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || len(f.prompts) != 0 {
		t.Fatalf("결과 = %+v, 오류 = %v, 에이전트 호출 %d회", res, err, len(f.prompts))
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != core.CauseBaseBroken {
		t.Errorf("원인 = %+v, 오류 = %v", st.Causes, err)
	}
}

// 재작업은 처음 실행에서 기준선을 지났으므로 기준선 검증을 하지 않는다.
func TestRun_BaselineSkippedOnRework(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	if err := os.WriteFile(filepath.Join(f.origin, "hello.txt"), []byte("ok\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, f.origin, "add", "hello.txt")
	baselineRepo(t, f)
	d.Agent = writer(f, "ok 1\n", "ok 2\n")
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	git(t, f.origin, "rm", "--quiet", "hello.txt")
	git(t, f.origin, "commit", "--quiet", "-m", "base에서 hello.txt를 지움") // 이제 기준선이 돌면 실패한다
	f.feedback = []core.Feedback{{Author: "me", Body: "ok를 두 번 적어 주세요"}}

	results, err := Rework(context.Background(), d)
	if err != nil || results["T-1"].Outcome != core.OutcomePublished || len(f.prompts) != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v, 에이전트 호출 %d회", results, err, len(f.prompts))
	}
}
