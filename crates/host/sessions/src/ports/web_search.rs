//! Web search through the browser, for the gateway.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio_util::sync::CancellationToken;
use windagent_desktop_api::{Browser, BrowserError};
use windagent_gateway_api::{
    BoxFuture, BrowserSearchBackend, BrowserSearchError, SearchBackend, SearchEntry, SearchRequest,
};
use windagent_types::SessionId;

const DEFAULT_BROWSER_SEARCH_BASE: &str = "https://html.duckduckgo.com/html/";

/// [`BrowserSearchBackend`] backed by the [`Browser`] of the host
/// (DES-G5-213, ADR-G5-009). It navigates an ephemeral browser session to a
/// search results page, extracts links and snippets from the DOM, and stops
/// the ephemeral session on completion or cancellation.
pub struct BrowserSearch {
    manager: Arc<dyn Browser>,
    search_base_url: String,
    next_id: AtomicU64,
}

impl BrowserSearch {
    #[must_use]
    pub fn new(manager: Arc<dyn Browser>) -> Self {
        Self {
            manager,
            search_base_url: DEFAULT_BROWSER_SEARCH_BASE.to_string(),
            next_id: AtomicU64::new(1),
        }
    }

    fn build_search_url(&self, request: &SearchRequest) -> String {
        let mut query = request.query.trim().to_string();
        for domain in &request.include_domains {
            let trimmed = domain.trim();
            if !trimmed.is_empty() {
                query.push_str(" site:");
                query.push_str(trimmed);
            }
        }
        for domain in &request.exclude_domains {
            let trimmed = domain.trim();
            if !trimmed.is_empty() {
                query.push_str(" -site:");
                query.push_str(trimmed);
            }
        }
        let encoded = encode_query_component(&query);
        let sep = if self.search_base_url.contains('?') {
            '&'
        } else {
            '?'
        };
        format!("{}{}q={encoded}", self.search_base_url, sep)
    }
}

impl BrowserSearchBackend for BrowserSearch {
    fn search<'a>(
        &'a self,
        request: &'a SearchRequest,
        max_results: usize,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<SearchEntry>, BrowserSearchError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(BrowserSearchError::cancelled());
            }
            let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
            let session_id = SessionId::from(format!("web-search-{seq}"));
            let url = self.build_search_url(request);

            // A caller that goes away must not leave the page open.
            let stop = cancel.child_token();
            let _gone = stop.clone().drop_guard();
            let manager = Arc::clone(&self.manager);
            let result = tokio::spawn(async move {
                let result = async {
                    manager.open_url(&session_id, &url, &stop).await?;
                    manager
                        .extract_search_results(&session_id, max_results, &stop)
                        .await
                }
                .await;
                manager.stop_session(&session_id).await;
                manager.discard_session(&session_id).await;
                result
            })
            .await
            .map_err(|error| BrowserSearchError::failed(error.to_string()))?;

            match result {
                Ok(items) if items.is_empty() => Err(BrowserSearchError::failed(
                    "không trích xuất được kết quả tìm kiếm từ trình duyệt",
                )),
                Ok(items) => Ok(items
                    .into_iter()
                    .map(|item| SearchEntry {
                        title: item.title,
                        url: item.url,
                        date: None,
                        snippet: item.snippet,
                        backend: SearchBackend::Browser,
                    })
                    .collect()),
                Err(BrowserError::Cancelled) => Err(BrowserSearchError::cancelled()),
                Err(error) => Err(BrowserSearchError::failed(error.to_string())),
            }
        })
    }
}

fn encode_query_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push_str(&format!("{byte:02X}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use axum::{Router, response::Html, routing::get};
    use windagent_browser::{BrowserManager, LaunchOptions};

    use super::*;

    #[tokio::test]
    async fn a_search_leaves_no_browser_run_behind() {
        if windagent_platform::edge::find_edge().is_none() {
            eprintln!("SKIPPED: Microsoft Edge (msedge.exe) is not installed on this host.");
            return;
        }

        // Local results page with DDG-style markup.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind search site");
        let port = listener.local_addr().expect("addr").port();
        let app = Router::new()
            .route(
                "/search",
                get(|| async {
                    Html(
                        r#"<!doctype html>
<html>
<head><title>Search Results</title></head>
<body>
  <div class="result">
    <a class="result__a" href="https://example.org/one">One Title</a>
    <a class="result__snippet" href="https://example.org/one">One snippet.</a>
  </div>
  <div class="result">
    <a class="result__a" href="https://example.org/two">Two Title</a>
    <a class="result__snippet" href="https://example.org/two">Two snippet.</a>
  </div>
</body>
</html>"#,
                    )
                }),
            )
            .route("/slow", get(std::future::pending::<Html<&str>>));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let temp = tempfile::tempdir().expect("tempdir");
        let manager =
            BrowserManager::new(LaunchOptions::headless(temp.path().join("edge-profile")));
        let mut backend = BrowserSearch::new(manager.shared());
        backend.search_base_url = format!("http://127.0.0.1:{port}/search");

        let request = SearchRequest {
            query: "windagent".to_string(),
            max_results: None,
            recency_days: None,
            include_domains: Vec::new(),
            exclude_domains: Vec::new(),
        };
        let entries = backend
            .search(&request, 8, &CancellationToken::new())
            .await
            .expect("browser-backed search");
        assert_eq!(entries.len(), 2, "entries: {entries:?}");
        assert_eq!(entries[0].title, "One Title");
        assert_eq!(entries[0].url, "https://example.org/one");
        assert_eq!(entries[0].snippet, "One snippet.");
        assert_eq!(entries[1].title, "Two Title");

        // The ephemeral run must be gone from status (defect 4).
        let status = manager.status().await;
        assert!(
            !status
                .runs
                .iter()
                .any(|run| run.session_id.as_str().starts_with("web-search-")),
            "ephemeral search run leaked into status: {:?}",
            status.runs
        );

        // Nor may a search whose caller went away halfway.
        backend.search_base_url = format!("http://127.0.0.1:{port}/slow");
        let cancel = CancellationToken::new();
        let gone = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            backend.search(&request, 8, &cancel),
        );
        assert!(gone.await.is_err(), "the slow page answered");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while manager
            .status()
            .await
            .runs
            .iter()
            .any(|run| run.session_id.as_str().starts_with("web-search-"))
        {
            assert!(
                std::time::Instant::now() < deadline,
                "abandoned search left its run behind"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        manager.shutdown().await;
        server.abort();
    }
}
