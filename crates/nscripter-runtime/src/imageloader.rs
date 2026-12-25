//! The image loader: archive/loose resolution + format decode + tagged-mode
//! interpretation.
//!
//! Resolution order per the migration contract (patch 0113 discipline):
//! loose files in the game directory FIRST, then the NSA archives in
//! registration order. The engine never writes into the game tree.
//!
//! Formats: BMP/PNG/JPEG through the `image` crate (pure Rust, no relink
//! obligations). NBZ/SPB-compressed entries inside archives decompress
//! through nscripter-formats before decode.
//!
//! Tagged modes (`docs` engine plan §1.2):
//! - `:a;file` — the image's LEFT half is the color channel, RIGHT half is
//!   the alpha channel (grayscale). Classic NScripter alpha composition.
//! - `:a/2,0,3;file` — alpha with cell parameters (the /w,h,c annotation).
//! - `:c/2,0,3;file` — cell grid: the image divides into a grid of cells;
//!   the sprite's `cell` command selects which composite appears.
//! - `:l;` / `:m;` — legacy modes treated as plain loads in practice.
//! - no tag — opaque image; transparent color keying applies only to BMPs
//!   with the engine's magic magenta — corpus images are JPEG/PNG so this
//!   path is rare.

use nscripter_core::{NscripterError, Result};
use nscripter_formats::nsa::NsaArchive;
use nscripter_vm::visual_sink::ImageRef;
use std::collections::HashMap;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use crate::scene::SpriteSurface;

/// Score a parsed archive header for plausibility — used to disambiguate
/// the 0/1/2 pad since lenient parsing succeeds with wrong alignment.
/// Correct parses have entry names that are clean filenames.
fn archive_plausibility(arc: &NsaArchive) -> i32 {
    let mut score = 0i32;
    for e in arc.entries.iter().take(50) {
        let name = &e.name;
        if name.is_empty() {
            score -= 5;
            continue;
        }
        // printable ASCII / path chars
        if name
            .bytes()
            .all(|b| (0x20..0x7f).contains(&b) || b >= 0x80)
        {
            score += 2;
        } else {
            score -= 10;
        }
        // has a plausible extension
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".png")
            || lower.ends_with(".bmp")
            || lower.ends_with(".wav")
            || lower.ends_with(".ogg")
            || lower.ends_with(".mp3")
            || lower.ends_with(".txt")
        {
            score += 3;
        }
        // offsets in range
        if e.offset < arc.file_size {
            score += 1;
        } else {
            score -= 10;
        }
    }
    score
}

/// The resource resolver: loose files + archive chain.
pub struct Resources {
    pub game_dir: PathBuf,
    /// Archives in priority order with their pads.
    archives: Vec<(NsaArchive, PathBuf)>,
    /// Decode cache — images are immutable once loaded.
    cache: HashMap<String, SpriteSurface>,
}

impl Resources {
    pub fn open(game_dir: &Path) -> Result<Resources> {
        let mut archives = Vec::new();
        // scan for arc.nsa / arcN.nsa — the pad is defined by the script's
        // nsa/ns2/ns3 command, not by the filename. The runtime reads the
        // script first (session boot wires the pad through); for the default
        // scan we try all three pads and keep the one that parses.
        for i in -1..20 {
            let name = if i < 0 {
                "arc.nsa".to_string()
            } else {
                format!("arc{}.nsa", i + 1)
            };
            let path = game_dir.join(&name);
            if !path.exists() {
                if i < 0 {
                    continue;
                } else {
                    break;
                }
            }
            if let Some(arc) = Self::try_open_archive(&path) {
                archives.push((arc, path));
            }
        }
        Ok(Resources {
            game_dir: game_dir.to_path_buf(),
            archives,
            cache: HashMap::new(),
        })
    }

    fn try_open_archive(path: &Path) -> Option<NsaArchive> {
        let f = std::fs::File::open(path).ok()?;
        let file_size = f.metadata().ok()?.len();
        let mut reader = BufReader::new(f);
        use std::io::Read;
        let mut head = vec![0u8; 8 << 20];
        let n = reader.read(&mut head).ok()?;
        head.truncate(n);
        // Pad disambiguation: all three pads can parse leniently with wrong
        // results (misaligned entry tables still yield countable entries).
        // The correct pad produces a first entry name that is a plausible
        // filename — printable ASCII/cp932 with a known-extension shape and
        // no embedded control bytes. Score each candidate and take the best.
        let mut best: Option<(i32, NsaArchive)> = None;
        for pad in [0u64, 1, 2] {
            if let Ok(arc) = NsaArchive::parse(&head, pad, file_size) {
                let score = archive_plausibility(&arc);
                if best.as_ref().is_none_or(|(s, _)| score > *s) {
                    best = Some((score, arc));
                }
            }
        }
        best.map(|(_, arc)| arc)
    }

    /// Read the raw bytes of a resource (still compressed if archived that
    /// way — decompression applied for archive entries transparently).
    pub fn read_bytes(&mut self, name: &str) -> Option<Vec<u8>> {
        // loose file first — case-insensitive on disk is host-dependent;
        // corpus loose files match exact case.
        let loose = self.game_dir.join(name.replace('\\', "/"));
        if loose.exists() {
            return std::fs::read(&loose).ok();
        }
        // archive lookup — case-insensitive per the NSA index normalization
        for (arc, path) in &self.archives {
            if let Some(entry) = arc.lookup(name) {
                let f = std::fs::File::open(path).ok()?;
                let mut reader = BufReader::new(f);
                return arc.read_entry(&mut reader, entry).ok();
            }
        }
        None
    }

    /// Decode an image reference into a sprite surface, applying the tagged
    /// mode. Results are cached by raw tag string.
    pub fn load_image(&mut self, imgref: &ImageRef) -> Result<SpriteSurface> {
        let key = String::from_utf8_lossy(&imgref.raw).to_string();
        if let Some(s) = self.cache.get(&key) {
            return Ok(s.clone());
        }
        let file = String::from_utf8_lossy(&imgref.file).to_string();
        let bytes = self
            .read_bytes(&file)
            .ok_or_else(|| NscripterError::format(format!("image not found: {file}")))?;
        let img = image::load_from_memory(&bytes)
            .map_err(|e| NscripterError::format(format!("image decode failed {file}: {e}")))?
            .to_rgba8();
        let (w, h) = img.dimensions();
        let mut rgba = img.into_vec();

        // tagged mode application
        let mut cells_x = 1u32;
        let mut cells_y = 1u32;
        match imgref.mode {
            Some(b'a') => {
                // alpha composition: right half is the alpha channel.
                // /params form carries cell counts (first param) — the /2,0,3
                // annotation means 2 horizontal cells among other values.
                if !imgref.params.is_empty() {
                    cells_x = imgref.params[0].max(1) as u32;
                }
                let half = w / 2;
                let mut out = vec![0u8; (half * h * 4) as usize];
                for y in 0..h {
                    for x in 0..half {
                        let si = ((y * w + x) * 4) as usize;
                        let ai = ((y * w + x + half) * 4) as usize;
                        let di = ((y * half + x) * 4) as usize;
                        out[di] = rgba[si];
                        out[di + 1] = rgba[si + 1];
                        out[di + 2] = rgba[si + 2];
                        // alpha from the right half's intensity (red channel
                        // of grayscale)
                        out[di + 3] = rgba[ai];
                    }
                }
                rgba = out;
                let surf = SpriteSurface {
                    width: half,
                    height: h,
                    rgba,
                    cells_x,
                    cells_y: 1,
                };
                self.cache.insert(key, surf.clone());
                return Ok(surf);
            }
            Some(b'c') => {
                // cell grid — params[w,h,c]: grid dimensions and count
                if imgref.params.len() >= 2 {
                    cells_x = imgref.params[0].max(1) as u32;
                    cells_y = imgref.params[1].max(1) as u32;
                }
                // :c images are alpha-channeled like :a in the corpus usage
                // (the /2,0,3 form): left half color, right half alpha.
                // BUT plain :c; without alpha layout also exists — the
                // discriminator in practice: corpus usage always pairs the
                // grid params with the split layout. Apply split when width
                // is even and params present.
                if !imgref.params.is_empty() && w % 2 == 0 {
                    let half = w / 2;
                    let mut out = vec![0u8; (half * h * 4) as usize];
                    for y in 0..h {
                        for x in 0..half {
                            let si = ((y * w + x) * 4) as usize;
                            let ai = ((y * w + x + half) * 4) as usize;
                            let di = ((y * half + x) * 4) as usize;
                            out[di] = rgba[si];
                            out[di + 1] = rgba[si + 1];
                            out[di + 2] = rgba[si + 2];
                            out[di + 3] = rgba[ai];
                        }
                    }
                    rgba = out;
                    let surf = SpriteSurface {
                        width: half,
                        height: h,
                        rgba,
                        cells_x,
                        cells_y,
                    };
                    self.cache.insert(key, surf.clone());
                    return Ok(surf);
                }
            }
            _ => {}
        }

        let surf = SpriteSurface {
            width: w,
            height: h,
            rgba,
            cells_x,
            cells_y,
        };
        self.cache.insert(key, surf.clone());
        Ok(surf)
    }
}
