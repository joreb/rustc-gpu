# Solver baseline on real MIR shapes

`cargo bench --bench solver`, criterion mean estimate, one machine and one
toolchain. A kernel that claims a speedup is a speedup against this.

```
rustc 1.99.1 (58cf8f9c3 2026-10-13)
binary: rustc
commit-hash: 58cf8f9c35b355199727627d07ae34a4e2846d67
commit-date: 2026-10-13
host: x86_64-unknown-linux-gnu
release: 1.99.1
LLVM version: 23.1.1
```

- CPU: 8 hardware threads, 7.7 GiB RAM
- GPU: NVIDIA GeForce GTX 1050, 4096 MiB, 576.80
- OS: Linux-6.18.58.1-microsoft-standard-WSL2-x86_64-with-glibc2.43
- Shapes: real function bodies from real crates. Node and edge structure
  from `-Zunpretty=mir-cfg`, fact universe from the body's local count.
  `gen`/`kill` sets are synthesised at about one fact per node, because loan
  sets are not recoverable from a MIR dump. Rounds are measured, not assumed.

Each timed iteration is a whole `solve` call: it allocates and fills a
fresh solution from the graph, so the figure below is end-to-end solve,
not the inner word loop. That is the number a kernel has to beat after
paying its transfer, and the two have to be compared like for like.

| fixture | nodes | universe | round-robin rounds | worklist visits | round-robin | worklist |
|---|---:|---:|---:|---:|---:|---:|
| bytes/bytes_mut_release_shared | 10 | 30 | 3 | 31 | 3.52 µs | 4.17 µs |
| num-traits/integer_decode_f64 | 13 | 25 | 2 | 94 | 2.90 µs | 10.82 µs |
| proc-macro2/backslash_x_char | 19 | 15 | 4 | 123 | 8.39 µs | 16.68 µs |
| proc-macro2/ident | 26 | 46 | 3 | 248 | 8.83 µs | 28.44 µs |
| rayon/bridge_unindexed_producer_consumer | 50 | 54 | 6 | 589 | 27.56 µs | 113.40 µs |
| rayon/partition_in_blocks | 149 | 357 | 12 | 8700 | 292.79 µs | 1.52 ms |
| rayon/plumbing_bridge_unindexed | 8 | 6 | 3 | 18 | 2.71 µs | 2.23 µs |
| ryu/f2d | 142 | 252 | 3 | 7104 | 118.84 µs | 893.14 µs |
| syn/ambig_ty | 504 | 550 | 8 | 41611 | 949.16 µs | 12.74 ms |
| syn/parse_expr | 70 | 74 | 4 | 1562 | 41.02 µs | 309.24 µs |
| syn/parse_nested_meta | 30 | 24 | 4 | 356 | 11.29 µs | 52.06 µs |
| syn/trailer_expr | 175 | 144 | 5 | 7292 | 121.63 µs | 790.02 µs |
| all fixtures as one batch (round_robin) | 1196 | | | | 958.01 µs | |
| all fixtures as one batch (worklist) | 1196 | | | | 14.45 ms | |

Per-node cost, which is what a kernel has to beat while also paying the
transfer of the bitsets:

| fixture | ns per node, round-robin | ns per node, worklist |
|---|---:|---:|
| bytes/bytes_mut_release_shared | 351.9 | 417.1 |
| num-traits/integer_decode_f64 | 222.7 | 832.3 |
| proc-macro2/backslash_x_char | 441.8 | 877.9 |
| proc-macro2/ident | 339.6 | 1093.8 |
| rayon/bridge_unindexed_producer_consumer | 551.1 | 2268.0 |
| rayon/partition_in_blocks | 1965.1 | 10169.0 |
| rayon/plumbing_bridge_unindexed | 339.1 | 278.5 |
| ryu/f2d | 836.9 | 6289.7 |
| syn/ambig_ty | 1883.3 | 25284.2 |
| syn/parse_expr | 586.0 | 4417.7 |
| syn/parse_nested_meta | 376.3 | 1735.5 |
| syn/trailer_expr | 695.0 | 4514.4 |

Criterion compares against the previous run in the same `CRITERION_HOME`, so
`--save-baseline` can hold this table still while a kernel is developed.

