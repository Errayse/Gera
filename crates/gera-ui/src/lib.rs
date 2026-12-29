//! `gera-ui` — AI-native declarative retained UI for Gera.
//!
//! Features:
//! - Declarative JSON/RON UI tree specification (`UiTreeSpec`) with Draft 2020-12 JSON Schema (`schemars`),
//! - Zero-dependency deterministic 2-pass Clay/Flexbox-subset layout engine,
//! - Retained arena (`UiTree`) with incremental mutations, `hit_test`, and AccessKit-inspired `UiSnapshot`,
//! - GPU-ready 64-byte POD `UiQuad` draw list + deterministic pure-Rust RGBA/PNG rasterizer.

pub mod error;
pub mod layout;
pub mod render;
pub mod schema;
pub mod tree;

pub use error::UiError;
pub use layout::{compute_layout, measure_text};
pub use render::{UiQuad, build_quads, rasterize_rgba, write_ui_png};
pub use schema::{
    AlignItems, Edges, FlexDirection, JustifyContent, Rect, SizeSpec, UiNodeSpec, UiRole, UiStyle,
    UiTreeSpec, demo_hud_spec, ui_json_schema,
};
pub use tree::{RetainedNode, UiNodeSnapshot, UiSnapshot, UiTree};
