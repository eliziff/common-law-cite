use legal_citations::{extract, Options, Tier};
use legal_citations_data as _;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

#[derive(Deserialize)]
struct Document {
    id: String,
    corpus_path: String,
}

#[derive(Deserialize)]
struct Label {
    doc: String,
}

fn benchmark(label: &str, jurisdictions: &[&str], limit: usize, rounds: usize) {
    let root = Path::new("benchmarks/public");
    let mut docs = Vec::new();
    for &jur in jurisdictions {
        let manifest = fs::read_to_string(root.join(format!("manifests/{jur}.jsonl"))).unwrap();
        let gold = fs::read_to_string(root.join(format!("gold/version2/{jur}.jsonl"))).unwrap();
        let paths: HashMap<_, _> = manifest
            .lines()
            .filter(|s| !s.trim().is_empty())
            .map(|line| {
                let row: Document = serde_json::from_str(line).unwrap();
                (row.id, row.corpus_path)
            })
            .collect();
        let options = Options {
            resolve: true,
            jurisdictions: Some(vec![jur.to_owned()]),
            jurisdiction_priority: vec![jur.to_owned()],
            detection_tier: Tier::Safe,
            resolution_tier: Tier::Safe,
            ..Options::default()
        };
        for line in gold.lines().filter(|s| !s.trim().is_empty()).take(limit) {
            let row: Label = serde_json::from_str(line).unwrap();
            let text = fs::read_to_string(root.join(&paths[&row.doc])).unwrap();
            docs.push((text, options.clone()));
        }
    }

    let mb = docs.iter().map(|(t, _)| t.len()).sum::<usize>() as f64 / 1e6;
    assert!(mb > 0.0);
    let run = || docs.iter().map(|(t, o)| extract(t, o).len()).sum::<usize>();
    let cites = run(); // Warm the same paths that the timed iterations exercise.
    let mut times = Vec::new();
    for _ in 0..rounds {
        let start = Instant::now();
        let count = run();
        times.push(start.elapsed().as_secs_f64());
        assert_eq!(count, cites);
    }
    times.sort_by(f64::total_cmp);
    let median = times[rounds / 2];
    let best = times[0];
    println!(
        "{} {label} docs ({mb:.2} MB, {cites} cites, Safe): med={median:.3}s ({:.2} MB/s) best={best:.3}s ({:.2} MB/s)",
        docs.len(), mb / median, mb / best
    );
    legal_citations::dump_profile();
}

fn main() {
    benchmark("US", &["us"], usize::MAX, 5);
    benchmark(
        "all-16-jur",
        &[
            "au", "ca", "carib", "hk", "ie", "in", "int", "ke", "my", "ng", "nz", "ph", "sg", "uk",
            "us", "za",
        ],
        2,
        3,
    );
}
