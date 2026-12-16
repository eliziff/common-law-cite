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
    citation.form == Form::Full
        && match citation.authority {
            Authority::Case => true,
            Authority::Unknown => matches!(
                citation.format,
                Some(Format::Neutral | Format::Reporter | Format::CanLii | Format::Database)
            ),
            _ => false,
        }
}

fn unstyled_report_like(citation: &Citation) -> bool {
    citation.form == Form::Full
        && citation.authority == Authority::Journal
        && citation.style.is_none()
        && citation.span.text.starts_with(['(', '['])
        && citation.fields.reporter.as_deref().is_some_and(|surface| {
            !surface.contains("Rev")
                && !surface.contains("Law")
                && !surface.contains("Jour")
                && !registry::registry().any_journal_by_surface(surface, registry::Journal::verified)
        })
}

fn joinable(text: &str, previous: &Citation, current: &Citation) -> bool {
    if !case_like(previous) || (!case_like(current) && !(unstyled_report_like(current) && (previous.style.is_some() || previous.parallel_group.is_some()))) {
        return false;
    }
    if current.style.is_some() || current.signal.is_some() {
        return false;
    }
    let start = current.full_span.start;
    // A shared trailing court/date extends the first full span across its
    // parallels. Compare the core and its own locators, while still excluding
    // citations nested inside an explanatory parenthetical.
    let end = if previous.full_span.end > start {
        if previous.parentheticals.iter().any(|part|
            part.span.start <= current.span.start && current.span.start < part.span.end) {
            return false;
        }
        previous.pinpoints.iter().map(|pin| pin.span.end)
            .chain(previous.parentheticals.iter().map(|part| part.span.end))
            .filter(|end| *end <= start).max().unwrap_or(previous.span.end)
            .max(previous.span.end)
    } else { previous.full_span.end };
    if start < end {
        return false;
    }
    let Some(gap) = text.get(end..start) else {
        return false;
    };
    let gap_ok = if gap.chars().all(|c| c == ',' || c.is_whitespace()) {
        // Comma-separated (`2015 SCC 5, [2015] 1 SCR 331`) or same-line space-separated parallel.
        gap.contains(',')
            || previous.full_span.text.trim_end().ends_with(',')
            || (!gap.contains('\n') && (previous.style.is_some() || previous.parallel_group.is_some() || previous.format != current.format))
    } else if crate::text::has_blank_line(gap) {
        false
    } else {
        // Semicolon (`FCAFC 272; 135 FCR`), colon (`INSC 496 : 6 SCC 162`), equals (`AIR 2005 SC 1 = (2005) 3 SCC 1`),
        // slash, or parenthesized/bracketed parallel (`(1860) 2 El & El 695 [121 ER 261]`).
        let enclosed = |open: &str, close: char| {
            let trimmed = gap.trim();
            let opens_ok = trimmed == open
                || (open == "["
                    && trimmed.ends_with('[')
                    && trimmed[..trimmed.len() - 1].trim().len() <= 40
                    && crate::text::starts_ascii_ci(trimmed.trim_start_matches([',', ' ']), &["per ", "coram "]));
            opens_ok && text.get(current.full_span.end..).is_some_and(|a| a.trim_start().starts_with(close))
        };
        ((previous.style.is_some() || previous.parallel_group.is_some())
            && gap.split_once(';').is_some_and(|(b, a)| a.trim().is_empty() && !a.contains(';') && matches!(b.trim(), "" | "CA" | "FC" | "SC" | "HC" | "PC")))
            || gap.chars().all(|c| c == ':' || c.is_whitespace())
            || gap.chars().all(|c| c == '/' || c.is_whitespace())
            || gap.chars().all(|c| c == '=' || c.is_whitespace())
            || enclosed("(", ')')
            || enclosed("[", ']')
    };
    gap_ok && !distinct(previous, current)
}

/// Readings that always name two different decisions.
pub fn distinct(left: &Citation, right: &Citation) -> bool {
    if left.is_ambiguous() || right.is_ambiguous() { return true; }
    if let (Some(ls), Some(rs)) = (left.explicit_short_name.as_deref(), right.explicit_short_name.as_deref()) {
        if fold(ls) != fold(rs) {
            return true;
        }
    }
    let keys = [key::identity(left), key::identity(right)];
    // Evidence-backed aliases can contradict a printed parallel even when
    // the two members use different reporters and have no written courts.
    fn canonical<'a>(citation: &'a Citation, key: Option<&'a str>) -> Option<&'a str> {
        citation.alias.as_ref().map(|target| target.key.as_str()).or(key.filter(|_| citation.format == Some(Format::Neutral)))
    }
    fn neutral_division_compatible(left: &Citation, right: &Citation) -> bool {
        if left.format != Some(Format::Neutral) || right.format != Some(Format::Neutral) { return false; }
        let (Some(ly), Some(ry), Some(ln), Some(rn)) = (
            left.fields.year.as_deref(), right.fields.year.as_deref(),
            left.fields.number.as_deref(), right.fields.number.as_deref(),
        ) else { return false };
        if ly != ry || ln != rn { return false; }
        let (Some(lc), Some(rc)) = (left.court.as_ref().map(|c| c.id.as_str()), right.court.as_ref().map(|c| c.id.as_str())) else { return false };
        lc.strip_prefix(rc).is_some_and(|r| r.starts_with('-')) || rc.strip_prefix(lc).is_some_and(|r| r.starts_with('-'))
    }
    let same_neutral_parent = neutral_division_compatible(left, right);
    if !same_neutral_parent {
        if let (Some(left), Some(right)) = (canonical(left, keys[0]), canonical(right, keys[1])) {
            if left != right { return true; }
        }
        // A decision has one neutral citation and one CanLII identifier.
        if left.format == right.format && matches!(left.format, Some(Format::Neutral | Format::CanLii)) {
            let identity = |citation: &Citation, key: Option<&str>| key.map(str::to_owned).unwrap_or_else(||
                format!("{:?}:{:?}:{:?}", citation.fields.year, citation.fields.series, citation.fields.number));
            if identity(left, keys[0]) != identity(right, keys[1]) {
                return true;
            }
        }
    }
    let reg = registry::registry();
    fn explicit_or_reporter_courts<'a>(citation: &'a Citation, reg: &registry::Registry) -> (Option<&'a str>, Option<registry::StrSlice>) {
        if let Some(court) = &citation.court {
            return (Some(court.id.as_str()), None);
        }
        let courts = key::selected_reporter(citation, reg)
            .map(|(rep, _)| rep)
            .or_else(|| citation.fields.reporter_id.as_deref().and_then(|id| reg.reporter(id)))
            .map(|rep| rep.courts())
            .filter(|courts| !courts.is_empty());
        (None, courts)
    }
    if !same_neutral_parent {
        match (explicit_or_reporter_courts(left, reg), explicit_or_reporter_courts(right, reg)) {
            ((Some(lc), _), (Some(rc), _)) if lc != rc => return true,
            ((Some(lc), _), (None, Some(rc_list))) if !rc_list.iter().any(|rc| rc == lc) => return true,
            ((None, Some(lc_list)), (Some(rc), _)) if !lc_list.iter().any(|lc| lc == rc) => return true,
            ((None, Some(lc_list)), (None, Some(rc_list)))
                if !lc_list.iter().any(|lc| rc_list.iter().any(|rc| rc == lc)) =>
            {
                return true;
            }
            _ => {}
        }
    }
    if left.court.is_none() || right.court.is_none() {
        fn span_court_tag(c: &Citation) -> Option<&str> {
            crate::resolve::explicit_court_tag(&c.span.text)
                .or_else(|| crate::resolve::parenthetical_court_abbrev(&c.span.text))
                .or_else(|| c.fields.court_text.as_deref().map(str::trim).filter(|ct| (2..=6).contains(&ct.len()) && ct.bytes().all(|b| b.is_ascii_uppercase())))
        }
        if let (Some(lt), Some(rt)) = (span_court_tag(left), span_court_tag(right)) {
            let compat = |g: &str, f: &str| matches!(g, "CA" | "HC" | "FC" | "SC") && (f.ends_with(g) || f.starts_with(g));
            if !lt.eq_ignore_ascii_case(rt) && !compat(lt, rt) && !compat(rt, lt) {
                return true;
            }
        }
    }
    fn us_court_tier(citation: &Citation) -> Option<u8> {
        if citation.court.as_ref().is_some_and(|c| c.id == "scotus") {
            return Some(3);
        }
        match citation.fields.reporter_id.as_deref() {
            Some("us" | "s-ct" | "l-ed") => Some(3),
            Some("f-2d" | "f-3d" | "f-4th" | "f-appx") => Some(2),
            Some("f-supp" | "b-r" | "fed-cl") => Some(1),
            _ => None,
        }
    }
    if let (Some(lt), Some(rt)) = (us_court_tier(left), us_court_tier(right)) {
        if lt != rt {
            return true;
        }
    }
    let reporter = |citation: &Citation| {
        citation
            .fields
            .reporter_canonical
            .as_deref()
            .or(citation.fields.reporter.as_deref())
            .map(fold)
    };
    // Two cites to one reporter name one decision only at one volume and page, in one of its editions, with one key.
    if left.format == Some(Format::Reporter) && right.format == Some(Format::Reporter)
        && reporter(left).is_some() && reporter(left) == reporter(right)
    {
        if left.fields.volume != right.fields.volume || left.fields.page != right.fields.page
            || (left.fields.reporter_id.is_some() && right.fields.reporter_id.is_some()
                && left.fields.reporter_id != right.fields.reporter_id) {
            return true;
        }
        if let [Some(left), Some(right)] = &keys {
            if left != right { return true; }
        }
    }
    let year = |citation: &Citation| {
        citation
            .fields
            .year
            .as_deref()
            .and_then(|year| year.trim_matches(|c: char| !c.is_ascii_digit()).parse::<i32>().ok())
    };
    if let (Some(left_year), Some(right_year)) = (year(left), year(right)) {
        if (left_year - right_year).abs() > 2 {
            return true;
        }
    }
    false
}

fn share_metadata(text: &str, citations: &mut [Citation], members: &[usize]) {
    let last = &citations[*members.last().unwrap()];
    if crate::metadata::parenthetical_date(last).is_some() {
        let end = last.full_span.end;
        let first = &mut citations[members[0]];
        if end > first.full_span.end {
            first.full_span = crate::find::span(text, first.full_span.start..end);
        }
    }
    let first = &citations[members[0]];
    let parties = first.parties.clone();
    let style = first.style.clone();
    let short_name = first.short_name.clone();
    let explicit_short_name = first.explicit_short_name.clone();
    let court = members.iter().find_map(|&at| citations[at].court.clone());
    let jurisdiction = members.iter().find_map(|&at| citations[at].jurisdiction.clone());
    let year = members.iter().find_map(|&at| citations[at].fields.year.clone());
    let year_number = members.iter().find_map(|&at| citations[at].fields.year.as_ref().map(|_| citations[at].fields.year_number)).flatten();
    fn fill<T: Clone>(slot: &mut Option<T>, src: &Option<T>) {
        if slot.is_none() { slot.clone_from(src); }
    }
    for (rank, &at) in members.iter().enumerate() {
        let member = &mut citations[at];
        fill(&mut member.court, &court);
        fill(&mut member.jurisdiction, &jurisdiction);
        if member.fields.year.is_none() {
            member.fields.year.clone_from(&year);
            member.fields.year_number = year_number;
        }
        if rank == 0 { continue; }
        if member.authority == Authority::Journal {
            member.authority = Authority::Case;
            if member.format == Some(Format::Publication) {
                member.format = Some(Format::Reporter);
            }
        }
        fill(&mut member.parties, &parties);
        fill(&mut member.style, &style);
        fill(&mut member.short_name, &short_name);
        fill(&mut member.explicit_short_name, &explicit_short_name);
    }
}

/// Indices of the members of parallel group `group` (the group's first
/// index), in document order. A citation outside any group is its own group.
pub fn members(citations: &[Citation], group: usize) -> Vec<usize> {
    let members = citations
        .iter()
        .filter(|citation| citation.parallel_group == Some(group))
        .map(|citation| citation.index)
        .collect::<Vec<_>>();
    if members.is_empty() {
        vec![group]
    } else {
        members
    }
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
