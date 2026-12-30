//! Thin wrapper over `analyzeme` that turns rustc's `${crate}-${pid}.mm_profdata`
//! files into JSON: one row per event label with self time, total time and
//! invocation count.
//!
//! rustc 1.98+ writes self-profile data in measureme's single-file format, so
//! reading it means depending on measureme's reader, which is versioned against
//! the compiler that produced the file. That is why this is a separate tool with
//! a pinned dependency instead of a hand-rolled parser.
//!
//! Usage: profile-reader <dir-with-mm_profdata> [more dirs...]

use analyzeme::ProfilingData;
use std::path::Path;

fn main() {
    let mut failed = false;
    for dir in std::env::args().skip(1) {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("{dir}: {e}");
                failed = true;
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("mm_profdata") {
                continue;
            }
            let stem = Path::new(&path).with_extension("");
            match ProfilingData::new(&stem) {
                Ok(data) => {
                    // Which event kind each label came from: rustc reports the
                    // same vocabulary for passes, queries and generic activity.
                    let mut kinds: std::collections::HashMap<
                        String,
                        std::collections::BTreeSet<String>,
                    > = std::collections::HashMap::new();
                    for ev in data.iter_full() {
                        kinds
                            .entry(ev.label.to_string())
                            .or_default()
                            .insert(ev.event_kind.to_string());
                    }
                    let analysis = data.perform_analysis();
                    let mut rows: Vec<serde_json::Value> = analysis
                        .query_data
                        .iter()
                        .map(|q| {
                            serde_json::json!({
                                "label": q.label,
                                "self_ms": q.self_time.as_secs_f64() * 1e3,
                                "time_ms": q.time.as_secs_f64() * 1e3,
                                "invocations": q.invocation_count,
                                "cache_hits": q.number_of_cache_hits,
                                "cache_misses": q.number_of_cache_misses,
                                "blocked_ms": q.blocked_time.as_secs_f64() * 1e3,
                                "kinds": kinds.get(&q.label).map(|k| k.iter().cloned().collect::<Vec<_>>()).unwrap_or_default(),
                            })
                        })
                        .collect();
                    rows.sort_by(|a, b| {
                        b["self_ms"]
                            .as_f64()
                            .unwrap_or(0.0)
                            .partial_cmp(&a["self_ms"].as_f64().unwrap_or(0.0))
                            .unwrap()
                    });
                    let out = serde_json::json!({
                        "file": path.file_name().and_then(|s| s.to_str()),
                        "total_ms": analysis.total_time.as_secs_f64() * 1e3,
                        "rows": rows,
                    });
                    println!("{}", serde_json::to_string(&out).unwrap());
                }
                Err(e) => {
                    eprintln!("{}: {e}", path.display());
                    failed = true;
                }
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
}
