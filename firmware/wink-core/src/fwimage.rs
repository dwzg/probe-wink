//! Receiving a firmware image over BLE.
//!
//! An update is the plain ESP-IDF app image (`scripts/release` in the repo root writes it). It
//! describes itself: the first [`PREFIX_LEN`] bytes name the chip and the
//! project, so an image for something else is refused before anything is
//! written. ESP-IDF checks the image's own SHA-256 at the end.
//!
//! | Offset | Field (little endian)                                  |
//! |--------|--------------------------------------------------------|
//! | 0      | `0xE9`                                                 |
//! | 12     | u16 chip id (5 = ESP32-C3, 0 = ESP32)                  |
//! | 32     | `esp_app_desc_t`: magic `0xABCD5432`                   |
//! | 48     | version, 32 bytes, NUL padded                          |
//! | 80     | project name, 32 bytes, NUL padded: `wink-app`         |

/// The first chunk must hold at least this much.
pub const PREFIX_LEN: usize = 112;
const PROJECT: &[u8] = b"wink-app\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError {
    NotOurs,
    WrongChip,
    BadSize,
    /// A chunk that does not continue where the last one ended.
    WrongOffset,
    /// `finish` before the whole image arrived.
    Incomplete,
}

impl ImageError {
    pub const fn as_str(self) -> &'static str {
        match self {
            ImageError::NotOurs => "not a ProbeWink firmware",
            ImageError::WrongChip => "firmware for another chip",
            ImageError::BadSize => "bad firmware size",
            ImageError::WrongOffset => "wrong offset",
            ImageError::Incomplete => "incomplete",
        }
    }
}

/// Is this the start of our firmware for this chip?
pub fn check_prefix(b: &[u8], chip: u16) -> Result<(), ImageError> {
    if b.len() < PREFIX_LEN
        || b[0] != 0xE9
        || b[32..36] != 0xABCD_5432u32.to_le_bytes()
        || !b[80..PREFIX_LEN].starts_with(PROJECT)
    {
        return Err(ImageError::NotOurs);
    }
    if u16::from_le_bytes([b[12], b[13]]) != chip {
        return Err(ImageError::WrongChip);
    }
    Ok(())
}

/// Checks that the image arrives complete and in order.
#[derive(Debug)]
pub struct Receiver {
    chip: u16,
    len: u32,
    offset: u32,
}

impl Receiver {
    pub fn new(len: u32, chip: u16, max_len: u32) -> Result<Self, ImageError> {
        if len < PREFIX_LEN as u32 || len > max_len {
            return Err(ImageError::BadSize);
        }
        Ok(Self { chip, len, offset: 0 })
    }

    /// Accept the next chunk. On an error nothing changes.
    pub fn accept(&mut self, offset: u32, data: &[u8]) -> Result<(), ImageError> {
        if offset != self.offset {
            return Err(ImageError::WrongOffset);
        }
        if data.is_empty() || data.len() > (self.len - self.offset) as usize {
            return Err(ImageError::BadSize);
        }
        if offset == 0 {
            check_prefix(data, self.chip)?;
        }
        self.offset += data.len() as u32;
        Ok(())
    }

    pub fn finish(&self) -> Result<(), ImageError> {
        if self.offset == self.len {
            Ok(())
        } else {
            Err(ImageError::Incomplete)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHIP: u16 = 5;
    const MAX: u32 = 0x1E_0000;

    fn image(len: usize) -> Vec<u8> {
        let mut b = vec![0x5a; len];
        b[0] = 0xE9;
        b[12..14].copy_from_slice(&CHIP.to_le_bytes());
        b[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
        b[80..112].fill(0);
        b[80..88].copy_from_slice(b"wink-app");
        b
    }

    #[test]
    fn good_image() {
        let image = image(1300);
        let mut r = Receiver::new(1300, CHIP, MAX).unwrap();
        for (i, c) in image.chunks(507).enumerate() {
            assert_eq!(r.finish(), Err(ImageError::Incomplete));
            r.accept(i as u32 * 507, c).unwrap();
        }
        assert_eq!(r.finish(), Ok(()));
    }

    #[test]
    fn foreign_images_refused() {
        assert_eq!(check_prefix(&image(200), 0), Err(ImageError::WrongChip));
        assert_eq!(check_prefix(&image(200)[..111], CHIP), Err(ImageError::NotOurs));
        for at in [0, 32, 80, 88] {
            let mut b = image(200);
            b[at] ^= 1;
            assert_eq!(check_prefix(&b, CHIP), Err(ImageError::NotOurs), "byte {at}");
        }
    }

    #[test]
    fn sizes() {
        assert_eq!(Receiver::new(0, CHIP, MAX).unwrap_err(), ImageError::BadSize);
        assert_eq!(Receiver::new(MAX + 1, CHIP, MAX).unwrap_err(), ImageError::BadSize);
        assert!(Receiver::new(MAX, CHIP, MAX).is_ok());
    }

    #[test]
    fn order_and_length() {
        let image = image(300);
        let mut r = Receiver::new(300, CHIP, MAX).unwrap();
        assert_eq!(r.accept(1, &image[1..]), Err(ImageError::WrongOffset));
        assert_eq!(r.accept(0, &[]), Err(ImageError::BadSize));
        r.accept(0, &image[..200]).unwrap();
        assert_eq!(r.accept(0, &image[..200]), Err(ImageError::WrongOffset));
        assert_eq!(r.accept(200, &[0; 101]), Err(ImageError::BadSize));
        r.accept(200, &image[200..]).unwrap();
        assert_eq!(r.finish(), Ok(()));
    }
}
