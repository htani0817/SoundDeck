//! ダッキング（決めたアプリが鳴っている間、ほかのアプリの音量を下げる）。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DuckingSettings {
    pub enabled: bool,
    /// きっかけにするアプリのキー。
    pub trigger_apps: Vec<String>,
    /// 下げている間の音量（元の音量に対する %）。
    pub duck_level_percent: i32,
    /// 「鳴っている」とみなすピークの大きさ（0〜1）。
    pub threshold: f32,
    pub release_delay_ms: i32,
}

impl Default for DuckingSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            trigger_apps: Vec::new(),
            duck_level_percent: 30,
            threshold: 0.01,
            release_delay_ms: 1500,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionLevel {
    pub session_id: String,
    pub app_key: String,
    pub peak: f32,
    pub volume: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VolumeChange {
    pub session_id: String,
    pub volume: f32,
}

#[derive(Default)]
pub struct DuckingController {
    /// 下げたセッションの元の音量。
    originals: HashMap<String, f32>,
    last_trigger: Option<Instant>,
    pub is_ducked: bool,
}

impl DuckingController {
    pub fn forget_session(&mut self, session_id: &str) {
        self.originals.remove(session_id);
    }

    pub fn update(
        &mut self,
        settings: &DuckingSettings,
        sessions: &[SessionLevel],
        now: Instant,
    ) -> Vec<VolumeChange> {
        if !settings.enabled || settings.trigger_apps.is_empty() {
            return if self.is_ducked {
                self.restore(sessions)
            } else {
                Vec::new()
            };
        }
        let is_trigger = |key: &str| {
            settings
                .trigger_apps
                .iter()
                .any(|t| t.eq_ignore_ascii_case(key))
        };
        let active = sessions
            .iter()
            .any(|s| is_trigger(&s.app_key) && s.peak >= settings.threshold);
        if active {
            self.last_trigger = Some(now);
            self.is_ducked = true;
        } else if self.is_ducked
            && self.last_trigger.is_none_or(|t| {
                now.duration_since(t)
                    >= Duration::from_millis(settings.release_delay_ms.max(0) as u64)
            })
        {
            return self.restore(sessions);
        }
        if !self.is_ducked {
            return Vec::new();
        }
        // 消えたセッションの記録は捨てる
        let alive: HashSet<&str> = sessions.iter().map(|s| s.session_id.as_str()).collect();
        self.originals.retain(|id, _| alive.contains(id.as_str()));
        // 下げ中に新しく出てきたセッションも下げる
        let ratio = settings.duck_level_percent as f32 / 100.0;
        let mut changes = Vec::new();
        for s in sessions {
            if is_trigger(&s.app_key) || self.originals.contains_key(&s.session_id) {
                continue;
            }
            self.originals.insert(s.session_id.clone(), s.volume);
            changes.push(VolumeChange {
                session_id: s.session_id.clone(),
                volume: s.volume * ratio,
            });
        }
        changes
    }

    pub fn restore(&mut self, sessions: &[SessionLevel]) -> Vec<VolumeChange> {
        let alive: HashSet<&str> = sessions.iter().map(|s| s.session_id.as_str()).collect();
        let changes = self
            .originals
            .drain()
            .filter(|(id, _)| alive.contains(id.as_str()))
            .map(|(session_id, volume)| VolumeChange { session_id, volume })
            .collect();
        self.is_ducked = false;
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(id: &str, key: &str, peak: f32, volume: f32) -> SessionLevel {
        SessionLevel {
            session_id: id.into(),
            app_key: key.into(),
            peak,
            volume,
        }
    }

    #[test]
    fn 鳴っている間は下げて待ってから戻す() {
        let settings = DuckingSettings {
            enabled: true,
            trigger_apps: vec!["voice".into()],
            duck_level_percent: 20,
            threshold: 0.01,
            release_delay_ms: 1000,
        };
        let mut c = DuckingController::default();
        let t0 = Instant::now();
        let loud = [level("v", "voice", 0.5, 1.0), level("m", "music", 0.3, 0.5)];
        let changes = c.update(&settings, &loud, t0);
        assert_eq!(
            changes,
            vec![VolumeChange {
                session_id: "m".into(),
                volume: 0.1
            }]
        );
        assert!(c.update(&settings, &loud, t0).is_empty());
        let quiet = [level("v", "voice", 0.0, 1.0), level("m", "music", 0.3, 0.1)];
        assert!(
            c.update(&settings, &quiet, t0 + Duration::from_millis(500))
                .is_empty()
        );
        let back = c.update(&settings, &quiet, t0 + Duration::from_millis(1100));
        assert_eq!(
            back,
            vec![VolumeChange {
                session_id: "m".into(),
                volume: 0.5
            }]
        );
        assert!(!c.is_ducked);
    }
}
