//! UI Automation snapshot + background actions on a dedicated COM thread.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationValuePattern, TreeScope_Subtree, UIA_InvokePatternId, UIA_ValuePatternId,
};
use windows::core::{BSTR, IUnknown};

use crate::{AxSnapshot, ElementInfo, Rect};

const MAX_SCANNED_ELEMENTS: i32 = 2_500;
const MAX_SNAPSHOTS: usize = 6;
const NAME_LIMIT_CHARS: usize = 160;

enum UiaAction {
    Invoke,
    SetValue(String),
    Focus,
}

enum UiaRequest {
    Snapshot {
        window_id: String,
        max_elements: usize,
        reply: Sender<Result<AxSnapshot, String>>,
    },
    Act {
        snapshot_id: String,
        index: u32,
        action: UiaAction,
        cancel: CancellationToken,
        reply: Sender<Result<String, String>>,
    },
}

static WORKER: OnceLock<Mutex<Sender<UiaRequest>>> = OnceLock::new();

fn worker() -> Result<Sender<UiaRequest>, String> {
    let slot = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<UiaRequest>();
        let spawned = thread::Builder::new()
            .name("windagent-uia".to_string())
            .spawn(move || worker_loop(rx));
        if let Err(error) = spawned {
            eprintln!("windagent-desktop-control: không tạo được luồng UIA: {error}");
        }
        Mutex::new(tx)
    });
    slot.lock()
        .map(|sender| sender.clone())
        .map_err(|_| "Luồng UIA không khả dụng.".to_string())
}

fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_string()
    } else {
        let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn role_name(control_type: i32) -> &'static str {
    match control_type {
        50000 => "button",
        50001 => "calendar",
        50002 => "checkbox",
        50003 => "combobox",
        50004 => "edit",
        50005 => "link",
        50006 => "image",
        50007 => "listitem",
        50008 => "list",
        50009 => "menu",
        50010 => "menubar",
        50011 => "menuitem",
        50012 => "progressbar",
        50013 => "radiobutton",
        50014 => "scrollbar",
        50015 => "slider",
        50016 => "spinner",
        50017 => "statusbar",
        50018 => "tab",
        50019 => "tabitem",
        50020 => "text",
        50021 => "toolbar",
        50022 => "tooltip",
        50023 => "tree",
        50024 => "treeitem",
        50025 => "custom",
        50026 => "group",
        50027 => "thumb",
        50028 => "datagrid",
        50029 => "dataitem",
        50030 => "document",
        50031 => "splitbutton",
        50032 => "window",
        50033 => "pane",
        50034 => "header",
        50035 => "headeritem",
        50036 => "table",
        50037 => "titlebar",
        50038 => "separator",
        50039 => "semanticzoom",
        50040 => "appbar",
        _ => "element",
    }
}

fn worker_loop(rx: mpsc::Receiver<UiaRequest>) {
    // SAFETY: COM is initialized once for this dedicated thread.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr.is_err() {
        // RPC_E_CHANGED_MODE is harmless when COM was already initialized.
    }
    // SAFETY: IUIAutomation is valid on this thread after CoInitializeEx.
    let automation: Result<IUIAutomation, _> =
        unsafe { CoCreateInstance(&CUIAutomation, None::<&IUnknown>, CLSCTX_INPROC_SERVER) };
    let Ok(automation) = automation else {
        while let Ok(request) = rx.recv() {
            fail_request(
                request,
                "Không khởi tạo được UI Automation (COM).".to_string(),
            );
        }
        return;
    };

    let mut snapshots: HashMap<String, Vec<IUIAutomationElement>> = HashMap::new();
    let mut order: VecDeque<String> = VecDeque::new();
    let mut counter: u64 = 0;
    let generation = uuid::Uuid::new_v4();
    while let Ok(request) = rx.recv() {
        match request {
            UiaRequest::Snapshot {
                window_id,
                max_elements,
                reply,
            } => {
                counter += 1;
                let snapshot_id = format!("{generation}:{counter}");
                let result = take_snapshot(
                    &automation,
                    &window_id,
                    &snapshot_id,
                    max_elements,
                    &mut snapshots,
                    &mut order,
                );
                let _ = reply.send(result);
            }
            UiaRequest::Act {
                snapshot_id,
                index,
                action,
                cancel,
                reply,
            } => {
                let result = perform_action(&snapshots, &snapshot_id, index, action, &cancel);
                let _ = reply.send(result);
            }
        }
    }
    order.clear();
    snapshots.clear();
}

fn fail_request(request: UiaRequest, message: String) {
    match request {
        UiaRequest::Snapshot { reply, .. } => {
            let _ = reply.send(Err(message));
        }
        UiaRequest::Act { reply, .. } => {
            let _ = reply.send(Err(message));
        }
    }
}

fn take_snapshot(
    automation: &IUIAutomation,
    window_id: &str,
    snapshot_id: &str,
    max_elements: usize,
    snapshots: &mut HashMap<String, Vec<IUIAutomationElement>>,
    order: &mut VecDeque<String>,
) -> Result<AxSnapshot, String> {
    let hwnd = super::window::hwnd_from_id(window_id)?;
    // SAFETY: `automation` is valid and `hwnd` was parsed from the requested id.
    let root = unsafe { automation.ElementFromHandle(hwnd) }
        .map_err(|error| format!("Không đọc được cây accessibility của cửa sổ: {error}"))?;
    // SAFETY: creating a true condition on this automation instance.
    let condition = unsafe { automation.CreateTrueCondition() }
        .map_err(|error| format!("Không tạo được điều kiện UIA: {error}"))?;
    // SAFETY: subtree search rooted at the target window.
    let array = unsafe { root.FindAll(TreeScope_Subtree, &condition) }
        .map_err(|error| format!("Không duyệt được cây accessibility: {error}"))?;
    // SAFETY: `array` is a live element array.
    let total = unsafe { array.Length() }.unwrap_or(0).max(0);
    let cap = max_elements.clamp(1, 400);
    let mut elements = Vec::new();
    let mut com_elements = Vec::new();
    let mut truncated = total as usize > cap;

    for i in 0..total.min(MAX_SCANNED_ELEMENTS) {
        if com_elements.len() >= cap {
            truncated = true;
            break;
        }
        // SAFETY: index is within `Length()`.
        let Ok(element) = (unsafe { array.GetElement(i) }) else {
            continue;
        };
        let Some(info) = element_info(&element, (com_elements.len() + 1) as u32) else {
            continue;
        };
        elements.push(info);
        com_elements.push(element);
    }

    snapshots.insert(snapshot_id.to_string(), com_elements);
    order.push_back(snapshot_id.to_string());
    while order.len() > MAX_SNAPSHOTS {
        if let Some(old) = order.pop_front() {
            snapshots.remove(&old);
        }
    }

    let app_name = super::window::window_info(window_id)
        .map(|info| info.app_label())
        .unwrap_or_default();
    Ok(AxSnapshot {
        snapshot_id: snapshot_id.to_string(),
        window_id: window_id.to_string(),
        app_name,
        elements,
        truncated,
    })
}

fn element_info(element: &IUIAutomationElement, index: u32) -> Option<ElementInfo> {
    // SAFETY: all calls are Current* property reads on a live element; invalid/expired
    // elements return errors which are treated as absent properties.
    let control_type = unsafe { element.CurrentControlType() }.ok()?;
    let role = role_name(control_type.0);
    let rect = unsafe { element.CurrentBoundingRectangle() }.ok()?;
    let width = (rect.right - rect.left).max(0) as u32;
    let height = (rect.bottom - rect.top).max(0) as u32;
    if width == 0 || height == 0 {
        return None;
    }
    let name = unsafe { element.CurrentName() }
        .map(|value| value.to_string())
        .unwrap_or_default()
        .trim()
        .to_string();
    let is_password = unsafe { element.CurrentIsPassword() }
        .map(|value| value.as_bool())
        .unwrap_or(false);
    let enabled = unsafe { element.CurrentIsEnabled() }
        .map(|value| value.as_bool())
        .unwrap_or(true);
    let focused = unsafe { element.CurrentHasKeyboardFocus() }
        .map(|value| value.as_bool())
        .unwrap_or(false);
    let focusable = unsafe { element.CurrentIsKeyboardFocusable() }
        .map(|value| value.as_bool())
        .unwrap_or(false);
    let offscreen = unsafe { element.CurrentIsOffscreen() }
        .map(|value| value.as_bool())
        .unwrap_or(false);

    let has_invoke =
        unsafe { element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }
            .is_ok();
    let value_pattern =
        unsafe { element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
            .ok();
    let has_value = value_pattern.is_some();
    let value = if is_password {
        None
    } else {
        value_pattern
            .as_ref()
            .and_then(|pattern| unsafe { pattern.CurrentValue() }.ok())
            .map(|value| value.to_string())
            .filter(|value| !value.trim().is_empty())
            .map(|value| truncate_chars(&value, NAME_LIMIT_CHARS))
    };

    let structural = matches!(
        role,
        "window"
            | "pane"
            | "group"
            | "titlebar"
            | "toolbar"
            | "statusbar"
            | "menubar"
            | "scrollbar"
            | "separator"
            | "header"
            | "image"
            | "tooltip"
            | "progressbar"
            | "spinner"
            | "table"
            | "datagrid"
            | "tree"
            | "list"
            | "menu"
            | "tab"
            | "custom"
    );
    let interactive = has_invoke || has_value || focusable || matches!(role, "edit" | "document");
    let keep = if structural {
        !name.is_empty() && interactive
    } else {
        interactive || !name.is_empty()
    };
    if !keep || offscreen {
        return None;
    }

    let mut patterns = Vec::new();
    if has_invoke {
        patterns.push("invoke".to_string());
    }
    if has_value {
        patterns.push("value".to_string());
    }
    if focusable {
        patterns.push("focus".to_string());
    }

    Some(ElementInfo {
        index,
        role: role.to_string(),
        name: truncate_chars(&name, NAME_LIMIT_CHARS),
        value,
        bounds: Rect {
            x: rect.left,
            y: rect.top,
            width,
            height,
        },
        enabled,
        is_password,
        focused,
        patterns,
    })
}

fn perform_action(
    snapshots: &HashMap<String, Vec<IUIAutomationElement>>,
    snapshot_id: &str,
    index: u32,
    action: UiaAction,
    cancel: &CancellationToken,
) -> Result<String, String> {
    crate::check_cancelled(cancel)?;
    let elements = snapshots
        .get(snapshot_id)
        .ok_or_else(|| "Snapshot accessibility đã hết hạn; hãy đọc lại màn hình.".to_string())?;
    let position = index.saturating_sub(1) as usize;
    let element = elements
        .get(position)
        .ok_or_else(|| format!("Không còn phần tử #{index} trong snapshot hiện tại."))?;
    match action {
        UiaAction::Invoke => {
            let pattern = unsafe {
                element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            }
            .map_err(|_| format!("Phần tử #{index} không hỗ trợ thao tác invoke (click nền)."))?;
            crate::check_cancelled(cancel)?;
            // SAFETY: pattern belongs to the live element.
            unsafe { pattern.Invoke() }
                .map_err(|error| format!("Không invoke được phần tử #{index}: {error}"))?;
            Ok(format!("Đã invoke #{}", index))
        }
        UiaAction::SetValue(text) => {
            let pattern = unsafe {
                element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            }
            .map_err(|_| format!("Phần tử #{index} không hỗ trợ đặt giá trị (value pattern)."))?;
            // SAFETY: pattern belongs to the live element.
            if unsafe { pattern.CurrentIsReadOnly() }
                .map(|value| value.as_bool())
                .unwrap_or(false)
            {
                return Err(format!("Phần tử #{index} chỉ đọc, không ghi được giá trị."));
            }
            let value = BSTR::from(text);
            crate::check_cancelled(cancel)?;
            // SAFETY: `value` is a valid BSTR for the duration of the call.
            unsafe { pattern.SetValue(&value) }
                .map_err(|error| format!("Không đặt được giá trị cho phần tử #{index}: {error}"))?;
            Ok(format!("Đã đặt giá trị cho #{}", index))
        }
        UiaAction::Focus => {
            crate::check_cancelled(cancel)?;
            // SAFETY: focus request on the live element.
            unsafe { element.SetFocus() }
                .map_err(|error| format!("Không focus được phần tử #{index}: {error}"))?;
            Ok(format!("Đã focus #{}", index))
        }
    }
}

pub fn read_ax(window_id: &str, max_elements: usize) -> Result<AxSnapshot, String> {
    let sender = worker()?;
    let (reply_tx, reply_rx) = mpsc::channel();
    sender
        .send(UiaRequest::Snapshot {
            window_id: window_id.to_string(),
            max_elements,
            reply: reply_tx,
        })
        .map_err(|_| "Luồng UI Automation đã dừng.".to_string())?;
    reply_rx
        .recv_timeout(Duration::from_secs(8))
        .map_err(|_| "Quá thời gian đọc cây accessibility.".to_string())?
}

fn send_action(
    snapshot_id: &str,
    index: u32,
    action: UiaAction,
    cancel: &CancellationToken,
) -> Result<String, String> {
    let cancel = cancel.child_token();
    let _on_exit = cancel.clone().drop_guard();
    let sender = worker()?;
    let (reply_tx, reply_rx) = mpsc::channel();
    sender
        .send(UiaRequest::Act {
            snapshot_id: snapshot_id.to_string(),
            index,
            action,
            cancel,
            reply: reply_tx,
        })
        .map_err(|_| "Luồng UI Automation đã dừng.".to_string())?;
    reply_rx
        .recv_timeout(Duration::from_secs(6))
        .map_err(|_| "Quá thời gian thực hiện thao tác accessibility.".to_string())?
}

pub fn uia_invoke(
    snapshot_id: &str,
    index: u32,
    cancel: &CancellationToken,
) -> Result<String, String> {
    send_action(snapshot_id, index, UiaAction::Invoke, cancel)
}

pub fn uia_set_value(
    snapshot_id: &str,
    index: u32,
    text: &str,
    cancel: &CancellationToken,
) -> Result<String, String> {
    send_action(
        snapshot_id,
        index,
        UiaAction::SetValue(text.to_string()),
        cancel,
    )
}

pub fn uia_focus(
    snapshot_id: &str,
    index: u32,
    cancel: &CancellationToken,
) -> Result<String, String> {
    send_action(snapshot_id, index, UiaAction::Focus, cancel)
}
