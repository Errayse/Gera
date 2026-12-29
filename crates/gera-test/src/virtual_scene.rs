//! Общая подготовка сцен виртуальной геометрии для CLI, MCP и декларативных тестов.

use std::collections::BTreeMap;
use std::path::Path;

use gera_math::{EulerRot, Mat4, Quat, Vec3};
use gera_render::meshlet::{
    MeshData, PbrVertex, unit_capsule, unit_cube, unit_cylinder, unit_plane, unit_sphere,
};
use gera_render::virtual_geometry::{VirtualGeometryScene, StreamConfig, demo_virtual_geometry, ClusterDag, DagBuildOptions, demo_from_dag, VgInstance, LodView, VgFrame, select_lod};
use gera_render::{
    CameraSpec, DdgiConfig, GeraRenderOptions, GeraRenderer, RenderLight, RenderMaterial,
    VisBufferMode, VisBufferOptions,
};
use gera_schema::{MeshSpec, SceneSpec};

pub struct PreparedVirtualScene {
    pub scene: VirtualGeometryScene,
    pub camera: CameraSpec,
    pub warnings: Vec<String>,
}

pub fn mesh_from_gpk(archive: &gera_assets::GpkArchive, name: &str) -> Result<MeshData, String> {
    let m = archive
        .mesh_view(name)
        .ok_or_else(|| format!("в .gpk нет меша '{name}'"))?;
    Ok(MeshData {
        vertices: m.vertices.to_vec(),
        indices: m.indices.to_vec(),
        bounding_sphere: m.bounding_sphere,
    })
}

fn demo_camera() -> CameraSpec {
    CameraSpec {
        position: Vec3::new(0.0, 0.5, 7.0),
        target: Vec3::ZERO,
        up: Vec3::Y,
        fov_deg: 50.0,
        near: 0.05,
        far: 500.0,
    }
}

/// Загрузить сцену JSON/RON, .gpk или встроенную демо-сцену (path = None либо "demo").
pub fn load_virtual_scene(
    path: Option<&Path>,
    mesh_name: Option<&str>,
    camera_name: Option<&str>,
    ticks: u64,
    seed: u64,
    hz: u16,
    stream: StreamConfig,
) -> Result<PreparedVirtualScene, String> {
    let Some(path) = path else {
        return Ok(PreparedVirtualScene {
            scene: demo_virtual_geometry(stream).map_err(|e| e.to_string())?,
            camera: demo_camera(),
            warnings: Vec::new(),
        });
    };
    if path == Path::new("demo") {
        return load_virtual_scene(None, mesh_name, camera_name, ticks, seed, hz, stream);
    }
    let scene = if path.extension().is_some_and(|e| e == "gpk") {
        let archive = gera_assets::GpkArchive::from_file(path).map_err(|e| e.to_string())?;
        let packed_scene = archive
            .manifest()
            .assets
            .iter()
            .find(|a| a.kind == gera_assets::AssetKind::Scene)
            .map(|a| a.name.clone());
        if mesh_name.is_none() && packed_scene.is_some() {
            let name = packed_scene.unwrap_or_default();
            let raw = archive
                .raw(name.as_str())
                .ok_or_else(|| format!("нет данных сцены '{name}'"))?;
            gera_assets::hot_reload::parse_reload_scene(&name, raw)?
        } else {
            let names = archive.mesh_names();
            let name = match mesh_name {
                Some(n) => n.to_owned(),
                None => names
                    .first()
                    .map(|s| (*s).to_owned())
                    .ok_or_else(|| "в .gpk нет мешей".to_owned())?,
            };
            let derived = format!("dag:{name}");
            let baked = if archive.kind_of(name.as_str())
                == Some(gera_assets::AssetKind::ClusterDag)
            {
                Some(name.clone())
            } else if archive.kind_of(derived.as_str()) == Some(gera_assets::AssetKind::ClusterDag)
            {
                Some(derived)
            } else if mesh_name.is_none()
                && archive.kind_of(gera_assets::cluster_dag::DEFAULT_DAG_ASSET)
                    == Some(gera_assets::AssetKind::ClusterDag)
            {
                Some(gera_assets::cluster_dag::DEFAULT_DAG_ASSET.to_owned())
            } else {
                None
            };
            let dag = if let Some(baked) = baked {
                gera_assets::cluster_dag::open_cluster_dag_file(path, Some(&baked))
                    .map_err(|e| e.to_string())?
            } else {
                let mesh = mesh_from_gpk(&archive, &name)?;
                ClusterDag::build(&mesh, DagBuildOptions::default()).map_err(|e| e.to_string())?
            };
            return Ok(PreparedVirtualScene {
                scene: demo_from_dag(dag, stream).map_err(|e| e.to_string())?,
                camera: demo_camera(),
                warnings: Vec::new(),
            });
        }
    } else {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        gera_assets::hot_reload::parse_reload_scene(&path.to_string_lossy(), text.as_bytes())?
    };
    gera_sculta::registry::configure(path.parent(), None, None);
    virtual_scene_from_spec(&scene, camera_name, ticks, seed, hz, stream)
}

pub fn virtual_scene_from_spec(
    scene: &SceneSpec,
    camera_name: Option<&str>,
    ticks: u64,
    seed: u64,
    hz: u16,
    stream: StreamConfig,
) -> Result<PreparedVirtualScene, String> {
    let (mut app, _) =
        gera_scene::spawn_scene_headless(scene, hz, seed).map_err(|e| e.to_string())?;
    app.step_ticks(ticks);
    let snap = app.snapshot();
    let mut assets = Vec::new();
    let mut instances = Vec::new();
    let mut materials = Vec::new();
    let mut cache: BTreeMap<String, usize> = BTreeMap::new();
    let mut warnings = Vec::new();

    let mut get_asset = |key: String, build: &dyn Fn() -> MeshData| -> Result<usize, String> {
        if let Some(&i) = cache.get(&key) {
            return Ok(i);
        }
        let mesh = build();
        let dag = ClusterDag::build(&mesh, DagBuildOptions::default())
            .map_err(|e| format!("{key}: {e}"))?;
        assets.push(dag);
        cache.insert(key, assets.len() - 1);
        Ok(assets.len() - 1)
    };

    for (idx, e) in snap.entities.iter().enumerate() {
        let Some(mesh) = &e.mesh else { continue };
        let tf = Mat4::from_scale_rotation_translation(
            Vec3::from_array(e.transform.scale),
            Quat::from_euler(
                EulerRot::XYZ,
                e.transform.rotation_deg[0].to_radians(),
                e.transform.rotation_deg[1].to_radians(),
                e.transform.rotation_deg[2].to_radians(),
            ),
            Vec3::from_array(e.transform.position),
        );
        let material = e
            .material
            .as_ref()
            .map_or_else(RenderMaterial::default, |m| RenderMaterial {
                base_color: m.base_color,
                emissive: m.emissive.unwrap_or([0.0; 3]),
                roughness: m.roughness.clamp(0.04, 1.0),
                metallic: m.metallic.clamp(0.0, 1.0),
                ao: 1.0,
                normal_strength: 0.0,
            });
        let mut parts: Vec<(usize, Mat4)> = Vec::new();
        match mesh {
            MeshSpec::Box { size } => {
                let s = Vec3::from_array(*size).abs().max(Vec3::splat(0.01));
                parts.push((
                    get_asset("box".into(), &unit_cube)?,
                    tf * Mat4::from_scale(s),
                ));
            }
            MeshSpec::Sphere { radius } => {
                let d = radius.abs().max(0.01) * 2.0;
                parts.push((
                    get_asset("sphere".into(), &|| unit_sphere(128, 64))?,
                    tf * Mat4::from_scale(Vec3::splat(d)),
                ));
            }
            MeshSpec::Cylinder { radius, height } => {
                let d = radius.abs().max(0.01) * 2.0;
                let h = height.abs().max(0.01);
                parts.push((
                    get_asset("cylinder".into(), &|| unit_cylinder(64))?,
                    tf * Mat4::from_scale(Vec3::new(d, h, d)),
                ));
            }
            MeshSpec::Capsule { radius, length } => {
                let r = radius.abs().max(0.01);
                let h = (length.abs() + r * 2.0).max(0.02);
                parts.push((
                    get_asset("capsule".into(), &|| unit_capsule(64, 16))?,
                    tf * Mat4::from_scale(Vec3::new(r * 2.0, h * 0.5, r * 2.0)),
                ));
            }
            MeshSpec::Plane { size } => {
                let s = Vec3::new(size[0].abs().max(0.01), 1.0, size[1].abs().max(0.01));
                parts.push((
                    get_asset("plane".into(), &unit_plane)?,
                    tf * Mat4::from_scale(s),
                ));
            }
            MeshSpec::Sculta { .. } | MeshSpec::Gltf { .. } => {
                match gera_sculta::registry::resolve_mesh(mesh) {
                    Ok(Some(model)) => {
                        let key = gera_sculta::registry::mesh_key(mesh).unwrap_or_default();
                        for (si, sub) in model.submeshes.iter().enumerate() {
                            let build = || {
                                let vertices: Vec<PbrVertex> = sub
                                    .positions
                                    .iter()
                                    .enumerate()
                                    .map(|(i, p)| PbrVertex {
                                        position: *p,
                                        normal: sub
                                            .normals
                                            .get(i)
                                            .copied()
                                            .unwrap_or([0.0, 1.0, 0.0]),
                                        uv: sub.uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                                        tangent: [1.0, 0.0, 0.0, 1.0],
                                    })
                                    .collect();
                                MeshData {
                                    vertices,
                                    indices: sub.indices.clone(),
                                    bounding_sphere: [0.0; 4],
                                }
                            };
                            let a = get_asset(format!("model:{key}:{si}"), &build)?;
                            parts.push((a, tf));
                        }
                    }
                    other => {
                        warnings.push(format!(
                            "сущность '{}': модель недоступна, используется ограничивающий параллелепипед{}",
                            e.name,
                            other.err().map(|er| format!(" ({er})")).unwrap_or_default()
                        ));
                        let size = Vec3::from_array(e.local_aabb.size())
                            .abs()
                            .max(Vec3::splat(0.05));
                        let center = Vec3::from_array(e.local_aabb.center());
                        parts.push((
                            get_asset("box".into(), &unit_cube)?,
                            tf * Mat4::from_translation(center) * Mat4::from_scale(size),
                        ));
                    }
                }
            }
        }
        let material_id = materials.len() as u32;
        materials.push(material);
        for (asset, model) in parts {
            instances.push(VgInstance {
                asset,
                model,
                material_id,
                entity_id: idx as u32 + 1,
            });
        }
    }
    if instances.is_empty() {
        return Err("сцена не содержит мешей для виртуальной геометрии".to_owned());
    }

    let mut camera = demo_camera();
    let selected = match camera_name {
        Some(name) => Some(
            snap.cameras
                .iter()
                .find(|c| c.name == name)
                .ok_or_else(|| format!("камера '{name}' не найдена"))?,
        ),
        None => snap
            .cameras
            .iter()
            .find(|c| c.active)
            .or_else(|| snap.cameras.first()),
    };
    if let Some(c) = selected {
        let mut target = Vec3::from_array(c.look_at);
        if let Some(name) = &c.look_at_entity
            && let Some(e) = snap.entities.iter().find(|e| &e.name == name) {
                target = Vec3::from_array(e.world_position);
            }
        camera.position = Vec3::from_array(c.position);
        camera.target = target;
    }
    if let Some(c) = selected {
        camera.fov_deg = c.fov_deg;
    }

    let lights = vec![RenderLight {
        pos_or_dir: [-0.45, -0.82, -0.35, 0.0],
        color: [1.0, 0.96, 0.90],
        intensity: 3.2,
    }];
    Ok(PreparedVirtualScene {
        scene: VirtualGeometryScene::new(assets, instances, materials, lights, stream)
            .map_err(|e| e.to_string())?,
        camera,
        warnings,
    })
}

/// Параметры одного запроса виртуальной геометрии.
#[derive(Debug, Clone)]
pub struct VirtualRenderRequest {
    pub width: u32,
    pub height: u32,
    pub triangle_budget: u32,
    pub error_threshold: f32,
    pub mode: VisBufferMode,
    pub ddgi: bool,
    /// Отодвинуть камеру от цели: 1.0 — исходная позиция.
    pub distance_scale: f32,
}

impl Default for VirtualRenderRequest {
    fn default() -> Self {
        Self {
            width: 320,
            height: 240,
            triangle_budget: 10_000,
            error_threshold: 1.0,
            mode: VisBufferMode::PbrDdgi,
            ddgi: false,
            distance_scale: 1.0,
        }
    }
}

pub fn parse_vis_mode(s: &str) -> Result<VisBufferMode, String> {
    match s {
        "pbr_ddgi" => Ok(VisBufferMode::PbrDdgi),
        "meshlet_id" => Ok(VisBufferMode::MeshletId),
        "triangle_id" => Ok(VisBufferMode::TriangleId),
        "ddgi_only" => Ok(VisBufferMode::DdgiOnly),
        other => Err(format!(
            "неизвестный vis-mode '{other}' (pbr_ddgi, meshlet_id, triangle_id, ddgi_only)"
        )),
    }
}

pub fn view_for(
    prepared: &PreparedVirtualScene,
    req: &VirtualRenderRequest,
) -> Result<LodView, String> {
    if !(1..=4096).contains(&req.width) || !(1..=4096).contains(&req.height) {
        return Err("ширина и высота должны быть в диапазоне 1..=4096".to_owned());
    }
    if !req.distance_scale.is_finite() || req.distance_scale <= 0.0 {
        return Err("масштаб расстояния камеры должен быть > 0".to_owned());
    }
    let mut camera = prepared.camera;
    camera.position = camera.target + (camera.position - camera.target) * req.distance_scale;
    let mut view = LodView {
        width: req.width,
        height: req.height,
        error_threshold: req.error_threshold,
        triangle_budget: req.triangle_budget,
        ..Default::default()
    };
    view.set_camera(&camera);
    Ok(view)
}

/// Отрендерить подготовленную сцену, догружая страницы до полного резидентного разреза.
pub fn render_prepared(
    renderer: &mut GeraRenderer,
    prepared: &mut PreparedVirtualScene,
    req: &VirtualRenderRequest,
) -> Result<(VgFrame, usize), String> {
    let view = view_for(prepared, req)?;
    // Предварительные кадры стриминга; последний кадр рендерит текущий разрез.
    let mut streamed_frames = 0;
    for _ in 0..1024 {
        let desired = select_lod(
            &prepared.scene.assets,
            &prepared.scene.instances,
            &view,
            None,
        )
        .map_err(|e| e.to_string())?;
        let all_resident = desired.refinement_order.iter().all(|&(i, g)| {
            let a = prepared.scene.instances[i].asset;
            let p = prepared.scene.assets[a].groups[g].page;
            prepared.scene.streamer.is_resident(a, p)
        });
        if all_resident {
            break;
        }
        let (_, st, _, _) = prepared.scene.prepare(&view).map_err(|e| e.to_string())?;
        streamed_frames += 1;
        if st.loaded_pages == 0 {
            break;
        }
    }
    let options = VisBufferOptions {
        render: GeraRenderOptions {
            width: req.width,
            height: req.height,
            enable_shadows: true,
            enable_frustum_culling: true,
            enable_hiz: false,
            shadow_map_size: 256,
            csm_cascades: 3,
        },
        ddgi: DdgiConfig {
            enabled: req.ddgi,
            hysteresis: 0.0,
            ..Default::default()
        },
        mode: req.mode,
    };
    let frame = prepared
        .scene
        .render(renderer, &view, options)
        .map_err(|e| e.to_string())?;
    Ok((frame, streamed_frames))
}
