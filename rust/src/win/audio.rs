//! Core Audio（MMDevice・エンドポイントの音量・セッション）の薄い包み。
//!
//! Core Audio のオブジェクトはどのスレッドから呼んでもよい（フリースレッド）ので、UI スレッドから直接呼ぶ。
//! ただしセッションの通知の登録は MTA のスレッドで行う必要がある（STA で登録すると通知が届かない）ので、
//! 登録と解除だけは常駐の MTA スレッドに頼む。通知は OS のスレッドから届くので、Notice にして sink へ渡す。

use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel, sync_channel};

use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName, PKEY_DeviceInterface_FriendlyName,
};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
    IAudioMeterInformation,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, AudioSessionDisconnectReason, AudioSessionState,
    AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE, DEVICE_STATE_ACTIVE,
    EDataFlow, ERole, IAudioSessionControl, IAudioSessionControl2, IAudioSessionEvents,
    IAudioSessionEvents_Impl, IAudioSessionManager2, IAudioSessionNotification,
    IAudioSessionNotification_Impl, IMMDevice, IMMDeviceEnumerator, IMMEndpoint,
    IMMNotificationClient, IMMNotificationClient_Impl, ISimpleAudioVolume, MMDeviceEnumerator,
    PKEY_AudioEndpoint_FormFactor, eCapture, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{
    PropVariantClear, PropVariantToStringAlloc, PropVariantToUInt32WithDefault,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ,
};
use windows::core::{BOOL, GUID, HSTRING, Interface, PCWSTR, PWSTR, Ref, implement};

use crate::core::model::Flow;
use crate::win::policy::Role;

/// SoundDeck が音量を変えたときに付ける印。通知が自分の操作の跳ね返りかを見分ける（C# 版と同じ値）。
pub const SELF_CONTEXT: GUID = GUID::from_u128(0x6a1c2f5e_3b7d_4c39_9f0e_5d8b2a4c7e11);

/// OS のスレッドから届く知らせ。
#[derive(Debug, Clone)]
pub enum Notice {
    DeviceActivated(String),
    DeviceDeactivated(String),
    DefaultChanged {
        flow: Flow,
        role: Role,
        id: Option<String>,
    },
    PropertyChanged(String),
    DeviceVolume {
        device_id: String,
        volume: f32,
        muted: bool,
        is_self: bool,
    },
    SessionCreated(String),
    SessionVolume {
        device_id: String,
        instance_id: String,
        volume: f32,
        muted: bool,
        is_self: bool,
    },
    SessionState {
        device_id: String,
        instance_id: String,
        state: SessionState,
    },
    SessionDisconnected {
        device_id: String,
        instance_id: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Inactive,
    Active,
    Expired,
}

fn session_state(state: AudioSessionState) -> SessionState {
    if state == AudioSessionStateActive {
        SessionState::Active
    } else if state == AudioSessionStateExpired {
        SessionState::Expired
    } else {
        SessionState::Inactive
    }
}

static SINK: OnceLock<fn(Notice)> = OnceLock::new();

/// 知らせの受け取り先を決める（最初の 1 回だけ）。
pub fn set_sink(sink: fn(Notice)) {
    let _ = SINK.set(sink);
}

fn notify(notice: Notice) {
    if let Some(sink) = SINK.get() {
        sink(notice);
    }
}

fn native_flow(flow: Flow) -> EDataFlow {
    if flow == Flow::Render {
        eRender
    } else {
        eCapture
    }
}

fn pcwstr_to_string(p: &PCWSTR) -> Option<String> {
    // SAFETY: OS が渡した 0 終わりの文字列
    (!p.is_null()).then(|| unsafe { p.to_string() }.unwrap_or_default())
}

fn take_pwstr(p: PWSTR) -> String {
    // SAFETY: CoTaskMemAlloc で確保された 0 終わりの文字列。読んだら解放する
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

// ---- MTA のスレッド ----

/// COM のポインタをスレッドの間で渡すための包み（Core Audio はフリースレッド）。
struct SendBox<T>(T);
// SAFETY: 中身は Core Audio のオブジェクトと自分の通知オブジェクトだけで、どちらもフリースレッド
unsafe impl<T> Send for SendBox<T> {}

impl<T> SendBox<T> {
    /// 中身を取り出す（クロージャがフィールドだけを捕まえないよう、メソッド経由で取る）。
    fn into_inner(self) -> T {
        self.0
    }
}

type MtaJob = Box<dyn FnOnce() + Send>;

fn mta_sender() -> &'static Sender<MtaJob> {
    static SENDER: OnceLock<Sender<MtaJob>> = OnceLock::new();
    SENDER.get_or_init(|| {
        let (tx, rx) = channel::<MtaJob>();
        std::thread::spawn(move || {
            // SAFETY: このスレッドを MTA にする（プロセスが終わるまで抜けない）
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            while let Ok(job) = rx.recv() {
                job();
            }
        });
        tx
    })
}

/// MTA のスレッドで動かし、終わるまで待つ。
fn in_mta<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    let (tx, rx) = sync_channel(1);
    mta_sender()
        .send(Box::new(move || {
            let _ = tx.send(f());
        }))
        .ok()?;
    rx.recv().ok()
}

// ---- 通知を受けるオブジェクト ----

#[implement(IMMNotificationClient)]
struct DeviceNotifications;

impl IMMNotificationClient_Impl for DeviceNotifications_Impl {
    fn OnDeviceStateChanged(&self, id: &PCWSTR, state: DEVICE_STATE) -> windows::core::Result<()> {
        if let Some(id) = pcwstr_to_string(id) {
            notify(if state == DEVICE_STATE_ACTIVE {
                Notice::DeviceActivated(id)
            } else {
                Notice::DeviceDeactivated(id)
            });
        }
        Ok(())
    }

    fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, id: &PCWSTR) -> windows::core::Result<()> {
        if let Some(id) = pcwstr_to_string(id) {
            notify(Notice::DeviceDeactivated(id));
        }
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        id: &PCWSTR,
    ) -> windows::core::Result<()> {
        let flow = if flow == eRender {
            Flow::Render
        } else if flow == eCapture {
            Flow::Capture
        } else {
            return Ok(());
        };
        let role = if role == eConsole {
            Role::Console
        } else if role == eMultimedia {
            Role::Multimedia
        } else if role == eCommunications {
            Role::Communications
        } else {
            return Ok(());
        };
        notify(Notice::DefaultChanged {
            flow,
            role,
            id: pcwstr_to_string(id),
        });
        Ok(())
    }

    fn OnPropertyValueChanged(&self, id: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
        if let Some(id) = pcwstr_to_string(id) {
            notify(Notice::PropertyChanged(id));
        }
        Ok(())
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeCallback {
    device_id: String,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        if data.is_null() {
            return Ok(());
        }
        // SAFETY: OS が渡した構造体（先頭の 3 つだけ読む）
        let data = unsafe { &*data };
        notify(Notice::DeviceVolume {
            device_id: self.device_id.clone(),
            volume: data.fMasterVolume,
            muted: data.bMuted.as_bool(),
            is_self: data.guidEventContext == SELF_CONTEXT,
        });
        Ok(())
    }
}

#[implement(IAudioSessionNotification)]
struct SessionNotifications {
    device_id: String,
}

impl IAudioSessionNotification_Impl for SessionNotifications_Impl {
    fn OnSessionCreated(&self, _session: Ref<IAudioSessionControl>) -> windows::core::Result<()> {
        // 受け取ったオブジェクトは使わず、UI スレッドで一覧を取り直す
        notify(Notice::SessionCreated(self.device_id.clone()));
        Ok(())
    }
}

#[implement(IAudioSessionEvents)]
struct SessionEvents {
    device_id: String,
    instance_id: String,
}

impl IAudioSessionEvents_Impl for SessionEvents_Impl {
    fn OnDisplayNameChanged(
        &self,
        _name: &PCWSTR,
        _context: *const GUID,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnIconPathChanged(
        &self,
        _path: &PCWSTR,
        _context: *const GUID,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnSimpleVolumeChanged(
        &self,
        volume: f32,
        muted: BOOL,
        context: *const GUID,
    ) -> windows::core::Result<()> {
        // SAFETY: OS が渡した GUID（null のこともある）
        let is_self = !context.is_null() && unsafe { *context } == SELF_CONTEXT;
        notify(Notice::SessionVolume {
            device_id: self.device_id.clone(),
            instance_id: self.instance_id.clone(),
            volume,
            muted: muted.as_bool(),
            is_self,
        });
        Ok(())
    }

    fn OnChannelVolumeChanged(
        &self,
        _count: u32,
        _volumes: *const f32,
        _changed: u32,
        _context: *const GUID,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnGroupingParamChanged(
        &self,
        _param: *const GUID,
        _context: *const GUID,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnStateChanged(&self, state: AudioSessionState) -> windows::core::Result<()> {
        notify(Notice::SessionState {
            device_id: self.device_id.clone(),
            instance_id: self.instance_id.clone(),
            state: session_state(state),
        });
        Ok(())
    }

    fn OnSessionDisconnected(
        &self,
        _reason: AudioSessionDisconnectReason,
    ) -> windows::core::Result<()> {
        notify(Notice::SessionDisconnected {
            device_id: self.device_id.clone(),
            instance_id: self.instance_id.clone(),
        });
        Ok(())
    }
}

// ---- デバイスの一覧 ----

/// デバイスの一覧と、追加・削除・既定変更の通知。
pub struct Enumerator {
    inner: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

/// 未接続のものも含めたデバイスの概要（ルールの対象選びに使う）。
#[derive(Debug, Clone)]
pub struct DeviceSummary {
    pub id: String,
    pub name: String,
    pub active: bool,
}

impl Enumerator {
    pub fn new() -> Option<Enumerator> {
        // SAFETY: COM の呼び出し
        unsafe {
            let inner: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let client: IMMNotificationClient = DeviceNotifications.into();
            let _ = inner.RegisterEndpointNotificationCallback(&client);
            Some(Enumerator { inner, client })
        }
    }

    pub fn active_ids(&self, flow: Flow) -> Vec<String> {
        self.summaries_with(flow, DEVICE_STATE_ACTIVE, false)
            .into_iter()
            .map(|d| d.id)
            .collect()
    }

    /// 無効・未接続も含めた一覧。削除済みの幽霊デバイスは含めない。
    pub fn summaries(&self, flow: Flow) -> Vec<DeviceSummary> {
        // DEVICE_STATE_ACTIVE | DISABLED | UNPLUGGED
        self.summaries_with(flow, DEVICE_STATE(0x1 | 0x2 | 0x8), true)
    }

    fn summaries_with(&self, flow: Flow, mask: DEVICE_STATE, names: bool) -> Vec<DeviceSummary> {
        let mut result = Vec::new();
        // SAFETY: COM の呼び出し
        unsafe {
            let Ok(collection) = self.inner.EnumAudioEndpoints(native_flow(flow), mask) else {
                return result;
            };
            let count = collection.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(device) = collection.Item(i) else {
                    continue;
                };
                let Ok(id) = device.GetId() else { continue };
                let id = take_pwstr(id);
                let active = device.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE);
                let name = if names {
                    device
                        .OpenPropertyStore(STGM_READ)
                        .ok()
                        .and_then(|s| read_string(&s, &PKEY_Device_FriendlyName))
                        .unwrap_or_else(|| id.clone())
                } else {
                    String::new()
                };
                result.push(DeviceSummary { id, name, active });
            }
        }
        result
    }

    pub fn default_id(&self, flow: Flow, role: Role) -> Option<String> {
        // SAFETY: COM の呼び出し
        unsafe {
            let device = self
                .inner
                .GetDefaultAudioEndpoint(native_flow(flow), role.native())
                .ok()?;
            device.GetId().ok().map(take_pwstr)
        }
    }

    pub fn open(&self, id: &str) -> Option<Endpoint> {
        // SAFETY: COM の呼び出し
        let device = unsafe { self.inner.GetDevice(&HSTRING::from(id)) }.ok()?;
        Endpoint::new(id.to_string(), device)
    }
}

impl Drop for Enumerator {
    fn drop(&mut self) {
        // SAFETY: 登録したものを外す
        let _ = unsafe {
            self.inner
                .UnregisterEndpointNotificationCallback(&self.client)
        };
    }
}

fn read_string(
    store: &windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore,
    key: &PROPERTYKEY,
) -> Option<String> {
    // SAFETY: 読んだ値は最後に片付ける
    unsafe {
        let mut value = store.GetValue(key).ok()?;
        let text = PropVariantToStringAlloc(&value).ok().map(take_pwstr);
        let _ = PropVariantClear(&mut value);
        text.filter(|s| !s.is_empty())
    }
}

fn read_u32(
    store: &windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore,
    key: &PROPERTYKEY,
) -> Option<u32> {
    // SAFETY: 読んだ値は最後に片付ける
    unsafe {
        let mut value = store.GetValue(key).ok()?;
        let n = PropVariantToUInt32WithDefault(&value, u32::MAX);
        let _ = PropVariantClear(&mut value);
        (n != u32::MAX).then_some(n)
    }
}

/// デバイスの名前など。
#[derive(Debug, Clone, Default)]
pub struct Properties {
    /// 「スピーカー (Realtek Audio)」のような表示名。
    pub friendly_name: String,
    /// 「スピーカー」のような短い名前。
    pub description: String,
    /// 「Realtek Audio」のようなドライバー側の名前。
    pub interface_name: String,
    /// Windows の EndpointFormFactor（0〜10。分からなければ 10）。
    pub form_factor: u32,
}

/// 1 つのデバイス（スピーカー、ヘッドホン、マイクなど）。
pub struct Endpoint {
    pub id: String,
    pub flow: Flow,
    device: IMMDevice,
    volume: IAudioEndpointVolume,
    meter: Option<IAudioMeterInformation>,
    callback: IAudioEndpointVolumeCallback,
    manager: Option<IAudioSessionManager2>,
    notification: Option<IAudioSessionNotification>,
    pub sessions: Vec<Session>,
}

impl Endpoint {
    fn new(id: String, device: IMMDevice) -> Option<Endpoint> {
        // SAFETY: COM の呼び出し
        unsafe {
            let flow = device.cast::<IMMEndpoint>().ok()?.GetDataFlow().ok()?;
            let flow = if flow == eCapture {
                Flow::Capture
            } else {
                Flow::Render
            };
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
            let meter: Option<IAudioMeterInformation> = device.Activate(CLSCTX_ALL, None).ok();
            let callback: IAudioEndpointVolumeCallback = VolumeCallback {
                device_id: id.clone(),
            }
            .into();
            let _ = volume.RegisterControlChangeNotify(&callback);
            Some(Endpoint {
                id,
                flow,
                device,
                volume,
                meter,
                callback,
                manager: None,
                notification: None,
                sessions: Vec::new(),
            })
        }
    }

    pub fn properties(&self) -> Properties {
        // SAFETY: COM の呼び出し
        let Ok(store) = (unsafe { self.device.OpenPropertyStore(STGM_READ) }) else {
            return Properties {
                friendly_name: self.id.clone(),
                description: self.id.clone(),
                form_factor: 10,
                ..Default::default()
            };
        };
        let friendly_name =
            read_string(&store, &PKEY_Device_FriendlyName).unwrap_or_else(|| self.id.clone());
        let description =
            read_string(&store, &PKEY_Device_DeviceDesc).unwrap_or_else(|| friendly_name.clone());
        let interface_name =
            read_string(&store, &PKEY_DeviceInterface_FriendlyName).unwrap_or_default();
        let form_factor = read_u32(&store, &PKEY_AudioEndpoint_FormFactor)
            .filter(|&f| f <= 10)
            .unwrap_or(10);
        Properties {
            friendly_name,
            description,
            interface_name,
            form_factor,
        }
    }

    pub fn volume(&self) -> f32 {
        // SAFETY: COM の呼び出し
        unsafe { self.volume.GetMasterVolumeLevelScalar() }.unwrap_or(0.0)
    }

    pub fn muted(&self) -> bool {
        // SAFETY: COM の呼び出し
        unsafe { self.volume.GetMute() }.is_ok_and(|m| m.as_bool())
    }

    pub fn set_volume(&self, volume: f32) -> windows::core::Result<()> {
        // SAFETY: COM の呼び出し
        unsafe {
            self.volume
                .SetMasterVolumeLevelScalar(volume.clamp(0.0, 1.0), &SELF_CONTEXT)
        }
    }

    pub fn set_muted(&self, muted: bool) -> windows::core::Result<()> {
        // SAFETY: COM の呼び出し
        unsafe { self.volume.SetMute(muted, &SELF_CONTEXT) }
    }

    /// 今の音の大きさ（0〜1）。
    pub fn peak(&self) -> f32 {
        // SAFETY: COM の呼び出し
        self.meter
            .as_ref()
            .and_then(|m| unsafe { m.GetPeakValue() }.ok())
            .unwrap_or(0.0)
    }

    /// セッションの通知を受け始める（初回だけ）。
    pub fn start_sessions(&mut self) -> windows::core::Result<()> {
        if self.manager.is_some() {
            return Ok(());
        }
        // SAFETY: COM の呼び出し
        let manager: IAudioSessionManager2 = unsafe { self.device.Activate(CLSCTX_ALL, None) }?;
        let notification: IAudioSessionNotification = SessionNotifications {
            device_id: self.id.clone(),
        }
        .into();
        let pair = SendBox((manager.clone(), notification.clone()));
        in_mta(move || {
            let (manager, notification) = pair.into_inner();
            // SAFETY: COM の呼び出し。通知を受けるには、先に一度セッション一覧を取得しておく必要がある
            unsafe {
                let _ = manager.GetSessionEnumerator();
                let _ = manager.RegisterSessionNotification(&notification);
            }
        });
        self.manager = Some(manager);
        self.notification = Some(notification);
        Ok(())
    }

    /// OS 上のセッション一覧と突き合わせる。増えたもの（の instance_id）と消えたものを返す。
    pub fn refresh_sessions(&mut self) -> (Vec<String>, Vec<Session>) {
        let mut added = Vec::new();
        let mut seen = Vec::new();
        let Some(manager) = &self.manager else {
            return (added, Vec::new());
        };
        // SAFETY: COM の呼び出し
        unsafe {
            if let Ok(list) = manager.GetSessionEnumerator() {
                let count = list.GetCount().unwrap_or(0);
                for i in 0..count {
                    let Some(control) = list
                        .GetSession(i)
                        .ok()
                        .and_then(|s| s.cast::<IAudioSessionControl2>().ok())
                    else {
                        continue;
                    };
                    let Some(instance_id) = control
                        .GetSessionInstanceIdentifier()
                        .ok()
                        .map(take_pwstr)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let state = control
                        .GetState()
                        .map(session_state)
                        .unwrap_or(SessionState::Inactive);
                    let pid = control.GetProcessId().unwrap_or(0);
                    let is_system = control.IsSystemSoundsSession().0 == 0;
                    if state == SessionState::Expired
                        || (!is_system && !super::process::is_alive(pid))
                    {
                        continue;
                    }
                    seen.push(instance_id.clone());
                    if self.sessions.iter().any(|s| s.instance_id == instance_id) {
                        continue;
                    }
                    // 音量やメーターを持たない特殊なセッションは扱わない
                    let Some(session) = Session::new(
                        control,
                        &self.id,
                        instance_id.clone(),
                        pid,
                        is_system,
                        state,
                    ) else {
                        continue;
                    };
                    self.sessions.push(session);
                    added.push(instance_id);
                }
            }
        }
        let mut removed = Vec::new();
        let mut i = 0;
        while i < self.sessions.len() {
            let s = &self.sessions[i];
            if !seen.contains(&s.instance_id) || s.disconnected {
                removed.push(self.sessions.remove(i));
            } else {
                i += 1;
            }
        }
        (added, removed)
    }

    pub fn session(&self, instance_id: &str) -> Option<&Session> {
        self.sessions.iter().find(|s| s.instance_id == instance_id)
    }

    pub fn session_mut(&mut self, instance_id: &str) -> Option<&mut Session> {
        self.sessions
            .iter_mut()
            .find(|s| s.instance_id == instance_id)
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.sessions.clear();
        if let (Some(manager), Some(notification)) = (self.manager.take(), self.notification.take())
        {
            let pair = SendBox((manager, notification));
            in_mta(move || {
                let (manager, notification) = pair.into_inner();
                // SAFETY: 登録したものを外す
                let _ = unsafe { manager.UnregisterSessionNotification(&notification) };
            });
        }
        // SAFETY: 登録したものを外す
        let _ = unsafe { self.volume.UnregisterControlChangeNotify(&self.callback) };
    }
}

/// アプリが 1 つのデバイスに対して開いている音声の流れ。
pub struct Session {
    pub instance_id: String,
    pub pid: u32,
    pub is_system: bool,
    /// アプリが自分で付けた表示名。空のことが多い。
    pub display_name: String,
    pub state: SessionState,
    pub disconnected: bool,
    control: IAudioSessionControl2,
    simple: ISimpleAudioVolume,
    meter: Option<IAudioMeterInformation>,
    events: IAudioSessionEvents,
}

impl Session {
    fn new(
        control: IAudioSessionControl2,
        device_id: &str,
        instance_id: String,
        pid: u32,
        is_system: bool,
        state: SessionState,
    ) -> Option<Session> {
        let simple: ISimpleAudioVolume = control.cast().ok()?;
        let meter: Option<IAudioMeterInformation> = control.cast().ok();
        // SAFETY: COM の呼び出し
        let display_name = unsafe { control.GetDisplayName() }
            .ok()
            .map(take_pwstr)
            .map(|s| super::process::resolve_indirect(&s))
            .unwrap_or_default();
        let events: IAudioSessionEvents = SessionEvents {
            device_id: device_id.to_string(),
            instance_id: instance_id.clone(),
        }
        .into();
        let pair = SendBox((control.clone(), events.clone()));
        in_mta(move || {
            let (control, events) = pair.into_inner();
            // SAFETY: COM の呼び出し
            let _ = unsafe { control.RegisterAudioSessionNotification(&events) };
        });
        Some(Session {
            instance_id,
            pid,
            is_system,
            display_name,
            state,
            disconnected: false,
            control,
            simple,
            meter,
            events,
        })
    }

    pub fn volume(&self) -> f32 {
        // SAFETY: COM の呼び出し
        unsafe { self.simple.GetMasterVolume() }.unwrap_or(0.0)
    }

    pub fn muted(&self) -> bool {
        // SAFETY: COM の呼び出し
        unsafe { self.simple.GetMute() }.is_ok_and(|m| m.as_bool())
    }

    pub fn set_volume(&self, volume: f32) -> windows::core::Result<()> {
        // SAFETY: COM の呼び出し
        unsafe {
            self.simple
                .SetMasterVolume(volume.clamp(0.0, 1.0), &SELF_CONTEXT)
        }
    }

    pub fn set_muted(&self, muted: bool) -> windows::core::Result<()> {
        // SAFETY: COM の呼び出し
        unsafe { self.simple.SetMute(muted, &SELF_CONTEXT) }
    }

    pub fn peak(&self) -> f32 {
        // SAFETY: COM の呼び出し
        self.meter
            .as_ref()
            .and_then(|m| unsafe { m.GetPeakValue() }.ok())
            .unwrap_or(0.0)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let pair = SendBox((self.control.clone(), self.events.clone()));
        in_mta(move || {
            let (control, events) = pair.into_inner();
            // SAFETY: 登録したものを外す
            let _ = unsafe { control.UnregisterAudioSessionNotification(&events) };
        });
    }
}
