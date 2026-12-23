use std::ops::RangeInclusive;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State as AxumState};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;

use crate::{PreviewError, State, path};

pub(crate) async fn serve(AxumState(state): AxumState<Arc<State>>, request: Request) -> Response {
    let mut hosts = request.headers().get_all(header::HOST).iter();
    let host = hosts.next().and_then(|value| value.to_str().ok());
    // Another name for this address means a page reached it by DNS rebinding.
    if host != Some(state.authority.as_str()) || hosts.next().is_some() {
        return plain(StatusCode::FORBIDDEN);
    }
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        let mut response = plain(StatusCode::METHOD_NOT_ALLOWED);
        set(&mut response, header::ALLOW, "GET, HEAD");
        return response;
    }
    let Some((ticket, raw)) = request
        .uri()
        .path()
        .strip_prefix('/')
        .and_then(|rest| rest.split_once('/'))
    else {
        return plain(StatusCode::NOT_FOUND);
    };
    let Some(root_key) = state.tickets.redeem(ticket) else {
        return plain(StatusCode::NOT_FOUND);
    };
    let Some(file) = path::decode(raw) else {
        return plain(StatusCode::NOT_FOUND);
    };
    let source = Arc::clone(&state.source);
    let name = file.clone();
    let read = tokio::task::spawn_blocking(move || source.read(&root_key, &name)).await;
    let mut body = match read {
        Ok(Ok(body)) => body,
        Ok(Err(PreviewError::NotFound)) => return plain(StatusCode::NOT_FOUND),
        Ok(Err(PreviewError::Forbidden)) => return plain(StatusCode::FORBIDDEN),
        Ok(Err(PreviewError::TooLarge)) => return plain(StatusCode::PAYLOAD_TOO_LARGE),
        Err(_) => return plain(StatusCode::INTERNAL_SERVER_ERROR),
    };
    let kind = content_type(&file);
    if let Some(script) = &state.html_script
        && kind.starts_with("text/html")
    {
        // At the very end a parser still runs it, with or without `</body>`.
        let script = script.replace("</script", "<\\/script");
        body.extend_from_slice(format!("\n<script>{script}</script>\n").as_bytes());
    }

    let total = body.len();
    let range = request
        .headers()
        .get(header::RANGE)
        .filter(|_| request.method() == Method::GET);
    let mut response =
        match range.map(|value| value.to_str().ok().and_then(|v| parse_range(v, total))) {
            None => Response::new(Body::from(body)),
            Some(Some(range)) => {
                let content_range = format!("bytes {}-{}/{total}", range.start(), range.end());
                let mut response = Response::new(Body::from(body.drain(range).collect::<Vec<_>>()));
                *response.status_mut() = StatusCode::PARTIAL_CONTENT;
                set(&mut response, header::CONTENT_RANGE, &content_range);
                response
            }
            Some(None) => {
                let mut response = plain(StatusCode::RANGE_NOT_SATISFIABLE);
                set(
                    &mut response,
                    header::CONTENT_RANGE,
                    &format!("bytes */{total}"),
                );
                return response;
            }
        };
    set(&mut response, header::CONTENT_TYPE, kind);
    set(&mut response, header::ACCEPT_RANGES, "bytes");
    // The sandbox gives the page the origin `null`; fonts, modules and `fetch`
    // of its own files need this to be allowed.
    set(&mut response, header::ACCESS_CONTROL_ALLOW_ORIGIN, "null");
    let own = format!("http://{}/{ticket}/", state.authority);
    set(
        &mut response,
        header::CONTENT_SECURITY_POLICY,
        &policy(&own),
    );
    guard(&mut response);
    response
}

fn policy(own: &str) -> String {
    let mut policy = String::from("default-src 'none'");
    for (directive, extra) in [
        ("script-src", " 'unsafe-inline'"),
        ("style-src", " 'unsafe-inline'"),
        ("img-src", ""),
        ("font-src", ""),
        ("media-src", ""),
        ("connect-src", ""),
        ("frame-src", ""),
        ("worker-src", ""),
    ] {
        policy.push_str(&format!("; {directive} {own} data: blob:{extra}"));
    }
    policy.push_str("; base-uri 'none'; form-action 'none'; webrtc 'block'; sandbox allow-scripts");
    policy
}

fn plain(status: StatusCode) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    guard(&mut response);
    response
}

/// Headers of every answer, errors included.
fn guard(response: &mut Response) {
    set(response, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(response, header::CACHE_CONTROL, "no-store");
    set(response, header::REFERRER_POLICY, "no-referrer");
    set(response, header::X_DNS_PREFETCH_CONTROL, "off");
}

fn set(response: &mut Response, name: header::HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        response.headers_mut().insert(name, value);
    }
}

/// One range of `bytes`, cut to the file. `None` when it cannot be served.
fn parse_range(value: &str, total: usize) -> Option<RangeInclusive<usize>> {
    let (from, to) = value.strip_prefix("bytes=")?.split_once('-')?;
    let number = |text: &str| {
        text.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| text.parse::<usize>().ok())
            .flatten()
    };
    let last = total.checked_sub(1)?;
    let range = if from.is_empty() {
        let length = number(to)?;
        (length > 0).then(|| total.saturating_sub(length)..=last)?
    } else {
        let end = if to.is_empty() {
            last
        } else {
            number(to)?.min(last)
        };
        number(from)?..=end
    };
    (range.start() <= range.end()).then_some(range)
}

fn content_type(path: &str) -> &'static str {
    let extension = path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "txt" | "md" | "csv" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_range_is_cut_to_the_file_and_anything_else_refused() {
        assert_eq!(parse_range("bytes=0-3", 10), Some(0..=3));
        assert_eq!(parse_range("bytes=4-", 10), Some(4..=9));
        assert_eq!(parse_range("bytes=-3", 10), Some(7..=9));
        assert_eq!(parse_range("bytes=-30", 10), Some(0..=9));
        assert_eq!(parse_range("bytes=8-99", 10), Some(8..=9));
        for bad in [
            "bytes=10-",
            "bytes=5-4",
            "bytes=-0",
            "bytes=0-1,3-4",
            "items=0-1",
            "bytes=+1-2",
            "bytes=-",
        ] {
            assert_eq!(parse_range(bad, 10), None, "{bad}");
        }
        assert_eq!(parse_range("bytes=0-", 0), None);
    }
}
