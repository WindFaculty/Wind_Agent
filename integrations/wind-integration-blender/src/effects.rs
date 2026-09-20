//! Effect support classification for Unreal interchange (WP10.5 / AC20).
//!
//! Blender effects do not survive interchange one-to-one: shader node graphs,
//! the compositor, geometry nodes and simulations are lost or need baking when
//! an asset is exported to GLB/FBX. This module is the compatibility matrix the
//! product plan requires — it maps a detected Blender feature to how it will be
//! carried into Unreal, and it is deliberately conservative: anything not
//! proven to survive is `RecreateInUnreal` or `Unsupported`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::error::BlenderError;
use crate::scene::EffectObservation;

/// How a Blender effect is carried into the Unreal destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectSupportClass {
    /// Carried as-is by the interchange format (e.g. UVs, normals, a baked
    /// Principled BSDF base color, armature skinning).
    Supported,
    /// Must be baked before export (e.g. procedural noise, simulation caches).
    BakeRequired,
    /// Cannot be expressed in the export; must be rebuilt inside Unreal
    /// (shader graphs, the compositor, geometry nodes).
    RecreateInUnreal,
    /// No path at all in the current pipeline (e.g. OpenVDB volumes).
    Unsupported,
}

impl EffectSupportClass {
    pub fn as_str(self) -> &'static str {
        match self {
            EffectSupportClass::Supported => "supported",
            EffectSupportClass::BakeRequired => "bake_required",
            EffectSupportClass::RecreateInUnreal => "recreate_in_unreal",
            EffectSupportClass::Unsupported => "unsupported",
        }
    }

    /// Whether the class blocks marking an asset complete. Only `Unsupported`
    /// is fatal; `BakeRequired` and `RecreateInUnreal` are actionable.
    pub fn blocks_completion(self) -> bool {
        matches!(self, EffectSupportClass::Unsupported)
    }
}

/// One classified effect with the reason for its class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectClassification {
    /// Stable effect key, e.g. `geometry_nodes`.
    pub effect: String,
    pub support: EffectSupportClass,
    /// Where the effect was observed (`object:Name`, `material:Name`, ...).
    pub observed_on: String,
    pub reason: String,
}

/// Static classification of a known effect key.
pub fn classify_effect(effect: &str) -> EffectSupportClass {
    match effect {
        "uv" | "normals" | "principled_bsdf" | "armature" | "vertex_colors" | "material_slots" => {
            EffectSupportClass::Supported
        }
        "procedural_texture" | "particle_system" | "baked_simulation" | "texture_paint" => {
            EffectSupportClass::BakeRequired
        }
        "shader_nodes" | "compositor" | "geometry_nodes" | "driver_expression" | "modifier_custom" => {
            EffectSupportClass::RecreateInUnreal
        }
        "openvdb_volume" | "volume_shader" | "unsupported_engine_feature" => {
            EffectSupportClass::Unsupported
        }
        _ => EffectSupportClass::Unsupported,
    }
}

/// Human-readable reason for a class.
pub fn reason_for(effect: &str, support: EffectSupportClass) -> String {
    match support {
        EffectSupportClass::Supported => {
            format!("{effect} is carried by the GLB/FBX exporter without loss")
        }
        EffectSupportClass::BakeRequired => {
            format!("{effect} must be baked to a texture or cache before export")
        }
        EffectSupportClass::RecreateInUnreal => {
            format!("{effect} cannot be expressed as mesh data; rebuild it in Unreal")
        }
        EffectSupportClass::Unsupported => {
            format!("no interchange path exists for {effect} on Blender 4.5 LTS")
        }
    }
}

/// Classify one observation taken from a scene inspection.
pub fn classify(observation: &EffectObservation) -> EffectClassification {
    let support = classify_effect(&observation.effect);
    EffectClassification {
        reason: reason_for(&observation.effect, support),
        effect: observation.effect.clone(),
        support,
        observed_on: observation.observed_on.clone(),
    }
}

/// Classify a whole scene, de-duplicating by `(effect, observed_on)`.
pub fn classify_all(observations: &[EffectObservation]) -> Vec<EffectClassification> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for observation in observations {
        let key = (observation.effect.clone(), observation.observed_on.clone());
        if !seen.insert(key) {
            continue;
        }
        out.push(classify(observation));
    }
    out.sort_by(|left, right| {
        left.effect
            .cmp(&right.effect)
            .then_with(|| left.observed_on.cmp(&right.observed_on))
    });
    out
}

/// Effects that must block completion, with a reason each.
pub fn blocking_effects(classifications: &[EffectClassification]) -> Vec<String> {
    classifications
        .iter()
        .filter(|entry| entry.support.blocks_completion())
        .map(|entry| {
            format!(
                "unsupported effect {} on {} ({})",
                entry.effect, entry.observed_on, entry.reason
            )
        })
        .collect()
}

/// Convert an unsupported effect into the typed error AC20 requires.
pub fn require_supported(
    classifications: &[EffectClassification],
    asset_id: &str,
) -> Result<(), BlenderError> {
    let defects = blocking_effects(classifications);
    if defects.is_empty() {
        Ok(())
    } else {
        Err(BlenderError::IncompleteAsset {
            asset_id: asset_id.to_string(),
            defects,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(effect: &str, on: &str) -> EffectObservation {
        EffectObservation {
            effect: effect.to_string(),
            observed_on: on.to_string(),
            detail: String::new(),
        }
    }

    #[test]
    fn the_matrix_is_conservative() {
        assert_eq!(classify_effect("uv"), EffectSupportClass::Supported);
        assert_eq!(
            classify_effect("geometry_nodes"),
            EffectSupportClass::RecreateInUnreal
        );
        assert_eq!(
            classify_effect("procedural_texture"),
            EffectSupportClass::BakeRequired
        );
        assert_eq!(
            classify_effect("openvdb_volume"),
            EffectSupportClass::Unsupported
        );
        assert_eq!(
            classify_effect("something_unknown"),
            EffectSupportClass::Unsupported
        );
    }

    #[test]
    fn unsupported_effects_block_completion() {
        let classes = classify_all(&[
            observation("uv", "mesh:Cube"),
            observation("geometry_nodes", "object:Cube"),
        ]);
        assert_eq!(classes.len(), 2);
        require_supported(&classes, "asset_1").unwrap();

        let with_volume = classify_all(&[observation("openvdb_volume", "object:Smoke")]);
        let error = require_supported(&with_volume, "asset_1").unwrap_err();
        assert_eq!(error.code(), "BLENDER_INCOMPLETE_ASSET");
    }

    #[test]
    fn duplicate_observations_are_collapsed() {
        let classes = classify_all(&[
            observation("uv", "mesh:Cube"),
            observation("uv", "mesh:Cube"),
        ]);
        assert_eq!(classes.len(), 1);
    }
}
