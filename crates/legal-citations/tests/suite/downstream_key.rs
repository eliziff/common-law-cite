use legal_citations_data as _;
use super::downstream_common::*;
use legal_citations::key::{key_in, KeyError};
use legal_citations::{Authority, Citation, Form, Format, PinpointKind};

fn k(c: &Citation) -> Option<String> { key_in(c, registry()) }

#[derive(serde::Deserialize)]
struct KeyFx {
    neutral: Vec<(String, String, String, String, Option<String>, String)>,
    reporter: Vec<(String, Option<String>, Option<String>, String, String, Option<String>)>,
    database: Vec<[String; 4]>,
    statute: Vec<(String, Option<String>, String, String, Option<String>, String)>,
    regulation: Vec<(String, String, Option<String>, Option<String>, Option<String>, String)>,
    code: Vec<[String; 4]>,
}

#[test]
fn key_fixtures_and_guards() {
    let fx: KeyFx = serde_json::from_str(include_str!("fixtures/key.json")).unwrap();
    for (core, y, s, num, court, exp) in &fx.neutral {
        let mut b = case(0, core, 0).neutral(y, s, num);
        if let Some(id) = court { b = b.court(id); }
        assert_eq!(k(&b.build()).as_deref(), Some(exp.as_str()), "{core}");
    }
    let en = case(0, "2015 SCC 5", 0).neutral("2015", "SCC", "5").build();
    for (y, s, num) in [("2015", "SCC", "6"), ("2015", "ONCA", "5"), ("2016", "SCC", "5")] {
        assert_ne!(k(&en), k(&case(0, "x", 0).neutral(y, s, num).build()));
    }
    assert_eq!(k(&case(0, "2016 SCC 27", 0).neutral("2016", "SCC", "27").build()),
        k(&case(0, "2016 SCC 27", 16).neutral("2016", "SCC", "27").style("R v Jordan")
            .pin(PinpointKind::Paragraph, "12", None).build()));
    for (core, y, v, rep, p, exp) in &fx.reporter {
        assert_eq!(k(&case(0, core, 0).reporter(y.as_deref(), v.as_deref(), rep, p).build()).as_deref(),
            exp.as_deref(), "{core}");
    }
    assert_ne!(k(&case(0, "x", 0).reporter(None, Some("26"), "DLR (3d)", "200").build()),
        k(&case(0, "x", 0).reporter(None, Some("26"), "DLR (4th)", "200").build()));
    let canlii = |core, court: Option<&str>| {
        let mut b = case(0, core, 0).format(Format::CanLii)
            .fields(|f| (f.year, f.number) = (Some("2004".into()), Some("12345".into())));
        if let Some(c) = court { b = b.court(c); }
        b.build()
    };
    assert_eq!((k(&canlii("2004 CanLII 12345 (ON CA)", Some("onca"))).as_deref(), k(&canlii("2004 CanLII 12345", None)).as_deref()),
        (Some("4:canlii:2004:12345"), Some("4:canlii:2004:12345")));
    for [core, rep, num, exp] in &fx.database {
        let c = case(0, core, 0).format(Format::Database)
            .fields(|f| (f.year, f.reporter, f.number) = (Some("2019".into()), Some(rep.into()), Some(num.into()))).build();
        assert_eq!(k(&c).as_deref(), Some(exp.as_str()), "{core}");
    }
    for (core, ser, yr, ch, jur, exp) in &fx.statute {
        let mut c = statute(core, ser.as_deref(), Some(yr), ch);
        if let Some(j) = jur { c.jurisdiction = Some(j.clone()); }
        assert_eq!(k(&c).as_deref(), Some(exp.as_str()), "{core}");
    }
    assert_ne!(k(&statute("a", Some("RSC"), Some("1985"), "C-46")), k(&statute("b", Some("RSC"), Some("1985"), "C-44")));
    assert_ne!(k(&statute("a", Some("SO"), Some("2006"), "21")), k(&statute("b", Some("SC"), Some("2006"), "21")));
    assert_ne!(k(&statute("a", Some("RSC"), Some("1985"), "S-22.6")), k(&statute("b", Some("RSC"), Some("1985"), "S-226")));
    for (core, ser, yr, num, ch, exp) in &fx.regulation {
        assert_eq!(k(&regulation(core, ser, yr.as_deref(), num.as_deref(), ch.as_deref())).as_deref(),
            Some(exp.as_str()), "{core}");
    }
    for [vol, ser, sec, exp] in &fx.code {
        let c = cite(0, Form::Full, Authority::Statute, "x", 0).format(Format::Code)
            .fields(|f| (f.volume, f.series, f.section) = (Some(vol.into()), Some(ser.into()), Some(sec.into()))).build();
        assert_eq!(k(&c).as_deref(), Some(exp.as_str()));
    }
    assert_ne!(k(&cite(0, Form::Full, Authority::Statute, "x", 0).format(Format::Code)
        .fields(|f| (f.volume, f.series, f.section) = (Some("42".into()), Some("U.S.C.".into()), Some("1981".into()))).build()),
        Some("4:code:usc:42:1983".into()));
    let mut sup = case(0, "2015 SCC 5", 0).neutral("2015", "SCC", "5").build();
    sup.form = Form::Supra;
    for c in [sup, cite(0, Form::Full, Authority::Book, "(Toronto: Irwin Law, 2019)", 0).format(Format::Publication).build(),
        case(0, "2015 SCC 5", 0).build(),
        cite(0, Form::Full, Authority::Webpage, "https://example.org", 0).format(Format::Url).build()]
    { assert_eq!(k(&c), None); }
    let docket = |court: Option<&str>| {
        let mut b = case(0, "No 12-345", 0).format(Format::Docket).fields(|f| f.docket = Some("No. 12-345".into()));
        if let Some(c) = court { b = b.court(c); }
        b.build()
    };
    assert_eq!((k(&docket(Some("onca"))).as_deref(), k(&docket(None))), (Some("4:docket:onca:no-12-345"), None));
    assert_eq!(KeyError::Multiple(2).to_string(), "citation must identify one citation form; 2 citations were found");
    assert_eq!(KeyError::NoCitation.to_string(), "no citation was found");
}
