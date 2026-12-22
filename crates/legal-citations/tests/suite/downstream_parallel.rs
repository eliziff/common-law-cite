use legal_citations_data as _;
use super::downstream_common::*;
use legal_citations::parallel::{group, members, preferred};
use legal_citations::{Authority, Citation, Form, Format};

fn scr(i: usize, t: &str, occ: usize, y: &str, v: &str, p: &str) -> B {
    let core = format!("[{y}] {v} SCR {p}");
    case(i, &core, at(t, &core, occ)).reporter(Some(y), Some(v), "SCR", p)
}
fn dlr(i: usize, t: &str, v: &str, p: &str) -> B {
    let core = format!("{v} DLR (4th) {p}");
    case(i, &core, at(t, &core, 0)).reporter(None, Some(v), "DLR (4th)", p)
}
fn scc(i: usize, t: &str, y: &str, num: &str) -> B {
    let core = format!("{y} SCC {num}");
    case(i, &core, at(t, &core, 0)).neutral(y, "SCC", num).court("scc")
}
fn assert_ungrouped(text: &str, mut cs: Vec<Citation>) {
    group(text, &mut cs);
    assert!(cs.iter().all(|c| c.parallel_group.is_none()), "{text}");
}

#[test]
fn parallel_grouping_and_preference() {
    let t1 = "R v Oakes, [1986] 1 SCR 103, 26 DLR (4th) 200.";
    let mut c1 = vec![scr(0, t1, 0, "1986", "1", "103").style("R v Oakes").parties("R", "Oakes").build(),
        dlr(1, t1, "26", "200").build()];
    group(t1, &mut c1);
    assert_eq!((c1[0].parallel_group, c1[1].parallel_group), (Some(0), Some(0)));
    assert_eq!((c1[1].short_name.as_deref(), c1[1].style.as_ref().map(|s| s.text.as_str())),
        (Some("R v Oakes"), Some("R v Oakes")));
    assert_eq!((c1[1].parties.as_ref().and_then(|p| p.defendant.as_deref()), c1[1].fields.year.as_deref()),
        (Some("Oakes"), Some("1986")));
    assert_eq!(members(&c1, 0), vec![0, 1]);
    let t2 = "Canada v Craig, 2012 SCC 43, [2012] 2 SCR 489";
    let mut c2 = vec![scc(0, t2, "2012", "43").style("Canada v Craig").build(), scr(1, t2, 0, "2012", "2", "489").build()];
    group(t2, &mut c2);
    assert_eq!((c2[1].parallel_group, c2[1].court.as_ref().map(|c| c.id.as_str()), preferred(&c2, 0)),
        (Some(0), Some("scc"), 0));
    let t3 = "Smith v Jones, 300 ACWS (3d) 5, 2019 CarswellOnt 3";
    let mut c3 = vec![
        case(0, "300 ACWS (3d) 5", at(t3, "300", 0)).reporter(None, Some("300"), "ACWS (3d)", "5")
            .style("Smith v Jones").build(),
        case(1, "2019 CarswellOnt 3", at(t3, "2019", 0)).format(Format::Database)
            .fields(|f| (f.year, f.reporter, f.number) = (Some("2019".into()), Some("CarswellOnt".into()), Some("3".into())))
            .build()];
    group(t3, &mut c3);
    assert_eq!((c3[1].parallel_group, preferred(&c3, 0)), (Some(0), 1));
    let t4 = "Smith v Jones, 2004 CanLII 12345, 70 OR (3d) 1 (ON CA)";
    let mut c4 = vec![
        case(0, "2004 CanLII 12345", at(t4, "2004", 0)).format(Format::CanLii)
            .fields(|f| (f.year, f.number) = (Some("2004".into()), Some("12345".into())))
            .style("Smith v Jones").build(),
        case(1, "70 OR (3d) 1", at(t4, "70 OR", 0)).reporter(None, Some("70"), "OR (3d)", "1")
            .court("onca").full_to(t4, t4.len()).build()];
    group(t4, &mut c4);
    assert_eq!((c4[1].parallel_group, c4[0].court.as_ref().map(|c| c.id.as_str()), preferred(&c4, 0)),
        (Some(0), Some("onca"), 1));
    let single = vec![case(0, "2015 SCC 5", 0).neutral("2015", "SCC", "5").build()];
    assert_eq!((members(&single, 0), preferred(&single, 0)), (vec![0], 0));
}

#[test]
fn non_parallel_cases_stay_ungrouped() {
    for t in ["2015 SCC 5; 2015 SCC 6", "2015 SCC 5, 2015 SCC 6"] {
        assert_ungrouped(t, vec![scc(0, t, "2015", "5").build(), scc(1, t, "2015", "6").build()]);
    }
    let t = "R v A, 2015 SCC 5, R v B, [2015] 1 SCR 331";
    assert_ungrouped(t, vec![scc(0, t, "2015", "5").style("R v A").build(),
        scr(1, t, 0, "2015", "1", "331").style("R v B").build()]);
    let t = "2015 SCC 5, aff'g [2014] 1 SCR 331";
    assert_ungrouped(t, vec![scc(0, t, "2015", "5").build(), scr(1, t, 0, "2014", "1", "331").build()]);
    let t = "RSC 1985, c C-46, SC 2019, c 25";
    assert_ungrouped(t, vec![
        cite(0, Form::Full, Authority::Statute, "RSC 1985, c C-46", 0).format(Format::StatuteVolume).build(),
        cite(1, Form::Full, Authority::Statute, "SC 2019, c 25", at(t, "SC 2019", 0))
            .format(Format::StatuteVolume).build()]);
    let t = "(2010) 55 McGill LJ 1, 26 DLR (4th) 200";
    assert_ungrouped(t, vec![
        cite(0, Form::Full, Authority::Journal, "(2010) 55 McGill LJ 1", 0).format(Format::Publication).build(),
        dlr(1, t, "26", "200").build()]);
    let t = "[1986] 1 SCR 103, [1986] 1 SCR 200";
    let mut second = scr(1, t, 0, "1986", "1", "200").build();
    (second.span.start, second.span.end) = (at(t, "[1986] 1 SCR 200", 0), t.len());
    second.full_span = second.span.clone();
    assert_ungrouped(t, vec![scr(0, t, 0, "1986", "1", "103").build(), second]);
    let t = "[1950] 1 SCR 5, [1990] 1 SCR 7";
    assert_ungrouped(t, vec![scr(0, t, 0, "1950", "1", "5").build(), scr(1, t, 0, "1990", "1", "7").build()]);
}
