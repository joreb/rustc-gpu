#!/usr/bin/env python3
"""Collect real MIR shapes (function bodies) from crates in the local registry.

For each crate we ask rustc for its MIR twice, with the compiler left
unmodified:

    -Zunpretty=mir      -> function bodies, to count basic blocks and locals
    -Zunpretty=mir-cfg   -> graphviz, to get exact CFG edges per function

Both are unstable flags, so the script sets RUSTC_BOOTSTRAP=1 for that one
invocation. Nothing here needs a nightly toolchain or a forked rustc.

Output: scratch/shapes.json (aggregate per crate + sampled function CFGs) and
scratch/shapes.csv (one row per crate, for the docs table).

Usage: scripts/collect-mir-shapes.py [--crates scripts/crates-20.txt]
"""

import argparse
import html
import json
import re
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import libmeasure as lm  # noqa: E402

SCRATCH = lm.SCRATCH

FN_START = "fn "
BB = re.compile(r"^\s{4}(bb\d+): \{")
LOCAL = re.compile(r"^\s+(?:let (?:mut )?_|_)(\d+): ")
CLUSTER = re.compile(r"subgraph cluster_Mir_0_(\d+)")
DOT_NAME = "label=<fn "


def scan_name(rest: str) -> str:
    """Read a function path up to the argument list.

    Handles `fn foo(...)` and `fn <impl at src/x.rs:1:2>::foo(...)`, where the
    `<...>` part itself contains characters that look like the argument list.
    """
    depth, out = 0, []
    for ch in rest:
        if ch == "<":
            depth += 1
        elif ch == ">":
            depth = max(0, depth - 1)
        elif ch == "(" and depth == 0:
            break
        out.append(ch)
    return html.unescape("".join(out)).strip()
DOT_EDGE = re.compile(r"bb(\d+)__0_(\d+) -> bb(\d+)__0_(\d+)")


def run_unpretty(crate_dir: Path, flag: str) -> str:
    # cargo does not always treat extra `cargo rustc --` arguments as a reason
    # to rebuild, and a cached run prints no MIR. Make the crate stale first.
    for path in crate_dir.rglob("*.rs"):
        path.touch()
    proc = subprocess.run(
        ["cargo", "rustc", "--lib", "--", flag],
        cwd=crate_dir,
        env=lm.rustc_env(),
        capture_output=True,
        text=True,
        timeout=3600,
    )
    if not proc.stdout:
        raise RuntimeError(f"{crate_dir.name}: {flag} produced nothing: {proc.stderr[-300:]}")
    return proc.stdout


def parse_mir(text: str) -> list[dict]:
    """Function bodies: name, basic blocks, local count."""
    fns, current = [], None
    for line in text.splitlines():
        if line.startswith(FN_START):
            current = {"name": scan_name(line[len(FN_START):]), "blocks": 0, "locals": 0}
            fns.append(current)
            continue
        if current is None:
            continue
        if BB.match(line):
            current["blocks"] += 1
        elif LOCAL.match(line):
            current["locals"] += 1
    return fns


def parse_cfg(text: str) -> list[dict]:
    """Successor lists per function from rustc's graphviz CFG dump."""
    names: dict[str, str] = {}
    succ: dict[str, list[list[int]]] = {}
    current = None
    for line in text.splitlines():
        m = CLUSTER.match(line)
        if m:
            current = m.group(1)
            names.setdefault(current, f"mir{current}")
            succ.setdefault(current, [])
            continue
        if line.lstrip().startswith(DOT_NAME):
            body = line.split(DOT_NAME, 1)[1]
            names[current] = scan_name(body.replace("&lt;", "<").replace("&gt;", ">"))
            continue
        e = DOT_EDGE.search(line)
        if e and current:
            frm, to = int(e.group(1)), int(e.group(3))
            tos = succ[current]
            while len(tos) <= max(frm, to):
                tos.append([])
            if to not in tos[frm]:
                tos[frm].append(to)
    return [{"name": names[k], "succ": v} for k, v in succ.items()]


def pct(values: list[int], p: float) -> int:
    if not values:
        return 0
    values = sorted(values)
    return values[min(len(values) - 1, int(round(p * (len(values) - 1))))]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--crates", default=str(lm.REPO / "scripts" / "crates-20.txt"))
    ap.add_argument("--raw", default=str(SCRATCH / "raw"))
    ap.add_argument("--only", default=None, help="comma-separated crate names")
    ap.add_argument("--merge-into", default=None, help="JSON to merge this run into")
    args = ap.parse_args()

    raw = Path(args.raw)
    raw.mkdir(parents=True, exist_ok=True)
    names = [
        ln.strip()
        for ln in Path(args.crates).read_text().splitlines()
        if ln.strip() and not ln.startswith("#")
    ]

    if args.only:
        wanted = {n.strip() for n in args.only.split(",")}
        names = [n for n in names if n in wanted]

    per_crate, functions = [], []
    for nv in names:
        started = time.time()
        try:
            crate_dir = lm.prepare_crate(nv)
            mir = run_unpretty(crate_dir, "-Zunpretty=mir")
            (raw / f"{nv}.mir").write_text(mir)
            dot = run_unpretty(crate_dir, "-Zunpretty=mir-cfg")
            (raw / f"{nv}.dot").write_text(dot)
        except Exception as exc:  # noqa: BLE001 - a skipped crate is a result
            per_crate.append({"crate": nv, "error": str(exc)[:300]})
            print(f"{nv}: FAILED {exc}", file=sys.stderr)
            continue

        fns = {f["name"]: f for f in parse_mir(mir)}
        cfgs = parse_cfg(dot)
        blocks = [len(c["succ"]) for c in cfgs if c["succ"]]
        locals_ = [fns[c["name"]]["locals"] for c in cfgs if c["succ"] and c["name"] in fns]
        edges = sum(len(t) for c in cfgs for t in c["succ"])
        back = sum(1 for c in cfgs for frm, t in enumerate(c["succ"]) for to in t if to <= frm)

        row = {
            "crate": nv,
            "functions": len(blocks),
            "total_blocks": sum(blocks),
            "p50_blocks": pct(blocks, 0.50),
            "p90_blocks": pct(blocks, 0.90),
            "max_blocks": max(blocks) if blocks else 0,
            "p50_locals": pct(locals_, 0.50),
            "p90_locals": pct(locals_, 0.90),
            "max_locals": max(locals_) if locals_ else 0,
            "cfg_edges": edges,
            "edges_per_node": round(edges / sum(blocks), 3) if sum(blocks) else 0,
            "back_edge_fraction": round(back / edges, 4) if edges else 0,
            "collect_s": round(time.time() - started, 1),
        }
        per_crate.append(row)
        print(json.dumps(row), file=sys.stderr)

        for c in cfgs:
            meta = fns.get(c["name"])
            if not meta or len(c["succ"]) < 8:
                continue
            functions.append(
                {
                    "crate": nv,
                    "function": c["name"],
                    "blocks": len(c["succ"]),
                    "locals": meta["locals"],
                    "succ": c["succ"],
                }
            )

    shapes = {"toolchain": lm.rustc_version(), "per_crate": per_crate, "functions": functions}
    if args.merge_into:
        old = lm.read_json(Path(args.merge_into), {"per_crate": [], "functions": []})
        shapes["per_crate"] = lm.merge_by_key(old.get("per_crate", []), per_crate)
        # Function names repeat across crates, so key on the pair.
        measured = {r["crate"] for r in per_crate}
        kept = [f for f in old.get("functions", []) if f["crate"] not in measured]
        shapes["functions"] = kept + functions
    (SCRATCH / "shapes.json").write_text(json.dumps(shapes, indent=1))

    ok = [r for r in per_crate if "error" not in r]
    with (SCRATCH / "shapes.csv").open("w") as fh:
        hdr = list(ok[0].keys()) if ok else ["crate", "error"]
        fh.write(",".join(hdr) + "\n")
        for row in ok:
            fh.write(",".join(str(row.get(h, "")) for h in hdr) + "\n")

    print(f"wrote scratch/shapes.json: {len(ok)}/{len(names)} crates, {len(functions)} function CFGs")
    return 0


if __name__ == "__main__":
    sys.exit(main())
