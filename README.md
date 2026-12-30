# rustc-gpu

**GPU-accelerated compilation for Rust, measured honestly.**

Compilation is mostly graph work and bitset arithmetic, which is the shape a
GPU likes. It is also branchy, pointer-chasing and allocation-heavy, which is
the shape a GPU hates. This project exists to find out which parts of `rustc`
are on the right side of that line, and to publish the numbers whether they
flatter the idea or not.

It is **not** [Rust-GPU](https://github.com/Rust-GPU) (that project compiles
Rust *to* GPU targets). This one uses the GPU to compile Rust *faster*.

## Status

Stage M1: measured, and the answer is no for the pass we expected.

| Component | State |
|---|---|
| `dataflow-ref`: dense bitset fixed-point solver, two solvers, differential tests against a naive set implementation | implemented, tested |
| Random CFG generator for differential testing | implemented |
| Criterion benchmark on real MIR shapes, rounds to fixed point | implemented, [baseline](docs/bench-baseline.md) |
| Profiling `rustc` on 20 crates with `-Zself-profile` | done, [table](docs/m1-profile.md) |
| `wgpu` kernel for one dataflow pass | implemented, bit-identical to the oracle; [run on a rented GPU](docs/m2-gpu.md) found no hardware adapter, and the per-round sync floor loses to the CPU by 13x at MIR sizes |
| Offline driver over `-Z dump-mir` | not started |
| GPU reachable from `wgpu` on the measurement machine | none: only a software adapter here, and the rented pod's driver ICD will not initialise headless ([details](docs/m2-gpu.md)) |

The headline number, and the reason this does not become a compiler patch: the
four dense bitset dataflow problems in the borrow checker are **0.14% of a
compile**, median over 20 crates, max 0.62%. An infinitely fast kernel there
saves 0.14% of a build while still paying the transfer. The design notes say
what would change that, and nothing in the measurement does.

There is a kernel, and it is checked bit for bit against the CPU solver, because
the claim "we could accelerate this" is worth nothing without that check. It ran
on a rented RTX 2000 Ada; the driver's Vulkan device would not open headless, so
the number it produced is a CPU number, and it is 13x to 176x *worse* than the
solver it replaces, because a host convergence check per round costs about
0.4 ms on a graph whose whole solve is 7 µs. Both facts are in
[m2-gpu.md](docs/m2-gpu.md).

## Why a CPU reference first

A GPU port that cannot be checked against the CPU implementation is an anecdote.
So the first crate is the boring one: a dense bitset solver over a control-flow
graph that is obviously correct, plus 300 randomised graphs checked against a
`Vec<Vec<bool>>` oracle. Every kernel later must match it bit for bit, and the
test suite says so.

```rust
use dataflow_ref::{Cfg, BitSet, solve_round_robin};

// in[n] = gen[n] ∪ ⋃ out[pred], out[n] = in[n] \ kill[n]
let cfg = /* built from succ, gen, kill sets */;
let solution = solve_round_robin(&cfg);
println!("{} rounds, {} nodes", solution.rounds, cfg.len());
```

## The bet

The borrow checker's dataflow is a forward may-analysis over dense bitsets:
`n` independent word operations per round, no branching, no allocation. That is
a memory-bound kernel, and a mid-range GPU has far more memory bandwidth than a
CPU. Whether the win survives the PCIe transfer is the entire question, and it
is answerable with one benchmark.

It has now been answered for this compiler: the pass is too small a slice of
the build for the transfer to matter either way. See
[docs/design.md](docs/design.md) and [docs/m1-profile.md](docs/m1-profile.md).

## Prior art

- [HECer/Rust-Compiler-GPU-Accelerated](https://github.com/HECer/Rust-Compiler-GPU-Accelerated),
  an experimental GPU-assisted Rust compiler with RTX 5090 benchmarks, active
  since November 2026. It is the closest work. This project either reproduces
  its findings on separate hardware or reports where they do not hold.
- [danusha2345/gpurustc](https://github.com/danusha2345/gpurustc), a
  `RUSTC_WRAPPER` that lexes Rust on CUDA and codegens a supported subset of MIR
  to x86-64 on the GPU. Its own README claims large throughput multiples on
  synthetic function sets and offloads 12 to 628 functions per real repository,
  falling back to `rustc` for the rest. Those are its claims, not measurements
  made here; the scope differs from this project, which asks whether a whole
  compile gets faster, not how fast a kernel can process functions it was
  handed.
- [Rust-GPU](https://github.com/Rust-GPU) compiles Rust to GPU, which is a
  different problem.
- `rustc_codegen_cranelift` is the precedent for a swappable codegen backend,
  not for GPU offload.

## Build

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo bench --bench solver     # solver timings on real MIR shapes
```

Measurement scripts, for reproducing the profile table:

```sh
cargo build --release -p profile-reader
python3 scripts/collect-mir-shapes.py      # MIR sizes per crate
python3 scripts/self-profile-crates.py     # pass times per crate
python3 scripts/render-m1-profile.py       # docs/m1-profile.md
```

## License

MIT. See [LICENSE](LICENSE).
