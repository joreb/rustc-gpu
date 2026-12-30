#!/usr/bin/env python3
"""Render docs/bench-baseline.md from a criterion run plus the rounds table.

The benchmark writes scratch/criterion/rounds.json (nodes, universe, rounds to
fixed point per fixture) and criterion writes estimates.json per benchmark. This
joins the two so a time never appears without the work it did.

Run: CRITERION_HOME=scratch/criterion cargo bench --bench solver
     scripts/render-bench-baseline.py
"""

import argparse
import json
import platform
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import libmeasure as lm  # noqa: E402


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--criterion", default=str(lm.SCRATCH / "criterion"))
    ap.add_argument("--out", default=str(lm.REPO / "docs" / "bench-baseline.md"))
    args = ap.parse_args()

    root = Path(args.criterion)
    rounds = json.loads((root / "rounds.json").read_text())
    estimates = {}
    for path in root.rglob("estimates.json"):
        rel = path.relative_to(root)
        # <group>/<fixture>/<param>/new/estimates.json, where criterion has
        # turned the "/" in a label into "_". Baselines ("m1") sit next to
        # "new" and are ignored.
        parts = rel.parts
        if len(parts) < 3 or parts[-2] != "new":
            continue
        group, fixture = parts[0], parts[1]
        estimates[(group, fixture)] = json.loads(path.read_text())

    rustc = lm.rustc_version()

    L = []
    w = L.append
    w("# Solver baseline on real MIR shapes")
    w("")
    w("`cargo bench --bench solver`, criterion mean estimate, one machine and one")
    w("toolchain. A kernel that claims a speedup is a speedup against this.")
    w("")
    w("```")
    w(rustc)
    w("```")
    w("")
    w(f"- CPU: {lm.cpu_count()} hardware threads, {lm.ram_gib()} GiB RAM")
    w(f"- GPU: {lm.gpu_model()}")
    w("- OS: " + platform.platform())
    w("- Shapes: real function bodies from real crates. Node and edge structure")
    w("  from `-Zunpretty=mir-cfg`, fact universe from the body's local count.")
    w("  `gen`/`kill` sets are synthesised at about one fact per node, because loan")
    w("  sets are not recoverable from a MIR dump. Rounds are measured, not assumed.")
    w("")
    w("Each timed iteration is a whole `solve` call: it allocates and fills a")
    w("fresh solution from the graph, so the figure below is end-to-end solve,")
    w("not the inner word loop. That is the number a kernel has to beat after")
    w("paying its transfer, and the two have to be compared like for like.")
    w("")
    w("| fixture | nodes | universe | round-robin rounds | worklist visits | round-robin | worklist |")
    w("|---|---:|---:|---:|---:|---:|---:|")

    def fmt(ns):
        if ns is None:
            return "not run"
        return f"{ns/1e3:.2f} µs" if ns < 1e6 else f"{ns/1e6:.2f} ms"

    def mean_for(group, fixture):
        est = estimates.get((group, fixture.replace("/", "_")))
        return None if est is None else est["mean"]["point_estimate"]

    for fixture, r in sorted(rounds.items()):
        rr = mean_for("round_robin", fixture)
        wl = mean_for("worklist", fixture)
        w(
            f"| {fixture} | {r['nodes']} | {r['universe']} | {r['round_robin_rounds']} | "
            f"{r['worklist_visits']} | {fmt(rr)} | {fmt(wl)} |"
        )

    # One crate's worth of bodies in a single timed run: what a resident GPU
    # batch would receive.
    for group in ("round_robin", "worklist"):
        est = estimates.get(("crate_batch", group))
        if est:
            w(f"| all fixtures as one batch ({group}) | {sum(r['nodes'] for r in rounds.values())} | | | | "
              f"{fmt(est['mean']['point_estimate'])} | |")

    w("")
    w("Per-node cost, which is what a kernel has to beat while also paying the")
    w("transfer of the bitsets:")
    w("")
    w("| fixture | ns per node, round-robin | ns per node, worklist |")
    w("|---|---:|---:|")
    for fixture, r in sorted(rounds.items()):
        rr = mean_for("round_robin", fixture)
        wl = mean_for("worklist", fixture)
        nodes = r["nodes"]
        w(
            f"| {fixture} | {'-' if rr is None else f'{rr/nodes:.1f}'} | "
            f"{'-' if wl is None else f'{wl/nodes:.1f}'} |"
        )
    w("")
    w("Criterion compares against the previous run in the same `CRITERION_HOME`, so")
    w("`--save-baseline` can hold this table still while a kernel is developed.")
    w("")

    Path(args.out).write_text("\n".join(L) + "\n")
    print(f"wrote {args.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
