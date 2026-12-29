use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::NavError;

/// Physical parameters of a navigating agent and the voxelized heightfield grid.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentConfig {
    /// Horizontal agent radius in meters (used for obstacle erosion).
    #[serde(default = "default_radius")]
    pub radius: f32,
    /// Vertical clearance required above walkable surfaces in meters.
    #[serde(default = "default_height")]
    pub height: f32,
    /// Maximum walkable slope angle in degrees from horizontal (0..90).
    #[serde(default = "default_max_slope_deg")]
    pub max_slope_deg: f32,
    /// Maximum vertical step height between adjacent walkable cells in meters.
    #[serde(default = "default_step_height")]
    pub step_height: f32,
    /// Horizontal cell size (XZ resolution) in meters.
    #[serde(default = "default_cell_size")]
    pub cell_size: f32,
}

fn default_radius() -> f32 {
    0.35
}
fn default_height() -> f32 {
    1.8
}
fn default_max_slope_deg() -> f32 {
    45.0
}
fn default_step_height() -> f32 {
    0.45
}
fn default_cell_size() -> f32 {
    0.25
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            radius: default_radius(),
            height: default_height(),
            max_slope_deg: default_max_slope_deg(),
            step_height: default_step_height(),
            cell_size: default_cell_size(),
        }
    }
}

impl AgentConfig {
    /// Validate that all numeric parameters are finite and in sensible ranges.
    pub fn validate(&self) -> Result<(), NavError> {
        if !self.radius.is_finite() || self.radius < 0.0 {
            return Err(NavError::InvalidConfig(
                "radius must be finite and >= 0".to_owned(),
            ));
        }
        if !self.height.is_finite() || self.height <= 0.0 {
            return Err(NavError::InvalidConfig(
                "height must be finite and > 0".to_owned(),
            ));
        }
        if !self.max_slope_deg.is_finite()
            || self.max_slope_deg <= 0.0
            || self.max_slope_deg >= 89.9
        {
            return Err(NavError::InvalidConfig(
                "max_slope_deg must be in (0, 89.9)".to_owned(),
            ));
        }
        if !self.step_height.is_finite() || self.step_height < 0.0 {
            return Err(NavError::InvalidConfig(
                "step_height must be finite and >= 0".to_owned(),
            ));
        }
        if !self.cell_size.is_finite() || self.cell_size <= 0.01 {
            return Err(NavError::InvalidConfig(
                "cell_size must be finite and > 0.01".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Declarative JSON request for a single deterministic path query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NavPathQuery {
    /// World-space start position `[x, y, z]`.
    pub start: [f32; 3],
    /// World-space goal position `[x, y, z]`.
    pub goal: [f32; 3],
    /// Apply funnel / line-of-sight string-pulling to remove grid stair-stepping.
    #[serde(default = "default_true")]
    pub smooth: bool,
}

fn default_true() -> bool {
    true
}

/// Declarative JSON descriptor for initializing an agent in the ORCA crowd simulation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CrowdAgentInit {
    pub position: [f32; 2],
    pub goal: [f32; 2],
    #[serde(default = "default_radius")]
    pub radius: f32,
    #[serde(default = "default_max_speed")]
    pub max_speed: f32,
}

fn default_max_speed() -> f32 {
    3.5
}

/// Declarative JSON configuration for the deterministic ORCA local avoidance simulation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CrowdConfig {
    /// Fixed simulation timestep in seconds.
    #[serde(default = "default_dt")]
    pub dt: f32,
    /// ORCA lookahead time horizon in seconds.
    #[serde(default = "default_time_horizon")]
    pub time_horizon: f32,
    /// Neighbor search radius in meters.
    #[serde(default = "default_neighbor_dist")]
    pub neighbor_dist: f32,
}

fn default_dt() -> f32 {
    1.0 / 60.0
}
fn default_time_horizon() -> f32 {
    2.0
}
fn default_neighbor_dist() -> f32 {
    6.0
}

impl Default for CrowdConfig {
    fn default() -> Self {
        Self {
            dt: default_dt(),
            time_horizon: default_time_horizon(),
            neighbor_dist: default_neighbor_dist(),
        }
    }
}
