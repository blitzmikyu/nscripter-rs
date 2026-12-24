# nscripter-rs Phase 1 status — first phase-boundary report

Date: 2026-12-24. Author: the nscripter-rust phase-1 lane (subagent session).
Repo age: one working session (~4 agent-hours elapsed at time of writing).

## Headline evidence

**The MVP's validation gate is already green on the Tier-A fixture.**
Narcissu executes through the Rust engine with a text/command transcript
**byte-identical to the instrumented GPL reference oracle through all
10,294 rows of the oracle's deep capture** (2000 injected clicks): the
complete define block, the title screen flow, entry into game text, repeated
textgosub lookback-hook cycles, and multiple chapter-menu navigations.
Every divergence discovered during bring-up was a real semantics bug in the
engine and was fixed to zero-diff — the oracle harness working exactly as
the plan intended.

## What exists

### crates/

- **nscripter-formats** — complete for the census container truth: XOR-0x84
  script codec, NSA archive reader (one format, 0/1/2 pad parameter),
  corpus-validated against all six games (all 36 archives parse with correct
  entry counts incl. Tsuki arc8's 33 SPB entries and narcissu's 89 type-1
  entries). SPB custom-LZ decompression implemented as a clean behavioral
  reimplementation. **NBZ gap discovered**: narcissu's type-1 payloads are
  NOT stock bzip2 (no `BZh` magic anywhere in the stream) — they are the
  NbzPlus plugin variant; deferred to phase 2 with the investigation notes
  below. 5/5 unit tests green.
- **nscripter-vm** — the execution core, oracle-validated (see evidence):
  - byte-offset script model (positions are byte offsets into the decoded
    CP932 buffer — the save/kidoku coupling requirement),
  - the lexer family: readToken-shaped dispatch, readInt precedence-climbing
    expressions with `mod`, readStr with quoted/backtick/label/color/stralias
    terms and `+` concatenation, readLabel, checkComma END_COMMA semantics,
  - variable families: `%` ints (grow-on-access, intlimit clamping),
    `$` strings, `?` inclusive-bound multidim arrays, numalias/stralias,
  - control flow: goto/gosub/return (incl. `return *label` jump form),
    if/notif skip-forward with `&`/`|` joiners and short-circuit, for/next
    with break-flag line skipping, jumpf/jumpb,
  - text tokens with embedded `%`/`$`/`?` substitution, inline `!s/!w/!d`
    commands carried as raw token content (oracle shape), `@` clickwait and
    `\` newpage suspension,
  - textgosub: armed hooks gosub at click boundaries and consume the wait
    themselves (narcissu's backlog hook — its absence was a zero-diff
    blocker),
  - input model: btn registration table, cellcheckspbtn sprite-button
    registration, btndef-clear/btnwait-del_flag clearing, select/csel menu
    parsing and resolution,
  - the tolerance tail exactly per census: spi is a real LUT command,
    killmenu/cdfadeout/mesbox/insertmenu/resetmenu parse-and-skip with no
    execution and no transcript row (matching the oracle's actual behavior),
  - full-LUT command coverage: every corpus-used command dispatches; most
    surface commands consume arguments generically and emit transcript rows
    without deeper semantics yet (visual pipeline is phase 2).
- **nscripter-cli** — `nscripter-probe`: nsa-census/nsa-verify/script-decode/
  transcript drivers. The transcript driver is the headless validation
  harness: boots a game, drives it with the deterministic input policy
  (click-through; lowest registered button when buttons are active), writes
  the transcript rows + digest.
- nscripter-runtime / nscripter-ffi — scaffolds only (phase 2 surface).

### tools/

- `transcript_diff.py` — the comparator: normalizes oracle raw-CP932 rows
  and engine UTF-8 rows into unicode space, strips trailing click markers
  from oracle text rows (they are control bytes in the string buffer),
  reports first divergence with context.
- `oracle_instrument_patch.py` / `oracle_autoclick_patch.py` — the GPL-side
  instrumentation, applied to a scratch copy of the patched onsyuri tree in
  /tmp/oracle-tree. Documents exactly what the oracle patches do.

## The oracle harness (the phase-0 outstanding item — DONE)

- Host-side build of the patched onsyuri tree (`/tmp/oracle-tree`, scratch —
  never in any repo) against a locally built sysroot of the same pinned
  dependency versions the Android lane uses (SDL2 2.26.3 / image / ttf /
  mixer, lua 5.4.4, bzip2, jpeg — hash-verified downloads per
  build_android.sh's pin table). Builds clean, boots narcissu + Tsuki
  headless under SDL dummy drivers.
- Instrumentation (test-oracle-only patches):
  - `ONS_TRANSCRIPT=<path>` — logs every LUT-dispatched command, every text
    token as it enters textCommand, and clickwait/newpage transitions.
  - `ONS_AUTOCLICK=<n>` — input injection inside the real event loop: when
    the engine blocks in an input-wait mode with no real input pending,
    synthesizes input — direct activation of the lowest-numbered registered
    button when buttons exist, plain click otherwise. Timer/effect events
    process naturally. Terminates cleanly at the click budget.
- GPL discipline: the oracle binary and its patches are test infrastructure
  only. Nothing GPL enters the engine repo; the engine is validated by
  behavioral comparison of outputs, not by code copying. The instrumentation
  patch scripts in `tools/` document the seam.

## Semantics the oracle diff pinned down (each was a real bug pre-diff)

1. `add`/`sub`/etc are readVariable-destination ops, and string-`add`
   concatenates — the August framework string-building idiom.
2. `nscript.dat` is always XOR-0x84; content-sniffing plaintext detection
   misfires because encoded content contains 0x0a bytes (Tsuki read as
   garbage before this fix).
3. Backtick english text stops at `@`/`\` — they are controls, not glyphs
   (patch-0004 semantics).
4. `ispage` writes 1 only when the textgosub wait is a newpage.
5. textgosub consumes the wait — no deferred wait after the hook returns.
6. The textbtnwait-in-hook pattern means zero clickwait/newpage rows appear
   in narcissu's transcript at all.
7. Sprite-button registration through cellcheckspbtn (the mini-title menu
   has no `btn` regions at all).

## Honest assessment vs MVP scope

| MVP item | State | Honest note |
|---|---|---|
| Script layer (XOR, line model, NSA) | **done + corpus-validated** | NBZ exception documented |
| Execution core 25-command 99% set | **done for control/variable/text commands; oracle-validated** | surface commands (lsp/bg/print family) parse and emit but have no visual semantics — correct for a headless transcript engine |
| Framework-surface exactness | **validated on narcissu; Tsuki in progress** | Tsuki executes 12k+ steps cleanly but oracle comparison just started |
| Boundary shape (frame-pump session) | **not started** | runtime/ffi crates are scaffolds; the transcript harness IS the headless session core they'll wrap |
| Oracle harness | **done, working, evidence-producing** | input policy is single-policy (click-through-lowest-button); scripted input sequences for branch coverage remain |
| Narcissu boot validation gate | **GREEN — 10,294/10,294 rows zero-diff** | within the capture's click budget; full-game completion not yet measured |

## Tsuki evidence (hard gate, first capture)

The oracle capture of Tsuki (500 clicks, **58,770 rows**) vs the engine:
**identical through the first 5,231 rows** — the complete define block
(hundreds of numalias/effect registrations, the August system-menu
tolerance surface), boot, and deep into the *refresh framework execution.
First divergence classes enumerated for the next session:

1. `%%0` double-percent variable indirection (variable-indexed-by-variable)
   is unimplemented — `mov %1,%%0` desyncs the lexer (tsuki line 593 area,
   the `*text_exec` voice-resume path).
2. `if %0=  0` — whitespace between comparison operator and operand.
3. A `btnnowindowerase`-class lesson: the oracle's runtime recognition set
   is exactly the 346-entry LUT; commands documented in scripts but absent
   from the LUT (`btnnowindowerase`, `midi`, `musicvol`, `centerh`…) are
   parse-and-skip no-row tolerance, NOT recognized commands. Engine
   recognition set verified symmetric: all 346 LUT commands dispatch; the
   16 extra non-LUT tokens moved to the tolerance tail.

## Known gaps / next-session priorities

1. **NBZ variant**: narcissu type-1 payloads are not stock bzip2. First
   u32be is neither length nor obviously a length; entropy uniform from
   byte 0. Probably the NbzPlus variant stream (possibly encrypted or
   Huffman-table-first). The oracle ALSO fails to find some cursor files
   (`can't find file [cursor1.bmp]`) — interesting: cursor0.bmp vs
   cursor1.bmp — investigate whether narcissu-web uses plugin decode at all
   or the files are loose. ~89 files in scope, all narcissu BMPs.
2. **jumpb semantics**: implemented as "jump to containing label start" —
   the reference jumps to the current label header of the CURRENT nest
   frame's label context. Narcissu zero-diff suggests the simple model is
   right for corpus usage so far, but the exact edge (jumpb inside a gosub
   that entered a different label region) is unpinned.
3. **getcursorpos writes 0,0** — needs the layout engine (phase 2).
4. **The `@`-click-when-nothing-happens emission**: lines without markers
   produce no pause in either engine (validated), but automode/wait-event
   cadence is unvalidated — frame-count parity is a phase-2 concern.
5. **Suspend::Wait is instant in virtual time** — correct for transcripts,
   but cadence validation needs frame accounting later.
6. Tsuki/PH/BinaryPot/FanBox oracle captures not yet diffed — the harness
   is game-agnostic, it's a capture-and-diff afternoon once the input policy
   handles their menu structures.
7. Select/csel path: implemented and parses correctly, but no corpus game
   exercised it in the captures yet (binarypot is the csel-heavy one).
8. Save/load surface: zero implementation — phase 4 per plan.

## Cost accounting

~4 agent-hours to the zero-diff-deep milestone. The census revised phase-1
estimate was 0.5–1.5 agent-weeks for "core VM headless + oracle transcript
diff zero on Narcissu + one Tier-C game full skip-through". The Narcissu
half of the gate landed at the very cheap end because the oracle harness
amortized instantly: every semantics question had a decisive answer in
minutes instead of hours. The remaining phase-1 scope is the Tsuki gate +
the boundary-shape formalization.
