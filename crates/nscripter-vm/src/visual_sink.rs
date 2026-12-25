//! The visual sink: the seam between the execution core and the presentation
//! layer.
//!
//! The VM core is presentation-agnostic: it executes scripts and exposes the
//! visual/audio-relevant commands through this trait as they dispatch. The
//! headless transcript harness uses `NullSink` (behavior unchanged — the
//! transcript rows are the validation surface there). The runtime's scene
//! model implements the sink to mutate compositor state.
//!
//! Design rule: every method corresponds to exactly one visual command family
//! with its arguments already parsed into the shape the presentation layer
//! needs — the VM does the lexing work once, both consumers benefit.
//!
//! Owned by the VM crate (not the runtime) because the dispatch sites live
//! here; the runtime implements the trait. Object-safe and optional — the
//! machine holds a `&mut dyn VisualSink` only during command dispatch, so
//! ownership stays with the caller.

/// Tagged-image string decomposition. NScripter image references carry a
/// `:x;` prefix with composition modes: `:a` alpha-left-half, `:c`/`l`/`m`
/// cell/grid variants, with optional `/N,N,N` scaling parameters. The
/// presentation layer needs the parts separated; scripts pass them around
/// as opaque strings.
#[derive(Debug, Clone, Default)]
pub struct ImageRef {
    /// Raw string as written in the script.
    pub raw: Vec<u8>,
    /// Mode letter after `:` (`a`, `c`, `l`, `m`) if tagged.
    pub mode: Option<u8>,
    /// Bare filename portion (after the `;`).
    pub file: Vec<u8>,
    /// Cell-count tags `:c/2,0,3;` style numeric parameters.
    pub params: Vec<i32>,
}

impl ImageRef {
    pub fn parse(raw: &[u8]) -> ImageRef {
        let mut out = ImageRef {
            raw: raw.to_vec(),
            ..Default::default()
        };
        if raw.first() == Some(&b':') && raw.len() > 2 {
            out.mode = Some(raw[1]);
            // scan optional /params then ';'
            let mut pos = 2;
            if pos < raw.len() && raw[pos] == b'/' {
                pos += 1;
                let mut cur = 0i32;
                let mut neg = false;
                let mut any = false;
                while pos < raw.len() {
                    let b = raw[pos];
                    if b == b'-' {
                        neg = true;
                    } else if b.is_ascii_digit() {
                        cur = cur * 10 + (b - b'0') as i32;
                        any = true;
                    } else if b == b',' {
                        out.params.push(if neg { -cur } else { cur });
                        cur = 0;
                        neg = false;
                        any = false;
                    } else {
                        break;
                    }
                    pos += 1;
                }
                if any {
                    out.params.push(if neg { -cur } else { cur });
                }
            }
            if pos < raw.len() && raw[pos] == b';' {
                out.file = raw[pos + 1..].to_vec();
                return out;
            }
        }
        out.file = raw.to_vec();
        out
    }
}

/// The visual operations the execution surface exposes. Default empty impls
/// let partial implementors compile; every method is a notification, not a
/// query — presentation never feeds back into execution semantics in the
/// command surface covered so far. (getcursorpos-family queries will grow a
/// query channel when the text-layout engine lands; documented in the
/// phase-2 report.)
pub trait VisualSink: std::any::Any {
    /// Downcasting support for the runtime's ownership dance — the session
    /// moves the core in and out of the machine as a boxed trait object and
    /// needs concrete-type recovery.
    fn as_any(&mut self) -> &mut dyn std::any::Any;
    /// Boxed variant for ownership recovery.
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any>;

    /// `bg file,effect[,duration]` — load-and-set background. `file` is the
    /// raw tagged string; effect numbers resolve through the define-block
    /// effect table (passed separately at print time).
    fn bg(&mut self, _image: &ImageRef) {}

    /// `lsp no,file,x,y` / `lsph` — load sprite into slot. `lsph` marks the
    /// hidden-until-print variant (same slot semantics, visibility flag).
    fn lsp(&mut self, _no: i32, _image: &ImageRef, _x: i32, _y: i32, _hidden: bool) {}

    /// `lsp2` extended slot with scale/rotation/blend — rare in corpus.
    fn lsp2(&mut self, _no: i32, _image: &ImageRef, _x: i32, _y: i32) {}

    /// `vsp no,0|1` — sprite visibility toggle.
    fn vsp(&mut self, _no: i32, _visible: bool) {}

    /// `csp no` / `csp -1` — clear sprite slot (or all).
    fn csp(&mut self, _no: i32) {}

    /// `cell no,n` — sprite cell selection.
    fn cell(&mut self, _no: i32, _cell: i32) {}

    /// `amsp no,x,y` / `msp` — sprite position moves.
    fn amsp(&mut self, _no: i32, _x: i32, _y: i32) {}
    fn msp(&mut self, _no: i32, _dx: i32, _dy: i32) {}

    /// `cl l|c|r|a[,effect]` — clear a tachi/standing-picture plane.
    fn cl(&mut self, _plane: u8, _effect: i32) {}

    /// `ld l|c|r,file,effect` — load a standing picture into a plane.
    fn ld(&mut self, _plane: u8, _image: &ImageRef, _effect: i32) {}

    /// `print effect[,duration]` — composite/commit the scene with the
    /// given transition effect. This is THE frame-relevant event: effects
    /// run frame-timed from here.
    fn print(&mut self, _effect: i32, _duration: Option<i32>) {}

    /// `setwindow` geometry — text window rect + font metrics + chrome.
    /// Parameters in command order: x,y,w(lines),h(lines), font size,
    /// line pitch, speed, bold/shadow bits… exact interpretation belongs
    /// to the text engine; the sink receives them raw.
    fn setwindow(&mut self, _args: &[i32], _chrome: &ImageRef, _chrome_x: i32, _chrome_y: i32) {}

    /// Text emitted for display (post-substitution CP932 bytes). The sink
    /// performs layout + glyph rendering into the text window layer.
    /// Inline `!s/!w/!d` commands remain embedded in the byte stream.
    fn text(&mut self, _bytes: &[u8]) {}

    /// Text emission with the proportionality flag (END_1BYTE_CHAR parity):
    /// true when the token is backtick-led or the game runs in english mode.
    /// Default implementation forwards to `text` for sinks written before
    /// the flag existed.
    fn text_prop(&mut self, bytes: &[u8], _proportional: bool) {
        self.text(bytes);
    }

    /// Clickwait/newpage resolution points — the typewriter pauses here.
    fn clickwait(&mut self) {}
    fn newpage(&mut self) {}

    /// `erasetextwindow n` — clear the text layer.
    fn erasetextwindow(&mut self, _mode: i32) {}

    /// `locate x,y` — text cursor position in character cells.
    fn locate(&mut self, _x: i32, _y: i32) {}

    /// `textcolor #rrggbb` — default glyph color.
    fn textcolor(&mut self, _rgb: [u8; 3]) {}

    /// `textspeed n` — typewriter speed (ms per glyph class).
    fn textspeed(&mut self, _speed: i32) {}

    /// `quake`/`quakex`/`quakey` — screen shake, amplitude + duration.
    fn quake(&mut self, _amp_x: i32, _amp_y: i32, _duration_ms: i32) {}

    /// `monocro #rrggbb` — monochrome tint.
    fn monocro(&mut self, _rgb: [u8; 3]) {}

    /// `nega 0|1|2` — inversion.
    fn nega(&mut self, _mode: i32) {}
}

/// The null sink: transcript-harness behavior — everything ignored.
pub struct NullSink;

impl VisualSink for NullSink {
    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}
