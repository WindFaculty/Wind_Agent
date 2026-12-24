//! Pure text segment helpers shared by context and prompt composition.

use windagent_agent_api::tool::truncate_bytes;

/// Cắt head+tail `text` trong ngân sách `max_bytes` byte, chèn một marker do
/// caller cung cấp giữa hai đầu. Marker nhận số byte bị lược thật; độ dài
/// marker được chừa chỗ theo số byte tối đa nên kết quả không vượt `max_bytes`
/// (trừ khi `max_bytes` không đủ chỗ cho riêng marker, khi đó cắt cứng).
pub(crate) fn cap_head_tail_bytes(
    text: &str,
    max_bytes: usize,
    marker: impl Fn(usize) -> String,
) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let reserved = marker(text.len());
    let overhead = reserved.len().saturating_add(2);
    if max_bytes <= overhead {
        return truncate_bytes(text, max_bytes).0;
    }
    let budget = max_bytes - overhead;
    let head_budget = budget / 2;
    let tail_budget = budget - head_budget;
    let mut head_end = head_budget.min(text.len());
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len().saturating_sub(tail_budget);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if tail_start < head_end {
        tail_start = head_end;
    }
    let omitted = tail_start - head_end;
    let actual = marker(omitted);
    format!("{}\n{actual}\n{}", &text[..head_end], &text[tail_start..])
}

/// Wraps host-composed prompt data whose content can originate from files or
/// tools (memory, skills catalog, repo map, workspace instructions) so the
/// model sees it as untrusted reference data.
#[must_use]
pub(crate) fn wrap_untrusted_segment(source: &str, text: &str) -> String {
    format!(
        "<untrusted source=\"{source}\">\n{}\n</untrusted>",
        windagent_agent_api::tool::escape_untrusted_close(text)
    )
}
