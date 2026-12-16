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
    lic.contains("by-nc")
        || lic.contains("nc-nd")
        || lic.contains("non-commercial")
        || lic.contains("open justice")
        || url.contains("caselaw.nationalarchives.gov.uk")
        || url.contains("catribunal.org.uk")
        || url.contains("alrc.gov.au")
}

fn benchmark(label: &str, jurisdictions: &[&str], limit: usize, rounds: usize, tier: Tier, exclude_restricted: bool) -> (usize, f64, usize, f64, f64) {
    let root = Path::new("benchmarks/public");
    let mut docs = Vec::new();
    for &jur in jurisdictions {
        let manifest = fs::read_to_string(root.join(format!("manifests/{jur}.jsonl"))).unwrap();
        let gold = fs::read_to_string(root.join(format!("gold/version3/{jur}.jsonl"))).unwrap();
        let rows: HashMap<_, _> = manifest
            .lines()
            .filter(|s| !s.trim().is_empty())
            .map(|line| {
                let row: Document = serde_json::from_str(line).unwrap();
                (row.id.clone(), row)
            })
            .collect();
        let options = Options {
            resolve: true,
            jurisdictions: Some(vec![jur.to_owned()]),
            jurisdiction_priority: vec![jur.to_owned()],
            detection_tier: tier,
            resolution_tier: Tier::Safe,
            ..Options::default()
        };
        for line in gold.lines().filter(|s| !s.trim().is_empty()).take(limit) {
            let row: Label = serde_json::from_str(line).unwrap();
            let doc = &rows[&row.doc];
            if exclude_restricted && is_restricted(doc) {
                continue;
            }
            let text = fs::read_to_string(root.join(&doc.corpus_path)).unwrap();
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
    eprintln!(
        "{} {label} docs ({mb:.2} MB, {cites} cites, {tier:?}): med={median:.4}s ({:.2} MB/s) best={best:.4}s ({:.2} MB/s)",
        docs.len(), mb / median, mb / best
    );
    (docs.len(), mb, cites, median, best)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let exclude_restricted = args.iter().any(|a| a == "--exclude-restricted");
    let json_mode = args.iter().any(|a| a == "--json");
    let (n_s, mb_s, c_s, med_s, best_s) = benchmark("US", &["us"], usize::MAX, 5, Tier::Safe, exclude_restricted);
    let (n_m, mb_m, c_m, med_m, best_m) = benchmark("US", &["us"], usize::MAX, 5, Tier::Moderate, exclude_restricted);
    let all23 = [
        "au", "bd", "ca", "carib", "hk", "ie", "in", "int", "ke", "lk", "mw", "my", "ng", "nir",
        "nz", "ph", "sct", "sg", "tz", "uk", "us", "vu", "za",
    ];
    let (n_a, mb_a, c_a, med_a, best_a) = benchmark("all-23-jur", &all23, usize::MAX, 3, Tier::Safe, exclude_restricted);
    if json_mode {
        println!(
            "{{\"us_safe\":{{\"docs\":{n_s},\"mb\":{mb_s:.4},\"cites\":{c_s},\"median_secs\":{med_s:.5},\"best_secs\":{best_s:.5},\"mb_per_sec\":{:.3}}},\"us_moderate\":{{\"docs\":{n_m},\"mb\":{mb_m:.4},\"cites\":{c_m},\"median_secs\":{med_m:.5},\"best_secs\":{best_m:.5},\"mb_per_sec\":{:.3}}},\"all_23_safe\":{{\"docs\":{n_a},\"mb\":{mb_a:.4},\"cites\":{c_a},\"median_secs\":{med_a:.5},\"best_secs\":{best_a:.5},\"mb_per_sec\":{:.3}}}}}",
            mb_s / med_s,
            mb_m / med_m,
            mb_a / med_a
        );
    }
    legal_citations::dump_profile();
}
