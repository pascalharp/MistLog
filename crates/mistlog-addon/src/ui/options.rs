use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use mistlog_core::constants::{DOTNET_DOWNLOAD_URL, EI_RELEASES_URL};
use mistlog_core::{
    AppConfig, DotNetActiveSource, DotNetInstallMode, DotNetRuntimeStatus, EiInstallMode,
    EiRuntimeStatus, LogDirSource, open_in_shell,
};
use nexus::imgui::{TableColumnFlags, TableColumnSetup, TableFlags, TreeNodeFlags, Ui};

use crate::state::{
    EngineCommand, UiSnapshot, dock_summary, is_main_open, is_summary_undocked, send_command,
    toggle_main, undock_summary, with_snapshot_try_read,
};
use crate::ui::widgets::{
    COLOR_KILL, COLOR_TEXT_MUTED, COLOR_WIPE, align_right_on_same_line, danger_button,
    disabled_button_with_tooltip, help_marker, section_header, status_dot,
};

const COLOR_WARN: [f32; 4] = [0.95, 0.80, 0.35, 1.0];

#[allow(clippy::struct_excessive_bools)]
struct OptionsInputState {
    synced_revision: u64,
    custom_logs_dir: String,
    custom_dotnet_root: String,
    custom_ei_path: String,
    max_auto_parse_mb: i32,
    max_backlog_parse_count: i32,
    ei_memory_limit_mb: i32,
    cache_max_entries: i32,
    cache_max_mb: i32,
    html_cache_max_mb: i32,
    dps_report_user_token: String,
    show_dps_token: bool,
    token_copied_until: Option<Instant>,
    confirm_clear_reports: bool,
    confirm_clear_html: bool,
    confirm_remove_dotnet: bool,
    copied_until: Option<Instant>,
    shell_error: Option<String>,
}

impl OptionsInputState {
    fn new() -> Self {
        Self {
            synced_revision: u64::MAX,
            custom_logs_dir: String::new(),
            custom_dotnet_root: String::new(),
            custom_ei_path: String::new(),
            max_auto_parse_mb: 25,
            max_backlog_parse_count: 50,
            ei_memory_limit_mb: 2048,
            cache_max_entries: 200,
            cache_max_mb: 100,
            html_cache_max_mb: 500,
            dps_report_user_token: String::new(),
            show_dps_token: false,
            token_copied_until: None,
            confirm_clear_reports: false,
            confirm_clear_html: false,
            confirm_remove_dotnet: false,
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
        self.custom_dotnet_root = cfg
            .custom_dotnet_root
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
        self.dps_report_user_token = cfg.dps_report_user_token.clone().unwrap_or_default();
    }
}

static INPUT_STATE: Mutex<Option<OptionsInputState>> = Mutex::new(None);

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

fn auto_save_int(
    ui: &Ui<'_>,
    id: &str,
    width: f32,
    value: &mut i32,
    step: i32,
    step_fast: i32,
    min_val: i32,
) -> bool {
    let _w = ui.push_item_width(width);
    let edited = ui
        .input_int(id, value)
        .step(step)
        .step_fast(step_fast)
        .build();
    *value = (*value).max(min_val);
    ui.is_item_deactivated_after_edit() || (edited && !ui.is_item_active())
}

fn send_if_changed(current: &AppConfig, next: AppConfig) {
    if &next != current {
        send_command(EngineCommand::ApplyConfig(next));
    }
}

pub fn render_options_panel(ui: &Ui<'_>, show_window_shortcuts: bool) {
    let scope_id = if show_window_shortcuts {
        "nexus_opts"
    } else {
        "standalone_opts"
    };
    let _id = ui.push_id(scope_id);

    let mut guard = INPUT_STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let state = guard.get_or_insert_with(OptionsInputState::new);

    let rendered = with_snapshot_try_read(|snap| {
        if !ui.is_any_item_active() && state.synced_revision != snap.config_revision {
            state.sync_from(&snap.config, snap.config_revision);
        }

        render_header_bar(ui, snap, show_window_shortcuts);
        if let Some(err) = &snap.config_error {
            ui.text_colored(COLOR_WIPE, err);
        }
        ui.separator();

        render_status_and_folders(ui, snap);
        ui.separator();

        render_runtime_and_parser_section(ui, snap, state);
        ui.separator();

        render_auto_parse_section(ui, &snap.config, state);
        ui.separator();

        render_display_and_html_section(ui, &snap.config);
        ui.separator();

        render_uploads_section(ui, snap, state);
        ui.separator();

        render_storage_and_cache_section(ui, snap, state);
        ui.separator();

        render_advanced_section(ui, &snap.config, state);
    });

    if rendered.is_none() {
        ui.text_disabled("Initializing...");
    }
}

fn render_header_bar(ui: &Ui<'_>, snap: &UiSnapshot, show_window_shortcuts: bool) {
    ui.text(format!("MistLog v{}", env!("CARGO_PKG_VERSION")));

    ui.same_line_with_spacing(0.0, 12.0);
    if snap.watcher_active {
        status_dot(ui, COLOR_KILL);
        ui.same_line_with_spacing(0.0, 2.0);
        ui.text_colored(COLOR_KILL, "Watching Logs");
    } else {
        status_dot(ui, COLOR_TEXT_MUTED);
        ui.same_line_with_spacing(0.0, 2.0);
        ui.text_disabled("Watcher Inactive");
    }

    ui.same_line_with_spacing(0.0, 12.0);
    let (ei_dot, ei_label) = match (&snap.dotnet_status, &snap.ei_status) {
        (_, None) => (COLOR_TEXT_MUTED, "Checking Parser...".to_owned()),
        (
            Some(DotNetRuntimeStatus::Ready {
                version: dn_ver, ..
            }),
            Some(EiRuntimeStatus::Ready {
                version: ei_ver, ..
            }),
        ) => {
            let ei_v = ei_ver.as_deref().unwrap_or("unknown");
            let dn_v = dn_ver.as_deref().unwrap_or("10.x");
            (
                COLOR_KILL,
                format!("Parser Ready (EI {ei_v} | .NET {dn_v})"),
            )
        }
        (_, Some(EiRuntimeStatus::Ready { version, .. })) => {
            let ver = version.as_deref().unwrap_or("unknown");
            (COLOR_KILL, format!("Elite Insights Ready ({ver})"))
        }
        (Some(DotNetRuntimeStatus::Missing { .. }), _)
        | (_, Some(EiRuntimeStatus::DotNetMissing { .. })) => {
            (COLOR_WIPE, ".NET 10 Missing".to_owned())
        }
        (_, Some(EiRuntimeStatus::NotInstalled)) => {
            (COLOR_WARN, "Elite Insights Not Installed".to_owned())
        }
        (_, Some(EiRuntimeStatus::LaunchFailed { .. })) => {
            (COLOR_WIPE, "Elite Insights Error".to_owned())
        }
    };
    status_dot(ui, ei_dot);
    ui.same_line_with_spacing(0.0, 2.0);
    ui.text_colored(ei_dot, &ei_label);

    if !show_window_shortcuts {
        return;
    }

    let toggle_label = if is_main_open() {
        "Close MistLog"
    } else {
        "Open MistLog"
    };
    let dock_label = if is_summary_undocked() {
        "Dock Summary"
    } else {
        "Undock Summary"
    };
    let group_w = ui.calc_text_size(toggle_label)[0] + ui.calc_text_size(dock_label)[0] + 36.0;
    align_right_on_same_line(ui, group_w, 8.0);

    if ui.button(toggle_label) {
        toggle_main();
    }
    ui.same_line_with_spacing(0.0, 6.0);
    if ui.button(dock_label) {
        if is_summary_undocked() {
            dock_summary();
        } else {
            undock_summary();
        }
    }
}

fn render_status_and_folders(ui: &Ui<'_>, snap: &UiSnapshot) {
    section_header(ui, "STATUS & FOLDERS");

    if let Some(_table) = ui.begin_table_with_flags("##status_table", 2, TableFlags::empty()) {
        ui.table_setup_column_with(TableColumnSetup {
            name: "Label",
            flags: TableColumnFlags::WIDTH_FIXED,
            init_width_or_weight: 140.0,
            ..TableColumnSetup::new("Label")
        });
        ui.table_setup_column_with(TableColumnSetup {
            name: "Value",
            flags: TableColumnFlags::WIDTH_STRETCH,
            init_width_or_weight: 1.0,
            ..TableColumnSetup::new("Value")
        });

        ui.table_next_row();
        ui.table_next_column();
        ui.text_colored(COLOR_TEXT_MUTED, "Combat Logs");

        ui.table_next_column();
        match &snap.resolved_logs_dir {
            Some(resolved) => {
                let source = match resolved.source {
                    LogDirSource::CustomConfig => "Custom",
                    LogDirSource::ArcDpsIni => "arcdps.ini",
                    LogDirSource::DefaultDocuments => "Auto-detected",
                };
                ui.text_wrapped(format!("{} ({source})", resolved.path.display()));
            }
            None => ui.text_disabled("Folder not found"),
        }
        if let Some(err) = &snap.logs_error {
            ui.text_colored(COLOR_WIPE, err);
        }
        if ui.button("Rescan Folder") {
            send_command(EngineCommand::RescanArchive);
        }
    }
}

fn render_runtime_and_parser_section(
    ui: &Ui<'_>,
    snap: &UiSnapshot,
    state: &mut OptionsInputState,
) {
    section_header(ui, "RUNTIME & PARSER");

    render_dotnet_settings(ui, snap, state);
    ui.dummy([0.0, 6.0]);
    render_ei_settings(ui, snap, state);
}

fn render_confirm_remove_button(ui: &Ui<'_>, tag: &str, confirming: &mut bool) -> bool {
    if *confirming {
        if danger_button(ui, &format!("Confirm Remove##{tag}")) {
            *confirming = false;
            return true;
        }
        ui.same_line_with_spacing(0.0, 4.0);
        if ui.button(format!("Cancel##{tag}")) {
            *confirming = false;
        }
    } else if ui.button(format!("Remove##{tag}")) {
        *confirming = true;
    }
    false
}

fn render_action_message(ui: &Ui<'_>, msg: &str) {
    let color = if msg.starts_with("Verified:")
        || msg.starts_with("Up to date")
        || msg.starts_with("Installed")
    {
        COLOR_KILL
    } else if msg.starts_with("Not ready")
        || msg.starts_with("Launch failed")
        || msg.starts_with("Install failed")
        || msg.starts_with("Update check failed")
        || msg.starts_with("Failed")
    {
        COLOR_WIPE
    } else {
        COLOR_TEXT_MUTED
    };
    ui.text_colored(color, msg);
}

#[allow(clippy::too_many_lines)]
fn render_dotnet_settings(ui: &Ui<'_>, snap: &UiSnapshot, state: &mut OptionsInputState) {
    let cfg = &snap.config;
    let (dot_color, status_text) = match &snap.dotnet_status {
        None => (COLOR_TEXT_MUTED, "Checking...".to_owned()),
        Some(DotNetRuntimeStatus::Ready {
            source, version, ..
        }) => {
            let ver = version.as_deref().unwrap_or("10.x");
            let mode = match source {
                DotNetActiveSource::Managed => "Managed",
                DotNetActiveSource::ManualSystem => "Manual (System)",
                DotNetActiveSource::ManualCustom => "Manual (Custom)",
            };
            (COLOR_KILL, format!("Ready - {mode} v{ver}"))
        }
        Some(DotNetRuntimeStatus::Missing { source, .. }) => {
            let mode = match source {
                DotNetActiveSource::Managed => "Managed",
                DotNetActiveSource::ManualSystem => "Manual (System)",
                DotNetActiveSource::ManualCustom => "Manual (Custom)",
            };
            (COLOR_WIPE, format!("Missing - {mode}"))
        }
    };

    ui.text(".NET 10 Runtime");
    ui.same_line_with_spacing(0.0, 10.0);
    status_dot(ui, dot_color);
    ui.same_line_with_spacing(0.0, 2.0);
    ui.text_colored(dot_color, &status_text);
    if snap.dotnet_update_available
        && let Some(rel) = &snap.dotnet_latest_release
    {
        ui.same_line_with_spacing(0.0, 10.0);
        ui.text_colored(COLOR_WARN, format!("Update available: {}", rel.version));
    }

    ui.indent_by(12.0);
    let mut mode = cfg.dotnet_mode;
    if ui.radio_button(
        "Managed by MistLog##dotnet_managed",
        &mut mode,
        DotNetInstallMode::Managed,
    ) && mode != cfg.dotnet_mode
    {
        let mut next = cfg.clone();
        next.dotnet_mode = mode;
        send_if_changed(cfg, next);
    }

    if cfg.dotnet_mode == DotNetInstallMode::Managed {
        ui.indent_by(20.0);
        if snap.dotnet_install_in_progress {
            ui.text_disabled("Installing / updating .NET 10 runtime...");
        } else {
            let mut need_same_line = false;
            if !snap.dotnet_managed_installed {
                if ui.button("Install .NET 10##opts_dotnet_install") {
                    send_command(EngineCommand::InstallOrUpdateDotNet);
                }
                need_same_line = true;
            } else if snap.dotnet_update_available
                && let Some(rel) = &snap.dotnet_latest_release
            {
                if ui.button(format!("Update to {}##opts_dotnet_update", rel.version)) {
                    send_command(EngineCommand::InstallOrUpdateDotNet);
                }
                need_same_line = true;
            }
            if need_same_line {
                ui.same_line_with_spacing(0.0, 6.0);
            }
            if ui.button("Check for Updates##opts_dotnet_check") {
                send_command(EngineCommand::CheckDotNetUpdates);
            }
            ui.same_line_with_spacing(0.0, 6.0);
            if snap.dotnet_verifying {
                disabled_button_with_tooltip(ui, "Verifying...", "Probing .NET 10 runtime");
            } else if ui.button("Verify##opts_dotnet_verify") {
                send_command(EngineCommand::VerifyDotNet);
            }
        }
        if let Some(msg) = &snap.dotnet_action_message {
            render_action_message(ui, msg);
        }
        ui.unindent_by(20.0);
    }

    let mut mode = cfg.dotnet_mode;
    if ui.radio_button(
        "Manual (System / Custom Folder)##dotnet_manual",
        &mut mode,
        DotNetInstallMode::Manual,
    ) && mode != cfg.dotnet_mode
    {
        let mut next = cfg.clone();
        next.dotnet_mode = mode;
        send_if_changed(cfg, next);
    }

    if cfg.dotnet_mode == DotNetInstallMode::Manual {
        ui.indent_by(20.0);
        ui.text_colored(COLOR_TEXT_MUTED, "Custom Folder");
        ui.same_line_with_spacing(0.0, 8.0);
        let input_w = (ui.content_region_avail()[0] - 140.0).clamp(150.0, 340.0);
        let _w = ui.push_item_width(input_w);
        let _ = ui
            .input_text("##custom_dotnet_root", &mut state.custom_dotnet_root)
            .hint("Leave blank to auto-detect system .NET 10")
            .build();
        let committed = ui.is_item_deactivated_after_edit();
        ui.same_line_with_spacing(0.0, 6.0);
        let clear_clicked = if state.custom_dotnet_root.trim().is_empty() {
            disabled_button_with_tooltip(ui, "Clear", "Already using system auto-detection");
            false
        } else {
            ui.button("Clear##clear_dotnet_root")
        };
        ui.same_line_with_spacing(0.0, 6.0);
        if snap.dotnet_verifying {
            disabled_button_with_tooltip(ui, "Verifying...", "Probing .NET 10 runtime");
        } else if ui.button("Verify##opts_dotnet_manual_verify") {
            send_command(EngineCommand::VerifyDotNet);
        }
        if clear_clicked {
            state.custom_dotnet_root.clear();
            let mut next = cfg.clone();
            next.custom_dotnet_root = None;
            send_if_changed(cfg, next);
        } else if committed {
            let mut next = cfg.clone();
            next.custom_dotnet_root = opt_path(&state.custom_dotnet_root);
            send_if_changed(cfg, next);
        }

        if matches!(
            snap.dotnet_status,
            Some(DotNetRuntimeStatus::Missing { .. })
        ) {
            if ui.button("Open .NET Download##opts_dotnet_dl") {
                match open_in_shell(DOTNET_DOWNLOAD_URL) {
                    Ok(()) => state.shell_error = None,
                    Err(err) => state.shell_error = Some(err.to_string()),
                }
            }
            ui.same_line_with_spacing(0.0, 6.0);
            if ui.button("Copy Link##opts_dotnet_copy") {
                ui.set_clipboard_text(DOTNET_DOWNLOAD_URL);
                state.copied_until = Some(Instant::now() + Duration::from_secs(2));
            }
            if state
                .copied_until
                .is_some_and(|until| Instant::now() < until)
            {
                ui.same_line_with_spacing(0.0, 6.0);
                ui.text_colored(COLOR_KILL, "Copied!");
            }
        }

        if snap.dotnet_managed_installed {
            let ver = snap.dotnet_managed_version.as_deref().unwrap_or("unknown");
            ui.text_colored(COLOR_TEXT_MUTED, format!("Managed copy on disk (v{ver})"));
            ui.same_line_with_spacing(0.0, 8.0);
            if render_confirm_remove_button(
                ui,
                "remove_dotnet_disk",
                &mut state.confirm_remove_dotnet,
            ) {
                send_command(EngineCommand::RemoveManagedDotNet);
            }
        }

        if let Some(msg) = &snap.dotnet_action_message {
            render_action_message(ui, msg);
        }
        ui.unindent_by(20.0);
    }

    if let Some(err) = &state.shell_error {
        ui.text_colored(COLOR_WIPE, err);
    }
    ui.unindent_by(12.0);
}

#[allow(clippy::too_many_lines)]
fn render_ei_settings(ui: &Ui<'_>, snap: &UiSnapshot, state: &mut OptionsInputState) {
    let cfg = &snap.config;
    let mode_label = match cfg.ei_mode {
        EiInstallMode::Managed => "Managed",
        EiInstallMode::Manual => "Manual",
    };
    let (dot_color, status_text) = match &snap.ei_status {
        None => (COLOR_TEXT_MUTED, "Checking...".to_owned()),
        Some(EiRuntimeStatus::Ready {
            version, source, ..
        }) => {
            let ver = version.as_deref().unwrap_or("unknown");
            let src = match source {
                EiInstallMode::Managed => "Managed",
                EiInstallMode::Manual => "Manual",
            };
            (COLOR_KILL, format!("Ready - {src} ({ver})"))
        }
        Some(EiRuntimeStatus::NotInstalled) => {
            (COLOR_WARN, format!("Not installed - {mode_label}"))
        }
        Some(EiRuntimeStatus::DotNetMissing { .. }) => {
            (COLOR_WIPE, format!(".NET 10 missing - {mode_label}"))
        }
        Some(EiRuntimeStatus::LaunchFailed { .. }) => {
            (COLOR_WIPE, format!("Launch failed - {mode_label}"))
        }
    };

    ui.text("Elite Insights (GW2EICLI)");
    ui.same_line_with_spacing(0.0, 10.0);
    status_dot(ui, dot_color);
    ui.same_line_with_spacing(0.0, 2.0);
    ui.text_colored(dot_color, &status_text);
    if snap.ei_update_available
        && let Some(release) = &snap.ei_latest_release
    {
        ui.same_line_with_spacing(0.0, 10.0);
        ui.text_colored(
            COLOR_WARN,
            format!("Update available: {}", release.tag_name),
        );
    }

    ui.indent_by(12.0);
    let mut mode = cfg.ei_mode;
    if ui.radio_button(
        "Managed by MistLog (Recommended)##ei_managed",
        &mut mode,
        EiInstallMode::Managed,
    ) && mode != cfg.ei_mode
    {
        let mut next = cfg.clone();
        next.ei_mode = mode;
        send_if_changed(cfg, next);
    }

    if cfg.ei_mode == EiInstallMode::Managed {
        ui.indent_by(20.0);
        if snap.ei_install_in_progress {
            ui.text_disabled("Installing / updating Elite Insights...");
        } else {
            let mut need_same_line = false;
            if !snap.ei_managed_installed {
                if ui.button("Install Elite Insights##opts_ei_install") {
                    send_command(EngineCommand::InstallOrUpdateEi);
                }
                need_same_line = true;
            } else if snap.ei_update_available
                && let Some(release) = &snap.ei_latest_release
            {
                if ui.button(format!("Update to {}##opts_ei_update", release.tag_name)) {
                    send_command(EngineCommand::InstallOrUpdateEi);
                }
                need_same_line = true;
            }
            if need_same_line {
                ui.same_line_with_spacing(0.0, 6.0);
            }
            if ui.button("Check for Updates##opts_ei_check") {
                send_command(EngineCommand::CheckEiUpdates);
            }
            ui.same_line_with_spacing(0.0, 6.0);
            if snap.ei_verifying {
                disabled_button_with_tooltip(ui, "Verifying...", "Probing Elite Insights");
            } else if ui.button("Verify##opts_ei_verify") {
                send_command(EngineCommand::VerifyEi);
            }
        }
        if let Some(msg) = &snap.ei_action_message {
            render_action_message(ui, msg);
        }
        ui.unindent_by(20.0);
    }

    let mut mode = cfg.ei_mode;
    if ui.radio_button(
        "Manual (Custom GW2EICLI.exe)##ei_manual",
        &mut mode,
        EiInstallMode::Manual,
    ) && mode != cfg.ei_mode
    {
        let mut next = cfg.clone();
        next.ei_mode = mode;
        send_if_changed(cfg, next);
    }

    if cfg.ei_mode == EiInstallMode::Manual {
        ui.indent_by(20.0);
        ui.text_colored(COLOR_TEXT_MUTED, "Executable");
        ui.same_line_with_spacing(0.0, 8.0);
        let input_w = (ui.content_region_avail()[0] - 240.0).clamp(150.0, 340.0);
        let _w = ui.push_item_width(input_w);
        let _ = ui
            .input_text("##custom_ei_path", &mut state.custom_ei_path)
            .hint("C:\\path\\to\\GuildWars2EliteInsights-CLI.exe")
            .build();
        let committed = ui.is_item_deactivated_after_edit();
        ui.same_line_with_spacing(0.0, 6.0);
        let clear_clicked = if state.custom_ei_path.trim().is_empty() {
            disabled_button_with_tooltip(ui, "Clear", "No path configured");
            false
        } else {
            ui.button("Clear##clear_ei_path")
        };
        ui.same_line_with_spacing(0.0, 6.0);
        if snap.ei_verifying {
            disabled_button_with_tooltip(ui, "Verifying...", "Probing Elite Insights");
        } else if ui.button("Verify##opts_ei_manual_verify") {
            send_command(EngineCommand::VerifyEi);
        }
        ui.same_line_with_spacing(0.0, 6.0);
        if ui.button("Open Releases##opts_ei_releases") {
            match open_in_shell(EI_RELEASES_URL) {
                Ok(()) => state.shell_error = None,
                Err(err) => state.shell_error = Some(err.to_string()),
            }
        }
        if clear_clicked {
            state.custom_ei_path.clear();
            let mut next = cfg.clone();
            next.custom_ei_path = None;
            send_if_changed(cfg, next);
        } else if committed {
            let mut next = cfg.clone();
            next.custom_ei_path = opt_path(&state.custom_ei_path);
            send_if_changed(cfg, next);
        }

        if let Some(msg) = &snap.ei_action_message {
            render_action_message(ui, msg);
        }
        ui.unindent_by(20.0);
    }

    match &snap.ei_status {
        Some(EiRuntimeStatus::DotNetMissing { details, .. })
            if ui.collapsing_header("Details##dotnet_details", TreeNodeFlags::empty()) =>
        {
            ui.text_wrapped(details);
        }
        Some(EiRuntimeStatus::LaunchFailed { details })
            if ui.collapsing_header("Details##launch_details", TreeNodeFlags::empty()) =>
        {
            ui.text_wrapped(details);
        }
        _ => {}
    }
    ui.unindent_by(12.0);
}

fn render_auto_parse_section(ui: &Ui<'_>, cfg: &AppConfig, state: &mut OptionsInputState) {
    section_header(ui, "AUTOMATIC PARSING");
    ui.text_disabled(
        "All pulls appear in your log list instantly. Parsing adds full DPS, boon, and mechanic breakdowns.",
    );

    let mut next = cfg.clone();
    let mut changed = ui.checkbox(
        "Parse new pulls automatically after each fight",
        &mut next.auto_parse_new_logs,
    );

    changed |= ui.checkbox(
        "Parse older logs automatically when clicked",
        &mut next.parse_on_select,
    );

    changed |= ui.checkbox(
        "Parse unparsed backlog while idle",
        &mut next.auto_parse_backlog,
    );
    ui.same_line_with_spacing(0.0, 16.0);
    ui.text_colored(COLOR_TEXT_MUTED, "Max per scan:");
    ui.same_line_with_spacing(0.0, 6.0);
    if auto_save_int(
        ui,
        "##max_backlog_count",
        105.0,
        &mut state.max_backlog_parse_count,
        25,
        50,
        0,
    ) {
        next.max_backlog_parse_count = i32_to_usize(state.max_backlog_parse_count);
        changed = true;
    }
    help_marker(
        ui,
        "Maximum unparsed logs processed in the background per scan. Set to 0 for no limit.",
    );

    let filters_active = next.auto_parse_new_logs
        || next.auto_parse_backlog
        || next.auto_upload_dps_report
        || next.auto_upload_wingman;
    ui.indent_by(20.0);
    if filters_active {
        ui.text_colored(
            COLOR_TEXT_MUTED,
            "Encounter & size filters (auto-parse & auto-upload):",
        );
    } else {
        ui.text_disabled("Encounter & size filters (auto-parse & auto-upload):");
    }

    let cats = &mut next.auto_parse_categories;
    let mut raids_and_strikes = cats.raids || cats.strikes;
    if ui.checkbox("Raids & Strikes", &mut raids_and_strikes) {
        cats.raids = raids_and_strikes;
        cats.strikes = raids_and_strikes;
        changed = true;
    }
    ui.same_line_with_spacing(0.0, 8.0);
    changed |= ui.checkbox("Fractals", &mut cats.fractals);
    ui.same_line_with_spacing(0.0, 8.0);
    changed |= ui.checkbox("Convergences", &mut cats.convergences);
    ui.same_line_with_spacing(0.0, 8.0);
    changed |= ui.checkbox("Golems", &mut cats.golems);
    ui.same_line_with_spacing(0.0, 8.0);
    changed |= ui.checkbox("WvW", &mut cats.wvw);
    ui.same_line_with_spacing(0.0, 8.0);
    changed |= ui.checkbox("Other", &mut cats.other);

    ui.text_colored(COLOR_TEXT_MUTED, "Skip logs larger than:");
    ui.same_line_with_spacing(0.0, 8.0);
    if auto_save_int(
        ui,
        "##max_auto_parse_mb",
        105.0,
        &mut state.max_auto_parse_mb,
        5,
        25,
        0,
    ) {
        next.max_auto_parse_mb = i32_to_u64(state.max_auto_parse_mb);
        changed = true;
    }
    ui.same_line_with_spacing(0.0, 6.0);
    ui.text("MB");
    help_marker(ui, "Set to 0 for no limit");
    ui.unindent_by(20.0);

    if changed {
        send_if_changed(cfg, next);
    }
}

fn render_display_and_html_section(ui: &Ui<'_>, cfg: &AppConfig) {
    section_header(ui, "DISPLAY & HTML REPORTS");

    let mut next = cfg.clone();
    let mut changed = ui.checkbox(
        "Show DPS bars behind numbers in squad tables",
        &mut next.show_dps_bars,
    );
    changed |= ui.checkbox(
        "Show account names instead of character names",
        &mut next.show_account_names,
    );
    changed |= ui.checkbox(
        "Open generated HTML and uploaded links in browser automatically",
        &mut next.open_after_generate,
    );
    changed |= ui.checkbox(
        "Include Combat Replay map in local HTML reports",
        &mut next.parse_combat_replay_html,
    );
    help_marker(
        ui,
        "Adds 2D arena replay; slower to generate and larger files",
    );
    changed |= ui.checkbox(
        "Automatically generate a local HTML report for every new pull",
        &mut next.auto_generate_html,
    );

    if changed {
        send_if_changed(cfg, next);
    }
}

fn render_uploads_section(ui: &Ui<'_>, snap: &UiSnapshot, state: &mut OptionsInputState) {
    section_header(ui, "UPLOADS");

    let cfg = &snap.config;
    let mut next = cfg.clone();
    ui.text_colored(
        COLOR_TEXT_MUTED,
        "dps.report (uploads raw log directly; works without local Elite Insights)",
    );
    ui.indent_by(12.0);
    let mut changed = ui.checkbox(
        "Automatically upload new pulls to dps.report",
        &mut next.auto_upload_dps_report,
    );
    help_marker(
        ui,
        "Uploads new live pulls only (never historical backlog) using the category and size filters above.",
    );

    // User Token row
    ui.text_colored(COLOR_TEXT_MUTED, "User Token");
    ui.same_line_with_spacing(0.0, 8.0);
    {
        let token_w = (ui.content_region_avail()[0] - 200.0).clamp(210.0, 320.0);
        let _w = ui.push_item_width(token_w);
        let _ = ui
            .input_text("##dps_report_token", &mut state.dps_report_user_token)
            .password(!state.show_dps_token)
            .hint("Optional - links to dps.report history")
            .build();
        if ui.is_item_deactivated_after_edit() {
            let trimmed = state.dps_report_user_token.trim();
            next.dps_report_user_token = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            changed = true;
        }
    }

    let has_token = !state.dps_report_user_token.trim().is_empty();
    ui.same_line_with_spacing(0.0, 6.0);
    let toggle_label = if state.show_dps_token { "Hide" } else { "Show" };
    if ui.button(toggle_label) {
        state.show_dps_token = !state.show_dps_token;
    }

    ui.same_line_with_spacing(0.0, 6.0);
    if snap.dps_token_generating {
        disabled_button_with_tooltip(ui, "Generating...", "Requesting token from dps.report");
    } else if has_token {
        disabled_button_with_tooltip(
            ui,
            "Generate",
            "Clear current token first to generate a new one",
        );
    } else if ui.button("Generate") {
        send_command(EngineCommand::GenerateDpsReportToken);
    }

    if has_token {
        ui.same_line_with_spacing(0.0, 6.0);
        if ui.button("Copy##copy_dps_token") {
            ui.set_clipboard_text(state.dps_report_user_token.trim());
            state.token_copied_until = Some(Instant::now() + Duration::from_secs(2));
        }
        ui.same_line_with_spacing(0.0, 6.0);
        if ui.button("Clear##clear_dps_token") {
            state.dps_report_user_token.clear();
            next.dps_report_user_token = None;
            changed = true;
        }
        if state
            .token_copied_until
            .is_some_and(|until| Instant::now() < until)
        {
            ui.same_line_with_spacing(0.0, 6.0);
            ui.text_colored(COLOR_KILL, "Copied!");
        }
    }

    let trimmed_token = state.dps_report_user_token.trim();
    if has_token
        && (trimmed_token.chars().any(char::is_whitespace) || trimmed_token.contains("://"))
    {
        ui.text_colored(
            COLOR_WARN,
            "Token looks unusual (contains spaces or a URL). Paste only the dps.report user token.",
        );
    }

    if let Some(status) = &snap.dps_token_status {
        match status {
            Ok(msg) => ui.text_colored(COLOR_KILL, msg),
            Err(err) => ui.text_colored(COLOR_WIPE, err),
        }
    }

    changed |= ui.checkbox(
        "Anonymize player names on dps.report",
        &mut next.dps_report_anonymous,
    );
    changed |= ui.checkbox(
        "Detailed WvW breakdowns (logs under 50 MB)",
        &mut next.dps_report_detailed_wvw,
    );
    ui.unindent_by(12.0);

    ui.dummy([0.0, 4.0]);
    changed |= render_wingman_upload_options(ui, snap, &mut next);

    if changed {
        send_if_changed(cfg, next);
    }
}

fn render_wingman_upload_options(ui: &Ui<'_>, snap: &UiSnapshot, next: &mut AppConfig) -> bool {
    ui.text_colored(
        COLOR_TEXT_MUTED,
        "GW2 Wingman (parses & uploads locally via Elite Insights; never anonymized)",
    );
    ui.indent_by(12.0);
    let changed = ui.checkbox(
        "Automatically upload new Raid, Strike & Fractal pulls to GW2 Wingman",
        &mut next.auto_upload_wingman,
    );
    help_marker(
        ui,
        "Uploads new live Raids, Strikes, and Fractals (kills & wipes) directly via local Elite Insights using the category and size filters above. Player names are never anonymized on Wingman.",
    );
    if next.auto_upload_wingman && !matches!(snap.ei_status, Some(EiRuntimeStatus::Ready { .. })) {
        ui.text_colored(
            COLOR_WARN,
            "Requires Elite Insights (install or verify above).",
        );
    }
    ui.unindent_by(12.0);
    changed
}

fn render_storage_and_cache_section(ui: &Ui<'_>, snap: &UiSnapshot, state: &mut OptionsInputState) {
    section_header(ui, "STORAGE & CACHE");

    let Some(_table) = ui.begin_table_with_flags("##storage_table", 4, TableFlags::empty()) else {
        return;
    };
    ui.table_setup_column_with(TableColumnSetup {
        name: "Kind",
        flags: TableColumnFlags::WIDTH_FIXED,
        init_width_or_weight: 140.0,
        ..TableColumnSetup::new("Kind")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Usage",
        flags: TableColumnFlags::WIDTH_FIXED,
        init_width_or_weight: 140.0,
        ..TableColumnSetup::new("Usage")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Limit",
        flags: TableColumnFlags::WIDTH_STRETCH,
        init_width_or_weight: 1.0,
        ..TableColumnSetup::new("Limit")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Action",
        flags: TableColumnFlags::WIDTH_FIXED,
        init_width_or_weight: 152.0,
        ..TableColumnSetup::new("Action")
    });

    // Summary Cache
    ui.table_next_row();
    ui.table_next_column();
    ui.text_colored(COLOR_TEXT_MUTED, "Summary Cache");
    ui.table_next_column();
    ui.text(format!("{} reports", snap.report_cache_count));
    ui.table_next_column();
    ui.text_colored(COLOR_TEXT_MUTED, "Limit:");
    ui.same_line_with_spacing(0.0, 6.0);
    if auto_save_int(
        ui,
        "##cache_max_mb",
        105.0,
        &mut state.cache_max_mb,
        50,
        100,
        0,
    ) {
        let mut next = snap.config.clone();
        next.cache_max_mb = i32_to_u64(state.cache_max_mb);
        send_if_changed(&snap.config, next);
    }
    ui.same_line_with_spacing(0.0, 6.0);
    ui.text("MB");
    help_marker(ui, "Set to 0 for no limit");
    ui.table_next_column();
    if render_confirm_clear_button(ui, "clear_reports", &mut state.confirm_clear_reports) {
        send_command(EngineCommand::ClearReportCache);
    }

    // HTML Report Cache
    let html_mb = snap.html_cache_bytes as f64 / (1024.0 * 1024.0);
    ui.table_next_row();
    ui.table_next_column();
    ui.text_colored(COLOR_TEXT_MUTED, "HTML Report Cache");
    ui.table_next_column();
    ui.text(format!("{} files ({html_mb:.1} MB)", snap.html_cache_count));
    ui.table_next_column();
    ui.text_colored(COLOR_TEXT_MUTED, "Limit:");
    ui.same_line_with_spacing(0.0, 6.0);
    if auto_save_int(
        ui,
        "##html_cache_max_mb",
        105.0,
        &mut state.html_cache_max_mb,
        50,
        100,
        0,
    ) {
        let mut next = snap.config.clone();
        next.html_cache_max_mb = i32_to_u64(state.html_cache_max_mb);
        send_if_changed(&snap.config, next);
    }
    ui.same_line_with_spacing(0.0, 6.0);
    ui.text("MB");
    help_marker(ui, "Set to 0 for no limit");
    ui.table_next_column();
    if render_confirm_clear_button(ui, "clear_html", &mut state.confirm_clear_html) {
        send_command(EngineCommand::ClearHtmlCache);
    }
}

fn render_confirm_clear_button(ui: &Ui<'_>, tag: &str, confirming: &mut bool) -> bool {
    if *confirming {
        if danger_button(ui, &format!("Confirm##{tag}")) {
            *confirming = false;
            return true;
        }
        ui.same_line_with_spacing(0.0, 4.0);
        if ui.button(format!("Cancel##{tag}")) {
            *confirming = false;
        }
    } else if ui.button(format!("Clear Cache##{tag}")) {
        *confirming = true;
    }
    false
}

fn render_advanced_section(ui: &Ui<'_>, cfg: &AppConfig, state: &mut OptionsInputState) {
    ui.dummy([0.0, 3.0]);
    if !ui.collapsing_header(
        "Advanced (Custom Paths & Parser Memory)##advanced",
        TreeNodeFlags::empty(),
    ) {
        return;
    }

    if let Some(_table) = ui.begin_table_with_flags("##advanced_table", 2, TableFlags::empty()) {
        ui.table_setup_column_with(TableColumnSetup {
            name: "Label",
            flags: TableColumnFlags::WIDTH_FIXED,
            init_width_or_weight: 185.0,
            ..TableColumnSetup::new("Label")
        });
        ui.table_setup_column_with(TableColumnSetup {
            name: "Control",
            flags: TableColumnFlags::WIDTH_STRETCH,
            init_width_or_weight: 1.0,
            ..TableColumnSetup::new("Control")
        });

        render_path_row(
            ui,
            "Custom Log Folder",
            "##custom_logs_dir",
            "Leave blank to auto-detect from ArcDPS",
            "Clear##clear_logs_dir",
            &mut state.custom_logs_dir,
            cfg,
            |next, val| next.custom_logs_dir = val,
        );

        ui.table_next_row();
        ui.table_next_column();
        ui.text_colored(COLOR_TEXT_MUTED, "Parser Memory Limit");
        ui.table_next_column();
        if auto_save_int(
            ui,
            "##ei_memory_limit_mb",
            120.0,
            &mut state.ei_memory_limit_mb,
            256,
            512,
            256,
        ) {
            let mut next = cfg.clone();
            next.ei_memory_limit_mb = i32_to_u64(state.ei_memory_limit_mb).max(256);
            send_if_changed(cfg, next);
        }
        ui.same_line_with_spacing(0.0, 6.0);
        ui.text("MB");
        help_marker(
            ui,
            "Maximum memory Elite Insights may use while parsing a log (minimum 256 MB)",
        );

        ui.table_next_row();
        ui.table_next_column();
        ui.text_colored(COLOR_TEXT_MUTED, "Summary Cache Max Entries");
        ui.table_next_column();
        if auto_save_int(
            ui,
            "##cache_max_entries",
            120.0,
            &mut state.cache_max_entries,
            50,
            100,
            0,
        ) {
            let mut next = cfg.clone();
            next.cache_max_entries = i32_to_usize(state.cache_max_entries);
            send_if_changed(cfg, next);
        }
        help_marker(
            ui,
            "Maximum parsed summaries kept in SQLite. Set to 0 for no limit.",
        );
    }

    let mut next = cfg.clone();
    if ui.checkbox(
        "Share JS/CSS assets across local HTML reports",
        &mut next.html_external_scripts,
    ) {
        send_if_changed(cfg, next);
    }
    help_marker(
        ui,
        "Writes shared scripts once to keep individual HTML files much smaller",
    );
}

#[allow(clippy::too_many_arguments)]
fn render_path_row(
    ui: &Ui<'_>,
    label: &str,
    input_id: &str,
    hint: &str,
    clear_id: &str,
    buffer: &mut String,
    cfg: &AppConfig,
    assign: impl FnOnce(&mut AppConfig, Option<PathBuf>),
) {
    ui.table_next_row();
    ui.table_next_column();
    ui.text_colored(COLOR_TEXT_MUTED, label);

    ui.table_next_column();
    let input_w = (ui.content_region_avail()[0] - 64.0).clamp(180.0, 380.0);
    let _w = ui.push_item_width(input_w);
    let _ = ui.input_text(input_id, buffer).hint(hint).build();
    let committed = ui.is_item_deactivated_after_edit();
    ui.same_line_with_spacing(0.0, 6.0);
    let clear_clicked = if buffer.trim().is_empty() {
        disabled_button_with_tooltip(ui, "Clear", "Already using automatic default");
        false
    } else {
        ui.button(clear_id)
    };

    if clear_clicked {
        buffer.clear();
        let mut next = cfg.clone();
        assign(&mut next, None);
        send_if_changed(cfg, next);
    } else if committed {
        let mut next = cfg.clone();
        assign(&mut next, opt_path(buffer));
        send_if_changed(cfg, next);
    }
}
