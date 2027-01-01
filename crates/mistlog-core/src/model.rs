use std::fmt;

use serde::{Deserialize, Serialize};

use crate::constants::{
    COLOR_ELEMENTALIST, COLOR_ENGINEER, COLOR_GUARDIAN, COLOR_MESMER, COLOR_NECROMANCER,
    COLOR_RANGER, COLOR_REVENANT, COLOR_THIEF, COLOR_UNKNOWN, COLOR_WARRIOR,
};

pub const CACHE_SCHEMA_VERSION: u32 = 9;

/// Typed Guild Wars 2 core profession or elite specialization (including *Visions of Eternity*).
///
/// ```
/// use mistlog_core::Profession;
///
/// let spec = Profession::from_ei_name("firebrand");
/// assert_eq!(spec, Profession::Firebrand);
/// assert_eq!(spec.as_str(), "Firebrand");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Profession {
    // Guardian
    Guardian,
    Dragonhunter,
    Firebrand,
    Willbender,
    Luminary,
    // Warrior
    Warrior,
    Berserker,
    Spellbreaker,
    Bladesworn,
    Paragon,
    // Engineer
    Engineer,
    Scrapper,
    Holosmith,
    Mechanist,
    Amalgam,
    // Ranger
    Ranger,
    Druid,
    Soulbeast,
    Untamed,
    Galeshot,
    // Thief
    Thief,
    Daredevil,
    Deadeye,
    Specter,
    Antiquary,
    // Elementalist
    Elementalist,
    Tempest,
    Weaver,
    Catalyst,
    Evoker,
    // Mesmer
    Mesmer,
    Chronomancer,
    Mirage,
    Virtuoso,
    Troubadour,
    // Necromancer
    Necromancer,
    Reaper,
    Scourge,
    Harbinger,
    Ritualist,
    // Revenant
    Revenant,
    Herald,
    Renegade,
    Vindicator,
    Conduit,
    // Fallback for unknown or future specializations
    Unknown(String),
}

impl Profession {
    /// Parses a specialization name emitted by Elite Insights with zero heap allocation for known
    /// specializations. Empty strings become `Unknown("Unknown")`.
    #[allow(clippy::too_many_lines)]
    pub fn from_ei_name(name: &str) -> Self {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Self::Unknown("Unknown".to_owned());
        }

        if trimmed.eq_ignore_ascii_case("guardian") {
            Self::Guardian
        } else if trimmed.eq_ignore_ascii_case("dragonhunter") {
            Self::Dragonhunter
        } else if trimmed.eq_ignore_ascii_case("firebrand") {
            Self::Firebrand
        } else if trimmed.eq_ignore_ascii_case("willbender") {
            Self::Willbender
        } else if trimmed.eq_ignore_ascii_case("luminary") {
            Self::Luminary
        } else if trimmed.eq_ignore_ascii_case("warrior") {
            Self::Warrior
        } else if trimmed.eq_ignore_ascii_case("berserker") {
            Self::Berserker
        } else if trimmed.eq_ignore_ascii_case("spellbreaker") {
            Self::Spellbreaker
        } else if trimmed.eq_ignore_ascii_case("bladesworn") {
            Self::Bladesworn
        } else if trimmed.eq_ignore_ascii_case("paragon") {
            Self::Paragon
        } else if trimmed.eq_ignore_ascii_case("engineer") {
            Self::Engineer
        } else if trimmed.eq_ignore_ascii_case("scrapper") {
            Self::Scrapper
        } else if trimmed.eq_ignore_ascii_case("holosmith") {
            Self::Holosmith
        } else if trimmed.eq_ignore_ascii_case("mechanist") {
            Self::Mechanist
        } else if trimmed.eq_ignore_ascii_case("amalgam") {
            Self::Amalgam
        } else if trimmed.eq_ignore_ascii_case("ranger") {
            Self::Ranger
        } else if trimmed.eq_ignore_ascii_case("druid") {
            Self::Druid
        } else if trimmed.eq_ignore_ascii_case("soulbeast") {
            Self::Soulbeast
        } else if trimmed.eq_ignore_ascii_case("untamed") {
            Self::Untamed
        } else if trimmed.eq_ignore_ascii_case("galeshot") {
            Self::Galeshot
        } else if trimmed.eq_ignore_ascii_case("thief") {
            Self::Thief
        } else if trimmed.eq_ignore_ascii_case("daredevil") {
            Self::Daredevil
        } else if trimmed.eq_ignore_ascii_case("deadeye") {
            Self::Deadeye
        } else if trimmed.eq_ignore_ascii_case("specter") {
            Self::Specter
        } else if trimmed.eq_ignore_ascii_case("antiquary") {
            Self::Antiquary
        } else if trimmed.eq_ignore_ascii_case("elementalist") {
            Self::Elementalist
        } else if trimmed.eq_ignore_ascii_case("tempest") {
            Self::Tempest
        } else if trimmed.eq_ignore_ascii_case("weaver") {
            Self::Weaver
        } else if trimmed.eq_ignore_ascii_case("catalyst") {
            Self::Catalyst
        } else if trimmed.eq_ignore_ascii_case("evoker") {
            Self::Evoker
        } else if trimmed.eq_ignore_ascii_case("mesmer") {
            Self::Mesmer
        } else if trimmed.eq_ignore_ascii_case("chronomancer") {
            Self::Chronomancer
        } else if trimmed.eq_ignore_ascii_case("mirage") {
            Self::Mirage
        } else if trimmed.eq_ignore_ascii_case("virtuoso") {
            Self::Virtuoso
        } else if trimmed.eq_ignore_ascii_case("troubadour") {
            Self::Troubadour
        } else if trimmed.eq_ignore_ascii_case("necromancer") {
            Self::Necromancer
        } else if trimmed.eq_ignore_ascii_case("reaper") {
            Self::Reaper
        } else if trimmed.eq_ignore_ascii_case("scourge") {
            Self::Scourge
        } else if trimmed.eq_ignore_ascii_case("harbinger") {
            Self::Harbinger
        } else if trimmed.eq_ignore_ascii_case("ritualist") {
            Self::Ritualist
        } else if trimmed.eq_ignore_ascii_case("revenant") {
            Self::Revenant
        } else if trimmed.eq_ignore_ascii_case("herald") {
            Self::Herald
        } else if trimmed.eq_ignore_ascii_case("renegade") {
            Self::Renegade
        } else if trimmed.eq_ignore_ascii_case("vindicator") {
            Self::Vindicator
        } else if trimmed.eq_ignore_ascii_case("conduit") {
            Self::Conduit
        } else {
            Self::Unknown(trimmed.to_owned())
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Guardian => "Guardian",
            Self::Dragonhunter => "Dragonhunter",
            Self::Firebrand => "Firebrand",
            Self::Willbender => "Willbender",
            Self::Luminary => "Luminary",
            Self::Warrior => "Warrior",
            Self::Berserker => "Berserker",
            Self::Spellbreaker => "Spellbreaker",
            Self::Bladesworn => "Bladesworn",
            Self::Paragon => "Paragon",
            Self::Engineer => "Engineer",
            Self::Scrapper => "Scrapper",
            Self::Holosmith => "Holosmith",
            Self::Mechanist => "Mechanist",
            Self::Amalgam => "Amalgam",
            Self::Ranger => "Ranger",
            Self::Druid => "Druid",
            Self::Soulbeast => "Soulbeast",
            Self::Untamed => "Untamed",
            Self::Galeshot => "Galeshot",
            Self::Thief => "Thief",
            Self::Daredevil => "Daredevil",
            Self::Deadeye => "Deadeye",
            Self::Specter => "Specter",
            Self::Antiquary => "Antiquary",
            Self::Elementalist => "Elementalist",
            Self::Tempest => "Tempest",
            Self::Weaver => "Weaver",
            Self::Catalyst => "Catalyst",
            Self::Evoker => "Evoker",
            Self::Mesmer => "Mesmer",
            Self::Chronomancer => "Chronomancer",
            Self::Mirage => "Mirage",
            Self::Virtuoso => "Virtuoso",
            Self::Troubadour => "Troubadour",
            Self::Necromancer => "Necromancer",
            Self::Reaper => "Reaper",
            Self::Scourge => "Scourge",
            Self::Harbinger => "Harbinger",
            Self::Ritualist => "Ritualist",
            Self::Revenant => "Revenant",
            Self::Herald => "Herald",
            Self::Renegade => "Renegade",
            Self::Vindicator => "Vindicator",
            Self::Conduit => "Conduit",
            Self::Unknown(name) => name.as_str(),
        }
    }

    /// Returns the standard Guild Wars 2 RGB color (`0.0..=1.0`) for this specialization.
    pub fn color_rgb(&self) -> [f32; 3] {
        match self {
            Self::Guardian
            | Self::Dragonhunter
            | Self::Firebrand
            | Self::Willbender
            | Self::Luminary => COLOR_GUARDIAN,
            Self::Warrior
            | Self::Berserker
            | Self::Spellbreaker
            | Self::Bladesworn
            | Self::Paragon => COLOR_WARRIOR,
            Self::Engineer | Self::Scrapper | Self::Holosmith | Self::Mechanist | Self::Amalgam => {
                COLOR_ENGINEER
            }
            Self::Ranger | Self::Druid | Self::Soulbeast | Self::Untamed | Self::Galeshot => {
                COLOR_RANGER
            }
            Self::Thief | Self::Daredevil | Self::Deadeye | Self::Specter | Self::Antiquary => {
                COLOR_THIEF
            }
            Self::Elementalist | Self::Tempest | Self::Weaver | Self::Catalyst | Self::Evoker => {
                COLOR_ELEMENTALIST
            }
            Self::Mesmer
            | Self::Chronomancer
            | Self::Mirage
            | Self::Virtuoso
            | Self::Troubadour => COLOR_MESMER,
            Self::Necromancer
            | Self::Reaper
            | Self::Scourge
            | Self::Harbinger
            | Self::Ritualist => COLOR_NECROMANCER,
            Self::Revenant | Self::Herald | Self::Renegade | Self::Vindicator | Self::Conduit => {
                COLOR_REVENANT
            }
            Self::Unknown(_) => COLOR_UNKNOWN,
        }
    }
}

impl fmt::Display for Profession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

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
    pub wipe_phase_name: Option<String>,
    pub primary_target_name: Option<String>,
    pub time_start_std: String,
    pub arc_version: String,
    pub ei_version: String,
    pub recorded_by: String,
    pub recorded_account: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerInfo {
    pub name: String,
    pub account: String,
    pub group: i32,
    pub profession: Profession,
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
    pub resurrects: u32,
    pub resurrect_time_ms: u64,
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
    pub sub_phases: Vec<usize>,
    pub players: Vec<PlayerPhaseStats>,
}

/// Elite Insights mechanic severity tier matching the 5 HTML report tabs (`Sev0`..`Sev4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MechanicSeverity {
    Critical,
    High,
    Medium,
    Low,
    Informational,
}

impl MechanicSeverity {
    pub const ALL: [Self; 5] = [
        Self::Critical,
        Self::High,
        Self::Medium,
        Self::Low,
        Self::Informational,
    ];

    /// Parses Elite Insights severity strings (`"Sev0"`..`"Sev4"`, `"0"`..`"4"`, or tier names).
    /// Unknown values default to [`Self::Informational`].
    pub fn from_ei_str(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("sev0")
            || trimmed == "0"
            || trimmed.eq_ignore_ascii_case("critical")
        {
            Self::Critical
        } else if trimmed.eq_ignore_ascii_case("sev1")
            || trimmed == "1"
            || trimmed.eq_ignore_ascii_case("high")
        {
            Self::High
        } else if trimmed.eq_ignore_ascii_case("sev2")
            || trimmed == "2"
            || trimmed.eq_ignore_ascii_case("medium")
        {
            Self::Medium
        } else if trimmed.eq_ignore_ascii_case("sev3")
            || trimmed == "3"
            || trimmed.eq_ignore_ascii_case("low")
        {
            Self::Low
        } else {
            Self::Informational
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Critical => "Critical",
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
            Self::Informational => "Informational",
        }
    }

    pub const fn is_lethal_tier(self) -> bool {
        matches!(self, Self::Critical | Self::High)
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Critical => 0,
            Self::High => 1,
            Self::Medium => 2,
            Self::Low => 3,
            Self::Informational => 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MechanicHit {
    pub time_ms: i64,
    pub player_index: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MechanicSummary {
    pub name: String,
    pub full_name: String,
    pub description: String,
    pub severity: MechanicSeverity,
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

/// Chronological player death recap. Resolve player metadata via `report.players[player_index]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeathEvent {
    pub player_index: usize,
    pub death_time_ms: i64,
    pub to_down: Vec<DeathHit>,
    pub to_kill: Vec<DeathHit>,
}

/// Chronological player status timestamp (downed or rallied). Resolve player metadata via
/// `report.players[player_index]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownEvent {
    pub player_index: usize,
    pub time_ms: i64,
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
    pub downs: Vec<DownEvent>,
    pub got_ups: Vec<DownEvent>,
    pub timeline: TimelineData,
}
