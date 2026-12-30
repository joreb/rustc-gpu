//! GPU against CPU on the same machine, on the same real MIR bodies.
//!
//! ```sh
//! cargo run --release -p dataflow-gpu --bin gpu-bench
//! ```
//!
//! Every row carries the kernel time, the bytes that crossed the bus, and the
//! total. A speedup is only printed for a row where the adapter is real
//! hardware: on a software adapter the same kernel runs on the CPU, so its
//! timing says nothing about a GPU and the column is left empty.
//!
//! `GPU_BENCH_JSON=path` also writes the rows as JSON, for the docs renderer.

// The fixtures are generated into the CPU benchmark's source tree so both
// benchmarks time exactly the same bodies; this includes that file rather than
// keeping a second copy of 1196 blocks in the repository.
#[path = "../../../dataflow-ref/benches/fixtures.rs"]
mod fixtures;

use std::time::Instant;

use dataflow_gpu::GpuSolver;
use dataflow_ref::{solve_round_robin, BitSet, Cfg};

/// xorshift64*, identical to the CPU benchmark so both see the same sets.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn build(label: &str, seed: u64, succ: &[&[u32]], universe: usize) -> Cfg {
    let _ = label;
    let mut rng = Rng(seed | 1);
    let universe = universe.max(4);
    let n = succ.len();
    let mut gen = Vec::with_capacity(n);
    let mut kill = Vec::with_capacity(n);
    for _ in 0..n {
        let mut g = BitSet::new(universe);
        let mut k = BitSet::new(universe);
        g.insert(rng.below(universe as u64) as u32);
        if rng.below(4) == 0 {
            g.insert(rng.below(universe as u64) as u32);
        }
        k.insert(rng.below(universe as u64) as u32);
        gen.push(g);
        kill.push(k);
    }
    Cfg::new(succ.iter().map(|s| s.to_vec()).collect(), gen, kill)
}

/// One synthetic straight-line-ish graph, for the size sweep.
fn synthetic(n: usize, universe: usize, seed: u64) -> Cfg {
    let mut rng = Rng(seed | 1);
    let succ: Vec<Vec<u32>> = (0..n)
        .map(|i| {
            let mut out = Vec::new();
            if i + 1 < n {
                out.push((i + 1) as u32);
            }
            if rng.below(3) == 0 {
                out.push(rng.below(n as u64) as u32);
            }
            out
        })
        .collect();
    let mut gen = Vec::with_capacity(n);
    let mut kill = Vec::with_capacity(n);
    for _ in 0..n {
        let mut g = BitSet::new(universe);
        let mut k = BitSet::new(universe);
        g.insert(rng.below(universe as u64) as u32);
        k.insert(rng.below(universe as u64) as u32);
        gen.push(g);
        kill.push(k);
    }
    Cfg::new(succ, gen, kill)
}

fn best_cpu(cfg: &Cfg, runs: usize) -> (f64, usize) {
    let mut best = f64::INFINITY;
    let mut rounds = 0;
    for _ in 0..runs {
        let t = Instant::now();
        let s = solve_round_robin(cfg);
        best = best.min(t.elapsed().as_secs_f64() * 1e6);
        rounds = s.rounds;
    }
    (best, rounds)
}

struct Row {
    label: String,
    nodes: usize,
    universe: usize,
    cpu_us: f64,
    cpu_rounds: usize,
    gpu_us: f64,
    gpu_rounds: u32,
    kernel_us: Option<f64>,
    h2d: u64,
    d2h: u64,
    hardware: bool,
}

impl Row {
    fn speedup(&self) -> Option<f64> {
        (self.hardware && self.gpu_us > 0.0).then(|| self.cpu_us / self.gpu_us)
    }
}

fn main() {
    let runs: usize = std::env::var("GPU_BENCH_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);

    let solver = match GpuSolver::new() {
        Ok(s) => s,
        Err(e) => {
            println!("no wgpu adapter: {e}");
            println!("nothing measured; this is not a benchmark result");
            return;
        }
    };
    let info = &solver.info;
    println!(
        "adapter: {} ({}, {}, driver {:?})",
        info.name, info.backend, info.device_type, info.driver
    );
    println!(
        "hardware: {}  (a false here means every timing below is a CPU number)",
        info.is_hardware
    );
    println!(
        "runs per row: {runs}; gpu total is the best wall time of a whole solve, upload and read-back included"
    );
    println!();

    let mut rows: Vec<Row> = Vec::new();
    for f in fixtures::FIXTURES {
        let cfg = build(f.label, f.seed, f.succ, f.universe);
        let (cpu_us, cpu_rounds) = best_cpu(&cfg, runs);

        let mut gpu_us = f64::INFINITY;
        let mut kernel_us = None;
        let mut stats = Default::default();
        for _ in 0..runs {
            let run = solver.solve(&cfg);
            if run.stats.total_ms * 1e3 < gpu_us {
                gpu_us = run.stats.total_ms * 1e3;
                kernel_us = run.stats.kernel_ns.map(|ns| ns as f64 / 1e3);
                stats = run.stats;
            }
        }
        rows.push(Row {
            label: f.label.to_string(),
            nodes: cfg.len(),
            universe: cfg.universe(),
            cpu_us,
            cpu_rounds,
            gpu_us,
            gpu_rounds: stats.rounds,
            kernel_us,
            h2d: stats.h2d_bytes,
            d2h: stats.d2h_bytes,
            hardware: info.is_hardware,
        });
    }

    // Size sweep: the crossover is the only place a kernel can win.
    for (n, k) in [(64usize, 64usize), (512, 128), (4096, 256), (32768, 512)] {
        let cfg = synthetic(n, k, 0x1234_5678 + n as u64);
        let (cpu_us, cpu_rounds) = best_cpu(&cfg, runs);
        let mut gpu_us = f64::INFINITY;
        let mut kernel_us = None;
        let mut stats = Default::default();
        for _ in 0..runs {
            let run = solver.solve(&cfg);
            if run.stats.total_ms * 1e3 < gpu_us {
                gpu_us = run.stats.total_ms * 1e3;
                kernel_us = run.stats.kernel_ns.map(|ns| ns as f64 / 1e3);
                stats = run.stats;
            }
        }
        rows.push(Row {
            label: format!("synthetic n={n} k={k}"),
            nodes: n,
            universe: k,
            cpu_us,
            cpu_rounds,
            gpu_us,
            gpu_rounds: stats.rounds,
            kernel_us,
            h2d: stats.h2d_bytes,
            d2h: stats.d2h_bytes,
            hardware: info.is_hardware,
        });
    }

    println!(
        "{:<44} {:>7} {:>6} {:>9} {:>9} {:>8} {:>9} {:>8} {:>6} {:>8}",
        "fixture",
        "nodes",
        "facts",
        "cpu µs",
        "gpu µs",
        "kernel µs",
        "H2D KB",
        "D2H KB",
        "sweeps",
        "rounds"
    );
    for r in &rows {
        println!(
            "{:<44} {:>7} {:>6} {:>9.1} {:>9.1} {:>8} {:>9.1} {:>8.1} {:>6} {:>8}",
            r.label,
            r.nodes,
            r.universe,
            r.cpu_us,
            r.gpu_us,
            r.kernel_us.map_or("-".to_string(), |k| format!("{k:.1}")),
            r.h2d as f64 / 1024.0,
            r.d2h as f64 / 1024.0,
            r.cpu_rounds,
            r.gpu_rounds
        );
    }
    println!();
    match rows.first().and_then(Row::speedup) {
        Some(s) => println!("speedup including transfer, first row: {s:.2}x"),
        None => println!("speedup: not claimed, the adapter is not hardware"),
    }

    if let Some(path) = std::env::var_os("GPU_BENCH_JSON") {
        let items: Vec<String> = rows
            .iter()
            .map(|r| {
                format!(
                    "{{\"label\":{:?},\"nodes\":{},\"universe\":{},\"cpu_us\":{:.3},\"gpu_us\":{:.3},\"kernel_us\":{},\"h2d_bytes\":{},\"d2h_bytes\":{},\"cpu_rounds\":{},\"gpu_rounds\":{},\"hardware\":{}}}",
                    r.label,
                    r.nodes,
                    r.universe,
                    r.cpu_us,
                    r.gpu_us,
                    r.kernel_us.map_or("null".to_string(), |k| format!("{k:.3}")),
                    r.h2d,
                    r.d2h,
                    r.cpu_rounds,
                    r.gpu_rounds,
                    r.hardware
                )
            })
            .collect();
        let doc = format!(
            "{{\"adapter\":{:?},\"backend\":{:?},\"device_type\":{:?},\"driver\":{:?},\"hardware\":{},\"rows\":[{}]}}",
            info.name,
            info.backend,
            info.device_type,
            info.driver,
            info.is_hardware,
            items.join(",")
        );
        if let Err(e) = std::fs::write(&path, doc) {
            eprintln!("could not write {}: {e}", path.to_string_lossy());
        }
    }
}
