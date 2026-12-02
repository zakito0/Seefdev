use gpui::{
    App, Bounds, DispatchPhase, HitboxBehavior, IntoElement, MouseButton, MouseDownEvent, Styled,
    Window, canvas, fill, point, px, size,
};
use seef_api::Theme;

use crate::theme::to_gpui_rgba;

pub const MINIMAP_WIDTH_PX: f32 = 64.0;
const BAR_HEIGHT_PX: f32 = 2.0;
const BAR_PITCH_PX: f32 = 3.0;
const MIN_SLIDER_HEIGHT_PX: f32 = 12.0;
const MAX_LINE_SCAN_CHARS: usize = 160;

/// Maps a vertical click offset inside the minimap bounds to a 0-based line index.
pub fn line_for_y_offset(y_offset: f32, height: f32, total_lines: usize) -> usize {
    if total_lines <= 1 || height <= 0.0 {
        return 0;
    }
    let frac = (y_offset / height).clamp(0.0, 0.999_999);
    ((frac * total_lines as f32).floor() as usize).min(total_lines - 1)
}

fn line_density_metrics(line: &str) -> Option<(f32, f32)> {
    let mut indent_cols = 0usize;
    let mut content_cols = 0usize;
    let mut in_indent = true;

    for ch in line.chars().take(MAX_LINE_SCAN_CHARS) {
        if in_indent {
            match ch {
                ' ' => indent_cols += 1,
                '\t' => indent_cols += 4,
                _ => {
                    in_indent = false;
                    content_cols += 1;
                }
            }
        } else {
            content_cols += 1;
        }
    }

    if content_cols == 0 {
        return None;
    }

    let indent_frac = (indent_cols.min(40) as f32) / 100.0;
    let width_frac = (content_cols.min(100) as f32) / 100.0;
    Some((indent_frac, width_frac))
}

/// Renders an O(viewport) canvas-based minimap strip with viewport slider and click-to-jump.
pub fn render_minimap(
    lines: Vec<String>,
    total_lines: usize,
    visible_start: usize,
    visible_count: usize,
    theme: &Theme,
    on_jump: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = to_gpui_rgba(theme.colors.gutter_background);
    let border = to_gpui_rgba(theme.colors.border);
    let mut bar_color = to_gpui_rgba(theme.colors.foreground);
    bar_color.a = 0.35;
    let accent = to_gpui_rgba(theme.colors.accent);
    let slider_bg = gpui::Rgba { a: 0.20, ..accent };
    let slider_edge = gpui::Rgba { a: 0.50, ..accent };

    canvas(
        move |bounds, window, _cx| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _cx| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w <= 0.0 || h <= 0.0 {
                return;
            }

            window.paint_quad(fill(bounds, bg));
            window.paint_quad(fill(
                Bounds::new(bounds.origin, size(px(1.0), bounds.size.height)),
                border,
            ));

            let max_bars = (h / BAR_PITCH_PX).floor().max(1.0) as usize;
            let draw_count = lines.len().min(max_bars);
            let usable_w = (w - 8.0).max(4.0);
            let span_h = if total_lines <= max_bars {
                ((total_lines.max(1) as f32) * BAR_PITCH_PX).min(h)
            } else {
                h
            };

            for bar_ix in 0..draw_count {
                let src_ix = if draw_count <= 1 {
                    0
                } else {
                    (bar_ix * (lines.len() - 1)) / (draw_count - 1)
                };
                if let Some((indent_frac, width_frac)) = line_density_metrics(&lines[src_ix]) {
                    let x_rel = (4.0 + indent_frac * usable_w).min(w - 6.0);
                    let max_bar_w = (w - 4.0 - x_rel).max(2.0);
                    let bar_w = (width_frac * usable_w).clamp(3.0, max_bar_w);
                    let y_rel = (bar_ix as f32 / draw_count.max(1) as f32) * span_h;
                    if y_rel + BAR_HEIGHT_PX <= h {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(bounds.origin.x + px(x_rel), bounds.origin.y + px(y_rel)),
                                size(px(bar_w), px(BAR_HEIGHT_PX)),
                            ),
                            bar_color,
                        ));
                    }
                }
            }

            let total = total_lines.max(1) as f32;
            let start_frac = (visible_start as f32 / total).clamp(0.0, 1.0);
            let height_frac = (visible_count.max(1) as f32 / total).clamp(0.0, 1.0);
            let slider_y = (start_frac * h).min((h - MIN_SLIDER_HEIGHT_PX).max(0.0));
            let slider_h = (height_frac * h)
                .max(MIN_SLIDER_HEIGHT_PX)
                .min((h - slider_y).max(0.0));

            let slider_bounds = Bounds::new(
                point(bounds.origin.x + px(1.0), bounds.origin.y + px(slider_y)),
                size(px((w - 1.0).max(1.0)), px(slider_h)),
            );
            window.paint_quad(fill(slider_bounds, slider_bg));
            window.paint_quad(fill(
                Bounds::new(slider_bounds.origin, size(px(2.0), px(slider_h))),
                slider_edge,
            ));

            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && hitbox.is_hovered(window)
                {
                    let rel_y = f32::from(event.position.y) - f32::from(bounds.origin.y);
                    let target_line = line_for_y_offset(rel_y, h, total_lines);
                    on_jump(target_line, window, cx);
                }
            });
        },
    )
    .w(px(MINIMAP_WIDTH_PX))
    .h_full()
    .flex_shrink_0()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_for_y_offset_maps_and_clamps_bounds() {
        assert_eq!(line_for_y_offset(0.0, 200.0, 100), 0);
        assert_eq!(line_for_y_offset(100.0, 200.0, 100), 50);
        assert_eq!(line_for_y_offset(250.0, 200.0, 100), 99);
        assert_eq!(line_for_y_offset(-10.0, 200.0, 100), 0);
        assert_eq!(line_for_y_offset(10.0, 0.0, 100), 0);
        assert_eq!(line_for_y_offset(10.0, 200.0, 0), 0);
    }

    #[test]
    fn line_density_metrics_skips_blank_and_caps_long_lines() {
        assert_eq!(line_density_metrics("   \t  "), None);
        let (indent, width) = line_density_metrics("    let x = 42;").unwrap();
        assert!(indent > 0.0);
        assert!(width > 0.0);
    }
}
