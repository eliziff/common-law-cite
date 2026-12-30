use common_law_cite_data as _;
use common_law_cite::registry::{registry, CourtLevel, ReporterKind, SeriesKind};
use std::collections::HashSet;
use std::path::Path;

#[derive(serde::Deserialize)]
struct RegFx {
    canlii_routes: Vec<[String; 3]>, fr_dbs: Vec<[String; 2]>, court_surfaces: Vec<[String; 2]>,
    successors: Vec<[String; 2]>, year_vol: Vec<(String, bool)>, series_ids: Vec<[String; 2]>,
    verified: Vec<[String; 2]>, court_surface_groups: Vec<(Vec<String>, String)>,
    court_levels: Vec<[String; 3]>, multi_courts: Vec<(String, Vec<String>)>,
    rep_multi: Vec<[String; 3]>, rep_canon: Vec<[String; 3]>, rep_kinds: Vec<[String; 2]>,
    series_kinds: Vec<[String; 3]>,
}
fn reg_fx() -> RegFx { serde_json::from_str(include_str!("fixtures/registry.json")).unwrap() }

fn unique(table: &str, ids: impl Iterator<Item = &'static str>) {
    let mut seen = HashSet::new();
    for id in ids { assert!(seen.insert(id), "{table}: duplicate id {id:?}"); }
}

#[test]
fn tables_integrity_and_license_sync() {
    let r = registry();
    assert!(r.jurisdictions().len() >= 80 && r.courts().len() > 3_000 && r.reporters().len() > 1_700
        && r.series().len() > 400 && r.journals().len() > 1_700);
    for src in ["authored", "reporters-db", "mcgill"] {
        assert!(r.reporters().iter().any(|rep| rep.source() == src), "{src}");
    }
    unique("jurisdictions", r.jurisdictions().iter().map(common_law_cite::registry::Jurisdiction::id));
    unique("courts", r.courts().iter().map(common_law_cite::registry::Court::id));
    unique("reporters", r.reporters().iter().map(common_law_cite::registry::Reporter::id));
    unique("series", r.series().iter().map(common_law_cite::registry::Series::id));
    unique("journals", r.journals().iter().map(common_law_cite::registry::Journal::id));
    for j in r.jurisdictions().iter() {
        if let Some(p) = j.parent() { assert!(r.jurisdiction(p).is_some(), "{} parent {p}", j.id()); }
    }
    for c in r.courts().iter() {
        assert!(r.jurisdiction(c.jurisdiction()).is_some(), "{} in {}", c.id(), c.jurisdiction());
        if let Some(p) = c.parent() { assert!(r.court(p).is_some(), "{} parent {p}", c.id()); }
        if let (Some(s), Some(e)) = (c.start(), c.end()) { assert!(s <= e, "{} {s}-{e}", c.id()); }
    }
    for rep in r.reporters().iter() {
        assert!(!rep.editions().is_empty(), "{} has no edition", rep.id());
        if let Some(j) = rep.jurisdiction() { assert!(r.jurisdiction(j).is_some(), "{} in {j}", rep.id()); }
        for c in rep.courts() { assert!(r.court(c).is_some(), "{} publishes {c}", rep.id()); }
        for can in rep.variations().values() {
            assert!(rep.editions().iter().any(|e| e.abbreviation() == can), "{}: {can:?}", rep.id());
        }
    }
    for s in r.series().iter() { assert!(r.jurisdiction(s.jurisdiction()).is_some(), "{}", s.id()); }
    for j in r.journals().iter() {
        if let Some(jur) = j.jurisdiction() { assert!(r.jurisdiction(jur).is_some(), "{}", j.id()); }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in ["LICENSE", "NOTICE"] {
        let ws = std::fs::read_to_string(root.join(file)).unwrap();
        for k in ["common-law-cite", "legal-grammar"] {
            assert_eq!(std::fs::read_to_string(root.join("crates").join(k).join(file)).unwrap(), ws, "{k}/{file}");
        }
    }
    assert!(std::fs::read_to_string(root.join("NOTICE")).unwrap().contains("courts-db"));
}

#[test]
fn routes_courts_reporters_series_and_journals() {
    let r = registry();
    let fx = reg_fx();
    for [sf, jur, db] in &fx.canlii_routes {
        let rt = r.court_by_surface(sf).unwrap().canlii().unwrap();
        assert_eq!((rt.jurisdiction(), rt.database()), (jur.as_str(), db.as_str()), "{sf}");
    }
    let nbqb = r.court_by_surface("NBBR").unwrap();
    assert_eq!((nbqb.id(), nbqb.canlii_fr().unwrap().jurisdiction(), nbqb.canlii_fr().unwrap().database()),
        ("nbqb", "nb", "NBQB"));
    for [id, db] in &fx.fr_dbs {
        assert_eq!(r.court(id).unwrap().canlii_fr().unwrap().database(), db.as_str(), "{id}");
    }
    let segs = ["ca", "ab", "bc", "mb", "nb", "nl", "ns", "nt", "nu", "on", "pe", "qc", "sk", "yk"];
    let count = r.courts().iter().filter_map(common_law_cite::registry::Court::canlii)
        .inspect(|rt| assert!(segs.contains(&rt.jurisdiction()), "{}", rt.jurisdiction())).count();
    assert!(count >= 405, "{count} routed courts");
    for (surfaces, id) in &fx.court_surface_groups {
        for s in surfaces { assert_eq!(r.court_by_surface(s).map(common_law_cite::registry::Court::id), Some(id.as_str()), "{s}"); }
    }
    assert_eq!((r.court("scc").unwrap().level(), r.court("scc").unwrap().name().fr),
        (CourtLevel::Apex, Some("Cour suprême du Canada")));
    for [s, id] in &fx.court_surfaces { assert_eq!(r.court_by_surface(s).map(common_law_cite::registry::Court::id), Some(id.as_str()), "{s}"); }
    for [old, new] in &fx.successors {
        let succ = r.court(new).unwrap();
        assert_eq!((r.court(old).unwrap().end(), succ.start(), succ.parent()), (Some(2022), Some(2022), Some(old.as_str())));
    }
    for [id, lvl, jur] in &fx.court_levels {
        let c = r.court(id).unwrap();
        assert_eq!((format!("{:?}", c.level()), c.jurisdiction()), (lvl.clone(), jur.as_str()), "{id}");
    }
    for (sf, ids) in &fx.multi_courts {
        assert_eq!(r.courts_by_surface(sf).iter().map(|c| c.id()).collect::<Vec<_>>(),
            ids.iter().map(String::as_str).collect::<Vec<_>>(), "{sf}");
    }
    for [sf, first, other] in &fx.rep_multi {
        let found: Vec<_> = r.reporters_by_surface(sf).iter().map(|(rep, _)| rep.id()).collect();
        assert!(found.first().copied() == Some(first.as_str()) && found.contains(&other.as_str()), "{sf}: {found:?}");
    }
    assert_eq!((r.reporter_by_surface("CLR (2d)").unwrap().0.id(), r.series_by_surface("SI").unwrap().id()), ("clr", "si"));
    for [s, id, can] in &fx.rep_canon {
        let (rep, got_can) = r.reporter_by_surface(s).unwrap();
        assert_eq!((rep.id(), got_can), (id.as_str(), can.as_str()), "{s}");
    }
    assert!(r.reporter_by_surface("SCR").unwrap().0.year_volume()
        && r.reporter_by_surface("SCR").unwrap().0.kind() == ReporterKind::Official
        && !r.reporter_by_surface("DLR").unwrap().0.year_volume());
    assert_eq!((r.reporter_by_surface("CR (7th)").unwrap().0.id(), r.reporter_by_surface("Alta LR (7th)").unwrap().0.id()),
        ("cr", "altalr"));
    for [s, kind] in &fx.rep_kinds {
        assert_eq!(format!("{:?}", r.reporter_by_surface(s).unwrap().0.kind()), *kind, "{s}");
    }
    for (s, yv) in &fx.year_vol { assert_eq!(r.reporter_by_surface(s).unwrap().0.year_volume(), *yv, "{s}"); }
    let us = r.reporter_by_surface("U.S.").unwrap().0;
    assert_eq!((us.id(), us.kind(), us.source()), ("us", ReporterKind::Official, "reporters-db"));
    for [s, id] in &fx.series_ids { assert_eq!(r.series_by_surface(s).map(common_law_cite::registry::Series::id), Some(id.as_str()), "{s}"); }
    for [sf, kind, db_or_jur] in &fx.series_kinds {
        let s = r.series_by_surface(sf).unwrap();
        assert_eq!(format!("{:?}", s.kind()), *kind, "{sf}");
        if *kind == "Code" { assert_eq!(s.kind(), SeriesKind::Code); }
        else if let Some(rt) = s.canlii() {
            assert!(rt.database() == db_or_jur.as_str() || rt.jurisdiction() == db_or_jur.as_str(), "{sf}");
        }
    }
    let harvard = r.journal_by_surface("Harv. L. Rev.").unwrap();
    assert_eq!((harvard.source(), r.journal_by_surface("Harv L Rev").unwrap().id()), ("reporters-db", harvard.id()));
    assert_eq!((r.journal_by_surface("UTLJ").unwrap().source(), r.journal_by_surface("Can Bar Rev").unwrap().source()),
        ("mcgill", "mcgill"));
    assert!(r.journal_by_surface("SCR").is_none()
        && r.reporters().iter().filter(|x| !x.verified()).all(|x| x.source() == "mcgill"));
    let unv: Vec<_> = r.journals().iter().filter(|j| !j.verified()).collect();
    assert!(unv.len() > 300 && unv.iter().all(|j| j.source() == "mcgill"));
    assert!(!r.journal_by_surface("AALR").unwrap().verified()
        && r.journal_by_surface("Can Bar Rev").unwrap().verified()
        && r.journal_by_surface("Harv. L. Rev.").unwrap().verified());
    for [sf, kind] in &fx.verified {
        let (rep, _) = r.reporter_by_surface(sf).unwrap();
        assert_eq!((format!("{:?}", rep.kind()), rep.verified()), (kind.clone(), true), "{sf}");
        assert!(r.journal_by_surface(sf).is_none(), "{sf}");
    }
}
