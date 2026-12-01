//! Windows 標準のポップアップメニュー（右クリックメニューと、選択肢の一覧）。

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, HMENU, MENU_ITEM_FLAGS, MF_CHECKED, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, PostMessageW, SetForegroundWindow, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTALIGN, TPM_RIGHTBUTTON, TPM_TOPALIGN,
    TRACK_POPUP_MENU_FLAGS, TrackPopupMenu, WM_NULL,
};
use windows::core::HSTRING;

use crate::app::App;

pub type Action = Box<dyn FnOnce(&mut App)>;

pub enum Item {
    Command {
        text: String,
        checked: bool,
        enabled: bool,
        action: Option<Action>,
    },
    Submenu {
        text: String,
        enabled: bool,
        items: Vec<Item>,
    },
    Separator,
}

/// メニューの中身。表示は App を借りていない所で行う（メニューの間も画面を描けるように）。
#[derive(Default)]
pub struct Menu {
    pub items: Vec<Item>,
}

/// メニューを出す位置の合わせ方。
#[derive(Clone, Copy)]
pub enum Align {
    /// 点の左上へ出す（通知領域）。
    BottomRight,
    /// 点の右下へ出す（ボタンの下）。
    TopLeft,
    /// 点の右上へ出す（ボタンの上）。
    BottomLeft,
    /// 点の左下へ出す（ボタンの下で右端をそろえる）。
    TopRight,
}

impl Menu {
    pub fn add(
        &mut self,
        text: impl Into<String>,
        action: impl FnOnce(&mut App) + 'static,
    ) -> &mut Self {
        self.items.push(Item::Command {
            text: text.into(),
            checked: false,
            enabled: true,
            action: Some(Box::new(action)),
        });
        self
    }

    pub fn add_checked(
        &mut self,
        text: impl Into<String>,
        checked: bool,
        action: impl FnOnce(&mut App) + 'static,
    ) {
        self.items.push(Item::Command {
            text: text.into(),
            checked,
            enabled: true,
            action: Some(Box::new(action)),
        });
    }

    /// チェックの有無と、押せるかどうかを両方決める項目。
    pub fn add_item(
        &mut self,
        text: impl Into<String>,
        checked: bool,
        enabled: bool,
        action: impl FnOnce(&mut App) + 'static,
    ) {
        self.items.push(Item::Command {
            text: text.into(),
            checked,
            enabled,
            action: Some(Box::new(action)),
        });
    }

    pub fn add_disabled(&mut self, text: impl Into<String>) {
        self.items.push(Item::Command {
            text: text.into(),
            checked: false,
            enabled: false,
            action: None,
        });
    }

    pub fn add_submenu(&mut self, text: impl Into<String>, enabled: bool, sub: Menu) {
        self.items.push(Item::Submenu {
            text: text.into(),
            enabled,
            items: sub.items,
        });
    }

    pub fn separator(&mut self) {
        self.items.push(Item::Separator);
    }

    /// メニューを出し、選ばれた項目の処理を返す（選ぶまで戻らない）。
    pub fn show(self, owner: HWND, at: POINT, align: Align) -> Option<Action> {
        let mut actions: Vec<Option<Action>> = Vec::new();
        // SAFETY: 作ったメニューは最後に破棄する（子メニューは親と一緒に消える）
        unsafe {
            let root = build(self.items, &mut actions).ok()?;
            // 前面にしておかないと、メニューの外をクリックしても閉じない
            let _ = SetForegroundWindow(owner);
            let flags = TPM_RIGHTBUTTON
                | TPM_RETURNCMD
                | match align {
                    Align::BottomRight => TPM_BOTTOMALIGN | TPM_RIGHTALIGN,
                    Align::TopLeft => TPM_TOPALIGN | TPM_LEFTALIGN,
                    Align::BottomLeft => TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                    Align::TopRight => TPM_TOPALIGN | TPM_RIGHTALIGN,
                };
            let command = TrackPopupMenu(
                root,
                TRACK_POPUP_MENU_FLAGS(flags.0),
                at.x,
                at.y,
                None,
                owner,
                None,
            )
            .0;
            let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(root);
            if command > 0 {
                actions.get_mut(command as usize - 1).and_then(Option::take)
            } else {
                None
            }
        }
    }
}

unsafe fn build(
    items: Vec<Item>,
    actions: &mut Vec<Option<Action>>,
) -> windows::core::Result<HMENU> {
    // SAFETY: 呼び出し側でメニューを破棄する
    unsafe {
        let menu = CreatePopupMenu()?;
        for item in items {
            match item {
                Item::Command {
                    text,
                    checked,
                    enabled,
                    action,
                } => {
                    actions.push(action);
                    let mut flags = MF_STRING;
                    if checked {
                        flags |= MF_CHECKED;
                    }
                    if !enabled {
                        flags |= MF_GRAYED;
                    }
                    AppendMenuW(menu, flags, actions.len(), &HSTRING::from(text))?;
                }
                Item::Submenu {
                    text,
                    enabled,
                    items,
                } => {
                    let child = build(items, actions)?;
                    let flags = MF_POPUP
                        | if enabled {
                            MENU_ITEM_FLAGS(0)
                        } else {
                            MF_GRAYED
                        };
                    AppendMenuW(menu, flags, child.0 as usize, &HSTRING::from(text))?;
                }
                Item::Separator => {
                    AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
                }
            }
        }
        Ok(menu)
    }
}
