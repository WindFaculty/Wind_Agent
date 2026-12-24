//! Đánh dấu và tách kết quả tool là dữ liệu không đáng tin (SEC-G3-007).

/// Marks tool output as untrusted data (SEC-G3-007).
#[must_use]
pub(crate) fn wrap_untrusted(
    tool: &str,
    path: Option<&str>,
    text: &str,
    source: Option<&str>,
    url: Option<&str>,
) -> String {
    let escaped = crate::tool_api::escape_untrusted_close(text);
    let source = source.map_or_else(|| format!("tool:{tool}"), str::to_string);
    let mut attributes = format!("source=\"{}\"", source.replace('"', "&quot;"));
    if let Some(path) = path {
        attributes.push_str(&format!(" path=\"{}\"", path.replace('"', "&quot;")));
    }
    if let Some(url) = url {
        attributes.push_str(&format!(" url=\"{}\"", url.replace('"', "&quot;")));
    }
    format!("<untrusted {attributes}>\n{escaped}\n</untrusted>")
}

/// Phần text tool nằm trong khối [`wrap_untrusted`] của một kết quả đã lưu.
pub(crate) fn strip_untrusted(text: &str) -> &str {
    text.strip_prefix("<untrusted ")
        .and_then(|rest| rest.split_once(">\n"))
        .map_or(text, |(_, body)| {
            body.strip_suffix("\n</untrusted>").unwrap_or(body)
        })
}
