//! Identity conflict checks and preference ranking for parallel case citations.

use crate::model::{Citation, Format};
use crate::registry::{self, ReporterKind};
use crate::v2::link::norm::fmt_u16_4;
use crate::{key, text};
use legal_text::fold;

#[inline] pub(crate) fn country_of(jur: &str) -> &str { jur.split('-').next().unwrap_or(jur) }
#[inline] pub(crate) fn same_country(a: &str, b: &str) -> bool { country_of(a).eq_ignore_ascii_case(country_of(b)) }
#[inline] pub(crate) fn is_omitted_vol1(av: Option<&str>, bv: Option<&str>) -> bool { matches!((av, bv), (None, Some("1")) | (Some("1"), None)) }
#[inline] pub(crate) fn is_ukpc_apex(a: &str, b: &str) -> bool {
    let apex = |y: &str| matches!(y, "hca" | "scc" | "nzsc" | "hkcfa" | "myfc" | "ccj");
    (a.eq_ignore_ascii_case("ukpc") && apex(b)) || (b.eq_ignore_ascii_case("ukpc") && apex(a))
}
#[inline] fn div_prefix(p: &str, c: &str, low: bool) -> bool {
    c.strip_prefix(p).is_some_and(|r| r.starts_with('-') || (!r.is_empty() && p.len() >= 4 && (!low || r.bytes().all(|b| b.is_ascii_lowercase()))))
}
fn court_compat(a: &str, b: &str, same_yr: bool, au: bool) -> bool {
    let asym = |x: &str, y: &str| {
        (x.len() >= 4 && y.len() > x.len() && y.as_bytes()[..x.len()].eq_ignore_ascii_case(x.as_bytes())
            && (y.as_bytes()[x.len()] == b'-' || (au && x.len() >= 5 && y.len() <= x.len() + 3 && y[x.len()..].bytes().all(|c| c.is_ascii_alphabetic()))))
            || x.strip_prefix("za").and_then(|r| r.strip_suffix("hc")).is_some_and(|m| {
                let mut buf = [0u8; 8];
                m.eq_ignore_ascii_case(y) || text::ascii_lower_buf(y, &mut buf).and_then(|yl| text::word_map_get("za_hc_division_aliases", yl)) == Some(m)
            })
            || ((2..=5).contains(&y.len()) && y.bytes().all(|c| c.is_ascii_uppercase()) && x.len() >= y.len() + 2 && x.as_bytes()[x.len() - y.len()..].eq_ignore_ascii_case(y.as_bytes()))
    };
    a.eq_ignore_ascii_case(b) || (same_yr && is_ukpc_apex(a, b)) || asym(a, b) || asym(b, a)
}
fn year_range(c: &Citation) -> Option<(i32, i32)> {
    let parse = |s: &str| {
        let (mut lo, mut hi, mut prev) = (i32::MAX, i32::MIN, None);
        for tok in s.split(|ch: char| !ch.is_ascii_digit()).filter(|w| !w.is_empty()) {
            if let (4, Ok(y)) = (tok.len(), tok.parse::<i32>()) {
                if (1600..=2099).contains(&y) { lo = lo.min(y); hi = hi.max(y); prev = Some(y); }
            } else if let (2, Some(base), Ok(two)) = (tok.len(), prev, tok.parse::<i32>()) {
                let cand = (base / 100) * 100 + two;
                let y = if cand < base && base % 100 >= 90 && two <= 15 { cand + 100 } else { cand };
                if y >= base && y - base <= 20 { hi = hi.max(y); }
            }
        }
        (lo <= hi).then_some((lo, hi))
    };
    let t = c.core().text.trim_start();
    t.strip_prefix('[').and_then(|s| s.find(']')).filter(|&p| p <= 16).and_then(|p| parse(&t[1..1 + p]))
        .or_else(|| c.fields.year.as_deref().and_then(parse)).or_else(|| c.fields.year_number.map(|y| (y, y)))
}
fn is_court_tag(t: &str, skip_qls: bool) -> bool {
    (2..=6).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_uppercase())
        && !matches!(t, "QL" | "WL" | "LEXIS" | "CARILAW" | "CCH" | "SOQUIJ") && !(skip_qls && t == "QLS")
}
fn paren_court(mut rest: &str) -> Option<&str> {
    while let Some(open) = rest.find(['(', '[']) {
        let close_ch = if rest.as_bytes()[open] == b'(' { ')' } else { ']' };
        rest = &rest[open + 1..];
        let close = rest.find(close_ch)?;
        let inner = rest[..close].trim();
        if is_court_tag(inner, true) { return Some(inner); }
        rest = &rest[close + 1..];
    }
    None
}
fn span_court(c: &Citation) -> Option<&str> {
    paren_court(&c.core().text).or_else(|| paren_court(&c.extent.text))
        .or_else(|| c.fields.court_text.as_deref().map(str::trim).filter(|t| is_court_tag(t, false)))
        .or_else(|| c.court.as_ref().map(|ct| ct.id.as_str()))
}
fn us_tier(c: &Citation) -> Option<u8> {
    if c.court.as_ref().is_some_and(|ct| ct.id == "scotus") { return Some(3); }
    match c.fields.reporter_id.as_deref() {
        Some("us" | "s-ct" | "l-ed") => Some(3), Some("f-2d" | "f-3d" | "f-4th" | "f-appx") => Some(2),
        Some("f-supp" | "f-supp-2d" | "f-supp-3d" | "b-r" | "fed-cl") => Some(1), _ => None,
    }
}
/// Readings that always name two different decisions.
pub fn distinct(left: &Citation, right: &Citation) -> bool {
    let blocked = |a: &Citation, b: &Citation| key::in_doubt(a) && !b.jurisdiction.as_deref().is_some_and(|j| {
        let t = country_of(j);
        a.interpretations.iter().all(|r| matches!(r.kind.as_str(), "reporter" | "court") || a.interpretations.iter().any(|c| c.kind == r.kind && c.selected))
            && a.interpretations.iter().any(|r| r.kind == "reporter" && r.jurisdiction.as_deref().is_some_and(|rj| same_country(rj, t)))
    });
    if blocked(left, right) || blocked(right, left)
        || matches!((left.explicit_short_name.as_deref(), right.explicit_short_name.as_deref()), (Some(l), Some(r)) if !text::fold_eq(l, r))
    { return true; }
    let (kl, kr) = (key::identity(left), key::identity(right));
    fn canon<'a>(c: &'a Citation, k: Option<&'a str>) -> Option<&'a str> { c.alias.as_ref().map(|t| t.key.as_str()).or(k.filter(|_| c.format == Some(Format::Neutral))) }
    fn nparts(k: &str) -> Option<(&str, &str, &str)> { let mut it = k.split_once(":neutral:")?.1.split(':'); Some((it.next()?, it.next()?, it.next()?)) }
    let (yr_l, yr_r) = (year_range(left), year_range(right));
    let ydist = yr_l.zip(yr_r).map(|((l0, l1), (r0, r1))| (r0 - l1).max(l0 - r1).max(0));
    let (close, (cl, cr)) = (ydist.is_none_or(|d| d <= 1), (canon(left, kl), canon(right, kr)));
    let same_neutral = (cl.is_some() && cl == cr)
        || matches!((cl.and_then(nparts), cr.and_then(nparts)), (Some((ly, lc, ln)), Some((ry, rc, rn))) if ly == ry && ln == rn && (lc == rc || div_prefix(rc, lc, true) || div_prefix(lc, rc, true)))
        || (left.format == Some(Format::Neutral) && right.format == Some(Format::Neutral) && left.fields.year.is_some() && left.fields.year == right.fields.year && left.fields.number.is_some() && left.fields.number == right.fields.number
            && matches!((left.court.as_ref().map(|c| c.id.as_str()), right.court.as_ref().map(|c| c.id.as_str())), (Some(lc), Some(rc)) if div_prefix(rc, lc, false) || div_prefix(lc, rc, false)));
    let (au, reg) = ([left.jurisdiction.as_deref(), right.jurisdiction.as_deref()].into_iter().flatten().any(|j| country_of(j).eq_ignore_ascii_case("au")), registry::registry());
    if !same_neutral {
        if matches!((cl, cr), (Some(l), Some(r)) if l != r && l.contains(":neutral:") == r.contains(":neutral:"))
            || (left.format == right.format && matches!(left.format, Some(Format::Neutral | Format::CanLii))
                && match (kl, kr) { (Some(a), Some(b)) => a != b, (None, None) => (&left.fields.year, &left.fields.series, &left.fields.number) != (&right.fields.year, &right.fields.series, &right.fields.number), _ => true })
        { return true; }
        let rep_courts = |c: &Citation| key::selected_reporter(c, reg).map(|(r, _)| r)
            .or_else(|| c.fields.reporter_id.as_deref().and_then(|id| reg.reporter(id))).map(registry::Reporter::courts).filter(|cs| !cs.is_empty());
        let ok = match (left.court.as_ref().map(|c| c.id.as_str()), rep_courts(left), right.court.as_ref().map(|c| c.id.as_str()), rep_courts(right)) {
            (Some(lc), _, Some(rc), _) => court_compat(lc, rc, close, au),
            (Some(lc), _, None, Some(rcs)) => rcs.iter().any(|rc| court_compat(rc, lc, close, au)),
            (None, Some(lcs), Some(rc), _) => lcs.iter().any(|lc| court_compat(lc, rc, close, au)),
            (None, Some(lcs), None, Some(rcs)) => lcs.iter().any(|lc| rcs.iter().any(|rc| court_compat(lc, rc, close, au))),
            _ => true,
        };
        if !ok { return true; }
    }
    let tag_ok = |g: &str, f: &str| matches!(g, "CA" | "HC" | "FC" | "SC") && (f.ends_with(g) || f.starts_with(g));
    if (left.court.is_none() || right.court.is_none()) && matches!((span_court(left), span_court(right)), (Some(lt), Some(rt)) if !court_compat(lt, rt, close, au) && !tag_ok(lt, rt) && !tag_ok(rt, lt)) { return true; }
    let (rl, rr) = (key::reporter_surface(&left.fields).map(fold), key::reporter_surface(&right.fields).map(fold));
    if let (Some(lt), Some(rt)) = (us_tier(left), us_tier(right)) {
        if lt != rt || (matches!(lt, 1 | 2) && left.fields.reporter_id.is_some() && right.fields.reporter_id.is_some() && (left.fields.reporter_id != right.fields.reporter_id || rl != rr) && ydist.is_some_and(|d| d > 1)) { return true; }
    }
    if left.format == Some(Format::Reporter) && right.format == Some(Format::Reporter) && rl.is_some() && rl == rr {
        let omitted_v1 = left.fields.year.is_some() && left.fields.year == right.fields.year && left.fields.page.is_some() && left.fields.page == right.fields.page
            && is_omitted_vol1(left.fields.volume.as_deref(), right.fields.volume.as_deref());
        let in_span = |a: (i32, i32), b: (i32, i32)| a.1 > a.0 && b.0 == b.1 && (a.0..=a.1).contains(&b.0);
        let rep_vol = yr_l.zip(yr_r).is_some_and(|(l, r)| in_span(l, r) || in_span(r, l));
        let has_pt = |c: &Citation| text::contains_ascii_ci(&c.core().text, b"(pt") || text::contains_ascii_ci(&c.core().text, b"(part");
        let same_seq = left.fields.volume.is_some() && left.fields.volume == right.fields.volume && left.fields.page.is_some() && left.fields.page == right.fields.page && !left.core().text.starts_with('[') && !right.core().text.starts_with('[') && !has_pt(left) && !has_pt(right);
        if !rep_vol && ((!omitted_v1 && left.fields.volume != right.fields.volume) || left.fields.page != right.fields.page
            || (left.fields.reporter_id.is_some() && right.fields.reporter_id.is_some() && left.fields.reporter_id != right.fields.reporter_id)
            || (!omitted_v1 && !same_seq && matches!((kl, kr), (Some(l), Some(r)) if l != r))) { return true; }
    }
    let diff_rep = left.format != right.format || rl != rr;
    let (Some(((l0, l1), (r0, r1))), Some(dist)) = (yr_l.zip(yr_r), ydist) else { return false };
    if dist <= if diff_rep { 3 } else { 2 } { return false; }
    if (left.name.is_some() || left.parallel_group.is_some()) && right.name.is_none() && diff_rep {
        let rep_ok = |id: Option<&str>, end: i32, start: i32| id.and_then(|s| reg.reporter(s)).is_some_and(registry::Reporter::reprint) && (end < 1875 || (start >= end && start - end <= 60));
        if rep_ok(right.fields.reporter_id.as_deref(), l1, r0) || rep_ok(left.fields.reporter_id.as_deref(), r1, l0) { return false; }
        if l0 == l1 && r0 == r1 && (1000..=9999).contains(&l0) && (1000..=9999).contains(&r0) {
            let (lb, rb) = (fmt_u16_4(l0 as u16), fmt_u16_4(r0 as u16));
            if let (Ok(ls), Ok(rs)) = (std::str::from_utf8(&lb), std::str::from_utf8(&rb)) {
                if text::within_edit_distance(ls, rs, 1, true) { return false; }
            }
        }
    }
    true
}

/// Indices of the members of parallel group `group`, in document order. A citation outside any group is its own group.
pub fn members(citations: &[Citation], group: usize) -> Vec<usize> {
    let ms: Vec<_> = citations.iter().filter(|c| c.parallel_group == Some(group)).map(|c| c.index).collect();
    if ms.is_empty() { vec![group] } else { ms }
}
/// Preference rank (lower wins): 0 neutral, 1 official, 2 general, 3 specialty/unknown, 4 CanLII, 5 database, 6 digest.
pub fn rank(citation: &Citation) -> u8 {
    match (citation.format, key::selected_reporter(citation, registry::registry()).filter(|(r, _)| r.verified()).map(|(r, _)| r.kind())) {
        (Some(Format::Neutral), _) => 0, (_, Some(ReporterKind::Digest)) => 6, (Some(Format::Database), _) | (_, Some(ReporterKind::Database)) => 5,
        (Some(Format::CanLii), _) => 4, (_, Some(ReporterKind::Official)) => 1, (_, Some(ReporterKind::General)) => 2, (_, Some(ReporterKind::Specialty)) | (_, None) => 3,
    }
}
/// Best member of `group` by [`rank`]; earliest index breaks ties.
pub fn preferred(citations: &[Citation], group: usize) -> usize {
    members(citations, group).into_iter().filter_map(|i| citations.iter().find(|c| c.index == i)).min_by_key(|c| (rank(c), c.index)).map_or(group, |c| c.index)
}
