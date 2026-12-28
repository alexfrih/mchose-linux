use eframe::egui::emath::Numeric;
use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{
    self, Align, Align2, CornerRadius, CursorIcon, Direction, EventFilter, FontId, Key, Modifiers,
    Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};

#[derive(Clone, Default)]
struct SliderMemory {
    drag_value: Option<f64>,
    optimistic: Option<(f64, f64, f64)>,
    editing: Option<String>,
    select_all: bool,
    refocus_slider: bool,
}

pub fn snap_and_clamp(raw: f64, min: f64, max: f64, step: f64) -> f64 {
    if !raw.is_finite() {
        return min;
    }
    let clamped = raw.clamp(min, max);
    let snapped = if step > 0.0 {
        min + ((clamped - min) / step).round() * step
    } else {
        clamped
    };
    let final_val = snapped.clamp(min, max);
    if final_val == 0.0 {
        0.0
    } else {
        final_val
    }
}

pub fn step_value(current: f64, delta_steps: f64, min: f64, max: f64, step: f64) -> f64 {
    let eff_step = if step > 0.0 { step } else { 1.0 };
    snap_and_clamp(current + delta_steps * eff_step, min, max, step)
}

pub fn format_raw_number(value: f64) -> String {
    if (value - value.round()).abs() < 1e-6 {
        let int_val = value.round();
        if int_val == 0.0 {
            "0".to_string()
        } else {
            format!("{}", int_val as i64)
        }
    } else {
        let mut s = format!("{:.10}", value);
        while s.ends_with('0') && s.contains('.') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
        if s == "-0" {
            "0".to_string()
        } else {
            s
        }
    }
}

pub fn format_slider_value(value: f64, suffix: &str, zero_text: Option<&str>) -> String {
    if let Some(zt) = zero_text {
        if value.abs() < 1e-6 {
            return zt.to_string();
        }
    }
    format!("{}{}", format_raw_number(value), suffix)
}

pub fn parse_slider_input(input: &str, suffix: &str, zero_text: Option<&str>) -> Option<f64> {
    let mut s = input.trim().to_string();
    s = s.replace('\u{2212}', "-");
    if s.is_empty() {
        return None;
    }

    if let Some(zt) = zero_text {
        if s.eq_ignore_ascii_case(zt.trim()) {
            return Some(0.0);
        }
    }

    let suf_trimmed = suffix.trim();
    if !suf_trimmed.is_empty() {
        if s.ends_with(suffix) {
            s.truncate(s.len() - suffix.len());
        } else if s.ends_with(suf_trimmed) {
            s.truncate(s.len() - suf_trimmed.len());
        } else if suf_trimmed.is_ascii() {
            let s_lower = s.to_lowercase();
            let suf_lower = suf_trimmed.to_lowercase();
            if s_lower.ends_with(&suf_lower) {
                s.truncate(s.len() - suf_trimmed.len());
            }
        }
    }

    s = s.trim().to_string();
    s = s.replace(' ', "");

    let v: f64 = s.parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    Some(if v == 0.0 { 0.0 } else { v })
}

pub struct EditableSlider<'a, T: Numeric> {
    id_salt: &'a str,
    value: &'a mut T,
    range: std::ops::RangeInclusive<T>,
    step: f64,
    logarithmic: bool,
    trailing_fill: bool,
    suffix: &'a str,
    zero_text: Option<&'a str>,
    readout_width: f32,
    coarse_multiplier: f64,
}

impl<'a, T: Numeric> EditableSlider<'a, T> {
    pub fn new(id_salt: &'a str, value: &'a mut T, range: std::ops::RangeInclusive<T>) -> Self {
        Self {
            id_salt,
            value,
            range,
            step: 1.0,
            logarithmic: false,
            trailing_fill: true,
            suffix: "",
            zero_text: None,
            readout_width: 56.0,
            coarse_multiplier: 10.0,
        }
    }

    pub fn step(mut self, step: f64) -> Self {
        self.step = step;
        self
    }

    pub fn logarithmic(mut self, logarithmic: bool) -> Self {
        self.logarithmic = logarithmic;
        self
    }

    pub fn trailing_fill(mut self, trailing_fill: bool) -> Self {
        self.trailing_fill = trailing_fill;
        self
    }

    pub fn suffix(mut self, suffix: &'a str) -> Self {
        self.suffix = suffix;
        self
    }

    pub fn zero_text(mut self, zero_text: &'a str) -> Self {
        self.zero_text = Some(zero_text);
        self
    }

    pub fn readout_width(mut self, width: f32) -> Self {
        self.readout_width = width;
        self
    }

    pub fn show(self, ui: &mut Ui) -> bool {
        let base_id = ui.make_persistent_id(self.id_salt);
        let edit_id = base_id.with("edit");
        let now = ui.input(|i| i.time);
        let min = (*self.range.start()).to_f64();
        let max = (*self.range.end()).to_f64();
        let external = self.value.to_f64();

        let mut mem: SliderMemory = ui.ctx().data_mut(|d| d.get_temp(base_id).unwrap_or_default());

        if let Some((_, src, ts)) = mem.optimistic {
            if (external - src).abs() > f64::EPSILON || now - ts > 1.0 {
                mem.optimistic = None;
            }
        }

        let start_val = snap_and_clamp(
            mem.drag_value
                .or_else(|| mem.optimistic.map(|(v, _, _)| v))
                .unwrap_or(external),
            min,
            max,
            self.step,
        );
        let mut val = start_val;
        let mut committed = false;

        let is_rtl = ui.layout().main_dir() == Direction::RightToLeft;

        if is_rtl {
            show_readout(
                ui,
                &mut val,
                external,
                min,
                max,
                self.step,
                self.suffix,
                self.zero_text,
                self.readout_width,
                edit_id,
                now,
                &mut mem,
                &mut committed,
            );
            ui.add_space(4.0);
            show_slider(
                ui,
                &mut val,
                start_val,
                external,
                min,
                max,
                self.step,
                self.logarithmic,
                self.trailing_fill,
                self.coarse_multiplier,
                edit_id,
                now,
                &mut mem,
                &mut committed,
            );
        } else {
            show_slider(
                ui,
                &mut val,
                start_val,
                external,
                min,
                max,
                self.step,
                self.logarithmic,
                self.trailing_fill,
                self.coarse_multiplier,
                edit_id,
                now,
                &mut mem,
                &mut committed,
            );
            ui.add_space(4.0);
            show_readout(
                ui,
                &mut val,
                external,
                min,
                max,
                self.step,
                self.suffix,
                self.zero_text,
                self.readout_width,
                edit_id,
                now,
                &mut mem,
                &mut committed,
            );
        }

        ui.ctx().data_mut(|d| d.insert_temp(base_id, mem));

        *self.value = T::from_f64(val);
        committed
    }
}

#[allow(clippy::too_many_arguments)]
fn show_slider(
    ui: &mut Ui,
    val: &mut f64,
    start_val: f64,
    external: f64,
    min: f64,
    max: f64,
    step: f64,
    logarithmic: bool,
    trailing_fill: bool,
    coarse_multiplier: f64,
    edit_id: egui::Id,
    now: f64,
    mem: &mut SliderMemory,
    committed: &mut bool,
) {
    let slider = egui::Slider::new(val, min..=max)
        .show_value(false)
        .clamping(egui::SliderClamping::Always)
        .step_by(step)
        .logarithmic(logarithmic)
        .trailing_fill(trailing_fill);

    let r = ui.add(slider);
    ui.memory_mut(|m| m.interested_in_focus(r.id, ui.layer_id()));

    if mem.refocus_slider {
        r.request_focus();
        mem.refocus_slider = false;
    }

    if r.drag_started() || r.clicked() || r.is_pointer_button_down_on() {
        r.request_focus();
        mem.editing = None;
    }

    if r.has_focus() && mem.editing.is_none() {
        ui.painter().rect_stroke(
            r.rect.expand(2.0),
            CornerRadius::same(6),
            Stroke::new(1.5, super::HOT.gamma_multiply(0.75)),
            StrokeKind::Outside,
        );

        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                r.id,
                EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            );
        });

        let mut want_edit = false;
        let mut want_unfocus = false;

        ui.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::Enter)
                || i.consume_key(Modifiers::NONE, Key::F2)
            {
                want_edit = true;
            } else if i.consume_key(Modifiers::NONE, Key::Escape) {
                want_unfocus = true;
            } else if i.consume_key(Modifiers::NONE, Key::Home) {
                *val = snap_and_clamp(min, min, max, step);
            } else if i.consume_key(Modifiers::NONE, Key::End) {
                *val = snap_and_clamp(max, min, max, step);
            } else {
                // egui::Slider already applies ±1 step on ArrowLeft/ArrowRight
                // (even while Shift is held), so add (coarse - 1) on Shift+Left/Right.
                let shift_right = i.count_and_consume_key(Modifiers::SHIFT, Key::ArrowRight) as f64;
                let shift_left = i.count_and_consume_key(Modifiers::SHIFT, Key::ArrowLeft) as f64;
                let up = i.count_and_consume_key(Modifiers::NONE, Key::ArrowUp) as f64;
                let down = i.count_and_consume_key(Modifiers::NONE, Key::ArrowDown) as f64;
                let shift_up = i.count_and_consume_key(Modifiers::SHIFT, Key::ArrowUp) as f64;
                let shift_down = i.count_and_consume_key(Modifiers::SHIFT, Key::ArrowDown) as f64;
                let pg_up = i.count_and_consume_key(Modifiers::NONE, Key::PageUp) as f64;
                let pg_down = i.count_and_consume_key(Modifiers::NONE, Key::PageDown) as f64;

                let delta_steps = (shift_right - shift_left) * (coarse_multiplier - 1.0)
                    + (up - down)
                    + (shift_up - shift_down + pg_up - pg_down) * coarse_multiplier;

                if delta_steps != 0.0 {
                    *val = step_value(*val, delta_steps, min, max, step);
                }
            }
        });

        if want_edit {
            mem.editing = Some(format_raw_number(*val));
            mem.select_all = true;
            ui.memory_mut(|m| m.request_focus(edit_id));
            ui.ctx().request_repaint();
        } else if want_unfocus {
            r.surrender_focus();
        }
    }

    let snapped = snap_and_clamp(*val, min, max, step);
    *val = snapped;

    if r.dragged() {
        mem.drag_value = Some(snapped);
    } else if r.drag_stopped() {
        mem.drag_value = None;
        if (snapped - external).abs() > f64::EPSILON {
            mem.optimistic = Some((snapped, external, now));
            *committed = true;
        }
    } else if (snapped - start_val).abs() > f64::EPSILON && mem.editing.is_none() {
        mem.optimistic = Some((snapped, external, now));
        *committed = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn show_readout(
    ui: &mut Ui,
    val: &mut f64,
    external: f64,
    min: f64,
    max: f64,
    step: f64,
    suffix: &str,
    zero_text: Option<&str>,
    readout_width: f32,
    edit_id: egui::Id,
    now: f64,
    mem: &mut SliderMemory,
    committed: &mut bool,
) {
    if mem.editing.is_none() {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(readout_width, 24.0), Sense::click());
        let resp = resp
            .on_hover_cursor(CursorIcon::Text)
            .on_hover_text("Click to edit value");

        let hovered = resp.hovered();
        let fill_color = if hovered {
            super::CHIP
        } else {
            super::CHIP.gamma_multiply(0.45)
        };
        let stroke_color = if hovered {
            super::LINE
        } else {
            super::LINE.gamma_multiply(0.4)
        };

        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), fill_color);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(1.0, stroke_color),
            StrokeKind::Inside,
        );

        let text = format_slider_value(*val, suffix, zero_text);
        let text_color = if hovered { super::TEXT } else { super::MUTED };
        ui.painter().text(
            rect.right_center() - Vec2::new(6.0, 0.0),
            Align2::RIGHT_CENTER,
            text,
            FontId::proportional(12.0),
            text_color,
        );

        if resp.clicked() {
            mem.editing = Some(format_raw_number(*val));
            mem.select_all = true;
            ui.memory_mut(|m| m.request_focus(edit_id));
        }
    } else {
        let buf = mem.editing.as_mut().unwrap();
        let esc = ui.input(|i| i.key_pressed(Key::Escape));
        let enter = ui.input(|i| i.key_pressed(Key::Enter));

        let edit_resp = ui.add_sized(
            Vec2::new(readout_width, 24.0),
            TextEdit::singleline(buf)
                .id(edit_id)
                .desired_width((readout_width - 10.0).max(28.0))
                .horizontal_align(Align::RIGHT)
                .font(FontId::proportional(12.0))
                .text_color(super::TEXT),
        );

        if mem.select_all {
            edit_resp.request_focus();
            let mut state = TextEdit::load_state(ui.ctx(), edit_id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::default(),
                CCursor::new(buf.chars().count()),
            )));
            state.store(ui.ctx(), edit_resp.id);
            mem.select_all = false;
        } else if esc {
            mem.editing = None;
            edit_resp.surrender_focus();
            mem.refocus_slider = true;
        } else if edit_resp.lost_focus() || enter {
            if let Some(parsed) = parse_slider_input(buf, suffix, zero_text) {
                let new_val = snap_and_clamp(parsed, min, max, step);
                *val = new_val;
                if (new_val - external).abs() > f64::EPSILON {
                    mem.optimistic = Some((new_val, external, now));
                    *committed = true;
                }
            }
            mem.editing = None;
            if enter {
                mem.refocus_slider = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_snap_and_clamp_dpi() {
        assert_eq!(snap_and_clamp(100.0, 50.0, 42000.0, 50.0), 100.0);
        assert_eq!(snap_and_clamp(101.0, 50.0, 42000.0, 50.0), 100.0);
        assert_eq!(snap_and_clamp(106.0, 50.0, 42000.0, 50.0), 100.0);
        assert_eq!(snap_and_clamp(107.0, 50.0, 42000.0, 50.0), 100.0);
        assert_eq!(snap_and_clamp(124.0, 50.0, 42000.0, 50.0), 100.0);
        assert_eq!(snap_and_clamp(126.0, 50.0, 42000.0, 50.0), 150.0);
        assert_eq!(snap_and_clamp(40.0, 50.0, 42000.0, 50.0), 50.0);
        assert_eq!(snap_and_clamp(43000.0, 50.0, 42000.0, 50.0), 42000.0);
    }

    #[test]
    fn test_snap_and_clamp_rotation() {
        assert_eq!(snap_and_clamp(-1.6, -30.0, 30.0, 1.0), -2.0);
        assert_eq!(snap_and_clamp(-1.4, -30.0, 30.0, 1.0), -1.0);
        assert_eq!(snap_and_clamp(1.4, -30.0, 30.0, 1.0), 1.0);
        assert_eq!(snap_and_clamp(1.6, -30.0, 30.0, 1.0), 2.0);
        assert_eq!(snap_and_clamp(-35.0, -30.0, 30.0, 1.0), -30.0);
    }

    #[test]
    fn test_snap_and_clamp_non_finite() {
        assert_eq!(snap_and_clamp(f64::NAN, 50.0, 42000.0, 50.0), 50.0);
        assert_eq!(snap_and_clamp(f64::INFINITY, 50.0, 42000.0, 50.0), 50.0);
        assert_eq!(snap_and_clamp(f64::NEG_INFINITY, 50.0, 42000.0, 50.0), 50.0);
    }

    #[test]
    fn test_snap_and_clamp_neg_zero() {
        let v = snap_and_clamp(-0.1, -30.0, 30.0, 1.0);
        assert_eq!(v, 0.0);
        assert!(!v.is_sign_negative());
    }

    #[test]
    fn test_step_value() {
        assert_eq!(step_value(100.0, 1.0, 50.0, 42000.0, 50.0), 150.0);
        assert_eq!(step_value(100.0, -1.0, 50.0, 42000.0, 50.0), 50.0);
        assert_eq!(step_value(100.0, 10.0, 50.0, 42000.0, 50.0), 600.0);
        assert_eq!(step_value(42000.0, 1.0, 50.0, 42000.0, 50.0), 42000.0);
    }

    #[test]
    fn test_format_raw_number() {
        assert_eq!(format_raw_number(1600.0), "1600");
        assert_eq!(format_raw_number(-5.0), "-5");
        assert_eq!(format_raw_number(0.0), "0");
        assert_eq!(format_raw_number(-0.0), "0");
        assert_eq!(format_raw_number(1.5), "1.5");
        assert_eq!(format_raw_number(1.23456789), "1.23456789");
    }

    #[test]
    fn test_format_slider_value() {
        assert_eq!(format_slider_value(0.0, "", Some("off")), "off");
        assert_eq!(format_slider_value(0.0, " ms", None), "0 ms");
        assert_eq!(format_slider_value(-5.0, "\u{00B0}", None), "-5\u{00B0}");
        assert_eq!(format_slider_value(1600.0, " dpi", None), "1600 dpi");
    }

    #[test]
    fn test_parse_slider_input() {
        assert_eq!(parse_slider_input("1600", "", None), Some(1600.0));
        assert_eq!(parse_slider_input("1600 dpi", " dpi", None), Some(1600.0));
        assert_eq!(parse_slider_input("3 ms", " ms", None), Some(3.0));
        assert_eq!(parse_slider_input("15 min", " min", None), Some(15.0));
        assert_eq!(parse_slider_input("4/5", "/5", None), Some(4.0));
        assert_eq!(parse_slider_input("2/2", "/2", None), Some(2.0));
        assert_eq!(parse_slider_input("80%", "%", None), Some(80.0));
        assert_eq!(parse_slider_input("-10\u{00B0}", "\u{00B0}", None), Some(-10.0));
        assert_eq!(parse_slider_input("\u{2212}10", "", None), Some(-10.0));
        
        assert_eq!(parse_slider_input("off", "", Some("off")), Some(0.0));
        assert_eq!(parse_slider_input("OFF", "", Some("off")), Some(0.0));
        assert_eq!(parse_slider_input("0", "", Some("off")), Some(0.0));
        
        assert_eq!(parse_slider_input("  1600  ", " dpi", None), Some(1600.0));
        
        assert_eq!(parse_slider_input("", "", None), None);
        assert_eq!(parse_slider_input("abc", "", None), None);
        assert_eq!(parse_slider_input("NaN", "", None), None);
        assert_eq!(parse_slider_input("inf", "", None), None);
    }
}
