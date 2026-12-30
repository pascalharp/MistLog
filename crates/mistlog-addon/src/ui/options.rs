use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use mistlog_core::constants::DOTNET_DOWNLOAD_URL;
use mistlog_core::{AppConfig, EiRuntimeStatus, LogDirSource, open_in_shell};
use nexus::imgui::{TreeNodeFlags, Ui};

use crate::state::{
    EngineCommand, UiSnapshot, dock_summary, is_summary_undocked, send_command, toggle_main,
    undock_summary, with_snapshot_try_read,
};

struct OptionsDraft {
    synced_revision: u64,
    custom_logs_dir: String,
    custom_ei_path: String,
    max_auto_parse_mb: i32,
    max_backlog_parse_count: i32,
    ei_memory_limit_mb: i32,
    cache_max_entries: i32,
    cache_max_mb: i32,
    html_cache_max_mb: i32,
    dirty: bool,
    copied_until: Option<Instant>,
    shell_error: Option<String>,
}

impl OptionsDraft {
    fn new() -> Self {
        Self {
            synced_revision: u64::MAX,
            custom_logs_dir: String::new(),
            custom_ei_path: String::new(),
            max_auto_parse_mb: 25,
            max_backlog_parse_count: 50,
            ei_memory_limit_mb: 2048,
            cache_max_entries: 200,
            cache_max_mb: 100,
            html_cache_max_mb: 500,
            dirty: false,
            copied_until: None,
            shell_error: None,
        }
    }

    fn sync_from(&mut self, cfg: &AppConfig, revision: u64) {
        self.synced_revision = revision;
        self.custom_logs_dir = cfg
            .custom_logs_dir
            .as_ref()
            .map_or_default(|p| p.to_string_lossy().into_owned());
        self.custom_ei_path = cfg
            .custom_ei_path
            .as_ref()
            .map_or_default(|p| p.to_string_lossy().into_owned());
        self.max_auto_parse_mb = u64_to_i32(cfg.max_auto_parse_mb);
        self.max_backlog_parse_count = usize_to_i32(cfg.max_backlog_parse_count);
        self.ei_memory_limit_mb = u64_to_i32(cfg.ei_memory_limit_mb);
        self.cache_max_entries = usize_to_i32(cfg.cache_max_entries);
        self.cache_max_mb = u64_to_i32(cfg.cache_max_mb);
        self.html_cache_max_mb = u64_to_i32(cfg.html_cache_max_mb);
        self.dirty = false;
    }

    fn apply_into(&self, base: &AppConfig) -> AppConfig {
        let mut next = base.clone();
        next.custom_logs_dir = opt_path(&self.custom_logs_dir);
        next.custom_ei_path = opt_path(&self.custom_ei_path);
        next.max_auto_parse_mb = i32_to_u64(self.max_auto_parse_mb);
        next.max_backlog_parse_count = i32_to_usize(self.max_backlog_parse_count);
        next.ei_memory_limit_mb = i32_to_u64(self.ei_memory_limit_mb).max(256);
        next.cache_max_entries = i32_to_usize(self.cache_max_entries);
        next.cache_max_mb = i32_to_u64(self.cache_max_mb);
        next.html_cache_max_mb = i32_to_u64(self.html_cache_max_mb);
        next
    }
}

static DRAFT: Mutex<Option<OptionsDraft>> = Mutex::new(None);

fn opt_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

fn u64_to_i32(v: u64) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

fn usize_to_i32(v: usize) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

fn i32_to_u64(v: i32) -> u64 {
    u64::try_from(v.max(0)).unwrap_or(0)
}

fn i32_to_usize(v: i32) -> usize {
    usize::try_from(v.max(0)).unwrap_or(0)
}

pub fn render_options(ui: &Ui<'_>) {
    let mut draft_guard = DRAFT.lock().unwrap_or_else(PoisonError::into_inner);
    let draft = draft_guard.get_or_insert_with(OptionsDraft::new);

    let rendered = with_snapshot_try_read(|snap| {
        if !draft.dirty && draft.synced_revision != snap.config_revision {
            draft.sync_from(&snap.config, snap.config_revision);
        }

        ui.text(format!("MistLog v{}", env!("CARGO_PKG_VERSION")));
        ui.same_line();
        if snap.watcher_active {
            ui.text_colored([0.45, 0.90, 0.55, 1.0], "| Watcher: Active");
        } else {
            ui.text_disabled("| Watcher: Inactive");
        }
        ui.separator();

        render_paths_section(ui, snap, draft);
        ui.separator();

        render_ei_section(ui, snap, draft);
        ui.separator();

        render_auto_parse_section(ui, &snap.config);
        ui.separator();

        render_display_section(ui, &snap.config);
        ui.separator();

        render_limits_and_cache_section(ui, snap, draft);
        ui.separator();

        if ui.button("Toggle MistLog") {
            toggle_main();
        }
        ui.same_line();
        let dock_label = if is_summary_undocked() {
            "Dock Encounter Summary"
        } else {
            "Undock Encounter Summary"
        };
        if ui.button(dock_label) {
            if is_summary_undocked() {
                dock_summary();
            } else {
                undock_summary();
            }
        }
    });

    if rendered.is_none() {
        ui.text_disabled("Initializing...");
    }
}

fn render_paths_section(ui: &Ui<'_>, snap: &UiSnapshot, draft: &mut OptionsDraft) {
    ui.text("ArcDPS Logs & Paths");

    match &snap.resolved_logs_dir {
        Some(resolved) => {
            let source = match resolved.source {
                LogDirSource::CustomConfig => "custom config",
                LogDirSource::ArcDpsIni => "arcdps.ini",
                LogDirSource::DefaultDocuments => "default Documents",
            };
            ui.text_wrapped(format!(
                "Active Logs ({source}): {}",
                resolved.path.display()
            ));
        }
        None => {
            ui.text_disabled("Active Logs: unresolved");
        }
    }

    if let Some(err) = &snap.logs_error {
        ui.text_colored([1.0, 0.45, 0.45, 1.0], err);
    }

    if ui.button("Rescan Logs") {
        send_command(EngineCommand::RescanArchive);
    }

    let _width = ui.push_item_width(-180.0);
    if ui
        .input_text("Custom Logs Dir", &mut draft.custom_logs_dir)
        .hint("Empty = auto-detect via arcdps.ini / Documents")
        .build()
    {
        draft.dirty = true;
    }
    if ui
        .input_text("Custom GW2EICLI Path", &mut draft.custom_ei_path)
        .hint("Empty = managed <addon_dir>/ei/")
        .build()
    {
        draft.dirty = true;
    }
}

fn render_ei_section(ui: &Ui<'_>, snap: &UiSnapshot, draft: &mut OptionsDraft) {
    ui.text("Elite Insights (GW2EICLI)");

    match &snap.ei_status {
        None => ui.text_disabled("Status: checking..."),
        Some(EiRuntimeStatus::Ready { version, .. }) => {
            let label = version.as_deref().unwrap_or("unknown version");
            ui.text_colored([0.45, 0.90, 0.55, 1.0], format!("Status: Ready ({label})"));
        }
        Some(EiRuntimeStatus::NotInstalled) => {
            ui.text_colored([0.95, 0.80, 0.35, 1.0], "Status: Not installed");
        }
        Some(EiRuntimeStatus::DotNetMissing { details, .. }) => {
            ui.text_colored([1.0, 0.45, 0.45, 1.0], "Status: .NET 10 runtime missing");
            if ui.collapsing_header("Details##dotnet_details", TreeNodeFlags::empty()) {
                ui.text_wrapped(details);
            }
        }
        Some(EiRuntimeStatus::LaunchFailed { details }) => {
            ui.text_colored([1.0, 0.45, 0.45, 1.0], "Status: Launch failed");
            if ui.collapsing_header("Details##launch_details", TreeNodeFlags::empty()) {
                ui.text_wrapped(details);
            }
        }
    }

    if snap.ei_update_available
        && let Some(release) = &snap.ei_latest_release
    {
        ui.text_colored(
            [0.95, 0.80, 0.35, 1.0],
            format!("Update available: {}", release.tag_name),
        );
    }

    if snap.ei_install_in_progress {
        ui.text_disabled("Installing / updating GW2EICLI...");
    } else {
        let mut need_same_line = false;
        if matches!(snap.ei_status, Some(EiRuntimeStatus::NotInstalled)) {
            if ui.button("Install GW2EICLI") {
                send_command(EngineCommand::InstallOrUpdateEi);
            }
            need_same_line = true;
        } else if snap.ei_update_available
            && let Some(release) = &snap.ei_latest_release
        {
            if ui.button(format!("Update to {}", release.tag_name)) {
                send_command(EngineCommand::InstallOrUpdateEi);
            }
            need_same_line = true;
        }

        if need_same_line {
            ui.same_line();
        }
        if ui.button("Check for Updates") {
            send_command(EngineCommand::CheckEiUpdates);
        }
        ui.same_line();
        if ui.button("Re-check") {
            send_command(EngineCommand::ProbeEiHealth);
        }
    }

    if let Some(msg) = &snap.ei_action_message {
        ui.text_wrapped(msg);
    }

    if let Some(EiRuntimeStatus::DotNetMissing { install_hint, .. }) = &snap.ei_status {
        ui.text_wrapped(install_hint);
        if ui.button("Open .NET Download") {
            match open_in_shell(DOTNET_DOWNLOAD_URL) {
                Ok(()) => draft.shell_error = None,
                Err(err) => draft.shell_error = Some(err.to_string()),
            }
        }
        ui.same_line();
        if ui.button("Copy Link") {
            ui.set_clipboard_text(DOTNET_DOWNLOAD_URL);
            draft.copied_until = Some(Instant::now() + Duration::from_secs(2));
        }
        if draft
            .copied_until
            .is_some_and(|until| Instant::now() < until)
        {
            ui.same_line();
            ui.text_colored([0.45, 0.90, 0.55, 1.0], "Copied!");
        }
        if let Some(err) = &draft.shell_error {
            ui.text_colored([1.0, 0.45, 0.45, 1.0], err);
        }
    }
}

fn render_auto_parse_section(ui: &Ui<'_>, cfg: &AppConfig) {
    ui.text("Auto-Parse & Generation (saves immediately)");
    ui.text_disabled("Indexing is always on so every pull appears in MistLog.");

    let mut next = cfg.clone();
    let mut changed = false;

    changed |= ui.checkbox(
        "Auto-parse when clicking an unparsed log",
        &mut next.parse_on_select,
    );
    changed |= ui.checkbox(
        "Auto-parse new logs (fast summary)",
        &mut next.auto_parse_new_logs,
    );
    changed |= ui.checkbox(
        "Background-parse unparsed logs when idle",
        &mut next.auto_parse_backlog,
    );
    changed |= ui.checkbox("Auto-generate offline HTML", &mut next.auto_generate_html);
    changed |= ui.checkbox(
        "Open link automatically after generating or uploading",
        &mut next.open_after_generate,
    );

    ui.text_disabled("Auto-parse categories:");
    let cats = &mut next.auto_parse_categories;
    let mut raids_and_strikes = cats.raids || cats.strikes;
    if ui.checkbox("Raids", &mut raids_and_strikes) {
        cats.raids = raids_and_strikes;
        cats.strikes = raids_and_strikes;
        changed = true;
    }
    ui.same_line();
    changed |= ui.checkbox("Fractals", &mut cats.fractals);
    ui.same_line();
    changed |= ui.checkbox("Convergences", &mut cats.convergences);

    changed |= ui.checkbox("Golems", &mut cats.golems);
    ui.same_line();
    changed |= ui.checkbox("WvW", &mut cats.wvw);
    ui.same_line();
    changed |= ui.checkbox("Other", &mut cats.other);

    if changed {
        send_command(EngineCommand::ApplyConfig(next));
    }
}

fn render_display_section(ui: &Ui<'_>, cfg: &AppConfig) {
    ui.text("Display (saves immediately)");

    let mut next = cfg.clone();
    if ui.checkbox("Show DPS background bars in table", &mut next.show_dps_bars) {
        send_command(EngineCommand::ApplyConfig(next));
    }
}

fn render_limits_and_cache_section(ui: &Ui<'_>, snap: &UiSnapshot, draft: &mut OptionsDraft) {
    ui.text("HTML & Cache Limits");

    let mut immediate = snap.config.clone();
    let mut imm_changed = false;
    imm_changed |= ui.checkbox(
        "Parse Combat Replay in local HTML",
        &mut immediate.parse_combat_replay_html,
    );
    imm_changed |= ui.checkbox(
        "Share external HTML scripts (smaller files)",
        &mut immediate.html_external_scripts,
    );
    if imm_changed {
        send_command(EngineCommand::ApplyConfig(immediate));
    }

    let _width = ui.push_item_width(140.0);
    if ui
        .input_int(
            "Max auto-parse MB (0 = unlimited)",
            &mut draft.max_auto_parse_mb,
        )
        .build()
    {
        draft.max_auto_parse_mb = draft.max_auto_parse_mb.max(0);
        draft.dirty = true;
    }
    if ui
        .input_int(
            "Max backlog logs per scan (0 = unlimited)",
            &mut draft.max_backlog_parse_count,
        )
        .build()
    {
        draft.max_backlog_parse_count = draft.max_backlog_parse_count.max(0);
        draft.dirty = true;
    }
    if ui
        .input_int("EI memory limit (MB)", &mut draft.ei_memory_limit_mb)
        .build()
    {
        draft.ei_memory_limit_mb = draft.ei_memory_limit_mb.max(256);
        draft.dirty = true;
    }
    if ui
        .input_int("Report cache max entries", &mut draft.cache_max_entries)
        .build()
    {
        draft.cache_max_entries = draft.cache_max_entries.max(0);
        draft.dirty = true;
    }
    if ui
        .input_int(
            "Report cache max MB (0 = unlimited)",
            &mut draft.cache_max_mb,
        )
        .build()
    {
        draft.cache_max_mb = draft.cache_max_mb.max(0);
        draft.dirty = true;
    }
    if ui
        .input_int(
            "HTML cache max MB (0 = unlimited)",
            &mut draft.html_cache_max_mb,
        )
        .build()
    {
        draft.html_cache_max_mb = draft.html_cache_max_mb.max(0);
        draft.dirty = true;
    }

    if draft.dirty {
        if ui.button("Apply Changes") {
            let applied = draft.apply_into(&snap.config);
            send_command(EngineCommand::ApplyConfig(applied));
            draft.dirty = false;
        }
        ui.same_line();
        if ui.button("Reset Draft") {
            draft.sync_from(&snap.config, snap.config_revision);
        }
    }

    let html_mb = snap.html_cache_bytes as f64 / (1024.0 * 1024.0);
    ui.text_disabled(format!(
        "Cached Reports: {} | Cached HTML: {} ({html_mb:.1} MB)",
        snap.report_cache_count, snap.html_cache_count
    ));
    if ui.button("Clear Report Cache") {
        send_command(EngineCommand::ClearReportCache);
    }
    ui.same_line();
    if ui.button("Clear HTML Cache") {
        send_command(EngineCommand::ClearHtmlCache);
    }
}
