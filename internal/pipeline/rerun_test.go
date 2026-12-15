package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"

	"software-factory/internal/core"
)

// countedVerify는 검증 명령을 부른 횟수를 바깥 파일에 세고, 그 수가 passFrom 이상일 때만 통과하는 레포 설정을 쓴다.
// rerun이면 verify_rerun을 켠다.
func countedVerify(t *testing.T, f *fakes, passFrom int, rerun bool) {
	t.Helper()
	counter := filepath.Join(t.TempDir(), "n")
	cfg := "verify:\n  - n=$(cat " + counter + " 2>/dev/null || echo 0); n=$((n+1)); echo $n > " + counter + "; [ $n -ge " + strconv.Itoa(passFrom) + " ]\n"
	if rerun {
		cfg += "verify_rerun: true\n"
	}
	if err := os.WriteFile(filepath.Join(f.origin, ".factory.yaml"), []byte(cfg), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, f.origin, "commit", "--quiet", "-am", "세는 검증")
}

// 첫 실행에서만 실패하는 검증은 다시 돌려 통과하면 시도를 쓰지 않고 올린다.
func TestRun_RerunsFailedVerifyOnce(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	countedVerify(t, f, 2, true)
	d.Agent = writer(f, "ok\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 1 || len(f.prompts) != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v, 에이전트 호출 %d회", res, err, len(f.prompts))
	}
	if body := f.opened[0].Body; !strings.Contains(body, "이 첫 실행에서 실패했고 다시 돌려 통과했습니다.") {
		t.Errorf("본문:\n%s", body)
	}
}

// 다시 돌려도 실패하면 지금처럼 다음 시도로 간다.
func TestRun_RerunStillFailingUsesNextAttempt(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	countedVerify(t, f, 3, true)
	d.Agent = writer(f, "ok\n", "ok!\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if body := f.opened[0].Body; strings.Contains(body, "다시 돌려 통과했습니다") {
		t.Errorf("두 번째 시도에서 처음 통과했는데 플래키로 적음:\n%s", body)
	}
}

// 키를 적지 않으면 지금처럼 다시 돌리지 않고 다음 시도로 간다.
func TestRun_RerunOffByDefault(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	countedVerify(t, f, 2, false)
	d.Agent = writer(f, "ok\n", "ok!\n")

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}
