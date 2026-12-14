package pipeline

import (
	"context"
	"database/sql"
	"os"
	"path/filepath"
	"testing"

	"software-factory/internal/core"
	"software-factory/internal/journal"
)

// costJournal은 d의 저널을 경로를 아는 새 저널로 바꾸고, 같은 파일을 직접 읽는 연결을 돌려준다.
func costJournal(t *testing.T, d *Deps) *sql.DB {
	t.Helper()
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := journal.Open(path)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = j.Close() })
	d.Journal = j
	db, err := sql.Open("sqlite", "file:"+path+"?mode=ro")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = db.Close() })
	return db
}

type stepUsage struct {
	name  string
	cost  int64
	turns int
}

func usages(t *testing.T, db *sql.DB) (steps []stepUsage, runCost int64) {
	t.Helper()
	rows, err := db.Query(`SELECT name, cost_micros, turns FROM steps WHERE cost_micros > 0 OR turns > 0 ORDER BY id`)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = rows.Close() }()
	for rows.Next() {
		var s stepUsage
		if err := rows.Scan(&s.name, &s.cost, &s.turns); err != nil {
			t.Fatal(err)
		}
		steps = append(steps, s)
	}
	if err := db.QueryRow(`SELECT cost_micros FROM runs ORDER BY id DESC LIMIT 1`).Scan(&runCost); err != nil {
		t.Fatal(err)
	}
	return steps, runCost
}

// 에이전트 출력이 claude -p --output-format json처럼 JSON 객체 하나이면 비용과 턴 수를 단계에 남기고, 실행을 닫을 때 합을 적는다.
func TestRun_RecordsCostFromJSONOutput(t *testing.T) {
	t.Parallel()
	d, _ := setup(t, ready("T-1"))
	db := costJournal(t, &d)
	d.Agent = core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
		return `{"type":"result","result":"고쳤습니다","total_cost_usd":0.1234,"num_turns":7}`,
			os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
	})
	d.Reviewer = core.AgentFunc(func(context.Context, string, string) (string, error) {
		return `{"result":"살펴봤습니다. {\"verdict\":\"approve\",\"issues\":[]}","total_cost_usd":0.02,"num_turns":2}`, nil
	})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	steps, runCost := usages(t, db)
	want := []stepUsage{{"agent", 123400, 7}, {"review", 20000, 2}}
	if len(steps) != 2 || steps[0] != want[0] || steps[1] != want[1] || runCost != 143400 {
		t.Errorf("단계 = %+v, 실행 비용 = %d", steps, runCost)
	}
}

// 에이전트 출력이 JSON이 아니면 지금처럼 글자 그대로 쓰고 비용과 턴 수는 0이다.
func TestRun_PlainOutputKeepsZeroCost(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	db := costJournal(t, &d)
	d.Agent = writer(f, "ok\n")
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if steps, runCost := usages(t, db); len(steps) != 0 || runCost != 0 {
		t.Errorf("단계 = %+v, 실행 비용 = %d", steps, runCost)
	}
}

// 멈춤 표시는 JSON의 result 안에서 읽는다.
func TestRun_BlockedMarkerInsideJSONResult(t *testing.T) {
	t.Parallel()
	d, _ := setup(t, ready("T-1"))
	db := costJournal(t, &d)
	d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
		return `{"result":"살펴봤습니다.\nFACTORY_BLOCKED: 완료 조건이 서로 어긋남","total_cost_usd":0.01,"num_turns":1}`, nil
	})
	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeBlocked || res.Detail != "에이전트가 요구사항을 충족할 수 없다고 알렸습니다: 완료 조건이 서로 어긋남" {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if steps, runCost := usages(t, db); len(steps) != 1 || runCost != 10000 {
		t.Errorf("단계 = %+v, 실행 비용 = %d", steps, runCost)
	}
}
