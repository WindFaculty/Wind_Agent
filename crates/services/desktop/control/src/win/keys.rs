//! Key-name parsing for Windows virtual-key chords and hold/release.

/// Parses a chord such as `ctrl+shift+t` into the ordered virtual keys to
/// press (modifiers first, main key last). The second element of each tuple is
/// `true` when the virtual key itself is an extended key.
pub fn parse_chord_keys(chord: &str) -> Result<Vec<u16>, String> {
    let trimmed = chord.trim();
    if trimmed.is_empty() {
        return Err("Tổ hợp phím rỗng.".to_string());
    }
    let normalized = if let Some(prefix) = trimmed.strip_suffix("++") {
        format!("{prefix}+plus")
    } else {
        trimmed.to_string()
    };
    let parts: Vec<&str> = normalized.split('+').map(str::trim).collect();
    let mut keys: Vec<u16> = Vec::new();
    let mut last: Option<&str> = None;
    for (index, part) in parts.iter().enumerate() {
        let is_last = index + 1 == parts.len();
        if part.is_empty() {
            return Err(format!("Tổ hợp phím không hợp lệ: {chord}"));
        }
        if let Some(modifier) = modifier_vk(part) {
            if !keys.contains(&modifier) {
                keys.push(modifier);
            }
            if is_last {
                return Err(format!("Tổ hợp phím thiếu phím chính: {chord}"));
            }
            continue;
        }
        if !is_last {
            return Err(format!("Tổ hợp phím không hợp lệ: {chord}"));
        }
        let (vk, needs_shift) = key_vk(part)?;
        if needs_shift && !keys.contains(&0x10) {
            keys.push(0x10);
        }
        keys.push(vk);
        last = Some(part);
    }
    if last.is_none() && keys.is_empty() {
        return Err(format!("Tổ hợp phím không hợp lệ: {chord}"));
    }
    Ok(keys)
}

/// Resolves a single key name used by `hold` / `release`.
pub fn single_key_vk(name: &str) -> Result<u16, String> {
    let trimmed = name.trim();
    if let Some(modifier) = modifier_vk(trimmed) {
        return Ok(modifier);
    }
    let (vk, needs_shift) = key_vk(trimmed)?;
    if needs_shift {
        return Err(format!(
            "Phím '{trimmed}' cần Shift; hãy dùng tổ hợp như shift+{trimmed}."
        ));
    }
    Ok(vk)
}

fn modifier_vk(name: &str) -> Option<u16> {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(0x11),
        "shift" => Some(0x10),
        "alt" | "menu" => Some(0x12),
        "win" | "meta" | "cmd" | "command" | "super" => Some(0x5B),
        _ => None,
    }
}

fn key_vk(name: &str) -> Result<(u16, bool), String> {
    let lower = name.to_ascii_lowercase();
    let named = match lower.as_str() {
        "enter" | "return" => Some(0x0D),
        "tab" => Some(0x09),
        "esc" | "escape" => Some(0x1B),
        "space" => Some(0x20),
        "backspace" | "back" => Some(0x08),
        "delete" | "del" => Some(0x2E),
        "insert" | "ins" => Some(0x2D),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" | "prior" => Some(0x21),
        "pagedown" | "pgdn" | "next" => Some(0x22),
        "up" | "arrowup" => Some(0x26),
        "down" | "arrowdown" => Some(0x28),
        "left" | "arrowleft" => Some(0x25),
        "right" | "arrowright" => Some(0x27),
        "capslock" => Some(0x14),
        "numlock" => Some(0x90),
        "scrolllock" => Some(0x91),
        "printscreen" | "prtsc" => Some(0x2C),
        "pause" => Some(0x13),
        "apps" | "contextmenu" => Some(0x5D),
        "plus" => Some(0xBB),
        "minus" => Some(0xBD),
        _ => None,
    };
    if let Some(vk) = named {
        return Ok((vk, false));
    }
    if let Some(rest) = lower.strip_prefix('f')
        && let Ok(n) = rest.parse::<u8>()
        && (1..=24).contains(&n)
    {
        return Ok((0x70 + u16::from(n - 1), false));
    }
    let chars: Vec<char> = name.trim().chars().collect();
    if chars.len() == 1 {
        let ch = chars[0];
        if ch.is_ascii_alphabetic() {
            return Ok((ch.to_ascii_uppercase() as u16, false));
        }
        if ch.is_ascii_digit() {
            return Ok((ch as u16, false));
        }
        return punctuation_vk(ch);
    }
    Err(format!("Tên phím không hỗ trợ: {name}"))
}

fn punctuation_vk(ch: char) -> Result<(u16, bool), String> {
    let mapped = match ch {
        '=' => (0xBB, false),
        '+' => (0xBB, true),
        '-' => (0xBD, false),
        '_' => (0xBD, true),
        ',' => (0xBC, false),
        '<' => (0xBC, true),
        '.' => (0xBE, false),
        '>' => (0xBE, true),
        '/' => (0xBF, false),
        '?' => (0xBF, true),
        ';' => (0xBA, false),
        ':' => (0xBA, true),
        '\'' => (0xDE, false),
        '"' => (0xDE, true),
        '[' => (0xDB, false),
        '{' => (0xDB, true),
        '\\' => (0xDC, false),
        '|' => (0xDC, true),
        ']' => (0xDD, false),
        '}' => (0xDD, true),
        '`' => (0xC0, false),
        '~' => (0xC0, true),
        _ => return Err(format!("Tên phím không hỗ trợ: {ch}")),
    };
    Ok(mapped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chords_with_modifiers_and_final_key() {
        assert_eq!(
            parse_chord_keys("ctrl+shift+t").unwrap(),
            vec![0x11, 0x10, b'T' as u16]
        );
        assert_eq!(parse_chord_keys("alt+f4").unwrap(), vec![0x12, 0x73]);
        assert_eq!(parse_chord_keys("enter").unwrap(), vec![0x0D]);
        assert_eq!(parse_chord_keys("ctrl+=").unwrap(), vec![0x11, 0xBB]);
        assert_eq!(parse_chord_keys("ctrl+plus").unwrap(), vec![0x11, 0xBB]);
    }

    #[test]
    fn rejects_invalid_chords() {
        assert!(parse_chord_keys("").is_err());
        assert!(parse_chord_keys("ctrl+").is_err());
        assert!(parse_chord_keys("notakey").is_err());
    }

    #[test]
    fn resolves_hold_keys_and_shift_punctuation() {
        assert_eq!(single_key_vk("ctrl").unwrap(), 0x11);
        assert_eq!(single_key_vk("shift").unwrap(), 0x10);
        assert_eq!(single_key_vk("left").unwrap(), 0x25);
        assert!(single_key_vk("?").is_err());
    }
}
