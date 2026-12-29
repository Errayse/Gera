use std::collections::BTreeMap;
use std::fmt;

use gera_schema::{LightKind, MaterialSpec, MechanicSpec, MeshSpec};
use serde::{Deserialize, Serialize};

use crate::GeraConfig;
use crate::clock::FixedClock;
use crate::rng::WorldRng;

/// Stable engine-level entity identifier (decoupled from internal gera-ecs Entity).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EntityId(pub u64);

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "entity#{}", self.0)
    }
}

/// Stable 3D transform in Gera world coordinates (degrees for Euler XYZ rotation).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform3d {
    pub position: [f32; 3],
    pub rotation_deg: [f32; 3],
    pub scale: [f32; 3],
}

impl Default for Transform3d {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            rotation_deg: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
        }
    }
}

/// Axis-aligned 3D bounding box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Aabb3d {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Default for Aabb3d {
    fn default() -> Self {
        Self {
            min: [-0.5, -0.5, -0.5],
            max: [0.5, 0.5, 0.5],
        }
    }
}

impl Aabb3d {
    pub fn new(min: [f32; 3], max: [f32; 3]) -> Self {
        Self { min, max }
    }

    pub fn from_center_half_extents(center: [f32; 3], half: [f32; 3]) -> Self {
        Self {
            min: [
                center[0] - half[0].abs(),
                center[1] - half[1].abs(),
                center[2] - half[2].abs(),
            ],
            max: [
                center[0] + half[0].abs(),
                center[1] + half[1].abs(),
                center[2] + half[2].abs(),
            ],
        }
    }

    pub fn center(&self) -> [f32; 3] {
        [
            (self.min[0] + self.max[0]) * 0.5,
            (self.min[1] + self.max[1]) * 0.5,
            (self.min[2] + self.max[2]) * 0.5,
        ]
    }

    pub fn size(&self) -> [f32; 3] {
        [
            self.max[0] - self.min[0],
            self.max[1] - self.min[1],
            self.max[2] - self.min[2],
        ]
    }

    pub fn translated(&self, offset: [f32; 3]) -> Self {
        Self {
            min: [
                self.min[0] + offset[0],
                self.min[1] + offset[1],
                self.min[2] + offset[2],
            ],
            max: [
                self.max[0] + offset[0],
                self.max[1] + offset[1],
                self.max[2] + offset[2],
            ],
        }
    }

    /// Transform this local AABB by scale and XYZ Euler rotation (in degrees), then translation.
    pub fn transformed(&self, transform: &Transform3d) -> Self {
        let sx = transform.scale[0];
        let sy = transform.scale[1];
        let sz = transform.scale[2];

        let rx = transform.rotation_deg[0].to_radians();
        let ry = transform.rotation_deg[1].to_radians();
        let rz = transform.rotation_deg[2].to_radians();

        let (srx, crx) = rx.sin_cos();
        let (sry, cry) = ry.sin_cos();
        let (srz, crz) = rz.sin_cos();

        let rotate = |v: [f32; 3]| -> [f32; 3] {
            let y1 = v[1] * crx - v[2] * srx;
            let z1 = v[1] * srx + v[2] * crx;
            let x1 = v[0];
            let x2 = x1 * cry + z1 * sry;
            let z2 = -x1 * sry + z1 * cry;
            let y2 = y1;
            let x3 = x2 * crz - y2 * srz;
            let y3 = x2 * srz + y2 * crz;
            [x3, y3, z2]
        };

        let xs = [self.min[0] * sx, self.max[0] * sx];
        let ys = [self.min[1] * sy, self.max[1] * sy];
        let zs = [self.min[2] * sz, self.max[2] * sz];

        let mut out_min = [f32::INFINITY; 3];
        let mut out_max = [f32::NEG_INFINITY; 3];

        for &x in &xs {
            for &y in &ys {
                for &z in &zs {
                    let r = rotate([x, y, z]);
                    for axis in 0..3 {
                        let w = r[axis] + transform.position[axis];
                        if w < out_min[axis] {
                            out_min[axis] = w;
                        }
                        if w > out_max[axis] {
                            out_max[axis] = w;
                        }
                    }
                }
            }
        }

        Self {
            min: out_min,
            max: out_max,
        }
    }

    pub fn strictly_overlaps(&self, other: &Self, epsilon: f32) -> bool {
        (self.min[0] + epsilon < other.max[0] && self.max[0] - epsilon > other.min[0])
            && (self.min[1] + epsilon < other.max[1] && self.max[1] - epsilon > other.min[1])
            && (self.min[2] + epsilon < other.max[2] && self.max[2] - epsilon > other.min[2])
    }
}

/// Deterministic input event injected into a `GeraApp` simulation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputEvent {
    pub tick: u64,
    pub action: String,
    #[serde(default = "default_pressed")]
    pub pressed: bool,
    #[serde(default)]
    pub axis: Option<[f32; 2]>,
    #[serde(default)]
    pub client_id: Option<u8>,
}

fn default_pressed() -> bool {
    true
}

/// Deterministic gameplay event emitted by a mechanic rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmittedEvent {
    pub tick: u64,
    pub name: String,
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
}

/// Spawn descriptor for creating an entity inside `GeraApp`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntitySpawn {
    pub name: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub transform: Transform3d,
    #[serde(default)]
    pub local_aabb: Aabb3d,
    #[serde(default)]
    pub velocity: Option<[f32; 3]>,
    #[serde(default)]
    pub dynamic: bool,
    #[serde(default = "default_gravity_scale")]
    pub gravity_scale: f32,
    #[serde(default)]
    pub mesh: Option<MeshSpec>,
    #[serde(default)]
    pub material: Option<MaterialSpec>,
    #[serde(default)]
    pub components: BTreeMap<String, serde_json::Value>,
}

fn default_gravity_scale() -> f32 {
    1.0
}

impl EntitySpawn {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            tags: Vec::new(),
            transform: Transform3d::default(),
            local_aabb: Aabb3d::default(),
            velocity: None,
            dynamic: false,
            gravity_scale: 1.0,
            mesh: None,
            material: None,
            components: BTreeMap::new(),
        }
    }
}

/// Deterministic serializable snapshot of a single entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntitySnapshot {
    pub id: EntityId,
    pub name: String,
    pub tags: Vec<String>,
    pub transform: Transform3d,
    pub world_position: [f32; 3],
    pub local_aabb: Aabb3d,
    pub world_aabb: Aabb3d,
    pub velocity: Option<[f32; 3]>,
    pub dynamic: bool,
    #[serde(default)]
    pub mesh: Option<MeshSpec>,
    #[serde(default)]
    pub material: Option<MaterialSpec>,
    pub components: BTreeMap<String, serde_json::Value>,
}

/// Deterministic serializable snapshot of a scene camera.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraSnapshot {
    pub name: String,
    pub position: [f32; 3],
    pub look_at: [f32; 3],
    pub look_at_entity: Option<String>,
    pub fov_deg: f32,
    pub active: bool,
}

/// Deterministic serializable snapshot of a scene light.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LightSnapshot {
    pub name: String,
    pub kind: LightKind,
    pub color: [f32; 3],
    pub intensity: f32,
    pub position: Option<[f32; 3]>,
    pub direction: Option<[f32; 3]>,
    pub shadows: bool,
}

/// Deterministic serializable snapshot of the entire Gera world state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldSnapshot {
    pub clock: FixedClock,
    pub seed: u64,
    pub gravity: [f32; 3],
    pub entities: Vec<EntitySnapshot>,
    pub cameras: Vec<CameraSnapshot>,
    pub lights: Vec<LightSnapshot>,
}

/// Exact restorable entity state stored inside a `WorldCheckpoint`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntityCheckpoint {
    pub id: EntityId,
    pub name: String,
    pub tags: Vec<String>,
    pub transform: Transform3d,
    pub local_aabb: Aabb3d,
    pub velocity: Option<[f32; 3]>,
    pub dynamic: bool,
    pub gravity_scale: f32,
    pub mesh: Option<MeshSpec>,
    pub material: Option<MaterialSpec>,
    pub components: BTreeMap<String, serde_json::Value>,
}

/// Transactional in-memory checkpoint of an entire `GeraApp` state.
#[derive(Debug, Clone)]
pub struct WorldCheckpoint {
    pub config: GeraConfig,
    pub clock: FixedClock,
    pub gravity: [f32; 3],
    pub rng: WorldRng,
    pub next_entity_id: u64,
    pub entities: Vec<EntityCheckpoint>,
    pub cameras: Vec<CameraSnapshot>,
    pub lights: Vec<LightSnapshot>,
    pub mechanics: Vec<MechanicSpec>,
    pub pending_inputs: Vec<InputEvent>,
    pub active_inputs: BTreeMap<String, InputEvent>,
    pub input_log: Vec<InputEvent>,
    pub emitted_events: Vec<EmittedEvent>,
    /// Audio engine state (voices, buses, event log, rendered PCM).
    pub audio: Option<gera_audio::AudioEngine>,
    pub audio_scene: Option<gera_schema::AudioSpec>,
    /// Снимок подключённого расширения (скрипты и версии ассетов).
    pub extension: Option<crate::unified::ExtensionCheckpoint>,
    /// Контакты единого рантайма.
    pub xpbd_contacts: Option<Vec<ContactRecord>>,
}

/// Physics contact record detected by `gera-physics` for a pair of entities.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContactRecord {
    pub entity_a: EntityId,
    pub entity_b: EntityId,
    pub name_a: String,
    pub name_b: String,
    pub normal: [f32; 3],
    pub penetration: f32,
    pub point: [f32; 3],
    pub is_sensor: bool,
}
