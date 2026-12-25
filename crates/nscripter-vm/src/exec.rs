//! The execution core: define-block setup + the game-loop interpreter.
//!
//! Execution model (behavioral reimplementation):
//!
//! - The script runs as a readToken/parseLine cycle. Tokens are consumed from
//!   a byte cursor; commands parse their arguments with readInt/readStr/
//!   readLabel and leave the cursor at the next token.
//! - `RET_SKIP_LINE` semantics: a failed `if` skips to end-of-line (the
//!   NScripter no-else control flow model — compound `:` statements after a
//!   failed `if` are skipped too, because they're on the same line).
//! - `break_flag` (for/next exit): when armed, every token is skipped until
//!   the matching `next` — text included.
//! - Labels fall through: reaching the end of one label continues into the
//!   next label in file order.
//! - `@` clickwait / `\` newpage inside text: text tokens carry wait
//!   positions. Execution pauses; the host (or the headless harness) feeds a
//!   click to continue.
//! - The define block executes once at startup: `*define` up to the first
//!   non-define label, then execution restarts at `*start` (or the label
//!   following `*define` — reference behavior is to continue falling through
//!   the file).
//!
//! Input model: the interpreter is pull-driven — `step()` runs until it needs
//! input (clickwait/btnwait/select/wait) or exhausts `max_steps`. The headless
//! harness feeds clicks; the interactive runtime feeds real input.

use crate::lexer::{is_two_byte, Lexer, VarType, END_COMMA};
use crate::script_model::ScriptBuffer;
use crate::transcript::{Transcript, TranscriptEvent};
use crate::vars::{Arrays, Variables};
use crate::visual_sink::{ImageRef, NullSink, VisualSink};
use nscripter_core::{NscripterError, Result};
use std::collections::HashMap;

/// Why execution suspended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Suspend {
    /// Clickwait `@` in text.
    Clickwait,
    /// Newpage `\` in text.
    Newpage,
    /// `wait`/`waittimer` — virtual-ms deadline.
    Wait { until_ms: u64 },
    /// `btnwait`/`spbtn` — button input required.
    ButtonWait,
    /// `select`/`csel` — a menu choice is required. Options are in `pending_select`.
    Select,
    /// Engine ended (`end` command or EOF).
    End,
    /// Step budget exhausted (harness control).
    Budget,
}

#[derive(Clone, Debug)]
pub struct SelectOption {
    pub text: Vec<u8>,
    pub label: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum NestMode {
    Label,
    For,
}

#[derive(Clone)]
struct NestFrame {
    mode: NestMode,
    return_pos: usize,
    /// for-loop state
    var_no: i32,
    to: i32,
    step: i32,
    /// body start position (after the for line)
    body_pos: usize,
}

/// Effect registration from the define block: effect number → builtin type,
/// duration ms, optional mask image.
#[derive(Clone, Debug)]
pub struct EffectDef {
    pub no: i32,
    pub effect_type: i32,
    pub duration_ms: i32,
    pub mask_file: Option<Vec<u8>>,
}

pub struct Machine<'a> {
    pub script: &'a ScriptBuffer,
    pub vars: Variables,
    pub arrays: Arrays,
    pub transcript: Transcript,
    lex: Lexer<'a>,
    nest: Vec<NestFrame>,
    break_flag: bool,
    /// define-mode execution in progress
    define_mode: bool,
    /// effect table
    pub effects: HashMap<i32, EffectDef>,
    pub window_effect: Option<EffectDef>,
    /// pending select options (valid when suspended in Select)
    pub pending_select: Vec<SelectOption>,
    /// destination variable for the in-flight btnwait
    pub pending_btn_dest: Option<crate::lexer::CurrentVariable>,
    /// deferred clickwait/newpage while a textgosub hook executes
    pub pending_text_wait: Option<Suspend>,
    /// the clickstr state of the most recent textgosub invocation:
    /// true when the wait was a newpage (`\`), false for clickwait (`@`).
    pub textgosub_is_newpage: bool,
    /// currently registered button numbers (btn commands since last btndef
    /// clear/reset). The harness input model depends on this: clicks resolve
    /// to the lowest registered button when buttons exist, plain-click 0
    /// otherwise — the same shape as the oracle's input injection.
    pub buttons: Vec<i32>,
    /// textgosub label, if armed
    pub textgosub_label: Option<String>,
    /// numalias resolution happens in vars; defsub user commands live here.
    user_funcs: HashMap<String, ()>,
    /// virtual clock ms (wait/waittimer are virtual-time)
    pub virtual_ms: u64,
    /// unknown-command tolerance log
    pub unknown_commands: Vec<String>,
    /// lines executed counter (harness statistics)
    pub steps: u64,
    /// Visual operations sink — the presentation seam. The transcript
    /// harness leaves the NullSink in place (zero behavioral change); the
    /// runtime installs its scene model here. Notifications are additive:
    /// transcript rows emit exactly as before regardless of sink type.
    pub visual: Box<dyn VisualSink>,
    /// english mode (`english` in the define block): `>`-led lines parse as
    /// 1byte proportional text, and string-sprite space stripping inverts.
    /// Backtick-led lines are 1byte in every language mode.
    pub english_mode: bool,
}

/// Execution outcome for one dispatch.
enum Outcome {
    /// Continue to next token.
    Continue,
    /// End of line reached.
    Eol,
    /// Skip the rest of the line (failed if / etc).
    SkipLine,
    /// Suspend execution (input/wait/end).
    Suspend(Suspend),
}

impl<'a> Machine<'a> {
    pub fn new(script: &'a ScriptBuffer) -> Machine<'a> {
        Machine {
            script,
            vars: Variables::new(),
            arrays: Arrays::new(),
            transcript: Transcript::new(),
            lex: Lexer::new(script, 0),
            nest: Vec::new(),
            break_flag: false,
            define_mode: true,
            effects: HashMap::new(),
            window_effect: None,
            pending_select: Vec::new(),
            pending_btn_dest: None,
            pending_text_wait: None,
            textgosub_is_newpage: false,
            buttons: Vec::new(),
            textgosub_label: None,
            user_funcs: HashMap::new(),
            virtual_ms: 0,
            unknown_commands: Vec::new(),
            steps: 0,
            visual: Box::new(NullSink),
            english_mode: false,
        }
    }

    /// Boot: position at `*define` if present, execute through the define
    /// block, then position at `*start` (or fall through the file).
    pub fn boot(&mut self) -> Result<Suspend> {
        let start = if let Ok(pos) = self.script.find_label("define") {
            pos
        } else {
            0
        };
        self.lex = Lexer::new(self.script, start);
        self.define_mode = true;
        // run the define block
        let r = self.run(Some(1_000_000));
        match r {
            Ok(Suspend::Budget) | Ok(Suspend::End) => {}
            Ok(other) => return Ok(other),
            Err(e) => return Err(e),
        }
        Ok(Suspend::End)
    }

    /// Run until suspension or budget exhaustion.
    pub fn run(&mut self, max_steps: Option<u64>) -> Result<Suspend> {
        let budget = max_steps.unwrap_or(u64::MAX);
        loop {
            self.steps += 1;
            if self.steps > budget {
                return Ok(Suspend::Budget);
            }
            if self.lex.next >= self.script.len() {
                self.transcript.push(TranscriptEvent::End);
                return Ok(Suspend::End);
            }
            match self.step_token()? {
                Outcome::Continue => {}
                Outcome::Eol => {}
                Outcome::SkipLine => {
                    self.skip_line();
                }
                Outcome::Suspend(s) => return Ok(s),
            }
        }
    }

    fn skip_line(&mut self) {
        // skip to just past the next newline
        let bytes = &self.script.bytes;
        let mut pos = self.lex.next;
        while pos < bytes.len() {
            if bytes[pos] == b'\n' {
                pos += 1;
                break;
            }
            pos += 1;
        }
        self.lex.next = pos;
    }

    /// Read one token at `next` and dispatch it.
    fn step_token(&mut self) -> Result<Outcome> {
        let bytes = &self.script.bytes;
        let mut pos = self.lex.next;
        // skip blank separators
        loop {
            let b = *bytes.get(pos).unwrap_or(&0);
            if b == b' ' || b == b'\t' || b == b'\r' {
                pos += 1;
            } else {
                break;
            }
        }
        self.lex.next = pos;
        if pos >= bytes.len() {
            return Ok(Outcome::Eol);
        }
        let ch = bytes[pos];

        // newline / colon / tilde separators
        if ch == b'\n' {
            self.lex.next = pos + 1;
            return Ok(Outcome::Eol);
        }
        if ch == b':' {
            self.lex.next = pos + 1;
            return Ok(Outcome::Continue);
        }
        if ch == b'~' {
            self.lex.next = pos + 1;
            return Ok(Outcome::Continue);
        }
        if ch == b';' {
            // comment to EOL
            let mut p = pos;
            while p < bytes.len() && bytes[p] != b'\n' {
                p += 1;
            }
            self.lex.next = if p < bytes.len() { p + 1 } else { p };
            return Ok(Outcome::Eol);
        }
        if ch == b'*' {
            // label definition line — skip to EOL, record in transcript
            let mut p = pos + 1;
            while p < bytes.len() && bytes[p] != b'\n' {
                p += 1;
            }
            let label_line = String::from_utf8_lossy(&bytes[pos + 1..p]).to_string();
            let name = label_line.trim().to_ascii_lowercase();
            if name == "define" {
                self.define_mode = true;
            } else if self.define_mode {
                // first non-define label ends define mode
                self.define_mode = false;
            }
            if !self.define_mode {
                self.transcript.push(TranscriptEvent::Label { name });
            }
            self.lex.next = if p < bytes.len() { p + 1 } else { p };
            return Ok(Outcome::Eol);
        }

        // break_flag skipping: skip everything except `next`
        if self.break_flag && !self.is_command_at(pos, "next") {
            if ch == b'\n' {
                self.lex.next = pos + 1;
                return Ok(Outcome::Eol);
            }
            // skip this token: if text, to EOL; if command word, skip the word
            self.skip_one_token(pos);
            return Ok(Outcome::Continue);
        }

        // command?
        if ch.is_ascii_alphabetic() || ch == b'_' {
            return self.dispatch_command(pos);
        }

        // otherwise: text
        self.dispatch_text(pos)
    }

    fn is_command_at(&self, pos: usize, name: &str) -> bool {
        let bytes = &self.script.bytes;
        let nb = name.as_bytes();
        if pos + nb.len() > bytes.len() {
            return false;
        }
        for (i, &b) in nb.iter().enumerate() {
            if (bytes[pos + i] as char).to_ascii_lowercase() != b as char {
                return false;
            }
        }
        // next byte must not be word char
        let after = bytes.get(pos + nb.len()).copied().unwrap_or(0);
        !(after.is_ascii_alphanumeric() || after == b'_')
    }

    fn skip_one_token(&mut self, pos: usize) {
        let bytes = &self.script.bytes;
        let ch = bytes[pos];
        let mut p = pos;
        if ch.is_ascii_alphabetic() || ch == b'_' {
            while p < bytes.len()
                && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_')
            {
                p += 1;
            }
            // skip args crudely to EOL — safe because break skipping discards semantics
            while p < bytes.len() && bytes[p] != b'\n' {
                // stop at ':' compound separator? the reference skipToken is
                // token-granular; for break-skip we can afford line-granular
                // since `next` detection uses is_command_at per token.
                if bytes[p] == b':' {
                    break;
                }
                p += 1;
            }
        } else {
            // text or other: to EOL
            while p < bytes.len() && bytes[p] != b'\n' {
                p += 1;
            }
        }
        self.lex.next = p;
    }

    // ------------------------------------------------------------------
    // Text tokens
    // ------------------------------------------------------------------

    fn dispatch_text(&mut self, pos: usize) -> Result<Outcome> {
        let bytes = &self.script.bytes;
        let mut p = pos;
        let mut out: Vec<u8> = Vec::new();
        let mut wait: Option<Suspend> = None;
        let len = bytes.len();
        // END_1BYTE_CHAR parity (ENABLE_1BYTE_CHAR oracle build): a text token
        // is proportional when
        //   - the line is backtick-led (every language mode), or
        //   - english_mode is armed (the define-section `english` command) —
        //     this covers both `>`-led lines and ordinary text lines, which
        //     the reference flags END_1BYTE_CHAR wholesale in english mode.
        // Detected once at the leading byte; the backtick itself is consumed
        // below without emission.
        let one_byte = bytes.get(pos) == Some(&b'`') || self.english_mode;
        'outer: while p < len {
            let ch = bytes[p];
            if ch == b'\n' || ch == 0 {
                break;
            }
            if is_two_byte(ch) {
                out.push(ch);
                p += 1;
                if p >= len {
                    break;
                }
                out.push(bytes[p]);
                p += 1;
                continue;
            }
            match ch {
                b'%' | b'?' => {
                    // embedded int variable in text: substitute its value
                    self.lex.next = p;
                    let save_end = self.lex.end_status;
                    let (no, indices, isarr) = if ch == b'%' {
                        let (no, np) = self.lex.parse_int(p + 1, &mut self.vars, &self.arrays)?;
                        (no, vec![], false)
                    } else {
                        let (no, idx, np) =
                            self.lex.parse_array(p, &mut self.vars, &self.arrays)?;
                        let _ = np;
                        (no, idx, true)
                    };
                    let val = if isarr {
                        self.arrays.get(no, &indices, 0).unwrap_or(0)
                    } else {
                        self.vars.get_int(no)
                    };
                    // recompute end of variable token properly by scanning
                    let mut q = p + 1;
                    if ch == b'%' {
                        // % then int expression — the reference reads a plain
                        // int here, not an expression
                        q = scan_plain_int(bytes, q);
                    } else {
                        q = scan_array_ref(bytes, q, &self.vars, &self.arrays, self.script);
                    }
                    p = q;
                    out.extend_from_slice(val.to_string().as_bytes());
                    let _ = save_end;
                }
                b'$' => {
                    // embedded string variable
                    let mut q = p + 1;
                    let (no, _np) = self
                        .lex
                        .parse_int(q, &mut self.vars, &self.arrays)
                        .unwrap_or((0, q));
                    q = scan_plain_int(bytes, q);
                    p = q;
                    let s = self.vars.get_str(no).to_vec();
                    out.extend_from_slice(&s);
                }
                b'>' if self.english_mode && p == pos => {
                    // english-mode `>`-led line: the angle bracket is a mode
                    // marker, not text — consume it and emit the remainder
                    // literally (tabs stripped, per the reference reader).
                    p += 1;
                    while p < len && bytes[p] != b'\n' {
                        let cb = bytes[p];
                        if cb == b'@' || cb == b'\\' {
                            break;
                        }
                        if cb == b'\t' {
                            p += 1;
                            continue;
                        }
                        if is_two_byte(cb) && p + 1 < len {
                            out.push(cb);
                            out.push(bytes[p + 1]);
                            p += 2;
                        } else {
                            out.push(cb);
                            p += 1;
                        }
                    }
                    continue;
                }
                b'`' => {
                    // english-mode literal text. The leading backtick marks
                    // the line as english-mode; there is usually no closing
                    // backtick. `@` and `\` inside remain clickwait/newpage
                    // controls (patch 0004 documents markers-as-controls) —
                    // the scan must stop at them so they trigger.
                    p += 1;
                    while p < len && bytes[p] != b'\n' {
                        let cb = bytes[p];
                        if cb == b'@' || cb == b'\\' {
                            break;
                        }
                        if cb == b'`' {
                            // a second backtick toggles OUT of english literal
                            // mode for the rest of the line; consume it and
                            // return to normal scanning
                            p += 1;
                            break;
                        }
                        if is_two_byte(cb) && p + 1 < len {
                            out.push(cb);
                            out.push(bytes[p + 1]);
                            p += 2;
                        } else {
                            out.push(cb);
                            p += 1;
                        }
                    }
                    continue;
                }
                b'@' => {
                    // clickwait: emit accumulated text first, then suspend.
                    wait = Some(Suspend::Clickwait);
                    p += 1;
                    break 'outer;
                }
                b'\\' => {
                    wait = Some(Suspend::Newpage);
                    p += 1;
                    break 'outer;
                }
                b'!' => {
                    // inline commands (!s/!sd/!w<ms>/!d<ms>) are part of the
                    // raw text token in the reference engine's string buffer —
                    // the oracle logs them inside text rows, so parity demands
                    // they remain in the emitted text bytes here. Their timing
                    // semantics belong to the runtime's typewriter layer.
                    let (_tok, np) = scan_inline_command(bytes, p);
                    if np > p + 1 {
                        out.extend_from_slice(&bytes[p..np]);
                        p = np;
                    } else {
                        out.push(ch);
                        p += 1;
                    }
                }
                _ => {
                    out.push(ch);
                    p += 1;
                }
            }
        }

        if !out.is_empty() {
            self.emit_text_prop(&out, one_byte)?;
        }
        // newline consumption
        if p < len && bytes[p] == b'\n' {
            p += 1;
        }
        self.lex.next = p;

        if let Some(w) = wait {
            // the visual sink learns about the wait at scan time regardless
            // of which execution path resolves it — the text window's
            // page-turn semantics are presentation-layer state, and the
            // textgosub hook path (narcissu's backlog hook) must not bypass
            // them.
            match w {
                Suspend::Clickwait => self.visual.clickwait(),
                Suspend::Newpage => self.visual.newpage(),
                _ => {}
            }
            // textgosub: when armed, clickwait/newpage first gosubs into the
            // textgosub label (the lookback/backlog logging hook) before the
            // wait resolves. The gosub frame returns to the wait position.
            if let Some(tg) = self.textgosub_label.clone() {
                if let Ok(tpos) = self.script.find_label(&tg) {
                    self.nest.push(NestFrame {
                        mode: NestMode::Label,
                        return_pos: self.lex.next,
                        var_no: 0,
                        to: 0,
                        step: 0,
                        body_pos: 0,
                    });
                    self.lex.next = tpos;
                    // remember the pending wait so it fires when the gosub returns
                    self.textgosub_is_newpage = w == Suspend::Newpage;
                    self.pending_text_wait = Some(w.clone());
                    return Ok(Outcome::Continue);
                }
            }
            match w {
                Suspend::Clickwait => {
                    self.transcript.push(TranscriptEvent::Clickwait);
                    return Ok(Outcome::Suspend(Suspend::Clickwait));
                }
                Suspend::Newpage => {
                    self.transcript.push(TranscriptEvent::Newpage);
                    return Ok(Outcome::Suspend(Suspend::Newpage));
                }
                _ => unreachable!(),
            }
        }
        Ok(Outcome::Eol)
    }

    fn emit_text(&mut self, bytes: &[u8]) -> Result<()> {
        self.emit_text_prop(bytes, false)
    }

    fn emit_text_prop(&mut self, bytes: &[u8], proportional: bool) -> Result<()> {
        // textgosub hook: if armed, text emission routes through the gosub —
        // the runtime surface concern; the transcript records the text
        // regardless since the oracle sees the same displayed glyphs.
        self.visual.text_prop(bytes, proportional);
        self.transcript.push(TranscriptEvent::Text {
            bytes: bytes.to_vec(),
        });
        Ok(())
    }

    // ------------------------------------------------------------------
    // Command dispatch
    // ------------------------------------------------------------------

    fn dispatch_command(&mut self, pos: usize) -> Result<Outcome> {
        let bytes = &self.script.bytes;
        let mut p = pos;
        let mut word = String::new();
        while p < bytes.len() && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_') {
            word.push((bytes[p] as char).to_ascii_lowercase());
            p += 1;
        }
        self.lex.next = p;

        // Transcript shape parity with the oracle: every LUT-dispatched
        // command emits a `cmd` row. Most commands emit through their handler
        // (consume_generic_args or a dedicated implementation); the VM-core
        // commands below are silent in their handlers, so emit bare rows for
        // them here at dispatch time.
        const SILENT_CORE: &[&str] = &[
            "mov", "movl", "mov3", "mov4", "mov5", "mov6", "mov7", "mov8", "mov9",
            "mov10", "add", "sub", "mul", "div", "mod", "inc", "dec", "len", "mid",
            "itoa", "itoa2", "split", "goto", "gosub", "return", "if", "notif",
            "jumpf", "jumpb", "for", "next", "break", "end", "quit", "reset",
        ];
        if SILENT_CORE.contains(&word.as_str()) {
            self.transcript.push(TranscriptEvent::Command {
                name: word.clone(),
                args: String::new(),
            });
        }

        macro_rules! args_int {
            () => {
                self.lex.read_int(&mut self.vars, &self.arrays)?
            };
        }
        macro_rules! args_str {
            () => {
                self.lex.read_str(&mut self.vars, &self.arrays)?
            };
        }

        match word.as_str() {
            // ---------- VM core: variables ----------
            "mov" | "movl" | "mov3" | "mov4" | "mov5" | "mov6" | "mov7" | "mov8"
            | "mov9" | "mov10" => {
                let count = if word == "movl" {
                    -1i32
                } else if word == "mov" {
                    1
                } else {
                    word[3..].parse().unwrap_or(1)
                };
                self.cmd_mov(count)?;
                Ok(Outcome::Continue)
            }
            "add" => {
                // readVariable destination; int: %x += val; str: append
                let dest = self.read_var_ref()?;
                match dest.vtype {
                    VarType::Int | VarType::Array => {
                        let cur = self.get_var_int(&dest);
                        let v = args_int!();
                        self.set_var_int(&dest, cur.wrapping_add(v), 0);
                    }
                    VarType::Str => {
                        let val = args_str!();
                        let mut cur = self.vars.get_str(dest.var_no).to_vec();
                        cur.extend_from_slice(&val);
                        self.vars.set_str(dest.var_no, &cur);
                    }
                    _ => return Err(NscripterError::engine("add: no variable")),
                }
                Ok(Outcome::Continue)
            }
            "sub" | "mul" | "div" | "mod" => {
                let dest = self.read_var_ref()?;
                let cur = self.get_var_int(&dest);
                let v = args_int!();
                let r = match word.as_str() {
                    "sub" => cur.wrapping_sub(v),
                    "mul" => cur.wrapping_mul(v),
                    "div" => {
                        if v == 0 { 0 } else { cur.wrapping_div(v) }
                    }
                    _ => {
                        if v == 0 { 0 } else { cur.wrapping_rem(v) }
                    }
                };
                self.set_var_int(&dest, r, 0);
                Ok(Outcome::Continue)
            }
            "inc" => {
                let dest = self.read_var_ref()?;
                let cur = self.get_var_int(&dest);
                self.set_var_int(&dest, cur.wrapping_add(1), 0);
                Ok(Outcome::Continue)
            }
            "dec" => {
                let dest = self.read_var_ref()?;
                let cur = self.get_var_int(&dest);
                self.set_var_int(&dest, cur.wrapping_sub(1), 0);
                Ok(Outcome::Continue)
            }
            "len" => {
                let cv = self.read_var_ref()?;
                let s = args_str!();
                self.set_var_int(&cv, s.len() as i32, 0);
                Ok(Outcome::Continue)
            }
            "mid" => {
                // mid $dst, src, start, len — byte oriented
                self.lex.read_str(&mut self.vars, &self.arrays)?;
                if self.lex.current_variable.vtype != VarType::Str {
                    return Err(NscripterError::engine("mid: no string variable"));
                }
                let no = self.lex.current_variable.var_no;
                let src = self.lex.read_str(&mut self.vars, &self.arrays)?;
                let start = self.lex.read_int(&mut self.vars, &self.arrays)? as usize;
                let len = self.lex.read_int(&mut self.vars, &self.arrays)? as usize;
                let mut out = Vec::new();
                if start < src.len() {
                    let end = (start + len).min(src.len());
                    out.extend_from_slice(&src[start..end]);
                }
                self.vars.set_str(no, &out);
                Ok(Outcome::Continue)
            }
            "itoa" | "itoa2" => {
                // itoa $dst, int — stringify
                let cv = self.read_var_ref()?;
                let v = args_int!();
                self.set_var_str(&cv, v.to_string().as_bytes());
                Ok(Outcome::Continue)
            }
            "split" => {
                // split string manipulation — rare in core, implement basic form:
                // split $src, "sep", $a, $b, ... — parse and split
                let src = args_str!();
                let sep = args_str!();
                // read remaining str destinations until no comma
                let mut parts: Vec<Vec<u8>> = Vec::new();
                if sep.is_empty() {
                    for &b in &src {
                        parts.push(vec![b]);
                    }
                } else {
                    let mut cur = Vec::new();
                    let mut i = 0;
                    while i < src.len() {
                        if i + sep.len() <= src.len() && &src[i..i + sep.len()] == sep.as_slice() {
                            parts.push(std::mem::take(&mut cur));
                            i += sep.len();
                        } else {
                            cur.push(src[i]);
                            i += 1;
                        }
                    }
                    parts.push(cur);
                }
                let mut idx = 0;
                while self.lex.end_status & END_COMMA != 0 && idx < parts.len() {
                    // read destination variable
                    let save_next = self.lex.next;
                    let _ = save_next;
                    let cv = self.read_var_ref()?;
                    if cv.vtype == VarType::None {
                        break;
                    }
                    self.set_var_str(&cv, &parts[idx]);
                    idx += 1;
                }
                // zero-fill remaining destinations
                while self.lex.end_status & END_COMMA != 0 {
                    let cv = self.read_var_ref()?;
                    if cv.vtype == VarType::None {
                        break;
                    }
                    self.set_var_str(&cv, b"");
                }
                Ok(Outcome::Continue)
            }

            // ---------- control flow ----------
            "goto" => {
                let label = args_str!();
                let pos = self.script.find_label(&String::from_utf8_lossy(&label))?;
                self.lex.next = pos;
                Ok(Outcome::Continue)
            }
            "gosub" => {
                let label = args_str!();
                let lstr = String::from_utf8_lossy(&label).to_string();
                let pos = self.script.find_label(&lstr)?;
                self.nest.push(NestFrame {
                    mode: NestMode::Label,
                    return_pos: self.lex.next,
                    var_no: 0,
                    to: 0,
                    step: 0,
                    body_pos: 0,
                });
                self.lex.next = pos;
                Ok(Outcome::Continue)
            }
            "return" => {
                // reference semantics: return reads an optional trailing
                // argument. If it's a `*label` literal, execution jumps there
                // INSTEAD of returning to the caller; otherwise (or bare
                // return) the gosub frame pops and execution resumes at the
                // return position. For-frames are closed implicitly.
                //
                // Peek: is there a `*` label argument before EOL?
                let save_next = self.lex.next;
                let pos = self.skip_spaces_from(self.lex.next);
                let b = *self.script.bytes.get(pos).unwrap_or(&0);
                let mut jump_label: Option<String> = None;
                if b == b'*' {
                    if let Ok(lbl) = self.lex.read_str(&mut self.vars, &self.arrays) {
                        let s = String::from_utf8_lossy(&lbl).to_string();
                        if s.starts_with('*') {
                            jump_label = Some(s.trim_start_matches('*').to_string());
                        }
                    }
                }
                let mut popped: Option<usize> = None;
                while let Some(frame) = self.nest.pop() {
                    if frame.mode == NestMode::Label {
                        popped = Some(frame.return_pos);
                        break;
                    }
                }
                if let Some(label) = jump_label {
                    if let Ok(pos) = self.script.find_label(&label) {
                        self.lex.next = pos;
                        return Ok(Outcome::Continue);
                    }
                }
                if let Some(ret) = popped {
                    let _ = save_next;
                    self.lex.next = ret;
                    // textgosub hooks consume the clickwait/newpage themselves
                    // (their own textbtnwait IS the wait) — no deferred wait
                    // fires after the hook returns.
                    self.pending_text_wait.take();
                    return Ok(Outcome::Continue);
                }
                // return with empty stack ends execution
                self.transcript.push(TranscriptEvent::End);
                Ok(Outcome::Suspend(Suspend::End))
            }
            "if" | "notif" => {
                let if_flag = word == "if";
                let passes = self.eval_if(if_flag)?;
                if passes {
                    Ok(Outcome::Continue)
                } else {
                    Ok(Outcome::SkipLine)
                }
            }
            "jumpf" => {
                // forward to next newline
                self.skip_line();
                Ok(Outcome::Eol)
            }
            "jumpb" => {
                // back to the label header of the current label region:
                // reference semantics — re-scan backwards to the most recent
                // label definition. Implement via label_at.
                let cur = self.lex.next;
                if let Some(name) = self.script.label_at(cur) {
                    if let Ok(pos) = self.script.find_label(name) {
                        self.lex.next = pos;
                        return Ok(Outcome::Continue);
                    }
                }
                // fallback: top of file
                self.lex.next = 0;
                Ok(Outcome::Continue)
            }
            "for" => {
                self.cmd_for()?;
                Ok(Outcome::Continue)
            }
            "next" => {
                self.cmd_next()?;
                Ok(Outcome::Continue)
            }
            "break" => {
                self.break_flag = true;
                Ok(Outcome::Continue)
            }
            "end" | "quit" => {
                self.transcript.push(TranscriptEvent::End);
                Ok(Outcome::Suspend(Suspend::End))
            }
            "reset" => {
                // restart at *start — simplified: reset execution position
                if let Ok(pos) = self.script.find_label("start") {
                    self.lex.next = pos;
                    self.nest.clear();
                }
                Ok(Outcome::Continue)
            }

            // ---------- timing ----------
            "wait" => {
                let ms = args_int!();
                let until = self.virtual_ms + ms.max(0) as u64;
                self.virtual_ms = until; // headless virtual time advances instantly
                self.transcript.push(TranscriptEvent::Command {
                    name: "wait".to_string(),
                    args: ms.to_string(),
                });
                Ok(Outcome::Suspend(Suspend::Wait { until_ms: until }))
            }
            "waittimer" => {
                let target = args_int!();
                self.transcript.push(TranscriptEvent::Command {
                    name: "waittimer".to_string(),
                    args: target.to_string(),
                });
                Ok(Outcome::Continue)
            }
            "resettimer" | "gettimer" => {
                if word == "gettimer" {
                    let cv = self.read_var_ref()?;
                    self.set_var_int(&cv, self.virtual_ms as i32, 0);
                } else {
                    self.virtual_ms = 0;
                }
                // both are LUT-dispatched commands: the oracle logs a row for
                // each, so transcript parity demands rows here (they are not
                // part of the silent VM core).
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: String::new(),
                });
                Ok(Outcome::Continue)
            }

            // ---------- visual surface (command events) ----------
            "bg" => {
                // bg file,effect[,duration] — like print, an optional
                // duration override trails the effect number (Tsuki
                // `bg "bg_000.jpg",0,0`); dropping it lexes the orphan as
                // a spurious text token.
                let file = args_str!();
                let effect = if self.lex.end_status & END_COMMA != 0 {
                    args_int!()
                } else {
                    self.lex.read_int(&mut self.vars, &self.arrays).unwrap_or(1)
                };
                let mut extra = String::new();
                if self.lex.end_status & END_COMMA != 0 {
                    let duration = self
                        .lex
                        .read_int(&mut self.vars, &self.arrays)
                        .unwrap_or(0);
                    extra = format!(",{duration}");
                }
                let imgref = ImageRef::parse(&file);
                self.visual.bg(&imgref);
                self.transcript.push(TranscriptEvent::Command {
                    name: "bg".to_string(),
                    args: format!("{}\t{}{}", escape_ascii(&file), effect, extra),
                });
                Ok(Outcome::Continue)
            }
            "print" => {
                // print effect[,duration] — the optional second argument is
                // a duration override. Both are plain ints; leaving the
                // duration unconsumed lexes it as a spurious text token (the
                // Tsuki `print 10,500` divergence).
                let effect = args_int!();
                let mut duration_opt = None;
                let mut render = effect.to_string();
                if self.lex.end_status & END_COMMA != 0 {
                    let duration = args_int!();
                    duration_opt = Some(duration);
                    render.push(',');
                    render.push_str(&duration.to_string());
                }
                self.visual.print(effect, duration_opt);
                self.transcript.push(TranscriptEvent::Command {
                    name: "print".to_string(),
                    args: render,
                });
                Ok(Outcome::Continue)
            }
            // ---------- sprite surface: dedicated parsers feeding the visual sink ----------
            "lsp" | "lsph" => {
                // lsp no,file,x,y — the workhorse sprite load
                let no = args_int!();
                let file = args_str!();
                let x = if self.lex.end_status & END_COMMA != 0 { args_int!() } else { 0 };
                let y = if self.lex.end_status & END_COMMA != 0 { args_int!() } else { 0 };
                let imgref = ImageRef::parse(&file);
                self.visual.lsp(no, &imgref, x, y, word == "lsph");
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: format!("{},{},{},{}", no, escape_ascii(&file), x, y),
                });
                Ok(Outcome::Continue)
            }
            "lsp2" => {
                let no = args_int!();
                let file = args_str!();
                let x = if self.lex.end_status & END_COMMA != 0 { args_int!() } else { 0 };
                let y = if self.lex.end_status & END_COMMA != 0 { args_int!() } else { 0 };
                let imgref = ImageRef::parse(&file);
                self.visual.lsp2(no, &imgref, x, y);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: format!("{},{},{},{}", no, escape_ascii(&file), x, y),
                });
                Ok(Outcome::Continue)
            }
            "vsp" | "vsp2" => {
                let no = args_int!();
                let vis = if self.lex.end_status & END_COMMA != 0 { args_int!() } else { 0 };
                self.visual.vsp(no, vis != 0);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: format!("{no},{vis}"),
                });
                Ok(Outcome::Continue)
            }
            "csp" | "csp2" => {
                let no = args_int!();
                self.visual.csp(no);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: no.to_string(),
                });
                Ok(Outcome::Continue)
            }
            "cell" => {
                let no = args_int!();
                let cell = if self.lex.end_status & END_COMMA != 0 { args_int!() } else { 0 };
                self.visual.cell(no, cell);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: format!("{no},{cell}"),
                });
                Ok(Outcome::Continue)
            }
            "amsp" | "amsp2" => {
                // amsp no,x,y[,alpha] — narcissu's amsp 0,%x,%y,255 carries
                // the alpha write; a 3-arg parse orphans it as text.
                let no = args_int!();
                let x = if self.lex.end_status & END_COMMA != 0 { args_int!() } else { 0 };
                let y = if self.lex.end_status & END_COMMA != 0 { args_int!() } else { 0 };
                let mut alpha = None;
                if self.lex.end_status & END_COMMA != 0 {
                    alpha = Some(self.lex.read_int(&mut self.vars, &self.arrays).unwrap_or(255));
                }
                self.visual.amsp(no, x, y);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: format!("{no},{x},{y}"),
                });
                let _ = alpha;
                Ok(Outcome::Continue)
            }
            "msp" | "msp2" => {
                let no = args_int!();
                let dx = if self.lex.end_status & END_COMMA != 0 { args_int!() } else { 0 };
                let dy = if self.lex.end_status & END_COMMA != 0 { args_int!() } else { 0 };
                // msp can likewise carry trailing alpha in some forms
                if self.lex.end_status & END_COMMA != 0 {
                    let _ = self.lex.read_int(&mut self.vars, &self.arrays);
                }
                self.visual.msp(no, dx, dy);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: format!("{no},{dx},{dy}"),
                });
                Ok(Outcome::Continue)
            }
            "cl" => {
                // cl l|c|r|a[,effect] — plane letter is a bareword
                let pos = self.skip_spaces_from(self.lex.next);
                let plane = *self.script.bytes.get(pos).unwrap_or(&0);
                // consume the bareword token
                let mut p = pos;
                while p < self.script.len()
                    && (self.script.bytes[p].is_ascii_alphanumeric() || self.script.bytes[p] == b'_')
                {
                    p += 1;
                }
                self.lex.next = self.lex.check_comma(p);
                let effect = if self.lex.end_status & END_COMMA != 0 {
                    self.lex.read_int(&mut self.vars, &self.arrays).unwrap_or(0)
                } else {
                    0
                };
                self.visual.cl(plane, effect);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: format!("{},{effect}", plane as char),
                });
                Ok(Outcome::Continue)
            }
            "ld" => {
                // ld l|c|r,file,effect
                let pos = self.skip_spaces_from(self.lex.next);
                let plane = *self.script.bytes.get(pos).unwrap_or(&0);
                let mut p = pos;
                while p < self.script.len()
                    && (self.script.bytes[p].is_ascii_alphanumeric() || self.script.bytes[p] == b'_')
                {
                    p += 1;
                }
                self.lex.next = self.lex.check_comma(p);
                let file = args_str!();
                let effect = if self.lex.end_status & END_COMMA != 0 {
                    self.lex.read_int(&mut self.vars, &self.arrays).unwrap_or(0)
                } else {
                    0
                };
                let imgref = ImageRef::parse(&file);
                self.visual.ld(plane, &imgref, effect);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: format!("{},{},{}", plane as char, escape_ascii(&file), effect),
                });
                Ok(Outcome::Continue)
            }
            "spclclk" | "spreload" | "sp_rgb_gradation"
            | "getspsize" | "getsppos" | "getspmode" | "spstr" => {
                self.consume_generic_args(&word)?;
                Ok(Outcome::Continue)
            }
            "exbtn" => {
                // exbtn btn-no,sprite-no,"cellstr"[,voice] — a sprite-button
                // registration: the FIRST argument is a button number that
                // btnwait can resolve to, exactly like `btn` regions. The
                // oracle's input injection activates the lowest registered
                // button; exbtn-registered numbers are part of that set
                // (Tsuki's title menu is entirely exbtn-driven).
                let pos = self.skip_spaces_from(self.lex.next);
                self.lex.next = pos;
                let b = *self.script.bytes.get(pos).unwrap_or(&0);
                if b.is_ascii_digit() || b == b'-' || b == b'%' || b == b'?' {
                    if let Ok(no) = self.lex.read_int(&mut self.vars, &self.arrays) {
                        if no > 0 && !self.buttons.contains(&no) {
                            self.buttons.push(no);
                        }
                        // consume the remaining arguments generically but
                        // without re-reading arg 1: render and continue
                        let mut render = no.to_string();
                        while self.lex.end_status & END_COMMA != 0 {
                            let p2 = self.skip_spaces_from(self.lex.next);
                            self.lex.next = p2;
                            let b2 = *self.script.bytes.get(p2).unwrap_or(&0);
                            if b2 == 0 || b2 == b'\n' || b2 == b':' {
                                break;
                            }
                            if b2 == b'"' || b2 == b'`' || b2 == b'$' || b2 == b'#' || b2 == b'*' || b2 == b'(' {
                                if let Ok(s) = self.lex.read_str(&mut self.vars, &self.arrays) {
                                    render.push(',');
                                    render.push_str(&escape_ascii(&s));
                                    continue;
                                }
                                break;
                            }
                            if let Ok(v) = self.lex.read_int(&mut self.vars, &self.arrays) {
                                render.push(',');
                                render.push_str(&v.to_string());
                                continue;
                            }
                            break;
                        }
                        self.transcript.push(TranscriptEvent::Command {
                            name: "exbtn".to_string(),
                            args: render,
                        });
                        return Ok(Outcome::Continue);
                    }
                }
                self.consume_generic_args(&word)?;
                Ok(Outcome::Continue)
            }
            "exbtn_d" => {
                // exbtn_d "cellstr" — defines the sprite-button cells; not
                // itself a registration. Generic consume.
                self.consume_generic_args(&word)?;
                Ok(Outcome::Continue)
            }

            // ---------- sound surface (command events) ----------
            "dwave" | "dwavestop" | "dwaveloop" | "dwaveplay" | "dwaveplayloop"
            | "wave" | "waveloop" | "wavestop" | "bgm" | "mp3" | "mp3loop"
            | "mp3stop" | "mp3fadein" | "mp3fadeout" | "music" | "stop" | "play"
            | "playstop" | "loopbgm" | "loopbgmstop" | "sevol" | "musicvol"
            | "voicevol" | "defvoicevol" | "defsevol" | "defmp3vol" | "getvoicevol"
            | "mp3vol" | "getsevol" | "getmp3vol" | "midi" | "midistop"
            | "chvol" | "checkpage" => {
                self.consume_sound_args(&word)?;
                Ok(Outcome::Continue)
            }

            // ---------- text/display config ----------
            "setwindow" => {
                // setwindow x,y,lines_x,lines_y, font_w,font_h, speed,bold?,
                // shadow?,rubylocate?,chrome?, ":a;chrome.jpg",chrome_x,chrome_y
                // — corpus shape: 11 ints, tagged string, 2 ints. Parse
                // leniently: consume ints while commas continue, then an
                // optional string + trailing ints.
                let mut ints = Vec::new();
                let mut chrome = Vec::new();
                let mut cx = 0;
                let mut cy = 0;
                for _ in 0..16 {
                    let pos = self.skip_spaces_from(self.lex.next);
                    self.lex.next = pos;
                    let b = *self.script.bytes.get(pos).unwrap_or(&0);
                    // hard terminators: newline/colon/comment end the command
                    if b == 0 || b == b'\n' || b == b':' || b == b';' {
                        break;
                    }
                    if b == b'"' || b == b'`' {
                        if let Ok(s) = self.lex.read_str(&mut self.vars, &self.arrays) {
                            chrome = s;
                            // trailing chrome offsets
                            if self.lex.end_status & END_COMMA != 0 {
                                cx = self.lex.read_int(&mut self.vars, &self.arrays).unwrap_or(0);
                            }
                            if self.lex.end_status & END_COMMA != 0 {
                                cy = self.lex.read_int(&mut self.vars, &self.arrays).unwrap_or(0);
                            }
                        }
                        break;
                    }
                    // color literal `#rrggbb` — a valid trailing argument in
                    // some define-block forms; consume as a string term
                    if b == b'#' {
                        if let Ok(_s) = self.lex.read_str(&mut self.vars, &self.arrays) {
                            // consumed; continue checking comma continuation
                        }
                    } else if b.is_ascii_digit() || b == b'-' || b == b'%' || b == b'?' {
                        if let Ok(v) = self.lex.read_int(&mut self.vars, &self.arrays) {
                            ints.push(v);
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                    if self.lex.end_status & END_COMMA == 0 {
                        break;
                    }
                }
                let imgref = ImageRef::parse(&chrome);
                self.visual.setwindow(&ints, &imgref, cx, cy);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: ints.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(","),
                });
                Ok(Outcome::Continue)
            }
            "textspeed" => {
                let v = args_int!();
                self.visual.textspeed(v);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: v.to_string(),
                });
                Ok(Outcome::Continue)
            }
            "erasetextwindow" => {
                let v = args_int!();
                self.visual.erasetextwindow(v);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: v.to_string(),
                });
                Ok(Outcome::Continue)
            }
            "locate" => {
                let x = args_int!();
                let y = if self.lex.end_status & END_COMMA != 0 { args_int!() } else { 0 };
                self.visual.locate(x, y);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: format!("{x},{y}"),
                });
                Ok(Outcome::Continue)
            }
            "textcolor" => {
                let c = args_str!();
                let rgb = parse_color(&c);
                self.visual.textcolor(rgb);
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: escape_ascii(&c),
                });
                Ok(Outcome::Continue)
            }
            "setwindow2" | "setwindow3" | "windoweffect" | "menusetwindow"
            | "defaultspeed" | "textspeeddefault"
            | "textclear" | "texton" | "textoff" | "texthide"
            | "textshow" | "setcursor" | "getcursor" | "getcursorpos" | "getcursorpos2"
            | "indent" | "tateyoko" | "rubyon" | "rubyoff" | "roff" | "clickstr"
            | "windowback" | "windowchip" | "shadedistance" | "underline" | "zenkakko"
            | "kinsoku" | "setkinsoku" | "linepage" | "pagetag" | "humanz"
            | "selectcolor" | "menuselectcolor" | "lookbackcolor" => {
                self.consume_generic_args(&word)?;
                Ok(Outcome::Continue)
            }

            // cmp %dest,lhs,rhs — three-way comparison writing -1/0/1 into
            // the destination variable. Numeric or string comparison by
            // operand shape. Binary Pot's system-screen framework routes
            // almost all branching through cmp+if chains.
            "cmp" => {
                let dest = self.read_var_ref()?;
                // detect string comparison by the lhs leading byte
                let pos = self.skip_spaces_from(self.lex.next);
                let b = *self.script.bytes.get(pos).unwrap_or(&0);
                let result = if b == b'"' || b == b'$' || b == b'`' {
                    let lhs = self.lex.read_str(&mut self.vars, &self.arrays)?;
                    let rhs = self.lex.read_str(&mut self.vars, &self.arrays)?;
                    compare_bytes(&lhs, &rhs)
                } else {
                    let lhs = self.lex.read_int(&mut self.vars, &self.arrays)?;
                    let rhs = self.lex.read_int(&mut self.vars, &self.arrays)?;
                    match lhs.cmp(&rhs) {
                        std::cmp::Ordering::Less => -1,
                        std::cmp::Ordering::Equal => 0,
                        std::cmp::Ordering::Greater => 1,
                    }
                };
                self.set_var_int(&dest, result, 0);
                self.transcript.push(TranscriptEvent::Command {
                    name: "cmp".to_string(),
                    args: String::new(),
                });
                Ok(Outcome::Continue)
            }

            "rmenu" => {
                // pairs of readStr + readLabel(bareword) until comma stops
                loop {
                    let _label_text = args_str!();
                    let _sys = self.lex.read_label()?;
                    if self.lex.end_status & END_COMMA == 0 {
                        break;
                    }
                }
                self.transcript.push(TranscriptEvent::Command {
                    name: "rmenu".to_string(),
                    args: String::new(),
                });
                Ok(Outcome::Continue)
            }

            // ---------- define-block machinery ----------
            "numalias" => {
                let name_bytes = self.lex.read_label()?;
                let no = args_int!();
                let name = String::from_utf8_lossy(&name_bytes).to_ascii_lowercase();
                self.vars.num_alias.insert(name, no);
                self.transcript.push(TranscriptEvent::Command {
                    name: "numalias".to_string(),
                    args: String::new(),
                });
                Ok(Outcome::Continue)
            }
            "stralias" => {
                let name_bytes = self.lex.read_label()?;
                let val = args_str!();
                let name = String::from_utf8_lossy(&name_bytes).to_ascii_lowercase();
                self.vars.str_alias.insert(name, val);
                self.transcript.push(TranscriptEvent::Command {
                    name: "stralias".to_string(),
                    args: String::new(),
                });
                Ok(Outcome::Continue)
            }
            "intlimit" => {
                let no = args_int!();
                // first arg may itself be an alias — resolve through num_alias
                let vno = if self.lex.current_variable.vtype == VarType::IntConst
                    && self.lex.current_variable.var_no != 0
                {
                    self.lex.current_variable.var_no
                } else {
                    no
                };
                let min = args_int!();
                let max = args_int!();
                self.vars.int_limits.insert(vno, (min, max));
                self.transcript.push(TranscriptEvent::Command {
                    name: "intlimit".to_string(),
                    args: String::new(),
                });
                Ok(Outcome::Continue)
            }
            "dim" => {
                let pos = self.lex.next;
                let (no, indices, np) =
                    self.lex.parse_array(pos, &mut self.vars, &self.arrays)?;
                self.lex.next = np;
                self.arrays.declare(no, indices);
                self.transcript.push(TranscriptEvent::Command {
                    name: "dim".to_string(),
                    args: String::new(),
                });
                Ok(Outcome::Continue)
            }
            "effect" => {
                let no = args_int!();
                let etype = args_int!();
                let duration = args_int!();
                let mut mask = None;
                if self.lex.end_status & END_COMMA != 0 {
                    mask = Some(args_str!());
                }
                self.effects.insert(
                    no,
                    EffectDef {
                        no,
                        effect_type: etype,
                        duration_ms: duration,
                        mask_file: mask,
                    },
                );
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: format!("{no},{etype},{duration}"),
                });
                Ok(Outcome::Continue)
            }
            "nsa" | "ns2" | "ns3" | "sar" | "nsadir" => {
                // archive/pad selection — formats-layer concern; consume args
                self.consume_generic_args(&word)?;
                Ok(Outcome::Continue)
            }
            "caption" | "versionstr" | "savenumber" | "savename"
            | "menuselectvoice" | "selectvoice" | "globalon" | "kidokuskip"
            | "kidokumode" | "labellog" | "filelog" | "usewheel" | "useescspc"
            | "mode_wave_demo" | "mode_saya" | "mode_ext" | "english"
            | "effectcut" | "effectblank" | "maxkaisoupage" | "savedir"
            | "defaultfont" | "textgosub" | "pretextgosub" | "loadgosub"
            | "defsub" | "clickvoice" | "transmode" | "rmode" | "skipoff" => {
                if word == "english" {
                    // ScriptParser::englishCommand — define-section mode flag.
                    self.english_mode = true;
                    self.consume_generic_args(&word)?;
                } else if word == "textgosub" {
                    let label = args_str!();
                    self.textgosub_label =
                        Some(String::from_utf8_lossy(&label).trim_start_matches('*').to_string());
                    self.transcript.push(TranscriptEvent::Command {
                        name: "textgosub".to_string(),
                        args: String::new(),
                    });
                } else if word == "defsub" {
                    if let Ok(name) = self.lex.read_label() {
                        self.user_funcs
                            .insert(String::from_utf8_lossy(&name).to_string(), ());
                    }
                    self.transcript.push(TranscriptEvent::Command {
                        name: "defsub".to_string(),
                        args: String::new(),
                    });
                } else {
                    self.consume_generic_args(&word)?;
                }
                Ok(Outcome::Continue)
            }

            // ---------- game: define-block terminator ----------
            // `game` ends define mode; execution continues at *start, NOT by
            // falling through the file. Binary Pot is the witness: its define
            // block is followed immediately by the *sysbtn/*text_lb subroutine
            // region, yet the oracle's post-define execution begins with
            // *start's setwindow/text rows. Tsuki/narcissu are insensitive
            // because their *start labels immediately follow the define block
            // (fall-through == jump). Non-existent *start degrades to
            // fall-through (plaintext-fixture tolerance).
            "game" => {
                self.define_mode = false;
                self.transcript.push(TranscriptEvent::Command {
                    name: "game".to_string(),
                    args: String::new(),
                });
                if let Ok(pos) = self.script.find_label("start") {
                    self.lex.next = pos;
                }
                Ok(Outcome::Continue)
            }

            // ---------- select family ----------
            "select" | "selnum" | "selgosub" | "csel" => self.cmd_select(&word),

            // write-back state getters: ispage records whether the in-flight
            // textgosub wait is a newpage (1) or clickwait (0)
            "ispage" => {
                let dest = self.read_var_ref()?;
                let v = if self.textgosub_is_newpage { 1 } else { 0 };
                self.set_var_int(&dest, v, 0);
                self.transcript.push(TranscriptEvent::Command {
                    name: "ispage".to_string(),
                    args: String::new(),
                });
                Ok(Outcome::Continue)
            }
            "getcursorpos" => {
                // cursor position in the text window — layout-engine state the
                // headless VM doesn't track yet; write 0,0 honestly and let the
                // oracle diff flag if a game depends on real values.
                let d1 = self.read_var_ref()?;
                self.set_var_int(&d1, 0, 0);
                let d2 = self.read_var_ref()?;
                self.set_var_int(&d2, 0, 0);
                self.transcript.push(TranscriptEvent::Command {
                    name: "getcursorpos".to_string(),
                    args: String::new(),
                });
                Ok(Outcome::Continue)
            }

            // ---------- input/getter surface ----------
            "getenter" | "getcursor2" | "getzxc" | "isdown" | "isfull"
            | "isskip" | "getmclick" | "getmouseover" | "getmousepos" | "getpageup"
            | "getpage" | "gettab" | "input" | "getfunction" | "getinsert" => {
                self.consume_generic_args(&word)?;
                Ok(Outcome::Continue)
            }

            // spi is a real LUT command in the reference (sound plugin
            // registration, warn-and-ignore at runtime) — emit a cmd row
            // like any other command.
            "spi" | "soundpressplgin" => {
                self.consume_generic_args(&word)?;
                Ok(Outcome::Continue)
            }

            // ---------- tolerance tail: parse-and-skip, NO transcript row ----------
            // The reference engine's parseLine prints an error for these and
            // skips the token entirely — no command ever executes, so the
            // oracle transcript carries no row. Matching that shape: they are
            // tracked in unknown_commands for QA but produce no transcript row.
            "killmenu" | "mesbox" | "insertmenu" | "resetmenu" | "btnnowindowerase"
            | "cd" | "cdfadein" | "cdfadeout" | "deletemenu" | "midi" | "midistop"
            | "music" | "musicvol" | "playwave" | "centerh" | "centerv" | "btnvoice"
            | "textbtn" | "voiceclick" | "windoweffect2" | "getcursor2" => {
                self.consume_generic_args_lenient();
                self.unknown_commands.push(word);
                Ok(Outcome::Continue)
            }

            // ---------- system/misc ----------
            "systemcall" | "savetime" | "savegame" | "loadgame" | "savegame2"
            | "savefileexist" | "saveon" | "saveoff" | "savepoint" | "savescreenshot"
            | "getsavestr" | "fileexist" | "rnd" | "rnd2" | "time" | "date"
            | "quake" | "quakex" | "quakey" | "monocro" | "nega" | "ofscopy"
            | "tablegoto" | "texec" | "skip" | "getparam" | "getparam2" | "logsp"
            | "btntime" | "btntime2" | "btime" | "btndown" | "bclear"
            | "repaint" | "humanorder"
            | "movie" | "mpegplay" | "avi" | "getversion" | "gettag" | "gettaglog"
            | "gettext" | "flushout" | "prnum" | "prnumclear" | "puttext" | "trap"
            | "yesnobox" | "movemousecursor" | "menu_window" | "menu_full"
            | "menu_click_page" | "menu_click_def" | "menu_automode" | "lookbacksp"
            | "lookbackbutton" | "lookbackflush" | "layermessage" | "setlayer"
            | "sin" | "cos" | "tan" | "luacall" | "luasub" | "strsp" | "strsph"
            | "cselbtn" | "nextcsel" | "getcselnum" | "getcselstr" | "getlog"
            | "getret" | "getreg" | "vsp2" | "btnvoice" | "centerh" | "centerv"
            | "playwave" | "bgmvol" | "voiceclick" | "textbtn" | "getscreenshot"
            // ---------- full-LUT coverage: remaining recognized commands ----------
            | "abssetcursor" | "addkinsoku" | "allsp2hide" | "allsp2resume" | "allsphide"
            | "allspresume" | "amsp2" | "arc" | "atoi" | "autoclick" | "automode"
            | "automode_time" | "autosaveoff" | "bar" | "barclear" | "bcursor" | "bdef"
            | "bdown" | "bgcopy" | "bgcpy" | "bgmfadein" | "bgmfadeout" | "bgmonce"
            | "bgmstop" | "blt" | "br" | "bsp" | "btrans"
            | "checkkey" | "click" | "clickvoice" | "cselgoto"
            | "csp2" | "definereset" | "delay" | "deletescreenshot" | "draw" | "drawbg"
            | "drawbg2" | "drawclear" | "drawfill" | "drawsp" | "drawsp2" | "drawsp3"
            | "drawtext" | "dwaveload" | "exec_dll" | "existspbtn" | "getbgmvol"
            | "getbtntimer" | "getlogtext" | "lsp2add" | "lsp2sub" | "lsph2" | "lsph2add"
            | "lsph2sub" | "lr_trap" | "lrclick" | "linepage2" | "logsp2" | "mp3save"
            | "msp2" | "ofscpy" | "okcancelbox" | "playonce" | "selectbtnwait"
            | "exbtn_d" | "savescreenshot2" | "splitstring" | "tal" | "transbtn" => {
                self.consume_generic_args(&word)?;
                Ok(Outcome::Continue)
            }

            // btnwait family: reads a variable reference; the clicked button
            // number is written back into it when input resolves. Suspend for
            // button input.
            "btnwait" | "btnwait2" | "textbtnwait" | "bexec" => {
                // the argument is read via readInt (capturing the variable)
                let dest = self.read_var_ref()?;
                self.pending_btn_dest = if dest.vtype == VarType::None {
                    // bare integer form — still valid, result discarded
                    let _ = self.lex.read_int(&mut self.vars, &self.arrays)?;
                    None
                } else {
                    Some(dest)
                };
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: String::new(),
                });
                Ok(Outcome::Suspend(Suspend::ButtonWait))
            }
            "btn" => {
                // btn no,x,y,w,h,px,py — click region registration.
                let no = self.lex.read_int(&mut self.vars, &self.arrays)?;
                let mut vals = vec![no];
                for _ in 0..6 {
                    if self.lex.end_status & END_COMMA != 0 {
                        vals.push(self.lex.read_int(&mut self.vars, &self.arrays)?);
                    }
                }
                if !self.buttons.contains(&no) {
                    self.buttons.push(no);
                }
                self.transcript.push(TranscriptEvent::Command {
                    name: "btn".to_string(),
                    args: vals
                        .iter()
                        .map(|v| v.to_string())
                        .collect::<Vec<_>>()
                        .join(","),
                });
                Ok(Outcome::Continue)
            }
            "cellcheckspbtn" | "cellcheckexbtn" => {
                // sprite-no,button-no — registers the button number as active
                let _sp = self.lex.read_int(&mut self.vars, &self.arrays)?;
                let mut bno = 0;
                if self.lex.end_status & END_COMMA != 0 {
                    bno = self.lex.read_int(&mut self.vars, &self.arrays)?;
                }
                if bno > 0 && !self.buttons.contains(&bno) {
                    self.buttons.push(bno);
                }
                self.transcript.push(TranscriptEvent::Command {
                    name: word.clone(),
                    args: String::new(),
                });
                Ok(Outcome::Continue)
            }
            "spbtn" => {
                // spbtn sprite,cell — sprite-button visual state; the button
                // registration is cellcheckspbtn's job, consume only
                self.consume_generic_args(&word)?;
                Ok(Outcome::Continue)
            }
            "btndef" => {
                // btndef <file> re-arms the button definition; `btndef clear`
                // or a bare btndef clears all registered buttons.
                let pos = self.skip_spaces_from(self.lex.next);
                let b = *self.script.bytes.get(pos).unwrap_or(&0);
                if b == b'\n' || b == 0 || b == b':' {
                    // bare btndef: no clear semantics in the reference, consume
                    self.consume_generic_args(&word)?;
                } else {
                    // peek for the `clear` bareword
                    let is_clear = self.script.bytes[pos..]
                        .starts_with(b"clear")
                        && !self
                            .script
                            .bytes
                            .get(pos + 5)
                            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_');
                    if is_clear {
                        self.buttons.clear();
                    }
                    self.consume_generic_args(&word)?;
                }
                Ok(Outcome::Continue)
            }

            _ => {
                // user-defined function via defsub?
                if self.user_funcs.contains_key(&word) {
                    self.nest.push(NestFrame {
                        mode: NestMode::Label,
                        return_pos: self.lex.next,
                        var_no: 0,
                        to: 0,
                        step: 0,
                        body_pos: 0,
                    });
                    if let Ok(pos) = self.script.find_label(&word) {
                        self.lex.next = pos;
                    }
                    return Ok(Outcome::Continue);
                }
                // tolerance: unknown command-position token — warn and skip.
                // Transcript shape: the reference prints the error to stderr
                // but the command never dispatches, so no transcript row
                // exists on the oracle side. Binary Pot is the witness: its
                // English text lines are ascii-leading and hit this path
                // hundreds of times; carrying rows here desyncs the diff.
                // The QA log in unknown_commands preserves visibility.
                self.unknown_commands.push(word);
                // skip remainder of the token's arguments: to EOL or ':'
                let mut p = self.lex.next;
                let bytes = &self.script.bytes;
                while p < bytes.len() && bytes[p] != b'\n' && bytes[p] != b':' {
                    p += 1;
                }
                self.lex.next = p;
                Ok(Outcome::Continue)
            }
        }
    }

    // ------------------------------------------------------------------
    // Command implementations
    // ------------------------------------------------------------------

    fn cmd_mov(&mut self, count: i32) -> Result<()> {
        // first: the destination variable reference
        let dest = self.read_var_ref()?;
        match dest.vtype {
            VarType::Int | VarType::Array => {
                let mut loop_flag = self.lex.end_status & END_COMMA != 0;
                let mut i = 0;
                while (count == -1 || i < count) && loop_flag {
                    let no = self.lex.read_int(&mut self.vars, &self.arrays)?;
                    loop_flag = self.lex.end_status & END_COMMA != 0;
                    self.set_var_int(&dest, no, i);
                    i += 1;
                }
                Ok(())
            }
            VarType::Str => {
                let val = self.lex.read_str(&mut self.vars, &self.arrays)?;
                self.set_var_str(&dest, &val);
                Ok(())
            }
            _ => Err(NscripterError::engine("mov: no variable")),
        }
    }

    /// Read a variable reference (%/$/?) as a *destination*. Mirrors
    /// ScriptHandler::readVariable: reads the variable token, leaves the
    /// comma state in end_status.
    fn read_var_ref(&mut self) -> Result<crate::lexer::CurrentVariable> {
        self.end_status_reset();
        let pos = self.skip_spaces_from(self.lex.next);
        let b = *self.script.bytes.get(pos).unwrap_or(&0);
        match b {
            b'%' => {
                let (no, np) = self.lex.parse_int(pos + 1, &mut self.vars, &self.arrays)?;
                self.lex.next = self.lex.check_comma(np);
                Ok(crate::lexer::CurrentVariable {
                    vtype: VarType::Int,
                    var_no: no,
                    array_indices: vec![],
                })
            }
            b'$' => {
                let (no, np) = self.lex.parse_int(pos + 1, &mut self.vars, &self.arrays)?;
                self.lex.next = self.lex.check_comma(np);
                Ok(crate::lexer::CurrentVariable {
                    vtype: VarType::Str,
                    var_no: no,
                    array_indices: vec![],
                })
            }
            b'?' => {
                let (no, idx, np) = self.lex.parse_array(pos, &mut self.vars, &self.arrays)?;
                self.lex.next = self.lex.check_comma(np);
                Ok(crate::lexer::CurrentVariable {
                    vtype: VarType::Array,
                    var_no: no,
                    array_indices: idx,
                })
            }
            _ => {
                self.lex.next = pos;
                Ok(crate::lexer::CurrentVariable::default())
            }
        }
    }

    fn end_status_reset(&mut self) {
        self.lex.end_status = 0;
    }

    fn skip_spaces_from(&self, pos: usize) -> usize {
        let bytes = &self.script.bytes;
        let mut p = pos;
        while p < bytes.len() && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r') {
            p += 1;
        }
        p
    }

    fn get_var_int(&mut self, cv: &crate::lexer::CurrentVariable) -> i32 {
        match cv.vtype {
            VarType::Int => self.vars.get_int(cv.var_no),
            VarType::Array => self.arrays.get(cv.var_no, &cv.array_indices, 0).unwrap_or(0),
            _ => 0,
        }
    }

    fn set_var_int(&mut self, cv: &crate::lexer::CurrentVariable, val: i32, offset: i32) {
        match cv.vtype {
            VarType::Int => self.vars.set_int(cv.var_no, val),
            VarType::Array => self
                .arrays
                .set(cv.var_no, &cv.array_indices, offset, val),
            _ => {}
        }
    }

    fn set_var_str(&mut self, cv: &crate::lexer::CurrentVariable, val: &[u8]) {
        if cv.vtype == VarType::Str {
            self.vars.set_str(cv.var_no, val);
        }
    }

    /// if/notif condition evaluation. Returns whether execution continues.
    fn eval_if(&mut self, if_flag: bool) -> Result<bool> {
        // conditions joined by & (and) or | (or), not mixed; evaluated left
        // to right with the documented short-circuit model.
        let mut condition_status = 0; // 0 none, 1 and, 2 or
        let mut condition_flag = false;
        loop {
            let f = self.eval_one_condition()?;
            let f = if if_flag { f } else { !f };
            condition_flag |= f;
            // examine joiner
            let pos = self.skip_spaces_from(self.lex.next);
            let b = *self.script.bytes.get(pos).unwrap_or(&0);
            if b == b'|' {
                let mut p = pos;
                while *self.script.bytes.get(p).unwrap_or(&0) == b'|' {
                    p += 1;
                }
                self.lex.next = p;
                condition_status = 2;
                continue;
            }
            if (condition_status == 2 && !condition_flag) || (condition_status != 2 && !f) {
                return Ok(false);
            }
            if b == b'&' {
                let mut p = pos;
                while *self.script.bytes.get(p).unwrap_or(&0) == b'&' {
                    p += 1;
                }
                self.lex.next = p;
                condition_status = 1;
                continue;
            }
            break;
        }
        Ok(true)
    }

    fn eval_one_condition(&mut self) -> Result<bool> {
        // numeric or string comparison: lhs op rhs
        // detect lhs type by peeking
        let pos = self.skip_spaces_from(self.lex.next);
        let b = *self.script.bytes.get(pos).unwrap_or(&0);
        let is_str = b == b'"' || b == b'$' || b == b'`';
        self.lex.next = pos;
        if is_str {
            let lhs = self.lex.read_str(&mut self.vars, &self.arrays)?;
            let (op, npos) = self.read_comparison_op(self.lex.next);
            self.lex.next = npos;
            let rhs = self.lex.read_str(&mut self.vars, &self.arrays)?;
            let val = compare_bytes(&lhs, &rhs);
            return Ok(match op.as_str() {
                ">=" => val >= 0,
                "<=" => val <= 0,
                "==" | "=" => val == 0,
                "!=" | "<>" => val != 0,
                "<" => val < 0,
                ">" => val > 0,
                _ => val == 0,
            });
        }
        let lhs = self.lex.read_int(&mut self.vars, &self.arrays)?;
        let (op, npos) = self.read_comparison_op(self.lex.next);
        self.lex.next = npos;
        let rhs = self.lex.read_int(&mut self.vars, &self.arrays)?;
        Ok(match op.as_str() {
            ">=" => lhs >= rhs,
            "<=" => lhs <= rhs,
            "==" | "=" => lhs == rhs,
            "!=" | "<>" => lhs != rhs,
            "<" => lhs < rhs,
            ">" => lhs > rhs,
            _ => lhs == rhs,
        })
    }

    fn read_comparison_op(&self, pos: usize) -> (String, usize) {
        let pos = self.skip_spaces_from(pos);
        let bytes = &self.script.bytes;
        let b0 = *bytes.get(pos).unwrap_or(&0);
        let b1 = *bytes.get(pos + 1).unwrap_or(&0);
        let two = match (b0, b1) {
            (b'>', b'=') => Some(">="),
            (b'<', b'=') => Some("<="),
            (b'=', b'=') => Some("=="),
            (b'!', b'=') => Some("!="),
            (b'<', b'>') => Some("<>"),
            _ => None,
        };
        if let Some(op) = two {
            return (op.to_string(), pos + 2);
        }
        match b0 {
            b'<' => ("<".to_string(), pos + 1),
            b'>' => (">".to_string(), pos + 1),
            b'=' => ("=".to_string(), pos + 1),
            _ => ("=".to_string(), pos),
        }
    }

    fn cmd_for(&mut self) -> Result<()> {
        // for %i = from to x [step s]
        let dest = self.read_var_ref()?;
        if dest.vtype != VarType::Int && dest.vtype != VarType::Array {
            return Err(NscripterError::engine("for: no integer variable"));
        }
        // expect '='
        let pos = self.skip_spaces_from(self.lex.next);
        if *self.script.bytes.get(pos).unwrap_or(&0) != b'=' {
            return Err(NscripterError::engine("for: missing '='"));
        }
        self.lex.next = pos + 1;
        let from = self.lex.read_int(&mut self.vars, &self.arrays)?;
        self.set_var_int(&dest, from, 0);
        // expect 'to'
        if !self.lex.compare_string("to") {
            return Err(NscripterError::engine("for: missing 'to'"));
        }
        // consume 'to'
        self.lex.read_label()?;
        let to = self.lex.read_int(&mut self.vars, &self.arrays)?;
        let step = if self.lex.compare_string("step") {
            self.lex.read_label()?;
            self.lex.read_int(&mut self.vars, &self.arrays)?
        } else {
            1
        };
        let done = (step > 0 && from > to) || (step < 0 && from < to);
        self.break_flag = done;
        self.nest.push(NestFrame {
            mode: NestMode::For,
            return_pos: 0,
            var_no: dest.var_no,
            to,
            step,
            body_pos: self.lex.next,
        });
        Ok(())
    }

    fn cmd_next(&mut self) -> Result<()> {
        // find the innermost for frame
        let idx = self
            .nest
            .iter()
            .rposition(|f| f.mode == NestMode::For);
        let Some(idx) = idx else {
            // stray next: ignore (tolerance)
            self.break_flag = false;
            return Ok(());
        };
        // if we were break-skipping, clear and pop
        if self.break_flag {
            self.break_flag = false;
            self.nest.remove(idx);
            return Ok(());
        }
        let frame = self.nest[idx].clone();
        let cur = self.vars.get_int(frame.var_no);
        let newv = cur.wrapping_add(frame.step);
        self.vars.set_int(frame.var_no, newv);
        let done = (frame.step > 0 && newv > frame.to) || (frame.step < 0 && newv < frame.to);
        if done {
            self.nest.remove(idx);
        } else {
            self.lex.next = frame.body_pos;
        }
        Ok(())
    }

    fn cmd_select(&mut self, word: &str) -> Result<Outcome> {
        // parse "text",*label, ... entries spanning lines; then suspend for input
        let mut options: Vec<SelectOption> = Vec::new();
        let is_num = word == "selnum";
        if is_num {
            // selnum reads a destination variable first — consume it
            let _dest = self.read_var_ref()?;
        }
        // parse comma-separated entries across newlines
        let bytes_len = self.script.len();
        loop {
            // skip whitespace/newlines
            loop {
                let pos = self.skip_spaces_from(self.lex.next);
                let b = *self.script.bytes.get(pos).unwrap_or(&0);
                if b == b'\n' {
                    self.lex.next = pos + 1;
                } else {
                    self.lex.next = pos;
                    break;
                }
            }
            if self.lex.next >= bytes_len {
                break;
            }
            let b = *self.script.bytes.get(self.lex.next).unwrap_or(&0);
            // entries start with a string; end of select when next token is
            // not a string/quote/backtick
            if !(b == b'"' || b == b'`' || b == b'$' || b == b'#') {
                break;
            }
            let text = self.lex.read_str(&mut self.vars, &self.arrays)?;
            let mut label = String::new();
            if !is_num {
                // label part
                let lbl = self.lex.read_str(&mut self.vars, &self.arrays)?;
                label = String::from_utf8_lossy(&lbl).to_string();
            }
            options.push(SelectOption { text, label });
            // continue while trailing comma present
            let pos = self.skip_spaces_from(self.lex.next);
            let cb = *self.script.bytes.get(pos).unwrap_or(&0);
            if cb == b',' {
                self.lex.next = pos + 1;
                continue;
            }
            // comma might be already consumed inside read_str via END_COMMA
            if self.lex.end_status & END_COMMA != 0 {
                continue;
            }
            break;
        }

        self.transcript.push(TranscriptEvent::Select {
            options: options.iter().map(|o| o.text.clone()).collect(),
        });
        self.pending_select = options;
        Ok(Outcome::Suspend(Suspend::Select))
    }

    /// Resolve a pending btnwait. The input policy matches the oracle
    /// harness: if buttons are registered, the click hits the lowest-numbered
    /// one; otherwise it is a plain click (0). The `button` argument is
    /// ignored in favor of this deterministic policy — scripted input
    /// sequences with explicit choices are a later harness feature.
    pub fn button_click(&mut self, _button: i32) -> Result<()> {
        let resolved = self.buttons.iter().copied().filter(|&b| b > 0).min().unwrap_or(0);
        if let Some(dest) = self.pending_btn_dest.clone() {
            self.set_var_int(&dest, resolved, 0);
        }
        self.pending_btn_dest = None;
        // btnwait/btnwait2 delete button links on a positive hit (del_flag)
        if resolved >= 1 {
            self.buttons.clear();
        }
        Ok(())
    }

    /// Resolve a pending select with the user's 1-based choice.
    pub fn select_choose(&mut self, index: usize) -> Result<()> {
        if self.pending_select.is_empty() || index == 0 || index > self.pending_select.len() {
            return Err(NscripterError::engine("select_choose: invalid index"));
        }
        let opt = self.pending_select[index - 1].clone();
        self.pending_select.clear();
        self.transcript.push(TranscriptEvent::SelectChoice {
            index: index as i32,
        });
        if !opt.label.is_empty() {
            let pos = self.script.find_label(&opt.label)?;
            self.lex.next = pos;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Generic argument consumers for surface commands
    // ------------------------------------------------------------------

    /// Consume a command's arguments by syntax heuristics: strings are quoted
    /// or variables, ints are bare. The honest model: consume comma-separated
    /// readInt/readStr-shaped tokens until the line ends or a token fails to
    /// parse. Commands whose observable behavior matters get dedicated
    /// implementations; this consumer is correct argument-skip semantics so
    /// the cursor lands at the right next token.
    ///
    /// Bareword handling: a token starting with an ascii letter can be a
    /// numalias (int context), a stralias (string context), or a bareword
    /// keyword. The reference engine knows per-command which it is; the
    /// generic consumer doesn't. Strategy: try int parse first — if the
    /// token resolves as a numalias or number, it's an int. Otherwise, if it
    /// resolves as a stralias, it's a string. Otherwise consume the bareword
    /// leniently as an opaque keyword token (correct cursor advancement is
    /// what matters; the warn-tolerance covers the semantic gap).
    fn consume_generic_args(&mut self, word: &str) -> Result<()> {
        let mut args_render = String::new();
        let mut first = true;
        let mut arg_count = 0;
        loop {
            let pos = self.skip_spaces_from(self.lex.next);
            self.lex.next = pos;
            let b = *self.script.bytes.get(pos).unwrap_or(&0);
            if b == 0 || b == b'\n' || b == b':' || b == b';' {
                break;
            }
            // cap: no command in the corpus has more than ~20 arguments;
            // beyond that we're misaligned and should bail to end-of-line
            if arg_count >= 24 {
                self.consume_generic_args_lenient();
                break;
            }
            let mut consumed = false;
            if b == b'"' || b == b'`' || b == b'$' || b == b'#' || b == b'*' {
                if let Ok(s) = self.lex.read_str(&mut self.vars, &self.arrays) {
                    if !first {
                        args_render.push(',');
                    }
                    args_render.push_str(&escape_ascii(&s));
                    first = false;
                    consumed = true;
                    arg_count += 1;
                }
            } else if b.is_ascii_digit() || b == b'%' || b == b'?' || b == b'-' || b == b'(' {
                if let Ok(v) = self.lex.read_int(&mut self.vars, &self.arrays) {
                    if !first {
                        args_render.push(',');
                    }
                    args_render.push_str(&v.to_string());
                    first = false;
                    consumed = true;
                    arg_count += 1;
                }
            } else if b.is_ascii_alphabetic() || b == b'_' {
                // bareword: numalias? stralias? keyword?
                // scan the token text first
                let mut q = pos;
                let mut tok = String::new();
                while q < self.script.len()
                    && (self.script.bytes[q].is_ascii_alphanumeric() || self.script.bytes[q] == b'_')
                {
                    tok.push((self.script.bytes[q] as char).to_ascii_lowercase());
                    q += 1;
                }
                if self.vars.resolve_num_alias(&tok).is_some() {
                    if let Ok(v) = self.lex.read_int(&mut self.vars, &self.arrays) {
                        if !first {
                            args_render.push(',');
                        }
                        args_render.push_str(&v.to_string());
                        first = false;
                        consumed = true;
                        arg_count += 1;
                    }
                } else if let Some(s) = self.vars.resolve_str_alias(&tok).map(|v| v.to_vec()) {
                    let _ = self.lex.read_str(&mut self.vars, &self.arrays);
                    if !first {
                        args_render.push(',');
                    }
                    args_render.push_str(&escape_ascii(&s));
                    first = false;
                    consumed = true;
                    arg_count += 1;
                } else {
                    // opaque keyword: consume the token, honor comma continuation
                    self.lex.next = q;
                    self.lex.next = self.lex.check_comma(q);
                    if !first {
                        args_render.push(',');
                    }
                    args_render.push_str(&tok);
                    first = false;
                    consumed = true;
                    arg_count += 1;
                }
            }
            if !consumed {
                break;
            }
            if self.lex.end_status & END_COMMA == 0 {
                break;
            }
        }
        self.transcript.push(TranscriptEvent::Command {
            name: word.to_string(),
            args: args_render,
        });
        Ok(())
    }

    /// Sound commands: the argument shape is channel/file/loop — consume and
    /// record. Dedicated because the transcript surface is sound-command rows.
    fn consume_sound_args(&mut self, word: &str) -> Result<()> {
        self.consume_generic_args(word)
    }

    /// Lenient consume for tolerance commands — never errors.
    fn consume_generic_args_lenient(&mut self) {
        let bytes = &self.script.bytes;
        let mut p = self.lex.next;
        while p < bytes.len() && bytes[p] != b'\n' {
            p += 1;
        }
        self.lex.next = p;
    }
}

/// Parse `#rrggbb` into RGB components. Tolerant: short/malformed input
/// zero-fills, matching the warn-tolerance posture.
fn parse_color(bytes: &[u8]) -> [u8; 3] {
    fn nib(b: u8) -> u8 {
        match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => 0,
        }
    }
    let mut out = [0u8; 3];
    if bytes.len() >= 7 && bytes[0] == b'#' {
        for i in 0..3 {
            out[i] = nib(bytes[1 + i * 2]) << 4 | nib(bytes[2 + i * 2]);
        }
    }
    out
}

fn escape_ascii(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                (b as char).to_string()
            } else {
                format!("\\x{:02x}", b)
            }
        })
        .collect()
}

fn compare_bytes(a: &[u8], b: &[u8]) -> i32 {
    match a.cmp(b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

/// Scan a plain integer/variable token end position in text context.
/// `%n` in text is `%` followed by digits or a numalias — NOT an expression.
fn scan_plain_int(bytes: &[u8], mut pos: usize) -> usize {
    // skip digits/letters/underscore
    while pos < bytes.len()
        && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_')
    {
        pos += 1;
    }
    pos
}

fn scan_array_ref(
    bytes: &[u8],
    mut pos: usize,
    _vars: &Variables,
    _arrays: &Arrays,
    _script: &ScriptBuffer,
) -> usize {
    // ?no[idx][idx] — crude scan: digits then bracket groups
    pos = scan_plain_int(bytes, pos);
    while pos < bytes.len() && bytes[pos] == b'[' {
        let mut depth = 0;
        while pos < bytes.len() {
            if bytes[pos] == b'[' {
                depth += 1;
            } else if bytes[pos] == b']' {
                depth -= 1;
                if depth == 0 {
                    pos += 1;
                    break;
                }
            }
            pos += 1;
        }
    }
    pos
}

/// Scan an inline `!` command: !s, !sd, !s<num>, !w<num>, !d<num>.
/// Returns (token string, end pos) or (None, pos) if not an inline command.
fn scan_inline_command(bytes: &[u8], pos: usize) -> (Option<String>, usize) {
    let b1 = bytes.get(pos + 1).copied().unwrap_or(0);
    let mut end = pos + 2;
    let token = match b1 {
        b's' => {
            if bytes.get(pos + 2) == Some(&b'd') {
                end = pos + 3;
                "!sd".to_string()
            } else {
                // optional digits
                let mut p = pos + 2;
                while bytes.get(p).is_some_and(|b| b.is_ascii_digit()) {
                    p += 1;
                }
                end = p;
                format!("!s{}", &String::from_utf8_lossy(&bytes[pos + 2..p]))
            }
        }
        b'w' | b'd' => {
            let mut p = pos + 2;
            while bytes.get(p).is_some_and(|b| b.is_ascii_digit()) {
                p += 1;
            }
            if p == pos + 2 {
                return (None, pos);
            }
            end = p;
            format!("{}{}", b1 as char, &String::from_utf8_lossy(&bytes[pos + 2..p]))
        }
        _ => return (None, pos),
    };
    (Some(token), end)
}
