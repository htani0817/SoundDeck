//! Segoe Fluent Icons の文字コード（C# 版の Glyphs と同じ）。

pub const VOLUME: char = '\u{E767}';
pub const MUTE: char = '\u{E74F}';
pub const VOLUME0: char = '\u{E992}';
pub const VOLUME1: char = '\u{E993}';
pub const VOLUME2: char = '\u{E994}';
pub const VOLUME3: char = '\u{E995}';
pub const SPEAKERS: char = '\u{E7F5}';
pub const HEADPHONES: char = '\u{E7F6}';
pub const HEADSET: char = '\u{E95B}';
pub const MICROPHONE: char = '\u{E720}';
pub const MICROPHONE_OFF: char = '\u{F781}';
pub const MONITOR: char = '\u{E7F4}';
pub const MONITORS: char = '\u{E7C4}';
pub const SETTINGS: char = '\u{E713}';
pub const MORE: char = '\u{E712}';
pub const SWITCH: char = '\u{E8AB}';
pub const INFO: char = '\u{E946}';
pub const HISTORY: char = '\u{E81C}';
pub const DELETE: char = '\u{E74D}';
pub const ADD: char = '\u{E710}';
pub const REMOVE: char = '\u{E738}';
pub const KEYBOARD: char = '\u{E765}';
pub const SLIDERS: char = '\u{E9E9}';
pub const LIGHTNING: char = '\u{E945}';
pub const OPEN_EXTERNAL: char = '\u{E8A7}';
pub const APP: char = '\u{E74C}';
pub const PROFILES: char = '\u{E8F1}';
pub const DUCKING: char = '\u{E993}';
pub const CHEVRON_DOWN: char = '\u{E70D}';
pub const CHEVRON_UP: char = '\u{E70E}';
pub const THEME: char = '\u{E790}';
pub const POWER: char = '\u{E7E8}';
pub const STEP: char = '\u{E962}';
pub const FOLDER: char = '\u{E8B7}';
pub const PIN: char = '\u{E718}';
pub const SAVE: char = '\u{E74E}';
pub const CANCEL: char = '\u{E711}';
pub const OSD: char = '\u{E7F4}';
pub const TIMER: char = '\u{E916}';

/// 音量に合わせたスピーカーの絵（Windows 11 のトレイと同じ段階）。
pub fn for_volume(percent: i32, muted: bool) -> char {
    if muted {
        MUTE
    } else if percent <= 0 {
        VOLUME0
    } else if percent < 34 {
        VOLUME1
    } else if percent < 67 {
        VOLUME2
    } else {
        VOLUME3
    }
}

pub fn for_microphone(muted: bool) -> char {
    if muted { MICROPHONE_OFF } else { MICROPHONE }
}

/// デバイスの形（EndpointFormFactor）に合わせた絵。
pub fn for_device(form_factor: u32, capture: bool) -> char {
    if capture {
        return MICROPHONE;
    }
    match form_factor {
        3 => HEADPHONES,
        5 | 6 => HEADSET,
        9 => MONITOR,
        _ => SPEAKERS,
    }
}
