//! Stage-1 SIMD lexer, per-stage profiler, and full multi-thread throughput benchmark.
//! Usage: bench_speed [--lex-only | --profile | --full-only | --ab] [--jur us] [--unscoped] [--limit N] [--threads N]

use common_law_cite::v2::lex::{scan_masks_checksum, DocScan, ScanBuffers, SimdMode};
use common_law_cite::v2::{parse, project};
use common_law_cite::{extract, extract_into, Options, Scratch, Tier};
use common_law_cite_data as _;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

const ALL_23: &[&str] = &[
    "au", "bd", "ca", "carib", "hk", "ie", "in", "int", "ke", "lk", "mw", "my", "ng", "nir",
    "nz", "ph", "sct", "sg", "tz", "uk", "us", "vu", "za",
];
#[derive(Deserialize)] struct ManifestRow { id: String, corpus_path: String }
#[derive(Deserialize)] struct GoldRow { doc: String }
#[repr(align(64))] struct AlignedAtomic(AtomicUsize);
macro_rules! timed { ($acc:expr, $e:expr) => {{ let t = Instant::now(); let r = $e; $acc += t.elapsed().as_secs_f64(); r }}; }

fn load_corpus(jurs: &[&str], limit: usize) -> Vec<(String, String, String)> {
    let (root, mut out) = (Path::new("benchmarks/public"), Vec::new());
    for &jur in jurs {
        let mf = std::fs::read_to_string(root.join(format!("manifests/{jur}.jsonl"))).unwrap();
        let gold = std::fs::read_to_string(root.join(format!("gold/version3/{jur}.jsonl"))).unwrap();
        let rows: HashMap<String, String> = mf.lines().filter(|l| !l.trim().is_empty()).map(|l| {
            let r: ManifestRow = serde_json::from_str(l).unwrap(); (r.id, r.corpus_path)
        }).collect();
        for line in gold.lines().filter(|l| !l.trim().is_empty()).take(limit) {
            let g: GoldRow = serde_json::from_str(line).unwrap();
            if let Some(cp) = rows.get(&g.doc) { out.push((jur.to_owned(), g.doc, std::fs::read_to_string(root.join(cp)).unwrap())); }
        }
    }
    out
}

fn total_mb(docs: &[(String, String, String)]) -> f64 { docs.iter().map(|(_, _, t)| t.len()).sum::<usize>() as f64 / 1e6 }

fn print_profile(title: &str, mb: f64, total_label: &str, rows: &[(&str, f64)]) {
    let tot: f64 = rows.iter().map(|&(_, d)| d).sum();
    println!("{title}");
    for &(name, dt) in rows { println!("  {name}: {dt:7.4}s  ({:6.2} MB/s, {:5.1}%)", mb / dt.max(1e-9), dt / tot.max(1e-9) * 100.0); }
    println!("  {total_label}: {tot:7.4}s  ({:6.2} MB/s, 100.0%)", mb / tot.max(1e-9));
}

fn bench_lex(docs: &[(String, String, String)], threads: usize) {
    let mb = total_mb(docs);
    println!("Loaded {} docs ({mb:.2} MB), threads={threads}", docs.len());
    for (name, mode) in [("Stage-1a raw masks (Scalar)", SimdMode::Scalar), ("Stage-1a raw masks (AVX2)  ", SimdMode::Avx2)] {
        let (t0, mut chk) = (Instant::now(), 0u64);
        for (_, _, t) in docs { chk ^= scan_masks_checksum(t.as_bytes(), mode); }
        let dt = t0.elapsed().as_secs_f64();
        println!("  {name} 1t: {dt:6.4}s ({:7.1} MB/s) [chk={chk:016x}]", mb / dt);
    }
    for (name, mode) in [("Stage-1  DocScan   (Scalar)", SimdMode::Scalar), ("Stage-1  DocScan   (AVX2)  ", SimdMode::Avx2)] {
        let (t0, mut toks, mut caps, mut yrs) = (Instant::now(), 0usize, 0usize, 0usize);
        for (_, _, t) in docs { let s = DocScan::scan_with(t, mode); toks += s.tokens.len(); caps += s.cap_tokens.len(); yrs += s.year_tokens.len(); }
        let dt = t0.elapsed().as_secs_f64();
        println!("  {name} 1t: {dt:6.4}s ({:7.1} MB/s) [toks={toks}, caps={caps} ({:.1}%), yrs={yrs}]", mb / dt, caps as f64 / toks as f64 * 100.0);
    }
    if threads > 1 {
        let (t0, next, toks) = (Instant::now(), AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|s| for _ in 0..threads {
            s.spawn(|| while let Some(d) = docs.get(next.fetch_add(1, Ordering::Relaxed)) { toks.fetch_add(DocScan::scan_with(&d.2, SimdMode::Avx2).tokens.len(), Ordering::Relaxed); });
        });
        let dt = t0.elapsed().as_secs_f64();
        println!("  Stage-1  DocScan   (AVX2)  {threads}t: {dt:6.4}s ({:7.1} MB/s) [toks={}]", mb / dt, toks.load(Ordering::Relaxed));
    }
}

fn profile_stages(docs: &[(String, String, String)], scoped_jur: Option<&str>) {
    common_law_cite::v2::warm_v2();
    let opts = match scoped_jur {
        Some(j) => Options { detection_tier: Tier::Safe, resolve: false, jurisdictions: Some(vec![j.to_owned()]), jurisdiction_priority: vec![j.to_owned()], ..Options::default() },
        None => Options { detection_tier: Tier::Safe, resolve: false, ..Options::default() },
    };
    let (mb, mut t1, mut cites, mut scan_bufs, mut out) = (total_mb(docs), [0.0f64; 9], 0usize, ScanBuffers::default(), parse::ParseOutput::default());
    for (_, _, text) in docs {
        let scan = timed!(t1[0], DocScan::scan_with_bufs(text, SimdMode::Auto, &mut scan_bufs));
        out.cites.clear(); out.pins.clear(); out.parens.clear();
        timed!(t1[1], parse::parse_all_into(&scan, &opts, &mut out));
        cites += timed!(t1[8], project::project_citations(text, &out)).len();
        scan.recycle(&mut scan_bufs);
    }
    print_profile(&format!("Front-end profile [{:?}] on {} docs ({mb:.2} MB, 1t, cites={cites}):", scoped_jur, docs.len()), mb, "TOTAL front-end   ", &[
        ("1. DocScan (AVX2) ", t1[0]), ("2-7. parse_all    ", t1[1]), ("8. project        ", t1[8]),
    ]);
    let opts_res = Options { resolve: true, ..opts };
    let (mut t3, mut n_parsed, mut n_after, mut scratch) = ([0.0f64; 9], 0usize, 0usize, Scratch::new());
    for (_, _, text) in docs {
        let (p, a) = common_law_cite::v2::link::profile_stage3_doc(text, &opts_res, &mut scratch, &mut t3);
        n_parsed += p; n_after += a;
    }
    print_profile(&format!("Linking Stage 3 profile ({} docs, {mb:.2} MB, 1t, parsed={n_parsed} -> after_ref={n_after}):", docs.len()), mb, "TOTAL Stage 3     ", &[
        ("3a. infer_notes   ", t3[0]), ("3b. quote_map     ", t3[1]), ("3c. split_parts   ", t3[2]),
        ("3d. ref_pass      ", t3[3]), ("3e. identify_all  ", t3[4]), ("3f. caps+authlist ", t3[5]),
        ("3g. cluster_all   ", t3[6]), ("3h. norm_pins     ", t3[7]), ("3i. resolve_all   ", t3[8]),
    ]);
}

fn run_bench<S: Default>(tag: &str, docs: &[(String, String, String)], threads: usize, order: &[usize], sched: &str, adaptive: bool, work: impl Fn(&str, &mut S) -> usize + Sync) {
    let (mb, t0, next, total_cites) = (total_mb(docs), Instant::now(), AlignedAtomic(AtomicUsize::new(0)), AlignedAtomic(AtomicUsize::new(0)));
    std::thread::scope(|s| for _ in 0..threads {
        s.spawn(|| {
            let (mut state, mut local) = (S::default(), 0usize);
            loop {
                let step = if adaptive && next.0.load(Ordering::Relaxed) >= 256 { 4 } else { 1 };
                let k = next.0.fetch_add(step, Ordering::Relaxed);
                if k >= order.len() { break; }
                for &idx in &order[k..(k + step).min(order.len())] { local += work(&docs[idx].2, &mut state); }
            }
            total_cites.0.fetch_add(local, Ordering::Relaxed);
        });
    });
    let dt = t0.elapsed().as_secs_f64();
    println!("{tag}, {sched}] ({} docs, {mb:.2} MB, {threads}t): {dt:.3}s ({:.2} MB/s, {:.0} docs/s) cites={}", docs.len(), mb / dt, docs.len() as f64 / dt, total_cites.0.load(Ordering::Relaxed));
}

fn bench_full(docs: &[(String, String, String)], threads: usize, scoped_jur: Option<&str>) {
    common_law_cite::warm();
    let (label, opts) = match scoped_jur {
        Some(j) => (format!("single-jur={j}"), Options { detection_tier: Tier::Safe, resolve: true, jurisdictions: Some(vec![j.to_owned()]), jurisdiction_priority: vec![j.to_owned()], ..Options::default() }),
        None => ("all-23".to_owned(), Options { detection_tier: Tier::Safe, resolve: true, ..Options::default() }),
    };
    let manifest: Vec<usize> = (0..docs.len()).collect();
    let mut lpt = manifest.clone();
    if threads > 1 { lpt.sort_by_key(|&i| std::cmp::Reverse(docs[i].2.len())); }
    let orders: &[(&str, &[usize])] = if threads > 1 { &[("manifest", &manifest), ("longest-first", &lpt)] } else { &[("manifest", &manifest)] };
    for &(sched, ord) in orders { run_bench::<Scratch>(&format!("extract_into [{label}"), docs, threads, ord, sched, true, |t, sc| extract_into(t, &opts, sc).cites().len()); }
    for &(sched, ord) in orders { run_bench::<()>(&format!("extract      [{label}"), docs, threads, ord, sched, false, |t, ()| extract(t, &opts).len()); }
}

fn bench_ab(docs: &[(String, String, String)], jur: &str, rounds: usize) {
    common_law_cite::warm();
    let opts_s = Options { detection_tier: Tier::Safe, resolve: true, jurisdictions: Some(vec![jur.to_owned()]), jurisdiction_priority: vec![jur.to_owned()], ..Options::default() };
    let opts_u = Options { detection_tier: Tier::Safe, resolve: true, ..Options::default() };
    let (mb, mut sc, mut s_tot, mut u_tot, mut cs, mut cu) = (total_mb(docs), Scratch::new(), 0.0, 0.0, 0usize, 0usize);
    for r in 0..=rounds {
        let t0 = Instant::now(); let mut n1 = 0;
        for (_, _, t) in docs { n1 += extract_into(t, &opts_s, &mut sc).cites().len(); }
        let ds = t0.elapsed().as_secs_f64();
        let t1 = Instant::now(); let mut n2 = 0;
        for (_, _, t) in docs { n2 += extract_into(t, &opts_u, &mut sc).cites().len(); }
        let du = t1.elapsed().as_secs_f64();
        if r > 0 { s_tot += ds; u_tot += du; cs = n1; cu = n2; }
    }
    let (ds, du) = (s_tot / rounds as f64, u_tot / rounds as f64);
    println!("A/B {jur} ({rounds} warm rounds, {} docs, {mb:.2} MB, 1t):", docs.len());
    println!("  scoped  : {ds:.4}s ({:.2} MB/s) cites={cs}", mb / ds);
    println!("  unscoped: {du:.4}s ({:.2} MB/s) cites={cu}", mb / du);
    println!("  ratio   : {:.3}x ({:+.2}%)", du / ds, (du - ds) / du * 100.0);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    let val = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1));
    let (threads, limit) = (val("--threads").and_then(|s| s.parse().ok()).unwrap_or(1usize), val("--limit").and_then(|s| s.parse().ok()).unwrap_or(usize::MAX));
    let jurs: Vec<&str> = val("--jur").map_or_else(|| ALL_23.to_vec(), |j| j.split(',').collect());
    let docs = load_corpus(&jurs, limit);
    let scoped_jur = (jurs.len() == 1 && !has("--unscoped")).then_some(jurs[0]);
    if has("--ab") && jurs.len() == 1 { bench_ab(&docs, jurs[0], 5); return; }
    let all = !has("--lex-only") && !has("--profile") && !has("--full-only");
    if all || has("--lex-only") { bench_lex(&docs, threads); }
    if all || has("--profile") { profile_stages(&docs, scoped_jur); }
    if all || has("--full-only") { bench_full(&docs, threads, scoped_jur); }
}
