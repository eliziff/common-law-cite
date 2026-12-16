//! End-to-end checks of the downstream stages through `extract` with the
//! embedded registry.

// The citation engine's data (legal-citations-data): this runs the engine.
use legal_citations_data as _;
use legal_citations::annotate::{citation_annotations, prepare, render, source_annotations, Annotation, Extent, Unbalanced};
use legal_citations::clean::{clean, Cleaned, Step};

/// `annotations` (ranges of `text`) written into it, as the annotate method writes them.
fn annotate(text: &str, annotations: &[Annotation]) -> String {
    render(text, &prepare(text, annotations, Unbalanced::Unchecked, |_, annotation| Some(annotation.start..annotation.end)))
}

/// `annotations` (ranges of `cleaned.text`) written into `source`, as the annotate method writes them.
fn annotate_source(source: &str, cleaned: &Cleaned, annotations: &[Annotation], unbalanced: Unbalanced) -> String {
    render(source, &source_annotations(source, cleaned, annotations, unbalanced))
}
use legal_citations::format::{self, Language, Style};
use legal_citations::key::{key_for_text, KeyError};
use legal_citations::resolve::{authorities};
use legal_citations::{extract, parallel, url, Citation, Form, Options};

fn full(citations: &[Citation]) -> Vec<&Citation> {
    citations.iter().filter(|citation| citation.form == Form::Full).collect()
}

#[test]
fn oakes_parallel_group_prefers_the_official_report() {
    let text = "R v Oakes, [1986] 1 SCR 103, 26 DLR (4th) 200.";
    let citations = extract(text, &Options::default());
    assert_eq!(citations.len(), 2);
    assert!(citations.iter().all(|citation| citation.parallel_group == Some(0)));
    assert_eq!(citations[1].short_name.as_deref(), Some("R v Oakes"));
    assert_eq!(parallel::preferred(&citations, 0), 0);
    assert_eq!(citations[0].key.as_deref(), Some("4:reporter:scr:scr:1986:1:103"));
    // The alias table keys a parallel report by its decision's identity (Options::alias_keys).
    assert_eq!(citations[1].key.as_deref(), Some("4:reporter:scr:scr:1986:1:103"));
}

#[test]
fn reporter_first_parallel_still_prefers_the_neutral_citation() {
    let text = "Canada v Craig, [2012] 2 SCR 489, 2012 SCC 43.";
    let citations = extract(text, &Options::default());
    let group = citations[0].parallel_group.expect("grouped");
    let preferred = parallel::preferred(&citations, group);
    assert_eq!(citations[preferred].span.text, "2012 SCC 43");
}

#[test]
fn semicolons_separate_authorities() {
    let text = "Canada v Craig, 2012 SCC 43, [2012] 2 SCR 489; R v Oakes, [1986] 1 SCR 103.";
    let citations = extract(text, &Options::default());
    assert_eq!(citations[0].parallel_group, Some(0));
    assert_eq!(citations[1].parallel_group, Some(0));
    assert_eq!(citations[2].parallel_group, None);
}

#[test]
fn ibid_and_pinpoint_formatting() {
    let text = "See R v Jordan, 2016 SCC 27 at paras 20, 23 and 25. Ibid at para 5.";
    let citations = extract(text, &Options::default());
    assert_eq!(citations[1].form, Form::Ibid);
    assert_eq!(citations[1].antecedent, Some(0));
    assert_eq!(
        format::full(&citations[0], Style::default()),
        "R v Jordan, 2016 SCC 27 at paras 20, 23, 25"
    );
    assert_eq!(format::ibid(Some(&format::pinpoints(&citations[1].pinpoints, Style::default()))), "Ibid at para 5");
    assert_eq!(format::short_label(&citations[0], Language::En), "Jordan");
}

#[test]
fn supra_with_explicit_short_form() {
    let text = "R v Jordan, 2016 SCC 27 [Jordan]. Jordan, supra note 1 at para 5.";
    let citations = extract(text, &Options::default());
    let supra = citations.iter().find(|citation| citation.form == Form::Supra).expect("supra");
    assert_eq!(supra.antecedent, Some(0));
}

/// A note that cites a hearing transcript names the case but not its
/// decision: a supra to that note, and an ibid after it, stay unresolved on
/// both resolution paths (with and without the document's source parts),
/// while a supra to the note citing the decision still resolves.
#[test]
fn references_to_a_record_document_do_not_resolve_to_the_decision() {
    let notes = [
        "Halvorsen v Tidewater Ferries Ltd, 2030 SCC 12 [Halvorsen].",
        "See Halvorsen v Tidewater Ferries Ltd, 2030 SCC 12 (Transcript of hearing at 41 lines 3–8) [Halvorsen transcript].",
        "Halvorsen transcript, supra note 2 at 44 lines 1–6.",
        "Ibid at 45.",
        "Halvorsen, supra note 1 at para 30.",
    ];
    let text = notes.join("\n\n");
    let mut start = 0;
    let ranges = notes.iter().enumerate().map(|(index, note)| {
        let range = serde_json::json!({ "number": index + 1, "start": start, "end": start + note.len(), "sequence": 0 });
        start += note.len() + 2;
        range
    }).collect::<Vec<_>>();
    let extracted = legal_citations::api::call_value("extract", serde_json::json!({
        "text": text, "options": { "resolve": false, "notes": ranges } })).unwrap();
    let citations = extracted["citations"].as_array().unwrap();
    let transcript = citations.iter().find(|citation| citation["fullSpan"]["text"].as_str()
        .is_some_and(|value| value.contains("Transcript"))).unwrap();
    assert_eq!(transcript["key"], citations[0]["key"], "the transcript's citation still names the case");
    assert_eq!(transcript["parentheticals"][0]["kind"], "record");
    let index = |needle: &str| citations.iter().find(|citation| citation["fullSpan"]["text"].as_str()
        .is_some_and(|value| value.contains(needle))).unwrap()["index"].as_u64().unwrap();
    for parts in [serde_json::json!([]), extracted["sourceParts"].clone()] {
        let resolved = legal_citations::api::call_value("resolve", serde_json::json!({
            "citations": extracted["citations"], "notes": ranges, "sourceParts": parts })).unwrap();
        let antecedent = |reference: u64| resolved["resolutions"].as_array().unwrap().iter()
            .find(|resolution| resolution["index"] == reference).unwrap()["antecedent"].clone();
        assert_eq!(antecedent(index("supra note 2")), serde_json::Value::Null, "{parts}");
        assert_eq!(antecedent(index("Ibid")), serde_json::Value::Null, "{parts}");
        assert_eq!(antecedent(index("supra note 1")), citations[0]["index"], "{parts}");
    }
}

#[test]
fn keys_for_text() {
    assert_eq!(key_for_text("R v Jordan, 2016 SCC 27 at para 5").unwrap(), "4:neutral:2016:scc:27");
    assert_eq!(key_for_text("2016 CSC 27").unwrap(), "4:neutral:2016:scc:27");
    assert_eq!(
        key_for_text("Criminal Code, RSC 1985, c C-46, s 7").unwrap(),
        key_for_text("Code criminel, LRC 1985, ch C-46").unwrap()
    );
    assert_eq!(key_for_text("SOR/2002-227").unwrap(), "4:regulation:ca:sor:2002:227");
    assert_eq!(key_for_text("O Reg 191/11").unwrap(), "4:regulation:ca-on:oreg:2011:191");
    assert_eq!(key_for_text("42 U.S.C. § 1983").unwrap(), "4:code:usc:42:1983");
    assert_eq!(key_for_text("Roe v. Wade, 410 U.S. 113 (1973)").unwrap(), "4:reporter:us:us:410:113");
    assert_eq!(key_for_text("Smith v Jones, 2004 CanLII 12345 (ON CA)").unwrap(), "4:canlii:2004:12345");
    assert_eq!(key_for_text("no citation here"), Err(KeyError::NoCitation));
    assert_eq!(key_for_text("2015 SCC 5, [2015] 1 SCR 331"), Err(KeyError::Multiple(2)));
}

#[test]
fn same_authority_cited_differently_across_notes_merges() {
    let text = "1. Tanudjaja v Canada, 2015 SCC 5, [2015] 1 SCR 331.\n\n2. [2015] 1 SCR 331.\n\n3. 2015 SCC 5.\n\n4. R v Oakes, [1986] 1 SCR 103.";
    let citations = extract(text, &Options::default());
    let clusters = authorities(&citations);
    let cores = |cluster: &Vec<usize>| cluster.iter().map(|&index| citations[index].span.text.as_str()).collect::<Vec<_>>();
    assert_eq!(clusters.len(), 2, "{clusters:?}");
    assert_eq!(cores(&clusters[0]), vec!["2015 SCC 5", "[2015] 1 SCR 331", "[2015] 1 SCR 331", "2015 SCC 5"]);
    assert_eq!(cores(&clusters[1]), vec!["[1986] 1 SCR 103"]);
}

#[test]
fn public_urls_from_extracted_citations() {
    let first = |text: &str| extract(text, &Options::default()).into_iter().find(|c| c.form == Form::Full).unwrap();
    assert_eq!(
        url::url(&first("R v Jordan, 2016 SCC 27"), Language::En).as_deref(),
        Some("https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html")
    );
    assert_eq!(
        url::url(&first("R c Jordan, 2016 CSC 27"), Language::En).as_deref(),
        Some("https://www.canlii.org/fr/ca/csc/doc/2016/2016csc27/2016csc27.html")
    );
    assert_eq!(
        url::url(&first("Smith v Jones, 2004 CanLII 12345 (ON CA)"), Language::En).as_deref(),
        Some("https://www.canlii.org/en/on/onca/doc/2004/2004canlii12345/2004canlii12345.html")
    );
    assert_eq!(
        url::url(&first("Criminal Code, RSC 1985, c C-46"), Language::En).as_deref(),
        Some("https://www.canlii.org/en/ca/laws/stat/rsc-1985-c-c-46/latest/rsc-1985-c-c-46.html")
    );
    assert_eq!(
        url::justice_laws(&first("Criminal Code, RSC 1985, c C-46"), Language::En).as_deref(),
        Some("https://laws-lois.justice.gc.ca/eng/acts/C-46/")
    );
    assert_eq!(
        url::url(&first("Immigration and Refugee Protection Regulations, SOR/2002-227"), Language::En).as_deref(),
        Some("https://www.canlii.org/en/ca/laws/regu/sor-2002-227/latest/sor-2002-227.html")
    );
    assert_eq!(
        url::url(&first("Roe v. Wade, 410 U.S. 113 (1973)"), Language::En).as_deref(),
        Some("https://www.courtlistener.com/c/U.S./410/113/")
    );
    assert_eq!(
        url::url(&first("Smith v Jones, [2019] UKSC 5"), Language::En).as_deref(),
        Some("https://caselaw.nationalarchives.gov.uk/uksc/2019/5")
    );
    assert_eq!(
        url::url(&first("Donoghue v Stevenson, [1932] AC 562 (HL)"), Language::En).as_deref(),
        Some("https://www.bailii.org/uk/cases/UKHL/1932/100.html")
    );
    assert_eq!(url::url(&first("Example v Example, [1999] AC 999 (HL)"), Language::En), None);
}

#[test]
fn html_round_trip_through_clean_extract_and_annotate() {
    let source = "<p>See <i>R&nbsp;v Jordan</i>, 2016 SCC 27 at para&nbsp;5.</p><p>Ibid.</p>";
    let cleaned = clean(source, &[Step::Html, Step::InlineWhitespace]);
    let citations = extract(&cleaned.text, &Options::default());
    let full_citations = full(&citations);
    assert_eq!(full_citations.len(), 1);
    let core = citation_annotations(&citations, Extent::Core, |citation| {
        (citation.form == Form::Full).then(|| ("<a>".to_owned(), "</a>".to_owned()))
    });
    assert_eq!(
        annotate_source(source, &cleaned, &core, Unbalanced::Skip),
        "<p>See <i>R&nbsp;v Jordan</i>, <a>2016 SCC 27</a> at para&nbsp;5.</p><p>Ibid.</p>"
    );
    let styled = citation_annotations(&citations, Extent::Full, |citation| {
        (citation.form == Form::Full).then(|| ("<a>".to_owned(), "</a>".to_owned()))
    });
    assert_eq!(annotate_source(source, &cleaned, &styled, Unbalanced::Skip), source);
    assert_eq!(
        annotate_source(source, &cleaned, &styled, Unbalanced::Wrap),
        "<p>See <i><a>R&nbsp;v Jordan</a></i><a>, 2016 SCC 27 at para&nbsp;5</a>.</p><p>Ibid.</p>"
    );
    let plain = annotate(&cleaned.text, &core);
    assert!(plain.contains("<a>2016 SCC 27</a>"), "{plain}");
}

#[test]
fn short_form_disambiguates_using_work_last_page_extents() {
    let text = "Alpha Co. v. Beta Co., 324 U.S. 515 (1945). Gamma Co. v. Delta Co., 324 U.S. 581 (1945). See 324 U.S. at 604.";
    let without = extract(text, &Options::default());
    assert_eq!(without[2].form, Form::Short);
    assert_eq!(without[2].antecedent, None);
    let options = Options {
        extents: vec![legal_citations::Extent {
            key: without[0].key.clone().expect("full key"),
            last_page: Some(580),
            ..Default::default()
        }],
        ..Default::default()
    };
    let with = extract(text, &options);
    assert_eq!(with[2].antecedent, Some(1));
}

#[test]
fn us_short_form_matches_in_re_style_and_case_suffix() {
    let in_re = extract(
        "In re Campbell, 59 V.I. 701 (V.I. 2013). In re Gonzalez, 59 V.I. 710 (V.I. 2013). Later, In re Campbell, 59 V.I. at 716.",
        &Options::default(),
    );
    assert_eq!(in_re[2].form, Form::Short);
    assert_eq!(in_re[2].antecedent, Some(0));

    let suffixed = extract(
        "Alpha Co. v. SEC, 324 U.S. 515 (1945); Colorado Interstate Gas Co. v. FPC, 324 U.S. 581 (1945). Colorado Interstate Gas Co. case, 324 U.S. at 589.",
        &Options::default(),
    );
    assert_eq!(suffixed[2].form, Form::Short);
    assert_eq!(suffixed[2].antecedent, Some(1));
}

#[test]
fn ibid_accepts_parallel_group_pages_and_non_page_pinpoints() {
    let parallel_pin = extract(
        "Disciplinary Counsel v. Motylinski, 134 Ohio St. 3d 562, 2012-Ohio-5779, 983 N.E.2d 1314 (2012). Id. at 1317.",
        &Options::default(),
    );
    let parallel_ibid = parallel_pin.last().expect("ibid");
    assert_eq!(parallel_ibid.form, Form::Ibid);
    assert_eq!(parallel_ibid.antecedent, Some(0));

    let footnote_pin = extract(
        "Shamrock Oil & Gas Corp. v. Sheets, 313 U.S. 100 (1941). Ibid., n. 2.",
        &Options::default(),
    );
    assert_eq!(footnote_pin[1].form, Form::Ibid);
    assert_eq!(footnote_pin[1].antecedent, Some(0));

    let para_pin = extract(
        "Garcia v. Gillette, 2014-Ohio-1868, 2014 WL 1800429. Id. at ¶ 24.",
        &Options::default(),
    );
    let para_ibid = para_pin.last().expect("ibid");
    assert_eq!(para_ibid.form, Form::Ibid);
    assert_eq!(para_ibid.antecedent, Some(0));

    let reporter_para = extract(
        "Vineberg v. Bissonnette, 548 F.3d 50 (1st Cir. 2008). Id. ¶ 6.",
        &Options::default(),
    );
    assert_eq!(reporter_para[1].form, Form::Ibid);
    assert_eq!(reporter_para[1].pinpoints[0].kind, legal_citations::PinpointKind::Paragraph);
    assert_eq!(reporter_para[1].antecedent, Some(reporter_para[0].index));

    let reporter_page = extract(
        "Vineberg v. Bissonnette, 548 F.3d 50 (1st Cir. 2008). Id. at 6.",
        &Options::default(),
    );
    assert_eq!(reporter_page[1].pinpoints[0].kind, legal_citations::PinpointKind::Page);
    assert_eq!(reporter_page[1].antecedent, None);

    let reporter_sec = extract(
        "Downer v. Aquamarine Operators, Inc., 701 S.W.2d 238 (Tex. 1985). Id. § 74.351(a).",
        &Options::default(),
    );
    assert_eq!(reporter_sec[1].form, Form::Ibid);
    assert_eq!(reporter_sec[1].antecedent, None);
}

#[test]
fn unnumbered_footnotes_do_not_defer_later_body_citations() {
    let header = "This disposition is not for publication.";
    let body = "United States v. Lot 4, 904 F.2d 487 (9th Cir. 1990).";
    let note1 = "See Lot 4, 904 F.2d at 491.";
    let text = format!("{header}\n\n{body}\n\n{note1}");
    let n1_start = header.len() + 2 + body.len() + 2;
    let extracted = legal_citations::api::call_value(
        "extract",
        serde_json::json!({
            "text": text,
            "options": {
                "resolve": true,
                "notes": [
                    {"number": u32::MAX, "sequence": u32::MAX, "start": 0, "end": header.len()},
                    {"number": 1, "sequence": 0, "start": n1_start, "end": text.len()}
                ]
            }
        }),
    )
    .unwrap();
    assert_eq!(extracted["resolutions"][0]["antecedent"], 0, "{extracted}");
}

#[test]
fn ibid_after_quoted_prose_in_footnote_ignores_prose_and_preserves_named_ibid() {
    let olano = "United States v. Olano, 507 U.S. 725, 113 S.Ct. 1770 (1993). Rather, \"the phrase 'error or defect' is more simply read as 'error.' \" Id.";
    let res_olano = legal_citations::api::call_value(
        "extract",
        serde_json::json!({
            "text": olano,
            "options": {"resolve": true, "notes": [{"number": 1, "sequence": 0, "start": 0, "end": olano.len()}]}
        }),
    )
    .unwrap();
    let olano_ibid = res_olano["resolutions"].as_array().unwrap().last().unwrap();
    assert_eq!(olano_ibid["antecedent"], 0, "{res_olano}");

    let monroe = "Monroe v. Pape, 365 U.S. 167, 81 S.Ct. 473 (1961), holding that an officer acts \"under color of law\" even when state law did not authorize his action, id. at 183.";
    let res_monroe = legal_citations::api::call_value(
        "extract",
        serde_json::json!({
            "text": monroe,
            "options": {"resolve": true, "notes": [{"number": 2, "sequence": 0, "start": 0, "end": monroe.len()}]}
        }),
    )
    .unwrap();
    let monroe_ibid = res_monroe["resolutions"].as_array().unwrap().last().unwrap();
    assert_eq!(monroe_ibid["antecedent"], 0, "{res_monroe}");

    let note1 = "Delgamuukw v British Columbia, [1997] 3 SCR 1010 [Delgamuukw]; R v Jordan, 2016 SCC 27.";
    let note2 = "Delgamuukw, ibid at para 165.";
    let named = format!("{note1}\n\n{note2}");
    let res_named = legal_citations::api::call_value(
        "extract",
        serde_json::json!({
            "text": named,
            "options": {"resolve": true, "notes": [
                {"number": 3, "sequence": 0, "start": 0, "end": note1.len()},
                {"number": 4, "sequence": 0, "start": note1.len() + 2, "end": named.len()}
            ]}
        }),
    )
    .unwrap();
    assert_eq!(res_named["resolutions"][0]["antecedent"], 0, "{res_named}");
    assert_eq!(res_named["resolutions"][0]["reason"], "ibid_named", "{res_named}");
}

#[test]
fn abbreviation_periods_do_not_truncate_supra_case_names() {
    let ware = extract(
        "Confectionary & Tobacco Drivers and Ware. U. v. NLRB, 312 F.2d 108 (2d Cir. 1963). See Confectionary & Tobacco Drivers and Ware. U., supra, at 112.",
        &Options::default(),
    );
    assert_eq!(ware[1].form, Form::Supra);
    assert_eq!(
        ware[1].short_name.as_deref(),
        Some("Confectionary & Tobacco Drivers and Ware. U.")
    );
    assert_eq!(ware[1].antecedent, Some(0));

    let bluefield = extract(
        "Bluefield Co. v. Pub. Serv. Comm., 262 U.S. 679 (1923). Bluefield Co. v. Pub. Serv. Comm., supra, 691-692.",
        &Options::default(),
    );
    assert_eq!(bluefield[1].form, Form::Supra);
    assert_eq!(
        bluefield[1].short_name.as_deref(),
        Some("Bluefield Co. v. Pub. Serv. Comm.")
    );
    assert_eq!(bluefield[1].antecedent, Some(0));
}

#[test]
fn parallel_short_forms_inherit_antecedent_across_reporters() {
    let hunt = extract(
        "Other v. State, 97 S.Ct. 100 (1977). Hunt v. Washington Apple Comm'n, 432 U.S. 333, 97 S.Ct. 2434 (1977). Hunt, 432 U.S. at 350, 97 S.Ct. at 2445. Hunt, 432 U.S., at 347, [97 S.Ct., at 2443].",
        &Options::default(),
    );
    assert_eq!(hunt[4].form, Form::Short);
    assert_eq!(hunt[4].antecedent, Some(1));
    assert_eq!(hunt[6].form, Form::Short);
    assert_eq!(hunt[6].antecedent, Some(1));

    let montana = extract(
        "Montana v. United States, 440 U.S. 147, 59 L. Ed. 2d 210 (1979). Montana v. United States, 440 U.S. at 153, 99 S. Ct. at 973.",
        &Options::default(),
    );
    let par_sct = montana.last().expect("99 S. Ct.");
    assert_eq!(par_sct.form, Form::Short);
    assert_eq!(par_sct.antecedent, Some(0));

    // Two comma-separated short cites in the same reporter series never inherit.
    let same_series = extract(
        "Roe v. Wade, 410 U.S. 113 (1973). 410 U.S. at 153, 412 U.S. at 200.",
        &Options::default(),
    );
    assert_eq!(same_series[2].form, Form::Short);
    assert_eq!(same_series[2].antecedent, None);
}

#[test]
fn out_of_order_footnote_numbers_do_not_invert_body_citation_order() {
    let n5 = "Preliminary footnote five.";
    let body_full = "United States v. Brandao, 448 F.Supp.2d 311 (D.Mass. 2006). United States v. Marino, 277 F.3d 11 (1st Cir. 2002).";
    let n1 = "First footnote.";
    let body_short_marino = "Marino, 277 F.3d at 33.";
    let n3 = "Third footnote.";
    let body_short_brandao = "Brandao, 448 F.Supp.2d at 317.";
    let parts = [n5, body_full, n1, body_short_marino, n3, body_short_brandao];
    let text = parts.join("\n\n");
    let mut off = 0usize;
    let mut spans = Vec::new();
    for p in parts {
        spans.push((off, off + p.len()));
        off += p.len() + 2;
    }
    let extracted = legal_citations::api::call_value(
        "extract",
        serde_json::json!({
            "text": text,
            "options": {
                "resolve": true,
                "notes": [
                    {"number": 5, "sequence": 0, "start": spans[0].0, "end": spans[0].1},
                    {"number": 1, "sequence": 0, "start": spans[2].0, "end": spans[2].1},
                    {"number": 3, "sequence": 0, "start": spans[4].0, "end": spans[4].1}
                ]
            }
        }),
    )
    .unwrap();
    assert_eq!(extracted["resolutions"][0]["antecedent"], 1, "{extracted}");
    assert_eq!(extracted["resolutions"][1]["antecedent"], 0, "{extracted}");
}

#[test]
fn authority_clustering_brackets_divisions_and_legislation_boundaries() {
    // Bracketed parallel English Report with `per <Judge>` joins its nominate report.
    let br = extract("See Smith v Jones (1860) 2 El & El 695 at 702 per Cockburn CJ [121 ER 261 at 264].", &Options::default());
    assert_eq!(authorities(&br).len(), 1, "{:?}", authorities(&br));

    // Neutral citation with and without division suffix cluster when they share the case style.
    let div = extract("See Smith v Jones [2021] EWHC 798 (Ch) and later Smith v Jones [2021] EWHC 798.", &Options::default());
    assert_eq!(authorities(&div).len(), 1, "{:?}", authorities(&div));

    // Yearless statute clusters with its whole-statute counterpart, NOT with a single code section,
    // and Regulations under an Act stay separate from the parent Act.
    let leg = extract(
        "The State Immunity Act (\"SIA\") applies; see State Immunity Act, RSC 1985, c S-18. \
         The National Labor Relations Act (NLRA) is codified in part at National Labor Relations Act, 29 U.S.C. § 158(d). \
         The Competition Act (Chapter 50B) differs from Competition Act (Chapter 50B) Competition (Fees) Regulations 2007.",
        &Options::default(),
    );
    let groups = authorities(&leg);
    let cluster_of = |needle: &str| {
        let idx = leg.iter().find(|c| c.full_span.text.contains(needle)).unwrap().index;
        groups.iter().position(|g| g.contains(&idx))
    };
    assert_eq!(cluster_of("SIA"), cluster_of("RSC 1985, c S-18"));
    assert_ne!(cluster_of("NLRA"), cluster_of("29 U.S.C. § 158(d)"));
    assert_ne!(cluster_of("Chapter 50B)"), cluster_of("Fees) Regulations 2007"));
}

#[test]
fn resolution_guards_inline_acronyms_amendments_and_reference_origins() {
    // Pinpointless inline acronym (`AIA`) does not hijack `Id.` from the preceding case.
    let aia = extract(
        "The Anti-Injunction Act (\"AIA\") applies. Mey v. Pintas, 2024 WL 2814701, at *5 (N.D.W. Va. May 17, 2024). \
         Although limited by the AIA, the court granted relief. Id.",
        &Options::default(),
    );
    let id_cite = aia.iter().find(|c| c.form == Form::Ibid).unwrap();
    let mey_idx = aia.iter().find(|c| c.span.text.contains("2814701")).unwrap().index;
    assert_eq!(id_cite.antecedent, Some(mey_idx));

    // Exact base-title match disambiguates the principal Act from its Amendment Act.
    let both = extract(
        "See Criminal Procedure Act 2009 (Vic) and Criminal Procedure (Amendment) Act 2012 (Vic). \
         Section 12 of the Criminal Procedure Act governs.",
        &Options::default(),
    );
    let principal = both.iter().find(|c| c.span.text.contains("2009")).unwrap().index;
    let ref_both = both.iter().find(|c| c.form == Form::Reference).unwrap();
    assert_eq!(ref_both.antecedent, Some(principal));

    // A note-number supra naming a different author in a container-supra footnote never resolves to the earlier chapter.
    let n1 = "Marc Hertogh, A Heuristic Model, in 2 Yearbook 63 (Linda Reif ed., 1998).";
    let n2 = "Barbara Tigerstrom, Economic Rights, in 2 Yearbook, supra note 1, at 3.";
    let n3 = "Tigerstrom, supra note 2, at 5.";
    let full = format!("{n1}\n\n{n2}\n\n{n3}");
    let s1 = 0..n1.len();
    let s2 = (s1.end + 2)..(s1.end + 2 + n2.len());
    let s3 = (s2.end + 2)..(s2.end + 2 + n3.len());
    let res = legal_citations::api::call_value(
        "extract",
        serde_json::json!({
            "text": full,
            "options": {
                "resolve": true,
                "notes": [
                    {"number": 1, "sequence": 0, "start": s1.start, "end": s1.end},
                    {"number": 2, "sequence": 0, "start": s2.start, "end": s2.end},
                    {"number": 3, "sequence": 0, "start": s3.start, "end": s3.end}
                ]
            }
        }),
    )
    .unwrap();
    let tiger = res["resolutions"].as_array().unwrap().last().unwrap();
    assert!(tiger["antecedent"].is_null(), "{res}");
}
