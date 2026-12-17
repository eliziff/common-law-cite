//! Extraction stages (find, classify, metadata) through `extract`.

// The citation engine's data (legal-citations-data): this runs the engine.
use legal_citations_data as _;
use legal_citations::{
    extract, Authority, Citation, Form, Format, Options, ParentheticalKind,
    PinpointKind,
};

fn cite(text: &str) -> Vec<Citation> {
    extract(text, &Options::default())
}

fn one(text: &str) -> Citation {
    let citations = cite(text);
    assert_eq!(citations.len(), 1, "{text}: {citations:#?}");
    citations.into_iter().next().unwrap()
}

#[test]
fn dois_identify_cited_publications_and_stay_out_of_mastheads() {
    let text = concat!("Volume 4 (2) 2022 https://doi.org/10.1234/own\n\n",
        "References\n\n",
        "Green, J. \u{201c}A New Direction.\u{201d} Legal Review 12, no 2 (2021): 14\u{2013}19. https://doi.org/10.1234/other.");
    let cited = one(text);
    assert_eq!(cited.authority, Authority::Journal);
    assert_eq!(cited.style.as_ref().unwrap().text, "Green, J. \u{201c}A New Direction.\u{201d}");
    assert_eq!(cited.span.text, "Legal Review 12, no 2 (2021): 14\u{2013}19. https://doi.org/10.1234/other");
    assert_eq!(cited.fields.url.as_deref(), Some("https://doi.org/10.1234/other"));
    let wrapped = one(concat!("The previous sentence ends here. Green, Anne. \"A New Direction.\" ",
        "Legal\n\nReview 12, no 2 (2021): 14\u{2013}19. https://doi.org/10.1234/other."));
    assert_eq!(wrapped.style.as_ref().unwrap().text, "Green, Anne. \"A New Direction.\"");
    assert_eq!(wrapped.span.text, "Legal\n\nReview 12, no 2 (2021): 14\u{2013}19. https://doi.org/10.1234/other");
    let link = one("See <https://dx.doi.org/10.1234/another>.");
    assert_eq!(link.span.text, "https://dx.doi.org/10.1234/another");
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

fn range(kind: PinpointKind, first: &str, last: &str) -> (PinpointKind, String, Option<String>) {
    (kind, first.to_owned(), Some(last.to_owned()))
}

fn court(citation: &Citation) -> Option<&str> {
    citation.court.as_ref().map(|court| court.id.as_str())
}

/// Full spans never overlap, and the text is rebuilt exactly from them and
/// the gaps between them.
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
// Citation presence and occurrences.

#[test]
fn citation_presence_accepts_plain_text_and_unicode_case_names() {
    assert!(!legal_citations::has_citation("no citation here at all"));
    assert!(legal_citations::has_citation("R. v. Jordan, 2016 SCC 27"));
    assert!(legal_citations::has_citation("Éditions Écosociété Inc. v. Banro Corp."));
}

#[test]
fn citation_occurrence_separates_style_core_and_multiple_pinpoints() {
    let text = "See R. v. Jordan, 2016 SCC 27 at paras. 20, 23 and 25.";
    let citation = one(text);
    assert_eq!(citation.full_span.text, "R. v. Jordan, 2016 SCC 27 at paras. 20, 23 and 25");
    assert_eq!(citation.style.as_ref().unwrap().text, "R. v. Jordan");
    assert_eq!(citation.span.text, "2016 SCC 27");
    assert_eq!(citation.authority, Authority::Case);
    assert_eq!(citation.short_name.as_deref(), Some("R. v. Jordan"));
    assert_eq!(
        pins(&citation),
        [
            pin(PinpointKind::Paragraph, "20"),
            pin(PinpointKind::Paragraph, "23"),
            pin(PinpointKind::Paragraph, "25"),
        ]
    );
    assert!(citation.span.end <= citation.pinpoints[0].span.start);
    assert!(citation
        .pinpoints
        .windows(2)
        .all(|pair| pair[0].span.end <= pair[1].span.start));
    assert_eq!(citation.signal.as_ref().unwrap().text, "see");
}

#[test]
fn citation_occurrences_keep_repeated_matches_distinct_and_short_forms_local() {
    let text = "Hansman v Neufeld, 2023 SCC 14 [Hansman]. Then 2023 SCC 14 at para 9.";
    let citations = cite(text);
    assert_eq!(citations.len(), 2);
    assert_eq!(citations[0].short_name.as_deref(), Some("Hansman v Neufeld"));
    assert_eq!(citations[0].explicit_short_name.as_deref(), Some("Hansman"));
    let definition = citations[0].fields.explicit_short_span.as_ref().unwrap();
    assert_eq!(&text[definition.start..definition.end], "[Hansman]");
    assert_eq!(citations[0].full_span.text, "Hansman v Neufeld, 2023 SCC 14 [Hansman]");
    assert_eq!(citations[1].span.text, "2023 SCC 14");
    assert_eq!(citations[1].pinpoints[0].first, "9");
    assert!(citations[0].full_span.end <= citations[1].full_span.start);
}

#[test]
fn citation_offsets_are_bytes() {
    let text = "🦫 Éditions Écosociété Inc. v. Banro Corp., 2012 SCC 18 at para 7";
    let citation = one(text);
    assert_eq!(citation.full_span.start, "🦫 ".len());
    assert_eq!(citation.span.start, "🦫 Éditions Écosociété Inc. v. Banro Corp., ".len());
    assert_eq!(citation.style.as_ref().unwrap().text, "Éditions Écosociété Inc. v. Banro Corp.");
    assert_eq!(citation.pinpoints[0].first, "7");
}

#[test]
fn authority_references_reuse_reference_and_pinpoint_grammars() {
    let text = "🦫 Ibid at para 7; Smith, supra note 4 at pp. 10-11.";
    let citations = cite(text);
    assert_eq!(citations.len(), 2);
    assert_eq!(citations[0].form, Form::Ibid);
    assert_eq!(citations[0].span.start, "🦫 ".len());
    assert_eq!(citations[0].pinpoints[0].first, "7");
    assert_eq!(citations[1].form, Form::Supra);
    assert_eq!(citations[1].fields.note, Some(4));
    // A range is one pinpoint now, not two.
    assert_eq!(pins(&citations[1]), [range(PinpointKind::Page, "10", "11")]);
}

#[test]
fn reporter_citations_retain_case_identity_and_full_style() {
    for citation in [
        "[2015] 1 S.C.R. 331",
        "[2015] 1 SCR 331",
        "[2015] 1 R.C.S. 331",
        "(1994) 117 DLR (4th) 577",
        "(2003), 227 DLR (4th) 282",
        "(1895), 24 SCR 650",
    ] {
        let text = format!("See Carter v. Canada (Attorney General), {citation} at para 7.");
        let item = one(&text);
        assert_eq!(item.authority, Authority::Case, "{citation}");
        assert_eq!(item.format, Some(Format::Reporter), "{citation}");
        assert_eq!(item.span.text, citation);
        assert_eq!(item.short_name.as_deref(), Some("Carter v. Canada (Attorney General)"));
        assert_eq!(item.pinpoints[0].first, "7");
    }
}

#[test]
fn article_dates_are_not_authorities() {
    for month in [
        "January", "February", "March", "April", "May", "June", "July", "August", "September",
        "October", "November", "December",
    ] {
        assert!(cite(&format!("Vice, 21 {month} 2016.")).is_empty());
    }
    assert_eq!(cite("123 Mass 456").len(), 1);
}

#[test]
fn case_signals_follow_note_labels_and_leave_the_left_party_intact() {
    let case = one("5 See United States v. Nosal, 676 F.3d 854 (9th Cir. 2012).");
    assert_eq!(case.full_span.text, "United States v. Nosal, 676 F.3d 854 (9th Cir. 2012)");
    assert_eq!(case.signal.unwrap().text, "see");
    let party = one("See v. City of Seattle, 387 U.S. 541, 544 (1967).");
    assert_eq!(party.style.unwrap().text, "See v. City of Seattle");
    assert!(party.signal.is_none());
}

#[test]
fn en_dash_is_part_of_both_full_and_short_case_names() {
    let full = one("Mendez–Barrera v. Holder, 602 F.3d 21 (1st Cir. 2010).");
    assert_eq!(full.style.unwrap().text, "Mendez–Barrera v. Holder");
    let short = one("Mendez–Barrera, 602 F.3d at 27 (emphases added).");
    assert_eq!(short.full_span.text, "Mendez–Barrera, 602 F.3d at 27");
}

#[test]
fn numbered_case_names_do_not_lose_their_first_words() {
    let text = "See 40 Days for Life v. Dietrich, 2024 ONCA 599 at para 2.";
    let citation = one(text);
    assert_eq!(citation.short_name.as_deref(), Some("40 Days for Life v. Dietrich"));
    assert_eq!(&text[citation.full_span.start..citation.full_span.end], citation.full_span.text);
}

#[test]
fn citation_expands_parenthesized_left_party() {
    let citation = one("Quebec (Attorney General) v. Blaikie, [1979] 2 SCR 1016");
    assert_eq!(citation.authority, Authority::Case);
    assert_eq!(
        citation.full_span.text,
        "Quebec (Attorney General) v. Blaikie, [1979] 2 SCR 1016"
    );
    assert_eq!(citation.span.text, "[1979] 2 SCR 1016");
    assert_eq!(citation.short_name.as_deref(), Some("Quebec (Attorney General) v. Blaikie"));
    assert!(citation.reasons.iter().any(|reason| reason == "same_text_style"));
    let parties = citation.parties.unwrap();
    assert_eq!(parties.plaintiff.as_deref(), Some("Quebec (Attorney General)"));
    assert_eq!(parties.defendant.as_deref(), Some("Blaikie"));
}

#[test]
fn numbered_paragraph_labels_and_lead_in_stay_out_of_style() {
    for (text, styled) in [
        ("1. In R v Oakes, [1986] 1 SCR 103 at 138, the Court set out the test.", "R v Oakes, [1986] 1 SCR 103"),
        ("3. R v Jordan, 2016 SCC 27 at para 5.", "R v Jordan, 2016 SCC 27"),
        ("[14] Haaretz.com v Goldhar, 2018 SCC 28 at para 12.", "Haaretz.com v Goldhar, 2018 SCC 28"),
        ("(b) In Smith v Jones, 2020 ONCA 11, the court agreed.", "Smith v Jones, 2020 ONCA 11"),
        ("1985 Sawridge Trust v. Alberta, 2017 ABCA 400", "1985 Sawridge Trust v. Alberta, 2017 ABCA 400"),
    ] {
        let citation = cite(text).remove(0);
        assert_eq!(&text[citation.full_span.start..citation.span.end], styled, "{text}");
    }
}

#[test]
fn non_party_parentheticals_stay_out_of_style() {
    for text in [
        "X (1998) v. Smith, 2020 SCC 1",
        "X (2d) v. Smith, 2012 SCC 1",
        "X (see below) v. Smith, 2015 SCC 1",
    ] {
        let citation = cite(text).pop().unwrap();
        assert_eq!(citation.authority, Authority::Case);
        assert!(citation.style.is_none(), "{text}");
        assert!(!citation.reasons.iter().any(|reason| reason == "same_text_style"));
    }
}

// ---------------------------------------------------------------------------
// Classification: neutral citations.

#[test]
fn neutral_citations_read_year_court_and_number() {
    let citation = one("R v Jordan, 2016 SCC 27");
    assert_eq!(citation.format, Some(Format::Neutral));
    assert_eq!(citation.fields.year.as_deref(), Some("2016"));
    assert_eq!(citation.fields.series.as_deref(), Some("SCC"));
    assert_eq!(citation.fields.number.as_deref(), Some("27"));
    assert_eq!(court(&citation), Some("scc"));
    assert_eq!(citation.court.as_ref().unwrap().text, "SCC");
    assert_eq!(citation.jurisdiction.as_deref(), Some("ca"));
}

#[test]
fn french_neutral_citations_map_to_the_english_court() {
    let citation = one("Voir R c Jordan, 2016 CSC 27, au para 12.");
    assert_eq!(court(&citation), Some("scc"));
    assert_eq!(citation.language.as_deref(), Some("fr"));
    assert_eq!(citation.signal.as_ref().unwrap().text, "voir");
    assert_eq!(citation.style.as_ref().unwrap().text, "R c Jordan");
    let parties = citation.parties.as_ref().unwrap();
    assert_eq!((parties.plaintiff.as_deref(), parties.defendant.as_deref()), (Some("R"), Some("Jordan")));
    assert_eq!(pins(&citation), [pin(PinpointKind::Paragraph, "12")]);
}

#[test]
fn tribunal_neutral_citations_are_found_and_classified() {
    let citation = one("Commissioner of Competition v Superior Propane, 2020 Comp Trib 6 at para 3.");
    assert_eq!(citation.span.text, "2020 Comp Trib 6");
    assert_eq!(citation.format, Some(Format::Neutral));
    assert_eq!(citation.fields.series.as_deref(), Some("Comp Trib"));
    assert!(citation.court.is_some());
    let labour = one("Nav Canada, 2000 CIRB LD 213.");
    assert_eq!(labour.span.text, "2000 CIRB LD 213");
    assert_eq!(labour.fields.number.as_deref(), Some("213"));
    assert!(labour.court.is_some());
}

#[test]
fn commonwealth_bracketed_neutral_citations() {
    for (text, core, id, jurisdiction) in [
        ("R (Miller) v Secretary of State [2019] UKSC 5", "[2019] UKSC 5", "uksc", "uk"),
        ("Smith v Jones [2003] EWCA Civ 1", "[2003] EWCA Civ 1", "ewca-civ", "uk"),
        ("Love v Commonwealth [2020] HCA 5", "[2020] HCA 5", "hca", "au"),
        ("Ellis v R [2020] NZSC 5", "[2020] NZSC 5", "nzsc", "nz"),
    ] {
        let citation = one(text);
        assert_eq!(citation.span.text, core);
        assert_eq!(citation.format, Some(Format::Neutral), "{text}");
        assert_eq!(court(&citation), Some(id), "{text}");
        assert!(citation.jurisdiction.as_deref().unwrap().starts_with(jurisdiction), "{text}");
    }
}

#[test]
fn colliding_court_identifiers_are_told_apart_by_brackets() {
    let citations = cite("Wu v Minister [2020] FCA 5; Canada v Wu, 2020 FCA 5.");
    assert_eq!(court(&citations[0]), Some("fca-au"));
    assert_eq!(citations[0].jurisdiction.as_deref(), Some("au"));
    assert_eq!(court(&citations[1]), Some("fca"));
    assert_eq!(citations[1].jurisdiction.as_deref(), Some("ca"));
}

#[test]
fn uk_bracketed_paragraph_pinpoints() {
    let citation = one("Montgomery v Lanarkshire Health Board [2015] UKSC 11 at [87]-[90].");
    assert_eq!(pins(&citation), [range(PinpointKind::Paragraph, "87", "90")]);
}

// ---------------------------------------------------------------------------
// Classification: reporters, CanLII and databases.

#[test]
fn year_as_volume_reports_are_cases_with_canonical_reporters() {
    let jordan = one("R v Jordan, [2016] 1 SCR 631 at paras 62-64.");
    assert_eq!(jordan.authority, Authority::Case);
    assert_eq!(jordan.format, Some(Format::Reporter));
    assert_eq!(jordan.fields.year.as_deref(), Some("2016"));
    assert_eq!(jordan.fields.volume.as_deref(), Some("1"));
    assert_eq!(jordan.fields.reporter.as_deref(), Some("SCR"));
    assert_eq!(jordan.fields.reporter_canonical.as_deref(), Some("SCR"));
    assert_eq!(jordan.fields.page.as_deref(), Some("631"));
    assert_eq!(court(&jordan), Some("scc"));
    // A range is one pinpoint and keeps paragraph 63 inside it.
    assert_eq!(pins(&jordan), [range(PinpointKind::Paragraph, "62", "64")]);

    let donoghue = one("Donoghue v Stevenson [1932] AC 562 at 580.");
    assert_eq!(donoghue.authority, Authority::Case);
    assert_eq!(donoghue.fields.volume, None);
    assert_eq!(donoghue.fields.reporter_canonical.as_deref(), Some("AC"));
    assert_eq!(pins(&donoghue), [pin(PinpointKind::Page, "580")]);

    let mabo = one("Mabo v Queensland (No 2) (1992) 175 CLR 1 at 42.");
    assert_eq!(mabo.authority, Authority::Case);
    assert_eq!(mabo.format, Some(Format::Reporter));
    // Canadian-first (jurisdictionPriority defaults to ["ca"]): the setting ranks before the year's form.
    assert_eq!(mabo.jurisdiction.as_deref(), Some("ca"));
    assert_eq!(mabo.style.as_ref().unwrap().text, "Mabo v Queensland (No 2)");
}

#[test]
fn report_start_pages_for_scr_headers() {
    // The page a reported judgment starts on is read from its header.
    for header in ["[2016] 1 S.C.R. 631", "[2016] 1 R.C.S. 631", "[2016] 1 SCR 631"] {
        let citation = one(header);
        assert_eq!(citation.authority, Authority::Case, "{header}");
        assert_eq!(citation.format, Some(Format::Reporter), "{header}");
        assert_eq!(citation.fields.page.as_deref(), Some("631"), "{header}");
        assert_eq!(citation.fields.reporter_canonical.as_deref(), Some("SCR"), "{header}");
    }
    assert_eq!(one("[2016] 1 R.C.S. 631").language.as_deref(), Some("fr"));
}

#[test]
fn colliding_report_series_are_told_apart_by_year_style() {
    let citations = cite("Smith v Jones (2001) 110 FCR 1; Doe v Canada, [2005] 1 FCR 123.");
    // Canadian-first (jurisdictionPriority defaults to ["ca"]): the setting ranks before the year's form.
    assert_eq!(citations[0].jurisdiction.as_deref(), Some("ca"));
    assert_eq!(citations[1].jurisdiction.as_deref(), Some("ca"));
}

#[test]
fn canlii_citations_take_their_court_from_the_parenthetical() {
    let citation = one("R v Smith, 2004 CanLII 12345 (ON CA) at para 5.");
    assert_eq!(citation.format, Some(Format::CanLii));
    assert_eq!(citation.fields.year.as_deref(), Some("2004"));
    assert_eq!(citation.fields.number.as_deref(), Some("12345"));
    assert_eq!(court(&citation), Some("onca"));
    assert_eq!(citation.jurisdiction.as_deref(), Some("ca-on"));
    assert_eq!(citation.parentheticals[0].kind, ParentheticalKind::Court);
    assert_eq!(pins(&citation), [pin(PinpointKind::Paragraph, "5")]);
}

#[test]
fn database_identifiers() {
    let citations = cite(
        "Smith v Jones, 2019 CarswellOnt 123 (Ont SCJ); Doe v Roe, [2019] OJ No 45 (QL); Roe v Doe, 2019 WL 123456 (2d Cir. 1999).",
    );
    assert_eq!(cores(&citations), ["2019 CarswellOnt 123", "[2019] OJ No 45", "2019 WL 123456"]);
    for citation in &citations {
        assert_eq!(citation.format, Some(Format::Database), "{}", citation.span.text);
        assert_eq!(citation.authority, Authority::Case);
    }
    assert_eq!(citations[0].fields.reporter.as_deref(), Some("CarswellOnt"));
    assert_eq!(court(&citations[0]), Some("onsc"));
    assert_eq!(citations[0].jurisdiction.as_deref(), Some("ca-on"));
    assert_eq!(citations[1].fields.number.as_deref(), Some("45"));
    assert_eq!(citations[1].parentheticals[0].kind, ParentheticalKind::Source);
    assert_eq!(citations[2].fields.reporter.as_deref(), Some("WL"));
    assert_eq!(court(&citations[2]), Some("ca2"));
    assert_eq!(citations[2].fields.year.as_deref(), Some("2019"));
}

#[test]
fn us_reporters_bluebook_pinpoints_and_date_parentheticals() {
    let citation = cite("Roe v. Wade, 410 U.S. 113, 153 (1973).").remove(0);
    assert_eq!(citation.format, Some(Format::Reporter));
    assert_eq!(citation.fields.volume.as_deref(), Some("410"));
    assert_eq!(citation.fields.reporter_canonical.as_deref(), Some("U.S."));
    assert_eq!(citation.fields.page.as_deref(), Some("113"));
    assert_eq!(citation.fields.year.as_deref(), Some("1973"));
    assert_eq!(pins(&citation), [pin(PinpointKind::Page, "153")]);
    assert_eq!(citation.parentheticals[0].kind, ParentheticalKind::Date);
    assert_eq!(citation.full_span.text, "Roe v. Wade, 410 U.S. 113, 153 (1973)");
}

#[test]
fn us_journals_are_journals_not_cases() {
    let citation = one("Richard Posner, The Problems, 100 Harv. L. Rev. 1234, 1240 (1987).");
    assert_eq!(citation.authority, Authority::Journal);
    assert_eq!(citation.fields.volume.as_deref(), Some("100"));
    assert_eq!(citation.fields.page.as_deref(), Some("1234"));
    assert_eq!(pins(&citation), [pin(PinpointKind::Page, "1240")]);
    // As eyecite reads a journal citation (the conformance case "Originalism without Foundations, 65 N.Y.U. L. Rev.
    // 1373 (1990)"): its author and title stay out of it.
    assert!(citation.style.is_none());
}

#[test]
fn mcgill_journal_articles() {
    let citation = one("Alice Woolley, \"Lawyer Regulation in Canada\" (2017) 95:4 Can Bar Rev 893 at 900.");
    assert_eq!(citation.authority, Authority::Journal);
    assert_eq!(citation.format, Some(Format::Publication));
    assert_eq!(citation.fields.year.as_deref(), Some("2017"));
    assert_eq!(citation.fields.volume.as_deref(), Some("95"));
    assert_eq!(citation.fields.reporter.as_deref(), Some("Can Bar Rev"));
    assert_eq!(citation.fields.page.as_deref(), Some("893"));
    assert_eq!(pins(&citation), [pin(PinpointKind::Page, "900")]);
}

#[test]
fn books_and_book_chapters() {
    let mod_opts = Options {
        detection_tier: legal_citations::Tier::Moderate,
        ..Options::default()
    };
    let book = extract("Peter Hogg, Constitutional Law of Canada, 5th ed (Toronto: Carswell, 2007) at 121.", &mod_opts).pop().unwrap();
    assert_eq!(book.authority, Authority::Book);
    assert_eq!(book.fields.edition.as_deref(), Some("5th"));
    assert_eq!(book.fields.place.as_deref(), Some("Toronto"));
    assert_eq!(book.fields.publisher.as_deref(), Some("Carswell"));
    assert_eq!(book.fields.year.as_deref(), Some("2007"));
    assert_eq!(pins(&book), [pin(PinpointKind::Page, "121")]);
    let chapter = extract("Jane Doe, \"Killing\" in John Roe, ed, The Ethics of Killing (New York: Oxford University Press, 2015) 45 at 50.", &mod_opts).pop().unwrap();
    assert_eq!(chapter.authority, Authority::BookChapter);
    assert_eq!(chapter.fields.page.as_deref(), Some("45"));
    assert_eq!(pins(&chapter), [pin(PinpointKind::Page, "50")]);
}

#[test]
fn webpages() {
    let citation = extract(
        "Supreme Court Act, online: <https://laws-lois.justice.gc.ca/eng/acts/S-26/>.",
        &Options {
            detection_tier: legal_citations::Tier::Moderate,
            ..Options::default()
        },
    ).pop().unwrap();
    // A link whose title names an enactment cites that enactment.
    assert_eq!(citation.authority, Authority::Statute);
    assert_eq!(citation.format, Some(Format::Url));
    assert_eq!(
        citation.fields.url.as_deref(),
        Some("https://laws-lois.justice.gc.ca/eng/acts/S-26/")
    );
}

// ---------------------------------------------------------------------------
// Pinpoints.

#[test]
fn pinpoint_kinds_ranges_and_lists() {
    let citation = one("Criminal Code, RSC 1985, c C-46, ss 7(2)-(4), 8 and 9.");
    assert_eq!(
        pins(&citation),
        [
            range(PinpointKind::Section, "7(2)", "7(4)"),
            pin(PinpointKind::Section, "8"),
            pin(PinpointKind::Section, "9"),
        ]
    );
    let citation = one("R v Oakes, [1986] 1 SCR 103 at 553, 559.");
    assert_eq!(pins(&citation), [pin(PinpointKind::Page, "553"), pin(PinpointKind::Page, "559")]);
    let citation = one("R v Oakes, [1986] 1 SCR 103 at 191-92.");
    assert_eq!(pins(&citation), [range(PinpointKind::Page, "191", "192")]);
    let citation = one("Jordan, supra note 4 at 12 n 4.");
    assert_eq!(pins(&citation), [pin(PinpointKind::Page, "12"), pin(PinpointKind::Footnote, "4")]);
    let citation = one("Smith v Jones, 2020 ONCA 1 at ¶ 12.");
    assert_eq!(pins(&citation), [pin(PinpointKind::Paragraph, "12")]);
    let citation = one("Id. at p. 5.");
    assert_eq!(pins(&citation), [pin(PinpointKind::Page, "5")]);
    let citation = one("R v Smith, 2020 SCC 1 at xii.");
    assert_eq!(pins(&citation), [pin(PinpointKind::Page, "xii")]);
}

#[test]
fn french_pinpoints() {
    let citation = one("Voir Jordan, précité note 4, aux paras 23 à 27.");
    assert_eq!(pins(&citation), [range(PinpointKind::Paragraph, "23", "27")]);
    let citation = one("Code civil du Québec, RLRQ c CCQ-1991, à l'art 1457.");
    assert_eq!(pins(&citation), [pin(PinpointKind::Article, "1457")]);
    let citation = one("R c Jordan, 2016 CSC 27, au par 12.");
    assert_eq!(pins(&citation), [pin(PinpointKind::Paragraph, "12")]);
}

#[test]
fn schedule_subsection_rule_and_clause_pinpoints() {
    let citation = one("Government Organization Act, RSA 2000, c G-10, Sched 9, s 2(b).");
    assert_eq!(citation.fields.schedule.as_deref(), Some("9"));
    assert_eq!(pins(&citation), [pin(PinpointKind::Section, "2(b)")]);
    let citation = one("DOLA, SO 1990, c D.16, subsection 4(4).");
    assert_eq!(pins(&citation), [pin(PinpointKind::Subsection, "4(4)")]);
    let citation = one("Criminal Code, RSC 1985, c C-46, cl 5.");
    assert_eq!(pins(&citation), [pin(PinpointKind::Clause, "5")]);
    let citation = one("Smith v Jones, 2020 ONCA 1, sch 2.");
    assert_eq!(pins(&citation), [pin(PinpointKind::Schedule, "2")]);
}

#[test]
fn pinpoints_never_swallow_the_next_citation() {
    let citations = cite("Groia v Law Society, 2018 SCC 27, [2018] 1 SCR 772 at paras 64–67.");
    assert_eq!(cores(&citations), ["2018 SCC 27", "[2018] 1 SCR 772"]);
    assert!(citations[0].pinpoints.is_empty());
    assert_eq!(pins(&citations[1]), [range(PinpointKind::Paragraph, "64", "67")]);
}

// ---------------------------------------------------------------------------
// Parentheticals and history.

#[test]
fn trailing_explanations_are_metadata_outside_the_citation() {
    let id = one("Id. at 116 (internal quotation marks omitted).");
    assert_eq!(id.full_span.text, "Id. at 116");
    assert_eq!(id.parentheticals[0].span.text, "(internal quotation marks omitted)");

    let case = one("Roe v. Wade, 410 U.S. 113, 153 (1973) (cleaned up) (emphasis added).");
    assert_eq!(case.full_span.text, "Roe v. Wade, 410 U.S. 113, 153 (1973)");
    assert_eq!(case.parentheticals.len(), 3);

    let named = one("R v Jordan, 2016 SCC 27 [Jordan] (emphasis added).");
    assert_eq!(named.full_span.text, "R v Jordan, 2016 SCC 27 [Jordan]");

    for text in ["Id. § 222 (a)", "R v Smith, 2015 SCC 34 (Petition No. 6 of 2014)"] {
        assert_eq!(one(text).full_span.text, text);
    }
}

#[test]
fn explanatory_court_and_source_parentheticals() {
    let citations = cite(
        "R v Oakes, [1986] 1 SCR 103 (holding that the test applies); R v Smith, 2015 SCC 34 (Abella J dissenting); Rylands v Fletcher (1868), LR 3 HL 330 (HL).",
    );
    assert_eq!(citations[0].parentheticals[0].kind, ParentheticalKind::Explanatory);
    assert_eq!(citations[0].parentheticals[0].content, "holding that the test applies");
    assert_eq!(citations[1].parentheticals[0].kind, ParentheticalKind::Explanatory);
    let last = citations.last().unwrap();
    assert_eq!(last.parentheticals.last().unwrap().kind, ParentheticalKind::Court);
}

#[test]
fn nested_parentheticals_stay_balanced() {
    let citation = one("R v Smith, 2015 SCC 34 (quoting the trial judge (at para 4)).");
    assert_eq!(citation.parentheticals.len(), 1);
    assert_eq!(citation.parentheticals[0].content, "quoting the trial judge (at para 4)");
}

#[test]
fn a_parenthetical_holding_a_citation_is_left_to_that_citation() {
    let text = "R v Jones, 2017 SCC 60 (citing R v Oakes, [1986] 1 SCR 103).";
    let citations = cite(text);
    assert_eq!(cores(&citations), ["2017 SCC 60", "[1986] 1 SCR 103"]);
    assert_lossless(text, &citations);
}

#[test]
fn subsequent_history_links_to_the_next_citation() {
    let citations = cite("R v First, 2020 SCC 1 aff’d R v Second, 2021 SCC 2.");
    assert_eq!(citations.len(), 2);
    assert_eq!(citations[0].history[0].relation, "affirmed");
    assert_eq!(citations[0].history[0].target, Some(1));
    assert_eq!(citations[1].style.as_ref().unwrap().text, "R v Second");

    let citations = cite("Smith v Jones, 2018 ONSC 1, rev'd 2019 ONCA 5, aff'd 2020 SCC 3.");
    assert_eq!(citations.len(), 3);
    assert_eq!(citations[0].history[0].relation, "reversed");
    assert_eq!(citations[0].history[0].target, Some(1));
    assert_eq!(citations[1].history[0].relation, "affirmed");
    assert_eq!(citations[1].history[0].target, Some(2));
}

#[test]
fn leave_and_appeal_history() {
    let citations = cite("Smith v Jones, 2019 ONCA 5, leave to appeal to SCC refused, 2020 CanLII 1234 (SCC).");
    assert_eq!(citations.len(), 2);
    assert_eq!(citations[0].history[0].relation, "leave_refused");
    assert_eq!(citations[0].history[0].span.text, "leave to appeal to SCC refused");
    assert_eq!(citations[0].history[0].target, Some(1));
    assert_eq!(court(&citations[1]), Some("scc"));

    let citations = cite("Tremblay c Roy, 2019 QCCA 5, autorisation d'appel à la CSC refusée, 2020 CanLII 99 (CSC).");
    assert_eq!(citations[0].history[0].relation, "leave_refused");
    assert_eq!(citations[0].history[0].target, Some(1));

    for (phrase, relation) in [
        ("leave to appeal granted", "leave_granted"),
        ("appeal dismissed", "appeal_dismissed"),
        ("var'd", "varied"),
        ("affirmed", "affirmed"),
        ("overruled by", "overruled"),
        ("rev’g", "reversing"),
    ] {
        let text = format!("Smith v Jones, 2019 ONCA 5, {phrase} 2020 SCC 3.");
        let citations = cite(&text);
        assert_eq!(citations[0].history[0].relation, relation, "{text}");
        assert_eq!(citations[0].history[0].target, Some(1), "{text}");
    }
}

#[test]
fn history_without_a_following_citation_has_no_target() {
    let citation = one("Smith v Jones, 2019 ONCA 5, leave to appeal to SCC refused.");
    assert_eq!(citation.history[0].relation, "leave_refused");
    assert_eq!(citation.history[0].target, None);
}

// ---------------------------------------------------------------------------
// Parties and styles.

#[test]
fn single_party_styles_are_kept_without_parties() {
    let citations = cite(
        "Re Moore, 2020 ONCA 1 at para 4; Reference re Secession of Quebec, [1998] 2 SCR 217; Renvoi relatif à la sécession du Québec, [1998] 2 RCS 217; Moore (Re), 2021 ONCA 2.",
    );
    let styles = citations
        .iter()
        .map(|citation| citation.style.as_ref().map(|style| style.text.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        styles,
        [
            Some("Re Moore"),
            Some("Reference re Secession of Quebec"),
            Some("Renvoi relatif à la sécession du Québec"),
            Some("Moore (Re)"),
        ]
    );
    assert!(citations.iter().all(|citation| citation.parties.is_none()));
    assert_eq!(citations[0].short_name.as_deref(), Some("Re Moore"));
}

#[test]
fn corporate_names_keep_their_periods_and_versus() {
    let text = "1068490 Ontario Ltd. V. Marlin Center Mobile Homes Inc. and Howard Geisler, 2001 CarswellOnt 4564, at para. 21 (Book of Authorities TAB 17)";
    let citation = one(text);
    assert_eq!(citation.full_span.text, text);
    assert_eq!(citation.format, Some(Format::Database));
    let parties = citation.parties.as_ref().unwrap();
    assert_eq!(parties.plaintiff.as_deref(), Some("1068490 Ontario Ltd."));
    assert_eq!(parties.defendant.as_deref(), Some("Marlin Center Mobile Homes Inc. and Howard Geisler"));
    assert_eq!(pins(&citation), [pin(PinpointKind::Paragraph, "21")]);
    assert_eq!(citation.parentheticals[0].kind, ParentheticalKind::Explanatory);
}

#[test]
fn versus_variants_split_parties() {
    for (text, plaintiff, defendant) in [
        ("Smith v. Jones, 2020 ONCA 1", "Smith", "Jones"),
        ("Smith vs. Jones, 2020 ONCA 1", "Smith", "Jones"),
        ("Québec (Procureur général) c. Blaikie, [1979] 2 RCS 1016", "Québec (Procureur général)", "Blaikie"),
    ] {
        let parties = one(text).parties.expect(text);
        assert_eq!((parties.plaintiff.as_deref(), parties.defendant.as_deref()), (Some(plaintiff), Some(defendant)));
    }
}

// ---------------------------------------------------------------------------
// Footnote splitting fidelity.

#[test]
fn quoted_semicolons_do_not_split_an_authority() {
    let text = "Jane Doe, \"A Title; With a Subtitle\" (2020) 1 Queen's LJ 10; commentary; R v Oakes, [1986] 1 SCR 103.";
    let citations = cite(text);
    assert_eq!(citations.len(), 2);
    assert_eq!(
        citations[0].full_span.text,
        "Jane Doe, \"A Title; With a Subtitle\" (2020) 1 Queen's LJ 10"
    );
    assert_eq!(citations[0].authority, Authority::Journal);
    assert_eq!(citations[1].full_span.text, "R v Oakes, [1986] 1 SCR 103");
    assert_lossless(text, &citations);
}

#[test]
fn footnotes_rebuild_losslessly_from_spans_and_gaps() {
    for text in [
        "2018 SCC 27; 2019 SCC 1",
        "Johnson, supra note 243 at para 19 citing Lyons, supra note 243 at page 339.",
        "Groia v Law Society, 2018 SCC 27, [2018] 1 SCR 772 at paras 64–67.",
        "🦫 R v First, 2020 SCC 1 aff’d R v Second, 2021 SCC 2.",
        "Roe v Wade, 410 U.S. 113; claim under 42 U.S.C. § 1983.",
        "See e.g. R v Oakes, [1986] 1 SCR 103 at 138 (holding that the test applies); Ibid at 140; Jordan, supra note 4 [emphasis added].",
        "Alice Woolley, “Lawyer Regulation; A Survey” (2017) 95:4 Can Bar Rev 893 at 900; see also Hogg, Constitutional Law (Toronto: Carswell, 2007) at 121.",
        "Canadian Charter of Rights and Freedoms, s 7, Part I of the Constitution Act, 1982, being Schedule B to the Canada Act 1982 (UK), 1982, c 11; Criminal Code, RSC 1985, c C-46, s 718.",
    ] {
        let citations = cite(text);
        assert!(!citations.is_empty(), "{text}");
        assert_lossless(text, &citations);
    }
    let text = "2018 SCC 27; 2019 SCC 1";
    let citations = cite(text);
    assert_eq!(&text[citations[0].full_span.end..citations[1].full_span.start], "; ");
}

#[test]
fn parallel_reporters_and_us_statutes_split_by_grammar() {
    let citations = cite("Roe v Wade, 410 U.S. 113; claim under 42 U.S.C. § 1983.");
    assert_eq!(
        citations.iter().map(|citation| citation.authority).collect::<Vec<_>>(),
        [Authority::Case, Authority::Statute]
    );
    let citations = cite("Groia v Law Society, 2018 SCC 27, [2018] 1 SCR 772 at paras 64–67.");
    assert_eq!(citations.len(), 2);
}

// ---------------------------------------------------------------------------
// Excerpt classification (citator treatment filter).

#[test]
fn excerpt_classification_is_unchanged() {
    use legal_citations::excerpt::classify_citator_excerpt;
    let list = classify_citator_excerpt(
        "R v Oakes, [1986] 1 SCR 103; R v Jordan, 2016 SCC 27; R v Grant, 2009 SCC 32; R v Mann, 2004 SCC 52.",
    );
    assert_eq!(list.kind, "authority_list");
    let prose = classify_citator_excerpt(
        "The court considered whether the delay was unreasonable in the circumstances of the case, and it held that the trial judge was right to stay the proceedings.",
    );
    assert_eq!(prose.kind, "prose");
    assert_eq!(classify_citator_excerpt("too short").kind, "insufficient");
}

#[test]
fn commonwealth_reports_cap_statutes_and_bare_page_pinpoints() {
    let za = extract(
        "Makwanyane, 1995 (3) SA 391 (CC); S v M, 2007 (2) SACR 539 (CC); Grootboom, 2000 (11) BCLR 1169 (CC).",
        &Options::default(),
    );
    assert_eq!(za.len(), 3);
    assert_eq!(za[0].fields.reporter.as_deref(), Some("SA"));
    assert_eq!(za[0].fields.year.as_deref(), Some("1995"));
    assert_eq!(za[0].fields.volume.as_deref(), Some("3"));
    assert_eq!(za[0].fields.page.as_deref(), Some("391"));
    assert_eq!(za[1].fields.reporter.as_deref(), Some("SACR"));
    assert_eq!(za[2].fields.reporter.as_deref(), Some("BCLR"));

    let cap = extract(
        "Companies Ordinance (Cap 622), s 12; Companies Act (Cap 50, 2006 Rev Ed), s 216.",
        &Options::default(),
    );
    assert_eq!(cap.len(), 2);
    assert_eq!(cap[0].authority, Authority::Statute);
    assert_eq!(cap[0].fields.series.as_deref(), Some("Cap"));
    assert_eq!(cap[0].fields.chapter.as_deref(), Some("622"));
    assert_eq!(cap[1].fields.chapter.as_deref(), Some("50"));
    assert_eq!(cap[1].fields.year.as_deref(), Some("2006"));

    let pins = extract(
        "Donoghue v Stevenson, [1932] AC 562, 580; Mabo v Queensland (No 2), (1992) 175 CLR 1, 15 [32].",
        &Options::default(),
    );
    assert_eq!(pins[0].pinpoints.len(), 1);
    assert_eq!(pins[0].pinpoints[0].kind, PinpointKind::Page);
    assert_eq!(pins[0].pinpoints[0].first, "580");
    assert_eq!(pins[1].pinpoints.len(), 2);
    assert_eq!(pins[1].pinpoints[0].kind, PinpointKind::Page);
    assert_eq!(pins[1].pinpoints[0].first, "15");
    assert_eq!(pins[1].pinpoints[1].kind, PinpointKind::Paragraph);
    assert_eq!(pins[1].pinpoints[1].first, "32");
}

#[test]
fn commonwealth_international_and_us_general_fixes() {
    // Tier 1 & Tier 2 new jurisdictions + Canadian SCC/SCR non-regression.
    let text = "\
        R v Jordan 2019 SCC 65. Morgentaler [1986] 1 SCR 103.\n\
        Kesavananda Bharati v State of Kerala (1973) 4 SCC 225; State v X, 2023:DHC:4512; \
        A v B, 2020 SCC OnLine Del 123; C v D, MANU/SC/0456/2021; \
        Bharatiya Nyaya Sanhita 2023; Article 21 of the Constitution of India.\n\
        HKSAR v Chan [2020] HKLRD 12; Re X [2021] HKCA 55; Y v Z [2022] HKC 10.\n\
        PP v A [2019] 4 MLJ 1; B v C [2020] 2 CLJ 34; D v E [2021] MYFC 12. Kelsen (supra) at 12.\n\
        Republic v Ochieng [2019] eKLR; O v P [2021] KESC 4 (KLR); Q v R (2020) 12 NWLR (Pt. 1710) 1.\n\\
        People v Santos, G.R. No. 234567; A v B, 456 SCRA 12 (Rollo at 14).\n\
        Case of X, ECLI:CE:ECHR:2018:0515JUD001234567. Smith, cited above, § 4.\n\
        Carib v State (2020) 95 WIR 10; J v K [2021] CCJ 3 (AJ); S v T [2022] SGHC(I) 5.\n\
        Rule 803(6) of the Federal Rules of Evidence. Indiana Code section 31-33-6-1.\n\
        ISSN 2164-7984; 2014 ISSN 2164.\n\
        Brown v. Board, 347 U.S. 483 (1954). Later, 347 U.S. 483, 490.\n\
        Main v. Opponent, 455 U.S. 1 (1982), cert. denied, 471 U.S. 1137, 105 S.Ct. 3489 (1985). Id. at 10.";
    let cites = extract(
        text,
        &Options {
            resolve: true,
            detection_tier: legal_citations::Tier::Moderate,
            ..Options::default()
        },
    );
    let has = |needle: &str| cites.iter().any(|c| c.span.text == needle);

    // Non-regression on Canadian SCC / SCR
    assert!(cites.iter().any(|c| c.span.text == "2019 SCC 65" && c.jurisdiction.as_deref() == Some("ca")));
    assert!(cites.iter().any(|c| c.span.text == "[1986] 1 SCR 103" && c.jurisdiction.as_deref() == Some("ca")));

    // Tier 1 & Tier 2 extraction
    for expected in [
        "(1973) 4 SCC 225",
        "2023:DHC:4512",
        "2020 SCC OnLine Del 123",
        "MANU/SC/0456/2021",
        "Bharatiya Nyaya Sanhita 2023",
        "Constitution of India",
        "[2020] HKLRD 12",
        "[2021] HKCA 55",
        "[2022] HKC 10",
        "[2019] 4 MLJ 1",
        "[2020] 2 CLJ 34",
        "[2021] MYFC 12",
        "[2019] eKLR",
        "[2021] KESC 4",
        "(2020) 12 NWLR (Pt. 1710) 1",
        "G.R. No. 234567",
        "456 SCRA 12",
        "ECLI:CE:ECHR:2018:0515JUD001234567",
        "(2020) 95 WIR 10",
        "[2021] CCJ 3",
        "[2022] SGHC(I) 5",
        "Rule 803(6) of the Federal Rules of Evidence",
        "Indiana Code section 31-33-6-1",
    ] {
        assert!(has(expected), "missing expected citation `{expected}` in {cites:#?}");
    }
    assert!(!cites.iter().any(|c| c.span.text.contains("ISSN")));

    let short_347 = cites
        .iter()
        .find(|c| c.span.text == "347 U.S. 483" && c.form == Form::Short)
        .expect("repeat 347 U.S. 483, 490 demoted to Short");
    let full_347 = cites
        .iter()
        .find(|c| c.span.text == "347 U.S. 483" && c.form == Form::Full)
        .expect("full 347 U.S. 483");
    assert_eq!(short_347.antecedent, Some(full_347.index));

    let main_case = cites.iter().find(|c| c.span.text == "455 U.S. 1").expect("main case");
    let id_after_cert = cites.iter().find(|c| c.span.text == "Id." && c.form == Form::Ibid).expect("Id.");
    assert_eq!(id_after_cert.antecedent, Some(main_case.index));

    // UTF-8 multi-byte trailing punctuation before ambiguous US short form never panics.
    let utf8_ambig = "Alpha v. Beta, 100 F.3d 10 (1996). Gamma v. Delta, 100 F.3d 20 (1997). \
        Plaintiff’s argument in 100 F.3d at 15.";
    let _ = extract(utf8_ambig, &Options { resolve: true, ..Options::default() });

    // Bare `No. N of YYYY` and prose `as cited above` are suppressed while real path URLs,
    // `Act No. N of YYYY`, and `Smith, cited above` survive.
    let fp_guards = "Body text. Act No. 1 of 2020. No. 77 of 2012. \
        As cited above, see Smith, cited above, § 4.\n\
        https://www.legislation.gov.uk/ukpga/1998/42.";
    let guarded = extract(
        fp_guards,
        &Options {
            detection_tier: legal_citations::Tier::Moderate,
            ..Options::default()
        },
    );
    assert!(guarded.iter().any(|c| c.span.text == "Act No. 1 of 2020"));
    assert!(!guarded.iter().any(|c| c.span.text == "No. 77 of 2012"));
    assert!(guarded.iter().any(|c| c.span.text == "https://www.legislation.gov.uk/ukpga/1998/42"));
    assert_eq!(guarded.iter().filter(|c| c.span.text == "cited above").count(), 1);

    let grammar_additions = "Companies Act, Cap 13.01; Ord. 53 r. 3; Order 53, rule 6(5); 1995 L\u{a0}281, p.\u{a0}31.";
    let added = extract(grammar_additions, &Options::default());
    for expected in ["Cap 13.01", "Ord. 53 r. 3", "Order 53, rule 6(5)", "1995 L\u{a0}281, p.\u{a0}31"] {
        assert!(
            added.iter().any(|c| c.span.text == expected),
            "missing expected grammar addition `{expected}` in {added:#?}"
        );
    }

    let phase2_additions = concat!(
        "See [1999-2000] 2 C.N.L.R. 14; ICSID Case No. ARB/05/10; ICSID Case No. ARB(AF)/12/5; ",
        "AUC Rule 007; AER Directive 060; TIAS No. 96-112; O.C. 1234/2020; ",
        "Alta Reg 17, 2023; S.P.Q. 1869, c. 38; 21 V, c. 5; Order F2020-34; ",
        "https:\u{200b}//example.org/doc; John Smith, Example Book (Toronto, Irwin Law, 2020). ",
        "Not a book: Smith, 2020, at 5."
    );
    let p2 = extract(
        phase2_additions,
        &Options {
            detection_tier: legal_citations::Tier::Moderate,
            ..Options::default()
        },
    );
    for expected in [
        "[1999-2000] 2 C.N.L.R. 14",
        "ICSID Case No. ARB/05/10",
        "ICSID Case No. ARB(AF)/12/5",
        "TIAS No. 96-112",
        "O.C. 1234/2020",
        "Alta Reg 17, 2023",
        "S.P.Q. 1869, c. 38",
        "Order F2020-34",
        "https:\u{200b}//example.org/doc",
        "(Toronto, Irwin Law, 2020)",
    ] {
        assert!(
            p2.iter().any(|c| c.span.text == expected),
            "missing expected Phase 2 extraction `{expected}` in {p2:#?}"
        );
    }
    let clean_url = p2
        .iter()
        .find(|c| c.span.text == "https:\u{200b}//example.org/doc")
        .expect("url citation");
    assert_eq!(clean_url.fields.url.as_deref(), Some("https://example.org/doc"));
    assert!(!p2.iter().any(|c| c.authority == Authority::Book && c.span.text == "2020"));
}

#[test]
fn longhand_pinpoints() {
    let statute = "Criminal Code, RSC 1985, c C-46, section 5; \
        Criminal Code, RSC 1985, c C-46, sections 5 and 6; \
        Criminal Code, RSC 1985, c C-46, sections 5, 6, and 7; \
        Criminal Code, RSC 1985, c C-46, subsection 3; \
        Criminal Code, RSC 1985, c C-46, subsections 3 and 4.";
    let stat_cites = cite(statute);
    assert_eq!(pins(&stat_cites[0]), [pin(PinpointKind::Section, "5")]);
    assert_eq!(pins(&stat_cites[1]), [pin(PinpointKind::Section, "5"), pin(PinpointKind::Section, "6")]);
    assert_eq!(pins(&stat_cites[2]), [pin(PinpointKind::Section, "5"), pin(PinpointKind::Section, "6"), pin(PinpointKind::Section, "7")]);
    assert_eq!(pins(&stat_cites[3]), [pin(PinpointKind::Subsection, "3")]);
    assert_eq!(pins(&stat_cites[4]), [pin(PinpointKind::Subsection, "3"), pin(PinpointKind::Subsection, "4")]);

    let pages = "R v Oakes, [1986] 1 SCR 103, page 5; \
        R v Oakes, [1986] 1 SCR 103, pages 5 and 6; \
        R v Oakes, [1986] 1 SCR 103 at page 5; \
        R v Oakes, [1986] 1 SCR 103 at pages 5 & 6.";
    let page_cites = cite(pages);
    assert_eq!(pins(&page_cites[0]), [pin(PinpointKind::Page, "5")]);
    assert_eq!(pins(&page_cites[1]), [pin(PinpointKind::Page, "5"), pin(PinpointKind::Page, "6")]);
    assert_eq!(pins(&page_cites[2]), [pin(PinpointKind::Page, "5")]);
    assert_eq!(pins(&page_cites[3]), [pin(PinpointKind::Page, "5"), pin(PinpointKind::Page, "6")]);

    let paras = "R v Vavilov, 2019 SCC 65, paragraph 5; \
        R v Vavilov, 2019 SCC 65, paragraphs 5 & 6; \
        R v Vavilov, 2019 SCC 65 at paragraph 5; \
        Ibid, paragraphs 5 & 6.";
    let para_cites = cite(paras);
    assert_eq!(pins(&para_cites[0]), [pin(PinpointKind::Paragraph, "5")]);
    assert_eq!(pins(&para_cites[1]), [pin(PinpointKind::Paragraph, "5"), pin(PinpointKind::Paragraph, "6")]);
    assert_eq!(pins(&para_cites[2]), [pin(PinpointKind::Paragraph, "5")]);
    assert_eq!(pins(&para_cites[3]), [pin(PinpointKind::Paragraph, "5"), pin(PinpointKind::Paragraph, "6")]);
}

#[test]
fn secondary_sources_proper_and_relaxed_tiers() {
    let moore = "Stephanie Moore, “Fentanyl Sentencing in an Opioid Crisis—When the Client is Also a Victim” (2018) 30th Annual Crim L Conference 12E;";
    let moore_cite = one(moore);
    assert!(!moore_cite.relaxed);
    assert_eq!(moore_cite.authority, Authority::Journal);
    assert_eq!(moore_cite.span.text, "(2018) 30th Annual Crim L Conference 12E");
    assert_eq!(moore_cite.fields.year.as_deref(), Some("2018"));
    assert_eq!(moore_cite.fields.volume.as_deref(), Some("30th"));
    assert_eq!(moore_cite.fields.reporter.as_deref(), Some("Annual Crim L Conference"));
    assert_eq!(moore_cite.fields.page.as_deref(), Some("12E"));
    assert_eq!(
        moore_cite.style.as_ref().map(|s| s.text.as_str()),
        Some("Stephanie Moore, “Fentanyl Sentencing in an Opioid Crisis—When the Client is Also a Victim”")
    );

    let comment = "Sarah Runyon & Caitlin Shane, “A Missed Opportunity: How the British Columbia Court of Appeal Could Have Helped Reform Sentencing in the Opioid Crisis”, Case Comment on R v Ellis (2024) 61:3 Alta Law Rev 721 at 721.";
    let comment_cite = one(comment);
    assert!(!comment_cite.relaxed);
    assert_eq!(comment_cite.authority, Authority::Journal);
    assert_eq!(comment_cite.span.text, "(2024) 61:3 Alta Law Rev 721");
    assert_eq!(
        comment_cite.style.as_ref().map(|s| s.text.as_str()),
        Some("Sarah Runyon & Caitlin Shane, “A Missed Opportunity: How the British Columbia Court of Appeal Could Have Helped Reform Sentencing in the Opioid Crisis”, Case Comment on R v Ellis")
    );
    assert_eq!(pins(&comment_cite), [pin(PinpointKind::Page, "721")]);

    // Proper cross-jurisdictional / McGill forms run with strict default options (`relaxed == false`).
    for (sample, expected_authority, expected_span) in [
        (
            "Jane Doe, “NAFTA” (1994) 20 Canadian-United States Law Journal 45.",
            Authority::Journal,
            "(1994) 20 Canadian-United States Law Journal 45",
        ),
        (
            "Fred Moten & Stefano Harney, “The University” (2004) 84–85:3–4 Social Text 121.",
            Authority::Journal,
            "(2004) 84–85:3–4 Social Text 121",
        ),
        (
            "Alice Smith, “Global Health” (2021) 6:1 BMJ Global Health trgh.2021.0079.",
            Authority::Journal,
            "(2021) 6:1 BMJ Global Health trgh.2021.0079",
        ),
        (
            "Bob Jones, “CMAJ Note” (2020) 192 CMAJ e20153223.",
            Authority::Journal,
            "(2020) 192 CMAJ e20153223",
        ),
        (
            "E Coleman et al, “Standards of Care” (2022) 23:S1 Int J Transgender Health S1–S259 at S68.",
            Authority::Journal,
            "(2022) 23:S1 Int J Transgender Health S1",
        ),
        (
            "Tanvi N Shah et al, “A Qualitative Exploration” (2022) J Adolesc Res 074355842211231.",
            Authority::Journal,
            "(2022) J Adolesc Res 074355842211231",
        ),
        (
            "Courtney Hughes et al, “Grizzly bear conservation”, Cancer Biol Med. 2020; 2:e176.",
            Authority::Journal,
            "Cancer Biol Med. 2020; 2:e176",
        ),
        (
            "Alisdair Cochrane “Life” in Tatjana Višak & Robert Garner eds The Ethics of Killing Animals (New York, 2015; online edn.) at 208.",
            Authority::BookChapter,
            "(New York, 2015; online edn.)",
        ),
        (
            "Colton Fehr, Rethinking Homicide: The Constitutional Case for Reform (Montreal-Kingston: McGill-Queen’s University Press, forthcoming) at Chapter 7.",
            Authority::Book,
            "(Montreal-Kingston: McGill-Queen’s University Press, forthcoming)",
        ),
        (
            "UBC Centre for Housing Research, Housing Brief (Vancouver, BC: University of British Columbia Centre for Housing Research and Urban Policy Studies, 2021; online edn.).",
            Authority::Book,
            "(Vancouver, BC: University of British Columbia Centre for Housing Research and Urban Policy Studies, 2021; online edn.)",
        ),
        (
            "Carol Lee, “Fiscal Federalism” (2022) NBER Working Paper 30123 at 4.",
            Authority::Journal,
            "(2022) NBER Working Paper 30123",
        ),
        (
            "Law Commission of Canada, “Access to Justice” (12 March 2023), online: Law Commission of Canada.",
            Authority::Webpage,
            "online: Law Commission of Canada",
        ),
    ] {
        let found = extract(
            sample,
            &Options {
                detection_tier: legal_citations::Tier::Moderate,
                ..Options::default()
            },
        ).pop().unwrap();
        assert!(!found.relaxed, "{sample}");
        assert_eq!(found.authority, expected_authority, "{sample}");
        assert_eq!(found.span.text, expected_span, "{sample}");
    }

    // Relaxed forms stay off by default (strict Eyecite parity) and activate under `Options { relaxed: true }`.
    let relaxed_opts = Options { relaxed: true, ..Options::default() };
    for (sample, expected_authority, expected_span) in [
        (
            "Alex Roe, “Epidemiology” (2020) 67(5) Zoonoses and Public Health, at 554-565.",
            Authority::Journal,
            "(2020) 67(5) Zoonoses and Public Health",
        ),
        (
            "Hortense J. Spillers, “Mama’s Baby” (1987) 17:2 diacritics 65.",
            Authority::Journal,
            "(1987) 17:2 diacritics 65",
        ),
        (
            "Jeremy Waldron, “The Core of the Case against Judicial Review” (2006) 115:6 Yale law journal 1346 at 1357.",
            Authority::Journal,
            "(2006) 115:6 Yale law journal 1346",
        ),
        (
            "Greta R Bauer et al, “Suicidality among trans people” (2013) 59:1 Service social 35–62.",
            Authority::Journal,
            "(2013) 59:1 Service social 35",
        ),
        (
            "Jane Roe, “Draft Paper” (2021) at 14.",
            Authority::Journal,
            "(2021)",
        ),
        (
            "Joseph Raz, “The Authority of Law” (1979) at XXX.",
            Authority::Journal,
            "(1979)",
        ),
        (
            "John Borrows, Canada’s Indigenous Constitution, University of Toronto Press (2010), at 60.",
            Authority::Book,
            "University of Toronto Press (2010)",
        ),
    ] {
        assert!(cite(sample).is_empty(), "strict default matched relaxed sample `{sample}`");
        let found = extract(sample, &relaxed_opts);
        assert_eq!(found.len(), 1, "relaxed sample `{sample}`: {found:#?}");
        assert!(found[0].relaxed, "{sample}");
        assert_eq!(found[0].authority, expected_authority, "{sample}");
        assert_eq!(found[0].span.text, expected_span, "{sample}");
    }

    // Works with a trailing `online: <URL>` emit only the URL citation (no duplicate relaxed year hit).
    let online_doc = extract(
        "Rathbones, \"Voting Policy 2024\" (2024) at 39, online (pdf): <example.org/doc.pdf>.",
        &Options {
            detection_tier: legal_citations::Tier::Moderate,
            ..relaxed_opts.clone()
        },
    );
    assert_eq!(online_doc.len(), 1, "unexpected duplicate on online work: {online_doc:#?}");
    assert!(!online_doc[0].relaxed);
    assert_eq!(online_doc[0].authority, Authority::Webpage);

    for prose in [
        "Lipsky, 1980; see (Lipsky, 1980) for details.",
        "This happened from 1957 to 1967 in Canada.",
        "He expects his JD 2026 degree soon.",
        "The meeting took place in 2018 on the 4th floor.",
        "ordinary prose (2020) 67 cases at 5.",
    ] {
        let found = extract(prose, &relaxed_opts);
        assert!(found.is_empty(), "unexpected citation in prose `{prose}`: {found:#?}");
    }
}

#[test]
fn international_eu_carib_and_south_african_formal_citations() {
    let text = concat!(
        "See Case T-411/07R; Case COMP/M.6663; C-270/16, EU:C:2017:788. ",
        "Published at OJ 2000 L 303, p. 16 and OJ L202/1 (2024). ",
        "United Nations Treaty Series, Vol. 2515, p. 3. ",
        "See R.S.C., 1985 (3rd Supp.), c. 30. ",
        "See (2018) LPELR-49233 (CA); [2024] LPELR-62589(SC). ",
        "Compare Judgment No. 2011-UNAT-164 and Judgment No. UNDT/2019/187. ",
        "In ITLOS Reports 2013, p. 4 and I.C.J. Reports 1962, p. 328. ",
        "See ECHR (GC) 25579/05; ECHR 6339/05; I-ACtHR Judgment of 8 September 2005. ",
        "Compare [1941] 10 MLJ (F.M.S.R) 166; [1987] LRC (Const) 567; [1923] 39 T.L.R pg 294. ",
        "Published in Government Gazette 27388 and Notification No. S.O.425(E) and WP(C)/25/2020. ",
        "Also Joined Cases 2/69 and 3/69; case C-62/00; C-260/89. ",
        "In [1987] 1 NWLR (PT 52) 579; (2007) All FWLR (Pt. 368) 1016; 3 HKTC 29; 84 SATC 153; 58 LGRA 366. ",
        "See Application No. 11921/86; OJ C 96; HC/SUM 2488/2018; DCCJ 3602/2023; SC.5/2015; WAI 2959. ",
        "Under AIR 1977 Rajasthan 46; 2022 SCC Online SC 392; 1974 SCC (Cri) 727; PU(A) 325/2000; Cap E 14 LFN 2004; UNGA Res 57/187. ",
        "US codes & agency: 725 ILCS 5/115-10.1; NRS 698.360; AS 16.05.870; 11 AAC 02.060; Rev. Rul. 79-423; 44 FMSHRC Page 410; [1990] F.S.R. 181; 10 BPR 19. ",
        "WTO/ECHR/IN/PH: ECHR 2002-V; WT/DS1141/AB/R; 2009 (1) SCC 768; 2011 (3) PLJR 547; AIR 2006 Supreme Court 2432; B.P. No. 454; 4 VLD 25. ",
        "Compare Communication No. 60/91 and Communication Nos. 147/95 and 149/96. ",
        "Under Chap 82:01 and Proclamation 103 of 1994. ",
        "In (2000) (2) SA 314 (Tk) and 1985(4) SA 211 (SWA). ",
        "Journal of Legal Education 71, no 3 (2023): 387–400; Minnesota Law Review 109 (2023): 147–218. ",
        "Under s 682(1)(d) of the Fair Work Act 2009 (Cth)."
    );
    let found = extract(
        text,
        &Options {
            detection_tier: legal_citations::Tier::Moderate,
            ..Options::default()
        },
    );
    for expected in [
        "Case T-411/07R",
        "Case COMP/M.6663",
        "C-270/16, EU:C:2017:788",
        "OJ 2000 L 303, p. 16",
        "OJ L202/1 (2024)",
        "United Nations Treaty Series, Vol. 2515, p. 3",
        "R.S.C., 1985 (3rd Supp.), c. 30",
        "(2018) LPELR-49233 (CA)",
        "[2024] LPELR-62589(SC)",
        "Judgment No. 2011-UNAT-164",
        "Judgment No. UNDT/2019/187",
        "ITLOS Reports 2013, p. 4",
        "I.C.J. Reports 1962, p. 328",
        "ECHR (GC) 25579/05",
        "ECHR 6339/05",
        "I-ACtHR Judgment of 8 September 2005",
        "[1941] 10 MLJ (F.M.S.R) 166",
        "[1987] LRC (Const) 567",
        "[1923] 39 T.L.R pg 294",
        "Government Gazette 27388",
        "Notification No. S.O.425(E)",
        "WP(C)/25/2020",
        "Joined Cases 2/69 and 3/69",
        "case C-62/00",
        "C-260/89",
        "[1987] 1 NWLR (PT 52) 579",
        "(2007) All FWLR (Pt. 368) 1016",
        "3 HKTC 29",
        "84 SATC 153",
        "58 LGRA 366",
        "Application No. 11921/86",
        "OJ C 96",
        "HC/SUM 2488/2018",
        "DCCJ 3602/2023",
        "SC.5/2015",
        "WAI 2959",
        "AIR 1977 Rajasthan 46",
        "2022 SCC Online SC 392",
        "1974 SCC (Cri) 727",
        "PU(A) 325/2000",
        "Cap E 14 LFN 2004",
        "UNGA Res 57/187",
        "725 ILCS 5/115-10.1",
        "NRS 698.360",
        "AS 16.05.870",
        "11 AAC 02.060",
        "Rev. Rul. 79-423",
        "44 FMSHRC Page 410",
        "[1990] F.S.R. 181",
        "10 BPR 19",
        "ECHR 2002-V",
        "WT/DS1141/AB/R",
        "2009 (1) SCC 768",
        "2011 (3) PLJR 547",
        "AIR 2006 Supreme Court 2432",
        "B.P. No. 454",
        "4 VLD 25",
        "Communication No. 60/91",
        "Communication Nos. 147/95 and 149/96",
        "Chap 82:01",
        "Proclamation 103 of 1994",
        "(2000) (2) SA 314",
        "1985(4) SA 211",
        "Journal of Legal Education 71, no 3 (2023): 387–400",
        "Minnesota Law Review 109 (2023): 147–218",
        "Fair Work Act 2009 (Cth)",
    ] {
        assert!(
            found.iter().any(|c| c.span.text == expected),
            "missing `{expected}` in {found:#?}"
        );
    }
    assert!(
        !found.iter().any(|c| c.span.text.starts_with("of the Fair Work Act")),
        "statute span swallowed leading prepositions: {found:#?}"
    );
}

#[test]
fn international_keys_preserve_court_division_part_and_numbering_periods() {
    let scoped = |jur: &str, text: &str| {
        let mut opts = Options {
            resolve: true,
            jurisdiction_priority: vec![jur.to_owned()],
            ..Options::default()
        };
        opts.jurisdictions = Some([jur.to_owned()].into_iter().collect());
        let req = legal_citations::api::ExtractRequest {
            text: text.to_owned(),
            options: opts,
            ..Default::default()
        };
        legal_citations::api::extract(&req).unwrap()
    };

    // 1. CCJ AJ vs OJ must not collide; bare CCJ without division has no key.
    let ccj = scoped(
        "carib",
        "L.O.P. Investments Ltd v Demerara Bank [2009] CCJ 4 (AJ).\n\n\
         Trinidad Cement Ltd v The Caribbean Community [2009] CCJ 4 (OJ).",
    );
    assert_eq!(ccj.citations.len(), 2);
    assert_eq!(ccj.citations[0].key.as_deref(), Some("4:neutral:2009:ccj-aj:4"));
    assert_eq!(ccj.citations[1].key.as_deref(), Some("4:neutral:2009:ccj-oj:4"));
    assert_eq!(ccj.authorities, vec![vec![0], vec![1]]);
    let bare_ccj = scoped("carib", "Some Case [2009] CCJ 4.");
    assert_eq!(bare_ccj.citations.len(), 1);
    assert_eq!(bare_ccj.citations[0].key, None);

    // 2. AIR keeps court; dotted and undotted Ker agree; SC differs.
    let air = scoped(
        "in",
        "National Thermal Power v Raghul AIR 2005 Ker. 115.\n\n\
         Other v Party AIR 2005 Ker 115.\n\n\
         E.T. Sunup v C.A.N.S.S. AIR 2005 SC 115.",
    );
    assert_eq!(air.citations.len(), 3);
    assert_eq!(air.citations[0].key.as_deref(), Some("4:reporter:air-in:air:2005:ker:115"));
    assert_eq!(air.citations[0].key, air.citations[1].key);
    assert_eq!(air.citations[2].key.as_deref(), Some("4:reporter:air-in:air:2005:sc:115"));
    assert_eq!(air.authorities, vec![vec![0, 1], vec![2]]);

    // 3. IR uses annual volume and does not alias [2003] 1 IR 1 to [2017] IESC 9.
    let ir = scoped("ie", "A.O. and D.L. [2003] 1 IR 1.");
    assert_eq!(ir.citations.len(), 1);
    assert_eq!(ir.citations[0].key.as_deref(), Some("4:reporter:mcgill-ir:ir:2003:1:1"));

    // 4. HKCFAR is continuous; HKLRD is annual.
    let hk = scoped("hk", "(2004) 7 HKCFAR 1 and 7 HKCFAR 1 and [1999] 1 HKLRD 304.");
    assert_eq!(hk.citations.len(), 3);
    assert_eq!(hk.citations[0].key.as_deref(), Some("4:reporter:hkcfar-hk:hkcfar:7:1"));
    assert_eq!(hk.citations[0].key, hk.citations[1].key);
    assert_eq!(hk.citations[2].key.as_deref(), Some("4:reporter:hklrd-hk:hklrd:1999:1:304"));

    // 5. NZLR uses pre-1916 continuous volumes and 1916+ annual volumes; bare volume is ambiguous.
    let nz = scoped("nz", "(1902) 22 NZLR 97 (SC) and [1993] 2 NZLR 53 and 22 NZLR 97.");
    assert_eq!(nz.citations.len(), 3);
    assert_eq!(nz.citations[0].key.as_deref(), Some("4:reporter:nzlr:nzlr:22:97"));
    assert_eq!(nz.citations[1].key.as_deref(), Some("4:reporter:nzlr:nzlr:1993:2:53"));
    assert_eq!(nz.citations[2].key, None);

    // 6. NWLR distinguishes part numbers and does not merge Pt. 3 with Pt. 4.
    let ng = scoped("ng", "(1985) 1 NWLR (Pt. 3) 470 and (1985) 1 NWLR (Pt. 4) 470.");
    assert_eq!(ng.citations.len(), 2);
    assert_eq!(ng.citations[0].key.as_deref(), Some("4:reporter:nwlr-ng:nwlr:pt-3:470"));
    assert_eq!(ng.citations[1].key.as_deref(), Some("4:reporter:nwlr-ng:nwlr:pt-4:470"));
    assert_eq!(ng.authorities, vec![vec![0], vec![1]]);

    // 7. ECLI judgment and AG opinion under the same docket keep distinct keys and groups.
    let ecli = scoped("int", "Lounes, C-165/16, EU:C:2017:862 and Lounes, C-165/16, EU:C:2017:407.");
    assert_eq!(ecli.citations.len(), 2);
    assert_eq!(ecli.citations[0].key.as_deref(), Some("4:database:ecli:2017:eu-c-2017-862"));
    assert_eq!(ecli.citations[1].key.as_deref(), Some("4:database:ecli:2017:eu-c-2017-407"));
    assert_eq!(ecli.authorities, vec![vec![0], vec![1]]);
}

#[test]
fn generalized_currency_ph_statute_title_section_colon_and_style_fixes() {
    let scoped = |jur: &str, text: &str| {
        let mut opts = Options::default();
        opts.jurisdiction_priority = vec![jur.to_owned()];
        let req = legal_citations::api::ExtractRequest {
            text: text.to_owned(),
            options: opts,
            ..Default::default()
        };
        legal_citations::api::extract(&req).unwrap()
    };

    // 1. Spaced South African Rand currency and bare lowercase `r3` are rejected.
    let za = scoped("za", "penalties of R 97 988 700.18 and R 9 798 870.00; r3 applies.");
    assert!(za.citations.is_empty(), "unexpected citations: {:?}", za.citations);

    // 2. Indian Civil Appeals `C.A. No.12640 of 2025` do not fire `ph_statute_grammar`,
    //    while real Philippine Commonwealth Acts `C.A. No. 141` still match.
    let in_ca = scoped("in", "respondent No.1 in C.A. No.12640 of 2025 and C.A. No. 123 of 2024.");
    assert!(
        in_ca.citations.iter().all(|c| !c.reasons.iter().any(|r| r == "ph_statute_grammar")),
        "unexpected ph_statute_grammar: {:?}",
        in_ca.citations
    );
    let ph_ca = scoped("ph", "Under C.A. No. 141, public lands are classified.");
    assert_eq!(ph_ca.citations.len(), 1);
    assert!(ph_ca.citations[0].reasons.iter().any(|r| r == "ph_statute_grammar"));

    // 3. Full statute titles keep `against` and multi-clause series commas.
    let ie = scoped("ie", "See Offences against the State Act 1939 and Offences against the State (Amendment) Act, 1972.");
    let titles: Vec<_> = ie.citations.iter().map(|c| c.span.text.as_str()).collect();
    assert!(titles.contains(&"Offences against the State Act 1939"), "{titles:?}");
    let nz = scoped("nz", "Under the Injury Prevention, Rehabilitation and Compensation Act 2001, s. 149.");
    assert_eq!(nz.citations[0].span.text, "Injury Prevention, Rehabilitation and Compensation Act 2001");

    // 4. Hyphenated section suffix stays attached (`164-A`).
    let sec = scoped("in", "recorded under Section 164-A of the Code of Criminal Procedure.");
    assert_eq!(sec.citations.len(), 1);
    assert_eq!(sec.citations[0].fields.pin_cite.as_ref().unwrap().text, "Section 164-A");

    // 5a. Colon-separated Indian parallel citations group under `parallel_group`.
    let colon = scoped("in", "I.G. v. Prahalad Mani Tripathi, 2007 INSC 496 : (2007) 6 SCC 162.");
    assert_eq!(colon.citations.len(), 2);
    assert_eq!(colon.citations[0].parallel_group, Some(0));
    assert_eq!(colon.citations[1].parallel_group, Some(0));

    // 5b. Trailing page number before newline is stripped from the next case style.
    let nl = scoped("au", "at 378\n                       Nocton v Ashburton [1914] AC 932.");
    assert_eq!(nl.citations.len(), 1);
    assert_eq!(nl.citations[0].style.as_ref().unwrap().text, "Nocton v Ashburton");

    // 6. SCC (L&S) keeps a distinct key from SCC and groups cleanly in colon parallels.
    let scc_ls = scoped("in", "State v. Party, (2020) 7 SCC 617 : (2020) 2 SCC (L&S) 861.");
    assert_eq!(scc_ls.citations.len(), 2);
    assert_eq!(scc_ls.citations[0].key.as_deref(), Some("4:reporter:scc-in:scc:2020:7:617"));
    assert_eq!(scc_ls.citations[1].key.as_deref(), Some("4:reporter:scc-ls-in:sccls:2020:2:861"));
    assert_eq!(scc_ls.authorities, vec![vec![0, 1]]);

    // 7. Malaysian semicolon parallels with trailing unparenthesized court markers group whole.
    let my_ca = scoped("my", "Ramachandran & Ors v. PP [2004] 4 CLJ 551 CA; [2004] 4 MLJ 489; [2004] 2 MLRA 180; [2004] 6 AMR 189.");
    assert_eq!(my_ca.citations.len(), 4);
    assert_eq!(my_ca.authorities, vec![vec![0, 1, 2, 3]]);
}

#[test]
fn authority_table_parenthesized_short_forms_and_explicit_act_priority() {
    let extract_with = |jur: &str, text: &str, tier: legal_citations::Tier| {
        let opts = Options {
            detection_tier: tier,
            resolution_tier: tier,
            jurisdiction_priority: vec![jur.to_owned()],
            ..Options::default()
        };
        let req = legal_citations::api::ExtractRequest {
            text: text.to_owned(),
            options: opts,
            ..Default::default()
        };
        legal_citations::api::extract(&req).unwrap()
    };

    // 1. Parenthesized unquoted case short form.
    let za = extract_with(
        "za",
        "United Manganese of Kalahari (Pty) Ltd v Commissioner for SARS, 2025 (5) BCLR 530 (CC) (United Manganese). In United Manganese at para 12, the Court held.",
        legal_citations::Tier::Moderate,
    );
    assert_eq!(za.citations.len(), 2, "{:#?}", za.citations);
    assert_eq!(za.citations[0].explicit_short_name.as_deref(), Some("United Manganese"));
    assert!(za.citations[0].fields.explicit_short_span.is_some());
    assert_eq!(za.citations[1].antecedent, Some(za.citations[0].index));

    // 2. Parenthesized French statute short form.
    let qc = extract_with(
        "ca",
        "Loi sur l'accès aux documents des organismes publics, RLRQ, c. A-2.1 (la Loi sur l'accès). Selon l'article 28 de la Loi sur l'accès, la Commission tranche.",
        legal_citations::Tier::Moderate,
    );
    assert_eq!(qc.citations.len(), 2, "{:#?}", qc.citations);
    assert_eq!(qc.citations[0].explicit_short_name.as_deref(), Some("la Loi sur l'accès"));
    assert!(qc.citations[0].fields.explicit_short_span.is_some());
    assert_eq!(qc.citations[1].antecedent, Some(qc.citations[0].index));

    // 3. Explicit ("the Act") definition takes priority over an intervening statute.
    let act = extract_with(
        "au",
        "Under the Migration Act 1958 (\"the Act\"), s. 5 applies. See also the Evidence Act 1995. Under s. 49 of the Act, the Minister decides.",
        legal_citations::Tier::Moderate,
    );
    assert_eq!(act.citations.len(), 3, "{:#?}", act.citations);
    assert_eq!(act.citations[2].antecedent, Some(act.citations[0].index));
}

#[test]
fn ascending_legislative_pins_pre_of_modifiers_and_re_ex_parte_styles() {
    let text = concat!(
        "See Section 1, Article XI of the 1987 Constitution; ",
        "Section 2, Rule 110 of the Rules of Court; ",
        "paragraph 8, Section 13, Article XI of the 1987 Constitution. ",
        "Racial Discrimination Act 1975 (Cth) ('RDA'). Under s 8 of the Commonwealth RDA and section 5 of The Arbitration Act 1996. ",
        "See Re Bolton; Ex parte Beane (1987) 162 CLR 514 at 518. ",
        "See Smith v Jones, 2020 SCC 5 at para 5, section 10 of the Evidence Act 1995."
    );
    let cites = cite(text);
    let has_pin = |expected: &str| cites.iter().any(|c| c.fields.pin_cite.as_ref().is_some_and(|p| p.text == expected));
    assert!(has_pin("Section 1, Article XI"), "missing ascending Section+Article pin: {cites:#?}");
    assert!(has_pin("Section 2, Rule 110"), "missing ascending Section+Rule pin: {cites:#?}");
    assert!(has_pin("paragraph 8, Section 13, Article XI"), "missing ascending Para+Section+Article pin: {cites:#?}");
    assert!(cites.iter().any(|c| c.style.as_ref().is_some_and(|s| s.text == "RDA") && c.fields.pin_cite.as_ref().is_some_and(|p| p.text == "s 8")), "missing Commonwealth RDA pre-pin: {cites:#?}");
    assert!(cites.iter().any(|c| c.span.text == "Arbitration Act 1996" && c.fields.pin_cite.as_ref().is_some_and(|p| p.text == "section 5")), "missing capitalized The pre-pin: {cites:#?}");
    assert!(cites.iter().any(|c| c.style.as_ref().is_some_and(|s| s.text == "Re Bolton; Ex parte Beane")), "missing Re X; Ex parte Y compound style: {cites:#?}");
    // Case `at para 5` must never swallow following `, section 10 of the Evidence Act 1995`.
    let smith = cites.iter().find(|c| c.span.text == "2020 SCC 5").expect("Smith v Jones");
    assert_eq!(smith.fields.pin_cite.as_ref().map(|p| p.text.as_str()), Some("at para 5"));
}

#[test]
fn defined_term_leadins_statute_acronyms_and_modified_bare_act_resolution() {
    let text = concat!(
        "Under the Fair Work Act 2009 (Cth), relief is available. ",
        "Section 385 of the FWA governs unfair dismissal. ",
        "See also Arbitration and Conciliation Act, 1996 (Hereinafter referred to as \"the Act\"). ",
        "Section 34 of the said Act limits judicial intervention. ",
        "See Malenki v. State, 2020 SCC 12 (cited as \"Malenki\"). ",
        "In Malenki at para 4, the Court agreed."
    );
    let cites = cite(text);
    let fwa_full = cites.iter().find(|c| c.span.text.contains("Fair Work Act 2009")).expect("FWA full");
    let fwa_ref = cites.iter().find(|c| c.span.text == "Section 385 of the FWA").expect("FWA ref");
    assert_eq!(fwa_ref.antecedent, Some(fwa_full.index), "FWA acronym should resolve to Fair Work Act 2009: {cites:#?}");

    let arb_full = cites.iter().find(|c| c.span.text.contains("Arbitration and Conciliation Act")).expect("Arb full");
    assert_eq!(arb_full.explicit_short_name.as_deref(), Some("the Act"));
    let said_ref = cites.iter().find(|c| c.span.text == "Section 34 of the said Act").expect("said Act ref");
    assert_eq!(said_ref.antecedent, Some(arb_full.index), "said Act should resolve to explicitly defined Act: {cites:#?}");

    let malenki_full = cites.iter().find(|c| c.span.text == "2020 SCC 12").expect("Malenki full");
    assert_eq!(malenki_full.explicit_short_name.as_deref(), Some("Malenki"));
    let malenki_ref = cites.iter().find(|c| c.span.text.starts_with("Malenki")).expect("Malenki ref");
    assert_eq!(malenki_ref.antecedent, Some(malenki_full.index));
}

#[test]
fn subsequent_history_relations_and_single_party_and_equals_parallel_clustering() {
    let text = concat!(
        "See Smith v Jones, [2010] EWHC 123 (QB), upheld by the Court of Appeal ([2011] EWCA Civ 456). ",
        "See Brown v Board, 500 U.S. 100 (1991), writ of certiorari denied, 502 U.S. 200 (1992). ",
        "See Re Bolton; Ex parte Beane (1987) 162 CLR 514 and later Re Bolton; Ex parte Beane [1987] HCA 12. ",
        "See Kumar v State, AIR 2005 SC 123 = (2005) 3 SCC 456."
    );
    let cites = cite(text);
    let ewhc = cites.iter().find(|c| c.span.text.contains("EWHC")).expect("EWHC");
    let ewca = cites.iter().find(|c| c.span.text.contains("EWCA")).expect("EWCA");
    assert_eq!(ewhc.history.first().map(|h| (h.relation.as_str(), h.target)), Some(("affirmed", Some(ewca.index))), "{ewhc:#?}");

    let brown = cites.iter().find(|c| c.span.text == "500 U.S. 100").expect("500 U.S. 100");
    let cert = cites.iter().find(|c| c.span.text == "502 U.S. 200").expect("502 U.S. 200");
    assert_eq!(brown.history.first().map(|h| (h.relation.as_str(), h.target)), Some(("cert_denied", Some(cert.index))), "{brown:#?}");

    let clusters = legal_citations::resolve::authorities(&cites);
    let bolton_clr = cites.iter().find(|c| c.span.text.contains("CLR")).expect("CLR").index;
    let bolton_hca = cites.iter().find(|c| c.span.text.contains("HCA")).expect("HCA").index;
    assert!(clusters.iter().any(|cl| cl.contains(&bolton_clr) && cl.contains(&bolton_hca)), "single-party repeat should cluster: {clusters:#?}");

    let air = cites.iter().find(|c| c.span.text.contains("AIR")).expect("AIR");
    let scc = cites.iter().find(|c| c.span.text.contains("SCC")).expect("SCC");
    assert!(air.parallel_group.is_some() && air.parallel_group == scc.parallel_group, "`=` parallel should group: {air:#?} {scc:#?}");
}

#[test]
fn round39_parallel_clustering_and_dated_instruments() {
    let text = concat!(
        "See Coulls v Bagot's Executor and Trustee Co Ltd (1967) 119 CLR 460 at 479 per Barwick CJ, 499-503 per Windeyer J; [1967] HCA 3. ",
        "Also (1968) 118 CLR 271; [1968] HCA 34. ",
        "Compare The People (Attorney General) v. Bell [1969] I.R. 24 and The People (AG) v. Bell [1969] 1 I.R. 24. ",
        "Under the International Covenant on Civil and Political Rights 1966, Law No. 205 of 25 June 1993, Resolution 1989/32, and Code of Civil Procedure, 1908. ",
        "See also No 22-cv-1461 (PKC) (SDNY, 22 June 2023)."
    );
    let cites = cite(text);
    let coulls_clr = cites.iter().find(|c| c.span.text.contains("119 CLR 460")).expect("119 CLR 460");
    let coulls_hca = cites.iter().find(|c| c.span.text.contains("1967] HCA 3")).expect("HCA 3");
    assert!(coulls_clr.parallel_group.is_some() && coulls_clr.parallel_group == coulls_hca.parallel_group, "Coulls per-judge semicolon parallel should group");

    let unstyled_clr = cites.iter().find(|c| c.span.text.contains("118 CLR 271")).expect("118 CLR 271");
    let unstyled_hca = cites.iter().find(|c| c.span.text.contains("1968] HCA 34")).expect("HCA 34");
    assert!(unstyled_clr.parallel_group.is_some() && unstyled_clr.parallel_group == unstyled_hca.parallel_group, "unstyled CLR; HCA parallel should group");

    let clusters = legal_citations::resolve::authorities(&cites);
    let ir0 = cites.iter().find(|c| c.span.text == "[1969] I.R. 24").expect("[1969] I.R. 24").index;
    let ir1 = cites.iter().find(|c| c.span.text == "[1969] 1 I.R. 24").expect("[1969] 1 I.R. 24").index;
    assert!(clusters.iter().any(|cl| cl.contains(&ir0) && cl.contains(&ir1)), "omitted vol 1 I.R. should cluster: {clusters:#?}");

    assert!(cites.iter().any(|c| c.span.text.contains("International Covenant on Civil and Political Rights 1966")), "ICCPR 1966: {cites:#?}");
    assert!(cites.iter().any(|c| c.span.text.contains("Law No. 205 of 25 June 1993")), "Law No. 205: {cites:#?}");
    assert!(cites.iter().any(|c| c.span.text.contains("Resolution 1989/32")), "Resolution 1989/32: {cites:#?}");
    assert!(cites.iter().any(|c| c.span.text.contains("Code of Civil Procedure, 1908")), "CPC 1908: {cites:#?}");
    assert!(cites.iter().any(|c| c.span.text.contains("22-cv-1461")), "judge-initial federal docket: {cites:#?}");
}

#[test]
fn merge_anchors_dockets_compact_reporters_and_formal_legislation() {
    let text = concat!(
        "Mic Tanzania Ltd v. Albert P. Milanzi (Civil Appeal No. 16 of 2022) [2022] TZCA 3040. ",
        "Modibbo v. Usman & Ors (2019) LPELR-59096(SC) and Oladapo v. Kalejaye (2023) 14 NWLR (Pt. 1903) 153. ",
        "See [2016] 15 NWLR (part. 1535) 177; [2015]1 N.W.L.R. (Part 1441) Page 570; [1990] All NLR,341; ",
        "31BLD (AD) 1; VII ADC (2010) 835; PLD 1963 Dacca 669; (2000) 1WLR 257; 151A.2d 476; ",
        "Natal Joint Municipal Pension Fund v Endumeni Municipality2012 (4) SA 593 (SCA). ",
        "Also Suit No. NICN/ABJ/144/2018; HC Auckland, CIV 2010-404-006582; Case 52/09; BB 2002 CA 20 (CARILAW). ",
        "Legislation: Executive Order (E.O.) No. 55; Batas Pambansa Blg. 129; S.I. 691/2011; ",
        "Loi sur l'assurance maladie (chapitre A-29); Penal Code R.E 2002; Wet op Kwelsugtige Gedinge 3 van 1956; ",
        "Income Tax Amendment Act (No. 34 of 2005); Revised Statutes of Alberta 2000 Chapter A-20; ",
        "G. L. c. 93A; (2013/C 175/01); 27531 UNTS 1577; NZTS 1978, No 19; (1843) 6 & 7 Vict 82."
    );
    let cites = cite(text);
    for expected in [
        "Civil Appeal No. 16 of 2022",
        "[2022] TZCA 3040",
        "(2019) LPELR-59096(SC)",
        "(2023) 14 NWLR (Pt. 1903) 153",
        "[2016] 15 NWLR (part. 1535) 177",
        "[2015]1 N.W.L.R. (Part 1441) Page 570",
        "[1990] All NLR,341",
        "31BLD (AD) 1",
        "VII ADC (2010) 835",
        "PLD 1963 Dacca 669",
        "(2000) 1WLR 257",
        "151A.2d 476",
        "2012 (4) SA 593 (SCA)",
        "Suit No. NICN/ABJ/144/2018",
        "HC Auckland, CIV 2010-404-006582",
        "Case 52/09",
        "BB 2002 CA 20 (CARILAW)",
        "Executive Order (E.O.) No. 55",
        "Batas Pambansa Blg. 129",
        "S.I. 691/2011",
        "chapitre A-29",
        "R.E 2002",
        "3 van 1956",
        "No. 34 of 2005",
        "Revised Statutes of Alberta 2000 Chapter A-20",
        "G. L. c. 93A",
        "(2013/C 175/01)",
        "27531 UNTS 1577",
        "NZTS 1978, No 19",
        "6 & 7 Vict 82",
    ] {
        assert!(
            cites.iter().any(|c| c.span.text.contains(expected)),
            "missing `{expected}` in {cites:#?}"
        );
    }
    let unts = cites.iter().find(|c| c.span.text.contains("27531 UNTS 1577")).expect("UNTS");
    assert_eq!(unts.authority, Authority::Treaty);
}

#[test]
fn clustering_parallels_and_extended_common_law_grammars() {
    let text = concat!(
        "See Council of Civil Service Unions v. Minister for the Civil Service (1984) 3 All ER 935 : (1984) 3 WLR 1174. ",
        "Also R. v. Trinh, 2000 ABCA 231, [2000] A.J. No. 964 (QL). ",
        "In Case C-106/89, Marleasing SA v La Comercial Internacional de Alimentacion [1990] ECR I-4135, the CJEU held. ",
        "Compare Article 13 of the Federal Constitution with Article 13(1) of the Federal Constitution. ",
        "See Land Titles Act, Cap 157, 1985 ed and Land Titles Act, Cap 157, 1994 ed. ",
        "Reporters & dockets: 227 Waikato Maniapoto MB 148; (41 TTK 121); IRBRD, vol. 14, 448; ",
        "[2016] 2 PIR [26]; 161 LGERA 230; 53 TC 461; 88 A3d 635; 379 US 559 (1965); ",
        "[1996] (3) SA 850 (CC); 1963 PLD SC 486; AIR 1924 Lah. 1; (2002) FWLR part 110, page 1820; ",
        "I.C.J. Reports 2015; ECW/CCJ/JUD/37/19; VA06/2/045; HCMP1885/2000; L-27097, Jan. 17, 1975; ",
        "Legislation: GNR 920 in GG 37081; GG 38282; S.R.O. No. 74-Law/1997; C21 LFN 2004; ",
        "2005, c. 47; (Chapter 151); (Cap 571AH); S.B. 496; N.D.N.Y. Gen. Ord. 13; RA 7659; ",
        "United Nations, Treaty Series (UNTS), vol. 1074, p. 221; ICC-ASP/16/Res.5; [2008]ATS 2."
    );
    let cites = extract(text, &Options { resolve: true, ..Options::default() });
    let authorities = legal_citations::resolve::authorities(&cites);

    // 1. Parallel alias-chain & database-parallel grouping
    let all_er = cites.iter().find(|c| c.span.text.contains("3 All ER 935")).expect("All ER");
    let wlr = cites.iter().find(|c| c.span.text.contains("3 WLR 1174")).expect("WLR");
    assert!(
        authorities.iter().any(|cl| cl.contains(&all_er.index) && cl.contains(&wlr.index)),
        "All ER and WLR parallel should cluster: {authorities:?}"
    );
    let abca = cites.iter().find(|c| c.span.text == "2000 ABCA 231").expect("ABCA");
    let aj = cites.iter().find(|c| c.span.text.contains("A.J. No. 964")).expect("AJ");
    assert!(
        authorities.iter().any(|cl| cl.contains(&abca.index) && cl.contains(&aj.index)),
        "ABCA and A.J. parallel should cluster: abca={abca:#?} aj={aj:#?} authorities={authorities:?}"
    );
    let eu_case = cites.iter().find(|c| c.span.text == "Case C-106/89").expect("C-106/89");
    let ecr = cites.iter().find(|c| c.span.text.contains("ECR I-4135")).expect("ECR");
    assert!(
        authorities.iter().any(|cl| cl.contains(&eu_case.index) && cl.contains(&ecr.index)),
        "EU Case C-106/89 and ECR parallel should cluster: {authorities:?}"
    );

    // 2. Repeated pre_of_named_source & revised-edition Cap clustering
    let fc: Vec<_> = cites.iter().filter(|c| c.span.text.contains("Federal Constitution")).map(|c| c.index).collect();
    assert_eq!(fc.len(), 2);
    assert!(
        authorities.iter().any(|cl| cl.contains(&fc[0]) && cl.contains(&fc[1])),
        "Repeated Federal Constitution refs should cluster: {authorities:?}"
    );
    let caps: Vec<_> = cites.iter().filter(|c| c.span.text.contains("Cap 157")).collect();
    assert_eq!(caps.len(), 2);
    assert!(
        authorities.iter().any(|cl| cl.contains(&caps[0].index) && cl.contains(&caps[1].index)),
        "Same-title Cap 157 revised editions should cluster: c0={:#?} c1={:#?} authorities={authorities:?}",
        caps[0], caps[1]
    );

    // 3. Extended common-law case & legislation grammars
    for expected in [
        "227 Waikato Maniapoto MB 148",
        "(41 TTK 121)",
        "IRBRD, vol. 14, 448",
        "[2016] 2 PIR [26]",
        "161 LGERA 230",
        "53 TC 461",
        "88 A3d 635",
        "379 US 559",
        "[1996] (3) SA 850",
        "1963 PLD SC 486",
        "AIR 1924 Lah. 1",
        "(2002) FWLR part 110, page 1820",
        "I.C.J. Reports 2015",
        "ECW/CCJ/JUD/37/19",
        "VA06/2/045",
        "HCMP1885/2000",
        "L-27097, Jan. 17, 1975",
        "GNR 920 in GG 37081",
        "GG 38282",
        "S.R.O. No. 74-Law/1997",
        "C21 LFN 2004",
        "2005, c. 47",
        "(Chapter 151)",
        "Cap 571AH",
        "S.B. 496",
        "N.D.N.Y. Gen. Ord. 13",
        "RA 7659",
        "vol. 1074, p. 221",
        "ICC-ASP/16/Res.5",
        "[2008]ATS 2",
    ] {
        assert!(
            cites.iter().any(|c| c.span.text.contains(expected)),
            "missing `{expected}` in {cites:#?}"
        );
    }

    // 4. Parenthesized enactment designations after comma+year, QuickLaw case promotion,
    //    and statute prefilter / extended common-law dockets & reports.
    let extra = concat!(
        "See Bangladesh (Adaptation of Existing Laws) Order, 1972 (President's Order No. 48 of 1972); ",
        "Legal Practitioners Act, 1879 (Act No. 18 of 1879); ",
        "Anti-Money Laundering Act 2001 [Act 613]; Law Number 11 of 2008; ",
        "Magistrates' Courts Act , No 26 of 2015; Indian Penal Code (45 of 1860); ",
        "ILO Convention (No. 87); Gazette Notice No. 7270 of 20th July 2018; ",
        "Republic Act Number 876; A.O. No. 111, Series of 2012; Laws of Ogun State, 2006; ",
        "Police General Order 6-01; CM/Res(2022)2; Journal of Laws 1947, No. 64, item 373. ",
        "Romans v. Canada (M.C.I.), [2001] F.C.J. 740, 2001 F.C.T. 466. ",
        "CWJC No. 17165 of 2019; Special Leave Petition (C) No. 29749 of 2016; ",
        "AIR 2006 SUPREME COURT 1158; 2014 9 BLLR 923 (LC); [2021] SC (Bda) 43 Civ; ",
        "CCS 700/002/11; DAC-931214-2016; [2012] 29 NLLR (PT.84) @ P370; [2015] 16 NWLR PT 1486 @ 554; ",
        "ACERWC, Communication No 009/Com/001/2016; Order No. 306 (NBI/2015); ",
        "45 L ed 1088; 2011BCSC115; J.E. 94-794; (1998) WL 903495; C370/12; [1985]ECR1779; D120/02."
    );
    let extra_cites = legal_citations::extract(extra, &Options::default());
    let extra_auths = legal_citations::resolve::authorities(&extra_cites);
    let po_order = extra_cites.iter().find(|c| c.span.text.contains("President's Order No. 48 of 1972")).expect("P.O. 48/1972");
    let bd_order = extra_cites.iter().find(|c| c.span.text.contains("Bangladesh (Adaptation")).expect("Bangladesh Order 1972");
    assert!(
        extra_auths.iter().any(|cl| cl.contains(&po_order.index) && cl.contains(&bd_order.index)),
        "Bangladesh Order, 1972 and (President's Order No. 48 of 1972) should cluster: {extra_auths:?}"
    );
    let fcj = extra_cites.iter().find(|c| c.span.text.contains("F.C.J. 740")).expect("F.C.J. 740");
    let fct = extra_cites.iter().find(|c| c.span.text.contains("2001 F.C.T. 466")).expect("2001 F.C.T. 466");
    assert_eq!(fcj.authority, Authority::Case);
    assert!(
        extra_auths.iter().any(|cl| cl.contains(&fcj.index) && cl.contains(&fct.index)),
        "QuickLaw F.C.J. and F.C.T. parallels should cluster: {extra_auths:?}"
    );
    for expected in [
        "Act No. 18 of 1879",
        "[Act 613]",
        "Number 11 of 2008",
        "No 26 of 2015",
        "45 of 1860",
        "Convention (No. 87)",
        "7270 of 20th July 2018",
        "Republic Act Number 876",
        "A.O. No. 111, Series of 2012",
        "Laws of Ogun State, 2006",
        "Police General Order 6-01",
        "CM/Res(2022)2",
        "Journal of Laws 1947, No. 64, item 373",
        "CWJC No. 17165 of 2019",
        "Special Leave Petition (C) No. 29749 of 2016",
        "AIR 2006 SUPREME COURT 1158",
        "2014 9 BLLR 923",
        "[2021] SC (Bda) 43 Civ",
        "CCS 700/002/11",
        "DAC-931214-2016",
        "[2012] 29 NLLR (PT.84) @ P370",
        "[2015] 16 NWLR PT 1486 @ 554",
        "ACERWC, Communication No 009/Com/001/2016",
        "Order No. 306 (NBI/2015)",
        "45 L ed 1088",
        "2011BCSC115",
        "J.E. 94-794",
        "(1998) WL 903495",
        "C370/12",
        "[1985]ECR1779",
        "D120/02",
    ] {
        assert!(
            extra_cites.iter().any(|c| c.span.text.contains(expected) || c.full_span.text.contains(expected)),
            "missing `{expected}` in {extra_cites:#?}"
        );
    }

    // 5. Cross-blank-line C.A./S.C. footnote guard & comparative scoped US/EU/ECHR/PUU rules.
    let ng_fn = "22 All States Trust Bank Ltd .v. Chyke Intl Ltd [2003] FWLR (Pt.141) 1903 C.A.\n\n23 section 36, CAMA, 2004";
    let ng_cites = legal_citations::extract(ng_fn, &Options { jurisdictions: Some(vec!["ng".into()]), ..Default::default() });
    assert!(
        ng_cites.iter().any(|c| c.span.text.contains("[2003] FWLR (Pt.141) 1903")),
        "C.A. followed by blank line + footnote number must not kill NG citation: {ng_cites:#?}"
    );
    let ca_us = legal_citations::extract("See 88 A3d 635 (Del 2014); 590 U. S. (2020).", &Options { jurisdictions: Some(vec!["ca".into()]), ..Default::default() });
    for exp in ["88 A3d 635", "590 U. S. (2020)"] {
        assert!(ca_us.iter().any(|c| c.span.text.contains(exp)), "missing scoped US `{exp}` in {ca_us:#?}");
    }
    let misc = legal_citations::extract(
        "Marckx v Belgium, 6833/74, 13 June 1979; ECW/CCJ/APP/05/07; No. 62/PUU-XXII/2024; (cap. 7); land law (No. 3545 of 2006); The Times, 29 December 1997; T/2014/51; EDA0612; 7 APWH 216; SC/433/2015.",
        &Options::default(),
    );
    for exp in ["6833/74, 13 June 1979", "ECW/CCJ/APP/05/07", "No. 62/PUU-XXII/2024", "(cap. 7)", "law (No. 3545 of 2006)", "The Times, 29 December 1997", "T/2014/51", "EDA0612", "7 APWH 216", "SC/433/2015"] {
        assert!(misc.iter().any(|c| c.span.text.contains(exp) || c.full_span.text.contains(exp)), "missing `{exp}` in {misc:#?}");
    }
    for edge in ["R v X [1995] 1 WLR 234A-", "R v X [1995] 1 WLR 234 A-"] {
        assert!(!legal_citations::extract(edge, &Options::default()).is_empty());
    }

    // Round 2: book/report swallow guards, Unicode dashes, and multi-jurisdiction extensions.
    let no_book_swallow = legal_citations::extract(
        "(See: Constitutional Court Decision No. 27/PUU-VII/2009 on Law No. 3 of 2009); \
         (Suit No: FHC/L/CS/196/2020, Judgment Delivered 5 October 2023); \
         Agreement on TRIPS, 1869 UNTS 299, 33 ILM 1197 (15 April 1994).",
        &Options { jurisdictions: Some(vec!["ph".into()]), ..Default::default() },
    );
    assert!(
        !no_book_swallow.iter().any(|c| matches!(c.authority, Authority::Book | Authority::GovernmentDocument)),
        "citation/treaty parentheticals swallowed as book/report: {no_book_swallow:#?}"
    );
    assert!(no_book_swallow.iter().any(|c| c.span.text == "Decision No. 27/PUU-VII/2009"));
    assert!(no_book_swallow.iter().any(|c| c.span.text == "Law No. 3 of 2009"));
    assert!(no_book_swallow.iter().any(|c| c.span.text == "1869 UNTS 299"));

    let r2_multi = legal_citations::extract(
        "ECHR 2001\u{2011}IV; Sargsyan, ECHR 2015; [1970] 2 Lloyd\u{201f}s Reports 267; \
         Rubber Regulations (No 17 of 1934); (Chapter 143A of the 2002 Revised Edition); (ACT 344); SEC (2021) 71 final.",
        &Options::default(),
    );
    for exp in [
        "ECHR 2001\u{2011}IV",
        "ECHR 2015",
        "Lloyd\u{201f}s Reports 267",
        "Regulations (No 17 of 1934)",
        "Chapter 143A of the 2002 Revised Edition",
        "(ACT 344)",
        "SEC (2021) 71 final",
    ] {
        assert!(r2_multi.iter().any(|c| c.span.text.contains(exp)), "missing `{exp}` in {r2_multi:#?}");
    }

    for (jur, sample, expected) in [
        ("sg", "PP v Tan [1975\u{2013}1977] SLR 564.", "[1975\u{2013}1977] SLR 564"),
        ("za", "2016 JOL 35608 (SCA); 2006 27 ILJ1234 (LC).", "2016 JOL 35608 (SCA)"),
        ("carib", "[2013] (2) CILR 262; SCCivApp & CAIS No. 122 of 2018.", "[2013] (2) CILR 262"),
        ("in", "AIR 2007, SC 763; 1961 (3) SCR 440; 2007 (3) SCC(CRI) 266.", "1961 (3) SCR 440"),
        ("ph", "G.R. No.190582; A.M. NO. CA-05-18-P; REPUBLIC ACT NO. 6425.", "G.R. No.190582"),
        ("ph", "A.M. NO. CA-05-18-P; REPUBLIC ACT NO. 6425.", "A.M. NO. CA-05-18-P"),
        ("ph", "REPUBLIC ACT NO. 6425.", "REPUBLIC ACT NO. 6425"),
        ("bd", "10 SCOB [2018] HCD 12.", "10 SCOB [2018] HCD 12"),
        ("carib", "GDAHCVAP2012/0019; SLUHCVAP2017/0036.", "SLUHCVAP2017/0036"),
        ("ng", "See (Suit No: FHC/L/CS/196/2020, Judgment).", "Suit No: FHC/L/CS/196/2020"),
        ("ie", "Dismissal claim (Case number : UD775/2003).", "UD775/2003"),
        ("ca", "See AZ-50639485, 2010 EXP-1982, 2010 QCCAI 132.", "2010 EXP-1982"),
        ("ph", "See Surakarta Decision No. 99/Pdt.G/2025/PN Skt; Decision No. 64/PDT/2016/PT PAL.", "Decision No. 64/PDT/2016/PT PAL"),
    ] {
        let out = scoped_simple(jur, sample);
        assert!(
            out.iter().any(|c| c.span.text.contains(expected) || c.full_span.text.contains(expected)),
            "{jur}: missing `{expected}` in {out:#?}"
        );
    }

    // Round 2b: precision guards & international/civil-code additions.
    let icj = scoped_simple("int", "Aegean Continental Shelf, ICJ Report 1978, p. 7; Libya v Malta, ICJ 1985, 13; bare ICJ 1985 only.");
    assert!(icj.iter().any(|c| c.span.text == "ICJ Report 1978, p. 7"), "{icj:#?}");
    assert!(icj.iter().any(|c| c.span.text == "ICJ 1985, 13"), "{icj:#?}");
    assert!(!icj.iter().any(|c| c.span.text == "ICJ 1985"), "bare ICJ 1985 should not match: {icj:#?}");

    let ph_gr = scoped_simple("ph", "People v. Pimentel, G.R. No. L-47915, January 7, 1987.");
    let gr_cite = ph_gr.iter().find(|c| c.span.text.contains("L-47915")).expect("G.R. No. L-47915");
    assert!(gr_cite.span.text.starts_with("G.R."), "G.R. must stay in cite, not style: {gr_cite:#?}");

    let carib_digest = scoped_simple("carib", "[BVIHCMAP2013/0024]\nCase Name: A v B, SLUHCVAP2017/0036.");
    assert!(!carib_digest.iter().any(|c| c.span.text.contains("BVIHCMAP2013")), "{carib_digest:#?}");
    assert!(carib_digest.iter().any(|c| c.span.text == "SLUHCVAP2017/0036"), "{carib_digest:#?}");

    let extra_r2b = legal_citations::extract(
        "IHRDA v Kenya, Decision No 002/Com/002/2009; Turkish Code (Law no: 6325, 2012).",
        &Options::default(),
    );
    assert!(extra_r2b.iter().any(|c| c.span.text == "Decision No 002/Com/002/2009"), "{extra_r2b:#?}");
    assert!(extra_r2b.iter().any(|c| c.span.text == "Law no: 6325"), "{extra_r2b:#?}");

    // Round 3: Wave A reporters, dockets, wrapped US reporters, comma-before-page, and legislation forms.
    for (jur, sample, expected) in [
        ("us", "S.A.A. v. Geisler,\n127\nF.4th 1133, 1138 (8th Cir. 2025).", "127\nF.4th 1133"),
        ("us", "Foxcroft v. Mallett, 14 How.,353; Rowbotham v. Wilson, 8 H. L. C., 359.", "14 How.,353"),
        ("us", "Rowbotham v. Wilson, 8 H. L. C., 359.", "8 H. L. C., 359"),
        ("us", "Ohan v. Rettig, 3:22-cv-00011-SLG; Swanson v. R.G. Johnson Co., 15 Black Lung Rep. 1-49.", "3:22-cv-00011-SLG"),
        ("us", "Swanson v. R.G. Johnson Co., 15 Black Lung Rep. 1-49.", "15 Black Lung Rep. 1-49"),
        ("ng", "Adeleke v. Oyetola, CA/AK/EPT/GOV/01/2023; Omang v. NSA, (2020) LCN/15263 (CA).", "CA/AK/EPT/GOV/01/2023"),
        ("ng", "Omang v. NSA, (2020) LCN/15263 (CA); APC v. PDP, [2015] 62 (Pt. 1) NSCQR 1.", "(2020) LCN/15263 (CA)"),
        ("ng", "APC v. PDP, [2015] 62 (Pt. 1) NSCQR 1; A/P.1/07/91; UNGA Res 217 A(III).", "[2015] 62 (Pt. 1) NSCQR 1"),
        ("ng", "Protocol A/P.1/07/91; UNGA Res 217 A(III).", "A/P.1/07/91"),
        ("ng", "Protocol A/P.1/07/91; UNGA Res 217 A(III).", "UNGA Res 217 A(III)"),
        ("ke", "Good v Botswana, ACHPR, Comm. No. 313/05 (2010); Argentina, WT/DS241.", "ACHPR, Comm. No. 313/05"),
        ("ke", "Argentina Footwear, WT/DS241; LAND COMMISSION ACT NO. 5 OF 2012; Cap10.", "WT/DS241"),
        ("ke", "NATIONAL LAND COMMISSION ACT NO. 5 OF 2012; Magistrates' Courts Act, Cap10.", "ACT NO. 5 OF 2012"),
        ("ke", "Magistrates' Courts Act, Cap10.", "Cap10"),
        ("za", "Janit v Motor Industry Fund, 1995 (4) SA293 (A); 1923 (EDL) 200; ELRC 990-21/22GP.", "1995 (4) SA293 (A)"),
        ("za", "S v X, 1923 (EDL) 200; Gauteng Dept, ELRC 990-21/22GP.", "1923 (EDL) 200"),
        ("za", "Gauteng Dept, ELRC 990-21/22GP.", "ELRC 990-21/22GP"),
        ("in", "Delhi Cloth Mills, 1969 2 LLJ \u{2013} 755; Union of India v. Shaik Ali, 1989 supplement (2) SCC 717.", "1969 2 LLJ \u{2013} 755"),
        ("in", "Union of India v. Shaik Ali, 1989 supplement (2) SCC 717.", "1989 supplement (2) SCC 717"),
        ("ph", "See G.R. NO. 159787, May 25, 2007; People v. Peralta, L-19069, OCT. 29, 1968.", "G.R. NO. 159787, May 25, 2007"),
        ("ph", "People v. Peralta, L-19069, OCT. 29, 1968.", "L-19069, OCT. 29, 1968"),
    ] {
        let out = scoped_simple(jur, sample);
        assert!(
            out.iter().any(|c| c.span.text.contains(expected) || c.full_span.text.contains(expected)),
            "Round 3 ({jur}): missing `{expected}` in {out:#?}"
        );
    }

    for (jur, sample, expected) in [
        ("uk", "Glasgow City Council v Dahhan UKEATS/0024/15/JW.", "UKEATS/0024/15/JW"),
        ("uk", "RMC v Chief Constable of Hampshire EAT 0184/16 at paragraph 34.", "EAT 0184/16"),
        ("uk", "Green v HMRC TC/2017/07500.", "TC/2017/07500"),
        ("uk", "Rashid v Garcia (SpC 348).", "SpC 348"),
        ("uk", "R v CAO ex p Bland Times 6 February 1985.", "Times 6 February 1985"),
        ("uk", "Brown v Woodall [1995] PIQR Q36.", "[1995] PIQR Q36"),
        ("uk", "Moore deceased v IRC [1995] STC (SCD) 5.", "[1995] STC (SCD) 5"),
        ("sg", "The Earl of Shaflesbury's case (6 How St Tr 1269).", "6 How St Tr 1269"),
        ("sg", "Regina v Paty (2 Ld Ray 1105).", "2 Ld Ray 1105"),
        ("nz", "Shipton (1760) 2 Burr 1005, 1 Wm Bla 219.", "1 Wm Bla 219"),
        ("nz", "See (1849) 4 Ex 244, 20 L.J. Ex 65, 13 Jur 659.", "20 L.J. Ex 65"),
        ("nz", "See (1849) 4 Ex 244, 20 L.J. Ex 65, 13 Jur 659.", "13 Jur 659"),
        ("ph", "See CA-G.R. SP No. 69929.", "CA-G.R. SP No. 69929"),
        ("ph", "Amended by Pres. Decree No. 570-A.", "Pres. Decree No. 570-A"),
        ("ph", "Enabling law like B.P. 68 section 2.", "B.P. 68"),
        ("nz", "LD v JP FC Christchurch FAM-2007-009-504, 28 November 2008 at [59].", "FAM-2007-009-504"),
        ("nz", "R v NZ Customs CA128/00, 2 April 2001.", "CA128/00"),
        ("nz", "Ashwell [2009] Chief Judge’s MB 209 at [15].", "Chief Judge’s MB 209"),
        ("nz", "Re Rural Traders (1979) ATPR ¶40-110 (Trade Practices Tribunal).", "ATPR ¶40-110"),
        ("sg", "See CCCS 500/7002/14.", "CCCS 500/7002/14"),
        ("sg", "PP v Lai Zhi Heng (MAC-903124-2015).", "MAC-903124-2015"),
        ("carib", "Corp v Jacobs ANUHCVAP2004/010.", "ANUHCVAP2004/010"),
        ("carib", "See BB 2010 CA2.", "BB 2010 CA2"),
        ("my", "Non-compliance with Award No. 709 of 2024.", "Award No. 709 of 2024"),
        ("my", "Judicial review (WA-25-331-08/2024).", "WA-25-331-08/2024"),
        ("my", "Menurut Arahan Amalan Bil. 1 Tahun 2012.", "Bil. 1 Tahun 2012"),
    ] {
        let out = scoped_simple(jur, sample);
        assert!(
            out.iter().any(|c| c.span.text.contains(expected) || c.full_span.text.contains(expected)),
            "Round 4 ({jur}): missing `{expected}` in {out:#?}"
        );
    }

    for (jur, sample, expected) in [
        ("uk-ni", "See [1998] All ER (EC) 155.", "[1998] All ER (EC) 155"),
        ("uk-sc", "He cited 2001 SLT (Sheriff Court) 42.", "2001 SLT (Sheriff Court) 42"),
        ("uk-sc", "See (1878) 6R 156 and 1899 2F 1.", "(1878) 6R 156"),
        ("uk-sc", "See (1878) 6R 156 and 1899 2F 1.", "1899 2F 1"),
        ("uk-sc", "Under 2016 SC GLA 50 and 2013 CP Rep 35.", "2016 SC GLA 50"),
        ("uk-sc", "Under 2016 SC GLA 50 and 2013 CP Rep 35.", "2013 CP Rep 35"),
        ("uk-sc", "Also [2007] UKPC D2.", "[2007] UKPC D2"),
        ("int", "Judgment in Case C\u{2010}227/08.", "227/08"),
        ("int", "See Cases C-485-486/93.", "C-485-486/93"),
        ("int", "In Carter v. Russia, ECHR 2014 (extracts).", "ECHR 2014 (extracts)"),
        ("uk-ni", "In Application No 50774-99.", "Application No 50774-99"),
        ("uk-sc", "See ECLI:EU: C:2015:650.", "ECLI:EU: C:2015:650"),
        ("ie", "In Co, Record No. 2025/1836 JR.", "Record No. 2025/1836 JR"),
        ("ie", "Equality Officer Dec-E2001-039.", "Dec-E2001-039"),
        ("uk-ni", "Dismissed CO 4003/1998.", "CO 4003/1998"),
        ("hk", "Case LYE v. CWW, FCMC 14787/2002.", "FCMC 14787/2002"),
        ("hk", "See CIR FACV 8 / 2018.", "FACV 8 / 2018"),
        ("lk", "Court of Appeal case No. CA/Writ/416/2017.", "CA/Writ/416/2017"),
        ("tz", "Maiga (Land Appeal No. 202506231000014943).", "Land Appeal No. 202506231000014943"),
        ("mw", "High Court Civil Cause No 84 of 2011.", "Civil Cause No 84 of 2011"),
        ("tz", "Machemba v. R Criminal Appeal NO. 157B OF 2013.", "Criminal Appeal NO. 157B OF 2013"),
        ("ca", "X. c. H\u{00f4}pital, CAI, n\u{00b0} 04 18 34, 20 f\u{00e9}vrier 2006.", "CAI, n\u{00b0} 04 18 34"),
        ("ca", "Samson c. Talbot, B.E. 2003-295 (C.Q.).", "B.E. 2003-295"),
        ("ca", "Ordre de 2021 ONSC3897.", "2021 ONSC3897"),
        ("int", "Ms. Ocokoru, UNDT Judgment No. 2015/004.", "UNDT Judgment No. 2015/004"),
        ("int", "Order of 4 February 1933, P.C.I.J., Series A/B, No. 52.", "P.C.I.J., Series A/B, No. 52"),
        ("int", "See BVerfGE 5, p. 85.", "BVerfGE 5, p. 85"),
        ("au", "Dossier No. 001/18-07-2007/ECCC/TC.", "001/18-07-2007/ECCC/TC"),
    ] {
        let out = scoped_simple(jur, sample);
        assert!(
            out.iter().any(|c| c.span.text.contains(expected) || c.full_span.text.contains(expected)),
            "Round 5 ({jur}): missing `{expected}` in {out:#?}"
        );
    }

    // Round 6: Final formal legislation, US/EU/UN/SG/PH/ZA/CW forms, ZA footnote pass, and Reporter+Neutral `;` clustering.
    for (jur, sample, expected) in [
        ("us", "See New York, N.Y., Local Law No. 97 (2019).", "Local Law No. 97 (2019)"),
        ("us", "Secretary\u{2019}s Order 07-2018; Title 11 of A.R.S.", "Secretary\u{2019}s Order 07-2018"),
        ("us", "Title 11 of A.R.S. and section 1404(a) of 28 U.S.C.", "Title 11 of A.R.S."),
        ("us", "Title 11 of A.R.S. and section 1404(a) of 28 U.S.C.", "section 1404(a) of 28 U.S.C."),
        ("uk", "Council regulation (EEC) No 1768/92.", "No 1768/92"),
        ("uk-ni", "European Atomic Energy Community (2019) OJ C 384I 1.", "(2019) OJ C 384I 1"),
        ("uk", "UDHR Res 217A(III); Resolution 1072 (1996); Resolution 47/133.", "Res 217A(III)"),
        ("ke", "UN Security Council, in Resolution 1072 (1996).", "Resolution 1072 (1996)"),
        ("tz", "Declaration, Resolution 47/133.", "Resolution 47/133"),
        ("uk", "Mandate in E/CN.4/ Res/2005/69.", "E/CN.4/ Res/2005/69"),
        ("mw", "ACRWC CAB/LEG/67/3 rev. 5.", "CAB/LEG/67/3 rev. 5"),
        ("nz", "UNDRIP, UN Doc. A/61/49.", "UN Doc. A/61/49"),
        ("in", "Modernised Convention 108, CM/Inf(2018)15-final.", "CM/Inf(2018)15-final"),
        ("uk", "CPTPP UNTS 56101 vol 3337.", "UNTS 56101 vol 3337"),
        ("ke", "UN Charter, 1 UNTS XVI; ETS 166.", "1 UNTS XVI"),
        ("ke", "European Convention, ETS 166.", "ETS 166"),
        ("za", "Banjul Charter, 21 I.L.M. 58 (1982).", "21 I.L.M. 58"),
        ("sg", "Rules of Court (2014 Rev Ed).", "Rules of Court (2014 Rev Ed)"),
        ("sg", "Reporting under MAS Notice 643A.", "MAS Notice 643A"),
        ("sg", "Regulations (Chapter 254, Rev Ed 1990).", "(Chapter 254, Rev Ed 1990)"),
        ("tz", "Established under Government Notices numbers 96 of 1971.", "Government Notices numbers 96 of 1971"),
        ("ng", "Schedule 5 of Decree 5 of (1999) and Decree No.63, 1999.", "Decree 5 of (1999)"),
        ("ng", "Schedule 5 of Decree 5 of (1999) and Decree No.63, 1999.", "Decree No.63, 1999"),
        ("ke", "Articles of Decree 91-024 of 1991.", "Decree 91-024"),
        ("au", "Mother Earth Law, Ley N 71, 21 December 2010.", "Ley N 71, 21 December 2010"),
        ("hk", "Pursuant to Regulation No.17.", "Regulation No.17"),
        ("hk", "Merchant Shipping Ordinance\n1953 (No. 14 of 1953).", "(No. 14 of 1953)"),
        ("ca", "Le projet de loi no 59 a \u{00e9}t\u{00e9} pr\u{00e9}sent\u{00e9}.", "projet de loi no 59"),
        ("ph", "Executive Order No. (E.O.) 125; Exec. Order No. 264 (1970).", "Executive Order No. (E.O.) 125"),
        ("ph", "PKPU No. 19 of 2023; House Bills 1799 (2010).", "PKPU No. 19 of 2023"),
        ("ph", "House Bills 1799 (2010) and 19A.M. No. 01-7-01-SC.", "House Bills 1799 (2010)"),
        ("ph", "House Bills 1799 (2010) and 19A.M. No. 01-7-01-SC.", "A.M. No. 01-7-01-SC"),
        ("za", "Union Govt, 1914AD 221; Estate, 1920 (AD); LCC 12/2019.", "1914AD 221"),
        ("za", "Estate, 1920 (AD); LCC 12/2019; (CCT 29/ 10).", "1920 (AD)"),
        ("za", "Estate, 1920 (AD); LCC 12/2019; (CCT 29/ 10).", "LCC 12/2019"),
        ("za", "Dismissed in (CCT 29/ 10).", "CCT 29/ 10"),
        ("int", "Panel report, WT/ DS156/6.", "WT/ DS156/6"),
        ("uk", "Rees [1980] Ch. p. 461 and 5TLRN123.", "[1980] Ch. p. 461"),
        ("ng", "Bank v Doe, 5TLRN123.", "5TLRN123"),
    ] {
        let out = scoped_simple(jur, sample);
        assert!(
            out.iter().any(|c| c.span.text.contains(expected) || c.full_span.text.contains(expected)),
            "Round 6 ({jur}): missing `{expected}` in {out:#?}"
        );
    }

    let za_fn = "12 58 of 1962.\n3 No 3 of 2000.\n1 61 of 1973 (hereinafter the 1973 Act).";
    let za_cites: Vec<_> = scoped_simple("za", za_fn).into_iter().map(|c| c.span.text).collect();
    assert_eq!(za_cites, vec!["58 of 1962", "No 3 of 2000", "61 of 1973"], "{za_cites:#?}");
    assert!(scoped_simple("uk", za_fn).is_empty(), "ZA footnote pass leaked outside za/mw");

    let clustered = scoped_simple("au", "See (2002) 209 CLR 372 at 473-474 [287] and the authorities cited; [2002] HCA 16.");
    assert!(clustered.len() >= 2 && clustered[0].parallel_group.is_some() && clustered[0].parallel_group == clustered[1].parallel_group, "{clustered:#?}");

    // Round 7: styled Reporter+Neutral clustering, EU/ECHR/international cases, Subseries/AIR/BLR/HCTZ/WP, and leg forms.
    for (jur, sample, expected) in [
        ("int", "Common Position (EC) No 18/2002.", "No 18/2002"),
        ("lk", "Gazette Noti\u{fb01}cation No. 1533/16 dated 25.01.2008.", "Gazette Noti\u{fb01}cation No. 1533/16"),
        ("ie", "Peru\u{2019}s Legislative Decree No. 1384.", "Legislative Decree No. 1384"),
        ("int", "Article 3 of Legge n.\u{00b0} 104.", "Legge n.\u{00b0} 104"),
        ("ph", "Revenue Ruling 79-24 governs.", "Revenue Ruling 79-24"),
        ("tz", "ECtHR (Applications No 31417/96 and 32377/96).", "Applications No 31417/96 and 32377/96"),
        ("in", "Incal v. Turkey, Application no. 41/1997/825/1031 (1998).", "Application no. 41/1997/825/1031"),
        ("carib", "Advisory Opinion, ITLOS Case No 31, 21 May 2024.", "ITLOS Case No 31"),
        ("ke", "Inter-American Commission Report No. 48/01 of 4 April 2001.", "Report No. 48/01 of 4 April 2001"),
        ("int", "Commission Decision in Case IV/M.787.", "Case IV/M.787"),
        ("uk", "See NJ 2000/152 and NJ 2000, 730.", "NJ 2000/152"),
        ("uk-sc", "ECJ 27 June 2000, NJ 2000, 730.", "NJ 2000, 730"),
        ("carib", "Franked Investment, Case C 362/12.", "Case C 362/12"),
        ("in", "Har Dayal v Ram Ghulam AIR (31) 1944 Oudh 39.", "AIR (31) 1944 Oudh 39"),
        ("carib", "Campbell v The Queen [2016] CCJ 2, 3, 4, 5 (AJ).", "[2016] CCJ 2"),
        ("carib", "Chowood Ld v Lyall [1930] 2 Ch at p.156.", "[1930] 2 Ch at p.156"),
        ("my", "See [1975] ICR.1 and [1914] 3 King\u{2019}s Bench Division Law Reports 458.", "[1975] ICR.1"),
        ("my", "See [1914] 3 King\u{2019}s Bench Division Law Reports 458.", "[1914] 3 King\u{2019}s Bench Division Law Reports 458"),
        ("lk", "Appealed in 2015 Vol XXI BLR 101.", "2015 Vol XXI BLR 101"),
        ("tz", "Reported at HCTZ 6063.", "HCTZ 6063"),
        ("bd", "Mohd. Salim, WP No 126 (UHC).", "WP No 126 (UHC)"),
        ("carib", "Bruce Golding, SCCA motion No. 9/2000.", "SCCA motion No. 9/2000"),
        ("za", "SCA Case No 267/98.", "SCA Case No 267/98"),
        ("my", "Marbury v Madison, 1 Cranch (US) 137.", "1 Cranch (US) 137"),
        ("za", "Cited 2 Rose 424.", "2 Rose 424"),
    ] {
        let out = scoped_simple(jur, sample);
        assert!(
            out.iter().any(|c| c.span.text.contains(expected) || c.full_span.text.contains(expected)),
            "Round 7 ({jur}): missing `{expected}` in {out:#?}"
        );
    }

    let styled_clustered = scoped_simple("au", "Re McBain; Ex parte Australian Catholic Bishops Conference (2002) 209 CLR 372 at 473-474 [287] and the authorities cited; [2002] HCA 16.");
    assert!(styled_clustered.len() >= 2 && styled_clustered[0].parallel_group.is_some() && styled_clustered[0].parallel_group == styled_clustered[1].parallel_group, "{styled_clustered:#?}");
}

fn scoped_simple(jur: &str, text: &str) -> Vec<legal_citations::model::Citation> {
    let opts = Options { jurisdiction_priority: vec![jur.to_owned()], ..Options::default() };
    legal_citations::extract(text, &opts)
}




