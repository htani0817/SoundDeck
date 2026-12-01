//! Windows に依存しない部分（計算・設定・ホットキーの表現）。テストはここに書く。

pub mod ducking;
pub mod hotkey;
pub mod memory;
pub mod model;
pub mod profile;
pub mod rules;
pub mod settings;

use std::hash::{BuildHasher, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer};

/// GUID の形の ID（C# 版の Guid と同じ見た目）を作る。
pub fn new_id() -> String {
    // RandomState は作るたびに乱数の鍵を持つので、時刻と混ぜて 128 ビットにする
    let mut bytes = [0u8; 16];
    for (i, chunk) in bytes.chunks_mut(8).enumerate() {
        let mut hasher = std::hash::RandomState::new().build_hasher();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        hasher.write_u128(nanos);
        hasher.write_usize(i);
        chunk.copy_from_slice(&hasher.finish().to_le_bytes());
    }
    bytes[6] = (bytes[6] & 0x0F) | 0x40; // バージョン 4
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// 知らない値（文字列でも数値でも）は既定値にして読む列挙型。
pub fn lenient_enum<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// 「20261201153000」のような、ファイル名に使う現地時刻。
pub fn local_timestamp_compact() -> String {
    let t = local_time();
    format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}",
        t.0, t.1, t.2, t.3, t.4, t.5
    )
}

/// 「2026-12-01T12:34:56.7890000+00:00」の形の今の時刻（UTC）。C# の DateTimeOffset と同じ書き方。
pub fn utc_now_iso() -> String {
    #[cfg(windows)]
    let t = {
        // SAFETY: 引数なしで現在の時刻を返すだけ
        let st = unsafe { windows::Win32::System::SystemInformation::GetSystemTime() };
        (
            st.wYear,
            st.wMonth,
            st.wDay,
            st.wHour,
            st.wMinute,
            st.wSecond,
            st.wMilliseconds,
        )
    };
    #[cfg(not(windows))]
    let t = (1970u16, 1u16, 1u16, 0u16, 0u16, 0u16, 0u16);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}0000+00:00",
        t.0, t.1, t.2, t.3, t.4, t.5, t.6
    )
}

/// (年, 月, 日, 時, 分, 秒, ミリ秒) の現地時刻。Windows では GetLocalTime を使う。
pub fn local_time() -> (u16, u16, u16, u16, u16, u16, u16) {
    #[cfg(windows)]
    {
        // SAFETY: 引数なしで現在の時刻を返すだけ
        let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        (
            st.wYear,
            st.wMonth,
            st.wDay,
            st.wHour,
            st.wMinute,
            st.wSecond,
            st.wMilliseconds,
        )
    }
    #[cfg(not(windows))]
    {
        (1970, 1, 1, 0, 0, 0, 0)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn idはguidの形で毎回違う() {
        let a = super::new_id();
        let b = super::new_id();
        assert_eq!(a.len(), 36);
        assert_eq!(a.as_bytes()[14], b'4');
        assert_ne!(a, b);
    }
}
