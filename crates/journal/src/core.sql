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
