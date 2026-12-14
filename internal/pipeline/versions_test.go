package pipeline

import (
	"context"
	"errors"
	"path/filepath"
	"slices"
	"testing"

	"software-factory/internal/core"
)

// 작업 폴더를 만든 실행마다 팩토리 버전과 에이전트 버전을 적는다. 에이전트 버전은 리뷰 폴더에서 잰다.
func TestRun_RecordsVersions(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	db := withJournalFile(t, &d)
	d.Agent = writer(f, "ok\n")
	d.FactoryVersion = "abc123-dirty"
	var dirs []string
	d.AgentVersion = func(_ context.Context, dir string) (string, error) {
		dirs = append(dirs, dir)
		return "9.9.9 (Fake)", nil
	}
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	var factory, agent string
	if err := db.QueryRow(`SELECT factory_version, agent_version FROM runs`).Scan(&factory, &agent); err != nil || factory != "abc123-dirty" || agent != "9.9.9 (Fake)" {
		t.Errorf("팩토리 %q, 에이전트 %q, 오류 %v", factory, agent, err)
	}
	if want := filepath.Join(d.WorkRoot, "T-1", "review"); len(dirs) != 1 || dirs[0] != want {
		t.Errorf("버전을 잰 폴더 = %v", dirs)
	}
}

// 에이전트 버전을 읽지 못해도 실행은 이어 가고 빈 값을 적는다.
func TestRun_AgentVersionFailureIsLogged(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	db := withJournalFile(t, &d)
	d.Agent = writer(f, "ok\n")
	d.FactoryVersion = "abc123"
	d.AgentVersion = func(context.Context, string) (string, error) { return "", errors.New("exit 127") }
	lines := logs(&d)
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	var factory, agent string
	if err := db.QueryRow(`SELECT factory_version, agent_version FROM runs`).Scan(&factory, &agent); err != nil || factory != "abc123" || agent != "" {
		t.Errorf("팩토리 %q, 에이전트 %q, 오류 %v", factory, agent, err)
	}
	if !slices.Contains(*lines, "에이전트 버전을 읽지 못함: exit 127") {
		t.Errorf("로그 = %q", *lines)
	}
}
