//! アプリ音量の記憶（アプリごとの音量・ミュート・出力先を覚えて、次に鳴ったときに戻す）。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::model::{AppStateCommand, app_keys, same_opt};

const VOLUME_TOLERANCE: f32 = 0.005;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VolumeMemorySettings {
    pub enabled: bool,
    pub restore_output_device: bool,
    pub apps: BTreeMap<String, AppVolumeEntry>,
    pub excluded_apps: Vec<String>,
}

impl Default for VolumeMemorySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            restore_output_device: true,
            apps: BTreeMap::new(),
            excluded_apps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppVolumeEntry {
    pub display_name: String,
    pub volume: f32,
    pub muted: bool,
    pub output_device_id: Option<String>,
    /// C# 版と同じ ISO 8601 の文字列のまま持つ。
    pub last_updated: String,
}

impl Default for AppVolumeEntry {
    fn default() -> Self {
        Self {
            display_name: String::new(),
            volume: 1.0,
            muted: false,
            output_device_id: None,
            last_updated: String::new(),
        }
    }
}

impl VolumeMemorySettings {
    pub fn is_excluded(&self, app_key: &str) -> bool {
        self.excluded_apps
            .iter()
            .any(|k| k.eq_ignore_ascii_case(app_key))
    }

    pub fn is_tracked(&self, app_key: &str) -> bool {
        self.enabled && app_key != app_keys::SYSTEM_SOUNDS && !self.is_excluded(app_key)
    }

    pub fn restore_target(&self, app_key: &str) -> Option<&AppVolumeEntry> {
        if self.is_tracked(app_key) {
            self.apps.get(app_key)
        } else {
            None
        }
    }

    /// 音量とミュートを覚える。変わったら true（保存が要る）。
    pub fn record(&mut self, app_key: &str, display_name: &str, volume: f32, muted: bool) -> bool {
        if !self.is_tracked(app_key) {
            return false;
        }
        let entry = self.entry(app_key, display_name);
        if (entry.volume - volume).abs() <= VOLUME_TOLERANCE
            && entry.muted == muted
            && entry.display_name == display_name
        {
            return false;
        }
        entry.volume = volume;
        entry.muted = muted;
        entry.display_name = display_name.to_string();
        entry.last_updated = super::utc_now_iso();
        true
    }

    pub fn record_output(
        &mut self,
        app_key: &str,
        display_name: &str,
        device_id: Option<&str>,
    ) -> bool {
        if !self.is_tracked(app_key) || !self.restore_output_device {
            return false;
        }
        let entry = self.entry(app_key, display_name);
        if same_opt(entry.output_device_id.as_deref(), device_id) {
            return false;
        }
        entry.output_device_id = device_id.map(str::to_string);
        entry.last_updated = super::utc_now_iso();
        true
    }

    /// プロファイルの値を、動いていないアプリにも当てられるよう覚える。
    pub fn apply(&mut self, command: &AppStateCommand) -> bool {
        if !self.is_tracked(&command.app_key) {
            return false;
        }
        let restore_output = self.restore_output_device;
        let entry = self.entry(&command.app_key, &command.display_name);
        if let Some(v) = command.volume {
            entry.volume = v;
        }
        if let Some(m) = command.muted {
            entry.muted = m;
        }
        if command.set_output && restore_output {
            entry.output_device_id = command.output_device_id.clone();
        }
        entry.last_updated = super::utc_now_iso();
        true
    }

    pub fn set_excluded(&mut self, app_key: &str, excluded: bool) {
        self.excluded_apps
            .retain(|k| !k.eq_ignore_ascii_case(app_key));
        if excluded {
            self.excluded_apps.push(app_key.to_string());
            self.apps.remove(app_key);
        }
    }

    pub fn forget(&mut self, app_key: &str) -> bool {
        self.apps.remove(app_key).is_some()
    }

    fn entry(&mut self, app_key: &str, display_name: &str) -> &mut AppVolumeEntry {
        self.apps
            .entry(app_key.to_string())
            .or_insert_with(|| AppVolumeEntry {
                display_name: display_name.to_string(),
                last_updated: super::utc_now_iso(),
                ..Default::default()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 覚えて除外もできる() {
        let mut m = VolumeMemorySettings::default();
        assert!(m.record("a", "A", 0.5, false));
        assert!(!m.record("a", "A", 0.503, false));
        assert!(m.record_output("a", "A", Some("DEV")));
        assert!(!m.record_output("a", "A", Some("dev")));
        assert_eq!(m.restore_target("a").unwrap().volume, 0.5);
        assert!(!m.record(app_keys::SYSTEM_SOUNDS, "s", 0.1, false));
        // 除外は大文字小文字を区別しないが、記録のキーは区別する（C# 版と同じ）
        m.set_excluded("A", true);
        assert!(m.is_excluded("a"));
        assert!(m.apps.contains_key("a"));
        m.set_excluded("a", true);
        assert!(m.restore_target("a").is_none());
        assert!(!m.record("a", "A", 0.2, false));
        m.set_excluded("a", false);
        assert!(m.record("a", "A", 0.2, false));
    }
}
