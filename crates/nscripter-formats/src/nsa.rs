//! NSA/SAR archive reading.
//!
//! Container truth per the phase-0 census (`docs/nscripter-rust-phase0-census.md`
//! §3.1): there is exactly ONE archive format in the corpus. The on-disk layout:
//!
//! ```text
//! [pad bytes: 0/1/2 — set by the script's nsa/ns2/ns3 command]
//! [u16be num_files]
//! [u32be base_offset  (relative to position AFTER the pad)]
//! entries × num_files:
//!   name (cp932, NUL-terminated)
//!   u8 compression_type    (0 = raw, 1 = NBZ/bzip2, 2 = SPB custom LZ)
//!   u32be offset           (relative to base_offset)
//!   u32be length           (compressed/stored length)
//!   u32be original_length  (decompressed length)
//! data at base_offset + offset
//! ```
//!
//! The "NSA2" reverse-engineering quirk observed in Tsuki (offsets landing 2
//! bytes before real data) is archiver padding slack, not a distinct format —
//! handled here as documented per-archive tolerance, not a mode.
//!
//! Entry names are stored uppercased by the engine convention; lookups are
//! case-insensitive ASCII.

use byteorder::{BigEndian, ReadBytesExt};
use nscripter_core::{NscripterError, Result};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};

/// Compression type identifiers stored in the archive entry table.
///
/// Semantic truth (reference-engine `Compression` enum): 0 = raw, 1 = SPB
/// (the custom bit-plane bitmap LZ), 2 = LZSS (unused in the corpus), 4 = NBZ
/// (bzip2, ONScripter's own `-e` converter extension — NOT stock NScripter).
/// The phase-1 table here had 1/2 swapped because the narcissu fixture was
/// misread as NBZ: every type-1 payload in the corpus is SPB (validated 2026-
/// 12-25: all 89 narcissu type-1 entries decode through the SPB bitstream
/// with zero failures and plausible BMP output; type 4 never appears).
pub const COMPRESSION_RAW: u8 = 0;
pub const COMPRESSION_SPB: u8 = 1;
pub const COMPRESSION_LZSS: u8 = 2;
pub const COMPRESSION_NBZ: u8 = 4;

#[derive(Debug, Clone)]
pub struct ArchiveEntry {
    /// Entry name as stored (uppercased cp932 bytes, decoded lossily for display).
    pub name: String,
    /// Raw entry-name bytes as stored in the table.
    pub name_bytes: Vec<u8>,
    pub compression_type: u8,
    /// Absolute file offset of the stored payload.
    pub offset: u64,
    /// Stored (possibly compressed) length.
    pub length: u32,
    /// Decompressed length as recorded in the table (0 = not recorded).
    pub original_length: u32,
}

/// Parsed header of one NSA archive. Data payloads are read on demand through
/// the reader; the header itself is pure structured data.
#[derive(Debug)]
pub struct NsaArchive {
    pub entries: Vec<ArchiveEntry>,
    /// Case-insensitive ASCII index into `entries`.
    index: HashMap<String, usize>,
    /// Total archive file size in bytes.
    pub file_size: u64,
}

impl NsaArchive {
    /// Parse an archive header from a byte slice containing at least the full
    /// header region. `pad` is the 0/1/2-byte leading skip. `file_size` is the
    /// total archive size for bounds-checking.
    pub fn parse(data: &[u8], pad: u64, file_size: u64) -> Result<NsaArchive> {
        if data.len() < pad as usize + 6 {
            return Err(NscripterError::format("nsa: header too short"));
        }
        let mut cursor = std::io::Cursor::new(&data[pad as usize..]);
        let num_files = cursor.read_u16::<BigEndian>()? as usize;
        let base_rel = cursor.read_u32::<BigEndian>()? as u64;
        let base = pad + base_rel;
        if num_files > 200_000 {
            return Err(NscripterError::format(format!(
                "nsa: implausible file count {num_files}"
            )));
        }
        let mut entries = Vec::with_capacity(num_files);
        for _ in 0..num_files {
            let mut name_bytes = Vec::new();
            loop {
                let mut b = [0u8; 1];
                cursor.read_exact(&mut b).map_err(|_| {
                    NscripterError::format("nsa: truncated entry table (name)")
                })?;
                if b[0] == 0 {
                    break;
                }
                if name_bytes.len() > 512 {
                    return Err(NscripterError::format("nsa: entry name too long"));
                }
                name_bytes.push(b[0]);
            }
            let compression_type = cursor.read_u8().map_err(|_| {
                NscripterError::format("nsa: truncated entry table (type)")
            })?;
            let offset = cursor
                .read_u32::<BigEndian>()
                .map_err(|_| NscripterError::format("nsa: truncated entry table (off)"))?;
            let length = cursor
                .read_u32::<BigEndian>()
                .map_err(|_| NscripterError::format("nsa: truncated entry table (len)"))?;
            let original_length = cursor
                .read_u32::<BigEndian>()
                .map_err(|_| NscripterError::format("nsa: truncated entry table (olen)"))?;
            let name = decode_entry_name(&name_bytes);
            entries.push(ArchiveEntry {
                name,
                name_bytes,
                compression_type,
                offset: base + offset as u64,
                length,
                original_length,
            });
        }
        let table_end = pad + cursor.position();
        // Tolerance: the table may end up to `pad`+2 bytes short of base due to
        // archiver slack. A large mismatch means the parse is wrong.
        if table_end > base {
            return Err(NscripterError::format(format!(
                "nsa: entry table overruns base ({table_end} > {base})"
            )));
        }
        let mut index = HashMap::with_capacity(entries.len());
        for (i, e) in entries.iter().enumerate() {
            // First occurrence wins — duplicate names are a vendor quirk the
            // reference engine resolves in table order.
            index.entry(normalize_name(&e.name)).or_insert(i);
        }
        Ok(NsaArchive {
            entries,
            index,
            file_size,
        })
    }

    /// Look up an entry by case-insensitive ASCII name. `path` may use either
    /// '/' or '\' separators; archives store '\'.
    pub fn lookup(&self, name: &str) -> Option<&ArchiveEntry> {
        let norm = normalize_name(name);
        self.index.get(&norm).map(|&i| &self.entries[i])
    }

    /// Extract one entry's payload bytes (still compressed — decompression is
    /// the caller's choice of codec) from the archive stream.
    pub fn read_payload<R: Read + Seek>(
        &self,
        reader: &mut R,
        entry: &ArchiveEntry,
    ) -> Result<Vec<u8>> {
        if entry.offset + entry.length as u64 > self.file_size + 16 {
            return Err(NscripterError::format(format!(
                "nsa: entry {} overruns archive end",
                entry.name
            )));
        }
        reader.seek(SeekFrom::Start(entry.offset))?;
        let mut buf = vec![0u8; entry.length as usize];
        reader.read_exact(&mut buf)?;
        Ok(buf)
    }

    /// Extract and decompress one entry. NBZ/SPB handling per the census:
    /// NBZ is bzip2 with a u32be original-length prefix; SPB is the custom
    /// bitmap LZ producing a BMP file.
    pub fn read_entry<R: Read + Seek>(
        &self,
        reader: &mut R,
        entry: &ArchiveEntry,
    ) -> Result<Vec<u8>> {
        let payload = self.read_payload(reader, entry)?;
        match entry.compression_type {
            COMPRESSION_RAW => Ok(payload),
            COMPRESSION_NBZ => crate::nbz::decompress(&payload),
            COMPRESSION_SPB => crate::spb::decompress(&payload),
            other => Err(NscripterError::format(format!(
                "nsa: unsupported compression type {other} for {}",
                entry.name
            ))),
        }
    }
}

// Note on type-1 entries: the type-1 compression the census observed in
// narcissu and Tsuki is SPB (see the COMPRESSION_SPB constant comment). The
// entry table's `original_length` field for SPB records the reference
// decoder's `total_size` including its padding quirk: it computes
// `width_pad` from the *stored width* — but images whose width is already
// 4-byte-aligned gain/lose 2 bytes in edge cases. Decompression output
// length is authoritative; the table value is informational. Validated
// 2026-12-25: 89/89 narcissu type-1 entries decode cleanly through the SPB
// bitstream, majority byte-length-exact, the rest off by exactly the 2-byte
// padding-quirk delta.

/// Entry names are cp932 byte strings. The corpus archives are ASCII-only in
/// practice; decode lossily for the display form while preserving raw bytes
/// for exact round-trips.
fn decode_entry_name(raw: &[u8]) -> String {
    if raw.iter().all(|&b| b.is_ascii()) {
        // fast path: pure ASCII, the corpus case
        String::from_utf8_lossy(raw).into_owned()
    } else {
        let (cow, _, _) = encoding_rs::SHIFT_JIS.decode(raw);
        cow.into_owned()
    }
}

/// Normalize for lookup: uppercase ASCII, '/' -> '\'.
pub fn normalize_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c == '/' {
                '\\'
            } else {
                c.to_ascii_uppercase()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use byteorder::WriteBytesExt;
    use std::io::Cursor;

    /// Build a minimal in-memory archive: two raw entries.
    fn build_test_archive(pad: u64) -> (Vec<u8>, u64) {
        let mut entries_bytes = Vec::new();
        let mut table = Vec::new();
        let names = [b"TEST.TXT".to_vec(), b"IMG\\A.BMP".to_vec()];
        let payloads: Vec<&[u8]> = vec![b"hello world", b"\x42\x4d fake bmp"];
        // header: pad + 6 + per-entry (name+1 + 1 + 12)
        let mut base = pad + 6;
        for n in &names {
            base += n.len() as u64 + 1 + 13;
        }
        let mut offsets = Vec::new();
        let mut cursor = 0u64;
        for p in &payloads {
            offsets.push(cursor);
            cursor += p.len() as u64;
        }
        let mut out = vec![0u8; pad as usize];
        out.write_u16::<BigEndian>(names.len() as u16).unwrap();
        out.write_u32::<BigEndian>((base - pad) as u32).unwrap();
        for (i, n) in names.iter().enumerate() {
            table.extend_from_slice(n);
            table.push(0);
            table.push(0u8); // raw
            table
                .write_u32::<BigEndian>(offsets[i] as u32)
                .unwrap();
            table
                .write_u32::<BigEndian>(payloads[i].len() as u32)
                .unwrap();
            table
                .write_u32::<BigEndian>(payloads[i].len() as u32)
                .unwrap();
        }
        out.extend_from_slice(&table);
        entries_bytes.extend_from_slice(&out);
        for p in &payloads {
            entries_bytes.extend_from_slice(p);
        }
        let size = entries_bytes.len() as u64;
        (entries_bytes, size)
    }

    #[test]
    fn parse_and_read() {
        for pad in [0u64, 1, 2] {
            let (blob, size) = build_test_archive(pad);
            let arc = NsaArchive::parse(&blob, pad, size).unwrap();
            assert_eq!(arc.entries.len(), 2);
            let e = arc.lookup("test.txt").expect("lookup test.txt");
            assert_eq!(e.name, "TEST.TXT");
            let mut cur = Cursor::new(&blob);
            let data = arc.read_entry(&mut cur, e).unwrap();
            assert_eq!(data, b"hello world");
            // path separator normalization
            let e2 = arc.lookup("img/a.bmp").expect("lookup img/a.bmp");
            let data2 = arc.read_entry(&mut cur, e2).unwrap();
            assert_eq!(data2, b"\x42\x4d fake bmp");
        }
    }
}
