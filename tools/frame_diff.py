#!/usr/bin/env python3
"""Framebuffer-differential comparison: oracle framedumps vs rust captures.

Joins frame-NNNNN.rgba pairs by frame number (the shared semantic-beat
timeline: oracle preclick count == rust capture index+1) and reports
pixel-level agreement per beat: exact byte equality, per-channel max/mean
delta, and mismatch-pixel counts. Exit 0 if every joined frame is exact,
1 otherwise — this is the visual zero-diff gate.

usage: frame_diff.py ORACLE_DIR RUST_DIR [--json OUT] [--tolerance N]
"""
import sys, os, json, struct

def load_jsonl(path):
    rows = []
    with open(path) as f:
        for line in f:
            line = line.strip()
            if line:
                rows.append(json.loads(line))
    return rows

def fnv64(data):
    h = 1469598103934665603
    for b in data:
        h ^= b
        h = (h * 1099511628211) & 0xFFFFFFFFFFFFFFFF
    return h

def compare(a, b):
    if len(a) != len(b):
        return {"error": f"length mismatch {len(a)} vs {len(b)}"}
    npx = len(a) // 4
    exact = a == b
    if exact:
        return {"exact": True, "pixels": npx, "mismatch_px": 0,
                "max_delta": 0, "mean_delta": 0.0}
    mism = 0
    maxd = 0
    total = 0
    # sample stride for speed on large mismatches — full scan at 800x600 is cheap
    for i in range(0, len(a), 4):
        d0 = abs(a[i] - b[i]); d1 = abs(a[i+1] - b[i+1]); d2 = abs(a[i+2] - b[i+2])
        d = max(d0, d1, d2)
        if d:
            mism += 1
            total += d
            if d > maxd: maxd = d
    return {"exact": False, "pixels": npx, "mismatch_px": mism,
            "mismatch_frac": mism / npx,
            "max_delta": maxd,
            "mean_delta": total / max(mism, 1)}

def main():
    oracle_dir, rust_dir = sys.argv[1], sys.argv[2]
    json_out = None
    if "--json" in sys.argv:
        json_out = sys.argv[sys.argv.index("--json") + 1]

    oidx = load_jsonl(os.path.join(oracle_dir, "frames.jsonl"))
    # rust frames: discover by filename
    results = []
    for row in oidx:
        n = row["frame"]
        op = os.path.join(oracle_dir, f"frame-{n:05d}.rgba")
        rp = os.path.join(rust_dir, f"frame-{n:05d}.rgba")
        if not (os.path.exists(op) and os.path.exists(rp)):
            results.append({"frame": n, "error": "missing pair",
                            "oracle": os.path.exists(op), "rust": os.path.exists(rp)})
            continue
        a = open(op, "rb").read()
        b = open(rp, "rb").read()
        r = compare(a, b)
        r["frame"] = n
        r["oracle_fnv64"] = row.get("fnv64")
        r["rust_fnv64"] = f"{fnv64(b):016x}"
        results.append(r)

    n_exact = sum(1 for r in results if r.get("exact"))
    doc = {
        "harness": "frame-differential",
        "oracle_dir": oracle_dir,
        "rust_dir": rust_dir,
        "frames_compared": len(results),
        "frames_exact": n_exact,
        "results": results,
    }
    if json_out:
        with open(json_out, "w") as f:
            json.dump(doc, f, indent=2)
    print(json.dumps({k: doc[k] for k in ("frames_compared", "frames_exact")}))
    for r in results[:12]:
        if r.get("exact"):
            print(f"  frame {r['frame']:3d}: EXACT")
        elif "error" in r:
            print(f"  frame {r['frame']:3d}: {r['error']}")
        else:
            print(f"  frame {r['frame']:3d}: mismatch {r['mismatch_px']}/{r['pixels']} "
                  f"({r['mismatch_frac']*100:.1f}%) maxd={r['max_delta']} meand={r['mean_delta']:.1f}")
    return 0 if n_exact == len(results) and results else 1

if __name__ == "__main__":
    sys.exit(main())
