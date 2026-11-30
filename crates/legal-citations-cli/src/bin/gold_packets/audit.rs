use super::{check_span_hygiene, load_doc, read_jsonl, CharText, GoldRow, ManifestRow, TargetSpan};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

fn validate_target_span(
    defects: &mut Vec<String>,
    line_no: usize,
    row: &GoldRow,
    doc: &CharText,
    tgt: &TargetSpan,
    label: &str,
) {
    if !(tgt.start < tgt.end && tgt.end <= doc.char_len()) {
        defects.push(format!(
            "line {line_no} ({}): {label} span {}..{} out of range (len={})",
            row.doc,
            tgt.start,
            tgt.end,
            doc.char_len()
        ));
    } else if doc.slice(tgt.start, tgt.end) != Some(tgt.text.as_str()) {
        defects.push(format!(
            "line {line_no} ({}): {label} span {}..{} text mismatch: expected {:?}, got {:?}",
            row.doc,
            tgt.start,
            tgt.end,
            doc.slice(tgt.start, tgt.end),
            tgt.text
        ));
    }
    if tgt.start == row.start && tgt.end == row.end {
        defects.push(format!(
            "line {line_no} ({}): self-targeting {label} span {}..{}",
            row.doc, row.start, row.end
        ));
    }
    if row.unit == tgt.unit && tgt.start >= row.start {
        defects.push(format!(
            "line {line_no} ({}): same-unit forward/equal {label} ({}..{} -> {}..{})",
            row.doc, row.start, row.end, tgt.start, tgt.end
        ));
    }
}

fn validate_rubric_row(defects: &mut Vec<String>, line_no: usize, row: &GoldRow) {
    if let Some(issue) = check_span_hygiene(&row.text) {
        defects.push(format!(
            "line {line_no} ({}): span {}..{} has {issue}: {:?}",
            row.doc, row.start, row.end, row.text
        ));
    }
    if !matches!(
        row.form.as_str(),
        "full" | "short" | "ibid" | "supra" | "reference" | "unknown"
    ) {
        defects.push(format!(
            "line {line_no} ({}): invalid form {:?}",
            row.doc, row.form
        ));
    }
    if row.form == "full" && row.scored {
        defects.push(format!(
            "line {line_no} ({}): full citation row must have scored=false",
            row.doc
        ));
    }
}

pub(super) fn run(args: super::AuditArgs) -> Result<bool, String> {
    let gold_path: &Path = &args.gold;
    let manifest_path: &Path = &args.manifest;
    let corpus_root = args.corpus_root.as_deref();
    let gold: Vec<GoldRow> = read_jsonl(gold_path)?;
    let manifest: Vec<ManifestRow> = read_jsonl(manifest_path)?;
    let manifest_map: HashMap<String, ManifestRow> =
        manifest.into_iter().map(|m| (m.id.clone(), m)).collect();

    let mut texts: HashMap<String, CharText> = HashMap::new();
    let mut seen_spans: HashSet<(String, usize, usize)> = HashSet::new();
    let mut defects: Vec<String> = Vec::new();
    let mut scored_count = 0usize;
    let mut full_count = 0usize;

    for (idx, row) in gold.iter().enumerate() {
        let line_no = idx + 1;
        if row.scored {
            scored_count += 1;
        }
        if row.form == "full" {
            full_count += 1;
        }
        if !texts.contains_key(&row.doc) {
            match manifest_map.get(&row.doc) {
                None => {
                    defects.push(format!("line {line_no}: unknown doc {:?}", row.doc));
                    continue;
                }
                Some(m) => {
                    let loaded = load_doc(
                        &m.corpus_path,
                        m.units_file.as_deref(),
                        corpus_root,
                        manifest_path,
                    )?;
                    texts.insert(row.doc.clone(), loaded.text);
                }
            }
        }
        let doc = &texts[&row.doc];
        validate_rubric_row(&mut defects, line_no, row);

        if !(row.start < row.end && row.end <= doc.char_len()) {
            defects.push(format!(
                "line {line_no} ({}): span {}..{} out of range (len={})",
                row.doc,
                row.start,
                row.end,
                doc.char_len()
            ));
        } else if doc.slice(row.start, row.end) != Some(row.text.as_str()) {
            defects.push(format!(
                "line {line_no} ({}): span {}..{} text mismatch: expected {:?}, got {:?}",
                row.doc,
                row.start,
                row.end,
                doc.slice(row.start, row.end),
                row.text
            ));
        }

        if !seen_spans.insert((row.doc.clone(), row.start, row.end)) {
            defects.push(format!(
                "line {line_no} ({}): duplicate span {}..{}",
                row.doc, row.start, row.end
            ));
        }

        if row.scored {
            let Some(tgt) = &row.target else {
                defects.push(format!(
                    "line {line_no} ({}): scored row missing target",
                    row.doc
                ));
                continue;
            };
            validate_target_span(&mut defects, line_no, row, doc, tgt, "target");
            for alt in &row.alt_targets {
                validate_target_span(&mut defects, line_no, row, doc, alt, "alt_target");
            }
        }
    }

    let summary_map: BTreeMap<&str, usize> = BTreeMap::from([
        ("rows", gold.len()),
        ("full", full_count),
        ("scored", scored_count),
        ("docs", texts.len()),
        ("defects", defects.len()),
    ]);
    println!(
        "Audit {}: rows={}, full={}, scored={}, docs={}, defects={}",
        gold_path.display(),
        summary_map["rows"],
        summary_map["full"],
        summary_map["scored"],
        summary_map["docs"],
        summary_map["defects"]
    );
    for d in defects.iter().take(20) {
        eprintln!("  DEFECT: {d}");
    }
    if defects.len() > 20 {
        eprintln!("  ... and {} more defects", defects.len() - 20);
    }
    Ok(defects.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_with(form: &str, text: &str, scored: bool) -> GoldRow {
        GoldRow {
            doc: "doc1".to_owned(),
            bucket: String::new(),
            era: String::new(),
            reporter: String::new(),
            jurisdiction: "us".to_owned(),
            style: "bluebook".to_owned(),
            form: form.to_owned(),
            unit: 0,
            note_id: None,
            start: 0,
            end: text.chars().count(),
            full_start: Some(0),
            full_end: Some(text.chars().count()),
            text: text.to_owned(),
            scored,
            target: None,
            alt_targets: Vec::new(),
        }
    }

    #[test]
    fn validate_rubric_row_accepts_clean_and_flags_defects() {
        let mut ok_defects = Vec::new();
        validate_rubric_row(&mut ok_defects, 1, &row_with("full", "347 U.S. 483", false));
        validate_rubric_row(&mut ok_defects, 2, &row_with("ibid", "Id.", true));
        assert!(ok_defects.is_empty(), "{ok_defects:?}");

        let mut bad_defects = Vec::new();
        validate_rubric_row(&mut bad_defects, 3, &row_with("full", " 347 U.S. 483", false));
        validate_rubric_row(&mut bad_defects, 4, &row_with("full", "Smith [Tab 1]", false));
        validate_rubric_row(&mut bad_defects, 5, &row_with("bogus", "Smith", false));
        validate_rubric_row(&mut bad_defects, 6, &row_with("full", "347 U.S. 483", true));
        assert_eq!(bad_defects.len(), 4, "{bad_defects:?}");
    }
}
