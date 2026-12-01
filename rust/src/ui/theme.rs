//! 画面の色。WinUI 3（Windows 11）の色の値に合わせ、背景だけは C# 版と同じ黒・白にする。

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

pub type Color = D2D1_COLOR_F;

/// 0xRRGGBB と不透明度から色を作る。
pub const fn rgba(rgb: u32, a: f32) -> Color {
    Color {
        r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
        g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
        b: (rgb & 0xFF) as f32 / 255.0,
        a,
    }
}

pub const fn rgb(rgb: u32) -> Color {
    rgba(rgb, 1.0)
}

/// GDI 用（0x00BBGGRR）。
pub fn colorref(c: Color) -> u32 {
    let to = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    to(c.r) | (to(c.g) << 8) | (to(c.b) << 16)
}

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub background: Color,
    pub card: Color,
    pub card_stroke: Color,
    pub text: Color,
    pub text_secondary: Color,
    pub text_disabled: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub accent_pressed: Color,
    pub on_accent: Color,
    pub subtle_hover: Color,
    pub subtle_pressed: Color,
    pub control: Color,
    pub control_hover: Color,
    pub control_pressed: Color,
    pub control_stroke: Color,
    /// スライダーの溝・スイッチの枠など、はっきり見せたい線。
    pub strong: Color,
    pub divider: Color,
    pub thumb: Color,
    pub thumb_stroke: Color,
    /// 入力欄の地（EDIT コントロールと同じ不透明の色）。
    pub input: Color,
    pub critical: Color,
}

impl Theme {
    pub fn new(dark: bool) -> Theme {
        let palette = crate::win::accent_palette();
        if dark {
            let accent = rgb(palette[1]);
            Theme {
                dark,
                background: rgb(0x000000),
                card: rgb(0x111111),
                card_stroke: rgb(0x262626),
                text: rgb(0xFFFFFF),
                text_secondary: rgba(0xFFFFFF, 0.786),
                text_disabled: rgba(0xFFFFFF, 0.3628),
                accent,
                accent_hover: Color { a: 0.9, ..accent },
                accent_pressed: Color { a: 0.8, ..accent },
                on_accent: rgb(0x000000),
                subtle_hover: rgba(0xFFFFFF, 0.0605),
                subtle_pressed: rgba(0xFFFFFF, 0.0419),
                control: rgba(0xFFFFFF, 0.0605),
                control_hover: rgba(0xFFFFFF, 0.0837),
                control_pressed: rgba(0xFFFFFF, 0.0326),
                control_stroke: rgba(0xFFFFFF, 0.0698),
                strong: rgba(0xFFFFFF, 0.5442),
                divider: rgba(0xFFFFFF, 0.0837),
                thumb: rgb(0x454545),
                thumb_stroke: rgba(0xFFFFFF, 0.094),
                input: rgb(0x1E1E1E),
                critical: rgb(0xFF99A4),
            }
        } else {
            let accent = rgb(palette[4]);
            Theme {
                dark,
                background: rgb(0xFFFFFF),
                card: rgb(0xF6F6F6),
                card_stroke: rgb(0xE3E3E3),
                text: rgba(0x000000, 0.8956),
                text_secondary: rgba(0x000000, 0.6063),
                text_disabled: rgba(0x000000, 0.3614),
                accent,
                accent_hover: Color { a: 0.9, ..accent },
                accent_pressed: Color { a: 0.8, ..accent },
                on_accent: rgb(0xFFFFFF),
                subtle_hover: rgba(0x000000, 0.0373),
                subtle_pressed: rgba(0x000000, 0.0241),
                control: rgba(0xFFFFFF, 0.7),
                control_hover: rgba(0xF9F9F9, 0.5),
                control_pressed: rgba(0xF9F9F9, 0.3),
                control_stroke: rgba(0x000000, 0.0578),
                strong: rgba(0x000000, 0.4458),
                divider: rgba(0x000000, 0.0803),
                thumb: rgb(0xFFFFFF),
                thumb_stroke: rgba(0x000000, 0.0578),
                input: rgb(0xFFFFFF),
                critical: rgb(0xC42B1C),
            }
        }
    }
}
