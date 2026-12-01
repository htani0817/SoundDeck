//! SoundDeck（Rust 版）。Windows 11 向けの音量ミキサー。
#![windows_subsystem = "windows"]

mod app;
mod core;
mod log;
mod service;
mod ui;
mod win;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
    WaitForSingleObject,
};
use windows::Win32::UI::Controls::{
    ICC_BAR_CLASSES, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, TranslateMessage,
};
use windows::core::w;

use crate::core::settings::AppTheme;
use crate::service::OsdMessage;

/// 起動の引数。
#[derive(Default)]
struct Args {
    /// 2 つめは入力タブで開くか（--preview-flyout=x,y,input）。
    flyout: Option<(windows::Win32::Foundation::POINT, bool)>,
    settings: Option<(windows::Win32::Foundation::POINT, Option<String>)>,
    osd: Option<windows::Win32::Foundation::POINT>,
    theme: Option<AppTheme>,
    open_settings: bool,
    show: bool,
}

impl Args {
    fn parse() -> Args {
        let mut args = Args::default();
        for arg in std::env::args().skip(1) {
            let (key, value) = arg.split_once('=').unwrap_or((arg.as_str(), ""));
            match key {
                "--preview-flyout" => {
                    let input = value.splitn(3, ',').nth(2) == Some("input");
                    args.flyout = win::parse_point(value).map(|p| (p, input));
                }
                "--preview-settings" => {
                    let page = value.splitn(3, ',').nth(2).map(str::to_string);
                    args.settings = win::parse_point(value).map(|p| (p, page));
                }
                "--preview-osd" => args.osd = win::parse_point(value),
                "--preview-theme" => {
                    args.theme = match value {
                        "light" => Some(AppTheme::Light),
                        "dark" => Some(AppTheme::Dark),
                        "system" => Some(AppTheme::System),
                        _ => None,
                    }
                }
                "--settings" => args.open_settings = true,
                "--show" => args.show = true,
                _ => {}
            }
        }
        args
    }

    fn preview(&self) -> bool {
        self.flyout.is_some() || self.settings.is_some() || self.osd.is_some()
    }
}

/// 2 つめの起動なら、動いている方に知らせて true を返す。
fn already_running() -> bool {
    // SAFETY: 名前付きのミューテックス。プロセスが終わるまで持ち続ける（ハンドルは閉じない）
    unsafe {
        let mutex = CreateMutexW(None, true, w!("Local\\SoundDeck.SingleInstance"));
        if mutex.is_ok() && GetLastError() != ERROR_ALREADY_EXISTS {
            return false;
        }
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, w!("Local\\SoundDeck.Activate")) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
        true
    }
}

/// 2 つめの起動から知らせを受けたら、フライアウトを開く。
fn listen_activate() {
    // SAFETY: 自動で戻るイベント。スレッドはプロセスが終わるまで待ち続ける
    let Ok(event) = (unsafe { CreateEventW(None, false, false, w!("Local\\SoundDeck.Activate")) })
    else {
        return;
    };
    let raw = event.0 as isize;
    std::thread::spawn(move || {
        let event = HANDLE(raw as *mut _);
        loop {
            // SAFETY: 上で作ったイベント
            if unsafe { WaitForSingleObject(event, INFINITE) } != WAIT_OBJECT_0 {
                return;
            }
            app::post(|app| app.show_flyout(None));
        }
    });
}

fn main() {
    let args = Args::parse();
    let preview = args.preview();
    if !preview && already_running() {
        return;
    }
    // SAFETY: UI スレッドの初期化
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_BAR_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);
    }
    if !preview {
        listen_activate();
    }

    let app = app::App::new(preview, args.theme);
    app::install(app);
    app::with_app(|app| {
        if let Some((at, input)) = args.flyout {
            app.flyout.input_tab = input;
            app.show_flyout(Some(at));
        } else if let Some((at, page)) = &args.settings {
            app.open_settings_at(page.as_deref(), Some(*at));
        } else if let Some(at) = args.osd {
            app.osd.show(
                OsdMessage {
                    glyph: ui::glyph::MICROPHONE_OFF,
                    text: "マイク: ミュート".into(),
                    value: None,
                },
                at,
            );
        } else if args.open_settings {
            app.open_settings(None);
        } else if args.show {
            app.show_flyout(None);
        }
    });

    let mut msg = MSG::default();
    // SAFETY: 普通のメッセージループ
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    if let Some(app) = app::uninstall() {
        app.shutdown();
    }
}
