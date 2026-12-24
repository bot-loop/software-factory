package pipeline

import (
	"context"
	"database/sql"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/core"
	"software-factory/internal/journal"
)

type findingRow struct{ step, key, text string }

func findingRows(t *testing.T, db *sql.DB) []findingRow {
	t.Helper()
	rows, err := db.Query(`SELECT step, key, text FROM findings ORDER BY id`)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = rows.Close() }()
	var out []findingRow
	for rows.Next() {
		var r findingRow
		if err := rows.Scan(&r.step, &r.key, &r.text); err != nil {
			t.Fatal(err)
		}
		out = append(out, r)
	}
	if err := rows.Err(); err != nil {
		t.Fatal(err)
	}
	return out
}

// 두 리뷰어의 지적에 인용된 비밀값은 저널 findings 표, 지문 짓기 지시, 실행 기록에 남지 않는다.
// 지문이 비밀값이면 빈 지문으로 적고, 비밀값이 없는 지적과 지문은 그대로 적는다.
func TestRun_RedactsSecretsInFindings(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	db := costJournal(t, &d)
	const multiline = "fake-first-line\nfake-second-line"
	d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret, "OTHER": multiline}
	d.Agent = writer(f, "ok\n", "ok ok\n", "ok ok ok\n")
	answers := func(list ...string) core.Agent {
		return core.AgentFunc(func(context.Context, string, string) (string, error) {
			answer := list[0]
			list = list[1:]
			return answer, nil
		})
	}
	d.Reviewer = answers(changesJSON(t, "토큰 "+fakeSecret+"이 로그에 찍힘", "끝에 줄바꿈"), approveJSON, approveJSON)
	d.SecondReviewer = answers(changesJSON(t, "키 "+multiline+"이 주석에 있음"), approveJSON)
	var asked []string
	named := []string{`{"keys":["secret-in-log","missing-newline"]}`, `{"keys":["` + fakeSecret + `"]}`}
	d.Keyer = core.AgentFunc(func(_ context.Context, _, prompt string) (string, error) {
		asked = append(asked, prompt)
		return named[len(asked)-1], nil
	})

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	want := []findingRow{
		{journal.StepReview, "secret-in-log", "토큰 ***이 로그에 찍힘"},
		{journal.StepReview, "missing-newline", "끝에 줄바꿈"},
		{journal.StepReview2, "", "키 ***이 주석에 있음"},
	}
	if got := findingRows(t, db); !slices.Equal(got, want) {
		t.Errorf("findings = %q, 기대 %q", got, want)
	}
	var notes []string
	for _, r := range f.records {
		notes = append(notes, r.Notes...)
	}
	recorded := strings.Join(notes, "\n")
	if !strings.Contains(recorded, "[secret-in-log] 토큰 ***이 로그에 찍힘") || strings.Contains(recorded, fakeSecret) {
		t.Errorf("실행 기록 = %s", recorded)
	}
	if len(asked) != 2 {
		t.Fatalf("지문 짓기 %d번, 기대 2번", len(asked))
	}
	for i, issue := range []string{"1. 토큰 ***이 로그에 찍힘\n2. 끝에 줄바꿈\n", "1. 키 ***이 주석에 있음\n"} {
		if !strings.Contains(asked[i], issue) || strings.Contains(asked[i], fakeSecret) || strings.Contains(asked[i], multiline) {
			t.Errorf("지문 짓기 지시 %d = %s", i+1, asked[i])
		}
	}
}
