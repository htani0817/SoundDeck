//! 音の状態（デバイス・アプリ）と、その操作。C# 版の AudioService にあたる。
//!
//! Core Audio のオブジェクトはどのスレッドからでも呼べるので、UI スレッドから直接呼ぶ。
//! OS からの知らせ（audio::Notice）は app::post で UI スレッドに移してから on_notice で処理する。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use crate::app::App;
use crate::core::ducking::{DuckingController, SessionLevel, VolumeChange};
use crate::core::model::{
    AppState, AppStateCommand, Command, DeviceState, Flow, Snapshot, app_keys, same_id,
};
use crate::core::profile::Profile;
use crate::core::rules::{AudioEvent, RuleActionKind, RuleEngine};
use crate::log;
use crate::ui::glyph;
use crate::win::audio::{self, DeviceSummary, Endpoint, Enumerator, Notice, SessionState};
use crate::win::policy::{self, Role, Routing};
use crate::win::process::{self, IconPixels};

const VOLUME_TOLERANCE: f32 = 0.005;

/// 画面の端に出す小さな知らせ。
#[derive(Clone, Debug, PartialEq)]
pub struct OsdMessage {
    pub glyph: char,
    pub text: String,
    /// 音量のバー（0〜100）。無ければ文字だけ。
    pub value: Option<i32>,
}

impl OsdMessage {
    pub fn new(glyph: char, text: impl Into<String>, value: Option<i32>) -> OsdMessage {
        OsdMessage {
            glyph,
            text: text.into(),
            value,
        }
    }
}

/// デバイス上の 1 アプリ分。Chrome のように同じアプリが複数のセッションを持つ場合は 1 行にまとめる。
pub struct AppItem {
    pub app_key: String,
    pub display_name: String,
    pub path: Option<String>,
    pub is_system: bool,
    /// まとめたセッションの instance_id。
    pub sessions: Vec<String>,
    pub volume: i32,
    pub muted: bool,
    pub peak: f32,
    pub active: bool,
    /// アプリ別の出力先がこのデバイスに指定されているときのデバイス名。
    pub routed_name: Option<String>,
    pub icon: Option<Rc<IconPixels>>,
}

impl AppItem {
    pub fn fallback_glyph(&self) -> char {
        if self.is_system {
            glyph::VOLUME
        } else {
            glyph::APP
        }
    }
}

/// フライアウトのデバイス 1 枚分。
pub struct Device {
    pub ep: Endpoint,
    pub id: String,
    pub flow: Flow,
    /// 表示名（設定で変えた名前、なければ Windows の説明）。
    pub name: String,
    /// つないでいる口の名前（「Realtek(R) Audio」など）。
    pub sub_name: String,
    pub description: String,
    pub glyph: char,
    pub is_default: bool,
    pub is_comm_default: bool,
    /// アプリの一覧を開いているか。既定のデバイスは開く。
    pub expanded: bool,
    pub volume: i32,
    pub muted: bool,
    pub peak: f32,
    pub apps: Vec<AppItem>,
}

impl Device {
    pub fn is_capture(&self) -> bool {
        self.flow == Flow::Capture
    }

    pub fn full_name(&self) -> String {
        if self.sub_name.is_empty() {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, self.sub_name)
        }
    }

    pub fn volume_glyph(&self) -> char {
        if self.is_capture() {
            glyph::for_microphone(self.muted)
        } else {
            glyph::for_volume(self.volume, self.muted)
        }
    }

    fn sync(&mut self, volume: f32, muted: bool) {
        self.volume = percent(volume);
        self.muted = muted;
    }

    fn app_index(&self, key: &str) -> Option<usize> {
        self.apps.iter().position(|a| same_id(&a.app_key, key))
    }

    fn owner_of(&self, instance_id: &str) -> Option<usize> {
        self.apps
            .iter()
            .position(|a| a.sessions.iter().any(|s| s == instance_id))
    }
}

fn percent(volume: f32) -> i32 {
    (volume * 100.0).round().clamp(0.0, 100.0) as i32
}

/// 針がすぐ落ちないよう、下がるときだけゆっくりにする。
fn smooth(current: f32, peak: f32, volume: i32, muted: bool) -> f32 {
    let target = if muted {
        0.0
    } else {
        peak * volume as f32 / 100.0
    };
    if target >= current {
        target
    } else {
        target.max(current - 0.04)
    }
}

struct SessionInfo {
    app_key: String,
    display_name: String,
    path: Option<String>,
}

pub struct Audio {
    enumerator: Option<Enumerator>,
    pub routing: Routing,
    pub devices: Vec<Device>,
    /// キーは instance_id。
    infos: HashMap<String, SessionInfo>,
    pub default_output: Option<String>,
    pub default_input: Option<String>,
    pub comm_output: Option<String>,
    pub comm_input: Option<String>,
    /// フライアウトに出す順のデバイス ID。
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
    rules: RuleEngine,
    ducking: DuckingController,
    pub ducking_running: bool,
    initializing: bool,
    pending_property: HashSet<String>,
}

impl Audio {
    pub fn new() -> Audio {
        Audio {
            enumerator: Enumerator::new(),
            routing: Routing::new(),
            devices: Vec::new(),
            infos: HashMap::new(),
            default_output: None,
            default_input: None,
            comm_output: None,
            comm_input: None,
            outputs: Vec::new(),
            inputs: Vec::new(),
            rules: RuleEngine::default(),
            ducking: DuckingController::default(),
            ducking_running: false,
            initializing: true,
            pending_property: HashSet::new(),
        }
    }

    pub fn index(&self, id: &str) -> Option<usize> {
        self.devices.iter().position(|d| same_id(&d.id, id))
    }

    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| same_id(&d.id, id))
    }

    pub fn device_mut(&mut self, id: &str) -> Option<&mut Device> {
        self.devices.iter_mut().find(|d| same_id(&d.id, id))
    }

    pub fn default_output(&self) -> Option<&Device> {
        self.default_output
            .as_deref()
            .and_then(|id| self.device(id))
    }

    pub fn default_input(&self) -> Option<&Device> {
        self.default_input.as_deref().and_then(|id| self.device(id))
    }

    /// フライアウトに出すデバイス（並び順どおり）。
    pub fn listed(&self, flow: Flow) -> Vec<&Device> {
        let ids = if flow == Flow::Render {
            &self.outputs
        } else {
            &self.inputs
        };
        ids.iter().filter_map(|id| self.device(id)).collect()
    }

    /// すべての有効なデバイス（名前順）。
    pub fn all_devices(&self, flow: Flow) -> Vec<&Device> {
        let mut list: Vec<&Device> = self.devices.iter().filter(|d| d.flow == flow).collect();
        list.sort_by_key(|d| d.full_name().to_lowercase());
        list
    }

    /// 接続していないものも含めたデバイスの一覧（設定画面用。有効なものが先）。
    pub fn summaries(&self, flow: Flow) -> Vec<DeviceSummary> {
        self.enumerator
            .as_ref()
            .map(|e| e.summaries(flow))
            .unwrap_or_default()
    }

    /// 動いているアプリ（出力側、システム音を除く、名前順）。キー・名前・パス。
    pub fn running_apps(&self) -> Vec<(String, String, Option<String>)> {
        let mut seen = HashSet::new();
        let mut list = Vec::new();
        for d in self.devices.iter().filter(|d| d.flow == Flow::Render) {
            for a in d.apps.iter().filter(|a| !a.is_system) {
                if seen.insert(a.app_key.to_lowercase()) {
                    list.push((a.app_key.clone(), a.display_name.clone(), a.path.clone()));
                }
            }
        }
        list.sort_by_key(|(_, name, _)| name.to_lowercase());
        list
    }

    fn pids(&self, d: usize, a: usize) -> Vec<u32> {
        let device = &self.devices[d];
        let mut pids = Vec::new();
        for id in &device.apps[a].sessions {
            if let Some(s) = device.ep.session(id)
                && s.pid != 0
                && !pids.contains(&s.pid)
            {
                pids.push(s.pid);
            }
        }
        pids
    }

    /// アプリに指定されている出力先（既定に従っているなら None）。
    pub fn app_device(&self, device_id: &str, app_key: &str) -> Option<String> {
        let d = self.index(device_id)?;
        let a = self.devices[d].app_index(app_key)?;
        let pid = *self.pids(d, a).first()?;
        self.routing.get(pid, self.devices[d].flow)
    }

    pub fn snapshot(&self) -> Snapshot {
        let devices = self
            .devices
            .iter()
            .map(|d| DeviceState {
                id: d.id.clone(),
                flow: d.flow,
                volume: d.volume as f32 / 100.0,
                muted: d.muted,
            })
            .collect();
        let mut seen = HashSet::new();
        let mut apps = Vec::new();
        for d in self.devices.iter().filter(|d| d.flow == Flow::Render) {
            for a in &d.apps {
                if !seen.insert(a.app_key.to_lowercase()) {
                    continue;
                }
                let output = if a.is_system {
                    None
                } else {
                    self.app_device(&d.id, &a.app_key)
                };
                apps.push(AppState {
                    app_key: a.app_key.clone(),
                    display_name: a.display_name.clone(),
                    volume: a.volume as f32 / 100.0,
                    muted: a.muted,
                    output_device_id: output,
                });
            }
        }
        Snapshot {
            default_output: self.default_output.clone(),
            default_input: self.default_input.clone(),
            devices,
            apps,
        }
    }

    /// ダッキングに渡す、出力側のセッションごとの大きさ。
    fn levels(&self) -> Vec<SessionLevel> {
        let mut levels = Vec::new();
        for d in self.devices.iter().filter(|d| d.flow == Flow::Render) {
            for a in &d.apps {
                for id in &a.sessions {
                    if let Some(s) = d.ep.session(id) {
                        levels.push(SessionLevel {
                            session_id: id.clone(),
                            app_key: a.app_key.clone(),
                            peak: s.peak(),
                            volume: s.volume(),
                        });
                    }
                }
            }
        }
        levels
    }

    fn apply_volume_changes(&mut self, changes: Vec<VolumeChange>) {
        for change in changes {
            for d in self.devices.iter_mut().filter(|d| d.flow == Flow::Render) {
                let Some(a) = d.owner_of(&change.session_id) else {
                    continue;
                };
                if let Some(s) = d.ep.session(&change.session_id) {
                    let _ = s.set_volume(change.volume);
                }
                d.apps[a].volume = percent(change.volume);
            }
        }
    }

    /// 下げたままの音量を戻してから終わる。
    pub fn shutdown(&mut self) {
        let levels = self.levels();
        let changes = self.ducking.restore(&levels);
        self.apply_volume_changes(changes);
        self.devices.clear();
        self.infos.clear();
        self.enumerator = None;
    }
}

fn create_session_info(session: &audio::Session) -> SessionInfo {
    if session.is_system {
        return SessionInfo {
            app_key: app_keys::SYSTEM_SOUNDS.into(),
            display_name: "システム音".into(),
            path: None,
        };
    }
    if let Some(path) = process::executable_path(session.pid) {
        let name = if session.display_name.trim().is_empty() {
            process::display_name(&path)
        } else {
            session.display_name.clone()
        };
        return SessionInfo {
            app_key: app_keys::from_executable_path(&path),
            display_name: name,
            path: Some(path),
        };
    }
    // 保護されたプロセス（audiodg の「このデバイスを聴く」など）はパスが取れない
    let process_name = process::process_name(session.pid);
    let display = if session.display_name.trim().is_empty() {
        process_name.clone()
    } else {
        session.display_name.clone()
    };
    SessionInfo {
        app_key: app_keys::from_process_name(&format!("{process_name}|{display}")),
        display_name: display,
        path: None,
    }
}

/// OS のスレッドから届いた知らせを UI スレッドへ移す。
fn sink(notice: Notice) {
    crate::app::post(move |app| app.on_notice(notice));
}

impl App {
    /// 起動時に一度だけ呼ぶ。
    pub fn start_audio(&mut self) {
        audio::set_sink(sink);
        for flow in [Flow::Render, Flow::Capture] {
            let ids = self
                .audio
                .enumerator
                .as_ref()
                .map(|e| e.active_ids(flow))
                .unwrap_or_default();
            for id in ids {
                self.add_device(&id);
            }
        }
        if let Some(e) = &self.audio.enumerator {
            self.audio.default_output = e.default_id(Flow::Render, Role::Multimedia);
            self.audio.default_input = e.default_id(Flow::Capture, Role::Multimedia);
            self.audio.comm_output = e.default_id(Flow::Render, Role::Communications);
            self.audio.comm_input = e.default_id(Flow::Capture, Role::Communications);
        }
        self.update_default_flags();
        self.rebuild_lists();
        self.audio.initializing = false;
        self.update_ducking_timer();
    }

    // ---- 操作 ----

    /// 失敗したら記録して OSD で知らせる。
    fn try_op(&mut self, what: &str, result: windows::core::Result<()>) {
        if let Err(e) = result {
            log::error(&format!("{what}に失敗: {e}"));
            self.show_osd(OsdMessage::new(
                glyph::INFO,
                format!("{what}に失敗しました"),
                None,
            ));
        }
    }

    /// デバイスの音量（0〜100）。from_ui はスライダーから。
    pub fn set_device_volume(&mut self, id: &str, volume: i32, from_ui: bool) {
        let Some(d) = self.audio.index(id) else {
            return;
        };
        let volume = volume.clamp(0, 100);
        let device = &mut self.audio.devices[d];
        let mut result = device.ep.set_volume(volume as f32 / 100.0);
        device.volume = volume;
        if from_ui && device.muted && volume > 0 {
            // スライダーを動かしたらミュートを解除する（Windows のクイック設定と同じ）
            device.muted = false;
            result = result.and(device.ep.set_muted(false));
        }
        self.try_op("音量の変更", result);
        self.audio_changed(false);
    }

    pub fn set_device_mute(&mut self, id: &str, muted: bool) {
        let Some(d) = self.audio.index(id) else {
            return;
        };
        let device = &mut self.audio.devices[d];
        let result = device.ep.set_muted(muted);
        device.muted = muted;
        self.try_op("ミュートの切り替え", result);
        self.audio_changed(false);
    }

    pub fn set_app_volume(&mut self, device_id: &str, app_key: &str, volume: i32, from_ui: bool) {
        let Some(d) = self.audio.index(device_id) else {
            return;
        };
        let Some(a) = self.audio.devices[d].app_index(app_key) else {
            return;
        };
        let volume = volume.clamp(0, 100);
        let mut result = Ok(());
        let device = &mut self.audio.devices[d];
        let unmute = from_ui && device.apps[a].muted && volume > 0;
        for id in device.apps[a].sessions.clone() {
            if let Some(s) = device.ep.session(&id) {
                result = result.and(s.set_volume(volume as f32 / 100.0));
                if unmute {
                    result = result.and(s.set_muted(false));
                }
            }
            self.audio.ducking.forget_session(&id);
        }
        let item = &mut self.audio.devices[d].apps[a];
        item.volume = volume;
        if unmute {
            item.muted = false;
        }
        self.try_op("アプリ音量の変更", result);
        self.record_memory(d, a);
        self.audio_changed(false);
    }

    pub fn set_app_mute(&mut self, device_id: &str, app_key: &str, muted: bool) {
        let Some(d) = self.audio.index(device_id) else {
            return;
        };
        let Some(a) = self.audio.devices[d].app_index(app_key) else {
            return;
        };
        let mut result = Ok(());
        let device = &mut self.audio.devices[d];
        for id in &device.apps[a].sessions {
            if let Some(s) = device.ep.session(id) {
                result = result.and(s.set_muted(muted));
            }
        }
        device.apps[a].muted = muted;
        self.try_op("アプリのミュート", result);
        self.record_memory(d, a);
        self.audio_changed(false);
    }

    /// アプリの出力先（入力元）を変える。None で既定に戻す。
    pub fn set_app_device(&mut self, device_id: &str, app_key: &str, target: Option<&str>) {
        if !self.audio.routing.supported() {
            return;
        }
        let Some(d) = self.audio.index(device_id) else {
            return;
        };
        let Some(a) = self.audio.devices[d].app_index(app_key) else {
            return;
        };
        let flow = self.audio.devices[d].flow;
        let mut ok = true;
        for pid in self.audio.pids(d, a) {
            ok &= self.audio.routing.set(pid, flow, target);
        }
        if !ok {
            self.try_op("アプリの出力先の変更", Err(windows::core::Error::empty()));
        }
        let (key, name) = (
            self.audio.devices[d].apps[a].app_key.clone(),
            self.audio.devices[d].apps[a].display_name.clone(),
        );
        if flow == Flow::Render
            && self
                .settings
                .volume_memory
                .record_output(&key, &name, target)
        {
            self.schedule_save();
        }
        // セッションは別のデバイスへ移るので、少し待ってから取り直す
        self.schedule_refresh_all();
    }

    pub fn set_default_device(&mut self, id: &str) {
        let Some(name) = self.audio.device(id).map(|d| d.name.clone()) else {
            return;
        };
        let roles: &[Role] = if self.settings.general.switch_communications_device {
            &[Role::Console, Role::Multimedia, Role::Communications]
        } else {
            &[Role::Console, Role::Multimedia]
        };
        let result = policy::set_default(id, roles);
        self.try_op(&format!("「{name}」への切り替え"), result);
    }

    pub fn set_communications_device(&mut self, id: &str) {
        let result = policy::set_default(id, &[Role::Communications]);
        self.try_op("通信デバイスの切り替え", result);
    }

    /// 既定のマイクのミュートを切り替える。
    pub fn toggle_mic_mute(&mut self) {
        let Some((id, muted)) = self.audio.default_input().map(|d| (d.id.clone(), !d.muted)) else {
            self.show_osd(OsdMessage::new(
                glyph::MICROPHONE_OFF,
                "マイクが見つかりません",
                None,
            ));
            return;
        };
        self.set_device_mute(&id, muted);
        self.show_osd(OsdMessage::new(
            glyph::for_microphone(muted),
            if muted {
                "マイク: ミュート"
            } else {
                "マイク: オン"
            },
            None,
        ));
    }

    pub fn adjust_default_volume(&mut self, delta: i32, show_osd: bool) {
        let Some((id, volume, muted)) = self
            .audio
            .default_output()
            .map(|d| (d.id.clone(), d.volume, d.muted))
        else {
            return;
        };
        self.set_device_volume(&id, (volume + delta).clamp(0, 100), false);
        if muted && delta > 0 {
            self.set_device_mute(&id, false);
        }
        if show_osd && let Some(d) = self.audio.device(&id) {
            let message = OsdMessage::new(d.volume_glyph(), d.name.clone(), Some(d.volume));
            self.show_osd(message);
        }
    }

    pub fn toggle_default_mute(&mut self, show_osd: bool) {
        let Some((id, muted)) = self
            .audio
            .default_output()
            .map(|d| (d.id.clone(), !d.muted))
        else {
            return;
        };
        self.set_device_mute(&id, muted);
        if show_osd && let Some(d) = self.audio.device(&id) {
            let text = if d.muted {
                format!("{}: ミュート", d.name)
            } else {
                d.name.clone()
            };
            let message = OsdMessage::new(
                d.volume_glyph(),
                text,
                if d.muted { None } else { Some(d.volume) },
            );
            self.show_osd(message);
        }
    }

    /// 既定の出力デバイスを、非表示にしていないデバイスの中で順番に切り替える。
    pub fn cycle_default_output(&mut self) {
        let candidates: Vec<(String, char, String)> = self
            .audio
            .all_devices(Flow::Render)
            .into_iter()
            .filter(|d| !self.settings.is_hidden(&d.id))
            .map(|d| (d.id.clone(), d.glyph, d.name.clone()))
            .collect();
        if candidates.is_empty() {
            return;
        }
        let current = self.audio.default_output.clone();
        let index = candidates
            .iter()
            .position(|c| current.as_deref().is_some_and(|id| same_id(id, &c.0)));
        let next = &candidates[index.map_or(0, |i| (i + 1) % candidates.len())];
        let (id, g, name) = next.clone();
        self.set_default_device(&id);
        self.show_osd(OsdMessage::new(g, name, None));
    }

    // ---- プロファイル ----

    pub fn apply_profile(&mut self, profile: &Profile) {
        for command in profile.plan(&self.audio.snapshot()) {
            match command {
                Command::SetDefault { device_id, .. } => self.set_default_device(&device_id),
                Command::SetDeviceVolume {
                    device_id,
                    volume,
                    muted,
                } => {
                    if let Some(v) = volume {
                        self.set_device_volume(&device_id, percent(v), false);
                    }
                    if let Some(m) = muted {
                        self.set_device_mute(&device_id, m);
                    }
                }
                Command::SetAppState(c) => self.apply_app_state(&c),
            }
        }
        self.schedule_save();
        self.show_osd(OsdMessage::new(
            glyph::SLIDERS,
            format!("プロファイル: {}", profile.name),
            None,
        ));
    }

    pub fn apply_profile_id(&mut self, id: &str) {
        if let Some(profile) = self.settings.profile(id).cloned() {
            self.apply_profile(&profile);
        }
    }

    fn apply_app_state(&mut self, command: &AppStateCommand) {
        let mut targets = Vec::new();
        for d in self.audio.devices.iter().filter(|d| d.flow == Flow::Render) {
            if let Some(a) = d.app_index(&command.app_key) {
                targets.push((d.id.clone(), d.apps[a].app_key.clone()));
            }
        }
        for (device_id, key) in &targets {
            if let Some(v) = command.volume {
                self.set_app_volume(device_id, key, percent(v), false);
            }
            if let Some(m) = command.muted {
                self.set_app_mute(device_id, key, m);
            }
        }
        if command.set_output
            && let Some((device_id, key)) = targets.first()
        {
            self.set_app_device(device_id, key, command.output_device_id.as_deref());
        }
        // 起動していないアプリは、次に音を出したときに戻す値として覚える
        self.settings.volume_memory.apply(command);
    }

    /// 今の状態をプロファイルにして保存する。名前が空なら「プロファイル N」。
    pub fn save_profile(&mut self, name: &str) {
        let name = name.trim();
        let name = if name.is_empty() {
            format!("プロファイル {}", self.settings.profiles.len() + 1)
        } else {
            name.to_string()
        };
        let profile = Profile::capture(&name, &self.audio.snapshot());
        self.settings.profiles.push(profile);
        self.settings_changed();
        self.show_osd(OsdMessage::new(
            glyph::SAVE,
            format!("保存しました: {name}"),
            None,
        ));
    }

    // ---- 設定の反映 ----

    /// 設定画面での変更（表示名・非表示・ダッキングなど）を反映する。
    pub fn apply_audio_settings(&mut self) {
        for d in 0..self.audio.devices.len() {
            self.apply_customization(d);
        }
        self.rebuild_lists();
        self.update_ducking_timer();
    }

    fn apply_customization(&mut self, d: usize) {
        let device = &mut self.audio.devices[d];
        device.name = self
            .settings
            .display_name(&device.id)
            .map(str::to_string)
            .unwrap_or_else(|| device.description.clone());
    }

    /// フライアウト表示中のメーター更新。
    pub fn update_peaks(&mut self) {
        for device in &mut self.audio.devices {
            let peak = device.ep.peak();
            device.peak = smooth(device.peak, peak, device.volume, device.muted);
            for i in 0..device.apps.len() {
                let mut p = 0f32;
                for id in &device.apps[i].sessions {
                    if let Some(s) = device.ep.session(id) {
                        p = p.max(s.peak());
                    }
                }
                let a = &mut device.apps[i];
                a.peak = smooth(a.peak, p, a.volume, a.muted);
            }
        }
    }

    // ---- OS からの知らせ ----

    pub fn on_notice(&mut self, notice: Notice) {
        match notice {
            Notice::DeviceActivated(id) => {
                self.add_device(&id);
                self.rebuild_lists();
                // Windows 自身の既定切り替えが済んでからルールを実行する
                self.later(800, move |app| {
                    app.fire_rules(AudioEvent::DeviceConnected(id))
                });
            }
            Notice::DeviceDeactivated(id) => {
                let Some(d) = self.audio.index(&id) else {
                    return;
                };
                let device = self.audio.devices.remove(d);
                for a in &device.apps {
                    for s in &a.sessions {
                        self.audio.infos.remove(s);
                    }
                }
                drop(device);
                self.rebuild_lists();
                self.later(800, move |app| {
                    app.fire_rules(AudioEvent::DeviceDisconnected(id))
                });
            }
            Notice::DefaultChanged { flow, role, id } => {
                match (flow, role) {
                    (Flow::Render, Role::Multimedia) => self.audio.default_output = id,
                    (Flow::Capture, Role::Multimedia) => self.audio.default_input = id,
                    (Flow::Render, Role::Communications) => self.audio.comm_output = id,
                    (Flow::Capture, Role::Communications) => self.audio.comm_input = id,
                    _ => return,
                }
                self.update_default_flags();
                self.rebuild_lists();
            }
            Notice::PropertyChanged(id) => {
                // 同じデバイスの通知がまとめて来るので、1 回にまとめて処理する
                if !self.audio.pending_property.insert(id.to_lowercase()) {
                    return;
                }
                self.later(300, move |app| {
                    app.audio.pending_property.remove(&id.to_lowercase());
                    let Some(d) = app.audio.index(&id) else {
                        return;
                    };
                    let device = &mut app.audio.devices[d];
                    let props = device.ep.properties();
                    device.glyph = glyph::for_device(props.form_factor, device.is_capture());
                    device.description = props.description;
                    device.sub_name = props.interface_name;
                    app.apply_customization(d);
                    app.audio_changed(true);
                });
            }
            Notice::DeviceVolume {
                device_id,
                volume,
                muted,
                is_self,
            } => {
                let Some(device) = self.audio.device_mut(&device_id) else {
                    return;
                };
                // 自分で変えた分はスライダーがすでに正しい位置にある（ドラッグ中に古い値で戻さないため反映しない）
                if !is_self {
                    if device.is_capture()
                        && (percent(volume) != device.volume || muted != device.muted)
                    {
                        let apps: Vec<String> = device
                            .apps
                            .iter()
                            .map(|a| {
                                if a.active {
                                    format!("{}（録音中）", a.display_name)
                                } else {
                                    a.display_name.clone()
                                }
                            })
                            .collect();
                        log::info(&format!(
                            "入力の音量が外部で変更: {} {}% → {}% マイクを開いているアプリ: {}",
                            device.name,
                            device.volume,
                            percent(volume),
                            if apps.is_empty() {
                                "なし".to_string()
                            } else {
                                apps.join(", ")
                            }
                        ));
                    }
                    device.sync(volume, muted);
                }
                self.audio_changed(false);
            }
            Notice::SessionCreated(device_id) => self.refresh_sessions(&device_id),
            Notice::SessionVolume {
                device_id,
                instance_id,
                volume,
                muted,
                is_self,
            } => {
                if is_self {
                    return;
                }
                let Some(d) = self.audio.index(&device_id) else {
                    return;
                };
                let Some(a) = self.audio.devices[d].owner_of(&instance_id) else {
                    return;
                };
                let device = &mut self.audio.devices[d];
                let capture = device.is_capture();
                let item = &mut device.apps[a];
                // Windows の音量ミキサーやアプリ自身が変えた
                item.volume = percent(volume);
                item.muted = muted;
                if !capture {
                    let (key, name) = (item.app_key.clone(), item.display_name.clone());
                    self.audio.ducking.forget_session(&instance_id);
                    if self
                        .settings
                        .volume_memory
                        .record(&key, &name, volume, muted)
                    {
                        self.schedule_save();
                    }
                }
                self.audio_changed(false);
            }
            Notice::SessionState {
                device_id,
                instance_id,
                state,
            } => {
                let Some(d) = self.audio.index(&device_id) else {
                    return;
                };
                if let Some(s) = self.audio.devices[d].ep.session_mut(&instance_id) {
                    s.state = state;
                }
                let Some(a) = self.audio.devices[d].owner_of(&instance_id) else {
                    return;
                };
                if state == SessionState::Expired {
                    self.refresh_sessions(&device_id);
                    return;
                }
                let started = self.refresh_active(d, a);
                if started && self.audio.devices[d].flow == Flow::Render {
                    let key = self.audio.devices[d].apps[a].app_key.clone();
                    self.fire_rules(AudioEvent::AppAudioStarted(key));
                }
                self.audio_changed(false);
            }
            Notice::SessionDisconnected {
                device_id,
                instance_id,
            } => {
                if let Some(s) = self
                    .audio
                    .device_mut(&device_id)
                    .and_then(|d| d.ep.session_mut(&instance_id))
                {
                    s.disconnected = true;
                }
                self.refresh_sessions(&device_id);
            }
        }
    }

    // ---- デバイスの追従 ----

    fn add_device(&mut self, id: &str) {
        if self.audio.index(id).is_some() {
            return;
        }
        let Some(mut ep) = self.audio.enumerator.as_ref().and_then(|e| e.open(id)) else {
            return;
        };
        let props = ep.properties();
        let flow = ep.flow;
        let (volume, muted) = (ep.volume(), ep.muted());
        if let Err(e) = ep.start_sessions() {
            log::error(&format!(
                "セッション一覧を取得できません: {}: {e}",
                props.friendly_name
            ));
        }
        let device = Device {
            id: ep.id.clone(),
            ep,
            flow,
            name: props.description.clone(),
            sub_name: props.interface_name,
            description: props.description,
            glyph: glyph::for_device(props.form_factor, flow == Flow::Capture),
            is_default: false,
            is_comm_default: false,
            expanded: false,
            volume: percent(volume),
            muted,
            peak: 0.0,
            apps: Vec::new(),
        };
        self.audio.devices.push(device);
        let d = self.audio.devices.len() - 1;
        self.apply_customization(d);
        let id = self.audio.devices[d].id.clone();
        self.refresh_sessions(&id);
    }

    fn update_default_flags(&mut self) {
        let a = &mut self.audio;
        for d in &mut a.devices {
            let (default, comm) = if d.flow == Flow::Render {
                (&a.default_output, &a.comm_output)
            } else {
                (&a.default_input, &a.comm_input)
            };
            let was = d.is_default;
            d.is_default = default.as_deref().is_some_and(|id| same_id(id, &d.id));
            d.is_comm_default = comm.as_deref().is_some_and(|id| same_id(id, &d.id));
            if d.is_default && !was {
                d.expanded = true;
            }
        }
    }

    fn rebuild_lists(&mut self) {
        let general = &self.settings.general;
        for flow in [Flow::Render, Flow::Capture] {
            let mut list: Vec<&Device> = self
                .audio
                .devices
                .iter()
                .filter(|d| d.flow == flow && (d.is_default || !self.settings.is_hidden(&d.id)))
                .filter(|d| !general.show_only_default_device || d.is_default)
                .collect();
            list.sort_by(|a, b| {
                b.is_default
                    .cmp(&a.is_default)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            let ids = list.into_iter().map(|d| d.id.clone()).collect();
            if flow == Flow::Render {
                self.audio.outputs = ids;
            } else {
                self.audio.inputs = ids;
            }
        }
        self.audio_changed(true);
    }

    // ---- セッションの追従 ----

    pub fn refresh_all_sessions(&mut self) {
        let ids: Vec<String> = self.audio.devices.iter().map(|d| d.id.clone()).collect();
        for id in ids {
            self.refresh_sessions(&id);
        }
    }

    fn refresh_sessions(&mut self, device_id: &str) {
        let Some(d) = self.audio.index(device_id) else {
            return;
        };
        let (added, removed) = self.audio.devices[d].ep.refresh_sessions();
        for s in &removed {
            self.audio.infos.remove(&s.instance_id);
        }
        drop(removed);
        let mut need_route_refresh = false;
        for id in added {
            let Some(session) = self.audio.devices[d].ep.session(&id) else {
                continue;
            };
            let info = create_session_info(session);
            if !self.audio.initializing {
                need_route_refresh |= self.restore_from_memory(d, &id, &info);
            }
            self.audio.infos.insert(id, info);
        }
        let before: Vec<(String, usize)> = self.audio.devices[d]
            .apps
            .iter()
            .map(|a| (a.app_key.clone(), a.sessions.len()))
            .collect();
        self.regroup_device(d);
        let after: Vec<(String, usize)> = self.audio.devices[d]
            .apps
            .iter()
            .map(|a| (a.app_key.clone(), a.sessions.len()))
            .collect();
        if need_route_refresh {
            self.schedule_refresh_all();
        }
        let layout = before.iter().map(|b| &b.0).ne(after.iter().map(|a| &a.0));
        if layout || before != after {
            self.audio_changed(layout);
        }
    }

    /// デバイス上のセッションをアプリ単位にまとめ直し、行を増減させる。
    fn regroup_device(&mut self, d: usize) {
        let audio = &mut self.audio;
        let flow = audio.devices[d].flow;
        let device_id = audio.devices[d].id.clone();
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        let mut routed_here: HashSet<String> = HashSet::new();
        for session in &audio.devices[d].ep.sessions {
            let Some(info) = audio.infos.get(&session.instance_id) else {
                continue;
            };
            if flow == Flow::Capture && session.is_system {
                continue;
            }
            if !session.is_system
                && audio.routing.supported()
                && let Some(routed) = audio.routing.get(session.pid, flow)
                && audio.devices.iter().any(|x| same_id(&x.id, &routed))
            {
                // 別のデバイスに出力先を固定したアプリは、元のデバイスに残った古いセッションを出さない
                if !same_id(&routed, &device_id) {
                    continue;
                }
                routed_here.insert(info.app_key.to_lowercase());
            }
            match groups.iter_mut().find(|(k, _)| same_id(k, &info.app_key)) {
                Some((_, list)) => list.push(session.instance_id.clone()),
                None => groups.push((info.app_key.clone(), vec![session.instance_id.clone()])),
            }
        }
        let device = &mut audio.devices[d];
        device
            .apps
            .retain(|a| groups.iter().any(|(k, _)| same_id(k, &a.app_key)));
        let mut started = Vec::new();
        for (key, sessions) in groups {
            let index = match device.app_index(&key) {
                Some(i) => i,
                None => {
                    let info = &audio.infos[&sessions[0]];
                    let first = device.ep.session(&sessions[0]);
                    let is_system = first.is_some_and(|s| s.is_system);
                    let item = AppItem {
                        app_key: key.clone(),
                        display_name: info.display_name.clone(),
                        path: info.path.clone(),
                        is_system,
                        sessions: Vec::new(),
                        volume: first.map(|s| percent(s.volume())).unwrap_or(100),
                        muted: first.is_some_and(|s| s.muted()),
                        peak: 0.0,
                        active: false,
                        routed_name: None,
                        icon: info.path.as_deref().and_then(process::icon),
                    };
                    // システム音は最後、ほかは名前順
                    let pos = device
                        .apps
                        .iter()
                        .position(|a| {
                            (a.is_system && !item.is_system)
                                || (a.is_system == item.is_system
                                    && a.display_name.to_lowercase()
                                        > item.display_name.to_lowercase())
                        })
                        .unwrap_or(device.apps.len());
                    device.apps.insert(pos, item);
                    pos
                }
            };
            let active = sessions.iter().any(|id| {
                device
                    .ep
                    .session(id)
                    .is_some_and(|s| s.state == SessionState::Active)
            });
            let item = &mut device.apps[index];
            item.sessions = sessions;
            let was_active = item.active;
            item.active = active;
            item.routed_name = routed_here
                .contains(&key.to_lowercase())
                .then(|| device.name.clone());
            if !audio.initializing && !was_active && active && flow == Flow::Render {
                started.push(key);
            }
        }
        for key in started {
            self.fire_rules(AudioEvent::AppAudioStarted(key));
        }
    }

    /// 再生中かを取り直す。止まっていたものが鳴り始めたら true。
    fn refresh_active(&mut self, d: usize, a: usize) -> bool {
        let device = &mut self.audio.devices[d];
        let active = device.apps[a].sessions.iter().any(|id| {
            device
                .ep
                .session(id)
                .is_some_and(|s| s.state == SessionState::Active)
        });
        let was = device.apps[a].active;
        device.apps[a].active = active;
        !was && active
    }

    /// 覚えている音量などを新しいセッションに戻す。出力先を変えたら true。
    fn restore_from_memory(&mut self, d: usize, instance_id: &str, info: &SessionInfo) -> bool {
        // 記憶は出力側だけのもの。同じアプリのマイク側に出力の音量を当てない
        if self.audio.devices[d].flow == Flow::Capture {
            return false;
        }
        let Some(entry) = self
            .settings
            .volume_memory
            .restore_target(&info.app_key)
            .cloned()
        else {
            return false;
        };
        let Some(session) = self.audio.devices[d].ep.session(instance_id) else {
            return false;
        };
        if (session.volume() - entry.volume).abs() > VOLUME_TOLERANCE
            && let Err(e) = session.set_volume(entry.volume)
        {
            log::error(&format!("音量の復元に失敗: {}: {e}", info.display_name));
        }
        if session.muted() != entry.muted {
            let _ = session.set_muted(entry.muted);
        }
        let pid = session.pid;
        if self.settings.volume_memory.restore_output_device
            && let Some(target) = entry.output_device_id.as_deref()
            && self.audio.index(target).is_some()
            && !self
                .audio
                .routing
                .get(pid, Flow::Render)
                .is_some_and(|r| same_id(&r, target))
        {
            return self.audio.routing.set(pid, Flow::Render, Some(target));
        }
        false
    }

    fn record_memory(&mut self, d: usize, a: usize) {
        // 記憶はアプリ単位で出力と入力を区別しないので、入力側の値は記録しない
        let device = &self.audio.devices[d];
        if device.is_capture() {
            return;
        }
        let item = &device.apps[a];
        let (key, name, volume, muted) = (
            item.app_key.clone(),
            item.display_name.clone(),
            item.volume,
            item.muted,
        );
        if self
            .settings
            .volume_memory
            .record(&key, &name, volume as f32 / 100.0, muted)
        {
            self.schedule_save();
        }
    }

    // ---- ルール ----

    fn fire_rules(&mut self, event: AudioEvent) {
        if self.preview {
            return;
        }
        let matched = self
            .audio
            .rules
            .matches(&self.settings.rules, &event, Instant::now());
        for rule in matched {
            log::info(&format!("ルールを実行: {}", rule.name));
            match rule.action {
                RuleActionKind::SetDefaultOutput | RuleActionKind::SetDefaultInput => {
                    let Some(id) = rule.action_device_id.as_deref() else {
                        continue;
                    };
                    let Some(name) = self.audio.device(id).map(|d| d.name.clone()) else {
                        continue;
                    };
                    self.set_default_device(id);
                    self.show_osd(OsdMessage::new(
                        glyph::LIGHTNING,
                        format!("{}: {name}", rule.name),
                        None,
                    ));
                }
                RuleActionKind::ApplyProfile => {
                    if let Some(id) = rule.action_profile_id.as_deref() {
                        self.apply_profile_id(id);
                    }
                }
            }
        }
    }

    // ---- ダッキング ----

    pub fn update_ducking_timer(&mut self) {
        let ducking = &self.settings.ducking;
        let run = !self.preview && ducking.enabled && !ducking.trigger_apps.is_empty();
        if run != self.audio.ducking_running {
            self.audio.ducking_running = run;
            self.set_ducking_timer(run);
        }
        if !run && self.audio.ducking.is_ducked {
            let levels = self.audio.levels();
            let changes = self.audio.ducking.restore(&levels);
            self.audio.apply_volume_changes(changes);
            self.audio_changed(false);
        }
    }

    pub fn ducking_tick(&mut self) {
        let levels = self.audio.levels();
        let changes = self
            .audio
            .ducking
            .update(&self.settings.ducking, &levels, Instant::now());
        if !changes.is_empty() {
            self.audio.apply_volume_changes(changes);
            self.audio_changed(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn メーターは下がるときだけゆっくり() {
        assert_eq!(smooth(0.2, 0.5, 100, false), 0.5);
        assert!((smooth(0.5, 0.0, 100, false) - 0.46).abs() < 1e-6);
        assert_eq!(smooth(0.5, 1.0, 100, true), 0.46);
        assert_eq!(smooth(0.0, 1.0, 50, false), 0.5);
    }

    #[test]
    fn 音量の百分率() {
        assert_eq!(percent(0.504), 50);
        assert_eq!(percent(1.2), 100);
        assert_eq!(percent(-0.1), 0);
    }
}
