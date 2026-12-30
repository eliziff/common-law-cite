//! One source per run. Only the explicit Opus commands can contact a provider.
use super::{corpus, lines::format_numbered_lines, packet, prompt, responses, types::*, Result};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, fs, num::NonZeroUsize, path::Path, sync::Mutex};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

const MODEL: &str = "opus";

#[derive(Serialize, Deserialize)]
struct Run {
    jurisdiction: String,
    doc: String,
    sha256: String,
    model: String,
    effort: String,
}

fn source(bench: &Path, j: &str, id: &str) -> Result<(ManifestRow, LoadedDoc)> {
    let root = bench.join("public");
    let manifests = corpus::jurisdiction_files(&root.join("manifests"))?;
    let file = manifests.get(j).ok_or("unknown jurisdiction")?;
    let row = corpus::read_jsonl::<ManifestRow>(file)?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or("document missing from manifest")?;
    let doc = corpus::load_doc(
        &row.corpus_path,
        row.units_file.as_deref(),
        Some(&root),
        file,
    )?;
    Ok((row, doc))
}

fn local_notes(jurisdiction: &str) -> &'static str {
    match jurisdiction {
        "carib" => "- For CCJ neutral citations (`[2009] CCJ 4 (AJ)`), keep `AJ`/`OJ` in `<division>`.\n",
        "hk" => "- `HKCFAR` uses continuous volumes; `HKLRD` uses annual volumes. Preserve subsidiary suffixes such as `Cap 232A`.\n",
        "ie" => "- `IR` uses annual volumes (keep year and volume, e.g. `[2012] 1 IR 281`).\n",
        "in" => "- `AIR` restarts pagination by court (`AIR 2005 Ker. 115`: keep court in `<court>`). `SCC` uses annual volumes (`(1969) 2 SCC 262`: keep year).\n",
        "ke" => "- `[2013] eKLR` has no assigned decision number; keep the printed case name with it.\n",
        "ng" => "- `NWLR` assigns continuous part numbers (`(1985) 1 NWLR (Pt. 3) 470`): keep part in `<issue>`.\n",
        "nz" => "- `NZLR` vols 1-5 require court; vols 6-34 use volume+page; 1916+ uses year (plus annual volume from 1973 except 1983).\n",
        "ph" => "- For `G.R.` citations, keep docket number and promulgation date in `<cite>`. When followed by a `Phil.` or `SCRA` report, split the `G.R.` citation and the reporter citation into separate parallel entries in `forms`.\n",
        "sg" => "- Preserve edition markers such as `SLR(R)` in `<series>`.\n",
        _ => "",
    }
}

fn doc_context(row: &ManifestRow) -> String {
    let mut lines = Vec::new();
    for (label, value) in [
        ("jurisdiction", row.jurisdiction.as_str()),
        ("genre", row.bucket.as_str()),
        ("style", row.style.as_str()),
        ("era", row.era.as_str()),
        ("title", row.title.as_str()),
        ("cite", row.cite.as_str()),
    ] {
        let value = value.trim();
        if !value.is_empty() {
            lines.push(format!("- {label}: {value}"));
        }
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("DOCUMENT CONTEXT:\n{}\n\n", lines.join("\n"))
    }
}

fn render(row: &ManifestRow, text: &CharText) -> String {
    let extra = local_notes(row.jurisdiction.as_str());
    let template = include_str!("prompt.txt")
        .replace("{local_rules}", &format!("{{local_rules}}{extra}"));
    prompt::instructions(&template, row)
        .replace("{doc_context}", &doc_context(row))
        .replace("{numbered_lines}", &format_numbered_lines(text))
}

pub(super) fn preview(bench: &Path, j: &str, id: &str) -> Result<String> {
    let (row, doc) = source(bench, j, id)?;
    Ok(render(&row, &doc.text))
}

pub(super) fn annotate_one(bench: &Path, j: String, id: String, model: &str, effort: &str) -> Result<()> {
    let (row, doc) = source(bench, &j, &id)?;
    let dir = responses::new_run(&bench.join("local-data/gold-responses"))?;
    annotate(&dir, &row, &doc, model, effort)
}

fn annotate(dir: &Path, row: &ManifestRow, doc: &LoadedDoc, model: &str, effort: &str) -> Result<()> {
    let prompt = render(row, &doc.text);
    let run = Run {
        jurisdiction: row.jurisdiction.clone(),
        doc: row.id.clone(),
        sha256: doc.sha256.clone(),
        model: model.into(),
        effort: effort.into(),
    };
    eprintln!("Saving to {}", dir.display());
    responses::save(&dir.join("run.json"), &serde_json::to_vec(&run)?)?;
    responses::save(&dir.join("prompt.txt"), prompt.as_bytes())?;
    responses::save(&dir.join("schema.json"), packet::SCHEMA.as_bytes())?;
    let n = if model.starts_with("gpt-") {
        let schema_path = dir.join("schema.openai.json");
        responses::save(&schema_path, packet::OPENAI_SCHEMA.as_bytes())?;
        responses::codex(
            &prompt,
            &run.model,
            &run.effort,
            &schema_path,
            &dir.join("gold.json"),
            |raw| packet::check(&doc.text, raw),
        )?
    } else {
        responses::claude(
            &prompt,
            &run.model,
            &run.effort,
            packet::SCHEMA,
            &dir.join("gold.json"),
            |raw| packet::check(&doc.text, raw),
        )?
    };
    println!("{}: {n} checked mentions", run.doc);
    Ok(())
}

#[derive(Deserialize)]
struct Sample {
    doc: String,
    sha256: String,
    mentions: Vec<serde::de::IgnoredAny>,
}

// Freeze membership before scheduling. Long replies can exhaust a quota window.
// Interleave jurisdictions and run shorter jobs first within each round.
fn sample(bench: &Path) -> Result<Vec<(String, Sample)>> {
    let mut tasks = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for (jur, file) in corpus::jurisdiction_files(&bench.join("public/gold/version2"))? {
        let mut rows = corpus::read_jsonl::<Sample>(&file)?;
        if rows.len() < 16 {
            return Err(format!("fewer than 16 documents in {jur}").into());
        }
        rows.truncate(16);
        rows.sort_by_key(|row| row.mentions.len());
        for (index, row) in rows.into_iter().enumerate() {
            if !ids.insert(row.doc.clone())
                || Path::new(&row.doc).file_name() != Some(row.doc.as_ref())
            {
                return Err(format!("duplicate or invalid document ID {}", row.doc).into());
            }
            tasks.push((index, jur.clone(), row));
        }
    }
    if tasks.len() != 256 {
        return Err("expected 16 jurisdictions with 16 documents each".into());
    }
    tasks.sort_by_key(|(i, _, row)| (*i, row.mentions.len()));
    Ok(tasks.into_iter().map(|(_, j, row)| (j, row)).collect())
}

fn existing_rows(out: &Path) -> Result<HashMap<String, (String, String)>> {
    fs::create_dir_all(out)?;
    let mut existing = HashMap::new();
    for (j, file) in corpus::jurisdiction_files(out)? {
        for item in corpus::read_jsonl::<Sample>(&file)? {
            if existing
                .insert(item.doc, (j.clone(), item.sha256))
                .is_some()
            {
                return Err(format!("duplicate document in {}", file.display()).into());
            }
        }
    }
    Ok(existing)
}

// Retry only a confirmed quota refusal with no annotation. Never spend another
// request on a packet that can be reviewed locally.
fn quota_refusal(bytes: &[u8]) -> bool {
    let Ok(reply) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return false;
    };
    reply["is_error"] == true
        && reply["api_error_status"] == 429
        && reply["structured_output"].is_null()
        && !reply["result"]
            .as_str()
            .is_some_and(|s| s.trim_start().starts_with('{'))
}

#[derive(Deserialize)]
struct ManifestCandidate {
    id: String,
    sha256: String,
    corpus_path: String,
    #[serde(default)]
    bucket: String,
    #[serde(default)]
    era: String,
    #[serde(default)]
    subjurisdiction: String,
    #[serde(default)]
    court_level: String,
    #[serde(default)]
    court: String,
    #[serde(default)]
    reporter: String,
    #[serde(default)]
    text_bytes: Option<usize>,
}

fn candidate_venue(row: &ManifestCandidate) -> String {
    if !row.court.is_empty() {
        row.court.clone()
    } else if !row.reporter.is_empty() {
        row.reporter.clone()
    } else {
        row.id.split('-').take(2).collect::<Vec<_>>().join("-")
    }
}

#[allow(clippy::type_complexity)]
fn diverse_sample(
    bench: &Path,
    existing: &HashMap<String, (String, String)>,
    attempted: &std::collections::HashSet<String>,
) -> Result<(HashMap<String, Vec<(String, Sample)>>, HashMap<String, usize>)> {
    let public = bench.join("public");
    let mut by_jur = HashMap::new();
    let mut counts = HashMap::new();
    for (jur, file) in corpus::jurisdiction_files(&public.join("manifests"))? {
        let rows = corpus::read_jsonl::<ManifestCandidate>(&file)?;
        #[allow(clippy::type_complexity)]
        let (mut seen_bucket, mut seen_level, mut seen_subjur, mut seen_venue, mut seen_era): (
            HashMap<String, usize>,
            HashMap<String, usize>,
            HashMap<String, usize>,
            HashMap<String, usize>,
            HashMap<String, usize>,
        ) = Default::default();
        let mut done_in_jur = 0usize;
        let mut pool = Vec::new();
        for row in rows {
            let venue = candidate_venue(&row);
            if existing.contains_key(&row.id) {
                done_in_jur += 1;
                if !row.bucket.is_empty() { *seen_bucket.entry(row.bucket).or_default() += 1; }
                if !row.court_level.is_empty() { *seen_level.entry(row.court_level).or_default() += 1; }
                if !row.subjurisdiction.is_empty() { *seen_subjur.entry(row.subjurisdiction).or_default() += 1; }
                if !venue.is_empty() { *seen_venue.entry(venue).or_default() += 1; }
                if !row.era.is_empty() { *seen_era.entry(row.era).or_default() += 1; }
                continue;
            }
            if attempted.contains(&row.id) {
                continue;
            }
            let bytes = row
                .text_bytes
                .or_else(|| fs::metadata(public.join(&row.corpus_path)).ok().map(|m| m.len() as usize))
                .unwrap_or(50_000);
            let size_tier: u8 = if (2_500..=75_000).contains(&bytes) {
                0
            } else if (1_500..=140_000).contains(&bytes) {
                1
            } else {
                2
            };
            pool.push((
                size_tier,
                row.bucket,
                row.court_level,
                row.subjurisdiction,
                venue,
                row.era,
                bytes,
                Sample {
                    doc: row.id,
                    sha256: row.sha256,
                    mentions: Vec::new(),
                },
            ));
        }
        counts.insert(jur.clone(), done_in_jur);

        // Greedily pick candidates that maximize variance across document type (bucket),
        // court level, intrajurisdiction (subjurisdiction), court/reporter venue, and era
        // relative to documents already in version3.
        let mut jur_ordered = Vec::with_capacity(pool.len());
        while !pool.is_empty() {
            let best_idx = pool
                .iter()
                .enumerate()
                .min_by_key(|(_, item)| {
                    let sb = seen_bucket.get(&item.1).copied().unwrap_or(0);
                    let sl = seen_level.get(&item.2).copied().unwrap_or(0);
                    let ss = seen_subjur.get(&item.3).copied().unwrap_or(0);
                    let sv = seen_venue.get(&item.4).copied().unwrap_or(0);
                    let se = seen_era.get(&item.5).copied().unwrap_or(0);
                    let new_bucket = !item.1.is_empty() && sb == 0;
                    let new_level = !item.2.is_empty() && sl == 0;
                    let new_subjur = !item.3.is_empty() && ss == 0;
                    let new_venue = !item.4.is_empty() && sv == 0;
                    (
                        item.0 >= 2,
                        !new_bucket,
                        !new_level,
                        !new_subjur,
                        !new_venue,
                        sb * 4 + sl * 3 + ss * 3 + sv * 2 + se,
                        item.0,
                        item.6,
                        item.7.doc.as_str(),
                    )
                })
                .map(|(idx, _)| idx)
                .unwrap();
            let chosen = pool.swap_remove(best_idx);
            if !chosen.1.is_empty() { *seen_bucket.entry(chosen.1).or_default() += 1; }
            if !chosen.2.is_empty() { *seen_level.entry(chosen.2).or_default() += 1; }
            if !chosen.3.is_empty() { *seen_subjur.entry(chosen.3).or_default() += 1; }
            if !chosen.4.is_empty() { *seen_venue.entry(chosen.4).or_default() += 1; }
            if !chosen.5.is_empty() { *seen_era.entry(chosen.5).or_default() += 1; }
            jur_ordered.push((jur.clone(), chosen.7));
        }
        by_jur.insert(jur, jur_ordered);
    }
    Ok((by_jur, counts))
}

pub(super) fn batch(
    bench: &Path,
    workers: NonZeroUsize,
    model: &str,
    effort: &str,
    limit: Option<usize>,
    per_jur: Option<usize>,
) -> Result<()> {
    let root = bench.join("local-data/gold-responses/version3");
    fs::create_dir_all(&root)?;
    let config = serde_json::json!({
        "origin": "machine_test", "run_id": "common-law-cite-version3",
        "prompt_sha256": corpus::sha256_hex(include_bytes!("prompt.txt")),
        "schema_sha256": corpus::sha256_hex(packet::SCHEMA.as_bytes()),
        "model": model, "effort": effort
    });
    let meta_name = if model == MODEL && effort == "high" {
        "batch.json".to_owned()
    } else {
        format!("batch.{model}.{effort}.json")
    };
    let meta = root.join(meta_name);
    if meta.try_exists()? {
        if serde_json::from_slice::<serde_json::Value>(&fs::read(&meta)?)? != config {
            return Err("version3 run configuration changed".into());
        }
    } else {
        responses::save(&meta, &serde_json::to_vec_pretty(&config)?)?;
    }
    let existing = existing_rows(&bench.join("public/gold/version3"))?;
    let mut jur_done: HashMap<String, usize> = HashMap::new();
    for (j, _) in existing.values() {
        *jur_done.entry(j.clone()).or_default() += 1;
    }
    if per_jur.is_some() {
        for entry in fs::read_dir(&root)? {
            let dir = entry?.path();
            if dir.is_dir() && dir.join("gold.json").try_exists()? && dir.join("run.json").try_exists()? {
                let run: Run = serde_json::from_slice(&fs::read(dir.join("run.json"))?)?;
                if !existing.contains_key(&run.doc) {
                    *jur_done.entry(run.jurisdiction).or_default() += 1;
                }
            }
        }
    }
    let mut by_jur_queue: HashMap<String, std::collections::VecDeque<(String, Sample, std::path::PathBuf, bool)>> = HashMap::new();
    let mut flat_queue = Vec::new();
    let mut deferred = Vec::new();
    let mut rejected = 0usize;
    let source_items: Vec<(String, Sample)> = if per_jur.is_some() {
        let mut attempted = std::collections::HashSet::new();
        for entry in fs::read_dir(&root)? {
            let dir = entry?.path();
            if dir.is_dir() {
                if let Some(name) = dir.file_name().and_then(|s| s.to_str()) {
                    attempted.insert(name.to_owned());
                }
            }
        }
        let (map, _) = diverse_sample(bench, &existing, &attempted)?;
        map.into_values().flatten().collect()
    } else {
        sample(bench)?
    };
    for (j, item) in source_items {
        let dir = root.join(&item.doc);
        if existing.contains_key(&item.doc) || dir.join("gold.json").try_exists()? {
            continue;
        }
        let entry = if !dir.try_exists()? {
            Some((j.clone(), item, dir, false))
        } else if dir.join("gold.provider.json").try_exists()?
            && (model != MODEL || quota_refusal(&fs::read(dir.join("gold.provider.json"))?))
        {
            if per_jur.is_none() {
                deferred.push((j.clone(), item, dir, true));
                None
            } else {
                None
            }
        } else {
            rejected += 1;
            None
        };
        if let Some(task) = entry {
            if per_jur.is_some() {
                by_jur_queue.entry(j).or_default().push_back(task);
            } else {
                flat_queue.push(task);
            }
        }
    }
    struct QueueState {
        flat: std::collections::VecDeque<(String, Sample, std::path::PathBuf, bool)>,
        by_jur: HashMap<String, std::collections::VecDeque<(String, Sample, std::path::PathBuf, bool)>>,
        done: HashMap<String, usize>,
        in_flight: HashMap<String, usize>,
    }
    let untried_count = if per_jur.is_some() {
        by_jur_queue.values().map(std::collections::VecDeque::len).sum::<usize>()
    } else {
        flat_queue.len()
    };
    println!(
        "{untried_count} untried, {} retryable, {rejected} skipped/review (limit={limit:?}, per_jur={per_jur:?})",
        deferred.len()
    );
    let todo = Mutex::new(QueueState {
        flat: flat_queue.into_iter().chain(deferred).collect(),
        by_jur: by_jur_queue,
        done: jur_done,
        in_flight: HashMap::new(),
    });
    let failures = Mutex::new(if per_jur.is_some() { 0 } else { rejected });
    let accepted = AtomicUsize::new(0);
    let reserved = AtomicUsize::new(0);
    let stopped = AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..workers.get() {
            s.spawn(|| {
                while !stopped.load(Relaxed) {
                    if let Some(cap) = limit {
                        let mut cur = reserved.load(Relaxed);
                        let ok = loop {
                            if cur >= cap { break false; }
                            match reserved.compare_exchange_weak(cur, cur + 1, Relaxed, Relaxed) {
                                Ok(_) => break true,
                                Err(next) => cur = next,
                            }
                        };
                        if !ok { break; }
                    }
                    let next_task = {
                        let mut st = todo.lock().unwrap();
                        if let Some(target) = per_jur {
                            let mut jurs: Vec<String> = st
                                .by_jur
                                .iter()
                                .filter(|(j, q)| {
                                    !q.is_empty()
                                        && st.done.get(*j).copied().unwrap_or(0)
                                            + st.in_flight.get(*j).copied().unwrap_or(0)
                                            < target
                                })
                                .map(|(j, _)| j.clone())
                                .collect();
                            jurs.sort_by_key(|j| {
                                (
                                    st.done.get(j).copied().unwrap_or(0)
                                        + st.in_flight.get(j).copied().unwrap_or(0),
                                    j.clone(),
                                )
                            });
                            jurs.first().cloned().and_then(|j| {
                                *st.in_flight.entry(j.clone()).or_default() += 1;
                                st.by_jur.get_mut(&j).and_then(std::collections::VecDeque::pop_front)
                            })
                        } else {
                            st.flat.pop_front()
                        }
                    };
                    let Some((j, item, dir, retry)) = next_task else {
                        if limit.is_some() {
                            reserved.fetch_sub(1, Relaxed);
                        }
                        break;
                    };
                    let attempt = || -> Result<()> {
                        let (row, doc) = source(bench, &j, &item.doc)?;
                        if doc.sha256 != item.sha256 || row.jurisdiction != j {
                            return Err("manifest source changed".into());
                        }
                        if retry {
                            let archive = responses::new_run(&root.join("rate-limited"))?;
                            fs::rename(&dir, archive.join(&item.doc))?;
                        }
                        fs::create_dir(&dir)?;
                        annotate(&dir, &row, &doc, model, effort)
                    };
                    match attempt() {
                        Ok(()) => {
                            if per_jur.is_some() {
                                let mut st = todo.lock().unwrap();
                                *st.done.entry(j.clone()).or_default() += 1;
                                if let Some(v) = st.in_flight.get_mut(&j) {
                                    *v = v.saturating_sub(1);
                                }
                            }
                            let done = accepted.fetch_add(1, Relaxed) + 1;
                            if let Some(cap) = limit.filter(|&cap| done >= cap) {
                                println!("Reached limit {cap} accepted docs");
                            }
                        }
                        Err(e) => {
                            if per_jur.is_some() {
                                let mut st = todo.lock().unwrap();
                                if let Some(v) = st.in_flight.get_mut(&j) {
                                    *v = v.saturating_sub(1);
                                }
                            }
                            if limit.is_some() {
                                reserved.fetch_sub(1, Relaxed);
                            }
                            eprintln!("{}: {e}", item.doc);
                            *failures.lock().unwrap() += 1;
                            // A rejected annotation is local to the document. Stop issuing
                            // requests on provider, quota or storage failures.
                            if fs::read(dir.join("gold.provider.json"))
                                .ok()
                                .and_then(|bytes| responses::payload(&bytes).ok())
                                .is_none()
                            {
                                stopped.store(true, Relaxed);
                            }
                        }
                    }
                }
            });
        }
    });
    let done = accepted.into_inner();
    let n = failures.into_inner().unwrap();
    println!("Batch summary: {done} accepted, {n} rejected/review");
    if let Some(target) = per_jur {
        let st = todo.into_inner().unwrap();
        let short: Vec<_> = st.done.iter().filter(|&(_, &c)| c < target).collect();
        if short.is_empty() {
            return Ok(());
        }
        return Err(format!("jurisdictions below {target}: {short:?}").into());
    }
    if limit.is_some_and(|cap| done >= cap) {
        return Ok(());
    }
    if n != 0 {
        return Err(format!("{n} attempted documents without accepted gold").into());
    }
    Ok(())
}

pub(super) fn replay(bench: &Path, dir: &Path) -> Result<()> {
    let run: Run = serde_json::from_slice(&fs::read(dir.join("run.json"))?)?;
    let (_, doc) = source(bench, &run.jurisdiction, &run.doc)?;
    let gold = dir.join("gold.json");
    let stored = gold.try_exists()?.then(|| fs::read(&gold)).transpose()?;
    let n = verify(
        &doc.text,
        &run.doc,
        &run.sha256,
        &fs::read_to_string(dir.join("prompt.txt"))?,
        &fs::read(dir.join("gold.provider.json"))?,
        stored.as_deref(),
    )?;
    let status = if stored.is_some() {
        "matches accepted gold"
    } else {
        "raw only, no accepted gold"
    };
    println!("{}: {n} checked mentions ({status})", run.doc);
    Ok(())
}

// Keep the provider's tagged mentions intact. Existing rows may have been
// corrected in review, so importing more replies must never replace them.
pub(super) fn collect(bench: &Path) -> Result<()> {
    use std::io::Write;
    let out = bench.join("public/gold/version3");
    let existing = existing_rows(&out)?;
    let responses_root = bench.join("local-data/gold-responses/version3");
    let mut dirs = Vec::new();
    if responses_root.try_exists()? {
        for entry in fs::read_dir(&responses_root)? {
            let dir = entry?.path();
            if dir.is_dir() && dir.join("gold.json").try_exists()? && dir.join("run.json").try_exists()? {
                let run: Run = serde_json::from_slice(&fs::read(dir.join("run.json"))?)?;
                dirs.push((run, dir));
            }
        }
    }
    dirs.sort_by(|(a, _), (b, _)| a.jurisdiction.cmp(&b.jurisdiction).then(a.doc.cmp(&b.doc)));
    let mut added = 0;
    for (run, dir) in dirs {
        let j = &run.jurisdiction;
        if let Some((jur, hash)) = existing.get(&run.doc) {
            if jur != j || hash != &run.sha256 {
                return Err(format!("{}: existing document changed", run.doc).into());
            }
            continue;
        }
        let accepted = dir.join("gold.json");
        let (row, doc) = source(bench, j, &run.doc)?;
        if doc.sha256 != run.sha256 || row.jurisdiction != *j {
            return Err(format!("{}: run metadata mismatch", run.doc).into());
        }
        let raw = fs::read(&accepted)?;
        let provider = fs::read(dir.join("gold.provider.json"))?;
        let prompt = fs::read_to_string(dir.join("prompt.txt"))?;
        if prompt != render(&row, &doc.text)
            || fs::read_to_string(dir.join("schema.json"))? != packet::SCHEMA
        {
            return Err(format!("{}: different prompt or schema", run.doc).into());
        }
        verify(
            &doc.text,
            &run.doc,
            &run.sha256,
            &prompt,
            &provider,
            Some(&raw),
        )?;
        let mut packet: serde_json::Value = serde_json::from_slice(&raw)?;
        let mut record = serde_json::json!({
            "doc": run.doc, "sha256": run.sha256, "model": run.model
        });
        record["authorities"] = packet["authorities"].take();
        record["mentions"] = packet["mentions"].take();
        let mut line = serde_json::to_vec(&record)?;
        line.push(b'\n');
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(out.join(format!("{j}.jsonl")))?
            .write_all(&line)?;
        added += 1;
    }
    println!(
        "{} version3 documents ({added} new)",
        existing.len() + added
    );
    Ok(())
}

fn verify(
    doc: &CharText,
    id: &str,
    hash: &str,
    prompt: &str,
    provider: &[u8],
    stored: Option<&[u8]>,
) -> Result<usize> {
    if hash != corpus::sha256_hex(doc.text.as_bytes()) {
        return Err("source digest changed".into());
    }
    let header = prompt
        .trim_end_matches(['\r', '\n'])
        .strip_suffix(&format!("\n{}", format_numbered_lines(doc)))
        .and_then(|p| p.trim_end_matches('\r').lines().next_back());
    if header != Some(format!("DOCUMENT LINES (`{id}`):").as_str()) {
        return Err("document ID or source lines differ from the archived prompt".into());
    }
    let raw = responses::payload(provider)?;
    if stored.is_some_and(|bytes| bytes != raw.as_bytes()) {
        return Err("gold differs from the provider response".into());
    }
    Ok(packet::check(doc, &raw)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduling_keeps_the_same_sixteen_texts_per_jurisdiction() {
        let bench = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks");
        let panel = sample(&bench).unwrap();
        let files = corpus::jurisdiction_files(&bench.join("public/gold/version2")).unwrap();
        for (jur, file) in files {
            let source = corpus::read_jsonl::<Sample>(&file).unwrap();
            let expected: std::collections::HashSet<_> =
                source[..16].iter().map(|x| &x.doc).collect();
            let actual: std::collections::HashSet<_> = panel
                .iter()
                .filter(|(j, _)| j == &jur)
                .map(|(_, x)| &x.doc)
                .collect();
            assert_eq!(actual, expected);
            for round in panel.chunks_exact(16) {
                assert_eq!(round.iter().filter(|(j, _)| j == &jur).count(), 1);
            }
        }
    }

    #[test]
    fn retry_only_a_quota_refusal_without_a_response() {
        assert!(quota_refusal(
            br#"{"is_error":true,"api_error_status":429,"result":"Usage limit"}"#
        ));
        for bytes in [
            r#"{"is_error":false,"structured_output":{"mentions":[]}}"#,
            r#"{"is_error":true,"api_error_status":429,"structured_output":{"mentions":[]}}"#,
            r#"{"is_error":true,"api_error_status":429,"result":"{\"mentions\":[]}"}"#,
            r#"{"is_error":true,"api_error_status":401}"#,
            "",
        ] {
            assert!(!quota_refusal(bytes.as_bytes()));
        }
    }

    #[test]
    fn replay_binds_response_to_source_and_preserves_associations() {
        let doc = CharText::new("X 1, 9\nY 4\nId.".into());
        let hash = corpus::sha256_hex(doc.text.as_bytes());
        let prompt = "Instructions\nDOCUMENT LINES (`doc`):\n1 | X 1, 9\n2 | Y 4\n3 | Id.\n";
        let raw = r#"{"authorities":[{"id":7,"type":"journal"},{"id":2,"type":"book"}],"mentions":[
          {"auth":7,"role":"intro","line":1,"text":"<cite>X <pages>1</pages></cite>, <pin>9</pin>"},
          {"auth":2,"role":"intro","line":2,"text":"<name>Y</name> <pin>4</pin>"},
          {"auth":7,"line":3,"text":"<cite>Id.</cite>"}
        ]}"#;
        let provider = format!(r#"{{"is_error":false,"structured_output":{raw}}}"#);
        let replay = |digest: &str, lines: &str, gold: &str| {
            verify(
                &doc,
                "doc",
                digest,
                lines,
                provider.as_bytes(),
                Some(gold.as_bytes()),
            )
        };
        assert_eq!(replay(&hash, prompt, raw).unwrap(), 3);
        assert_eq!(
            verify(&doc, "doc", &hash, prompt, provider.as_bytes(), None).unwrap(),
            3
        );
        assert!(replay(&hash, &prompt.replace("doc", "other"), raw).is_err());
        assert!(replay("wrong", prompt, raw).is_err());
        assert!(replay(&hash, &prompt.replace("2 | Y", "2 | X"), raw).is_err());
        let relinked = raw.replace(r#"{"auth":7,"line":3"#, r#"{"auth":2,"line":3"#);
        assert!(packet::check(&doc, &relinked).is_ok());
        assert!(replay(&hash, prompt, &relinked).is_err());
    }

    #[test]
    fn render_places_local_notes_before_examples_and_doc_lines() {
        let doc = CharText::new("Sample line".into());
        for (jur, expected_note) in [
            ("us", "410 U.S. 113, 153 (1973)"),
            ("in", "AIR 2005 Ker. 115"),
        ] {
            let row: ManifestRow = serde_json::from_str(&format!(
                r#"{{"id":"doc-{jur}","corpus_path":"doc.txt","jurisdiction":"{jur}","bucket":"judgment"}}"#
            ))
            .unwrap();
            let rendered = render(&row, &doc);
            let ctx = rendered.find("DOCUMENT CONTEXT:").unwrap();
            let note = rendered.find(expected_note).unwrap();
            let ex = rendered.find("Examples (illustrative line numbers)").unwrap();
            let lines = rendered.find("DOCUMENT LINES (`doc-").unwrap();
            assert!(ctx < note && note < ex && ex < lines, "{jur}");
            for placeholder in ["{doc_context}", "{local_rules}", "{doc_id}", "{numbered_lines}"] {
                assert!(!rendered.contains(placeholder), "{placeholder}");
            }
        }
    }

    #[test]
    fn diverse_sample_covers_all_jurisdictions_and_multiple_buckets() {
        let bench = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks");
        let existing = existing_rows(&bench.join("public/gold/version3")).unwrap();
        let (by_jur, counts) = diverse_sample(&bench, &existing, &Default::default()).unwrap();
        assert_eq!(by_jur.len(), 16);
        assert_eq!(counts.len(), 16);
        for (jur, items) in &by_jur {
            let have = counts[jur];
            assert!(
                have + items.len() >= 250,
                "{jur} should have ample manifest candidates"
            );
        }
    }
}
