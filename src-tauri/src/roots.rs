//! T05: Authorized roots, Windows path canonicalization, final file-handle boundary checks,
//! symlink/junction cycle prevention, size/candidate/depth limits, and cancellation.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::SystemTime;

/// Per Ch.11: Plain document limit = 1 MiB.
pub const MAX_PLAIN_DOC_BYTES: u64 = 1024 * 1024;
/// Per Ch.11: Structured config limit = 4 MiB.
pub const MAX_STRUCTURED_CONFIG_BYTES: u64 = 4 * 1024 * 1024;
/// Per Ch.11: Max candidates per authorized root = 10,000.
pub const MAX_CANDIDATES_PER_ROOT: usize = 10_000;
/// Per Ch.11: Max traversal / parse depth = 64.
pub const MAX_TRAVERSAL_DEPTH: usize = 64;

const RESERVED_WINDOWS_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileReadClass {
    PlainDocument,
    StructuredConfig,
}

impl FileReadClass {
    pub fn max_bytes(self) -> u64 {
        match self {
            Self::PlainDocument => MAX_PLAIN_DOC_BYTES,
            Self::StructuredConfig => MAX_STRUCTURED_CONFIG_BYTES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootError {
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
}

impl RootError {
    pub fn new(code: &'static str, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code,
            message: message.into(),
            retryable,
        }
    }
}

impl std::fmt::Display for RootError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RootError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    pub volume_serial: u32,
    pub file_index: u64,
}

#[derive(Debug, Clone)]
pub struct NormalizedRootPath {
    pub canonical_path: PathBuf,
    pub canonical_key: String,
    pub display_path: String,
}

#[derive(Debug, Clone)]
pub struct ReadFileOutput {
    pub bytes: Vec<u8>,
    pub final_path: PathBuf,
    pub relative_locator: String,
    pub identity: FileIdentity,
}

#[derive(Debug, Clone, Default)]
pub struct WalkSummary {
    pub visited_files: Vec<PathBuf>,
    pub skipped_out_of_bounds: usize,
    pub skipped_cycles: usize,
    pub skipped_depth_limit: usize,
}

/// Reject Windows device paths, UNC/network paths, and reserved DOS device names.
pub fn validate_path_safety(path: &Path) -> Result<(), RootError> {
    let raw = path.to_string_lossy();
    let upper = raw.to_ascii_uppercase();

    if upper.starts_with(r"\\.\")
        || upper.starts_with(r"\\?\GLOBALROOT")
        || upper.starts_with(r"\\?\PIPE\")
    {
        return Err(RootError::new(
            "ACCESS_DENIED",
            "Device paths are forbidden.",
            false,
        ));
    }

    if upper.starts_with(r"\\?\UNC\") || (raw.starts_with(r"\\") && !raw.starts_with(r"\\?\")) {
        return Err(RootError::new(
            "UNSUPPORTED_PATH",
            "UNC/network paths are not enabled in v1.",
            false,
        ));
    }

    for comp in path.components() {
        if let Component::Normal(os) = comp {
            let name = os.to_string_lossy();
            let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
            if RESERVED_WINDOWS_NAMES.contains(&stem.as_str()) {
                return Err(RootError::new(
                    "ACCESS_DENIED",
                    format!("Reserved Windows device name '{name}' is forbidden."),
                    false,
                ));
            }
        }
    }

    Ok(())
}

/// Strip Windows extended-length `\\?\` prefix for clean display & comparison.
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

/// Produce a stable canonical comparison key (case-folded with forward slashes on Windows).
pub fn path_to_canonical_key(canonical: &Path) -> String {
    let clean = strip_verbatim_prefix(canonical);
    let normalized = clean.to_string_lossy().replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    #[cfg(windows)]
    {
        trimmed.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

/// Check whether `candidate_key` is equal to or strictly nested under `root_key`.
pub fn is_key_within_root(candidate_key: &str, root_key: &str) -> bool {
    if candidate_key == root_key {
        return true;
    }
    let Some(rest) = candidate_key.strip_prefix(root_key) else {
        return false;
    };
    rest.starts_with('/')
}

/// Validate and canonicalize an authorized root directory.
pub fn normalize_authorized_root(path: &Path) -> Result<NormalizedRootPath, RootError> {
    validate_path_safety(path)?;

    let meta = fs::metadata(path).map_err(|e| {
        RootError::new(
            "ROOT_UNAVAILABLE",
            format!("Authorized root is unreadable or missing: {e}"),
            true,
        )
    })?;
    if !meta.is_dir() {
        return Err(RootError::new(
            "ROOT_UNAVAILABLE",
            "Authorized root must be a readable directory.",
            false,
        ));
    }

    // Verify we can actually enumerate the directory (proves readability).
    fs::read_dir(path).map_err(|e| {
        RootError::new(
            "ROOT_UNAVAILABLE",
            format!("Authorized root directory cannot be read: {e}"),
            true,
        )
    })?;

    let canonical = fs::canonicalize(path).map_err(|e| {
        RootError::new(
            "ROOT_UNAVAILABLE",
            format!("Failed to canonicalize authorized root: {e}"),
            true,
        )
    })?;
    validate_path_safety(&canonical)?;

    let display_path = strip_verbatim_prefix(&canonical)
        .to_string_lossy()
        .to_string();
    let canonical_key = path_to_canonical_key(&canonical);

    Ok(NormalizedRootPath {
        canonical_path: canonical,
        canonical_key,
        display_path,
    })
}

#[cfg(windows)]
fn final_path_from_file(file: &File) -> Result<PathBuf, RootError> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW,
    };

    let handle = file.as_raw_handle();
    let required =
        unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, FILE_NAME_NORMALIZED) };
    if required == 0 {
        return Err(RootError::new(
            "IO_ERROR",
            format!(
                "GetFinalPathNameByHandleW size query failed: {}",
                std::io::Error::last_os_error()
            ),
            true,
        ));
    }

    let mut buf = vec![0u16; (required as usize) + 1];
    let len = unsafe {
        GetFinalPathNameByHandleW(
            handle,
            buf.as_mut_ptr(),
            buf.len() as u32,
            FILE_NAME_NORMALIZED,
        )
    };
    if len == 0 || (len as usize) >= buf.len() {
        return Err(RootError::new(
            "IO_ERROR",
            format!(
                "GetFinalPathNameByHandleW failed: {}",
                std::io::Error::last_os_error()
            ),
            true,
        ));
    }

    buf.truncate(len as usize);
    Ok(PathBuf::from(OsString::from_wide(&buf)))
}

#[cfg(not(windows))]
fn final_path_from_file(_file: &File) -> Result<PathBuf, RootError> {
    Err(RootError::new(
        "UNSUPPORTED_PLATFORM",
        "Handle-based final path query is implemented for Windows in Phase 1A.",
        false,
    ))
}

#[cfg(windows)]
fn file_identity_from_file(file: &File) -> Result<FileIdentity, RootError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return Err(RootError::new(
            "IO_ERROR",
            format!(
                "GetFileInformationByHandle failed: {}",
                std::io::Error::last_os_error()
            ),
            true,
        ));
    }

    let file_index = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
    Ok(FileIdentity {
        volume_serial: info.dwVolumeSerialNumber,
        file_index,
    })
}

#[cfg(windows)]
fn open_dir_handle_readonly(dir: &Path) -> Result<File, RootError> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

    OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)
        .map_err(|e| {
            RootError::new(
                "ROOT_UNAVAILABLE",
                format!("Failed to open directory handle read-only: {e}"),
                true,
            )
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileSnapshotMeta {
    identity: FileIdentity,
    len: u64,
    modified: Option<SystemTime>,
}

fn snapshot_meta(file: &File) -> Result<FileSnapshotMeta, RootError> {
    let identity = file_identity_from_file(file)?;
    let meta = file
        .metadata()
        .map_err(|e| RootError::new("IO_ERROR", format!("metadata read failed: {e}"), true))?;
    Ok(FileSnapshotMeta {
        identity,
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

/// Strictly read-only file reader bound to a single canonicalized authorized root.
pub struct RestrictedReader {
    root: NormalizedRootPath,
    cancel: Arc<AtomicBool>,
    candidates_seen: AtomicUsize,
    max_candidates: usize,
    max_depth: usize,
}

impl RestrictedReader {
    pub fn new(root_path: &Path, cancel: Arc<AtomicBool>) -> Result<Self, RootError> {
        let root = normalize_authorized_root(root_path)?;
        Ok(Self {
            root,
            cancel,
            candidates_seen: AtomicUsize::new(0),
            max_candidates: MAX_CANDIDATES_PER_ROOT,
            max_depth: MAX_TRAVERSAL_DEPTH,
        })
    }

    pub fn with_limits(mut self, max_candidates: usize, max_depth: usize) -> Self {
        self.max_candidates = max_candidates.min(MAX_CANDIDATES_PER_ROOT);
        self.max_depth = max_depth.min(MAX_TRAVERSAL_DEPTH);
        self
    }

    pub fn root(&self) -> &NormalizedRootPath {
        &self.root
    }

    fn check_cancelled(&self) -> Result<(), RootError> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(RootError::new(
                "CANCELLED",
                "Operation was cancelled.",
                true,
            ));
        }
        Ok(())
    }

    fn record_candidate(&self) -> Result<(), RootError> {
        let count = self.candidates_seen.fetch_add(1, Ordering::Relaxed) + 1;
        if count > self.max_candidates {
            return Err(RootError::new(
                "CANDIDATE_LIMIT_EXCEEDED",
                format!(
                    "Exceeded maximum candidate limit ({}) for authorized root.",
                    self.max_candidates
                ),
                false,
            ));
        }
        Ok(())
    }

    /// Open a file read-only, validate the final path directly from the open OS handle,
    /// enforce size limit, and verify file identity/mtime stability before and after reading.
    pub fn read_file_bytes(
        &self,
        path: &Path,
        class: FileReadClass,
    ) -> Result<ReadFileOutput, RootError> {
        self.check_cancelled()?;
        validate_path_safety(path)?;

        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.canonical_path.join(path)
        };

        for attempt in 0..2 {
            self.check_cancelled()?;
            let mut file = OpenOptions::new()
                .read(true)
                .open(&candidate)
                .map_err(|e| {
                    RootError::new(
                        "IO_ERROR",
                        format!("Failed to open file read-only: {e}"),
                        true,
                    )
                })?;

            // Validate boundary directly from the open file handle (defeats symlink/junction escape).
            let final_path = final_path_from_file(&file)?;
            validate_path_safety(&final_path)?;
            let final_key = path_to_canonical_key(&final_path);
            if !is_key_within_root(&final_key, &self.root.canonical_key) {
                return Err(RootError::new(
                    "ACCESS_DENIED",
                    "Resolved file handle escapes the authorized root boundary.",
                    false,
                ));
            }

            let before = snapshot_meta(&file)?;
            let max_bytes = class.max_bytes();
            if before.len > max_bytes {
                return Err(RootError::new(
                    "SIZE_LIMIT_EXCEEDED",
                    format!(
                        "File size {} bytes exceeds limit {} bytes.",
                        before.len, max_bytes
                    ),
                    false,
                ));
            }

            let mut bytes = Vec::with_capacity(before.len as usize);
            (&mut file)
                .take(max_bytes + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| RootError::new("IO_ERROR", format!("Read failed: {e}"), true))?;
            if (bytes.len() as u64) > max_bytes {
                return Err(RootError::new(
                    "SIZE_LIMIT_EXCEEDED",
                    format!("File grew beyond limit {} bytes while reading.", max_bytes),
                    false,
                ));
            }

            let after = snapshot_meta(&file)?;
            if before == after {
                let relative_locator = final_key
                    .strip_prefix(&self.root.canonical_key)
                    .unwrap_or("")
                    .trim_start_matches('/')
                    .to_string();
                return Ok(ReadFileOutput {
                    bytes,
                    final_path: strip_verbatim_prefix(&final_path),
                    relative_locator,
                    identity: before.identity,
                });
            }

            if attempt == 1 {
                return Err(RootError::new(
                    "FILE_CHANGED",
                    "File changed concurrently during read.",
                    true,
                ));
            }
        }

        Err(RootError::new(
            "FILE_CHANGED",
            "File changed concurrently during read.",
            true,
        ))
    }

    /// Read a UTF-8 text file safely, stripping UTF-8 BOM if present.
    pub fn read_file_text(
        &self,
        path: &Path,
        class: FileReadClass,
    ) -> Result<(String, ReadFileOutput), RootError> {
        let out = self.read_file_bytes(path, class)?;
        let raw = String::from_utf8(out.bytes.clone()).map_err(|e| {
            RootError::new(
                "FORMAT_UNKNOWN",
                format!("File is not valid UTF-8: {e}"),
                false,
            )
        })?;
        let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw).to_string();
        Ok((text, out))
    }

    /// Walk directories strictly within the authorized root with handle-based boundary checks,
    /// volume+file-index cycle detection, depth limit (<= 64), candidate cap (<= 10,000), and cancel support.
    pub fn walk_files(&self, start_rel: Option<&Path>) -> Result<WalkSummary, RootError> {
        self.check_cancelled()?;
        let start = match start_rel {
            Some(rel) if !rel.as_os_str().is_empty() => self.root.canonical_path.join(rel),
            _ => self.root.canonical_path.clone(),
        };

        let start_handle = open_dir_handle_readonly(&start)?;
        let start_final = final_path_from_file(&start_handle)?;
        let start_key = path_to_canonical_key(&start_final);
        if !is_key_within_root(&start_key, &self.root.canonical_key) {
            return Err(RootError::new(
                "ACCESS_DENIED",
                "Walk start directory resolves outside authorized root.",
                false,
            ));
        }

        let start_id = file_identity_from_file(&start_handle)?;
        let mut visited_dirs = HashSet::new();
        visited_dirs.insert(start_id);

        let mut summary = WalkSummary::default();
        self.walk_recursive(&start_final, 0, &mut visited_dirs, &mut summary)?;
        summary.visited_files.sort();
        Ok(summary)
    }

    fn walk_recursive(
        &self,
        dir: &Path,
        depth: usize,
        visited_dirs: &mut HashSet<FileIdentity>,
        summary: &mut WalkSummary,
    ) -> Result<(), RootError> {
        self.check_cancelled()?;
        if depth > self.max_depth {
            summary.skipped_depth_limit += 1;
            return Ok(());
        }

        let entries = fs::read_dir(dir).map_err(|e| {
            RootError::new("IO_ERROR", format!("Failed to read directory: {e}"), true)
        })?;

        for entry in entries.flatten() {
            self.check_cancelled()?;
            let path = entry.path();
            if validate_path_safety(&path).is_err() {
                summary.skipped_out_of_bounds += 1;
                continue;
            }

            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };

            if meta.is_dir() {
                let Ok(dir_handle) = open_dir_handle_readonly(&path) else {
                    continue;
                };
                let Ok(dir_final) = final_path_from_file(&dir_handle) else {
                    continue;
                };
                let dir_key = path_to_canonical_key(&dir_final);
                if !is_key_within_root(&dir_key, &self.root.canonical_key) {
                    summary.skipped_out_of_bounds += 1;
                    continue;
                }
                let Ok(dir_id) = file_identity_from_file(&dir_handle) else {
                    continue;
                };
                if !visited_dirs.insert(dir_id) {
                    summary.skipped_cycles += 1;
                    continue;
                }
                if depth + 1 > self.max_depth {
                    summary.skipped_depth_limit += 1;
                    continue;
                }
                self.walk_recursive(&dir_final, depth + 1, visited_dirs, summary)?;
            } else if meta.is_file() {
                self.record_candidate()?;
                let Ok(file_handle) = OpenOptions::new().read(true).open(&path) else {
                    continue;
                };
                let Ok(file_final) = final_path_from_file(&file_handle) else {
                    continue;
                };
                let file_key = path_to_canonical_key(&file_final);
                if !is_key_within_root(&file_key, &self.root.canonical_key) {
                    summary.skipped_out_of_bounds += 1;
                    continue;
                }
                summary
                    .visited_files
                    .push(strip_verbatim_prefix(&file_final));
            }
        }

        Ok(())
    }
}
