package journal

import (
	"bytes"
	"database/sql"
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"
)

// Rust journal 크레이트와 함께 읽는 자료. UPDATE_JOURNAL_GOLDEN=1이면 이 테스트가 다시 쓴다. Rust로는 쓰지 않는다.
const (
	sharedDir = "../../testdata/journal"
	rustDDL   = "../../crates/journal/src/daemon.sql"
)

func readShared(t *testing.T, path string) string {
	t.Helper()
	b, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return string(b)
}

func matchGolden(t *testing.T, name string, got []byte) {
	t.Helper()
	path := filepath.Join(sharedDir, name)
	if os.Getenv("UPDATE_JOURNAL_GOLDEN") == "1" {
		if err := os.WriteFile(path, got, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	if want := readShared(t, path); string(got) != want {
		t.Errorf("%s가 지금의 Go와 다름. UPDATE_JOURNAL_GOLDEN=1로 다시 쓰고 cargo test -p journal을 돌릴 것\n지금:\n%s\n파일:\n%s", path, got, want)
	}
}

func openAt(t *testing.T, path string) *Journal {
	t.Helper()
	j, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = j.Close() })
	return j
}

func exec(t *testing.T, db *sql.DB, query string) {
	t.Helper()
	if _, err := db.Exec(query); err != nil {
		t.Fatal(err)
	}
}

// queryStrings은 글 한 열을 내는 질의의 결과다.
func queryStrings(t *testing.T, db *sql.DB, query string) []string {
	t.Helper()
	rows, err := db.Query(query)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = rows.Close() }()
	var out []string
	for rows.Next() {
		var s string
		if err := rows.Scan(&s); err != nil {
			t.Fatal(err)
		}
		out = append(out, s)
	}
	if err := rows.Err(); err != nil {
		t.Fatal(err)
	}
	return out
}

func TestSchema_MatchesSharedDump(t *testing.T) {
	j := openAt(t, filepath.Join(t.TempDir(), "journal.db"))
	ddl := queryStrings(t, j.db, `SELECT sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY rowid`)
	matchGolden(t, "go-schema.sql", []byte(strings.Join(ddl, ";\n")+";\n"))
}

func TestOpen_KeepsRustTables(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal.db")
	j := openAt(t, path)
	exec(t, j.db, readShared(t, rustDDL))
	exec(t, j.db, `INSERT INTO journal_parts VALUES ('daemon', 1);
		INSERT INTO daemon_samples VALUES (1, 1000, 900, 42, 5242880, '0.1.0');
		INSERT INTO hook_events VALUES (1, 1000, 's', 'PreToolUse', 'Edit', 'none', 3);`)
	const objects = `SELECT name || ' ' || COALESCE(sql, '') FROM sqlite_master ORDER BY name`
	const values = `SELECT name || version FROM journal_parts
		UNION ALL SELECT id || '|' || created_at || '|' || started_at || '|' || pid || '|' || rss_bytes || '|' || version FROM daemon_samples
		UNION ALL SELECT id || '|' || created_at || '|' || session_id || '|' || event || '|' || tool || '|' || decision || '|' || duration_ms FROM hook_events`
	wantObjects, wantValues := queryStrings(t, j.db, objects), queryStrings(t, j.db, values)
	if len(wantValues) != 3 {
		t.Fatalf("Rust 표의 줄 = %q, 3줄이어야 함", wantValues)
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}

	j = openAt(t, path)
	run, err := j.Start("T-1", "함께 쓰기", false, time.UnixMilli(1000))
	if err != nil {
		t.Fatal(err)
	}
	if err := j.Finish(run, "published", 1, "", "", time.UnixMilli(2000)); err != nil {
		t.Fatal(err)
	}
	if _, _, waiting, err := j.Board(); err != nil || len(waiting) != 1 {
		t.Errorf("Board waiting = %v, %v", waiting, err)
	}
	if got := queryStrings(t, j.db, objects); !reflect.DeepEqual(got, wantObjects) {
		t.Errorf("다시 연 뒤 표 정의가 바뀜\n%q\n%q", got, wantObjects)
	}
	if got := queryStrings(t, j.db, values); !reflect.DeepEqual(got, wantValues) {
		t.Errorf("다시 연 뒤 Rust 표의 줄이 바뀜\n%q\n%q", got, wantValues)
	}
}

func TestBoard_MatchesSharedGolden(t *testing.T) {
	j := openAt(t, filepath.Join(t.TempDir(), "journal.db"))
	exec(t, j.db, readShared(t, filepath.Join(sharedDir, "fixture.sql")))
	running, blocked, waiting, err := j.Board()
	if err != nil {
		t.Fatal(err)
	}
	type row struct {
		TaskID  string `json:"task_id"`
		Title   string `json:"title"`
		Outcome string `json:"outcome"`
		Cause   string `json:"cause"`
		URL     string `json:"url"`
		Since   int64  `json:"since"` // 유닉스 밀리초
	}
	rows := func(in []BoardRow) []row {
		out := []row{}
		for _, r := range in {
			out = append(out, row{r.TaskID, r.Title, r.Outcome, r.Cause, r.URL, r.Since.UnixMilli()})
		}
		return out
	}
	var b bytes.Buffer
	enc := json.NewEncoder(&b)
	enc.SetEscapeHTML(false)
	enc.SetIndent("", "  ")
	if err := enc.Encode(struct {
		Running []row `json:"running"`
		Blocked []row `json:"blocked"`
		Waiting []row `json:"waiting"`
	}{rows(running), rows(blocked), rows(waiting)}); err != nil {
		t.Fatal(err)
	}
	matchGolden(t, "board.json", b.Bytes())
}
