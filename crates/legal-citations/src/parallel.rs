//! Group citations to the same decision printed side by side.
//!
//! `R v Oakes, [1986] 1 SCR 103, 26 DLR (4th) 200` and
//! `2015 SCC 5, [2015] 1 SCR 331` are one decision cited in several reporters.
//! Following eyecite's `is_parallel_citation`, two consecutive case citations
//! are parallel when nothing but commas and whitespace separates them and the
//! later one carries no style of cause or signal of its own. A semicolon, a
//! sentence break, a name or any other citation in between ends the group.
//!
//! On top of eyecite, two readings are refused because they always name two
//! decisions: two neutral citations with different identities, and two cites
//! to the same reporter at different volumes or pages. Citations with
//! different registry courts, or whose years are more than two years apart,
//! are never grouped either. Statutes, journals and every other non-case
//! authority are never grouped.
//!
//! Every member's [`Citation::parallel_group`] is the index of the group's
//! first member. Later members inherit the first member's parties, style,
//! short names and year when they have none; court and jurisdiction are shared
//! from whichever member names them (a trailing `(ON CA)` usually sits on the
//! last one).
//!
//! [`preferred`] picks the member a consumer that keeps only one citation per
//! decision should keep.

use crate::key;
use crate::model::{Authority, Citation, Form, Format};
use crate::registry::{self, ReporterKind};
use legal_text::fold;

/// Group parallel citations in place. `text` is the text the citations were
/// extracted from; spans index into it. Neighbours are neighbours in the text:
/// the list may order a citation by the case name it shares ("R v Ash, 2008 SCC
/// 69, 2008 CarswellQue 12595, [2008] 3 S.C.R. 560" lists the report with the
/// neutral citation whose name it carries).
pub fn group(text: &str, citations: &mut [Citation]) {
    let mut order: Vec<usize> = (0..citations.len()).collect();
    order.sort_by_key(|&at| (citations[at].span.start, citations[at].span.end));
    // Groups are contiguous in text order. Check only the active group for conflicting
    // identities and reuse its slice when sharing metadata.
    let mut start = 0;
    while start < order.len() {
        let group = citations[order[start]].index;
        let mut end = start + 1;
        while end < order.len() {
            let current = &citations[order[end]];
            if !joinable(text, &citations[order[end - 1]], current)
                || order[start..end].iter().any(|&at| distinct(&citations[at], current))
            {
                break;
            }
            citations[order[start]].parallel_group = Some(group);
            citations[order[end]].parallel_group = Some(group);
            end += 1;
        }
        if end > start + 1 {
            share_metadata(text, citations, &order[start..end]);
        }
        start = end;
    }
}

fn case_like(citation: &Citation) -> bool {
    citation.form == Form::Full && match citation.authority {
        Authority::Case => true,
        Authority::Unknown => matches!(citation.format, Some(Format::Neutral | Format::Reporter | Format::CanLii | Format::Database))
            || (citation.format.is_none()
                && citation.span.text.starts_with(['[', '('])
                && citation.span.text.contains("No.")),
        _ => false,
    }
}

fn unstyled_report_like(citation: &Citation) -> bool {
    citation.form == Form::Full && citation.authority == Authority::Journal && citation.style.is_none()
        && citation.span.text.starts_with(['(', '['])
        && citation.fields.reporter.as_deref().is_some_and(|s| !s.contains("Rev") && !s.contains("Law") && !s.contains("Jour")
            && !registry::registry().any_journal_by_surface(s, registry::Journal::verified))
}

fn joinable(text: &str, previous: &Citation, current: &Citation) -> bool {
    let styled_prev = previous.style.is_some() || previous.parallel_group.is_some();
    if !case_like(previous) || (!case_like(current) && !(unstyled_report_like(current) && styled_prev))
        || current.style.is_some() || current.signal.is_some()
    {
        return false;
    }
    let start = current.full_span.start;
    // A shared trailing court/date extends the first full span across its parallels; compare the core
    // and its own locators while excluding citations nested inside an explanatory parenthetical.
    let end = if previous.full_span.end > start {
        if previous.parentheticals.iter().any(|p| p.span.start <= current.span.start && current.span.start < p.span.end) {
            return false;
        }
        previous.pinpoints.iter().map(|p| p.span.end).chain(previous.parentheticals.iter().map(|p| p.span.end))
            .filter(|&e| e <= start).max().unwrap_or(previous.span.end).max(previous.span.end)
    } else { previous.full_span.end };
    let Some(gap) = (start >= end).then(|| text.get(end..start)).flatten() else { return false };
    let gap_ok = if gap.chars().all(|c| c == ',' || c.is_whitespace()) {
        gap.contains(',') || previous.full_span.text.trim_end().ends_with(',')
            || (!gap.contains('\n') && (styled_prev || previous.format != current.format))
    } else if crate::text::has_blank_line(gap) {
        styled_prev && gap.trim() == ";"
    } else {
        // Semicolon (`FCAFC 272; 135 FCR`), colon, equals, slash, or parenthesized/bracketed parallel.
        let enclosed = |open: &str, close: char| {
            let trimmed = gap.trim();
            let opens_ok = trimmed == open
                || (open == "[" && trimmed.ends_with('[') && trimmed[..trimmed.len() - 1].trim().len() <= 40
                    && crate::text::starts_ascii_ci(trimmed.trim_start_matches([',', ' ']), &["per ", "coram "]));
            opens_ok && text.get(current.full_span.end..).is_some_and(|a| a.trim_start().starts_with(close))
        };
        let same_yr_rep_neutral = !styled_prev
            && previous.format == Some(Format::Reporter)
            && current.format == Some(Format::Neutral)
            && previous.fields.year.is_some()
            && previous.fields.year == current.fields.year;
        let semi_ok = (styled_prev || (previous.format == Some(Format::Reporter) && current.format == Some(Format::Neutral)))
            && gap.split_once(';').is_some_and(|(b, a)| {
                let bt = b.trim();
                a.trim().is_empty() && !a.contains(';')
                    && (matches!(bt, "" | "CA" | "FC" | "SC" | "HC" | "PC")
                        || (styled_prev && bt.len() <= 120 && !bt.contains(['.', ';', '\n'])
                            && crate::text::starts_ascii_ci(bt, &["per ", "coram "]))
                        || (same_yr_rep_neutral && bt.len() <= 48 && !bt.contains(['.', ';', '\n'])))
            });
        semi_ok
            || [':', '/', '='].into_iter().any(|sep| gap.chars().all(|c| c == sep || c.is_whitespace()))
            || enclosed("(", ')')
            || enclosed("[", ']')
    };
    gap_ok && !distinct(previous, current)
}

fn country_of(jur: &str) -> &str {
    jur.split('-').next().unwrap_or(jur)
}

fn court_id_compat(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) { return true; }
    // Privy Council decisions are reported both in AC and the originating Commonwealth apex reporter (CLR, SCR, NZLR, etc.).
    let pc_commonwealth = |pc: &str, other: &str| pc.eq_ignore_ascii_case("ukpc")
        && matches!(other, "hca" | "scc" | "nzsc" | "nzca" | "hkcfa" | "sgca" | "myfc" | "ccj");
    if pc_commonwealth(a, b) || pc_commonwealth(b, a) { return true; }
    let raw_match = |full: &str, tag: &str| {
        (2..=5).contains(&tag.len())
            && tag.bytes().all(|c| c.is_ascii_uppercase())
            && full.len() >= tag.len() + 2
            && full[full.len() - tag.len()..].eq_ignore_ascii_case(tag)
    };
    raw_match(a, b) || raw_match(b, a)
}

/// If `ambig` is ambiguous solely on a reporter whose readings include strictly one match for `jur`, return its index.
fn disambiguate_reporter_by_jur(ambig: &Citation, jur: &str) -> Option<usize> {
    if !ambig.is_ambiguous() { return None; }
    let target = country_of(jur);
    let mut only = None;
    for (idx, r) in ambig.interpretations.iter().enumerate() {
        if r.kind != "reporter" {
            if !ambig.interpretations.iter().any(|c| c.kind == r.kind && c.selected) { return None; }
            continue;
        }
        if r.jurisdiction.as_deref().is_some_and(|j| country_of(j).eq_ignore_ascii_case(target)) {
            if only.is_some() { return None; }
            only = Some(idx);
        }
    }
    only
}

/// Readings that always name two different decisions.
pub fn distinct(left: &Citation, right: &Citation) -> bool {
    if left.is_ambiguous() && right.is_ambiguous() { return true; }
    if left.is_ambiguous() && right.jurisdiction.as_deref().and_then(|j| disambiguate_reporter_by_jur(left, j)).is_none() {
        return true;
    }
    if right.is_ambiguous() && left.jurisdiction.as_deref().and_then(|j| disambiguate_reporter_by_jur(right, j)).is_none() {
        return true;
    }
    if let (Some(ls), Some(rs)) = (left.explicit_short_name.as_deref(), right.explicit_short_name.as_deref()) {
        if fold(ls) != fold(rs) { return true; }
    }
    let keys = [key::identity(left), key::identity(right)];
    fn canonical<'a>(c: &'a Citation, k: Option<&'a str>) -> Option<&'a str> {
        c.alias.as_ref().map(|t| t.key.as_str()).or(k.filter(|_| c.format == Some(Format::Neutral)))
    }
    let same_neutral_parent = left.format == Some(Format::Neutral) && right.format == Some(Format::Neutral)
        && left.fields.year.is_some() && left.fields.year == right.fields.year
        && left.fields.number.is_some() && left.fields.number == right.fields.number
        && matches!((left.court.as_ref().map(|c| c.id.as_str()), right.court.as_ref().map(|c| c.id.as_str())),
            (Some(lc), Some(rc)) if lc.strip_prefix(rc).is_some_and(|r| r.starts_with('-')) || rc.strip_prefix(lc).is_some_and(|r| r.starts_with('-')));
    let reg = registry::registry();
    if !same_neutral_parent {
        if let (Some(l), Some(r)) = (canonical(left, keys[0]), canonical(right, keys[1])) {
            let is_neutral = |k: &str| k.contains(":neutral:");
            if l != r && is_neutral(l) == is_neutral(r) { return true; }
        }
        // A decision has one neutral citation and one CanLII identifier.
        if left.format == right.format && matches!(left.format, Some(Format::Neutral | Format::CanLii)) {
            let id = |c: &Citation, k: Option<&str>| k.map(str::to_owned)
                .unwrap_or_else(|| format!("{:?}:{:?}:{:?}", c.fields.year, c.fields.series, c.fields.number));
            if id(left, keys[0]) != id(right, keys[1]) { return true; }
        }
        fn courts_of<'a>(c: &'a Citation, reg: &registry::Registry) -> (Option<&'a str>, Option<registry::StrSlice>) {
            if let Some(court) = &c.court { return (Some(court.id.as_str()), None); }
            let cs = key::selected_reporter(c, reg).map(|(r, _)| r)
                .or_else(|| c.fields.reporter_id.as_deref().and_then(|id| reg.reporter(id)))
                .map(|r| r.courts()).filter(|cs| !cs.is_empty());
            (None, cs)
        }
        match (courts_of(left, reg), courts_of(right, reg)) {
            ((Some(lc), _), (Some(rc), _)) if !court_id_compat(lc, rc) => return true,
            ((Some(lc), _), (None, Some(rcs))) if !rcs.iter().any(|rc| court_id_compat(rc, lc)) => return true,
            ((None, Some(lcs)), (Some(rc), _)) if !lcs.iter().any(|lc| court_id_compat(lc, rc)) => return true,
            ((None, Some(lcs)), (None, Some(rcs))) if !lcs.iter().any(|lc| rcs.iter().any(|rc| court_id_compat(lc, rc))) => return true,
            _ => {}
        }
    }
    if left.court.is_none() || right.court.is_none() {
        fn span_court(c: &Citation) -> Option<&str> {
            crate::resolve::explicit_court_tag(&c.span.text)
                .or_else(|| crate::resolve::parenthetical_court_abbrev(&c.span.text))
                .or_else(|| c.fields.court_text.as_deref().map(str::trim).filter(|ct| (2..=6).contains(&ct.len()) && ct.bytes().all(|b| b.is_ascii_uppercase())))
                .filter(|tag| !matches!(*tag, "QL" | "WL" | "LEXIS" | "CARILAW" | "CCH" | "SOQUIJ"))
        }
        if let (Some(lt), Some(rt)) = (span_court(left), span_court(right)) {
            let compat = |g: &str, f: &str| matches!(g, "CA" | "HC" | "FC" | "SC") && (f.ends_with(g) || f.starts_with(g));
            if !lt.eq_ignore_ascii_case(rt) && !compat(lt, rt) && !compat(rt, lt) { return true; }
        }
    }
    let us_tier = |c: &Citation| if c.court.as_ref().is_some_and(|c| c.id == "scotus") { Some(3u8) } else {
        match c.fields.reporter_id.as_deref() {
            Some("us" | "s-ct" | "l-ed") => Some(3),
            Some("f-2d" | "f-3d" | "f-4th" | "f-appx") => Some(2),
            Some("f-supp" | "b-r" | "fed-cl") => Some(1),
            _ => None,
        }
    };
    if let (Some(lt), Some(rt)) = (us_tier(left), us_tier(right)) { if lt != rt { return true; } }
    let reporter = |c: &Citation| c.fields.reporter_canonical.as_deref().or(c.fields.reporter.as_deref()).map(fold);
    // Two cites to one reporter name one decision only at one volume and page, in one edition, with one key.
    // Exception: year-led reporters where volume "1" is omitted in one citation (`[1969] I.R. 24` vs `[1969] 1 I.R. 24`).
    if left.format == Some(Format::Reporter) && right.format == Some(Format::Reporter)
        && reporter(left).is_some() && reporter(left) == reporter(right)
    {
        let omitted_vol1 = left.fields.year.is_some()
            && left.fields.year == right.fields.year
            && left.fields.page.is_some()
            && left.fields.page == right.fields.page
            && matches!((left.fields.volume.as_deref(), right.fields.volume.as_deref()), (None, Some("1")) | (Some("1"), None));
        if (!omitted_vol1 && left.fields.volume != right.fields.volume)
            || left.fields.page != right.fields.page
            || (left.fields.reporter_id.is_some() && right.fields.reporter_id.is_some() && left.fields.reporter_id != right.fields.reporter_id)
            || (!omitted_vol1 && matches!(&keys, [Some(l), Some(r)] if l != r))
        {
            return true;
        }
    }
    let year = |c: &Citation| c.fields.year.as_deref().and_then(|y| y.trim_matches(|ch: char| !ch.is_ascii_digit()).parse::<i32>().ok());
    matches!((year(left), year(right)), (Some(l), Some(r)) if (l - r).abs() > 2)
}

fn share_metadata(text: &str, citations: &mut [Citation], members: &[usize]) {
    let last = &citations[*members.last().unwrap()];
    if crate::metadata::parenthetical_date(last).is_some() {
        let end = last.full_span.end;
        let first = &mut citations[members[0]];
        if end > first.full_span.end { first.full_span = crate::find::span(text, first.full_span.start..end); }
    }
    let first = &citations[members[0]];
    let (parties, style, short_name, explicit_short_name) = (
        first.parties.clone(), first.style.clone(), first.short_name.clone(), first.explicit_short_name.clone(),
    );
    let court = members.iter().find_map(|&at| (!citations[at].is_ambiguous()).then(|| citations[at].court.clone()).flatten())
        .or_else(|| members.iter().find_map(|&at| citations[at].court.clone()));
    let jurisdiction = members.iter().find_map(|&at| (!citations[at].is_ambiguous()).then(|| citations[at].jurisdiction.clone()).flatten())
        .or_else(|| members.iter().find_map(|&at| citations[at].jurisdiction.clone()));
    if let Some(jur) = jurisdiction.as_deref() {
        for &at in members {
            if let Some(idx) = disambiguate_reporter_by_jur(&citations[at], jur) {
                let m = &mut citations[at];
                m.interpretations[idx].selected = true;
                m.interpretations[idx].reason = "parallel_jurisdiction".to_owned();
                m.fields.reporter_id = Some(m.interpretations[idx].id.clone());
                m.fields.reporter_canonical = Some(m.interpretations[idx].canonical.clone());
                m.jurisdiction = m.interpretations[idx].jurisdiction.clone();
            }
        }
    }
    let year = members.iter().find_map(|&at| citations[at].fields.year.clone());
    let year_number = members.iter().find_map(|&at| citations[at].fields.year.as_ref().map(|_| citations[at].fields.year_number)).flatten();
    fn fill<T: Clone>(slot: &mut Option<T>, src: &Option<T>) { if slot.is_none() { slot.clone_from(src); } }
    for (rank, &at) in members.iter().enumerate() {
        let m = &mut citations[at];
        fill(&mut m.court, &court);
        fill(&mut m.jurisdiction, &jurisdiction);
        if m.fields.year.is_none() { m.fields.year.clone_from(&year); m.fields.year_number = year_number; }
        if rank == 0 { continue; }
        if m.authority == Authority::Journal {
            m.authority = Authority::Case;
            if m.format == Some(Format::Publication) { m.format = Some(Format::Reporter); }
        }
        fill(&mut m.parties, &parties);
        fill(&mut m.style, &style);
        fill(&mut m.short_name, &short_name);
        fill(&mut m.explicit_short_name, &explicit_short_name);
    }
}

/// Indices of the members of parallel group `group`, in document order. A citation outside any group is its own group.
pub fn members(citations: &[Citation], group: usize) -> Vec<usize> {
    let ms: Vec<_> = citations.iter().filter(|c| c.parallel_group == Some(group)).map(|c| c.index).collect();
    if ms.is_empty() { vec![group] } else { ms }
}

/// How strongly a consumer should prefer this citation within its group:
/// 0 neutral, 1 official reporter, 2 general reporter, 3 specialty reporter
/// or a reporter the registry does not know (or only knows unverified), 4
/// CanLII, 5 commercial database, 6 digest. Lower is better.
pub fn rank(citation: &Citation) -> u8 {
    let kind = key::selected_reporter(citation, registry::registry())
        // An unverified registry entry is no evidence of kind.
        .filter(|(reporter, _)| reporter.verified())
        .map(|(reporter, _)| reporter.kind());
    match (citation.format, kind) {
        (Some(Format::Neutral), _) => 0,
        (_, Some(ReporterKind::Digest)) => 6,
        (Some(Format::Database), _) | (_, Some(ReporterKind::Database)) => 5,
        (Some(Format::CanLii), _) => 4,
        (_, Some(ReporterKind::Official)) => 1,
        (_, Some(ReporterKind::General)) => 2,
        (_, Some(ReporterKind::Specialty)) | (_, None) => 3,
    }
}

/// The member of parallel group `group` a consumer keeping one citation per
/// decision should keep: neutral > official reporter > general > specialty >
/// CanLII > commercial database > digest; the earliest wins a tie.
pub fn preferred(citations: &[Citation], group: usize) -> usize {
    members(citations, group)
        .into_iter()
        .filter_map(|index| citations.iter().find(|citation| citation.index == index))
        .min_by_key(|citation| (rank(citation), citation.index))
        .map_or(group, |citation| citation.index)
}
