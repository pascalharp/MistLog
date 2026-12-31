use std::fmt::Write as _;
use std::path::Path;

use mistlog_core::{
    CachedOutcome, CorrelatedMechanic, DeathEvent, DeathHit, LogTimestamp, MechanicSeverity,
    PhaseSummary,
};

use crate::textures::BoonIcon;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoonThreshold {
    Ok,
    Warn,
    Low,
}

/// Evaluates warning/critical uptime thresholds for key raid boons.
/// Utility boons always return [`BoonThreshold::Ok`].
pub fn boon_threshold(boon: BoonIcon, value: f32) -> BoonThreshold {
    let v = if value.is_finite() { value } else { 0.0 };
    match boon {
        BoonIcon::Quickness | BoonIcon::Alacrity => {
            if v < 75.0 {
                BoonThreshold::Low
            } else if v < 90.0 {
                BoonThreshold::Warn
            } else {
                BoonThreshold::Ok
            }
        }
        BoonIcon::Might => {
            if v < 18.0 {
                BoonThreshold::Low
            } else if v < 22.0 {
                BoonThreshold::Warn
            } else {
                BoonThreshold::Ok
            }
        }
        BoonIcon::Fury | BoonIcon::Protection => {
            if v < 70.0 {
                BoonThreshold::Low
            } else if v < 85.0 {
                BoonThreshold::Warn
            } else {
                BoonThreshold::Ok
            }
        }
        BoonIcon::Stability
        | BoonIcon::Aegis
        | BoonIcon::Regeneration
        | BoonIcon::Vigor
        | BoonIcon::Resolution
        | BoonIcon::Swiftness
        | BoonIcon::Resistance => BoonThreshold::Ok,
    }
}

/// Formats a duration boon (`0.0..=100.0` %) as a compact integer percentage (e.g. `99%`).
pub fn format_boon_percent(value: f32) -> String {
    let clamped = if value.is_finite() {
        value.clamp(0.0, 100.0)
    } else {
        0.0
    };
    format!("{clamped:.0}%")
}

/// Formats a stacking boon (`Might`, `Stability`) to one decimal place (e.g. `24.8`).
pub fn format_boon_stacks(value: f32) -> String {
    let clamped = if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    };
    format!("{clamped:.1}")
}

/// Formats a boon value with one decimal place for hover tooltips.
pub fn format_boon_exact(boon: BoonIcon, value: f32) -> String {
    if boon.is_stacking() {
        format_boon_stacks(value)
    } else {
        let clamped = if value.is_finite() {
            value.clamp(0.0, 100.0)
        } else {
            0.0
        };
        format!("{clamped:.1}%")
    }
}

/// Formats signed millisecond deltas to tenths of a second (e.g. `"-4.5s"`, `"0.0s"`, `"+1.2s"`).
pub fn format_relative_ms(relative_ms: i64) -> String {
    let tenths = relative_ms / 100;
    let abs_tenths = tenths.unsigned_abs();
    let secs = abs_tenths / 10;
    let frac = abs_tenths % 10;
    match tenths.cmp(&0) {
        std::cmp::Ordering::Less => format!("-{secs}.{frac}s"),
        std::cmp::Ordering::Greater => format!("+{secs}.{frac}s"),
        std::cmp::Ordering::Equal => "0.0s".to_owned(),
    }
}

/// Collapses consecutive timestamps within `2_000` ms of a burst start into `mm:ss` or
/// `mm:ss (xN)`, formatting up to `max_shown` bursts with `", +{rem}"` on truncation.
pub fn format_collapsed_timestamps(times_ms: &[i64], max_shown: usize) -> String {
    if times_ms.is_empty() || max_shown == 0 {
        return String::new();
    }
    let mut sorted: Vec<i64> = times_ms.to_vec();
    sorted.sort_unstable();

    let mut bursts: Vec<(i64, usize)> = Vec::new();
    for t in sorted {
        if let Some((start, count)) = bursts.last_mut()
            && t.saturating_sub(*start) <= 2_000
        {
            *count = count.saturating_add(1);
        } else {
            bursts.push((t, 1));
        }
    }

    let shown = bursts.len().min(max_shown);
    let mut parts: Vec<String> = Vec::with_capacity(shown);
    for &(start, count) in bursts.iter().take(shown) {
        let ms = u64::try_from(start.max(0)).unwrap_or(0);
        let ts = format_duration_mmss(ms);
        if count > 1 {
            parts.push(format!("{ts} (x{count})"));
        } else {
            parts.push(ts);
        }
    }
    let mut out = parts.join(", ");
    if bursts.len() > shown {
        let rem = bursts.len() - shown;
        let _ = write!(out, ", +{rem}");
    }
    out
}

/// Compares two strings ASCII case-insensitively without heap allocation.
pub fn cmp_ascii_case_insensitive(a: &str, b: &str) -> std::cmp::Ordering {
    let ab = a.bytes().map(|c| c.to_ascii_lowercase());
    let bb = b.bytes().map(|c| c.to_ascii_lowercase());
    ab.cmp(bb)
}

/// Formats a single death recap hit as `Skill (dmg)` or `Skill [Condi] (dmg)`, omitting `(0)`
/// for zero-damage triggers or instakills.
pub fn format_death_hit_label(hit: &DeathHit) -> String {
    let raw_dmg = u64::from(hit.damage.unsigned_abs());
    match (hit.indirect, raw_dmg) {
        (true, 0) => format!("{} [Condi]", hit.skill_name),
        (false, 0) => hit.skill_name.clone(),
        (true, d) => format!("{} [Condi] ({})", hit.skill_name, format_u64_thousands(d)),
        (false, d) => format!("{} ({})", hit.skill_name, format_u64_thousands(d)),
    }
}

fn pick_primary_hit(hits: &[DeathHit]) -> Option<&DeathHit> {
    hits.iter()
        .filter(|h| h.damage != 0)
        .max_by_key(|h| (h.time_ms, h.damage.unsigned_abs()))
        .or_else(|| hits.iter().max_by_key(|h| h.time_ms))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollapsedMechanic {
    pub full_name: String,
    pub severity: MechanicSeverity,
    pub time_ms: i64,
    pub delta_ms: i64,
    pub hit_count: usize,
}

/// Keeps only `Critical` / `High` (`Sev0` / `Sev1`) mechanics within `[min_delta_ms, max_delta_ms]`,
/// deduplicated by readable `full_name` with hit counts and closest-to-zero timing.
pub fn filter_causal_mechanics(
    nearby: &[CorrelatedMechanic],
    min_delta_ms: i64,
    max_delta_ms: i64,
) -> Vec<CollapsedMechanic> {
    filter_mechanics_by_severity(nearby, MechanicSeverity::High, min_delta_ms, max_delta_ms)
}

fn filter_mechanics_by_severity(
    nearby: &[CorrelatedMechanic],
    max_severity: MechanicSeverity,
    min_delta_ms: i64,
    max_delta_ms: i64,
) -> Vec<CollapsedMechanic> {
    let mut out: Vec<CollapsedMechanic> = Vec::new();
    for mech in nearby {
        if mech.severity > max_severity
            || mech.delta_ms < min_delta_ms
            || mech.delta_ms > max_delta_ms
        {
            continue;
        }
        let display = if mech.full_name.trim().is_empty() {
            mech.name.trim()
        } else {
            mech.full_name.trim()
        };
        if let Some(existing) = out.iter_mut().find(|e| e.full_name == display) {
            existing.hit_count = existing.hit_count.saturating_add(1);
            if mech.delta_ms.unsigned_abs() < existing.delta_ms.unsigned_abs() {
                existing.delta_ms = mech.delta_ms;
                existing.time_ms = mech.time_ms;
            }
            if mech.severity < existing.severity {
                existing.severity = mech.severity;
            }
        } else {
            out.push(CollapsedMechanic {
                full_name: display.to_owned(),
                severity: mech.severity,
                time_ms: mech.time_ms,
                delta_ms: mech.delta_ms,
                hit_count: 1,
            });
        }
    }

    out.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.delta_ms.unsigned_abs().cmp(&b.delta_ms.unsigned_abs()))
            .then_with(|| a.full_name.cmp(&b.full_name))
    });
    out
}

/// Formats the collapsed `Likely cause` cell: uses `deathRecap` ground truth for deaths
/// (preferring positive-damage hits over trailing zero-damage triggers), otherwise up to 2
/// deduplicated `Critical`/`High` (falling back to `Medium`) mechanic `full_name`s in
/// `-2.5s..=+0.2s`.
pub fn format_likely_cause(nearby: &[CorrelatedMechanic], death: Option<&DeathEvent>) -> String {
    if let Some(d) = death
        && let Some(hit) = pick_primary_hit(&d.to_down).or_else(|| pick_primary_hit(&d.to_kill))
    {
        return format_death_hit_label(hit);
    }

    let lethal = filter_mechanics_by_severity(nearby, MechanicSeverity::High, -2_500, 200);
    let causal = if lethal.is_empty() {
        filter_mechanics_by_severity(nearby, MechanicSeverity::Medium, -2_500, 200)
    } else {
        lethal
    };

    if !causal.is_empty() {
        let shown = causal.len().min(2);
        let mut parts: Vec<&str> = Vec::with_capacity(shown);
        for item in causal.iter().take(shown) {
            parts.push(&item.full_name);
        }
        let mut out = parts.join(", ");
        if causal.len() > shown {
            let rem = causal.len() - shown;
            let _ = write!(out, ", +{rem}");
        }
        return out;
    }

    "-".to_owned()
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

    #[test]
    fn formats_boon_values_and_clamps_invalid_inputs() {
        assert_eq!(format_boon_percent(99.4), "99%");
        assert_eq!(format_boon_percent(99.6), "100%");
        assert_eq!(format_boon_percent(120.0), "100%");
        assert_eq!(format_boon_percent(-5.0), "0%");
        assert_eq!(format_boon_percent(f32::NAN), "0%");
        assert_eq!(format_boon_percent(f32::INFINITY), "0%");

        assert_eq!(format_boon_stacks(24.76), "24.8");
        assert_eq!(format_boon_stacks(-1.0), "0.0");
        assert_eq!(format_boon_stacks(f32::NAN), "0.0");

        assert_eq!(format_boon_exact(BoonIcon::Quickness, 94.64), "94.6%");
        assert_eq!(format_boon_exact(BoonIcon::Quickness, 105.0), "100.0%");
        assert_eq!(format_boon_exact(BoonIcon::Might, 24.76), "24.8");
        assert_eq!(format_boon_exact(BoonIcon::Stability, f32::NAN), "0.0");
    }

    #[test]
    fn evaluates_boon_thresholds_at_all_boundaries() {
        for boon in [BoonIcon::Quickness, BoonIcon::Alacrity] {
            assert_eq!(boon_threshold(boon, f32::NAN), BoonThreshold::Low);
            assert_eq!(boon_threshold(boon, 74.9), BoonThreshold::Low);
            assert_eq!(boon_threshold(boon, 75.0), BoonThreshold::Warn);
            assert_eq!(boon_threshold(boon, 89.9), BoonThreshold::Warn);
            assert_eq!(boon_threshold(boon, 90.0), BoonThreshold::Ok);
        }

        assert_eq!(boon_threshold(BoonIcon::Might, 17.9), BoonThreshold::Low);
        assert_eq!(boon_threshold(BoonIcon::Might, 18.0), BoonThreshold::Warn);
        assert_eq!(boon_threshold(BoonIcon::Might, 21.9), BoonThreshold::Warn);
        assert_eq!(boon_threshold(BoonIcon::Might, 22.0), BoonThreshold::Ok);

        for boon in [BoonIcon::Fury, BoonIcon::Protection] {
            assert_eq!(boon_threshold(boon, 69.9), BoonThreshold::Low);
            assert_eq!(boon_threshold(boon, 70.0), BoonThreshold::Warn);
            assert_eq!(boon_threshold(boon, 84.9), BoonThreshold::Warn);
            assert_eq!(boon_threshold(boon, 85.0), BoonThreshold::Ok);
        }

        for boon in [
            BoonIcon::Stability,
            BoonIcon::Aegis,
            BoonIcon::Regeneration,
            BoonIcon::Vigor,
            BoonIcon::Resolution,
            BoonIcon::Swiftness,
            BoonIcon::Resistance,
        ] {
            assert_eq!(boon_threshold(boon, 0.0), BoonThreshold::Ok);
            assert_eq!(boon_threshold(boon, f32::NAN), BoonThreshold::Ok);
        }
    }

    #[test]
    fn formats_relative_times_collapsed_bursts_and_death_hits() {
        assert_eq!(format_relative_ms(-4_500), "-4.5s");
        assert_eq!(format_relative_ms(-99), "0.0s");
        assert_eq!(format_relative_ms(0), "0.0s");
        assert_eq!(format_relative_ms(1_250), "+1.2s");

        assert_eq!(format_collapsed_timestamps(&[], 5), "");
        assert_eq!(format_collapsed_timestamps(&[42_000, 75_000], 0), "");
        assert_eq!(
            format_collapsed_timestamps(&[333_000, 333_100, 334_500, 340_000], 5),
            "5:33 (x3), 5:40"
        );
        assert_eq!(
            format_collapsed_timestamps(&[10_000, 20_000, 30_000, 40_000], 2),
            "0:10, 0:20, +2"
        );

        let direct = DeathHit {
            time_ms: 10_000,
            relative_ms: -2_000,
            skill_id: 1,
            skill_name: "Slam".to_owned(),
            indirect: false,
            source: "Boss".to_owned(),
            damage: 18_500,
        };
        let condi = DeathHit {
            indirect: true,
            skill_name: "Burning".to_owned(),
            damage: 1_200,
            ..direct.clone()
        };
        assert_eq!(format_death_hit_label(&direct), "Slam (18,500)");
        assert_eq!(format_death_hit_label(&condi), "Burning [Condi] (1,200)");
    }

    #[test]
    fn filters_causal_mechanics_and_formats_likely_cause() {
        let mechs = vec![
            CorrelatedMechanic {
                name: "Miss.Alac".to_owned(),
                full_name: "Missed Alacrity".to_owned(),
                severity: MechanicSeverity::Informational,
                time_ms: 9_800,
                delta_ms: -200,
            },
            CorrelatedMechanic {
                name: "Orb Push".to_owned(),
                full_name: "Orb Push".to_owned(),
                severity: MechanicSeverity::Low,
                time_ms: 9_900,
                delta_ms: -100,
            },
            CorrelatedMechanic {
                name: "Spread.H".to_owned(),
                full_name: "Targeted Expulsion (Spread)".to_owned(),
                severity: MechanicSeverity::High,
                time_ms: 10_000,
                delta_ms: 0,
            },
            CorrelatedMechanic {
                name: "Grav.Cru.H".to_owned(),
                full_name: "Gravity Crush".to_owned(),
                severity: MechanicSeverity::Critical,
                time_ms: 8_400,
                delta_ms: -1_600,
            },
            CorrelatedMechanic {
                name: "Grav.Cru.H".to_owned(),
                full_name: "Gravity Crush".to_owned(),
                severity: MechanicSeverity::Critical,
                time_ms: 9_200,
                delta_ms: -800,
            },
            CorrelatedMechanic {
                name: "Late.H".to_owned(),
                full_name: "Post Down Hit".to_owned(),
                severity: MechanicSeverity::Critical,
                time_ms: 11_800,
                delta_ms: 1_800,
            },
        ];

        let causal = filter_causal_mechanics(&mechs, -2_500, 200);
        assert_eq!(causal.len(), 2);
        assert_eq!(causal[0].full_name, "Gravity Crush");
        assert_eq!(causal[0].hit_count, 2);
        assert_eq!(causal[0].delta_ms, -800);
        assert_eq!(causal[1].full_name, "Targeted Expulsion (Spread)");

        assert_eq!(
            format_likely_cause(&mechs, None),
            "Gravity Crush, Targeted Expulsion (Spread)"
        );

        let death = DeathEvent {
            player_index: 0,
            death_time_ms: 12_000,
            to_down: vec![
                DeathHit {
                    time_ms: 11_800,
                    relative_ms: -200,
                    skill_id: 10,
                    skill_name: "Void Explosion".to_owned(),
                    indirect: false,
                    source: "Boss".to_owned(),
                    damage: 18_400,
                },
                DeathHit {
                    time_ms: 10_200,
                    relative_ms: -1_800,
                    skill_id: 9,
                    skill_name: "Earlier Chip".to_owned(),
                    indirect: false,
                    source: "Boss".to_owned(),
                    damage: 900,
                },
            ],
            to_kill: Vec::new(),
        };
        assert_eq!(
            format_likely_cause(&mechs, Some(&death)),
            "Void Explosion (18,400)"
        );

        assert_eq!(format_likely_cause(&mechs[..2], None), "-");

        let medium_only = vec![CorrelatedMechanic {
            name: "Shock".to_owned(),
            full_name: "Shockwave".to_owned(),
            severity: MechanicSeverity::Medium,
            time_ms: 9_500,
            delta_ms: -500,
        }];
        assert_eq!(format_likely_cause(&medium_only, None), "Shockwave");
    }

    #[test]
    fn likely_cause_prefers_damaging_hit_over_zero_damage_trigger_and_omits_zero_suffix() {
        let death_with_zero_tail = DeathEvent {
            player_index: 0,
            death_time_ms: 348_000,
            to_down: vec![
                DeathHit {
                    time_ms: 347_950,
                    relative_ms: -50,
                    skill_id: 1,
                    skill_name: "Swarm of Mordremoth".to_owned(),
                    indirect: false,
                    source: "Heart 2".to_owned(),
                    damage: 21_893,
                },
                DeathHit {
                    time_ms: 348_000,
                    relative_ms: 0,
                    skill_id: 2,
                    skill_name: "Gravity Crush".to_owned(),
                    indirect: false,
                    source: "Dragonvoid".to_owned(),
                    damage: 0,
                },
            ],
            to_kill: Vec::new(),
        };
        assert_eq!(
            format_likely_cause(&[], Some(&death_with_zero_tail)),
            "Swarm of Mordremoth (21,893)"
        );

        let pure_zero_wipe = DeathEvent {
            player_index: 0,
            death_time_ms: 361_000,
            to_down: Vec::new(),
            to_kill: vec![DeathHit {
                time_ms: 361_000,
                relative_ms: 0,
                skill_id: 3,
                skill_name: "Void Discharge".to_owned(),
                indirect: false,
                source: "Dragonvoid".to_owned(),
                damage: 0,
            }],
        };
        assert_eq!(
            format_likely_cause(&[], Some(&pure_zero_wipe)),
            "Void Discharge"
        );
        assert_eq!(
            cmp_ascii_case_insensitive("alpha", "BETA"),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            cmp_ascii_case_insensitive("Gamma", "gamma"),
            std::cmp::Ordering::Equal
        );
    }
}
