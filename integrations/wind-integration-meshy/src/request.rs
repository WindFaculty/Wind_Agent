//! Asset brief, the Meshy create request and the reuse key.

use serde::{Deserialize, Serialize};

use crate::hash::sha256_hex;

/// Meshy API version this integration speaks.
pub const MESHY_API_VERSION: &str = "v2";

/// Meshy model generation pinned for reproducible output.
pub const MESHY_MODEL_VERSION: &str = "meshy-4";

/// Credit estimate used to authorize a submit before the provider reports the
/// exact `consumed_credits`.
pub const PREVIEW_CREDIT_ESTIMATE: u32 = 20;

/// Meshy generation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeshyMode {
    Preview,
    Refine,
}

impl MeshyMode {
    pub fn as_api_str(self) -> &'static str {
        match self {
            MeshyMode::Preview => "preview",
            MeshyMode::Refine => "refine",
        }
    }
}

/// The user-facing brief that produces one asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetBrief {
    pub prompt: String,
    pub art_style: String,
    pub topology: String,
    #[serde(default = "default_mode")]
    pub mode: MeshyMode,
}

fn default_mode() -> MeshyMode {
    MeshyMode::Preview
}

impl AssetBrief {
    pub fn new(
        prompt: impl Into<String>,
        art_style: impl Into<String>,
        topology: impl Into<String>,
    ) -> Self {
        Self {
            prompt: prompt.into(),
            art_style: art_style.into(),
            topology: topology.into(),
            mode: MeshyMode::Preview,
        }
    }

    pub fn with_mode(mut self, mode: MeshyMode) -> Self {
        self.mode = mode;
        self
    }

    /// SHA-256 of the prompt text.
    pub fn prompt_digest(&self) -> String {
        sha256_hex(self.prompt.as_bytes())
    }

    /// Stable reuse key: variation is only reused when prompt *and* style *and*
    /// topology match.
    pub fn key(&self) -> AssetKey {
        AssetKey {
            prompt_digest: self.prompt_digest(),
            art_style: self.art_style.clone(),
            topology: self.topology.clone(),
        }
    }

    /// The create request sent to `POST /v2/text-to-3d`.
    pub fn to_request(&self) -> MeshyRequest {
        MeshyRequest {
            prompt: self.prompt.clone(),
            art_style: self.art_style.clone(),
            topology: self.topology.clone(),
            mode: self.mode,
            ai_model: MESHY_MODEL_VERSION.to_string(),
        }
    }
}

/// The provider create request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshyRequest {
    pub prompt: String,
    pub art_style: String,
    pub topology: String,
    pub mode: MeshyMode,
    pub ai_model: String,
}

impl MeshyRequest {
    /// Deterministic digest recorded in the manifest for reproducibility.
    pub fn digest(&self) -> String {
        let canonical = format!(
            "prompt={}\nart_style={}\ntopology={}\nmode={}\nai_model={}",
            self.prompt,
            self.art_style,
            self.topology,
            self.mode.as_api_str(),
            self.ai_model
        );
        sha256_hex(canonical.as_bytes())
    }
}

/// Cache/reuse key derived from an [`AssetBrief`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetKey {
    pub prompt_digest: String,
    pub art_style: String,
    pub topology: String,
}

impl AssetKey {
    /// Hex digest that doubles as the persisted task key for this brief.
    pub fn digest(&self) -> String {
        let canonical = format!(
            "prompt_digest={}\nart_style={}\ntopology={}",
            self.prompt_digest, self.art_style, self.topology
        );
        sha256_hex(canonical.as_bytes())
    }

    /// Deterministic asset id for this brief.
    pub fn asset_id(&self) -> String {
        let digest = self.digest();
        format!("asset_{}", &digest[..16])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_changes_with_style_and_topology() {
        let a = AssetBrief::new("a cat", "realistic", "triangle");
        let b = AssetBrief::new("a cat", "sculpture", "triangle");
        let c = AssetBrief::new("a cat", "realistic", "quad");
        assert_ne!(a.key(), b.key());
        assert_ne!(a.key(), c.key());
        assert_eq!(
            a.key(),
            AssetBrief::new("a cat", "realistic", "triangle").key()
        );
    }

    #[test]
    fn request_digest_is_stable_across_clones() {
        let request = AssetBrief::new("a cat", "realistic", "triangle").to_request();
        assert_eq!(request.digest(), request.clone().digest());
        assert_eq!(request.digest().len(), 64);
    }
}
