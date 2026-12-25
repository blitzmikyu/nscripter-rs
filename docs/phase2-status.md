# nscripter-rs Phase 2 status — second phase-boundary report

Date: 2026-12-25. Author: the nscripter-rust phase-2 lane (subagent session).
Session scope: divergence tail closure, NBZ investigation, the visual
pipeline, the session boundary. ~5 agent-hours elapsed at time of writing.

---

## Headline evidence

| Deliverable | State | Evidence |
|---|---|---|
| Divergence tail closed | **DONE** | Tsuki zero-diff through **all 58,770 rows** of the complete 500-click oracle capture (phase-1 depth was 5,231). Narcissu regression-free at 10,294/10,294. |
| NBZ investigation | **RESOLVED — census misread** | narcissu's 89 type-1 payloads are **SPB**, not any bzip2 variant. 89/89 decode cleanly through the existing implementation. |
| Visual pipeline | **IMPLEMENTED, boot-validated** | narcissu boots visually: title screen pixel-plausible (bg + alpha sprites + menu), in-game narrative pages render correctly through the real font pipeline. Baseline/EN-mode exactness unfinished. |
| Session boundary | **IMPLEMENTED** | `NsSession` frame-pump + audio FIFO + input events, leaflegacy-present contract shape. FFI crate with C ABI mirroring `ll_*` surface. |
| Binary Pot corpus exercise | **IN PROGRESS** — depth 135 → 1,235 rows zero-diff | select/csel not yet exercised in capture; input-resolution semantics in textbtnwait family are the open class. |

---

## 1. The divergence tail — closed

The phase-1 enumerated tail was two lexer edge classes plus whatever the
oracle diff would surface. Actual closure required five fixes, each a real
engine semantics bug found by diffing:

1. **`%%` double-percent variable indirection** (the enumerated class) —
   recursive `parseInt` one level, matching the reference. Tsuki exercises
   it heavily (`for %0=1 to 700:mov %%0,0:next` full-variable initialization).
2. **`print`/`bg` duration under-consumption** — `print effect[,duration]`,
   `bg file,effect[,duration]`; the trailing override was not consumed and
   lexed as a spurious text token (Tsuki `print 10,500`). This class recurred
   in `amsp`/`msp` (optional 4th alpha arg — narcissu's `amsp 0,%x,%y,255`).
3. **exbtn sprite-button registration** — the first `exbtn` argument is a
   button number participating in `btnwait` resolution. Tsuki's title menu
   is entirely exbtn-driven; the oracle's input injection activates the
   lowest-registered button, which includes exbtn numbers.
4. **`resettimer`/`gettimer` transcript rows** — LUT-dispatched commands the
   oracle logs; the VM core had them silent.
5. **`game` command semantics** — ends define mode and execution jumps to
   `*start`, not fall-through. Binary Pot is the witness: its define block
   is followed immediately by the `*sysbtn` subroutine region, yet oracle
   execution after `game` begins with `*start`'s rows. Tsuki/narcissu are
   insensitive because their `*start` immediately follows define — the
   games in the zero-diff set could not distinguish the two models.

Whitespace-in-operands (the other enumerated class) turned out to need no
fix beyond the existing skip-space behavior — the zero-diff closure
validates that retrospectively.

## 2. NBZ resolution — the format never existed in the corpus

Phase 1 recorded: "narcissu type-1 payloads are NOT stock bzip2 — probably
the NbzPlus variant." **The truth is simpler and the phase-1 read was
wrong**: compression-type semantics per the reference engine are
`0=raw, 1=SPB, 2=LZSS, 4=NBZ(bzip2)` — the phase-1 table had 1 and 4
conflated. narcissu's type-1 entries are SPB bit-plane-LZ streams, the
format already implemented for Tsuki's arc8.

Validation: all 89 narcissu type-1 entries decode through the SPB
bitstream with zero failures; output lengths match the archive table
except a consistent 2-byte delta on 4-aligned widths, traced to the
reference decoder's own padding computation (widths already 4-aligned
produce `width_pad` quirks in the recorded `original_length` — the decoded
output is authoritative). Type-4 NBZ never appears anywhere in the corpus.
Compression constants in `nsa.rs` corrected with the semantic truth
documented.

**Bonus fix**: the SPB serpentine interleave was wrong — the reference
uses a running pointer carried across rows, not per-row reset positions.
Geometric proof (positions exactly cover the pixel array, no overlap/gap)
validated the corrected arithmetic; narrow images that panicked before
(cursor0.bmp 128×32) now decode.

## 3. The visual pipeline — implemented, boot-validated

Architecture per the plan's §3.1 template:

```
nscripter-vm (execution core)
    │  VisualSink trait — visual commands parsed once at dispatch,
    │  notified into the sink; NullSink for the transcript harness
    ▼
nscripter-runtime
    scene.rs       sprite slots/tachi/bg, csp/vsp/cell/amsp semantics
    imageloader.rs loose-first-then-archive resolution, BMP/PNG/JPEG
                   decode, :a/:c tagged-mode application
    compositor.rs  bit-exact software compositing, source-over alpha
    effects.rs     census-measured builtin table: curtains 6/7/8/9,
                   crossfade 10, shuffle 13, type-18 mask wipe
    textwin.rs     CP932 monospaced text layer: two-byte-aware emission,
                   half-unit cursor packing, !s/!w/!d inline timing,
                   #rrggbb colors, ab_glyph rasterization + cache
    visual_core.rs the sink implementation; print/audio drain queues
    session.rs     the frame-pump boundary (below)
nscripter-ffi      C ABI cdylib mirroring leaflegacy-ffi surface
```

The transcript zero-diff gates were re-verified green after every wiring
change — the sink is purely additive (transcript rows unchanged).

**Validation evidence** (`nscripter-visual` harness — new CLI binary):
narcissu boots through 4000 virtual frames with deterministic input:
- **Title screen renders correctly** — background JPEG, alpha-composited
  menu sprites (`:c` cell-grid tagged strings), the complete menu system
  visually present. (capture-00 evidence.)
- **In-game text renders** through the real font pipeline with correct
  glyph shapes. (capture evidence in `/tmp/visual-narcissu/`.)
- Effects machinery runs (print-driven transitions composite without
  crashing; cadence exactness unvalidated).

**Honest gaps — the text pipeline needs another iteration**:
1. ~~Line-accumulation/page model~~ — **FIXED late-session**: the textgosub
   hook path bypassed the sink's page-turn notification; narcissu (which
   arms textgosub) never turned pages. Fixed by notifying at scan time on
   both paths — the visual boot now renders correct sparse narrative pages
   matching the game's real presentation.
2. Text baseline/positioning exactness — glyph vertical placement in the
   capture sits slightly high in the window (the descender/baseline model
   of patch 0008 is specified but not yet implemented exactly).
3. English-mode proportional rendering (patches 0004-0009 spec) —
   deliberately deferred: the census showed no corpus game uses it
   natively, but the translation-pack lane is the real consumer. This is
   the single biggest remaining visual-pipeline cost item.
4. Typewriter cadence — glyphs currently appear on simplified timing;
   oracle-frame parity needs the per-glyph clock validated against
   capture cadence.
5. The green-keyed sprite artifact: narcissu cursor/system BMPs carry a
   transparency color key my loader doesn't apply (visible top-left in
   captures). Small, well-understood, unfixed.

## 4. The session boundary — implemented

`NsSession` implements the contract shape directly paralleling
leaflegacy-present's `HostDriver`/`LeafSession`:

- `pump_frame(Option<InputEvent>) -> PumpEvents` — virtual 1/60s frames,
  input as host-neutral events (Advance/Cancel/Button(n)/SelectChoice(n)/
  Skip).
- `framebuffer()` — RGBA8 copy-out, 800×600 (corpus single mode).
- `drain_audio() -> Vec<AudioCommand>` — the FIFO: PlaySe/StopSe/
  PlayMusic/StopMusic/MusicFadeOut/volume rows, host executes against
  wall clock. (Wired structure; the VM's sound commands don't yet emit
  into it — the seam exists, population is follow-up.)
- Modal authority: input resolves against the machine's suspension state;
  timed waits resume on virtual-clock deadlines; effect clocks advance
  per frame.
- The ownership dance: VisualCore moves into the machine for script
  execution windows and back out for compositing via Boxed-downcast
  swaps — documented in visual_core.rs.

`nscripter-ffi` exposes it over C ABI: `ns_session_create/destroy/
pump_frame/copy_frame/audio_drain/select_count/select_text/
frame_counter/now_ms/last_error` — total functions, null-disciplined,
the `ll_*` contract shape with NScripter adaptations.

## 5. Binary Pot — select/csel corpus exercise

Oracle capture exists (4,740 rows, 400 clicks). Depth progression across
the session's iterations: 135 → 1,110 → 1,157 → 1,235 rows zero-diff.
Each step was a real semantics fix (game, cmp, tolerance-row shape, amsp
alpha). The open class at the boundary: **textbtnwait input write-back
semantics** — in `*textbtnloop` the oracle's `%0` reads -1 (the
right-click/menu code path of the reference event model) where the
deterministic input policy writes 0/positive. The fix requires the
oracle's write-back values captured in instrumentation (the current
injection records the activation but not the final written value) — a
small harness extension plus matching the reference's right-click/
menu-invocation semantics. Well-localized next-session work.

select/csel itself remains unexercised in captures — the input policy
hasn't navigated deep enough into Binary Pot's menus yet.

## 6. Cost accounting

~5 agent-hours this session against the phase-2 estimate of 1–2
agent-weeks. Breakdown: divergence tail + NBZ + Binary Pot iteration
~2h (the oracle harness amortizes exactly as phase 1 measured — minutes
per semantics answer); visual pipeline implementation ~2.5h; boundary +
FFI ~0.5h.

Honest projection: the plan's 1–2 week estimate for phase 2 assumed the
full visual pipeline including framebuffer-exact validation and the
complete text pipeline. This session delivered the architecture + boot
validation but not visual-exactness. Remaining phase-2 scope honestly:
- text layout iteration (days, not weeks — oracle diff exists)
- english-mode proportional pipeline (the big item — the patch series
  spec is multi-day implementation + validation)
- effect cadence validation
- audio FIFO population (small)
- framebuffer-differential validation harness extension (the oracle
  capture side needs an SDL-framebuffer dump instrumentation addition)

The multi-session reality note from the mission holds: partial completion
with evidence. The architecture cost is paid; the exactness iterations
are the remaining spend.

## 7. Test/verification state

- `cargo test` — 9/9 green (formats 5, vm 4).
- Tsuki gate: zero-diff 58,770/58,770 oracle rows.
- Narcissu gate: zero-diff 10,294/10,294 oracle rows.
- Binary Pot: zero-diff through 1,235 rows and counting.
- Visual validation:
  - **narcissu boots** — correct title screen, correct sparse narrative
    pages in-game, input-driven progression through 4,000 frames.
  - **Tsuki boots** — the August framework surface exercised end-to-end:
    system/config screens render with sprite chrome, background art, and
    JP text through the real font pipeline (the heaviest framework-driven
    scripting pattern in the corpus). Composition imperfections remain
    (color-key artifacts, some cell-grid sprites render as solid blocks —
    the `:c` grid semantics need one more exactness pass).

Commits this session (nscripter-rs repo):
1. `012d42c` divergence tail CLOSED: Tsuki zero-diff 58,770 rows
2. `6b33c7f` phase-2 core: visual pipeline + session boundary
3. `a211cce` oracle-diff iteration: cmp, tolerance-shape, amsp alpha
4. `f693f1a` visual correctness: textgosub hook path page-turn fix
5. `a68a6c4` phase-2 boundary report final state
6. `058306a` resource resolution: archive pad disambiguation
