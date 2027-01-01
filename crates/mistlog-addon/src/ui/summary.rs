use std::time::{Duration, Instant};

use mistlog_core::constants::{DOTNET_DOWNLOAD_URL, EI_RELEASES_URL};
use mistlog_core::{
    ArchiveEntry, CacheKey, CompactReport, DotNetActiveSource, DotNetRuntimeStatus, EiInstallMode,
    EiRuntimeStatus, EncounterCategory, open_in_shell,
};
use nexus::imgui::{ChildWindow, TreeNodeFlags, Ui};

use crate::format::{
    compute_phase_rows, format_banner_outcome, format_duration_long, format_full_time,
    format_local_file_url, format_phase_range,
};
use crate::state::{ClipboardTarget, EngineCommand, JobPriority, UiSnapshot, send_command};
use crate::ui::tab_boons::{BoonsTabState, render_boons_tab};
use crate::ui::tab_deaths::{DeathsTabState, render_deaths_tab};
use crate::ui::tab_dps::{DpsTabState, render_dps_tab};
use crate::ui::tab_mechanics::{MechanicsTabState, render_mechanics_tab};
use crate::ui::widgets::{
    ActionButtonClick, ActionButtonState, COLOR_ACCENT, COLOR_KILL, COLOR_TEXT_MUTED, COLOR_WIPE,
    accent_button, align_right_on_same_line, danger_button, disabled_button_with_tooltip,
    icon_button_dock, icon_button_pin, icon_button_trash, icon_button_undock,
    normalize_ei_exe_path, phase_chip, render_busy_pill, render_spinner, segmented_toggle_pair,
    segmented_toggle_pair_width, status_action_button, text_colored_wrapped, trash_button_width,
    underline_tab,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SummaryTab {
    #[default]
    Dps,
    Boons,
    Deaths,
    Mechanics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummaryAction {
    None,
    Undock,
    Dock,
}

#[derive(Debug, Default)]
pub struct SummaryUiState {
    confirming_delete_key: Option<CacheKey>,
    dps: DpsTabState,
    boons: BoonsTabState,
    deaths: DeathsTabState,
    mechanics: MechanicsTabState,
    selected_tab: SummaryTab,
    selected_phase: usize,
    last_report_key: Option<CacheKey>,
    copied_until: Option<Instant>,
    html_copied_until: Option<Instant>,
    dps_copied_until: Option<Instant>,
    wingman_copied_until: Option<Instant>,
    last_clipboard_seq: u64,
    shell_error: Option<String>,
    manual_guide_linux: bool,
    manual_ei_path: String,
    ei_path_synced_rev: u64,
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
        state.dps_copied_until = None;
        state.wingman_copied_until = None;
    }
    if let Some((seq, target, ref url)) = snap.pending_clipboard_copy
        && seq > state.last_clipboard_seq
    {
        state.last_clipboard_seq = seq;
        ui.set_clipboard_text(url);
        let until = Some(Instant::now() + Duration::from_secs(2));
        match target {
            ClipboardTarget::DpsReport => state.dps_copied_until = until,
            ClipboardTarget::Wingman => state.wingman_copied_until = until,
        }
    }
    if state.last_report_key != snap.active_key {
        state.selected_phase = 0;
        state.deaths.reset_expansions();
        state.mechanics.reset_selection();
        state.last_report_key.clone_from(&snap.active_key);
    }
    if !ui.is_any_item_active() && state.ei_path_synced_rev != snap.config_revision {
        state.ei_path_synced_rev = snap.config_revision;
        state.manual_ei_path = snap
            .config
            .custom_ei_path
            .as_ref()
            .map_or_default(|p| p.to_string_lossy().into_owned());
    }

    let selected_entry = snap
        .active_key
        .as_ref()
        .and_then(|key| snap.archive_entries.iter().find(|e| &e.key == key));

    let action = render_top_toolbar(ui, state, snap, selected_entry, is_undocked);
    ui.separator();

    if let Some(entry) = selected_entry {
        render_encounter_banner(ui, entry, snap, state.selected_phase);
        ui.separator();
    }

    if let Some(err) = &snap.delete_error {
        ui.text_colored(COLOR_WIPE, format!("Delete failed: {err}"));
    }
    if let (Some(entry), Some((err_key, err))) = (selected_entry, &snap.dps_upload_error)
        && err_key == &entry.key
    {
        ui.text_colored(COLOR_WIPE, err);
        ui.same_line_with_spacing(0.0, 8.0);
        if ui.small_button("Dismiss##dismiss_dps_err") {
            send_command(EngineCommand::DismissUploadError);
        }
    }
    if let (Some(entry), Some((err_key, err))) = (selected_entry, &snap.wingman_error)
        && err_key == &entry.key
    {
        ui.text_colored(COLOR_WIPE, err);
        ui.same_line_with_spacing(0.0, 8.0);
        if ui.small_button("Dismiss##dismiss_wingman_err") {
            send_command(EngineCommand::DismissWingmanError);
        }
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
            "Install Elite Insights to generate local HTML",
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

fn render_dps_report_action(
    ui: &Ui<'_>,
    state: &mut SummaryUiState,
    snap: &UiSnapshot,
    selected_entry: Option<&ArchiveEntry>,
) {
    let Some(entry) = selected_entry else {
        let _ = status_action_button(
            ui,
            "##act_dps_report",
            "dps.report",
            ActionButtonState::Disabled,
            "Select a combat log first",
        );
        return;
    };

    let uploading = snap.dps_uploading_key.as_ref() == Some(&entry.key);
    let queued = snap.dps_queued_keys.contains(&entry.key);
    let copy_armed = snap.dps_copy_armed_keys.contains(&entry.key);
    let copied_recently = state
        .dps_copied_until
        .is_some_and(|until| Instant::now() < until);
    let err_for_entry = snap
        .dps_upload_error
        .as_ref()
        .filter(|(k, _)| k == &entry.key)
        .map(|(_, msg)| msg.as_str());

    let (btn_state, tooltip) = if uploading {
        let tip = if copy_armed {
            "Uploading to dps.report... (will copy link when done)"
        } else {
            "Uploading to dps.report... (click to copy link when ready)"
        };
        (ActionButtonState::BusyClickable, tip.to_owned())
    } else if queued {
        let tip = if copy_armed {
            "Queued for dps.report upload... (will copy link when done)"
        } else {
            "Queued for dps.report upload... (click to copy link when ready)"
        };
        (ActionButtonState::BusyClickable, tip.to_owned())
    } else if entry.dps_report_url.is_some() {
        let tip = if copied_recently {
            "Copied dps.report link to clipboard!".to_owned()
        } else {
            "Left-Click to open in browser\nRight-Click to copy dps.report link".to_owned()
        };
        (ActionButtonState::Ready, tip)
    } else {
        let base = if snap.config.open_after_generate {
            "Click to upload to dps.report, copy link, and open in browser"
        } else {
            "Click to upload to dps.report and copy link"
        };
        let tip = match err_for_entry {
            Some(err) => format!("{base}\nLast error: {err}"),
            None => base.to_owned(),
        };
        (ActionButtonState::Idle, tip)
    };

    match status_action_button(ui, "##act_dps_report", "dps.report", btn_state, &tooltip) {
        ActionButtonClick::Left => {
            if entry.dps_report_url.is_some() {
                send_command(EngineCommand::UploadDpsReport {
                    key: entry.key.clone(),
                    open_after: true,
                    copy_after: false,
                });
            } else {
                send_command(EngineCommand::UploadDpsReport {
                    key: entry.key.clone(),
                    open_after: snap.config.open_after_generate,
                    copy_after: true,
                });
            }
        }
        ActionButtonClick::Right => {
            if let Some(url) = entry.dps_report_url.as_deref() {
                ui.set_clipboard_text(url);
                state.dps_copied_until = Some(Instant::now() + Duration::from_secs(2));
            }
        }
        ActionButtonClick::None => {}
    }
}

#[allow(clippy::too_many_lines)]
fn render_wingman_action(
    ui: &Ui<'_>,
    state: &mut SummaryUiState,
    snap: &UiSnapshot,
    selected_entry: Option<&ArchiveEntry>,
    ei_ready: bool,
) {
    let Some(entry) = selected_entry else {
        let _ = status_action_button(
            ui,
            "##act_wingman",
            "Wingman",
            ActionButtonState::Disabled,
            "Select a combat log first",
        );
        return;
    };

    let uploading = snap.wingman_uploading_key.as_ref() == Some(&entry.key);
    let polling = snap.wingman_polling_keys.contains(&entry.key);
    let queued = snap.wingman_queued_keys.contains(&entry.key);
    let copy_armed = snap.wingman_copy_armed_keys.contains(&entry.key);
    let uploaded = entry.wingman_imported || entry.wingman_url.is_some();
    let unsupported = matches!(
        entry.category,
        EncounterCategory::WvW | EncounterCategory::Golem
    );
    let copied_recently = state
        .wingman_copied_until
        .is_some_and(|until| Instant::now() < until);
    let err_for_entry = snap
        .wingman_error
        .as_ref()
        .filter(|(k, _)| k == &entry.key)
        .map(|(_, msg)| msg.as_str());

    let (btn_state, tooltip) = if uploading {
        let tip = if copy_armed {
            "Uploading to GW2 Wingman... (will copy link when done)"
        } else {
            "Uploading to GW2 Wingman... (click to copy link when ready)"
        };
        (ActionButtonState::BusyClickable, tip.to_owned())
    } else if polling {
        let tip = if copy_armed {
            "Uploaded - resolving Wingman link... (will copy link when done)"
        } else {
            "Uploaded - resolving Wingman link... (click to copy link when ready)"
        };
        (ActionButtonState::BusyClickable, tip.to_owned())
    } else if queued {
        let tip = if copy_armed {
            "Queued for GW2 Wingman upload... (will copy link when done)"
        } else {
            "Queued for GW2 Wingman upload... (click to copy link when ready)"
        };
        (ActionButtonState::BusyClickable, tip.to_owned())
    } else if uploaded {
        let tip = if copied_recently {
            "Copied Wingman link to clipboard!".to_owned()
        } else if entry.wingman_url.is_some() {
            "Left-Click to open on GW2 Wingman\nRight-Click to copy Wingman link".to_owned()
        } else {
            "Uploaded to GW2 Wingman (indexing)\nLeft-Click to resolve link & open\nRight-Click to resolve & copy link".to_owned()
        };
        (ActionButtonState::Ready, tip)
    } else if unsupported {
        (
            ActionButtonState::Disabled,
            "GW2 Wingman does not support WvW or Golem logs".to_owned(),
        )
    } else if ei_ready {
        let base = if snap.config.open_after_generate {
            "Click to upload directly to GW2 Wingman, copy link, and open in browser"
        } else {
            "Click to upload directly to GW2 Wingman and copy link"
        };
        let tip = match err_for_entry {
            Some(err) => format!("{base}\nLast error: {err}"),
            None => base.to_owned(),
        };
        (ActionButtonState::Idle, tip)
    } else {
        (
            ActionButtonState::Disabled,
            "Install Elite Insights to upload directly to GW2 Wingman".to_owned(),
        )
    };

    match status_action_button(ui, "##act_wingman", "Wingman", btn_state, &tooltip) {
        ActionButtonClick::Left => {
            if uploaded && entry.wingman_url.is_some() {
                send_command(EngineCommand::UploadWingman {
                    key: entry.key.clone(),
                    open_after: true,
                    copy_after: false,
                });
            } else if uploaded {
                send_command(EngineCommand::UploadWingman {
                    key: entry.key.clone(),
                    open_after: true,
                    copy_after: true,
                });
            } else {
                send_command(EngineCommand::UploadWingman {
                    key: entry.key.clone(),
                    open_after: snap.config.open_after_generate,
                    copy_after: true,
                });
            }
        }
        ActionButtonClick::Right => {
            if let Some(url) = entry.wingman_url.as_deref() {
                ui.set_clipboard_text(url);
                state.wingman_copied_until = Some(Instant::now() + Duration::from_secs(2));
            } else if uploaded && !uploading && !polling && !queued {
                send_command(EngineCommand::UploadWingman {
                    key: entry.key.clone(),
                    open_after: false,
                    copy_after: true,
                });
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

    // Left group: Local HTML + dps.report + Wingman
    render_local_html_action(ui, state, snap, selected_entry, ei_ready);
    ui.same_line_with_spacing(0.0, 6.0);
    render_dps_report_action(ui, state, snap, selected_entry);
    ui.same_line_with_spacing(0.0, 6.0);
    render_wingman_action(ui, state, snap, selected_entry, ei_ready);

    // Right group: Pin toggle + inline Delete confirmation + Dock/Undock button
    let btn_h = ui.frame_height();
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
        btn_h + 6.0 + delete_w + 6.0 + btn_h
    } else {
        btn_h
    };
    align_right_on_same_line(ui, right_group_w, 6.0);

    if let Some(entry) = selected_entry {
        let pin_tip = if entry.pinned {
            "Unpin log"
        } else {
            "Pin log (protect from deletion)"
        };
        if icon_button_pin(ui, "##pin_selected_log", entry.pinned, pin_tip) {
            send_command(EngineCommand::TogglePin(entry.key.clone()));
            if !entry.pinned {
                state.confirming_delete_key = None;
            }
        }
        ui.same_line_with_spacing(0.0, 6.0);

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

fn render_encounter_banner(
    ui: &Ui<'_>,
    entry: &ArchiveEntry,
    snap: &UiSnapshot,
    selected_phase: usize,
) {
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
            format_banner_outcome(
                r.encounter.success,
                r.encounter.wipe_hp_percent,
                r.encounter.wipe_phase_name.as_deref(),
            ),
            color,
        )
    } else if let Some(o) = &entry.outcome {
        let color = if o.success { COLOR_KILL } else { COLOR_WIPE };
        (
            format_banner_outcome(o.success, o.wipe_hp_percent, o.wipe_phase_name.as_deref()),
            color,
        )
    } else if entry.parse_error.is_some() {
        ("Unparseable".to_owned(), COLOR_TEXT_MUTED)
    } else {
        ("Unparsed".to_owned(), COLOR_TEXT_MUTED)
    };

    let (dur_text, dur_tooltip) = if let Some(r) = report {
        let full_dur = format_duration_long(r.encounter.duration_ms);
        if selected_phase > 0
            && let Some(phase) = r.phases.get(selected_phase)
        {
            (
                format_phase_range(phase.start_ms, phase.end_ms),
                Some(format!("Full fight: {full_dur}")),
            )
        } else {
            (full_dur, None)
        }
    } else {
        let text = entry.display_duration_ms().map_or_else(
            || "-".to_owned(),
            |(ms, exact)| {
                if exact {
                    format_duration_long(ms)
                } else {
                    format!("~{}", format_duration_long(ms))
                }
            },
        );
        (text, None)
    };

    let right_w = ui.calc_text_size(&outcome_text)[0] + 10.0 + ui.calc_text_size(&dur_text)[0];
    align_right_on_same_line(ui, right_w, 8.0);

    ui.text_colored(outcome_color, &outcome_text);
    ui.same_line_with_spacing(0.0, 10.0);
    ui.text(&dur_text);
    if let Some(tip) = dur_tooltip
        && ui.is_item_hovered()
    {
        ui.tooltip_text(tip);
    }
}

#[allow(clippy::too_many_lines)]
fn render_body(
    ui: &Ui<'_>,
    state: &mut SummaryUiState,
    snap: &UiSnapshot,
    selected_entry: Option<&ArchiveEntry>,
) {
    let ei_ready = matches!(snap.ei_status, Some(EiRuntimeStatus::Ready { .. }));

    let Some(entry) = selected_entry else {
        if snap.startup_complete && !ei_ready {
            render_setup_checklist(ui, state, snap);
        } else {
            render_centered_message(ui, "Select a log on the left or finish an encounter.", None);
        }
        return;
    };

    let is_parsing_this = snap.parsing_key.as_ref() == Some(&entry.key);
    if let Some(report) = snap.active_report.as_deref()
        && !is_parsing_this
    {
        if state.selected_phase >= report.phases.len() {
            state.selected_phase = 0;
        }
        let prev_phase = state.selected_phase;
        render_phase_bar(ui, report, &mut state.selected_phase);
        if state.selected_phase != prev_phase {
            state.deaths.reset_expansions();
            state.mechanics.reset_selection();
        }
        let death_count = state.deaths.incident_count(report, state.selected_phase);
        render_summary_tabs(
            ui,
            &mut state.selected_tab,
            death_count,
            &mut state.boons.use_active,
            &mut state.deaths.deaths_only,
        );
        ui.separator();

        match state.selected_tab {
            SummaryTab::Dps => render_dps_tab(
                ui,
                &mut state.dps,
                report,
                state.selected_phase,
                snap.config.show_dps_bars,
                snap.config.show_account_names,
            ),
            SummaryTab::Boons => render_boons_tab(
                ui,
                &mut state.boons,
                report,
                state.selected_phase,
                snap.config.show_account_names,
            ),
            SummaryTab::Deaths => render_deaths_tab(
                ui,
                &mut state.deaths,
                report,
                state.selected_phase,
                snap.config.show_account_names,
            ),
            SummaryTab::Mechanics => render_mechanics_tab(
                ui,
                &mut state.mechanics,
                report,
                state.selected_phase,
                snap.config.show_account_names,
            ),
        }
        return;
    }

    if is_parsing_this {
        render_centered_spinner(
            ui,
            "Parsing encounter summary...",
            "Analyzing combat log with Elite Insights...",
        );
        return;
    }

    if let Some(err) = &entry.parse_error {
        render_centered_parse_error(ui, &entry.key, err, snap.ei_status.as_ref());
        return;
    }

    if snap.dotnet_status.is_none() || snap.ei_status.is_none() {
        render_centered_spinner(
            ui,
            "Checking .NET 10 and Elite Insights...",
            "Probing runtime health",
        );
        return;
    }

    match &snap.ei_status {
        None => render_centered_spinner(
            ui,
            "Checking .NET 10 and Elite Insights...",
            "Probing runtime health",
        ),
        Some(EiRuntimeStatus::Ready { .. }) => {
            render_centered_parse_prompt(ui, &entry.key);
        }
        Some(
            EiRuntimeStatus::NotInstalled
            | EiRuntimeStatus::DotNetMissing { .. }
            | EiRuntimeStatus::LaunchFailed { .. },
        ) => {
            render_setup_checklist(ui, state, snap);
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

const COLOR_WARN_SETUP: [f32; 4] = [0.95, 0.80, 0.35, 1.0];

fn render_setup_checklist(ui: &Ui<'_>, state: &mut SummaryUiState, snap: &UiSnapshot) {
    let avail = ui.content_region_avail();
    let content_w = (avail[0] - 16.0).clamp(240.0, 560.0);
    let pad_x = ((avail[0] - content_w) * 0.5).max(8.0);

    ui.dummy([0.0, 14.0]);
    ui.set_cursor_pos([ui.cursor_pos()[0] + pad_x, ui.cursor_pos()[1]]);
    ChildWindow::new("##setup_checklist_card")
        .size([content_w, (avail[1] - 20.0).max(160.0)])
        .border(false)
        .build(ui, || {
            ui.text("Parser Setup");
            ui.text_wrapped(
                "Local DPS summaries, offline HTML, and Wingman uploads require .NET 10 and Elite Insights. dps.report uploads work without them.",
            );
            ui.dummy([0.0, 6.0]);
            ui.separator();
            ui.dummy([0.0, 4.0]);

            render_setup_step_dotnet(ui, state, snap);
            ui.dummy([0.0, 6.0]);
            ui.separator();
            ui.dummy([0.0, 4.0]);

            render_setup_step_ei(ui, state, snap);
        });
}

fn format_dotnet_ready_label(source: DotNetActiveSource, version: Option<&str>) -> String {
    let ver = version.unwrap_or("10.x");
    match source {
        DotNetActiveSource::Managed => format!("Managed (v{ver})"),
        DotNetActiveSource::ManualSystem => format!("Manual (System v{ver})"),
        DotNetActiveSource::ManualCustom => format!("Manual (Custom v{ver})"),
    }
}

fn format_ei_ready_label(source: EiInstallMode, version: Option<&str>) -> String {
    let ver = version.unwrap_or("unknown");
    match source {
        EiInstallMode::Managed => format!("Managed ({ver})"),
        EiInstallMode::Manual => format!("Manual ({ver})"),
    }
}

fn render_setup_step_dotnet(ui: &Ui<'_>, state: &mut SummaryUiState, snap: &UiSnapshot) {
    match &snap.dotnet_status {
        None => {
            ui.text_disabled("Step 1: Checking .NET 10 Runtime...");
        }
        Some(DotNetRuntimeStatus::Ready {
            source, version, ..
        }) => {
            let label = format_dotnet_ready_label(*source, version.as_deref());
            ui.text_colored(
                COLOR_KILL,
                format!("[OK] Step 1: .NET 10 Runtime - {label}"),
            );
        }
        Some(DotNetRuntimeStatus::Missing { details, .. }) => {
            ui.text_colored(COLOR_WARN_SETUP, "Step 1: .NET 10 Runtime (Required)");
            text_colored_wrapped(ui, COLOR_TEXT_MUTED, details);
            ui.dummy([0.0, 4.0]);

            ui.text("Option A: Automatic addon-scoped install");
            ui.text_wrapped(
                "Downloads a private copy of Microsoft .NET 10 (~28 MB) into MistLog's addon folder. Does not modify your system.",
            );
            if snap.dotnet_install_in_progress {
                render_busy_pill(ui, "##setup_dotnet_busy", "Installing .NET 10...");
            } else if accent_button(ui, "Install .NET 10 via MistLog") {
                send_command(EngineCommand::InstallOrUpdateDotNet);
            }

            ui.dummy([0.0, 6.0]);
            if ui.collapsing_header(
                "Option B: Manual installation##setup_dotnet_manual",
                TreeNodeFlags::empty(),
            ) {
                let mut is_windows = !state.manual_guide_linux;
                if segmented_toggle_pair(
                    ui,
                    "##dotnet_guide_win",
                    "Windows",
                    "Show Windows instructions",
                    "##dotnet_guide_linux",
                    "Linux (Proton / Wine)",
                    "Show Linux Proton/Wine instructions",
                    &mut is_windows,
                ) {
                    state.manual_guide_linux = !is_windows;
                }

                if state.manual_guide_linux {
                    ui.text_wrapped(
                        "1. Install the Windows x64 .NET 10.0 Runtime into your GW2 Proton/Wine prefix (or extract the win-x64 zip and set its folder in Settings).\n2. Click Re-check below.",
                    );
                } else {
                    ui.text_wrapped(
                        "1. Download and run the .NET 10.0 Runtime (x64) installer from Microsoft.\n2. Click Re-check below (or set a custom folder in Settings).",
                    );
                }

                if ui.button("Open .NET 10 Download##setup_dotnet_dl") {
                    match open_in_shell(DOTNET_DOWNLOAD_URL) {
                        Ok(()) => state.shell_error = None,
                        Err(err) => state.shell_error = Some(err.to_string()),
                    }
                }
                if ui.is_item_hovered() {
                    ui.tooltip_text(DOTNET_DOWNLOAD_URL);
                }
                ui.same_line_with_spacing(0.0, 6.0);
                if ui.button("Copy Link##setup_dotnet_copy") {
                    ui.set_clipboard_text(DOTNET_DOWNLOAD_URL);
                    state.copied_until = Some(Instant::now() + Duration::from_secs(2));
                }
                ui.same_line_with_spacing(0.0, 6.0);
                if ui.button("Re-check##setup_dotnet_recheck") {
                    send_command(EngineCommand::ProbeEiHealth);
                }

                if state
                    .copied_until
                    .is_some_and(|until| Instant::now() < until)
                {
                    ui.same_line_with_spacing(0.0, 6.0);
                    ui.text_colored(COLOR_KILL, "Copied!");
                }
            }

            if let Some(msg) = &snap.dotnet_action_message {
                text_colored_wrapped(ui, COLOR_TEXT_MUTED, msg);
            }
            if let Some(err) = &state.shell_error {
                text_colored_wrapped(ui, COLOR_WIPE, err);
            }
        }
    }
}

fn render_setup_step_ei(ui: &Ui<'_>, state: &mut SummaryUiState, snap: &UiSnapshot) {
    match &snap.ei_status {
        None => {
            ui.text_disabled("Step 2: Checking Elite Insights...");
        }
        Some(EiRuntimeStatus::Ready {
            version, source, ..
        }) => {
            let label = format_ei_ready_label(*source, version.as_deref());
            ui.text_colored(COLOR_KILL, format!("[OK] Step 2: Elite Insights - {label}"));
        }
        Some(EiRuntimeStatus::DotNetMissing { .. }) => {
            ui.text_colored(
                COLOR_WARN_SETUP,
                "Step 2: Elite Insights is installed (waiting for Step 1: .NET 10 Runtime).",
            );
        }
        Some(EiRuntimeStatus::LaunchFailed { details }) => {
            ui.text_colored(COLOR_WIPE, "Step 2: Elite Insights failed to start");
            ui.text_wrapped(details);
            if ui.button("Re-check##setup_ei_launch_recheck") {
                send_command(EngineCommand::ProbeEiHealth);
            }
        }
        Some(EiRuntimeStatus::NotInstalled) => {
            ui.text_colored(COLOR_WARN_SETUP, "Step 2: Elite Insights (GW2EICLI)");
            ui.dummy([0.0, 4.0]);

            ui.text("Option A: Automatic addon-scoped install (Recommended)");
            ui.text_wrapped(
                "Downloads official GW2EICLI from GitHub (SHA-256 verified) into MistLog's addon folder.",
            );
            if snap.ei_install_in_progress {
                render_busy_pill(ui, "##setup_ei_busy", "Installing Elite Insights...");
            } else if accent_button(ui, "Install Elite Insights via MistLog") {
                send_command(EngineCommand::InstallOrUpdateEi);
            }

            ui.dummy([0.0, 6.0]);
            if ui.collapsing_header(
                "Option B: Manual installation##setup_ei_manual",
                TreeNodeFlags::empty(),
            ) {
                ui.text_wrapped("Point MistLog to an existing GuildWars2EliteInsights-CLI.exe:");
                let input_w = (ui.content_region_avail()[0] - 90.0).clamp(160.0, 380.0);
                let _w = ui.push_item_width(input_w);
                let _ = ui
                    .input_text("##setup_manual_ei_path", &mut state.manual_ei_path)
                    .hint("C:\\path\\to\\GuildWars2EliteInsights-CLI.exe")
                    .build();
                let committed = ui.is_item_deactivated_after_edit();
                ui.same_line_with_spacing(0.0, 6.0);
                let use_clicked = ui.button("Use Path##setup_use_ei_path");
                if (use_clicked || committed)
                    && let Some(normalized) = normalize_ei_exe_path(&state.manual_ei_path)
                {
                    let mut next = snap.config.clone();
                    next.ei_mode = EiInstallMode::Manual;
                    next.custom_ei_path = Some(normalized);
                    send_command(EngineCommand::ApplyConfig(next));
                }

                if ui.button("Open Releases##setup_ei_releases") {
                    match open_in_shell(EI_RELEASES_URL) {
                        Ok(()) => state.shell_error = None,
                        Err(err) => state.shell_error = Some(err.to_string()),
                    }
                }
                ui.same_line_with_spacing(0.0, 6.0);
                if ui.button("Re-check##setup_ei_recheck") {
                    send_command(EngineCommand::ProbeEiHealth);
                }
            }

            if let Some(msg) = &snap.ei_action_message {
                text_colored_wrapped(ui, COLOR_TEXT_MUTED, msg);
            }
        }
    }
}

fn render_phase_bar(ui: &Ui<'_>, report: &CompactReport, selected_phase: &mut usize) {
    let bar = compute_phase_rows(&report.phases, *selected_phase);
    if bar.row1.is_empty() {
        return;
    }

    render_wrapped_phase_row(
        ui,
        "p1",
        report,
        &bar.row1,
        *selected_phase,
        bar.active_row1,
        selected_phase,
    );

    if !bar.row2.is_empty() {
        let p = ui.cursor_screen_pos();
        let line_h = ui.frame_height();
        ui.dummy([12.0, line_h]);
        {
            let draw = ui.get_window_draw_list();
            draw.add_line(
                [p[0] + 4.0, p[1] + 2.0],
                [p[0] + 4.0, p[1] + line_h * 0.55],
                COLOR_TEXT_MUTED,
            )
            .thickness(1.2)
            .build();
            draw.add_line(
                [p[0] + 4.0, p[1] + line_h * 0.55],
                [p[0] + 11.0, p[1] + line_h * 0.55],
                COLOR_TEXT_MUTED,
            )
            .thickness(1.2)
            .build();
        }
        ui.same_line_with_spacing(0.0, 4.0);
        ui.text_colored(COLOR_TEXT_MUTED, "Sub-phase:");
        ui.same_line_with_spacing(0.0, 6.0);
        render_wrapped_phase_row(
            ui,
            "p2",
            report,
            &bar.row2,
            *selected_phase,
            usize::MAX,
            selected_phase,
        );
    }

    ui.separator();
}

fn render_wrapped_phase_row(
    ui: &Ui<'_>,
    row_tag: &str,
    report: &CompactReport,
    indices: &[usize],
    current_selected: usize,
    parent_highlight: usize,
    selected_out: &mut usize,
) {
    let row_right = ui.cursor_screen_pos()[0] + ui.content_region_avail()[0];
    let gap = 4.0;
    let mut first_on_line = true;

    for &idx in indices {
        let Some(phase) = report.phases.get(idx) else {
            continue;
        };
        let label = phase.name.as_str();
        let pill_w = ui.calc_text_size(label)[0] + 16.0;
        if !first_on_line {
            let next_x = ui.cursor_screen_pos()[0] + gap + pill_w;
            if next_x <= row_right {
                ui.same_line_with_spacing(0.0, gap);
            }
        }
        let id = format!("{row_tag}_{idx}");
        let is_selected = idx == current_selected;
        let is_parent = idx == parent_highlight && !is_selected;
        if phase_chip(ui, &id, label, is_selected, is_parent) {
            *selected_out = idx;
        }
        if ui.is_item_hovered() {
            let extra = if is_parent {
                format!("\nClick to view full {} phase", phase.name)
            } else {
                String::new()
            };
            ui.tooltip_text(format!(
                "{}\n{}{extra}",
                phase.name,
                format_phase_range(phase.start_ms, phase.end_ms)
            ));
        }
        first_on_line = false;
    }
}

fn render_summary_tabs(
    ui: &Ui<'_>,
    selected_tab: &mut SummaryTab,
    death_count: usize,
    boons_use_active: &mut bool,
    deaths_only: &mut bool,
) {
    let row_right = ui.cursor_screen_pos()[0] + ui.content_region_avail()[0];
    if underline_tab(
        ui,
        "tab_dps",
        "DPS & Breakbar",
        *selected_tab == SummaryTab::Dps,
    ) {
        *selected_tab = SummaryTab::Dps;
    }
    ui.same_line_with_spacing(0.0, 2.0);
    if underline_tab(ui, "tab_boons", "Boons", *selected_tab == SummaryTab::Boons) {
        *selected_tab = SummaryTab::Boons;
    }
    ui.same_line_with_spacing(0.0, 2.0);
    let deaths_label = if death_count > 0 {
        format!("Deaths ({death_count})")
    } else {
        "Deaths".to_owned()
    };
    if underline_tab(
        ui,
        "tab_deaths",
        &deaths_label,
        *selected_tab == SummaryTab::Deaths,
    ) {
        *selected_tab = SummaryTab::Deaths;
    }
    ui.same_line_with_spacing(0.0, 2.0);
    if underline_tab(
        ui,
        "tab_mechanics",
        "Mechanics",
        *selected_tab == SummaryTab::Mechanics,
    ) {
        *selected_tab = SummaryTab::Mechanics;
    }

    match *selected_tab {
        SummaryTab::Boons => {
            let toggle_w = segmented_toggle_pair_width(ui, "Active", "Total");
            let remaining = row_right - ui.item_rect_max()[0];
            if remaining >= toggle_w + 8.0 {
                align_right_on_same_line(ui, toggle_w, 8.0);
            }
            let _ = segmented_toggle_pair(
                ui,
                "##boons_active",
                "Active",
                "Uptime while alive",
                "##boons_total",
                "Total",
                "Uptime over full phase",
                boons_use_active,
            );
        }
        SummaryTab::Deaths => {
            let toggle_w = segmented_toggle_pair_width(ui, "All", "Deaths only");
            let remaining = row_right - ui.item_rect_max()[0];
            if remaining >= toggle_w + 8.0 {
                align_right_on_same_line(ui, toggle_w, 8.0);
            }
            let mut show_all = !*deaths_only;
            if segmented_toggle_pair(
                ui,
                "##inc_all",
                "All",
                "Show downs and deaths",
                "##inc_deaths",
                "Deaths only",
                "Hide rallied downs",
                &mut show_all,
            ) {
                *deaths_only = !show_all;
            }
        }
        SummaryTab::Dps | SummaryTab::Mechanics => {}
    }
}
