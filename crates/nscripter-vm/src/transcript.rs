//! The transcript: the observable output stream the oracle harness diffs.
//!
//! Design: the engine emits structured rows — text displayed (with positions),
//! clickwait/newpage pauses, command-visible events (bg/lsp/print/sound),
//! label entries, variable writes for framework tracing. The oracle harness
//! captures the equivalent stream from the reference binary and the diff is
//! the regression gate.
//!
//! Row format (newline-separated, tab-delimited, UTF-8): the house evidence
//! convention from leaflegacy's drain-row protocol, applied to text.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum TranscriptEvent {
    /// A text token was emitted for display. `bytes` is the raw CP932 text
    /// (post variable substitution markers — variables recorded separately).
    Text { bytes: Vec<u8> },
    /// Clickwait (`@`) position hit — execution paused for input.
    Clickwait,
    /// Newpage (`\`) position hit.
    Newpage,
    /// A command executed (name + normalized argument rendering for the
    /// observable subset — filenames, effect numbers, wait times).
    Command { name: String, args: String },
    /// Label entered.
    Label { name: String },
    /// Engine halted (end command / EOF).
    End,
    /// Unknown command tolerated (the census tolerance tail).
    WarnUnknown { token: String },
    /// Select menu presented; records the option texts.
    Select { options: Vec<Vec<u8>> },
    /// Select resolved to this 1-based choice index.
    SelectChoice { index: i32 },
}

impl TranscriptEvent {
    /// Serialize as one transcript row.
    pub fn to_row(&self) -> String {
        match self {
            TranscriptEvent::Text { bytes } => {
                format!("text\t{}", escape_bytes(bytes))
            }
            TranscriptEvent::Clickwait => "clickwait".to_string(),
            TranscriptEvent::Newpage => "newpage".to_string(),
            TranscriptEvent::Command { name, args } => {
                format!("cmd\t{}\t{}", name, args)
            }
            TranscriptEvent::Label { name } => format!("label\t{}", name),
            TranscriptEvent::End => "end".to_string(),
            TranscriptEvent::WarnUnknown { token } => format!("warn-unknown\t{}", token),
            TranscriptEvent::Select { options } => {
                let opts: Vec<String> = options.iter().map(|o| escape_bytes(o)).collect();
                format!("select\t{}", opts.join("\x1f"))
            }
            TranscriptEvent::SelectChoice { index } => format!("select-choice\t{}", index),
        }
    }
}

fn escape_bytes(bytes: &[u8]) -> String {
    // lossy decode CP932 for transcript readability; the hash comparison uses
    // the exact bytes anyway via the hex digest column when needed.
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            out.push_str("\\n");
            i += 1;
        } else if b == b'\t' {
            out.push_str("\\t");
            i += 1;
        } else {
            // decode cp932 pair if two-byte
            if crate::lexer::is_two_byte(b) && i + 1 < bytes.len() {
                let pair = &bytes[i..i + 2];
                let (cow, _, _) = encoding_rs::SHIFT_JIS.decode(pair);
                out.push_str(&cow);
                i += 2;
            } else if b.is_ascii() {
                out.push(b as char);
                i += 1;
            } else {
                out.push_str(&format!("\\x{:02x}", b));
                i += 1;
            }
        }
    }
    out
}

/// The transcript sink — collects rows plus a running SHA-256 for the
/// evidence chain.
pub struct Transcript {
    pub rows: Vec<String>,
    pub events: Vec<TranscriptEvent>,
}

impl Transcript {
    pub fn new() -> Transcript {
        Transcript {
            rows: Vec::new(),
            events: Vec::new(),
        }
    }

    pub fn push(&mut self, event: TranscriptEvent) {
        self.rows.push(event.to_row());
        self.events.push(event);
    }

    pub fn digest(&self) -> String {
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        for row in &self.rows {
            h.update(row.as_bytes());
            h.update(b"\n");
        }
        format!("{:x}", h.finalize())
    }
}
