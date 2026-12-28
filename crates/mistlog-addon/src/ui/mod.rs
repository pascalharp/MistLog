mod options;

use mistlog_core::{ArchiveEntry, EiRuntimeStatus, LogDirSource, Profession};
use nexus::imgui::{
    Condition, Image, Selectable, TableColumnFlags, TableColumnSetup, TableFlags, Ui, Window,
};

use crate::state::{
    EngineCommand, UiSnapshot, WINDOW_ARCHIVE_TITLE, WINDOW_INSPECTOR_TITLE, format_mode_short,
    format_outcome_short, is_archive_open, is_inspector_open, send_command, set_archive_open,
    set_inspector_open, toggle_archive, with_snapshot_try_read,
};
use crate::textures::{BoonIcon, boon_texture, profession_texture};

const MAX_SKELETON_ARCHIVE_ROWS: usize = 100;
const ICON_SIZE: [f32; 2] = [24.0, 24.0];

pub fn render_windows(ui: &Ui<'_>) {
    if is_inspector_open() {
        render_inspector_window(ui);
    }
    if is_archive_open() {
        render_archive_window(ui);
    }
}

pub fn render_options(ui: &Ui<'_>) {
    options::render_options(ui);
}

fn render_inspector_window(ui: &Ui<'_>) {
    let mut open = true;
    Window::new(WINDOW_INSPECTOR_TITLE)
        .size([680.0, 460.0], Condition::FirstUseEver)
        .opened(&mut open)
        .build(ui, || {
            ui.text("MistLog Post-Pull Triage");
            ui.same_line();
            if ui.button("Archive") {
                toggle_archive();
            }
            ui.separator();

            let rendered = with_snapshot_try_read(|snap| {
                render_status_summary(ui, snap);
                ui.separator();
                render_active_report_preview(ui, snap);
            });
            if rendered.is_none() {
                ui.text_disabled("Initializing...");
            }

            ui.separator();
            ui.text("Embedded Icon Check");
            render_sample_spec_icons(ui);
            render_sample_boon_icons(ui);
        });

    if !open {
        set_inspector_open(false);
    }
}

fn render_active_report_preview(ui: &Ui<'_>, snap: &UiSnapshot) {
    if let Some(label) = &snap.parse_in_progress {
        ui.text_colored([0.95, 0.80, 0.35, 1.0], format!("Parsing: {label}..."));
    }
    if let Some(err) = &snap.parse_error {
        ui.text_colored([1.0, 0.45, 0.45, 1.0], err);
    }

    if let Some(report) = &snap.active_report {
        let outcome =
            format_outcome_short(report.encounter.success, report.encounter.wipe_hp_percent);
        let mode = format_mode_short(report.encounter.mode);
        let secs = report.encounter.duration_ms as f64 / 1000.0;
        ui.text(format!(
            "Active Report: {} [{mode}] | {outcome} | {secs:.1}s | {} players | {} phases",
            report.encounter.name,
            report.players.len(),
            report.phases.len()
        ));
        if let Some(key) = &snap.active_key {
            if snap.html_generating {
                ui.text_disabled("Generating local HTML...");
            } else if ui.button("Open Local HTML") {
                send_command(EngineCommand::GenerateHtml {
                    key: key.clone(),
                    open_after: true,
                });
            }
        }
        ui.text_disabled("Full 3-tab Phase Triage UI arrives in Step 4.2.");
    } else if snap.parse_in_progress.is_none() {
        ui.text_disabled("No report loaded yet. Select a pull in Archive or finish an encounter.");
    }
}

fn render_archive_window(ui: &Ui<'_>) {
    let mut open = true;
    Window::new(WINDOW_ARCHIVE_TITLE)
        .size([820.0, 520.0], Condition::FirstUseEver)
        .opened(&mut open)
        .build(ui, || {
            let rendered = with_snapshot_try_read(|snap| {
                let total_mb = snap.total_archive_bytes as f64 / (1024.0 * 1024.0);
                ui.text(format!(
                    "Indexed logs: {} ({total_mb:.1} MB total)",
                    snap.archive_entries.len()
                ));
                ui.same_line();
                if ui.button("Rescan") {
                    send_command(EngineCommand::RescanArchive);
                }
                ui.same_line();
                if snap.watcher_active {
                    ui.text_colored([0.45, 0.90, 0.55, 1.0], "Live Watcher: ON");
                } else {
                    ui.text_disabled("Live Watcher: OFF");
                }
                ui.text_disabled(
                    "Click a row to load it in MistLog. Filters and cleanup arrive in Step 4.3.",
                );
                ui.separator();

                if let Some(err) = &snap.logs_error {
                    ui.text_colored([1.0, 0.45, 0.45, 1.0], format!("Scan error: {err}"));
                    return;
                }

                if snap.archive_entries.is_empty() {
                    ui.text_disabled(if snap.startup_complete {
                        "No ArcDPS logs found."
                    } else {
                        "Scanning ArcDPS logs directory..."
                    });
                    return;
                }

                render_archive_table(ui, &snap.archive_entries, snap.active_key.as_ref());
            });

            if rendered.is_none() {
                ui.text_disabled("Initializing...");
            }
        });

    if !open {
        set_archive_open(false);
    }
}

fn render_archive_table(
    ui: &Ui<'_>,
    entries: &[ArchiveEntry],
    active_key: Option<&mistlog_core::CacheKey>,
) {
    let flags = TableFlags::ROW_BG
        | TableFlags::BORDERS_INNER_H
        | TableFlags::RESIZABLE
        | TableFlags::SCROLL_Y;

    let Some(_table) = ui.begin_table_with_flags("mistlog_archive_preview", 5, flags) else {
        return;
    };

    ui.table_setup_scroll_freeze(0, 1);
    ui.table_setup_column_with(TableColumnSetup {
        name: "Boss",
        flags: TableColumnFlags::WIDTH_STRETCH,
        init_width_or_weight: 0.40,
        ..TableColumnSetup::new("Boss")
    });
    ui.table_setup_column("Category");
    ui.table_setup_column("Timestamp");
    ui.table_setup_column("Size");
    ui.table_setup_column("Outcome");
    ui.table_headers_row();

    for (row_idx, entry) in entries.iter().take(MAX_SKELETON_ARCHIVE_ROWS).enumerate() {
        ui.table_next_row();

        ui.table_next_column();
        let is_selected = active_key == Some(&entry.key);
        let label = format!("{}##arch_{row_idx}", entry.boss_name);
        if Selectable::new(&label)
            .selected(is_selected)
            .span_all_columns(true)
            .build(ui)
        {
            send_command(EngineCommand::SelectLog(entry.key.clone()));
            set_inspector_open(true);
        }

        ui.table_next_column();
        ui.text(entry.category.to_string());

        ui.table_next_column();
        if let Some(ts) = entry.timestamp {
            ui.text(ts.to_string());
        } else {
            ui.text_disabled("Unknown");
        }

        ui.table_next_column();
        let size_kb = entry.size_bytes as f64 / 1024.0;
        ui.text(format!("{size_kb:.0} KB"));

        ui.table_next_column();
        if let Some(outcome) = &entry.outcome {
            let text = format_outcome_short(outcome.success, outcome.wipe_hp_percent);
            if outcome.success {
                ui.text_colored([0.45, 0.90, 0.55, 1.0], text);
            } else {
                ui.text_colored([0.95, 0.55, 0.45, 1.0], text);
            }
        } else {
            ui.text_disabled("-");
        }
    }
}

fn render_status_summary(ui: &Ui<'_>, snap: &UiSnapshot) {
    match &snap.resolved_logs_dir {
        Some(resolved) => {
            let source = match resolved.source {
                LogDirSource::CustomConfig => "custom config",
                LogDirSource::ArcDpsIni => "arcdps.ini",
                LogDirSource::DefaultDocuments => "default Documents",
            };
            ui.text_wrapped(format!("Logs Dir ({source}): {}", resolved.path.display()));
        }
        None => {
            ui.text_disabled("Logs Dir: unresolved");
        }
    }

    if snap.startup_complete {
        ui.text(format!(
            "Indexed: {} | Cached Reports: {} | Cached HTML: {} | Watcher: {}",
            snap.archive_entries.len(),
            snap.report_cache_count,
            snap.html_cache_count,
            if snap.watcher_active { "ON" } else { "OFF" }
        ));
    } else {
        ui.text_disabled("Scanning logs and probing GW2EICLI...");
    }

    render_ei_status(ui, snap);
}

fn render_ei_status(ui: &Ui<'_>, snap: &UiSnapshot) {
    match &snap.ei_status {
        None => ui.text_disabled("GW2EICLI: checking..."),
        Some(EiRuntimeStatus::Ready { version, .. }) => {
            let label = version.as_deref().unwrap_or("unknown version");
            ui.text_colored(
                [0.45, 0.90, 0.55, 1.0],
                format!("GW2EICLI: Ready ({label})"),
            );
            if snap.ei_update_available
                && let Some(rel) = &snap.ei_latest_release
            {
                ui.same_line();
                ui.text_colored(
                    [0.95, 0.80, 0.35, 1.0],
                    format!("(Update: {})", rel.tag_name),
                );
            }
        }
        Some(EiRuntimeStatus::NotInstalled) => {
            ui.text_colored([0.95, 0.80, 0.35, 1.0], "GW2EICLI: Not installed");
            if !snap.ei_install_in_progress {
                ui.same_line();
                if ui.button("Install GW2EICLI") {
                    send_command(EngineCommand::InstallOrUpdateEi);
                }
            }
        }
        Some(EiRuntimeStatus::DotNetMissing { details, .. }) => {
            ui.text_colored(
                [1.0, 0.45, 0.45, 1.0],
                format!("GW2EICLI: .NET 10 runtime missing ({details})"),
            );
        }
        Some(EiRuntimeStatus::LaunchFailed { details }) => {
            ui.text_colored(
                [1.0, 0.45, 0.45, 1.0],
                format!("GW2EICLI: Launch failed ({details})"),
            );
        }
    }
}

fn render_sample_spec_icons(ui: &Ui<'_>) {
    let samples = [
        Profession::Guardian,
        Profession::Firebrand,
        Profession::Luminary,
        Profession::Chronomancer,
        Profession::Scourge,
        Profession::Conduit,
    ];

    for (idx, spec) in samples.iter().enumerate() {
        if idx > 0 {
            ui.same_line();
        }
        if let Some(tex_id) = profession_texture(spec) {
            Image::new(tex_id, ICON_SIZE).build(ui);
        } else {
            ui.text_disabled(spec.as_str());
        }
        if ui.is_item_hovered() {
            ui.tooltip_text(spec.as_str());
        }
    }
}

fn render_sample_boon_icons(ui: &Ui<'_>) {
    for (idx, boon) in BoonIcon::ALL.iter().copied().enumerate() {
        if idx > 0 {
            ui.same_line();
        }
        if let Some(tex_id) = boon_texture(boon) {
            Image::new(tex_id, ICON_SIZE).build(ui);
        } else {
            ui.text_disabled(boon.label());
        }
        if ui.is_item_hovered() {
            ui.tooltip_text(boon.label());
        }
    }
}
