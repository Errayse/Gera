//! Binary layout of the `".gpk`" v1 container.

use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};

/// Magic bytes at the start of every `".gpk`" v1 file.
pub const GPK_MAGIC: [u8; 4] = *b"GPK1";
/// Format version written by this crate.
pub const GPK_VERSION: u32 = 1;
/// Byte offset of `"content_sha256`" inside [`GpkHeader`].
pub const GPK_SHA_OFFSET: usize = 48;

/// Fixed 80-byte file header.
///
/// | offset | field |
/// |---|---|
/// | 0 | `"magic [u8; 4]`" |
/// | 4 | `"version u32`" |
/// | 8 | `"flags u32`" |
/// | 12 | `"entry_count u32`" |
/// | 16 | `"toc_offset u64`" |
/// | 24 | `"manifest_offset u64`" |
/// | 32 | `"manifest_len u64`" |
/// | 40 | `"payload_len u64`" (total file length) |
/// | 48 | `"content_sha256 [u8; 32]`" |
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Pod, Zeroable)]
pub struct GpkHeader {
    pub magic: [u8; 4],
    pub version: u32,
    pub flags: u32,
    pub entry_count: u32,
    pub toc_offset: u64,
    pub manifest_offset: u64,
    pub manifest_len: u64,
    pub payload_len: u64,
    pub content_sha256: [u8; 32],
}

impl GpkHeader {
    /// All-zero header.
    pub fn zeroed_header() -> Self {
        Self::zeroed()
    }
}

/// Fixed 144-byte table-of-contents entry.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct GpkTocEntry {
    pub asset_id: u64,
    pub kind: u32,
    pub flags: u32,
    /// Primary payload offset (mesh vertices for meshes, raw bytes otherwise).
    pub data_offset: u64,
    /// Primary payload length in bytes.
    pub data_len: u64,
    pub vertex_offset: u64,
    pub vertex_bytes: u64,
    pub index_offset: u64,
    pub index_bytes: u64,
    pub meshlet_offset: u64,
    pub meshlet_bytes: u64,
    pub meshlet_vertex_offset: u64,
    pub meshlet_vertex_bytes: u64,
    pub meshlet_triangle_offset: u64,
    pub meshlet_triangle_bytes: u64,
    pub vertex_count: u32,
    pub index_count: u32,
    pub meshlet_count: u32,
    pub reserved: u32,
    pub bounding_sphere: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<GpkHeader>() == 80);
const _: () = assert!(std::mem::size_of::<GpkTocEntry>() == 144);

/// Kind of asset stored in a `".gpk`" entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u32)]
pub enum AssetKind {
    Scene = 0,
    Mesh = 1,
    Material = 2,
    AudioRecipe = 3,
    ChunkData = 4,
    RawBlob = 5,
    Skeleton = 6,
    AnimClip = 7,
    NavMesh = 8,
    /// Запечённый DAG кластеров виртуальной геометрии (GCD1).
    ClusterDag = 9,
}

impl AssetKind {
    pub const fn as_u32(self) -> u32 {
        self as u32
    }

    pub const fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Scene),
            1 => Some(Self::Mesh),
            2 => Some(Self::Material),
            3 => Some(Self::AudioRecipe),
            4 => Some(Self::ChunkData),
            5 => Some(Self::RawBlob),
            6 => Some(Self::Skeleton),
            7 => Some(Self::AnimClip),
            8 => Some(Self::NavMesh),
            9 => Some(Self::ClusterDag),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scene => "scene",
            Self::Mesh => "mesh",
            Self::Material => "material",
            Self::AudioRecipe => "audio_recipe",
            Self::ChunkData => "chunk_data",
            Self::RawBlob => "raw_blob",
            Self::Skeleton => "skeleton",
            Self::AnimClip => "anim_clip",
            Self::NavMesh => "nav_mesh",
            Self::ClusterDag => "cluster_dag",
        }
    }
}

/// Deterministic 64-bit asset identifier (FNV-1a of the asset name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AssetId(pub u64);

impl AssetId {
    /// Derive the id of an asset name.
    pub fn from_name(name: &str) -> Self {
        Self(fnv1a64(name.as_bytes()))
    }

    /// Lowercase hex representation (`"0x`" prefixed, 16 digits).
    pub fn to_hex(self) -> String {
        format!("{:#018x}", self.0)
    }
}

impl std::fmt::Display for AssetId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#018x}", self.0)
    }
}

/// FNV-1a 64-bit hash.
pub const fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    hash
}

/// Round `n` up to the next multiple of 64.
pub const fn align64(n: usize) -> usize {
    (n + 63) & !63
}

/// SHA-256 of the whole file with the `"content_sha256`" field treated as zeros.
pub fn content_digest(bytes: &[u8]) -> [u8; 32] {
    let mut h = gera_sculta::sha256::Sha256::new();
    let head_end = GPK_SHA_OFFSET.min(bytes.len());
    h.update(bytes.get(..head_end).unwrap_or(&[]));
    let tail_start = (GPK_SHA_OFFSET + 32).min(bytes.len());
    if tail_start > head_end {
        h.update(&[0u8; 32][..tail_start - head_end]);
    }
    h.update(bytes.get(tail_start..).unwrap_or(&[]));
    h.finalize()
}

/// Lowercase hex SHA-256 of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    gera_sculta::sha256::sha256_hex(data)
}
