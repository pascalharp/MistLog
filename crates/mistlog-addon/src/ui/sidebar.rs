use std::cmp::Ordering;
use std::sync::Arc;

use mistlog_core::{ArchiveEntry, EncounterCategory};
use nexus::imgui::{
    ListClipper, Selectable, StyleColor, TableColumnFlags, TableColumnSetup, TableFlags,
    TableSortDirection, Ui,
};

use crate::format::{
    format_compact_time, format_duration_mmss, format_full_time, format_res_cell, outcome_sort_key,
};
use crate::state::{
    EngineCommand, UiSnapshot, is_settings_open, is_summary_undocked, send_command, toggle_settings,
};
use crate::ui::widgets::{
    COLOR_ACCENT_HOVER, COLOR_KILL, COLOR_TEXT_MUTED, COLOR_WARN, COLOR_WIPE,
    align_right_on_same_line, filter_pill, icon_button_dock, icon_button_gear, icon_button_refresh,
    render_spinner, render_table_text_right, sortable_column_init_width, status_dot,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarAction {
    None,
    DockSummary,
}

const COL_TIME: usize = 0;
const COL_BOSS: usize = 1;
const COL_DUR: usize = 2;
const COL_RES: usize = 3;

#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct SidebarState {
    show_raids: bool,
    show_fractals: bool,
    show_wvw: bool,
    show_other: bool,
    sort_col: usize,
    sort_asc: bool,
    cache_key: Option<(usize, usize, u8, usize, bool)>,
    sorted_indices: Vec<usize>,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            show_raids: true,
            show_fractals: true,
            show_wvw: true,
            show_other: true,
            sort_col: COL_TIME,
            sort_asc: false,
            cache_key: None,
            sorted_indices: Vec::new(),
        }
    }
}

impl SidebarState {
    fn filter_mask(&self) -> u8 {
        u8::from(self.show_raids)
            | (u8::from(self.show_fractals) << 1)
            | (u8::from(self.show_wvw) << 2)
            | (u8::from(self.show_other) << 3)
    }

    fn any_filtered(&self) -> bool {
        !(self.show_raids && self.show_fractals && self.show_wvw && self.show_other)
    }

    fn none_selected(&self) -> bool {
        !(self.show_raids || self.show_fractals || self.show_wvw || self.show_other)
    }

    fn matches_category(&self, category: EncounterCategory) -> bool {
        match category {
            EncounterCategory::Raid | EncounterCategory::Strike => self.show_raids,
            EncounterCategory::Fractal => self.show_fractals,
            EncounterCategory::WvW => self.show_wvw,
            EncounterCategory::Convergence
            | EncounterCategory::Golem
            | EncounterCategory::Other => self.show_other,
        }
    }

    fn reset_filters(&mut self) {
        self.show_raids = true;
        self.show_fractals = true;
        self.show_wvw = true;
        self.show_other = true;
    }

    fn refresh_cache(&mut self, entries: &Arc<Vec<ArchiveEntry>>) {
        let key = (
            Arc::as_ptr(entries) as usize,
            entries.len(),
            self.filter_mask(),
            self.sort_col,
            self.sort_asc,
        );
        if self.cache_key == Some(key) {
            return;
        }

        self.sorted_indices.clear();
        for (idx, entry) in entries.iter().enumerate() {
            if self.matches_category(entry.category) {
                self.sorted_indices.push(idx);
            }
        }

        let sort_col = self.sort_col;
        let sort_asc = self.sort_asc;
        self.sorted_indices.sort_by(|&ia, &ib| {
            let a = &entries[ia];
            let b = &entries[ib];
            let ord = compare_entries(a, b, sort_col);
            let directed = if sort_asc { ord } else { ord.reverse() };
            directed.then_with(|| compare_time(b, a))
        });
        self.cache_key = Some(key);
    }
}

fn compare_time(a: &ArchiveEntry, b: &ArchiveEntry) -> Ordering {
    match (a.timestamp, b.timestamp) {
        (Some(ta), Some(tb)) => ta.cmp(&tb),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => a.modified_unix_secs.cmp(&b.modified_unix_secs),
    }
}

fn compare_entries(a: &ArchiveEntry, b: &ArchiveEntry, col: usize) -> Ordering {
    match col {
        COL_BOSS => a
            .boss_name
            .to_ascii_lowercase()
            .cmp(&b.boss_name.to_ascii_lowercase()),
        COL_DUR => {
            let da = a.display_duration_ms().map(|(ms, _)| ms);
            let db = b.display_duration_ms().map(|(ms, _)| ms);
            da.cmp(&db)
        }
        COL_RES => {
            let ka = outcome_sort_key(a.outcome.as_ref());
            let kb = outcome_sort_key(b.outcome.as_ref());
            ka.total_cmp(&kb)
        }
        _ => compare_time(a, b),
    }
}

pub fn render_sidebar(ui: &Ui<'_>, state: &mut SidebarState, snap: &UiSnapshot) -> SidebarAction {
    let action = render_filter_bar(ui, state, snap);
    ui.separator();

    if let Some(err) = &snap.logs_error {
        ui.text_colored(COLOR_WIPE, format!("Scan error: {err}"));
        return action;
    }

    if snap.archive_entries.is_empty() {
        ui.text_disabled(if snap.startup_complete {
            "No ArcDPS logs found."
        } else {
            "Scanning ArcDPS logs directory..."
        });
        return action;
    }

    state.refresh_cache(&snap.archive_entries);
    if state.sorted_indices.is_empty() {
        let _c = ui.push_style_color(StyleColor::Text, COLOR_TEXT_MUTED);
        ui.text_wrapped(if state.none_selected() {
            "Select at least one category to show logs."
        } else {
            "No logs match the selected categories."
        });
        return action;
    }

    render_log_table(ui, state, snap);
    action
}

fn render_sidebar_icons(ui: &Ui<'_>, show_dock: bool) -> SidebarAction {
    let mut action = SidebarAction::None;
    if show_dock {
        if icon_button_dock(
            ui,
            "##sidebar_dock_summary",
            "Dock Encounter Summary back into main window",
        ) {
            action = SidebarAction::DockSummary;
        }
        ui.same_line_with_spacing(0.0, 4.0);
    }
    if icon_button_refresh(ui, "##rescan_logs", "Rescan logs folder") {
        send_command(EngineCommand::RescanArchive);
    }
    ui.same_line_with_spacing(0.0, 4.0);
    if icon_button_gear(
        ui,
        "##open_settings",
        is_settings_open(),
        "MistLog Settings",
    ) {
        toggle_settings();
    }
    action
}

fn render_filter_bar(ui: &Ui<'_>, state: &mut SidebarState, snap: &UiSnapshot) -> SidebarAction {
    let mut action = SidebarAction::None;

    let row_right = ui.cursor_screen_pos()[0] + ui.content_region_avail()[0];
    let mut on_first_row = true;
    let filters = [
        ("Raids & Strikes", &mut state.show_raids),
        ("Fractals", &mut state.show_fractals),
        ("WvW", &mut state.show_wvw),
        ("Other", &mut state.show_other),
    ];
    for (idx, (label, flag)) in filters.into_iter().enumerate() {
        let pill_w = ui.calc_text_size(label)[0] + 12.0;
        if idx > 0 {
            let remaining = row_right - ui.item_rect_max()[0];
            if remaining >= pill_w + 4.0 {
                ui.same_line_with_spacing(0.0, 4.0);
            } else {
                on_first_row = false;
            }
        }
        filter_pill(ui, label, flag);
    }
    let any_filtered = state.any_filtered();

    let show_dock = is_summary_undocked();
    let icon_count = if show_dock { 3.0 } else { 2.0 };
    let icon_w = ui.frame_height();
    let right_icons_w = icon_w * icon_count + (icon_count - 1.0) * 4.0;
    let remaining_top_w = row_right - ui.item_rect_max()[0];
    let icons_on_top_row = on_first_row && remaining_top_w >= right_icons_w + 6.0;
    if icons_on_top_row {
        align_right_on_same_line(ui, right_icons_w, 4.0);
        action = render_sidebar_icons(ui, show_dock);
    }

    state.refresh_cache(&snap.archive_entries);
    let shown = state.sorted_indices.len();
    let total = snap.archive_entries.len();

    let (dot_color, dot_tip) = if snap.watcher_active {
        (COLOR_KILL, "Live log watcher active")
    } else {
        (COLOR_TEXT_MUTED, "Live log watcher inactive")
    };
    status_dot(ui, dot_color);
    if ui.is_item_hovered() {
        ui.tooltip_text(dot_tip);
    }
    ui.same_line_with_spacing(0.0, 4.0);

    let count_text = if any_filtered {
        format!("{shown}/{total} logs")
    } else {
        format!("{total} logs")
    };
    ui.text_colored(COLOR_TEXT_MUTED, &count_text);

    if any_filtered {
        ui.same_line_with_spacing(0.0, 6.0);
        if ui.small_button("Reset") {
            state.reset_filters();
        }
    }

    let mut right_w = 0.0_f32;
    let prog_text = snap.batch_progress.map(|(done, batch_total)| {
        let t = format!("{done}/{batch_total}");
        right_w += 14.0 + 4.0 + ui.calc_text_size(&t)[0];
        t
    });
    if !icons_on_top_row {
        if right_w > 0.0 {
            right_w += 6.0;
        }
        right_w += right_icons_w;
    }

    if right_w > 0.0 {
        align_right_on_same_line(ui, right_w, 6.0);
        if let Some(text) = prog_text {
            let cur = ui.cursor_pos();
            ui.set_cursor_pos([cur[0], cur[1] + 2.0]);
            render_spinner(ui, 5.0, 1.5, COLOR_ACCENT_HOVER);
            if ui.is_item_hovered() {
                ui.tooltip_text("Background-parsing unparsed logs while Elite Insights is idle");
            }
            ui.same_line_with_spacing(0.0, 4.0);
            ui.text_colored(COLOR_TEXT_MUTED, &text);
            if ui.is_item_hovered() {
                ui.tooltip_text("Background-parsing unparsed logs while Elite Insights is idle");
            }
            if !icons_on_top_row {
                ui.same_line_with_spacing(0.0, 6.0);
            }
        }
        if !icons_on_top_row {
            action = render_sidebar_icons(ui, show_dock);
        }
    }
    action
}

fn render_log_table(ui: &Ui<'_>, state: &mut SidebarState, snap: &UiSnapshot) {
    let _c1 = ui.push_style_color(StyleColor::Header, [0.24, 0.48, 0.78, 0.38]);
    let _c2 = ui.push_style_color(StyleColor::HeaderHovered, [0.24, 0.48, 0.78, 0.48]);
    let _c3 = ui.push_style_color(StyleColor::HeaderActive, [0.24, 0.48, 0.78, 0.56]);

    let flags = TableFlags::SORTABLE
        | TableFlags::RESIZABLE
        | TableFlags::ROW_BG
        | TableFlags::BORDERS_INNER_H
        | TableFlags::NO_BORDERS_IN_BODY
        | TableFlags::SCROLL_Y;

    let Some(_table) = ui.begin_table_with_flags("##mistlog_log_list", 4, flags) else {
        return;
    };

    ui.table_setup_scroll_freeze(0, 1);
    ui.table_setup_column_with(TableColumnSetup {
        name: "Time",
        flags: TableColumnFlags::WIDTH_FIXED
            | TableColumnFlags::DEFAULT_SORT
            | TableColumnFlags::PREFER_SORT_DESCENDING,
        init_width_or_weight: sortable_column_init_width(ui, "Time", &["00-00 00:00", "-- --:--"]),
        ..TableColumnSetup::new("Time")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Boss",
        flags: TableColumnFlags::WIDTH_STRETCH,
        init_width_or_weight: 1.0,
        ..TableColumnSetup::new("Boss")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Dur",
        flags: TableColumnFlags::WIDTH_FIXED | TableColumnFlags::PREFER_SORT_DESCENDING,
        init_width_or_weight: sortable_column_init_width(ui, "Dur", &["000:00"]),
        ..TableColumnSetup::new("Dur")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Res",
        flags: TableColumnFlags::WIDTH_FIXED | TableColumnFlags::PREFER_SORT_ASCENDING,
        init_width_or_weight: sortable_column_init_width(ui, "Res", &["KILL", "WIPE"]),
        ..TableColumnSetup::new("Res")
    });
    ui.table_headers_row();

    if let Some(specs_mut) = ui.table_sort_specs_mut() {
        specs_mut.conditional_sort(|specs| {
            if let Some(spec) = specs.iter().next() {
                state.sort_col = spec.column_idx();
                state.sort_asc = spec.sort_direction() == Some(TableSortDirection::Ascending);
            }
        });
    }

    state.refresh_cache(&snap.archive_entries);
    let total_rows = i32::try_from(state.sorted_indices.len()).unwrap_or(i32::MAX);
    let mut clipper = ListClipper::new(total_rows).begin(ui);

    while clipper.step() {
        let start = usize::try_from(clipper.display_start().max(0)).unwrap_or(0);
        let end = usize::try_from(clipper.display_end().max(0))
            .unwrap_or(state.sorted_indices.len())
            .min(state.sorted_indices.len());

        for &entry_idx in &state.sorted_indices[start..end] {
            if let Some(entry) = snap.archive_entries.get(entry_idx) {
                render_log_row(ui, entry, entry_idx, snap);
            }
        }
    }
}

fn render_log_row(ui: &Ui<'_>, entry: &ArchiveEntry, entry_idx: usize, snap: &UiSnapshot) {
    ui.table_next_row();

    // Col 0: Time (full-row clickable selectable, no context menu delete)
    ui.table_next_column();
    let row_pos = ui.cursor_screen_pos();
    let row_h = ui.text_line_height_with_spacing();
    let is_selected = snap.active_key.as_ref() == Some(&entry.key);
    let time_str = format_compact_time(entry.timestamp, entry.modified_unix_secs);
    let label = format!("{time_str}##row_{entry_idx}");
    if Selectable::new(&label)
        .selected(is_selected)
        .span_all_columns(true)
        .build(ui)
    {
        send_command(EngineCommand::SelectLog(entry.key.clone()));
    }
    if ui.is_item_hovered() {
        render_log_tooltip(ui, entry);
    }
    if is_selected {
        ui.get_window_draw_list()
            .add_rect(
                [row_pos[0] - 4.0, row_pos[1] - 1.0],
                [row_pos[0] - 1.0, row_pos[1] + row_h - 1.0],
                COLOR_ACCENT_HOVER,
            )
            .filled(true)
            .build();
    }

    // Col 1: Boss (plain EI fightName + subtle gold dot when pinned)
    ui.table_next_column();
    if entry.pinned {
        let dot_origin = ui.cursor_screen_pos();
        let line_h = ui.text_line_height();
        ui.dummy([7.0, line_h]);
        ui.get_window_draw_list()
            .add_circle(
                [dot_origin[0] + 2.5, dot_origin[1] + line_h * 0.5],
                2.5,
                COLOR_WARN,
            )
            .num_segments(12)
            .filled(true)
            .build();
        ui.same_line_with_spacing(0.0, 3.0);
    }
    ui.text(&entry.boss_name);

    // Col 2: Duration (right-aligned)
    ui.table_next_column();
    let dur_text = entry
        .display_duration_ms()
        .map_or_else(|| "-".to_owned(), |(ms, _)| format_duration_mmss(ms));
    render_table_text_right(ui, &dur_text, COLOR_TEXT_MUTED);

    // Col 3: Result (spinner while parsing, KILL / XX% / WIPE / -)
    ui.table_next_column();
    if snap.parsing_key.as_ref() == Some(&entry.key) {
        let avail = ui.content_region_avail()[0];
        if avail > 12.0 {
            let cur = ui.cursor_pos();
            ui.set_cursor_pos([cur[0] + (avail - 11.0).max(0.0), cur[1] + 1.0]);
        }
        render_spinner(ui, 5.2, 1.5, [0.45, 0.78, 1.0, 1.0]);
    } else if let Some(outcome) = &entry.outcome {
        let res = format_res_cell(outcome);
        let color = if outcome.success {
            COLOR_KILL
        } else {
            COLOR_WIPE
        };
        render_table_text_right(ui, res, color);
    } else if entry.parse_error.is_some() {
        render_table_text_right(ui, "N/A", COLOR_TEXT_MUTED);
    } else {
        render_table_text_right(ui, "-", COLOR_TEXT_MUTED);
    }
}

fn render_log_tooltip(ui: &Ui<'_>, entry: &ArchiveEntry) {
    let ts = format_full_time(entry.timestamp, None);
    let size_kb = entry.size_bytes / 1024;
    let dur = entry.display_duration_ms().map_or_else(
        || "Unknown".to_owned(),
        |(ms, exact)| {
            if exact {
                format_duration_mmss(ms)
            } else {
                format!("~{}", format_duration_mmss(ms))
            }
        },
    );
    let outcome = entry.outcome.as_ref().map_or_else(
        || {
            entry.parse_error.as_ref().map_or_else(
                || "Unparsed".to_owned(),
                |err| format!("Unparseable ({err})"),
            )
        },
        |o| {
            if o.success {
                "KILL".to_owned()
            } else {
                match (o.wipe_phase_name.as_deref(), o.wipe_hp_percent) {
                    (Some(phase), Some(hp)) => format!("WIPE in {phase} ({hp:.1}% HP)"),
                    (Some(phase), None) => format!("WIPE in {phase}"),
                    (None, Some(hp)) => format!("WIPE ({hp:.1}% HP left)"),
                    (None, None) => "WIPE".to_owned(),
                }
            }
        },
    );

    let pinned_line = if entry.pinned {
        "\nPinned (protected from deletion)"
    } else {
        ""
    };
    let uploaded_line = if entry.dps_report_url.is_some() {
        "\ndps.report: Uploaded"
    } else {
        ""
    };
    let wingman_line = if entry.wingman_imported || entry.wingman_url.is_some() {
        "\nWingman: Uploaded"
    } else {
        ""
    };
    ui.tooltip_text(format!(
        "{}\n{ts} | {}\nDuration: {dur} | Size: {size_kb} KB\nResult: {outcome}{pinned_line}{uploaded_line}{wingman_line}",
        entry.boss_name, entry.category
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_CATEGORIES: [EncounterCategory; 7] = [
        EncounterCategory::Raid,
        EncounterCategory::Strike,
        EncounterCategory::Fractal,
        EncounterCategory::WvW,
        EncounterCategory::Convergence,
        EncounterCategory::Golem,
        EncounterCategory::Other,
    ];

    #[test]
    fn default_filters_select_all_categories() {
        let state = SidebarState::default();
        assert!(!state.any_filtered());
        assert!(!state.none_selected());
        assert_eq!(state.filter_mask(), 0b1111);
        for category in ALL_CATEGORIES {
            assert!(state.matches_category(category));
        }
    }

    #[test]
    fn unchecking_category_hides_only_matching_categories() {
        let state = SidebarState {
            show_raids: false,
            ..Default::default()
        };

        assert!(state.any_filtered());
        assert!(!state.none_selected());
        assert!(!state.matches_category(EncounterCategory::Raid));
        assert!(!state.matches_category(EncounterCategory::Strike));
        assert!(state.matches_category(EncounterCategory::Fractal));
        assert!(state.matches_category(EncounterCategory::WvW));
        assert!(state.matches_category(EncounterCategory::Convergence));
        assert!(state.matches_category(EncounterCategory::Golem));
        assert!(state.matches_category(EncounterCategory::Other));
    }

    #[test]
    fn single_selected_category_matches_only_that_group() {
        let state = SidebarState {
            show_raids: false,
            show_fractals: true,
            show_wvw: false,
            show_other: false,
            ..Default::default()
        };

        assert!(state.any_filtered());
        assert!(!state.none_selected());
        assert!(state.matches_category(EncounterCategory::Fractal));
        assert!(!state.matches_category(EncounterCategory::Raid));
        assert!(!state.matches_category(EncounterCategory::Strike));
        assert!(!state.matches_category(EncounterCategory::WvW));
        assert!(!state.matches_category(EncounterCategory::Convergence));
        assert!(!state.matches_category(EncounterCategory::Golem));
        assert!(!state.matches_category(EncounterCategory::Other));
    }

    #[test]
    fn all_unselected_matches_nothing_and_flags_none_selected() {
        let state = SidebarState {
            show_raids: false,
            show_fractals: false,
            show_wvw: false,
            show_other: false,
            ..Default::default()
        };

        assert!(state.any_filtered());
        assert!(state.none_selected());
        assert_eq!(state.filter_mask(), 0);
        for category in ALL_CATEGORIES {
            assert!(!state.matches_category(category));
        }
    }

    #[test]
    fn reset_filters_reselects_all_categories() {
        let mut state = SidebarState {
            show_raids: false,
            show_fractals: false,
            show_wvw: false,
            show_other: false,
            ..Default::default()
        };

        state.reset_filters();
        assert!(!state.any_filtered());
        assert!(!state.none_selected());
        assert_eq!(state.filter_mask(), 0b1111);
        for category in ALL_CATEGORIES {
            assert!(state.matches_category(category));
        }
    }
}
