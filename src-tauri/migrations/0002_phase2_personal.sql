PRAGMA foreign_keys = ON;
BEGIN;

CREATE TABLE IF NOT EXISTS entry_favorites (
    entry_id INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS user_tags (
    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    tag TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (entry_id, tag)
);
CREATE INDEX IF NOT EXISTS user_tags_by_tag ON user_tags(tag, entry_id);

CREATE TABLE IF NOT EXISTS usage_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    event_type TEXT NOT NULL CHECK (event_type IN ('view','copy')),
    occurred_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS usage_events_by_entry ON usage_events(entry_id, event_type, occurred_at DESC);
CREATE INDEX IF NOT EXISTS usage_events_recent ON usage_events(occurred_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS root_watch_settings (
    root_id INTEGER PRIMARY KEY REFERENCES roots(id) ON DELETE CASCADE,
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)) DEFAULT 0,
    debounce_ms INTEGER NOT NULL DEFAULT 500
);

PRAGMA user_version = 2;
COMMIT;
