use common_law_cite_data as _;
use super::downstream_common::*;
use common_law_cite::format::{
    article, article_in, attach, case_name, case_name_in, citation as format_citation, collapse,
    full, ibid, ibid_in, normalize_citation, party, pinpoint, pinpoints, short, short_label, supra,
    supra_in, Article, Language, Style,
};
use common_law_cite::{Authority, CitationStyle, Form, Format, Options, PinpointKind};

const EN: Style = Style { language: Language::En, range_dash: "-", guide: CitationStyle::Mcgill };
fn fr() -> Style { Style { language: Language::Fr, ..Style::default() } }
fn singles<'a>(values: &[&'a str]) -> Vec<(&'a str, Option<&'a str>)> { values.iter().map(|v| (*v, None)).collect() }
fn kind_of(s: &str) -> PinpointKind {
    match s {
        "Paragraph" => PinpointKind::Paragraph, "Page" => PinpointKind::Page, "Section" => PinpointKind::Section,
        "Rule" => PinpointKind::Rule, "Article" => PinpointKind::Article, _ => PinpointKind::Footnote,
    }
}
fn style_of(s: &str) -> Style {
    match s {
        "en" => EN, "fr" => fr(), "oscola" => Style { guide: CitationStyle::Oscola, ..Style::default() },
        "aglc" => Style { guide: CitationStyle::Aglc, ..Style::default() },
        "nzlsg" => Style { guide: CitationStyle::Nzlsg, ..Style::default() },
        "bluebook" => Style { guide: CitationStyle::Bluebook, ..Style::default() },
        _ => Style { range_dash: "\u{2013}", ..Style::default() },
    }
}

#[allow(clippy::type_complexity)]
#[derive(serde::Deserialize)]
struct FormatFx {
    pinpoints: Vec<(String, Vec<(String, Option<String>)>, String, String)>,
    case_names: Vec<[String; 3]>, normalize: Vec<[String; 2]>, full_extracted: Vec<[String; 2]>,
    collapse: Vec<(Vec<String>, String)>, attach: Vec<[String; 3]>,
    ibid: Vec<(Option<String>, String)>, supra: Vec<(String, u32, Option<String>, String)>,
    guide_pinpoints: Vec<(String, Vec<(String, Option<String>)>, String, String)>,
    ibid_in: Vec<[String; 3]>, supra_in: Vec<(String, u32, String, String, String)>,
}

#[test]
fn format_fixtures_and_builders() {
    let fx: FormatFx = serde_json::from_str(include_str!("fixtures/format.json")).unwrap();
    for (k, vals, st, exp) in fx.pinpoints.iter().chain(&fx.guide_pinpoints) {
        let pairs: Vec<_> = vals.iter().map(|(a, b)| (a.as_str(), b.as_deref())).collect();
        assert_eq!(pinpoint(kind_of(k), &pairs, style_of(st)), *exp);
    }
    for vals in [singles(&["353"]), singles(&["1", "5"])] {
        let label = pinpoint(PinpointKind::Page, &vals, EN);
        assert!(!label.contains(" p ") && !label.contains(" pp "), "{label}");
    }
    for (vals, exp) in &fx.collapse {
        let refs: Vec<&str> = vals.iter().map(String::as_str).collect();
        assert_eq!(collapse(&singles(&refs), "-"), *exp);
    }
    for [a, b, exp] in &fx.attach { assert_eq!(attach(a, b), *exp); }
    for (p, exp) in &fx.ibid { assert_eq!(ibid(p.as_deref()), *exp); }
    for (name, n, p, exp) in &fx.supra { assert_eq!(supra(name, *n, p.as_deref()), *exp); }
    for [raw, lang, exp] in &fx.case_names {
        assert_eq!(case_name(raw, if lang == "fr" { Language::Fr } else { Language::En }), *exp, "{raw}");
    }
    for [raw, exp] in &fx.normalize { assert_eq!(normalize_citation(raw), *exp); }
    for [raw, exp] in &fx.full_extracted {
        assert_eq!(full(&common_law_cite::extract(raw, &Default::default())[0], EN), *exp);
    }
    for [p, st, exp] in &fx.ibid_in { assert_eq!(ibid_in(Some(p), style_of(st)), *exp); }
    for (n, num, p, st, exp) in &fx.supra_in { assert_eq!(supra_in(n, *num, Some(p), style_of(st)), *exp); }

    let cit = case(0, "2016 SCC 27", 20).pin(PinpointKind::Paragraph, "20", None)
        .pin(PinpointKind::Paragraph, "23", None).pin(PinpointKind::Paragraph, "25", None).build();
    let stat = case(0, "RSC 1985, c C-46", 0).pin(PinpointKind::Section, "7(2)", Some("7(4)")).build();
    assert_eq!((pinpoints(&cit.pinpoints, EN), pinpoints(&stat.pinpoints, EN)),
        ("at paras 20, 23, 25".into(), "ss 7(2)-(4)".into()));
    assert_eq!(party("Attorney General for Ontario", Language::En), "Ontario (AG)");
    for (c, exp) in [
        (case(0, "2016 SCC 27", 20).style("R v Jordan").parties("R", "Jordan").build(), "Jordan"),
        (case(0, "[1984] 2 SCR 145", 30).style("Hunter v. Southam Inc.").build(), "Hunter"),
        (case(0, "2016 SCC 27", 20).style("R. v. Jordan").build(), "Jordan"),
        (case(0, "2016 SCC 27", 20).style("R v Jordan").explicit("Jordan SCC").build(), "Jordan SCC"),
        (case(0, "[1964] S.C.R. 642", 0).build(), "[1964] SCR 642"),
        (cite(0, Form::Full, Authority::Statute, "RSC 1985, c C-46", 20).style("Criminal Code").build(), "Criminal Code"),
    ] { assert_eq!(short_label(&c, Language::En), exp); }

    let jordan = case(0, "2016 SCC 27", 20).neutral("2016", "SCC", "27").style("R. v. Jordan")
        .pin(PinpointKind::Paragraph, "5", None).build();
    let code = cite(0, Form::Full, Authority::Statute, "R.S.C. 1985, c. C-46", 20)
        .format(Format::StatuteVolume).style("Criminal Code").pin(PinpointKind::Section, "7", None).build();
    let db = case(0, "2019 CarswellOnt 123", 20).reporter(Some("2019"), None, "CarswellOnt", "123")
        .format(Format::Database).style("Smith v. Jones").build();
    assert_eq!((full(&jordan, EN), full(&jordan, fr()), full(&code, EN), full(&db, EN),
        full(&jordan, Style { guide: CitationStyle::Coal, ..Style::default() })), (
        "R v Jordan, 2016 SCC 27 at para 5".into(), "R c Jordan, 2016 SCC 27 au para 5".into(),
        "Criminal Code, RSC 1985, c C-46, s 7".into(), "Smith v Jones, 2019 CarswellOnt 123 (WL Can)".into(),
        "R v Jordan, 2016 SCC 27 at para 5".into()));
    let one = Article {
        authors: vec!["Jane Doe".into()], title: "Speciesism".into(), year: Some("2010".into()),
        volume: Some("55".into()), issue: Some("3".into()), journal: Some("McGill LJ".into()),
        first_page: Some("1".into()), document: None,
    };
    assert_eq!(article(&one), "Jane Doe, \u{201c}Speciesism\u{201d} (2010) 55:3 McGill LJ 1");
    assert!(article(&Article { authors: vec!["A".into(), "B".into(), "C".into()], ..one.clone() }).starts_with("A, B & C, "));
    assert!(article(&Article { authors: vec!["A".into(), "B".into(), "C".into(), "D".into()], ..one }).starts_with("A et al, "));
    let unpub = Article { authors: vec!["Jane Doe".into()], title: "Draft".into(), year: Some("2021-05-01".into()),
        document: Some("SSRN 12345".into()), ..Article::default() };
    let row = Article { title: "T".into(), year: Some("2020".into()), journal: Some("Journal".into()), ..Article::default() };
    assert_eq!((article(&unpub), article(&row)),
        ("Jane Doe, \u{201c}Draft\u{201d} (2021), SSRN 12345".into(), "\u{201c}T\u{201d} (2020) Journal".into()));
    assert_eq!(full(&case(0, "[2019] UKSC 5", 0).style("R v Jordan").neutral("2019", "UKSC", "5")
        .pin(PinpointKind::Paragraph, "12", None).build(), style_of("oscola")), "R v Jordan [2019] UKSC 5 [12]");
    assert_eq!(full(&case(0, "(1992) 175 CLR 1", 0).style("Mabo v Queensland (No 2)")
        .reporter(Some("1992"), Some("175"), "CLR", "1").pin(PinpointKind::Page, "15", None)
        .pin(PinpointKind::Paragraph, "32", None).build(), style_of("aglc")),
        "Mabo v Queensland [No 2] (1992) 175 CLR 1, 15 [32]");
    assert_eq!(full(&case(0, "410 U.S. 113", 0).style("Roe v. Wade")
        .reporter(Some("1973"), Some("410"), "U.S.", "113").pin(PinpointKind::Page, "153", None).build(), style_of("bluebook")),
        "Roe v. Wade, 410 U.S. 113, 153 (1973)");
}

#[test]
fn ten_style_guides_end_to_end() {
    use CitationStyle::*;
    let sg = Style::for_guide;
    let ext = |jur: &str, text: &str| {
        common_law_cite::extract(text, &Options { jurisdiction_priority: vec![jur.into()], ..Options::default() })
    };

    // COAL vs McGill: periods in party abbrevs, `at p` / `at s`, `(Westlaw)`/`(Lexis)`, no `ibid`/`supra`.
    let wl = ext("ca", "Westholme Lumber Co. v. St. James Ltd. (1915), 21 D.L.R. 549 at 550 (BCCA).");
    assert_eq!(full(&wl[0], sg(Mcgill)), "Westholme Lumber Co v St James Ltd (1915), 21 DLR 549 at 550 (BCCA)");
    assert_eq!(full(&wl[0], sg(Coal)), "Westholme Lumber Co. v St. James Ltd. (1915), 21 DLR 549 at p 550 (BCCA)");
    let cc = ext("ca", "Criminal Code, R.S.C. 1985, c. C-46, s. 7(2).");
    assert_eq!(full(&cc[0], sg(Mcgill)), "Criminal Code, RSC 1985, c C-46, s 7(2)");
    assert_eq!(full(&cc[0], sg(Coal)), "Criminal Code, RSC 1985, c C-46 at s 7(2)");
    let db = case(0, "2019 CarswellOnt 123", 20).reporter(Some("2019"), None, "CarswellOnt", "123")
        .format(Format::Database).style("Smith v. Jones").pin(PinpointKind::Paragraph, "3", None).build();
    assert_eq!(full(&db, sg(Coal)), "Smith v Jones, 2019 CarswellOnt 123 at para 3 (Westlaw)");
    let j = ext("ca", "R. v. Jordan, 2016 SCC 27 at para 5. Ibid at para 8. Jordan at para 10.");
    assert_eq!(format_citation(&j[1], Some(&j[0]), sg(Coal)).as_deref(), Some("Jordan at para 8"));
    assert_eq!(format_citation(&j[2], Some(&j[0]), sg(Mcgill)).as_deref(), Some("Jordan at para 10"));
    assert_eq!(supra_in("Jordan", 4, Some("at para 5"), sg(Coal)), "Jordan at para 5");

    // Bluebook: court/date parens after pincite, no comma before `§`/`¶` on `Id.` or codes, short case form.
    let us = ext("us", "Roe v. Wade, 410 U.S. 113, 153 (1973). Roe, 410 U.S. at 155. Id. at 156.");
    assert_eq!(full(&us[0], sg(Bluebook)), "Roe v. Wade, 410 U.S. 113, 153 (1973)");
    assert_eq!(short(&us[1], Some(&us[0]), sg(Bluebook)).as_deref(), Some("Roe, 410 U.S. at 155"));
    assert_eq!(format_citation(&us[2], Some(&us[0]), sg(Bluebook)).as_deref(), Some("Id. at 156"));
    let f3d = ext("us", "Seltzer v. Green Day, 725 F.3d 1170, 1175 (9th Cir. 2013).");
    assert_eq!(full(&f3d[0], sg(Bluebook)), "Seltzer v. Green Day, 725 F.3d 1170, 1175 (9th Cir. 2013)");
    let usc = ext("us", "42 U.S.C. § 1983 (2018). Id. § 1985.");
    assert_eq!(full(&usc[0], sg(Bluebook)), "42 U.S.C. \u{a7} 1983 (2018)");
    assert_eq!(format_citation(&usc[1], Some(&usc[0]), sg(Bluebook)).as_deref(), Some("Id. \u{a7} 1985"));
    assert_eq!(pinpoint(PinpointKind::Footnote, &[("4", None)], sg(Bluebook)), "n.4");
    assert_eq!(pinpoint(PinpointKind::Paragraph, &[("12", Some("14"))], sg(Bluebook)), "\u{b6}\u{b6} 12\u{2013}14");

    // OSCOLA: space before bare-year/volume cases, court paren before page, en-dash, `fn`/`sch`/`Ord`.
    let uk = ext("uk", "Barrett v Enfield LBC (1999) 49 BMLR 1 (HL) at 12.");
    assert_eq!(full(&uk[0], sg(Oscola)), "Barrett v Enfield LBC (1999) 49 BMLR 1 (HL) 12");
    assert_eq!(full(&j[0], sg(Oscola)), "R v Jordan 2016 SCC 27 [5]");
    let hra = ext("uk", "Human Rights Act 1998, s 15(1)(b).");
    assert_eq!(full(&hra[0], sg(Oscola)), "Human Rights Act 1998, s 15(1)(b)");
    assert_eq!(pinpoint(PinpointKind::Paragraph, &[("12", Some("14"))], sg(Oscola)), "[12]\u{2013}[14]");
    assert_eq!(pinpoint(PinpointKind::Footnote, &[("6", None)], sg(Oscola)), "fn 6");
    assert_eq!(case_name_in("Attorney General of Canada v. Bedford", sg(Oscola)), "Attorney General of Canada v Bedford");

    // AGLC4: `[No 2]`, comma before `[para]`, no comma after `(Vic)`, `Ibid s 38`, respondent `The Queen`.
    let au_stat = ext("au", "Crimes Act 1958 (Vic) s 3.");
    assert_eq!(full(&au_stat[0], sg(Aglc)), "Crimes Act 1958 (Vic) s 3");
    let au_mnc = case(0, "[2018] FCA 358", 0).style("Agius v South Australia (No 6)")
        .neutral("2018", "FCA", "358").pin(PinpointKind::Paragraph, "90", Some("97")).build();
    assert_eq!(full(&au_mnc, sg(Aglc)), "Agius v South Australia [No 6] [2018] FCA 358, [90]\u{2013}[97]");
    assert_eq!(case_name_in("Honeysett v. The Queen", sg(Aglc)), "Honeysett v The Queen");
    assert_eq!(ibid_in(Some("s 38"), sg(Aglc)), "Ibid s 38");
    assert_eq!(supra_in("ADJR Act", 63, Some("s 5(2)"), sg(Aglc)), "ADJR Act (n 63) s 5(2)");

    // NZLSG: space before all cases, court paren before `at`, comma after `above n N`, no `ibid` (`At [5]`).
    let nz = ext("nz", "Taylor v New Zealand Poultry Board [1984] 1 NZLR 394 (CA) at 398.");
    assert_eq!(full(&nz[0], sg(Nzlsg)), "Taylor v New Zealand Poultry Board [1984] 1 NZLR 394 (CA) at 398");
    assert_eq!(ibid_in(Some("at [5]"), sg(Nzlsg)), "At [5]");
    assert_eq!(supra_in("R v Wang", 49, Some("at 533"), sg(Nzlsg)), "R v Wang, above n 49, at 533");
    assert_eq!(pinpoint(PinpointKind::Subsection, &[("2", None)], sg(Nzlsg)), "subs 2");

    // SAL (Singapore): `at [10]`, `(Cap ...)` space `s`, `Art`/`Pt`/`Sched`, `Ibid.` vs `Id, at`, `supra n N,`.
    let sg_case = ext("sg", "Tan Ching Seng v Raffles Town Club Pte Ltd [2002] 3 SLR 345 at [10].");
    assert_eq!(full(&sg_case[0], sg(Sal)), "Tan Ching Seng v Raffles Town Club Pte Ltd [2002] 3 SLR 345 at [10]");
    let sg_stat = ext("sg", "Misuse of Drugs Act (Cap 185, 2001 Rev Ed) s 2(1).");
    assert_eq!(full(&sg_stat[0], sg(Sal)), "Misuse of Drugs Act (Cap 185, 2001 Rev Ed) s 2(1)");
    assert_eq!(ibid_in(None, sg(Sal)), "Ibid.");
    assert_eq!(ibid_in(Some("at 603"), sg(Sal)), "Id, at 603");
    assert_eq!(supra_in("PP v Sagar", 16, Some("at [20]"), sg(Sal)), "PP v Sagar, supra n 16, at [20]");
    assert_eq!(pinpoint(PinpointKind::Article, &[("14(1)", None)], sg(Sal)), "Art 14(1)");

    // SALJ (South Africa): `para 34` (no `at`), `at 435`, no comma before `supra note N`, `op cit note N`.
    let za1 = ext("za", "S v Makwanyane 1995 (3) SA 391 (CC) at 435.");
    assert_eq!(full(&za1[0], sg(Salj)), "S v Makwanyane 1995 (3) SA 391 (CC) at 435");
    let za2 = ext("za", "Broad (Pty) Ltd v Thin 2008 (4) SA 456 (SCA) para 34.");
    assert_eq!(full(&za2[0], sg(Salj)), "Broad (Pty) Ltd v Thin 2008 (4) SA 456 (SCA) para 34");
    let za_s = ext("za", "Judicial Service Commission Act 9 of 1994, s 5.");
    assert_eq!(full(&za_s[0], sg(Salj)), "Judicial Service Commission Act 9 of 1994 s 5");
    assert_eq!((ibid_in(None, sg(Salj)), ibid_in(Some("para 45"), sg(Salj)), ibid_in(Some("at 45"), sg(Salj))),
        ("Ibid.".into(), "Ibid para 45".into(), "Ibid at 45".into()));
    assert_eq!(supra_in("Fedsure", 12, Some("para 34"), sg(Salj)), "Fedsure supra note 12 para 34");
    let mut art_ant = cite(0, Form::Full, Authority::Journal, "(2002) 119 SALJ 700", 0).style("Jane Dube").build();
    art_ant.short_name = Some("Dube".into());
    let mut sup_sec = cite(1, Form::Supra, Authority::Journal, "supra note 5", 20).pin(PinpointKind::Page, "67", None).build();
    sup_sec.fields.note = Some(5);
    assert_eq!(format_citation(&sup_sec, Some(&art_ant), sg(Salj)).as_deref(), Some("Dube op cit note 5 at 67"));

    // ILI (India): `v.`, dotted `s.`/`art.`/`para.`, `Ibid.` vs `Id. at 30` / `Id., art. 14`, `supra note 5 at 34`.
    let in1 = ext("in", "Kesavananda Bharati v. State of Kerala, AIR 1973 SC 1461 at 1465.");
    assert_eq!(full(&in1[0], sg(Ili)), "Kesavananda Bharati v. State of Kerala, AIR 1973 SC 1461 at 1465");
    let in2 = ext("in", "State of Punjab v. Union of India (1977) 3 SCC 592, para 12.");
    assert_eq!(full(&in2[0], sg(Ili)), "State of Punjab v. Union of India (1977) 3 SCC 592, para. 12");
    assert_eq!((ibid_in(None, sg(Ili)), ibid_in(Some("at 30"), sg(Ili)), ibid_in(Some("art. 14"), sg(Ili))),
        ("Ibid.".into(), "Id. at 30".into(), "Id., art. 14".into()));
    assert_eq!((supra_in("Maneka", 5, Some("at 34"), sg(Ili)), supra_in("Act", 5, Some("s. 40"), sg(Ili))),
        ("Maneka, supra note 5 at 34".into(), "Act, supra note 5, s. 40".into()));

    // PULP (Africa): `sec`/`secs`, `para`, bare page, strictly `-`, `as above`, `(n 17) para 99`.
    assert_eq!(full(&za_s[0], sg(Pulp)), "Judicial Service Commission Act 9 of 1994 sec 5");
    assert_eq!(pinpoint(PinpointKind::Page, &[("12", Some("13"))], sg(Pulp)), "12-13");
    assert_eq!((ibid_in(None, sg(Pulp)), ibid_in(Some("para 99"), sg(Pulp))), ("as above".into(), "as above, para 99".into()));
    assert_eq!(supra_in("Grootboom", 17, Some("para 99"), sg(Pulp)), "Grootboom (n 17) para 99");

    // Journal articles across guides.
    let art = Article {
        authors: vec!["Jane Doe".into(), "John Roe".into()], title: "Legal Style".into(),
        year: Some("2020".into()), volume: Some("10".into()), issue: Some("2".into()),
        journal: Some("Law Rev".into()), first_page: Some("50".into()), document: None,
    };
    assert_eq!(article_in(&art, sg(Mcgill)), "Jane Doe & John Roe, \u{201c}Legal Style\u{201d} (2020) 10:2 Law Rev 50");
    assert_eq!(article_in(&art, sg(Coal)), "Jane Doe & John Roe, \u{201c}Legal Style\u{201d} (2020) 10:2 Law Rev");
    assert_eq!(article_in(&art, sg(Oscola)), "Jane Doe and John Roe, \u{2018}Legal Style\u{2019} (2020) 10(2) Law Rev 50");
    assert_eq!(article_in(&art, sg(Nzlsg)), "Jane Doe and John Roe \u{201c}Legal Style\u{201d} (2020) 10(2) Law Rev 50");
    assert_eq!(article_in(&art, sg(Bluebook)), "Jane Doe & John Roe, Legal Style, 10(2) Law Rev 50 (2020)");
    assert_eq!(article_in(&art, sg(Salj)), "Jane Doe & John Roe \u{2018}Legal Style\u{2019} (2020) 10(2) Law Rev 50");
    assert_eq!(article_in(&art, sg(Ili)), "Jane Doe & John Roe, \u{201c}Legal Style\u{201d} 10(2) Law Rev 50 (2020)");

    // Anti-Latin unnumbered supra & resolved generic reference ("that Act").
    let sup_bare = cite(1, Form::Supra, Authority::Case, "supra", 20).style("Williams").pin(PinpointKind::Paragraph, "12", None).build();
    assert_eq!(format_citation(&sup_bare, None, sg(Oscola)).as_deref(), Some("Williams [12]"));
    assert_eq!(format_citation(&sup_bare, None, sg(Pulp)).as_deref(), Some("Williams para 12"));
    assert_eq!(format_citation(&sup_bare, None, sg(Nzlsg)).as_deref(), Some("Williams, above, at [12]"));
    assert_eq!(format_citation(&sup_bare, None, sg(Salj)).as_deref(), Some("Williams (supra) para 12"));
    let ref_act = cite(1, Form::Reference, Authority::Statute, "that Act", 40).style("Act").pin(PinpointKind::Section, "37", None).build();
    assert_eq!(short(&ref_act, Some(&au_stat[0]), sg(Aglc)).as_deref(), Some("Crimes Act 1958 (Vic) s 37"));
}
