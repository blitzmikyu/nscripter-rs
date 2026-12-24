//! nscripter-probe — host-side validation probes.
//!
//! Subcommands:
//!   nsa-census <pad> <archive...>            — parse real archives, report stats
//!   nsa-verify <pad> <archive> <name> <out>  — extract one entry
//!   script-decode <nscript.dat> <out>        — decode XOR script
//!   transcript <nscript.dat> <out> [--clicks N] [--max-steps N]
//!                                              — headless transcript execution

use anyhow::{bail, Context, Result};
use nscripter_formats::nsa::NsaArchive;
use nscripter_formats::script;
use nscripter_vm::exec::{Machine, Suspend};
use nscripter_vm::script_model::ScriptBuffer;
use std::io::BufReader;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: nscripter-probe <subcommand> ...");
        std::process::exit(2);
    }
    match args[1].as_str() {
        "nsa-census" => nsa_census(&args[2..]),
        "nsa-verify" => nsa_verify(&args[2..]),
        "script-decode" => script_decode(&args[2..]),
        "transcript" => transcript(&args[2..]),
        other => bail!("unknown subcommand {other}"),
    }
}

fn nsa_census(args: &[String]) -> Result<()> {
    if args.len() < 2 {
        bail!("usage: nsa-census <pad> <archive...>");
    }
    let pad: u64 = args[0].parse().context("pad must be integer")?;
    let mut total_entries = 0usize;
    for path in &args[1..] {
        let f = std::fs::File::open(path).with_context(|| format!("open {path}"))?;
        let file_size = f.metadata()?.len();
        let mut reader = BufReader::new(f);
        let mut head = vec![0u8; 8 << 20];
        use std::io::Read;
        let n = reader.read(&mut head)?;
        head.truncate(n);
        let arc = NsaArchive::parse(&head, pad, file_size)
            .with_context(|| format!("parse {path}"))?;
        let mut type_counts = std::collections::HashMap::new();
        for e in &arc.entries {
            *type_counts.entry(e.compression_type).or_insert(0usize) += 1;
        }
        println!(
            "{}: {} entries, types {:?}, size {:.1} MB",
            path,
            arc.entries.len(),
            type_counts,
            file_size as f64 / 1e6
        );
        total_entries += arc.entries.len();
    }
    println!("total entries: {total_entries}");
    Ok(())
}

fn nsa_verify(args: &[String]) -> Result<()> {
    if args.len() != 4 {
        bail!("usage: nsa-verify <pad> <archive> <entry-name> <out-file>");
    }
    let pad: u64 = args[0].parse()?;
    let f = std::fs::File::open(&args[1])?;
    let file_size = f.metadata()?.len();
    let mut reader = BufReader::new(f);
    use std::io::Read;
    let mut head = vec![0u8; 8 << 20];
    let n = reader.read(&mut head)?;
    head.truncate(n);
    let arc = NsaArchive::parse(&head, pad, file_size)?;
    let entry = arc
        .lookup(&args[2])
        .with_context(|| format!("entry {} not found", args[2]))?;
    let f2 = std::fs::File::open(&args[1])?;
    let mut reader2 = BufReader::new(f2);
    let data = arc.read_entry(&mut reader2, entry)?;
    std::fs::write(&args[3], &data)?;
    println!(
        "extracted {} (type {}) -> {} ({} bytes)",
        entry.name,
        entry.compression_type,
        args[3],
        data.len()
    );
    Ok(())
}

fn script_decode(args: &[String]) -> Result<()> {
    if args.len() != 2 {
        bail!("usage: script-decode <nscript.dat> <out.txt>");
    }
    let blob = std::fs::read(&args[0])?;
    let text = script::detect_and_decode(&blob)?;
    std::fs::write(&args[1], &text)?;
    println!("decoded {} -> {} ({} chars)", args[0], args[1], text.len());
    Ok(())
}

/// Headless transcript execution: boot the game, drive it with scripted input
/// (click-through: every suspend gets a click; selects pick the first option),
/// write the transcript rows.
fn transcript(args: &[String]) -> Result<()> {
    if args.len() < 2 {
        bail!("usage: transcript <nscript.dat-or-plain> <out> [--clicks N] [--max-steps N] [--xor|--plain]");
    }
    let path = &args[0];
    let out = &args[1];
    let mut max_clicks = 2000u64;
    let mut max_steps = 2_000_000u64;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--clicks" if i + 1 < args.len() => {
                max_clicks = args[i + 1].parse().unwrap_or(max_clicks);
                i += 1;
            }
            "--max-steps" if i + 1 < args.len() => {
                max_steps = args[i + 1].parse().unwrap_or(max_steps);
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    let blob = std::fs::read(path)?;
    // byte-level decode: we need CP932 bytes, not UTF-8. decode XOR only.
    let decoded = nscripter_formats::script::decode_bytes(&blob);
    // plaintext detection: if the raw file looks plain, use raw
    let head = &blob[..blob.len().min(256)];
    let looks_plain = !head.contains(&0)
        && head.contains(&b'\n')
        && head
            .iter()
            .take(16)
            .all(|&b| b == b'\r' || b == b'\n' || (0x20..0x7f).contains(&b) || b >= 0x80);
    let script_bytes = if looks_plain { blob } else { decoded };
    let sb = ScriptBuffer::new(script_bytes);
    let mut machine = Machine::new(&sb);

    let mut clicks = 0u64;
    let mut suspend_log = Vec::new();
    // boot: run define block + into the game
    let mut budget_left = max_steps;
    loop {
        if clicks >= max_clicks {
            suspend_log.push(format!("click budget {max_clicks} exhausted"));
            break;
        }
        let steps_before = machine.steps;
        let outcome = machine.run(Some(machine.steps + budget_left.min(1_000_000)));
        budget_left = budget_left.saturating_sub(machine.steps - steps_before);
        match outcome {
            Ok(Suspend::Clickwait) | Ok(Suspend::Newpage) | Ok(Suspend::Wait { .. }) => {
                clicks += 1;
            }
            Ok(Suspend::ButtonWait) => {
                clicks += 1;
            }
            Ok(Suspend::Select) => {
                clicks += 1;
                if machine.pending_select.is_empty() {
                    suspend_log.push("select with no options".to_string());
                    break;
                }
                machine.select_choose(1)?;
            }
            Ok(Suspend::End) => {
                suspend_log.push(format!("end after {} clicks, {} steps", clicks, machine.steps));
                break;
            }
            Ok(Suspend::Budget) => {
                suspend_log.push(format!("step budget exhausted at {} steps", machine.steps));
                break;
            }
            Err(e) => {
                suspend_log.push(format!("error: {e}"));
                break;
            }
        }
        if budget_left == 0 {
            suspend_log.push(format!("step budget exhausted at {} steps", machine.steps));
            break;
        }
    }

    let mut text = String::new();
    for row in &machine.transcript.rows {
        text.push_str(row);
        text.push('\n');
    }
    text.push_str(&format!("# digest {}\n", machine.transcript.digest()));
    for line in &suspend_log {
        text.push_str(&format!("# {line}\n"));
    }
    text.push_str(&format!("# steps {}\n", machine.steps));
    text.push_str(&format!("# clicks {clicks}\n"));
    std::fs::write(out, text)?;
    println!(
        "transcript: {} rows, {} steps, {} clicks -> {}",
        machine.transcript.rows.len(),
        machine.steps,
        clicks,
        out
    );
    if !machine.unknown_commands.is_empty() {
        let mut uniq: Vec<_> = machine.unknown_commands.clone();
        uniq.sort();
        uniq.dedup();
        println!("unknown commands tolerated: {:?}", uniq);
    }
    Ok(())
}
