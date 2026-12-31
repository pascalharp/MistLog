mod options;
mod sidebar;
mod summary;
mod tab_boons;
mod tab_deaths;
mod tab_dps;
mod tab_mechanics;
mod widgets;

use std::sync::{Mutex, PoisonError};

use nexus::imgui::{ChildWindow, Condition, MouseCursor, Ui, Window};

use crate::state::{
    WINDOW_MAIN_TITLE, WINDOW_SETTINGS_TITLE, WINDOW_SUMMARY_TITLE, dock_summary, is_main_open,
    is_settings_open, is_summary_undocked, is_undocked_open, set_main_open, set_settings_open,
    set_undocked_open, undock_summary, with_snapshot_try_read,
};
use crate::ui::sidebar::{SidebarAction, SidebarState, render_sidebar};
use crate::ui::summary::{SummaryAction, SummaryUiState, render_summary};

const DEFAULT_MAIN_WIDTH: f32 = 945.0;
const DEFAULT_MAIN_HEIGHT: f32 = 520.0;
const DEFAULT_SIDEBAR_WIDTH: f32 = 380.0;
const MIN_SIDEBAR_WIDTH: f32 = 250.0;
const MAX_SIDEBAR_WIDTH: f32 = 560.0;
const MIN_SUMMARY_WIDTH: f32 = 360.0;
const SPLITTER_WIDTH: f32 = 4.0;

struct UiLayoutState {
    sidebar: SidebarState,
    summary: SummaryUiState,
    sidebar_width: f32,
    docked_total_width: f32,
    pending_main_size: Option<[f32; 2]>,
    last_main_height: f32,
}

impl Default for UiLayoutState {
    fn default() -> Self {
        Self {
            sidebar: SidebarState::default(),
            summary: SummaryUiState::default(),
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            docked_total_width: DEFAULT_MAIN_WIDTH,
            pending_main_size: None,
            last_main_height: DEFAULT_MAIN_HEIGHT,
        }
    }
}

static UI_STATE: Mutex<Option<UiLayoutState>> = Mutex::new(None);

pub fn render_windows(ui: &Ui<'_>) {
    let mut guard = UI_STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let layout = guard.get_or_insert_with(UiLayoutState::default);

    if is_main_open() {
        render_main_window(ui, layout);
    }
    if is_summary_undocked() && is_undocked_open() {
        render_undocked_summary_window(ui, layout);
    }
    if is_settings_open() {
        render_settings_window(ui);
    }
}

pub fn render_options(ui: &Ui<'_>) {
    options::render_options_panel(ui, true);
}

fn render_settings_window(ui: &Ui<'_>) {
    let mut open = true;
    Window::new(WINDOW_SETTINGS_TITLE)
        .size([660.0, 560.0], Condition::FirstUseEver)
        .opened(&mut open)
        .build(ui, || {
            options::render_options_panel(ui, false);
        });
    if !open {
        set_settings_open(false);
    }
}

fn render_main_window(ui: &Ui<'_>, layout: &mut UiLayoutState) {
    let mut open = true;
    let mut win = Window::new(WINDOW_MAIN_TITLE)
        .size(
            [DEFAULT_MAIN_WIDTH, DEFAULT_MAIN_HEIGHT],
            Condition::FirstUseEver,
        )
        .opened(&mut open);

    if let Some(size) = layout.pending_main_size.take() {
        win = win.size(size, Condition::Always);
    }

    let undocked = is_summary_undocked();
    let mut trigger_undock = false;
    let mut trigger_dock = false;

    win.build(ui, || {
        let win_size = ui.window_size();
        layout.last_main_height = win_size[1].max(320.0);

        let rendered = with_snapshot_try_read(|snap| {
            if undocked {
                if render_sidebar(ui, &mut layout.sidebar, snap) == SidebarAction::DockSummary {
                    trigger_dock = true;
                }
                return;
            }

            let avail = ui.content_region_avail();
            let max_sb = (avail[0] - MIN_SUMMARY_WIDTH - SPLITTER_WIDTH - 6.0)
                .clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
            layout.sidebar_width = layout.sidebar_width.clamp(MIN_SIDEBAR_WIDTH, max_sb);

            ChildWindow::new("##mistlog_sidebar")
                .size([layout.sidebar_width, 0.0])
                .build(ui, || {
                    if render_sidebar(ui, &mut layout.sidebar, snap) == SidebarAction::DockSummary {
                        trigger_dock = true;
                    }
                });

            ui.same_line_with_spacing(0.0, 2.0);
            render_vertical_splitter(ui, avail[1], &mut layout.sidebar_width, max_sb);
            ui.same_line_with_spacing(0.0, 2.0);

            ChildWindow::new("##mistlog_summary")
                .size([0.0, 0.0])
                .build(ui, || {
                    if render_summary(ui, &mut layout.summary, snap, false) == SummaryAction::Undock
                    {
                        trigger_undock = true;
                    }
                });
        });

        if rendered.is_none() {
            ui.text_disabled("Initializing...");
        }

        if trigger_undock {
            layout.docked_total_width = win_size[0].max(layout.sidebar_width + MIN_SUMMARY_WIDTH);
            undock_summary();
            layout.pending_main_size = Some([layout.sidebar_width + 24.0, layout.last_main_height]);
        } else if trigger_dock {
            dock_summary();
            let restore_w = layout
                .docked_total_width
                .max(layout.sidebar_width + MIN_SUMMARY_WIDTH + 60.0);
            layout.pending_main_size = Some([restore_w, layout.last_main_height]);
        }
    });

    if !open {
        set_main_open(false);
    }
}

fn render_vertical_splitter(ui: &Ui<'_>, height: f32, sidebar_width: &mut f32, max_width: f32) {
    let pos = ui.cursor_screen_pos();
    let _ = ui.invisible_button("##mistlog_splitter", [SPLITTER_WIDTH, height.max(1.0)]);
    let hovered = ui.is_item_hovered();
    let active = ui.is_item_active();

    if hovered || active {
        ui.set_mouse_cursor(Some(MouseCursor::ResizeEW));
    }
    if active {
        *sidebar_width =
            (*sidebar_width + ui.io().mouse_delta[0]).clamp(MIN_SIDEBAR_WIDTH, max_width);
    }

    let color = if active {
        [0.30, 0.56, 0.88, 1.0]
    } else if hovered {
        [0.45, 0.48, 0.54, 0.90]
    } else {
        [0.24, 0.26, 0.30, 0.70]
    };
    let mid_x = pos[0] + SPLITTER_WIDTH * 0.5;
    ui.get_window_draw_list()
        .add_line([mid_x, pos[1]], [mid_x, pos[1] + height.max(1.0)], color)
        .thickness(if active || hovered { 2.0 } else { 1.0 })
        .build();
}

fn render_undocked_summary_window(ui: &Ui<'_>, layout: &mut UiLayoutState) {
    let mut open = true;
    let mut trigger_dock = false;

    Window::new(WINDOW_SUMMARY_TITLE)
        .size([560.0, DEFAULT_MAIN_HEIGHT], Condition::FirstUseEver)
        .opened(&mut open)
        .build(ui, || {
            let rendered = with_snapshot_try_read(|snap| {
                if render_summary(ui, &mut layout.summary, snap, true) == SummaryAction::Dock {
                    trigger_dock = true;
                }
            });
            if rendered.is_none() {
                ui.text_disabled("Initializing...");
            }
        });

    if trigger_dock {
        dock_summary();
        let restore_w = layout
            .docked_total_width
            .max(layout.sidebar_width + MIN_SUMMARY_WIDTH + 60.0);
        layout.pending_main_size = Some([restore_w, layout.last_main_height]);
    } else if !open {
        // Closing [x] hides only the floating summary window while keeping it undocked.
        set_undocked_open(false);
    }
}
