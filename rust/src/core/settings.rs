//! settings.json に保存する設定。C# 版（1.x）と同じ形なので、そのまま読み書きできる。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::ducking::DuckingSettings;
use super::hotkey::HotkeyBinding;
use super::lenient_enum;
use super::memory::VolumeMemorySettings;
use super::profile::Profile;
use super::rules::AutomationRule;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AppTheme {
    /// Windows の設定（アプリ モード）に合わせる。
    #[default]
    System,
    Light,
    Dark,
}

/// 通知領域のアイコンとタスクバーのウィジェットのどちらを出すか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TrayDisplayMode {
    #[default]
    TrayIcon,
    Widget,
    Both,
}

/// ウィジェットをどのモニターのタスクバーに出すか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WidgetMonitorMode {
    #[default]
    All,
    Primary,
    Specific,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GeneralSettings {
    #[serde(deserialize_with = "lenient_enum")]
    pub theme: AppTheme,
    pub launch_at_startup: bool,
    pub show_peak_meters: bool,
    pub show_only_default_device: bool,
    /// 既定デバイスを切り替えるとき、通信デバイスも切り替える。
    pub switch_communications_device: bool,
    pub show_osd: bool,
    /// ホイール 1 段で変える音量（%）。
    pub scroll_step_percent: i32,
    #[serde(deserialize_with = "lenient_enum")]
    pub tray_display: TrayDisplayMode,
    #[serde(deserialize_with = "lenient_enum")]
    pub widget_monitor: WidgetMonitorMode,
    /// Specific のときのモニター（\\.\DISPLAY1 のようなデバイス名）。
    pub widget_monitor_device: Option<String>,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            theme: AppTheme::System,
            launch_at_startup: false,
            show_peak_meters: true,
            show_only_default_device: false,
            switch_communications_device: true,
            show_osd: true,
            scroll_step_percent: 2,
            tray_display: TrayDisplayMode::TrayIcon,
            widget_monitor: WidgetMonitorMode::All,
            widget_monitor_device: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DeviceCustomization {
    pub display_name: Option<String>,
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    pub schema_version: i32,
    /// 初回起動の案内を出したか。
    pub welcome_shown: bool,
    pub general: GeneralSettings,
    pub hotkeys: Vec<HotkeyBinding>,
    /// キーはデバイスの ID。表示名の変更や非表示の指定を持つ。
    pub devices: BTreeMap<String, DeviceCustomization>,
    pub volume_memory: VolumeMemorySettings,
    pub profiles: Vec<Profile>,
    pub rules: Vec<AutomationRule>,
    pub ducking: DuckingSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: 1,
            welcome_shown: false,
            general: GeneralSettings::default(),
            hotkeys: HotkeyBinding::defaults(),
            devices: BTreeMap::new(),
            volume_memory: VolumeMemorySettings::default(),
            profiles: Vec::new(),
            rules: Vec::new(),
            ducking: DuckingSettings::default(),
        }
    }
}

impl AppSettings {
    /// 読んだ直後に範囲外の値を直す（C# 版の Normalize と同じ）。
    pub fn normalize(&mut self) {
        self.ducking.duck_level_percent = self.ducking.duck_level_percent.clamp(0, 100);
        self.ducking.release_delay_ms = self.ducking.release_delay_ms.clamp(0, 60_000);
        self.general.scroll_step_percent = self.general.scroll_step_percent.clamp(1, 20);
    }

    /// デバイス ID の設定（大文字小文字を区別しない）。
    pub fn customization(&self, id: &str) -> Option<&DeviceCustomization> {
        self.devices.get(id).or_else(|| {
            self.devices
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(id))
                .map(|(_, v)| v)
        })
    }

    pub fn customization_mut(&mut self, id: &str) -> &mut DeviceCustomization {
        let key = self
            .devices
            .keys()
            .find(|k| k.eq_ignore_ascii_case(id))
            .cloned()
            .unwrap_or_else(|| id.to_string());
        self.devices.entry(key).or_default()
    }

    pub fn is_hidden(&self, id: &str) -> bool {
        self.customization(id).is_some_and(|c| c.hidden)
    }

    pub fn display_name(&self, id: &str) -> Option<&str> {
        self.customization(id)
            .and_then(|c| c.display_name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id.eq_ignore_ascii_case(id))
    }
}

/// 設定を JSON ファイルへ読み書きする。壊れたファイルは退避して既定値で起動する。
pub struct SettingsStore {
    pub path: PathBuf,
}

impl SettingsStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// 戻り値の 2 つめは、壊れていて退避したファイルの場所。
    pub fn load(&self) -> (AppSettings, Option<PathBuf>) {
        let Ok(bytes) = std::fs::read(&self.path) else {
            return (AppSettings::default(), None);
        };
        // BOM 付きでも読めるようにする
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim_start_matches('\u{feff}');
        match serde_json::from_str::<AppSettings>(text) {
            Ok(mut settings) => {
                settings.normalize();
                (settings, None)
            }
            Err(_) => {
                // 手で壊した設定でも起動できるよう、元ファイルを残して既定値に戻す
                let backup = broken_path(&self.path);
                let _ = std::fs::rename(&self.path, &backup);
                (AppSettings::default(), Some(backup))
            }
        }
    }

    pub fn save(&self, settings: &AppSettings) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(settings).map_err(std::io::Error::other)?;
        // 書き込み途中で落ちても元の設定が消えないよう、一時ファイル経由で置き換える
        let temp = self.path.with_extension("json.tmp");
        std::fs::write(&temp, json)?;
        std::fs::rename(&temp, &self.path)
    }
}

fn broken_path(path: &Path) -> PathBuf {
    let stamp = super::local_timestamp_compact();
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".broken-{stamp}"));
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::hotkey::{HotkeyAction, Modifiers};
    use crate::core::rules::{RuleActionKind, RuleTriggerKind};

    const CSHARP_JSON: &str = r##"{
  "schemaVersion": 1,
  "welcomeShown": true,
  "general": {
    "theme": "System",
    "launchAtStartup": true,
    "showPeakMeters": true,
    "showOnlyDefaultDevice": false,
    "switchCommunicationsDevice": true,
    "showOsd": true,
    "scrollStepPercent": 1,
    "trayDisplay": "Widget",
    "widgetMonitor": "Specific",
    "widgetMonitorDevice": "\\\\.\\DISPLAY1"
  },
  "hotkeys": [
    { "id": "db13bf18-e4f0-49e7-a005-408d63ed6385", "action": "ApplyProfile", "profileId": "0f0e2f6a-1111-2222-3333-444455556666",
      "modifiers": "Alt, Control", "virtualKey": 77, "enabled": true }
  ],
  "devices": { "{0.0.0.00000000}.{abc}": { "displayName": null, "hidden": true } },
  "volumeMemory": {
    "enabled": true,
    "restoreOutputDevice": true,
    "apps": {
      "c:\\program files\\app\\app.exe": { "displayName": "\u30a2\u30d7\u30ea", "volume": 0.53, "muted": false,
        "outputDeviceId": null, "lastUpdated": "2026-10-15T20:04:14.6816195+09:00" }
    },
    "excludedApps": [ "#process:x|y" ]
  },
  "profiles": [ { "id": "0f0e2f6a-1111-2222-3333-444455556666", "name": "夜", "defaultOutputId": "{0.0.0.00000000}.{abc}",
    "defaultInputId": null, "devices": [ { "deviceId": "{0.0.0.00000000}.{abc}", "volume": 0.2, "muted": false } ],
    "apps": [ { "appKey": "a", "displayName": "A", "volume": 1, "muted": null, "outputDeviceId": null } ] } ],
  "rules": [ { "id": "11111111-1111-2222-3333-444455556666", "name": "r", "enabled": true, "trigger": "AppAudioStarted",
    "triggerDeviceId": null, "triggerAppKey": "a", "action": "ApplyProfile", "actionDeviceId": null,
    "actionProfileId": "0f0e2f6a-1111-2222-3333-444455556666" } ],
  "ducking": { "enabled": false, "triggerApps": [], "duckLevelPercent": 130, "threshold": 0.005, "releaseDelayMs": 1500 }
}"##;

    #[test]
    fn csharp版の設定を読める() {
        let mut s: AppSettings = serde_json::from_str(CSHARP_JSON).unwrap();
        s.normalize();
        assert_eq!(s.general.tray_display, TrayDisplayMode::Widget);
        assert_eq!(s.general.widget_monitor, WidgetMonitorMode::Specific);
        assert_eq!(
            s.general.widget_monitor_device.as_deref(),
            Some("\\\\.\\DISPLAY1")
        );
        assert_eq!(s.general.scroll_step_percent, 1);
        assert_eq!(s.hotkeys[0].action, HotkeyAction::ApplyProfile);
        assert_eq!(s.hotkeys[0].modifiers, Modifiers::ALT | Modifiers::CONTROL);
        assert!(s.is_hidden("{0.0.0.00000000}.{ABC}"));
        let app = &s.volume_memory.apps["c:\\program files\\app\\app.exe"];
        assert_eq!(app.display_name, "アプリ");
        assert_eq!(app.volume, 0.53);
        assert_eq!(s.profiles[0].devices[0].volume, Some(0.2));
        assert_eq!(s.profiles[0].apps[0].muted, None);
        assert_eq!(s.rules[0].trigger, RuleTriggerKind::AppAudioStarted);
        assert_eq!(s.rules[0].action, RuleActionKind::ApplyProfile);
        assert_eq!(s.ducking.duck_level_percent, 100);
    }

    #[test]
    fn 書いた設定を読み直すと同じになる() {
        let s: AppSettings = serde_json::from_str(CSHARP_JSON).unwrap();
        let json = serde_json::to_string_pretty(&s).unwrap();
        assert!(json.contains("\"modifiers\": \"Alt, Control\""));
        assert!(json.contains("\"volume\": 0.53"));
        assert!(json.contains("\"lastUpdated\": \"2026-10-15T20:04:14.6816195+09:00\""));
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn 知らない値と欠けた項目は既定値にする() {
        let s: AppSettings = serde_json::from_str(
            r#"{"general":{"theme":"Purple","trayDisplay":7},"rules":[{"trigger":"X"}]}"#,
        )
        .unwrap();
        assert_eq!(s.general.theme, AppTheme::System);
        assert_eq!(s.general.tray_display, TrayDisplayMode::TrayIcon);
        assert!(s.general.show_osd);
        assert_eq!(s.hotkeys.len(), 2);
        assert!(s.rules[0].enabled);
    }

    #[test]
    fn 壊れた設定は退避して既定値で起動する() {
        let dir = std::env::temp_dir().join(format!("sounddeck-test-{}", crate::core::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, "{ broken").unwrap();
        let store = SettingsStore::new(path.clone());
        let (settings, backup) = store.load();
        assert_eq!(
            settings,
            AppSettings {
                hotkeys: settings.hotkeys.clone(),
                ..AppSettings::default()
            }
        );
        assert!(backup.unwrap().exists());
        assert!(!path.exists());
        store.save(&settings).unwrap();
        assert_eq!(store.load().0, settings);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
