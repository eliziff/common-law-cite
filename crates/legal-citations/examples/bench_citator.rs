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
use legal_citations::reference_names::{cited_names, read_citator_citations};
use legal_citations::{Authority, Form, submit_read};
use legal_citations_data as _;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy)]
enum Mode { FullOnly, Resolve }

fn read(text: &str, mode: Mode) -> (usize, usize, usize, usize) {
    let citations = match mode {
        Mode::FullOnly => read_citator_citations(text, false),
        Mode::Resolve => read_citator_citations(text, true),
    };
    let names = cited_names(&citations);
    let full_cases = citations.iter()
        .filter(|c| c.form == Form::Full && c.authority == Authority::Case && c.key.is_some())
        .count();
    let resolved_cases = if matches!(mode, Mode::Resolve) {
        let by_index: HashMap<usize, &_> = citations.iter().map(|c| (c.index, c)).collect();
        citations.iter().filter(|c| c.form != Form::Full).filter(|c| {
            let mut target = *c;
            let mut hops = 0usize;
            while let Some(prev) = target.antecedent {
                if hops >= 8 { return false; }
                let Some(next) = by_index.get(&prev) else { return false };
                target = *next;
                hops += 1;
                if target.form == Form::Full { break; }
            }
            target.form == Form::Full && target.authority == Authority::Case && target.key.is_some()
        }).count()
    } else {
        0
    };
    (citations.len(), names.len(), full_cases, resolved_cases)
}

fn main() {
    let docs: Vec<Arc<str>> = io::stdin()
        .lines().map(|line| {
            serde_json::from_str::<String>(&line.unwrap())
                .unwrap()
                .into()
        })
        .collect();
    assert!(!docs.is_empty(), "expected JSON strings on stdin");
    let mb = docs.iter().map(|text| text.len()).sum::<usize>() as f64 / 1e6;
    let serial = std::env::args().any(|arg| arg == "--serial");
    let mode = if std::env::args().any(|arg| arg == "--full-only") {
        Mode::FullOnly
    } else {
        Mode::Resolve
    };
    let mode_name = match mode { Mode::FullOnly => "full-only", Mode::Resolve => "resolve" };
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
        let timed = move |text: &str| {
            let start = Instant::now();
            (read(text, mode), start.elapsed())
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
            if pending.len() == 12 { record(pending.pop_front().unwrap()()); }
        }
        for finish in pending { record(finish()); }
        assert_eq!(completed, docs.len());
        if round > 0 { times.push(start.elapsed()); }
    }
    println!(
        "{} docs, {mb:.2} MB, {} citations, {} statute names, {} full cases, {} resolved case refs",
        docs.len(),
        expected.iter().map(|r| r.0).sum::<usize>(),
        expected.iter().map(|r| r.1).sum::<usize>(),
        expected.iter().map(|r| r.2).sum::<usize>(),
        expected.iter().map(|r| r.3).sum::<usize>());
    times.sort_unstable();
    let seconds = times[times.len() / 2].as_secs_f64();
    latencies.sort_unstable();
    println!(
        "mode={mode_name} parallel={} {seconds:.3}s {:.1} docs/s {:.2} MB/s, p50 {:?}, p95 {:?}",
        !serial,
        docs.len() as f64 / seconds,
        mb / seconds,
        latencies[latencies.len() / 2],
        latencies[latencies.len() * 95 / 100]);
}
