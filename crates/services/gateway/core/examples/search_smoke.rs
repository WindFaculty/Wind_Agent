//! Manual live smoke test for `web_search` backends (not run by CI).
//!
//! Keys come from the environment only: `GEMINI_API_KEY`, `EXA_API_KEY`.
//! Usage: `cargo run -p windagent-gateway --example search_smoke -- <gemini|exa> "<query>"`.
//! Prints the formatted result text and citations, never a key.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use windagent_gateway::GatewayError;
use windagent_gateway::credentials::CredentialSource;
use windagent_gateway::search::{SearchClient, SearchClientConfig, SearchRequest};
use windagent_gateway_api::SearchBackend;
use windagent_gateway_api::WebSearchSettings;
use windagent_types::{ProviderId, SafeU64};
use zeroize::Zeroizing;

struct EnvCredentials;

impl CredentialSource for EnvCredentials {
    fn read(&self, provider: &ProviderId) -> Result<Option<Zeroizing<String>>, GatewayError> {
        let var = match provider.as_str() {
            "gemini" => "GEMINI_API_KEY",
            "exa" => "EXA_API_KEY",
            _ => return Ok(None),
        };
        Ok(std::env::var(var)
            .ok()
            .map(|value| Zeroizing::new(value.trim().to_string())))
    }

    fn exists(&self, provider: &ProviderId) -> bool {
        matches!(self.read(provider), Ok(Some(_)))
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let backend = match args.first().map(String::as_str) {
        Some("gemini") => SearchBackend::GeminiGrounding,
        Some("exa") => SearchBackend::Exa,
        _ => {
            eprintln!("usage: search_smoke <gemini|exa> \"<query>\"");
            std::process::exit(2);
        }
    };
    let query = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "Rust 1.97 release notes".into());
    let state = std::env::temp_dir().join(format!(
        "windagent-search-smoke-{}.json",
        std::process::id()
    ));
    let client = SearchClient::with_config(
        Arc::new(EnvCredentials),
        SearchClientConfig::default().with_gemini_state_path(state.clone()),
    );
    let settings = WebSearchSettings {
        backends: vec![backend],
        max_results: SafeU64::new(5),
    };
    let request = SearchRequest {
        query,
        max_results: Some(5),
        recency_days: None,
        include_domains: Vec::new(),
        exclude_domains: Vec::new(),
    };
    let started = std::time::Instant::now();
    match client
        .search(
            &request,
            Some(&settings),
            Some(&state),
            &CancellationToken::new(),
        )
        .await
    {
        Ok(output) => {
            println!("{}", output.text);
            println!(
                "--- {} citations, {} ms",
                output.citations.len(),
                started.elapsed().as_millis()
            );
        }
        Err(error) => {
            eprintln!("error: {}", error.to_vietnamese_message());
            std::process::exit(1);
        }
    }
}
