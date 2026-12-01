//! ボタン・スイッチ・スライダーなど（見た目は WinUI 3 の標準コントロールに合わせる）。

use super::gfx::{self, Align, BODY, Canvas, Rect, TextStyle};
use super::glyph;
use super::surface::Ui;
use super::theme::{Color, Theme};

pub const CONTROL_RADIUS: f32 = 4.0;
pub const CARD_RADIUS: f32 = 8.0;

/// 描くときに持ち回る道具。
pub struct P<'a, H> {
    pub c: &'a mut Canvas,
    pub ui: &'a mut Ui<H>,
    pub t: &'a Theme,
}

impl<H: Clone + PartialEq> P<'_, H> {
    pub fn region(&mut self, r: Rect, hit: H, tip: Option<&'static str>) {
        self.ui.add(self.c, r, hit, tip);
    }

    pub fn card(&self, r: Rect) {
        self.c.fill_round(r, CARD_RADIUS, self.t.card);
        self.c.stroke_round(r, CARD_RADIUS, self.t.card_stroke, 1.0);
    }

    pub fn text(&self, r: Rect, text: &str, style: TextStyle, color: Color) {
        self.c.text(r, text, style, color, Align::Left);
    }

    /// 枠なしのアイコンボタン（32×32）。
    pub fn icon_button(&mut self, r: Rect, glyph: char, size: f32, hit: H, tip: &'static str) {
        let fill = if self.ui.is_pressed(&hit) {
            Some(self.t.subtle_pressed)
        } else if self.ui.is_hover(&hit) {
            Some(self.t.subtle_hover)
        } else {
            None
        };
        if let Some(fill) = fill {
            self.c.fill_round(r, CONTROL_RADIUS, fill);
        }
        let color = if self.ui.is_pressed(&hit) {
            self.t.text_secondary
        } else {
            self.t.text
        };
        self.c.glyph(r, glyph, size, color);
        self.region(r, hit, Some(tip));
    }

    /// ボタンの幅（左のアイコンと右のアイコンも含む）。
    pub fn button_width(text: &str, lead: Option<char>, trail: Option<char>) -> f32 {
        let mut w = 22.0 + gfx::measure(text, BODY).ceil();
        if lead.is_some() {
            w += 14.0 + 8.0;
        }
        if trail.is_some() {
            w += 12.0 + 8.0;
        }
        w
    }

    fn control_fill(&self, hit: &H, accent: bool, enabled: bool) -> (Color, Color) {
        let t = self.t;
        if !enabled {
            return if accent {
                (t.control_pressed, t.text_disabled)
            } else {
                (t.control_pressed, t.text_disabled)
            };
        }
        let pressed = self.ui.is_pressed(hit);
        let hover = self.ui.is_hover(hit);
        if accent {
            let fill = if pressed {
                t.accent_pressed
            } else if hover {
                t.accent_hover
            } else {
                t.accent
            };
            (fill, t.on_accent)
        } else {
            let fill = if pressed {
                t.control_pressed
            } else if hover {
                t.control_hover
            } else {
                t.control
            };
            (fill, if pressed { t.text_secondary } else { t.text })
        }
    }

    /// 文字のボタン（高さ 32）。lead は文字の前、trail は後ろに付けるアイコン。
    #[allow(clippy::too_many_arguments)]
    pub fn button(
        &mut self,
        r: Rect,
        text: &str,
        lead: Option<char>,
        trail: Option<char>,
        hit: H,
        accent: bool,
        enabled: bool,
    ) {
        let (fill, fg) = self.control_fill(&hit, accent, enabled);
        self.c.fill_round(r, CONTROL_RADIUS, fill);
        if !accent || !enabled {
            self.c
                .stroke_round(r, CONTROL_RADIUS, self.t.control_stroke, 1.0);
        }
        let content = Self::button_width(text, lead, trail) - 22.0;
        let mut x = r.x + ((r.w - content) / 2.0).max(11.0);
        if let Some(g) = lead {
            self.c.glyph(Rect::new(x, r.y, 14.0, r.h), g, 14.0, fg);
            x += 22.0;
        }
        let tw = gfx::measure(text, BODY).ceil();
        self.c.text(
            Rect::new(x, r.y, tw + 1.0, r.h),
            text,
            BODY,
            fg,
            Align::Left,
        );
        x += tw + 8.0;
        if let Some(g) = trail {
            self.c.glyph(Rect::new(x, r.y, 12.0, r.h), g, 12.0, fg);
        }
        if enabled {
            self.region(r, hit, None);
        }
    }

    /// 選択肢の箱（ComboBox）。押すと一覧（メニュー）を出す。
    pub fn combo(&mut self, r: Rect, text: &str, placeholder: bool, hit: H) {
        let (fill, _) = self.control_fill(&hit, false, true);
        self.c.fill_round(r, CONTROL_RADIUS, fill);
        self.c
            .stroke_round(r, CONTROL_RADIUS, self.t.control_stroke, 1.0);
        let color = if placeholder {
            self.t.text_secondary
        } else {
            self.t.text
        };
        self.c.text(
            r.inset(11.0, 0.0, 38.0, 0.0),
            text,
            BODY,
            color,
            Align::Left,
        );
        self.c.glyph(
            Rect::new(r.right() - 32.0, r.y, 20.0, r.h),
            glyph::CHEVRON_DOWN,
            12.0,
            self.t.text_secondary,
        );
        self.region(r, hit, None);
    }

    /// オン・オフのスイッチと、その右の「オン」「オフ」の文字。right は右端。描いた幅を返す。
    pub fn toggle(&mut self, right: f32, cy: f32, on: bool, labels: (&str, &str), hit: H) -> f32 {
        let t = self.t;
        let label = if on { labels.0 } else { labels.1 };
        let label_w = gfx::measure(labels.0, BODY)
            .max(gfx::measure(labels.1, BODY))
            .ceil();
        let total = 40.0 + 12.0 + label_w;
        let x = right - total;
        let track = Rect::new(x, cy - 10.0, 40.0, 20.0);
        let hover = self.ui.is_hover(&hit);
        let pressed = self.ui.is_pressed(&hit);
        let knob_r = if pressed {
            7.0
        } else if hover {
            7.0
        } else {
            6.0
        };
        if on {
            self.c
                .fill_round(track, 10.0, if hover { t.accent_hover } else { t.accent });
            self.c
                .circle((track.right() - 10.0, cy), knob_r, t.on_accent);
        } else {
            if hover {
                self.c.fill_round(track, 10.0, t.subtle_hover);
            }
            self.c.stroke_round(track, 10.0, t.strong, 1.0);
            self.c
                .circle((track.x + 10.0, cy), knob_r, t.text_secondary);
        }
        self.c.text(
            Rect::new(x + 52.0, cy - 10.0, label_w + 1.0, 20.0),
            label,
            BODY,
            t.text,
            Align::Left,
        );
        self.region(Rect::new(x, cy - 16.0, total, 32.0), hit, None);
        total
    }

    /// スライダー（0〜100）。r は高さ 32 の範囲。
    pub fn slider(&mut self, r: Rect, value: i32, hit: H) {
        let t = self.t;
        let cy = r.y + r.h / 2.0;
        let left = r.x + 10.0;
        let width = (r.w - 20.0).max(1.0);
        let x = left + width * value.clamp(0, 100) as f32 / 100.0;
        self.c
            .fill_round(Rect::new(left, cy - 2.0, width, 4.0), 2.0, t.strong);
        self.c
            .fill_round(Rect::new(left, cy - 2.0, x - left, 4.0), 2.0, t.accent);
        self.c.circle((x, cy), 10.0, t.thumb);
        self.c.circle_stroke((x, cy), 9.5, t.thumb_stroke, 1.0);
        let inner = if self.ui.is_active(&hit) {
            5.0
        } else if self.ui.is_hover(&hit) {
            7.0
        } else {
            6.0
        };
        self.c.circle(
            (x, cy),
            inner,
            if self.ui.is_hover(&hit) {
                t.accent_hover
            } else {
                t.accent
            },
        );
        self.region(r, hit, None);
    }

    /// 入力欄の枠（中の EDIT は別に置く）。
    pub fn input_box(&self, r: Rect, focused: bool) {
        let t = self.t;
        self.c.fill_round(r, CONTROL_RADIUS, t.input);
        self.c.stroke_round(
            r,
            CONTROL_RADIUS,
            if focused {
                t.control_stroke
            } else {
                t.control_stroke
            },
            1.0,
        );
        if focused {
            self.c.fill(
                Rect::new(r.x + 1.0, r.bottom() - 2.0, r.w - 2.0, 2.0),
                t.accent,
            );
        } else {
            self.c.fill(
                Rect::new(r.x + 2.0, r.bottom() - 1.0, r.w - 4.0, 1.0),
                t.strong,
            );
        }
    }
}

/// 入力欄の枠から、中に置く EDIT の位置（物理ピクセル）を出す。
pub fn edit_rect(box_rect: Rect, c: &Canvas, scale: f32) -> windows::Win32::Foundation::RECT {
    let r = box_rect.offset(c.dx, c.dy);
    Rect::new(r.x + 11.0, r.y + (r.h - 20.0) / 2.0, r.w - 19.0, 20.0).to_px(scale)
}

/// スライダーの位置から値を出す。
pub fn slider_value(r: Rect, x: f32) -> i32 {
    let width = (r.w - 20.0).max(1.0);
    (((x - r.x - 10.0) / width) * 100.0)
        .round()
        .clamp(0.0, 100.0) as i32
}
