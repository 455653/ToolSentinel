//! T09: Partitioned read-only scan scheduler, in-flight job reuse, cancellation,
//! failure snapshot preservation (`stale`), and commit-time race guards.

use crate::adapters::claude_code::scan_claude_code;
use crate::adapters::codex::scan_codex;
use crate::adapters::deepseek_harness::scan_deepseek_harness;
use crate::adapters::{
    AdapterContext, AdapterDiagnostic, AdapterOutput, AdapterScope, CoverageCell, CoverageStatus,
};
use crate::catalog::db::{CatalogDb, EntryUpsertInput, ScanResultRowInput, SourcePublishRequest};
use crate::classify::classify_entry;
use crate::guides::generate_guide;
use crate::model::{IpcError, RootRole, ToolId};
use crate::roots::RestrictedReader;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_FINISHED_REPORTS: usize = 20;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartScanRequest {
    pub root_ids: Vec<String>,
    #[serde(default)]
    pub tools: Vec<ToolId>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub host_version_hints: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StartScanResponse {
    pub job_id: String,
    pub reused: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CancelScanResponse {
    pub job_id: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    pub job_id: String,
    pub status: String,
    pub counts: BTreeMap<String, usize>,
    pub coverage: Vec<CoverageCell>,
    pub diagnostics: Vec<AdapterDiagnostic>,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct JobSignature {
    root_ids: Vec<i64>,
    tools: Vec<String>,
}

struct ActiveJob {
    job_id: String,
}

pub struct ScanManager {
    catalog: Arc<CatalogDb>,
    next_job_seq: AtomicU64,
    in_flight: Mutex<HashMap<JobSignature, ActiveJob>>,
    active_by_id: Mutex<HashMap<String, Arc<AtomicBool>>>,
    reports: Mutex<VecDeque<ScanReport>>,
}

impl ScanManager {
    pub fn new(catalog: Arc<CatalogDb>) -> Self {
        Self {
            catalog,
            next_job_seq: AtomicU64::new(1),
            in_flight: Mutex::new(HashMap::new()),
            active_by_id: Mutex::new(HashMap::new()),
            reports: Mutex::new(VecDeque::new()),
        }
    }

    fn utc_now_iso() -> String {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("epoch:{secs}Z")
    }

    /// Validate and start (or reuse) a background scan job.
    pub fn start_scan(&self, req: StartScanRequest) -> Result<StartScanResponse, IpcError> {
        let (root_ids, tools) = self.validate_request(&req)?;
        let sig = JobSignature {
            root_ids: root_ids.clone(),
            tools: tools.iter().map(|t| t.as_str().to_string()).collect(),
        };

        {
            let guard = self.in_flight.lock().unwrap();
            if let Some(existing) = guard.get(&sig) {
                return Ok(StartScanResponse {
                    job_id: existing.job_id.clone(),
                    reused: true,
                });
            }
        }

        let seq = self.next_job_seq.fetch_add(1, Ordering::Relaxed);
        let job_id = format!("scan-{seq}");
        let cancel = Arc::new(AtomicBool::new(false));

        {
            let mut guard = self.in_flight.lock().unwrap();
            guard.insert(
                sig.clone(),
                ActiveJob {
                    job_id: job_id.clone(),
                },
            );
        }
        {
            let mut active = self.active_by_id.lock().unwrap();
            active.insert(job_id.clone(), Arc::clone(&cancel));
        }

        let report = self.run_scan_partitions(
            &job_id,
            &root_ids,
            &tools,
            req.profile.as_deref(),
            &req.host_version_hints,
            &cancel,
        );

        {
            let mut guard = self.in_flight.lock().unwrap();
            guard.remove(&sig);
        }
        {
            let mut active = self.active_by_id.lock().unwrap();
            active.remove(&job_id);
        }

        self.store_report(report);

        Ok(StartScanResponse {
            job_id,
            reused: false,
        })
    }

    /// Execute a synchronous scan returning the full `ScanReport` (used by tests & thin panel).
    pub fn scan_sync(
        &self,
        req: StartScanRequest,
        cancel: Arc<AtomicBool>,
    ) -> Result<ScanReport, IpcError> {
        let (root_ids, tools) = self.validate_request(&req)?;
        let seq = self.next_job_seq.fetch_add(1, Ordering::Relaxed);
        let job_id = format!("scan-{seq}");
        let report = self.run_scan_partitions(
            &job_id,
            &root_ids,
            &tools,
            req.profile.as_deref(),
            &req.host_version_hints,
            &cancel,
        );
        self.store_report(report.clone());
        Ok(report)
    }

    /// Register a simulated in-flight job to verify deduplication (`reused: true`) and cancellation.
    pub fn register_simulated_in_flight(
        &self,
        root_ids: Vec<i64>,
        tools: Vec<ToolId>,
    ) -> (String, Arc<AtomicBool>) {
        let mut sorted_roots = root_ids;
        sorted_roots.sort();
        sorted_roots.dedup();
        let mut sorted_tools: Vec<String> = tools.iter().map(|t| t.as_str().to_string()).collect();
        sorted_tools.sort();
        sorted_tools.dedup();

        let seq = self.next_job_seq.fetch_add(1, Ordering::Relaxed);
        let job_id = format!("scan-{seq}");
        let cancel = Arc::new(AtomicBool::new(false));
        let sig = JobSignature {
            root_ids: sorted_roots,
            tools: sorted_tools,
        };
        self.in_flight.lock().unwrap().insert(
            sig,
            ActiveJob {
                job_id: job_id.clone(),
            },
        );
        self.active_by_id
            .lock()
            .unwrap()
            .insert(job_id.clone(), Arc::clone(&cancel));
        (job_id, cancel)
    }

    pub fn cancel_scan(&self, job_id: &str) -> Result<CancelScanResponse, IpcError> {
        if let Some(flag) = self.active_by_id.lock().unwrap().get(job_id) {
            flag.store(true, Ordering::Relaxed);
            return Ok(CancelScanResponse {
                job_id: job_id.to_string(),
                status: "cancelling".to_string(),
            });
        }
        Err(IpcError::new(
            "JOB_NOT_FOUND",
            format!("Active scan job '{job_id}' not found."),
            false,
        ))
    }

    pub fn get_scan_report(&self, job_id: Option<&str>) -> Result<ScanReport, IpcError> {
        let reports = self.reports.lock().unwrap();
        if let Some(target_id) = job_id {
            if let Some(found) = reports.iter().find(|r| r.job_id == target_id) {
                return Ok(found.clone());
            }
            return Err(IpcError::new(
                "JOB_NOT_FOUND",
                format!("Scan report '{target_id}' not found."),
                false,
            ));
        }

        if let Some(latest) = reports.back() {
            return Ok(latest.clone());
        }

        let rev = self
            .catalog
            .current_revision()
            .map(|r| r.to_string())
            .unwrap_or_else(|_| "0".to_string());
        Ok(ScanReport {
            job_id: String::new(),
            status: "idle".to_string(),
            counts: BTreeMap::new(),
            coverage: Vec::new(),
            diagnostics: Vec::new(),
            revision: rev,
        })
    }

    fn validate_request(
        &self,
        req: &StartScanRequest,
    ) -> Result<(Vec<i64>, Vec<ToolId>), IpcError> {
        if req.root_ids.is_empty() {
            return Err(IpcError::new(
                "EMPTY_SELECTION",
                "At least one authorized root must be selected to scan.",
                false,
            ));
        }

        let mut root_ids = Vec::with_capacity(req.root_ids.len());
        for raw in &req.root_ids {
            let parsed: i64 = raw.parse().map_err(|_| {
                IpcError::new(
                    "INVALID_ARGUMENT",
                    format!("Invalid root ID '{raw}'."),
                    false,
                )
            })?;
            let exists = self
                .catalog
                .get_root_by_id(parsed)
                .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;
            if exists.is_none() {
                return Err(IpcError::new(
                    "ROOT_NOT_FOUND",
                    format!("Root '{raw}' is not authorized."),
                    false,
                ));
            }
            root_ids.push(parsed);
        }
        root_ids.sort();
        root_ids.dedup();

        let mut tools = if req.tools.is_empty() {
            vec![ToolId::Codex, ToolId::ClaudeCode, ToolId::DeepseekHarness]
        } else {
            req.tools.clone()
        };
        tools.sort_by_key(|t| t.as_str());
        tools.dedup();

        Ok((root_ids, tools))
    }

    fn store_report(&self, report: ScanReport) {
        let mut guard = self.reports.lock().unwrap();
        guard.push_back(report);
        while guard.len() > MAX_FINISHED_REPORTS {
            guard.pop_front();
        }
    }

    fn discover_dsh_profiles(root_path: &Path) -> Vec<String> {
        let mut found = std::collections::BTreeSet::new();
        for rel in [Path::new("profiles"), Path::new(".dsh\\profiles")] {
            let dir = root_path.join(rel);
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
                    continue;
                };
                if name.starts_with('.') || name.trim().is_empty() {
                    continue;
                }
                if p.join("package.json").is_file() || p.join("cordis.patch.yml").is_file() {
                    found.insert(name);
                }
            }
        }
        if found.is_empty() {
            vec!["default".to_string()]
        } else {
            found.into_iter().collect()
        }
    }

    fn run_scan_partitions(
        &self,
        job_id: &str,
        root_ids: &[i64],
        tools: &[ToolId],
        requested_profile: Option<&str>,
        host_version_hints: &BTreeMap<String, String>,
        cancel: &Arc<AtomicBool>,
    ) -> ScanReport {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut all_coverage = Vec::new();
        let mut all_diagnostics = Vec::new();
        let mut status = "completed".to_string();

        let Ok(run_id) = self.catalog.begin_scan_run(&Self::utc_now_iso()) else {
            return ScanReport {
                job_id: job_id.to_string(),
                status: "failed".to_string(),
                counts,
                coverage: all_coverage,
                diagnostics: all_diagnostics,
                revision: self
                    .catalog
                    .current_revision()
                    .map(|r| r.to_string())
                    .unwrap_or_else(|_| "0".to_string()),
            };
        };

        for &root_id in root_ids {
            if cancel.load(Ordering::Relaxed) {
                status = "cancelled".to_string();
                break;
            }

            let Ok(Some(root)) = self.catalog.get_root_by_id(root_id) else {
                continue;
            };
            let scope = match root.role {
                RootRole::Global => AdapterScope::Global,
                RootRole::Project | RootRole::Additional => AdapterScope::Project,
            };

            let reader =
                match RestrictedReader::new(Path::new(&root.display_path), Arc::clone(cancel)) {
                    Ok(r) => r,
                    Err(e) => {
                        all_diagnostics.push(AdapterDiagnostic {
                            kind: crate::model::ExtensionKind::Skill,
                            scope,
                            locator: root.display_path.clone(),
                            code: e.code.to_string(),
                            message: e.message,
                            retryable: e.retryable,
                        });
                        continue;
                    }
                };

            for &tool in tools {
                if cancel.load(Ordering::Relaxed) {
                    status = "cancelled".to_string();
                    break;
                }

                let profiles_to_scan: Vec<String> = if tool == ToolId::DeepseekHarness {
                    match requested_profile {
                        Some(p) if !p.trim().is_empty() => vec![p.trim().to_string()],
                        _ => Self::discover_dsh_profiles(&reader.root().canonical_path),
                    }
                } else {
                    vec![String::new()]
                };

                for (profile_idx, eff_profile) in profiles_to_scan.iter().enumerate() {
                    if cancel.load(Ordering::Relaxed) {
                        status = "cancelled".to_string();
                        break;
                    }

                    let Ok((source_id, epoch)) = self.catalog.register_source_request(
                        root_id,
                        tool,
                        scope.as_str(),
                        eff_profile,
                        "default",
                        run_id,
                    ) else {
                        continue;
                    };

                    let mut ctx = AdapterContext::new(root.id.clone(), scope);
                    ctx.profile = eff_profile.clone();
                    ctx.host_version_hint = host_version_hints.get(tool.as_str()).cloned();

                    let mut output: AdapterOutput = match tool {
                        ToolId::Codex => scan_codex(&reader, &ctx),
                        ToolId::ClaudeCode => scan_claude_code(&reader, &ctx),
                        ToolId::DeepseekHarness => scan_deepseek_harness(&reader, &ctx),
                    };

                    // When multiple DSH profiles coexist under one root, emit shared root-level skills only once.
                    if tool == ToolId::DeepseekHarness && profile_idx > 0 {
                        output
                            .records
                            .retain(|r| r.kind != crate::model::ExtensionKind::Skill);
                    }

                    // Re-check cancellation right before committing this partition.
                    if cancel.load(Ordering::Relaxed) {
                        status = "cancelled".to_string();
                        break;
                    }

                    let any_failed = output
                        .coverage
                        .iter()
                        .any(|c| c.coverage == CoverageStatus::Failed);

                    let scan_result_rows: Vec<ScanResultRowInput> = output
                        .coverage
                        .iter()
                        .map(|c| ScanResultRowInput {
                            kind: c.kind,
                            coverage: format!("{:?}", c.coverage).to_lowercase(),
                            found_count: c.found_count.map(|n| n as i64),
                            diagnostic_code: c.diagnostic_code.clone(),
                        })
                        .collect();

                    all_coverage.extend(output.coverage.clone());
                    all_diagnostics.extend(output.diagnostics.clone());

                    if any_failed && output.records.is_empty() {
                        // Preserve previous good snapshot and mark stale (Ch.11 & Ch.20)!
                        let _ =
                            self.catalog
                                .mark_source_stale(source_id, run_id, &scan_result_rows);
                        continue;
                    }

                    let upserts: Vec<EntryUpsertInput> = output
                        .records
                        .iter()
                        .map(|rec| {
                            let guide = generate_guide(rec);
                            let titles: Vec<&str> =
                                guide.sections.iter().map(|s| s.title.as_str()).collect();
                            let classified = classify_entry(&rec.name, &guide.summary, &titles);
                            EntryUpsertInput {
                                kind: rec.kind,
                                native_key: rec.native_key.clone(),
                                locator: rec.locator.clone(),
                                name: rec.name.clone(),
                                name_norm: rec.name.to_lowercase(),
                                summary: guide.summary,
                                version: rec.version.clone(),
                                presence: rec.presence,
                                enabled: rec.enabled,
                                alias_tags: classified.alias_tags_text,
                                evidence: guide.evidence,
                                tags: classified.tags,
                                guide_sections: guide.sections,
                                actions: guide.actions,
                            }
                        })
                        .collect();

                    let count_for_tool = upserts.len();
                    let publish_req = SourcePublishRequest {
                        run_id,
                        source_id,
                        required_root_epochs: vec![(root_id, epoch)],
                        additional_grant_root_ids: vec![],
                        entries: upserts,
                        scan_results: scan_result_rows,
                        complete_enumeration: !any_failed,
                        finished_at_utc: Self::utc_now_iso(),
                        fingerprint: None,
                    };

                    if self.catalog.publish_source_snapshot(&publish_req).is_ok() {
                        *counts.entry(tool.as_str().to_string()).or_insert(0) += count_for_tool;
                        if any_failed {
                            let _ = self.catalog.mark_source_stale(source_id, run_id, &[]);
                        }
                    }
                }
            }
        }

        let revision = self
            .catalog
            .current_revision()
            .map(|r| r.to_string())
            .unwrap_or_else(|_| "0".to_string());

        ScanReport {
            job_id: job_id.to_string(),
            status,
            counts,
            coverage: all_coverage,
            diagnostics: all_diagnostics,
            revision,
        }
    }
}
