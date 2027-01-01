use common_law_cite_data as _;
use super::downstream_common::*;
use common_law_cite::key::{key_in, KeyError};
use common_law_cite::{Authority, Citation, Form, Format, PinpointKind};

fn k(c: &Citation) -> Option<String> { key_in(c, registry()) }

#[allow(clippy::type_complexity)]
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

#[test]
fn v2_extract_keys_match_key_in_v1_parity() {
    let opts = common_law_cite::Options { alias_keys: false, ..Default::default() };
    let samples = [
        ("R v Jordan, 2016 SCC 27.", Some("4:neutral:2016:scc:27")),
        ("Smith v Jones, 2004 CanLII 12345 (ON CA).", Some("4:canlii:2004:12345")),
        ("State v Rao, AIR 1998 SC 128.", Some("4:reporter:air-in:air:1998:sc:128")),
        ("Abubakar v INEC, (2004) 5 NWLR (Pt. 865) 1.", Some("4:reporter:nwlr-ng:nwlr:pt-865:1")),
        ("Canadian Charter of Rights and Freedoms, s. 7.", Some("4:statute:ca:-:1982:11")),
        ("Constitution Act, 1867, s. 91.", Some("4:statute:-:-:30-31-vict:3")),
        ("SOR/2002-227, s. 4.", Some("4:regulation:ca:sor:2002:227")),
        ("SI/2020-12.", Some("4:regulation:ca:si:2020:12")),
        ("TR/2020-12.", Some("4:regulation:ca:si:2020:12")),
        ("S.I. 2008/1769, reg. 3.", Some("4:regulation:uk:uksi:2008:1769")),
        ("S.I. 2020/42, reg. 1.", Some("4:regulation:uk:uksi:2020:42")),
        ("S.I. 2020/123, reg. 1.", Some("4:regulation:uk:uksi:2020:123")),
        ("S.I. 2020/1995, reg. 1.", Some("4:regulation:uk:uksi:2020:1995")),
        ("S.R. 2020/123.", Some("4:regulation:uk-ni:nisr:2020:123")),
        ("LI 2016/225.", Some("4:regulation:nz:li:2016:225")),
        ("WSI 2020/123.", Some("4:regulation:uk:wsi:2020:123")),
        ("42 U.S.C. § 1983.", Some("4:code:usc:42:1983")),
        ("R.S.C. 1985, c. C-46.", Some("4:statute:ca:rsc:1985:c-46")),
        ("Republic Act No. 10173, s. 3.", None),
        ("G.R. No. 123456, 2019.", None),
        ("EYB 2008-151766.", Some("4:database:eyb:2008:151766")),
        ("Smith v Jones, [2012] N.S.J. No. 123.", Some("4:database:nsj:2012:123")),
        ("Smith v Jones, [2012] A.J. No. 45.", Some("4:database:aj:2012:45")),
        ("Dupont c Tremblay, [2012] A.C.I. No. 12.", Some("4:database:aci:2012:12")),
        ("Smith v Jones, [2012] T.C.J. No. 9.", Some("4:database:tcj:2012:9")),
        ("Doe v Roe, 2019 U.S. Dist. LEXIS 12345.", Some("4:database:usdistlexis:2019:12345")),
        ("Doe v Roe, (2019) WL 123456.", Some("4:database:wl:2019:123456")),
        ("Tremblay c Roy, 2015 EXP-1234.", Some("4:database:exp:2015:1234")),
        ("Tremblay c Roy, J.E. 2005-1234.", Some("4:database:je:2005:1234")),
        ("Tremblay c Roy, B.E. 2005-1234.", Some("4:database:be:2005:1234")),
        ("See ECLI:EU:C:2020:123.", Some("4:database:ecli:2020:eu-c-2020-123")),
        ("See EU:C:2020:123.", Some("4:database:ecli:2020:eu-c-2020-123")),
        ("30 & 31 Vict, c 3, s. 91.", None),
        ("O. Reg. 191/11, s. 2.", Some("4:regulation:ca-on:oreg:2011:191")),
        ("B.C. Reg. 296/97, s. 5.", Some("4:regulation:ca-bc:bcreg:1997:296")),
        ("DORS/2002-227, art. 4.", Some("4:regulation:ca:sor:2002:227")),
        ("C.R.C., c. 945, s. 2.", Some("4:regulation:ca:crc:-:945")),
        ("RLRQ, c. N-1.1, art. 81.18.", Some("4:statute:ca-qc:cqlr:-:n-1.1")),
        ("S.O. 2006, c. 21, Sched. C, s. 1.", Some("4:statute:ca-on:so:2006:21")),
        ("17 C.F.R. § 240.10b-5.", Some("4:code:cfr:17:240.10b-5")),
        ("Mass. Gen. Laws ch. 1, § 2(a).", Some("4:code:mass-gen-laws:-:2")),
        ("See (2019) 97 Can Bar Rev 1.", Some("4:journal:canbarrev:97:1")),
        ("See 100 Harv. L. Rev. 1234 (1987).", Some("4:journal:harvlrev:100:1234")),
        ("See [2018] CCJ 10 (AJ) and [2018] CCJ 10 (OJ).", None),
        ("See (1979) SCC 612.", None),
        ("See 2010 CML Rev. 47, pp. 1658-1660.", None),
        ("Court File No. T-1234-20 (FC).", Some("4:docket:fc:t-1234-20")),
        ("Smith v Republic, [2019] eKLR.", None),
        ("S.I. No. 234 of 2019.", Some("4:regulation:ie:si:2019:234")),
        ("S.I. No. 234/2019.", Some("4:regulation:ie:si:2019:234")),
    ];
    for (text, expected_first) in samples {
        let cites = common_law_cite::extract(text, &opts);
        assert!(!cites.is_empty(), "expected citation in {text:?}");
        for c in &cites {
            assert_eq!(c.key, key_in(c, registry()), "v2 vs key_in mismatch on {:?} in {text:?}", c.core().text);
        }
        if let Some(exp) = expected_first {
            assert_eq!(cites[0].key.as_deref(), Some(exp), "key mismatch on {text:?}");
        }
    }
    // Verify bare EU:C:2020:123 builds EUR-Lex URL, Quicklaw formats with (QL), MANU keeps court_text,
    // eKLR has no fake year-only key & respects jurisdictions, Irish SI & CRC build real URLs, and ZWSP strips cleanly.
    let ecli = common_law_cite::extract("See EU:C:2020:123.", &opts);
    assert_eq!(common_law_cite::url::url(&ecli[0], common_law_cite::format::Language::En).as_deref(),
        Some("https://eur-lex.europa.eu/legal-content/EN/TXT/?uri=ecli:ECLI:EU:C:2020:123"));
    let ql = common_law_cite::extract("Smith v Jones, [2012] N.S.J. No. 123.", &opts);
    assert!(common_law_cite::format::full(&ql[0], common_law_cite::format::Style::default()).ends_with("(QL)"));
    let manu = common_law_cite::extract("A v B, MANU/SC/0456/2021.", &opts);
    assert_eq!(manu[0].fields.court_text.as_deref(), Some("SC"));
    let eklr = common_law_cite::extract("Smith v Republic, [2019] eKLR.", &opts);
    assert_eq!((eklr[0].key.as_deref(), eklr[0].jurisdiction.as_deref()), (None, Some("ke")));
    assert_eq!(common_law_cite::format::full(&eklr[0], common_law_cite::format::Style::default()), "Smith v Republic, [2019] eKLR");
    let ca_only = common_law_cite::Options { jurisdictions: Some(vec!["ca".into()]), ..opts.clone() };
    assert!(common_law_cite::extract("Smith v Republic, [2019] eKLR.", &ca_only).is_empty());
    for (src, exp_url) in [
        ("S.I. No. 234 of 2019.", "https://www.irishstatutebook.ie/eli/2019/si/234/made/en/html"),
        ("S.I. No. 234/2019.", "https://www.irishstatutebook.ie/eli/2019/si/234/made/en/html"),
        ("S.I. 2008/1769, reg. 3.", "https://www.legislation.gov.uk/uksi/2008/1769"),
        ("S.R. 2020/123.", "https://www.legislation.gov.uk/nisr/2020/123"),
        ("SI/2020-12.", "https://www.canlii.org/en/ca/laws/regu/si-2020-12/latest/si-2020-12.html"),
        ("TR/2020-12.", "https://www.canlii.org/fr/ca/legis/regl/tr-2020-12/derniere/tr-2020-12.html"),
        ("C.R.C., c. 945, s. 2.", "https://www.canlii.org/en/ca/laws/regu/crc-c-945/latest/crc-c-945.html"),
        ("R.R.O. 1990, Reg. 194, r. 21.", "https://www.canlii.org/en/on/laws/regu/rro-1990-reg-194/latest/rro-1990-reg-194.html"),
    ] {
        let cs = common_law_cite::extract(src, &opts);
        assert_eq!(common_law_cite::url::url(&cs[0], common_law_cite::format::Language::En).as_deref(), Some(exp_url), "{src}");
    }
    // Charter jurisdiction, ZA trailing court paren, French TR/reporter language, and HK/NZ instrument_title parity.
    let ch = common_law_cite::extract("Canadian Charter of Rights and Freedoms, s. 7.", &opts);
    assert_eq!(ch[0].jurisdiction.as_deref(), Some("ca"));
    let tr = common_law_cite::extract("TR/2020-12.", &opts);
    assert_eq!((tr[0].jurisdiction.as_deref(), tr[0].language.as_deref()), (Some("ca"), Some("fr")));
    assert_eq!(common_law_cite::url::justice_laws(&tr[0], common_law_cite::format::Language::Fr).as_deref(), Some("https://laws-lois.justice.gc.ca/fra/reglements/TR-2020-12/"));
    let za = common_law_cite::extract("Smith v Minister, 2020 (1) SA 123 (SCA).", &opts);
    assert_eq!(za[0].fields.court_text.as_deref(), Some("SCA"));
    assert_eq!(za[0].court.as_ref().map(|c| c.id.as_str()), Some("zasca"));
    let hk = common_law_cite::extract("In Hong Kong, Basic Law art. 25 and BL art. 26 apply.", &opts);
    assert!(hk.iter().any(|c| c.fields.instrument_title.as_deref() == Some("Basic Law")));
    let nz = common_law_cite::extract("In New Zealand, HCR 1.2 applies.", &opts);
    assert!(nz.iter().any(|c| c.fields.instrument_title.as_deref() == Some("High Court Rules")));
    let zwsp = common_law_cite::extract("See https://example.org/a\u{200b}b.", &opts);
    assert_eq!(zwsp[0].fields.url.as_deref(), Some("https://example.org/ab"));
    // UK Employment Tribunal + US federal docket downstream contracts (legal-structure/features foreign_case).
    for (src, dkt) in [("Smith v Jones Ltd (ET, 2412345/2020).", "2412345/2020"), ("See S/4100123/2019.", "S/4100123/2019")] {
        let et = common_law_cite::extract(src, &opts);
        assert_eq!((et[0].format, et[0].jurisdiction.as_deref(), et[0].fields.docket.as_deref()), (Some(Format::Docket), Some("uk"), Some(dkt)), "{src}");
        assert!(et[0].reasons.iter().any(|r| r == "employment_tribunal_grammar"), "{src}: {:?}", et[0].reasons);
    }
    let us_dkt = common_law_cite::extract("See Case No. 1:21-cv-01234.", &opts);
    assert_eq!((us_dkt[0].format, us_dkt[0].jurisdiction.as_deref(), us_dkt[0].fields.docket.as_deref()), (Some(Format::Docket), Some("us"), Some("1:21-cv-01234")));
    // Borrowed chapter mentions carry `titled_chapter` so `authorities::representative` picks the genuine full citation.
    let doc = "See Income Tax Act, 1985, s. 3. Later: Income Tax Act, R.S.C. 1985, c. 1 (5th Supp.), s. 5.";
    let cs = common_law_cite::extract(doc, &opts);
    assert!(cs.iter().any(|c| c.reasons.iter().any(|r| r == "titled_chapter")), "expected titled_chapter in {:?}", cs.iter().map(|c| (&c.core().text, &c.reasons)).collect::<Vec<_>>());
    let full: Vec<_> = cs.iter().filter(|c| c.form == Form::Full).collect();
    let rep = common_law_cite::authorities::representative(&full).expect("representative");
    assert!(!rep.reasons.iter().any(|r| r == "titled_chapter"));
    // French `Précité` and `préc.` supras resolve cleanly via `v2/lex.rs` -> `reference.rs`.
    for doc in ["1 Dupont c. Tremblay, 2018 QCCA 10.\n2 Dupont, Précité, note 1.", "1 Dupont c. Tremblay, 2018 QCCA 10.\n2 Dupont, préc., note 1."] {
        let fr = common_law_cite::extract(doc, &common_law_cite::Options { resolve: true, ..opts.clone() });
        let sup = fr.iter().find(|c| c.form == Form::Supra).unwrap_or_else(|| panic!("expected Supra in {doc:?}"));
        assert_eq!(sup.antecedent, Some(fr[0].index), "{doc}");
    }
    // Compiled Canadian regulations (RRS/RRQ/RLRQ/CQLR), R.C.S., GOQ gazette, provincial regs, PH statutes, CA court files.
    for (src, exp_key, exp_url) in [
        ("See RRS c A-18.1 Reg 1.", "4:regulation:ca-sk:rrs:-:a-18.1-r-1", Some("https://www.canlii.org/en/sk/laws/regu/rrs-c-a-18.1-reg-1/latest/rrs-c-a-18.1-reg-1.html")),
        ("See RRQ, c C-12, r 1.", "4:regulation:ca-qc:rrq:-:c-12-r-1", Some("https://www.canlii.org/en/qc/laws/regu/rrq-c-c-12-r-1/latest/rrq-c-c-12-r-1.html")),
        ("Voir RLRQ, c. C-12, r. 1.", "4:regulation:ca-qc:cqlr:-:c-12-r-1", Some("https://www.canlii.org/fr/qc/legis/regl/rlrq-c-c-12-r-1/derniere/rlrq-c-c-12-r-1.html")),
        ("See CQLR, c. C-12, r. 1.", "4:regulation:ca-qc:cqlr:-:c-12-r-1", Some("https://www.canlii.org/en/qc/laws/regu/cqlr-c-c-12-r-1/latest/cqlr-c-c-12-r-1.html")),
        ("Criminal Code, R.C.S. 1985, c. C-46.", "4:statute:ca:rsc:1985:c-46", Some("https://www.canlii.org/en/ca/laws/stat/rsc-1985-c-c-46/latest/rsc-1985-c-c-46.html")),
        ("See 1991 GOQ 2, 1447.", "4:regulation:ca-qc:goq:1991:2-1447", Some("https://www.canlii.org/en/qc/laws/regu/1991-goq-2-1447/latest/1991-goq-2-1447.html")),
        ("See 2004 GOQ 2, 2469 [2].", "4:regulation:ca-qc:goq:2004:2-2469-2", Some("https://www.canlii.org/en/qc/laws/regu/2004-goq-2-2469-2/latest/2004-goq-2-2469-2.html")),
        ("See NLR 12/20.", "4:regulation:ca-nl:nlr:2020:12", Some("https://www.canlii.org/en/nl/laws/regu/nlr-12-20/latest/nlr-12-20.html")),
        ("Voir Règl. de l'Ont. 123/99.", "4:regulation:ca-on:oreg:1999:123", Some("https://www.canlii.org/fr/on/legis/regl/regl-de-lont-123-99/derniere/regl-de-lont-123-99.html")),
        ("Under Republic Act No. 9165 and R.A. No. 9165.", "4:statute:ph:ra:-:9165", None),
        ("Under Presidential Decree No. 1529.", "4:statute:ph:pd:-:1529", None),
        ("Under B.P. Blg. 22.", "4:statute:ph:bp:-:22", None),
    ] {
        let cs = common_law_cite::extract(src, &opts);
        assert!(!cs.is_empty(), "empty extract for {src}");
        for c in &cs {
            assert_eq!(c.key.as_deref(), Some(exp_key), "{src} c.key -> {:?}", c.fields);
            assert_eq!(k(c).as_deref(), Some(exp_key), "{src} key_in -> {:?}", c.fields);
            if let Some(u) = exp_url { assert_eq!(common_law_cite::url::canlii_legislation(c).as_deref(), Some(u), "{src}"); }
        }
    }
    let cf = common_law_cite::extract("See Court File No. T-1234-20 and 2020-1234(IT)G.", &opts);
    assert_eq!(cf.len(), 2);
    for c in &cf { assert_eq!((c.format, c.jurisdiction.as_deref()), (Some(Format::Docket), Some("ca")), "{:?}", c.core().text); }
    // Short-year century (89 D.T.C. 5001), Quicklaw `No`, SOQUIJ/MANU/ECLI, French treaties, AIR, Official Gazette, ZA court.text.
    let dtc = common_law_cite::extract("See 89 D.T.C. 5001.", &opts);
    assert_eq!((dtc[0].fields.year.as_deref(), dtc[0].fields.volume.as_deref(), dtc[0].key.as_deref(), k(&dtc[0]).as_deref()),
        (Some("1989"), None, Some("4:reporter:dtc:dtc:1989:5001"), Some("4:reporter:dtc:dtc:1989:5001")));
    let oj = common_law_cite::extract("Smith v Jones, [2005] O.J. No. 1234.", &opts);
    assert_eq!((oj[0].format, oj[0].jurisdiction.as_deref(), oj[0].key.as_deref(), k(&oj[0]).as_deref()),
        (Some(Format::Database), Some("ca"), Some("4:database:oj:2005:1234"), Some("4:database:oj:2005:1234")));
    let eyb = common_law_cite::extract("Voir EYB 2008-151766.", &opts);
    assert_eq!((eyb[0].language.as_deref(), eyb[0].key.as_deref(), k(&eyb[0]).as_deref()),
        (Some("fr"), Some("4:database:eyb:2008:151766"), Some("4:database:eyb:2008:151766")));
    let manu = common_law_cite::extract("See MANU/SC/0123/2020.", &opts);
    assert_eq!(manu[0].jurisdiction.as_deref(), Some("in"));
    let ecli = common_law_cite::extract("See ECLI:EU:C:2020:123.", &opts);
    assert_eq!((ecli[0].jurisdiction.as_deref(), ecli[0].key.as_deref()), (Some("int"), Some("4:database:ecli:2020:eu-c-2020-123")));
    let rtnu = common_law_cite::extract("Voir 1234 RTNU 56.", &opts);
    assert_eq!((rtnu[0].authority, rtnu[0].language.as_deref()), (Authority::Treaty, Some("fr")));
    let air = common_law_cite::extract("See AIR 1998 SC 123.", &opts);
    assert_eq!((air[0].key.as_deref(), k(&air[0]).as_deref()), (Some("4:reporter:air-in:air:1998:sc:123"), Some("4:reporter:air-in:air:1998:sc:123")));
    assert_eq!(za[0].court.as_ref().map(|c| c.text.as_str()), Some("SCA"));
    let og = common_law_cite::extract("See Official Gazette No. 123/2020.", &opts);
    assert!(!og.is_empty(), "expected Official Gazette No. 123/2020 to parse");
    // Parenthetical date (month/day) extraction & Options contract checks (forms, authorities, jurisdictions, Tier::Safest).
    let pd = common_law_cite::extract("Smith v Jones, 123 F.3d 456 (2d Cir. May 14, 2020).", &opts);
    assert_eq!((pd[0].fields.month.as_deref(), pd[0].fields.day.as_deref(), pd[0].fields.year.as_deref()), (Some("May"), Some("14"), Some("2020")));
    let pd2 = common_law_cite::extract("Smith v Jones, [2020] EWCA Civ 1 (14 May 2020).", &opts);
    assert_eq!((pd2[0].fields.month.as_deref(), pd2[0].fields.day.as_deref()), (Some("May"), Some("14")));
    let mixed = "R v Jordan, 2016 SCC 27. Criminal Code, R.S.C. 1985, c. C-46. Ibid. [2020] UKSC 1. [2020] HCA 5.";
    let only_full = common_law_cite::extract(mixed, &common_law_cite::Options { forms: Some(vec![Form::Full]), ..opts.clone() });
    assert!(only_full.iter().all(|c| c.form == Form::Full) && only_full.len() == 4);
    let only_case = common_law_cite::extract(mixed, &common_law_cite::Options { authorities: Some(vec![Authority::Case]), ..opts.clone() });
    assert!(only_case.iter().all(|c| c.authority == Authority::Case) && only_case.len() == 3);
    let only_ca = common_law_cite::extract(mixed, &common_law_cite::Options { jurisdictions: Some(vec!["ca".into()]), ..opts.clone() });
    assert!(only_ca.iter().any(|c| c.core().text == "2016 SCC 27") && !only_ca.iter().any(|c| c.core().text.contains("UKSC") || c.core().text.contains("HCA")));
    let only_us = common_law_cite::extract("347 U.S. 483; 42 U.S.C. § 1983; 2020 CanLII 12345 (SCC); [2020] CanLII 9999; Republic Act No. 9165.", &common_law_cite::Options { jurisdictions: Some(vec!["us".into()]), ..opts.clone() });
    assert!(only_us.iter().any(|c| c.core().text.contains("347 U.S. 483")) && only_us.iter().any(|c| c.core().text.contains("42 U.S.C.")));
    assert!(!only_us.iter().any(|c| c.core().text.contains("CanLII") || c.core().text.contains("Republic Act")));
    // Numberless neutral (`unreported_grammar` -> Format::Docket, no empty number) & ALL-CAPS/ASCII French `PRÉCITÉ`/`precite`.
    let unrep = common_law_cite::extract("Smith v Jones, 2020 ONSC (unreported).", &opts);
    assert_eq!((unrep[0].format, unrep[0].fields.number.as_deref(), unrep[0].court.as_ref().map(|c| c.id.as_str())), (Some(Format::Docket), None, Some("onsc")));
    for doc in ["1 Dupont c. Tremblay, 2018 QCCA 10.\n2 Dupont, PRÉCITÉ, note 1.", "1 Dupont c. Tremblay, 2018 QCCA 10.\n2 Dupont, precite, note 1."] {
        let fr = common_law_cite::extract(doc, &common_law_cite::Options { resolve: true, ..opts.clone() });
        let sup = fr.iter().find(|c| c.form == Form::Supra).unwrap_or_else(|| panic!("expected Supra in {doc:?}"));
        assert_eq!(sup.antecedent, Some(fr[0].index), "{doc}");
    }
    let safest = common_law_cite::extract(mixed, &common_law_cite::Options { detection_tier: common_law_cite::Tier::Safest, ..opts.clone() });
    assert!(safest.iter().any(|c| c.core().text == "2016 SCC 27") && safest.iter().any(|c| c.form == Form::Ibid));
    // OIC / O.C., SOR/98-106 (NT), CRC c 870 / C.R.C., c. 368.1, law publisher parens, 3-link history short-form transfer, Options parity.
    for (src, exp_key, exp_url) in [
        ("See Order in Council 2020-123.", "4:regulation:-:oic:2020:123", None),
        ("See O.C. 123/2020.", "4:regulation:-:oic:2020:123", None),
        ("See SOR/98-106 (NT).", "4:regulation:ca-nt:sornt:-:98-106-nt", Some("https://www.canlii.org/en/nt/laws/regu/sor-98-106-nt/latest/sor-98-106-nt.html")),
        ("See CRC c 870.", "4:regulation:ca:crc:-:870", Some("https://www.canlii.org/en/ca/laws/regu/crc-c-870/latest/crc-c-870.html")),
        ("See C.R.C., c. 368.1.", "4:regulation:ca:crc:-:368.1", Some("https://www.canlii.org/en/ca/laws/regu/crc-c-368.1/latest/crc-c-368.1.html")),
    ] {
        let cs = common_law_cite::extract(src, &opts);
        assert!(!cs.is_empty(), "empty extract for {src}");
        assert_eq!(cs[0].key.as_deref(), Some(exp_key), "{src} c.key -> {:?}", cs[0].fields);
        assert_eq!(k(&cs[0]).as_deref(), Some(exp_key), "{src} key_in -> {:?}", cs[0].fields);
        if let Some(u) = exp_url { assert_eq!(common_law_cite::url::canlii_legislation(&cs[0]).as_deref(), Some(u), "{src}"); }
    }
    let lp = common_law_cite::extract("42 U.S.C. § 1983 (West Supp. 2019); 15 U.S.C. § 1 (West 2020-21).", &opts);
    assert_eq!((lp[0].fields.publisher.as_deref(), lp[0].fields.year.as_deref()), (Some("West Supp."), Some("2019")));
    assert_eq!((lp[1].fields.publisher.as_deref(), lp[1].fields.year.as_deref()), (Some("West"), Some("2020")));
    let hist = common_law_cite::extract("Smith v Jones, 2015 ONCA 1, aff'd 2016 SCC 2, aff'd 2017 SCC 3 [Smith]. See Smith at para 5.", &common_law_cite::Options { resolve: true, ..opts.clone() });
    assert_eq!(hist[0].explicit_short_name.as_deref(), Some("Smith"));
    assert_eq!((hist[1].explicit_short_name.as_deref(), hist[2].explicit_short_name.as_deref()), (None, None));
    assert_eq!(hist[2].extent.text, "2017 SCC 3");
    assert_eq!(hist[3].antecedent, Some(hist[0].index));
    let no_par = common_law_cite::extract("R v Oakes, [1986] 1 SCR 103, 26 DLR (4th) 200.", &common_law_cite::Options { parallel: false, ..opts.clone() });
    assert!(no_par.len() == 2 && no_par.iter().all(|c| c.parallel_group.is_none()));
    let no_res = common_law_cite::extract("R v Jordan, 2016 SCC 27. Ibid.", &common_law_cite::Options { resolve: false, ..opts.clone() });
    assert!(no_res.len() == 2 && no_res[1].antecedent.is_none());
    let early_txt = "See Smith at para 4. Later: Smith v Jones, 2015 ONCA 1 [Smith].";
    let mut sc = common_law_cite::Scratch::new();
    let v_early = common_law_cite::extract_into(early_txt, &common_law_cite::Options { resolve: true, early_references: true, ..opts.clone() }, &mut sc);
    let early = v_early.project_citations();
    assert_eq!((early.len(), early[0].form, early[0].antecedent), (2, Form::Reference, None));
    assert_eq!(v_early.project_authorities(), vec![vec![0, 1]]);
    // Ambiguous interpretations, `is_ambiguous()`, `remove_ambiguous`, reporter & journal `year_runs`, `skip_authority_lists`, `notes: Some(vec![])`.
    let yr_rep = common_law_cite::extract("Smith v. Jones, 12 F. 190 (1950).", &common_law_cite::Options { year_runs: true, ..opts.clone() });
    assert!(yr_rep[0].is_ambiguous() && yr_rep[0].key.is_none() && k(&yr_rep[0]).is_none());
    assert!(yr_rep[0].interpretations.iter().any(|i| i.kind == "reporter" && i.reason == "year_outside_run"));
    assert!(common_law_cite::extract("Smith v. Jones, 12 F. 190 (1950).", &common_law_cite::Options { year_runs: true, remove_ambiguous: true, ..opts.clone() }).is_empty());
    let amb_clr = common_law_cite::extract("Smith v. Jones, 12 CLR 34.", &opts);
    assert!(amb_clr[0].is_ambiguous() && amb_clr[0].interpretations.len() >= 2 && amb_clr[0].key.is_none() && k(&amb_clr[0]).is_none());
    assert!(common_law_cite::extract("Smith v. Jones, 12 CLR 34.", &common_law_cite::Options { remove_ambiguous: true, ..opts.clone() }).is_empty());
    let au_clr = common_law_cite::extract("Smith v. Jones, 12 CLR 34.", &common_law_cite::Options { jurisdiction_priority: vec!["au".into()], ..opts.clone() });
    assert!(!au_clr[0].is_ambiguous() && au_clr[0].key.is_some());
    let ca_clr = common_law_cite::extract("Smith v. Jones, 12 CLR 34.", &common_law_cite::Options { jurisdiction_priority: vec!["ca".into()], ..opts.clone() });
    assert!(!ca_clr[0].is_ambiguous() && ca_clr[0].jurisdiction.as_deref() == Some("ca") && ca_clr[0].key.is_some());
    let yr_j = common_law_cite::extract("See 100 Cal. L. Rev. 123 (1950).", &common_law_cite::Options { year_runs: true, ..opts.clone() });
    assert!(yr_j[0].is_ambiguous() && yr_j[0].key.is_none() && yr_j[0].interpretations.iter().any(|i| i.kind == "journal" && i.reason == "year_outside_run"));
    let ok_j = common_law_cite::extract("See 100 Cal. L. Rev. 123 (1950).", &opts);
    assert!(!ok_j[0].is_ambiguous() && ok_j[0].key.as_deref() == Some("4:journal:callrev:100:123"));
    let toa = "Table of Authorities\nR v Jordan, 2016 SCC 27\n\nI. FACTS\nIn this appeal, the court applied R v Oakes, [1986] 1 SCR 103.";
    let toa_skip = common_law_cite::extract(toa, &common_law_cite::Options { skip_authority_lists: true, ..opts.clone() });
    let toa_keep = common_law_cite::extract(toa, &common_law_cite::Options { skip_authority_lists: false, ..opts.clone() });
    assert!(toa_skip.len() == 1 && toa_skip[0].core().text.contains("SCR"));
    assert!(toa_keep.len() == 2 && toa_keep[0].core().text.contains("SCC"));
    let notes_txt = "1 R v Jordan, 2016 SCC 27.\n2 Smith v Jones, 2018 ONCA 1.\n3 Supra note 1.";
    let no_notes = common_law_cite::extract(notes_txt, &common_law_cite::Options { resolve: true, notes: Some(vec![]), ..opts.clone() });
    let with_notes = common_law_cite::extract(notes_txt, &common_law_cite::Options { resolve: true, ..opts.clone() });
    assert_eq!(with_notes[2].antecedent, Some(with_notes[0].index));
    assert!(no_notes[2].antecedent.is_none(), "explicit empty notes should disable footnote-number resolution");
    let fr_date = common_law_cite::extract("Dupont c. Tremblay, 2020 QCCA 10 (14 févr. 2020).", &opts);
    assert_eq!((fr_date[0].fields.month.as_deref(), fr_date[0].fields.day.as_deref()), (Some("févr."), Some("14")));
    let fr_ord = common_law_cite::extract("Dupont c. Tremblay, 2020 QCCA 10 (1ER JANVIER 2020).", &opts);
    assert_eq!((fr_ord[0].fields.month.as_deref(), fr_ord[0].fields.day.as_deref()), (Some("JANVIER"), Some("1")));
    let fr_unrep = common_law_cite::extract("Dupont c. Tremblay, unreported, QCCA, 1er févr. 2020.", &opts);
    assert_eq!(fr_unrep.len(), 1);
    assert_eq!(fr_unrep[0].fields.year_number, Some(2020));
    let obs = common_law_cite::extract("Smith v. Jones, 10 BCLR 257.", &opts);
    assert_eq!(obs[0].jurisdiction.as_deref(), Some("ca-bc"));
    assert_eq!(obs[0].court.as_ref().map(|c| c.id.as_str()), Some("scc"));
    assert_eq!(obs[0].key.as_deref(), Some("4:reporter:bclr:bclr:10:257"));
    assert_eq!(obs[0].alias.as_ref().map(|a| a.key.as_str()), Some("4:reporter:scr:scr:1979:2:435"));
    let obs_ak = common_law_cite::extract("Smith v. Jones, 10 BCLR 257.", &common_law_cite::Options { alias_keys: true, ..opts.clone() });
    assert_eq!(obs_ak[0].key.as_deref(), Some("4:reporter:scr:scr:1979:2:435"));
    // Single-reporter Canadian observed_alias court inference, series-ordinal journals, and `year_runs` pre-start decision year parity.
    let dlr_obs = common_law_cite::extract("Smith v. Jones, 100 DLR (4th) 167.", &opts);
    assert_eq!(dlr_obs[0].jurisdiction.as_deref(), Some("ca"));
    assert_eq!(dlr_obs[0].court.as_ref().map(|c| c.id.as_str()), Some("scc"));
    assert_eq!(dlr_obs[0].alias.as_ref().map(|a| a.key.as_str()), Some("4:reporter:scr:scr:1993:1:650"));
    for (src, exp_rep, exp_canon, exp_key) in [
        ("See (2036), 12 Alta L Rev (2d) 33.", "Alta L Rev (2d)", "Alta L Rev (2d)", "4:journal:altalrev2d:12:33"),
        ("See 12 Alta. L. Rev. (2d) 33.", "Alta. L. Rev. (2d)", "Alta L Rev (2d)", "4:journal:altalrev2d:12:33"),
        ("See 12 SCLR (2d) 33.", "SCLR (2d)", "SCLR (2d)", "4:journal:sclr2d:12:33"),
        ("See (2036) 12 SCLR (2d) 33.", "SCLR (2d)", "SCLR (2d)", "4:journal:sclr2d:12:33"),
    ] {
        let cs = common_law_cite::extract(src, &opts);
        assert_eq!(cs.len(), 1, "{src}");
        assert_eq!((cs[0].authority, cs[0].fields.reporter.as_deref(), cs[0].fields.reporter_canonical.as_deref(), cs[0].key.as_deref(), k(&cs[0]).as_deref()),
            (Authority::Journal, Some(exp_rep), Some(exp_canon), Some(exp_key), Some(exp_key)), "{src}");
    }
    let pre_start = common_law_cite::extract("Smith v. Jones, 1 F.2d 10 (1923).", &common_law_cite::Options { year_runs: true, ..opts.clone() });
    assert!(!pre_start[0].is_ambiguous() && pre_start[0].key.as_deref() == Some("4:reporter:f:f2d:1:10"));
    let pre_vol_yr = common_law_cite::extract("Smith v. Jones, [1900] 1 WLR 10.", &common_law_cite::Options { year_runs: true, ..opts.clone() });
    assert!(pre_vol_yr[0].is_ambiguous() && pre_vol_yr[0].key.is_none());
    assert!(pre_vol_yr[0].interpretations.iter().any(|i| i.kind == "reporter" && i.reason == "year_outside_run"));
    // Parallel jurisdiction disambiguation resolves ambiguous `CLR` alongside `[2020] HCA 5`, while respecting `year_runs: true`.
    let par_au = common_law_cite::extract("Smith v. Jones, [2020] HCA 5, 12 CLR 34.", &opts);
    assert_eq!(par_au.len(), 2);
    assert!(!par_au[1].is_ambiguous() && par_au[1].jurisdiction.as_deref() == Some("au") && par_au[1].key.as_deref() == Some("4:reporter:clr-au:clr:12:34"));
    let par_yr = common_law_cite::extract("Smith v. Jones, 100 U.S. 1, 12 F. 190 (1950).", &common_law_cite::Options { year_runs: true, ..opts.clone() });
    assert_eq!(par_yr.len(), 2);
    assert!(par_yr[1].is_ambiguous() && par_yr[1].key.is_none());
    // French BookChapter parity (`« ... » dans ..., dir.`), `authorities` treatise title, and `Tier::Safest` code/reg/journal parity.
    let fr_ch = common_law_cite::extract("Marie Tremblay, \u{00ab} Les droits \u{00bb} dans Jean Dupont, dir., Recueil (Montr\u{00e9}al: Yvon Blais, 2019).", &opts);
    assert_eq!(fr_ch.len(), 1);
    assert_eq!(fr_ch[0].authority, Authority::BookChapter);
    let dict = common_law_cite::extract("See Black's Law Dictionary, 11th ed.", &opts);
    let dict_auth = common_law_cite::authorities::authorities(&common_law_cite::authorities::AuthoritiesRequest { citations: dict, authorities: vec![vec![0]] });
    assert_eq!(dict_auth[0].name.as_deref(), Some("Black's Law Dictionary"));
    let safest_full = common_law_cite::extract("42 U.S.C. \u{00a7} 1983; SOR/2002-227; 100 Harv. L. Rev. 1234 (1987); John Doe, Law (Toronto: Press, 2020).", &common_law_cite::Options { detection_tier: common_law_cite::Tier::Safest, ..opts.clone() });
    assert_eq!(safest_full.len(), 3, "safest should keep code, reg, journal and drop book: {:?}", safest_full.iter().map(|c| &c.core().text).collect::<Vec<_>>());
    // Competing neutral vs year-volume reporter (`[1995] FC 10`, `[1995] CF 10`, `2020 FC 10`), parent-jurisdiction priority (`["ca-on"]` -> `"ca"`), and multi-reporter `holds_year` preference.
    let fc_rep = common_law_cite::extract("Smith v. Jones, [1995] FC 10.", &opts);
    assert_eq!((fc_rep[0].format, fc_rep[0].fields.reporter_id.as_deref(), fc_rep[0].key.as_deref()),
        (Some(Format::Reporter), Some("fcr"), Some("4:reporter:fcr:fc:1995:10")));
    let cf_rep = common_law_cite::extract("Dupont c. Tremblay, [1995] CF 10.", &opts);
    assert_eq!((cf_rep[0].format, cf_rep[0].fields.reporter_id.as_deref(), cf_rep[0].language.as_deref(), cf_rep[0].key.as_deref(), k(&cf_rep[0]).as_deref()),
        (Some(Format::Reporter), Some("fcr"), Some("fr"), Some("4:reporter:fcr:fc:1995:10"), Some("4:reporter:fcr:fc:1995:10")));
    let fc_neut = common_law_cite::extract("Smith v. Jones, 2020 FC 10.", &opts);
    assert_eq!((fc_neut[0].format, fc_neut[0].court.as_ref().map(|c| c.id.as_str()), fc_neut[0].key.as_deref()),
        (Some(Format::Neutral), Some("fc"), Some("4:neutral:2020:fc:10")));
    let ca_on_opts = common_law_cite::Options { jurisdiction_priority: vec!["ca-on".to_owned()], ..opts.clone() };
    let parent_prio = common_law_cite::extract("Smith v. Jones, 12 CLR 34.", &ca_on_opts);
    assert!(!parent_prio[0].is_ambiguous() && parent_prio[0].jurisdiction.as_deref() == Some("ca") && parent_prio[0].key.as_deref() == Some("4:reporter:clr:clr:12:34"));
    // Multi-reporter `holds_year` preference overrides `jurisdiction_priority` even with `year_runs: false` (BCR: `bcr` ca-bc 1867-1947 vs `bcr-bd` bd 1981+).
    let yr_old = common_law_cite::extract("Smith v. Jones, 12 BCR 34 (1920).", &common_law_cite::Options { jurisdiction_priority: vec!["bd".to_owned()], ..opts.clone() });
    assert!(!yr_old[0].is_ambiguous() && yr_old[0].fields.reporter_id.as_deref() == Some("bcr") && yr_old[0].jurisdiction.as_deref() == Some("ca-bc"), "{:?}", yr_old[0].key);
    let yr_new = common_law_cite::extract("Smith v. Jones, 12 BCR 34 (1995).", &common_law_cite::Options { jurisdiction_priority: vec!["ca".to_owned()], ..opts.clone() });
    assert!(!yr_new[0].is_ambiguous() && yr_new[0].fields.reporter_id.as_deref() == Some("bcr-bd") && yr_new[0].jurisdiction.as_deref() == Some("bd"), "{:?}", yr_new[0].key);
    // V1 `ref.back` parity: `cited above`, `above-cited`, `[supra]`, `et al., note N`, and French `note N ci-dessus`.
    let res_opts = common_law_cite::Options { resolve: true, ..opts.clone() };
    let ref_doc = "1 R v Jordan, 2016 SCC 27.\n2 Jordan, cited above at para 5.\n3 Jordan, above-cited at para 6.\n4 Jordan [supra] at para 7.";
    let refs = common_law_cite::extract(ref_doc, &res_opts);
    assert_eq!(refs.len(), 4, "{:?}", refs.iter().map(|c| &c.core().text).collect::<Vec<_>>());
    assert_eq!((refs[1].form, refs[1].core().text.as_str(), refs[1].antecedent), (common_law_cite::Form::Supra, "cited above", Some(0)));
    assert_eq!((refs[2].form, refs[2].core().text.as_str(), refs[2].antecedent), (common_law_cite::Form::Supra, "above-cited", Some(0)));
    assert_eq!((refs[3].form, refs[3].core().text.as_str(), refs[3].antecedent), (common_law_cite::Form::Supra, "[supra]", Some(0)));
    let fr_ci = common_law_cite::extract("1 Dupont c. Tremblay, 2020 QCCA 10.\n2 Dupont, note 1 ci-dessus, au para 4.", &res_opts);
    assert_eq!(fr_ci.len(), 2);
    assert_eq!((fr_ci[1].form, fr_ci[1].fields.note, fr_ci[1].language.as_deref(), fr_ci[1].antecedent), (common_law_cite::Form::Supra, Some(1), Some("fr"), Some(0)));
    let et_al = common_law_cite::extract("1 John Smith, Mary Jones & Bob Lee, \"Legal Systems\" (2018) 10 Alta L Rev 1.\n2 Smith et al., note 1 at 5.\n3 Smith et al., supra note 1 at 6.\n4 Smith, supra footnote 1 at 7.\n5 Smith (Footnote 1 above) at 8.\n6 Smith et al., Note 1 at 9.", &res_opts);
    assert_eq!(et_al.len(), 6, "{:?}", et_al.iter().map(|c| &c.core().text).collect::<Vec<_>>());
    assert_eq!((et_al[1].form, et_al[1].core().text.as_str(), et_al[1].fields.note, et_al[1].antecedent), (common_law_cite::Form::Supra, "et al., note 1", Some(1), Some(0)));
    assert_eq!((et_al[2].form, et_al[2].fields.note, et_al[2].antecedent), (common_law_cite::Form::Supra, Some(1), Some(0)));
    assert_eq!((et_al[3].form, et_al[3].fields.note, et_al[3].antecedent), (common_law_cite::Form::Supra, Some(1), Some(0)));
    assert_eq!((et_al[4].form, et_al[4].fields.note, et_al[4].antecedent), (common_law_cite::Form::Supra, Some(1), Some(0)));
    assert_eq!((et_al[5].form, et_al[5].fields.note, et_al[5].antecedent), (common_law_cite::Form::Supra, Some(1), Some(0)));
    // V1 parenthetical source/record, `[Book of Authorities, Tab N]` guard, and `contrasts_with_dated_version` parity.
    let src_p = common_law_cite::extract("Smith v. Jones, 2018 ONCA 1 (WL Can); Doe v. Roe, [2020] UKSC 5 (BAILII); Brown v. Green, 2019 SCC 1 (Transcription of hearing at 3); Black v. White, 2019 SCC 2 (Memorandum of fact and argument of the Appellant at para 3).", &res_opts);
    assert_eq!(src_p.len(), 4);
    assert_eq!(src_p[0].parentheticals[0].kind, common_law_cite::ParentheticalKind::Source);
    assert_eq!(src_p[1].parentheticals[0].kind, common_law_cite::ParentheticalKind::Source);
    assert_eq!(src_p[2].parentheticals[0].kind, common_law_cite::ParentheticalKind::Record);
    assert_eq!(src_p[3].parentheticals[0].kind, common_law_cite::ParentheticalKind::Record);
    let tab_s = common_law_cite::extract("R v Jordan, 2016 SCC 27 [Book of Authorities, Tab 3]; Smith v Jones, 2018 ONCA 1 [Tab 5]; Doe v Roe, 2020 SCC 9 [forthcoming]; Black v White, 2020 SCC 10 [on file with author].", &opts);
    assert!(tab_s.iter().all(|c| c.explicit_short_name.is_none()));
    let remark = common_law_cite::extract("R v Jordan, 2016 SCC 27 (Mr. Moss did not argue).", &opts);
    assert!(remark[0].parentheticals.is_empty(), "author remark paren must not attach: {:?}", remark[0].parentheticals);
    let contrast_ref = common_law_cite::extract("Under the Companies Act 2006, c. 46 (\"Companies Act\"), s. 172, directors owe duties. This differs from s. 1 of the Companies Act, or the Companies Act 2006.", &res_opts);
    let undated_ref = contrast_ref.iter().find(|c| c.form == common_law_cite::Form::Reference && c.core().text.contains("Companies Act")).expect("undated ref");
    assert_eq!(undated_ref.antecedent, None, "contrasts_with_dated_version must abstain on reference");
    let contrast_full = common_law_cite::api::extract(&common_law_cite::api::ExtractRequest { text: "Under the Criminal Code 1985, s. 1, offences apply. This differs from the Criminal Code, or the Criminal Code 1985.".into(), options: res_opts.clone(), ..Default::default() }).unwrap();
    assert_eq!(contrast_full.authorities.len(), 2, "contrasts_with_dated_version must keep undated full cite in separate cluster: {:?}", contrast_full.authorities);
    // Wave S + cutdown regression guards: history relations, 2-letter acronym resolution, docket/neutral/ECLI/bare-prov parity, zero-regex code keys.
    for (phrase, want_rel) in [
        ("Smith v Jones, 2019 ONCA 5, cert. granted 590 U.S. 1 (2020).", "cert_granted"),
        ("Smith v Jones, 2019 ONCA 5, cert. dismissed 590 U.S. 1 (2020).", "cert_dismissed"),
        ("Smith v Jones, 2019 ONCA 5, appeal allowed 2020 SCC 3.", "appeal_allowed"),
        ("Smith v Jones, 2019 ONCA 5, rehearing granted 2020 SCC 3.", "rehearing_granted"),
        ("Smith v Jones, 2019 ONCA 5, reh'g denied 2020 SCC 3.", "rehearing_denied"),
        ("Smith v Jones, 2019 ONCA 5, remanded 2020 SCC 3.", "remanded"),
        ("Smith v Jones, 2019 ONCA 5, abrogated 2020 SCC 3.", "abrogated"),
        ("Smith v Jones, 2019 ONCA 5, superseded 2020 SCC 3.", "superseded"),
        ("Smith v Jones, 2019 ONCA 5, aff'g 2020 SCC 3.", "affirming"),
        ("Smith v Jones, 2019 ONCA 5, modified 2020 SCC 3.", "varied"),
        ("Smith v Jones, 2019 ONCA 5, disapproved 2020 SCC 3.", "disapproved"),
        ("Tremblay c Roy, 2019 QCCA 5, autorisation d'appel à la CSC accordée, 2020 CanLII 99 (CSC).", "leave_granted"),
    ] {
        let cs = common_law_cite::extract(phrase, &res_opts);
        assert_eq!(cs[0].history.first().map(|h| h.relation.as_str()), Some(want_rel), "history relation for {phrase:?}");
    }
    let reg_cases = common_law_cite::extract("Brummer v Minister (CCT 25/09) [2009] ZACC 21; Ezelin v. France, App. No. 11800/85, para. 35; Case C-11/80 Piraiki v Commission EU:C:1985:18; Hop Woo v Intergroup H.C.A. No. 4760/81; ICC Case No 8445; Reg. 135/70.", &opts);
    for want in ["CCT 25/09", "[2009] ZACC 21", "App. No. 11800/85", "EU:C:1985:18", "H.C.A. No. 4760/81", "ICC Case No 8445", "Reg. 135/70"] {
        assert!(reg_cases.iter().any(|c| c.core().text == want), "missing {want:?} in {:?}", reg_cases.iter().map(|c| &c.core().text).collect::<Vec<_>>());
    }
    let bp = common_law_cite::extract("Under the Privacy Act 1988, s. 1, rules apply. Subsection 11(1) relates to the Supreme Court. Sub-Sections (2), (3) and (4) of Section 26 of the Privacy Act govern.", &res_opts);
    assert!(bp.iter().any(|c| c.core().text == "Subsection 11(1)"), "bare provision dropped: {:?}", bp.iter().map(|c| &c.core().text).collect::<Vec<_>>());
    assert!(bp.iter().any(|c| c.pin.as_ref().is_some_and(|p| p.text == "Sub-Sections (2), (3) and (4) of Section 26")), "pin truncated: {:?}", bp.iter().map(|c| c.pin.as_ref().map(|p| &p.text)).collect::<Vec<_>>());
    assert_eq!(common_law_cite::key::key_for_text("26 C.F.R. § 1.401(a)-1(b)(2)").as_deref(), Ok("4:code:cfr:26:1.401-a-1"));
    assert_eq!(common_law_cite::key::key_for_text("42 U.S.C. § 1983(a)").as_deref(), Ok("4:code:usc:42:1983"));
    // 2-letter acronym in `content_words_subset` must not panic.
    let _ = common_law_cite::extract("1 United Kingdom Report (2020) 10 LQR 1.\n2 UK Report, supra note 1 at 5.", &res_opts);
    // Held-out general fixes: ECLI parallel split, Cap. title-conflict non-merge, multi-order docket separation,
    // front-matter `Cases Cited:` cutoff, early FCA neutral, SCOTUS dockets, CHRR slash pages, multi-word Series reporter, and FP guards.
    let ecli_par = common_law_cite::extract("Case C-529/16, EU:C:2017:984, para. 12.", &res_opts);
    assert!(ecli_par.iter().any(|c| c.core().text == "Case C-529/16") && ecli_par.iter().any(|c| c.core().text == "EU:C:2017:984"), "{:?}", ecli_par.iter().map(|c| &c.core().text).collect::<Vec<_>>());
    let cap_sep = common_law_cite::api::extract(&common_law_cite::api::ExtractRequest {
        text: "Under the Traffic Ordinance, Cap. 168, rules applied. Later, the Road Traffic Act [Cap 168 R.E. 2023] replaced it. Section 13 of the Road Traffic Act governs.\n\n1 Cap 168 R.E. 2023.".into(),
        options: res_opts.clone(), ..Default::default()
    }).unwrap();
    let s13 = cap_sep.citations.iter().find(|c| c.core().text.contains("Road Traffic Act") && c.form == Form::Reference).expect("Road Traffic Act ref");
    let s13_tgt = &cap_sep.citations[s13.antecedent.expect("s13 antecedent")];
    assert!(s13_tgt.name.as_ref().is_some_and(|s| s.text.contains("Road Traffic Act")), "merged Traffic Ordinance with Road Traffic Act: {s13_tgt:?}");
    let pil = common_law_cite::api::extract(&common_law_cite::api::ExtractRequest {
        text: "1 Research Foundation v. Union of India, Writ Petition no.657 of 1995, available at https://example.org/case.\n2 Research Foundation v. Union of India, Writ Petition no.657 of 1995, Judgement of 11 September 2007.\n3 Id.\n4 Research Foundation v. Union of India, Writ Petition No.657 of 1995, Order dated 12 April 2003.\n5 Id.".into(),
        options: res_opts.clone(), ..Default::default()
    }).unwrap();
    let ids: Vec<usize> = pil.citations.iter().filter(|c| c.core().text == "Id.").map(|c| c.antecedent.expect("Id antecedent")).collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1], "multi-order PIL dockets must stay in separate clusters: {ids:?}");
    let nsw_hdr = "Citation: [2022] NSWCA 100\nCatchwords: Practice\nCases Cited: Mohareb v State [2021] NSWCA 278\n1 In Mohareb v State [2021] NSWCA 278 the court held.";
    let nsw_c = common_law_cite::extract(nsw_hdr, &opts);
    assert!(nsw_c.iter().any(|c| c.core().text == "[2021] NSWCA 278"), "Cases Cited poisoned body cite: {:?}", nsw_c.iter().map(|c| &c.core().text).collect::<Vec<_>>());
    let extra_cases = common_law_cite::extract("Fasold v Roberts [1997] 439 FCA; No. 24-1287 (U.S. argued Nov. 5, 2025); Trump v. Slaughter, No. 25-332; Blanche v. Perlmutter, No. 25A478; Basi v. CN (1988) 9 C.H.R.R. D/5029; Mariette v. Republic [1966] 4 ALR Malawi Series 119.", &opts);
    for want in ["[1997] 439 FCA", "No. 24-1287 (U.S. argued Nov. 5, 2025)", "No. 25-332", "No. 25A478", "(1988) 9 C.H.R.R. D/5029", "[1966] 4 ALR Malawi Series 119"] {
        assert!(extra_cases.iter().any(|c| c.core().text == want), "missing {want:?} in {:?}", extra_cases.iter().map(|c| &c.core().text).collect::<Vec<_>>());
    }
    let fp_clean = common_law_cite::extract("Our Constitution guarantees rights. Declaration of Competing Interest: none. Book (Dublin: Clarus Press, 2009), chap. 27. Salary cap119. AIR 1965 Punjab 433 (V 52 C 136). Author Name      IUIUJCL Vol 6, Issue 1, 2019.", &opts);
    for bad in ["Our Constitution", "Declaration of Competing Interest", "chap. 27", "cap119", "52 C 136"] {
        assert!(!fp_clean.iter().any(|c| c.core().text.contains(bad)), "unexpected FP {bad:?} in {:?}", fp_clean.iter().map(|c| &c.core().text).collect::<Vec<_>>());
    }
    assert!(!fp_clean.iter().any(|c| c.core().text.contains("Author Name")), "4-space header FP: {:?}", fp_clean.iter().map(|c| &c.core().text).collect::<Vec<_>>());
    // Tribunal docket suffixes, status codes, and independent-numbering division splits (`ONLAT`, `OHSTC`/`TSSTC`, `ONLSTA`/`ONLSTH`, `FPSLREB`/`PSLREB`).
    for (src, want) in [
        ("2026 ONLAT 25-014304/AABS", "4:neutral:2026:onlat:25-014304-aabs"),
        ("2026 ONLAT 25-014275/AABS-R", "4:neutral:2026:onlat:25-014275-aabs-r"),
        ("2026 ONLAT 25-014275/AABS-PI", "4:neutral:2026:onlat:25-014275-aabs-pi"),
        ("2026 ONLAT 17975/MVDA-R", "4:neutral:2026:onlat:17975-mvda-r"),
        ("1994 OHSTC 7", "4:neutral:1994:ohstc:7"),
        ("1994 OHSTC 7(R)", "4:neutral:1994:ohstc:7-r"),
        ("1997 OHSTC 14(FC)", "4:neutral:1997:ohstc:14-fc"),
        ("2010 OHSTC 2(S)(R)", "4:neutral:2010:ohstc:2-s-r"),
        ("2005 OHSTC 5 LETTER", "4:neutral:2005:ohstc:5-letter"),
        ("2005 TSSTC 5 LETTRE", "4:neutral:2005:ohstc:5-letter"),
        ("2017 ONLSTH 15", "4:neutral:2017:onlst:15"),
        ("2017 ONLSTA 15", "4:neutral:2017:onlsta:15"),
        ("2017 PSLREB 1", "4:neutral:2017:pslreb:1"),
        ("2017 CRTEFP 1", "4:neutral:2017:pslreb:1"),
        ("2017 FPSLREB 1", "4:neutral:2017:fpslreb:1"),
        ("2017 CRTESPF 1", "4:neutral:2017:fpslreb:1"),
    ] {
        assert_eq!(common_law_cite::key::key_for_text(src).as_deref(), Ok(want), "key mismatch for {src}");
    }
}
