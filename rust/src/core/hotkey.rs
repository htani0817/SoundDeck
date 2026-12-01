//! ホットキーの組み合わせと割り当て。

use serde::de::{self, Deserializer};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};

/// 修飾キー。値は Win32 の MOD_ALT などと同じ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers(pub u32);

impl Modifiers {
    pub const NONE: Modifiers = Modifiers(0);
    pub const ALT: Modifiers = Modifiers(0x1);
    pub const CONTROL: Modifiers = Modifiers(0x2);
    pub const SHIFT: Modifiers = Modifiers(0x4);
    pub const WIN: Modifiers = Modifiers(0x8);

    const NAMES: [(Modifiers, &'static str); 4] = [
        (Self::ALT, "Alt"),
        (Self::CONTROL, "Control"),
        (Self::SHIFT, "Shift"),
        (Self::WIN, "Win"),
    ];

    pub fn contains(self, other: Modifiers) -> bool {
        self.0 & other.0 == other.0 && other.0 != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for Modifiers {
    type Output = Modifiers;
    fn bitor(self, rhs: Modifiers) -> Modifiers {
        Modifiers(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for Modifiers {
    fn bitor_assign(&mut self, rhs: Modifiers) {
        self.0 |= rhs.0;
    }
}

// C# 版の設定ファイルと同じ「"Alt, Control"」の形で読み書きする
impl Serialize for Modifiers {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0 == 0 {
            return serializer.serialize_str("None");
        }
        let names: Vec<&str> = Self::NAMES
            .iter()
            .filter(|(m, _)| self.contains(*m))
            .map(|(_, n)| *n)
            .collect();
        serializer.serialize_str(&names.join(", "))
    }
}

impl<'de> Deserialize<'de> for Modifiers {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::Number(n) => Ok(Modifiers(n.as_u64().unwrap_or(0) as u32 & 0xF)),
            serde_json::Value::String(s) => {
                let mut result = Modifiers::NONE;
                for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                    if part.eq_ignore_ascii_case("None") {
                        continue;
                    }
                    match Self::NAMES
                        .iter()
                        .find(|(_, n)| n.eq_ignore_ascii_case(part))
                    {
                        Some((m, _)) => result |= *m,
                        None => return Err(de::Error::custom(format!("不明な修飾キー: {part}"))),
                    }
                }
                Ok(result)
            }
            serde_json::Value::Null => Ok(Modifiers::NONE),
            _ => Err(de::Error::custom("修飾キーの形が違います")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HotkeyAction {
    #[default]
    ToggleFlyout,
    ToggleMicMute,
    DefaultVolumeUp,
    DefaultVolumeDown,
    ToggleDefaultMute,
    CycleDefaultOutput,
    ApplyProfile,
    OpenSettings,
}

impl HotkeyAction {
    /// 設定画面の選択肢の並び（C# 版と同じ）。
    pub const ALL: [(HotkeyAction, &'static str); 8] = [
        (HotkeyAction::ToggleMicMute, "マイクのミュート切り替え"),
        (HotkeyAction::ToggleFlyout, "フライアウトを開く・閉じる"),
        (HotkeyAction::DefaultVolumeUp, "既定デバイスの音量を上げる"),
        (
            HotkeyAction::DefaultVolumeDown,
            "既定デバイスの音量を下げる",
        ),
        (
            HotkeyAction::ToggleDefaultMute,
            "既定デバイスのミュート切り替え",
        ),
        (
            HotkeyAction::CycleDefaultOutput,
            "既定の出力デバイスを順に切り替え",
        ),
        (HotkeyAction::ApplyProfile, "プロファイルを適用"),
        (HotkeyAction::OpenSettings, "設定を開く"),
    ];

    pub fn label(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(a, _)| *a == self)
            .map(|(_, l)| *l)
            .unwrap_or("")
    }

    /// 音量の上げ下げは、押し続けると続けて変わる（キーリピートを受け取る）。
    pub fn repeats(self) -> bool {
        matches!(
            self,
            HotkeyAction::DefaultVolumeUp | HotkeyAction::DefaultVolumeDown
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HotkeyBinding {
    pub id: String,
    #[serde(deserialize_with = "super::lenient_enum")]
    pub action: HotkeyAction,
    /// ApplyProfile のときに使うプロファイル。
    pub profile_id: Option<String>,
    pub modifiers: Modifiers,
    /// Win32 の仮想キーコード。0 は未割り当て。
    pub virtual_key: u32,
    pub enabled: bool,
}

impl Default for HotkeyBinding {
    fn default() -> Self {
        Self {
            id: super::new_id(),
            action: HotkeyAction::ToggleFlyout,
            profile_id: None,
            modifiers: Modifiers::NONE,
            virtual_key: 0,
            enabled: true,
        }
    }
}

impl HotkeyBinding {
    pub fn gesture(&self) -> Gesture {
        Gesture {
            modifiers: self.modifiers,
            vk: self.virtual_key,
        }
    }

    pub fn defaults() -> Vec<HotkeyBinding> {
        let ctrl_alt = Modifiers::CONTROL | Modifiers::ALT;
        vec![
            HotkeyBinding {
                action: HotkeyAction::ToggleMicMute,
                modifiers: ctrl_alt,
                virtual_key: 'M' as u32,
                ..Default::default()
            },
            HotkeyBinding {
                action: HotkeyAction::ToggleFlyout,
                modifiers: ctrl_alt,
                virtual_key: 'V' as u32,
                ..Default::default()
            },
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Gesture {
    pub modifiers: Modifiers,
    pub vk: u32,
}

const VK_F1: u32 = 0x70;
const VK_F24: u32 = 0x87;

impl Gesture {
    /// 修飾キーなしで登録してよいのは F キーだけ（普段の入力を奪わないため）。
    pub fn is_valid(&self) -> bool {
        self.vk != 0
            && !is_modifier_key(self.vk)
            && (!self.modifiers.is_empty() || (VK_F1..=VK_F24).contains(&self.vk))
    }
}

pub fn is_modifier_key(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

impl std::fmt::Display for Gesture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.vk == 0 && self.modifiers.is_empty() {
            return f.write_str("未設定");
        }
        let mut parts: Vec<String> = Vec::with_capacity(5);
        for (m, name) in [
            (Modifiers::WIN, "Win"),
            (Modifiers::CONTROL, "Ctrl"),
            (Modifiers::ALT, "Alt"),
            (Modifiers::SHIFT, "Shift"),
        ] {
            if self.modifiers.contains(m) {
                parts.push(name.to_string());
            }
        }
        if self.vk != 0 {
            parts.push(key_name(self.vk));
        }
        f.write_str(&parts.join(" + "))
    }
}

pub fn key_name(vk: u32) -> String {
    match vk {
        0x41..=0x5A | 0x30..=0x39 => char::from_u32(vk).map(String::from).unwrap_or_default(),
        VK_F1..=VK_F24 => format!("F{}", vk - VK_F1 + 1),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x13 => "Pause".into(),
        0x1B => "Esc".into(),
        0x20 => "Space".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "←".into(),
        0x26 => "↑".into(),
        0x27 => "→".into(),
        0x28 => "↓".into(),
        0x2C => "PrintScreen".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x6A => "Num *".into(),
        0x6B => "Num +".into(),
        0x6D => "Num -".into(),
        0x6E => "Num .".into(),
        0x6F => "Num /".into(),
        0xAD => "VolumeMute".into(),
        0xAE => "VolumeDown".into(),
        0xAF => "VolumeUp".into(),
        0xB0 => "NextTrack".into(),
        0xB1 => "PrevTrack".into(),
        0xB3 => "PlayPause".into(),
        0xBA => ":".into(),
        0xBB => ";".into(),
        0xBC => ",".into(),
        0xBD => "-".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0xC0 => "@".into(),
        0xDB => "[".into(),
        0xDC => "\\".into(),
        0xDD => "]".into(),
        0xDE => "^".into(),
        0xE2 => "\\ (ろ)".into(),
        _ => format!("0x{vk:02X}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 修飾キーは文字列で読み書きする() {
        let m: Modifiers = serde_json::from_str("\"Alt, Control\"").unwrap();
        assert_eq!(m, Modifiers::ALT | Modifiers::CONTROL);
        assert_eq!(serde_json::to_string(&m).unwrap(), "\"Alt, Control\"");
        let none: Modifiers = serde_json::from_str("\"None\"").unwrap();
        assert_eq!(serde_json::to_string(&none).unwrap(), "\"None\"");
        let num: Modifiers = serde_json::from_str("6").unwrap();
        assert_eq!(num, Modifiers::CONTROL | Modifiers::SHIFT);
    }

    #[test]
    fn 修飾キーなしはfキーだけ有効() {
        assert!(
            Gesture {
                modifiers: Modifiers::NONE,
                vk: 0x70
            }
            .is_valid()
        );
        assert!(
            !Gesture {
                modifiers: Modifiers::NONE,
                vk: 'A' as u32
            }
            .is_valid()
        );
        assert!(
            Gesture {
                modifiers: Modifiers::CONTROL,
                vk: 'A' as u32
            }
            .is_valid()
        );
        assert!(
            !Gesture {
                modifiers: Modifiers::CONTROL,
                vk: 0x11
            }
            .is_valid()
        );
        assert!(!Gesture::default().is_valid());
    }

    #[test]
    fn 表示名() {
        let g = Gesture {
            modifiers: Modifiers::CONTROL | Modifiers::ALT,
            vk: 0x21,
        };
        assert_eq!(g.to_string(), "Ctrl + Alt + PageUp");
        assert_eq!(Gesture::default().to_string(), "未設定");
        assert_eq!(
            Gesture {
                modifiers: Modifiers::WIN | Modifiers::SHIFT,
                vk: 0
            }
            .to_string(),
            "Win + Shift"
        );
    }
}
