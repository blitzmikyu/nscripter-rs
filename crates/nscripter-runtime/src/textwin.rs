//! The text window layer: layout + glyph rendering + typewriter timing.
//!
//! The highest-fidelity-risk subsystem per the engine plan §1.3. Phase-2
//! scope implements the stock NScripter model — the monospaced Japanese
//! pipeline:
//!
//! - CP932 byte text, two-byte-aware (lead bytes 0x81-0x9f/0xe0-0xfc).
//! - Monospaced cells: font size from setwindow, full-width glyphs occupy
//!   one cell of `font_w` x `font_h`, half-width (ASCII) glyphs advance
//!   half the cell width.
//! - Word-wrap by cell width of the window; SJIS-aware (never split a
//!   two-byte character).
//! - Inline commands `!s<n>`/`!sd`/`!w<ms>`/`!d<ms>` — typewriter speed and
//!   wait directives — consumed during emission, affecting the typewriter
//!   clock but never rendering glyphs.
//! - `@` clickwait and `\` newpage stop emission until input; the VM
//!   already suspends at these points — the text window mirrors that
//!   cadence: glyphs appear progressively across pumped frames until the
//!   typewriter catches up with the VM-emitted text.
//!
//! The English-mode proportional pipeline (patches 0004-0009) is documented
//! phase-2-followup work: the census shows no corpus game uses english-mode
//! rendering natively (Binary Pot ships English TEXT in the stock renderer);
//! the translation-pack lane is the real consumer and gates phase 3.
//!
//! Font shaping: ab_glyph over a TTF the host supplies (production:
//! NotoSansCJK / per-game default.ttf). Glyph rasterization is cached per
//! (codepoint,size) — the typewriter re-renders constantly and uncached
//! rasterization would dominate frame cost.

use ab_glyph::{Font, FontVec, ScaleFont};
use std::collections::HashMap;

/// Text window geometry in pixels + font metrics.
#[derive(Clone, Debug)]
pub struct WindowGeometry {
    pub x: i32,
    pub y: i32,
    /// window width in text columns (full-width cells)
    pub cols: i32,
    /// window height in text rows
    pub rows: i32,
    pub font_w: i32,
    pub font_h: i32,
    /// line pitch (vertical advance per row) — usually font_h + spacing
    pub line_pitch: i32,
}

impl Default for WindowGeometry {
    fn default() -> Self {
        // mode800 stock defaults: bottom window, 24px font
        WindowGeometry {
            x: 185,
            y: 480,
            cols: 24,
            rows: 5,
            font_w: 26,
            font_h: 26,
            line_pitch: 26,
        }
    }
}

/// One positioned glyph in the text layer.
#[derive(Clone)]
struct Glyph {
    /// cp932 bytes of the character (1 or 2 bytes)
    bytes: [u8; 2],
    len: u8,
    x: i32,
    y: i32,
    /// virtual-ms timestamp when the glyph becomes visible (typewriter)
    visible_at_ms: u64,
    color: [u8; 3],
}

/// The text window state.
pub struct TextWindow {
    pub geom: WindowGeometry,
    glyphs: Vec<Glyph>,
    /// emission cursor in half-cell units (two per full-width cell) —
    /// the stock monospaced model measures horizontal position this way
    half_units: i32,
    cursor_x: i32,
    cursor_y: i32,
    /// typewriter clock: ms per glyph. 0 = instant.
    speed_ms: u64,
    /// virtual time of the emission stream — the timestamp counter glyphs
    /// are scheduled against
    emission_clock: u64,
    pub color: [u8; 3],
    /// window visible (texton/textoff)
    pub visible: bool,
    /// font bytes for shaping
    font: Option<FontVec>,
    /// glyph raster cache: (byte-pair key, size) -> (width,height,bitmap,xoff,yoff,advance)
    raster_cache: HashMap<(u16, i32), RasterGlyph>,
    /// default color
    default_color: [u8; 3],
}

struct RasterGlyph {
    width: usize,
    height: usize,
    /// alpha coverage bitmap, row-major
    bitmap: Vec<u8>,
    xoff: i32,
    yoff: i32,
    advance: f32,
}

impl TextWindow {
    pub fn new() -> TextWindow {
        TextWindow {
            geom: WindowGeometry::default(),
            glyphs: Vec::new(),
            half_units: 0,
            cursor_x: 0,
            cursor_y: 0,
            speed_ms: 0,
            emission_clock: 0,
            color: [0xff, 0xff, 0xff],
            visible: true,
            font: None,
            raster_cache: HashMap::new(),
            default_color: [0xff, 0xff, 0xff],
        }
    }

    pub fn set_font(&mut self, bytes: &[u8]) {
        if let Ok(font) = FontVec::try_from_vec(bytes.to_vec()) {
            self.font = Some(font);
        }
    }

    /// Set the typewriter speed (ms units per the stock model).
    pub fn set_speed(&mut self, speed_ms: u64) {
        self.speed_ms = speed_ms;
    }

    /// Apply setwindow geometry. The args vector is the raw ints in command
    /// order: x,y,cols,rows,font_w,font_h,speed,bold,shadow,ruby,chrome_flag.
    pub fn apply_setwindow(&mut self, args: &[i32]) {
        if args.len() >= 4 {
            self.geom.x = args[0];
            self.geom.y = args[1];
            self.geom.cols = args[2];
            self.geom.rows = args[3];
        }
        if args.len() >= 6 {
            self.geom.font_w = args[4];
            self.geom.font_h = args[5];
            self.geom.line_pitch = args[5];
        }
        self.cursor_x = 0;
        self.cursor_y = 0;
    }

    pub fn clear(&mut self) {
        self.glyphs.clear();
        self.half_units = 0;
        self.cursor_x = 0;
        self.cursor_y = 0;
    }

    pub fn locate(&mut self, x: i32, y: i32) {
        self.cursor_x = x;
        self.half_units = x * 2;
        self.cursor_y = y;
    }

    /// Emit CP932 text bytes into the window. Inline !s/!w/!d commands are
    /// consumed for timing; `@`/`\` never reach here (the VM suspends at
    /// them — emission is segmented).
    pub fn emit(&mut self, bytes: &[u8]) {
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            // inline commands
            if b == b'!' && i + 1 < bytes.len() {
                let (consumed, speed, wait) = parse_inline(&bytes[i..]);
                if consumed > 0 {
                    if let Some(s) = speed {
                        self.speed_ms = s;
                    }
                    if let Some(w) = wait {
                        self.emission_clock += w;
                    }
                    i += consumed;
                    continue;
                }
            }
            // color directive #rrggbb at line start position
            if b == b'#' && i + 6 < bytes.len() {
                let mut ok = true;
                for k in 1..7 {
                    if !bytes[i + k].is_ascii_hexdigit() {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    self.color = [
                        hex2(bytes[i + 1], bytes[i + 2]),
                        hex2(bytes[i + 3], bytes[i + 4]),
                        hex2(bytes[i + 5], bytes[i + 6]),
                    ];
                    i += 7;
                    continue;
                }
            }
            let two = is_two_byte(b) && i + 1 < bytes.len();
            let (gbytes, glen, adv_cells) = if two {
                ([b, bytes[i + 1]], 2u8, 1.0f32)
            } else {
                ([b, 0], 1u8, 0.5f32)
            };
            // newline inside the emission (rare — the VM segments at @/\)
            if b == b'\n' {
                self.half_units = 0;
                self.cursor_x = 0;
                self.cursor_y += 1;
                i += 1;
                continue;
            }
            let cell_w = self.geom.font_w.max(1);
            let _ = adv_cells;
            // horizontal position: half-units map onto the cell grid —
            // one full cell = font_w pixels = 2 half-units
            let x = self.geom.x + self.half_units * cell_w / 2;
            let y = self.geom.y + self.cursor_y * self.geom.line_pitch;
            // typewriter scheduling
            let visible_at = self.emission_clock;
            self.emission_clock += if self.speed_ms == 0 {
                0
            } else {
                self.speed_ms / 4 // per-glyph fraction; corpus speeds are per-line units
            };
            self.glyphs.push(Glyph {
                bytes: gbytes,
                len: glen,
                x,
                y,
                visible_at_ms: visible_at,
                color: self.color,
            });
            // advance cursor: full-width glyphs take one cell; half-width
            // glyphs pack two-per-cell — tracked fractionally in half-cell
            // units, rounded down for the column test. The stock monospaced
            // model measures in half-width units internally.
            self.half_units += if two { 2 } else { 1 };
            self.cursor_x = self.half_units / 2;
            // wrap: the window width in half-units is cols*2
            if self.half_units >= self.geom.cols * 2 {
                self.half_units = 0;
                self.cursor_x = 0;
                self.cursor_y += 1;
                if self.cursor_y >= self.geom.rows {
                    // page full — stock behavior: scroll or wait for newpage;
                    // the VM drives newpage at '\', so overflow here just clips
                    self.cursor_y = self.geom.rows - 1;
                }
            }
            i += glen as usize;
        }
    }

    /// Render visible glyphs (visible_at <= now) into the framebuffer.
    pub fn render(&mut self, fb: &mut crate::compositor::Framebuffer, now_ms: u64) {
        if !self.visible {
            return;
        }
        let font = match &self.font {
            Some(f) => f,
            None => return, // no font — nothing renders (host must supply)
        };
        let size = self.geom.font_h.max(8) as f32;
        let glyphs = self.glyphs.clone();
        for g in &glyphs {
            if g.visible_at_ms > now_ms {
                continue;
            }
            let key = if g.len == 2 {
                ((g.bytes[0] as u16) << 8) | g.bytes[1] as u16
            } else {
                g.bytes[0] as u16
            };
            let cache_key = (key, self.geom.font_h);
            if !self.raster_cache.contains_key(&cache_key) {
                let raster = rasterize(font, &g.bytes[..g.len as usize], size);
                self.raster_cache.insert(cache_key, raster);
            }
            let raster = &self.raster_cache[&cache_key];
            // blit coverage bitmap tinted with the glyph color
            for ry in 0..raster.height {
                let dy = g.y + raster.yoff + ry as i32;
                if dy < 0 || dy >= fb.height as i32 {
                    continue;
                }
                for rx in 0..raster.width {
                    let dx = g.x + raster.xoff + rx as i32;
                    if dx < 0 || dx >= fb.width as i32 {
                        continue;
                    }
                    let cov = raster.bitmap[ry * raster.width + rx] as u32;
                    if cov == 0 {
                        continue;
                    }
                    let di = ((dy as u32 * fb.width + dx as u32) * 4) as usize;
                    let inv = 255 - cov;
                    for c in 0..3 {
                        let s = g.color[c] as u32;
                        let d = fb.rgba[di + c] as u32;
                        fb.rgba[di + c] = ((s * cov + d * inv) / 255) as u8;
                    }
                    fb.rgba[di + 3] = 255;
                }
            }
        }
    }

    /// CP932 half-width characters pack two-per-cell in the stock monospaced
    /// layout. Exact cursor advance accounting.
    pub fn cursor(&self) -> (i32, i32) {
        (self.cursor_x, self.cursor_y)
    }
}

fn is_two_byte(b: u8) -> bool {
    (0x81..=0x9f).contains(&b) || (0xe0..=0xfc).contains(&b)
}

fn hex2(a: u8, b: u8) -> u8 {
    fn nib(x: u8) -> u8 {
        match x {
            b'0'..=b'9' => x - b'0',
            b'a'..=b'f' => x - b'a' + 10,
            b'A'..=b'F' => x - b'A' + 10,
            _ => 0,
        }
    }
    nib(a) << 4 | nib(b)
}

/// Parse an inline command at `bytes` (starting with '!'). Returns
/// (consumed_len, speed_setting, wait_ms).
fn parse_inline(bytes: &[u8]) -> (usize, Option<u64>, Option<u64>) {
    if bytes.len() < 2 || bytes[0] != b'!' {
        return (0, None, None);
    }
    match bytes[1] {
        b's' => {
            if bytes.get(2) == Some(&b'd') {
                // !sd — default speed
                return (3, Some(0), None);
            }
            let mut p = 2;
            let mut n = 0u64;
            while p < bytes.len() && bytes[p].is_ascii_digit() {
                n = n * 10 + (bytes[p] - b'0') as u64;
                p += 1;
            }
            (p, Some(n), None)
        }
        b'w' | b'd' => {
            let mut p = 2;
            let mut n = 0u64;
            while p < bytes.len() && bytes[p].is_ascii_digit() {
                n = n * 10 + (bytes[p] - b'0') as u64;
                p += 1;
            }
            if p == 2 {
                return (0, None, None);
            }
            (p, None, Some(n))
        }
        _ => (0, None, None),
    }
}

/// Rasterize one CP932 character through ab_glyph.
fn rasterize(font: &FontVec, bytes: &[u8], size: f32) -> RasterGlyph {
    // decode cp932 to unicode
    let (cow, _, _) = encoding_rs::SHIFT_JIS.decode(bytes);
    let ch = cow.chars().next().unwrap_or('?');
    let scaled = font.as_scaled(size);
    let glyph = scaled.scaled_glyph(ch);
    if let Some(outlined) = font.outline_glyph(glyph) {
        let bounds = outlined.px_bounds();
        let w = bounds.width().ceil() as usize;
        let h = bounds.height().ceil() as usize;
        let mut bitmap = vec![0u8; w * h];
        outlined.draw(|x, y, c| {
            let idx = y as usize * w + x as usize;
            if idx < bitmap.len() {
                bitmap[idx] = (c * 255.0) as u8;
            }
        });
        RasterGlyph {
            width: w,
            height: h,
            bitmap,
            xoff: bounds.min.x as i32,
            yoff: bounds.min.y as i32,
            advance: scaled.h_advance(font.glyph_id(ch)),
        }
    } else {
        RasterGlyph {
            width: 0,
            height: 0,
            bitmap: Vec::new(),
            xoff: 0,
            yoff: 0,
            advance: size / 2.0,
        }
    }
}
