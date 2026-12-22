//! Freefall-style command language: one command per line, parsed from the
//! planner model's plain-text reply.

use windagent_desktop_control::MouseButton;

pub const MAX_COMMANDS_PER_TURN: usize = 6;
pub const MAX_TYPE_CHARS: usize = 2_000;

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Move {
        x: i32,
        y: i32,
    },
    Click {
        x: i32,
        y: i32,
        button: MouseButton,
        count: u32,
    },
    Double {
        x: i32,
        y: i32,
    },
    Drag {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
    },
    Scroll {
        x: i32,
        y: i32,
        dx: i32,
        dy: i32,
    },
    TypeText {
        text: String,
    },
    Press {
        chord: String,
    },
    HoldKey {
        key: String,
    },
    ReleaseKey {
        key: String,
    },
    HoldMouse {
        button: MouseButton,
    },
    ReleaseMouse {
        button: MouseButton,
    },
    Wait {
        ms: u64,
    },
    Inspect {
        x: i32,
        y: i32,
        w: u32,
        h: u32,
    },
    Say {
        text: String,
    },
    Answer {
        text: String,
    },
    Note {
        text: String,
    },
    TaskAdd {
        text: String,
    },
    TaskActivate {
        id: u32,
    },
    TaskDone {
        id: u32,
    },
    Done {
        summary: String,
    },
    Open {
        target: String,
    },
    Point {
        label: String,
    },
    FocusElement {
        index: u32,
    },
    PressElement {
        index: u32,
    },
    TypeElement {
        index: u32,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedLine {
    /// Original trimmed line, echoed back to the model in feedback/confirmed lists.
    pub raw: String,
    /// `Ok(command)` or the rejection reason fed back to the planner.
    pub result: Result<Command, String>,
}

impl Command {
    /// True when the command would change the computer (pointer, keyboard,
    /// clipboard or app launch). Observational/message commands return false.
    #[must_use]
    pub fn is_acting(&self) -> bool {
        matches!(
            self,
            Self::Move { .. }
                | Self::Click { .. }
                | Self::Double { .. }
                | Self::Drag { .. }
                | Self::Scroll { .. }
                | Self::TypeText { .. }
                | Self::Press { .. }
                | Self::HoldKey { .. }
                | Self::ReleaseKey { .. }
                | Self::HoldMouse { .. }
                | Self::ReleaseMouse { .. }
                | Self::Open { .. }
                | Self::FocusElement { .. }
                | Self::PressElement { .. }
                | Self::TypeElement { .. }
        )
    }
}

/// Renders a parsed command back to its canonical line (used for instant
/// commands and activity logs).
#[must_use]
pub fn render_line(command: &Command) -> String {
    let quote = |text: &str| format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
    match command {
        Command::Move { x, y } => format!("move {x} {y}"),
        Command::Click {
            x,
            y,
            button,
            count,
        } => {
            let name = match button {
                MouseButton::Left => "left",
                MouseButton::Right => "right",
                MouseButton::Middle => "middle",
            };
            format!("click {x} {y} {name} x{count}")
        }
        Command::Double { x, y } => format!("double {x} {y}"),
        Command::Drag { x1, y1, x2, y2 } => format!("drag {x1} {y1} {x2} {y2}"),
        Command::Scroll { x, y, dx, dy } => format!("scroll {x} {y} {dx} {dy}"),
        Command::TypeText { text } => format!("type {}", quote(text)),
        Command::Press { chord } => format!("press {chord}"),
        Command::HoldKey { key } => format!("hold {key}"),
        Command::ReleaseKey { key } => format!("release {key}"),
        Command::HoldMouse { button } => format!("hold mouse {button:?}"),
        Command::ReleaseMouse { button } => format!("release mouse {button:?}"),
        Command::Wait { ms } => format!("wait {ms}"),
        Command::Inspect { x, y, w, h } => format!("inspect {x} {y} {w} {h}"),
        Command::Say { text } => format!("say {}", quote(text)),
        Command::Answer { text } => format!("answer {}", quote(text)),
        Command::Note { text } => format!("note {}", quote(text)),
        Command::TaskAdd { text } => format!("task add {}", quote(text)),
        Command::TaskActivate { id } => format!("task activate {id}"),
        Command::TaskDone { id } => format!("task done {id}"),
        Command::Done { summary } => format!("done {}", quote(summary)),
        Command::Open { target } => format!("open {}", quote(target)),
        Command::Point { label } => format!("point {}", quote(label)),
        Command::FocusElement { index } => format!("focus #{index}"),
        Command::PressElement { index } => format!("press #{index}"),
        Command::TypeElement { index, text } => format!("type #{index} {}", quote(text)),
    }
}

/// Parses every non-empty line of a model reply. Markdown code fences are
/// ignored; prose or malformed lines become rejected entries so the planner
/// loop can feed the reason back to the model.
#[must_use]
pub fn parse_reply(reply: &str) -> Vec<ParsedLine> {
    let mut out = Vec::new();
    for line in reply.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "```" || trimmed.starts_with("```") {
            continue;
        }
        let result = parse_line(trimmed);
        out.push(ParsedLine {
            raw: trimmed.to_string(),
            result,
        });
    }
    out
}

/// Parses one command line.
pub fn parse_line(line: &str) -> Result<Command, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err("Dòng lệnh rỗng.".to_string());
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("").to_ascii_lowercase();
    let rest = parts.next().unwrap_or("").trim();
    match head.as_str() {
        "move" => {
            let nums = ints(rest)?;
            match nums.as_slice() {
                [x, y] => Ok(Command::Move {
                    x: clamp_coord(*x),
                    y: clamp_coord(*y),
                }),
                _ => Err("Cú pháp: move X Y".to_string()),
            }
        }
        "click" => parse_click(rest),
        "double" => {
            let nums = ints(rest)?;
            match nums.as_slice() {
                [x, y] => Ok(Command::Double {
                    x: clamp_coord(*x),
                    y: clamp_coord(*y),
                }),
                _ => Err("Cú pháp: double X Y".to_string()),
            }
        }
        "drag" => {
            let nums = ints(rest)?;
            match nums.as_slice() {
                [x1, y1, x2, y2] => Ok(Command::Drag {
                    x1: clamp_coord(*x1),
                    y1: clamp_coord(*y1),
                    x2: clamp_coord(*x2),
                    y2: clamp_coord(*y2),
                }),
                _ => Err("Cú pháp: drag X1 Y1 X2 Y2".to_string()),
            }
        }
        "scroll" => {
            let nums = ints(rest)?;
            match nums.as_slice() {
                [x, y, dx, dy] => Ok(Command::Scroll {
                    x: clamp_coord(*x),
                    y: clamp_coord(*y),
                    dx: clamp_num(*dx),
                    dy: clamp_num(*dy),
                }),
                _ => Err("Cú pháp: scroll X Y DX DY".to_string()),
            }
        }
        "type" => parse_type(rest),
        "press" => parse_press(rest),
        "hold" => parse_hold_release(rest, true),
        "release" => parse_hold_release(rest, false),
        "wait" => {
            let nums = ints(rest)?;
            match nums.as_slice() {
                [ms] => Ok(Command::Wait {
                    ms: (*ms).clamp(0, 10_000) as u64,
                }),
                _ => Err("Cú pháp: wait MS".to_string()),
            }
        }
        "inspect" => {
            let nums = ints(rest)?;
            match nums.as_slice() {
                [x, y, w, h] => Ok(Command::Inspect {
                    x: clamp_coord(*x),
                    y: clamp_coord(*y),
                    w: (*w).clamp(1, 10_000) as u32,
                    h: (*h).clamp(1, 10_000) as u32,
                }),
                _ => Err("Cú pháp: inspect X Y W H".to_string()),
            }
        }
        "say" => Ok(Command::Say {
            text: quoted_text(rest)?,
        }),
        "answer" => Ok(Command::Answer {
            text: quoted_text(rest)?,
        }),
        "note" => Ok(Command::Note {
            text: quoted_text(rest)?,
        }),
        "done" => Ok(Command::Done {
            summary: quoted_text(rest)?,
        }),
        "open" => {
            let target = parse_open_target(rest)?;
            Ok(Command::Open { target })
        }
        "point" => Ok(Command::Point {
            label: quoted_text(rest)?,
        }),
        "task" => parse_task(rest),
        "focus" => {
            let index = element_ref(rest)?;
            Ok(Command::FocusElement { index })
        }
        other => Err(format!(
            "Lệnh không hỗ trợ: '{other}'. Chỉ trả lời bằng các dòng lệnh hợp lệ."
        )),
    }
}

fn clamp_coord(value: i32) -> i32 {
    value.clamp(-100_000, 100_000)
}

fn clamp_num(value: i32) -> i32 {
    value.clamp(-100_000, 100_000)
}

fn parse_click(rest: &str) -> Result<Command, String> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.len() < 2 {
        return Err("Cú pháp: click X Y [left|right|middle] [xN]".to_string());
    }
    let parse_num = |token: &str| -> Result<i32, String> {
        token
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .map(|value| clamp_coord(value.round() as i32))
            .ok_or_else(|| format!("Số không hợp lệ: '{token}'"))
    };
    let x = parse_num(tokens[0])?;
    let y = parse_num(tokens[1])?;
    let mut button = MouseButton::Left;
    let mut count = 1u32;
    for token in &tokens[2..] {
        let lower = token.to_ascii_lowercase();
        if let Some(n) = lower.strip_prefix('x').and_then(|n| n.parse::<u32>().ok()) {
            count = n.clamp(1, 5);
        } else if let Some(parsed) = MouseButton::parse(&lower) {
            button = parsed;
        } else {
            return Err(format!("Tham số click không hợp lệ: '{token}'"));
        }
    }
    Ok(Command::Click {
        x,
        y,
        button,
        count,
    })
}

fn parse_type(rest: &str) -> Result<Command, String> {
    let trimmed = rest.trim();
    if trimmed.starts_with('#') {
        let (reference, tail) = split_first_token(trimmed);
        let index = element_ref(reference)?;
        let text = quoted_text(tail)?;
        if text.chars().count() > MAX_TYPE_CHARS {
            return Err(format!("Văn bản quá dài (tối đa {MAX_TYPE_CHARS} ký tự)."));
        }
        return Ok(Command::TypeElement { index, text });
    }
    let text = quoted_text(trimmed)?;
    if text.chars().count() > MAX_TYPE_CHARS {
        return Err(format!("Văn bản quá dài (tối đa {MAX_TYPE_CHARS} ký tự)."));
    }
    Ok(Command::TypeText { text })
}

fn parse_press(rest: &str) -> Result<Command, String> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Err("Cú pháp: press KEY[+KEY] hoặc press #N".to_string());
    }
    if trimmed.starts_with('#') {
        return Ok(Command::PressElement {
            index: element_ref(trimmed)?,
        });
    }
    if trimmed.contains(char::is_whitespace) {
        return Err("Tổ hợp phím không được chứa khoảng trắng, ví dụ: ctrl+shift+t".to_string());
    }
    Ok(Command::Press {
        chord: trimmed.to_string(),
    })
}

fn parse_hold_release(rest: &str, hold: bool) -> Result<Command, String> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    match tokens.as_slice() {
        [] => {
            Err("Cú pháp: hold|release KEY hoặc hold|release mouse left|right|middle".to_string())
        }
        [first, rest @ ..] if first.eq_ignore_ascii_case("mouse") => {
            let button = rest
                .first()
                .and_then(|name| MouseButton::parse(name))
                .ok_or_else(|| "Nút chuột không hợp lệ (left|right|middle).".to_string())?;
            if rest.len() > 1 {
                return Err("Cú pháp: hold|release mouse left|right|middle".to_string());
            }
            Ok(if hold {
                Command::HoldMouse { button }
            } else {
                Command::ReleaseMouse { button }
            })
        }
        [key] => Ok(if hold {
            Command::HoldKey {
                key: (*key).to_string(),
            }
        } else {
            Command::ReleaseKey {
                key: (*key).to_string(),
            }
        }),
        _ => Err("Cú pháp: hold|release KEY hoặc hold|release mouse left|right|middle".to_string()),
    }
}

fn parse_open_target(rest: &str) -> Result<String, String> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Err("Cú pháp: open \"Tên ứng dụng hoặc URL\"".to_string());
    }
    let target = if trimmed.starts_with('"') {
        quoted_text(trimmed)?
    } else {
        trimmed.to_string()
    };
    if target.trim().is_empty() {
        return Err("Tên cần mở đang trống.".to_string());
    }
    Ok(target)
}

fn parse_task(rest: &str) -> Result<Command, String> {
    let (verb, tail) = split_first_token(rest);
    match verb.to_ascii_lowercase().as_str() {
        "add" => Ok(Command::TaskAdd {
            text: quoted_text(tail)?,
        }),
        "activate" | "done" => {
            let id = tail
                .trim()
                .parse::<u32>()
                .map_err(|_| "ID tác vụ không hợp lệ.".to_string())?;
            Ok(if verb.eq_ignore_ascii_case("activate") {
                Command::TaskActivate { id }
            } else {
                Command::TaskDone { id }
            })
        }
        _ => Err("Cú pháp: task add \"...\" | task activate ID | task done ID".to_string()),
    }
}

fn split_first_token(input: &str) -> (&str, &str) {
    let trimmed = input.trim();
    match trimmed.find(char::is_whitespace) {
        Some(index) => (&trimmed[..index], trimmed[index..].trim()),
        None => (trimmed, ""),
    }
}

fn ints(rest: &str) -> Result<Vec<i32>, String> {
    if rest.trim().is_empty() {
        return Err("Thiếu tham số số.".to_string());
    }
    rest.split_whitespace()
        .map(|token| {
            token
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .map(|value| value.round() as i32)
                .ok_or_else(|| format!("Số không hợp lệ: '{token}'"))
        })
        .collect()
}

fn element_ref(token: &str) -> Result<u32, String> {
    let trimmed = token.trim();
    let raw = trimmed
        .strip_prefix('#')
        .ok_or_else(|| format!("Tham chiếu phần tử phải có dạng #N: '{token}'"))?;
    let index = raw
        .parse::<u32>()
        .map_err(|_| format!("Tham chiếu phần tử không hợp lệ: '{token}'"))?;
    if index == 0 {
        return Err("Tham chiếu phần tử bắt đầu từ #1.".to_string());
    }
    Ok(index)
}

/// Parses a double-quoted string with `\"`, `\\`, `\n`, `\t` escapes.
pub fn quoted_text(rest: &str) -> Result<String, String> {
    let trimmed = rest.trim();
    let mut chars = trimmed.chars();
    if chars.next() != Some('"') {
        return Err("Văn bản phải được đặt trong dấu ngoặc kép \"...\".".to_string());
    }
    let mut out = String::new();
    let mut escaped = false;
    let mut closed = false;
    for ch in chars {
        if escaped {
            match ch {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                other => out.push(other),
            }
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => {
                closed = true;
                break;
            }
            other => out.push(other),
        }
    }
    if !closed {
        return Err("Thiếu dấu ngoặc kép đóng cho văn bản.".to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_drive_commands() {
        assert_eq!(
            parse_line("move 100 200").unwrap(),
            Command::Move { x: 100, y: 200 }
        );
        assert_eq!(
            parse_line("click 10 20 right x2").unwrap(),
            Command::Click {
                x: 10,
                y: 20,
                button: MouseButton::Right,
                count: 2
            }
        );
        assert_eq!(
            parse_line("double 5 6").unwrap(),
            Command::Double { x: 5, y: 6 }
        );
        assert_eq!(
            parse_line("drag 1 2 3 4").unwrap(),
            Command::Drag {
                x1: 1,
                y1: 2,
                x2: 3,
                y2: 4
            }
        );
        assert_eq!(
            parse_line("scroll 300 200 0 360").unwrap(),
            Command::Scroll {
                x: 300,
                y: 200,
                dx: 0,
                dy: 360
            }
        );
        assert_eq!(
            parse_line("press ctrl+shift+t").unwrap(),
            Command::Press {
                chord: "ctrl+shift+t".to_string()
            }
        );
        assert_eq!(parse_line("wait 500").unwrap(), Command::Wait { ms: 500 });
        assert_eq!(
            parse_line("wait 99999").unwrap(),
            Command::Wait { ms: 10_000 }
        );
    }

    #[test]
    fn parses_quoted_text_with_escapes() {
        assert_eq!(
            parse_line("type \"Hello \\\"world\\\"\\nline 2\"").unwrap(),
            Command::TypeText {
                text: "Hello \"world\"\nline 2".to_string()
            }
        );
        assert_eq!(
            parse_line("say \"Xong rồi\"").unwrap(),
            Command::Say {
                text: "Xong rồi".to_string()
            }
        );
        assert!(parse_line("type \"unterminated").is_err());
        assert!(parse_line("type plain text").is_err());
    }

    #[test]
    fn parses_element_commands() {
        assert_eq!(
            parse_line("press #3").unwrap(),
            Command::PressElement { index: 3 }
        );
        assert_eq!(
            parse_line("focus #2").unwrap(),
            Command::FocusElement { index: 2 }
        );
        assert_eq!(
            parse_line("type #4 \"xin chào\"").unwrap(),
            Command::TypeElement {
                index: 4,
                text: "xin chào".to_string()
            }
        );
        assert!(parse_line("press #0").is_err());
    }

    #[test]
    fn parses_task_note_open_and_done() {
        assert_eq!(
            parse_line("task add \"mở tài liệu\"").unwrap(),
            Command::TaskAdd {
                text: "mở tài liệu".to_string()
            }
        );
        assert_eq!(
            parse_line("task done 2").unwrap(),
            Command::TaskDone { id: 2 }
        );
        assert_eq!(
            parse_line("note \"ô này là tìm kiếm\"").unwrap(),
            Command::Note {
                text: "ô này là tìm kiếm".to_string()
            }
        );
        assert_eq!(
            parse_line("open \"Notepad\"").unwrap(),
            Command::Open {
                target: "Notepad".to_string()
            }
        );
        assert_eq!(
            parse_line("done \"Đã mở cửa sổ\"").unwrap(),
            Command::Done {
                summary: "Đã mở cửa sổ".to_string()
            }
        );
        assert_eq!(
            parse_line("answer \"Đây là nút Lưu\"").unwrap(),
            Command::Answer {
                text: "Đây là nút Lưu".to_string()
            }
        );
    }

    #[test]
    fn parses_hold_release_variants() {
        assert_eq!(
            parse_line("hold ctrl").unwrap(),
            Command::HoldKey {
                key: "ctrl".to_string()
            }
        );
        assert_eq!(
            parse_line("release mouse left").unwrap(),
            Command::ReleaseMouse {
                button: MouseButton::Left
            }
        );
        assert!(parse_line("hold mouse").is_err());
        assert!(parse_line("hold ctrl shift").is_err());
    }

    #[test]
    fn parse_reply_keeps_prose_as_rejected_entries() {
        let parsed = parse_reply("click 1 2\n```\nXin chào\nwait 100\n");
        assert_eq!(parsed.len(), 3);
        assert!(parsed[0].result.is_ok());
        assert!(parsed[1].result.is_err());
        assert!(parsed[2].result.is_ok());
    }
}
