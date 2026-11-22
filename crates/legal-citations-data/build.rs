use flate2::{write::GzEncoder, Compression};
use legal_grammar::table::{blob, rows, words, StringsWriter};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::{env, fs, path::PathBuf};
mod build_registry;

/// Where the data lives: the registry in legal-citations, the grammar in legal-grammar, where the tools that maintain them
/// write them.
macro_rules! citations { ($path:literal) => { concat!("../legal-citations/", $path) } }
const GRAMMAR: &str = "../legal-grammar/data/grammar-corpus.json";

fn compressed_grammar() -> Vec<u8> {
    let mut corpus: serde_json::Value = serde_json::from_slice(&fs::read(GRAMMAR).expect("grammar source")).expect("grammar JSON");
    registry_defs(&mut corpus);
    let mut compressed = GzEncoder::new(Vec::new(), Compression::best());
    compressed.write_all(&serde_json::to_vec(&corpus).unwrap()).expect("compress grammar");
    compressed.finish().expect("finish grammar")
}

/// The citation grammar's defs that list registry names, which live once, in the registry's rows. The statute grammar
/// reads each form of citation by the series a law row's `forms` say it is cited in (a revised or annual statute series
/// by year and chapter when it says nothing), French names apart where its `french` says; a court row's `bracketed`
/// names are the neutral citations written after a bracketed year ("[2020] UKSC 5") and its `multiword` a neutral
/// name's forms of several words ("2005 Comp. Trib. 12"); a treaty series' row names its forms (`treaty` by volume and
/// page, `treaty_year` by year and number, `treaty_number` by number alone), with a period after each letter too. Every
/// name the curated cue defs list must be a court's or a law's.
fn registry_defs(corpus: &mut serde_json::Value) {
    use serde_json::Value;
    let rows = |name: &str| -> Vec<Value> {
        let path = format!("../legal-citations/registry/{name}.json");
        println!("cargo:rerun-if-changed={path}");
        serde_json::from_slice(&fs::read(&path).expect("registry rows")).expect("registry JSON")
    };
    let (laws, courts, journals) = (rows("laws"), rows("courts"), rows("journals"));
    let strings = |row: &Value, field: &str| row.get(field).and_then(Value::as_array).into_iter().flatten()
        .filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>();
    let surfaces = |row: &Value| [row["abbreviation"].as_str().expect("law abbreviation").to_owned()].into_iter()
        .chain(strings(row, "variations")).collect::<Vec<_>>();
    let forms = |row: &Value| if row.get("forms").is_some() { strings(row, "forms") }
        else if matches!(row["kind"].as_str(), Some("revised_statutes" | "annual_statutes")) { vec!["statute".to_owned()] }
        else { Vec::new() };
    // Each def and the names it lists: a law form and whether its French names, its others or both (`None`).
    const SERIES: [(&str, &str, Option<bool>); 7] = [("ca_statute_series", "statute", Some(false)),
        ("fr_statute_series", "statute", Some(true)), ("ca_compiled_series", "compiled", None),
        ("ca_instrument_series", "instrument", Some(false)), ("fr_instrument_series", "instrument", Some(true)),
        ("ca_consolidated_series", "consolidated", None), ("ca_revised_regulation_series", "revised_regulation", None)];
    let mut names: BTreeMap<&str, std::collections::BTreeSet<String>> = BTreeMap::new();
    for row in &laws {
        let french = strings(row, "french");
        for surface in surfaces(row) {
            for (def, form, wanted) in SERIES {
                if forms(row).iter().any(|written| written == form) && wanted.is_none_or(|wanted| french.contains(&surface) == wanted) {
                    names.entry(def).or_default().insert(surface.clone());
                }
            }
        }
    }
    for row in &courts {
        for (def, field) in [("neutral_bracketed_courts", "bracketed"), ("neutral_multiword_courts", "multiword")] {
            names.entry(def).or_default().extend(strings(row, field));
        }
    }
    for row in laws.iter().chain(&journals) {
        for (def, form) in [("treaty_series", "treaty"), ("treaty_year_series", "treaty_year"), ("treaty_number_series", "treaty_number")] {
            let listed = names.entry(def).or_default();
            if !strings(row, "forms").iter().any(|written| written == form) { continue; }
            for surface in surfaces(row) {
                if surface.chars().all(char::is_alphabetic) && !surface.is_empty() {
                    listed.insert(surface.chars().map(|letter| format!("{letter}.")).collect());
                }
                listed.insert(surface);
            }
        }
    }
    const SPECIAL: &str = "\\^$.|?*+()[]{}/";
    let escaped = |character: char| if SPECIAL.contains(character) { format!("\\{character}") } else { character.to_string() };
    // A series name as the grammar reads it: each capital and the lower-case letters after it, each lower-case run and
    // each number may be followed by a period ("R.S.C.", "S.Nu."), and a space is any white space or none.
    let series = |name: &str| {
        let (mut output, characters) = (String::new(), name.chars().collect::<Vec<_>>());
        let mut at = 0;
        while at < characters.len() {
            let start = at;
            let character = characters[at];
            at += 1;
            let run = |at: &mut usize, keep: fn(char) -> bool| while *at < characters.len() && keep(characters[*at]) { *at += 1; };
            if character.is_ascii_uppercase() || character.is_ascii_lowercase() { run(&mut at, |c| c.is_ascii_lowercase()); }
            else if character.is_numeric() { run(&mut at, char::is_numeric); }
            else if character.is_whitespace() { run(&mut at, char::is_whitespace); }
            let token = characters[start..at].iter().collect::<String>();
            if character.is_whitespace() { output.push_str(r"\s*"); }
            else if character.is_alphanumeric() { output.push_str(&token); output.push_str(r"\.?"); }
            else { output.push_str(&escaped(character)); }
        }
        output
    };
    // A court's name as it is written: its punctuation required, a space any white space.
    let written = |name: &str| {
        let mut output = String::new();
        for character in name.chars() {
            if character.is_whitespace() { if !output.ends_with(r"\s+") { output.push_str(r"\s+"); } }
            else { output.push_str(&escaped(character)); }
        }
        output
    };
    let defs = corpus["tables"]["citations"]["defs"].as_object_mut().expect("citation defs");
    for (def, surfaces) in names {
        let mut surfaces = surfaces.into_iter().collect::<Vec<_>>();
        surfaces.sort_by_key(|surface| (std::cmp::Reverse(surface.chars().count()), surface.clone()));
        let read = if SERIES.iter().any(|(name, ..)| *name == def) { &series as &dyn Fn(&str) -> String } else { &written };
        let value = surfaces.iter().map(|surface| read(surface)).collect::<Vec<_>>().join("|");
        defs.insert(def.to_owned(), Value::String(value));
    }
    let fold = |surface: &str| surface.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let held = courts.iter().flat_map(|row| [row["id"].as_str().unwrap_or_default().to_owned()].into_iter()
        .chain(strings(row, "neutral")).chain(strings(row, "aliases")).collect::<Vec<_>>())
        .chain(laws.iter().flat_map(surfaces)).map(|surface| fold(&surface)).collect::<std::collections::HashSet<_>>();
    for table in corpus["tables"].as_object().unwrap().values() {
        for (def, value) in table.get("defs").and_then(Value::as_object).into_iter().flatten() {
            if !matches!(def.as_str(), "cue_court_codes" | "cue_statute_sources") { continue; }
            for surface in value.as_str().unwrap_or_default().split('|').filter(|surface| !held.contains(&fold(surface))) {
                panic!("{def} lists {surface}, which no court or law row answers to: add it to registry/*.json");
            }
        }
    }
}

/// The grammar this build reads itself (build_registry's literal tables go through legal-grammar), supplied as a
/// program supplies it (src/lib.rs).
#[no_mangle]
fn __legal_citations_data(name: &str) -> Option<&'static [u8]> {
    static GRAMMAR_GZ: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    (name == "grammar-corpus.json.gz").then(|| GRAMMAR_GZ.get_or_init(compressed_grammar).as_slice())
}

fn compress(path: PathBuf, value: &serde_json::Value) {
    let mut compressed = GzEncoder::new(Vec::new(), Compression::best());
    compressed.write_all(&serde_json::to_vec(value).unwrap()).unwrap();
    fs::write(path, compressed.finish().unwrap()).unwrap();
}

/// The alias mappings src/aliases.rs reads: strings (sections 0 and 1), the key version (2), target rows (3)
/// by structural key and observed rows (4) by folded form, each of target key, citation, records (a run in
/// the record pool, 5: start and length) and court (`u32::MAX` for none), then the blocked forms (6), sorted.
/// A target's court is the one court every one of its records was observed in, when there is one.
fn compile_aliases(out: &std::path::Path) {
    println!("cargo:rerun-if-changed={}", citations!("registry/aliases.json"));
    let source: serde_json::Value =
        serde_json::from_slice(&fs::read(citations!("registry/aliases.json")).expect("alias evidence"))
            .expect("valid alias evidence");
    let text = |value: &serde_json::Value| value.as_str().expect("alias string").to_owned();
    let mut record_courts: HashMap<String, String> = HashMap::new();
    for evidence in source["observed"].as_object().unwrap().values() {
        for record in evidence["records"].as_array().unwrap() {
            let court = text(&evidence["court"]);
            let previous = record_courts.insert(text(record), court.clone());
            assert!(previous.is_none_or(|previous| previous == court), "record observed in two courts");
        }
    }
    let mut strings = StringsWriter::default();
    // Each table's keys first, in row order, so its first column counts up.
    for table in [&source["targets"], &source["observed"]] {
        let keys: std::collections::BTreeSet<&String> = table.as_object().unwrap().keys().collect();
        keys.into_iter().for_each(|key| { strings.id(key); });
    }
    let mut pool = Vec::new();
    let mut table_rows = |table: &serde_json::Value, court: &dyn Fn(&serde_json::Value) -> Option<String>| {
        let table: BTreeMap<&String, &serde_json::Value> = table.as_object().unwrap().iter().collect();
        let mut rows = Vec::new();
        for (key, target) in table {
            let records: Vec<String> = target["records"].as_array().unwrap().iter().map(text).collect();
            rows.extend([strings.id(key), strings.id(&text(&target["key"])), strings.id(&text(&target["citation"])),
                pool.len() as u32, records.len() as u32]);
            pool.extend(records.iter().map(|record| strings.id(record)));
            rows.push(court(target).map_or(u32::MAX, |court| strings.id(&court)));
        }
        rows
    };
    let targets = table_rows(&source["targets"], &|target| {
        let courts: Option<std::collections::HashSet<&String>> = target["records"].as_array().unwrap().iter()
            .map(|record| record_courts.get(record.as_str().unwrap())).collect();
        courts.filter(|courts| courts.len() == 1).map(|courts| courts.into_iter().next().unwrap().clone())
    });
    let observed = table_rows(&source["observed"], &|evidence| Some(text(&evidence["court"])));
    let mut blocked: Vec<String> = source["blockedForms"].as_array().unwrap().iter().map(text).collect();
    blocked.sort();
    blocked.dedup();
    let blocked: Vec<u32> = blocked.iter().map(|form| strings.id(form)).collect();
    let version = strings.id(&text(&source["keyVersion"]));
    let [offsets, arena] = strings.sections();
    fs::write(out.join("aliases.bin"), blob(&[offsets, arena, words([version]), rows(&targets, 6), rows(&observed, 6),
        words(pool), rows(&blocked, 1)])).expect("compiled alias mappings");
}

/// The statute titles src/reference_names.rs reads (registry/statute-titles.txt, tools/statute-titles.py), compressed.
fn compress_statute_titles(out: &std::path::Path) {
    println!("cargo:rerun-if-changed={}", citations!("registry/statute-titles.txt"));
    let mut compressed = GzEncoder::new(Vec::new(), Compression::best());
    compressed.write_all(&fs::read(citations!("registry/statute-titles.txt")).expect("statute titles")).unwrap();
    fs::write(out.join("statute-titles.txt.gz"), compressed.finish().unwrap()).unwrap();
}

/// Each upstream project's repository, version and commit as upstream.lock pins them, the registry version's `upstream`.
fn upstream_pins(out: &std::path::Path) {
    const LOCK: &str = "../../upstream.lock";
    println!("cargo:rerun-if-changed={LOCK}");
    let mut pins = serde_json::Map::new();
    let mut project: Option<String> = None;
    for line in fs::read_to_string(LOCK).expect("upstream.lock").lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            // A project's own table, not its `[project.sha256]` hashes.
            project = (!section.contains('.')).then(|| section.to_owned());
        } else if let (Some(project), Some((key, value))) = (&project, line.split_once(" = ")) {
            if matches!(key, "repository" | "version" | "commit") {
                pins.entry(project.clone()).or_insert_with(|| serde_json::json!({}))[key] = value.trim_matches('"').into();
            }
        }
    }
    fs::write(out.join("pins.json"), serde_json::to_vec(&pins).unwrap()).expect("upstream pins");
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    upstream_pins(&out);
    println!("cargo:rerun-if-changed={GRAMMAR}");
    fs::write(out.join("grammar-corpus.json.gz"), compressed_grammar()).expect("embedded grammar");
    build_registry::compile(&out);
    compile_aliases(&out);
    compress_statute_titles(&out);
}
