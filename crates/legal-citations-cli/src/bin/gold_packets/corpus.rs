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

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub(super) fn jurisdiction_files(dir: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut manifests: BTreeMap<String, _> = BTreeMap::new();
    for entry in fs::read_dir(dir)
        .map_err(|e| format!("read {}: {e}", dir.display()))?
    {
        let entry = entry.map_err(|e| format!("read_dir entry: {e}"))?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                manifests.insert(stem.to_owned(), path);
            }
        }
    }
    Ok(manifests)
}

pub(crate) fn read_jsonl<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Vec<T>, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let reader = BufReader::new(file);
    let mut rows = Vec::new();
    for (idx, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| format!("read {}:{}: {e}", path.display(), idx + 1))?;
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() {
            continue;
        }
        let item = serde_json::from_str::<T>(trimmed)
            .map_err(|e| format!("parse {}:{}: {e}", path.display(), idx + 1))?;
        rows.push(item);
    }
    Ok(rows)
}

pub(crate) fn resolve_corpus_path(
    rel_path: &str,
    corpus_root: Option<&Path>,
    manifest_path: &Path,
) -> Result<PathBuf, String> {
    let rel = Path::new(rel_path);
    if rel.is_absolute() && rel.is_file() {
        return Ok(rel.to_path_buf());
    }

    let mut bases = Vec::new();
    if let Some(root) = corpus_root {
        bases.push(root.to_path_buf());
        if let Some(parent) = root.parent() {
            bases.push(parent.to_path_buf());
        }
    }
    if let Ok(local) = env::var("LOCALAPPDATA") {
        let old = PathBuf::from(local).join("OpenLegalData");
        bases.push(old.join("corpus"));
        bases.push(old);
    }
    if let Ok(home) = env::var("HOME") {
        let old = PathBuf::from(home).join(".local/share/OpenLegalData");
        bases.push(old.join("corpus"));
        bases.push(old);
    }
    for ancestor in manifest_path.ancestors().skip(1).take(4) {
        bases.push(ancestor.to_path_buf());
    }

    let stripped = rel_path
        .strip_prefix("corpus/")
        .or_else(|| rel_path.strip_prefix("corpus\\"));

    for base in &bases {
        let direct = base.join(rel_path);
        if direct.is_file() {
            return Ok(direct);
        }
        if let Some(rest) = stripped {
            let sub = base.join(rest);
            if sub.is_file() {
                return Ok(sub);
            }
        }
    }

    Err(format!("corpus file not found for {rel_path:?}"))
}

#[derive(Deserialize)]
struct CorpusDocJson {
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUnit {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    footnote_id: Option<i64>,
    #[serde(default)]
    note_number: Option<u32>,
    #[serde(default)]
    restart_sequence: Option<u32>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    footnote_refs: Option<Vec<Vec<i64>>>,
}

#[derive(Deserialize)]
struct UnitsFileJson {
    #[serde(default)]
    units: Option<Vec<RawUnit>>,
}

pub(crate) fn load_doc(
    corpus_path: &str,
    units_file: Option<&str>,
    corpus_root: Option<&Path>,
    hint_path: &Path,
) -> Result<LoadedDoc, String> {
    if let Some(rel_units) = units_file.filter(|s| !s.is_empty()) {
        if let Ok(path) = resolve_corpus_path(rel_units, corpus_root, hint_path) {
            let raw =
                fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
            let parsed: UnitsFileJson =
                serde_json::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))?;
            let units = parsed.units.unwrap_or_default();
            if !units.is_empty() {
                struct PendingNote {
                    start: usize,
                    end: usize,
                    fn_id: i64,
                    note_num: Option<u32>,
                    restart_seq: Option<u32>,
                }

                let mut concat = String::new();
                let mut char_offset = 0usize;
                let mut pending_notes: Vec<PendingNote> = Vec::new();
                let mut parsed_units: Vec<UnitRange> = Vec::new();
                let mut body_anchors: HashMap<i64, usize> = HashMap::new();

                for u in &units {
                    let u_text = u.text.as_deref().unwrap_or("").trim();
                    if u_text.is_empty() {
                        continue;
                    }
                    let start = char_offset;
                    let end = start + u_text.chars().count();
                    concat.push_str(u_text);
                    concat.push_str("\n\n");
                    char_offset = end + 2;

                    let unit_kind = match u.kind.as_str() {
                        "heading" => UnitKind::Heading,
                        "footnote" => UnitKind::Footnote,
                        "caption" => UnitKind::Caption,
                        "toc" => UnitKind::Toc,
                        "authorityList" | "authority_list" => UnitKind::AuthorityList,
                        "index" => UnitKind::Index,
                        _ => UnitKind::Body,
                    };
                    parsed_units.push(UnitRange {
                        kind: unit_kind,
                        start,
                        end,
                    });

                    if let Some(refs) = &u.footnote_refs {
                        for pair in refs {
                            if pair.len() >= 2 {
                                let fn_id = pair[0];
                                let ref_off = usize::try_from(pair[1].max(0)).unwrap_or(0);
                                body_anchors.insert(fn_id, end.min(start + ref_off));
                            }
                        }
                    }
                    if u.kind == "footnote" {
                        if let Some(fn_id) = u.footnote_id {
                            pending_notes.push(PendingNote {
                                start,
                                end,
                                fn_id,
                                note_num: u.note_number,
                                restart_seq: u.restart_sequence,
                            });
                        }
                    }
                }

                let notes = pending_notes
                    .into_iter()
                    .map(|n| NoteRange {
                        number: n.note_num.unwrap_or(u32::MAX),
                        sequence: if n.note_num.is_some() {
                            n.restart_seq.unwrap_or(0)
                        } else {
                            u32::MAX
                        },
                        start: n.start,
                        end: n.end,
                        anchor: body_anchors.get(&n.fn_id).copied(),
                    })
                    .collect();

                let sha256 = sha256_hex(concat.as_bytes());
                return Ok(LoadedDoc {
                    text: CharText::new(concat),
                    notes,
                    units: parsed_units,
                    sha256,
                });
            }
        }
    }

    let path = resolve_corpus_path(corpus_path, corpus_root, hint_path)?;
    let bytes = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
    {
        let sha256 = sha256_hex(&bytes);
        let raw =
            String::from_utf8(bytes).map_err(|e| format!("utf8 {}: {e}", path.display()))?;
        return Ok(LoadedDoc {
            text: CharText::new(raw),
            notes: Vec::new(),
            units: Vec::new(),
            sha256,
        });
    }
    let parsed: CorpusDocJson =
        serde_json::from_slice(&bytes).map_err(|e| format!("parse {}: {e}", path.display()))?;
    let sha256 = sha256_hex(parsed.text.as_bytes());
    Ok(LoadedDoc {
        text: CharText::new(parsed.text),
        notes: Vec::new(),
        units: Vec::new(),
        sha256,
    })
}

pub(crate) fn overlap_len(a_start: usize, a_end: usize, b_start: usize, b_end: usize) -> usize {
    let lo = a_start.max(b_start);
    let hi = a_end.min(b_end);
    hi.saturating_sub(lo)
}

pub(crate) fn parse_csv_set(csv: Option<&str>) -> Option<HashSet<String>> {
    csv.map(|raw| {
        raw.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    })
}
