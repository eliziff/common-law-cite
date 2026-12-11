use legal_citations_data as _;
use legal_citations::{extract, Options, SplitTier};
use std::fs;
use std::path::Path;
use std::time::Instant;

fn main() {
    let root = Path::new("benchmarks/public");
    let manifest_raw = fs::read_to_string(root.join("manifests/us.jsonl")).expect("us manifest");
    let gold_raw = fs::read_to_string(root.join("gold/us.jsonl")).expect("us gold");
    let mut paths = std::collections::HashMap::new();
    for line in manifest_raw.lines().filter(|l| !l.trim().is_empty()) {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        if let (Some(id), Some(cp)) = (v["id"].as_str(), v["corpus_path"].as_str()) {
            paths.insert(id.to_owned(), cp.to_owned());
        }
    }
    let mut texts = Vec::new();
    let mut total_bytes = 0usize;
    for line in gold_raw.lines().filter(|l| !l.trim().is_empty()) {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        let doc = v["doc"].as_str().unwrap();
        let text = fs::read_to_string(root.join(&paths[doc])).unwrap();
        total_bytes += text.len();
        texts.push(text);
    }
    let opts = Options {
        resolve: true,
        jurisdictions: Some(vec!["us".to_owned()]),
        jurisdiction_priority: vec!["us".to_owned()],
        split_tier: SplitTier::Safe,
        ..Options::default()
    };
    // Warm up all LazyLocks on the full 24-doc batch once.
    for t in &texts {
        let _ = extract(t, &opts);
    }
    let mut times = Vec::new();
    let mut cites = 0usize;
    for _ in 0..5 {
        let t0 = Instant::now();
        cites = 0;
        for t in &texts {
            cites += extract(t, &opts).len();
        }
        times.push(t0.elapsed().as_secs_f64());
    }
    times.sort_by(|a, b| a.total_cmp(b));
    let med = times[times.len() / 2];
    let best = times[0];
    let mb = total_bytes as f64 / 1e6;
    let ec = 7.138;
    println!(
        "24 US docs ({:.2} MB, {} cites, in-process Rust Safe): med={:.3}s ({:.2} MB/s) best={:.3}s ({:.2} MB/s) | vs eyecite ({:.3}s): {:.1}x med, {:.1}x best",
        mb, cites, med, mb / med, best, mb / best, ec, ec / med, ec / best
    );
    let show_prof = std::env::var_os("LEGALPDF_PHASE_TIMING").is_some()
        || std::env::var_os("LEGALPDF_SECONDARY_TIMING").is_some();
    if show_prof {
        eprintln!("--- US PROFILE ---");
        legal_citations::prof::dump();
    }
    // Also benchmark 32 docs across all 16 jurisdictions (2 per jur, single-jur scoped).
    let jurs = ["au","ca","carib","hk","ie","in","int","ke","my","ng","nz","ph","sg","uk","us","za"];
    let mut multi: Vec<(String, Options)> = Vec::new();
    let mut multi_bytes = 0usize;
    for j in jurs {
        let m_raw = fs::read_to_string(root.join(format!("manifests/{j}.jsonl"))).unwrap();
        let g_raw = fs::read_to_string(root.join(format!("gold/{j}.jsonl"))).unwrap();
        let mut mp = std::collections::HashMap::new();
        for l in m_raw.lines().filter(|l| !l.trim().is_empty()) {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            if let (Some(id), Some(cp)) = (v["id"].as_str(), v["corpus_path"].as_str()) {
                mp.insert(id.to_owned(), cp.to_owned());
            }
        }
        let j_opts = Options {
            resolve: true,
            jurisdictions: Some(vec![j.to_owned()]),
            jurisdiction_priority: vec![j.to_owned()],
            split_tier: SplitTier::Safe,
            ..Options::default()
        };
        for l in g_raw.lines().filter(|l| !l.trim().is_empty()).take(2) {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            let doc = v["doc"].as_str().unwrap();
            let text = fs::read_to_string(root.join(&mp[doc])).unwrap();
            multi_bytes += text.len();
            multi.push((text, j_opts.clone()));
        }
    }
    for (t, o) in &multi { let _ = extract(t, o); }
    let mut mtimes = Vec::new();
    let mut mcites = 0usize;
    for _ in 0..3 {
        let t0 = Instant::now();
        mcites = 0;
        for (t, o) in &multi { mcites += extract(t, o).len(); }
        mtimes.push(t0.elapsed().as_secs_f64());
    }
    mtimes.sort_by(|a, b| a.total_cmp(b));
    let mmb = multi_bytes as f64 / 1e6;
    println!(
        "32 all-16-jur docs ({:.2} MB, {} cites, Safe): med={:.3}s ({:.2} MB/s) best={:.3}s ({:.2} MB/s)",
        mmb, mcites, mtimes[1], mmb / mtimes[1], mtimes[0], mmb / mtimes[0]
    );
    if show_prof || std::env::var_os("CLC_PROF").is_some() {
        eprintln!("--- MULTI-JUR PROFILE ---");
        legal_citations::dump_profile();
    }
}
