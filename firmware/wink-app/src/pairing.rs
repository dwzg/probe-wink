//! Who may pair: any phone, without a passkey, but only for a few minutes after
//! the module starts or the headlamp switch changes. Waking the modules takes a
//! flick of that switch anyway, so the owner needs no extra step, and somebody
//! outside the car cannot do it. Phones that paired once always get in.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

use esp32_nimble::{BLEAddress, BLEConnDesc, BLEDevice};
use log::{info, warn};
use wink_core::Millis;

use crate::millis;

const WINDOW_S: u32 = 5 * 60;

/// Seconds since boot.
static OPEN_UNTIL: AtomicU32 = AtomicU32::new(WINDOW_S);
static KNOWN: Mutex<Vec<BLEAddress>> = Mutex::new(Vec::new());

fn seconds(ms: Millis) -> u32 {
    (ms / 1000) as u32
}

/// Load the phones that paired before. Call once BLE is up.
pub fn init() {
    *KNOWN.lock().unwrap_or_else(PoisonError::into_inner) =
        BLEDevice::take().bonded_addresses().unwrap_or_default();
}

/// A new encrypted link: keep it if the phone is known or may pair now,
/// otherwise delete its bond, which also disconnects it.
pub fn check(desc: &BLEConnDesc) {
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let id = desc.id_address();
    if known.contains(&id) {
        return;
    }
    if seconds(millis()) < OPEN_UNTIL.load(Ordering::Relaxed) {
        info!("new phone paired: {id:?}");
        known.push(id);
        return;
    }
    warn!("pairing with {id:?} refused: switch the headlamps first");
    if let Err(e) = BLEDevice::take().delete_bond(&id) {
        warn!("deleting the bond failed: {e:?}");
    }
}

/// Notices a change of the headlamp switch while awake; reopens the pairing window.
#[derive(Default)]
pub struct SwitchWatch {
    last: Option<(bool, bool)>,
}

impl SwitchWatch {
    /// `pins` as from `Board::sense_pins`; call from the control loop. Returns
    /// whether the switch changed.
    pub fn poll(&mut self, now: Millis, pins: (bool, bool)) -> bool {
        let changed = self.last.replace(pins).is_some_and(|l| l != pins);
        if changed {
            OPEN_UNTIL.store(seconds(now) + WINDOW_S, Ordering::Relaxed);
        }
        changed
    }
}
