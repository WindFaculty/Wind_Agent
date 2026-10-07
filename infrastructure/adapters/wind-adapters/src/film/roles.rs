//! Director agent registry (desktop/08-film-director).
//!
//! The canonical agents a production stage may be assigned to, mirroring the
//! frozen UI canon (`features/film/state.tsx`): a stage key maps to the agent
//! that owns it, and the agent id maps to its product name and role. Core
//! persists `agent_id` + `agent_name`; this module is the single place those
//! names are defined, so the pipeline, the stage detail and the Director
//! service cannot drift apart.

/// One agent of the Director's production crew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectorAgent {
    pub id: &'static str,
    pub name: &'static str,
    pub role: &'static str,
}

/// Canon (`OWNERSHIP.md` mục 3, `features/film/state.tsx`).
pub const DIRECTOR_AGENTS: [DirectorAgent; 5] = [
    DirectorAgent {
        id: "sess-a1b2c3",
        name: "Film Director",
        role: "Orchestrator",
    },
    DirectorAgent {
        id: "sub-writer",
        name: "Writer",
        role: "Story · Script",
    },
    DirectorAgent {
        id: "sub-storyboard",
        name: "Storyboarder",
        role: "Storyboard · Panels",
    },
    DirectorAgent {
        id: "sub-asset",
        name: "Asset Wrangler",
        role: "Assets · Registry",
    },
    DirectorAgent {
        id: "sub-unreal",
        name: "Unreal Tech",
        role: "Scene setup · Shooting",
    },
];

/// The registry entry for an agent id, if the id is one of the canon agents.
pub fn agent(agent_id: &str) -> Option<&'static DirectorAgent> {
    DIRECTOR_AGENTS.iter().find(|agent| agent.id == agent_id)
}

/// The display name for an agent id: the canon name when known, otherwise the
/// id itself (a caller-supplied agent this core cannot name).
pub fn agent_name(agent_id: &str) -> String {
    agent(agent_id)
        .map(|agent| agent.name.to_string())
        .unwrap_or_else(|| agent_id.to_string())
}

/// The product role for an agent id, if known.
pub fn role_of_agent(agent_id: &str) -> Option<&'static str> {
    agent(agent_id).map(|agent| agent.role)
}

/// The default agent for a stage key, or `None` when the stage is unassigned
/// by default (lighting, camera, shooting, audio, edit, review, final).
pub fn default_agent(stage_key: &str) -> Option<&'static DirectorAgent> {
    let id = match stage_key {
        "idea" | "story" | "script" => "sub-writer",
        "storyboard" => "sub-storyboard",
        "assets" => "sub-asset",
        "scene_setup" | "character_acting" => "sub-unreal",
        _ => return None,
    };
    agent(id)
}

/// The work a stage can actually produce today.
///
/// Only story and script have a real sink (`film_documents`); every other
/// stage stays a pure state-machine transition until its producer branch
/// (desktop/11 Unreal, desktop/12 DaVinci, …) lands. Returning `None` is the
/// honest answer: no artifact may be fabricated for a stage with no producer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageWork {
    Story,
    Script,
}

pub fn stage_work(stage_key: &str) -> Option<StageWork> {
    match stage_key {
        "story" => Some(StageWork::Story),
        "script" => Some(StageWork::Script),
        _ => None,
    }
}
