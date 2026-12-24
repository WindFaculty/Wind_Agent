//! Tells the activity log what `gui_act` did: a line a person can read, where
//! on the screen it was and a picture of the screen just after.
//!
//! An element token says neither the name nor the place of its element; those
//! come from [`windagent_agent_api::gui_screen`].

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_agent_api::{GuiAction, GuiStep};
use windagent_types::SafeU64;

use super::{GuiActParams, driver_ok, run_driver};
use windagent_agent_api::gui_screen::{Element, WindowRead};
use windagent_agent_api::tool::ToolContext;
use windagent_agent_api::tool::session::GuiRecorder;

const MAX_NAME_CHARS: usize = 60;
/// The driver answers before the application draws its first window. The agent
/// does not wait for this.
const FIRST_WINDOW: Duration = Duration::from_millis(1000);

/// Everything about a step that is known before the action changes the screen.
pub(super) struct Draft {
    step: GuiStep,
    window: Option<u64>,
    /// Place in the window, when the screen place is not known yet.
    in_window: Option<(i64, i64)>,
}

pub(super) fn draft(ctx: &ToolContext, params: &GuiActParams) -> Draft {
    let screen = ctx.session.gui_screen();
    let screen = screen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let found = params
        .element_token
        .as_deref()
        .and_then(|token| screen.element(token));
    let read = found
        .map(|(read, _)| read)
        .or_else(|| screen.window(params.window_id));
    let element = found.map(|(_, element)| element);
    let point = params
        .x
        .zip(params.y)
        .map(|(x, y)| (clamp(x), clamp(y)))
        .or_else(|| element.and_then(|element| element.centre));
    let secret = match element {
        Some(element) => element.is_password(),
        // Keys go to whatever has the focus, which may be the password field.
        None => read.is_some_and(|read| read.elements.values().any(Element::is_password)),
    };
    let (summary, text) = describe(params, element, read, secret);
    let on_screen = point
        .zip(read.and_then(|read| read.origin))
        .map(|(point, origin)| (origin.0 + point.0, origin.1 + point.1));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(0));
    Draft {
        window: params
            .window_id
            .or_else(|| read.and_then(|read| read.window)),
        in_window: point,
        step: GuiStep {
            at_ms: SafeU64::saturating(now),
            session_id: ctx.session.id().clone(),
            tool_call_id: ctx.tool_call_id.clone(),
            action: params.action,
            summary,
            text,
            secret,
            x: on_screen.and_then(|(x, _)| u32::try_from(x).ok()),
            y: on_screen.and_then(|(_, y)| u32::try_from(y).ok()),
            screen_width: None,
            screen_height: None,
            ok: false,
            screen_png_b64: None,
        },
    }
}

fn clamp(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn short(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_NAME_CHARS {
        return line;
    }
    let cut: String = line.chars().take(MAX_NAME_CHARS).collect();
    format!("{cut}…")
}

fn describe(
    params: &GuiActParams,
    element: Option<&Element>,
    read: Option<&WindowRead>,
    secret: bool,
) -> (String, Option<String>) {
    let name = element.and_then(|element| element.name.as_deref());
    let title = read.and_then(|read| read.title.as_deref());
    let target = match (name, title) {
        (Some(name), _) => format!("“{}”", short(name)),
        (None, Some(title)) => format!("trong cửa sổ “{}”", short(title)),
        (None, None) => "trên màn hình".to_owned(),
    };
    let into = name.map_or(String::new(), |name| format!(" vào “{}”", short(name)));
    match params.action {
        GuiAction::Click => (format!("Bấm {target}"), None),
        GuiAction::DoubleClick => (format!("Bấm đúp {target}"), None),
        GuiAction::RightClick => (format!("Bấm chuột phải {target}"), None),
        GuiAction::TypeText | GuiAction::SetValue if secret => {
            ("Nhập vào ô mật khẩu".to_owned(), None)
        }
        GuiAction::TypeText => {
            let text = params.text.clone().unwrap_or_default();
            (format!("Gõ “{}”{into}", short(&text)), Some(text))
        }
        GuiAction::SetValue => {
            let value = params.value.clone().unwrap_or_default();
            (format!("Đặt “{}”{into}", short(&value)), Some(value))
        }
        // One key at a time spells a password just as well.
        GuiAction::PressKey if secret => ("Nhấn phím ở cửa sổ có ô mật khẩu".to_owned(), None),
        GuiAction::PressKey => {
            let key = params.key.clone().unwrap_or_default();
            (format!("Nhấn phím {key}"), Some(key))
        }
        GuiAction::Hotkey => {
            let keys = params.keys.clone().unwrap_or_default().join("+");
            (format!("Nhấn {keys}"), Some(keys))
        }
        GuiAction::Scroll => {
            let direction = params.direction.clone().unwrap_or_default();
            let way = match direction.as_str() {
                "up" => "lên",
                "down" => "xuống",
                "left" => "sang trái",
                "right" => "sang phải",
                other => other,
            };
            let summary = match title {
                Some(title) => format!("Cuộn {way} trong “{}”", short(title)),
                None => format!("Cuộn {way}"),
            };
            (summary, Some(direction))
        }
        GuiAction::LaunchApp => {
            let app = params.app.clone().unwrap_or_default();
            (format!("Mở {}", short(&app)), Some(app))
        }
        GuiAction::BringToFront => match title {
            Some(title) => (format!("Chuyển sang cửa sổ “{}”", short(title)), None),
            None => ("Chuyển sang cửa sổ khác".to_owned(), None),
        },
    }
}

/// Takes the picture and hands the step over, without holding up the agent:
/// its next command waits behind the picture anyway.
pub(super) fn record(ctx: &ToolContext, draft: Draft, ok: bool) {
    let Some(recorder) = ctx.session.gui_recorder() else {
        return;
    };
    // The picture belongs to what happened, so a cancelled turn keeps it.
    let ctx = ToolContext {
        session: ctx.session.clone(),
        workspace: ctx.workspace.clone(),
        turn_id: ctx.turn_id.clone(),
        tool_call_id: ctx.tool_call_id.clone(),
        cancel: CancellationToken::new(),
        outside_approved: None,
        secret_approved: false,
        network_approved: false,
        bash_job_only_approved: false,
        vm: ctx.vm.clone(),
    };
    tokio::spawn(async move { finish(&ctx, recorder.as_ref(), draft, ok).await });
}

async fn finish(ctx: &ToolContext, recorder: &dyn GuiRecorder, draft: Draft, ok: bool) {
    let Draft {
        mut step,
        window,
        in_window,
    } = draft;
    step.ok = ok;
    if ok && step.action == GuiAction::LaunchApp {
        tokio::time::sleep(FIRST_WINDOW).await;
    }
    let run = run_driver(ctx, ctx.vm.as_ref(), "get_desktop_state", &json!({})).await;
    let state = run
        .ok()
        .filter(driver_ok)
        .and_then(|run| serde_json::from_str::<Value>(run.stdout.trim()).ok());
    if let Some(state) = state {
        let number = |key: &str| {
            let value = state.get(key).and_then(Value::as_u64)?;
            u32::try_from(value).ok()
        };
        step.screen_width = number("screen_width");
        step.screen_height = number("screen_height");
        step.screen_png_b64 = state
            .get("screenshot_png_b64")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if step.x.is_none()
            && let Some((x, y)) = in_window
            && let Some((left, top)) = window.and_then(|id| origin_of(&state, id))
        {
            step.x = u32::try_from(left + x).ok();
            step.y = u32::try_from(top + y).ok();
        }
    }
    recorder.record(step);
}

fn origin_of(state: &Value, window: u64) -> Option<(i64, i64)> {
    let found = state
        .get("windows")?
        .as_array()?
        .iter()
        .find(|entry| entry.get("window_id").and_then(Value::as_u64) == Some(window))?;
    let at = found.get("bounds").unwrap_or(found);
    Some((at.get("x")?.as_i64()?, at.get("y")?.as_i64()?))
}
