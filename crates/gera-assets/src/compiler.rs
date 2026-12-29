//! Deterministic `".gpk`" v1 compiler: `SceneSpec` -> GPU-ready archive bytes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use bytemuck::Zeroable;
use gera_render::{
    DEFAULT_MAX_MESHLET_TRIANGLES, DEFAULT_MAX_MESHLET_VERTICES, MeshData, Meshlet, PbrVertex,
    PrimitiveMesh, build_meshlets, build_primitive,
};
use gera_schema::{MeshSpec, SceneSpec};
use gera_sculta::{BridgeConfig, GltfSubmesh, ModelRequest, ScultaBridge, registry};

use crate::buffer::GPK_ALIGNMENT;
use crate::error::AssetError;
use crate::format::{
    AssetId, AssetKind, GPK_MAGIC, GPK_SHA_OFFSET, GPK_VERSION, GpkHeader, GpkTocEntry, align64,
    content_digest, sha256_hex,
};
use crate::manifest::{
    ManifestAsset, ManifestDependency, ManifestMaterial, ManifestScene, PackManifest,
};

/// Baked mesh: PBR vertices, u32 indices and precomputed 64v/126t meshlets.
#[derive(Debug, Clone, Default)]
pub struct BakedMesh {
    pub vertices: Vec<PbrVertex>,
    pub indices: Vec<u32>,
    pub meshlets: Vec<Meshlet>,
    pub meshlet_vertices: Vec<u32>,
    pub meshlet_triangles: Vec<u8>,
    pub bounding_sphere: [f32; 4],
}

impl BakedMesh {
    /// Build meshlets for `vertices`/`indices` and compute the bounding sphere.
    pub fn bake(vertices: Vec<PbrVertex>, indices: Vec<u32>) -> Self {
        let built = build_meshlets(
            &vertices,
            &indices,
            DEFAULT_MAX_MESHLET_VERTICES,
            DEFAULT_MAX_MESHLET_TRIANGLES,
        );
        let bounding_sphere = bounding_sphere(&vertices);
        Self {
            vertices,
            indices,
            meshlets: built.meshlets,
            meshlet_vertices: built.meshlet_vertices,
            meshlet_triangles: built.meshlet_triangles,
            bounding_sphere,
        }
    }

    fn from_mesh_data(data: MeshData) -> Self {
        Self::bake(data.vertices, data.indices)
    }
}

fn bounding_sphere(vertices: &[PbrVertex]) -> [f32; 4] {
    if vertices.is_empty() {
        return [0.0; 4];
    }
    let mut min_p = [f32::INFINITY; 3];
    let mut max_p = [f32::NEG_INFINITY; 3];
    for v in vertices {
        for (axis, p) in v.position.iter().enumerate() {
            min_p[axis] = min_p[axis].min(*p);
            max_p[axis] = max_p[axis].max(*p);
        }
    }
    let c = [
        (min_p[0] + max_p[0]) * 0.5,
        (min_p[1] + max_p[1]) * 0.5,
        (min_p[2] + max_p[2]) * 0.5,
    ];
    let mut r2 = 0.0_f32;
    for v in vertices {
        let dx = v.position[0] - c[0];
        let dy = v.position[1] - c[1];
        let dz = v.position[2] - c[2];
        r2 = r2.max(dx * dx + dy * dy + dz * dz);
    }
    [c[0], c[1], c[2], r2.sqrt()]
}

fn tangent_for(normal: [f32; 3]) -> [f32; 4] {
    let n = gera_math::Vec3::from_array(normal);
    let reference = if n.y.abs() < 0.99 {
        gera_math::Vec3::Y
    } else {
        gera_math::Vec3::X
    };
    let t = reference.cross(n).normalize_or_zero();
    [t.x, t.y, t.z, 1.0]
}

/// Merge decoded glTF submeshes into one PBR vertex/index stream (same conversion as the renderer).
pub fn bake_submeshes(submeshes: &[GltfSubmesh]) -> BakedMesh {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for sub in submeshes {
        let base = vertices.len() as u32;
        for (i, p) in sub.positions.iter().enumerate() {
            let normal = sub.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
            vertices.push(PbrVertex {
                position: *p,
                normal,
                uv: sub.uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                tangent: tangent_for(normal),
            });
        }
        indices.extend(sub.indices.iter().map(|i| i.saturating_add(base)));
    }
    BakedMesh::bake(vertices, indices)
}

enum Payload {
    Raw(Vec<u8>),
    Mesh(Box<BakedMesh>),
}

struct PendingAsset {
    name: String,
    kind: AssetKind,
    source: Option<String>,
    materials: Vec<ManifestMaterial>,
    payload: Payload,
}

/// Deterministic builder of `".gpk`" archives from explicit assets.
#[derive(Default)]
pub struct GpkBuilder {
    assets: Vec<PendingAsset>,
    scene: Option<ManifestScene>,
    dependencies: Vec<ManifestDependency>,
}

impl GpkBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    fn push(&mut self, asset: PendingAsset) -> Result<(), AssetError> {
        if self.assets.iter().any(|a| a.name == asset.name) {
            return Err(AssetError::DuplicateName(asset.name));
        }
        self.assets.push(asset);
        Ok(())
    }

    /// Add a raw (JSON or binary) asset.
    pub fn add_raw(
        &mut self,
        name: impl Into<String>,
        kind: AssetKind,
        bytes: Vec<u8>,
        source: Option<String>,
    ) -> Result<(), AssetError> {
        self.push(PendingAsset {
            name: name.into(),
            kind,
            source,
            materials: Vec::new(),
            payload: Payload::Raw(bytes),
        })
    }

    /// Add a baked mesh.
    pub fn add_mesh(
        &mut self,
        name: impl Into<String>,
        mesh: BakedMesh,
        source: Option<String>,
        materials: Vec<ManifestMaterial>,
    ) -> Result<(), AssetError> {
        self.push(PendingAsset {
            name: name.into(),
            kind: AssetKind::Mesh,
            source,
            materials,
            payload: Payload::Mesh(Box::new(mesh)),
        })
    }

    /// Add a material asset with its PBR parameters.
    pub fn add_material(
        &mut self,
        name: impl Into<String>,
        bytes: Vec<u8>,
        material: ManifestMaterial,
    ) -> Result<(), AssetError> {
        self.push(PendingAsset {
            name: name.into(),
            kind: AssetKind::Material,
            source: None,
            materials: vec![material],
            payload: Payload::Raw(bytes),
        })
    }

    /// Record a dependency edge.
    pub fn add_dependency(&mut self, from: &str, to: &str, relation: &str) {
        self.dependencies.push(ManifestDependency {
            from: from.to_owned(),
            to: to.to_owned(),
            relation: relation.to_owned(),
        });
    }

    /// Recreate a builder containing every asset of an existing archive.
    pub fn from_archive(archive: &crate::archive::GpkArchive) -> Result<Self, AssetError> {
        let m = archive.manifest();
        let mut out = Self::new();
        for a in &m.assets {
            if a.kind == AssetKind::Mesh {
                let v = archive
                    .mesh_view(a.name.as_str())
                    .ok_or_else(|| AssetError::Corrupt(format!("нет меша '{}'", a.name)))?;
                out.add_mesh(
                    a.name.clone(),
                    BakedMesh {
                        vertices: v.vertices.to_vec(),
                        indices: v.indices.to_vec(),
                        meshlets: v.meshlets.to_vec(),
                        meshlet_vertices: v.meshlet_vertices.to_vec(),
                        meshlet_triangles: v.meshlet_triangles.to_vec(),
                        bounding_sphere: v.bounding_sphere,
                    },
                    a.source.clone(),
                    a.materials.clone(),
                )?;
            } else {
                let raw = archive
                    .raw(crate::archive::AssetRef::Name(&a.name))
                    .ok_or_else(|| AssetError::Corrupt(format!("нет ассета '{}'", a.name)))?;
                out.push(PendingAsset {
                    name: a.name.clone(),
                    kind: a.kind,
                    source: a.source.clone(),
                    materials: a.materials.clone(),
                    payload: Payload::Raw(raw.to_vec()),
                })?;
            }
        }
        out.scene = Some(m.scene.clone());
        out.dependencies = m.dependencies.clone();
        Ok(out)
    }

    /// Set scene metadata stored in the manifest.
    pub fn set_scene(&mut self, scene: ManifestScene) {
        self.scene = Some(scene);
    }

    /// Serialize the archive. Output is bit-identical for identical inputs.
    pub fn build(mut self) -> Result<Vec<u8>, AssetError> {
        self.assets
            .sort_by(|a, b| (a.kind, a.name.as_str()).cmp(&(b.kind, b.name.as_str())));
        self.dependencies.sort();
        self.dependencies.dedup();

        let mut ids: BTreeMap<u64, String> = BTreeMap::new();
        for a in &self.assets {
            let id = AssetId::from_name(&a.name).0;
            if let Some(prev) = ids.get(&id) {
                return Err(AssetError::IdCollision {
                    a: prev.clone(),
                    b: a.name.clone(),
                    id,
                });
            }
            ids.insert(id, a.name.clone());
        }

        let count = self.assets.len();
        let toc_offset = align64(std::mem::size_of::<GpkHeader>());
        let toc_bytes = count * std::mem::size_of::<GpkTocEntry>();
        let manifest_offset = align64(toc_offset + toc_bytes);
        // Payload offsets do not depend on the manifest content, and the manifest does not
        // record offsets, so the manifest can be built before laying out payload bytes.
        let payload_start = manifest_offset; // placeholder, recomputed after manifest length is known

        // First pass: compute manifest entries (sha over payload sections) independent of offsets.
        let mut manifest_assets = Vec::with_capacity(count);
        let mut mesh_count = 0usize;
        let mut total_vertices = 0u64;
        let mut total_indices = 0u64;
        let mut total_meshlets = 0u64;
        for a in &self.assets {
            let (sha, byte_len, vc, ic, mc, sphere) = match &a.payload {
                Payload::Raw(bytes) => (
                    sha256_hex(bytes),
                    bytes.len() as u64,
                    0,
                    0,
                    0,
                    [0.0_f32; 4],
                ),
                Payload::Mesh(m) => {
                    mesh_count += 1;
                    total_vertices += m.vertices.len() as u64;
                    total_indices += m.indices.len() as u64;
                    total_meshlets += m.meshlets.len() as u64;
                    let mut h = gera_sculta::sha256::Sha256::new();
                    h.update(bytemuck::cast_slice(&m.vertices));
                    h.update(bytemuck::cast_slice(&m.indices));
                    h.update(bytemuck::cast_slice(&m.meshlets));
                    h.update(bytemuck::cast_slice(&m.meshlet_vertices));
                    h.update(&m.meshlet_triangles);
                    (
                        gera_sculta::sha256::hex(&h.finalize()),
                        (std::mem::size_of_val(m.vertices.as_slice())
                            + std::mem::size_of_val(m.indices.as_slice())
                            + std::mem::size_of_val(m.meshlets.as_slice())
                            + std::mem::size_of_val(m.meshlet_vertices.as_slice())
                            + m.meshlet_triangles.len()) as u64,
                        m.vertices.len() as u32,
                        m.indices.len() as u32,
                        m.meshlets.len() as u32,
                        m.bounding_sphere,
                    )
                }
            };
            manifest_assets.push(ManifestAsset {
                name: a.name.clone(),
                asset_id: AssetId::from_name(&a.name),
                kind: a.kind,
                sha256: sha,
                vertex_count: vc,
                index_count: ic,
                meshlet_count: mc,
                byte_len,
                bounding_sphere: sphere,
                source: a.source.clone(),
                materials: a.materials.clone(),
            });
        }

        let scene = self.scene.clone().unwrap_or(ManifestScene {
            name: String::new(),
            schema_version: String::new(),
            entity_count: 0,
            light_count: 0,
            camera_count: 0,
            mechanic_count: 0,
            audio_sfx_count: 0,
        });
        let manifest = PackManifest {
            format: "gpk".to_owned(),
            version: GPK_VERSION,
            generator: concat!("gera-assets ", env!("CARGO_PKG_VERSION")).to_owned(),
            scene,
            asset_count: count,
            mesh_count,
            total_vertices,
            total_indices,
            total_meshlets,
            assets: manifest_assets,
            dependencies: self.dependencies.clone(),
        };
        let manifest_json = serde_json::to_vec(&manifest)?;
        let manifest_len = manifest_json.len();
        let payload_offset = align64(payload_start + manifest_len);

        let mut out: Vec<u8> = vec![0u8; payload_offset];
        let mut toc = Vec::with_capacity(count);

        let append_aligned = |out: &mut Vec<u8>, bytes: &[u8]| -> (u64, u64) {
            let start = align64(out.len());
            out.resize(start, 0);
            out.extend_from_slice(bytes);
            (start as u64, bytes.len() as u64)
        };

        for a in &self.assets {
            let mut e = GpkTocEntry::zeroed();
            e.asset_id = AssetId::from_name(&a.name).0;
            e.kind = a.kind.as_u32();
            match &a.payload {
                Payload::Raw(bytes) => {
                    let (off, len) = append_aligned(&mut out, bytes);
                    e.data_offset = off;
                    e.data_len = len;
                }
                Payload::Mesh(m) => {
                    let (vo, vb) = append_aligned(&mut out, bytemuck::cast_slice(&m.vertices));
                    let (io, ib) = append_aligned(&mut out, bytemuck::cast_slice(&m.indices));
                    let (mo, mb) = append_aligned(&mut out, bytemuck::cast_slice(&m.meshlets));
                    let (mvo, mvb) =
                        append_aligned(&mut out, bytemuck::cast_slice(&m.meshlet_vertices));
                    let (mto, mtb) = append_aligned(&mut out, &m.meshlet_triangles);
                    e.data_offset = vo;
                    e.data_len = vb;
                    e.vertex_offset = vo;
                    e.vertex_bytes = vb;
                    e.index_offset = io;
                    e.index_bytes = ib;
                    e.meshlet_offset = mo;
                    e.meshlet_bytes = mb;
                    e.meshlet_vertex_offset = mvo;
                    e.meshlet_vertex_bytes = mvb;
                    e.meshlet_triangle_offset = mto;
                    e.meshlet_triangle_bytes = mtb;
                    e.vertex_count = m.vertices.len() as u32;
                    e.index_count = m.indices.len() as u32;
                    e.meshlet_count = m.meshlets.len() as u32;
                    e.bounding_sphere = m.bounding_sphere;
                }
            }
            toc.push(e);
        }
        // Pad the tail to 64 bytes so the file length is stable and aligned.
        let tail = align64(out.len());
        out.resize(tail, 0);

        let header = GpkHeader {
            magic: GPK_MAGIC,
            version: GPK_VERSION,
            flags: 0,
            entry_count: count as u32,
            toc_offset: toc_offset as u64,
            manifest_offset: manifest_offset as u64,
            manifest_len: manifest_len as u64,
            payload_len: out.len() as u64,
            content_sha256: [0u8; 32],
        };
        write_at(&mut out, 0, bytemuck::bytes_of(&header));
        write_at(&mut out, toc_offset, bytemuck::cast_slice(&toc));
        write_at(&mut out, manifest_offset, &manifest_json);
        let digest = content_digest(&out);
        write_at(&mut out, GPK_SHA_OFFSET, &digest);
        let _ = GPK_ALIGNMENT;
        Ok(out)
    }
}

fn write_at(out: &mut [u8], offset: usize, bytes: &[u8]) {
    if let Some(dst) = out.get_mut(offset..offset + bytes.len()) {
        dst.copy_from_slice(bytes);
    }
}

fn primitive_of(mesh: &MeshSpec) -> Option<(&'static str, PrimitiveMesh)> {
    match mesh {
        MeshSpec::Box { .. } => Some(("box", PrimitiveMesh::Cube)),
        MeshSpec::Sphere { .. } => Some(("sphere", PrimitiveMesh::Sphere)),
        MeshSpec::Cylinder { .. } => Some(("cylinder", PrimitiveMesh::Cylinder)),
        MeshSpec::Capsule { .. } => Some(("capsule", PrimitiveMesh::Capsule)),
        MeshSpec::Plane { .. } => Some(("plane", PrimitiveMesh::Plane)),
        MeshSpec::Sculta { .. } | MeshSpec::Gltf { .. } => None,
    }
}

fn model_source_label(mesh: &MeshSpec) -> String {
    match mesh {
        MeshSpec::Sculta { asset, script, .. } => {
            if script.is_some() && asset.is_empty() {
                "sculta:inline".to_owned()
            } else {
                if asset.starts_with("sculta:") {
                    asset.clone()
                } else {
                    format!("sculta:{asset}")
                }
            }
        }
        MeshSpec::Gltf { path } => format!("gltf:{path}"),
        _ => "primitive".to_owned(),
    }
}

/// Compile a scene file (`".json`" or `".ron`") into `".gpk`" bytes, resolving relative assets
/// against the scene directory.
pub fn compile_scene_file_to_gpk(path: &Path) -> Result<Vec<u8>, AssetError> {
    let scene = gera_schema::load_scene_file(path).map_err(|e| AssetError::Scene(e.to_string()))?;
    let base = path.parent().map(Path::to_path_buf);
    compile_scene_to_gpk(&scene, base.as_deref())
}

/// Compile a `SceneSpec` into deterministic `".gpk`" v1 bytes.
///
/// The archive contains the canonical scene JSON, one mesh per unique primitive kind and per
/// unique Sculta/GLB model (with pre-baked meshlets), one material per entity material, and one
/// audio recipe per declared SFX.
pub fn compile_scene_to_gpk(
    scene: &SceneSpec,
    base_dir: Option<&Path>,
) -> Result<Vec<u8>, AssetError> {
    let mut builder = GpkBuilder::new();
    let scene_name = format!("scene:{}", scene.name);
    builder.add_raw(
        scene_name.clone(),
        AssetKind::Scene,
        serde_json::to_vec(scene)?,
        Some("scene_spec".to_owned()),
    )?;

    let base = base_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let bridge_scene = ScultaBridge::new(BridgeConfig {
        base_dir: base,
        ..BridgeConfig::default()
    });
    let bridge_cwd = ScultaBridge::new(BridgeConfig::default());

    let mut primitives: BTreeSet<&'static str> = BTreeSet::new();
    let mut models: BTreeSet<String> = BTreeSet::new();

    for entity in &scene.entities {
        if let Some(mesh) = &entity.mesh {
            if let Some((label, prim)) = primitive_of(mesh) {
                let name = format!("mesh:primitive:{label}");
                if primitives.insert(label) {
                    builder.add_mesh(
                        name.clone(),
                        BakedMesh::from_mesh_data(build_primitive(prim)),
                        Some(format!("primitive:{label}")),
                        Vec::new(),
                    )?;
                }
                builder.add_dependency(&scene_name, &name, "mesh");
                builder.add_dependency(&format!("entity:{}", entity.name), &name, "mesh");
            } else {
                let key = registry::mesh_key(mesh)
                    .ok_or_else(|| AssetError::Model("missing model key".to_owned()))?;
                let name = format!("mesh:model:{}", &key[..key.len().min(16)]);
                if !models.contains(&key) {
                    let request: ModelRequest = registry::request_from_mesh(mesh)
                        .map_err(|e| AssetError::Model(e.to_string()))?
                        .ok_or_else(|| AssetError::Model("not a model mesh".to_owned()))?;
                    let loaded = match bridge_scene.load(&request) {
                        Ok(m) => m,
                        Err(gera_sculta::ScultaError::AssetNotFound(_)) => bridge_cwd
                            .load(&request)
                            .map_err(|e| AssetError::Model(e.to_string()))?,
                        Err(e) => return Err(AssetError::Model(e.to_string())),
                    };
                    let baked = bake_submeshes(&loaded.model.submeshes);
                    let materials = loaded
                        .model
                        .submeshes
                        .iter()
                        .map(|s| ManifestMaterial {
                            base_color: s.material.base_color,
                            metallic: s.material.metallic,
                            roughness: s.material.roughness,
                            emissive: s.material.emissive,
                        })
                        .collect();
                    builder.add_mesh(
                        name.clone(),
                        baked,
                        Some(model_source_label(mesh)),
                        materials,
                    )?;
                    models.insert(key);
                }
                builder.add_dependency(&scene_name, &name, "mesh");
                builder.add_dependency(&format!("entity:{}", entity.name), &name, "mesh");
            }
        }
        if let Some(mat) = &entity.material {
            let name = format!("material:{}", entity.name);
            builder.add_material(
                name.clone(),
                serde_json::to_vec(mat)?,
                ManifestMaterial {
                    base_color: mat.base_color,
                    metallic: mat.metallic,
                    roughness: mat.roughness,
                    emissive: mat.emissive.unwrap_or([0.0; 3]),
                },
            )?;
            builder.add_dependency(&scene_name, &name, "material");
            builder.add_dependency(&format!("entity:{}", entity.name), &name, "material");
        }
    }

    if let Some(audio) = &scene.audio {
        for sfx in &audio.sfx {
            let name = format!("audio:{}", sfx.name);
            builder.add_raw(
                name.clone(),
                AssetKind::AudioRecipe,
                serde_json::to_vec(sfx)?,
                Some("sfx_recipe".to_owned()),
            )?;
            builder.add_dependency(&scene_name, &name, "audio");
        }
    }

    builder.set_scene(ManifestScene {
        name: scene.name.clone(),
        schema_version: scene.schema_version.clone(),
        entity_count: scene.entities.len(),
        light_count: scene.lights.len(),
        camera_count: scene.cameras.len(),
        mechanic_count: scene.mechanics.len(),
        audio_sfx_count: scene.audio.as_ref().map_or(0, |a| a.sfx.len()),
    });
    builder.build()
}
