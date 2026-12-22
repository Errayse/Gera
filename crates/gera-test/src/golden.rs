use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::TestError;

/// Thresholds and optional diff output path for Golden PNG comparison.
#[derive(Debug, Clone)]
pub struct GoldenDiffOptions {
    /// Maximum allowed Mean Absolute Error on the 0..255 channel scale.
    pub max_mae: f64,
    /// Minimum allowed luminance SSIM in `[-1.0, 1.0]`.
    pub min_ssim: f64,
    /// Optional path to write an amplified visual diff PNG.
    pub diff_out_path: Option<PathBuf>,
}

impl Default for GoldenDiffOptions {
    fn default() -> Self {
        Self {
            max_mae: 1.0,
            min_ssim: 0.99,
            diff_out_path: None,
        }
    }
}

/// Pure-Rust Golden PNG comparison metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GoldenDiffReport {
    pub width: u32,
    pub height: u32,
    /// Mean Absolute Error across RGBA channels in `[0.0, 255.0]`.
    pub mae: f64,
    /// Mean Absolute Error normalized to `[0.0, 1.0]`.
    pub mae_normalized: f64,
    /// Root Mean Square Error across RGBA channels in `[0.0, 255.0]`.
    pub rmse: f64,
    /// Peak Signal-to-Noise Ratio in dB (`None` when images are bit-identical, i.e., infinite PSNR).
    pub psnr_db: Option<f64>,
    pub max_channel_diff: u8,
    /// Simplified 8x8 block luminance SSIM in `[-1.0, 1.0]` (1.0 for identical images).
    pub ssim: f64,
    pub passed: bool,
}

/// Decode a PNG file on disk into `(width, height, rgba8_bytes)`.
pub fn decode_png_rgba(path: &Path) -> Result<(u32, u32, Vec<u8>), TestError> {
    let file = File::open(path)?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| TestError::Png(e.to_string()))?;

    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| TestError::Png("unable to determine PNG output buffer size".to_owned()))?;
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| TestError::Png(e.to_string()))?;
    let raw = &buf[..info.buffer_size()];

    let pixel_count = (info.width as usize) * (info.height as usize);
    let mut rgba = Vec::with_capacity(pixel_count * 4);

    match info.color_type {
        png::ColorType::Rgba => {
            rgba.extend_from_slice(raw);
        }
        png::ColorType::Rgb => {
            for px in raw.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in raw.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in raw {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        other => {
            return Err(TestError::Png(format!(
                "unsupported PNG color type: {other:?}"
            )));
        }
    }

    Ok((info.width, info.height, rgba))
}

/// Compare two PNG files on disk using MAE, RMSE, PSNR, max channel diff, and luminance SSIM.
pub fn compare_png_files(
    expected_path: &Path,
    actual_path: &Path,
    options: &GoldenDiffOptions,
) -> Result<GoldenDiffReport, TestError> {
    let (exp_w, exp_h, exp_rgba) = decode_png_rgba(expected_path)?;
    let (act_w, act_h, act_rgba) = decode_png_rgba(actual_path)?;

    if exp_w != act_w || exp_h != act_h {
        return Err(TestError::ImageDimensionMismatch {
            exp_w,
            exp_h,
            act_w,
            act_h,
        });
    }

    compare_rgba_images(exp_w, exp_h, &exp_rgba, &act_rgba, options)
}

/// Compare two RGBA8 buffers of identical dimensions.
pub fn compare_rgba_images(
    width: u32,
    height: u32,
    expected: &[u8],
    actual: &[u8],
    options: &GoldenDiffOptions,
) -> Result<GoldenDiffReport, TestError> {
    let expected_len = (width as usize) * (height as usize) * 4;
    if expected.len() != expected_len {
        return Err(TestError::InvalidRgbaLength {
            expected: expected_len,
            actual: expected.len(),
        });
    }
    if actual.len() != expected_len {
        return Err(TestError::InvalidRgbaLength {
            expected: expected_len,
            actual: actual.len(),
        });
    }

    let mut abs_sum = 0.0_f64;
    let mut sq_sum = 0.0_f64;
    let mut max_diff = 0u8;
    let mut diff_rgba = options
        .diff_out_path
        .as_ref()
        .map(|_| vec![0u8; expected_len]);

    for i in 0..expected_len {
        let d = expected[i].abs_diff(actual[i]);
        if d > max_diff {
            max_diff = d;
        }
        let df = f64::from(d);
        abs_sum += df;
        sq_sum += df * df;
    }

    if let Some(ref mut out_buf) = diff_rgba {
        for px in 0..(width as usize * height as usize) {
            let base = px * 4;
            let dr = expected[base].abs_diff(actual[base]);
            let dg = expected[base + 1].abs_diff(actual[base + 1]);
            let db = expected[base + 2].abs_diff(actual[base + 2]);
            let mag = dr.max(dg).max(db);
            if mag == 0 {
                // Dim grayscale reference pixel
                let luma = (u16::from(actual[base])
                    + u16::from(actual[base + 1])
                    + u16::from(actual[base + 2]))
                    / 9;
                let g = luma as u8;
                out_buf[base..base + 4].copy_from_slice(&[g, g, g, 255]);
            } else {
                let amp = mag.saturating_mul(4).max(80);
                out_buf[base..base + 4].copy_from_slice(&[amp, 24, 48, 255]);
            }
        }
    }

    let n = expected_len.max(1) as f64;
    let mae = abs_sum / n;
    let mse = sq_sum / n;
    let rmse = mse.sqrt();
    let psnr_db = if mse == 0.0 {
        None
    } else {
        Some(20.0 * (255.0_f64 / rmse).log10())
    };
    let ssim = compute_luminance_ssim(width, height, expected, actual);

    if let (Some(path), Some(buf)) = (&options.diff_out_path, &diff_rgba) {
        write_rgba_png(path, width, height, buf)?;
    }

    let passed = mae <= options.max_mae && ssim >= options.min_ssim;

    Ok(GoldenDiffReport {
        width,
        height,
        mae,
        mae_normalized: mae / 255.0,
        rmse,
        psnr_db,
        max_channel_diff: max_diff,
        ssim,
        passed,
    })
}

fn compute_luminance_ssim(width: u32, height: u32, a: &[u8], b: &[u8]) -> f64 {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        return 1.0;
    }

    let to_luma = |buf: &[u8]| -> Vec<f64> {
        let mut out = Vec::with_capacity(w * h);
        for px in buf.as_chunks::<4>().0 {
            let y = 0.299 * f64::from(px[0]) + 0.587 * f64::from(px[1]) + 0.114 * f64::from(px[2]);
            out.push(y);
        }
        out
    };

    let la = to_luma(a);
    let lb = to_luma(b);

    let c1 = (0.01_f64 * 255.0).powi(2);
    let c2 = (0.03_f64 * 255.0).powi(2);

    let block = 8usize;
    let mut ssim_sum = 0.0_f64;
    let mut block_count = 0usize;

    let mut by = 0usize;
    while by < h {
        let y_end = (by + block).min(h);
        let mut bx = 0usize;
        while bx < w {
            let x_end = (bx + block).min(w);
            let mut count = 0.0_f64;
            let mut mean_a = 0.0_f64;
            let mut mean_b = 0.0_f64;

            for y in by..y_end {
                for x in bx..x_end {
                    let idx = y * w + x;
                    mean_a += la[idx];
                    mean_b += lb[idx];
                    count += 1.0;
                }
            }
            mean_a /= count;
            mean_b /= count;

            let mut var_a = 0.0_f64;
            let mut var_b = 0.0_f64;
            let mut cov = 0.0_f64;

            for y in by..y_end {
                for x in bx..x_end {
                    let idx = y * w + x;
                    let da = la[idx] - mean_a;
                    let db = lb[idx] - mean_b;
                    var_a += da * da;
                    var_b += db * db;
                    cov += da * db;
                }
            }
            var_a /= count;
            var_b /= count;
            cov /= count;

            let num = (2.0 * mean_a * mean_b + c1) * (2.0 * cov + c2);
            let den = (mean_a * mean_a + mean_b * mean_b + c1) * (var_a + var_b + c2);
            ssim_sum += if den > 0.0 { num / den } else { 1.0 };
            block_count += 1;

            bx += block;
        }
        by += block;
    }

    if block_count == 0 {
        1.0
    } else {
        (ssim_sum / block_count as f64).clamp(-1.0, 1.0)
    }
}

fn write_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), TestError> {
    let file = File::create(path)?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| TestError::Png(e.to_string()))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| TestError::Png(e.to_string()))?;
    Ok(())
}
