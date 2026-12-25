CREATE TABLE IF NOT EXISTS finding_verdicts (
	id         INTEGER PRIMARY KEY,
	key        TEXT    NOT NULL,
	verdict    TEXT    NOT NULL CHECK (verdict IN ('confirmed', 'needs_check', 'rejected')),
	reason     TEXT    NOT NULL DEFAULT '',
	created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS finding_verdicts_key ON finding_verdicts(key, id);
