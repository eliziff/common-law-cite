use legal_citations::{extract, Options, Tier};
use legal_citations_data as _;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

#[derive(Deserialize)]
struct Document {
    id: String,
    corpus_path: String,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    source_url: Option<String>,
}

#[derive(Deserialize)]
struct Label {
    doc: String,
}

fn is_restricted(doc: &Document) -> bool {
    let lic = doc.license.as_deref().unwrap_or("").to_ascii_lowercase();
    let url = doc.source_url.as_deref().unwrap_or("").to_ascii_lowercase();
    ["by-nc", "nc-nd", "non-commercial", "open justice"].iter().any(|k| lic.contains(k))
        || ["caselaw.nationalarchives.gov.uk", "catribunal.org.uk", "alrc.gov.au"].iter().any(|k| url.contains(k))
}

fn benchmark(
    label: &str, jurisdictions: &[&str], limit: usize, rounds: usize,
    tier: Tier, exclude_restricted: bool, threads: usize,
) -> (usize, f64, usize, f64, f64) {
    let root = Path::new("benchmarks/public");
    let mut docs = Vec::new();
    for &jur in jurisdictions {
        let manifest = fs::read_to_string(root.join(format!("manifests/{jur}.jsonl"))).unwrap();
        let gold = fs::read_to_string(root.join(format!("gold/version3/{jur}.jsonl"))).unwrap();
        let rows: HashMap<_, _> = manifest.lines().filter(|s| !s.trim().is_empty()).map(|line| {
            let row: Document = serde_json::from_str(line).unwrap();
            (row.id.clone(), row)
        }).collect();
        let options = Options {
            resolve: true, jurisdictions: Some(vec![jur.to_owned()]), jurisdiction_priority: vec![jur.to_owned()],
            detection_tier: tier, resolution_tier: Tier::Safe, ..Options::default()
        };
        for line in gold.lines().filter(|s| !s.trim().is_empty()).take(limit) {
            let row: Label = serde_json::from_str(line).unwrap();
            let doc = &rows[&row.doc];
            if exclude_restricted && is_restricted(doc) { continue; }
            docs.push((fs::read_to_string(root.join(&doc.corpus_path)).unwrap(), options.clone()));
        }
    }
    let mb = docs.iter().map(|(t, _)| t.len()).sum::<usize>() as f64 / 1e6;
    assert!(mb > 0.0);
    let run = || {
        if threads <= 1 { return docs.iter().map(|(t, o)| extract(t, o).len()).sum::<usize>(); }
        let (next, total, docs) = (AtomicUsize::new(0), AtomicUsize::new(0), &docs);
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    let mut local = 0usize;
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= docs.len() { break; }
                        local += extract(&docs[i].0, &docs[i].1).len();
                    }
                    total.fetch_add(local, Ordering::Relaxed);
                });
            }});
        total.into_inner()
    };
    let cites = run(); // Warm the same paths that the timed iterations exercise.
    let mut times = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let start = Instant::now();
        let count = run();
        times.push(start.elapsed().as_secs_f64());
        assert_eq!(count, cites);
    }
    times.sort_by(f64::total_cmp);
    let (median, best) = (times[rounds / 2], times[0]);
    eprintln!(
        "{} {label} docs ({mb:.2} MB, {cites} cites, {tier:?}, {threads}t): med={median:.4}s ({:.2} MB/s, {:.1} docs/s) best={best:.4}s ({:.2} MB/s, {:.1} docs/s)",
        docs.len(), mb / median, docs.len() as f64 / median, mb / best, docs.len() as f64 / best);
    (docs.len(), mb, cites, median, best)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let (exclude_restricted, json_mode, us_only, all_modes) = (
        has("--exclude-restricted"), has("--json"), has("--us-only"), has("--all-modes"));
    let threads = if let Some(pos) = args.iter().position(|a| a == "--threads") {
        args.get(pos + 1).and_then(|v| v.parse::<usize>().ok()).filter(|&n| n >= 1)
            .expect("--threads requires a positive integer")
    } else if has("--parallel") {
        std::thread::available_parallelism().map_or(1, usize::from)
    } else { 1 };
    let all23 = [
        "au", "bd", "ca", "carib", "hk", "ie", "in", "int", "ke", "lk", "mw", "my", "ng", "nir",
        "nz", "ph", "sct", "sg", "tz", "uk", "us", "vu", "za"];
    let emit = |name: &str, (n, mb, c, med, best): (usize, f64, usize, f64, f64)| format!(
        "\"{name}\":{{\"docs\":{n},\"mb\":{mb:.4},\"cites\":{c},\"threads\":{threads},\"median_secs\":{med:.5},\"best_secs\":{best:.5},\"mb_per_sec\":{:.3},\"docs_per_sec\":{:.1}}}",
        mb / med, n as f64 / med);
    let mut json_parts = Vec::new();
    if us_only || all_modes {
        json_parts.push(emit("us_safe", benchmark("US", &["us"], usize::MAX, 5, Tier::Safe, exclude_restricted, threads)));
    }
    if all_modes {
        json_parts.push(emit("us_moderate", benchmark("US", &["us"], usize::MAX, 5, Tier::Moderate, exclude_restricted, threads)));
    }
    if !us_only || all_modes {
        json_parts.push(emit("all_23_safe", benchmark("all-23-jur", &all23, usize::MAX, 3, Tier::Safe, exclude_restricted, threads)));
    }
    if json_mode { println!("{{{}}}", json_parts.join(",")); }
}
