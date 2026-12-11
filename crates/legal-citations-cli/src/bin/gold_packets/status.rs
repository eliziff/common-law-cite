use super::corpus::read_jsonl;
use super::types::{DocGold, ManifestRow};
use super::StatusArgs;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

#[derive(Default, PartialEq, Eq, Debug)]
struct JurStats {
    manifest: usize,
    gold: usize,
    missing: usize,
    mentions: usize,
}

fn summarize_jurisdiction(
    manifest_path: &Path,
    gold_dir: &Path,
    jur: &str,
) -> Result<JurStats, String> {
    let manifest: Vec<ManifestRow> = read_jsonl(manifest_path)?;
    let manifest_ids: HashSet<String> = manifest.into_iter().map(|m| m.id).collect();

    let gold_path = gold_dir.join(format!("{jur}.jsonl"));
    let mut gold_ids: HashSet<String> = HashSet::new();
    let mut mentions = 0usize;
    if gold_path.is_file() {
        let docs: Vec<DocGold> = read_jsonl(&gold_path)?;
        for d in docs {
            mentions += d.mentions.len();
            gold_ids.insert(d.doc);
        }
    }

    let missing = manifest_ids.iter().filter(|id| !gold_ids.contains(*id)).count();
    Ok(JurStats {
        manifest: manifest_ids.len(),
        gold: gold_ids.len(),
        missing,
        mentions,
    })
}

pub(super) fn run(args: StatusArgs) -> Result<bool, String> {
    if !args.manifest_dir.is_dir() {
        return Err(format!(
            "manifest directory not found: {}",
            args.manifest_dir.display()
        ));
    }
    let mut manifests: BTreeMap<String, _> = BTreeMap::new();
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
        "{:<8} {:>8} {:>8} {:>8} {:>10} {:>8}",
        "jur", "manifest", "gold", "missing", "mentions", "target"
    );
    println!("{}", "-".repeat(55));

    let mut total = JurStats::default();
    for (jur, mpath) in &manifests {
        let s = summarize_jurisdiction(mpath, &args.gold_dir, jur)?;
        total.manifest += s.manifest;
        total.gold += s.gold;
        total.missing += s.missing;
        total.mentions += s.mentions;
        println!(
            "{:<8} {:>8} {:>8} {:>8} {:>10} {:>8}",
            jur, s.manifest, s.gold, s.missing, s.mentions, args.target
        );
    }

    let total_target = args.target * manifests.len();
    println!("{}", "-".repeat(55));
    println!(
        "{:<8} {:>8} {:>8} {:>8} {:>10} {:>8}",
        "TOTAL", total.manifest, total.gold, total.missing, total.mentions, total_target
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn summarize_counts_gold_missing_and_mentions() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("gp_status_v2_{nanos}"));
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
                "{\"doc\":\"au-1\",\"sha256\":\"aa\",\"mentions\":[{\"role\":\"src\",\"auth\":1,\"cite\":{\"start\":0,\"end\":4,\"text\":\"case\"}},{\"role\":\"ref\",\"auth\":1,\"cite\":{\"start\":10,\"end\":13,\"text\":\"Id.\"}}]}\n",
                "{\"doc\":\"au-2\",\"sha256\":\"bb\",\"mentions\":[{\"role\":\"src\",\"auth\":1,\"cite\":{\"start\":0,\"end\":4,\"text\":\"case\"}}]}\n",
            ),
        )
        .unwrap();

        let stats = summarize_jurisdiction(&manifest_path, &gold_dir, "au").unwrap();
        let _ = fs::remove_dir_all(&root);
        assert_eq!(
            stats,
            JurStats {
                manifest: 3,
                gold: 2,
                missing: 1,
                mentions: 3,
            }
        );
    }
}
