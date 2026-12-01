//! 通知領域（タスクバー右下）のアイコン。

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIM_SETVERSION, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
    Shell_NotifyIconGetRect, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, HICON, RegisterWindowMessageW, WM_APP, WM_CONTEXTMENU, WM_MBUTTONUP,
};
use windows::core::w;

use super::copy_to_wide;

pub const CALLBACK_MESSAGE: u32 = WM_APP + 1;
const ICON_ID: u32 = 1;
const NIN_SELECT: u32 = 0x400;
const NIN_KEYSELECT: u32 = 0x401;
const RI_MOUSE_WHEEL: u16 = 0x0400;

pub enum TrayEvent {
    /// 左クリック、またはキーボードで選択された。
    Invoked,
    /// 右クリック。メニューを出す位置（物理ピクセル）。
    ContextMenu(POINT),
    /// 中クリック。
    MiddleClick,
}

pub struct Tray {
    hwnd: HWND,
    icon: Option<HICON>,
    tooltip: String,
    added: bool,
    /// 通知領域に出すか。消している間もアイコンと説明文は覚えておき、出すときに使う。
    visible: bool,
    pub taskbar_created: u32,
}

impl Tray {
    pub fn new(hwnd: HWND) -> Tray {
        // SAFETY: 名前は静的な文字列
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        // トレイアイコン上のホイール操作は通知されないため、マウスの生入力を受け取って自分で判定する
        let device = RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        };
        // SAFETY: 1 件の配列を渡している
        let _ = unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) };
        Tray {
            hwnd,
            icon: None,
            tooltip: "SoundDeck".into(),
            added: false,
            visible: true,
            taskbar_created,
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: CALLBACK_MESSAGE,
            hIcon: self.icon.unwrap_or_default(),
            ..Default::default()
        };
        copy_to_wide(&mut data.szTip, &self.tooltip);
        data
    }

    /// アイコンと説明文を変える。渡した HICON はこの構造体が破棄する。
    pub fn update(&mut self, icon: Option<HICON>, tooltip: &str) {
        let old = std::mem::replace(&mut self.icon, icon);
        self.tooltip = tooltip.chars().take(127).collect();
        if self.visible {
            self.add_or_modify();
        }
        if let Some(old) = old {
            // SAFETY: 置き換えたアイコンを破棄する
            let _ = unsafe { DestroyIcon(old) };
        }
    }

    fn add_or_modify(&mut self) {
        let mut data = self.data();
        // SAFETY: cbSize を入れた構造体を渡している
        unsafe {
            if !self.added {
                self.added = Shell_NotifyIconW(NIM_ADD, &data).as_bool();
                data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
            } else {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
            }
        }
    }

    /// 通知領域にアイコンを出すか消すか（タスクバーのウィジェットだけを出す設定のとき消す）。
    pub fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if !visible {
            if self.added {
                let data = self.data();
                // SAFETY: cbSize を入れた構造体を渡している
                let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
                self.added = false;
            }
        } else if self.icon.is_some() {
            self.add_or_modify();
        }
    }

    /// アイコンから Windows の通知を出す。
    pub fn notify(&self, title: &str, text: &str) {
        let mut data = self.data();
        data.uFlags |= NIF_INFO;
        copy_to_wide(&mut data.szInfoTitle, title);
        copy_to_wide(&mut data.szInfo, text);
        data.dwInfoFlags = NIIF_INFO;
        // SAFETY: cbSize を入れた構造体を渡している
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    /// エクスプローラーが再起動してタスクバーが作り直されたとき。
    pub fn on_taskbar_created(&mut self) {
        self.added = false;
    }

    /// コールバックのメッセージを読む（NOTIFYICON_VERSION_4: lParam の下位ワードがイベント、wParam が位置）。
    pub fn translate(&self, wparam: WPARAM, lparam: LPARAM) -> Option<TrayEvent> {
        match (lparam.0 as u32) & 0xFFFF {
            NIN_SELECT | NIN_KEYSELECT => Some(TrayEvent::Invoked),
            WM_MBUTTONUP => Some(TrayEvent::MiddleClick),
            WM_CONTEXTMENU => Some(TrayEvent::ContextMenu(POINT {
                x: (wparam.0 & 0xFFFF) as i16 as i32,
                y: ((wparam.0 >> 16) & 0xFFFF) as i16 as i32,
            })),
            _ => None,
        }
    }

    /// WM_INPUT を見て、アイコン（か extra の範囲）の上でホイールが回ったら回転量（120 で 1 段）を返す。
    pub fn wheel_from_raw_input(&self, lparam: LPARAM, extra: &[RECT]) -> Option<i32> {
        let mut raw = RAWINPUT::default();
        let mut size = size_of::<RAWINPUT>() as u32;
        // SAFETY: RAWINPUT の大きさの受け取り先を渡している
        let read = unsafe {
            GetRawInputData(
                HRAWINPUT(lparam.0 as *mut _),
                RID_INPUT,
                Some(&mut raw as *mut _ as *mut _),
                &mut size,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if read == u32::MAX || raw.header.dwType != RIM_TYPEMOUSE.0 {
            return None;
        }
        // SAFETY: マウスの入力なので mouse を読める
        let (flags, data) = unsafe {
            let buttons = raw.data.mouse.Anonymous.Anonymous;
            (buttons.usButtonFlags, buttons.usButtonData)
        };
        if flags & RI_MOUSE_WHEEL == 0 {
            return None;
        }
        let cursor = super::cursor_pos();
        let contains = |r: &RECT| {
            cursor.x >= r.left && cursor.x < r.right && cursor.y >= r.top && cursor.y < r.bottom
        };
        let on_icon = self.added && self.icon_rect().is_some_and(|r| contains(&r));
        (on_icon || extra.iter().any(contains)).then_some(data as i16 as i32)
    }

    fn icon_rect(&self) -> Option<RECT> {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: ICON_ID,
            ..Default::default()
        };
        // SAFETY: cbSize を入れた構造体を渡している
        unsafe { Shell_NotifyIconGetRect(&id) }.ok()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let data = self.data();
        // SAFETY: 追加したアイコンを消して、HICON を破棄する
        unsafe {
            if self.added {
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            }
            if let Some(icon) = self.icon.take() {
                let _ = DestroyIcon(icon);
            }
        }
    }
}
