//! Fast, zero-dependency legal citator index, evidence-gated alias discoverer, and work-extents
//! harvester for [`common_law_cite`].
//!
//! Streams documents across CPU threads using reusable per-thread [`common_law_cite::Scratch`]
//! arenas and zero-copy [`common_law_cite::ResolvedView`]s:
//! - [`CitatorBuilder`] / [`Citator`]: compact binary `.cites` index for sub-millisecond `noteup`,
//!   `metrics`, `parallels`, `co_cited`, and `top_authorities` queries.
//! - [`AliasDiscoverer`]: evidence-gated parallel-citation alias discovery (pure structural keys,
//!   one-per-series slots, province/Supreme Court/year/conflict/kept-apart gates).
//! - [`ExtentsHarvester`] / [`harvest_corpus`]: harvests decision paragraph counts, volume-bounded
//!   reporter/journal page extents, and statute section ranges into `common_law_cite::extents::register` packs.

mod aliases;
mod build;
mod extents;
mod format;
pub mod ingest;
mod query;

pub use aliases::{
    audit_alias_map, find_pava_outliers, is_valid_alias_key, key_canonical_rank,
    merge_alias_groups, AliasConflict, AliasDiscoverer, AliasLedger, AliasOptions, AliasReport,
    AliasStats, DenseExtents, DiscoveredAlias, PairEvidence,
};
pub use build::{BuildOptions, BuildStats, CitatorBuilder, DocInput, DocSource};
pub use extents::{
    estimate_paragraphs, estimate_sections, harvest_corpus, ExtentMode, ExtentOptions,
    ExtentsHarvester, ExtentsReport, ExtentsStats,
};
pub use query::{
    AuthorityMetrics, Citator, CitatorStats, CoCited, NoteUpDoc, NoteUpMention, NoteUpQuery,
    NoteUpResult, PinpointHit, SignalFilter, SortOrder, TopAuthority,
};

use std::fmt;

#[derive(Debug)]
pub enum CitatorError {
    Io(std::io::Error),
    Format(String),
}

impl fmt::Display for CitatorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Format(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for CitatorError {}

impl From<std::io::Error> for CitatorError {
    fn from(err: std::io::Error) -> Self { Self::Io(err) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common_law_cite::{Authority, PinpointKind, SignalKind};
    use common_law_cite_data as _;

    #[test]
    fn build_noteup_parallels_signals_and_cocited_roundtrip() {
        let docs = vec![
            DocInput {
                id: "case-1".into(),
                citation: Some("2020 ONCA 100".into()),
                title: Some("Alpha v. Beta".into()),
                court: Some("ONCA".into()),
                date: Some("2020-05-12".into()),
                own_citations: vec!["2020 ONCA 100".into()],
                text: "See R. v. Jordan, 2016 SCC 27, [2016] 1 S.C.R. 631 at paras. 46-48 [Jordan]. Also consider Canada (Minister of Citizenship and Immigration) v. Vavilov, 2019 SCC 65, and Smith v. Jones, 2021 ONCA 412, 155 O.R. (3d) 1. Later, Jordan at para. 49. Self cite: 2020 ONCA 100.".into(),
                ..DocInput::default()
            },
            DocInput {
                id: "case-2".into(),
                citation: Some("2022 BCCA 50".into()),
                title: Some("Gamma v. Delta".into()),
                court: Some("BCCA".into()),
                date: Some("2022-11-01".into()),
                own_citations: vec!["2022 BCCA 50".into()],
                text: "Contra [2016] 1 S.C.R. 631 at para. 46. Distinguishing Vavilov, 2019 SCC 65. Followed 155 O.R. (3d) 1. Under Criminal Code, R.S.C. 1985, c. C-46, s. 718.2.".into(),
                ..DocInput::default()
            },
        ];

        let tmp = std::env::temp_dir().join("clc_citator_unit_test.cites");
        let (citator, stats) = CitatorBuilder::build_and_open(&tmp, &BuildOptions::default(), docs).expect("build");
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(stats.docs, 2);
        assert_eq!(stats.self_citations_skipped, 1);
        assert!(stats.parallel_groups >= 2, "expected Jordan + ONCA/OR parallel groups, got {stats:?}");

        // Parallel discovery: both built-in alias (Jordan) AND corpus-discovered non-aliased parallel (2021 ONCA 412 <-> 155 O.R. (3d) 1)!
        let pars = citator.parallels("2016 SCC 27");
        assert!(pars.contains(&"4:neutral:2016:scc:27".to_owned()), "pars={pars:?}");
        assert!(pars.contains(&"4:reporter:scr:scr:2016:1:631".to_owned()), "pars={pars:?}");
        let onca_pars = citator.parallels("2021 ONCA 412");
        assert!(onca_pars.contains(&"4:neutral:2021:onca:412".to_owned()), "onca_pars={onca_pars:?}");
        assert!(onca_pars.iter().any(|k| k.contains(":155:1")), "onca_pars={onca_pars:?}");
        let onca_noteup = citator.noteup("2021 ONCA 412", &NoteUpQuery::default());
        assert_eq!(onca_noteup.total_docs, 2, "expected case-2 found via corpus-discovered 155 O.R. (3d) 1 link");
        assert_eq!(citator.doc_own_keys("case-1").as_deref(), Some(&["4:neutral:2020:onca:100".to_owned()][..]));

        let res = citator.noteup("2016 SCC 27", &NoteUpQuery::default());
        assert_eq!(res.total_docs, 2, "expected both cases via parallel link, got {res:?}");
        assert_eq!(res.docs[0].doc_id, "case-2"); // newest first
        assert_eq!(res.docs[1].doc_id, "case-1");

        // Negative signal filter picks up `Contra [2016] 1 S.C.R. 631` in case-2!
        let neg = citator.noteup("2016 SCC 27", &NoteUpQuery { signal: SignalFilter::Negative, ..Default::default() });
        assert_eq!(neg.total_docs, 1);
        assert_eq!(neg.docs[0].doc_id, "case-2");
        assert_eq!(neg.docs[0].mentions[0].signal, SignalKind::Contra);

        // Pinpoint range filter (`47` falls inside `46-48`)!
        let pin = citator.noteup("2016 SCC 27", &NoteUpQuery {
            pinpoint: Some("47".into()),
            pinpoint_kind: Some(PinpointKind::Paragraph),
            ..Default::default()
        });
        assert_eq!(pin.total_docs, 1);
        assert_eq!(pin.docs[0].doc_id, "case-1");

        // Co-cited authorities for Jordan should surface Vavilov (shared across both cases).
        let co = citator.co_cited("2016 SCC 27", Some(Authority::Case), 5);
        assert_eq!(co.first().map(|c| c.key.as_str()), Some("4:neutral:2019:scc:65"));
        assert_eq!(co[0].shared_docs, 2);

        // Metrics include both parallels + negative count + date span.
        let m = citator.metrics("2016 SCC 27", true).expect("metrics");
        assert_eq!(m.citing_docs, 2);
        assert_eq!(m.negative_mentions, 1);
        assert_eq!(m.earliest_date.as_deref(), Some("2020-05-12"));
        assert_eq!(m.latest_date.as_deref(), Some("2022-11-01"));

        // Top statutes includes Criminal Code.
        let top_leg = citator.top_authorities(Some(Authority::Statute), 5);
        assert!(top_leg.iter().any(|t| t.key.contains("c-46")), "top_leg={top_leg:?}");
    }

    #[test]
    fn ocr_typos_and_non_parallel_same_style_clusters_do_not_pollute_parallels() {
        let docs = vec![
            DocInput {
                id: "typo-doc".into(),
                court: Some("FC".into()),
                text: "Canada (Minister of Citizenship and Immigration) v Vavilov, 2019 SCC 65, [2019] 4 S.C.R. 653. Later: Canada (Minister of Citizenship and Immigration) v Vavilov, 2019 SCC 69. Also R. v. Jordan, 2016 SCC 27, [2016] 1 S.C.R. 631; and in another paragraph R. v. Jordan, [2016] 1 S.C.R. 63.".into(),
                ..DocInput::default()
            },
        ];
        let tmp = std::env::temp_dir().join("clc_citator_typo_test.cites");
        let (citator, _) = CitatorBuilder::build_and_open(&tmp, &BuildOptions::default(), docs).expect("build");
        let _ = std::fs::remove_file(&tmp);

        let vav = citator.parallels("2019 SCC 65");
        assert!(!vav.contains(&"4:neutral:2019:scc:69".to_owned()), "non-parallel typo merged into Vavilov: {vav:?}");
        let jor = citator.parallels("2016 SCC 27");
        assert!(!jor.contains(&"4:reporter:scr:scr:2016:1:63".to_owned()), "OCR typo leaked into Jordan parallels: {jor:?}");
    }

    #[test]
    fn alias_discovery_enforces_all_gates() {
        let docs = vec![
            // Two decisions supporting genuine parallels + bilingual CarswellNat pair, plus one-off SCR typo & bad province/SCC leaks.
            DocInput {
                id: "d1".into(),
                court: Some("ONCA".into()),
                source: DocSource::Decision,
                text: concat!(
                    "See Smith v. Jones, 2021 ONCA 412, 155 O.R. (3d) 1. ",
                    "See R. v. Jordan, 2016 SCC 27, [2016] 1 S.C.R. 631. ",
                    "Also typo: R. v. Jordan, 2016 SCC 27, [2016] 1 S.C.R. 63. ",
                    "See Vavilov, 2019 SCC 65, [2019] 4 S.C.R. 653, 2019 CarswellNat 7883, 2019 CarswellNat 7884. ",
                    "Bad SCC+FCJ: 2008 SCC 9, [2008] F.C.J. No. 9, [2008] O.J. No. 99. ",
                    "Bad cross-province: 28 O.R. (2d) 412, 25 A.R. 206. ",
                    "Conflict A: 2011 ONSC 6784, 20 C.P.C. (7th) 412. ",
                    "Conflict B: 2012 ABQB 640, 20 C.P.C. (7th) 412. ",
                    "Kept apart pair: 2018 SCC 52, 430 D.L.R. (4th) 315."
                ).into(),
                ..DocInput::default()
            },
            DocInput {
                id: "d2".into(),
                court: Some("BCCA".into()),
                source: DocSource::Decision,
                text: concat!(
                    "Followed Smith v. Jones, 2021 ONCA 412, 155 O.R. (3d) 1. ",
                    "Applied R. v. Jordan, 2016 SCC 27, [2016] 1 S.C.R. 631. ",
                    "See Vavilov, 2019 SCC 65, [2019] 4 S.C.R. 653, 2019 CarswellNat 7883, 2019 CarswellNat 7884. ",
                    "Bad SCC+FCJ repeated: 2008 SCC 9, [2008] F.C.J. No. 9, [2008] O.J. No. 99. ",
                    "Bad cross-province repeated: 28 O.R. (2d) 412, 25 A.R. 206. ",
                    "Conflict A repeated: 2011 ONSC 6784, 20 C.P.C. (7th) 412. ",
                    "Conflict B repeated: 2012 ABQB 640, 20 C.P.C. (7th) 412. ",
                    "Kept apart pair repeated: 2018 SCC 52, 430 D.L.R. (4th) 315."
                ).into(),
                ..DocInput::default()
            },
            // OCR-only journal pair (must be skipped when `require_non_ocr` is true).
            DocInput {
                id: "j1".into(),
                court: Some("ONCA".into()),
                source: DocSource::JournalOcr,
                text: "See 2017 ONCA 88, 136 O.R. (3d) 200.".into(),
                ..DocInput::default()
            },
            DocInput {
                id: "j2".into(),
                court: Some("ONCA".into()),
                source: DocSource::JournalOcr,
                text: "See 2017 ONCA 88, 136 O.R. (3d) 200.".into(),
                ..DocInput::default()
            },
        ];

        let mut ledger = AliasLedger::builtin();
        ledger.kept_apart.push(("4:neutral:2018:scc:52".into(), "4:reporter:dlr:dlr4th:430:315".into()));
        let opts = AliasOptions { ledger, ..AliasOptions::default() };
        let report = AliasDiscoverer::discover(&opts, docs, |_, _| {}).expect("discover");

        // Genuine parallels discovered cleanly.
        assert_eq!(report.targets.get("4:reporter:or:or3d:155:1").map(|t| t.key.as_str()), Some("4:neutral:2021:onca:412"));
        assert_eq!(report.targets.get("4:reporter:scr:scr:2016:1:631").map(|t| t.key.as_str()), Some("4:neutral:2016:scc:27"));
        // Bilingual consecutive CarswellNat EN/FR pair both accepted!
        assert_eq!(report.targets.get("4:database:carswellnat:2019:7883").map(|t| t.key.as_str()), Some("4:neutral:2019:scc:65"));
        assert_eq!(report.targets.get("4:database:carswellnat:2019:7884").map(|t| t.key.as_str()), Some("4:neutral:2019:scc:65"));
        // One-off SCR typo blocked.
        assert!(!report.targets.contains_key("4:reporter:scr:scr:2016:1:63"));
        // Supreme Court + FCJ / OJ Quicklaw blocked.
        assert!(!report.targets.contains_key("4:database:fcj:2008:9"));
        assert!(!report.targets.contains_key("4:database:oj:2008:99"));
        // Cross-province ON vs AB blocked.
        assert!(!report.targets.contains_key("4:reporter:ar:ar:25:206"));
        assert!(!report.targets.contains_key("4:reporter:or:or2d:28:412"));
        // Competing anchor conflict excluded and audited!
        assert!(!report.targets.contains_key("4:reporter:cpc:cpc7th:20:412"));
        assert!(report.conflicts.iter().any(|c| c.key == "4:reporter:cpc:cpc7th:20:412"), "conflicts={:?}", report.conflicts);
        // Kept-apart pair refused.
        assert!(!report.targets.contains_key("4:reporter:dlr:dlr4th:430:315"));
        // OCR-only journal pair skipped by default `require_non_ocr: true`.
        assert!(!report.targets.contains_key("4:reporter:or:or3d:136:200"));
        assert!(report.stats.rejected_supreme >= 1);
        assert!(report.stats.rejected_province >= 1);
        assert!(report.stats.rejected_kept_apart >= 1);
    }

    #[test]
    fn extents_harvester_builds_and_registers_n_v_s_pack() {
        let mut dec1_text = String::new();
        for i in 1..=42 {
            dec1_text.push_str(&format!("[{i}] Paragraph {i} of the decision.\n"));
        }
        dec1_text.push_str("See Smith v. Jones, 155 O.R. (3d) 55 at 60-65 [Smith]. Later, Smith at 70.");
        let mut dec2_text = String::new();
        for i in 1..=15 {
            dec2_text.push_str(&format!("[{i}] Paragraph {i}.\n"));
        }
        dec2_text.push_str("See 155 O.R. (3d) 55 at 62 and 155 O.R. (3d) 120 at 125.");

        let docs = vec![
            DocInput {
                id: "dec-1".into(),
                citation: Some("2021 ONCA 412".into()),
                court: Some("ONCA".into()),
                source: DocSource::Decision,
                own_citations: vec!["2021 ONCA 412".into(), "155 O.R. (3d) 1".into()],
                text: dec1_text,
                ..DocInput::default()
            },
            DocInput {
                id: "dec-2".into(),
                citation: Some("2021 ONCA 413".into()),
                court: Some("ONCA".into()),
                source: DocSource::Decision,
                own_citations: vec!["2021 ONCA 413".into()],
                text: dec2_text,
                ..DocInput::default()
            },
            DocInput {
                id: "dec-3".into(),
                citation: Some("2021 ONCA 414".into()),
                court: Some("ONCA".into()),
                source: DocSource::Decision,
                own_citations: vec!["2021 ONCA 414".into()],
                text: "See 155 O.R. (3d) 120 at 130.".into(),
                ..DocInput::default()
            },
            DocInput {
                id: "law-1".into(),
                citation: Some("R.S.C. 1985, c. C-46".into()),
                source: DocSource::Statute,
                section_low: Some(1),
                section_high: Some(849),
                text: "1 Short title.".into(),
                ..DocInput::default()
            },
        ];

        let (aliases, extents) = harvest_corpus(&AliasOptions::default(), &ExtentOptions::default(), docs, |_, _| {}).expect("harvest");
        // Single-pass harvest yields neutral paragraphs (`N`), bounded reporter volume (`V`), and statute sections (`S`)!
        assert!(extents.pack.contains("N\tonca\t2021\t412:42,1:15"), "pack:\n{}", extents.pack);
        assert!(extents.pack.contains("V\treporter:or:or3d:155\t1:53:42,54:64"), "pack:\n{}", extents.pack);
        assert!(extents.pack.contains("S\tstatute:ca:rsc:1985:c-46\t1:849"), "pack:\n{}", extents.pack);
        assert_eq!(aliases.targets.get("4:reporter:or:or3d:155:1").map(|t| t.key.as_str()), Some("4:neutral:2021:onca:412"));

        // Register directly into core `common_law_cite::register_extents`!
        common_law_cite::register_extents(&extents.pack);
    }

    #[test]
    fn systemic_gates_and_ledger_block_all_forensic_classes() {
        // 1. Parser fixes: `[YYYY] V F.C.R. PAGE` is a reporter (not `4:neutral:YYYY:fc:V`),
        //    pageless `[YYYY] V F.C.` produces no fake neutral, and OR/CrAppR/TLR keep their years.
        let opts_ca = common_law_cite::Options {
            alias_keys: false,
            jurisdiction_priority: vec!["ca".into()],
            ..Default::default()
        };
        let fcr = common_law_cite::extract("See [2004] 2 F.C.R. 459 and [2004] 2 F.C. and [2014] 4 F.C.R. 766.", &opts_ca);
        let keys: Vec<&str> = fcr.iter().filter_map(|c| c.key.as_deref()).collect();
        assert!(keys.contains(&"4:reporter:fcr:fcr:2004:2:459"), "keys={keys:?}");
        assert!(keys.contains(&"4:reporter:fcr:fcr:2014:4:766"), "keys={keys:?}");
        assert!(!keys.iter().any(|k| k.starts_with("4:neutral:")), "fake FC neutral emitted: {keys:?}");

        let opts_uk = common_law_cite::Options {
            alias_keys: false,
            jurisdiction_priority: vec!["uk".into()],
            ..Default::default()
        };
        let yv = common_law_cite::extract("[1963] 1 O.R. 24; [1969] 1 O.R. 24; [1996] 1 Cr App R 12; [1951] 1 T.L.R. 101.", &opts_uk);
        let yv_keys: Vec<&str> = yv.iter().filter_map(|c| c.key.as_deref()).collect();
        assert!(yv_keys.contains(&"4:reporter:or:or:1963:1:24"), "yv_keys={yv_keys:?}");
        assert!(yv_keys.contains(&"4:reporter:or:or:1969:1:24"), "yv_keys={yv_keys:?}");
        assert!(yv_keys.contains(&"4:reporter:crappr:crappr:1996:1:12"), "yv_keys={yv_keys:?}");
        assert!(yv_keys.contains(&"4:reporter:tlr:tlr:1951:1:101"), "yv_keys={yv_keys:?}");

        // 2. Direct hygiene checks (`is_valid_alias_key`).
        for bad in [
            "4:neutral:2012:oncs:10",             // unregistered typo neutral court
            "4:neutral:2010:canlii:55",           // database parsed as neutral
            "4:reporter:dlr:dlr5th:466:581",      // non-existent D.L.R. (5th)
            "4:reporter:fcr:fc:2003:2003:972",    // 7-part dup year == vol
            "4:reporter:fcr:fc:2005:1701",        // 6-part fcr:fc >= 1974 neutral leak
            "4:reporter:wlr:wlr:1948:4:321",      // impossible WLR gap era 1917-1952
            "4:reporter:ftr:ftr:2006:202",        // year in volume slot on sequential reporter
            "4:reporter:bclr:bclr4th:223:271",    // closed-series ceiling (bclr4th <= 100)
            "4:reporter:or:or2d:123:536",         // closed-series ceiling (or2d <= 75)
            "4:reporter:olr:olr:146:193",         // closed-series ceiling (olr <= 66)
            "4:reporter:or:or3d:106:2011",        // bound print page >= 1500
            "4:reporter:ccc:ccc3d:387:5092",      // bound print page >= 1500
            "4:reporter:nsr:nsr2d:341:164l",      // OCR trailing letter
            "4:reporter:wlr:wlr:1977:3:319-320",  // page range in canonical key
            "4:database:scj:2001:2279",           // impossible SCJ serial > 200
            "4:database:scj:1994:439",            // impossible SCJ serial > 200
            "4:database:fcj:2009:8844",           // impossible FCJ serial > 3000
            "4:neutral:2017:scc:801",             // impossible SCC serial > 200 (INSC)
            "4:reporter:fcr:fcr:2008:477",        // 6-part fcr:fcr >= 1974 dropped vol
            "4:reporter:fcr:fcr:2006:289:196",    // FTR vol > 4 in 7-part FCR
            "4:reporter:scr:scr:2017:10:569",     // vol > 4 in 7-part SCR
            "4:reporter:scr:scr:1937:3:341",      // vol >= 2 in single-vol SCR year 1937
            "4:reporter:scr:scr:2001:35",         // 6-part dropped vol in post-1974 SCR
            "4:reporter:oac:oac:291:1481",        // tight bound print page >= 1000
            "4:reporter:us:us:582:2017",          // US Reports page >= 2000
            "4:reporter:immlr:immlr3d:461:19",    // closed-series ceiling (immlr3d <= 100)
            "4:reporter:aller:aller:1933:144",    // All ER before 1936 start
        ] {
            assert!(!is_valid_alias_key(bad), "expected hygiene reject for {bad}");
        }
        // Legitimate keys MUST remain valid (open series `dlr4th` vol 511, `dtc` SCC, `sc-scot` dup year, `acws` 2023).
        for good in [
            "4:reporter:dlr:dlr4th:511:1",
            "4:reporter:ccc:ccc3d:457:10",
            "4:reporter:dtc:dtc:2005:5523",
            "4:reporter:sc-scot:sc:2018:2018:406",
            "4:reporter:acws:acws:2023:120",
            "4:reporter:chrr:chrr:9:d-5029",
            "4:reporter:dlr:dlr:1955:5:1",
            "4:database:scj:2020:101",
            "4:reporter:acws:acws3d:343:10",
        ] {
            assert!(is_valid_alias_key(good), "unexpected hygiene reject for {good}");
        }

        // 3. `audit_alias_map`: court-level matrix, DTC rescue, OCR swaps, cross-QL, ledger typos, and DenseExtents!
        let ledger = AliasLedger::builtin();
        let mut extents_pack = String::from(
            "V\treporter:ftr:ftr:211\t10:15,20:15,20:15,20:15,20:15,20:15,20:15,20:15,20:15,20:15,20:15\nN\tonca\t2014\t",
        );
        for i in 0..50 {
            if i > 0 { extents_pack.push(','); }
            extents_pack.push_str("18:10");
        }
        extents_pack.push('\n');
        let dense = DenseExtents::parse(&extents_pack);
        let edges = vec![
            // Rescued legitimate SCC tax DTC + legitimate Tsilhqot'in SCR + legitimate OAC Divisional Court ONSC!
            ("4:reporter:dtc:dtc:2005:5523".into(), "4:neutral:2005:scc:54".into()),
            ("4:reporter:scr:scr:2014:2:257".into(), "4:neutral:2014:scc:44".into()),
            ("4:reporter:oac:oac:200:10".into(), "4:neutral:2005:onsc:100".into()),
            // Legitimate CanLII mirror of UK House of Lords (no SUPREME flag!)
            ("4:canlii:1932:536".into(), "4:neutral:1932:ukhl:100".into()),
            // Corrupted upstream A2AJ SCR anchor blocked by ledger!
            ("4:reporter:scr:scr:2014:2:7".into(), "4:neutral:2014:scc:44".into()),
            // SCR vs UKPC/A.C./App. Cas. must never merge (distinct decisions)!
            ("4:reporter:scr:scr:48:260".into(), "4:neutral:1916:ukpc:12".into()),
            ("4:reporter:scr:scr:41:154".into(), "4:reporter:appcas:appcas:15:223".into()),
            // Pre-decision dated reporter floor (2011 DTC cannot report a 2013 TCC case)!
            ("4:reporter:dtc:dtc:2011:1189".into(), "4:neutral:2013:tcc:74".into()),
            // DenseExtents N-line neutral ceiling (`2014 ONCA 7455` > max 900)!
            ("4:database:oj:2014:5094".into(), "4:neutral:2014:onca:7455".into()),
            // Legitimate W.W.R. vol 12 and legitimate FCA reported in F.T.R.!
            ("4:reporter:wwr:wwr:2021:12:1".into(), "4:neutral:2021:scc:42".into()),
            ("4:reporter:ftr:ftr:428:297".into(), "4:neutral:2012:fca:22".into()),
            // SCR -> non-SCC, Tax vs Fed, FTR -> SCC, UK A.C. -> EWCA, US L.Ed. boundary, BCAC -> BCSC, NR -> ONCA!
            ("4:reporter:scr:scr:2004:2:459".into(), "4:neutral:2003:fca:488".into()),
            ("4:database:tcj:2009:569".into(), "4:neutral:2009:fca:146".into()),
            ("4:database:fcj:2019:122".into(), "4:neutral:2019:tcc:23".into()),
            ("4:reporter:ftr:ftr:425:48".into(), "4:neutral:2013:scc:10".into()),
            ("4:reporter:ac:ac:1983:2:803".into(), "4:neutral:1982:ewca-civ:5".into()),
            ("4:reporter:l-ed:led:89:736".into(), "4:reporter:us:us:475:1091".into()),
            ("4:reporter:l-ed:led2d:8:483".into(), "4:reporter:us:us:31:515".into()),
            ("4:reporter:bcac:bcac:154:199".into(), "4:neutral:2000:bcsc:634".into()),
            ("4:reporter:nr:nr:418:396".into(), "4:neutral:2010:onca:493".into()),
            // DTC 2-digit 195x year-pivot error (+46y)!
            ("4:reporter:dtc:dtc:1955:5387".into(), "4:neutral:2001:fca:138".into()),
            // Omitted edition 1st-series outside edition-run bounds (`bclr` ended 1986)!
            ("4:reporter:bclr:bclr:8:266".into(), "4:neutral:2025:bcca:131".into()),
            // Same-(vol, page) OCR swap (`bclr4th` accepted first, then `blr4th` rejected)!
            ("4:reporter:bclr:bclr4th:50:100".into(), "4:neutral:2006:bcsc:500".into()),
            ("4:reporter:blr:blr4th:50:100".into(), "4:neutral:2006:bcsc:500".into()),
            // Same-(year, serial) cross-Quicklaw typo (`fcj` accepted first, then `aci` rejected)!
            ("4:database:fcj:2011:908".into(), "4:neutral:2011:fc:776".into()),
            ("4:database:aci:2011:908".into(), "4:neutral:2011:fc:776".into()),
            // DenseExtents wild page (`211 F.T.R.` dense max=225 -> page 970 > 2*225)!
            ("4:reporter:ftr:ftr:211:970".into(), "4:neutral:2001:fc:970".into()),
        ];
        let (accepted, rejected) = audit_alias_map(&edges, &ledger, Some(&dense), 1, 3, 16);
        assert!(accepted.contains("4:reporter:dtc:dtc:2005:5523"), "SCC DTC wrongly rejected: {rejected:?}");
        assert!(accepted.contains("4:reporter:scr:scr:2014:2:257"), "Tsilhqot'in SCR wrongly rejected: {rejected:?}");
        assert!(accepted.contains("4:reporter:oac:oac:200:10"), "OAC->ONSC wrongly rejected: {rejected:?}");
        assert!(accepted.contains("4:canlii:1932:536"), "CanLII UKHL mirror wrongly rejected: {rejected:?}");
        assert!(accepted.contains("4:reporter:wwr:wwr:2021:12:1"), "W.W.R. vol 12 wrongly rejected: {rejected:?}");
        assert!(accepted.contains("4:reporter:ftr:ftr:428:297"), "FCA in F.T.R. wrongly rejected: {rejected:?}");
        for bad in [
            "4:reporter:scr:scr:2014:2:7",
            "4:reporter:scr:scr:48:260",
            "4:reporter:scr:scr:41:154",
            "4:reporter:dtc:dtc:2011:1189",
            "4:database:oj:2014:5094",
            "4:reporter:scr:scr:2004:2:459",
            "4:database:tcj:2009:569",
            "4:database:fcj:2019:122",
            "4:reporter:ftr:ftr:425:48",
            "4:reporter:ac:ac:1983:2:803",
            "4:reporter:l-ed:led:89:736",
            "4:reporter:l-ed:led2d:8:483",
            "4:reporter:bcac:bcac:154:199",
            "4:reporter:nr:nr:418:396",
            "4:reporter:dtc:dtc:1955:5387",
            "4:reporter:bclr:bclr:8:266",
            "4:reporter:blr:blr4th:50:100",
            "4:database:aci:2011:908",
            "4:reporter:ftr:ftr:211:970",
        ] {
            assert!(!accepted.contains(bad), "bad alias {bad} should have been rejected!");
            assert!(rejected.contains_key(bad), "missing reject reason for {bad}");
        }

        // 4. 2-pass trimmed weighted PAVA catches severe (>=6y) AND volume-peer (>=4y w/ >=3 tight peers) outliers,
        //    while preserving normal 2y late reports and skipping non-monotonic reprints (`er:er`).
        let mut pava_rows: Vec<(String, i32)> = Vec::new();
        for vol in 1..=30u32 {
            let yr = 1990 + vol as i32;
            for pg in 1..=3u32 {
                pava_rows.push((format!("4:reporter:nr:nr:{vol}:{pg}"), yr));
            }
        }
        // Inject a genuine 2-year late report (must SURVIVE), a 4.5-year volume-peer typo (must DROP),
        // and a 12-year wrong-volume typo (must DROP)!
        pava_rows.push(("4:reporter:nr:nr:10:99".into(), 2002));
        pava_rows.push(("4:reporter:nr:nr:10:77".into(), 2005));
        pava_rows.push(("4:reporter:nr:nr:10:88".into(), 2012));
        // Inject non-monotonic `er:er` reprints (must ALL survive).
        for vol in 1..=60u32 {
            let yr = if vol % 2 == 0 { 1750 } else { 1860 };
            pava_rows.push((format!("4:reporter:er:er:{vol}:1"), yr));
        }
        let outliers = find_pava_outliers(pava_rows.iter().map(|(k, y)| (k.as_str(), *y)));
        assert!(outliers.contains("4:reporter:nr:nr:10:88"), "PAVA missed 12y outlier: {outliers:?}");
        assert!(outliers.contains("4:reporter:nr:nr:10:77"), "PAVA missed 5y volume-peer outlier: {outliers:?}");
        assert!(!outliers.contains("4:reporter:nr:nr:10:99"), "PAVA falsely dropped 2y late report");
        assert!(!outliers.iter().any(|k| k.contains(":er:")), "PAVA should skip non-monotonic er:er");

        // 5. Phase-2 conflict dominance rescues high-support genuine parallels (6 docs vs 1 noisy doc)
        //    AND built-in ledger blocks corrupted upstream A2AJ `own_citations` (`2014:2:7`)!
        let mut dom_docs = Vec::new();
        for i in 0..6 {
            dom_docs.push(DocInput {
                id: format!("dom-{i}"),
                court: Some("BCCA".into()),
                source: DocSource::Decision,
                text: "See Brown v. Lowe, 2002 BCCA 7, 97 B.C.L.R. (3d) 246.".into(),
                ..DocInput::default()
            });
        }
        // 1 noisy doc pairing the same reporter with a wrong neutral (must NOT blacklist the 6-doc truth!).
        dom_docs.push(DocInput {
            id: "noise-1".into(),
            court: Some("BCCA".into()),
            source: DocSource::Decision,
            text: "See Brown v. Lowe, 2002 BCCA 99, 97 B.C.L.R. (3d) 246.".into(),
            ..DocInput::default()
        });
        // Corrupted upstream own_citations on Tsilhqot'in (`[2014] 2 SCR 7`) must be rejected by built-in ledger!
        dom_docs.push(DocInput {
            id: "tsilhqotin".into(),
            citation: Some("2014 SCC 44".into()),
            court: Some("SCC".into()),
            source: DocSource::Decision,
            own_citations: vec!["2014 SCC 44".into(), "[2014] 2 SCR 7".into()],
            text: "Tsilhqot'in Nation v. British Columbia, 2014 SCC 44, [2014] 2 S.C.R. 257.".into(),
            ..DocInput::default()
        });
        dom_docs.push(DocInput {
            id: "tsilhqotin-citer".into(),
            court: Some("BCCA".into()),
            source: DocSource::Decision,
            text: "Applied Tsilhqot'in Nation, 2014 SCC 44, [2014] 2 S.C.R. 257.".into(),
            ..DocInput::default()
        });
        let rep = AliasDiscoverer::discover(
            &AliasOptions { min_decision_docs: Some(1), ..AliasOptions::default() },
            dom_docs,
            |_, _| {},
        ).expect("discover");
        assert_eq!(rep.targets.get("4:reporter:bclr:bclr3d:97:246").map(|t| t.key.as_str()), Some("4:neutral:2002:bcca:7"));
        assert!(!rep.targets.contains_key("4:reporter:scr:scr:2014:2:7"), "corrupted A2AJ anchor leaked!");
        assert_eq!(rep.targets.get("4:reporter:scr:scr:2014:2:257").map(|t| t.key.as_str()), Some("4:neutral:2014:scc:44"));

        // 6. 2001-2004 F.C./F.C.R. rename coexistence, 1905-1916 W.L.R., and 2-cycle-free `merge_alias_groups`.
        let rename_edges = vec![
            ("4:reporter:fcr:fc:2002:1:130".into(), "4:neutral:2001:fca:248".into()),
            ("4:reporter:fcr:fcr:2002:1:130".into(), "4:neutral:2001:fca:248".into()),
            // Conflicting page in same F.C./F.C.R. slot MUST still be rejected!
            ("4:reporter:fcr:fcr:2002:1:999".into(), "4:neutral:2001:fca:248".into()),
            // 2-cycle (`A -> B` and `B -> A`) must merge into ONE group instead of dropping both!
            ("4:reporter:dlr:dlr3d:63:604".into(), "4:reporter:or:or2d:10:492".into()),
            ("4:reporter:or:or2d:10:492".into(), "4:reporter:dlr:dlr3d:63:604".into()),
            // 1905-1916 Canadian Western Law Reporter coexisting with W.W.R.
            ("4:reporter:wwr:wwr:10:817".into(), "4:reporter:wlr:wlr:1916:34:717".into()),
        ];
        let (groups, _) = merge_alias_groups(&rename_edges, &ledger, None, 1, 3, 16);
        let fca_grp = groups.iter().find(|g| g.iter().any(|k| k == "4:neutral:2001:fca:248")).expect("fca group");
        assert!(fca_grp.iter().any(|k| k == "4:reporter:fcr:fc:2002:1:130"));
        assert!(fca_grp.iter().any(|k| k == "4:reporter:fcr:fcr:2002:1:130"));
        assert!(!fca_grp.iter().any(|k| k == "4:reporter:fcr:fcr:2002:1:999"));
        assert!(groups.iter().any(|g| g.iter().any(|k| k == "4:reporter:or:or2d:10:492") && g.iter().any(|k| k == "4:reporter:dlr:dlr3d:63:604")));
        assert!(groups.iter().any(|g| g.iter().any(|k| k == "4:reporter:wlr:wlr:1916:34:717")));
    }
}
