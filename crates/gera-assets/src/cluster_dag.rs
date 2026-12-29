//! Запекание и страничная загрузка DAG кластеров в контейнере .gpk v1.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use gera_render::MeshData;
use gera_render::virtual_geometry::{ClusterDag, DagBuildOptions};

use crate::archive::{AssetRef, GpkArchive};
use crate::compiler::GpkBuilder;
use crate::error::AssetError;
use crate::format::{AssetKind, GPK_MAGIC, GPK_VERSION, GpkHeader, GpkTocEntry, sha256_hex};
use crate::manifest::PackManifest;

pub const DEFAULT_DAG_ASSET: &str = "geometry:clusters";

fn err(e: impl std::fmt::Display) -> AssetError {
    AssetError::Corrupt(e.to_string())
}

/// Добавить уже построенный DAG в архив.
pub fn add_cluster_dag(
    builder: &mut GpkBuilder,
    name: impl Into<String>,
    dag: &ClusterDag,
) -> Result<(), AssetError> {
    let bytes = dag.bake_bytes().map_err(err)?;
    builder.add_raw(name, AssetKind::ClusterDag, bytes, None)
}

/// Построить и добавить DAG для исходного меша.
pub fn bake_mesh_dag(
    builder: &mut GpkBuilder,
    name: impl Into<String>,
    mesh: &MeshData,
    options: DagBuildOptions,
) -> Result<(), AssetError> {
    let dag = ClusterDag::build(mesh, options).map_err(err)?;
    add_cluster_dag(builder, name, &dag)
}

/// Извлечь меш из существующего .gpk для автономного запекания.
pub fn mesh_from_archive(archive: &GpkArchive, name: &str) -> Result<MeshData, AssetError> {
    let v = archive
        .mesh_view(name)
        .ok_or_else(|| err(format!("меш '{name}' не найден в .gpk")))?;
    Ok(MeshData {
        vertices: v.vertices.to_vec(),
        indices: v.indices.to_vec(),
        bounding_sphere: v.bounding_sphere,
    })
}

/// Загрузить DAG из открытого архива без перестроения.
pub fn load_cluster_dag(archive: &GpkArchive, name: &str) -> Result<ClusterDag, AssetError> {
    if archive.kind_of(name) != Some(AssetKind::ClusterDag) {
        return Err(err(format!("'{name}' не является AssetKind::ClusterDag")));
    }
    let bytes = archive
        .raw(AssetRef::Name(name))
        .ok_or_else(|| err(format!("нет данных '{name}'")))?;
    ClusterDag::from_baked_bytes(bytes).map_err(err)
}

fn io(path: &Path, source: std::io::Error) -> AssetError {
    AssetError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn read_at(
    file: &mut std::fs::File,
    path: &Path,
    off: u64,
    len: u64,
) -> Result<Vec<u8>, AssetError> {
    let size = file.metadata().map_err(|e| io(path, e))?.len();
    if off.checked_add(len).is_none_or(|e| e > size) || len > 64 * 1024 * 1024 {
        return Err(err("диапазон индекса .gpk вне файла или слишком велик"));
    }
    let mut b = vec![0u8; len as usize];
    file.seek(SeekFrom::Start(off))
        .and_then(|_| file.read_exact(&mut b))
        .map_err(|e| io(path, e))?;
    Ok(b)
}

/// Открыть DAG непосредственно из .gpk на диске.
///
/// Читаются заголовок, TOC, манифест и метаданные DAG. Контрольная сумма всего архива
/// здесь не пересчитывается: каждая страница проверяется при фактическом чтении.
pub fn open_cluster_dag_file(path: &Path, name: Option<&str>) -> Result<ClusterDag, AssetError> {
    let mut f = std::fs::File::open(path).map_err(|e| io(path, e))?;
    let hb = read_at(&mut f, path, 0, std::mem::size_of::<GpkHeader>() as u64)?;
    let h: GpkHeader = bytemuck::pod_read_unaligned(&hb);
    if h.magic != GPK_MAGIC {
        return Err(AssetError::BadMagic);
    }
    if h.version != GPK_VERSION {
        return Err(AssetError::UnsupportedVersion(h.version));
    }
    let size = f.metadata().map_err(|e| io(path, e))?.len();
    if h.payload_len != size {
        return Err(err("длина .gpk не совпадает с заголовком"));
    }
    let ts = std::mem::size_of::<GpkTocEntry>();
    let tb = read_at(
        &mut f,
        path,
        h.toc_offset,
        u64::from(h.entry_count) * ts as u64,
    )?;
    let mb = read_at(&mut f, path, h.manifest_offset, h.manifest_len)?;
    let manifest: PackManifest = serde_json::from_slice(&mb).map_err(err)?;
    if manifest.assets.len() != h.entry_count as usize {
        return Err(err("манифест .gpk не совпадает с TOC"));
    }
    let index = manifest
        .assets
        .iter()
        .position(|a| a.kind == AssetKind::ClusterDag && name.is_none_or(|n| n == a.name))
        .ok_or_else(|| {
            err(match name {
                Some(n) => format!("DAG '{n}' не найден в .gpk"),
                None => "в .gpk нет запечённого DAG кластеров".to_owned(),
            })
        })?;
    let e: GpkTocEntry = bytemuck::pod_read_unaligned(&tb[index * ts..(index + 1) * ts]);
    if e.kind != AssetKind::ClusterDag.as_u32() || e.asset_id != manifest.assets[index].asset_id.0 {
        return Err(err("запись TOC не соответствует манифесту DAG"));
    }
    ClusterDag::open_baked_file(path, e.data_offset, e.data_len).map_err(err)
}

/// Проверить содержимое DAG, полностью загруженного в память, по манифесту архива.
pub fn verify_cluster_dag(archive: &GpkArchive, name: &str) -> Result<(), AssetError> {
    let bytes = archive
        .raw(AssetRef::Name(name))
        .ok_or_else(|| err(format!("нет данных '{name}'")))?;
    let m = archive
        .manifest()
        .assets
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| err(format!("нет записи '{name}'")))?;
    if sha256_hex(bytes) != m.sha256 {
        return Err(err(format!("SHA-256 '{name}' не совпадает")));
    }
    Ok(())
}
