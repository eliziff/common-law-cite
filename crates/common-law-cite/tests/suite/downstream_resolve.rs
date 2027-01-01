use super::downstream_common::*;
use common_law_cite::resolve::{authorities, reference_name, resolve, resolve_with_reasons};
use common_law_cite::{extract, Authority, Citation, Form, NoteRange, Options, Tier, UnitKind, UnitRange};
use common_law_cite_data as _;

fn jordan(i: usize, s: usize) -> Citation {
    case(i, "2016 SCC 27", s).neutral("2016", "SCC", "27").style("R v Jordan").parties("R", "Jordan").build()
}
fn oakes(i: usize, s: usize) -> Citation {
    case(i, "[1986] 1 SCR 103", s).reporter(Some("1986"), Some("1"), "SCR", "103").style("R v Oakes").parties("R", "Oakes").build()
}
fn check(citations: &[Citation], expected: &[(usize, Option<usize>, &'static str)]) {
    let res = resolve_with_reasons(citations);
    for &(idx, ant, reason) in expected {
        let r = res.iter().find(|r| r.index == idx).expect("resolution");
        assert_eq!((r.antecedent, r.reason), (ant, reason));
    }
}
fn unknown(i: usize, s: usize) -> Citation { cite(i, Form::Unknown, Authority::Unknown, "§ 1983", s).build() }
fn reference(i: usize, name: &str, s: usize) -> Citation {
    let mut c = cite(i, Form::Reference, Authority::Unknown, &format!("{name} at para 12"), s).build();
    c.short_name = Some(name.into());
    c
}
fn f3d(i: usize, page: &str, s: usize, style: Option<&str>) -> Citation {
    let b = case(i, &format!("123 F.3d {page}"), s).reporter(None, Some("123"), "F.3d", page);
    match style { Some(st) => b.style(st), None => b }.build()
}
fn short(i: usize, pin: &str, s: usize, name: Option<&str>) -> Citation {
    let mut c = cite(i, Form::Short, Authority::Case, &format!("123 F.3d at {pin}"), s)
        .reporter(None, Some("123"), "F.3d", pin).build();
    c.short_name = name.map(Into::into);
    c
}
fn keyed(mut c: Citation, key: &str) -> Citation {
    c.key = Some(key.into());
    c
}
fn api_notes(text: &str, notes: Vec<NoteRange>) -> common_law_cite::api::ExtractResponse {
    common_law_cite::api::extract(&common_law_cite::api::ExtractRequest {
        text: text.to_owned(),
        options: Options { notes: Some(notes), resolve: true, ..Options::default() },
        offset_unit: common_law_cite::OffsetUnit::Byte,
    }).unwrap()
}

#[test]
fn synthetic_resolution_and_clustering() {
    let mut p0 = jordan(0, 20);
    let mut p1 = case(1, "[2016] 1 SCR 631", 40).reporter(Some("2016"), Some("1"), "SCR", "631").build();
    (p0.parallel_group, p1.parallel_group) = (Some(0), Some(0));
    let amb = case(1, "2019 ONCA 1", 40).neutral("2019", "ONCA", "1").style("Jordan v Smith").parties("Jordan", "Smith").build();
    let exp = case(0, "2019 ONCA 1", 10).neutral("2019", "ONCA", "1").style("Smith v Ontario").explicit("Smith").build();
    let exp2 = case(1, "2019 ONCA 2", 40).neutral("2019", "ONCA", "2").style("Smith Estate v Jones").build();
    let acc = case(0, "2019 QCCA 1", 10).neutral("2019", "QCCA", "1")
        .style("Québec (Procureur général) c. Éditions Écosociété Inc.").explicit("Éditions Écosociété").build();
    let ch = cite(0, Form::Full, Authority::Constitution, "Part I of the Constitution Act, 1982", 40)
        .style("Canadian Charter of Rights and Freedoms").explicit("Charter").build();

    check(&[jordan(0, 20), ibid(1, 100), ibid(2, 200)], &[(1, Some(0), "ibid_previous"), (2, Some(0), "ibid_previous")]);
    check(&[jordan(0, 20), unknown(1, 100), ibid(2, 200), ibid(3, 300)],
        &[(1, None, "unknown_form"), (2, None, "ibid_after_unresolved"), (3, None, "ibid_after_unresolved")]);
    check(&[ibid(0, 0)], &[(0, None, "ibid_no_previous")]);
    check(&[p0, p1, ibid(2, 100)], &[(2, Some(0), "ibid_previous")]);
    check(&[jordan(0, 10), oakes(1, 40), supra(2, Some("Oakes"), None, 100)], &[(2, Some(1), "name_only")]);
    check(&[jordan(0, 10), amb, supra(2, Some("Jordan"), None, 100)], &[(2, None, "ambiguous_name")]);
    check(&[exp, exp2, supra(2, Some("Smith"), None, 100)], &[(2, Some(0), "name_only")]);
    check(&[jordan(0, 10), supra(1, Some("R"), None, 100)], &[(1, None, "no_match")]);
    check(&[jordan(0, 10), supra(1, None, None, 100)], &[(1, None, "no_hint")]);
    check(&[acc, reference(1, "editions ecosociete", 100)], &[(1, Some(0), "name_only")]);
    check(&[jordan(0, 10), oakes(1, 40), reference(2, "Jordan", 100)], &[(2, Some(0), "name_only")]);
    check(&[ch, reference(1, "Charter", 200)], &[(1, Some(0), "name_only")]);
    check(&[reference(0, "Jordan", 0), jordan(1, 100)], &[(0, None, "no_match")]);
    check(&[f3d(0, "400", 20, Some("Smith v Jones")), short(1, "456", 100, None)], &[(1, Some(0), "short_reporter")]);
    check(&[f3d(0, "500", 20, Some("Smith v Jones")), short(1, "456", 100, None)], &[(1, None, "short_no_match")]);
    check(&[f3d(0, "400", 20, Some("Smith v Jones")), f3d(1, "420", 60, Some("Brown v Board")),
        short(2, "456", 100, Some("Brown")), short(3, "456", 120, None)],
        &[(2, Some(1), "short_name"), (3, None, "short_ambiguous")]);

    let mut in_place = vec![jordan(0, 10), ibid(1, 100), supra(2, Some("Jordan"), None, 200)];
    resolve(&mut in_place);
    assert_eq!((in_place[0].antecedent, in_place[1].antecedent, in_place[2].antecedent, in_place[2].authority_index()),
        (None, Some(0), Some(0), 0));

    let mut sc = cite(0, Form::Supra, Authority::Unknown, "Jordan, supra note 4", 0).build();
    for (text, exp) in [
        ("Jordan, supra note 4", Some("Jordan")), ("Hunter v Southam (n 4)", Some("Hunter v Southam")),
        ("supra note 4", None),
    ] {
        sc.extent.text = text.into();
        assert_eq!(reference_name(&sc).as_deref(), exp);
    }

    let mut cl = vec![
        keyed(jordan(0, 10), "2:neutral:2016:scc:27"), keyed(oakes(1, 40), "2:reporter:scr:1986:1:103"),
        ibid(2, 100), supra(3, Some("Jordan"), None, 200), unknown(4, 300), ibid(5, 400),
    ];
    resolve(&mut cl);
    assert_eq!(authorities(&cl), vec![vec![0, 3], vec![1, 2]]);

    let n = |i, pg| {
        let mut c = keyed(case(i, "2015 SCC 5", 0).neutral("2015", "SCC", "5").build(), "2:neutral:2015:scc:5");
        c.parallel_group = pg;
        c
    };
    let r = |i, pg| {
        let mut c = keyed(case(i, "[2015] 1 SCR 331", 0).reporter(Some("2015"), Some("1"), "SCR", "331").build(),
            "2:reporter:scr:2015:1:331");
        c.parallel_group = pg;
        c
    };
    assert_eq!(
        authorities(&[n(0, Some(0)), r(1, Some(0)), r(2, None), keyed(jordan(3, 0), "2:neutral:2016:scc:27"), n(4, None)]),
        vec![vec![0, 1, 2, 4], vec![3]]);
    let (f0, s1) = (n(0, None), r(1, None));
    let (mut t2, mut f3) = (s1.clone(), f0.clone());
    (t2.index, t2.parallel_group, f3.index, f3.parallel_group) = (2, Some(2), 3, Some(2));
    assert_eq!(authorities(&[f0, s1, t2, f3]), vec![vec![0, 1, 2, 3]]);
    assert_eq!(authorities(&[
            case(0, "2015 SCC 5", 0).neutral("2015", "SCC", "5").court("scc").build(),
            case(1, "2015 CSC 5", 40).neutral("2015", "CSC", "5").court("scc").build(),
            case(2, "2015 SCC 6", 80).neutral("2015", "SCC", "6").court("scc").build(),
        ]), vec![vec![0, 1], vec![2]]);
    assert_eq!(resolve_with_reasons(&[jordan(0, 10), ibid(1, 50), supra(2, Some("Jordan"), None, 90), unknown(3, 120)])
            .iter().map(|r| r.index).collect::<Vec<_>>(), vec![1, 2, 3]);
}

#[test]
fn notes_authority_lists_and_source_parts() {
    let lst = "Smith v. Jones, 500 U.S. 1 (1991).\n\nId. at 3.";
    let opts = Options {
        resolve: true, units: Some(vec![UnitRange { start: 0, end: lst.find("Id.").unwrap(), kind: UnitKind::AuthorityList }]),
        ..Default::default()
    };
    assert_eq!(first_ant(&extract(lst, &opts), Form::Ibid), None);
    assert!(!extract(lst, &Options { skip_authority_lists: true, ..opts }).iter().any(|c| c.form == Form::Full));

    let toa = "iii TABLE OF AUTHORITIES\nCases\nSmith v. Jones, 500 U.S. 1 (1991) ...... 4\n\
        STATEMENT OF JURISDICTION\nArgument follows.\nDoe v. Roe, 600 U.S. 2 (2000). Id. at 5.\n500 U.S. at 3.\n";
    let mopts = Options { resolve: true, detection_tier: Tier::Moderate, resolution_tier: Tier::Moderate, ..Default::default() };
    let out = extract(toa, &mopts);
    assert_eq!(first_ant(&out, Form::Ibid), Some(by_span(&out, "600 U.S. 2").index));
    assert_eq!(out.iter().find(|c| c.form == Form::Short && c.core().text.contains("500 U.S.")).unwrap().antecedent,
        Some(by_span(&out, "500 U.S. 1").index));
    let skip = extract(toa, &Options { skip_authority_lists: true, ..mopts });
    assert!(!skip.iter().any(|c| c.core().text == "500 U.S. 1") && first_ant(&skip, Form::Short).is_none());

    let r1 = ext_api("ca", "One.1 Two.2 Three.3 Four.4\n\n1 Reed v Hart, 2018 SCC 1.\n\n\
        2 Reed, supra note 1. See Anne Brown, Open Books, LAW REVIEW, Mar. 31, 2006, at 79 \
        [hereinafter Brown, Open Books].\n\n3 Brown, Open Books, supra note 2, at 83.\n\n\
        4 State Code, art. 19(2), see Green v. Board, Filing on Jurisdiction, 1 May 2025 \
        (hereafter, \"Filing on Jurisdiction\"); Reply to the Filing on Jurisdiction, 3 May 2025 (hereafter \"Response\").\n\n\
        5 Filing on Jurisdiction, supra note 4.", Tier::Safe, false);
    let src = |note: &str| {
        let c = by_span(&r1.citations, note);
        &r1.source_parts[r1.resolutions.iter().find(|r| r.index == c.index).unwrap().source_part.expect(note)].text
    };
    assert!(src("supra note 2").starts_with("See Anne Brown") && src("supra note 4").starts_with("see Green"));

    let r2 = ext_api("ca", "One.1 Two.2 Three.3 Four.4\n\n\
        1 Anne Gray, The cost of ledgers, available at https://example.com/books [hereinafter Gray, Open Books].\n\n\
        2 Bob Jones, Open books, available at https://example.com/other.\n\n\
        3 Gray, Open Books, supra note 2.\n\n4 G r a y, O p e n B o o k s, supra note 2.", Tier::Safe, false);
    let names: Vec<_> = r2.citations.iter().filter(|c| c.form == Form::Supra).map(|c| {
        assert_eq!(r2.resolutions.iter().find(|r| r.index == c.index).unwrap().url.as_deref(),
            Some("https://example.com/books"));
        style_of(c).unwrap()
    }).collect();
    assert_eq!(names, ["Gray, Open Books", "G r a y, O p e n B o o k s"]);

    let ea = |text: &str, notes| first_ant(&extract(text, &Options { notes, ..Default::default() }), Form::Supra);
    let auto = "An issue.1 A result.2\n\n1 Reed v Linden, 2018 SCC 1.\n\n2 Supra note 1.";
    assert!(ea(auto, None).is_some() && ea(auto, Some(vec![])).is_none());
    assert!(ea("[1] Reed v Linden, 2018 SCC 1.\n\n[2] Supra note 1.", None).is_none());

    let bp = "In R v Oakes [Oakes], the test applies.";
    let np = format!("{bp} Later in R v Jordan, 2016 SCC 27 [Jordan]. This follows. Ibid.\n\n\
        LIST OF AUTHORITIES\nHaig v. Canada, [1993] 2 SCR 995\n");
    let (n1s, n1t) = (np.len(), "R v Oakes, [1986] 1 SCR 103 [Oakes]; Haig v. Canada, [1993] 2 SCR 995. Ibid.");
    let anc = extract(&format!("{np}{n1t}"), &Options {
        resolve: true,
        notes: Some(vec![NoteRange { number: 1, start: n1s, end: n1s + n1t.len(), sequence: 0, anchor: Some(bp.len()) }]),
        ..Default::default()
    });
    assert_eq!(anc.iter().find(|c| c.form == Form::Ibid && c.core().start < n1s).unwrap().antecedent,
        Some(by_span(&anc, "2016 SCC 27").index));

    let doc_b1 = "Body text.1\nSecond point.2\n\n\
        1. Regulation (EU) 2016/679 (General Data Protection Regulation).\n\
        2. Article 29 Working Party, \u{201c}Guidelines on transparency under Regulation 2016/679\u{201d} WP260 \
        (hereinafter \u{201c}Transparency\u{201d}), p. 24.\n\
        3. Article 29 Working Party, \u{201c}Transparency\u{201d}, supra note 2, p. 24.";
    let (n1, n2, n3) = (doc_b1.find("1. ").unwrap(), doc_b1.find("2. ").unwrap(), doc_b1.find("3. ").unwrap());
    let resp = api_notes(doc_b1, vec![
        NoteRange { number: 1, sequence: 0, start: n1, end: n2 - 1, anchor: Some(doc_b1.find("1\n").unwrap()) },
        NoteRange { number: 2, sequence: 0, start: n2, end: n3 - 1, anchor: Some(doc_b1.find("2\n").unwrap()) },
        NoteRange { number: 3, sequence: 0, start: n3, end: doc_b1.len(), anchor: None }]);
    let sup = resp.citations.iter().find(|c| c.form == Form::Supra).expect("supra");
    assert_ne!(resp.resolutions.iter().find(|r| r.index == sup.index).unwrap().antecedent,
        resp.citations.iter().find(|c| c.core().text.contains("2016/679") && c.core().start < n2).map(|c| c.index));

    let doc_a = "The Environmental Protection Act 1996.\u{00b9}\n\n1. Act No 11 of 1996.\n\n\
        Later, the Environmental Protection Act 1996 applies.";
    let ra = api_notes(doc_a, vec![NoteRange {
        number: 1, sequence: 0, start: doc_a.find("1. ").unwrap(),
        end: doc_a.find("\n\nLater").unwrap(), anchor: Some(doc_a.find('\u{00b9}').unwrap()),
    }]);
    let epa = ra.citations.iter().find(|c| c.core().text.contains("Environmental Protection Act 1996")).unwrap().index;
    let act_no = ra.citations.iter().find(|c| c.core().text.contains("Act No 11 of 1996")).unwrap().index;
    assert!(ra.authorities.iter().any(|cl| cl.contains(&epa) && cl.contains(&act_no)));
}

#[test]
fn resolve_fixture_suite() { run_fixtures(include_str!("fixtures/resolve.json")); }

#[test]
fn unseen_entity_generalization_invariance() {
    // 1. Unseen case style + parallel neutral/reporter + explicit short form + ibid + URL.
    let case_doc = "In Kestrel Holdings Ltd v. Marigold Logistics Corp, 2024 SCC 19, [2024] 2 SCR 411 [Kestrel], \
        the appeal succeeded. In Kestrel at para. 14, the court applied the test. Ibid. at para. 19.";
    let cr = ext_api("ca", case_doc, Tier::Safe, false);
    let scc = by_span(&cr.citations, "2024 SCC 19");
    let scr = by_span(&cr.citations, "[2024] 2 SCR 411");
    assert_eq!(scc.parallel_group, scr.parallel_group);
    assert!(scc.parallel_group.is_some());
    assert!(cr.authorities.iter().any(|cl| cl.contains(&scc.index) && cl.contains(&scr.index)));
    let ibid_c = cr.citations.iter().find(|c| c.form == Form::Ibid).expect("ibid");
    assert_eq!(cr.resolutions.iter().find(|r| r.index == ibid_c.index).and_then(|r| r.antecedent), Some(scc.index));
    assert_eq!(common_law_cite::url::url(scc, common_law_cite::format::Language::En).as_deref(),
        Some("https://www.canlii.org/en/ca/scc/doc/2024/2024scc19/2024scc19.html"));

    // 2. Unseen state-prefixed statute inversion, possessive country stripping, and unseen acronym resolution.
    let leg_doc = "Under the Valoria State Maritime Safety Act 2019, s. 3 applies. \
        The Maritime Safety Act of Valoria State 2019 governs shipping. \
        Under Australia's Orbital Telemetry Act 2021 (OTA), s. 4 applies. Later, s. 9 of the OTA governs.";
    let lr = ext_api("au", leg_doc, Tier::Safe, false);
    let s1 = lr.citations.iter().find(|c| c.extent.text.contains("Valoria State Maritime Safety Act")).expect("valoria 1");
    let s2 = lr.citations.iter().find(|c| c.extent.text.contains("Maritime Safety Act of Valoria State")).expect("valoria 2");
    assert!(lr.authorities.iter().any(|cl| cl.contains(&s1.index) && cl.contains(&s2.index)),
        "unseen state-prefix inversion should cluster: {:?}", lr.authorities);
    let ota_full = lr.citations.iter().find(|c| c.extent.text.contains("Orbital Telemetry Act 2021")).expect("ota full");
    assert!(!ota_full.extent.text.starts_with("Australia"), "possessive country should be stripped: {:?}", ota_full.extent.text);
    let ota_ref = lr.citations.iter().find(|c| c.core().text.contains("OTA") && c.form != Form::Full).expect("ota ref");
    assert_eq!(lr.resolutions.iter().find(|r| r.index == ota_ref.index).and_then(|r| r.antecedent), Some(ota_full.index));

    // 3. Unseen book with co-author initial stripping in supra resolution.
    let book_doc = "Point one.1 Point two.2\n\n\
        1. J. Halvorsen and Z. Kowalski, Modern Orbital Commerce (Oxford: Oxford University Press, 2022) at 114.\n\n\
        2. Halvorsen and Kowalski, supra note 1, at 120.";
    let (n1, n2) = (book_doc.find("1. ").unwrap(), book_doc.find("2. ").unwrap());
    let br = api_notes(book_doc, vec![
        NoteRange { number: 1, sequence: 0, start: n1, end: n2 - 2, anchor: Some(book_doc.find("1 ").unwrap()) },
        NoteRange { number: 2, sequence: 0, start: n2, end: book_doc.len(), anchor: Some(book_doc.find("2\n").unwrap()) },
    ]);
    let sup = br.citations.iter().find(|c| c.form == Form::Supra).expect("book supra");
    let res = br.resolutions.iter().find(|r| r.index == sup.index).expect("book res");
    assert!(res.antecedent.is_some() || res.source_part.is_some(), "unseen book co-author supra should resolve: {res:?}");

    // 4. Unseen footnote-anchored numbered statute clusters via anchor_title without memorized titles.
    let anc_doc = "The Coastal Aquaculture Act 2018.\u{00b9}\n\n1. Act No 42 of 2018.\n\n\
        Later, the Coastal Aquaculture Act 2018 applies.";
    let ar = api_notes(anc_doc, vec![NoteRange {
        number: 1, sequence: 0, start: anc_doc.find("1. ").unwrap(),
        end: anc_doc.find("\n\nLater").unwrap(), anchor: Some(anc_doc.find('\u{00b9}').unwrap()),
    }]);
    let caa = ar.citations.iter().find(|c| c.core().text.contains("Coastal Aquaculture Act 2018")).expect("caa").index;
    let num = ar.citations.iter().find(|c| c.core().text.contains("Act No 42 of 2018")).expect("act 42").index;
    assert!(ar.authorities.iter().any(|cl| cl.contains(&caa) && cl.contains(&num)));

    // 5. Split-bracket OCR year repair requires `ocr_repairs: true`.
    let ocr_text = "See R. v. Chan Ta Hoi [1 9861 H.K.L.R. 1189.";
    let ocr_on = extract(ocr_text, &Options { ocr_repairs: true, ..Default::default() });
    assert_eq!(ocr_on[0].core().text, "[1 9861 H.K.L.R. 1189");
    assert_eq!(ocr_on[0].name.as_ref().map(|s| s.text.as_str()), Some("R. v. Chan Ta Hoi"));
    assert_eq!(ocr_on[0].fields.year.as_deref(), Some("1986"));
}
