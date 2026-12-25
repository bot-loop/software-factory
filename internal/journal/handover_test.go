package journal

import (
	"path/filepath"
	"testing"
)

// core 줄이 있는 저널만 넘긴 저널이다. 데몬의 표만 있는 저널은 Go가 그대로 쓴다.
func TestJournal_HandedOver(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j := openAt(t, path)
	check := func(when string, want bool) {
		t.Helper()
		if got, err := j.HandedOver(); err != nil || got != want {
			t.Errorf("%s: HandedOver = %v, %v, 기대 %v", when, got, err, want)
		}
	}
	check("Go만 쓰던 저널", false)
	exec(t, j.db, readShared(t, rustDDL))
	check("빈 journal_parts", false)
	exec(t, j.db, `INSERT INTO journal_parts VALUES ('daemon', 1)`)
	check("데몬의 줄만", false)
	exec(t, j.db, `INSERT INTO journal_parts VALUES ('core', 1)`)
	check("core 줄", true)

	// Go가 다시 열어도 넘긴 표시는 그대로다. 모르는 버전도 넘긴 것이다.
	exec(t, j.db, `UPDATE journal_parts SET version = 2 WHERE name = 'core'`)
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
	j = openAt(t, path)
	check("다시 연 뒤", true)
	exec(t, j.db, `DELETE FROM journal_parts WHERE name = 'core'`)
	check("돌려받은 뒤", false)
}

// 저널을 읽지 못하면 넘기지 않은 것으로 치지 않고 오류를 낸다.
func TestJournal_HandedOverReportsErrors(t *testing.T) {
	j := openAt(t, filepath.Join(t.TempDir(), "journal.db"))
	exec(t, j.db, `CREATE TABLE journal_parts (part TEXT)`)
	if got, err := j.HandedOver(); err == nil {
		t.Errorf("HandedOver = %v, 오류가 있어야 함", got)
	}
}
