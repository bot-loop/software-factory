CREATE TABLE IF NOT EXISTS journal_parts (
	name    TEXT    PRIMARY KEY,
	version INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS daemon_samples (
	id         INTEGER PRIMARY KEY,
	created_at INTEGER NOT NULL,
	started_at INTEGER NOT NULL,
	pid        INTEGER NOT NULL,
	rss_bytes  INTEGER NOT NULL,
	version    TEXT    NOT NULL
);
CREATE INDEX IF NOT EXISTS daemon_samples_created ON daemon_samples(created_at);
CREATE TABLE IF NOT EXISTS hook_events (
	id          INTEGER PRIMARY KEY,
	created_at  INTEGER NOT NULL,
	session_id  TEXT    NOT NULL,
	event       TEXT    NOT NULL,
	tool        TEXT    NOT NULL DEFAULT '',
	decision    TEXT    NOT NULL DEFAULT '',
	duration_ms INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS hook_events_created ON hook_events(created_at);
