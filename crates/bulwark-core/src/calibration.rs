//! A guided calibration, paced like the one in Nexus: start, move everything through its full range until the
//! controller reports each part as passed, then store. Feed it every stream report; it never blocks.

use crate::controller::Controller;
use crate::protocol::{StreamState, CALIBRATE_MOTION, CALIBRATION_PARTS};
use crate::transport::Result;
use std::time::{Duration, Instant};

/// Sticks and triggers: time to pass before the calibration is cancelled.
pub const TIMEOUT: Duration = Duration::from_secs(60);
/// Nexus ends the motion calibration after this time; the controller has to lie still meanwhile.
pub const MOTION_TIME: Duration = Duration::from_millis(4200);
/// Pause between the last part passing and storing, as in Nexus.
const SETTLE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    /// Stored on the controller.
    Stored,
    /// Not everything passed in time; the old calibration stays.
    TimedOut,
}

pub struct Calibration {
    mask: u8,
    started: Instant,
    passed: u8,
    complete: Option<Instant>,
}

impl Calibration {
    /// `mask`: protocol::CALIBRATE_*
    pub fn start(ctl: &mut Controller, mask: u8) -> Result<Self> {
        ctl.calibrate_start(mask)?;
        Ok(Calibration { mask, started: Instant::now(), passed: 0, complete: None })
    }

    /// The parts being calibrated and whether each has passed.
    pub fn parts(&self) -> impl Iterator<Item = (&'static str, bool)> + '_ {
        CALIBRATION_PARTS.iter().filter(|(b, _)| self.mask & b != 0).map(|(b, n)| (*n, self.passed & b != 0))
    }

    pub fn step(&mut self, ctl: &mut Controller, s: &StreamState) -> Result<State> {
        self.passed |= s.calibration_passed & self.mask;
        let now = Instant::now();
        let done = if self.mask == CALIBRATE_MOTION {
            now >= self.started + MOTION_TIME
        } else {
            if self.passed == self.mask && self.complete.is_none() {
                self.complete = Some(now);
            }
            self.complete.is_some_and(|t| now >= t + SETTLE)
        };
        if done {
            ctl.calibrate_finish()?;
            return Ok(State::Stored);
        }
        if now >= self.started + TIMEOUT {
            ctl.calibrate_cancel()?;
            return Ok(State::TimedOut);
        }
        Ok(State::Running)
    }

    pub fn cancel(self, ctl: &mut Controller) -> Result<()> {
        ctl.calibrate_cancel()
    }
}
