//! プロセスの情報（実行ファイルのパス・名前・表示名・アイコン）。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use windows::Win32::Foundation::{CloseHandle, GetLastError, WAIT_TIMEOUT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, HGDIOBJ,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows::Win32::UI::Shell::SHLoadIndirectString;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, HICON, ICONINFO, PrivateExtractIconsW,
};
use windows::core::{HSTRING, PWSTR};

/// 実行ファイルのフルパス。管理者権限のプロセスなどで取れなければ None。
pub fn executable_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    // SAFETY: 開いたハンドルは閉じる
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 1024];
        let mut size = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        ok.then(|| String::from_utf16_lossy(&buffer[..size as usize]))
    }
}

/// プロセスがまだ動いているか。調べられないときは動いているとみなす。
pub fn is_alive(pid: u32) -> bool {
    if pid == 0 {
        return true;
    }
    // SAFETY: 開いたハンドルは閉じる
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(handle) => {
                let alive = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
                let _ = CloseHandle(handle);
                alive
            }
            // 権限不足なら存在はしている。存在しなければ ERROR_INVALID_PARAMETER(87)
            Err(_) => GetLastError().0 != 87,
        }
    }
}

/// プロセス名（拡張子なし）。見つからなければ「PID n」。
pub fn process_name(pid: u32) -> String {
    // SAFETY: スナップショットのハンドルは閉じる
    unsafe {
        if let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entry = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut ok = Process32FirstW(snapshot, &mut entry).is_ok();
            while ok {
                if entry.th32ProcessID == pid {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    let _ = CloseHandle(snapshot);
                    return strip_exe(&name).to_string();
                }
                ok = Process32NextW(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
        }
    }
    format!("PID {pid}")
}

fn strip_exe(name: &str) -> &str {
    if name.len() > 4 && name[name.len() - 4..].eq_ignore_ascii_case(".exe") {
        &name[..name.len() - 4]
    } else {
        name
    }
}

/// 「@%SystemRoot%\...,-123」のような間接文字列を読める文字にする。
pub fn resolve_indirect(text: &str) -> String {
    if !text.starts_with('@') {
        return text.to_string();
    }
    let mut buffer = [0u16; 512];
    // SAFETY: バッファの長さを渡している
    match unsafe { SHLoadIndirectString(&HSTRING::from(text), &mut buffer, None) } {
        Ok(()) => {
            let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
            String::from_utf16_lossy(&buffer[..len])
        }
        Err(_) => text.to_string(),
    }
}

/// 実行ファイルの説明（FileDescription）、なければ製品名、なければファイル名。
pub fn display_name(path: &str) -> String {
    let stem = path
        .rsplit(['\\', '/'])
        .next()
        .map(strip_exe)
        .unwrap_or(path)
        .to_string();
    version_string(path, "FileDescription")
        .or_else(|| version_string(path, "ProductName"))
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
        .unwrap_or(stem)
}

fn version_string(path: &str, key: &str) -> Option<String> {
    let path = HSTRING::from(path);
    // SAFETY: 受け取ったバッファの中だけを読む
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr() as *mut _).ok()?;
        // 言語とコードページの組（最初のもの）。無ければ英語(米国)・Unicode を試す
        let mut translations = Vec::new();
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(
            data.as_ptr() as *const _,
            &HSTRING::from("\\VarFileInfo\\Translation"),
            &mut ptr,
            &mut len,
        )
        .as_bool()
            && len >= 4
        {
            let pairs = std::slice::from_raw_parts(ptr as *const u16, (len / 2) as usize);
            for pair in pairs.chunks(2) {
                if pair.len() == 2 {
                    translations.push((pair[0], pair[1]));
                }
            }
        }
        translations.push((0x0409, 0x04B0));
        for (lang, cp) in translations {
            let sub = format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\{key}");
            let mut value = std::ptr::null_mut();
            let mut chars = 0u32;
            if VerQueryValueW(
                data.as_ptr() as *const _,
                &HSTRING::from(sub),
                &mut value,
                &mut chars,
            )
            .as_bool()
                && chars > 0
            {
                let text = std::slice::from_raw_parts(value as *const u16, chars as usize);
                let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
                let s = String::from_utf16_lossy(&text[..end]);
                if !s.trim().is_empty() {
                    return Some(s);
                }
            }
        }
        None
    }
}

/// アイコンの画素（上から下へ、BGRA、乗算済みアルファ）。
pub struct IconPixels {
    pub size: u32,
    pub bgra: Vec<u8>,
}

pub const ICON_SIZE: i32 = 32;

thread_local! {
    static ICONS: RefCell<HashMap<String, Option<Rc<IconPixels>>>> = RefCell::new(HashMap::new());
}

/// 実行ファイルのアイコン（32×32）。読んだものは覚えておく。
pub fn icon(path: &str) -> Option<Rc<IconPixels>> {
    let key = path.to_lowercase();
    if let Some(found) = ICONS.with(|c| c.borrow().get(&key).cloned()) {
        return found;
    }
    let pixels = load_icon(path).map(Rc::new);
    ICONS.with(|c| c.borrow_mut().insert(key, pixels.clone()));
    pixels
}

fn load_icon(path: &str) -> Option<IconPixels> {
    let mut name = [0u16; 260];
    crate::win::copy_to_wide(&mut name, path);
    let mut icons = [HICON::default()];
    // SAFETY: 取り出したアイコンは最後に破棄する
    unsafe {
        let count = PrivateExtractIconsW(&name, 0, ICON_SIZE, ICON_SIZE, Some(&mut icons), None, 0);
        if count == 0 || count == u32::MAX || icons[0].is_invalid() {
            return None;
        }
        let pixels = icon_to_pixels(icons[0]);
        let _ = DestroyIcon(icons[0]);
        pixels
    }
}

/// HICON を BGRA の画素にする。アルファの無い古いアイコンはマスクから透明を作る。
unsafe fn icon_to_pixels(icon: HICON) -> Option<IconPixels> {
    // SAFETY: GetIconInfo で作られたビットマップは最後に破棄する
    unsafe {
        let mut info = ICONINFO::default();
        GetIconInfo(icon, &mut info).ok()?;
        let size = ICON_SIZE as u32;
        let dc = CreateCompatibleDC(None);
        let read = |bitmap: windows::Win32::Graphics::Gdi::HBITMAP| -> Option<Vec<u8>> {
            if bitmap.is_invalid() {
                return None;
            }
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: ICON_SIZE,
                    biHeight: -ICON_SIZE,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buffer = vec![0u8; (size * size * 4) as usize];
            let lines = GetDIBits(
                dc,
                bitmap,
                0,
                size,
                Some(buffer.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            (lines > 0).then_some(buffer)
        };
        let color = read(info.hbmColor);
        let mask = read(info.hbmMask);
        let _ = DeleteDC(dc);
        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
        }
        if !info.hbmMask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
        }
        let mut bgra = color?;
        let has_alpha = bgra.chunks(4).any(|p| p[3] != 0);
        if !has_alpha {
            // マスクが白（1）の所が透明
            for (i, p) in bgra.chunks_mut(4).enumerate() {
                let transparent = mask.as_ref().is_some_and(|m| m[i * 4] != 0);
                p[3] = if transparent { 0 } else { 255 };
            }
        }
        // Direct2D は乗算済みアルファで受け取る
        for p in bgra.chunks_mut(4) {
            let a = p[3] as u32;
            if a < 255 {
                p[0] = ((p[0] as u32 * a + 127) / 255) as u8;
                p[1] = ((p[1] as u32 * a + 127) / 255) as u8;
                p[2] = ((p[2] as u32 * a + 127) / 255) as u8;
            }
        }
        Some(IconPixels { size, bgra })
    }
}
