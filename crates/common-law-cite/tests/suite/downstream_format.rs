use common_law_cite_data as _;
use super::downstream_common::*;
use common_law_cite::format::{
    article, attach, case_name, collapse, full, ibid, ibid_in, normalize_citation, party,
    pinpoint, pinpoints, short_label, supra, supra_in, Article, Language, Style,
};
use common_law_cite::{Authority, CitationStyle, Form, Format, PinpointKind};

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
        "Mabo v Queensland (No 2) (1992) 175 CLR 1, 15 [32]");
    assert_eq!(full(&case(0, "410 U.S. 113", 0).style("Roe v. Wade")
        .reporter(Some("1973"), Some("410"), "U.S.", "113").pin(PinpointKind::Page, "153", None).build(), style_of("bluebook")),
        "Roe v. Wade, 410 U.S. 113, 153");
}
