//! Select and inspect source passages without invoking the citation engine.
//! Usage and limitations in README.md. Sampling and annotation are separate commands.
#[allow(dead_code)]
#[path = "../../crates/legal-citations-cli/src/bin/gold_packets/corpus.rs"]
mod corpus;
mod discover;
#[path = "../inline-gold/excerpt.rs"]
mod excerpt;
#[path = "../../crates/legal-citations-cli/src/bin/gold_packets/lines.rs"]
mod lines;
mod opinion;
mod packet;
mod profile;
#[path = "../../crates/legal-citations-cli/src/bin/gold_packets/prompt.rs"]
mod prompt;
#[path = "../../crates/legal-citations-cli/src/bin/gold_packets/responses.rs"]
mod responses;
mod study;
mod trial;
#[allow(dead_code)]
#[path = "../../crates/legal-citations-cli/src/bin/gold_packets/types.rs"]
mod types;
use corpus::sha256_hex as digest;
use legal_citations_data as _;

use discover::Survey;
use flate2::read::MultiGzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
struct Source {
    id: String,
    #[serde(default, rename = "type")]
    genre: String,
    text: String,
}

// Keep a content-defined sample of long substrings. Offsets can shift between
// editions (a different banner, for example). Processing gold first ensures
// that a near-copy of an annotated document does not enter the review pool.
#[derive(Default)]
struct Seen {
    ids: HashSet<String>,
    normalized: HashSet<[u8; 32]>,
    postings: HashMap<u64, Vec<usize>>,
    sizes: Vec<usize>,
}

fn fingerprints(text: &[u8]) -> Vec<u64> {
    // Rolling polynomial, one fingerprint per 256 bytes on average.
    const N: usize = 72;
    const BASE: u64 = 257;
    const SHIFT: u64 = BASE.wrapping_pow(N as u32);
    let mut h = 0u64;
    let mut out = Vec::new();
    for (i, &c) in text.iter().enumerate() {
        h = h.wrapping_mul(BASE).wrapping_add(c.into());
        if i >= N {
            h = h.wrapping_sub(SHIFT.wrapping_mul(text[i - N].into()));
        }
        if i + 1 >= N && h >> 56 == 0 {
            out.push(h);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

impl Seen {
    fn admit(&mut self, id: &str, text: &str, gold: bool) -> bool {
        if !self.ids.insert(id.to_string()) {
            return false;
        }
        let clean: String = text
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        if !self
            .normalized
            .insert(Sha256::digest(clean.as_bytes()).into())
        {
            return false;
        }
        let keys = fingerprints(clean.as_bytes());
        if !gold {
            let mut overlap = HashMap::<usize, usize>::new();
            for key in &keys {
                if let Some(previous) = self.postings.get(key) {
                    for &p in previous {
                        let n = overlap.entry(p).or_default();
                        *n += 1;
                        if *n >= 6 && *n * 5 >= keys.len().min(self.sizes[p]) * 3 {
                            return false;
                        }
                    }
                }
            }
        }
        for &key in &keys {
            self.postings.entry(key).or_default().push(self.sizes.len());
        }
        self.sizes.push(keys.len());
        true
    }
}

fn files(dir: &Path, ext: &str) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == ext) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn take_effort(args: impl Iterator<Item = String>) -> Result<(String, Vec<String>)> {
    let mut effort = "high".to_owned();
    let mut rest = Vec::new();
    let mut iter = args;
    while let Some(arg) = iter.next() {
        if arg == "--effort" {
            effort = iter.next().ok_or("missing effort value")?;
        } else if let Some(val) = arg.strip_prefix("--effort=") {
            effort = val.to_owned();
        } else {
            rest.push(arg);
        }
    }
    Ok((effort, rest))
}

fn main() -> Result<()> {
    let bench = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks");
    let public = bench.join("public");
    let out = bench.join("local-data/citation-forms");
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("prompt") => {
            let jur = args.next().ok_or("missing jurisdiction")?;
            let id = args.next().ok_or("missing document ID")?;
            print!("{}", trial::preview(&bench, &jur, &id)?);
            return Ok(());
        }
        Some("opus") => {
            let (effort, rest) = take_effort(args)?;
            let mut it = rest.into_iter();
            let jur = it.next().ok_or("missing jurisdiction")?;
            let id = it.next().ok_or("missing document ID")?;
            if it.next().is_some() {
                return Err("usage: opus <jurisdiction> <document-id> [--effort <level>]".into());
            }
            return trial::opus(&bench, jur, id, &effort);
        }
        Some("opus-batch") => {
            let (effort, rest) = take_effort(args)?;
            let mut it = rest.into_iter();
            let workers = it.next().ok_or("missing worker count")?.parse()?;
            if it.next().is_some() {
                return Err("usage: opus-batch <workers> [--effort <level>]".into());
            }
            return trial::batch(&bench, workers, &effort);
        }
        Some("collect") => return trial::collect(&bench),
        Some("replay") => {
            return trial::replay(
                &bench,
                Path::new(&args.next().ok_or("missing run directory")?),
            )
        }
        Some("check") => {
            let doc = types::CharText::new(fs::read_to_string(
                args.next().ok_or("missing source file")?,
            )?);
            let raw = std::io::read_to_string(std::io::stdin().lock())?;
            match args.next().as_deref() {
                None => println!("{} checked mentions", packet::check(&doc, &raw)?),
                Some(flag @ ("--spans" | "--comparison-spans")) => {
                    use std::fmt::Write;
                    let spans = if flag == "--spans" {
                        packet::Spans::Written
                    } else {
                        packet::Spans::Comparison
                    };
                    let mut out = String::new();
                    packet::visit(&doc, &raw, spans, |n, form, part, m| {
                        writeln!(
                            out,
                            "{n}\t{form}\t{part}\t{}\t{}\t{}",
                            m.tag, m.start, m.end
                        )
                        .unwrap();
                    })?;
                    print!("{out}");
                }
                _ => return Err("usage: check <source.txt> [--spans | --comparison-spans]".into()),
            }
            return Ok(());
        }
        Some("gold") => {
            fs::create_dir_all(&out)?;
            return profile::run(&public, &out);
        }
        Some("study") => return study::run(&public, &out),
        Some("opinions") => return opinion::survey(&public),
        Some("sample") => fs::create_dir_all(&out)?,
        _ => {
            return Err(
                "choose gold, study, opinions, sample, check, prompt, replay, collect, opus or opus-batch".into(),
            )
        }
    }
    let corpus = std::env::var_os("OPEN_LEGAL_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("OpenLegalData"))
        })
        .ok_or("set OPEN_LEGAL_DATA_HOME")?
        .join("corpus");
    let mut survey = Survey::new(&out)?;
    let mut seen = Seen::default();
    let mut groups = Vec::new();
    let mut urls = HashSet::new();
    let mut gold_ids = HashSet::new();
    for path in files(&public.join("gold/version2"), "jsonl")? {
        groups.push(path.file_stem().unwrap().to_string_lossy().into_owned());
        for line in BufReader::new(fs::File::open(path)?).lines() {
            #[derive(Deserialize)]
            struct Gold {
                doc: String,
                sha256: String,
            }
            let g: Gold = serde_json::from_str(&line?)?;
            let text = fs::read_to_string(public.join(format!("text/{}.txt", g.doc)))?;
            if digest(text.as_bytes()) != g.sha256 {
                return Err(format!("{} changed", g.doc).into());
            }
            gold_ids.insert(g.doc.clone());
            seen.admit(&g.doc, &text, true);
            survey.baseline(&text);
        }
    }
    let mut manifests = Vec::new();
    for j in &groups {
        for line in
            BufReader::new(fs::File::open(public.join(format!("manifests/{j}.jsonl")))?).lines()
        {
            #[derive(Deserialize)]
            struct Row {
                id: String,
                bucket: String,
                corpus_path: String,
                source_url: Option<String>,
            }
            let row: Row = serde_json::from_str(&line?)?;
            if gold_ids.contains(&row.id) {
                urls.extend(row.source_url);
            } else {
                manifests.push((j, row));
            }
        }
    }
    let mut counts = BTreeMap::<String, usize>::new();
    let mut scan = |j: &str, origin: &str, doc: Source| -> Result<()> {
        if doc.text.len() < 1000 || !seen.admit(&doc.id, &doc.text, false) {
            return Ok(());
        }
        survey.record(j, origin, &doc)?;
        *counts.entry(j.to_string()).or_default() += 1;
        Ok(())
    };
    for (j, row) in manifests {
        if row
            .source_url
            .is_some_and(|url| !url.is_empty() && !urls.insert(url))
        {
            continue;
        }
        let text = fs::read_to_string(public.join(row.corpus_path))?;
        scan(
            j,
            "public",
            Source {
                id: row.id,
                text,
                genre: row.bucket,
            },
        )?;
    }
    for j in &groups {
        let local = corpus.join("common-law-cite-v2").join(j);
        for path in files(&local, "txt")? {
            let id = format!("{j}/{}", path.file_stem().unwrap().to_string_lossy());
            scan(
                j,
                "common-law-cite-v2",
                Source {
                    id,
                    text: fs::read_to_string(path)?,
                    genre: String::new(),
                },
            )?;
        }
    }
    for row in include_str!("shards.tsv").lines() {
        let [j, name, sha]: [&str; 3] = row
            .split('\t')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| "bad shard")?;
        let data = fs::read(corpus.join(format!("citation-research/{j}/shard/{sha}.bin")))?;
        if digest(&data) != sha {
            return Err(format!("{name}: hash mismatch").into());
        }
        for line in BufReader::new(MultiGzDecoder::new(&data[..])).lines() {
            let mut doc: Source = serde_json::from_str(&line?)?;
            doc.id = format!("{name}/{}", doc.id);
            scan(j, name, doc)?;
        }
    }
    let international: usize = counts
        .iter()
        .filter(|(j, _)| !matches!(j.as_str(), "ca" | "us"))
        .map(|(_, n)| n)
        .sum();
    println!(
        "{} gold excluded. {counts:?}\nInternational: {international}",
        gold_ids.len()
    );
    survey.finish(&out)?;
    if international < 10_000 {
        return Err("insufficient distinct international texts".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_reformatted_documents_and_different_headers() {
        let mut seen = Seen::default();
        let text: String = (0..600).map(|n| digest(n.to_string().as_bytes())).collect();
        assert!(seen.admit("gold", &text, true));
        assert!(!seen.admit("case", &text.to_uppercase(), false));
        assert!(!seen.admit("other", &format!("Introduction\n{}", &text[1100..]), false));
        assert!(seen.admit("new", "different source", false));
    }
}
