//! Deterministic 2-pass Clay/Flexbox-subset layout engine.

use crate::schema::{AlignItems, FlexDirection, JustifyContent, Rect, SizeSpec};
use crate::tree::RetainedNode;

/// Deterministic text measurement for the built-in 5x7 bitmap font scaled by `font_size`.
pub fn measure_text(text: &str, font_size: f32) -> (f32, f32) {
    if text.is_empty() {
        return (0.0, 0.0);
    }
    let scale = (font_size / 7.0).max(1.0);
    let char_advance = 6.0 * scale;
    let line_height = 8.0 * scale;
    let mut max_w = 0.0f32;
    let mut lines = 0usize;
    for line in text.lines() {
        lines += 1;
        let w = (line.chars().count() as f32) * char_advance;
        if w > max_w {
            max_w = w;
        }
    }
    (max_w, (lines.max(1) as f32) * line_height)
}

fn clamp_opt(v: f32, min_v: Option<f32>, max_v: Option<f32>) -> f32 {
    let mut out = v.max(0.0);
    if let Some(lo) = min_v {
        out = out.max(lo);
    }
    if let Some(hi) = max_v {
        out = out.min(hi);
    }
    out
}

/// Pass 1: bottom-up intrinsic sizing (computed in reverse arena order since parents precede children).
fn compute_intrinsic_sizes(nodes: &mut [RetainedNode]) {
    for i in (0..nodes.len()).rev() {
        if !nodes[i].visible {
            nodes[i].intrinsic = [0.0, 0.0];
            continue;
        }
        let style = nodes[i].style.clone();
        let (text_w, text_h) = nodes[i]
            .text
            .as_deref()
            .map_or((0.0, 0.0), |t| measure_text(t, style.font_size));

        let children = nodes[i].children.clone();
        let mut visible_children = 0usize;
        let mut sum_w = 0.0f32;
        let mut sum_h = 0.0f32;
        let mut max_w = 0.0f32;
        let mut max_h = 0.0f32;

        for &c_idx in &children {
            if !nodes[c_idx].visible {
                continue;
            }
            visible_children += 1;
            let [cw, ch] = nodes[c_idx].intrinsic;
            sum_w += cw;
            sum_h += ch;
            max_w = max_w.max(cw);
            max_h = max_h.max(ch);
        }

        let gaps = if visible_children > 1 {
            style.gap * ((visible_children - 1) as f32)
        } else {
            0.0
        };

        let (content_w, content_h) = match style.direction {
            FlexDirection::Row => ((sum_w + gaps).max(text_w), max_h.max(text_h)),
            FlexDirection::Column => (max_w.max(text_w), (sum_h + gaps).max(text_h)),
        };

        let raw_w = match style.width {
            SizeSpec::Px(px) => px,
            _ => content_w + style.padding.horizontal(),
        };
        let raw_h = match style.height {
            SizeSpec::Px(px) => px,
            _ => content_h + style.padding.vertical(),
        };

        nodes[i].intrinsic = [
            clamp_opt(raw_w, style.min_width, style.max_width),
            clamp_opt(raw_h, style.min_height, style.max_height),
        ];
    }
}

/// Pass 2: top-down Flex placement and remaining-space distribution.
fn place_subtree(nodes: &mut [RetainedNode], idx: usize, rect: Rect) {
    nodes[idx].bounds = rect;
    if !nodes[idx].visible {
        return;
    }

    let style = nodes[idx].style.clone();
    let children: Vec<usize> = nodes[idx]
        .children
        .iter()
        .copied()
        .filter(|&c| nodes[c].visible)
        .collect();

    if children.is_empty() {
        return;
    }

    let inner_x = rect.x + style.padding.left;
    let inner_y = rect.y + style.padding.top;
    let inner_w = (rect.width - style.padding.horizontal()).max(0.0);
    let inner_h = (rect.height - style.padding.vertical()).max(0.0);
    let is_row = style.direction == FlexDirection::Row;
    let main_avail = if is_row { inner_w } else { inner_h };
    let cross_avail = if is_row { inner_h } else { inner_w };
    let total_gaps = if children.len() > 1 {
        style.gap * ((children.len() - 1) as f32)
    } else {
        0.0
    };

    // Resolve non-grow main sizes and accumulate grow weights.
    let mut main_sizes = vec![0.0f32; children.len()];
    let mut grow_weights = vec![0.0f32; children.len()];
    let mut used_main = total_gaps;
    let mut total_grow = 0.0f32;

    for (k, &c_idx) in children.iter().enumerate() {
        let cs = &nodes[c_idx].style;
        let main_spec = if is_row { cs.width } else { cs.height };
        let intrinsic_main = if is_row {
            nodes[c_idx].intrinsic[0]
        } else {
            nodes[c_idx].intrinsic[1]
        };
        let (min_m, max_m) = if is_row {
            (cs.min_width, cs.max_width)
        } else {
            (cs.min_height, cs.max_height)
        };
        match main_spec {
            SizeSpec::Grow(w) => {
                let gw = w.max(0.0);
                grow_weights[k] = gw;
                total_grow += gw;
            }
            SizeSpec::Px(px) => {
                let s = clamp_opt(px, min_m, max_m);
                main_sizes[k] = s;
                used_main += s;
            }
            SizeSpec::Percent(pct) => {
                let s = clamp_opt(main_avail * (pct / 100.0), min_m, max_m);
                main_sizes[k] = s;
                used_main += s;
            }
            SizeSpec::Auto => {
                let s = clamp_opt(intrinsic_main, min_m, max_m);
                main_sizes[k] = s;
                used_main += s;
            }
        }
    }

    let remaining = (main_avail - used_main).max(0.0);
    if total_grow > 0.0 {
        for (k, &c_idx) in children.iter().enumerate() {
            if grow_weights[k] > 0.0 {
                let cs = &nodes[c_idx].style;
                let (min_m, max_m) = if is_row {
                    (cs.min_width, cs.max_width)
                } else {
                    (cs.min_height, cs.max_height)
                };
                main_sizes[k] = clamp_opt(remaining * (grow_weights[k] / total_grow), min_m, max_m);
            }
        }
    }

    let total_children_main: f32 = main_sizes.iter().sum::<f32>();
    let free_main = (main_avail - total_children_main - total_gaps).max(0.0);

    let (mut cursor_main, effective_gap) = match style.justify_content {
        JustifyContent::Start => (0.0, style.gap),
        JustifyContent::Center => (free_main * 0.5, style.gap),
        JustifyContent::End => (free_main, style.gap),
        JustifyContent::SpaceBetween => {
            if children.len() > 1 {
                (
                    0.0,
                    style.gap + free_main / ((children.len() - 1) as f32),
                )
            } else {
                (0.0, style.gap)
            }
        }
    };

    for (k, &c_idx) in children.iter().enumerate() {
        let cs = &nodes[c_idx].style;
        let cross_spec = if is_row { cs.height } else { cs.width };
        let intrinsic_cross = if is_row {
            nodes[c_idx].intrinsic[1]
        } else {
            nodes[c_idx].intrinsic[0]
        };
        let (min_c, max_c) = if is_row {
            (cs.min_height, cs.max_height)
        } else {
            (cs.min_width, cs.max_width)
        };
        let cross_size = match cross_spec {
            SizeSpec::Px(px) => clamp_opt(px, min_c, max_c),
            SizeSpec::Percent(pct) => clamp_opt(cross_avail * (pct / 100.0), min_c, max_c),
            SizeSpec::Grow(_) => clamp_opt(cross_avail, min_c, max_c),
            SizeSpec::Auto => {
                if style.align_items == AlignItems::Stretch {
                    clamp_opt(cross_avail, min_c, max_c)
                } else {
                    clamp_opt(intrinsic_cross, min_c, max_c)
                }
            }
        };

        let cross_offset = match style.align_items {
            AlignItems::Start | AlignItems::Stretch => 0.0,
            AlignItems::Center => ((cross_avail - cross_size) * 0.5).max(0.0),
            AlignItems::End => (cross_avail - cross_size).max(0.0),
        };

        let child_rect = if is_row {
            Rect {
                x: inner_x + cursor_main,
                y: inner_y + cross_offset,
                width: main_sizes[k],
                height: cross_size,
            }
        } else {
            Rect {
                x: inner_x + cross_offset,
                y: inner_y + cursor_main,
                width: cross_size,
                height: main_sizes[k],
            }
        };

        place_subtree(nodes, c_idx, child_rect);
        cursor_main += main_sizes[k] + effective_gap;
    }
}

/// Run the full 2-pass deterministic layout over `nodes` inside `viewport`.
pub fn compute_layout(nodes: &mut [RetainedNode], viewport: [f32; 2]) {
    if nodes.is_empty() {
        return;
    }
    compute_intrinsic_sizes(nodes);
    let root_style = &nodes[0].style;
    let rw = match root_style.width {
        SizeSpec::Px(px) => px,
        SizeSpec::Percent(p) => viewport[0] * (p / 100.0),
        SizeSpec::Grow(_) => viewport[0],
        SizeSpec::Auto => nodes[0].intrinsic[0].min(viewport[0]),
    };
    let rh = match root_style.height {
        SizeSpec::Px(px) => px,
        SizeSpec::Percent(p) => viewport[1] * (p / 100.0),
        SizeSpec::Grow(_) => viewport[1],
        SizeSpec::Auto => nodes[0].intrinsic[1].min(viewport[1]),
    };
    let root_rect = Rect {
        x: 0.0,
        y: 0.0,
        width: clamp_opt(rw, root_style.min_width, root_style.max_width),
        height: clamp_opt(rh, root_style.min_height, root_style.max_height),
    };
    place_subtree(nodes, 0, root_rect);
}
