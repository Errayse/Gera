//! POD `UiQuad` draw-command list (for `gera-render`) and deterministic pure-Rust RGBA/PNG rasterizer with built-in 5x7 bitmap font.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use bytemuck::{Pod, Zeroable};

use crate::error::UiError;
use crate::schema::UiRole;
use crate::tree::UiTree;

/// GPU-ready 64-byte POD quad primitive for instanced UI rendering in `gera-render`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct UiQuad {
    /// `[x, y, width, height]` in screen pixels.
    pub rect: [f32; 4],
    /// Linear/sRGB RGBA fill color.
    pub color: [f32; 4],
    /// RGBA border color.
    pub border_color: [f32; 4],
    pub border_width: f32,
    pub z_index: i32,
    /// `0` = box/panel, `1` = progress fill.
    pub kind: u32,
    pub node_index: u32,
}

const _: () = assert!(std::mem::size_of::<UiQuad>() == 64);

/// Generate a deterministically z-sorted flat list of `UiQuad` draw commands.
pub fn build_quads(tree: &mut UiTree) -> Vec<UiQuad> {
    tree.layout_if_dirty();
    let mut order: Vec<(i32, usize)> = tree
        .nodes()
        .iter()
        .enumerate()
        .filter(|(_, n)| n.visible)
        .map(|(i, n)| (n.style.z_index, i))
        .collect();
    order.sort_by_key(|&(z, i)| (z, i));

    let mut quads = Vec::with_capacity(order.len() * 2);
    for (z, idx) in order {
        let n = &tree.nodes()[idx];
        let b = n.bounds;
        if b.width <= 0.0 || b.height <= 0.0 {
            continue;
        }
        if n.style.background.is_some() || n.style.border_width > 0.0 {
            quads.push(UiQuad {
                rect: [b.x, b.y, b.width, b.height],
                color: n.style.background.unwrap_or([0.0, 0.0, 0.0, 0.0]),
                border_color: n.style.border_color.unwrap_or([0.0, 0.0, 0.0, 0.0]),
                border_width: n.style.border_width,
                z_index: z,
                kind: 0,
                node_index: idx as u32,
            });
        }
        if n.role == UiRole::ProgressBar {
            let p = n.progress.unwrap_or(0.0).clamp(0.0, 1.0);
            let bw = n.style.border_width.max(0.0);
            let fill_w = ((b.width - bw * 2.0).max(0.0)) * p;
            let fill_h = (b.height - bw * 2.0).max(0.0);
            if fill_w > 0.0 && fill_h > 0.0 {
                quads.push(UiQuad {
                    rect: [b.x + bw, b.y + bw, fill_w, fill_h],
                    color: n.style.accent_color.unwrap_or([0.18, 0.78, 0.52, 1.0]),
                    border_color: [0.0; 4],
                    border_width: 0.0,
                    z_index: z,
                    kind: 1,
                    node_index: idx as u32,
                });
            }
        }
    }
    quads
}

fn to_u8(c: f32) -> u8 {
    (c.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn blend_pixel(buf: &mut [u8], width: usize, height: usize, x: i32, y: i32, rgba: [f32; 4]) {
    if x < 0 || y < 0 || (x as usize) >= width || (y as usize) >= height || rgba[3] <= 0.0 {
        return;
    }
    let off = ((y as usize) * width + (x as usize)) * 4;
    let a = rgba[3].clamp(0.0, 1.0);
    let inv = 1.0 - a;
    let dst_r = f32::from(buf[off]) / 255.0;
    let dst_g = f32::from(buf[off + 1]) / 255.0;
    let dst_b = f32::from(buf[off + 2]) / 255.0;
    let dst_a = f32::from(buf[off + 3]) / 255.0;
    buf[off] = to_u8(rgba[0] * a + dst_r * inv);
    buf[off + 1] = to_u8(rgba[1] * a + dst_g * inv);
    buf[off + 2] = to_u8(rgba[2] * a + dst_b * inv);
    buf[off + 3] = to_u8((a + dst_a * inv).clamp(0.0, 1.0));
}

fn fill_rect(buf: &mut [u8], w: usize, h: usize, rect: [f32; 4], rgba: [f32; 4]) {
    if rgba[3] <= 0.0 {
        return;
    }
    let x0 = (rect[0].floor() as i32).max(0);
    let y0 = (rect[1].floor() as i32).max(0);
    let x1 = ((rect[0] + rect[2]).ceil() as i32).min(w as i32);
    let y1 = ((rect[1] + rect[3]).ceil() as i32).min(h as i32);
    for y in y0..y1 {
        for x in x0..x1 {
            blend_pixel(buf, w, h, x, y, rgba);
        }
    }
}

fn stroke_border(buf: &mut [u8], w: usize, h: usize, rect: [f32; 4], bw: f32, rgba: [f32; 4]) {
    if bw <= 0.0 || rgba[3] <= 0.0 {
        return;
    }
    fill_rect(buf, w, h, [rect[0], rect[1], rect[2], bw], rgba);
    fill_rect(buf, w, h, [rect[0], rect[1] + rect[3] - bw, rect[2], bw], rgba);
    fill_rect(buf, w, h, [rect[0], rect[1], bw, rect[3]], rgba);
    fill_rect(buf, w, h, [rect[0] + rect[2] - bw, rect[1], bw, rect[3]], rgba);
}

/// Compact 5x7 uppercase ASCII bitmap font (each row is 5 LSB bits).
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x0E, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x01, 0x0E],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        '%' => [0x19, 0x1A, 0x02, 0x04, 0x08, 0x0B, 0x13],
        _ => [0x00; 7],
    }
}

fn draw_text(
    buf: &mut [u8],
    size: [usize; 2],
    pos: [f32; 2],
    text: &str,
    font_size: f32,
    color: [f32; 4],
) {
    let [w, h] = size;
    let scale = (font_size / 7.0).round().max(1.0) as i32;
    let mut cx = pos[0].round() as i32;
    let cy = pos[1].round() as i32;
    for ch in text.chars() {
        let rows = glyph_5x7(ch);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if ((bits >> (4 - rx)) & 1) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            blend_pixel(
                                buf,
                                w,
                                h,
                                cx + rx * scale + sx,
                                cy + (ry as i32) * scale + sy,
                                color,
                            );
                        }
                    }
                }
            }
        }
        cx += 6 * scale;
    }
}

/// Deterministically rasterize `tree` into an RGBA8 buffer of size `viewport`.
pub fn rasterize_rgba(tree: &mut UiTree) -> (u32, u32, Vec<u8>) {
    let quads = build_quads(tree);
    let vp = tree.viewport();
    let w = (vp[0].round() as u32).max(1);
    let h = (vp[1].round() as u32).max(1);
    let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];

    for q in &quads {
        fill_rect(&mut buf, w as usize, h as usize, q.rect, q.color);
        stroke_border(
            &mut buf,
            w as usize,
            h as usize,
            q.rect,
            q.border_width,
            q.border_color,
        );
    }

    // Draw node text labels on top in tree order.
    for n in tree.nodes() {
        if !n.visible {
            continue;
        }
        if let Some(ref text) = n.text {
            let tx = n.bounds.x + n.style.padding.left;
            let ty = n.bounds.y + n.style.padding.top;
            draw_text(
                &mut buf,
                [w as usize, h as usize],
                [tx, ty],
                text,
                n.style.font_size,
                n.style.text_color,
            );
        }
    }

    (w, h, buf)
}

/// Rasterize `tree` and write a deterministic RGBA8 PNG to `path`.
pub fn write_ui_png(tree: &mut UiTree, path: impl AsRef<Path>) -> Result<(u32, u32), UiError> {
    let (w, h, rgba) = rasterize_rgba(tree);
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder
        .write_header()
        .map_err(|e| UiError::Png(e.to_string()))?;
    png_writer
        .write_image_data(&rgba)
        .map_err(|e| UiError::Png(e.to_string()))?;
    Ok((w, h))
}
