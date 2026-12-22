use super::types::{CharText, LoadedDoc};
use legal_citations::model::NoteRange;
use legal_citations::{UnitKind, UnitRange};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub(crate) fn ensure_parent(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    Ok(())
}

pub(crate) fn read_file_str(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest { let _ = write!(&mut out, "{b:02x}"); }
    out
}

pub(super) fn jurisdiction_files(dir: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut manifests = BTreeMap::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))? {
        let path = entry.map_err(|e| format!("read_dir entry: {e}"))?.path();
        if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) { manifests.insert(stem.to_owned(), path); }
        }
    }
    Ok(manifests)
}

pub(crate) fn read_jsonl<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Vec<T>, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut rows = Vec::new();
    for (idx, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|e| format!("read {}:{}: {e}", path.display(), idx + 1))?;
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() { continue; }
        rows.push(serde_json::from_str::<T>(trimmed).map_err(|e| format!("parse {}:{}: {e}", path.display(), idx + 1))?);
    }
    Ok(rows)
}

pub(crate) fn resolve_corpus_path(rel_path: &str, corpus_root: Option<&Path>, manifest_path: &Path) -> Result<PathBuf, String> {
    let rel = Path::new(rel_path);
    if rel.is_absolute() && rel.is_file() { return Ok(rel.to_path_buf()); }
    let mut bases = Vec::new();
    if let Some(root) = corpus_root {
        bases.push(root.to_path_buf());
        bases.extend(root.parent().map(Path::to_path_buf));
    }
    for (var, sub) in [("LOCALAPPDATA", "OpenLegalData"), ("HOME", ".local/share/OpenLegalData")] {
        if let Ok(root) = env::var(var) {
            let old = PathBuf::from(root).join(sub);
            bases.extend([old.join("corpus"), old]);
        }
    }
    bases.extend(manifest_path.ancestors().skip(1).take(4).map(Path::to_path_buf));
    let stripped = rel_path.strip_prefix("corpus/").or_else(|| rel_path.strip_prefix("corpus\\"));
    for base in &bases {
        let direct = base.join(rel_path);
        if direct.is_file() { return Ok(direct); }
        if let Some(sub) = stripped.map(|rest| base.join(rest)).filter(|p| p.is_file()) { return Ok(sub); }
    }
    Err(format!("corpus file not found for {rel_path:?}"))
}

#[derive(Deserialize)]
struct CorpusDocJson { text: String }

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUnit {
    #[serde(default)] kind: String,
    #[serde(default)] footnote_id: Option<i64>, #[serde(default)] note_number: Option<u32>,
    #[serde(default)] restart_sequence: Option<u32>, #[serde(default)] text: Option<String>,
    #[serde(default)] footnote_refs: Option<Vec<Vec<i64>>>,
}

#[derive(Deserialize)]
struct UnitsFileJson { #[serde(default)] units: Option<Vec<RawUnit>> }

pub(crate) fn load_doc(corpus_path: &str, units_file: Option<&str>, corpus_root: Option<&Path>, hint_path: &Path) -> Result<LoadedDoc, String> {
    if let Some(rel_units) = units_file.filter(|s| !s.is_empty()) {
        if let Ok(path) = resolve_corpus_path(rel_units, corpus_root, hint_path) {
            let raw = read_file_str(&path)?;
            let units = serde_json::from_str::<UnitsFileJson>(&raw)
                .map_err(|e| format!("parse {}: {e}", path.display()))?.units.unwrap_or_default();
            if !units.is_empty() {
                let (mut concat, mut char_offset) = (String::new(), 0usize);
                let (mut pending_notes, mut parsed_units, mut body_anchors) = (Vec::new(), Vec::new(), HashMap::new());
                for u in &units {
                    let u_text = u.text.as_deref().unwrap_or("").trim();
                    if u_text.is_empty() { continue; }
                    let (start, end) = (char_offset, char_offset + u_text.chars().count());
                    concat.push_str(u_text);
                    concat.push_str("\n\n");
                    char_offset = end + 2;
                    let kind = match u.kind.as_str() {
                        "heading" => UnitKind::Heading, "footnote" => UnitKind::Footnote, "caption" => UnitKind::Caption,
                        "toc" => UnitKind::Toc, "authorityList" | "authority_list" => UnitKind::AuthorityList,
                        "index" => UnitKind::Index, _ => UnitKind::Body,
                    };
                    parsed_units.push(UnitRange { kind, start, end });
                    for pair in u.footnote_refs.iter().flatten().filter(|p| p.len() >= 2) {
                        body_anchors.insert(pair[0], end.min(start + usize::try_from(pair[1].max(0)).unwrap_or(0)));
                    }
                    if u.kind == "footnote" {
                        if let Some(fn_id) = u.footnote_id { pending_notes.push((start, end, fn_id, u.note_number, u.restart_sequence)); }
                    }
                }
                let notes = pending_notes.into_iter().map(|(start, end, fn_id, note_num, restart_seq)| NoteRange {
                    number: note_num.unwrap_or(u32::MAX),
                    sequence: if note_num.is_some() { restart_seq.unwrap_or(0) } else { u32::MAX },
                    start, end, anchor: body_anchors.get(&fn_id).copied(),
                }).collect();
                let sha256 = sha256_hex(concat.as_bytes());
                return Ok(LoadedDoc { text: CharText::new(concat), notes, units: parsed_units, sha256 });
            }
        }
    }
    let path = resolve_corpus_path(corpus_path, corpus_root, hint_path)?;
    let bytes = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let raw = if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("txt")) {
        String::from_utf8(bytes).map_err(|e| format!("utf8 {}: {e}", path.display()))?
    } else {
        serde_json::from_slice::<CorpusDocJson>(&bytes).map_err(|e| format!("parse {}: {e}", path.display()))?.text
    };
    let sha256 = sha256_hex(raw.as_bytes());
    Ok(LoadedDoc { text: CharText::new(raw), notes: Vec::new(), units: Vec::new(), sha256 })
}

pub(crate) fn overlap_len(a_start: usize, a_end: usize, b_start: usize, b_end: usize) -> usize {
    a_end.min(b_end).saturating_sub(a_start.max(b_start))
}

pub(crate) fn parse_csv_set(csv: Option<&str>) -> Option<HashSet<String>> {
    csv.map(|raw| raw.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect())
}
