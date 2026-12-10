package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"testing"
	"time"

	"software-factory/internal/core"
)

// 멈춘 자리마다 정해 둔 원인이 저널에 남는다.
func TestRun_RecordsCause(t *testing.T) {
	cases := []struct {
		name    string
		prepare func(t *testing.T, d *Deps, f *fakes)
		want    string
	}{
		{"보호 경로", func(t *testing.T, d *Deps, f *fakes) {
			d.Agent = core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
				return "", os.WriteFile(filepath.Join(dir, "AGENTS.md"), []byte("x\n"), 0o644)
			})
		}, core.CauseProtected},
		{"변경 없음", func(t *testing.T, d *Deps, f *fakes) { d.Agent = writer(f, "") }, core.CauseNoChange},
		{"검증 소진", func(t *testing.T, d *Deps, f *fakes) { d.Agent = writer(f, "x", "y", "z") }, core.CauseVerifyExhausted},
		{"설정 없음", func(t *testing.T, d *Deps, f *fakes) {
			git(t, f.origin, "rm", "--quiet", ".factory.yaml")
			git(t, f.origin, "commit", "--quiet", "-m", "설정 삭제")
			d.Agent = writer(f, "ok\n")
		}, core.CauseConfig},
		{"에이전트 오류", func(t *testing.T, d *Deps, f *fakes) {
			d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) { return "", os.ErrPermission })
		}, core.CauseAgentError},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			d, f := setup(t, ready("T-1"))
			c.prepare(t, &d, f)
			if _, err := Run(context.Background(), d, "T-1"); err != nil && c.want != core.CauseAgentError {
				t.Fatal(err)
			}
			st, err := d.Journal.Stats(time.Time{})
			if err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != c.want {
				t.Errorf("원인 = %+v, 기대 %s, 오류 = %v", st.Causes, c.want, err)
			}
		})
	}
}

// 올라간 실행은 원인이 빈 값이라 원인 집계에 나오지 않는다.
func TestRun_PublishedHasNoCause(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 0 {
		t.Errorf("원인 = %+v, 오류 = %v", st.Causes, err)
	}
}
