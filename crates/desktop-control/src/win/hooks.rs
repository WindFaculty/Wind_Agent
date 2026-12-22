//! Low-level keyboard/mouse monitor: Esc-twice kill switch and user takeover.

use std::cell::RefCell;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED,
    MSG, MSLLHOOKSTRUCT, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_XBUTTONDOWN,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::BOOL;

use crate::types::{ActivityKind, InputEvent, InputMonitor};

const DOUBLE_ESC_WINDOW: Duration = Duration::from_millis(1_200);
const ACTIVITY_DEBOUNCE: Duration = Duration::from_millis(350);

fn foreground_is_self() -> bool {
    // SAFETY: window/process queries have no preconditions.
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(foreground, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return true;
        }
        // The desktop UI (WindAgent Tauri app) and this host sidecar are
        // different processes; treat any WindAgent window as our own UI.
        super::window::process_name(pid)
            .to_ascii_lowercase()
            .contains("windagent")
    }
}

struct HookCtx {
    events: UnboundedSender<InputEvent>,
    last_activity: Instant,
    last_esc: Option<Instant>,
}

thread_local! {
    static HOOK_CTX: RefCell<Option<HookCtx>> = const { RefCell::new(None) };
}

fn with_ctx<F: FnOnce(&mut HookCtx)>(f: F) {
    HOOK_CTX.with(|cell| {
        if let Ok(mut borrow) = cell.try_borrow_mut()
            && let Some(ctx) = borrow.as_mut()
        {
            f(ctx);
        }
    });
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: Windows passes a valid KBDLLHOOKSTRUCT pointer in lparam.
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let message = wparam.0 as u32;
        let is_key_down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        if is_key_down && !info.flags.contains(LLKHF_INJECTED) {
            with_ctx(|ctx| {
                let now = Instant::now();
                if info.vkCode == u32::from(VK_ESCAPE.0) {
                    match ctx.last_esc {
                        Some(previous) if now.duration_since(previous) <= DOUBLE_ESC_WINDOW => {
                            ctx.last_esc = None;
                            let _ = ctx.events.send(InputEvent::EmergencyStop);
                        }
                        _ => ctx.last_esc = Some(now),
                    }
                } else if now.duration_since(ctx.last_activity) >= ACTIVITY_DEBOUNCE
                    && !foreground_is_self()
                {
                    ctx.last_activity = now;
                    let _ = ctx.events.send(InputEvent::UserActivity {
                        kind: ActivityKind::Keyboard,
                    });
                }
            });
        }
    }
    // SAFETY: forwarding the hook chain is always valid.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: Windows passes a valid MSLLHOOKSTRUCT pointer in lparam.
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let injected = (info.flags & LLMHF_INJECTED) != 0;
        let message = wparam.0 as u32;
        let interesting = matches!(
            message,
            WM_MOUSEMOVE
                | WM_LBUTTONDOWN
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_XBUTTONDOWN
                | WM_MOUSEWHEEL
        );
        if interesting && !injected && !foreground_is_self() {
            with_ctx(|ctx| {
                let now = Instant::now();
                if now.duration_since(ctx.last_activity) >= ACTIVITY_DEBOUNCE {
                    ctx.last_activity = now;
                    let _ = ctx.events.send(InputEvent::UserActivity {
                        kind: ActivityKind::Mouse,
                    });
                }
            });
        }
    }
    // SAFETY: forwarding the hook chain is always valid.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

pub(crate) struct MonitorHandle {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    stopped: bool,
}

impl MonitorHandle {
    pub(crate) fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        // SAFETY: posting WM_QUIT to our monitor thread ends its GetMessageW loop.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MonitorHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn start_input_monitor(events: UnboundedSender<InputEvent>) -> Result<InputMonitor, String> {
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);
    let handle = thread::Builder::new()
        .name("windagent-input-monitor".to_string())
        .spawn(move || {
            let thread_id = {
                // SAFETY: GetCurrentThreadId has no preconditions.
                unsafe { GetCurrentThreadId() }
            };
            HOOK_CTX.with(|cell| {
                *cell.borrow_mut() = Some(HookCtx {
                    events,
                    last_activity: Instant::now(),
                    last_esc: None,
                });
            });
            // Low-level hooks installed with thread id 0 need the module handle
            // of the executable that owns the hook procedures.
            let module = unsafe { GetModuleHandleW(None) }
                .ok()
                .map(|handle| HINSTANCE(handle.0));
            // SAFETY: hook procedures are valid for the lifetime of the thread.
            let keyboard =
                unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0) };
            let mouse = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0) };
            match (keyboard, mouse) {
                (Ok(kb), Ok(ms)) => {
                    let _ = ready_tx.send(Ok(thread_id));
                    let mut msg = MSG::default();
                    // SAFETY: standard message loop for the hook thread.
                    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                        // SAFETY: `msg` came from GetMessageW.
                        unsafe { DispatchMessageW(&msg) };
                    }
                    // SAFETY: hooks were installed on this thread and are no longer needed.
                    let _ = unsafe { UnhookWindowsHookEx(kb) };
                    let _ = unsafe { UnhookWindowsHookEx(ms) };
                }
                (keyboard, mouse) => {
                    if let Ok(hook) = keyboard {
                        // SAFETY: cleanup of a hook installed above.
                        let _ = unsafe { UnhookWindowsHookEx(hook) };
                    }
                    if let Ok(hook) = mouse {
                        // SAFETY: cleanup of a hook installed above.
                        let _ = unsafe { UnhookWindowsHookEx(hook) };
                    }
                    let _ = ready_tx.send(Err(
                        "Không cài được hook bàn phím/chuột toàn cục.".to_string()
                    ));
                }
            }
            HOOK_CTX.with(|cell| {
                *cell.borrow_mut() = None;
            });
        })
        .map_err(|error| format!("Không tạo được luồng theo dõi input: {error}"))?;

    match ready_rx.recv() {
        Ok(Ok(thread_id)) => Ok(InputMonitor {
            inner: MonitorHandle {
                thread_id,
                thread: Some(handle),
                stopped: false,
            },
        }),
        Ok(Err(message)) => {
            let _ = handle.join();
            Err(message)
        }
        Err(_) => {
            let _ = handle.join();
            Err("Luồng theo dõi input dừng trước khi sẵn sàng.".to_string())
        }
    }
}

#[allow(dead_code)]
fn _assert_bool(_: BOOL) {}
