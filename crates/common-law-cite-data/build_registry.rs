//! Compile the source registry into the small records used by citation matching.
//! Source fields and keys remain intact in the separately embedded registry API.
use super::{push_span, push_strs, str_array, write_blob};
use legal_grammar::table::StringsWriter;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::{fs, path::Path};
use unicode_normalization::UnicodeNormalization;

fn read(path: &str) -> Value {
    let path = format!("../common-law-cite/{path}");
    println!("cargo:rerun-if-changed={path}");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
fn string(value: &Value) -> &str { value.as_str().unwrap_or("") }
fn strings(value: &Value) -> Vec<String> { str_array(value).map(str::to_owned).collect() }
fn year(value: &Value) -> Option<u16> { string(value).get(..4)?.parse().ok() }
fn slug(value: &str) -> String {
    let (mut result, mut sep) = (String::new(), false);
    for c in value.nfkd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)) {
        if matches!(c, '.' | '\'' | '’') { continue; }
        if c.is_ascii_alphanumeric() {
            if sep && !result.is_empty() { result.push('-'); }
            result.push(c.to_ascii_lowercase());
            sep = false;
        } else { sep = true; }
    }
    if result.is_empty() { "x".into() } else { result }
}
fn unique(base: &str, taken: &mut BTreeSet<String>, suffix: &str) -> String {
    if taken.insert(base.into()) { return base.into(); }
    let base = if suffix.is_empty() { base.into() } else { format!("{base}-{suffix}") };
    if taken.insert(base.clone()) { return base; }
    (2..).map(|n| format!("{base}-{n}")).find(|id| taken.insert(id.clone())).unwrap()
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
    match (string(&court["id"]), string(&court["level"]), string(&court["type"])) {
        ("scotus", _, _) | (_, "colr", _) => "apex",
        (_, "iac", _) | (_, _, "appellate") => "appellate",
        (_, l, _) if l.starts_with("gjc") => "superior_trial",
        (_, _, k) if k.starts_with("trial") => "superior_trial",
        (_, "ljc", _) | (_, _, "bankruptcy") => "inferior_trial",
        _ => "tribunal",
    }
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
        let mut eds: Vec<Value> = row["editions"].as_object().unwrap().iter().map(|(key, ed)| {
            let mut ed = ed.clone();
            ed["abbreviation"] = json!(key);
            for b in ["start", "end"] {
                if let Some(v) = year(&ed[b]) { ed[b] = json!(v) } else { ed.as_object_mut().unwrap().remove(b); }
            }
            ed
        }).collect();
        let order = row["edition_order"].as_array().unwrap();
        eds.sort_by_key(|ed| order.iter().position(|k| k == &ed["abbreviation"]).unwrap());
        result["editions"] = Value::Array(eds);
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

const NONE: u32 = u32::MAX;

fn us_state_region(codes: &BTreeMap<String, String>, place: &str) -> String {
    codes.get(&place.to_lowercase()).map_or_else(|| "us".into(), |code| format!("us-{code}"))
}

fn push_opt_bound(row: &mut Value, bound: &str, value: Option<u16>) {
    if let Some(value) = value { row[bound] = json!(value); }
}
fn set_opt_obj(row: &mut Value, field: &str, value: &Value) {
    if !string(value).is_empty() { row[field] = value.clone(); }
}
fn enum_code(val: &Value, names: &[&str], label: &str) -> u32 {
    let s = string(val);
    names.iter().position(|&n| n == s).unwrap_or_else(|| panic!("unknown {label} {s}")) as u32
}
fn opt_u16(v: &Value) -> u32 { v.as_u64().map_or(NONE, |n| u32::try_from(n).expect("u16 bound")) }
fn push_unique_surface(map: &mut BTreeMap<String, Vec<u32>>, surface: &str, pos: u32) {
    let entry = map.entry(legal_text::fold(surface)).or_default();
    if !entry.contains(&pos) { entry.push(pos); }
}
fn pack_map_runs<V, const W: usize>(
    strings: &mut StringsWriter, pool: &mut Vec<u32>, map: BTreeMap<String, Vec<V>>,
    mut push: impl FnMut(&mut StringsWriter, &mut Vec<u32>, V),
) -> Vec<u32> {
    let mut out = Vec::with_capacity(map.len() * 3);
    for (key, list) in map {
        let [start, len] = push_span::<W>(pool, |p| for item in list { push(strings, p, item) });
        out.extend([strings.id(&key), start, len]);
    }
    out
}

/// Compiles `registry-index.bin` with entity tables and folded lookup indexes.
fn push_surfaces(map: &mut BTreeMap<String, Vec<u32>>, abbr: &str, vars: &Value, id: u32) {
    for sf in std::iter::once(abbr).chain(str_array(vars)) { push_unique_surface(map, sf, id); }
}

fn compile_registry_index(out: &Path, index: &Value) {
    use legal_grammar::table::{rows, words};
    let mut strings = StringsWriter::default();
    let (mut str_pool, mut kv_pool, mut canlii_routes, mut editions_rows, mut numberings_rows, mut volume_years_rows) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let s = |sw: &mut StringsWriter, v: &Value| sw.id(string(v));
    let opt = |sw: &mut StringsWriter, v: &Value| v.as_str().map_or(NONE, |t| sw.id(t));
    let flag = |v: &Value, d: bool| u32::from(v.as_bool().unwrap_or(d));
    let route = |sw: &mut StringsWriter, routes: &mut Vec<u32>, v: &Value| -> u32 {
        let Some(obj) = v.as_object() else { return NONE };
        let idx = (routes.len() / 8) as u32;
        routes.extend([s(sw, &obj["jurisdiction"]), s(sw, &obj["database"])]);
        for key in ["series", "year", "as_enacted_from", "historical_before", "numbered_supplement", "schedules"] {
            routes.push(obj.get(key).map_or(NONE, |x| opt(sw, x)));
        }
        idx
    };
    let mut jurisdictions = index["jurisdictions"].as_array().expect("jurisdictions").clone();
    jurisdictions.sort_by_key(|row| string(&row["id"]).to_owned());
    let jurisdiction_rows: Vec<u32> = jurisdictions.iter().flat_map(|j| [
        s(&mut strings, &j["id"]), s(&mut strings, &j["name"]["en"]),
        opt(&mut strings, &j["name"]["fr"]), opt(&mut strings, &j["parent"]),
    ]).collect();
    let courts = index["courts"].as_array().expect("courts");
    let nonword = legal_grammar::compile_rust_table_entry("court.parenthetical.nonword").expect("court parenthetical normalization");
    let mut court_rows = Vec::with_capacity(courts.len() * 22);
    let (mut court_by_id, mut court_by_surface, mut court_by_paren, mut canlii_names) =
        (BTreeMap::new(), BTreeMap::new(), BTreeMap::<String, Vec<u32>>::new(), BTreeMap::<String, Vec<(u32, u32, u32)>>::new());
    for (pos, c) in courts.iter().enumerate() {
        let (pos_u32, id) = (pos as u32, string(&c["id"]));
        court_by_id.insert(id.to_owned(), pos_u32);
        let level = enum_code(&c["level"], &["apex", "appellate", "superior_trial", "inferior_trial", "tribunal"], "court level");
        let mut ps = |k: &str| push_strs(&mut strings, &mut str_pool, &c[k]);
        let ([ns, nl], [als, all]) = (ps("neutral"), ps("aliases"));
        let ([cs, cl], [cfs, cfl]) = (ps("canlii_codes"), ps("canlii_codes_fr"));
        let (canlii, canlii_fr) =
            (route(&mut strings, &mut canlii_routes, &c["canlii"]), route(&mut strings, &mut canlii_routes, &c["canlii_fr"]));
        court_rows.extend([
            strings.id(id), s(&mut strings, &c["name"]["en"]), opt(&mut strings, &c["name"]["fr"]),
            s(&mut strings, &c["jurisdiction"]), level, ns, nl, als, all, opt(&mut strings, &c["citation_string"]),
            canlii, canlii_fr, flag(&c["canlii_french"], false), cs, cl, cfs, cfl,
            opt(&mut strings, &c["canlii_id_code"]), opt(&mut strings, &c["caselaw"]),
            opt_u16(&c["start"]), opt_u16(&c["end"]), opt(&mut strings, &c["parent"])]);
        if let Some(cs) = c["citation_string"].as_str() {
            court_by_paren.entry(nonword.replace_all(cs, "").to_lowercase()).or_default().push(pos_u32);
        }
        for sf in str_array(&c["neutral"]).chain(str_array(&c["aliases"])) {
            push_unique_surface(&mut court_by_surface, sf, pos_u32);
        }
        let mut push_canlii = |name: &str, kind: u32, detail: u32| {
            canlii_names.entry(legal_text::fold(name)).or_default().push((pos_u32, kind, detail));
        };
        for (fr, rt) in [(0u32, &c["canlii"]), (1, &c["canlii_fr"])] {
            if let Some(db) = rt.get("database").and_then(Value::as_str) {
                push_canlii(db, fr, 0);
                if let Some((prefix, _)) = db.split_once('-') { push_canlii(prefix, 2 + fr, 0); }
            }
        }
        for (at, code) in str_array(&c["neutral"]).enumerate() { push_canlii(code, 4, at as u32); }
        for (fr, codes) in [(0u32, &c["canlii_codes"]), (1, &c["canlii_codes_fr"])] {
            for (at, code) in str_array(codes).enumerate() { push_canlii(code, 5 + fr, at as u32); }
        }
    }
    let reporters = index["reporters"].as_array().expect("reporters");
    let (mut reporter_rows, mut reporter_by_surface, mut reporter_verified) =
        (Vec::with_capacity(reporters.len() * 16), BTreeMap::<String, Vec<(u32, String)>>::new(), Vec::with_capacity(reporters.len()));
    for (pos, r) in reporters.iter().enumerate() {
        let (pos_u32, verified) = (pos as u32, r.get("verified").and_then(Value::as_bool).unwrap_or(true));
        reporter_verified.push(verified);
        let kind = enum_code(&r["kind"], &["official", "general", "specialty", "database", "digest"], "reporter kind");
        let [courts_start, courts_len] = push_strs(&mut strings, &mut str_pool, &r["courts"]);
        let ed_arr = r["editions"].as_array().expect("reporter editions");
        let [ed_start, ed_len] = push_span::<5>(&mut editions_rows, |ed_rows| {
            for ed in ed_arr {
                let [num_start, num_len] = push_span::<6>(&mut numberings_rows, |nr| {
                    for n in ed["numbering"].as_array().into_iter().flatten() {
                        nr.extend([
                            opt_u16(&n["start"]), opt_u16(&n["end"]),
                            u32::from(n["year_volume"].as_bool().expect("numbering year_volume")),
                            opt_u16(&n["short_year_century"]), opt(&mut strings, &n["edition"]), s(&mut strings, &n["evidence"]),
                        ]);
                    }});
                ed_rows.extend([
                    s(&mut strings, &ed["abbreviation"]), opt_u16(&ed["start"]), opt_u16(&ed["end"]), num_start, num_len]);
            }});
        let mut variations: Vec<(&String, &str)> = r["variations"].as_object().into_iter().flatten()
            .filter_map(|(k, v)| Some((k, v.as_str()?))).collect();
        variations.sort();
        let [vs, vl] = push_span::<2>(&mut kv_pool, |p| {
            for &(sf, can) in &variations { p.extend([strings.id(sf), strings.id(can)]); }
        });
        reporter_rows.extend([
            s(&mut strings, &r["id"]), s(&mut strings, &r["name"]["en"]), opt(&mut strings, &r["name"]["fr"]),
            kind, opt(&mut strings, &r["jurisdiction"]), courts_start, courts_len, opt(&mut strings, &r["default_court"]),
            ed_start, ed_len, vs, vl, flag(&r["year_volume"], false), s(&mut strings, &r["source"]),
            u32::from(verified), flag(&r["reprint"], false)]);
        for (sf, can) in ed_arr.iter().map(|ed| { let a = string(&ed["abbreviation"]); (a, a) })
            .chain(variations.into_iter().map(|(k, v)| (k.as_str(), v)))
        {
            let found = reporter_by_surface.entry(legal_text::fold(sf)).or_default();
            if !found.iter().any(|(at, _)| *at == pos_u32) { found.push((pos_u32, can.to_owned())); }
        }
    }
    for found in reporter_by_surface.values_mut() { found.sort_by_key(|&(at, _)| !reporter_verified[at as usize]); }
    let series_arr = index["series"].as_array().expect("series");
    let (mut series_rows, mut series_by_surface) = (Vec::with_capacity(series_arr.len() * 10), BTreeMap::new());
    for (pos, sr) in series_arr.iter().enumerate() {
        let kind = enum_code(&sr["kind"],
            &["revised_statutes", "annual_statutes", "regulations", "code", "dockets", "filings", "treaties"], "series kind");
        let [vs, vl] = push_strs(&mut strings, &mut str_pool, &sr["variations"]);
        let (canlii, abbr) = (route(&mut strings, &mut canlii_routes, &sr["canlii"]), string(&sr["abbreviation"]));
        series_rows.extend([
            s(&mut strings, &sr["id"]), s(&mut strings, &sr["name"]["en"]), opt(&mut strings, &sr["name"]["fr"]),
            kind, s(&mut strings, &sr["jurisdiction"]), strings.id(abbr), vs, vl, opt(&mut strings, &sr["language"]), canlii,
        ]);
        push_surfaces(&mut series_by_surface, abbr, &sr["variations"], pos as u32);
    }
    let journals_arr = index["journals"].as_array().expect("journals");
    let (mut journal_rows, mut journal_by_surface, mut journal_verified) =
        (Vec::with_capacity(journals_arr.len() * 12), BTreeMap::new(), Vec::with_capacity(journals_arr.len()));
    for (pos, j) in journals_arr.iter().enumerate() {
        let verified = j.get("verified").and_then(Value::as_bool).unwrap_or(true);
        journal_verified.push(verified);
        let [vs, vl] = push_strs(&mut strings, &mut str_pool, &j["variations"]);
        let [anchors_start, anchors_len] = push_span::<3>(&mut volume_years_rows, |p| {
            for a in j["anchors"].as_array().into_iter().flatten() {
                p.extend([
                    u32::try_from(a["volume"].as_u64().expect("anchor volume")).expect("u32 volume"),
                    opt_u16(&a["year"]), opt_u16(&a["last_year"])]);
            }});
        let abbr = string(&j["abbreviation"]);
        journal_rows.extend([
            s(&mut strings, &j["id"]), opt(&mut strings, &j["name"]), strings.id(abbr), vs, vl,
            opt(&mut strings, &j["jurisdiction"]), s(&mut strings, &j["source"]), u32::from(verified),
            opt_u16(&j["start"]), opt_u16(&j["end"]), anchors_start, anchors_len]);
        push_surfaces(&mut journal_by_surface, abbr, &j["variations"], pos as u32);
    }
    for entries in journal_by_surface.values_mut() { entries.sort_by_key(|&at| !journal_verified[at as usize]); }
    let canlii_index = read("registry/canlii-index.json");
    let mut const_docs: Vec<(&String, &str)> = canlii_index["constitutionalDocuments"].as_object()
        .expect("constitutionalDocuments").iter().map(|(k, v)| (k, v.as_str().expect("constitutional id"))).collect();
    const_docs.sort_by_key(|(k, _)| *k);
    let const_rows: Vec<u32> = const_docs.into_iter().flat_map(|(doc, id)| [strings.id(doc), strings.id(id)]).collect();
    let (mut idx_pool, mut canlii_pool, mut reporter_pool) = (Vec::new(), Vec::new(), Vec::new());
    let push_u32 = |_: &mut StringsWriter, pool: &mut Vec<u32>, v: u32| pool.push(v);
    let court_by_id_rows: Vec<u32> = court_by_id.into_iter().flat_map(|(k, idx)| [strings.id(&k), idx]).collect();
    let rest = vec![
        rows(&jurisdiction_rows, 4), rows(&court_rows, 22), rows(&reporter_rows, 16),
        rows(&editions_rows, 5), rows(&numberings_rows, 6), rows(&series_rows, 10), rows(&journal_rows, 12),
        rows(&volume_years_rows, 3), rows(&canlii_routes, 8), rows(&const_rows, 2), words(str_pool), rows(&kv_pool, 2),
        rows(&court_by_id_rows, 2),
        rows(&pack_map_runs::<_, 1>(&mut strings, &mut idx_pool, court_by_surface, push_u32), 3),
        rows(&pack_map_runs::<_, 1>(&mut strings, &mut idx_pool, court_by_paren, push_u32), 3),
        rows(&pack_map_runs::<_, 3>(&mut strings, &mut canlii_pool, canlii_names, |_, p, (c, k, d)| p.extend([c, k, d])), 3),
        rows(&canlii_pool, 3),
        rows(&pack_map_runs::<_, 2>(&mut strings, &mut reporter_pool, reporter_by_surface,
            |sw, p, (r, c)| p.extend([r, sw.id(&c)])), 3),
        rows(&reporter_pool, 2),
        rows(&pack_map_runs::<_, 1>(&mut strings, &mut idx_pool, series_by_surface, push_u32), 3),
        rows(&pack_map_runs::<_, 1>(&mut strings, &mut idx_pool, journal_by_surface, push_u32), 3),
        words(idx_pool)];
    write_blob(out, "registry-index.bin", strings, rest);
}

pub fn compile(out: &Path) {
    let states = read("registry/upstream/courts-db/states.json");
    let mut codes: BTreeMap<String, String> = states.as_object().unwrap().iter()
        .filter(|(code, _)| code.len() == 2).map(|(code, name)| (string(name).to_lowercase(), code.to_lowercase())).collect();
    for (k, v) in [("washington d.c.", "dc"), ("district of columbia", "dc")] { codes.insert(k.into(), v.into()); }
    let mut jurisdictions = read("registry/jurisdictions.json");
    jurisdictions.as_array_mut().unwrap().retain(|row| enabled(string(&row["id"])));
    let (mut index, mut source_positions) = (json!({"jurisdictions": jurisdictions}), json!({}));
    let mut source = json!({"jurisdictions": jurisdictions, "states": states, "regexes": read("registry/upstream/reporters-db/regexes.json")});
    let push_all_row = |all: &mut Map<String, Value>, key: &str, row: Value| {
        all.entry(key).or_insert_with(|| json!([])).as_array_mut().unwrap().push(row);
    };
    for (table, file) in [("courts", "courts"), ("reporters", "reporters"), ("series", "laws"), ("journals", "journals")] {
        let authored = read(&format!("registry/{file}.json"));
        let authored = authored.as_array().unwrap();
        let mut rows: Vec<Value> = authored.iter().map(|row| authored_index(table, row)).collect();
        let mut taken: BTreeSet<String> = rows.iter().map(|row| string(&row["id"]).to_owned()).collect();
        let authored_ids = taken.clone();
        if table == "courts" {
            let mut upstream = read("registry/upstream/courts-db/courts.json").as_array().unwrap().clone();
            upstream.sort_by_key(|row| string(&row["id"]).to_owned());
            let mut all = authored.clone();
            for court in &mut all { court["hierarchy"] = json!(court_hierarchy(court)); }
            for mut court in upstream {
                let id = string(&court["id"]);
                assert!(taken.insert(id.into()), "duplicate court {id}");
                let (hierarchy, location) = (court_hierarchy(&court), string(&court["location"]).to_lowercase());
                let region = match string(&court["system"]) {
                    "federal" => "us".into(),
                    "international" => if location == "england" { "uk-ew".into() } else { "int".into() },
                    _ => us_state_region(&codes, &location),
                };
                let mut aliases = Vec::new();
                for field in ["citation_string", "name_abbreviation"] {
                    let alias = string(&court[field]);
                    if !alias.is_empty() && alias != string(&court["name"]) && !aliases.contains(&alias) { aliases.push(alias); }
                }
                let mut row = json!({"id": id, "name": {"en": court["name"]}, "jurisdiction": region, "level": hierarchy, "aliases": aliases});
                set_opt_obj(&mut row, "citation_string", &court["citation_string"]);
                let dates = court["dates"].as_array();
                let bounds = |name: &str| -> Option<Vec<u16>> { dates.filter(|d| !d.is_empty())?.iter().map(|d| year(&d[name])).collect() };
                let (start, end) = (bounds("start").and_then(|v| v.into_iter().min()), bounds("end").and_then(|v| v.into_iter().max()));
                if !start.zip(end).is_some_and(|(s, e)| s > e) {
                    push_opt_bound(&mut row, "start", start);
                    push_opt_bound(&mut row, "end", end);
                }
                set_opt_obj(&mut row, "parent", &court["parent"]);
                rows.push(row);
                (court["region"], court["hierarchy"]) = (json!(region), json!(hierarchy));
                all.push(court);
            }
            all.retain(|court| enabled(row_jurisdiction(court)));
            source[file] = json!(all);
        } else {
            let upstream = read(&format!("registry/upstream/reporters-db/{file}.json"));
            let corrected = read("registry/edition-years.json");
            let mut all = Map::new();
            for row in authored {
                push_all_row(&mut all, string(&row["abbreviation"]), row.clone());
            }
            for (key, entries) in upstream.as_object().unwrap() {
                let replacement = authored.iter().find(|row| row.get("upstream_key").and_then(Value::as_str) == Some(key));
                for mut original in entries.as_array().unwrap().iter().cloned() {
                    if let Some(replacement) = replacement {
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
                        let mut editions: Vec<Value> = original["editions"].as_object().unwrap().iter().map(|(abbr, dates)| {
                            let mut ed = json!({"abbreviation": abbr});
                            for b in ["start", "end"] {
                                let v = corrected[key][abbr][b]["year"].as_u64().and_then(|y| u16::try_from(y).ok()).or_else(|| year(&dates[b]));
                                push_opt_bound(&mut ed, b, v);
                            }
                            ed
                        }).collect();
                        editions.sort_by_key(|ed| (ed["start"].as_u64().unwrap_or(0), string(&ed["abbreviation"]).to_owned()));
                        let mut row = json!({"id": id, "name": {"en": original["name"]}, "kind": kind,
                            "jurisdiction": place, "editions": editions, "year_volume": false, "source": "reporters-db"});
                        if original["variations"].is_object() { row["variations"] = original["variations"].clone(); }
                        let cite_type = string(&original["cite_type"]).to_lowercase();
                        if cite_type.contains("scotus") || (cite_type == "federal" && string(&original["name"]).to_lowercase().contains("supreme")) {
                            row["default_court"] = json!("scotus");
                        }
                        (original["citation_id"], original["kind"], original["region"]) = (json!(id), json!(kind), json!(place));
                        rows.push(row);
                    } else {
                        let kind = match string(&original["cite_type"]) {
                            "leg_statute" => Some("code"), "leg_session" | "leg_act" => Some("annual_statutes"),
                            "admin_compilation" | "admin_register" | "municipal" => Some("regulations"),
                            "admin_docket" => Some("dockets"), "admin_filing" => Some("filings"),
                            _ if table == "journals" => None,
                            other => panic!("reporters-db law {key} has cite_type {other:?}, which no series kind holds"),
                        };
                        if table == "journals" || kind.is_some() {
                            let id = unique(&slug(key), &mut taken, "us");
                            let vars: BTreeSet<_> = original["variations"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                            let mut row = json!({"id": id, "name": original["name"], "abbreviation": key, "variations": vars});
                            if table == "journals" { row["source"] = json!("reporters-db"); } else {
                                (row["name"], row["kind"]) = (json!({"en": original["name"]}), json!(kind.unwrap()));
                                row["jurisdiction"] = json!(us_state_region(&codes, string(&original["jurisdiction"])));
                            }
                            original["citation_id"] = json!(id);
                            rows.push(row);
                        }
                    }
                    push_all_row(&mut all, key, original);
                }
            }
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
            "reporters" => &["id", "name", "kind", "jurisdiction", "courts", "default_court", "editions", "variations", "year_volume", "source", "verified", "reprint"],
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
