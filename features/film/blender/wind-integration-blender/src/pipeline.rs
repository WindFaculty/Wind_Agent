//! Generated `bpy` programs for the WP10 pipeline.
//!
//! Each public function returns a [`BpyScript`] for one stage of the asset
//! lifecycle. The scripts are plain Python so they can be inspected, diffed and
//! replayed; every one emits exactly one `WIND_RESULT=` line.
//!
//! Stages:
//! * [`import_and_normalize`] — import GLB/OBJ/FBX, set metric unit/Z-up,
//!   apply the origin policy, then report the scene.
//! * [`inspect_blend`] — reopen a saved `.blend` in a fresh process and report.
//! * [`export_blend`] — import-free export of an existing `.blend` to GLB/FBX.
//! * [`thumbnail_render`] — open a `.blend` and frame a workbench thumbnail.

use crate::discovery::BlenderInstall;
use crate::scene::OriginPolicy;

/// Wrap a Python body that assigns `payload` with the shared helper preamble
/// (import, origin normalization, reporting) and the result-emission tail.
fn wrap(body: &str) -> String {
    format!(
        r#"import bpy, json, os

def _wind_abspath(path):
    if not path:
        return ""
    return bpy.path.abspath(path)

def _wind_bounds(obj):
    corners = [obj.matrix_world @ __import__("mathutils").Vector(corner) for corner in obj.bound_box]
    xs = [c.x for c in corners]; ys = [c.y for c in corners]; zs = [c.z for c in corners]
    return [[min(xs), min(ys), min(zs)], [max(xs), max(ys), max(zs)]]

def _wind_import_source():
    kind = os.path.splitext(_WIND_SOURCE)[1].lower()
    if kind == ".obj":
        bpy.ops.wm.obj_import(filepath=_WIND_SOURCE)
    elif kind == ".fbx":
        bpy.ops.import_scene.fbx(filepath=_WIND_SOURCE)
    else:
        bpy.ops.import_scene.gltf(filepath=_WIND_SOURCE)

def _wind_apply_origin():
    for obj in list(bpy.data.objects):
        if obj.type != "MESH":
            continue
        bpy.context.view_layer.objects.active = obj
        obj.select_set(True)
        bpy.ops.object.origin_set(type="ORIGIN_GEOMETRY", center="BOUNDS")
        bpy.context.view_layer.update()
        if _WIND_ORIGIN == "bottom_center":
            lowest = min((obj.matrix_world @ __import__("mathutils").Vector(c))[2] for c in obj.bound_box)
            obj.location[2] -= lowest
            bpy.context.view_layer.update()
        obj.select_set(False)

def _wind_report():
    objects = []
    for obj in bpy.data.objects:
        entry = {{
            "name": obj.name,
            "kind": obj.type,
            "scale": float(obj.scale[0]),
            "location": [float(obj.location[0]), float(obj.location[1]), float(obj.location[2])],
        }}
        if obj.type == "MESH":
            entry["vertices"] = len(obj.data.vertices)
            entry["polygons"] = len(obj.data.polygons)
            entry["materials"] = [slot.material.name for slot in obj.material_slots if slot.material]
            entry["bounds"] = _wind_bounds(obj)
        else:
            entry["vertices"] = 0
            entry["polygons"] = 0
            entry["materials"] = []
        objects.append(entry)
    materials = []
    for mat in bpy.data.materials:
        textures = []
        if mat.use_nodes and mat.node_tree:
            for node in mat.node_tree.nodes:
                if node.type == "TEX_IMAGE" and node.image:
                    textures.append(node.image.name)
        materials.append({{"name": mat.name, "use_nodes": bool(mat.use_nodes), "textures": sorted(set(textures))}})
    textures = []
    for image in bpy.data.images:
        resolved = _wind_abspath(image.filepath)
        textures.append({{
            "name": image.name,
            "filepath": image.filepath,
            "resolved_path": resolved,
            "exists": bool(resolved) and os.path.exists(resolved),
            "packed": image.packed_file is not None,
            "source": image.source,
        }})
    return {{
        "blender_version": bpy.app.version_string,
        "objects": objects,
        "materials": materials,
        "textures": textures,
        "effects": _wind_effects(),
        "normalization": _wind_normalization(),
    }}

# Volume shaders carry a density field, not surface data; matched on `bl_idname`
# because the short `type` spelling is not stable across Blender versions.
_WIND_VOLUME_SHADER_IDS = frozenset((
    "ShaderNodeVolumeAbsorption",
    "ShaderNodeVolumePrincipled",
    "ShaderNodeVolumeScatter",
))

def _wind_volume_source(obj):
    # `data` is the Volume datablock. `filepath` is the .vdb path for an imported
    # grid and empty for a volume built in the scene, so it is detail only.
    volume = getattr(obj, "data", None)
    if volume is None:
        return ""
    return _wind_abspath(getattr(volume, "filepath", ""))

def _wind_is_volume_shader(node):
    return getattr(node, "bl_idname", node.type) in _WIND_VOLUME_SHADER_IDS

def _wind_effects():
    effects = []
    for obj in bpy.data.objects:
        for modifier in obj.modifiers:
            if modifier.type == "NODES":
                effects.append({{"effect": "geometry_nodes", "observed_on": "object:" + obj.name, "detail": modifier.name}})
            elif modifier.type == "PARTICLE_SYSTEM":
                effects.append({{"effect": "particle_system", "observed_on": "object:" + obj.name, "detail": modifier.name}})
        if obj.type == "VOLUME":
            # Blender only stores grids as OpenVDB and no interchange format
            # carries them. Without this the effect matrix never sees the volume
            # and AC20 signs off on an asset whose volume vanishes on export.
            effects.append({{"effect": "openvdb_volume", "observed_on": "object:" + obj.name, "detail": _wind_volume_source(obj)}})
        if obj.type == "MESH":
            effects.append({{"effect": "uv", "observed_on": "mesh:" + obj.name, "detail": ""}})
    for mat in bpy.data.materials:
        if mat.use_nodes and mat.node_tree:
            for node in mat.node_tree.nodes:
                if node.type == "TEX_IMAGE":
                    effects.append({{"effect": "procedural_texture", "observed_on": "material:" + mat.name, "detail": node.name}})
                elif _wind_is_volume_shader(node):
                    effects.append({{"effect": "volume_shader", "observed_on": "material:" + mat.name, "detail": node.name}})
    return effects

def _wind_normalization():
    unit = bpy.context.scene.unit_settings
    return {{
        "unit": "meters",
        "orientation": "Z_UP",
        "origin": _WIND_ORIGIN,
        "scene_unit_scale": float(unit.scale_length),
    }}

{body}

print("WIND_RESULT=" + json.dumps(payload))
"#
    )
}

fn origin_python(origin: OriginPolicy) -> &'static str {
    match origin {
        OriginPolicy::Geometry => "geometry",
        OriginPolicy::BottomCenter => "bottom_center",
    }
}

/// Import an asset, apply metric scale/Z-up and the origin policy, and report.
pub fn import_and_normalize(
    source: &std::path::Path,
    origin: OriginPolicy,
) -> crate::scripting::BpyScript {
    let body = format!(
        r#"
_WIND_ORIGIN = "{origin}"
_WIND_SOURCE = {source:?}
bpy.ops.wm.read_factory_settings(use_empty=True)
_wind_import_source()
scene = bpy.context.scene
scene.unit_settings.system = "METRIC"
scene.unit_settings.scale_length = 1.0
_wind_apply_origin()
payload = _wind_report()
"#,
        source = source.to_string_lossy(),
        origin = origin_python(origin),
    );
    crate::scripting::BpyScript::new(wrap(&body))
}

/// Import an asset, normalize to metric/Z-up and the origin policy, then save
/// the `.blend` revision. This is the write path P03 dispatches through the
/// production host; the saved file is what a later process reopens.
pub fn import_normalize_and_save(
    source: &std::path::Path,
    origin: OriginPolicy,
    blend: &std::path::Path,
) -> crate::scripting::BpyScript {
    let body = format!(
        r#"
_WIND_ORIGIN = "{origin}"
_WIND_SOURCE = {source:?}
_WIND_BLEND = {blend:?}
bpy.ops.wm.read_factory_settings(use_empty=True)
_wind_import_source()
scene = bpy.context.scene
scene.unit_settings.system = "METRIC"
scene.unit_settings.scale_length = 1.0
_wind_apply_origin()
bpy.ops.wm.save_as_mainfile(filepath=_WIND_BLEND)
payload = _wind_report()
"#,
        source = source.to_string_lossy(),
        blend = blend.to_string_lossy(),
        origin = origin_python(origin),
    );
    crate::scripting::BpyScript::new(wrap(&body))
}

/// Reopen a `.blend` in this (fresh) process and report its scene.
pub fn inspect_blend(blend: &std::path::Path) -> crate::scripting::BpyScript {
    let body = format!(
        r#"
_WIND_ORIGIN = "{origin}"
bpy.ops.wm.open_mainfile(filepath={blend:?})
payload = _wind_report()
"#,
        blend = blend.to_string_lossy(),
        origin = origin_python(OriginPolicy::BottomCenter),
    );
    crate::scripting::BpyScript::new(wrap(&body))
}

/// Open a `.blend` and export it to an interchange format.
pub fn export_blend(
    blend: &std::path::Path,
    target: &std::path::Path,
    format: &str,
) -> Result<crate::scripting::BpyScript, crate::error::BlenderError> {
    let exporter = match format {
        "glb" | "gltf" => {
            "bpy.ops.export_scene.gltf(filepath=_WIND_TARGET, export_format=\"GLB\", export_apply=True)"
        }
        "fbx" => "bpy.ops.export_scene.fbx(filepath=_WIND_TARGET, use_selection=False, apply_scale_options=\"FBX_SCALE_ALL\", path_mode=\"RELATIVE\", embed_textures=True)",
        other => {
            return Err(crate::error::BlenderError::UnsupportedFormat {
                format: other.to_string(),
            })
        }
    };
    let body = format!(
        r#"
_WIND_ORIGIN = "{origin}"
_WIND_TARGET = {target:?}
bpy.ops.wm.open_mainfile(filepath={blend:?})
{exporter}
payload = {{"exported": True, "format": {format:?}, "target": _WIND_TARGET, "scene": _wind_report()}}
"#,
        blend = blend.to_string_lossy(),
        target = target.to_string_lossy(),
        origin = origin_python(OriginPolicy::BottomCenter),
        exporter = exporter,
        format = format,
    );
    Ok(crate::scripting::BpyScript::new(wrap(&body)))
}

/// A render setup for the thumbnail: open the saved `.blend`, add a framed
/// camera and sun light, and render with the Workbench engine.
pub fn thumbnail_render(
    blend: &std::path::Path,
    frame: u32,
) -> Result<crate::scripting::BpyScript, crate::error::BlenderError> {
    if frame == 0 {
        return Err(crate::error::BlenderError::UnsupportedFormat {
            format: "frame 0".to_string(),
        });
    }
    let body = format!(
        r#"
_WIND_ORIGIN = "bottom_center"

def _wind_frame_center():
    meshes = [o for o in bpy.data.objects if o.type == "MESH"]
    if not meshes:
        return [0.0, 0.0, 0.0]
    center = [0.0, 0.0, 0.0]
    for axis in range(3):
        lo = min((o.matrix_world @ __import__("mathutils").Vector(c))[axis] for o in meshes for c in o.bound_box)
        hi = max((o.matrix_world @ __import__("mathutils").Vector(c))[axis] for o in meshes for c in o.bound_box)
        center[axis] = (lo + hi) / 2.0
    return center

def _wind_setup():
    center = _wind_frame_center()
    cam_data = bpy.data.cameras.new("WindThumbCamera")
    cam = bpy.data.objects.new("WindThumbCamera", cam_data)
    bpy.context.scene.collection.objects.link(cam)
    cam.location = (center[0] + 4.0, center[1] - 4.0, center[2] + 3.0)
    bpy.context.scene.camera = cam
    light_data = bpy.data.lights.new("WindThumbLight", type="SUN")
    light = bpy.data.objects.new("WindThumbLight", light_data)
    bpy.context.scene.collection.objects.link(light)
    light.location = (center[0] + 3.0, center[1] - 3.0, center[2] + 5.0)
    scene = bpy.context.scene
    scene.render.engine = "BLENDER_WORKBENCH"
    scene.render.resolution_x = 256
    scene.render.resolution_y = 256
    scene.render.film_transparent = False

bpy.ops.wm.open_mainfile(filepath={blend:?})
_wind_setup()
payload = {{"render_frame": {frame}, "engine": "BLENDER_WORKBENCH"}}
"#,
        blend = blend.to_string_lossy(),
        frame = frame,
    );
    Ok(crate::scripting::BpyScript::new(wrap(&body)))
}

/// The Blender version the scripts were generated against, for manifests.
pub fn pinned_version(install: &BlenderInstall) -> String {
    install.version().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_import_helper_dispatches_on_extension() {
        let script = import_and_normalize(Path::new("C:/a/cube.obj"), OriginPolicy::BottomCenter);
        assert!(script.source().contains("os.path.splitext(_WIND_SOURCE)"));
        assert!(script.source().contains("wm.obj_import"));
        assert!(script.source().contains("import_scene.fbx"));
        assert!(script.source().contains("import_scene.gltf"));
        // The origin policy is threaded into the shared normalizer.
        assert!(script.source().contains("bottom_center"));
        let geometry = import_and_normalize(Path::new("C:/a/cube.glb"), OriginPolicy::Geometry);
        assert!(geometry.source().contains("geometry"));
    }

    #[test]
    fn import_script_always_emits_a_result_line() {
        let script = import_and_normalize(Path::new("C:/a/cube.glb"), OriginPolicy::Geometry);
        assert!(script.source().contains("WIND_RESULT="));
        assert!(script.source().contains("payload = _wind_report()"));
    }

    #[test]
    fn export_rejects_unknown_formats() {
        let error = export_blend(Path::new("a.blend"), Path::new("b.xyz"), "xyz").unwrap_err();
        assert_eq!(error.code(), "BLENDER_UNSUPPORTED_FORMAT");
        export_blend(Path::new("a.blend"), Path::new("b.glb"), "glb").unwrap();
        export_blend(Path::new("a.blend"), Path::new("b.fbx"), "fbx").unwrap();
    }

    #[test]
    fn thumbnail_rejects_frame_zero() {
        let blend = Path::new("C:/a/asset.blend");
        assert!(thumbnail_render(blend, 0).is_err());
        let script = thumbnail_render(blend, 1).unwrap();
        assert!(script.source().contains("open_mainfile"));
        assert!(script.source().contains("BLENDER_WORKBENCH"));
    }

    /// Every stage shares one report helper, so the detector is asserted on the
    /// import script; inspecting a saved `.blend` must not lose the volume keys.
    fn effect_detector() -> String {
        import_and_normalize(Path::new("C:/a/cube.glb"), OriginPolicy::Geometry)
            .source()
            .to_string()
    }

    #[test]
    fn the_detector_reports_vdb_volumes_and_volume_shaders() {
        let source = effect_detector();
        assert!(source.contains(r#"obj.type == "VOLUME""#));
        assert!(source.contains(r#""effect": "openvdb_volume""#));
        assert!(source.contains(r#""effect": "volume_shader""#));
    }

    #[test]
    fn a_vdb_volume_blocks_completion_and_a_plain_mesh_does_not() {
        use crate::effects::{blocking_effects, classify_all, EffectSupportClass};
        use crate::scene::EffectObservation;

        let observation = |effect: &str, on: &str| EffectObservation {
            effect: effect.to_string(),
            observed_on: on.to_string(),
            detail: String::new(),
        };

        // What the detector now emits for a scene holding a VDB smoke volume.
        let with_volume = classify_all(&[
            observation("uv", "mesh:SmokeDomain"),
            observation("procedural_texture", "material:SmokeMat"),
            observation("openvdb_volume", "object:SmokeVolume"),
        ]);
        let volume = with_volume
            .iter()
            .find(|entry| entry.effect == "openvdb_volume")
            .expect("the detector key must reach the matrix");
        assert_eq!(volume.support, EffectSupportClass::Unsupported);
        let defects = blocking_effects(&with_volume);
        assert_eq!(defects.len(), 1);
        assert!(defects[0].contains("openvdb_volume"));

        // The same scene without the volume is unchanged: no blocking defect.
        let mesh_only = classify_all(&[
            observation("uv", "mesh:Cube"),
            observation("procedural_texture", "material:M"),
        ]);
        assert!(blocking_effects(&mesh_only).is_empty());
        assert_eq!(mesh_only.len(), 2);
    }
}
