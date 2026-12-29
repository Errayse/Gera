//! Retained UI arena (`UiTree`), incremental mutations, hit testing, and AccessKit-inspired JSON snapshots.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::UiError;
use crate::layout::compute_layout;
use crate::schema::{Rect, UiNodeSpec, UiRole, UiStyle, UiTreeSpec};

/// Flat arena node stored in `UiTree`.
#[derive(Debug, Clone)]
pub struct RetainedNode {
    pub id: String,
    pub role: UiRole,
    pub text: Option<String>,
    pub style: UiStyle,
    pub interactive: bool,
    pub disabled: bool,
    pub visible: bool,
    pub progress: Option<f32>,
    pub tags: Vec<String>,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub intrinsic: [f32; 2],
    pub bounds: Rect,
}

/// AccessKit-inspired JSON representation of a laid-out UI node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiNodeSnapshot {
    pub id: String,
    pub role: UiRole,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub bounds: Rect,
    pub visible: bool,
    pub interactive: bool,
    pub disabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub children_ids: Vec<String>,
    pub tags: Vec<String>,
}

/// Complete deterministic JSON snapshot of a laid-out `UiTree` for AI agents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiSnapshot {
    pub viewport: [f32; 2],
    pub node_count: usize,
    pub visible_count: usize,
    pub interactive_count: usize,
    pub layout_hash: String,
    pub nodes: Vec<UiNodeSnapshot>,
}

/// Retained declarative UI tree with dirty-flag layout caching.
#[derive(Debug, Clone)]
pub struct UiTree {
    viewport: [f32; 2],
    nodes: Vec<RetainedNode>,
    by_id: BTreeMap<String, usize>,
    dirty: bool,
}

impl UiTree {
    /// Build a retained `UiTree` from a declarative `UiTreeSpec`.
    pub fn from_spec(spec: &UiTreeSpec) -> Result<Self, UiError> {
        if spec.viewport[0] <= 0.0 || spec.viewport[1] <= 0.0 {
            return Err(UiError::InvalidViewport(spec.viewport[0], spec.viewport[1]));
        }
        let mut nodes = Vec::new();
        let mut by_id = BTreeMap::new();
        Self::insert_node(&mut nodes, &mut by_id, &spec.root, None)?;
        let mut tree = Self {
            viewport: spec.viewport,
            nodes,
            by_id,
            dirty: true,
        };
        tree.layout_if_dirty();
        Ok(tree)
    }

    fn insert_node(
        nodes: &mut Vec<RetainedNode>,
        by_id: &mut BTreeMap<String, usize>,
        spec: &UiNodeSpec,
        parent: Option<usize>,
    ) -> Result<usize, UiError> {
        if by_id.contains_key(&spec.id) {
            return Err(UiError::DuplicateNodeId(spec.id.clone()));
        }
        let idx = nodes.len();
        by_id.insert(spec.id.clone(), idx);
        nodes.push(RetainedNode {
            id: spec.id.clone(),
            role: spec.role,
            text: spec.text.clone(),
            style: spec.style.clone(),
            interactive: spec.interactive,
            disabled: spec.disabled,
            visible: spec.visible,
            progress: spec.progress.map(|p| p.clamp(0.0, 1.0)),
            tags: spec.tags.clone(),
            parent,
            children: Vec::with_capacity(spec.children.len()),
            intrinsic: [0.0, 0.0],
            bounds: Rect::default(),
        });
        let mut child_indices = Vec::with_capacity(spec.children.len());
        for child in &spec.children {
            let c_idx = Self::insert_node(nodes, by_id, child, Some(idx))?;
            child_indices.push(c_idx);
        }
        nodes[idx].children = child_indices;
        Ok(idx)
    }

    pub fn viewport(&self) -> [f32; 2] {
        self.viewport
    }

    pub fn set_viewport(&mut self, width: f32, height: f32) -> Result<(), UiError> {
        if width <= 0.0 || height <= 0.0 {
            return Err(UiError::InvalidViewport(width, height));
        }
        if (self.viewport[0] - width).abs() > 1e-6 || (self.viewport[1] - height).abs() > 1e-6 {
            self.viewport = [width, height];
            self.dirty = true;
        }
        Ok(())
    }

    pub fn set_text(&mut self, id: &str, text: impl Into<String>) -> Result<(), UiError> {
        let idx = *self
            .by_id
            .get(id)
            .ok_or_else(|| UiError::NodeNotFound(id.to_owned()))?;
        self.nodes[idx].text = Some(text.into());
        self.dirty = true;
        Ok(())
    }

    pub fn set_visible(&mut self, id: &str, visible: bool) -> Result<(), UiError> {
        let idx = *self
            .by_id
            .get(id)
            .ok_or_else(|| UiError::NodeNotFound(id.to_owned()))?;
        if self.nodes[idx].visible != visible {
            self.nodes[idx].visible = visible;
            self.dirty = true;
        }
        Ok(())
    }

    pub fn set_progress(&mut self, id: &str, progress: f32) -> Result<(), UiError> {
        let idx = *self
            .by_id
            .get(id)
            .ok_or_else(|| UiError::NodeNotFound(id.to_owned()))?;
        self.nodes[idx].progress = Some(progress.clamp(0.0, 1.0));
        Ok(())
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn nodes(&self) -> &[RetainedNode] {
        &self.nodes
    }

    pub fn node_by_id(&self, id: &str) -> Option<&RetainedNode> {
        let idx = *self.by_id.get(id)?;
        self.nodes.get(idx)
    }

    /// Recompute layout only when the tree has been mutated.
    pub fn layout_if_dirty(&mut self) {
        if self.dirty {
            compute_layout(&mut self.nodes, self.viewport);
            self.dirty = false;
        }
    }

    /// Force a full layout recomputation (useful for benchmarking).
    pub fn force_layout(&mut self) {
        compute_layout(&mut self.nodes, self.viewport);
        self.dirty = false;
    }

    /// Topmost interactive (or visible) node containing point `(x, y)`.
    pub fn hit_test(&mut self, x: f32, y: f32) -> Option<&str> {
        self.layout_if_dirty();
        // Walk in reverse tree order so deeper/later nodes win, preferring higher z_index.
        let mut best: Option<(i32, usize)> = None;
        for (idx, n) in self.nodes.iter().enumerate() {
            if !n.visible || !n.interactive || n.disabled {
                continue;
            }
            if n.bounds.contains(x, y) {
                let candidate = (n.style.z_index, idx);
                if best.is_none_or(|b| candidate >= b) {
                    best = Some(candidate);
                }
            }
        }
        best.map(|(_, idx)| self.nodes[idx].id.as_str())
    }

    /// Produce a deterministic AccessKit-inspired JSON snapshot for AI agents.
    pub fn snapshot(&mut self) -> UiSnapshot {
        self.layout_if_dirty();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut visible_count = 0usize;
        let mut interactive_count = 0usize;
        let mut nodes_out = Vec::with_capacity(self.nodes.len());

        for n in &self.nodes {
            if n.visible {
                visible_count += 1;
            }
            if n.interactive && n.visible && !n.disabled {
                interactive_count += 1;
            }
            h = fnv1a_bytes(h, n.id.as_bytes());
            h = fnv1a_f32(h, n.bounds.x);
            h = fnv1a_f32(h, n.bounds.y);
            h = fnv1a_f32(h, n.bounds.width);
            h = fnv1a_f32(h, n.bounds.height);
            h = fnv1a_bytes(h, &[u8::from(n.visible), u8::from(n.interactive)]);
            if let Some(t) = &n.text {
                h = fnv1a_bytes(h, t.as_bytes());
            }

            nodes_out.push(UiNodeSnapshot {
                id: n.id.clone(),
                role: n.role,
                text: n.text.clone(),
                bounds: n.bounds,
                visible: n.visible,
                interactive: n.interactive,
                disabled: n.disabled,
                progress: n.progress,
                parent_id: n.parent.map(|p| self.nodes[p].id.clone()),
                children_ids: n
                    .children
                    .iter()
                    .map(|&c| self.nodes[c].id.clone())
                    .collect(),
                tags: n.tags.clone(),
            });
        }

        UiSnapshot {
            viewport: self.viewport,
            node_count: self.nodes.len(),
            visible_count,
            interactive_count,
            layout_hash: format!("{h:016x}"),
            nodes: nodes_out,
        }
    }
}

fn fnv1a_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

fn fnv1a_f32(h: u64, v: f32) -> u64 {
    let bits = if v == 0.0 { 0.0f32.to_bits() } else { v.to_bits() };
    fnv1a_bytes(h, &bits.to_le_bytes())
}
