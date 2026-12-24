//! NBZ payload decompression — bzip2 with a u32be original-length prefix.
//!
//! Census surface: 89 BMP files in Narcissu. Format: the stored payload begins
//! with a big-endian u32 original length, then bzip2 stream data starting at
//! byte 4 (the "BZ" magic follows the length prefix).

use byteorder::{BigEndian, ReadBytesExt};
use bzip2::read::BzDecoder;
use nscripter_core::{NscripterError, Result};
use std::io::Read;

pub fn decompress(payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() < 4 {
        return Err(NscripterError::format("nbz: payload too short"));
    }
    let mut cursor = std::io::Cursor::new(payload);
    let original_length = cursor.read_u32::<BigEndian>()? as usize;
    let compressed = &payload[4..];
    let mut decoder = BzDecoder::new(compressed);
    let mut out = Vec::with_capacity(original_length.min(64 << 20));
    decoder
        .read_to_end(&mut out)
        .map_err(|e| NscripterError::format(format!("nbz: bzip2 decode failed: {e}")))?;
    if original_length != 0 && out.len() != original_length {
        return Err(NscripterError::format(format!(
            "nbz: decompressed length {} != header {original_length}",
            out.len()
        )));
    }
    Ok(out)
}
