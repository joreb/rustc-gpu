# M2: the kernel on rented hardware, and why there is no GPU number

The `wgpu` kernel exists, is bit-identical to the CPU oracle, and was run on a
rented GPU. No hardware Vulkan device could be opened there, so **the kernel has
never been timed on a GPU**. What this page reports instead is the measured cost
of the path around the kernel — upload, one submission and one host sync per
round, read-back — because that is the part that decides the question at MIR
sizes, and it was measured on the machine the kernel was rented for.

## What was rented

| | |
|---|---|
| Provider | RunPod, secure cloud, `EU-RO-1` |
| GPU | 1x NVIDIA RTX 2000 Ada Generation, 16 GB, driver `595.112.13` |
| Image | `nvidia/cuda:12.8.1-devel-ubuntu24.04`, `NVIDIA_DRIVER_CAPABILITIES=all` |
| Price | $0.24/hr compute + $0.10/GB-month for a 30 GB container disk |
| Lifetime | 38 minutes, terminated by `pod-action terminate`, nothing left running |
| Cost | about $0.16 (38 min at $0.24/hr plus the disk) |

Code arrived by `git clone` of branch `m1-profile-and-bench` inside the pod;
`scripts/pod-setup.sh` installed the Vulkan loader, built the kernel and ran it.
The MCP has no file transfer, so results came back through stdout and are
reproduced here verbatim where they matter.

## Result: no hardware adapter

```
$ vulkaninfo --summary
deviceName = llvmpipe (LLVM 20.1.2, 256 bits)
driverName = llvmpipe
```

`llvmpipe` is Mesa's software rasteriser — the same CPU-only adapter this
laptop offers. The benchmark printed the adapter name and refused to claim a
speedup:

```
adapter: llvmpipe (LLVM 20.1.2, 256 bits) (Vulkan, Cpu, driver "llvmpipe")
hardware: false  (a false here means every timing below is a CPU number)
speedup: not claimed, the adapter is not hardware
```

The NVIDIA driver's Vulkan ICD is mounted in the container and is found by the
loader, but it cannot initialise:

```
$ VK_LOADER_DEBUG=driver,error vulkaninfo --summary
DRIVER: Searching for ICD drivers named libGLX_nvidia.so.0
ERROR: loader_scanned_icd_add: Could not get 'vkCreateInstance' via
       'vk_icdGetInstanceProcAddr' for ICD libGLX_nvidia.so.0
```

Calling the ICD interface directly pins the failure to the driver, not to
`wgpu`:

```
$ ./t2   # dlopen(libGLX_nvidia.so.0); vk_icdNegotiateLoaderICDInterfaceVersion
h=0x5e27353372e0 err=(null)
ask 3 -> ret -3 ver 3        # -3 = VK_ERROR_INITIALIZATION_FAILED, every version
ask 4 -> ret -3 ver 4
```

`LD_DEBUG=libs` names the symbol the driver needs and does not have in this
process:

```
libnvidia-glcore.so.595.112.13: error: symbol lookup error: undefined symbol:
    miCreateDefColormap (fatal)
```

`miCreateDefColormap` is an X server internal exported by no library in the
image; the driver's GLX vendor library expects to be loaded inside an X server.
Replacing `__malloc_hook`-family symbols with a local shim (the other four
undefined symbols) moved the failure to this one and no further. This container
has a working GPU for CUDA — `nvidia-smi` reports the card and `/dev/nvidia*`
are present — and no headless Vulkan device.

## What was measured anyway, on the same machine

`gpu-bench`, one run per row, best wall time of a whole solve. `cpu µs` is
`dataflow-ref`'s round-robin solver on the pod's CPU (48 vCPUs visible, AMD
EPYC 7443); `path µs` is upload, every round and read-back through `wgpu` on the
software adapter. Both columns are CPU time. Rounds are 2 for every row: these
graphs reach their fixed point in two Jacobi rounds.

| fixture | nodes | facts | cpu µs | path µs | H2D KB | D2H KB |
|---|---:|---:|---:|---:|---:|---:|
| rayon/plumbing_bridge_unindexed | 8 | 6 | 1.8 | 52999.9 | 0.2 | 0.2 |
| bytes/bytes_mut_release_shared | 10 | 30 | 3.2 | 994.4 | 0.2 | 0.2 |
| num-traits/integer_decode_f64 | 13 | 25 | 1.9 | 1160.3 | 0.3 | 0.2 |
| proc-macro2/backslash_x_char | 19 | 15 | 4.0 | 1235.5 | 0.5 | 0.3 |
| proc-macro2/ident | 26 | 46 | 4.2 | 1166.1 | 0.7 | 0.4 |
| syn/parse_nested_meta | 30 | 24 | 4.8 | 1227.7 | 0.8 | 0.5 |
| rayon/bridge_unindexed_producer_consumer | 50 | 54 | 7.5 | 1323.2 | 1.3 | 0.8 |
| syn/parse_expr | 70 | 74 | 10.1 | 1336.4 | 2.9 | 2.2 |
| syn/trailer_expr | 175 | 144 | 26.1 | 1373.9 | 10.1 | 8.2 |
| rayon/partition_in_blocks | 149 | 357 | 24.3 | 1392.8 | 15.3 | 14.0 |
| ryu/f2d | 142 | 252 | 27.4 | 1337.0 | 10.1 | 8.9 |
| syn/ambig_ty | 504 | 550 | 126.3 | 1732.9 | 76.4 | 70.9 |
| synthetic n=64 k=64 | 64 | 64 | 8.5 | 1245.8 | 1.5 | 1.0 |
| synthetic n=512 k=128 | 512 | 128 | 53.0 | 1339.7 | 20.0 | 16.0 |
| synthetic n=4096 k=256 | 4096 | 256 | 779.8 | 2269.2 | 288.0 | 256.0 |
| synthetic n=32768 k=512 | 32768 | 512 | 7371.3 | 75947.5 | 4480.0 | 4096.0 |

The first row is the first solve in the process: the first dispatch makes the
driver compile the pipeline, 53 ms. It is a warm-up artifact and is excluded
from every statement below.

## The number this run does establish

Between 8 and 504 nodes, the path around the kernel costs **1.0 to 1.7 ms
regardless of graph size**. That is not the software rasteriser executing the
shader — llvmpipe's share is in the `kernel µs` column of the JSON, 0.4–0.8 ms —
it is mostly the two host synchronisations, one per round, at roughly 0.4 ms
each, plus buffer creation.

Compare the CPU solver on the same machine: 126 µs on the largest real body, 2 to
27 µs on the rest. So on this evidence:

| | largest real body (504 nodes) | median real body (50 nodes) |
|---|---:|---:|
| CPU solver | 126 µs | 7.5 µs |
| kernel path, hardware not required | 1733 µs | 1323 µs |
| ratio | 13.7x slower | 176x slower |

The floor is a **design** property of this kernel, not of the GPU or the driver:
a Jacobi schedule that checks convergence on the host must block for a round
trip between rounds. A faster GPU lowers the execute time inside the round and
leaves the two blocking syncs untouched. The transfer itself is small — 76 KiB
to the device and 71 KiB back for the largest body, well under a millisecond at
PCIe 4 rates — which matches what `design.md` predicted: transfer does not kill
this, the fixed point being 0.14% of the compile does.

## What is not claimed

- No GPU timing exists. The kernel has never executed on a GPU.
- No speedup, on any fixture, at any size, including the size sweep. The 4096
  and 32768 node synthetics are software-adapter numbers in both columns.
- The differential test was not re-run on the pod. It passed on this laptop's
  llvmpipe adapter (`matches_the_oracle_bit_for_bit`, in-sets and out-sets equal
  to `dataflow-ref` on four graphs from 8 to 120 nodes).

## What a retry must do differently

1. **Probe before building.** A two-minute pod that runs `vulkaninfo --summary`
   and asserts the adapter name is not `llvmpipe`, then stops, costs about $0.01
   and would have saved the 30 minutes of Rust build in this one.
2. **This container lane is closed, not untried.** Two independent failures (the
   loader's `vkCreateInstance` and the ICD's own negotiation, plus the missing X
   server symbol) say the mounted driver cannot serve headless Vulkan. The next
   hardware attempt should either use a pod image that already passes step 1, or
   take the CUDA lane and accept that the result is a CUDA kernel, not this one.
3. **Fix the sync per round before renting again.** Batching 8 rounds per
   submission, or looping to the fixed point on the device behind one atomic
   flag and reading back once, drops the floor from two syncs to two syncs total.
   That is worth doing in a free test on llvmpipe first: the wall-clock difference
   is measurable there, and it is the only change that could make this kernel
   competitive at 500-node sizes.
4. Every number still has to be reported as three separate figures — kernel
   time, bytes across the bus, total wall time — and the claim needs total wall
   time, not kernel time.
