//! CDP element classification, interaction primitives, navigation, and
//! screenshots with 30-second timeouts (DES-G4-053, DES-G4-054, SEC-G4-002).

use std::time::Duration;

use chromiumoxide::cdp::browser_protocol::dom::{
    BackendNodeId, FocusParams, GetBoxModelParams, ResolveNodeParams, ScrollIntoViewIfNeededParams,
};
use chromiumoxide::cdp::browser_protocol::input::{
    DispatchKeyEventParams, DispatchKeyEventType, DispatchMouseEventParams, DispatchMouseEventType,
    InsertTextParams, MouseButton,
};
use chromiumoxide::cdp::browser_protocol::page::{
    CaptureScreenshotFormat, CaptureScreenshotParams, GetNavigationHistoryParams,
    NavigateToHistoryEntryParams,
};
use chromiumoxide::cdp::js_protocol::runtime::{CallArgument, CallFunctionOnParams};
use chromiumoxide::page::Page;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_policy::BrowserTargetFacts;

use crate::activity::{self, Activity, ReadyInfo, SettleReport};
use crate::error::BrowserError;

pub const ACTION_TIMEOUT: Duration = Duration::from_secs(30);

const CLASSIFY_JS: &str = r#"
function() {
  const el = this;
  const tag = (el.tagName || '').toLowerCase();
  const type = (el.getAttribute('type') || '').toLowerCase();
  const role = (el.getAttribute('role') || '').toLowerCase();
  const autocomplete = (el.getAttribute('autocomplete') || '').toLowerCase();
  const nameAttr = (el.getAttribute('name') || '').toLowerCase();
  const idAttr = (el.getAttribute('id') || '').toLowerCase();
  const placeholder = (el.getAttribute('placeholder') || '').toLowerCase();
  const ariaLabel = (el.getAttribute('aria-label') || '').toLowerCase();

  const isPasswordInput = (tag === 'input' && type === 'password');
  const isOtpInput = (tag === 'input' || tag === 'textarea') && (
    autocomplete === 'one-time-code' ||
    /(^|[^a-z])(otp|totp|2fa|mfa|passcode)([^a-z]|$)/i.test(nameAttr + ' ' + idAttr + ' ' + placeholder + ' ' + ariaLabel) ||
    /(mật khẩu|mã xác thực|mã otp)/i.test(placeholder + ' ' + ariaLabel)
  );

  const text = String(el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('title') || '')
    .replace(/\s+/g, ' ').trim();

  const form = el.closest ? el.closest('form') : null;
  const formHasPassword = !!(form && form.querySelector('input[type="password"], input[autocomplete="one-time-code"]'));
  const isSubmitControl =
    (tag === 'button' && (type === '' || type === 'submit')) ||
    (tag === 'input' && (type === 'submit' || type === 'image')) ||
    (role === 'button' && !!form);

  let formSubmitText = '';
  if (form) {
    const submitBtn = form.querySelector('button[type="submit"], button:not([type]), input[type="submit"], input[type="image"]');
    if (submitBtn) {
      formSubmitText = String(submitBtn.innerText || submitBtn.value || submitBtn.getAttribute('aria-label') || '')
        .replace(/\s+/g, ' ').trim();
    }
  }

  return {
    origin: location.origin || location.href || '',
    urls: [location.href, el.formAction, form?.action, el.href],
    tag,
    role,
    text,
    isPasswordOrOtp: isPasswordInput || isOtpInput,
    formHasPassword,
    isSubmitControl,
    isButtonOrLink: tag === 'button' || tag === 'a' || role === 'button' || role === 'link' || isSubmitControl,
    formSubmitText
  };
}
"#;

const CLASSIFY_ACTIVE_JS: &str = r#"
(() => {
  const el = document.activeElement;
  if (!el) {
    return {
      origin: location.origin || location.href || '',
      tag: '',
      role: '',
      text: '',
      isPasswordOrOtp: false,
      formHasPassword: false,
      isSubmitControl: false,
      isButtonOrLink: false,
      formSubmitText: ''
    };
  }
  const tag = (el.tagName || '').toLowerCase();
  const type = (el.getAttribute('type') || '').toLowerCase();
  const role = (el.getAttribute('role') || '').toLowerCase();
  const autocomplete = (el.getAttribute('autocomplete') || '').toLowerCase();
  const nameAttr = (el.getAttribute('name') || '').toLowerCase();
  const idAttr = (el.getAttribute('id') || '').toLowerCase();
  const placeholder = (el.getAttribute('placeholder') || '').toLowerCase();
  const ariaLabel = (el.getAttribute('aria-label') || '').toLowerCase();

  const isPasswordInput = (tag === 'input' && type === 'password');
  const isOtpInput = (tag === 'input' || tag === 'textarea') && (
    autocomplete === 'one-time-code' ||
    /(^|[^a-z])(otp|totp|2fa|mfa|passcode)([^a-z]|$)/i.test(nameAttr + ' ' + idAttr + ' ' + placeholder + ' ' + ariaLabel) ||
    /(mật khẩu|mã xác thực|mã otp)/i.test(placeholder + ' ' + ariaLabel)
  );

  const text = String(el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('title') || '')
    .replace(/\s+/g, ' ').trim();

  const form = el.closest ? el.closest('form') : null;
  const formHasPassword = !!(form && form.querySelector('input[type="password"], input[autocomplete="one-time-code"]'));
  const isSubmitControl =
    (tag === 'button' && (type === '' || type === 'submit')) ||
    (tag === 'input' && (type === 'submit' || type === 'image')) ||
    (role === 'button' && !!form);

  let formSubmitText = '';
  if (form) {
    const submitBtn = form.querySelector('button[type="submit"], button:not([type]), input[type="submit"], input[type="image"]');
    if (submitBtn) {
      formSubmitText = String(submitBtn.innerText || submitBtn.value || submitBtn.getAttribute('aria-label') || '')
        .replace(/\s+/g, ' ').trim();
    }
  }

  return {
    origin: location.origin || location.href || '',
    urls: [location.href, el.formAction, form?.action, el.href],
    tag,
    role,
    text,
    isPasswordOrOtp: isPasswordInput || isOtpInput,
    formHasPassword,
    isSubmitControl,
    isButtonOrLink: tag === 'button' || tag === 'a' || role === 'button' || role === 'link' || isSubmitControl,
    formSubmitText
  };
})()
"#;

fn parse_target_facts(value: &Value) -> BrowserTargetFacts {
    BrowserTargetFacts {
        payment_url: value["urls"].as_array().is_some_and(|urls| {
            urls.iter()
                .filter_map(Value::as_str)
                .any(windagent_policy::payment_keyword)
        }),
        origin: value
            .get("origin")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        tag: value
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        role: value
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        text: value
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        is_password_or_otp: value
            .get("isPasswordOrOtp")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        form_has_password: value
            .get("formHasPassword")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_submit_control: value
            .get("isSubmitControl")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_button_or_link: value
            .get("isButtonOrLink")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        form_submit_text: value
            .get("formSubmitText")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    }
}

fn map_resolve_error(element_ref: &str, error: impl std::fmt::Display) -> BrowserError {
    let msg = error.to_string();
    if msg.contains("No node with given id")
        || msg.contains("Could not find node")
        || msg.contains("Cannot find node")
        || msg.contains("no objectId")
    {
        BrowserError::StaleRef {
            element_ref: element_ref.to_string(),
        }
    } else {
        BrowserError::Cdp(format!("DOM.resolveNode [{element_ref}]: {msg}"))
    }
}

pub async fn classify_backend_node(
    page: &Page,
    element_ref: &str,
    backend: i64,
) -> Result<BrowserTargetFacts, BrowserError> {
    let object = page
        .execute(
            ResolveNodeParams::builder()
                .backend_node_id(BackendNodeId::new(backend))
                .build(),
        )
        .await
        .map_err(|error| map_resolve_error(element_ref, error))?
        .result
        .object;
    let object_id = object.object_id.ok_or_else(|| BrowserError::StaleRef {
        element_ref: element_ref.to_string(),
    })?;
    let response = page
        .execute(
            CallFunctionOnParams::builder()
                .function_declaration(CLASSIFY_JS)
                .object_id(object_id)
                .return_by_value(true)
                .build()
                .map_err(|error| BrowserError::Cdp(format!("CallFunctionOn params: {error}")))?,
        )
        .await
        .map_err(|error| BrowserError::Cdp(format!("Runtime.callFunctionOn: {error}")))?;
    if let Some(exc) = &response.exception_details {
        return Err(BrowserError::Cdp(format!("classify JS exception: {exc:?}")));
    }
    let value = response
        .result
        .result
        .value
        .ok_or_else(|| BrowserError::Cdp("classify returned no value".into()))?;
    Ok(parse_target_facts(&value))
}

pub async fn classify_active_element(page: &Page) -> Result<BrowserTargetFacts, BrowserError> {
    let result = page
        .evaluate_expression(CLASSIFY_ACTIVE_JS)
        .await
        .map_err(|error| BrowserError::Cdp(format!("Runtime.evaluate activeElement: {error}")))?;
    let value = result
        .into_value::<Value>()
        .map_err(|error| BrowserError::Cdp(format!("deserialize activeElement: {error}")))?;
    Ok(parse_target_facts(&value))
}

pub async fn navigate_and_settle(
    page: &Page,
    activity: &Activity,
    url: &str,
    cancel: &CancellationToken,
) -> Result<(ReadyInfo, SettleReport), BrowserError> {
    activity.reset();
    activity.bump_epoch();
    page.goto(url)
        .await
        .map_err(|error| BrowserError::Cdp(format!("Page.navigate {url}: {error}")))?;
    let ready = activity::wait_ready(page, ACTION_TIMEOUT, cancel).await?;
    let _ = page
        .execute(
            chromiumoxide::cdp::browser_protocol::dom::GetDocumentParams::builder()
                .depth(-1)
                .build(),
        )
        .await;
    let settle = activity.settle(cancel).await?;
    Ok((ready, settle))
}

pub async fn click_backend(
    page: &Page,
    activity: &Activity,
    element_ref: &str,
    backend: i64,
    cancel: &CancellationToken,
) -> Result<(ReadyInfo, SettleReport), BrowserError> {
    page.execute(
        ScrollIntoViewIfNeededParams::builder()
            .backend_node_id(BackendNodeId::new(backend))
            .build(),
    )
    .await
    .map_err(|error| map_resolve_error(element_ref, error))?;
    let model = page
        .execute(
            GetBoxModelParams::builder()
                .backend_node_id(BackendNodeId::new(backend))
                .build(),
        )
        .await
        .map_err(|error| map_resolve_error(element_ref, error))?
        .result
        .model;
    let quad = model.content.inner();
    if quad.len() < 8 {
        return Err(BrowserError::Cdp(format!(
            "DOM.getBoxModel returned a short quad: {quad:?}"
        )));
    }
    let x = (quad[0] + quad[2] + quad[4] + quad[6]) / 4.0;
    let y = (quad[1] + quad[3] + quad[5] + quad[7]) / 4.0;

    activity.reset();
    page.execute(
        DispatchMouseEventParams::builder()
            .r#type(DispatchMouseEventType::MouseMoved)
            .x(x)
            .y(y)
            .build()
            .map_err(|error| BrowserError::Cdp(format!("mouseMoved params: {error}")))?,
    )
    .await
    .map_err(|error| BrowserError::Cdp(format!("mouseMoved: {error}")))?;
    page.execute(
        DispatchMouseEventParams::builder()
            .r#type(DispatchMouseEventType::MousePressed)
            .x(x)
            .y(y)
            .button(MouseButton::Left)
            .buttons(1)
            .click_count(1)
            .build()
            .map_err(|error| BrowserError::Cdp(format!("mousePressed params: {error}")))?,
    )
    .await
    .map_err(|error| BrowserError::Cdp(format!("mousePressed: {error}")))?;
    page.execute(
        DispatchMouseEventParams::builder()
            .r#type(DispatchMouseEventType::MouseReleased)
            .x(x)
            .y(y)
            .button(MouseButton::Left)
            .buttons(0)
            .click_count(1)
            .build()
            .map_err(|error| BrowserError::Cdp(format!("mouseReleased params: {error}")))?,
    )
    .await
    .map_err(|error| BrowserError::Cdp(format!("mouseReleased: {error}")))?;

    let ready = match activity::wait_ready(page, Duration::from_secs(10), cancel).await {
        Ok(info) => info,
        Err(BrowserError::Cancelled) => return Err(BrowserError::Cancelled),
        Err(_) => activity::page_info(page).await,
    };
    let settle = activity.settle(cancel).await?;
    Ok((ready, settle))
}

pub async fn type_backend(
    page: &Page,
    activity: &Activity,
    element_ref: &str,
    backend: i64,
    text: &str,
    submit: bool,
    cancel: &CancellationToken,
) -> Result<(ReadyInfo, SettleReport), BrowserError> {
    page.execute(
        ScrollIntoViewIfNeededParams::builder()
            .backend_node_id(BackendNodeId::new(backend))
            .build(),
    )
    .await
    .map_err(|error| map_resolve_error(element_ref, error))?;
    page.execute(
        FocusParams::builder()
            .backend_node_id(BackendNodeId::new(backend))
            .build(),
    )
    .await
    .map_err(|error| map_resolve_error(element_ref, error))?;
    activity.reset();
    page.execute(InsertTextParams::new(text))
        .await
        .map_err(|error| BrowserError::Cdp(format!("Input.insertText: {error}")))?;
    if submit {
        return press_key(page, activity, "Enter", cancel).await;
    }
    let settle = activity.settle(cancel).await?;
    let ready = activity::page_info(page).await;
    Ok((ready, settle))
}

struct KeySpec {
    key: String,
    code: String,
    vk: i64,
    text: Option<String>,
}

fn resolve_key_spec(input: &str) -> KeySpec {
    let trimmed = input.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "enter" | "return" => KeySpec {
            key: "Enter".into(),
            code: "Enter".into(),
            vk: 13,
            text: Some("\r".into()),
        },
        "tab" => KeySpec {
            key: "Tab".into(),
            code: "Tab".into(),
            vk: 9,
            text: None,
        },
        "escape" | "esc" => KeySpec {
            key: "Escape".into(),
            code: "Escape".into(),
            vk: 27,
            text: None,
        },
        "backspace" => KeySpec {
            key: "Backspace".into(),
            code: "Backspace".into(),
            vk: 8,
            text: None,
        },
        "delete" | "del" => KeySpec {
            key: "Delete".into(),
            code: "Delete".into(),
            vk: 46,
            text: None,
        },
        "space" | " " => KeySpec {
            key: " ".into(),
            code: "Space".into(),
            vk: 32,
            text: Some(" ".into()),
        },
        "arrowup" | "up" => KeySpec {
            key: "ArrowUp".into(),
            code: "ArrowUp".into(),
            vk: 38,
            text: None,
        },
        "arrowdown" | "down" => KeySpec {
            key: "ArrowDown".into(),
            code: "ArrowDown".into(),
            vk: 40,
            text: None,
        },
        "arrowleft" | "left" => KeySpec {
            key: "ArrowLeft".into(),
            code: "ArrowLeft".into(),
            vk: 37,
            text: None,
        },
        "arrowright" | "right" => KeySpec {
            key: "ArrowRight".into(),
            code: "ArrowRight".into(),
            vk: 39,
            text: None,
        },
        "home" => KeySpec {
            key: "Home".into(),
            code: "Home".into(),
            vk: 36,
            text: None,
        },
        "end" => KeySpec {
            key: "End".into(),
            code: "End".into(),
            vk: 35,
            text: None,
        },
        "pageup" => KeySpec {
            key: "PageUp".into(),
            code: "PageUp".into(),
            vk: 33,
            text: None,
        },
        "pagedown" => KeySpec {
            key: "PageDown".into(),
            code: "PageDown".into(),
            vk: 34,
            text: None,
        },
        _ => {
            let first_char = trimmed.chars().next();
            let vk = first_char
                .filter(|c| c.is_ascii_alphanumeric())
                .map(|c| c.to_ascii_uppercase() as i64)
                .unwrap_or(0);
            let text = if trimmed.chars().count() == 1 {
                Some(trimmed.to_string())
            } else {
                None
            };
            KeySpec {
                key: trimmed.to_string(),
                code: trimmed.to_string(),
                vk,
                text,
            }
        }
    }
}

pub async fn press_key(
    page: &Page,
    activity: &Activity,
    key: &str,
    cancel: &CancellationToken,
) -> Result<(ReadyInfo, SettleReport), BrowserError> {
    let spec = resolve_key_spec(key);
    activity.reset();

    let mut down = DispatchKeyEventParams::builder()
        .r#type(DispatchKeyEventType::KeyDown)
        .key(spec.key.clone())
        .code(spec.code.clone());
    if spec.vk != 0 {
        down = down
            .windows_virtual_key_code(spec.vk)
            .native_virtual_key_code(spec.vk);
    }
    if let Some(text) = &spec.text {
        down = down.text(text.clone()).unmodified_text(text.clone());
    }
    let down_params = down
        .build()
        .map_err(|error| BrowserError::Cdp(format!("keyDown params: {error}")))?;
    page.execute(down_params)
        .await
        .map_err(|error| BrowserError::Cdp(format!("Input.dispatchKeyEvent keyDown: {error}")))?;

    let mut up = DispatchKeyEventParams::builder()
        .r#type(DispatchKeyEventType::KeyUp)
        .key(spec.key.clone())
        .code(spec.code);
    if spec.vk != 0 {
        up = up
            .windows_virtual_key_code(spec.vk)
            .native_virtual_key_code(spec.vk);
    }
    let up_params = up
        .build()
        .map_err(|error| BrowserError::Cdp(format!("keyUp params: {error}")))?;
    page.execute(up_params)
        .await
        .map_err(|error| BrowserError::Cdp(format!("Input.dispatchKeyEvent keyUp: {error}")))?;

    let ready = if spec.key == "Enter" {
        match activity::wait_ready(page, Duration::from_secs(10), cancel).await {
            Ok(info) => info,
            Err(BrowserError::Cancelled) => return Err(BrowserError::Cancelled),
            Err(_) => activity::page_info(page).await,
        }
    } else {
        activity::page_info(page).await
    };
    let settle = activity.settle(cancel).await?;
    Ok((ready, settle))
}

pub async fn select_backend(
    page: &Page,
    activity: &Activity,
    element_ref: &str,
    backend: i64,
    value: &str,
    cancel: &CancellationToken,
) -> Result<(String, ReadyInfo, SettleReport), BrowserError> {
    let object = page
        .execute(
            ResolveNodeParams::builder()
                .backend_node_id(BackendNodeId::new(backend))
                .build(),
        )
        .await
        .map_err(|error| map_resolve_error(element_ref, error))?
        .result
        .object;
    let object_id = object.object_id.ok_or_else(|| BrowserError::StaleRef {
        element_ref: element_ref.to_string(),
    })?;
    let arg = CallArgument::builder()
        .value(Value::String(value.to_string()))
        .build();
    activity.reset();
    let response = page
        .execute(
            CallFunctionOnParams::builder()
                .function_declaration(
                    r#"function(v) {
                        const opts = Array.from(this.options || []);
                        let matched = opts.find(o => o.value === v);
                        if (!matched) {
                            const needle = String(v).trim().toLowerCase();
                            matched = opts.find(o => String(o.text || '').trim().toLowerCase() === needle);
                        }
                        if (!matched) {
                            return { ok: false, value: String(this.value || '') };
                        }
                        this.value = matched.value;
                        this.dispatchEvent(new Event('input', { bubbles: true }));
                        this.dispatchEvent(new Event('change', { bubbles: true }));
                        return { ok: true, value: String(this.value || '') };
                    }"#,
                )
                .object_id(object_id)
                .argument(arg)
                .return_by_value(true)
                .build()
                .map_err(|error| BrowserError::Cdp(format!("CallFunctionOn select params: {error}")))?,
        )
        .await
        .map_err(|error| BrowserError::Cdp(format!("Runtime.callFunctionOn select: {error}")))?;
    if let Some(exc) = &response.exception_details {
        return Err(BrowserError::Cdp(format!("select JS exception: {exc:?}")));
    }
    let val = response.result.result.value.unwrap_or(Value::Null);
    let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if !ok {
        return Err(BrowserError::Cdp(format!(
            "Không tìm thấy tùy chọn '{value}' trong phần tử [{element_ref}]"
        )));
    }
    let selected = val
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or(value)
        .to_string();
    let settle = activity.settle(cancel).await?;
    let ready = activity::page_info(page).await;
    Ok((selected, ready, settle))
}

#[derive(Debug, Clone)]
pub struct ScrollInfo {
    pub scroll_x: f64,
    pub scroll_y: f64,
}

pub async fn scroll(
    page: &Page,
    activity: &Activity,
    up: bool,
    amount: u64,
    cancel: &CancellationToken,
) -> Result<(ScrollInfo, ReadyInfo, SettleReport), BrowserError> {
    let delta = if up { -(amount as i64) } else { amount as i64 };
    activity.reset();
    let expr = format!(
        "(() => {{ window.scrollBy({{ top: {delta}, behavior: 'instant' }}); return {{ x: window.scrollX || 0, y: window.scrollY || 0 }}; }})()"
    );
    let result = page
        .evaluate_expression(expr)
        .await
        .map_err(|error| BrowserError::Cdp(format!("scroll evaluate: {error}")))?;
    let value = result.into_value::<Value>().unwrap_or(Value::Null);
    let info = ScrollInfo {
        scroll_x: value.get("x").and_then(Value::as_f64).unwrap_or(0.0),
        scroll_y: value.get("y").and_then(Value::as_f64).unwrap_or(0.0),
    };
    let settle = activity.settle(cancel).await?;
    let ready = activity::page_info(page).await;
    Ok((info, ready, settle))
}

pub async fn back(
    page: &Page,
    activity: &Activity,
    cancel: &CancellationToken,
) -> Result<(ReadyInfo, SettleReport), BrowserError> {
    let history = page
        .execute(GetNavigationHistoryParams::default())
        .await
        .map_err(|error| BrowserError::Cdp(format!("Page.getNavigationHistory: {error}")))?
        .result;
    let current = history.current_index;
    if current <= 0 {
        return Err(BrowserError::Cdp(
            "Không có trang trước đó trong lịch sử điều hướng.".into(),
        ));
    }
    let target_entry = history
        .entries
        .get((current - 1) as usize)
        .ok_or_else(|| BrowserError::Cdp("Không tìm thấy mục lịch sử trước đó.".into()))?;
    activity.reset();
    activity.bump_epoch();
    page.execute(NavigateToHistoryEntryParams::new(target_entry.id))
        .await
        .map_err(|error| BrowserError::Cdp(format!("Page.navigateToHistoryEntry: {error}")))?;
    let ready = activity::wait_ready(page, ACTION_TIMEOUT, cancel).await?;
    let settle = activity.settle(cancel).await?;
    Ok((ready, settle))
}

pub async fn screenshot_png(page: &Page) -> Result<Vec<u8>, BrowserError> {
    let params = CaptureScreenshotParams::builder()
        .format(CaptureScreenshotFormat::Png)
        .build();
    page.screenshot(params)
        .await
        .map_err(|error| BrowserError::Cdp(format!("Page.captureScreenshot: {error}")))
}
