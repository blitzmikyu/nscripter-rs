//! The scene model: sprite slots, background, tachi planes, text window —
//! the mutable visual state the script surface drives.
//!
//! NScripter's compositing model is simpler than leaflegacy's (documented in
//! the engine plan §1.4): one background plane, a table of numbered sprite
//! slots with position/alpha/cell, three standing-picture planes (l/c/r) that
//! are conveniences over the same blit path, and the text window layer on top.
//! No backing-canvas crop choreography, no tone tables, no dual-plane BMPs.
//!
//! Alpha model: sprites are 32-bit RGBA after decode. The tagged-string modes
//! (`:a` half-alpha, `:c` cell grid, `:l`/`m` variants) determine how the
//! source image decodes into the sprite surface — the image loader owns that
//! interpretation. Blending is source-over with per-sprite alpha scaling
//! (the `cell`-independent `alpha` channel set through vsp-independent paths).

use nscripter_vm::visual_sink::ImageRef;

/// One decoded sprite image ready for compositing.
#[derive(Clone)]
pub struct SpriteSurface {
    pub width: u32,
    pub height: u32,
    /// RGBA8, row-major, alpha-premultiplied NOT applied — straight alpha
    /// matching the reference engine's SDL blit semantics.
    pub rgba: Vec<u8>,
    /// Cell grid: number of horizontal cells the surface divides into.
    /// `:c/w,h,c;` style images carry cell structure; cell 0 is the base.
    pub cells_x: u32,
    pub cells_y: u32,
}

impl SpriteSurface {
    pub fn cell_size(&self) -> (u32, u32) {
        (
            self.width / self.cells_x.max(1),
            self.height / self.cells_y.max(1),
        )
    }
}

/// A sprite slot in the scene table.
#[derive(Clone)]
pub struct SpriteSlot {
    pub surface: Option<SpriteSurface>,
    pub x: i32,
    pub y: i32,
    pub visible: bool,
    /// Loaded-but-hidden (lsph) state: visible flips true at the next print.
    pub hidden_until_print: bool,
    pub cell: i32,
    /// 0-255 alpha multiplier (255 = opaque).
    pub alpha: u8,
}

impl Default for SpriteSlot {
    fn default() -> Self {
        SpriteSlot {
            surface: None,
            x: 0,
            y: 0,
            visible: false,
            hidden_until_print: false,
            cell: 0,
            alpha: 255,
        }
    }
}

/// The complete scene state.
pub struct Scene {
    /// Background surface (the `bg` plane).
    pub background: Option<SpriteSurface>,
    /// Standing pictures l/c/r — separate planes in the reference engine
    /// with their own positioning; composited between bg and sprites.
    pub tachi: [Option<(SpriteSurface, i32)>; 3],
    /// Numbered sprite slots. Index = sprite number; corpus games use up to
    /// ~300 slots. Sparse growth on demand.
    pub sprites: Vec<SpriteSlot>,
    /// Screen dimensions (mode800: 800x600 fixed in the corpus).
    pub width: u32,
    pub height: u32,
    /// Files pending reload — the scene records image references so a print
    /// can re-resolve them lazily. The image loader cache keys off these.
    pub bg_ref: Option<ImageRef>,
}

impl Scene {
    pub fn new(width: u32, height: u32) -> Scene {
        Scene {
            background: None,
            tachi: [None, None, None],
            sprites: Vec::new(),
            width,
            height,
            bg_ref: None,
        }
    }

    fn grow(&mut self, no: i32) {
        if no >= 0 && no as usize >= self.sprites.len() {
            self.sprites.resize_with(no as usize + 32, SpriteSlot::default);
        }
    }

    pub fn slot(&mut self, no: i32) -> &mut SpriteSlot {
        self.grow(no);
        &mut self.sprites[no as usize]
    }

    pub fn slot_ref(&self, no: i32) -> Option<&SpriteSlot> {
        self.sprites.get(no as usize)
    }

    /// csp semantics: clear one slot; `csp -1` clears all.
    pub fn clear_sprite(&mut self, no: i32) {
        if no < 0 {
            for s in &mut self.sprites {
                *s = SpriteSlot::default();
            }
        } else {
            self.grow(no);
            self.sprites[no as usize] = SpriteSlot::default();
        }
    }

    /// print-time visibility resolution: lsph-hidden sprites become visible.
    pub fn reveal_hidden(&mut self) {
        for s in &mut self.sprites {
            if s.hidden_until_print {
                s.hidden_until_print = false;
                s.visible = true;
            }
        }
    }
}
