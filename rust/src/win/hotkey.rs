//! どのアプリを使っていても効くキー（RegisterHotKey）。

use std::collections::HashMap;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};

use crate::core::hotkey::HotkeyBinding;
use crate::log;

pub struct Hotkeys {
    hwnd: HWND,
    /// 登録した番号と、その設定の ID。
    registered: Vec<(i32, String)>,
    /// 設定の ID ごとの登録の結果（false = ほかのアプリが使っている）。
    pub results: HashMap<String, bool>,
    /// 最後に登録した設定（変わっていなければ登録し直さない）。
    applied: Option<Vec<HotkeyBinding>>,
    suspended: bool,
}

impl Hotkeys {
    pub fn new(hwnd: HWND) -> Hotkeys {
        Hotkeys {
            hwnd,
            registered: Vec::new(),
            results: HashMap::new(),
            applied: None,
            suspended: false,
        }
    }

    fn unregister_all(&mut self) {
        for (id, _) in self.registered.drain(..) {
            // SAFETY: 自分で登録した番号
            let _ = unsafe { UnregisterHotKey(Some(self.hwnd), id) };
        }
    }

    /// 設定どおりに登録し直す。設定が前と同じなら何もしない。
    pub fn apply(&mut self, bindings: &[HotkeyBinding]) {
        if self.suspended || self.applied.as_deref() == Some(bindings) {
            return;
        }
        self.unregister_all();
        self.results.clear();
        for (i, binding) in bindings.iter().enumerate() {
            if !binding.enabled || !binding.gesture().is_valid() {
                continue;
            }
            let id = i as i32 + 1;
            let mut modifiers = HOT_KEY_MODIFIERS(binding.modifiers.0);
            if !binding.action.repeats() {
                modifiers |= MOD_NOREPEAT;
            }
            // SAFETY: 自分のウィンドウに登録する
            let ok = unsafe { RegisterHotKey(Some(self.hwnd), id, modifiers, binding.virtual_key) }
                .is_ok();
            if ok {
                self.registered.push((id, binding.id.clone()));
            } else {
                log::info(&format!(
                    "ホットキー {} を登録できませんでした（ほかのアプリが使用中）",
                    binding.gesture()
                ));
            }
            self.results.insert(binding.id.clone(), ok);
        }
        self.applied = Some(bindings.to_vec());
    }

    /// キーの割り当てを録っている間は、すべて外す（押したキーで動いてしまわないように）。
    pub fn suspend(&mut self) {
        self.suspended = true;
        self.unregister_all();
        self.applied = None;
    }

    pub fn resume(&mut self, bindings: &[HotkeyBinding]) {
        self.suspended = false;
        self.apply(bindings);
    }

    /// WM_HOTKEY の番号から、設定の ID を引く。
    pub fn binding_id(&self, id: i32) -> Option<&str> {
        self.registered
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, b)| b.as_str())
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        self.unregister_all();
    }
}
