use std::path::PathBuf;

use mistlog_core::{
    DEFAULT_MECHANIC_WINDOW_MS, DEFAULT_WIPE_TRIAGE_INCIDENTS, EncounterMode, Profession,
    TriageIncidentKind, parse_and_normalize_file, phase_mechanic_counts, phase_wipe_triage,
};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

#[test]
fn normalizes_nm_kill_multi_target_fixture_with_ei_parity() {
    let report = parse_and_normalize_file(&fixture_path("nm_kill_multi_target.json")).unwrap();

    assert_eq!(report.encounter.name, "Vale Guardian");
    assert_eq!(report.encounter.ei_log_id, 131_328);
    assert_eq!(report.encounter.mode, EncounterMode::Normal);
    assert!(report.encounter.success);
    assert_eq!(report.encounter.wipe_hp_percent, None);
    assert_eq!(
        report.encounter.primary_target_name.as_deref(),
        Some("Vale Guardian")
    );

    // Bystander (notInSquad: true) is excluded because squad players exist.
    assert_eq!(report.players.len(), 2);
    assert_eq!(report.players[0].name, "Alpha");
    assert_eq!(report.players[0].profession, Profession::Firebrand);
    assert_eq!(report.players[1].name, "Beta");
    assert_eq!(report.players[1].profession, Profession::Scourge);

    // Phase 0 sums MAIN (0) + BLOCKING (1), ignoring NONBLOCKING (2) and isFake (3).
    assert_eq!(report.phases.len(), 2);
    let p0 = &report.phases[0];
    assert_eq!(p0.target_indices, vec![0, 1]);
    let alpha_p0 = &p0.players[0];
    assert_eq!(alpha_p0.target_dps, 24_000);
    assert_eq!(alpha_p0.target_damage, 4_320_000);
    assert_eq!(alpha_p0.target_power_dps, 8_500);
    assert_eq!(alpha_p0.target_condi_dps, 15_500);
    assert!((alpha_p0.target_breakbar - 350.5).abs() < 0.01);
    assert_eq!(alpha_p0.all_dps, 28_000);
    assert_eq!(alpha_p0.downs, 1);
    assert_eq!(alpha_p0.deaths, 0);

    // Both total and active boons are preserved separately.
    assert!((alpha_p0.boons_total.quickness - 92.5).abs() < 0.01);
    assert!((alpha_p0.boons_active.quickness - 98.5).abs() < 0.01);
    assert!((alpha_p0.boons_total.might - 23.4).abs() < 0.01);
    assert!((alpha_p0.boons_active.might - 24.8).abs() < 0.01);
    assert!((alpha_p0.boons_total.stability - 1.2).abs() < 0.01);
    assert!((alpha_p0.boons_total.aegis - 25.0).abs() < 0.01);

    // Phase 1 falls back to deprecated `targets`, filtering out `isFake` index 3.
    assert_eq!(report.phases[1].target_indices, vec![0]);
    assert_eq!(report.phases[1].players[0].target_dps, 25_000);

    // Mechanics preserved.
    assert_eq!(report.mechanics.len(), 1);
    assert_eq!(report.mechanics[0].name, "Blue TP");
    assert_eq!(report.mechanics[0].hits.len(), 2);

    // Timeline sums targets 0 + 1 only and converts cumulative values into 1s deltas.
    assert_eq!(
        report.timeline.player_target_dmg_1s[0],
        vec![25_000, 30_000, 35_000]
    );
    assert_eq!(
        report.timeline.player_target_dmg_1s[1],
        vec![17_000, 17_000, 20_000]
    );
    assert_eq!(
        report.timeline.squad_target_dmg_1s,
        vec![42_000, 47_000, 55_000]
    );
    assert_eq!(report.timeline.boss_hp_percents.len(), 4);
    assert_eq!(report.timeline.boss_hp_percents[0], (0, 100.0));
    assert_eq!(report.timeline.boss_hp_percents[3], (180_000, 0.0));
}

#[test]
fn normalizes_cm_wipe_fixture_with_deaths_and_nan_sanitization() {
    let report = parse_and_normalize_file(&fixture_path("cm_wipe_deaths.json")).unwrap();

    // Falls back to deprecated fightName & eiEncounterID.
    assert_eq!(report.encounter.name, "Dhuum");
    assert_eq!(report.encounter.ei_log_id, 131_345);
    assert_eq!(report.encounter.mode, EncounterMode::Challenge);
    assert!(!report.encounter.success);
    assert_eq!(report.encounter.wipe_hp_percent, Some(35.0));

    // friendlyNPC (Desmina) is excluded.
    assert_eq!(report.players.len(), 2);
    assert_eq!(report.players[0].name, "Gamma");
    assert_eq!(report.players[1].name, "Delta");

    // "NaN" breakbarDamage sanitized cleanly to 0.0.
    assert_eq!(
        report.phases[0].players[0].all_breakbar.to_bits(),
        0.0_f32.to_bits()
    );

    // Deaths flattened chronologically across squad (Delta at 62s before Gamma at 80s).
    assert_eq!(report.deaths.len(), 2);
    let delta_death = &report.deaths[0];
    assert_eq!(report.players[delta_death.player_index].name, "Delta");
    assert_eq!(delta_death.death_time_ms, 62_000);
    assert_eq!(delta_death.to_down[0].skill_name, "Unknown (#999999)");

    let gamma_death = &report.deaths[1];
    assert_eq!(report.players[gamma_death.player_index].name, "Gamma");
    assert_eq!(gamma_death.death_time_ms, 80_000);
    assert_eq!(gamma_death.to_down[0].skill_name, "Greater Death Mark");
    assert!(!gamma_death.to_down[0].indirect);
    assert_eq!(gamma_death.to_down[0].relative_ms, -4_500);
    assert_eq!(gamma_death.to_down[1].skill_name, "Burning");
    assert!(gamma_death.to_down[1].indirect);
    assert_eq!(gamma_death.to_kill[0].skill_name, "Soul Split");

    // Resurrect support stats extracted from JsonPlayer.support.
    assert_eq!(report.phases[0].players[0].resurrects, 1);
    assert_eq!(report.phases[0].players[0].resurrect_time_ms, 4_250);
    assert_eq!(report.phases[0].players[1].resurrects, 0);
    assert_eq!(report.phases[0].players[1].resurrect_time_ms, 0);

    // Down events extracted chronologically from "Downed" mechanic.
    assert_eq!(report.downs.len(), 2);
    assert_eq!(report.downs[0].player_index, 1);
    assert_eq!(report.downs[0].time_ms, 61_000);
    assert_eq!(report.downs[1].player_index, 0);
    assert_eq!(report.downs[1].time_ms, 75_500);

    // Wipe triage merges Down -> Death into one incident anchored at down time with +/-5s mechanics.
    let triage = phase_wipe_triage(
        &report,
        0,
        DEFAULT_WIPE_TRIAGE_INCIDENTS,
        DEFAULT_MECHANIC_WINDOW_MS,
    );
    assert_eq!(triage.len(), 2);
    assert_eq!(triage[0].kind, TriageIncidentKind::DownToDeath);
    assert_eq!(report.players[triage[0].player_index].name, "Delta");
    assert_eq!(triage[0].anchor_time_ms, 61_000);
    assert_eq!(triage[0].death_time_ms, Some(62_000));
    assert_eq!(triage[0].nearby_mechanics[0].name, "Soul Split");
    assert_eq!(triage[0].nearby_mechanics[0].delta_ms, -1_000);

    assert_eq!(triage[1].kind, TriageIncidentKind::DownToDeath);
    assert_eq!(report.players[triage[1].player_index].name, "Gamma");
    assert_eq!(triage[1].anchor_time_ms, 75_500);
    assert_eq!(triage[1].nearby_mechanics[0].name, "Greater Death Mark");
    assert_eq!(triage[1].nearby_mechanics[0].delta_ms, -2_500);

    // Phase mechanic matrix excludes status mechanics like "Downed".
    let mech_rows = phase_mechanic_counts(&report, 0);
    assert_eq!(mech_rows.len(), 2);
    assert!(mech_rows.iter().all(|row| row.name != "Downed"));
}
