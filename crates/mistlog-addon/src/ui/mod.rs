use mistlog_core::{EiRuntimeStatus, LogDirSource, LogEntry, LogFormat, Profession};
use nexus::imgui::{Condition, Image, TableColumnFlags, TableColumnSetup, TableFlags, Ui, Window};

use crate::state::{
    UiSnapshot, WINDOW_ARCHIVE_TITLE, WINDOW_INSPECTOR_TITLE, is_archive_open, is_inspector_open,
    set_archive_open, set_inspector_open, toggle_archive, toggle_inspector, with_snapshot_try_read,
};
use crate::textures::{BoonIcon, boon_texture, profession_texture};

const MAX_SKELETON_ARCHIVE_ROWS: usize = 50;
const ICON_SIZE: [f32; 2] = [24.0, 24.0];

pub fn render_windows(ui: &Ui<'_>) {
    if is_inspector_open() {
        render_inspector_window(ui);
    }
    if is_archive_open() {
        render_archive_window(ui);
    }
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

fn render_archive_window(ui: &Ui<'_>) {
    let mut open = true;
    Window::new(WINDOW_ARCHIVE_TITLE)
        .size([760.0, 500.0], Condition::FirstUseEver)
        .opened(&mut open)
        .build(ui, || {
            let rendered = with_snapshot_try_read(|snap| {
                let total_bytes: u64 = snap.log_entries.iter().map(|entry| entry.size_bytes).sum();
                let total_mb = total_bytes as f64 / (1024.0 * 1024.0);
                ui.text(format!(
                    "Discovered logs: {} ({total_mb:.1} MB total)",
                    snap.log_entries.len()
                ));
                ui.text_disabled(
                    "Showing newest entries (filters and cleanup arrive in Milestone 3-4).",
                );
                ui.separator();

                if let Some(err) = &snap.logs_error {
                    ui.text_colored([1.0, 0.45, 0.45, 1.0], format!("Scan error: {err}"));
                    return;
                }

                if snap.log_entries.is_empty() {
                    ui.text_disabled(if snap.startup_complete {
                        "No ArcDPS logs found."
                    } else {
                        "Scanning ArcDPS logs directory..."
                    });
                    return;
                }

                render_archive_table(ui, &snap.log_entries);
            });

            if rendered.is_none() {
                ui.text_disabled("Initializing...");
            }
        });

    if !open {
        set_archive_open(false);
    }
}

fn render_archive_table(ui: &Ui<'_>, entries: &[LogEntry]) {
    let flags = TableFlags::ROW_BG
        | TableFlags::BORDERS_INNER_H
        | TableFlags::RESIZABLE
        | TableFlags::SCROLL_Y;

    let Some(_table) = ui.begin_table_with_flags("mistlog_archive_preview", 4, flags) else {
        return;
    };

    ui.table_setup_scroll_freeze(0, 1);
    ui.table_setup_column_with(TableColumnSetup {
        name: "Boss Folder",
        flags: TableColumnFlags::WIDTH_STRETCH,
        init_width_or_weight: 0.45,
        ..TableColumnSetup::new("Boss Folder")
    });
    ui.table_setup_column("Timestamp");
    ui.table_setup_column("Size");
    ui.table_setup_column("Format");
    ui.table_headers_row();

    for entry in entries.iter().take(MAX_SKELETON_ARCHIVE_ROWS) {
        ui.table_next_row();

        ui.table_next_column();
        let boss = entry.boss_folder.as_deref().unwrap_or("(root)");
        ui.text(boss);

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
        let format_label = match entry.format {
            LogFormat::Zevtc => ".zevtc",
            LogFormat::Evtc => ".evtc",
            LogFormat::EvtcZip => ".evtc.zip",
        };
        ui.text(format_label);
    }
}

fn render_status_summary(ui: &Ui<'_>, snap: &UiSnapshot) {
    ui.text(format!("Addon Dir: {}", snap.addon_dir.display()));
    if let Some(game_dir) = &snap.game_dir {
        ui.text(format!("Game Dir: {}", game_dir.display()));
    }

    match &snap.resolved_logs_dir {
        Some(resolved) => {
            let source = match resolved.source {
                LogDirSource::CustomConfig => "custom config",
                LogDirSource::ArcDpsIni => "arcdps.ini",
                LogDirSource::DefaultDocuments => "default Documents",
            };
            ui.text(format!("Logs Dir ({source}): {}", resolved.path.display()));
        }
        None => {
            ui.text_disabled("Logs Dir: unresolved");
        }
    }

    if let Some(err) = &snap.logs_error {
        ui.text_colored([1.0, 0.45, 0.45, 1.0], format!("Logs Error: {err}"));
    }

    if snap.startup_complete {
        ui.text(format!(
            "Logs Found: {} | Cached Reports: {}",
            snap.log_entries.len(),
            snap.cache_entry_count
        ));
    } else {
        ui.text_disabled("Scanning logs and probing GW2EICLI...");
    }

    render_ei_status(ui, snap.ei_status.as_ref());
}

fn render_ei_status(ui: &Ui<'_>, status: Option<&EiRuntimeStatus>) {
    match status {
        None => ui.text_disabled("GW2EICLI: checking..."),
        Some(EiRuntimeStatus::Ready { version, .. }) => {
            let label = version.as_deref().unwrap_or("unknown version");
            ui.text_colored(
                [0.45, 0.90, 0.55, 1.0],
                format!("GW2EICLI: Ready ({label})"),
            );
        }
        Some(EiRuntimeStatus::NotInstalled) => {
            ui.text_colored([0.95, 0.80, 0.35, 1.0], "GW2EICLI: Not installed");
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

pub fn render_options(ui: &Ui<'_>) {
    ui.text(format!("MistLog v{}", env!("CARGO_PKG_VERSION")));
    ui.separator();

    let rendered = with_snapshot_try_read(|snap| {
        render_status_summary(ui, snap);
    });
    if rendered.is_none() {
        ui.text_disabled("Initializing...");
    }

    ui.separator();
    if ui.button("Toggle Triage Inspector") {
        toggle_inspector();
    }
    ui.same_line();
    if ui.button("Toggle Archive Manager") {
        toggle_archive();
    }
}
