//! Pure-Rust image quality metrics (PSNR, 8x8 luminance SSIM, MAE, RMSE),
//! PNG encode/decode helpers, and deterministic FNV-1a/SHA-256 digests.

use std::io::Cursor;

use serde::{Deserialize, Serialize};

use crate::error::RenderError;

/// Acceptance tolerances for comparing a rendered frame against a reference PNG.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ImageTolerances {
    /// Minimum allowed 8x8 luminance SSIM in `[-1.0, 1.0]`.
    pub min_ssim: f64,
    /// Minimum allowed PSNR in dB (always satisfied when images are bit-identical / infinite PSNR).
    pub min_psnr_db: f64,
    /// Maximum allowed Mean Absolute Error on the 0..255 channel scale.
    pub max_mae: f64,
}

impl Default for ImageTolerances {
    fn default() -> Self {
        Self {
            min_ssim: 0.99,
            min_psnr_db: 38.0,
            max_mae: 1.5,
        }
    }
}

/// Deterministic comparison report between two RGBA8 images.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageDiffMetrics {
    pub width: u32,
    pub height: u32,
    /// Mean Absolute Error across RGBA channels in `[0.0, 255.0]`.
    pub mae: f64,
    /// Root Mean Square Error across RGBA channels in `[0.0, 255.0]`.
    pub rmse: f64,
    /// Peak Signal-to-Noise Ratio in dB (`None` when bit-identical / infinite PSNR).
    pub psnr_db: Option<f64>,
    /// 8x8 block luminance SSIM in `[-1.0, 1.0]` (`1.0` for identical images).
    pub ssim: f64,
    pub max_channel_diff: u8,
    pub bit_identical: bool,
    pub passed: bool,
}

/// Compare two RGBA8 buffers of size `width * height * 4` using pure-Rust PSNR, SSIM, MAE, and RMSE.
pub fn compare_rgba8(
    expected: &[u8],
    actual: &[u8],
    width: u32,
    height: u32,
    tolerances: &ImageTolerances,
) -> Result<ImageDiffMetrics, RenderError> {
    let expected_len = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if expected.len() != expected_len || actual.len() != expected_len {
        return Err(RenderError::InvalidScene(format!(
            "RGBA buffer length mismatch: expected {expected_len}, got {} and {}",
            expected.len(),
            actual.len()
        )));
    }
    if expected_len == 0 {
        return Err(RenderError::InvalidScene(
            "cannot compare zero-sized images".to_owned(),
        ));
    }

    let mut sum_abs = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut max_diff = 0u8;

    for (&ea, &aa) in expected.iter().zip(actual.iter()) {
        let diff = ea.abs_diff(aa);
        if diff > max_diff {
            max_diff = diff;
        }
        let d = f64::from(diff);
        sum_abs += d;
        sum_sq += d * d;
    }

    let n = expected_len as f64;
    let mae = sum_abs / n;
    let mse = sum_sq / n;
    let rmse = mse.sqrt();
    let bit_identical = max_diff == 0;
    let psnr_db = if mse == 0.0 {
        None
    } else {
        Some(10.0 * ((255.0_f64 * 255.0_f64) / mse).log10())
    };
    let ssim = compute_luminance_ssim(expected, actual, width as usize, height as usize);

    let psnr_ok = match psnr_db {
        None => true,
        Some(db) => db >= tolerances.min_psnr_db,
    };
    let passed = ssim >= tolerances.min_ssim && psnr_ok && mae <= tolerances.max_mae;

    Ok(ImageDiffMetrics {
        width,
        height,
        mae,
        rmse,
        psnr_db,
        ssim,
        max_channel_diff: max_diff,
        bit_identical,
        passed,
    })
}

/// 8x8 block luminance SSIM (Wang et al., 2004).
fn compute_luminance_ssim(a: &[u8], b: &[u8], w: usize, h: usize) -> f64 {
    const C1: f64 = (0.01 * 255.0) * (0.01 * 255.0);
    const C2: f64 = (0.03 * 255.0) * (0.03 * 255.0);

    let lum = |buf: &[u8], px: usize, py: usize| -> f64 {
        let i = (py * w + px) * 4;
        0.2126 * f64::from(buf[i]) + 0.7152 * f64::from(buf[i + 1]) + 0.0722 * f64::from(buf[i + 2])
    };

    let mut ssim_sum = 0.0_f64;
    let mut blocks = 0usize;
    let step = 8usize;

    let mut by = 0usize;
    while by < h {
        let y_end = (by + step).min(h);
        let mut bx = 0usize;
        while bx < w {
            let x_end = (bx + step).min(w);
            let count = ((x_end - bx) * (y_end - by)) as f64;
            let mut sum_a = 0.0_f64;
            let mut sum_b = 0.0_f64;
            for y in by..y_end {
                for x in bx..x_end {
                    sum_a += lum(a, x, y);
                    sum_b += lum(b, x, y);
                }
            }
            let mu_a = sum_a / count;
            let mu_b = sum_b / count;

            let mut var_a = 0.0_f64;
            let mut var_b = 0.0_f64;
            let mut cov = 0.0_f64;
            for y in by..y_end {
                for x in bx..x_end {
                    let da = lum(a, x, y) - mu_a;
                    let db = lum(b, x, y) - mu_b;
                    var_a += da * da;
                    var_b += db * db;
                    cov += da * db;
                }
            }
            var_a /= count;
            var_b /= count;
            cov /= count;

            let num = (2.0 * mu_a * mu_b + C1) * (2.0 * cov + C2);
            let den = (mu_a * mu_a + mu_b * mu_b + C1) * (var_a + var_b + C2);
            ssim_sum += if den > 0.0 { num / den } else { 1.0 };
            blocks += 1;
            bx += step;
        }
        by += step;
    }

    if blocks == 0 {
        1.0
    } else {
        ssim_sum / (blocks as f64)
    }
}

/// Encode an RGBA8 buffer into deterministic PNG bytes.
pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, RenderError> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| RenderError::InvalidScene(format!("PNG encode header: {e}")))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| RenderError::InvalidScene(format!("PNG encode data: {e}")))?;
    }
    Ok(out)
}

/// Decode PNG bytes into `(width, height, rgba8)`.
pub fn decode_png_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), RenderError> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| RenderError::InvalidScene(format!("PNG decode info: {e}")))?;
    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| RenderError::InvalidScene("PNG output buffer size overflow".to_owned()))?;
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| RenderError::InvalidScene(format!("PNG decode frame: {e}")))?;
    let raw = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for rgb in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            out
        }
        other => {
            return Err(RenderError::InvalidScene(format!(
                "unsupported PNG color type: {other:?}"
            )));
        }
    };
    Ok((info.width, info.height, rgba))
}

/// Deterministic FNV-1a 64-bit hex digest of raw bytes.
pub fn fnv1a64_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}
