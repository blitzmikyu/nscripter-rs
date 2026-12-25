//! nscripter-visual — the headless visual validation harness.
//!
//! Boots a game through the runtime session, drives it with the same
//! deterministic input policy as the transcript harness (advance clicks,
//! lowest-button resolution), pumps virtual frames, and captures framebuffer
//! PNGs + hashes at semantic beats (input waits, print transitions).
//!
//! Evidence output: PNG captures + a JSON evidence document with frame
//! hashes, directly comparable run-over-run and against future oracle
//! framebuffer captures.

use anyhow::{Context, Result};
use nscripter_runtime::session::{InputEvent, NsSession};
use nscripter_vm::script_model::ScriptBuffer;
use std::path::PathBuf;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!(
            "usage: nscripter-visual <game-dir> <out-dir> [--frames N] [--font path] [--script name]"
        );
        std::process::exit(2);
    }
    let game_dir = PathBuf::from(&args[1]);
    let out_dir = PathBuf::from(&args[2]);
    let mut max_frames = 6000u64;
    let mut font_path: Option<String> = None;
    let mut script_name = "nscript.dat".to_string();
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--frames" if i + 1 < args.len() => {
                max_frames = args[i + 1].parse().unwrap_or(max_frames);
                i += 1;
            }
            "--font" if i + 1 < args.len() => {
                font_path = Some(args[i + 1].clone());
                i += 1;
            }
            "--script" if i + 1 < args.len() => {
                script_name = args[i + 1].clone();
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }

    // load the script
    let script_path = game_dir.join(&script_name);
    let blob = std::fs::read(&script_path).with_context(|| format!("read {script_path:?}"))?;
    let is_plain = script_name.to_ascii_lowercase().ends_with(".txt");
    let script_bytes = if is_plain {
        blob
    } else {
        nscripter_formats::script::decode_bytes(&blob)
    };
    let sb = ScriptBuffer::new(script_bytes);

    // font: explicit path, else game default.ttf
    let font_bytes: Option<Vec<u8>> = if let Some(fp) = font_path {
        Some(std::fs::read(&fp).with_context(|| format!("read font {fp}"))?)
    } else {
        let dp = game_dir.join("default.ttf");
        if dp.exists() {
            Some(std::fs::read(&dp)?)
        } else {
            None
        }
    };

    let mut session = NsSession::open(&sb, &game_dir, font_bytes.as_deref())?;
    session.boot()?;

    std::fs::create_dir_all(&out_dir)?;
    let mut evidence = Vec::new();
    let mut captures = 0u32;
    let capture_limit = 24u32;

    // drive: input policy — when waiting for input, advance; when select,
    // choose first option; when button wait, activate lowest button.
    let mut last_wait_frames = 0u64;
    loop {
        if session.frames() >= max_frames {
            evidence.push(serde_json::json!({"event": "frame-budget", "frame": session.frames()}));
            break;
        }
        let input = {
            // probe state through the public event surface: pump once with no
            // input, inspect, then inject input if waiting
            None
        };
        let events = session.pump_frame(input)?;
        if events.terminal {
            evidence.push(serde_json::json!({"event": "terminal", "frame": session.frames()}));
            break;
        }
        if events.waiting_input {
            last_wait_frames += 1;
            // capture at the first frame of each wait — semantic beat.
            // Beats are numbered to match the oracle framedump instrumentation:
            // capture index == oracle preclick count (1-based), raw RGBA rows
            // in frame-NNNNN.rgba for the pixel-level differential harness.
            if last_wait_frames == 1 && captures < capture_limit {
                let fb = session.framebuffer();
                let hash = fb.sha256_hex();
                let png_path = out_dir.join(format!("capture-{:02}-f{}.png", captures, session.frames()));
                write_png(fb, &png_path)?;
                let raw_path = out_dir.join(format!("frame-{:05}.rgba", captures + 1));
                std::fs::write(&raw_path, &fb.rgba)?;
                evidence.push(serde_json::json!({
                    "event": "capture",
                    "index": captures,
                    "frame": session.frames(),
                    "sha256": hash,
                    "fnv64": fnv64_hex(&fb.rgba),
                    "png": png_path.file_name().unwrap().to_string_lossy(),
                    "rgba": raw_path.file_name().unwrap().to_string_lossy(),
                }));
                captures += 1;
            }
            // a few frames of settle, then advance — the deterministic input
            // policy matches the oracle harness: Button(1) resolves through
            // the machine's lowest-registered-button rule (the same shape as
            // the transcript harness and the oracle's injection).
            if last_wait_frames >= 4 {
                session.pump_frame(Some(InputEvent::Button(1)))?;
                session.pump_frame(Some(InputEvent::Advance))?;
                last_wait_frames = 0;
            }
        } else {
            last_wait_frames = 0;
        }
        if events.select_presented {
            session.pump_frame(Some(InputEvent::SelectChoice(1)))?;
        }
    }

    // final capture
    let hash = session.framebuffer().sha256_hex();
    let png_path = out_dir.join("final.png");
    write_png(session.framebuffer(), &png_path)?;
    evidence.push(serde_json::json!({
        "event": "final",
        "frame": session.frames(),
        "sha256": hash,
    }));

    let doc = serde_json::json!({
        "harness": "nscripter-visual",
        "frames": session.frames(),
        "captures": captures,
        "events": evidence,
    });
    std::fs::write(out_dir.join("evidence.json"), serde_json::to_string_pretty(&doc)?)?;
    println!(
        "visual run: {} frames, {} captures -> {:?}",
        session.frames(),
        captures,
        out_dir
    );
    Ok(())
}

fn write_png(fb: &nscripter_runtime::compositor::Framebuffer, path: &std::path::Path) -> Result<()> {
    let img = image::RgbaImage::from_raw(fb.width, fb.height, fb.rgba.clone())
        .ok_or_else(|| anyhow::anyhow!("frame dims mismatch"))?;
    image::DynamicImage::ImageRgba8(img)
        .save(path)
        .map_err(|e| anyhow::anyhow!("png write failed: {e}"))?;
    Ok(())
}

/// fnv1a-64 over the raw frame bytes — the same hash the oracle framedump
/// instrumentation emits into frames.jsonl, so hash-level comparison is a
/// one-line join on frame number.
fn fnv64_hex(data: &[u8]) -> String {
    let mut h: u64 = 1469598103934665603;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    format!("{h:016x}")
}

