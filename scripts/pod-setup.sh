#!/usr/bin/env bash
# Runs the wgpu dataflow benchmark inside a CUDA container on a rented GPU
# (written for a RunPod pod). Start the pod with a CUDA image and
# NVIDIA_DRIVER_CAPABILITIES=all, which is what makes the driver's OpenGL and
# Vulkan libraries visible to the container. Then:
#
#   git clone -b m1-profile-and-bench https://github.com/joreb/rustc-gpu
#   cd rustc-gpu && bash scripts/pod-setup.sh
#
# The script refuses to pretend: if no hardware Vulkan device appears, it prints
# that and stops rather than measuring the CPU twice.
set -euo pipefail

TOOLCHAIN="${TOOLCHAIN:-1.99.1}"

echo "== host =="
nvidia-smi --query-gpu=name,memory.total,driver_version --format=csv,noheader || true

echo "== vulkan loader and tools =="
if ! command -v vulkaninfo >/dev/null; then
  apt-get update -qq
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq \
    libvulkan1 vulkan-tools curl git build-essential pkg-config >/dev/null
fi

# The NVIDIA container runtime mounts the driver libraries but not the Vulkan
# ICD file that points the loader at them, so the container has a GPU and no
# Vulkan. Writing the ICD is what closes that gap; the library name is the one
# the driver mounts.
icd=/usr/share/vulkan/icd.d/nvidia_icd.json
if [ ! -f "$icd" ] && [ -f /usr/lib/x86_64-linux-gnu/libGLX_nvidia.so.0 ]; then
  mkdir -p "$(dirname "$icd")"
  cat >"$icd" <<'JSON'
{
  "file_format_version": "1.0.0",
  "ICD": {
    "library_path": "libGLX_nvidia.so.0",
    "api_version": "1.3.0"
  }
}
JSON
fi

echo "== vulkan devices =="
vulkaninfo --summary 2>&1 | sed -n '1,40p' || true

if ! vulkaninfo --summary 2>/dev/null | grep -qiE 'deviceName.*(NVIDIA|AMD|Intel)'; then
  echo
  echo "No hardware Vulkan device. Nothing to measure; not reporting a number."
  exit 2
fi

echo "== rust =="
if ! command -v cargo >/dev/null; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --default-toolchain "$TOOLCHAIN" --profile minimal
fi
# shellcheck disable=SC1091
. "$HOME/.cargo/env"
rustc -Vv

echo "== build =="
cargo build --release -p dataflow-gpu --bin gpu-bench

echo "== run =="
GPU_BENCH_RUNS="${GPU_BENCH_RUNS:-5}" \
GPU_BENCH_JSON="${GPU_BENCH_JSON:-$PWD/gpu-bench.json}" \
  ./target/release/gpu-bench

echo
echo "json at $PWD/gpu-bench.json"
