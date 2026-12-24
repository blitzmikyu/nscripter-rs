//! XOR-0x84 `nscript.dat` script container.
//!
//! The format is a flat byte-wise XOR with 0x84 over CP932 text. The phase-0
//! census established that every game in the validated corpus decodes
//! byte-exact with plain XOR-0x84 — the vendor-obfuscation variants the
//! reference engine defends against (encrypt_mode 2/3/4/5) are not present
//! in the corpus and are out of scope for this crate.

use nscripter_core::{NscripterError, Result};

pub const XOR_KEY: u8 = 0x84;

/// Decode XOR-0x84 container bytes into CP932-encoded script bytes.
pub fn decode_bytes(data: &[u8]) -> Vec<u8> {
    data.iter().map(|b| b ^ XOR_KEY).collect()
}

/// Encode CP932 script bytes into the XOR-0x84 container form.
pub fn encode_bytes(data: &[u8]) -> Vec<u8> {
    // XOR is symmetric.
    decode_bytes(data)
}

/// Decode a `nscript.dat` blob into a UTF-8 string for internal use.
///
/// CP932 decoding is lossless for valid sequences; invalid bytes (should not
/// occur in practice — the corpus round-trips byte-exact) produce an error
/// rather than silent replacement, because byte-exactness is the regression
/// contract: script byte offsets are load-bearing for save positions and
/// kidoku flags.
pub fn decode_to_string(data: &[u8]) -> Result<String> {
    let decoded = decode_bytes(data);
    decode_cp932(&decoded)
}

/// Decode CP932 bytes to a String using encoding_rs.
///
/// Note: encoding_rs's SHIFT_JIS codec is WHATWG-shaped. CP932 differences
/// (NEC/IBM extended characters) matter for display but not for the script
/// command surface, which is ASCII. This is the documented tolerance seam;
/// glyph-exact rendering concerns live in the runtime's font layer.
pub fn decode_cp932(data: &[u8]) -> Result<String> {
    let (cow, _encoding, had_errors) = encoding_rs::SHIFT_JIS.decode(data);
    if had_errors {
        // Count how much of the input failed — a handful of trailing-byte
        // edge cases is tolerable, wholesale failure means wrong encoding.
        return Err(NscripterError::parse(
            "cp932 decode produced replacement characters",
        ));
    }
    Ok(cow.into_owned())
}

/// Encode a string into CP932 bytes for script re-encoding (pack lane).
pub fn encode_cp932(text: &str) -> Result<Vec<u8>> {
    let (cow, _encoding, had_errors) = encoding_rs::SHIFT_JIS.encode(text);
    if had_errors {
        return Err(NscripterError::parse(
            "cp932 encode produced replacement characters",
        ));
    }
    Ok(cow.into_owned())
}

/// Detect whether a script blob is XOR-0x84 encoded or plaintext.
///
/// Plaintext module scripts (Prippon's `0.txt` family) start with ASCII or
/// CP932 text directly. XOR-encoded scripts decode to the same shape. The
/// discriminator: a raw plaintext script starts with plausible script bytes
/// (`;`, `*`, ascii letters, CP932 lead bytes); an XOR-encoded blob starts
/// with those bytes XORed by 0x84, which lands in high-byte territory for
/// ASCII input. We apply the simpler test: decode-as-plaintext must contain
/// a newline within the first 256 bytes and no NUL bytes; otherwise treat as
/// XOR container.
pub fn detect_and_decode(data: &[u8]) -> Result<String> {
    let head = &data[..data.len().min(256)];
    let looks_plain = !head.contains(&0)
        && head.contains(&b'\n')
        && head
            .iter()
            .take(16)
            .all(|&b| b == b'\r' || b == b'\n' || (0x20..0x7f).contains(&b) || b >= 0x80);
    if looks_plain {
        decode_cp932(data)
    } else {
        decode_to_string(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xor_roundtrip() {
        let original = "mov %1,42\ngosub *label\n".as_bytes();
        let encoded = encode_bytes(original);
        assert_ne!(encoded, original);
        let decoded = decode_bytes(&encoded);
        assert_eq!(decoded, original);
    }

    #[test]
    fn xor_key_value() {
        // ';' (0x3b) XOR 0x84 = 0xbf — comment lines in encoded form start with 0xbf.
        assert_eq!(b';' ^ XOR_KEY, 0xbf);
        // '*' (0x2a) XOR 0x84 = 0xae — label lines.
        assert_eq!(b'*' ^ XOR_KEY, 0xae);
    }

    #[test]
    fn plaintext_detect() {
        let plain = b";comment\n*define\nmov %1,2\n";
        let text = detect_and_decode(plain).unwrap();
        assert!(text.contains("*define"));
    }

    #[test]
    fn xor_detect() {
        let plain = b";mode800\n*define\n";
        let encoded = encode_bytes(plain);
        let text = detect_and_decode(&encoded).unwrap();
        assert!(text.contains("*define"));
    }
}
