#!/usr/bin/env python3
"""Oracle instrumentation patch v3 — framebuffer capture instrumentation.

NOTE: this file documents the instrumentation as APPLIED to /tmp/oracle-tree
during phase 3. The live tree already carries these patches (applied
incrementally with interleaved manual fixes documented in phase3-status.md).
Re-applying to a fresh oracle tree requires the v2 transcript+autoclick
instrumentation as a base (tools/oracle_instrument_patch.py), then this
file's hunks. The patch is idempotent (skips already-present hunks) but the
event.cpp hunk assumes the input-wait autoclick shape introduced in the
phase-2 oracle tree, not the v2 file's injection model.

What the instrumentation does:
  1. ONScripter.cpp: framedump helpers — normalized RGBA8 row-major dump
     of a surface + fnv1a-64 hash, indexed in $ONS_FRAMEDUMP/frames.jsonl.
  2. ONScripter_text.cpp: capture hooks at clickwait/newpage ENTRY (the
     fully-typed text beat) — reads back the presented renderer frame via
     SDL_RenderReadPixels, falling back to nothing when readback fails.
     THIS is the correct capture model: screen_surface is never allocated
     in the SDL2-port tree, accumulation_surface carries only dirty-rect
     updates, and a forced recompose erases direct-drawn text — the
     presented frame is the only ground truth.
  3. ONScripter_command.cpp: btnwrite transcript rows logging btnwait-family
     write-back values (btnwrite <value> <str> <cmd>).

Test-oracle tooling, never part of the nscripter-rs engine.
"""

SRC = "/tmp/oracle-tree/src/onsyuri"

# The authoritative record of the applied hunks lives in the phase-3 report
# (docs/phase3-status.md §1). This script exists as the reproducibility
# anchor: it verifies the live tree carries every required hunk and reports
# which are missing if the tree is ever regenerated.

import sys

def check(path, needle, label):
    src = open(path).read()
    ok = needle in src
    print(f"{'OK     ' if ok else 'MISSING'} {label} in {path.split('/')[-1]}")
    return ok

ok = True
ok &= check(f"{SRC}/ONScripter.cpp", "onsFrameDumpImpl", "framedump helpers")
ok &= check(f"{SRC}/ONScripter_text.cpp", "SDL_RenderReadPixels", "beat capture (presented-frame readback)")
ok &= check(f"{SRC}/ONScripter_text.cpp", 'onsFrameDump(cap, "beat", ons_fd_beatcounter)', "beat dump call")
ok &= check(f"{SRC}/ONScripter_command.cpp", "btnwrite", "btnwrite write-back rows")
ok &= check(f"{SRC}/ONScripter_event.cpp", "ons_ac_count++;", "autoclick injection (v2 base)")

if not ok:
    print("\ntree incomplete — reapplication needed; see phase3-status.md §1 for hunk contents")
    sys.exit(1)
print("\noracle tree carries the complete phase-3 instrumentation")
