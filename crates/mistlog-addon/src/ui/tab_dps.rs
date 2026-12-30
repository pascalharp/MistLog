use mistlog_core::{CompactReport, PlayerInfo, PlayerPhaseStats};
use nexus::imgui::{
    Image, TableBgTarget, TableColumnFlags, TableColumnSetup, TableFlags, TableRowFlags,
    TableSortDirection, Ui,
};

use crate::format::{format_down_death_tag, format_u64_thousands};
use crate::textures::profession_texture;
use crate::ui::widgets::{COLOR_TEXT_MUTED, COLOR_WARN, COLOR_WIPE};

const DPS_COL_SUB: usize = 0;
const DPS_COL_PLAYER: usize = 1;
const DPS_COL_TARGET: usize = 2;
const DPS_COL_CLEAVE: usize = 3;
const DPS_COL_BREAKBAR: usize = 4;

const SPEC_ICON_SIZE: [f32; 2] = [18.0, 18.0];

#[derive(Debug)]
pub struct DpsTabState {
    sort_col: usize,
    sort_asc: bool,
}

impl Default for DpsTabState {
    fn default() -> Self {
        Self {
            sort_col: DPS_COL_TARGET,
            sort_asc: false,
        }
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

fn display_player_name(player: &PlayerInfo, show_account_names: bool) -> &str {
    if show_account_names && !player.account.is_empty() {
        player.account.as_str()
    } else {
        player.name.as_str()
    }
}

pub fn render_dps_tab(
    ui: &Ui<'_>,
    state: &mut DpsTabState,
    report: &CompactReport,
    phase_idx: usize,
    show_dps_bars: bool,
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
    render_dps_header_row(ui);

    if let Some(specs_mut) = ui.table_sort_specs_mut() {
        specs_mut.conditional_sort(|specs| {
            if let Some(spec) = specs.iter().next() {
                state.sort_col = spec.column_idx();
                state.sort_asc = spec.sort_direction() == Some(TableSortDirection::Ascending);
            }
        });
    }

    let mut rows: Vec<&PlayerPhaseStats> = phase.players.iter().collect();
    let sort_col = state.sort_col;
    let sort_asc = state.sort_asc;
    rows.sort_by(|a, b| {
        let pa = report.players.get(a.player_index);
        let pb = report.players.get(b.player_index);
        let ord = match sort_col {
            DPS_COL_SUB => pa.map(|p| p.group).cmp(&pb.map(|p| p.group)),
            DPS_COL_PLAYER => pa
                .map(|p| display_player_name(p, show_account_names).to_ascii_lowercase())
                .cmp(&pb.map(|p| display_player_name(p, show_account_names).to_ascii_lowercase())),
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
        render_dps_row(ui, player, st, bb, bar_end_x, is_self, show_account_names);
    }

    render_dps_total_row(
        ui,
        table_x0,
        table_w,
        total_target,
        total_cleave,
        total_breakbar,
    );
}

fn render_dps_header_row(ui: &Ui<'_>) {
    ui.table_next_row_with_flags(TableRowFlags::HEADERS);
    let headers: [(&str, Option<&str>); 5] = [
        ("Sub", None),
        ("Player", None),
        ("Target DPS", None),
        ("Cleave DPS", None),
        ("Breakbar", Some("Total defiance bar (CC) damage")),
    ];
    for (label, tooltip) in headers {
        ui.table_next_column();
        ui.table_header(label);
        if let Some(tip) = tooltip
            && ui.is_item_hovered()
        {
            ui.tooltip_text(tip);
        }
    }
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
        init_width_or_weight: 98.0,
        ..TableColumnSetup::new("Target DPS")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Cleave DPS",
        flags: TableColumnFlags::WIDTH_FIXED | TableColumnFlags::PREFER_SORT_DESCENDING,
        init_width_or_weight: 96.0,
        ..TableColumnSetup::new("Cleave DPS")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Breakbar",
        flags: TableColumnFlags::WIDTH_FIXED | TableColumnFlags::PREFER_SORT_DESCENDING,
        init_width_or_weight: 86.0,
        ..TableColumnSetup::new("Breakbar")
    });
}

fn render_dps_row(
    ui: &Ui<'_>,
    player: &PlayerInfo,
    st: &PlayerPhaseStats,
    breakbar: u64,
    bar_end_x: Option<f32>,
    is_self: bool,
    show_account_names: bool,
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

    // Col 1: Spec icon + Player/Account name
    ui.table_next_column();
    if let Some((end_x, bar_color)) = bar {
        draw_cell_bar_slice(ui, end_x, row_h, bar_color);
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
            "{} | {}\nPower: {} | Condi: {}\nDowns: {} | Deaths: {}",
            player.profession,
            secondary_name,
            format_u64_thousands(u64::from(st.target_power_dps)),
            format_u64_thousands(u64::from(st.target_condi_dps)),
            st.downs,
            st.deaths
        ));
    }
    if let Some((tag, is_dead)) = format_down_death_tag(st.downs, st.deaths) {
        ui.same_line_with_spacing(0.0, 6.0);
        let tag_color = if is_dead { COLOR_WIPE } else { COLOR_WARN };
        ui.text_colored(tag_color, tag);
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

fn render_dps_total_row(
    ui: &Ui<'_>,
    table_x0: f32,
    table_w: f32,
    total_target: u64,
    total_cleave: u64,
    total_breakbar: u64,
) {
    ui.table_next_row();
    ui.table_set_bg_color(TableBgTarget::ROW_BG0, [0.18, 0.21, 0.26, 0.95]);

    ui.table_next_column();
    let row_top = ui.cursor_screen_pos()[1] - 2.0;
    ui.get_window_draw_list()
        .add_line(
            [table_x0, row_top],
            [table_x0 + table_w, row_top],
            [0.36, 0.40, 0.48, 0.85],
        )
        .thickness(1.0)
        .build();
    render_centered_cell_text(ui, "All", [0.86, 0.88, 0.92, 1.0]);

    ui.table_next_column();
    ui.text_colored([0.98, 0.99, 1.0, 1.0], "Squad Total");

    ui.table_next_column();
    render_right_aligned(
        ui,
        &format_u64_thousands(total_target),
        [0.98, 0.99, 1.0, 1.0],
    );

    ui.table_next_column();
    render_right_aligned(
        ui,
        &format_u64_thousands(total_cleave),
        [0.86, 0.88, 0.92, 1.0],
    );

    ui.table_next_column();
    render_right_aligned(
        ui,
        &format_u64_thousands(total_breakbar),
        [0.86, 0.88, 0.92, 1.0],
    );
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
