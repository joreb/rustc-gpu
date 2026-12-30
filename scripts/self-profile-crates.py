#!/usr/bin/env python3
"""Profile rustc on a crate list with its own -Zself-profile, and keep the rows.

    RUSTC_BOOTSTRAP=1 cargo rustc --release --lib -- -Zself-profile=DIR

The compiler is unmodified and no nightly is installed: -Zself-profile is
unstable, so this one invocation is run with RUSTC_BOOTSTRAP=1. rustc writes
measureme `${crate}-${pid}.mm_profdata`, which tools/profile-reader turns into
JSON rows with self time, total time and invocation count per label.

Self time is the number that matters: the time inside a pass that is not spent
in some other pass it called. Share of wall time is that over the whole rustc
run, thread span summed.

Usage: scripts/self-profile-crates.py [--crates FILE] [--events default]
"""

import argparse
import json
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import libmeasure as lm  # noqa: E402

READER = lm.REPO / "target" / "release" / "profile-reader"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--crates", default=str(lm.REPO / "scripts" / "crates-20.txt"))
    ap.add_argument("--events", default="default")
    ap.add_argument("--out", default=str(lm.SCRATCH / "self-profile.json"))
    ap.add_argument("--only", default=None, help="comma-separated crate names")
    ap.add_argument("--merge-into", default=None, help="JSON to merge this run into")
    args = ap.parse_args()

    if not READER.exists():
        print(f"missing {READER}; run cargo build --release -p profile-reader", file=sys.stderr)
        return 2

    names = [
        ln.strip()
        for ln in Path(args.crates).read_text().splitlines()
        if ln.strip() and not ln.startswith("#")
    ]
    if args.only:
        wanted = {n.strip() for n in args.only.split(",")}
        names = [n for n in names if n in wanted]
    profiles = lm.SCRATCH / "profiles"
    profiles.mkdir(exist_ok=True)

    results = []
    for nv in names:
        try:
            crate_dir = lm.prepare_crate(nv)
        except FileNotFoundError as exc:
            results.append({"crate": nv, "error": str(exc)})
            continue
        out_dir = profiles / nv
        if out_dir.exists():
            shutil.rmtree(out_dir)
        out_dir.mkdir(parents=True)
        proc = subprocess.run(
            [
                "cargo",
                "rustc",
                "--release",
                "--lib",
                "--",
                f"-Zself-profile={out_dir}",
                f"-Zself-profile-events={args.events}",
            ],
            cwd=crate_dir,
            env=lm.rustc_env(),
            capture_output=True,
            text=True,
            timeout=3600,
        )
        if proc.returncode != 0:
            # A crate that fails to build has no profile to report. Say so
            # rather than keep an empty stream that looks like a fast compile.
            results.append(
                {
                    "crate": nv,
                    "error": "build failed: "
                    + " ".join(proc.stderr.strip().splitlines()[-3:])[:300],
                }
            )
            print(f"{nv}: BUILD FAILED", file=sys.stderr)
            continue
        read = subprocess.run(
            [str(READER), str(out_dir)], capture_output=True, text=True
        )
        rows = [json.loads(line) for line in read.stdout.splitlines() if line.strip()]
        if not rows:
            results.append(
                {
                    "crate": nv,
                    "error": "no profile data",
                    "stderr": (read.stderr or proc.stderr)[-400:],
                }
            )
            print(f"{nv}: FAILED {read.stderr[-200:]}", file=sys.stderr)
            continue
        # One rustc process per crate; take the biggest stream if a build script
        # managed to write one too.
        best = max(rows, key=lambda r: r["total_ms"])
        results.append(
            {
                "crate": nv,
                "file": best["file"],
                "total_ms": round(best["total_ms"], 2),
                "rows": best["rows"],
            }
        )
        top = best["rows"][0]
        print(
            f"{nv}: wall {best['total_ms']:.0f} ms, top {top['label']} "
            f"{top['self_ms'] / best['total_ms'] * 100:.1f}%",
            file=sys.stderr,
        )

    payload = {
        "toolchain": lm.rustc_version(),
        "profile": "release (opt-level=3, debuginfo=0)",
        "crates": results,
    }
    if args.merge_into:
        old = lm.read_json(Path(args.merge_into), {"crates": []})
        payload["crates"] = lm.merge_by_key(old.get("crates", []), results)
    Path(args.out).write_text(json.dumps(payload, indent=1))
    print(f"wrote {args.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
