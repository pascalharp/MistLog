use std::collections::BTreeMap;

use crate::model::{CompactReport, CoreBoons, MechanicSeverity};

pub const DEFAULT_WIPE_TRIAGE_INCIDENTS: usize = 3;
pub const DEFAULT_MECHANIC_WINDOW_MS: i64 = 5_000;

/// Returns `true` for Elite Insights' built-in player lifecycle status mechanics that are
/// hidden from encounter mechanic tables and `±5s` failure correlation.
///
/// ```
/// use mistlog_core::is_player_status_mechanic;
///
/// assert!(is_player_status_mechanic("Downed"));
/// assert!(is_player_status_mechanic("Got up"));
/// assert!(!is_player_status_mechanic("Greater Death Mark"));
/// ```
pub fn is_player_status_mechanic(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.eq_ignore_ascii_case("dead")
        || trimmed.eq_ignore_ascii_case("downed")
        || trimmed.eq_ignore_ascii_case("got up")
        || trimmed.eq_ignore_ascii_case("dc")
        || trimmed.eq_ignore_ascii_case("resp")
        || trimmed.eq_ignore_ascii_case("res")
}

/// Elite Insights mechanic severity tier moved to [`crate::model::MechanicSeverity`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriageIncidentKind {
    Downed,
    DownToDeath,
    InstantDeath,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorrelatedMechanic {
    pub name: String,
    pub full_name: String,
    pub severity: MechanicSeverity,
    pub time_ms: i64,
    pub delta_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriageIncident {
    pub player_index: usize,
    pub kind: TriageIncidentKind,
    pub anchor_time_ms: i64,
    pub down_time_ms: Option<i64>,
    pub death_time_ms: Option<i64>,
    pub death_index: Option<usize>,
    pub nearby_mechanics: Vec<CorrelatedMechanic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerMechanicCount {
    pub player_index: usize,
    pub hit_times_ms: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseMechanicRow {
    pub name: String,
    pub full_name: String,
    pub description: String,
    pub severity: MechanicSeverity,
    pub total_hits: usize,
    pub per_player: Vec<PlayerMechanicCount>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubgroupBoonSummary {
    pub group: i32,
    pub player_indices: Vec<usize>,
    pub average: CoreBoons,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PhaseSubgroupBoons {
    pub subgroups: Vec<SubgroupBoonSummary>,
    pub squad_average: CoreBoons,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawLifecycleEvent {
    Down(i64),
    GotUp(i64),
    Death { time_ms: i64, death_index: usize },
}

impl RawLifecycleEvent {
    fn time_ms(self) -> i64 {
        match self {
            Self::Down(t) | Self::GotUp(t) | Self::Death { time_ms: t, .. } => t,
        }
    }

    fn sort_rank(self) -> u8 {
        match self {
            Self::Down(_) => 0,
            Self::GotUp(_) => 1,
            Self::Death { .. } => 2,
        }
    }
}

/// Returns the first `max_incidents` chronological failure incidents touching `phase_idx` (where
/// either the down timestamp or the death timestamp falls inside `[phase.start_ms, phase.end_ms]`).
///
/// Merges a player's Down and subsequent Death into one [`TriageIncidentKind::DownToDeath`]
/// incident when no `"Got up"` occurred in between (falling back to [`DeathEvent::to_down`] when
/// `"Downed"` is absent from `report.downs`), and attaches non-status mechanics within `±window_ms`
/// of either the anchor timestamp or the death timestamp.
///
/// # Examples
///
/// ```
/// use mistlog_core::{
///     CACHE_SCHEMA_VERSION, CompactReport, DeathEvent, DownEvent, EncounterMeta, EncounterMode,
///     PhaseSummary, PlayerInfo, Profession, TimelineData, TriageIncidentKind, phase_wipe_triage,
/// };
///
/// let report = CompactReport {
///     schema_version: CACHE_SCHEMA_VERSION,
///     encounter: EncounterMeta {
///         name: "Example".to_owned(),
///         trigger_id: 15438,
///         ei_log_id: 0,
///         mode: EncounterMode::Normal,
///         success: false,
///         targetless: false,
///         duration_ms: 20_000,
///         wipe_hp_percent: Some(42.0),
///         wipe_phase_name: None,
///         primary_target_name: None,
///         time_start_std: String::new(),
///         arc_version: String::new(),
///         ei_version: String::new(),
///         recorded_by: String::new(),
///         recorded_account: String::new(),
///     },
///     players: vec![PlayerInfo {
///         name: "Alice".to_owned(),
///         account: "Alice.1234".to_owned(),
///         group: 1,
///         profession: Profession::Chronomancer,
///     }],
///     phases: vec![PhaseSummary {
///         name: "Full Fight".to_owned(),
///         start_ms: 0,
///         end_ms: 20_000,
///         breakbar_phase: false,
///         target_indices: vec![],
///         sub_phases: vec![],
///         players: vec![],
///     }],
///     mechanics: vec![],
///     downs: vec![DownEvent { player_index: 0, time_ms: 5_000 }],
///     got_ups: vec![],
///     deaths: vec![DeathEvent {
///         player_index: 0,
///         death_time_ms: 9_000,
///         to_down: vec![],
///         to_kill: vec![],
///     }],
///     timeline: TimelineData::default(),
/// };
///
/// let incidents = phase_wipe_triage(&report, 0, 3, 5_000);
/// assert_eq!(incidents.len(), 1);
/// assert_eq!(incidents[0].kind, TriageIncidentKind::DownToDeath);
/// ```
pub fn phase_wipe_triage(
    report: &CompactReport,
    phase_idx: usize,
    max_incidents: usize,
    window_ms: i64,
) -> Vec<TriageIncident> {
    let Some(phase) = report.phases.get(phase_idx) else {
        return Vec::new();
    };
    if max_incidents == 0 {
        return Vec::new();
    }

    let in_phase = |t: i64| t >= phase.start_ms && t <= phase.end_ms;
    let mut incidents = merge_lifecycle_incidents(report);
    incidents.retain(|inc| in_phase(inc.anchor_time_ms) || inc.death_time_ms.is_some_and(in_phase));
    incidents.sort_by(|a, b| {
        a.anchor_time_ms
            .cmp(&b.anchor_time_ms)
            .then_with(|| a.player_index.cmp(&b.player_index))
    });
    incidents.truncate(max_incidents);

    let abs_window = window_ms.saturating_abs();
    for inc in &mut incidents {
        inc.nearby_mechanics = find_nearby_mechanics(report, inc, abs_window);
    }

    incidents
}

fn merge_lifecycle_incidents(report: &CompactReport) -> Vec<TriageIncident> {
    let mut per_player: BTreeMap<usize, Vec<RawLifecycleEvent>> = BTreeMap::new();
    for ev in &report.downs {
        per_player
            .entry(ev.player_index)
            .or_default()
            .push(RawLifecycleEvent::Down(ev.time_ms));
    }
    for ev in &report.got_ups {
        per_player
            .entry(ev.player_index)
            .or_default()
            .push(RawLifecycleEvent::GotUp(ev.time_ms));
    }
    for (death_index, ev) in report.deaths.iter().enumerate() {
        per_player
            .entry(ev.player_index)
            .or_default()
            .push(RawLifecycleEvent::Death {
                time_ms: ev.death_time_ms,
                death_index,
            });
    }

    let mut incidents = Vec::new();
    for (player_index, mut events) in per_player {
        events.sort_by(|a, b| {
            a.time_ms()
                .cmp(&b.time_ms())
                .then_with(|| a.sort_rank().cmp(&b.sort_rank()))
        });
        push_player_incidents(player_index, &events, &report.deaths, &mut incidents);
    }
    incidents
}

fn push_player_incidents(
    player_index: usize,
    events: &[RawLifecycleEvent],
    deaths: &[crate::model::DeathEvent],
    out: &mut Vec<TriageIncident>,
) {
    let mut active_down: Option<i64> = None;
    for event in events {
        match *event {
            RawLifecycleEvent::Down(t) => {
                if let Some(prev_down) = active_down.replace(t) {
                    out.push(downed_incident(player_index, prev_down));
                }
            }
            RawLifecycleEvent::GotUp(_) => {
                if let Some(down_t) = active_down.take() {
                    out.push(downed_incident(player_index, down_t));
                }
            }
            RawLifecycleEvent::Death {
                time_ms,
                death_index,
            } => {
                let fallback_down = deaths
                    .get(death_index)
                    .and_then(|d| d.to_down.iter().map(|h| h.time_ms).max())
                    .filter(|&t| t <= time_ms);
                let (kind, anchor_time_ms, down_time_ms) =
                    if let Some(down_t) = active_down.take().or(fallback_down) {
                        (TriageIncidentKind::DownToDeath, down_t, Some(down_t))
                    } else {
                        (TriageIncidentKind::InstantDeath, time_ms, None)
                    };
                out.push(TriageIncident {
                    player_index,
                    kind,
                    anchor_time_ms,
                    down_time_ms,
                    death_time_ms: Some(time_ms),
                    death_index: Some(death_index),
                    nearby_mechanics: Vec::new(),
                });
            }
        }
    }

    if let Some(down_t) = active_down {
        out.push(downed_incident(player_index, down_t));
    }
}

fn downed_incident(player_index: usize, down_t: i64) -> TriageIncident {
    TriageIncident {
        player_index,
        kind: TriageIncidentKind::Downed,
        anchor_time_ms: down_t,
        down_time_ms: Some(down_t),
        death_time_ms: None,
        death_index: None,
        nearby_mechanics: Vec::new(),
    }
}

fn find_nearby_mechanics(
    report: &CompactReport,
    inc: &TriageIncident,
    abs_window: i64,
) -> Vec<CorrelatedMechanic> {
    let mut nearby = Vec::new();
    for mech in &report.mechanics {
        if is_player_status_mechanic(&mech.name) {
            continue;
        }
        for hit in &mech.hits {
            if hit.player_index != Some(inc.player_index) {
                continue;
            }
            let delta_anchor = hit.time_ms.saturating_sub(inc.anchor_time_ms);
            let within_death = inc
                .death_time_ms
                .is_some_and(|dt| hit.time_ms.saturating_sub(dt).saturating_abs() <= abs_window);
            if delta_anchor.saturating_abs() <= abs_window || within_death {
                nearby.push(CorrelatedMechanic {
                    name: mech.name.clone(),
                    full_name: mech.full_name.clone(),
                    severity: mech.severity,
                    time_ms: hit.time_ms,
                    delta_ms: delta_anchor,
                });
            }
        }
    }
    nearby.sort_by(|a, b| a.time_ms.cmp(&b.time_ms).then_with(|| a.name.cmp(&b.name)));
    nearby
}

/// Computes phase-scoped boss mechanic counts per player, excluding EI's built-in player status
/// mechanics and omitting mechanics with zero hits during `phase_idx`.
pub fn phase_mechanic_counts(report: &CompactReport, phase_idx: usize) -> Vec<PhaseMechanicRow> {
    let Some(phase) = report.phases.get(phase_idx) else {
        return Vec::new();
    };

    let mut rows = Vec::new();
    for mech in &report.mechanics {
        if is_player_status_mechanic(&mech.name) {
            continue;
        }

        let mut per_player_map: BTreeMap<usize, Vec<i64>> = BTreeMap::new();
        let mut total_hits = 0usize;

        for hit in &mech.hits {
            if hit.time_ms < phase.start_ms || hit.time_ms > phase.end_ms {
                continue;
            }
            let Some(player_index) = hit.player_index else {
                continue;
            };
            if player_index < report.players.len() {
                per_player_map
                    .entry(player_index)
                    .or_default()
                    .push(hit.time_ms);
                total_hits = total_hits.saturating_add(1);
            }
        }

        if total_hits == 0 {
            continue;
        }

        let per_player = per_player_map
            .into_iter()
            .map(|(player_index, mut hit_times_ms)| {
                hit_times_ms.sort_unstable();
                PlayerMechanicCount {
                    player_index,
                    hit_times_ms,
                }
            })
            .collect();

        rows.push(PhaseMechanicRow {
            name: mech.name.clone(),
            full_name: mech.full_name.clone(),
            description: mech.description.clone(),
            severity: mech.severity,
            total_hits,
            per_player,
        });
    }

    rows
}

/// Computes sorted per-subgroup and full-squad average [`CoreBoons`] for `phase_idx`.
pub fn phase_subgroup_boons(
    report: &CompactReport,
    phase_idx: usize,
    use_active: bool,
) -> PhaseSubgroupBoons {
    let Some(phase) = report.phases.get(phase_idx) else {
        return PhaseSubgroupBoons::default();
    };

    let mut groups: BTreeMap<i32, Vec<(usize, CoreBoons)>> = BTreeMap::new();
    let mut squad_boons: Vec<CoreBoons> = Vec::with_capacity(phase.players.len());

    for stats in &phase.players {
        let Some(player) = report.players.get(stats.player_index) else {
            continue;
        };
        let boons = if use_active {
            stats.boons_active
        } else {
            stats.boons_total
        };
        groups
            .entry(player.group)
            .or_default()
            .push((stats.player_index, boons));
        squad_boons.push(boons);
    }

    let subgroups = groups
        .into_iter()
        .map(|(group, members)| {
            let player_indices = members.iter().map(|(idx, _)| *idx).collect();
            let average = average_boons(members.iter().map(|(_, boons)| *boons));
            SubgroupBoonSummary {
                group,
                player_indices,
                average,
            }
        })
        .collect();

    PhaseSubgroupBoons {
        subgroups,
        squad_average: average_boons(squad_boons.into_iter()),
    }
}

fn average_boons(iter: impl Iterator<Item = CoreBoons>) -> CoreBoons {
    let mut sum = CoreBoons::default();
    let mut count = 0u32;

    for b in iter {
        sum.quickness += b.quickness;
        sum.alacrity += b.alacrity;
        sum.might += b.might;
        sum.fury += b.fury;
        sum.protection += b.protection;
        sum.stability += b.stability;
        sum.aegis += b.aegis;
        sum.regeneration += b.regeneration;
        sum.vigor += b.vigor;
        sum.resolution += b.resolution;
        sum.swiftness += b.swiftness;
        sum.resistance += b.resistance;
        count = count.saturating_add(1);
    }

    if count == 0 {
        return CoreBoons::default();
    }
    let denom = f32::from(u16::try_from(count).unwrap_or(u16::MAX));
    CoreBoons {
        quickness: sum.quickness / denom,
        alacrity: sum.alacrity / denom,
        might: sum.might / denom,
        fury: sum.fury / denom,
        protection: sum.protection / denom,
        stability: sum.stability / denom,
        aegis: sum.aegis / denom,
        regeneration: sum.regeneration / denom,
        vigor: sum.vigor / denom,
        resolution: sum.resolution / denom,
        swiftness: sum.swiftness / denom,
        resistance: sum.resistance / denom,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        CACHE_SCHEMA_VERSION, DeathEvent, DownEvent, EncounterMeta, EncounterMode, MechanicHit,
        MechanicSummary, PhaseSummary, PlayerInfo, PlayerPhaseStats, Profession, TimelineData,
    };

    fn player(name: &str, group: i32) -> PlayerInfo {
        PlayerInfo {
            name: name.to_owned(),
            account: format!("{name}.1000"),
            group,
            profession: Profession::Firebrand,
        }
    }

    fn stats(
        player_index: usize,
        boons_total: CoreBoons,
        boons_active: CoreBoons,
    ) -> PlayerPhaseStats {
        PlayerPhaseStats {
            player_index,
            target_dps: 0,
            target_damage: 0,
            target_power_dps: 0,
            target_condi_dps: 0,
            target_breakbar: 0.0,
            all_dps: 0,
            all_damage: 0,
            all_breakbar: 0.0,
            downs: 0,
            deaths: 0,
            resurrects: 0,
            resurrect_time_ms: 0,
            damage_taken: 0,
            active_time_ms: 0,
            boons_total,
            boons_active,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn base_report() -> CompactReport {
        CompactReport {
            schema_version: CACHE_SCHEMA_VERSION,
            encounter: EncounterMeta {
                name: "Test".to_owned(),
                trigger_id: 1,
                ei_log_id: 1,
                mode: EncounterMode::Normal,
                success: false,
                targetless: false,
                duration_ms: 100_000,
                wipe_hp_percent: Some(50.0),
                wipe_phase_name: None,
                primary_target_name: Some("Test".to_owned()),
                time_start_std: String::new(),
                arc_version: String::new(),
                ei_version: String::new(),
                recorded_by: String::new(),
                recorded_account: String::new(),
            },
            players: vec![player("Alice", 1), player("Bob", 1), player("Cara", 2)],
            phases: vec![
                PhaseSummary {
                    name: "Full Fight".to_owned(),
                    start_ms: 0,
                    end_ms: 100_000,
                    breakbar_phase: false,
                    target_indices: vec![0],
                    sub_phases: Vec::new(),
                    players: vec![
                        stats(
                            0,
                            CoreBoons {
                                quickness: 100.0,
                                alacrity: 80.0,
                                might: 25.0,
                                ..CoreBoons::default()
                            },
                            CoreBoons {
                                quickness: 90.0,
                                ..CoreBoons::default()
                            },
                        ),
                        stats(
                            1,
                            CoreBoons {
                                quickness: 80.0,
                                alacrity: 100.0,
                                might: 15.0,
                                ..CoreBoons::default()
                            },
                            CoreBoons {
                                quickness: 70.0,
                                ..CoreBoons::default()
                            },
                        ),
                        stats(
                            2,
                            CoreBoons {
                                quickness: 60.0,
                                alacrity: 60.0,
                                might: 20.0,
                                ..CoreBoons::default()
                            },
                            CoreBoons {
                                quickness: 50.0,
                                ..CoreBoons::default()
                            },
                        ),
                    ],
                },
                PhaseSummary {
                    name: "SubPhase".to_owned(),
                    start_ms: 20_000,
                    end_ms: 60_000,
                    breakbar_phase: false,
                    target_indices: vec![0],
                    sub_phases: Vec::new(),
                    players: Vec::new(),
                },
            ],
            mechanics: vec![
                MechanicSummary {
                    name: "Downed".to_owned(),
                    full_name: "Downed".to_owned(),
                    description: String::new(),
                    severity: MechanicSeverity::Critical,
                    hits: vec![MechanicHit {
                        time_ms: 10_000,
                        player_index: Some(0),
                    }],
                },
                MechanicSummary {
                    name: "Got up".to_owned(),
                    full_name: "Got up".to_owned(),
                    description: String::new(),
                    severity: MechanicSeverity::High,
                    hits: vec![MechanicHit {
                        time_ms: 15_000,
                        player_index: Some(0),
                    }],
                },
                MechanicSummary {
                    name: "Shockwave".to_owned(),
                    full_name: "Shockwave Hit".to_owned(),
                    description: "Jump over ring".to_owned(),
                    severity: MechanicSeverity::Medium,
                    hits: vec![
                        MechanicHit {
                            time_ms: 8_000,
                            player_index: Some(0),
                        },
                        MechanicHit {
                            time_ms: 35_000,
                            player_index: Some(0),
                        },
                        MechanicHit {
                            time_ms: 90_000,
                            player_index: Some(0),
                        },
                    ],
                },
                MechanicSummary {
                    name: "UnusedInSub".to_owned(),
                    full_name: "Unused".to_owned(),
                    description: String::new(),
                    severity: MechanicSeverity::High,
                    hits: vec![MechanicHit {
                        time_ms: 5_000,
                        player_index: Some(1),
                    }],
                },
            ],
            // Alice downs at 10s, rallies at 15s, downs again at 37s and dies at 41s.
            // Bob downs at 12s and dies at 18s (merged into one DownToDeath).
            // Cara instant-dies at 50s with no prior down.
            downs: vec![
                DownEvent {
                    player_index: 0,
                    time_ms: 10_000,
                },
                DownEvent {
                    player_index: 1,
                    time_ms: 12_000,
                },
                DownEvent {
                    player_index: 0,
                    time_ms: 37_000,
                },
            ],
            got_ups: vec![DownEvent {
                player_index: 0,
                time_ms: 15_000,
            }],
            deaths: vec![
                DeathEvent {
                    player_index: 1,
                    death_time_ms: 18_000,
                    to_down: Vec::new(),
                    to_kill: Vec::new(),
                },
                DeathEvent {
                    player_index: 0,
                    death_time_ms: 41_000,
                    to_down: Vec::new(),
                    to_kill: Vec::new(),
                },
                DeathEvent {
                    player_index: 2,
                    death_time_ms: 50_000,
                    to_down: Vec::new(),
                    to_kill: Vec::new(),
                },
            ],
            timeline: TimelineData::default(),
        }
    }

    #[test]
    fn merges_down_to_death_splits_after_rally_and_correlates_mechanics() {
        let report = base_report();
        let incidents = phase_wipe_triage(&report, 0, DEFAULT_WIPE_TRIAGE_INCIDENTS, 5_000);
        assert_eq!(incidents.len(), 3);

        // 1: Alice Downed at 10s (rallied at 15s) with Shockwave at 8s (-2s), excluding status mechanics
        assert_eq!(incidents[0].player_index, 0);
        assert_eq!(incidents[0].kind, TriageIncidentKind::Downed);
        assert_eq!(incidents[0].anchor_time_ms, 10_000);
        assert_eq!(incidents[0].nearby_mechanics.len(), 1);
        assert_eq!(incidents[0].nearby_mechanics[0].name, "Shockwave");
        assert_eq!(incidents[0].nearby_mechanics[0].delta_ms, -2_000);

        // 2: Bob DownToDeath (12s -> 18s) merged into 1 incident
        assert_eq!(incidents[1].player_index, 1);
        assert_eq!(incidents[1].kind, TriageIncidentKind::DownToDeath);
        assert_eq!(incidents[1].down_time_ms, Some(12_000));
        assert_eq!(incidents[1].death_time_ms, Some(18_000));
        assert_eq!(incidents[1].death_index, Some(0));

        // 3: Alice DownToDeath (37s -> 41s) separate incident because she rallied at 15s
        assert_eq!(incidents[2].player_index, 0);
        assert_eq!(incidents[2].kind, TriageIncidentKind::DownToDeath);
        assert_eq!(incidents[2].anchor_time_ms, 37_000);
        assert_eq!(incidents[2].death_index, Some(1));
        assert_eq!(incidents[2].nearby_mechanics[0].delta_ms, -2_000);

        // SubPhase (20s..60s) contains Alice's 37s DownToDeath and Cara's 50s InstantDeath
        let sub = phase_wipe_triage(&report, 1, 3, 5_000);
        assert_eq!(sub.len(), 2);
        assert_eq!(sub[0].kind, TriageIncidentKind::DownToDeath);
        assert_eq!(sub[1].kind, TriageIncidentKind::InstantDeath);
        assert_eq!(sub[1].player_index, 2);
        assert_eq!(sub[1].death_index, Some(2));
    }

    #[test]
    fn mechanic_counts_exclude_status_and_zero_hit_rows() {
        let report = base_report();
        let sub_rows = phase_mechanic_counts(&report, 1);
        assert_eq!(sub_rows.len(), 1);
        assert_eq!(sub_rows[0].name, "Shockwave");
        assert_eq!(sub_rows[0].total_hits, 1);
        assert_eq!(sub_rows[0].per_player[0].player_index, 0);
        assert_eq!(sub_rows[0].per_player[0].hit_times_ms, vec![35_000]);
    }

    #[test]
    fn subgroup_boons_average_total_and_active_correctly() {
        let report = base_report();
        let total = phase_subgroup_boons(&report, 0, false);
        assert_eq!(total.subgroups.len(), 2);
        assert_eq!(total.subgroups[0].group, 1);
        assert!((total.subgroups[0].average.quickness - 90.0).abs() < 0.01);
        assert!((total.subgroups[0].average.alacrity - 90.0).abs() < 0.01);
        assert!((total.subgroups[0].average.might - 20.0).abs() < 0.01);
        assert!((total.squad_average.quickness - 80.0).abs() < 0.01);

        let active = phase_subgroup_boons(&report, 0, true);
        assert!((active.subgroups[0].average.quickness - 80.0).abs() < 0.01);
        assert!((active.squad_average.quickness - 70.0).abs() < 0.01);
    }

    #[test]
    fn retains_cross_phase_down_to_death_in_death_phase_and_correlates_kill_mechanic() {
        let mut report = base_report();
        report.phases = vec![
            PhaseSummary {
                name: "Phase 1".to_owned(),
                start_ms: 0,
                end_ms: 60_000,
                breakbar_phase: false,
                target_indices: vec![0],
                sub_phases: Vec::new(),
                players: Vec::new(),
            },
            PhaseSummary {
                name: "Phase 2".to_owned(),
                start_ms: 60_000,
                end_ms: 120_000,
                breakbar_phase: false,
                target_indices: vec![0],
                sub_phases: Vec::new(),
                players: Vec::new(),
            },
        ];
        report.downs = vec![DownEvent {
            player_index: 0,
            time_ms: 59_000,
        }];
        report.got_ups = Vec::new();
        report.deaths = vec![DeathEvent {
            player_index: 0,
            death_time_ms: 68_000,
            to_down: Vec::new(),
            to_kill: Vec::new(),
        }];
        report.mechanics = vec![MechanicSummary {
            name: "Slam".to_owned(),
            full_name: "Lethal Slam".to_owned(),
            description: String::new(),
            severity: MechanicSeverity::High,
            hits: vec![MechanicHit {
                time_ms: 67_500,
                player_index: Some(0),
            }],
        }];

        let phase2 = phase_wipe_triage(&report, 1, 3, 5_000);
        assert_eq!(phase2.len(), 1);
        assert_eq!(phase2[0].kind, TriageIncidentKind::DownToDeath);
        assert_eq!(phase2[0].down_time_ms, Some(59_000));
        assert_eq!(phase2[0].death_time_ms, Some(68_000));
        assert_eq!(phase2[0].nearby_mechanics.len(), 1);
        assert_eq!(phase2[0].nearby_mechanics[0].name, "Slam");
        assert_eq!(phase2[0].nearby_mechanics[0].time_ms, 67_500);
    }

    #[test]
    fn correlates_bleed_out_mechanic_near_death_timestamp_beyond_down_window() {
        let mut report = base_report();
        report.downs = vec![DownEvent {
            player_index: 0,
            time_ms: 10_000,
        }];
        report.got_ups = Vec::new();
        report.deaths = vec![DeathEvent {
            player_index: 0,
            death_time_ms: 25_000,
            to_down: Vec::new(),
            to_kill: Vec::new(),
        }];
        report.mechanics = vec![MechanicSummary {
            name: "Bleed".to_owned(),
            full_name: "Fatal Bleed".to_owned(),
            description: String::new(),
            severity: MechanicSeverity::High,
            hits: vec![MechanicHit {
                time_ms: 24_000,
                player_index: Some(0),
            }],
        }];

        let incidents = phase_wipe_triage(&report, 0, 3, 5_000);
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].nearby_mechanics.len(), 1);
        assert_eq!(incidents[0].nearby_mechanics[0].name, "Bleed");
        assert_eq!(incidents[0].nearby_mechanics[0].time_ms, 24_000);
    }

    #[test]
    fn falls_back_to_death_event_to_down_when_downed_mechanic_is_absent() {
        let mut report = base_report();
        report.downs = Vec::new();
        report.got_ups = Vec::new();
        report.mechanics = Vec::new();
        report.deaths = vec![DeathEvent {
            player_index: 0,
            death_time_ms: 15_000,
            to_down: vec![
                crate::model::DeathHit {
                    time_ms: 11_000,
                    relative_ms: -4_000,
                    skill_id: 1,
                    skill_name: "Hit 1".to_owned(),
                    indirect: false,
                    source: "Boss".to_owned(),
                    damage: 5_000,
                },
                crate::model::DeathHit {
                    time_ms: 12_000,
                    relative_ms: -3_000,
                    skill_id: 2,
                    skill_name: "Hit 2".to_owned(),
                    indirect: false,
                    source: "Boss".to_owned(),
                    damage: 8_000,
                },
            ],
            to_kill: Vec::new(),
        }];

        let incidents = phase_wipe_triage(&report, 0, 3, 5_000);
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].kind, TriageIncidentKind::DownToDeath);
        assert_eq!(incidents[0].anchor_time_ms, 12_000);
        assert_eq!(incidents[0].down_time_ms, Some(12_000));
        assert_eq!(incidents[0].death_time_ms, Some(15_000));
    }

    #[test]
    fn parses_mechanic_severity_and_filters_res_status() {
        assert!(is_player_status_mechanic("Res"));
        assert!(is_player_status_mechanic("res"));
        assert!(is_player_status_mechanic("Downed"));
        assert!(!is_player_status_mechanic("Targeted Expulsion (Spread)"));

        assert_eq!(
            MechanicSeverity::from_ei_str("Sev0"),
            MechanicSeverity::Critical
        );
        assert_eq!(
            MechanicSeverity::from_ei_str("0"),
            MechanicSeverity::Critical
        );
        assert_eq!(
            MechanicSeverity::from_ei_str("Critical"),
            MechanicSeverity::Critical
        );
        assert_eq!(
            MechanicSeverity::from_ei_str("Sev1"),
            MechanicSeverity::High
        );
        assert_eq!(
            MechanicSeverity::from_ei_str("high"),
            MechanicSeverity::High
        );
        assert_eq!(
            MechanicSeverity::from_ei_str("Sev2"),
            MechanicSeverity::Medium
        );
        assert_eq!(MechanicSeverity::from_ei_str("Sev3"), MechanicSeverity::Low);
        assert_eq!(
            MechanicSeverity::from_ei_str("Sev4"),
            MechanicSeverity::Informational
        );
        assert_eq!(
            MechanicSeverity::from_ei_str("unknown"),
            MechanicSeverity::Informational
        );

        assert!(MechanicSeverity::Critical.is_lethal_tier());
        assert!(MechanicSeverity::High.is_lethal_tier());
        assert!(!MechanicSeverity::Medium.is_lethal_tier());
        assert!(!MechanicSeverity::Low.is_lethal_tier());
        assert!(!MechanicSeverity::Informational.is_lethal_tier());

        let mut report = base_report();
        report.mechanics[2].severity = MechanicSeverity::High;
        let incidents = phase_wipe_triage(&report, 0, 1, 5_000);
        assert_eq!(
            incidents[0].nearby_mechanics[0].severity,
            MechanicSeverity::High
        );
    }

    #[test]
    fn down_to_death_anchor_matches_down_timestamp_for_simultaneous_hit_and_mechanic() {
        let mut report = base_report();
        report.downs = vec![DownEvent {
            player_index: 0,
            time_ms: 348_000,
        }];
        report.got_ups.clear();
        report.deaths = vec![DeathEvent {
            player_index: 0,
            death_time_ms: 350_900,
            to_down: vec![crate::model::DeathHit {
                time_ms: 348_000,
                relative_ms: -2_900,
                skill_id: 1,
                skill_name: "Swarm of Mordremoth".to_owned(),
                indirect: false,
                source: "Heart 2".to_owned(),
                damage: 21_893,
            }],
            to_kill: Vec::new(),
        }];
        report.phases[0].end_ms = 400_000;
        report.mechanics = vec![MechanicSummary {
            name: "Heart.B".to_owned(),
            full_name: "Heart Bees".to_owned(),
            description: String::new(),
            severity: MechanicSeverity::Critical,
            hits: vec![MechanicHit {
                time_ms: 348_000,
                player_index: Some(0),
            }],
        }];

        let incidents = phase_wipe_triage(&report, 0, 10, 5_000);
        assert_eq!(incidents.len(), 1);
        let inc = &incidents[0];
        assert_eq!(inc.anchor_time_ms, 348_000);
        let hit_delta_from_anchor = report.deaths[0].to_down[0].time_ms - inc.anchor_time_ms;
        assert_eq!(hit_delta_from_anchor, 0);
        assert_eq!(inc.nearby_mechanics[0].delta_ms, 0);
    }
}
