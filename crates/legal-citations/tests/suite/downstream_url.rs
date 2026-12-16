// The citation engine's data (legal-citations-data): this runs the engine.
use legal_citations_data as _;
use super::downstream_common;

use downstream_common::*;
use legal_citations::format::Language;
use legal_citations::url::{
    canlii_case, canlii_legislation, canlii_pdf_url,
    courtlistener, encode_component, is_canlii_url, justice_laws, legislation_gov_uk, source_anchor_within,
    with_pinpoint,
};
use legal_citations::{Authority, Citation, Form, Format, PinpointKind};

/// The CanLII page the engine links the citation `text` holds to.
fn text_link(text: &str) -> Option<String> {
    legal_citations::extract(text, &Default::default()).iter()
        .find_map(|citation| legal_citations::url::url(citation, Language::En))
}

fn neutral(year: &str, code: &str, number: &str) -> Citation {
    case(0, &format!("{year} {code} {number}"), 0).neutral(year, code, number).build()
}

fn canlii(url: Option<String>) -> String {
    url.expect("a CanLII URL")
}

#[test]
fn canlii_neutral_english() {
    assert_eq!(
        canlii(canlii_case(&neutral("2016", "SCC", "27"), Language::En)),
        "https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html"
    );
    assert_eq!(
        canlii(canlii_case(&neutral("2019", "ONCA", "123"), Language::En)),
        "https://www.canlii.org/en/on/onca/doc/2019/2019onca123/2019onca123.html"
    );
}

#[test]
fn canlii_irregular_database_keeps_slug_from_written_code() {
    assert_eq!(
        canlii(canlii_case(&neutral("2019", "FC", "123"), Language::En)),
        "https://www.canlii.org/en/ca/fct/doc/2019/2019fc123/2019fc123.html"
    );
    assert_eq!(
        canlii(canlii_case(&neutral("2020", "HRTO", "5"), Language::En)),
        "https://www.canlii.org/en/on/onhrt/doc/2020/2020hrto5/2020hrto5.html"
    );
    assert_eq!(
        canlii(canlii_case(&neutral("2019", "NWTCA", "5"), Language::En)),
        "https://www.canlii.org/en/nt/ntca/doc/2019/2019nwtca5/2019nwtca5.html"
    );
}

#[test]
fn canlii_french_codes_and_pages() {
    // A French neutral code names the French page and database.
    assert_eq!(
        canlii(canlii_case(&neutral("2016", "CSC", "27"), Language::En)),
        "https://www.canlii.org/fr/ca/csc/doc/2016/2016csc27/2016csc27.html"
    );
    // A French page of an English SCC citation uses the French code.
    assert_eq!(
        canlii(canlii_case(&neutral("2016", "SCC", "27"), Language::Fr)),
        "https://www.canlii.org/fr/ca/csc/doc/2016/2016csc27/2016csc27.html"
    );
    assert_eq!(
        canlii(canlii_case(&neutral("2019", "FC", "5"), Language::Fr)),
        "https://www.canlii.org/fr/ca/cf/doc/2019/2019cf5/2019cf5.html"
    );
    // Any other court keeps its English route under /fr/.
    assert_eq!(
        canlii(canlii_case(&neutral("2019", "ONCA", "1"), Language::Fr)),
        "https://www.canlii.org/fr/on/onca/doc/2019/2019onca1/2019onca1.html"
    );
    // NBBR keeps CanLII's exact database casing.
    assert_eq!(
        canlii(canlii_case(&neutral("2019", "NBBR", "12"), Language::En)),
        "https://www.canlii.org/fr/nb/NBQB/doc/2019/2019nbbr12/2019nbbr12.html"
    );
    assert_eq!(
        canlii(canlii_case(&neutral("2019", "NBQB", "12"), Language::En)),
        "https://www.canlii.org/en/nb/nbqb/doc/2019/2019nbqb12/2019nbqb12.html"
    );
}

#[test]
fn canlii_citation_uses_the_court_route() {
    let citation = case(0, "2004 CanLII 12345 (ON CA)", 0)
        .format(Format::CanLii)
        .fields(|f| {
            f.year = Some("2004".into());
            f.number = Some("12345".into());
        })
        .court("onca")
        .build();
    assert_eq!(
        canlii(canlii_case(&citation, Language::En)),
        "https://www.canlii.org/en/on/onca/doc/2004/2004canlii12345/2004canlii12345.html"
    );
    let mut without_court = citation.clone();
    without_court.court = None;
    assert_eq!(canlii_case(&without_court, Language::En), None);
}

#[test]
fn canlii_decision_id_codes() {
    // Codes CanLII uses in a court's decision ids without the court being identified by them:
    // a French code under /fr/ and the court's route, a division's code under the court's route.
    // Each URL was checked against canlii.org. Against the built-in registry, which carries them.
    let cases = [
        ("2010", "PSLRB", "14", "https://www.canlii.org/en/ca/pslrb/doc/2010/2010pslrb14/2010pslrb14.html"),
        ("2010", "CRTFP", "14", "https://www.canlii.org/fr/ca/pslrb/doc/2010/2010crtfp14/2010crtfp14.html"),
        ("2015", "CRTEFP", "40", "https://www.canlii.org/fr/ca/pslreb/doc/2015/2015crtefp40/2015crtefp40.html"),
        ("2021", "CRTESPF", "110", "https://www.canlii.org/fr/ca/pslreb/doc/2021/2021crtespf110/2021crtespf110.html"),
        ("2009", "TDFP", "0013", "https://www.canlii.org/fr/ca/psst/doc/2009/2009tdfp13/2009tdfp13.html"),
        ("2019", "TSS", "1537", "https://www.canlii.org/fr/ca/sst/doc/2019/2019tss1537/2019tss1537.html"),
        ("2014", "SSTAD", "300", "https://www.canlii.org/en/ca/sst/doc/2014/2014sstad300/2014sstad300.html"),
        ("2014", "TSSDA", "300", "https://www.canlii.org/fr/ca/sst/doc/2014/2014tssda300/2014tssda300.html"),
        ("2019", "TPFD", "1", "https://www.canlii.org/fr/ca/psdpt/doc/2019/2019tpfd1/2019tpfd1.html"),
        ("2021", "TATCE", "22", "https://www.canlii.org/en/ca/tatc/doc/2021/2021tatce22/2021tatce22.html"),
        ("2021", "TATCF", "22", "https://www.canlii.org/fr/ca/tatc/doc/2021/2021tatcf22/2021tatcf22.html"),
        ("2022", "CI", "62", "https://www.canlii.org/fr/ca/oic/doc/2022/2022ci62/2022ci62.html"),
        ("2020", "SCTC", "1", "https://www.canlii.org/en/ca/sct/doc/2020/2020sctc1/2020sctc1.html"),
    ];
    let missing: Vec<_> = cases.iter().filter(|(year, code, number, _)| canlii_case(&neutral(year, code, number), Language::En).is_none())
        .map(|(year, code, number, _)| format!("{year} {code} {number}")).collect();
    assert!(missing.is_empty(), "no CanLII URL for {missing:?}");
    for (year, code, number, url) in cases {
        assert_eq!(canlii(canlii_case(&neutral(year, code, number), Language::En)), url, "{year} {code} {number}");
    }
    // A decision number's leading zeros are not part of CanLII's id.
    assert_eq!(
        text_link("2009 PSST 0013").as_deref(),
        Some("https://www.canlii.org/en/ca/psst/doc/2009/2009psst13/2009psst13.html")
    );
    // SST's divisions are courts of their own, and CanLII's index files their decisions under
    // their own codes (2016sstadei255, 2017sstgdis219).
    assert_eq!(
        text_link("2016 SSTADEI 250").as_deref(),
        Some("https://www.canlii.org/en/ca/sst/doc/2016/2016sstadei250/2016sstadei250.html")
    );
    assert_eq!(
        text_link("2017 SSTGDIS 32").as_deref(),
        Some("https://www.canlii.org/en/ca/sst/doc/2017/2017sstgdis32/2017sstgdis32.html")
    );
    // Codes CanLII does not use in decision ids stay without a link (the Competition
    // Tribunal's decisions are CanLII-cited).
    assert_eq!(text_link("2020 Comp Trib 7"), None);
    // A French neutral code of a court CanLII ids by its English code: CART's decisions are 2025cart28, never crac.
    assert_eq!(
        text_link("2026 CRAC 18").as_deref(),
        Some("https://www.canlii.org/en/ca/cart/doc/2026/2026cart18/2026cart18.html")
    );
}


#[test]
fn anchors() {
    let page = "https://www.canlii.org/en/ca/laws/stat/rsc-1985-c-c-46/latest/rsc-1985-c-c-46.html";
    let decision = "https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html";
    assert_eq!(source_anchor_within(decision, "paragraph", "par12", None).unwrap(), "par12");
    assert_eq!(source_anchor_within(page, "section", "7", None).unwrap(), "sec7");
    assert_eq!(source_anchor_within(page, "section", "7(2)", None).unwrap(), "sec7subsec2");
    assert_eq!(source_anchor_within(page, "section", "7(2)(a)", None).unwrap(), "sec7subsec2");
    assert_eq!(source_anchor_within(page, "article", "1457", None).unwrap(), "art1457");
    assert_eq!(source_anchor_within(page, "rule", "3", None).unwrap(), "rule3");
    let quebec = "https://www.canlii.org/fr/qc/laws/stat/cqlr-c-c-12/latest/cqlr-c-c-12.html";
    assert_eq!(source_anchor_within(quebec, "section", "18.1", None).unwrap(), "se:18_1");
    assert_eq!(source_anchor_within(page, "section", "abc", None), None);
}

#[test]
fn with_pinpoint_only_for_a_single_pinpoint() {
    let page = "https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html";
    let one = case(0, "2016 SCC 27", 0).pin(PinpointKind::Paragraph, "5", None).build();
    assert_eq!(with_pinpoint(page, &one), format!("{page}#par5"));
    let two = case(0, "2016 SCC 27", 0)
        .pin(PinpointKind::Paragraph, "5", None)
        .pin(PinpointKind::Paragraph, "9", None)
        .build();
    assert_eq!(with_pinpoint(page, &two), page);
    let range = case(0, "2016 SCC 27", 0).pin(PinpointKind::Paragraph, "5", Some("9")).build();
    assert_eq!(with_pinpoint(page, &range), page);
}

#[test]
fn canlii_url_hosts() {
    assert!(is_canlii_url("https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html"));
    assert!(is_canlii_url("http://canlii.ca/t/1234"));
    assert!(is_canlii_url("https://primary.CanLII.ca./x"));
    assert!(is_canlii_url("https://user:pw@www.canlii.org:443/x"));
    assert!(!is_canlii_url("https://canlii.org.evil.com/x"));
    assert!(!is_canlii_url("https://notcanlii.org/x"));
    assert!(!is_canlii_url("www.canlii.org/en"));
    assert!(!is_canlii_url("mailto:someone@canlii.org"));
    assert!(!is_canlii_url(""));
}

#[test]
fn canlii_pdf_sibling() {
    assert_eq!(
        canlii_pdf_url("https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html").unwrap(),
        "https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.pdf"
    );
    assert_eq!(
        canlii_pdf_url("https://www.canlii.org/en/ukjcpc/doc/1932/1932canlii354/1932canlii354.html").unwrap(),
        "https://www.canlii.org/en/ukjcpc/doc/1932/1932canlii354/1932canlii354.pdf"
    );
    for rejected in [
        "http://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html",
        "https://canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html",
        "https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc28.html",
        "https://www.canlii.org/en/ca/scc/doc/2016/2015scc27/2015scc27.html",
        "https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html?x=1",
        "https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html#par5",
        "https://www.canlii.org/en/ca/laws/stat/rsc-1985-c-c-46/latest/rsc-1985-c-c-46.html",
        "not a url",
    ] {
        assert_eq!(canlii_pdf_url(rejected), None, "{rejected}");
    }
}

fn statute(core: &str, series: &str, year: Option<&str>, chapter: &str) -> Citation {
    cite(0, Form::Full, Authority::Statute, core, 0)
        .format(Format::StatuteVolume)
        .fields(|f| {
            f.series = Some(series.into());
            f.year = year.map(Into::into);
            f.chapter = Some(chapter.into());
        })
        .build()
}

fn regulation(core: &str, series: &str, year: Option<&str>, number: Option<&str>, chapter: Option<&str>) -> Citation {
    cite(0, Form::Full, Authority::Regulation, core, 0)
        .format(Format::RegulationSeries)
        .fields(|f| {
            f.series = Some(series.into());
            f.year = year.map(Into::into);
            f.regulation = number.map(Into::into);
            f.chapter = chapter.map(Into::into);
        })
        .build()
}

#[test]
fn canlii_legislation_ids() {
    let code = statute("RSC 1985, c C-46", "RSC", Some("1985"), "C-46");
    assert_eq!(
        canlii_legislation(&code).unwrap(),
        "https://www.canlii.org/en/ca/laws/stat/rsc-1985-c-c-46/latest/rsc-1985-c-c-46.html"
    );
    let french = statute("LRC 1985, ch C-46", "LRC", Some("1985"), "ch C-46");
    assert_eq!(
        canlii_legislation(&french).unwrap(),
        "https://www.canlii.org/en/ca/laws/stat/rsc-1985-c-c-46/latest/rsc-1985-c-c-46.html"
    );
    let annual = statute("SC 2012, c 1", "SC", Some("2012"), "1");
    assert_eq!(
        canlii_legislation(&annual).unwrap(),
        "https://www.canlii.org/en/ca/laws/astat/sc-2012-c-1/latest/sc-2012-c-1.html"
    );
    let sor = regulation("SOR/2002-227", "SOR", Some("2002"), Some("2002-227"), None);
    assert_eq!(
        canlii_legislation(&sor).unwrap(),
        "https://www.canlii.org/en/ca/laws/regu/sor-2002-227/latest/sor-2002-227.html"
    );
    let ontario = regulation("O Reg 191/11", "O Reg", None, Some("191/11"), None);
    assert_eq!(
        canlii_legislation(&ontario).unwrap(),
        "https://www.canlii.org/en/on/laws/regu/o-reg-191-11/latest/o-reg-191-11.html"
    );
    let crc = regulation("CRC, c 870", "CRC", None, None, Some("c 870"));
    assert_eq!(
        canlii_legislation(&crc).unwrap(),
        "https://www.canlii.org/en/ca/laws/regu/crc-c-870/latest/crc-c-870.html"
    );
    let quebec = statute("CQLR c C-12", "CQLR", None, "c C-12");
    assert_eq!(
        canlii_legislation(&quebec).unwrap(),
        "https://www.canlii.org/en/qc/laws/stat/cqlr-c-c-12/latest/cqlr-c-c-12.html"
    );
}

#[test]
fn justice_laws_urls() {
    let code = statute("RSC 1985, c C-46", "RSC", Some("1985"), "C-46");
    assert_eq!(justice_laws(&code, Language::En).unwrap(), "https://laws-lois.justice.gc.ca/eng/acts/C-46/");
    assert_eq!(justice_laws(&code, Language::Fr).unwrap(), "https://laws-lois.justice.gc.ca/fra/lois/C-46/");
    let sor = regulation("SOR/2002-227", "SOR", Some("2002"), Some("227"), None);
    assert_eq!(
        justice_laws(&sor, Language::En).unwrap(),
        "https://laws-lois.justice.gc.ca/eng/regulations/SOR-2002-227/"
    );
    assert_eq!(
        justice_laws(&sor, Language::Fr).unwrap(),
        "https://laws-lois.justice.gc.ca/fra/reglements/DORS-2002-227/"
    );
    let si = regulation("SI/2000-1", "SI", None, Some("2000-1"), None);
    assert_eq!(justice_laws(&si, Language::Fr).unwrap(), "https://laws-lois.justice.gc.ca/fra/reglements/TR-2000-1/");
    let crc = regulation("CRC, c 870", "CRC", None, None, Some("c 870"));
    assert_eq!(
        justice_laws(&crc, Language::En).unwrap(),
        "https://laws-lois.justice.gc.ca/eng/regulations/C.R.C.,_c._870/"
    );
    // Annual statutes and supplements have no id derivable from the citation.
    let annual = statute("SC 2001, c 27", "SC", Some("2001"), "27");
    assert_eq!(justice_laws(&annual, Language::En), None);
    let supplement = statute("RSC 1985, c 1 (5th Supp)", "RSC", Some("1985"), "1 (5th Supp)");
    assert_eq!(justice_laws(&supplement, Language::En), None);
    let old = statute("RSC 1970, c C-34", "RSC", Some("1970"), "C-34");
    assert_eq!(justice_laws(&old, Language::En), None);
}

#[test]
fn legislation_gov_uk_urls() {
    let mut act = statute("Human Rights Act 1998 (UK), c 42", "", Some("1998"), "42");
    act.fields.series = None;
    act.jurisdiction = Some("uk".into());
    assert_eq!(legislation_gov_uk(&act).unwrap(), "https://www.legislation.gov.uk/ukpga/1998/42");
    let mut regnal = act.clone();
    regnal.fields.year = Some("1867".into());
    regnal.fields.regnal = Some("30 & 31 Vict".into());
    regnal.fields.chapter = Some("3".into());
    assert_eq!(legislation_gov_uk(&regnal).unwrap(), "https://www.legislation.gov.uk/ukpga/Vict/30-31/3");
    let mut westminster = regnal.clone();
    westminster.fields.regnal = Some("22 & 23 Geo V".into());
    westminster.fields.chapter = Some("4".into());
    assert_eq!(legislation_gov_uk(&westminster).unwrap(), "https://www.legislation.gov.uk/ukpga/Geo5/22-23/4");
    let mut early = act.clone();
    early.fields.year = Some("1925".into());
    assert_eq!(legislation_gov_uk(&early), None);
    let mut canadian = act.clone();
    canadian.jurisdiction = Some("ca".into());
    assert_eq!(legislation_gov_uk(&canadian), None);
}

#[test]
fn uk_find_case_law() {
    let link = |text: &str| legal_citations::extract(text, &Default::default()).first()
        .and_then(|citation| legal_citations::url::url(citation, Language::En));
    let fcl = |path: &str| Some(format!("https://caselaw.nationalarchives.gov.uk/{path}"));
    assert_eq!(link("[2019] UKSC 5"), fcl("uksc/2019/5"));
    assert_eq!(link("[2020] EWCA Civ 12 at [5]"), fcl("ewca/civ/2020/12"));
    assert_eq!(link("Smith v Jones [2019] EWHC 123 (Ch)"), fcl("ewhc/ch/2019/123"));
    assert_eq!(link("Smith v Jones [2016] EWHC 7 (Mercantile)"), fcl("ewhc/mercantile/2016/7"));
    assert_eq!(link("Brown v Black [2019] UKUT 10 (LC)"), fcl("ukut/lc/2019/10"));
    // EWHC without its division or with an unknown division: abstain; UKHL -> BAILII; EWFC (B) -> TNA.
    assert_eq!(link("[2019] EWHC 123"), None);
    assert_eq!(link("[2019] EWHC 123 (Unknown)"), None);
    assert_eq!(link("[2005] UKHL 1"), Some("https://www.bailii.org/uk/cases/UKHL/2005/1.html".into()));
    assert_eq!(link("[2024] EWFC 1 (B)"), fcl("ewfc/b/2024/1"));
}

#[test]
fn courtlistener_urls() {
    let us = case(0, "410 U.S. 113", 0).reporter(Some("1973"), Some("410"), "U.S.", "113").build();
    assert_eq!(courtlistener(&us).unwrap(), "https://www.courtlistener.com/c/U.S./410/113/");
    let supp = case(0, "5 F.Supp.2d 7", 0).reporter(None, Some("5"), "F.Supp.2d", "7").build();
    assert_eq!(courtlistener(&supp).unwrap(), "https://www.courtlistener.com/c/F.%20Supp.%202d/5/7/");
    let canadian = case(0, "26 DLR (4th) 200", 0).reporter(None, Some("26"), "DLR (4th)", "200").build();
    assert_eq!(courtlistener(&canadian), None);
    let blank = case(0, "600 U.S. ___", 0).reporter(None, Some("600"), "U.S.", "___").build();
    assert_eq!(courtlistener(&blank), None);
}

#[test]
fn encode_component_matches_javascript() {
    assert_eq!(encode_component("a b&c/d?e=f"), "a%20b%26c%2Fd%3Fe%3Df");
    assert_eq!(encode_component("-_.!~*'()"), "-_.!~*'()");
    assert_eq!(encode_component("é"), "%C3%A9");
}

#[test]
fn canlii_citation_key_matches_canlii_printed_citations() {
    use legal_citations::url::canlii_citation_key;
    // A provider's periods and CanLII's McGill spelling fold to one key.
    assert_eq!(canlii_citation_key("R.S.O. 1990, c. H.8"), "rso-1990-c-h.8");
    assert_eq!(canlii_citation_key("RSO 1990, c H.8"), "rso-1990-c-h.8");
    assert_eq!(canlii_citation_key("RRS c T-18.1 Reg 1"), "rrs-c-t-18.1-reg-1");
    assert_eq!(canlii_citation_key("CQLR c C-25.01, r 0.1"), "cqlr-c-c-25.01-r-0.1");
    assert_eq!(canlii_citation_key("SO 2010, c 1, Sch 24"), "so-2010-c-1-sch-24");
    assert_eq!(canlii_citation_key("NWT Reg (Nu) 060-93"), "nwt-reg-nu-060-93");
    assert_eq!(canlii_citation_key("SC 2005, c 11, s 7"), "sc-2005-c-11-s-7");
}

#[test]
fn commonwealth_caselaw_urls() {
    let link = |text: &str| {
        let citations = legal_citations::extract(text, &Default::default());
        legal_citations::url::caselaw(&citations[0])
    };
    assert_eq!(
        link("Love v Commonwealth [2020] HCA 3").as_deref(),
        Some("https://www.austlii.edu.au/cgi-bin/viewdoc/au/cases/cth/HCA/2020/3.html")
    );
    assert_eq!(
        link("Ellis v R [2020] NZSC 89").as_deref(),
        Some("https://www.nzlii.org/nz/cases/NZSC/2020/89.html")
    );
    assert_eq!(
        link("S v Makwanyane [1995] ZACC 3").as_deref(),
        Some("https://www.saflii.org/za/cases/ZACC/1995/3.html")
    );
    assert_eq!(
        link("HKSAR v Lai [2021] HKCFA 3").as_deref(),
        Some("https://www.hklii.hk/en/cases/hkcfa/2021/3")
    );
    assert_eq!(
        link("Smith v Minister [2020] IESC 1").as_deref(),
        Some("https://www.bailii.org/ie/cases/IESC/2020/1.html")
    );
    assert_eq!(
        link("Doe v State [2020] NSWCA 1").as_deref(),
        Some("https://www.austlii.edu.au/cgi-bin/viewdoc/au/cases/nsw/NSWCA/2020/1.html")
    );
    assert_eq!(
        link("Doe v Minister [2020] ZAGPJHC 1").as_deref(),
        Some("https://www.saflii.org/za/cases/ZAGPJHC/2020/1.html")
    );
    assert_eq!(
        text_link("42 U.S.C. § 1983(a)").as_deref(),
        Some("https://www.law.cornell.edu/uscode/text/42/1983")
    );
    assert_eq!(
        text_link("29 C.F.R. § 1910.1200").as_deref(),
        Some("https://www.ecfr.gov/current/title-29/section-1910.1200")
    );
    assert_eq!(
        text_link("Spandeck [2020] SGCA 1").as_deref(),
        Some("https://www.elitigation.sg/gd/s/2020_SGCA_1")
    );
    assert_eq!(
        text_link("Case [2020] SGHC(I) 1").as_deref(),
        Some("https://www.elitigation.sg/gd/s/2020_SGHCI_1")
    );
    assert_eq!(
        text_link("Opinion [2020] CSIH 1").as_deref(),
        Some("https://www.bailii.org/scot/cases/ScotCS/2020/2020_CSIH_1.html")
    );
    assert_eq!(
        text_link("Appeal [2020] NICA 1").as_deref(),
        Some("https://www.bailii.org/nie/cases/NICA/2020/1.html")
    );
    assert_eq!(
        text_link("SI 2020/1").as_deref(),
        Some("https://www.legislation.gov.uk/uksi/2020/1")
    );
    assert_eq!(
        text_link("SSI 2020/1").as_deref(),
        Some("https://www.legislation.gov.uk/ssi/2020/1")
    );
    assert_eq!(
        text_link("Regulation (EU) 2016/679").as_deref(),
        Some("https://eur-lex.europa.eu/eli/reg/2016/679/oj")
    );
    assert_eq!(
        text_link("Directive (EU) 2019/790").as_deref(),
        Some("https://eur-lex.europa.eu/eli/dir/2019/790/oj")
    );
    assert_eq!(
        text_link("ECLI:EU:C:2020:559").as_deref(),
        Some("https://eur-lex.europa.eu/legal-content/EN/TXT/?uri=ecli:ECLI:EU:C:2020:559")
    );
    // Bare Cap. without HK jurisdiction must abstain so other Commonwealth jurisdictions are not mislinked.
    assert_eq!(text_link("Cap. 32"), None);
    let hk_opts = legal_citations::Options {
        jurisdictions: Some(vec!["hk".into()]),
        jurisdiction_priority: vec!["hk".into()],
        ..Default::default()
    };
    let hk_cites = legal_citations::extract("Companies Ordinance (Cap. 32)", &hk_opts);
    assert_eq!(
        hk_cites.iter().find_map(|c| legal_citations::url::url(c, Language::En)).as_deref(),
        Some("https://www.elegislation.gov.hk/hk/cap32")
    );
    // Northern Ireland legislation & Irish Statute Book ELI
    assert_eq!(
        text_link("SI 1996/1919 (N.I. 16)").as_deref(),
        Some("https://www.legislation.gov.uk/nisi/1996/1919")
    );
    assert_eq!(
        text_link("SR 2020/1").as_deref(),
        Some("https://www.legislation.gov.uk/nisr/2020/1")
    );
    assert_eq!(
        text_link("S.I. No. 1/2020").as_deref(),
        Some("https://www.irishstatutebook.ie/eli/2020/si/1/made/en/html")
    );
    // Additional verified deterministic caselaw routes (SG, UK, AU, VU)
    assert_eq!(
        text_link("[2023] SGHC(A) 1").as_deref(),
        Some("https://www.elitigation.sg/gd/s/2023_SGHCA_1")
    );
    assert_eq!(
        text_link("[2024] EWFC B 1").as_deref(),
        Some("https://caselaw.nationalarchives.gov.uk/ewfc/b/2024/1")
    );
    assert_eq!(
        text_link("[2012] FMCA 1").as_deref(),
        Some("https://www.austlii.edu.au/cgi-bin/viewdoc/au/cases/cth/FMCA/2012/1.html")
    );
    assert_eq!(
        text_link("[2025] ARTA 1").as_deref(),
        Some("https://www.austlii.edu.au/cgi-bin/viewdoc/au/cases/cth/ARTA/2025/1.html")
    );
    assert_eq!(
        text_link("[2020] VUCA 40").as_deref(),
        Some("https://www.paclii.org/vu/cases/VUCA/2020/40.html")
    );
    assert_eq!(
        text_link("[2021] VUSC 100").as_deref(),
        Some("https://www.paclii.org/vu/cases/VUSC/2021/100.html")
    );
}
