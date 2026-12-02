//! 音の状態の表現（デバイスの向き・アプリの識別キー・スナップショット）。

/// 再生（出力）か録音（入力）か。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Render,
    Capture,
}

/// アプリを見分けるキー。音量の記憶・プロファイル・ルールで共通に使う。
pub mod app_keys {
    pub const SYSTEM_SOUNDS: &str = "#system-sounds";

    /// 実行ファイルのフルパス（小文字）。
    pub fn from_executable_path(path: &str) -> String {
        path.to_lowercase()
    }

    /// パスが取れないプロセス（保護されたもの）は名前で見分ける。
    pub fn from_process_name(name: &str) -> String {
        format!("#process:{}", name.to_lowercase())
    }
}

/// ID の比較（Windows のデバイス ID は大文字小文字が揺れることがある）。
pub fn same_id(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

pub fn same_opt(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => same_id(a, b),
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceState {
    pub id: String,
    pub flow: Flow,
    pub volume: f32,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    pub app_key: String,
    pub display_name: String,
    pub volume: f32,
    pub muted: bool,
    pub output_device_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub default_output: Option<String>,
    pub default_input: Option<String>,
    pub devices: Vec<DeviceState>,
    pub apps: Vec<AppState>,
}

/// プロファイルを当てるときの 1 つ 1 つの操作。
// 名前は C# 版の操作の名前に合わせている（すべて Set で始まる）
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    SetDefault {
        device_id: String,
        flow: Flow,
    },
    SetDeviceVolume {
        device_id: String,
        volume: Option<f32>,
        muted: Option<bool>,
    },
    SetAppState(AppStateCommand),
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppStateCommand {
    pub app_key: String,
    pub display_name: String,
    pub volume: Option<f32>,
    pub muted: Option<bool>,
    /// 出力先も変えるか（false なら output_device_id は使わない）。
    pub set_output: bool,
    pub output_device_id: Option<String>,
}
