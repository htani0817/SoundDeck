//! プロファイル（既定デバイス・デバイス音量・アプリ音量のまとめ）と、当てるときの差分計算。

use serde::{Deserialize, Serialize};

use super::model::{AppStateCommand, Command, Flow, Snapshot, app_keys, same_id, same_opt};

const VOLUME_TOLERANCE: f32 = 0.005;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub default_output_id: Option<String>,
    pub default_input_id: Option<String>,
    pub devices: Vec<ProfileDevice>,
    pub apps: Vec<ProfileApp>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            id: super::new_id(),
            name: String::new(),
            default_output_id: None,
            default_input_id: None,
            devices: Vec::new(),
            apps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProfileDevice {
    pub device_id: String,
    pub volume: Option<f32>,
    pub muted: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProfileApp {
    pub app_key: String,
    pub display_name: String,
    pub volume: Option<f32>,
    pub muted: Option<bool>,
    pub output_device_id: Option<String>,
}

impl Profile {
    /// 今の状態をプロファイルにする。システム音は入れない。
    pub fn capture(name: &str, snapshot: &Snapshot) -> Profile {
        Profile {
            name: name.to_string(),
            default_output_id: snapshot.default_output.clone(),
            default_input_id: snapshot.default_input.clone(),
            devices: snapshot
                .devices
                .iter()
                .map(|d| ProfileDevice {
                    device_id: d.id.clone(),
                    volume: Some(d.volume),
                    muted: Some(d.muted),
                })
                .collect(),
            apps: snapshot
                .apps
                .iter()
                .filter(|a| a.app_key != app_keys::SYSTEM_SOUNDS)
                .map(|a| ProfileApp {
                    app_key: a.app_key.clone(),
                    display_name: a.display_name.clone(),
                    volume: Some(a.volume),
                    muted: Some(a.muted),
                    output_device_id: a.output_device_id.clone(),
                })
                .collect(),
            ..Default::default()
        }
    }

    /// 今の状態との差分だけを操作の列にする。
    pub fn plan(&self, current: &Snapshot) -> Vec<Command> {
        let mut commands = Vec::new();
        let device = |id: &str| current.devices.iter().find(|d| same_id(&d.id, id));
        if let Some(output) = &self.default_output_id
            && !same_opt(Some(output), current.default_output.as_deref())
            && device(output).is_some_and(|d| d.flow == Flow::Render)
        {
            commands.push(Command::SetDefault {
                device_id: output.clone(),
                flow: Flow::Render,
            });
        }
        if let Some(input) = &self.default_input_id
            && !same_opt(Some(input), current.default_input.as_deref())
            && device(input).is_some_and(|d| d.flow == Flow::Capture)
        {
            commands.push(Command::SetDefault {
                device_id: input.clone(),
                flow: Flow::Capture,
            });
        }
        for entry in &self.devices {
            let Some(state) = device(&entry.device_id) else {
                continue;
            };
            let volume = entry
                .volume
                .filter(|v| (v - state.volume).abs() > VOLUME_TOLERANCE);
            let muted = entry.muted.filter(|m| *m != state.muted);
            if volume.is_some() || muted.is_some() {
                commands.push(Command::SetDeviceVolume {
                    device_id: entry.device_id.clone(),
                    volume,
                    muted,
                });
            }
        }
        for entry in &self.apps {
            // 出力先に指定したデバイスが今は無いなら、出力先は触らない
            let output_available = entry
                .output_device_id
                .as_deref()
                .is_none_or(|id| device(id).is_some());
            let Some(state) = current
                .apps
                .iter()
                .find(|a| same_id(&a.app_key, &entry.app_key))
            else {
                // 動いていないアプリも、次に音を出したときのために覚えさせる
                commands.push(Command::SetAppState(AppStateCommand {
                    app_key: entry.app_key.clone(),
                    display_name: entry.display_name.clone(),
                    volume: entry.volume,
                    muted: entry.muted,
                    set_output: output_available,
                    output_device_id: entry.output_device_id.clone(),
                }));
                continue;
            };
            let volume = entry
                .volume
                .filter(|v| (v - state.volume).abs() > VOLUME_TOLERANCE);
            let muted = entry.muted.filter(|m| *m != state.muted);
            let set_output = output_available
                && !same_opt(
                    entry.output_device_id.as_deref(),
                    state.output_device_id.as_deref(),
                );
            if volume.is_some() || muted.is_some() || set_output {
                commands.push(Command::SetAppState(AppStateCommand {
                    app_key: entry.app_key.clone(),
                    display_name: entry.display_name.clone(),
                    volume,
                    muted,
                    set_output,
                    output_device_id: entry.output_device_id.clone(),
                }));
            }
        }
        commands
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::{AppState, DeviceState};

    fn snapshot() -> Snapshot {
        Snapshot {
            default_output: Some("OUT1".into()),
            default_input: Some("IN1".into()),
            devices: vec![
                DeviceState {
                    id: "OUT1".into(),
                    flow: Flow::Render,
                    volume: 0.5,
                    muted: false,
                },
                DeviceState {
                    id: "OUT2".into(),
                    flow: Flow::Render,
                    volume: 0.3,
                    muted: false,
                },
                DeviceState {
                    id: "IN1".into(),
                    flow: Flow::Capture,
                    volume: 0.8,
                    muted: false,
                },
            ],
            apps: vec![
                AppState {
                    app_key: "a".into(),
                    display_name: "A".into(),
                    volume: 1.0,
                    muted: false,
                    output_device_id: None,
                },
                AppState {
                    app_key: app_keys::SYSTEM_SOUNDS.into(),
                    display_name: "システム音".into(),
                    volume: 1.0,
                    muted: false,
                    output_device_id: None,
                },
            ],
        }
    }

    #[test]
    fn 取り込むとシステム音は入らない() {
        let p = Profile::capture("x", &snapshot());
        assert_eq!(p.apps.len(), 1);
        assert_eq!(p.devices.len(), 3);
        assert!(p.plan(&snapshot()).is_empty());
    }

    #[test]
    fn 差分だけを操作にする() {
        let mut p = Profile::capture("x", &snapshot());
        p.default_output_id = Some("out2".into());
        p.default_input_id = Some("OUT2".into()); // 向きが違うので無視
        p.devices[0].volume = Some(0.502); // 誤差の範囲
        p.devices[1].muted = Some(true);
        p.apps[0].output_device_id = Some("GONE".into()); // 無いデバイスなので出力先は触らない
        p.apps.push(ProfileApp {
            app_key: "b".into(),
            display_name: "B".into(),
            volume: Some(0.4),
            ..Default::default()
        });
        let commands = p.plan(&snapshot());
        assert_eq!(
            commands,
            vec![
                Command::SetDefault {
                    device_id: "out2".into(),
                    flow: Flow::Render
                },
                Command::SetDeviceVolume {
                    device_id: "OUT2".into(),
                    volume: None,
                    muted: Some(true)
                },
                Command::SetAppState(AppStateCommand {
                    app_key: "b".into(),
                    display_name: "B".into(),
                    volume: Some(0.4),
                    muted: None,
                    set_output: true,
                    output_device_id: None,
                }),
            ]
        );
    }
}
