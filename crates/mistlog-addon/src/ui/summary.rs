use std::time::{Duration, Instant};

use mistlog_core::constants::DOTNET_DOWNLOAD_URL;
use mistlog_core::{
    ArchiveEntry, CacheKey, CompactReport, EiRuntimeStatus, PlayerPhaseStats, open_in_shell,
};
use nexus::imgui::{
    Image, TableBgTarget, TableColumnFlags, TableColumnSetup, TableFlags, TableSortDirection, Ui,
};

use crate::format::{
    format_banner_outcome, format_duration_long, format_full_time, format_local_file_url,
    format_u64_thousands,
};
use crate::state::{EngineCommand, JobPriority, UiSnapshot, send_command};
use crate::textures::profession_texture;
use crate::ui::widgets::{
    ActionButtonClick, ActionButtonState, COLOR_ACCENT, COLOR_KILL, COLOR_TEXT_MUTED, COLOR_WIPE,
    accent_button, align_right_on_same_line, danger_button, disabled_button_with_tooltip,
    icon_button_dock, icon_button_trash, icon_button_undock, render_busy_pill, render_spinner,
    status_action_button, trash_button_width,
};

const DPS_COL_SUB: usize = 0;
const DPS_COL_PLAYER: usize = 1;
const DPS_COL_TARGET: usize = 2;
const DPS_COL_CLEAVE: usize = 3;
const DPS_COL_BREAKBAR: usize = 4;

const SPEC_ICON_SIZE: [f32; 2] = [18.0, 18.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummaryAction {
    None,
    Undock,
    Dock,
}

#[derive(Debug)]
pub struct SummaryUiState {
    confirming_delete_key: Option<CacheKey>,
    dps_sort_col: usize,
    dps_sort_asc: bool,
    copied_until: Option<Instant>,
    html_copied_until: Option<Instant>,
    shell_error: Option<String>,
}

impl Default for SummaryUiState {
    fn default() -> Self {
        Self {
            confirming_delete_key: None,
            dps_sort_col: DPS_COL_TARGET,
            dps_sort_asc: false,
            copied_until: None,
            html_copied_until: None,
            shell_error: None,
        }
    }
}

pub fn render_summary(
    ui: &Ui<'_>,
    state: &mut SummaryUiState,
    snap: &UiSnapshot,
    is_undocked: bool,
) -> SummaryAction {
    if state.confirming_delete_key.as_ref() != snap.active_key.as_ref() {
        state.confirming_delete_key = None;
        state.html_copied_until = None;
    }

    let selected_entry = snap
        .active_key
        .as_ref()
        .and_then(|key| snap.archive_entries.iter().find(|e| &e.key == key));

    let action = render_top_toolbar(ui, state, snap, selected_entry, is_undocked);
    ui.separator();

    if let Some(entry) = selected_entry {
        render_encounter_banner(ui, entry, snap);
        ui.separator();
    }

    if let Some(err) = &snap.delete_error {
        ui.text_colored(COLOR_WIPE, format!("Delete failed: {err}"));
    }
    let show_transient_parse_error = selected_entry.is_none_or(|e| e.parse_error.is_none());
    if show_transient_parse_error && let Some(err) = &snap.parse_error {
        ui.text_colored(COLOR_WIPE, err);
    }

    render_body(ui, state, snap, selected_entry);
    action
}

fn render_local_html_action(
    ui: &Ui<'_>,
    state: &mut SummaryUiState,
    snap: &UiSnapshot,
    selected_entry: Option<&ArchiveEntry>,
    ei_ready: bool,
) {
    let Some(entry) = selected_entry else {
        let _ = status_action_button(
            ui,
            "##act_local_html",
            "Local HTML",
            ActionButtonState::Disabled,
            "Select a combat log first",
        );
        return;
    };

    let html_busy = snap.html_generating && snap.html_generating_key.as_ref() == Some(&entry.key);
    let cached_html = snap.html_cached_paths.get(&entry.key);
    let copied_recently = state
        .html_copied_until
        .is_some_and(|until| Instant::now() < until);

    let (btn_state, tooltip) = if html_busy {
        (ActionButtonState::Busy, "Generating HTML...")
    } else if cached_html.is_some() {
        let tip = if copied_recently {
            "Copied local link to clipboard!"
        } else {
            "Left-Click to open in browser\nRight-Click to copy local link"
        };
        (ActionButtonState::Ready, tip)
    } else if ei_ready {
        let tip = if snap.config.open_after_generate {
            "Click to generate HTML locally and open in browser"
        } else {
            "Click to generate HTML locally"
        };
        (ActionButtonState::Idle, tip)
    } else {
        (
            ActionButtonState::Disabled,
            "Install GW2EICLI to generate local HTML",
        )
    };

    match status_action_button(ui, "##act_local_html", "Local HTML", btn_state, tooltip) {
        ActionButtonClick::Left => {
            let open_after = cached_html.is_some() || snap.config.open_after_generate;
            send_command(EngineCommand::GenerateHtml {
                key: entry.key.clone(),
                open_after,
            });
        }
        ActionButtonClick::Right => {
            if let Some(path) = cached_html {
                ui.set_clipboard_text(format_local_file_url(path));
                state.html_copied_until = Some(Instant::now() + Duration::from_secs(2));
            }
        }
        ActionButtonClick::None => {}
    }
}

fn render_top_toolbar(
    ui: &Ui<'_>,
    state: &mut SummaryUiState,
    snap: &UiSnapshot,
    selected_entry: Option<&ArchiveEntry>,
    is_undocked: bool,
) -> SummaryAction {
    let ei_ready = matches!(snap.ei_status, Some(EiRuntimeStatus::Ready { .. }));

    // Left group: Option C zero-shift status buttons (Local HTML | dps.report | wingman)
    render_local_html_action(ui, state, snap, selected_entry, ei_ready);

    ui.same_line_with_spacing(0.0, 5.0);
    let _ = status_action_button(
        ui,
        "##act_dps_report",
        "dps.report",
        ActionButtonState::Disabled,
        "dps.report upload coming soon",
    );
    ui.same_line_with_spacing(0.0, 5.0);
    let _ = status_action_button(
        ui,
        "##act_wingman",
        "wingman",
        ActionButtonState::Disabled,
        "Wingman upload coming soon",
    );

    // Right group: inline Delete confirmation + Dock/Undock button
    let dock_w = ui.frame_height();
    let confirming =
        selected_entry.is_some_and(|e| state.confirming_delete_key.as_ref() == Some(&e.key));

    let delete_w = if let Some(entry) = selected_entry {
        if confirming {
            ui.calc_text_size("Delete log?")[0]
                + ui.calc_text_size("Confirm")[0]
                + ui.calc_text_size("Cancel")[0]
                + 42.0
        } else if entry.pinned {
            ui.calc_text_size("Delete")[0] + 16.0
        } else {
            trash_button_width(ui, "Delete")
        }
    } else {
        0.0
    };

    let right_group_w = if delete_w > 0.0 {
        delete_w + 6.0 + dock_w
    } else {
        dock_w
    };
    align_right_on_same_line(ui, right_group_w, 6.0);

    if let Some(entry) = selected_entry {
        if confirming {
            ui.text_colored(COLOR_WIPE, "Delete log?");
            ui.same_line_with_spacing(0.0, 4.0);
            if danger_button(ui, "Confirm") {
                send_command(EngineCommand::DeleteSingleLog(entry.key.clone()));
                state.confirming_delete_key = None;
            }
            ui.same_line_with_spacing(0.0, 4.0);
            if ui.button("Cancel") {
                state.confirming_delete_key = None;
            }
        } else if entry.pinned {
            disabled_button_with_tooltip(ui, "Delete", "Pinned logs cannot be deleted");
        } else if icon_button_trash(
            ui,
            "##del_selected_log",
            Some("Delete"),
            "Delete this log file and cached reports",
        ) {
            state.confirming_delete_key = Some(entry.key.clone());
        }
        ui.same_line_with_spacing(0.0, 6.0);
    }

    if is_undocked {
        if icon_button_dock(ui, "##dock_summary", "Dock back into main MistLog window") {
            return SummaryAction::Dock;
        }
    } else if icon_button_undock(
        ui,
        "##undock_summary",
        "Separate Encounter Summary into floating window",
    ) {
        return SummaryAction::Undock;
    }

    SummaryAction::None
}

fn render_encounter_banner(ui: &Ui<'_>, entry: &ArchiveEntry, snap: &UiSnapshot) {
    let report = snap.active_report.as_deref();
    let boss_name = report.map_or(entry.boss_name.as_str(), |r| r.encounter.name.as_str());
    let full_time = format_full_time(
        entry.timestamp,
        report.map(|r| r.encounter.time_start_std.as_str()),
    );

    ui.text(boss_name);
    ui.same_line_with_spacing(0.0, 8.0);
    ui.text_colored(COLOR_TEXT_MUTED, &full_time);

    let (outcome_text, outcome_color) = if let Some(r) = report {
        let color = if r.encounter.success {
            COLOR_KILL
        } else {
            COLOR_WIPE
        };
        (
            format_banner_outcome(r.encounter.success, r.encounter.wipe_hp_percent),
            color,
        )
    } else if let Some(o) = &entry.outcome {
        let color = if o.success { COLOR_KILL } else { COLOR_WIPE };
        (format_banner_outcome(o.success, o.wipe_hp_percent), color)
    } else if entry.parse_error.is_some() {
        ("Unparseable".to_owned(), COLOR_TEXT_MUTED)
    } else {
        ("Unparsed".to_owned(), COLOR_TEXT_MUTED)
    };

    let dur_text = if let Some(r) = report {
        format_duration_long(r.encounter.duration_ms)
    } else {
        entry.display_duration_ms().map_or_else(
            || "-".to_owned(),
            |(ms, exact)| {
                if exact {
                    format_duration_long(ms)
                } else {
                    format!("~{}", format_duration_long(ms))
                }
            },
        )
    };

    let right_w = ui.calc_text_size(&outcome_text)[0] + 10.0 + ui.calc_text_size(&dur_text)[0];
    align_right_on_same_line(ui, right_w, 8.0);

    ui.text_colored(outcome_color, &outcome_text);
    ui.same_line_with_spacing(0.0, 10.0);
    ui.text(&dur_text);
}

fn render_body(
    ui: &Ui<'_>,
    state: &mut SummaryUiState,
    snap: &UiSnapshot,
    selected_entry: Option<&ArchiveEntry>,
) {
    let Some(entry) = selected_entry else {
        render_centered_message(ui, "Select a log on the left or finish an encounter.", None);
        return;
    };

    let is_parsing_this = snap.parsing_key.as_ref() == Some(&entry.key);
    if let Some(report) = snap.active_report.as_deref()
        && !is_parsing_this
    {
        render_dps_table(ui, state, report, snap.config.show_dps_bars);
        return;
    }

    if is_parsing_this {
        render_centered_spinner(
            ui,
            "Parsing encounter summary...",
            "Running GW2EICLI in background",
        );
        return;
    }

    if let Some(err) = &entry.parse_error {
        render_centered_parse_error(ui, &entry.key, err, snap.ei_status.as_ref());
        return;
    }

    match &snap.ei_status {
        None => render_centered_spinner(ui, "Checking GW2EICLI...", "Probing runtime health"),
        Some(EiRuntimeStatus::Ready { .. }) => {
            render_centered_parse_prompt(ui, &entry.key);
        }
        Some(EiRuntimeStatus::NotInstalled) => {
            render_centered_not_installed(ui, snap.ei_install_in_progress);
        }
        Some(EiRuntimeStatus::DotNetMissing { .. }) => {
            render_centered_dotnet_missing(ui, state);
        }
        Some(EiRuntimeStatus::LaunchFailed { details }) => {
            render_centered_launch_failed(ui, details);
        }
    }
}

fn render_centered_message(ui: &Ui<'_>, title: &str, subtitle: Option<&str>) {
    let avail = ui.content_region_avail();
    let block_h = if subtitle.is_some() { 40.0 } else { 20.0 };
    let cur = ui.cursor_pos();
    ui.set_cursor_pos([cur[0], cur[1] + ((avail[1] - block_h) * 0.42).max(16.0)]);

    let tw = ui.calc_text_size(title)[0];
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - tw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    ui.text_colored(COLOR_TEXT_MUTED, title);

    if let Some(sub) = subtitle {
        let sw = ui.calc_text_size(sub)[0];
        ui.set_cursor_pos([
            cur[0] + ((avail[0] - sw) * 0.5).max(0.0),
            ui.cursor_pos()[1],
        ]);
        ui.text_disabled(sub);
    }
}

fn render_centered_spinner(ui: &Ui<'_>, title: &str, subtitle: &str) {
    let avail = ui.content_region_avail();
    let cur = ui.cursor_pos();
    let radius = 14.0;
    let block_h = radius * 2.0 + 44.0;
    ui.set_cursor_pos([cur[0], cur[1] + ((avail[1] - block_h) * 0.40).max(16.0)]);

    ui.set_cursor_pos([
        cur[0] + ((avail[0] - radius * 2.0) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    render_spinner(ui, radius, 2.6, COLOR_ACCENT);
    ui.dummy([0.0, 6.0]);

    let tw = ui.calc_text_size(title)[0];
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - tw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    ui.text(title);

    let sw = ui.calc_text_size(subtitle)[0];
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - sw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    ui.text_colored(COLOR_TEXT_MUTED, subtitle);
}

fn render_centered_parse_error(
    ui: &Ui<'_>,
    key: &CacheKey,
    err: &str,
    ei_status: Option<&EiRuntimeStatus>,
) {
    let avail = ui.content_region_avail();
    let cur = ui.cursor_pos();
    ui.set_cursor_pos([cur[0], cur[1] + ((avail[1] - 84.0) * 0.42).max(16.0)]);

    let title = "Could not parse combat log";
    let tw = ui.calc_text_size(title)[0];
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - tw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    ui.text_colored(COLOR_TEXT_MUTED, title);

    let ew = ui.calc_text_size(err)[0].min((avail[0] - 32.0).max(120.0));
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - ew) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    ui.text_disabled(err);

    if matches!(ei_status, Some(EiRuntimeStatus::Ready { .. })) {
        ui.dummy([0.0, 8.0]);
        let label = "Retry Parse";
        let bw = ui.calc_text_size(label)[0] + 24.0;
        ui.set_cursor_pos([
            cur[0] + ((avail[0] - bw) * 0.5).max(0.0),
            ui.cursor_pos()[1],
        ]);
        if ui.button(label) {
            send_command(EngineCommand::ParseLog {
                key: key.clone(),
                priority: JobPriority::High,
            });
        }
    }
}

fn render_centered_parse_prompt(ui: &Ui<'_>, key: &CacheKey) {
    let avail = ui.content_region_avail();
    let cur = ui.cursor_pos();
    ui.set_cursor_pos([cur[0], cur[1] + ((avail[1] - 64.0) * 0.42).max(16.0)]);

    let msg = "Summary has not been parsed for this log yet.";
    let mw = ui.calc_text_size(msg)[0];
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - mw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    ui.text_colored(COLOR_TEXT_MUTED, msg);
    ui.dummy([0.0, 6.0]);

    let btn_label = "Parse Summary";
    let bw = ui.calc_text_size(btn_label)[0] + 18.0;
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - bw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    if accent_button(ui, btn_label) {
        send_command(EngineCommand::ParseLog {
            key: key.clone(),
            priority: JobPriority::High,
        });
    }
}

fn render_centered_not_installed(ui: &Ui<'_>, installing: bool) {
    let avail = ui.content_region_avail();
    let cur = ui.cursor_pos();
    ui.set_cursor_pos([cur[0], cur[1] + ((avail[1] - 80.0) * 0.40).max(16.0)]);

    let title = "Elite Insights CLI is not installed";
    let tw = ui.calc_text_size(title)[0];
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - tw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    ui.text(title);

    let sub = "Install GW2EICLI to parse DPS summaries and local HTML reports.";
    let sw = ui.calc_text_size(sub)[0];
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - sw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    ui.text_colored(COLOR_TEXT_MUTED, sub);
    ui.dummy([0.0, 8.0]);

    let row_w = if installing { 170.0 } else { 195.0 };
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - row_w) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    if installing {
        render_busy_pill(ui, "##install_ei_busy", "Installing GW2EICLI...");
    } else {
        if accent_button(ui, "Install GW2EICLI") {
            send_command(EngineCommand::InstallOrUpdateEi);
        }
        ui.same_line_with_spacing(0.0, 6.0);
        if ui.button("Re-check") {
            send_command(EngineCommand::ProbeEiHealth);
        }
    }
}

fn render_centered_dotnet_missing(ui: &Ui<'_>, state: &mut SummaryUiState) {
    let avail = ui.content_region_avail();
    let cur = ui.cursor_pos();
    ui.set_cursor_pos([cur[0], cur[1] + ((avail[1] - 90.0) * 0.40).max(16.0)]);

    let title = ".NET 10 runtime required to parse logs";
    let tw = ui.calc_text_size(title)[0];
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - tw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    ui.text_colored(COLOR_WIPE, title);

    let sub = "Install Windows .NET 10 runtime (or inside your Proton/Wine prefix), then Re-check.";
    let sw = ui.calc_text_size(sub)[0];
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - sw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    ui.text_colored(COLOR_TEXT_MUTED, sub);
    ui.dummy([0.0, 8.0]);

    let row_w = 300.0;
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - row_w) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    if accent_button(ui, "Open .NET 10 Download") {
        match open_in_shell(DOTNET_DOWNLOAD_URL) {
            Ok(()) => state.shell_error = None,
            Err(err) => state.shell_error = Some(err.to_string()),
        }
    }
    ui.same_line_with_spacing(0.0, 6.0);
    if ui.button("Copy Link") {
        ui.set_clipboard_text(DOTNET_DOWNLOAD_URL);
        state.copied_until = Some(Instant::now() + Duration::from_secs(2));
    }
    ui.same_line_with_spacing(0.0, 6.0);
    if ui.button("Re-check") {
        send_command(EngineCommand::ProbeEiHealth);
    }

    if state
        .copied_until
        .is_some_and(|until| Instant::now() < until)
    {
        ui.dummy([0.0, 4.0]);
        let cw = ui.calc_text_size("Link copied to clipboard")[0];
        ui.set_cursor_pos([
            cur[0] + ((avail[0] - cw) * 0.5).max(0.0),
            ui.cursor_pos()[1],
        ]);
        ui.text_colored(COLOR_KILL, "Link copied to clipboard");
    }
    if let Some(err) = &state.shell_error {
        ui.text_colored(COLOR_WIPE, err);
    }
}

fn render_centered_launch_failed(ui: &Ui<'_>, details: &str) {
    let avail = ui.content_region_avail();
    let cur = ui.cursor_pos();
    ui.set_cursor_pos([cur[0], cur[1] + ((avail[1] - 80.0) * 0.40).max(16.0)]);

    let title = "GW2EICLI launch failed";
    let tw = ui.calc_text_size(title)[0];
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - tw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    ui.text_colored(COLOR_WIPE, title);

    let short = details.lines().next().unwrap_or(details);
    let sw = ui.calc_text_size(short)[0];
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - sw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    ui.text_colored(COLOR_TEXT_MUTED, short);
    ui.dummy([0.0, 8.0]);

    let bw = ui.calc_text_size("Re-check")[0] + 16.0;
    ui.set_cursor_pos([
        cur[0] + ((avail[0] - bw) * 0.5).max(0.0),
        ui.cursor_pos()[1],
    ]);
    if ui.button("Re-check") {
        send_command(EngineCommand::ProbeEiHealth);
    }
}

fn breakbar_value(stats: &PlayerPhaseStats, targetless: bool) -> f32 {
    if targetless {
        stats.all_breakbar
    } else {
        stats.target_breakbar
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn breakbar_rounded_u64(stats: &PlayerPhaseStats, targetless: bool) -> u64 {
    breakbar_value(stats, targetless).round().max(0.0) as u64
}

fn bar_metric_value(stats: &PlayerPhaseStats, sort_col: usize, targetless: bool) -> f32 {
    match sort_col {
        DPS_COL_CLEAVE => stats.all_dps as f32,
        DPS_COL_BREAKBAR => breakbar_value(stats, targetless).max(0.0),
        _ => stats.target_dps as f32,
    }
}

fn render_dps_table(
    ui: &Ui<'_>,
    state: &mut SummaryUiState,
    report: &CompactReport,
    show_dps_bars: bool,
) {
    let Some(phase0) = report.phases.first() else {
        render_centered_message(ui, "No combat phase data available in this report.", None);
        return;
    };

    let targetless = report.encounter.targetless;
    let table_x0 = ui.cursor_screen_pos()[0];
    let table_w = ui.content_region_avail()[0].max(1.0);

    let mut flags = TableFlags::SORTABLE | TableFlags::BORDERS_INNER_H | TableFlags::SCROLL_Y;
    if !show_dps_bars {
        flags |= TableFlags::ROW_BG;
    }
    let Some(_table) = ui.begin_table_with_flags("##mistlog_dps_table", 5, flags) else {
        return;
    };

    ui.table_setup_scroll_freeze(0, 1);
    setup_dps_table_columns(ui);
    ui.table_headers_row();

    if let Some(specs_mut) = ui.table_sort_specs_mut() {
        specs_mut.conditional_sort(|specs| {
            if let Some(spec) = specs.iter().next() {
                state.dps_sort_col = spec.column_idx();
                state.dps_sort_asc = spec.sort_direction() == Some(TableSortDirection::Ascending);
            }
        });
    }

    let mut rows: Vec<&PlayerPhaseStats> = phase0.players.iter().collect();
    let sort_col = state.dps_sort_col;
    let sort_asc = state.dps_sort_asc;
    rows.sort_by(|a, b| {
        let pa = report.players.get(a.player_index);
        let pb = report.players.get(b.player_index);
        let ord = match sort_col {
            DPS_COL_SUB => pa.map(|p| p.group).cmp(&pb.map(|p| p.group)),
            DPS_COL_PLAYER => pa
                .map(|p| p.name.to_ascii_lowercase())
                .cmp(&pb.map(|p| p.name.to_ascii_lowercase())),
            DPS_COL_CLEAVE => a.all_dps.cmp(&b.all_dps),
            DPS_COL_BREAKBAR => {
                breakbar_value(a, targetless).total_cmp(&breakbar_value(b, targetless))
            }
            _ => a.target_dps.cmp(&b.target_dps),
        };
        let directed = if sort_asc { ord } else { ord.reverse() };
        directed.then_with(|| b.target_dps.cmp(&a.target_dps))
    });

    let max_metric = rows
        .iter()
        .map(|st| bar_metric_value(st, sort_col, targetless))
        .fold(1.0_f32, f32::max);

    let mut total_target: u64 = 0;
    let mut total_cleave: u64 = 0;
    let mut total_breakbar: u64 = 0;

    for st in &rows {
        let Some(player) = report.players.get(st.player_index) else {
            continue;
        };
        let bb = breakbar_rounded_u64(st, targetless);
        total_target = total_target.saturating_add(u64::from(st.target_dps));
        total_cleave = total_cleave.saturating_add(u64::from(st.all_dps));
        total_breakbar = total_breakbar.saturating_add(bb);

        let bar_end_x = show_dps_bars.then(|| {
            let pct = (bar_metric_value(st, sort_col, targetless) / max_metric).clamp(0.0, 1.0);
            table_x0 + table_w * pct
        });
        let is_self = !report.encounter.recorded_by.is_empty()
            && player
                .name
                .eq_ignore_ascii_case(&report.encounter.recorded_by);
        render_dps_row(ui, player, st, bb, bar_end_x, is_self);
    }

    render_dps_total_row(ui, total_target, total_cleave, total_breakbar);
}

fn setup_dps_table_columns(ui: &Ui<'_>) {
    ui.table_setup_column_with(TableColumnSetup {
        name: "Sub",
        flags: TableColumnFlags::WIDTH_FIXED,
        init_width_or_weight: 36.0,
        ..TableColumnSetup::new("Sub")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Player",
        flags: TableColumnFlags::WIDTH_STRETCH,
        init_width_or_weight: 1.0,
        ..TableColumnSetup::new("Player")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Target DPS",
        flags: TableColumnFlags::WIDTH_FIXED
            | TableColumnFlags::DEFAULT_SORT
            | TableColumnFlags::PREFER_SORT_DESCENDING,
        init_width_or_weight: 90.0,
        ..TableColumnSetup::new("Target DPS")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Cleave",
        flags: TableColumnFlags::WIDTH_FIXED | TableColumnFlags::PREFER_SORT_DESCENDING,
        init_width_or_weight: 80.0,
        ..TableColumnSetup::new("Cleave")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Breakbar",
        flags: TableColumnFlags::WIDTH_FIXED | TableColumnFlags::PREFER_SORT_DESCENDING,
        init_width_or_weight: 80.0,
        ..TableColumnSetup::new("Breakbar")
    });
}

fn render_dps_row(
    ui: &Ui<'_>,
    player: &mistlog_core::PlayerInfo,
    st: &PlayerPhaseStats,
    breakbar: u64,
    bar_end_x: Option<f32>,
    is_self: bool,
) {
    let bar = bar_end_x.map(|end_x| {
        let rgb = player.profession.color_rgb();
        (end_x, [rgb[0], rgb[1], rgb[2], 0.25])
    });

    ui.table_next_row();

    // Col 0: Sub
    ui.table_next_column();
    let row_h = ui.frame_height().max(20.0);
    if let Some((end_x, bar_color)) = bar {
        draw_cell_bar_slice(ui, end_x, row_h, bar_color);
    }
    render_centered_cell_text(ui, &player.group.to_string(), COLOR_TEXT_MUTED);

    // Col 1: Spec icon + Player name
    ui.table_next_column();
    if let Some((end_x, bar_color)) = bar {
        draw_cell_bar_slice(ui, end_x, row_h, bar_color);
    }
    if let Some(tex_id) = profession_texture(&player.profession) {
        Image::new(tex_id, SPEC_ICON_SIZE).build(ui);
        ui.same_line_with_spacing(0.0, 5.0);
    }
    if is_self {
        ui.text_colored([1.0, 0.96, 0.78, 1.0], &player.name);
    } else {
        ui.text(&player.name);
    }
    if ui.is_item_hovered() {
        ui.tooltip_text(format!(
            "{} | {}\nPower: {} | Condi: {}\nDowns: {} | Deaths: {}",
            player.profession,
            player.account,
            format_u64_thousands(u64::from(st.target_power_dps)),
            format_u64_thousands(u64::from(st.target_condi_dps)),
            st.downs,
            st.deaths
        ));
    }

    // Col 2: Target DPS
    ui.table_next_column();
    if let Some((end_x, bar_color)) = bar {
        draw_cell_bar_slice(ui, end_x, row_h, bar_color);
    }
    render_right_aligned(
        ui,
        &format_u64_thousands(u64::from(st.target_dps)),
        [0.95, 0.96, 0.98, 1.0],
    );

    // Col 3: Cleave DPS
    ui.table_next_column();
    if let Some((end_x, bar_color)) = bar {
        draw_cell_bar_slice(ui, end_x, row_h, bar_color);
    }
    render_right_aligned(
        ui,
        &format_u64_thousands(u64::from(st.all_dps)),
        COLOR_TEXT_MUTED,
    );

    // Col 4: Breakbar
    ui.table_next_column();
    if let Some((end_x, bar_color)) = bar {
        draw_cell_bar_slice(ui, end_x, row_h, bar_color);
    }
    render_right_aligned(ui, &format_u64_thousands(breakbar), COLOR_TEXT_MUTED);
}

fn render_dps_total_row(ui: &Ui<'_>, total_target: u64, total_cleave: u64, total_breakbar: u64) {
    ui.table_next_row();
    ui.table_set_bg_color(TableBgTarget::ROW_BG0, [0.16, 0.18, 0.22, 0.88]);

    ui.table_next_column();
    render_centered_cell_text(ui, "All", COLOR_TEXT_MUTED);

    ui.table_next_column();
    ui.text("Squad Total");

    ui.table_next_column();
    render_right_aligned(
        ui,
        &format_u64_thousands(total_target),
        [0.95, 0.96, 0.98, 1.0],
    );

    ui.table_next_column();
    render_right_aligned(ui, &format_u64_thousands(total_cleave), COLOR_TEXT_MUTED);

    ui.table_next_column();
    render_right_aligned(ui, &format_u64_thousands(total_breakbar), COLOR_TEXT_MUTED);
}

fn render_centered_cell_text(ui: &Ui<'_>, text: &str, color: [f32; 4]) {
    let text_w = ui.calc_text_size(text)[0];
    let avail = ui.content_region_avail()[0];
    if avail > text_w {
        let cur = ui.cursor_pos();
        ui.set_cursor_pos([cur[0] + (avail - text_w) * 0.5, cur[1]]);
    }
    ui.text_colored(color, text);
}

fn draw_cell_bar_slice(ui: &Ui<'_>, bar_end_x: f32, row_h: f32, color: [f32; 4]) {
    let cur = ui.cursor_screen_pos();
    let cell_w = ui.content_region_avail()[0];
    let x0 = cur[0] - 4.0;
    let x1 = cur[0] + cell_w + 4.0;
    if bar_end_x <= x0 {
        return;
    }
    let y0 = cur[1] - 2.0;
    let y1 = cur[1] + row_h + 2.0;
    ui.get_window_draw_list()
        .add_rect([x0, y0], [bar_end_x.min(x1), y1], color)
        .filled(true)
        .build();
}

fn render_right_aligned(ui: &Ui<'_>, text: &str, color: [f32; 4]) {
    let tw = ui.calc_text_size(text)[0];
    let avail = ui.content_region_avail()[0];
    if avail > tw {
        let cur = ui.cursor_pos();
        ui.set_cursor_pos([cur[0] + avail - tw, cur[1]]);
    }
    ui.text_colored(color, text);
}
