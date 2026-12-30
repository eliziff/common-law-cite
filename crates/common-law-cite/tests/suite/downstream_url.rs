use common_law_cite_data as _;
use super::downstream_common::*;
use common_law_cite::format::Language;
use common_law_cite::url::{
    canlii_case, canlii_citation_key, canlii_legislation, canlii_pdf_url, courtlistener, encode_component,
    is_canlii_url, justice_laws, legislation_gov_uk, source_anchor_within, with_pinpoint,
};
use common_law_cite::{Citation, Format, PinpointKind};

fn link(text: &str) -> Option<String> { ext(text).iter().find_map(|c| common_law_cite::url::url(c, Language::En)) }
fn neutral(y: &str, c: &str, n: &str) -> Citation { case(0, &format!("{y} {c} {n}"), 0).neutral(y, c, n).build() }

#[allow(clippy::type_complexity)]
#[derive(serde::Deserialize)]
struct UrlFx {
    canlii_cases: Vec<[String; 5]>, links: Vec<(String, Option<String>)>, is_canlii: Vec<(String, bool)>,
    canlii_pdf: Vec<(String, Option<String>)>, citation_keys: Vec<[String; 2]>, caselaw: Vec<[String; 2]>,
    anchors: Vec<(String, String, String, Option<String>)>, encode: Vec<[String; 2]>,
    canlii_statutes: Vec<(String, String, Option<String>, String, String)>,
    canlii_regs: Vec<(String, String, Option<String>, Option<String>, Option<String>, String)>,
    justice_laws: Vec<(String, String, String, Option<String>, String, String, Option<String>)>,
    uk_acts: Vec<(String, Option<String>, String, String, Option<String>)>,
    courtlistener: Vec<(String, Option<String>, Option<String>, String, String, Option<String>)>,
}

#[test]
fn url_fixtures_and_pinpoints() {
    let fx: UrlFx = serde_json::from_str(include_str!("fixtures/url.json")).unwrap();
    for [y, code, num, lang, url] in &fx.canlii_cases {
        let l = if lang == "fr" { Language::Fr } else { Language::En };
        assert_eq!(canlii_case(&neutral(y, code, num), l).as_deref(), Some(url.as_str()), "{y} {code} {num}");
    }
    let cit = case(0, "2004 CanLII 12345 (ON CA)", 0).format(Format::CanLii)
        .fields(|f| (f.year, f.number) = (Some("2004".into()), Some("12345".into()))).court("onca").build();
    let mut no_court = cit.clone();
    no_court.court = None;
    assert_eq!(canlii_case(&cit, Language::En).as_deref(),
        Some("https://www.canlii.org/en/on/onca/doc/2004/2004canlii12345/2004canlii12345.html"));
    assert_eq!(canlii_case(&no_court, Language::En), None);
    for (s, exp) in &fx.links { assert_eq!(link(s).as_deref(), exp.as_deref(), "{s}"); }
    for (url, ok) in &fx.is_canlii { assert_eq!(is_canlii_url(url), *ok, "{url}"); }
    for (url, exp) in &fx.canlii_pdf { assert_eq!(canlii_pdf_url(url).as_deref(), exp.as_deref(), "{url}"); }
    for [raw, exp] in &fx.citation_keys { assert_eq!(canlii_citation_key(raw), *exp, "{raw}"); }

    let page = "https://www.canlii.org/en/ca/laws/stat/rsc-1985-c-c-46/latest/rsc-1985-c-c-46.html";
    let dec = "https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html";
    let qc = "https://www.canlii.org/fr/qc/laws/stat/cqlr-c-c-12/latest/cqlr-c-c-12.html";
    for (url_key, kind, val, exp) in &fx.anchors {
        let u = match url_key.as_str() { "dec" => dec, "qc" => qc, _ => page };
        assert_eq!(source_anchor_within(u, kind, val, None).as_deref(), exp.as_deref(), "{kind} {val}");
    }
    let one = case(0, "2016 SCC 27", 0).pin(PinpointKind::Paragraph, "5", None).build();
    let two = case(0, "2016 SCC 27", 0).pin(PinpointKind::Paragraph, "5", None)
        .pin(PinpointKind::Paragraph, "9", None).build();
    let rng = case(0, "2016 SCC 27", 0).pin(PinpointKind::Paragraph, "5", Some("9")).build();
    assert_eq!((with_pinpoint(dec, &one), with_pinpoint(dec, &two), with_pinpoint(dec, &rng)),
        (format!("{dec}#par5"), dec.into(), dec.into()));
    for [raw, exp] in &fx.encode { assert_eq!(encode_component(raw), *exp); }
    for (core, ser, yr, ch, exp) in &fx.canlii_statutes {
        assert_eq!(canlii_legislation(&statute(core, Some(ser), yr.as_deref(), ch)).as_deref(), Some(exp.as_str()));
    }
    for (core, ser, yr, num, ch, exp) in &fx.canlii_regs {
        let c = regulation(core, ser, yr.as_deref(), num.as_deref(), ch.as_deref());
        assert_eq!(canlii_legislation(&c).as_deref(), Some(exp.as_str()));
    }
    for (kind, core, ser, yr, val, lang, exp) in &fx.justice_laws {
        let c = if kind == "stat" { statute(core, Some(ser), yr.as_deref(), val) }
            else if ser == "CRC" { regulation(core, ser, yr.as_deref(), None, Some(val)) }
            else { regulation(core, ser, yr.as_deref(), Some(val), None) };
        let l = if lang == "fr" { Language::Fr } else { Language::En };
        assert_eq!(justice_laws(&c, l).as_deref(), exp.as_deref(), "{core}");
    }
    for (yr, regnal, ch, jur, exp) in &fx.uk_acts {
        let mut c = statute("Act", None, Some(yr), ch);
        c.fields.regnal = regnal.clone();
        c.jurisdiction = Some(jur.clone());
        assert_eq!(legislation_gov_uk(&c).as_deref(), exp.as_deref());
    }
    for (core, yr, vol, rep, pg, exp) in &fx.courtlistener {
        assert_eq!(courtlistener(&case(0, core, 0).reporter(yr.as_deref(), vol.as_deref(), rep, pg).build()).as_deref(),
            exp.as_deref(), "{core}");
    }
    for [sample, exp] in &fx.caselaw {
        assert_eq!(common_law_cite::url::caselaw(&ext(sample)[0]).as_deref(), Some(exp.as_str()), "{sample}");
    }
    let hk = ext_api("hk", "Companies Ordinance (Cap. 32)", common_law_cite::Tier::Safe, true).citations;
    assert_eq!(hk.iter().find_map(|c| common_law_cite::url::url(c, Language::En)).as_deref(),
        Some("https://www.elegislation.gov.hk/hk/cap32"));
}
