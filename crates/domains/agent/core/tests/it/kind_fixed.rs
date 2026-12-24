//! Phần cố định của mỗi loại worker (system + tool specs + catalog) không vượt
//! 12.000 token theo ước lượng byte/2,89.

use windagent_agent_testkit as common;

use std::sync::Arc;
use windagent_toolset::BuiltinTools as _;

use common::*;
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_agent_api::tool::ToolRegistry;
use windagent_policy::Action;
use windagent_session_api::ContentBlock;
use windagent_tools_gui::desktop::{DesktopCall, DesktopService};
use windagent_toolset::worker_kind::WorkerKind;
use windagent_types::SessionId;

/// Chỉ để đăng ký `desktop_*`; không test nào gọi tới máy.
struct NoDesktop;

impl DesktopService for NoDesktop {
    fn plan<'a>(
        &'a self,
        _: &'a SessionId,
        _: &'a str,
        _: &'a DesktopCall,
    ) -> BoxFuture<'a, Result<Option<Action>, String>> {
        Box::pin(async { Err("test".to_string()) })
    }

    fn execute<'a>(
        &'a self,
        _: &'a SessionId,
        _: &'a DesktopCall,
        _: Option<&'a Action>,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async { Err("test".to_string()) })
    }

    fn stopped(&self, _: &SessionId) -> CancellationToken {
        CancellationToken::new()
    }
}

#[tokio::test]
async fn fixed_part_of_every_kind_stays_under_the_cap() {
    for kind in WorkerKind::ALL {
        let fixture = fixture(&[("README.md", "demo\n")]);
        let (session, _) = new_session(&fixture, "mock-1").await;
        let mut registry = ToolRegistry::m1();
        registry.register_worker_orch_tools();
        // Như host: hai nhóm tool này chỉ đăng ký cho loại tương ứng.
        if kind == WorkerKind::Web {
            registry.register_browser_tools();
        }
        if kind == WorkerKind::Desktop {
            registry.register_desktop_tools(Arc::new(NoDesktop));
        }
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
        // Câu "Order" của catalog không nhắc skill đã bị lọc theo loại.
        for (name, _) in windagent_skill::BUNDLED_SKILLS {
            assert!(
                listed.iter().any(|skill| skill == name) || !system.contains(name),
                "{kind:?}: system nhắc {name} không có trong catalog"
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
