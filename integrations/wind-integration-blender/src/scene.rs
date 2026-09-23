//! Scene inspection, normalization and AC20 validation (WP10.2/WP10.3).
//!
//! [`SceneInspectionReport`] is the machine-readable truth about what Blender
//! actually loaded: objects, vertex/polygon counts, materials, textures with
//! their resolved paths, bounding box, scale/origin and observed effects. It is
//! the same shape whether it was produced by a headless reopen or reconstructed
//! from a fixture, so the gate can compare them byte-for-byte.
//!
//! [`validate_scene`] turns a report into explicit AC20 findings. Missing
//! textures and structurally broken meshes are blocking defects: the asset can
//! never be reported complete while they are open.

use serde::{Deserialize, Serialize};

use crate::error::BlenderError;

/// Target unit system for Unreal interchange.
pub const TARGET_UNIT: &str = "meters";

/// Target up axis for Unreal interchange.
pub const TARGET_ORIENTATION: &str = "Z_UP";

/// Supported origin policies.
pub const ORIGIN_GEOMETRY: &str = "geometry";
pub const ORIGIN_BOTTOM_CENTER: &str = "bottom_center";

/// Accepted tolerance when checking that scale is metric.
pub const SCALE_TOLERANCE: f64 = 1e-4;

/// The origin policy applied during normalization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginPolicy {
    /// Move the origin to the geometry's bounding-box center.
    Geometry,
    /// Move the origin to the bottom face center (feet on the floor).
    BottomCenter,
}

impl OriginPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            OriginPolicy::Geometry => ORIGIN_GEOMETRY,
            OriginPolicy::BottomCenter => ORIGIN_BOTTOM_CENTER,
        }
    }
}

/// One scene object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectMetadata {
    pub name: String,
    /// `MESH`, `ARMATURE`, `EMPTY`, `CAMERA`, `LIGHT`, ...
    pub kind: String,
    #[serde(default)]
    pub vertices: u64,
    #[serde(default)]
    pub polygons: u64,
    #[serde(default)]
    pub materials: Vec<String>,
    /// Uniform scale applied to the object at export.
    #[serde(default = "one")]
    pub scale: f64,
    /// Object location in meters.
    #[serde(default)]
    pub location: [f64; 3],
    /// Local bounding box in meters: `[min, max]`.
    #[serde(default)]
    pub bounds: Option<[[f64; 3]; 2]>,
}

fn one() -> f64 {
    1.0
}

impl ObjectMetadata {
    pub fn is_mesh(&self) -> bool {
        self.kind.eq_ignore_ascii_case("MESH")
    }
}

/// One material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialMetadata {
    pub name: String,
    #[serde(default)]
    pub use_nodes: bool,
    /// Texture names referenced by this material.
    #[serde(default)]
    pub textures: Vec<String>,
}

/// One texture reference and whether it resolves on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextureMetadata {
    pub name: String,
    /// The raw Blender path (`//textures/albedo.png` for a relative path).
    pub filepath: String,
    /// Absolute cross-platform path Blender resolves.
    pub resolved_path: String,
    /// Whether the file exists at `resolved_path`.
    pub exists: bool,
    /// Whether the pixels are packed inside the `.blend`.
    #[serde(default)]
    pub packed: bool,
    /// Blender image source: `FILE`, `GENERATED`, ... `GENERATED` is not a
    /// missing texture.
    #[serde(default)]
    pub source: String,
}

impl TextureMetadata {
    /// Whether this texture is expected to exist on disk and does not.
    pub fn is_missing_on_disk(&self) -> bool {
        !self.exists && !self.packed && self.source.eq_ignore_ascii_case("FILE")
    }
}

/// One observed Blender effect, classified by [`crate::effects`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectObservation {
    pub effect: String,
    /// Where it was seen, e.g. `object:Cube` or `material:M`.
    pub observed_on: String,
    #[serde(default)]
    pub detail: String,
}

/// The scale/origin normalization that was applied.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizationRecord {
    pub unit: String,
    pub orientation: String,
    pub origin: String,
    /// Scene unit scale as read from the `.blend`.
    #[serde(default = "one")]
    pub scene_unit_scale: f64,
}

impl Default for NormalizationRecord {
    fn default() -> Self {
        Self {
            unit: TARGET_UNIT.to_string(),
            orientation: TARGET_ORIENTATION.to_string(),
            origin: ORIGIN_BOTTOM_CENTER.to_string(),
            scene_unit_scale: 1.0,
        }
    }
}

/// The complete scene inspection report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneInspectionReport {
    /// Blender version that produced the report.
    pub blender_version: String,
    pub objects: Vec<ObjectMetadata>,
    pub materials: Vec<MaterialMetadata>,
    pub textures: Vec<TextureMetadata>,
    #[serde(default)]
    pub effects: Vec<EffectObservation>,
    pub normalization: NormalizationRecord,
}

impl SceneInspectionReport {
    /// An empty report (used before an import has run).
    pub fn empty() -> Self {
        Self {
            blender_version: String::new(),
            objects: Vec::new(),
            materials: Vec::new(),
            textures: Vec::new(),
            effects: Vec::new(),
            normalization: NormalizationRecord::default(),
        }
    }

    /// Total vertices across mesh objects.
    pub fn total_vertices(&self) -> u64 {
        self.objects
            .iter()
            .filter(|object| object.is_mesh())
            .map(|object| object.vertices)
            .sum()
    }

    /// Total polygons across mesh objects.
    pub fn total_polygons(&self) -> u64 {
        self.objects
            .iter()
            .filter(|object| object.is_mesh())
            .map(|object| object.polygons)
            .sum()
    }

    /// Mesh objects only.
    pub fn mesh_objects(&self) -> Vec<&ObjectMetadata> {
        self.objects
            .iter()
            .filter(|object| object.is_mesh())
            .collect()
    }

    /// Union of every mesh bounding box in meters, if any are present.
    pub fn bounding_box(&self) -> Option<([f64; 3], [f64; 3])> {
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        let mut any = false;
        for object in self.objects.iter().filter(|object| object.is_mesh()) {
            let Some(bounds) = object.bounds else {
                continue;
            };
            any = true;
            for axis in 0..3 {
                min[axis] = min[axis].min(bounds[0][axis]);
                max[axis] = max[axis].max(bounds[1][axis]);
            }
        }
        if any {
            Some((min, max))
        } else {
            None
        }
    }

    /// Parsed from the single `WIND_RESULT=` JSON line of a Blender run.
    pub fn from_json(value: &serde_json::Value) -> Result<Self, BlenderError> {
        serde_json::from_value(value.clone()).map_err(|error| BlenderError::InvalidResult {
            message: format!("scene inspection JSON is invalid: {error}"),
        })
    }

    /// Presentation-friendly inspection digest.
    pub fn to_json(&self) -> Result<String, BlenderError> {
        serde_json::to_string_pretty(self).map_err(|error| BlenderError::InvalidResult {
            message: format!("cannot serialize scene inspection: {error}"),
        })
    }

    /// A compact identity used to prove an independent reopen read the same
    /// scene: object/polygon counts plus the bounding box rounded to 1e-4.
    pub fn fingerprint(&self) -> String {
        let mut parts: Vec<String> = self
            .mesh_objects()
            .iter()
            .map(|object| format!("{}:{}:{}", object.name, object.vertices, object.polygons))
            .collect();
        parts.sort();
        parts.push(format!("materials={}", self.materials.len()));
        parts.push(format!("textures={}", self.textures.len()));
        if let Some((min, max)) = self.bounding_box() {
            for axis in 0..3 {
                parts.push(format!("bb{}={:.4}", axis, max[axis] - min[axis]));
            }
        }
        parts.join("|")
    }
}

/// Severity of one AC20 finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingSeverity {
    /// Reported for visibility; does not block completion.
    Warning,
    /// Blocks completion.
    Error,
}

/// One explicit AC20 finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationFinding {
    /// Stable machine code, e.g. `MISSING_TEXTURE`.
    pub code: String,
    pub severity: FindingSeverity,
    pub message: String,
}

impl ValidationFinding {
    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            severity: FindingSeverity::Error,
            message: message.into(),
        }
    }

    pub fn warning(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            severity: FindingSeverity::Warning,
            message: message.into(),
        }
    }

    pub fn is_error(&self) -> bool {
        self.severity == FindingSeverity::Error
    }
}

/// The validation verdict for one scene.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneValidation {
    pub findings: Vec<ValidationFinding>,
}

impl SceneValidation {
    /// Blocking defect messages.
    pub fn defects(&self) -> Vec<String> {
        self.findings
            .iter()
            .filter(|finding| finding.is_error())
            .map(|finding| format!("{}: {}", finding.code, finding.message))
            .collect()
    }

    /// AC20 gate: an asset with any error finding is never complete.
    pub fn is_valid(&self) -> bool {
        !self.findings.iter().any(ValidationFinding::is_error)
    }

    /// Fail closed with a typed error carrying every defect.
    pub fn require_valid(&self, asset_id: &str) -> Result<(), BlenderError> {
        if self.is_valid() {
            Ok(())
        } else {
            Err(BlenderError::IncompleteAsset {
                asset_id: asset_id.to_string(),
                defects: self.defects(),
            })
        }
    }
}

/// Validate a scene report for AC20.
///
/// Blocking errors: no mesh objects, a mesh with zero polygons, a degenerate
/// bounding box, a missing texture file, or an unsupported effect. Metrics that
/// are merely suspicious (unit scale far from 1.0, a texture outside the asset
/// root) are warnings so they are surfaced without silently failing an asset
/// the exporter can handle.
pub fn validate_scene(
    report: &SceneInspectionReport,
    asset_root: &std::path::Path,
) -> SceneValidation {
    let mut findings = Vec::new();

    let meshes = report.mesh_objects();
    if meshes.is_empty() {
        findings.push(ValidationFinding::error(
            "NO_MESH",
            "the scene contains no mesh object to normalize or export",
        ));
    }
    for object in &meshes {
        if object.polygons == 0 {
            findings.push(ValidationFinding::error(
                "EMPTY_MESH",
                format!("mesh object {} has no polygons", object.name),
            ));
        }
        if object.vertices == 0 {
            findings.push(ValidationFinding::error(
                "EMPTY_MESH",
                format!("mesh object {} has no vertices", object.name),
            ));
        }
    }

    for texture in &report.textures {
        if texture.is_missing_on_disk() {
            findings.push(ValidationFinding::error(
                "MISSING_TEXTURE",
                format!(
                    "texture {} references {} which does not exist",
                    texture.name, texture.resolved_path
                ),
            ));
        } else if !texture.filepath.starts_with("//")
            && !texture.filepath.is_empty()
            && !texture.packed
        {
            findings.push(ValidationFinding::warning(
                "ABSOLUTE_TEXTURE_PATH",
                format!(
                    "texture {} uses an absolute path {} instead of a relative //path",
                    texture.name, texture.filepath
                ),
            ));
            let resolved = std::path::Path::new(&texture.resolved_path);
            if !resolved.starts_with(asset_root) {
                findings.push(ValidationFinding::warning(
                    "TEXTURE_OUTSIDE_ROOT",
                    format!(
                        "texture {} resolves outside the asset root: {}",
                        texture.name, texture.resolved_path
                    ),
                ));
            }
        }
    }

    if let Some((min, max)) = report.bounding_box() {
        let degenerate = (0..3).any(|axis| (max[axis] - min[axis]).abs() <= SCALE_TOLERANCE);
        if degenerate {
            findings.push(ValidationFinding::error(
                "DEGENERATE_BOUNDS",
                "the mesh bounding box has a zero-sized axis",
            ));
        }
    }

    if (report.normalization.scene_unit_scale - 1.0).abs() > SCALE_TOLERANCE {
        findings.push(ValidationFinding::warning(
            "NON_METRIC_UNIT_SCALE",
            format!(
                "scene unit scale is {} but the interchange target is metric",
                report.normalization.scene_unit_scale
            ),
        ));
    }
    if report.normalization.orientation != TARGET_ORIENTATION {
        findings.push(ValidationFinding::error(
            "WRONG_ORIENTATION",
            format!(
                "scene orientation is {} but Unreal requires {}",
                report.normalization.orientation, TARGET_ORIENTATION
            ),
        ));
    }

    let classifications = crate::effects::classify_all(&report.effects);
    for defect in crate::effects::blocking_effects(&classifications) {
        findings.push(ValidationFinding::error("UNSUPPORTED_EFFECT", defect));
    }

    findings.sort_by(|left, right| {
        right
            .severity
            .cmp(&left.severity)
            .then_with(|| left.code.cmp(&right.code))
            .then_with(|| left.message.cmp(&right.message))
    });

    SceneValidation { findings }
}

/// Check that an object's uniform scale is metric within tolerance.
pub fn is_metric_scale(scale: f64) -> bool {
    (scale - 1.0).abs() <= SCALE_TOLERANCE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube() -> ObjectMetadata {
        ObjectMetadata {
            name: "Cube".to_string(),
            kind: "MESH".to_string(),
            vertices: 24,
            polygons: 12,
            materials: vec!["M".to_string()],
            scale: 1.0,
            location: [0.0, 0.0, 0.0],
            bounds: Some([[-0.5, -0.5, -0.5], [0.5, 0.5, 0.5]]),
        }
    }

    fn report() -> SceneInspectionReport {
        SceneInspectionReport {
            blender_version: "4.5.12 LTS".to_string(),
            objects: vec![cube()],
            materials: vec![MaterialMetadata {
                name: "M".to_string(),
                use_nodes: true,
                textures: vec![],
            }],
            textures: vec![],
            effects: vec![],
            normalization: NormalizationRecord::default(),
        }
    }

    #[test]
    fn a_clean_scene_validates() {
        let validation = validate_scene(&report(), std::path::Path::new("C:/assets/asset_1"));
        assert!(validation.is_valid(), "{:?}", validation.findings);
        validation.require_valid("asset_1").unwrap();
    }

    #[test]
    fn a_missing_texture_is_a_blocking_error() {
        let mut scene = report();
        scene.textures.push(TextureMetadata {
            name: "albedo".to_string(),
            filepath: "//textures/albedo.png".to_string(),
            resolved_path: "C:/assets/asset_1/textures/albedo.png".to_string(),
            exists: false,
            packed: false,
            source: "FILE".to_string(),
        });
        let validation = validate_scene(&scene, std::path::Path::new("C:/assets/asset_1"));
        assert!(!validation.is_valid());
        assert!(validation
            .defects()
            .iter()
            .any(|defect| defect.contains("MISSING_TEXTURE")));
        assert_eq!(
            validation.require_valid("asset_1").unwrap_err().code(),
            "BLENDER_INCOMPLETE_ASSET"
        );
    }

    #[test]
    fn generated_textures_are_not_missing() {
        let mut scene = report();
        scene.textures.push(TextureMetadata {
            name: "baked_1".to_string(),
            filepath: String::new(),
            resolved_path: String::new(),
            exists: false,
            packed: false,
            source: "GENERATED".to_string(),
        });
        assert!(validate_scene(&scene, std::path::Path::new("C:/assets")).is_valid());
    }

    #[test]
    fn an_empty_scene_is_rejected() {
        let scene = SceneInspectionReport::empty();
        let validation = validate_scene(&scene, std::path::Path::new("C:/assets"));
        assert!(!validation.is_valid());
    }

    #[test]
    fn fingerprints_ignore_object_order() {
        let mut reordered = report();
        reordered.objects.push(cube());
        reordered.objects.swap(0, 1);
        let left = report().fingerprint();
        assert!(left.contains("Cube:24:12"));
        assert!(reordered.fingerprint().contains("Cube:24:12"));
    }
}
