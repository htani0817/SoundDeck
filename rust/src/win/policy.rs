//! 既定デバイスの切り替え（IPolicyConfig）と、アプリごとの出力先（AudioPolicyConfig）。
//! どちらも公開されていない API なので、関数表（vtable）の位置を決めて直接呼ぶ。C# 版と同じ位置。

use std::ffi::c_void;

use windows::Win32::Media::Audio::{ERole, eCommunications, eConsole, eMultimedia};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR};

use crate::core::model::Flow;

/// 呼び出しの役割（Windows の ERole と同じ並び）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Console,
    Multimedia,
    Communications,
}

impl Role {
    pub fn native(self) -> ERole {
        match self {
            Role::Console => eConsole,
            Role::Multimedia => eMultimedia,
            Role::Communications => eCommunications,
        }
    }
}

const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870AF99C_171D_4F9E_AF0D_E63DF40C2BC9);
const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xF8679F50_850A_41CF_9C72_430F290290C8);
/// IUnknown(3) のあとの 11 番目（SetDefaultEndpoint）。
const SET_DEFAULT_ENDPOINT_SLOT: usize = 13;

/// 既定のデバイスにする。
pub fn set_default(device_id: &str, roles: &[Role]) -> windows::core::Result<()> {
    // SAFETY: 作ったオブジェクトの関数表を、決めた位置の形で呼ぶ
    unsafe {
        let unknown: IUnknown = CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)?;
        let mut policy = std::ptr::null_mut();
        unknown.query(&IID_POLICY_CONFIG, &mut policy).ok()?;
        let id = HSTRING::from(device_id);
        let vtable = *(policy as *const *const usize);
        let f: extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT =
            std::mem::transmute(*vtable.add(SET_DEFAULT_ENDPOINT_SLOT));
        let mut result = Ok(());
        for role in roles {
            let hr = f(policy, PCWSTR(id.as_ptr()), role.native());
            if hr.is_err() {
                result = Err(hr.into());
            }
        }
        // 取り出したポインタの分を返す
        let _ = IUnknown::from_raw(policy);
        result
    }
}

const MMDEVAPI_PREFIX: &str = "\\\\?\\SWD#MMDEVAPI#";
const RENDER_SUFFIX: &str = "#{e6327cad-dcec-4949-ae8a-991e976a79d2}";
const CAPTURE_SUFFIX: &str = "#{2eef81be-33fa-4800-9670-1cd474972c3f}";
const FACTORY_IID: GUID = GUID::from_u128(0xab3d4648_e242_459f_b02f_541c70306324);
// IUnknown(3) + IInspectable(3) + 使わない 19 個のあと
const SET_SLOT: usize = 25;
const GET_SLOT: usize = 26;

/// アプリごとの出力先・入力元（Windows の「アプリの音量とデバイスの基本設定」と同じ機能）。
pub struct Routing {
    factory: Option<IUnknown>,
}

impl Routing {
    pub fn new() -> Routing {
        // SAFETY: クラス名の文字列は呼び出しの間生きている
        let factory = unsafe {
            RoGetActivationFactory::<IUnknown>(&HSTRING::from(
                "Windows.Media.Internal.AudioPolicyConfig",
            ))
            .ok()
            .and_then(|f| {
                let mut raw = std::ptr::null_mut();
                f.query(&FACTORY_IID, &mut raw).ok().ok()?;
                Some(IUnknown::from_raw(raw))
            })
        };
        Routing { factory }
    }

    pub fn supported(&self) -> bool {
        self.factory.is_some()
    }

    /// プロセスの出力先（入力元）を指定する。None で「既定に従う」に戻す。
    pub fn set(&self, pid: u32, flow: Flow, device_id: Option<&str>) -> bool {
        let Some(factory) = &self.factory else {
            return false;
        };
        let policy_id = device_id.map(|id| HSTRING::from(to_policy_id(id, flow)));
        let raw: *mut c_void = policy_id.as_ref().map_or(std::ptr::null_mut(), |h| {
            // SAFETY: HSTRING の中身は HSTRING ハンドルそのもの
            unsafe { std::mem::transmute_copy::<HSTRING, *mut c_void>(h) }
        });
        let mut ok = true;
        // SAFETY: 決めた位置の関数を決めた形で呼ぶ
        unsafe {
            let this = factory.as_raw();
            let vtable = *(this as *const *const usize);
            let f: extern "system" fn(*mut c_void, u32, i32, i32, *mut c_void) -> HRESULT =
                std::mem::transmute(*vtable.add(SET_SLOT));
            for role in [Role::Console, Role::Multimedia] {
                ok &= f(this, pid, native_flow(flow), role.native().0, raw).is_ok();
            }
        }
        ok
    }

    /// プロセスに指定されている出力先（入力元）。指定がなければ None。
    pub fn get(&self, pid: u32, flow: Flow) -> Option<String> {
        let factory = self.factory.as_ref()?;
        // SAFETY: 決めた位置の関数を決めた形で呼び、返った HSTRING は HSTRING に包んで解放する
        unsafe {
            let this = factory.as_raw();
            let vtable = *(this as *const *const usize);
            let f: extern "system" fn(*mut c_void, u32, i32, i32, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*vtable.add(GET_SLOT));
            let mut out: *mut c_void = std::ptr::null_mut();
            let hr = f(
                this,
                pid,
                native_flow(flow),
                Role::Multimedia.native().0,
                &mut out,
            );
            if hr.is_err() || out.is_null() {
                return None;
            }
            let text: HSTRING = std::mem::transmute(out);
            from_policy_id(&text.to_string_lossy())
        }
    }
}

fn native_flow(flow: Flow) -> i32 {
    match flow {
        Flow::Render => 0,
        Flow::Capture => 1,
    }
}

fn to_policy_id(device_id: &str, flow: Flow) -> String {
    format!(
        "{MMDEVAPI_PREFIX}{device_id}{}",
        if flow == Flow::Render {
            RENDER_SUFFIX
        } else {
            CAPTURE_SUFFIX
        }
    )
}

fn from_policy_id(policy_id: &str) -> Option<String> {
    if policy_id.is_empty() {
        return None;
    }
    let prefix_len = MMDEVAPI_PREFIX.len();
    if policy_id.len() < prefix_len
        || !policy_id[..prefix_len].eq_ignore_ascii_case(MMDEVAPI_PREFIX)
    {
        return Some(policy_id.to_string());
    }
    let body = &policy_id[prefix_len..];
    match body.rfind('#') {
        Some(hash) if hash > 0 => Some(body[..hash].to_string()),
        _ => Some(body.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ポリシーidとデバイスidの変換() {
        let id = "{0.0.0.00000000}.{abc}";
        let policy = to_policy_id(id, Flow::Render);
        assert!(policy.starts_with("\\\\?\\SWD#MMDEVAPI#{0.0.0"));
        assert_eq!(from_policy_id(&policy).as_deref(), Some(id));
        assert_eq!(from_policy_id(""), None);
        assert_eq!(from_policy_id("other").as_deref(), Some("other"));
    }
}
