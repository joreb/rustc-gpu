# M1: where rustc actually spends its time

Measured on the machine below, with a stock compiler and no fork.

```
rustc 1.99.1 (58cf8f9c3 2026-10-13)
binary: rustc
commit-hash: 58cf8f9c35b355199727627d07ae34a4e2846d67
commit-date: 2026-10-13
host: x86_64-unknown-linux-gnu
release: 1.99.1
LLVM version: 23.1.1
profile: release (opt-level=3, debuginfo=0)
```

- CPU: 8 hardware threads, 7.7 GiB RAM
- GPU present on the machine: NVIDIA GeForce GTX 1050, 4096 MiB, 576.80
- GPU visible to `wgpu`: none. It enumerates only `llvmpipe`, a software
  renderer on the CPU, so no wgpu number from this box is a GPU number.
- OS: Linux-6.18.58.1-microsoft-standard-WSL2-x86_64-with-glibc2.43
- Crates measured: 20 of 20 attempted, 311.1 s of rustc wall time, 70755 MIR basic blocks

Method: each crate is built alone with
`cargo rustc --release --lib -- -Zself-profile=DIR`. The compiler is
stock; the unstable flag is unlocked with `RUSTC_BOOTSTRAP=1` for that one
invocation, so no nightly toolchain and no patched rustc are involved.
Self time is a pass's inclusive time minus everything it called, so a
pass is not credited with its callees. Share is self time over the whole
rustc run.

## The answer to the project's question

`rustc` already times the borrow checker's dataflow problems separately, so
this needs no inference. The four dense bitset problems that a GPU kernel
would replace are these, per crate:

| crate | `mir_borrowck` (ms) | of which dataflow (ms) | dataflow share of the whole compile |
|---|---:|---:|---:|
| thiserror-2.0.21 | 3.0 | 0.14 | 0.071% |
| unicode-ident-1.0.27 | 19.0 | 0.16 | 0.061% |
| once_cell-1.21.4 | 52.6 | 2.97 | 0.305% |
| log-0.4.35 | 38.3 | 3.32 | 0.319% |
| hashbrown-0.16.1 | 103.9 | 6.13 | 0.531% |
| itoa-1.0.19 | 33.9 | 1.95 | 0.146% |
| ryu-1.0.23 | 22.6 | 1.68 | 0.089% |
| bytes-1.12.2 | 321.0 | 18.17 | 0.422% |
| anyhow-1.0.105 | 58.6 | 5.38 | 0.117% |
| tokio-1.55.0 | 219.8 | 4.33 | 0.080% |
| num-traits-0.2.19 | 376.2 | 35.65 | 0.618% |
| indexmap-2.15.0 | 505.2 | 32.63 | 0.455% |
| quote-1.0.47 | 220.8 | 26.86 | 0.306% |
| memchr-2.8.4 | 444.3 | 31.95 | 0.246% |
| rayon-1.12.0 | 1526.4 | 89.03 | 0.466% |
| proc-macro2-1.0.112 | 302.5 | 21.25 | 0.069% |
| regex-1.13.2 | 312.2 | 14.05 | 0.036% |
| serde_json-1.0.157 | 901.9 | 54.29 | 0.124% |
| syn-2.0.119 | 279.3 | 21.14 | 0.045% |
| regex-syntax-0.8.12 | 1231.0 | 61.10 | 0.081% |

Median dataflow share of a whole compile: **0.135%** (max 0.618%).
Median `mir_borrowck` share, including its non-dataflow work: **2.98%**.

That is the number the bet stands or falls on. A GPU pass at this share
removes at most that fraction of compile time even if the kernel takes
zero time, and it cannot: the bitsets have to be built, copied and read
back. The kernel is not started, and M2 is deferred with the threshold
written down in the design notes.

## Compiler phases by median share of wall time

`GenericActivity` events: this rustc reports its phases, including LLVM
sub-phases and the borrow checker's internal timers, in that kind. Queries
are excluded, `mir_borrowck` is quoted above because rustc models it as a
query.

| phase | median share | max share | data shape | GPU fit | why |
|---|---:|---:|---|---|---|
| `finish_ongoing_codegen` | 9.30% | 27.10% | waiting on codegen workers | no | not work |
| `LLVM_module_optimize` | 9.04% | 22.54% | LLVM IR in-process | no | inside LLVM |
| `LLVM_thinlto` | 7.76% | 16.53% | ThinLTO over LLVM IR | no | inside LLVM |
| `LLVM_module_codegen_emit_obj` | 6.05% | 21.58% | serialising object files | no | I/O bound |
| `LLVM_passes` | 5.23% | 13.10% | LLVM IR, its own sequential pass pipeline | no | third-party code that owns its IR |
| `LLVM_lto_optimize` | 4.56% | 29.24% | whole-program LLVM IR | no | inside LLVM |
| `expand_crate` | 1.32% | 4.03% | macro expansion over token trees | no | symbolic, allocation heavy, branchy |
| `generate_crate_metadata` | 0.86% | 3.04% | serialising crate metadata | no | I/O and encoding |
| `codegen_module` | 0.77% | 7.32% | MIR to LLVM IR, per item | no | IR building and allocation, one item at a time |
| `late_resolve_crate` | 0.67% | 2.38% | name resolution over the crate | no | hash lookups and string work |
| `mir_pass_inline` | 0.61% | 2.71% | per-body MIR rewriting pass | no | allocation and CFG surgery over small bodies |
| `mir_pass_g_v_n` | 0.36% | 1.31% | per-body MIR rewriting pass | no | allocation and CFG surgery over small bodies |
| `self_profile_alloc_query_strings` | 0.35% | 1.36% | profiling bookkeeping itself | no | harness overhead |
| `metadata_decode_entry_optimized_mir` | 0.31% | 7.46% | decoding crate metadata | no | deserialisation, pointer chasing |
| `codegen_module_optimize` | 0.30% | 2.31% | MIR to LLVM IR, per item | no | IR building and allocation, one item at a time |
| `compute_debuginfo_type_name` | 0.30% | 0.58% | building debuginfo names | no | string formatting |
| `mir_pass_reference_propagation` | 0.29% | 1.22% | per-body MIR rewriting pass | no | allocation and CFG surgery over small bodies |
| `codegen_module_perform_lto` | 0.25% | 1.90% | MIR to LLVM IR, per item | no | IR building and allocation, one item at a time |
| `mir_pass_elaborate_drops` | 0.23% | 0.96% | per-body MIR rewriting pass | no | allocation and CFG surgery over small bodies |
| `metadata_decode_entry_attrs_for_def` | 0.21% | 2.71% | decoding crate metadata | no | deserialisation, pointer chasing |
| `mir_pass_known_panics_lint` | 0.19% | 0.91% | per-body MIR rewriting pass | no | allocation and CFG surgery over small bodies |
| `codegen_crate` | 0.17% | 4.87% | whole-crate orchestration | no | not a kernel |

Shares are per pass and do not sum to 100%: work runs on several threads,
and phases below 0.05% are cut from this table.

## MIR size per crate

From `-Zunpretty=mir` and `-Zunpretty=mir-cfg` on the same builds. Blocks
and locals are per function body; `edges/node` is the real CFG out-degree,
which decides how much of a dataflow round is a single node's word work.

| crate | functions | blocks | p50 | p90 | max | p50 locals | edges/node |
|---|---:|---:|---:|---:|---:|---:|---:|
| syn-2.0.119 | 1387 | 12312 | 4 | 17 | 504 | 3 | 1.274 |
| rayon-1.12.0 | 1758 | 10789 | 2 | 14 | 149 | 5 | 1.141 |
| regex-syntax-0.8.12 | 867 | 10051 | 5 | 27 | 237 | 5 | 1.321 |
| serde_json-1.0.157 | 1003 | 6634 | 2 | 15 | 124 | 5 | 1.196 |
| num-traits-0.2.19 | 1793 | 6590 | 2 | 7 | 116 | 4 | 0.894 |
| bytes-1.12.2 | 775 | 3924 | 3 | 15 | 120 | 12 | 0.924 |
| indexmap-2.15.0 | 861 | 3851 | 3 | 9 | 40 | 13 | 0.936 |
| hashbrown-0.16.1 | 676 | 3471 | 3 | 11 | 52 | 3 | 0.984 |
| memchr-2.8.4 | 546 | 3286 | 2 | 10 | 102 | 3 | 0.991 |
| proc-macro2-1.0.112 | 421 | 3259 | 5 | 16 | 75 | 13 | 1.162 |
| regex-1.13.2 | 380 | 1551 | 2 | 7 | 82 | 1 | 0.929 |
| tokio-1.55.0 | 211 | 881 | 3 | 6 | 41 | 4 | 0.915 |
| ryu-1.0.23 | 42 | 841 | 7 | 40 | 142 | 13 | 1.087 |
| quote-1.0.47 | 185 | 836 | 3 | 7 | 26 | 7 | 0.842 |
| anyhow-1.0.105 | 113 | 772 | 3 | 14 | 83 | 7 | 1.088 |
| once_cell-1.21.4 | 124 | 700 | 4 | 12 | 28 | 9 | 0.994 |
| itoa-1.0.19 | 44 | 593 | 3 | 58 | 68 | 17 | 0.981 |
| log-0.4.35 | 94 | 365 | 2 | 8 | 26 | 9 | 0.953 |
| unicode-ident-1.0.27 | 2 | 40 | 20 | 20 | 20 | 46 | 1.0 |
| thiserror-2.0.21 | 4 | 9 | 2 | 3 | 3 | 0 | 0.556 |

