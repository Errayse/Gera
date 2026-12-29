use gera_assets::fnv1a64;
use gera_math::Vec2;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::{CrowdAgentInit, CrowdConfig};
use crate::grid::{NavMesh, canonical_f32_bits};

/// ORCA half-plane constraint: admissible velocities `v` satisfy `det(dir, v - point) >= 0`.
#[derive(Debug, Clone, Copy)]
struct OrcaLine {
    point: Vec2,
    dir: Vec2,
}

/// Deterministic SoA ORCA / RVO2-style crowd simulation on a fixed tick.
#[derive(Debug, Clone)]
pub struct CrowdSim {
    pub config: CrowdConfig,
    pub pos_x: Vec<f32>,
    pub pos_z: Vec<f32>,
    pub vel_x: Vec<f32>,
    pub vel_z: Vec<f32>,
    pub goal_x: Vec<f32>,
    pub goal_z: Vec<f32>,
    pub radius: Vec<f32>,
    pub max_speed: Vec<f32>,
    /// Reusable scratch buffers to avoid per-tick heap allocations.
    next_vx: Vec<f32>,
    next_vz: Vec<f32>,
    orca_lines: Vec<OrcaLine>,
    tick: u64,
}

/// Compact deterministic telemetry for a crowd simulation snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CrowdStepReport {
    pub agent_count: usize,
    pub tick: u64,
    pub collisions: usize,
    pub min_clearance: f32,
    pub mean_goal_distance: f32,
    pub crowd_hash: String,
}

impl CrowdSim {
    /// Create a new empty crowd simulation.
    pub fn new(config: CrowdConfig) -> Self {
        Self {
            config,
            pos_x: Vec::new(),
            pos_z: Vec::new(),
            vel_x: Vec::new(),
            vel_z: Vec::new(),
            goal_x: Vec::new(),
            goal_z: Vec::new(),
            radius: Vec::new(),
            max_speed: Vec::new(),
            next_vx: Vec::new(),
            next_vz: Vec::new(),
            orca_lines: Vec::new(),
            tick: 0,
        }
    }

    /// Create a crowd simulation populated from declarative agent descriptors.
    pub fn from_agents(config: CrowdConfig, agents: &[CrowdAgentInit]) -> Self {
        let mut sim = Self::new(config);
        for a in agents {
            sim.add_agent(a.position, a.goal, a.radius, a.max_speed);
        }
        sim
    }

    /// Add one agent and return its deterministic index.
    pub fn add_agent(
        &mut self,
        position: [f32; 2],
        goal: [f32; 2],
        radius: f32,
        max_speed: f32,
    ) -> usize {
        let id = self.pos_x.len();
        self.pos_x.push(position[0]);
        self.pos_z.push(position[1]);
        self.vel_x.push(0.0);
        self.vel_z.push(0.0);
        self.goal_x.push(goal[0]);
        self.goal_z.push(goal[1]);
        self.radius.push(radius.max(0.05));
        self.max_speed.push(max_speed.max(0.0));
        self.next_vx.push(0.0);
        self.next_vz.push(0.0);
        id
    }

    pub fn agent_count(&self) -> usize {
        self.pos_x.len()
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Advance all agents by one fixed tick using synchronous ORCA local avoidance.
    ///
    /// Pass `Some(nav)` to softly keep agents inside walkable cells.
    pub fn step(&mut self, nav: Option<&NavMesh>) {
        let n = self.pos_x.len();
        if n == 0 {
            self.tick += 1;
            return;
        }
        let dt = self.config.dt.max(1e-4);
        let inv_tau = 1.0 / self.config.time_horizon.max(dt);
        let inv_dt = 1.0 / dt;
        let neighbor_dist_sq = self.config.neighbor_dist * self.config.neighbor_dist;

        // Pass 1: compute new velocities synchronously from frozen state (order-independent).
        for i in 0..n {
            let pi = Vec2::new(self.pos_x[i], self.pos_z[i]);
            let vi = Vec2::new(self.vel_x[i], self.vel_z[i]);
            let gi = Vec2::new(self.goal_x[i], self.goal_z[i]);
            let ri = self.radius[i];
            let max_spd = self.max_speed[i];

            let to_goal = gi - pi;
            let dist_goal = to_goal.length();
            let pref_vel = if dist_goal > 1e-3 {
                let speed = (dist_goal * inv_dt).min(max_spd);
                let dir_goal = to_goal / dist_goal;
                // Deterministic tiny right-hand bias breaks exact antipodal symmetry without randomness.
                let perp = Vec2::new(-dir_goal.y, dir_goal.x);
                let biased = (dir_goal + perp * 0.015).normalize_or_zero();
                biased * speed
            } else {
                Vec2::ZERO
            };

            self.orca_lines.clear();

            for j in 0..n {
                if i == j {
                    continue;
                }
                let pj = Vec2::new(self.pos_x[j], self.pos_z[j]);
                let rel_pos = pj - pi;
                let dist_sq = rel_pos.length_squared();
                if dist_sq > neighbor_dist_sq {
                    continue;
                }
                let vj = Vec2::new(self.vel_x[j], self.vel_z[j]);
                let rel_vel = vi - vj;
                let combined_r = ri + self.radius[j];
                let combined_r_sq = combined_r * combined_r;

                let (u, dir) = if dist_sq > combined_r_sq {
                    // No collision yet: project onto cutoff circle or velocity obstacle legs.
                    let w = rel_vel - rel_pos * inv_tau;
                    let w_len_sq = w.length_squared();
                    let dot_prod = w.dot(rel_pos);
                    if dot_prod < 0.0 && dot_prod * dot_prod > combined_r_sq * w_len_sq {
                        // Project on cutoff circle.
                        let w_len = w_len_sq.sqrt().max(1e-6);
                        let unit_w = w / w_len;
                        let dir = Vec2::new(unit_w.y, -unit_w.x);
                        let u = unit_w * (combined_r * inv_tau - w_len);
                        (u, dir)
                    } else {
                        // Project on left or right leg of the velocity obstacle cone.
                        let leg = (dist_sq - combined_r_sq).max(0.0).sqrt();
                        let dir = if det(rel_pos, w) > 0.0 {
                            Vec2::new(
                                rel_pos.x * leg - rel_pos.y * combined_r,
                                rel_pos.x * combined_r + rel_pos.y * leg,
                            ) / dist_sq
                        } else {
                            -Vec2::new(
                                rel_pos.x * leg + rel_pos.y * combined_r,
                                -rel_pos.x * combined_r + rel_pos.y * leg,
                            ) / dist_sq
                        };
                        let dot2 = rel_vel.dot(dir);
                        let u = dir * dot2 - rel_vel;
                        (u, dir)
                    }
                } else {
                    // Overlapping: resolve penetration over one timestep `dt`.
                    let w = rel_vel - rel_pos * inv_dt;
                    let w_len = w.length();
                    let unit_w = if w_len > 1e-6 {
                        w / w_len
                    } else {
                        // Deterministic tie-break direction for exact co-located agents.
                        let sign = if i < j { 1.0 } else { -1.0 };
                        Vec2::new(sign, 0.0)
                    };
                    let dir = Vec2::new(unit_w.y, -unit_w.x);
                    let u = unit_w * (combined_r * inv_dt - w_len);
                    (u, dir)
                };

                self.orca_lines.push(OrcaLine {
                    point: vi + u * 0.5,
                    dir,
                });
            }

            let new_vel = solve_orca_lp(&self.orca_lines, max_spd, pref_vel);
            self.next_vx[i] = new_vel.x;
            self.next_vz[i] = new_vel.y;
        }

        // Pass 2: integrate positions synchronously.
        for i in 0..n {
            let vx = self.next_vx[i];
            let vz = self.next_vz[i];
            let cand_x = self.pos_x[i] + vx * dt;
            let cand_z = self.pos_z[i] + vz * dt;

            let accept = match nav {
                Some(grid) => {
                    let (gx, gz) = grid.world_to_cell(gera_math::Vec3::new(cand_x, 0.0, cand_z));
                    grid.is_walkable(gx, gz)
                }
                None => true,
            };

            if accept {
                self.pos_x[i] = cand_x;
                self.pos_z[i] = cand_z;
                self.vel_x[i] = vx;
                self.vel_z[i] = vz;
            } else {
                // Halt gently at unwalkable boundary to prevent clipping into obstacles.
                self.vel_x[i] = 0.0;
                self.vel_z[i] = 0.0;
            }
        }
        self.tick += 1;
    }

    /// Compute deterministic FNV-1a 64-bit hash of all agent positions and velocities.
    pub fn crowd_hash(&self) -> String {
        let mut bytes = Vec::with_capacity(16 + self.pos_x.len() * 16);
        bytes.extend_from_slice(&self.tick.to_le_bytes());
        bytes.extend_from_slice(&(self.pos_x.len() as u64).to_le_bytes());
        for i in 0..self.pos_x.len() {
            bytes.extend_from_slice(&canonical_f32_bits(self.pos_x[i]).to_le_bytes());
            bytes.extend_from_slice(&canonical_f32_bits(self.pos_z[i]).to_le_bytes());
            bytes.extend_from_slice(&canonical_f32_bits(self.vel_x[i]).to_le_bytes());
            bytes.extend_from_slice(&canonical_f32_bits(self.vel_z[i]).to_le_bytes());
        }
        format!("{:016x}", fnv1a64(&bytes))
    }

    /// Produce a deterministic summary report of current agent separation and goal progress.
    pub fn report(&self) -> CrowdStepReport {
        let n = self.pos_x.len();
        let mut collisions = 0usize;
        let mut min_clearance = f32::INFINITY;
        for i in 0..n {
            for j in (i + 1)..n {
                let dx = self.pos_x[j] - self.pos_x[i];
                let dz = self.pos_z[j] - self.pos_z[i];
                let dist = (dx * dx + dz * dz).sqrt();
                let clearance = dist - (self.radius[i] + self.radius[j]);
                if clearance < -1e-3 {
                    collisions += 1;
                }
                if clearance < min_clearance {
                    min_clearance = clearance;
                }
            }
        }
        if !min_clearance.is_finite() {
            min_clearance = 0.0;
        }
        let mut goal_sum = 0.0_f32;
        for i in 0..n {
            let dx = self.goal_x[i] - self.pos_x[i];
            let dz = self.goal_z[i] - self.pos_z[i];
            goal_sum += (dx * dx + dz * dz).sqrt();
        }
        let mean_goal_distance = if n > 0 { goal_sum / (n as f32) } else { 0.0 };
        CrowdStepReport {
            agent_count: n,
            tick: self.tick,
            collisions,
            min_clearance,
            mean_goal_distance,
            crowd_hash: self.crowd_hash(),
        }
    }
}

#[inline]
fn det(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

/// 1D linear program along `lines[line_no]` bounded by speed disc `radius` and previous lines.
fn linear_program_1(
    lines: &[OrcaLine],
    line_no: usize,
    radius: f32,
    opt_vel: Vec2,
    direction_opt: bool,
) -> Option<Vec2> {
    let line = lines[line_no];
    let dot_prod = line.point.dot(line.dir);
    let discriminant = dot_prod * dot_prod + radius * radius - line.point.length_squared();
    if discriminant < 0.0 {
        return None;
    }
    let sqrt_disc = discriminant.sqrt();
    let mut t_left = -dot_prod - sqrt_disc;
    let mut t_right = -dot_prod + sqrt_disc;

    for other in &lines[..line_no] {
        let denom = det(line.dir, other.dir);
        let numer = det(other.dir, line.point - other.point);
        if denom.abs() <= 1e-6 {
            if numer < 0.0 {
                return None;
            }
            continue;
        }
        let t = numer / denom;
        if denom >= 0.0 {
            t_right = t_right.min(t);
        } else {
            t_left = t_left.max(t);
        }
        if t_left > t_right {
            return None;
        }
    }

    let t = if direction_opt {
        if opt_vel.dot(line.dir) > 0.0 {
            t_right
        } else {
            t_left
        }
    } else {
        line.dir.dot(opt_vel - line.point).clamp(t_left, t_right)
    };
    Some(line.point + line.dir * t)
}

/// 2D ORCA linear program with infeasible fallback (van den Berg et al., 2011).
fn solve_orca_lp(lines: &[OrcaLine], radius: f32, pref_vel: Vec2) -> Vec2 {
    let mut result = if pref_vel.length_squared() > radius * radius {
        pref_vel.normalize_or_zero() * radius
    } else {
        pref_vel
    };

    let mut fail_line = lines.len();
    for (i, line) in lines.iter().enumerate() {
        if det(line.dir, line.point - result) > 0.0 {
            let temp = result;
            match linear_program_1(lines, i, radius, pref_vel, false) {
                Some(v) => result = v,
                None => {
                    result = temp;
                    fail_line = i;
                    break;
                }
            }
        }
    }

    if fail_line < lines.len() {
        // Fallback: minimize maximum constraint violation when constraints are infeasible.
        let mut distance = 0.0_f32;
        for i in fail_line..lines.len() {
            if det(lines[i].dir, lines[i].point - result) > distance {
                let mut proj_lines: Vec<OrcaLine> = Vec::with_capacity(i);
                for j in 0..i {
                    let denom = det(lines[i].dir, lines[j].dir);
                    let point = if denom.abs() <= 1e-6 {
                        if lines[i].dir.dot(lines[j].dir) > 0.0 {
                            continue;
                        }
                        0.5 * (lines[i].point + lines[j].point)
                    } else {
                        lines[i].point
                            + lines[i].dir * (det(lines[j].dir, lines[i].point - lines[j].point) / denom)
                    };
                    let dir = (lines[j].dir - lines[i].dir).normalize_or_zero();
                    proj_lines.push(OrcaLine { point, dir });
                }
                let opt_dir = Vec2::new(-lines[i].dir.y, lines[i].dir.x);
                let mut temp_res = result;
                for (k, pl) in proj_lines.iter().enumerate() {
                    if det(pl.dir, pl.point - temp_res) > 0.0
                        && let Some(v) = linear_program_1(&proj_lines, k, radius, opt_dir, true)
                    {
                        temp_res = v;
                    }
                }
                result = temp_res;
                distance = det(lines[i].dir, lines[i].point - result);
            }
        }
    }

    result
}
