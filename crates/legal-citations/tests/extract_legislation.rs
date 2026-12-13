//! Legislation, constitution, treaty, and parliamentary extraction tests.

use legal_citations_data as _;
use legal_citations::{extract, Citation, Options, Authority, Form, Format, ParentheticalKind, PinpointKind};

fn cite(text: &str) -> Vec<Citation> {
    extract(text, &Options::default())
}
fn one(text: &str) -> Citation {
    let citations = cite(text);
    assert_eq!(citations.len(), 1, "{text}: {citations:#?}");
    citations.into_iter().next().unwrap()
}
fn cores(citations: &[Citation]) -> Vec<&str> {
    citations.iter().map(|citation| citation.span.text.as_str()).collect()
}
fn pins(citation: &Citation) -> Vec<(PinpointKind, String, Option<String>)> {
    citation
        .pinpoints
        .iter()
        .map(|pinpoint| (pinpoint.kind, pinpoint.first.clone(), pinpoint.last.clone()))
        .collect()
}
fn pin(kind: PinpointKind, first: &str) -> (PinpointKind, String, Option<String>) {
    (kind, first.to_owned(), None)
}

// ---------------------------------------------------------------------------
// Classification: legislation.

#[test]
fn statutes_and_french_statutes() {
    let citations = cite("Criminal Code, RSC 1985, c C-46, s 718; Code criminel, LRC 1985, ch C-46, art 7.");
    assert_eq!(citations[0].authority, Authority::Statute);
    assert_eq!(citations[0].format, Some(Format::StatuteVolume));
    assert_eq!(citations[0].fields.series.as_deref(), Some("RSC"));
    assert_eq!(citations[0].fields.year.as_deref(), Some("1985"));
    assert_eq!(citations[0].fields.chapter.as_deref(), Some("C-46"));
    assert_eq!(citations[0].style.as_ref().unwrap().text, "Criminal Code");
    assert_eq!(pins(&citations[0]), [pin(PinpointKind::Section, "718")]);
    assert_eq!(citations[1].fields.chapter.as_deref(), Some("C-46"));
    assert_eq!(citations[1].language.as_deref(), Some("fr"));
    assert_eq!(pins(&citations[1]), [pin(PinpointKind::Article, "7")]);
}

#[test]
fn quebec_compiled_statutes_are_french() {
    let citation = one("Charte des droits et libertés de la personne, RLRQ c C-12, art 10.");
    assert_eq!(citation.authority, Authority::Statute);
    assert_eq!(citation.fields.chapter.as_deref(), Some("C-12"));
    assert_eq!(citation.language.as_deref(), Some("fr"));
    assert_eq!(citation.jurisdiction.as_deref(), Some("ca-qc"));
}

#[test]
fn regulations_in_every_series() {
    let citations = cite(
        "Food and Drug Regulations, CRC, c 870; SOR/2002-227; O Reg 191/11; Règl de l'Ont 191/11; RRO 1990, Reg 194.",
    );
    assert_eq!(
        cores(&citations),
        ["CRC, c 870", "SOR/2002-227", "O Reg 191/11", "Règl de l'Ont 191/11", "RRO 1990, Reg 194"]
    );
    for citation in &citations {
        assert_eq!(citation.authority, Authority::Regulation, "{}", citation.span.text);
        assert_eq!(citation.format, Some(Format::RegulationSeries), "{}", citation.span.text);
    }
    assert_eq!(citations[0].fields.chapter.as_deref(), Some("870"));
    assert_eq!(citations[1].fields.series.as_deref(), Some("SOR"));
    assert_eq!(citations[1].fields.regulation.as_deref(), Some("2002-227"));
    assert_eq!(citations[2].fields.series.as_deref(), Some("O Reg"));
    assert_eq!(citations[2].jurisdiction.as_deref(), Some("ca-on"));
    assert_eq!(citations[3].language.as_deref(), Some("fr"));
    assert_eq!(citations[3].jurisdiction.as_deref(), Some("ca-on"));
    assert_eq!(citations[4].fields.regulation.as_deref(), Some("194"));
}

#[test]
fn numbered_instruments_need_local_context_and_keep_distinct_authorities() {
    let opts = Options { resolve: true, ..Default::default() };
    assert!(extract("Shipment BL 45. HCR 4.24. BOR 14.", &opts).is_empty());
    let cs = extract("Hong Kong. BL 47(1) applies. BOR 14. BL48. BoR 3.", &opts);
    assert_eq!(cs.len(), 4, "{:?}", cores(&cs));
    assert_eq!(cs[0].style.as_ref().unwrap().text, "BL");
    assert_eq!(cs[0].fields.pin_cite.as_ref().unwrap().text, "47(1)");
    assert_eq!(cs[0].pinpoints[0].kind, PinpointKind::Article);
    assert_eq!(cs[1].fields.instrument_title.as_deref(), Some("Hong Kong Bill of Rights"));
    assert_eq!(cs[2].antecedent, Some(cs[0].index));
    assert_eq!(cs[3].antecedent, Some(cs[1].index));

    let cs = extract("New Zealand. High Court Rule 4.24. HCR 4.27(g). DCR 4.24. HCR 4.24.", &opts);
    assert_eq!(cs.len(), 4, "{:?}", cores(&cs));
    assert_eq!(cs[1].fields.pin_cite.as_ref().unwrap().text, "4.27(g)");
    assert_eq!(cs[1].pinpoints[0].kind, PinpointKind::Rule);
    assert_eq!(cs[1].antecedent, Some(cs[0].index));
    assert_eq!(cs[2].antecedent, None);
    assert_eq!(cs[3].antecedent, Some(cs[0].index));
}

#[test]
fn a_repeated_rule_number_can_define_an_abbreviation() {
    let text = "New Zealand. High Court Rule 4.24 (HCR 4.24). High Court Rule 4.24 (HCR 4.27).";
    let cs = extract(text, &Options { resolve: true, ..Default::default() });
    assert_eq!(cs.len(), 3, "{:?}", cores(&cs));
    assert_eq!(cs[0].explicit_short_name.as_deref(), Some("HCR 4.24"));
    assert_eq!(cs[1].explicit_short_name, None);
    assert_eq!(cs[2].fields.pin_cite.as_ref().unwrap().text, "4.27");
    assert_eq!(cs[2].antecedent, Some(cs[0].index));
}

#[test]
fn adjacent_constitutional_provisions_keep_their_own_instruments() {
    let text = "Hong Kong. BL 47 and 48. Article 3 of the\nHong Kong Bill of Rights. \
        BL 26 and Article 21 of the BoR.";
    let cs = extract(text, &Options { resolve: true, ..Default::default() });
    assert_eq!(cs.len(), 4, "{:?}", cores(&cs));
    assert_eq!(cs[0].fields.pin_cite.as_ref().unwrap().text, "47 and 48");
    assert_eq!(cs[1].fields.pin_cite.as_ref().unwrap().text, "Article 3");
    assert_eq!(cs[2].fields.pin_cite.as_ref().unwrap().text, "26");
    assert_eq!(cs[2].antecedent, Some(cs[0].index));
    assert_eq!(cs[3].fields.pin_cite.as_ref().unwrap().text, "Article 21");
    assert_eq!(cs[3].antecedent, Some(cs[1].index));
}

#[test]
fn comparative_discussion_does_not_make_foreign_basic_law_a_hong_kong_antecedent() {
    let text = "Hong Kong. Article 2(1) of the Basic Law for the Federal Republic of Germany. \
        Article 2 of the Basic Law. BL 48. BL 50.";
    let cs = extract(text, &Options { resolve: true, ..Default::default() });
    let local: Vec<_> = cs.iter().filter(|c| c.jurisdiction.as_deref() == Some("hk")).collect();
    assert_eq!(local.len(), 2, "{:?}", cores(&cs));
    assert_eq!(local[0].antecedent, None);
    assert_eq!(local[1].antecedent, Some(local[0].index));
    assert!(cs.iter().all(|c| c.antecedent != Some(local[0].index) || c.index == local[1].index));
}

#[test]
fn court_rules_are_their_own_authority() {
    let citations = cite(
        "Rules of Civil Procedure, RRO 1990, Reg 194, r 20.04; Federal Courts Rules, SOR/98-106, r 3.",
    );
    assert_eq!(citations[0].authority, Authority::CourtRule);
    assert_eq!(pins(&citations[0]), [pin(PinpointKind::Rule, "20.04")]);
    assert_eq!(citations[1].authority, Authority::CourtRule);
}

#[test]
fn charter_is_one_constitutional_authority_with_its_pinpoint() {
    let text = "Canadian Charter of Rights and Freedoms, s 7, Part I of the Constitution Act, 1982, being Schedule B to the Canada Act 1982 (UK), 1982, c 11.";
    let citation = one(text);
    assert_eq!(citation.authority, Authority::Constitution);
    assert_eq!(citation.full_span.text, &text[..text.len() - 1]);
    assert_eq!(citation.style.as_ref().unwrap().text, "Canadian Charter of Rights and Freedoms");
    assert!(citation.span.text.starts_with("Part I of the Constitution Act, 1982"));
    assert_eq!(pins(&citation), [pin(PinpointKind::Section, "7")]);
    // The pinpoint is not swallowed into the core.
    assert!(!citation.span.text.contains("s 7"));
    let french = one("Charte canadienne des droits et libertés, art 7, partie I de la Loi constitutionnelle de 1982, constituant l'annexe B de la Loi de 1982 sur le Canada (R-U), 1982, c 11");
    assert_eq!(french.authority, Authority::Constitution);
    assert_eq!(french.language.as_deref(), Some("fr"));
    assert_eq!(pins(&french), [pin(PinpointKind::Article, "7")]);
}

#[test]
fn constitution_acts_are_constitutions() {
    let citation = one("Constitution Act, 1982, s 35.");
    assert_eq!(citation.authority, Authority::Constitution);
    assert_eq!(pins(&citation), [pin(PinpointKind::Section, "35")]);
    // A dated title in front of its enacting source is that source's style.
    let citation = one("Constitution Act, 1867 (UK), 30 & 31 Vict, c 3, s 91(24).");
    assert_eq!(citation.authority, Authority::Constitution);
    assert_eq!(citation.span.text, "30 & 31 Vict, c 3");
    assert_eq!(citation.style.as_ref().unwrap().text, "Constitution Act, 1867 (UK)");
    assert_eq!(pins(&citation), [pin(PinpointKind::Section, "91(24)")]);
}

#[test]
fn legislative_titles_and_subdivisions_preserve_their_own_characters() {
    let body = "The Navy Act 1957 applies under s 139ZI(1) of the Act. Section 189A(13) of the Act also applies. Under section 15 (1) (a) of the Act.";
    let citations = cite(body);
    assert_eq!(citations[0].span.text, "Navy Act 1957");
    for expected in ["139ZI(1)", "189A(13)", "15 (1) (a)"] {
        let c = citations.iter().find(|c| c.span.text.contains(expected)).unwrap_or_else(|| panic!("{expected}: {citations:#?}"));
        assert_eq!(c.style.as_ref().unwrap().text, "Act");
        assert_eq!(c.pinpoints[0].span.text, expected);
        assert_eq!(c.pinpoints[0].kind, PinpointKind::Section);
    }
    let c = one("18 U.S.C. \u{a7} 1956\n(a)(1)(A)(i) (2006).");
    assert_eq!(c.span.text, "18 U.S.C. \u{a7} 1956\n(a)(1)(A)(i)");
    assert_eq!(c.fields.section.as_deref(), Some("1956\n(a)(1)(A)(i)"));
    assert_eq!(c.fields.year_number, Some(2006));
}

#[test]
fn a_pinpoint_list_and_its_title_stay_together() {
    use PinpointKind::*;
    for (text, title, expected) in [
        ("See the Basic Law, art 104", "Basic Law", vec![pin(Article, "104")]),
        ("French Code of Criminal Procedure, art. 627", "French Code of Criminal Procedure", vec![pin(Article, "627")]),
        ("Article 7(2) of the RTTE Directive", "RTTE Directive", vec![pin(Article, "7(2)")]),
        ("Section 10(3) of Nationality Act\n(Amendment)", "Nationality Act\n(Amendment)", vec![pin(Section, "10(3)")]),
        ("(Art. 24) of the African Charter", "African Charter", vec![pin(Article, "24")]),
        ("'Article 6(3) of the Constitution", "Constitution", vec![pin(Article, "6(3)")]),
        ("sub section (2B) of the Act", "Act", vec![pin(Subsection, "(2B)")]),
        ("Sub-cl. (v) of the Code", "Code", vec![pin(Clause, "(v)")]),
        ("clause (a) of sub-section (1) of the Act", "Act", vec![pin(Clause, "(a)"), pin(Subsection, "(1)")]),
        ("Paragraphs (b) and (c) of s. 7 of the Act", "Act", vec![pin(Paragraph, "(b)"), pin(Paragraph, "(c)"), pin(Section, "7")]),
        ("Article 267 TFEU", "TFEU", vec![pin(Article, "267")]),
        ("Article 8 of that directive", "that directive", vec![pin(Article, "8")]),
        ("As per Section 3 of ‘the Act’, the petitioner may apply.", "Act", vec![pin(Section, "3")]),
        ("He said “under s 7 of the Charter”, then paused.", "Charter", vec![pin(Section, "7")]),
        ("Under section\n\n34 of the Act", "Act", vec![pin(Section, "34")]),
        ("Art.\n3 of the Charter", "Charter", vec![pin(Article, "3")]),
        ("sub-regulation (3) or (4) of the Regulations", "Regulations", vec![pin(Regulation, "(3)"), pin(Regulation, "(4)")]),
        ("Subregulations (2) and (3) of the Code", "Code", vec![pin(Regulation, "(2)"), pin(Regulation, "(3)")]),
        ("sub regulation 3 of the Regulations", "Regulations", vec![pin(Regulation, "3")]),
        ("r6.27 and r.81.4 of the Rules", "Rules", vec![pin(Rule, "6.27"), pin(Rule, "81.4")]),
        ("R 79 of the Code", "Code", vec![pin(Rule, "79")]),
        ("section 3 of the said Act", "said Act", vec![pin(Section, "3")]),
        ("s 6(2) of the 2009 Act", "2009 Act", vec![pin(Section, "6(2)")]),
        ("Article 6 of the Treaty on European Union", "Treaty on European Union", vec![pin(Article, "6")]),
        ("sections 43(5) and (6) of the Act", "Act", vec![pin(Section, "43(5)"), pin(Section, "(6)")]),
        ("s 51 and s 52 of the Act", "Act", vec![pin(Section, "51"), pin(Section, "52")]),
        ("section 118, 119 or 120 of the Act", "Act", vec![pin(Section, "118"), pin(Section, "119"), pin(Section, "120")]),
        ("Part III of the Act", "Act", vec![pin(Part, "III")]),
        ("O 46 r 6(3) of the Federal Court Rules", "Federal Court Rules", vec![pin(Order, "46"), pin(Rule, "6(3)")]),
    ] {
        let c = one(text);
        assert_eq!(c.style.as_ref().map(|s| s.text.as_str()), Some(title), "{text}");
        assert_eq!(pins(&c), expected, "{text}");
        for value in &c.pinpoints {
            assert_eq!(text[value.span.start..value.span.end], value.span.text);
        }
    }
}

#[test]
fn court_rule_names_exclude_their_provisions() {
    for (text, title, pin_text) in [
        ("Staff Rule 6.2 (b)(iii)", "Staff Rule", "6.2 (b)(iii)"),
        ("Staff Rules 4.17 and 4.18.", "Staff Rules", "4.17 and 4.18"),
        ("CPR 8.7A applies.", "CPR", "8.7A"),
        ("CPR Pt 35.6 applies.", "CPR", "Pt 35.6"),
        ("CPR r. 44.3(4) and (5).", "CPR", "r. 44.3(4) and (5)"),
        ("Part 62 of the Civil Procedure Rules 2000", "Civil Procedure Rules 2000", "Part 62"),
        ("Fed. R. Civ. P. 15(a)(2).", "Fed. R. Civ. P.", "15(a)(2)"),
        ("Fed.R.Civ.P.\n\n12(b)(6).", "Fed.R.Civ.P.", "12(b)(6)"),
        ("FED. R. CIV. P. 56(d).", "FED. R. CIV. P.", "56(d)"),
        ("Rule 32 of the Federal Rules of Appellate Procedure", "Federal Rules of Appellate Procedure", "Rule 32"),
    ] {
        let c = one(text);
        assert_eq!(c.style.as_ref().map(|s| s.text.as_str()), Some(title), "{text}");
        assert_eq!(c.fields.pin_cite.as_ref().map(|s| s.text.as_str()), Some(pin_text), "{text}");
        assert!(!c.pinpoints.is_empty());
    }
    let c = one("Federal Court Rules 2011.");
    assert_eq!(c.span.text, "Federal Court Rules 2011");
    assert!(c.pinpoints.is_empty());
}

#[test]
fn an_order_and_its_rules_are_one_provision() {
    for text in ["Ord. 20, r. 5 (2), (3), (4) and (5)", "Order 59, rule 2(2), rule 3(2) and rule 7"] {
        let c = one(text);
        assert_eq!(c.authority, Authority::CourtRule);
        assert_eq!(c.form, Form::Reference);
        assert_eq!(c.fields.pin_cite.unwrap().text, text);
        assert_eq!(c.pinpoints[0].kind, PinpointKind::Order);
        assert!(c.pinpoints[1..].iter().all(|p| p.kind == PinpointKind::Rule));
    }
}

#[test]
fn provision_labels_end_at_sentence_and_word_boundaries() {
    for tail in [
        "As prescribed by the regulations.\n(6) The court may order service.",
        "Under those rules. \r\n\r\n42. The hearing proceeded.",
        "We applied the reflective loss rule.36 The claim failed.",
        "It was the Commission‟s 36th session.",
        "She paid R10 million for the land on the R724.",
    ] {
        let text = format!("Section 12 of the Act applies. {tail}");
        assert_eq!(cores(&cite(&text)), ["Section 12 of the Act"], "{text}");
    }
}

#[test]
fn a_new_paragraph_is_not_a_subdivision_of_an_article_heading() {
    let text = "Article 4 of the Constitution applies.\n\nArticle 2\n\n(2) In certain circumstances the court may decide.";
    let citations = cite(text);
    assert_eq!(cores(&citations), ["Article 4 of the Constitution", "Article 2"]);
    assert_eq!(pins(&citations[1]), vec![pin(PinpointKind::Article, "2")]);
}

#[test]
fn later_number_of_a_renumbered_provision_is_a_new_reference() {
    let text = "Under the Immigration Act, 1976 (the \u{201c}Act\u{201d}), see s. 84 of the Act (now s. 83).";
    let citations = cite(text);
    assert!(citations.iter().any(|c| c.full_span.text == "s. 84 of the Act"), "{:?}", cores(&citations));
    assert!(citations.iter().any(|c| c.full_span.text == "s. 83"), "{:?}", cores(&citations));
}

#[test]
fn us_codes_are_statutes_in_code_format() {
    let citations = cite("42 U.S.C. § 1983; 26 C.F.R. § 1.401(a)-1.");
    assert_eq!(citations[0].authority, Authority::Statute);
    assert_eq!(citations[0].format, Some(Format::Code));
    assert_eq!(citations[0].fields.volume.as_deref(), Some("42"));
    assert_eq!(citations[0].fields.section.as_deref(), Some("1983"));
    assert_eq!(citations[0].jurisdiction.as_deref(), Some("us"));
    assert_eq!(citations[1].authority, Authority::Regulation);
    assert_eq!(citations[1].span.text, "26 C.F.R. § 1.401(a)-1");
    assert!(citations[1].parentheticals.is_empty());
}

#[test]
fn adjacent_federal_codes_keep_their_own_fields_across_a_shared_delimiter() {
    let citations = cite("42 U. S. C. § 1983;26 C.F.R. § 1.401(a)-1");
    assert_eq!(cores(&citations), ["42 U. S. C. § 1983", "26 C.F.R. § 1.401(a)-1"]);
    assert_eq!(citations[0].fields.series.as_deref(), Some("U. S. C."));
    assert_eq!(citations[0].fields.section.as_deref(), Some("1983"));
    assert_eq!(citations[1].authority, Authority::Regulation);
    assert_eq!(citations[1].fields.volume.as_deref(), Some("26"));
    assert_eq!(citations[1].fields.section.as_deref(), Some("1.401(a)-1"));
}

#[test]
fn state_code_fields_follow_the_requested_jurisdiction() {
    let text = "Mass. Gen. Laws ch. 1, § 2";
    let read = |country: &str| extract(text, &Options {
        jurisdictions: Some(vec![country.to_owned()]),
        ..Options::default()
    });
    let us = read("us");
    assert_eq!(cores(&us), [text]);
    assert_eq!(us[0].fields.series.as_deref(), Some("Mass. Gen. Laws"));
    assert_eq!(us[0].fields.chapter.as_deref(), Some("1"));
    assert_eq!(us[0].fields.section.as_deref(), Some("2"));
    assert!(!read("ca").iter().any(|citation| citation.span.text == text));
}

#[test]
fn treaties() {
    let citation = one("Convention for the Protection of Human Rights and Fundamental Freedoms, 4 November 1950, 213 UNTS 221, art 8.");
    assert_eq!(citation.authority, Authority::Treaty);
    assert_eq!(citation.fields.volume.as_deref(), Some("213"));
    assert_eq!(citation.fields.series.as_deref(), Some("UNTS"));
    assert_eq!(citation.fields.page.as_deref(), Some("221"));
    assert_eq!(
        citation.short_name.as_deref(),
        Some("Convention for the Protection of Human Rights and Fundamental Freedoms")
    );
    assert_eq!(pins(&citation), [pin(PinpointKind::Article, "8")]);
    let citation = one("Agreement between Canada and France, Can TS 1976 No 47.");
    assert_eq!(citation.authority, Authority::Treaty);
    assert_eq!(citation.fields.number.as_deref(), Some("47"));
}

#[test]
fn bills_debates_and_parliamentary_papers() {
    let mod_opts = Options {
        detection_tier: legal_citations::Tier::Moderate,
        ..Options::default()
    };
    let bill = extract("Bill C-25, An Act to amend the National Defence Act, 1st Sess, 42nd Parl, 2016.", &mod_opts).pop().unwrap();
    assert_eq!(bill.authority, Authority::Bill);
    assert_eq!(bill.fields.bill.as_deref(), Some("C-25"));
    let debate = extract("House of Commons Debates, 42-1 (5 May 2017) at 1234 (Hon Jody Wilson-Raybould).", &mod_opts).pop().unwrap();
    assert_eq!(debate.authority, Authority::Debate);
    assert!(debate.span.text.starts_with("House of Commons Debates"));
    assert_eq!(debate.fields.session.as_deref(), Some("42-1"));
    assert_eq!(pins(&debate), [pin(PinpointKind::Page, "1234")]);
    assert_eq!(debate.parentheticals[0].kind, ParentheticalKind::Explanatory);
    let citations = extract("HC Deb 3 March 2020, vol 672, col 45; Home Office, Rights Brought Home (Cm 3782, 1997).", &mod_opts);
    assert_eq!(citations[0].authority, Authority::Debate);
    assert_eq!(citations[0].fields.volume.as_deref(), Some("672"));
    assert_eq!(citations[1].authority, Authority::ParliamentaryPaper);
    assert_eq!(citations[1].fields.number.as_deref(), Some("3782"));
}


#[test]
fn parenthesized_chapters_keep_the_title_and_definition_outside_the_body() {
    for (name, chapter, short) in [
        ("Chief Executive Election Ordinance", "Cap. 569", "(“CEEO”)"),
        ("Rules of Court", "Cap 322, R 5, 2014 Rev Ed", "(“the ROC”)"),
        ("Internal Security Act", "Cap 115, 1970 Ed", "(ISA)"),
        ("Employment Ordinance", "Cap 57", "(“\nEO\n”)"),
    ] {
        let text = format!("See {name} ({chapter}) {short}.");
        let c = one(&text);
        assert_eq!(c.style.as_ref().unwrap().text, name);
        assert_eq!(c.span.text, chapter);
        assert_eq!(c.full_span.text, format!("{name} ({chapter}) {short}"));
        assert_eq!(c.fields.explicit_short_span.as_ref().unwrap().text, short);
    }
}

#[test]
fn repeated_definitions_identify_one_enactment_and_distinguish_other_versions() {
    let text = "Summary: Labour Relations Act 66 of 1995. The Labour Relations Act (LRA). \
        Section 189A of the Labour Relations Act 66 of 1995 (LRA). \
        Section 46 of the Labour Relations Act 28 of 1956. The LRA applied.";
    let cs = extract(text, &Options { resolve: true, ..Default::default() });
    assert_eq!(cs.len(), 5, "{:?}", cores(&cs));
    for i in [0, 2, 3] {
        assert_eq!(cs[i].style.as_ref().unwrap().text, "Labour Relations Act");
    }
    assert_eq!(cs[2].fields.pin_cite.as_ref().unwrap().text, "Section 189A");
    assert_eq!(cs[2].fields.number.as_deref(), Some("66"));
    assert_eq!(cs[2].fields.year.as_deref(), Some("1995"));
    assert_eq!(cs[4].antecedent, Some(cs[0].index));

    let text = "Labour Relations Act 66 of 1995 (LRA). Labour Relations Act 28 of 1956 (LRA). Section 8 of the LRA.";
    let cs = extract(text, &Options { resolve: true, ..Default::default() });
    assert_eq!(cs.len(), 3);
    assert_eq!(cs[2].antecedent, None);
    assert_eq!(one("Act 66 of 1995").span.text, "Act 66 of 1995");
}

#[test]
fn defined_names_yield_to_the_whole_provision_and_ignore_embedded_definitions() {
    let text = "European Convention on Human Rights (ECHR). Article 10 ECHR. The ECHR applies.";
    let cs = extract(text, &Options { resolve: true, ..Default::default() });
    assert_eq!(cs.len(), 3, "{:?}", cores(&cs));
    assert_eq!(cs[1].full_span.text, "Article 10 ECHR");
    assert_eq!(cs[1].fields.pin_cite.as_ref().unwrap().text, "Article 10");
    assert_eq!(cs[1].style.as_ref().unwrap().text, "ECHR");
    assert_eq!(cs[1].antecedent, Some(cs[0].index));
    assert_eq!(cs[2].antecedent, Some(cs[0].index));
    for input in [
        "Online Safety and Media Regulation (OSMR) Act",
        "article 3 of the First Protocol to the European Convention on Human Rights (“A3P1”)",
        "Reply on Points of Law [RPL]",
    ] {
        assert!(!cite(input).iter().any(|c| c.explicit_short_name.is_some()), "{input}");
    }
}

#[test]
fn defined_instruments_keep_their_titles_and_link_provisions() {
    let cases = [
        ("section", "Petroleum Profit Tax Act", "(PPTA)", "PPTA"),
        ("section", "National Environmental Management Act", "(“NEMA”)", "NEMA"),
        ("section", "National Defence Act", "[NDA]", "NDA"),
        ("section", "National Land Code 1965", "(NLC)", "NLC"),
        ("article", "African Charter on Human and Peoples‟ Rights", "(hereinafter the African Charter)", "African Charter"),
        ("article", "International Covenant on Civil and Political Rights", "(“ICCPR”)", "ICCPR"),
        ("article", "Revised Treaty of Chaguaramas", "(‘RTC’)", "RTC"),
    ];
    for (unit, title, definition, name) in cases {
        let text = format!("Under {unit} 4 of the {title} {definition}. See {unit} 8 of the {name}.");
        let cs = extract(&text, &Options { resolve: true, ..Default::default() });
        assert_eq!(cs.len(), 2, "{text}: {cs:#?}");
        let (full, later) = (&cs[0], &cs[1]);
        assert_eq!(full.form, Form::Full, "{text}: {full:#?}");
        assert_eq!(full.span.text, title, "{text}");
        assert_eq!(full.fields.pin_cite.as_ref().unwrap().text, format!("{unit} 4"), "{text}");
        assert_eq!(full.fields.explicit_short_span.as_ref().unwrap().text, definition, "{text}");
        assert_eq!(full.explicit_short_name.as_deref(), Some(name), "{text}");
        assert_eq!(later.style.as_ref().unwrap().text, name, "{text}");
        assert_eq!(later.fields.pin_cite.as_ref().unwrap().text, format!("{unit} 8"), "{text}");
        assert_eq!(later.antecedent, Some(full.index), "{text}: {later:#?}");
    }
}

#[test]
fn defined_instruments_do_not_create_a_spurious_court() {
    let text = "National Defence Act, R.S.C., 1985, c. N-5 (NDA). Section 21 of the NDA.";
    let cs = extract(text, &Options { resolve: true, ..Default::default() });
    assert_eq!(cs.len(), 2, "{cs:#?}");
    assert_eq!(cs[0].explicit_short_name.as_deref(), Some("NDA"));
    assert!(!cs[0].is_ambiguous());
    assert_eq!(cs[0].court, None);
    assert_eq!(cs[1].antecedent, Some(cs[0].index));
}

#[test]
fn defined_instruments_require_real_unambiguous_definitions() {
    for prose in [
        "A National Health Plan (NHP) was adopted.",
        "The Public Water Act (as amended) was discussed.",
        "The Public Water Act (XYZ) was discussed.",
        "The Act (the “plan”) was discussed.",
    ] {
        assert!(cite(prose).is_empty(), "{prose}");
    }
    let text = "The Public Water Act (PWA). The Public Works Act (PWA). Section 5 of the PWA.";
    let cs = extract(text, &Options { resolve: true, ..Default::default() });
    assert_eq!(cs.len(), 3, "{cs:#?}");
    assert_eq!(cs[2].form, Form::Reference);
    assert_eq!(cs[2].antecedent, None);
}

#[test]
fn commonwealth_statute_titles_short_forms_fn_notes_and_metadata_urls() {
    let statutes = extract(
        "Section 58 of the Marine and Coastal Area (Takutai Moana) Act 2011 and Property (Relationships) Act 1976 and Recognition of Customary Marriages Act 120 of 1998.",
        &Options::default(),
    );
    assert_eq!(statutes[0].span.text, "Marine and Coastal Area (Takutai Moana) Act 2011");
    assert_eq!(statutes[1].span.text, "Property (Relationships) Act 1976");
    assert_eq!(statutes[2].full_span.text, "Recognition of Customary Marriages Act 120 of 1998");
    assert_eq!(statutes[2].style.as_ref().unwrap().text, "Recognition of Customary Marriages Act");
    assert_eq!(statutes[2].span.text, "120 of 1998");

    let short_defs = extract(
        "Under the Civil Liability Act 2018 (\"the 2018 Act\"), see the 2018 Act, s 1. Also Sadler v Filipiak [2011] EWCA Civ 1728 ('Sadler'), see Sadler, para 5. In Fanti v Boto [2008] ZACC 12 (hereafter the Fanti case), see Fanti case, para 3.",
        &Options {
            resolve: true,
            ..Options::default()
        },
    );
    let civil_full = short_defs.iter().find(|c| c.span.text.contains("Civil Liability Act 2018")).expect("Civil Liability Act 2018");
    let sadler_full = short_defs.iter().find(|c| c.span.text == "[2011] EWCA Civ 1728").expect("Sadler full");
    assert_eq!(sadler_full.style.as_ref().map(|s| s.text.as_str()), Some("Sadler v Filipiak"));
    let fanti_full = short_defs.iter().find(|c| c.span.text == "[2008] ZACC 12").expect("Fanti full");
    let act_ref = short_defs.iter().find(|c| c.span.text == "the 2018 Act").expect("the 2018 Act ref");
    assert_eq!(act_ref.form, Form::Reference);
    assert_eq!(act_ref.antecedent, Some(civil_full.index));
    let sadler_ref = short_defs.iter().find(|c| c.span.text == "Sadler").expect("Sadler ref");
    assert_eq!(sadler_ref.form, Form::Reference);
    assert_eq!(sadler_ref.antecedent, Some(sadler_full.index));
    let fanti_ref = short_defs.iter().find(|c| c.span.text == "Fanti case").expect("Fanti case ref");
    assert_eq!(fanti_ref.form, Form::Reference);
    assert_eq!(fanti_ref.antecedent, Some(fanti_full.index));

    let notes_text = "Fanti v Boto [2008] ZACC 12 (hereafter the Fanti case).\nId at para 5.\nSupra fn 1.\nId fn 12.";
    let notes = vec![
        legal_citations::NoteRange { number: 1, start: 0, end: 55, sequence: 0, anchor: None },
        legal_citations::NoteRange { number: 2, start: 56, end: 69, sequence: 0, anchor: None },
        legal_citations::NoteRange { number: 3, start: 70, end: 81, sequence: 0, anchor: None },
        legal_citations::NoteRange { number: 4, start: 82, end: 91, sequence: 0, anchor: None },
    ];
    let fn_cites = extract(
        notes_text,
        &Options {
            resolve: true,
            notes: Some(notes),
            ..Options::default()
        },
    );
    assert_eq!(fn_cites[1].form, Form::Ibid);
    assert_eq!(fn_cites[1].antecedent, Some(0));
    assert_eq!(fn_cites[2].form, Form::Supra);
    assert_eq!(fn_cites[2].fields.note, Some(1));
    assert_eq!(fn_cites[2].antecedent, Some(0));
    assert_eq!(fn_cites[3].form, Form::Ibid);
    assert_eq!(fn_cites[3].antecedent, Some(0));

    let urls = extract(
        "ORCiD: https://orcid.org/0000-0002-1710-3159. License: https://creativecommons.org/licenses/by/4.0/. Case: https://www.bailii.org/uk/cases/UKSC/2024/1.html.",
        &Options {
            detection_tier: legal_citations::Tier::Moderate,
            ..Options::default()
        },
    );
    assert_eq!(urls.len(), 1);
    assert!(urls[0].span.text.contains("bailii.org"));
}

