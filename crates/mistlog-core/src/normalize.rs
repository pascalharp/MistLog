use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::constants::{
    BOON_AEGIS, BOON_ALACRITY, BOON_FURY, BOON_MIGHT, BOON_PROTECTION, BOON_QUICKNESS,
    BOON_REGENERATION, BOON_RESISTANCE, BOON_RESOLUTION, BOON_STABILITY, BOON_SWIFTNESS,
    BOON_VIGOR,
};
use crate::ei_schema::{
    BuffDesc, JsonBuffsUptime, JsonDeathRecapItem, JsonLog, JsonNpc, JsonPhase, JsonPlayer,
    SkillDesc,
};
use crate::error::{MistLogError, Result};
use crate::model::{
    CACHE_SCHEMA_VERSION, CompactReport, CoreBoons, DeathEvent, DeathHit, DownEvent, EncounterMeta,
    EncounterMode, MechanicHit, MechanicSeverity, MechanicSummary, PhaseSummary, PlayerInfo,
    PlayerPhaseStats, Profession, TimelineData,
};
use crate::parser::LogParser;

/// Streams and deserializes a raw `GW2EIJSON` file using `BufReader`, then normalizes it into
/// a lean [`CompactReport`].
///
/// # Errors
///
/// Returns [`MistLogError::IoPath`] if opening the file fails or [`MistLogError::Json`] if
/// deserialization fails.
pub fn parse_and_normalize_file(json_path: &Path) -> Result<CompactReport> {
    let file = File::open(json_path).map_err(|err| MistLogError::io_path(json_path, err))?;
    let reader = BufReader::new(file);
    let log: JsonLog = serde_json::from_reader(reader)?;
    Ok(normalize_json_log(&log))
}

/// Runs a [`LogParser`], normalizes the emitted temp JSON on a blocking worker, and immediately
/// drops [`crate::parser::RawJsonOutput`] so the large temp `.json` file is deleted.
///
/// # Errors
///
/// Propagates parser errors from `parser`, [`MistLogError::TaskJoin`] if the blocking worker
/// panics, or [`MistLogError::IoPath`] / [`MistLogError::Json`] if normalizing fails.
pub async fn parse_log_to_compact(
    parser: &dyn LogParser,
    log_path: &Path,
    cancel: CancellationToken,
) -> Result<CompactReport> {
    let raw = parser.parse_to_raw_json(log_path, cancel).await?;
    let json_path = raw.json_path.clone();
    let report = tokio::task::spawn_blocking(move || parse_and_normalize_file(&json_path))
        .await
        .map_err(|err| MistLogError::TaskJoin(err.to_string()))??;
    drop(raw);
    Ok(report)
}

/// Converts a deserialized `GW2EIJSON` [`JsonLog`] into `MistLog`'s compact UI domain model.
pub(crate) fn normalize_json_log(log: &JsonLog) -> CompactReport {
    let included_players = select_included_players(&log.players);
    let players: Vec<PlayerInfo> = included_players
        .iter()
        .map(|(_, p)| PlayerInfo {
            name: non_empty_or(p.name.as_deref(), "Unknown"),
            account: non_empty_or(p.account.as_deref(), ""),
            group: p.group,
            profession: Profession::from_ei_name(p.profession.as_deref().unwrap_or("")),
        })
        .collect();

    let resolved_targets_per_phase: Vec<Vec<usize>> = log
        .phases
        .iter()
        .map(|phase| resolve_phase_targets(phase, &log.targets))
        .collect();

    let primary_target_idx = find_primary_target_index(log, resolved_targets_per_phase.first());
    let primary_target = primary_target_idx.and_then(|idx| log.targets.get(idx));

    let encounter = build_encounter_meta(log, primary_target);
    let phases = build_phases(log, &included_players, &resolved_targets_per_phase);
    let mechanics = build_mechanics(log, &players);
    let deaths = build_deaths(&included_players, &log.skill_map, &log.buff_map);
    let downs = extract_status_events(&mechanics, "Downed");
    let got_ups = extract_status_events(&mechanics, "Got up");
    let timeline = build_timeline(
        log,
        &included_players,
        resolved_targets_per_phase.first(),
        primary_target,
    );

    CompactReport {
        schema_version: CACHE_SCHEMA_VERSION,
        encounter,
        players,
        phases,
        mechanics,
        deaths,
        downs,
        got_ups,
        timeline,
    }
}

fn select_included_players(players: &[JsonPlayer]) -> Vec<(usize, &JsonPlayer)> {
    let non_friendly: Vec<(usize, &JsonPlayer)> = players
        .iter()
        .enumerate()
        .filter(|(_, p)| p.friendly_npc != Some(true))
        .collect();

    let has_squad_player = non_friendly
        .iter()
        .any(|(_, p)| p.not_in_squad != Some(true));

    if has_squad_player {
        non_friendly
            .into_iter()
            .filter(|(_, p)| p.not_in_squad != Some(true))
            .collect()
    } else {
        non_friendly
    }
}

fn resolve_phase_targets(phase: &JsonPhase, targets: &[JsonNpc]) -> Vec<usize> {
    let mut indices = if phase.target_priorities.is_empty() {
        phase
            .targets
            .iter()
            .copied()
            .filter(|&idx| targets.get(idx).is_some_and(|t| !t.is_fake))
            .collect::<Vec<_>>()
    } else {
        let prioritized: Vec<usize> = phase
            .target_priorities
            .iter()
            .filter(|(_, priority)| {
                priority.eq_ignore_ascii_case("MAIN") || priority.eq_ignore_ascii_case("BLOCKING")
            })
            .map(|(&idx, _)| idx)
            .filter(|&idx| idx < targets.len())
            .collect();

        let non_fake: Vec<usize> = prioritized
            .iter()
            .copied()
            .filter(|&idx| targets.get(idx).is_some_and(|t| !t.is_fake))
            .collect();

        if non_fake.is_empty() {
            prioritized
        } else {
            non_fake
        }
    };

    indices.sort_unstable();
    indices.dedup();
    indices
}

fn find_primary_target_index(log: &JsonLog, phase0_targets: Option<&Vec<usize>>) -> Option<usize> {
    if let Some(phase0) = log.phases.first() {
        let mut main_indices: Vec<usize> = phase0
            .target_priorities
            .iter()
            .filter(|(_, priority)| priority.eq_ignore_ascii_case("MAIN"))
            .map(|(&idx, _)| idx)
            .filter(|&idx| log.targets.get(idx).is_some_and(|t| !t.is_fake))
            .collect();
        main_indices.sort_unstable();
        if let Some(&first_main) = main_indices.first() {
            return Some(first_main);
        }
    }

    if let Some(first_phase0) = phase0_targets.and_then(|v| v.first()).copied() {
        return Some(first_phase0);
    }

    log.targets.iter().position(|t| !t.is_fake)
}

fn is_real_boss_target(target: &JsonNpc) -> bool {
    !target.is_fake && target.total_health > 0
}

fn best_real_target_for_phase<'a>(log: &'a JsonLog, phase: &JsonPhase) -> Option<&'a JsonNpc> {
    let main_candidates: Vec<usize> = phase
        .target_priorities
        .iter()
        .filter(|(_, priority)| priority.eq_ignore_ascii_case("MAIN"))
        .map(|(&idx, _)| idx)
        .collect();
    let pool: &[usize] = if main_candidates.is_empty() {
        &phase.targets
    } else {
        &main_candidates
    };

    pool.iter()
        .copied()
        .filter_map(|idx| {
            let target = log.targets.get(idx)?;
            if !is_real_boss_target(target) {
                return None;
            }
            Some((target.last_aware, idx, target))
        })
        .max_by_key(|(last_aware, idx, _)| (*last_aware, *idx))
        .map(|(_, _, target)| target)
}

fn find_wipe_target<'a>(
    log: &'a JsonLog,
    primary_target: Option<&'a JsonNpc>,
) -> (Option<String>, Option<&'a JsonNpc>) {
    // Prefer the latest active non-breakbar sub-phase's real boss target so multi-boss fights
    // like Harvest Temple CM report the dragon fought at wipe time rather than an unspawned
    // placeholder (`totalHealth == -1`) or an earlier defeated phase boss.
    let subphase_target = log
        .phases
        .iter()
        .skip(1)
        .filter(|p| !p.breakbar_phase && p.start < log.duration_ms.max(1))
        .filter_map(|p| best_real_target_for_phase(log, p).map(|t| (p.end, p.start, p, t)))
        .max_by_key(|(end, start, _, _)| (*end, *start))
        .map(|(_, _, phase, target)| {
            let phase_name = phase
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            (phase_name, Some(target))
        });
    if let Some(found) = subphase_target {
        return found;
    }

    if let Some(phase0) = log.phases.first()
        && let Some(target) = best_real_target_for_phase(log, phase0)
    {
        return (None, Some(target));
    }

    let fallback = primary_target
        .filter(|t| is_real_boss_target(t))
        .or(primary_target);
    (None, fallback)
}

fn build_encounter_meta(log: &JsonLog, primary_target: Option<&JsonNpc>) -> EncounterMeta {
    let name = log
        .name
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| log.fight_name.as_deref().filter(|s| !s.is_empty()))
        .unwrap_or("Unknown Encounter")
        .to_owned();

    let ei_log_id = if log.ei_log_id != 0 {
        log.ei_log_id
    } else {
        log.ei_encounter_id
    };

    let mode = if log.is_legendary_cm {
        EncounterMode::LegendaryChallenge
    } else if log.is_cm {
        EncounterMode::Challenge
    } else {
        EncounterMode::Normal
    };

    let (wipe_phase_name, wipe_hp_percent) = if log.success {
        (None, None)
    } else {
        let (phase_name, target) = find_wipe_target(log, primary_target);
        let hp =
            target.map(|t| f64_to_f32_finite((100.0 - t.health_percent_burned).clamp(0.0, 100.0)));
        (phase_name, hp)
    };

    let recorded_by = log.recorded_by.clone().unwrap_or_default();
    let recorded_account = log
        .recorded_account_by
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            if recorded_by.is_empty() {
                return None;
            }
            log.players
                .iter()
                .find(|p| p.name.as_deref() == Some(recorded_by.as_str()))
                .and_then(|p| p.account.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_default();

    EncounterMeta {
        name,
        trigger_id: log.trigger_id,
        ei_log_id,
        mode,
        success: log.success,
        targetless: log.targetless,
        duration_ms: i64_to_u64(log.duration_ms),
        wipe_hp_percent,
        wipe_phase_name,
        primary_target_name: primary_target.and_then(|t| t.name.clone()),
        time_start_std: log.time_start_std.clone().unwrap_or_default(),
        arc_version: log.arc_version.clone().unwrap_or_default(),
        ei_version: log.elite_insights_version.clone().unwrap_or_default(),
        recorded_by,
        recorded_account,
    }
}

fn build_phases(
    log: &JsonLog,
    included_players: &[(usize, &JsonPlayer)],
    resolved_targets_per_phase: &[Vec<usize>],
) -> Vec<PhaseSummary> {
    log.phases
        .iter()
        .enumerate()
        .map(|(phase_idx, phase)| {
            let target_indices = resolved_targets_per_phase
                .get(phase_idx)
                .cloned()
                .unwrap_or_default();

            let players = included_players
                .iter()
                .enumerate()
                .map(|(player_idx, (_, raw_player))| {
                    build_player_phase_stats(player_idx, phase_idx, raw_player, &target_indices)
                })
                .collect();

            let mut sub_phases = Vec::new();
            for &sub_idx in &phase.sub_phases {
                if sub_idx != phase_idx
                    && sub_idx < log.phases.len()
                    && !sub_phases.contains(&sub_idx)
                {
                    sub_phases.push(sub_idx);
                }
            }

            PhaseSummary {
                name: non_empty_or(phase.name.as_deref(), "Phase"),
                start_ms: phase.start,
                end_ms: phase.end,
                breakbar_phase: phase.breakbar_phase,
                target_indices,
                sub_phases,
                players,
            }
        })
        .collect()
}

fn build_player_phase_stats(
    player_index: usize,
    phase_idx: usize,
    raw: &JsonPlayer,
    target_indices: &[usize],
) -> PlayerPhaseStats {
    let mut target_dps: i64 = 0;
    let mut target_damage: i64 = 0;
    let mut target_power_dps: i64 = 0;
    let mut target_condi_dps: i64 = 0;
    let mut target_breakbar: f64 = 0.0;

    for &t_idx in target_indices {
        if let Some(stats) = raw
            .dps_targets
            .get(t_idx)
            .and_then(|per_phase| per_phase.get(phase_idx))
        {
            target_dps = target_dps.saturating_add(stats.dps);
            target_damage = target_damage.saturating_add(stats.damage);
            target_power_dps = target_power_dps.saturating_add(stats.power_dps);
            target_condi_dps = target_condi_dps.saturating_add(stats.condi_dps);
            target_breakbar += stats.breakbar_damage;
        }
    }

    let all = raw.dps_all.get(phase_idx);
    let def = raw.defenses.get(phase_idx);
    let sup = raw.support.get(phase_idx);
    let active_time_ms = raw.active_times.get(phase_idx).copied().unwrap_or(0);

    PlayerPhaseStats {
        player_index,
        target_dps: i64_to_u32(target_dps),
        target_damage: i64_to_u64(target_damage),
        target_power_dps: i64_to_u32(target_power_dps),
        target_condi_dps: i64_to_u32(target_condi_dps),
        target_breakbar: f64_to_f32_finite(target_breakbar),
        all_dps: all.map_or(0, |s| i64_to_u32(s.dps)),
        all_damage: all.map_or(0, |s| i64_to_u64(s.damage)),
        all_breakbar: all.map_or(0.0, |s| f64_to_f32_finite(s.breakbar_damage)),
        downs: def.map_or(0, |d| i64_to_u32(d.down_count)),
        deaths: def.map_or(0, |d| i64_to_u32(d.dead_count)),
        resurrects: sup.map_or(0, |s| i64_to_u32(s.resurrects)),
        resurrect_time_ms: sup.map_or(0, |s| secs_to_u64_ms(s.resurrect_time)),
        damage_taken: def.map_or(0, |d| i64_to_u64(d.damage_taken)),
        active_time_ms: i64_to_u64(active_time_ms),
        boons_total: extract_core_boons(&raw.buff_uptimes, phase_idx),
        boons_active: extract_core_boons(&raw.buff_uptimes_active, phase_idx),
    }
}

fn extract_core_boons(uptimes: &[JsonBuffsUptime], phase_idx: usize) -> CoreBoons {
    let mut boons = CoreBoons::default();

    for entry in uptimes {
        let Some(Some(data)) = entry.buff_data.get(phase_idx) else {
            continue;
        };
        let value = f64_to_f32_finite(data.uptime);
        let Ok(id) = u64::try_from(entry.id) else {
            continue;
        };

        match id {
            BOON_QUICKNESS => boons.quickness = value,
            BOON_ALACRITY => boons.alacrity = value,
            BOON_MIGHT => boons.might = value,
            BOON_FURY => boons.fury = value,
            BOON_PROTECTION => boons.protection = value,
            BOON_STABILITY => boons.stability = value,
            BOON_AEGIS => boons.aegis = value,
            BOON_REGENERATION => boons.regeneration = value,
            BOON_VIGOR => boons.vigor = value,
            BOON_RESOLUTION => boons.resolution = value,
            BOON_SWIFTNESS => boons.swiftness = value,
            BOON_RESISTANCE => boons.resistance = value,
            _ => {}
        }
    }

    boons
}

fn build_mechanics(log: &JsonLog, players: &[PlayerInfo]) -> Vec<MechanicSummary> {
    let by_name: HashMap<&str, usize> = players
        .iter()
        .enumerate()
        .map(|(idx, p)| (p.name.as_str(), idx))
        .collect();

    log.mechanics
        .iter()
        .map(|m| {
            let name = non_empty_or(m.name.as_deref(), "Mechanic");
            let full_name = non_empty_or(m.full_name.as_deref(), &name);
            let hits = m
                .mechanics_data
                .iter()
                .map(|ev| {
                    let player_index = ev
                        .actor
                        .as_deref()
                        .and_then(|actor| by_name.get(actor).copied());
                    MechanicHit {
                        time_ms: ev.time,
                        player_index,
                    }
                })
                .collect();

            MechanicSummary {
                name,
                full_name,
                description: m.description.clone().unwrap_or_default(),
                severity: MechanicSeverity::from_ei_str(m.severity.as_deref().unwrap_or("")),
                hits,
            }
        })
        .collect()
}

fn build_deaths(
    included_players: &[(usize, &JsonPlayer)],
    skill_map: &HashMap<String, SkillDesc>,
    buff_map: &HashMap<String, BuffDesc>,
) -> Vec<DeathEvent> {
    let mut events = Vec::new();

    for (player_index, (_, raw)) in included_players.iter().enumerate() {
        for recap in &raw.death_recap {
            let to_down = recap
                .to_down
                .iter()
                .map(|hit| map_death_hit(hit, recap.death_time, skill_map, buff_map))
                .collect();
            let to_kill = recap
                .to_kill
                .iter()
                .map(|hit| map_death_hit(hit, recap.death_time, skill_map, buff_map))
                .collect();

            events.push(DeathEvent {
                player_index,
                death_time_ms: recap.death_time,
                to_down,
                to_kill,
            });
        }
    }

    events.sort_by(|a, b| {
        a.death_time_ms
            .cmp(&b.death_time_ms)
            .then_with(|| a.player_index.cmp(&b.player_index))
    });

    events
}

fn extract_status_events(mechanics: &[MechanicSummary], mechanic_name: &str) -> Vec<DownEvent> {
    let mut events = Vec::new();
    for mech in mechanics {
        if !mech.name.trim().eq_ignore_ascii_case(mechanic_name) {
            continue;
        }
        for hit in &mech.hits {
            if let Some(player_index) = hit.player_index {
                events.push(DownEvent {
                    player_index,
                    time_ms: hit.time_ms,
                });
            }
        }
    }

    events.sort_by(|a, b| {
        a.time_ms
            .cmp(&b.time_ms)
            .then_with(|| a.player_index.cmp(&b.player_index))
    });
    events
}

fn map_death_hit(
    hit: &JsonDeathRecapItem,
    death_time_ms: i64,
    skill_map: &HashMap<String, SkillDesc>,
    buff_map: &HashMap<String, BuffDesc>,
) -> DeathHit {
    let skill_name = resolve_skill_or_buff_name(hit.id, hit.indirect_damage, skill_map, buff_map);
    DeathHit {
        time_ms: hit.time,
        relative_ms: hit.time.saturating_sub(death_time_ms),
        skill_id: hit.id,
        skill_name,
        indirect: hit.indirect_damage,
        source: non_empty_or(hit.src.as_deref(), "Unknown"),
        damage: hit.damage,
    }
}

fn resolve_skill_or_buff_name(
    id: i64,
    indirect: bool,
    skill_map: &HashMap<String, SkillDesc>,
    buff_map: &HashMap<String, BuffDesc>,
) -> String {
    let skill_key = format!("s{id}");
    let buff_key = format!("b{id}");

    let lookup_skill = || {
        skill_map
            .get(&skill_key)
            .and_then(|s| s.name.as_deref())
            .filter(|s| !s.is_empty())
    };
    let lookup_buff = || {
        buff_map
            .get(&buff_key)
            .and_then(|b| b.name.as_deref())
            .filter(|s| !s.is_empty())
    };

    let resolved = if indirect {
        lookup_buff().or_else(lookup_skill)
    } else {
        lookup_skill().or_else(lookup_buff)
    };

    resolved.map_or_else(|| format!("Unknown (#{id})"), ToOwned::to_owned)
}

fn build_timeline(
    log: &JsonLog,
    included_players: &[(usize, &JsonPlayer)],
    phase0_targets: Option<&Vec<usize>>,
    primary_target: Option<&JsonNpc>,
) -> TimelineData {
    let mut player_target_dmg_1s = Vec::with_capacity(included_players.len());
    let mut squad_len = 0usize;

    for (_, raw) in included_players {
        let cumulative = if !log.targetless
            && let Some(targets) = phase0_targets
            && !targets.is_empty()
            && !raw.target_damage_1s.is_empty()
        {
            sum_cumulative_series(
                targets
                    .iter()
                    .filter_map(|&t_idx| raw.target_damage_1s.get(t_idx))
                    .filter_map(|per_phase| per_phase.first())
                    .map(Vec::as_slice),
            )
        } else {
            raw.damage_1s.first().cloned().unwrap_or_default()
        };

        let deltas = cumulative_to_deltas(&cumulative);
        if deltas.len() > squad_len {
            squad_len = deltas.len();
        }
        player_target_dmg_1s.push(deltas);
    }

    let mut squad_target_dmg_1s = vec![0u32; squad_len];
    for series in &player_target_dmg_1s {
        for (idx, &delta) in series.iter().enumerate() {
            if let Some(slot) = squad_target_dmg_1s.get_mut(idx) {
                *slot = slot.saturating_add(delta);
            }
        }
    }

    let boss_hp_percents = primary_target.map_or_else(Vec::new, |target| {
        target
            .health_percents
            .iter()
            .map(|&[t_ms, hp]| {
                let time = f64_to_u32_clamped(t_ms);
                let pct = f64_to_f32_finite(hp.clamp(0.0, 100.0));
                (time, pct)
            })
            .collect()
    });

    TimelineData {
        duration_ms: i64_to_u64(log.duration_ms),
        squad_target_dmg_1s,
        player_target_dmg_1s,
        boss_hp_percents,
    }
}

fn sum_cumulative_series<'a>(series: impl Iterator<Item = &'a [i64]>) -> Vec<i64> {
    let mut sum: Vec<i64> = Vec::new();
    for s in series {
        if s.len() > sum.len() {
            sum.resize(s.len(), 0);
        }
        for (idx, &val) in s.iter().enumerate() {
            if let Some(slot) = sum.get_mut(idx) {
                *slot = slot.saturating_add(val);
            }
        }
    }
    sum
}

fn cumulative_to_deltas(cumulative: &[i64]) -> Vec<u32> {
    if cumulative.len() <= 1 {
        return Vec::new();
    }

    let mut deltas = Vec::with_capacity(cumulative.len() - 1);
    for pair in cumulative.windows(2) {
        let diff = pair[1].saturating_sub(pair[0]);
        deltas.push(i64_to_u32(diff));
    }
    deltas
}

fn non_empty_or(value: Option<&str>, fallback: &str) -> String {
    value
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn i64_to_u64(val: i64) -> u64 {
    if val <= 0 { 0 } else { val.unsigned_abs() }
}

fn i64_to_u32(val: i64) -> u32 {
    u32::try_from(i64_to_u64(val)).unwrap_or(u32::MAX)
}

#[allow(clippy::cast_possible_truncation)]
fn f64_to_f32_finite(val: f64) -> f32 {
    if val.is_finite() {
        let cast = val as f32;
        if cast.is_finite() { cast } else { 0.0 }
    } else {
        0.0
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn f64_to_u32_clamped(val: f64) -> u32 {
    if !val.is_finite() || val <= 0.0 {
        0
    } else if val >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        val as u32
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn secs_to_u64_ms(secs: f64) -> u64 {
    if !secs.is_finite() || secs <= 0.0 {
        return 0;
    }
    let ms = (secs * 1000.0).round();
    if !ms.is_finite() || ms <= 0.0 {
        0
    } else if ms >= u64::MAX as f64 {
        u64::MAX
    } else {
        ms as u64
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::future::Future;
    use std::pin::Pin;

    use tempfile::tempdir;

    use super::*;
    use crate::parser::RawJsonOutput;

    struct StubParser {
        temp_dir: std::path::PathBuf,
        json_path: std::path::PathBuf,
    }

    impl LogParser for StubParser {
        fn parse_to_raw_json<'a>(
            &'a self,
            _log_path: &'a Path,
            _cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<RawJsonOutput>> + Send + 'a>> {
            let temp_dir = self.temp_dir.clone();
            let json_path = self.json_path.clone();
            Box::pin(async move {
                Ok(RawJsonOutput::from_temp_dir(
                    json_path,
                    123,
                    "OK".to_owned(),
                    temp_dir,
                ))
            })
        }
    }

    #[test]
    fn preserves_party_players_when_all_marked_not_in_squad() {
        let raw: JsonLog = serde_json::from_str(
            r#"{
                "name": "Fractal Boss",
                "players": [
                    { "name": "Alice", "account": "Alice.1001", "profession": "Firebrand", "friendlyNPC": true },
                    { "name": "Bob", "account": "Bob.1002", "profession": "Reaper", "notInSquad": true },
                    { "name": "Carol", "account": "Carol.1003", "profession": "Herald", "notInSquad": true }
                ]
            }"#,
        )
        .unwrap();

        let report = normalize_json_log(&raw);
        assert_eq!(report.players.len(), 2);
        assert_eq!(report.players[0].name, "Bob");
        assert_eq!(report.players[1].name, "Carol");
    }

    #[test]
    fn converts_cumulative_damage_to_non_negative_deltas() {
        assert_eq!(cumulative_to_deltas(&[]), Vec::<u32>::new());
        assert_eq!(cumulative_to_deltas(&[0]), Vec::<u32>::new());
        assert_eq!(
            cumulative_to_deltas(&[0, 10_000, 25_000, 24_000, 30_000]),
            vec![10_000, 15_000, 0, 6_000]
        );
    }

    #[tokio::test]
    async fn parse_log_to_compact_deletes_temp_raw_json() {
        let dir = tempdir().unwrap();
        let temp_sub = dir.path().join("parse-temp");
        fs::create_dir_all(&temp_sub).unwrap();
        let json_path = temp_sub.join("out.json");
        fs::write(
            &json_path,
            r#"{ "name": "Sabetha", "success": true, "durationMS": 60000 }"#,
        )
        .unwrap();

        let parser = StubParser {
            temp_dir: temp_sub.clone(),
            json_path: json_path.clone(),
        };

        let report = parse_log_to_compact(
            &parser,
            Path::new("ignored.zevtc"),
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert_eq!(report.encounter.name, "Sabetha");
        assert!(!json_path.exists());
        assert!(!temp_sub.exists());
    }

    #[test]
    fn normalizes_targetless_lcm_and_clamps_out_of_bounds_or_negative_fields() {
        let raw: JsonLog = serde_json::from_str(
            r#"{
                "name": "Targetless Trio",
                "isCM": true,
                "isLegendaryCM": true,
                "targetless": true,
                "durationMS": -500,
                "phases": [{ "name": "Full", "start": 0, "end": 1000, "targets": [99] }],
                "targets": [],
                "players": [{
                    "name": "",
                    "profession": "",
                    "dpsAll": [{ "dps": 5000000000, "damage": -10 }],
                    "damage1S": [[0, 1200, 3000]]
                }]
            }"#,
        )
        .unwrap();

        let report = normalize_json_log(&raw);
        assert_eq!(report.encounter.mode, EncounterMode::LegendaryChallenge);
        assert!(report.encounter.targetless);
        assert_eq!(report.encounter.duration_ms, 0);
        assert_eq!(report.players[0].name, "Unknown");
        assert_eq!(
            report.players[0].profession,
            Profession::Unknown("Unknown".to_owned())
        );
        assert_eq!(report.phases[0].target_indices, Vec::<usize>::new());
        assert_eq!(report.phases[0].players[0].all_dps, u32::MAX);
        assert_eq!(report.phases[0].players[0].all_damage, 0);
        assert_eq!(report.timeline.squad_target_dmg_1s, vec![1200, 1800]);
    }

    #[test]
    fn handles_null_mechanics_and_negative_or_nan_resurrect_time() {
        let raw: JsonLog = serde_json::from_str(
            r#"{
                "name": "Null Mechs",
                "durationMS": 10000,
                "phases": [{ "name": "Full", "start": 0, "end": 10000 }],
                "mechanics": null,
                "players": [{
                    "name": "Alpha",
                    "profession": "Guardian",
                    "support": [{ "resurrects": 2, "resurrectTime": "NaN" }]
                }, {
                    "name": "Beta",
                    "profession": "Ranger",
                    "support": [{ "resurrects": -1, "resurrectTime": 3.456 }]
                }]
            }"#,
        )
        .unwrap();

        let report = normalize_json_log(&raw);
        assert_eq!(report.mechanics, [] as [MechanicSummary; 0]);
        assert_eq!(report.downs, [] as [DownEvent; 0]);
        assert_eq!(report.got_ups, [] as [DownEvent; 0]);
        assert_eq!(report.phases[0].players[0].resurrects, 2);
        assert_eq!(report.phases[0].players[0].resurrect_time_ms, 0);
        assert_eq!(report.phases[0].players[1].resurrects, 0);
        assert_eq!(report.phases[0].players[1].resurrect_time_ms, 3_456);
    }

    #[test]
    fn wipe_hp_percent_picks_latest_active_main_target_on_multi_target_fights() {
        let raw: JsonLog = serde_json::from_str(
            r#"{
                "name": "Harvest Temple",
                "isCM": true,
                "success": false,
                "durationMS": 179000,
                "phases": [{
                    "name": "Full Fight",
                    "start": 0,
                    "end": 179000,
                    "targets": [0, 1],
                    "targetPriorities": { "0": "MAIN", "1": "MAIN" }
                }],
                "targets": [
                    { "name": "The JormagVoid", "totalHealth": 16807500, "healthPercentBurned": 99.89, "firstAware": 0, "lastAware": 60000 },
                    { "name": "The MordremothVoid", "totalHealth": 16807500, "healthPercentBurned": 55.8, "firstAware": 65000, "lastAware": 179000 }
                ]
            }"#,
        )
        .unwrap();

        let report = normalize_json_log(&raw);
        let hp = report.encounter.wipe_hp_percent.expect("wipe hp expected");
        assert!(
            (hp - 44.2).abs() < 0.05,
            "expected ~44.2% remaining on active target, got {hp}"
        );
        assert_eq!(report.encounter.wipe_phase_name, None);
    }

    #[test]
    fn wipe_hp_percent_ignores_unspawned_targets_and_uses_latest_non_breakbar_subphase() {
        let raw: JsonLog = serde_json::from_str(
            r#"{
                "name": "Harvest Temple CM",
                "isCM": true,
                "success": false,
                "durationMS": 179217,
                "phases": [
                    {
                        "name": "Full Fight",
                        "start": 0,
                        "end": 179217,
                        "targets": [0, 1, 2, 3, 4, 5],
                        "targetPriorities": {
                            "0": "MAIN", "1": "MAIN", "2": "MAIN",
                            "3": "MAIN", "4": "MAIN", "5": "MAIN"
                        }
                    },
                    { "name": "Purification 1", "start": 5004, "end": 35338, "targets": [6] },
                    { "name": "Heart 1 Breakbar 1", "start": 30619, "end": 35617, "breakbarPhase": true, "targets": [6] },
                    { "name": "Jormag", "start": 39523, "end": 112381, "targets": [0] },
                    { "name": "Primordus", "start": 119433, "end": 178323, "targets": [1] }
                ],
                "targets": [
                    { "name": "The JormagVoid", "totalHealth": 16807500, "healthPercentBurned": 99.89, "firstAware": 39000, "lastAware": 112381 },
                    { "name": "The PrimordusVoid", "totalHealth": 16807500, "healthPercentBurned": 10.1, "firstAware": 119000, "lastAware": 178323 },
                    { "name": "The KralkatorrikVoid", "totalHealth": -1, "healthPercentBurned": 0.0, "firstAware": 0, "lastAware": 179217 },
                    { "name": "The MordremothVoid", "totalHealth": -1, "healthPercentBurned": 0.0, "firstAware": 0, "lastAware": 179217 },
                    { "name": "The ZhaitanVoid", "totalHealth": -1, "healthPercentBurned": 0.0, "firstAware": 0, "lastAware": 179217 },
                    { "name": "The SooWonVoid", "totalHealth": -1, "healthPercentBurned": 0.0, "firstAware": 0, "lastAware": 179217 },
                    { "name": "Heart 1", "totalHealth": 1261920, "healthPercentBurned": 100.0, "firstAware": 5000, "lastAware": 35617 }
                ]
            }"#,
        )
        .unwrap();

        let report = normalize_json_log(&raw);
        let hp = report.encounter.wipe_hp_percent.expect("wipe hp expected");
        assert!(
            (hp - 89.9).abs() < 0.05,
            "expected ~89.9% remaining on Primordus, got {hp}"
        );
        assert_eq!(
            report.encounter.wipe_phase_name.as_deref(),
            Some("Primordus")
        );
    }

    #[test]
    fn normalizes_phase_sub_phases_and_filters_invalid_indices() {
        let raw: JsonLog = serde_json::from_str(
            r#"{
                "name": "Harvest Temple CM",
                "durationMS": 100000,
                "phases": [
                    { "name": "Full Fight", "start": 0, "end": 100000, "subPhases": [0, 1, 1, 2, 99] },
                    { "name": "Jormag", "start": 0, "end": 50000, "subPhases": [1, 3, 3, 42] },
                    { "name": "Primordus", "start": 50000, "end": 100000, "subPhases": null },
                    { "name": "Jormag Breakbar", "start": 30000, "end": 35000, "breakbarPhase": true }
                ]
            }"#,
        )
        .unwrap();

        let report = normalize_json_log(&raw);
        assert_eq!(report.phases[0].sub_phases, vec![1, 2]);
        assert_eq!(report.phases[1].sub_phases, vec![3]);
        assert_eq!(report.phases[2].sub_phases, [] as [usize; 0]);
        assert_eq!(report.phases[3].sub_phases, [] as [usize; 0]);
    }
}
