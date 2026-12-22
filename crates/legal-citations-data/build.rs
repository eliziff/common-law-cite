use flate2::{write::GzEncoder, Compression};
use legal_grammar::table::{blob, rows, words, StringsWriter};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::{env, fs, path::PathBuf};
mod build_registry;

/// Where the data lives: the registry in legal-citations, the grammar in legal-grammar, where the tools that maintain them
/// write them.
macro_rules! citations { ($path:literal) => { concat!("../legal-citations/", $path) } }
const GRAMMAR_TABLES: &str = "../legal-grammar/data/tables";

pub(crate) fn str_array(v: &serde_json::Value) -> impl Iterator<Item = &str> {
    v.as_array().into_iter().flatten().filter_map(serde_json::Value::as_str)
}
pub(crate) fn push_strs(s: &mut StringsWriter, pool: &mut Vec<u32>, v: &serde_json::Value) -> [u32; 2] {
    push_span::<1>(pool, |p| p.extend(str_array(v).map(|item| s.id(item))))
}
pub(crate) fn push_span<const W: usize>(pool: &mut Vec<u32>, f: impl FnOnce(&mut Vec<u32>)) -> [u32; 2] {
    let start = (pool.len() / W) as u32;
    f(pool);
    [start, (pool.len() / W) as u32 - start]
}
pub(crate) fn write_blob(out: &std::path::Path, name: &str, strings: StringsWriter, rest: Vec<Vec<u8>>) {
    let mut sections = strings.sections().to_vec();
    sections.extend(rest);
    fs::write(out.join(name), blob(&sections)).unwrap_or_else(|e| panic!("write {name}: {e}"));
}

fn compiled_grammar() -> Vec<u8> {
    let mut entries: Vec<PathBuf> = fs::read_dir(GRAMMAR_TABLES).expect("grammar tables dir").filter_map(|e| {
        let p = e.ok()?.path();
        (p.extension().and_then(|s| s.to_str()) == Some("json")).then_some(p)
    }).collect();
    entries.sort();
    let mut tables = serde_json::Map::new();
    for path in entries {
        println!("cargo:rerun-if-changed={}", path.display());
        let name = path.file_stem().and_then(|s| s.to_str()).expect("grammar table stem").to_owned();
        let mut table: serde_json::Value = serde_json::from_slice(&fs::read(&path).expect("grammar table source")).expect("grammar table JSON");
        if let Some(root) = table.as_object_mut() {
            root.remove("provenance");
            for entry in root.get_mut("entries").and_then(|v| v.as_array_mut()).into_iter().flatten() {
                if let Some(obj) = entry.as_object_mut() { for k in ["provenance", "conventions", "vectors"] { obj.remove(k); } }
            }
        }
        tables.insert(name, table);
    }
    let mut corpus = serde_json::json!({"format": "legal-grammar-corpus:v1", "tables": tables});
    registry_defs(&mut corpus);
    let inv_path = citations!("registry/mcgill-inventory.json");
    println!("cargo:rerun-if-changed={inv_path}");
    let inventory: Vec<String> = serde_json::from_slice(&fs::read(inv_path).expect("mcgill-inventory.json")).expect("mcgill-inventory JSON");
    let inventory_reporters = inventory.iter().filter(|v| v.starts_with(|c: char| c.is_ascii_uppercase()))
        .map(|v| legal_grammar::abbreviation_pattern(v)).collect::<Vec<_>>().join("|");
    corpus["tables"]["citations"]["defs"].as_object_mut().expect("citation defs")
        .insert("inventory_reporters".to_owned(), serde_json::Value::String(inventory_reporters));
    let sha256: String = {
        use sha2::{Digest, Sha256};
        Sha256::digest(serde_json::to_vec(&corpus).unwrap()).iter().map(|b| format!("{b:02x}")).collect()
    };
    let mut strings = StringsWriter::default();
    let (format_id, sha256_id) = (strings.id(corpus["format"].as_str().unwrap()), strings.id(&sha256));
    let (mut table_rows, mut def_rows, mut entry_rows, mut str_pool, mut strip_pool, mut map_pool) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (table_idx, (name, table)) in corpus["tables"].as_object().unwrap().iter().enumerate() {
        let defs_start = (def_rows.len() / 2) as u32;
        let mut current_defs = HashMap::new();
        if let Some(defs) = table.get("defs").and_then(|v| v.as_object()) {
            let mut sorted: Vec<_> = defs.iter().collect();
            sorted.sort_by_key(|(k, _)| *k);
            for (k, v) in sorted {
                let value = v.as_str().unwrap();
                current_defs.insert(k.clone(), value.to_owned());
                def_rows.extend([strings.id(k), strings.id(value)]);
            }
        }
        table_rows.extend([strings.id(name), defs_start, (def_rows.len() / 2) as u32 - defs_start]);
        for entry in table.get("entries").and_then(|v| v.as_array()).into_iter().flatten() {
            let pat_str = entry["pattern"].as_str().unwrap();
            let flags_str = entry.get("flags").and_then(|v| v.as_str()).unwrap_or("");
            let (id, pattern, flags) = (strings.id(entry["id"].as_str().unwrap()), strings.id(pat_str), strings.id(flags_str));
            let rust = u32::from(entry.get("rust").and_then(|v| v.as_bool()).unwrap_or(false));
        let mut list = |key: &str| {
            let v = &entry["source"][key];
            assert!(v.is_null() || v.is_array(), "{}: source.{key} must be an array", entry["id"]);
            push_strs(&mut strings, &mut str_pool, v)
        };
        let ([guides_start, guides_len], [jurisdictions_start, jurisdictions_len]) = (list("guides"), list("jurisdictions"));
        let ([triggers_start, triggers_len], [prefilter_start, prefilter_len]) = (list("triggers"), list("prefilter"));
        let window_packed = entry["source"]["window"].as_array().map_or(0u32, |w| {
            (w[0].as_u64().unwrap() as u32) | ((w[1].as_u64().unwrap() as u32) << 16)
        });
        let (has_source, authority, reason, source_flags) = if let Some(source) = entry.get("source").filter(|v| !v.is_null()) {
            let b = |k, d| u32::from(source.get(k).and_then(|v| v.as_bool()).unwrap_or(d));
            let captures = source.get("captures").is_some_and(|v| v.as_bool().expect("source.captures must be boolean"));
            let is_linear = source.get("linear").and_then(|v| v.as_bool())
                .map_or_else(|| u32::from(legal_grammar::can_compile_linear(pat_str, flags_str, &current_defs)), u32::from);
            let prefix_bits = match source.get("prefix").and_then(|v| v.as_str()) {
                Some("authored") => 1u32, Some("quoted") => 2u32, Some("work") => 3u32,
                Some(other) => panic!("unknown source.prefix {other:?} on {}", entry["id"]),
                None => 0u32,
            };
            (1u32, strings.id(source["authority"].as_str().unwrap()), strings.id(source["reason"].as_str().unwrap()),
                is_linear | (b("relaxed", false) << 1) | (prefix_bits << 2)
                    | (u32::from(captures) << 4) | (b("moderate", false) << 5))
        } else { (0u32, strings.id(""), strings.id(""), 0) };
            let canonical = entry.get("canonical");
            let [lower_start, lower_len] = canonical.map_or([str_pool.len() as u32, 0], |c| push_strs(&mut strings, &mut str_pool, &c["lowercase"]));
            let [strip_start, strip_len] = push_span::<2>(&mut strip_pool, |p| {
                for (group, chars) in canonical.and_then(|c| c.get("strip")).and_then(|v| v.as_object()).into_iter().flatten() {
                    if let Some(chars) = chars.as_str() { p.extend([strings.id(group), strings.id(chars)]); }
                }});
            let [map_start, map_len] = push_span::<3>(&mut map_pool, |p| {
                for (group, mapping) in canonical.and_then(|c| c.get("map")).and_then(|v| v.as_object()).into_iter().flatten() {
                    for (from, to) in mapping.as_object().into_iter().flatten() {
                        if let Some(to) = to.as_str() { p.extend([strings.id(group), strings.id(from), strings.id(to)]); }
                    }
                }});
            entry_rows.extend([
                id, table_idx as u32, pattern, flags, rust, has_source, authority, reason, guides_start, guides_len, source_flags,
                lower_start, lower_len, strip_start, strip_len, map_start, map_len, jurisdictions_start, jurisdictions_len,
                window_packed, triggers_start, triggers_len, prefilter_start, prefilter_len]);
        }
    }
    let mut sections = strings.sections().to_vec();
    sections.extend([words([format_id, sha256_id]), rows(&table_rows, 3), rows(&def_rows, 2),
        rows(&entry_rows, legal_grammar::ENTRY_WIDTH), words(str_pool), rows(&strip_pool, 2), rows(&map_pool, 3)]);
    blob(&sections)
}

/// Populates citation grammar defs derived from registry rows.
fn registry_defs(corpus: &mut serde_json::Value) {
    use serde_json::Value;
    let rows = |name: &str| -> Vec<Value> {
        let path = format!("../legal-citations/registry/{name}.json");
        println!("cargo:rerun-if-changed={path}");
        serde_json::from_slice(&fs::read(&path).expect("registry rows")).expect("registry JSON")
    };
    let (laws, courts, journals) = (rows("laws"), rows("courts"), rows("journals"));
    let strings_of = |row: &Value, field: &str| str_array(&row[field]).map(str::to_owned).collect::<Vec<_>>();
    let surfaces = |row: &Value| [row["abbreviation"].as_str().expect("law abbreviation").to_owned()].into_iter()
        .chain(strings_of(row, "variations")).collect::<Vec<_>>();
    let forms = |row: &Value| if row.get("forms").is_some() { strings_of(row, "forms") }
        else if matches!(row["kind"].as_str(), Some("revised_statutes" | "annual_statutes")) { vec!["statute".to_owned()] }
        else { Vec::new() };
    // Each def and the names it lists: a law form and whether its French names, its others or both (`None`).
    const SERIES: [(&str, &str, Option<bool>); 7] = [("ca_statute_series", "statute", Some(false)),
        ("fr_statute_series", "statute", Some(true)), ("ca_compiled_series", "compiled", None),
        ("ca_instrument_series", "instrument", Some(false)), ("fr_instrument_series", "instrument", Some(true)),
        ("ca_consolidated_series", "consolidated", None), ("ca_revised_regulation_series", "revised_regulation", None)];
    let mut names: BTreeMap<&str, std::collections::BTreeSet<String>> = BTreeMap::new();
    for row in &laws {
        let french = strings_of(row, "french");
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
            names.entry(def).or_default().extend(strings_of(row, field));
        }
        if row["region"].as_str().is_some_and(|region| region.starts_with("ca")) && row["type"] != "tribunal" {
            names.entry("cue_court_codes").or_default().extend(strings_of(row, "neutral"));
        }
    }
    for row in laws.iter().chain(&journals) {
        for (def, form) in [("treaty_series", "treaty"), ("treaty_year_series", "treaty_year"), ("treaty_number_series", "treaty_number")] {
            let listed = names.entry(def).or_default();
            if !strings_of(row, "forms").iter().any(|written| written == form) { continue; }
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
        let read = if SERIES.iter().any(|(name, ..)| *name == def) { &legal_grammar::abbreviation_pattern as &dyn Fn(&str) -> String } else { &written };
        let value = surfaces.iter().map(|surface| read(surface)).collect::<Vec<_>>().join("|");
        defs.insert(def.to_owned(), Value::String(value));
    }
}

/// The grammar this build reads itself (build_registry's literal tables go through legal-grammar), supplied as a
/// program supplies it (src/lib.rs).
#[no_mangle]
fn __legal_citations_data(name: &str) -> Option<&'static [u8]> {
    static GRAMMAR_BIN: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    (name == "grammar-corpus.bin").then(|| GRAMMAR_BIN.get_or_init(compiled_grammar).as_slice())
}

#[allow(dead_code)]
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
        courts.filter(|courts| courts.len() == 1).map(|courts| courts.into_iter().next().unwrap().clone())});
    let observed = table_rows(&source["observed"], &|evidence| Some(text(&evidence["court"])));
    let mut blocked: Vec<String> = source["blockedForms"].as_array().unwrap().iter().map(text).collect();
    blocked.sort();
    blocked.dedup();
    let blocked: Vec<u32> = blocked.iter().map(|form| strings.id(form)).collect();
    let version = strings.id(&text(&source["keyVersion"]));
    write_blob(out, "aliases.bin", strings, vec![
        words([version]), rows(&targets, 6), rows(&observed, 6), words(pool), rows(&blocked, 1)]);
}

/// The statute titles src/reference_names.rs reads (registry/statute-titles.txt), compressed.
fn compress_statute_titles(out: &std::path::Path) {
    println!("cargo:rerun-if-changed={}", citations!("registry/statute-titles.txt"));
    let mut compressed = GzEncoder::new(Vec::new(), Compression::best());
    compressed.write_all(&fs::read(citations!("registry/statute-titles.txt")).expect("statute titles")).unwrap();
    fs::write(out.join("statute-titles.txt.gz"), compressed.finish().unwrap()).unwrap();
}

/// Each upstream project's repository, version and commit as upstream.lock pins them, compiled into `pins.bin`:
/// strings (sections 0 and 1) and rows (section 2, width 4: project, repository, version, commit).
fn upstream_pins(out: &std::path::Path) {
    const LOCK: &str = "../../upstream.lock";
    println!("cargo:rerun-if-changed={LOCK}");
    let mut pins: BTreeMap<String, [String; 3]> = BTreeMap::new();
    let mut project: Option<String> = None;
    for line in fs::read_to_string(LOCK).expect("upstream.lock").lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            // A project's own table, not its `[project.sha256]` hashes.
            project = (!section.contains('.')).then(|| section.to_owned());
        } else if let (Some(project), Some((key, value))) = (&project, line.split_once(" = ")) {
            let value = value.trim_matches('"').to_owned();
            let slot = pins.entry(project.clone()).or_default();
            match key {
                "repository" => slot[0] = value,
                "version" => slot[1] = value,
                "commit" => slot[2] = value,
                _ => {}
            }
        }
    }
    let mut strings = StringsWriter::default();
    let mut pin_rows = Vec::new();
    for (project, [repo, version, commit]) in pins {
        pin_rows.extend([strings.id(&project), strings.id(&repo), strings.id(&version), strings.id(&commit)]);
    }
    write_blob(out, "pins.bin", strings, vec![rows(&pin_rows, 4)]);
}

fn compile_word_lists(out: &std::path::Path) {
    println!("cargo:rerun-if-changed=data/word_lists.json");
    let src: serde_json::Value =
        serde_json::from_slice(&fs::read("data/word_lists.json").expect("word_lists.json")).expect("valid word_lists");
    let mut strings = StringsWriter::default();
    let (mut set_rows, mut set_pool, mut map_rows, mut map_pool) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut sets: Vec<_> = src["sets"].as_object().unwrap().iter().collect();
    sets.sort_by_key(|(k, _)| *k);
    for (name, val) in sets {
        let mut items: Vec<&str> = str_array(val).collect();
        items.sort_unstable();
        items.dedup();
        let [start, len] = push_span::<1>(&mut set_pool, |p| p.extend(items.iter().map(|s| strings.id(s))));
        set_rows.extend([strings.id(name), start, len]);
    }
    let mut maps: Vec<_> = src["maps"].as_object().unwrap().iter().collect();
    maps.sort_by_key(|(k, _)| *k);
    for (name, val) in maps {
        let mut pairs: Vec<(&str, &str)> = val.as_object().unwrap().iter()
            .map(|(k, v)| (k.as_str(), v.as_str().unwrap())).collect();
        pairs.sort_unstable_by_key(|&(k, _)| k);
        let [start, len] = push_span::<2>(&mut map_pool, |p| {
            for (k, v) in pairs { p.extend([strings.id(k), strings.id(v)]); }
        });
        map_rows.extend([strings.id(name), start, len]);
    }
    write_blob(out, "word-lists.bin", strings,
        vec![rows(&set_rows, 3), words(set_pool), rows(&map_rows, 3), rows(&map_pool, 2)]);
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    upstream_pins(&out);
    println!("cargo:rerun-if-changed={GRAMMAR_TABLES}");
    fs::write(out.join("grammar-corpus.bin"), compiled_grammar()).expect("embedded grammar");
    build_registry::compile(&out);
    compile_aliases(&out);
    compile_word_lists(&out);
    compress_statute_titles(&out);
}
