package journal

import (
	"fmt"
	"path/filepath"
	"reflect"
	"testing"
	"time"

	"software-factory/internal/core"
)

func TestStats_CountsCauses(t *testing.T) {
	j, err := Open(filepath.Join(t.TempDir(), "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	for i, r := range []struct {
		outcome, cause string
		at             int64
	}{
		{core.OutcomeEscalated, core.CauseVerifyExhausted, 1000},
		{core.OutcomeEscalated, core.CauseProtected, 1000},
		{core.OutcomeEscalated, core.CauseVerifyExhausted, 1000},
		{core.OutcomeFailed, core.CauseAgentError, 1000},
		{core.OutcomePublished, "", 1000},
		{core.OutcomeEscalated, core.CauseTimeout, 10}, // 기간 밖
	} {
		run, err := j.Start(fmt.Sprintf("T-%d", i), "x", false, time.UnixMilli(r.at))
		if err == nil {
			err = j.FinishCause(run, r.outcome, r.cause, 1, "", "", time.UnixMilli(r.at+int64(i)))
		}
		if err != nil {
			t.Fatal(err)
		}
	}
	if _, err := j.Start("T-9", "x", false, time.UnixMilli(1000)); err != nil { // 닫히지 않은 실행
		t.Fatal(err)
	}
	st, err := j.Stats(time.UnixMilli(1000))
	if err != nil {
		t.Fatal(err)
	}
	want := []CauseStat{{core.CauseVerifyExhausted, 2}, {core.CauseAgentError, 1}, {core.CauseProtected, 1}}
	if !reflect.DeepEqual(st.Causes, want) {
		t.Errorf("원인 = %+v, 기대 %+v", st.Causes, want)
	}
	d, err := j.Digest(time.UnixMilli(1000))
	if err != nil || len(d.Handed) != 4 || d.Handed[0].Cause != core.CauseVerifyExhausted || d.Handed[3].Cause != core.CauseAgentError {
		t.Errorf("요약의 넘어감 = %+v, 오류 = %v", d.Handed, err)
	}
}

func TestOpen_AddsCauseColumnToOlderJournal(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := j.db.Exec(`ALTER TABLE runs DROP COLUMN cause`); err != nil {
		t.Fatal(err)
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
		err = j.FinishCause(run, core.OutcomeEscalated, core.CauseTimeout, 1, "", "", time.UnixMilli(2))
	}
	if err != nil {
		t.Errorf("옛 저널에 원인을 적지 못함: %v", err)
	}
}
