//! The text window layer: layout + glyph rendering + typewriter timing.
//!
//! Two rendering pipelines, selected per text token by the proportionality
//! flag the VM derives (END_1BYTE_CHAR parity):
//!
//! **Monospaced (JP stock)**: CP932 byte text, two-byte-aware. Full-width
//! glyphs occupy one cell of `font_w` x `font_h`; half-width glyphs advance
//! half a cell. Wrap by window columns, SJIS-safe.
//!
//! **Proportional (english mode / backtick lines)** — the oracle-measured
//! pipeline (patches 0004/0007/0008/0009 behavioral specs):
//! - glyph advances measured per-glyph from font metrics in fractional
//!   half-width units: `(advance_px + spacing) * 2 / pitch` where spacing
//!   is `pitch - font_size` (the setwindow pitch increment argument).
//! - pair kerning applied before each glyph when a previous glyph exists
//!   on the line.
//! - ASCII word wrap: at a whitespace-delimited word start, the whole word
//!   is measured; if it crosses the line end and fits on a fresh line, the
//!   line breaks before the word. Overlong words degrade to per-glyph
//!   breaking (the hopeless-word fallback).
//! - `@`/`\` are controls, not printable word bytes; space bytes terminate
//!   words. Only the FIRST printable byte of a word is wrap-eligible.
//! - baseline placement: the font baseline sits at `cell_y + box - descent`
//!   so descender glyphs (y/j/g/p/q) keep their tails inside the cell —
//!   the patch-0008 correction. Ink taller than the cell (CJK) keeps the
//!   legacy centering; ink that would clip the cell top but fits gets
//!   top-anchored (the 'f' case).
//!
//! Inline commands `!s<n>`/`!sd`/`!w<ms>`/`!d<ms>` — typewriter speed and
//! wait directives — consumed during emission, never rendering glyphs.
//!
//! Font shaping: ab_glyph over a TTF the host supplies. Glyph rasterization
//! is cached per (codepoint,size).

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
    /// horizontal pitch: full-width cell advance = font_w + pitch_inc_x
    /// (setwindow arg 7/8 semantics: pitch_xy = arg + font_size_xy)
    pub pitch_inc_x: i32,
    /// vertical line pitch increment — line pitch = font_h + pitch_inc_y
    pub pitch_inc_y: i32,
}

impl Default for WindowGeometry {
    fn default() -> Self {
        // mode800 stock defaults: bottom window, 26px font
        WindowGeometry {
            x: 185,
            y: 480,
            cols: 24,
            rows: 5,
            font_w: 26,
            font_h: 26,
            pitch_inc_x: 0,
            pitch_inc_y: 0,
        }
    }
}

impl WindowGeometry {
    pub fn pitch_x(&self) -> f32 {
        (self.font_w + self.pitch_inc_x) as f32
    }
    pub fn line_pitch(&self) -> i32 {
        self.font_h + self.pitch_inc_y
    }
    /// inter-glyph spacing term the proportional advance includes:
    /// pitch - font_size (oracle proportionalPixelsToHankaku include_spacing)
    fn spacing_x(&self) -> f32 {
        self.pitch_x() - self.font_w as f32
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
    /// baseline-corrected vertical blit offset computed at emission:
    /// the y pixel of the glyph ink top relative to (x,y) emission origin
    baseline_y: i32,
}

/// The text window state.
pub struct TextWindow {
    pub geom: WindowGeometry,
    glyphs: Vec<Glyph>,
    /// emission cursor in fractional half-width units (two per full cell) —
    /// the oracle FontInfo::xy model is double-precision half-width units
    xy_halfunits: f64,
    cursor_y_units: f64,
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
    /// glyph raster cache: (byte-pair key, size) -> raster
    raster_cache: HashMap<(u16, i32), RasterGlyph>,
    /// default color
    default_color: [u8; 3],
    /// proportional-mode previous-glyph unicode for kerning (reset per line)
    prev_prop_unicode: Option<u16>,
    /// the indent margin in half-width units (oracle indent_offset*2) —
    /// set by indent control lines; corpus games rarely use it, default 0
    indent_halfunits: f64,
}

struct RasterGlyph {
    width: usize,
    height: usize,
    /// alpha coverage bitmap, row-major
    bitmap: Vec<u8>,
    /// ink bounds relative to the pen origin at the baseline:
    /// minx/miny in pixels (miny negative for ink above baseline)
    minx: i32,
    miny: i32,
    maxy: i32,
    advance: f32,
}

impl TextWindow {
    pub fn new() -> TextWindow {
        TextWindow {
            geom: WindowGeometry::default(),
            glyphs: Vec::new(),
            xy_halfunits: 0.0,
            cursor_y_units: 0.0,
            speed_ms: 0,
            emission_clock: 0,
            color: [0xff, 0xff, 0xff],
            visible: true,
            font: None,
            raster_cache: HashMap::new(),
            default_color: [0xff, 0xff, 0xff],
            prev_prop_unicode: None,
            indent_halfunits: 0.0,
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
    /// order: x,y,cols,rows,font_w,font_h,pitch_inc_x,pitch_inc_y,speed,bold,
    /// shadow,ruby,chrome_flag. (oracle: pitch_xy[i] = arg + font_size_xy[i].)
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
        }
        if args.len() >= 8 {
            self.geom.pitch_inc_x = args[6];
            self.geom.pitch_inc_y = args[7];
        }
        self.xy_halfunits = 0.0;
        self.cursor_y_units = 0.0;
        self.prev_prop_unicode = None;
    }

    pub fn clear(&mut self) {
        self.glyphs.clear();
        self.xy_halfunits = 0.0;
        self.cursor_y_units = 0.0;
        self.prev_prop_unicode = None;
    }

    pub fn locate(&mut self, x: i32, y: i32) {
        self.xy_halfunits = x as f64 * 2.0;
        self.cursor_y_units = y as f64 * 2.0;
        self.prev_prop_unicode = None;
    }

    /// current pen x pixel for a half-unit position
    fn pen_x(&self, halfunits: f64) -> i32 {
        (halfunits * self.geom.pitch_x() as f64 / 2.0 + 0.000001) as i32 + self.geom.x
    }
    fn pen_y(&self) -> i32 {
        (self.cursor_y_units * self.geom.line_pitch() as f64 / 2.0 + 0.000001) as i32 + self.geom.y
    }

    fn newline(&mut self) {
        self.xy_halfunits = self.indent_halfunits;
        self.cursor_y_units += 2.0;
        self.prev_prop_unicode = None;
    }

    /// line end in half-width units: num_xy*2
    fn line_end(&self) -> f64 {
        self.geom.cols as f64 * 2.0
    }

    /// Emit CP932 text bytes into the window — monospaced path.
    /// Inline !s/!w/!d commands are consumed for timing; `@`/`\` never reach
    /// here (the VM suspends at them — emission is segmented).
    pub fn emit(&mut self, bytes: &[u8]) {
        self.emit_inner(bytes, false)
    }

    /// Emit with the proportionality flag (END_1BYTE_CHAR parity).
    pub fn emit_prop(&mut self, bytes: &[u8], proportional: bool) {
        self.emit_inner(bytes, proportional)
    }

    fn emit_inner(&mut self, bytes: &[u8], proportional: bool) {
        if !proportional {
            self.prev_prop_unicode = None;
        }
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
            // color directive #rrggbb — JP mode only in the oracle
            // (`!(END_1BYTE_CHAR)` guard); proportional text treats it literally
            if !proportional && b == b'#' && i + 6 < bytes.len() {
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
            let (gbytes, glen) = if two {
                ([b, bytes[i + 1]], 2u8)
            } else {
                ([b, 0], 1u8)
            };
            // newline inside the emission
            if b == b'\n' {
                self.xy_halfunits = 0.0;
                self.cursor_y_units += 2.0;
                self.prev_prop_unicode = None;
                i += 1;
                continue;
            }

            // ---------- layout ----------
            let unicode = decode_unicode(&gbytes[..glen as usize]);
            if proportional {
                // ASCII word wrap: measure the whole word at word starts.
                if self.should_wrap_word(&bytes[i..]) {
                    self.newline();
                }
                // per-glyph metrics
                let mut advance_hu = 1.0f64;
                let mut kern_hu = 0.0f64;
                if let Some(font) = &self.font {
                    let size = self.geom.font_h.max(8) as f32 * RASTER_SCALE;
                    let scaled = font.as_scaled(size);
                    let glyph_id = font.glyph_id(char::from_u32(unicode as u32).unwrap_or('\u{fffd}'));
                    // advance: TTF_GlyphMetrics returns INTEGER pixels —
                    // FreeType hinting rounds horizontal advances to whole
                    // pixels at these sizes. The oracle's advance arithmetic
                    // consumes those integers; match by rounding.
                    let adv_px = scaled.h_advance(glyph_id).round();
                    advance_hu = px_to_hankaku(&self.geom, adv_px, true) as f64;
                    if let Some(prev) = self.prev_prop_unicode {
                        let kern_px = scaled.kern(font.glyph_id(char::from_u32(prev as u32).unwrap_or('\u{fffd}')), glyph_id);
                        if kern_px != 0.0 {
                            // kerning is integer pixels in the oracle too
                            kern_hu = px_to_hankaku(&self.geom, kern_px.round(), false) as f64;
                        }
                    }
                }
                // line-edge check: wrap when the glyph itself crosses
                if self.xy_halfunits > 0.001
                    && self.xy_halfunits + kern_hu + advance_hu > self.line_end() + 0.001
                {
                    self.newline();
                    kern_hu = 0.0;
                }
                if kern_hu != 0.0 {
                    self.xy_halfunits += kern_hu;
                }
                self.emit_glyph(gbytes, glen, unicode, true);
                self.xy_halfunits += advance_hu;
                self.prev_prop_unicode = Some(unicode);
            } else {
                // monospaced: fixed advance — full-width 2 half-units,
                // half-width 1 half-unit
                let adv = if two { 2.0 } else { 1.0 };
                if self.xy_halfunits + adv > self.line_end() + 0.001 {
                    self.newline();
                }
                self.emit_glyph(gbytes, glen, unicode, false);
                self.xy_halfunits += adv;
            }
            // vertical overflow clips (the VM drives newpage at '\')
            if self.cursor_y_units >= self.geom.rows as f64 * 2.0 {
                self.cursor_y_units = (self.geom.rows - 1) as f64 * 2.0;
            }
            i += glen as usize;
        }
    }

    /// push one glyph at the current pen position with typewriter scheduling
    fn emit_glyph(&mut self, gbytes: [u8; 2], glen: u8, unicode: u16, proportional: bool) {
        let x = self.pen_x(self.xy_halfunits);
        let cell_y = self.pen_y();
        // baseline placement (patch 0008): baseline at cell_y + box - descent
        // in font-pixel space. box = font_h. Guard cases handled at raster
        // time — the blit y is baseline_y + ink miny, computed in render.
        let baseline_y = cell_y + self.baseline_offset(unicode);
        let visible_at = self.emission_clock;
        self.emission_clock += if self.speed_ms == 0 {
            0
        } else {
            self.speed_ms / 4
        };
        let _ = proportional;
        self.glyphs.push(Glyph {
            bytes: gbytes,
            len: glen,
            x,
            y: cell_y,
            visible_at_ms: visible_at,
            color: self.color,
            baseline_y,
        });
    }

    /// baseline offset within the cell per patch 0008: the font baseline
    /// sits at `box - descent` measured from the cell top, so descender
    /// glyphs keep exactly the font's descent room inside the cell.
    /// Guard cases (top-anchoring, oversized-ink centering) are applied at
    /// blit time in render() where the raster ink metrics are available.
    fn baseline_offset(&mut self, _unicode: u16) -> i32 {
        let font = match &self.font {
            Some(f) => f.clone(),
            None => return self.geom.font_h,
        };
        let size = self.geom.font_h.max(8) as f32 * RASTER_SCALE;
        let scaled = font.as_scaled(size);
        let descent = -scaled.descent(); // ab_glyph descent is negative
        let boxh = self.geom.font_h as f32;
        (boxh - descent).round() as i32
    }

    /// ASCII word-wrap decision per the oracle shouldWrapProportionalWord:
    /// only at whitespace-delimited word starts, measure the full word,
    /// wrap when it crosses the line end and fits on a fresh line.
    fn should_wrap_word(&self, rest: &[u8]) -> bool {
        if rest.is_empty() {
            return false;
        }
        let ch = rest[0];
        if !is_prop_word_char(ch) {
            return false;
        }
        // mid-word bytes use the per-glyph fallback
        if let Some(prev) = self.prev_prop_unicode {
            if prev <= 0x7e && is_prop_word_char(prev as u8) {
                return false;
            }
        }
        let line_end = self.line_end();
        let wrapped_start = self.indent_halfunits;
        // never wrap a word already at the start of a line
        if self.xy_halfunits <= wrapped_start + 0.001 {
            return false;
        }
        let width = self.measure_word(rest);
        if width <= 0.0 {
            return false;
        }
        if self.xy_halfunits + width <= line_end + 0.001 {
            return false;
        }
        // hopeless overlong words degrade to per-glyph breaking
        width <= line_end - wrapped_start + 0.001
    }

    /// measure one whitespace-delimited ASCII word in half-width units,
    /// including kerning from the previous emitted glyph
    fn measure_word(&self, rest: &[u8]) -> f64 {
        let font = match &self.font {
            Some(f) => f,
            None => return 0.0,
        };
        let size = self.geom.font_h.max(8) as f32 * RASTER_SCALE;
        let scaled = font.as_scaled(size);
        let mut width = 0.0f64;
        let mut prev = self.prev_prop_unicode;
        for &b in rest {
            if !is_prop_word_char(b) {
                break;
            }
            let gid = font.glyph_id(b as char);
            if let Some(p) = prev {
                width += px_to_hankaku(&self.geom, scaled.kern(font.glyph_id(char::from_u32(p as u32).unwrap_or('\u{fffd}')), gid).round(), false) as f64;
            }
            width += px_to_hankaku(&self.geom, scaled.h_advance(gid).round(), true) as f64;
            prev = Some(b as u16);
        }
        width
    }

    /// Render visible glyphs (visible_at <= now) into the framebuffer.
    pub fn render(&mut self, fb: &mut crate::compositor::Framebuffer, now_ms: u64) {
        if !self.visible {
            return;
        }
        let font = match &self.font {
            Some(f) => f.clone(),
            None => return,
        };
        let size = self.geom.font_h.max(8) as f32 * RASTER_SCALE;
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
                let raster = rasterize(&font, &g.bytes[..g.len as usize], size);
                self.raster_cache.insert(cache_key, raster);
            }
            let raster = &self.raster_cache[&cache_key];
            if raster.width == 0 {
                continue;
            }
            // blit position: pen origin x + ink minx; baseline + ink miny.
            // patch-0008 guard cases, oracle-exact:
            //   default: baseline at cell_y + box - descent (descenders keep
            //     their tails inside the cell)
            //   'f' case: ink top would clip the cell top but the whole ink
            //     height fits — top-anchor the ink
            //   oversized ink (CJK): legacy centering — the font-height em
            //     box centers in the cell, i.e. baseline at
            //     cell_y + ascent - (font_height - box)/2
            let cell_top = g.y;
            let boxh = self.geom.font_h;
            let ink_h = raster.height as i32;
            let mut ink_top = g.baseline_y + raster.miny;
            if ink_top < cell_top {
                if ink_h <= boxh {
                    ink_top = cell_top;
                } else {
                    let scaled = font.as_scaled(size);
                    let ascent = scaled.ascent();
                    let fheight = scaled.height();
                    let legacy_baseline = cell_top as f32
                        + ascent
                        - (fheight - boxh as f32) / 2.0;
                    ink_top = (legacy_baseline + raster.miny as f32).round() as i32;
                }
            }
            for ry in 0..raster.height {
                let dy = ink_top + ry as i32;
                if dy < 0 || dy >= fb.height as i32 {
                    continue;
                }
                for rx in 0..raster.width {
                    let dx = g.x + raster.minx + rx as i32;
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

    /// cursor in cell units (approximate — proportional mode is fractional)
    pub fn cursor(&self) -> (i32, i32) {
        ((self.xy_halfunits / 2.0) as i32, (self.cursor_y_units / 2.0) as i32)
    }
}

/// oracle proportionalPixelsToHankaku: logical px * 2/pitch, with the
/// inter-glyph spacing term folded in for advances but not kerning.
fn px_to_hankaku(geom: &WindowGeometry, pixels: f32, include_spacing: bool) -> f32 {
    let pitch = geom.pitch_x();
    if pitch <= 0.0 {
        return 0.0;
    }
    let mut logical = pixels;
    if include_spacing {
        logical += geom.spacing_x();
    }
    logical * 2.0 / pitch
}

fn is_prop_word_char(ch: u8) -> bool {
    // clickwait/newpage markers are controls, not printable word bytes
    if ch == b'@' || ch == b'\\' {
        return false;
    }
    (0x21..=0x7e).contains(&ch)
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

/// decode one cp932 char to unicode (as u16; supplementary not in corpus)
fn decode_unicode(bytes: &[u8]) -> u16 {
    let (cow, _, _) = encoding_rs::SHIFT_JIS.decode(bytes);
    let ch = cow.chars().next().unwrap_or('?');
    ch as u16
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

/// Rasterization scale calibration. The oracle (SDL_ttf/FreeType) at font
/// size N rasterizes DejaVu glyph ink measurably larger than ab_glyph at
/// scale N: oracle 'T' cap ink is 18px tall where ab_glyph at 25 produces
/// 16px. Empirical measurement against the oracle frame captures gives the
/// correction ratio 28.125/25 = 1.125 — ab_glyph is scaled UP by this factor
/// so ink extents match the oracle. Advances scale with it, which also
/// matches the oracle's wider proportional spacing. Documented as a
/// calibration constant, not a theory: the exactness harness verifies.
const RASTER_SCALE: f32 = 1.125;

/// Rasterize one CP932 character through ab_glyph. Ink bounds are relative
/// to the pen origin at the baseline — miny negative for ink above baseline.
/// `size` is the ALREADY-CALIBRATED pixel size (RASTER_SCALE applied by the
/// caller — metric consumers scale once, never twice).
fn rasterize(font: &FontVec, bytes: &[u8], size: f32) -> RasterGlyph {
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
            minx: bounds.min.x as i32,
            miny: bounds.min.y as i32,
            maxy: bounds.max.y as i32,
            advance: scaled.h_advance(font.glyph_id(ch)),
        }
    } else {
        RasterGlyph {
            width: 0,
            height: 0,
            bitmap: Vec::new(),
            minx: 0,
            miny: 0,
            maxy: 0,
            advance: size / 2.0,
        }
    }
}
