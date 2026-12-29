//! 64-byte aligned owning byte buffer implemented in 100% safe Rust.

use bytemuck::{Pod, Zeroable};

use crate::error::AssetError;

/// Required alignment of every `".gpk`" section and of the backing storage.
pub const GPK_ALIGNMENT: usize = 64;

/// 64-byte block whose alignment is 64, so a `"Vec<Block64>`" allocation is 64-byte aligned.
#[repr(C, align(64))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Pod, Zeroable)]
struct Block64 {
    words: [u64; 8],
}

const _: () = assert!(std::mem::size_of::<Block64>() == GPK_ALIGNMENT);
const _: () = assert!(std::mem::align_of::<Block64>() == GPK_ALIGNMENT);

/// Owning byte buffer aligned to [`GPK_ALIGNMENT`] bytes.
///
/// Backed by `"Vec<Block64>`", which the allocator aligns to 64 bytes. Byte and typed views are
/// obtained through `bytemuck` casts, so no `unsafe` is required anywhere.
#[derive(Debug, Clone, Default)]
pub struct AlignedBuffer {
    blocks: Vec<Block64>,
    len: usize,
}

impl AlignedBuffer {
    /// Empty buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Copy `bytes` into a fresh 64-byte aligned buffer.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let block_count = bytes.len().div_ceil(GPK_ALIGNMENT);
        let mut blocks = vec![Block64::zeroed(); block_count];
        {
            let dst: &mut [u8] = bytemuck::cast_slice_mut(&mut blocks);
            if let Some(head) = dst.get_mut(..bytes.len()) {
                head.copy_from_slice(bytes);
            }
        }
        Self {
            blocks,
            len: bytes.len(),
        }
    }

    /// Length in bytes.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the buffer is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Byte view of the buffer.
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        let all: &[u8] = bytemuck::cast_slice(&self.blocks);
        all.get(..self.len).unwrap_or(&[])
    }

    /// Mutable byte view of the buffer.
    #[inline]
    pub fn as_bytes_mut(&mut self) -> &mut [u8] {
        let len = self.len;
        let all: &mut [u8] = bytemuck::cast_slice_mut(&mut self.blocks);
        match all.get_mut(..len) {
            Some(head) => head,
            None => &mut [],
        }
    }

    /// Address of the first byte (for zero-copy range assertions).
    #[inline]
    pub fn as_ptr(&self) -> *const u8 {
        let all: &[u8] = bytemuck::cast_slice(&self.blocks);
        all.as_ptr()
    }

    /// Whether the backing storage is aligned to [`GPK_ALIGNMENT`].
    pub fn is_aligned(&self) -> bool {
        (self.as_ptr() as usize).is_multiple_of(GPK_ALIGNMENT)
    }

    /// Whether `"ptr..ptr+len`" lies entirely inside this buffer.
    pub fn contains_range(&self, ptr: *const u8, len: usize) -> bool {
        let start = self.as_ptr() as usize;
        let end = start + self.len;
        let p = ptr as usize;
        p >= start && p.checked_add(len).is_some_and(|e| e <= end)
    }

    /// Zero-copy typed view of `count` elements of `T` starting at byte `offset`.
    ///
    /// Fails if the range is out of bounds, the length overflows, or the offset is not aligned
    /// for `T`.
    pub fn cast_slice<T: Pod>(&self, offset: usize, count: usize) -> Result<&[T], AssetError> {
        let byte_len = count
            .checked_mul(std::mem::size_of::<T>())
            .ok_or(AssetError::OutOfBounds {
                what: "typed slice length overflow",
                offset: offset as u64,
                len: count as u64,
            })?;
        let end = offset.checked_add(byte_len).ok_or(AssetError::OutOfBounds {
            what: "typed slice end overflow",
            offset: offset as u64,
            len: byte_len as u64,
        })?;
        let bytes = self
            .as_bytes()
            .get(offset..end)
            .ok_or(AssetError::OutOfBounds {
                what: "typed slice",
                offset: offset as u64,
                len: byte_len as u64,
            })?;
        bytemuck::try_cast_slice(bytes).map_err(|e| AssetError::Cast {
            offset: offset as u64,
            reason: format!("{e:?}"),
        })
    }

    /// Zero-copy view of a single `T` at byte `offset`.
    pub fn cast_one<T: Pod + Copy>(&self, offset: usize) -> Result<T, AssetError> {
        let slice = self.cast_slice::<T>(offset, 1)?;
        slice.first().copied().ok_or(AssetError::OutOfBounds {
            what: "typed value",
            offset: offset as u64,
            len: std::mem::size_of::<T>() as u64,
        })
    }

    /// Raw byte range.
    pub fn range(&self, offset: usize, len: usize) -> Result<&[u8], AssetError> {
        let end = offset.checked_add(len).ok_or(AssetError::OutOfBounds {
            what: "byte range overflow",
            offset: offset as u64,
            len: len as u64,
        })?;
        self.as_bytes()
            .get(offset..end)
            .ok_or(AssetError::OutOfBounds {
                what: "byte range",
                offset: offset as u64,
                len: len as u64,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::AlignedBuffer;
    use crate::format::GpkHeader;

    #[test]
    fn buffer_is_64_byte_aligned_and_roundtrips() {
        for len in [0usize, 1, 63, 64, 65, 1000] {
            let data: Vec<u8> = (0..len).map(|i| (i % 253) as u8).collect();
            let buf = AlignedBuffer::from_bytes(&data);
            assert!(buf.is_aligned(), "len {len}");
            assert_eq!(buf.as_bytes(), &data[..]);
        }
    }

    #[test]
    fn typed_cast_checks_bounds_and_alignment() {
        let mut header = GpkHeader::zeroed_header();
        header.entry_count = 7;
        let bytes = bytemuck::bytes_of(&header).to_vec();
        let buf = AlignedBuffer::from_bytes(&bytes);
        let Ok(h) = buf.cast_one::<GpkHeader>(0) else {
            panic!("header cast failed");
        };
        assert_eq!(h.entry_count, 7);
        assert!(buf.cast_one::<GpkHeader>(1).is_err());
        assert!(buf.cast_slice::<u32>(0, 1000).is_err());
    }
}
