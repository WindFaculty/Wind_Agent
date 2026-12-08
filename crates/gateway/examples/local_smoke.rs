//! Manual live smoke test for the local Ollama pieces (not run by CI).
//!
//! Needs Ollama on 127.0.0.1:11434. Prints `ollama/status`, then classifies a
//! few prompts with the deterministic cascade and with the Ollama decision
//! model given as the first argument (default `tev1:4b-q4_K_M`).
//! Usage: `cargo run -p windagent-gateway --example local_smoke -- [model]`.

use std::time::Duration;

use windagent_gateway::auto::{
    build_classifier_state, classifier_questions, classify_deterministic,
};
use windagent_gateway::decision::{DecisionClient, DecisionRequest, HttpDecisionClient};
use windagent_gateway::ollama::{OLLAMA_DEFAULT_BASE_URL, status};

const PROMPTS: &[&str] = &[
    "chào bạn",
    "Sửa lỗi panic trong hàm parse_config ở src/config.rs và thêm test",
    "Tìm tin tức mới nhất về Tauri 2.13",
    "Mở trang vnexpress.net và đọc tiêu đề đầu tiên",
    "Design a migration plan for moving our storage layer from SQLite to Postgres with zero downtime, covering schema, dual writes, backfill and rollback",
];

#[tokio::main]
async fn main() {
    let model = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "tev1:4b-q4_K_M".to_string());
    let client = reqwest::Client::new();
    let st = status(&client, OLLAMA_DEFAULT_BASE_URL, true).await;
    println!("status: {st:?}");

    let decider = HttpDecisionClient::ollama(model.clone(), None).expect("client");
    for prompt in PROMPTS {
        let det = classify_deterministic(prompt);
        let request = DecisionRequest {
            state: build_classifier_state(prompt, ""),
            questions: classifier_questions(),
            images: Vec::new(),
            deadline: Duration::from_secs(60),
        };
        let started = std::time::Instant::now();
        let live = decider.decide(&request).await;
        let ms = started.elapsed().as_millis();
        match live {
            Ok(result) => println!(
                "{prompt:.40} | det={det:?} | {model} {ms} ms -> {:?}",
                result.answers
            ),
            Err(error) => println!("{prompt:.40} | det={det:?} | {model} error: {error}"),
        }
    }
}
