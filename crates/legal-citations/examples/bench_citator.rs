//! Feed one JSON string per line on stdin. Time the citator's native reading
//! and statute-name collection separately from loading, structure and storage.
//! Run with cargo run --release -p legal-citations --example bench_citator.
//! Use a bounded sample since the benchmark keeps the inputs for repeated runs.
//!
//! Local A2AJ sample, one query per dataset in BCCA, ONCA, SCC, FCA order:
//! SELECT coalesce(unofficial_text_en, unofficial_text_fr) FROM document
//! WHERE doc_type='cases' AND dataset=? AND coalesce(unofficial_text_en, unofficial_text_fr)
//! IS NOT NULL ORDER BY id LIMIT 256
//! UTF-8 JSON.stringify of each text with a trailing LF, SHA-256:
//! d3d5e56554eb51f28105a92f6c9d7159fde661602501a356e2cb85556a9413c5
use legal_citations::reference_names::{cited_names, read_citations};
use legal_citations::submit_read;
use legal_citations_data as _;
use std::io;
use std::sync::Arc;
use std::time::Instant;

fn read(text: &str) -> (usize, usize) {
    let citations = read_citations(text);
    let names = cited_names(&citations);
    (citations.len(), names.len())
}

fn main() {
    let docs: Vec<Arc<str>> = io::stdin()
        .lines()
        .map(|line| {
            serde_json::from_str::<String>(&line.unwrap())
                .unwrap()
                .into()
        })
        .collect();
    assert!(!docs.is_empty(), "expected JSON strings on stdin");
    let mb = docs.iter().map(|text| text.len()).sum::<usize>() as f64 / 1e6;
    let serial = std::env::args().any(|arg| arg == "--serial");
    let mut expected = Vec::new();
    let mut times = Vec::new();
    let mut latencies = Vec::new();
    for round in 0..6 {
        let mut completed = 0;
        let mut record = |(counts, elapsed)| {
            if round == 0 {
                expected.push(counts);
            } else {
                assert_eq!(counts, expected[completed]);
                latencies.push(elapsed);
            }
            completed += 1;
        };
        // Measure service time on the worker. Queueing and ordered delivery
        // affect throughput but do not enter the per-document distribution.
        let timed = |text: &str| {
            let start = Instant::now();
            (read(text), start.elapsed())
        };
        let start = Instant::now();
        let mut pending = std::collections::VecDeque::new();
        for text in &docs {
            if serial {
                record(timed(text));
                continue;
            }
            let text = Arc::clone(text);
            pending.push_back(submit_read(move || timed(&text)));
            if pending.len() == 12 {
                record(pending.pop_front().unwrap()());
            }
        }
        for finish in pending {
            record(finish());
        }
        assert_eq!(completed, docs.len());
        if round > 0 {
            times.push(start.elapsed());
        }
    }
    println!(
        "{} docs, {mb:.2} MB, {} citations, {} statute names",
        docs.len(),
        expected.iter().map(|r| r.0).sum::<usize>(),
        expected.iter().map(|r| r.1).sum::<usize>()
    );
    times.sort_unstable();
    let seconds = times[times.len() / 2].as_secs_f64();
    latencies.sort_unstable();
    println!(
        "parallel={} {seconds:.3}s {:.1} docs/s {:.2} MB/s, p50 {:?}, p95 {:?}",
        !serial,
        docs.len() as f64 / seconds,
        mb / seconds,
        latencies[latencies.len() / 2],
        latencies[latencies.len() * 95 / 100]
    );
    legal_citations::dump_profile();
}
