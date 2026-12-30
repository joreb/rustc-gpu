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

Stage M0: the oracle exists, and nothing runs on a GPU yet.

| Component | State |
|---|---|
| `dataflow-ref`: dense bitset fixed-point solver, two solvers, differential tests against a naive set implementation | implemented, tested |
| Random CFG generator for differential testing | implemented |
| Profiling `rustc` to find GPU-shaped hotspots | not started |
| `wgpu` kernel for one dataflow pass | not started |
| Offline driver over `-Z dump-mir` | not started |

Nothing in this repository claims a speedup yet. When there is one, it will
have a number, a graph size and the transfer cost attached.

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

## Prior art

- [HECer/Rust-Compiler-GPU-Accelerated](https://github.com/HECer/Rust-Compiler-GPU-Accelerated),
  an experimental GPU-assisted Rust compiler with RTX 5090 benchmarks, active
  since November 2026. It is the closest work. This project either reproduces
  its findings on separate hardware or reports where they do not hold.
- [Rust-GPU](https://github.com/Rust-GPU) compiles Rust to GPU, which is a
  different problem.
- `rustc_codegen_cranelift` is the precedent for a swappable codegen backend,
  not for GPU offload.

## Build

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

## License

MIT. See [LICENSE](LICENSE).
