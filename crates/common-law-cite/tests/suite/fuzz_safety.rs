use common_law_cite_data as _;

use common_law_cite::{extract, format, source, Options};

#[test]
fn arbitrary_unicode_and_broken_punctuation_never_panic() {
    let nasty_inputs = [
        "", " \t\n\r\u{00a0}\u{200b}\u{feff}", "(((([[[[{{{{“““\"\"\"'''''",
        ")))) ]]]] }}}} ””” \"\"\" ;;; ::: ...",
        "R. v. 💀, [2020] 1 SCR 100 at paras 1–999999999999999999999999999999;",
        "Été à Québec c. Société d’État, 2020 QCCA 123 (CanLII) [« Court »], online: <https://example.com/a\u{200b}b>",
        "123 F.3d at 456 (citing Id. at § 1983(a)(b)(c) and supra note 99999999999999999999);",
        &"(".repeat(300),
        &"2016 SCC 27; ".repeat(80),
        "Cap 99999Z, 2020 Rev Ed, s 1(2)(a)-(z); 2016 (4) SA 1 (CC) [1]-[9999999999]",
    ];
    for input in nasty_inputs {
        let citations = extract(input, &Options::default());
        for citation in &citations {
            assert!(input.is_char_boundary(citation.span.start));
            assert!(input.is_char_boundary(citation.span.end));
            assert!(citation.span.start <= citation.span.end);
            assert!(citation.span.end <= input.len());
            assert!(input.is_char_boundary(citation.full_span.start));
            assert!(input.is_char_boundary(citation.full_span.end));
            assert!(citation.full_span.start <= citation.full_span.end);
            assert!(citation.full_span.end <= input.len());
            let _ = format::full(citation, format::Style::default());
        }
        let split = source::split(input, true, &["ca".into()]);
        for part in &split.parts {
            assert!(input.is_char_boundary(part.start));
            assert!(input.is_char_boundary(part.end));
            assert!(part.start <= part.end && part.end <= input.len());
        }
    }
}

#[test]
fn unicode_boundary_slices_never_panic() {
    let inputs = [
        "100 F.3d 10 (1996); 100 F.3d 20 (1997). Plaintiff’s claim in 100 F.3d at 15, §\u{00a0}4.",
        "“Alpha” v. “Beta”, 2023 SCC OnLine Del 12; “Alpha”’s view, cited above, at §\u{00a0}9.",
        "Doe v. Roe, 456 SCRA 1 (Rollo at 3). Id. at 2—see “Note’s Title”, supra.",
        "Author Name\u{00a0}, Title (2020) [2020] UKSC 1; Foo v Bar\u{00a0}, [2021] 1 SCR 5.",
    ];
    for text in inputs {
        let opts = Options { resolve: true, ..Options::default() };
        let citations = extract(text, &opts);
        for c in citations {
            assert!(text.is_char_boundary(c.span.start) && text.is_char_boundary(c.span.end));
            assert!(text.is_char_boundary(c.full_span.start) && text.is_char_boundary(c.full_span.end));
        }
    }
}

#[test]
fn scratch_reuse_matches_fresh_extract_identically() {
    let repeated = "R v Jordan, 2016 SCC 27, [2016] 1 SCR 631 [Jordan]. Ibid at para 46.\n".repeat(40);
    let docs: [(&str, Options); 7] = [
        (&repeated, Options { resolve: true, ..Default::default() }),
        ("", Options { resolve: true, ..Default::default() }),
        ("Été c. Société, 2020 QCCA 123 (CanLII); Charte canadienne des droits et libertés, art. 7. Ibid.",
            Options { resolve: true, jurisdiction_priority: vec!["ca".into()], ..Default::default() }),
        ("Roe v. Wade, 410 U.S. 113, 93 S. Ct. 705 (1973). Id. at 120. 42 U.S.C. § 1983.",
            Options { resolve: true, eyecite_compat: true, ..Default::default() }),
        ("One.1 Two.2\n\n1. State v Rao, AIR 1998 SC 128; Republic Act No. 10173, s. 3.\n\n2. Rao, supra note 1, at 130.",
            Options { resolve: true, ..Default::default() }),
        ("LIST OF AUTHORITIES\nHaig v. Canada, [1993] 2 SCR 995\n\nBody: Abubakar v INEC, (2004) 5 NWLR (Pt. 865) 1; SI 2008/1769.",
            Options { resolve: true, skip_authority_lists: true, ..Default::default() }),
        ("(((([[[[💀 2016 SCC 27; Cap. 200, s. 4.", Options { resolve: true, ..Default::default() }),
    ];
    let mut shared = common_law_cite::Scratch::new();
    for (i, (doc, opts)) in docs.iter().enumerate() {
        let mut fresh = common_law_cite::Scratch::new();
        let v_shared = common_law_cite::extract_into(doc, opts, &mut shared);
        let v_fresh = common_law_cite::extract_into(doc, opts, &mut fresh);
        assert_eq!(v_shared.project_citations(), v_fresh.project_citations(), "citations drift on reused scratch doc #{i}");
        assert_eq!(v_shared.project_resolutions(), v_fresh.project_resolutions(), "resolutions drift on reused scratch doc #{i}");
        assert_eq!(v_shared.project_authorities(), v_fresh.project_authorities(), "authorities drift on reused scratch doc #{i}");
    }
}

#[test]
fn incremental_link_units_matches_single_pass_extract() {
    let paras = [
        "Voir la Loi sur les normes du travail, RLRQ, c. N-1.1 (ci-après « LNT »), art. 81.18.",
        "In R v Jordan, 2016 SCC 27, [2016] 1 S.C.R. 631 [Jordan], the Court set ceilings.",
        "Later, the Court revisited the ceiling. Ibid. at para. 105. See also Jordan at para. 46.",
        "Under O. Reg. 191/11, s. 2, 42 U.S.C. § 1983, and EU:C:2020:123, compare LNT, art. 82.",
    ];
    let opts = Options { resolve: true, ..Default::default() };
    let mut joined = String::new();
    let mut offsets = Vec::new();
    for (idx, p) in paras.iter().enumerate() {
        if idx > 0 { joined.push_str("\n\n"); }
        offsets.push(joined.len() as u32);
        joined.push_str(p);
    }
    let mut scratch = common_law_cite::Scratch::new();
    let units: Vec<_> = paras.iter().map(|p| common_law_cite::parse_stage2_into(p, &opts, &mut scratch).to_owned_unit()).collect();
    let unit_refs: Vec<_> = units.iter().zip(offsets.iter().copied()).collect();
    let inc = common_law_cite::link_units_into(&joined, &unit_refs, Some(&[]), None, &opts, &mut scratch);
    let inc_cites = inc.project_citations();
    let inc_auths = inc.project_authorities();

    let mut fresh = common_law_cite::Scratch::new();
    let one = common_law_cite::extract_into(&joined, &Options { notes: Some(Vec::new()), ..opts }, &mut fresh);
    assert_eq!(inc_cites, one.project_citations());
    assert_eq!(inc_auths, one.project_authorities());
}

#[test]
fn standalone_history_edge_and_court_paren_ibid_never_panic() {
    // Regression: outcome-only history (`leave to appeal to SCC refused`) emits a
    // targetless HistoryEdge (`to = u32::MAX`); a subsequent footnote `Ibid. (SCC)`
    // inspecting `ctx.history` must not index out of bounds.
    let n1 = "1. Smith v. Jones, 2010 ONCA 123, leave to appeal to SCC refused.";
    let n2 = "2. Ibid. (SCC) at para. 4.";
    let text = format!("{n1}\n{n2}");
    let notes = vec![
        common_law_cite::NoteRange { start: 0, end: n1.len(), number: 1, sequence: 0, anchor: None },
        common_law_cite::NoteRange { start: n1.len() + 1, end: text.len(), number: 2, sequence: 0, anchor: None },
    ];
    let cites = extract(&text, &Options { resolve: true, notes: Some(notes), ..Default::default() });
    assert!(cites.len() >= 2);
}

#[test]
fn zero_copy_view_accessors_and_key_for_text_into_match_projected() {
    use common_law_cite::key::{key_for_text, key_for_text_into};

    let mut scratch = common_law_cite::Scratch::new();
    for sample in ["R v Jordan, 2016 SCC 27", "[1999] 2 S.C.R. 817", "Charter s. 7", "not a cite"] {
        assert_eq!(key_for_text_into(sample, &mut scratch), key_for_text(sample));
    }

    let doc = "See also R. v. Jordan, 2016 SCC 27 at paras. 46-48 [Jordan], aff'd 2017 SCC 1; Canadian Charter of Rights and Freedoms, s. 7; Personal Information Protection and Electronic Documents Act, S.C. 2000, c. 5 [PIPEDA]. Cf. Jordan at para. 50.";
    let view = common_law_cite::extract_into(doc, &Options { resolve: true, notes: Some(Vec::new()), ..Default::default() }, &mut scratch);
    let projected = view.project_citations();
    assert_eq!(view.cites().len(), projected.len());
    for (rc, c) in view.cites().iter().zip(&projected) {
        assert_eq!(view.cite_signal_text(rc), c.signal.as_ref().map(|s| s.text.clone()));
        assert_eq!(view.cite_style_text(rc), c.style.as_ref().map(|s| s.text.as_str()));
        assert_eq!(view.cite_explicit_short(rc), c.explicit_short_name.as_deref());
        assert_eq!(view.cite_own_key(rc), c.key.as_deref());
    }
    assert_eq!(view.cite_history_signal(&view.cites()[0]), common_law_cite::SignalKind::Affirming);
}
