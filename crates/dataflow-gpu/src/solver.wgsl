// One compute dispatch per dataflow round. Every node recomputes its in-set
// from the *previous* round's out-sets (Jacobi, not the CPU's in-place sweep),
// so no invocation reads a value another one is writing. Both schedules reach
// the same least fixed point; they differ only in how many rounds they take,
// and the round count is reported next to every timing.
//
// out[n] = ((gen[n] | union out_old[pred]) & !kill[n]) | gen[n]
// in[n]  =   gen[n] | union out_old[pred]

struct Params {
    nodes: u32,
    // u32 words per set. Always even, so a set occupies exactly the same bytes
    // as the oracle's u64 words and no shifting is needed on either side.
    words: u32,
};

@group(0) @binding(0) var<storage, read> params: Params;
@group(0) @binding(1) var<storage, read> pred_off: array<u32>;
@group(0) @binding(2) var<storage, read> pred_idx: array<u32>;
@group(0) @binding(3) var<storage, read> gen: array<u32>;
@group(0) @binding(4) var<storage, read> kill: array<u32>;
@group(0) @binding(5) var<storage, read> out_old: array<u32>;
@group(0) @binding(6) var<storage, read_write> out_new: array<u32>;
@group(0) @binding(7) var<storage, read_write> in_sets: array<u32>;
@group(0) @binding(8) var<storage, read_write> changed: atomic<u32>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let node = gid.x;
    if (node >= params.nodes) {
        return;
    }
    let w = params.words;
    let base = node * w;

    // in = gen
    for (var i = 0u; i < w; i = i + 1u) {
        in_sets[base + i] = gen[base + i];
    }
    // in |= out_old of every predecessor
    for (var e = pred_off[node]; e < pred_off[node + 1u]; e = e + 1u) {
        let pb = pred_idx[e] * w;
        for (var i = 0u; i < w; i = i + 1u) {
            in_sets[base + i] = in_sets[base + i] | out_old[pb + i];
        }
    }
    // out = (in & !kill) | gen, and note whether anything moved
    var moved = false;
    for (var i = 0u; i < w; i = i + 1u) {
        let v = (in_sets[base + i] & ~kill[base + i]) | gen[base + i];
        if (v != out_old[base + i]) {
            moved = true;
        }
        out_new[base + i] = v;
    }
    if (moved) {
        atomicStore(&changed, 1u);
    }
}
