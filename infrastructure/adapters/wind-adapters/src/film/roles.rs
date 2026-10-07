//! Director agent roles: the frozen UI canon plus the production registry
//! (desktop/08-film-director, desktop/09-film-subagents).
//!
//! Two layers live here, on purpose:
//!
//! * [`DirectorAgent`] / [`DIRECTOR_AGENTS`] — the five agents the pipeline page
//!   offers for assignment (`features/film/state.tsx`, `OWNERSHIP.md` mục 3).
//!   This is a wire/frontend canon and does not grow.
//! * [`FilmAgentRole`] / [`FilmRoleRegistry`] — the specialist worker registry
//!   of `wind_agent_v1.md` mục 31: eleven canon roles plus room for custom ones.
//!   A role carries its prompt, the stages it owns, the capability its output
//!   needs and the branch that owns the missing producer when this environment
//!   cannot run it. The Director instantiates a role's worker per project.
//!
//! Indices are load-bearing: `FILM_AGENT_ROLES` is ordered so the *first* role
//! that owns a stage key is the most specific one (`scene_setup` belongs to the
//! Scene Agent, not to the Unreal Tech the UI canon assigns it to by default).
//!
//! Honesty rule: a stage is producible only when the role's capability is
//! [`RoleCapability::Text`] and the stage has a real sink (`story`/`script`
//! documents today). Everything else returns [`StageProduction::Unavailable`]
//! naming the owning branch; no artifact is fabricated.

/// One agent of the frozen UI canon. Persisted as `agent_id` + `agent_name` on
/// a stage; the pipeline assignment picker offers exactly these.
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

/// What a role's output needs to exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleCapability {
    /// Text the Director can persist into a document sink today.
    Text,
    /// Storyboard imagery from the asset pipeline.
    Image,
    /// Assets (models, textures, materials) from the asset pipeline.
    Asset,
    /// A shot/render pass owned by desktop/11-film-unreal.
    Unreal,
    /// An audio pass owned by desktop/10-film-recording.
    Audio,
    /// A timeline/render owned by desktop/12-film-davinci.
    Video,
}

impl RoleCapability {
    pub const fn as_str(self) -> &'static str {
        match self {
            RoleCapability::Text => "text",
            RoleCapability::Image => "image",
            RoleCapability::Asset => "asset",
            RoleCapability::Unreal => "unreal",
            RoleCapability::Audio => "audio",
            RoleCapability::Video => "video",
        }
    }
}

/// One specialist role of the Director's crew (`wind_agent_v1.md` mục 31).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilmAgentRole {
    /// Stable role key, used in worker session keys and prompts.
    pub key: &'static str,
    /// The worker identity persisted as `production_stages.agent_id`.
    pub worker_id: &'static str,
    /// Display name persisted as `production_stages.agent_name`.
    pub label: &'static str,
    /// Short product role shown in a stage detail.
    pub display_role: &'static str,
    pub description: &'static str,
    /// The instruction the Director sends this worker's turns.
    pub prompt: &'static str,
    /// The stage keys this role owns. First match wins in the registry.
    pub stages: &'static [&'static str],
    pub capability: RoleCapability,
    /// The branch named when this role's stage cannot be produced here. For the
    /// writer that is this branch (a text sink beyond story/script has not
    /// landed); for engine roles it is the engine's owner.
    pub owner_branch: &'static str,
}

/// Canon specialist roles. Eleven today; a project may register more through
/// [`FilmRoleRegistry::register`], and nothing in this file assumes the count.
pub const FILM_AGENT_ROLES: [FilmAgentRole; 11] = [
    FilmAgentRole {
        key: "writer",
        worker_id: "sub-writer",
        label: "Writer",
        display_role: "Story · Script",
        description: "Writes the story and script drafts.",
        prompt: "Write the story or script draft: a logline, a synopsis and the key beats in \
                 production order for story, or scenes with headings, action and dialogue for \
                 script.",
        stages: &["idea", "story", "script"],
        capability: RoleCapability::Text,
        owner_branch: "desktop/09-film-subagents",
    },
    FilmAgentRole {
        key: "storyboard",
        worker_id: "sub-storyboard",
        label: "Storyboarder",
        display_role: "Storyboard · Panels",
        description: "Plans the storyboard panels from the script.",
        prompt: "Plan the storyboard panels for the script: one panel per shot with a caption and \
                 a camera note.",
        stages: &["storyboard"],
        capability: RoleCapability::Image,
        owner_branch: "desktop/02-assets",
    },
    FilmAgentRole {
        key: "asset",
        worker_id: "sub-asset",
        label: "Asset Wrangler",
        display_role: "Assets · Registry",
        description: "Prepares and registers the assets a production needs.",
        prompt: "Prepare the asset list for the production and register each asset with its kind.",
        stages: &["assets"],
        capability: RoleCapability::Asset,
        owner_branch: "desktop/02-assets",
    },
    FilmAgentRole {
        key: "character",
        worker_id: "sub-character",
        label: "Character Agent",
        display_role: "Character · Acting",
        description: "Directs character portrayal and acting.",
        prompt: "Describe each character's look, voice and acting notes for the scene.",
        stages: &["character_acting"],
        capability: RoleCapability::Unreal,
        owner_branch: "desktop/11-film-unreal",
    },
    FilmAgentRole {
        key: "scene",
        worker_id: "sub-scene",
        label: "Scene Agent",
        display_role: "Scene setup",
        description: "Sets up the scene environments.",
        prompt: "Describe the scene setup: location, set dressing and blocking.",
        stages: &["scene_setup"],
        capability: RoleCapability::Unreal,
        owner_branch: "desktop/11-film-unreal",
    },
    FilmAgentRole {
        key: "lighting",
        worker_id: "sub-lighting",
        label: "Lighting Agent",
        display_role: "Lighting",
        description: "Plans the lighting for each shot.",
        prompt: "Plan the lighting for the scene: key, fill and practicals per shot.",
        stages: &["lighting"],
        capability: RoleCapability::Unreal,
        owner_branch: "desktop/11-film-unreal",
    },
    FilmAgentRole {
        key: "camera",
        worker_id: "sub-camera",
        label: "Camera Agent",
        display_role: "Camera planning",
        description: "Plans camera moves, lenses and framing.",
        prompt: "Plan the camera for each shot: movement, lens, angle and framing.",
        stages: &["camera"],
        capability: RoleCapability::Unreal,
        owner_branch: "desktop/11-film-unreal",
    },
    FilmAgentRole {
        key: "unreal",
        worker_id: "sub-unreal",
        label: "Unreal Tech",
        display_role: "Scene setup · Shooting",
        description: "Runs the Unreal scene, shooting and render pass.",
        prompt: "Set up the Unreal scene and shoot the planned shots.",
        stages: &["shooting"],
        capability: RoleCapability::Unreal,
        owner_branch: "desktop/11-film-unreal",
    },
    FilmAgentRole {
        key: "audio",
        worker_id: "sub-audio",
        label: "Audio Agent",
        display_role: "Audio",
        description: "Records and edits the production audio.",
        prompt: "Produce the audio pass: dialogue, score and effects.",
        stages: &["audio"],
        capability: RoleCapability::Audio,
        owner_branch: "desktop/10-film-recording",
    },
    FilmAgentRole {
        key: "editor",
        worker_id: "sub-editor",
        label: "Editor",
        display_role: "DaVinci editing",
        description: "Assembles the timeline in DaVinci Resolve.",
        prompt: "Assemble the edit: timeline, transitions, color and subtitles.",
        stages: &["edit"],
        capability: RoleCapability::Video,
        owner_branch: "desktop/12-film-davinci",
    },
    FilmAgentRole {
        key: "reviewer",
        worker_id: "sub-reviewer",
        label: "Reviewer",
        display_role: "Review",
        description: "Reviews a stage's output and records the verdict.",
        prompt: "Review the stage output and state the verdict with the reasons.",
        stages: &["review"],
        capability: RoleCapability::Text,
        owner_branch: "desktop/09-film-subagents",
    },
];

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

/// What a stage's production path can do in this environment.
///
/// `Unavailable` is a real answer, not a failure: the role is assignable, the
/// stage advances through the state machine, and no output is fabricated. The
/// branch names who will make it producible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageProduction {
    /// A producer runs and its text lands in the stage's document sink.
    Producible(StageWork),
    /// The stage's role exists, but its output needs a branch not wired here.
    Unavailable {
        role: &'static str,
        branch: &'static str,
    },
    /// No registered role owns this stage; 03's state machine is all there is.
    Unassigned,
}

impl FilmAgentRole {
    /// The sink this role can fill for a stage, when its capability is text and
    /// the stage has one. Any other capability returns `None`.
    pub fn produces(&self, stage_key: &str) -> Option<StageWork> {
        if self.capability != RoleCapability::Text {
            return None;
        }
        stage_work(stage_key)
    }
}

/// The registry: the canon roles plus anything a project registers.
///
/// A value, not a global: the Director holds one per service and a test (or a
/// future command) can add a project-specific role without touching the canon.
#[derive(Debug, Clone, Default)]
pub struct FilmRoleRegistry {
    roles: Vec<FilmAgentRole>,
}

impl FilmRoleRegistry {
    /// The eleven canon roles, in ownership order (most specific first).
    pub fn canon() -> Self {
        Self {
            roles: FILM_AGENT_ROLES.to_vec(),
        }
    }

    /// Add a custom role, or replace a canon/custom entry with the same key.
    /// Replacement is deliberate: re-registering is how a project overrides a
    /// prompt without forking the canon.
    pub fn register(&mut self, role: FilmAgentRole) {
        match self
            .roles
            .iter_mut()
            .find(|existing| existing.key == role.key)
        {
            Some(existing) => *existing = role,
            None => self.roles.push(role),
        }
    }

    pub fn roles(&self) -> &[FilmAgentRole] {
        &self.roles
    }

    pub fn role(&self, key: &str) -> Option<&FilmAgentRole> {
        self.roles.iter().find(|role| role.key == key)
    }

    pub fn by_worker_id(&self, worker_id: &str) -> Option<&FilmAgentRole> {
        self.roles.iter().find(|role| role.worker_id == worker_id)
    }

    /// The role that owns a stage key. First match wins; a custom role appended
    /// to the registry cannot shadow the canon, a re-registered key can.
    pub fn for_stage(&self, stage_key: &str) -> Option<&FilmAgentRole> {
        self.roles
            .iter()
            .find(|role| role.stages.contains(&stage_key))
    }

    /// The acting role for a stage: the assigned worker's role when the worker
    /// is registered, otherwise the stage's owning role. An unknown agent id
    /// (an operator-supplied worker this core cannot name) falls back to the
    /// stage owner, exactly like 08 resolved work from the stage key.
    pub fn role_for(&self, stage_key: &str, agent_id: Option<&str>) -> Option<&FilmAgentRole> {
        agent_id
            .and_then(|worker_id| self.by_worker_id(worker_id))
            .or_else(|| self.for_stage(stage_key))
    }

    /// The typed production answer for a stage and its assigned agent.
    pub fn production_for(&self, stage_key: &str, agent_id: Option<&str>) -> StageProduction {
        match self.role_for(stage_key, agent_id) {
            None => StageProduction::Unassigned,
            Some(role) => match role.produces(stage_key) {
                Some(work) => StageProduction::Producible(work),
                None => StageProduction::Unavailable {
                    role: role.key,
                    branch: role.owner_branch,
                },
            },
        }
    }
}

/* ------------------------------------------------------- UI canon lookups -- */

/// The registry entry for a UI-canon agent id.
pub fn agent(agent_id: &str) -> Option<&'static DirectorAgent> {
    DIRECTOR_AGENTS.iter().find(|agent| agent.id == agent_id)
}

/// The display name for an agent id: the UI canon name when known, else the
/// production role label, else the id itself (a caller-supplied agent).
pub fn agent_name(agent_id: &str) -> String {
    if let Some(agent) = agent(agent_id) {
        return agent.name.to_string();
    }
    FILM_AGENT_ROLES
        .iter()
        .find(|role| role.worker_id == agent_id)
        .map(|role| role.label.to_string())
        .unwrap_or_else(|| agent_id.to_string())
}

/// The product role for an agent id, if known (UI canon first, then registry).
pub fn role_of_agent(agent_id: &str) -> Option<&'static str> {
    if let Some(agent) = agent(agent_id) {
        return Some(agent.role);
    }
    FILM_AGENT_ROLES
        .iter()
        .find(|role| role.worker_id == agent_id)
        .map(|role| role.display_role)
}

/// The default agent for a stage key, or `None` when the stage is unassigned
/// by default (lighting, camera, shooting, audio, edit, review, final).
///
/// This mirrors the frozen UI canon (`features/film/mocks/core.ts`), which is
/// the *plan* assignment — narrower than the production registry. The Director
/// instantiates the registry role on demand for stages the plan leaves open.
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
