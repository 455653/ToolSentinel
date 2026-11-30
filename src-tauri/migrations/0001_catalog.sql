PRAGMA foreign_keys = ON;
BEGIN;

CREATE TABLE catalog_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    revision INTEGER NOT NULL
);
INSERT INTO catalog_state VALUES (1, 0);

CREATE TABLE roots (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    role TEXT NOT NULL CHECK (role IN ('global','project','additional')),
    canonical_key TEXT NOT NULL UNIQUE,
    display_path TEXT NOT NULL,
    grant_epoch INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE scan_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    status TEXT NOT NULL
);

CREATE TABLE sources (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
    tool TEXT NOT NULL CHECK (tool IN ('codex','claude_code','deepseek_harness')),
    scope TEXT NOT NULL,
    profile TEXT NOT NULL DEFAULT '',
    partition_key TEXT NOT NULL,
    latest_request_run INTEGER REFERENCES scan_runs(id) ON DELETE SET NULL,
    last_good_run INTEGER REFERENCES scan_runs(id) ON DELETE SET NULL,
    last_good_at TEXT,
    freshness TEXT NOT NULL DEFAULT 'unknown',
    fingerprint TEXT,
    UNIQUE (root_id, tool, scope, profile, partition_key)
);
CREATE TABLE source_grants (
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
    PRIMARY KEY (source_id, root_id)
);
CREATE TABLE scan_results (
    run_id INTEGER NOT NULL REFERENCES scan_runs(id) ON DELETE CASCADE,
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    coverage TEXT NOT NULL,
    found_count INTEGER,
    diagnostic_code TEXT,
    PRIMARY KEY (run_id, source_id, kind)
);

CREATE TABLE entries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('skill','mcp','plugin','agent','command')),
    native_key TEXT NOT NULL,
    locator TEXT NOT NULL,
    name TEXT NOT NULL,
    name_norm TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    version TEXT,
    presence TEXT NOT NULL CHECK (presence IN ('declared','files','installed')),
    enabled TEXT NOT NULL CHECK (enabled IN ('yes','no','unknown')),
    UNIQUE (source_id, kind, locator, native_key)
);
CREATE INDEX entries_by_name ON entries(name_norm);
CREATE INDEX entries_by_kind ON entries(kind, source_id);

CREATE TABLE relations (
    parent_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    child_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    relation TEXT NOT NULL CHECK (relation = 'contains'),
    PRIMARY KEY (parent_id, child_id, relation),
    CHECK (parent_id <> child_id)
);
CREATE TABLE evidence (
    id INTEGER PRIMARY KEY,
    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    origin TEXT NOT NULL,
    ref TEXT NOT NULL,
    UNIQUE (entry_id, id)
);
CREATE TABLE entry_tags (
    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    tag TEXT NOT NULL,
    rule_id TEXT NOT NULL,
    reason TEXT NOT NULL,
    PRIMARY KEY (entry_id, tag, rule_id)
);
CREATE INDEX entry_tags_by_tag ON entry_tags(tag, entry_id);

CREATE TABLE guide_sections (
    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    evidence_id INTEGER NOT NULL,
    PRIMARY KEY (entry_id, position),
    FOREIGN KEY (entry_id, evidence_id) REFERENCES evidence(entry_id, id)
        ON DELETE CASCADE
);
CREATE TABLE actions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('host_input','prompt','shell_example')),
    surface TEXT NOT NULL,
    text TEXT NOT NULL,
    evidence_id INTEGER NOT NULL,
    rule_ref TEXT NOT NULL,
    copyable INTEGER NOT NULL CHECK (copyable IN (0,1)),
    FOREIGN KEY (entry_id, evidence_id) REFERENCES evidence(entry_id, id)
        ON DELETE CASCADE
);
CREATE VIRTUAL TABLE entry_fts USING fts5(
    name_norm, alias_tags, summary_norm, tokenize='trigram'
);
CREATE TRIGGER entries_delete_fts AFTER DELETE ON entries BEGIN
    DELETE FROM entry_fts WHERE rowid = old.id;
END;
CREATE TABLE preferences (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL
);
PRAGMA user_version = 1;
COMMIT;
