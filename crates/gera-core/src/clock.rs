use serde::{Deserialize, Serialize};

/// Deterministic fixed-timestep simulation clock.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FixedClock {
    pub tick: u64,
    pub fixed_hz: u16,
    pub dt_secs: f32,
    pub elapsed_secs: f64,
}

impl FixedClock {
    pub fn new(fixed_hz: u16) -> Self {
        let hz = fixed_hz.max(1);
        let dt_secs = 1.0_f32 / f32::from(hz);
        Self {
            tick: 0,
            fixed_hz: hz,
            dt_secs,
            elapsed_secs: 0.0,
        }
    }

    pub fn advance_one_tick(&mut self) {
        self.tick = self.tick.saturating_add(1);
        self.elapsed_secs = (self.tick as f64) / f64::from(self.fixed_hz);
    }
}
