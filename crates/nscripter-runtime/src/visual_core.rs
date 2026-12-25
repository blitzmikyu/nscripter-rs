//! The visual core: scene + resources + text window + effect machinery as
//! one owned unit. Implements the VM's `VisualSink` trait directly — the
//! machine drives mutations into it during script execution.
//!
//! Ownership architecture: `VisualCore` is a free-standing struct. The
//! transcript harness never builds one. The session builds one and hands it
//! to the machine as the visual sink for the machine's lifetime — but Rust
//! disallows simultaneous ownership, so the session pattern is:
//!
//! ```text
//! session owns core: VisualCore
//!   loop:
//!     move core INTO machine (replace sink) — machine borrows it for the run
//!     machine.run() — script dispatch mutates core through the sink vtable
//!     move core OUT (replace with NullSink) — session composites
//! ```
//!
//! The swap is pointer-cheap (Box moves) and happens once per pump at most.
//! Print requests and audio commands accumulate in the core's queues and
//! drain at composite time — the sink never needs to call back into the
//! session.

use nscripter_core::Result;
use nscripter_vm::visual_sink::{ImageRef, VisualSink};
use std::path::Path;

use crate::compositor::{composite, Framebuffer};
use crate::effects::{EffectKind, EffectState};
use crate::imageloader::Resources;
use crate::scene::Scene;
use crate::session::AudioCommand;
use crate::textwin::TextWindow;

/// A pending print request — effect resolution happens at composite time
/// because durations live in the machine's effect table.
pub struct PrintRequest {
    pub effect: i32,
    pub duration: Option<i32>,
}

/// The complete visual state + the sink implementation.
pub struct VisualCore {
    pub scene: Scene,
    pub resources: Resources,
    pub textwin: TextWindow,
    /// print requests since last composite
    pub print_requests: Vec<PrintRequest>,
    /// audio commands since last drain
    pub audio_pending: Vec<AudioCommand>,
    /// deferred page-turn: armed by `\` newpage, consumed by the next text
    newpage_pending: bool,
}

impl VisualCore {
    pub fn open(game_dir: &Path, font_bytes: Option<&[u8]>) -> Result<VisualCore> {
        let resources = Resources::open(game_dir)?;
        let mut textwin = TextWindow::new();
        if let Some(fb) = font_bytes {
            textwin.set_font(fb);
        }
        Ok(VisualCore {
            scene: Scene::new(800, 600),
            resources,
            textwin,
            print_requests: Vec::new(),
            audio_pending: Vec::new(),
            newpage_pending: false,
        })
    }

    /// Composite the current visual state into `fb` (no effect applied).
    pub fn composite_plain(&mut self, fb: &mut Framebuffer, now_ms: u64) {
        composite(&self.scene, fb);
        self.textwin.render(fb, now_ms);
    }
}

impl VisualSink for VisualCore {
    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }

    fn bg(&mut self, image: &ImageRef) {
        if let Ok(surf) = self.resources.load_image(image) {
            self.scene.background = Some(surf);
        }
        self.scene.bg_ref = Some(image.clone());
    }

    fn lsp(&mut self, no: i32, image: &ImageRef, x: i32, y: i32, hidden: bool) {
        if no < 0 {
            return;
        }
        let surf = self.resources.load_image(image).ok();
        let slot = self.scene.slot(no);
        slot.surface = surf;
        slot.x = x;
        slot.y = y;
        slot.cell = 0;
        if hidden {
            slot.hidden_until_print = true;
            slot.visible = false;
        } else {
            slot.visible = true;
        }
    }

    fn lsp2(&mut self, no: i32, image: &ImageRef, x: i32, y: i32) {
        // lsp2 extended slots share the same table in the corpus surface;
        // extended transform parameters are a later refinement
        self.lsp(no, image, x, y, false);
    }

    fn vsp(&mut self, no: i32, visible: bool) {
        if no < 0 {
            return;
        }
        self.scene.slot(no).visible = visible;
    }

    fn csp(&mut self, no: i32) {
        self.scene.clear_sprite(no);
    }

    fn cell(&mut self, no: i32, cell: i32) {
        if no < 0 {
            return;
        }
        self.scene.slot(no).cell = cell;
    }

    fn amsp(&mut self, no: i32, x: i32, y: i32) {
        if no < 0 {
            return;
        }
        let slot = self.scene.slot(no);
        slot.x = x;
        slot.y = y;
    }

    fn msp(&mut self, no: i32, dx: i32, dy: i32) {
        if no < 0 {
            return;
        }
        let slot = self.scene.slot(no);
        slot.x += dx;
        slot.y += dy;
    }

    fn cl(&mut self, plane: u8, _effect: i32) {
        let idx = match plane {
            b'l' | b'L' => 0,
            b'c' | b'C' => 1,
            b'r' | b'R' => 2,
            b'a' | b'A' => {
                self.scene.tachi = [None, None, None];
                return;
            }
            _ => return,
        };
        self.scene.tachi[idx] = None;
    }

    fn ld(&mut self, plane: u8, image: &ImageRef, _effect: i32) {
        let idx = match plane {
            b'l' | b'L' => 0,
            b'c' | b'C' => 1,
            b'r' | b'R' => 2,
            _ => return,
        };
        if let Ok(surf) = self.resources.load_image(image) {
            // tachi horizontal positioning per plane: left third centered,
            // center centered, right third centered — stock NScripter layout
            let w = self.scene.width as i32;
            let x = match idx {
                0 => (w / 4) - (surf.width as i32 / 2),
                1 => (w / 2) - (surf.width as i32 / 2),
                _ => (3 * w / 4) - (surf.width as i32 / 2),
            };
            self.scene.tachi[idx] = Some((surf, x));
        }
    }

    fn print(&mut self, effect: i32, duration: Option<i32>) {
        self.scene.reveal_hidden();
        self.print_requests.push(PrintRequest { effect, duration });
    }

    fn setwindow(&mut self, args: &[i32], _chrome: &ImageRef, _cx: i32, _cy: i32) {
        self.textwin.apply_setwindow(args);
    }

    fn text(&mut self, bytes: &[u8]) {
        self.text_prop(bytes, false);
    }

    fn text_prop(&mut self, bytes: &[u8], proportional: bool) {
        if self.newpage_pending {
            self.newpage_pending = false;
            self.textwin.clear();
        }
        self.textwin.emit_prop(bytes, proportional);
    }

    fn clickwait(&mut self) {
        // the typewriter pause is cadence-only for now; glyph emission is
        // already segmented by the VM's suspension
    }

    fn newpage(&mut self) {
        // `\` newpage semantics: click-wait FIRST, then the window clears as
        // the page turns. The sink fires at scan time, before the wait —
        // clearing here would erase text the player hasn't finished. The
        // page-turn is therefore deferred: arm a flag the next text emission
        // consumes (clear-then-emit). Matches the reference's page model.
        self.newpage_pending = true;
    }

    fn erasetextwindow(&mut self, _mode: i32) {
        self.textwin.clear();
    }

    fn locate(&mut self, x: i32, y: i32) {
        self.textwin.locate(x, y);
    }

    fn textcolor(&mut self, rgb: [u8; 3]) {
        self.textwin.color = rgb;
    }

    fn textspeed(&mut self, speed: i32) {
        // mapped into the emission clock at emit time; stored for the
        // typewriter layer — see textwin internals
        self.textwin_set_speed(speed);
    }

    fn quake(&mut self, _ax: i32, _ay: i32, _ms: i32) {}
    fn monocro(&mut self, _rgb: [u8; 3]) {}
    fn nega(&mut self, _mode: i32) {}
}

impl VisualCore {
    fn textwin_set_speed(&mut self, speed: i32) {
        // TextWindow.speed_ms is private-internal; expose through emit path.
        // Small direct bridge — the typewriter timing model treats the
        // speed as ms-per-glyph-class units.
        self.textwin.set_speed(speed.max(0) as u64);
    }

    /// Begin an effect interpolation. The machine's effect table resolves
    /// custom effect numbers to builtin types + default durations.
    pub fn begin_effect(
        &mut self,
        effect_no: i32,
        duration: Option<i32>,
        effect_type: i32,
        table_duration: i32,
        current_fb: &Framebuffer,
        now_ms: u64,
    ) -> Option<EffectState> {
        let kind = EffectKind::from_builtin(if effect_no >= 2 { effect_type } else { effect_no });
        let dur = duration.unwrap_or(table_duration).max(0) as u64;
        if kind == EffectKind::Instant || dur == 0 {
            return None;
        }
        let src = Framebuffer {
            width: current_fb.width,
            height: current_fb.height,
            rgba: current_fb.rgba.clone(),
        };
        let mut dst = Framebuffer::new(current_fb.width, current_fb.height);
        self.composite_plain(&mut dst, now_ms);
        Some(EffectState {
            kind,
            duration_ms: dur,
            elapsed_ms: 0,
            src,
            dst,
            mask: None,
            mask_width: 0,
            mask_height: 0,
        })
    }
}
