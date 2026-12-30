//! `gera-assets` — zero-copy GPU-ready binary asset pipeline (`".gpk`" v1) for Gera.
//!
//! - [`buffer::AlignedBuffer`]: 100% safe 64-byte aligned storage with `bytemuck` typed views.
//! - [`format`]: fixed `"#[repr(C)]`" POD `GpkHeader` (80 B) and `GpkTocEntry` (144 B).
//! - [`compiler`]: deterministic [`GpkBuilder`] and [`compile_scene_to_gpk`] with pre-baked meshlets.
//! - [`archive::GpkArchive`]: validated reader with zero-copy [`MeshView`].
//! - [`vfs::AssetVfs`]: prioritized mounts + loose dev overrides.
//! - [`stream_queue::AssetStreamQueue`]: deterministic per-tick streaming budget.

pub mod archive;
pub mod buffer;
pub mod compiler;
pub mod error;
pub mod format;
pub mod hot_reload;
pub mod manifest;
pub mod stream_queue;
pub mod vfs;

pub use archive::{AssetRef, GpkArchive, InspectReport, MeshView};
pub use buffer::{AlignedBuffer, GPK_ALIGNMENT};
pub use compiler::{
    BakedMesh, GpkBuilder, bake_submeshes, compile_scene_file_to_gpk, compile_scene_to_gpk,
};
pub use error::AssetError;
pub use format::{
    AssetId, AssetKind, GPK_MAGIC, GPK_VERSION, GpkHeader, GpkTocEntry, content_digest, fnv1a64,
    sha256_hex,
};
pub use hot_reload::{AssetChange, AssetVersion, AssetVersionInfo, ReloadChange, ReloadKind, ReloadRecord, ReloadStatus, ReloadTransaction};
pub use manifest::{
    ManifestAsset, ManifestDependency, ManifestMaterial, ManifestScene, PackManifest,
};
pub use stream_queue::{AssetStreamQueue, StreamBudget, StreamRequest, StreamTick};
pub use vfs::{AssetOrigin, AssetVfs};

pub mod cluster_dag;
pub mod open_world;
