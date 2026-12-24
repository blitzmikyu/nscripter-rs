# nscripter-rs

A clean-room reimplementation of the NScripter visual-novel engine
family in Rust — script parser, VM core, software compositor, and host
boundary — validated by differential oracle comparison against the
production reference implementation (the house-patched ONScripter-EN /
ONScripter-Yuri lineage) rather than by eyeballing.

NScripter is the line-oriented text-script engine behind Narcissu,
the August catalog (Binary Pot, Princess Holiday, Tsuki wa Higashi ni
Hi wa Nishi ni, August Fan Box), and decades of doujin novel games.
This engine targets the ONScripter-EN behavioral lineage specifically —
that is the behavior production users actually experience — and reads
the classic `.nsa` archive family (one format, 0/1/2-byte pad variants),
XOR-0x84 `nscript.dat` scripts, and plaintext `.txt` module scripts.

## Provenance and licensing

This is original authorship **informed by** the GPL-2.0 ONScripter /
ONScripter-EN / ONScripter-Yuri behavioral references. No GPL source
code is copied into this repository. Behavior is reimplemented from:

- the public ONScripter-EN command documentation and ponscripter
  syntax manual,
- observation of the reference implementation's runtime behavior
  through the oracle harness (identical inputs, diffed outputs),
- the behavioral specifications documented in the kotohako
  `patches/nscripter-yuri/` patch series (each patch is a written
  behavioral spec with device-validated evidence),
- the phase-0 corpus census (`docs/nscripter-rust-phase0-census.md`
  in the kotohako repo) measuring what the validated game corpus
  actually executes.

The GPL reference implementation is used as a **test oracle only** —
a black-box behavioral comparison target — and never ships with or
links into this engine. The engine itself is MPL-2.0.

## Architecture

The crate layering follows the house shared-module architecture
(formats / vm / runtime / ffi — strictly layered, zero presentation
dependencies in the lower three):

* `crates/nscripter-formats` — pure byte-in/structured-data-out format
  parsers: XOR-0x84 script decoding, NSA archive reading (classic
  u16be+u32be header with 0/1/2 pad parameter), NBZ (bzip2) and SPB
  (custom LZ) payload decompression, image/audio container surface.
* `crates/nscripter-vm` — the script lexer/parser and interpreter core:
  line-oriented execution, `%`/`$`/`?` variable families, arrays,
  label/gosub/return stack, control flow (`if`/`notif` skip-forward
  model, `for`/`next`, `goto`/`gosub`/`jumpf`/`jumpb`), the `@`/`\`
  clickwait/newpage text model, `select`/`csel`.
* `crates/nscripter-runtime` — the interactive session: sprite/bg/effect
  compositing, the text pipeline (JP monospaced + EN proportional),
  audio-command semantics, skip modes, backlog, save state machine.
* `crates/nscripter-ffi` — the C ABI boundary (frame-pump session,
  software-composited framebuffer out, audio-command FIFO out, input
  events in) matching the house presentation-module contract.
* `crates/nscripter-cli` — headless validation drivers: the transcript
  harness the oracle comparison gates on.

## Validation methodology

Correctness is proven by differential comparison against the reference
implementation, not by inspection:

1. The oracle harness drives the GPL reference binary headlessly with
   scripted input injection and captures the emitted text transcript.
2. The same scripted input drives this engine through an identical
   harness.
3. Transcripts diff — zero-diff within documented tolerance is the
   gate.

Validation onboarding order (per the census): Narcissu (Tier A fixture,
tolerance tail, inline commands, NBZ) → Tsuki (largest framework
surface, ns3 pad, SPB) → Princess Holiday → Binary Pot → August Fan Box.

No game data ever enters this repository; game data is owned by the
user locally and read at runtime from outside the repo.

## Status

Phase 1 (MVP engine core) in progress — see `docs/phase1-status.md`.
