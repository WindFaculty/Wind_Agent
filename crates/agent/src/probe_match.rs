//! Shell command segmentation used to match probes.

/// Các segment lệnh tách tại `&&`, `;` và xuống dòng không nằm trong nháy;
/// mỗi segment được gộp khoảng trắng ngoài nháy về một dấu cách.
pub(crate) fn split_command_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let (mut single, mut double, mut escaped) = (false, false, false);
    let chars: Vec<char> = command.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if escaped {
            current.push(c);
            escaped = false;
        } else if c == '\\' && !single {
            current.push(c);
            escaped = true;
        } else if c == '\'' && !double {
            single = !single;
            current.push(c);
        } else if c == '"' && !single {
            double = !double;
            current.push(c);
        } else if !single && !double && c == '&' && chars.get(i + 1) == Some(&'&') {
            segments.push(std::mem::take(&mut current));
            i += 1;
        } else if !single && !double && (c == ';' || c == '\n') {
            segments.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
        i += 1;
    }
    segments.push(current);
    segments
        .into_iter()
        .map(|segment| normalize_segment(&segment))
        .filter(|segment| !segment.is_empty())
        .collect()
}

fn normalize_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    let (mut single, mut double, mut escaped, mut pending_space) = (false, false, false, false);
    for c in segment.chars() {
        if escaped {
            out.push(c);
            escaped = false;
        } else if c == '\\' && !single {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
            escaped = true;
        } else if c == '\'' && !double {
            single = !single;
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        } else if c == '"' && !single {
            double = !double;
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        } else if !single && !double && c.is_whitespace() {
            pending_space = true;
        } else {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        }
    }
    out
}

/// Lệnh đã chạy có khớp probe của hàng không: mọi segment của probe phải
/// xuất hiện (theo thứ tự) nguyên vẹn thành một segment của lệnh đã chạy.
/// Khớp cả segment chứ không phải substring, nên `pytest x.py.bak` không
/// khớp probe `pytest x.py`, và `&&`/`;` trong nháy không tách segment.
#[must_use]
pub fn command_matches_probe(executed: &str, probe: &str) -> bool {
    let probe_segments = split_command_segments(probe);
    if probe_segments.is_empty() {
        return false;
    }
    let mut matched = 0;
    for segment in split_command_segments(executed) {
        if matched < probe_segments.len() && segment == probe_segments[matched] {
            matched += 1;
        }
    }
    matched == probe_segments.len()
}
