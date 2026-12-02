//! Win32 の小さな部品（テーマ・モニターの位置・自動起動・シェル）。

pub mod audio;
pub mod hotkey;
pub mod icon;
pub mod menu;
pub mod policy;
pub mod process;
pub mod tray;
pub mod widget;

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_SZ, REG_VALUE_TYPE,
    RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
    RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForSystem, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Shell::{ABM_GETTASKBARPOS, APPBARDATA, SHAppBarMessage, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SM_CXSMICON, SW_SHOWNORMAL};
use windows::core::{HSTRING, PCSTR, PCWSTR, w};

use crate::core::settings::AppTheme;

/// リソースを番号で指す（MAKEINTRESOURCEW と同じ。番号をそのまま文字列のポインタの値にする）。
pub fn int_resource(id: u16) -> PCWSTR {
    PCWSTR(id as usize as *const u16)
}

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// wchar の固定長配列へ書き込む（あふれる分は切る）。
pub fn copy_to_wide(dest: &mut [u16], s: &str) {
    let mut i = 0;
    for c in s.encode_utf16() {
        if i + 1 >= dest.len() {
            break;
        }
        dest[i] = c;
        i += 1;
    }
    dest[i] = 0;
}

pub fn cursor_pos() -> POINT {
    let mut p = POINT::default();
    // SAFETY: 受け取り先は手元の変数
    let _ = unsafe { GetCursorPos(&mut p) };
    p
}

const PERSONALIZE: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");

fn reg_dword(subkey: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = 4u32;
    // SAFETY: 4 バイトの受け取り先を渡している
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            name,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut _ as *mut _),
            Some(&mut size),
        )
    }
    .ok()
    .ok()
    .map(|_| value)
}

/// アプリ（ウィンドウ側）がライトテーマか。
pub fn is_app_light() -> bool {
    reg_dword(PERSONALIZE, w!("AppsUseLightTheme")).is_none_or(|v| v == 1)
}

/// タスクバーがライトテーマか（トレイアイコンの色を決める）。
pub fn is_taskbar_light() -> bool {
    reg_dword(PERSONALIZE, w!("SystemUsesLightTheme")) == Some(1)
}

/// 設定のテーマを、実際の明暗にする。
pub fn resolve_dark(theme: AppTheme) -> bool {
    match theme {
        AppTheme::Dark => true,
        AppTheme::Light => false,
        AppTheme::System => !is_app_light(),
    }
}

/// Windows のアクセントカラーの濃淡 [Light3, Light2, Light1, 基本, Dark1, Dark2, Dark3]（0xRRGGBB）。
pub fn accent_palette() -> [u32; 7] {
    let mut bytes = [0u8; 32];
    let mut size = 32u32;
    // SAFETY: 32 バイトの受け取り先を渡している
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"),
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(bytes.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
    }
    .is_ok();
    if !ok || size < 28 {
        // 既定の青
        return [
            0x99EBFF, 0x60CDFF, 0x0093F9, 0x0078D4, 0x005EB7, 0x003D92, 0x001968,
        ];
    }
    let mut result = [0u32; 7];
    for (i, item) in result.iter_mut().enumerate() {
        let c = &bytes[i * 4..i * 4 + 3];
        *item = (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
    }
    result
}

/// 右クリックメニュー（Win32）の明暗を合わせる（1 = Windows に従う、2 = ダーク、3 = ライト）。
/// uxtheme の名前の無い関数（序数 135 と 136）なので、無い Windows では何もしない。
pub fn set_menu_theme(theme: AppTheme) {
    let mode = match theme {
        AppTheme::Dark => 2,
        AppTheme::Light => 3,
        AppTheme::System => 1,
    };
    // SAFETY: 関数の形は Windows 10 1903 以降の uxtheme と同じ
    unsafe {
        let Ok(module) = LoadLibraryW(w!("uxtheme.dll")) else {
            return;
        };
        if let Some(set) = GetProcAddress(module, PCSTR(135 as *const u8)) {
            let set: extern "system" fn(i32) -> i32 = std::mem::transmute(set);
            set(mode);
        }
        if let Some(flush) = GetProcAddress(module, PCSTR(136 as *const u8)) {
            let flush: extern "system" fn() = std::mem::transmute(flush);
            flush();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaskbarEdge {
    Left,
    Top,
    Right,
    Bottom,
}

pub fn taskbar_edge() -> TaskbarEdge {
    let mut data = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    // SAFETY: cbSize を入れた構造体を渡している
    if unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut data) } == 0 {
        return TaskbarEdge::Bottom;
    }
    match data.uEdge {
        0 => TaskbarEdge::Left,
        1 => TaskbarEdge::Top,
        2 => TaskbarEdge::Right,
        _ => TaskbarEdge::Bottom,
    }
}

/// 指定した点があるモニターの作業領域（タスクバーを除いた範囲）と拡大率。
pub fn monitor_at(point: POINT) -> (RECT, f32) {
    // SAFETY: 受け取り先は手元の変数
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dx, mut dy) = (96u32, 96u32);
        let scale = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() {
            dx as f32 / 96.0
        } else {
            1.0
        };
        (info.rcWork, scale)
    }
}

pub fn small_icon_size() -> i32 {
    // SAFETY: 値を返すだけ
    unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) }
}

pub fn open_uri(uri: &str) {
    // SAFETY: 文字列は呼び出しの間生きている
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(uri),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

pub fn exe_path() -> String {
    let mut buffer = vec![0u16; 1024];
    // SAFETY: バッファの長さを渡している
    let len = unsafe { GetModuleFileNameW(None, &mut buffer) } as usize;
    String::from_utf16_lossy(&buffer[..len])
}

/// Windows のサインイン時に自動で起動する設定（HKCU の Run キー。C# 版と同じ名前）。
pub mod startup {
    use super::*;

    const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const NAME: PCWSTR = w!("SoundDeck");

    pub fn set(enabled: bool) -> windows::core::Result<()> {
        let mut key = HKEY::default();
        // SAFETY: 開いたキーは最後に閉じる
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                RUN,
                None,
                None,
                Default::default(),
                KEY_SET_VALUE | KEY_READ,
                None,
                &mut key,
                None,
            )
            .ok()?;
            let result = if enabled {
                let value = to_wide(&format!("\"{}\"", exe_path()));
                let bytes =
                    std::slice::from_raw_parts(value.as_ptr() as *const u8, value.len() * 2);
                RegSetValueExW(key, NAME, None, REG_SZ, Some(bytes)).ok()
            } else {
                let r = RegDeleteValueW(key, NAME);
                if r.0 == 2 { Ok(()) } else { r.ok() } // 2 = 値が無い
            };
            let _ = RegCloseKey(key);
            result
        }
    }

    #[allow(dead_code)]
    pub fn is_enabled() -> bool {
        let mut key = HKEY::default();
        // SAFETY: 開いたキーは最後に閉じる
        unsafe {
            if RegOpenKeyExW(HKEY_CURRENT_USER, RUN, None, KEY_READ, &mut key).is_err() {
                return false;
            }
            let mut kind = REG_VALUE_TYPE::default();
            let exists = windows::Win32::System::Registry::RegQueryValueExW(
                key,
                NAME,
                None,
                Some(&mut kind),
                None,
                None,
            )
            .is_ok();
            let _ = RegCloseKey(key);
            exists && kind != REG_DWORD
        }
    }
}

/// 確認用（--preview-*）の点を「x,y」から読む。
pub fn parse_point(text: &str) -> Option<POINT> {
    let mut parts = text.split(',');
    let x = parts.next()?.trim().parse().ok()?;
    let y = parts.next()?.trim().parse().ok()?;
    Some(POINT { x, y })
}

/// モニター 1 台の情報（ウィジェットを出すモニターの選択に使う）。
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorEntry {
    /// 「\.\DISPLAY1」のような名前。設定にはこれを保存する。
    pub device: String,
    pub label: String,
    pub primary: bool,
}

fn monitor_info(monitor: windows::Win32::Graphics::Gdi::HMONITOR) -> Option<(String, RECT, bool)> {
    use windows::Win32::Graphics::Gdi::MONITORINFOEXW;
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: cbSize を入れた構造体を渡している
    if !unsafe { GetMonitorInfoW(monitor, &mut info as *mut _ as *mut MONITORINFO) }.as_bool() {
        return None;
    }
    let len = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    let device = String::from_utf16_lossy(&info.szDevice[..len]);
    // MONITORINFOF_PRIMARY = 1
    Some((
        device,
        info.monitorInfo.rcMonitor,
        info.monitorInfo.dwFlags & 1 != 0,
    ))
}

/// ウィンドウがあるモニターの名前と、メインかどうか。
pub fn monitor_of(hwnd: windows::Win32::Foundation::HWND) -> (String, bool) {
    use windows::Win32::Graphics::Gdi::MonitorFromWindow;
    // SAFETY: 値を返すだけ
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    monitor_info(monitor)
        .map(|(d, _, p)| (d, p))
        .unwrap_or_default()
}

/// つながっているモニターの一覧（番号順）。名前は「ディスプレイ N (メイン)」や「ディスプレイ N (右)」。
pub fn monitors() -> Vec<MonitorEntry> {
    use windows::Win32::Foundation::{LPARAM, TRUE};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
    use windows::core::BOOL;

    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        // SAFETY: lparam は monitors() の Vec
        let list = unsafe { &mut *(lparam.0 as *mut Vec<(String, RECT, bool)>) };
        if let Some(info) = monitor_info(monitor) {
            list.push(info);
        }
        TRUE
    }

    let mut found: Vec<(String, RECT, bool)> = Vec::new();
    // SAFETY: コールバックの間だけ found を渡す
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut found as *mut _ as isize),
        )
    };
    let number = |device: &str| -> u32 {
        let digits: String = device
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        digits.parse().unwrap_or(u32::MAX)
    };
    found.sort_by_key(|(d, _, _)| number(d));
    let center = |r: &RECT| {
        (
            (r.left + r.right) as f32 / 2.0,
            (r.top + r.bottom) as f32 / 2.0,
        )
    };
    let primary_center = found
        .iter()
        .find(|(_, _, p)| *p)
        .map(|(_, r, _)| center(r))
        .unwrap_or((0.0, 0.0));
    found
        .into_iter()
        .map(|(device, rect, primary)| {
            let n = number(&device);
            let n_text = if n == u32::MAX {
                device.clone()
            } else {
                n.to_string()
            };
            let place = if primary {
                "メイン"
            } else {
                let (cx, cy) = center(&rect);
                let (dx, dy) = (cx - primary_center.0, cy - primary_center.1);
                if dy.abs() >= dx.abs() {
                    if dy < 0.0 { "上" } else { "下" }
                } else if dx < 0.0 {
                    "左"
                } else {
                    "右"
                }
            };
            MonitorEntry {
                label: format!("ディスプレイ {n_text} ({place})"),
                device,
                primary,
            }
        })
        .collect()
}
