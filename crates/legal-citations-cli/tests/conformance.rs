//! Runs every case in `conformance/cases/*.json`, the one conformance runner (see `conformance/README.md`).
//!
//! Passing cases guard regressions. Pending cases are backlog, skipped unless
//! CONFORMANCE_VERBOSE or CONFORMANCE_PROMOTE is set; improvements never fail the gate.
//!
//! - `CONFORMANCE_BATCH=<command>`: send the cases through a command speaking the CLI's JSON Lines batch protocol
//!   (`legal-citations batch`, `python conformance/batch.py`, `node conformance/batch.mjs`), so a binding is held to
//!   the cases; without it, through `api::call_value`.
//! - `CONFORMANCE_FILTER=<substring>` limits the run to matching file or case names.
//! - `CONFORMANCE_VERBOSE=1` prints the first mismatch of every case.
//! - `CONFORMANCE_PROMOTE=1` rewrites each newly passing pending case as `pass`.

// The citation engine's data (legal-citations-data): this program runs the citation engine, whose data the program supplies.
use legal_citations_data as _;
use legal_citations::api;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

fn cases_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/cases")
}

/// The API request a case describes.
fn request(case: &Value) -> (String, Value) {
    let method = case
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("extract")
        .to_owned();
    if let Some(request) = case.get("request") {
        return (method, request.clone());
    }
    let mut options = case
        .get("options")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let unit = options
        .remove("offsetUnit")
        .unwrap_or_else(|| json!("char"));
    let request = json!({
        "text": case["input"],
        "options": Value::Object(options),
        "offsetUnit": unit,
    });
    (method, request)
}

/// Each call's response, an error as `{"error": …}`: through `batch`'s command when one is given, else the Rust API.
fn responses(calls: Vec<(String, Value)>, batch: Option<&str>) -> Vec<Value> {
    let error = |error: Value| Value::Object(Map::from_iter([("error".to_owned(), error)]));
    let Some(command) = batch else {
        return calls.into_iter().map(|(method, request)| api::call_value(&method, request)
            .unwrap_or_else(|failure| error(serde_json::to_value(&failure).unwrap()))).collect();
    };
    let (shell, flag) = if cfg!(windows) { ("cmd", "/C") } else { ("sh", "-c") };
    let mut child = std::process::Command::new(shell).args([flag, command])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn()
        .unwrap_or_else(|failure| panic!("CONFORMANCE_BATCH {command}: {failure}"));
    let mut stdin = child.stdin.take().unwrap();
    let count = calls.len();
    let writer = std::thread::spawn(move || for (id, (method, request)) in calls.into_iter().enumerate() {
        writeln!(stdin, "{}", json!({"id": id, "method": method, "request": request})).expect("batch input");
    });
    let mut answers = vec![Value::Null; count];
    for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
        let answer: Value = serde_json::from_str(&line.expect("batch output")).expect("batch answers JSON");
        let id = answer["id"].as_u64().expect("batch answer id") as usize;
        answers[id] = answer.get("result").cloned().unwrap_or_else(|| error(answer["error"].clone()));
    }
    writer.join().unwrap();
    assert!(child.wait().unwrap().success(), "CONFORMANCE_BATCH {command} failed");
    answers
}

fn same_scalar(expected: &Value, actual: &Value) -> bool {
    match (expected.as_f64(), actual.as_f64()) {
        (Some(left), Some(right)) if expected.is_number() && actual.is_number() => left == right,
        _ => expected == actual,
    }
}

/// `None` when `actual` satisfies `expected`, else the first mismatch.
fn mismatch(expected: &Value, actual: Option<&Value>, path: &str) -> Option<String> {
    let actual_or_null = actual.unwrap_or(&Value::Null);
    match expected {
        Value::Null => (!actual_or_null.is_null())
            .then(|| format!("{path}: expected absent, got {actual_or_null}")),
        Value::Object(object) if object.len() == 1 && object.contains_key("$contains") => {
            let Value::Array(wanted) = &object["$contains"] else {
                return Some(format!("{path}: $contains takes an array"));
            };
            let Some(items) = actual_or_null.as_array() else {
                return Some(format!("{path}: expected an array, got {actual_or_null}"));
            };
            let mut cursor = 0;
            for (position, item) in wanted.iter().enumerate() {
                let found = items[cursor..]
                    .iter()
                    .position(|candidate| mismatch(item, Some(candidate), path).is_none());
                match found {
                    Some(offset) => cursor += offset + 1,
                    None => {
                        return Some(format!(
                            "{path}: no element (in order) matches $contains[{position}] = {item}"
                        ))
                    }
                }
            }
            None
        }
        Value::Object(object) if object.len() == 1 && object.contains_key("$in") => {
            let Value::Array(choices) = &object["$in"] else {
                return Some(format!("{path}: $in takes an array"));
            };
            (!choices
                .iter()
                .any(|choice| mismatch(choice, actual, path).is_none()))
            .then(|| format!("{path}: {actual_or_null} is not one of {}", object["$in"]))
        }
        Value::Object(object) => {
            let Some(actual) = actual_or_null.as_object() else {
                return Some(format!("{path}: expected an object, got {actual_or_null}"));
            };
            object
                .iter()
                .find_map(|(key, value)| mismatch(value, actual.get(key), &format!("{path}.{key}")))
        }
        Value::Array(items) => {
            let Some(actual) = actual_or_null.as_array() else {
                return Some(format!("{path}: expected an array, got {actual_or_null}"));
            };
            if actual.len() != items.len() {
                return Some(format!(
                    "{path}: expected {} elements, got {}",
                    items.len(),
                    actual.len()
                ));
            }
            items
                .iter()
                .zip(actual)
                .enumerate()
                .find_map(|(index, (item, actual))| {
                    mismatch(item, Some(actual), &format!("{path}[{index}]"))
                })
        }
        scalar => (!same_scalar(scalar, actual_or_null))
            .then(|| format!("{path}: expected {scalar}, got {actual_or_null}")),
    }
}

#[derive(Default)]
struct Tally {
    pass: usize,
    pending: usize,
}

#[test]
fn conformance() {
    let filter = std::env::var("CONFORMANCE_FILTER").ok();
    let verbose = std::env::var_os("CONFORMANCE_VERBOSE").is_some();
    let promote = std::env::var_os("CONFORMANCE_PROMOTE").is_some();
    let batch = std::env::var("CONFORMANCE_BATCH").ok();
    let mut promoted = 0;
    let mut files = std::fs::read_dir(cases_dir())
        .expect("conformance/cases exists")
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect::<Vec<_>>();
    files.sort();
    assert!(!files.is_empty(), "no conformance case files");

    let mut tallies: BTreeMap<String, Tally> = BTreeMap::new();
    let mut failures = Vec::new();
    for file in files {
        let name = file.file_stem().unwrap().to_string_lossy().into_owned();
        let written = std::fs::read_to_string(&file).unwrap();
        let mut document: Value = serde_json::from_str(&written)
            .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
        assert_eq!(
            document["format"], "legal-citations-conformance:v1",
            "{name}: unknown case file format"
        );
        let tally = tallies.entry(name.clone()).or_default();
        let cases = document["cases"].as_array_mut().expect("cases array");
        let mut selected = Vec::new();
        for (index, case) in cases.iter().enumerate() {
            let label = format!("{name}::{}", case["name"].as_str().expect("case name"));
            if filter.as_deref().is_some_and(|filter| !label.contains(filter)) { continue; }
            if case["status"] == "pending" && !verbose && !promote {
                tally.pending += 1;
                continue;
            }
            selected.push((index, label));
        }
        let answers = responses(selected.iter().map(|&(index, _)| request(&cases[index])).collect(), batch.as_deref());
        let mut changed = false;
        for ((index, label), actual) in selected.into_iter().zip(answers) {
            let case = &mut cases[index];
            let problem = mismatch(&case["expect"], Some(&actual), "$");
            if promote && problem.is_none() && case["status"] == "pending" {
                case["status"] = json!("pass");
                (changed, promoted) = (true, promoted + 1);
            }
            match case["status"].as_str() {
                Some("pass") => {
                    tally.pass += 1;
                    if let Some(problem) = problem {
                        failures.push(format!("REGRESSION {label}: {problem}"));
                    }
                }
                Some("pending") => {
                    tally.pending += 1;
                    match problem {
                        None => eprintln!("now passing {label}"),
                        Some(problem) if verbose => eprintln!("pending {label}: {problem}"),
                        Some(_) => {}
                    }
                }
                other => failures.push(format!(
                    "{label}: status must be pass or pending, got {other:?}"
                )),
            }
        }
        if changed {
            // Written as the file is indented, its keys in their order.
            let indent = written.lines().nth(1).map_or(2, |line| line.len() - line.trim_start().len());
            let mut out = Vec::new();
            let formatter = serde_json::ser::PrettyFormatter::with_indent(&b"        "[..indent]);
            serde::Serialize::serialize(&document, &mut serde_json::Serializer::with_formatter(&mut out, formatter)).unwrap();
            out.push(b'\n');
            std::fs::write(&file, out).unwrap();
        }
    }
    if promoted > 0 { eprintln!("promoted {promoted} case(s) to pass"); }

    eprintln!("conformance ({}):", batch.as_deref().unwrap_or("Rust api"));
    let (mut pass, mut pending) = (0, 0);
    for (name, tally) in &tallies {
        eprintln!(
            "  {name:<24} pass {:>4}  pending {:>4}",
            tally.pass, tally.pending
        );
        pass += tally.pass;
        pending += tally.pending;
    }
    eprintln!("  {:<24} pass {pass:>4}  pending {pending:>4}", "total");
    assert!(
        failures.is_empty(),
        "{} conformance failure(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn matcher_semantics() {
    let actual = json!({"citations": [{"form": "full", "pinpoints": [{"first": "1"}, {"first": "2"}]}, {"form": "ibid"}]});
    assert!(mismatch(
        &json!({"citations": [{"form": "full"}, {"form": "ibid"}]}),
        Some(&actual),
        "$"
    )
    .is_none());
    assert!(mismatch(
        &json!({"citations": [{"form": "full"}]}),
        Some(&actual),
        "$"
    )
    .is_some());
    assert!(mismatch(
        &json!({"citations": {"$contains": [{"form": "ibid"}]}}),
        Some(&actual),
        "$"
    )
    .is_none());
    assert!(mismatch(
        &json!({"citations": {"$contains": [{"form": "ibid"}, {"form": "full"}]}}),
        Some(&actual),
        "$"
    )
    .is_some());
    assert!(mismatch(
        &json!({"citations": [{"antecedent": null}, {"form": {"$in": ["supra", "ibid"]}}]}),
        Some(&actual),
        "$"
    )
    .is_none());
    assert!(mismatch(&json!({"missing": null}), Some(&actual), "$").is_none());
}
