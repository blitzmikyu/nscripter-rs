//! nscripter-probe — host-side validation probes for the formats crate.
//!
//! Subcommands:
//!   nsa-census <pad> <archive...>   — parse real archives, report entry/type stats
//!   nsa-verify <pad> <archive> <name> <out> — extract one entry, write bytes
//!   script-decode <nscript.dat> <out> — decode XOR script to UTF-8 text file

use anyhow::{bail, Context, Result};
use nscripter_formats::nsa::NsaArchive;
use nscripter_formats::script;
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
        // read the header region — the entry table can be large (20k entries),
        // so read up to base+slack by first probing with 8 MiB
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
    // reopen for full read (payload may be beyond head)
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
