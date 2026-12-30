use std::path::Path;

use mistlog_core::{CachedOutcome, LogTimestamp, PhaseSummary};

pub fn format_compact_time(ts: Option<LogTimestamp>, modified_unix_secs: u64) -> String {
    if let Some(t) = ts {
        format!("{:02}-{:02} {:02}:{:02}", t.month, t.day, t.hour, t.minute)
    } else if modified_unix_secs > 0 {
        format!("#{:05}", modified_unix_secs % 100_000)
    } else {
        "-- --:--".to_owned()
    }
}

pub fn format_full_time(ts: Option<LogTimestamp>, time_start_std: Option<&str>) -> String {
    if let Some(t) = ts {
        return t.to_string();
    }
    if let Some(raw) = time_start_std.map(str::trim).filter(|s| !s.is_empty()) {
        return raw.chars().take(19).collect();
    }
    "Unknown".to_owned()
}

pub fn format_duration_mmss(duration_ms: u64) -> String {
    let total_secs = duration_ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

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

pub fn format_res_cell(outcome: &CachedOutcome) -> String {
    if outcome.success {
        "KILL".to_owned()
    } else if let Some(hp) = outcome.wipe_hp_percent {
        format!("{hp:.0}%")
    } else {
        "WIPE".to_owned()
    }
}

pub fn format_banner_outcome(
    success: bool,
    wipe_hp_percent: Option<f32>,
    wipe_phase_name: Option<&str>,
) -> String {
    if success {
        return "KILL".to_owned();
    }
    let phase = wipe_phase_name.map(str::trim).filter(|s| !s.is_empty());
    match (phase, wipe_hp_percent) {
        (Some(name), Some(hp)) => format!("WIPE - {name} ({hp:.1}% HP)"),
        (Some(name), None) => format!("WIPE - {name}"),
        (None, Some(hp)) => format!("WIPE - {hp:.1}% HP"),
        (None, None) => "WIPE".to_owned(),
    }
}

/// Formats compact inline down/death status tags for a player row.
/// Returns `Some((label, is_dead))` when `downs > 0 || deaths > 0`.
pub fn format_down_death_tag(downs: u32, deaths: u32) -> Option<(String, bool)> {
    match (downs, deaths) {
        (0, 0) => None,
        (d, 0) => Some((format!("{d} down"), false)),
        (0, 1) => Some(("dead".to_owned(), true)),
        (0, k) => Some((format!("{k} dead"), true)),
        (d, 1) => Some((format!("{d} down, dead"), true)),
        (d, k) => Some((format!("{d} down, {k} dead"), true)),
    }
}

/// Converts a local filesystem path into a browser-compatible `file://` URL.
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
pub fn outcome_sort_key(outcome: Option<&CachedOutcome>) -> f32 {
    match outcome {
        Some(o) if o.success => -1.0,
        Some(o) => o.wipe_hp_percent.unwrap_or(101.0),
        None => 200.0,
    }
}

/// Formats a phase's duration and `[start - end]` fight window, e.g. `1:12 (0:45 - 1:57)`.
pub fn format_phase_range(start_ms: i64, end_ms: i64) -> String {
    let start = u64::try_from(start_ms.max(0)).unwrap_or(0);
    let end = u64::try_from(end_ms.max(0)).unwrap_or(0);
    let dur = end.saturating_sub(start);
    format!(
        "{} ({} - {})",
        format_duration_mmss(dur),
        format_duration_mmss(start),
        format_duration_mmss(end)
    )
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhaseBarRows {
    pub row1: Vec<usize>,
    pub row2: Vec<usize>,
    pub active_row1: usize,
}

/// Computes Elite Insights' 2-level phase bar rows from normalized `PhaseSummary` data.
///
/// Row 1 contains `Full Fight` (`0`) followed by `phases[0].sub_phases` (falling back to all
/// non-breakbar phases when `sub_phases` is empty). Row 2 contains child `sub_phases` of the
/// active top-level phase when present.
pub fn compute_phase_rows(phases: &[PhaseSummary], selected_idx: usize) -> PhaseBarRows {
    if phases.len() <= 1 {
        return PhaseBarRows::default();
    }

    let mut row1 = vec![0usize];
    if phases[0].sub_phases.is_empty() {
        for (idx, phase) in phases.iter().enumerate().skip(1) {
            if !phase.breakbar_phase {
                row1.push(idx);
            }
        }
    } else {
        for &idx in &phases[0].sub_phases {
            if idx > 0 && idx < phases.len() && !row1.contains(&idx) {
                row1.push(idx);
            }
        }
    }

    let active_row1 = if selected_idx < phases.len() && row1.contains(&selected_idx) {
        selected_idx
    } else {
        row1.iter()
            .copied()
            .filter(|&parent_idx| parent_idx != 0)
            .find(|&parent_idx| {
                phases
                    .get(parent_idx)
                    .is_some_and(|p| p.sub_phases.contains(&selected_idx))
            })
            .unwrap_or(0)
    };

    let mut row2 = Vec::new();
    if active_row1 != 0
        && let Some(parent) = phases.get(active_row1)
    {
        for &idx in &parent.sub_phases {
            if idx != active_row1 && idx < phases.len() && !row2.contains(&idx) {
                row2.push(idx);
            }
        }
    }

    PhaseBarRows {
        row1,
        row2,
        active_row1,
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
            wipe_phase_name: None,
        };
        let low_wipe = CachedOutcome {
            encounter_name: "HT".to_owned(),
            mode: EncounterMode::Challenge,
            success: false,
            duration_ms: 366_000,
            wipe_hp_percent: Some(18.4),
            wipe_phase_name: Some("Kralkatorrik".to_owned()),
        };
        let high_wipe = CachedOutcome {
            encounter_name: "HT".to_owned(),
            mode: EncounterMode::LegendaryChallenge,
            success: false,
            duration_ms: 54_000,
            wipe_hp_percent: Some(91.0),
            wipe_phase_name: Some("Purification 2".to_owned()),
        };
        let unknown_wipe = CachedOutcome {
            encounter_name: "X".to_owned(),
            mode: EncounterMode::Normal,
            success: false,
            duration_ms: 10_000,
            wipe_hp_percent: None,
            wipe_phase_name: None,
        };

        assert_eq!(format_res_cell(&kill), "KILL");
        assert_eq!(format_res_cell(&low_wipe), "18%");
        assert_eq!(format_res_cell(&unknown_wipe), "WIPE");
        assert_eq!(format_banner_outcome(true, None, None), "KILL");
        assert_eq!(
            format_banner_outcome(false, Some(44.2), None),
            "WIPE - 44.2% HP"
        );
        assert_eq!(
            format_banner_outcome(false, Some(100.0), Some("Purification 2")),
            "WIPE - Purification 2 (100.0% HP)"
        );
        assert_eq!(
            format_banner_outcome(false, None, Some("Purification 2")),
            "WIPE - Purification 2"
        );
        assert_eq!(format_banner_outcome(false, None, None), "WIPE");

        assert_eq!(format_down_death_tag(0, 0), None);
        assert_eq!(
            format_down_death_tag(1, 0),
            Some(("1 down".to_owned(), false))
        );
        assert_eq!(format_down_death_tag(0, 1), Some(("dead".to_owned(), true)));
        assert_eq!(
            format_down_death_tag(0, 2),
            Some(("2 dead".to_owned(), true))
        );
        assert_eq!(
            format_down_death_tag(2, 1),
            Some(("2 down, dead".to_owned(), true))
        );
        assert_eq!(
            format_down_death_tag(2, 3),
            Some(("2 down, 3 dead".to_owned(), true))
        );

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

    fn make_phase(name: &str, breakbar_phase: bool, sub_phases: Vec<usize>) -> PhaseSummary {
        PhaseSummary {
            name: name.to_owned(),
            start_ms: 0,
            end_ms: 10_000,
            breakbar_phase,
            target_indices: Vec::new(),
            sub_phases,
            players: Vec::new(),
        }
    }

    #[test]
    fn format_phase_range_formats_duration_and_bounds() {
        assert_eq!(format_phase_range(45_000, 117_000), "1:12 (0:45 - 1:57)");
        assert_eq!(format_phase_range(-5_000, 30_000), "0:30 (0:00 - 0:30)");
        assert_eq!(format_phase_range(60_000, 10_000), "0:00 (1:00 - 0:10)");
    }

    #[test]
    fn compute_phase_rows_hides_single_phase_and_resolves_two_level_hierarchy() {
        let single = vec![make_phase("Full Fight", false, Vec::new())];
        assert_eq!(compute_phase_rows(&single, 0), PhaseBarRows::default());

        let nested = vec![
            make_phase("Full Fight", false, vec![1, 2]),
            make_phase("Jormag", false, vec![3]),
            make_phase("Primordus", false, Vec::new()),
            make_phase("Jormag Breakbar", true, Vec::new()),
        ];

        let full = compute_phase_rows(&nested, 0);
        assert_eq!(full.row1, vec![0, 1, 2]);
        assert_eq!(full.row2, [] as [usize; 0]);
        assert_eq!(full.active_row1, 0);

        let jormag = compute_phase_rows(&nested, 1);
        assert_eq!(jormag.row1, vec![0, 1, 2]);
        assert_eq!(jormag.row2, vec![3]);
        assert_eq!(jormag.active_row1, 1);

        let child = compute_phase_rows(&nested, 3);
        assert_eq!(child.row1, vec![0, 1, 2]);
        assert_eq!(child.row2, vec![3]);
        assert_eq!(child.active_row1, 1);

        let fallback = vec![
            make_phase("Full Fight", false, Vec::new()),
            make_phase("Phase 1", false, Vec::new()),
            make_phase("Breakbar 1", true, Vec::new()),
            make_phase("Phase 2", false, Vec::new()),
        ];
        let fb_rows = compute_phase_rows(&fallback, 3);
        assert_eq!(fb_rows.row1, vec![0, 1, 3]);
        assert_eq!(fb_rows.row2, [] as [usize; 0]);
        assert_eq!(fb_rows.active_row1, 3);
    }
}
