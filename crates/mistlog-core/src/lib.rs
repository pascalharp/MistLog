pub mod constants;

pub(crate) mod arcdps_paths;
pub(crate) mod cache;
pub(crate) mod config;
pub(crate) mod ei_manager;
pub(crate) mod ei_runner;
pub(crate) mod ei_schema;
pub(crate) mod error;
pub(crate) mod log_index;
pub(crate) mod model;
pub(crate) mod normalize;
pub(crate) mod parser;

pub use arcdps_paths::{LogDirSource, ResolvedLogDir, resolve_logs_dir};
pub use cache::{CacheIndexEntry, CacheKey, ReportCache};
pub use config::AppConfig;
pub use ei_manager::{EiManager, EiReleaseInfo, EiRuntimeStatus};
pub use ei_runner::EiRunner;
pub use error::{MistLogError, Result};
pub use log_index::{LogEntry, LogFormat, LogTimestamp, scan_logs_dir};
pub use model::{
    CACHE_SCHEMA_VERSION, CompactReport, CoreBoons, DeathEvent, DeathHit, EncounterMeta,
    EncounterMode, MechanicHit, MechanicSummary, PhaseSummary, PlayerInfo, PlayerPhaseStats,
    Profession, TimelineData,
};
pub use normalize::{parse_and_normalize_file, parse_log_to_compact};
pub use parser::{LogParser, RawJsonOutput};
