//! End-to-end checks of the downstream stages through `extract` with the
//! embedded registry.

use super::downstream_common::{annotate, annotate_source, ext as cite};
use common_law_cite::annotate::{citation_annotations, Extent, Unbalanced};
use common_law_cite::clean::{clean, Step};
use common_law_cite::format::{self, Language, Style};
use common_law_cite::key::{key_for_text, KeyError};
use common_law_cite::{extract, parallel, url, Form, Options, PinpointKind};
use common_law_cite_data as _;
use serde_json::{json, Value};

#[derive(serde::Deserialize)]
struct E2eFx {
    keys: Vec<[String; 2]>, urls: Vec<(String, Option<String>)>,
    ibids: Vec<(String, Option<String>, Option<usize>)>,
}
fn e2e_fx() -> E2eFx { serde_json::from_str(include_str!("fixtures/e2e.json")).unwrap() }

fn api_notes(text: &str, notes: Value) -> Value {
    let req = json!({ "text": text, "options": { "resolve": true, "notes": notes } });
    common_law_cite::api::call_value("extract", req).unwrap()
}

fn build_notes(parts: &[&str]) -> (String, Value) {
    let mut off = 0usize;
    let ranges: Vec<Value> = parts.iter().enumerate().map(|(i, p)| {
        let r = json!({ "number": i + 1, "sequence": 0, "start": off, "end": off + p.len() });
        off += p.len() + 2;
        r
    }).collect();
    (parts.join("\n\n"), Value::Array(ranges))
}

#[test]
fn parallels_and_formatting() {
    let oakes = cite("R v Oakes, [1986] 1 SCR 103, 26 DLR (4th) 200.");
    assert_eq!((oakes.len(), oakes[0].parallel_group, oakes[1].parallel_group), (2, Some(0), Some(0)));
    assert_eq!((oakes[1].short_name.as_deref(), parallel::preferred(&oakes, 0)), (Some("R v Oakes"), 0));
    assert_eq!((oakes[0].key.as_deref(), oakes[1].key.as_deref()),
        (Some("4:reporter:scr:scr:1986:1:103"), Some("4:reporter:scr:scr:1986:1:103")));

    let craig = cite("Canada v Craig, [2012] 2 SCR 489, 2012 SCC 43.");
    let pref = parallel::preferred(&craig, craig[0].parallel_group.expect("grouped"));
    assert_eq!(craig[pref].span.text, "2012 SCC 43");

    let sep = cite("Canada v Craig, 2012 SCC 43, [2012] 2 SCR 489; R v Oakes, [1986] 1 SCR 103.");
    assert_eq!((sep[0].parallel_group, sep[1].parallel_group, sep[2].parallel_group), (Some(0), Some(0), None));

    let ibid = cite("See R v Jordan, 2016 SCC 27 at paras 20, 23 and 25. Ibid at para 5.");
    assert_eq!((ibid[1].form, ibid[1].antecedent), (Form::Ibid, Some(0)));
    assert_eq!(format::full(&ibid[0], Style::default()), "R v Jordan, 2016 SCC 27 at paras 20, 23, 25");
    assert_eq!(format::ibid(Some(&format::pinpoints(&ibid[1].pinpoints, Style::default()))), "Ibid at para 5");
    assert_eq!(format::short_label(&ibid[0], Language::En), "Jordan");

    let supra = cite("R v Jordan, 2016 SCC 27 [Jordan]. Jordan, supra note 1 at para 5.");
    assert_eq!(supra.iter().find(|c| c.form == Form::Supra).expect("supra").antecedent, Some(0));
}

#[test]
fn record_document_references_do_not_resolve_to_decision() {
    let (text, ranges) = build_notes(&[
        "Halvorsen v Tidewater Ferries Ltd, 2030 SCC 12 [Halvorsen].",
        "See Halvorsen v Tidewater Ferries Ltd, 2030 SCC 12 (Transcript of hearing at 41 lines 3–8) [Halvorsen transcript].",
        "Halvorsen transcript, supra note 2 at 44 lines 1–6.", "Ibid at 45.",
        "Halvorsen, supra note 1 at para 30."]);
    let req = json!({ "text": text, "options": { "resolve": false, "notes": ranges } });
    let extracted = common_law_cite::api::call_value("extract", req).unwrap();
    let citations = extracted["citations"].as_array().unwrap();
    let by_full = |needle: &str| {
        citations.iter().find(|c| c["fullSpan"]["text"].as_str().is_some_and(|v| v.contains(needle))).unwrap()
    };
    let transcript = by_full("Transcript");
    assert_eq!((&transcript["key"], &transcript["parentheticals"][0]["kind"]), (&citations[0]["key"], &json!("record")));
    for parts in [json!([]), extracted["sourceParts"].clone()] {
        let req = json!({ "citations": extracted["citations"], "notes": ranges, "sourceParts": parts });
        let resolved = common_law_cite::api::call_value("resolve", req).unwrap();
        let ant = |needle: &str| {
            let idx = by_full(needle)["index"].as_u64().unwrap();
            resolved["resolutions"].as_array().unwrap().iter().find(|x| x["index"] == idx).unwrap()["antecedent"].clone()
        };
        assert_eq!((ant("supra note 2"), ant("Ibid")), (Value::Null, Value::Null), "{parts}");
        assert_eq!(ant("supra note 1"), citations[0]["index"], "{parts}");
    }
}

#[test]
fn keys_urls_and_html_round_trip() {
    let fx = e2e_fx();
    for [sample, exp] in &fx.keys {
        let got = key_for_text(sample);
        match exp.as_str() {
            "ERR:NoCitation" => assert_eq!(got, Err(KeyError::NoCitation), "{sample}"),
            "ERR:Multiple2" => assert_eq!(got, Err(KeyError::Multiple(2)), "{sample}"),
            k => assert_eq!(got.as_deref(), Ok(k), "{sample}"),
        }
    }
    assert_eq!(key_for_text("Criminal Code, RSC 1985, c C-46, s 7").unwrap(),
        key_for_text("Code criminel, LRC 1985, ch C-46").unwrap());

    let first = |text: &str| cite(text).into_iter().find(|c| c.form == Form::Full).unwrap();
    for (text, exp) in &fx.urls {
        assert_eq!(url::url(&first(text), Language::En).as_deref(), exp.as_deref(), "{text}");
    }
    assert_eq!(url::justice_laws(&first("Criminal Code, RSC 1985, c C-46"), Language::En).as_deref(),
        Some("https://laws-lois.justice.gc.ca/eng/acts/C-46/"));

    let source = "<p>See <i>R&nbsp;v Jordan</i>, 2016 SCC 27 at para&nbsp;5.</p><p>Ibid.</p>";
    let cleaned = clean(source, &[Step::Html, Step::InlineWhitespace]);
    let citations = cite(&cleaned.text);
    assert_eq!(citations.iter().filter(|c| c.form == Form::Full).count(), 1);
    let wrap = |ext| citation_annotations(&citations, ext, |c| (c.form == Form::Full).then(|| ("<a>".into(), "</a>".into())));
    let (core, styled) = (wrap(Extent::Core), wrap(Extent::Full));
    assert_eq!(annotate_source(source, &cleaned, &core, Unbalanced::Skip),
        "<p>See <i>R&nbsp;v Jordan</i>, <a>2016 SCC 27</a> at para&nbsp;5.</p><p>Ibid.</p>");
    assert_eq!(annotate_source(source, &cleaned, &styled, Unbalanced::Skip), source);
    assert_eq!(annotate_source(source, &cleaned, &styled, Unbalanced::Wrap),
        "<p>See <i><a>R&nbsp;v Jordan</a></i><a>, 2016 SCC 27 at para&nbsp;5</a>.</p><p>Ibid.</p>");
    assert!(annotate(&cleaned.text, &core).contains("<a>2016 SCC 27</a>"));
}

#[test]
fn short_forms_ibids_and_extents() {
    let ext_text = "Alpha Co. v. Beta Co., 324 U.S. 515 (1945). Gamma Co. v. Delta Co., 324 U.S. 581 (1945). See 324 U.S. at 604.";
    let without = cite(ext_text);
    assert_eq!((without[2].form, without[2].antecedent), (Form::Short, None));
    let with = extract(ext_text, &Options {
        extents: vec![common_law_cite::Extent {
            key: without[0].key.clone().expect("full key"), last_page: Some(580), ..Default::default()
        }],
        ..Default::default()
    });
    assert_eq!(with[2].antecedent, Some(1));

    for (text, exp_kind, exp_ant) in &e2e_fx().ibids {
        let out = cite(text);
        let last = out.last().expect("ibid");
        assert_eq!((last.form, last.antecedent), (Form::Ibid, *exp_ant), "{text}");
        if let Some(k) = exp_kind.as_deref() {
            let k = if k == "Paragraph" { PinpointKind::Paragraph } else { PinpointKind::Page };
            assert_eq!(last.pinpoints[0].kind, k, "{text}");
        }
    }
}

#[test]
fn footnote_ordering_and_quoted_prose() {
    let (h, b, n1) = ("This disposition is not for publication.",
        "United States v. Lot 4, 904 F.2d 487 (9th Cir. 1990).", "See Lot 4, 904 F.2d at 491.");
    let text = format!("{h}\n\n{b}\n\n{n1}");
    let res = api_notes(&text, json!([
        {"number": u32::MAX, "sequence": u32::MAX, "start": 0, "end": h.len()},
        {"number": 1, "sequence": 0, "start": h.len() + b.len() + 4, "end": text.len()}
    ]));
    assert_eq!(res["resolutions"][0]["antecedent"], 0, "{res}");

    for (num, text) in [
        (1, "United States v. Olano, 507 U.S. 725, 113 S.Ct. 1770 (1993). \
             Rather, \"the phrase 'error or defect' is more simply read as 'error.' \" Id."),
        (2, "Monroe v. Pape, 365 U.S. 167, 81 S.Ct. 473 (1961), holding that an officer acts \
             \"under color of law\" even when state law did not authorize his action, id. at 183."),
    ] {
        let res = api_notes(text, json!([{"number": num, "sequence": 0, "start": 0, "end": text.len()}]));
        assert_eq!(res["resolutions"].as_array().unwrap().last().unwrap()["antecedent"], 0, "{res}");
    }
    let (named, ranges) = build_notes(&[
        "Delgamuukw v British Columbia, [1997] 3 SCR 1010 [Delgamuukw]; R v Jordan, 2016 SCC 27.",
        "Delgamuukw, ibid at para 165."]);
    let res = common_law_cite::api::call_value("extract", json!({
        "text": named, "options": { "resolve": true, "notes": ranges, "jurisdictionPriority": ["ca"] }
    })).unwrap();
    assert_eq!((&res["resolutions"][0]["antecedent"], &res["resolutions"][0]["reason"]), (&json!(0), &json!("ibid_named")), "{res}");

    let parts = [
        "Preliminary footnote five.",
        "United States v. Brandao, 448 F.Supp.2d 311 (D.Mass. 2006). United States v. Marino, 277 F.3d 11 (1st Cir. 2002).",
        "First footnote.", "Marino, 277 F.3d at 33.", "Third footnote.", "Brandao, 448 F.Supp.2d at 317.",
    ];
    let mut off = 0usize;
    let spans: Vec<_> = parts.iter().map(|p| { let r = (off, off + p.len()); off += p.len() + 2; r }).collect();
    let res = api_notes(&parts.join("\n\n"), json!([
        {"number": 5, "sequence": 0, "start": spans[0].0, "end": spans[0].1},
        {"number": 1, "sequence": 0, "start": spans[2].0, "end": spans[2].1},
        {"number": 3, "sequence": 0, "start": spans[4].0, "end": spans[4].1}
    ]));
    assert_eq!((&res["resolutions"][0]["antecedent"], &res["resolutions"][1]["antecedent"]), (&json!(1), &json!(0)), "{res}");

    let (text, ranges) = build_notes(&[
        "Marc Hertogh, A Heuristic Model, in 2 Yearbook 63 (Linda Reif ed., 1998).",
        "Barbara Tigerstrom, Economic Rights, in 2 Yearbook, supra note 1, at 3.",
        "Tigerstrom, supra note 2, at 5."]);
    let res = api_notes(&text, ranges);
    assert!(res["resolutions"].as_array().unwrap().last().unwrap()["antecedent"].is_null(), "{res}");
}
