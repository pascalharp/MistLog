use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::error::{MistLogError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogFormat {
    Zevtc,
    Evtc,
    EvtcZip,
}

/// Timestamp parsed from an `ArcDPS` log filename (`YYYYMMDD-HHMMSS`).
///
/// ```
/// use mistlog_core::LogTimestamp;
///
/// let ts = LogTimestamp::parse_from_filename("20261225-201530.zevtc").unwrap();
/// assert_eq!(ts.to_string(), "2026-12-25 20:15:30");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LogTimestamp {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl LogTimestamp {
    /// Parses a leading `YYYYMMDD-HHMMSS` timestamp from an `ArcDPS` log filename.
    pub fn parse_from_filename(file_name: &str) -> Option<Self> {
        let bytes = file_name.as_bytes();
        if bytes.len() < 15 || bytes[8] != b'-' {
            return None;
        }

        let year: u16 = std::str::from_utf8(&bytes[0..4]).ok()?.parse().ok()?;
        let month: u8 = std::str::from_utf8(&bytes[4..6]).ok()?.parse().ok()?;
        let day: u8 = std::str::from_utf8(&bytes[6..8]).ok()?.parse().ok()?;
        let hour: u8 = std::str::from_utf8(&bytes[9..11]).ok()?.parse().ok()?;
        let minute: u8 = std::str::from_utf8(&bytes[11..13]).ok()?.parse().ok()?;
        let second: u8 = std::str::from_utf8(&bytes[13..15]).ok()?.parse().ok()?;

        if !(2000..=9999).contains(&year)
            || !(1..=12).contains(&month)
            || !(1..=31).contains(&day)
            || hour > 23
            || minute > 59
            || second > 59
        {
            return None;
        }

        Some(Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        })
    }
}

impl fmt::Display for LogTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub path: PathBuf,
    pub rel_path: String,
    pub boss_folder: Option<String>,
    pub timestamp: Option<LogTimestamp>,
    pub modified_unix_secs: u64,
    pub size_bytes: u64,
    pub format: LogFormat,
}

impl LogEntry {
    /// Mode-agnostic size guard for automatic background parsing.
    /// A `max_auto_parse_mb` value of `0` disables the limit.
    pub fn eligible_for_auto_parse(&self, max_auto_parse_mb: u64) -> bool {
        if max_auto_parse_mb == 0 {
            return true;
        }
        let limit_bytes = max_auto_parse_mb.saturating_mul(1024 * 1024);
        self.size_bytes <= limit_bytes
    }
}

/// Detects supported `ArcDPS` combat log formats while rejecting temporary files.
pub fn detect_log_format(file_name: &str) -> Option<LogFormat> {
    let path = Path::new(file_name);
    let lower = file_name.to_ascii_lowercase();
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"))
        || lower.contains(".tmp.")
    {
        return None;
    }

    if lower.ends_with(".evtc.zip") {
        Some(LogFormat::EvtcZip)
    } else if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zevtc"))
    {
        Some(LogFormat::Zevtc)
    } else if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("evtc"))
    {
        Some(LogFormat::Evtc)
    } else {
        None
    }
}

/// Recursively scans `root` for `ArcDPS` combat logs without reading file contents.
/// Results are sorted newest-first by filename timestamp, then file modification time.
///
/// # Errors
///
/// Returns [`MistLogError::LogsDirNotFound`] if `root` does not exist.
pub fn scan_logs_dir(root: &Path) -> Result<Vec<LogEntry>> {
    if !root.exists() {
        return Err(MistLogError::LogsDirNotFound(format!(
            "path does not exist: {}",
            root.display()
        )));
    }

    let mut entries = Vec::new();

    for entry_result in WalkDir::new(root).follow_links(false) {
        let entry = match entry_result {
            Ok(entry) => entry,
            Err(err) => {
                tracing::warn!(error = %err, "skipping unreadable entry during log scan");
                continue;
            }
        };

        if !entry.file_type().is_file() {
            continue;
        }

        let Some(file_name) = entry.file_name().to_str() else {
            continue;
        };

        let Some(format) = detect_log_format(file_name) else {
            continue;
        };

        let metadata = match entry.metadata() {
            Ok(meta) => meta,
            Err(err) => {
                tracing::warn!(
                    path = %entry.path().display(),
                    error = %err,
                    "skipping log file with unreadable metadata"
                );
                continue;
            }
        };

        let modified_unix_secs = metadata
            .modified()
            .ok()
            .and_then(|mtime| mtime.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |dur| dur.as_secs());

        let boss_folder = extract_boss_folder(root, entry.path());
        let rel_path = compute_rel_path(root, entry.path());
        let timestamp = LogTimestamp::parse_from_filename(file_name);

        entries.push(LogEntry {
            path: entry.into_path(),
            rel_path,
            boss_folder,
            timestamp,
            modified_unix_secs,
            size_bytes: metadata.len(),
            format,
        });
    }

    entries.sort_by(|a, b| {
        b.timestamp
            .cmp(&a.timestamp)
            .then_with(|| b.modified_unix_secs.cmp(&a.modified_unix_secs))
            .then_with(|| a.path.cmp(&b.path))
    });

    Ok(entries)
}

pub(crate) fn build_log_entry(root: &Path, path: &Path) -> Result<Option<LogEntry>> {
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Ok(None);
    };
    let Some(format) = detect_log_format(file_name) else {
        return Ok(None);
    };

    let metadata = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(MistLogError::io_path(path, err)),
    };
    if !metadata.is_file() {
        return Ok(None);
    }

    let modified_unix_secs = metadata
        .modified()
        .ok()
        .and_then(|mtime| mtime.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |dur| dur.as_secs());

    let boss_folder = extract_boss_folder(root, path);
    let rel_path = compute_rel_path(root, path);
    let timestamp = LogTimestamp::parse_from_filename(file_name);

    Ok(Some(LogEntry {
        path: path.to_path_buf(),
        rel_path,
        boss_folder,
        timestamp,
        modified_unix_secs,
        size_bytes: metadata.len(),
        format,
    }))
}

/// Computes a forward-slash normalized path relative to `root`, falling back to the file name
/// when `file_path` lies outside `root`.
pub(crate) fn compute_rel_path(root: &Path, file_path: &Path) -> String {
    if let Ok(stripped) = file_path.strip_prefix(root) {
        let mut parts = Vec::new();
        for component in stripped.components() {
            if let Component::Normal(segment) = component {
                parts.push(segment.to_string_lossy().into_owned());
            }
        }
        if !parts.is_empty() {
            return parts.join("/");
        }
    }

    file_path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// Resolves a stored forward-slash `rel_path` safely beneath `logs_dir`, ignoring empty, `.`,
/// and `..` segments.
///
/// ```
/// use std::path::Path;
/// use mistlog_core::resolve_rel_path;
///
/// let full = resolve_rel_path(Path::new("/logs"), "Harvest Temple/20261202-230138.zevtc");
/// assert_eq!(full, Path::new("/logs/Harvest Temple/20261202-230138.zevtc"));
/// ```
pub fn resolve_rel_path(logs_dir: &Path, rel_path: &str) -> PathBuf {
    let mut out = logs_dir.to_path_buf();
    for segment in rel_path.split(['/', '\\']) {
        if segment.is_empty() || segment == "." || segment == ".." {
            continue;
        }
        out.push(segment);
    }
    out
}

fn extract_boss_folder(root: &Path, file_path: &Path) -> Option<String> {
    let parent = file_path.parent()?;
    if parent == root {
        return None;
    }
    parent
        .file_name()
        .and_then(|name| name.to_str())
        .map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::*;

    #[test]
    fn detects_supported_formats_and_ignores_temp_files() {
        assert_eq!(
            detect_log_format("20261225-194210.zevtc"),
            Some(LogFormat::Zevtc)
        );
        assert_eq!(
            detect_log_format("20261225-194210.EVTC"),
            Some(LogFormat::Evtc)
        );
        assert_eq!(
            detect_log_format("20261225-194210.evtc.zip"),
            Some(LogFormat::EvtcZip)
        );
        assert_eq!(detect_log_format("20261225-194210.zevtc.tmp"), None);
        assert_eq!(detect_log_format("20261225-194210.tmp.zevtc"), None);
        assert_eq!(detect_log_format("notes.json"), None);
    }

    #[test]
    fn parses_valid_filename_timestamps_and_rejects_invalid() {
        let ts = LogTimestamp::parse_from_filename("20261225-194210.zevtc").unwrap();
        assert_eq!(ts.to_string(), "2026-12-25 19:42:10");

        let ts_suffix =
            LogTimestamp::parse_from_filename("20260102-030405-dhuum.evtc.zip").unwrap();
        assert_eq!(ts_suffix.to_string(), "2026-01-02 03:04:05");

        assert_eq!(
            LogTimestamp::parse_from_filename("20261325-194210.zevtc"),
            None
        );
        assert_eq!(
            LogTimestamp::parse_from_filename("20261225-254210.zevtc"),
            None
        );
        assert_eq!(LogTimestamp::parse_from_filename("random_name.zevtc"), None);
    }

    #[test]
    fn scans_recursively_extracts_boss_folder_and_sorts_newest_first() {
        let dir = tempdir().unwrap();
        let vg_dir = dir.path().join("Vale Guardian");
        let dhuum_dir = dir.path().join("Dhuum");
        fs::create_dir_all(&vg_dir).unwrap();
        fs::create_dir_all(&dhuum_dir).unwrap();

        fs::write(vg_dir.join("20261224-200000.zevtc"), b"older").unwrap();
        fs::write(dhuum_dir.join("20261225-210530.evtc.zip"), b"newest").unwrap();
        fs::write(dir.path().join("20261225-120000.evtc"), b"root-log").unwrap();
        fs::write(dhuum_dir.join("20261225-220000.zevtc.tmp"), b"ignored").unwrap();
        fs::write(dhuum_dir.join("readme.txt"), b"ignored").unwrap();

        let logs = scan_logs_dir(dir.path()).unwrap();
        assert_eq!(logs.len(), 3);

        assert_eq!(logs[0].boss_folder.as_deref(), Some("Dhuum"));
        assert_eq!(logs[0].rel_path, "Dhuum/20261225-210530.evtc.zip");
        assert_eq!(logs[0].format, LogFormat::EvtcZip);
        assert_eq!(logs[0].size_bytes, 6);

        assert_eq!(logs[1].boss_folder, None);
        assert_eq!(logs[1].rel_path, "20261225-120000.evtc");
        assert_eq!(logs[1].format, LogFormat::Evtc);

        assert_eq!(logs[2].boss_folder.as_deref(), Some("Vale Guardian"));
        assert_eq!(logs[2].rel_path, "Vale Guardian/20261224-200000.zevtc");
        assert_eq!(logs[2].format, LogFormat::Zevtc);
    }

    #[test]
    fn size_guard_handles_zero_and_exact_boundary() {
        let make_entry = |size_bytes| LogEntry {
            path: PathBuf::from("test.zevtc"),
            rel_path: "test.zevtc".to_owned(),
            boss_folder: None,
            timestamp: None,
            modified_unix_secs: 0,
            size_bytes,
            format: LogFormat::Zevtc,
        };

        let mb25 = 25 * 1024 * 1024;
        assert!(make_entry(mb25).eligible_for_auto_parse(25));
        assert!(!make_entry(mb25 + 1).eligible_for_auto_parse(25));
        assert!(make_entry(mb25 * 10).eligible_for_auto_parse(0));
    }

    #[test]
    fn returns_error_when_root_does_not_exist() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("does_not_exist");
        let err = scan_logs_dir(&missing).unwrap_err();
        assert!(matches!(err, MistLogError::LogsDirNotFound(_)));
    }
}
