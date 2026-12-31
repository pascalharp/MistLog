use std::cmp::Ordering;

use mistlog_core::{
    CompactReport, MechanicSeverity, PhaseMechanicRow, PlayerInfo, PlayerPhaseStats,
    phase_mechanic_counts,
};
use nexus::imgui::{
    Image, StyleColor, TableColumnFlags, TableColumnSetup, TableFlags, TableRowFlags,
    TableSortDirection, Ui,
};

use crate::format::{
    cmp_ascii_case_insensitive, format_collapsed_timestamps, format_duration_long,
    format_u64_thousands,
};
use crate::textures::profession_texture;
use crate::ui::widgets::{
    COLOR_TEXT_MUTED, draw_cell_top_divider, phase_chip, render_table_text_centered,
    sortable_column_init_width,
};

const MAX_MECH_COLS: usize = 62;
const SPEC_ICON_SIZE: [f32; 2] = [18.0, 18.0];
const HEADER_BORDER_COLOR: [f32; 4] = [0.24, 0.26, 0.30, 0.45];

const MATRIX_COL_SUB: usize = 0;
const MATRIX_COL_PLAYER: usize = 1;
const MATRIX_COL_FIRST_MECH: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowDivider {
    None,
    Top,
}

#[derive(Debug)]
pub struct MechanicsTabState {
    selected_severity: Option<MechanicSeverity>,
    sort_col: usize,
    sort_asc: bool,
    cached_key: Option<(usize, usize)>,
    cached_rows: Vec<PhaseMechanicRow>,
}

impl Default for MechanicsTabState {
    fn default() -> Self {
        Self {
            selected_severity: None,
            sort_col: MATRIX_COL_SUB,
            sort_asc: true,
            cached_key: None,
            cached_rows: Vec::new(),
        }
    }
}

impl MechanicsTabState {
    pub fn reset_selection(&mut self) {
        self.selected_severity = None;
        self.sort_col = MATRIX_COL_SUB;
        self.sort_asc = true;
    }

    fn refresh_cache(&mut self, report: &CompactReport, phase_idx: usize) {
        let key = (std::ptr::from_ref(report) as usize, phase_idx);
        if self.cached_key != Some(key) {
            self.cached_rows = phase_mechanic_counts(report, phase_idx);
            self.cached_key = Some(key);
        }
    }
}

fn display_player_name(player: &PlayerInfo, show_account_names: bool) -> &str {
    if show_account_names && !player.account.is_empty() {
        player.account.as_str()
    } else {
        player.name.as_str()
    }
}

fn mech_display_name(mech: &PhaseMechanicRow) -> &str {
    let full = mech.full_name.trim();
    if full.is_empty() {
        mech.name.trim()
    } else {
        full
    }
}

fn player_mech_hits(mech: &PhaseMechanicRow, player_index: usize) -> Option<&[i64]> {
    mech.per_player
        .iter()
        .find(|p| p.player_index == player_index)
        .map(|p| p.hit_times_ms.as_slice())
}

pub fn render_mechanics_tab(
    ui: &Ui<'_>,
    state: &mut MechanicsTabState,
    report: &CompactReport,
    phase_idx: usize,
    show_account_names: bool,
) {
    let Some(phase) = report
        .phases
        .get(phase_idx)
        .or_else(|| report.phases.first())
    else {
        ui.text_disabled("No combat phase data available in this report.");
        return;
    };

    state.refresh_cache(report, phase_idx);
    let mut buckets: [Vec<&PhaseMechanicRow>; 5] = Default::default();
    for row in &state.cached_rows {
        if let Some(bucket) = buckets.get_mut(row.severity.index()) {
            bucket.push(row);
        }
    }

    let active_sev = state.selected_severity.unwrap_or_else(|| {
        MechanicSeverity::ALL
            .into_iter()
            .find(|&sev| buckets.get(sev.index()).is_some_and(|b| !b.is_empty()))
            .unwrap_or(MechanicSeverity::Critical)
    });

    if let Some(clicked_sev) = render_severity_tabs(ui, &buckets, active_sev) {
        state.selected_severity = Some(clicked_sev);
        state.sort_col = MATRIX_COL_SUB;
        state.sort_asc = true;
    }

    let active_bucket = buckets
        .get(active_sev.index())
        .map_or(&[][..], Vec::as_slice);
    if active_bucket.is_empty() {
        ui.text_disabled(format!(
            "No {} mechanics recorded in this phase.",
            active_sev.label()
        ));
        return;
    }

    let tier_mechs = &active_bucket[..active_bucket.len().min(MAX_MECH_COLS)];
    let col_count = MATRIX_COL_FIRST_MECH + tier_mechs.len();

    let _border_col = ui.push_style_color(StyleColor::TableBorderStrong, HEADER_BORDER_COLOR);
    let flags = TableFlags::SORTABLE
        | TableFlags::RESIZABLE
        | TableFlags::ROW_BG
        | TableFlags::NO_BORDERS_IN_BODY
        | TableFlags::SCROLL_X
        | TableFlags::SCROLL_Y
        | TableFlags::NO_SAVED_SETTINGS;
    let table_id = format!("##mistlog_mech_matrix_{}_{}", active_sev.index(), col_count);
    let Some(_table) = ui.begin_table_with_flags(&table_id, col_count, flags) else {
        return;
    };

    ui.table_setup_scroll_freeze(2, 1);
    setup_matrix_columns(ui, tier_mechs);
    render_matrix_header_row(ui, tier_mechs);

    if let Some(specs_mut) = ui.table_sort_specs_mut() {
        specs_mut.conditional_sort(|specs| {
            if let Some(spec) = specs.iter().next() {
                state.sort_col = spec.column_idx();
                state.sort_asc = spec.sort_direction() == Some(TableSortDirection::Ascending);
            }
        });
    }

    let table_hovered = ui.is_window_hovered();
    let mut rows: Vec<&PlayerPhaseStats> = phase.players.iter().collect();
    sort_matrix_rows(
        &mut rows,
        report,
        tier_mechs,
        state.sort_col,
        state.sort_asc,
        show_account_names,
    );

    let mut prev_group: Option<i32> = None;
    for st in &rows {
        let Some(player) = report.players.get(st.player_index) else {
            continue;
        };
        let divider =
            if state.sort_col == MATRIX_COL_SUB && prev_group.is_some_and(|g| g != player.group) {
                RowDivider::Top
            } else {
                RowDivider::None
            };
        prev_group = Some(player.group);
        render_matrix_player_row(
            ui,
            report,
            player,
            st,
            tier_mechs,
            divider,
            show_account_names,
            table_hovered,
        );
    }
}

fn render_severity_tabs(
    ui: &Ui<'_>,
    buckets: &[Vec<&PhaseMechanicRow>; 5],
    active_sev: MechanicSeverity,
) -> Option<MechanicSeverity> {
    let mut clicked = None;
    for (idx, sev) in MechanicSeverity::ALL.into_iter().enumerate() {
        if idx > 0 {
            ui.same_line_with_spacing(0.0, 4.0);
        }
        let count = buckets.get(sev.index()).map_or(0, Vec::len);
        let label = if count > 0 {
            format!("{} ({count})", sev.label())
        } else {
            sev.label().to_owned()
        };
        let id = format!("##mech_sev_{idx}");
        if phase_chip(ui, &id, &label, sev == active_sev, false) {
            clicked = Some(sev);
        }
    }
    ui.dummy([0.0, 2.0]);
    clicked
}

fn setup_matrix_columns(ui: &Ui<'_>, tier_mechs: &[&PhaseMechanicRow]) {
    ui.table_setup_column_with(TableColumnSetup {
        name: "Sub",
        flags: TableColumnFlags::WIDTH_FIXED
            | TableColumnFlags::NO_RESIZE
            | TableColumnFlags::DEFAULT_SORT
            | TableColumnFlags::PREFER_SORT_ASCENDING,
        init_width_or_weight: sortable_column_init_width(ui, "Sub", &["10"]),
        ..TableColumnSetup::new("Sub")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Player",
        flags: TableColumnFlags::WIDTH_FIXED,
        init_width_or_weight: (ui.current_font_size() * 9.8).max(148.0).ceil(),
        ..TableColumnSetup::new("Player")
    });
    let max_mech_w = (ui.current_font_size() * 14.0).max(185.0);
    for mech in tier_mechs {
        let label = mech_display_name(mech);
        let init_w = sortable_column_init_width(ui, label, &["999"]).clamp(58.0, max_mech_w);
        ui.table_setup_column_with(TableColumnSetup {
            name: label,
            flags: TableColumnFlags::WIDTH_FIXED | TableColumnFlags::PREFER_SORT_DESCENDING,
            init_width_or_weight: init_w,
            ..TableColumnSetup::new(label)
        });
    }
}

fn render_matrix_header_row(ui: &Ui<'_>, tier_mechs: &[&PhaseMechanicRow]) {
    ui.table_next_row_with_flags(TableRowFlags::HEADERS);

    ui.table_next_column();
    ui.table_header("Sub");

    ui.table_next_column();
    ui.table_header("Player");

    for mech in tier_mechs {
        ui.table_next_column();
        let display = mech_display_name(mech);
        ui.table_header(display);
        if ui.is_item_hovered() {
            if mech.description.is_empty() {
                ui.tooltip_text(display);
            } else {
                ui.tooltip_text(format!("{display}\n{}", mech.description));
            }
        }
    }
}

fn sort_matrix_rows(
    rows: &mut [&PlayerPhaseStats],
    report: &CompactReport,
    tier_mechs: &[&PhaseMechanicRow],
    sort_col: usize,
    sort_asc: bool,
    show_account_names: bool,
) {
    let tier_total = |player_index: usize| -> usize {
        tier_mechs
            .iter()
            .map(|m| player_mech_hits(m, player_index).map_or(0, <[i64]>::len))
            .sum()
    };

    rows.sort_by(|a, b| {
        let pa = report.players.get(a.player_index);
        let pb = report.players.get(b.player_index);
        let ord = match sort_col {
            MATRIX_COL_SUB => pa.map(|p| p.group).cmp(&pb.map(|p| p.group)),
            MATRIX_COL_PLAYER => match (pa, pb) {
                (Some(a_p), Some(b_p)) => cmp_ascii_case_insensitive(
                    display_player_name(a_p, show_account_names),
                    display_player_name(b_p, show_account_names),
                ),
                (Some(_), None) => Ordering::Greater,
                (None, Some(_)) => Ordering::Less,
                (None, None) => Ordering::Equal,
            },
            col => col
                .checked_sub(MATRIX_COL_FIRST_MECH)
                .and_then(|idx| tier_mechs.get(idx))
                .map_or(Ordering::Equal, |mech| {
                    let ha = player_mech_hits(mech, a.player_index).map_or(0, <[i64]>::len);
                    let hb = player_mech_hits(mech, b.player_index).map_or(0, <[i64]>::len);
                    ha.cmp(&hb)
                }),
        };
        let directed = if sort_asc { ord } else { ord.reverse() };
        directed
            .then_with(|| tier_total(b.player_index).cmp(&tier_total(a.player_index)))
            .then_with(|| b.target_dps.cmp(&a.target_dps))
    });
}

#[allow(clippy::too_many_arguments)]
fn render_matrix_player_row(
    ui: &Ui<'_>,
    report: &CompactReport,
    player: &PlayerInfo,
    st: &PlayerPhaseStats,
    tier_mechs: &[&PhaseMechanicRow],
    divider: RowDivider,
    show_account_names: bool,
    table_hovered: bool,
) {
    ui.table_next_row();

    // Col 0: Sub
    ui.table_next_column();
    if divider == RowDivider::Top {
        draw_cell_top_divider(ui);
    }
    render_table_text_centered(ui, &player.group.to_string(), COLOR_TEXT_MUTED);

    // Col 1: Spec icon + Player
    ui.table_next_column();
    if divider == RowDivider::Top {
        draw_cell_top_divider(ui);
    }
    if let Some(tex_id) = profession_texture(&player.profession) {
        Image::new(tex_id, SPEC_ICON_SIZE).build(ui);
        ui.same_line_with_spacing(0.0, 5.0);
    }
    let is_self = !report.encounter.recorded_by.is_empty()
        && player
            .name
            .eq_ignore_ascii_case(&report.encounter.recorded_by);
    let primary = display_player_name(player, show_account_names);
    if is_self {
        ui.text_colored([1.0, 0.96, 0.78, 1.0], primary);
    } else {
        ui.text(primary);
    }
    if ui.is_item_hovered() {
        let secondary = if show_account_names && !player.account.is_empty() {
            player.name.as_str()
        } else {
            player.account.as_str()
        };
        ui.tooltip_text(format!(
            "{} | {}\nDowns: {} | Deaths: {}\nResurrects: {} ({}) | Damage taken: {}",
            player.profession,
            secondary,
            st.downs,
            st.deaths,
            st.resurrects,
            format_duration_long(st.resurrect_time_ms),
            format_u64_thousands(st.damage_taken)
        ));
    }

    let nonzero_color = [0.92, 0.94, 0.97, 1.0];

    for mech in tier_mechs {
        ui.table_next_column();
        if divider == RowDivider::Top {
            draw_cell_top_divider(ui);
        }
        let cell_pos = ui.cursor_screen_pos();
        let avail = ui.content_region_avail()[0];
        let row_h = ui.frame_height().max(20.0);

        if let Some(hits) = player_mech_hits(mech, st.player_index)
            && !hits.is_empty()
        {
            render_table_text_centered(ui, &hits.len().to_string(), nonzero_color);
            if table_hovered
                && ui.is_mouse_hovering_rect(
                    [cell_pos[0] - 4.0, cell_pos[1] - 2.0],
                    [cell_pos[0] + avail + 4.0, cell_pos[1] + row_h + 2.0],
                )
            {
                let display = mech_display_name(mech);
                let ts = format_collapsed_timestamps(hits, 8);
                if mech.description.is_empty() {
                    ui.tooltip_text(format!("{display}\nHits: {ts}"));
                } else {
                    ui.tooltip_text(format!("{display}\n{}\nHits: {ts}", mech.description));
                }
            }
        } else {
            render_table_text_centered(ui, "-", COLOR_TEXT_MUTED);
        }
    }
}
