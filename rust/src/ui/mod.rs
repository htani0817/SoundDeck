//! 画面（フライアウト・OSD・設定）。

pub mod edit;
pub mod flyout;
pub mod gfx;
pub mod glyph;
pub mod osd;
pub mod settings;
pub mod surface;
pub mod theme;
pub mod widgets;

use std::cell::Cell;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, IDC_ARROW, LoadCursorW, LoadIconW, RegisterClassExW, WNDCLASSEXW,
    WNDPROC,
};
use windows::core::{BOOL, PCWSTR, w};

thread_local! {
    static DARK: Cell<bool> = const { Cell::new(true) };
}

pub fn is_dark() -> bool {
    DARK.get()
}

pub fn set_dark(dark: bool) {
    DARK.set(dark);
}

pub const CLASS: PCWSTR = w!("SoundDeck.Window");

pub fn register_class(proc: WNDPROC) {
    // SAFETY: 静的な名前とアプリのアイコン（リソース番号 1）
    unsafe {
        let instance =
            windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: proc,
            hInstance: instance.into(),
            hIcon: LoadIconW(Some(instance.into()), crate::win::int_resource(1))
                .unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

/// 枠の見た目（ダークのタイトルバー、角の丸み、タイトルバーの色）。
pub fn apply_frame(hwnd: HWND, dark: bool, round: bool, caption: Option<theme::Color>) {
    // SAFETY: 値はこの関数の中の変数
    unsafe {
        let value = BOOL::from(dark);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const _ as _,
            4,
        );
        if round {
            let pref = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &pref as *const _ as _,
                4,
            );
        }
        if let Some(c) = caption {
            let color = theme::colorref(c);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &color as *const _ as _, 4);
        }
    }
}
