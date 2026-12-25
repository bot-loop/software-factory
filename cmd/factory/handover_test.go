package main

import (
	"bytes"
	"database/sql"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"software-factory/internal/journal"
)

// handOver는 Rust의 journal adopt가 남기는 표시를 저널에 적는다.
func handOver(t *testing.T, dir, name string) {
	t.Helper()
	db, err := sql.Open("sqlite", filepath.Join(dir, name, ".factory", "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = db.Close() }()
	if _, err := db.Exec(`CREATE TABLE IF NOT EXISTS journal_parts (name TEXT PRIMARY KEY, version INTEGER NOT NULL);
		INSERT INTO journal_parts VALUES ('core', 1)`); err != nil {
		t.Fatal(err)
	}
}

// captureStderr는 f가 도는 동안 표준 오류에 쓴 글이다.
func captureStderr(t *testing.T, f func()) string {
	t.Helper()
	file, err := os.Create(filepath.Join(t.TempDir(), "stderr"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = file.Close() }()
	old := os.Stderr
	os.Stderr = file
	defer func() { os.Stderr = old }()
	f()
	raw, err := os.ReadFile(file.Name())
	if err != nil {
		t.Fatal(err)
	}
	return string(raw)
}

// oneRun은 닫힌 실행과 닫히지 않은 실행을 하나씩 넣는다. 닫히지 않은 실행은 poll이 이어 가려 하므로 저널에 썼는지가 드러난다.
func oneRun(t *testing.T) func(*journal.Journal) {
	return func(j *journal.Journal) {
		t.Helper()
		at := time.UnixMilli(1000)
		run, err := j.Start("T-1", "끝난 일감", false, at)
		if err == nil {
			err = j.Finish(run, "published", 1, "", "", at)
		}
		if err == nil {
			_, err = j.Start("T-2", "도는 일감", false, at)
		}
		if err != nil {
			t.Fatal(err)
		}
	}
}

// runRows는 저널의 실행을 닫힘과 결과까지 한 줄씩 읽은 것이다.
func runRows(t *testing.T, dir, name string) string {
	t.Helper()
	db, err := sql.Open("sqlite", filepath.Join(dir, name, ".factory", "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = db.Close() }()
	var rows string
	if err := db.QueryRow(`SELECT group_concat(id || '|' || task_id || '|' || COALESCE(ended_at, '-') || '|' || outcome, ';') FROM runs`).Scan(&rows); err != nil {
		t.Fatal(err)
	}
	return rows
}

// Rust factory가 넘겨받은 저널에는 Go가 쓰지 않는다. -C면 건너뛰고 나머지를 돌리며, -c면 오류다. 읽는 명령은 그대로 돈다.
func TestProjectRun_SkipsHandedOverJournal(t *testing.T) {
	config := "sandbox:\n  kind: host\n" + validRest
	dir := t.TempDir()
	seedProject(t, dir, "app-a", config, oneRun(t))
	seedProject(t, dir, "app-b", config, nil)
	handOver(t, dir, "app-a")
	const line = "건너뜀\tapp-a\tRust factory가 쓰는 저널\n"
	before := runRows(t, dir, "app-a")

	for _, args := range [][]string{{"run", "T-9"}, {"poll"}, {"scout"}, {"clean"}} {
		cfg := filepath.Join(dir, "app-a", "factory.yaml")
		var out bytes.Buffer
		var err error
		stderr := captureStderr(t, func() {
			err = projectRun(t.Context(), cfg, args, &out, "app-a: ", &heartbeats{}, openMode{folder: true})
		})
		if err != nil || stderr != line || out.Len() != 0 {
			t.Errorf("-C %v: 오류 = %v, 표준 오류 = %q, 출력 = %q", args, err, stderr, out.String())
		}
		stderr = captureStderr(t, func() { err = runProject(t.Context(), cfg, args, &out, "") })
		if err == nil || !strings.Contains(err.Error(), "Rust factory가 쓰는 저널") || stderr != "" {
			t.Errorf("-c %v: 오류 = %v, 표준 오류 = %q", args, err, stderr)
		}
	}

	// Rust factory가 도는 중이라 잠금을 쥐고 있어도 오류가 아니라 건너뜀이다.
	held, err := lock(filepath.Join(dir, "app-a", ".factory"))
	if err != nil {
		t.Fatal(err)
	}
	for _, jobs := range []string{"1", "2"} {
		stderr := captureStderr(t, func() { err = run(t.Context(), []string{"-C", dir, "-j", jobs, "clean"}) })
		if err != nil || stderr != line {
			t.Errorf("-j %s: 오류 = %v, 표준 오류 = %q", jobs, err, stderr)
		}
	}
	if err := held.Close(); err != nil {
		t.Fatal(err)
	}
	if got := runRows(t, dir, "app-a"); got != before {
		t.Errorf("넘긴 저널의 실행이 바뀜\n전: %s\n뒤: %s", before, got)
	}

	if err := os.Mkdir(filepath.Join(dir, "app-a", "tasks"), 0o755); err != nil {
		t.Fatal(err)
	}
	for cmd, want := range map[string]string{"list": "", "status": "도는 중 1\n  T-2\t", "stats": "published\t1\t"} {
		var out bytes.Buffer
		if err := runProject(t.Context(), filepath.Join(dir, "app-a", "factory.yaml"), []string{cmd}, &out, ""); err != nil {
			t.Errorf("%s: %v", cmd, err)
		}
		if !strings.Contains(out.String(), want) {
			t.Errorf("%s의 출력 = %q, %q가 들어 있어야 함", cmd, out.String(), want)
		}
	}
}

// 넘기지 않은 저널의 잠금 오류는 전과 같다.
func TestProjectRun_LockedJournalIsNotHandedOver(t *testing.T) {
	dir := t.TempDir()
	seedProject(t, dir, "app", "sandbox:\n  kind: host\n"+validRest, oneRun(t))
	held, err := lock(filepath.Join(dir, "app", ".factory"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = held.Close() }()
	err = projectRun(t.Context(), filepath.Join(dir, "app", "factory.yaml"), []string{"clean"}, &bytes.Buffer{}, "", &heartbeats{}, openMode{folder: true})
	if err == nil || !strings.Contains(err.Error(), "다른 factory가") {
		t.Errorf("오류 = %v", err)
	}
}

// 넘긴 프로젝트의 살아 있음 신호는 Rust factory가 보낸다. Go가 대신 성공을 보내면 Rust가 멈춘 것이 가려진다.
func TestHandedOverPollSendsNoHeartbeat(t *testing.T) {
	var pings atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { pings.Add(1) }))
	defer server.Close()
	t.Setenv("FACTORY_TEST_PING", server.URL)
	dir := t.TempDir()
	seedProject(t, dir, "app", "sandbox:\n  kind: host\nheartbeat:\n  url_env: FACTORY_TEST_PING\n"+validRest, oneRun(t))
	handOver(t, dir, "app")
	var folderErr, singleErr error
	captureStderr(t, func() {
		folderErr = run(t.Context(), []string{"-C", dir, "poll"})
		singleErr = run(t.Context(), []string{"-c", filepath.Join(dir, "app", "factory.yaml"), "poll"})
	})
	if folderErr != nil || singleErr == nil {
		t.Errorf("-C 오류 = %v, -c 오류 = %v", folderErr, singleErr)
	}
	if n := pings.Load(); n != 0 {
		t.Errorf("신호를 %d번 보냄", n)
	}
}
