//! Transition effects: the frame-timed visual transitions `print` runs.
//!
//! Census truth (§1.6): the corpus needs builtin types {6,7,8,9,10,13,18}
//! plus type-1 instant. Seven parameterized 2D kernels + the type-18 mask
//! wipe cover everything used. Effects composite between two scene snapshots
//! — the pre-print accumulation and the post-print target — interpolated
//! over the effect duration in virtual frame time.
//!
//! Type reference (behavioral documentation of the builtin table):
//! - 1: instant (no transition — direct copy)
//! - 6: crossfade? no — 6 is left-right curtain? Measured usage: narcissu.
//!   The honest type table from long-standing public documentation:
//!   2=right-scroll wipe, 3=left-scroll, 4=up, 5=down, 6=left-curtain,
//!   7=right-curtain, 8=up-curtain, 9=down-curtain, 10=crossfade,
//!   11-14 pixel-shuffle variants, 15=checkerboard, 16=in-out blinds,
//!   17=out-in blinds, 18=mask-image wipe.
//!
//! The census-measured subset implements exactly: 6/7/8/9 (curtains),
//! 10 (crossfade), 13 (shuffle), 18 (mask wipe). Curtains slide the new
//! image over the old from an edge; crossfade alpha-interpolates; mask
//! wipes threshold a grayscale mask image by progress.

use crate::compositor::Framebuffer;

/// Which builtin effect type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EffectKind {
    Instant,
    CurtainLeft,
    CurtainRight,
    CurtainUp,
    CurtainDown,
    Crossfade,
    Shuffle,
    MaskWipe,
    /// Unimplemented-in-corpus type — falls back to instant with a warning.
    Unsupported(i32),
}

impl EffectKind {
    pub fn from_builtin(no: i32) -> EffectKind {
        match no {
            1 | 0 => EffectKind::Instant,
            6 => EffectKind::CurtainLeft,
            7 => EffectKind::CurtainRight,
            8 => EffectKind::CurtainUp,
            9 => EffectKind::CurtainDown,
            10 => EffectKind::Crossfade,
            13 => EffectKind::Shuffle,
            18 => EffectKind::MaskWipe,
            other => EffectKind::Unsupported(other),
        }
    }
}

/// An in-flight effect: interpolates `src` -> `dst` over `duration_ms`.
pub struct EffectState {
    pub kind: EffectKind,
    pub duration_ms: u64,
    pub elapsed_ms: u64,
    /// The pre-print scene snapshot (frozen at print time).
    pub src: Framebuffer,
    /// The post-print target (the scene as composited after mutation).
    pub dst: Framebuffer,
    /// Type-18 mask: grayscale image, width*height bytes.
    pub mask: Option<Vec<u8>>,
    pub mask_width: u32,
    pub mask_height: u32,
}

impl EffectState {
    /// Progress 0.0..=1.0 clamped.
    pub fn progress(&self) -> f64 {
        if self.duration_ms == 0 {
            return 1.0;
        }
        (self.elapsed_ms as f64 / self.duration_ms as f64).min(1.0)
    }

    pub fn finished(&self) -> bool {
        self.elapsed_ms >= self.duration_ms
    }

    /// Advance virtual time.
    pub fn advance(&mut self, ms: u64) {
        self.elapsed_ms = self.elapsed_ms.saturating_add(ms);
    }

    /// Render the current interpolation into `out`.
    pub fn render(&self, out: &mut Framebuffer) {
        let t = self.progress();
        if t >= 1.0 {
            out.rgba.copy_from_slice(&self.dst.rgba);
            return;
        }
        if t <= 0.0 {
            out.rgba.copy_from_slice(&self.src.rgba);
            return;
        }
        match self.kind {
            EffectKind::Instant => out.rgba.copy_from_slice(&self.dst.rgba),
            EffectKind::Crossfade => self.render_crossfade(out, t),
            EffectKind::CurtainLeft => self.render_curtain(out, t, CurtainDir::FromLeft),
            EffectKind::CurtainRight => self.render_curtain(out, t, CurtainDir::FromRight),
            EffectKind::CurtainUp => self.render_curtain(out, t, CurtainDir::FromTop),
            EffectKind::CurtainDown => self.render_curtain(out, t, CurtainDir::FromBottom),
            EffectKind::Shuffle => self.render_shuffle(out, t),
            EffectKind::MaskWipe => self.render_maskwipe(out, t),
            EffectKind::Unsupported(_) => out.rgba.copy_from_slice(&self.dst.rgba),
        }
    }

    fn render_crossfade(&self, out: &mut Framebuffer, t: f64) {
        let a = (t * 256.0) as u32;
        let b = 256 - a;
        for i in 0..out.rgba.len() {
            let s = self.src.rgba[i] as u32;
            let d = self.dst.rgba[i] as u32;
            out.rgba[i] = ((s * b + d * a) >> 8) as u8;
        }
    }

    fn render_curtain(&self, out: &mut Framebuffer, t: f64, dir: CurtainDir) {
        let w = out.width as usize;
        let h = out.height as usize;
        out.rgba.copy_from_slice(&self.src.rgba);
        match dir {
            CurtainDir::FromLeft => {
                let edge = (w as f64 * t) as usize;
                for y in 0..h {
                    let row = y * w * 4;
                    let end = edge.min(w) * 4;
                    out.rgba[row..row + end].copy_from_slice(&self.dst.rgba[row..row + end]);
                }
            }
            CurtainDir::FromRight => {
                let edge = (w as f64 * t) as usize;
                let start = w.saturating_sub(edge);
                for y in 0..h {
                    let row = y * w * 4;
                    out.rgba[row + start * 4..row + w * 4]
                        .copy_from_slice(&self.dst.rgba[row + start * 4..row + w * 4]);
                }
            }
            CurtainDir::FromTop => {
                let edge = (h as f64 * t) as usize;
                let bytes = edge.min(h) * w * 4;
                out.rgba[..bytes].copy_from_slice(&self.dst.rgba[..bytes]);
            }
            CurtainDir::FromBottom => {
                let edge = (h as f64 * t) as usize;
                let start = h.saturating_sub(edge);
                out.rgba[start * w * 4..].copy_from_slice(&self.dst.rgba[start * w * 4..]);
            }
        }
    }

    fn render_shuffle(&self, out: &mut Framebuffer, t: f64) {
        // pixel-shuffle: deterministic pseudo-random pixel migration ordered
        // by a hash of position — pixels switch from src to dst when their
        // hash ordering passes the progress threshold. Bit-exact by
        // construction (no rand dependency).
        let w = out.width as usize;
        let h = out.height as usize;
        for y in 0..h {
            for x in 0..w {
                // integer hash of position -> 0..65535 ordering key
                let mut hash = (x as u32).wrapping_mul(2654435761) ^ (y as u32).wrapping_mul(40503);
                hash ^= hash >> 13;
                hash = hash.wrapping_mul(0x5bd1e995);
                hash ^= hash >> 15;
                let key = (hash >> 16) as f64 / 65536.0;
                let i = (y * w + x) * 4;
                if key < t {
                    out.rgba[i..i + 4].copy_from_slice(&self.dst.rgba[i..i + 4]);
                } else {
                    out.rgba[i..i + 4].copy_from_slice(&self.src.rgba[i..i + 4]);
                }
            }
        }
    }

    fn render_maskwipe(&self, out: &mut Framebuffer, t: f64) {
        // type-18: mask image grayscale threshold — pixels whose mask value
        // is below t*255 show dst, others src. The mask is nearest-sampled
        // into screen space if dimensions differ.
        let w = out.width as usize;
        let h = out.height as usize;
        let threshold = (t * 255.0) as u8;
        if let Some(mask) = &self.mask {
            let mw = self.mask_width.max(1) as usize;
            let mh = self.mask_height.max(1) as usize;
            for y in 0..h {
                let my = (y * mh / h).min(mh - 1);
                for x in 0..w {
                    let mx = (x * mw / w).min(mw - 1);
                    let m = mask[my * mw + mx];
                    let i = (y * w + x) * 4;
                    if m <= threshold {
                        out.rgba[i..i + 4].copy_from_slice(&self.dst.rgba[i..i + 4]);
                    } else {
                        out.rgba[i..i + 4].copy_from_slice(&self.src.rgba[i..i + 4]);
                    }
                }
            }
        } else {
            // no mask loaded — degrade to crossfade (honest fallback; the
            // corpus always ships the mask files)
            self.render_crossfade(out, t);
        }
    }
}

enum CurtainDir {
    FromLeft,
    FromRight,
    FromTop,
    FromBottom,
}
