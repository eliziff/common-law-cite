use super::{read_jsonl, GoldRow, ManifestRow};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct ProvenanceFile {
    #[serde(default)]
    docs: HashMap<String, ProvenanceDocEntry>,
}

#[derive(Deserialize)]
struct ProvenanceDocEntry {
    #[serde(default)]
    pipeline: String,
}

#[derive(Default, PartialEq, Eq, Debug)]
struct JurStats {
    manifest: usize,
    gold: usize,
    verified: usize,
    legacy: usize,
    missing: usize,
    rows: usize,
}

fn is_verified_pipeline(pipeline: &str) -> bool {
    matches!(pipeline, "opus-2pass-recall" | "opus-recall-upgrade")
}

fn summarize_jurisdiction(manifest_path: &Path, gold_dir: &Path, jur: &str) -> Result<JurStats, String> {
    let manifest: Vec<ManifestRow> = read_jsonl(manifest_path)?;
    let manifest_ids: HashSet<String> = manifest.into_iter().map(|m| m.id).collect();

    let gold_path = gold_dir.join(format!("{jur}.jsonl"));
    let mut gold_ids: HashSet<String> = HashSet::new();
    let mut rows = 0usize;
    if gold_path.is_file() {
        let gold_rows: Vec<GoldRow> = read_jsonl(&gold_path)?;
        rows = gold_rows.len();
        for g in gold_rows {
            gold_ids.insert(g.doc);
        }
    }

    let prov_path = gold_dir.join(format!("{jur}.jsonl.provenance.json"));
    let mut verified = 0usize;
    let mut legacy = 0usize;
    if !gold_ids.is_empty() {
        if prov_path.is_file() {
            let raw = fs::read_to_string(&prov_path)
                .map_err(|e| format!("read {}: {e}", prov_path.display()))?;
            let prov: ProvenanceFile = serde_json::from_str(&raw)
                .map_err(|e| format!("parse {}: {e}", prov_path.display()))?;
            for doc in &gold_ids {
                if prov
                    .docs
                    .get(doc)
                    .is_some_and(|e| is_verified_pipeline(&e.pipeline))
                {
                    verified += 1;
                } else {
                    legacy += 1;
                }
            }
        } else {
            legacy = gold_ids.len();
        }
    }

    let missing = manifest_ids.iter().filter(|id| !gold_ids.contains(*id)).count();
    Ok(JurStats {
        manifest: manifest_ids.len(),
        gold: gold_ids.len(),
        verified,
        legacy,
        missing,
        rows,
    })
}

pub(super) fn run(args: super::StatusArgs) -> Result<bool, String> {
    if !args.manifest_dir.is_dir() {
        return Err(format!("manifest directory not found: {}", args.manifest_dir.display()));
    }
    let mut manifests: BTreeMap<String, PathBuf> = BTreeMap::new();
    for entry in fs::read_dir(&args.manifest_dir)
        .map_err(|e| format!("read {}: {e}", args.manifest_dir.display()))?
    {
        let entry = entry.map_err(|e| format!("read_dir entry: {e}"))?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                manifests.insert(stem.to_owned(), path);
            }
        }
    }
    if manifests.is_empty() {
        println!("No manifests found in {}", args.manifest_dir.display());
        return Ok(true);
    }

    println!(
        "{:<8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}",
        "jur", "manifest", "gold", "verified", "legacy", "missing", "rows", "target"
    );
    println!("{}", "-".repeat(71));

    let mut total = JurStats::default();
    for (jur, mpath) in &manifests {
        let s = summarize_jurisdiction(mpath, &args.gold_dir, jur)?;
        total.manifest += s.manifest;
        total.gold += s.gold;
        total.verified += s.verified;
        total.legacy += s.legacy;
        total.missing += s.missing;
        total.rows += s.rows;
        println!(
            "{:<8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}",
            jur, s.manifest, s.gold, s.verified, s.legacy, s.missing, s.rows, args.target
        );
    }

    let total_target = args.target * manifests.len();
    println!("{}", "-".repeat(71));
    println!(
        "{:<8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}",
        "TOTAL",
        total.manifest,
        total.gold,
        total.verified,
        total.legacy,
        total.missing,
        total.rows,
        total_target
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn summarize_counts_verified_legacy_and_missing_docs() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("gp_status_test_{nanos}"));
        let man_dir = root.join("manifests");
        let gold_dir = root.join("gold");
        fs::create_dir_all(&man_dir).unwrap();
        fs::create_dir_all(&gold_dir).unwrap();

        let manifest_path = man_dir.join("au.jsonl");
        fs::write(
            &manifest_path,
            concat!(
                "{\"id\":\"au-1\",\"corpus_path\":\"a.txt\",\"jurisdiction\":\"au\"}\n",
                "{\"id\":\"au-2\",\"corpus_path\":\"b.txt\",\"jurisdiction\":\"au\"}\n",
                "{\"id\":\"au-3\",\"corpus_path\":\"c.txt\",\"jurisdiction\":\"au\"}\n",
            ),
        )
        .unwrap();
        fs::write(
            gold_dir.join("au.jsonl"),
            concat!(
                "{\"doc\":\"au-1\",\"form\":\"full\",\"start\":0,\"end\":4,\"text\":\"case\",\"scored\":false,\"target\":null}\n",
                "{\"doc\":\"au-1\",\"form\":\"ibid\",\"start\":10,\"end\":13,\"text\":\"Id.\",\"scored\":false,\"target\":null}\n",
                "{\"doc\":\"au-2\",\"form\":\"full\",\"start\":0,\"end\":4,\"text\":\"case\",\"scored\":false,\"target\":null}\n",
            ),
        )
        .unwrap();
        fs::write(
            gold_dir.join("au.jsonl.provenance.json"),
            r#"{"schema":1,"docs":{"au-1":{"pipeline":"opus-recall-upgrade"},"au-2":{"pipeline":"legacy-pre-rubric"}}}"#,
        )
        .unwrap();

        let stats = summarize_jurisdiction(&manifest_path, &gold_dir, "au").unwrap();
        let _ = fs::remove_dir_all(&root);
        assert_eq!(
            stats,
            JurStats {
                manifest: 3,
                gold: 2,
                verified: 1,
                legacy: 1,
                missing: 1,
                rows: 3,
            }
        );
    }
}
