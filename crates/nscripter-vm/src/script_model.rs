//! The script buffer model: byte offsets, labels, lines.
//!
//! The engine works over the *raw decoded byte buffer* (CP932 bytes), not a
//! UTF-8 string — positions must be byte offsets into that buffer because
//! save files and kidoku flags index by byte offset. We keep the buffer as
//! bytes and lex directly from it.
//!
//! Structure: NScripter scripts are byte streams, not line arrays. Tokens
//! are consumed by a cursor; `:` joins compound statements; newline
//! terminates. The define block runs first; execution then starts at the
//! `*start` label (or the first label after `*define`).

use nscripter_core::{NscripterError, Result};
use std::collections::HashMap;

#[derive(Clone)]
pub struct ScriptBuffer {
    /// Raw decoded script bytes (CP932).
    pub bytes: Vec<u8>,
    /// Label name (lowercase, without `*`) → byte offset just past the label line.
    pub labels: HashMap<String, usize>,
    /// Ordered labels for line/address introspection.
    pub label_order: Vec<(usize, String)>,
}

impl ScriptBuffer {
    /// Build the buffer from decoded CP932 script bytes, scanning labels.
    ///
    /// A label is a line whose first non-blank byte is `*`. The label name is
    /// the token following `*` (case-insensitive ASCII, plus `_`/digits).
    /// The label address is the position of the byte AFTER the newline that
    /// terminates the label line.
    pub fn new(bytes: Vec<u8>) -> ScriptBuffer {
        let mut labels = HashMap::new();
        let mut label_order = Vec::new();
        let mut pos = 0usize;
        let len = bytes.len();
        while pos < len {
            // scan to line start
            let line_start = pos;
            // find end of line
            let mut eol = pos;
            while eol < len && bytes[eol] != b'\n' {
                eol += 1;
            }
            let mut s = line_start;
            while s < eol && (bytes[s] == b' ' || bytes[s] == b'\t' || bytes[s] == b'\r') {
                s += 1;
            }
            if s < eol && bytes[s] == b'*' {
                // parse label name
                let mut n = s + 1;
                // labels may have a space after '*'
                while n < eol && (bytes[n] == b' ' || bytes[n] == b'\t') {
                    n += 1;
                }
                let name_start = n;
                while n < eol
                    && (bytes[n].is_ascii_alphanumeric() || bytes[n] == b'_')
                {
                    n += 1;
                }
                let name: String = bytes[name_start..n]
                    .iter()
                    .map(|b| (*b as char).to_ascii_lowercase())
                    .collect();
                let after = (eol + 1).min(len);
                if !name.is_empty() {
                    labels.entry(name.clone()).or_insert(after);
                    label_order.push((after, name));
                }
            }
            pos = eol + 1;
        }
        ScriptBuffer {
            bytes,
            labels,
            label_order,
        }
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Look up a label (with or without leading `*`); returns the byte offset.
    pub fn find_label(&self, name: &str) -> Result<usize> {
        let key = name
            .trim_start_matches('*')
            .trim()
            .to_ascii_lowercase();
        self.labels
            .get(&key)
            .copied()
            .ok_or_else(|| NscripterError::engine(format!("label not found: *{key}")))
    }

    /// Which label contains the byte offset — for debugging/introspection.
    pub fn label_at(&self, offset: usize) -> Option<&str> {
        let mut best: Option<&(usize, String)> = None;
        for entry in &self.label_order {
            if entry.0 <= offset {
                if best.is_none() || entry.0 > best.unwrap().0 {
                    best = Some(entry);
                }
            }
        }
        best.map(|e| e.1.as_str())
    }

    /// Compute the 1-based line number of a byte offset (diagnostics).
    pub fn line_of(&self, offset: usize) -> usize {
        let mut line = 1;
        for &b in self.bytes.iter().take(offset.min(self.bytes.len())) {
            if b == b'\n' {
                line += 1;
            }
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_scan() {
        let script = b";comment\n*define\nmov %1,2\n\n*start\nbg white,1\n*Start2\ntext\n";
        let sb = ScriptBuffer::new(script.to_vec());
        assert!(sb.labels.contains_key("define"));
        assert!(sb.labels.contains_key("start"));
        assert!(sb.labels.contains_key("start2")); // case-insensitive
        let pos = sb.find_label("*start").unwrap();
        assert_eq!(&sb.bytes[pos..pos + 9], b"bg white,");
    }
}
