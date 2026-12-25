//! Executes parsed commands against the Windows desktop according to the
//! active Freefall-style mode (background UIA / drive SendInput / guide).

use std::sync::Arc;
use std::time::Duration;

use windagent_assistant_api::{AssistantMode, AssistantTaskStatus};
use windagent_desktop_api::{AxSnapshot, CapturedFrame, DesktopControl, ElementInfo, MouseButton};
use windagent_text::clip_chars;

use crate::capture::encode_png_rgb;
use crate::commands::Command;
use crate::decide::DecisionImages;
use crate::state::Shared;

#[derive(Debug, Default)]
pub struct HeldState {
    keys: Vec<String>,
    mouse: Vec<MouseButton>,
}

impl HeldState {
    pub async fn release_all(&mut self, desktop: &dyn DesktopControl) {
        desktop
            .release_inputs(
                std::mem::take(&mut self.keys),
                std::mem::take(&mut self.mouse),
            )
            .await;
    }
}

pub struct ExecContext<'a> {
    pub mode: AssistantMode,
    pub frame: &'a CapturedFrame,
    pub snapshot: Option<&'a AxSnapshot>,
}

#[derive(Debug, Clone)]
pub struct ExecOutcome {
    pub ok: bool,
    pub acted: bool,
    pub summary: String,
    pub feedback: String,
    pub spoke: Option<String>,
    pub finished: Option<String>,
    pub inspect_image: Option<String>,
}

impl ExecOutcome {
    fn ok(summary: impl Into<String>, feedback: impl Into<String>, acted: bool) -> Self {
        Self {
            ok: true,
            acted,
            summary: summary.into(),
            feedback: feedback.into(),
            spoke: None,
            finished: None,
            inspect_image: None,
        }
    }

    fn err(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            ok: false,
            acted: false,
            summary: message.clone(),
            feedback: message,
            spoke: None,
            finished: None,
            inspect_image: None,
        }
    }
}

fn element(snapshot: Option<&AxSnapshot>, index: u32) -> Result<&ElementInfo, String> {
    let snapshot = snapshot.ok_or_else(|| {
        "Chưa có bảng phần tử accessibility; hãy chờ màn hình kế tiếp.".to_string()
    })?;
    snapshot
        .elements
        .iter()
        .find(|element| element.index == index)
        .ok_or_else(|| format!("Không tìm thấy phần tử #{index} trong snapshot hiện tại."))
}

fn element_center(element: &ElementInfo) -> (i32, i32) {
    element.bounds.center()
}

fn has_pattern(element: &ElementInfo, pattern: &str) -> bool {
    element.patterns.iter().any(|item| item == pattern)
}

fn smallest_invokable_at(snapshot: Option<&AxSnapshot>, sx: i32, sy: i32) -> Option<&ElementInfo> {
    let snapshot = snapshot?;
    snapshot
        .elements
        .iter()
        .filter(|element| {
            element.enabled
                && !element.is_password
                && has_pattern(element, "invoke")
                && element.bounds.contains(sx, sy)
        })
        .min_by_key(|element| element.bounds.area())
}

fn background_unsupported(what: &str) -> Result<ExecOutcome, String> {
    Err(format!(
        "Chế độ Nền không hỗ trợ '{what}' trực tiếp; hãy dùng lệnh phần tử #N hoặc chuyển sang chế độ Drive."
    ))
}

async fn emit_tasks(shared: &Shared) {
    let tasks = shared.tasks_snapshot();
    shared
        .emit(windagent_assistant_api::AssistantUpdate::TaskList { tasks })
        .await;
}

pub async fn execute_command(
    shared: &Arc<Shared>,
    ctx: &ExecContext<'_>,
    command: &Command,
    held: &mut HeldState,
) -> ExecOutcome {
    match execute_inner(shared, ctx, command, held).await {
        Ok(outcome) => outcome,
        Err(message) => ExecOutcome::err(message),
    }
}

async fn execute_inner(
    shared: &Arc<Shared>,
    ctx: &ExecContext<'_>,
    command: &Command,
    held: &mut HeldState,
) -> Result<ExecOutcome, String> {
    if ctx.mode == AssistantMode::Guide && command.is_acting() {
        return Err("Chế độ Hướng dẫn không thao tác trên máy.".to_string());
    }
    if ctx.mode == AssistantMode::DryRun && command.is_acting() {
        return Err("Lệnh thao tác không được gửi trong chế độ dry-run.".to_string());
    }
    let desktop = &*shared.deps.desktop;
    let to_screen = |x: i32, y: i32| ctx.frame.frame_to_screen(f64::from(x), f64::from(y));
    match command {
        Command::Move { x, y } => {
            if ctx.mode != AssistantMode::Drive {
                background_unsupported("move")?;
            }
            let (sx, sy) = to_screen(*x, *y);
            desktop.move_to(sx, sy).await?;
            Ok(ExecOutcome::ok(
                format!("Đã di chuyển con trỏ tới {sx},{sy}."),
                format!("move {x} {y} -> màn hình {sx},{sy}"),
                true,
            ))
        }
        Command::Click {
            x,
            y,
            button,
            count,
        } => {
            let (sx, sy) = to_screen(*x, *y);
            match ctx.mode {
                AssistantMode::Background => {
                    let Some(target) = smallest_invokable_at(ctx.snapshot, sx, sy) else {
                        return Err(
                            "Chế độ Nền không tìm thấy phần tử invoke tại điểm này; hãy dùng #N hoặc chuyển Drive."
                                .to_string(),
                        );
                    };
                    let snapshot = ctx.snapshot.expect("snapshot exists when element found");
                    desktop.invoke(&snapshot.snapshot_id, target.index).await?;
                    Ok(ExecOutcome::ok(
                        format!("Đã invoke nền #{} \"{}\".", target.index, target.name),
                        format!(
                            "click nền #{} ({} {})",
                            target.index, target.role, target.name
                        ),
                        true,
                    ))
                }
                AssistantMode::Drive => {
                    let total = (*count).clamp(1, 5);
                    desktop.click(sx, sy, *button, total).await?;
                    Ok(ExecOutcome::ok(
                        format!("Đã click {button:?} tại {sx},{sy} ×{total}."),
                        format!("click {x} {y} {button:?} x{total}"),
                        true,
                    ))
                }
                _ => Err("Chế độ hiện tại không thể click.".to_string()),
            }
        }
        Command::Double { x, y } => {
            let (sx, sy) = to_screen(*x, *y);
            match ctx.mode {
                AssistantMode::Background => {
                    let Some(target) = smallest_invokable_at(ctx.snapshot, sx, sy) else {
                        return Err(
                            "Chế độ Nền không tìm thấy phần tử invoke tại điểm này; hãy dùng #N hoặc chuyển Drive."
                                .to_string(),
                        );
                    };
                    let snapshot = ctx.snapshot.expect("snapshot exists when element found");
                    desktop.invoke(&snapshot.snapshot_id, target.index).await?;
                    Ok(ExecOutcome::ok(
                        format!("Đã invoke nền #{} \"{}\".", target.index, target.name),
                        format!("double -> invoke nền #{}, {}", target.index, target.name),
                        true,
                    ))
                }
                AssistantMode::Drive => {
                    desktop.click(sx, sy, MouseButton::Left, 2).await?;
                    Ok(ExecOutcome::ok(
                        format!("Đã double click tại {sx},{sy}."),
                        format!("double {x} {y}"),
                        true,
                    ))
                }
                _ => Err("Chế độ hiện tại không thể double click.".to_string()),
            }
        }
        Command::Drag { x1, y1, x2, y2 } => {
            if ctx.mode != AssistantMode::Drive {
                background_unsupported("drag")?;
            }
            let (sx1, sy1) = to_screen(*x1, *y1);
            let (sx2, sy2) = to_screen(*x2, *y2);
            desktop
                .drag((sx1, sy1), (sx2, sy2), MouseButton::Left)
                .await?;
            Ok(ExecOutcome::ok(
                format!("Đã kéo từ {sx1},{sy1} tới {sx2},{sy2}."),
                format!("drag {x1} {y1} -> {x2} {y2}"),
                true,
            ))
        }
        Command::Scroll { x, y, dx, dy } => {
            if ctx.mode != AssistantMode::Drive {
                background_unsupported("scroll")?;
            }
            let (sx, sy) = to_screen(*x, *y);
            desktop.scroll(sx, sy, *dx, *dy).await?;
            Ok(ExecOutcome::ok(
                format!("Đã cuộn ({dx},{dy}) tại {sx},{sy}."),
                format!("scroll {x} {y} {dx} {dy}"),
                true,
            ))
        }
        Command::TypeText { text } => {
            if ctx.mode != AssistantMode::Drive {
                background_unsupported("type")?;
            }
            desktop.type_text(text).await?;
            Ok(ExecOutcome::ok(
                format!("Đã gõ {} ký tự.", text.chars().count()),
                format!("type \"{}\"", clip_chars(text, 60)),
                true,
            ))
        }
        Command::Press { chord } => {
            if ctx.mode != AssistantMode::Drive {
                background_unsupported("press")?;
            }
            desktop.press(chord).await?;
            Ok(ExecOutcome::ok(
                format!("Đã nhấn {chord}."),
                format!("press {chord}"),
                true,
            ))
        }
        Command::HoldKey { key } => {
            if ctx.mode != AssistantMode::Drive {
                background_unsupported("hold")?;
            }
            if !held.keys.iter().any(|item| item.eq_ignore_ascii_case(key)) {
                held.keys.push(key.to_ascii_lowercase());
            }
            desktop.key_down(key).await?;
            Ok(ExecOutcome::ok(
                format!("Đang giữ phím {key}."),
                format!("hold {key}"),
                true,
            ))
        }
        Command::ReleaseKey { key } => {
            if ctx.mode != AssistantMode::Drive {
                background_unsupported("release")?;
            }
            desktop.key_up(key).await?;
            held.keys.retain(|item| !item.eq_ignore_ascii_case(key));
            Ok(ExecOutcome::ok(
                format!("Đã nhả phím {key}."),
                format!("release {key}"),
                true,
            ))
        }
        Command::HoldMouse { button } => {
            if ctx.mode != AssistantMode::Drive {
                background_unsupported("hold mouse")?;
            }
            if !held.mouse.contains(button) {
                held.mouse.push(*button);
            }
            desktop.mouse_down(*button).await?;
            Ok(ExecOutcome::ok(
                format!("Đang giữ chuột {button:?}."),
                format!("hold mouse {button:?}"),
                true,
            ))
        }
        Command::ReleaseMouse { button } => {
            if ctx.mode != AssistantMode::Drive {
                background_unsupported("release mouse")?;
            }
            desktop.mouse_up(*button).await?;
            held.mouse.retain(|item| item != button);
            Ok(ExecOutcome::ok(
                format!("Đã nhả chuột {button:?}."),
                format!("release mouse {button:?}"),
                true,
            ))
        }
        Command::Wait { ms } => {
            tokio::time::sleep(Duration::from_millis((*ms).min(10_000))).await;
            Ok(ExecOutcome::ok(
                format!("Đã chờ {ms} ms."),
                format!("wait {ms}"),
                false,
            ))
        }
        Command::Inspect { x, y, w, h } => {
            let png = crop_frame_png(ctx.frame, *x, *y, *w, *h)?;
            let mut outcome = ExecOutcome::ok(
                format!("Đã phóng to vùng {x},{y} {w}x{h}."),
                format!("inspect {x} {y} {w} {h} (ảnh phóng to sẽ có ở lượt sau)"),
                false,
            );
            outcome.inspect_image = Some(png);
            Ok(outcome)
        }
        Command::Say { text } => {
            let mut outcome = ExecOutcome::ok(
                format!("Đã nói: {text}"),
                format!("say \"{}\"", clip_chars(text, 80)),
                false,
            );
            outcome.spoke = Some(text.clone());
            Ok(outcome)
        }
        Command::Answer { text } => {
            let mut outcome = ExecOutcome::ok(
                format!("Đã trả lời: {text}"),
                format!("answer \"{}\"", clip_chars(text, 80)),
                false,
            );
            outcome.spoke = Some(text.clone());
            Ok(outcome)
        }
        Command::Done { summary } => {
            let mut outcome = ExecOutcome::ok(
                format!("Hoàn thành: {summary}"),
                format!("done \"{}\"", clip_chars(summary, 80)),
                false,
            );
            if !summary.trim().is_empty() {
                outcome.spoke = Some(summary.clone());
            }
            outcome.finished = Some(summary.clone());
            Ok(outcome)
        }
        Command::Note { text } => {
            shared.add_note(text.clone());
            Ok(ExecOutcome::ok(
                "Đã ghi chú.".to_string(),
                format!("note \"{}\"", clip_chars(text, 80)),
                false,
            ))
        }
        Command::TaskAdd { text } => {
            let task = shared.task_add(text.clone(), false);
            emit_tasks(shared).await;
            Ok(ExecOutcome::ok(
                format!("Đã thêm tác vụ #{}: {text}", task.id.get()),
                format!("task add #{}", task.id.get()),
                false,
            ))
        }
        Command::TaskActivate { id } => {
            let target = u64::from(*id);
            if shared.task_activate(target).is_some() {
                emit_tasks(shared).await;
                Ok(ExecOutcome::ok(
                    format!("Đã kích hoạt tác vụ #{target}."),
                    format!("task activate {target}"),
                    false,
                ))
            } else {
                Err(format!("Không tồn tại tác vụ #{target}."))
            }
        }
        Command::TaskDone { id } => {
            let target = u64::from(*id);
            if shared
                .task_finish(target, AssistantTaskStatus::Done, None)
                .is_some()
            {
                emit_tasks(shared).await;
                Ok(ExecOutcome::ok(
                    format!("Đã đánh dấu tác vụ #{target} hoàn tất."),
                    format!("task done {target}"),
                    false,
                ))
            } else {
                Err(format!("Không tồn tại tác vụ #{target}."))
            }
        }
        Command::Open { target } => {
            if ctx.mode == AssistantMode::Guide {
                return Err("Chế độ Hướng dẫn không mở ứng dụng.".to_string());
            }
            let summary = desktop.open(target).await?;
            Ok(ExecOutcome::ok(
                summary.clone(),
                format!("open \"{target}\": {summary}"),
                true,
            ))
        }
        Command::Point { label } => {
            let needle = label.trim().to_lowercase();
            let found = ctx.snapshot.and_then(|snapshot| {
                snapshot.elements.iter().find(|element| {
                    !element.name.is_empty() && element.name.to_lowercase().contains(&needle)
                })
            });
            match found {
                Some(element) => Ok(ExecOutcome::ok(
                    format!(
                        "Chỉ vào #{} {} \"{}\" tại @{},{}.",
                        element.index,
                        element.role,
                        element.name,
                        element_center(element).0,
                        element_center(element).1
                    ),
                    format!("point \"{label}\" -> #{}", element.index),
                    false,
                )),
                None => Ok(ExecOutcome::ok(
                    format!("Không tìm thấy phần tử khớp '{label}' để chỉ."),
                    format!("point \"{label}\" (không khớp phần tử)"),
                    false,
                )),
            }
        }
        Command::FocusElement { index } => {
            let snapshot = ctx
                .snapshot
                .ok_or_else(|| "Chưa có bảng phần tử accessibility.".to_string())?;
            let target = element(ctx.snapshot, *index)?;
            if let Err(error) = desktop.focus_element(&snapshot.snapshot_id, *index).await {
                if ctx.mode == AssistantMode::Drive {
                    let (cx, cy) = element_center(target);
                    desktop.click(cx, cy, MouseButton::Left, 1).await?;
                } else {
                    return Err(error);
                }
            }
            Ok(ExecOutcome::ok(
                format!("Đã focus #{} \"{}\".", target.index, target.name),
                format!("focus #{} {}", target.index, target.name),
                true,
            ))
        }
        Command::PressElement { index } => {
            let target = element(ctx.snapshot, *index)?;
            match ctx.mode {
                AssistantMode::Background => {
                    if !has_pattern(target, "invoke") {
                        return Err(format!(
                            "Phần tử #{} \"{}\" không hỗ trợ invoke nền; hãy chuyển Drive hoặc dùng toạ độ.",
                            target.index, target.name
                        ));
                    }
                    let snapshot = ctx.snapshot.expect("snapshot exists");
                    desktop.invoke(&snapshot.snapshot_id, *index).await?;
                    Ok(ExecOutcome::ok(
                        format!("Đã invoke nền #{} \"{}\".", target.index, target.name),
                        format!("press #{} -> invoke nền", target.index),
                        true,
                    ))
                }
                AssistantMode::Drive => {
                    let (cx, cy) = element_center(target);
                    desktop.click(cx, cy, MouseButton::Left, 1).await?;
                    Ok(ExecOutcome::ok(
                        format!(
                            "Đã click #{} \"{}\" tại {cx},{cy}.",
                            target.index, target.name
                        ),
                        format!("press #{} -> click {cx},{cy}", target.index),
                        true,
                    ))
                }
                _ => Err("Chế độ hiện tại không thể nhấn phần tử.".to_string()),
            }
        }
        Command::TypeElement { index, text } => {
            let target = element(ctx.snapshot, *index)?;
            match ctx.mode {
                AssistantMode::Background => {
                    if !has_pattern(target, "value") {
                        return Err(format!(
                            "Phần tử #{} \"{}\" không hỗ trợ đặt giá trị nền (value pattern); hãy chuyển Drive.",
                            target.index, target.name
                        ));
                    }
                    let snapshot = ctx.snapshot.expect("snapshot exists");
                    desktop
                        .set_value(&snapshot.snapshot_id, *index, text)
                        .await?;
                    Ok(ExecOutcome::ok(
                        format!(
                            "Đã nhập nền {} ký tự vào #{} \"{}\".",
                            text.chars().count(),
                            target.index,
                            target.name
                        ),
                        format!("type #{} -> value pattern", target.index),
                        true,
                    ))
                }
                AssistantMode::Drive => {
                    let snapshot = ctx.snapshot.expect("snapshot exists");
                    if desktop
                        .focus_element(&snapshot.snapshot_id, *index)
                        .await
                        .is_err()
                    {
                        let (cx, cy) = element_center(target);
                        desktop.click(cx, cy, MouseButton::Left, 1).await?;
                    }
                    desktop.type_text(text).await?;
                    Ok(ExecOutcome::ok(
                        format!(
                            "Đã gõ {} ký tự vào #{} \"{}\".",
                            text.chars().count(),
                            target.index,
                            target.name
                        ),
                        format!("type #{} {}", target.index, clip_chars(text, 40)),
                        true,
                    ))
                }
                _ => Err("Chế độ hiện tại không thể nhập vào phần tử.".to_string()),
            }
        }
    }
}

fn crop_frame_png(frame: &CapturedFrame, x: i32, y: i32, w: u32, h: u32) -> Result<String, String> {
    if frame.width == 0 || frame.height == 0 {
        return Err("Chưa có khung hình để phóng to.".to_string());
    }
    let x0 = x.clamp(0, i32::try_from(frame.width.saturating_sub(1)).unwrap_or(0)) as u32;
    let y0 = y.clamp(
        0,
        i32::try_from(frame.height.saturating_sub(1)).unwrap_or(0),
    ) as u32;
    let crop_w = w.max(1).min(frame.width.saturating_sub(x0)).max(1);
    let crop_h = h.max(1).min(frame.height.saturating_sub(y0)).max(1);
    let mut rgb = Vec::with_capacity((crop_w as usize) * (crop_h as usize) * 3);
    for row in 0..crop_h {
        let src_y = y0 + row;
        let start = ((src_y as usize) * (frame.width as usize) + (x0 as usize)) * 3;
        let end = start + (crop_w as usize) * 3;
        if end <= frame.rgb.len() {
            rgb.extend_from_slice(&frame.rgb[start..end]);
        } else {
            rgb.resize(rgb.len() + (crop_w as usize) * 3, 0);
        }
    }
    let png = encode_png_rgb(crop_w, crop_h, &rgb);
    Ok(windagent_text::encode_base64(&png))
}

/// Builds decision images from the latest frame (single screenshot).
#[must_use]
pub fn decision_images(frame: &CapturedFrame) -> DecisionImages {
    let png = encode_png_rgb(frame.width, frame.height, &frame.rgb);
    DecisionImages {
        png_base64: vec![windagent_text::encode_base64(&png)],
    }
}

/// Resolves the element targeted by a command for gate context (name/password).
#[must_use]
pub fn command_target<'a>(
    snapshot: Option<&'a AxSnapshot>,
    frame: &CapturedFrame,
    command: &Command,
) -> Option<&'a ElementInfo> {
    match command {
        Command::PressElement { index }
        | Command::FocusElement { index }
        | Command::TypeElement { index, .. } => element(snapshot, *index).ok(),
        Command::Click { x, y, .. } | Command::Double { x, y } => {
            let (sx, sy) = frame.frame_to_screen(f64::from(*x), f64::from(*y));
            let snapshot = snapshot?;
            snapshot
                .elements
                .iter()
                .filter(|element| element.bounds.contains(sx, sy))
                .min_by_key(|element| element.bounds.area())
        }
        _ => None,
    }
}
