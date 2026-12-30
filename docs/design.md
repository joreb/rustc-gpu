# Design

What we will accelerate, what we will not, and how the claim stays checkable.

## Premise

Compiling Rust is a mix of three kinds of work:

1. **Graph and dataflow analysis** over MIR: dense bitsets, monotone fixed
   points, no branching inside a round. The shape a GPU likes.
2. **Search and matching**: trait candidate selection, method resolution.
   Wide scans over thousands of items, little arithmetic.
3. **Symbolic, branchy, allocation-heavy work**: parsing, macro expansion, name
   resolution, LLVM. Not GPU-shaped.

The project assumed (1) was worth offloading and that (2) might be. M1 measured
both. Neither holds at the sizes the compiler actually spends time in.

## What M1 measured

Method and per-crate tables: [m1-profile.md](m1-profile.md). Medians over 20
crates, stock `rustc 1.99.1` (`58cf8f9c3`), `-Zself-profile`, release build.
Shares are self time over the whole compile of that crate.

| Surface | Median share | Max | GPU fit |
|---|---:|---:|---|
| LLVM: optimise, codegen, emit (all `LLVM_*` timers) | 39.7% | 72.6% | no, third-party sequential pipeline |
| `typeck_root`: per-body type checking | 4.5% | 14.6% | no, recursive inference, branchy |
| `mir_borrowck`, the whole pass | 3.0% | 8.0% | no, mostly region inference and statement visiting |
| **of which the four dense dataflow problems** | **0.14%** | **0.62%** | shape yes, size no |
| `evaluate_obligation`: trait selection | 1.15% | 4.2% | no, per-obligation search |
| `expand_crate`: macro expansion | 1.3% | 4.0% | no, symbolic |
| `serialize_query_result`: incremental encoding | <0.01% | <0.01% | no, too small per query |

`rustc` times the four bitset problems itself
(`borrowck_dataflow_borrows`, `..._maybe_inits`, `..._maybe_uninits`,
`..._ever_inits`), so this is not an estimate. The dataflow a kernel would
replace is one part in seven hundred of a compile.

## The CPU baseline a kernel would have to beat

`cargo bench --bench solver` runs both reference solvers over 12 function
bodies taken from real MIR, from 8 to 504 basic blocks, with the body's local
count as the fact universe. Full table in
[bench-baseline.md](bench-baseline.md).

| shape | round-robin | worklist |
|---|---:|---:|
| largest real body measured: 504 blocks, 550-fact universe | 949 µs | 12.7 ms |
| all 12 bodies in one run (1196 blocks) | 958 µs | 14.5 ms |

The largest body's bitsets are about 35 KiB each way, so a transfer at a few
GB/s costs tens of microseconds against a sub-millisecond CPU solve. The
transfer is not what kills this: the fraction of the compile is. Those 949 µs
are spent once per large function body, while LLVM is 40% of the build.

## Retractions

M0 ranked four candidate passes by data shape without measuring them. The
ranking was wrong about magnitude, and this replaces it.

- **Rank 1, borrow-check dataflow: retracted as a target.** The shape is right
  and the size is not. 0.14% median share means an infinitely fast kernel saves
  0.14% of a build, and a real one also pays to build, copy and read back its
  bitsets. Even the optimistic reading, the whole `mir_borrowck` pass at 3.0%,
  does not pay for the plumbing.
- **Rank 2, trait selection: retracted.** `evaluate_obligation` is 1.15% median
  and it is a per-obligation search with early exit, not a wide scan over a flat
  index. Offloading it means moving a branchy workload and its cache.
- **Rank 3, incremental fingerprinting: retracted.** `serialize_query_result`
  did not reach 0.01% on this set. The per-query payloads are bytes, not
  megabytes, so transfer dominates by orders of magnitude.
- **Rank 4, query graph scheduling: confirmed no.** Nothing changed; it was
  never a kernel.
- **What survived: nothing did.** The measured surface has no dense, large,
  transfer-tolerant phase. That is the result the project set out to be willing
  to publish.

## What would change the answer

A pass pays off when its share `s` and kernel speedup `k` satisfy
`s * (1 - 1/k)` of whole-compile time being worth the engineering and the
transfer. The best case, `k = infinity`:

| if a dense pass were this share | best possible whole-compile saving | at a realistic k = 10 |
|---|---:|---:|
| 0.14% (today's dataflow) | 0.14% | 0.13% |
| 1% | 1% | 0.9% |
| 5% | 5% | 4.5% |

M2 starts only when a candidate reaches **5% of wall time** with a dense shape.
Today's candidate is 36 times short. No amount of kernel tuning closes that
gap, so the kernel is deferred rather than written and dressed up.

The kernel was written anyway, to find out what the path around it costs, and
run on one rented GPU: [m2-gpu.md](m2-gpu.md). The answer is a second, harder
limit than the 0.14% share. At MIR sizes a whole solve is 2 to 126 µs of CPU
work, while the kernel's upload, two submissions, two host syncs and read-back
cost 1.0 to 1.7 ms on the same machine — **13x to 176x slower, with the GPU
doing none of the work**. One convergence check per round forces a blocking
round trip, and a faster GPU cannot shorten it. The design change implied
there — several rounds per submission, or the whole fixed point behind one
atomic flag on the device — is the only thing that could put this kernel in the
same decade as the CPU solver, and even then the 5% gate stays unmet.

Two hardware notes, both measured. On this laptop `wgpu` enumerates only
`llvmpipe`, a software renderer on the CPU, so no wgpu timing from this box is a
GPU number. On the rented RTX 2000 Ada the driver's Vulkan ICD is mounted and
found by the loader but cannot initialise headless (`VK_ERROR_INITIALIZATION_FAILED`,
`libnvidia-glcore` wants an X server symbol), so no hardware GPU number exists
from that run either. Any future kernel measurement needs a machine whose
adapter list contains hardware, checked with `vulkaninfo` before anything is
built.

## Architecture

```
            rustc (unmodified)
                 │  -Z dump-mir  (offline mode, M3)
                 ▼
        ┌──────────────────┐
        │  mir-reader      │  parse MIR dump into CFGs
        └────────┬─────────┘
                 ▼
     ┌───────────────────────┐
     │  dataflow-ref (CPU)   │  oracle: correct by construction, tested
     └──────────┬────────────┘
                │ differential test, bit for bit
                ▼
     ┌───────────────────────┐
     │  dataflow-gpu (wgpu)  │  deferred until the M2 gate is met
     └───────────────────────┘
```

Decisions:

- **Oracle first.** No kernel ships without a differential test against
  `dataflow-ref`, on both hand-written and randomised graphs. The oracle is now
  also benchmarked (see below), so a future kernel has a baseline to lose to.
- **Benchmark at real sizes.** `cargo bench` solves control-flow graphs taken
  from real MIR, with the local count of each body as the fact universe, and
  prints rounds to fixed point next to the timings. Invented graphs would have
  made the pass look bigger than it is.
- **Portable kernels.** `wgpu` compute rather than CUDA-only, so the work runs
  on AMD, Intel and Apple GPUs too. A `cuda` feature may exist for tuning, but
  it is not the interface.
- **Offline integration first.** Consume `-Z dump-mir` output rather than
  forking `rustc`. In-tree comes only if the offline numbers justify it, and
  they do not yet.
- **Report transfer cost.** Every speedup number includes host-to-device and
  device-to-host time. A kernel that is 20× faster but moves 400 MB per
  compilation is a loss, and the README says so.

## Measurement protocol

- Harness: 20 crates spanning small, medium and large MIR, pinned by version.
  `scripts/crates-20.txt` lists them; `scripts/self-profile-crates.py` runs them.
- Compiler: stock `rustc 1.99.1`, commit recorded in every report. No fork, no
  nightly, no `rustc_private`. The unstable profiling flag is unlocked per
  invocation with `RUSTC_BOOTSTRAP=1`.
- Machine: 8 hardware threads, 7.5 GiB RAM, GeForce GTX 1050 4 GiB on WSL2.
  Recorded in [m1-profile.md](m1-profile.md).
- Metrics: wall time per crate, self time per pass, share of wall time, and
  rounds to fixed point for the solver.
- Rule: a speedup claim needs three runs with the spread reported, and the
  whole-compilation number, not just the kernel number.
- Negative results get published with the same prominence. This document is
  mostly one.

## Milestones

| Milestone | Content | State |
|---|---|---|
| M0 | `dataflow-ref` oracle, random generator, differential tests | done: 300 random graphs match the naive solver, CI green |
| M1 | Profile `rustc` on 20 crates, rank real hotspots | done: 20 crates measured, table in [m1-profile.md](m1-profile.md) |
| Bench | Criterion benchmark at real MIR sizes, rounds to fixed point | done: `cargo bench`, baseline in [bench-baseline.md](bench-baseline.md) |
| M2 | `wgpu` kernel for the top pass | kernel written and bit-identical to the oracle; timed on a rented GPU, no hardware adapter appeared, and the per-round sync floor is 13x worse than the CPU at MIR sizes: [m2-gpu.md](m2-gpu.md) |
| M3 | Offline end-to-end driver over `-Z dump-mir` | not started; needs a pass worth running |
| M4 | Public write-up | this document plus M1 |

## Risks

| Risk | Mitigation |
|---|---|
| The GPU pass is already a small slice of compile time | Measured first: 0.14%. M2 gated at 5%. |
| Transfer cost swamps the win | Report bytes and total time separately; nothing is claimed that ignores them. |
| `wgpu` overhead on small kernels | Report per-kernel launch cost; only offload above a size threshold. |
| Prior art already did this | Reproduce or contradict with a published harness and hardware, cite them, do not pretend novelty. |
| No hardware GPU adapter on the measurement machine | Stated; no wgpu number from this box is presented as a GPU number. Rented hardware checked before timing, and the failure is published. |
| Nightly-only integration rots | Offline path first; in-tree behind a nightly feature. |
