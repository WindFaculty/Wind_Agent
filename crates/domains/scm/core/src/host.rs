//! What the Git/worktree domain asks of the program around it.

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_scm_api::GitAiSettings;
use windagent_types::{ErrorCode, Failure, ModelRef};

/// The settings the Git domain reads, as they are now.
#[derive(Debug, Clone)]
pub struct ScmConfig {
    pub command_timeout_s: u64,
    pub git_ai: GitAiSettings,
    pub disabled_models: Vec<ModelRef>,
    pub default_model: Option<ModelRef>,
}

/// One eligible/known model from the gateway catalogue for default selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogChoice {
    pub model: ModelRef,
    pub free: bool,
    pub local: bool,
    pub has_key: bool,
}

/// One question to a model, without tools.
#[derive(Debug, Clone)]
pub struct ModelCall {
    pub model: ModelRef,
    pub system: String,
    pub prompt: String,
    pub max_output_tokens: u32,
    pub background: bool,
}

pub trait ScmHost: Send + Sync + 'static {
    fn config(&self) -> ScmConfig;

    fn validate_model<'a>(&'a self, model: &'a ModelRef) -> BoxFuture<'a, Result<(), ErrorCode>>;

    fn catalog_choices(&self) -> BoxFuture<'_, Vec<CatalogChoice>>;

    fn complete<'a>(
        &'a self,
        call: ModelCall,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, Failure>>;
}
