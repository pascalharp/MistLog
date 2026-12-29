use std::fmt;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::Path;

use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::error::{MistLogError, Result};
use crate::log_index::LogFormat;

const EVTC_HEADER_LEN: usize = 16;
const EVTC_MAGIC: &[u8; 4] = b"EVTC";
const EVTC_AGENT_BYTES: u64 = 96;
const EVTC_SKILL_BYTES: u64 = 68;
const EVTC_EVENT_BYTES: usize = 64;
const EVTC_MAX_TABLE_COUNT: u32 = 20_000;
const EVTC_MAX_INITIAL_EVENTS: usize = 32;
const EVTC_ARCDPS_SRC_AGENT: u64 = 0x0063_7261;
const CBTS_LOGSTART: u8 = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EncounterCategory {
    Raid,
    Strike,
    Fractal,
    Convergence,
    Golem,
    WvW,
    Other,
}

impl fmt::Display for EncounterCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Raid => "Raid",
            Self::Strike => "Strike",
            Self::Fractal => "Fractal",
            Self::Convergence => "Convergence",
            Self::Golem => "Golem",
            Self::WvW => "WvW",
            Self::Other => "Other",
        };
        f.write_str(label)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvtcHeader {
    pub evtc_date: String,
    pub revision: u8,
    pub species_id: u16,
    pub start_unix_secs: Option<u32>,
}

/// Parses a raw 16-byte `ArcDPS` EVTC header (`EVTCYYYYMMDD`, revision byte, little-endian
/// `u16` species ID, trailing reserved byte).
pub fn parse_evtc_header_bytes(bytes: &[u8; EVTC_HEADER_LEN]) -> Option<EvtcHeader> {
    if &bytes[0..4] != EVTC_MAGIC {
        return None;
    }

    let date_bytes = &bytes[4..12];
    if !date_bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }

    let evtc_date = std::str::from_utf8(date_bytes).ok()?.to_owned();
    let revision = bytes[12];
    let species_id = u16::from_le_bytes([bytes[13], bytes[14]]);

    Some(EvtcHeader {
        evtc_date,
        revision,
        species_id,
        start_unix_secs: None,
    })
}

fn skip_exact_bytes<R: Read>(reader: &mut R, mut remaining: u64) -> std::io::Result<()> {
    let mut scratch = [0u8; 4096];
    while remaining > 0 {
        let chunk = usize::try_from(remaining.min(scratch.len() as u64)).unwrap_or(scratch.len());
        reader.read_exact(&mut scratch[..chunk])?;
        remaining -= chunk as u64;
    }
    Ok(())
}

fn try_read_logstart_unix_secs<R: Read>(reader: &mut R, revision: u8) -> Option<u32> {
    let mut count_buf = [0u8; 4];

    reader.read_exact(&mut count_buf).ok()?;
    let agent_count = u32::from_le_bytes(count_buf);
    if agent_count > EVTC_MAX_TABLE_COUNT {
        return None;
    }
    let agent_bytes = u64::from(agent_count).checked_mul(EVTC_AGENT_BYTES)?;
    skip_exact_bytes(reader, agent_bytes).ok()?;

    reader.read_exact(&mut count_buf).ok()?;
    let skill_count = u32::from_le_bytes(count_buf);
    if skill_count > EVTC_MAX_TABLE_COUNT {
        return None;
    }
    let skill_bytes = u64::from(skill_count).checked_mul(EVTC_SKILL_BYTES)?;
    skip_exact_bytes(reader, skill_bytes).ok()?;

    let mut ev = [0u8; EVTC_EVENT_BYTES];
    let statechange_offset = if revision >= 1 { 56 } else { 59 };
    for _ in 0..EVTC_MAX_INITIAL_EVENTS {
        if reader.read_exact(&mut ev).is_err() {
            return None;
        }
        let src_agent =
            u64::from_le_bytes([ev[8], ev[9], ev[10], ev[11], ev[12], ev[13], ev[14], ev[15]]);
        if ev[statechange_offset] == CBTS_LOGSTART && src_agent == EVTC_ARCDPS_SRC_AGENT {
            let server_ts = u32::from_le_bytes([ev[24], ev[25], ev[26], ev[27]]);
            let local_ts = u32::from_le_bytes([ev[28], ev[29], ev[30], ev[31]]);
            let ts = if server_ts > 0 { server_ts } else { local_ts };
            return (ts > 0).then_some(ts);
        }
    }
    None
}

fn read_evtc_header_and_start<R: Read>(mut reader: R) -> std::io::Result<Option<EvtcHeader>> {
    let mut buf = [0u8; EVTC_HEADER_LEN];
    match reader.read_exact(&mut buf) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }

    let Some(mut header) = parse_evtc_header_bytes(&buf) else {
        return Ok(None);
    };
    header.start_unix_secs = try_read_logstart_unix_secs(&mut reader, header.revision);
    Ok(Some(header))
}

/// Reads the 16-byte header and best-effort `CBTS_LOGSTART` timestamp of an `.evtc`, `.zevtc`,
/// or `.evtc.zip` file without decompressing the combat event body.
///
/// Corrupt, truncated, or non-EVTC files return `Ok(None)` so directory indexing never aborts on
/// a single broken log.
///
/// # Errors
///
/// Returns [`MistLogError::IoPath`] if opening or reading the file fails at the OS level.
pub fn read_evtc_header(path: &Path, format: LogFormat) -> Result<Option<EvtcHeader>> {
    let file = File::open(path).map_err(|err| MistLogError::io_path(path, err))?;

    match format {
        LogFormat::Evtc => {
            read_evtc_header_and_start(file).map_err(|err| MistLogError::io_path(path, err))
        }
        LogFormat::Zevtc | LogFormat::EvtcZip => {
            let Ok(mut archive) = ZipArchive::new(file) else {
                return Ok(None);
            };
            if archive.is_empty() {
                return Ok(None);
            }
            let Ok(entry) = archive.by_index(0) else {
                return Ok(None);
            };
            Ok(read_evtc_header_and_start(entry).ok().flatten())
        }
    }
}

/// Looks up a known Guild Wars 2 encounter name and category from its `ArcDPS` species/gadget ID.
///
/// ```
/// use mistlog_core::{EncounterCategory, lookup_encounter};
///
/// assert_eq!(
///     lookup_encounter(43488),
///     Some(("Harvest Temple", EncounterCategory::Strike))
/// );
/// assert_eq!(
///     lookup_encounter(15438),
///     Some(("Vale Guardian", EncounterCategory::Raid))
/// );
/// ```
#[allow(clippy::too_many_lines)]
pub fn lookup_encounter(species_id: u16) -> Option<(&'static str, EncounterCategory)> {
    let hit = match species_id {
        // Raid Wings 1 to 8 (verified against upstream GW2-Elite-Insights-Parser SpeciesIDs.cs)
        15438 => ("Vale Guardian", EncounterCategory::Raid),
        47188 | 48133 | 15415 => ("Spirit Race", EncounterCategory::Raid),
        15429 => ("Gorseval", EncounterCategory::Raid),
        15375 => ("Sabetha", EncounterCategory::Raid),
        16123 => ("Slothasor", EncounterCategory::Raid),
        16088 | 16137 | 16125 => ("Bandit Trio", EncounterCategory::Raid),
        16115 => ("Matthias", EncounterCategory::Raid),
        16253 => ("Escort", EncounterCategory::Raid),
        16235 => ("Keep Construct", EncounterCategory::Raid),
        16247 => ("Twisted Castle", EncounterCategory::Raid),
        16246 | 16286 => ("Xera", EncounterCategory::Raid),
        17194 => ("Cairn", EncounterCategory::Raid),
        17172 => ("Mursaat Overseer", EncounterCategory::Raid),
        17188 => ("Samarog", EncounterCategory::Raid),
        17154 => ("Deimos", EncounterCategory::Raid),
        19767 => ("Soulless Horror", EncounterCategory::Raid),
        19828 | 19829 => ("River of Souls", EncounterCategory::Raid),
        19691 => ("Broken King", EncounterCategory::Raid),
        19536 => ("Eater of Souls", EncounterCategory::Raid),
        19651 | 19844 => ("Statues of Darkness", EncounterCategory::Raid),
        19450 => ("Dhuum", EncounterCategory::Raid),
        43974 | 44885 | 10142 | 37464 => ("Conjured Amalgamate", EncounterCategory::Raid),
        21105 | 21089 => ("Twin Largos", EncounterCategory::Raid),
        20934 => ("Qadim", EncounterCategory::Raid),
        22006 => ("Cardinal Adina", EncounterCategory::Raid),
        21964 => ("Cardinal Sabir", EncounterCategory::Raid),
        22000 => ("Qadim the Peerless", EncounterCategory::Raid),
        26725 => ("Greer", EncounterCategory::Raid),
        26774 | 26867 => ("Decima", EncounterCategory::Raid),
        26712 => ("Ura", EncounterCategory::Raid),

        // Strikes / Raid Encounters (Festival, IBS, EoD, SotO, VoE)
        21333 => ("Freezie", EncounterCategory::Strike),
        22154 => ("Icebrood Construct", EncounterCategory::Strike),
        22343 | 22481 | 22315 => ("Voice and Claw", EncounterCategory::Strike),
        22492 => ("Fraenir of Jormag", EncounterCategory::Strike),
        22521 => ("Boneskinner", EncounterCategory::Strike),
        22711 => ("Whisper of Jormag", EncounterCategory::Strike),
        22836 => ("Cold War", EncounterCategory::Strike),
        24033 | 24768 | 25247 => ("Aetherblade Hideout", EncounterCategory::Strike),
        23957 | 24634 => ("Xunlai Jade Junkyard", EncounterCategory::Strike),
        24485 | 24266 => ("Kaineng Overlook", EncounterCategory::Strike),
        43488 | 1378 | 24375 => ("Harvest Temple", EncounterCategory::Strike),
        25413 | 25415 | 25419 | 25414 | 25416 | 25423 => {
            ("Old Lion's Court", EncounterCategory::Strike)
        }
        25705 => ("Cosmic Observatory", EncounterCategory::Strike),
        25989 => ("Temple of Febe", EncounterCategory::Strike),
        27124 => ("Guardian's Glade", EncounterCategory::Strike),
        28106 => ("Nexus of Eternity", EncounterCategory::Strike),

        // Fractals
        17021 => ("MAMA", EncounterCategory::Fractal),
        17028 => ("Siax", EncounterCategory::Fractal),
        16948 => ("Ensolyss", EncounterCategory::Fractal),
        17632 => ("Skorvald", EncounterCategory::Fractal),
        17949 => ("Artsariiv", EncounterCategory::Fractal),
        17759 => ("Arkk", EncounterCategory::Fractal),
        23254 => ("Ai, Keeper of the Peak", EncounterCategory::Fractal),
        25572 | 25577 => ("Kanaxai", EncounterCategory::Fractal),
        26231 | 26257 | 26226 => ("Lonely Tower", EncounterCategory::Fractal),
        27010 => ("Kinfall", EncounterCategory::Fractal),
        28051 => ("Solitary Throne", EncounterCategory::Fractal),

        // Convergences
        26142 => ("Demon Knight", EncounterCategory::Convergence),
        26126 => ("Sorrow", EncounterCategory::Convergence),
        26106 => ("Dreadwing", EncounterCategory::Convergence),
        26146 => ("Hell Sister", EncounterCategory::Convergence),
        26681 => ("Umbriel", EncounterCategory::Convergence),
        26889 => ("Greer (Convergence)", EncounterCategory::Convergence),
        26720 => ("Decima (Convergence)", EncounterCategory::Convergence),
        27017 => ("Ura (Convergence)", EncounterCategory::Convergence),
        28077 => ("Vloxx (Convergence)", EncounterCategory::Convergence),

        // Special Forces Training Area Golems
        16169 => ("Massive Golem (10M)", EncounterCategory::Golem),
        16202 => ("Massive Golem (4M)", EncounterCategory::Golem),
        16178 => ("Massive Golem (1M)", EncounterCategory::Golem),
        16198 => ("Vital Golem", EncounterCategory::Golem),
        16177 => ("Average Golem", EncounterCategory::Golem),
        16199 => ("Standard Golem", EncounterCategory::Golem),
        19676 => ("Large Golem", EncounterCategory::Golem),
        19645 => ("Medium Golem", EncounterCategory::Golem),
        16174 => ("Condition Golem", EncounterCategory::Golem),
        16176 => ("Power Golem", EncounterCategory::Golem),

        // General
        1 => ("World vs. World", EncounterCategory::WvW),
        2 => ("Instance", EncounterCategory::Other),

        _ => return None,
    };
    Some(hit)
}

/// Resolves display name and category using priority:
/// parsed EI name > built-in `species_id` table > `ArcDPS` boss folder > `Unknown (#id)` > `Unknown`.
pub fn resolve_encounter_display(
    outcome_name: Option<&str>,
    species_id: Option<u16>,
    boss_folder: Option<&str>,
) -> (String, EncounterCategory) {
    let lookup = species_id.and_then(lookup_encounter);
    let category = lookup.map_or(EncounterCategory::Other, |(_, cat)| cat);

    let name = outcome_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| lookup.map(|(n, _)| n.to_owned()))
        .or_else(|| {
            boss_folder
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        })
        .or_else(|| species_id.map(|id| format!("Unknown (#{id})")))
        .unwrap_or_else(|| "Unknown".to_owned());

    (name, category)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;

    use tempfile::tempdir;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    fn make_header(date: [u8; 8], revision: u8, species_id: u16) -> [u8; 16] {
        let mut buf = [0u8; 16];
        buf[0..4].copy_from_slice(b"EVTC");
        buf[4..12].copy_from_slice(&date);
        buf[12] = revision;
        let id_bytes = species_id.to_le_bytes();
        buf[13] = id_bytes[0];
        buf[14] = id_bytes[1];
        buf[15] = 0;
        buf
    }

    fn make_synthetic_evtc(
        date: [u8; 8],
        revision: u8,
        species_id: u16,
        agent_count: u32,
        skill_count: u32,
        server_ts: u32,
        local_ts: u32,
    ) -> Vec<u8> {
        let mut out = make_header(date, revision, species_id).to_vec();
        out.extend_from_slice(&agent_count.to_le_bytes());
        out.resize(out.len() + (agent_count as usize) * 96, 0x11);
        out.extend_from_slice(&skill_count.to_le_bytes());
        out.resize(out.len() + (skill_count as usize) * 68, 0x22);

        // One non-logstart filler event followed by CBTS_LOGSTART.
        out.extend_from_slice(&[0u8; EVTC_EVENT_BYTES]);
        let mut ev = [0u8; EVTC_EVENT_BYTES];
        ev[8..16].copy_from_slice(&EVTC_ARCDPS_SRC_AGENT.to_le_bytes());
        ev[24..28].copy_from_slice(&server_ts.to_le_bytes());
        ev[28..32].copy_from_slice(&local_ts.to_le_bytes());
        let sc_offset = if revision >= 1 { 56 } else { 59 };
        ev[sc_offset] = CBTS_LOGSTART;
        out.extend_from_slice(&ev);
        out
    }

    #[test]
    fn parses_valid_16_byte_evtc_header_and_rejects_invalid() {
        let hdr = make_header(*b"20261225", 1, 43488);
        assert_eq!(
            parse_evtc_header_bytes(&hdr),
            Some(EvtcHeader {
                evtc_date: "20261225".to_owned(),
                revision: 1,
                species_id: 43488,
                start_unix_secs: None,
            })
        );

        let wvw = make_header(*b"20250102", 0, 1);
        assert_eq!(
            parse_evtc_header_bytes(&wvw),
            Some(EvtcHeader {
                evtc_date: "20250102".to_owned(),
                revision: 0,
                species_id: 1,
                start_unix_secs: None,
            })
        );

        let mut bad_magic = hdr;
        bad_magic[0] = b'X';
        assert_eq!(parse_evtc_header_bytes(&bad_magic), None);

        let mut bad_date = hdr;
        bad_date[4] = b'A';
        assert_eq!(parse_evtc_header_bytes(&bad_date), None);
    }

    #[test]
    fn streams_header_from_raw_evtc_and_compressed_zevtc() {
        let dir = tempdir().unwrap();

        let evtc_path = dir.path().join("vg.evtc");
        let mut evtc_bytes = make_header(*b"20260301", 1, 15438).to_vec();
        evtc_bytes.extend_from_slice(&[0xAA; 128]);
        fs::write(&evtc_path, evtc_bytes).unwrap();
        assert_eq!(
            read_evtc_header(&evtc_path, LogFormat::Evtc).unwrap(),
            Some(EvtcHeader {
                evtc_date: "20260301".to_owned(),
                revision: 1,
                species_id: 15438,
                start_unix_secs: None,
            })
        );

        let zevtc_path = dir.path().join("ht.zevtc");
        let file = File::create(&zevtc_path).unwrap();
        let mut writer = ZipWriter::new(file);
        writer
            .start_file("ht.evtc", SimpleFileOptions::default())
            .unwrap();
        writer
            .write_all(&make_header(*b"20260410", 1, 43488))
            .unwrap();
        writer.write_all(&vec![0x55; 8192]).unwrap();
        writer.finish().unwrap();

        assert_eq!(
            read_evtc_header(&zevtc_path, LogFormat::Zevtc).unwrap(),
            Some(EvtcHeader {
                evtc_date: "20260410".to_owned(),
                revision: 1,
                species_id: 43488,
                start_unix_secs: None,
            })
        );
    }

    #[test]
    fn extracts_cbts_logstart_timestamp_for_rev1_rev0_and_zevtc() {
        let dir = tempdir().unwrap();

        let rev1_path = dir.path().join("rev1.evtc");
        fs::write(
            &rev1_path,
            make_synthetic_evtc(*b"20261202", 1, 43488, 3, 5, 1_796_252_319, 1_796_252_320),
        )
        .unwrap();
        assert_eq!(
            read_evtc_header(&rev1_path, LogFormat::Evtc)
                .unwrap()
                .unwrap()
                .start_unix_secs,
            Some(1_796_252_319)
        );

        let rev0_path = dir.path().join("rev0.evtc");
        fs::write(
            &rev0_path,
            make_synthetic_evtc(*b"20261202", 0, 15438, 2, 4, 0, 1_796_250_000),
        )
        .unwrap();
        assert_eq!(
            read_evtc_header(&rev0_path, LogFormat::Evtc)
                .unwrap()
                .unwrap()
                .start_unix_secs,
            Some(1_796_250_000)
        );

        let zevtc_path = dir.path().join("rev1.zevtc");
        let file = File::create(&zevtc_path).unwrap();
        let mut writer = ZipWriter::new(file);
        writer
            .start_file("rev1.evtc", SimpleFileOptions::default())
            .unwrap();
        writer
            .write_all(&make_synthetic_evtc(
                *b"20261202",
                1,
                43488,
                10,
                12,
                1_796_255_000,
                1_796_255_001,
            ))
            .unwrap();
        writer.finish().unwrap();
        assert_eq!(
            read_evtc_header(&zevtc_path, LogFormat::Zevtc)
                .unwrap()
                .unwrap()
                .start_unix_secs,
            Some(1_796_255_000)
        );

        // Corrupt oversized agent_count must safely fall back to None without failing header read.
        let huge_path = dir.path().join("huge.evtc");
        let mut huge = make_header(*b"20261202", 1, 15438).to_vec();
        huge.extend_from_slice(&(EVTC_MAX_TABLE_COUNT + 1).to_le_bytes());
        fs::write(&huge_path, huge).unwrap();
        assert_eq!(
            read_evtc_header(&huge_path, LogFormat::Evtc).unwrap(),
            Some(EvtcHeader {
                evtc_date: "20261202".to_owned(),
                revision: 1,
                species_id: 15438,
                start_unix_secs: None,
            })
        );
    }

    #[test]
    fn returns_none_for_truncated_empty_and_corrupt_logs() {
        let dir = tempdir().unwrap();

        let empty_evtc = dir.path().join("empty.evtc");
        fs::write(&empty_evtc, b"").unwrap();
        assert_eq!(
            read_evtc_header(&empty_evtc, LogFormat::Evtc).unwrap(),
            None
        );

        let short_evtc = dir.path().join("short.evtc");
        fs::write(&short_evtc, b"EVTC2026").unwrap();
        assert_eq!(
            read_evtc_header(&short_evtc, LogFormat::Evtc).unwrap(),
            None
        );

        let bad_zip = dir.path().join("bad.zevtc");
        fs::write(&bad_zip, b"not a zip archive").unwrap();
        assert_eq!(read_evtc_header(&bad_zip, LogFormat::Zevtc).unwrap(), None);

        let empty_zip = dir.path().join("empty.zevtc");
        let writer = ZipWriter::new(File::create(&empty_zip).unwrap());
        writer.finish().unwrap();
        assert_eq!(
            read_evtc_header(&empty_zip, LogFormat::Zevtc).unwrap(),
            None
        );
    }

    #[test]
    fn lookup_covers_major_categories_and_display_priority() {
        assert_eq!(
            lookup_encounter(15438),
            Some(("Vale Guardian", EncounterCategory::Raid))
        );
        assert_eq!(
            lookup_encounter(26712),
            Some(("Ura", EncounterCategory::Raid))
        );
        assert_eq!(
            lookup_encounter(25989),
            Some(("Temple of Febe", EncounterCategory::Strike))
        );
        assert_eq!(
            lookup_encounter(25577),
            Some(("Kanaxai", EncounterCategory::Fractal))
        );
        assert_eq!(
            lookup_encounter(26681),
            Some(("Umbriel", EncounterCategory::Convergence))
        );
        assert_eq!(
            lookup_encounter(16169),
            Some(("Massive Golem (10M)", EncounterCategory::Golem))
        );
        assert_eq!(
            lookup_encounter(1),
            Some(("World vs. World", EncounterCategory::WvW))
        );
        assert_eq!(lookup_encounter(65535), None);

        assert_eq!(
            resolve_encounter_display(Some("Dhuum CM"), Some(19450), Some("Dhuum")),
            ("Dhuum CM".to_owned(), EncounterCategory::Raid)
        );
        assert_eq!(
            resolve_encounter_display(None, Some(43488), Some("The Dragonvoid (43488)")),
            ("Harvest Temple".to_owned(), EncounterCategory::Strike)
        );
        assert_eq!(
            resolve_encounter_display(None, Some(65535), Some("Custom Boss")),
            ("Custom Boss".to_owned(), EncounterCategory::Other)
        );
        assert_eq!(
            resolve_encounter_display(None, Some(65535), None),
            ("Unknown (#65535)".to_owned(), EncounterCategory::Other)
        );
        assert_eq!(
            resolve_encounter_display(None, None, None),
            ("Unknown".to_owned(), EncounterCategory::Other)
        );
    }
}
