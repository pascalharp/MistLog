use std::collections::HashSet;

use mistlog_core::{
    CompactReport, DEFAULT_MECHANIC_WINDOW_MS, DeathEvent, DeathHit, PlayerInfo, TriageIncident,
    TriageIncidentKind, phase_wipe_triage,
};
use nexus::imgui::{
    Image, Selectable, StyleColor, TableBgTarget, TableColumnFlags, TableColumnSetup, TableFlags,
    Ui,
};

use crate::format::{
    CollapsedMechanic, filter_causal_mechanics, format_death_hit_label, format_duration_mmss,
    format_likely_cause, format_relative_ms,
};
use crate::textures::profession_texture;
use crate::ui::widgets::{
    COLOR_ACCENT_HOVER, COLOR_TEXT_MUTED, COLOR_WARN, COLOR_WIPE, draw_disclosure_chevron,
};

const MAX_RECAP_HITS_PER_STAGE: usize = 5;
const SPEC_ICON_SIZE: [f32; 2] = [18.0, 18.0];
const HEADER_BORDER_COLOR: [f32; 4] = [0.24, 0.26, 0.30, 0.45];
const EXPANDED_ROW_BG: [f32; 4] = [0.11, 0.12, 0.15, 0.95];
const TIMELINE_LINE_COLOR: [f32; 4] = [0.30, 0.33, 0.40, 0.65];

#[derive(Debug, Default)]
pub struct DeathsTabState {
    pub deaths_only: bool,
    expanded_incidents: HashSet<(usize, i64)>,
    cached_key: Option<(usize, usize)>,
    cached_incidents: Vec<TriageIncident>,
}

impl DeathsTabState {
    pub fn reset_expansions(&mut self) {
        self.expanded_incidents.clear();
    }

    fn refresh_cache(&mut self, report: &CompactReport, phase_idx: usize) {
        let key = (std::ptr::from_ref(report) as usize, phase_idx);
        if self.cached_key != Some(key) {
            self.cached_incidents =
                phase_wipe_triage(report, phase_idx, usize::MAX, DEFAULT_MECHANIC_WINDOW_MS);
            self.cached_key = Some(key);
        }
    }

    /// Updates memoized triage incidents if needed and returns the count matching `deaths_only`.
    pub fn incident_count(&mut self, report: &CompactReport, phase_idx: usize) -> usize {
        self.refresh_cache(report, phase_idx);
        self.cached_incidents
            .iter()
            .filter(|inc| !self.deaths_only || !matches!(inc.kind, TriageIncidentKind::Downed))
            .count()
    }
}

fn display_player_name(player: &PlayerInfo, show_account_names: bool) -> &str {
    if show_account_names && !player.account.is_empty() {
        player.account.as_str()
    } else {
        player.name.as_str()
    }
}

pub fn render_deaths_tab(
    ui: &Ui<'_>,
    state: &mut DeathsTabState,
    report: &CompactReport,
    phase_idx: usize,
    show_account_names: bool,
) {
    if report
        .phases
        .get(phase_idx)
        .or_else(|| report.phases.first())
        .is_none()
    {
        ui.text_disabled("No combat phase data available in this report.");
        return;
    }

    state.refresh_cache(report, phase_idx);
    let deaths_only = state.deaths_only;
    let filtered: Vec<TriageIncident> = state
        .cached_incidents
        .iter()
        .filter(|inc| !deaths_only || !matches!(inc.kind, TriageIncidentKind::Downed))
        .cloned()
        .collect();

    if filtered.is_empty() {
        ui.text_disabled(if deaths_only {
            "No deaths in this phase."
        } else {
            "No downs or deaths in this phase."
        });
        return;
    }

    let _border_col = ui.push_style_color(StyleColor::TableBorderStrong, HEADER_BORDER_COLOR);
    let flags = TableFlags::RESIZABLE
        | TableFlags::ROW_BG
        | TableFlags::NO_BORDERS_IN_BODY
        | TableFlags::SCROLL_Y;
    let Some(_table) = ui.begin_table_with_flags("##mistlog_deaths_table", 4, flags) else {
        return;
    };

    ui.table_setup_scroll_freeze(0, 1);
    ui.table_setup_column_with(TableColumnSetup {
        name: "Time",
        flags: TableColumnFlags::WIDTH_FIXED | TableColumnFlags::NO_RESIZE,
        init_width_or_weight: (ui.calc_text_size("000:00")[0] + 24.0).ceil(),
        ..TableColumnSetup::new("Time")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Player",
        flags: TableColumnFlags::WIDTH_FIXED,
        init_width_or_weight: (ui.current_font_size() * 9.8).max(148.0).ceil(),
        ..TableColumnSetup::new("Player")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Event",
        flags: TableColumnFlags::WIDTH_FIXED | TableColumnFlags::NO_RESIZE,
        init_width_or_weight: (ui.calc_text_size("Down -> Death")[0] + 12.0).ceil(),
        ..TableColumnSetup::new("Event")
    });
    ui.table_setup_column_with(TableColumnSetup {
        name: "Likely cause",
        flags: TableColumnFlags::WIDTH_STRETCH,
        init_width_or_weight: 1.0,
        ..TableColumnSetup::new("Likely cause")
    });
    ui.table_headers_row();

    for (idx, inc) in filtered.iter().enumerate() {
        render_incident_row(ui, state, report, inc, idx, show_account_names);
    }
}

fn render_incident_row(
    ui: &Ui<'_>,
    state: &mut DeathsTabState,
    report: &CompactReport,
    inc: &TriageIncident,
    row_idx: usize,
    show_account_names: bool,
) {
    let Some(player) = report.players.get(inc.player_index) else {
        return;
    };
    let death = inc.death_index.and_then(|i| report.deaths.get(i));
    let causal_mechs = filter_causal_mechanics(&inc.nearby_mechanics, -3_000, 500);
    let has_details = !causal_mechs.is_empty()
        || death.is_some_and(|d| !d.to_down.is_empty() || !d.to_kill.is_empty());

    let key = (inc.player_index, inc.anchor_time_ms);
    let is_expanded = has_details && state.expanded_incidents.contains(&key);

    ui.table_next_row();

    // Col 0: Vector chevron + fixed-x timestamp (full-row clickable)
    ui.table_next_column();
    let col0_origin = ui.cursor_screen_pos();
    let line_h = ui.text_line_height();
    let row_id = format!("##inc_{row_idx}");
    if Selectable::new(&row_id)
        .selected(is_expanded)
        .span_all_columns(true)
        .build(ui)
        && has_details
        && !state.expanded_incidents.remove(&key)
    {
        state.expanded_incidents.insert(key);
    }
    if ui.is_item_hovered() {
        render_incident_tooltip(ui, inc, has_details);
    }
    if has_details {
        draw_disclosure_chevron(ui, col0_origin, line_h, is_expanded, COLOR_TEXT_MUTED);
    }
    let anchor_ms = u64::try_from(inc.anchor_time_ms.max(0)).unwrap_or(0);
    let time_text = format_duration_mmss(anchor_ms);
    ui.get_window_draw_list().add_text(
        [col0_origin[0] + 14.0, col0_origin[1]],
        [0.92, 0.94, 0.97, 1.0],
        time_text,
    );

    // Col 1: Spec icon + Player
    ui.table_next_column();
    if let Some(tex_id) = profession_texture(&player.profession) {
        Image::new(tex_id, SPEC_ICON_SIZE).build(ui);
        ui.same_line_with_spacing(0.0, 5.0);
    }
    let is_self = !report.encounter.recorded_by.is_empty()
        && player
            .name
            .eq_ignore_ascii_case(&report.encounter.recorded_by);
    let name = display_player_name(player, show_account_names);
    if is_self {
        ui.text_colored([1.0, 0.96, 0.78, 1.0], name);
    } else {
        ui.text(name);
    }

    // Col 2: Event
    ui.table_next_column();
    let (ev_text, ev_color) = match inc.kind {
        TriageIncidentKind::Downed => ("Downed", COLOR_WARN),
        TriageIncidentKind::DownToDeath => ("Down -> Death", COLOR_WIPE),
        TriageIncidentKind::InstantDeath => ("Instant Death", COLOR_WIPE),
    };
    ui.text_colored(ev_color, ev_text);

    // Col 3: Likely cause
    ui.table_next_column();
    let cause = format_likely_cause(&inc.nearby_mechanics, death);
    let cause_color = if cause == "-" {
        COLOR_TEXT_MUTED
    } else {
        [0.88, 0.90, 0.94, 1.0]
    };
    ui.text_colored(cause_color, &cause);

    if is_expanded {
        render_incident_details(ui, inc.anchor_time_ms, &causal_mechs, death);
    }
}

fn render_incident_tooltip(ui: &Ui<'_>, inc: &TriageIncident, has_details: bool) {
    if inc.kind == TriageIncidentKind::DownToDeath {
        let down_ms = inc.down_time_ms.unwrap_or(inc.anchor_time_ms);
        let death_ms = inc.death_time_ms.unwrap_or(down_ms);
        let down_label = format_duration_mmss(u64::try_from(down_ms.max(0)).unwrap_or(0));
        let death_label = format_duration_mmss(u64::try_from(death_ms.max(0)).unwrap_or(0));
        let delta = format_relative_ms(death_ms.saturating_sub(down_ms));
        if has_details {
            ui.tooltip_text(format!(
                "Downed: {down_label} | Died: {death_label} ({delta})\nClick row to expand damage & mechanic recap"
            ));
        } else {
            ui.tooltip_text(format!(
                "Downed: {down_label} | Died: {death_label} ({delta})"
            ));
        }
    } else if has_details {
        ui.tooltip_text("Click row to expand damage & mechanic recap");
    }
}

fn render_incident_details(
    ui: &Ui<'_>,
    anchor_time_ms: i64,
    causal_mechs: &[CollapsedMechanic],
    death: Option<&DeathEvent>,
) {
    if let Some(d) = death {
        render_recap_stage_rows(ui, anchor_time_ms, &d.to_down, "Downed by", COLOR_WARN);
        render_recap_stage_rows(ui, anchor_time_ms, &d.to_kill, "While downed", COLOR_WIPE);
    }

    for mech in causal_mechs {
        ui.table_next_row();
        ui.table_set_bg_color(TableBgTarget::ROW_BG0, EXPANDED_ROW_BG);

        // Col 0: Consistent offset relative to anchor_time_ms
        ui.table_next_column();
        draw_left_accent_bar(ui, COLOR_ACCENT_HOVER);
        let rel = format_relative_ms(mech.time_ms.saturating_sub(anchor_time_ms));
        ui.text_colored(COLOR_TEXT_MUTED, format!("   {rel}"));

        // Col 1: Keep Player column blank with timeline connector
        ui.table_next_column();
        draw_timeline_connector(ui);

        // Col 2: Stage
        ui.table_next_column();
        ui.text_colored(COLOR_ACCENT_HOVER, "Mechanic");

        // Col 3: Detail (readable name + severity + time)
        ui.table_next_column();
        let time_ms = u64::try_from(mech.time_ms.max(0)).unwrap_or(0);
        let count_suffix = if mech.hit_count > 1 {
            format!(" (x{})", mech.hit_count)
        } else {
            String::new()
        };
        ui.text_colored(
            [0.86, 0.88, 0.92, 1.0],
            format!(
                "{}{count_suffix} [{}] ({})",
                mech.full_name,
                mech.severity.label(),
                format_duration_mmss(time_ms)
            ),
        );
    }
}

fn render_recap_stage_rows(
    ui: &Ui<'_>,
    anchor_time_ms: i64,
    hits: &[DeathHit],
    stage: &str,
    stage_color: [f32; 4],
) {
    let mut ordered: Vec<&DeathHit> = hits.iter().collect();
    ordered.sort_by_key(|h| h.time_ms);
    let start = ordered.len().saturating_sub(MAX_RECAP_HITS_PER_STAGE);

    for hit in ordered.iter().skip(start) {
        ui.table_next_row();
        ui.table_set_bg_color(TableBgTarget::ROW_BG0, EXPANDED_ROW_BG);

        // Col 0: Relative offset anchored to incident's anchor_time_ms
        ui.table_next_column();
        draw_left_accent_bar(ui, stage_color);
        let rel = format_relative_ms(hit.time_ms.saturating_sub(anchor_time_ms));
        ui.text_colored(COLOR_TEXT_MUTED, format!("   {rel}"));

        // Col 1: Keep Player column blank with timeline connector
        ui.table_next_column();
        draw_timeline_connector(ui);

        // Col 2: Stage
        ui.table_next_column();
        ui.text_colored(stage_color, stage);

        // Col 3: Detail (skill + damage + attacker)
        ui.table_next_column();
        let hit_label = format_death_hit_label(hit);
        let src = hit.source.trim();
        let detail = if src.is_empty() || src.eq_ignore_ascii_case("unknown") {
            hit_label
        } else {
            format!("{hit_label} - {src}")
        };
        ui.text_colored([0.88, 0.90, 0.94, 1.0], detail);
    }
}

fn draw_left_accent_bar(ui: &Ui<'_>, color: [f32; 4]) {
    let cur = ui.cursor_screen_pos();
    let row_h = ui.text_line_height_with_spacing();
    ui.get_window_draw_list()
        .add_rect(
            [cur[0] - 4.0, cur[1] - 1.0],
            [cur[0] - 2.0, cur[1] + row_h - 1.0],
            color,
        )
        .filled(true)
        .build();
}

fn draw_timeline_connector(ui: &Ui<'_>) {
    let cur = ui.cursor_screen_pos();
    let row_h = ui.text_line_height_with_spacing();
    let x = cur[0] + 8.0;
    ui.get_window_draw_list()
        .add_line([x, cur[1] - 2.0], [x, cur[1] + row_h], TIMELINE_LINE_COLOR)
        .thickness(1.0)
        .build();
}
