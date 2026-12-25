use serde::{Deserialize, Serialize};

pub const CACHE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EncounterMode {
    Normal,
    Challenge,
    LegendaryChallenge,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncounterMeta {
    pub name: String,
    pub trigger_id: i32,
    pub ei_log_id: i64,
    pub mode: EncounterMode,
    pub success: bool,
    pub targetless: bool,
    pub duration_ms: u64,
    pub wipe_hp_percent: Option<f32>,
    pub primary_target_name: Option<String>,
    pub time_start_std: String,
    pub arc_version: String,
    pub ei_version: String,
    pub recorded_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerInfo {
    pub name: String,
    pub account: String,
    pub group: i32,
    pub profession: String,
}

/// Core Guild Wars 2 boon uptimes (`0.0..=100.0` % for duration boons, average stacks for
/// `might` and `stability`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CoreBoons {
    pub quickness: f32,
    pub alacrity: f32,
    pub might: f32,
    pub fury: f32,
    pub protection: f32,
    pub stability: f32,
    pub aegis: f32,
    pub regeneration: f32,
    pub vigor: f32,
    pub resolution: f32,
    pub swiftness: f32,
    pub resistance: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerPhaseStats {
    pub player_index: usize,
    pub target_dps: u32,
    pub target_damage: u64,
    pub target_power_dps: u32,
    pub target_condi_dps: u32,
    pub target_breakbar: f32,
    pub all_dps: u32,
    pub all_damage: u64,
    pub all_breakbar: f32,
    pub downs: u32,
    pub deaths: u32,
    pub damage_taken: u64,
    pub active_time_ms: u64,
    pub boons_total: CoreBoons,
    pub boons_active: CoreBoons,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhaseSummary {
    pub name: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub breakbar_phase: bool,
    pub target_indices: Vec<usize>,
    pub players: Vec<PlayerPhaseStats>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MechanicHit {
    pub time_ms: i64,
    pub actor: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MechanicSummary {
    pub name: String,
    pub full_name: String,
    pub description: String,
    pub severity: String,
    pub hits: Vec<MechanicHit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeathHit {
    pub time_ms: i64,
    pub relative_ms: i64,
    pub skill_id: i64,
    pub skill_name: String,
    pub indirect: bool,
    pub source: String,
    pub damage: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeathEvent {
    pub player_index: usize,
    pub player_name: String,
    pub account: String,
    pub profession: String,
    pub death_time_ms: i64,
    pub to_down: Vec<DeathHit>,
    pub to_kill: Vec<DeathHit>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TimelineData {
    pub duration_ms: u64,
    pub squad_target_dmg_1s: Vec<u32>,
    pub player_target_dmg_1s: Vec<Vec<u32>>,
    pub boss_hp_percents: Vec<(u32, f32)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactReport {
    pub schema_version: u32,
    pub encounter: EncounterMeta,
    pub players: Vec<PlayerInfo>,
    pub phases: Vec<PhaseSummary>,
    pub mechanics: Vec<MechanicSummary>,
    pub deaths: Vec<DeathEvent>,
    pub timeline: TimelineData,
}
