//! Skill domain errors.

use std::fmt;

/// A rejected skill operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillError {
    /// The manifest is malformed.
    InvalidManifest { skill: String, detail: String },
    /// A required tool is not available.
    MissingTool {
        skill: String,
        tool: String,
        path: Vec<String>,
    },
    /// A declared skill dependency is absent from the graph.
    ///
    /// Distinct from [`SkillError::MissingTool`]: a missing *skill* is not a
    /// missing *tool*, and reporting one as the other sends an operator
    /// looking for a system tool that was never involved.
    MissingSkill {
        /// The skill that declares the dependency.
        skill: String,
        /// The dependency id that could not be found.
        dependency: String,
        path: Vec<String>,
    },
    /// A tool or dependency version is incompatible.
    IncompatibleVersion {
        skill: String,
        dependency: String,
        required: String,
        available: String,
    },
    /// A declared hash does not match the available artifact.
    HashMismatch {
        subject: String,
        expected: String,
        actual: String,
    },
    /// A dependency cycle; `path` is the cycle in order.
    DependencyCycle { path: Vec<String> },
    /// Two skills hold the same exclusive tool/resource.
    Conflict {
        first: String,
        second: String,
        resource: String,
    },
    /// The skill does not support the running app version.
    UnsupportedAppVersion {
        skill: String,
        required: String,
        app: String,
    },
    /// A lifecycle action is not legal.
    IllegalState { skill: String, detail: String },
    /// A stable install would widen the effective grant: the manifest declares
    /// a permission that the caller's grant set does not cover.
    PermissionNotGranted {
        skill: String,
        permissions: Vec<String>,
    },
    /// The skill does not exist in the registry.
    NotFound(String),
}

impl fmt::Display for SkillError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SkillError::InvalidManifest { skill, detail } => {
                write!(f, "invalid skill manifest {skill}: {detail}")
            }
            SkillError::MissingTool { skill, tool, path } => {
                write!(
                    f,
                    "skill {skill} requires missing tool {tool} (path {})",
                    path.join(" -> ")
                )
            }
            SkillError::MissingSkill {
                skill,
                dependency,
                path,
            } => write!(
                f,
                "skill {skill} depends on missing skill {dependency} (path {})",
                path.join(" -> ")
            ),
            SkillError::IncompatibleVersion {
                skill,
                dependency,
                required,
                available,
            } => write!(
                f,
                "skill {skill} needs {dependency} {required} but {available} is available"
            ),
            SkillError::HashMismatch {
                subject,
                expected,
                actual,
            } => write!(
                f,
                "hash mismatch for {subject}: expected {expected}, got {actual}"
            ),
            SkillError::DependencyCycle { path } => {
                write!(f, "dependency cycle: {}", path.join(" -> "))
            }
            SkillError::Conflict {
                first,
                second,
                resource,
            } => write!(
                f,
                "skills {first} and {second} both require exclusive {resource}"
            ),
            SkillError::UnsupportedAppVersion {
                skill,
                required,
                app,
            } => write!(f, "skill {skill} supports {required} but app is {app}"),
            SkillError::IllegalState { skill, detail } => {
                write!(f, "illegal registry state for {skill}: {detail}")
            }
            SkillError::PermissionNotGranted { skill, permissions } => write!(
                f,
                "skill {skill} declares permissions no grant covers: {}",
                permissions.join(", ")
            ),
            SkillError::NotFound(skill) => write!(f, "skill not found: {skill}"),
        }
    }
}

impl std::error::Error for SkillError {}
