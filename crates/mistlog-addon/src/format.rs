use std::path::Path;

use mistlog_core::{CachedOutcome, LogTimestamp};

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn format_compact_time(ts: Option<LogTimestamp>, modified_unix_secs: u64) -> String {
    if let Some(t) = ts {
        format!("{:02}-{:02} {:02}:{:02}", t.month, t.day, t.hour, t.minute)
    } else if modified_unix_secs > 0 {
        format!("#{:05}", modified_unix_secs % 100_000)
    } else {
        "-- --:--".to_owned()
    }
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn format_full_time(ts: Option<LogTimestamp>, time_start_std: Option<&str>) -> String {
    if let Some(t) = ts {
        return t.to_string();
    }
    if let Some(raw) = time_start_std.map(str::trim).filter(|s| !s.is_empty()) {
        return raw.chars().take(19).collect();
    }
    "Unknown".to_owned()
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn format_duration_mmss(duration_ms: u64) -> String {
    let total_secs = duration_ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn format_duration_long(duration_ms: u64) -> String {
    let total_secs = duration_ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins > 0 {
        format!("{mins}m {secs:02}s")
    } else {
        format!("{secs}s")
    }
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn format_u64_thousands(value: u64) -> String {
    let digits = value.to_string();
    let len = digits.len();
    if len <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(len + (len - 1) / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn format_res_cell(outcome: &CachedOutcome) -> String {
    if outcome.success {
        "KILL".to_owned()
    } else if let Some(hp) = outcome.wipe_hp_percent {
        format!("{hp:.0}%")
    } else {
        "WIPE".to_owned()
    }
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn format_banner_outcome(success: bool, wipe_hp_percent: Option<f32>) -> String {
    if success {
        "KILL".to_owned()
    } else if let Some(hp) = wipe_hp_percent {
        format!("WIPE - {hp:.1}% HP")
    } else {
        "WIPE".to_owned()
    }
}

/// Converts a local filesystem path into a browser-compatible `file://` URL.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn format_local_file_url(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let normalized = raw.replace('\\', "/");
    let mut encoded = String::with_capacity(normalized.len() + 16);
    for ch in normalized.chars() {
        match ch {
            ' ' => encoded.push_str("%20"),
            '#' => encoded.push_str("%23"),
            '%' => encoded.push_str("%25"),
            other => encoded.push(other),
        }
    }
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

/// Sort key ordering Kills first (`-1.0`), then wipes from lowest remaining HP% to highest,
/// then wipes without HP% (`101.0`), then unparsed entries (`200.0`).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn outcome_sort_key(outcome: Option<&CachedOutcome>) -> f32 {
    match outcome {
        Some(o) if o.success => -1.0,
        Some(o) => o.wipe_hp_percent.unwrap_or(101.0),
        None => 200.0,
    }
}

#[cfg(test)]
mod tests {
    use mistlog_core::EncounterMode;

    use super::*;

    #[test]
    fn formats_timestamps_and_fallbacks() {
        let ts = LogTimestamp {
            year: 2026,
            month: 12,
            day: 2,
            hour: 23,
            minute: 1,
            second: 38,
        };
        assert_eq!(format_compact_time(Some(ts), 0), "12-02 23:01");
        assert_eq!(format_compact_time(None, 0), "-- --:--");
        assert_eq!(format_compact_time(None, 1_796_252_319), "#52319");
        assert_eq!(format_full_time(Some(ts), None), "2026-12-02 23:01:38");
        assert_eq!(
            format_full_time(None, Some("2026-12-02 23:01:38 +01:00")),
            "2026-12-02 23:01:38"
        );
        assert_eq!(format_full_time(None, None), "Unknown");
    }

    #[test]
    fn formats_durations_and_thousands() {
        assert_eq!(format_duration_mmss(0), "0:00");
        assert_eq!(format_duration_mmss(54_900), "0:54");
        assert_eq!(format_duration_mmss(179_234), "2:59");
        assert_eq!(format_duration_long(45_000), "45s");
        assert_eq!(format_duration_long(179_234), "2m 59s");

        assert_eq!(format_u64_thousands(0), "0");
        assert_eq!(format_u64_thousands(980), "980");
        assert_eq!(format_u64_thousands(1_000), "1,000");
        assert_eq!(format_u64_thousands(39_420), "39,420");
        assert_eq!(format_u64_thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn formats_outcomes_and_sorts_consistently() {
        let kill = CachedOutcome {
            encounter_name: "VG".to_owned(),
            mode: EncounterMode::Normal,
            success: true,
            duration_ms: 252_000,
            wipe_hp_percent: None,
        };
        let low_wipe = CachedOutcome {
            encounter_name: "HT".to_owned(),
            mode: EncounterMode::Challenge,
            success: false,
            duration_ms: 366_000,
            wipe_hp_percent: Some(18.4),
        };
        let high_wipe = CachedOutcome {
            encounter_name: "HT".to_owned(),
            mode: EncounterMode::LegendaryChallenge,
            success: false,
            duration_ms: 54_000,
            wipe_hp_percent: Some(91.0),
        };
        let unknown_wipe = CachedOutcome {
            encounter_name: "X".to_owned(),
            mode: EncounterMode::Normal,
            success: false,
            duration_ms: 10_000,
            wipe_hp_percent: None,
        };

        assert_eq!(format_res_cell(&kill), "KILL");
        assert_eq!(format_res_cell(&low_wipe), "18%");
        assert_eq!(format_res_cell(&unknown_wipe), "WIPE");
        assert_eq!(format_banner_outcome(true, None), "KILL");
        assert_eq!(format_banner_outcome(false, Some(44.2)), "WIPE - 44.2% HP");
        assert_eq!(format_banner_outcome(false, None), "WIPE");

        assert!(outcome_sort_key(Some(&kill)) < outcome_sort_key(Some(&low_wipe)));
        assert!(outcome_sort_key(Some(&low_wipe)) < outcome_sort_key(Some(&high_wipe)));
        assert!(outcome_sort_key(Some(&high_wipe)) < outcome_sort_key(Some(&unknown_wipe)));
        assert!(outcome_sort_key(Some(&unknown_wipe)) < outcome_sort_key(None));
    }

    #[test]
    fn formats_local_file_urls_for_windows_and_unix_paths() {
        let win = Path::new(r"C:\Program Files\Guild Wars 2\addons\mistlog\cache\html\abc.html");
        assert_eq!(
            format_local_file_url(win),
            "file:///C:/Program%20Files/Guild%20Wars%202/addons/mistlog/cache/html/abc.html"
        );
        let unix = Path::new("/home/ph/report #1%2.html");
        assert_eq!(
            format_local_file_url(unix),
            "file:///home/ph/report%20%231%252.html"
        );
    }
}
