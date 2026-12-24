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
    // Decode the CP932 byte string to Unicode for the transcript row — the
    // comparator applies the same decode to the oracle's raw-byte rows, so
    // both sides compare in Unicode space. Row-structure bytes are escaped
    // first (text never legitimately contains newline/tab).
    let mut prelim = Vec::with_capacity(bytes.len());
    for &b in bytes {
        match b {
            // these cannot appear in cp932 trailing bytes (trail range starts
            // at 0x40 but excludes 0x09/0x0a control range), so escaping them
            // before decode is safe.
            0x0a => prelim.extend_from_slice(b"\\n"),
            0x09 => prelim.extend_from_slice(b"\\t"),
            _ => prelim.push(b),
        }
    }
    let (cow, _, _) = encoding_rs::SHIFT_JIS.decode(&prelim);
    cow.into_owned()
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
