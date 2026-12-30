use std::collections::HashMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{self, Deserializer, SeqAccess, Visitor};

/// Deserializes `T` from JSON, turning `null` into `T::default()`.
fn de_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Deserializes a JSON number or named float literal (`"NaN"`, `"Infinity"`, `"-Infinity"`),
/// sanitizing non-finite values and `null` to `0.0`.
fn de_lossy_f64<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    struct LossyF64Visitor;

    impl Visitor<'_> for LossyF64Visitor {
        type Value = f64;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a finite number, named float string, or null")
        }

        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
            Ok(v as f64)
        }

        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
            Ok(v as f64)
        }

        fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> {
            Ok(if v.is_finite() { v } else { 0.0 })
        }

        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            let trimmed = v.trim();
            if let Ok(parsed) = trimmed.parse::<f64>()
                && parsed.is_finite()
            {
                Ok(parsed)
            } else {
                Ok(0.0)
            }
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(0.0)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(0.0)
        }
    }

    deserializer.deserialize_any(LossyF64Visitor)
}

#[derive(Debug, Clone, Copy)]
struct LossyF64(f64);

impl<'de> Deserialize<'de> for LossyF64 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        de_lossy_f64(deserializer).map(Self)
    }
}

/// Deserializes `Vec<[f64; 2]>` (e.g. `healthPercents`) allowing `null` or named float strings.
fn de_lossy_f64_pairs<'de, D>(deserializer: D) -> Result<Vec<[f64; 2]>, D::Error>
where
    D: Deserializer<'de>,
{
    struct PairsVisitor;

    impl<'de> Visitor<'de> for PairsVisitor {
        type Value = Vec<[f64; 2]>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a sequence of [time_ms, value] pairs or null")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
        where
            A: SeqAccess<'de>,
        {
            let mut out = Vec::new();
            while let Some(pair) = seq.next_element::<[LossyF64; 2]>()? {
                out.push([pair[0].0, pair[1].0]);
            }
            Ok(out)
        }
    }

    deserializer.deserialize_any(PairsVisitor)
}

/// Deserializes `Vec<Option<T>>` where the outer array may be `null`.
fn de_null_vec<'de, D, T>(deserializer: D) -> Result<Vec<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<Option<T>>>::deserialize(deserializer)?.unwrap_or_default())
}

/// Helper for `serde` map keys that may be stringified integers (`targetPriorities`).
fn de_target_priorities<'de, D>(deserializer: D) -> Result<HashMap<usize, String>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<HashMap<String, String>>::deserialize(deserializer)?.unwrap_or_default();
    let mut parsed = HashMap::with_capacity(raw.len());
    for (k, v) in raw {
        match k.parse::<usize>() {
            Ok(idx) => {
                parsed.insert(idx, v);
            }
            Err(_) => return Err(de::Error::custom(format!("invalid target index key: {k}"))),
        }
    }
    Ok(parsed)
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonLog {
    pub name: Option<String>,
    pub fight_name: Option<String>,
    #[serde(rename = "triggerID")]
    pub trigger_id: i32,
    #[serde(rename = "eiLogID")]
    pub ei_log_id: i64,
    #[serde(rename = "eiEncounterID")]
    pub ei_encounter_id: i64,
    #[serde(rename = "isCM")]
    pub is_cm: bool,
    #[serde(rename = "isLegendaryCM")]
    pub is_legendary_cm: bool,
    pub success: bool,
    pub targetless: bool,
    #[serde(rename = "durationMS")]
    pub duration_ms: i64,
    pub time_start_std: Option<String>,
    pub time_end_std: Option<String>,
    pub arc_version: Option<String>,
    pub elite_insights_version: Option<String>,
    pub recorded_by: Option<String>,
    pub recorded_account_by: Option<String>,
    #[serde(deserialize_with = "de_null_default")]
    pub phases: Vec<JsonPhase>,
    #[serde(deserialize_with = "de_null_default")]
    pub targets: Vec<JsonNpc>,
    #[serde(deserialize_with = "de_null_default")]
    pub players: Vec<JsonPlayer>,
    #[serde(deserialize_with = "de_null_default")]
    pub mechanics: Vec<JsonMechanics>,
    #[serde(deserialize_with = "de_null_default")]
    pub skill_map: HashMap<String, SkillDesc>,
    #[serde(deserialize_with = "de_null_default")]
    pub buff_map: HashMap<String, BuffDesc>,
    #[serde(deserialize_with = "de_null_default")]
    pub upload_links: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonPhase {
    pub start: i64,
    pub end: i64,
    pub name: Option<String>,
    pub breakbar_phase: bool,
    pub phase_type: Option<String>,
    #[serde(deserialize_with = "de_null_default")]
    pub targets: Vec<usize>,
    #[serde(deserialize_with = "de_null_default")]
    pub secondary_targets: Vec<usize>,
    #[serde(deserialize_with = "de_target_priorities")]
    pub target_priorities: HashMap<usize, String>,
    #[serde(deserialize_with = "de_null_default")]
    pub sub_phases: Vec<usize>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonNpc {
    pub id: i32,
    pub name: Option<String>,
    pub is_fake: bool,
    pub enemy_player: Option<bool>,
    pub first_aware: i64,
    pub last_aware: i64,
    pub total_health: i64,
    pub final_health: i64,
    #[serde(deserialize_with = "de_lossy_f64")]
    pub health_percent_burned: f64,
    #[serde(deserialize_with = "de_lossy_f64_pairs")]
    pub health_percents: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonPlayer {
    pub name: Option<String>,
    pub account: Option<String>,
    pub group: i32,
    pub profession: Option<String>,
    #[serde(rename = "friendlyNPC")]
    pub friendly_npc: Option<bool>,
    pub not_in_squad: Option<bool>,
    #[serde(deserialize_with = "de_null_default")]
    pub dps_all: Vec<JsonDps>,
    #[serde(deserialize_with = "de_null_default")]
    pub dps_targets: Vec<Vec<JsonDps>>,
    #[serde(deserialize_with = "de_null_default")]
    pub defenses: Vec<JsonDefensesAll>,
    #[serde(deserialize_with = "de_null_default")]
    pub support: Vec<JsonPlayerSupport>,
    #[serde(deserialize_with = "de_null_default")]
    pub buff_uptimes: Vec<JsonBuffsUptime>,
    #[serde(deserialize_with = "de_null_default")]
    pub buff_uptimes_active: Vec<JsonBuffsUptime>,
    #[serde(deserialize_with = "de_null_default")]
    pub death_recap: Vec<JsonDeathRecap>,
    #[serde(rename = "damage1S", deserialize_with = "de_null_default")]
    pub damage_1s: Vec<Vec<i64>>,
    #[serde(rename = "targetDamage1S", deserialize_with = "de_null_default")]
    pub target_damage_1s: Vec<Vec<Vec<i64>>>,
    #[serde(deserialize_with = "de_null_default")]
    pub active_times: Vec<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonDps {
    pub dps: i64,
    pub damage: i64,
    pub condi_dps: i64,
    pub power_dps: i64,
    #[serde(deserialize_with = "de_lossy_f64")]
    pub breakbar_damage: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonDefensesAll {
    pub damage_taken: i64,
    pub down_count: i64,
    pub down_duration: i64,
    pub dead_count: i64,
    pub dead_duration: i64,
    pub dc_count: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonPlayerSupport {
    pub resurrects: i64,
    #[serde(deserialize_with = "de_lossy_f64")]
    pub resurrect_time: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonBuffsUptime {
    pub id: i64,
    #[serde(deserialize_with = "de_null_vec")]
    pub buff_data: Vec<Option<JsonBuffsUptimeData>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonBuffsUptimeData {
    #[serde(deserialize_with = "de_lossy_f64")]
    pub uptime: f64,
    #[serde(deserialize_with = "de_lossy_f64")]
    pub presence: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonDeathRecap {
    pub death_time: i64,
    #[serde(deserialize_with = "de_null_default")]
    pub to_down: Vec<JsonDeathRecapItem>,
    #[serde(deserialize_with = "de_null_default")]
    pub to_kill: Vec<JsonDeathRecapItem>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonDeathRecapItem {
    pub id: i64,
    pub indirect_damage: bool,
    pub src: Option<String>,
    pub damage: i32,
    pub time: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonMechanics {
    pub name: Option<String>,
    pub full_name: Option<String>,
    pub description: Option<String>,
    pub severity: Option<String>,
    #[serde(deserialize_with = "de_null_default")]
    pub mechanics_data: Vec<JsonMechanicEvent>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JsonMechanicEvent {
    pub time: i64,
    pub actor: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SkillDesc {
    pub name: Option<String>,
    pub auto_attack: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BuffDesc {
    pub name: Option<String>,
    pub stacking: bool,
    pub classification: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_named_floats_and_null_collections() {
        let raw = r#"{
            "name": "Test Boss",
            "triggerID": 1234,
            "mechanics": null,
            "targets": [{
                "name": "Boss",
                "healthPercentBurned": "NaN",
                "healthPercents": [[0, 100.0], [1000, "Infinity"]]
            }],
            "players": [{
                "name": "Hero",
                "dpsAll": [{ "dps": 100, "breakbarDamage": "-Infinity" }],
                "buffUptimes": [{ "id": 1187, "buffData": [null, { "uptime": "NaN" }] }],
                "deathRecap": [{ "deathTime": 5000, "toDown": null, "toKill": null }]
            }]
        }"#;

        let parsed: JsonLog = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.name.as_deref(), Some("Test Boss"));
        assert!(parsed.mechanics.is_empty());
        assert_eq!(
            parsed.targets[0].health_percent_burned.to_bits(),
            0.0_f64.to_bits()
        );
        assert_eq!(
            parsed.targets[0].health_percents,
            vec![[0.0, 100.0], [1000.0, 0.0]]
        );
        assert_eq!(
            parsed.players[0].dps_all[0].breakbar_damage.to_bits(),
            0.0_f64.to_bits()
        );
        assert!(parsed.players[0].buff_uptimes[0].buff_data[0].is_none());
        assert_eq!(
            parsed.players[0].buff_uptimes[0].buff_data[1]
                .as_ref()
                .unwrap()
                .uptime
                .to_bits(),
            0.0_f64.to_bits()
        );
        assert!(parsed.players[0].death_recap[0].to_down.is_empty());
    }
}
