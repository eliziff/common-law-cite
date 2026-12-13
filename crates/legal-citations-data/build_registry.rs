//! Compile the source registry into the small records used by citation matching.
//! Source fields and keys remain intact in the separately embedded registry API.
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::{fs, path::Path};
use unicode_normalization::UnicodeNormalization;

fn read(path: &str) -> Value {
    let path = format!("../legal-citations/{path}");
    println!("cargo:rerun-if-changed={path}");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
fn string(value: &Value) -> &str { value.as_str().unwrap_or("") }
fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}
fn year(value: &Value) -> Option<u16> { string(value).get(..4)?.parse().ok() }
fn slug(value: &str) -> String {
    let mut result = String::new();
    let mut separator = false;
    for c in value.nfkd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)) {
        if matches!(c, '.' | '\'' | '’') { continue; }
        if c.is_ascii_alphanumeric() {
            if separator && !result.is_empty() { result.push('-'); }
            result.push(c.to_ascii_lowercase());
            separator = false;
        } else { separator = true; }
    }
    if result.is_empty() { "x".into() } else { result }
}
fn unique(base: &str, taken: &mut BTreeSet<String>, suffix: &str) -> String {
    if taken.insert(base.into()) { return base.into(); }
    let base = if suffix.is_empty() { base.into() } else { format!("{base}-{suffix}") };
    if taken.insert(base.clone()) { return base; }
    for n in 2.. {
        let id = format!("{base}-{n}");
        if taken.insert(id.clone()) { return id; }
    }
    unreachable!()
}
fn region(values: &Value) -> String {
    // Preserve the engine's national scope for upstream reporters. Detailed
    // Juris-M jurisdictions remain available unchanged in the source record.
    let values: BTreeSet<String> = values.as_array().into_iter().flatten().map(|value| {
        let parts: Vec<_> = string(value).split(';').next().unwrap_or("").split(':').collect();
        match parts.as_slice() {
            ["gb" | "en", ..] => "uk-ew".into(),
            _ => "us".into(),
        }
    }).collect();
    if values.len() == 1 { values.into_iter().next().unwrap() } else { "us".into() }
}
/// Whether the crate is built with the jurisdiction `jurisdiction` (`ca-on`, `us`, `uk-ew`) belongs to:
/// its feature (`canada`, `us`, `uk`, ...). International and unplaced rows are always kept.
fn enabled(jurisdiction: &str) -> bool {
    let feature = match jurisdiction.split('-').next().unwrap_or("") {
        "ca" => "CANADA", "us" => "US", "uk" => "UK", "au" => "AUSTRALIA", "nz" => "NEW_ZEALAND",
        "ie" => "IRELAND", "hk" => "HONG_KONG", "sg" => "SINGAPORE", "za" => "SOUTH_AFRICA",
        "in" => "INDIA", "my" => "MALAYSIA", "ke" => "KENYA", "ng" => "NIGERIA",
        "ph" => "PHILIPPINES", "carib" | "jm" | "bb" | "tt" | "gy" | "bz" => "CARIBBEAN",
        _ => return true,
    };
    std::env::var_os(format!("CARGO_FEATURE_{feature}")).is_some()
}

/// The jurisdiction a registry row belongs to: its own, else `us` for a reporters-db record.
fn row_jurisdiction(row: &Value) -> &str {
    match string(&row["jurisdiction"]) {
        "" if string(&row["source"]) == "reporters-db" => "us",
        "" => string(&row["region"]),
        jurisdiction => jurisdiction,
    }
}

fn names(row: &Value) -> Value {
    let mut result = json!({"en": row["name"]});
    if let Some(fr) = row.get("name_fr") { result["fr"] = fr.clone(); }
    result
}

fn court_hierarchy(court: &Value) -> &'static str {
    let level = string(&court["level"]);
    let kind = string(&court["type"]);
    if string(&court["id"]) == "scotus" || level == "colr" { "apex" }
    else if level == "iac" { "appellate" }
    else if level.starts_with("gjc") { "superior_trial" }
    else if level == "ljc" { "inferior_trial" }
    else if kind == "appellate" { "appellate" }
    else if kind.starts_with("trial") { "superior_trial" }
    else if kind == "bankruptcy" { "inferior_trial" } else { "tribunal" }
}

/// Authored extensions carry citation identity independently of the upstream key.
fn authored_index(table: &str, row: &Value) -> Value {
    let mut result = row.clone();
    let object = result.as_object_mut().unwrap();
    if table != "courts" {
        let id = object.remove("citation_id").unwrap();
        object.insert("id".into(), id);
    }
    if table != "journals" { result["name"] = names(row); }
    if table == "courts" {
        result["jurisdiction"] = row["region"].clone();
        result["level"] = json!(court_hierarchy(row));
    }
    if table == "reporters" {
        result["editions"] = Value::Array(row["editions"].as_object().unwrap().iter().map(|(key, edition)| {
            let mut edition = edition.clone();
            edition["abbreviation"] = json!(key);
            for bound in ["start", "end"] {
                if let Some(value) = year(&edition[bound]) { edition[bound] = json!(value); }
                else { edition.as_object_mut().unwrap().remove(bound); }
            }
            edition
        }).collect());
        let order = row["edition_order"].as_array().unwrap();
        result["editions"].as_array_mut().unwrap().sort_by_key(|edition|
            order.iter().position(|key| key == &edition["abbreviation"]).unwrap());
    }
    result
}

/// The years `registry/journal-years.json` gives journals (their run and the years volumes appeared, each with its
/// source), on every journal row written as its key is: the journal a citation key names, folded.
fn journal_years(rows: &mut [Value]) {
    let years = read("registry/journal-years.json");
    let years = years.as_object().unwrap();
    for row in rows {
        let names = std::iter::once(string(&row["abbreviation"]).to_owned()).chain(strings(&row["variations"]));
        let Some(entry) = names.map(|name| legal_text::fold(&name)).find_map(|name| years.get(&name)) else { continue };
        for bound in ["start", "end"] {
            if let Some(year) = entry[bound]["year"].as_u64() { row[bound] = json!(year); }
        }
        let anchors: Vec<Value> = entry["anchors"].as_array().into_iter().flatten().map(|anchor| {
            let mut indexed = json!({"volume": anchor["volume"], "year": anchor["year"]});
            if anchor["last_year"].is_number() { indexed["last_year"] = anchor["last_year"].clone(); }
            indexed
        }).collect();
        if !anchors.is_empty() { row["anchors"] = json!(anchors); }
    }
}

/// reporters-db's template variables (`regexes.json`, as reporters_db.utils.process_variables reads them) and the
/// authored ones beside them (`registry/regexes.json`): nested keys joined with `_`, notes (`#`) left out, each with
/// an `_optional` twin, then each expanded until it names no other. A standard page is the one the eyecite port reads
/// (`us_page`), as `tools/sync-upstream.py` gave its extractors.
fn template_variables() -> BTreeMap<String, String> {
    fn flatten(values: &Value, prefix: &str, into: &mut BTreeMap<String, String>) {
        for (key, value) in values.as_object().unwrap() {
            if key.ends_with('#') { continue; }
            let name = [prefix, key].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join("_");
            match value {
                Value::Object(_) => flatten(value, &name, into),
                _ => { into.insert(name, string(value).to_owned()); }
            }
        }
    }
    let mut upstream = read("registry/upstream/reporters-db/regexes.json");
    let tables = legal_grammar::load_tables().expect("grammar corpus");
    upstream["page"][""] = json!(format!("(?P<page>{})", tables["cite.us.reporter.candidate.extended"].defs["us_page"]));
    let mut variables = BTreeMap::new();
    flatten(&upstream, "", &mut variables);
    let mut authored = BTreeMap::new();
    flatten(&read("registry/regexes.json"), "", &mut authored);
    for (name, value) in authored {
        assert!(variables.insert(name.clone(), value).is_none(), "registry/regexes.json: {name} shadows reporters-db's");
    }
    let optional: Vec<_> = variables.iter().map(|(name, value)| (format!("{name}_optional"), format!("(?:{value} ?)?"))).collect();
    variables.extend(optional);
    let names: Vec<String> = variables.keys().cloned().collect();
    for name in names {
        let expanded = expand(&variables[&name], &variables);
        variables.insert(name, expanded);
    }
    variables
}

/// Python's `string.Template(value).safe_substitute(variables)`: `$name` (the longest run of letters, digits and
/// underscores, not starting with a digit) becomes its value when it has one, and `$$` one `$`.
fn substitute(value: &str, variables: &BTreeMap<String, String>) -> String {
    let mut expanded = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('$') {
        expanded.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if let Some(after) = after.strip_prefix('$') {
            expanded.push('$');
            rest = after;
            continue;
        }
        let length = after.bytes().enumerate()
            .take_while(|&(index, byte)| byte == b'_' || byte.is_ascii_alphabetic() || index > 0 && byte.is_ascii_digit())
            .count();
        match variables.get(&after[..length]).filter(|_| length > 0) {
            Some(variable) => expanded.push_str(variable),
            None => { expanded.push('$'); expanded.push_str(&after[..length]); }
        }
        rest = &after[length..];
    }
    expanded.push_str(rest);
    expanded
}

/// [`substitute`] repeated until nothing changes, as reporters_db.utils.recursive_substitute.
fn expand(value: &str, variables: &BTreeMap<String, String>) -> String {
    let mut value = value.to_owned();
    for _ in 0..100 {
        let expanded = substitute(&value, variables);
        if expanded == value { return value; }
        value = expanded;
    }
    panic!("template exceeds reporters-db's recursion depth: {value}")
}

/// eyecite's `_relax_ws(re.escape(name))`: a period may be followed by whitespace, and a run of spaces is any.
fn relaxed(name: &str) -> String {
    let escaped = legal_grammar::python_escape(name).replace(r"\.", r"\.\s*");
    let space = |rest: &str| rest.strip_prefix("\\ ").or_else(|| rest.strip_prefix(' ')).map(str::len);
    let mut relaxed = String::with_capacity(escaped.len());
    let mut rest = escaped.as_str();
    while let Some(character) = rest.chars().next() {
        if space(rest).is_some() {
            while let Some(left) = space(rest) { rest = &rest[rest.len() - left..]; }
            relaxed.push_str(r"\s*");
        } else {
            relaxed.push(character);
            rest = &rest[character.len_utf8()..];
        }
    }
    relaxed
}

/// eyecite's citation extractors (tokenizers._populate_reporter_extractors at its pinned commit) over the registry's
/// reporters-db tables: each edition's templates (the standard citation when it has none; a law's section sign may be
/// doubled or closed up), its name and its variations each filled in as eyecite spells them, one extractor per
/// pattern with its short form beside it, each holding the editions it reads exactly and by variation and the names a
/// text must write for it to run; and the always-on U.S.C. form the grammar reads. src/us_extractors.rs reads them.
fn us_extractors(variables: &BTreeMap<String, String>) -> Value {
    let tables = legal_grammar::load_tables().expect("grammar corpus");
    let mut editions: Vec<Value> = Vec::new();
    let mut extractors: Vec<(String, Value)> = Vec::new();
    let mut add = |template: &str, names: &[String], edition: usize, kind: &str, standard: bool| {
        let filled = names.iter().map(|name| relaxed(name)).collect::<Vec<_>>().join("|");
        let pattern = substitute(&expand(template, variables), &BTreeMap::from([("edition".to_owned(), filled)]));
        let strings: &[String] = if pattern.contains(&relaxed(&names[0])) { names } else { &[] };
        let short = pattern.replace("(?P<page>", r"at\s?(p(\.|age)?)? (?P<page>");
        let forms = std::iter::once((pattern.clone(), false)).chain((short != pattern).then_some((short, true)));
        for (expression, is_short) in forms {
            let at = match extractors.iter().position(|(seen, _)| *seen == expression) {
                Some(at) => at,
                None => {
                    extractors.push((expression, json!({"exact": [], "variations": [], "strings": [], "short": is_short, "standard": standard})));
                    extractors.len() - 1
                }
            };
            let cluster = &mut extractors[at].1;
            cluster[kind].as_array_mut().unwrap().push(json!(edition));
            cluster["strings"].as_array_mut().unwrap().extend(strings.iter().map(|name| json!(name)));
        }
    };
    for source_name in ["reporters", "laws", "journals"] {
        let sources = read(&format!("registry/upstream/reporters-db/{source_name}.json"));
        for (source_key, cluster) in sources.as_object().unwrap() {
            for source in cluster.as_array().unwrap() {
                let reporter = json!({"short_name": source_key, "name": source["name"], "cite_type": source["cite_type"], "source": source_name});
                let rows: Vec<(String, &Value)> = if source_name == "reporters" {
                    source["editions"].as_object().unwrap().iter().map(|(name, row)| (name.clone(), row)).collect()
                } else {
                    vec![(source_key.clone(), source)]
                };
                for (name, row) in rows {
                    let edition = editions.len();
                    editions.push(json!({"short_name": name, "reporter": reporter, "start": row["start"], "end": row["end"]}));
                    let variations: Vec<String> = if source_name == "reporters" {
                        source["variations"].as_object().unwrap().iter().filter(|(_, value)| string(value) == name)
                            .map(|(key, _)| key.clone()).collect()
                    } else {
                        strings(&source["variations"])
                    };
                    let templates = row.get("regexes").map(strings).filter(|templates| !templates.is_empty())
                        .unwrap_or_else(|| vec!["$full_cite".into()]);
                    for template in templates {
                        let template = if source_name == "laws" { template.replace("§ ", "§§? ?") } else { template };
                        let standard = template == "$full_cite" && source_name != "laws";
                        add(&template, std::slice::from_ref(&name), edition, "exact", standard);
                        if !variations.is_empty() { add(&template, &variations, edition, "variations", standard); }
                    }
                }
            }
        }
    }
    let mut rows: Vec<Value> = extractors.into_iter().map(|(pattern, mut cluster)| {
        let pattern = if cluster["short"] == json!(true) {
            pattern.replace(r"at\s?(p(\.|age)?)? (?P<page>", r"(?P<__short_at>at)\s?(p(\.|age)?)? (?P<page>")
        } else { pattern };
        let pattern = format!("(?:^|[^a-zA-Z0-9])(?<__citation>{})(?:[^a-zA-Z0-9]|$)", pattern.replace("(?P<", "(?<"));
        let mut names: Vec<String> = strings(&cluster["strings"]);
        names.sort();
        names.dedup();
        let mut row = json!({"pattern": pattern});
        for field in ["exact", "variations"] { row[field] = cluster[field].take(); }
        row["strings"] = json!(names);
        for field in ["short", "standard"] { row[field] = cluster[field].take(); }
        row
    }).collect();
    let common = &tables["cite.us.law.common"].entry.pattern;
    let common = common.strip_prefix("(?<![A-Za-z0-9])").unwrap_or(common);
    let common = common.strip_suffix("(?![A-Za-z0-9])").unwrap_or(common);
    let usc: Vec<usize> = editions.iter().enumerate()
        .filter(|(_, edition)| edition["short_name"] == json!("U.S.C.") && edition["reporter"]["source"] == json!("laws"))
        .map(|(at, _)| at).collect();
    rows.push(json!({"pattern": format!("(?<![A-Za-z0-9])(?<__citation>{common})(?![A-Za-z0-9])"), "exact": usc,
        "variations": [], "strings": [], "short": false, "standard": true, "ecmascript": true}));
    json!({"editions": editions, "extractors": rows})
}

/// The literal screens src/grammar_literals.rs reads, worked out here once instead of at every start: for each grammar
/// entry, the literals one of which its every match holds as each compiler reads it (linear, backtracking, Python,
/// ASCII-bounded) and the group its every match opens with; for each US extractor, its pattern's. `null` where there
/// are none or the entry does not compile that way.
fn compile_grammar_literals(out: &Path, extractors: Option<&Value>) {
    use legal_grammar::table::{blob, rows, words, StringsWriter};
    let ok = |value: legal_grammar::Result<Option<Vec<String>>>| value.ok().flatten();
    let mut text = StringsWriter::default();
    let mut pool = Vec::new();
    let mut push_run = |values: Option<Vec<String>>, text: &mut StringsWriter| -> [u32; 2] {
        let Some(values) = values else { return [u32::MAX, 0]; };
        let start = pool.len() as u32;
        let len = values.len() as u32;
        for value in values { pool.push(text.id(&value)); }
        [start, len]
    };
    let mut ids: Vec<String> = legal_grammar::load_tables().expect("grammar corpus").keys().cloned().collect();
    ids.sort();
    let mut entries = Vec::with_capacity(ids.len() * 10);
    let mut requirements = Vec::new();
    for id in &ids {
        entries.push(text.id(id));
        entries.extend(push_run(ok(legal_grammar::ecmascript_table_entry_literals(id)), &mut text));
        entries.extend(push_run(ok(legal_grammar::table_entry_literals(id)), &mut text));
        entries.extend(push_run(ok(legal_grammar::ascii_bounded_table_entry_literals(id)), &mut text));
        entries.push(legal_grammar::ecmascript_table_entry_leading_group(id).ok().flatten()
            .map_or(u32::MAX, |leading| text.id(&leading)));
        // A branch with no necessary literal makes screening the entire form unsafe.
        let start = requirements.len() / 3;
        let branches = legal_grammar::source_branches(id).expect("source literals");
        if branches.iter().all(|branch| !branch.required.is_empty()) {
            for (branch, alternative) in branches.iter().enumerate() {
                for (group, words) in alternative.required.iter().enumerate() {
                    for word in words {
                        requirements.extend([branch as u32, group as u32, text.id(word)]);
                    }
                }
            }
        }
        entries.extend([start as u32, (requirements.len() / 3 - start) as u32]);
    }
    let mut ext_rows = Vec::new();
    for extractor in extractors.into_iter().flat_map(|data| data["extractors"].as_array().unwrap()) {
        let pattern = string(&extractor["pattern"]);
        let lits = if extractor["ecmascript"] == json!(true) {
            ok(legal_grammar::ecmascript_backtracking_pattern_literals(pattern, ""))
        } else {
            ok(legal_grammar::python_pattern_literals(pattern, ""))
        };
        ext_rows.extend(push_run(lits, &mut text));
    }
    let [offsets, arena] = text.sections();
    std::fs::write(out.join("grammar-literals.bin"),
        blob(&[offsets, arena, rows(&entries, 10), rows(&ext_rows, 2), words(pool), rows(&requirements, 3)])).expect("compiled grammar literals");
}

/// The extractors as the blob src/us_extractors.rs reads: strings (sections 0 and 1); extractor rows (2) of pattern,
/// exact editions, variation editions and names (each a run in the pool, 3: start and length) and flags; edition rows
/// (4) of short name, reporter short name, name, cite type and source, start and end.
fn compile_us_extractors(out: &Path, data: &Value) {
    use legal_grammar::table::{blob, rows, words, StringsWriter};
    let mut text = StringsWriter::default();
    let (mut extractors, mut pool, mut editions) = (Vec::new(), Vec::new(), Vec::new());
    let run = |values: Vec<u32>, pool: &mut Vec<u32>| {
        let start = pool.len() as u32;
        let len = values.len() as u32;
        pool.extend(values);
        [start, len]
    };
    for extractor in data["extractors"].as_array().unwrap() {
        let indices = |field: &str| extractor[field].as_array().unwrap().iter()
            .map(|index| u32::try_from(index.as_u64().unwrap()).unwrap()).collect::<Vec<_>>();
        let flag = |field: &str, bit: u32| if extractor.get(field).and_then(Value::as_bool).unwrap_or(false) { bit } else { 0 };
        extractors.push(text.id(string(&extractor["pattern"])));
        extractors.extend(run(indices("exact"), &mut pool));
        extractors.extend(run(indices("variations"), &mut pool));
        let names = extractor["strings"].as_array().unwrap().iter().map(|name| text.id(string(name))).collect();
        extractors.extend(run(names, &mut pool));
        extractors.push(flag("short", 1) | flag("standard", 2) | flag("ecmascript", 4));
    }
    for edition in data["editions"].as_array().unwrap() {
        let reporter = &edition["reporter"];
        for value in [&edition["short_name"], &reporter["short_name"], &reporter["name"], &reporter["cite_type"], &reporter["source"]] {
            editions.push(text.id(string(value)));
        }
        for date in [&edition["start"], &edition["end"]] {
            editions.push(date.as_str().map_or(u32::MAX, |date| text.id(date)));
        }
    }
    let [offsets, arena] = text.sections();
    std::fs::write(out.join("us-extractors.bin"),
        blob(&[offsets, arena, rows(&extractors, 8), words(pool), rows(&editions, 7)])).expect("compiled US extractors");
}

/// One named row: a registry row a citation names, its names (`exact`) and variations, and its templates.
fn named_row(table: &str, edition: &str, source: &str, jurisdiction: &str, variations: Vec<String>, templates: Vec<String>) -> Value {
    json!({"table": table, "edition": edition, "source": source, "jurisdiction": jurisdiction,
        "variations": variations, "templates": templates})
}

/// The named rows of an authored court, reporter or journal (laws are read by the legislation grammars and the US
/// extractors). A row's own `regexes` (a reporter's on each edition) are its templates; without them a reporter takes
/// reporters-db's standard citation and, when its volume is a year, the year-volume report, and a court its neutral
/// citation.
fn authored_named(table: &str, row: &Value, into: &mut Vec<Value>) {
    let jurisdiction = string(&row[if table == "courts" { "region" } else { "jurisdiction" }]);
    if !enabled(jurisdiction) { return; }
    match table {
        "courts" => {
            let neutral = strings(&row["neutral"]);
            let Some((name, variations)) = neutral.split_first() else { return };
            let templates = row.get("regexes").map_or_else(||
                vec!["$commonwealth_neutral".into(), "$commonwealth_neutral_bracketed".into()], strings);
            into.push(named_row(table, name, "authored", jurisdiction, variations.to_vec(), templates));
        }
        "reporters" => for (edition, record) in row["editions"].as_object().unwrap() {
            // A reporter numbered by year in any period is also cited by its year alone.
            let by_year = row["year_volume"].as_bool() == Some(true) || record["numbering"].as_array().into_iter().flatten()
                .any(|period| period["year_volume"].as_bool() == Some(true));
            let templates = match record.get("regexes") {
                Some(regexes) => strings(regexes),
                None if by_year => vec!["$full_cite".into(), "$commonwealth_report_year_volume".into()],
                None => vec!["$full_cite".into()],
            };
            let mut variations: Vec<String> = row["variations"].as_object().into_iter().flatten()
                .filter(|(_, canonical)| string(canonical) == edition).map(|(surface, _)| surface.clone()).collect();
            variations.sort();
            into.push(named_row(table, edition, string(&row["source"]), jurisdiction, variations, templates));
        },
        _ => {
            let templates = row.get("regexes").map_or_else(|| vec!["$full_cite".into()], strings);
            into.push(named_row(table, string(&row["abbreviation"]), string(&row["source"]), jurisdiction,
                strings(&row["variations"]), templates));
        }
    }
}

/// The named rows of a reporters-db reporter or journal, each edition of a reporter its own, with its regexes or else
/// the standard citation, as eyecite reads them.
fn upstream_named(table: &str, key: &str, original: &Value, into: &mut Vec<Value>) {
    // A reporter's place is its region.
    let jurisdiction = match string(&original["region"]) { region if table == "reporters" && !region.is_empty() => region, _ => "us" };
    if !enabled(jurisdiction) { return; }
    let templates = |record: &Value| {
        let templates = strings(&record["regexes"]);
        if templates.is_empty() { vec!["$full_cite".to_owned()] } else { templates }
    };
    if table == "reporters" {
        for (edition, record) in original["editions"].as_object().unwrap() {
            let mut variations: Vec<String> = original["variations"].as_object().into_iter().flatten()
                .filter(|(_, canonical)| string(canonical) == edition).map(|(surface, _)| surface.clone()).collect();
            variations.sort();
            into.push(named_row(table, edition, "reporters-db", jurisdiction, variations, templates(record)));
        }
    } else {
        into.push(named_row(table, key, "reporters-db", jurisdiction, strings(&original["variations"]), templates(original)));
    }
}

const NONE: u32 = u32::MAX;

/// The named rows src/named.rs reads, compiled to `named.bin`:
/// strings (0..2), conventions (2), shapes (3), rows (4), str_pool (5), shape_idx_pool (6).
fn compile_named(out: &Path, input_rows: Vec<Value>) {
    use legal_grammar::table::{blob, rows, words, StringsWriter};
    let variables = template_variables();
    let mut shapes: Vec<String> = Vec::new();
    let mut positions: BTreeMap<String, usize> = BTreeMap::new();
    let mut writer = StringsWriter::default();
    let mut str_pool = Vec::new();
    let mut shape_idx_pool = Vec::new();
    let mut row_words = Vec::with_capacity(input_rows.len() * 8);

    for row in &input_rows {
        let templates = strings(&row["templates"]);
        let shapes_start = shape_idx_pool.len() as u32;
        for template in &templates {
            let shape = expand(template, &variables);
            assert!(!shape.contains('$') || shape.contains("(?P<reporter>$edition)"), "template {template} names an unknown variable: {shape}");
            let idx = *positions.entry(shape.clone()).or_insert_with(|| { shapes.push(shape); shapes.len() - 1 });
            shape_idx_pool.push(idx as u32);
        }
        let shapes_len = shape_idx_pool.len() as u32 - shapes_start;
        let table = match string(&row["table"]) {
            "reporters" => 0u32,
            "journals" => 1u32,
            "courts" => 2u32,
            other => panic!("unknown named table {other}"),
        };
        let edition = writer.id(string(&row["edition"]));
        let source = writer.id(string(&row["source"]));
        let jurisdiction = writer.id(string(&row["jurisdiction"]));
        let vars_start = str_pool.len() as u32;
        for variation in strings(&row["variations"]) {
            str_pool.push(writer.id(&variation));
        }
        let vars_len = str_pool.len() as u32 - vars_start;
        row_words.extend([table, edition, source, jurisdiction, vars_start, vars_len, shapes_start, shapes_len]);
    }

    let conventions = [
        writer.id(&expand("$commonwealth_year_before", &variables)),
        writer.id(&expand("$commonwealth_issue", &variables)),
        writer.id(&expand("$volume", &variables)),
    ];
    let mut shape_rows = Vec::with_capacity(shapes.len() * 4);
    for shape in &shapes {
        let pattern_id = writer.id(shape);
        let lits = if shape.contains("(?P<reporter>$edition)") {
            None
        } else {
            legal_grammar::python_pattern_literals(&legal_grammar::spaced(shape), "").ok().flatten()
        };
        let (has_lits, lits_start, lits_len) = match lits {
            Some(list) => {
                let start = str_pool.len() as u32;
                for lit in list {
                    str_pool.push(writer.id(&lit));
                }
                (1u32, start, str_pool.len() as u32 - start)
            }
            None => (0u32, 0, 0),
        };
        shape_rows.extend([pattern_id, has_lits, lits_start, lits_len]);
    }
    let [offsets, arena] = writer.sections();
    fs::write(
        out.join("named.bin"),
        blob(&[
            offsets,
            arena,
            words(conventions),
            rows(&shape_rows, 4),
            rows(&row_words, 8),
            words(str_pool),
            words(shape_idx_pool),
        ]),
    )
    .expect("compiled named rows");
}

/// Compiles `registry-index.bin` (24 sections) with all entity tables and precomputed folded indexes.
fn compile_registry_index(out: &Path, index: &Value) {
    use legal_grammar::table::{blob, rows, words, StringsWriter};
    let mut strings = StringsWriter::default();
    let mut str_pool = Vec::new();
    let mut kv_pool = Vec::new();
    let mut canlii_routes = Vec::new();
    let mut editions_rows = Vec::new();
    let mut numberings_rows = Vec::new();
    let mut volume_years_rows = Vec::new();

    let opt_str = |s: &mut StringsWriter, v: &Value| v.as_str().map_or(NONE, |text| s.id(text));
    let opt_u16 = |v: &Value| v.as_u64().map_or(NONE, |n| u32::try_from(n).expect("u16 bound"));
    let push_strs = |s: &mut StringsWriter, pool: &mut Vec<u32>, v: &Value| -> (u32, u32) {
        let start = pool.len() as u32;
        if let Some(arr) = v.as_array() {
            for item in arr.iter().filter_map(Value::as_str) {
                pool.push(s.id(item));
            }
        }
        (start, pool.len() as u32 - start)
    };
    let push_route = |s: &mut StringsWriter, routes: &mut Vec<u32>, v: &Value| -> u32 {
        let Some(obj) = v.as_object() else { return NONE };
        let idx = (routes.len() / 8) as u32;
        routes.extend([
            s.id(obj["jurisdiction"].as_str().expect("route jurisdiction")),
            s.id(obj["database"].as_str().expect("route database")),
            obj.get("series").and_then(Value::as_str).map_or(NONE, |x| s.id(x)),
            obj.get("year").and_then(Value::as_str).map_or(NONE, |x| s.id(x)),
            obj.get("as_enacted_from").and_then(Value::as_str).map_or(NONE, |x| s.id(x)),
            obj.get("historical_before").and_then(Value::as_str).map_or(NONE, |x| s.id(x)),
            obj.get("numbered_supplement").and_then(Value::as_str).map_or(NONE, |x| s.id(x)),
            obj.get("schedules").and_then(Value::as_str).map_or(NONE, |x| s.id(x)),
        ]);
        idx
    };

    // Jurisdictions sorted by id so lookup is O(log N).
    let mut jurisdictions = index["jurisdictions"].as_array().expect("jurisdictions").clone();
    jurisdictions.sort_by_key(|row| string(&row["id"]).to_owned());
    let mut jurisdiction_rows = Vec::with_capacity(jurisdictions.len() * 4);
    for j in &jurisdictions {
        jurisdiction_rows.extend([
            strings.id(string(&j["id"])),
            strings.id(string(&j["name"]["en"])),
            opt_str(&mut strings, &j["name"]["fr"]),
            opt_str(&mut strings, &j["parent"]),
        ]);
    }

    let courts = index["courts"].as_array().expect("courts");
    let nonword = legal_grammar::compile_rust_table_entry("court.parenthetical.nonword")
        .expect("court parenthetical normalization");
    let paren_fold = |surface: &str| nonword.replace_all(surface, "").to_lowercase();

    let mut court_rows = Vec::with_capacity(courts.len() * 22);
    let mut court_by_id: BTreeMap<String, u32> = BTreeMap::new();
    let mut court_by_surface: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let mut court_by_parenthetical: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let mut canlii_names: BTreeMap<String, Vec<(u32, u32, u32)>> = BTreeMap::new();

    for (pos, c) in courts.iter().enumerate() {
        let pos_u32 = pos as u32;
        let id = string(&c["id"]);
        court_by_id.insert(id.to_owned(), pos_u32);
        let level = match string(&c["level"]) {
            "apex" => 0,
            "appellate" => 1,
            "superior_trial" => 2,
            "inferior_trial" => 3,
            "tribunal" => 4,
            other => panic!("unknown court level {other}"),
        };
        let (neutral_start, neutral_len) = push_strs(&mut strings, &mut str_pool, &c["neutral"]);
        let (aliases_start, aliases_len) = push_strs(&mut strings, &mut str_pool, &c["aliases"]);
        let canlii = push_route(&mut strings, &mut canlii_routes, &c["canlii"]);
        let canlii_fr = push_route(&mut strings, &mut canlii_routes, &c["canlii_fr"]);
        let canlii_french = u32::from(c.get("canlii_french").and_then(Value::as_bool).unwrap_or(false));
        let (codes_start, codes_len) = push_strs(&mut strings, &mut str_pool, &c["canlii_codes"]);
        let (codes_fr_start, codes_fr_len) = push_strs(&mut strings, &mut str_pool, &c["canlii_codes_fr"]);

        court_rows.extend([
            strings.id(id),
            strings.id(string(&c["name"]["en"])),
            opt_str(&mut strings, &c["name"]["fr"]),
            strings.id(string(&c["jurisdiction"])),
            level,
            neutral_start, neutral_len,
            aliases_start, aliases_len,
            opt_str(&mut strings, &c["citation_string"]),
            canlii,
            canlii_fr,
            canlii_french,
            codes_start, codes_len,
            codes_fr_start, codes_fr_len,
            opt_str(&mut strings, &c["canlii_id_code"]),
            opt_str(&mut strings, &c["caselaw"]),
            opt_u16(&c["start"]),
            opt_u16(&c["end"]),
            opt_str(&mut strings, &c["parent"]),
        ]);

        if let Some(cs) = c["citation_string"].as_str() {
            court_by_parenthetical.entry(paren_fold(cs)).or_default().push(pos_u32);
        }
        for s in c["neutral"].as_array().into_iter().flatten().chain(c["aliases"].as_array().into_iter().flatten()).filter_map(Value::as_str) {
            let entry = court_by_surface.entry(legal_text::fold(s)).or_default();
            if !entry.contains(&pos_u32) { entry.push(pos_u32); }
        }
        let mut push_canlii = |name: &str, kind: u32, detail: u32| {
            canlii_names.entry(legal_text::fold(name)).or_default().push((pos_u32, kind, detail));
        };
        for (french, route) in [(false, &c["canlii"]), (true, &c["canlii_fr"])] {
            if let Some(db) = route.get("database").and_then(Value::as_str) {
                push_canlii(db, u32::from(french), 0);
                if let Some((prefix, _)) = db.split_once('-') {
                    push_canlii(prefix, 2 + u32::from(french), 0);
                }
            }
        }
        for (at, code) in c["neutral"].as_array().into_iter().flatten().filter_map(Value::as_str).enumerate() {
            push_canlii(code, 4, at as u32);
        }
        for (french, codes) in [(false, &c["canlii_codes"]), (true, &c["canlii_codes_fr"])] {
            for (at, code) in codes.as_array().into_iter().flatten().filter_map(Value::as_str).enumerate() {
                push_canlii(code, 5 + u32::from(french), at as u32);
            }
        }
    }

    let reporters = index["reporters"].as_array().expect("reporters");
    let mut reporter_rows = Vec::with_capacity(reporters.len() * 15);
    let mut reporter_by_surface: BTreeMap<String, Vec<(u32, String)>> = BTreeMap::new();
    let mut reporter_verified = Vec::with_capacity(reporters.len());

    for (pos, r) in reporters.iter().enumerate() {
        let pos_u32 = pos as u32;
        let verified = r.get("verified").and_then(Value::as_bool).unwrap_or(true);
        reporter_verified.push(verified);
        let kind = match string(&r["kind"]) {
            "official" => 0,
            "general" => 1,
            "specialty" => 2,
            "database" => 3,
            "digest" => 4,
            other => panic!("unknown reporter kind {other}"),
        };
        let (courts_start, courts_len) = push_strs(&mut strings, &mut str_pool, &r["courts"]);
        let ed_start = (editions_rows.len() / 5) as u32;
        let ed_arr = r["editions"].as_array().expect("reporter editions");
        for ed in ed_arr {
            let num_start = (numberings_rows.len() / 6) as u32;
            let num_arr = ed["numbering"].as_array();
            if let Some(nums) = num_arr {
                for n in nums {
                    numberings_rows.extend([
                        opt_u16(&n["start"]),
                        opt_u16(&n["end"]),
                        u32::from(n["year_volume"].as_bool().expect("numbering year_volume")),
                        opt_u16(&n["short_year_century"]),
                        opt_str(&mut strings, &n["edition"]),
                        strings.id(string(&n["evidence"])),
                    ]);
                }
            }
            let num_len = (numberings_rows.len() / 6) as u32 - num_start;
            editions_rows.extend([
                strings.id(string(&ed["abbreviation"])),
                opt_u16(&ed["start"]),
                opt_u16(&ed["end"]),
                num_start,
                num_len,
            ]);
        }
        let ed_len = (editions_rows.len() / 5) as u32 - ed_start;

        let mut variations: Vec<(&String, &str)> = r["variations"].as_object().into_iter().flatten()
            .filter_map(|(k, v)| Some((k, v.as_str()?)))
            .collect();
        variations.sort();
        let vars_start = (kv_pool.len() / 2) as u32;
        for &(surface, canonical) in &variations {
            kv_pool.extend([strings.id(surface), strings.id(canonical)]);
        }
        let vars_len = (kv_pool.len() / 2) as u32 - vars_start;

        reporter_rows.extend([
            strings.id(string(&r["id"])),
            strings.id(string(&r["name"]["en"])),
            opt_str(&mut strings, &r["name"]["fr"]),
            kind,
            opt_str(&mut strings, &r["jurisdiction"]),
            courts_start, courts_len,
            opt_str(&mut strings, &r["default_court"]),
            ed_start, ed_len,
            vars_start, vars_len,
            u32::from(r.get("year_volume").and_then(Value::as_bool).unwrap_or(false)),
            strings.id(string(&r["source"])),
            u32::from(verified),
        ]);

        for ed in ed_arr {
            let abbr = string(&ed["abbreviation"]);
            let found = reporter_by_surface.entry(legal_text::fold(abbr)).or_default();
            if !found.iter().any(|(at, _)| *at == pos_u32) {
                found.push((pos_u32, abbr.to_owned()));
            }
        }
        for (surface, canonical) in variations {
            let found = reporter_by_surface.entry(legal_text::fold(surface)).or_default();
            if !found.iter().any(|(at, _)| *at == pos_u32) {
                found.push((pos_u32, canonical.to_owned()));
            }
        }
    }
    for found in reporter_by_surface.values_mut() {
        found.sort_by_key(|&(at, _)| !reporter_verified[at as usize]);
    }

    let series_arr = index["series"].as_array().expect("series");
    let mut series_rows = Vec::with_capacity(series_arr.len() * 10);
    let mut series_by_surface: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for (pos, s) in series_arr.iter().enumerate() {
        let pos_u32 = pos as u32;
        let kind = match string(&s["kind"]) {
            "revised_statutes" => 0,
            "annual_statutes" => 1,
            "regulations" => 2,
            "code" => 3,
            "dockets" => 4,
            "filings" => 5,
            "treaties" => 6,
            other => panic!("unknown series kind {other}"),
        };
        let (vars_start, vars_len) = push_strs(&mut strings, &mut str_pool, &s["variations"]);
        let canlii = push_route(&mut strings, &mut canlii_routes, &s["canlii"]);
        let abbr = string(&s["abbreviation"]);
        series_rows.extend([
            strings.id(string(&s["id"])),
            strings.id(string(&s["name"]["en"])),
            opt_str(&mut strings, &s["name"]["fr"]),
            kind,
            strings.id(string(&s["jurisdiction"])),
            strings.id(abbr),
            vars_start, vars_len,
            opt_str(&mut strings, &s["language"]),
            canlii,
        ]);
        for surface in std::iter::once(abbr).chain(s["variations"].as_array().into_iter().flatten().filter_map(Value::as_str)) {
            let entry = series_by_surface.entry(legal_text::fold(surface)).or_default();
            if !entry.contains(&pos_u32) { entry.push(pos_u32); }
        }
    }

    let journals_arr = index["journals"].as_array().expect("journals");
    let mut journal_rows = Vec::with_capacity(journals_arr.len() * 12);
    let mut journal_by_surface: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let mut journal_verified = Vec::with_capacity(journals_arr.len());
    for (pos, j) in journals_arr.iter().enumerate() {
        let pos_u32 = pos as u32;
        let verified = j.get("verified").and_then(Value::as_bool).unwrap_or(true);
        journal_verified.push(verified);
        let (vars_start, vars_len) = push_strs(&mut strings, &mut str_pool, &j["variations"]);
        let anchors_start = (volume_years_rows.len() / 3) as u32;
        if let Some(anchors) = j["anchors"].as_array() {
            for a in anchors {
                volume_years_rows.extend([
                    u32::try_from(a["volume"].as_u64().expect("anchor volume")).expect("u32 volume"),
                    opt_u16(&a["year"]),
                    opt_u16(&a["last_year"]),
                ]);
            }
        }
        let anchors_len = (volume_years_rows.len() / 3) as u32 - anchors_start;
        let abbr = string(&j["abbreviation"]);
        journal_rows.extend([
            strings.id(string(&j["id"])),
            opt_str(&mut strings, &j["name"]),
            strings.id(abbr),
            vars_start, vars_len,
            opt_str(&mut strings, &j["jurisdiction"]),
            strings.id(string(&j["source"])),
            u32::from(verified),
            opt_u16(&j["start"]),
            opt_u16(&j["end"]),
            anchors_start, anchors_len,
        ]);
        for surface in std::iter::once(abbr).chain(j["variations"].as_array().into_iter().flatten().filter_map(Value::as_str)) {
            let entry = journal_by_surface.entry(legal_text::fold(surface)).or_default();
            if !entry.contains(&pos_u32) { entry.push(pos_u32); }
        }
    }
    for entries in journal_by_surface.values_mut() {
        entries.sort_by_key(|&at| !journal_verified[at as usize]);
    }

    let canlii_index = read("registry/canlii-index.json");
    let mut const_docs: Vec<(&String, &str)> = canlii_index["constitutionalDocuments"]
        .as_object().expect("constitutionalDocuments").iter()
        .map(|(k, v)| (k, v.as_str().expect("constitutional id")))
        .collect();
    const_docs.sort_by_key(|(k, _)| *k);
    let mut const_rows = Vec::with_capacity(const_docs.len() * 2);
    for (doc, id) in const_docs {
        const_rows.extend([strings.id(doc), strings.id(id)]);
    }

    let mut idx_pool = Vec::new();
    fn pack_idx_map(strings: &mut StringsWriter, idx_pool: &mut Vec<u32>, map: BTreeMap<String, Vec<u32>>) -> Vec<u32> {
        let mut out_rows = Vec::with_capacity(map.len() * 3);
        for (key, list) in map {
            let start = idx_pool.len() as u32;
            idx_pool.extend_from_slice(&list);
            out_rows.extend([strings.id(&key), start, list.len() as u32]);
        }
        out_rows
    }
    let court_by_id_rows: Vec<u32> = court_by_id.into_iter().flat_map(|(k, idx)| [strings.id(&k), idx]).collect();
    let court_by_surface_rows = pack_idx_map(&mut strings, &mut idx_pool, court_by_surface);
    let court_by_paren_rows = pack_idx_map(&mut strings, &mut idx_pool, court_by_parenthetical);

    let mut canlii_pool = Vec::new();
    let mut canlii_names_rows = Vec::with_capacity(canlii_names.len() * 3);
    for (key, list) in canlii_names {
        let start = (canlii_pool.len() / 3) as u32;
        for (c, kind, detail) in &list {
            canlii_pool.extend([*c, *kind, *detail]);
        }
        canlii_names_rows.extend([strings.id(&key), start, list.len() as u32]);
    }

    let mut reporter_pool = Vec::new();
    let mut reporter_by_surface_rows = Vec::with_capacity(reporter_by_surface.len() * 3);
    for (key, list) in reporter_by_surface {
        let start = (reporter_pool.len() / 2) as u32;
        for (r_idx, canonical) in &list {
            reporter_pool.extend([*r_idx, strings.id(canonical)]);
        }
        reporter_by_surface_rows.extend([strings.id(&key), start, list.len() as u32]);
    }

    let series_by_surface_rows = pack_idx_map(&mut strings, &mut idx_pool, series_by_surface);
    let journal_by_surface_rows = pack_idx_map(&mut strings, &mut idx_pool, journal_by_surface);

    let [offsets, arena] = strings.sections();
    fs::write(
        out.join("registry-index.bin"),
        blob(&[
            offsets,
            arena,
            rows(&jurisdiction_rows, 4),
            rows(&court_rows, 22),
            rows(&reporter_rows, 15),
            rows(&editions_rows, 5),
            rows(&numberings_rows, 6),
            rows(&series_rows, 10),
            rows(&journal_rows, 12),
            rows(&volume_years_rows, 3),
            rows(&canlii_routes, 8),
            rows(&const_rows, 2),
            words(str_pool),
            rows(&kv_pool, 2),
            rows(&court_by_id_rows, 2),
            rows(&court_by_surface_rows, 3),
            rows(&court_by_paren_rows, 3),
            rows(&canlii_names_rows, 3),
            rows(&canlii_pool, 3),
            rows(&reporter_by_surface_rows, 3),
            rows(&reporter_pool, 2),
            rows(&series_by_surface_rows, 3),
            rows(&journal_by_surface_rows, 3),
            words(idx_pool),
        ]),
    )
    .expect("compiled registry index");
}

pub fn compile(out: &Path) {
    let mut named = Vec::new();
    let states = read("registry/upstream/courts-db/states.json");
    let mut codes: BTreeMap<String, String> = states.as_object().unwrap().iter()
        .filter(|(code, _)| code.len() == 2).map(|(code, name)| (string(name).to_lowercase(), code.to_lowercase())).collect();
    codes.insert("washington d.c.".into(), "dc".into());
    codes.insert("district of columbia".into(), "dc".into());
    let mut jurisdictions = read("registry/jurisdictions.json");
    jurisdictions.as_array_mut().unwrap().retain(|row| enabled(string(&row["id"])));
    let mut index = json!({"jurisdictions": jurisdictions});
    let mut source = json!({"jurisdictions": jurisdictions, "states": states,
        "regexes": read("registry/upstream/reporters-db/regexes.json")});
    let mut source_positions = json!({});
    for (table, file) in [("courts", "courts"), ("reporters", "reporters"), ("series", "laws"), ("journals", "journals")] {
        let authored = read(&format!("registry/{file}.json"));
        let authored = authored.as_array().unwrap();
        let mut rows: Vec<Value> = authored.iter().map(|row| authored_index(table, row)).collect();
        let mut taken: BTreeSet<String> = rows.iter().map(|row| string(&row["id"]).to_owned()).collect();
        let authored_ids = taken.clone();
        if table == "courts" {
            let upstream = read("registry/upstream/courts-db/courts.json");
            let mut upstream = upstream.as_array().unwrap().clone();
            upstream.sort_by_key(|row| string(&row["id"]).to_owned());
            let mut all = authored.clone();
            for court in authored { authored_named(table, court, &mut named); }
            for court in &mut all { court["hierarchy"] = json!(court_hierarchy(court)); }
            for court in upstream {
                let id = string(&court["id"]);
                assert!(taken.insert(id.into()), "duplicate court {id}");
                let hierarchy = court_hierarchy(&court);
                let location = string(&court["location"]).to_lowercase();
                let region = match string(&court["system"]) {
                    "federal" => "us".into(),
                    "international" => if location == "england" { "uk-ew".into() } else { "int".into() },
                    _ => codes.get(&location).map_or_else(|| "us".into(), |code| format!("us-{code}")),
                };
                let mut row = json!({"id": id, "name": {"en": court["name"]}, "jurisdiction": region, "level": hierarchy});
                let mut aliases = Vec::new();
                for field in ["citation_string", "name_abbreviation"] {
                    let alias = string(&court[field]);
                    if !alias.is_empty() && alias != string(&court["name"]) && !aliases.contains(&alias) { aliases.push(alias); }
                }
                row["aliases"] = json!(aliases);
                if !string(&court["citation_string"]).is_empty() { row["citation_string"] = court["citation_string"].clone(); }
                let dates = court["dates"].as_array();
                let bounds = |name: &str| -> Option<Vec<u16>> { dates.filter(|dates| !dates.is_empty())?.iter().map(|date| year(&date[name])).collect() };
                let start = bounds("start").and_then(|values| values.into_iter().min());
                let end = bounds("end").and_then(|values| values.into_iter().max());
                if !start.zip(end).is_some_and(|(start, end)| start > end) {
                    if let Some(start) = start { row["start"] = json!(start); }
                    if let Some(end) = end { row["end"] = json!(end); }
                }
                if !string(&court["parent"]).is_empty() { row["parent"] = court["parent"].clone(); }
                rows.push(row);
                let mut court = court;
                court["region"] = json!(region);
                court["hierarchy"] = json!(hierarchy);
                all.push(court);
            }
            all.retain(|court| enabled(row_jurisdiction(court)));
            source[file] = json!(all);
        } else {
            let upstream = read(&format!("registry/upstream/reporters-db/{file}.json"));
            // Edition years reporters-db gets wrong, each with the page that states it, by its key and edition.
            let corrected = read("registry/edition-years.json");
            let mut all = Map::new();
            if table != "series" { for row in authored { authored_named(table, row, &mut named); } }
            for row in authored {
                let key = string(&row["abbreviation"]);
                all.entry(key).or_insert_with(|| json!([])).as_array_mut().unwrap().push(row.clone());
            }
            for (key, entries) in upstream.as_object().unwrap() {
                let replacement = authored.iter().find(|row| row.get("upstream_key").and_then(Value::as_str) == Some(key));
                for original in entries.as_array().unwrap() {
                    let mut original = original.clone();
                    if let Some(replacement) = replacement {
                        // Preserve the original record even when corrected authored data wins matching.
                        original["citation_id"] = replacement["citation_id"].clone();
                    } else if table == "reporters" {
                        let place = region(&original["mlz_jurisdiction"]);
                        let mut base = slug(key);
                        if authored_ids.contains(&base) { base = format!("{base}-{}", place.split('-').next().unwrap()); }
                        let id = unique(&base, &mut taken, "");
                        let kind = if key == "U.S." { "official" } else { match string(&original["cite_type"]) {
                            "state" | "neutral" | "scotus_early" => "official", "federal" | "state_regional" => "general",
                            "specialty_west" | "specialty_lexis" => "database", _ => "specialty",
                        }};
                        let mut editions: Vec<Value> = original["editions"].as_object().unwrap().iter().map(|(abbreviation, dates)| {
                            let mut edition = json!({"abbreviation": abbreviation});
                            for bound in ["start", "end"] {
                                let value = corrected[key][abbreviation][bound]["year"].as_u64().and_then(|year| u16::try_from(year).ok()).or_else(|| year(&dates[bound]));
                                if let Some(value) = value { edition[bound] = json!(value); }
                            }
                            edition
                        }).collect();
                        editions.sort_by_key(|edition| (edition["start"].as_u64().unwrap_or(0), string(&edition["abbreviation"]).to_owned()));
                        let mut row = json!({"id": id, "name": {"en": original["name"]}, "kind": kind,
                            "jurisdiction": place, "editions": editions, "year_volume": false, "source": "reporters-db"});
                        if original["variations"].is_object() { row["variations"] = original["variations"].clone(); }
                        let cite_type = string(&original["cite_type"]).to_lowercase();
                        if cite_type.contains("scotus") || (cite_type == "federal" && string(&original["name"]).to_lowercase().contains("supreme")) {
                            row["default_court"] = json!("scotus");
                        }
                        original["citation_id"] = json!(id);
                        original["kind"] = json!(kind);
                        original["region"] = json!(place);
                        rows.push(row);
                    } else {
                        let kind = match string(&original["cite_type"]) {
                            "leg_statute" => Some("code"), "leg_session" | "leg_act" => Some("annual_statutes"),
                            "admin_compilation" | "admin_register" | "municipal" => Some("regulations"),
                            "admin_docket" => Some("dockets"), "admin_filing" => Some("filings"),
                            _ if table == "journals" => None,
                            // A law the registry cannot hold would still be read by its named row, with no series behind it.
                            other => panic!("reporters-db law {key} has cite_type {other:?}, which no series kind holds"),
                        };
                        if table == "journals" || kind.is_some() {
                            let id = unique(&slug(key), &mut taken, "us");
                            let mut row = json!({"id": id, "name": original["name"], "abbreviation": key});
                            let variations: BTreeSet<_> = original["variations"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                            row["variations"] = json!(variations);
                            if table == "journals" { row["source"] = json!("reporters-db"); }
                            else {
                                row["name"] = json!({"en": original["name"]});
                                row["kind"] = json!(kind.unwrap());
                                let place = string(&original["jurisdiction"]).to_lowercase();
                                row["jurisdiction"] = json!(codes.get(&place).map_or_else(|| "us".into(), |code| format!("us-{code}")));
                            }
                            original["citation_id"] = json!(id);
                            rows.push(row);
                        }
                    }
                    if table != "series" { upstream_named(table, key, &original, &mut named); }
                    all.entry(key).or_insert_with(|| json!([])).as_array_mut().unwrap().push(original);
                }
            }
            // An upstream (reporters-db) record is US unless its own region says otherwise.
            for entries in all.values_mut() {
                entries.as_array_mut().unwrap().retain(|row| enabled(match row_jurisdiction(row) {
                    "" if row.get("cite_type").is_some() => "us",
                    jurisdiction => jurisdiction,
                }));
            }
            all.retain(|_, entries| !entries.as_array().unwrap().is_empty());
            source[file] = Value::Object(all);
        }
        let fields: &[&str] = match table {
            "courts" => &["id", "name", "jurisdiction", "level", "neutral", "aliases", "citation_string", "canlii", "canlii_fr", "canlii_french", "canlii_codes", "canlii_codes_fr", "canlii_id_code", "caselaw", "start", "end", "parent"],
            "reporters" => &["id", "name", "kind", "jurisdiction", "courts", "default_court", "editions", "variations", "year_volume", "source", "verified"],
            "series" => &["id", "name", "kind", "jurisdiction", "abbreviation", "variations", "language", "canlii"],
            "journals" => &["id", "name", "abbreviation", "variations", "jurisdiction", "source", "verified", "start", "end", "anchors"],
            _ => unreachable!(),
        };
        rows.retain(|row| enabled(row_jurisdiction(row)));
        if table == "journals" { journal_years(&mut rows); }
        for row in &mut rows { row.as_object_mut().unwrap().retain(|key, _| fields.contains(&key.as_str())); }
        index[table] = json!(rows);
    }
    compile_registry_index(out, &index);
    compile_named(out, named);
    let extractors = std::env::var_os("CARGO_FEATURE_US").is_some().then(|| us_extractors(&template_variables()));
    if let Some(extractors) = &extractors { compile_us_extractors(out, extractors); }
    compile_grammar_literals(out, extractors.as_ref());
    if std::env::var_os("CARGO_FEATURE_REGISTRY_SOURCE").is_some() {
        for table in ["reporters", "laws", "journals"] {
            let mut positions = Map::new();
            for (key, rows) in source[table].as_object_mut().unwrap() {
                for (position, row) in rows.as_array_mut().unwrap().iter_mut().enumerate() {
                    if let Some(id) = row.as_object_mut().unwrap().remove("citation_id") {
                        positions.entry(string(&id)).or_insert_with(|| json!([key, position]));
                    }
                }
            }
            source_positions[table] = Value::Object(positions);
        }
        super::compress(out.join("registry-source.json.gz"), &json!({"tables": source, "positions": source_positions}));
    }
}
