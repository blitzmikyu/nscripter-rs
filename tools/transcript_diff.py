import sys
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

def load_rows(path):
    """Load rows as raw bytes; decode cp932 for text content."""
    rows = []
    for line in open(path, "rb"):
        line = line.rstrip(b"\n")
        if line.startswith(b"#") or not line:
            continue
        rows.append(line)
    return rows

def decode_cp932(bs):
    return bs.decode("cp932", errors="replace")

def norm(rows, oracle):
    out = []
    for r in rows:
        parts = r.split(b"\t")
        tag = parts[0].decode("ascii", errors="replace")
        decode = decode_cp932 if oracle else (lambda b: b.decode("utf-8", errors="replace"))
        if tag == "cmd":
            out.append(("cmd", decode(parts[1]) if len(parts) > 1 else ""))
        elif tag == "text":
            txt = decode(parts[1]) if len(parts) > 1 else ""
            # shape normalization: trailing clickwait/newpage markers are
            # control bytes; oracle keeps them in text, mine separates them.
            # strip a single trailing @ or \ from text rows for comparison.
            if txt.endswith("@") or txt.endswith("\\"):
                txt = txt[:-1]
            out.append(("text", txt))
        elif tag in ("clickwait", "newpage"):
            out.append((tag, ""))
        elif tag == "warn-unknown":
            out.append(("warn", decode_cp932(parts[1]) if len(parts) > 1 else ""))
    return out

oracle = norm(load_rows("/tmp/nstrans/oracle_narcissu.txt"), True)
mine = norm(load_rows("/tmp/nstrans/narcissu.txt"), False)
print("oracle:", len(oracle), "mine:", len(mine))

n = min(len(oracle), len(mine))
diverge = None
for i in range(n):
    if oracle[i] != mine[i]:
        diverge = i
        break
if diverge is None:
    print(f"IDENTICAL through first {n} rows")
else:
    print(f"first divergence at row {diverge}:")
    for j in range(max(0, diverge-4), min(n, diverge+8)):
        mark = ">>" if j == diverge else "  "
        print(f"  {mark} o[{j}] {oracle[j]!r}")
        print(f"  {mark} m[{j}] {mine[j]!r}")
