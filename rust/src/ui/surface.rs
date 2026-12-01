//! 自分で描くウィンドウの共通部分（描画・マウス・当たり判定・ツールチップ）。
//! 画面は毎回すべて描き直し、描くときに「どこを押すと何が起きるか」（Region）を記録する。

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT, ScreenToClient,
};
use windows::Win32::UI::Controls::{
    SetWindowTheme, TOOLTIPS_CLASSW, TTF_SUBCLASS, TTM_ADDTOOLW, TTM_DELTOOLW, TTM_SETMAXTIPWIDTH,
    TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DestroyWindow, GetClientRect, SendMessageW, WINDOW_STYLE,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PWSTR, w};

use super::gfx::{self, Canvas, Rect};

const WM_MOUSELEAVE: u32 = 0x02A3;

pub struct Region<H> {
    pub rect: Rect,
    pub hit: H,
    pub tip: Option<&'static str>,
}

/// 1 回の描画で記録した当たり判定と、マウスの状態。
pub struct Ui<H> {
    pub regions: Vec<Region<H>>,
    pub hover: Option<H>,
    pub pressed: Option<H>,
    /// マウスの位置（DIP）。ウィンドウの外なら None。
    pub mouse: Option<(f32, f32)>,
    /// スライダーを掴んでいる間、その当たり判定と枠。
    pub drag: Option<(H, Rect)>,
    /// 当たり判定を切り取る範囲（スクロールする部分の外を押せないように）。
    pub clip: Option<Rect>,
}

impl<H: Clone + PartialEq> Default for Ui<H> {
    fn default() -> Self {
        Ui {
            regions: Vec::new(),
            hover: None,
            pressed: None,
            mouse: None,
            drag: None,
            clip: None,
        }
    }
}

impl<H: Clone + PartialEq> Ui<H> {
    /// 当たり判定を足す。r は描いたときの座標（Canvas の平行移動の前）。
    pub fn add(&mut self, c: &Canvas, r: Rect, hit: H, tip: Option<&'static str>) {
        let r = r.offset(c.dx, c.dy);
        let r = match self.clip {
            Some(clip) => match r.intersect(&clip) {
                Some(r) => r,
                None => return,
            },
            None => r,
        };
        self.regions.push(Region { rect: r, hit, tip });
    }

    /// 点にある当たり判定（後から足したものが上）。
    pub fn hit_at(&self, p: (f32, f32)) -> Option<(H, Rect)> {
        self.regions
            .iter()
            .rev()
            .find(|r| r.rect.contains(p))
            .map(|r| (r.hit.clone(), r.rect))
    }

    pub fn is_hover(&self, hit: &H) -> bool {
        self.hover.as_ref() == Some(hit)
            && (self.pressed.is_none() || self.pressed.as_ref() == Some(hit))
    }

    pub fn is_pressed(&self, hit: &H) -> bool {
        self.pressed.as_ref() == Some(hit) && self.hover.as_ref() == Some(hit)
    }

    /// 掴んでいる、または押している（スライダーのつまみを小さくする）。
    pub fn is_active(&self, hit: &H) -> bool {
        self.drag.as_ref().is_some_and(|(h, _)| h == hit) || self.is_pressed(hit)
    }
}

pub enum Pointer<H> {
    /// 押して、同じ所で離した。
    Click(H),
    /// 押した瞬間（スライダーはここから動かす）。
    Down(H, Rect, (f32, f32)),
    /// 掴んだまま動かした。
    Drag(H, Rect, (f32, f32)),
    /// 掴んでいたものを離した。
    Release(H),
    /// 何も無い所を押した（入力欄からフォーカスを外すのに使う）。
    DownOutside,
    /// ホイール。当たり判定と回転量（120 で 1 段）。
    Wheel(Option<H>, i32),
}

pub struct Surface<H> {
    pub hwnd: HWND,
    canvas: Option<Canvas>,
    pub ui: Ui<H>,
    tooltip: HWND,
    tips: Vec<(Rect, &'static str)>,
    tracking: bool,
}

impl<H: Clone + PartialEq> Surface<H> {
    pub fn new(hwnd: HWND) -> Surface<H> {
        Surface {
            hwnd,
            canvas: None,
            ui: Ui::default(),
            tooltip: HWND::default(),
            tips: Vec::new(),
            tracking: false,
        }
    }

    pub fn dpi(&self) -> u32 {
        gfx::dpi_of(self.hwnd)
    }

    pub fn scale(&self) -> f32 {
        self.dpi() as f32 / 96.0
    }

    pub fn client_px(&self) -> (i32, i32) {
        let mut rc = RECT::default();
        // SAFETY: 受け取り先は手元の変数
        let _ = unsafe { GetClientRect(self.hwnd, &mut rc) };
        (rc.right - rc.left, rc.bottom - rc.top)
    }

    /// 中身の大きさ（DIP）。
    pub fn size(&self) -> (f32, f32) {
        let (w, h) = self.client_px();
        let s = self.scale();
        (w as f32 / s, h as f32 / s)
    }

    pub fn invalidate(&self) {
        // SAFETY: 自分のウィンドウ
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    /// 隠したとき。描画先を捨ててメモリを返す。
    pub fn release(&mut self) {
        self.canvas = None;
        self.ui = Ui::default();
        self.tracking = false;
        self.sync_tips(Vec::new());
    }

    /// WM_PAINT。draw で中身を描き、当たり判定を記録する。
    pub fn paint(&mut self, draw: impl FnOnce(&mut Canvas, &mut Ui<H>)) {
        let mut ps = PAINTSTRUCT::default();
        // SAFETY: BeginPaint と EndPaint を対で呼ぶ
        let hdc = unsafe { BeginPaint(self.hwnd, &mut ps) };
        if self.canvas.is_none() {
            self.canvas = Canvas::new();
        }
        let size = self.client_px();
        let dpi = self.dpi();
        let mut ok = true;
        if let Some(canvas) = self.canvas.as_mut()
            && canvas.begin(hdc, size, dpi)
        {
            self.ui.regions.clear();
            self.ui.clip = None;
            draw(canvas, &mut self.ui);
            canvas.translate(0.0, 0.0);
            ok = canvas.end();
        }
        // SAFETY: BeginPaint と対
        unsafe {
            let _ = EndPaint(self.hwnd, &ps);
        }
        if !ok {
            // 描画先が使えなくなった（画面の設定が変わったなど）。作り直して描き直す
            self.canvas = None;
            self.invalidate();
            return;
        }
        let tips: Vec<(Rect, &'static str)> = self
            .ui
            .regions
            .iter()
            .filter_map(|r| r.tip.map(|t| (r.rect, t)))
            .collect();
        self.sync_tips(tips);
        // 描き直しで当たり判定が動いたら、マウスの下にあるものを選び直す
        if self.ui.drag.is_none() {
            let hover = self
                .ui
                .mouse
                .and_then(|p| self.ui.hit_at(p))
                .map(|(h, _)| h);
            if hover != self.ui.hover {
                self.ui.hover = hover;
                self.invalidate();
            }
        }
    }

    fn point(&self, lparam: LPARAM) -> (f32, f32) {
        let s = self.scale();
        let x = (lparam.0 & 0xFFFF) as i16 as f32;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
        (x / s, y / s)
    }

    /// マウスのメッセージを当たり判定に変える。
    pub fn pointer(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<Pointer<H>> {
        match msg {
            WM_MOUSEMOVE => {
                let p = self.point(lparam);
                self.ui.mouse = Some(p);
                if !self.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: self.hwnd,
                        dwHoverTime: 0,
                    };
                    // SAFETY: cbSize を入れた構造体
                    let _ = unsafe { TrackMouseEvent(&mut tme) };
                    self.tracking = true;
                }
                if let Some((hit, rect)) = self.ui.drag.clone() {
                    return Some(Pointer::Drag(hit, rect, p));
                }
                let hover = self.ui.hit_at(p).map(|(h, _)| h);
                if hover != self.ui.hover {
                    self.ui.hover = hover;
                    self.invalidate();
                }
                None
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                self.ui.mouse = None;
                if self.ui.drag.is_none() && self.ui.hover.take().is_some() {
                    self.invalidate();
                }
                None
            }
            WM_LBUTTONDOWN => {
                let p = self.point(lparam);
                self.ui.mouse = Some(p);
                // SAFETY: 自分のウィンドウ
                unsafe { SetCapture(self.hwnd) };
                match self.ui.hit_at(p) {
                    Some((hit, rect)) => {
                        self.ui.hover = Some(hit.clone());
                        self.ui.pressed = Some(hit.clone());
                        self.invalidate();
                        Some(Pointer::Down(hit, rect, p))
                    }
                    None => Some(Pointer::DownOutside),
                }
            }
            WM_LBUTTONUP => {
                let p = self.point(lparam);
                // SAFETY: SetCapture と対
                let _ = unsafe { ReleaseCapture() };
                let pressed = self.ui.pressed.take();
                let dragged = self.ui.drag.take();
                self.ui.hover = self.ui.hit_at(p).map(|(h, _)| h);
                self.invalidate();
                if let Some((hit, _)) = dragged {
                    return Some(Pointer::Release(hit));
                }
                match pressed {
                    Some(hit) if self.ui.hover.as_ref() == Some(&hit) => Some(Pointer::Click(hit)),
                    _ => None,
                }
            }
            WM_MOUSEWHEEL => {
                // ホイールの位置は画面座標で来る
                let mut pt = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                // SAFETY: 受け取り先は手元の変数
                let _ = unsafe { ScreenToClient(self.hwnd, &mut pt) };
                let s = self.scale();
                let hit = self
                    .ui
                    .hit_at((pt.x as f32 / s, pt.y as f32 / s))
                    .map(|(h, _)| h);
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
                Some(Pointer::Wheel(hit, delta))
            }
            _ => None,
        }
    }

    /// ツールチップの範囲を描いた内容に合わせる（変わったときだけ作り直す）。
    fn sync_tips(&mut self, tips: Vec<(Rect, &'static str)>) {
        if tips == self.tips {
            return;
        }
        let scale = self.scale();
        // SAFETY: ツールチップは自分のウィンドウに付けたもの
        unsafe {
            if self.tooltip.0.is_null() {
                if tips.is_empty() {
                    return;
                }
                let Ok(tooltip) = CreateWindowExW(
                    WS_EX_TOPMOST,
                    TOOLTIPS_CLASSW,
                    None,
                    WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    Some(self.hwnd),
                    None,
                    None,
                    None,
                ) else {
                    return;
                };
                if super::is_dark() {
                    let _ = SetWindowTheme(tooltip, w!("DarkMode_Explorer"), None);
                }
                SendMessageW(tooltip, TTM_SETMAXTIPWIDTH, None, Some(LPARAM(400)));
                self.tooltip = tooltip;
            }
            for i in 0..self.tips.len() {
                let info = TTTOOLINFOW {
                    cbSize: size_of::<TTTOOLINFOW>() as u32,
                    hwnd: self.hwnd,
                    uId: i + 1,
                    ..Default::default()
                };
                SendMessageW(
                    self.tooltip,
                    TTM_DELTOOLW,
                    None,
                    Some(LPARAM(&info as *const _ as isize)),
                );
            }
            for (i, (rect, text)) in tips.iter().enumerate() {
                let mut wide = crate::win::to_wide(text);
                let info = TTTOOLINFOW {
                    cbSize: size_of::<TTTOOLINFOW>() as u32,
                    uFlags: TTF_SUBCLASS,
                    hwnd: self.hwnd,
                    uId: i + 1,
                    rect: rect.to_px(scale),
                    lpszText: PWSTR(wide.as_mut_ptr()),
                    ..Default::default()
                };
                SendMessageW(
                    self.tooltip,
                    TTM_ADDTOOLW,
                    None,
                    Some(LPARAM(&info as *const _ as isize)),
                );
            }
        }
        self.tips = tips;
    }
}

impl<H> Drop for Surface<H> {
    fn drop(&mut self) {
        // SAFETY: 自分で作ったウィンドウ
        unsafe {
            if !self.tooltip.0.is_null() {
                let _ = DestroyWindow(self.tooltip);
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}
