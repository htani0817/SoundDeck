//! タスクバーに重ねて「アイコン + 音量」を出すウィジェット。
//!
//! 通知領域のアイコンはメインモニターにしか出せないので、タスクバーのウィンドウ（Shell_TrayWnd /
//! Shell_SecondaryTrayWnd）の子ウィンドウとして自分で描き、通知領域（サブモニターでは時計）のすぐ左に置く。
//! エクスプローラーのウィンドウの子にすると入力の処理がエクスプローラーとつながるので、アプリとは別の専用スレッドで動かし、
//! そのスレッドでは待ちの長い処理をしない（アプリへは app::post で知らせるだけ）。
//! 置き場所の計算（UI オートメーションでエクスプローラーに問い合わせる）はさらに別のスレッドで 2 秒ごとに行う。

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER,
    BLENDFUNCTION, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    DeleteDC, DeleteObject, DrawTextW, FF_DONTCARE, FW_NORMAL, GdiFlush, GetTextExtentPoint32W,
    HFONT, MONITOR_DEFAULTTONEAREST, MonitorFromWindow, OUT_DEFAULT_PRECIS, ScreenToClient,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumChildWindows,
    FindWindowExW, GetClassNameW, GetMessageW, GetParent, GetWindowRect, HWND_MESSAGE, HWND_TOP,
    IDC_ARROW, IsWindow, IsWindowVisible, LoadCursorW, MA_NOACTIVATE, MSG, PostMessageW,
    PostQuitMessage, RegisterClassExW, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos,
    TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WINDOW_EX_STYLE, WM_APP, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_RBUTTONUP, WNDCLASSEXW,
    WS_CHILD, WS_CLIPSIBLINGS, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, GUID, IUnknown, Interface, PCWSTR, w};

use crate::core::settings::WidgetMonitorMode;

const WM_APPLY_LAYOUT: u32 = WM_APP + 10;
const WM_RENDER: u32 = WM_APP + 11;
const WM_STOP: u32 = WM_APP + 12;
const WM_MOUSELEAVE: u32 = 0x02A3;
const LAYOUT_INTERVAL: Duration = Duration::from_millis(2000);

const WIDGET_CLASS: PCWSTR = w!("SoundDeck.TaskbarWidget");
const CONTROL_CLASS: PCWSTR = w!("SoundDeck.TaskbarWidgetControl");

/// 置き場所を探すときに避けなくてよい、タスクバー自身の部品。
const TASKBAR_CLASSES: &[&str] = &[
    "Windows.UI.Composition.DesktopWindowContentBridge",
    "Windows.UI.Input.InputSite.WindowClass",
    "Windows.UI.Core.CoreWindow",
    "Start",
    "TrayDummySearchControl",
    "TrayNotifyWnd",
    "ReBarWindow32",
    "MSTaskSwWClass",
    "MSTaskListWClass",
    "WorkerW",
    "SoundDeck.TaskbarWidget",
];

/// 描く中身。
#[derive(Clone, PartialEq, Debug)]
pub struct WidgetState {
    pub glyph: char,
    pub text: String,
    pub muted: bool,
    pub light_taskbar: bool,
}

/// ウィジェットで起きたこと（ウィジェットのスレッドから呼ばれる）。
#[derive(Clone, Copy, Debug)]
pub enum WidgetEvent {
    Clicked,
    MiddleClicked,
    ContextMenu(POINT),
    /// 置いたウィジェットの数が変わった。
    PlacementChanged(usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Placement {
    taskbar: isize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    scale: f32,
    screen: RECT,
}

struct Inner {
    enabled: bool,
    mode: WidgetMonitorMode,
    device: Option<String>,
    state: WidgetState,
    pending: Option<Vec<Placement>>,
    rects: Vec<RECT>,
    reported: Option<usize>,
    stopping: bool,
    wake: bool,
    control: isize,
}

struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
    events: fn(WidgetEvent),
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

pub struct WidgetHost {
    shared: Arc<Shared>,
    widget_thread: Option<JoinHandle<()>>,
    layout_thread: Option<JoinHandle<()>>,
}

impl WidgetHost {
    /// 作る（1 プロセスに 1 つだけ）。events はウィジェットのスレッドから呼ばれる。
    pub fn new(events: fn(WidgetEvent)) -> Option<WidgetHost> {
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                enabled: false,
                mode: WidgetMonitorMode::All,
                device: None,
                state: WidgetState {
                    glyph: crate::ui::glyph::VOLUME,
                    text: String::new(),
                    muted: false,
                    light_taskbar: false,
                },
                pending: None,
                rects: Vec::new(),
                reported: None,
                stopping: false,
                wake: false,
                control: 0,
            }),
            wake: Condvar::new(),
            events,
        });
        SHARED.set(shared.clone()).ok()?;
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let widget_thread = std::thread::Builder::new()
            .name("SoundDeck.TaskbarWidget".into())
            .stack_size(256 * 1024)
            .spawn(move || run_widget_thread(ready_tx))
            .ok()?;
        let _ = ready_rx.recv_timeout(Duration::from_secs(5));
        let layout_shared = shared.clone();
        let layout_thread = std::thread::Builder::new()
            .name("SoundDeck.TaskbarWidgetLayout".into())
            .spawn(move || run_layout_thread(layout_shared))
            .ok();
        Some(WidgetHost {
            shared,
            widget_thread: Some(widget_thread),
            layout_thread,
        })
    }

    pub fn configure(&self, enabled: bool, mode: WidgetMonitorMode, device: Option<String>) {
        if let Ok(mut inner) = self.shared.inner.lock() {
            inner.enabled = enabled;
            inner.mode = mode;
            inner.device = device;
        }
        self.refresh();
    }

    pub fn update(&self, state: WidgetState) {
        let control = {
            let Ok(mut inner) = self.shared.inner.lock() else {
                return;
            };
            if inner.state == state {
                return;
            }
            inner.state = state;
            inner.control
        };
        post(control, WM_RENDER);
    }

    /// 置き場所をすぐ計算し直す。
    pub fn refresh(&self) {
        if let Ok(mut inner) = self.shared.inner.lock() {
            inner.wake = true;
        }
        self.shared.wake.notify_all();
    }

    /// 置いたウィジェットの位置（画面座標）。トレイのホイールの当たり判定に使う。
    pub fn rects(&self) -> Vec<RECT> {
        self.shared
            .inner
            .lock()
            .map(|i| i.rects.clone())
            .unwrap_or_default()
    }
}

impl Drop for WidgetHost {
    fn drop(&mut self) {
        let control = if let Ok(mut inner) = self.shared.inner.lock() {
            inner.stopping = true;
            inner.wake = true;
            inner.control
        } else {
            0
        };
        self.shared.wake.notify_all();
        if let Some(t) = self.layout_thread.take() {
            let _ = t.join();
        }
        post(control, WM_STOP);
        if let Some(t) = self.widget_thread.take() {
            let _ = t.join();
        }
    }
}

fn post(control: isize, msg: u32) {
    if control != 0 {
        // SAFETY: ウィジェットのスレッドの制御用ウィンドウへ知らせるだけ
        let _ = unsafe { PostMessageW(Some(HWND(control as *mut _)), msg, WPARAM(0), LPARAM(0)) };
    }
}

// ---- ウィジェットのスレッド ----

struct Widget {
    hwnd: HWND,
    taskbar: isize,
    placement: Option<Placement>,
    hover: bool,
    pressed: bool,
}

thread_local! {
    static WIDGETS: RefCell<Vec<Widget>> = const { RefCell::new(Vec::new()) };
    static CONTROL: RefCell<HWND> = RefCell::new(HWND::default());
}

fn run_widget_thread(ready: std::sync::mpsc::SyncSender<()>) {
    // SAFETY: このスレッドのウィンドウとメッセージループ
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        for (name, cursor) in [
            (WIDGET_CLASS, LoadCursorW(None, IDC_ARROW).ok()),
            (CONTROL_CLASS, None),
        ] {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(widget_proc),
                hInstance: instance.into(),
                hCursor: cursor.unwrap_or_default(),
                lpszClassName: name,
                ..Default::default()
            };
            RegisterClassExW(&class);
        }
        let control = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CONTROL_CLASS,
            None,
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )
        .unwrap_or_default();
        CONTROL.with(|c| *c.borrow_mut() = control);
        if let Some(shared) = SHARED.get()
            && let Ok(mut inner) = shared.inner.lock()
        {
            inner.control = control.0 as isize;
        }
        let _ = ready.send(());
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn emit(event: WidgetEvent) {
    if let Some(shared) = SHARED.get() {
        (shared.events)(event);
    }
}

unsafe extern "system" fn widget_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let control = CONTROL.with(|c| *c.borrow());
    if hwnd == control && !control.0.is_null() {
        match msg {
            WM_APPLY_LAYOUT => {
                apply_layout();
                return LRESULT(0);
            }
            WM_RENDER => {
                WIDGETS.with(|w| {
                    for widget in w.borrow().iter() {
                        render(widget);
                    }
                });
                return LRESULT(0);
            }
            WM_STOP => {
                WIDGETS.with(|w| {
                    for widget in w.borrow_mut().drain(..) {
                        // SAFETY: このスレッドで作ったウィンドウ
                        let _ = unsafe { DestroyWindow(widget.hwnd) };
                    }
                });
                // SAFETY: このスレッドのウィンドウとループ
                unsafe {
                    let _ = DestroyWindow(control);
                    PostQuitMessage(0);
                }
                return LRESULT(0);
            }
            _ => {}
        }
    } else if let Some(result) = widget_message(hwnd, msg) {
        return result;
    }
    // SAFETY: 既定の処理
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn widget_message(hwnd: HWND, msg: u32) -> Option<LRESULT> {
    WIDGETS.with(|w| {
        // 並べ直しの途中（CreateWindowExW や SetWindowPos の中）に届くメッセージは、
        // 一覧を借りたままなので既定の処理に回す（作成・移動の知らせだけで、ここで扱うものは来ない）
        let mut widgets = w.try_borrow_mut().ok()?;
        let widget = widgets.iter_mut().find(|x| x.hwnd == hwnd)?;
        match msg {
            // タスクバーを前面（アクティブ）にしない。フライアウトが開いたままクリックを受けられる
            WM_MOUSEACTIVATE => Some(LRESULT(MA_NOACTIVATE as isize)),
            WM_MOUSEMOVE => {
                if !widget.hover {
                    widget.hover = true;
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    // SAFETY: cbSize を入れた構造体
                    let _ = unsafe { TrackMouseEvent(&mut track) };
                    render(widget);
                }
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                widget.hover = false;
                widget.pressed = false;
                render(widget);
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                widget.pressed = true;
                render(widget);
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                if widget.pressed {
                    widget.pressed = false;
                    render(widget);
                    emit(WidgetEvent::Clicked);
                }
                Some(LRESULT(0))
            }
            WM_MBUTTONUP => {
                emit(WidgetEvent::MiddleClicked);
                Some(LRESULT(0))
            }
            WM_RBUTTONUP => {
                // 既定の処理に回すとタスクバーのメニューが出るので、ここで止める
                emit(WidgetEvent::ContextMenu(super::cursor_pos()));
                Some(LRESULT(0))
            }
            _ => None,
        }
    })
}

fn apply_layout() {
    let Some(shared) = SHARED.get() else { return };
    let placements = {
        let Ok(mut inner) = shared.inner.lock() else {
            return;
        };
        if inner.stopping {
            return;
        }
        inner.pending.take()
    };
    let Some(placements) = placements else { return };
    let mut shown = Vec::new();
    WIDGETS.with(|w| {
        let mut widgets = w.borrow_mut();
        // 置かなくなったタスクバー、エクスプローラーの再起動などで消えたものを片付ける
        widgets.retain(|widget| {
            // SAFETY: 値を返すだけ
            let keep = unsafe {
                IsWindow(Some(widget.hwnd)).as_bool()
                    && IsWindow(Some(HWND(widget.taskbar as *mut _))).as_bool()
            } && placements.iter().any(|p| p.taskbar == widget.taskbar);
            if !keep {
                // SAFETY: このスレッドで作ったウィンドウ
                let _ = unsafe { DestroyWindow(widget.hwnd) };
            }
            keep
        });
        for placement in &placements {
            let index = match widgets.iter().position(|w| w.taskbar == placement.taskbar) {
                Some(i) => i,
                None => {
                    // SAFETY: タスクバーの子として作る
                    let created = unsafe {
                        CreateWindowExW(
                            WS_EX_LAYERED | WS_EX_TOOLWINDOW,
                            WIDGET_CLASS,
                            w!("SoundDeck"),
                            WS_CHILD | WS_CLIPSIBLINGS,
                            placement.x,
                            placement.y,
                            placement.width,
                            placement.height,
                            Some(HWND(placement.taskbar as *mut _)),
                            None,
                            GetModuleHandleW(None).ok().map(|m| m.into()),
                            None,
                        )
                    };
                    let Ok(hwnd) = created else { continue };
                    widgets.push(Widget {
                        hwnd,
                        taskbar: placement.taskbar,
                        placement: None,
                        hover: false,
                        pressed: false,
                    });
                    widgets.len() - 1
                }
            };
            let widget = &mut widgets[index];
            let resized = widget.placement.is_none_or(|old| {
                old.width != placement.width
                    || old.height != placement.height
                    || old.scale != placement.scale
            });
            widget.placement = Some(*placement);
            // タスクバーの中身（XAML）より手前に出す
            // SAFETY: このスレッドで作ったウィンドウ
            unsafe {
                let _ = SetWindowPos(
                    widget.hwnd,
                    Some(HWND_TOP),
                    placement.x,
                    placement.y,
                    placement.width,
                    placement.height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            if resized {
                render(widget);
            }
            shown.push(placement.screen);
        }
    });
    let changed = {
        let Ok(mut inner) = shared.inner.lock() else {
            return;
        };
        inner.rects = shown.clone();
        let changed = inner.reported != Some(shown.len());
        inner.reported = Some(shown.len());
        changed
    };
    if changed {
        emit(WidgetEvent::PlacementChanged(shown.len()));
    }
}

// ---- 描画 ----

const PADDING: f32 = 8.0;
const ICON: f32 = 16.0;
const GAP: f32 = 6.0;
const TEXT: f32 = 12.0;

fn px(dip: f32, scale: f32) -> i32 {
    (dip * scale).round() as i32
}

fn create_font(size: i32, face: PCWSTR) -> HFONT {
    // SAFETY: 呼び出し側で破棄する
    unsafe {
        CreateFontW(
            -size,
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
            ANTIALIASED_QUALITY,
            FF_DONTCARE.0 as u32,
            face,
        )
    }
}

fn icon_face() -> PCWSTR {
    if super::icon::font_exists() {
        w!("Segoe Fluent Icons")
    } else {
        w!("Segoe MDL2 Assets")
    }
}

/// 拡大率に合わせた幅（物理ピクセル）。幅は「100%」が入る大きさで固定する（音量で幅が変わってガタつかないように）。
fn measure_width(scale: f32) -> i32 {
    // SAFETY: 作った GDI の資源はこの中で片付ける
    let text_w = unsafe {
        let hdc = CreateCompatibleDC(None);
        let font = create_font(px(TEXT, scale), w!("Segoe UI"));
        let old = SelectObject(hdc, font.into());
        let text: Vec<u16> = "100%".encode_utf16().collect();
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &text, &mut size);
        SelectObject(hdc, old);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(hdc);
        size.cx
    };
    px(PADDING, scale) + px(ICON, scale) + px(GAP, scale) + text_w + px(PADDING, scale)
}

/// 角丸の四角の中にどれだけ入っているか（0〜1、縁はなめらかにする）。
fn rounded_coverage(
    x: i32,
    y: i32,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    radius: f32,
) -> f32 {
    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
    if px < left as f32 || px > right as f32 || py < top as f32 || py > bottom as f32 {
        return 0.0;
    }
    let cx = px.clamp(left as f32 + radius, right as f32 - radius);
    let cy = py.clamp(top as f32 + radius, bottom as f32 - radius);
    let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
    (radius - d + 0.5).clamp(0.0, 1.0)
}

/// タスクバーの背景が透けるよう、不透明度つきの画像を UpdateLayeredWindow で渡す。
/// 文字は GDI で描き、明るさを不透明度として使う（アイコンは赤、文字は緑で描いて、あとで分ける）。
fn render(widget: &Widget) {
    let Some(placement) = widget.placement else {
        return;
    };
    let state = match SHARED
        .get()
        .and_then(|s| s.inner.lock().ok().map(|i| i.state.clone()))
    {
        Some(s) => s,
        None => return,
    };
    let (width, height, scale) = (placement.width, placement.height, placement.scale);
    if width <= 0 || height <= 0 {
        return;
    }
    // SAFETY: 作った GDI の資源はこの中で片付ける
    unsafe {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let hdc = CreateCompatibleDC(None);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(hdc);
            return;
        };
        let old_bitmap = SelectObject(hdc, dib.into());
        SetBkMode(hdc, TRANSPARENT);
        let padding = px(PADDING, scale);
        let icon_size = px(ICON, scale);
        let icon_font = create_font(icon_size, icon_face());
        let old_font = SelectObject(hdc, icon_font.into());
        SetTextColor(hdc, COLORREF(0x0000_00FF));
        let mut icon_rect = RECT {
            left: padding,
            top: 0,
            right: padding + icon_size,
            bottom: height,
        };
        let mut glyph: Vec<u16> = state.glyph.to_string().encode_utf16().collect();
        DrawTextW(
            hdc,
            &mut glyph,
            &mut icon_rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        let text_font = create_font(px(TEXT, scale), w!("Segoe UI"));
        SelectObject(hdc, text_font.into());
        SetTextColor(hdc, COLORREF(0x0000_FF00));
        let mut text_rect = RECT {
            left: padding + icon_size + px(GAP, scale),
            top: 0,
            right: width,
            bottom: height,
        };
        let mut text: Vec<u16> = state.text.encode_utf16().collect();
        if !text.is_empty() {
            DrawTextW(
                hdc,
                &mut text,
                &mut text_rect,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        let _ = GdiFlush();
        SelectObject(hdc, old_font);
        let _ = DeleteObject(icon_font.into());
        let _ = DeleteObject(text_font.into());

        // 前景の色と、マウスを乗せたときの背景（タスクバーのボタンと同じ角丸）
        let foreground: u32 = if state.light_taskbar {
            0x1A1A1A
        } else {
            0xFFFFFF
        };
        let text_opacity = if state.muted { 0.5 } else { 1.0 };
        let hover_alpha: f32 = match (widget.hover, widget.pressed, state.light_taskbar) {
            (_, true, true) => 0.5,
            (true, _, true) => 0.7,
            (_, true, false) => 0.04,
            (true, _, false) => 0.08,
            _ => 0.0,
        };
        let inset_x = px(2.0, scale);
        let inset_y = px(4.0, scale);
        let radius = 4.0 * scale;
        let ch = |c: u32, shift: u32| ((c >> shift) & 0xFF) as f32;
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let p = pixels[(y * width + x) as usize];
                // 画素は 0xAARRGGBB。赤がアイコン、緑が文字
                let icon = ((p >> 16) & 0xFF) as f32 / 255.0;
                let text = ((p >> 8) & 0xFF) as f32 / 255.0 * text_opacity;
                let fg = (icon + text).min(1.0);
                // 何も無いところも不透明度 1/255 にしておかないと、クリックが下へ抜けてしまう
                let mut bg = if hover_alpha > 0.0 {
                    hover_alpha
                        * rounded_coverage(
                            x,
                            y,
                            inset_x,
                            inset_y,
                            width - inset_x,
                            height - inset_y,
                            radius,
                        )
                } else {
                    0.0
                };
                bg = bg.max(1.0 / 255.0);
                let alpha = fg + bg * (1.0 - fg);
                let mix = |shift: u32| {
                    (ch(foreground, shift) * fg + 255.0 * bg * (1.0 - fg)).round() as u32
                };
                pixels[(y * width + x) as usize] = (((alpha * 255.0).round() as u32) << 24)
                    | (mix(16) << 16)
                    | (mix(8) << 8)
                    | mix(0);
            }
        }
        let size = SIZE {
            cx: width,
            cy: height,
        };
        let source = POINT::default();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            widget.hwnd,
            None,
            None,
            Some(&size),
            Some(hdc),
            Some(&source),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(hdc, old_bitmap);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(hdc);
    }
}

// ---- 置き場所を計算するスレッド ----

fn run_layout_thread(shared: Arc<Shared>) {
    // UI オートメーションは MTA で使う（エクスプローラーへの問い合わせ中にウィジェットのスレッドを止めないため）
    // SAFETY: このスレッドの COM の初期化と後始末
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    {
        let mut locator: Option<TrayLocator> = None;
        loop {
            let (enabled, mode, device, control) = {
                let Ok(inner) = shared.inner.lock() else {
                    break;
                };
                if inner.stopping {
                    break;
                }
                (
                    inner.enabled,
                    inner.mode,
                    inner.device.clone(),
                    inner.control,
                )
            };
            let mut placements = Vec::new();
            if enabled {
                let locator = locator.get_or_insert_with(TrayLocator::new);
                for taskbar in find_taskbars() {
                    let (monitor_device, primary) = super::monitor_of(taskbar);
                    let wanted = match mode {
                        WidgetMonitorMode::Primary => primary,
                        WidgetMonitorMode::Specific => device
                            .as_deref()
                            .is_some_and(|d| d.eq_ignore_ascii_case(&monitor_device)),
                        WidgetMonitorMode::All => true,
                    };
                    if wanted && let Some(p) = compute_placement(taskbar, locator) {
                        placements.push(p);
                    }
                }
            }
            if let Ok(mut inner) = shared.inner.lock() {
                inner.pending = Some(placements);
            }
            post(control, WM_APPLY_LAYOUT);
            let Ok(guard) = shared.inner.lock() else {
                break;
            };
            let Ok((mut guard, _)) = shared
                .wake
                .wait_timeout_while(guard, LAYOUT_INTERVAL, |i| !i.wake && !i.stopping)
            else {
                break;
            };
            guard.wake = false;
        }
    }
    if initialized {
        // SAFETY: CoInitializeEx と対
        unsafe { CoUninitialize() };
    }
}

fn find_taskbars() -> Vec<HWND> {
    let mut result = Vec::new();
    // SAFETY: ウィンドウを探すだけ
    unsafe {
        if let Ok(primary) = FindWindowExW(None, None, w!("Shell_TrayWnd"), None) {
            result.push(primary);
        }
        let mut after: Option<HWND> = None;
        while let Ok(next) = FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), None) {
            result.push(next);
            after = Some(next);
        }
    }
    result
}

fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: バッファの長さを渡している
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) } as usize;
    String::from_utf16_lossy(&buffer[..len])
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: 受け取り先は手元の変数
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok().map(|_| rect)
}

struct EnumState {
    taskbar: HWND,
    others: Vec<RECT>,
}

unsafe extern "system" fn enum_child(child: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam は compute_placement の EnumState
    let state = unsafe { &mut *(lparam.0 as *mut EnumState) };
    // SAFETY: 値を返すだけ
    let direct = unsafe { GetParent(child) }.is_ok_and(|p| p == state.taskbar);
    // SAFETY: 値を返すだけ
    if direct
        && unsafe { IsWindowVisible(child) }.as_bool()
        && !TASKBAR_CLASSES.contains(&class_name(child).as_str())
        && let Some(rect) = window_rect(child)
        && rect.right > rect.left
    {
        state.others.push(rect);
    }
    true.into()
}

fn compute_placement(taskbar: HWND, locator: &TrayLocator) -> Option<Placement> {
    // SAFETY: ウィンドウの情報を読むだけ
    unsafe {
        if !IsWindowVisible(taskbar).as_bool() {
            return None;
        }
        let bar = window_rect(taskbar)?;
        if bar.right - bar.left <= bar.bottom - bar.top {
            return None; // 縦置きのタスクバーには対応しない
        }
        let monitor = MonitorFromWindow(taskbar, MONITOR_DEFAULTTONEAREST);
        let (mut dx, mut dy) = (96u32, 96u32);
        let scale = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() {
            dx as f32 / 96.0
        } else {
            1.0
        };
        let width = measure_width(scale);
        let gap = px(2.0, scale);
        // 通知領域の左端。メインのタスクバーは TrayNotifyWnd、サブモニターは UI オートメーションで時計を探す
        let mut tray_left = None;
        if let Ok(notify) = FindWindowExW(Some(taskbar), None, w!("TrayNotifyWnd"), None)
            && IsWindowVisible(notify).as_bool()
            && let Some(r) = window_rect(notify)
            && r.right > r.left
        {
            tray_left = Some(r.left);
        }
        if tray_left.is_none() {
            tray_left = locator.find_tray_left(taskbar);
        }
        let mut right = tray_left.unwrap_or(bar.right).min(bar.right) - gap;
        // ほかのアプリがタスクバーに置いたウィジェットがあれば、その左へずらす
        let mut state = EnumState {
            taskbar,
            others: Vec::new(),
        };
        let _ = EnumChildWindows(
            Some(taskbar),
            Some(enum_child),
            LPARAM(&mut state as *mut _ as isize),
        );
        let mut moved = true;
        while moved {
            moved = false;
            for other in &state.others {
                if other.left < right && other.right > right - width {
                    right = other.left - gap;
                    moved = true;
                }
            }
        }
        let left = right - width;
        if left < bar.left {
            return None;
        }
        let mut origin = POINT {
            x: left,
            y: bar.top,
        };
        let _ = ScreenToClient(taskbar, &mut origin);
        Some(Placement {
            taskbar: taskbar.0 as isize,
            x: origin.x,
            y: origin.y,
            width,
            height: bar.bottom - bar.top,
            scale,
            screen: RECT {
                left,
                top: bar.top,
                right,
                bottom: bar.bottom,
            },
        })
    }
}

/// サブモニターのタスクバーにある時計など（通知領域の部品）の左端を、UI オートメーションで調べる。
/// Windows 11 のサブモニターのタスクバーは中身が XAML で、時計の位置を Win32 のウィンドウからは取れないため。
/// 関数表の位置は C# 版と同じ。
struct TrayLocator {
    automation: Option<IUnknown>,
    condition: Option<IUnknown>,
}

const CLSID_CUIAUTOMATION: GUID = GUID::from_u128(0xFF48DBA4_60EF_4201_AA87_54103EEF594E);
const IID_IUIAUTOMATION: GUID = GUID::from_u128(0x30CBE57D_D9D0_452A_AB13_7AC5AC4825EE);
const ELEMENT_FROM_HANDLE: usize = 6;
const CREATE_TRUE_CONDITION: usize = 21;
const FIND_ALL: usize = 6;
const GET_CLASS_NAME: usize = 30;
const GET_BOUNDING_RECT: usize = 43;
const ARRAY_LENGTH: usize = 3;
const ARRAY_ELEMENT: usize = 4;
const TREE_SCOPE_DESCENDANTS: i32 = 0x4;

unsafe fn slot(this: *mut c_void, index: usize) -> usize {
    // SAFETY: 呼び出し側が COM のオブジェクトを渡す
    unsafe { *(*(this as *const *const usize)).add(index) }
}

/// 引数がポインタ 1 つだけのメソッドを呼ぶ。
unsafe fn call1(this: *mut c_void, index: usize, out: *mut c_void) -> i32 {
    // SAFETY: 呼び出し側が関数の形を保証する
    unsafe {
        let f: extern "system" fn(*mut c_void, *mut c_void) -> i32 =
            std::mem::transmute(slot(this, index));
        f(this, out)
    }
}

impl TrayLocator {
    fn new() -> TrayLocator {
        // SAFETY: COM の呼び出し
        unsafe {
            let Ok(unknown) =
                CoCreateInstance::<_, IUnknown>(&CLSID_CUIAUTOMATION, None, CLSCTX_INPROC_SERVER)
            else {
                return TrayLocator {
                    automation: None,
                    condition: None,
                };
            };
            let mut raw = std::ptr::null_mut();
            if unknown.query(&IID_IUIAUTOMATION, &mut raw).is_err() || raw.is_null() {
                return TrayLocator {
                    automation: None,
                    condition: None,
                };
            }
            let automation = IUnknown::from_raw(raw);
            let mut condition: *mut c_void = std::ptr::null_mut();
            let condition = if call1(
                automation.as_raw(),
                CREATE_TRUE_CONDITION,
                &mut condition as *mut _ as *mut c_void,
            ) >= 0
                && !condition.is_null()
            {
                Some(IUnknown::from_raw(condition))
            } else {
                None
            };
            TrayLocator {
                automation: Some(automation),
                condition,
            }
        }
    }

    /// 通知領域の部品（クラス名が SystemTray. で始まるもの）の左端。見つからなければ None。
    fn find_tray_left(&self, taskbar: HWND) -> Option<i32> {
        let (automation, condition) = (self.automation.as_ref()?, self.condition.as_ref()?);
        // SAFETY: 決めた位置の関数を決めた形で呼び、受け取ったものは IUnknown に包んで解放する
        unsafe {
            let from_handle: extern "system" fn(*mut c_void, HWND, *mut *mut c_void) -> i32 =
                std::mem::transmute(slot(automation.as_raw(), ELEMENT_FROM_HANDLE));
            let mut element = std::ptr::null_mut();
            if from_handle(automation.as_raw(), taskbar, &mut element) < 0 || element.is_null() {
                return None;
            }
            let element = IUnknown::from_raw(element);
            let find_all: extern "system" fn(
                *mut c_void,
                i32,
                *mut c_void,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(slot(element.as_raw(), FIND_ALL));
            let mut array = std::ptr::null_mut();
            if find_all(
                element.as_raw(),
                TREE_SCOPE_DESCENDANTS,
                condition.as_raw(),
                &mut array,
            ) < 0
                || array.is_null()
            {
                return None;
            }
            let array = IUnknown::from_raw(array);
            let mut length = 0i32;
            call1(
                array.as_raw(),
                ARRAY_LENGTH,
                &mut length as *mut _ as *mut c_void,
            );
            let get: extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32 =
                std::mem::transmute(slot(array.as_raw(), ARRAY_ELEMENT));
            let mut left: Option<i32> = None;
            for i in 0..length {
                let mut item = std::ptr::null_mut();
                if get(array.as_raw(), i, &mut item) < 0 || item.is_null() {
                    continue;
                }
                let item = IUnknown::from_raw(item);
                let mut bstr: *mut u16 = std::ptr::null_mut();
                if call1(
                    item.as_raw(),
                    GET_CLASS_NAME,
                    &mut bstr as *mut _ as *mut c_void,
                ) < 0
                    || bstr.is_null()
                {
                    continue;
                }
                let name = windows::core::BSTR::from_raw(bstr);
                if !name.to_string().starts_with("SystemTray.") {
                    continue;
                }
                let mut rect = RECT::default();
                if call1(
                    item.as_raw(),
                    GET_BOUNDING_RECT,
                    &mut rect as *mut _ as *mut c_void,
                ) >= 0
                    && rect.right > rect.left
                {
                    left = Some(left.map_or(rect.left, |l| l.min(rect.left)));
                }
            }
            left
        }
    }
}
