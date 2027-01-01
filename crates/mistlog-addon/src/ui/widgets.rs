use std::f32::consts::{PI, TAU};

use nexus::imgui::{MouseButton, StyleColor, Ui};

pub const COLOR_ACCENT: [f32; 4] = [0.24, 0.48, 0.78, 1.0];
pub const COLOR_ACCENT_HOVER: [f32; 4] = [0.30, 0.56, 0.88, 1.0];
pub const COLOR_MUTED_BTN: [f32; 4] = [0.18, 0.19, 0.22, 0.85];
pub const COLOR_MUTED_BTN_HOVER: [f32; 4] = [0.24, 0.26, 0.30, 0.95];
pub const COLOR_TEXT_MUTED: [f32; 4] = [0.60, 0.62, 0.66, 1.0];
pub const COLOR_KILL: [f32; 4] = [0.45, 0.90, 0.55, 1.0];
pub const COLOR_WIPE: [f32; 4] = [0.95, 0.48, 0.42, 1.0];
pub const COLOR_WARN: [f32; 4] = [0.95, 0.80, 0.35, 1.0];
pub const COLOR_DANGER_BG: [f32; 4] = [0.62, 0.20, 0.18, 0.95];
pub const COLOR_DANGER_BG_HOVER: [f32; 4] = [0.76, 0.25, 0.22, 1.0];

/// Draws a smooth 16-segment rotating comet arc driven by `ui.time()`.
#[allow(clippy::cast_possible_truncation)]
pub fn render_spinner(ui: &Ui<'_>, radius: f32, thickness: f32, color: [f32; 4]) {
    let origin = ui.cursor_screen_pos();
    let diameter = radius * 2.0;
    ui.dummy([diameter, diameter]);

    let center = [origin[0] + radius, origin[1] + radius];
    let angle_offset = (ui.time() * 4.5) as f32;
    let segments: u8 = 16;
    let arc_span = PI * 1.5;
    let draw = ui.get_window_draw_list();

    for i in 0..segments {
        let t0 = f32::from(i) / f32::from(segments);
        let t1 = f32::from(i + 1) / f32::from(segments);
        let a0 = angle_offset + t0 * arc_span;
        let a1 = angle_offset + t1 * arc_span;
        let p0 = [center[0] + a0.cos() * radius, center[1] + a0.sin() * radius];
        let p1 = [center[0] + a1.cos() * radius, center[1] + a1.sin() * radius];
        let seg_color = [color[0], color[1], color[2], color[3] * t1];
        draw.add_line(p0, p1, seg_color)
            .thickness(thickness)
            .build();
    }
}

/// Renders an inline busy pill containing a small animated spinner and `label`.
pub fn render_busy_pill(ui: &Ui<'_>, id: &str, label: &str) {
    let frame_h = ui.frame_height();
    let spinner_r = (frame_h * 0.26).clamp(4.0, 6.5);
    let text_w = ui.calc_text_size(label)[0];
    let pad_x = 8.0;
    let gap = 6.0;
    let width = pad_x + spinner_r * 2.0 + gap + text_w + pad_x;

    let pos = ui.cursor_screen_pos();
    let _ = ui.invisible_button(id, [width, frame_h]);
    let draw = ui.get_window_draw_list();
    draw.add_rect(pos, [pos[0] + width, pos[1] + frame_h], COLOR_ACCENT)
        .filled(true)
        .rounding(3.0)
        .build();

    let center = [pos[0] + pad_x + spinner_r, pos[1] + frame_h * 0.5];
    draw_spinner_at(
        &draw,
        ui.time(),
        center,
        spinner_r,
        1.7,
        [1.0, 1.0, 1.0, 1.0],
    );

    let text_h = ui.calc_text_size(label)[1];
    let text_pos = [
        pos[0] + pad_x + spinner_r * 2.0 + gap,
        pos[1] + (frame_h - text_h) * 0.5,
    ];
    draw.add_text(text_pos, [1.0, 1.0, 1.0, 1.0], label);
}

#[allow(clippy::cast_possible_truncation)]
fn draw_spinner_at(
    draw: &nexus::imgui::DrawListMut<'_>,
    time: f64,
    center: [f32; 2],
    radius: f32,
    thickness: f32,
    color: [f32; 4],
) {
    let angle_offset = (time * 4.5) as f32;
    let segments: u8 = 16;
    let arc_span = TAU * 0.75;

    for i in 0..segments {
        let t0 = f32::from(i) / f32::from(segments);
        let t1 = f32::from(i + 1) / f32::from(segments);
        let a0 = angle_offset + t0 * arc_span;
        let a1 = angle_offset + t1 * arc_span;
        let p0 = [center[0] + a0.cos() * radius, center[1] + a0.sin() * radius];
        let p1 = [center[0] + a1.cos() * radius, center[1] + a1.sin() * radius];
        let seg_color = [color[0], color[1], color[2], color[3] * t1];
        draw.add_line(p0, p1, seg_color)
            .thickness(thickness)
            .build();
    }
}

fn with_button_colors<R>(
    ui: &Ui<'_>,
    btn: [f32; 4],
    hover: [f32; 4],
    active: [f32; 4],
    text: [f32; 4],
    f: impl FnOnce() -> R,
) -> R {
    let _c1 = ui.push_style_color(StyleColor::Button, btn);
    let _c2 = ui.push_style_color(StyleColor::ButtonHovered, hover);
    let _c3 = ui.push_style_color(StyleColor::ButtonActive, active);
    let _c4 = ui.push_style_color(StyleColor::Text, text);
    f()
}

/// Renders a compact outlined category filter chip using a translucent blue fill
/// and border when enabled and muted styling when disabled.
pub fn filter_pill(ui: &Ui<'_>, label: &str, active: &mut bool) -> bool {
    let frame_h = ui.frame_height();
    let pad_x = 6.0_f32;
    let text_size = ui.calc_text_size(label);
    let width = text_size[0] + pad_x * 2.0;

    let pos = ui.cursor_screen_pos();
    let clicked = ui.invisible_button(label, [width, frame_h]);
    let hovered = ui.is_item_hovered();

    let (bg, border, text_color) = if *active {
        let alpha = if hovered { 0.38 } else { 0.28 };
        (
            [COLOR_ACCENT[0], COLOR_ACCENT[1], COLOR_ACCENT[2], alpha],
            COLOR_ACCENT_HOVER,
            [1.0, 1.0, 1.0, 1.0],
        )
    } else if hovered {
        (
            [0.22, 0.24, 0.29, 0.90],
            [0.42, 0.46, 0.54, 0.85],
            [0.96, 0.97, 0.99, 1.0],
        )
    } else {
        (
            [0.14, 0.15, 0.18, 0.70],
            [0.28, 0.30, 0.35, 0.60],
            COLOR_TEXT_MUTED,
        )
    };

    let draw = ui.get_window_draw_list();
    draw.add_rect(pos, [pos[0] + width, pos[1] + frame_h], bg)
        .filled(true)
        .rounding(3.0)
        .build();
    draw.add_rect(pos, [pos[0] + width, pos[1] + frame_h], border)
        .rounding(3.0)
        .build();
    draw.add_text(
        [pos[0] + pad_x, pos[1] + (frame_h - text_size[1]) * 0.5],
        text_color,
        label,
    );

    if clicked {
        *active = !*active;
        return true;
    }
    false
}

/// Moves the cursor onto the current line and right-aligns an item (or group) of `item_width`
/// against the right edge of the available content region, preserving at least `min_gap`.
pub fn align_right_on_same_line(ui: &Ui<'_>, item_width: f32, min_gap: f32) {
    ui.same_line_with_spacing(0.0, min_gap);
    let avail = ui.content_region_avail()[0];
    if avail > item_width {
        let cur = ui.cursor_pos();
        ui.set_cursor_pos([cur[0] + avail - item_width, cur[1]]);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionButtonState {
    Idle,
    Busy,
    BusyClickable,
    Ready,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionButtonClick {
    None,
    Left,
    Right,
}

fn status_button_palette(
    state: ActionButtonState,
    hovered: bool,
    active: bool,
) -> ([f32; 4], [f32; 4], [f32; 4]) {
    match state {
        ActionButtonState::Disabled => (
            [0.16, 0.17, 0.19, 0.55],
            [0.28, 0.30, 0.34, 0.50],
            [0.48, 0.50, 0.54, 0.75],
        ),
        ActionButtonState::Idle if active => {
            (COLOR_ACCENT, COLOR_ACCENT_HOVER, [1.0, 1.0, 1.0, 1.0])
        }
        ActionButtonState::Idle if hovered => {
            (COLOR_MUTED_BTN_HOVER, COLOR_ACCENT, [0.96, 0.97, 0.99, 1.0])
        }
        ActionButtonState::Idle => (
            COLOR_MUTED_BTN,
            [0.32, 0.34, 0.38, 0.75],
            [0.80, 0.82, 0.86, 1.0],
        ),
        ActionButtonState::BusyClickable if active => (
            [0.24, 0.34, 0.48, 0.95],
            COLOR_ACCENT_HOVER,
            [1.0, 1.0, 1.0, 1.0],
        ),
        ActionButtonState::BusyClickable if hovered => (
            [0.22, 0.30, 0.42, 0.92],
            COLOR_ACCENT_HOVER,
            [0.98, 0.99, 1.0, 1.0],
        ),
        ActionButtonState::Busy | ActionButtonState::BusyClickable => (
            [0.18, 0.24, 0.34, 0.90],
            COLOR_ACCENT,
            [0.95, 0.97, 1.0, 1.0],
        ),
        ActionButtonState::Ready if active => {
            ([0.24, 0.52, 0.34, 0.65], COLOR_KILL, [0.98, 1.0, 0.98, 1.0])
        }
        ActionButtonState::Ready if hovered => (
            [0.20, 0.44, 0.28, 0.52],
            COLOR_KILL,
            [0.95, 0.98, 0.96, 1.0],
        ),
        ActionButtonState::Ready => (
            [0.16, 0.36, 0.23, 0.38],
            COLOR_KILL,
            [0.92, 0.96, 0.93, 1.0],
        ),
    }
}

/// Renders an action button with no leading hollow circle when idle, a spinning arc while busy,
/// and a crisp green vector checkmark when ready.
pub fn status_action_button(
    ui: &Ui<'_>,
    id: &str,
    label: &str,
    state: ActionButtonState,
    tooltip: &str,
) -> ActionButtonClick {
    let frame_h = ui.frame_height();
    let pad_x = 10.0_f32;
    let icon_w = 10.0_f32;
    let gap = 5.0_f32;
    let text_size = ui.calc_text_size(label);
    let has_icon = matches!(
        state,
        ActionButtonState::Busy | ActionButtonState::BusyClickable | ActionButtonState::Ready
    );
    let content_w = if has_icon {
        icon_w + gap + text_size[0]
    } else {
        text_size[0]
    };
    let width = (pad_x + icon_w + gap + text_size[0] + pad_x).max(pad_x * 2.0 + content_w);

    let pos = ui.cursor_screen_pos();
    let left_clicked = ui.invisible_button(id, [width, frame_h]);
    let hovered = ui.is_item_hovered();
    let active = ui.is_item_active();
    let right_clicked = hovered && ui.is_item_clicked_with_button(MouseButton::Right);

    let (bg, border, text_color) = status_button_palette(state, hovered, active);

    let draw = ui.get_window_draw_list();
    draw.add_rect(pos, [pos[0] + width, pos[1] + frame_h], bg)
        .filled(true)
        .rounding(3.0)
        .build();
    draw.add_rect(pos, [pos[0] + width, pos[1] + frame_h], border)
        .rounding(3.0)
        .build();

    let start_x = pos[0] + (width - content_w) * 0.5;
    let cy = pos[1] + frame_h * 0.5;
    match state {
        ActionButtonState::Busy | ActionButtonState::BusyClickable => {
            draw_spinner_at(
                &draw,
                ui.time(),
                [start_x + icon_w * 0.5, cy],
                4.5,
                1.6,
                COLOR_ACCENT_HOVER,
            );
            draw.add_text(
                [
                    start_x + icon_w + gap,
                    pos[1] + (frame_h - text_size[1]) * 0.5,
                ],
                text_color,
                label,
            );
        }
        ActionButtonState::Ready => {
            draw.add_line(
                [start_x + 1.0, cy + 0.3],
                [start_x + 3.6, cy + 3.0],
                COLOR_KILL,
            )
            .thickness(1.8)
            .build();
            draw.add_line(
                [start_x + 3.6, cy + 3.0],
                [start_x + 9.0, cy - 3.2],
                COLOR_KILL,
            )
            .thickness(1.8)
            .build();
            draw.add_text(
                [
                    start_x + icon_w + gap,
                    pos[1] + (frame_h - text_size[1]) * 0.5,
                ],
                text_color,
                label,
            );
        }
        ActionButtonState::Idle | ActionButtonState::Disabled => {
            draw.add_text(
                [start_x, pos[1] + (frame_h - text_size[1]) * 0.5],
                text_color,
                label,
            );
        }
    }

    if hovered && !tooltip.is_empty() {
        ui.tooltip_text(tooltip);
    }

    map_action_button_click(state, left_clicked, right_clicked)
}

fn map_action_button_click(
    state: ActionButtonState,
    left_clicked: bool,
    right_clicked: bool,
) -> ActionButtonClick {
    match state {
        ActionButtonState::BusyClickable if left_clicked => ActionButtonClick::Left,
        ActionButtonState::Disabled
        | ActionButtonState::Busy
        | ActionButtonState::BusyClickable => ActionButtonClick::None,
        ActionButtonState::Idle | ActionButtonState::Ready => {
            if left_clicked {
                ActionButtonClick::Left
            } else if right_clicked {
                ActionButtonClick::Right
            } else {
                ActionButtonClick::None
            }
        }
    }
}

/// Renders a muted button simulating `ImGui` 1.80 disabled state with a hover tooltip.
pub fn disabled_button_with_tooltip(ui: &Ui<'_>, label: &str, tooltip: &str) {
    let _ = with_button_colors(
        ui,
        [0.16, 0.17, 0.19, 0.65],
        [0.16, 0.17, 0.19, 0.65],
        [0.16, 0.17, 0.19, 0.65],
        [0.48, 0.50, 0.54, 0.85],
        || ui.button(label),
    );
    if ui.is_item_hovered() {
        ui.tooltip_text(tooltip);
    }
}

/// Renders a button with a crisp vector trash-can icon and optional text label.
pub fn icon_button_trash(ui: &Ui<'_>, id: &str, text: Option<&str>, tooltip: &str) -> bool {
    let frame_h = ui.frame_height();
    let icon_size = (frame_h * 0.62).clamp(11.0, 15.0);
    let pad_x = 7.0;
    let gap = if text.is_some() { 5.0 } else { 0.0 };
    let text_size = text.map_or([0.0, 0.0], |t| ui.calc_text_size(t));
    let width = pad_x + icon_size + gap + text_size[0] + pad_x;

    let pos = ui.cursor_screen_pos();
    let clicked = ui.invisible_button(id, [width, frame_h]);
    let hovered = ui.is_item_hovered();
    let active = ui.is_item_active();

    let bg = if active {
        COLOR_DANGER_BG
    } else if hovered {
        [0.34, 0.18, 0.18, 0.95]
    } else {
        COLOR_MUTED_BTN
    };
    let fg = if hovered || active {
        [0.98, 0.56, 0.52, 1.0]
    } else {
        COLOR_TEXT_MUTED
    };

    let draw = ui.get_window_draw_list();
    draw.add_rect(pos, [pos[0] + width, pos[1] + frame_h], bg)
        .filled(true)
        .rounding(3.0)
        .build();
    draw.add_rect(
        pos,
        [pos[0] + width, pos[1] + frame_h],
        if hovered {
            COLOR_WIPE
        } else {
            [0.32, 0.34, 0.38, 0.70]
        },
    )
    .rounding(3.0)
    .build();

    let ix = pos[0] + pad_x;
    let iy = pos[1] + (frame_h - icon_size) * 0.5;
    let s = icon_size;
    // Lid handle
    draw.add_line(
        [ix + s * 0.34, iy + s * 0.10],
        [ix + s * 0.66, iy + s * 0.10],
        fg,
    )
    .thickness(1.3)
    .build();
    // Lid bar
    draw.add_line(
        [ix + s * 0.14, iy + s * 0.25],
        [ix + s * 0.86, iy + s * 0.25],
        fg,
    )
    .thickness(1.4)
    .build();
    // Body outline
    draw.add_rect(
        [ix + s * 0.22, iy + s * 0.28],
        [ix + s * 0.78, iy + s * 0.92],
        fg,
    )
    .thickness(1.2)
    .build();
    // Vertical ribs
    draw.add_line(
        [ix + s * 0.42, iy + s * 0.42],
        [ix + s * 0.42, iy + s * 0.78],
        fg,
    )
    .thickness(1.1)
    .build();
    draw.add_line(
        [ix + s * 0.58, iy + s * 0.42],
        [ix + s * 0.58, iy + s * 0.78],
        fg,
    )
    .thickness(1.1)
    .build();

    if let Some(label) = text {
        draw.add_text(
            [
                pos[0] + pad_x + icon_size + gap,
                pos[1] + (frame_h - text_size[1]) * 0.5,
            ],
            fg,
            label,
        );
    }

    if hovered {
        ui.tooltip_text(tooltip);
    }
    clicked
}

/// Renders a square button drawing a crisp top-right undock arrow (`[↗]`).
pub fn icon_button_undock(ui: &Ui<'_>, id: &str, tooltip: &str) -> bool {
    icon_button_arrow_box(ui, id, false, tooltip)
}

/// Renders a square button drawing a crisp bottom-left dock arrow (`[↙]`).
pub fn icon_button_dock(ui: &Ui<'_>, id: &str, tooltip: &str) -> bool {
    icon_button_arrow_box(ui, id, true, tooltip)
}

fn icon_button_arrow_box(ui: &Ui<'_>, id: &str, dock_in: bool, tooltip: &str) -> bool {
    let size = ui.frame_height();
    let pos = ui.cursor_screen_pos();
    let clicked = ui.invisible_button(id, [size, size]);
    let hovered = ui.is_item_hovered();
    let active = ui.is_item_active();

    let bg = if active {
        COLOR_ACCENT
    } else if hovered {
        COLOR_MUTED_BTN_HOVER
    } else {
        COLOR_MUTED_BTN
    };
    let fg = if hovered || active {
        [1.0, 1.0, 1.0, 1.0]
    } else {
        [0.82, 0.84, 0.88, 1.0]
    };

    let draw = ui.get_window_draw_list();
    draw.add_rect(pos, [pos[0] + size, pos[1] + size], bg)
        .filled(true)
        .rounding(3.0)
        .build();
    draw.add_rect(
        pos,
        [pos[0] + size, pos[1] + size],
        if hovered {
            COLOR_ACCENT
        } else {
            [0.32, 0.34, 0.38, 0.70]
        },
    )
    .rounding(3.0)
    .build();

    let m = size * 0.24;
    let x0 = pos[0] + m;
    let y0 = pos[1] + m;
    let x1 = pos[0] + size - m;
    let y1 = pos[1] + size - m;
    let mid_x = f32::midpoint(x0, x1);
    let mid_y = f32::midpoint(y0, y1);

    if dock_in {
        // Shaft from top-right to bottom-left corner + arrowhead pointing down-left.
        draw.add_line([x1, y0], [x0 + 1.0, y1 - 1.0], fg)
            .thickness(1.5)
            .build();
        draw.add_line([x0, y1], [mid_x, y1], fg)
            .thickness(1.5)
            .build();
        draw.add_line([x0, y1], [x0, mid_y], fg)
            .thickness(1.5)
            .build();
    } else {
        // Outer L-corner + arrow pointing up-right.
        draw.add_line([x0, mid_y], [x0, y1], fg)
            .thickness(1.3)
            .build();
        draw.add_line([x0, y1], [mid_x, y1], fg)
            .thickness(1.3)
            .build();
        draw.add_line([x0 + 1.5, y1 - 1.5], [x1, y0], fg)
            .thickness(1.5)
            .build();
        draw.add_line([mid_x, y0], [x1, y0], fg)
            .thickness(1.5)
            .build();
        draw.add_line([x1, y0], [x1, mid_y], fg)
            .thickness(1.5)
            .build();
    }

    if hovered {
        ui.tooltip_text(tooltip);
    }
    clicked
}

/// Computes the exact pixel width needed for a Trash icon button with text label.
pub fn trash_button_width(ui: &Ui<'_>, text: &str) -> f32 {
    let frame_h = ui.frame_height();
    let icon_size = (frame_h * 0.62).clamp(11.0, 15.0);
    let text_w = ui.calc_text_size(text)[0];
    7.0 + icon_size + 5.0 + text_w + 7.0
}

/// Renders a solid accent button (used for primary actions like `Parse Summary` / `Confirm`).
pub fn accent_button(ui: &Ui<'_>, label: &str) -> bool {
    with_button_colors(
        ui,
        COLOR_ACCENT,
        COLOR_ACCENT_HOVER,
        COLOR_ACCENT,
        [1.0, 1.0, 1.0, 1.0],
        || ui.button(label),
    )
}

/// Renders a solid danger button (used for `Confirm` inside inline delete prompt).
pub fn danger_button(ui: &Ui<'_>, label: &str) -> bool {
    with_button_colors(
        ui,
        COLOR_DANGER_BG,
        COLOR_DANGER_BG_HOVER,
        COLOR_DANGER_BG,
        [1.0, 1.0, 1.0, 1.0],
        || ui.button(label),
    )
}

/// Renders a square vector gear button matching `icon_button_arrow_box` styling.
pub fn icon_button_gear(ui: &Ui<'_>, id: &str, active_state: bool, tooltip: &str) -> bool {
    let size = ui.frame_height();
    let pos = ui.cursor_screen_pos();
    let clicked = ui.invisible_button(id, [size, size]);
    let hovered = ui.is_item_hovered();
    let pressed = ui.is_item_active();

    let bg = if pressed || active_state {
        [COLOR_ACCENT[0], COLOR_ACCENT[1], COLOR_ACCENT[2], 0.35]
    } else if hovered {
        COLOR_MUTED_BTN_HOVER
    } else {
        COLOR_MUTED_BTN
    };
    let border = if hovered || active_state {
        COLOR_ACCENT
    } else {
        [0.32, 0.34, 0.38, 0.70]
    };
    let fg = if hovered || pressed || active_state {
        [1.0, 1.0, 1.0, 1.0]
    } else {
        [0.82, 0.84, 0.88, 1.0]
    };

    let draw = ui.get_window_draw_list();
    draw.add_rect(pos, [pos[0] + size, pos[1] + size], bg)
        .filled(true)
        .rounding(3.0)
        .build();
    draw.add_rect(pos, [pos[0] + size, pos[1] + size], border)
        .rounding(3.0)
        .build();

    let cx = pos[0] + size * 0.5;
    let cy = pos[1] + size * 0.5;
    let outer_r = size * 0.31;
    let inner_tooth_r = size * 0.21;
    let ring_r = size * 0.20;
    let bore_r = size * 0.095;
    let teeth = 8u8;

    for i in 0..teeth {
        let angle = (f32::from(i) / f32::from(teeth)) * TAU;
        let (sin_a, cos_a) = angle.sin_cos();
        let p0 = [cx + cos_a * inner_tooth_r, cy + sin_a * inner_tooth_r];
        let p1 = [cx + cos_a * outer_r, cy + sin_a * outer_r];
        draw.add_line(p0, p1, fg).thickness(2.2).build();
    }
    draw.add_circle([cx, cy], ring_r, fg)
        .num_segments(16)
        .thickness(2.0)
        .build();
    draw.add_circle([cx, cy], bore_r, bg)
        .num_segments(12)
        .filled(true)
        .build();

    if hovered {
        ui.tooltip_text(tooltip);
    }
    clicked
}

/// Renders an inline muted `(?)` help indicator with hover tooltip.
pub fn help_marker(ui: &Ui<'_>, tooltip: &str) {
    ui.same_line_with_spacing(0.0, 6.0);
    ui.text_disabled("(?)");
    if ui.is_item_hovered() {
        ui.tooltip_text(tooltip);
    }
}

/// Draws a filled circular status indicator vertically centered on the current text line.
pub fn status_dot(ui: &Ui<'_>, color: [f32; 4]) {
    let line_h = ui.text_line_height();
    let origin = ui.cursor_screen_pos();
    ui.dummy([10.0, line_h]);
    let center = [origin[0] + 4.5, origin[1] + line_h * 0.5];
    ui.get_window_draw_list()
        .add_circle(center, 3.8, color)
        .num_segments(16)
        .filled(true)
        .build();
}

/// Renders an accented section header with subtle top spacing.
pub fn section_header(ui: &Ui<'_>, title: &str) {
    ui.dummy([0.0, 3.0]);
    ui.text_colored(COLOR_ACCENT_HOVER, title);
}

/// Renders a subtle outlined timeline chip for phase selection.
pub fn phase_chip(ui: &Ui<'_>, id: &str, label: &str, selected: bool, subtle_parent: bool) -> bool {
    let frame_h = ui.frame_height();
    let pad_x = 8.0_f32;
    let text_size = ui.calc_text_size(label);
    let width = text_size[0] + pad_x * 2.0;

    let pos = ui.cursor_screen_pos();
    let clicked = ui.invisible_button(id, [width, frame_h]);
    let hovered = ui.is_item_hovered();

    let (bg, border, text_color) = if selected {
        (
            [COLOR_ACCENT[0], COLOR_ACCENT[1], COLOR_ACCENT[2], 0.28],
            COLOR_ACCENT_HOVER,
            [1.0, 1.0, 1.0, 1.0],
        )
    } else if subtle_parent {
        (
            [COLOR_ACCENT[0], COLOR_ACCENT[1], COLOR_ACCENT[2], 0.14],
            [COLOR_ACCENT[0], COLOR_ACCENT[1], COLOR_ACCENT[2], 0.55],
            [0.92, 0.94, 0.97, 1.0],
        )
    } else if hovered {
        (
            [0.22, 0.24, 0.29, 0.90],
            [0.42, 0.46, 0.54, 0.85],
            [0.96, 0.97, 0.99, 1.0],
        )
    } else {
        (
            [0.14, 0.15, 0.18, 0.65],
            [0.28, 0.30, 0.35, 0.60],
            [0.72, 0.74, 0.78, 1.0],
        )
    };

    let draw = ui.get_window_draw_list();
    draw.add_rect(pos, [pos[0] + width, pos[1] + frame_h], bg)
        .filled(true)
        .rounding(3.0)
        .build();
    draw.add_rect(pos, [pos[0] + width, pos[1] + frame_h], border)
        .rounding(3.0)
        .build();
    draw.add_text(
        [pos[0] + pad_x, pos[1] + (frame_h - text_size[1]) * 0.5],
        text_color,
        label,
    );
    clicked
}

/// Renders a flat borderless view tab with a bottom accent underline when selected.
pub fn underline_tab(ui: &Ui<'_>, id: &str, label: &str, selected: bool) -> bool {
    let frame_h = ui.frame_height() + 2.0;
    let pad_x = 10.0_f32;
    let text_size = ui.calc_text_size(label);
    let width = text_size[0] + pad_x * 2.0;

    let pos = ui.cursor_screen_pos();
    let clicked = ui.invisible_button(id, [width, frame_h]);
    let hovered = ui.is_item_hovered();

    let draw = ui.get_window_draw_list();
    if hovered && !selected {
        draw.add_rect(
            pos,
            [pos[0] + width, pos[1] + frame_h],
            [0.24, 0.26, 0.30, 0.45],
        )
        .filled(true)
        .rounding(2.0)
        .build();
    }

    let text_color = if selected {
        [1.0, 1.0, 1.0, 1.0]
    } else if hovered {
        [0.90, 0.92, 0.95, 1.0]
    } else {
        COLOR_TEXT_MUTED
    };
    draw.add_text(
        [
            pos[0] + pad_x,
            pos[1] + (frame_h - text_size[1]) * 0.5 - 1.0,
        ],
        text_color,
        label,
    );

    if selected {
        draw.add_rect(
            [pos[0] + 2.0, pos[1] + frame_h - 2.5],
            [pos[0] + width - 2.0, pos[1] + frame_h],
            COLOR_ACCENT_HOVER,
        )
        .filled(true)
        .build();
    }
    clicked
}

/// Renders a square vector refresh button with a circular arrow.
pub fn icon_button_refresh(ui: &Ui<'_>, id: &str, tooltip: &str) -> bool {
    let size = ui.frame_height();
    let pos = ui.cursor_screen_pos();
    let clicked = ui.invisible_button(id, [size, size]);
    let hovered = ui.is_item_hovered();
    let pressed = ui.is_item_active();

    let bg = if pressed {
        COLOR_ACCENT
    } else if hovered {
        COLOR_MUTED_BTN_HOVER
    } else {
        COLOR_MUTED_BTN
    };
    let border = if hovered {
        COLOR_ACCENT
    } else {
        [0.32, 0.34, 0.38, 0.70]
    };
    let fg = if hovered || pressed {
        [1.0, 1.0, 1.0, 1.0]
    } else {
        [0.82, 0.84, 0.88, 1.0]
    };

    let draw = ui.get_window_draw_list();
    draw.add_rect(pos, [pos[0] + size, pos[1] + size], bg)
        .filled(true)
        .rounding(3.0)
        .build();
    draw.add_rect(pos, [pos[0] + size, pos[1] + size], border)
        .rounding(3.0)
        .build();

    let cx = pos[0] + size * 0.5;
    let cy = pos[1] + size * 0.5;
    let radius = size * 0.27;
    let start_a = -PI * 0.25;
    let span = TAU * 0.78;
    let segs: u8 = 12;
    for i in 0..segs {
        let a0 = start_a + (f32::from(i) / f32::from(segs)) * span;
        let a1 = start_a + (f32::from(i + 1) / f32::from(segs)) * span;
        draw.add_line(
            [cx + a0.cos() * radius, cy + a0.sin() * radius],
            [cx + a1.cos() * radius, cy + a1.sin() * radius],
            fg,
        )
        .thickness(1.6)
        .build();
    }
    let tip_a = start_a;
    let tx = cx + tip_a.cos() * radius;
    let ty = cy + tip_a.sin() * radius;
    draw.add_triangle(
        [tx + 2.5, ty + 1.2],
        [tx - 2.6, ty + 1.6],
        [tx + 0.6, ty - 2.8],
        fg,
    )
    .filled(true)
    .build();

    if hovered {
        ui.tooltip_text(tooltip);
    }
    clicked
}

/// Renders a square vector pushpin button highlighted in gold when `pinned` is true.
pub fn icon_button_pin(ui: &Ui<'_>, id: &str, pinned: bool, tooltip: &str) -> bool {
    let size = ui.frame_height();
    let pos = ui.cursor_screen_pos();
    let clicked = ui.invisible_button(id, [size, size]);
    let hovered = ui.is_item_hovered();
    let pressed = ui.is_item_active();

    let bg = if pressed || pinned {
        [COLOR_WARN[0], COLOR_WARN[1], COLOR_WARN[2], 0.24]
    } else if hovered {
        COLOR_MUTED_BTN_HOVER
    } else {
        COLOR_MUTED_BTN
    };
    let border = if pinned || hovered {
        if pinned { COLOR_WARN } else { COLOR_ACCENT }
    } else {
        [0.32, 0.34, 0.38, 0.70]
    };
    let fg = if pinned {
        COLOR_WARN
    } else if hovered || pressed {
        [1.0, 1.0, 1.0, 1.0]
    } else {
        [0.82, 0.84, 0.88, 1.0]
    };

    let draw = ui.get_window_draw_list();
    draw.add_rect(pos, [pos[0] + size, pos[1] + size], bg)
        .filled(true)
        .rounding(3.0)
        .build();
    draw.add_rect(pos, [pos[0] + size, pos[1] + size], border)
        .rounding(3.0)
        .build();

    let cx = pos[0] + size * 0.5;
    let cy = pos[1] + size * 0.5;
    // Pin head, waist/body, flange, and needle.
    draw.add_line([cx - 2.6, cy - 4.5], [cx + 2.6, cy - 4.5], fg)
        .thickness(2.0)
        .build();
    draw.add_rect([cx - 2.0, cy - 4.0], [cx + 2.0, cy + 0.4], fg)
        .filled(pinned)
        .rounding(0.5)
        .build();
    draw.add_line([cx - 4.0, cy + 0.6], [cx + 4.0, cy + 0.6], fg)
        .thickness(1.6)
        .build();
    draw.add_line([cx, cy + 0.6], [cx, cy + 5.2], fg)
        .thickness(1.5)
        .build();

    if hovered {
        ui.tooltip_text(tooltip);
    }
    clicked
}

/// Computes an unclipped initial inner width for a sortable `WIDTH_FIXED` table column
/// at the active `ImGui` font scale, accounting for the header sort arrow and sample cell values.
pub fn sortable_column_init_width(ui: &Ui<'_>, header: &str, sample_values: &[&str]) -> f32 {
    let sort_arrow_pad = (ui.current_font_size() * 0.65).ceil() + 8.0;
    let header_w = ui.calc_text_size(header)[0] + sort_arrow_pad;
    let body_w = sample_values
        .iter()
        .map(|s| ui.calc_text_size(s)[0] + 6.0)
        .fold(0.0_f32, f32::max);
    header_w.max(body_w).ceil()
}

/// Renders right-aligned table cell text without inflating `CursorMaxPos.x`, preserving
/// Dear `ImGui` double-click and context-menu column auto-fit shrinking.
pub fn render_table_text_right(ui: &Ui<'_>, text: &str, color: [f32; 4]) {
    let screen_pos = ui.cursor_screen_pos();
    let avail = ui.content_region_avail()[0];
    let size = ui.calc_text_size(text);
    ui.dummy([size[0], ui.text_line_height()]);
    let draw_x = screen_pos[0] + (avail - size[0]).max(0.0);
    ui.get_window_draw_list()
        .add_text([draw_x, screen_pos[1]], color, text);
}

/// Renders centered table cell text without inflating `CursorMaxPos.x`, preserving
/// Dear `ImGui` double-click and context-menu column auto-fit shrinking.
pub fn render_table_text_centered(ui: &Ui<'_>, text: &str, color: [f32; 4]) {
    let screen_pos = ui.cursor_screen_pos();
    let avail = ui.content_region_avail()[0];
    let size = ui.calc_text_size(text);
    ui.dummy([size[0], ui.text_line_height()]);
    let draw_x = screen_pos[0] + ((avail - size[0]) * 0.5).max(0.0);
    ui.get_window_draw_list()
        .add_text([draw_x, screen_pos[1]], color, text);
}

/// Computes the exact pixel width required for [`segmented_toggle_pair`].
pub fn segmented_toggle_pair_width(ui: &Ui<'_>, label_a: &str, label_b: &str) -> f32 {
    let pad_x = 8.0_f32;
    let w_a = ui.calc_text_size(label_a)[0] + pad_x * 2.0;
    let w_b = ui.calc_text_size(label_b)[0] + pad_x * 2.0;
    w_a + w_b
}

/// Renders two joined compact toggle chips styled to match `phase_chip`.
/// Returns `true` when the selection changed.
#[allow(clippy::too_many_arguments)]
pub fn segmented_toggle_pair(
    ui: &Ui<'_>,
    id_a: &str,
    label_a: &str,
    tip_a: &str,
    id_b: &str,
    label_b: &str,
    tip_b: &str,
    is_a_active: &mut bool,
) -> bool {
    let frame_h = ui.frame_height();
    let pad_x = 8.0_f32;
    let mut changed = false;

    let size_a = ui.calc_text_size(label_a);
    let w_a = size_a[0] + pad_x * 2.0;
    let pos_a = ui.cursor_screen_pos();
    let clicked_a = ui.invisible_button(id_a, [w_a, frame_h]);
    let hovered_a = ui.is_item_hovered();
    draw_segment_chip(
        ui,
        pos_a,
        [w_a, frame_h],
        label_a,
        size_a,
        *is_a_active,
        hovered_a,
        pad_x,
    );
    if hovered_a && !tip_a.is_empty() {
        ui.tooltip_text(tip_a);
    }
    if clicked_a && !*is_a_active {
        *is_a_active = true;
        changed = true;
    }

    ui.same_line_with_spacing(0.0, 0.0);

    let size_b = ui.calc_text_size(label_b);
    let w_b = size_b[0] + pad_x * 2.0;
    let pos_b = ui.cursor_screen_pos();
    let clicked_b = ui.invisible_button(id_b, [w_b, frame_h]);
    let hovered_b = ui.is_item_hovered();
    draw_segment_chip(
        ui,
        pos_b,
        [w_b, frame_h],
        label_b,
        size_b,
        !*is_a_active,
        hovered_b,
        pad_x,
    );
    if hovered_b && !tip_b.is_empty() {
        ui.tooltip_text(tip_b);
    }
    if clicked_b && *is_a_active {
        *is_a_active = false;
        changed = true;
    }

    changed
}

#[allow(clippy::too_many_arguments)]
fn draw_segment_chip(
    ui: &Ui<'_>,
    pos: [f32; 2],
    size: [f32; 2],
    label: &str,
    text_size: [f32; 2],
    selected: bool,
    hovered: bool,
    pad_x: f32,
) {
    let (bg, border, text_color) = if selected {
        (
            [COLOR_ACCENT[0], COLOR_ACCENT[1], COLOR_ACCENT[2], 0.28],
            COLOR_ACCENT_HOVER,
            [1.0, 1.0, 1.0, 1.0],
        )
    } else if hovered {
        (
            [0.22, 0.24, 0.29, 0.90],
            [0.42, 0.46, 0.54, 0.85],
            [0.96, 0.97, 0.99, 1.0],
        )
    } else {
        (
            [0.14, 0.15, 0.18, 0.65],
            [0.28, 0.30, 0.35, 0.60],
            [0.72, 0.74, 0.78, 1.0],
        )
    };
    let draw = ui.get_window_draw_list();
    draw.add_rect(pos, [pos[0] + size[0], pos[1] + size[1]], bg)
        .filled(true)
        .rounding(2.0)
        .build();
    draw.add_rect(pos, [pos[0] + size[0], pos[1] + size[1]], border)
        .rounding(2.0)
        .build();
    draw.add_text(
        [pos[0] + pad_x, pos[1] + (size[1] - text_size[1]) * 0.5],
        text_color,
        label,
    );
}

/// Draws a horizontal top border across the active table cell, extending 8 px on each side so
/// Dear `ImGui` clips each segment seamlessly against its column's `ClipRect` with zero gaps.
pub fn draw_cell_top_divider(ui: &Ui<'_>) {
    let cur = ui.cursor_screen_pos();
    let avail = ui.content_region_avail()[0];
    let y = cur[1] - 2.0;
    ui.get_window_draw_list()
        .add_line(
            [cur[0] - 8.0, y],
            [cur[0] + avail + 8.0, y],
            [0.36, 0.40, 0.48, 0.85],
        )
        .thickness(1.0)
        .build();
}

/// Draws a filled vector disclosure chevron (`>` when collapsed, `v` when expanded) vertically
/// centered within `line_h` starting at `origin`.
pub fn draw_disclosure_chevron(
    ui: &Ui<'_>,
    origin: [f32; 2],
    line_h: f32,
    expanded: bool,
    color: [f32; 4],
) {
    let cy = origin[1] + line_h * 0.5;
    let cx = origin[0] + 4.5;
    let (p1, p2, p3) = if expanded {
        ([cx - 3.6, cy - 2.0], [cx + 3.6, cy - 2.0], [cx, cy + 2.8])
    } else {
        ([cx - 2.0, cy - 3.6], [cx + 2.8, cy], [cx - 2.0, cy + 3.6])
    };
    ui.get_window_draw_list()
        .add_triangle(p1, p2, p3, color)
        .filled(true)
        .build();
}

/// Renders colored text with word wrapping at the current content width.
pub fn text_colored_wrapped(ui: &Ui<'_>, color: [f32; 4], text: &str) {
    let _token = ui.push_style_color(StyleColor::Text, color);
    ui.text_wrapped(text);
}

/// Trims whitespace and surrounding double/single quotes (such as Windows "Copy as path").
pub fn normalize_user_path(raw: &str) -> Option<std::path::PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .trim();
    (!unquoted.is_empty()).then(|| std::path::PathBuf::from(unquoted))
}

/// Normalizes a user-entered `GW2EICLI` path, stripping quotes and appending
/// `GuildWars2EliteInsights-CLI.exe` when a directory containing it is pasted.
pub fn normalize_ei_exe_path(raw: &str) -> Option<std::path::PathBuf> {
    let path = normalize_user_path(raw)?;
    if path.is_dir() {
        let candidate = path.join(mistlog_core::constants::EI_WINDOWS_EXE);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    Some(path)
}
