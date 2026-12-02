//! T04: App-owned SQLite catalog, v1 migration, FTS5 trigram index, exclusive Rust write queue,
//! stable per-source entry IDs, source_grants + grant_epoch / latest_request_run race guards,
//! consistent SQLite backup API, independent index rebuild, and grant-safe backup restore.

use crate::model::{
    ActionKind, AuthorizedRoot, CatalogInfo, EnabledState, ExtensionKind, Presence,
    RemoveRootResponse, RootRole, ToolId,
};
use crate::roots::normalize_authorized_root;
use rusqlite::{Connection, OptionalExtension, Transaction, backup, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub const CURRENT_SCHEMA_VERSION: i32 = 2;
const MIGRATION_0001_SQL: &str = include_str!("../../migrations/0001_catalog.sql");
const MIGRATION_0002_SQL: &str = include_str!("../../migrations/0002_phase2_personal.sql");
pub const USAGE_METRIC_SCOPE: &str =
    "仅统计 ToolSentinel 应用内的详情查看与动作复制次数，不统计外部终端或宿主运行时调用。";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogError {
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
}

impl CatalogError {
    pub fn new(code: &'static str, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code,
            message: message.into(),
            retryable,
        }
    }
}

impl std::fmt::Display for CatalogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CatalogError {}

impl From<rusqlite::Error> for CatalogError {
    fn from(err: rusqlite::Error) -> Self {
        CatalogError::new("DB_ERROR", err.to_string(), false)
    }
}

#[derive(Debug, Clone)]
pub struct EvidenceInput {
    pub origin: String,
    pub reference: String,
}

#[derive(Debug, Clone)]
pub struct TagInput {
    pub tag: String,
    pub rule_id: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct GuideSectionInput {
    pub position: i64,
    pub title: String,
    pub body: String,
    pub evidence_index: usize,
}

#[derive(Debug, Clone)]
pub struct ActionInput {
    pub kind: ActionKind,
    pub surface: String,
    pub text: String,
    pub evidence_index: usize,
    pub rule_ref: String,
    pub copyable: bool,
}

#[derive(Debug, Clone)]
pub struct EntryUpsertInput {
    pub kind: ExtensionKind,
    pub native_key: String,
    pub locator: String,
    pub name: String,
    pub name_norm: String,
    pub summary: String,
    pub version: Option<String>,
    pub presence: Presence,
    pub enabled: EnabledState,
    pub alias_tags: String,
    pub evidence: Vec<EvidenceInput>,
    pub tags: Vec<TagInput>,
    pub guide_sections: Vec<GuideSectionInput>,
    pub actions: Vec<ActionInput>,
}

#[derive(Debug, Clone)]
pub struct ScanResultRowInput {
    pub kind: ExtensionKind,
    pub coverage: String,
    pub found_count: Option<i64>,
    pub diagnostic_code: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SourcePublishRequest {
    pub run_id: i64,
    pub source_id: i64,
    /// All root_ids required by this source (primary + additional) with their expected grant_epoch.
    pub required_root_epochs: Vec<(i64, i64)>,
    pub additional_grant_root_ids: Vec<i64>,
    pub entries: Vec<EntryUpsertInput>,
    pub scan_results: Vec<ScanResultRowInput>,
    pub complete_enumeration: bool,
    pub finished_at_utc: String,
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SourcePublishResult {
    pub revision: i64,
    pub entry_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub entry_id: i64,
    pub source_id: i64,
    pub tool: String,
    pub name: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrityReport {
    pub sqlite_version: String,
    pub foreign_key_violations: usize,
    pub integrity_ok: bool,
    pub integrity_messages: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchEntriesRequest {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub scope_ids: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub favorites_only: bool,
    #[serde(default)]
    pub sort_by: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default = "default_page_size")]
    pub page_size: usize,
}

fn default_page_size() -> usize {
    20
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SearchEntryItem {
    pub entry_id: String,
    pub source_id: String,
    pub root_id: String,
    pub tool: String,
    pub kind: String,
    pub scope: String,
    pub name: String,
    pub summary: String,
    pub locator: String,
    pub freshness: String,
    pub tags: Vec<String>,
    pub user_tags: Vec<String>,
    pub is_favorite: bool,
    pub view_count: u64,
    pub copy_count: u64,
    pub match_reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_action: Option<ActionView>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SearchEntriesResponse {
    pub items: Vec<SearchEntryItem>,
    pub next_cursor: Option<String>,
    pub revision: String,
    pub revision_reset: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TagView {
    pub tag: String,
    pub rule_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceView {
    pub id: String,
    pub origin: String,
    pub reference: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ActionView {
    pub action_id: String,
    pub kind: String,
    pub surface: String,
    pub text: String,
    pub rule_ref: String,
    pub copyable: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GuideSectionView {
    pub position: i64,
    pub title: String,
    pub body: String,
    pub origin: String,
    pub reference: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EntryView {
    pub entry_id: String,
    pub source_id: String,
    pub root_id: String,
    pub tool: String,
    pub scope: String,
    pub kind: String,
    pub native_key: String,
    pub locator: String,
    pub name: String,
    pub summary: String,
    pub version: Option<String>,
    pub presence: String,
    pub enabled: String,
    pub freshness: String,
    pub is_favorite: bool,
    pub user_tags: Vec<String>,
    pub view_count: u64,
    pub copy_count: u64,
    pub tags: Vec<TagView>,
    pub evidence: Vec<EvidenceView>,
    pub actions: Vec<ActionView>,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UsageStatsItem {
    pub entry_id: String,
    pub tool: String,
    pub kind: String,
    pub scope: String,
    pub name: String,
    pub summary: String,
    pub is_favorite: bool,
    pub user_tags: Vec<String>,
    pub view_count: u64,
    pub copy_count: u64,
    pub total_count: u64,
    pub last_event_type: String,
    pub last_occurred_at: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UsageOverview {
    pub metric_scope: String,
    pub total_views: u64,
    pub total_copies: u64,
    pub recent_items: Vec<UsageStatsItem>,
    pub frequent_items: Vec<UsageStatsItem>,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RootWatchSetting {
    pub root_id: String,
    pub enabled: bool,
    pub debounce_ms: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GuideView {
    pub entry_id: String,
    pub tool: String,
    pub scope: String,
    pub kind: String,
    pub name: String,
    pub summary: String,
    pub locator: String,
    pub freshness: String,
    pub sections: Vec<GuideSectionView>,
    pub actions: Vec<ActionView>,
    pub revision: String,
}

#[derive(Debug, Clone)]
pub struct ActionCopyLookup {
    pub action_id: i64,
    pub entry_id: i64,
    pub entry_kind: String,
    pub entry_enabled: String,
    pub source_freshness: String,
    pub action_kind: String,
    pub surface: String,
    pub text: String,
    pub rule_ref: String,
    pub copyable: bool,
    pub current_revision: i64,
}

/// Exclusive Rust write-queue owner for ToolSentinel's SQLite catalog.
pub struct CatalogDb {
    db_path: PathBuf,
    backup_dir: PathBuf,
    conn: Mutex<Connection>,
}

impl CatalogDb {
    pub fn open(db_path: &Path) -> Result<Self, CatalogError> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                CatalogError::new(
                    "IO_ERROR",
                    format!("Failed to create catalog directory: {e}"),
                    false,
                )
            })?;
        }
        let backup_dir = db_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("backups");

        let conn = Connection::open(db_path)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.busy_timeout(Duration::from_secs(5))?;

        let current_ver: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if current_ver > CURRENT_SCHEMA_VERSION {
            return Err(CatalogError::new(
                "SCHEMA_VERSION_INCOMPATIBLE",
                format!(
                    "Database schema version {current_ver} is newer than supported version {CURRENT_SCHEMA_VERSION}."
                ),
                false,
            ));
        }

        if current_ver == 0 {
            conn.execute_batch(MIGRATION_0001_SQL)?;
            conn.execute_batch(MIGRATION_0002_SQL)?;
        } else if current_ver == 1 {
            // Consistent pre-migration backup before upgrading MVP v1 -> Phase 2 v2.
            fs::create_dir_all(&backup_dir).map_err(|e| {
                CatalogError::new(
                    "IO_ERROR",
                    format!("Failed to create pre-migration backup directory: {e}"),
                    false,
                )
            })?;
            let pre_mig_path = backup_dir.join("pre-migration-v1-to-v2.sqlite3");
            {
                let mut dst = Connection::open(&pre_mig_path)?;
                let bkp = backup::Backup::new(&conn, &mut dst)?;
                bkp.run_to_completion(64, Duration::from_millis(5), None)?;
            }
            conn.execute_batch(MIGRATION_0002_SQL)?;
        }

        Ok(Self {
            db_path: db_path.to_path_buf(),
            backup_dir,
            conn: Mutex::new(conn),
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn backup_dir(&self) -> &Path {
        &self.backup_dir
    }

    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>, CatalogError> {
        self.conn
            .lock()
            .map_err(|_| CatalogError::new("DB_LOCK_POISONED", "Catalog lock poisoned.", false))
    }

    pub fn get_info(&self) -> Result<CatalogInfo, CatalogError> {
        let conn = self.lock_conn()?;
        let sqlite_version: String = conn.query_row("SELECT sqlite_version()", [], |r| r.get(0))?;
        let schema_version: i32 =
            conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let revision: i64 = conn.query_row(
            "SELECT revision FROM catalog_state WHERE singleton = 1",
            [],
            |r| r.get(0),
        )?;
        let root_count: i64 = conn.query_row("SELECT COUNT(*) FROM roots", [], |r| r.get(0))?;
        let entry_count: i64 = conn.query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0))?;

        Ok(CatalogInfo {
            db_path: self.db_path.to_string_lossy().to_string(),
            sqlite_version,
            schema_version,
            revision: revision.to_string(),
            root_count: root_count as usize,
            entry_count: entry_count as usize,
        })
    }

    pub fn current_revision(&self) -> Result<i64, CatalogError> {
        let conn = self.lock_conn()?;
        let rev: i64 = conn.query_row(
            "SELECT revision FROM catalog_state WHERE singleton = 1",
            [],
            |r| r.get(0),
        )?;
        Ok(rev)
    }

    /// Register or return an already-authorized root directory.
    pub fn register_root(
        &self,
        role: RootRole,
        path: &Path,
    ) -> Result<AuthorizedRoot, CatalogError> {
        let normalized = normalize_authorized_root(path)
            .map_err(|e| CatalogError::new(e.code, e.message, e.retryable))?;
        let conn = self.lock_conn()?;

        if let Some(existing) = conn
            .query_row(
                "SELECT id, role, canonical_key, display_path, grant_epoch FROM roots WHERE canonical_key = ?1",
                params![normalized.canonical_key],
                |row| {
                    let id: i64 = row.get(0)?;
                    let role_str: String = row.get(1)?;
                    let canonical_key: String = row.get(2)?;
                    let display_path: String = row.get(3)?;
                    let grant_epoch: i64 = row.get(4)?;
                    Ok(AuthorizedRoot {
                        id: id.to_string(),
                        role: RootRole::parse(&role_str).unwrap_or(RootRole::Project),
                        canonical_key,
                        display_path,
                        grant_epoch: grant_epoch.to_string(),
                    })
                },
            )
            .optional()?
        {
            return Ok(existing);
        }

        conn.execute(
            "INSERT INTO roots (role, canonical_key, display_path, grant_epoch) VALUES (?1, ?2, ?3, 1)",
            params![
                role.as_str(),
                normalized.canonical_key,
                normalized.display_path
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(AuthorizedRoot {
            id: id.to_string(),
            role,
            canonical_key: normalized.canonical_key,
            display_path: normalized.display_path,
            grant_epoch: "1".to_string(),
        })
    }

    pub fn list_roots(&self) -> Result<Vec<AuthorizedRoot>, CatalogError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, role, canonical_key, display_path, grant_epoch FROM roots ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let id: i64 = row.get(0)?;
            let role_str: String = row.get(1)?;
            let canonical_key: String = row.get(2)?;
            let display_path: String = row.get(3)?;
            let grant_epoch: i64 = row.get(4)?;
            Ok(AuthorizedRoot {
                id: id.to_string(),
                role: RootRole::parse(&role_str).unwrap_or(RootRole::Project),
                canonical_key,
                display_path,
                grant_epoch: grant_epoch.to_string(),
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    pub fn get_root_by_id(&self, root_id: i64) -> Result<Option<AuthorizedRoot>, CatalogError> {
        let conn = self.lock_conn()?;
        let out = conn
            .query_row(
                "SELECT id, role, canonical_key, display_path, grant_epoch FROM roots WHERE id = ?1",
                params![root_id],
                |row| {
                    let id: i64 = row.get(0)?;
                    let role_str: String = row.get(1)?;
                    let canonical_key: String = row.get(2)?;
                    let display_path: String = row.get(3)?;
                    let grant_epoch: i64 = row.get(4)?;
                    Ok(AuthorizedRoot {
                        id: id.to_string(),
                        role: RootRole::parse(&role_str).unwrap_or(RootRole::Project),
                        canonical_key,
                        display_path,
                        grant_epoch: grant_epoch.to_string(),
                    })
                },
            )
            .optional()?;
        Ok(out)
    }

    /// Mark a source stale while preserving its previous good snapshot (Ch.11 & Ch.20).
    pub fn mark_source_stale(
        &self,
        source_id: i64,
        run_id: i64,
        scan_results: &[ScanResultRowInput],
    ) -> Result<i64, CatalogError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        let latest_run: Option<i64> = tx
            .query_row(
                "SELECT latest_request_run FROM sources WHERE id = ?1",
                params![source_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                CatalogError::new(
                    "ROOT_REVOKED_OR_CHANGED",
                    "Source no longer exists (likely revoked during scan).",
                    false,
                )
            })?;

        if latest_run != Some(run_id) {
            return Err(CatalogError::new(
                "STALE_SCAN_RUN",
                "Discarding stale failure update for superseded scan run.",
                false,
            ));
        }

        tx.execute(
            "UPDATE sources SET freshness = 'stale' WHERE id = ?1",
            params![source_id],
        )?;
        for res in scan_results {
            tx.execute(
                "INSERT OR REPLACE INTO scan_results
                 (run_id, source_id, kind, coverage, found_count, diagnostic_code)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    run_id,
                    source_id,
                    res.kind.as_str(),
                    res.coverage,
                    res.found_count,
                    res.diagnostic_code
                ],
            )?;
        }
        let rev = bump_revision(&tx)?;
        tx.commit()?;
        Ok(rev)
    }

    /// Revoke an authorized root, cascade-delete all direct & extra-grant sources, entries,
    /// evidence, actions, and FTS rows in a single transaction, increment revision, and purge
    /// any migration backup containing the revoked root.
    pub fn remove_root(&self, root_id: i64) -> Result<RemoveRootResponse, CatalogError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        let canonical_key: Option<String> = tx
            .query_row(
                "SELECT canonical_key FROM roots WHERE id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .optional()?;

        let Some(revoked_key) = canonical_key else {
            return Err(CatalogError::new(
                "ROOT_NOT_FOUND",
                format!("Authorized root {root_id} does not exist."),
                false,
            ));
        };

        // Delete all sources directly owned by root_id OR referencing root_id via source_grants.
        // Cascades to entries, relations, evidence, entry_tags, guide_sections, actions, and entry_fts.
        tx.execute(
            "DELETE FROM sources
             WHERE root_id = ?1
                OR id IN (SELECT source_id FROM source_grants WHERE root_id = ?1)",
            params![root_id],
        )?;

        tx.execute("DELETE FROM roots WHERE id = ?1", params![root_id])?;
        let new_rev = bump_revision(&tx)?;
        tx.commit()?;
        drop(conn);

        // Per Ch.18: discard migration backups that contain the revoked root.
        let purged_backups = self.purge_backups_containing_root(&revoked_key)?;

        Ok(RemoveRootResponse {
            removed_root_id: root_id.to_string(),
            revision: new_rev.to_string(),
            purged_backups,
        })
    }

    pub fn begin_scan_run(&self, started_at_utc: &str) -> Result<i64, CatalogError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO scan_runs (started_at, status) VALUES (?1, 'running')",
            params![started_at_utc],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Register or update a logical source partition and bind `latest_request_run = run_id`.
    /// Returns `(source_id, root_grant_epoch)`.
    pub fn register_source_request(
        &self,
        root_id: i64,
        tool: ToolId,
        scope: &str,
        profile: &str,
        partition_key: &str,
        run_id: i64,
    ) -> Result<(i64, i64), CatalogError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        let grant_epoch: i64 = tx
            .query_row(
                "SELECT grant_epoch FROM roots WHERE id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                CatalogError::new(
                    "ROOT_NOT_FOUND",
                    format!("Root {root_id} is not authorized."),
                    false,
                )
            })?;

        tx.execute(
            "INSERT INTO sources (root_id, tool, scope, profile, partition_key, latest_request_run)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(root_id, tool, scope, profile, partition_key)
             DO UPDATE SET latest_request_run = excluded.latest_request_run",
            params![
                root_id,
                tool.as_str(),
                scope,
                profile,
                partition_key,
                run_id
            ],
        )?;

        let source_id: i64 = tx.query_row(
            "SELECT id FROM sources
             WHERE root_id = ?1 AND tool = ?2 AND scope = ?3 AND profile = ?4 AND partition_key = ?5",
            params![root_id, tool.as_str(), scope, profile, partition_key],
            |r| r.get(0),
        )?;

        tx.commit()?;
        Ok((source_id, grant_epoch))
    }

    /// Publish a full source snapshot in one atomic SQLite transaction.
    /// Rejects stale late runs and revoked/changed root epochs.
    /// Preserves stable `entries.id` for `(source_id, kind, locator, native_key)`.
    pub fn publish_source_snapshot(
        &self,
        req: &SourcePublishRequest,
    ) -> Result<SourcePublishResult, CatalogError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        // 1. Guard: source must still exist and latest_request_run must match req.run_id.
        let latest_run: Option<i64> = tx
            .query_row(
                "SELECT latest_request_run FROM sources WHERE id = ?1",
                params![req.source_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                CatalogError::new(
                    "ROOT_REVOKED_OR_CHANGED",
                    "Source no longer exists (likely revoked during scan).",
                    false,
                )
            })?;

        if latest_run != Some(req.run_id) {
            return Err(CatalogError::new(
                "STALE_SCAN_RUN",
                format!(
                    "Discarding stale scan run {} because latest_request_run is {:?}.",
                    req.run_id, latest_run
                ),
                false,
            ));
        }

        // 2. Guard: every required authorized root must still exist with matching grant_epoch.
        for &(root_id, expected_epoch) in &req.required_root_epochs {
            let actual_epoch: Option<i64> = tx
                .query_row(
                    "SELECT grant_epoch FROM roots WHERE id = ?1",
                    params![root_id],
                    |r| r.get(0),
                )
                .optional()?;
            if actual_epoch != Some(expected_epoch) {
                return Err(CatalogError::new(
                    "ROOT_REVOKED_OR_CHANGED",
                    format!("Root {root_id} was revoked or its grant_epoch changed."),
                    false,
                ));
            }
        }

        // 3. Replace extra source_grants for this source.
        tx.execute(
            "DELETE FROM source_grants WHERE source_id = ?1",
            params![req.source_id],
        )?;
        for &extra_root_id in &req.additional_grant_root_ids {
            tx.execute(
                "INSERT OR IGNORE INTO source_grants (source_id, root_id) VALUES (?1, ?2)",
                params![req.source_id, extra_root_id],
            )?;
        }

        // 4. Upsert entries while preserving stable `entries.id`.
        let mut kept_entry_ids = Vec::with_capacity(req.entries.len());
        let mut kept_set = HashSet::with_capacity(req.entries.len());

        for entry in &req.entries {
            let existing_id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM entries
                     WHERE source_id = ?1 AND kind = ?2 AND locator = ?3 AND native_key = ?4",
                    params![
                        req.source_id,
                        entry.kind.as_str(),
                        entry.locator,
                        entry.native_key
                    ],
                    |r| r.get(0),
                )
                .optional()?;

            let entry_id = if let Some(id) = existing_id {
                tx.execute(
                    "UPDATE entries
                     SET name = ?1, name_norm = ?2, summary = ?3, version = ?4, presence = ?5, enabled = ?6
                     WHERE id = ?7",
                    params![
                        entry.name,
                        entry.name_norm,
                        entry.summary,
                        entry.version,
                        entry.presence.as_str(),
                        entry.enabled.as_str(),
                        id
                    ],
                )?;
                id
            } else {
                tx.execute(
                    "INSERT INTO entries
                     (source_id, kind, native_key, locator, name, name_norm, summary, version, presence, enabled)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        req.source_id,
                        entry.kind.as_str(),
                        entry.native_key,
                        entry.locator,
                        entry.name,
                        entry.name_norm,
                        entry.summary,
                        entry.version,
                        entry.presence.as_str(),
                        entry.enabled.as_str()
                    ],
                )?;
                tx.last_insert_rowid()
            };

            kept_entry_ids.push(entry_id);
            kept_set.insert(entry_id);

            // Replace derived child rows for this entry atomically.
            tx.execute("DELETE FROM actions WHERE entry_id = ?1", params![entry_id])?;
            tx.execute(
                "DELETE FROM guide_sections WHERE entry_id = ?1",
                params![entry_id],
            )?;
            tx.execute(
                "DELETE FROM entry_tags WHERE entry_id = ?1",
                params![entry_id],
            )?;
            tx.execute(
                "DELETE FROM evidence WHERE entry_id = ?1",
                params![entry_id],
            )?;

            let mut evidence_ids = Vec::with_capacity(entry.evidence.len());
            for ev in &entry.evidence {
                tx.execute(
                    "INSERT INTO evidence (entry_id, origin, ref) VALUES (?1, ?2, ?3)",
                    params![entry_id, ev.origin, ev.reference],
                )?;
                evidence_ids.push(tx.last_insert_rowid());
            }

            for tag in &entry.tags {
                tx.execute(
                    "INSERT OR REPLACE INTO entry_tags (entry_id, tag, rule_id, reason)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![entry_id, tag.tag, tag.rule_id, tag.reason],
                )?;
            }

            for sec in &entry.guide_sections {
                let ev_id = *evidence_ids.get(sec.evidence_index).ok_or_else(|| {
                    CatalogError::new(
                        "INVALID_EVIDENCE_REF",
                        "Guide section references out-of-range evidence index.",
                        false,
                    )
                })?;
                tx.execute(
                    "INSERT INTO guide_sections (entry_id, position, title, body, evidence_id)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![entry_id, sec.position, sec.title, sec.body, ev_id],
                )?;
            }

            for act in &entry.actions {
                let ev_id = *evidence_ids.get(act.evidence_index).ok_or_else(|| {
                    CatalogError::new(
                        "INVALID_EVIDENCE_REF",
                        "Action references out-of-range evidence index.",
                        false,
                    )
                })?;
                tx.execute(
                    "INSERT INTO actions (entry_id, kind, surface, text, evidence_id, rule_ref, copyable)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        entry_id,
                        act.kind.as_str(),
                        act.surface,
                        act.text,
                        ev_id,
                        act.rule_ref,
                        if act.copyable { 1 } else { 0 }
                    ],
                )?;
            }

            // Sync FTS5 row (`rowid = entries.id`), preserving any personal user_tags in alias_tags.
            let mut ut_stmt =
                tx.prepare("SELECT tag FROM user_tags WHERE entry_id = ?1 ORDER BY tag ASC")?;
            let user_tags: Vec<String> = ut_stmt
                .query_map(params![entry_id], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            drop(ut_stmt);

            let combined_alias_tags = if user_tags.is_empty() {
                entry.alias_tags.clone()
            } else {
                let ut_joined = user_tags
                    .iter()
                    .map(|t| t.to_lowercase())
                    .collect::<Vec<_>>()
                    .join(" ");
                if entry.alias_tags.is_empty() {
                    ut_joined
                } else {
                    format!("{} {}", entry.alias_tags, ut_joined)
                }
            };

            tx.execute("DELETE FROM entry_fts WHERE rowid = ?1", params![entry_id])?;
            tx.execute(
                "INSERT INTO entry_fts (rowid, name_norm, alias_tags, summary_norm)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    entry_id,
                    entry.name_norm,
                    combined_alias_tags,
                    entry.summary.to_lowercase()
                ],
            )?;
        }

        // 5. Only remove disappeared entries when the source was completely enumerated.
        if req.complete_enumeration {
            let mut stmt = tx.prepare("SELECT id FROM entries WHERE source_id = ?1")?;
            let existing_ids: Vec<i64> = stmt
                .query_map(params![req.source_id], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            drop(stmt);

            for old_id in existing_ids {
                if !kept_set.contains(&old_id) {
                    tx.execute("DELETE FROM entries WHERE id = ?1", params![old_id])?;
                }
            }
        }

        // 6. Record scan_results & update source freshness.
        for res in &req.scan_results {
            tx.execute(
                "INSERT OR REPLACE INTO scan_results
                 (run_id, source_id, kind, coverage, found_count, diagnostic_code)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    req.run_id,
                    req.source_id,
                    res.kind.as_str(),
                    res.coverage,
                    res.found_count,
                    res.diagnostic_code
                ],
            )?;
        }

        tx.execute(
            "UPDATE sources
             SET last_good_run = ?1, last_good_at = ?2, freshness = 'fresh', fingerprint = ?3
             WHERE id = ?4",
            params![
                req.run_id,
                req.finished_at_utc,
                req.fingerprint,
                req.source_id
            ],
        )?;

        tx.execute(
            "UPDATE scan_runs SET finished_at = ?1, status = 'completed' WHERE id = ?2",
            params![req.finished_at_utc, req.run_id],
        )?;

        let new_rev = bump_revision(&tx)?;
        tx.commit()?;

        Ok(SourcePublishResult {
            revision: new_rev,
            entry_ids: kept_entry_ids,
        })
    }

    /// Execute an explicit transaction closure that can be rolled back cleanly on error.
    pub fn run_write_transaction<T, F>(&self, op: F) -> Result<T, CatalogError>
    where
        F: FnOnce(&Transaction<'_>) -> Result<T, CatalogError>,
    {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let out = op(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    /// Query FTS5 trigram for >= 3-char terms, falling back to parameterized `instr` for < 3-char terms.
    pub fn search_entries_basic(&self, query: &str) -> Result<Vec<SearchHit>, CatalogError> {
        let conn = self.lock_conn()?;
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }

        let char_len = trimmed.chars().count();
        let mut hits = Vec::new();

        if char_len >= 3 {
            let escaped = trimmed.replace('"', "\"\"");
            let match_expr = format!("\"{escaped}\"");
            let mut stmt = conn.prepare(
                "SELECT e.id, e.source_id, s.tool, e.name, e.summary
                 FROM entry_fts f
                 JOIN entries e ON e.id = f.rowid
                 JOIN sources s ON s.id = e.source_id
                 WHERE entry_fts MATCH ?1
                 ORDER BY e.id ASC",
            )?;
            let rows = stmt.query_map(params![match_expr], |r| {
                Ok(SearchHit {
                    entry_id: r.get(0)?,
                    source_id: r.get(1)?,
                    tool: r.get(2)?,
                    name: r.get(3)?,
                    summary: r.get(4)?,
                })
            })?;
            for row in rows {
                hits.push(row?);
            }
        } else {
            let needle = trimmed.to_lowercase();
            let mut stmt = conn.prepare(
                "SELECT e.id, e.source_id, s.tool, e.name, e.summary
                 FROM entries e
                 JOIN sources s ON s.id = e.source_id
                 JOIN entry_fts f ON f.rowid = e.id
                 WHERE instr(lower(e.name_norm), ?1) > 0
                    OR instr(lower(f.alias_tags), ?1) > 0
                    OR instr(lower(f.summary_norm), ?1) > 0
                 ORDER BY e.id ASC",
            )?;
            let rows = stmt.query_map(params![needle], |r| {
                Ok(SearchHit {
                    entry_id: r.get(0)?,
                    source_id: r.get(1)?,
                    tool: r.get(2)?,
                    name: r.get(3)?,
                    summary: r.get(4)?,
                })
            })?;
            for row in rows {
                hits.push(row?);
            }
        }

        Ok(hits)
    }

    /// Full Ch.14 & Ch.19 multi-filter search with FTS5 trigram (>=3 chars), parameterized short-term
    /// fallback (<3 chars or quoted text), tiered ranking, explainable match reasons, and revision-safe pagination.
    pub fn search_entries(
        &self,
        req: &SearchEntriesRequest,
    ) -> Result<SearchEntriesResponse, CatalogError> {
        if req.query.chars().count() > 256 {
            return Err(CatalogError::new(
                "INVALID_ARGUMENT",
                "Query length exceeds 256 character limit.",
                false,
            ));
        }

        let page_size = req.page_size.clamp(1, 100);
        let conn = self.lock_conn()?;
        let revision: i64 = conn.query_row(
            "SELECT revision FROM catalog_state WHERE singleton = 1",
            [],
            |r| r.get(0),
        )?;
        let rev_str = revision.to_string();

        // Parse cursor "<offset>:<revision>". Reset to page 0 if index revision changed!
        let mut offset = 0usize;
        let mut revision_reset = false;
        if let Some(cur) = req.cursor.as_deref()
            && let Some((off_s, rev_s)) = cur.split_once(':')
        {
            if rev_s == rev_str {
                offset = off_s.parse().unwrap_or(0);
            } else {
                offset = 0;
                revision_reset = true;
            }
        }

        let trimmed = req.query.trim();
        let needle_lower = trimmed.to_lowercase();
        let char_len = trimmed.chars().count();
        let has_quotes = trimmed.contains('"') || trimmed.contains('\'');

        // Narrow candidate IDs using FTS5 trigram when query >= 3 chars and not quote-literal.
        let fts_ids: Option<HashSet<i64>> = if !trimmed.is_empty() && char_len >= 3 && !has_quotes {
            let escaped = trimmed.replace('"', "\"\"");
            let match_expr = format!("\"{escaped}\"");
            let mut stmt = conn.prepare("SELECT rowid FROM entry_fts WHERE entry_fts MATCH ?1")?;
            let ids: HashSet<i64> = stmt
                .query_map(params![match_expr], |r| r.get(0))?
                .filter_map(|r| r.ok())
                .collect();
            Some(ids)
        } else {
            None
        };

        let unquoted = needle_lower.trim_matches('"').trim_matches('\'');
        let q_needle = if unquoted.is_empty() {
            needle_lower.as_str()
        } else {
            unquoted
        };

        // Push FTS5 trigram (>=3 chars unquoted) or parameterized instr() (<3 chars / quoted) into SQL!
        #[allow(clippy::type_complexity)]
        let raw_rows: Vec<(
            i64,
            i64,
            i64,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
        )> = if trimmed.is_empty() {
            let mut stmt = conn.prepare(
                "SELECT e.id, e.source_id, s.root_id, s.tool, e.kind, s.scope,
                        e.name, e.name_norm, e.summary, e.locator, s.freshness,
                        COALESCE(f.alias_tags, ''), COALESCE(f.summary_norm, '')
                 FROM entries e
                 JOIN sources s ON s.id = e.source_id
                 LEFT JOIN entry_fts f ON f.rowid = e.id",
            )?;
            stmt.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
        } else if char_len >= 3 && !has_quotes {
            let escaped = trimmed.replace('"', "\"\"");
            let match_expr = format!("\"{escaped}\"");
            let mut stmt = conn.prepare(
                "SELECT e.id, e.source_id, s.root_id, s.tool, e.kind, s.scope,
                        e.name, e.name_norm, e.summary, e.locator, s.freshness,
                        f.alias_tags, f.summary_norm
                 FROM entry_fts f
                 JOIN entries e ON e.id = f.rowid
                 JOIN sources s ON s.id = e.source_id
                 WHERE entry_fts MATCH ?1",
            )?;
            stmt.query_map(params![match_expr], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
        } else {
            let mut stmt = conn.prepare(
                "SELECT e.id, e.source_id, s.root_id, s.tool, e.kind, s.scope,
                        e.name, e.name_norm, e.summary, e.locator, s.freshness,
                        COALESCE(f.alias_tags, ''), COALESCE(f.summary_norm, '')
                 FROM entries e
                 JOIN sources s ON s.id = e.source_id
                 LEFT JOIN entry_fts f ON f.rowid = e.id
                 WHERE instr(e.name_norm, ?1) > 0
                    OR instr(COALESCE(f.alias_tags, ''), ?1) > 0
                    OR instr(COALESCE(f.summary_norm, ''), ?1) > 0",
            )?;
            stmt.query_map(params![q_needle], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
        };

        let _ = fts_ids;

        let tag_filter_ids: Option<HashSet<i64>> = if !req.tags.is_empty() {
            let mut set = HashSet::new();
            let mut t_stmt = conn.prepare("SELECT entry_id FROM entry_tags WHERE tag = ?1")?;
            let mut u_stmt = conn.prepare("SELECT entry_id FROM user_tags WHERE tag = ?1")?;
            for tag in &req.tags {
                for id in t_stmt
                    .query_map(params![tag], |r| r.get::<_, i64>(0))?
                    .flatten()
                {
                    set.insert(id);
                }
                for id in u_stmt
                    .query_map(params![tag], |r| r.get::<_, i64>(0))?
                    .flatten()
                {
                    set.insert(id);
                }
            }
            Some(set)
        } else {
            None
        };

        let favorite_filter_ids: Option<HashSet<i64>> = if req.favorites_only {
            let mut f_stmt = conn.prepare("SELECT entry_id FROM entry_favorites")?;
            let set: HashSet<i64> = f_stmt
                .query_map([], |r| r.get::<_, i64>(0))?
                .flatten()
                .collect();
            Some(set)
        } else {
            None
        };

        let sort_mode = req.sort_by.as_deref().unwrap_or("relevance");
        let usage_sort_map: HashMap<i64, (u64, String)> =
            if sort_mode == "recent" || sort_mode == "frequency" {
                let mut u_stmt = conn.prepare(
                    "SELECT entry_id, COUNT(*), MAX(occurred_at)
                     FROM usage_events
                     GROUP BY entry_id",
                )?;
                let mut map = HashMap::new();
                for row in u_stmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)? as u64,
                            r.get::<_, String>(2)?,
                        ))
                    })?
                    .flatten()
                {
                    map.insert(row.0, (row.1, row.2));
                }
                map
            } else {
                HashMap::new()
            };

        // Rank lightweight tuples first; hydrate tags & primary_action ONLY for the final page!
        #[allow(clippy::type_complexity)]
        let mut ranked: Vec<(
            u8,
            String,
            i64,
            i64,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
        )> = Vec::new();

        for (
            entry_id,
            source_id,
            root_id,
            tool,
            kind,
            scope,
            name,
            name_norm,
            summary,
            locator,
            freshness,
            alias_tags,
            _summary_norm,
        ) in raw_rows
        {
            if !req.tools.is_empty() && !req.tools.iter().any(|t| t == &tool) {
                continue;
            }
            if !req.kinds.is_empty() && !req.kinds.iter().any(|k| k == &kind) {
                continue;
            }
            let root_id_str = root_id.to_string();
            if !req.scope_ids.is_empty() && !req.scope_ids.iter().any(|s| s == &root_id_str) {
                continue;
            }
            if let Some(allowed) = &tag_filter_ids
                && !allowed.contains(&entry_id)
            {
                continue;
            }
            if let Some(favs) = &favorite_filter_ids
                && !favs.contains(&entry_id)
            {
                continue;
            }

            let (tier, match_reason) = if q_needle.is_empty() {
                (3u8, "全部已授权条目".to_string())
            } else if name_norm == q_needle {
                (0u8, format!("名称完全匹配：{name}"))
            } else if name_norm.starts_with(q_needle) {
                (1u8, format!("名称前缀匹配：{name}"))
            } else if alias_tags.contains(q_needle) {
                (2u8, "标签/别名命中".to_string())
            } else {
                (3u8, "描述/摘要命中".to_string())
            };

            ranked.push((
                tier,
                name_norm,
                entry_id,
                source_id,
                root_id_str,
                tool,
                kind,
                scope,
                name,
                summary,
                locator,
                freshness,
                match_reason,
            ));
        }

        // Stable sort according to requested mode.
        match sort_mode {
            "recent" => {
                ranked.sort_by(|a, b| {
                    let la = usage_sort_map.get(&a.2).map(|v| v.1.as_str()).unwrap_or("");
                    let lb = usage_sort_map.get(&b.2).map(|v| v.1.as_str()).unwrap_or("");
                    lb.cmp(la)
                        .then_with(|| a.0.cmp(&b.0))
                        .then_with(|| a.1.cmp(&b.1))
                        .then_with(|| a.2.cmp(&b.2))
                });
            }
            "frequency" => {
                ranked.sort_by(|a, b| {
                    let ca = usage_sort_map.get(&a.2).map(|v| v.0).unwrap_or(0);
                    let cb = usage_sort_map.get(&b.2).map(|v| v.0).unwrap_or(0);
                    cb.cmp(&ca)
                        .then_with(|| a.0.cmp(&b.0))
                        .then_with(|| a.1.cmp(&b.1))
                        .then_with(|| a.2.cmp(&b.2))
                });
            }
            _ => {
                ranked.sort_by(|a, b| {
                    a.0.cmp(&b.0)
                        .then_with(|| a.1.cmp(&b.1))
                        .then_with(|| a.2.cmp(&b.2))
                });
            }
        }

        let total = ranked.len();
        let mut tag_stmt = conn.prepare("SELECT tag FROM entry_tags WHERE entry_id = ?1")?;
        let mut user_tag_stmt =
            conn.prepare("SELECT tag FROM user_tags WHERE entry_id = ?1 ORDER BY tag ASC")?;
        let mut fav_stmt =
            conn.prepare("SELECT 1 FROM entry_favorites WHERE entry_id = ?1 LIMIT 1")?;
        let mut usage_stmt = conn.prepare(
            "SELECT
                SUM(CASE WHEN event_type = 'view' THEN 1 ELSE 0 END),
                SUM(CASE WHEN event_type = 'copy' THEN 1 ELSE 0 END)
             FROM usage_events WHERE entry_id = ?1",
        )?;
        let mut act_stmt = conn.prepare(
            "SELECT id, kind, surface, text, rule_ref, copyable
             FROM actions WHERE entry_id = ?1 ORDER BY copyable DESC, id ASC LIMIT 1",
        )?;

        let mut page_items = Vec::with_capacity(page_size.min(total));
        for (
            _tier,
            _name_norm,
            entry_id,
            source_id,
            root_id_str,
            tool,
            kind,
            scope,
            name,
            summary,
            locator,
            freshness,
            match_reason,
        ) in ranked.into_iter().skip(offset).take(page_size)
        {
            let entry_tags: Vec<String> = tag_stmt
                .query_map(params![entry_id], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            let user_tags: Vec<String> = user_tag_stmt
                .query_map(params![entry_id], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            let is_favorite = fav_stmt
                .query_row(params![entry_id], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            let (view_count, copy_count): (u64, u64) =
                usage_stmt.query_row(params![entry_id], |r| {
                    let v: Option<i64> = r.get(0)?;
                    let c: Option<i64> = r.get(1)?;
                    Ok((v.unwrap_or(0) as u64, c.unwrap_or(0) as u64))
                })?;
            let primary_action = act_stmt
                .query_row(params![entry_id], |r| {
                    let aid: i64 = r.get(0)?;
                    let copyable: i64 = r.get(5)?;
                    Ok(ActionView {
                        action_id: aid.to_string(),
                        kind: r.get(1)?,
                        surface: r.get(2)?,
                        text: r.get(3)?,
                        rule_ref: r.get(4)?,
                        copyable: copyable != 0,
                    })
                })
                .optional()?;

            page_items.push(SearchEntryItem {
                entry_id: entry_id.to_string(),
                source_id: source_id.to_string(),
                root_id: root_id_str,
                tool,
                kind,
                scope,
                name,
                summary,
                locator,
                freshness,
                tags: entry_tags,
                user_tags,
                is_favorite,
                view_count,
                copy_count,
                match_reason,
                primary_action,
            });
        }

        let next_offset = offset + page_items.len();
        let next_cursor = if next_offset < total {
            Some(format!("{next_offset}:{rev_str}"))
        } else {
            None
        };

        Ok(SearchEntriesResponse {
            items: page_items,
            next_cursor,
            revision: rev_str,
            revision_reset,
        })
    }

    pub fn get_entry(&self, entry_id: i64) -> Result<EntryView, CatalogError> {
        let conn = self.lock_conn()?;
        let revision: i64 = conn.query_row(
            "SELECT revision FROM catalog_state WHERE singleton = 1",
            [],
            |r| r.get(0),
        )?;

        let row = conn
            .query_row(
                "SELECT e.id, e.source_id, s.root_id, s.tool, s.scope, e.kind, e.native_key,
                        e.locator, e.name, e.summary, e.version, e.presence, e.enabled, s.freshness
                 FROM entries e
                 JOIN sources s ON s.id = e.source_id
                 WHERE e.id = ?1",
                params![entry_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, Option<String>>(10)?,
                        r.get::<_, String>(11)?,
                        r.get::<_, String>(12)?,
                        r.get::<_, String>(13)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| {
                CatalogError::new(
                    "ENTRY_NOT_FOUND",
                    format!("Entry {entry_id} does not exist or its root was revoked."),
                    false,
                )
            })?;

        let mut tag_stmt = conn.prepare(
            "SELECT tag, rule_id, reason FROM entry_tags WHERE entry_id = ?1 ORDER BY tag ASC",
        )?;
        let tags = tag_stmt
            .query_map(params![entry_id], |r| {
                Ok(TagView {
                    tag: r.get(0)?,
                    rule_id: r.get(1)?,
                    reason: r.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut ev_stmt = conn
            .prepare("SELECT id, origin, ref FROM evidence WHERE entry_id = ?1 ORDER BY id ASC")?;
        let evidence = ev_stmt
            .query_map(params![entry_id], |r| {
                let id: i64 = r.get(0)?;
                Ok(EvidenceView {
                    id: id.to_string(),
                    origin: r.get(1)?,
                    reference: r.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut act_stmt = conn.prepare(
            "SELECT id, kind, surface, text, rule_ref, copyable
             FROM actions WHERE entry_id = ?1 ORDER BY id ASC",
        )?;
        let actions = act_stmt
            .query_map(params![entry_id], |r| {
                let id: i64 = r.get(0)?;
                let copyable: i64 = r.get(5)?;
                Ok(ActionView {
                    action_id: id.to_string(),
                    kind: r.get(1)?,
                    surface: r.get(2)?,
                    text: r.get(3)?,
                    rule_ref: r.get(4)?,
                    copyable: copyable != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut user_tag_stmt =
            conn.prepare("SELECT tag FROM user_tags WHERE entry_id = ?1 ORDER BY tag ASC")?;
        let user_tags = user_tag_stmt
            .query_map(params![entry_id], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;

        let is_favorite = conn
            .query_row(
                "SELECT 1 FROM entry_favorites WHERE entry_id = ?1 LIMIT 1",
                params![entry_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);

        let (view_count, copy_count): (u64, u64) = conn.query_row(
            "SELECT
                SUM(CASE WHEN event_type = 'view' THEN 1 ELSE 0 END),
                SUM(CASE WHEN event_type = 'copy' THEN 1 ELSE 0 END)
             FROM usage_events WHERE entry_id = ?1",
            params![entry_id],
            |r| {
                let v: Option<i64> = r.get(0)?;
                let c: Option<i64> = r.get(1)?;
                Ok((v.unwrap_or(0) as u64, c.unwrap_or(0) as u64))
            },
        )?;

        Ok(EntryView {
            entry_id: row.0.to_string(),
            source_id: row.1.to_string(),
            root_id: row.2.to_string(),
            tool: row.3,
            scope: row.4,
            kind: row.5,
            native_key: row.6,
            locator: row.7,
            name: row.8,
            summary: row.9,
            version: row.10,
            presence: row.11,
            enabled: row.12,
            freshness: row.13,
            is_favorite,
            user_tags,
            view_count,
            copy_count,
            tags,
            evidence,
            actions,
            revision: revision.to_string(),
        })
    }

    pub fn set_favorite(
        &self,
        entry_id: i64,
        favorite: bool,
    ) -> Result<(bool, String), CatalogError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM entries WHERE id = ?1",
                params![entry_id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(CatalogError::new(
                "ENTRY_NOT_FOUND",
                format!("Entry {entry_id} does not exist or its root was revoked."),
                false,
            ));
        }

        if favorite {
            let now = utc_now_sortable();
            tx.execute(
                "INSERT INTO entry_favorites (entry_id, created_at) VALUES (?1, ?2)
                 ON CONFLICT(entry_id) DO NOTHING",
                params![entry_id, now],
            )?;
        } else {
            tx.execute(
                "DELETE FROM entry_favorites WHERE entry_id = ?1",
                params![entry_id],
            )?;
        }
        let rev = bump_revision(&tx)?;
        tx.commit()?;
        Ok((favorite, rev.to_string()))
    }

    pub fn add_user_tag(
        &self,
        entry_id: i64,
        raw_tag: &str,
    ) -> Result<(Vec<String>, String), CatalogError> {
        let tag = raw_tag.trim();
        if tag.is_empty() || tag.chars().count() > 32 || tag.chars().any(|c| c.is_control()) {
            return Err(CatalogError::new(
                "INVALID_ARGUMENT",
                "个人标签长度需为 1-32 个可见字符，且不得包含控制字符。",
                false,
            ));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM entries WHERE id = ?1",
                params![entry_id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(CatalogError::new(
                "ENTRY_NOT_FOUND",
                format!("Entry {entry_id} does not exist or its root was revoked."),
                false,
            ));
        }

        let now = utc_now_sortable();
        tx.execute(
            "INSERT INTO user_tags (entry_id, tag, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(entry_id, tag) DO NOTHING",
            params![entry_id, tag, now],
        )?;
        sync_entry_fts_with_user_tags(&tx, entry_id, None)?;

        let mut stmt =
            tx.prepare("SELECT tag FROM user_tags WHERE entry_id = ?1 ORDER BY tag ASC")?;
        let tags = stmt
            .query_map(params![entry_id], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        drop(stmt);

        let rev = bump_revision(&tx)?;
        tx.commit()?;
        Ok((tags, rev.to_string()))
    }

    pub fn remove_user_tag(
        &self,
        entry_id: i64,
        raw_tag: &str,
    ) -> Result<(Vec<String>, String), CatalogError> {
        let tag = raw_tag.trim();
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM entries WHERE id = ?1",
                params![entry_id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(CatalogError::new(
                "ENTRY_NOT_FOUND",
                format!("Entry {entry_id} does not exist or its root was revoked."),
                false,
            ));
        }

        tx.execute(
            "DELETE FROM user_tags WHERE entry_id = ?1 AND tag = ?2",
            params![entry_id, tag],
        )?;
        sync_entry_fts_with_user_tags(&tx, entry_id, Some(tag))?;

        let mut stmt =
            tx.prepare("SELECT tag FROM user_tags WHERE entry_id = ?1 ORDER BY tag ASC")?;
        let tags = stmt
            .query_map(params![entry_id], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        drop(stmt);

        let rev = bump_revision(&tx)?;
        tx.commit()?;
        Ok((tags, rev.to_string()))
    }

    pub fn record_usage_event(
        &self,
        entry_id: i64,
        event_type: &str,
    ) -> Result<String, CatalogError> {
        if event_type != "view" && event_type != "copy" {
            return Err(CatalogError::new(
                "INVALID_ARGUMENT",
                "eventType must be 'view' or 'copy'.",
                false,
            ));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM entries WHERE id = ?1",
                params![entry_id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(CatalogError::new(
                "ENTRY_NOT_FOUND",
                format!("Entry {entry_id} does not exist or its root was revoked."),
                false,
            ));
        }

        let now = utc_now_sortable();
        tx.execute(
            "INSERT INTO usage_events (entry_id, event_type, occurred_at) VALUES (?1, ?2, ?3)",
            params![entry_id, event_type, now],
        )?;
        let rev: i64 = tx.query_row(
            "SELECT revision FROM catalog_state WHERE singleton = 1",
            [],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(rev.to_string())
    }

    pub fn get_usage_overview(&self, limit: usize) -> Result<UsageOverview, CatalogError> {
        let cap = limit.clamp(1, 50) as i64;
        let conn = self.lock_conn()?;
        let revision: i64 = conn.query_row(
            "SELECT revision FROM catalog_state WHERE singleton = 1",
            [],
            |r| r.get(0),
        )?;
        let (total_views, total_copies): (u64, u64) = conn.query_row(
            "SELECT
                SUM(CASE WHEN event_type = 'view' THEN 1 ELSE 0 END),
                SUM(CASE WHEN event_type = 'copy' THEN 1 ELSE 0 END)
             FROM usage_events",
            [],
            |r| {
                let v: Option<i64> = r.get(0)?;
                let c: Option<i64> = r.get(1)?;
                Ok((v.unwrap_or(0) as u64, c.unwrap_or(0) as u64))
            },
        )?;

        let fetch_ranked = |order_clause: &str| -> Result<Vec<UsageStatsItem>, CatalogError> {
            let sql = format!(
                "SELECT
                    e.id, s.tool, e.kind, s.scope, e.name, e.summary,
                    EXISTS(SELECT 1 FROM entry_favorites f WHERE f.entry_id = e.id),
                    SUM(CASE WHEN u.event_type = 'view' THEN 1 ELSE 0 END) AS view_cnt,
                    SUM(CASE WHEN u.event_type = 'copy' THEN 1 ELSE 0 END) AS copy_cnt,
                    COUNT(*) AS total_cnt,
                    (SELECT u2.event_type FROM usage_events u2 WHERE u2.entry_id = e.id ORDER BY u2.occurred_at DESC, u2.id DESC LIMIT 1) AS last_type,
                    MAX(u.occurred_at) AS last_at,
                    MAX(u.id) AS last_id
                 FROM usage_events u
                 JOIN entries e ON e.id = u.entry_id
                 JOIN sources s ON s.id = e.source_id
                 GROUP BY e.id
                 ORDER BY {order_clause}
                 LIMIT ?1"
            );
            let mut stmt = conn.prepare(&sql)?;
            let mut ut_stmt =
                conn.prepare("SELECT tag FROM user_tags WHERE entry_id = ?1 ORDER BY tag ASC")?;
            let rows = stmt.query_map(params![cap], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, i64>(6)? != 0,
                    r.get::<_, i64>(7)? as u64,
                    r.get::<_, i64>(8)? as u64,
                    r.get::<_, i64>(9)? as u64,
                    r.get::<_, String>(10)?,
                    r.get::<_, String>(11)?,
                ))
            })?;
            let mut items = Vec::new();
            for row in rows {
                let (
                    entry_id,
                    tool,
                    kind,
                    scope,
                    name,
                    summary,
                    is_favorite,
                    view_count,
                    copy_count,
                    total_count,
                    last_event_type,
                    last_occurred_at,
                ) = row?;
                let user_tags = ut_stmt
                    .query_map(params![entry_id], |r| r.get(0))?
                    .collect::<Result<Vec<String>, _>>()?;
                items.push(UsageStatsItem {
                    entry_id: entry_id.to_string(),
                    tool,
                    kind,
                    scope,
                    name,
                    summary,
                    is_favorite,
                    user_tags,
                    view_count,
                    copy_count,
                    total_count,
                    last_event_type,
                    last_occurred_at,
                });
            }
            Ok(items)
        };

        let recent_items = fetch_ranked("last_at DESC, last_id DESC")?;
        let frequent_items = fetch_ranked("total_cnt DESC, last_at DESC, last_id DESC")?;

        Ok(UsageOverview {
            metric_scope: USAGE_METRIC_SCOPE.to_string(),
            total_views,
            total_copies,
            recent_items,
            frequent_items,
            revision: revision.to_string(),
        })
    }

    pub fn clear_usage_history(&self) -> Result<String, CatalogError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM usage_events", [])?;
        let rev = bump_revision(&tx)?;
        tx.commit()?;
        Ok(rev.to_string())
    }

    pub fn get_root_watch_settings(&self) -> Result<Vec<RootWatchSetting>, CatalogError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT r.id, COALESCE(w.enabled, 0), COALESCE(w.debounce_ms, 500)
             FROM roots r
             LEFT JOIN root_watch_settings w ON w.root_id = r.id
             ORDER BY r.id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let id: i64 = r.get(0)?;
            let enabled: i64 = r.get(1)?;
            let debounce_ms: i64 = r.get(2)?;
            Ok(RootWatchSetting {
                root_id: id.to_string(),
                enabled: enabled != 0,
                debounce_ms: debounce_ms.max(100) as u64,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(CatalogError::from)
    }

    pub fn set_root_watch_setting(
        &self,
        root_id: i64,
        enabled: bool,
        debounce_ms: u64,
    ) -> Result<RootWatchSetting, CatalogError> {
        let clamped = debounce_ms.clamp(100, 10_000);
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM roots WHERE id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(CatalogError::new(
                "ROOT_NOT_FOUND",
                format!("Authorized root {root_id} does not exist."),
                false,
            ));
        }
        tx.execute(
            "INSERT INTO root_watch_settings (root_id, enabled, debounce_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(root_id) DO UPDATE
               SET enabled = excluded.enabled, debounce_ms = excluded.debounce_ms",
            params![root_id, if enabled { 1 } else { 0 }, clamped as i64],
        )?;
        tx.commit()?;
        Ok(RootWatchSetting {
            root_id: root_id.to_string(),
            enabled,
            debounce_ms: clamped,
        })
    }

    pub fn get_guide(&self, entry_id: i64) -> Result<GuideView, CatalogError> {
        let entry = self.get_entry(entry_id)?;
        let conn = self.lock_conn()?;
        let mut sec_stmt = conn.prepare(
            "SELECT g.position, g.title, g.body, ev.origin, ev.ref
             FROM guide_sections g
             JOIN evidence ev ON ev.entry_id = g.entry_id AND ev.id = g.evidence_id
             WHERE g.entry_id = ?1
             ORDER BY g.position ASC",
        )?;
        let sections = sec_stmt
            .query_map(params![entry_id], |r| {
                Ok(GuideSectionView {
                    position: r.get(0)?,
                    title: r.get(1)?,
                    body: r.get(2)?,
                    origin: r.get(3)?,
                    reference: r.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(GuideView {
            entry_id: entry.entry_id,
            tool: entry.tool,
            scope: entry.scope,
            kind: entry.kind,
            name: entry.name,
            summary: entry.summary,
            locator: entry.locator,
            freshness: entry.freshness,
            sections,
            actions: entry.actions,
            revision: entry.revision,
        })
    }

    pub fn get_action_for_copy(&self, action_id: i64) -> Result<ActionCopyLookup, CatalogError> {
        let conn = self.lock_conn()?;
        let current_revision: i64 = conn.query_row(
            "SELECT revision FROM catalog_state WHERE singleton = 1",
            [],
            |r| r.get(0),
        )?;

        conn.query_row(
            "SELECT a.id, a.entry_id, e.kind, e.enabled, s.freshness,
                    a.kind, a.surface, a.text, a.rule_ref, a.copyable
             FROM actions a
             JOIN entries e ON e.id = a.entry_id
             JOIN sources s ON s.id = e.source_id
             WHERE a.id = ?1",
            params![action_id],
            |r| {
                let copyable: i64 = r.get(9)?;
                Ok(ActionCopyLookup {
                    action_id: r.get(0)?,
                    entry_id: r.get(1)?,
                    entry_kind: r.get(2)?,
                    entry_enabled: r.get(3)?,
                    source_freshness: r.get(4)?,
                    action_kind: r.get(5)?,
                    surface: r.get(6)?,
                    text: r.get(7)?,
                    rule_ref: r.get(8)?,
                    copyable: copyable != 0,
                    current_revision,
                })
            },
        )
        .optional()?
        .ok_or_else(|| {
            CatalogError::new(
                "ACTION_NOT_FOUND",
                format!("Action {action_id} does not exist or its root was revoked."),
                false,
            )
        })
    }

    pub fn get_preference(&self, key: &str) -> Result<Option<String>, CatalogError> {
        let conn = self.lock_conn()?;
        let val = conn
            .query_row(
                "SELECT value_json FROM preferences WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val)
    }

    pub fn set_preference(&self, key: &str, value_json: &str) -> Result<(), CatalogError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO preferences (key, value_json) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            params![key, value_json],
        )?;
        Ok(())
    }

    pub fn check_integrity(&self) -> Result<IntegrityReport, CatalogError> {
        let conn = self.lock_conn()?;
        let sqlite_version: String = conn.query_row("SELECT sqlite_version()", [], |r| r.get(0))?;

        let mut fk_stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let fk_count = fk_stmt.query_map([], |_| Ok(()))?.count();

        let mut int_stmt = conn.prepare("PRAGMA integrity_check")?;
        let messages: Vec<String> = int_stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let integrity_ok = messages.len() == 1 && messages[0].eq_ignore_ascii_case("ok");

        Ok(IntegrityReport {
            sqlite_version,
            foreign_key_violations: fk_count,
            integrity_ok,
            integrity_messages: messages,
        })
    }

    /// Create a consistent SQLite backup using the native SQLite Backup API.
    pub fn create_consistent_backup(&self, dest_path: &Path) -> Result<(), CatalogError> {
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                CatalogError::new(
                    "IO_ERROR",
                    format!("Failed to create backup dir: {e}"),
                    false,
                )
            })?;
        }
        let src = self.lock_conn()?;
        let mut dst = Connection::open(dest_path)?;
        let backup = backup::Backup::new(&src, &mut dst)?;
        backup.run_to_completion(64, Duration::from_millis(5), None)?;
        Ok(())
    }

    /// Rebuild index independently while preserving all currently authorized roots & preferences.
    pub fn rebuild_index(&self) -> Result<i64, CatalogError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM sources", [])?;
        tx.execute("DELETE FROM scan_runs", [])?;
        let new_rev = bump_revision(&tx)?;
        tx.commit()?;
        Ok(new_rev)
    }

    /// Restore catalog data from an old backup ONLY for roots that are STILL currently authorized.
    /// Revoked roots and any sources depending on them via `source_grants` are strictly excluded.
    pub fn restore_from_backup_respecting_grants(
        &self,
        backup_path: &Path,
    ) -> Result<usize, CatalogError> {
        let backup_conn = Connection::open(backup_path)?;
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        // Build map of currently authorized canonical_key -> live root_id.
        let mut live_roots: HashMap<String, i64> = HashMap::new();
        {
            let mut stmt = tx.prepare("SELECT id, canonical_key FROM roots")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, key) = row?;
                live_roots.insert(key, id);
            }
        }

        // Map backup root_id -> live root_id ONLY if still authorized.
        let mut backup_to_live_root: HashMap<i64, i64> = HashMap::new();
        {
            let mut stmt = backup_conn.prepare("SELECT id, canonical_key FROM roots")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (old_id, key) = row?;
                if let Some(&live_id) = live_roots.get(&key) {
                    backup_to_live_root.insert(old_id, live_id);
                }
            }
        }

        // Clear existing derived catalog data before restoring authorized subset.
        tx.execute("DELETE FROM sources", [])?;

        let mut restored_entries = 0usize;
        let mut src_stmt = backup_conn.prepare(
            "SELECT id, root_id, tool, scope, profile, partition_key, last_good_at, freshness, fingerprint
             FROM sources",
        )?;
        let src_rows = src_stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, Option<String>>(8)?,
            ))
        })?;

        for src in src_rows {
            let (
                old_source_id,
                old_root_id,
                tool,
                scope,
                profile,
                partition_key,
                last_good_at,
                freshness,
                fingerprint,
            ) = src?;

            // Primary root must still be authorized.
            let Some(&live_root_id) = backup_to_live_root.get(&old_root_id) else {
                continue;
            };

            // Every extra source_grant root must ALSO still be authorized.
            let mut grant_stmt =
                backup_conn.prepare("SELECT root_id FROM source_grants WHERE source_id = ?1")?;
            let extra_old_roots: Vec<i64> = grant_stmt
                .query_map(params![old_source_id], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            if extra_old_roots
                .iter()
                .any(|old_r| !backup_to_live_root.contains_key(old_r))
            {
                continue;
            }

            tx.execute(
                "INSERT INTO sources (root_id, tool, scope, profile, partition_key, last_good_at, freshness, fingerprint)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    live_root_id,
                    tool,
                    scope,
                    profile,
                    partition_key,
                    last_good_at,
                    freshness,
                    fingerprint
                ],
            )?;
            let live_source_id = tx.last_insert_rowid();

            for old_r in extra_old_roots {
                if let Some(&live_r) = backup_to_live_root.get(&old_r) {
                    tx.execute(
                        "INSERT OR IGNORE INTO source_grants (source_id, root_id) VALUES (?1, ?2)",
                        params![live_source_id, live_r],
                    )?;
                }
            }

            let mut e_stmt = backup_conn.prepare(
                "SELECT id, kind, native_key, locator, name, name_norm, summary, version, presence, enabled
                 FROM entries WHERE source_id = ?1",
            )?;
            let e_rows = e_stmt.query_map(params![old_source_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                ))
            })?;

            for e_row in e_rows {
                let (
                    old_entry_id,
                    kind,
                    native_key,
                    locator,
                    name,
                    name_norm,
                    summary,
                    version,
                    presence,
                    enabled,
                ) = e_row?;

                tx.execute(
                    "INSERT INTO entries
                     (source_id, kind, native_key, locator, name, name_norm, summary, version, presence, enabled)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        live_source_id,
                        kind,
                        native_key,
                        locator,
                        name,
                        name_norm,
                        summary,
                        version,
                        presence,
                        enabled
                    ],
                )?;
                let live_entry_id = tx.last_insert_rowid();

                let fts_row: Option<(String, String, String)> = backup_conn
                    .query_row(
                        "SELECT name_norm, alias_tags, summary_norm FROM entry_fts WHERE rowid = ?1",
                        params![old_entry_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()?;
                if let Some((fn_norm, alias_tags, sum_norm)) = fts_row {
                    tx.execute(
                        "INSERT INTO entry_fts (rowid, name_norm, alias_tags, summary_norm)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![live_entry_id, fn_norm, alias_tags, sum_norm],
                    )?;
                }

                restored_entries += 1;
            }
        }

        bump_revision(&tx)?;
        tx.commit()?;
        Ok(restored_entries)
    }

    fn purge_backups_containing_root(&self, canonical_key: &str) -> Result<usize, CatalogError> {
        if !self.backup_dir.is_dir() {
            return Ok(0);
        }
        let mut purged = 0usize;
        for entry in fs::read_dir(&self.backup_dir)
            .map_err(|e| CatalogError::new("IO_ERROR", e.to_string(), false))?
            .flatten()
        {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("sqlite3") {
                continue;
            }
            let contains = Connection::open(&path)
                .ok()
                .and_then(|c| {
                    c.query_row(
                        "SELECT 1 FROM roots WHERE canonical_key = ?1 LIMIT 1",
                        params![canonical_key],
                        |_| Ok(true),
                    )
                    .optional()
                    .ok()
                    .flatten()
                })
                .unwrap_or(false);
            if contains && fs::remove_file(&path).is_ok() {
                purged += 1;
            }
        }
        Ok(purged)
    }
}

fn utc_now_sortable() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("epoch:{:012}.{:09}Z", dur.as_secs(), dur.subsec_nanos())
}

fn sync_entry_fts_with_user_tags(
    tx: &Transaction<'_>,
    entry_id: i64,
    removed_tag: Option<&str>,
) -> Result<(), CatalogError> {
    let row: Option<(String, String)> = tx
        .query_row(
            "SELECT name_norm, summary FROM entries WHERE id = ?1",
            params![entry_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((name_norm, summary)) = row else {
        return Ok(());
    };

    let existing_alias: String = tx
        .query_row(
            "SELECT alias_tags FROM entry_fts WHERE rowid = ?1",
            params![entry_id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_default();

    let mut auto_stmt =
        tx.prepare("SELECT tag FROM entry_tags WHERE entry_id = ?1 ORDER BY tag ASC")?;
    let auto_tags: HashSet<String> = auto_stmt
        .query_map(params![entry_id], |r| r.get::<_, String>(0))?
        .flatten()
        .map(|t| t.to_lowercase())
        .collect();
    drop(auto_stmt);

    let mut user_stmt =
        tx.prepare("SELECT tag FROM user_tags WHERE entry_id = ?1 ORDER BY tag ASC")?;
    let user_tags: Vec<String> = user_stmt
        .query_map(params![entry_id], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(user_stmt);

    let removed_lower = removed_tag.map(|t| t.to_lowercase());
    let mut tokens: Vec<String> = existing_alias
        .split_whitespace()
        .filter(|tok| {
            let low = tok.to_lowercase();
            if let Some(ref rem) = removed_lower
                && &low == rem
                && !auto_tags.contains(&low)
            {
                return false;
            }
            true
        })
        .map(|s| s.to_string())
        .collect();

    let mut seen: HashSet<String> = tokens.iter().map(|t| t.to_lowercase()).collect();
    for t in auto_tags
        .iter()
        .cloned()
        .chain(user_tags.iter().map(|u| u.to_lowercase()))
    {
        if seen.insert(t.clone()) {
            tokens.push(t);
        }
    }
    let alias_tags = tokens.join(" ");

    tx.execute("DELETE FROM entry_fts WHERE rowid = ?1", params![entry_id])?;
    tx.execute(
        "INSERT INTO entry_fts (rowid, name_norm, alias_tags, summary_norm)
         VALUES (?1, ?2, ?3, ?4)",
        params![entry_id, name_norm, alias_tags, summary.to_lowercase()],
    )?;
    Ok(())
}

fn bump_revision(tx: &Transaction<'_>) -> Result<i64, CatalogError> {
    tx.execute(
        "UPDATE catalog_state SET revision = revision + 1 WHERE singleton = 1",
        [],
    )?;
    let rev: i64 = tx.query_row(
        "SELECT revision FROM catalog_state WHERE singleton = 1",
        [],
        |r| r.get(0),
    )?;
    Ok(rev)
}
