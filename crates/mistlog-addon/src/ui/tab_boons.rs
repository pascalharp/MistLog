use std::cmp::Ordering;

use mistlog_core::{
    CompactReport, CoreBoons, PhaseSubgroupBoons, PlayerInfo, PlayerPhaseStats,
    SubgroupBoonSummary, phase_subgroup_boons,
};
use nexus::imgui::{
    Image, StyleColor, TableBgTarget, TableColumnFlags, TableColumnSetup, TableFlags,
    TableRowFlags, TableSortDirection, Ui,
};

use crate::format::{
    BoonThreshold, boon_threshold, cmp_ascii_case_insensitive, format_boon_exact,
    format_boon_percent, format_boon_stacks, format_duration_long,
};
use crate::textures::{BoonIcon, boon_texture, profession_texture};
use crate::ui::widgets::{
    COLOR_TEXT_MUTED, COLOR_WARN, COLOR_WIPE, draw_cell_top_divider, render_table_text_centered,
    sortable_column_init_width,
};

const BOONS_COL_SUB: usize = 0;
const BOONS_COL_PLAYER: usize = 1;
const BOONS_COL_FIRST_BOON: usize = 2;
const BOONS_TABLE_COLS: usize = 2 + BoonIcon::ALL.len();

const SPEC_ICON_SIZE: [f32; 2] = [18.0, 18.0];
const SUB_AVG_ROW_BG: [f32; 4] = [0.16, 0.19, 0.24, 0.92];
const SQUAD_AVG_ROW_BG: [f32; 4] = [0.20, 0.23, 0.29, 0.98];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoonMode {
    Active,
    Total,
}

impl BoonMode {
    fn from_use_active(use_active: bool) -> Self {
        if use_active {
            Self::Active
        } else {
            Self::Total
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoonRowStyle {
    Player,
    SubAvg,
    SquadAvg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowDivider {
    None,
    Top,
}

#[derive(Debug)]
pub struct BoonsTabState {
    pub use_active: bool,
    sort_col: usize,
    sort_asc: bool,
    cached_key: Option<(usize, usize)>,
    cached_active: PhaseSubgroupBoons,
    cached_total: PhaseSubgroupBoons,
}

impl Default for BoonsTabState {
    fn default() -> Self {
        Self {
            use_active: true,
            sort_col: BOONS_COL_SUB,
            sort_asc: true,
            cached_key: None,
            cached_active: PhaseSubgroupBoons::default(),
            cached_total: PhaseSubgroupBoons::default(),
        }
    }
}

impl BoonsTabState {
    fn refresh_cache(&mut self, report: &CompactReport, phase_idx: usize) {
        let key = (std::ptr::from_ref(report) as usize, phase_idx);
        if self.cached_key != Some(key) {
            self.cached_active = phase_subgroup_boons(report, phase_idx, true);
            self.cached_total = phase_subgroup_boons(report, phase_idx, false);
            self.cached_key = Some(key);
        }
    }
}

fn boon_value(boons: &CoreBoons, boon: BoonIcon) -> f32 {
    match boon {
        BoonIcon::Quickness => boons.quickness,
        BoonIcon::Alacrity => boons.alacrity,
        BoonIcon::Might => boons.might,
        BoonIcon::Fury => boons.fury,
        BoonIcon::Protection => boons.protection,
        BoonIcon::Stability => boons.stability,
        BoonIcon::Aegis => boons.aegis,
        BoonIcon::Regeneration => boons.regeneration,
        BoonIcon::Vigor => boons.vigor,
        BoonIcon::Resolution => boons.resolution,
        BoonIcon::Swiftness => boons.swiftness,
        BoonIcon::Resistance => boons.resistance,
    }
}

fn boon_threshold_hint(boon: BoonIcon) -> Option<&'static str> {
    match boon {
        BoonIcon::Quickness | BoonIcon::Alacrity => Some("Target: >=90% (warn <90%, low <75%)"),
        BoonIcon::Might => Some("Target: >=22.0 stacks (warn <22.0, low <18.0)"),
        BoonIcon::Fury | BoonIcon::Protection => Some("Target: >=85% (warn <85%, low <70%)"),
        BoonIcon::Stability
        | BoonIcon::Aegis
        | BoonIcon::Regeneration
        | BoonIcon::Vigor
        | BoonIcon::Resolution
        | BoonIcon::Swiftness
        | BoonIcon::Resistance => None,
    }
}

fn display_player_name(player: &PlayerInfo, show_account_names: bool) -> &str {
    if show_account_names && !player.account.is_empty() {
        player.account.as_str()
    } else {
        player.name.as_str()
    }
}

fn sanitize_boon_f32(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

pub fn render_boons_tab(
    ui: &Ui<'_>,
    state: &mut BoonsTabState,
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

    let flags = TableFlags::SORTABLE
        | TableFlags::RESIZABLE
        | TableFlags::ROW_BG
        | TableFlags::NO_BORDERS_IN_BODY
        | TableFlags::SCROLL_X
        | TableFlags::SCROLL_Y;

    let _border_col = ui.push_style_color(StyleColor::TableBorderStrong, [0.24, 0.26, 0.30, 0.45]);
    let Some(_table) = ui.begin_table_with_flags("##mistlog_boons_table", BOONS_TABLE_COLS, flags)
    else {
        return;
    };

    ui.table_setup_scroll_freeze(2, 1);
    setup_boons_table_columns(ui);
    render_boons_header_row(ui, state.sort_col, state.use_active);

    if let Some(specs_mut) = ui.table_sort_specs_mut() {
        specs_mut.conditional_sort(|specs| {
            if let Some(spec) = specs.iter().next() {
                state.sort_col = spec.column_idx();
                state.sort_asc = spec.sort_direction() == Some(TableSortDirection::Ascending);
            }
        });
    }

    let table_hovered = ui.is_window_hovered();
    let mode = BoonMode::from_use_active(state.use_active);
    let mut rows: Vec<&PlayerPhaseStats> = phase.players.iter().collect();
    sort_boon_rows(
        &mut rows,
        report,
        state.sort_col,
        state.sort_asc,
        mode,
        show_account_names,
    );

    let mut prev_group: Option<i32> = None;
    for st in &rows {
        let Some(player) = report.players.get(st.player_index) else {
            continue;
        };
        let divider =
            if state.sort_col == BOONS_COL_SUB && prev_group.is_some_and(|g| g != player.group) {
                RowDivider::Top
            } else {
                RowDivider::None
            };
        prev_group = Some(player.group);
        let is_self = !report.encounter.recorded_by.is_empty()
            && player
                .name
                .eq_ignore_ascii_case(&report.encounter.recorded_by);
        render_boon_player_row(
            ui,
            player,
            st,
            mode,
            divider,
            is_self,
            show_account_names,
            table_hovered,
        );
    }

    state.refresh_cache(report, phase_idx);
    render_boon_footer_rows(
        ui,
        &state.cached_active,
        &state.cached_total,
        mode,
        table_hovered,
    );
}

fn sort_boon_rows(
    rows: &mut [&PlayerPhaseStats],
    report: &CompactReport,
    sort_col: usize,
    sort_asc: bool,
    mode: BoonMode,
    show_account_names: bool,
) {
    rows.sort_by(|a, b| {
        let pa = report.players.get(a.player_index);
        let pb = report.players.get(b.player_index);
        let ord = match sort_col {
            BOONS_COL_SUB => pa.map(|p| p.group).cmp(&pb.map(|p| p.group)),
            BOONS_COL_PLAYER => match (pa, pb) {
                (Some(a_p), Some(b_p)) => cmp_ascii_case_insensitive(
                    display_player_name(a_p, show_account_names),
                    display_player_name(b_p, show_account_names),
                ),
                (Some(_), None) => Ordering::Greater,
                (None, Some(_)) => Ordering::Less,
                (None, None) => Ordering::Equal,
            },
            col => col
                .checked_sub(BOONS_COL_FIRST_BOON)
                .and_then(|idx| BoonIcon::ALL.get(idx).copied())
                .map_or(Ordering::Equal, |boon| {
                    let ba = match mode {
                        BoonMode::Active => &a.boons_active,
                        BoonMode::Total => &a.boons_total,
                    };
                    let bb = match mode {
                        BoonMode::Active => &b.boons_active,
                        BoonMode::Total => &b.boons_total,
                    };
                    sanitize_boon_f32(boon_value(ba, boon))
                        .total_cmp(&sanitize_boon_f32(boon_value(bb, boon)))
                }),
        };
        let directed = if sort_asc { ord } else { ord.reverse() };
        directed.then_with(|| b.target_dps.cmp(&a.target_dps))
    });
}

fn setup_boons_table_columns(ui: &Ui<'_>) {
    ui.table_setup_column_with(TableColumnSetup {
        name: "Sub",
        flags: TableColumnFlags::WIDTH_FIXED
            | TableColumnFlags::DEFAULT_SORT
            | TableColumnFlags::PREFER_SORT_ASCENDING,
        init_width_or_weight: sortable_column_init_width(ui, "Sub", &["All", "10"]),
        ..TableColumnSetup::new("Sub")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Player",
        flags: TableColumnFlags::WIDTH_FIXED,
        init_width_or_weight: (ui.current_font_size() * 9.8).max(148.0).ceil(),
        ..TableColumnSetup::new("Player")
    });

    let boon_col_w = (ui.calc_text_size("100%")[0] + 10.0)
        .max((ui.current_font_size() * 0.65).ceil() + 26.0)
        .ceil();
    for boon in BoonIcon::ALL {
        let label = boon.label();
        ui.table_setup_column_with(TableColumnSetup {
            name: label,
            flags: TableColumnFlags::WIDTH_FIXED
                | TableColumnFlags::NO_RESIZE
                | TableColumnFlags::PREFER_SORT_DESCENDING
                | TableColumnFlags::NO_HEADER_WIDTH,
            init_width_or_weight: boon_col_w,
            ..TableColumnSetup::new(label)
        });
    }
}

fn render_boons_header_row(ui: &Ui<'_>, sort_col: usize, use_active: bool) {
    ui.table_next_row_with_flags(TableRowFlags::HEADERS);

    ui.table_next_column();
    ui.table_header("Sub");

    ui.table_next_column();
    ui.table_header("Player");

    let mode_label = if use_active {
        "Active (while alive)"
    } else {
        "Total (full phase)"
    };

    for (idx, boon) in BoonIcon::ALL.iter().copied().enumerate() {
        let col_idx = BOONS_COL_FIRST_BOON + idx;
        ui.table_next_column();
        let hdr_id = format!("##boon_hdr_{col_idx}");
        ui.table_header(&hdr_id);

        let rect_min = ui.item_rect_min();
        let rect_max = ui.item_rect_max();
        let hovered = ui.is_item_hovered();

        let cell_h = (rect_max[1] - rect_min[1]).max(1.0);
        let icon_size = (cell_h - 2.0).clamp(16.0, 20.0);
        let shift_x = if sort_col == col_idx { -5.0 } else { 0.0 };
        let cx = f32::midpoint(rect_min[0], rect_max[0]) + shift_x;
        let cy = f32::midpoint(rect_min[1], rect_max[1]);
        let half = icon_size * 0.5;
        let p_min = [cx - half, cy - half];
        let p_max = [cx + half, cy + half];

        if let Some(tex_id) = boon_texture(boon) {
            ui.get_window_draw_list()
                .add_image(tex_id, p_min, p_max)
                .build();
        } else {
            let short = boon.short_label();
            let sz = ui.calc_text_size(short);
            let tx = (cx - sz[0] * 0.5).max(rect_min[0]);
            let ty = cy - sz[1] * 0.5;
            ui.get_window_draw_list()
                .add_text([tx, ty], [0.92, 0.94, 0.97, 1.0], short);
        }

        if hovered {
            if let Some(hint) = boon_threshold_hint(boon) {
                ui.tooltip_text(format!(
                    "{}\n{}\n{mode_label}\n{hint}",
                    boon.label(),
                    boon.unit_description()
                ));
            } else {
                ui.tooltip_text(format!(
                    "{}\n{}\n{mode_label}",
                    boon.label(),
                    boon.unit_description()
                ));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_boon_player_row(
    ui: &Ui<'_>,
    player: &PlayerInfo,
    st: &PlayerPhaseStats,
    mode: BoonMode,
    divider: RowDivider,
    is_self: bool,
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

    // Col 1: Spec icon + Player/Account name
    ui.table_next_column();
    if divider == RowDivider::Top {
        draw_cell_top_divider(ui);
    }
    if let Some(tex_id) = profession_texture(&player.profession) {
        Image::new(tex_id, SPEC_ICON_SIZE).build(ui);
        ui.same_line_with_spacing(0.0, 5.0);
    }
    let primary_name = display_player_name(player, show_account_names);
    let secondary_name = if show_account_names && !player.account.is_empty() {
        player.name.as_str()
    } else {
        player.account.as_str()
    };
    if is_self {
        ui.text_colored([1.0, 0.96, 0.78, 1.0], primary_name);
    } else {
        ui.text(primary_name);
    }
    if ui.is_item_hovered() {
        ui.tooltip_text(format!(
            "{} | {}\nActive time: {}",
            player.profession,
            secondary_name,
            format_duration_long(st.active_time_ms)
        ));
    }

    // Cols 2..14: 12 boons
    for boon in BoonIcon::ALL {
        let active_val = boon_value(&st.boons_active, boon);
        let total_val = boon_value(&st.boons_total, boon);
        render_boon_value_cell(
            ui,
            boon,
            active_val,
            total_val,
            mode,
            BoonRowStyle::Player,
            divider,
            table_hovered,
        );
    }
}

fn render_boon_footer_rows(
    ui: &Ui<'_>,
    active_summary: &PhaseSubgroupBoons,
    total_summary: &PhaseSubgroupBoons,
    mode: BoonMode,
    table_hovered: bool,
) {
    if active_summary.subgroups.is_empty() {
        return;
    }

    let mut divider = RowDivider::Top;
    if active_summary.subgroups.len() > 1 {
        for sub_active in &active_summary.subgroups {
            let sub_total = total_summary
                .subgroups
                .iter()
                .find(|s| s.group == sub_active.group)
                .map_or(&sub_active.average, |s: &SubgroupBoonSummary| &s.average);
            let sub_str = sub_active.group.to_string();
            let avg_label = format!("Sub {} Avg", sub_active.group);
            render_boon_avg_row(
                ui,
                &sub_str,
                &avg_label,
                &sub_active.average,
                sub_total,
                mode,
                BoonRowStyle::SubAvg,
                divider,
                table_hovered,
            );
            divider = RowDivider::None;
        }
    }

    render_boon_avg_row(
        ui,
        "All",
        "Squad Avg",
        &active_summary.squad_average,
        &total_summary.squad_average,
        mode,
        BoonRowStyle::SquadAvg,
        divider,
        table_hovered,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_boon_avg_row(
    ui: &Ui<'_>,
    col0_text: &str,
    col1_text: &str,
    active_boons: &CoreBoons,
    total_boons: &CoreBoons,
    mode: BoonMode,
    row_style: BoonRowStyle,
    divider: RowDivider,
    table_hovered: bool,
) {
    ui.table_next_row();
    let (row_bg, text_color) = match row_style {
        BoonRowStyle::SquadAvg => (SQUAD_AVG_ROW_BG, [0.98, 0.99, 1.0, 1.0]),
        BoonRowStyle::SubAvg | BoonRowStyle::Player => (SUB_AVG_ROW_BG, [0.86, 0.88, 0.92, 1.0]),
    };
    ui.table_set_bg_color(TableBgTarget::ROW_BG0, row_bg);

    ui.table_next_column();
    if divider == RowDivider::Top {
        draw_cell_top_divider(ui);
    }
    render_table_text_centered(ui, col0_text, text_color);

    ui.table_next_column();
    if divider == RowDivider::Top {
        draw_cell_top_divider(ui);
    }
    ui.text_colored(text_color, col1_text);

    for boon in BoonIcon::ALL {
        let active_val = boon_value(active_boons, boon);
        let total_val = boon_value(total_boons, boon);
        render_boon_value_cell(
            ui,
            boon,
            active_val,
            total_val,
            mode,
            row_style,
            divider,
            table_hovered,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_boon_value_cell(
    ui: &Ui<'_>,
    boon: BoonIcon,
    active_val: f32,
    total_val: f32,
    mode: BoonMode,
    row_style: BoonRowStyle,
    divider: RowDivider,
    table_hovered: bool,
) {
    ui.table_next_column();
    if divider == RowDivider::Top {
        draw_cell_top_divider(ui);
    }

    let val = match mode {
        BoonMode::Active => active_val,
        BoonMode::Total => total_val,
    };

    let is_zero = if boon.is_stacking() {
        !val.is_finite() || val < 0.05
    } else {
        !val.is_finite() || val < 0.5
    };
    let text_color = if is_zero {
        COLOR_TEXT_MUTED
    } else {
        match boon_threshold(boon, val) {
            BoonThreshold::Low => COLOR_WIPE,
            BoonThreshold::Warn => COLOR_WARN,
            BoonThreshold::Ok if row_style == BoonRowStyle::SquadAvg => [0.98, 0.99, 1.0, 1.0],
            BoonThreshold::Ok => [0.92, 0.94, 0.97, 1.0],
        }
    };

    let text = if boon.is_stacking() {
        format_boon_stacks(val)
    } else {
        format_boon_percent(val)
    };

    let cell_pos = ui.cursor_screen_pos();
    let avail = ui.content_region_avail()[0];
    let row_h = ui.frame_height().max(20.0);
    render_table_text_centered(ui, &text, text_color);

    if table_hovered
        && ui.is_mouse_hovering_rect(
            [cell_pos[0] - 4.0, cell_pos[1] - 2.0],
            [cell_pos[0] + avail + 4.0, cell_pos[1] + row_h + 2.0],
        )
    {
        ui.tooltip_text(format!(
            "{}\nActive: {} | Total: {}",
            boon.label(),
            format_boon_exact(boon, active_val),
            format_boon_exact(boon, total_val),
        ));
    }
}
