//! Phần cố định của mỗi loại worker (system + tool specs + catalog) không vượt
//! 12.000 token theo ước lượng byte/2,89.

mod common;

use std::sync::Arc;

use common::*;
use windagent_agent::tools::ToolRegistry;
use windagent_agent::worker_kind::WorkerKind;
use windagent_protocol::v3::ContentBlock;

#[tokio::test]
async fn fixed_part_of_every_kind_stays_under_the_cap() {
    for kind in WorkerKind::ALL {
        let fixture = fixture(&[("README.md", "demo\n")]);
        let (session, _) = new_session(&fixture, "mock-1").await;
        let mut registry = ToolRegistry::m1();
        registry.register_worker_orch_tools();
        kind.apply(&mut registry);
        let tools: usize = registry
            .specs()
            .iter()
            .map(|spec| {
                spec.name.len() + spec.description.len() + spec.parameters.to_string().len()
            })
            .sum();
        session.set_tools(registry).expect("tools");
        let gateway = ScriptedGateway::new();
        gateway.push(text_reply("ok"));
        let gateway = Arc::new(gateway);
        let turn = session
            .prompt(
                vec![ContentBlock::Text {
                    text: "x".to_string(),
                }],
                None,
            )
            .await
            .expect("prompt");
        session
            .run_turn(&turn, gateway.clone())
            .await
            .expect("turn");
        let system = gateway.requests().remove(0).system;
        let listed: Vec<String> = session
            .skills()
            .expect("skills")
            .enabled_skills()
            .map(|skill| skill.name.clone())
            .collect();
        for skill in &listed {
            assert!(
                kind.spec().skills.contains(&skill.as_str()),
                "{kind:?}: {skill}"
            );
        }
        let total = (system.len() + tools) * 100 / 289;
        println!(
            "KIND {} system {} tools {} total {total} skills {listed:?}",
            kind.spec().name,
            system.len() * 100 / 289,
            tools * 100 / 289
        );
        assert!(total <= 12_000, "{kind:?}: {total}");
    }
}
