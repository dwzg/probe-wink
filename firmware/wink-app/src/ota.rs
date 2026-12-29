//! Firmware updates over BLE, for both modules.
//!
//! The phone writes to the update characteristic (paired phones only); the
//! first byte selects the operation:
//!
//! | Byte | Rest                 | Answer                                    |
//! |------|----------------------|-------------------------------------------|
//! | 1    | u32 LE image length  | `ota: ready`, or `error: <reason>`        |
//! | 2    | u32 LE offset, data  | the write response, after the flash write |
//! | 4    | u32 LE image length, u32 LE compressed length | like 1; the data is then raw deflate |
//! | 3    | (nothing)            | `ota: done`, then a restart; or an error  |
//!
//! Data may come as writes without a response. A failed one ends the update, so
//! the next write with a response is refused; the app sends one every few
//! chunks. Unpacking takes about 44 KB of RAM during the update; without them
//! the answer is `error: no memory` and the app sends the plain image.
//!
//! The image names its chip and project (`wink_core::fwimage`) and ends with its
//! own SHA-256, which ESP-IDF checks before the switch. It goes to the OTA slot
//! that is not running, so an interrupted update leaves the module as it was.
//!
//! **Rollback.** A new image starts "pending". It is kept only once a phone has
//! sent it a command, which shows that the next
//! update can get in too. Without that it goes back to the old image after
//! [`CONFIRM_MS`], and on any earlier reset (crash, power loss) the bootloader
//! does so. This needs the bootloader from our own build
//! (`CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`), not the one espflash brings.

use std::sync::{Mutex, MutexGuard, PoisonError};

use esp_idf_svc::sys::{self, esp, EspError};
use log::{error, info, warn};
use wink_core::fwimage::{ImageError, Receiver};
use wink_core::unpack::{Status, Step as Unpacked, UnpackError, Unpacker, DICT_LEN};
use wink_core::Millis;

use crate::ble_phone::Phone;
use crate::millis;

/// Drop an update when the phone goes quiet for this long.
const IDLE_MS: Millis = 30_000;
/// How long a new image waits for a phone before going back to the old one.
const CONFIRM_MS: Millis = 5 * 60_000;

/// Decoded write to the update characteristic, for the control loop.
pub enum Request {
    /// Image length, and the length of its compressed form if it comes in that.
    Begin { len: u32, packed: Option<u32> },
    End,
}

/// RAM that must stay free for Bluetooth and Wi-Fi while unpacking.
const HEAP_RESERVE: usize = 24 * 1024;
/// miniz's `tinfl_decompressor` (10 992 bytes on a 32-bit chip), rounded up.
const TINFL_WORDS: usize = 11_264 / 8;
const TINFL_FLAG_HAS_MORE_INPUT: u32 = 2;

extern "C" {
    /// In the ROM of every ESP32, see `esp_rom/include/miniz.h`.
    fn tinfl_decompress(
        r: *mut u64,
        input: *const u8,
        input_len: *mut usize,
        out_start: *mut u8,
        out_next: *mut u8,
        out_len: *mut usize,
        flags: u32,
    ) -> i32;
}

/// State of a compressed transfer.
struct Inflate {
    len: u32,
    got: u32,
    /// Unpacked bytes passed on so far.
    out: u32,
    /// All zero is a fresh decompressor.
    tinfl: Vec<u64>,
    dict: Vec<u8>,
    pos: Unpacker,
}

impl Inflate {
    fn new(len: u32) -> Option<Self> {
        let mut tinfl = Vec::new();
        let mut dict = Vec::new();
        tinfl.try_reserve_exact(TINFL_WORDS).ok()?;
        dict.try_reserve_exact(DICT_LEN).ok()?;
        if (unsafe { sys::esp_get_free_heap_size() } as usize) < HEAP_RESERVE {
            return None;
        }
        tinfl.resize(TINFL_WORDS, 0);
        dict.resize(DICT_LEN, 0);
        Some(Self { len, got: 0, out: 0, tinfl, dict, pos: Unpacker::new() })
    }

    fn feed(&mut self, offset: u32, chunk: &[u8], sink: impl FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
        if offset != self.got {
            return Err(text(ImageError::WrongOffset));
        }
        if chunk.is_empty() || chunk.len() > (self.len - self.got) as usize {
            return Err(text(ImageError::BadSize));
        }
        self.got += chunk.len() as u32;
        let tinfl = &mut self.tinfl;
        let step = |input: &[u8], dict: &mut [u8], pos: usize| {
            let (mut used, mut written) = (input.len(), dict.len() - pos);
            let out = dict.as_mut_ptr();
            // SAFETY: `tinfl` is large enough for the decompressor's state and was
            // zeroed; it reads `used` bytes of `input` and writes `written` bytes
            // from `pos` at most, and looks back only within `dict`, whose size is
            // the power of two it needs.
            let r = unsafe {
                tinfl_decompress(tinfl.as_mut_ptr(), input.as_ptr(), &mut used, out, out.add(pos), &mut written, TINFL_FLAG_HAS_MORE_INPUT)
            };
            let status = match r {
                0 => Status::Done,
                1 => Status::NeedsInput,
                2 => Status::HasOutput,
                _ => Status::Failed,
            };
            Unpacked { status, used, written }
        };
        self.pos.feed(chunk, &mut self.dict, step, sink).map_err(|e| match e {
            UnpackError::Damaged => "damaged in transfer".into(),
            UnpackError::Sink(e) => e,
        })
    }
}

struct Session {
    handle: sys::esp_ota_handle_t,
    /// Checks the image, after unpacking.
    rx: Receiver,
    inflate: Option<Inflate>,
    last: Millis,
}

impl Session {
    fn abort(self) {
        unsafe { sys::esp_ota_abort(self.handle) };
    }
}

/// Shared by the control loop (begin, end, timeout) and the BLE host task,
/// which writes the chunks itself: the phone's next chunk then waits for this
/// one to be in flash.
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn session() -> MutexGuard<'static, Option<Session>> {
    SESSION.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An update is being received.
pub fn active() -> bool {
    session().is_some()
}

/// Handle a write to the update characteristic (BLE host task). Returns the
/// request to pass to the control loop, if any; `Err` refuses the write.
pub fn on_write(data: &[u8]) -> Result<Option<Request>, ()> {
    match data {
        [1, a, b, c, d] => Ok(Some(Request::Begin { len: u32::from_le_bytes([*a, *b, *c, *d]), packed: None })),
        [4, a, b, c, d, e, f, g, h] => Ok(Some(Request::Begin {
            len: u32::from_le_bytes([*a, *b, *c, *d]),
            packed: Some(u32::from_le_bytes([*e, *f, *g, *h])),
        })),
        [2, a, b, c, d, chunk @ ..] => {
            write_chunk(u32::from_le_bytes([*a, *b, *c, *d]), chunk)?;
            Ok(None)
        }
        [3] => Ok(Some(Request::End)),
        _ => Err(()),
    }
}

fn write_chunk(offset: u32, chunk: &[u8]) -> Result<(), ()> {
    let mut guard = session();
    let s = guard.as_mut().ok_or(())?;
    let Session { handle, rx, inflate, .. } = s;
    let mut write = |at: u32, data: &[u8]| {
        rx.accept(at, data).map_err(text)?;
        esp!(unsafe { sys::esp_ota_write(*handle, data.as_ptr().cast(), data.len()) }).map_err(|e| e.to_string())
    };
    let r = match inflate {
        None => write(offset, chunk),
        Some(z) => {
            let mut at = z.out;
            let r = z.feed(offset, chunk, |data| {
                write(at, data)?;
                at += data.len() as u32;
                Ok(())
            });
            z.out = at;
            r
        }
    };
    match r {
        Ok(()) => {
            s.last = millis();
            Ok(())
        }
        Err(e) => {
            warn!("update: chunk at {offset} failed ({e}); update dropped");
            if let Some(s) = guard.take() {
                s.abort();
            }
            Err(())
        }
    }
}

/// `build: <8 hex>`: the running image, by its ELF hash. The app compares it
/// with the file to see whether an update took effect.
pub fn build_line() -> String {
    let h = unsafe { (*sys::esp_app_get_description()).app_elf_sha256 };
    format!("build: {:02x}{:02x}{:02x}{:02x}", h[0], h[1], h[2], h[3])
}

/// The control loop's side of updates.
pub struct Ota {
    /// Running a new image that no phone has confirmed yet: go back at this time.
    revert_at: Option<Millis>,
}

impl Ota {
    pub fn new() -> Self {
        let mut state: sys::esp_ota_img_states_t = 0;
        let r = unsafe { sys::esp_ota_get_state_partition(sys::esp_ota_get_running_partition(), &mut state) };
        let pending = r == sys::ESP_OK && state == sys::esp_ota_img_states_t_ESP_OTA_IMG_PENDING_VERIFY;
        info!("{}{}", build_line(), if pending { ", new: waiting for the phone to confirm it" } else { "" });
        Self { revert_at: pending.then(|| millis() + CONFIRM_MS) }
    }

    /// No deep sleep now: an update is running or not confirmed (waking up is
    /// a reset, which would undo it).
    pub fn keeps_awake(&self) -> bool {
        self.revert_at.is_some() || active()
    }

    /// A phone reached this image: keep it.
    pub fn confirm(&mut self) {
        if self.revert_at.is_none() {
            return;
        }
        match esp!(unsafe { sys::esp_ota_mark_app_valid_cancel_rollback() }) {
            Ok(()) => {
                self.revert_at = None;
                info!("update confirmed");
            }
            Err(e) => error!("update: confirming failed: {e}"),
        }
    }

    /// Timeouts; call from the control loop.
    pub fn poll(&mut self, now: Millis) {
        let mut guard = session();
        if guard.as_ref().is_some_and(|s| now.saturating_sub(s.last) > IDLE_MS) {
            warn!("update: phone went quiet, dropped");
            if let Some(s) = guard.take() {
                s.abort();
            }
        }
        drop(guard);
        if self.revert_at.is_some_and(|t| now >= t) {
            warn!("update: no phone confirmed this image, going back to the old one");
            let r = unsafe { sys::esp_ota_mark_app_invalid_rollback_and_reboot() };
            // Only returns if there is nothing to go back to.
            error!("update: rollback failed ({r}); staying on this image");
            self.revert_at = None;
        }
    }

    /// Run a request. The caller makes sure that no relay is on.
    pub fn handle(&mut self, req: Request, phone: &Phone) {
        let r = match req {
            Request::Begin { len, packed } => begin(len, packed),
            Request::End => end(),
        };
        match r {
            Ok(Step::Ready) => phone.reply("ota: ready"),
            Ok(Step::Restart) => {
                info!("update complete, restarting into it");
                phone.reply("ota: done");
                // Let the notification go out first.
                std::thread::sleep(std::time::Duration::from_millis(400));
                unsafe { sys::esp_restart() }
            }
            Err(e) => {
                warn!("update refused: {e}");
                phone.reply(&format!("error: {e}"));
            }
        }
    }
}

enum Step {
    Ready,
    Restart,
}

fn text(e: ImageError) -> String {
    e.as_str().into()
}

fn flash_error(e: EspError) -> String {
    warn!("update: {e}");
    if e.code() == sys::ESP_ERR_OTA_VALIDATE_FAILED {
        return "damaged in transfer".into();
    }
    "flash write failed".into()
}

fn begin(len: u32, packed: Option<u32>) -> Result<Step, String> {
    let slot = unsafe { sys::esp_ota_get_next_update_partition(core::ptr::null()) };
    if slot.is_null() {
        return Err("no update slot".into());
    }
    let size = unsafe { (*slot).size };
    let rx = Receiver::new(len, sys::CONFIG_IDF_FIRMWARE_CHIP_ID as u16, size).map_err(text)?;
    let mut guard = session();
    // The phone starts over: forget the previous attempt.
    if let Some(old) = guard.take() {
        old.abort();
    }
    let inflate = match packed {
        Some(n) => Some(Inflate::new(n).ok_or("no memory")?),
        None => None,
    };
    let mut handle = 0;
    // Sequential: erase sector by sector while writing. Erasing the whole slot
    // here would block the control loop beyond its watchdog.
    esp!(unsafe { sys::esp_ota_begin(slot, sys::OTA_WITH_SEQUENTIAL_WRITES as usize, &mut handle) }).map_err(flash_error)?;
    info!("update: receiving {len} bytes, compressed {packed:?}; heap {}", unsafe { sys::esp_get_free_heap_size() });
    *guard = Some(Session { handle, rx, inflate, last: millis() });
    Ok(Step::Ready)
}

fn end() -> Result<Step, String> {
    let s = session().take().ok_or("no update running")?;
    if let Err(e) = s.rx.finish() {
        unsafe { sys::esp_ota_abort(s.handle) };
        return Err(text(e));
    }
    // Checks the image's own checksum too; frees the handle in every case.
    esp!(unsafe { sys::esp_ota_end(s.handle) }).map_err(flash_error)?;
    let slot = unsafe { sys::esp_ota_get_next_update_partition(core::ptr::null()) };
    esp!(unsafe { sys::esp_ota_set_boot_partition(slot) }).map_err(flash_error)?;
    Ok(Step::Restart)
}
