use std::collections::{BTreeMap, HashMap};

use crate::model::{CompactReport, CoreBoons};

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
}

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
    pub severity: String,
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

/// Returns the first `max_incidents` chronological failure incidents in `phase_idx`, merging a
/// player's Down and subsequent Death into one [`TriageIncidentKind::DownToDeath`] incident when
/// no `"Got up"` occurred in between, and attaching non-status mechanics within `±window_ms` of
/// the anchor timestamp (down time if present, else death time).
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

    let mut incidents = merge_lifecycle_incidents(report);
    incidents
        .retain(|inc| inc.anchor_time_ms >= phase.start_ms && inc.anchor_time_ms <= phase.end_ms);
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
        push_player_incidents(player_index, &events, &mut incidents);
    }
    incidents
}

fn push_player_incidents(
    player_index: usize,
    events: &[RawLifecycleEvent],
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
                let (kind, anchor_time_ms, down_time_ms) = if let Some(down_t) = active_down.take()
                {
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
    let Some(player) = report.players.get(inc.player_index) else {
        return Vec::new();
    };
    let mut nearby = Vec::new();
    for mech in &report.mechanics {
        if is_player_status_mechanic(&mech.name) {
            continue;
        }
        for hit in &mech.hits {
            if hit.actor != player.name {
                continue;
            }
            let delta = hit.time_ms.saturating_sub(inc.anchor_time_ms);
            if delta.saturating_abs() <= abs_window {
                nearby.push(CorrelatedMechanic {
                    name: mech.name.clone(),
                    full_name: mech.full_name.clone(),
                    time_ms: hit.time_ms,
                    delta_ms: delta,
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

    let by_name: HashMap<&str, usize> = report
        .players
        .iter()
        .enumerate()
        .map(|(idx, p)| (p.name.as_str(), idx))
        .collect();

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
            if let Some(&player_index) = by_name.get(hit.actor.as_str()) {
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
            severity: mech.severity.clone(),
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
                primary_target_name: Some("Test".to_owned()),
                time_start_std: String::new(),
                arc_version: String::new(),
                ei_version: String::new(),
                recorded_by: String::new(),
            },
            players: vec![player("Alice", 1), player("Bob", 1), player("Cara", 2)],
            phases: vec![
                PhaseSummary {
                    name: "Full Fight".to_owned(),
                    start_ms: 0,
                    end_ms: 100_000,
                    breakbar_phase: false,
                    target_indices: vec![0],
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
                    players: Vec::new(),
                },
            ],
            mechanics: vec![
                MechanicSummary {
                    name: "Downed".to_owned(),
                    full_name: "Downed".to_owned(),
                    description: String::new(),
                    severity: "0".to_owned(),
                    hits: vec![MechanicHit {
                        time_ms: 10_000,
                        actor: "Alice".to_owned(),
                    }],
                },
                MechanicSummary {
                    name: "Got up".to_owned(),
                    full_name: "Got up".to_owned(),
                    description: String::new(),
                    severity: "1".to_owned(),
                    hits: vec![MechanicHit {
                        time_ms: 15_000,
                        actor: "Alice".to_owned(),
                    }],
                },
                MechanicSummary {
                    name: "Shockwave".to_owned(),
                    full_name: "Shockwave Hit".to_owned(),
                    description: "Jump over ring".to_owned(),
                    severity: "2".to_owned(),
                    hits: vec![
                        MechanicHit {
                            time_ms: 8_000,
                            actor: "Alice".to_owned(),
                        },
                        MechanicHit {
                            time_ms: 35_000,
                            actor: "Alice".to_owned(),
                        },
                        MechanicHit {
                            time_ms: 90_000,
                            actor: "Alice".to_owned(),
                        },
                    ],
                },
                MechanicSummary {
                    name: "UnusedInSub".to_owned(),
                    full_name: "Unused".to_owned(),
                    description: String::new(),
                    severity: "1".to_owned(),
                    hits: vec![MechanicHit {
                        time_ms: 5_000,
                        actor: "Bob".to_owned(),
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
}
