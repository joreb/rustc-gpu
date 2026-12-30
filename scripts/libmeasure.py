"""Shared helpers for the M1 measurement scripts.

Two things in a published crate break a clean measurement and are handled here:

* `rust-toolchain.toml` inside a crate makes rustup switch toolchains mid-run,
  so every measurement pins one toolchain (M1_TOOLCHAIN) and removes the file.
* an empty `[workspace]` table is appended, so the copy is not claimed as a
  member of this repository's workspace.
"""

import json
import os
import shutil
import subprocess
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
SCRATCH = REPO / "scratch"
REGISTRY = Path.home() / ".cargo" / "registry" / "src"

# Pinned for the whole M1 run; recorded in docs/m1-profile.md.
TOOLCHAIN = os.environ.get("M1_TOOLCHAIN", "1.99.1-x86_64-unknown-linux-gnu")


def find_src(name_version: str) -> Path | None:
    for index in REGISTRY.glob("*/"):
        cand = index / name_version
        if cand.is_dir():
            return cand
    return None


def prepare_crate(name_version: str) -> Path:
    """Copy a registry crate into scratch, minus its toolchain pin."""
    src = find_src(name_version)
    if src is None:
        raise FileNotFoundError(f"{name_version} is not in the registry cache")
    dest = SCRATCH / "crates" / name_version
    if dest.exists():
        shutil.rmtree(dest)
    shutil.copytree(src, dest)
    for junk in ("rust-toolchain.toml", "rust-toolchain"):
        (dest / junk).unlink(missing_ok=True)
    for junk_dir in ("tests", "benches", "fuzz"):
        shutil.rmtree(dest / junk_dir, ignore_errors=True)
    # A copied tree keeps the registry's timestamps, which cargo reads as
    # "already built". Touch the sources so every measurement is a real
    # compile of this crate.
    for path in dest.rglob("*"):
        if path.is_file() or path.is_dir():
            os.utime(path)
    manifest = dest / "Cargo.toml"
    # Manifests are left otherwise intact: some crates include files from
    # examples/ or name dev-dependencies in their feature table, and a stripped
    # copy fails to build for reasons that have nothing to do with the
    # measurement.
    manifest.write_text(manifest.read_text() + "\n[workspace]\n")
    return dest


def rustc_env() -> dict:
    env = dict(os.environ)
    env["RUSTC_BOOTSTRAP"] = "1"
    env["RUSTUP_TOOLCHAIN"] = TOOLCHAIN
    env["CARGO_TARGET_DIR"] = str(SCRATCH / "target")
    return env


def rustc_version() -> str:
    return subprocess.run(
        ["rustc", "-Vv"],
        capture_output=True,
        text=True,
        env=rustc_env(),
    ).stdout.strip()


def cpu_count() -> int:
    return os.cpu_count() or 0


def ram_gib() -> float:
    try:
        info = Path("/proc/meminfo").read_text()
        for line in info.splitlines():
            if line.startswith("MemTotal:"):
                return round(int(line.split()[1]) / 1024 / 1024, 1)
    except OSError:
        pass
    return 0.0


def gpu_model() -> str:
    try:
        out = subprocess.run(
            [
                "nvidia-smi",
                "--query-gpu=name,memory.total,driver_version",
                "--format=csv,noheader",
            ],
            capture_output=True,
            text=True,
            timeout=20,
        ).stdout.strip()
        if out:
            return out
    except (OSError, subprocess.SubprocessError):
        pass
    return "no nvidia-smi; not detected"


def read_json(path: Path, default: dict) -> dict:
    return json.loads(path.read_text()) if path.exists() else default


def merge_by_key(old: list[dict], new: list[dict], key: str = "crate") -> list[dict]:
    """Keep old records, replace the ones this run measured, keep file order."""
    fresh = {r[key]: r for r in new}
    merged = [fresh.pop(r[key], r) for r in old]
    merged.extend(fresh.values())
    return merged
