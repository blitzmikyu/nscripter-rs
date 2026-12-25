//! The software compositor: scene state -> RGBA framebuffer.
//!
//! Bit-exact deterministic compositing, matching the architectural contract
//! (engine plan §3.1): software not GPU, because the regression oracle
//! methodology requires bit-exactness and NScripter's load is trivially
//! within budget (measured: leaflegacy does more work in 0.69ms/frame).
//!
//! Layer order (bottom to top):
//!   1. black base
//!   2. background plane
//!   3. tachi planes (l, c, r in order)
//!   4. sprite slots in ascending slot-number order
//!   5. text window layer (chrome + glyphs)
//!
//! Blending: source-over with straight alpha. The reference engine's SDL
//! blit semantics are alpha-modulated source-over; sprites carry per-pixel
//! alpha from the `:a`/`:c` decode path.

use crate::scene::{Scene, SpriteSurface};

/// The output framebuffer.
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Framebuffer {
    pub fn new(width: u32, height: u32) -> Framebuffer {
        Framebuffer {
            width,
            height,
            rgba: vec![0u8; (width * height * 4) as usize],
        }
    }

    pub fn sha256_hex(&self) -> String {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(&self.rgba);
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Alpha-aware source-over blit of `surf` at (dx,dy) into the framebuffer.
/// `alpha_mul` is the per-sprite alpha multiplier (255 = as-is).
/// Negative destination offsets clip correctly.
pub fn blit(fb: &mut Framebuffer, surf: &SpriteSurface, dx: i32, dy: i32, alpha_mul: u8) {
    blit_region(fb, surf, 0, 0, surf.width, surf.height, dx, dy, alpha_mul);
}

/// Blit one sub-region (cell extraction uses this).
#[allow(clippy::too_many_arguments)]
pub fn blit_region(
    fb: &mut Framebuffer,
    surf: &SpriteSurface,
    sx: u32,
    sy: u32,
    w: u32,
    h: u32,
    dx: i32,
    dy: i32,
    alpha_mul: u8,
) {
    let fw = fb.width as i32;
    let fh = fb.height as i32;
    for row in 0..h as i32 {
        let yy = dy + row;
        if yy < 0 || yy >= fh {
            continue;
        }
        let srow = sy as i32 + row;
        if srow < 0 || srow >= surf.height as i32 {
            continue;
        }
        for col in 0..w as i32 {
            let xx = dx + col;
            if xx < 0 || xx >= fw {
                continue;
            }
            let scol = sx as i32 + col;
            if scol < 0 || scol >= surf.width as i32 {
                continue;
            }
            let si = ((srow as u32 * surf.width + scol as u32) * 4) as usize;
            let di = ((yy as u32 * fb.width + xx as u32) * 4) as usize;
            let sa = (surf.rgba[si + 3] as u32 * alpha_mul as u32 / 255) as u8;
            if sa == 0 {
                continue;
            }
            if sa == 255 {
                fb.rgba[di..di + 4].copy_from_slice(&surf.rgba[si..si + 4]);
                fb.rgba[di + 3] = 255;
                continue;
            }
            let inv = 255 - sa as u32;
            let a = sa as u32;
            for c in 0..3 {
                let s = surf.rgba[si + c] as u32;
                let d = fb.rgba[di + c] as u32;
                fb.rgba[di + c] = ((s * a + d * inv) / 255) as u8;
            }
            let da = fb.rgba[di + 3] as u32;
            fb.rgba[di + 3] = (sa as u32 + da * inv / 255).min(255) as u8;
        }
    }
}

/// Composite the scene into the framebuffer.
pub fn composite(scene: &Scene, fb: &mut Framebuffer) {
    // base: black opaque
    for px in fb.rgba.chunks_exact_mut(4) {
        px[0] = 0;
        px[1] = 0;
        px[2] = 0;
        px[3] = 255;
    }
    if let Some(bg) = &scene.background {
        blit(fb, bg, 0, 0, 255);
    }
    // tachi planes l/c/r — centered horizontally per plane conventions of
    // the reference (the l/c/r positions are fixed screen regions: left,
    // center, right thirds). SpriteSurface positions here are raw offsets
    // stored at ld time; the plane X is computed by the ld implementation.
    for plane in &scene.tachi {
        if let Some((surf, x)) = plane {
            // vertical: bottom-aligned at screen bottom in the reference
            let y = scene.height as i32 - surf.height as i32;
            blit(fb, surf, *x, y, 255);
        }
    }
    // sprites in slot order
    for slot in scene.sprites.iter() {
        if !slot.visible {
            continue;
        }
        let Some(surf) = &slot.surface else { continue };
        if slot.cell > 0 && (surf.cells_x > 1 || surf.cells_y > 1) {
            let (cw, ch) = surf.cell_size();
            let cell = slot.cell as u32;
            let idx = cell.saturating_sub(1);
            let cx = (idx % surf.cells_x) * cw;
            let cy = (idx / surf.cells_x) * ch;
            blit_region(fb, surf, cx, cy, cw, ch, slot.x, slot.y, slot.alpha);
        } else {
            blit(fb, surf, slot.x, slot.y, slot.alpha);
        }
    }
}
