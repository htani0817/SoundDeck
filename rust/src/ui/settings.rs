//! 設定ウィンドウ（一般・ホットキー・デバイス・アプリ音量の記憶・プロファイル・自動切替ルール・ダッキング・バージョン情報）。

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, VK_BACK, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN,
    VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, MINMAXINFO, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, SWP_NOACTIVATE,
    SWP_NOZORDER, SetForegroundWindow, SetWindowPos, ShowWindow, WA_INACTIVE, WM_ACTIVATE,
    WM_CLOSE, WM_COMMAND, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP,
    WM_PAINT, WM_SYSKEYDOWN, WM_SYSKEYUP, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
};

use super::edit::{self, Edits};
use super::gfx::{self, Align, BODY, BODY_STRONG, CAPTION, Canvas, Rect, TITLE};
use super::glyph;
use super::surface::{Pointer, Surface, Ui};
use super::theme::Theme;
use super::widgets::{self, P};
use crate::app::{self, App, TASKBAR_DISPLAY_CHOICES, widget_monitor_choices};
use crate::core::hotkey::{Gesture, HotkeyAction, HotkeyBinding, Modifiers, is_modifier_key};
use crate::core::model::{Flow, same_id};
use crate::core::profile::Profile;
use crate::core::rules::{AutomationRule, RuleActionKind, RuleTriggerKind};
use crate::core::settings::{AppSettings, AppTheme, TrayDisplayMode, WidgetMonitorMode};
use crate::log;
use crate::service::Audio;
use crate::win;
use crate::win::menu::{Align as MenuAlign, Menu};

const NAV_W: f32 = 240.0;
const WINDOW_W: f32 = 1040.0;
const WINDOW_H: f32 = 760.0;
const MIN_W: f32 = 820.0;
const MIN_H: f32 = 560.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Page {
    General,
    Hotkeys,
    Devices,
    Memory,
    Profiles,
    Rules,
    Ducking,
    About,
}

impl Page {
    const MAIN: [Page; 7] = [
        Page::General,
        Page::Hotkeys,
        Page::Devices,
        Page::Memory,
        Page::Profiles,
        Page::Rules,
        Page::Ducking,
    ];

    fn title(self) -> &'static str {
        match self {
            Page::General => "一般",
            Page::Hotkeys => "ホットキー",
            Page::Devices => "デバイス",
            Page::Memory => "アプリ音量の記憶",
            Page::Profiles => "プロファイル",
            Page::Rules => "自動切替ルール",
            Page::Ducking => "ダッキング",
            Page::About => "バージョン情報",
        }
    }

    fn glyph(self) -> char {
        match self {
            Page::General => glyph::SETTINGS,
            Page::Hotkeys => glyph::KEYBOARD,
            Page::Devices => glyph::SPEAKERS,
            Page::Memory => glyph::HISTORY,
            Page::Profiles => glyph::PROFILES,
            Page::Rules => glyph::LIGHTNING,
            Page::Ducking => glyph::DUCKING,
            Page::About => glyph::INFO,
        }
    }

    fn from_name(name: &str) -> Option<Page> {
        match name {
            "general" => Some(Page::General),
            "hotkeys" => Some(Page::Hotkeys),
            "devices" => Some(Page::Devices),
            "memory" => Some(Page::Memory),
            "profiles" => Some(Page::Profiles),
            "rules" => Some(Page::Rules),
            "ducking" => Some(Page::Ducking),
            "about" => Some(Page::About),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Hit {
    Nav(Page),
    // 一般
    Theme,
    TrayDisplay,
    WidgetMonitor,
    Startup,
    PeakMeters,
    OnlyDefault,
    StepDown,
    StepUp,
    SwitchComm,
    ShowOsd,
    // ホットキー
    HotkeyAction(String),
    HotkeyProfile(String),
    Recorder(String),
    HotkeyEnabled(String),
    HotkeyDelete(String),
    AddHotkey,
    // デバイス
    DeviceVisible(String),
    DeviceSetDefault(String),
    // 記憶
    MemoryEnabled,
    MemoryRestoreOutput,
    MemoryExclude(String),
    MemoryForget(String),
    MemoryInclude(String),
    // プロファイル
    NewProfileSave,
    ProfileApply(String),
    ProfileMore(String),
    // ルール
    RuleTrigger,
    RuleTriggerTarget,
    RuleAction,
    RuleActionTarget,
    RuleAdd,
    RuleEnabled(String),
    RuleDelete(String),
    // ダッキング
    DuckEnabled,
    DuckLevel,
    DuckThreshold,
    DelayDown,
    DelayUp,
    DuckPick,
    DuckAdd,
    DuckRemove(String),
    // バージョン情報
    OpenFolder,
    Quit,
}

#[derive(Clone, PartialEq, Debug)]
pub enum EditKey {
    DeviceName(String),
    NewProfile,
    ProfileName(String),
    RuleName,
}

/// 作りかけのルール。
#[derive(Default)]
struct RuleDraft {
    trigger: RuleTriggerKind,
    /// 選んだ対象（ID とその表示名）。
    trigger_target: Option<(String, String)>,
    action: RuleActionKind,
    action_target: Option<(String, String)>,
    error: bool,
}

pub struct SettingsWindow {
    pub s: Surface<Hit>,
    edits: Edits<EditKey>,
    page: Page,
    scroll: f32,
    /// 前に描いたときの中身の高さ（スクロールの上限に使う）。
    content_h: f32,
    /// キーの割り当てを録っているホットキーの ID。
    recording: Option<String>,
    /// 録っている間に押されている修飾キー。
    partial: Modifiers,
    /// 修飾キーなしで普通のキーが押された。
    invalid: bool,
    placed: bool,
    draft: RuleDraft,
    /// ダッキングの「アプリを追加」で選んだアプリ（キーと名前）。
    duck_pick: Option<(String, String)>,
}

impl SettingsWindow {
    pub fn new(theme: &Theme) -> SettingsWindow {
        // SAFETY: 登録したクラス
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                super::CLASS,
                windows::core::w!("SoundDeck の設定"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                None,
                None,
                None,
                None,
            )
            .unwrap_or_default()
        };
        super::apply_frame(hwnd, theme.dark, false, Some(theme.background));
        SettingsWindow {
            s: Surface::new(hwnd),
            edits: Edits::default(),
            page: Page::General,
            scroll: 0.0,
            content_h: 0.0,
            recording: None,
            partial: Modifiers::NONE,
            invalid: false,
            placed: false,
            draft: RuleDraft::default(),
            duck_pick: None,
        }
    }

    pub fn recording(&self) -> bool {
        self.recording.is_some()
    }

    pub fn navigate(&mut self, page: &str) {
        if let Some(page) = Page::from_name(page) {
            self.go(page);
        }
    }

    fn go(&mut self, page: Page) {
        self.page = page;
        self.scroll = 0.0;
        self.edits.clear();
        self.s.invalidate();
    }

    /// 出す。anchor を渡したら、その点があるモニターの真ん中にフォーカスを奪わずに出す（確認用）。
    pub fn show(&mut self, anchor: Option<POINT>) {
        let hwnd = self.s.hwnd;
        if !self.placed {
            self.placed = true;
            let at = anchor.unwrap_or_else(win::cursor_pos);
            let (work, scale) = win::monitor_at(at);
            let ww = work.right - work.left;
            let wh = work.bottom - work.top;
            let w = ((WINDOW_W * scale).round() as i32).min(ww);
            let h = ((WINDOW_H * scale).round() as i32).min(wh);
            let x = work.left + (ww - w) / 2;
            let y = work.top + (wh - h) / 2;
            // SAFETY: 自分のウィンドウ
            let _ = unsafe { SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE) };
        }
        // SAFETY: 自分のウィンドウ
        unsafe {
            if anchor.is_some() {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
                let _ = SetForegroundWindow(hwnd);
            }
        }
        self.s.invalidate();
    }
}

fn window(app: &mut App) -> Option<&mut SettingsWindow> {
    app.settings_window.as_mut()
}

// ---- メッセージ ----

pub fn handle(app: &mut App, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_PAINT => {
            paint(app);
            Some(LRESULT(0))
        }
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_CLOSE => {
            commit_focused(app);
            app.on_settings_closed();
            Some(LRESULT(0))
        }
        WM_GETMINMAXINFO => {
            let scale = window(app)?.s.scale();
            // SAFETY: Windows が渡す構造体
            if let Some(info) = unsafe { (lparam.0 as *mut MINMAXINFO).as_mut() } {
                info.ptMinTrackSize.x = (MIN_W * scale).round() as i32;
                info.ptMinTrackSize.y = (MIN_H * scale).round() as i32;
            }
            Some(LRESULT(0))
        }
        WM_DPICHANGED => {
            let w = window(app)?;
            // SAFETY: Windows が渡す、新しい拡大率に合わせた位置
            if let Some(r) = unsafe { (lparam.0 as *const RECT).as_ref() } {
                let _ = unsafe {
                    SetWindowPos(
                        w.s.hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }
            w.s.invalidate();
            Some(LRESULT(0))
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE && window(app)?.recording.is_some() {
                // ほかのウィンドウへ移ったら、録るのをやめる
                stop_recording(app, None);
            }
            None
        }
        WM_KEYDOWN | WM_SYSKEYDOWN if window(app)?.recording.is_some() => {
            on_record_key(app, wparam.0 as u32);
            Some(LRESULT(0))
        }
        WM_KEYUP | WM_SYSKEYUP if window(app)?.recording.is_some() => {
            let w = window(app)?;
            w.partial = current_modifiers();
            w.s.invalidate();
            Some(LRESULT(0))
        }
        edit::WM_EDIT_KEY => {
            let w = window(app)?;
            let key = w.edits.key(lparam.0 as u16)?;
            if wparam.0 as u16 == VK_RETURN.0 {
                match key {
                    // 名前を打って Enter で、そのまま保存・追加する
                    EditKey::NewProfile => save_new_profile(app),
                    EditKey::RuleName => add_rule(app),
                    _ => commit_focused(app),
                }
            } else if wparam.0 as u16 == VK_ESCAPE.0 {
                // 打ちかけた名前を捨てて元に戻す
                let current = current_text(app, &key);
                if let Some(w) = window(app) {
                    w.edits.set_text(&key, &current);
                }
            }
            focus_window(app);
            Some(LRESULT(0))
        }
        WM_COMMAND => {
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            let id = (wparam.0 & 0xFFFF) as u16;
            let w = window(app)?;
            if code == edit::EN_KILLFOCUS
                && let Some(key) = w.edits.key(id)
                && let Some(hwnd) = w.edits.hwnd(&key)
            {
                let text = edit::text(hwnd);
                commit_edit(app, key, text);
            }
            if (code == edit::EN_SETFOCUS || code == edit::EN_KILLFOCUS)
                && let Some(w) = window(app)
            {
                w.s.invalidate();
            }
            Some(LRESULT(0))
        }
        _ => {
            let event = window(app)?.s.pointer(msg, wparam, lparam)?;
            on_pointer(app, event);
            Some(LRESULT(0))
        }
    }
}

fn current_modifiers() -> Modifiers {
    // SAFETY: 値を返すだけ
    let down = |vk: u16| unsafe { GetKeyState(vk as i32) } < 0;
    let mut m = Modifiers::NONE;
    if down(VK_CONTROL.0) {
        m |= Modifiers::CONTROL;
    }
    if down(VK_MENU.0) {
        m |= Modifiers::ALT;
    }
    if down(VK_SHIFT.0) {
        m |= Modifiers::SHIFT;
    }
    if down(VK_LWIN.0) || down(VK_RWIN.0) {
        m |= Modifiers::WIN;
    }
    m
}

fn on_record_key(app: &mut App, vk: u32) {
    let modifiers = current_modifiers();
    if vk == VK_ESCAPE.0 as u32 {
        stop_recording(app, None);
    } else if vk == VK_BACK.0 as u32 && modifiers.is_empty() {
        // Backspace だけを押したら割り当てを外す
        stop_recording(
            app,
            Some(Gesture {
                modifiers: Modifiers::NONE,
                vk: 0,
            }),
        );
    } else if is_modifier_key(vk) {
        if let Some(w) = window(app) {
            w.partial = modifiers;
            w.invalid = false;
            w.s.invalidate();
        }
    } else {
        let gesture = Gesture { modifiers, vk };
        if gesture.is_valid() {
            stop_recording(app, Some(gesture));
        } else if let Some(w) = window(app) {
            w.invalid = true;
            w.partial = Modifiers::NONE;
            w.s.invalidate();
        }
    }
}

fn start_recording(app: &mut App, id: String) {
    let Some(w) = window(app) else { return };
    w.recording = Some(id);
    w.partial = Modifiers::NONE;
    w.invalid = false;
    w.s.invalidate();
    if let Some(h) = &mut app.hotkeys {
        h.suspend();
    }
    focus_window(app);
}

/// 録るのをやめる。gesture を渡したら、そのキーを割り当てる。
fn stop_recording(app: &mut App, gesture: Option<Gesture>) {
    let Some(w) = window(app) else { return };
    let Some(id) = w.recording.take() else { return };
    w.partial = Modifiers::NONE;
    w.invalid = false;
    if let Some(g) = gesture
        && let Some(b) = app.settings.hotkeys.iter_mut().find(|b| b.id == id)
    {
        b.modifiers = g.modifiers;
        b.virtual_key = g.vk;
    }
    if let Some(h) = &mut app.hotkeys {
        h.resume(&app.settings.hotkeys);
    }
    app.settings_changed();
}

/// フォーカスを設定ウィンドウ本体へ移す（App を返したあとで。入力欄の確定の知らせを受け取れるように）。
fn focus_window(app: &mut App) {
    let Some(w) = window(app) else { return };
    let hwnd = w.s.hwnd;
    app::defer(move || {
        // SAFETY: 自分のウィンドウ
        let _ = unsafe { SetFocus(Some(hwnd)) };
    });
}

/// 入力欄に今の値として出す文字。
fn current_text(app: &App, key: &EditKey) -> String {
    match key {
        EditKey::DeviceName(id) => app.settings.display_name(id).unwrap_or("").to_string(),
        EditKey::ProfileName(id) => app
            .settings
            .profile(id)
            .map(|p| p.name.clone())
            .unwrap_or_default(),
        EditKey::NewProfile | EditKey::RuleName => String::new(),
    }
}

/// フォーカスがある入力欄の文字を確定する。
fn commit_focused(app: &mut App) {
    let Some(w) = window(app) else { return };
    if let Some((key, hwnd)) = w.edits.focused() {
        let text = edit::text(hwnd);
        commit_edit(app, key, text);
    }
}

fn commit_edit(app: &mut App, key: EditKey, text: String) {
    let name = text.trim().to_string();
    match key {
        EditKey::DeviceName(id) => {
            // 空にすると、デバイスが名乗る名前に戻る
            let value = if name.is_empty() { None } else { Some(name) };
            if app.settings.display_name(&id).map(str::to_string) != value {
                app.settings.customization_mut(&id).display_name = value;
                app.settings_changed();
            }
        }
        EditKey::ProfileName(id) => {
            let Some(profile) = app.settings.profiles.iter_mut().find(|p| p.id == id) else {
                return;
            };
            if name.is_empty() {
                // 名前は空にできない。元に戻す
                let old = profile.name.clone();
                if let Some(w) = window(app) {
                    w.edits.set_text(&EditKey::ProfileName(id), &old);
                }
            } else if profile.name != name {
                profile.name = name;
                app.settings_changed();
            }
        }
        // 保存・追加のボタンを押したときに読む
        EditKey::NewProfile | EditKey::RuleName => {}
    }
}

fn edit_text(app: &mut App, key: &EditKey) -> String {
    window(app)
        .and_then(|w| w.edits.hwnd(key))
        .map(edit::text)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn clear_edit(app: &mut App, key: &EditKey) {
    if let Some(w) = window(app) {
        w.edits.set_text(key, "");
    }
}

fn on_pointer(app: &mut App, event: Pointer<Hit>) {
    match event {
        Pointer::Down(hit, rect, p) => {
            // 入力欄の外を押したら、打っていた名前を確定する
            let editing = window(app).is_some_and(|w| w.edits.focused().is_some());
            if editing {
                commit_focused(app);
                focus_window(app);
            }
            if matches!(hit, Hit::DuckLevel | Hit::DuckThreshold) {
                if let Some(w) = window(app) {
                    w.s.ui.drag = Some((hit.clone(), rect));
                }
                set_slider(app, &hit, widgets::slider_value(rect, p.0));
            }
        }
        Pointer::DownOutside => {
            let editing = window(app).is_some_and(|w| w.edits.focused().is_some());
            if editing {
                commit_focused(app);
                focus_window(app);
            }
        }
        Pointer::Drag(hit, rect, p) => set_slider(app, &hit, widgets::slider_value(rect, p.0)),
        Pointer::Click(hit) => on_click(app, hit),
        Pointer::Wheel(_, delta) => {
            let Some(w) = window(app) else { return };
            let (_, h) = w.s.size();
            w.scroll =
                (w.scroll - delta as f32 / 120.0 * 64.0).clamp(0.0, (w.content_h - h).max(0.0));
            w.s.invalidate();
        }
        Pointer::Release(_) => {}
    }
}

/// しきい値（0〜1）とスライダーの値（0〜100）。スライダーは 0.5%〜20% を 0.5% 刻みで動かす。
fn threshold_to_slider(t: f32) -> i32 {
    (((t * 100.0 - 0.5) / 19.5) * 100.0)
        .round()
        .clamp(0.0, 100.0) as i32
}

fn slider_to_threshold(v: i32) -> f32 {
    let percent = 0.5 + v as f32 / 100.0 * 19.5;
    ((percent * 2.0).round() / 2.0) / 100.0
}

fn set_slider(app: &mut App, hit: &Hit, value: i32) {
    let ducking = &mut app.settings.ducking;
    match hit {
        Hit::DuckLevel => {
            let v = ((value as f32 / 5.0).round() * 5.0) as i32;
            if ducking.duck_level_percent == v {
                return;
            }
            ducking.duck_level_percent = v;
        }
        Hit::DuckThreshold => {
            let v = slider_to_threshold(value);
            if (ducking.threshold - v).abs() < 1e-6 {
                return;
            }
            ducking.threshold = v;
        }
        _ => return,
    }
    // 動かしている間はホットキーなどを登録し直さず、保存だけする
    app.schedule_save();
    if let Some(w) = window(app) {
        w.s.invalidate();
    }
}

/// 押した部品の下に一覧（メニュー）を出す。
fn popup(app: &mut App, hit: &Hit, menu: Menu) {
    let Some(w) = window(app) else { return };
    let Some(rect) =
        w.s.ui
            .regions
            .iter()
            .find(|r| &r.hit == hit)
            .map(|r| r.rect)
    else {
        return;
    };
    let scale = w.s.scale();
    let hwnd = w.s.hwnd;
    let mut p = POINT {
        x: (rect.x * scale).round() as i32,
        y: ((rect.bottom() + 2.0) * scale).round() as i32,
    };
    // SAFETY: 受け取り先は手元の変数
    let _ = unsafe { ClientToScreen(hwnd, &mut p) };
    app::show_menu(menu, hwnd, p, MenuAlign::TopLeft);
}

fn binding_mut<'a>(app: &'a mut App, id: &str) -> Option<&'a mut HotkeyBinding> {
    app.settings.hotkeys.iter_mut().find(|b| b.id == id)
}

fn invalidate(app: &mut App) {
    if let Some(w) = window(app) {
        w.s.invalidate();
    }
}

fn on_click(app: &mut App, hit: Hit) {
    match &hit {
        Hit::Nav(page) => {
            if window(app).is_some_and(|w| w.recording.is_some()) {
                stop_recording(app, None);
            }
            if let Some(w) = window(app) {
                w.go(*page);
            }
        }
        Hit::Theme => {
            let current = app.settings.general.theme;
            let mut menu = Menu::default();
            for (theme, label) in [
                (AppTheme::System, "システムに合わせる"),
                (AppTheme::Dark, "ダーク"),
                (AppTheme::Light, "ライト"),
            ] {
                menu.add_checked(label, current == theme, move |app: &mut App| {
                    app.settings.general.theme = theme;
                    app.settings_changed();
                });
            }
            popup(app, &hit, menu);
        }
        Hit::TrayDisplay => {
            let current = app.settings.general.tray_display;
            let mut menu = Menu::default();
            for (label, mode) in TASKBAR_DISPLAY_CHOICES {
                menu.add_checked(label, current == mode, move |app: &mut App| {
                    app.set_taskbar_display(mode)
                });
            }
            popup(app, &hit, menu);
        }
        Hit::WidgetMonitor => {
            let g = &app.settings.general;
            let mut menu = Menu::default();
            for (label, mode, device) in widget_monitor_choices(g) {
                let checked = g.widget_monitor == mode
                    && (mode != WidgetMonitorMode::Specific
                        || g.widget_monitor_device
                            .as_deref()
                            .zip(device.as_deref())
                            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b)));
                menu.add_checked(label, checked, move |app: &mut App| {
                    app.set_widget_monitor(mode, device)
                });
            }
            popup(app, &hit, menu);
        }
        Hit::Startup => {
            let on = !app.settings.general.launch_at_startup;
            app.settings.general.launch_at_startup = on;
            if !app.preview
                && let Err(e) = win::startup::set(on)
            {
                log::error(&format!("自動起動の登録に失敗: {e}"));
            }
            app.settings_changed();
        }
        Hit::PeakMeters => {
            app.settings.general.show_peak_meters = !app.settings.general.show_peak_meters;
            app.settings_changed();
        }
        Hit::OnlyDefault => {
            app.settings.general.show_only_default_device =
                !app.settings.general.show_only_default_device;
            app.settings_changed();
        }
        Hit::StepDown | Hit::StepUp => {
            let delta = if hit == Hit::StepUp { 1 } else { -1 };
            let step = &mut app.settings.general.scroll_step_percent;
            *step = (*step + delta).clamp(1, 20);
            app.settings_changed();
        }
        Hit::SwitchComm => {
            app.settings.general.switch_communications_device =
                !app.settings.general.switch_communications_device;
            app.settings_changed();
        }
        Hit::ShowOsd => {
            app.settings.general.show_osd = !app.settings.general.show_osd;
            app.settings_changed();
        }
        Hit::HotkeyAction(id) => {
            let Some(current) = binding_mut(app, id).map(|b| b.action) else {
                return;
            };
            let mut menu = Menu::default();
            for (action, label) in HotkeyAction::ALL {
                let id = id.clone();
                menu.add_checked(label, current == action, move |app: &mut App| {
                    if let Some(b) = binding_mut(app, &id) {
                        b.action = action;
                    }
                    app.settings_changed();
                });
            }
            popup(app, &hit, menu);
        }
        Hit::HotkeyProfile(id) => {
            let current = binding_mut(app, id).and_then(|b| b.profile_id.clone());
            let mut menu = Menu::default();
            for profile in &app.settings.profiles {
                let id = id.clone();
                let pid = profile.id.clone();
                let checked = current
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&profile.id));
                menu.add_checked(profile.name.clone(), checked, move |app: &mut App| {
                    if let Some(b) = binding_mut(app, &id) {
                        b.profile_id = Some(pid);
                    }
                    app.settings_changed();
                });
            }
            if app.settings.profiles.is_empty() {
                menu.add_disabled("保存したプロファイルはありません");
            }
            popup(app, &hit, menu);
        }
        Hit::Recorder(id) => {
            let same = window(app).is_some_and(|w| w.recording.as_deref() == Some(id.as_str()));
            stop_recording(app, None);
            if !same {
                start_recording(app, id.clone());
            }
        }
        Hit::HotkeyEnabled(id) => {
            if let Some(b) = binding_mut(app, id) {
                b.enabled = !b.enabled;
            }
            app.settings_changed();
        }
        Hit::HotkeyDelete(id) => {
            if window(app).is_some_and(|w| w.recording.as_deref() == Some(id.as_str())) {
                stop_recording(app, None);
            }
            app.settings.hotkeys.retain(|b| &b.id != id);
            app.settings_changed();
        }
        Hit::AddHotkey => {
            app.settings.hotkeys.push(HotkeyBinding {
                action: HotkeyAction::ToggleMicMute,
                ..Default::default()
            });
            app.settings_changed();
        }
        Hit::DeviceVisible(id) => {
            let c = app.settings.customization_mut(id);
            c.hidden = !c.hidden;
            app.settings_changed();
        }
        Hit::DeviceSetDefault(id) => app.set_default_device(id),
        Hit::MemoryEnabled => {
            app.settings.volume_memory.enabled = !app.settings.volume_memory.enabled;
            app.settings_changed();
        }
        Hit::MemoryRestoreOutput => {
            app.settings.volume_memory.restore_output_device =
                !app.settings.volume_memory.restore_output_device;
            app.settings_changed();
        }
        Hit::MemoryExclude(key) => {
            app.settings.volume_memory.set_excluded(key, true);
            app.settings_changed();
        }
        Hit::MemoryForget(key) => {
            app.settings.volume_memory.forget(key);
            app.settings_changed();
        }
        Hit::MemoryInclude(key) => {
            app.settings.volume_memory.set_excluded(key, false);
            app.settings_changed();
        }
        Hit::NewProfileSave => save_new_profile(app),
        Hit::ProfileApply(id) => app.apply_profile_id(id),
        Hit::ProfileMore(id) => {
            let mut menu = Menu::default();
            let i = id.clone();
            menu.add("今の状態で上書き", move |app: &mut App| {
                let snapshot = app.audio.snapshot();
                if let Some(profile) = app.settings.profiles.iter_mut().find(|p| p.id == i) {
                    let captured = Profile::capture(&profile.name, &snapshot);
                    profile.default_output_id = captured.default_output_id;
                    profile.default_input_id = captured.default_input_id;
                    profile.devices = captured.devices;
                    profile.apps = captured.apps;
                }
                app.settings_changed();
            });
            let i = id.clone();
            menu.add("削除", move |app: &mut App| {
                app.settings.profiles.retain(|p| p.id != i);
                app.settings_changed();
            });
            popup(app, &hit, menu);
        }
        Hit::RuleTrigger => {
            let current = window(app).map(|w| w.draft.trigger).unwrap_or_default();
            let mut menu = Menu::default();
            for (kind, label) in TRIGGERS {
                menu.add_checked(label, current == kind, move |app: &mut App| {
                    if let Some(w) = window(app)
                        && w.draft.trigger != kind
                    {
                        w.draft.trigger = kind;
                        w.draft.trigger_target = None;
                        w.s.invalidate();
                    }
                });
            }
            popup(app, &hit, menu);
        }
        Hit::RuleAction => {
            let current = window(app).map(|w| w.draft.action).unwrap_or_default();
            let mut menu = Menu::default();
            for (kind, label) in ACTIONS {
                menu.add_checked(label, current == kind, move |app: &mut App| {
                    if let Some(w) = window(app)
                        && w.draft.action != kind
                    {
                        w.draft.action = kind;
                        w.draft.action_target = None;
                        w.s.invalidate();
                    }
                });
            }
            popup(app, &hit, menu);
        }
        Hit::RuleTriggerTarget => {
            let Some(w) = window(app) else { return };
            let kind = w.draft.trigger;
            let current = w.draft.trigger_target.as_ref().map(|t| t.0.clone());
            let choices = if kind == RuleTriggerKind::AppAudioStarted {
                known_apps(app)
            } else {
                let mut list = Vec::new();
                for flow in [Flow::Render, Flow::Capture] {
                    let prefix = if flow == Flow::Render {
                        "出力"
                    } else {
                        "入力"
                    };
                    for d in app.audio.summaries(flow) {
                        let label = format!(
                            "{prefix}: {}{}",
                            d.name,
                            if d.active { "" } else { "（未接続）" }
                        );
                        list.push((d.id, label));
                    }
                }
                list
            };
            let mut menu = Menu::default();
            if choices.is_empty() {
                menu.add_disabled(if kind == RuleTriggerKind::AppAudioStarted {
                    "選べるアプリがありません"
                } else {
                    "デバイスがありません"
                });
            }
            for (id, label) in choices {
                let checked = current
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&id));
                let text = label.clone();
                menu.add_checked(text, checked, move |app: &mut App| {
                    if let Some(w) = window(app) {
                        w.draft.trigger_target = Some((id, label));
                        w.draft.error = false;
                        w.s.invalidate();
                    }
                });
            }
            popup(app, &hit, menu);
        }
        Hit::RuleActionTarget => {
            let Some(w) = window(app) else { return };
            let kind = w.draft.action;
            let current = w.draft.action_target.as_ref().map(|t| t.0.clone());
            let choices: Vec<(String, String)> = match kind {
                RuleActionKind::ApplyProfile => app
                    .settings
                    .profiles
                    .iter()
                    .map(|p| (p.id.clone(), p.name.clone()))
                    .collect(),
                _ => {
                    let flow = if kind == RuleActionKind::SetDefaultOutput {
                        Flow::Render
                    } else {
                        Flow::Capture
                    };
                    app.audio
                        .summaries(flow)
                        .into_iter()
                        .map(|d| {
                            let label =
                                format!("{}{}", d.name, if d.active { "" } else { "（未接続）" });
                            (d.id, label)
                        })
                        .collect()
                }
            };
            let mut menu = Menu::default();
            if choices.is_empty() {
                menu.add_disabled(if kind == RuleActionKind::ApplyProfile {
                    "先にプロファイルを保存してください"
                } else {
                    "デバイスがありません"
                });
            }
            for (id, label) in choices {
                let checked = current
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&id));
                let text = label.clone();
                menu.add_checked(text, checked, move |app: &mut App| {
                    if let Some(w) = window(app) {
                        w.draft.action_target = Some((id, label));
                        w.draft.error = false;
                        w.s.invalidate();
                    }
                });
            }
            popup(app, &hit, menu);
        }
        Hit::RuleAdd => add_rule(app),
        Hit::RuleEnabled(id) => {
            if let Some(rule) = app.settings.rules.iter_mut().find(|r| &r.id == id) {
                rule.enabled = !rule.enabled;
            }
            app.settings_changed();
        }
        Hit::RuleDelete(id) => {
            app.settings.rules.retain(|r| &r.id != id);
            app.settings_changed();
        }
        Hit::DuckEnabled => {
            app.settings.ducking.enabled = !app.settings.ducking.enabled;
            app.settings_changed();
        }
        Hit::DelayDown | Hit::DelayUp => {
            let delta = if hit == Hit::DelayUp { 250 } else { -250 };
            let delay = &mut app.settings.ducking.release_delay_ms;
            *delay = (*delay + delta).clamp(0, 60000);
            app.schedule_save();
            invalidate(app);
        }
        Hit::DuckPick => {
            let triggers = app.settings.ducking.trigger_apps.clone();
            let candidates: Vec<(String, String)> = app
                .audio
                .running_apps()
                .into_iter()
                .filter(|(k, _, _)| !triggers.iter().any(|t| t.eq_ignore_ascii_case(k)))
                .map(|(k, n, _)| (k, n))
                .collect();
            let current = window(app).and_then(|w| w.duck_pick.as_ref().map(|p| p.0.clone()));
            let mut menu = Menu::default();
            if candidates.is_empty() {
                menu.add_disabled("音を出しているアプリがありません");
            }
            for (key, name) in candidates {
                let checked = current.as_deref() == Some(key.as_str());
                menu.add_checked(name.clone(), checked, move |app: &mut App| {
                    if let Some(w) = window(app) {
                        w.duck_pick = Some((key, name));
                        w.s.invalidate();
                    }
                });
            }
            popup(app, &hit, menu);
        }
        Hit::DuckAdd => {
            let Some((key, _)) = window(app).and_then(|w| w.duck_pick.take()) else {
                return;
            };
            let triggers = &mut app.settings.ducking.trigger_apps;
            if !triggers.iter().any(|t| t.eq_ignore_ascii_case(&key)) {
                triggers.push(key);
            }
            app.settings_changed();
        }
        Hit::DuckRemove(key) => {
            app.settings
                .ducking
                .trigger_apps
                .retain(|t| !t.eq_ignore_ascii_case(key));
            app.settings_changed();
        }
        Hit::DuckLevel | Hit::DuckThreshold => {}
        Hit::OpenFolder => {
            let dir = log::data_dir();
            let _ = std::fs::create_dir_all(&dir);
            win::open_uri(&dir.display().to_string());
        }
        Hit::Quit => app.quit(),
    }
}

fn save_new_profile(app: &mut App) {
    let name = edit_text(app, &EditKey::NewProfile);
    clear_edit(app, &EditKey::NewProfile);
    app.save_profile(&name);
}

fn add_rule(app: &mut App) {
    let name = edit_text(app, &EditKey::RuleName);
    let Some(w) = window(app) else { return };
    let (Some((trigger, trigger_label)), Some((target, target_label))) = (
        w.draft.trigger_target.clone(),
        w.draft.action_target.clone(),
    ) else {
        w.draft.error = true;
        w.s.invalidate();
        return;
    };
    let draft = &w.draft;
    let app_trigger = draft.trigger == RuleTriggerKind::AppAudioStarted;
    let profile_action = draft.action == RuleActionKind::ApplyProfile;
    let rule = AutomationRule {
        name: if name.is_empty() {
            format!("{trigger_label} → {target_label}")
        } else {
            name
        },
        trigger: draft.trigger,
        action: draft.action,
        trigger_device_id: (!app_trigger).then(|| trigger.clone()),
        trigger_app_key: app_trigger.then_some(trigger),
        action_device_id: (!profile_action).then(|| target.clone()),
        action_profile_id: profile_action.then_some(target),
        ..Default::default()
    };
    w.draft.trigger_target = None;
    w.draft.action_target = None;
    w.draft.error = false;
    clear_edit(app, &EditKey::RuleName);
    app.settings.rules.push(rule);
    app.settings_changed();
}

const TRIGGERS: [(RuleTriggerKind, &str); 3] = [
    (RuleTriggerKind::DeviceConnected, "デバイスがつながったら"),
    (RuleTriggerKind::DeviceDisconnected, "デバイスが外れたら"),
    (RuleTriggerKind::AppAudioStarted, "アプリが音を出し始めたら"),
];

const ACTIONS: [(RuleActionKind, &str); 3] = [
    (
        RuleActionKind::SetDefaultOutput,
        "既定の出力デバイスを切り替える",
    ),
    (
        RuleActionKind::SetDefaultInput,
        "既定の入力デバイスを切り替える",
    ),
    (RuleActionKind::ApplyProfile, "プロファイルを適用する"),
];

/// ルールで選べるアプリ（いま動いているものと、音量を覚えているもの。名前順）。キーと名前。
fn known_apps(app: &App) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = app
        .audio
        .running_apps()
        .into_iter()
        .map(|(k, n, _)| (k, n))
        .collect();
    for (key, entry) in &app.settings.volume_memory.apps {
        if !list.iter().any(|(k, _)| k.eq_ignore_ascii_case(key)) {
            list.push((key.clone(), entry.display_name.clone()));
        }
    }
    list.sort_by_key(|(_, n)| n.to_lowercase());
    list
}

fn app_name(app_audio: &Audio, settings: &AppSettings, key: Option<&str>) -> String {
    let key = key.unwrap_or("");
    if let Some((_, name, _)) = app_audio
        .running_apps()
        .into_iter()
        .find(|(k, _, _)| k.eq_ignore_ascii_case(key))
    {
        return name;
    }
    if let Some((_, e)) = settings
        .volume_memory
        .apps
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
    {
        return e.display_name.clone();
    }
    file_name(key)
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

/// デバイスの表示名（つながっていないものも含めて探す）。
fn device_name(audio: &Audio, id: Option<&str>) -> Option<String> {
    let id = id?;
    if let Some(d) = audio.device(id) {
        return Some(d.full_name());
    }
    [Flow::Render, Flow::Capture]
        .into_iter()
        .flat_map(|f| audio.summaries(f))
        .find(|d| same_id(&d.id, id))
        .map(|d| d.name)
}

// ---- 描画 ----

/// 描くときに持ち回る、入力欄を置くための情報。
struct Ctx<'a> {
    edits: &'a mut Edits<EditKey>,
    hwnd: HWND,
    dpi: u32,
    scale: f32,
    view: Rect,
}

/// 上から順に積んでいく位置。
struct L {
    x: f32,
    w: f32,
    y: f32,
}

impl L {
    fn right(&self) -> f32 {
        self.x + self.w
    }
}

const ON_OFF: (&str, &str) = ("オン", "オフ");

fn toggle_width(labels: (&str, &str)) -> f32 {
    40.0 + 12.0
        + gfx::measure(labels.0, BODY)
            .max(gfx::measure(labels.1, BODY))
            .ceil()
}

fn section(p: &mut P<Hit>, l: &mut L, text: &str) {
    l.y += 20.0;
    p.text(
        Rect::new(l.x + 1.0, l.y, l.w, 20.0),
        text,
        BODY_STRONG,
        p.t.text,
    );
    l.y += 26.0;
}

fn note(p: &mut P<Hit>, l: &mut L, text: &str) {
    let h = gfx::wrapped_height(text, CAPTION, l.w - 2.0);
    p.c.text_wrapped(
        Rect::new(l.x + 2.0, l.y, l.w - 2.0, h),
        text,
        CAPTION,
        p.t.text_secondary,
    );
    l.y += h + 8.0;
}

/// 設定の 1 項目（アイコン・見出し・説明）。control_w は右側の操作の幅。戻り値はカードの枠。
fn card(p: &mut P<Hit>, l: &mut L, icon: char, header: &str, desc: &str, control_w: f32) -> Rect {
    let t = p.t;
    let text_x = l.x + 16.0 + 20.0 + 16.0;
    let text_w = (l.right() - 16.0 - control_w - 16.0 - text_x).max(80.0);
    let desc_h = if desc.is_empty() {
        0.0
    } else {
        gfx::wrapped_height(desc, CAPTION, text_w)
    };
    // 見出しも長いときは折り返す（C# 版と同じ）
    let header_h = gfx::wrapped_height(header, BODY, text_w).max(20.0);
    let h = (12.0 + header_h + desc_h + 12.0).max(68.0);
    let r = Rect::new(l.x, l.y, l.w, h);
    p.card(r);
    p.c.glyph(Rect::new(l.x + 16.0, r.y, 20.0, h), icon, 20.0, t.text);
    let top = r.y + (h - header_h - desc_h) / 2.0;
    if header_h > 20.0 {
        p.c.text_wrapped(
            Rect::new(text_x, top, text_w, header_h),
            header,
            BODY,
            t.text,
        );
    } else {
        p.c.text(
            Rect::new(text_x, top, text_w, 20.0),
            header,
            BODY,
            t.text,
            Align::Left,
        );
    }
    if desc_h > 0.0 {
        p.c.text_wrapped(
            Rect::new(text_x, top + header_h, text_w, desc_h),
            desc,
            CAPTION,
            t.text_secondary,
        );
    }
    l.y += h + 4.0;
    r
}

/// カードの右端に置く、高さ 32 の部品の枠。
fn right_of(r: Rect, w: f32) -> Rect {
    Rect::new(r.right() - 16.0 - w, r.y + (r.h - 32.0) / 2.0, w, 32.0)
}

/// スイッチ 1 つのカード。
fn toggle_card(
    p: &mut P<Hit>,
    l: &mut L,
    icon: char,
    header: &str,
    desc: &str,
    on: bool,
    hit: Hit,
) {
    let r = card(p, l, icon, header, desc, toggle_width(ON_OFF));
    p.toggle(r.right() - 16.0, r.y + r.h / 2.0, on, ON_OFF, hit);
}

/// 押せない選択肢の箱。
fn combo_disabled(p: &mut P<Hit>, r: Rect, text: &str) {
    let t = p.t;
    p.c.fill_round(r, widgets::CONTROL_RADIUS, t.control_pressed);
    p.c.stroke_round(r, widgets::CONTROL_RADIUS, t.control_stroke, 1.0);
    p.c.text(
        r.inset(11.0, 0.0, 38.0, 0.0),
        text,
        BODY,
        t.text_disabled,
        Align::Left,
    );
    p.c.glyph(
        Rect::new(r.right() - 32.0, r.y, 20.0, r.h),
        glyph::CHEVRON_DOWN,
        12.0,
        t.text_disabled,
    );
}

/// 数値と −・＋ のボタン（NumberBox の代わり）。
fn stepper(p: &mut P<Hit>, r: Rect, value: &str, down: Hit, up: Hit) {
    let t = p.t;
    p.c.fill_round(r, widgets::CONTROL_RADIUS, t.input);
    p.c.stroke_round(r, widgets::CONTROL_RADIUS, t.control_stroke, 1.0);
    p.c.text(
        Rect::new(r.x + 12.0, r.y, r.w - 76.0, 32.0),
        value,
        BODY,
        t.text,
        Align::Left,
    );
    p.icon_button(
        Rect::new(r.right() - 64.0, r.y, 32.0, 32.0),
        glyph::REMOVE,
        12.0,
        down,
        "小さくする",
    );
    p.icon_button(
        Rect::new(r.right() - 32.0, r.y, 32.0, 32.0),
        glyph::ADD,
        12.0,
        up,
        "大きくする",
    );
}

/// 入力欄（枠を描き、中に EDIT を置く）。スクロールで見えなくなったら EDIT を隠す。
fn edit_box(
    p: &mut P<Hit>,
    ctx: &mut Ctx,
    r: Rect,
    key: EditKey,
    initial: &str,
    placeholder: &str,
) {
    let focused = ctx.edits.is_focused(&key);
    p.input_box(r, focused);
    let shown = r.offset(p.c.dx, p.c.dy);
    let visible = shown.y >= ctx.view.y && shown.bottom() <= ctx.view.bottom();
    let er = widgets::edit_rect(r, p.c, ctx.scale);
    ctx.edits
        .place(ctx.hwnd, key, er, visible, initial, placeholder, ctx.dpi);
}

struct RecordState<'a> {
    id: Option<&'a str>,
    partial: Modifiers,
    invalid: bool,
}

/// 描画に使う、設定ウィンドウの外の情報。
struct Data<'a> {
    settings: &'a AppSettings,
    audio: &'a Audio,
    results: Option<&'a std::collections::HashMap<String, bool>>,
    draft: &'a RuleDraft,
    duck_pick: Option<&'a (String, String)>,
}

fn paint(app: &mut App) {
    let App {
        settings_window,
        settings,
        audio,
        theme,
        hotkeys,
        ..
    } = app;
    let Some(w) = settings_window.as_mut() else {
        return;
    };
    let SettingsWindow {
        s,
        edits,
        page,
        scroll,
        content_h,
        recording,
        partial,
        invalid,
        draft,
        duck_pick,
        ..
    } = w;
    let hwnd = s.hwnd;
    let dpi = s.dpi();
    let scale = dpi as f32 / 96.0;
    let (ww, wh) = s.size();
    *scroll = scroll.clamp(0.0, (*content_h - wh).max(0.0));
    let scroll_y = *scroll;
    let page = *page;
    let rec = RecordState {
        id: recording.as_deref(),
        partial: *partial,
        invalid: *invalid,
    };
    let data = Data {
        settings,
        audio,
        results: hotkeys.as_ref().map(|h| &h.results),
        draft,
        duck_pick: duck_pick.as_ref(),
    };
    edits.begin();
    let view = Rect::new(NAV_W, 0.0, (ww - NAV_W).max(0.0), wh);
    let mut ctx = Ctx {
        edits,
        hwnd,
        dpi,
        scale,
        view,
    };
    let mut total = 0.0;
    s.paint(|c: &mut Canvas, ui: &mut Ui<Hit>| {
        c.clear(theme.background);
        let mut p = P { c, ui, t: theme };
        draw_nav(&mut p, page, wh);

        p.c.push_clip(view);
        p.ui.clip = Some(view);
        p.c.translate(0.0, -scroll_y);
        let cw = (ww - NAV_W - 72.0).clamp(200.0, 1000.0);
        let mut l = L {
            x: NAV_W + 36.0,
            w: cw,
            y: 8.0 + 12.0,
        };
        p.c.text(
            Rect::new(l.x, l.y, l.w, 40.0),
            page.title(),
            TITLE,
            theme.text,
            Align::Left,
        );
        l.y += 40.0 + 16.0;
        match page {
            Page::General => draw_general(&mut p, &mut l, &data),
            Page::Hotkeys => draw_hotkeys(&mut p, &mut l, &data, &rec),
            Page::Devices => draw_devices(&mut p, &mut l, &mut ctx, &data),
            Page::Memory => draw_memory(&mut p, &mut l, &data),
            Page::Profiles => draw_profiles(&mut p, &mut l, &mut ctx, &data),
            Page::Rules => draw_rules(&mut p, &mut l, &mut ctx, &data),
            Page::Ducking => draw_ducking(&mut p, &mut l, &data),
            Page::About => draw_about(&mut p, &mut l),
        }
        total = l.y + 36.0;
        p.c.pop_clip();
        p.ui.clip = None;
    });
    ctx.edits.end();
    *content_h = total;
}

fn draw_nav(p: &mut P<Hit>, page: Page, h: f32) {
    let t = p.t;
    let item = |p: &mut P<Hit>, y: f32, target: Page| {
        let r = Rect::new(4.0, y, NAV_W - 8.0, 36.0);
        let hit = Hit::Nav(target);
        let selected = page == target;
        let fill = if p.ui.is_pressed(&hit) {
            Some(t.subtle_pressed)
        } else if selected || p.ui.is_hover(&hit) {
            Some(t.subtle_hover)
        } else {
            None
        };
        if let Some(fill) = fill {
            p.c.fill_round(r, widgets::CONTROL_RADIUS, fill);
        }
        if selected {
            p.c.fill_round(Rect::new(r.x, r.y + 10.0, 3.0, 16.0), 1.5, t.accent);
        }
        p.c.glyph(
            Rect::new(r.x + 14.0, r.y, 16.0, 36.0),
            target.glyph(),
            16.0,
            t.text,
        );
        p.c.text(
            Rect::new(r.x + 46.0, r.y, r.w - 52.0, 36.0),
            target.title(),
            BODY,
            t.text,
            Align::Left,
        );
        p.region(r, hit, None);
    };
    let mut y = 12.0;
    for target in Page::MAIN {
        item(p, y, target);
        y += 40.0;
    }
    item(p, (h - 8.0 - 36.0).max(y + 8.0), Page::About);
}

fn draw_general(p: &mut P<Hit>, l: &mut L, d: &Data) {
    let t = p.t;
    let g = &d.settings.general;

    section(p, l, "外観");
    let theme_label = match g.theme {
        AppTheme::System => "システムに合わせる",
        AppTheme::Dark => "ダーク",
        AppTheme::Light => "ライト",
    };
    let combo_w = 220.0;
    let r = card(
        p,
        l,
        glyph::THEME,
        "テーマ",
        "ダークは黒、ライトは白の背景で表示します。",
        combo_w,
    );
    p.combo(right_of(r, combo_w), theme_label, false, Hit::Theme);

    section(p, l, "タスクバー");
    let display_label = TASKBAR_DISPLAY_CHOICES
        .iter()
        .find(|(_, m)| *m == g.tray_display)
        .map(|(l, _)| *l)
        .unwrap_or("");
    let display_w = 320.0;
    let r = card(
        p,
        l,
        glyph::MONITORS,
        "表示のしかた",
        "ウィジェットは、タスクバーの通知領域（サブモニターでは時計）の左にアイコンと音量を出します。クリック・右クリック・ホイールは通知領域のアイコンと同じです。",
        display_w,
    );
    p.combo(
        right_of(r, display_w),
        display_label,
        false,
        Hit::TrayDisplay,
    );
    let monitor_label = widget_monitor_choices(g)
        .into_iter()
        .find(|(_, m, dev)| {
            *m == g.widget_monitor
                && (*m != WidgetMonitorMode::Specific
                    || dev
                        .as_deref()
                        .zip(g.widget_monitor_device.as_deref())
                        .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b)))
        })
        .map(|(l, _, _)| l)
        .unwrap_or_default();
    let r = card(
        p,
        l,
        glyph::MONITOR,
        "ウィジェットの表示先",
        "ウィジェットを出すモニターを選びます。選んだモニターにタスクバーが無いときは、通知領域のアイコンを出します。",
        display_w,
    );
    if g.tray_display == TrayDisplayMode::TrayIcon {
        combo_disabled(p, right_of(r, display_w), &monitor_label);
    } else {
        p.combo(
            right_of(r, display_w),
            &monitor_label,
            false,
            Hit::WidgetMonitor,
        );
    }

    section(p, l, "起動");
    toggle_card(
        p,
        l,
        glyph::POWER,
        "Windows の起動時に SoundDeck を開始する",
        "サインインすると通知領域に常駐します。",
        g.launch_at_startup,
        Hit::Startup,
    );

    section(p, l, "フライアウト");
    toggle_card(
        p,
        l,
        glyph::SLIDERS,
        "ピークメーターを表示する",
        "音量スライダーの下に、今鳴っている音の大きさを表示します。",
        g.show_peak_meters,
        Hit::PeakMeters,
    );
    toggle_card(
        p,
        l,
        glyph::SPEAKERS,
        "既定のデバイスだけを表示する",
        "オフにすると、つながっているすべてのデバイスを並べます（隠したデバイスを除く）。",
        g.show_only_default_device,
        Hit::OnlyDefault,
    );
    let stepper_w = 128.0;
    let r = card(
        p,
        l,
        glyph::STEP,
        "ホイール 1 段で変える音量（%）",
        "トレイアイコン・ウィジェット・スライダーの上でホイールを回したとき、音量ホットキーのときに使います。",
        stepper_w,
    );
    stepper(
        p,
        right_of(r, stepper_w),
        &g.scroll_step_percent.to_string(),
        Hit::StepDown,
        Hit::StepUp,
    );

    section(p, l, "動作");
    toggle_card(
        p,
        l,
        glyph::HEADSET,
        "既定デバイスを切り替えるとき、通信デバイスも切り替える",
        "Teams や Discord などの通話アプリが使うデバイスも一緒に切り替えます。",
        g.switch_communications_device,
        Hit::SwitchComm,
    );
    toggle_card(
        p,
        l,
        glyph::OSD,
        "画面下に通知（OSD）を表示する",
        "ホットキーやルールでマイクのミュート・音量・プロファイルが変わったときに表示します。",
        g.show_osd,
        Hit::ShowOsd,
    );

    section(p, l, "この PC での対応状況");
    let supported = d.audio.routing.supported();
    let label = if supported { "対応" } else { "非対応" };
    let lw = gfx::measure(label, BODY).ceil() + 1.0;
    let desc = if supported {
        "使えます。フライアウトのアプリ横の「…」から出力先を選べます。"
    } else {
        "この Windows では使えません（非公開 API が見つかりませんでした）。"
    };
    let r = card(
        p,
        l,
        glyph::SWITCH,
        "アプリごとの出力先の切り替え",
        desc,
        lw,
    );
    p.c.text(right_of(r, lw), label, BODY, t.text, Align::Left);
}

fn draw_hotkeys(p: &mut P<Hit>, l: &mut L, d: &Data, rec: &RecordState) {
    let t = p.t;
    note(
        p,
        l,
        "ほかのアプリを使っている最中でも効きます。入力欄を押してからキーを押すと割り当てられます（Backspace で解除）。",
    );
    l.y += 4.0;
    let tw = toggle_width(ON_OFF);
    for b in &d.settings.hotkeys {
        let recording = rec.id == Some(b.id.as_str());
        let rec_text = if recording {
            if rec.invalid {
                "Ctrl・Alt・Shift・Win のどれかと組み合わせてください".to_string()
            } else if !rec.partial.is_empty() {
                format!(
                    "{} + ...",
                    Gesture {
                        modifiers: rec.partial,
                        vk: 0
                    }
                )
            } else {
                "キーを押してください（Esc で取り消し）".to_string()
            }
        } else {
            b.gesture().to_string()
        };
        let rec_w = (gfx::measure(&rec_text, BODY).ceil() + 22.0 + 22.0).max(200.0);
        let right_w = rec_w + 12.0 + tw + 12.0 + 32.0;
        let avail = l.w - 16.0 - 12.0 - right_w - 12.0;
        let show_profile = b.action == HotkeyAction::ApplyProfile;
        let action_w = avail.clamp(160.0, 260.0);
        let side_by_side = !show_profile || avail >= action_w + 8.0 + 200.0;
        let failed = b.enabled
            && b.gesture().is_valid()
            && d.results.and_then(|r| r.get(&b.id)) == Some(&false);
        let mut inner: f32 = 32.0;
        if show_profile && !side_by_side {
            inner += 8.0 + 32.0;
        }
        if failed {
            inner += 6.0 + 16.0;
        }
        let h = 12.0 + inner + 12.0;
        let r = Rect::new(l.x, l.y, l.w, h);
        p.card(r);

        // 左: する操作（とプロファイル）
        let top = r.y + 12.0;
        p.combo(
            Rect::new(r.x + 16.0, top, action_w, 32.0),
            b.action.label(),
            false,
            Hit::HotkeyAction(b.id.clone()),
        );
        if show_profile {
            let name = b
                .profile_id
                .as_deref()
                .and_then(|id| d.settings.profile(id))
                .map(|p| p.name.as_str());
            let pr = if side_by_side {
                Rect::new(r.x + 16.0 + action_w + 8.0, top, 200.0, 32.0)
            } else {
                Rect::new(r.x + 16.0, top + 40.0, action_w, 32.0)
            };
            p.combo(
                pr,
                name.unwrap_or("プロファイルを選択"),
                name.is_none(),
                Hit::HotkeyProfile(b.id.clone()),
            );
        }
        if failed {
            let ey = r.bottom() - 12.0 - 16.0;
            p.c.text(
                Rect::new(r.x + 16.0, ey, l.w - 32.0 - right_w, 16.0),
                "このキーはほかのアプリが使っているため登録できませんでした",
                CAPTION,
                t.critical,
                Align::Left,
            );
        }

        // 右: キー・オンオフ・削除
        let cy = r.y + h / 2.0;
        let del = Rect::new(r.right() - 12.0 - 32.0, cy - 16.0, 32.0, 32.0);
        p.icon_button(
            del,
            glyph::DELETE,
            14.0,
            Hit::HotkeyDelete(b.id.clone()),
            "削除",
        );
        let toggle_right = del.x - 12.0;
        p.toggle(
            toggle_right,
            cy,
            b.enabled,
            ON_OFF,
            Hit::HotkeyEnabled(b.id.clone()),
        );
        let rr = Rect::new(toggle_right - tw - 12.0 - rec_w, cy - 16.0, rec_w, 32.0);
        let hit = Hit::Recorder(b.id.clone());
        if recording {
            p.input_box(rr, true);
        } else {
            let fill = if p.ui.is_pressed(&hit) {
                t.control_pressed
            } else if p.ui.is_hover(&hit) {
                t.control_hover
            } else {
                t.control
            };
            p.c.fill_round(rr, widgets::CONTROL_RADIUS, fill);
            p.c.stroke_round(rr, widgets::CONTROL_RADIUS, t.control_stroke, 1.0);
        }
        p.c.glyph(
            Rect::new(rr.x + 11.0, rr.y, 14.0, 32.0),
            glyph::KEYBOARD,
            14.0,
            t.text_secondary,
        );
        let color = if recording || b.virtual_key == 0 {
            t.text_secondary
        } else {
            t.text
        };
        p.c.text(
            Rect::new(rr.x + 33.0, rr.y, rr.w - 44.0, 32.0),
            &rec_text,
            BODY,
            color,
            Align::Left,
        );
        p.region(rr, hit, None);

        l.y += h + 4.0;
    }
    l.y += 8.0;
    let bw = P::<Hit>::button_width("ホットキーを追加", Some(glyph::ADD), None);
    p.button(
        Rect::new(l.x, l.y, bw, 32.0),
        "ホットキーを追加",
        Some(glyph::ADD),
        None,
        Hit::AddHotkey,
        false,
        true,
    );
    l.y += 32.0;
}

fn draw_devices(p: &mut P<Hit>, l: &mut L, ctx: &mut Ctx, d: &Data) {
    note(
        p,
        l,
        "表示名を変えたり、使わないデバイスをフライアウトから隠したりできます。既定のデバイスは隠していても表示されます。",
    );
    let labels = ("表示", "隠す");
    let tw = toggle_width(labels);
    let edit_w = 220.0;
    let set_w = P::<Hit>::button_width("既定にする", None, None);
    for (title, flow) in [
        ("出力デバイス", Flow::Render),
        ("入力デバイス", Flow::Capture),
    ] {
        section(p, l, title);
        let devices = d.audio.all_devices(flow);
        if devices.is_empty() {
            note(p, l, "つながっているデバイスはありません。");
        }
        for dev in devices {
            let mut status = String::new();
            if dev.is_default {
                status.push_str("既定のデバイス");
            }
            if dev.is_comm_default {
                if !status.is_empty() {
                    status.push('・');
                }
                status.push_str("既定の通信デバイス");
            }
            let control_w = edit_w + 8.0 + tw + 8.0 + set_w;
            let friendly = if dev.sub_name.is_empty() {
                dev.description.clone()
            } else {
                format!("{} ({})", dev.description, dev.sub_name)
            };
            let r = card(p, l, dev.glyph, &friendly, &status, control_w);
            let cy = r.y + r.h / 2.0;
            let set = Rect::new(r.right() - 16.0 - set_w, cy - 16.0, set_w, 32.0);
            p.button(
                set,
                "既定にする",
                None,
                None,
                Hit::DeviceSetDefault(dev.id.clone()),
                false,
                !dev.is_default,
            );
            let visible = !d.settings.is_hidden(&dev.id);
            p.toggle(
                set.x - 8.0,
                cy,
                visible,
                labels,
                Hit::DeviceVisible(dev.id.clone()),
            );
            let er = Rect::new(set.x - 8.0 - tw - 8.0 - edit_w, cy - 16.0, edit_w, 32.0);
            let initial = d.settings.display_name(&dev.id).unwrap_or("");
            edit_box(
                p,
                ctx,
                er,
                EditKey::DeviceName(dev.id.clone()),
                initial,
                &dev.description,
            );
        }
    }
}

fn draw_memory(p: &mut P<Hit>, l: &mut L, d: &Data) {
    let memory = &d.settings.volume_memory;
    note(
        p,
        l,
        "アプリごとの音量・ミュート・出力先を覚えておき、そのアプリが次に音を出したときに自動で戻します。",
    );
    toggle_card(
        p,
        l,
        glyph::HISTORY,
        "アプリの音量を覚えて戻す",
        "SoundDeck や Windows の音量ミキサーで変えた音量を記録します。",
        memory.enabled,
        Hit::MemoryEnabled,
    );
    toggle_card(
        p,
        l,
        glyph::SWITCH,
        "出力先のデバイスも戻す",
        "アプリごとに選んだ出力先を、アプリを起動し直したときにも適用します。",
        memory.restore_output_device,
        Hit::MemoryRestoreOutput,
    );

    section(p, l, &format!("覚えているアプリ（{}）", memory.apps.len()));
    if memory.apps.is_empty() {
        note(
            p,
            l,
            "まだありません。フライアウトでアプリの音量を変えると、ここに追加されます。",
        );
    }
    let mut apps: Vec<_> = memory.apps.iter().collect();
    apps.sort_by_key(|(_, e)| e.display_name.to_lowercase());
    let exclude_w = P::<Hit>::button_width("覚えない", None, None);
    for (key, entry) in apps {
        let mut detail = if entry.muted {
            "ミュート".to_string()
        } else {
            format!("音量 {:.0}%", entry.volume * 100.0)
        };
        if let Some(id) = &entry.output_device_id {
            let name = d
                .audio
                .device(id)
                .map(|x| x.full_name())
                .unwrap_or_else(|| "（未接続のデバイス）".to_string());
            detail.push_str(&format!(" ・ 出力先: {name}"));
        }
        let r = card(
            p,
            l,
            glyph::APP,
            &entry.display_name,
            &format!("{detail}\n{key}"),
            exclude_w + 8.0 + 32.0,
        );
        let del = right_of(r, 32.0);
        p.icon_button(
            del,
            glyph::DELETE,
            14.0,
            Hit::MemoryForget(key.clone()),
            "記録を消す",
        );
        p.button(
            Rect::new(del.x - 8.0 - exclude_w, del.y, exclude_w, 32.0),
            "覚えない",
            None,
            None,
            Hit::MemoryExclude(key.clone()),
            false,
            true,
        );
    }

    section(
        p,
        l,
        &format!("覚えないアプリ（{}）", memory.excluded_apps.len()),
    );
    if memory.excluded_apps.is_empty() {
        note(
            p,
            l,
            "ありません。フライアウトのアプリ横の「…」からも指定できます。",
        );
    }
    let include_w = P::<Hit>::button_width("覚えるように戻す", None, None);
    for key in &memory.excluded_apps {
        let r = card(p, l, glyph::CANCEL, &file_name(key), key, include_w);
        p.button(
            right_of(r, include_w),
            "覚えるように戻す",
            None,
            None,
            Hit::MemoryInclude(key.clone()),
            false,
            true,
        );
    }
}

fn describe_profile(profile: &Profile, audio: &Audio) -> String {
    let mut parts = Vec::new();
    let name = |id: &str| {
        device_name(audio, Some(id)).unwrap_or_else(|| "（見つからないデバイス）".to_string())
    };
    if let Some(id) = &profile.default_output_id {
        parts.push(format!("出力: {}", name(id)));
    }
    if let Some(id) = &profile.default_input_id {
        parts.push(format!("入力: {}", name(id)));
    }
    parts.push(format!("アプリ {} 件", profile.apps.len()));
    let apps: Vec<String> = profile
        .apps
        .iter()
        .take(4)
        .map(|a| {
            if a.muted == Some(true) {
                format!("{}(ミュート)", a.display_name)
            } else {
                format!("{} {:.0}%", a.display_name, a.volume.unwrap_or(1.0) * 100.0)
            }
        })
        .collect();
    let mut text = parts.join(" ・ ");
    if !apps.is_empty() {
        text.push('\n');
        text.push_str(&apps.join("、"));
        if profile.apps.len() > 4 {
            text.push_str(" ほか");
        }
    }
    text
}

fn draw_profiles(p: &mut P<Hit>, l: &mut L, ctx: &mut Ctx, d: &Data) {
    note(
        p,
        l,
        "既定のデバイス、デバイスの音量、アプリごとの音量と出力先をまとめて保存し、ワンクリックやホットキー、自動切替ルールで呼び出せます。",
    );
    let save_w = P::<Hit>::button_width("保存", None, None).max(64.0);
    let r = card(
        p,
        l,
        glyph::ADD,
        "今の状態を新しいプロファイルとして保存",
        "フライアウト下の「プロファイル」からも保存できます。",
        240.0 + 8.0 + save_w,
    );
    let save = right_of(r, save_w);
    p.button(save, "保存", None, None, Hit::NewProfileSave, true, true);
    edit_box(
        p,
        ctx,
        Rect::new(save.x - 8.0 - 240.0, save.y, 240.0, 32.0),
        EditKey::NewProfile,
        "",
        "新しいプロファイルの名前",
    );

    section(
        p,
        l,
        &format!("保存したプロファイル（{}）", d.settings.profiles.len()),
    );
    let apply_w = P::<Hit>::button_width("適用", None, None).max(64.0);
    for profile in &d.settings.profiles {
        let desc = describe_profile(profile, d.audio);
        let r = card(
            p,
            l,
            glyph::SLIDERS,
            &profile.name,
            &desc,
            200.0 + 8.0 + apply_w + 8.0 + 32.0,
        );
        let more = right_of(r, 32.0);
        let hit = Hit::ProfileMore(profile.id.clone());
        // 枠付きのボタン（WinUI の Button と同じ見た目）
        let t = p.t;
        let fill = if p.ui.is_pressed(&hit) {
            t.control_pressed
        } else if p.ui.is_hover(&hit) {
            t.control_hover
        } else {
            t.control
        };
        p.c.fill_round(more, widgets::CONTROL_RADIUS, fill);
        p.c.stroke_round(more, widgets::CONTROL_RADIUS, t.control_stroke, 1.0);
        p.c.glyph(more, glyph::MORE, 14.0, t.text);
        p.region(more, hit, Some("上書き・削除"));
        let apply = Rect::new(more.x - 8.0 - apply_w, more.y, apply_w, 32.0);
        p.button(
            apply,
            "適用",
            None,
            None,
            Hit::ProfileApply(profile.id.clone()),
            true,
            true,
        );
        edit_box(
            p,
            ctx,
            Rect::new(apply.x - 8.0 - 200.0, more.y, 200.0, 32.0),
            EditKey::ProfileName(profile.id.clone()),
            &profile.name,
            "",
        );
    }
}

fn describe_rule(rule: &AutomationRule, d: &Data) -> String {
    let device = |id: Option<&str>| {
        device_name(d.audio, id).unwrap_or_else(|| "（見つからないデバイス）".to_string())
    };
    let when = match rule.trigger {
        RuleTriggerKind::DeviceConnected => format!(
            "「{}」がつながったら",
            device(rule.trigger_device_id.as_deref())
        ),
        RuleTriggerKind::DeviceDisconnected => format!(
            "「{}」が外れたら",
            device(rule.trigger_device_id.as_deref())
        ),
        RuleTriggerKind::AppAudioStarted => {
            format!(
                "「{}」が音を出し始めたら",
                app_name(d.audio, d.settings, rule.trigger_app_key.as_deref())
            )
        }
    };
    let what = match rule.action {
        RuleActionKind::SetDefaultOutput => format!(
            "既定の出力を「{}」にする",
            device(rule.action_device_id.as_deref())
        ),
        RuleActionKind::SetDefaultInput => format!(
            "既定の入力を「{}」にする",
            device(rule.action_device_id.as_deref())
        ),
        RuleActionKind::ApplyProfile => {
            let name = rule
                .action_profile_id
                .as_deref()
                .and_then(|id| d.settings.profile(id))
                .map(|p| p.name.as_str());
            format!(
                "プロファイル「{}」を適用する",
                name.unwrap_or("（削除済み）")
            )
        }
    };
    format!("{when} → {what}")
}

fn draw_rules(p: &mut P<Hit>, l: &mut L, ctx: &mut Ctx, d: &Data) {
    let t = p.t;
    note(
        p,
        l,
        "「ヘッドホンをつないだら既定をヘッドホンにする」「Discord が鳴り始めたら通話用プロファイルにする」のような自動切替を作れます。",
    );

    section(p, l, "新しいルール");
    let draft = d.draft;
    let r = Rect::new(l.x, l.y, l.w, 16.0 + 32.0 * 3.0 + 12.0 * 2.0 + 16.0);
    p.card(r);
    let lx = r.x + 16.0;
    let cx = lx + 80.0 + 12.0;
    let avail = r.right() - 16.0 - cx;
    let kind_w = avail.clamp(160.0, 260.0);
    let target_w = (avail - kind_w - 8.0).clamp(140.0, 300.0);
    let mut y = r.y + 16.0;
    // いつ
    p.c.text(
        Rect::new(lx, y, 80.0, 32.0),
        "いつ",
        BODY,
        t.text,
        Align::Left,
    );
    let trigger_label = TRIGGERS
        .iter()
        .find(|(k, _)| *k == draft.trigger)
        .map(|(_, l)| *l)
        .unwrap_or("");
    p.combo(
        Rect::new(cx, y, kind_w, 32.0),
        trigger_label,
        false,
        Hit::RuleTrigger,
    );
    let placeholder = if draft.trigger == RuleTriggerKind::AppAudioStarted {
        "アプリ（いま動いているもの・音量を覚えているもの）"
    } else {
        "デバイス（未接続のものも選べます）"
    };
    let (text, ph) = draft
        .trigger_target
        .as_ref()
        .map_or((placeholder, true), |(_, n)| (n.as_str(), false));
    p.combo(
        Rect::new(cx + kind_w + 8.0, y, target_w, 32.0),
        text,
        ph,
        Hit::RuleTriggerTarget,
    );
    y += 44.0;
    // 何をする
    p.c.text(
        Rect::new(lx, y, 80.0, 32.0),
        "何をする",
        BODY,
        t.text,
        Align::Left,
    );
    let action_label = ACTIONS
        .iter()
        .find(|(k, _)| *k == draft.action)
        .map(|(_, l)| *l)
        .unwrap_or("");
    p.combo(
        Rect::new(cx, y, kind_w, 32.0),
        action_label,
        false,
        Hit::RuleAction,
    );
    let placeholder = match draft.action {
        RuleActionKind::ApplyProfile if d.settings.profiles.is_empty() => {
            "先にプロファイルを保存してください"
        }
        RuleActionKind::ApplyProfile => "プロファイル",
        _ => "切り替え先のデバイス",
    };
    let (text, ph) = draft
        .action_target
        .as_ref()
        .map_or((placeholder, true), |(_, n)| (n.as_str(), false));
    p.combo(
        Rect::new(cx + kind_w + 8.0, y, target_w, 32.0),
        text,
        ph,
        Hit::RuleActionTarget,
    );
    y += 44.0;
    // 名前
    p.c.text(
        Rect::new(lx, y, 80.0, 32.0),
        "名前",
        BODY,
        t.text,
        Align::Left,
    );
    let name_w = (avail - 8.0 - 130.0).clamp(140.0, 300.0);
    edit_box(
        p,
        ctx,
        Rect::new(cx, y, name_w, 32.0),
        EditKey::RuleName,
        "",
        "ルールの名前（省略可）",
    );
    let add_w = P::<Hit>::button_width("ルールを追加", None, None);
    let add = Rect::new(cx + name_w + 8.0, y, add_w, 32.0);
    p.button(add, "ルールを追加", None, None, Hit::RuleAdd, true, true);
    if draft.error {
        p.c.text(
            Rect::new(
                add.right() + 8.0,
                y,
                (r.right() - 16.0 - add.right() - 8.0).max(0.0),
                32.0,
            ),
            "対象と切り替え先を選んでください",
            CAPTION,
            t.critical,
            Align::Left,
        );
    }
    l.y = r.bottom() + 4.0;

    section(p, l, &format!("ルール（{}）", d.settings.rules.len()));
    if d.settings.rules.is_empty() {
        note(p, l, "まだありません。");
    }
    let tw = toggle_width(ON_OFF);
    for rule in &d.settings.rules {
        let desc = describe_rule(rule, d);
        let r = card(p, l, glyph::LIGHTNING, &rule.name, &desc, tw + 8.0 + 32.0);
        let del = right_of(r, 32.0);
        p.icon_button(
            del,
            glyph::DELETE,
            14.0,
            Hit::RuleDelete(rule.id.clone()),
            "削除",
        );
        p.toggle(
            del.x - 8.0,
            r.y + r.h / 2.0,
            rule.enabled,
            ON_OFF,
            Hit::RuleEnabled(rule.id.clone()),
        );
    }
}

fn draw_ducking(p: &mut P<Hit>, l: &mut L, d: &Data) {
    let t = p.t;
    let ducking = &d.settings.ducking;
    note(
        p,
        l,
        "指定したアプリ（通話アプリなど）が音を出している間だけ、ほかのアプリの音量を自動で下げます。止まって少したつと元に戻ります。",
    );
    toggle_card(
        p,
        l,
        glyph::VOLUME1,
        "ダッキングを使う",
        "フライアウトのアプリ横の「…」→「このアプリが鳴ったら他を下げる」でも指定できます。",
        ducking.enabled,
        Hit::DuckEnabled,
    );
    // スライダーと値
    let slider_row = |p: &mut P<Hit>, r: Rect, value: i32, text: &str, hit: Hit| {
        let row = right_of(r, 220.0 + 8.0 + 48.0);
        p.slider(Rect::new(row.x, row.y, 220.0, 32.0), value, hit);
        p.c.text(
            Rect::new(row.x + 228.0, row.y, 48.0, 32.0),
            text,
            BODY,
            t.text,
            Align::Left,
        );
    };
    let r = card(
        p,
        l,
        glyph::VOLUME0,
        "下げている間の音量",
        "ほかのアプリを、元の音量の何 % にするか。0% で無音になります。",
        220.0 + 8.0 + 48.0,
    );
    slider_row(
        p,
        r,
        ducking.duck_level_percent,
        &format!("{}%", ducking.duck_level_percent),
        Hit::DuckLevel,
    );
    let r = card(
        p,
        l,
        glyph::SLIDERS,
        "「鳴っている」とみなす大きさ",
        "小さなノイズで反応してしまうときは上げてください。",
        220.0 + 8.0 + 48.0,
    );
    let percent = ducking.threshold * 100.0;
    let text = if (percent - percent.round()).abs() < 0.01 {
        format!("{percent:.0}%")
    } else {
        format!("{percent:.1}%")
    };
    slider_row(
        p,
        r,
        threshold_to_slider(ducking.threshold),
        &text,
        Hit::DuckThreshold,
    );
    let stepper_w = 150.0;
    let r = card(
        p,
        l,
        glyph::TIMER,
        "元に戻すまでの待ち時間（ミリ秒）",
        "会話の切れ目ごとに音量が上下しないよう、少し待ってから戻します。",
        stepper_w,
    );
    stepper(
        p,
        right_of(r, stepper_w),
        &ducking.release_delay_ms.to_string(),
        Hit::DelayDown,
        Hit::DelayUp,
    );

    section(p, l, "きっかけにするアプリ");
    let add_w = P::<Hit>::button_width("追加", None, None).max(64.0);
    let r = card(p, l, glyph::ADD, "アプリを追加", "", 260.0 + 8.0 + add_w);
    let add = right_of(r, add_w);
    p.button(
        add,
        "追加",
        None,
        None,
        Hit::DuckAdd,
        false,
        d.duck_pick.is_some(),
    );
    let any_candidate = d.audio.running_apps().iter().any(|(k, _, _)| {
        !ducking
            .trigger_apps
            .iter()
            .any(|t| t.eq_ignore_ascii_case(k))
    });
    let placeholder = if any_candidate {
        "いま動いているアプリから選ぶ"
    } else {
        "音を出しているアプリがありません"
    };
    let (text, ph) = d
        .duck_pick
        .map_or((placeholder, true), |(_, n)| (n.as_str(), false));
    p.combo(
        Rect::new(add.x - 8.0 - 260.0, add.y, 260.0, 32.0),
        text,
        ph,
        Hit::DuckPick,
    );
    if ducking.trigger_apps.is_empty() {
        note(p, l, "まだありません。");
    }
    for key in &ducking.trigger_apps {
        let name = app_name(d.audio, d.settings, Some(key));
        let r = card(p, l, glyph::APP, &name, key, 32.0);
        p.icon_button(
            right_of(r, 32.0),
            glyph::DELETE,
            14.0,
            Hit::DuckRemove(key.clone()),
            "外す",
        );
    }
}

fn draw_about(p: &mut P<Hit>, l: &mut L) {
    let version = format!(
        "バージョン {}\nWindows 11 向けの音量ミキサー",
        env!("CARGO_PKG_VERSION")
    );
    card(p, l, glyph::VOLUME3, "SoundDeck", &version, 0.0);

    section(p, l, "データの場所");
    let dir = log::data_dir().display().to_string();
    let open_w = P::<Hit>::button_width("開く", None, None).max(64.0);
    let r = card(p, l, glyph::FOLDER, "設定とログのフォルダー", &dir, open_w);
    p.button(
        right_of(r, open_w),
        "開く",
        None,
        None,
        Hit::OpenFolder,
        false,
        true,
    );

    section(p, l, "終了");
    let quit_w = P::<Hit>::button_width("終了", None, None).max(64.0);
    let r = card(
        p,
        l,
        glyph::POWER,
        "SoundDeck を終了する",
        "通知領域のアイコンも消えます。ダッキングで下げていた音量は元に戻します。",
        quit_w,
    );
    p.button(
        right_of(r, quit_w),
        "終了",
        None,
        None,
        Hit::Quit,
        false,
        true,
    );

    section(p, l, "注意");
    note(
        p,
        l,
        "既定デバイスの切り替えとアプリ別の出力先は、Windows が公開していない機能を使っています。Windows の更新で動かなくなった場合、その操作だけが無効になり、ほかの機能はそのまま使えます。",
    );
}
