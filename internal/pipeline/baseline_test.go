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
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished || len(f.prompts) != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}
