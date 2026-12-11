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
        split_tier: legal_citations::SplitTier::Moderate,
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
            split_tier: legal_citations::SplitTier::Moderate,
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
            split_tier: legal_citations::SplitTier::Moderate,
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
            split_tier: legal_citations::SplitTier::Moderate,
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
            split_tier: legal_citations::SplitTier::Moderate,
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
                split_tier: legal_citations::SplitTier::Moderate,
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
            split_tier: legal_citations::SplitTier::Moderate,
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
            split_tier: legal_citations::SplitTier::Moderate,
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

