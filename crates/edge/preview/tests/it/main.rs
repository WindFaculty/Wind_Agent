use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use windagent_preview::{Preview, PreviewError, PreviewOptions, PreviewSource, SELECTION_SCRIPT};

struct Files;

impl PreviewSource for Files {
    fn read(&self, root_key: &str, path: &str) -> Result<Vec<u8>, PreviewError> {
        match (root_key, path) {
            ("ws", "docs/page.html") => Ok(b"<html><body><p>Xin ch\xc3\xa0o</p>".to_vec()),
            ("ws", "docs/style.css") => Ok(b"p{color:red}".to_vec()),
            ("ws", "docs/ảnh 1.bin") => Ok(b"0123456789".to_vec()),
            ("ws", "big") => Err(PreviewError::TooLarge),
            ("ws", ".env") => Err(PreviewError::Forbidden),
            _ => Err(PreviewError::NotFound),
        }
    }
}

struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

/// `url` without its scheme is `authority/path`.
fn split(url: &str) -> (&str, String) {
    let rest = url.strip_prefix("http://").unwrap();
    let (authority, path) = rest.split_once('/').unwrap();
    (authority, format!("/{path}"))
}

fn send(authority: &str, method: &str, path: &str, host: &str, extra: &str) -> Answer {
    let mut stream = TcpStream::connect(authority).unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n{extra}\r\n"
    )
    .unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    Answer {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

fn get(url: &str) -> Answer {
    let (authority, path) = split(url);
    send(authority, "GET", &path, authority, "")
}

fn start(options: PreviewOptions) -> Preview {
    Preview::start(Arc::new(Files), options).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_and_its_relative_files_are_served_with_the_guards() {
    let preview = start(PreviewOptions::default());
    let opened = preview.open("ws", "docs/page.html").unwrap();
    assert!(opened.url.starts_with("http://127.0.0.1:"));
    assert!(opened.expires_ms > 0);
    let ticket = opened.url.split('/').nth(3).unwrap();
    assert_eq!(ticket.len(), 64);

    let page = get(&opened.url);
    assert_eq!(page.status, 200);
    assert_eq!(
        page.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(page.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(page.header("cache-control"), Some("no-store"));
    assert_eq!(page.header("referrer-policy"), Some("no-referrer"));
    let policy = page.header("content-security-policy").unwrap();
    let (authority, _) = split(&opened.url);
    let own = format!("http://{authority}/{ticket}/");
    assert!(policy.starts_with("default-src 'none'"));
    assert!(policy.contains(&format!("connect-src {own} data: blob:;")));
    assert!(policy.ends_with("sandbox allow-scripts"));
    assert!(!policy.contains("*"));
    assert!(
        page.body
            .ends_with(&format!("\n<script>{SELECTION_SCRIPT}</script>\n"))
    );
    assert!(!SELECTION_SCRIPT.contains("</script"));

    let style = get(&opened.url.replace("page.html", "style.css"));
    assert_eq!(
        style.header("content-type"),
        Some("text/css; charset=utf-8")
    );
    assert_eq!(style.body, "p{color:red}");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_get_and_head_on_the_real_host_with_a_live_ticket() {
    let preview = start(PreviewOptions::default());
    let url = preview.open("ws", "docs/style.css").unwrap().url;
    let (authority, path) = split(&url);

    let head = send(authority, "HEAD", &path, authority, "");
    assert_eq!((head.status, head.body.as_str()), (200, ""));
    assert_eq!(head.header("content-length"), Some("12"));
    assert_eq!(send(authority, "POST", &path, authority, "").status, 405);
    let port = authority.rsplit_once(':').unwrap().1;
    for host in ["localhost", "evil.example"] {
        let host = format!("{host}:{port}");
        assert_eq!(send(authority, "GET", &path, &host, "").status, 403);
    }
    let wrong = format!("/{}/docs/style.css", "0".repeat(64));
    assert_eq!(send(authority, "GET", &wrong, authority, "").status, 404);
    for path in ["/", "/docs", &path.replace("docs/style.css", "")] {
        assert_eq!(send(authority, "GET", path, authority, "").status, 404);
    }
    for tail in ["%2e%2e/secret", "docs%5Cstyle.css", "docs/%252e", "NUL"] {
        let path = path.replace("docs/style.css", tail);
        assert_eq!(
            send(authority, "GET", &path, authority, "").status,
            404,
            "{tail}"
        );
    }

    preview.close(&url);
    assert_eq!(get(&url).status, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn source_errors_and_refused_paths() {
    let preview = start(PreviewOptions::default());
    for (path, status) in [("big", 413), (".env", 403), ("missing.html", 404)] {
        assert_eq!(get(&preview.open("ws", path).unwrap().url).status, status);
    }
    assert_eq!(
        get(&preview.open("other", "docs/style.css").unwrap().url).status,
        404
    );
    assert_eq!(preview.open("ws", "../x"), Err(PreviewError::Forbidden));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_single_range_is_served_and_the_script_is_appended_to_html_only() {
    let preview = start(PreviewOptions {
        html_script: Some("post('</script>')".to_owned()),
        ..PreviewOptions::default()
    });
    let page = get(&preview.open("ws", "docs/page.html").unwrap().url);
    assert!(
        page.body
            .ends_with("\n<script>post('<\\/script>')</script>\n")
    );

    let url = preview.open("ws", "docs/ảnh 1.bin").unwrap().url;
    assert!(url.ends_with("docs/%E1%BA%A3nh%201.bin"));
    assert_eq!(get(&url).body, "0123456789");
    let (authority, path) = split(&url);
    let part = send(authority, "GET", &path, authority, "Range: bytes=2-4\r\n");
    assert_eq!((part.status, part.body.as_str()), (206, "234"));
    assert_eq!(part.header("content-range"), Some("bytes 2-4/10"));
    let bad = send(authority, "GET", &path, authority, "Range: bytes=50-\r\n");
    assert_eq!(bad.status, 416);
    assert_eq!(bad.header("content-range"), Some("bytes */10"));
}

#[tokio::test(flavor = "multi_thread")]
async fn tickets_expire_unless_used_and_are_limited() {
    let preview = start(PreviewOptions {
        ticket_ttl: Duration::from_secs(2),
        max_tickets: 2,
        ..PreviewOptions::default()
    });
    let first = preview.open("ws", "docs/style.css").unwrap().url;
    let second = preview.open("ws", "docs/style.css").unwrap().url;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(get(&first).status, 200);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(get(&first).status, 200);
    assert_eq!(get(&second).status, 404);

    let third = preview.open("ws", "docs/style.css").unwrap().url;
    let fourth = preview.open("ws", "docs/style.css").unwrap().url;
    assert_eq!(get(&first).status, 404);
    assert_eq!((get(&third).status, get(&fourth).status), (200, 200));
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_server_stops_it() {
    let preview = start(PreviewOptions::default());
    let url = preview.open("ws", "docs/style.css").unwrap().url;
    let authority = split(&url).0.to_owned();
    drop(preview);
    for _ in 0..100 {
        if TcpStream::connect(&authority).is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the port is still open");
}
