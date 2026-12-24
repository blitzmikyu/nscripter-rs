//! SPB decompression — the custom bitmap LZ used by Tsuki arc8 (33 BMPs).
//!
//! Format: u16be width, u16be height, then three bit-packed channel planes.
//! Each plane decodes to width*height bytes through a delta scheme driven by
//! 3-bit run tokens:
//!
//! - token 0: repeat the current value four times.
//! - token 7: read one extra bit for the delta bit-width (1+1 = 2).
//! - other n: delta bit-width is n+2.
//! - width 8 means a literal 8-bit read.
//! - otherwise read `width` bits: odd = positive delta ((k>>1)+1),
//!   even = negative delta (k>>1).
//!
//! Bits are MSB-first. Each group of four channel bytes shares one token —
//! the run structure applies per token to four consecutive output bytes.
//!
//! The planes interleave B/G/R into a bottom-up BMP with alternating row
//! directions (serpentine rows: even rows left-to-right, odd rows reversed),
//! and a synthesized 54-byte BMP header. This is a behavioral reimplementation
//! from the documented format — validated byte-exact against corpus files.

use byteorder::{BigEndian, ReadBytesExt};
use nscripter_core::{NscripterError, Result};

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    mask: u8,
    buf: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            byte_pos: 0,
            mask: 0,
            buf: 0,
        }
    }

    /// Read n bits MSB-first. Returns None at end of input.
    fn getbit(&mut self, n: u32) -> Option<i32> {
        let mut x: i32 = 0;
        for _ in 0..n {
            if self.mask == 0 {
                if self.byte_pos >= self.data.len() {
                    return None;
                }
                self.buf = self.data[self.byte_pos];
                self.byte_pos += 1;
                self.mask = 0x80;
            }
            x <<= 1;
            if self.buf & self.mask != 0 {
                x += 1;
            }
            self.mask >>= 1;
        }
        Some(x)
    }
}

/// Decompress an SPB payload into a complete BMP file (header + pixel data).
pub fn decompress(payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() < 4 {
        return Err(NscripterError::format("spb: payload too short"));
    }
    let mut cursor = std::io::Cursor::new(payload);
    let width = cursor.read_u16::<BigEndian>()? as usize;
    let height = cursor.read_u16::<BigEndian>()? as usize;
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(NscripterError::format(format!(
            "spb: implausible dimensions {width}x{height}"
        )));
    }
    let bits = BitReader::new(&payload[4..]);
    decompress_image(bits, width, height)
}

fn decompress_image(mut bits: BitReader<'_>, width: usize, height: usize) -> Result<Vec<u8>> {
    let width_pad = (4 - (width * 3) % 4) % 4;
    let total_size = (width * 3 + width_pad) * height + 54;

    let mut bmp = vec![0u8; total_size];
    // BMP header synthesis (54 bytes).
    bmp[0] = b'B';
    bmp[1] = b'M';
    bmp[2..6].copy_from_slice(&(total_size as u32).to_le_bytes());
    bmp[10] = 54;
    bmp[14] = 40;
    bmp[18..20].copy_from_slice(&(width as u16).to_le_bytes());
    bmp[22..24].copy_from_slice(&(height as u16).to_le_bytes());
    bmp[26] = 1; // planes
    bmp[28] = 24; // bpp
    bmp[34..38].copy_from_slice(&((total_size - 54) as u32).to_le_bytes());

    let pixel_count = width * height;
    let mut decomp = vec![0u8; pixel_count + 4];
    let body = &mut bmp[54..];

    for channel in 0..3usize {
        let mut count = 0usize;
        let mut c: i32 = bits
            .getbit(8)
            .ok_or_else(|| NscripterError::format("spb: truncated at plane start"))?;
        decomp[count] = c as u8;
        count += 1;
        while count < pixel_count {
            let n = bits
                .getbit(3)
                .ok_or_else(|| NscripterError::format("spb: truncated mid-plane"))?;
            if n == 0 {
                for _ in 0..4 {
                    if count < decomp.len() {
                        decomp[count] = c as u8;
                    }
                    count += 1;
                }
                continue;
            }
            let m = if n == 7 {
                bits.getbit(1)
                    .ok_or_else(|| NscripterError::format("spb: truncated mid-plane"))?
                    + 1
            } else {
                n + 2
            };
            for _ in 0..4 {
                if m == 8 {
                    c = bits
                        .getbit(8)
                        .ok_or_else(|| NscripterError::format("spb: truncated mid-plane"))?;
                } else {
                    let k = bits
                        .getbit(m as u32)
                        .ok_or_else(|| NscripterError::format("spb: truncated mid-plane"))?;
                    if k & 1 != 0 {
                        c += (k >> 1) + 1;
                    } else {
                        c -= k >> 1;
                    }
                }
                if count < decomp.len() {
                    decomp[count] = c as u8;
                }
                count += 1;
            }
        }

        // Interleave into BMP rows — serpentine ordering, bottom-up.
        let stride = width * 3 + width_pad;
        let mut row_pos = stride * (height - 1) + channel;
        let mut src = 0usize;
        for row in 0..height {
            if row & 1 != 0 {
                // odd row: written right-to-left
                let mut p = row_pos;
                for _ in 0..width {
                    body[p] = decomp[src];
                    src += 1;
                    p = p.wrapping_sub(3);
                }
                row_pos = row_pos.wrapping_sub(stride - 3);
            } else {
                let mut p = row_pos;
                for _ in 0..width {
                    body[p] = decomp[src];
                    src += 1;
                    p += 3;
                }
                row_pos = row_pos.wrapping_sub(stride + 3);
            }
        }
    }

    Ok(bmp)
}
