//! Discover non-core references: bare case names, defined short forms, pre-`of` locators, and `At <pin>` ibids.

use super::style::{signal, span};
use super::{apply_tail, blank_citation, generic_party, CitationRanges, Hit};
use crate::metadata::{self, TailRules};
use crate::model::{Authority, Citation, Form, Pinpoint, PinpointKind};
use crate::text::{
    count_digits, in_word_list, is_ascii_word_byte, is_year_bytes, javascript_whitespace, line_end_of,
    line_start_of, line_window_end, prev_ascii_word, starts_digit, trim_hws_end, trim_hws_start,
    window_end, window_start, word_list,
};

fn push_ref(taken: &mut CitationRanges, found: &mut Vec<Citation>, citation: Citation) {
    let start = citation.signal.as_ref().map_or(citation.full_span.start, |s| s.start.min(citation.full_span.start));
    taken.push(start..citation.full_span.end);
    found.push(citation);
}

#[inline]
fn is_ascii_word_boundary(bytes: &[u8], start: usize, end: usize) -> bool {
    (start == 0 || !is_ascii_word_byte(bytes[start - 1])) && (end >= bytes.len() || !is_ascii_word_byte(bytes[end]))
}

#[inline]
fn has_open_paren(s: &str) -> bool { s.bytes().filter(|&b| b == b'(').count() > s.bytes().filter(|&b| b == b')').count() }

#[inline]
fn has_adjacent_uppercase(bytes: &[u8]) -> bool {
    bytes.windows(2).any(|w| w[0].is_ascii_uppercase() && w[1].is_ascii_uppercase())
}

#[inline]
fn is_upper_acronym(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_uppercase())
}

#[inline]
fn line_limit(text: &str, taken: &CitationRanges, end: usize, max_end: usize) -> usize {
    taken.next_start(end, max_end).min(line_window_end(text, end, max_end.saturating_sub(end)))
}

#[inline]
fn paren_after_ws(s: &str) -> Option<(usize, &str)> {
    let trimmed = trim_hws_start(s);
    let ws = s.len() - trimmed.len();
    let rest = (ws > 0).then(|| trimmed.strip_prefix('('))??;
    Some((ws, rest))
}

#[inline]
fn is_cap_word(w: &str, min_chars: usize, allow_amp: bool) -> bool {
    w.chars().count() >= min_chars && w.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && w.chars().all(|c| c.is_ascii_alphabetic() || matches!(c, '\'' | '\u{2019}' | '-') || (allow_amp && c == '&'))
}

/// Expand a right-hand case party match (`Kirkinis` in `Hlumisa v Kirkinis`) backward across `v.`/`c.`.
fn expand_versus_left(text: &str, matched: Hit, floor: usize) -> Option<Hit> {
    let before = text.get(floor..matched.start)?;
    let trimmed = before.trim_end_matches([' ', '\t']);
    if trimmed.len() == before.len() { return None; }
    let w = trimmed.trim_end_matches('.');
    let prev = w.rsplit(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("");
    let valid = match trimmed.len() - w.len() {
        0 => crate::text::matches_ascii_ci(prev, &["v", "vs", "versus", "c"]),
        1 => crate::text::matches_ascii_ci(prev, &["v", "vs", "c"]),
        _ => false,
    };
    valid.then(|| super::style::case_style_start(text, matched.end, floor)).filter(|&start| start < matched.start)
        .map(|start| start..matched.end)
}

fn legislation_authority_from_title(title: &str) -> Authority {
    if title.ends_with("Regulation") || title.ends_with("Regulations") { Authority::Regulation }
    else if title.ends_with("Rules") { Authority::CourtRule }
    else if title.ends_with("Constitution") || title.ends_with("Charter") { Authority::Constitution }
    else if title.ends_with("Treaty") || title.ends_with("Convention") { Authority::Treaty } else { Authority::Statute }
}

/// Shared tail-parsing + overlap-guard + citation-push helper for reference matchers.
#[allow(clippy::too_many_arguments)]
fn try_push_tail_reference(
    text: &str, written: Hit, max_end: usize, authority: Authority, reason: &str,
    with_signal: bool, pin_ok: impl FnOnce(&metadata::Tail) -> bool,
    taken: &mut CitationRanges, found: &mut Vec<Citation>,
) -> bool {
    let previous_end = if with_signal { taken.previous_end(written.start) } else { 0 };
    let limit = line_limit(text, taken, written.end, max_end);
    let tail = metadata::tail(text, written.end, limit, TailRules::default());
    if !pin_ok(&tail) || taken.overlaps(&(written.start..tail.end)) { return false; }
    let start = written.start;
    let mut citation = name_reference(text, written.clone(), written, authority, reason, tail);
    if with_signal { citation.signal = signal(text, previous_end, start); }
    push_ref(taken, found, citation);
    true
}

/// Keep the title distinct from the whole reference in "s 44 of the PRA" and "Act - s 44".
fn name_reference(
    text: &str, name: Hit, written: Hit, authority: Authority, reason: &str, mut tail: metadata::Tail,
) -> Citation {
    let mut citation = blank_citation(text, Form::Reference, authority, written.clone(), reason, false);
    let title = if authority.is_legislation() {
        name.end - crate::text::without_article(&text[name.clone()]).len()..name.end
    } else { name.clone() };
    citation.style = Some(span(text, title));
    citation.short_name = Some(text[name].to_owned());
    citation.full_span = span(text, written.start..tail.end.max(written.end));
    let (short, short_span) = (tail.short.take(), tail.short_span.take());
    apply_tail(&mut citation, &mut tail);
    if short.is_some() { (citation.explicit_short_name, citation.fields.explicit_short_span) = (short, short_span); }
    citation
}

fn trailing_short_form(
    text: &str, name_end: usize, name_text: &str, authority: Authority, limit: usize,
) -> Option<(String, crate::Span)> {
    let paren = metadata::citation_parenthetical(text, name_end, limit)?;
    if !text[name_end..paren.start].trim_matches(|c: char| super::javascript_whitespace(c) || c == ',').is_empty() {
        return None;
    }
    let content = text[paren.start + 1..paren.end - 1].trim();
    let short = metadata::defined_short_form(content)
        .filter(|s| !authority.is_legislation() || super::names_instrument(name_text, s)).map(str::to_owned)
        .or_else(|| super::title_matches_leg_short(authority, name_text, content))?;
    Some((short, span(text, paren)))
}

/// A provision linked with "of" owns the title even when a comma and
/// another provision follow: "Article 6 of the Charter, Article 7 ...".
fn leading_provision(text: &str, name: Hit, authority: Authority, taken: &CitationRanges) -> Option<Citation> {
    if !authority.is_legislation() { return None; }
    let (pin, pins) = metadata::pre_locator(text, taken.previous_end(name.start), name.start, !instrument_noun(&text[name.clone()]))?;
    let mut tail = metadata::Tail { end: name.end, ..Default::default() };
    tail.append_group(text, pin.start, pins, pin.end);
    let limit = taken.next_start(name.end, line_window_end(text, name.end, 120));
    if let Some((short, short_span)) = trailing_short_form(text, name.end, &text[name.clone()], authority, limit) {
        tail.end = short_span.end;
        (tail.short, tail.short_span) = (Some(short), Some(short_span));
    }
    Some(name_reference(text, name.clone(), pin.start..name.end, authority, "pre_of_named_source", tail))
}

pub(crate) fn is_non_statute_acronym(acronym: &str) -> bool {
    crate::text::in_word_list("non_statute_acronym", acronym)
}

fn trim_leading_case_signals(text: &str, mut cur: usize, end: usize) -> Option<Hit> {
    while cur < end {
        cur = end - text[cur..end].trim_start_matches(javascript_whitespace).len();
        let next_ws = text[cur..end].find(javascript_whitespace).map_or(end, |idx| cur + idx);
        let word = text[cur..next_ws].trim_end_matches([',', '.']);
        if crate::text::matches_ascii_ci(word, crate::text::word_list("ref_case_signals")) { cur = next_ws; }
        else { break; }
    }
    (cur < end).then_some(cur..end)
}

#[derive(Default)]
struct ReferenceCues {
    crown: Vec<Hit>,
    applicant: Vec<Hit>,
    legislation: Vec<aho_corasick::Match>,
    pinpoints: Vec<aho_corasick::Match>,
}

fn merged_cue_windows(text: &str, hits: &[Hit], back: usize, fwd: usize) -> Vec<Hit> {
    let bytes = text.as_bytes();
    super::merge_ranges(hits.iter().map(|hit| {
        let mut ws = window_start(text, hit.start, back);
        while ws > 0 && is_ascii_word_byte(bytes[ws - 1]) { ws -= 1; }
        let mut we = window_end(text, hit.end, fwd);
        while we < bytes.len() && is_ascii_word_byte(bytes[we]) { we += 1; }
        ws..we
    }).collect())
}

/// Scan once, then let the readers claim matches in their usual priority order.
fn reference_cues(text: &str) -> ReferenceCues {
    use aho_corasick::{AhoCorasick, MatchKind};
    #[derive(Clone, Copy)]
    enum Cue { Crown, Applicant, Legislation, Pinpoint }
    static INDEX: std::sync::LazyLock<(AhoCorasick, Vec<Cue>)> = std::sync::LazyLock::new(|| {
        let groups: &[(Cue, &[&str])] = &[
            (Cue::Crown, &["R v", "R. v", "R c", "R. c", "Attorney General", "Attorney\tGeneral"]),
            (Cue::Applicant, &["R (", "R. (", "R("]),
            (Cue::Legislation, &["Regulations", "Regulation", "Act", "Code", "Rules", "Ordinance",
                "Charter", "Constitution", "Treaty", "Convention", "Directive"]),
            (Cue::Pinpoint, &[" at ", " at\t", "\nat ", "\nat\t", "(at ", "[at "])];
        let (patterns, owners): (Vec<&str>, Vec<Cue>) = groups.iter()
            .flat_map(|&(cue, words)| words.iter().map(move |&w| (w, cue))).unzip();
        (AhoCorasick::builder().match_kind(MatchKind::LeftmostLongest).kind(Some(aho_corasick::AhoCorasickKind::DFA)).build(patterns).expect("reference cues"), owners)
    });
    let (ac, owners) = &*INDEX;
    let mut cues = ReferenceCues::default();
    for hit in ac.find_iter(text) {
        match owners[hit.pattern().as_usize()] {
            Cue::Crown => cues.crown.push(hit.start()..hit.end()),
            Cue::Applicant => cues.applicant.push(hit.start()..hit.end()),
            Cue::Legislation => cues.legislation.push(hit),
            Cue::Pinpoint if cues.pinpoints.last().is_none_or(|p| p.end() <= hit.start()) => cues.pinpoints.push(hit),
            Cue::Pinpoint => {}
        }
    }
    cues
}

/// Search each distinct spelling once. The same spelling may be introduced
/// by several citations, each with its own range of eligible references.
struct Occurrences { slots: Vec<usize>, starts: Vec<Vec<usize>> }

impl Occurrences {
    fn new<'a>(text: &str, names: impl Iterator<Item = &'a str>) -> Self {
        let (mut patterns, mut unique) = (Vec::new(), crate::fx::FxMap::default());
        let slots = names.map(|n| *unique.entry(n).or_insert_with(|| { patterns.push(n); patterns.len() - 1 })).collect();
        let mut starts = vec![Vec::new(); patterns.len()];
        let bytes = text.as_bytes();
        if patterns.len() <= 3 {
            for (idx, &name) in patterns.iter().enumerate() {
                starts[idx].extend(memchr::memmem::Finder::new(name).find_iter(bytes));
            }
        } else if !patterns.is_empty() {
            if patterns.iter().any(|p| p.len() < 2) {
                let ac = aho_corasick::AhoCorasick::new(&patterns).expect("name automaton");
                for m in ac.find_overlapping_iter(text) { starts[m.pattern().as_usize()].push(m.start()); }
            } else {
                #[inline(always)]
                fn h2(b0: u8, b1: u8) -> usize {
                    (((b0 as usize) << 5) ^ (b1 as usize) ^ ((b0 as usize) >> 3)) & 4095
                }
                let mut first_ok = [false; 256];
                let mut buckets = [u32::MAX; 4096];
                let mut nodes: Vec<(u32, u32)> = Vec::with_capacity(patterns.len());
                for (pidx, &pat) in patterns.iter().enumerate() {
                    let pb = pat.as_bytes();
                    first_ok[pb[0] as usize] = true;
                    let slot = &mut buckets[h2(pb[0], pb[1])];
                    let prev = *slot;
                    *slot = nodes.len() as u32;
                    nodes.push((pidx as u32, prev));
                }
                let lim = bytes.len().saturating_sub(1);
                let mut i = 0usize;
                while i < lim {
                    let b0 = bytes[i];
                    if first_ok[b0 as usize] {
                        let mut cur = buckets[h2(b0, bytes[i + 1])];
                        while cur != u32::MAX {
                            let (pidx, next) = nodes[cur as usize];
                            let pb = patterns[pidx as usize].as_bytes();
                            if bytes[i..].starts_with(pb) { starts[pidx as usize].push(i); }
                            cur = next;
                        }
                    }
                    i += 1;
                }
            }
        }
        Self { slots, starts }
    }

    fn iter(&self) -> impl Iterator<Item = &[usize]> { self.slots.iter().map(|&s| self.starts[s].as_slice()) }
}

/// Non-overlapping occurrences wholly inside the requested range.
fn within(starts: &[usize], len: usize, range: Hit) -> impl Iterator<Item = Hit> + '_ {
    let mut resume = range.start;
    let first = starts.partition_point(|&start| start < resume);
    starts[first..].iter().take_while(move |&&s| s + len <= range.end).filter_map(move |&s| {
        (s >= resume).then(|| { resume = s + len; s..resume })
    })
}

fn has_case_context_before(text: &str, floor: usize, start: usize) -> bool {
    let before = text[floor..start].trim_end_matches(|c: char| javascript_whitespace(c) || "‘’'“\"".contains(c));
    let last_word = before.rsplit(|c: char| !c.is_alphabetic()).next().unwrap_or("");
    crate::text::matches_ascii_ci(last_word, &["in", "following", "citing", "applying", "distinguishing", "see", "per"])
}

fn is_titled_legislation_name(name: &str) -> bool {
    !crate::text::matches_ascii_ci(name, crate::text::word_list("titled_leg_exclude"))
        && name.rsplit_once(' ').is_some_and(|(_, last)| crate::text::in_word_list("titled_leg_nouns", last))
}

fn has_precedent_frame(text: &str, floor: usize, start: usize, end: usize) -> bool {
    if has_case_context_before(text, floor, start) { return true; }
    let before = &text[line_start_of(text, start).max(floor)..start];
    if has_open_paren(before) { return true; }
    let bt = before.trim_end_matches([' ', '\t', '‘', '’', '\'', '“', '"']);
    if bt.ends_with([';', '(']) { return true; }
    let prev_word = bt.rsplit(|c: char| !c.is_alphabetic()).next().unwrap_or("");
    if crate::text::matches_ascii_ci(prev_word, word_list("precedent_preps")) { return true; }
    let next_word = text[end..].trim_start_matches([' ', '\t', ',', '’', '\'', 's'])
        .split(|c: char| !c.is_alphabetic()).next().unwrap_or("");
    crate::text::matches_ascii_ci(next_word, word_list("precedent_frame_next"))
}

fn is_person_or_litigant(text: &str, start: usize, after_trim: &str) -> bool {
    let prev = trim_hws_end(&text[..start]).rsplit(|c: char| !c.is_ascii_alphabetic() && c != '.').next().unwrap_or("");
    let honorific = in_word_list("person_honorifics", prev.trim_end_matches('.'));
    let next = crate::text::next_ascii_word(after_trim);
    honorific || in_word_list("person_post_titles", next) || crate::text::starts_ascii_ci(after_trim, word_list("person_verbs"))
}

/// Bare case-name references and names conjoined to the preceding citation.
pub(super) fn case_name_references(
    text: &str, citations: &[Citation], early_references: bool, units: Option<&[crate::UnitRange]>, tier: crate::Tier,
) -> Vec<Citation> {
    let (allow_moderate, allow_aggressive) = (
        matches!(tier, crate::Tier::Moderate | crate::Tier::Aggressive), tier == crate::Tier::Aggressive);
    let mut names: Vec<(String, usize, usize, Authority)> = Vec::with_capacity(citations.len());
    for c in citations.iter().filter(|c| c.form == Form::Full) {
        crate::authority_table::push_case_reference_names(c, |n| {
            names.push((n, c.span.end, c.full_span.start, c.authority));
        });
    }
    names.sort_by_key(|(name, ..)| std::cmp::Reverse(name.len()));
    names.dedup_by(|l, r| l.0 == r.0);
    let mut taken = CitationRanges::new(citations.iter().map(|c| {
        c.signal.as_ref().map_or_else(|| c.written_start(), |s| s.start.min(c.written_start()))..c.full_span.end
    }));
    let occurrences = Occurrences::new(text, names.iter().map(|(n, ..)| n.as_str()));
    let (caption_lower_cell, litigant_names_cell) = (std::cell::OnceCell::new(), std::cell::OnceCell::new());
    let get_caption_lower = || -> &str {
        caption_lower_cell.get_or_init(|| {
            if let Some(u) = units.filter(|u| u.iter().any(|r| r.kind == crate::UnitKind::Caption)) {
                u.iter().filter(|r| r.kind == crate::UnitKind::Caption).filter_map(|r| text.get(r.start..r.end)).collect::<Vec<_>>().join(" ").to_ascii_lowercase()
            } else { text[..text.char_indices().nth(1200).map_or(text.len(), |(i, _)| i)].to_ascii_lowercase() }
        })
    };
    let get_litigant_names = || -> &std::collections::HashSet<String> {
        litigant_names_cell.get_or_init(|| {
            let p1 = crate::text::grammar_re!("ref.litigant-title");
            let p2 = crate::text::grammar_re!("ref.litigant-role");
            p1.captures_iter(text).chain(p2.captures_iter(text)).filter_map(|c| c.name("name").map(|n| n.as_str().to_ascii_lowercase())).collect()
        })
    };
    let (mut found, mut matches): (Vec<Citation>, Vec<Hit>) = (Vec::new(), Vec::new());
    let registry = crate::registry::registry();
    for ((name, after, before, authority), starts) in names.into_iter().zip(occurrences.iter()) {
        let (is_full_case_style, is_titled_statute) = (
            authority == Authority::Case && (name.contains(" v ") || name.contains(" v. ")),
            authority.is_legislation() && is_titled_legislation_name(&name));
        let is_distinctive_party = authority == Authority::Case && name.chars().count() >= 5;
        let in_caption = allow_aggressive && is_distinctive_party && get_caption_lower().contains(&name.to_ascii_lowercase());
        let is_doc_litigant = allow_aggressive && is_distinctive_party && !is_full_case_style
            && !name.contains(' ') && get_litigant_names().contains(&name.to_ascii_lowercase());
        matches.clear();
        if early_references || is_full_case_style || is_titled_statute || is_distinctive_party {
            matches.extend(within(starts, name.len(), 0..before));
        }
        let early_len = matches.len();
        matches.extend(within(starts, name.len(), after..text.len()));
        let need_sort = early_len > 0 && before > after;
        if need_sort { matches.sort_by_key(|r| (r.start, r.end)); matches.dedup(); }
        for (idx, matched) in matches.iter().enumerate() {
            let (start, end) = (matched.start, matched.end);
            let is_early = if need_sort { end <= before } else { idx < early_len };
            if !crate::text::whole_words(text, start, end) || taken.overlaps(matched)
                || (authority.is_legislation() && continues_title(&name, &text[end..]))
                || (!authority.is_legislation() && authority != Authority::Case && !name.contains(' ')
                    && title_before_pin(text, end, taken.previous_end(start)).is_some_and(|t| t.start < start))
            { continue; }
            if !allow_moderate && !allow_aggressive && !is_full_case_style && !authority.is_legislation()
                && !metadata::tail_can_have_pinpoint_or_paren(text, end, text.len())
            {
                let raw_before = &text[window_start(text, start, 64)..start];
                let may_pre = authority == Authority::Case && metadata::ends_with_pre_of_connector(raw_before);
                let trimmed = raw_before.trim_end_matches(javascript_whitespace);
                let tb = trimmed.as_bytes();
                let may_conj = !is_early && tb.last().is_some_and(|&b| matches!(b, b'&' | b'd' | b'D' | b't' | b'T'));
                let may_vs = authority == Authority::Case && trimmed.len() < raw_before.len()
                    && tb.last().is_some_and(|&b| matches!(b, b'.' | b'v' | b'V' | b's' | b'S' | b'c' | b'C'));
                if !may_pre && !may_conj && !may_vs { continue; }
            }
            let previous_end = taken.previous_end(start);
            let mut matched_span = (authority == Authority::Case && !is_full_case_style)
                .then(|| expand_versus_left(text, matched.clone(), previous_end))
                .flatten().filter(|exp| !taken.overlaps(exp)).unwrap_or_else(|| matched.clone());
            if authority == Authority::Case && !text[matched_span.clone()].ends_with(')') {
                if let Some((ws, inside)) = text.get(matched_span.end..).and_then(paren_after_ws)
                    .and_then(|(ws, rest)| rest.split_once(')').map(|(c, _)| (ws, c)))
                    .filter(|&(_, c)| is_upper_acronym(c, 2, 6) && (registry.has_court_surface(c) || crate::resolve::is_court_tag(c)))
                {
                    let cand_end = matched_span.end + ws + inside.len() + 2;
                    if !taken.overlaps(&(matched_span.start..cand_end)) { matched_span.end = cand_end; }
                }
            }
            let (start, end) = (matched_span.start, matched_span.end);
            if let Some(mut citation) = leading_provision(text, matched_span.clone(), authority, &taken) {
                citation.signal = signal(text, previous_end, citation.span.start);
                push_ref(&mut taken, &mut found, citation);
                continue;
            }
            let next_start = taken.next_start(end, text.len());
            let need_tail = metadata::tail_can_have_pinpoint_or_paren(text, end, next_start);
            let after_prev = if previous_end > 0 { text[previous_end..start].trim_matches(javascript_whitespace) } else { "" };
            let conjoined_pre = !after_prev.is_empty()
                && matches!(after_prev.strip_prefix(',').unwrap_or(after_prev).trim_start(), "and" | "&" | "et");
            let need_line_end = need_tail || allow_moderate || allow_aggressive || conjoined_pre;
            let line_end = if need_line_end { line_end_of(text, end) } else { next_start };
            let limit = next_start.min(line_end);
            let mut tail = if need_tail {
                metadata::tail(text, end, limit, TailRules { leg_parens: authority.is_legislation(), ..TailRules::default() })
            } else { metadata::Tail { end, ..Default::default() } };
            if is_titled_statute && tail.pinpoints.is_empty() {
                if let Some(rest) = text.get(end..limit).map(|a| a.trim_start_matches([' ', '\t'])).and_then(|t| t.strip_prefix(['-', '\u{2013}', '\u{2014}'])) {
                    let pin_start = limit - rest.trim_start_matches([' ', '\t']).len();
                    if let Some((pins, pin_span)) = metadata::pinpoint_group(text, pin_start, limit, false).filter(|(p, _)| !p.is_empty()) {
                        (tail.pinpoints, tail.end) = (pins, pin_span.end);
                    }
                }
            }
            let mut written = matched_span.clone();
            if authority == Authority::Case && tail.pinpoints.is_empty() {
                if let Some((pin, pins)) = metadata::pre_locator(text, previous_end, start, false)
                    .filter(|(p, _)| !taken.overlaps(&(p.start..end)))
                {
                    written = pin.start..end;
                    tail.append_group(text, pin.start, pins, pin.end);
                }
            }
            let conjoined = conjoined_pre
                && text[end..limit].trim_start_matches(javascript_whitespace).chars().next().is_none_or(|c| ".;".contains(c));
            let is_titled_statute_hit = allow_moderate && is_titled_statute && {
                let after = &text[end..line_end];
                !text[line_start_of(text, start)..line_end].contains("....")
                    && !after.strip_prefix(" of ").is_some_and(|r| r.chars().next().is_some_and(char::is_uppercase))
                    && !after.strip_prefix(':').is_some_and(|r| r.trim_start().chars().next().is_some_and(char::is_uppercase))
                    && !trim_hws_start(after).split_whitespace().next().is_some_and(|w| {
                        in_word_list("statute_after_skip", w.trim_end_matches(|c: char| !c.is_alphabetic()))
                    })
            };
            let after_trim = if allow_moderate || allow_aggressive {
                text[end..line_end].trim_start_matches([' ', '\t'])
            } else { "" };
            let person_or_litigant = (allow_moderate || allow_aggressive) && is_distinctive_party && !is_full_case_style
                && tail.pinpoints.is_empty() && is_person_or_litigant(text, start, after_trim);
            let context_party = allow_moderate && is_distinctive_party && !person_or_litigant && tail.pinpoints.is_empty()
                && !crate::text::starts_ascii_ci(after_trim, &["v ", "v. ", "vs ", "vs. ", "versus ", "c ", "c. "])
                && has_case_context_before(text, previous_end, start);
            let bare_known = is_full_case_style || (allow_moderate && (is_titled_statute_hit || context_party))
                || (allow_aggressive && is_distinctive_party && !in_caption && !is_doc_litigant
                    && !person_or_litigant && has_precedent_frame(text, previous_end, start, end));
            if tail.pinpoints.is_empty() && !bare_known && (!conjoined || is_early) { continue; }
            let reason = if !tail.pinpoints.is_empty() || conjoined { "case_name_reference" }
                else if is_titled_statute { "statute_short_name" } else if is_full_case_style { "bare_case_style" }
                else if context_party { "context_case_party" } else { "bare_case_party" };
            let mut citation = name_reference(text, matched_span, written.clone(), authority, reason, tail);
            citation.signal = signal(text, previous_end, written.start);
            push_ref(&mut taken, &mut found, citation);
        }
    }
    bare_cue_references(text, units, &mut taken, &mut found);
    found
}

fn bare_cue_references(text: &str, units: Option<&[crate::UnitRange]>, taken: &mut CitationRanges, found: &mut Vec<Citation>) {
    let is_non_body = |pos: usize| units.is_some_and(|u| u.iter().any(|r| {
        matches!(r.kind, crate::UnitKind::Toc | crate::UnitKind::Index | crate::UnitKind::Heading)
            && r.start <= pos && pos < r.end
    }));
    let (cues, bytes) = (reference_cues(text), text.as_bytes());
    let crown_re = crate::text::grammar_re!("ref.bare-crown-pin");
    let app_re = crate::text::grammar_re!("ref.bare-jr-style");
    for (hits, max_post, re, is_crown) in [
        (&cues.crown, 220, crown_re, true), (&cues.applicant, 180, app_re, false),
    ] {
        if hits.is_empty() { continue; }
        for win in merged_cue_windows(text, hits, 8, max_post) {
            for c in re.captures_iter(&text[win.clone()]) {
                let Some(m) = c.name("case").or_else(|| c.get(0)) else { continue };
                let w = (win.start + m.start())..(win.start + m.end());
                if taken.overlaps(&w) || is_non_body(w.start) { continue; }
                if is_crown {
                    try_push_tail_reference(text, w, text.len(), Authority::Case, "bare_case_pinpoint_reference", true, |t| !t.pinpoints.is_empty(), taken, found);
                } else {
                    let tail = metadata::tail(text, w.end, taken.next_start(w.end, text.len()), TailRules::default());
                    push_ref(taken, found, name_reference(text, w.clone(), w, Authority::Case, "bare_jr_case_style", tail));
                }
            }
        }
    }
    let dash_re = crate::text::grammar_re!("ref.dash-leg-pin");
    for trig in cues.legislation {
        let (s, e) = (trig.start(), trig.end());
        if !is_ascii_word_boundary(bytes, s, e) || !text[e..].trim_start_matches([' ', '\t']).starts_with(['-', '\u{2013}', '\u{2014}']) { continue; }
        let Some(caps) = dash_re.captures(&text[s..line_window_end(text, e, 96)]) else { continue };
        let (Some(km), Some(pm)) = (caps.name("kind"), caps.name("pin")) else { continue };
        let (ks, ke) = (s + km.start(), s + km.end());
        let pin_trim = pm.as_str().trim_start_matches([' ', '\t']);
        let pin_start = s + pm.start() + (pm.as_str().len() - pin_trim.len());
        let pin_end = pin_start + pin_trim.trim_end_matches(['.', ',', ';', ':']).len();
        let line_start = line_start_of(text, ks);
        let title_start = line_start + super::walk_backwards_title(
            text[line_start..ks].trim_end_matches([' ', '\t']), 6, false,
            |w| is_cap_word(w, 1, true), |w| matches!(w, "of" | "the" | "for" | "and" | "&" | "in" | "on" | "to"));
        let full = title_start..pin_end;
        if title_start == ks || taken.overlaps(&full) || is_non_body(full.start) { continue; }
        let auth = legislation_authority_from_title(&text[title_start..ke]);
        let mut tail = metadata::tail(text, pin_end, taken.next_start(pin_end, text.len()), TailRules::default());
        if let Some((pins, _)) = metadata::pinpoint_group(text, pin_start, pin_end, false) { tail.pinpoints = pins; }
        push_ref(taken, found, name_reference(text, title_start..ke, full, auth, "dash_legislation_pinpoint", tail));
    }
    let at_para_re = crate::text::grammar_re!("ref.at-para");
    for m in cues.pinpoints {
        let at_start = m.start() + 1;
        if !is_ascii_word_boundary(bytes, at_start, at_start + 2) { continue; }
        let Some(&fb) = text[m.end()..].trim_start_matches([' ', '\t']).as_bytes().first() else { continue };
        if !matches!(fb, b'p' | b'P' | b'[' | 0xC2) || !at_para_re.is_match(&text[at_start..window_end(text, at_start, 32)]) { continue; }
        let line_start = line_start_of(text, at_start);
        let before = text[line_start..at_start].trim_end_matches([' ', '\t']);
        let end = line_start + before.len();
        let start = line_start + super::walk_backwards_title(
            before, 5, false, |w| is_cap_word(w, 3, false),
            |w| matches!(w, "v" | "v." | "c" | "c." | "of" | "the" | "and" | "for" | "on" | "de" | "du" | "des" | "la" | "le"),
        );
        let Some(written) = (start < end).then(|| trim_leading_case_signals(text, start, end)).flatten() else { continue };
        let cand = &text[written.clone()];
        let words: Vec<&str> = cand.split_whitespace().collect();
        let multiword_mixed = words.len() >= 2 && words.iter().any(|w| w.chars().any(char::is_lowercase));
        if cand.chars().count() >= 3 && cand.chars().next().is_some_and(char::is_uppercase)
            && (words.iter().any(|w| matches!(*w, "v" | "v." | "c" | "c." | "Re")) || multiword_mixed)
            && !generic_party(cand) && !crate::authority_table::has_disqualifying_case_word(cand)
            && crate::text::whole_words(text, written.start, written.end) && !taken.overlaps(&written) && !is_non_body(written.start)
        {
            try_push_tail_reference(text, written, text.len(), Authority::Case, "bare_case_pinpoint_reference", true, |t| !t.pinpoints.is_empty(), taken, found);
        }
    }
}

/// Note-sentence-opening `At <pinpoint>` acting as an implied ibid.
pub(crate) fn note_at_ibids(text: &str, notes: &[crate::NoteRange], citations: &[Citation]) -> Vec<Citation> {
    let mut found = Vec::new();
    let overlaps = |r: &Hit, extra: &[Citation]| citations.iter().chain(extra).any(|c| {
        c.full_span.start.min(c.span.start) < r.end && r.start < c.full_span.end.max(c.span.end)});
    for note in notes {
        let Some(slice) = text.get(note.start..note.end) else { continue };
        let ws0 = slice.len() - slice.trim_start().len();
        let after_ws = &slice[ws0..];
        let digits = count_digits(after_ws.as_bytes(), 0, usize::MAX);
        let body_rel = if (1..=4).contains(&digits) && after_ws[digits..].starts_with(|c: char| c.is_ascii_whitespace() || c == '.') {
            ws0 + digits + (after_ws[digits..].len() - after_ws[digits..].trim_start_matches(['.', ' ', '\t']).len())
        } else { ws0 };
        let (mut starts, mut depth) = (vec![note.start + body_rel], 0i32);
        for (idx, ch) in slice.char_indices() {
            match ch {
                '(' | '[' => depth += 1,
                ')' | ']' => depth = (depth - 1).max(0),
                '.' | ';' if depth == 0 => {
                    let after = &slice[idx + 1..];
                    let ws = after.len() - after.trim_start().len();
                    if ws > 0 { starts.push(note.start + idx + 1 + ws); }
                }
                _ => {}
            }
        }
        starts.sort_unstable();
        starts.dedup();
        for at_pos in starts {
            let Some(rest) = text.get(at_pos..note.end) else { continue };
            if rest.strip_prefix("Id").is_some_and(|a| a.starts_with(',') || a.starts_with(" at ") || a.starts_with(" at\t")) {
                let core = at_pos..at_pos + 2;
                let mut tail = metadata::tail(text, core.end, note.end, TailRules::default());
                if !tail.pinpoints.is_empty() && !overlaps(&core, &found) {
                    let mut c = blank_citation(text, Form::Ibid, Authority::Unknown, core.clone(), "reference_grammar", true);
                    c.full_span = span(text, core.start..tail.end.max(core.end));
                    apply_tail(&mut c, &mut tail);
                    found.push(c);
                    continue;
                }
            }
            let Some(after_at) = rest.strip_prefix("At") else { continue };
            let ws = after_at.bytes().take_while(|&b| matches!(b, b' ' | b'\t')).count();
            if ws == 0 { continue; }
            let Some((pins, span_end)) = metadata::note_at_locator(text, at_pos + 2 + ws, note.end) else { continue };
            let range = at_pos..span_end;
            if text.get(span_end..note.end).is_some_and(|a| a.trim_start().starts_with("of ")) || overlaps(&range, &found) { continue; }
            let mut c = blank_citation(text, Form::Ibid, Authority::Unknown, range, "reference_grammar", true);
            c.fields.pin_cite = Some(c.span.clone());
            c.fields.pin_cite_kind = pins.first().map(|p| p.kind);
            c.pinpoints = pins;
            c.reasons.push("pinpoint_grammar".to_owned());
            found.push(c);
        }
    }
    found
}

/// Don't let "RTTE" in "RTTE Directive" inherit the definition of
/// "RTTE" alone, or truncate a treaty title at "Charter".
pub(super) fn continues_title(name: &str, after: &str) -> bool {
    let rest = after.trim_start_matches([' ', '\t']);
    if rest.len() == after.len() { return after.strip_prefix('\n').is_some_and(|l| l.starts_with("(Amendment)")); }
    let mut words = rest.split_whitespace();
    let Some(first) = words.next() else { return false };
    let word = first.trim_end_matches([',', '.', ';', ':']);
    let acronym = name.len() >= 2 && name.bytes().all(|b| b.is_ascii_uppercase());
    if ((acronym || name.split_whitespace().next_back().is_some_and(instrument_noun))
            && rest.as_bytes().get(..4).is_some_and(crate::text::is_year_bytes))
        || (acronym && matches!(word, "directive" | "regulation" | "Act" | "General" | "Committee"))
        || matches!(word, "(revised)" | "(Revised)" | "(Amendment)") || instrument_noun(word)
    { return true; }
    if !matches!(word, "of" | "on") { return false; }
    let Some(next) = words.next() else { return false };
    let next = if next == "the" { words.next().unwrap_or_default() } else { next };
    next.starts_with(char::is_uppercase)
        || is_year_bytes(next.trim_end_matches([',', '.', ';', ':', ')', ']', '"', '\u{201d}']).as_bytes())
}

fn starts_with_post_1700_year(s: &str) -> Option<&str> {
    s.get(..4).filter(|y| is_year_bytes(y.as_bytes()) && !y.starts_with("16") && !s[4..].starts_with(char::is_alphanumeric))
}

fn instrument_noun(word: &str) -> bool { crate::text::in_word_list("instrument_nouns", word) }

/// Title immediately after a provision (requires a connector, known abbreviation, or instrument noun).
fn provision_title<'a>(raw: &'a str, linked: bool, known: &impl Fn(&str) -> bool)
    -> Option<(&'a str, Authority, &'static str)>
{
    if linked {
        let word = raw.split_whitespace().next()?;
        if crate::text::in_word_list("act_modifiers", word) {
            let source = raw[word.len()..].trim_start();
            let noun = source.split(|c: char| !c.is_ascii_alphabetic()).next()?;
            let ok = instrument_noun(noun) || matches!(noun, "directive" | "regulation" | "regulations" | "act"
                | "code" | "rules" | "charter" | "convention" | "law" | "statute" | "treaty" | "ordinance");
            return ok.then(|| (&raw[..raw.len() - source.len() + noun.len()], Authority::Statute, "bare_act_reference"));
        }
    }
    let (mut end, mut legislation, mut other, mut rest) = (0, false, false, raw);
    for i in 0..18 {
        let offset = raw.len() - rest.len();
        let Some(token) = rest.split_whitespace().next() else { break };
        rest = rest[token.len()..].trim_start();
        let word = token.split_once('.').filter(|(_, r)| r.starts_with(|c: char| c.is_ascii_digit())).map_or(token, |(w, _)| w)
            .trim_end_matches(['.', ',', ';', ':', '?', '!', ']', '\u{2019}', '\u{201d}', '"']);
        let word = if word.starts_with('(') { word } else { word.trim_end_matches(')') };
        if matches!(word, "of" | "the" | "for" | "and" | "&" | "in" | "on" | "to") && i > 0 {
            if legislation && (word == "to" || word == "and" && rest.split_whitespace().next().is_some_and(|n| PinpointKind::from_label(n).is_some() || n == "the")) {
                break;
            }
            continue;
        }
        let year = crate::text::is_year_bytes(word.as_bytes());
        let act_number = legislation && i == 1 && (1..=4).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_digit());
        if word.is_empty() || !(year || act_number || word.starts_with(char::is_uppercase)
            || i > 0 && matches!(word, "(Amendment)" | "(revised)" | "(Revised)"))
        { break; }
        let next_year = i == 0 && starts_with_post_1700_year(rest).is_some();
        let acronym_year = i == 0 && next_year && is_upper_acronym(word, 2, 6) && !is_non_statute_acronym(word);
        if i == 0 && !linked && ((!instrument_noun(word) && !known(word) && !acronym_year)
            || (PinpointKind::from_label(word).is_some() && rest.starts_with(|c: char| c.is_ascii_digit() || c == '(')))
        { return None; }
        end = offset + word.len();
        legislation |= instrument_noun(word) || i == 0 && (known(word) || acronym_year);
        other |= crate::text::in_word_list("non_statute_doc_noun", word);
        if token == "No." {
            let code = rest.split_whitespace().next().unwrap_or_default().trim_end_matches(['.', ',', ';', ')']);
            if code == "of" { continue; }
            if code.starts_with(|c: char| c.is_ascii_digit()) { end = raw.len() - rest.len() + code.len(); }
            break;
        }
        if token.len() > word.len() {
            if legislation && token.strip_suffix(',') == Some(word) {
                if let Some(y) = starts_with_post_1700_year(rest) {
                    end = raw.len() - rest.len() + y.len();
                } else if !instrument_noun(word) && !year && rest.starts_with(char::is_uppercase)
                    && [" of ", " on ", " for "].iter().any(|p| raw[..offset].contains(p))
                    && rest.split_whitespace().take(4).any(|w| matches!(w, "and" | "&"))
                { continue; }
            }
            break;
        }
        if (!linked && !(next_year && legislation)) || (year || act_number) && legislation { break; }
    }
    if linked && legislation && end > 0 { end += jur_paren_len(&raw[end..]).unwrap_or(0); }
    let title = &raw[..end];
    let acr_head = title.split_once(' ').filter(|(_, y)| y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit())).map_or(title, |(h, _)| h);
    let acronym = is_upper_acronym(acr_head, 2, 6) && (known(acr_head) || !is_non_statute_acronym(acr_head));
    if instrument_noun(title) { return Some((title, Authority::Statute, "bare_act_reference")); }
    let authority = if legislation || acronym { Authority::Statute } else if other { Authority::Unknown } else { return None };
    Some((title, authority, "pre_of_named_source"))
}

fn jur_paren_len(s: &str) -> Option<usize> {
    let (ws, inside) = paren_after_ws(s)?;
    let code = super::forms::match_code(inside, crate::text::word_list("jur_paren_codes"), false)?;
    inside[code.len()..].starts_with(')').then_some(ws + 1 + code.len() + 1)
}

fn extend_jur_paren(text: &str, start: usize, end: usize) -> usize {
    if text[start..end].ends_with(')') { end } else { end + jur_paren_len(&text[end..]).unwrap_or(0) }
}

/// "Basic Law, art 104", "Code of Criminal Procedure, art. 627".
fn title_before_pin(text: &str, pos: usize, floor: usize) -> Option<Hit> {
    let floor = floor.max(window_start(text, pos, 160));
    let before = text.get(floor..pos)?.trim_end_matches([' ', '\t']);
    let before = before.strip_suffix(',').unwrap_or(before).trim_end_matches([' ', '\t']);
    if !before.ends_with(char::is_alphabetic) { return None; }
    let (end, line) = (floor + before.len(), before.rsplit('\n').next()?);
    let start = super::walk_backwards_title(
        line, 14, true,
        |w| w.starts_with(char::is_uppercase) && w.chars().all(|c| c.is_alphabetic() || matches!(c, '-' | '\'' | '\u{2019}')),
        |w| matches!(w, "of" | "the" | "and" | "&" | "for" | "on" | "in"));
    let title = trim_leading_case_signals(text, end - line.len() + start, end)?;
    let name = crate::text::without_article(&text[title]);
    name.split_whitespace().any(instrument_noun).then_some(end - name.len()..end)
}

/// Read the list once. Its end decides whether a title follows, so a
/// repeated label or a spaced subdivision cannot detach the instrument.
fn provision_reference(
    text: &str, range: Hit, taken: &CitationRanges, allow_bare: bool,
    previous_provision: Option<usize>, known: &impl Fn(&str) -> bool,
) -> Option<Citation> {
    let (start, limit) = (range.start, taken.next_start(range.start, range.end).min(range.end));
    let (pins, mut phrase) = metadata::pinpoint_group(text, start, limit, false)?;
    let previous = taken.previous_end(start);
    phrase.start = metadata::leading_provision_prefix(text, previous, phrase.start);
    let order_rule = matches!(pins[0].kind, PinpointKind::Order | PinpointKind::Part) && pins.get(1).is_some_and(|p| p.kind == PinpointKind::Rule);
    let (end, suffix) = (phrase.end, &text[phrase.end..limit]);
    if pins[0].kind == PinpointKind::Article && pins[0].last.is_some()
        && text[..start].ends_with('(') && suffix.starts_with(')') && previous > 0 && start.saturating_sub(previous) <= 4
    { return None; }
    let suffix = if text[..start].ends_with('(') { suffix.strip_prefix(')').unwrap_or(suffix) } else { suffix };
    let after = suffix.trim_start();
    let linked = metadata::instrument_after(after);
    let raw = linked.map_or(after, |r| crate::text::without_article(r.trim_start().trim_start_matches(['\'', '"', '\u{2018}', '\u{201c}'])));
    let window = &raw[..window_end(raw, 0, 256)];
    let title = window.split_once('\n').map_or(window, |(l, r)| if r.starts_with("(Amendment)") { window } else { l });
    let named = (suffix.len() > after.len() || linked.is_some()).then(|| provision_title(title, linked.is_some(), known)).flatten();
    let mut citation = if let Some((name, authority, reason)) = named {
        let (name_start, name_end) = (limit - raw.len(), limit - raw.len() + name.len());
        let style_start = if reason == "bare_act_reference" {
            name.split_whitespace().next().filter(|w| crate::text::in_word_list("act_modifiers", w))
                .map_or(name_start, |w| name_start + (name.len() - name[w.len()..].trim_start().len()))
        } else { name_start };
        let mut c = blank_citation(text, Form::Reference, authority, phrase.start..name_end, reason, true);
        c.style = Some(span(text, style_start..name_end));
        if reason != "bare_act_reference" {
            c.short_name = Some(name.to_owned());
            if let Some((short, short_span)) = trailing_short_form(text, name_end, name, authority, line_window_end(text, name_end, 120).min(limit)) {
                c.full_span = span(text, phrase.start..short_span.end);
                (c.explicit_short_name, c.fields.explicit_short_span) = (Some(short), Some(short_span));
            }
        }
        c
    } else if let Some(title) = title_before_pin(text, phrase.start, taken.previous_end(phrase.start)) {
        let bare_noun = instrument_noun(&text[title.clone()]);
        let mut c = blank_citation(text, Form::Reference, Authority::Statute, title.start..end,
            if bare_noun { "bare_act_reference" } else { "short_form_reference" }, true);
        c.style = Some(span(text, title.clone()));
        if !bare_noun { c.short_name = Some(text[title].to_owned()); }
        c
    } else {
        let tok = &text[start..end];
        // Reject OCR/PDF-glued full words directly touching digits (`regulation182`, `section12`, `article5`).
        let glued_full_word = word_list("glued_prov_words").iter().any(|w| {
            tok.len() > w.len() && tok.as_bytes()[..w.len()].eq_ignore_ascii_case(w.as_bytes())
                && tok.as_bytes()[w.len()].is_ascii_digit()
        });
        let rand_or_road = tok.strip_prefix(['R', 'r']).is_some_and(starts_digit)
            || (tok.starts_with("R ") && text[end..].strip_prefix(' ').is_some_and(|r| count_digits(r.as_bytes(), 0, 3) == 3));
        let before_trim = trim_hws_end(&text[..start]);
        let the_concept = before_trim.strip_suffix("the").or_else(|| before_trim.strip_suffix("The"))
            .is_some_and(|h| !h.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
            && in_word_list("the_concept_nouns", crate::text::next_ascii_word(trim_hws_start(&text[end..])));
        if (!allow_bare && !order_rule) || glued_full_word || (linked.is_some() && raw.starts_with(char::is_uppercase))
            || (pins.len() == 1 && matches!(pins[0].kind, PinpointKind::Paragraph | PinpointKind::Chapter | PinpointKind::Division | PinpointKind::Part | PinpointKind::Order | PinpointKind::Schedule))
            || rand_or_road || (pins[0].kind == PinpointKind::Article && pins[0].first == "I" && text[..start].ends_with("this "))
            || (previous > 0 && previous_provision != Some(previous) && text[previous..start].chars().all(|c| matches!(c, ',' | ')' | ']') || c.is_whitespace()))
            || the_concept
        { return None; }
        if let Some(at_start) = leading_at_start(text, previous, phrase.start) { phrase.start = at_start; }
        blank_citation(text, Form::Reference, Authority::Statute, phrase.start..end, "bare_provision_reference", true)
    };
    if order_rule { citation.authority = Authority::CourtRule; }
    (citation.fields.pin_cite, citation.fields.pin_cite_kind, citation.pinpoints) = (Some(span(text, phrase)), Some(pins[0].kind), pins);
    citation.reasons.push("pinpoint_grammar".to_owned());
    Some(citation)
}

fn is_attributive_acronym_use(text: &str, start: usize, end: usize, name: &str) -> bool {
    if !name.bytes().all(|b| b.is_ascii_uppercase()) { return false; }
    let after = &text[end..];
    if text[..start].trim_end_matches([' ', '\t']).ends_with('(')
        && after.strip_prefix(',').map(|s| s.trim_start_matches([' ', '\t'])).is_some_and(|s| {
            (s.starts_with(|c: char| c.is_ascii_digit()) && (s.contains("19") || s.contains("20")))
                || s.split_whitespace().next().is_some_and(|w| w.len() >= 3 && metadata::is_english_month(w, false))
        })
    { return true; }
    let rest = after.trim_start_matches([' ', '\t']);
    if rest.len() == after.len() { return false; }
    let base = rest.split(|c: char| !(c.is_ascii_lowercase() || matches!(c, '\'' | '\u{2019}'))).next().unwrap_or("")
        .split(['\'', '\u{2019}']).next().unwrap_or("");
    if base.is_empty() || !base.bytes().all(|b| b.is_ascii_lowercase()) { return false; }
    let after_base = &rest[base.len()..];
    (after_base.is_empty() || after_base.starts_with(|c: char| matches!(c, ' ' | '\t' | ',' | '.' | ';' | ':' | ')' | '(' | '\'' | '\u{2019}' | '\r' | '\n')))
        && crate::text::in_word_list("attributive_roles", base)
}

fn leading_at_start(text: &str, previous: usize, start: usize) -> Option<usize> {
    let before = &text[previous..start];
    if before.contains('\n') { return None; }
    let trimmed = before.trim_end_matches([' ', '\t']);
    if trimmed.len() == before.len() { return None; }
    let at_start = previous + trimmed.strip_suffix("at").or_else(|| trimmed.strip_suffix("At"))?.len();
    if at_start > 0 && text[..at_start].chars().next_back().is_some_and(char::is_alphanumeric) { return None; }
    let prev = prev_ascii_word(trim_hws_end(&text[..at_start]));
    (!crate::text::matches_ascii_ci(prev, word_list("leading_at_verbs"))).then_some(at_start)
}

fn is_builtin_statute_acronym(acr: &str) -> bool {
    crate::text::in_word_list("builtin_statute_acronym", acr)
}

/// References using a defined short form (with a pinpoint, or alone when `bare`).
pub(crate) fn short_form_references(
    text: &str, citations: &[Citation], table: &crate::authority_table::AuthorityTable,
    bare: bool, notes: Option<&[crate::NoteRange]>, tier: crate::Tier,
) -> Vec<Citation> {
    let defined = table.definitions();
    let mut taken = CitationRanges::new(citations.iter().map(|c| c.written_start()..c.full_span.end));
    let (mut found, mut standalone) = (Vec::new(), Vec::new());
    let allow_pinless = bare || !matches!(tier, crate::Tier::Safest | crate::Tier::Safe);
    if tier != crate::Tier::Safest && !defined.is_empty() {
        let names: Vec<_> = defined.iter().filter(|(n, _)| n.chars().count() >= 2 && n.chars().any(char::is_alphabetic)).collect();
        let sf_occ = Occurrences::new(text, names.iter().map(|(n, ..)| n.as_str()));
        for ((name, def), starts) in names.into_iter().zip(sf_occ.iter()) {
            let (after, ref_auth) = (def.after, def.authority.unwrap_or(Authority::Unknown));
            let explicit = def.explicit_instrument.filter(|_| ref_auth.is_legislation()
                && ((name.len() >= 3 && name.bytes().all(|b| b.is_ascii_uppercase()) && !is_non_statute_acronym(name)) || is_titled_legislation_name(name)));
            let mut min_next = after;
            for mut matched in within(starts, name.len(), after..text.len()) {
                let start = matched.start;
                if start < min_next { continue; }
                if ref_auth.is_legislation() && !instrument_noun(name) { matched.end = extend_jur_paren(text, start, matched.end); }
                let matched_end = matched.end + 5 * usize::from(text.get(matched.end..).is_some_and(|r| r.starts_with(" case")));
                min_next = matched_end;
                if !crate::text::whole_words(text, start, matched_end) || taken.overlaps(&(start..matched_end)) || continues_title(name, &text[matched_end..]) {
                    continue;
                }
                if instrument_noun(name) {
                    let prev_ws = text[..start].trim_end_matches(' ');
                    if prev_ws.chars().next_back().is_some_and(char::is_alphabetic) {
                        let prev = prev_ws.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
                        let lead = crate::text::matches_ascii_ci(prev, word_list("instrument_lead_words"));
                        if !lead && prev.chars().next().is_some_and(char::is_uppercase) { continue; }
                    }
                    if text[matched_end..].trim_start_matches([' ', '\t']).strip_prefix("of ").is_some_and(|a| a.trim_start().chars().next().is_some_and(char::is_uppercase)) {
                        continue;
                    }
                }
                if let Some(c) = leading_provision(text, matched.clone(), ref_auth, &taken) { push_ref(&mut taken, &mut found, c); continue; }
                let limit = line_limit(text, &taken, matched_end, text.len());
                let defined_here = explicit.is_some_and(|at| start >= at) && matched.end == matched_end;
                let pinless_kept = !defined_here && allow_pinless && (bare || def.distinctive);
                let mut cached_tail = (pinless_kept || metadata::tail_can_have_pinpoint_or_paren(text, matched_end, limit)).then(|| {
                    let mut tail = metadata::tail(text, matched_end, limit, TailRules { leg_parens: ref_auth.is_legislation(), ..TailRules::default() });
                    if tail.pinpoints.is_empty() {
                        if let Some((_, pins, paren_end)) = tail.parentheticals.first().and_then(|p| metadata::parenthesized_pinpoints(text, p, false, ref_auth.is_legislation())) {
                            (tail.pinpoints, tail.end) = (pins, tail.end.max(paren_end));
                        }
                    }
                    tail});
                if cached_tail.as_ref().is_some_and(|t| !t.pinpoints.is_empty()) {
                    push_ref(&mut taken, &mut found, name_reference(text, matched.clone(), start..matched_end, ref_auth, "short_form_reference", cached_tail.take().unwrap()));
                } else if let Some((pin, pins)) = (!ref_auth.is_legislation() || !instrument_noun(name))
                    .then(|| metadata::pre_locator(text, taken.previous_end(start), start, ref_auth.is_legislation())).flatten()
                    .filter(|(pin, _)| !taken.overlaps(&(pin.start..matched_end)))
                {
                    let mut tail = cached_tail.unwrap_or_else(|| metadata::tail(text, matched_end, limit, TailRules::default()));
                    tail.append_group(text, pin.start, pins, pin.end);
                    push_ref(&mut taken, &mut found, name_reference(text, matched.clone(), pin.start..matched_end, ref_auth, "short_form_reference", tail));
                } else if defined_here && !is_attributive_acronym_use(text, start, matched_end, name) {
                    let after_sub = text[matched_end..].strip_prefix(':').is_some_and(|r| r.trim_start_matches([' ', '\t']).starts_with(char::is_uppercase));
                    let bt = text[line_start_of(text, start)..start].trim_end_matches([' ', '\t']);
                    let bt = bt.strip_suffix("the").or_else(|| bt.strip_suffix("The")).map_or(bt, |s| s.trim_end_matches([' ', '\t']));
                    if !after_sub && !crate::text::ends_ascii_ci(bt, &["review of", "review of interactions between", "report on", "inquiry into"]) {
                        standalone.push((matched, ref_auth));
                    }
                } else if pinless_kept {
                    push_ref(&mut taken, &mut found, name_reference(text, matched.clone(), start..matched_end, ref_auth, "short_form_mention", cached_tail.unwrap()));
                }
            }
        }
    }
    let defined_acronyms: std::collections::HashSet<&str> = defined.iter().map(|(n, ..)| n.as_str()).collect();
    provision_and_acronym_references(text, citations, &defined_acronyms, &standalone, bare, notes.unwrap_or_default(), tier, &mut taken, &mut found);
    for (name, authority) in standalone {
        if !taken.overlaps(&name) {
            push_ref(&mut taken, &mut found, name_reference(text, name.clone(), name, authority, "defined_instrument_reference", metadata::Tail::default()));
        }
    }
    found
}

#[allow(clippy::too_many_arguments)]
fn provision_and_acronym_references(
    text: &str, citations: &[Citation], defined_acronyms: &std::collections::HashSet<&str>,
    standalone: &[(Hit, Authority)], bare: bool, notes: &[crate::NoteRange], tier: crate::Tier,
    taken: &mut CitationRanges, found: &mut Vec<Citation>,
) {
    let abbr_re = crate::text::grammar_re!("ref.acronym-provision");
    let pre_of_re = crate::text::grammar_re!("ref.pre-of-acronym");
    let author_re = crate::text::grammar_re!("ref.author-year-at");
    let mut leg_ends: Vec<_> = citations.iter().chain(found.iter()).filter(|c| c.authority.is_legislation()).map(|c| {
        let title = c.style.as_ref().unwrap_or(&c.span);
        (c.full_span.end.max(c.span.end), c.fields.pin_cite.as_ref().is_some_and(|p| p.end <= title.start))
    }).chain(standalone.iter().map(|(n, _)| (n.end, false))).collect();
    leg_ends.sort_unstable();
    let bounds = super::note_boundaries(text.len(), notes);
    let is_stat_pin = |t: &metadata::Tail| t.pinpoints.first().is_some_and(|p| matches!(p.kind, PinpointKind::Section | PinpointKind::Subsection | PinpointKind::Article | PinpointKind::Rule));
    let is_known_acr = |a: &str| defined_acronyms.contains(a) || is_builtin_statute_acronym(a);
    let notes_sorted = notes.windows(2).all(|w| w[0].start <= w[1].start);
    let in_notes = |pos: usize, end: usize| if notes_sorted {
        notes.partition_point(|n| n.start <= pos).checked_sub(1).is_some_and(|i| end <= notes[i].end)
    } else { notes.iter().any(|n| n.start <= pos && end <= n.end) };
    let has_ctx = |pos: usize, end: usize, taken: &CitationRanges| -> bool {
        if in_notes(pos, end) { return true; }
        let before = &text[line_start_of(text, pos)..pos];
        let bt = before.trim_end_matches([' ', '\t']);
        has_open_paren(before) || bt.ends_with([';', '('])
            || crate::text::ends_ascii_ci(bt, &["see ", "cf. ", "cf ", "citing ", "under ", "pursuant to ", "per ", "in ", "compare "])
            || { let prev = taken.previous_end(pos); (prev > 0 && pos.saturating_sub(prev) <= 160) || taken.next_start(end, text.len()).saturating_sub(end) <= 160 }
    };
    let mut latest_instrument = None;
    for pair in bounds.windows(2) {
        let range = pair[0]..pair[1];
        let Some(slice) = text.get(range.clone()) else { continue };
        let cues: Vec<_> = metadata::PROVISION_CUE.find_iter(slice).map(|m| m.start()..m.end()).filter(|m| {
            let s = m.start;
            !(matches!(slice.as_bytes()[s], b's' | b'S') && slice[..s]
                .strip_suffix(['\'', '\u{2019}', '\u{2018}', '\u{201f}']).is_some_and(|b| b.ends_with(char::is_alphanumeric)))
                && !taken.overlaps(&(range.start + s..range.start + m.end))
        }).collect();
        if tier != crate::Tier::Safest {
            let (mut abbr_prev, mut pre_of_prev, mut reg_win_end) = (0, 0, 0);
            for hit in &cues {
                let (ts, te) = (hit.start, hit.end);
                if slice.as_bytes()[ts] == b')' {
                    if ts < pre_of_prev { continue; }
                    let (ws, we) = (window_start(slice, ts, 28).max(pre_of_prev), window_end(slice, te, 16));
                    if !has_adjacent_uppercase(&slice.as_bytes()[te..we]) { continue; }
                    let pre_of_win = &slice[ws..we];
                    let Some(caps) = pre_of_re.captures(pre_of_win) else { continue };
                    let (Some(full), Some(pin), Some(acr)) = (caps.name("full"), caps.name("pin"), caps.name("acronym")) else { continue };
                    pre_of_prev = ws + full.end();
                    if is_non_statute_acronym(acr.as_str()) || (acr.as_str().len() == 2 && !is_known_acr(acr.as_str())) { continue; }
                    let (ns, start, end) = (range.start + ws + acr.start(), range.start + ws + full.start(), range.start + ws + full.end());
                    let numeric = range.start + ws + pin.start()..range.start + ws + pin.end();
                    if continues_title(acr.as_str(), &text[end..]) || metadata::pre_locator(text, taken.previous_end(numeric.start), ns, false).is_some()
                        || !crate::text::whole_words(text, start, end) || taken.overlaps(&(start..end)) { continue; }
                    let mut c = blank_citation(text, Form::Reference, Authority::Statute, start..end, "abbreviated_statute_reference", true);
                    (c.style, c.short_name) = (Some(span(text, ns..end)), Some(acr.as_str().to_owned()));
                    c.pinpoints = vec![Pinpoint { kind: PinpointKind::Section, first: text[numeric.clone()].to_owned(), span: span(text, numeric), last: None }];
                    push_ref(taken, found, c);
                    continue;
                }
                if ts >= abbr_prev {
                    let ws = window_start(slice, ts, 40).max(abbr_prev);
                    if has_adjacent_uppercase(&slice.as_bytes()[ws..ts]) {
                        let abbr_win = &slice[ws..window_end(slice, te, 12)];
                        if let Some(caps) = abbr_re.captures(abbr_win) {
                            abbr_prev = ws + caps.get(0).unwrap().end();
                            if let (Some(whole), Some(acr)) = (caps.name("name"), caps.name("acronym")) {
                                let (start, end) = (range.start + ws + whole.start(), range.start + ws + whole.end());
                                let prev_attach = text[..start].trim_end().ends_with(|c: char| c.is_ascii_digit() || c == ')') && {
                                    let at = cues.partition_point(|m| range.start + m.start < start);
                                    at > 0 && metadata::pinpoint_group(text, range.start + cues[at - 1].start, start, false).is_some_and(|(_, p)| text[p.end..start].trim().is_empty())
                                };
                                let unknown_short = (2..=3).contains(&acr.as_str().len()) && !whole.as_str().contains(' ')
                                    && !is_known_acr(acr.as_str()) && !has_ctx(start, end, taken);
                                if !is_non_statute_acronym(acr.as_str()) && !prev_attach && !unknown_short
                                    && crate::text::whole_words(text, start, end) && !taken.overlaps(&(start..end))
                                    && !text[line_start_of(text, start)..line_end_of(text, end)].contains("....")
                                {
                                    try_push_tail_reference(text, start..end, range.end, Authority::Statute, "abbreviated_statute_reference", false, is_stat_pin, taken, found);
                                }
                            }
                        }
                    }
                }
                if ts > reg_win_end {
                    let before_raw = slice[window_start(slice, ts, 24).max(reg_win_end)..ts].trim_end();
                    let prev = before_raw.trim_end_matches(|c: char| !c.is_ascii_alphanumeric()).rsplit(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("");
                    let stop = crate::text::matches_ascii_ci(prev, crate::text::word_list("ref_stop_prev"));
                    if !prev.is_empty() && (before_raw.ends_with(')') || !prev.as_bytes()[0].is_ascii_lowercase()) && !stop {
                        let ws = window_start(slice, ts, 96).max(reg_win_end);
                        reg_win_end = ts;
                        crate::reference_names::for_each_registry_title(&slice[ws..ts], |rs, re| {
                            let start = range.start + ws + rs;
                            let end = extend_jur_paren(text, start, range.start + ws + re);
                            if text[start..end].as_bytes().iter().any(|&b| matches!(b, b' ' | b'\t' | b'\n')) && !taken.overlaps(&(start..end)) {
                                try_push_tail_reference(text, start..end, range.end, Authority::Statute, "short_form_reference", false, is_stat_pin, taken, found);
                            }});
                    }
                }
            }
            if bare {
                for m_full in author_re.find_iter(slice) {
                    let (ys, ye) = (m_full.start(), m_full.start() + 4);
                    let ls = line_start_of(slice, ys);
                    let before = slice[ls..ys].trim_end_matches([' ', '\t']);
                    let mut rev = before.split(|c: char| matches!(c, ' ' | '\t')).filter(|w| !w.is_empty()).rev();
                    let chosen = match (rev.next(), rev.next(), rev.next()) {
                        (Some("al." | "al"), Some("et"), Some(w)) if is_cap_word(w, 3, false) => w,
                        (Some(a), Some("and" | "&" | "et"), Some(b)) if is_cap_word(a, 3, false) && is_cap_word(b, 3, false) => b,
                        (Some(w), ..) if is_cap_word(w, 3, false) => w,
                        _ => continue,
                    };
                    let csr = ls + (chosen.as_ptr() as usize - before.as_ptr() as usize);
                    let fe = slice[csr..ys].find(char::is_whitespace).map_or(ys, |i| csr + i);
                    let first = &slice[csr..fe];
                    let (start, end) = (range.start + csr, range.start + ye);
                    let bad_first = crate::text::matches_ascii_ci(first, crate::text::word_list("ref_bad_first"));
                    if !crate::metadata::is_english_month(first, false) && !bad_first
                        && !taken.overlaps(&(start..end)) && has_ctx(start, end, taken)
                    {
                        try_push_tail_reference(text, start..end, range.end, Authority::Journal, "author_year_reference", false, |t| !t.pinpoints.is_empty(), taken, found);
                    }
                }
            }
        }
        for cue in cues {
            if slice.as_bytes()[cue.start] == b')' { continue; }
            let (start, b) = (range.start + cue.start, text.as_bytes());
            let prev_is_dot_s = matches!(b[start], b's' | b'S') && b.get(start + 1) == Some(&b'.')
                && start >= 2 && b[start - 1] == b'.' && b[start - 2].is_ascii_alphabetic();
            if prev_is_dot_s || taken.overlaps(&(start..range.start + cue.end)) { continue; }
            let prev = leg_ends[..leg_ends.partition_point(|&(e, _)| e <= start)].last().copied();
            let allow_bare = tier != crate::Tier::Safest
                && (prev.is_some_and(|(e, _)| start - e <= 2_500) || latest_instrument.is_some_and(|e| start.saturating_sub(e) <= 2_500));
            if let Some(c) = provision_reference(text, start..range.end, taken, allow_bare, latest_instrument.max(prev.and_then(|(e, l)| l.then_some(e))), &is_known_acr) {
                if c.style.is_some() && c.authority.is_legislation() { latest_instrument = Some(c.full_span.end); }
                push_ref(taken, found, c);
            }
        }
    }
}

/// Build a bare-locator reference from a standalone provision mention.
pub(crate) fn bare_locator_reference(text: &str, written: Hit, name: Option<String>) -> Citation {
    let mut c = blank_citation(text, Form::Reference, Authority::Unknown, written.clone(), "bare_locator", true);
    let words = &text[written.clone()];
    if let Some((title, off)) = name.as_deref().and_then(|t| words.rfind(t).map(|o| (t, o))) {
        c.style = Some(span(text, written.start + off..written.start + off + title.len()));
    }
    c.pinpoints = metadata::pinpoint_group(text, written.start, written.end, false).map_or_else(|| {
        let digits = words.find(|ch: char| ch.is_ascii_digit()).unwrap_or(0);
        let first_len = words[digits..].find(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '.' | '(' | ')'))).unwrap_or(words.len() - digits);
        let first = words[digits..digits + first_len].trim_end_matches('.');
        let kind = if words.trim_start().starts_with(['A', 'a']) { PinpointKind::Article } else { PinpointKind::Section };
        vec![Pinpoint { kind, span: span(text, written.start + digits..written.start + digits + first.len()), first: first.to_owned(), last: None }]
    }, |(pins, _)| pins);
    c.short_name = name;
    c
}
