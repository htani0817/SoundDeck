//! 通知領域のアイコンから開く小さなウィンドウ（デバイスとアプリごとの音量ミキサー）。

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, GetForegroundWindow, HWND_TOPMOST, KillTimer, PostMessageW, SW_HIDE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetForegroundWindow, SetTimer,
    SetWindowPos, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND, WM_DPICHANGED,
    WM_ERASEBKGND, WM_KEYDOWN, WM_PAINT, WM_TIMER, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use super::edit::{self, Edits};
use super::gfx::{self, Align, BODY, BODY_STRONG, CAPTION, Canvas, Rect, TextStyle};
use super::glyph;
use super::surface::{Pointer, Surface, Ui};
use super::theme::{Color, Theme, rgb};
use super::widgets::{self, P};
use crate::app::{self, App, WM_APP_CHECK_ACTIVE};
use crate::core::model::Flow;
use crate::log;
use crate::service::{AppItem, Device};
use crate::win::menu::{Align as MenuAlign, Menu};
use crate::win::{self, TaskbarEdge};

const WIDTH: f32 = 440.0;
const MARGIN: f32 = 12.0;
const HEADER_H: f32 = 56.0;
const FOOTER_H: f32 = 49.0;
const GAP: f32 = 8.0;
const PLACEHOLDER_H: f32 = 68.0;
const POPUP_W: f32 = 260.0;
/// デバイスのカード（見出し・スライダー・余白）の高さ。
const CARD_H: f32 = 10.0 + 36.0 + 6.0 + 32.0 + 8.0;
/// アプリ 1 行の高さ（上の余白 2 を含む）。
const APP_ROW_H: f32 = 2.0 + 16.0 + 32.0;
const POPUP_CAPTION: &str = "既定デバイス、デバイス音量、アプリごとの音量と出力先を保存します。";
const SMALL: TextStyle = TextStyle {
    size: 11.0,
    ..CAPTION
};

const TIMER_ANIM: usize = 10;
const TIMER_PEAK: usize = 12;

#[derive(Clone, PartialEq, Debug)]
pub enum Hit {
    Tab(bool),
    Mixer,
    OpenSettings,
    SetDefault(String),
    Expand(String),
    More(String),
    DeviceMute(String),
    DeviceSlider(String),
    AppMute(String, String),
    AppSlider(String, String),
    AppMore(String, String),
    /// 固定の印（ツールチップだけ）。
    Pin(String, String),
    Profiles,
    SoundSettings,
    /// 保存の小窓の外（押すと閉じる）。
    PopupOutside,
    /// 保存の小窓の中（何もしない）。
    PopupInside,
    PopupSave,
}

#[derive(Clone, PartialEq)]
pub enum EditKey {
    ProfileName,
}

pub struct Flyout {
    pub s: Surface<Hit>,
    edits: Edits<EditKey>,
    pub visible: bool,
    pub hidden_at: Option<Instant>,
    /// 入力タブを出しているか。
    pub input_tab: bool,
    shown_at: Instant,
    edge: TaskbarEdge,
    anchor: POINT,
    scroll: f32,
    popup: bool,
    preview: bool,
    animating: bool,
}

impl Flyout {
    pub fn new(preview: bool) -> Flyout {
        // SAFETY: 登録したクラス
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                super::CLASS,
                windows::core::w!("SoundDeck"),
                WS_POPUP | WS_CLIPCHILDREN,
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
        Flyout {
            s: Surface::new(hwnd),
            edits: Edits::default(),
            visible: false,
            hidden_at: None,
            input_tab: false,
            shown_at: Instant::now(),
            edge: TaskbarEdge::Bottom,
            anchor: POINT::default(),
            scroll: 0.0,
            popup: false,
            preview,
            animating: false,
        }
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.popup = false;
        self.hidden_at = Some(Instant::now());
        self.edits.clear();
        // SAFETY: 自分のウィンドウ
        unsafe {
            let _ = ShowWindow(self.s.hwnd, SW_HIDE);
            let _ = KillTimer(Some(self.s.hwnd), TIMER_ANIM);
            let _ = KillTimer(Some(self.s.hwnd), TIMER_PEAK);
        }
        self.s.release();
    }

    fn flow(&self) -> Flow {
        if self.input_tab {
            Flow::Capture
        } else {
            Flow::Render
        }
    }
}

fn card_height(d: &Device) -> f32 {
    let mut h = CARD_H;
    if d.expanded && !d.apps.is_empty() {
        h += 2.0 + APP_ROW_H * d.apps.len() as f32;
    }
    h
}

/// 中身の高さ（DIP）。
fn content_height(app: &App) -> f32 {
    let devices = app.audio.listed(app.flyout.flow());
    let mut h = HEADER_H + 2.0;
    if devices.is_empty() {
        h += PLACEHOLDER_H;
    } else {
        h += devices.iter().map(|d| card_height(d)).sum::<f32>()
            + GAP * (devices.len() as f32 - 1.0);
    }
    h + 12.0 + FOOTER_H
}

/// タスクバーの位置に合わせて、通知領域のそばに置く。高さは中身に合わせ、入りきらなければスクロールさせる。
pub fn reposition(app: &mut App) {
    let (work, scale) = win::monitor_at(app.flyout.anchor);
    let width = (WIDTH * scale).round() as i32;
    let margin = (MARGIN * scale).round() as i32;
    let content = (content_height(app).max(160.0) * scale).ceil() as i32;
    let height = content.min(work.bottom - work.top - margin * 2);
    let f = &mut app.flyout;
    let x = if f.edge == TaskbarEdge::Left {
        work.left + margin
    } else {
        work.right - width - margin
    };
    let y = if f.edge == TaskbarEdge::Top {
        work.top + margin
    } else {
        work.bottom - height - margin
    };
    // SAFETY: 自分のウィンドウ
    unsafe {
        let _ = SetWindowPos(
            f.s.hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE,
        );
    }
    clamp_scroll(app);
    app.flyout.s.invalidate();
}

fn clamp_scroll(app: &mut App) {
    let (_, h) = app.flyout.s.size();
    let max = (content_height(app) - h).max(0.0);
    app.flyout.scroll = app.flyout.scroll.clamp(0.0, max);
}

/// 出す。anchor を渡したら、その点があるモニターにフォーカスを奪わずに出す（確認用）。
pub fn show(app: &mut App, anchor: Option<POINT>) {
    let peaks = anchor.is_some() || app.settings.general.show_peak_meters;
    let f = &mut app.flyout;
    f.anchor = anchor.unwrap_or_else(win::cursor_pos);
    f.edge = if anchor.is_some() {
        TaskbarEdge::Bottom
    } else {
        win::taskbar_edge()
    };
    f.scroll = 0.0;
    f.popup = false;
    f.visible = true;
    f.shown_at = Instant::now();
    f.animating = anchor.is_none();
    let hwnd = f.s.hwnd;
    reposition(app);
    // SAFETY: 自分のウィンドウ
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
        if anchor.is_none() {
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
            SetTimer(Some(hwnd), TIMER_ANIM, 10, None);
        }
        if peaks {
            // メーターは出している間だけ動かす（約 30 回/秒）
            SetTimer(Some(hwnd), TIMER_PEAK, 33, None);
        }
    }
}

pub fn hide(app: &mut App) {
    app.flyout.hide();
    app.on_flyout_hidden();
}

/// ExponentialEase（EaseOut、指数 6）。
fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let ease_in = |x: f32| ((6.0 * x).exp() - 1.0) / (6.0f32.exp() - 1.0);
    1.0 - ease_in(1.0 - t)
}

/// ボタンの位置（クライアントの DIP）を画面の座標にする。
fn to_screen(hwnd: HWND, scale: f32, x: f32, y: f32) -> POINT {
    let mut p = POINT {
        x: (x * scale).round() as i32,
        y: (y * scale).round() as i32,
    };
    // SAFETY: 受け取り先は手元の変数
    let _ = unsafe { ClientToScreen(hwnd, &mut p) };
    p
}

pub fn handle(app: &mut App, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_PAINT => {
            paint(app);
            Some(LRESULT(0))
        }
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_TIMER => {
            match wparam.0 {
                TIMER_ANIM => {
                    if app.flyout.shown_at.elapsed() > Duration::from_millis(280) {
                        app.flyout.animating = false;
                        // SAFETY: 自分のタイマー
                        let _ = unsafe { KillTimer(Some(app.flyout.s.hwnd), TIMER_ANIM) };
                    }
                    app.flyout.s.invalidate();
                }
                TIMER_PEAK => {
                    app.update_peaks();
                    app.flyout.s.invalidate();
                }
                _ => {}
            }
            Some(LRESULT(0))
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                // フォーカスが移り終わってから確かめる（メニューを出したときなどは閉じない）
                // SAFETY: 自分のウィンドウ
                let _ = unsafe {
                    PostMessageW(
                        Some(app.flyout.s.hwnd),
                        WM_APP_CHECK_ACTIVE,
                        WPARAM(0),
                        LPARAM(0),
                    )
                };
            }
            None
        }
        WM_APP_CHECK_ACTIVE => {
            // SAFETY: 値を返すだけ
            let foreground = unsafe { GetForegroundWindow() };
            if app.flyout.visible && !app.flyout.preview && foreground != app.flyout.s.hwnd {
                hide(app);
            }
            Some(LRESULT(0))
        }
        WM_CLOSE => {
            // Alt+F4 は閉じずに隠す
            hide(app);
            Some(LRESULT(0))
        }
        WM_KEYDOWN if wparam.0 as u16 == VK_ESCAPE.0 => {
            if app.flyout.popup {
                close_popup(app);
            } else {
                hide(app);
            }
            Some(LRESULT(0))
        }
        edit::WM_EDIT_KEY => {
            if wparam.0 as u16 == VK_RETURN.0 {
                save_popup(app);
            } else {
                close_popup(app);
            }
            Some(LRESULT(0))
        }
        WM_COMMAND => {
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if code == edit::EN_SETFOCUS || code == edit::EN_KILLFOCUS {
                app.flyout.s.invalidate();
            }
            Some(LRESULT(0))
        }
        WM_DPICHANGED => {
            if app.flyout.visible {
                reposition(app);
            }
            Some(LRESULT(0))
        }
        _ => {
            let event = app.flyout.s.pointer(msg, wparam, lparam)?;
            on_pointer(app, event);
            Some(LRESULT(0))
        }
    }
}

fn on_pointer(app: &mut App, event: Pointer<Hit>) {
    match event {
        Pointer::Down(hit, rect, p) => match hit {
            Hit::DeviceSlider(_) | Hit::AppSlider(..) => {
                app.flyout.s.ui.drag = Some((hit.clone(), rect));
                set_slider(app, &hit, widgets::slider_value(rect, p.0));
            }
            Hit::PopupOutside => close_popup(app),
            _ => {}
        },
        Pointer::Drag(hit, rect, p) => set_slider(app, &hit, widgets::slider_value(rect, p.0)),
        Pointer::Release(_) => {}
        Pointer::DownOutside => {
            // SAFETY: 自分のウィンドウ（入力欄からフォーカスを外す）
            let _ = unsafe { SetFocus(Some(app.flyout.s.hwnd)) };
        }
        Pointer::Click(hit) => on_click(app, hit),
        Pointer::Wheel(hit, delta) => match hit {
            Some(hit @ (Hit::DeviceSlider(_) | Hit::AppSlider(..))) => {
                // スライダーの上でホイールを回すと音量を変える（刻みは設定の値）
                let Some((before, capture, name)) = slider_state(app, &hit) else {
                    return;
                };
                let next = (before + delta.signum() * app.settings.general.scroll_step_percent)
                    .clamp(0, 100);
                if next == before {
                    return;
                }
                set_slider(app, &hit, next);
                // 一覧のスクロール中にスライダーへ乗って入力の音量が変わることがあるので、入力側だけ記録する
                if capture {
                    log::info(&format!(
                        "ホイールで入力の音量を変更: {name} {before}% → {next}%"
                    ));
                }
            }
            _ => {
                app.flyout.scroll -= delta as f32 / 120.0 * 48.0;
                clamp_scroll(app);
                app.flyout.s.invalidate();
            }
        },
    }
}

/// スライダーの今の値、入力側か、記録用の名前。
fn slider_state(app: &App, hit: &Hit) -> Option<(i32, bool, String)> {
    match hit {
        Hit::DeviceSlider(id) => {
            let d = app.audio.device(id)?;
            Some((d.volume, d.is_capture(), d.name.clone()))
        }
        Hit::AppSlider(id, key) => {
            let d = app.audio.device(id)?;
            let a = d.apps.iter().find(|a| &a.app_key == key)?;
            Some((
                a.volume,
                d.is_capture(),
                format!("{}（{}）", a.display_name, d.name),
            ))
        }
        _ => None,
    }
}

fn set_slider(app: &mut App, hit: &Hit, value: i32) {
    match hit {
        Hit::DeviceSlider(id) => app.set_device_volume(id, value, true),
        Hit::AppSlider(id, key) => app.set_app_volume(id, key, value, true),
        _ => {}
    }
}

fn region_of(app: &App, hit: &Hit) -> Option<Rect> {
    app.flyout
        .s
        .ui
        .regions
        .iter()
        .find(|r| &r.hit == hit)
        .map(|r| r.rect)
}

fn on_click(app: &mut App, hit: Hit) {
    let hwnd = app.flyout.s.hwnd;
    let scale = app.flyout.s.scale();
    match hit {
        Hit::Tab(input) => {
            if app.flyout.input_tab != input {
                app.flyout.input_tab = input;
                app.flyout.scroll = 0.0;
                reposition(app);
            }
        }
        Hit::Mixer => {
            hide(app);
            win::open_uri("ms-settings:apps-volume");
        }
        Hit::OpenSettings => {
            hide(app);
            app.open_settings(None);
        }
        Hit::SoundSettings => {
            hide(app);
            win::open_uri("ms-settings:sound");
        }
        Hit::SetDefault(id) => app.set_default_device(&id),
        Hit::Expand(id) => {
            if let Some(d) = app.audio.device_mut(&id) {
                d.expanded = !d.expanded;
            }
            reposition(app);
        }
        Hit::DeviceMute(id) => {
            if let Some(muted) = app.audio.device(&id).map(|d| d.muted) {
                app.set_device_mute(&id, !muted);
            }
        }
        Hit::AppMute(id, key) => {
            let muted = app
                .audio
                .device(&id)
                .and_then(|d| d.apps.iter().find(|a| a.app_key == key))
                .map(|a| a.muted);
            if let Some(muted) = muted {
                app.set_app_mute(&id, &key, !muted);
            }
        }
        Hit::More(ref id) => {
            let Some(rect) = region_of(app, &hit) else {
                return;
            };
            let Some(d) = app.audio.device(id) else {
                return;
            };
            let (is_default, is_comm) = (d.is_default, d.is_comm_default);
            let mut menu = Menu::default();
            let i = id.clone();
            menu.add_item(
                "既定のデバイスにする",
                false,
                !is_default,
                move |app: &mut App| app.set_default_device(&i),
            );
            let i = id.clone();
            menu.add_item(
                "既定の通信デバイスにする",
                false,
                !is_comm,
                move |app: &mut App| app.set_communications_device(&i),
            );
            menu.separator();
            let i = id.clone();
            menu.add_item(
                "このデバイスを一覧から隠す",
                false,
                !is_default,
                move |app: &mut App| {
                    app.settings.customization_mut(&i).hidden = true;
                    app.settings_changed();
                },
            );
            menu.add(
                "名前を変える・隠したデバイスを戻す...",
                |app: &mut App| {
                    hide(app);
                    app.open_settings(Some("devices"));
                },
            );
            let at = to_screen(hwnd, scale, rect.right(), rect.bottom());
            app::show_menu(menu, hwnd, at, MenuAlign::TopRight);
        }
        Hit::AppMore(ref id, ref key) => {
            let Some(rect) = region_of(app, &hit) else {
                return;
            };
            let Some(menu) = app_menu(app, id, key) else {
                return;
            };
            let at = to_screen(hwnd, scale, rect.right(), rect.bottom());
            app::show_menu(menu, hwnd, at, MenuAlign::TopRight);
        }
        Hit::Profiles => {
            let Some(rect) = region_of(app, &hit) else {
                return;
            };
            let mut menu = Menu::default();
            for profile in &app.settings.profiles {
                let pid = profile.id.clone();
                menu.add(profile.name.clone(), move |app: &mut App| {
                    app.apply_profile_id(&pid)
                });
            }
            if app.settings.profiles.is_empty() {
                menu.add_disabled("保存したプロファイルはありません");
            }
            menu.separator();
            menu.add("今の状態を保存...", |app: &mut App| {
                app.flyout.popup = true;
                app.flyout.s.invalidate();
            });
            menu.add("プロファイルを管理...", |app: &mut App| {
                hide(app);
                app.open_settings(Some("profiles"));
            });
            let at = to_screen(hwnd, scale, rect.x, rect.y - 4.0);
            app::show_menu(menu, hwnd, at, MenuAlign::BottomLeft);
        }
        Hit::PopupSave => save_popup(app),
        _ => {}
    }
}

/// アプリの「…」メニュー（出力先・記憶・ダッキング）。
fn app_menu(app: &App, id: &str, key: &str) -> Option<Menu> {
    let d = app.audio.device(id)?;
    let a = d.apps.iter().find(|a| a.app_key == key)?;
    let flow = d.flow;
    let mut menu = Menu::default();
    if !a.is_system {
        let mut routing = Menu::default();
        let current = app.audio.app_device(id, key);
        let (i, k) = (id.to_string(), key.to_string());
        routing.add_checked(
            "既定に従う",
            current.is_none(),
            move |app: &mut App| app.set_app_device(&i, &k, None),
        );
        routing.separator();
        for target in app.audio.all_devices(flow) {
            let checked = current
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case(&target.id));
            let (i, k, t) = (id.to_string(), key.to_string(), target.id.clone());
            routing.add_checked(target.full_name(), checked, move |app: &mut App| {
                app.set_app_device(&i, &k, Some(&t))
            });
        }
        let label = if flow == Flow::Render {
            "出力先"
        } else {
            "入力元"
        };
        menu.add_submenu(label, app.audio.routing.supported(), routing);
    }
    if flow == Flow::Render && !a.is_system {
        menu.separator();
        let memory = &app.settings.volume_memory;
        let excluded = memory.is_excluded(key);
        let k = key.to_string();
        menu.add_item(
            "音量と出力先を覚えて戻す",
            !excluded,
            memory.enabled,
            move |app: &mut App| {
                app.settings.volume_memory.set_excluded(&k, !excluded);
                app.settings_changed();
            },
        );
        let is_trigger = app
            .settings
            .ducking
            .trigger_apps
            .iter()
            .any(|t| t.eq_ignore_ascii_case(key));
        let k = key.to_string();
        menu.add_checked(
            "このアプリが鳴ったら他を下げる",
            is_trigger,
            move |app: &mut App| {
                let ducking = &mut app.settings.ducking;
                ducking.trigger_apps.retain(|t| !t.eq_ignore_ascii_case(&k));
                if !is_trigger {
                    ducking.trigger_apps.push(k);
                    ducking.enabled = true;
                }
                app.settings_changed();
            },
        );
    }
    (!menu.items.is_empty()).then_some(menu)
}

fn close_popup(app: &mut App) {
    app.flyout.popup = false;
    // SAFETY: 自分のウィンドウ
    let _ = unsafe { SetFocus(Some(app.flyout.s.hwnd)) };
    app.flyout.s.invalidate();
}

fn save_popup(app: &mut App) {
    let name = app
        .flyout
        .edits
        .hwnd(&EditKey::ProfileName)
        .map(edit::text)
        .unwrap_or_default();
    close_popup(app);
    app.save_profile(&name);
}

fn with_alpha(c: Color, a: f32) -> Color {
    Color { a: c.a * a, ..c }
}

fn paint(app: &mut App) {
    let anim = app.flyout.shown_at.elapsed().as_secs_f32() * 1000.0;
    let from = match app.flyout.edge {
        TaskbarEdge::Top => -24.0,
        TaskbarEdge::Left | TaskbarEdge::Right => 0.0,
        TaskbarEdge::Bottom => 24.0,
    };
    let (slide, alpha) = if app.flyout.animating {
        (
            from * (1.0 - ease_out(anim / 260.0)),
            (anim / 140.0).min(1.0),
        )
    } else {
        (0.0, 1.0)
    };

    let App {
        flyout,
        audio,
        theme,
        ..
    } = app;
    let flow = flyout.flow();
    let input_tab = flyout.input_tab;
    let Flyout {
        s,
        edits,
        scroll,
        popup,
        ..
    } = flyout;
    let hwnd = s.hwnd;
    let dpi = s.dpi();
    let scale = dpi as f32 / 96.0;
    let (w, h) = s.size();
    let scroll = *scroll;
    let popup = *popup;
    let devices = audio.listed(flow);
    edits.begin();
    s.paint(|c: &mut Canvas, ui: &mut Ui<Hit>| {
        c.clear(theme.background);
        c.alpha = alpha;
        let mut p = P { c, ui, t: theme };

        // ---- 見出し（出力・入力のタブと、右のボタン） ----
        p.c.translate(0.0, slide);
        let mut tx = 10.0;
        for (input, g, label) in [
            (false, glyph::SPEAKERS, "出力"),
            (true, glyph::MICROPHONE, "入力"),
        ] {
            tx += tab(
                &mut p,
                tx,
                10.0,
                g,
                label,
                input == input_tab,
                Hit::Tab(input),
            ) + 4.0;
        }
        p.icon_button(
            Rect::new(w - 8.0 - 32.0, 14.0, 32.0, 32.0),
            glyph::SETTINGS,
            15.0,
            Hit::OpenSettings,
            "SoundDeck の設定",
        );
        p.icon_button(
            Rect::new(w - 8.0 - 32.0 - 36.0, 14.0, 32.0, 32.0),
            glyph::SLIDERS,
            15.0,
            Hit::Mixer,
            "Windows の音量ミキサー",
        );

        // ---- デバイスの一覧（はみ出す分はホイールでスクロール） ----
        let view = Rect::new(0.0, HEADER_H, w, (h - HEADER_H - FOOTER_H).max(0.0));
        p.c.push_clip(view);
        p.ui.clip = Some(view.offset(0.0, slide));
        p.c.translate(0.0, slide - scroll);
        let x = 12.0;
        let cw = w - 24.0;
        let mut y = HEADER_H + 2.0;
        for d in &devices {
            let ch = card_height(d);
            let r = Rect::new(x, y, cw, ch);
            p.card(r);
            device_card(&mut p, r, d);
            y += ch + GAP;
        }
        if devices.is_empty() {
            let text = if input_tab {
                "入力デバイスがありません"
            } else {
                "出力デバイスがありません"
            };
            p.c.text(
                Rect::new(x, y, cw, PLACEHOLDER_H),
                text,
                BODY,
                theme.text_secondary,
                Align::Center,
            );
        }
        p.c.pop_clip();
        p.ui.clip = None;

        // ---- 下の帯 ----
        p.c.translate(0.0, slide);
        let fy = h - FOOTER_H;
        p.c.fill(Rect::new(0.0, fy, w, 1.0), theme.divider);
        let profile_w = P::<Hit>::button_width(
            "プロファイル",
            Some(glyph::PROFILES),
            Some(glyph::CHEVRON_DOWN),
        );
        p.button(
            Rect::new(12.0, fy + 9.0, profile_w, 32.0),
            "プロファイル",
            Some(glyph::PROFILES),
            Some(glyph::CHEVRON_DOWN),
            Hit::Profiles,
            false,
            true,
        );
        let sound_w = P::<Hit>::button_width("サウンド設定", None, Some(glyph::OPEN_EXTERNAL));
        p.button(
            Rect::new(w - 12.0 - sound_w, fy + 9.0, sound_w, 32.0),
            "サウンド設定",
            None,
            Some(glyph::OPEN_EXTERNAL),
            Hit::SoundSettings,
            false,
            true,
        );

        // ---- 今の状態を保存する小窓 ----
        if popup {
            p.c.translate(0.0, 0.0);
            p.region(Rect::new(0.0, 0.0, w, h), Hit::PopupOutside, None);
            let inner = POPUP_W - 32.0;
            let caption_h = gfx::wrapped_height(POPUP_CAPTION, CAPTION, inner);
            let ph = 16.0 + 20.0 + 10.0 + caption_h + 10.0 + 32.0 + 10.0 + 32.0 + 16.0;
            let pr = Rect::new(12.0, (fy - 4.0 - ph).max(4.0), POPUP_W, ph);
            for i in 1..=4 {
                let k = i as f32 * 2.0;
                p.c.fill_round(
                    pr.inset(-k, -k + 2.0, -k, -k - 2.0),
                    8.0 + k,
                    shadow(theme.dark, i),
                );
            }
            p.c.fill_round(pr, 8.0, theme.card);
            p.c.stroke_round(pr, 8.0, theme.card_stroke, 1.0);
            p.region(pr, Hit::PopupInside, None);
            let mut yy = pr.y + 16.0;
            p.text(
                Rect::new(pr.x + 16.0, yy, inner, 20.0),
                "今の状態をプロファイルに保存",
                BODY_STRONG,
                theme.text,
            );
            yy += 30.0;
            p.c.text_wrapped(
                Rect::new(pr.x + 16.0, yy, inner, caption_h),
                POPUP_CAPTION,
                CAPTION,
                theme.text_secondary,
            );
            yy += caption_h + 10.0;
            let input = Rect::new(pr.x + 16.0, yy, inner, 32.0);
            let focused = edits.is_focused(&EditKey::ProfileName);
            p.input_box(input, focused);
            let er = widgets::edit_rect(input, p.c, scale);
            let edit_hwnd = edits.place(
                hwnd,
                EditKey::ProfileName,
                er,
                true,
                "",
                "例: ゲーム、作業、配信",
                dpi,
            );
            yy += 42.0;
            let sw = P::<Hit>::button_width("保存", None, None).max(64.0);
            p.button(
                Rect::new(pr.right() - 16.0 - sw, yy, sw, 32.0),
                "保存",
                None,
                None,
                Hit::PopupSave,
                true,
                true,
            );
            if !focused && !edit_hwnd.0.is_null() {
                // 開いたらすぐ名前を打てるように
                app::defer(move || {
                    // SAFETY: 入力欄は生きている（次に描くまで消さない）
                    let _ = unsafe { SetFocus(Some(edit_hwnd)) };
                });
            }
        }
    });
    edits.end();
}

fn shadow(dark: bool, i: i32) -> Color {
    let base = if dark { 0.10 } else { 0.035 };
    super::theme::rgba(0x000000, base / i as f32)
}

/// タブ（SelectorBar の項目）。描いた幅を返す。
fn tab(p: &mut P<Hit>, x: f32, y: f32, g: char, label: &str, selected: bool, hit: Hit) -> f32 {
    let t = p.t;
    let tw = gfx::measure(label, BODY).ceil();
    let r = Rect::new(x, y, 12.0 + 16.0 + 8.0 + tw + 12.0, 40.0);
    if p.ui.is_pressed(&hit) {
        p.c.fill_round(r, widgets::CONTROL_RADIUS, t.subtle_pressed);
    } else if p.ui.is_hover(&hit) {
        p.c.fill_round(r, widgets::CONTROL_RADIUS, t.subtle_hover);
    }
    let color = if selected { t.text } else { t.text_secondary };
    p.c.glyph(Rect::new(r.x + 12.0, r.y, 16.0, r.h), g, 16.0, color);
    p.c.text(
        Rect::new(r.x + 36.0, r.y, tw + 1.0, r.h),
        label,
        BODY,
        color,
        Align::Left,
    );
    if selected {
        // 選んでいる項目の下の短い線
        p.c.fill_round(
            Rect::new(r.x + (r.w - 16.0) / 2.0, r.bottom() - 3.0, 16.0, 3.0),
            1.5,
            t.accent,
        );
    }
    p.region(r, hit, None);
    r.w
}

/// デバイスのカードの中身（見出し・音量・アプリの一覧）。
fn device_card(p: &mut P<Hit>, r: Rect, d: &Device) {
    let t = p.t;
    let top = r.y + 10.0;
    // 右側のボタン（メニュー・アプリの一覧・既定）
    let more = Rect::new(r.right() - 6.0 - 32.0, top + 2.0, 32.0, 32.0);
    p.icon_button(
        more,
        glyph::MORE,
        14.0,
        Hit::More(d.id.clone()),
        "デバイスのメニュー",
    );
    let mut right = more.x - 10.0;
    if !d.apps.is_empty() {
        let count = d.apps.len().to_string();
        let cw = gfx::measure(&count, CAPTION).ceil();
        let ew = 8.0 + 12.0 + 6.0 + cw + 6.0 + 10.0 + 8.0;
        let expand = Rect::new(right - ew, more.y, ew, 32.0);
        let hit = Hit::Expand(d.id.clone());
        subtle_fill(p, expand, &hit);
        p.c.glyph(
            Rect::new(expand.x + 8.0, expand.y, 12.0, 32.0),
            glyph::APP,
            12.0,
            t.text,
        );
        p.c.text(
            Rect::new(expand.x + 26.0, expand.y, cw + 1.0, 32.0),
            &count,
            CAPTION,
            t.text,
            Align::Left,
        );
        let chevron = if d.expanded {
            glyph::CHEVRON_UP
        } else {
            glyph::CHEVRON_DOWN
        };
        p.c.glyph(
            Rect::new(expand.x + 32.0 + cw, expand.y, 10.0, 32.0),
            chevron,
            10.0,
            t.text,
        );
        p.region(expand, hit, Some("このデバイスで鳴っているアプリ"));
        right = expand.x - 4.0;
    }
    if d.is_default {
        let tw = gfx::measure("既定", SMALL).ceil();
        let badge = Rect::new(right - tw - 16.0, more.y + 6.0, tw + 16.0, 19.0);
        p.c.fill_round(badge, 9.5, t.accent);
        p.c.text(badge, "既定", SMALL, t.on_accent, Align::Center);
        right = badge.x - 10.0;
    } else {
        let tw = gfx::measure("既定にする", SMALL).ceil();
        let br = Rect::new(right - tw - 18.0, more.y + 4.0, tw + 18.0, 24.0);
        let hit = Hit::SetDefault(d.id.clone());
        let fill = if p.ui.is_pressed(&hit) {
            t.control_pressed
        } else if p.ui.is_hover(&hit) {
            t.control_hover
        } else {
            t.control
        };
        p.c.fill_round(br, widgets::CONTROL_RADIUS, fill);
        p.c.stroke_round(br, widgets::CONTROL_RADIUS, t.control_stroke, 1.0);
        let fg = if p.ui.is_pressed(&hit) {
            t.text_secondary
        } else {
            t.text
        };
        p.c.text(br, "既定にする", SMALL, fg, Align::Center);
        p.region(br, hit, None);
        right = br.x - 10.0;
    }
    // アイコン・名前・説明
    p.c.glyph(
        Rect::new(r.x + 12.0, top, 18.0, 36.0),
        d.glyph,
        18.0,
        t.text,
    );
    let tx = r.x + 12.0 + 18.0 + 10.0;
    let tw = (right - tx).max(10.0);
    p.c.text(
        Rect::new(tx, top, tw, 20.0),
        &d.name,
        BODY_STRONG,
        t.text,
        Align::Left,
    );
    p.c.text(
        Rect::new(tx, top + 20.0, tw, 16.0),
        &d.sub_name,
        CAPTION,
        t.text_secondary,
        Align::Left,
    );

    // 音量の行
    let row = top + 36.0 + 6.0;
    let (x0, slider_w) = row_layout(r);
    p.icon_button(
        Rect::new(x0, row, 32.0, 32.0),
        d.volume_glyph(),
        16.0,
        Hit::DeviceMute(d.id.clone()),
        "ミュート切り替え",
    );
    let slider = Rect::new(x0 + 34.0, row, slider_w, 32.0);
    peak_meter(p, slider, d.peak);
    p.slider(slider, d.volume, Hit::DeviceSlider(d.id.clone()));
    p.c.text(
        Rect::new(slider.right() + 2.0, row, 34.0, 32.0),
        &d.volume.to_string(),
        BODY_STRONG,
        t.text,
        Align::Right,
    );

    // アプリの一覧
    if d.expanded {
        let mut y = row + 32.0 + 2.0;
        for a in &d.apps {
            app_row(p, r, y + 2.0, d, a);
            y += APP_ROW_H;
        }
    }
}

/// 行の左端と、スライダーの幅（ボタン 32・すき間 2・スライダー・2・値 34・2・ボタン 32）。
fn row_layout(card: Rect) -> (f32, f32) {
    let x0 = card.x + 12.0;
    let right = card.right() - 6.0;
    (x0, (right - x0) - 32.0 - 2.0 - 2.0 - 34.0 - 2.0 - 32.0)
}

fn subtle_fill(p: &mut P<Hit>, r: Rect, hit: &Hit) {
    let fill = if p.ui.is_pressed(hit) {
        Some(p.t.subtle_pressed)
    } else if p.ui.is_hover(hit) {
        Some(p.t.subtle_hover)
    } else {
        None
    };
    if let Some(fill) = fill {
        p.c.fill_round(r, widgets::CONTROL_RADIUS, fill);
    }
}

/// スライダーの下に敷くピークメーター。
fn peak_meter(p: &mut P<Hit>, slider: Rect, peak: f32) {
    let t: &Theme = p.t;
    let track = Rect::new(slider.x + 10.0, slider.bottom() - 6.0, slider.w - 20.0, 3.0);
    p.c.fill_round(track, 1.5, with_alpha(t.strong, 0.25));
    let level = peak.clamp(0.0, 1.0);
    if level > 0.0 {
        p.c.fill_round(
            Rect::new(track.x, track.y, track.w * level, 3.0),
            1.5,
            with_alpha(t.accent, 0.55),
        );
    }
}

/// アプリ 1 行（アイコンのミュートボタン・名前・スライダー・値・メニュー）。y は名前の上端。
fn app_row(p: &mut P<Hit>, card: Rect, y: f32, d: &Device, a: &AppItem) {
    let t = p.t;
    let (x0, slider_w) = row_layout(card);
    let key = a.app_key.clone();
    // ミュートのボタン（中はアプリのアイコン）
    let mute = Rect::new(x0, y + 14.0, 32.0, 32.0);
    let hit = Hit::AppMute(d.id.clone(), key.clone());
    subtle_fill(p, mute, &hit);
    let icon = Rect::new(mute.x + 6.0, mute.y + 6.0, 20.0, 20.0);
    let opacity = if a.muted { 0.45 } else { 1.0 };
    match &a.icon {
        Some(px) => p.c.image(icon, &px.bgra, px.size, opacity),
        None => {
            p.c.glyph(icon, a.fallback_glyph(), 16.0, with_alpha(t.text, opacity))
        }
    }
    if a.muted {
        let center = (icon.right() - 1.5, icon.bottom() - 1.5);
        p.c.circle(center, 6.5, t.critical);
        p.c.glyph(
            Rect::new(center.0 - 6.5, center.1 - 6.5, 13.0, 13.0),
            glyph::MUTE,
            8.0,
            rgb(0xFFFFFF),
        );
    }
    p.region(mute, hit, Some("ミュート切り替え"));

    // 名前（鳴っていないアプリは薄く）と、固定の印
    let nx = x0 + 34.0 + 10.0;
    let max_w = 250.0f32.min(slider_w - 10.0 - 16.0);
    let nw = gfx::measure(&a.display_name, CAPTION).ceil().min(max_w);
    let name_color = if a.active {
        t.text
    } else {
        with_alpha(t.text, 0.7)
    };
    p.c.text(
        Rect::new(nx, y, nw + 1.0, 16.0),
        &a.display_name,
        CAPTION,
        name_color,
        Align::Left,
    );
    if a.routed_name.is_some() {
        let pin = Rect::new(nx + nw + 6.0, y, 10.0, 16.0);
        p.c.glyph(pin, glyph::PIN, 10.0, t.accent);
        p.region(
            pin.inset(-2.0, 0.0, -2.0, 0.0),
            Hit::Pin(d.id.clone(), key.clone()),
            Some("このアプリはこのデバイスに固定されています"),
        );
    }

    // 音量
    let slider = Rect::new(x0 + 34.0, y + 16.0, slider_w, 32.0);
    peak_meter(p, slider, a.peak);
    p.slider(slider, a.volume, Hit::AppSlider(d.id.clone(), key.clone()));
    p.c.text(
        Rect::new(slider.right() + 2.0, y + 14.0, 34.0, 32.0),
        &a.volume.to_string(),
        BODY,
        t.text,
        Align::Right,
    );
    let more = Rect::new(slider.right() + 2.0 + 34.0 + 2.0, y + 14.0, 32.0, 32.0);
    p.icon_button(
        more,
        glyph::MORE,
        14.0,
        Hit::AppMore(d.id.clone(), key),
        "出力先・記憶・ダッキング",
    );
}
