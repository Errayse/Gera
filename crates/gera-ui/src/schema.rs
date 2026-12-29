//! Declarative UI tree specification (JSON/RON) with Draft 2020-12 JSON Schema via `schemars`.

use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};

fn default_schema_version() -> u32 {
    1
}

fn default_viewport() -> [f32; 2] {
    [1280.0, 720.0]
}

fn default_true() -> bool {
    true
}

fn default_text_color() -> [f32; 4] {
    [0.95, 0.96, 0.98, 1.0]
}

fn default_font_size() -> f32 {
    14.0
}

/// AccessKit-inspired semantic role of a UI node for AI-agent inspection and automation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UiRole {
    #[default]
    Container,
    Panel,
    Text,
    Button,
    ProgressBar,
    Badge,
    Divider,
    List,
}

/// Flex container main axis direction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlexDirection {
    Row,
    #[default]
    Column,
}

/// Cross-axis alignment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlignItems {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

/// Main-axis justification.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JustifyContent {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
}

/// Dimension sizing mode (Clay/Flexbox subset).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", content = "value", rename_all = "snake_case")]
pub enum SizeSpec {
    /// Fit intrinsic content size (text or children).
    #[default]
    Auto,
    /// Fixed size in logical pixels.
    Px(f32),
    /// Percentage of parent's inner dimension (`0.0..=100.0`).
    Percent(f32),
    /// Expand to fill remaining space along parent's main axis with given weight.
    Grow(f32),
}

/// Four-sided padding in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Edges {
    #[serde(default)]
    pub left: f32,
    #[serde(default)]
    pub right: f32,
    #[serde(default)]
    pub top: f32,
    #[serde(default)]
    pub bottom: f32,
}

impl Edges {
    pub const fn all(v: f32) -> Self {
        Self {
            left: v,
            right: v,
            top: v,
            bottom: v,
        }
    }

    pub const fn xy(x: f32, y: f32) -> Self {
        Self {
            left: x,
            right: x,
            top: y,
            bottom: y,
        }
    }

    pub fn horizontal(self) -> f32 {
        self.left + self.right
    }

    pub fn vertical(self) -> f32 {
        self.top + self.bottom
    }
}

/// Computed screen-space rectangle in logical pixels (top-left origin).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.width && py >= self.y && py <= self.y + self.height
    }
}

/// Declarative style for a UI node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UiStyle {
    #[serde(default)]
    pub direction: FlexDirection,
    #[serde(default)]
    pub width: SizeSpec,
    #[serde(default)]
    pub height: SizeSpec,
    #[serde(default)]
    pub min_width: Option<f32>,
    #[serde(default)]
    pub min_height: Option<f32>,
    #[serde(default)]
    pub max_width: Option<f32>,
    #[serde(default)]
    pub max_height: Option<f32>,
    #[serde(default)]
    pub padding: Edges,
    #[serde(default)]
    pub gap: f32,
    #[serde(default)]
    pub align_items: AlignItems,
    #[serde(default)]
    pub justify_content: JustifyContent,
    /// Linear/sRGB RGBA background color `[r, g, b, a]` in `0.0..=1.0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<[f32; 4]>,
    /// Optional fill color for `ProgressBar` (defaults to cyan/emerald if omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<[f32; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_color: Option<[f32; 4]>,
    #[serde(default)]
    pub border_width: f32,
    #[serde(default = "default_text_color")]
    pub text_color: [f32; 4],
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default)]
    pub z_index: i32,
}

impl Default for UiStyle {
    fn default() -> Self {
        Self {
            direction: FlexDirection::Column,
            width: SizeSpec::Auto,
            height: SizeSpec::Auto,
            min_width: None,
            min_height: None,
            max_width: None,
            max_height: None,
            padding: Edges::default(),
            gap: 0.0,
            align_items: AlignItems::Start,
            justify_content: JustifyContent::Start,
            background: None,
            accent_color: None,
            border_color: None,
            border_width: 0.0,
            text_color: default_text_color(),
            font_size: default_font_size(),
            z_index: 0,
        }
    }
}

/// Declarative UI node specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UiNodeSpec {
    pub id: String,
    #[serde(default)]
    pub role: UiRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub style: UiStyle,
    #[serde(default)]
    pub interactive: bool,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default = "default_true")]
    pub visible: bool,
    /// Progress value in `0.0..=1.0` when `role == UiRole::ProgressBar`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f32>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub children: Vec<UiNodeSpec>,
}

/// Root declarative UI document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UiTreeSpec {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_viewport")]
    pub viewport: [f32; 2],
    pub root: UiNodeSpec,
}

/// Export Draft 2020-12 JSON Schema for `UiTreeSpec`.
pub fn ui_json_schema() -> serde_json::Value {
    serde_json::to_value(schema_for!(UiTreeSpec)).unwrap_or(serde_json::Value::Null)
}

/// Deterministic sample HUD spec for demos, CLI `--demo`, and benchmarks.
pub fn demo_hud_spec() -> UiTreeSpec {
    UiTreeSpec {
        schema_version: 1,
        viewport: [640.0, 360.0],
        root: UiNodeSpec {
            id: "hud_root".to_owned(),
            role: UiRole::Container,
            text: None,
            style: UiStyle {
                direction: FlexDirection::Column,
                width: SizeSpec::Percent(100.0),
                height: SizeSpec::Percent(100.0),
                padding: Edges::all(16.0),
                gap: 12.0,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Stretch,
                background: Some([0.07, 0.09, 0.13, 1.0]),
                ..UiStyle::default()
            },
            interactive: false,
            disabled: false,
            visible: true,
            progress: None,
            tags: vec!["hud".to_owned()],
            children: vec![
                UiNodeSpec {
                    id: "top_bar".to_owned(),
                    role: UiRole::Panel,
                    text: None,
                    style: UiStyle {
                        direction: FlexDirection::Row,
                        width: SizeSpec::Percent(100.0),
                        height: SizeSpec::Px(56.0),
                        padding: Edges::xy(14.0, 10.0),
                        gap: 12.0,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        background: Some([0.12, 0.16, 0.23, 0.95]),
                        border_color: Some([0.28, 0.38, 0.55, 1.0]),
                        border_width: 2.0,
                        ..UiStyle::default()
                    },
                    interactive: false,
                    disabled: false,
                    visible: true,
                    progress: None,
                    tags: vec!["header".to_owned()],
                    children: vec![
                        UiNodeSpec {
                            id: "title_label".to_owned(),
                            role: UiRole::Text,
                            text: Some("GERA ENGINE HUD".to_owned()),
                            style: UiStyle {
                                font_size: 14.0,
                                text_color: [0.95, 0.98, 1.0, 1.0],
                                ..UiStyle::default()
                            },
                            interactive: false,
                            disabled: false,
                            visible: true,
                            progress: None,
                            tags: vec![],
                            children: vec![],
                        },
                        UiNodeSpec {
                            id: "fps_badge".to_owned(),
                            role: UiRole::Badge,
                            text: Some("60 HZ LOCKED".to_owned()),
                            style: UiStyle {
                                padding: Edges::xy(10.0, 6.0),
                                background: Some([0.12, 0.55, 0.38, 1.0]),
                                font_size: 12.0,
                                ..UiStyle::default()
                            },
                            interactive: false,
                            disabled: false,
                            visible: true,
                            progress: None,
                            tags: vec!["telemetry".to_owned()],
                            children: vec![],
                        },
                    ],
                },
                UiNodeSpec {
                    id: "bottom_bar".to_owned(),
                    role: UiRole::Panel,
                    text: None,
                    style: UiStyle {
                        direction: FlexDirection::Row,
                        width: SizeSpec::Percent(100.0),
                        height: SizeSpec::Px(72.0),
                        padding: Edges::xy(14.0, 12.0),
                        gap: 16.0,
                        align_items: AlignItems::Center,
                        background: Some([0.11, 0.14, 0.20, 0.95]),
                        border_color: Some([0.24, 0.32, 0.46, 1.0]),
                        border_width: 2.0,
                        ..UiStyle::default()
                    },
                    interactive: false,
                    disabled: false,
                    visible: true,
                    progress: None,
                    tags: vec!["footer".to_owned()],
                    children: vec![
                        UiNodeSpec {
                            id: "health_bar".to_owned(),
                            role: UiRole::ProgressBar,
                            text: Some("HP 78/100".to_owned()),
                            style: UiStyle {
                                width: SizeSpec::Grow(1.0),
                                height: SizeSpec::Px(28.0),
                                padding: Edges::xy(8.0, 4.0),
                                background: Some([0.20, 0.10, 0.12, 1.0]),
                                accent_color: Some([0.85, 0.24, 0.30, 1.0]),
                                border_color: Some([0.95, 0.45, 0.48, 1.0]),
                                border_width: 1.0,
                                ..UiStyle::default()
                            },
                            interactive: false,
                            disabled: false,
                            visible: true,
                            progress: Some(0.78),
                            tags: vec!["vitals".to_owned()],
                            children: vec![],
                        },
                        UiNodeSpec {
                            id: "action_btn".to_owned(),
                            role: UiRole::Button,
                            text: Some("PLAY ANIM".to_owned()),
                            style: UiStyle {
                                width: SizeSpec::Px(140.0),
                                height: SizeSpec::Px(36.0),
                                padding: Edges::xy(12.0, 8.0),
                                align_items: AlignItems::Center,
                                justify_content: JustifyContent::Center,
                                background: Some([0.22, 0.46, 0.86, 1.0]),
                                border_color: Some([0.55, 0.76, 1.0, 1.0]),
                                border_width: 2.0,
                                ..UiStyle::default()
                            },
                            interactive: true,
                            disabled: false,
                            visible: true,
                            progress: None,
                            tags: vec!["cta".to_owned()],
                            children: vec![],
                        },
                    ],
                },
            ],
        },
    }
}
