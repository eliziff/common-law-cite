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
        split_tier: legal_citations::SplitTier::Moderate,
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
fn commonwealth_statute_titles_short_forms_fn_notes_and_metadata_urls() {
    let statutes = extract(
        "Section 58 of the Marine and Coastal Area (Takutai Moana) Act 2011 and Property (Relationships) Act 1976 and Recognition of Customary Marriages Act 120 of 1998.",
        &Options::default(),
    );
    assert_eq!(statutes[0].span.text, "Marine and Coastal Area (Takutai Moana) Act 2011");
    assert_eq!(statutes[1].span.text, "Property (Relationships) Act 1976");
    assert_eq!(statutes[2].span.text, "Recognition of Customary Marriages Act 120 of 1998");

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
            split_tier: legal_citations::SplitTier::Moderate,
            ..Options::default()
        },
    );
    assert_eq!(urls.len(), 1);
    assert!(urls[0].span.text.contains("bailii.org"));
}

