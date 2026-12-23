mod common;

use std::time::Instant;

use common::*;
use windagent_codegraph::facts::*;
use windagent_protocol::v3::GraphLanguage;

const FILES: usize = 933;
const TYPES: usize = 10;
const CALLS: usize = 160;

/// Whole-repo size: ~933 files, ~19k symbols, ~149k calls. Run with
/// `cargo test --release -p windagent-codegraph --test resolve_scale -- --ignored --nocapture`.
#[test]
#[ignore]
fn resolve_full_repo_scale() {
    let mut files = Vec::with_capacity(FILES);
    for f in 0..FILES {
        let mut facts = file(
            &format!("crates/c{}/src/m{f}.rs", f % 20),
            GraphLanguage::Rust,
        );
        for t in 0..TYPES {
            facts.symbols.push(method(&format!("T{t}"), "run"));
            facts.symbols.push(method(&format!("T{t}"), "build"));
        }
        for s in 0..(19_301 / FILES) {
            facts.symbols.push(func(&format!("local_{f}_{s}")));
        }
        let free_count = facts.symbols.iter().filter(|s| s.owner.is_none()).count();
        for c in 0..CALLS {
            facts.calls.push(match c % 8 {
                0..=4 => typed_call(Some(0), &format!("T{}", c % TYPES), "run", 5),
                5 => bare(Some(0), &format!("local_{f}_{}", c % free_count.max(1)), 6),
                6 => method_call(Some(0), Receiver::Other, "expect", 7),
                _ => method_call(Some(0), Receiver::Other, "build", 8),
            });
        }
        files.push(facts);
    }
    let symbol_count: usize = files.iter().map(|f| f.symbols.len()).sum();
    let call_count: usize = files.iter().map(|f| f.calls.len()).sum();
    let start = Instant::now();
    let graph = build(files);
    let elapsed = start.elapsed();
    println!(
        "files={} symbols={} calls={} edges={} resolved={} elapsed={:?}",
        graph.files.len(),
        symbol_count,
        call_count,
        graph.edges.len(),
        graph.stats.iter().map(|s| s.resolved.get()).sum::<u64>(),
        elapsed
    );
    assert!(elapsed.as_millis() < 400, "resolution took {elapsed:?}");
}
