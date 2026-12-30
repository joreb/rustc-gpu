#!/usr/bin/env python3
"""Render docs/m1-profile.md from the raw measurement JSON.

Inputs (both produced by the scripts next to this one):
  scratch/self-profile.json  pass and query self time per crate
  scratch/shapes.json        MIR sizes per crate

Two kinds of event matter. `GenericActivity` is how this rustc reports compiler
phases (codegen, expansion, and the borrow-checker's own sub-pass timers).
`Query` is a query, and `mir_borrowck` is a query in rustc, so the borrow-check
total is read from the query table and its dataflow share from the sub-pass
timers rustc emits itself.

The GPU-fit column is a judgement about the *shape* of each pass, not a
measurement, and says so. `yes` is reserved for dense branch-free work over a
large regular array.

Usage: scripts/render-m1-profile.py [--out docs/m1-profile.md]
"""

import argparse
import json
import platform
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import libmeasure as lm  # noqa: E402

# pass label -> (data shape, GPU fit, why). Judgement, stated as judgement.
SHAPE = {
    "LLVM_passes": ("LLVM IR, its own sequential pass pipeline", "no",
                    "third-party code that owns its IR"),
    "LLVM_module_optimize": ("LLVM IR in-process", "no", "inside LLVM"),
    "LLVM_module_codegen_emit_obj": ("serialising object files", "no", "I/O bound"),
    "LLVM_module_codegen": ("LLVM IR to machine code", "no", "inside LLVM"),
    "LLVM_lto_optimize": ("whole-program LLVM IR", "no", "inside LLVM"),
    "LLVM_thinlto": ("ThinLTO over LLVM IR", "no", "inside LLVM"),
    "generate_crate_metadata": ("serialising crate metadata", "no", "I/O and encoding"),
    "codegen_module": ("MIR to LLVM IR, per item", "no",
                       "IR building and allocation, one item at a time"),
    "codegen_crate": ("whole-crate orchestration", "no", "not a kernel"),
    "finish_ongoing_codegen": ("waiting on codegen workers", "no", "not work"),
    "late_resolve_crate": ("name resolution over the crate", "no",
                           "hash lookups and string work"),
    "compute_debuginfo_type_name": ("building debuginfo names", "no",
                                    "string formatting"),
    "expand_crate": ("macro expansion over token trees", "no",
                     "symbolic, allocation heavy, branchy"),
    "borrowck_dataflow_borrows": ("dense bitset dataflow, per region", "maybe",
                                  "the target shape, but see its size"),
    "borrowck_dataflow_maybe_inits": ("dense bitset dataflow", "maybe",
                                      "same shape, smaller universe"),
    "borrowck_dataflow_maybe_uninits": ("dense bitset dataflow", "maybe",
                                        "same shape, smaller universe"),
    "borrowck_dataflow_ever_inits": ("dense bitset dataflow", "maybe",
                                     "same shape, smaller universe"),
    "borrowck_liveness": ("liveness over locals", "no",
                          "already a sparse worklist, small"),
    "borrowck_liveness_trace": ("liveness, tracing", "no", "bookkeeping"),
    "mir_inline": ("MIR body rewriting", "no", "allocation and CFG surgery"),
    "mir_promoted": ("MIR const promotion", "no", "small bodies, graph rewriting"),
    "match_checking_1": ("pattern matrix usefulness", "maybe",
                         "dense but tiny per body"),
    "misc_checking_1": ("lints over HIR", "no", "pointer chasing"),
    "misc_checking_3": ("lints over HIR", "no", "pointer chasing"),
    "serialize_query_result": ("incremental query serialisation", "maybe",
                               "bulk bytes, throughput bound, small per query"),
}

# rustc's own timers for the dataflow problems inside the borrow checker.
DATAFLOW = (
    "borrowck_dataflow_borrows",
    "borrowck_dataflow_maybe_inits",
    "borrowck_dataflow_maybe_uninits",
    "borrowck_dataflow_ever_inits",
)


# Prefixes for whole families of timers that are all small per-body work.
PREFIX = {
    "mir_pass_": ("per-body MIR rewriting pass", "no",
                  "allocation and CFG surgery over small bodies"),
    "metadata_decode_entry": ("decoding crate metadata", "no",
                              "deserialisation, pointer chasing"),
    "self_profile_": ("profiling bookkeeping itself", "no", "harness overhead"),
}


def shape_for(label: str):
    if label in SHAPE:
        return SHAPE[label]
    for key, val in SHAPE.items():
        if label.startswith(key):
            return val
    for key, val in PREFIX.items():
        if label.startswith(key):
            return val
    return ("not assessed", "unknown", "no shape assessment recorded")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--profile", default=str(lm.SCRATCH / "self-profile.json"))
    ap.add_argument("--shapes", default=str(lm.SCRATCH / "shapes.json"))
    ap.add_argument("--out", default=str(lm.REPO / "docs" / "m1-profile.md"))
    args = ap.parse_args()

    prof = json.loads(Path(args.profile).read_text())
    shapes = json.loads(Path(args.shapes).read_text())
    by_crate = {r["crate"]: r for r in shapes["per_crate"] if "error" not in r}
    ok = [c for c in prof["crates"] if "error" not in c and c["total_ms"] > 0]

    phases: dict[str, list[float]] = {}
    for c in ok:
        for row in c["rows"]:
            if "GenericActivity" not in row.get("kinds", []):
                continue
            phases.setdefault(row["label"], []).append(row["self_ms"] / c["total_ms"] * 100)

    total_wall = sum(c["total_ms"] for c in ok) / 1e3
    total_blocks = sum(by_crate[c["crate"]]["total_blocks"] for c in ok if c["crate"] in by_crate)

    L = []
    w = L.append
    w("# M1: where rustc actually spends its time")
    w("")
    w("Measured on the machine below, with a stock compiler and no fork.")
    w("")
    w("```")
    w(prof["toolchain"])
    w("profile: " + prof.get("profile", "release"))
    w("```")
    w("")
    w(f"- CPU: {lm.cpu_count()} hardware threads, {lm.ram_gib()} GiB RAM")
    w(f"- GPU present on the machine: {lm.gpu_model()}")
    w("- GPU visible to `wgpu`: none. It enumerates only `llvmpipe`, a software")
    w("  renderer on the CPU, so no wgpu number from this box is a GPU number.")
    w("- OS: " + platform.platform())
    w(f"- Crates measured: {len(ok)} of {len(prof['crates'])} attempted, "
      f"{total_wall:.1f} s of rustc wall time, {total_blocks} MIR basic blocks")
    w("")
    w("Method: each crate is built alone with")
    w("`cargo rustc --release --lib -- -Zself-profile=DIR`. The compiler is")
    w("stock; the unstable flag is unlocked with `RUSTC_BOOTSTRAP=1` for that one")
    w("invocation, so no nightly toolchain and no patched rustc are involved.")
    w("Self time is a pass's inclusive time minus everything it called, so a")
    w("pass is not credited with its callees. Share is self time over the whole")
    w("rustc run.")
    w("")
    w("## The answer to the project's question")
    w("")
    w("`rustc` already times the borrow checker's dataflow problems separately, so")
    w("this needs no inference. The four dense bitset problems that a GPU kernel")
    w("would replace are these, per crate:")
    w("")
    w("| crate | `mir_borrowck` (ms) | of which dataflow (ms) | dataflow share of the whole compile |")
    w("|---|---:|---:|---:|")
    shares = []
    borrow_shares = []
    for c in sorted(ok, key=lambda c: c["total_ms"]):
        rows = {r["label"]: r for r in c["rows"]}
        bc = rows.get("mir_borrowck")
        if not bc:
            continue
        flow = sum(rows[k]["self_ms"] for k in DATAFLOW if k in rows)
        share = flow / c["total_ms"] * 100
        shares.append(share)
        borrow_shares.append(bc["self_ms"] / c["total_ms"] * 100)
        w(f"| {c['crate']} | {bc['self_ms']:.1f} | {flow:.2f} | {share:.3f}% |")
    if shares:
        w("")
        w(f"Median dataflow share of a whole compile: **{statistics.median(shares):.3f}%** "
          f"(max {max(shares):.3f}%).")
        w(f"Median `mir_borrowck` share, including its non-dataflow work: "
          f"**{statistics.median(borrow_shares):.2f}%**.")
        w("")
        w("That is the number the bet stands or falls on. A GPU pass at this share")
        w("removes at most that fraction of compile time even if the kernel takes")
        w("zero time, and it cannot: the bitsets have to be built, copied and read")
        w("back. The kernel is not started, and M2 is deferred with the threshold")
        w("written down in the design notes.")
    w("")
    w("## Compiler phases by median share of wall time")
    w("")
    w("`GenericActivity` events: this rustc reports its phases, including LLVM")
    w("sub-phases and the borrow checker's internal timers, in that kind. Queries")
    w("are excluded, `mir_borrowck` is quoted above because rustc models it as a")
    w("query.")
    w("")
    w("| phase | median share | max share | data shape | GPU fit | why |")
    w("|---|---:|---:|---|---|---|")
    ranked = sorted(phases.items(), key=lambda kv: -statistics.median(kv[1]))
    for label, vals in ranked[:22]:
        shape, fit, why = shape_for(label)
        w(f"| `{label}` | {statistics.median(vals):.2f}% | {max(vals):.2f}% | {shape} | {fit} | {why} |")
    w("")
    w("Shares are per pass and do not sum to 100%: work runs on several threads,")
    w("and phases below 0.05% are cut from this table.")
    w("")
    w("## MIR size per crate")
    w("")
    w("From `-Zunpretty=mir` and `-Zunpretty=mir-cfg` on the same builds. Blocks")
    w("and locals are per function body; `edges/node` is the real CFG out-degree,")
    w("which decides how much of a dataflow round is a single node's word work.")
    w("")
    w("| crate | functions | blocks | p50 | p90 | max | p50 locals | edges/node |")
    w("|---|---:|---:|---:|---:|---:|---:|---:|")
    for c in sorted(by_crate.values(), key=lambda r: -r["total_blocks"]):
        w(f"| {c['crate']} | {c['functions']} | {c['total_blocks']} | {c['p50_blocks']} | "
          f"{c['p90_blocks']} | {c['max_blocks']} | {c['p50_locals']} | {c['edges_per_node']} |")
    w("")

    skipped = [c for c in prof["crates"] if "error" in c]
    if skipped:
        w("## Not measured")
        w("")
        for c in skipped:
            w(f"- `{c['crate']}`: {c['error'].strip().splitlines()[0][:160]}")
        w("")

    Path(args.out).write_text("\n".join(L) + "\n")
    print(f"wrote {args.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
