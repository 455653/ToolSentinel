//! T15: Per-authorized-root read-only file watcher with 500ms event debouncing,
//! overflow catch-up scan, clean stop-before-revoke, and late-event rejection.

use crate::catalog::db::{CatalogDb, RootWatchSetting};
use crate::model::IpcError;
use crate::scan::{ScanManager, StartScanRequest};
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_WATCH_DEBOUNCE_MS: u64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchSignal {
    Change,
    Overflow,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RootWatchStatus {
    pub root_id: String,
    pub enabled: bool,
    pub debounce_ms: u64,
    pub running: bool,
    pub overflow_count: u64,
    pub triggered_scans: u64,
    pub dropped_late_events: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_event_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

struct ActiveRootWatcher {
    grant_epoch: i64,
    debounce_ms: u64,
    stop_flag: Arc<AtomicBool>,
    pending_deadline: Arc<(Mutex<Option<Instant>>, Condvar)>,
    #[cfg(windows)]
    cancel_handle: Arc<Mutex<usize>>,
    os_thread: Option<std::thread::JoinHandle<()>>,
    debounce_thread: Option<std::thread::JoinHandle<()>>,
}

#[derive(Default)]
struct WatchMetrics {
    overflow_count: u64,
    triggered_scans: u64,
    dropped_late_events: u64,
    last_event_at: Option<String>,
    last_error: Option<String>,
}

pub struct WatchManager {
    catalog: Arc<CatalogDb>,
    scan_manager: Arc<ScanManager>,
    on_catalog_changed: Arc<dyn Fn(String) + Send + Sync>,
    active: Arc<Mutex<HashMap<i64, ActiveRootWatcher>>>,
    metrics: Arc<Mutex<HashMap<i64, WatchMetrics>>>,
}

impl WatchManager {
    pub fn new(
        catalog: Arc<CatalogDb>,
        scan_manager: Arc<ScanManager>,
        on_catalog_changed: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        Self {
            catalog,
            scan_manager,
            on_catalog_changed,
            active: Arc::new(Mutex::new(HashMap::new())),
            metrics: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Resume watchers persisted in `root_watch_settings` on startup.
    pub fn restore_from_db(&self) {
        if let Ok(settings) = self.catalog.get_root_watch_settings() {
            for s in settings {
                if s.enabled
                    && let Ok(root_id) = s.root_id.parse::<i64>()
                {
                    let _ = self.start_watcher_internal(root_id, s.debounce_ms);
                }
            }
        }
    }

    pub fn set_root_watch(
        &self,
        root_id: i64,
        enabled: bool,
        debounce_ms: Option<u64>,
    ) -> Result<RootWatchStatus, IpcError> {
        let deb = debounce_ms
            .unwrap_or(DEFAULT_WATCH_DEBOUNCE_MS)
            .clamp(100, 10_000);
        let saved: RootWatchSetting = self
            .catalog
            .set_root_watch_setting(root_id, enabled, deb)
            .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;

        if saved.enabled {
            self.start_watcher_internal(root_id, saved.debounce_ms)?;
        } else {
            self.stop_watcher_internal(root_id);
        }

        self.get_root_status(root_id)
    }

    /// MUST be called BEFORE `catalog.remove_root(root_id)` to stop OS watch, clear debounce state,
    /// and guarantee late events cannot resurrect the revoked source.
    pub fn stop_and_clear_root(&self, root_id: i64) {
        self.stop_watcher_internal(root_id);
        self.metrics.lock().unwrap().remove(&root_id);
    }

    pub fn list_watch_statuses(&self) -> Result<Vec<RootWatchStatus>, IpcError> {
        let settings = self
            .catalog
            .get_root_watch_settings()
            .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;
        let active = self.active.lock().unwrap();
        let metrics = self.metrics.lock().unwrap();

        let mut out = Vec::with_capacity(settings.len());
        for s in settings {
            let rid = s.root_id.parse::<i64>().unwrap_or(-1);
            let running = active.contains_key(&rid);
            let m = metrics.get(&rid);
            out.push(RootWatchStatus {
                root_id: s.root_id,
                enabled: s.enabled,
                debounce_ms: s.debounce_ms,
                running,
                overflow_count: m.map(|x| x.overflow_count).unwrap_or(0),
                triggered_scans: m.map(|x| x.triggered_scans).unwrap_or(0),
                dropped_late_events: m.map(|x| x.dropped_late_events).unwrap_or(0),
                last_event_at: m.and_then(|x| x.last_event_at.clone()),
                last_error: m.and_then(|x| x.last_error.clone()),
            });
        }
        Ok(out)
    }

    pub fn get_root_status(&self, root_id: i64) -> Result<RootWatchStatus, IpcError> {
        let all = self.list_watch_statuses()?;
        let id_str = root_id.to_string();
        all.into_iter()
            .find(|s| s.root_id == id_str)
            .ok_or_else(|| {
                IpcError::new(
                    "ROOT_NOT_FOUND",
                    format!("Root {root_id} not found."),
                    false,
                )
            })
    }

    /// Inject a synthetic watch signal (used by integration tests for deterministic debounce,
    /// overflow catch-up, and late-event-after-revocation verification).
    pub fn dispatch_signal(&self, root_id: i64, expected_epoch: i64, signal: WatchSignal) {
        let active_guard = self.active.lock().unwrap();
        let Some(watcher) = active_guard.get(&root_id) else {
            let mut m = self.metrics.lock().unwrap();
            m.entry(root_id).or_default().dropped_late_events += 1;
            return;
        };

        if watcher.stop_flag.load(Ordering::SeqCst) || watcher.grant_epoch != expected_epoch {
            let mut m = self.metrics.lock().unwrap();
            m.entry(root_id).or_default().dropped_late_events += 1;
            return;
        }

        let debounce_ms = watcher.debounce_ms;
        let pending = Arc::clone(&watcher.pending_deadline);
        drop(active_guard);

        {
            let mut m = self.metrics.lock().unwrap();
            let entry = m.entry(root_id).or_default();
            entry.last_event_at = Some(utc_now_str());
            if signal == WatchSignal::Overflow {
                entry.overflow_count += 1;
            }
        }

        let (lock, cvar) = &*pending;
        let mut deadline = lock.lock().unwrap();
        // Coalesce burst events by pushing deadline forward to `now + debounce_ms`.
        *deadline = Some(Instant::now() + Duration::from_millis(debounce_ms));
        cvar.notify_all();
    }

    fn start_watcher_internal(&self, root_id: i64, debounce_ms: u64) -> Result<(), IpcError> {
        self.stop_watcher_internal(root_id);

        let root = self
            .catalog
            .get_root_by_id(root_id)
            .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?
            .ok_or_else(|| {
                IpcError::new(
                    "ROOT_NOT_FOUND",
                    format!("Authorized root {root_id} does not exist."),
                    false,
                )
            })?;
        let grant_epoch: i64 = root.grant_epoch.parse().unwrap_or(1);
        let root_path = PathBuf::from(&root.display_path);

        let stop_flag = Arc::new(AtomicBool::new(false));
        let pending_deadline: Arc<(Mutex<Option<Instant>>, Condvar)> =
            Arc::new((Mutex::new(None), Condvar::new()));
        #[cfg(windows)]
        let cancel_handle = Arc::new(Mutex::new(0usize));

        // 1. Debounce worker thread: waits until burst settles for `debounce_ms`, then runs
        //    the same partitioned ScanManager pipeline after double-checking root grant_epoch.
        let deb_stop = Arc::clone(&stop_flag);
        let deb_pending = Arc::clone(&pending_deadline);
        let deb_catalog = Arc::clone(&self.catalog);
        let deb_scan = Arc::clone(&self.scan_manager);
        let deb_metrics = Arc::clone(&self.metrics);
        let deb_emit = Arc::clone(&self.on_catalog_changed);

        let debounce_thread = std::thread::Builder::new()
            .name(format!("ts-watch-deb-{root_id}"))
            .spawn(move || {
                let (lock, cvar) = &*deb_pending;
                loop {
                    let mut guard = lock.lock().unwrap();
                    if deb_stop.load(Ordering::SeqCst) {
                        *guard = None;
                        break;
                    }
                    let Some(target) = *guard else {
                        guard = cvar.wait(guard).unwrap();
                        continue;
                    };
                    let now = Instant::now();
                    if now < target {
                        let wait_dur = target - now;
                        let (new_guard, _) = cvar.wait_timeout(guard, wait_dur).unwrap();
                        drop(new_guard);
                        continue;
                    }
                    // Debounce window settled: consume pending deadline.
                    *guard = None;
                    drop(guard);

                    if deb_stop.load(Ordering::SeqCst) {
                        break;
                    }

                    // Final guard: verify root still exists with matching grant_epoch before scanning!
                    let valid_root = deb_catalog
                        .get_root_by_id(root_id)
                        .ok()
                        .flatten()
                        .and_then(|r| r.grant_epoch.parse::<i64>().ok())
                        == Some(grant_epoch);

                    if !valid_root {
                        let mut m = deb_metrics.lock().unwrap();
                        m.entry(root_id).or_default().dropped_late_events += 1;
                        continue;
                    }

                    let req = StartScanRequest {
                        root_ids: vec![root_id.to_string()],
                        tools: vec![],
                        profile: None,
                        host_version_hints: Default::default(),
                    };
                    match deb_scan.start_scan(req) {
                        Ok(_) => {
                            let mut m = deb_metrics.lock().unwrap();
                            let entry = m.entry(root_id).or_default();
                            entry.triggered_scans += 1;
                            entry.last_error = None;
                            drop(m);
                            if let Ok(rev) = deb_catalog.current_revision() {
                                (deb_emit)(rev.to_string());
                            }
                        }
                        Err(err) => {
                            let mut m = deb_metrics.lock().unwrap();
                            m.entry(root_id).or_default().last_error = Some(err.message);
                        }
                    }
                }
            })
            .map_err(|e| IpcError::new("WATCHER_ERROR", format!("无法启动去抖线程：{e}"), true))?;

        // 2. OS directory change monitor thread (Windows ReadDirectoryChangesW, read-only).
        let os_thread = self.spawn_os_monitor(
            root_id,
            root_path,
            debounce_ms,
            Arc::clone(&stop_flag),
            Arc::clone(&pending_deadline),
            #[cfg(windows)]
            Arc::clone(&cancel_handle),
        );

        self.active.lock().unwrap().insert(
            root_id,
            ActiveRootWatcher {
                grant_epoch,
                debounce_ms,
                stop_flag,
                pending_deadline,
                #[cfg(windows)]
                cancel_handle,
                os_thread,
                debounce_thread: Some(debounce_thread),
            },
        );

        Ok(())
    }

    #[cfg(windows)]
    fn spawn_os_monitor(
        &self,
        root_id: i64,
        root_path: PathBuf,
        debounce_ms: u64,
        stop_flag: Arc<AtomicBool>,
        pending_deadline: Arc<(Mutex<Option<Instant>>, Condvar)>,
        cancel_handle: Arc<Mutex<usize>>,
    ) -> Option<std::thread::JoinHandle<()>> {
        let metrics = Arc::clone(&self.metrics);

        std::thread::Builder::new()
            .name(format!("ts-watch-os-{root_id}"))
            .spawn(move || unsafe {
                use std::os::windows::ffi::OsStrExt;
                use windows_sys::Win32::Foundation::{
                    CloseHandle, ERROR_NOTIFY_ENUM_DIR, ERROR_OPERATION_ABORTED, GetLastError,
                    HANDLE, INVALID_HANDLE_VALUE,
                };
                use windows_sys::Win32::Storage::FileSystem::{
                    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY,
                    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
                    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE,
                    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadDirectoryChangesW,
                };

                let wide: Vec<u16> = root_path
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();

                // Read-only directory handle with full sharing so host apps are never blocked!
                let handle: HANDLE = CreateFileW(
                    wide.as_ptr(),
                    FILE_LIST_DIRECTORY,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS,
                    std::ptr::null_mut(),
                );

                if handle == INVALID_HANDLE_VALUE || handle.is_null() {
                    let code = GetLastError();
                    let mut m = metrics.lock().unwrap();
                    m.entry(root_id).or_default().last_error =
                        Some(format!("无法打开只读目录监听句柄（Win32 错误码 {code}）"));
                    return;
                }

                *cancel_handle.lock().unwrap() = handle as usize;

                let mut buf = vec![0u8; 32 * 1024];
                let notify_filter = FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE;

                while !stop_flag.load(Ordering::SeqCst) {
                    let mut bytes_returned: u32 = 0;
                    let ok = ReadDirectoryChangesW(
                        handle,
                        buf.as_mut_ptr().cast(),
                        buf.len() as u32,
                        1, // watch subtree
                        notify_filter,
                        &mut bytes_returned,
                        std::ptr::null_mut(),
                        None,
                    );

                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }

                    if ok == 0 {
                        let code = GetLastError();
                        if code == ERROR_OPERATION_ABORTED {
                            break;
                        }
                        if code == ERROR_NOTIFY_ENUM_DIR {
                            let mut m = metrics.lock().unwrap();
                            let entry = m.entry(root_id).or_default();
                            entry.overflow_count += 1;
                            entry.last_event_at = Some(utc_now_str());
                            drop(m);
                            let (lock, cvar) = &*pending_deadline;
                            *lock.lock().unwrap() =
                                Some(Instant::now() + Duration::from_millis(debounce_ms));
                            cvar.notify_all();
                            continue;
                        }
                        let mut m = metrics.lock().unwrap();
                        m.entry(root_id).or_default().last_error =
                            Some(format!("目录监听中断（Win32 错误码 {code}）"));
                        break;
                    }

                    let mut m = metrics.lock().unwrap();
                    let entry = m.entry(root_id).or_default();
                    entry.last_event_at = Some(utc_now_str());
                    if bytes_returned == 0 {
                        // Buffer overflow: schedule catch-up scan.
                        entry.overflow_count += 1;
                    }
                    drop(m);

                    let (lock, cvar) = &*pending_deadline;
                    *lock.lock().unwrap() =
                        Some(Instant::now() + Duration::from_millis(debounce_ms));
                    cvar.notify_all();
                }

                *cancel_handle.lock().unwrap() = 0;
                CloseHandle(handle);
            })
            .ok()
    }

    #[cfg(not(windows))]
    fn spawn_os_monitor(
        &self,
        _root_id: i64,
        _root_path: PathBuf,
        _debounce_ms: u64,
        _stop_flag: Arc<AtomicBool>,
        _pending_deadline: Arc<(Mutex<Option<Instant>>, Condvar)>,
    ) -> Option<std::thread::JoinHandle<()>> {
        None
    }

    fn stop_watcher_internal(&self, root_id: i64) {
        let removed = self.active.lock().unwrap().remove(&root_id);
        let Some(mut w) = removed else {
            return;
        };

        w.stop_flag.store(true, Ordering::SeqCst);

        // Cancel pending debounce timer and wake debounce thread.
        {
            let (lock, cvar) = &*w.pending_deadline;
            *lock.lock().unwrap() = None;
            cvar.notify_all();
        }

        // Cancel blocking ReadDirectoryChangesW on Windows.
        #[cfg(windows)]
        {
            let raw = *w.cancel_handle.lock().unwrap();
            if raw != 0 {
                unsafe {
                    windows_sys::Win32::System::IO::CancelIoEx(
                        raw as windows_sys::Win32::Foundation::HANDLE,
                        std::ptr::null(),
                    );
                }
            }
        }

        if let Some(t) = w.debounce_thread.take() {
            let _ = t.join();
        }
        if let Some(t) = w.os_thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for WatchManager {
    fn drop(&mut self) {
        let ids: Vec<i64> = self.active.lock().unwrap().keys().copied().collect();
        for id in ids {
            self.stop_watcher_internal(id);
        }
    }
}

fn utc_now_str() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("epoch:{secs}Z")
}
