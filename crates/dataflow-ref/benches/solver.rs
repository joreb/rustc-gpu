//! Criterion benchmarks for the two reference solvers, on control-flow graphs
//! taken from real MIR.
//!
//! Every graph here is a real function body from a real crate: the nodes and
//! edges come from `rustc -Zunpretty=mir-cfg`, and `universe` is that body's
//! local count, which is the number of facts a borrow-check dataflow problem
//! carries (one bit per local or per loan). The `gen` and `kill` sets are
//! synthesised, because loan sets are not recoverable from a MIR dump; density
//! is about one fact per node, which is what a typical MIR statement moves or
//! borrows.
//!
//! Rounds to fixed point are printed before the timings and written to
//! `target/criterion/rounds.json`, so a time number always travels with the
//! work it took.
//!
//! `cargo bench` runs everything. `cargo bench -- --save-baseline before-kernel`
//! keeps a named baseline to compare a future kernel against.

mod fixtures;

use criterion::{BenchmarkId, Criterion, Throughput};
use dataflow_ref::{solve_round_robin, solve_worklist, BitSet, Cfg};
use std::io::Write;

/// xorshift64*, so the synthesised fact sets are identical on every run and on
/// every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn build(f: &fixtures::Fixture) -> Cfg {
    let mut rng = Rng(f.seed | 1);
    let universe = f.universe.max(4);
    let n = f.succ.len();
    let mut gen = Vec::with_capacity(n);
    let mut kill = Vec::with_capacity(n);
    for _ in 0..n {
        let mut g = BitSet::new(universe);
        let mut k = BitSet::new(universe);
        // ~1 fact per node in each direction: sparse sets, as in real MIR.
        g.insert(rng.below(universe as u64) as u32);
        if rng.below(4) == 0 {
            g.insert(rng.below(universe as u64) as u32);
        }
        k.insert(rng.below(universe as u64) as u32);
        gen.push(g);
        kill.push(k);
    }
    let succ: Vec<Vec<u32>> = f.succ.iter().map(|tos| tos.to_vec()).collect();
    Cfg::new(succ, gen, kill)
}

fn shapes(cfgs: &[(&fixtures::Fixture, Cfg)]) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for (f, cfg) in cfgs {
        let rr = solve_round_robin(cfg);
        let wl = solve_worklist(cfg);
        assert_eq!(rr.in_sets, wl.in_sets, "{}: solvers disagree", f.label);
        map.insert(
            f.label.to_string(),
            serde_json::json!({
                "nodes": cfg.len(),
                "universe": cfg.universe(),
                "edges": (0..cfg.len()).map(|n| cfg.succ(n).len()).sum::<usize>(),
                "round_robin_rounds": rr.rounds,
                // The worklist counts one per node visit, not per full pass.
                "worklist_visits": wl.rounds,
            }),
        );
    }
    serde_json::Value::Object(map)
}

fn main() {
    let cfgs: Vec<(&'static fixtures::Fixture, Cfg)> = fixtures::FIXTURES
        .iter()
        .map(|f| (f, build(f)))
        .collect();

    assert!(!cfgs.is_empty(), "no fixtures; run scripts/gen-bench-fixtures.py");

    println!("\nrounds to fixed point, over real MIR shapes:");
    println!(
        "{:<38} {:>6} {:>9} {:>9} {:>7}",
        "fixture", "nodes", "universe", "rr_rounds", "wl_visits"
    );
    let mut total_blocks = 0;
    let rounds = shapes(&cfgs);
    for (f, cfg) in &cfgs {
        let r = &rounds[f.label];
        total_blocks += cfg.len();
        println!(
            "{:<38} {:>6} {:>9} {:>9} {:>7}",
            f.label,
            r["nodes"],
            r["universe"],
            r["round_robin_rounds"],
            r["worklist_visits"]
        );
    }
    println!("{:<38} {:>6} total nodes\n", "batch (all fixtures)", total_blocks);

    if let Some(dir) = std::env::var_os("CRITERION_HOME") {
        let mut path = std::path::PathBuf::from(dir);
        path.push("rounds.json");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut fh) = std::fs::File::create(&path) {
            let _ = fh.write_all(rounds.to_string().as_bytes());
        }
    }

    let mut c = Criterion::default()
        .sample_size(30)
        .configure_from_args();

    for (name, solve) in [
        (
            "round_robin",
            solve_round_robin as fn(&Cfg) -> dataflow_ref::Solution,
        ),
        ("worklist", solve_worklist as fn(&Cfg) -> dataflow_ref::Solution),
    ] {
        let mut group = c.benchmark_group(name);
        for (f, cfg) in &cfgs {
            group.throughput(Throughput::Elements(cfg.len() as u64));
            group.bench_with_input(
                BenchmarkId::new(f.label, format!("n={},k={}", cfg.len(), cfg.universe())),
                cfg,
                |b, cfg| b.iter(|| solve(cfg)),
            );
        }
        group.finish();
    }

    // One crate's worth of bodies in a single timed run: the unit a resident
    // GPU batch would actually receive.
    let mut group = c.benchmark_group("crate_batch");
    group.throughput(Throughput::Elements(total_blocks as u64));
    group.bench_function("round_robin", |b| {
        b.iter(|| {
            for (_, cfg) in &cfgs {
                std::hint::black_box(solve_round_robin(cfg));
            }
        })
    });
    group.bench_function("worklist", |b| {
        b.iter(|| {
            for (_, cfg) in &cfgs {
                std::hint::black_box(solve_worklist(cfg));
            }
        })
    });
    group.finish();

    c.final_summary();
}
