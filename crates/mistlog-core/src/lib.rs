pub mod constants;

pub(crate) mod arcdps_paths;
pub(crate) mod archive;
pub(crate) mod cache;
pub(crate) mod config;
pub(crate) mod ei_manager;
pub(crate) mod ei_runner;
pub(crate) mod ei_schema;
pub(crate) mod error;
pub(crate) mod evtc_header;
pub(crate) mod html_cache;
pub(crate) mod key;
pub(crate) mod log_index;
pub(crate) mod model;
pub(crate) mod normalize;
pub(crate) mod parser;
pub(crate) mod shell;
pub(crate) mod store;
pub(crate) mod triage;
pub(crate) mod watcher;

pub use arcdps_paths::{LogDirSource, ResolvedLogDir, resolve_logs_dir};
pub use archive::{
    ARCHIVE_SCHEMA_VERSION, ArchiveEntry, ArchiveFilter, ArchiveIndex, CachedOutcome,
    CleanupFailure, CleanupPlan, CleanupReport, CleanupTarget, OutcomeFilter, RescanStats,
};
pub use cache::{CacheIndexEntry, ReportCache};
pub use config::{AppConfig, AutoParseCategories};
pub use ei_manager::{EiManager, EiReleaseInfo, EiRuntimeStatus};
pub use ei_runner::EiRunner;
pub use error::{MistLogError, Result};
pub use evtc_header::{
    EncounterCategory, EvtcHeader, lookup_encounter, read_evtc_header, resolve_encounter_display,
};
pub use html_cache::HtmlCache;
pub use key::CacheKey;
pub use log_index::{LogEntry, LogFormat, LogTimestamp, resolve_rel_path, scan_logs_dir};
pub use model::{
    CACHE_SCHEMA_VERSION, CompactReport, CoreBoons, DeathEvent, DeathHit, DownEvent, EncounterMeta,
    EncounterMode, MechanicHit, MechanicSummary, PhaseSummary, PlayerInfo, PlayerPhaseStats,
    Profession, TimelineData,
};
pub use normalize::{parse_and_normalize_file, parse_log_to_compact};
pub use parser::{LogParser, RawJsonOutput};
pub use shell::open_in_shell;
pub use store::{MistLogStore, StoreHandle, StoreLimits, StoreSnapshot, StoreStats, StoreWorker};
pub use triage::{
    CorrelatedMechanic, DEFAULT_MECHANIC_WINDOW_MS, DEFAULT_WIPE_TRIAGE_INCIDENTS,
    PhaseMechanicRow, PhaseSubgroupBoons, PlayerMechanicCount, SubgroupBoonSummary, TriageIncident,
    TriageIncidentKind, is_player_status_mechanic, phase_mechanic_counts, phase_subgroup_boons,
    phase_wipe_triage,
};
pub use watcher::{LogWatcher, LogWatcherConfig, WatcherEvent};
