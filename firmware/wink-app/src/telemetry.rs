//! What the phone shows about both modules, and what the slave tells the master.

use std::fmt::Write;

use wink_core::awake::AwakeTimer;
use wink_core::config::{SENSE_POLARITY, TIMER_WAKE_WINDOW_MS, TIMING};
use wink_core::Millis;

use crate::{millis, sleep};

/// Unknown rail voltage in `Message::Info`.
const NO_RAIL: u8 = 255;

/// Rail voltage in 0.1 V for `Message::Info`.
pub fn rail_dv(rail_mv: Option<u32>) -> u8 {
    rail_mv.map_or(NO_RAIL, |mv| ((mv + 50) / 100).min(NO_RAIL as u32 - 1) as u8)
}

/// `12.6`, or `?`.
pub fn volts(dv: u8) -> String {
    if dv == NO_RAIL {
        "?".into()
    } else {
        format!("{}.{}", dv / 10, dv % 10)
    }
}

/// This firmware's version as numbers.
pub fn version() -> [u8; 3] {
    [env!("CARGO_PKG_VERSION_MAJOR"), env!("CARGO_PKG_VERSION_MINOR"), env!("CARGO_PKG_VERSION_PATCH")]
        .map(|s| s.parse().unwrap_or(0))
}

/// `rh: 12.5 0.3.0 97`: rail V, firmware version, answered pings in percent.
/// `?` = unknown; the slave's firmware before 0.3.0 sends neither of the first two.
pub fn rh_line(info: Option<(u8, [u8; 3])>, percent: Option<u8>) -> String {
    let mut s = String::from("rh: ");
    match info {
        Some((dv, [a, b, c])) => {
            let _ = write!(s, "{} {a}.{b}.{c}", volts(dv));
        }
        None => s.push_str("? ?"),
    }
    match percent {
        Some(p) => {
            let _ = write!(s, " {p}");
        }
        None => s.push_str(" ?"),
    }
    s
}

/// The awake window after this start. `pins` as from `Board::sense_pins`.
pub fn awake_timer((up, down): (bool, bool)) -> AwakeTimer {
    let t = AwakeTimer::new(millis(), TIMING.awake_window_ms);
    // Only one line live now: the switch changed during the sleep, so somebody
    // is there and gets the full window.
    let both_live = SENSE_POLARITY.is_live(up) && SENSE_POLARITY.is_live(down);
    if sleep::woke_by_timer() && both_live {
        t.first_window(TIMER_WAKE_WINDOW_MS)
    } else {
        t
    }
}

/// Sends a line to the phone when it changed, but not all the time.
#[derive(Default)]
pub struct Throttled {
    last: String,
    at: Millis,
}

impl Throttled {
    const EVERY_MS: Millis = 3_000;

    /// Is it time to look at the value again?
    pub fn due(&self, now: Millis) -> bool {
        now.saturating_sub(self.at) >= Self::EVERY_MS
    }

    /// Returns the line if the phone should get it now.
    pub fn update(&mut self, now: Millis, line: String) -> Option<&str> {
        self.at = now;
        if line == self.last {
            return None;
        }
        self.last = line;
        Some(&self.last)
    }
}
