//! Discover non-core references to authorities earlier in the text: bare case-name
//! references, defined short-form mentions, pre-`of` locators, footnote-opening
//! `At <pinpoint>` ibids, and bare section/article locators.

use super::style::{signal, span};
use super::{apply_tail, blank_citation, generic_party, CitationRanges, Hit};
use crate::metadata::{self, TailRules};
use crate::model::{Authority, Citation, Form, Pinpoint, PinpointKind};
use crate::text::{is_year_bytes, javascript_whitespace, re_static};

fn push_ref(taken: &mut CitationRanges, found: &mut Vec<Citation>, citation: Citation) {
    let start = citation.signal.as_ref().map_or(citation.full_span.start, |sig| sig.start.min(citation.full_span.start));
    taken.push(start..citation.full_span.end);
    found.push(citation);
}

fn is_ascii_word_boundary(bytes: &[u8], start: usize, end: usize) -> bool {
    (start == 0 || (!bytes[start - 1].is_ascii_alphanumeric() && bytes[start - 1] != b'_'))
        && (end >= bytes.len() || (!bytes[end].is_ascii_alphanumeric() && bytes[end] != b'_'))
}

#[inline]
fn line_start_of(text: &str, pos: usize) -> usize {
    text[..pos].rfind('\n').map_or(0, |n| n + 1)
}

#[inline]
fn has_open_paren(s: &str) -> bool {
    s.bytes().filter(|&b| b == b'(').count() > s.bytes().filter(|&b| b == b')').count()
}

#[inline]
fn has_adjacent_uppercase(bytes: &[u8]) -> bool {
    bytes.windows(2).any(|w| w[0].is_ascii_uppercase() && w[1].is_ascii_uppercase())
}

#[inline]
fn is_upper_acronym(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_uppercase())
}

#[inline]
fn is_cap_word(w: &str, min_chars: usize, allow_amp: bool) -> bool {
    w.chars().count() >= min_chars
        && w.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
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
    if !valid { return None; }
    let start = super::style::case_style_start(text, matched.end, floor);
    (start < matched.start).then_some(start..matched.end)
}

fn legislation_authority_from_title(title: &str) -> Authority {
    if title.ends_with("Regulation") || title.ends_with("Regulations") { Authority::Regulation }
    else if title.ends_with("Rules") { Authority::CourtRule }
    else if title.ends_with("Constitution") || title.ends_with("Charter") { Authority::Constitution }
    else if title.ends_with("Treaty") || title.ends_with("Convention") { Authority::Treaty }
    else { Authority::Statute }
}

/// Shared tail-parsing + overlap-guard + citation-push helper for reference matchers.
#[allow(clippy::too_many_arguments)]
fn try_push_tail_reference(
    text: &str, written: Hit, max_end: usize, authority: Authority, reason: &str,
    with_signal: bool, pin_ok: impl FnOnce(&metadata::Tail) -> bool,
    taken: &mut CitationRanges, found: &mut Vec<Citation>,
) -> bool {
    let previous_end = if with_signal { taken.previous_end(written.start) } else { 0 };
    let limit = taken.next_start(written.end, max_end)
        .min(crate::text::line_window_end(text, written.end, max_end.saturating_sub(written.end)));
    let tail = metadata::tail(text, written.end, limit, TailRules::default());
    if !pin_ok(&tail) || taken.overlaps(&(written.start..tail.end)) {
        return false;
    }
    let start = written.start;
    let mut citation = name_reference(text, written.clone(), written, authority, reason, tail);
    if with_signal {
        citation.signal = signal(text, previous_end, start);
    }
    push_ref(taken, found, citation);
    true
}

/// Keep the title distinct from the whole reference in "s 44 of the PRA" and "Act - s 44".
fn name_reference(
    text: &str,
    name: Hit,
    written: Hit,
    authority: Authority,
    reason: &str,
    mut tail: metadata::Tail,
) -> Citation {
    let mut citation = blank_citation(text, Form::Reference, authority, written.clone(), reason);
    let title = if authority.is_legislation() {
        name.end - crate::text::without_article(&text[name.clone()]).len()..name.end
    } else {
        name.clone()
    };
    citation.style = Some(span(text, title));
    citation.short_name = Some(text[name].to_owned());
    citation.full_span = span(text, written.start..tail.end.max(written.end));
    let short = tail.short.take();
    let short_span = tail.short_span.take();
    apply_tail(&mut citation, &mut tail);
    if short.is_some() {
        citation.explicit_short_name = short;
        citation.fields.explicit_short_span = short_span;
    }
    citation
}

fn trailing_short_form(
    text: &str, name_end: usize, name_text: &str, authority: Authority, limit: usize,
) -> Option<(String, crate::Span)> {
    let paren_range = metadata::citation_parenthetical(text, name_end, limit)?;
    if !text[name_end..paren_range.start].trim_matches(|c: char| super::javascript_whitespace(c) || c == ',').is_empty() {
        return None;
    }
    let content = text[paren_range.start + 1..paren_range.end - 1].trim();
    let short = metadata::defined_short_form(content)
        .filter(|s| !authority.is_legislation() || super::names_instrument(name_text, s))
        .map(str::to_owned)
        .or_else(|| super::title_matches_leg_short(authority, name_text, content))?;
    Some((short, span(text, paren_range)))
}

/// A provision linked with "of" owns the title even when a comma and
/// another provision follow: "Article 6 of the Charter, Article 7 ...".
fn leading_provision(
    text: &str, name: Hit, authority: Authority, taken: &CitationRanges,
) -> Option<Citation> {
    if !authority.is_legislation() { return None; }
    let floor = taken.previous_end(name.start);
    let allow_direct = !instrument_noun(&text[name.clone()]);
    let (pin, pins) = metadata::pre_locator(text, floor, name.start, allow_direct)?;
    let mut tail = metadata::Tail { end: name.end, ..Default::default() };
    tail.append_group(text, pin.start, pins, pin.end);
    let limit = taken.next_start(name.end, crate::text::line_window_end(text, name.end, 120));
    if let Some((short, short_span)) = trailing_short_form(text, name.end, &text[name.clone()], authority, limit) {
        tail.end = short_span.end;
        tail.short = Some(short);
        tail.short_span = Some(short_span);
    }
    let written = pin.start..name.end;
    Some(name_reference(text, name, written, authority, "pre_of_named_source", tail))
}

pub(crate) fn is_non_statute_acronym(acronym: &str) -> bool {
    matches!(
        acronym,
        "AT" | "IN" | "ON" | "OF" | "TO" | "OR" | "AS" | "BY" | "IS" | "IT" | "AN" | "IF"
            | "SO" | "UP" | "DO" | "GO" | "NO" | "HE" | "WE" | "ME" | "MY" | "BE" | "EN"
            | "FR" | "DE" | "LA" | "LE" | "DU" | "ET" | "AL" | "RE" | "EX" | "VS" | "CF"
            | "EG" | "IE" | "AM" | "PM" | "AD" | "CE" | "US" | "UK" | "UN" | "EU" | "AU"
            | "NZ" | "CA" | "BC" | "AB" | "SK" | "MB" | "QC" | "NB" | "NS" | "PE" | "NL"
            | "NT" | "NU" | "YT" | "SC" | "FC" | "PC" | "AC" | "QB" | "KB" | "MR" | "MS"
            | "DR" | "KC" | "CJ" | "JJ" | "JA" | "ID" | "ED" | "PP" | "SS" | "II" | "III"
            | "IV" | "VI" | "VII" | "VIII" | "IX" | "XI" | "XII" | "XIII" | "XIV" | "XV"
            | "JJA" | "BCE" | "PD" | "CPR" | "FPR" | "FIG" | "TAB" | "APP" | "SCH" | "VOL"
            | "REV" | "LR" | "LJ" | "SCR" | "DLR" | "CCC" | "WWR" | "BCLR" | "OAC" | "QAC"
            | "NR" | "FTR" | "RSC" | "RSO" | "RSA" | "RSBC" | "RSEQ" | "CQLR" | "RLRQ"
            | "CCSM" | "RSS" | "RSN" | "RSNB" | "RSNS" | "RSNL" | "RSPE" | "SY" | "SN"
            | "SNT" | "SNU" | "SQ" | "SA" | "SBC" | "SM" | "SNS" | "SNB" | "SNL"
            | "SPE" | "DES" | "OP" | "FN" | "NN" | "PART" | "RULE" | "PARA" | "NOTE"
            | "PAGE" | "FORM" | "ITEM" | "STEP" | "CASE" | "BILL"
            | "SCC" | "SCRA" | "AIR" | "INSC" | "ECR" | "ECLI" | "CLR" | "ALR"
            | "FCR" | "FLR" | "WLR" | "MLJ" | "ALLER" | "EWCA" | "EWHC" | "UKSC"
            | "NSWSC" | "FCA"
    )
}

fn trim_leading_case_signals(text: &str, mut cur: usize, end: usize) -> Option<Hit> {
    const SIGNALS: &[&str] = &[
        "see", "also", "compare", "contrast", "citing", "quoting", "following", "applying",
        "distinguishing", "per", "in", "as", "for", "but", "however", "thus", "here", "there",
        "indeed", "accordingly", "moreover", "similarly", "conversely", "consider", "under",
    ];
    while cur < end {
        cur = end - text[cur..end].trim_start_matches(javascript_whitespace).len();
        let next_ws = text[cur..end].find(javascript_whitespace).map_or(end, |idx| cur + idx);
        if crate::text::matches_ascii_ci(text[cur..next_ws].trim_end_matches([',', '.']), SIGNALS) {
            cur = next_ws;
        } else {
            break;
        }
    }
    (cur < end).then_some(cur..end)
}

#[derive(Default)]
struct ReferenceCues {
    crown: bool,
    applicant: bool,
    legislation: Vec<aho_corasick::Match>,
    pinpoints: Vec<aho_corasick::Match>,
}

/// Scan once, then let the readers claim matches in their usual priority order.
fn reference_cues(text: &str) -> ReferenceCues {
    use std::sync::LazyLock;
    use aho_corasick::{AhoCorasick, MatchKind};

    #[derive(Clone, Copy)]
    enum Cue { Crown, Applicant, Legislation, Pinpoint }
    static INDEX: LazyLock<(AhoCorasick, Vec<Cue>)> = LazyLock::new(|| {
        let groups: &[(Cue, &[&str])] = &[
            (Cue::Crown, &["R v", "R. v", "R c", "R. c", "Attorney General", "Attorney\tGeneral"]),
            (Cue::Applicant, &["R (", "R. (", "R("]),
            (Cue::Legislation, &["Regulations", "Regulation", "Act", "Code", "Rules", "Ordinance",
                "Charter", "Constitution", "Treaty", "Convention", "Directive"]),
            (Cue::Pinpoint, &[" at ", " at\t", "\nat ", "\nat\t", "(at ", "[at "]),
        ];
        let (patterns, owners): (Vec<&str>, Vec<Cue>) = groups.iter()
            .flat_map(|&(cue, words)| words.iter().map(move |&word| (word, cue))).unzip();
        let ac = AhoCorasick::builder().match_kind(MatchKind::LeftmostLongest)
            .build(patterns).expect("reference cues");
        (ac, owners)
    });
    let (ac, owners) = &*INDEX;
    let mut cues = ReferenceCues::default();
    for hit in ac.find_iter(text) {
        match owners[hit.pattern().as_usize()] {
            Cue::Crown => cues.crown = true,
            Cue::Applicant => cues.applicant = true,
            // A shorter prefix ("Regulation" in "Regulations") fails the reader's word boundary.
            Cue::Legislation => cues.legislation.push(hit),
            Cue::Pinpoint => {
                if cues.pinpoints.last().is_none_or(|prev| prev.end() <= hit.start()) {
                    cues.pinpoints.push(hit);
                }
            }
        }
    }
    cues
}

/// Search each distinct spelling once. The same spelling may be introduced
/// by several citations, each with its own range of eligible references.
struct Occurrences {
    slots: Vec<usize>,
    starts: Vec<Vec<usize>>,
}

impl Occurrences {
    fn new<'a>(text: &str, names: impl Iterator<Item = &'a str>) -> Self {
        let mut patterns = Vec::new();
        let mut unique = std::collections::HashMap::new();
        let slots = names.map(|name| *unique.entry(name).or_insert_with(|| {
            patterns.push(name);
            patterns.len() - 1
        })).collect();
        let mut starts = vec![Vec::new(); patterns.len()];
        // Small dictionaries cost more to compile than to search directly.
        // Cap the repeated scans on long documents.
        if patterns.len() <= 3 || (patterns.len() <= 8 && text.len() <= 32 * 1024) {
            for (positions, &name) in starts.iter_mut().zip(&patterns) {
                let search = memchr::memmem::Finder::new(name);
                if patterns.len() <= 3 {
                    positions.extend(search.find_iter(text.as_bytes()));
                } else {
                    // A later search range can begin inside an earlier match.
                    let mut at = 0;
                    while let Some(offset) = search.find(&text.as_bytes()[at..]) {
                        at += offset;
                        positions.push(at);
                        at += 1;
                    }
                }
            }
        } else if patterns.iter().all(|p| p.len() >= 2 && p.as_bytes()[0].is_ascii_alphanumeric()) {
            // Zero-build word-start 2-byte-indexed scan: when all patterns begin with ASCII
            // uppercase (99% of docs), uses portable 8-byte SWAR to jump straight over lowercase
            // prose, spaces, digits, and punctuation at memory bandwidth.
            let mut entries: Vec<(u8, u8, u32)> = patterns
                .iter()
                .enumerate()
                .map(|(idx, p)| (p.as_bytes()[0], p.as_bytes()[1], idx as u32))
                .collect();
            entries.sort_unstable_by_key(|&(b0, b1, _)| (b0, b1));
            let mut first_range = [(0u32, 0u32); 256];
            let mut second_mask = [0u128; 256];
            let mut flat: Vec<(u8, u32)> = Vec::with_capacity(entries.len());
            let mut idx = 0usize;
            while idx < entries.len() {
                let b0 = entries[idx].0;
                let lo = flat.len() as u32;
                let mut mask = 0u128;
                while idx < entries.len() && entries[idx].0 == b0 {
                    let b1 = entries[idx].1;
                    mask |= 1u128 << (b1 & 127);
                    flat.push((b1, entries[idx].2));
                    idx += 1;
                }
                first_range[b0 as usize] = (lo, flat.len() as u32);
                second_mask[b0 as usize] = mask;
            }
            let bytes = text.as_bytes();
            let last = bytes.len().saturating_sub(1);
            let all_upper = patterns.iter().all(|p| p.as_bytes()[0].is_ascii_uppercase());
            let mut check_at = |i: usize| {
                let b0 = bytes[i];
                let m = second_mask[b0 as usize];
                if m != 0 {
                    let b1 = bytes[i + 1];
                    if (m & (1u128 << (b1 & 127))) != 0 {
                        let (lo, hi) = first_range[b0 as usize];
                        let slice = &flat[lo as usize..hi as usize];
                        let mut k = slice.partition_point(|&(eb1, _)| eb1 < b1);
                        while k < slice.len() && slice[k].0 == b1 {
                            let pat_idx = slice[k].1 as usize;
                            let p = patterns[pat_idx].as_bytes();
                            if bytes.get(i..i + p.len()) == Some(p) {
                                starts[pat_idx].push(i);
                            }
                            k += 1;
                        }
                    }
                }
            };
            if all_upper {
                // Portable 8-byte SWAR detecting ASCII uppercase bytes (0x41..=0x5A) with zero
                // inter-lane carry: `!chunk & (a + 0x3F..) & !(a + 0x25..) & 0x80..` where `a = chunk & 0x7F..`.
                let mut i = 0usize;
                while i + 8 <= last {
                    let chunk = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
                    let a = chunk & 0x7F7F_7F7F_7F7F_7F7F;
                    let mut hits = !chunk
                        & a.wrapping_add(0x3F3F_3F3F_3F3F_3F3F)
                        & !a.wrapping_add(0x2525_2525_2525_2525)
                        & 0x8080_8080_8080_8080;
                    while hits != 0 {
                        let lane = (hits.trailing_zeros() >> 3) as usize;
                        let pos = i + lane;
                        if pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric() {
                            check_at(pos);
                        }
                        hits &= hits - 1;
                    }
                    i += 8;
                }
                while i < last {
                    if bytes[i].is_ascii_uppercase() && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
                        check_at(i);
                    }
                    i += 1;
                }
            } else {
                let mut i = 0usize;
                while i < last {
                    let b0 = bytes[i];
                    if !b0.is_ascii_alphanumeric() {
                        i += 1;
                        while i < last && !bytes[i].is_ascii_alphanumeric() {
                            i += 1;
                        }
                        continue;
                    }
                    check_at(i);
                    i += 1;
                    while i < last && bytes[i].is_ascii_alphanumeric() {
                        i += 1;
                    }
                }
            }
        } else {
            let automaton = aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::ContiguousNFA))
                .build(&patterns)
                .expect("name automaton");
            for matched in automaton.find_overlapping_iter(text) {
                starts[matched.pattern().as_usize()].push(matched.start());
            }
        }
        Self { slots, starts }
    }

    fn iter(&self) -> impl Iterator<Item = &[usize]> {
        self.slots.iter().map(|&slot| self.starts[slot].as_slice())
    }
}

/// Non-overlapping occurrences wholly inside the requested range.
fn within(starts: &[usize], len: usize, range: Hit) -> impl Iterator<Item = Hit> + '_ {
    let mut resume = range.start;
    let first = starts.partition_point(|&start| start < resume);
    starts[first..].iter().take_while(move |&&start| start + len <= range.end)
        .filter_map(move |&start| {
            if start < resume { return None; }
            resume = start + len;
            Some(start..resume)
        })
}

fn has_case_context_before(text: &str, floor: usize, start: usize) -> bool {
    let prefix = text[floor..start].trim_end_matches(|c: char| {
        javascript_whitespace(c) || matches!(c, '‘' | '’' | '\'' | '“' | '"')
    });
    let last_word = prefix.rsplit(|c: char| !c.is_alphabetic()).next().unwrap_or("");
    crate::text::matches_ascii_ci(last_word, &["in", "following", "citing", "applying", "distinguishing", "see", "per"])
}

fn is_titled_legislation_name(name: &str) -> bool {
    !crate::text::matches_ascii_ci(name, &[
        "an act", "the act", "this act", "that act", "any act", "each act", "such act",
        "the code", "this code", "the rules", "these rules", "the regulations", "these regulations", "the ordinance", "the law",
    ]) && name.rsplit_once(' ').is_some_and(|(_, last)| matches!(
        last,
        "Act" | "Code" | "Charter" | "Constitution" | "Regulation" | "Regulations"
            | "Rules" | "Ordinance" | "Convention" | "Treaty" | "Directive" | "Statute" | "Law"
    ))
}

fn has_precedent_frame(text: &str, floor: usize, start: usize, end: usize) -> bool {
    if has_case_context_before(text, floor, start) { return true; }
    let before = &text[line_start_of(text, start).max(floor)..start];
    if has_open_paren(before) { return true; }
    let bt = before.trim_end_matches([' ', '\t', '‘', '’', '\'', '“', '"']);
    if bt.ends_with([';', '(']) { return true; }
    let prev_word = bt.rsplit(|c: char| !c.is_alphabetic()).next().unwrap_or("");
    if crate::text::matches_ascii_ci(prev_word, &["of", "under", "like", "unlike", "contra", "cf", "compare", "re", "overruling", "affirming"]) {
        return true;
    }
    let after = text[end..].trim_start_matches([' ', '\t', ',', '’', '\'', 's']);
    let next_word = after.split(|c: char| !c.is_alphabetic()).next().unwrap_or("");
    crate::text::matches_ascii_ci(next_word, &[
        "decision", "judgment", "judgement", "case", "ruling", "principle", "test",
        "doctrine", "ratio", "held", "holds", "established", "confirmed",
        "affirmed", "overruled", "distinguished", "authority", "at", "supra",
    ])
}

/// Bare case-name references (`Jordan at para 12`, `Roe at 240`) to a full
/// citation earlier in the text, and a name conjoined to the citation in
/// front of it (`...; see Oakes, supra note 4 and Jordan.`).
pub(super) fn case_name_references(
    text: &str,
    citations: &[Citation],
    early_references: bool,
    units: Option<&[crate::UnitRange]>,
    tier: crate::Tier,
) -> Vec<Citation> {
    let (allow_safe, allow_moderate, allow_aggressive) = (
        tier != crate::Tier::Safest,
        matches!(tier, crate::Tier::Moderate | crate::Tier::Aggressive),
        tier == crate::Tier::Aggressive,
    );
    let mut names: Vec<_> = citations.iter().filter(|c| c.form == Form::Full)
        .flat_map(|c| crate::authority_table::case_reference_names(c).into_iter().map(move |n| (n, c.span.end, c.full_span.start, c.authority)))
        .collect();
    names.sort_by_key(|(name, ..)| std::cmp::Reverse(name.len()));
    names.dedup_by(|left, right| left.0 == right.0);
    let mut taken = CitationRanges::new(citations.iter().map(|c| {
        c.signal.as_ref().map_or_else(|| c.written_start(), |s| s.start.min(c.written_start()))..c.full_span.end
    }));
    let occurrences = Occurrences::new(text, names.iter().map(|(name, ..)| name.as_str()));
    let caption_lower_cell = std::cell::OnceCell::new();
    let get_caption_lower = || -> &str {
        caption_lower_cell.get_or_init(|| {
            if let Some(u) = units.filter(|u| u.iter().any(|r| r.kind == crate::UnitKind::Caption)) {
                u.iter().filter(|r| r.kind == crate::UnitKind::Caption).filter_map(|r| text.get(r.start..r.end)).collect::<Vec<_>>().join(" ").to_ascii_lowercase()
            } else {
                let end = text.char_indices().nth(1200).map_or(text.len(), |(idx, _)| idx);
                text[..end].to_ascii_lowercase()
            }
        })
    };
    let in_unit = |pos: usize, kind: crate::UnitKind| units.is_some_and(|u| u.iter().any(|r| r.kind == kind && r.start <= pos && pos < r.end));
    let litigant_names_cell = std::cell::OnceCell::new();
    let get_litigant_names = || -> &std::collections::HashSet<String> {
        litigant_names_cell.get_or_init(|| {
            let person_title = re_static!(
                r"(?-u)\b(?:Mr\.|Mrs\.|Ms\.|Miss|Dr\.|Prof\.|Judge|Justice|Lord|Lady|Sir|Dame)[ \t]+(?P<name>[A-Z][a-z]{3,})\b"
            );
            let litigant_appos = re_static!(
                r"(?-u)\b(?P<name>[A-Z][a-z]{3,}),[ \t]+the[ \t]+(?:plaintiff|defendant|appellant|respondent|applicant|petitioner|claimant|accused)\b"
            );
            person_title.captures_iter(text).chain(litigant_appos.captures_iter(text))
                .filter_map(|c| c.name("name").map(|n| n.as_str().to_ascii_lowercase()))
                .collect()
        })
    };
    let mut found: Vec<Citation> = Vec::new();
    let mut matches: Vec<Hit> = Vec::new();
    for ((name, after, before, authority), starts) in names.into_iter().zip(occurrences.iter()) {
        let is_full_case_style = authority == Authority::Case && (name.contains(" v ") || name.contains(" v. "));
        let is_titled_statute = authority.is_legislation() && is_titled_legislation_name(&name);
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
        if need_sort {
            matches.sort_by_key(|range| (range.start, range.end));
            matches.dedup();
        }
        for (idx, matched) in matches.iter().enumerate() {
            let (start, end) = (matched.start, matched.end);
            let is_early = if need_sort { end <= before } else { idx < early_len };
            if !crate::text::whole_words(text, start, end) || taken.overlaps(matched)
                || (authority.is_legislation() && continues_title(&name, &text[end..]))
                || (!authority.is_legislation() && authority != Authority::Case && !name.contains(' ')
                    && title_before_pin(text, end, taken.previous_end(start)).is_some_and(|title| title.start < start))
            {
                continue;
            }
            let previous_end = taken.previous_end(start);
            let expanded = (authority == Authority::Case && !is_full_case_style)
                .then(|| expand_versus_left(text, matched.clone(), previous_end))
                .flatten()
                .filter(|exp| !taken.overlaps(exp));
            let mut matched_span = expanded.unwrap_or_else(|| matched.clone());
            if authority == Authority::Case && !text[matched_span.clone()].ends_with(')') {
                if let Some(after) = text.get(matched_span.end..) {
                    let ws = after.len() - after.trim_start_matches([' ', '\t']).len();
                    if let Some(inside) = (ws > 0).then(|| after[ws..].strip_prefix('(')).flatten()
                        .and_then(|s| s.split_once(')').map(|(c, _)| c))
                        .filter(|c| is_upper_acronym(c, 2, 6)
                            && (crate::registry::registry().has_court_surface(c) || crate::resolve::is_court_tag(c)))
                    {
                        let cand_end = matched_span.end + ws + inside.len() + 2;
                        if !taken.overlaps(&(matched_span.start..cand_end)) {
                            matched_span.end = cand_end;
                        }
                    }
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
            let line_end = if need_tail || is_titled_statute || allow_safe {
                text[end..].find('\n').map_or(text.len(), |n| end + n)
            } else { next_start };
            let limit = next_start.min(line_end);
            let mut tail = if need_tail {
                metadata::tail(text, end, limit, TailRules { leg_parens: authority.is_legislation(), ..TailRules::default() })
            } else { metadata::Tail { end, ..metadata::Tail::default() } };
            if is_titled_statute && tail.pinpoints.is_empty() {
                if let Some(rest) = text.get(end..limit).map(|a| a.trim_start_matches([' ', '\t']))
                    .and_then(|t| t.strip_prefix(['-', '\u{2013}', '\u{2014}']))
                {
                    let pin_start = limit - rest.trim_start_matches([' ', '\t']).len();
                    if let Some((pins, pin_span)) = metadata::pinpoint_group(text, pin_start, limit, false).filter(|(p, _)| !p.is_empty()) {
                        tail.pinpoints = pins;
                        tail.end = pin_span.end;
                    }
                }
            }
            let mut written = matched_span.clone();
            if authority == Authority::Case && tail.pinpoints.is_empty() {
                if let Some((pin, pins)) = metadata::pre_of_locator(text, previous_end, start).filter(|(p, _)| !taken.overlaps(&(p.start..end))) {
                    written = pin.start..end;
                    tail.append_group(text, pin.start, pins, pin.end);
                }
            }
            let conjoined = previous_end > 0 && {
                let g = text[previous_end..start].trim_matches(javascript_whitespace);
                matches!(g.strip_prefix(',').unwrap_or(g).trim_start(), "and" | "&" | "et")
                    && text[end..limit].trim_start_matches(javascript_whitespace).chars().next().is_none_or(|c| ".;".contains(c))
            };
            let is_titled_statute_hit = allow_safe && is_titled_statute && {
                let line_start = line_start_of(text, start);
                let after = &text[end..line_end];
                !text[line_start..line_end].contains("....")
                    && !after.strip_prefix(" of ").is_some_and(|r| r.chars().next().is_some_and(char::is_uppercase))
                    && !after.strip_prefix(':').is_some_and(|r| r.trim_start().chars().next().is_some_and(char::is_uppercase))
                    && !after.trim_start_matches([' ', '\t']).split_whitespace().next().is_some_and(|w| matches!(
                        w.trim_end_matches(|c: char| !c.is_alphabetic()),
                        "Regulation" | "Regulations" | "Rules" | "Rule" | "Order" | "Bill"
                            | "Review" | "Advisory" | "Committee" | "Commission" | "Inquiry"
                            | "Panel" | "Board" | "Taskforce" | "Commentary"))
            };
            let after_trim = text[end..line_end].trim_start_matches([' ', '\t']);
            let person_or_litigant = allow_safe && is_distinctive_party && !is_full_case_style && tail.pinpoints.is_empty() && {
                let prev_word = text[..start].trim_end_matches([' ', '\t']).rsplit(|c: char| !c.is_ascii_alphabetic() && c != '.').next().unwrap_or("");
                let honorific = matches!(prev_word.trim_end_matches('.'),
                    "Mr" | "Mrs" | "Ms" | "Miss" | "Dr" | "Prof" | "Professor" | "Judge" | "Justice"
                        | "Lord" | "Lady" | "Sir" | "Dame" | "Hon" | "Senator" | "President" | "Officer"
                        | "Detective" | "Sergeant" | "Constable" | "Inspector" | "Minister"
                        | "Commissioner" | "Director" | "Attorney" | "Counsel" | "per" | "Per");
                let next_word = after_trim.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
                let judicial_post_nominal = matches!(next_word,
                    "J" | "JJ" | "JA" | "JJA" | "CJ" | "ACJ" | "LJ" | "LJJ"
                        | "MR" | "VC" | "DCJ" | "FCJ" | "SCJ" | "JSC" | "QC" | "KC" | "SC");
                honorific || judicial_post_nominal || crate::text::starts_ascii_ci(after_trim, &[
                    "testified ", "signed ", "lived ", "worked ", "paid ", "told ", "asked ", "went ",
                    "drove ", "arrived ", "died ", "married ", "bought ", "sold ", "hired ", "fired ",
                    "owned ", "received ", "sent ", "wrote ", "called ", "met ", "visited ", "left ",
                    ", the plaintiff", ", the defendant", ", the appellant", ", the respondent",
                    ", the applicant", ", the petitioner", ", the claimant", ", the accused",
                ])
            };
            let followed_by_v = crate::text::starts_ascii_ci(after_trim, &["v ", "v. ", "vs ", "vs. ", "versus ", "c ", "c. "]);
            let context_party = allow_moderate && is_distinctive_party && !person_or_litigant
                && !followed_by_v && tail.pinpoints.is_empty() && has_case_context_before(text, previous_end, start);
            let bare_known = is_full_case_style || (allow_moderate && (is_titled_statute_hit || context_party))
                || (allow_aggressive && is_distinctive_party && !in_caption && !is_doc_litigant
                    && !person_or_litigant && has_precedent_frame(text, previous_end, start, end));
            if tail.pinpoints.is_empty() && !bare_known && (!conjoined || is_early) { continue; }
            let reason = if !tail.pinpoints.is_empty() || conjoined { "case_name_reference" }
                else if is_titled_statute { "statute_short_name" }
                else if is_full_case_style { "bare_case_style" }
                else if context_party { "context_case_party" }
                else { "bare_case_party" };
            let mut citation = name_reference(text, matched_span, written.clone(), authority, reason, tail);
            citation.signal = signal(text, previous_end, written.start);
            push_ref(&mut taken, &mut found, citation);
        }
    }
    let r_v_pinpoint = re_static!(
            r"(?-u:\b)(?P<case>(?:R\.?[ \t]+v\.?|R\.?[ \t]+c\.?|Attorney[ \t]+General(?:[ \t]+\([^()\n]{2,40}\))?[ \t]+v\.?)[ \t]+[A-Z][A-Za-z'’-]+(?:[ \t]+(?:of|the|and|de|du|des|la|le|[A-Z][A-Za-z'’-]+)){0,3})(?:[, \t]+(?:at[ \t]+)?(?:[Pp]aras?\.?|[Pp]aragraphs?|¶¶?|\[\d+\]|at[ \t]+\d))"
        );
        let r_paren_v = re_static!(
            r"(?-u:\b)(?P<case>R\.?[ \t]*\([A-Z][A-Za-z0-9'\u{2019}&., -]{1,60}\)[ \t]+v\.?[ \t]+[A-Z][A-Za-z0-9'\u{2019}&-]+(?:[ \t]+(?:of|the|for|and|&|in|on|to|at|de|du|des|la|le|[A-Z][A-Za-z0-9'\u{2019}&-]+)){0,8})"
        );
        let dash_leg_anchor = re_static!(
            r"^(?P<kind>Act|Code|Regulation|Regulations|Rules|Ordinance|Charter|Constitution|Treaty|Convention|Directive)[ \t]*[-–—](?P<pin>[ \t]*(?:[Cc]lauses?|[Ss]ections?|[Ss]ubsections?|[Aa]rticles?|[Rr]ules?|[Rr]egulations?|[Ss]chedules?|[Pp]arts?|[Ss]s?\.?|[Aa]rts?\.?|[Rr]r?\.?|[Cc]ls?\.?)[ \t]*[0-9][0-9A-Za-z.:()-]*(?:[ \t]*(?:,|and|&|to|–|-)[ \t]*[0-9][0-9A-Za-z.:()-]*)*)"
        );
        let case_at_para_anchor = re_static!(r"^at[ \t]+(?:[Pp]aras?\.?|[Pp]aragraphs?|¶¶?|\[\d+\])");
        let is_non_body = |pos: usize| in_unit(pos, crate::UnitKind::Toc) || in_unit(pos, crate::UnitKind::Index) || in_unit(pos, crate::UnitKind::Heading);
        let cues = reference_cues(text);
        let text_bytes = text.as_bytes();
        if cues.crown {
            for written in r_v_pinpoint.captures_iter(text).filter_map(|c| c.name("case")).map(|m| m.start()..m.end()) {
                if !taken.overlaps(&written) && !is_non_body(written.start) {
                    try_push_tail_reference(text, written, text.len(), Authority::Case, "bare_case_pinpoint_reference", true, |t| !t.pinpoints.is_empty(), &mut taken, &mut found);
                }
            }
        }
        if cues.applicant {
            for written in r_paren_v.find_iter(text).map(|m| m.start()..m.end()) {
                if !taken.overlaps(&written) && !is_non_body(written.start) {
                    let tail = metadata::tail(text, written.end, taken.next_start(written.end, text.len()), TailRules::default());
                    push_ref(&mut taken, &mut found, name_reference(text, written.clone(), written, Authority::Case, "bare_jr_case_style", tail));
                }
            }
        }
        for trig in cues.legislation {
            let (s, e) = (trig.start(), trig.end());
            if !is_ascii_word_boundary(text_bytes, s, e) || !text[e..].trim_start_matches([' ', '\t']).starts_with(['-', '\u{2013}', '\u{2014}']) {
                continue;
            }
            let win_end = crate::text::line_window_end(text, e, 96);
            let Some(caps) = dash_leg_anchor.captures(&text[s..win_end]) else { continue };
            let (Some(kind_m), Some(pin_m)) = (caps.name("kind"), caps.name("pin")) else { continue };
            let (kind_start, kind_end) = (s + kind_m.start(), s + kind_m.end());
            let pin_trimmed = pin_m.as_str().trim_start_matches([' ', '\t']);
            let pin_start = s + pin_m.start() + (pin_m.as_str().len() - pin_trimmed.len());
            let pin_end = pin_start + pin_trimmed.trim_end_matches(['.', ',', ';', ':']).len();
            let line_start = line_start_of(text, kind_start);
            let title_start = line_start + super::walk_backwards_title(
                text[line_start..kind_start].trim_end_matches([' ', '\t']), 6, false,
                |w| is_cap_word(w, 1, true),
                |w| matches!(w, "of" | "the" | "for" | "and" | "&" | "in" | "on" | "to"),
            );
            let full = title_start..pin_end;
            if title_start == kind_start || taken.overlaps(&full) || is_non_body(full.start) { continue; }
            let auth = legislation_authority_from_title(&text[title_start..kind_end]);
            let mut tail = metadata::tail(text, pin_end, taken.next_start(pin_end, text.len()), TailRules::default());
            if let Some((pins, _)) = metadata::pinpoint_group(text, pin_start, pin_end, false) { tail.pinpoints = pins; }
            push_ref(&mut taken, &mut found, name_reference(text, title_start..kind_end, full, auth, "dash_legislation_pinpoint", tail));
        }
        for m in cues.pinpoints {
            let at_start = m.start() + 1;
            if !is_ascii_word_boundary(text_bytes, at_start, at_start + 2) { continue; }
            let Some(&fb) = text[m.end()..].trim_start_matches([' ', '\t']).as_bytes().first() else { continue };
            if !matches!(fb, b'p' | b'P' | b'[' | 0xC2) || !case_at_para_anchor.is_match(&text[at_start..crate::text::window_end(text, at_start, 32)]) {
                continue;
            }
            let line_start = line_start_of(text, at_start);
            let before = text[line_start..at_start].trim_end_matches([' ', '\t']);
            let end = line_start + before.len();
            let start = line_start + super::walk_backwards_title(
                before, 5, false,
                |w| is_cap_word(w, 3, false),
                |w| matches!(w, "v" | "v." | "c" | "c." | "of" | "the" | "and" | "for" | "on" | "de" | "du" | "des" | "la" | "le"),
            );
            let Some(written) = (start < end).then(|| trim_leading_case_signals(text, start, end)).flatten() else { continue };
            let candidate = &text[written.clone()];
            let words: Vec<&str> = candidate.split_whitespace().collect();
            let multiword_mixed = words.len() >= 2 && words.iter().any(|w| w.chars().any(char::is_lowercase));
            if candidate.chars().count() >= 3 && candidate.chars().next().is_some_and(char::is_uppercase)
                && (words.iter().any(|w| matches!(*w, "v" | "v." | "c" | "c." | "Re")) || multiword_mixed)
                && !generic_party(candidate) && !crate::authority_table::has_disqualifying_case_word(candidate)
                && crate::text::whole_words(text, written.start, written.end) && !taken.overlaps(&written) && !is_non_body(written.start)
            {
                try_push_tail_reference(text, written, text.len(), Authority::Case, "bare_case_pinpoint_reference", true, |t| !t.pinpoints.is_empty(), &mut taken, &mut found);
            }
        }
    found
}

/// Footnote-opening and note-sentence-opening `At <pinpoint>` (`At [148]`, `At 473–474`, `At para 12`)
/// acting as an implied ibid to the immediately preceding note or sentence's authority.
pub(crate) fn note_at_ibids(text: &str, notes: &[crate::NoteRange], citations: &[Citation]) -> Vec<Citation> {
    let mut found = Vec::new();
    let overlaps_existing = |range: &Hit, extra: &[Citation]| citations.iter().chain(extra.iter()).any(|c| {
        c.full_span.start.min(c.span.start) < range.end && range.start < c.full_span.end.max(c.span.end)
    });
    for note in notes {
        let Some(slice) = text.get(note.start..note.end) else { continue };
        let leading_ws = slice.len() - slice.trim_start().len();
        let after_ws = &slice[leading_ws..];
        let digits = after_ws.bytes().take_while(u8::is_ascii_digit).count();
        let body_rel = if (1..=4).contains(&digits) && after_ws[digits..].starts_with(|c: char| c.is_ascii_whitespace() || c == '.') {
            let rest = &after_ws[digits..];
            leading_ws + digits + (rest.len() - rest.trim_start_matches(['.', ' ', '\t']).len())
        } else { leading_ws };
        let mut starts = vec![note.start + body_rel];
        let mut depth = 0i32;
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
                if !tail.pinpoints.is_empty() && !overlaps_existing(&core, &found) {
                    let mut citation = blank_citation(text, Form::Ibid, Authority::Unknown, core.clone(), "reference_grammar");
                    citation.full_span = span(text, core.start..tail.end.max(core.end));
                    apply_tail(&mut citation, &mut tail);
                    found.push(citation);
                    continue;
                }
            }
            let Some(after_at) = rest.strip_prefix("At") else { continue };
            let ws = after_at.bytes().take_while(|&b| matches!(b, b' ' | b'\t')).count();
            if ws == 0 { continue; }
            let Some((pinpoints, span_end)) = metadata::note_at_locator(text, at_pos + 2 + ws, note.end) else { continue };
            let range = at_pos..span_end;
            if text.get(span_end..note.end).is_some_and(|a| a.trim_start().starts_with("of ")) || overlaps_existing(&range, &found) { continue; }
            let mut citation = blank_citation(text, Form::Ibid, Authority::Unknown, range, "reference_grammar");
            citation.fields.pin_cite = Some(citation.span.clone());
            citation.fields.pin_cite_kind = pinpoints.first().map(|pin| pin.kind);
            citation.pinpoints = pinpoints;
            citation.reasons.push("pinpoint_grammar".to_owned());
            found.push(citation);
        }
    }
    found
}

/// Don't let "RTTE" in "RTTE Directive" inherit the definition of
/// "RTTE" alone, or truncate a treaty title at "Charter".
pub(super) fn continues_title(name: &str, after: &str) -> bool {
    let rest = after.trim_start_matches([' ', '\t']);
    if rest.len() == after.len() {
        return after.strip_prefix('\n').is_some_and(|line| line.starts_with("(Amendment)"));
    }
    let mut words = rest.split_whitespace();
    let Some(first) = words.next() else { return false; };
    let word = first.trim_end_matches([',', '.', ';', ':']);
    let acronym = name.len() >= 2 && name.bytes().all(|b| b.is_ascii_uppercase());
    if (acronym || name.split_whitespace().next_back().is_some_and(instrument_noun))
        && rest.as_bytes().get(..4).is_some_and(crate::text::is_year_bytes)
    {
        return true;
    }
    if acronym && matches!(word, "directive" | "regulation" | "Act" | "General" | "Committee") { return true; }
    if matches!(word, "(revised)" | "(Revised)" | "(Amendment)") || instrument_noun(word) {
        return true;
    }
    if !matches!(word, "of" | "on") { return false; }
    let Some(next) = words.next() else { return false; };
    let next = if next == "the" { words.next().unwrap_or_default() } else { next };
    let next_clean = next.trim_end_matches([',', '.', ';', ':', ')', ']', '"', '\u{201d}']);
    next.starts_with(char::is_uppercase) || is_year_bytes(next_clean.as_bytes())
}

const ACT_MODIFIERS: &[&str] = &[
    "this", "that", "those", "these", "said", "same", "amended", "principal", "relevant", "governing", "applicable",
    "former", "repealed", "revised", "current", "old", "new", "present", "impugned", "federal", "provincial", "state",
    "national", "municipal",
];

fn starts_with_post_1700_year(s: &str) -> Option<&str> {
    s.get(..4).filter(|y| is_year_bytes(y.as_bytes()) && !y.starts_with("16") && !s[4..].starts_with(char::is_alphanumeric))
}

fn instrument_noun(word: &str) -> bool {
    matches!(word, "Act" | "Acts" | "Akta" | "Code" | "Codes" | "Ordinance" | "Charter" | "Constitution" | "Treaty" | "Convention"
        | "Rule" | "Rules" | "Regulation" | "Regulations" | "Directive" | "Statute" | "Law" | "Laws"
        | "Bill" | "Bylaw" | "Protocol" | "Covenant")
}

/// The name immediately after a provision. A connector licenses a descriptive
/// title. Without one we require a known abbreviation or instrument noun,
/// as in "Article 267 TFEU" or "section 7 Charter rights".
fn provision_title<'a>(raw: &'a str, linked: bool, known: &impl Fn(&str) -> bool)
    -> Option<(&'a str, Authority, &'static str)>
{
    if linked {
        let word = raw.split_whitespace().next()?;
        if ACT_MODIFIERS.contains(&word) {
            let source = raw[word.len()..].trim_start();
            let noun = source.split(|c: char| !c.is_ascii_alphabetic()).next()?;
            if !instrument_noun(noun) && !matches!(noun, "directive" | "regulation" | "regulations" | "act"
                | "code" | "rules" | "charter" | "convention" | "law" | "statute" | "treaty" | "ordinance")
            {
                return None;
            }
            let len = raw.len() - source.len() + noun.len();
            return Some((&raw[..len], Authority::Statute, "bare_act_reference"));
        }
    }
    let mut end = 0;
    let mut legislation = false;
    let mut other = false;
    let mut rest = raw;
    for i in 0..18 {
        let offset = raw.len() - rest.len();
        let Some(token) = rest.split_whitespace().next() else { break };
        rest = rest[token.len()..].trim_start();
        // A sentence stop can be followed immediately by the call to a
        // footnote (the Act.2). It still ends the title.
        let word = token.split_once('.').filter(|(_, rest)| rest.starts_with(|c: char| c.is_ascii_digit()))
            .map_or(token, |(word, _)| word);
        let word = word.trim_end_matches(['.', ',', ';', ':', '?', '!', ']', '\u{2019}', '\u{201d}', '"']);
        let word = if word.starts_with('(') { word } else { word.trim_end_matches(')') };
        if matches!(word, "of" | "the" | "for" | "and" | "&" | "in" | "on" | "to") && i > 0 {
            if legislation && (word == "to" || word == "and" && rest.split_whitespace().next().is_some_and(|next| {
                PinpointKind::from_label(next).is_some() || next == "the"
            })) {
                break;
            }
            continue;
        }
        let year = crate::text::is_year_bytes(word.as_bytes());
        let act_number = legislation && i == 1 && (1..=4).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_digit());
        if word.is_empty() || !(year || act_number || word.starts_with(char::is_uppercase)
            || i > 0 && matches!(word, "(Amendment)" | "(revised)" | "(Revised)"))
        {
            break;
        }
        let next_year = i == 0 && starts_with_post_1700_year(rest).is_some();
        let acronym_year = i == 0 && next_year && is_upper_acronym(word, 2, 6) && !is_non_statute_acronym(word);
        if i == 0 && !linked {
            if !instrument_noun(word) && !known(word) && !acronym_year { return None; }
            // "ss. 50, 18.2 Rule 398" starts a new provision at Rule.
            if PinpointKind::from_label(word).is_some()
                && rest.starts_with(|c: char| c.is_ascii_digit() || c == '(')
            {
                return None;
            }
        }
        end = offset + word.len();
        legislation |= instrument_noun(word) || i == 0 && (known(word) || acronym_year);
        other |= matches!(word, "Order" | "Judgment" | "Decision" | "Resolution" | "Ruling"
            | "Affidavit" | "Affirmation" | "Exhibit" | "Exh" | "Transcript" | "Statement" | "Claim"
            | "Defence" | "Defense" | "Complaint" | "Petition" | "Motion" | "Brief" | "Factum"
            | "Submission" | "Submissions" | "Report" | "Manual" | "Guidelines" | "Policy"
            | "Agreement" | "Contract" | "Lease" | "Deed" | "Will" | "Schedule" | "Appendix"
            | "Annex" | "Memorandum" | "Notice" | "Circular" | "Letter" | "Minutes" | "Pleading"
            | "Pleadings" | "Summons" | "Application" | "Indictment" | "Information");
        if token == "No." {
            let code = rest.split_whitespace().next().unwrap_or_default().trim_end_matches(['.', ',', ';', ')']);
            if code == "of" { continue; }
            if code.starts_with(|c: char| c.is_ascii_digit()) {
                end = raw.len() - rest.len() + code.len();
            }
            break;
        }
        if token.len() > word.len() {
            // Only a comma directly on the title can introduce a year, or continue a serialized
            // "of/on <A>, <B> and <C>" clause inside a treaty/statute name (e.g. Economic, Social and Cultural Rights).
            if legislation && token.strip_suffix(',') == Some(word) {
                if let Some(year) = starts_with_post_1700_year(rest) {
                    end = raw.len() - rest.len() + year.len();
                } else if !instrument_noun(word) && !year
                    && rest.starts_with(char::is_uppercase)
                    && [" of ", " on ", " for "].iter().any(|p| raw[..offset].contains(p))
                    && rest.split_whitespace().take(4).any(|w| matches!(w, "and" | "&"))
                {
                    continue;
                }
            }
            break;
        }
        if (!linked && !(next_year && legislation)) || (year || act_number) && legislation { break; }
    }
    if linked && legislation && end > 0 {
        if let Some(ext) = jur_paren_len(&raw[end..]) {
            end += ext;
        }
    }
    let title = &raw[..end];
    let acronym_head = title
        .split_once(' ')
        .filter(|(_, y)| y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit()))
        .map_or(title, |(head, _)| head);
    let acronym = is_upper_acronym(acronym_head, 2, 6)
        && (known(acronym_head) || !is_non_statute_acronym(acronym_head));
    if instrument_noun(title) {
        return Some((title, Authority::Statute, "bare_act_reference"));
    }
    let authority = if legislation || acronym { Authority::Statute } else if other { Authority::Unknown } else { return None; };
    Some((title, authority, "pre_of_named_source"))
}

fn jur_paren_len(s: &str) -> Option<usize> {
    const CODES: &[&str] = &[
        "Cth", "NSW", "N.S.W.", "Vic", "V.I.C.", "Qld", "Q.L.D.", "SA", "S.A.", "WA", "W.A.",
        "Tas", "T.A.S.", "NT", "N.T.", "ACT", "A.C.T.", "UK", "U.K.", "NZ", "N.Z.", "Ire",
        "Can", "US", "U.S.", "Austl", "Imp", "HK", "SG",
    ];
    let trimmed = s.trim_start_matches([' ', '\t']);
    let ws = s.len() - trimmed.len();
    let inside = (ws > 0).then(|| trimmed.strip_prefix('('))??;
    let code = super::forms::match_code(inside, CODES, false)?;
    inside[code.len()..].starts_with(')').then_some(ws + 1 + code.len() + 1)
}

fn extend_jur_paren(text: &str, start: usize, end: usize) -> usize {
    if !text[start..end].ends_with(')') {
        if let Some(ext) = jur_paren_len(&text[end..]) {
            return end + ext;
        }
    }
    end
}

/// "Basic Law, art 104", "Code of Criminal Procedure, art. 627".
/// Stay on the same line and outside the previous citation.
fn title_before_pin(text: &str, pos: usize, floor: usize) -> Option<Hit> {
    let floor = floor.max(crate::text::window_start(text, pos, 160));
    let before = text.get(floor..pos)?.trim_end_matches([' ', '\t']);
    let before = before.strip_suffix(',').unwrap_or(before).trim_end_matches([' ', '\t']);
    let end = floor + before.len();
    if !before.ends_with(char::is_alphabetic) { return None; }
    let line = before.rsplit('\n').next()?;
    let start = super::walk_backwards_title(
        line, 14, true,
        |w| w.starts_with(char::is_uppercase) && w.chars().all(|c| c.is_alphabetic() || matches!(c, '-' | '\'' | '\u{2019}')),
        |w| matches!(w, "of" | "the" | "and" | "&" | "for" | "on" | "in"),
    );
    let title = trim_leading_case_signals(text, end - line.len() + start, end)?;
    let name = crate::text::without_article(&text[title]);
    if !name.split_whitespace().any(instrument_noun) { return None; }
    Some(end - name.len()..end)
}

/// Read the list once. Its end decides whether a title follows, so a
/// repeated label or a spaced subdivision cannot detach the instrument.
fn provision_reference(
    text: &str, range: Hit, taken: &CitationRanges, allow_bare: bool,
    previous_provision: Option<usize>, known: &impl Fn(&str) -> bool,
) -> Option<Citation> {
    let start = range.start;
    let limit = taken.next_start(start, range.end).min(range.end);
    let (pins, mut phrase) = metadata::pinpoint_group(text, start, limit, false)?;
    phrase.start = metadata::leading_provision_prefix(text, taken.previous_end(start), phrase.start);
    let order_rule = matches!(pins[0].kind, PinpointKind::Order | PinpointKind::Part)
        && pins.get(1).is_some_and(|p| p.kind == PinpointKind::Rule);
    let previous = taken.previous_end(start);
    let end = phrase.end;
    let suffix = &text[end..limit];
    // Skip ECHR parenthetical restatement glosses like `(art. 5-4)` immediately
    // following an Article citation (`Article 5 par. 4 (art. 5-4)`).
    if pins[0].kind == PinpointKind::Article
        && pins[0].last.is_some()
        && text[..start].ends_with('(')
        && suffix.starts_with(')')
        && previous > 0
        && start.saturating_sub(previous) <= 4
    {
        return None;
    }
    let suffix = if text[..start].ends_with('(') {
        suffix.strip_prefix(')').unwrap_or(suffix)
    } else { suffix };
    let after = suffix.trim_start();
    let linked = metadata::instrument_after(after);
    let raw = if let Some(rest) = linked {
        let rest = rest.trim_start().trim_start_matches(['\'', '"', '\u{2018}', '\u{201c}']);
        crate::text::without_article(rest)
    } else {
        after
    };
    let window = &raw[..crate::text::window_end(raw, 0, 256)];
    let title = window.split_once('\n').map_or(window, |(line, rest)| {
        if rest.starts_with("(Amendment)") { window } else { line }
    });
    let named = (suffix.len() > after.len() || linked.is_some()).then(|| provision_title(title, linked.is_some(), known)).flatten();
    let mut citation = if let Some((name, authority, reason)) = named {
        let name_start = limit - raw.len();
        let name_end = name_start + name.len();
        let mut style_start = name_start;
        if reason == "bare_act_reference" {
            if let Some(first_word) = name.split_whitespace().next().filter(|w| ACT_MODIFIERS.contains(w)) {
                let after_word = &name[first_word.len()..];
                style_start = name_start + (name.len() - after_word.trim_start().len());
            }
        }
        let mut c = blank_citation(text, Form::Reference, authority, phrase.start..name_end, reason);
        c.style = Some(span(text, style_start..name_end));
        if reason != "bare_act_reference" {
            c.short_name = Some(name.to_owned());
            let short_limit = crate::text::line_window_end(text, name_end, 120).min(limit);
            if let Some((short, short_span)) = trailing_short_form(text, name_end, name, authority, short_limit) {
                c.full_span = span(text, phrase.start..short_span.end);
                c.explicit_short_name = Some(short);
                c.fields.explicit_short_span = Some(short_span);
            }
        }
        c
    } else if let Some(title) = title_before_pin(text, phrase.start, taken.previous_end(phrase.start)) {
        let is_bare_noun = instrument_noun(&text[title.clone()]);
        let mut c = blank_citation(text, Form::Reference, Authority::Statute, title.start..end,
            if is_bare_noun { "bare_act_reference" } else { "short_form_reference" });
        c.style = Some(span(text, title.clone()));
        if !is_bare_noun {
            c.short_name = Some(text[title].to_owned());
        }
        c
    } else {
        if !allow_bare && !order_rule || linked.is_some() && raw.starts_with(char::is_uppercase)
            || matches!(pins[0].kind, PinpointKind::Paragraph | PinpointKind::Chapter | PinpointKind::Division
                | PinpointKind::Part | PinpointKind::Order | PinpointKind::Schedule) && pins.len() == 1
        {
            return None;
        }
        // With no named instrument, a bare R/r touching the number (R10, R724, r3)
        // or a spaced currency figure (R 97 988 700.18) is ambiguous with a rand
        // amount, road number, or stray label.
        let tok = &text[start..end];
        if tok.strip_prefix(['R', 'r']).is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()))
            || (tok.starts_with("R ")
                && text[end..]
                    .strip_prefix(' ')
                    .is_some_and(|rest| rest.len() >= 3 && rest.as_bytes()[..3].iter().all(u8::is_ascii_digit)))
        {
            return None;
        }
        if pins[0].kind == PinpointKind::Article && pins[0].first == "I" && text[..start].ends_with("this ") {
            return None;
        }
        // A comma after a source introduces its own pinpoint. A comma
        // after "recital 29 of the Directive" can begin a new provision.
        if previous > 0 && previous_provision != Some(previous)
            && text[previous..start].chars().all(|c| matches!(c, ',' | ')' | ']') || c.is_whitespace())
        {
            return None;
        }
        let before_trim = text[..start].trim_end_matches([' ', '\t']);
        let preceded_by_the = before_trim.strip_suffix("the").or_else(|| before_trim.strip_suffix("The"))
            .is_some_and(|head| !head.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_'));
        if preceded_by_the
            && text[end..].trim_start_matches([' ', '\t']).split(|c: char| !c.is_ascii_alphabetic()).next()
                .is_some_and(|w| matches!(w,
                    "Prohibition" | "Exemption" | "Guidelines" | "Notice" | "Test" | "Threshold"
                        | "Requirement" | "Regime" | "Scheme" | "Exception" | "Limitation"
                        | "Restriction" | "Defence" | "Defense" | "Offence" | "Offense"))
        {
            return None;
        }
        if let Some(at_start) = leading_at_start(text, previous, phrase.start) { phrase.start = at_start; }
        blank_citation(text, Form::Reference, Authority::Statute, phrase.start..end, "bare_provision_reference")
    };
    if order_rule {
        citation.authority = Authority::CourtRule;
    }
    citation.fields.pin_cite = Some(span(text, phrase));
    citation.fields.pin_cite_kind = Some(pins[0].kind);
    citation.pinpoints = pins;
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
    {
        return true;
    }
    let rest = after.trim_start_matches([' ', '\t']);
    if rest.len() == after.len() { return false; }
    let word = rest.split(|c: char| !(c.is_ascii_lowercase() || matches!(c, '\'' | '\u{2019}'))).next().unwrap_or("");
    let base = word.split(['\'', '\u{2019}']).next().unwrap_or("");
    if base.is_empty() || !base.bytes().all(|b| b.is_ascii_lowercase()) { return false; }
    let after_base = &rest[base.len()..];
    if !after_base.is_empty()
        && !after_base.starts_with(|c: char| matches!(c, ' ' | '\t' | ',' | '.' | ';' | ':' | ')' | '(' | '\'' | '\u{2019}' | '\r' | '\n'))
    {
        return false;
    }
    // Person/party nouns modified by an acronym ("evicted ESTA occupiers", "an ERISA claimant")
    // name people rather than the statute; keep framework/relief nouns ("PLA regime", "CCAA orders").
    matches!(base,
        "occupier" | "occupiers" | "claimant" | "claimants" | "plaintiff" | "plaintiffs"
            | "defendant" | "defendants" | "applicant" | "applicants" | "respondent" | "respondents"
            | "petitioner" | "petitioners" | "employee" | "employees" | "employer" | "employers"
            | "worker" | "workers" | "offender" | "offenders" | "debtor" | "debtors"
            | "creditor" | "creditors" | "tenant" | "tenants" | "landlord" | "landlords"
    )
}

fn leading_at_start(text: &str, previous: usize, start: usize) -> Option<usize> {
    const VERBS: &[&str] = &[
        "look", "looks", "looked", "looking", "aim", "aimed", "aiming",
        "direct", "directed", "directing", "point", "pointed", "pointing",
        "stare", "glance", "guess",
    ];
    let before = &text[previous..start];
    if before.contains('\n') { return None; }
    let trimmed = before.trim_end_matches([' ', '\t']);
    if trimmed.len() == before.len() { return None; }
    let prefix = trimmed.strip_suffix("at").or_else(|| trimmed.strip_suffix("At"))?;
    let at_start = previous + prefix.len();
    if at_start > 0 && text[..at_start].chars().next_back().is_some_and(char::is_alphanumeric) { return None; }
    let prev_word = text[..at_start].trim_end_matches([' ', '\t']).rsplit(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
    (!crate::text::matches_ascii_ci(prev_word, VERBS)).then_some(at_start)
}

/// References to a work by the short form a note part defines for it ("… Report (2019) [IBP]" … "IBP, at 21"):
/// the short form written after the part, word for word and outside every citation, with a pinpoint, or, with
/// `bare`, alone ("the Charter"). `table` holds each short form and where its definition ends.
pub(crate) fn short_form_references(
    text: &str,
    citations: &[Citation],
    table: &crate::authority_table::AuthorityTable,
    bare: bool,
    notes: Option<&[crate::NoteRange]>,
    tier: crate::Tier,
) -> Vec<Citation> {
    let defined = table.definitions();
    let mut taken = CitationRanges::new(citations.iter().map(|c| c.written_start()..c.full_span.end));
    let (mut found, mut standalone) = (Vec::new(), Vec::new());
    let allow_pinless_mention = bare || !matches!(tier, crate::Tier::Safest | crate::Tier::Safe);
    if tier != crate::Tier::Safest && !defined.is_empty() {
        let names: Vec<_> = defined.iter().filter(|(n, _)| n.chars().count() >= 2 && n.chars().any(char::is_alphabetic)).collect();
        let sf_occurrences = Occurrences::new(text, names.iter().map(|(n, ..)| n.as_str()));
        for ((name, definition), starts) in names.into_iter().zip(sf_occurrences.iter()) {
            let (after, ref_authority) = (definition.after, definition.authority.unwrap_or(Authority::Unknown));
            let explicit = definition.explicit_instrument.filter(|_| ref_authority.is_legislation()
                && ((name.len() >= 3 && name.bytes().all(|b| b.is_ascii_uppercase()) && !is_non_statute_acronym(name)) || is_titled_legislation_name(name)));
            let mut min_next = after;
            for matched in within(starts, name.len(), after..text.len()) {
                let start = matched.start;
                if start < min_next { continue; }
                let mut matched = matched;
                if ref_authority.is_legislation() && !instrument_noun(name) {
                    matched.end = extend_jur_paren(text, start, matched.end);
                }
                let matched_end = matched.end + if text.get(matched.end..).is_some_and(|r| r.starts_with(" case")) { 5 } else { 0 };
                min_next = matched_end;
                if !crate::text::whole_words(text, start, matched_end) || taken.overlaps(&(start..matched_end)) || continues_title(name, &text[matched_end..]) {
                    continue;
                }
                if instrument_noun(name) {
                    let prev_ws = text[..start].trim_end_matches(' ');
                    if prev_ws.chars().next_back().is_some_and(char::is_alphabetic) {
                        let prev = prev_ws.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
                        let signal_or_lead = crate::text::matches_ascii_ci(prev, &[
                            "the", "a", "an", "this", "that", "such", "see", "also", "compare",
                            "contrast", "under", "in", "of", "to", "for", "by", "at", "as", "on", "per", "if", "and", "or",
                        ]);
                        if !signal_or_lead && prev.chars().next().is_some_and(char::is_uppercase) { continue; }
                    }
                    if text[matched_end..].trim_start_matches([' ', '\t']).strip_prefix("of ")
                        .is_some_and(|a| a.trim_start().chars().next().is_some_and(char::is_uppercase))
                    {
                        continue;
                    }
                }
                if let Some(c) = leading_provision(text, matched.clone(), ref_authority, &taken) {
                    push_ref(&mut taken, &mut found, c);
                    continue;
                }
                let limit = taken.next_start(matched_end, text.len())
                    .min(crate::text::line_window_end(text, matched_end, text.len().saturating_sub(matched_end)));
                let defined_here = explicit.is_some_and(|at| start >= at) && matched.end == matched_end;
                let pinless_kept = !defined_here && allow_pinless_mention && (bare || definition.distinctive);
                let mut cached_tail = (pinless_kept || metadata::tail_can_have_pinpoint_or_paren(text, matched_end, limit)).then(|| {
                    let mut tail = metadata::tail(text, matched_end, limit, TailRules { leg_parens: ref_authority.is_legislation(), ..TailRules::default() });
                    if tail.pinpoints.is_empty() {
                        if let Some((_phrase, pins, paren_end)) = tail.parentheticals.first().and_then(|p| metadata::parenthesized_pinpoints(text, p, false, ref_authority.is_legislation())) {
                            tail.pinpoints = pins;
                            tail.end = tail.end.max(paren_end);
                        }
                    }
                    tail
                });
                if cached_tail.as_ref().is_some_and(|t| !t.pinpoints.is_empty()) {
                    push_ref(&mut taken, &mut found, name_reference(text, matched.clone(), start..matched_end, ref_authority, "short_form_reference", cached_tail.take().unwrap()));
                    continue;
                }
                if let Some((pin, pins)) = (!ref_authority.is_legislation() || !instrument_noun(name))
                    .then(|| metadata::pre_locator(text, taken.previous_end(start), start, ref_authority.is_legislation())).flatten()
                    .filter(|(pin, _)| !taken.overlaps(&(pin.start..matched_end)))
                {
                    let mut tail = cached_tail.unwrap_or_else(|| metadata::tail(text, matched_end, limit, TailRules::default()));
                    tail.append_group(text, pin.start, pins, pin.end);
                    push_ref(&mut taken, &mut found, name_reference(text, matched.clone(), pin.start..matched_end, ref_authority, "short_form_reference", tail));
                    continue;
                }
                if defined_here && !is_attributive_acronym_use(text, start, matched_end, name) {
                    let after_sub = text[matched_end..].strip_prefix(':')
                        .is_some_and(|r| r.trim_start_matches([' ', '\t']).starts_with(char::is_uppercase));
                    let before_line = &text[line_start_of(text, start)..start];
                    let in_report_title = after_sub || {
                        let bt = before_line.trim_end_matches([' ', '\t']);
                        let bt = bt.strip_suffix("the").or_else(|| bt.strip_suffix("The")).map_or(bt, |s| s.trim_end_matches([' ', '\t']));
                        crate::text::ends_ascii_ci(bt, &["review of", "review of interactions between", "report on", "inquiry into"])
                    };
                    if !in_report_title {
                        standalone.push((matched, ref_authority));
                    }
                } else if pinless_kept {
                    push_ref(&mut taken, &mut found, name_reference(text, matched.clone(), start..matched_end, ref_authority, "short_form_mention", cached_tail.unwrap()));
                }
            }
        }
    }
    {
        let abbr_statute_pin = re_static!(
            r"(?-u)\b(?P<name>(?P<acronym>[A-Z]{2,6})(?:[ \t]+(?:Act|Code|Rules|Reg(?:ulation)?s?))?(?:[ \t]+(?:18|19|20)\d{2})?)\b(?:,?[ \t]+(?:at[ \t]+)?(?:[Ss]ections?|[Ss]ecs?\.?|[Ss]s?\.?|[Aa]rticles?|[Aa]rts?\.?|[Rr]egulations?|[Rr]egs?\.?)[ \t]*\d)"
        );
        let pre_of_statute_acr = re_static!(
            r"(?-u)\b(?P<full>(?P<pin>\d{1,4}(?:\([0-9A-Za-z.]+\))+)[ \t]+of[ \t]+(?:the[ \t]+)?(?P<acronym>[A-Z]{2,6}))\b"
        );
        let author_year_pin = re_static!(
            r"(?-u)\b(?P<year>(?:19|20)\d{2})(?:,[ \t]*|[ \t]+)at[ \t]+(?:pp?\.?[ \t]*)?\d{1,5}\b"
        );
        let mut leg_ends: Vec<_> = citations.iter().chain(&found).filter(|c| c.authority.is_legislation()).map(|c| {
            let title = c.style.as_ref().unwrap_or(&c.span);
            let leading = c.fields.pin_cite.as_ref().is_some_and(|pin| pin.end <= title.start);
            (c.full_span.end.max(c.span.end), leading)
        }).chain(standalone.iter().map(|(name, _)| (name.end, false))).collect();
        leg_ends.sort_unstable();
        let notes = notes.unwrap_or_default();
        let mut boundaries = Vec::with_capacity(2 + 2 * notes.len());
        boundaries.push(0);
        boundaries.extend(notes.iter().flat_map(|n| [n.start, n.end]));
        boundaries.push(text.len());
        boundaries.sort_unstable();
        boundaries.dedup();
        let is_stat_pin = |tail: &metadata::Tail| tail.pinpoints.first().is_some_and(|p| matches!(
            p.kind, PinpointKind::Section | PinpointKind::Subsection | PinpointKind::Article | PinpointKind::Rule));
        let defined_acronyms: std::collections::HashSet<&str> = defined.iter().map(|(n, ..)| n.as_str()).collect();
        let is_known_statute_acronym = |acr: &str| -> bool {
            defined_acronyms.contains(acr) || matches!(acr,
                "USC" | "CFR" | "UCC" | "IRC" | "ADA" | "FMLA" | "FLSA" | "ERISA" | "NLRA"
                    | "FRCP" | "FRE" | "FRAP" | "FRCrP" | "FOIA" | "APA" | "CERCLA" | "RCRA"
                    | "HIPAA" | "DMCA" | "CFAA" | "RICO" | "TCPA" | "FDCPA" | "FCRA" | "RESPA"
                    | "TILA" | "ADEA" | "RFRA" | "RLUIPA" | "PLRA" | "AEDPA" | "FTCA" | "FAA"
                    | "TCGA" | "RHC" | "ECHR" | "GDPR" | "TRIPS" | "UNCITRAL" | "ICCPR" | "ICESCR" | "CEDAW"
                    | "UNCLOS" | "UDHR" | "UNDRIP" | "TFEU" | "TEU" | "NAFTA" | "USMCA" | "GATT" | "GATS"
                    | "CPR" | "PACE" | "HRA" | "ERA" | "EA" | "IA" | "CA" | "LPA" | "SGA"
                    | "BIA" | "CCAA" | "ITA" | "CBCA" | "OBCA" | "PIPEDA" | "OHRC" | "CHRA"
                    | "IRPA" | "YCJA" | "CDSA" | "IAA" | "CEAA" | "NEB" | "CER"
                    | "ACL" | "TPA" | "FWA" | "RMA" | "NZBORA" | "FTA" | "PLA" | "PPSA"
                    | "IPC" | "CPC" | "CrPC" | "CRPC" | "BNSS" | "BNS" | "BSA" | "IEA" | "IBC"
                    | "ROC" | "RPC" | "NLC" | "SRA" | "WCA" | "LRA" | "PAJA" | "POPIA"
                    | "NEMA" | "BCEA" | "NCA" | "CPA" | "CAMA" | "LFN" | "ACJA" | "BOFIA" | "CAP" | "Cap")
        };
        let has_local_legal_context = |pos: usize, end: usize, taken: &CitationRanges| -> bool {
            if notes.iter().any(|n| n.start <= pos && end <= n.end) { return true; }
            let before = &text[line_start_of(text, pos)..pos];
            if has_open_paren(before) { return true; }
            let bt = before.trim_end_matches([' ', '\t']);
            if bt.ends_with([';', '('])
                || crate::text::ends_ascii_ci(bt, &["see ", "cf. ", "cf ", "citing ", "under ", "pursuant to ", "per ", "in ", "compare "])
            {
                return true;
            }
            let (prev, next) = (taken.previous_end(pos), taken.next_start(end, text.len()));
            (prev > 0 && pos.saturating_sub(prev) <= 160) || next.saturating_sub(end) <= 160
        };
        let mut latest_instrument = None;
        for pair in boundaries.windows(2) {
            let range = pair[0]..pair[1];
            let Some(slice) = text.get(range.clone()) else { continue };
            let cues: Vec<_> = metadata::PROVISION_CUE.find_iter(slice).filter(|hit| {
                !(hit.as_str().starts_with(['s', 'S']) && slice[..hit.start()]
                    .strip_suffix(['\'', '\u{2019}', '\u{2018}', '\u{201f}']).is_some_and(|b| b.ends_with(char::is_alphanumeric)))
                    && !taken.overlaps(&(range.start + hit.start()..range.start + hit.end()))
            }).collect();
            if tier != crate::Tier::Safest {
                let (mut abbr_prev, mut pre_of_stat_prev, mut reg_win_end) = (0usize, 0usize, 0usize);
                for hit in &cues {
                    let (trig_s, trig_e) = (hit.start(), hit.end());
                    if hit.as_str().starts_with(')') {
                        if trig_s < pre_of_stat_prev { continue; }
                        let w_start = crate::text::window_start(slice, trig_s, 28).max(pre_of_stat_prev);
                        let w_end = crate::text::window_end(slice, trig_e, 16);
                        if !has_adjacent_uppercase(&slice.as_bytes()[trig_e..w_end]) { continue; }
                        let Some(caps) = pre_of_statute_acr.captures(&slice[w_start..w_end]) else { continue };
                        let (Some(full), Some(pin), Some(acr)) = (caps.name("full"), caps.name("pin"), caps.name("acronym")) else { continue };
                        pre_of_stat_prev = w_start + full.end();
                        if is_non_statute_acronym(acr.as_str()) || (acr.as_str().len() == 2 && !is_known_statute_acronym(acr.as_str())) { continue; }
                        let (name_start, start, end) = (range.start + w_start + acr.start(), range.start + w_start + full.start(), range.start + w_start + full.end());
                        let numeric = range.start + w_start + pin.start()..range.start + w_start + pin.end();
                        if continues_title(acr.as_str(), &text[end..]) || metadata::pre_of_locator(text, taken.previous_end(numeric.start), name_start).is_some()
                            || !crate::text::whole_words(text, start, end) || taken.overlaps(&(start..end)) { continue; }
                        let mut c = blank_citation(text, Form::Reference, Authority::Statute, start..end, "abbreviated_statute_reference");
                        c.style = Some(span(text, name_start..end));
                        c.short_name = Some(acr.as_str().to_owned());
                        c.pinpoints = vec![Pinpoint { kind: PinpointKind::Section, first: text[numeric.clone()].to_owned(), span: span(text, numeric), last: None }];
                        push_ref(&mut taken, &mut found, c);
                        continue;
                    }
                    if trig_s >= abbr_prev {
                        let w_start = crate::text::window_start(slice, trig_s, 40).max(abbr_prev);
                        if has_adjacent_uppercase(&slice.as_bytes()[w_start..trig_s]) {
                            if let Some(caps) = abbr_statute_pin.captures(&slice[w_start..crate::text::window_end(slice, trig_e, 12)]) {
                                abbr_prev = w_start + caps.get(0).unwrap().end();
                                if let (Some(whole), Some(acr)) = (caps.name("name"), caps.name("acronym")) {
                                    let (start, end) = (range.start + w_start + whole.start(), range.start + w_start + whole.end());
                                    let prev_attach = text[..start].trim_end().ends_with(|c: char| c.is_ascii_digit() || c == ')') && {
                                        let at = cues.partition_point(|m| range.start + m.start() < start);
                                        at > 0 && metadata::pinpoint_group(text, range.start + cues[at - 1].start(), start, false).is_some_and(|(_, prior)| text[prior.end..start].trim().is_empty())
                                    };
                                    let line_start = line_start_of(text, start);
                                    let line_end = text[end..].find('\n').map_or(text.len(), |n| end + n);
                                    let unknown_short = (2..=3).contains(&acr.as_str().len()) && !whole.as_str().contains(' ')
                                        && !is_known_statute_acronym(acr.as_str()) && !has_local_legal_context(start, end, &taken);
                                    if !is_non_statute_acronym(acr.as_str()) && !prev_attach && !unknown_short
                                        && crate::text::whole_words(text, start, end) && !taken.overlaps(&(start..end))
                                        && !text[line_start..line_end].contains("....")
                                    {
                                        try_push_tail_reference(text, start..end, range.end, Authority::Statute, "abbreviated_statute_reference", false, is_stat_pin, &mut taken, &mut found);
                                    }
                                }
                            }
                        }
                    }
                    let w_end = trig_s;
                    if w_end > reg_win_end {
                        let before_raw = slice[crate::text::window_start(slice, w_end, 24).max(reg_win_end)..w_end].trim_end();
                        let raw_prev = before_raw.trim_end_matches(|c: char| !c.is_ascii_alphanumeric()).rsplit(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("");
                        const STOP_PREV: &[&str] = &[
                            "the", "of", "in", "to", "for", "with", "by", "from", "on", "at", "this", "that", "these",
                            "those", "such", "a", "an", "and", "or", "under", "pursuant", "section", "subsection",
                            "article", "rule", "clause", "paragraph", "part",
                        ];
                        let ok_prev = !raw_prev.is_empty()
                            && (before_raw.ends_with(')') || !raw_prev.as_bytes()[0].is_ascii_lowercase())
                            && !crate::text::matches_ascii_ci(raw_prev, STOP_PREV);
                        if ok_prev {
                            let w_start = crate::text::window_start(slice, w_end, 96).max(reg_win_end);
                            reg_win_end = w_end;
                            crate::reference_names::for_each_registry_title(&slice[w_start..w_end], |rel_s, rel_e| {
                                let start = range.start + w_start + rel_s;
                                let end = extend_jur_paren(text, start, range.start + w_start + rel_e);
                                if text[start..end].as_bytes().iter().any(|&b| matches!(b, b' ' | b'\t' | b'\n')) && !taken.overlaps(&(start..end)) {
                                    try_push_tail_reference(text, start..end, range.end, Authority::Statute, "short_form_reference", false, is_stat_pin, &mut taken, &mut found);
                                }
                            });
                        }
                    }
                }
                if bare {
                    for m_full in author_year_pin.find_iter(slice) {
                        let (year_start, year_end) = (m_full.start(), m_full.start() + 4);
                        let line_start = line_start_of(slice, year_start);
                        let before = slice[line_start..year_start].trim_end_matches([' ', '\t']);
                        let is_author_word = |w: &str| is_cap_word(w, 3, false);
                        let mut rev = before.split(|c: char| matches!(c, ' ' | '\t')).filter(|w| !w.is_empty()).rev();
                        let (w0, w1, w2) = (rev.next(), rev.next(), rev.next());
                        let chosen = match (w0, w1, w2) {
                            (Some("al." | "al"), Some("et"), Some(w)) if is_author_word(w) => w,
                            (Some(a), Some("and" | "&" | "et"), Some(b)) if is_author_word(a) && is_author_word(b) => b,
                            (Some(w), ..) if is_author_word(w) => w,
                            _ => continue,
                        };
                        let cite_start_rel = line_start + (chosen.as_ptr() as usize - before.as_ptr() as usize);
                        let first_end = slice[cite_start_rel..year_start].find(|c: char| c.is_whitespace()).map_or(year_start, |i| cite_start_rel + i);
                        const BAD_FIRST: &[&str] = &[
                            "spring", "summer", "fall", "autumn", "winter", "budget", "act", "order", "report",
                            "notice", "bill", "part", "section", "chapter", "rule", "canada", "alberta", "ontario",
                            "quebec", "manitoba", "saskatchewan", "since", "until", "after", "before", "between",
                            "around", "circa",
                        ];
                        let first = &slice[cite_start_rel..first_end];
                        let bad_first = crate::metadata::is_english_month(first, false)
                            || crate::text::matches_ascii_ci(first, BAD_FIRST);
                        let (start, end) = (range.start + cite_start_rel, range.start + year_end);
                        if !bad_first && !taken.overlaps(&(start..end)) && has_local_legal_context(start, end, &taken) {
                            try_push_tail_reference(text, start..end, range.end, Authority::Journal, "author_year_reference", false, |t| !t.pinpoints.is_empty(), &mut taken, &mut found);
                        }
                    }
                }
            }
            for cue in cues {
                if cue.as_str().starts_with(')') { continue; }
                let start = range.start + cue.start();
                let b = text.as_bytes();
                if matches!(b[start], b's' | b'S') && b.get(start + 1) == Some(&b'.') && start >= 2 && b[start - 1] == b'.' && b[start - 2].is_ascii_alphabetic() { continue; }
                if taken.overlaps(&(start..range.start + cue.end())) { continue; }
                let before = leg_ends.partition_point(|&(end, _)| end <= start);
                let previous = leg_ends[..before].last().copied();
                let allow_bare = tier != crate::Tier::Safest
                    && (previous.is_some_and(|(end, _)| start - end <= 2_500) || latest_instrument.is_some_and(|end| start.saturating_sub(end) <= 2_500));
                let leading = previous.and_then(|(end, leading)| leading.then_some(end));
                if let Some(citation) = provision_reference(text, start..range.end, &taken, allow_bare, latest_instrument.max(leading), &is_known_statute_acronym) {
                    if citation.style.is_some() && citation.authority.is_legislation() {
                        latest_instrument = Some(citation.full_span.end);
                    }
                    push_ref(&mut taken, &mut found, citation);
                }
            }
        }
    }
    for (name, authority) in standalone {
        if !taken.overlaps(&name) {
            push_ref(&mut taken, &mut found, name_reference(text, name.clone(), name, authority, "defined_instrument_reference", metadata::Tail::default()));
        }
    }
    found
}

/// A locator a note writes outside every citation ([`crate::short_forms::provision_mentions`]) as a reference: its
/// pinpoint the first section or article it writes, its short name the work it names (if any).
pub(crate) fn bare_locator_reference(text: &str, written: Hit, name: Option<String>) -> Citation {
    let mut citation = blank_citation(text, Form::Reference, Authority::Unknown, written.clone(), "bare_locator");
    let words = &text[written.clone()];
    if let Some(offset) = name.as_deref().and_then(|title| words.rfind(title)) {
        citation.style = Some(span(text, written.start + offset..written.start + offset + name.as_deref().unwrap().len()));
    }
    citation.pinpoints = if let Some((pins, _)) = metadata::pinpoint_group(text, written.start, written.end, false) {
        pins
    } else {
        let digits = words.find(|c: char| c.is_ascii_digit()).unwrap_or(0);
        let first_len = words[digits..].find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '(' | ')')))
            .unwrap_or(words.len() - digits);
        let first = words[digits..digits + first_len].trim_end_matches('.');
        let kind = if words.trim_start().starts_with(['A', 'a']) { PinpointKind::Article } else { PinpointKind::Section };
        vec![Pinpoint { kind, span: span(text, written.start + digits..written.start + digits + first.len()), first: first.to_owned(), last: None }]
    };
    citation.short_name = name;
    citation
}
