//! Unpacking a compressed (raw deflate) firmware image as it arrives.
//!
//! Only the buffer handling: the decompressor itself is passed in, on the
//! module the one in the chip's ROM. It must behave like miniz's
//! `tinfl_decompress` with a wrapping 32 KB output buffer.

/// Deflate looks back at most this far; the output buffer must have this size.
pub const DICT_LEN: usize = 32 * 1024;
/// Output is passed on in pieces of about this size (one flash sector).
const FLUSH_LEN: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Done,
    NeedsInput,
    /// The buffer is full up to its end.
    HasOutput,
    Failed,
}

/// One decompressor call: input used, output written at the given position.
#[derive(Debug, Clone, Copy)]
pub struct Step {
    pub status: Status,
    pub used: usize,
    pub written: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnpackError<E> {
    /// Not a valid deflate stream, or data after its end.
    Damaged,
    /// From the sink.
    Sink(E),
}

/// Position in the output buffer.
#[derive(Debug, Default)]
pub struct Unpacker {
    pos: usize,
    flushed: usize,
    done: bool,
}

impl Unpacker {
    pub const fn new() -> Self {
        Self { pos: 0, flushed: 0, done: false }
    }

    /// The end of the stream was reached and everything was passed on.
    pub fn done(&self) -> bool {
        self.done
    }

    /// Unpack `input`. `inflate(input, dict, pos)` writes from `dict[pos]` to
    /// the end of `dict` at most; `sink` gets the output in order.
    pub fn feed<E>(
        &mut self,
        mut input: &[u8],
        dict: &mut [u8],
        mut inflate: impl FnMut(&[u8], &mut [u8], usize) -> Step,
        mut sink: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), UnpackError<E>> {
        if dict.len() != DICT_LEN {
            return Err(UnpackError::Damaged);
        }
        loop {
            if self.done {
                return if input.is_empty() { Ok(()) } else { Err(UnpackError::Damaged) };
            }
            let s = inflate(input, dict, self.pos);
            if s.status == Status::Failed || s.used > input.len() || s.written > DICT_LEN - self.pos {
                return Err(UnpackError::Damaged);
            }
            input = &input[s.used..];
            self.pos += s.written;
            let end = s.status == Status::Done;
            let ready = self.pos - self.flushed;
            if ready > 0 && (end || self.pos == DICT_LEN || ready >= FLUSH_LEN) {
                sink(&dict[self.flushed..self.pos]).map_err(UnpackError::Sink)?;
                self.flushed = self.pos;
            }
            if self.pos == DICT_LEN {
                (self.pos, self.flushed) = (0, 0);
            }
            self.done = end;
            if s.status == Status::NeedsInput {
                return if input.is_empty() { Ok(()) } else { Err(UnpackError::Damaged) };
            }
            if s.status == Status::HasOutput && s.used == 0 && s.written == 0 {
                return Err(UnpackError::Damaged); // no progress
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miniz_oxide::deflate::compress_to_vec;
    use miniz_oxide::inflate::core::{decompress, inflate_flags::TINFL_FLAG_HAS_MORE_INPUT, DecompressorOxide};
    use miniz_oxide::inflate::TINFLStatus;

    fn unpack(packed: &[u8], chunk: usize) -> Result<(Vec<u8>, bool), UnpackError<()>> {
        let mut r = DecompressorOxide::new();
        let mut dict = vec![0; DICT_LEN];
        let mut u = Unpacker::new();
        let mut out = Vec::new();
        for c in packed.chunks(chunk) {
            u.feed(
                c,
                &mut dict,
                |i, d, pos| {
                    let (st, used, written) = decompress(&mut r, i, d, pos, TINFL_FLAG_HAS_MORE_INPUT);
                    let status = match st {
                        TINFLStatus::Done => Status::Done,
                        TINFLStatus::NeedsMoreInput => Status::NeedsInput,
                        TINFLStatus::HasMoreOutput => Status::HasOutput,
                        _ => Status::Failed,
                    };
                    Step { status, used, written }
                },
                |b| {
                    out.extend_from_slice(b);
                    Ok(())
                },
            )?;
        }
        Ok((out, u.done()))
    }

    /// Like an image: random parts, repeats from far back, long runs.
    fn data(len: usize) -> Vec<u8> {
        let mut x = 1u32;
        let mut v: Vec<u8> = Vec::new();
        while v.len() < len {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let n = (x >> 20) as usize % 900 + 1;
            match (x >> 16) % 4 {
                0 if v.len() > 32_000 => v.extend_from_within(v.len() - 32_000..v.len() - 32_000 + n),
                1 => v.extend(std::iter::repeat_n(0xff, n * 40)),
                _ => v.extend((0..n as u32).map(|i| (x.wrapping_mul(i | 1) >> 13) as u8)),
            }
        }
        v.truncate(len);
        v
    }

    #[test]
    fn unpacks_whatever_the_chunk_size() {
        for len in [1, 4096, DICT_LEN - 1, DICT_LEN, DICT_LEN + 1, 2 * DICT_LEN, 700_001] {
            let d = data(len);
            let p = compress_to_vec(&d, 9);
            for chunk in [15, 507, 4096] {
                let (out, done) = unpack(&p, chunk).unwrap();
                assert!(done && out == d, "{len} bytes in chunks of {chunk}");
            }
        }
    }

    #[test]
    fn first_output_holds_the_image_header() {
        let p = compress_to_vec(&data(100_000), 9);
        let mut first = None;
        let mut r = DecompressorOxide::new();
        let mut dict = vec![0; DICT_LEN];
        let mut u = Unpacker::new();
        for c in p.chunks(15) {
            u.feed(
                c,
                &mut dict,
                |i, d, pos| {
                    let (st, used, written) = decompress(&mut r, i, d, pos, TINFL_FLAG_HAS_MORE_INPUT);
                    let status = if st == TINFLStatus::Done { Status::Done } else { Status::NeedsInput };
                    Step { status, used, written }
                },
                |b| {
                    first.get_or_insert(b.len());
                    Ok::<(), ()>(())
                },
            )
            .unwrap();
            if first.is_some() {
                break;
            }
        }
        assert!(first.unwrap() >= crate::fwimage::PREFIX_LEN);
    }

    #[test]
    fn damaged_streams() {
        let d = data(50_000);
        let p = compress_to_vec(&d, 9);
        assert!(!unpack(&p[..p.len() - 1], 507).unwrap().1, "cut off: not done");
        let mut longer = p.clone();
        longer.push(0);
        assert_eq!(unpack(&longer, 507).unwrap_err(), UnpackError::Damaged);
        assert_eq!(unpack(&[0xff; 600], 507).unwrap_err(), UnpackError::Damaged);
    }

    #[test]
    fn sink_error_stops() {
        let mut dict = vec![0; DICT_LEN];
        let r = Unpacker::new().feed(
            &[1],
            &mut dict,
            |_, _, _| Step { status: Status::Done, used: 1, written: 5 },
            |_| Err("flash"),
        );
        assert_eq!(r, Err(UnpackError::Sink("flash")));
    }
}
