use super::lines::format_numbered_lines;
use super::responses::{claude, new_run, save};
use super::{load_doc, read_jsonl, ManifestRow, Path};

const SAMPLE: [(&str, &str); 3] = [
    ("us", "us-cl-ndiowa-1964-dfbdcdd2"),
    ("ca", "ca-clean-fca-2023-98"),
    ("hk", "hk-clean-dis-125173"),
];

pub(super) fn run() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks");
    let dir = new_run(&root.join("local-data/gold-responses"))?;
    eprintln!("Saving responses in {}", dir.display());
    let instructions = include_str!("prompt.txt");
    let schema = include_str!("schema.json");
    save(&dir.join("prompt.txt"), instructions.as_bytes())?;
    save(&dir.join("schema.json"), schema.as_bytes())?;
    save(
        &dir.join("run.json"),
        br#"{"model":"opus","effort":"high","runner":"claude","format":"excerpt"}"#,
    )?;
    std::thread::scope(|scope| {
        let mut jobs = vec![];
        for (jur, id) in SAMPLE {
            let man = root.join(format!("public/manifests/{jur}.jsonl"));
            let row = read_jsonl::<ManifestRow>(&man)?
                .into_iter()
                .find(|r| r.id == id)
                .ok_or("missing document")?;
            let doc = load_doc(
                &row.corpus_path,
                row.units_file.as_deref(),
                Some(&root.join("public")),
                &man,
            )?;
            let prompt = super::prompt::instructions(instructions, &row)
                .replace("{numbered_lines}", &format_numbered_lines(&doc.text));
            save(&dir.join(format!("{id}.sha256")), doc.sha256.as_bytes())?;
            save(&dir.join(format!("{id}.prompt.txt")), prompt.as_bytes())?;
            let path = dir.join(format!("{id}.pass1.json"));
            jobs.push(scope.spawn(move || {
                let output: serde_json::Value =
                    claude(&prompt, "opus", "high", schema, &path, |raw| {
                        serde_json::from_str(raw).map_err(|e| e.to_string())
                    })?;
                eprintln!(
                    "{id}: {} rows",
                    output["mentions"]
                        .as_array()
                        .ok_or("missing mentions")?
                        .len()
                );
                Ok::<_, String>(())
            }));
        }
        for job in jobs {
            job.join().map_err(|_| "worker failed")??;
        }
        Ok(())
    })
}

pub(super) fn review(root: &Path, dir: &Path) -> Result<(), String> {
    use super::{decode, lines::numbered_lines, read_row, DocGold, Packet};
    use std::fs;
    let mut exact = 0;
    let mut total = 0;
    let mut hits = 0;
    for (jur, id) in SAMPLE {
        let man = root.join(format!("manifests/{jur}.jsonl"));
        let row = read_jsonl::<ManifestRow>(&man)?
            .into_iter()
            .find(|r| r.id == id)
            .ok_or("missing document")?;
        let doc = load_doc(
            &row.corpus_path,
            row.units_file.as_deref(),
            Some(root),
            &man,
        )?;
        let mut gold = read_jsonl::<DocGold>(&root.join(format!("gold/version2/{jur}.jsonl")))?
            .into_iter()
            .find(|g| g.doc == id)
            .ok_or("missing gold")?;
        let read = |suffix: &str| {
            fs::read_to_string(dir.join(format!("{id}.{suffix}"))).map_err(|e| e.to_string())
        };
        if read("sha256")? != doc.sha256 || gold.sha256 != doc.sha256 {
            return Err(format!("{id} source changed"));
        }
        let mut response: Packet =
            serde_json::from_str(&read("pass1.json")?).map_err(|e| e.to_string())?;
        let lines = numbered_lines(&doc.text);
        // Exempt only occurrences covered by internal gold, never a model's own flag.
        response
            .mentions
            .retain(|r| match read_row(&doc.text, &lines, r) {
                Ok(m) => !gold.internal_mention(&m),
                Err(_) => {
                    let Some(line) = r.line.checked_sub(1).and_then(|n| lines.get(n)) else {
                        return true;
                    };
                    let Ok((text, _)) = super::untag(&r.text) else {
                        return true;
                    };
                    let src = doc.text.slice(line.start, line.end).unwrap();
                    let Some(at) = src.find(&text) else {
                        return true;
                    };
                    if src.rfind(&text) != Some(at) {
                        return true;
                    }
                    let lo = line.start + src[..at].chars().count();
                    !gold.internal_at(lo, lo + text.chars().count())
                }
            });
        gold.retain_external();
        let mut matched = vec![false; gold.mentions.len()];
        let mut valid = vec![];
        let mut origins = vec![];
        let mut rejected = 0;
        for (i, r) in response.mentions.iter().enumerate() {
            match read_row(&doc.text, &lines, r) {
                Ok(m) => {
                    valid.push(m);
                    origins.push(i);
                }
                Err(e) => {
                    rejected += 1;
                    println!("rejected {} line {}: {e}: {:?}", i + 1, r.line, r.text);
                }
            }
        }
        let mut i = 0;
        while i < valid.len() {
            let end = if origins.get(i + 1) == Some(&(origins[i] + 1)) {
                i + 2
            } else {
                i + 1
            };
            let found = (0..matched.len()).find_map(|j| {
                let (g, c) =
                    super::compare::matching_prefix(&gold.mentions[j..], &valid[i..end], false)?;
                (!matched[j..j + g].contains(&true)).then_some((j, g, c))
            });
            if let Some((j, g, c)) = found {
                matched[j..j + g].fill(true);
                i += c;
            } else {
                let r = &response.mentions[origins[i]];
                println!("extra {} line {}: {:?}", origins[i] + 1, r.line, r.text);
                i += 1;
            }
        }
        for (m, hit) in gold.mentions.iter().zip(&matched) {
            hits += usize::from(*hit);
            total += 1;
            if *hit {
                continue;
            }
            let line = lines.partition_point(|l| l.end <= m.primary_envelope().0) + 1;
            println!(
                "missed line {line}: {:?}",
                [&m.name, &m.cite, &m.pin, &m.short].map(|s| s.as_ref().map(|v| &v.text))
            );
        }
        println!(
            "{id}: {} returned, {} rejected, {} matched all four fields, {} gold",
            response.mentions.len(),
            rejected,
            matched.iter().filter(|&&hit| hit).count(),
            gold.mentions.len()
        );
        if rejected > 0 {
            println!("{id} invalid document");
            continue;
        }
        let mut candidate = decode(&response, &doc.text, id)?;
        super::compare::canonicalize(&mut gold)?;
        super::compare::canonicalize(&mut candidate)?;
        let same = super::compare::agrees(&gold, &candidate);
        println!("{id} exact document: {same}");
        exact += usize::from(same);
    }
    println!("external: {hits}/{total} gold mentions matched");
    if exact != SAMPLE.len() {
        return Err(format!("{exact}/{} exact documents", SAMPLE.len()));
    }
    Ok(())
}
