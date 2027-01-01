use super::corpus::{load_doc, read_file_str, read_jsonl};
use super::types::ManifestRow;
use super::v3::load_row;
use super::StatusArgs;
use serde::{de::IgnoredAny, Deserialize};
use std::collections::{HashMap, HashSet};
#[cfg(test)]
use std::fs;
use std::path::Path;

#[derive(Default, PartialEq, Eq, Debug)]
struct JurStats { manifest: usize, gold: usize, missing: usize, mentions: usize }

#[derive(Deserialize)]
struct Document { doc: String, mentions: Vec<IgnoredAny> }

fn summarize_jurisdiction(
    manifest_path: &Path, gold_dir: &Path, corpus_root: Option<&Path>, jur: &str, verify: bool,
) -> Result<JurStats, String> {
    let manifest_rows: HashMap<String, ManifestRow> = read_jsonl::<ManifestRow>(manifest_path)?
        .into_iter().map(|m| (m.id.clone(), m)).collect();
    let gold_path = gold_dir.join(format!("{jur}.jsonl"));
    let (mut gold_ids, mut mentions) = (HashSet::new(), 0usize);
    if gold_path.is_file() {
        for (idx, line) in read_file_str(&gold_path)?.lines().enumerate() {
            if line.trim().is_empty() { continue; }
            let d: Document = serde_json::from_str(line).map_err(|e| format!("{}:{}: {e}", gold_path.display(), idx + 1))?;
            let Some(row) = manifest_rows.get(&d.doc) else {
                return Err(format!("{} is missing from {}", d.doc, manifest_path.display()));
            };
            if verify {
                let loaded = load_doc(&row.corpus_path, row.units_file.as_deref(), corpus_root, manifest_path)?;
                let gold = load_row(line, &loaded.text, &loaded.sha256)?;
                gold.check_source(&loaded.text, &loaded.sha256)?;
            }
            mentions += d.mentions.len();
            if !gold_ids.insert(d.doc) { return Err(format!("duplicate document in {}", gold_path.display())); }
        }
    }
    let missing = manifest_rows.keys().filter(|id| !gold_ids.contains(*id)).count();
    Ok(JurStats { manifest: manifest_rows.len(), gold: gold_ids.len(), missing, mentions })
}

pub(super) fn run(args: StatusArgs) -> Result<bool, String> {
    if !args.manifest_dir.is_dir() { return Err(format!("manifest directory not found: {}", args.manifest_dir.display())); }
    let manifests = super::corpus::jurisdiction_files(&args.manifest_dir)?;
    if manifests.is_empty() {
        println!("No manifests found in {}", args.manifest_dir.display());
        return Ok(true);
    }
    println!("{:<8} {:>8} {:>8} {:>8} {:>10} {:>8}", "jur", "manifest", "gold", "missing", "mentions", "target");
    println!("{}", "-".repeat(55));
    let mut total = JurStats::default();
    for (jur, mpath) in &manifests {
        let s = summarize_jurisdiction(mpath, &args.gold_dir, args.corpus_root.as_deref(), jur, args.verify)?;
        (total.manifest, total.gold, total.missing, total.mentions) =
            (total.manifest + s.manifest, total.gold + s.gold, total.missing + s.missing, total.mentions + s.mentions);
        println!("{:<8} {:>8} {:>8} {:>8} {:>10} {:>8}", jur, s.manifest, s.gold, s.missing, s.mentions, args.target);
    }
    println!("{}", "-".repeat(55));
    println!("{:<8} {:>8} {:>8} {:>8} {:>10} {:>8}", "TOTAL", total.manifest, total.gold, total.missing, total.mentions, args.target * manifests.len());
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn summarize_counts_gold_missing_and_mentions() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("gp_status_v2_{nanos}"));
        let (man_dir, gold_dir) = (root.join("manifests"), root.join("gold"));
        fs::create_dir_all(&man_dir).unwrap();
        fs::create_dir_all(&gold_dir).unwrap();
        let manifest_path = man_dir.join("au.jsonl");
        fs::write(&manifest_path, concat!(
            "{\"id\":\"au-1\",\"corpus_path\":\"a.txt\",\"jurisdiction\":\"au\"}\n",
            "{\"id\":\"au-2\",\"corpus_path\":\"b.txt\",\"jurisdiction\":\"au\"}\n",
            "{\"id\":\"au-3\",\"corpus_path\":\"c.txt\",\"jurisdiction\":\"au\"}\n",
        )).unwrap();
        fs::write(gold_dir.join("au.jsonl"), concat!(
            "{\"doc\":\"au-1\",\"sha256\":\"aa\",\"mentions\":[{\"role\":\"src\",\"internal\":false,\"auth\":1,\"cite\":{\"start\":0,\"end\":4,\"text\":\"case\"}},{\"role\":\"ref\",\"internal\":false,\"auth\":1,\"cite\":{\"start\":10,\"end\":13,\"text\":\"Id.\"}}]}\n",
            r#"{"doc":"au-2","sha256":"bb","mentions":[{"role":"intro","internal":false,"auth":1,"type":"leg","forms":[[{"line":1,"text":"<name>Act</name>"}]]}]}"#,
        )).unwrap();
        let stats = summarize_jurisdiction(&manifest_path, &gold_dir, None, "au", false).unwrap();
        let _ = fs::remove_dir_all(&root);
        assert_eq!(stats, JurStats { manifest: 3, gold: 2, missing: 1, mentions: 3 });
    }
}
