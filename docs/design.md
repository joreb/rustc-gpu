# Design

What we will accelerate, what we will not, and how the claim stays checkable.

## Premise

Compiling Rust is a mix of three kinds of work:

1. **Graph and dataflow analysis** over MIR: dense bitsets, monotone fixed
   points, no branching inside a round. GPU-shaped.
2. **Search and matching**: trait candidate selection, method resolution.
   Wide scans over thousands of items, little arithmetic. Potentially
   GPU-shaped if the index fits in memory.
3. **Symbolic, branchy, allocation-heavy work**: parsing, macro expansion, name
   resolution, LLVM. Not GPU-shaped, and offloading it would be slower.

The project targets (1) first, then measures (2). It refuses (3) on principle.

## Candidate passes, unmeasured and ranked by data shape

| Rank | Pass | Shape | Why it might fit |
|---|---|---|---|
| 1 | MIR borrow-check dataflow (`rustc_borrowck` dataflow) | bitsets over CFG nodes, iterative | Independent per-node word ops, no allocation per step |
| 2 | Trait/impl candidate filtering (`rustc_trait_selection`) | linear scan over impls per obligation | Thousands of predicates evaluated against the same goal |
| 3 | Incremental fingerprinting | bulk byte hashing | Throughput-bound, trivially parallel |
| 4 | Query graph scheduling | graph traversal | Low arithmetic intensity, likely not worth it |

Ranks are hypotheses. M1 exists to convert them into either measurements or
retractions, and a retraction is a result.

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
     │  dataflow-gpu (wgpu)  │  compute kernels, portable backends
     └───────────────────────┘
```

Decisions:

- **Oracle first.** No kernel ships without a differential test against
  `dataflow-ref`, on both hand-written and randomised graphs.
- **Portable kernels.** `wgpu` compute rather than CUDA-only, so the work runs
  on AMD, Intel and Apple GPUs too. A `cuda` feature may exist for tuning, but
  it is not the interface.
- **Offline integration first.** Consume `-Z dump-mir` output rather than
  forking `rustc`. An in-tree driver needs `rustc_private` and nightly, and a
  fork would make the results unmaintainable. In-tree comes only if the offline
  numbers justify it.
- **Report transfer cost.** Every speedup number includes host-to-device and
  device-to-host time. A kernel that is 20× faster but moves 400 MB per
  compilation is a loss, and the README says so.
- **Resident data.** Batching several functions per transfer is the main
  engineering lever; single-function offload will lose.

## Measurement protocol

- Harness: a subset of `rustc-perf` crates, pinned by commit, on one machine
  with the GPU model and driver version recorded.
- Metrics: wall time, kernel time, transfer bytes, and rounds to fixed point.
- Baseline: same `rustc` commit, same flags, `-Zself-profile` for the pass.
- Rule: a speedup claim needs three runs with the spread reported, and the
  whole-compilation number, not just the kernel number.
- Negative results get published with the same prominence. That is the point of
  the project.

## Milestones

| Milestone | Content | Acceptance |
|---|---|---|
| M0 | `dataflow-ref` oracle, random generator, differential tests | 300 random graphs match the naive solver, CI green |
| M1 | Profile `rustc` on 20 crates, rank real hotspots | A table of pass times with the GPU-fit column filled in |
| M2 | `wgpu` kernel for the top pass | Bit-identical to the oracle on all test graphs; speedup reported with transfer |
| M3 | Offline end-to-end driver over `-Z dump-mir` | Compile one crate class with the GPU pass enabled, same output as stock |
| M4 | Public write-up | Numbers, graphs, and the parts that did not work |

## Risks

| Risk | Mitigation |
|---|---|
| Transfer cost swamps the win | Batch per function, keep data resident, measure before claiming |
| The GPU pass is already a small slice of compile time | M1 profiles first; if the slice is 3%, say so and stop |
| `wgpu` overhead on small kernels | Report per-kernel launch cost; only offload above a size threshold |
| Prior art already did this | Reproduce or contradict with published harness and hardware, cite them, do not pretend novelty |
| Nightly-only integration rots | Offline path first; in-tree behind a nightly feature |
