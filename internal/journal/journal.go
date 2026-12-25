// Package journal은 실행과 단계를 SQLite 파일에 남긴다.
// 도중에 멈춘 실행을 이어 가는 근거이자, 무엇을 언제 했는지의 기록이다.
package journal

import (
	"database/sql"
	"errors"
	"fmt"
	"time"

	_ "modernc.org/sqlite" // database/sql에 sqlite 드라이버 등록

	"software-factory/internal/core"
)

// 단계 이름.
const (
	StepAccept        = "accept"
	StepSetup         = "setup"
	StepBaseline      = "baseline" // 에이전트를 부르기 전 base 그대로 돌린 검증. ok면 통과
	StepAgent         = "agent"
	StepVerify        = "verify"
	StepVerifyRerun   = "verify_rerun" // 검증이 실패해 같은 시도에서 한 번 더 돌린 것. ok면 다시 돌려 통과
	StepReview        = "review"
	StepReview2       = "review2"       // 첫 리뷰어가 승인한 시도를 완료 조건 밖의 결함만 보는 지시로 다시 리뷰한 것
	StepKeys          = "keys"          // 리뷰가 반려한 지적마다 근본 원인 지문을 지은 것. 리뷰 판정과 따로 부른다. ok면 지문을 하나라도 읽음
	StepRepro         = "repro"         // 결함 일감에서 바뀐 테스트가 고치기 전 코드에서 실패하는지. ok면 실패함(재현됨)
	StepRequireTests  = "require_tests" // 테스트가 따라야 하는 경로를 바꾼 시도에 바뀐 테스트 파일이 있는지. ok면 있거나 그 경로를 바꾸지 않음
	StepPush          = "push"          // Detail은 검토 요청 본문
	StepOpenCR        = "open_cr"
	StepComment       = "comment"
	StepSetReview     = "set_review"
	StepSpecCheck     = "spec_check"     // 구현 전 명세 검사. 시도 번호 0. ok면 질문이 없고 Detail은 질문 목록
	StepTimeoutVerify = "timeout_verify" // 시간 상한을 넘긴 실행의 작업 폴더를 검증만 한 것. ok면 통과
)

const schema = `
CREATE TABLE IF NOT EXISTS runs (
	id          INTEGER PRIMARY KEY,
	task_id     TEXT    NOT NULL,
	title       TEXT    NOT NULL,
	started_at  INTEGER NOT NULL,
	ended_at    INTEGER,
	outcome     TEXT    NOT NULL DEFAULT '',
	attempts    INTEGER NOT NULL DEFAULT 0,
	url         TEXT    NOT NULL DEFAULT '',
	detail      TEXT    NOT NULL DEFAULT '',
	bug         INTEGER NOT NULL DEFAULT 0,
	settled     TEXT    NOT NULL DEFAULT '',
	reminded_at INTEGER NOT NULL DEFAULT 0,
	settled_at  INTEGER NOT NULL DEFAULT 0,
	cost_micros INTEGER NOT NULL DEFAULT 0,
	pushed_sha  TEXT    NOT NULL DEFAULT '',
	merged_head TEXT    NOT NULL DEFAULT '',
	cause       TEXT    NOT NULL DEFAULT '',
	base_sha    TEXT    NOT NULL DEFAULT '',
	ci_sha      TEXT    NOT NULL DEFAULT '',
	merge_sha   TEXT    NOT NULL DEFAULT '',
	reverted_at INTEGER NOT NULL DEFAULT 0,
	merged_at   INTEGER NOT NULL DEFAULT 0,
	factory_version TEXT NOT NULL DEFAULT '',
	agent_version   TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS steps (
	id         INTEGER PRIMARY KEY,
	run_id     INTEGER NOT NULL REFERENCES runs(id),
	attempt    INTEGER NOT NULL,
	name       TEXT    NOT NULL,
	ok         INTEGER NOT NULL,
	detail     TEXT    NOT NULL,
	started_at INTEGER NOT NULL,
	ended_at   INTEGER NOT NULL,
	cost_micros INTEGER NOT NULL DEFAULT 0,
	turns       INTEGER NOT NULL DEFAULT 0,
	model       TEXT    NOT NULL DEFAULT '',
	prompt_sha  TEXT    NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS steps_run ON steps(run_id, name);
CREATE TABLE IF NOT EXISTS context_pages (
	id         INTEGER PRIMARY KEY,
	run_id     INTEGER NOT NULL REFERENCES runs(id),
	page       TEXT    NOT NULL,
	dropped    INTEGER NOT NULL DEFAULT 0,
	started_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS context_pages_run ON context_pages(run_id);
CREATE TABLE IF NOT EXISTS findings (
	id         INTEGER PRIMARY KEY,
	run_id     INTEGER NOT NULL REFERENCES runs(id),
	attempt    INTEGER NOT NULL,
	step       TEXT    NOT NULL,
	key        TEXT    NOT NULL DEFAULT '',
	text       TEXT    NOT NULL,
	created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS findings_key ON findings(key, run_id);
CREATE TABLE IF NOT EXISTS checks (
	name       TEXT    PRIMARY KEY,
	task_id    TEXT    NOT NULL,
	created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS shadow_merges (
	run_id      INTEGER PRIMARY KEY REFERENCES runs(id),
	risk        TEXT    NOT NULL,
	would_merge INTEGER NOT NULL,
	reason      TEXT    NOT NULL DEFAULT '',
	created_at  INTEGER NOT NULL
);
`

// Journal은 열린 저널 파일이다.
type Journal struct {
	db *sql.DB
}

// Open은 저널 파일을 열고 없으면 만든다.
func Open(path string) (*Journal, error) {
	db, err := sql.Open("sqlite", "file:"+path+"?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)")
	if err != nil {
		return nil, err
	}
	db.SetMaxOpenConns(1)
	if _, err := db.Exec(schema); err != nil {
		return nil, errors.Join(fmt.Errorf("저널 %s 준비: %w", path, err), db.Close())
	}
	for _, c := range []struct{ table, column, decl string }{
		{"runs", "bug", "INTEGER NOT NULL DEFAULT 0"}, {"runs", "settled", "TEXT NOT NULL DEFAULT ''"},
		{"runs", "reminded_at", "INTEGER NOT NULL DEFAULT 0"}, {"runs", "settled_at", "INTEGER NOT NULL DEFAULT 0"},
		{"runs", "cost_micros", "INTEGER NOT NULL DEFAULT 0"},
		{"runs", "pushed_sha", "TEXT NOT NULL DEFAULT ''"}, {"runs", "merged_head", "TEXT NOT NULL DEFAULT ''"},
		{"runs", "cause", "TEXT NOT NULL DEFAULT ''"}, {"runs", "base_sha", "TEXT NOT NULL DEFAULT ''"},
		{"runs", "ci_sha", "TEXT NOT NULL DEFAULT ''"},
		{"runs", "merge_sha", "TEXT NOT NULL DEFAULT ''"}, {"runs", "reverted_at", "INTEGER NOT NULL DEFAULT 0"},
		{"runs", "merged_at", "INTEGER NOT NULL DEFAULT 0"},
		{"runs", "factory_version", "TEXT NOT NULL DEFAULT ''"}, {"runs", "agent_version", "TEXT NOT NULL DEFAULT ''"},
		{"steps", "cost_micros", "INTEGER NOT NULL DEFAULT 0"}, {"steps", "turns", "INTEGER NOT NULL DEFAULT 0"},
		{"steps", "model", "TEXT NOT NULL DEFAULT ''"}, {"steps", "prompt_sha", "TEXT NOT NULL DEFAULT ''"},
		{"context_pages", "started_at", "INTEGER NOT NULL DEFAULT 0"},
	} {
		if err := addColumn(db, c.table, c.column, c.decl); err != nil {
			return nil, errors.Join(fmt.Errorf("저널 %s 준비: %w", path, err), db.Close())
		}
	}
	return &Journal{db: db}, nil
}

// addColumn은 예전에 만든 저널에 없는 열을 더한다.
func addColumn(db *sql.DB, table, column, decl string) error {
	var n int
	if err := db.QueryRow(`SELECT COUNT(*) FROM pragma_table_info(?) WHERE name = ?`, table, column).Scan(&n); err != nil || n > 0 {
		return err
	}
	_, err := db.Exec(fmt.Sprintf("ALTER TABLE %s ADD COLUMN %s %s", table, column, decl))
	return err
}

func (j *Journal) Close() error { return j.db.Close() }

// HandedOver는 이 저널의 실행 표를 Rust factory가 넘겨받았는지다(journal_parts의 core 줄, SPEC.md §3). 참이면 Go는 읽기만 한다.
func (j *Journal) HandedOver() (bool, error) {
	var parts int
	if err := j.db.QueryRow(`SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'journal_parts'`).Scan(&parts); err != nil || parts == 0 {
		return false, err
	}
	var core int
	err := j.db.QueryRow(`SELECT COUNT(*) FROM journal_parts WHERE name = 'core'`).Scan(&core)
	return core > 0, err
}

// Run은 실행 한 번이다. 끝나지 않았으면 Outcome이 비어 있다.
type Run struct {
	ID     int64
	TaskID string
	Title  string
}

// Step은 실행 안의 단계 하나다.
type Step struct {
	Attempt int
	Detail  string
}

// Start는 새 실행을 연다. bug는 결함을 고치는 일감인지다.
func (j *Journal) Start(taskID, title string, bug bool, at time.Time) (int64, error) {
	res, err := j.db.Exec(`INSERT INTO runs (task_id, title, bug, started_at) VALUES (?, ?, ?, ?)`, taskID, title, bug, at.UnixMilli())
	if err != nil {
		return 0, err
	}
	return res.LastInsertId()
}

// Step은 끝난 단계를 적는다.
func (j *Journal) Step(run int64, attempt int, name string, ok bool, detail string, started, ended time.Time) error {
	return j.StepUsage(run, attempt, name, ok, detail, started, ended, 0, 0)
}

// StepUsage는 에이전트가 쓴 비용(미국 달러 × 1,000,000)과 턴 수까지 함께 단계를 적는다. 모르면 0이다.
func (j *Journal) StepUsage(run int64, attempt int, name string, ok bool, detail string, started, ended time.Time, costMicros int64, turns int) error {
	return j.StepWith(run, attempt, name, ok, detail, started, ended, Usage{CostMicros: costMicros, Turns: turns})
}

// Usage는 에이전트 단계에 함께 적는 것이다. CostMicros는 미국 달러 × 1,000,000, Model은 에이전트가 알린 모델 이름,
// PromptSHA는 지시 글의 SHA-256 16진수다. 모르면 0이나 빈 값이다.
type Usage struct {
	CostMicros int64
	Turns      int
	Model      string
	PromptSHA  string
}

// StepWith는 에이전트 단계를 비용, 턴 수, 모델, 지시 해시와 함께 적는다.
func (j *Journal) StepWith(run int64, attempt int, name string, ok bool, detail string, started, ended time.Time, u Usage) error {
	_, err := j.db.Exec(`INSERT INTO steps (run_id, attempt, name, ok, detail, started_at, ended_at, cost_micros, turns, model, prompt_sha)
		VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
		run, attempt, name, ok, detail, started.UnixMilli(), ended.UnixMilli(), u.CostMicros, u.Turns, u.Model, u.PromptSHA)
	return err
}

// Finish는 원인 없이 실행을 닫는다 (올라간 실행, 이어 가기가 닫은 실행).
func (j *Journal) Finish(run int64, outcome string, attempts int, url, detail string, at time.Time) error {
	return j.FinishCause(run, outcome, "", attempts, url, detail, at)
}

// FinishCause는 실행을 닫고 멈춘 원인(core.Cause…)을 적는다. 실행의 비용은 그 단계들의 비용 합이다.
func (j *Journal) FinishCause(run int64, outcome, cause string, attempts int, url, detail string, at time.Time) error {
	_, err := j.db.Exec(`UPDATE runs SET ended_at = ?, outcome = ?, cause = ?, attempts = ?, url = ?, detail = ?,
		cost_micros = (SELECT COALESCE(SUM(cost_micros), 0) FROM steps WHERE run_id = ?7) WHERE id = ?7`,
		at.UnixMilli(), outcome, cause, attempts, url, detail, run)
	return err
}

// RunCost는 실행의 단계들에 적힌 비용 합이다(미국 달러 × 1,000,000).
func (j *Journal) RunCost(run int64) (int64, error) {
	var n int64
	err := j.db.QueryRow(`SELECT COALESCE(SUM(cost_micros), 0) FROM steps WHERE run_id = ?`, run).Scan(&n)
	return n, err
}

// StartedSince는 since 뒤에(같은 때 포함) 시작한 실행의 수다. 이어 가기는 실행을 새로 열지 않으므로 세지 않는다.
func (j *Journal) StartedSince(since time.Time) (int, error) {
	var n int
	err := j.db.QueryRow(`SELECT COUNT(*) FROM runs WHERE started_at >= ?`, since.UnixMilli()).Scan(&n)
	return n, err
}

// ContextPages는 실행의 구현 지시에 넣은 문맥 페이지(used)와 상한 때문에 뺀 페이지(dropped)를 한 줄씩 적는다.
// 이름은 문맥 폴더 기준 상대 경로다. 위키가 쓰이지 않는 규범을 찾고 ontology가 페이지별로 셀 때 읽는다.
// 행마다 그 실행의 시작 시각(runs.started_at)을 함께 적어 실행 표를 거치지 않고 기간으로 거를 수 있게 한다.
func (j *Journal) ContextPages(run int64, used, dropped []string) (err error) {
	if len(used)+len(dropped) == 0 {
		return nil
	}
	tx, err := j.db.Begin()
	if err != nil {
		return err
	}
	defer func() {
		if err != nil {
			err = errors.Join(err, tx.Rollback())
		}
	}()
	for flag, pages := range map[bool][]string{false: used, true: dropped} {
		for _, page := range pages {
			res, err := tx.Exec(`INSERT INTO context_pages (run_id, page, dropped, started_at)
				SELECT ?1, ?2, ?3, started_at FROM runs WHERE id = ?1`, run, page, flag)
			if err != nil {
				return err
			}
			n, err := res.RowsAffected()
			if err != nil {
				return err
			}
			if n == 0 {
				return fmt.Errorf("문맥 페이지 %s: 실행 %d이 저널에 없음", page, run)
			}
		}
	}
	return tx.Commit()
}

// Findings는 리뷰 한 번이 낸 고칠 점을 지문과 함께 적는다. keys는 texts와 같은 길이이고 지문을 읽지 못한 자리는 빈 값이다.
// 같은 지문이 다른 실행에서 되풀이되는지는 이 표를 실행 번호로 묶어 센다.
func (j *Journal) Findings(run int64, attempt int, step string, keys, texts []string, at time.Time) (err error) {
	if len(keys) != len(texts) {
		return fmt.Errorf("리뷰 지적 %d개에 지문 %d개", len(texts), len(keys))
	}
	tx, err := j.db.Begin()
	if err != nil {
		return err
	}
	defer func() {
		if err != nil {
			err = errors.Join(err, tx.Rollback())
		}
	}()
	for i, text := range texts {
		if _, err := tx.Exec(`INSERT INTO findings (run_id, attempt, step, key, text, created_at) VALUES (?, ?, ?, ?, ?, ?)`,
			run, attempt, step, keys[i], text, at.UnixMilli()); err != nil {
			return err
		}
	}
	return tx.Commit()
}

// FindingKeys는 최근에 쓴 지문을 새것부터 n개까지 겹치지 않게 돌려준다. 리뷰 지시에 넣어 같은 원인에 같은 지문을 쓰게 한다.
func (j *Journal) FindingKeys(n int) ([]string, error) {
	rows, err := j.db.Query(`SELECT key FROM findings WHERE key != '' GROUP BY key ORDER BY MAX(id) DESC LIMIT ?`, n)
	if err != nil {
		return nil, err
	}
	defer func() { _ = rows.Close() }()
	var keys []string
	for rows.Next() {
		var k string
		if err := rows.Scan(&k); err != nil {
			return nil, err
		}
		keys = append(keys, k)
	}
	return keys, rows.Err()
}

// RecordCheck는 점검이 실패해 일감을 만들었음을 적는다. 같은 점검의 앞선 기록은 덮어쓴다.
func (j *Journal) RecordCheck(name, taskID string, at time.Time) error {
	_, err := j.db.Exec(`INSERT INTO checks (name, task_id, created_at) VALUES (?, ?, ?)
		ON CONFLICT(name) DO UPDATE SET task_id = excluded.task_id, created_at = excluded.created_at`, name, taskID, at.UnixMilli())
	return err
}

// CheckTask는 그 점검으로 마지막에 만든 일감과 만든 때다. 없으면 ok가 false다.
func (j *Journal) CheckTask(name string) (taskID string, at time.Time, ok bool, err error) {
	var ms int64
	err = j.db.QueryRow(`SELECT task_id, created_at FROM checks WHERE name = ?`, name).Scan(&taskID, &ms)
	if errors.Is(err, sql.ErrNoRows) {
		return "", time.Time{}, false, nil
	}
	return taskID, time.UnixMilli(ms), err == nil, err
}

// ShadowMerge는 실행의 「자동 병합했다면」 판정을 적는다. 같은 실행에 다시 적으면 나중 값으로 바꾼다.
func (j *Journal) ShadowMerge(run int64, risk string, merge bool, reason string, at time.Time) error {
	_, err := j.db.Exec(`INSERT OR REPLACE INTO shadow_merges (run_id, risk, would_merge, reason, created_at) VALUES (?, ?, ?, ?, ?)`,
		run, risk, merge, reason, at.UnixMilli())
	return err
}

// SpecBlocks는 그 일감에서 명세 검사가 질문을 내 question으로 멈춘 실행의 수다.
func (j *Journal) SpecBlocks(taskID string) (int, error) {
	var n int
	err := j.db.QueryRow(`SELECT COUNT(DISTINCT r.id) FROM runs r JOIN steps s ON s.run_id = r.id
		WHERE r.task_id = ? AND r.cause = ? AND s.name = ? AND s.ok = 0`, taskID, core.CauseQuestion, StepSpecCheck).Scan(&n)
	return n, err
}

// Unfinished는 닫히지 않은 실행을 오래된 순으로 돌려준다.
func (j *Journal) Unfinished() ([]Run, error) {
	rows, err := j.db.Query(`SELECT id, task_id, title FROM runs WHERE ended_at IS NULL ORDER BY id`)
	if err != nil {
		return nil, err
	}
	defer func() { _ = rows.Close() }()
	var out []Run
	for rows.Next() {
		var r Run
		if err := rows.Scan(&r.ID, &r.TaskID, &r.Title); err != nil {
			return nil, err
		}
		out = append(out, r)
	}
	return out, rows.Err()
}

// Unsettled는 검토 요청을 올렸고 그 결말을 아직 적지 않은 일감의 ID다.
func (j *Journal) Unsettled() ([]string, error) {
	rows, err := j.db.Query(`SELECT DISTINCT task_id FROM runs WHERE outcome = ? AND settled = '' ORDER BY task_id`, core.OutcomePublished)
	if err != nil {
		return nil, err
	}
	defer func() { _ = rows.Close() }()
	var out []string
	for rows.Next() {
		var id string
		if err := rows.Scan(&id); err != nil {
			return nil, err
		}
		out = append(out, id)
	}
	return out, rows.Err()
}

// SettledTasks는 저널에 있는 일감마다 결말이 났는지다: 마지막 실행이 닫혔고 올라갔으며 그 검토 요청의 결말(병합, 닫힘)을 적었으면 참.
func (j *Journal) SettledTasks() (map[string]bool, error) {
	rows, err := j.db.Query(`SELECT task_id, ended_at IS NOT NULL AND outcome = ? AND settled != '' FROM runs r
		WHERE id = (SELECT MAX(id) FROM runs WHERE task_id = r.task_id)`, core.OutcomePublished)
	if err != nil {
		return nil, err
	}
	defer func() { _ = rows.Close() }()
	out := map[string]bool{}
	for rows.Next() {
		var id string
		var settled bool
		if err := rows.Scan(&id, &settled); err != nil {
			return nil, err
		}
		out[id] = settled
	}
	return out, rows.Err()
}

// Versions는 실행을 돌린 팩토리 바이너리의 버전과 에이전트 명령의 버전을 적는다(runs.factory_version, runs.agent_version).
func (j *Journal) Versions(run int64, factory, agent string) error {
	_, err := j.db.Exec(`UPDATE runs SET factory_version = ?, agent_version = ? WHERE id = ?`, factory, agent, run)
	return err
}

// BaseSHA는 실행의 작업 폴더를 만든 base 커밋을 적는다(runs.base_sha).
func (j *Journal) BaseSHA(run int64, sha string) error {
	_, err := j.db.Exec(`UPDATE runs SET base_sha = ? WHERE id = ?`, sha, run)
	return err
}

// CIRework는 실행이 실패한 check를 고치려고 연 재작업이고 그 check가 돈 head 커밋이 sha라고 적는다(runs.ci_sha).
func (j *Journal) CIRework(run int64, sha string) error {
	_, err := j.db.Exec(`UPDATE runs SET ci_sha = ? WHERE id = ?`, sha, run)
	return err
}

// CIReworks는 그 일감에서 head 커밋 sha의 check 실패로 연 재작업이 있는지(handled)와 CI 재작업 수(total)다.
// 도중에 멈춘 실행(interrupted)은 세지 않는다. 처음부터 다시 하기 때문이다.
func (j *Journal) CIReworks(taskID, sha string) (handled bool, total int, err error) {
	err = j.db.QueryRow(`SELECT COALESCE(SUM(ci_sha = ?), 0) > 0, COUNT(*) FROM runs
		WHERE task_id = ? AND ci_sha != '' AND outcome != ?`, sha, taskID, core.OutcomeInterrupted).Scan(&handled, &total)
	return handled, total, err
}

// MergeSHA는 그 일감을 마지막으로 올린 실행에 병합 커밋의 SHA와 병합한 때를 적는다(runs.merge_sha, runs.merged_at).
// 병합한 때를 모르면 0으로 적는다.
func (j *Journal) MergeSHA(taskID, sha string, mergedAt time.Time) error {
	at := int64(0)
	if !mergedAt.IsZero() {
		at = mergedAt.UnixMilli()
	}
	_, err := j.db.Exec(`UPDATE runs SET merge_sha = ?1, merged_at = ?4
		WHERE id = (SELECT MAX(id) FROM runs WHERE task_id = ?2 AND outcome = ?3)`, sha, taskID, core.OutcomePublished, at)
	return err
}

// Watch는 병합 뒤 되돌려졌는지 지켜보는 실행이다. Settled는 병합을 확인한 때, MergedAt은 병합한 때다(모르면 영값).
type Watch struct {
	Run                          int64
	TaskID, Title, URL, MergeSHA string
	Settled, MergedAt            time.Time
}

// Watched는 병합 커밋을 알고 아직 되돌려지지 않았고 since나 그 뒤에 병합을 확인한 실행이다.
func (j *Journal) Watched(since time.Time) ([]Watch, error) {
	return j.watches(`merge_sha != '' AND reverted_at = 0 AND settled_at >= ?`, since.UnixMilli())
}

// MergeUnknown은 since나 그 뒤에 병합을 확인했는데 병합 커밋을 모르는 일감별 마지막으로 올린 실행이다.
// 병합 커밋을 묻다가 실패한 실행을 다음에 다시 묻는 데 쓴다.
func (j *Journal) MergeUnknown(since time.Time) ([]Watch, error) {
	return j.watches(`merge_sha = '' AND settled = ? AND settled_at >= ?
		AND id = (SELECT MAX(id) FROM runs r WHERE r.task_id = runs.task_id AND r.outcome = ?)`,
		core.ReviewMerged, since.UnixMilli(), core.OutcomePublished)
}

func (j *Journal) watches(where string, args ...any) ([]Watch, error) {
	rows, err := j.db.Query(`SELECT id, task_id, title, url, merge_sha, settled_at, merged_at FROM runs
		WHERE `+where+` ORDER BY id`, args...)
	if err != nil {
		return nil, err
	}
	defer func() { _ = rows.Close() }()
	var out []Watch
	for rows.Next() {
		var w Watch
		var settled, merged int64
		if err := rows.Scan(&w.Run, &w.TaskID, &w.Title, &w.URL, &w.MergeSHA, &settled, &merged); err != nil {
			return nil, err
		}
		w.Settled = time.UnixMilli(settled)
		if merged > 0 {
			w.MergedAt = time.UnixMilli(merged)
		}
		out = append(out, w)
	}
	return out, rows.Err()
}

// Reverted는 실행의 병합 커밋이 base에서 되돌려진 것을 확인한 때를 적는다(runs.reverted_at).
func (j *Journal) Reverted(run int64, at time.Time) error {
	_, err := j.db.Exec(`UPDATE runs SET reverted_at = ? WHERE id = ?`, at.UnixMilli(), run)
	return err
}

// Pushed는 실행이 올린 커밋의 SHA를 적는다.
func (j *Journal) Pushed(run int64, sha string) error {
	_, err := j.db.Exec(`UPDATE runs SET pushed_sha = ? WHERE id = ?`, sha, run)
	return err
}

// 병합 시점 head와 올린 커밋의 비교(runs.merged_head). 모르면 빈 값이다.
const (
	MergedHeadSame    = "same"
	MergedHeadChanged = "changed"
)

// Settle은 그 일감의 검토 요청이 어떻게 끝났는지와 그것을 확인한 때를 적는다.
// 재작업으로 여러 번 올린 실행은 같은 검토 요청이라 함께 적는다.
// 병합됐고 병합 시점 head를 알면 마지막으로 올린 실행의 SHA와 견줘 merged_head에 same이나 changed를 적는다.
// 앞서 올린 실행과 SHA를 모르는 실행은 빈 값으로 둔다.
func (j *Journal) Settle(taskID, result, head string, at time.Time) error {
	_, err := j.db.Exec(`UPDATE runs SET settled = ?1, settled_at = ?2,
		merged_head = CASE
			WHEN ?1 != ?5 OR ?6 = '' OR pushed_sha = '' OR id != (SELECT MAX(id) FROM runs WHERE task_id = ?3 AND outcome = ?4) THEN ''
			WHEN pushed_sha = ?6 THEN ?7 ELSE ?8 END
		WHERE task_id = ?3 AND outcome = ?4 AND settled = ''`,
		result, at.UnixMilli(), taskID, core.OutcomePublished, core.ReviewMerged, head, MergedHeadSame, MergedHeadChanged)
	return err
}

// Entry는 요약에 나오는 일감 하나와 그 근거인 실행이다.
type Entry struct {
	TaskID  string
	Title   string
	Outcome string
	URL     string
	Ended   time.Time // 그 실행이 끝난 때
	// MergedHead는 병합된 일감에서 병합 시점 head와 올린 커밋의 비교다(same, changed). 모르면 빈 값이다
	MergedHead string
	Cause      string    // 그 실행이 멈춘 원인. 올라간 실행과 이 열이 생기기 전의 실행은 빈 값이다
	Settled    time.Time // 결말(병합, 닫힘)을 확인한 때. 모르면 zero다
}

// Digest는 한 기간의 소식이다. 목록마다 일감은 한 번만 나온다.
type Digest struct {
	Published []Entry // since나 그 뒤에 시작한 실행이 올린 일감
	Handed    []Entry // since나 그 뒤에 시작한 마지막 실행이 사람이 봐야 하는 결과로 끝난 일감
	Waiting   []Entry // 올린 뒤 결말이 나지 않은 일감. 기간과 상관없이 지금 기다리는 것 전부다
	Merged    []Entry // since나 그 뒤에 병합이 확인된 일감
	Closed    []Entry // since나 그 뒤에 병합 없이 닫힌 것이 확인된 일감. 닫힌 뒤 다시 올린 일감은 Waiting에 나온다
}

// Digest는 since 뒤의 소식을 읽는다.
// 사람이 봐야 하는 결과는 일감이 in_progress로 남는 네 가지(escalated, blocked, failed, no_change)다.
// 그 뒤에 같은 일감의 실행이 다시 열렸으면 넘어간 것으로 세지 않는다.
// 병합과 닫힘은 확인한 때로 고른다. 그때를 적기 전의 저널에서 결말이 난 것은 나오지 않는다.
func (j *Journal) Digest(since time.Time) (Digest, error) {
	const lastPublished = `id = (SELECT MAX(id) FROM runs WHERE task_id = r.task_id AND outcome = ?1)`
	const settledSince = `outcome = ?1 AND settled = ?2 AND settled_at >= ?3 AND ` + lastPublished
	var d Digest
	from := since.UnixMilli()
	for _, q := range []struct {
		into  *[]Entry
		where string
		args  []any
	}{
		{&d.Published, `outcome = ?1 AND started_at >= ?2 AND ` + lastPublished, []any{core.OutcomePublished, from}},
		{&d.Handed, `outcome IN (?1, ?2, ?3, ?4) AND started_at >= ?5
			AND id = (SELECT MAX(id) FROM runs WHERE task_id = r.task_id AND outcome != ?6)`,
			[]any{core.OutcomeEscalated, core.OutcomeBlocked, core.OutcomeFailed, core.OutcomeNoChange, from, core.OutcomeInterrupted}},
		{&d.Waiting, `outcome = ?1 AND settled = '' AND ` + lastPublished, []any{core.OutcomePublished}},
		{&d.Merged, settledSince, []any{core.OutcomePublished, core.ReviewMerged, from}},
		{&d.Closed, settledSince, []any{core.OutcomePublished, core.ReviewClosed, from}},
	} {
		rows, err := j.db.Query(`SELECT task_id, title, outcome, url, ended_at, merged_head, cause, settled_at FROM runs r WHERE `+q.where+` ORDER BY id`, q.args...)
		if err != nil {
			return d, err
		}
		for rows.Next() {
			var e Entry
			var ended, settled int64
			if err := rows.Scan(&e.TaskID, &e.Title, &e.Outcome, &e.URL, &ended, &e.MergedHead, &e.Cause, &settled); err != nil {
				return d, errors.Join(err, rows.Close())
			}
			e.Ended = time.UnixMilli(ended)
			if settled > 0 {
				e.Settled = time.UnixMilli(settled)
			}
			*q.into = append(*q.into, e)
		}
		if err := errors.Join(rows.Err(), rows.Close()); err != nil {
			return d, err
		}
	}
	return d, nil
}

// Pending은 올린 뒤 결말이 나지 않아 검토를 기다리는 실행이다.
type Pending struct {
	Run       int64
	URL       string
	Published time.Time // 올린 때
	Reminded  time.Time // 검토를 기다린다고 마지막으로 알린 때. 알린 적이 없으면 zero다
}

// PendingReview는 그 일감을 마지막으로 올린 실행이 아직 검토를 기다리면 그 실행을 돌려준다.
// 올린 적이 없거나 그 검토 요청의 결말이 났으면 ok가 false다.
func (j *Journal) PendingReview(taskID string) (p Pending, ok bool, err error) {
	var published, reminded int64
	var settled string
	err = j.db.QueryRow(`SELECT id, url, ended_at, reminded_at, settled FROM runs WHERE task_id = ? AND outcome = ? ORDER BY id DESC LIMIT 1`,
		taskID, core.OutcomePublished).Scan(&p.Run, &p.URL, &published, &reminded, &settled)
	if errors.Is(err, sql.ErrNoRows) {
		return Pending{}, false, nil
	}
	if err != nil || settled != "" {
		return Pending{}, false, err
	}
	p.Published = time.UnixMilli(published)
	if reminded > 0 {
		p.Reminded = time.UnixMilli(reminded)
	}
	return p, true, nil
}

// Remind는 그 실행의 검토 요청이 기다리고 있다고 알렸음을 적는다.
func (j *Journal) Remind(run int64, at time.Time) error {
	_, err := j.db.Exec(`UPDATE runs SET reminded_at = ? WHERE id = ?`, at.UnixMilli(), run)
	return err
}

// ExtractRow는 사례로 꺼낼 수 있는 일감 하나다. 처음 올라간 실행의 값이다.
type ExtractRow struct {
	TaskID, Title, BaseSHA string
}

// Extractable은 일감마다 처음 올라간 실행 중 since나 그 뒤에 시작한 것을 실행 순서로 돌려준다. since가 zero면 저널 전체다.
// 재작업 실행의 base_sha는 나중 것이라 처음 올라간 실행의 값을 쓴다.
func (j *Journal) Extractable(since time.Time) ([]ExtractRow, error) {
	rows, err := j.db.Query(`SELECT task_id, title, base_sha FROM runs
		WHERE id IN (SELECT MIN(id) FROM runs WHERE outcome = ? GROUP BY task_id) AND started_at >= ? ORDER BY id`,
		core.OutcomePublished, since.UnixMilli())
	if err != nil {
		return nil, err
	}
	defer func() { _ = rows.Close() }()
	var out []ExtractRow
	for rows.Next() {
		var r ExtractRow
		if err := rows.Scan(&r.TaskID, &r.Title, &r.BaseSHA); err != nil {
			return nil, err
		}
		out = append(out, r)
	}
	return out, rows.Err()
}

// Done은 이 실행에서 그 단계가 성공한 적이 있는지와 마지막 성공 기록을 돌려준다.
func (j *Journal) Done(run int64, name string) (Step, bool, error) {
	var s Step
	err := j.db.QueryRow(`SELECT attempt, detail FROM steps WHERE run_id = ? AND name = ? AND ok = 1 ORDER BY id DESC LIMIT 1`, run, name).
		Scan(&s.Attempt, &s.Detail)
	if errors.Is(err, sql.ErrNoRows) {
		return Step{}, false, nil
	}
	return s, err == nil, err
}

// LastHandled는 그 일감에서 끝까지 간 마지막 실행이 시작된 때다. 없으면 zero다.
// 도중에 멈춰 버려진 실행(interrupted)은 세지 않는다.
func (j *Journal) LastHandled(taskID string) (time.Time, error) {
	var ms sql.NullInt64
	err := j.db.QueryRow(`SELECT MAX(started_at) FROM runs WHERE task_id = ? AND ended_at IS NOT NULL AND outcome != 'interrupted'`, taskID).Scan(&ms)
	if err != nil || !ms.Valid {
		return time.Time{}, err
	}
	return time.UnixMilli(ms.Int64), nil
}

// OutcomeStat은 결과 종류 하나의 집계다.
type OutcomeStat struct {
	Outcome     string
	Runs        int
	AvgAttempts float64
	AvgSeconds  float64
}

// CauseStat은 원인 하나의 닫힌 실행 수다.
type CauseStat struct {
	Cause string
	Runs  int
}

// KindStat은 일감 유형 하나의 닫힌 실행 수와 그중 올라간 수다.
type KindStat struct {
	Runs      int
	Published int
}

// Stats는 닫힌 실행의 집계다.
type Stats struct {
	Outcomes  []OutcomeStat
	Causes    []CauseStat // 원인이 적힌 닫힌 실행. 많은 순, 같으면 이름순
	Published int         // 올라간 실행
	FirstTry  int         // 그중 첫 시도에 올라간 것
	// 올라간 실행 중 비용이 적힌 것의 수와 비용 합(미국 달러 × 1,000,000). 글자로 답하는 에이전트의 실행은 비용이 0이라 빠진다
	PublishedWithCost   int
	PublishedCostMicros int64
	Bugs, Others        KindStat
	// 검토 요청의 결말. 일감마다 마지막으로 올린 실행으로 센다.
	Merged, ClosedUnmerged, InReview int
	// 병합 중 병합 시점 head를 아는 것(MergedKnown)과 그중 올린 커밋 그대로 병합된 것(MergedUntouched)
	MergedKnown, MergedUntouched int
	Unfinished                   int
	VerifyPassed                 int
	VerifyTotal                  int
	ReviewApproved               int
	ReviewTotal                  int

	// 병합 중 병합 커밋을 아는 것(MergeKnown)과 그중 base에서 되돌려진 것(Reverted)
	MergeKnown, Reverted int
	// 시간 상한을 넘긴 실행의 뒤 검증. VerifyPassed·VerifyTotal에는 들어가지 않는다
	TimeoutVerifyPassed, TimeoutVerifyTotal int
	Shadow                                  []ShadowStat // 등급 순(low, medium, high), 같은 등급은 병합이 먼저
}

// ShadowStat은 등급과 판정이 같은 일감을 사람의 결말로 나눠 센 것이다.
type ShadowStat struct {
	Risk                                               string
	Merge                                              bool
	Untouched, Changed, Closed, InReview, MergeUnknown int
}

// Stats는 since나 그 뒤에 시작한 실행을 집계한다. since가 zero면 저널 전체다.
// 단계와 검토 요청의 결말도 그 실행들의 것만 센다. 결말이 언제 났는지는 보지 않는다.
func (j *Journal) Stats(since time.Time) (Stats, error) {
	var s Stats
	from := since.UnixMilli()
	rows, err := j.db.Query(`SELECT outcome, COUNT(*), AVG(attempts), AVG(ended_at - started_at) / 1000.0
		FROM runs WHERE ended_at IS NOT NULL AND started_at >= ? GROUP BY outcome ORDER BY COUNT(*) DESC, outcome`, from)
	if err != nil {
		return s, err
	}
	defer func() { _ = rows.Close() }()
	for rows.Next() {
		var o OutcomeStat
		if err := rows.Scan(&o.Outcome, &o.Runs, &o.AvgAttempts, &o.AvgSeconds); err != nil {
			return s, err
		}
		s.Outcomes = append(s.Outcomes, o)
	}
	if err := rows.Err(); err != nil {
		return s, err
	}
	if s.Causes, err = j.causes(from); err != nil {
		return s, err
	}
	if err := j.db.QueryRow(`SELECT COUNT(*) FROM runs WHERE ended_at IS NULL AND started_at >= ?`, from).Scan(&s.Unfinished); err != nil {
		return s, err
	}
	if err := j.db.QueryRow(`SELECT COUNT(*), COALESCE(SUM(attempts = 1), 0), COALESCE(SUM(cost_micros > 0), 0), COALESCE(SUM(cost_micros), 0)
		FROM runs WHERE outcome = ? AND started_at >= ?`, core.OutcomePublished, from).
		Scan(&s.Published, &s.FirstTry, &s.PublishedWithCost, &s.PublishedCostMicros); err != nil {
		return s, err
	}
	for result, n := range map[string]*int{core.ReviewMerged: &s.Merged, core.ReviewClosed: &s.ClosedUnmerged, "": &s.InReview} {
		err := j.db.QueryRow(`SELECT COUNT(*) FROM runs r WHERE outcome = ?1 AND settled = ?2 AND started_at >= ?3
			AND id = (SELECT MAX(id) FROM runs WHERE task_id = r.task_id AND outcome = ?1)`, core.OutcomePublished, result, from).Scan(n)
		if err != nil {
			return s, err
		}
	}
	if err := j.db.QueryRow(`SELECT COALESCE(SUM(merged_head != ''), 0), COALESCE(SUM(merged_head = ?4), 0),
		COALESCE(SUM(merge_sha != ''), 0), COALESCE(SUM(merge_sha != '' AND reverted_at > 0), 0) FROM runs r
		WHERE outcome = ?1 AND settled = ?2 AND started_at >= ?3 AND id = (SELECT MAX(id) FROM runs WHERE task_id = r.task_id AND outcome = ?1)`,
		core.OutcomePublished, core.ReviewMerged, from, MergedHeadSame).Scan(&s.MergedKnown, &s.MergedUntouched, &s.MergeKnown, &s.Reverted); err != nil {
		return s, err
	}
	for bug, kind := range map[bool]*KindStat{true: &s.Bugs, false: &s.Others} {
		if err := j.db.QueryRow(`SELECT COUNT(*), COALESCE(SUM(outcome = ?), 0) FROM runs WHERE ended_at IS NOT NULL AND bug = ? AND started_at >= ?`,
			core.OutcomePublished, bug, from).Scan(&kind.Runs, &kind.Published); err != nil {
			return s, err
		}
	}
	count := func(name string, passed, total *int) error {
		return j.db.QueryRow(`SELECT COALESCE(SUM(ok), 0), COUNT(*) FROM steps WHERE name = ?
			AND run_id IN (SELECT id FROM runs WHERE started_at >= ?)`, name, from).Scan(passed, total)
	}
	if err := count(StepVerify, &s.VerifyPassed, &s.VerifyTotal); err != nil {
		return s, err
	}
	if err := count(StepTimeoutVerify, &s.TimeoutVerifyPassed, &s.TimeoutVerifyTotal); err != nil {
		return s, err
	}
	if s.Shadow, err = j.shadowStats(from); err != nil {
		return s, err
	}
	return s, count(StepReview, &s.ReviewApproved, &s.ReviewTotal)
}

// shadowStats는 일감마다 처음 올린 실행(r)의 판정을 마지막으로 올린 실행(l)까지의 결말과 맞춰 센다.
func (j *Journal) shadowStats(from int64) ([]ShadowStat, error) {
	rows, err := j.db.Query(`SELECT s.risk, s.would_merge,
		SUM(r.settled = ?3 AND l.id = r.id AND l.merged_head = ?5),
		SUM(r.settled = ?3 AND (l.id != r.id OR l.merged_head = ?6)),
		SUM(r.settled = ?4),
		SUM(r.settled = ''),
		SUM(r.settled = ?3 AND l.id = r.id AND l.merged_head = '')
		FROM shadow_merges s
		JOIN runs r ON r.id = s.run_id
		JOIN runs l ON l.id = (SELECT MAX(id) FROM runs WHERE task_id = r.task_id AND outcome = ?1)
		WHERE r.outcome = ?1 AND r.started_at >= ?2
		AND r.id = (SELECT MIN(id) FROM runs WHERE task_id = r.task_id AND outcome = ?1)
		GROUP BY s.risk, s.would_merge
		ORDER BY CASE s.risk WHEN 'low' THEN 0 WHEN 'medium' THEN 1 ELSE 2 END, s.would_merge DESC`,
		core.OutcomePublished, from, core.ReviewMerged, core.ReviewClosed, MergedHeadSame, MergedHeadChanged)
	if err != nil {
		return nil, err
	}
	defer func() { _ = rows.Close() }()
	var out []ShadowStat
	for rows.Next() {
		var s ShadowStat
		if err := rows.Scan(&s.Risk, &s.Merge, &s.Untouched, &s.Changed, &s.Closed, &s.InReview, &s.MergeUnknown); err != nil {
			return nil, err
		}
		out = append(out, s)
	}
	return out, rows.Err()
}

// causes는 from(밀리초)이나 그 뒤에 시작해 원인이 적힌 채 닫힌 실행을 원인별로 센다.
func (j *Journal) causes(from int64) ([]CauseStat, error) {
	rows, err := j.db.Query(`SELECT cause, COUNT(*) FROM runs WHERE ended_at IS NOT NULL AND cause != '' AND started_at >= ?
		GROUP BY cause ORDER BY COUNT(*) DESC, cause`, from)
	if err != nil {
		return nil, err
	}
	defer func() { _ = rows.Close() }()
	var out []CauseStat
	for rows.Next() {
		var c CauseStat
		if err := rows.Scan(&c.Cause, &c.Runs); err != nil {
			return nil, err
		}
		out = append(out, c)
	}
	return out, rows.Err()
}

// LastRun은 저널에 마지막으로 열린 실행의 결과다. replay가 재생한 실행 하나를 읽을 때 쓴다.
type LastRun struct {
	Outcome    string
	Cause      string
	Attempts   int
	CostMicros int64
	PushedSHA  string
}

// LastRun은 id가 가장 큰 실행을 돌려준다. 실행이 하나도 없으면 ok가 거짓이다.
func (j *Journal) LastRun() (r LastRun, ok bool, err error) {
	err = j.db.QueryRow(`SELECT outcome, cause, attempts, cost_micros, pushed_sha FROM runs ORDER BY id DESC LIMIT 1`).
		Scan(&r.Outcome, &r.Cause, &r.Attempts, &r.CostMicros, &r.PushedSHA)
	if errors.Is(err, sql.ErrNoRows) {
		return r, false, nil
	}
	return r, err == nil, err
}

// BoardRow는 지금 상태 표의 한 줄이다. 일감마다 가장 나중 실행 하나만 본다.
type BoardRow struct {
	TaskID  string
	Title   string
	Outcome string
	Cause   string
	URL     string
	Since   time.Time // 도는 중이면 시작한 때, 아니면 끝난 때
}

// Board는 지금 사람이 알아야 할 일감이다: 도는 중(running), 사람 차례(blocked), 검토 대기(waiting).
// 일감의 가장 나중 실행만 본다. 앞 실행이 멈췄어도 다시 돌려 올라갔으면 사람 차례가 아니다.
// 결말이 난 검토 요청, 바꿀 것이 없던 실행, 건너뛴 실행은 어디에도 넣지 않는다.
func (j *Journal) Board() (running, blocked, waiting []BoardRow, err error) {
	rows, err := j.db.Query(`SELECT task_id, title, outcome, cause, url, started_at, COALESCE(ended_at, 0), settled
		FROM runs WHERE id IN (SELECT MAX(id) FROM runs GROUP BY task_id) ORDER BY id`)
	if err != nil {
		return nil, nil, nil, err
	}
	defer func() { err = errors.Join(err, rows.Close()) }()
	for rows.Next() {
		var r BoardRow
		var started, ended int64
		var settled string
		if err := rows.Scan(&r.TaskID, &r.Title, &r.Outcome, &r.Cause, &r.URL, &started, &ended, &settled); err != nil {
			return nil, nil, nil, err
		}
		r.Since = time.UnixMilli(ended)
		switch {
		case r.Outcome == "":
			r.Since = time.UnixMilli(started)
			running = append(running, r)
		case r.Outcome == core.OutcomePublished && settled == "":
			waiting = append(waiting, r)
		case r.Outcome == core.OutcomeEscalated || r.Outcome == core.OutcomeBlocked || r.Outcome == core.OutcomeFailed:
			blocked = append(blocked, r)
		}
	}
	return running, blocked, waiting, rows.Err()
}
