package pipeline

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"strings"
	"testing"

	"software-factory/internal/agent"
	"software-factory/internal/core"
)

// secretRows는 저널의 runs.detail과 steps.detail 가운데 fakeSecret이 든 것이다.
func secretRows(t *testing.T, db *sql.DB) []string {
	t.Helper()
	var out []string
	for _, q := range []string{`SELECT 'runs: ' || detail FROM runs`, `SELECT 'steps ' || name || ': ' || detail FROM steps`} {
		rows, err := db.Query(q)
		if err != nil {
			t.Fatal(err)
		}
		for rows.Next() {
			var s string
			if err := rows.Scan(&s); err != nil {
				t.Fatal(err)
			}
			if strings.Contains(s, fakeSecret) {
				out = append(out, s)
			}
		}
		if err := rows.Close(); err != nil {
			t.Fatal(err)
		}
	}
	return out
}

// 저널에 적는 모든 사유(실행과 단계)와 결과의 사유에서 비밀값을 가린다.
func TestRun_RedactsSecretsInJournal(t *testing.T) {
	t.Parallel()
	cases := []struct {
		name    string
		prepare func(d *Deps, f *fakes)
		step    string // 가린 자리가 있어야 하는 단계
	}{
		{"에이전트 오류", func(d *Deps, f *fakes) {
			d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
				return "", errors.New("에이전트 명령이 코드 1로 끝났습니다: token=" + fakeSecret)
			})
		}, "agent"},
		{"사용량 한도", func(d *Deps, f *fakes) {
			d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
				return "", fmt.Errorf("에이전트: %w", &agent.LimitError{Line: "limit token=" + fakeSecret})
			})
		}, "agent"},
		{"검토 요청 열기 실패", func(d *Deps, f *fakes) {
			d.Agent = writer(f, "ok\n")
			f.openErr = errors.New("HTTP 401 token=" + fakeSecret)
		}, "open_cr"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			t.Parallel()
			d, f := setup(t, ready("T-1"))
			db := costJournal(t, &d)
			d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret}
			c.prepare(&d, f)

			res, _ := Run(context.Background(), d, "T-1")
			if strings.Contains(res.Detail, fakeSecret) {
				t.Errorf("결과 사유에 값이 남음: %q", res.Detail)
			}
			if rows := secretRows(t, db); len(rows) > 0 {
				t.Errorf("값이 남은 저널 사유: %q", rows)
			}
			var n int
			if err := db.QueryRow(`SELECT COUNT(*) FROM steps WHERE name = ? AND detail LIKE '%token=***%'`, c.step).Scan(&n); err != nil || n != 1 {
				t.Errorf("%s 단계에 가린 자리가 %d개, 오류 = %v", c.step, n, err)
			}
		})
	}
}
