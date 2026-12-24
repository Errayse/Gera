use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::Mutex;

use gera_core::{Aabb3d, EntityId, EntitySnapshot, Transform3d, WorldSnapshot};
use gera_inspect::snapshot_matches_selector;
use gera_math::{EulerRot, Mat4, Quat, Vec3, Vec4};
use gera_render::meshlet::{MeshData as RenderMeshData, PbrVertex};
use gera_render::{
    CameraSpec, GeraRenderOptions, GeraRenderer, PrimitiveMesh, RenderInstance, RenderLight,
    RenderMaterial, RenderSceneInput, RenderStats,
};
use gera_schema::{LightKind, MeshSpec, Selector};
use serde::{Deserialize, Serialize};

use crate::HeadlessError;

/// Camera layout for offscreen rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum RenderView {
    /// Single view using a named scene camera, the active scene camera, or auto-framed iso camera.
    Single { camera: Option<String> },
    /// 4-view studio contact sheet (2x2: Front / Right / Top / Iso).
    Quad,
}

/// Options controlling `HeadlessRenderer::render_snapshot`.
#[derive(Debug, Clone)]
pub struct RenderOptions {
    pub view: RenderView,
    pub width: u32,
    pub height: u32,
    /// Optional semantic selector to auto-frame the camera(s) around.
    pub focus: Option<String>,
    pub clear_color: [f64; 4],
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            view: RenderView::Single { camera: None },
            width: 800,
            height: 600,
            focus: None,
            clear_color: [0.08, 0.10, 0.13, 1.0],
        }
    }
}

/// Screen-space 2D bounding box of a visible entity inside a rendered panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisibleEntityBox {
    pub id: EntityId,
    pub name: String,
    /// `[x_min, y_min, x_max, y_max]` in pixel coordinates of the output image.
    pub screen_bbox: [f32; 4],
    /// Normalized clip-space depth of entity AABB center in `[0.0, 1.0]`.
    pub center_depth: f32,
}

/// Metadata for one rendered viewport panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelManifest {
    pub label: String,
    /// `[x, y, width, height]` in pixels.
    pub viewport: [u32; 4],
    pub camera_position: [f32; 3],
    pub camera_target: [f32; 3],
    pub fov_deg: f32,
    pub visible_entities: Vec<VisibleEntityBox>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_stats: Option<RenderStats>,
}

/// Structured JSON manifest describing an offscreen render.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderManifest {
    pub adapter_name: String,
    pub backend: String,
    pub width: u32,
    pub height: u32,
    pub view_mode: String,
    pub tick: u64,
    pub panels: Vec<PanelManifest>,
}

/// Result of an offscreen render: raw RGBA8 pixels + structured manifest.
#[derive(Debug, Clone)]
pub struct RenderedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub manifest: RenderManifest,
}

struct PanelSpec {
    label: String,
    viewport: [u32; 4],
    cam_pos: Vec3,
    cam_target: Vec3,
    cam_up: Vec3,
    fov_deg: f32,
}

/// Standalone offscreen `wgpu 30` renderer powered by `gera-render` (GPU-driven PBR + CSM + Hi-Z)
/// targeting Vulkan (including Mesa Lavapipe CPU) with 0 X11/Winit dependencies.
pub struct HeadlessRenderer {
    gpu: Mutex<GeraRenderer>,
    /// Uploaded dynamic submeshes keyed by "<model key>#<submesh index>".
    uploaded: Mutex<BTreeMap<String, u32>>,
    adapter_name: String,
    backend: String,
}

impl HeadlessRenderer {
    pub fn new() -> Result<Self, HeadlessError> {
        let gpu = GeraRenderer::new()?;
        let adapter_name = gpu.adapter_name().to_owned();
        let backend = gpu.backend().to_owned();
        Ok(Self {
            gpu: Mutex::new(gpu),
            uploaded: Mutex::new(BTreeMap::new()),
            adapter_name,
            backend,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn backend(&self) -> &str {
        &self.backend
    }

    /// Render a `WorldSnapshot` offscreen into an RGBA8 pixel buffer and `RenderManifest`.
    pub fn render_snapshot(
        &self,
        snapshot: &WorldSnapshot,
        options: &RenderOptions,
    ) -> Result<RenderedFrame, HeadlessError> {
        let width = options.width.max(16);
        let height = options.height.max(16);

        let focus_aabb = compute_focus_aabb(snapshot, options.focus.as_deref())?;
        let panels = build_panels(snapshot, options, width, height, &focus_aabb)?;
        let lights = build_lights(snapshot);

        let mut rgba = vec![0u8; (width * height * 4) as usize];
        let mut panel_manifests = Vec::with_capacity(panels.len());

        let mut gpu = self
            .gpu
            .lock()
            .map_err(|_| HeadlessError::Render("renderer mutex poisoned".to_owned()))?;
        let mut uploaded = self
            .uploaded
            .lock()
            .map_err(|_| HeadlessError::Render("upload cache mutex poisoned".to_owned()))?;
        let (instances, materials) =
            build_render_scene_objects(&snapshot.entities, &mut gpu, &mut uploaded);

        for panel in &panels {
            let [vx, vy, vw, vh] = panel.viewport;
            let pw = vw.max(16);
            let ph = vh.max(16);
            let aspect = (pw as f32 / ph.max(1) as f32).max(0.01);

            let scene_input = RenderSceneInput {
                instances: instances.clone(),
                materials: materials.clone(),
                lights: lights.clone(),
                camera: CameraSpec {
                    position: panel.cam_pos,
                    target: panel.cam_target,
                    up: panel.cam_up,
                    fov_deg: panel.fov_deg,
                    near: 0.05,
                    far: 500.0,
                },
                clear_color: options.clear_color,
            };

            let target = gpu.render_scene(
                &scene_input,
                &GeraRenderOptions {
                    width: pw,
                    height: ph,
                    enable_shadows: true,
                    enable_frustum_culling: true,
                    enable_hiz: true,
                    shadow_map_size: 512,
                    csm_cascades: 3,
                },
            )?;

            if matches!(options.view, RenderView::Single { .. }) && pw == width && ph == height {
                rgba = target.rgba;
            } else {
                blit_panel(
                    &mut rgba,
                    width,
                    height,
                    vx,
                    vy,
                    vw,
                    vh,
                    &target.rgba,
                    pw,
                    ph,
                );
            }

            let view = look_at_rh_mat4(panel.cam_pos, panel.cam_target, panel.cam_up);
            let proj = perspective_rh_mat4(panel.fov_deg.to_radians(), aspect, 0.05, 500.0);
            let view_proj = proj * view;
            let visible_entities =
                compute_visible_entities(&snapshot.entities, view_proj, panel.viewport);

            panel_manifests.push(PanelManifest {
                label: panel.label.clone(),
                viewport: panel.viewport,
                camera_position: panel.cam_pos.to_array(),
                camera_target: panel.cam_target.to_array(),
                fov_deg: panel.fov_deg,
                visible_entities,
                render_stats: Some(target.stats),
            });
        }

        if matches!(options.view, RenderView::Quad) {
            draw_quad_dividers(&mut rgba, width, height);
        }

        let view_mode = match options.view {
            RenderView::Single { .. } => "single".to_owned(),
            RenderView::Quad => "quad".to_owned(),
        };

        Ok(RenderedFrame {
            width,
            height,
            rgba,
            manifest: RenderManifest {
                adapter_name: self.adapter_name.clone(),
                backend: self.backend.clone(),
                width,
                height,
                view_mode,
                tick: snapshot.clock.tick,
                panels: panel_manifests,
            },
        })
    }
}

/// Write an RGBA8 image buffer to a PNG file on disk.
pub fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), HeadlessError> {
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder
        .write_header()
        .map_err(|e| HeadlessError::PngEncode(e.to_string()))?;
    png_writer
        .write_image_data(rgba)
        .map_err(|e| HeadlessError::PngEncode(e.to_string()))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn blit_panel(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    vx: u32,
    vy: u32,
    vw: u32,
    vh: u32,
    src: &[u8],
    src_w: u32,
    src_h: u32,
) {
    let copy_w = vw.min(src_w).min(dst_w.saturating_sub(vx));
    let copy_h = vh.min(src_h).min(dst_h.saturating_sub(vy));
    for y in 0..copy_h {
        let src_row = (y * src_w * 4) as usize;
        let dst_row = (((vy + y) * dst_w + vx) * 4) as usize;
        let len = (copy_w * 4) as usize;
        if src_row + len <= src.len() && dst_row + len <= dst.len() {
            dst[dst_row..dst_row + len].copy_from_slice(&src[src_row..src_row + len]);
        }
    }
}

fn tangent_for(normal: [f32; 3]) -> [f32; 4] {
    let n = Vec3::from_array(normal);
    let reference = if n.y.abs() < 0.99 { Vec3::Y } else { Vec3::X };
    let t = reference.cross(n).normalize_or_zero();
    [t.x, t.y, t.z, 1.0]
}

fn bounding_sphere(vertices: &[PbrVertex]) -> [f32; 4] {
    if vertices.is_empty() {
        return [0.0; 4];
    }
    let mut min_p = Vec3::splat(f32::INFINITY);
    let mut max_p = Vec3::splat(f32::NEG_INFINITY);
    for v in vertices {
        let p = Vec3::from_array(v.position);
        min_p = min_p.min(p);
        max_p = max_p.max(p);
    }
    let center = (min_p + max_p) * 0.5;
    let mut radius_sq = 0.0_f32;
    for v in vertices {
        radius_sq = radius_sq.max((Vec3::from_array(v.position) - center).length_squared());
    }
    [center.x, center.y, center.z, radius_sq.sqrt()]
}

/// Convert a decoded glTF submesh into renderer mesh data (PBR vertices with tangents).
pub fn submesh_to_render_mesh(sub: &gera_sculta::GltfSubmesh) -> RenderMeshData {
    let vertices: Vec<PbrVertex> = sub
        .positions
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let normal = sub.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
            PbrVertex {
                position: *p,
                normal,
                uv: sub.uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                tangent: tangent_for(normal),
            }
        })
        .collect();
    let bounding_sphere = bounding_sphere(&vertices);
    RenderMeshData {
        vertices,
        indices: sub.indices.clone(),
        bounding_sphere,
    }
}

fn build_render_scene_objects(
    entities: &[EntitySnapshot],
    gpu: &mut GeraRenderer,
    uploaded: &mut BTreeMap<String, u32>,
) -> (Vec<RenderInstance>, Vec<RenderMaterial>) {
    let mut instances = Vec::with_capacity(entities.len());
    let mut materials = Vec::with_capacity(entities.len());

    for (idx, e) in entities.iter().enumerate() {
        let (mesh, local_scale, local_offset) = match &e.mesh {
            Some(MeshSpec::Box { size }) => (
                PrimitiveMesh::Cube,
                Vec3::new(
                    size[0].abs().max(0.01),
                    size[1].abs().max(0.01),
                    size[2].abs().max(0.01),
                ),
                Vec3::ZERO,
            ),
            Some(MeshSpec::Sphere { radius }) => {
                let d = radius.abs().max(0.01) * 2.0;
                (PrimitiveMesh::Sphere, Vec3::splat(d), Vec3::ZERO)
            }
            Some(MeshSpec::Cylinder { radius, height }) => {
                let d = radius.abs().max(0.01) * 2.0;
                let h = height.abs().max(0.01);
                (PrimitiveMesh::Cylinder, Vec3::new(d, h, d), Vec3::ZERO)
            }
            Some(MeshSpec::Capsule { radius, length }) => {
                let r = radius.abs().max(0.01);
                let total_h = (length.abs() + r * 2.0).max(0.02);
                (
                    PrimitiveMesh::Capsule,
                    Vec3::new(r * 2.0, total_h * 0.5, r * 2.0),
                    Vec3::ZERO,
                )
            }
            Some(MeshSpec::Plane { size }) => (
                PrimitiveMesh::Plane,
                Vec3::new(size[0].abs().max(0.01), 1.0, size[1].abs().max(0.01)),
                Vec3::ZERO,
            ),
            Some(MeshSpec::Sculta { .. } | MeshSpec::Gltf { .. }) | None => {
                let sz = e.local_aabb.size();
                let safe = Vec3::new(
                    sz[0].abs().max(0.05),
                    sz[1].abs().max(0.05),
                    sz[2].abs().max(0.05),
                );
                (
                    PrimitiveMesh::Cube,
                    safe,
                    Vec3::from_array(e.local_aabb.center()),
                )
            }
        };

        let entity_tf = transform_to_mat4(&e.transform);

        // Sculta / GLB models: one render instance per submesh with its own PBR material.
        if let Some(mesh_spec) = &e.mesh
            && matches!(mesh_spec, MeshSpec::Sculta { .. } | MeshSpec::Gltf { .. })
            && let Some(key) = gera_sculta::registry::mesh_key(mesh_spec)
        {
            let model_opt = match gera_sculta::registry::get_model(&key) {
                Some(m) => Some(m),
                None => gera_sculta::registry::resolve_mesh(mesh_spec)
                    .ok()
                    .flatten(),
            };
            if let Some(asset) = model_opt {
                for (si, sub) in asset.submeshes.iter().enumerate() {
                    let upload_key = format!("{key}#{si}");
                    let mesh_id = match uploaded.get(&upload_key) {
                        Some(&id) => id,
                        None => {
                            let id = gpu.register_mesh(&submesh_to_render_mesh(sub));
                            uploaded.insert(upload_key, id);
                            id
                        }
                    };
                    let mat = if let Some(m) = &e.material {
                        RenderMaterial {
                            base_color: m.base_color,
                            emissive: m.emissive.unwrap_or([0.0, 0.0, 0.0]),
                            roughness: m.roughness.clamp(0.04, 1.0),
                            metallic: m.metallic.clamp(0.0, 1.0),
                            ao: 1.0,
                            normal_strength: 0.0,
                        }
                    } else {
                        let gm = &sub.material;
                        RenderMaterial {
                            base_color: gm.base_color,
                            emissive: gm.emissive,
                            roughness: gm.roughness.clamp(0.04, 1.0),
                            metallic: gm.metallic.clamp(0.0, 1.0),
                            ao: 1.0,
                            normal_strength: 0.0,
                        }
                    };
                    let material_id = materials.len() as u32;
                    materials.push(mat);
                    instances.push(RenderInstance {
                        model: entity_tf,
                        bounds_sphere: [0.0; 4],
                        mesh: PrimitiveMesh::Cube,
                        mesh_id: Some(mesh_id),
                        material_id,
                        entity_id: e.id.0 as u32,
                        flags: 0,
                    });
                }
                continue;
            }
        }

        let model =
            entity_tf * Mat4::from_translation(local_offset) * Mat4::from_scale(local_scale);

        let mat = if let Some(m) = &e.material {
            RenderMaterial {
                base_color: m.base_color,
                emissive: m.emissive.unwrap_or([0.0, 0.0, 0.0]),
                roughness: m.roughness.clamp(0.04, 1.0),
                metallic: m.metallic.clamp(0.0, 1.0),
                ao: 1.0,
                normal_strength: 0.0,
            }
        } else {
            RenderMaterial {
                base_color: default_palette_color(idx),
                emissive: [0.0, 0.0, 0.0],
                roughness: 0.5,
                metallic: 0.05,
                ao: 1.0,
                normal_strength: 0.0,
            }
        };

        let material_id = materials.len() as u32;
        materials.push(mat);

        instances.push(RenderInstance {
            model,
            bounds_sphere: [0.0; 4],
            mesh,
            mesh_id: None,
            material_id,
            entity_id: e.id.0 as u32,
            flags: 0,
        });
    }

    (instances, materials)
}

fn transform_to_mat4(tf: &Transform3d) -> Mat4 {
    let rot = Quat::from_euler(
        EulerRot::XYZ,
        tf.rotation_deg[0].to_radians(),
        tf.rotation_deg[1].to_radians(),
        tf.rotation_deg[2].to_radians(),
    );
    Mat4::from_scale_rotation_translation(
        Vec3::from_array(tf.scale),
        rot,
        Vec3::from_array(tf.position),
    )
}

fn default_palette_color(index: usize) -> [f32; 4] {
    const PALETTE: [[f32; 4]; 6] = [
        [0.82, 0.36, 0.24, 1.0],
        [0.24, 0.68, 0.85, 1.0],
        [0.35, 0.78, 0.45, 1.0],
        [0.92, 0.74, 0.25, 1.0],
        [0.72, 0.42, 0.85, 1.0],
        [0.88, 0.52, 0.32, 1.0],
    ];
    PALETTE[index % PALETTE.len()]
}

fn compute_focus_aabb(
    snapshot: &WorldSnapshot,
    focus_selector: Option<&str>,
) -> Result<Aabb3d, HeadlessError> {
    let selected_ids = match focus_selector {
        Some(s) => {
            let sel = Selector::parse(s)?;
            Some(snapshot_matches_selector(snapshot, &sel))
        }
        None => None,
    };

    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    let mut found = false;

    for e in &snapshot.entities {
        if let Some(ids) = &selected_ids
            && !ids.contains(&e.id)
        {
            continue;
        }
        found = true;
        for axis in 0..3 {
            min[axis] = min[axis].min(e.world_aabb.min[axis]);
            max[axis] = max[axis].max(e.world_aabb.max[axis]);
        }
    }

    if !found {
        Ok(Aabb3d::new([-2.0, 0.0, -2.0], [2.0, 2.0, 2.0]))
    } else {
        Ok(Aabb3d::new(min, max))
    }
}

fn build_panels(
    snapshot: &WorldSnapshot,
    options: &RenderOptions,
    width: u32,
    height: u32,
    focus: &Aabb3d,
) -> Result<Vec<PanelSpec>, HeadlessError> {
    let center = Vec3::from_array(focus.center());
    let size = Vec3::from_array(focus.size());
    let radius = (size.length() * 0.5).max(1.5);
    let dist = radius * 2.1;

    match &options.view {
        RenderView::Single { camera } => {
            let chosen = if let Some(name) = camera {
                let cam = snapshot
                    .cameras
                    .iter()
                    .find(|c| c.name == *name)
                    .ok_or_else(|| HeadlessError::CameraNotFound(name.clone()))?;
                Some(cam)
            } else if options.focus.is_none() {
                snapshot
                    .cameras
                    .iter()
                    .find(|c| c.active)
                    .or_else(|| snapshot.cameras.first())
            } else {
                None
            };

            let (cam_pos, cam_target, fov_deg, label) = if let Some(c) = chosen {
                (
                    Vec3::from_array(c.position),
                    Vec3::from_array(c.look_at),
                    c.fov_deg,
                    c.name.clone(),
                )
            } else {
                (
                    center + Vec3::new(dist * 0.72, dist * 0.58, dist * 0.72),
                    center,
                    50.0,
                    "auto_iso".to_owned(),
                )
            };

            Ok(vec![PanelSpec {
                label,
                viewport: [0, 0, width, height],
                cam_pos,
                cam_target,
                cam_up: Vec3::Y,
                fov_deg,
            }])
        }
        RenderView::Quad => {
            let hw = width / 2;
            let hh = height / 2;
            let rw = width - hw;
            let bh = height - hh;

            Ok(vec![
                PanelSpec {
                    label: "front".to_owned(),
                    viewport: [0, 0, hw, hh],
                    cam_pos: center + Vec3::new(0.0, size.y * 0.15, dist),
                    cam_target: center,
                    cam_up: Vec3::Y,
                    fov_deg: 50.0,
                },
                PanelSpec {
                    label: "right".to_owned(),
                    viewport: [hw, 0, rw, hh],
                    cam_pos: center + Vec3::new(dist, size.y * 0.15, 0.0),
                    cam_target: center,
                    cam_up: Vec3::Y,
                    fov_deg: 50.0,
                },
                PanelSpec {
                    label: "top".to_owned(),
                    viewport: [0, hh, hw, bh],
                    cam_pos: center + Vec3::new(0.0, dist * 1.15, 0.001),
                    cam_target: center,
                    cam_up: Vec3::NEG_Z,
                    fov_deg: 50.0,
                },
                PanelSpec {
                    label: "iso".to_owned(),
                    viewport: [hw, hh, rw, bh],
                    cam_pos: center + Vec3::new(dist * 0.72, dist * 0.58, dist * 0.72),
                    cam_target: center,
                    cam_up: Vec3::Y,
                    fov_deg: 50.0,
                },
            ])
        }
    }
}

fn build_lights(snapshot: &WorldSnapshot) -> Vec<RenderLight> {
    let mut out = Vec::with_capacity(snapshot.lights.len().clamp(1, 4));

    for light in snapshot.lights.iter().take(4) {
        let (pos_or_dir, norm_intensity) = match light.kind {
            LightKind::Directional => {
                let d = light.direction.unwrap_or([-0.4, -1.0, -0.3]);
                let intensity = if light.intensity > 50.0 {
                    (light.intensity / 6000.0).clamp(0.5, 3.5)
                } else {
                    light.intensity.clamp(0.1, 5.0)
                };
                ([d[0], d[1], d[2], 0.0], intensity)
            }
            LightKind::Point | LightKind::Spot => {
                let p = light.position.unwrap_or([0.0, 5.0, 0.0]);
                let intensity = if light.intensity > 50.0 {
                    (light.intensity / 400.0).clamp(0.5, 5.0)
                } else {
                    light.intensity.clamp(0.1, 5.0)
                };
                ([p[0], p[1], p[2], 1.0], intensity)
            }
        };

        out.push(RenderLight {
            pos_or_dir,
            color: [light.color[0], light.color[1], light.color[2]],
            intensity: norm_intensity,
        });
    }

    if out.is_empty() {
        out.push(RenderLight {
            pos_or_dir: [-0.4, -1.0, -0.3, 0.0],
            color: [1.0, 0.98, 0.94],
            intensity: 1.8,
        });
    }

    out
}

fn compute_visible_entities(
    entities: &[EntitySnapshot],
    view_proj: Mat4,
    viewport: [u32; 4],
) -> Vec<VisibleEntityBox> {
    let [vx, vy, vw, vh] = viewport;
    let vx_f = vx as f32;
    let vy_f = vy as f32;
    let vw_f = vw as f32;
    let vh_f = vh as f32;

    let mut visible = Vec::new();
    for e in entities {
        let aabb = &e.world_aabb;
        let xs = [aabb.min[0], aabb.max[0]];
        let ys = [aabb.min[1], aabb.max[1]];
        let zs = [aabb.min[2], aabb.max[2]];

        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut any_in_front = false;

        for &x in &xs {
            for &y in &ys {
                for &z in &zs {
                    let clip = view_proj * Vec4::new(x, y, z, 1.0);
                    if clip.w > 1e-4 {
                        any_in_front = true;
                        let ndc = clip.truncate() / clip.w;
                        let sx = vx_f + (ndc.x * 0.5 + 0.5) * vw_f;
                        let sy = vy_f + (0.5 - ndc.y * 0.5) * vh_f;
                        min_x = min_x.min(sx);
                        min_y = min_y.min(sy);
                        max_x = max_x.max(sx);
                        max_y = max_y.max(sy);
                    }
                }
            }
        }

        if !any_in_front {
            continue;
        }

        if max_x < vx_f || min_x > vx_f + vw_f || max_y < vy_f || min_y > vy_f + vh_f {
            continue;
        }

        let c = aabb.center();
        let center_clip = view_proj * Vec4::new(c[0], c[1], c[2], 1.0);
        let center_depth = if center_clip.w > 1e-4 {
            (center_clip.z / center_clip.w).clamp(0.0, 1.0)
        } else {
            0.0
        };

        visible.push(VisibleEntityBox {
            id: e.id,
            name: e.name.clone(),
            screen_bbox: [
                min_x.clamp(vx_f, vx_f + vw_f),
                min_y.clamp(vy_f, vy_f + vh_f),
                max_x.clamp(vx_f, vx_f + vw_f),
                max_y.clamp(vy_f, vy_f + vh_f),
            ],
            center_depth,
        });
    }

    visible
}

fn draw_quad_dividers(rgba: &mut [u8], width: u32, height: u32) {
    let mid_x = width / 2;
    let mid_y = height / 2;
    let divider_color = [48u8, 56, 68, 255];

    for y in 0..height {
        for dx in 0..2u32 {
            let x = mid_x.saturating_sub(1) + dx;
            if x < width {
                let idx = ((y * width + x) * 4) as usize;
                if idx + 4 <= rgba.len() {
                    rgba[idx..idx + 4].copy_from_slice(&divider_color);
                }
            }
        }
    }

    for x in 0..width {
        for dy in 0..2u32 {
            let y = mid_y.saturating_sub(1) + dy;
            if y < height {
                let idx = ((y * width + x) * 4) as usize;
                if idx + 4 <= rgba.len() {
                    rgba[idx..idx + 4].copy_from_slice(&divider_color);
                }
            }
        }
    }
}

fn look_at_rh_mat4(eye: Vec3, center: Vec3, up: Vec3) -> Mat4 {
    let f = (center - eye).normalize_or_zero();
    let s = f.cross(up).normalize_or_zero();
    let u = s.cross(f);
    Mat4::from_cols(
        Vec4::new(s.x, u.x, -f.x, 0.0),
        Vec4::new(s.y, u.y, -f.y, 0.0),
        Vec4::new(s.z, u.z, -f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
}

fn perspective_rh_mat4(fov_y_radians: f32, aspect_ratio: f32, z_near: f32, z_far: f32) -> Mat4 {
    let f = 1.0 / (0.5 * fov_y_radians).tan();
    let r = z_far / (z_near - z_far);
    Mat4::from_cols(
        Vec4::new(f / aspect_ratio, 0.0, 0.0, 0.0),
        Vec4::new(0.0, f, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, -1.0),
        Vec4::new(0.0, 0.0, r * z_near, 0.0),
    )
}
