use super::{
    citation_form_name, collapse_ws, fnv1a_hash, load_doc, overlap_len, parse_csv_set, read_jsonl,
    AuthorityEntry, AutoAcceptEntry, CandidateEntry, CharText, DocFieldOnly, DocIndex,
    EyeciteCacheFile, EyeciteCite, EyeciteDocEntry, ManifestRow, PacketIndexFile, SpanRef,
};
use legal_citations::api::{extract, ExtractRequest, ExtractResponse};
use legal_citations::model::{Citation, Form, NoteRange};
use legal_citations::{OffsetUnit, Options};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) struct NormalizedCite {
    pub(super) form: String,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) full_start: usize,
    pub(super) full_end: usize,
    pub(super) text: String,
    pub(super) target: Option<SpanRef>,
    pub(super) target_part: Option<SpanRef>,
}

pub(super) fn extract_engine_cites(
    text: &str,
    notes: Vec<NoteRange>,
    jurisdiction_priority: Vec<String>,
    split_tier: legal_citations::SplitTier,
) -> Result<Vec<NormalizedCite>, String> {
    let req = ExtractRequest {
        text: text.to_owned(),
        options: Options {
            resolve: true,
            notes: if notes.is_empty() { None } else { Some(notes) },
            jurisdiction_priority,
            split_tier,
            ..Options::default()
        },
        offset_unit: OffsetUnit::Char,
    };
    let resp: ExtractResponse = extract(&req).map_err(|e| format!("extract error: {e}"))?;
    let by_idx: HashMap<usize, &Citation> = resp.citations.iter().map(|c| (c.index, c)).collect();
    let res_map: HashMap<usize, usize> = resp
        .resolutions
        .iter()
        .enumerate()
        .map(|(pos, r)| (r.index, pos))
        .collect();

    let mut out = Vec::with_capacity(resp.citations.len());
    for c in &resp.citations {
        let form = citation_form_name(c.form).to_owned();
        let (full_start, full_end) = if c.full_span.end > c.full_span.start {
            (c.full_span.start, c.full_span.end)
        } else {
            (c.span.start, c.span.end)
        };
        let mut target = None;
        let mut target_part = None;
        if c.form != Form::Full {
            if let Some(&r_pos) = res_map.get(&c.index) {
                let res = &resp.resolutions[r_pos];
                if let Some(ant_idx) = res.antecedent {
                    if let Some(ant) = by_idx.get(&ant_idx) {
                        let span = if ant.full_span.end > ant.full_span.start {
                            &ant.full_span
                        } else {
                            &ant.span
                        };
                        target = Some(SpanRef {
                            start: span.start,
                            end: span.end,
                            text: span.text.clone(),
                        });
                    }
                } else if let Some(sp_idx) = res.source_part {
                    if let Some(part) = resp.source_parts.get(sp_idx) {
                        target = Some(SpanRef {
                            start: part.start,
                            end: part.end,
                            text: part.text.clone(),
                        });
                    }
                }
                if let Some(tp_idx) = res.target_part {
                    if let Some(part) = resp.source_parts.get(tp_idx) {
                        target_part = Some(SpanRef {
                            start: part.start,
                            end: part.end,
                            text: part.text.clone(),
                        });
                    }
                }
            }
        }
        out.push(NormalizedCite {
            form,
            start: c.span.start,
            end: c.span.end,
            full_start,
            full_end,
            text: c.span.text.clone(),
            target,
            target_part,
        });
    }
    Ok(out)
}

fn build_authorities(
    doc: &CharText,
    eng_cites: &[NormalizedCite],
    eye_cites: &[EyeciteCite],
) -> Vec<AuthorityEntry> {
    let mut entries: Vec<(usize, usize, usize, usize)> = Vec::new();
    for c in eng_cites {
        if c.form == "full" {
            entries.push((c.start, c.end, c.full_start, c.full_end));
        } else if let Some(t) = &c.target {
            if !entries.iter().any(|&(cs, ce, fs, fe)| {
                overlap_len(cs, ce, t.start, t.end) > 0 || overlap_len(fs, fe, t.start, t.end) > 0
            }) {
                entries.push((t.start, t.end, t.start, t.end));
            }
        }
    }

    for y in eye_cites {
        let ys = y.full_start.unwrap_or(y.start).min(y.start);
        let ye = y.full_end.unwrap_or(y.end).max(y.end);
        if y.form == "full"
            && !entries
                .iter()
                .any(|&(cs, ce, _, _)| overlap_len(cs, ce, y.start, y.end) > 0)
        {
            entries.push((y.start, y.end, ys, ye));
        } else if let Some(t) = &y.target {
            if !entries.iter().any(|&(cs, ce, fs, fe)| {
                overlap_len(cs, ce, t.start, t.end) > 0 || overlap_len(fs, fe, t.start, t.end) > 0
            }) {
                entries.push((t.start, t.end, t.start, t.end));
            }
        }
    }

    entries.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| b.3.cmp(&a.3)));
    entries
        .into_iter()
        .enumerate()
        .map(|(i, (cs, ce, fs, fe))| {
            let text = doc.slice(fs, fe).unwrap_or("").to_owned();
            AuthorityEntry {
                aid: format!("A{}", i + 1),
                core_start: cs,
                core_end: ce,
                start: fs,
                end: fe,
                text,
            }
        })
        .collect()
}

fn find_authority_id(authorities: &[AuthorityEntry], target: &SpanRef) -> Option<String> {
    let mut best_aid = None;
    let mut best_ov = 0;
    for a in authorities {
        let ov = overlap_len(a.start, a.end, target.start, target.end)
            .max(overlap_len(a.core_start, a.core_end, target.start, target.end));
        if ov > best_ov {
            best_ov = ov;
            best_aid = Some(a.aid.clone());
        }
    }
    best_aid
}

fn has_ibid_risk(doc: &CharText, cand_start: usize) -> bool {
    const TRIGGERS: &[&str] = &[
        "cert. denied",
        "vacated",
        "aff'd",
        "affirmed",
        "rev'd",
        "reversed",
        "overruled",
        "quoting",
        "citing",
        "quoted in",
        ";",
        "§",
        "u.s.c",
        "stat.",
        "fed. r.",
        "civ. r.",
        "rule ",
        "code",
    ];
    let win_start = cand_start.saturating_sub(300);
    let Some(window) = doc.slice(win_start, cand_start) else {
        return false;
    };
    let lower = window.to_lowercase();
    TRIGGERS.iter().any(|t| lower.contains(t))
}

fn match_eyecite(
    eye_cites: &[EyeciteCite],
    matched: &HashSet<usize>,
    start: usize,
    end: usize,
    full_start: usize,
    full_end: usize,
) -> Option<usize> {
    let mut best_idx = None;
    let mut best_ov = 0;
    for (idx, y) in eye_cites.iter().enumerate() {
        if matched.contains(&idx) {
            continue;
        }
        let ys = y.full_start.unwrap_or(y.start);
        let ye = y.full_end.unwrap_or(y.end);
        let ov = overlap_len(y.start, y.end, start, end)
            .max(overlap_len(ys, ye, full_start, full_end));
        if ov > best_ov {
            best_ov = ov;
            best_idx = Some(idx);
        }
    }
    best_idx
}

pub(super) fn run(args: super::PacketsArgs) -> Result<bool, String> {
    let manifest_path: &Path = &args.manifest;
    let out_dir: &Path = &args.out_dir;
    let corpus_root = args.corpus_root.as_deref();
    let buckets_csv = args.buckets.as_deref();
    let eras_csv = args.eras.as_deref();
    let jurisdictions_csv = args.jurisdictions.as_deref();
    let ids_csv = args.ids.as_deref();
    let limit = args.limit;
    let exclude_gold = args.exclude_gold.as_deref();
    let eyecite_cache_path = args.eyecite_cache.as_deref();
    let extents_pack = args.extents_pack.as_deref();
    let spot_check_pct = args.spot_check_pct;
    let emit_recall = args.emit_recall;
    if let Some(pack_path) = extents_pack {
        let pack = fs::read_to_string(pack_path)
            .map_err(|e| format!("read extents pack {}: {e}", pack_path.display()))?;
        legal_citations::register_extents(&pack);
    }

    let eyecite_by_id: HashMap<String, EyeciteDocEntry> = match eyecite_cache_path {
        Some(path) => {
            let raw = fs::read_to_string(path)
                .map_err(|e| format!("read eyecite cache {}: {e}", path.display()))?;
            let parsed: EyeciteCacheFile = serde_json::from_str(&raw)
                .map_err(|e| format!("parse eyecite cache {}: {e}", path.display()))?;
            parsed.by_id
        }
        None => HashMap::new(),
    };

    let exclude_docs: HashSet<String> = match exclude_gold {
        Some(path) => read_jsonl::<DocFieldOnly>(path)?
            .into_iter()
            .map(|r| r.doc)
            .collect(),
        None => HashSet::new(),
    };

    let bucket_filter = parse_csv_set(buckets_csv);
    let era_filter = parse_csv_set(eras_csv);
    let jurisdiction_filter = parse_csv_set(jurisdictions_csv);
    let id_filter = parse_csv_set(ids_csv);

    let manifest: Vec<ManifestRow> = read_jsonl(manifest_path)?;
    let selected: Vec<ManifestRow> = manifest
        .into_iter()
        .filter(|row| !exclude_docs.contains(&row.id))
        .filter(|row| bucket_filter.as_ref().is_none_or(|b| b.contains(&row.bucket)))
        .filter(|row| era_filter.as_ref().is_none_or(|e| e.contains(&row.era)))
        .filter(|row| {
            jurisdiction_filter
                .as_ref()
                .is_none_or(|j| j.contains(&row.jurisdiction))
        })
        .filter(|row| id_filter.as_ref().is_none_or(|ids| ids.contains(&row.id)))
        .take(limit.unwrap_or(usize::MAX))
        .collect();

    let packets_dir = out_dir.join("packets");
    fs::create_dir_all(&packets_dir)
        .map_err(|e| format!("create {}: {e}", packets_dir.display()))?;
    let recall_dir = out_dir.join("recall");
    if emit_recall {
        fs::create_dir_all(&recall_dir)
            .map_err(|e| format!("create {}: {e}", recall_dir.display()))?;
    }

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(selected.len().max(1));
    let next_idx = AtomicUsize::new(0);
    let spot_pct = u64::from(spot_check_pct);

    let per_worker = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            handles.push(scope.spawn(|| -> Result<Vec<(usize, DocIndex, usize, usize, usize)>, String> {
                let mut local = Vec::new();
                loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= selected.len() {
                        break;
                    }
                    let (doc_index, doc_auto, doc_spot, doc_review) = process_doc(
                        &selected[idx],
                        corpus_root,
                        manifest_path,
                        &eyecite_by_id,
                        &packets_dir,
                        &recall_dir,
                        spot_pct,
                        emit_recall,
                    )?;
                    local.push((idx, doc_index, doc_auto, doc_spot, doc_review));
                }
                Ok(local)
            }));
        }
        let mut all = Vec::with_capacity(workers);
        for h in handles {
            let chunk = h
                .join()
                .map_err(|_| "gold-packets worker panicked".to_owned())??;
            all.push(chunk);
        }
        Ok::<Vec<Vec<(usize, DocIndex, usize, usize, usize)>>, String>(all)
    })?;

    let mut ordered: Vec<Option<(DocIndex, usize, usize, usize)>> =
        (0..selected.len()).map(|_| None).collect();
    for chunk in per_worker {
        for (idx, doc_index, doc_auto, doc_spot, doc_review) in chunk {
            ordered[idx] = Some((doc_index, doc_auto, doc_spot, doc_review));
        }
    }

    let mut doc_indices = Vec::with_capacity(selected.len());
    let mut total_review = 0usize;
    let mut total_spot = 0usize;
    let mut total_auto = 0usize;
    for item in ordered {
        let (doc_index, doc_auto, doc_spot, doc_review) =
            item.expect("every selected doc processed");
        total_auto += doc_auto;
        total_spot += doc_spot;
        total_review += doc_review;
        doc_indices.push(doc_index);
    }

    let index_path = out_dir.join("index.json");
    let index_file = File::create(&index_path)
        .map_err(|e| format!("create {}: {e}", index_path.display()))?;
    serde_json::to_writer_pretty(BufWriter::new(index_file), &PacketIndexFile { docs: doc_indices })
        .map_err(|e| format!("write {}: {e}", index_path.display()))?;

    println!(
        "Generated packets for {} docs in {}: auto_accept={}, spot_check={}, review={}",
        selected.len(),
        out_dir.display(),
        total_auto,
        total_spot,
        total_review
    );
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn process_doc(
    row: &ManifestRow,
    corpus_root: Option<&Path>,
    manifest_path: &Path,
    eyecite_by_id: &HashMap<String, EyeciteDocEntry>,
    packets_dir: &Path,
    recall_dir: &Path,
    spot_pct: u64,
    emit_recall: bool,
) -> Result<(DocIndex, usize, usize, usize), String> {
    let loaded = load_doc(
        &row.corpus_path,
        row.units_file.as_deref(),
        corpus_root,
        manifest_path,
    )?;
    let doc = &loaded.text;
    let eng_cites = extract_engine_cites(
        &doc.text,
        loaded.notes,
        Vec::new(),
        legal_citations::SplitTier::Safe,
    )?;
    let eye_cites = eyecite_by_id
        .get(&row.id)
        .map(|e| e.citations.as_slice())
        .unwrap_or(&[]);

    let authorities = build_authorities(doc, &eng_cites, eye_cites);
    let doc_hash = fnv1a_hash(&row.id);

    // Align non-full citations (ignoring bare `unknown` tokens unless matched to an engine non-full cite)
    struct RawCand {
        form: String,
        start: usize,
        end: usize,
        full_start: usize,
        full_end: usize,
        text: String,
        eng_target: Option<SpanRef>,
        eye_target: Option<SpanRef>,
    }

    let mut raw_cands: Vec<RawCand> = Vec::new();
    let mut matched_eye = HashSet::new();

    for ec in &eng_cites {
        if ec.form == "full" || ec.form == "unknown" {
            continue;
        }
        let ym = match_eyecite(
            eye_cites,
            &matched_eye,
            ec.start,
            ec.end,
            ec.full_start,
            ec.full_end,
        );
        let eye_target = ym.and_then(|idx| {
            matched_eye.insert(idx);
            eye_cites[idx].target.as_ref().map(|t| SpanRef {
                start: t.start,
                end: t.end,
                text: doc.slice(t.start, t.end).unwrap_or(&t.text).to_owned(),
            })
        });
        raw_cands.push(RawCand {
            form: ec.form.clone(),
            start: ec.start,
            end: ec.end,
            full_start: ec.full_start,
            full_end: ec.full_end,
            text: doc.slice(ec.start, ec.end).unwrap_or(&ec.text).to_owned(),
            eng_target: ec.target.clone(),
            eye_target,
        });
    }

    for (idx, y) in eye_cites.iter().enumerate() {
        if matched_eye.contains(&idx) || y.form == "full" || y.form == "unknown" {
            continue;
        }
        let ys = y.full_start.unwrap_or(y.start);
        let ye = y.full_end.unwrap_or(y.end);
        raw_cands.push(RawCand {
            form: y.form.clone(),
            start: y.start,
            end: y.end,
            full_start: ys,
            full_end: ye,
            text: doc.slice(y.start, y.end).unwrap_or(&y.text).to_owned(),
            eng_target: None,
            eye_target: y.target.as_ref().map(|t| SpanRef {
                start: t.start,
                end: t.end,
                text: doc.slice(t.start, t.end).unwrap_or(&t.text).to_owned(),
            }),
        });
    }

    raw_cands.sort_by_key(|c| (c.start, c.end));

    let mut candidates = Vec::new();
    let mut auto_accepts = Vec::new();
    let mut next_cid = 1usize;
    let mut doc_auto = 0usize;
    let mut doc_spot = 0usize;
    let mut doc_review = 0usize;

    for (idx, rc) in raw_cands.into_iter().enumerate() {
        let both_same_target = match (&rc.eng_target, &rc.eye_target) {
            (Some(et), Some(yt)) => overlap_len(et.start, et.end, yt.start, yt.end) > 0,
            _ => false,
        };
        let risk = rc.form == "ibid" && has_ibid_risk(doc, rc.start);
        let is_auto = both_same_target && !risk;

        let eng_aid = rc
            .eng_target
            .as_ref()
            .and_then(|t| find_authority_id(&authorities, t));
        let eye_aid = rc
            .eye_target
            .as_ref()
            .and_then(|t| find_authority_id(&authorities, t));

        let is_spot = is_auto
            && ((doc_hash ^ ((idx as u64).wrapping_mul(0x9E37_79B1))) % 100) < spot_pct;

        let assigned_cid = if !is_auto || is_spot {
            let cid = format!("C{next_cid}");
            next_cid += 1;
            Some(cid)
        } else {
            None
        };

        if is_auto {
            doc_auto += 1;
            if is_spot {
                doc_spot += 1;
            }
            let et = rc.eng_target.as_ref().expect("auto-accept has target");
            // Prefer the engine's target span (typically wider style-bearing full_span).
            auto_accepts.push(AutoAcceptEntry {
                cid: assigned_cid.clone(),
                form: rc.form.clone(),
                start: rc.start,
                end: rc.end,
                full_start: rc.full_start,
                full_end: rc.full_end,
                text: rc.text.clone(),
                target: et.clone(),
            });
        }

        if let Some(cid) = assigned_cid {
            let tag = if is_spot {
                "SPOT_CHECK".to_owned()
            } else {
                doc_review += 1;
                if both_same_target {
                    "RISK_IBID".to_owned()
                } else {
                    match (&rc.eng_target, &rc.eye_target) {
                        (None, None) => "BOTH_UNRESOLVED".to_owned(),
                        (Some(_), None) => "DISAGREE:engine_only".to_owned(),
                        (None, Some(_)) => "DISAGREE:eyecite_only".to_owned(),
                        (Some(_), Some(_)) => "DISAGREE:both_diff".to_owned(),
                    }
                }
            };

            candidates.push(CandidateEntry {
                cid,
                form: rc.form,
                tag,
                start: rc.start,
                end: rc.end,
                full_start: rc.full_start,
                full_end: rc.full_end,
                text: rc.text,
                eng_aid,
                eng_target: rc.eng_target,
                eye_aid,
                eye_target: rc.eye_target,
                auto_accepted: is_auto,
            });
        }
    }

    write_packet_markdown(
        &packets_dir.join(format!("{}.md", row.id)),
        row,
        doc,
        &authorities,
        &candidates,
        auto_accepts.len(),
    )?;

    if emit_recall {
        write_recall_file(
            &recall_dir.join(format!("{}.txt", row.id)),
            doc,
            &eng_cites,
            eye_cites,
        )?;
    }

    let doc_index = DocIndex {
        id: row.id.clone(),
        corpus_path: row.corpus_path.clone(),
        units_file: row.units_file.clone(),
        bucket: row.bucket.clone(),
        era: row.era.clone(),
        reporter: row.reporter.clone(),
        jurisdiction: row.jurisdiction.clone(),
        style: row.style.clone(),
        authorities,
        candidates,
        auto_accepts,
    };
    Ok((doc_index, doc_auto, doc_spot, doc_review))
}

fn write_packet_markdown(
    path: &Path,
    row: &ManifestRow,
    doc: &CharText,
    authorities: &[AuthorityEntry],
    candidates: &[CandidateEntry],
    auto_count: usize,
) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    let mut out = BufWriter::new(file);

    writeln!(out, "# Document `{}`", row.id).map_err(|e| e.to_string())?;
    writeln!(
        out,
        "- bucket: `{}` | era: `{}` | reporter: `{}` | cite: `{}` | title: {}",
        row.bucket, row.era, row.reporter, row.cite, row.title
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "- auto_accepts: {} | candidates_in_packet: {} (spot_check + review)\n",
        auto_count,
        candidates.len()
    )
    .map_err(|e| e.to_string())?;

    writeln!(out, "## Authorities").map_err(|e| e.to_string())?;
    for a in authorities {
        writeln!(
            out,
            "- **[{}]** ({}..{}) {}",
            a.aid,
            a.start,
            a.end,
            collapse_ws(&a.text)
        )
        .map_err(|e| e.to_string())?;
    }

    writeln!(out, "\n## Candidates").map_err(|e| e.to_string())?;
    for c in candidates {
        let eng_desc = match (&c.eng_aid, &c.eng_target) {
            (Some(aid), Some(t)) => format!("[{aid}] {}", collapse_ws(&t.text)),
            (None, Some(t)) => collapse_ws(&t.text),
            _ => "none".to_owned(),
        };
        let eye_desc = match (&c.eye_aid, &c.eye_target) {
            (Some(aid), Some(t)) => format!("[{aid}] {}", collapse_ws(&t.text)),
            (None, Some(t)) => collapse_ws(&t.text),
            _ => "none".to_owned(),
        };

        writeln!(
            out,
            "\n### [{}] `{}` `{}` ({}..{}) `{}`",
            c.cid,
            c.form,
            c.tag,
            c.start,
            c.end,
            collapse_ws(&c.text)
        )
        .map_err(|e| e.to_string())?;
        writeln!(out, "- engine: {eng_desc}\n- eyecite: {eye_desc}").map_err(|e| e.to_string())?;

        let pre_start = c.start.saturating_sub(250);
        let post_end = (c.end + 150).min(doc.char_len());
        let pre = doc.slice(pre_start, c.start).unwrap_or("");
        let cand = doc.slice(c.start, c.end).unwrap_or(&c.text);
        let post = doc.slice(c.end, post_end).unwrap_or("");
        writeln!(out, "```text\n{pre}<<<{cand}>>>{post}\n```").map_err(|e| e.to_string())?;
    }

    out.flush().map_err(|e| e.to_string())
}

fn write_recall_file(
    path: &Path,
    doc: &CharText,
    eng_cites: &[NormalizedCite],
    eye_cites: &[EyeciteCite],
) -> Result<(), String> {
    let mut raw_spans: Vec<(usize, usize)> = Vec::new();
    for c in eng_cites {
        if c.form == "unknown" {
            continue;
        }
        let s = c.full_start.min(c.start);
        let e = c.full_end.max(c.end);
        if s < e && e <= doc.char_len() {
            raw_spans.push((s, e));
        }
    }
    for y in eye_cites {
        if y.form == "unknown" {
            continue;
        }
        let s = y.full_start.unwrap_or(y.start).min(y.start);
        let e = y.full_end.unwrap_or(y.end).max(y.end);
        if s < e && e <= doc.char_len() {
            raw_spans.push((s, e));
        }
    }
    raw_spans.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));

    // Keep clean non-overlapping outer spans so inline `[#k: ...]` tags never nest or corrupt text.
    let mut non_overlapping: Vec<(usize, usize)> = Vec::new();
    let mut cursor = 0usize;
    for (s, e) in raw_spans {
        if s >= cursor {
            non_overlapping.push((s, e));
            cursor = e;
        }
    }

    let mut tagged = String::with_capacity(doc.text.len() + non_overlapping.len() * 8);
    let mut pos = 0usize;
    for (i, (s, e)) in non_overlapping.into_iter().enumerate() {
        tagged.push_str(doc.slice(pos, s).unwrap_or(""));
        let frag = doc.slice(s, e).unwrap_or("");
        tagged.push_str(&format!("[#{}: {}]", i + 1, frag));
        pos = e;
    }
    tagged.push_str(doc.slice(pos, doc.char_len()).unwrap_or(""));
    fs::write(path, tagged).map_err(|e| format!("write {}: {e}", path.display()))
}
