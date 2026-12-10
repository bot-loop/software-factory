package journal

import (
	"path/filepath"
	"testing"
	"time"
)

func TestStepWith_RecordsModelAndPrompt(t *testing.T) {
	j, err := Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	run, err := j.Start("T-1", "x", false, time.UnixMilli(1))
	if err != nil {
		t.Fatal(err)
	}
	u := Usage{CostMicros: 10, Turns: 2, Model: "claude-sonnet-4-5", PromptSHA: "ab"}
	if err := j.StepWith(run, 1, StepAgent, true, "", time.UnixMilli(1), time.UnixMilli(2), u); err != nil {
		t.Fatal(err)
	}
	if err := j.StepUsage(run, 1, StepReview, true, "", time.UnixMilli(2), time.UnixMilli(3), 5, 1); err != nil {
		t.Fatal(err)
	}
	if err := j.BaseSHA(run, "0123abc"); err != nil {
		t.Fatal(err)
	}
	var got Usage
	if err := j.db.QueryRow(`SELECT cost_micros, turns, model, prompt_sha FROM steps WHERE name = ?`, StepAgent).
		Scan(&got.CostMicros, &got.Turns, &got.Model, &got.PromptSHA); err != nil || got != u {
		t.Errorf("단계 = %+v, 오류 = %v", got, err)
	}
	var model, sha, base string
	if err := j.db.QueryRow(`SELECT model, prompt_sha FROM steps WHERE name = ?`, StepReview).Scan(&model, &sha); err != nil || model != "" || sha != "" {
		t.Errorf("StepUsage 단계 = %q %q, 오류 = %v", model, sha, err)
	}
	if err := j.db.QueryRow(`SELECT base_sha FROM runs WHERE id = ?`, run).Scan(&base); err != nil || base != "0123abc" {
		t.Errorf("base = %q, 오류 = %v", base, err)
	}
}

func TestOpen_AddsProvenanceColumnsToOlderJournal(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	for _, q := range []string{`ALTER TABLE steps DROP COLUMN model`, `ALTER TABLE steps DROP COLUMN prompt_sha`, `ALTER TABLE runs DROP COLUMN base_sha`} {
		if _, err := j.db.Exec(q); err != nil {
			t.Fatal(err)
		}
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
	if j, err = Open(path); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	run, err := j.Start("T-1", "x", false, time.UnixMilli(1))
	if err == nil {
		err = j.StepWith(run, 1, StepAgent, true, "", time.UnixMilli(1), time.UnixMilli(2), Usage{Model: "m", PromptSHA: "s"})
	}
	if err == nil {
		err = j.BaseSHA(run, "abc")
	}
	if err != nil {
		t.Errorf("옛 저널에 적지 못함: %v", err)
	}
}
