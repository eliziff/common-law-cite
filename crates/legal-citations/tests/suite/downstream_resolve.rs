// The citation engine's data (legal-citations-data): this runs the engine.
use legal_citations_data as _;
use super::downstream_common;

use downstream_common::*;
use legal_citations::resolve::{authorities, reference_name, resolve, resolve_with_reasons, Resolution};
use legal_citations::{Authority, Citation, Form, Format};

fn jordan(index: usize, start: usize) -> Citation {
    case(index, "2016 SCC 27", start)
        .neutral("2016", "SCC", "27")
        .style("R v Jordan")
        .parties("R", "Jordan")
        .build()
}

fn oakes(index: usize, start: usize) -> Citation {
    case(index, "[1986] 1 SCR 103", start)
        .reporter(Some("1986"), Some("1"), "SCR", "103")
        .style("R v Oakes")
        .parties("R", "Oakes")
        .build()
}

fn find(resolutions: &[Resolution], index: usize) -> (Option<usize>, &'static str) {
    let resolution = resolutions.iter().find(|r| r.index == index).expect("resolution");
    (resolution.antecedent, resolution.reason)
}

fn unknown(index: usize, start: usize) -> Citation {
    cite(index, Form::Unknown, Authority::Unknown, "§ 1983", start).build()
}

fn reference(index: usize, name: &str, start: usize) -> Citation {
    let mut citation = cite(index, Form::Reference, Authority::Unknown, &format!("{name} at para 12"), start).build();
    citation.short_name = Some(name.into());
    citation
}

#[test]
fn ibid_chain_without_notes() {
    let citations = vec![jordan(0, 20), ibid(1, 100), ibid(2, 200)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 1), (Some(0), "ibid_previous"));
    assert_eq!(find(&resolutions, 2), (Some(0), "ibid_previous"));
}

#[test]
fn unknown_citation_breaks_the_ibid_chain() {
    let citations = vec![jordan(0, 20), unknown(1, 100), ibid(2, 200), ibid(3, 300)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 1), (None, "unknown_form"));
    assert_eq!(find(&resolutions, 2), (None, "ibid_after_unresolved"));
    assert_eq!(find(&resolutions, 3), (None, "ibid_after_unresolved"));
}

#[test]
fn leading_ibid_has_no_antecedent() {
    let resolutions = resolve_with_reasons(&[ibid(0, 0)]);
    assert_eq!(find(&resolutions, 0), (None, "ibid_no_previous"));
}

#[test]
fn ibid_after_a_parallel_group_names_the_group() {
    let mut first = jordan(0, 20);
    first.parallel_group = Some(0);
    let mut second = case(1, "[2016] 1 SCR 631", 40)
        .reporter(Some("2016"), Some("1"), "SCR", "631")
        .build();
    second.parallel_group = Some(0);
    let citations = vec![first, second, ibid(2, 100)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 2), (Some(0), "ibid_previous"));
}














#[test]
fn supra_without_notes_matches_by_name() {
    let citations = vec![jordan(0, 10), oakes(1, 40), supra(2, Some("Oakes"), None, 100)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 2), (Some(1), "name_only"));
}

#[test]
fn supra_name_must_be_unique() {
    let other_jordan = case(1, "2019 ONCA 1", 40)
        .neutral("2019", "ONCA", "1")
        .style("Jordan v Smith")
        .parties("Jordan", "Smith")
        .build();
    let citations = vec![jordan(0, 10), other_jordan, supra(2, Some("Jordan"), None, 100)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 2), (None, "ambiguous_name"));
}

#[test]
fn explicit_short_name_wins_over_loose_matches() {
    let first = case(0, "2019 ONCA 1", 10)
        .neutral("2019", "ONCA", "1")
        .style("Smith v Ontario")
        .explicit("Smith")
        .build();
    let second = case(1, "2019 ONCA 2", 40)
        .neutral("2019", "ONCA", "2")
        .style("Smith Estate v Jones")
        .build();
    let citations = vec![first, second, supra(2, Some("Smith"), None, 100)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 2), (Some(0), "name_only"));
}

#[test]
fn crown_hint_never_matches() {
    let citations = vec![jordan(0, 10), supra(1, Some("R"), None, 100)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 1), (None, "no_match"));
}

#[test]
fn supra_without_any_hint() {
    let citations = vec![jordan(0, 10), supra(1, None, None, 100)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 1), (None, "no_hint"));
}

#[test]
fn name_matching_ignores_case_accents_and_punctuation() {
    let first = case(0, "2019 QCCA 1", 10)
        .neutral("2019", "QCCA", "1")
        .style("Québec (Procureur général) c. Éditions Écosociété Inc.")
        .explicit("Éditions Écosociété")
        .build();
    let citations = vec![first, reference(1, "editions ecosociete", 100)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 1), (Some(0), "name_only"));
}

#[test]
fn reference_resolves_to_an_earlier_case_name() {
    let citations = vec![jordan(0, 10), oakes(1, 40), reference(2, "Jordan", 100)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 2), (Some(0), "name_only"));
}

#[test]
fn reference_to_a_statute_short_name() {
    let charter = cite(0, Form::Full, Authority::Constitution, "Part I of the Constitution Act, 1982", 40)
        .style("Canadian Charter of Rights and Freedoms")
        .explicit("Charter")
        .build();
    let citations = vec![charter, reference(1, "Charter", 200)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 1), (Some(0), "name_only"));
}

#[test]
fn reference_never_looks_forward() {
    let citations = vec![reference(0, "Jordan", 0), jordan(1, 100)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 0), (None, "no_match"));
}

fn f3d(index: usize, page: &str, start: usize, style: Option<&str>) -> Citation {
    let mut builder = case(index, &format!("123 F.3d {page}"), start).reporter(None, Some("123"), "F.3d", page);
    if let Some(style) = style {
        builder = builder.style(style);
    }
    builder.build()
}

fn short(index: usize, pin: &str, start: usize, name: Option<&str>) -> Citation {
    let mut citation = cite(index, Form::Short, Authority::Case, &format!("123 F.3d at {pin}"), start)
        .reporter(None, Some("123"), "F.3d", pin)
        .build();
    citation.form = Form::Short;
    citation.short_name = name.map(Into::into);
    citation
}

#[test]
fn short_form_matches_reporter_volume_and_page() {
    let citations = vec![f3d(0, "400", 20, Some("Smith v Jones")), short(1, "456", 100, None)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 1), (Some(0), "short_reporter"));
}

#[test]
fn short_form_pin_before_first_page_does_not_match() {
    let citations = vec![f3d(0, "500", 20, Some("Smith v Jones")), short(1, "456", 100, None)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 1), (None, "short_no_match"));
}

#[test]
fn short_form_ambiguity_is_settled_by_name() {
    let citations = vec![
        f3d(0, "400", 20, Some("Smith v Jones")),
        f3d(1, "420", 60, Some("Brown v Board")),
        short(2, "456", 100, Some("Brown")),
        short(3, "456", 120, None),
    ];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(find(&resolutions, 2), (Some(1), "short_name"));
    assert_eq!(find(&resolutions, 3), (None, "short_ambiguous"));
}

#[test]
fn resolve_sets_antecedents_in_place() {
    let mut citations = vec![jordan(0, 10), ibid(1, 100), supra(2, Some("Jordan"), None, 200)];
    resolve(&mut citations);
    assert_eq!(citations[1].antecedent, Some(0));
    assert_eq!(citations[2].antecedent, Some(0));
    assert_eq!(citations[2].authority_index(), 0);
    assert_eq!(citations[0].antecedent, None);
}

#[test]
fn reference_name_falls_back_to_the_text_before_supra() {
    let mut citation = cite(0, Form::Supra, Authority::Unknown, "Jordan, supra note 4", 0).build();
    assert_eq!(reference_name(&citation).as_deref(), Some("Jordan"));
    citation.full_span.text = "Hunter v Southam (n 4)".into();
    assert_eq!(reference_name(&citation).as_deref(), Some("Hunter v Southam"));
    citation.full_span.text = "supra note 4".into();
    assert_eq!(reference_name(&citation), None);
}

fn keyed(mut citation: Citation, key: &str) -> Citation {
    citation.key = Some(key.into());
    citation
}

#[test]
fn authorities_cluster_full_citations_and_resolved_references() {
    let mut citations = vec![
        keyed(jordan(0, 10), "2:neutral:2016:scc:27"),
        keyed(oakes(1, 40), "2:reporter:scr:1986:1:103"),
        ibid(2, 100),
        supra(3, Some("Jordan"), None, 200),
        unknown(4, 300),
        ibid(5, 400),
    ];
    resolve(&mut citations);
    assert_eq!(authorities(&citations), vec![vec![0, 3], vec![1, 2]]);
}

#[test]
fn authorities_merge_the_same_authority_cited_differently() {
    // n1: 2015 SCC 5, [2015] 1 SCR 331. n3: [2015] 1 SCR 331. n5: 2015 SCC 5.
    let neutral = || case(0, "2015 SCC 5", 0).neutral("2015", "SCC", "5").build();
    let report = || case(0, "[2015] 1 SCR 331", 0).reporter(Some("2015"), Some("1"), "SCR", "331").build();
    let mut a = keyed(neutral(), "2:neutral:2015:scc:5");
    a.index = 0;
    a.parallel_group = Some(0);
    let mut b = keyed(report(), "2:reporter:scr:2015:1:331");
    b.index = 1;
    b.parallel_group = Some(0);
    let mut c = keyed(report(), "2:reporter:scr:2015:1:331");
    c.index = 2;
    let mut d = keyed(jordan(3, 0), "2:neutral:2016:scc:27");
    d.index = 3;
    let mut e = keyed(neutral(), "2:neutral:2015:scc:5");
    e.index = 4;
    let citations = vec![a, b, c, d, e];
    assert_eq!(authorities(&citations), vec![vec![0, 1, 2, 4], vec![3]]);
}

#[test]
fn authorities_merge_even_when_the_pair_appears_later() {
    let mut first = case(0, "2015 SCC 5", 0).neutral("2015", "SCC", "5").build();
    first.key = Some("2:neutral:2015:scc:5".into());
    let mut second = case(1, "[2015] 1 SCR 331", 30).reporter(Some("2015"), Some("1"), "SCR", "331").build();
    second.key = Some("2:reporter:scr:2015:1:331".into());
    let mut third = second.clone();
    third.index = 2;
    third.parallel_group = Some(2);
    let mut fourth = first.clone();
    fourth.index = 3;
    fourth.parallel_group = Some(2);
    let citations = vec![first, second, third, fourth];
    assert_eq!(authorities(&citations), vec![vec![0, 1, 2, 3]]);
}

#[test]
fn authorities_compute_missing_keys() {
    let first = case(0, "2015 SCC 5", 0).neutral("2015", "SCC", "5").court("scc").build();
    let second = case(1, "2015 CSC 5", 40).neutral("2015", "CSC", "5").court("scc").build();
    let other = case(2, "2015 SCC 6", 80).neutral("2015", "SCC", "6").court("scc").build();
    let citations = vec![first, second, other];
    assert_eq!(authorities(&citations), vec![vec![0, 1], vec![2]]);
}

#[test]
fn every_reason_is_reported_once_per_reference() {
    let citations = vec![jordan(0, 10), ibid(1, 50), supra(2, Some("Jordan"), None, 90), unknown(3, 120)];
    let resolutions = resolve_with_reasons(&citations);
    assert_eq!(resolutions.iter().map(|r| r.index).collect::<Vec<_>>(), vec![1, 2, 3]);
    let _ = Format::Neutral;
}

#[test]
fn structural_list_is_not_body_context() {
    let text = "Smith v. Jones, 500 U.S. 1 (1991).\n\nId. at 3.";
    let opts = legal_citations::Options {
        resolve: true,
        units: Some(vec![legal_citations::UnitRange {
            start: 0, end: text.find("Id.").unwrap(), kind: legal_citations::UnitKind::AuthorityList,
        }]),
        ..Default::default()
    };
    let out = legal_citations::extract(text, &opts);
    assert_eq!(out.iter().find(|c| c.form == Form::Ibid).unwrap().antecedent, None);
    let skipped = legal_citations::extract(text, &legal_citations::Options {
        skip_authority_lists: true, ..opts
    });
    assert!(!skipped.iter().any(|c| c.form == Form::Full));
}

#[test]
fn named_reporter_can_resolve_to_a_listed_case() {
    let text = concat!(
        "iii TABLE OF AUTHORITIES\n",
        "Cases\n",
        "Smith v. Jones, 500 U.S. 1 (1991) ...... 4\n",
        "STATEMENT OF JURISDICTION\n",
        "Argument follows.\n",
        "Doe v. Roe, 600 U.S. 2 (2000). Id. at 5.\n",
        "500 U.S. at 3.\n",
    );
    let opts = legal_citations::Options {
        resolve: true,
        detection_tier: legal_citations::Tier::Moderate, resolution_tier: legal_citations::Tier::Moderate,
        ..Default::default()
    };
    let out = legal_citations::extract(text, &opts);
    let id_cite = out.iter().find(|c| c.form == Form::Ibid).expect("Id. cite");
    let doe = out.iter().find(|c| c.span.text == "600 U.S. 2").expect("Doe full");
    assert_eq!(id_cite.antecedent, Some(doe.index));
    let smith = out.iter().find(|c| c.span.text == "500 U.S. 1").unwrap();
    let short_smith = out.iter().find(|c| c.form == Form::Short && c.span.text.contains("500 U.S.")).expect("short 500 U.S.");
    assert_eq!(short_smith.antecedent, Some(smith.index));

    let skipped = legal_citations::extract(text, &legal_citations::Options {
        skip_authority_lists: true,
        ..opts
    });
    assert!(!skipped.iter().any(|c| c.span.text == "500 U.S. 1"));
    assert_eq!(skipped.iter().find(|c| c.form == Form::Short).unwrap().antecedent, None);
}

#[test]
fn plain_notes_keep_parallel_short_names_and_body_references() {
    let text = concat!(
        "An appeal \u{1f4dc}.1 Under the River Act 1997, s 1. Under s 2 of the Act.2 The holding.3 Its scope.4\n\n",
        "1 Hart v Reed [2023] NZCA 81, [2023] 2 NZLR 455 [CA judgment]; ",
        "on appeal from Reed v Hart [2020] NZHC 111, [2020] NZFLR 150 [HC judgment].\n\n",
        "2 Hart v Reed [2018] NZFC 63 [FC judgment].\n\n",
        "3 HC judgment, above n 1, at [34].\n\n",
        "4 At [38].",
    );
    let out = legal_citations::extract(text, &Default::default());
    let get = |term: &str| out.iter().find(|c| c.span.text.contains(term)).expect(term);
    let hc = get("NZHC").index;
    assert_eq!(get("above n 1").antecedent, Some(hc));
    assert_eq!(get("At [38]").antecedent, Some(hc));
    assert!(get("s 2").style.as_ref().is_some_and(|s| s.text == "Act"));
    for c in &out {
        assert_eq!(c.span.text, &text[c.span.start..c.span.end]);
    }
}

#[test]
fn court_and_short_label_distinguish_decisions_with_the_same_parties() {
    let text = concat!(
        "The appeal.1 The decision below.2 The order.3\n\n",
        "1 Gray Ltd v Cole [1992] 3 NZLR 429 (CA) [Gray (CA)].\n\n",
        "2 Gray Ltd v Cole (1991) 4 TCLR 473 (HC) [Gray (HC)].\n\n",
        "3 Gray (HC), above n 2, at 527.",
    );
    let out = legal_citations::extract(text, &Default::default());
    let trial = out.iter().find(|c| c.span.text.contains("TCLR")).unwrap();
    assert_eq!(trial.explicit_short_name.as_deref(), Some("Gray (HC)"));
    assert_eq!(out.iter().find(|c| c.form == Form::Supra).unwrap().antecedent, Some(trial.index));
}

#[test]
fn note_references_choose_the_work_with_the_defined_title() {
    use legal_citations::api::{extract, ExtractRequest};
    let text = concat!(
        "One.1 Two.2 Three.3 Four.4\n\n",
        "1 Reed v Hart, 2018 SCC 1.\n\n",
        "2 Reed, supra note 1. See Anne Brown, Open Books, LAW REVIEW, Mar. 31, 2006, at 79 ",
        "[hereinafter Brown, Open Books].\n\n",
        "3 Brown, Open Books, supra note 2, at 83.\n\n",
        "4 State Code, art. 19(2), see Green v. Board, Filing on Jurisdiction, 1 May 2025 ",
        "(hereafter, \"Filing on Jurisdiction\"); Reply to the Filing on Jurisdiction, 3 May 2025 ",
        "(hereafter \"Response\").\n\n",
        "5 Filing on Jurisdiction, supra note 4.",
    );
    let out = extract(&ExtractRequest { text: text.into(), options: Default::default(), offset_unit: Default::default() }).unwrap();
    let source = |note: &str| {
        let citation = out.citations.iter().find(|c| c.span.text == note).expect(note);
        let resolution = out.resolutions.iter().find(|r| r.index == citation.index).unwrap();
        &out.source_parts[resolution.source_part.expect(note)].text
    };
    assert!(source("supra note 2").starts_with("See Anne Brown"));
    assert!(source("supra note 4").starts_with("see Green"));
}

#[test]
fn a_full_short_name_survives_a_wrong_note_number() {
    use legal_citations::api::{extract, ExtractRequest};
    let text = concat!(
        "One.1 Two.2 Three.3 Four.4\n\n",
        "1 Anne Gray, The cost of ledgers, available at https://example.com/books [hereinafter Gray, Open Books].\n\n",
        "2 Bob Jones, Open books, available at https://example.com/other.\n\n",
        "3 Gray, Open Books, supra note 2.\n\n",
        "4 G r a y, O p e n B o o k s, supra note 2.",
    );
    let out = extract(&ExtractRequest { text: text.into(), options: Default::default(), offset_unit: Default::default() }).unwrap();
    let mut names = Vec::new();
    for c in out.citations.iter().filter(|c| c.form == Form::Supra) {
        let r = out.resolutions.iter().find(|r| r.index == c.index).unwrap();
        assert_eq!(r.url.as_deref(), Some("https://example.com/books"));
        names.push(c.style.as_ref().unwrap().text.as_str());
    }
    assert_eq!(names, ["Gray, Open Books", "G r a y, O p e n B o o k s"]);
}

#[test]
fn a_docket_keeps_the_party_particles_definition_and_following_pinpoint() {
    let text = "Van der Berg v van der Westhuizen DC Wellington CIV-2017-001-003423, 5 June 2018 [District Court] at [51].";
    let out = legal_citations::extract(text, &Default::default());
    let order = out.iter().find(|c| c.format == Some(Format::Docket)).unwrap();
    assert_eq!(order.style.as_ref().unwrap().text, "Van der Berg v van der Westhuizen");
    assert_eq!(order.explicit_short_name.as_deref(), Some("District Court"));
    assert_eq!(order.pinpoints[0].span.text, "[51]");
    assert_eq!(order.full_span.text, text.trim_end_matches('.'));
}

#[test]
fn a_docketed_order_and_a_later_report_do_not_merge_by_name() {
    let text = concat!(
        "The decision.1 An earlier ruling.2 The order.3\n\n",
        "1 Hart v Reed [2006] 4 All SA 96 (C).\n\n",
        "2 Hart v Reed case no 901/04, unreported 7 January 2005 at para 6.\n\n",
        "3 Above n 2 at para 7.",
    );
    let out = legal_citations::extract(text, &Default::default());
    let order = out.iter().find(|c| c.format == Some(Format::Docket)).unwrap();
    assert_eq!(order.span.text, "case no 901/04, unreported 7 January 2005");
    assert_eq!(out.iter().find(|c| c.form == Form::Supra).unwrap().antecedent, Some(order.index));
}

#[test]
fn note_calls_between_body_paragraphs_keep_their_own_sequence() {
    let text = concat!(
        "1. First reason.1\n\n2. Second reason.2\n\n3. Third reason.3\n\n",
        "1Reed v Linden, 2018 SCC 1.\n\n2See Reed (n 1).\n\nBody continues.\n\n3Reed (n 1).\n\n",
        "Further reasons.\n\n1 Reed v Arbour, 2019 SCC 2.\n\n2 Reed (n 1).\n\n3 Ibid.",
    );
    let out = legal_citations::extract(text, &Default::default());
    let targets = out.iter().filter(|c| c.form == Form::Supra)
        .map(|c| c.antecedent.and_then(|i| out.iter().find(|p| p.index == i)).map(|p| p.span.text.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(targets, [Some("2018 SCC 1"), Some("2018 SCC 1"), Some("2019 SCC 2")]);
}

#[test]
fn only_automatic_numbered_notes_use_the_plain_text_pairer() {
    let extract = |text: &str, notes| {
        let out = legal_citations::extract(text, &legal_citations::Options { notes, ..Default::default() });
        out.iter().find(|c| c.form == Form::Supra).unwrap().antecedent
    };
    let text = "An issue.1 A result.2\n\n1 Reed v Linden, 2018 SCC 1.\n\n2 Supra note 1.";
    assert!(extract(text, None).is_some());
    assert!(extract(text, Some(vec![])).is_none());
    let reasons = "[1] Reed v Linden, 2018 SCC 1.\n\n[2] Supra note 1.";
    assert!(extract(reasons, None).is_none());
}

#[test]
fn different_articles_in_the_same_journal_volume_are_distinct() {
    let text = concat!(
        "A. Smith, 'The first article', 2010 CML Rev. 47, p. 189. ",
        "B. Jones, 'The other article', 2010 CML Rev. 47, pp. 450-451.",
    );
    let out = legal_citations::extract(text, &Default::default());
    assert_eq!(authorities(&out).len(), 2);
}

#[test]
fn anchored_footnotes_precede_backmatter_and_preserve_body_ibid() {
    let body_prefix = "In R v Oakes [Oakes], the test applies.";
    let anchor1 = body_prefix.len();
    let body_rest = " Later in R v Jordan, 2016 SCC 27 [Jordan]. This follows. Ibid.";
    let toa = "\n\nLIST OF AUTHORITIES\nHaig v. Canada, [1993] 2 SCR 995\n";
    let note1_prefix = format!("{body_prefix}{body_rest}{toa}");
    let n1_start = note1_prefix.len();
    let note1_text = "R v Oakes, [1986] 1 SCR 103 [Oakes]; Haig v. Canada, [1993] 2 SCR 995. Ibid.";
    let full = format!("{note1_prefix}{note1_text}");
    let notes = vec![legal_citations::NoteRange {
        number: 1,
        start: n1_start,
        end: n1_start + note1_text.len(),
        sequence: 0,
        anchor: Some(anchor1),
    }];
    let opts = legal_citations::Options {
        resolve: true,
        notes: Some(notes),
        ..Default::default()
    };
    let out = legal_citations::extract(&full, &opts);
    let jordan_idx = out.iter().find(|c| c.span.text == "2016 SCC 27").expect("Jordan").index;
    let body_ibid = out.iter().find(|c| c.form == Form::Ibid && c.span.start < n1_start).expect("body Ibid");
    assert_eq!(body_ibid.antecedent, Some(jordan_idx));
}

#[test]
fn unclosed_paren_and_cert_denied_handle_subsequent_ibid() {
    let text = concat!(
        "Alpha v. Beta, 100 F.3d 1 (1996) (see 200 F.3d 2\n\n",
        "Gamma v. Delta, 300 F.3d 3 (2001). Id. at 4.\n",
        "Primary v. Party, 400 F.3d 4 (10th Cir. 2000), cert. denied, 534 U.S. 1083 (2001). Id. at 5.\n",
    );
    let opts = legal_citations::Options {
        resolve: true,
        detection_tier: legal_citations::Tier::Moderate, resolution_tier: legal_citations::Tier::Moderate,
        ..Default::default()
    };
    let out = legal_citations::extract(text, &opts);
    let ibids: Vec<_> = out.iter().filter(|c| c.form == Form::Ibid).collect();
    let gamma = out.iter().find(|c| c.span.text == "300 F.3d 3").expect("Gamma");
    let primary = out.iter().find(|c| c.span.text == "400 F.3d 4").expect("Primary");
    assert_eq!(ibids[0].antecedent, Some(gamma.index));
    assert_eq!(ibids[1].antecedent, Some(primary.index));
}

#[test]
fn ditto_reporter_id_does_not_misresolve_as_ibid() {
    let text = "Vrooman v. Turner, 69 N. Y. 280. Later, Dingeldine v. Third Ave., 37 N. Y. 575; Vrooman v. Turner, 69 id. 280.";
    let opts = legal_citations::Options {
        resolve: true,
        detection_tier: legal_citations::Tier::Moderate, resolution_tier: legal_citations::Tier::Moderate,
        ..Default::default()
    };
    let out = legal_citations::extract(text, &opts);
    assert!(out.iter().all(|c| c.form != Form::Ibid), "69 id. 280 must not emit Form::Ibid: {out:?}");
    let vrooman_full = out.iter().find(|c| c.form == Form::Full && c.fields.volume.as_deref() == Some("69")).expect("69 N. Y. 280");
    let ditto_vrooman = out.iter().find(|c| c.span.text.contains("id.")).expect("69 id. 280");
    assert_eq!(ditto_vrooman.form, Form::Short);
    assert_eq!(ditto_vrooman.antecedent, Some(vrooman_full.index));
}

#[test]
fn court_date_tails_are_not_books() {
    let text = concat!(
        "604 N. W. 2d 128, 130 (Minn. App. 2000). 324 F. 3d 635, 636 (CA8 2003) (en banc).\n\n",
        "See Example, online: <https://example.org/post>.\n",
    );
    let opts = legal_citations::Options {
        resolve: true,
        detection_tier: legal_citations::Tier::Moderate, resolution_tier: legal_citations::Tier::Moderate,
        ..Default::default()
    };
    let out = legal_citations::extract(text, &opts);
    assert!(out.iter().all(|c| c.authority != Authority::Book), "unexpected Book in {out:?}");
    assert!(out.iter().any(|c| c.span.text.contains("example.org/post")));
}

#[test]
fn bare_legislation_references_respect_instrument_noun() {
    let text = concat!(
        "See Sexual Offences Act 2003, s. 1. Compare Article 7 of the Convention.\n\n",
        "Fundamental Rights Enforcement Procedure Rules 2009 governs procedure. ",
        "Section 302 of the Constitution applies, and s. 2 of the Act differs.\n\n",
        "Criminal Code, RSC 1985, c C-46. Under s. 718 of the Code.\n",
    );
    let opts = legal_citations::Options {
        resolve: true,
        detection_tier: legal_citations::Tier::Moderate, resolution_tier: legal_citations::Tier::Moderate,
        ..Default::default()
    };
    let out = legal_citations::extract(text, &opts);
    let convention = out.iter().find(|c| c.span.text == "Article 7 of the Convention").expect("Convention ref");
    let constitution = out.iter().find(|c| c.span.text == "Section 302 of the Constitution").expect("Constitution ref");
    let act_ref = out.iter().find(|c| c.span.text == "s. 2 of the Act").expect("Act ref");
    let code_ref = out.iter().find(|c| c.span.text == "s. 718 of the Code").expect("Code ref");
    let sexual_offences = out.iter().find(|c| c.full_span.text.contains("Sexual Offences Act 2003")).expect("Sexual Offences Act");
    let criminal_code = out.iter().find(|c| c.span.text.contains("RSC 1985, c C-46")).expect("Criminal Code");

    for (reference, title) in [(convention, "Convention"), (constitution, "Constitution"), (act_ref, "Act"), (code_ref, "Code")] {
        let style = reference.style.as_ref().unwrap();
        assert_eq!(&text[style.start..style.end], title);
    }
    assert_eq!(convention.antecedent, None);
    assert_eq!(constitution.antecedent, None);
    assert_eq!(act_ref.antecedent, Some(sexual_offences.index));
    assert_eq!(code_ref.antecedent, Some(criminal_code.index));

    let mod_opts = legal_citations::Options {
        resolve: true,
        detection_tier: legal_citations::Tier::Moderate, resolution_tier: legal_citations::Tier::Moderate,
        ..Default::default()
    };
    let mod_text = concat!(
        "Convention on the Rights of the Child, 20 November 1989, 1577 UNTS 3. ",
        "Under Sexual Offences Act 2003, s. 1. Article 7 applies, and Rule 4 does not.\n",
    );
    let mod_out = legal_citations::extract(mod_text, &mod_opts);
    let crc = mod_out.iter().find(|c| c.span.text.contains("1577 UNTS 3")).expect("CRC");
    let art_ref = mod_out.iter().find(|c| c.span.text == "Article 7").expect("Article 7");
    let rule_ref = mod_out.iter().find(|c| c.span.text == "Rule 4").expect("Rule 4");
    assert_eq!(art_ref.antecedent, Some(crc.index));
    assert_eq!(rule_ref.antecedent, None);
}

#[test]
fn repeated_undated_named_legislation_resolves_to_first_mention() {
    let opts = legal_citations::Options { resolve: true, ..Default::default() };
    let text = concat!(
        "Section 296(2) of the Penal Code applies. ",
        "Article 6 of the European Convention on Human Rights is also engaged. ",
        "Later, Section 297 of the Penal Code and Article 8 of the European Convention on Human Rights apply. ",
        "Meanwhile, s. 302 of the IPC and s. 304 of the IPC are cited without a year."
    );
    let out = legal_citations::extract(text, &opts);
    let first_pc = out.iter().find(|c| c.span.text.contains("296(2)")).expect("first Penal Code");
    let second_pc = out.iter().find(|c| c.span.text.contains("297")).expect("second Penal Code");
    assert_eq!(first_pc.antecedent, None);
    assert_eq!(second_pc.antecedent, Some(first_pc.index));
    let first_echr = out.iter().find(|c| c.span.text.contains("Article 6")).expect("first ECHR");
    let second_echr = out.iter().find(|c| c.span.text.contains("Article 8")).expect("second ECHR");
    assert_eq!(first_echr.antecedent, None);
    assert_eq!(second_echr.antecedent, Some(first_echr.index));
    let first_ipc = out.iter().find(|c| c.span.text.contains("302")).expect("first IPC");
    let second_ipc = out.iter().find(|c| c.span.text.contains("304")).expect("second IPC");
    assert_eq!(first_ipc.antecedent, None);
    assert_eq!(second_ipc.antecedent, Some(first_ipc.index));

    // Bare foundational instrument ("Constitution" / "Charter") and bare noun after named intro
    let text2 = "Section 109 of the Constitution applies. Later, s. 51 of the Constitution also applies.";
    let out2 = legal_citations::extract(text2, &opts);
    let c0 = out2.iter().find(|c| c.span.text.contains("109")).expect("first Constitution");
    let c1 = out2.iter().find(|c| c.span.text.contains("51")).expect("second Constitution");
    assert_eq!(c0.antecedent, None);
    assert_eq!(c1.antecedent, Some(c0.index));

    let text3 = "Article 6 of the European Convention on Human Rights applies. Article 8 of the Convention also applies.";
    let out3 = legal_citations::extract(text3, &opts);
    let e0 = out3.iter().find(|c| c.span.text.contains("Article 6")).expect("first ECHR");
    let e1 = out3.iter().find(|c| c.span.text.contains("Article 8")).expect("bare Convention");
    assert_eq!(e1.antecedent, Some(e0.index));

    // Incompatible provision families ("Article" vs "section") on bare Constitution do not cross-link.
    let text4 = "Article 24 of the Constitution applies. Under section 82 of the Constitution, the rule differed.";
    let out4 = legal_citations::extract(text4, &opts);
    let k1 = out4.iter().find(|c| c.span.text.contains("section 82")).expect("section 82");
    assert_eq!(k1.antecedent, None);

    // A later qualified Charter ("Quebec Charter") must not hijack earlier bare "the Charter".
    let text5 = "Under s. 7 of the Charter, rights apply. See also s. 1 of the Quebec Charter. Later, s. 1 of the Charter governs.";
    let out5 = legal_citations::extract(text5, &opts);
    let ch0 = out5.iter().find(|c| c.span.text.contains("s. 7 of the Charter")).expect("first bare Charter");
    let ch2 = out5.iter().find(|c| c.span.text.contains("s. 1 of the Charter")).expect("second bare Charter");
    assert_eq!(ch2.antecedent, Some(ch0.index));

    // Bare "the Constitution" must not hijack Hong Kong Basic Law ("BL 23").
    let text6 = "BL 23 requires legislation. Under Article 51 of the Constitution, rights are subject to duties.";
    let out6 = legal_citations::extract(text6, &opts);
    let art51 = out6.iter().find(|c| c.span.text.contains("Article 51")).expect("Article 51");
    assert_eq!(art51.antecedent, None);
}

#[test]
fn year_qualified_statutes_and_two_party_case_names_resolve_safely() {
    let opts = legal_citations::Options { resolve: true, ..Default::default() };
    let text = concat!(
        "See the European Communities Act 1972 and the Offences Against the State Act 1939. ",
        "Section 3(2) of the 1972 Act and s. 21 of the Act of 1939 apply. ",
        "In Bone and Another v Seale [1975] 1 WLR 797, damages were assessed. ",
        "See Bone v Seale at 803."
    );
    let out = legal_citations::extract(text, &opts);
    let act72 = out.iter().find(|c| c.full_span.text.contains("European Communities Act 1972")).expect("1972 Act full");
    let act39 = out.iter().find(|c| c.full_span.text.contains("Offences Against the State Act 1939")).expect("1939 Act full");
    let ref72 = out.iter().find(|c| c.full_span.text.contains("3(2)")).expect("ref 1972");
    let ref39 = out.iter().find(|c| c.full_span.text.contains("21")).expect("ref 1939");
    assert_eq!(ref72.antecedent, Some(act72.index));
    assert_eq!(ref39.antecedent, Some(act39.index));
    let bone_full = out.iter().find(|c| c.full_span.text.contains("WLR 797")).expect("Bone full");
    let bone_ref = out.iter().find(|c| c.full_span.text.contains("Bone v Seale")).expect("Bone ref");
    assert_eq!(bone_ref.antecedent, Some(bone_full.index));

    // Ambiguous when two statutes share the same year.
    let ambig = "See the Finance Act 1972 and the European Communities Act 1972. Section 3 of the 1972 Act applies.";
    let out_ambig = legal_citations::extract(ambig, &opts);
    let ref_ambig = out_ambig.iter().find(|c| c.full_span.text.contains("Section 3")).expect("ambig 1972 ref");
    assert_eq!(ref_ambig.antecedent, None);
}

#[test]
fn a_unique_statutory_definition_is_evidence_even_in_safe_mode() {
    let opts = legal_citations::Options { resolve: true, ..Default::default() };
    for (first, second, reference, target_second) in [
        (" (the “Act”)", "", "the Act", Some(false)),
        (" (the “Act”)", " (the “Act”)", "the Act", None),
        ("", "", "the Act", None),
        (" (the “Act”)", "", "that Act", Some(true)),
    ] {
        let text = format!("Family Law Act 1975{first}. Sexual Offences Act 2003{second}. Under s 7 of {reference}.");
        let out = legal_citations::extract(&text, &opts);
        let first_law = out.iter().find(|c| c.span.text.contains("Family Law Act")).expect("first law");
        let second_law = out.iter().find(|c| c.span.text.contains("Sexual Offences Act")).expect("second law");
        let provision = out.iter().find(|c| c.span.text.starts_with("s 7 of")).unwrap_or_else(|| panic!("{text}: {out:#?}"));
        let expected = target_second.map(|is_second| if is_second { second_law.index } else { first_law.index });
        assert_eq!(provision.antecedent, expected, "{text}");
    }
}

#[test]
fn the_definition_on_an_amending_law_belongs_to_the_new_instrument() {
    let title = "Regulation (EU)\n\n2022/2065 of the European Parliament and of the Council on a Single Market for Digital Services and amending Directive 2000/31/EC";
    let label = "(hereinafter the Digital Services Regulation or Digital Services Act (DSA) as it is also known)";
    let repeat = title.replace("\n\n", " ").replace("on a Single Market", "of 19 October on a Single Market");
    let text = format!("Article 20 of {title}, {label}. {repeat} (the \"Digital Services Regulation\"). Article 49 of the Digital Services Regulation applies.");
    let out = legal_citations::extract(&text, &legal_citations::Options {resolve: true, ..Default::default()});
    let law = out.iter().find(|c| c.span.text == title)
        .unwrap_or_else(|| panic!("{:?}", out.iter().map(|c| &c.full_span.text).collect::<Vec<_>>()));
    assert_eq!(law.fields.number.as_deref(), Some("2022/2065"));
    assert_eq!(law.fields.explicit_short_span.as_ref().map(|s| &*s.text), Some(label));
    assert_eq!(law.explicit_short_name.as_deref(), Some("Digital Services Regulation"));
    let later = out.iter().find(|c| c.span.text.contains("Article 49")).unwrap();
    assert_eq!(later.antecedent, Some(law.index));
}

#[test]
fn authority_identity_needs_more_than_a_volume_or_a_title() {
    let text = concat!(
        "Linden v Returning Officer [2013] eKLR. ",
        "Mason v Oak Ridge [2013] eKLR. ",
        "Mason v Oak Ridge (supra). ",
        "Deeds Registry Act, Cap 5:01. Powers of Attorney Act, Cap 5:08. ",
        "Under s 6 of the Powers of Attorney Act. ",
        "National Defence Act, R.S.C. 1985, c. N-5. ",
        "Formerly National Defence Act, R.S.C. 1970, c. N-4.",
    );
    let out = legal_citations::extract(text, &legal_citations::Options {resolve: true, ..Default::default()});
    let full = out.iter().filter(|c| c.form == Form::Full).collect::<Vec<_>>();
    assert_eq!(full.len(), 6, "{:?}", full.iter().map(|c| &c.full_span.text).collect::<Vec<_>>());
    assert_eq!(full[2].fields.chapter.as_deref(), Some("5:01"));
    assert_eq!(full[3].fields.chapter.as_deref(), Some("5:08"));
    assert_eq!(authorities(&out).len(), 6);
    let find = |term: &str| out.iter().find(|c| c.span.text.contains(term)).expect(term);
    assert_eq!(find("supra").antecedent, Some(full[1].index));
    assert_eq!(find("s 6").antecedent, Some(full[3].index));
}

#[test]
fn keyless_legislation_titles_cluster_across_leading_article() {
    let text = concat!(
        "Under s 8 of the Strata Schemes Management Act 1996. ",
        "Later, The Strata Schemes Management Act 1996, s 51.",
    );
    let opts = legal_citations::Options {
        resolve: true,
        ..Default::default()
    };
    let out = legal_citations::extract(text, &opts);
    let clusters = authorities(&out);
    assert_eq!(clusters.len(), 1, "expected 1 cluster for {out:#?}, got {clusters:?}");
    assert_eq!(clusters[0].len(), 2, "got {clusters:?}");
}

#[test]
fn bare_legislation_and_body_ibid_abstain_across_distant_ambiguous_gaps() {
    let filler = "The parties made extensive submissions on the factual record. ".repeat(45);
    let text = format!(
        "Under Crimes Act 1914 (Cth) and Judiciary Act 1903 (Cth). {filler} Under s 13 of the Act, relief is sought. Ibid."
    );
    let opts = legal_citations::Options {
        resolve: true,
        ..Default::default()
    };
    let out = legal_citations::extract(&text, &opts);
    let act_ref = out.iter().find(|c| c.span.text == "s 13 of the Act").expect("bare act ref");
    assert_eq!(act_ref.antecedent, None, "distant ambiguous bare act must abstain: {out:#?}");
    let ibid = out.iter().find(|c| c.form == Form::Ibid).expect("ibid");
    assert_eq!(ibid.antecedent, None, "distant body ibid after >2000 chars must abstain: {out:#?}");

    // When a resolved reference to Crimes Act is locally proximate, a bare provision resolves to Crimes Act
    // rather than jumping past it to Judiciary Act 1903 (Cth).
    let local_text = format!(
        "See Crimes Act 1914 (Cth). Later, Judiciary Act 1903 (Cth). {filler} As noted under the Crimes Act, liability is strict. Under section 13, the penalty applies."
    );
    let mod_opts = legal_citations::Options {
        resolve: true,
        detection_tier: legal_citations::Tier::Moderate, resolution_tier: legal_citations::Tier::Moderate,
        ..Default::default()
    };
    let local_out = legal_citations::extract(&local_text, &mod_opts);
    let crimes = local_out.iter().find(|c| c.span.text.contains("Crimes Act 1914")).expect("Crimes Act 1914");
    let sec13 = local_out.iter().find(|c| c.span.text == "section 13").expect("section 13");
    assert_eq!(sec13.antecedent, Some(crimes.index), "got {local_out:#?}");
}

#[test]
fn ibid_enforces_locator_and_instrument_invariants_across_jurisdictions() {
    let opts = legal_citations::Options {
        resolve: true,
        ..Default::default()
    };
    // Section pinpoint on Ibid cannot resolve to a Case.
    let case_then_sec = legal_citations::extract("See R v Jordan, [2016] 1 SCR 631. Ibid., s 14.", &opts);
    let ibid_sec = case_then_sec.iter().find(|c| c.form == Form::Ibid).expect("ibid");
    assert_eq!(ibid_sec.antecedent, None, "Ibid., s 14 must not resolve to a case: {case_then_sec:#?}");

    // Article pinpoint on Ibid cannot resolve to a common-law Act.
    let act_then_art = legal_citations::extract("See Sexual Offences Act 2003, s 1. Ibid., Article 7.", &opts);
    let ibid_art = act_then_art.iter().find(|c| c.form == Form::Ibid).expect("ibid");
    assert_eq!(ibid_art.antecedent, None, "Ibid., Article 7 must not resolve to a common-law Act: {act_then_art:#?}");

    // Valid paragraph pinpoint on Ibid after a Case still resolves cleanly.
    let case_then_para = legal_citations::extract("See R v Jordan, [2016] 1 SCR 631. Ibid., para 42.", &opts);
    let jordan = case_then_para.iter().find(|c| c.form == Form::Full).expect("Jordan");
    let ibid_para = case_then_para.iter().find(|c| c.form == Form::Ibid).expect("ibid");
    assert_eq!(ibid_para.antecedent, Some(jordan.index), "got {case_then_para:#?}");

    // Document-scoped provision-root affinity: Judiciary Act cited with s 68, then Crimes Act cited with s 13;
    // later bare `section 68(1)` resolves to Judiciary Act (matching root 68) even though Crimes Act was more recent.
    let filler = "The court reviewed extensive procedural background and factual evidence. ".repeat(15);
    let aff_text = format!(
        "See Judiciary Act 1903 (Cth), ss 68, 69. Also Crimes Act 1914 (Cth), s 13. {filler} Under section 68(1), jurisdiction applies."
    );
    let mod_opts = legal_citations::Options {
        resolve: true,
        detection_tier: legal_citations::Tier::Moderate, resolution_tier: legal_citations::Tier::Moderate,
        ..Default::default()
    };
    let aff_out = legal_citations::extract(&aff_text, &mod_opts);
    let judiciary = aff_out.iter().find(|c| c.span.text.contains("Judiciary Act 1903")).expect("Judiciary Act");
    let sec68 = aff_out.iter().find(|c| c.span.text.starts_with("section 68")).expect("section 68");
    assert_eq!(sec68.antecedent, Some(judiciary.index), "expected provision-root affinity to Judiciary Act: {aff_out:#?}");
}

#[test]
fn legislation_disambiguation_and_non_ascii_titles() {
    let opts = legal_citations::Options {
        resolve: true,
        ..Default::default()
    };

    // Non-ASCII lowercase letters (Māori) match title-year statutes and resolve "the Act" cleanly.
    let nz_text = "Section 58, Te Ture Whenua Māori Act 1993. See s 18(1)(a) of Te Ture Whenua Māori Act 1993 (the Act) and s 325(1)(c) of the Property Law Act 2007 (PLA). Later, per s 18(1)(a) of the Act, the order stands.";
    let nz_out = legal_citations::extract(nz_text, &opts);
    let maori_act = nz_out.iter().find(|c| c.form == Form::Full && c.span.text.contains("Māori Act 1993")).expect("Te Ture Whenua Māori Act 1993");
    let bare_act = nz_out.iter().find(|c| c.span.text == "s 18(1)(a) of the Act").expect("bare the Act");
    assert_eq!(bare_act.antecedent, Some(maori_act.index), "got {nz_out:#?}");

    // "the Protocol" does not match a Treaty titled International Covenant.
    let ke_text = "Under Article 14 of the International Covenant on Civil and Political Rights, 999 UNTS 171, a fair trial is guaranteed. Later, under Article 34(6) of the Protocol, declarations are filed.";
    let ke_out = legal_citations::extract(ke_text, &opts);
    let protocol = ke_out.iter().find(|c| c.span.text == "Article 34(6) of the Protocol").expect("Protocol ref");
    assert_eq!(protocol.antecedent, None, "Protocol must not match Covenant: {ke_out:#?}");

    // An unparsed earlier Act (without year) prevents a later Full Act from claiming bare "the Act".
    let carib_text = "The rationale of the Employment Rights Act (the Act) appears in section 27. By contrast, Employment Protection Act, 1975, section 99(8) differs. Still, section 31(6)(c) of the Act governs consultation.";
    let carib_out = legal_citations::extract(carib_text, &opts);
    let sec31 = carib_out.iter().find(|c| c.span.text == "section 31(6)(c) of the Act").expect("sec 31 of the Act");
    assert_eq!(sec31.antecedent, None, "must not hijack Employment Protection Act: {carib_out:#?}");

    // Bare all-caps acronym "ERA" in Safe does not hijack a statute with explicit short form "(the Act)".
    let era_text = "See s 149 of the Employment Relations Act 2000 (the Act). As Silber J observed, s. 203(2) of the ERA permits agreements.";
    let era_out = legal_citations::extract(era_text, &opts);
    let era_ref = era_out.iter().find(|c| c.span.text == "s. 203(2) of the ERA").expect("ERA ref");
    assert_eq!(era_ref.antecedent, None, "ERA must not match (the Act) in Safe: {era_out:#?}");

    // Distinct years (2013 vs 2017) stay separate authorities and force abstention on yearless refs.
    let rules_text = "See rule 10(1)(c) of the Election Petition Rules 2013. Under rule 8(1)(d) of the Election Petition Rules, 2017. Compare rule 4 of the Election Petition Rules.";
    for tier in [legal_citations::Tier::Safe, legal_citations::Tier::Moderate] {
        let check_opts = legal_citations::Options {
            resolve: true,
            jurisdiction_priority: vec!["ke".into()],
            detection_tier: tier,
            resolution_tier: tier,
            ..Default::default()
        };
        let rules_out = legal_citations::extract(rules_text, &check_opts);
        if let Some(rule4) = rules_out.iter().find(|c| c.span.text == "rule 4 of the Election Petition Rules") {
            assert_eq!(rule4.antecedent, None, "ambiguous 2013 vs 2017 Rules must abstain: {rules_out:#?}");
        }
        let regs: Vec<_> = rules_out.iter().filter(|c| c.form == Form::Full && c.authority == legal_citations::Authority::Regulation).collect();
        assert_eq!(regs.len(), 2, "got {rules_out:#?}");
        let auths = legal_citations::resolve::authorities(&rules_out);
        assert_eq!(auths.len(), 2, "2013 and 2017 Rules must stay separate authorities: {auths:#?}");
    }

    // Explicit year mismatch prevents "Act of 1961" from resolving to "RSC 1962".
    let ie_text = "By virtue of s. 14(2) of the Act of 1961 and the said O. 99 RSC 1962, jurisdiction attached. Under s. 14(2) of the Act of 1961, costs follow.";
    let ie_out = legal_citations::extract(ie_text, &opts);
    let act1961 = ie_out.iter().rfind(|c| c.span.text == "s. 14(2) of the Act of 1961").expect("Act of 1961 ref");
    assert_eq!(act1961.antecedent, None, "Act of 1961 must not resolve to RSC 1962: {ie_out:#?}");
}

#[test]
fn round1_ibid_and_distinct_court_clustering() {
    // Same case name at different court levels (D.D.C. F. Supp. 2d vs SCOTUS U.S.) stay separate authorities.
    let us_text = "See McConnell v. FEC, 251 F. Supp. 2d 176 (D.D.C. 2003).\nLater, McConnell v. FEC, 540 U.S. 93 (2003), affirmed in part. See 540 U.S. at 137. Id. at 138.";
    let us_opts = legal_citations::Options {
        resolve: true,
        jurisdiction_priority: vec!["us".into()],
        detection_tier: legal_citations::Tier::Safe,
        resolution_tier: legal_citations::Tier::Safe,
        ..Default::default()
    };
    let us_out = legal_citations::extract(us_text, &us_opts);
    let fsupp = us_out.iter().find(|c| c.span.text == "251 F. Supp. 2d 176").expect("F. Supp. 2d");
    let scot = us_out.iter().find(|c| c.span.text == "540 U.S. 93").expect("540 U.S. 93");
    let short_us = us_out.iter().find(|c| c.span.text == "540 U.S. at 137").expect("short U.S.");
    let id_us = us_out.iter().find(|c| c.form == Form::Ibid && c.full_span.text == "Id. at 138").expect("Id. at 138");
    assert_eq!(short_us.antecedent, Some(scot.index), "short U.S. must link to 540 U.S. 93: {us_out:#?}");
    assert_eq!(id_us.antecedent, Some(scot.index), "Id. must link to 540 U.S. 93: {us_out:#?}");
    assert_ne!(fsupp.index, scot.index);
    let auths = legal_citations::resolve::authorities(&us_out);
    assert_eq!(auths.len(), 2, "trial and SCOTUS reports must not cluster together: {auths:#?}");

    // "Ibid, fn 1" / "Ibid at note 2" resolve via note number when notes are detected.
    use legal_citations::api::{extract as api_extract, ExtractRequest};
    let carib_text = "First sentence here.1 Second sentence here.2 Third sentence here.3 Fourth sentence here.4\n\n1 Alpha v Beta [2012] CCJ 4 (OJ).\n\n2 Gamma v Delta [2013] CCJ 3 (OJ).\n\n3 Ibid, fn 1 at [9].\n\n4 Delta v Epsilon [2014] CCJ 1 (OJ), Ibid at note 2.";
    let note_spans = [
        "1 Alpha v Beta [2012] CCJ 4 (OJ).",
        "2 Gamma v Delta [2013] CCJ 3 (OJ).",
        "3 Ibid, fn 1 at [9].",
        "4 Delta v Epsilon [2014] CCJ 1 (OJ), Ibid at note 2.",
    ];
    let notes = note_spans
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let start = carib_text.find(s).unwrap();
            legal_citations::NoteRange {
                number: (i + 1) as u32,
                start,
                end: start + s.len(),
                anchor: Some(carib_text.find(&format!(".{}", i + 1)).unwrap() + 1),
                sequence: 0,
            }
        })
        .collect();
    let carib_opts = legal_citations::Options {
        resolve: true,
        jurisdiction_priority: vec!["carib".into()],
        detection_tier: legal_citations::Tier::Safe,
        resolution_tier: legal_citations::Tier::Safe,
        notes: Some(notes),
        ..Default::default()
    };
    let carib_out = api_extract(&ExtractRequest {
        text: carib_text.into(),
        options: carib_opts.clone(),
        offset_unit: Default::default(),
    })
    .unwrap()
    .citations;
    let fn1_ref = carib_out.iter().find(|c| c.span.text == "Ibid" && c.span.start < carib_text.find("Delta v Epsilon").unwrap()).expect("fn1 ibid");
    let fn2_ref = carib_out.iter().rfind(|c| c.span.text == "Ibid").expect("fn2 ibid");
    let c1 = carib_out.iter().find(|c| c.span.text.contains("[2012] CCJ 4")).expect("c1");
    let c2 = carib_out.iter().find(|c| c.span.text.contains("[2013] CCJ 3")).expect("c2");
    assert_eq!(fn1_ref.antecedent, Some(c1.index), "Ibid, fn 1 must link to note 1: {carib_out:#?}");
    assert_eq!(fn2_ref.antecedent, Some(c2.index), "Ibid at note 2 must link to note 2: {carib_out:#?}");

    // Unanchored "Ibid, fn 1" abstains instead of guessing previous citation.
    let unanchored_ibid = "Alpha v Beta [2012] CCJ 4 (OJ). Gamma v Delta [2013] CCJ 3 (OJ). Ibid, fn 1 at [9].";
    let mut unanchored_opts = carib_opts.clone();
    unanchored_opts.notes = None;
    let unanchored_out = legal_citations::extract(unanchored_ibid, &unanchored_opts);
    let u_ibid = unanchored_out.iter().find(|c| c.form == Form::Ibid).expect("unanchored ibid");
    assert_eq!(u_ibid.antecedent, None, "unanchored Ibid, fn 1 must abstain: {unanchored_out:#?}");

    // Unmatched "Head, Id." abstains instead of latching onto the trailing URL in a multi-source note (both anchored and single-newline unanchored).
    let head_text = "First sentence here.1 Second sentence here.2\n\n1. John Head, Supplementary Materials (2014); The Economist, http://www.economist.com/node/11670305.\n\n2. Head, Id.";
    let head_note1 = "1. John Head, Supplementary Materials (2014); The Economist, http://www.economist.com/node/11670305.";
    let head_note2 = "2. Head, Id.";
    let mut head_opts = us_opts.clone();
    head_opts.notes = Some(vec![
        legal_citations::NoteRange {
            number: 1,
            start: head_text.find(head_note1).unwrap(),
            end: head_text.find(head_note1).unwrap() + head_note1.len(),
            anchor: Some(head_text.find(".1").unwrap() + 1),
            sequence: 0,
        },
        legal_citations::NoteRange {
            number: 2,
            start: head_text.find(head_note2).unwrap(),
            end: head_text.find(head_note2).unwrap() + head_note2.len(),
            anchor: Some(head_text.find(".2").unwrap() + 1),
            sequence: 0,
        },
    ]);
    let head_out = api_extract(&ExtractRequest {
        text: head_text.into(),
        options: head_opts,
        offset_unit: Default::default(),
    })
    .unwrap()
    .citations;
    let head_id = head_out.iter().find(|c| c.form == Form::Ibid).expect("Head, Id.");
    assert_eq!(head_id.antecedent, None, "Head, Id. must abstain when Head is unmatched: {head_out:#?}");

    let head_unanchored = "18 John Head, Supplementary Materials (2014); The Economist, http://www.economist.com/node/11670305.\n19 Head, Id.";
    let head_u_out = legal_citations::extract(head_unanchored, &us_opts);
    let head_u_id = head_u_out.iter().find(|c| c.form == Form::Ibid).expect("unanchored Head, Id.");
    assert_eq!(head_u_id.antecedent, None, "unanchored Head, Id. must abstain: {head_u_out:#?}");

    // "Second Rule 736" is an ordinal application phrase, not a court rule.
    let rule_text = "On January 2, Wilmington filed its Second Rule 736 Application for Expedited Foreclosure.";
    let rule_out = legal_citations::extract(rule_text, &us_opts);
    assert!(rule_out.is_empty(), "Second Rule 736 must not be extracted as a court rule: {rule_out:#?}");
}

#[test]
fn round2_statute_si_of_year_and_clustering() {
    // Parent Act + SI Regulations stay distinct and "the 2017 Regulations" links to the Regulations.
    let ie_opts = legal_citations::Options {
        resolve: true,
        jurisdiction_priority: vec!["ie".into()],
        detection_tier: legal_citations::Tier::Safe,
        resolution_tier: legal_citations::Tier::Safe,
        ..Default::default()
    };
    let ie_text = "Pursuant to s. 49(7) of the International Protection Act 2015, the Minister refused permission. Regulation 10(1) of S.I. no. 16/2017, the International Protection Act 2015 (Procedures and Periods for Appeals) Regulations 2017 (\"the 2017 Regulations\"), governs appeals. Regulation 10(2) of the 2017 Regulations applies.";
    let ie_out = legal_citations::extract(ie_text, &ie_opts);
    let regs = ie_out
        .iter()
        .find(|c| c.form == Form::Full && c.span.text.contains("Regulations 2017"))
        .expect("2017 Regulations");
    assert_eq!(regs.authority, legal_citations::Authority::Regulation, "{regs:#?}");
    let reg_ref = ie_out
        .iter()
        .find(|c| c.span.text == "Regulation 10(2) of the 2017 Regulations")
        .expect("2017 Regulations ref");
    assert_eq!(reg_ref.antecedent, Some(regs.index), "got {ie_out:#?}");

    // "Data Privacy Act of 2012 (DPA)" is extracted so earlier DPA references match it, not later UK DPA 1998.
    let ph_opts = legal_citations::Options {
        resolve: true,
        jurisdiction_priority: vec!["ph".into()],
        detection_tier: legal_citations::Tier::Safe,
        resolution_tier: legal_citations::Tier::Safe,
        ..Default::default()
    };
    let ph_text = "Through the Data Privacy Act of 2012 (DPA), privacy is protected. Section 7 of the DPA applies. Compare the Data Protection Act 1998 (DPA).";
    let ph_out = legal_citations::extract(ph_text, &ph_opts);
    let dpa_2012 = ph_out.iter().find(|c| c.span.text.contains("Data Privacy Act of 2012")).expect("Data Privacy Act of 2012");
    let sec7 = ph_out.iter().find(|c| c.span.text == "Section 7 of the DPA").expect("Section 7 of the DPA");
    assert_eq!(sec7.antecedent, Some(dpa_2012.index), "got {ph_out:#?}");

    // Bare "(the Act)" does not jump over an intervening Act, and "of the Act of 1854" preserves 1854.
    let sg_opts = legal_citations::Options {
        resolve: true,
        jurisdiction_priority: vec!["sg".into()],
        detection_tier: legal_citations::Tier::Safe,
        resolution_tier: legal_citations::Tier::Safe,
        ..Default::default()
    };
    let sg_text = "Pursuant to the Parliament Act (Cap 217) (the Act), action proceeded. Under s 317A of the Local Government Act 1919 of New South Wales, notice issued under s 317A of the Act. Also by s 35 of the Act of 1854 it was enacted.";
    let sg_out = legal_citations::extract(sg_text, &sg_opts);
    let cap217 = sg_out.iter().find(|c| c.full_span.text.contains("Cap 217") || c.span.text.contains("Cap 217")).expect("Cap 217");
    let s317 = sg_out.iter().find(|c| c.span.text == "s 317A of the Act").expect("s 317A of the Act");
    assert_ne!(s317.antecedent, Some(cap217.index), "s 317A of the Act must not hijack Cap 217 across Local Government Act 1919: {sg_out:#?}");
    let s35 = sg_out.iter().find(|c| c.span.text == "s 35 of the Act of 1854").expect("s 35 of the Act of 1854");
    assert_eq!(s35.antecedent, None, "Act of 1854 must not resolve to Cap 217: {sg_out:#?}");

    // "National Credit Act 34 of 2005" and "National Credit Act 2005" merge into one authority.
    let za_opts = legal_citations::Options {
        resolve: true,
        jurisdiction_priority: vec!["za".into()],
        detection_tier: legal_citations::Tier::Safe,
        resolution_tier: legal_citations::Tier::Safe,
        ..Default::default()
    };
    let za_text = "Under the National Credit Act 34 of 2005, credit is regulated. Earlier commentary cited the National Credit Act 2005. Section 129 of the National Credit Act applies.";
    let za_out = legal_citations::extract(za_text, &za_opts);
    let nca_full: Vec<_> = za_out.iter().filter(|c| c.form == Form::Full).collect();
    assert_eq!(nca_full.len(), 2, "got {za_out:#?}");
    let auths = legal_citations::resolve::authorities(&za_out);
    assert_eq!(auths.len(), 1, "numbered and unnumbered NCA 2005 must cluster together: {auths:#?}");

    // Contrasting "British North America Act or ... British North America Act, 1930" abstains on the yearless mention.
    let ca_opts = legal_citations::Options {
        resolve: true,
        jurisdiction_priority: vec!["ca".into()],
        detection_tier: legal_citations::Tier::Safe,
        resolution_tier: legal_citations::Tier::Safe,
        ..Default::default()
    };
    let ca_text = "Confirmed by British North America Act, 1930 (Imp.), c. 26. Ultra vires as offending s. 91(24) of the British North America Act or as offending the British North America Act, 1930 (Imp.), c. 26.";
    let ca_out = legal_citations::extract(ca_text, &ca_opts);
    let bna_ref = ca_out.iter().find(|c| c.span.text == "s. 91(24) of the British North America Act").expect("BNA ref");
    assert_eq!(bna_ref.antecedent, None, "must abstain when contrasting with 1930 Act: {ca_out:#?}");
}

#[test]
fn round3_spaced_pinpoints_cap_series_and_cited_above() {
    let eu_opts = legal_citations::Options {
        resolve: true,
        jurisdiction_priority: vec!["int".into()],
        detection_tier: legal_citations::Tier::Safe,
        resolution_tier: legal_citations::Tier::Safe,
        ..Default::default()
    };
    let eu_text = "Pursuant to Article 13(2)(a ) of Regulation No 1408/71 and Article 73(1 ) of Regulation No 1408/71, see judgment cited above.";
    let eu_out = legal_citations::extract(eu_text, &eu_opts);
    assert!(
        eu_out.iter().any(|c| c.full_span.text == "Article 13(2)(a ) of Regulation No 1408/71"),
        "expected full pre-of pinpoint for Article 13(2)(a ): {eu_out:#?}"
    );
    assert!(
        eu_out.iter().any(|c| c.full_span.text == "Article 73(1 ) of Regulation No 1408/71"),
        "expected full pre-of pinpoint for Article 73(1 ): {eu_out:#?}"
    );
    assert!(
        eu_out.iter().filter(|c| c.span.text.contains("cited above")).all(|c| c.antecedent.is_none()),
        "cited above without footnote number must abstain: {eu_out:#?}"
    );

    let ng_opts = legal_citations::Options {
        resolve: true,
        jurisdiction_priority: vec!["ng".into()],
        detection_tier: legal_citations::Tier::Safe,
        resolution_tier: legal_citations::Tier::Safe,
        ..Default::default()
    };
    let ng_text = "Under Section 2(a) of the Public Officers Protection Act, Cap. P41, Laws of the Federation of Nigeria 2004, and Section 5(1) of the Allocation of Revenue Account, etc. Act, Cap. 16, L.F.N. 1990. The provisions of the Evidence Act, Cap. 112.";
    let ng_out = legal_citations::extract(ng_text, &ng_opts);
    assert!(
        ng_out.iter().any(|c| c.full_span.text == "Section 2(a) of the Public Officers Protection Act, Cap. P41, Laws of the Federation of Nigeria 2004"),
        "expected full NG Cap P41 span: {ng_out:#?}"
    );
    assert!(
        ng_out.iter().any(|c| c.full_span.text == "Section 5(1) of the Allocation of Revenue Account, etc. Act, Cap. 16, L.F.N. 1990"),
        "expected full NG etc. Act Cap 16 LFN span: {ng_out:#?}"
    );
    assert!(
        ng_out.iter().any(|c| c.style.as_ref().is_some_and(|s| s.text == "Evidence Act")),
        "expected 'The provisions of the' stripped from statute style: {ng_out:#?}"
    );
}

#[test]
fn round4_jur_code_sub_s_and_leading_question() {
    let au_opts = legal_citations::Options {
        resolve: true,
        jurisdiction_priority: vec!["au".into()],
        detection_tier: legal_citations::Tier::Safe,
        resolution_tier: legal_citations::Tier::Safe,
        ..Default::default()
    };
    let text = "Under the Life Insurance Act 1945 Cth, sub-s. (1) applies; see also sub-sec. (2) and cl. 4 and reg. 5. Later, sub-s. (1) applies, and see sub-s. (1) of the Act. Should the Native Title Act 1993 (Cth) apply?";
    let out = legal_citations::extract(text, &au_opts);
    assert!(
        out.iter().any(|c| c.span.text == "Life Insurance Act 1945 Cth"
            && c.full_span.text == "Life Insurance Act 1945 Cth, sub-s. (1)"
            && c.fields.year.as_deref() == Some("1945")),
        "expected unparenthesized Cth qualifier, attached sub-s. (1), and year: {out:#?}"
    );
    assert!(
        out.iter().any(|c| c.span.text == "Native Title Act 1993 (Cth)"),
        "expected 'Should the ' stripped from statute title: {out:#?}"
    );
    assert!(
        out.iter().any(|c| c.form == Form::Reference && c.span.text == "sub-s. (1)"
            && c.fields.pin_cite_kind == Some(legal_citations::PinpointKind::Subsection)),
        "expected standalone 'sub-s. (1)' as Subsection reference: {out:#?}"
    );
    assert!(
        out.iter().any(|c| c.form == Form::Reference && c.span.text == "sub-s. (1) of the Act"
            && c.antecedent == Some(0)),
        "expected 'sub-s. (1) of the Act' resolved to Life Insurance Act 1945 Cth: {out:#?}"
    );
    assert!(
        out.iter().any(|c| c.span.text == "sub-sec. (2)"),
        "expected 'sub-sec. (2)': {out:#?}"
    );
    assert!(
        out.iter().any(|c| c.span.text == "cl. 4"),
        "expected 'cl. 4': {out:#?}"
    );
    assert!(
        out.iter().any(|c| c.span.text == "reg. 5"),
        "expected 'reg. 5': {out:#?}"
    );
}

#[test]
fn round5_tier_safe_filters_bare_urls_and_ph_gr_dates() {
    let bare = "See http://tlp.law.pitt.edu for details.\nPage 1. https://example.org/p/1 body.\nPage 2. https://example.org/p/1 body.\nPage 3. https://example.org/p/1 body.";
    let safe_out = legal_citations::extract(bare, &legal_citations::Options::default());
    assert!(
        safe_out.is_empty(),
        "expected pathless and repeated header bare URLs dropped in Safe: {safe_out:#?}"
    );
    let mod_opts = legal_citations::Options {
        detection_tier: legal_citations::Tier::Moderate,
        ..Default::default()
    };
    let mod_out = legal_citations::extract("See http://tlp.law.pitt.edu for details.", &mod_opts);
    assert_eq!(mod_out.len(), 1, "expected Moderate to still keep bare URLs: {mod_out:#?}");

    let framed = "Office of the High Commissioner, Fact Sheet No. 7 <https://www.ohchr.org/example> (accessed 8 April 2011).";
    let framed_out = legal_citations::extract(framed, &legal_citations::Options::default());
    assert_eq!(framed_out.len(), 1, "expected framed online citation kept in Safe: {framed_out:#?}");

    let ph = "In Pareno v. Sandiganbayan, G.R. Nos. 107110-20 & 108037-39, April 17, 1996, and Suller, G.R. No. 153686, July 22, 2003.";
    let ph_out = legal_citations::extract(ph, &legal_citations::Options::default());
    assert!(
        ph_out.iter().any(|c| c.span.text == "G.R. Nos. 107110-20 & 108037-39, April 17, 1996"
            && c.fields.year.as_deref() == Some("1996")),
        "expected full PH G.R. Nos. range and date: {ph_out:#?}"
    );
    assert!(
        ph_out.iter().any(|c| c.span.text == "G.R. No. 153686, July 22, 2003"
            && c.fields.year.as_deref() == Some("2003")),
        "expected full PH G.R. No. date: {ph_out:#?}"
    );
}

#[test]
fn round6_ecli_wrapper_and_section_of_source() {
    let eu_text = "15 February 2017, M.I. Industries v EUIPO – Natural Instinct (Natural Instinct Dog and Cat food as nature intended) (T‑30/16, not published, EU:T:2017:77), paragraph 21.";
    let eu_out = legal_citations::extract(eu_text, &legal_citations::Options::default());
    assert_eq!(eu_out.len(), 1, "expected single ECLI case citation: {eu_out:#?}");
    assert_eq!(eu_out[0].authority, legal_citations::Authority::Case);
    assert_eq!(eu_out[0].span.text, "(T‑30/16, not published, EU:T:2017:77)");
    assert_eq!(eu_out[0].fields.reporter.as_deref(), Some("ECLI"));
    assert_eq!(eu_out[0].fields.number.as_deref(), Some("EU:T:2017:77"));

    let sec_text = "Under § 34 of the NIRC, pay tax. See Tax Code, § 248. Also § 1985 applies.";
    let sec_out = legal_citations::extract(sec_text, &legal_citations::Options::default());
    assert!(
        sec_out.iter().any(|c| c.form == Form::Reference && c.full_span.text == "§ 34 of the NIRC"),
        "expected § 34 of the NIRC extracted as Reference: {sec_out:#?}"
    );
    assert!(
        sec_out.iter().any(|c| c.form == Form::Reference && c.full_span.text == "Tax Code, § 248"),
        "expected Tax Code, § 248 extracted as Reference: {sec_out:#?}"
    );
    assert!(
        sec_out.iter().any(|c| c.form == Form::Unknown && c.span.text == "§ 1985"),
        "expected bare § 1985 still extracted as Unknown: {sec_out:#?}"
    );
}

#[test]
fn round7_versus_party_expansion_nested_article_par_and_bare_supra() {
    let za_text = "In Hlumisa Investment Holdings (RF) Ltd v Kirkinis [2020] 3 All SA 650 (SCA), the court ruled. “Kirkinis”—and see Hlumisa v Kirkinis (SCA) para 2, it affirmed. As discussed supra, that holds.";
    let za_out = legal_citations::extract(za_text, &legal_citations::Options::default());
    assert!(
        za_out.iter().any(|c| c.form == Form::Reference && c.full_span.text == "Hlumisa v Kirkinis (SCA) para 2"),
        "expected left-party expansion across v: {za_out:#?}"
    );
    assert!(
        !za_out.iter().any(|c| c.form == Form::Supra && c.span.text == "supra"),
        "expected bare prose 'supra' suppressed: {za_out:#?}"
    );

    let eu_text = "Convention for the Protection of Human Rights and Fundamental Freedoms, 4 November 1950, 213 UNTS 221. Breach of Article 5 par. 4 (art. 5-4) and Article 5 par. 1, 2 and 4.";
    let eu_out = legal_citations::extract(eu_text, &legal_citations::Options::default());
    assert!(
        eu_out.iter().any(|c| c.span.text == "Article 5 par. 4 (art. 5-4)"),
        "expected nested Article + par. 4 + (art. 5-4) gloss: {eu_out:#?}"
    );
    assert!(
        eu_out.iter().any(|c| c.span.text == "Article 5 par. 1, 2 and 4"),
        "expected nested Article + par. list: {eu_out:#?}"
    );
    assert!(
        !eu_out.iter().any(|c| c.span.text == "art. 5-4"),
        "expected redundant (art. 5-4) not emitted standalone: {eu_out:#?}"
    );
}

#[test]
fn round8_za_court_codes_in_compact_scc_and_frcp() {
    let za_out = legal_citations::extract("See 2012(8) BCLR 840 CC and 2017(1) SA 468 SCA.", &legal_citations::Options::default());
    assert!(
        za_out.iter().any(|c| c.span.text == "2012(8) BCLR 840 CC"
            && c.fields.year.as_deref() == Some("2012")
            && c.fields.page.as_deref() == Some("840")),
        "expected 2012(8) BCLR 840 CC with parsed fields: {za_out:#?}"
    );
    assert!(
        za_out.iter().any(|c| c.span.text == "2017(1) SA 468 SCA"
            && c.fields.court_text.as_deref() == Some("SCA")),
        "expected 2017(1) SA 468 SCA: {za_out:#?}"
    );

    let in_out = legal_citations::extract("Under (1991)3 SCC 655 and (1991) 3 SCC 655 and JT 2007 (5) SC529.", &legal_citations::Options::default());
    let scc_first = &in_out[0];
    let scc_second = &in_out[1];
    assert_eq!(scc_first.authority, legal_citations::Authority::Case);
    assert_eq!(scc_first.key, scc_second.key, "compact SCC must cluster with spaced SCC: {in_out:#?}");
    assert!(
        in_out.iter().any(|c| c.span.text == "JT 2007 (5) SC529"),
        "expected space-less JT SC529: {in_out:#?}"
    );

    let us_out = legal_citations::extract("Pursuant to Rule 65, F.R.Civ.P., relief is denied.", &legal_citations::Options::default());
    assert!(
        us_out.iter().any(|c| c.span.text == "Rule 65, F.R.Civ.P."
            && c.authority == legal_citations::Authority::CourtRule),
        "expected Rule 65, F.R.Civ.P.: {us_out:#?}"
    );
}

#[test]
fn gold_audit_dotted_jur_spaced_ecli_edition_vol_and_tribunal_cites() {
    let opts = legal_citations::Options::default();

    let nsw = legal_citations::extract("Under s. 69B of the Anti-Discrimination Act 1977 N.S.W., relief follows.", &opts);
    assert!(
        nsw.iter().any(|c| c.span.text.contains("Anti-Discrimination Act 1977 N.S.W.")),
        "expected dotted N.S.W. statute extent: {nsw:#?}"
    );

    let ecli = legal_citations::extract("See MediaMarktSaturn, C-687/21, EU:C: 2024: 72, paragraph 66.", &opts);
    assert!(
        ecli.iter().any(|c| c.span.text == "C-687/21, EU:C: 2024: 72"
            && c.authority == legal_citations::Authority::Case),
        "expected spaced ECLI extent: {ecli:#?}"
    );

    let book = legal_citations::extract(
        "See Winfield & Jolowicz on Tort, 16th Edition, at pages 595-596, paragraph 17.6, and Woodfall Landlord and Tenant, Sweet & Maxwell, Release 43, paragraph 13.133.",
        &opts,
    );
    assert!(
        book.iter().any(|c| c.authority == legal_citations::Authority::Book && c.full_span.text.contains("Winfield")),
        "expected 16th Edition book citation: {book:#?}"
    );
    assert!(
        book.iter().any(|c| c.authority == legal_citations::Authority::Book && c.full_span.text.contains("Release 43")),
        "expected Release 43 book citation: {book:#?}"
    );

    let jour = legal_citations::extract(
        "GW Pring (1989), \u{201c}SLAPPs: Strategic Lawsuits\u{201d}, Pace Environmental Law Review, Vol. 7, No. 1, pp. 3-22.",
        &opts,
    );
    assert!(
        jour.iter().any(|c| c.authority == legal_citations::Authority::Journal && c.span.text.contains("Vol. 7, No. 1, pp. 3-22")),
        "expected Vol. N, No. M, pp. journal citation: {jour:#?}"
    );

    let cases = legal_citations::extract(
        "See Morris UKEAT/0023/15, SCCA 15 of 2010, and Lubrano (1993) 6 BPR 97457.",
        &opts,
    );
    assert!(cases.iter().any(|c| c.span.text == "UKEAT/0023/15"), "expected UKEAT docket: {cases:#?}");
    assert!(cases.iter().any(|c| c.span.text == "SCCA 15 of 2010"), "expected SCCA docket: {cases:#?}");
    assert!(cases.iter().any(|c| c.span.text == "(1993) 6 BPR 97457"), "expected BPR report: {cases:#?}");
}

#[test]
fn batch_a_lr_style_prefixes_and_article_ranges() {
    let opts = legal_citations::Options::default();

    let lr = legal_citations::extract("See Spencer v Williams (1871) LR 2 P & D 230 at 231.", &opts);
    assert!(
        lr.iter().any(|c| c.span.text == "(1871) LR 2 P & D 230"
            && c.style.as_ref().map(|s| s.text.as_str()) == Some("Spencer v Williams")),
        "expected (1871) LR core & clean style: {lr:#?}"
    );

    let act_ref = legal_citations::extract("Under s. 5 of that Act and s. 10 of the Criminal Code (Cth).", &opts);
    assert!(
        act_ref.iter().any(|c| c.span.text == "s. 5 of that Act"
            && c.style.as_ref().map(|s| s.text.as_str()) == Some("Act")),
        "expected style \"Act\" without \"that \": {act_ref:#?}"
    );
    assert!(
        act_ref.iter().any(|c| c.span.text == "s. 10 of the Criminal Code (Cth)"
            && c.style.as_ref().map(|s| s.text.as_str()) == Some("Criminal Code (Cth)")),
        "expected Criminal Code (Cth) style: {act_ref:#?}"
    );

    let stat = legal_citations::extract("Under the Commonwealth Racial Discrimination Act 1975, s. 9.", &opts);
    assert!(
        stat.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Racial Discrimination Act 1975")
            || c.span.text == "Racial Discrimination Act 1975"),
        "expected Racial Discrimination Act 1975 without leading Commonwealth: {stat:#?}"
    );

    let art = legal_citations::extract(
        "See also (2022) 1 Australian Journal of Law & Religion 116-17 and (1986) CCH Strata Titles Cases 30-068.",
        &opts,
    );
    assert!(
        art.iter().any(|c| c.span.text == "(2022) 1 Australian Journal of Law & Religion 116-17"),
        "expected article page range 116-17: {art:#?}"
    );
    assert!(
        art.iter().any(|c| c.span.text == "(1986) CCH Strata Titles Cases 30-068"),
        "expected looseleaf page 30-068: {art:#?}"
    );
}

#[test]
fn batch_b_pinpoints_and_online_styles() {
    let opts = legal_citations::Options::default();

    let chained = legal_citations::extract("See Smith v Jones (2015) 254 CLR 1 at 179 [12], 181 [21].", &opts);
    assert!(
        chained.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("at 179 [12], 181 [21]")),
        "expected chained comma pinpoint: {chained:#?}"
    );

    let at_cl = legal_citations::extract(
        "Under the Workplace Act 2009 (Cth), see s 5; compare at cl 14 and Pt 40 rr9 and 10.",
        &opts,
    );
    assert!(
        at_cl.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("at cl 14")
            && c.span.text == "at cl 14"),
        "expected leading 'at cl 14' in bare_provision_reference: {at_cl:#?}"
    );
    assert!(
        at_cl.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("Pt 40 rr9 and 10")),
        "expected compound Pt 40 rr9 and 10: {at_cl:#?}"
    );

    let para_br = legal_citations::extract("See [2024] EWHC 123 (KB) para [53] and paras [12]-[15].", &opts);
    assert!(
        para_br.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("para [53] and paras [12]-[15]")),
        "expected para [53] and paras [12]-[15] pinpoint: {para_br:#?}"
    );

    let pre_of = legal_citations::extract(
        "Consider s 82A of the amended Equal Opportunity Act 2010 (Vic) and sec 245 [of the Customs Act 1901 (Cth)].",
        &opts,
    );
    assert!(
        pre_of.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("s 82A")
            && c.span.text == "Equal Opportunity Act 2010 (Vic)"),
        "expected s 82A on amended foreign statute: {pre_of:#?}"
    );
    assert!(
        pre_of.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("sec 245")
            && c.span.text == "Customs Act 1901 (Cth)"),
        "expected sec 245 [of the ...] on foreign statute: {pre_of:#?}"
    );

    let online_pin = legal_citations::extract(
        "Exposure Drafts Consultation (29 January 2020) at 3. https://doi.org/10.55803/Z910U",
        &opts,
    );
    assert!(
        online_pin.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("at 3")),
        "expected 'at 3' pinpoint on online_grammar: {online_pin:#?}"
    );

    let online_author = legal_citations::extract(
        "Surden, Harry. “ChatGPT, Artificial Intelligence (AI) Large Language Models, and Law.” https://example.com/surden.pdf\n\nThe court dismissed the appeal. https://example.org/prose",
        &opts,
    );
    assert!(
        online_author.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str())
            == Some("Surden, Harry. “ChatGPT, Artificial Intelligence (AI) Large Language Models, and Law.”")),
        "expected Author. \"Title\". on online_grammar: {online_author:#?}"
    );
    assert!(
        !online_author.iter().any(|c| c.style.as_ref().is_some_and(|s| s.text.contains("dismissed the appeal"))),
        "must not attach prose sentence as style on bare URL: {online_author:#?}"
    );

    let online_ay = legal_citations::extract(
        "Jane Smith (2020) Privacy and Data Protection Law https://example.com/privacy",
        &opts,
    );
    assert!(
        online_ay.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str())
            == Some("Jane Smith (2020) Privacy and Data Protection Law")),
        "expected Author (YYYY) Title on online_grammar: {online_ay:#?}"
    );
}

#[test]
fn iteration1_us_footnotes_case_styles_hk_za_and_per_judge() {
    let opts = legal_citations::Options::default();

    let us = legal_citations::extract(
        "See Doe v. Roe, 100 F.4th 312 , 315 n.1 (1st Cir. 2024) and Immigr. & Naturalization Serv. v. Elias-Zacarias, 502 U.S. 478 (1992).",
        &opts,
    );
    assert!(
        us.iter().any(|c| c.span.text == "100 F.4th 312"
            && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("315 n.1")
            && c.parentheticals.iter().any(|p| p.content == "1st Cir. 2024")),
        "expected page n.1 pinpoint + court parenthetical: {us:#?}"
    );
    assert!(
        us.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str())
            == Some("Immigr. & Naturalization Serv. v. Elias-Zacarias")),
        "expected full Immigr. & ... style: {us:#?}"
    );

    let cw = legal_citations::extract(
        "R v Trade Practices Tribunal; Ex parte Tasmanian Breweries Pty Ltd (1970) 123 CLR 361 at 479 per Barwick CJ, 499-503. After Port of Melbourne Authority v Anshun Pty Ltd (1981) 147 CLR 589.",
        &opts,
    );
    assert!(
        cw.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str())
            == Some("R v Trade Practices Tribunal; Ex parte Tasmanian Breweries Pty Ltd")
            && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("at 479 per Barwick CJ, 499-503")),
        "expected ; Ex parte style and per-judge chained pinpoint: {cw:#?}"
    );
    assert!(
        cw.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str())
            == Some("Port of Melbourne Authority v Anshun Pty Ltd")),
        "expected After stripped before case style: {cw:#?}"
    );

    let particles = legal_citations::extract(
        "In de Lasala v de Lasala [1980] AC 546, per Atkin LJ at page 60. 58\u{2003}In de Souza v Minister (2015) 254 CLR 1 op 12.",
        &opts,
    );
    assert!(
        particles.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("de Lasala v de Lasala")
            && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("at page 60")),
        "expected de Lasala + per judge at page 60: {particles:#?}"
    );
    assert!(
        particles.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("de Souza v Minister")
            && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("op 12")),
        "expected de Souza without number/em-space/In and Afrikaans op 12: {particles:#?}"
    );

    let hk_sg = legal_citations::extract(
        "Order 62 of the Rules of the High Court (Cap. 4 sub. leg. A), s 12; section 31 of the Import and Export Ordinance (\nCap 60\n); Foo v Bar < 1996 > 3 SLR 92; Baz v Qux [1973\u{2013}1976] 1 HKC 467.",
        &opts,
    );
    assert!(
        hk_sg.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Rules of the High Court")
            && c.span.text == "Cap. 4 sub. leg. A"
            && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("Order 62 of the Rules of the High Court (Cap. 4 sub. leg. A), s 12")
            && c.pinpoints.len() == 2),
        "expected HK Cap sub. leg. with style and pre_of + trailing pin: {hk_sg:#?}"
    );
    assert!(
        hk_sg.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Import and Export Ordinance")
            && c.span.text == "Cap 60"
            && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("section 31")),
        "expected spaced/newline Cap 60 with style and pre_of pin: {hk_sg:#?}"
    );
    assert!(
        hk_sg.iter().any(|c| c.span.text == "< 1996 > 3 SLR 92"),
        "expected < 1996 > 3 SLR 92: {hk_sg:#?}"
    );
    assert!(
        hk_sg.iter().any(|c| c.span.text == "[1973\u{2013}1976] 1 HKC 467"),
        "expected [1973–1976] 1 HKC 467: {hk_sg:#?}"
    );

    let za_opts = legal_citations::Options {
        jurisdictions: Some(vec!["za".to_owned()]),
        ..legal_citations::Options::default()
    };
    let za = legal_citations::extract("See Hughes v Ridley 2015 6 SA 388 (WCC) and [2020]1 All SA 52 (SCA).", &za_opts);
    assert!(
        za.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Hughes v Ridley")
            && c.span.text == "2015 6 SA 388 (WCC)"),
        "expected ZA bare-year + (WCC): {za:#?}"
    );
    assert!(
        za.iter().any(|c| c.span.text.starts_with("[2020]1 All SA 52")),
        "expected ZA compact [2020]1 All SA 52: {za:#?}"
    );

    let eoa = legal_citations::extract(
        "Under the Equal Opportunity Act 2010 (Vic) (\u{2018}Vic EOA\u{2019}). Section 82A(1)(a) of amended Vic EOA applies.",
        &opts,
    );
    assert!(
        eoa.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Vic EOA")
            && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("Section 82A(1)(a)")),
        "expected pre_of_locator on defined multi-word statute short form Vic EOA: {eoa:#?}"
    );
}

#[test]
fn iteration2_wl_dockets_manu_wrapped_cites_india_supp_and_slash_pins() {
    let opts = legal_citations::Options {
        resolve: true,
        ..Default::default()
    };
    let text = concat!(
        "See Bijay Kumar Panigrahi and others Vrs. State of Orissa (AIR 2011 Orissa 174). ",
        "In Sapam Ongbi Loidang Devi and Ors. vs. Takhelkumbam Devi and Ors. (05.03.2004 - GUHC) : MANU/GH/0331/2004. ",
        "Matter of H.A.Y., 45 N.Y.3d 123 (2025). ",
        "Matter of D\u{2013}S\u{2013}, 12 F.4th 1 (2d Cir. 2021). ",
        "Tsolumba v. SelectQuote Ins. Servs., No. 5:22-CV-00712, 2023 WL 6146644, at *5 n.3 (N.D. Ohio Sept. 20, 2023). ",
        "In re Refco, Inc. Sec. Litig., No. 07 MDL 1902 GEL, 2009 WL 7242548, at *8 (S.D.N.Y. Nov. 13, 2009). ",
        "Union of India and Others v. Dr. J K Goel (1995) Supp. 3 SCC 161. ",
        "State v. X [1994] Supp. 4 SCR 67. ",
        "State v. Y [1963] Supp. 1 S.C.R. 439. ",
        "R v Z [l850] 1 DEN 565. ",
        "Datar Switchgears Ltd. v. Tata Finance Ltd. & another {(2000) 8 SCC 151}. ",
        "Vidyacharan Shukla v. Khubchand Baghel [AIR 1964 SC 1099]. ",
        "Privacy Act (R.S.C., 1985, c. P-21). ",
        "Smith v Jones [2020] UKSC 1, per Lord Neuberger, at \u{00a7}21-26. ",
        "Brown v Green [2020] UKSC 2 at 706 para 13. ",
        "Under Section 304, Part I and Section 304, Part-I of the Penal Code, Articles 226/227 of the Constitution, ",
        "Sections 306/498-A of the Act, Section 11 [6] of the Arbitration Act, and Section 11 of VATA 1994 and s 11 VATA 1994."
    );
    let out = legal_citations::extract(text, &opts);

    let has = |style: &str, cite: &str| {
        out.iter().any(|c| {
            c.style.as_ref().map(|s| s.text.as_str()) == Some(style) && c.span.text == cite
        })
    };
    assert!(has("Bijay Kumar Panigrahi and others Vrs. State of Orissa", "(AIR 2011 Orissa 174)"), "{out:#?}");
    assert!(has("Sapam Ongbi Loidang Devi and Ors. vs. Takhelkumbam Devi and Ors.", "(05.03.2004 - GUHC) : MANU/GH/0331/2004"), "{out:#?}");
    assert!(has("Matter of H.A.Y.", "45 N.Y.3d 123"), "{out:#?}");
    assert!(has("Matter of D\u{2013}S\u{2013}", "12 F.4th 1"), "{out:#?}");
    assert!(has("Tsolumba v. SelectQuote Ins. Servs.", "No. 5:22-CV-00712, 2023 WL 6146644"), "{out:#?}");
    assert!(has("In re Refco, Inc. Sec. Litig.", "No. 07 MDL 1902 GEL, 2009 WL 7242548"), "{out:#?}");
    assert!(has("Union of India and Others v. Dr. J K Goel", "(1995) Supp. 3 SCC 161"), "{out:#?}");
    assert!(has("State v. X", "[1994] Supp. 4 SCR 67"), "{out:#?}");
    assert!(has("State v. Y", "[1963] Supp. 1 S.C.R. 439"), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "[l850] 1 DEN 565"), "{out:#?}");
    assert!(has("Datar Switchgears Ltd. v. Tata Finance Ltd. & another", "{(2000) 8 SCC 151}"), "{out:#?}");
    assert!(has("Vidyacharan Shukla v. Khubchand Baghel", "[AIR 1964 SC 1099]"), "{out:#?}");
    assert!(has("Privacy Act", "(R.S.C., 1985, c. P-21)"), "{out:#?}");

    assert!(!out.iter().any(|c| c.form == Form::Unknown && c.span.text.contains("21")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "[2020] UKSC 1"
        && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("at \u{00a7}21-26")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "[2020] UKSC 2"
        && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("at 706 para 13")), "{out:#?}");

    let pins: Vec<&str> = out.iter().filter_map(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str())).collect();
    for expected in [
        "Section 304, Part I and Section 304, Part-I",
        "Articles 226/227",
        "Sections 306/498-A",
        "Section 11 [6]",
        "Section 11",
        "s 11",
    ] {
        assert!(pins.contains(&expected), "missing pin `{expected}` in {pins:?}");
    }
    assert!(
        out.iter().filter(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("VATA 1994")).count() == 2,
        "expected both VATA 1994 provisions: {out:#?}"
    );
}

#[test]
fn iteration3_lr_pinpoints_supra_and_ca_chapter() {
    let opts = legal_citations::Options::default();
    let sample = concat!(
        "See R. v. Chan Ta Hoi [1 9861 H.K.L.R. 1189. ",
        "In Spencer v Williams (1871) LR 2 P & D 230 at 235; ",
        "Foo v Bar [1889] LR 23 QBD 579; Baz v Qux (1873) LR 8 CP 107. ",
        "See Coulls v Bagot (1967) 119 CLR 460 at 479 per Barwick CJ, 499-503 per Windeyer J. ",
        "Under Foo Act 2000, section 257(1)(f), 50% thereof; s 4(bb)(ze) read together with s 5 as well as s 6 of the Foo Act 2000; ",
        "Article 6, §§ 1 and 3; Article 1 – Article 2(1); Section 304, Part- I of the Penal Code; Paragraph 28 Schedule 6 of the Foo Act 2000. ",
        "Notice Jordan v Smith [1999] 1 SCR 10 [Jordan]. Later Jordan (see [37] and [56]). ",
        "In this Court in Middlesbrough Borough Council v. TGWU and others (supra); ",
        "Supreme Court in Brown, supra note 4, 678-679 and 683-684 which holds. ",
        "See Human Rights Code, R.S.O. 1990, CHAPTER E.2 and Joined cases C-308/96 and C-94/97."
    );
    let out = legal_citations::extract(sample, &opts);
    let has = |style: &str, cite: &str| {
        out.iter().any(|c| {
            c.span.text == cite
                && c.style.as_ref().map(|s| s.text.as_str()) == Some(style)
        })
    };
    assert!(has("R. v. Chan Ta Hoi", "[1 9861 H.K.L.R. 1189"), "{out:#?}");
    assert!(has("Spencer v Williams", "(1871) LR 2 P & D 230"), "{out:#?}");
    assert!(has("Foo v Bar", "[1889] LR 23 QBD 579"), "{out:#?}");
    assert!(has("Baz v Qux", "(1873) LR 8 CP 107"), "{out:#?}");
    assert!(
        out.iter().any(|c| c.span.text == "(1967) 119 CLR 460"
            && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("at 479 per Barwick CJ, 499-503")),
        "expected per-judge pin list: {out:#?}"
    );
    assert!(
        out.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("section 257(1)(f)")),
        "expected 50% excluded from pin: {out:#?}"
    );
    assert!(
        out.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("s 4(bb)(ze) read together with s 5 as well as s 6")),
        "expected 2-letter subs and Commonwealth connectors: {out:#?}"
    );
    let pins: Vec<&str> = out.iter().filter_map(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str())).collect();
    assert!(pins.contains(&"Article 6, §§ 1 and 3"), "expected Article/Section in {pins:?}");
    assert!(pins.contains(&"Article 1 – Article 2(1)"), "expected Article-Article range in {pins:?}");
    assert!(pins.contains(&"Section 304, Part- I"), "expected Section, Part- I in {pins:?}\n{out:#?}");
    assert!(
        out.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("Paragraph 28 Schedule 6")),
        "expected Paragraph Schedule: {out:#?}"
    );
    assert!(
        out.iter().any(|c| c.span.text == "Jordan" && c.pinpoints.len() == 2),
        "expected (see [37] and [56]) pin on short-form reference: {out:#?}"
    );
    assert!(has("Middlesbrough Borough Council v. TGWU and others", "(supra)"), "{out:#?}");
    assert!(
        out.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Brown")
            && c.pinpoints.len() >= 2),
        "expected preamble stripped and multi-pin before which: {out:#?}"
    );
    assert!(has("Human Rights Code", "R.S.O. 1990, CHAPTER E.2"), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "Joined cases C-308/96 and C-94/97"), "{out:#?}");
}

#[test]
fn iteration4_pinpoints_court_suffixes_and_styles() {
    let text = concat!(
        "1. In Nationwide News v Wills (1992) 177 CLR 1 [19]: Deane and Toohey JJ [20] and Mason CJ [19].\n\n",
        "2. See also 1991 (4) SA 603 (D) at 608 E-H.\n",
        "29 Cohen v Cohen 2003 (1) SA 103 (C) at para 14. See 1952 (3) SA 809 (A) at 822D-F; ",
        "Pienaar Brothers Pty (Ltd) v Commissioner 2017 (6) SA 435 GP at par 110.\n\n",
        "3. In iRiver Hong Kong Ltd v Thakral Corporation (HK) Ltd [2008] 6 HKC 43, the court agreed; ",
        "see [1982] 1 MLJ 112 CA; [1960] MLJ 52 , PC; [1960] MLJ 67 at p 69A-D.\n\n",
        "4. The defendant relied upon by-law 5(1) in the Strata Schemes Management Act 1996, Schedule 1. ",
        "By-law 21.1(e) applies under that Act.\n\n",
        "5. See Section 13(1)(zd) and (ze).\n\n",
        "6. Making such a claim can constitute an 44 Batistatos v Roads and Traffic Authority (NSW) (2006) 226 CLR 256.\n\n",
        "45 PNJ v The Queen (2009) 83 ALJR 384.\n\n",
        "7. Under the Extension of Security of Tenure Act 62 of 1997 (\"ESTA\"), evicted ESTA occupiers differ from rights under ESTA.\n\n",
        "8. See Case [2020] HCA 5 [1]: Some Very Long Judicial Discussion Without Title Preceding Quotation \u{201c}Quoted text here\u{201d}."
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let pins: Vec<&str> = out.iter().filter_map(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str())).collect();
    assert!(pins.contains(&"[19]: Deane and Toohey JJ [20] and Mason CJ [19]"), "{pins:?}");
    assert!(pins.contains(&"at 608 E-H"), "{pins:?}");
    assert!(pins.contains(&"at 822D-F"), "{pins:?}");
    assert!(pins.contains(&"at p 69A-D"), "{pins:?}");
    assert!(pins.contains(&"by-law 5(1) in the Strata Schemes Management Act 1996, Schedule 1"), "{pins:?}");
    assert!(pins.contains(&"Section 13(1)(zd) and (ze)"), "{pins:?}");
    assert!(pins.contains(&"By-law 21.1(e)"), "{pins:?}");
    assert!(pins.contains(&"at par 110"), "{pins:?}");
    assert!(out.iter().any(|c| c.span.text == "2017 (6) SA 435 GP"), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "[1982] 1 MLJ 112 CA"), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "[1960] MLJ 52 , PC"), "{out:#?}");
    assert!(out.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Cohen v Cohen")), "{out:#?}");
    assert!(out.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("iRiver Hong Kong Ltd v Thakral Corporation (HK) Ltd")), "{out:#?}");
    assert!(out.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Batistatos v Roads and Traffic Authority (NSW)")), "{out:#?}");
    assert_eq!(out.iter().filter(|c| c.span.text == "ESTA").count(), 1, "{out:#?}");
}

#[test]
fn iteration5_pinpoints_urls_and_styles() {
    let text = concat!(
        "1. Under Article 706-53-5 of the Code of Criminal Procedure.\n\n",
        "2. See Supreme Court Rules; Pt 20 r10, Pt 40 rr9 and 10, Pt 42 r11(1), Pt 42 r13.\n\n",
        "3. Unions NSW v New South Wales (2019) 264 CLR 595, 614 [40] (Kiefel CJ, Bell and Keane JJ), 661 [180] (Edelman J), 628 [84] (Gageler J dissenting on this point).\n\n",
        "4. In Whitbread & Co, Limited v Watt [1902] 1 Ch 835, 838 Vaughan Williams L J said:\n\n",
        "5. By the Act of 1857 the court was created.\n\n",
        "6. Conduct of that earlier action58. The constraint on the conduct of A in such 58 Effem Foods Pty Ltd v Trawl Industries of Australia Pty Ltd (1993) 43 FCR 510.\n\n",
        "7. 20-23  15 Metcash Trading Ltd v Commissioner 2001 (1) SA 1109 (CC); see Malik v Birmingham UKEAT/0098/16/BA.\n\n",
        "8. Compare C-389/98 P [2000] ECR I-3367 and Joined Cases 112/73 and 114 to 145/73.\n\n",
        "9. Guide: https://legal.un.org/ilc/guide/1_15.shtml.the scope.\n\n",
        "10. Bliss, John. \u{201c}Teaching Law in the Age of Generative AI.\u{201d} Jurimetrics Journal 64, no 2 (2024): 111\u{2013}134. https://www.americanbar.org/example.pdf. ",
        "Surden, Harry. \u{201c}ChatGPT, Artificial Intelligence (AI) Large Language Models, and Law.\u{201d} Fordham Law Review, no 92 (2024): 24\u{2013}15. https://fordhamlawreview.org/example.pdf."
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let pins: Vec<&str> = out.iter().filter_map(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str())).collect();
    assert!(pins.contains(&"Article 706-53-5"), "{pins:?}");
    assert!(pins.contains(&"Pt 20 r10, Pt 40 rr9 and 10, Pt 42 r11(1), Pt 42 r13"), "{pins:?}");
    assert!(pins.contains(&"614 [40] (Kiefel CJ, Bell and Keane JJ), 661 [180] (Edelman J), 628 [84]"), "{pins:?}");
    assert!(pins.contains(&"838"), "{pins:?}");
    assert!(out.iter().any(|c| c.span.text == "Act of 1857"), "{out:#?}");
    assert!(out.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Effem Foods Pty Ltd v Trawl Industries of Australia Pty Ltd")), "{out:#?}");
    assert!(out.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Metcash Trading Ltd v Commissioner")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "UKEAT/0098/16/BA"), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "C-389/98 P"), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "Joined Cases 112/73 and 114 to 145/73"), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "https://legal.un.org/ilc/guide/1_15.shtml"), "{out:#?}");
    assert!(
        out.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Bliss, John. \u{201c}Teaching Law in the Age of Generative AI.\u{201d}")
            && c.span.text == "Jurimetrics Journal 64, no 2 (2024): 111\u{2013}134. https://www.americanbar.org/example.pdf"),
        "{out:#?}"
    );
    assert!(
        out.iter().any(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Surden, Harry. \u{201c}ChatGPT, Artificial Intelligence (AI) Large Language Models, and Law.\u{201d}")
            && c.span.text == "Fordham Law Review, no 92 (2024): 24\u{2013}15. https://fordhamlawreview.org/example.pdf"),
        "{out:#?}"
    );
}

#[test]
fn iteration6_boundaries_divisions_and_pinpoints() {
    let text = concat!(
        "In Saraki v. Kotoye (1992) 9 NWLR (pt 264) 156 at 188 - 189. ",
        "Also Morohunfola v. Kwara State College (1990) 4 NWLR (Part 145) 528. ",
        "And Okonkwo v. State (2024) 5 NWLR (Pt. 1930) 61 C.A. and Ojo v. Ade [2019] 2 NWLR (Pt. 1656) 247 SC. ",
        "See Lim v. Lee [1989] 1 CLJ (Rep) 108 SC and Public Prosecutor v. Tan [1988] 1 MLJ 13, SC and Smith v. Jones [1958] AC 450 P. C. ",
        "Chief Ojo v. State (1996) 6 NWLR (Pt. 454) 272 @ 294; Odofin v. State (1992) 3 NWLR (Pt. 229) 350 @(sic) 332; Okeke v. State [2013] 17 NWLR (pt1382) 96 at121. ",
        "Croly v Good 2010 EWHC 1 Ch paras 117 and 119. ",
        "Connolly v DPP [2007] EWHC 37 (at [18]); ",
        "Arumugam v. State [(2008) 15 SCC 590 at 595]. ",
        "Manley B. States Ltd. v. Benedek [ 1941 ] 1 All E.R. 248. ",
        "See http://section15.ca/blog/2008/03/14/womens_court/\u{201c}Your Honour.\u{201d} ",
        "And see Cornel Law, \u{2018}The Insanity Defence\u{2019} <http://www.law.cornel.edu/background/insane/insanity.html>."
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |cite: &str, style: Option<&str>, pin: Option<&str>| {
        out.iter().any(|c| {
            c.span.text == cite
                && style.is_none_or(|s| c.style.as_ref().map(|st| st.text.as_str()) == Some(s))
                && pin.is_none_or(|p| c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(p))
        })
    };
    assert!(has("(1992) 9 NWLR (pt 264) 156", Some("Saraki v. Kotoye"), Some("at 188 - 189")), "{out:#?}");
    assert!(has("(1990) 4 NWLR (Part 145) 528", Some("Morohunfola v. Kwara State College"), None), "{out:#?}");
    assert!(has("(2024) 5 NWLR (Pt. 1930) 61 C.A.", Some("Okonkwo v. State"), None), "{out:#?}");
    assert!(has("[2019] 2 NWLR (Pt. 1656) 247 SC", Some("Ojo v. Ade"), None), "{out:#?}");
    assert!(has("[1989] 1 CLJ (Rep) 108 SC", Some("Lim v. Lee"), None), "{out:#?}");
    assert!(has("[1988] 1 MLJ 13, SC", Some("Public Prosecutor v. Tan"), None), "{out:#?}");
    assert!(has("[1958] AC 450 P. C.", Some("Smith v. Jones"), None), "{out:#?}");
    assert!(has("(1996) 6 NWLR (Pt. 454) 272", Some("Chief Ojo v. State"), Some("@ 294")), "{out:#?}");
    assert!(has("(1992) 3 NWLR (Pt. 229) 350", Some("Odofin v. State"), Some("@(sic) 332")), "{out:#?}");
    assert!(has("[2013] 17 NWLR (pt1382) 96", Some("Okeke v. State"), Some("at121")), "{out:#?}");
    assert!(has("2010 EWHC 1 Ch", Some("Croly v Good"), Some("paras 117 and 119")), "{out:#?}");
    assert!(has("[2007] EWHC 37", Some("Connolly v DPP"), Some("at [18]")), "{out:#?}");
    assert!(has("(2008) 15 SCC 590", Some("Arumugam v. State"), Some("at 595")), "{out:#?}");
    assert!(has("[ 1941 ] 1 All E.R. 248", Some("Manley B. States Ltd. v. Benedek"), None), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "http://section15.ca/blog/2008/03/14/womens_court/"), "{out:#?}");
    assert!(has("http://www.law.cornel.edu/background/insane/insanity.html", Some("Cornel Law, \u{2018}The Insanity Defence\u{2019}"), None), "{out:#?}");
}

#[test]
fn iteration7_ph_statutes_ilr_ranges_and_parens() {
    let text = concat!(
        "Under the Anti-Graft and Corrupt Practices Act (Republic Act No. 3019) and PD 478. ",
        "Also C.A. No. 141. ",
        "Compare the German Criminal Code (GCC) (section 89a) and Directive (EU) 2017/541 (Article 9). ",
        "See Empress (1908) ILR 30 All 525 at 533-534. ",
        "Ibid [56-58].\n\n",
        "The court may order the employer to make a 124 Ramsey Food Processing Pty Ltd v Tomlinson [2014] NSWCA 237 at [91].\n\npayment to or in respect of that person."
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |cite: &str, style: Option<&str>, pin: Option<&str>| {
        out.iter().any(|c| {
            c.span.text == cite
                && style.is_none_or(|s| c.style.as_ref().map(|st| st.text.as_str()) == Some(s))
                && pin.is_none_or(|p| c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(p))
        })
    };
    assert!(has("Republic Act No. 3019", Some("Anti-Graft and Corrupt Practices Act"), None), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "PD 478" && c.format == Some(legal_citations::Format::StatuteVolume)), "{out:#?}");
    assert!(has("German Criminal Code", None, Some("section 89a")), "{out:#?}");
    assert!(has("Directive (EU) 2017/541", None, Some("Article 9")), "{out:#?}");
    assert!(has("(1908) ILR 30 All 525", None, Some("at 533-534")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "Ibid" && c.pinpoints.iter().any(|p| p.first == "56" && p.last.as_deref() == Some("58"))), "{out:#?}");
    assert!(has("[2014] NSWCA 237", Some("Ramsey Food Processing Pty Ltd v Tomlinson"), Some("at [91]")), "{out:#?}");
}

#[test]
fn iteration8_treaties_eu_styles_footnotes_and_short_jur() {
    let text = concat!(
        "See art 18 of the International Covenant on Economic, Social and Cultural Rights, opened for signature 16 December 1966, 993 UNTS 3 (entered into force 3 January 1976). ",
        "Also Agreement Establishing the Caribbean Court of Justice (adopted 14 February 2001, entered into force 23 July 2002) 2255 UNTS 319. ",
        "Compare the judgment of 15 February 2017, Natural Instinct Dog and Cat food as nature intended (T\u{2011}30/16, not published, EU:T:2017:77) ",
        "and judgment of 25 January 2024 in MediaMarktSaturn, C-687/21, EU:C: 2024: 72, paragraph 66. ",
        "It was a sham and more 129 Fair Work Ombudsman v Ramsey Food Processing Pty Ltd (2011) 198 FCR 174 at 190 [57]. 130 Fair Work Ombudsman v Ramsey Food Processing Pty Ltd (2011) 198 FCR 174 at 204. ",
        "Under the Criminal Code Act 1995 (Cth), Criminal Code (Cth), ss 268.11, 268.121."
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |cite: &str, style: Option<&str>, pin: Option<&str>| {
        out.iter().any(|c| {
            c.span.text == cite
                && style.is_none_or(|s| c.style.as_ref().map(|st| st.text.as_str()) == Some(s))
                && pin.is_none_or(|p| c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(p))
        })
    };
    assert!(
        has(
            "opened for signature 16 December 1966, 993 UNTS 3 (entered into force 3 January 1976)",
            Some("International Covenant on Economic, Social and Cultural Rights"),
            Some("art 18"),
        ),
        "{out:#?}"
    );
    assert!(
        has(
            "(adopted 14 February 2001, entered into force 23 July 2002) 2255 UNTS 319",
            Some("Agreement Establishing the Caribbean Court of Justice"),
            None,
        ),
        "{out:#?}"
    );
    assert!(
        has(
            "(T\u{2011}30/16, not published, EU:T:2017:77)",
            Some("Natural Instinct Dog and Cat food as nature intended"),
            None,
        ),
        "{out:#?}"
    );
    assert!(
        has("C-687/21, EU:C: 2024: 72", Some("MediaMarktSaturn"), Some("paragraph 66")),
        "{out:#?}"
    );
    assert!(
        out.iter().filter(|c| c.span.text == "(2011) 198 FCR 174")
            .all(|c| c.style.as_ref().map(|s| s.text.as_str()) == Some("Fair Work Ombudsman v Ramsey Food Processing Pty Ltd")),
        "{out:#?}"
    );
    assert!(
        out.iter().any(|c| {
            c.span.text == "Criminal Code (Cth)"
                && c.full_span.text == "Criminal Code (Cth), ss 268.11, 268.121"
                && c.style.as_ref().map(|s| s.text.as_str()) == Some("Criminal Code (Cth)")
        }),
        "{out:#?}"
    );
}

#[test]
fn iteration9_law_commission_treaty_qualifiers_and_pdf_footnotes() {
    let text = concat!(
        "1 See Law Reform Commission Consultation Paper Legislation Directory: Towards a Best Practice Model (LRC CP 49-2008), at paragraph 1.30. ",
        "Also Law Reform Commission Report on Land Law (LRC 70 \u{2013} 2003) at 50. ",
        "Compare Revised Treaty of Chaguaramas establishing the Caribbean Community (adopted 5 July 2001, entered into force 1 January 2006) 2259 UNTS 293 ",
        "and Vienna Convention on the Law of Treaties (adopted 23 May 1969, entered into force 27 January 1980) 1155 UNTS 331, art 27.\n",
        "was liable under the Workers\n\n133 Sharrment Pty Ltd v Official Trustee in Bankruptcy (1988) 18 FCR 449.\n",
        "But as was stated in R v Shanahan:\n\n77 Walton (1851) 1 Legge 706 at 707."
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |cite: &str, style: Option<&str>, pin: Option<&str>| {
        out.iter().any(|c| {
            c.span.text == cite
                && style.is_none_or(|s| c.style.as_ref().map(|st| st.text.as_str()) == Some(s))
                && pin.is_none_or(|p| c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(p))
        })
    };
    assert!(
        has("(LRC CP 49-2008)", Some("Law Reform Commission Consultation Paper Legislation Directory: Towards a Best Practice Model"), Some("at paragraph 1.30")),
        "{out:#?}"
    );
    assert!(
        has("(LRC 70 \u{2013} 2003)", Some("Law Reform Commission Report on Land Law"), Some("at 50")),
        "{out:#?}"
    );
    assert!(
        has(
            "(adopted 5 July 2001, entered into force 1 January 2006) 2259 UNTS 293",
            Some("Revised Treaty of Chaguaramas establishing the Caribbean Community"),
            None,
        ),
        "{out:#?}"
    );
    assert!(
        has(
            "(adopted 23 May 1969, entered into force 27 January 1980) 1155 UNTS 331",
            Some("Vienna Convention on the Law of Treaties"),
            Some("art 27"),
        ),
        "{out:#?}"
    );
    assert!(
        has("(1988) 18 FCR 449", Some("Sharrment Pty Ltd v Official Trustee in Bankruptcy"), None),
        "{out:#?}"
    );
    assert!(has("(1851) 1 Legge 706", Some("Walton"), Some("at 707")), "{out:#?}");
}

#[test]
fn iteration10_echr_eu_law_commission_works_and_signals() {
    let text = concat!(
        "Convention for the Protection of Human Rights and Fundamental Freedoms, 4 November 1950, 213 UNTS 221. ",
        "Breach of Article 5 par. 1, 2 and 4 (art. 5-1, art. 5-2, art. 5-4) of the Convention.\n",
        "I. THE ALLEGED BREACH OF ARTICLE 5 PAR. 1 (art. 5-1)\n",
        "See Council Regulation No 723/2004, Commission Delegated Regulation 2018/625, and Council Regulation (EEC) No 1408/71.\n",
        "\u{20ac}0.95\n\nReport on Civil Liability for Animals (LRC 2-1982) (May 1982)\n",
        "3.17  First (Annual) Report (LRC 1-1981) (March 1981)\n",
        "(April 1985)\nReport on the Hague Convention on the Civil Aspects of International Child Abduction and Some Related Matters (LRC 12-1985) (June 1985)\n",
        "Under the Judicial Separation and Family Law Reform Act, 1989 and Moreover the Act of 1961.\n",
        "21 Eg Gleeson v J Wippell & Co Ltd [1977] 1 WLR 510; Stephen CJ. See R v Cummings (1846) 1 Legge 289."
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |span_txt: &str, style_txt: Option<&str>| {
        out.iter().any(|c| {
            c.span.text == span_txt
                && style_txt.is_none_or(|s| c.style.as_ref().map(|st| st.text.as_str()) == Some(s))
        })
    };
    assert!(
        has("Article 5 par. 1, 2 and 4 (art. 5-1, art. 5-2, art. 5-4) of the Convention", Some("Convention")),
        "{out:#?}"
    );
    assert!(has("ARTICLE 5 PAR. 1 (art. 5-1)", None), "{out:#?}");
    assert!(!out.iter().any(|c| c.span.text == "art. 5-1"), "{out:#?}");
    assert!(has("Council Regulation No 723/2004", None), "{out:#?}");
    assert!(has("Commission Delegated Regulation 2018/625", None), "{out:#?}");
    assert!(has("Council Regulation (EEC) No 1408/71", None), "{out:#?}");
    assert!(
        has("(LRC 2-1982) (May 1982)", Some("Report on Civil Liability for Animals")),
        "{out:#?}"
    );
    assert!(has("(LRC 1-1981) (March 1981)", Some("First (Annual) Report")), "{out:#?}");
    assert!(
        has(
            "(LRC 12-1985) (June 1985)",
            Some("Report on the Hague Convention on the Civil Aspects of International Child Abduction and Some Related Matters")
        ),
        "{out:#?}"
    );
    assert!(has("Judicial Separation and Family Law Reform Act, 1989", None), "{out:#?}");
    assert!(has("Act of 1961", None), "{out:#?}");
    assert!(has("[1977] 1 WLR 510", Some("Gleeson v J Wippell & Co Ltd")), "{out:#?}");
    assert!(has("(1846) 1 Legge 289", Some("R v Cummings")), "{out:#?}");
}

#[test]
fn iteration11_jur_codes_eu_cases_coordinated_statutes_and_dotted_cues() {
    let text = "\
See the Crimes Against Humanity and War Crimes Act 2000 (Can), s. 4.\n\
In my Opinion in HR Rail (C-485/20, EU:C:2021:916, point 59), and Judgment of 10 February 2022, HR Rail (C\u{2011}485/20, EU:C:2022:85, paragraph 26).\n\
Judgment of 9 January 2024, G. and Others (Appointment of judges) (C\u{2011}181/21 and C\u{2011}269/21, EU:C:2024:1).\n\
See (Case T-411/07) and (Case C-639/23 P(R)).\n\
The Child, Youth and Family Enhancement Act, RSA 2000, c. C-12, s. 57.3 applies.\n\
UN Convention on the Rights of Persons with Disabilities, 1249 U.N.T.S. 13, Can. T.S. 1982 No. 31.\n\
Energy and Paperworkers Union, Local 30 v Irving Pulp & Paper Ltd, 2013 SCC 34.\n";

    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |cite_sub: &str, style: Option<&str>| {
        out.iter().any(|c| {
            c.span.text.contains(cite_sub)
                && style.is_none_or(|s| c.style.as_ref().map(|st| st.text.as_str()) == Some(s))
        })
    };
    let has_pin = |cite_sub: &str, pin: &str| {
        out.iter().any(|c| {
            c.span.text.contains(cite_sub)
                && c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(pin)
        })
    };

    assert!(has("Crimes Against Humanity and War Crimes Act 2000 (Can)", None), "{out:#?}");
    assert!(has("C-485/20, EU:C:2021:916", Some("HR Rail")), "{out:#?}");
    assert!(has_pin("EU:C:2021:916", "point 59"), "{out:#?}");
    assert!(has("C\u{2011}485/20, EU:C:2022:85", Some("HR Rail")), "{out:#?}");
    assert!(
        has("(C\u{2011}181/21 and C\u{2011}269/21, EU:C:2024:1)", None),
        "{out:#?}"
    );
    assert!(out.iter().any(|c| c.span.text == "Case T-411/07"), "{out:#?}");
    assert!(!out.iter().any(|c| c.span.text == "(Case T-411/07)"), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "Case C-639/23 P(R)"), "{out:#?}");
    assert!(
        !out.iter().any(|c| c.span.text == "(R)"),
        "unexpected Virginia (R) false positive: {out:#?}"
    );
    assert!(has("RSA 2000, c. C-12", Some("Child, Youth and Family Enhancement Act")), "{out:#?}");
    assert!(
        !out.iter().any(|c| c.span.text.contains("S. 1982")),
        "unexpected Can. T.S. 1982 pin false positive: {out:#?}"
    );
    assert!(
        has(
            "2013 SCC 34",
            Some("Energy and Paperworkers Union, Local 30 v Irving Pulp & Paper Ltd")
        ),
        "{out:#?}"
    );
}

#[test]
fn iteration12_relator_conjoined_semicolons_court_paren_refs_and_eurlex() {
    let text = "\
Attorney-General (Q); Ex rel Duncan v Andrews (1979) 145 CLR 1.\n\
Ayinde v London Borough of Haringey; Al-Haroun v Qatar National Bank [2025] EWHC 1383 (Admin).\n\
Case Law Cited I.G. (Karmik) v. Prahalad Mani Tripathi, (2010) 1 SCC 1.\n\
Dinesh Dalmia vs. C.B.I, reported as 2007 AIR SCW 6112.\n\
( Regulation No 1408/71 of the Council, Art . 73 ).\n\
Hlumisa Investment Holdings v Kirkinis 2020 3 All SA 650 (SCA).\n\
See Hlumisa v Kirkinis (GP) para 2.\n\
Jordan v Sol Barbados Ltd (12 August 2021); Jupiter General Insurance Co Ltd v Schroff [1937] 3 All ER 67.\n";

    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let resolutions = resolve_with_reasons(&out);
    let has = |cite_sub: &str, style: Option<&str>| {
        out.iter().any(|c| {
            c.span.text.contains(cite_sub)
                && style.is_none_or(|s| c.style.as_ref().map(|st| st.text.as_str()) == Some(s))
        })
    };
    let has_pin = |cite_sub: &str, pin: &str| {
        out.iter().any(|c| {
            c.span.text.contains(cite_sub)
                && c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(pin)
        })
    };

    assert!(
        has("(1979) 145 CLR 1", Some("Attorney-General (Q); Ex rel Duncan v Andrews")),
        "{out:#?}"
    );
    assert!(
        has(
            "[2025] EWHC 1383 (Admin)",
            Some("Ayinde v London Borough of Haringey; Al-Haroun v Qatar National Bank")
        ),
        "{out:#?}"
    );
    assert!(
        has("(2010) 1 SCC 1", Some("I.G. (Karmik) v. Prahalad Mani Tripathi")),
        "{out:#?}"
    );
    assert!(has("2007 AIR SCW 6112", Some("Dinesh Dalmia vs. C.B.I")), "{out:#?}");
    assert!(has("Regulation No 1408/71 of the Council", None), "{out:#?}");
    assert!(has_pin("Regulation No 1408/71 of the Council", "Art . 73"), "{out:#?}");
    assert!(
        has("Hlumisa v Kirkinis (GP)", Some("Hlumisa v Kirkinis (GP)"))
            && has_pin("Hlumisa v Kirkinis (GP)", "para 2"),
        "{out:#?}"
    );
    let gp_idx = out.iter().find(|c| c.span.text == "Hlumisa v Kirkinis (GP)").unwrap().index;
    assert_eq!(resolutions.iter().find(|r| r.index == gp_idx).unwrap().antecedent, None);
    assert!(has("[1937] 3 All ER 67", Some("Jupiter General Insurance Co Ltd v Schroff")), "{out:#?}");

    // Same parties in two different courts must stay distinct authorities, and `(hereinafter ... (GP))`
    // must bind subsequent `Hlumisa v Kirkinis (GP)` references to the (GP) decision rather than (SCA).
    let two_courts = concat!(
        "Hlumisa Investment Holdings (RF) Ltd v Kirkinis 2020 3 All SA 650 (SCA).\n",
        "Hlumisa Investment Holdings (RF) Ltd v Kirkinis 2019 (4) SA 569 (GP) ",
        "(hereinafter Hlumisa v Kirkinis (GP)) para 28.\n",
        "Hlumisa v Kirkinis (GP) para 27.\n",
    );
    let out2 = legal_citations::extract(two_courts, &legal_citations::Options::default());
    let res2 = resolve_with_reasons(&out2);
    let sca_idx = out2.iter().find(|c| c.span.text == "2020 3 All SA 650 (SCA)").unwrap().index;
    let gp_full = out2.iter().find(|c| c.span.text == "2019 (4) SA 569 (GP)").unwrap();
    let gp_ref = out2.iter().find(|c| c.span.text == "Hlumisa v Kirkinis (GP)").unwrap();
    assert_ne!(sca_idx, gp_full.index);
    assert_eq!(gp_full.explicit_short_name.as_deref(), Some("Hlumisa v Kirkinis (GP)"));
    assert_eq!(res2.iter().find(|r| r.index == gp_ref.index).unwrap().antecedent, Some(gp_full.index));
    assert_eq!(authorities(&out2), vec![vec![sca_idx], vec![gp_full.index, gp_ref.index]], "{out2:#?}");
    // Multi-byte UTF-8 around the 200-byte link_lead_start lookback must never split a codepoint.
    let utf8_pad = format!("{} online: <https://example.org/a>.", "‘".repeat(70));
    assert!(!legal_citations::extract(&utf8_pad, &legal_citations::Options::default()).is_empty());
}

#[test]
fn iteration13_uk_si_cw_bracket_dockets_and_nobiliary_particles() {
    let text = concat!(
        "Value Added Tax (Tour Operators) Order 1987 (SI 1987/1806), as amended by Value Added Tax (Tour Operators) (Amendment) (EU Exit) Regulations 2019 (SI 2019/73) (‘the TOMS Order’).\n",
        "Articles 306 to 310 of Council Directive 2006/112/EC (the Principal VAT Directive or ‘PVD’). See Articles 306 to 310 PVD.\n",
        "Revised Treaty of Chaguaramas (‘RTC’ or ‘the Treaty’).\n",
        "Under the second paragraph of Article 8 and point (c) of the first paragraph of Article 79. See Article 270 quater 1.\n",
        "Under Article 706-53-9, I consider that 4 & 5 Will & Mar c 18, 1 & 2 Geo. V. c. 57, and Supreme Court Rules 1979 (S.I. 1979 No. 807) apply.\n",
        "In De Hayney v Ali (1986) Mag. App. No 169 of 1984 and Alexander v Rampersad (1998) Civ. App. No 11 of 1989.\n",
        "See R (Preservation Ltd) v Greater Manchester Magistrates’ Court. He appealed. de Lasala v de Lasala [1979] HKLR 214.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |cite: &str, style: Option<&str>, pin: Option<&str>| {
        out.iter().any(|c| {
            c.span.text == cite
                && style.is_none_or(|s| c.style.as_ref().map(|st| st.text.as_str()) == Some(s))
                && pin.is_none_or(|p| c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(p))
        })
    };
    assert!(has("(SI 1987/1806)", Some("Value Added Tax (Tour Operators) Order 1987"), None), "{out:#?}");
    assert!(
        out.iter().find(|c| c.span.text == "(SI 2019/73)").unwrap().explicit_short_name.is_none(),
        "{out:#?}"
    );
    assert_eq!(
        out.iter().find(|c| c.span.text == "Council Directive 2006/112/EC").unwrap().explicit_short_name.as_deref(),
        Some("PVD")
    );
    assert_eq!(
        out.iter().find(|c| c.span.text == "Revised Treaty of Chaguaramas").unwrap().explicit_short_name.as_deref(),
        Some("RTC")
    );
    assert!(has("Articles 306 to 310 PVD", Some("PVD"), Some("Articles 306 to 310")), "{out:#?}");
    assert!(has("second paragraph of Article 8", None, Some("second paragraph of Article 8")), "{out:#?}");
    assert!(has("point (c) of the first paragraph of Article 79", None, Some("point (c) of the first paragraph of Article 79")), "{out:#?}");
    assert!(has("Article 270 quater 1", None, Some("Article 270 quater 1")), "{out:#?}");
    assert!(has("Article 706-53-9", None, Some("Article 706-53-9")), "{out:#?}");
    assert!(has("4 & 5 Will & Mar c 18", None, None), "{out:#?}");
    assert!(has("1 & 2 Geo. V. c. 57", None, None), "{out:#?}");
    assert!(has("(S.I. 1979 No. 807)", Some("Supreme Court Rules 1979"), None), "{out:#?}");
    assert!(has("(1986) Mag. App. No 169 of 1984", Some("De Hayney v Ali"), None), "{out:#?}");
    assert!(has("(1998) Civ. App. No 11 of 1989", Some("Alexander v Rampersad"), None), "{out:#?}");
    assert!(has("R (Preservation Ltd) v Greater Manchester Magistrates’ Court", Some("R (Preservation Ltd) v Greater Manchester Magistrates’ Court"), None), "{out:#?}");
    assert!(has("[1979] HKLR 214", Some("de Lasala v de Lasala"), None), "{out:#?}");
}

#[test]
fn iteration14_compound_legislative_locators_and_ibid_guards() {
    let text = concat!(
        "See section 252(2) and Schedule 9 of the Securities Ordinance 1995.\n",
        "Under Annex VIII, Art. 11(2) of the Staff Regulations and Schedules 3, 4 and 5 and Part 1 of the Companies Act 1985.\n",
        "Also section 58[2] and [5] of the Criminal Code 1995.\n",
        "1. Smith v Jones [2020] UKSC 1; Doe, Unpublished Notes (2022); ibid at 12.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has_pin = |pin: &str| out.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some(pin));
    assert!(has_pin("section 252(2) and Schedule 9"), "{out:#?}");
    assert!(has_pin("Annex VIII, Art. 11(2)"), "{out:#?}");
    assert!(has_pin("Schedules 3, 4 and 5 and Part 1"), "{out:#?}");
    assert!(has_pin("section 58[2] and [5]"), "{out:#?}");
    let ibid = out.iter().find(|c| c.span.text == "ibid").unwrap();
    assert_eq!(ibid.antecedent, None, "{out:#?}");
}

#[test]
fn iteration15_echr_app_decimal_sub_and_pre_of() {
    let text = concat!(
        "See Hirst v United Kingdom (No 2) App No 74025/01 (ECHR, 10 October 2005).\n",
        "Under s. 170(1), (17.1) and 170(3) of the former Evidence Act 1995 and s 8 of the repealed Companies Act 1985.\n",
        "As reviewed in paragraphs 28 to 34 of Smith v Jones [2020] UKSC 1 and paragraphs 12 to 15 of Smith v Jones (supra).\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |cite: &str, pin: Option<&str>| {
        out.iter().any(|c| {
            (c.span.text == cite || c.style.as_ref().is_some_and(|s| s.text == cite))
                && pin.is_none_or(|p| c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(p))
        })
    };
    assert!(has("App No 74025/01", None), "{out:#?}");
    assert!(has("Evidence Act 1995", Some("s. 170(1), (17.1) and 170(3)")), "{out:#?}");
    assert!(has("Companies Act 1985", Some("s 8")), "{out:#?}");
    assert!(has("[2020] UKSC 1", Some("paragraphs 28 to 34")), "{out:#?}");
    assert!(has("(supra)", Some("paragraphs 12 to 15")), "{out:#?}");
}

#[test]
fn iteration16_direct_pre_locator_and_statute_lead_in() {
    let text = concat!(
        "See s 35 Age Discrimination Act 2004 (Cth) and section 5[3] Terrorism Act 2006.\n",
        "Under s.7A Defamation Act 1974 and ss.352 and 195 Crimes Act 1900.\n",
        "The Sex Discrimination Act 1984 (Cth) ('SDA') applies; compare Section 37 SDA and s. 7 Charter.\n",
        "As the Evidence Act 1995 provides, compare s. 12\nCrimes Act 1900 and In paragraph 12 Companies Act 1995.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |cite: &str, pin: Option<&str>| {
        out.iter().any(|c| {
            (c.span.text == cite || c.style.as_ref().is_some_and(|s| s.text == cite))
                && pin.is_none_or(|p| c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(p))
        })
    };
    assert!(has("Age Discrimination Act 2004 (Cth)", Some("s 35")), "{out:#?}");
    assert!(has("Terrorism Act 2006", Some("section 5[3]")), "{out:#?}");
    assert!(has("Defamation Act 1974", Some("s.7A")), "{out:#?}");
    assert!(has("Crimes Act 1900", Some("ss.352 and 195")), "{out:#?}");
    assert!(has("SDA", Some("Section 37")), "{out:#?}");
    assert!(has("Charter", Some("s. 7")), "{out:#?}");
    assert!(has("Evidence Act 1995", None), "{out:#?}");
    assert!(!out.iter().any(|c| c.span.text.starts_with("As the ")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "Companies Act 1995" && c.fields.pin_cite.is_none()), "{out:#?}");
}

#[test]
fn iteration17_acronym_validation_multi_para_ibid_proviso_and_ff() {
    let text = concat!(
        "Under the proviso to section 83(1) of the Evidence Act 1995 (the 'EA') and the second proviso to s. 147 of the Companies Act 1985.\n",
        "The Decision implementing Article 43 of the Staff Regulations (the 'GIP 43') applies; see Article 8(11) of the GIP 43.\n",
        "See Smith v Jones [2020] UKSC 1, pp. 57 ff., 99 ff., 135 ff.; Brown v Green [2021] UKSC 2.\n\n",
        "29 ibid. at 60.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    assert!(out.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("proviso to section 83(1)")), "{out:#?}");
    assert!(out.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("second proviso to s. 147")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "Evidence Act 1995" && c.explicit_short_name.as_deref() == Some("EA")), "{out:#?}");
    assert!(!out.iter().any(|c| c.explicit_short_name.as_deref() == Some("GIP 43")), "{out:#?}");
    assert!(out.iter().any(|c| c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("pp. 57 ff., 99 ff., 135 ff.")), "{out:#?}");
    let ibid = out.iter().find(|c| c.span.text == "ibid.").unwrap();
    assert_eq!(ibid.antecedent, None, "{out:#?}");
}

#[test]
fn iteration18_bracket_supra_lowercase_edition_and_hudoc_no() {
    let text = concat!(
        "See Adamson v. the United Kingdom (dec.), no. 42293/98, 26 January 1999; compare Adamson, cited above.\n",
        "In Smith v Jones [2020] UKSC 1, the court followed Smith v Jones [supra] at 12.\n",
        "See also Chitty on Contracts, 33rd edition, para 14.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let adamson = out.iter().find(|c| c.span.text == "no. 42293/98").expect("HUDOC no.");
    assert_eq!(adamson.style.as_ref().map(|s| s.text.as_str()), Some("Adamson v. the United Kingdom (dec.)"));
    let cited_above = out.iter().find(|c| c.span.text == "cited above").expect("cited above");
    assert_eq!(cited_above.antecedent, Some(adamson.index));
    let smith = out.iter().find(|c| c.span.text == "[2020] UKSC 1").expect("Smith");
    let bsupra = out.iter().find(|c| c.span.text == "[supra]").expect("[supra]");
    assert_eq!(bsupra.style.as_ref().map(|s| s.text.as_str()), Some("Smith v Jones"));
    assert_eq!(bsupra.antecedent, Some(smith.index));
    assert!(out.iter().any(|c| c.span.text == "33rd edition"), "{out:#?}");
}

#[test]
fn iteration19_paren_leg_pins_and_spaceless_comma_pin() {
    let text = concat!(
        "See Evidence Act 1995 (ss 12 and 13), Companies Act 1985 (Schedule 1), and the Canadian Charter of Rights and Freedoms (preamble).\n",
        "Compare Smith v Jones [2020] UKSC 1 ([61]-[62]), Roe v. Wade, 410 U.S. 113,153, and Mabo (1992) 175 CLR 1,425.\n",
        "Kinship 12,500 Foster 36,700.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |cite: &str, pin: Option<&str>| {
        out.iter().any(|c| {
            (c.span.text == cite || c.style.as_ref().is_some_and(|s| s.text == cite))
                && pin.is_none_or(|p| c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(p))
        })
    };
    assert!(has("Evidence Act 1995", Some("ss 12 and 13")), "{out:#?}");
    assert!(has("Companies Act 1985", Some("Schedule 1")), "{out:#?}");
    assert!(has("Canadian Charter of Rights and Freedoms", Some("preamble")), "{out:#?}");
    assert!(has("[2020] UKSC 1", Some("[61]-[62]")), "{out:#?}");
    assert!(has("410 U.S. 113", Some("153")), "{out:#?}");
    assert!(has("(1992) 175 CLR 1", Some("425")), "{out:#?}");
    assert!(!out.iter().any(|c| c.span.text.contains("Foster")), "{out:#?}");
}

#[test]
fn iteration20_et_seq_oscola_and_paren_cite_pin() {
    let text = concat!(
        "See Article 92 et seq. of the Companies Act 2006.\n",
        "Under Article 400 combined with Article 386 of the Companies Act 2006, and s. 12 together with s. 15 of the Evidence Act 1995.\n",
        "This was endorsed by the Court of Appeal ([2002] NSWCA 419) at [61] and Smith v Jones [2020] UKSC 1 at p 73 et seq.\n",
        "See Edoho v State (n.13) pp. 1287-1288, Above (fn. 1), para. 75, R v Joseph & Boyce (note 1 above) at 41, and Supra n.7, pp. 61-63.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |cite: &str, pin: Option<&str>| {
        out.iter().any(|c| {
            (c.span.text == cite || c.style.as_ref().is_some_and(|s| s.text == cite))
                && pin.is_none_or(|p| c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(p))
        })
    };
    assert!(has("Companies Act 2006", Some("Article 92 et seq.")), "{out:#?}");
    assert!(has("Companies Act 2006", Some("Article 400 combined with Article 386")), "{out:#?}");
    assert!(has("Evidence Act 1995", Some("s. 12 together with s. 15")), "{out:#?}");
    assert!(has("[2002] NSWCA 419", Some("at [61]")), "{out:#?}");
    assert!(has("[2020] UKSC 1", Some("at p 73 et seq.")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "(n.13)" && c.fields.note == Some(13) && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("pp. 1287-1288")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "(fn. 1)" && c.fields.note == Some(1) && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("para. 75")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "(note 1 above)" && c.fields.note == Some(1) && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("at 41")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "Supra n.7" && c.fields.note == Some(7) && c.fields.pin_cite.as_ref().map(|p| p.text.as_str()) == Some("pp. 61-63")), "{out:#?}");
}

#[test]
fn iteration21_op_cit_loc_cit_title_appendix_amend() {
    let text = concat!(
        "See Title II of Regulation No 1408/71 and Title VII of the Civil Rights Act 1964.\n",
        "Under Appendix I to the Companies Act 2006, and Constitution Act 1982, amend. XVII, cl. 1.\n",
        "In Zamir v. Secretary of State [1980] AC 930, the court reasoned otherwise. Compare Zamir v. Secretary of State, loc. cit.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |cite: &str, pin: Option<&str>| {
        out.iter().any(|c| {
            (c.span.text == cite || c.style.as_ref().is_some_and(|s| s.text == cite))
                && pin.is_none_or(|p| c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(p))
        })
    };
    assert!(has("Regulation No 1408/71", Some("Title II")), "{out:#?}");
    assert!(has("Civil Rights Act 1964", Some("Title VII")), "{out:#?}");
    assert!(has("Companies Act 2006", Some("Appendix I")), "{out:#?}");
    assert!(has("Constitution Act 1982", Some("amend. XVII, cl. 1")), "{out:#?}");
    let zamir = out.iter().find(|c| c.span.text == "[1980] AC 930").expect("Zamir");
    let loc = out.iter().find(|c| c.span.text == "loc. cit.").expect("loc. cit.");
    assert_eq!(loc.antecedent, Some(zamir.index), "{out:#?}");
}

#[test]
fn iteration22_comma_bracket_same_pre_of_and_at_pre_locator() {
    let text = concat!(
        "See s. 7, of the Companies Act 2006 and s 5 of the same Act.\n",
        "Also s 12 [of the Customs Act 1901 (Cth)] and s 3 of its Game Act, 1967.\n",
        "Compare, at cls 12(2)(a)-(c) Religious Discrimination Bill 2022 (Cth), and we look at s 4 of the Evidence Act 1995.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let has = |cite: &str, pin: Option<&str>| {
        out.iter().any(|c| {
            (c.span.text == cite || c.style.as_ref().is_some_and(|s| s.text == cite))
                && pin.is_none_or(|p| c.fields.pin_cite.as_ref().map(|pc| pc.text.as_str()) == Some(p))
        })
    };
    assert!(has("Companies Act 2006", Some("s. 7")), "{out:#?}");
    assert!(has("Act", Some("s 5")), "{out:#?}");
    assert!(has("Customs Act 1901 (Cth)", Some("s 12")), "{out:#?}");
    assert!(has("Game Act, 1967", Some("s 3")), "{out:#?}");
    assert!(has("Religious Discrimination Bill 2022 (Cth)", Some("at cls 12(2)(a)-(c)")), "{out:#?}");
    assert!(has("Evidence Act 1995", Some("s 4")), "{out:#?}");
}

#[test]
fn iteration23_in_re_ex_parte_estate_and_short_defs() {
    let text = concat!(
        "See In Re Board of Commerce Act, [1922] 1 A.C. 191, Ex parte Argyll [1986] 1 WLR 763, and In the Estate of Grace Geraldine Brown (Deceased), [2010] SASC 90.\n",
        "Under the Canadian Charter of Rights and Freedoms (the Charter) and Council Directive 77/187/EEC (hereinafter: the Directive).\n",
        "Voir la Loi sur les normes du travail, RLRQ c N-1.1 (ci-après « LNT »), art 81.18.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    assert!(out.iter().any(|c| c.span.text == "[1922] 1 A.C. 191" && c.style.as_ref().map(|s| s.text.as_str()) == Some("In Re Board of Commerce Act")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "[1986] 1 WLR 763" && c.style.as_ref().map(|s| s.text.as_str()) == Some("Ex parte Argyll")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "[2010] SASC 90" && c.style.as_ref().map(|s| s.text.as_str()) == Some("In the Estate of Grace Geraldine Brown (Deceased)")), "{out:#?}");
    assert!(out.iter().any(|c| c.explicit_short_name.as_deref() == Some("the Charter")), "{out:#?}");
    assert!(out.iter().any(|c| c.explicit_short_name.as_deref() == Some("Directive")), "{out:#?}");
    assert!(out.iter().any(|c| c.explicit_short_name.as_deref() == Some("LNT")), "{out:#?}");
}

#[test]
fn safe_same_paragraph_legislation_and_bare_constitution_guard() {
    // 1. Safe mode resolves a bare provision sharing a section root and "of the Act" when strictly one statute appears in the paragraph.
    let text = concat!(
        "Under section 172(1) of the Companies Act 2006, directors owe statutory duties. ",
        "Section 172(2) expands the rule, and s 174 of the Act sets the standard of care.\n\n",
        "Under section 172(3), courts assess good faith.\n\n",
        "Article 12(1) of the Constitution guarantees equality. ",
        "The court also compared Article 14 of the Constitution of India. ",
        "Under Article 126 of the Constitution, relief may be granted.",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let ca2006 = out.iter().find(|c| c.span.text == "Companies Act 2006").expect("Companies Act 2006");
    let s172_2 = out.iter().find(|c| c.span.text == "Section 172(2)").expect("Section 172(2)");
    let s172_3 = out.iter().find(|c| c.span.text == "section 172(3)").expect("section 172(3)");
    let s174 = out.iter().find(|c| c.fields.pin_cite.as_ref().is_some_and(|p| p.text == "s 174")).expect("s 174");
    assert_eq!(s172_2.antecedent, Some(ca2006.index), "{out:#?}");
    assert_eq!(s172_3.antecedent, Some(ca2006.index), "{out:#?}");
    assert_eq!(s174.antecedent, Some(ca2006.index), "{out:#?}");

    // 2. A later qualified constitution ("Constitution of India") must not hijack bare "the Constitution".
    let bare1 = out.iter().find(|c| c.fields.pin_cite.as_ref().is_some_and(|p| p.text == "Article 12(1)")).expect("Art 12(1)");
    let bare2 = out.iter().find(|c| c.fields.pin_cite.as_ref().is_some_and(|p| p.text == "Article 126")).expect("Art 126");
    assert_eq!(bare2.antecedent, Some(bare1.index), "{out:#?}");

    // 3. Parenthesized reporter citations, CAP chapters, zero-space bracketed neutrals, and Directive/Agreement guards.
    let paren = legal_citations::extract(
        "See (2012) 1 Sri LR 268, ([2018] 2 SCR 10), Penal Code [CAP 135], Penal Code, Cap. 16 R.E. 2022, and [2015]NICA 61.",
        &legal_citations::Options::default(),
    );
    assert!(paren.iter().any(|c| c.span.text == "(2012) 1 Sri LR 268"), "{paren:#?}");
    assert!(paren.iter().any(|c| c.span.text == "[2018] 2 SCR 10"), "{paren:#?}");
    assert!(paren.iter().any(|c| c.span.text == "CAP 135"), "{paren:#?}");
    assert!(paren.iter().any(|c| c.span.text == "Cap. 16 R.E. 2022" && c.authority == legal_citations::Authority::Statute), "{paren:#?}");
    assert!(paren.iter().any(|c| c.span.text == "[2015]NICA 61"), "{paren:#?}");

    let guards = legal_citations::extract(
        concat!(
            "Under the Electronic Commerce (EC Directive) Regulations 2002, reg 19 applies. ",
            "Article 14 of the Directive is separate. ",
            "The European Union (Withdrawal Agreement) Act 2020 implements domestic law. ",
            "Article 13(3) of the Withdrawal Agreement is international.",
        ),
        &legal_citations::Options::default(),
    );
    let dir = guards.iter().find(|c| c.span.text == "Article 14 of the Directive").expect("Directive");
    let wa = guards.iter().find(|c| c.span.text == "Article 13(3) of the Withdrawal Agreement").expect("WA");
    assert_eq!(dir.antecedent, None, "{guards:#?}");
    assert_eq!(wa.antecedent, None, "{guards:#?}");

    // Bare foundational Convention links repeats to first mention when unambiguous.
    let conv = legal_citations::extract(
        "Article 3 of the Convention prohibits ill-treatment. Article 8 of the Convention protects privacy.",
        &legal_citations::Options::default(),
    );
    let art3 = conv.iter().find(|c| c.span.text == "Article 3 of the Convention").expect("Art 3");
    let art8 = conv.iter().find(|c| c.span.text == "Article 8 of the Convention").expect("Art 8");
    assert_eq!(art8.antecedent, Some(art3.index), "{conv:#?}");
}

#[test]
fn round2_unbracketed_year_series_statute_titles_and_crlf_paragraphs() {
    let text = concat!(
        "See Smith v Jones 2005 1 SC (HL) 7, Brown v Green 1986 8 EHRR 116, ",
        "2005 SLT (Sh Ct) 12, and State v Doe 71 DLR (AD) 52.\n",
        "Under the Judicature Act No. 2 of 1980 and the Adults with Incapacity (Scotland) Act 2000.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    assert!(out.iter().any(|c| c.span.text == "2005 1 SC (HL) 7" && c.style.as_ref().map(|s| s.text.as_str()) == Some("Smith v Jones")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "1986 8 EHRR 116" && c.style.as_ref().map(|s| s.text.as_str()) == Some("Brown v Green")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "2005 SLT (Sh Ct) 12"), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "71 DLR (AD) 52"), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "No. 2 of 1980" && c.style.as_ref().map(|s| s.text.as_str()) == Some("Judicature Act")), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "Adults with Incapacity (Scotland) Act 2000"), "{out:#?}");

    // CRLF paragraph boundary + same-root guard lets a new paragraph's Act beat a distant ("the Act") alias,
    // and an Order mentioning "Constitution" does not hijack bare "the Constitution".
    let crlf = concat!(
        "The Companies Act 2006 (\"the Act\") sets out duties.\r\n\r\n",
        "In support of prescription, I was referred to section 6(1) of the Prescription and Limitation (Scotland) Act 1973. ",
        "Section 6(1) of the Act provides a five-year period.\r\n\r\n",
        "Under the Provisional Constitution of Bangladesh Order 1972, temporary arrangements were made. ",
        "Article 7(1) of the Constitution is supreme.",
    );
    let crlf_out = legal_citations::extract(crlf, &legal_citations::Options::default());
    let presc = crlf_out.iter().find(|c| c.span.text == "Prescription and Limitation (Scotland) Act 1973").expect("1973 Act");
    let s6 = crlf_out.iter().find(|c| c.span.text == "Section 6(1) of the Act").expect("Section 6(1) of the Act");
    assert_eq!(s6.antecedent, Some(presc.index), "{crlf_out:#?}");
    let art7 = crlf_out.iter().find(|c| c.fields.pin_cite.as_ref().is_some_and(|p| p.text == "Article 7(1)")).expect("Article 7(1)");
    assert_eq!(art7.antecedent, None, "{crlf_out:#?}");
}

#[test]
fn round9_zero_space_neutral_court_rules_and_spaced_section_suffix() {
    let text = concat!(
        "See Re Application [2015]NICA 61 and the Rules of the Court of Judicature (Northern Ireland) 1980 ",
        "and the Rules of the Superior Courts 1986.\n",
        "Under Section 36 A of the Taxation Act 2006, tax is due. Later, s. 36 A(1) applies, while section 36 A court may not hear it.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    assert!(out.iter().any(|c| c.span.text == "[2015]NICA 61"), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "Rules of the Court of Judicature (Northern Ireland) 1980"), "{out:#?}");
    assert!(out.iter().any(|c| c.span.text == "Rules of the Superior Courts 1986"), "{out:#?}");
    let tax = out.iter().find(|c| c.span.text == "Taxation Act 2006").unwrap_or_else(|| panic!("missing Taxation Act 2006: {out:#?}"));
    assert!(tax.pinpoints.iter().any(|p| p.first == "36 A"), "{tax:#?}");
    let s36a = out.iter().find(|c| c.span.text == "s. 36 A(1)").unwrap_or_else(|| panic!("missing s. 36 A(1): {out:#?}"));
    assert_eq!(s36a.antecedent, Some(tax.index), "{out:#?}");
    assert!(!out.iter().any(|c| c.span.text == "section 36 A"), "prose 'A court' must not attach: {out:#?}");
}

#[test]
fn round11_commonwealth_dockets_south_asia_roman_acts_eu_and_cap_re() {
    let text = concat!(
        "See Abed Ali v The State 42 DLR (AD) (1990) 171, WASA v Superior 51DLR(AD)56, ",
        "Woodman v Commissioner 2012 (BLR) 238, Umma v Hameed SC/Appeal/99/2014, ",
        "Rep v Domingo Confirmation Case No 850 of 1990 (HC), and Mlavi v Mwaikambo Land Case No. 13 of 2019.\n",
        "Statutes: Act No. VI of 2000, (P.O. No.27 of 1972), (cap 7:01, Laws of Malawi), ",
        "Cap. 310 [R.E. 2019], Directive (2008/98/EC), and COM(2008) 614.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    for needle in [
        "42 DLR (AD) (1990) 171",
        "51DLR(AD)56",
        "2012 (BLR) 238",
        "SC/Appeal/99/2014",
        "Confirmation Case No 850 of 1990",
        "Land Case No. 13 of 2019",
        "Act No. VI of 2000",
        "P.O. No.27 of 1972",
        "cap 7:01",
        "Cap. 310 [R.E. 2019]",
        "2008/98/EC",
        "COM(2008) 614",
    ] {
        assert!(out.iter().any(|c| c.span.text.contains(needle) || c.full_span.text.contains(needle)),
            "expected {needle:?} in {out:#?}");
    }
}

#[test]
fn round13_demoted_neutral_short_article_order_acronym_and_named_intro_subset() {
    let text = concat!(
        "See Re Application [2018] UKSC 27 [1]. Later, [2018] UKSC 27 [3] was applied.\n",
        "Under Article 33(1) of the Criminal Justice (Northern Ireland) Order 1996 (\"the 1996 Order\") ",
        "and the Human Rights Act 1998. Later, Article 33(1) of the 1996 Order and Section 12(3) of the HRA apply.\n",
        "Article 8 of the European Convention on Human Rights applies. ",
        "Under Article 14 of the European Convention and Article 12 of the Convention and Article 6 of the ECHR.\n",
    );
    let out = legal_citations::extract(text, &legal_citations::Options::default());
    let uksc_full = out.iter().find(|c| c.span.text == "[2018] UKSC 27" && c.form == legal_citations::Form::Full).expect("full UKSC");
    let uksc_short = out.iter().find(|c| c.span.text == "[2018] UKSC 27" && c.form == legal_citations::Form::Short).expect("short UKSC");
    assert_eq!(uksc_short.antecedent, Some(uksc_full.index), "{out:#?}");
    let order = out.iter().find(|c| c.span.text == "Criminal Justice (Northern Ireland) Order 1996").unwrap_or_else(|| panic!("1996 Order: {out:#?}"));
    let order_ref = out.iter().find(|c| c.span.text == "Article 33(1) of the 1996 Order").unwrap_or_else(|| panic!("ref 1996 Order: {out:#?}"));
    assert_eq!(order_ref.antecedent, Some(order.index), "{out:#?}");
    let hra = out.iter().find(|c| c.span.text == "Human Rights Act 1998").unwrap_or_else(|| panic!("HRA 1998: {out:#?}"));
    let hra_ref = out.iter().find(|c| c.span.text == "Section 12(3) of the HRA").unwrap_or_else(|| panic!("ref HRA: {out:#?}"));
    assert_eq!(hra_ref.antecedent, Some(hra.index), "{out:#?}");
    let echr = out.iter().find(|c| c.span.text.contains("European Convention on Human Rights")).unwrap_or_else(|| panic!("ECHR intro: {out:#?}"));
    let ec_ref = out.iter().find(|c| c.span.text == "Article 14 of the European Convention").unwrap_or_else(|| panic!("European Convention: {out:#?}"));
    let conv_ref = out.iter().find(|c| c.span.text == "Article 12 of the Convention").unwrap_or_else(|| panic!("the Convention: {out:#?}"));
    let echr_ref = out.iter().find(|c| c.span.text == "Article 6 of the ECHR").unwrap_or_else(|| panic!("the ECHR: {out:#?}"));
    assert_eq!(ec_ref.antecedent, Some(echr.index), "{out:#?}");
    assert_eq!(conv_ref.antecedent, Some(echr.index), "{out:#?}");
    assert_eq!(echr_ref.antecedent, Some(echr.index), "{out:#?}");
}

#[test]
fn round15_note_above_acronym_noun_bracket_ibid_gdpr_callout_and_self_titled_statute() {
    // 1. Post-positioned `note N above` / `n N above` + `Footnote N above`
    let notes_text = concat!(
        "1. Leung Kwok Hung v Secretary for Justice [2020] 2 HKLRD 771.\n",
        "2. See Leung, note 1 above at [12].\n",
        "3. See n 1 above at [14].\n",
    );
    let out = legal_citations::extract(notes_text, &legal_citations::Options::default());
    let leung = out.iter().find(|c| c.span.text == "[2020] 2 HKLRD 771").expect("leung");
    let n1 = out.iter().find(|c| c.span.text == "note 1 above").expect("note 1 above");
    let n2 = out.iter().find(|c| c.span.text == "n 1 above").expect("n 1 above");
    assert_eq!(n1.antecedent, Some(leung.index), "{out:#?}");
    assert_eq!(n2.antecedent, Some(leung.index), "{out:#?}");

    // 2. `<ACRONYM> <Noun>` (`ADR Act`, `DDT Rules`) + newline footnote callout before GDPR definition
    //    + self-titled statute not stealing unrelated statute on preceding line
    let stat_text = concat!(
        "Legislation Cited: Competition and Consumer Act 2010 (Cth) Schedule 2 Australian Consumer Law\n",
        "Conveyancing Act 1919 (NSW)\n",
        "Under the Administrative Decisions Review Act 1997 and the Dust Diseases Tribunal Rules 2019, ",
        "section 58 of the ADR Act and r 4(2) of the DDT Rules apply.\n",
        "Under Regulation (EU) 2016/679 (\n4\n) (‘the GDPR’), Article 12 of the GDPR applies.\n",
    );
    let out = legal_citations::extract(stat_text, &legal_citations::Options::default());
    let conv = out.iter().find(|c| c.span.text == "Conveyancing Act 1919 (NSW)").expect("Conveyancing");
    assert_eq!(conv.style, None, "must not steal preceding line's statute title: {conv:#?}");
    let adr = out.iter().find(|c| c.span.text == "Administrative Decisions Review Act 1997").expect("ADR");
    let adr_ref = out.iter().find(|c| c.span.text == "section 58 of the ADR Act").expect("ADR ref");
    assert_eq!(adr_ref.antecedent, Some(adr.index), "{out:#?}");
    let ddt = out.iter().find(|c| c.span.text == "Dust Diseases Tribunal Rules 2019").expect("DDT");
    let ddt_ref = out.iter().find(|c| c.span.text == "r 4(2) of the DDT Rules").expect("DDT ref");
    assert_eq!(ddt_ref.antecedent, Some(ddt.index), "{out:#?}");
    let reg = out.iter().find(|c| c.span.text == "Regulation (EU) 2016/679").expect("GDPR reg");
    let gdpr_ref = out.iter().find(|c| c.span.text == "Article 12 of the GDPR").expect("GDPR ref");
    assert_eq!(gdpr_ref.antecedent, Some(reg.index), "{out:#?}");

    // 3. Bracketed endnotes `[11]...[12]` block `ibid` across skipped unparsed notes
    let endnotes = concat!(
        "[10]\n[2020] 1 HKLRD 988.\n",
        "[11]\nContained in CSO No 807/06.\n",
        "[12]\nMemorandum on Land Conversion.\n",
        "[13]\nIbid., at [10].\n",
    );
    let out = legal_citations::extract(endnotes, &legal_citations::Options::default());
    let ibid = out.iter().find(|c| c.form == legal_citations::Form::Ibid).expect("ibid");
    assert_eq!(ibid.antecedent, None, "must not jump across skipped bracketed notes: {out:#?}");
}

#[test]
fn round17_global_cases_statutes_and_fp_guards() {
    let int_opts = legal_citations::Options {
        jurisdiction_priority: vec!["int".into()],
        ..Default::default()
    };
    let int_text = concat!(
        "See Case 85/76, Joined Cases 7 and 9/54, [1998] ECR-SC I-A-495, Series A no. 35, ",
        "ECHR 2005-IV, ST/AI/1999/16, CCPR/C/50/D/488/1992, and the Rome Statute of the International Criminal Court (1998)."
    );
    let out = legal_citations::extract(int_text, &int_opts);
    for needle in [
        "Case 85/76",
        "Joined Cases 7 and 9/54",
        "[1998] ECR-SC I-A-495",
        "Series A no. 35",
        "ECHR 2005-IV",
        "ST/AI/1999/16",
        "CCPR/C/50/D/488/1992",
        "Rome Statute of the International Criminal Court (1998)",
    ] {
        assert!(out.iter().any(|c| c.full_span.text.contains(needle) || c.span.text.contains(needle)),
            "missing {needle:?} in {out:#?}");
    }

    let sa_opts = legal_citations::Options {
        jurisdiction_priority: vec!["lk".into(), "bd".into(), "in".into()],
        ..Default::default()
    };
    let sa_text = concat!(
        "See 2021 SCC Online Del 4023, LEX/BDHC/0174/1989, AIR 2005 Ker.115, ",
        "S.C. (F/R) Application No. 611/2012, 3BLT(AD)168, and G. N. No. 92 of 2018."
    );
    let sa_out = legal_citations::extract(sa_text, &sa_opts);
    for needle in [
        "2021 SCC Online Del 4023",
        "LEX/BDHC/0174/1989",
        "AIR 2005 Ker.115",
        "S.C. (F/R) Application No. 611/2012",
        "3BLT(AD)168",
        "G. N. No. 92 of 2018",
    ] {
        assert!(sa_out.iter().any(|c| c.full_span.text.contains(needle) || c.span.text.contains(needle)),
            "missing {needle:?} in {sa_out:#?}");
    }

    // FP guards: plain dates ("22 Apr 2009", "12 Mar 2000"), acronyms ("CAPIC"), and bare "Discussion Paper proposes".
    let fp_text = "Filed on 22 Apr 2009 and 12 Mar 2000 by CAPIC. The Discussion Paper proposes reforms.";
    let fp_out = legal_citations::extract(fp_text, &legal_citations::Options::default());
    assert!(fp_out.is_empty(), "expected zero FPs, got {fp_out:#?}");
}

#[test]
fn round19_bare_noun_before_pin_ambiguous_act_fallback_corporate_supra_and_comma_treaty() {
    let opts = legal_citations::Options {
        resolve: true,
        detection_tier: legal_citations::Tier::Safe,
        resolution_tier: legal_citations::Tier::Safe,
        ..Default::default()
    };
    // 1. Bare instrument noun before pinpoint ("Code, s 268.1(1)", "Act Section 94") resolves safely.
    let code_text = "Under the Criminal Code Act 1995 (Cth), offences are defined. See Code, s 268.1(1).";
    let out = legal_citations::extract(code_text, &opts);
    let cc = out.iter().find(|c| c.span.text.contains("Criminal Code")).expect("Criminal Code");
    let code_ref = out.iter().find(|c| c.span.text == "Code, s 268.1(1)").expect("Code ref");
    assert_eq!(code_ref.antecedent, Some(cc.index), "{out:#?}");

    // 2. Two Acts defined as "(the Act)" fall through to exact root/paragraph resolution instead of failing as ambiguous_name.
    let amb_text = concat!(
        "This concerns the Anti-Discrimination Act 1977 (NSW) (the Act).\n\n",
        "Under s 88 of the Transport Administration Act 1988 (NSW) (the Act), passes issue. ",
        "Section 88(1A) of the Act clarifies eligibility.\n",
    );
    let out = legal_citations::extract(amb_text, &opts);
    let taa = out.iter().find(|c| c.span.text == "Transport Administration Act 1988 (NSW)").expect("TAA");
    let s88 = out.iter().find(|c| c.span.text == "Section 88(1A) of the Act").expect("s 88(1A)");
    assert_eq!(s88.antecedent, Some(taa.index), "{out:#?}");

    // 3. Single-word distinctive corporate party prefix resolves "(supra)" in Safe mode.
    let corp_text = "See Petrofina S.A. v. AOT Ltd., [1991] 3 All ER 161. In Petrofina (supra), the court agreed.";
    let out = legal_citations::extract(corp_text, &opts);
    let petro = out.iter().find(|c| c.span.text == "[1991] 3 All ER 161").expect("Petrofina");
    let supra = out.iter().find(|c| c.form == legal_citations::Form::Supra).expect("supra");
    assert_eq!(supra.antecedent, Some(petro.index), "{out:#?}");

    // 4. Serialized comma inside treaty title ("International Covenant on Economic, Social and Cultural Rights").
    let treaty_text = "Article 12 of the International Covenant on Economic, Social and Cultural Rights protects health.";
    let out = legal_citations::extract(treaty_text, &opts);
    assert!(
        out.iter().any(|c| c.span.text == "Article 12 of the International Covenant on Economic, Social and Cultural Rights"),
        "expected full ICESCR title span: {out:#?}"
    );
}

#[test]
fn round29_parallel_keys_clustering_and_amendment_guard() {
    // 1. Parallel disambiguation by partner jurisdiction + raw uppercase court code compatibility.
    let nz_opts = legal_citations::Options {
        resolve: true,
        jurisdiction_priority: vec!["nz".into()],
        ..Default::default()
    };
    let doc = legal_citations::extract(
        "See Grant v Torstar Corp 2009 SCC 32, [2009] 2 SCR 353. Also [2012] ZACC 1, 2012 (4) SA 1 (CC).",
        &nz_opts,
    );
    let scc = doc.iter().find(|c| c.span.text == "2009 SCC 32").expect("SCC");
    let scr = doc.iter().find(|c| c.span.text == "[2009] 2 SCR 353").expect("SCR");
    assert_eq!(scr.parallel_group, Some(scc.index), "{doc:#?}");
    assert_eq!(scr.jurisdiction.as_deref(), Some("ca"), "{doc:#?}");
    let zacc = doc.iter().find(|c| c.span.text == "[2012] ZACC 1").expect("ZACC");
    let sa = doc.iter().find(|c| c.span.text == "2012 (4) SA 1 (CC)").expect("SA");
    assert_eq!(sa.parallel_group, Some(zacc.index), "{doc:#?}");

    // 2. Philippine G.R. No. shares one key whether dated or undated, and regnal Will & Mar == Will & Mary.
    let ph = legal_citations::extract(
        "See People v Santos, G.R. No. 123456, 12 January 2010; compare G.R. No. 123456.",
        &legal_citations::Options { jurisdiction_priority: vec!["ph".into()], ..Default::default() },
    );
    let grs: Vec<_> = ph.iter().filter(|c| c.span.text.contains("123456")).collect();
    assert_eq!(grs.len(), 2, "{ph:#?}");
    assert_eq!(grs[0].key, grs[1].key, "{grs:#?}");

    // 3. Party-plural / corporate normalization and adjacent/parenthesized regnal/chapter statutes cluster cleanly.
    let cl = legal_citations::extract(
        concat!(
            "In Alpha Ltd v Beta & Ors [2020] UKSC 5, the court held; later Alpha Limited v Beta [2020] 1 WLR 100 was cited.\n",
            "Under the Roman Catholic Relief Act 1829 (UK) (10 Geo 4 c 7), see also 10 Geo 4 c 7.\n",
        ),
        &legal_citations::Options::default(),
    );
    let groups = legal_citations::resolve::authorities(&cl);
    assert!(groups.iter().any(|g| g.len() >= 2 && g.iter().any(|&i| cl[i].span.text == "[2020] UKSC 5")
        && g.iter().any(|&i| cl[i].span.text == "[2020] 1 WLR 100")), "{groups:#?}\n{cl:#?}");
    assert!(groups.iter().any(|g| g.len() >= 2 && g.iter().any(|&i| cl[i].span.text.contains("Roman Catholic Relief Act"))
        && g.iter().any(|&i| cl[i].span.text.contains("10 Geo 4 c 7"))), "{groups:#?}\n{cl:#?}");

    // 4. Bare provision root resolution never hijacks an Amendment Act.
    let amend = legal_citations::extract(
        "The Companies (Amendment) Act, 2000 amended s 148(1). Section 148(2) governs filing.",
        &legal_citations::Options::default(),
    );
    let s148_2 = amend.iter().find(|c| c.span.text == "Section 148(2)").expect("s 148(2)");
    assert_eq!(s148_2.antecedent, None, "{amend:#?}");
}

#[test]
fn round31_treaty_act_classification_as_amended_by_and_named_ibid() {
    let opts = legal_citations::Options::default();

    // 1. Implementing Acts naming a Charter/Convention stay Statute (not Treaty) so `s 21` resolves.
    let act_text = concat!(
        "Under the Charter of the United Nations Act 1945 (Cth) (Charter Act), sanctions apply. ",
        "He was charged under s 21 of the Charter Act.",
    );
    let out = legal_citations::extract(act_text, &opts);
    let charter_act = out.iter().find(|c| c.span.text.contains("Charter of the United Nations Act")).expect("Charter Act");
    assert_eq!(charter_act.authority, legal_citations::Authority::Statute, "{out:#?}");
    let s21 = out.iter().find(|c| c.span.text == "s 21 of the Charter Act").expect("s 21");
    assert_eq!(s21.antecedent, Some(charter_act.index), "{out:#?}");

    // 2. Subordinate `as amended by the X (Amendment) Act` does not hijack `of that Act`.
    let amend_text = concat!(
        "The Data Protection Act 1988, as amended by the Data Protection (Amendment) Act 2003, ",
        "transposes the directive. Section 1(1) of that Act defines personal data.",
    );
    let out = legal_citations::extract(amend_text, &opts);
    let dpa03 = out.iter().find(|c| c.span.text == "Data Protection (Amendment) Act 2003").expect("DPA 2003");
    let s1 = out.iter().find(|c| c.span.text == "Section 1(1) of that Act").expect("s 1(1)");
    assert_ne!(s1.antecedent, Some(dpa03.index), "{out:#?}");

    // 3. Possessive jurisdiction prefix before an acronym (`Alberta's AHCI Act`) resolves cleanly,
    // and Bluebook journal articles with `passim` extract and anchor `id.`.
    let poss_text = concat!(
        "Under the Alberta Health Care Insurance Act, R.S.A. 2000, c. A-20, see s. 26(2) of Alberta\u{2019}s AHCI Act.\n\n",
        "See Lawrence Lessig, What an Originalist Would Understand, 102 CALIF. L. REV. 1 passim (2014). But cf. id. at 5.",
    );
    let out = legal_citations::extract(poss_text, &opts);
    let ahci = out.iter().find(|c| c.span.text == "R.S.A. 2000, c. A-20").expect("AHCI");
    let s26 = out.iter().find(|c| c.span.text.contains("AHCI Act")).expect("s 26(2)");
    assert_eq!(s26.antecedent, Some(ahci.index), "{out:#?}");
    let lessig = out.iter().find(|c| c.span.text.contains("102 CALIF. L. REV. 1")).expect("Lessig");
    let id = out.iter().find(|c| c.form == legal_citations::Form::Ibid).expect("id.");
    assert_eq!(id.antecedent, Some(lessig.index), "{out:#?}");
}

#[test]
fn round33_global_case_and_legislation_recall() {
    let opts = legal_citations::Options::default();
    let text = concat!(
        "See Alpha v Beta (2010) LPELR-366 (SC) and Gamma v Delta (2016) LPELR \u{2013} 616(CA).\n",
        "In Case 6-72 Europemballage and Opinion 2/13, EU law applied.\n",
        "See Smith v. Jones, No. 3:17-cv-00101 (D. Alaska, filed May 3, 2017).\n",
        "Compare Police Act, LFN 2004, Order No. 122 of 2014, Civil Procedure Rules No. 49 of 2002, ",
        "Rep. Act No. 10173, B.P. Blg. 22, and the Irish Constitution of 1937.\n",
        "Also see CAC 6 of 1988 and SC/CV/123/2020.\n",
    );
    let out = legal_citations::extract(text, &opts);
    for needle in [
        "LPELR-366",
        "616(CA)",
        "Case 6-72",
        "Opinion 2/13",
        "3:17-cv-00101",
        "Police Act, LFN 2004",
        "Order No. 122 of 2014",
        "Rules No. 49 of 2002",
        "Rep. Act No. 10173",
        "B.P. Blg. 22",
        "Constitution of 1937",
        "CAC 6 of 1988",
        "SC/CV/123/2020",
    ] {
        assert!(
            out.iter().any(|c| c.span.text.contains(needle) || c.full_span.text.contains(needle)),
            "missing `{needle}` in {out:#?}"
        );
    }
}

#[test]
fn round35_jurisdiction_keys_and_clustering() {
    // 1. Scotland ("sct") resolves to "uk-sc" so Session Cases (SC) is keyed and not ambiguous with US S.C.
    let sct_opts = legal_citations::Options {
        jurisdiction_priority: vec!["sct".into()],
        ..Default::default()
    };
    let sct = legal_citations::extract("See Narden Services v Inverness Retail Park 2008 SC 335.", &sct_opts);
    let sc = sct.iter().find(|c| c.span.text == "2008 SC 335").expect("2008 SC 335");
    assert!(sc.key.as_deref().is_some_and(|k| k.contains(":sc:")), "expected uk-sc key, got {sc:#?}");

    // 2. Philippine G.R. No. does not collide with US Grant (Gr.) and gets date-invariant database key.
    let ph_opts = legal_citations::Options {
        jurisdiction_priority: vec!["ph".into()],
        ..Default::default()
    };
    let ph = legal_citations::extract(
        "In People v. Teves, G.R. No. 81332, April 25, 1989, the Court ruled. See People v. Teves, G.R. No. 81332.",
        &ph_opts,
    );
    let grs: Vec<_> = ph.iter().filter(|c| c.span.text.contains("81332")).collect();
    assert_eq!(grs.len(), 2, "{ph:#?}");
    assert_eq!(grs[0].key.as_deref(), Some("4:database:gr:-:81332"));
    assert_eq!(grs[1].key.as_deref(), Some("4:database:gr:-:81332"));

    // 3. Nigerian LPELR with en-dash gets structured reporter key matching non-dash LPELR.
    let ng_opts = legal_citations::Options {
        jurisdiction_priority: vec!["ng".into()],
        ..Default::default()
    };
    let ng = legal_citations::extract(
        "See Alpha v Beta (2017) LPELR \u{2013} 42418 (CA) and Alpha v Beta (2017) LPELR 42418.",
        &ng_opts,
    );
    let lpelrs: Vec<_> = ng.iter().filter(|c| c.span.text.contains("42418")).collect();
    assert_eq!(lpelrs.len(), 2, "{ng:#?}");
    assert_eq!(lpelrs[0].key.as_deref(), Some("4:reporter:lpelr-ng:lpelr:2017:42418"));
    assert_eq!(lpelrs[1].key.as_deref(), Some("4:reporter:lpelr-ng:lpelr:2017:42418"));

    // 4. Privy Council parallel (CLR; AC) and LFN revision Cap <-> enacted year statute cluster cleanly.
    let cl = legal_citations::extract(
        concat!(
            "In Hoysted v Federal Commissioner of Taxation (1925) 37 CLR 290; [1926] AC 155, the Board held.\n",
            "Under the Federal Capital Territory Act 1976, see also Federal Capital Territory Act, Cap. 503 Laws of the Federation of Nigeria, 1990.\n",
            "Under Article 6 of the European Convention on Human Rights, compare Article 6 of the European Convention of Human Rights.\n",
        ),
        &legal_citations::Options { jurisdiction_priority: vec!["au".into()], ..Default::default() },
    );
    let groups = legal_citations::resolve::authorities(&cl);
    assert!(groups.iter().any(|g| g.iter().any(|&i| cl[i].span.text.contains("37 CLR 290"))
        && g.iter().any(|&i| cl[i].span.text.contains("[1926] AC 155"))), "{groups:#?}\n{cl:#?}");
    assert!(groups.iter().any(|g| g.iter().any(|&i| cl[i].span.text.contains("1976"))
        && g.iter().any(|&i| cl[i].span.text.contains("Cap. 503"))), "{groups:#?}\n{cl:#?}");
    let echr_refs: Vec<_> = cl.iter().filter(|c| c.span.text.contains("European Convention")).collect();
    assert_eq!(echr_refs.len(), 2, "{cl:#?}");
    assert_eq!(echr_refs[1].antecedent, Some(echr_refs[0].index), "{cl:#?}");
}
