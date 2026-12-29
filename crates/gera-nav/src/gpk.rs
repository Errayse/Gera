//! Backwards-compatible POD baking and loading of `NavMesh` (`GNV1`) in `.gpk` v1 archives.

use bytemuck::{Pod, Zeroable};
use gera_assets::{AssetKind, AssetRef, GpkArchive, GpkBuilder};

use crate::config::AgentConfig;
use crate::error::NavError;
use crate::grid::NavMesh;

/// Magic bytes for a baked navigation mesh POD payload inside `.gpk`.
pub const GNV_MAGIC: [u8; 4] = *b"GNV1";
pub const GNV_VERSION: u32 = 1;

/// Fixed 64-byte POD header for a baked `NavMesh`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct GpkNavHeader {
    pub magic: [u8; 4],
    pub version: u32,
    pub width: u32,
    pub depth: u32,
    pub walkable_cells: u32,
    pub region_count: u16,
    pub _pad0: u16,
    pub origin_x: f32,
    pub origin_z: f32,
    pub cell_size: f32,
    pub agent_radius: f32,
    pub agent_height: f32,
    pub max_slope_deg: f32,
    pub step_height: f32,
    pub heights_offset: u32,
    pub flags_offset: u32,
    pub regions_offset: u32,
}

const _: () = assert!(std::mem::size_of::<GpkNavHeader>() == 64);

fn pad_to(buf: &mut Vec<u8>, align: usize) {
    let rem = buf.len() % align;
    if rem != 0 {
        buf.resize(buf.len() + (align - rem), 0);
    }
}

/// Serialize a `NavMesh` into a deterministic 16-byte-aligned `GNV1` POD byte buffer.
pub fn bake_navmesh_bytes(nav: &NavMesh) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        64 + nav.heights.len() * 4 + nav.flags.len() + nav.regions.len() * 2 + 48,
    );
    out.resize(std::mem::size_of::<GpkNavHeader>(), 0);

    pad_to(&mut out, 16);
    let heights_offset = out.len() as u32;
    out.extend_from_slice(bytemuck::cast_slice(&nav.heights));

    pad_to(&mut out, 16);
    let flags_offset = out.len() as u32;
    out.extend_from_slice(&nav.flags);

    pad_to(&mut out, 16);
    let regions_offset = out.len() as u32;
    out.extend_from_slice(bytemuck::cast_slice(&nav.regions));

    let hdr = GpkNavHeader {
        magic: GNV_MAGIC,
        version: GNV_VERSION,
        width: nav.width,
        depth: nav.depth,
        walkable_cells: nav.walkable_cells,
        region_count: nav.region_count,
        _pad0: 0,
        origin_x: nav.origin_x,
        origin_z: nav.origin_z,
        cell_size: nav.cell_size,
        agent_radius: nav.config.radius,
        agent_height: nav.config.height,
        max_slope_deg: nav.config.max_slope_deg,
        step_height: nav.config.step_height,
        heights_offset,
        flags_offset,
        regions_offset,
    };
    out[..64].copy_from_slice(bytemuck::bytes_of(&hdr));
    out
}

/// Decode a `NavMesh` from a `GNV1` POD byte slice with full bounds validation.
pub fn load_navmesh_bytes(bytes: &[u8]) -> Result<NavMesh, NavError> {
    if bytes.len() < 64 {
        return Err(NavError::CorruptData("navmesh buffer < 64 bytes".to_owned()));
    }
    let hdr: GpkNavHeader = *bytemuck::try_from_bytes(&bytes[..64])
        .map_err(|e| NavError::CorruptData(e.to_string()))?;
    if hdr.magic != GNV_MAGIC || hdr.version != GNV_VERSION {
        return Err(NavError::CorruptData("invalid GNV1 magic or version".to_owned()));
    }
    let total = (hdr.width as usize)
        .checked_mul(hdr.depth as usize)
        .ok_or_else(|| NavError::CorruptData("grid size overflow".to_owned()))?;

    let h_off = hdr.heights_offset as usize;
    let h_len = total * 4;
    let f_off = hdr.flags_offset as usize;
    let f_len = total;
    let r_off = hdr.regions_offset as usize;
    let r_len = total * 2;

    if h_off + h_len > bytes.len() || f_off + f_len > bytes.len() || r_off + r_len > bytes.len() {
        return Err(NavError::CorruptData("navmesh section out of bounds".to_owned()));
    }

    let heights: Vec<f32> = bytemuck::try_cast_slice(&bytes[h_off..h_off + h_len])
        .map_err(|e| NavError::CorruptData(e.to_string()))?
        .to_vec();
    let flags = bytes[f_off..f_off + f_len].to_vec();
    let regions: Vec<u16> = bytemuck::try_cast_slice(&bytes[r_off..r_off + r_len])
        .map_err(|e| NavError::CorruptData(e.to_string()))?
        .to_vec();

    let mut nav = NavMesh {
        origin_x: hdr.origin_x,
        origin_z: hdr.origin_z,
        cell_size: hdr.cell_size,
        width: hdr.width,
        depth: hdr.depth,
        config: AgentConfig {
            radius: hdr.agent_radius,
            height: hdr.agent_height,
            max_slope_deg: hdr.max_slope_deg,
            step_height: hdr.step_height,
            cell_size: hdr.cell_size,
        },
        heights,
        flags,
        regions,
        region_count: hdr.region_count,
        walkable_cells: hdr.walkable_cells,
        navmesh_hash: 0,
    };
    nav.navmesh_hash = nav.compute_hash();
    Ok(nav)
}

/// Add a baked `NavMesh` entry (`AssetKind::NavMesh`) to a `GpkBuilder`.
pub fn add_navmesh_to_gpk(
    builder: &mut GpkBuilder,
    name: impl Into<String>,
    nav: &NavMesh,
) -> Result<(), NavError> {
    let bytes = bake_navmesh_bytes(nav);
    builder.add_raw(name, AssetKind::NavMesh, bytes, None)?;
    Ok(())
}

/// Read a baked `NavMesh` entry by name from an opened `GpkArchive`.
pub fn load_navmesh_from_gpk(archive: &GpkArchive, name: &str) -> Result<NavMesh, NavError> {
    let bytes = archive.raw(AssetRef::Name(name)).ok_or_else(|| NavError::CorruptData(format!("navmesh '{}' not found in .gpk", name)))?;
    load_navmesh_bytes(bytes)
}
