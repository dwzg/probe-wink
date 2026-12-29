//! Can the master reach the slave, and how good is the link? Counted from the
//! pings that got an answer.

use crate::Millis;

#[derive(Debug, Clone)]
pub struct Reach {
    /// One bit per ping, newest first: answered?
    answered: u32,
    pings: u8,
    last_seen: Option<Millis>,
    ttl: Millis,
}

impl Reach {
    pub const fn new(ttl_ms: u32) -> Self {
        Self { answered: 0, pings: 0, last_seen: None, ttl: ttl_ms as Millis }
    }

    pub fn on_ping(&mut self) {
        self.answered <<= 1;
        self.pings = (self.pings + 1).min(21);
    }

    /// Any status frame from the slave.
    pub fn on_answer(&mut self, now: Millis) {
        self.answered |= 1;
        self.last_seen = Some(now);
    }

    pub fn reachable(&self, now: Millis) -> bool {
        self.last_seen.is_some_and(|t| now.saturating_sub(t) <= self.ttl)
    }

    /// Refuse what needs the slave? Not in the first moments after a start,
    /// when it may still be booting. `now` counts from the start.
    pub fn refuse(&self, now: Millis) -> bool {
        now > self.ttl && !self.reachable(now)
    }

    /// Share of the last 20 pings answered, once there are at least 5. The
    /// newest ping is left out, its answer may be on the way.
    pub fn percent(&self) -> Option<u8> {
        let n = self.pings.saturating_sub(1) as u32;
        if n < 5 {
            return None;
        }
        let mask = ((1u32 << n) - 1) << 1;
        Some(((self.answered & mask).count_ones() * 100 / n) as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reachable_and_refuse() {
        let mut r = Reach::new(3500);
        assert!(!r.reachable(0));
        assert!(!r.refuse(3000), "still booting");
        assert!(r.refuse(3501));
        r.on_answer(4000);
        assert!(r.reachable(7500) && !r.refuse(7500));
        assert!(!r.reachable(7501) && r.refuse(7501));
    }

    #[test]
    fn percent_over_the_last_20() {
        let mut r = Reach::new(3500);
        for i in 0..5 {
            assert_eq!(r.percent(), None);
            r.on_ping();
            r.on_answer(i);
        }
        r.on_ping();
        assert_eq!(r.percent(), Some(100), "the open ping does not count");
        for i in 0..40 {
            if i % 4 != 0 {
                r.on_answer(i);
            }
            r.on_ping();
        }
        assert_eq!(r.percent(), Some(75));
        for _ in 0..40 {
            r.on_ping();
        }
        assert_eq!(r.percent(), Some(0));
    }
}
