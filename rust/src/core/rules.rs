//! 自動切替ルール（デバイスの接続・切断、アプリの再生開始をきっかけに動く）。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::lenient_enum;
use super::model::same_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RuleTriggerKind {
    #[default]
    DeviceConnected,
    DeviceDisconnected,
    AppAudioStarted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RuleActionKind {
    #[default]
    SetDefaultOutput,
    SetDefaultInput,
    ApplyProfile,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AutomationRule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    #[serde(deserialize_with = "lenient_enum")]
    pub trigger: RuleTriggerKind,
    pub trigger_device_id: Option<String>,
    pub trigger_app_key: Option<String>,
    #[serde(deserialize_with = "lenient_enum")]
    pub action: RuleActionKind,
    pub action_device_id: Option<String>,
    pub action_profile_id: Option<String>,
}

impl Default for AutomationRule {
    fn default() -> Self {
        Self {
            id: super::new_id(),
            name: String::new(),
            enabled: true,
            trigger: RuleTriggerKind::DeviceConnected,
            trigger_device_id: None,
            trigger_app_key: None,
            action: RuleActionKind::SetDefaultOutput,
            action_device_id: None,
            action_profile_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AudioEvent {
    DeviceConnected(String),
    DeviceDisconnected(String),
    AppAudioStarted(String),
}

/// 同じルールが短い間に何度も動かないよう、5 秒の間を空ける。
pub struct RuleEngine {
    last_fired: HashMap<String, Instant>,
    pub cooldown: Duration,
}

impl Default for RuleEngine {
    fn default() -> Self {
        Self {
            last_fired: HashMap::new(),
            cooldown: Duration::from_secs(5),
        }
    }
}

impl RuleEngine {
    pub fn matches(
        &mut self,
        rules: &[AutomationRule],
        event: &AudioEvent,
        now: Instant,
    ) -> Vec<AutomationRule> {
        let mut matched = Vec::new();
        for rule in rules {
            if !rule.enabled || !is_match(rule, event) {
                continue;
            }
            let key = rule.id.to_ascii_lowercase();
            if self
                .last_fired
                .get(&key)
                .is_some_and(|last| now.duration_since(*last) < self.cooldown)
            {
                continue;
            }
            self.last_fired.insert(key, now);
            matched.push(rule.clone());
        }
        matched
    }
}

fn is_match(rule: &AutomationRule, event: &AudioEvent) -> bool {
    let same = |expected: &Option<String>, actual: &str| {
        expected.as_deref().is_some_and(|e| same_id(e, actual))
    };
    match (rule.trigger, event) {
        (RuleTriggerKind::DeviceConnected, AudioEvent::DeviceConnected(id)) => {
            same(&rule.trigger_device_id, id)
        }
        (RuleTriggerKind::DeviceDisconnected, AudioEvent::DeviceDisconnected(id)) => {
            same(&rule.trigger_device_id, id)
        }
        (RuleTriggerKind::AppAudioStarted, AudioEvent::AppAudioStarted(key)) => {
            same(&rule.trigger_app_key, key)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn きっかけが合うルールだけを間を空けて返す() {
        let rule = AutomationRule {
            trigger: RuleTriggerKind::DeviceConnected,
            trigger_device_id: Some("DEV".into()),
            ..Default::default()
        };
        let disabled = AutomationRule {
            enabled: false,
            ..rule.clone()
        };
        let rules = vec![rule.clone(), disabled];
        let mut engine = RuleEngine::default();
        let t0 = Instant::now();
        assert_eq!(
            engine
                .matches(&rules, &AudioEvent::DeviceConnected("dev".into()), t0)
                .len(),
            1
        );
        assert!(
            engine
                .matches(
                    &rules,
                    &AudioEvent::DeviceConnected("dev".into()),
                    t0 + Duration::from_secs(4)
                )
                .is_empty()
        );
        assert!(
            engine
                .matches(
                    &rules,
                    &AudioEvent::DeviceDisconnected("dev".into()),
                    t0 + Duration::from_secs(6)
                )
                .is_empty()
        );
        assert_eq!(
            engine
                .matches(
                    &rules,
                    &AudioEvent::DeviceConnected("DEV".into()),
                    t0 + Duration::from_secs(6)
                )
                .len(),
            1
        );
    }
}
