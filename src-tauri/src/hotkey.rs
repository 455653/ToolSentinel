//! T15: Configurable Windows global hotkey manager with conflict detection,
//! rebinding, persistence in SQLite preferences, and tray fallback guidance.

use crate::catalog::db::CatalogDb;
use crate::model::IpcError;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

const PREF_GLOBAL_HOTKEY: &str = "ui.global_hotkey";
pub const DEFAULT_HOTKEY: &str = "Alt+Shift+Space";
pub const TRAY_FALLBACK_HINT: &str =
    "热键冲突或未启用时，可随时通过系统托盘菜单或点击桌宠/悬浮球唤起快捷面板。";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyConfig {
    pub enabled: bool,
    pub shortcut: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            shortcut: DEFAULT_HOTKEY.to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyState {
    pub enabled: bool,
    pub shortcut: String,
    /// `"active"` | `"disabled"` | `"conflict"` | `"invalid"` | `"unsupported"`
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_reason: Option<String>,
    pub fallback_hint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub modifiers: u32,
    pub vk: u32,
}

#[cfg(windows)]
mod win_consts {
    pub use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, VK_BACK, VK_DELETE, VK_DOWN,
        VK_END, VK_ESCAPE, VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_F10,
        VK_F11, VK_F12, VK_HOME, VK_INSERT, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT,
        VK_SPACE, VK_TAB, VK_UP,
    };
}

#[cfg(not(windows))]
mod win_consts {
    pub const MOD_ALT: u32 = 0x0001;
    pub const MOD_CONTROL: u32 = 0x0002;
    pub const MOD_SHIFT: u32 = 0x0004;
    pub const MOD_WIN: u32 = 0x0008;
    pub const MOD_NOREPEAT: u32 = 0x4000;
    pub const VK_SPACE: u16 = 0x20;
    pub const VK_RETURN: u16 = 0x0D;
    pub const VK_TAB: u16 = 0x09;
    pub const VK_ESCAPE: u16 = 0x1B;
    pub const VK_BACK: u16 = 0x08;
    pub const VK_DELETE: u16 = 0x2E;
    pub const VK_INSERT: u16 = 0x2D;
    pub const VK_HOME: u16 = 0x24;
    pub const VK_END: u16 = 0x23;
    pub const VK_PRIOR: u16 = 0x21;
    pub const VK_NEXT: u16 = 0x22;
    pub const VK_LEFT: u16 = 0x25;
    pub const VK_UP: u16 = 0x26;
    pub const VK_RIGHT: u16 = 0x27;
    pub const VK_DOWN: u16 = 0x28;
    pub const VK_F1: u16 = 0x70;
    pub const VK_F2: u16 = 0x71;
    pub const VK_F3: u16 = 0x72;
    pub const VK_F4: u16 = 0x73;
    pub const VK_F5: u16 = 0x74;
    pub const VK_F6: u16 = 0x75;
    pub const VK_F7: u16 = 0x76;
    pub const VK_F8: u16 = 0x77;
    pub const VK_F9: u16 = 0x78;
    pub const VK_F10: u16 = 0x79;
    pub const VK_F11: u16 = 0x7A;
    pub const VK_F12: u16 = 0x7B;
}

/// Parse a human-readable shortcut such as `"Alt+Shift+Space"` or `"Ctrl+Alt+K"`.
pub fn parse_shortcut(raw: &str) -> Result<ParsedHotkey, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("快捷键不能为空。".to_string());
    }

    let mut modifiers = 0u32;
    let mut key_token: Option<String> = None;

    for part in trimmed
        .split('+')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
    {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers |= win_consts::MOD_CONTROL,
            "alt" => modifiers |= win_consts::MOD_ALT,
            "shift" => modifiers |= win_consts::MOD_SHIFT,
            "win" | "super" | "meta" => modifiers |= win_consts::MOD_WIN,
            other => {
                if key_token.is_some() {
                    return Err(format!("快捷键包含多个主键：{trimmed}"));
                }
                key_token = Some(other.to_string());
            }
        }
    }

    if modifiers == 0 {
        return Err("全局快捷键至少需要包含一个修饰键（Ctrl / Alt / Shift / Win）。".to_string());
    }

    let key = key_token.ok_or_else(|| "快捷键缺少主键（例如 Space、K、F9）。".to_string())?;
    let vk: u32 = match key.as_str() {
        "space" => win_consts::VK_SPACE as u32,
        "enter" | "return" => win_consts::VK_RETURN as u32,
        "tab" => win_consts::VK_TAB as u32,
        "esc" | "escape" => win_consts::VK_ESCAPE as u32,
        "backspace" => win_consts::VK_BACK as u32,
        "delete" | "del" => win_consts::VK_DELETE as u32,
        "insert" | "ins" => win_consts::VK_INSERT as u32,
        "home" => win_consts::VK_HOME as u32,
        "end" => win_consts::VK_END as u32,
        "pageup" => win_consts::VK_PRIOR as u32,
        "pagedown" => win_consts::VK_NEXT as u32,
        "left" => win_consts::VK_LEFT as u32,
        "up" => win_consts::VK_UP as u32,
        "right" => win_consts::VK_RIGHT as u32,
        "down" => win_consts::VK_DOWN as u32,
        "f1" => win_consts::VK_F1 as u32,
        "f2" => win_consts::VK_F2 as u32,
        "f3" => win_consts::VK_F3 as u32,
        "f4" => win_consts::VK_F4 as u32,
        "f5" => win_consts::VK_F5 as u32,
        "f6" => win_consts::VK_F6 as u32,
        "f7" => win_consts::VK_F7 as u32,
        "f8" => win_consts::VK_F8 as u32,
        "f9" => win_consts::VK_F9 as u32,
        "f10" => win_consts::VK_F10 as u32,
        "f11" => win_consts::VK_F11 as u32,
        "f12" => win_consts::VK_F12 as u32,
        single if single.len() == 1 => {
            let b = single.as_bytes()[0].to_ascii_uppercase();
            if b.is_ascii_alphanumeric() {
                b as u32
            } else {
                return Err(format!("不支持的主键字符：{single}"));
            }
        }
        other => return Err(format!("不支持的主键名称：{other}")),
    };

    Ok(ParsedHotkey {
        modifiers: modifiers | win_consts::MOD_NOREPEAT,
        vk,
    })
}

pub fn load_hotkey_config(catalog: &CatalogDb) -> HotkeyConfig {
    catalog
        .get_preference(PREF_GLOBAL_HOTKEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<HotkeyConfig>(&raw).ok())
        .unwrap_or_default()
}

pub fn save_hotkey_config(catalog: &CatalogDb, cfg: &HotkeyConfig) -> Result<(), IpcError> {
    let json = serde_json::to_string(cfg)
        .map_err(|e| IpcError::new("SERIALIZE_ERROR", e.to_string(), false))?;
    catalog
        .set_preference(PREF_GLOBAL_HOTKEY, &json)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyRegError {
    Conflict(String),
    Unsupported(String),
}

pub trait ActiveHotkeyHandle: Send {
    fn unregister(&mut self);
}

pub trait HotkeyBackend: Send + Sync {
    fn register(
        &self,
        parsed: ParsedHotkey,
        shortcut_label: &str,
        on_trigger: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn ActiveHotkeyHandle>, HotkeyRegError>;
}

/// Production Windows native global hotkey backend using `RegisterHotKey` on a tiny dedicated thread.
pub struct WindowsHotkeyBackend;

#[cfg(windows)]
struct WinHotkeyHandle {
    thread_id: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

#[cfg(windows)]
impl ActiveHotkeyHandle for WinHotkeyHandle {
    fn unregister(&mut self) {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                self.thread_id,
                windows_sys::Win32::UI::WindowsAndMessaging::WM_QUIT,
                0,
                0,
            );
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[cfg(windows)]
impl Drop for WinHotkeyHandle {
    fn drop(&mut self) {
        self.unregister();
    }
}

impl HotkeyBackend for WindowsHotkeyBackend {
    #[cfg(windows)]
    fn register(
        &self,
        parsed: ParsedHotkey,
        shortcut_label: &str,
        on_trigger: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn ActiveHotkeyHandle>, HotkeyRegError> {
        use std::sync::mpsc;
        use windows_sys::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, GetLastError};
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, WM_HOTKEY,
        };

        const HOTKEY_ID: i32 = 0x5453; // 'TS'
        let (tx, rx) = mpsc::sync_channel::<Result<u32, HotkeyRegError>>(1);
        let label = shortcut_label.to_string();

        let join = std::thread::Builder::new()
            .name("toolsentinel-hotkey".to_string())
            .spawn(move || unsafe {
                // Force creation of thread message queue before sending thread_id.
                let mut msg: MSG = std::mem::zeroed();
                PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
                let tid = GetCurrentThreadId();

                let ok = RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID, parsed.modifiers, parsed.vk);
                if ok == 0 {
                    let err_code = GetLastError();
                    let reason = if err_code == ERROR_HOTKEY_ALREADY_REGISTERED {
                        format!(
                            "快捷键 {label} 已被其他应用或系统占用（Win32 错误码 {err_code}），请在设置中更换其他组合键。"
                        )
                    } else {
                        format!(
                            "快捷键 {label} 注册失败（Win32 错误码 {err_code}），请尝试更换其他组合键。"
                        )
                    };
                    let _ = tx.send(Err(HotkeyRegError::Conflict(reason)));
                    return;
                }

                let _ = tx.send(Ok(tid));

                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    if msg.message == WM_HOTKEY && msg.wParam == HOTKEY_ID as usize {
                        on_trigger();
                    }
                }

                UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID);
            })
            .map_err(|e| HotkeyRegError::Unsupported(format!("无法启动热键线程：{e}")))?;

        match rx.recv() {
            Ok(Ok(thread_id)) => Ok(Box::new(WinHotkeyHandle {
                thread_id,
                join: Some(join),
            })),
            Ok(Err(err)) => {
                let _ = join.join();
                Err(err)
            }
            Err(_) => {
                let _ = join.join();
                Err(HotkeyRegError::Unsupported(
                    "热键线程初始化意外中断。".to_string(),
                ))
            }
        }
    }

    #[cfg(not(windows))]
    fn register(
        &self,
        _parsed: ParsedHotkey,
        shortcut_label: &str,
        _on_trigger: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn ActiveHotkeyHandle>, HotkeyRegError> {
        Err(HotkeyRegError::Unsupported(format!(
            "当前非 Windows 平台尚未启用原生全局热键 {shortcut_label}。"
        )))
    }
}

struct HotkeyInner {
    active_handle: Option<Box<dyn ActiveHotkeyHandle>>,
    state: HotkeyState,
}

pub struct HotkeyManager {
    catalog: Arc<CatalogDb>,
    backend: Arc<dyn HotkeyBackend>,
    on_trigger: Arc<dyn Fn() + Send + Sync>,
    inner: Mutex<HotkeyInner>,
}

impl HotkeyManager {
    pub fn new(
        catalog: Arc<CatalogDb>,
        backend: Arc<dyn HotkeyBackend>,
        on_trigger: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let cfg = load_hotkey_config(&catalog);
        let mgr = Self {
            catalog,
            backend,
            on_trigger,
            inner: Mutex::new(HotkeyInner {
                active_handle: None,
                state: HotkeyState {
                    enabled: cfg.enabled,
                    shortcut: cfg.shortcut.clone(),
                    status: "disabled".to_string(),
                    conflict_reason: None,
                    fallback_hint: TRAY_FALLBACK_HINT.to_string(),
                },
            }),
        };
        let _ = mgr.apply_config(cfg, false);
        mgr
    }

    pub fn get_state(&self) -> HotkeyState {
        self.inner.lock().unwrap().state.clone()
    }

    pub fn update_hotkey(&self, enabled: bool, shortcut: String) -> Result<HotkeyState, IpcError> {
        let trimmed = shortcut.trim().to_string();
        let cfg = HotkeyConfig {
            enabled,
            shortcut: if trimmed.is_empty() {
                DEFAULT_HOTKEY.to_string()
            } else {
                trimmed
            },
        };
        self.apply_config(cfg, true)
    }

    fn apply_config(&self, cfg: HotkeyConfig, persist: bool) -> Result<HotkeyState, IpcError> {
        let mut inner = self.inner.lock().unwrap();
        // Always release previous registration first so rebinding to a similar key doesn't self-conflict.
        if let Some(mut handle) = inner.active_handle.take() {
            handle.unregister();
        }

        if persist {
            save_hotkey_config(&self.catalog, &cfg)?;
        }

        if !cfg.enabled {
            inner.state = HotkeyState {
                enabled: false,
                shortcut: cfg.shortcut,
                status: "disabled".to_string(),
                conflict_reason: None,
                fallback_hint: TRAY_FALLBACK_HINT.to_string(),
            };
            return Ok(inner.state.clone());
        }

        let parsed = match parse_shortcut(&cfg.shortcut) {
            Ok(p) => p,
            Err(reason) => {
                inner.state = HotkeyState {
                    enabled: true,
                    shortcut: cfg.shortcut,
                    status: "invalid".to_string(),
                    conflict_reason: Some(reason),
                    fallback_hint: TRAY_FALLBACK_HINT.to_string(),
                };
                return Ok(inner.state.clone());
            }
        };

        match self
            .backend
            .register(parsed, &cfg.shortcut, Arc::clone(&self.on_trigger))
        {
            Ok(handle) => {
                inner.active_handle = Some(handle);
                inner.state = HotkeyState {
                    enabled: true,
                    shortcut: cfg.shortcut,
                    status: "active".to_string(),
                    conflict_reason: None,
                    fallback_hint: TRAY_FALLBACK_HINT.to_string(),
                };
            }
            Err(HotkeyRegError::Conflict(reason)) => {
                inner.state = HotkeyState {
                    enabled: true,
                    shortcut: cfg.shortcut,
                    status: "conflict".to_string(),
                    conflict_reason: Some(reason),
                    fallback_hint: TRAY_FALLBACK_HINT.to_string(),
                };
            }
            Err(HotkeyRegError::Unsupported(reason)) => {
                inner.state = HotkeyState {
                    enabled: true,
                    shortcut: cfg.shortcut,
                    status: "unsupported".to_string(),
                    conflict_reason: Some(reason),
                    fallback_hint: TRAY_FALLBACK_HINT.to_string(),
                };
            }
        }

        Ok(inner.state.clone())
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.lock()
            && let Some(mut handle) = inner.active_handle.take()
        {
            handle.unregister();
        }
    }
}
