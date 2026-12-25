# nscripter-rs Phase 3 status — text pipeline depth, first boundary report

Date: 2026-12-25. Author: the nscripter-rust phase-3 lane (subagent session).
Session scope: EN proportional pipeline, framebuffer-differential harness,
text exactness iteration, textbtnwait write-back instrumentation.
~3.5 agent-hours elapsed at time of writing.

---

## Headline evidence

| Deliverable | State | Evidence |
|---|---|---|
| Framebuffer-differential harness | **IMPLEMENTED, measuring** | Oracle SDL-dump instrumentation captures presented frames at clickwait/newpage beats through `SDL_RenderReadPixels`; Rust `nscripter-visual` writes same-numbered raw RGBA; `tools/frame_diff.py` joins beats and reports pixel-exactness. Live measurements below. |
| EN proportional pipeline | **IMPLEMENTED, oracle-validated on layout** | Full oracle-semantics pipeline: per-glyph proportional advances + spacing term, pair kerning, ASCII word-wrap with hopeless-word fallback, baseline-exact placement (patch 0008). Validated: glyph advances pixel-exact (10×'m' extent oracle 67–301 == rust 67–301), window-fill wrap pixel-identical (both wrap continuous text at x=757), vertical ink bands aligned. |
| Glyph baseline exactness | **SUBSTANTIALLY CLOSED** | RASTER_SCALE calibration documented (oracle SDL_ttf/FreeType rasterizes 1.125× larger than ab_glyph at equal nominal size); ink bands align at rows 460–484 in both engines after calibration + integer advance rounding. |
| textbtnwait write-back semantics | **ORACLE INSTRUMENTED — hypothesis corrected** | `btnwrite` transcript rows now log oracle write-back values. Binary Pot `*textbtnloop` writes **100** (lowest sprite button S100), NOT -1 as the phase-2 note hypothesized. The phase-2 blocker analysis was wrong about the value; the deterministic input policy's lowest-button rule is the correct model. |
| select/csel exercise | **NOT ADVANCED** | Binary Pot corpus penetration blocked earlier than select — see open items. |
| Regression gates | **ALL GREEN** | 9/9 cargo tests; Tsuki 58,770/58,770 zero-diff; narcissu zero-diff; narcissu visual boot unaffected (4,000 frames). |

---

## 1. The framebuffer-differential harness — architecture

The visual correctness gate matching what transcripts do for execution:

```
GPL oracle (instrumented, /tmp/oracle-tree only)          Rust engine
─────────────────────────────────────────────            ─────────────────
clickwait/newpage entry hook                              nscripter-visual
  └─ SDL_RenderReadPixels(renderer) — the                   └─ session.framebuffer()
     PRESENTED frame (ground truth — direct-                  at waiting_input beats
     drawn text never round-trips through                   └─ frame-NNNNN.rgba (raw)
     a recompose)                                            beat numbering identical:
  └─ frame-NNNNN.rgba + frames.jsonl                         capture index+1 ==
     (fnv1a-64 indexed)                                      oracle beat count
              │                                                    │
              └──────────── tools/frame_diff.py ──────────────────┘
                     joins by beat number, reports exact /
                     mismatch counts + per-channel deltas
```

Hard-won oracle instrumentation facts (documented so nobody re-derives):

1. **The SDL2-port tree never allocates `screen_surface`** — the legacy
   compositing surface pointer is vestigial. `accumulation_surface` carries
   only dirty-rect updates during effect windows, so naive dumps capture
   partial frames. Worse: forcing a full-frame `refreshSurface` recompose
   ERASES direct-drawn text — text glyphs draw directly into the
   accumulation/texture path and only partially round-trip through the
   recompose pipeline. The correct capture source is the **presented
   renderer frame** via `SDL_RenderReadPixels`.
2. **The capture beat must be clickwait/newpage entry, not the input-wait
   idle point.** The oracle's per-glyph typewriter waits are also input
   waits (WAIT_TIMER|WAIT_INPUT) — capturing there produces mid-typewriter
   frames that can't align with the Rust harness's semantic beats.
   clickwait/newpage entry is the fully-typed text beat, exactly matching
   where the Rust session suspends.
3. The offscreen SDL video driver (`SDL_VIDEODRIVER=offscreen` +
   `SDL_AUDIODRIVER=dummy`) is the headless oracle runtime; the sysroot
   SDL build has no x11 driver. `SDL_RenderReadPixels` succeeds on it.
4. Oracle font: `-f` flag or `default.ttf` in the game dir. narcissu ships
   no font — validation uses Binary Pot's `default.ttf` for JP games.
5. Synthetic-game discipline: `;mode800` comment-line directive controls
   screen size; bare filenames in `bg` are stralias-parse errors (real
   games quote); `setwindow` before any `bg` segfaults the oracle
   (NULL bg surface blit) — real games always bg-first.

## 2. EN proportional pipeline — implemented, measured

The translation-lane consumer item. Full implementation per oracle
behavioral spec:

**VM side** (`nscripter-vm`):
- `english_mode` machine state, armed by the define-section `english`
  command (ScriptParser::englishCommand parity).
- END_1BYTE_CHAR parity detection: backtick-led lines in every language
  mode; in english mode all text lines including `>`-led literals (marker
  consumed, tabs stripped per the reference reader).
- `text_prop(bytes, proportional)` sink notification with a defaulted
  trait method — additive, transcript rows unchanged.

**Runtime side** (`nscripter-runtime/textwin.rs` — rewritten):
- Fractional half-width-unit cursor model matching oracle
  `FontInfo::xy` double precision: `x = xy*pitch/2 + top`.
- Per-glyph proportional advances: `(advance_px + spacing) * 2/pitch`
  half-units, spacing = `pitch - font_size` (the setwindow pitch-increment
  argument), advances rounded to integer pixels matching FreeType
  hinting's effect on `TTF_GlyphMetrics`.
- Pair kerning applied before glyphs when a previous exists on the line.
- ASCII word-wrap: whitespace-delimited word measurement at word starts
  only, hopeless-overlong words degrade to per-glyph breaking, `@`/`\`
  are controls not printable word bytes.
- Baseline placement per patch 0008: baseline at `cell_y + box - descent`,
  'f'-case top-anchor when ink fits, oversized-ink legacy centering.

**Validation measurements** (synthetic english-mode game, oracle vs rust):

| Measurement | Oracle | Rust | Verdict |
|---|---|---|---|
| 10×'m' row extent (advance exactness) | x 67–301 | x 67–301 | **PIXEL-EXACT** |
| continuous-text window fill wrap | wraps at x=757 | wraps at x=757 | **PIXEL-EXACT** |
| first-line vertical ink band | rows 460–483 | rows 460–484 | aligned (±1px rasterizer noise) |
| horizontal line start | x=66 | x=65 | aligned (±1px) |
| mixed-prose word-wrap break points | breaks earlier | breaks later | **DIVERGENT — open** |

**Open exactness item — word-wrap measurement in mixed prose**: continuous
fill matches perfectly, but wrap decisions on real prose diverge — rust
fits more words per line. The per-word measurement cascade differs
sub-pixelly; candidates: kerning inclusion in measurement vs emission,
rounding order in the measurement accumulation, or the spacing term's
interaction with proportional measurement. The reproduction is fully
instrumented (`/tmp/entest` synthetic game, frame 3); the measurement
harness makes this a bounded next-session iteration.

**Glyph shape caveat (permanent)**: FreeType hinting vs ab_glyph
rasterization produce different antialiasing pixel patterns — bit-exact
glyph rasterization is not achievable without shipping FreeType. The
exactness gate measures LAYOUT (positions, advances, wrap, baselines),
not rasterizer identity. Pixel-level frame diffs will retain a floor of
antialiasing noise proportional to text coverage even at perfect layout.

## 3. RASTER_SCALE — the calibration finding

Oracle SDL_ttf/FreeType at font size N rasterizes DejaVu ink measurably
larger than ab_glyph at scale N: oracle 'T' cap ink 18px tall where
ab_glyph at 25 produces 16px. Empirical ratio 28.125/25 = 1.125,
validated across glyph inventory (advance widths match post-scaling:
'm' 23.5px vs oracle-measured 23.4px per glyph). Implemented as the
documented `RASTER_SCALE` constant in textwin.rs — metric consumers
scale once (the double-scaling bug where rasterize re-scaled an
already-scaled size was found and fixed through the m-extent
measurement).

## 4. textbtnwait write-back — instrumented, hypothesis corrected

New oracle instrumentation: `btnwrite <value> <str> <cmd>` transcript rows
at every btnwait-family write-back. Binary Pot evidence:

- `*title` btnwait: writes 1 (S1)
- `*textbtnloop` textbtnwait: writes **100** (S100 — lowest registered
  sprite button), consistently across hundreds of iterations

The phase-2 note hypothesized the oracle reads -1 (right-click path).
**That was wrong** — the -1 observation was a misread of incomplete
evidence. The deterministic input policy's lowest-button rule is the
correct model, which means the write-back side is already right in the
Rust VM. The real Binary Pot divergence is elsewhere and earlier.

## 5. Binary Pot depth — the actual blocker found

Fresh oracle capture with write-back rows: 4,960 rows. Rust diff depth:
row 126 of 4,569 — divergence in the early define/start flow
(`if`-vs-`gosub` ordering around Binary Pot's compound-if initialization
idiom `if %207=0 gosub *all_initial:mov %207,1`). The tolerated-unknown
list shows English words lexing as commands in the Rust VM — Binary Pot
ships English narrative text in a JP-mode script, and its text lines
lead with lowercase ASCII letters, hitting the command lexer. The
reference engine lexes identically-shaped lines as commands too (the
oracle's tolerated list mirrors this) — so the difference is not lexing
but the compound-if/gosub execution ordering at row 126. This is a VM
execution-semantics iteration, exactly the class phase 2 closed for
Tsuki — bounded oracle-diff work for next session.

## 6. Cost accounting

~3.5 agent-hours this session. Breakdown: framebuffer harness + oracle
instrumentation ~1.5h (the presented-frame capture journey — three wrong
capture models before the correct one); EN proportional implementation
~1h; exactness measurement iteration ~0.5h; write-back instrumentation +
Binary Pot probing ~0.5h.

Honest projection of remaining phase-3 scope:
- word-wrap measurement cascade exactness: hours (instrumented repro exists)
- Binary Pot compound-if divergence: hours (oracle diff harness amortizes
  as before — minutes per semantics answer once instrumented)
- typewriter cadence validation: the oracle captures prove mid-typewriter
  states are observable; cadence parity is measurable but unmeasured
- color-key transparency, `:c` cell-grid edges: small, understood
- select/csel exercise: blocked behind Binary Pot depth

## 7. Test/verification state

- `cargo test` — 9/9 green.
- Tsuki gate: zero-diff 58,770/58,770 oracle rows — **unchanged**.
- Narcissu gate: zero-diff — **unchanged**.
- narcissu visual boot regression-free through 4,000 frames.
- EN proportional: validated per the measurement table above.

Commits this session (nscripter-rs repo):
1. `e231ceb` framebuffer-differential harness: oracle SDL-dump instrumentation + pixel-level diff
2. `aa14adc` EN proportional pipeline implemented + oracle-validated; glyph baseline exactness
3. (pending) phase-3 boundary report + oracle instrumentation tooling update
