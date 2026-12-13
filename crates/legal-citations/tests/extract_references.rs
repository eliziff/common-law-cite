//! Reference, short-form, ibid, supra, signal, and note-reference extraction tests.

use legal_citations_data as _;
use legal_citations::find::note_references;
use legal_citations::{extract, Citation, Options, Authority, Form, NoteDirection, PinpointKind};

fn cite(text: &str) -> Vec<Citation> {
    extract(text, &Options::default())
}
fn one(text: &str) -> Citation {
    let citations = cite(text);
    assert_eq!(citations.len(), 1, "{text}: {citations:#?}");
    citations.into_iter().next().unwrap()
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
fn range(kind: PinpointKind, first: &str, last: &str) -> (PinpointKind, String, Option<String>) {
    (kind, first.to_owned(), Some(last.to_owned()))
}
fn assert_lossless(text: &str, citations: &[Citation]) {
    let mut rebuilt = String::new();
    let mut cursor = 0;
    for citation in citations {
        let span = &citation.full_span;
        assert!(span.start >= cursor, "{text}: overlapping {citations:#?}");
        assert_eq!(&text[span.start..span.end], span.text);
        rebuilt.push_str(&text[cursor..span.start]);
        rebuilt.push_str(&span.text);
        cursor = span.end;
    }
    rebuilt.push_str(&text[cursor..]);
    assert_eq!(rebuilt, text);
}

// ---------------------------------------------------------------------------
// Short forms, supra, ibid, references, unknown citations and signals.

#[test]
fn locator_phrase_keeps_every_typed_value() {
    for phrase in ["s 30(2) (c)", "ss.7A, 13, 15, 16 and 46A", "at 604 [36]", "at [12]", "s. 170 (1), par. 1"] {
        let text = format!("Ibid {phrase}.");
        let got = extract(&text, &Options::default());
        let c = &got[0];
        let pin = c.fields.pin_cite.as_ref().unwrap();
        assert_eq!(pin.text, phrase);
        assert_eq!(&text[pin.start..pin.end], phrase);
        assert_eq!(pin.end, c.pinpoints.last().unwrap().span.end);
    }
}

#[test]
fn ibid_and_id_with_pinpoints() {
    let citations = cite("R v Jordan, 2016 SCC 27. Ibid at para 7. Id. at 9. ibid. Ibid., s 49.2.");
    let forms = citations.iter().map(|citation| citation.form).collect::<Vec<_>>();
    assert_eq!(forms, [Form::Full, Form::Ibid, Form::Ibid, Form::Ibid, Form::Ibid]);
    assert_eq!(pins(&citations[1]), [pin(PinpointKind::Paragraph, "7")]);
    assert_eq!(pins(&citations[2]), [pin(PinpointKind::Page, "9")]);
    assert!(citations[3].pinpoints.is_empty());
    assert_eq!(pins(&citations[4]), [pin(PinpointKind::Section, "49.2")]);
}

#[test]
fn supra_forms_across_citation_styles() {
    let citations = cite(
        "Jordan, supra note 4 at para 5; Jordan, above n 4, 353; Jordan (n 4) [12]; Jordan, précité, au para 12; Jordan, supra at paras 3-5; Jordan (n 4) 353.",
    );
    assert!(citations.iter().all(|citation| citation.form == Form::Supra));
    let notes = citations.iter().map(|citation| citation.fields.note).collect::<Vec<_>>();
    assert_eq!(notes, [Some(4), Some(4), Some(4), None, None, Some(4)]);
    assert!(citations
        .iter()
        .all(|citation| citation.short_name.as_deref() == Some("Jordan")));
    assert_eq!(pins(&citations[0]), [pin(PinpointKind::Paragraph, "5")]);
    assert_eq!(pins(&citations[2]), [pin(PinpointKind::Paragraph, "12")]);
    assert_eq!(citations[3].language.as_deref(), Some("fr"));
    assert_eq!(pins(&citations[4]), [range(PinpointKind::Paragraph, "3", "5")]);
    assert_eq!(pins(&citations[5]), [pin(PinpointKind::Page, "353")]);
}

#[test]
fn supra_names_skip_signals_and_relation_words() {
    let citations = cite("Johnson, supra note 243 at para 19 citing Lyons, supra note 243 at page 339.");
    assert_eq!(citations.len(), 2);
    assert_eq!(citations[0].short_name.as_deref(), Some("Johnson"));
    assert_eq!(citations[1].short_name.as_deref(), Some("Lyons"));
    assert_eq!(pins(&citations[1]), [pin(PinpointKind::Page, "339")]);
    let citation = one("See also Jordan, supra note 4.");
    assert_eq!(citation.short_name.as_deref(), Some("Jordan"));
    assert_eq!(citation.signal.as_ref().unwrap().text, "see also");
}

#[test]
fn us_short_forms_read_volume_reporter_and_page() {
    let citations = cite("Roe v. Wade, 410 U.S. 113 (1973). Roe, 410 U.S. at 160. 123 F.3d at 456.");
    assert_eq!(citations[1].form, Form::Short);
    assert_eq!(citations[1].span.text, "410 U.S. at 160");
    assert_eq!(citations[1].fields.volume.as_deref(), Some("410"));
    assert_eq!(citations[1].fields.reporter.as_deref(), Some("U.S."));
    assert_eq!(citations[1].fields.page.as_deref(), Some("160"));
    assert_eq!(citations[1].short_name.as_deref(), Some("Roe"));
    let last = citations.last().unwrap();
    assert_eq!(last.form, Form::Short);
    assert_eq!(last.fields.reporter.as_deref(), Some("F.3d"));
    assert_eq!(last.fields.page.as_deref(), Some("456"));
}

#[test]
fn case_name_references_need_an_earlier_full_citation() {
    let citations = cite("R v Jordan, 2016 SCC 27 [Jordan]. Later, Jordan at para 12 held. Roe at 240.");
    let references = citations
        .iter()
        .filter(|citation| citation.form == Form::Reference)
        .collect::<Vec<_>>();
    assert_eq!(references.len(), 1);
    assert_eq!(references[0].span.text, "Jordan");
    assert_eq!(references[0].full_span.text, "Jordan at para 12");
    assert_eq!(pins(references[0]), [pin(PinpointKind::Paragraph, "12")]);

    let citations = cite("Roe v. Wade, 410 U.S. 113 (1973). Roe at 240.");
    assert_eq!(citations[1].form, Form::Reference);
    assert_eq!(citations[1].full_span.text, "Roe at 240");
    assert_eq!(pins(&citations[1]), [pin(PinpointKind::Page, "240")]);
}

#[test]
fn federal_dockets_without_a_district_prefix_keep_the_whole_number() {
    let text = "Smith v Jones, No. 22-cv-1461. Brown v White, Case No. 22-cv-1136.";
    let options = Options { detection_tier: legal_citations::Tier::Moderate, ..Options::default() };
    let citations = extract(text, &options);
    let spans: Vec<_> = citations.iter().map(|c| c.span.text.as_str()).collect();
    assert_eq!(spans, ["No. 22-cv-1461", "Case No. 22-cv-1136"]);
}

#[test]
fn repeated_case_names_keep_their_pinpoints_among_other_authorities() {
    for count in [0, 7, 48] {
        let mut text = String::from("R v Jordan, 2016 SCC 27. ");
        for i in 0..count {
            let first = char::from(b'A' + i % 26);
            let last = char::from(b'A' + i / 26);
            text.push_str(&format!("R v Kingston{first}{last}, 2020 SCC {}. ", i + 1));
        }
        text.push_str("Jordan at para 12. R v Jordan, 2016 SCC 27. Jordan at para 15.");
        let citations = cite(&text);
        let references: Vec<_> = citations.iter().filter(|c| c.form == Form::Reference)
            .map(|c| c.full_span.text.as_str()).collect();
        assert_eq!(references, ["Jordan at para 12", "Jordan at para 15"]);
    }
}

#[test]
fn case_names_in_prose_are_not_references() {
    let citations = cite("R v Jordan, 2016 SCC 27. The court in Jordan agreed with the Crown.");
    assert_eq!(citations.len(), 1);
    // The Crown is never a reference name.
    let citations = cite("R v Jordan, 2016 SCC 27. R at para 3 is not a reference.");
    assert_eq!(citations.len(), 1);
}

#[test]
fn conjoined_short_forms_are_their_own_references() {
    let text = "R v Oakes, [1986] 1 SCR 103; R v Jordan, 2016 SCC 27; see Smith, supra note 4 and Oakes.";
    let citations = cite(text);
    let last = citations.last().unwrap();
    assert_eq!(last.form, Form::Reference);
    assert_eq!(last.full_span.text, "Oakes");
    assert_eq!(citations[citations.len() - 2].full_span.text, "Smith, supra note 4");
    assert_lossless(text, &citations);
}

#[test]
fn bare_section_symbols_are_unknown_citations() {
    let citations = cite("42 U.S.C. § 1983 applies. Under § 1985 the claim fails. Id. § 3.");
    let forms = citations.iter().map(|citation| citation.form).collect::<Vec<_>>();
    assert_eq!(forms, [Form::Full, Form::Unknown, Form::Ibid]);
    assert_eq!(citations[1].fields.section.as_deref(), Some("1985"));
    assert_eq!(pins(&citations[2]), [pin(PinpointKind::Section, "3")]);
}

#[test]
fn introductory_signals() {
    let citations = cite(
        "See, e.g., R v Oakes, [1986] 1 SCR 103 at 138; But see R v Sparrow, [1990] 1 SCR 1075; Cf R v Grant, 2009 SCC 32; Contra Smith v Jones, 2010 ONCA 1; E.g. R v Kokopenace, 2015 SCC 28; Comparer R c Grant, 2009 CSC 32; Voir aussi R c Mann, 2004 CSC 52.",
    );
    let signals = citations
        .iter()
        .map(|citation| citation.signal.as_ref().map(|signal| signal.text.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        signals,
        [
            Some("see eg"),
            Some("but see"),
            Some("cf"),
            Some("contra"),
            Some("eg"),
            Some("comparer"),
            Some("voir aussi"),
        ]
    );
    // Signals are never part of the style or the parties.
    assert!(citations
        .iter()
        .all(|citation| citation.style.as_ref().unwrap().text.starts_with('R')
            || citation.style.as_ref().unwrap().text.starts_with("Smith")));
    let signal = citations[1].signal.as_ref().unwrap();
    assert!(signal.end <= citations[1].full_span.start);
}

#[test]
fn prose_verbs_are_not_signals() {
    let citations = cite("The court did not see R v Jordan, 2016 SCC 27 as binding.");
    assert!(citations[0].signal.is_none());
}


// ---------------------------------------------------------------------------
// Note cross-references.

#[test]
fn note_references_cover_every_cross_reference_form() {
    let text = "Smith, supra note 4; see infra, footnote 12; op. cit. note 3; See also footnote 7; Jordan, above n 5; below n 9; Jordan (n 6); voir la note 11 ci-dessus; note 13 ci-dessous; supra notes 14.";
    let found = note_references(text)
        .into_iter()
        .map(|reference| (reference.note, reference.direction))
        .collect::<Vec<_>>();
    assert_eq!(
        found,
        [
            (4, NoteDirection::Back),
            (12, NoteDirection::Forward),
            (3, NoteDirection::Back),
            (7, NoteDirection::Unspecified),
            (5, NoteDirection::Back),
            (9, NoteDirection::Forward),
            (6, NoteDirection::Back),
            (11, NoteDirection::Back),
            (13, NoteDirection::Forward),
            (14, NoteDirection::Back),
        ]
    );
}

#[test]
fn note_references_are_a_superset_of_the_legacy_crossref_grammar() {
    let legacy = regex::Regex::new(r"(?i)\b(?:(?:supra|infra),?\s+(?:foot)?notes?|op\.?\s*cit\.?,?\s+(?:foot)?notes?|see\s+(?:also\s+)?footnote)\s+([0-9]{1,3})\b").unwrap();
    let text = "Supra, note 4; infra footnotes 12; op cit, footnote 3; SEE ALSO FOOTNOTE 7; see footnote 8; supra note 1234; the notes 5 were taken.";
    let found = note_references(text);
    for captures in legacy.captures_iter(text) {
        let whole = captures.get(0).unwrap();
        let number: u32 = captures[1].parse().unwrap();
        assert!(
            found.iter().any(|reference| reference.note == number
                && reference.span.start <= whole.start()
                && whole.end() <= reference.span.end),
            "{}",
            whole.as_str()
        );
    }
}


#[test]
fn body_text_id_skips_subsequent_history_and_parenthetical_citations() {
    let resolved = |text: &str| {
        extract(
            text,
            &Options {
                resolve: true,
                ..Options::default()
            },
        )
    };

    let cert = resolved("United States v. Spoone, 741 F.2d 680, 685 (4th Cir. 1984), cert. denied, 469 U.S. 1162 (1985). Id. at 686.");
    assert_eq!(cert[2].form, Form::Ibid);
    assert_eq!(cert[2].antecedent, Some(0));

    let hist = resolved("State v. Alpha, 100 F.3d 10 (4th Cir. 1990), aff'd, 500 U.S. 20 (1991), vacated, 502 U.S. 30 (1992). Id. at 15.");
    assert_eq!(hist[3].form, Form::Ibid);
    assert_eq!(hist[3].antecedent, Some(0));

    let paren = resolved("State v. Cook, 674 So.2d 957 (La. 1996) (citing State v. Smith, 500 So.2d 1 (La. 1986)). Id. at 959.");
    assert_eq!(paren[2].form, Form::Ibid);
    assert_eq!(paren[2].antecedent, Some(0));

    let standalone = resolved("Case A, 100 F.3d 1 (4th Cir. 1990). (See Case B, 200 F.3d 10 (2d Cir. 1999).) Id. at 12.");
    assert_eq!(standalone[2].form, Form::Ibid);
    assert_eq!(standalone[2].antecedent, Some(1));
}


#[test]
fn a_supra_keeps_the_title_that_distinguishes_two_sources() {
    for title in ["Challenge to Jurisdiction", "Comment on Jurisdiction", "West, \u{2018}Rule of Law\u{2019}"] {
        let reference = one(&format!("{title}, supra note 12."));
        assert_eq!(reference.style.as_ref().unwrap().text, title);
    }
}

#[test]
fn back_references_keep_unlabelled_page_ranges_and_bracketed_lists() {
    for (text, expected) in [
        ("Ibid 110-11, 122.", vec!["110-11", "122"]),
        ("Reed (n 4) 120-23.", vec!["120-23"]),
        ("Ibid [4.2]-[5.1], [17] and [98(b)].", vec!["[4.2]-[5.1]", "[17]", "[98(b)]"]),
        ("Ibid.\n\n31 The next note.", vec![]),
    ] {
        let c = one(text);
        assert_eq!(c.pinpoints.iter().map(|p| p.span.text.as_str()).collect::<Vec<_>>(), expected, "{text}");
    }
}

#[test]
fn note_at_ibids_acronyms_ship_names_yearless_statutes_and_pre_of_references() {
    let chunks = [
        "1 Gard Marine and Energy Ltd v China National Chartering Co Ltd (The Ocean Victory) [2017] UKSC 35.",
        "2 At [148].",
        "3 At [112]–[115] per Lamer CJ. At [117].",
        "4 At 473–474 per North J.",
        "42 At trial, Dr Zelas testified.",
    ];
    let mut nz_text = String::new();
    let mut nz_notes = Vec::new();
    for (i, chunk) in chunks.iter().enumerate() {
        let start = nz_text.len();
        nz_text.push_str(chunk);
        let end = nz_text.len();
        let num = if i == 4 { 42 } else { (i + 1) as u32 };
        nz_notes.push(legal_citations::NoteRange {
            number: num,
            start,
            end,
            sequence: 0,
            anchor: None,
        });
        nz_text.push('\n');
    }
    let note_cites = extract(
        &nz_text,
        &Options {
            resolve: true,
            notes: Some(nz_notes),
            ..Options::default()
        },
    );
    let gard = note_cites
        .iter()
        .find(|c| c.span.text == "[2017] UKSC 35")
        .expect("Gard Marine full");
    assert_eq!(gard.explicit_short_name.as_deref(), Some("The Ocean Victory"));
    for expected in ["At [148]", "At [112]–[115]", "At [117]", "At 473–474"] {
        let ibid = note_cites
            .iter()
            .find(|c| c.span.text == expected)
            .unwrap_or_else(|| panic!("missing {expected} in {note_cites:#?}"));
        assert_eq!(ibid.form, Form::Ibid, "{expected}");
        assert_eq!(ibid.antecedent, Some(gard.index), "{expected}");
        assert_eq!(ibid.pinpoints[0].span.text, expected[3..]);
    }
    assert!(
        !note_cites.iter().any(|c| c.span.text.contains("At trial")),
        "At trial must not be matched as ibid"
    );

    let body = "Under Property (Relationships) Act 1976 (PRA). Then s 44 of the PRA applies. \
        Marine and Coastal Area (Takutai Moana) Act 2011 (MACA) sets Preamble and s 4 of MACA, and under MACA. \
        The Foreshore and Seabed Act 2004 (the 2004 Act) defines the 2004 Act. \
        Workplace Relations Act 1996 (Cth) governs Section 718 of the Workplace Relations Act and the Workplace Relations Act itself. \
        Gard Marine and Energy Ltd v China National Chartering Co Ltd (The Ocean Victory) [2017] UKSC 35 allows The Ocean Victory at para 114 and The Ocean Victory. \
        Mark Rowlands Ltd v Berni Inns Ltd (\"Mark Rowlands\") [1986] QB 211 held so in Mark Rowlands case (at pp 227-228). \
        CPR Pt 35.6 (\"CPR PD 35\") applies with Para 3 of CPR PD 35 and Part 29 of the Civil Procedure Rules.";
    let body_cites = extract(
        body,
        &Options {
            resolve: true,
            ..Options::default()
        },
    );
    let pra = body_cites.iter().find(|c| c.span.text.contains("Property (Relationships) Act 1976")).expect("PRA full");
    let maca = body_cites.iter().find(|c| c.span.text.contains("Marine and Coastal Area")).expect("MACA full");
    let wra = body_cites.iter().find(|c| c.span.text.contains("Workplace Relations Act 1996")).expect("WRA full");
    let ocean = body_cites.iter().find(|c| c.span.text == "[2017] UKSC 35").expect("Ocean full");
    let rowlands = body_cites.iter().find(|c| c.span.text == "[1986] QB 211").expect("Rowlands full");
    let cpr = body_cites.iter().find(|c| c.span.text == "CPR Pt 35.6").expect("CPR Pt 35.6 full");
    assert_eq!(cpr.authority, Authority::CourtRule);
    assert!(body_cites.iter().any(|c| c.span.text == "Part 29 of the Civil Procedure Rules" && c.authority == Authority::CourtRule));

    for (span_text, expected_ant) in [
        ("s 44 of the PRA", pra.index),
        ("Preamble and s 4 of MACA", maca.index),
        ("Section 718 of the Workplace Relations Act", wra.index),
        ("The Ocean Victory", ocean.index),
        ("Mark Rowlands case", rowlands.index),
        ("Para 3 of CPR PD 35", cpr.index),
    ] {
        let hit = body_cites
            .iter()
            .find(|c| c.span.text == span_text && c.form == Form::Reference)
            .unwrap_or_else(|| panic!("missing ref '{span_text}' in {body_cites:#?}"));
        assert_eq!(hit.antecedent, Some(expected_ant), "{span_text}");
        let style = hit.style.as_ref().unwrap();
        let title = span_text.rsplit_once(" of ").map_or(span_text, |(_, title)| title);
        let title = title.strip_prefix("the ").unwrap_or(title).trim_end_matches(" case");
        assert_eq!(&body[style.start..style.end], title);
    }
    let mod_cites = extract(
        body,
        &Options {
            resolve: true,
            detection_tier: legal_citations::Tier::Moderate,
            ..Options::default()
        },
    );
    let fsa_mod = mod_cites
        .iter()
        .find(|c| c.span.text.contains("Foreshore and Seabed Act 2004"))
        .expect("2004 Act full in moderate");
    let bare_2004 = mod_cites
        .iter()
        .find(|c| c.span.text == "the 2004 Act" && c.form == Form::Reference)
        .unwrap_or_else(|| panic!("missing ref 'the 2004 Act' in {mod_cites:#?}"));
    assert_eq!(bare_2004.antecedent, Some(fsa_mod.index), "the 2004 Act");
    assert!(
        !body_cites.iter().any(|c| c.span.text == "MACA" && c.form == Form::Reference),
        "bare statute acronym without pinpoint must not be emitted as a reference"
    );
    assert!(
        !body_cites.iter().any(|c| c.span.text == "Workplace Relations Act" && c.form == Form::Reference),
        "bare yearless statute title without pinpoint must not be emitted as a reference"
    );

    let regression = "R v Edwards [2024] NZSC 164 [2 December 2024]. Judgment: 2 December 2024.\n\
        SC 121/2023 SC 123/2023 SC 124/2023.\n\
        Foreshore and Seabed Act 2004 (FSA).\n\
        From Ngati Apa to the FSA\n\n[58] Next paragraph.\n\
        Appeal from a decision before the ID. This is the Decision.";
    let reg_cites = extract(
        regression,
        &Options {
            resolve: true,
            ..Options::default()
        },
    );
    let nzsc = reg_cites.iter().find(|c| c.span.text == "[2024] NZSC 164").expect("NZSC full");
    assert_eq!(nzsc.explicit_short_name, None);
    assert!(!reg_cites.iter().any(|c| c.span.text == "2 December 2024"));
    assert!(!reg_cites.iter().any(|c| c.span.text.contains("SC 123")));
    // The heading uses the defined Act. The next paragraph number is not a pinpoint.
    let act = reg_cites.iter().find(|c| c.explicit_short_name.as_deref() == Some("FSA")).unwrap();
    let fsa = reg_cites.iter().find(|c| c.span.text == "FSA" && c.form == Form::Reference).unwrap();
    assert_eq!(fsa.antecedent, Some(act.index));
    assert_eq!(fsa.full_span.text, "FSA");
    assert!(fsa.pinpoints.is_empty());
    assert!(!reg_cites.iter().any(|c| c.span.text.starts_with("ID")));
}

#[test]
fn bare_short_form_cases_and_abbreviated_statutes() {
    let text = "\
Impact Assessment Act, SC 2019, c 28, s 1. \
Canadian Environmental Assessment Act, 1992, SC 1992, c 37. \
See IAA, ss 5, 22(1), 63. Compare CEAA 1992, ss 5–11. \
See also Oldman River at paras 64–65 and R v Smith, para. 44. \
The Court at para 12 noted US, s 5 and Justice Brown at para 7 agreed.";
    let found = extract(
        text,
        &Options {
            resolve: true,
            detection_tier: legal_citations::Tier::Moderate,
            ..Options::default()
        },
    );

    let iaa = found
        .iter()
        .find(|c| c.full_span.text == "IAA, ss 5, 22(1), 63")
        .expect("IAA abbreviated statute ref");
    assert_eq!(iaa.form, Form::Reference);
    assert_eq!(iaa.authority, Authority::Statute);
    assert_eq!(iaa.antecedent, Some(0));

    let ceaa = found
        .iter()
        .find(|c| c.full_span.text == "CEAA 1992, ss 5–11")
        .expect("CEAA 1992 abbreviated statute ref");
    assert_eq!(ceaa.form, Form::Reference);
    assert_eq!(ceaa.authority, Authority::Statute);
    assert_eq!(ceaa.antecedent, Some(1));

    let oldman = found
        .iter()
        .find(|c| c.full_span.text == "Oldman River at paras 64–65")
        .expect("Oldman River bare case pinpoint");
    assert_eq!(oldman.form, Form::Reference);
    assert_eq!(oldman.authority, Authority::Case);
    assert_eq!(oldman.short_name.as_deref(), Some("Oldman River"));
    assert_eq!(pins(oldman), [range(PinpointKind::Paragraph, "64", "65")]);

    let rv = found
        .iter()
        .find(|c| c.full_span.text == "R v Smith, para. 44")
        .expect("R v Smith bare case pinpoint");
    assert_eq!(rv.form, Form::Reference);
    assert_eq!(rv.authority, Authority::Case);
    assert_eq!(rv.short_name.as_deref(), Some("R v Smith"));
    assert_eq!(pins(rv), [pin(PinpointKind::Paragraph, "44")]);

    // Standalone abbreviated statute when full Act was not cited at all.
    let standalone = cite("As required under PIPEDA, ss 7(1), 8 and UNDRIP, art 19.");
    assert!(standalone
        .iter()
        .any(|c| c.span.text == "PIPEDA" && c.authority == Authority::Statute));
    assert!(standalone
        .iter()
        .any(|c| c.span.text == "UNDRIP" && c.authority == Authority::Statute));

    // False-positive guards: Justice Brown, The Court, US s 5 must not be emitted.
    assert!(!found.iter().any(|c| c.span.text.contains("Court")));
    assert!(!found.iter().any(|c| c.span.text.contains("Justice")));
    assert!(!found.iter().any(|c| c.span.text == "US"));
}

#[test]
fn access_dates_and_forward_cross_refs_are_not_citations() {
    let url_only = extract(
        "Available at: http://www.achpr.org/communications/ (Accessed: 17 October 2022).",
        &Options {
            detection_tier: legal_citations::Tier::Moderate,
            ..Options::default()
        },
    );
    assert_eq!(url_only.len(), 1);
    assert_eq!(url_only[0].authority, legal_citations::Authority::Webpage);
    assert!(url_only[0].span.text.contains("achpr.org"));

    assert!(cite("(Accessed: 17 October 2022).").is_empty());

    let forward_only = cite("See discussion, infra. See also note 12 infra. Compare below n 9.");
    assert!(!forward_only.iter().any(|c| c.form == Form::Supra));

    let back_variants = cite("Jordan (n 2 above) [5]. As above. For reasons as above, this differs. As above noted, this differs. Smith, note 12 above. Idem.");
    assert!(
        back_variants
            .iter()
            .any(|c| c.form == Form::Supra && c.fields.note == Some(2)),
        "expected `(n 2 above)` as Supra note 2 in {back_variants:#?}"
    );
    assert!(
        back_variants
            .iter()
            .any(|c| c.form == Form::Supra && c.fields.note == Some(12)),
        "expected `note 12 above` as Supra note 12 in {back_variants:#?}"
    );
    let ibids: Vec<&str> = back_variants
        .iter()
        .filter(|c| c.form == Form::Ibid)
        .map(|c| c.span.text.as_str())
        .collect();
    assert_eq!(ibids, vec!["As above", "Idem."], "got {back_variants:#?}");

    assert!(
        cite("Appellants’ Case (24 May 2022) at para 5; Respondents’ Case (6 July 2022).").is_empty(),
        "plural possessive filings must not match news_grammar"
    );

    let jr_and_dash = cite("In R (Hamid) v Secretary of State for the Home Department, and Civil Procedure Regulation - clauses 9(1) and 10(1).");
    assert!(
        jr_and_dash.iter().any(|c| c.span.text == "R (Hamid) v Secretary of State for the Home Department"),
        "expected R (Applicant) v Respondent in {jr_and_dash:#?}"
    );
    assert!(
        jr_and_dash.iter().any(|c| c.span.text == "Civil Procedure Regulation - clauses 9(1) and 10(1)"),
        "expected dash-separated legislation pinpoint in {jr_and_dash:#?}"
    );
}



#[test]
fn caption_citations_cannot_anchor_body_references() {
    use legal_citations::{UnitKind, UnitRange};

    let caption = "R v Jordan, 2016 SCC 27.";
    for reference in ["Ibid.", "Jordan, supra."] {
        let text = format!("{caption}\n\n{reference}");
        let options = Options {
            resolve: true,
            units: Some(vec![UnitRange { start: 0, end: caption.len(), kind: UnitKind::Caption }]),
            ..Options::default()
        };
        let citations = extract(&text, &options);
        assert_eq!(citations.len(), 1);
        assert!(citations[0].span.start >= caption.len());
        assert_eq!(citations[0].antecedent, None);

        // Output selection alone still permits links to an omitted body citation.
        let body = Options { units: None, forms: Some(vec![citations[0].form]), ..options };
        let refs = extract(&text, &body);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].antecedent, Some(0));
    }
}

#[test]
fn a_decision_caption_keeps_earlier_rulings_and_related_cases() {
    let text = "Court of Appeal for Ontario\nNeutral citation\n2031 ONCA 45\n\
        Report citation\n123 DLR (4th) 52\n\
        See also - Foster v Vale, 2029 ONCA 92\n\
        Docket: A-42\nCitation: Ash v Bell, 2031 ONCA 45\n\
        Appeal from: Ash v Bell, 2029 ONSC 77\n\
        [1] We follow Green v Field, 2014 SCC 40.";
    let citations = cite(text);
    let cases: Vec<_> = citations.iter().map(|c| c.span.text.as_str()).collect();
    assert_eq!(cases, ["2029 ONCA 92", "2029 ONSC 77", "2014 SCC 40"]);
    assert_eq!(citations[0].index, 0);
}

#[test]
fn a_case_in_an_article_title_or_snippet_is_a_citation() {
    for text in [
        "Ash v Bell, 2021 SCC 45",
        "Ash v Bell, 2021 SCC 45\n\nThe court decided a procedural question.",
        "A case note\nAsh v Bell, 2021 SCC 45\n\nL. \u{c9}tienne, Faculty of Law",
        "TABLE OF AUTHORITIES\nAsh v Bell, 2021 SCC 45\n\nARGUMENT",
    ] {
        assert_eq!(one(text).span.text, "2021 SCC 45");
    }
}

#[test]
fn a_supplied_structure_takes_precedence_over_the_inferred_caption() {
    let text = "Court of Appeal\nNeutral citation: 2022 ONCA 97\nDocket: A-99\nBetween:\nAsh and Elm\n";
    assert!(cite(text).is_empty());
    let options = Options { units: Some(vec![]), ..Options::default() };
    assert_eq!(extract(text, &options)[0].span.text, "2022 ONCA 97");
}

#[test]
fn a_numbered_appeal_in_a_recital_is_external() {
    let text = "IN THE HIGH COURT OF LINTON\n\
        [1] Appeal from:\nCivil Appeal No. 333 of 2020\n\
        [2] Our order concerns a procedural question.";
    assert_eq!(one(text).span.text, "Civil Appeal No. 333 of 2020");
}

#[test]
fn a_docket_roster_requires_a_closing_party_role() {
    let list = "W.P.(C) No.7810 of 2020 W.P.(C) No.7825 of 2020\n\
        W.P.(C) No.7990 of 2020 W.P.(C) No.7991 of 2020";
    assert_eq!(cite(list).len(), 4);
    let filing = format!("{list}\n\nPetitioners\n\n-Versus-\n\nRespondent\n\
        We considered Civil Appeal No. 864 of 2017.");
    assert_eq!(one(&filing).span.text, "Civil Appeal No. 864 of 2017");
}

#[test]
fn a_court_title_with_a_date_does_not_resolve_ibid() {
    let text = "HIGH COURT OF AUSTRALIA\n\nElm v Pine [2022] HCA 17 3 March 2022\n\nORDER\n\nIbid.";
    let citation = one(text);
    assert_eq!(citation.form, Form::Ibid);
    assert_eq!(citation.antecedent, None);
}

#[test]
fn latin_expressions_and_normal_prose_are_not_ibid_references() {
    for text in [
        "The parties were ad idem.",
        "The rule is ne bis in\nidem.",
        "An argument idem per idem.",
        "As above, there is insufficient evidence.",
        "Ibid Limited sought leave.",
        "A hematoma in the supra orbital region.",
    ] {
        assert!(cite(text).is_empty(), "{text}");
    }
    for text in ["As above, page 4.", "Idem, at p. 5.", "Ibid."] {
        assert_eq!(one(text).form, Form::Ibid, "{text}");
    }
}
