//! Safety rules each module enforces on its own.
//!
//! - [`OnTimeLimiter`]: a relay is never on longer than `relay_max_on_ms` in
//!   one go, whatever the commands say. Once tripped it stays off until the
//!   request goes off.
//! - [`HeartbeatWatchdog`] (slave): the RH relay is only on while "on"
//!   frames keep arriving at least every `heartbeat_timeout_ms`.
//!   It switches at the moment the master announced.
//! - [`RelaySync`] (master): delays both relays a little so they switch
//!   together, and says when to send relay frames to the slave.

use crate::config::Timing;
use crate::controller::Relays;
use crate::Millis;

#[derive(Debug, Clone)]
pub struct OnTimeLimiter {
    max_on: Millis,
    on_since: Option<Millis>,
    tripped: bool,
}

impl OnTimeLimiter {
    pub const fn new(max_on_ms: u32) -> Self {
        Self { max_on: max_on_ms as Millis, on_since: None, tripped: false }
    }

    /// Filter a requested relay state. Returns the state to drive.
    pub fn apply(&mut self, now: Millis, requested: bool) -> bool {
        if !requested {
            self.on_since = None;
            self.tripped = false;
            return false;
        }
        if self.tripped {
            return false;
        }
        let since = *self.on_since.get_or_insert(now);
        if now.saturating_sub(since) >= self.max_on {
            self.tripped = true;
            self.on_since = None;
            return false;
        }
        true
    }

    /// The limit cut the relay and the request is still on.
    pub fn tripped(&self) -> bool {
        self.tripped
    }
}

/// Slave side: when to switch the RH relay, from the master's frames.
#[derive(Debug, Clone)]
pub struct HeartbeatWatchdog {
    timeout: Millis,
    on: bool,
    /// Last frame that asked for "on".
    last_on: Millis,
    /// Announced change: state and local time.
    pending: Option<(bool, Millis)>,
}

impl HeartbeatWatchdog {
    pub const fn new(timeout_ms: u32) -> Self {
        Self { timeout: timeout_ms as Millis, on: false, last_on: 0, pending: None }
    }

    /// A relay frame from the master arrived: switch to `on` in `in_ms`.
    pub fn on_frame(&mut self, now: Millis, on: bool, in_ms: u8) {
        if on {
            self.last_on = now;
        }
        let at = now + in_ms as Millis;
        self.pending = match self.pending {
            // Every frame of a countdown names the same moment. One that was
            // held up on the way puts it too late, so the earliest is right.
            Some((p, t)) if p == on => Some((on, t.min(at))),
            _ if on == self.on => None,
            _ => Some((on, at)),
        };
    }

    /// Should the relay be on now?
    pub fn relay_wanted(&mut self, now: Millis) -> bool {
        if let Some((on, at)) = self.pending {
            if now >= at {
                self.on = on;
                self.pending = None;
            }
        }
        if self.on && now.saturating_sub(self.last_on) > self.timeout {
            self.on = false;
        }
        self.on
    }

    /// How long the control loop may sleep, at most `max`.
    pub fn wait(&self, now: Millis, max: Millis) -> Millis {
        self.pending.map_or(max, |(_, at)| at.saturating_sub(now).min(max))
    }

    /// Drop everything (e.g. before sleep).
    pub fn clear(&mut self) {
        self.on = false;
        self.pending = None;
    }
}

/// Master side: delays every change by the sync lead, so that both modules can
/// switch at the same moment, and says when to send which relay frame.
///
/// A single "switch now" frame would make RH late by a whole heartbeat
/// interval whenever it got lost, which happens: BLE shares the antenna. Instead the slave gets a countdown in many
/// frames, and any one of them is enough.
#[derive(Debug, Clone)]
pub struct RelaySync {
    lead: Millis,
    burst: Millis,
    heartbeat: Millis,
    off_repeats: u8,
    out: Relays,
    pending: Option<(Relays, Millis)>,
    /// RH state in the last frame, and when it went out.
    sent: bool,
    last_sent: Option<Millis>,
    off_left: u8,
}

impl RelaySync {
    pub const fn new(t: &Timing) -> Self {
        Self {
            lead: t.sync_lead_ms as Millis,
            burst: t.sync_interval_ms as Millis,
            heartbeat: t.heartbeat_interval_ms as Millis,
            off_repeats: t.off_repeats,
            out: Relays::OFF,
            pending: None,
            sent: false,
            last_sent: None,
            off_left: 0,
        }
    }

    /// Take the controller's relay states; returns the ones to apply now.
    pub fn poll(&mut self, now: Millis, want: Relays) -> Relays {
        match &mut self.pending {
            // Changed its mind during the lead (e.g. STOP): same moment, new states.
            Some((next, _)) => *next = want,
            None if want != self.out => self.pending = Some((want, now + self.lead)),
            None => {}
        }
        if let Some((next, at)) = self.pending {
            if now >= at {
                self.out = next;
                self.pending = None;
            }
        }
        self.out
    }

    /// The relay frame to send now, if any: a countdown before RH changes, then
    /// every heartbeat interval while on and
    /// `off_repeats` times after it went off.
    pub fn frame(&mut self, now: Millis) -> Option<(bool, u8)> {
        let (on, left) = match self.pending {
            Some((next, at)) => (next.rh, at.saturating_sub(now)),
            None => (self.out.rh, 0),
        };
        let counting = left > 0 && on != self.out.rh;
        if on != self.sent {
            self.off_left = if on { 0 } else { self.off_repeats };
        } else {
            let interval = if counting { self.burst } else { self.heartbeat };
            let due = self.last_sent.is_some_and(|t| now.saturating_sub(t) >= interval);
            if !due {
                return None;
            }
            if !on && !counting {
                if self.off_left == 0 {
                    return None;
                }
                self.off_left -= 1;
            }
        }
        self.sent = on;
        self.last_sent = Some(now);
        // `left` only matters when RH changes; 0 = keep the state.
        Some((on, if counting { left as u8 } else { 0 }))
    }

    /// How long the control loop may sleep, at most `max`.
    pub fn wait(&self, now: Millis, max: Millis) -> Millis {
        match self.pending {
            Some((_, at)) => at.saturating_sub(now).min(self.burst).min(max),
            None => max,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TIMING;

    #[test]
    fn limiter_passes_short_on() {
        let mut l = OnTimeLimiter::new(12_000);
        assert!(l.apply(0, true));
        assert!(l.apply(11_999, true));
        assert!(!l.apply(12_000, false));
        assert!(l.apply(12_001, true));
    }

    #[test]
    fn limiter_cuts_at_limit_and_latches() {
        let mut l = OnTimeLimiter::new(12_000);
        assert!(l.apply(1000, true));
        assert!(!l.apply(13_000, true));
        assert!(l.tripped());
        assert!(!l.apply(60_000, true), "stays off while still requested");
        assert!(!l.apply(60_001, false));
        assert!(!l.tripped());
        assert!(l.apply(60_002, true));
    }

    #[test]
    fn limiter_holds_even_with_sparse_calls() {
        let mut l = OnTimeLimiter::new(12_000);
        assert!(l.apply(0, true));
        assert!(!l.apply(100_000, true));
    }

    #[test]
    fn watchdog_needs_frames() {
        let mut w = HeartbeatWatchdog::new(1000);
        assert!(!w.relay_wanted(0));
        w.on_frame(100, true, 0);
        assert!(w.relay_wanted(100));
        assert!(w.relay_wanted(1100));
        assert!(!w.relay_wanted(1101));
        // Stays off after the timeout even if time "returns".
        assert!(!w.relay_wanted(500));
    }

    #[test]
    fn watchdog_heartbeat_keeps_on() {
        let mut w = HeartbeatWatchdog::new(1000);
        for t in (0..10_000).step_by(TIMING.heartbeat_interval_ms as usize) {
            w.on_frame(t, true, 0);
            assert!(w.relay_wanted(t + 150));
        }
    }

    #[test]
    fn watchdog_off_frame_turns_off() {
        let mut w = HeartbeatWatchdog::new(1000);
        w.on_frame(0, true, 0);
        assert!(w.relay_wanted(0));
        w.on_frame(50, false, 0);
        assert!(!w.relay_wanted(60));
        w.on_frame(70, true, 0);
        w.clear();
        assert!(!w.relay_wanted(80));
    }

    #[test]
    fn watchdog_switches_at_the_announced_moment() {
        let mut w = HeartbeatWatchdog::new(1000);
        w.on_frame(0, true, 100);
        assert_eq!(w.wait(0, 20), 20);
        // Held up for 15 ms on the way: does not move the moment.
        w.on_frame(35, true, 80);
        assert_eq!(w.wait(90, 20), 10);
        assert!(!w.relay_wanted(99));
        assert!(w.relay_wanted(100));
        // The first frame was slow, a later one corrects it.
        w.on_frame(230, false, 100);
        w.on_frame(240, false, 70);
        assert!(w.relay_wanted(309));
        assert!(!w.relay_wanted(310));
    }

    #[test]
    fn watchdog_cancelled_change() {
        let mut w = HeartbeatWatchdog::new(1000);
        w.on_frame(0, true, 100);
        w.on_frame(50, false, 0);
        assert!(!w.relay_wanted(100));
    }

    const RH: Relays = Relays { lh: false, rh: true };
    const LH: Relays = Relays { lh: true, rh: false };

    /// Run the master for `ms`, polling every millisecond.
    fn frames(s: &mut RelaySync, from: Millis, ms: Millis, want: Relays) -> Vec<(Millis, bool, u8)> {
        (from..from + ms)
            .filter_map(|t| {
                s.poll(t, want);
                s.frame(t).map(|(on, left)| (t, on, left))
            })
            .collect()
    }

    #[test]
    fn sync_countdown_heartbeat_and_off_repeats() {
        let mut s = RelaySync::new(&TIMING);
        assert_eq!(frames(&mut s, 0, 1000, Relays::OFF), []);
        let f = frames(&mut s, 1000, 400, RH);
        let countdown: Vec<_> = (0..10).map(|i| (1000 + i * 10, true, 100 - i as u8 * 10)).collect();
        assert_eq!(f[..10], countdown);
        assert_eq!(f[10..], [(1190, true, 0), (1290, true, 0), (1390, true, 0)]);
        let f = frames(&mut s, 1400, 2000, Relays::OFF);
        assert_eq!(f[0], (1400, false, 100));
        assert_eq!(f[10..], [(1590, false, 0), (1690, false, 0), (1790, false, 0)]);
    }

    #[test]
    fn sync_delays_both_sides_equally() {
        let mut s = RelaySync::new(&TIMING);
        assert_eq!(s.poll(0, LH), Relays::OFF);
        assert_eq!(s.frame(0), None, "RH does not change");
        assert_eq!(s.wait(0, 20), 10);
        assert_eq!(s.wait(97, 20), 3);
        assert_eq!(s.poll(99, LH), Relays::OFF);
        assert_eq!(s.poll(100, LH), LH);
        assert_eq!(s.poll(1200, RH), LH);
        assert_eq!(s.poll(1300, RH), RH);
        assert_eq!(s.wait(1300, 20), 20);
    }

    #[test]
    fn sync_stop_during_the_lead() {
        let mut s = RelaySync::new(&TIMING);
        s.poll(0, RH);
        assert_eq!(s.frame(0), Some((true, 100)));
        s.poll(50, Relays::OFF);
        assert_eq!(s.frame(50), Some((false, 0)), "told at once");
        assert_eq!(s.poll(100, Relays::OFF), Relays::OFF);
        assert!((100..2000).all(|t| s.poll(t, Relays::OFF) == Relays::OFF));
    }

    /// Alternate for a long time over a bad link: a third of the frames lost,
    /// the rest 1 to 15 ms late. Returns how far apart the sides switched, ms.
    fn alternate_over_bad_link() -> Vec<Millis> {
        let mut rnd = 1u32;
        let mut rand = move |n: u32| {
            rnd = rnd.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (rnd >> 8) % n
        };
        let mut s = RelaySync::new(&TIMING);
        let mut w = HeartbeatWatchdog::new(TIMING.heartbeat_timeout_ms);
        let mut air: Vec<(Millis, bool, u8)> = Vec::new();
        let (mut lh, mut rh, mut lh_at) = (false, true, 0);
        let mut apart = Vec::new();
        for t in 0..2_400_000 {
            let out = s.poll(t, if t / 1200 % 2 == 0 { LH } else { RH });
            if let Some((on, left)) = s.frame(t) {
                if rand(3) != 0 {
                    // Frames stay in order.
                    let at = (t + 1 + rand(15) as Millis).max(air.last().map_or(0, |f| f.0));
                    air.push((at, on, left));
                }
            }
            while air.first().is_some_and(|f| f.0 <= t) {
                let (_, on, left) = air.remove(0);
                w.on_frame(t, on, left);
            }
            if out.lh != lh {
                lh = out.lh;
                lh_at = t;
            }
            if w.relay_wanted(t) != rh {
                rh = !rh;
                if t > 1200 {
                    apart.push(t.abs_diff(lh_at));
                }
            }
        }
        apart
    }

    #[test]
    fn both_sides_switch_together_over_a_bad_link() {
        let apart = alternate_over_bad_link();
        assert!(apart.len() >= 1990, "{} changes", apart.len());
        let late = apart.iter().filter(|&&d| d > 15).count();
        assert!(late * 1000 <= apart.len() * 2, "{late} of {} more than 15 ms apart", apart.len());
        let mean = apart.iter().sum::<Millis>() as f64 / apart.len() as f64;
        println!("mean {mean:.1} ms, worst {} ms", apart.iter().max().unwrap());
        assert!(mean < 6.0, "{mean}");
    }

    #[test]
    fn slave_drops_when_the_master_dies() {
        let mut s = RelaySync::new(&TIMING);
        let mut w = HeartbeatWatchdog::new(TIMING.heartbeat_timeout_ms);
        for t in 0..5000 {
            let out = s.poll(t, RH);
            if let Some((on, left)) = s.frame(t) {
                w.on_frame(t, on, left);
            }
            assert_eq!(w.relay_wanted(t), out.rh, "at {t}");
        }
        let off_at = (5000..7000).find(|&t| !w.relay_wanted(t)).expect("slave never dropped");
        assert!(off_at <= 5001 + TIMING.heartbeat_timeout_ms as u64, "{off_at}");
    }
}
