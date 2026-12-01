//! 文字の入力欄。日本語入力（IME）やコピー・貼り付けをそのまま使えるよう、Windows 標準の EDIT を置く。
//! 枠は自分で描き、EDIT はその内側に枠なしで重ねる。

use std::cell::Cell;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DeleteObject, FF_DONTCARE, FW_NORMAL, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS, SetBkColor,
    SetTextColor,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, ES_AUTOHSCROLL, GetParent, GetWindowTextLengthW,
    GetWindowTextW, HMENU, MoveWindow, PostMessageW, SW_HIDE, SW_SHOWNA, SendMessageW,
    SetWindowTextW, ShowWindow, WINDOW_STYLE, WM_CHAR, WM_KEYDOWN, WM_SETFONT, WS_CHILD,
    WS_TABSTOP,
};
use windows::core::{HSTRING, w};

use super::theme::{Theme, colorref};

/// 入力欄で Enter・Esc が押されたとき親へ送る（wParam = キー、lParam = 入力欄の ID）。
pub const WM_EDIT_KEY: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 20;
const EM_SETCUEBANNER: u32 = 0x1501;
const EM_SETSEL: u32 = 0x00B1;
const EM_LIMITTEXT: u32 = 0x00C5;
pub const EN_SETFOCUS: u32 = 0x0100;
pub const EN_KILLFOCUS: u32 = 0x0200;

thread_local! {
    static COLORS: Cell<(u32, u32, isize)> = const { Cell::new((0xFFFFFF, 0, 0)) };
}

/// テーマが変わったときに入力欄の色を変える。
pub fn set_colors(theme: &Theme) {
    let bg = colorref(theme.input);
    let fg = colorref(theme.text);
    let (_, _, old) = COLORS.get();
    // SAFETY: 古いブラシは使い終わっている（描き直しで新しいものを返す）
    unsafe {
        let brush = CreateSolidBrush(COLORREF(bg));
        COLORS.set((bg, fg, brush.0 as isize));
        if old != 0 {
            let _ = DeleteObject(HBRUSH(old as *mut _).into());
        }
    }
}

/// WM_CTLCOLOREDIT の返事（App を借りずに答えられるように、色はスレッドローカルに置く）。
pub fn on_ctlcolor(wparam: WPARAM) -> LRESULT {
    let (bg, fg, brush) = COLORS.get();
    let hdc = HDC(wparam.0 as *mut _);
    // SAFETY: WM_CTLCOLOREDIT の HDC
    unsafe {
        SetTextColor(hdc, COLORREF(fg));
        SetBkColor(hdc, COLORREF(bg));
    }
    LRESULT(brush)
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    let vk = wparam.0 as u16;
    match msg {
        WM_KEYDOWN if vk == VK_RETURN.0 || vk == VK_ESCAPE.0 => {
            // SAFETY: 親は生きている（入力欄は親より先に消える）
            unsafe {
                if let Ok(parent) = GetParent(hwnd) {
                    let _ = PostMessageW(
                        Some(parent),
                        WM_EDIT_KEY,
                        WPARAM(vk as usize),
                        LPARAM(data as isize),
                    );
                }
            }
            LRESULT(0)
        }
        // Enter・Esc の「ポン」という音を鳴らさない
        WM_CHAR if wparam.0 == 0x0D || wparam.0 == 0x1B => LRESULT(0),
        // SAFETY: 既定の処理へ渡す
        _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
    }
}

pub fn text(hwnd: HWND) -> String {
    // SAFETY: バッファの長さを渡している
    unsafe {
        let len = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buf = vec![0u16; len + 1];
        let n = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..n])
    }
}

struct Item<K> {
    key: K,
    hwnd: HWND,
    id: u16,
    used: bool,
    rect: RECT,
    visible: bool,
}

/// 画面に置いている入力欄。描くたびに place で位置を合わせ、描かなかったものは消す。
pub struct Edits<K> {
    items: Vec<Item<K>>,
    next_id: u16,
    font: Option<(u32, HFONT)>,
}

impl<K> Default for Edits<K> {
    fn default() -> Self {
        Edits {
            items: Vec::new(),
            next_id: 100,
            font: None,
        }
    }
}

impl<K: Clone + PartialEq> Edits<K> {
    pub fn begin(&mut self) {
        for item in &mut self.items {
            item.used = false;
        }
    }

    fn font(&mut self, dpi: u32) -> HFONT {
        if let Some((d, font)) = self.font
            && d == dpi
        {
            return font;
        }
        // SAFETY: 古いフォントは入力欄に付け替えてから消す
        unsafe {
            let font = CreateFontW(
                -(((14 * dpi + 48) / 96) as i32),
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                FF_DONTCARE.0 as u32,
                w!("Segoe UI"),
            );
            for item in &self.items {
                SendMessageW(
                    item.hwnd,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
            if let Some((_, old)) = self.font.replace((dpi, font)) {
                let _ = DeleteObject(old.into());
            }
            font
        }
    }

    /// 入力欄を置く。rect は物理ピクセル（EDIT 本体の位置）。initial は作ったときだけ入れる。
    #[allow(clippy::too_many_arguments)]
    pub fn place(
        &mut self,
        parent: HWND,
        key: K,
        rect: RECT,
        visible: bool,
        initial: &str,
        placeholder: &str,
        dpi: u32,
    ) -> HWND {
        let font = self.font(dpi);
        if let Some(item) = self.items.iter_mut().find(|i| i.key == key) {
            item.used = true;
            // SAFETY: 自分で作った入力欄
            unsafe {
                if item.rect != rect {
                    let _ = MoveWindow(
                        item.hwnd,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        true,
                    );
                    item.rect = rect;
                }
                if item.visible != visible {
                    let _ = ShowWindow(item.hwnd, if visible { SW_SHOWNA } else { SW_HIDE });
                    item.visible = visible;
                }
            }
            return item.hwnd;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(100);
        // SAFETY: 親は自分のウィンドウ
        unsafe {
            let Ok(hwnd) = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                &HSTRING::from(initial),
                WS_CHILD | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                Some(parent),
                Some(HMENU(id as usize as *mut _)),
                None,
                None,
            ) else {
                return HWND::default();
            };
            SendMessageW(
                hwnd,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            SendMessageW(hwnd, EM_LIMITTEXT, Some(WPARAM(64)), None);
            let cue = crate::win::to_wide(placeholder);
            SendMessageW(
                hwnd,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(cue.as_ptr() as isize)),
            );
            let _ = SetWindowSubclass(hwnd, Some(subclass), 1, id as usize);
            if visible {
                let _ = ShowWindow(hwnd, SW_SHOWNA);
            }
            self.items.push(Item {
                key,
                hwnd,
                id,
                used: true,
                rect,
                visible,
            });
            hwnd
        }
    }

    /// 今回描かなかった入力欄を消す。
    pub fn end(&mut self) {
        self.items.retain(|item| {
            if !item.used {
                // SAFETY: 自分で作った入力欄
                let _ = unsafe { DestroyWindow(item.hwnd) };
            }
            item.used
        });
    }

    pub fn clear(&mut self) {
        self.begin();
        self.end();
    }

    pub fn key(&self, id: u16) -> Option<K> {
        self.items
            .iter()
            .find(|i| i.id == id)
            .map(|i| i.key.clone())
    }

    pub fn hwnd(&self, key: &K) -> Option<HWND> {
        self.items.iter().find(|i| &i.key == key).map(|i| i.hwnd)
    }

    /// フォーカスがある入力欄（無ければ None）。
    pub fn focused(&self) -> Option<(K, HWND)> {
        // SAFETY: 値を返すだけ
        let focus = unsafe { GetFocus() };
        self.items
            .iter()
            .find(|i| i.hwnd == focus)
            .map(|i| (i.key.clone(), i.hwnd))
    }

    pub fn is_focused(&self, key: &K) -> bool {
        // SAFETY: 値を返すだけ
        let focus = unsafe { GetFocus() };
        self.hwnd(key).is_some_and(|h| h == focus)
    }

    pub fn set_text(&self, key: &K, text: &str) {
        if let Some(hwnd) = self.hwnd(key) {
            // SAFETY: 自分で作った入力欄
            unsafe {
                let _ = SetWindowTextW(hwnd, &HSTRING::from(text));
                SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
        }
    }
}

impl<K> Drop for Edits<K> {
    fn drop(&mut self) {
        // SAFETY: 自分で作ったもの
        unsafe {
            for item in &self.items {
                let _ = DestroyWindow(item.hwnd);
            }
            if let Some((_, font)) = self.font.take() {
                let _ = DeleteObject(font.into());
            }
        }
    }
}
