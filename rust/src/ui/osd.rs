//! ホットキーで明るさを変えたときに画面の下に出す小さな表示（OSD）。

use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, HWND_TOPMOST, KillTimer, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetTimer,
    SetWindowPos, ShowWindow, WM_ERASEBKGND, WM_PAINT, WM_TIMER, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use super::gfx::{self, Align, BODY, BODY_STRONG, Canvas, Rect};
use super::surface::{Surface, Ui};
use crate::app::App;
use crate::service::OsdMessage;
use crate::win;

const WIDTH: f32 = 300.0;
const HEIGHT: f32 = 56.0;
const TIMER_HIDE: usize = 20;

pub struct Osd {
    pub s: Surface<()>,
    message: Option<OsdMessage>,
}

impl Osd {
    pub fn new() -> Osd {
        // SAFETY: 登録したクラス
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
                super::CLASS,
                windows::core::w!("SoundDeck OSD"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .unwrap_or_default()
        };
        Osd {
            s: Surface::new(hwnd),
            message: None,
        }
    }

    /// at の点があるモニターの下の方に出し、少し経ったら消す。
    pub fn show(&mut self, message: OsdMessage, at: POINT) {
        let (work, scale) = win::monitor_at(at);
        let w = (WIDTH * scale).round() as i32;
        let h = (HEIGHT * scale).round() as i32;
        let x = work.left + (work.right - work.left - w) / 2;
        let y = work.bottom - h - (72.0 * scale).round() as i32;
        self.message = Some(message);
        // SAFETY: 自分のウィンドウ
        unsafe {
            let _ = SetWindowPos(
                self.s.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            SetTimer(Some(self.s.hwnd), TIMER_HIDE, 1600, None);
        }
        self.s.invalidate();
    }

    pub fn hide(&mut self) {
        // SAFETY: 自分のウィンドウ
        unsafe {
            let _ = KillTimer(Some(self.s.hwnd), TIMER_HIDE);
            let _ = ShowWindow(self.s.hwnd, SW_HIDE);
        }
        self.message = None;
        self.s.release();
    }
}

pub fn handle(app: &mut App, msg: u32, wparam: WPARAM, _lparam: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_PAINT => {
            let App { osd, theme, .. } = app;
            let Osd { s, message } = osd;
            let (w, h) = s.size();
            s.paint(|c: &mut Canvas, _ui: &mut Ui<()>| {
                c.clear(theme.background);
                let Some(m) = message.as_ref() else { return };
                let mut x = 18.0;
                c.glyph(Rect::new(x, 0.0, 18.0, h), m.glyph, 18.0, theme.text);
                x += 18.0 + 14.0;
                let right = w - 20.0;
                match m.value {
                    Some(value) => {
                        let vw = gfx::measure(&value.to_string(), BODY_STRONG)
                            .ceil()
                            .max(26.0);
                        let tw = (right - vw - 14.0 - x).max(10.0);
                        c.text(
                            Rect::new(x, h / 2.0 - 19.0, tw, 20.0),
                            &m.text,
                            BODY,
                            theme.text,
                            Align::Left,
                        );
                        let bar = Rect::new(x, h / 2.0 + 6.0, tw, 4.0);
                        c.fill_round(bar, 2.0, theme.strong);
                        let fill = tw * value.clamp(0, 100) as f32 / 100.0;
                        if fill > 0.0 {
                            c.fill_round(Rect::new(bar.x, bar.y, fill, 4.0), 2.0, theme.accent);
                        }
                        c.text(
                            Rect::new(right - vw, 0.0, vw, h),
                            &value.to_string(),
                            BODY_STRONG,
                            theme.text,
                            Align::Right,
                        );
                    }
                    None => c.text(
                        Rect::new(x, 0.0, right - x, h),
                        &m.text,
                        BODY,
                        theme.text,
                        Align::Left,
                    ),
                }
            });
            Some(LRESULT(0))
        }
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_TIMER if wparam.0 == TIMER_HIDE => {
            if app.preview {
                // 確認用の起動では、見比べられるように出したままにする
                // SAFETY: 自分のタイマー
                let _ = unsafe { KillTimer(Some(app.osd.s.hwnd), TIMER_HIDE) };
            } else {
                app.osd.hide();
            }
            Some(LRESULT(0))
        }
        _ => None,
    }
}
