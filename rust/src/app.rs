//! アプリ全体の状態と、ウィンドウのメッセージの振り分け。
//!
//! 状態（App）は UI スレッドの RefCell に 1 つだけ置く。メッセージの処理中に Windows が別のメッセージを
//! 同期で送ってくることがあるので、借りられないときは既定の処理に回し、メニューのように中でメッセージを
//! 回すもの（モーダル）は、借りを返してから defer で動かす。

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, KillTimer, PostMessageW, PostQuitMessage, SetTimer, WM_APP,
    WM_CTLCOLOREDIT, WM_ENDSESSION, WM_HOTKEY, WM_INPUT, WM_PAINT, WM_SETTINGCHANGE, WM_TIMER,
    WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::core::hotkey::HotkeyAction;
use crate::core::model::{Flow, same_id};
use crate::core::settings::{AppSettings, SettingsStore, TrayDisplayMode, WidgetMonitorMode};
use crate::log;
use crate::service::{Audio, OsdMessage};
use crate::ui::{
    self, edit, flyout::Flyout, glyph, osd::Osd, settings::SettingsWindow, theme::Theme,
};
use crate::win::hotkey::Hotkeys;
use crate::win::menu::{Align, Menu};
use crate::win::tray::{self, Tray, TrayEvent};
use crate::win::widget::{WidgetEvent, WidgetHost, WidgetState};
use crate::win::{self, icon};

pub const WM_APP_RUN: u32 = WM_APP + 2;
pub const WM_APP_REPAINT: u32 = WM_APP + 3;
pub const WM_APP_CHECK_ACTIVE: u32 = WM_APP + 4;

const TIMER_SAVE: usize = 1;
const TIMER_TRAY: usize = 3;
/// 消えたセッションを片付ける（3 秒ごと）。
const TIMER_PRUNE: usize = 4;
/// 出力先を変えたあとにセッションを取り直す（1 回だけ）。
const TIMER_REFRESH_ALL: usize = 5;
/// ダッキング（100 ms ごと）。
const TIMER_DUCKING: usize = 6;
/// later() の番号はここから。
const TIMER_LATER: usize = 1000;

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
type Job = Box<dyn FnOnce(&mut App) + Send>;
static QUEUE: Mutex<Vec<Job>> = Mutex::new(Vec::new());

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static DEFERRED: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(Vec::new()) };
}

/// 裏のスレッドから UI スレッドへ処理を頼む。
pub fn post(job: impl FnOnce(&mut App) + Send + 'static) {
    if let Ok(mut queue) = QUEUE.lock() {
        queue.push(Box::new(job));
    }
    let hwnd = HWND(MAIN_HWND.load(Ordering::Acquire) as *mut _);
    // SAFETY: メインのウィンドウへ知らせるだけ
    let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_RUN, WPARAM(0), LPARAM(0)) };
}

/// App を借りていない所で動かす（メニューなど、中でメッセージを回すもの）。
pub fn defer(f: impl FnOnce() + 'static) {
    DEFERRED.with(|d| d.borrow_mut().push(Box::new(f)));
}

/// App を借りて処理する。すでに借りられていれば何もしない。
pub fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| {
        let mut guard = cell.try_borrow_mut().ok()?;
        guard.as_mut().map(f)
    })
}

fn run_deferred() {
    loop {
        // 外側で App を借りている最中なら、借りを返したあとに回す
        let free = APP.with(|cell| cell.try_borrow_mut().is_ok());
        if !free {
            return;
        }
        let Some(next) = DEFERRED.with(|d| {
            let mut d = d.borrow_mut();
            if d.is_empty() {
                None
            } else {
                Some(d.remove(0))
            }
        }) else {
            return;
        };
        next();
    }
}

/// メニューを出し、選ばれた項目を App を借りて実行する。
pub fn show_menu(menu: Menu, owner: HWND, at: POINT, align: Align) {
    defer(move || {
        if let Some(action) = menu.show(owner, at, align) {
            with_app(action);
        }
    });
}

pub fn install(app: App) {
    APP.with(|cell| *cell.borrow_mut() = Some(app));
}

pub fn uninstall() -> Option<App> {
    APP.with(|cell| cell.borrow_mut().take())
}

enum Outcome {
    Handled(Option<LRESULT>),
    Busy,
}

pub unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CTLCOLOREDIT {
        return edit::on_ctlcolor(wparam);
    }
    let outcome = APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => Outcome::Handled(
            guard
                .as_mut()
                .and_then(|app| app.handle(hwnd, msg, wparam, lparam)),
        ),
        Err(_) => Outcome::Busy,
    });
    run_deferred();
    match outcome {
        Outcome::Handled(Some(result)) => result,
        Outcome::Busy if msg == WM_PAINT => {
            // 描けなかったので、あとで描き直す
            // SAFETY: 自分のウィンドウ
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_REPAINT, WPARAM(0), LPARAM(0));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        Outcome::Busy if msg == WM_APP_CHECK_ACTIVE || msg == WM_APP_RUN => {
            // あとでもう一度
            // SAFETY: 自分のウィンドウ
            unsafe {
                let _ = PostMessageW(Some(hwnd), msg, wparam, lparam);
            }
            LRESULT(0)
        }
        // SAFETY: 既定の処理
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// ウィジェットのスレッドから届いた操作を UI スレッドへ回す。
fn on_widget_event(event: WidgetEvent) {
    post(move |app| match event {
        WidgetEvent::Clicked => app.toggle_flyout(),
        WidgetEvent::MiddleClicked => app.toggle_default_mute(false),
        WidgetEvent::ContextMenu(at) => app.show_tray_menu(at),
        WidgetEvent::PlacementChanged(count) => {
            app.widget_count = Some(count);
            app.update_tray_visibility();
        }
    });
}

/// あとで UI スレッドで動かす処理
type LaterJob = Box<dyn FnOnce(&mut App)>;

pub struct App {
    pub main_hwnd: HWND,
    pub settings: AppSettings,
    store: SettingsStore,
    /// 見た目の確認用の起動（--preview-*）。トレイ・ホットキー・保存・自動処理を使わない。
    pub preview: bool,
    pub audio: Audio,
    tray: Option<Tray>,
    widgets: Option<WidgetHost>,
    widget_count: Option<usize>,
    pub hotkeys: Option<Hotkeys>,
    pub flyout: Flyout,
    pub osd: Osd,
    pub settings_window: Option<SettingsWindow>,
    pub theme: Theme,
    applied_theme: Option<(crate::core::settings::AppTheme, bool, [u32; 7])>,
    later_jobs: HashMap<usize, LaterJob>,
    next_later: usize,
}

impl App {
    pub fn new(preview: bool, theme_override: Option<crate::core::settings::AppTheme>) -> App {
        ui::register_class(Some(wndproc));
        // 通知を受け取るための見えないウィンドウ（メッセージ専用ウィンドウにはテーマ変更などが届かない）
        // SAFETY: 登録したクラス
        let main_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                ui::CLASS,
                windows::core::w!("SoundDeck"),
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
        MAIN_HWND.store(main_hwnd.0 as isize, Ordering::Release);

        let store = SettingsStore::new(log::settings_file());
        let (mut settings, broken) = store.load();
        if let Some(path) = broken {
            log::error(&format!(
                "設定ファイルが壊れていたので退避しました: {}",
                path.display()
            ));
        }
        if preview {
            // 確認用の起動では、動いている SoundDeck と二重に音量を動かさないよう自動処理を止める（保存もしない）
            settings.volume_memory.enabled = false;
            settings.ducking.enabled = false;
            for rule in &mut settings.rules {
                rule.enabled = false;
            }
        }
        if let Some(theme) = theme_override {
            settings.general.theme = theme;
        }

        let dark = win::resolve_dark(settings.general.theme);
        let theme = Theme::new(dark);
        let mut app = App {
            main_hwnd,
            settings,
            store,
            preview,
            audio: Audio::new(),
            tray: None,
            widgets: None,
            widget_count: None,
            hotkeys: None,
            flyout: Flyout::new(preview),
            osd: Osd::new(),
            settings_window: None,
            theme,
            applied_theme: None,
            later_jobs: HashMap::new(),
            next_later: TIMER_LATER,
        };
        app.apply_theme();
        app.start_audio();
        app.start_timer(TIMER_PRUNE, 3000);

        if !preview {
            let mut tray = Tray::new(main_hwnd);
            tray.update(None, "SoundDeck");
            app.tray = Some(tray);
            app.widgets = WidgetHost::new(on_widget_event);
            let mut hotkeys = Hotkeys::new(main_hwnd);
            hotkeys.apply(&app.settings.hotkeys);
            app.hotkeys = Some(hotkeys);
            if let Err(e) = win::startup::set(app.settings.general.launch_at_startup) {
                log::error(&format!("自動起動の登録に失敗: {e}"));
            }
            app.apply_taskbar_display();
            app.update_tray();
            log::info(&format!(
                "起動しました (アプリ別出力先: {})",
                if app.audio.routing.supported() {
                    "対応"
                } else {
                    "非対応"
                }
            ));
            if !app.settings.welcome_shown {
                // 初めて使う人はアイコンの場所が分からない（「^」の中に隠れることも多い）ので、一度だけ知らせる
                if let Some(tray) = &app.tray {
                    tray.notify(
                        "SoundDeck を起動しました",
                        "通知領域のスピーカーのアイコンをクリックすると音量ミキサーが開きます。見当たらないときはタスクバー右端の「^」の中を確認してください。",
                    );
                }
                app.settings.welcome_shown = true;
                app.schedule_save();
            }
        }
        app
    }

    fn handle(&mut self, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        if msg == WM_APP_REPAINT {
            // SAFETY: 自分のウィンドウ
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            return Some(LRESULT(0));
        }
        if hwnd == self.main_hwnd {
            return self.handle_main(msg, wparam, lparam);
        }
        if hwnd == self.flyout.s.hwnd {
            return ui::flyout::handle(self, msg, wparam, lparam);
        }
        if hwnd == self.osd.s.hwnd {
            return ui::osd::handle(self, msg, wparam, lparam);
        }
        if self
            .settings_window
            .as_ref()
            .is_some_and(|w| w.s.hwnd == hwnd)
        {
            return ui::settings::handle(self, msg, wparam, lparam);
        }
        None
    }

    fn handle_main(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_APP_RUN => {
                let jobs = QUEUE
                    .lock()
                    .map(|mut q| std::mem::take(&mut *q))
                    .unwrap_or_default();
                for job in jobs {
                    job(self);
                }
                Some(LRESULT(0))
            }
            tray::CALLBACK_MESSAGE => {
                let event = self.tray.as_ref().and_then(|t| t.translate(wparam, lparam));
                match event {
                    Some(TrayEvent::Invoked) => self.toggle_flyout(),
                    Some(TrayEvent::ContextMenu(at)) => self.show_tray_menu(at),
                    Some(TrayEvent::MiddleClick) => self.toggle_default_mute(false),
                    None => {}
                }
                Some(LRESULT(0))
            }
            WM_INPUT => {
                let extra = self.widgets.as_ref().map(|w| w.rects()).unwrap_or_default();
                if let Some(delta) = self
                    .tray
                    .as_ref()
                    .and_then(|t| t.wheel_from_raw_input(lparam, &extra))
                {
                    // アイコン（ウィジェット）の上でホイールを回したときは OSD を出さない（音量は見えている）
                    let step = self.settings.general.scroll_step_percent;
                    self.adjust_default_volume(delta.signum() * step, false);
                }
                None
            }
            WM_HOTKEY => {
                self.on_hotkey(wparam.0 as i32);
                Some(LRESULT(0))
            }
            WM_TIMER => {
                let id = wparam.0;
                match id {
                    TIMER_PRUNE => self.refresh_all_sessions(),
                    TIMER_DUCKING => self.ducking_tick(),
                    _ => {
                        // 1 回だけのタイマー
                        // SAFETY: 自分のタイマー
                        let _ = unsafe { KillTimer(Some(self.main_hwnd), id) };
                        match id {
                            TIMER_SAVE => self.save_now(),
                            TIMER_TRAY => self.update_tray(),
                            TIMER_REFRESH_ALL => self.refresh_all_sessions(),
                            _ => {
                                if let Some(job) = self.later_jobs.remove(&id) {
                                    job(self);
                                }
                            }
                        }
                    }
                }
                Some(LRESULT(0))
            }
            WM_SETTINGCHANGE => {
                // テーマ・アクセントカラー・拡大率が変わったかもしれない
                self.apply_theme();
                self.schedule_tray();
                if let Some(w) = &self.widgets {
                    w.refresh();
                }
                None
            }
            WM_ENDSESSION => {
                self.save_now();
                None
            }
            _ => {
                if let Some(tray) = &mut self.tray
                    && msg == tray.taskbar_created
                {
                    // エクスプローラーが再起動した
                    tray.on_taskbar_created();
                    self.update_tray();
                    if let Some(w) = &self.widgets {
                        w.refresh();
                    }
                }
                None
            }
        }
    }

    fn start_timer(&self, id: usize, ms: u32) {
        // SAFETY: 自分のウィンドウ
        unsafe { SetTimer(Some(self.main_hwnd), id, ms, None) };
    }

    /// ms ミリ秒あとに UI スレッドで動かす。
    pub fn later(&mut self, ms: u32, job: impl FnOnce(&mut App) + 'static) {
        let id = self.next_later;
        self.next_later = if self.next_later >= TIMER_LATER + 100_000 {
            TIMER_LATER
        } else {
            self.next_later + 1
        };
        self.later_jobs.insert(id, Box::new(job));
        self.start_timer(id, ms);
    }

    pub fn schedule_refresh_all(&self) {
        // 呼ぶたびに 400 ms 待ち直す
        self.start_timer(TIMER_REFRESH_ALL, 400);
    }

    pub fn set_ducking_timer(&self, run: bool) {
        if run {
            self.start_timer(TIMER_DUCKING, 100);
        } else {
            // SAFETY: 自分のタイマー
            let _ = unsafe { KillTimer(Some(self.main_hwnd), TIMER_DUCKING) };
        }
    }

    /// 音の状態が変わったとき。layout はデバイスやアプリの増減（フライアウトの高さが変わる）。
    pub fn audio_changed(&mut self, layout: bool) {
        self.schedule_tray();
        if self.flyout.visible {
            if layout {
                ui::flyout::reposition(self);
            } else {
                self.flyout.s.invalidate();
            }
        }
        if let Some(w) = &self.settings_window
            && layout
        {
            w.s.invalidate();
        }
    }

    // ---- 設定 ----

    /// 設定を変えたあとに呼ぶ。少し待ってから保存し、テーマ・ホットキー・画面に反映する。
    pub fn settings_changed(&mut self) {
        self.apply_audio_settings();
        self.apply_theme();
        if let Some(hotkeys) = &mut self.hotkeys {
            hotkeys.apply(&self.settings.hotkeys);
        }
        self.apply_taskbar_display();
        self.schedule_save();
        self.schedule_tray();
        self.invalidate_all();
        if self.flyout.visible {
            ui::flyout::reposition(self);
        }
    }

    pub fn schedule_save(&self) {
        if !self.preview {
            self.start_timer(TIMER_SAVE, 800);
        }
    }

    fn save_now(&mut self) {
        if self.preview {
            return;
        }
        // SAFETY: 自分のタイマー
        let _ = unsafe { KillTimer(Some(self.main_hwnd), TIMER_SAVE) };
        if let Err(e) = self.store.save(&self.settings) {
            log::error(&format!("設定の保存に失敗: {e}"));
        }
    }

    /// 設定のテーマ（と Windows の明暗・アクセントカラー）を、すべてのウィンドウとメニューに当てる。
    pub fn apply_theme(&mut self) {
        let dark = win::resolve_dark(self.settings.general.theme);
        let palette = win::accent_palette();
        let key = (self.settings.general.theme, dark, palette);
        if self.applied_theme == Some(key) {
            return;
        }
        self.applied_theme = Some(key);
        self.theme = Theme::new(dark);
        ui::set_dark(dark);
        edit::set_colors(&self.theme);
        win::set_menu_theme(self.settings.general.theme);
        ui::apply_frame(self.flyout.s.hwnd, dark, true, None);
        ui::apply_frame(self.osd.s.hwnd, dark, true, None);
        if let Some(w) = &self.settings_window {
            ui::apply_frame(w.s.hwnd, dark, false, Some(self.theme.background));
        }
        self.invalidate_all();
    }

    pub fn invalidate_all(&self) {
        self.flyout.s.invalidate();
        self.osd.s.invalidate();
        if let Some(w) = &self.settings_window {
            w.s.invalidate();
        }
    }

    pub fn show_osd(&mut self, message: OsdMessage) {
        if self.settings.general.show_osd {
            let at = win::cursor_pos();
            self.osd.show(message, at);
        }
    }

    // ---- トレイとウィジェット ----

    fn schedule_tray(&self) {
        if self.tray.is_some() {
            self.start_timer(TIMER_TRAY, 60);
        }
    }

    fn update_tray(&mut self) {
        let device = self.audio.default_output();
        let g = device.map_or(glyph::MUTE, |d| glyph::for_volume(d.volume, d.muted));
        let light = win::is_taskbar_light();
        let tooltip = match device {
            None => "SoundDeck: 出力デバイスがありません".to_string(),
            Some(d) => format!(
                "{}: {}",
                d.full_name(),
                if d.muted {
                    "ミュート".to_string()
                } else {
                    format!("{}%", d.volume)
                }
            ),
        };
        if let Some(w) = &self.widgets {
            w.update(WidgetState {
                glyph: g,
                text: device.map_or("--".to_string(), |d| format!("{}%", d.volume)),
                muted: device.is_some_and(|d| d.muted),
                light_taskbar: light,
            });
        }
        let Some(tray) = &mut self.tray else { return };
        let color = if light { 0x1A1A1A } else { 0xFFFFFF };
        tray.update(
            icon::render_glyph(g, color, win::small_icon_size()),
            &tooltip,
        );
    }

    /// 設定に合わせて、ウィジェットを出す場所と通知領域のアイコンの有無を変える。
    fn apply_taskbar_display(&mut self) {
        let general = &self.settings.general;
        if let Some(w) = &self.widgets {
            w.configure(
                general.tray_display != TrayDisplayMode::TrayIcon,
                general.widget_monitor,
                general.widget_monitor_device.clone(),
            );
        }
        self.update_tray_visibility();
    }

    /// ウィジェットだけを出す設定でも、どのタスクバーにも置けなかったとき（モニターが外れたなど）は
    /// 操作する場所がなくならないよう通知領域のアイコンを出す。
    fn update_tray_visibility(&mut self) {
        let visible = self.settings.general.tray_display != TrayDisplayMode::Widget
            || self.widget_count == Some(0);
        if let Some(tray) = &mut self.tray {
            tray.set_visible(visible);
        }
    }

    pub fn set_taskbar_display(&mut self, mode: TrayDisplayMode) {
        self.settings.general.tray_display = mode;
        self.settings_changed();
    }

    pub fn set_widget_monitor(&mut self, mode: WidgetMonitorMode, device: Option<String>) {
        let general = &mut self.settings.general;
        general.widget_monitor = mode;
        general.widget_monitor_device = if mode == WidgetMonitorMode::Specific {
            device
        } else {
            None
        };
        // 通知領域のアイコンだけのときに表示先を選んだら、ウィジェットも出す
        if general.tray_display == TrayDisplayMode::TrayIcon {
            general.tray_display = TrayDisplayMode::Widget;
        }
        self.settings_changed();
    }

    fn device_submenu(&self, menu: &mut Menu, title: &str, flow: Flow) {
        let default = if flow == Flow::Render {
            &self.audio.default_output
        } else {
            &self.audio.default_input
        };
        let mut sub = Menu::default();
        let mut count = 0;
        for d in self
            .audio
            .all_devices(flow)
            .into_iter()
            .filter(|d| d.is_default || !self.settings.is_hidden(&d.id))
        {
            let id = d.id.clone();
            let checked = default.as_deref().is_some_and(|x| same_id(x, &id));
            sub.add_checked(d.full_name(), checked, move |app: &mut App| {
                app.set_default_device(&id)
            });
            count += 1;
        }
        menu.add_submenu(title, count > 0, sub);
    }

    pub fn show_tray_menu(&mut self, at: POINT) {
        let mut menu = Menu::default();
        self.device_submenu(&mut menu, "出力デバイス", Flow::Render);
        self.device_submenu(&mut menu, "入力デバイス", Flow::Capture);
        let mut profiles = Menu::default();
        for profile in &self.settings.profiles {
            let id = profile.id.clone();
            profiles.add(profile.name.clone(), move |app: &mut App| {
                app.apply_profile_id(&id)
            });
        }
        menu.add_submenu("プロファイル", !self.settings.profiles.is_empty(), profiles);
        menu.separator();
        match self.audio.default_output() {
            Some(d) => menu.add_checked("出力をミュート", d.muted, |app: &mut App| {
                app.toggle_default_mute(false)
            }),
            None => menu.add_disabled("出力をミュート"),
        }
        match self.audio.default_input() {
            Some(d) => menu.add_checked("マイクをミュート", d.muted, |app: &mut App| {
                app.toggle_mic_mute()
            }),
            None => menu.add_disabled("マイクをミュート"),
        }
        menu.separator();
        self.taskbar_display_menu(&mut menu);
        menu.separator();
        menu.add("Windows のサウンド設定", |_: &mut App| {
            win::open_uri("ms-settings:sound")
        });
        let mut classic = Menu::default();
        classic.add("再生デバイス", |_: &mut App| {
            open_sound_control_panel(0)
        });
        classic.add("録音デバイス", |_: &mut App| {
            open_sound_control_panel(1)
        });
        menu.add_submenu("サウンドの詳細設定", true, classic);
        menu.add("Windows の音量ミキサー", |_: &mut App| {
            win::open_uri("ms-settings:apps-volume")
        });
        menu.add("SoundDeck の設定", |app: &mut App| {
            app.open_settings(None)
        });
        menu.separator();
        menu.add("終了", |app: &mut App| app.quit());
        show_menu(menu, self.main_hwnd, at, Align::BottomRight);
    }

    /// 「タスクバーでの表示」と「ウィジェットの表示先」のサブメニュー。
    fn taskbar_display_menu(&self, menu: &mut Menu) {
        let general = &self.settings.general;
        let mut display = Menu::default();
        for (label, mode) in TASKBAR_DISPLAY_CHOICES {
            display.add_checked(label, general.tray_display == mode, move |app: &mut App| {
                app.set_taskbar_display(mode)
            });
        }
        menu.add_submenu("タスクバーでの表示", true, display);
        let mut target = Menu::default();
        for (label, mode, device) in widget_monitor_choices(general) {
            let checked = general.widget_monitor == mode
                && (mode != WidgetMonitorMode::Specific
                    || general.widget_monitor_device.as_deref().is_some_and(|d| {
                        device.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(d))
                    }));
            target.add_checked(label, checked, move |app: &mut App| {
                app.set_widget_monitor(mode, device)
            });
        }
        menu.add_submenu(
            "ウィジェットの表示先",
            general.tray_display != TrayDisplayMode::TrayIcon,
            target,
        );
    }

    // ---- ホットキー ----

    fn on_hotkey(&mut self, id: i32) {
        let Some(binding_id) = self
            .hotkeys
            .as_ref()
            .and_then(|h| h.binding_id(id))
            .map(str::to_string)
        else {
            return;
        };
        let Some(binding) = self
            .settings
            .hotkeys
            .iter()
            .find(|b| b.id == binding_id)
            .cloned()
        else {
            return;
        };
        let step = self.settings.general.scroll_step_percent;
        match binding.action {
            HotkeyAction::ToggleFlyout => self.toggle_flyout(),
            HotkeyAction::ToggleMicMute => self.toggle_mic_mute(),
            HotkeyAction::DefaultVolumeUp => self.adjust_default_volume(step, true),
            HotkeyAction::DefaultVolumeDown => self.adjust_default_volume(-step, true),
            HotkeyAction::ToggleDefaultMute => self.toggle_default_mute(true),
            HotkeyAction::CycleDefaultOutput => self.cycle_default_output(),
            HotkeyAction::ApplyProfile => {
                if let Some(profile_id) = binding.profile_id {
                    self.apply_profile_id(&profile_id);
                }
            }
            HotkeyAction::OpenSettings => self.open_settings(None),
        }
    }

    // ---- ウィンドウ ----

    pub fn toggle_flyout(&mut self) {
        if self.flyout.visible {
            ui::flyout::hide(self);
            return;
        }
        // アイコンを押した瞬間にフライアウトが外れて閉じたばかりなら、開き直さない（押すたびに閉じて開くのを防ぐ）
        if self
            .flyout
            .hidden_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(300))
        {
            return;
        }
        self.show_flyout(None);
    }

    /// フライアウトを出す。anchor を渡すと、その点があるモニターへフォーカスを奪わずに出す（確認用）。
    pub fn show_flyout(&mut self, anchor: Option<POINT>) {
        ui::flyout::show(self, anchor);
    }

    pub fn open_settings(&mut self, page: Option<&str>) {
        self.open_settings_at(page, None);
    }

    pub fn open_settings_at(&mut self, page: Option<&str>, anchor: Option<POINT>) {
        if self.flyout.visible {
            self.flyout.hide();
        }
        if self.settings_window.is_none() {
            self.settings_window = Some(SettingsWindow::new(&self.theme));
        }
        if let Some(window) = &mut self.settings_window {
            if let Some(page) = page {
                window.navigate(page);
            }
            window.show(anchor);
        }
    }

    /// 設定ウィンドウが閉じられたとき。
    pub fn on_settings_closed(&mut self) {
        if let Some(window) = self.settings_window.take()
            && window.recording()
            && let Some(h) = &mut self.hotkeys
        {
            h.resume(&self.settings.hotkeys);
        }
        if self.preview {
            self.quit();
        }
    }

    pub fn on_flyout_hidden(&mut self) {
        if self.preview {
            self.quit();
        }
    }

    pub fn quit(&mut self) {
        log::info("終了します");
        self.save_now();
        self.flyout.hide();
        self.osd.hide();
        self.widgets = None;
        self.tray = None;
        self.hotkeys = None;
        // SAFETY: メッセージループを終わらせる
        unsafe { PostQuitMessage(0) };
    }

    /// 終了の後始末（メッセージループを抜けたあと）。
    pub fn shutdown(mut self) {
        self.settings_window = None;
        self.widgets = None;
        self.audio.shutdown();
    }
}

pub const TASKBAR_DISPLAY_CHOICES: [(&str, TrayDisplayMode); 3] = [
    ("通知領域のアイコン", TrayDisplayMode::TrayIcon),
    (
        "タスクバーのウィジェット（アイコン + 音量）",
        TrayDisplayMode::Widget,
    ),
    ("両方", TrayDisplayMode::Both),
];

/// ウィジェットの表示先の選択肢。指定中のモニターがつながっていなければ「（未接続）」として残す。
pub fn widget_monitor_choices(
    general: &crate::core::settings::GeneralSettings,
) -> Vec<(String, WidgetMonitorMode, Option<String>)> {
    let mut choices = vec![
        ("すべてのモニター".to_string(), WidgetMonitorMode::All, None),
        (
            "メインモニターのみ".to_string(),
            WidgetMonitorMode::Primary,
            None,
        ),
    ];
    let monitors = win::monitors();
    for m in &monitors {
        choices.push((
            format!("{} のみ", m.label),
            WidgetMonitorMode::Specific,
            Some(m.device.clone()),
        ));
    }
    if general.widget_monitor == WidgetMonitorMode::Specific
        && let Some(device) = &general.widget_monitor_device
        && !monitors
            .iter()
            .any(|m| m.device.eq_ignore_ascii_case(device))
    {
        choices.push((
            format!("{device} のみ（未接続）"),
            WidgetMonitorMode::Specific,
            Some(device.clone()),
        ));
    }
    choices
}

/// Windows の「サウンド」画面（コントロール パネル）を、指定したタブ（0 = 再生、1 = 録音）で開く。
fn open_sound_control_panel(tab: i32) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::HSTRING;
    let args = HSTRING::from(format!("mmsys.cpl,,{tab}"));
    // SAFETY: 文字列は呼び出しの間生きている
    let result = unsafe {
        ShellExecuteW(
            None,
            windows::core::w!("open"),
            windows::core::w!("control.exe"),
            &args,
            None,
            SW_SHOWNORMAL,
        )
    };
    if (result.0 as isize) <= 32 {
        log::error("サウンドの詳細設定を開けませんでした");
    }
}
