//! Discover non-core references to authorities earlier in the text: bare case-name
//! references, defined short-form mentions, pre-`of` locators, footnote-opening
//! `At <pinpoint>` ibids, and bare section/article locators.

use super::style::{signal, span};
use super::{apply_tail, blank_citation, generic_party, CitationRanges, Hit};
use crate::metadata::{self, TailRules};
use crate::model::{Authority, Citation, Form, Pinpoint, PinpointKind};
use crate::text::javascript_whitespace;
use regex::Regex;
use std::ops::Range;

/// Shared tail-parsing + overlap-guard + citation-push helper for reference matchers.
#[allow(clippy::too_many_arguments)]
fn try_push_tail_reference(
    text: &str,
    name: &str,
    written: Hit,
    max_end: usize,
    authority: Authority,
    reason: &str,
    with_signal: bool,
    pin_ok: impl FnOnce(&metadata::Tail) -> bool,
    taken: &mut CitationRanges,
    found: &mut Vec<Citation>,
) -> bool {
    let previous_end = if with_signal { taken.previous_end(written.start) } else { 0 };
    let line_end = text[written.end..].find('\n').map_or(text.len(), |n| written.end + n);
    let limit = taken.next_start(written.end, max_end).min(line_end);
    let tail = metadata::tail(text, written.end, limit, TailRules::default());
    if !pin_ok(&tail) || taken.overlaps(&(written.start..tail.end)) {
        return false;
    }
    let start = written.start;
    let mut citation = name_reference(text, name, written, authority, reason, tail);
    if with_signal {
        citation.signal = signal(text, previous_end, start);
    }
    taken.push(
        citation
            .signal
            .as_ref()
            .map_or(start, |sig| sig.start)..citation.full_span.end,
    );
    found.push(citation);
    true
}

/// A reference a name written outside every citation makes, styled and named by the name, with what its tail reads.
fn name_reference(
    text: &str,
    name: &str,
    written: Hit,
    authority: Authority,
    reason: &str,
    mut tail: metadata::Tail,
) -> Citation {
    let mut citation = blank_citation(text, Form::Reference, authority, written.clone(), reason);
    citation.style = Some(span(text, written.clone()));
    citation.short_name = Some(name.to_owned());
    citation.full_span = span(text, written.start..tail.end.max(written.end));
    apply_tail(&mut citation, &mut tail);
    citation
}

/// Case names later text can refer back to: an explicit short form, the
/// style, and each party that is not the Crown or a state.
fn reference_names(citation: &Citation) -> Vec<String> {
    let mut names = Vec::new();
    for name in crate::resolve::candidate_names(citation) {
        let valid = name.chars().count() >= 3
            && name.chars().next().is_some_and(char::is_uppercase)
            && !generic_party(&name);
        if !valid {
            continue;
        }
        // Match both dotted and undotted Crown/versus styles (`R. v. Smith` <-> `R v Smith`),
        // and party names stripped of trailing corporate suffixes (`Annapolis Group Inc.` -> `Annapolis Group`).
        if let Some(rest) = name.strip_prefix("R. v. ").or_else(|| name.strip_prefix("R v ")) {
            names.push(format!("R v {rest}"));
            names.push(format!("R. v. {rest}"));
        } else if let Some(rest) = name.strip_prefix("R. c. ").or_else(|| name.strip_prefix("R c ")) {
            names.push(format!("R c {rest}"));
            names.push(format!("R. c. {rest}"));
        }
        if citation.authority == Authority::Case {
            for suffix in [" Limited", " Ltd.", " Ltd", " Inc.", " Inc", " Corp.", " Corp", " LLP", " LLC", " PLC", " Co."] {
                if let Some(stripped) = name.strip_suffix(suffix) {
                    let stripped = stripped.trim_end_matches([',', ' ']);
                    if (stripped.split_whitespace().count() >= 2 || stripped.chars().count() >= 6)
                        && !generic_party(stripped)
                        && !has_disqualifying_case_word(stripped)
                    {
                        names.push(stripped.to_owned());
                    }
                    break;
                }
            }
            if let Some(rest) = name
                .strip_prefix("In re ")
                .or_else(|| name.strip_prefix("In Re "))
                .or_else(|| name.strip_prefix("Re "))
            {
                let rest = rest.trim();
                if rest.chars().count() >= 3
                    && rest.chars().next().is_some_and(char::is_uppercase)
                    && !generic_party(rest)
                    && !has_disqualifying_case_word(rest)
                {
                    names.push(rest.to_owned());
                }
            }
        }
        names.push(name);
    }
    names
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
    )
}

fn is_leading_case_signal(word: &str) -> bool {
    matches!(
        word.trim_end_matches([',', '.']).to_ascii_lowercase().as_str(),
        "see" | "also" | "compare" | "contrast" | "citing" | "quoting" | "following"
            | "applying" | "distinguishing" | "per" | "in" | "as" | "for" | "but"
            | "however" | "thus" | "here" | "there" | "indeed" | "accordingly"
            | "moreover" | "similarly" | "conversely" | "consider" | "under"
    )
}

fn has_disqualifying_case_word(name: &str) -> bool {
    name.split_whitespace().any(|raw| {
        let w = raw.trim_matches(|c: char| !c.is_alphabetic()).to_ascii_lowercase();
        matches!(
            w.as_str(),
            "justice" | "chief" | "judge" | "judges" | "justices" | "lord" | "lady"
                | "sir" | "madam" | "dr" | "prof" | "plaintiff" | "plaintiffs"
                | "defendant" | "defendants" | "appellant" | "appellants" | "respondent"
                | "respondents" | "applicant" | "applicants" | "claimant" | "claimants"
                | "intervener" | "interveners" | "crown" | "court" | "courts"
                | "tribunal" | "tribunals" | "board" | "panel" | "commission"
                | "committee" | "government" | "minister" | "parliament" | "majority"
                | "dissent" | "note" | "notes" | "footnote" | "footnotes" | "section"
                | "sections" | "article" | "articles" | "chapter" | "part" | "table"
                | "figure" | "appendix" | "schedule" | "page" | "pages" | "para"
                | "paras" | "paragraph" | "rule" | "order" | "report" | "act" | "code"
                | "statute" | "regulation" | "regulations" | "charter" | "constitution"
                | "convention" | "treaty" | "directive" | "ordinance" | "bylaw"
                | "protocol" | "agreement" | "contract" | "bill" | "notice" | "motion"
                | "affidavit" | "affidavits" | "aeic" | "brief" | "exhibit" | "record" | "transcript"
                | "evidence" | "trial" | "appeal" | "review" | "summary" | "discussion"
                | "submission" | "submissions" | "defence" | "defense" | "reply" | "statement"
                | "analysis" | "introduction" | "conclusion" | "background" | "facts"
                | "issue" | "issues" | "reasons" | "holding" | "decision" | "judgment"
                | "ibid" | "id" | "supra" | "infra" | "above" | "below" | "op"
        )
    })
}

fn trim_leading_case_signals(text: &str, start: usize, end: usize) -> Option<Hit> {
    let mut cur = start;
    while cur < end {
        let slice = &text[cur..end];
        let trimmed = slice.trim_start_matches(javascript_whitespace);
        cur = end - trimmed.len();
        let next_ws = text[cur..end]
            .find(javascript_whitespace)
            .map_or(end, |idx| cur + idx);
        let word = &text[cur..next_ws];
        if is_leading_case_signal(word) {
            cur = next_ws;
        } else {
            break;
        }
    }
    (cur < end).then_some(cur..end)
}

/// Where each of a set of names is written in a text, found in one pass.
struct Occurrences {
    names: std::collections::HashMap<String, Vec<usize>>,
}

impl Occurrences {
    fn new<'a>(text: &str, names: impl Iterator<Item = &'a str>) -> Self {
        let mut patterns: Vec<&'a str> = Vec::new();
        let mut seen = std::collections::HashSet::<&'a str>::new();
        for name in names {
            if seen.insert(name) {
                patterns.push(name);
            }
        }
        if patterns.is_empty() {
            return Self {
                names: std::collections::HashMap::new(),
            };
        }
        let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); patterns.len()];
        if patterns.len() <= 16 {
            for (i, pat) in patterns.iter().enumerate() {
                for (pos, _) in text.match_indices(*pat) {
                    buckets[i].push(pos);
                }
            }
        } else {
            let automaton = aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::ContiguousNFA))
                .build(&patterns)
                .expect("name automaton");
            for matched in automaton.find_overlapping_iter(text) {
                buckets[matched.pattern().as_usize()].push(matched.start());
            }
        }
        let mut found = std::collections::HashMap::with_capacity(patterns.len());
        for (name, starts) in patterns.into_iter().zip(buckets) {
            if !starts.is_empty() {
                found.insert(name.to_owned(), starts);
            }
        }
        Self { names: found }
    }

    /// The name's occurrences in `text[from..to]`, as `str::match_indices` reads them there: left to right,
    /// each search resuming where the last occurrence ends.
    fn within(&self, name: &str, from: usize, to: usize) -> Vec<Range<usize>> {
        let mut resume = from;
        let mut hits = Vec::new();
        let Some(starts) = self.names.get(name) else {
            return hits;
        };
        let first = starts.partition_point(|&start| start < from);
        for &start in &starts[first..] {
            if start + name.len() > to {
                break;
            }
            if start >= resume {
                resume = start + name.len();
                hits.push(start..resume);
            }
        }
        hits
    }
}

fn has_case_context_before(text: &str, floor: usize, start: usize) -> bool {
    let prefix = text[floor..start].trim_end_matches(|c: char| {
        javascript_whitespace(c) || matches!(c, '‘' | '’' | '\'' | '“' | '"')
    });
    let last_word = prefix
        .rsplit(|c: char| !c.is_alphabetic())
        .next()
        .unwrap_or("");
    matches!(
        last_word.to_ascii_lowercase().as_str(),
        "in" | "following" | "citing" | "applying" | "distinguishing" | "see" | "per"
    )
}

fn is_titled_legislation_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "an act" | "the act" | "this act" | "that act" | "any act" | "each act" | "such act"
            | "the code" | "this code" | "the rules" | "these rules"
            | "the regulations" | "these regulations" | "the ordinance" | "the law"
    ) {
        return false;
    }
    name.contains(' ')
        && [
            " Act",
            " Code",
            " Charter",
            " Constitution",
            " Regulation",
            " Regulations",
            " Rules",
            " Ordinance",
            " Convention",
            " Treaty",
            " Directive",
            " Statute",
            " Law",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

fn has_precedent_frame(text: &str, floor: usize, start: usize, end: usize) -> bool {
    if has_case_context_before(text, floor, start) {
        return true;
    }
    let line_start = text[..start].rfind('\n').map_or(0, |n| n + 1);
    let before = &text[line_start.max(floor)..start];
    let open = before.bytes().filter(|&b| b == b'(').count();
    let close = before.bytes().filter(|&b| b == b')').count();
    if open > close {
        return true;
    }
    let bt = before.trim_end_matches([' ', '\t', '‘', '’', '\'', '“', '"']);
    if bt.ends_with(';') || bt.ends_with('(') {
        return true;
    }
    let prev_word = bt.rsplit(|c: char| !c.is_alphabetic()).next().unwrap_or("").to_ascii_lowercase();
    if matches!(
        prev_word.as_str(),
        "of" | "under" | "like" | "unlike" | "contra" | "cf" | "compare" | "re" | "overruling" | "affirming"
    ) {
        return true;
    }
    let after = text[end..].trim_start_matches([' ', '\t', ',', '’', '\'', 's']);
    let next_word = after.split(|c: char| !c.is_alphabetic()).next().unwrap_or("").to_ascii_lowercase();
    matches!(
        next_word.as_str(),
        "decision" | "judgment" | "judgement" | "case" | "ruling" | "principle" | "test"
            | "doctrine" | "ratio" | "held" | "holds" | "established" | "confirmed"
            | "affirmed" | "overruled" | "distinguished" | "authority" | "at" | "supra"
    )
}

/// Bare case-name references (`Jordan at para 12`, `Roe at 240`) to a full
/// citation earlier in the text, and a name conjoined to the citation in
/// front of it (`...; see Oakes, supra note 4 and Jordan.`).
pub(super) fn case_name_references(
    text: &str,
    citations: &[Citation],
    early_references: bool,
    units: Option<&[crate::UnitRange]>,
    tier: crate::SplitTier,
) -> Vec<Citation> {
    let allow_safe = tier != crate::SplitTier::Safest;
    let allow_moderate = matches!(tier, crate::SplitTier::Moderate | crate::SplitTier::Aggressive);
    let allow_aggressive = tier == crate::SplitTier::Aggressive;
    let mut names = Vec::new();
    for citation in citations.iter().filter(|citation| citation.form == Form::Full) {
        for name in reference_names(citation) {
            names.push((name, citation.span.end, citation.full_span.start, citation.authority));
        }
    }
    names.sort_by_key(|(name, ..)| std::cmp::Reverse(name.len()));
    names.dedup_by(|left, right| left.0 == right.0);
    let mut taken = CitationRanges::new(citations.iter().map(|citation| {
        citation
            .signal
            .as_ref()
            .map_or(citation.full_span.start, |signal| signal.start)
            ..citation.full_span.end
    }));
    let occurrences = Occurrences::new(text, names.iter().map(|(name, ..)| name.as_str()));
    // Words appearing in the document's caption unit(s) (or first ~1,200 chars when `units` is absent)
    // are likely litigants in *this* case rather than cited precedents; require a legal cue for them.
    let caption_lower_cell = std::cell::OnceCell::new();
    let get_caption_lower = || -> &str {
        caption_lower_cell.get_or_init(|| {
            if let Some(units) = units.filter(|u| u.iter().any(|r| r.kind == crate::UnitKind::Caption)) {
                units
                    .iter()
                    .filter(|r| r.kind == crate::UnitKind::Caption)
                    .filter_map(|r| text.get(r.start..r.end))
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_ascii_lowercase()
            } else {
                let caption_end = text
                    .char_indices()
                    .nth(1200)
                    .map_or(text.len(), |(idx, _)| idx);
                text[..caption_end].to_ascii_lowercase()
            }
        })
    };
    let in_unit = |pos: usize, kind: crate::UnitKind| {
        units.is_some_and(|u| u.iter().any(|r| r.kind == kind && r.start <= pos && pos < r.end))
    };
    // Document-level litigant/person surname tracking: names introduced with an honorific
    // ("Mr. Smith", "Justice Brennan") or litigant appositive ("Smith, the appellant") are
    // case participants/judges rather than bare precedent mentions when standing alone.
    let litigant_names_cell = std::cell::OnceCell::new();
    let get_litigant_names = || -> &std::collections::HashSet<String> {
        litigant_names_cell.get_or_init(|| {
            static PERSON_TITLE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
                Regex::new(
                    r"(?-u)\b(?:Mr\.|Mrs\.|Ms\.|Miss|Dr\.|Prof\.|Judge|Justice|Lord|Lady|Sir|Dame)[ \t]+(?P<name>[A-Z][a-z]{3,})\b"
                ).expect("person title regex")
            });
            static LITIGANT_APPOS: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
                Regex::new(
                    r"(?-u)\b(?P<name>[A-Z][a-z]{3,}),[ \t]+the[ \t]+(?:plaintiff|defendant|appellant|respondent|applicant|petitioner|claimant|accused)\b"
                ).expect("litigant appositive regex")
            });
            let mut set = std::collections::HashSet::new();
            for m in PERSON_TITLE.find_iter(text) {
                if let Some(c) = PERSON_TITLE.captures(&text[m.start()..m.end()]) {
                    if let Some(n) = c.name("name") {
                        set.insert(n.as_str().to_ascii_lowercase());
                    }
                }
            }
            for m in LITIGANT_APPOS.find_iter(text) {
                if let Some(c) = LITIGANT_APPOS.captures(&text[m.start()..m.end()]) {
                    if let Some(n) = c.name("name") {
                        set.insert(n.as_str().to_ascii_lowercase());
                    }
                }
            }
            set
        })
    };
    let mut found: Vec<Citation> = Vec::new();
    for (name, after, before, authority) in names {
        // A brief may refer to a case by its name and a pinpoint before it first cites it in full
        // ("Oakes at 138" … "R v Oakes, [1986] 1 SCR 103"), and in footnote-style judgments the
        // body precedes the footnotes that hold the full citations.
        let is_full_case_style =
            authority == Authority::Case && (name.contains(" v ") || name.contains(" v. "));
        let is_titled_statute = authority.is_legislation() && is_titled_legislation_name(&name);
        let is_distinctive_party = authority == Authority::Case && name.chars().count() >= 5;
        let in_caption = allow_aggressive
            && is_distinctive_party
            && get_caption_lower().contains(&name.to_ascii_lowercase());
        let is_doc_litigant = allow_aggressive
            && is_distinctive_party
            && !is_full_case_style
            && !name.contains(' ')
            && get_litigant_names().contains(&name.to_ascii_lowercase());
        let early = if early_references || is_full_case_style || is_titled_statute || is_distinctive_party {
            occurrences.within(&name, 0, before)
        } else {
            Vec::new()
        };
        let late = occurrences.within(&name, after, text.len());
        let mut matches = Vec::with_capacity(early.len() + late.len());
        matches.extend_from_slice(&early);
        matches.extend(late);
        if !early.is_empty() && before > after {
            matches.sort_by_key(|range| (range.start, range.end));
            matches.dedup();
        }
        for matched in matches {
            let (start, end) = (matched.start, matched.end);
            if !crate::text::whole_words(text, start, end) || taken.overlaps(&matched) {
                continue;
            }
            let previous_end = taken.previous_end(start);
            let line_end = text[end..].find('\n').map_or(text.len(), |n| end + n);
            let limit = taken.next_start(end, text.len()).min(line_end);
            let mut tail = metadata::tail(text, end, limit, TailRules::default());
            if is_titled_statute && tail.pinpoints.is_empty() {
                if let Some(after) = text.get(end..limit) {
                    let trimmed = after.trim_start_matches([' ', '\t']);
                    let after_dash = trimmed
                        .strip_prefix('-')
                        .or_else(|| trimmed.strip_prefix('\u{2013}'))
                        .or_else(|| trimmed.strip_prefix('\u{2014}'));
                    if let Some(rest) = after_dash {
                        let pin_start = end + (after.len() - rest.len()) + (rest.len() - rest.trim_start_matches([' ', '\t']).len());
                        if let Some((pins, pin_span)) = metadata::pinpoint_group(text, pin_start, limit, false) {
                            if !pins.is_empty() {
                                tail.pinpoints = pins;
                                tail.end = pin_span.end;
                            }
                        }
                    }
                }
            }
            let mut written = matched.clone();
            if (is_titled_statute || authority == Authority::Case) && tail.pinpoints.is_empty() {
                let line_start = text[..start].rfind('\n').map_or(0, |n| n + 1);
                let prev_end = previous_end.max(line_start);
                if let Some(before) = text.get(prev_end..start) {
                    let bt = before.trim_end_matches([' ', '\t']);
                    if bt.ends_with(" of")
                        || bt.ends_with(" the")
                        || bt.ends_with(" under")
                        || bt.ends_with(" to")
                        || bt.ends_with(" in")
                    {
                        if let Some(captures) = PRE_OF_LOCATOR.captures(before) {
                            if let (Some(full), Some(pin)) = (captures.name("full"), captures.name("pin")) {
                                let loc_start = prev_end + full.start();
                                if !taken.overlaps(&(loc_start..end)) {
                                    let pin_start = prev_end + pin.start();
                                    let pin_end = prev_end + pin.end();
                                    tail.pinpoints = metadata::pinpoint_group(text, pin_start, pin_end, false)
                                        .map(|(pins, _)| pins)
                                        .unwrap_or_default();
                                    written = loc_start..end;
                                }
                            }
                        }
                    }
                }
            }
            let conjoined = previous_end > 0 && {
                let gap = text[previous_end..start].trim_matches(javascript_whitespace);
                let gap = gap.strip_prefix(',').unwrap_or(gap).trim_start();
                matches!(gap, "and" | "&" | "et")
                    && text[end..limit]
                        .trim_start_matches(javascript_whitespace)
                        .chars()
                        .next()
                        .is_none_or(|character| ".;".contains(character))
            };
            let is_titled_statute_hit = allow_safe && is_titled_statute && {
                let line_start = text[..start].rfind('\n').map_or(0, |n| n + 1);
                let line = &text[line_start..line_end];
                let after = &text[end..line_end];
                let toc_line = line.contains("....");
                let extended_title = after
                    .strip_prefix(" of ")
                    .is_some_and(|rest| rest.chars().next().is_some_and(char::is_uppercase))
                    || after
                        .strip_prefix(':')
                        .is_some_and(|rest| rest.trim_start().chars().next().is_some_and(char::is_uppercase))
                    || after.trim_start_matches([' ', '\t']).split_whitespace().next().is_some_and(|w| {
                        matches!(
                            w.trim_end_matches(|c: char| !c.is_alphabetic()),
                            "Regulation" | "Regulations" | "Rules" | "Rule" | "Order" | "Bill"
                                | "Review" | "Advisory" | "Committee" | "Commission" | "Inquiry"
                                | "Panel" | "Board" | "Taskforce" | "Commentary"
                        )
                    });
                !toc_line && !extended_title
            };
            let person_or_litigant = allow_safe
                && is_distinctive_party
                && !is_full_case_style
                && tail.pinpoints.is_empty()
                && {
                    let prev_word = text[..start]
                        .trim_end_matches([' ', '\t'])
                        .rsplit(|c: char| !c.is_ascii_alphabetic() && c != '.')
                        .next()
                        .unwrap_or("");
                    let has_honorific = matches!(
                        prev_word.trim_end_matches('.'),
                        "Mr" | "Mrs" | "Ms" | "Miss" | "Dr" | "Prof" | "Professor"
                            | "Judge" | "Justice" | "Lord" | "Lady" | "Sir" | "Dame"
                            | "Hon" | "Senator" | "President" | "Officer" | "Detective"
                            | "Sergeant" | "Constable" | "Inspector" | "Minister"
                            | "Commissioner" | "Director" | "Attorney" | "Counsel"
                    );
                    let after_trim = text[end..line_end].trim_start_matches([' ', '\t']);
                    let after_lower = after_trim
                        .get(..after_trim.len().min(32))
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let narrative_verb = [
                        "testified ", "signed ", "lived ", "worked ", "paid ", "told ",
                        "asked ", "went ", "drove ", "arrived ", "died ", "married ",
                        "bought ", "sold ", "hired ", "fired ", "owned ", "received ",
                        "sent ", "wrote ", "called ", "met ", "visited ", "left ",
                        ", the plaintiff", ", the defendant", ", the appellant",
                        ", the respondent", ", the applicant", ", the petitioner",
                        ", the claimant", ", the accused",
                    ]
                    .iter()
                    .any(|cue| after_lower.starts_with(cue));
                    has_honorific || narrative_verb
                };
            let context_party = allow_moderate
                && is_distinctive_party
                && !person_or_litigant
                && tail.pinpoints.is_empty()
                && has_case_context_before(text, previous_end, start);
            let bare_known = is_full_case_style
                || (allow_moderate && (is_titled_statute_hit || context_party))
                || (allow_aggressive
                    && is_distinctive_party
                    && !in_caption
                    && !is_doc_litigant
                    && !person_or_litigant
                    && has_precedent_frame(text, previous_end, start, end));
            if tail.pinpoints.is_empty()
                && !bare_known
                && (!conjoined || early.contains(&matched))
            {
                continue;
            }
            let reason = if !tail.pinpoints.is_empty() || conjoined {
                "case_name_reference"
            } else if is_titled_statute {
                "statute_short_name"
            } else if is_full_case_style {
                "bare_case_style"
            } else if context_party {
                "context_case_party"
            } else {
                "bare_case_party"
            };
            let mut citation = name_reference(text, &name, written.clone(), authority, reason, tail);
            citation.signal = signal(text, previous_end, written.start);
            taken.push(
                citation
                    .signal
                    .as_ref()
                    .map_or(written.start, |signal| signal.start)..citation.full_span.end,
            );
            found.push(citation);
        }
    }
    // Standalone bare short-form case references with an explicit paragraph/pinpoint
    // (`R v Smith, para. 44`, `Oldman River at paras 64–65`) when no earlier core was indexed.
    {
        static R_V_PINPOINT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"(?-u:\b)(?P<case>(?:R\.?[ \t]+v\.?|R\.?[ \t]+c\.?|Attorney[ \t]+General(?:[ \t]+\([^()\n]{2,40}\))?[ \t]+v\.?)[ \t]+[A-Z][A-Za-z'’-]+(?:[ \t]+(?:of|the|and|de|du|des|la|le|[A-Z][A-Za-z'’-]+)){0,3})(?:[, \t]+(?:at[ \t]+)?(?:[Pp]aras?\.?|[Pp]aragraphs?|¶¶?|\[\d+\]|at[ \t]+\d))"
            )
            .expect("R v pinpoint regex")
        });
        static R_PAREN_V: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"(?-u)\b(?P<case>R\.?[ \t]*\([A-Z][A-Za-z0-9'&., -]{1,60}\)[ \t]+v\.?[ \t]+[A-Z][A-Za-z0-9'&-]+(?:[ \t]+(?:of|the|for|and|&|in|on|to|at|de|du|des|la|le|[A-Z][A-Za-z0-9'&-]+)){0,8})"
            )
            .expect("R (Applicant) v Respondent regex")
        });
        static DASH_LEG_WORDS: std::sync::LazyLock<aho_corasick::AhoCorasick> =
            std::sync::LazyLock::new(|| {
                aho_corasick::AhoCorasick::builder()
                    .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                    .match_kind(aho_corasick::MatchKind::LeftmostLongest)
                    .build([
                        "Regulations", "Regulation", "Act", "Code", "Rules", "Ordinance",
                        "Charter", "Constitution", "Treaty", "Convention", "Directive",
                    ])
                    .expect("dash leg words dfa")
            });
        static DASH_LEG_ANCHOR: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"^(?P<kind>Act|Code|Regulation|Regulations|Rules|Ordinance|Charter|Constitution|Treaty|Convention|Directive)[ \t]*[-–—](?P<pin>[ \t]*(?:[Cc]lauses?|[Ss]ections?|[Ss]ubsections?|[Aa]rticles?|[Rr]ules?|[Rr]egulations?|[Ss]chedules?|[Pp]arts?|[Ss]s?\.?|[Aa]rts?\.?|[Rr]r?\.?|[Cc]ls?\.?)[ \t]*[0-9][0-9A-Za-z.:()-]*(?:[ \t]*(?:,|and|&|to|–|-)[ \t]*[0-9][0-9A-Za-z.:()-]*)*)"
            )
            .expect("dash legislation anchor regex")
        });
        static AT_SPACE_DFA: std::sync::LazyLock<aho_corasick::AhoCorasick> =
            std::sync::LazyLock::new(|| {
                aho_corasick::AhoCorasick::builder()
                    .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                    .build(["at ", "at\t"])
                    .expect("at space dfa")
            });
        static CASE_AT_PARA_ANCHOR: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"^at[ \t]+(?:[Pp]aras?\.?|[Pp]aragraphs?|¶¶?|\[\d+\])"
            )
            .expect("case at para anchor regex")
        });
        let is_non_body = |pos: usize| {
            in_unit(pos, crate::UnitKind::Toc)
                || in_unit(pos, crate::UnitKind::Index)
                || in_unit(pos, crate::UnitKind::Heading)
        };
        if text.contains(" v ") || text.contains(" v.") || text.contains(" c ") || text.contains(" c.") {
            for m_full in R_V_PINPOINT.find_iter(text) {
                let Some(captures) = R_V_PINPOINT.captures(&text[m_full.start()..m_full.end()]) else { continue };
                let Some(m) = captures.name("case") else { continue };
                let written = (m_full.start() + m.start())..(m_full.start() + m.end());
                if taken.overlaps(&written) || is_non_body(written.start) {
                    continue;
                }
                let name = text[written.clone()].to_owned();
                try_push_tail_reference(
                    text,
                    &name,
                    written,
                    text.len(),
                    Authority::Case,
                    "bare_case_pinpoint_reference",
                    true,
                    |tail| !tail.pinpoints.is_empty(),
                    &mut taken,
                    &mut found,
                );
            }
        }
        if text.contains("R (") || text.contains("R. (") || text.contains("R(") {
            for m in R_PAREN_V.find_iter(text) {
                let written = m.start()..m.end();
                if taken.overlaps(&written) || is_non_body(written.start) {
                    continue;
                }
                let name = text[written.clone()].to_owned();
                let limit = taken.next_start(written.end, text.len());
                let tail = metadata::tail(text, written.end, limit, TailRules::default());
                let citation = name_reference(text, &name, written.clone(), Authority::Case, "bare_jr_case_style", tail);
                taken.push(citation.full_span.start..citation.full_span.end);
                found.push(citation);
            }
        }
        // Walk backwards from a legislation keyword (`Act - s. 5`) up to 6 title words in O(1).
        let text_bytes = text.as_bytes();
        for trig in DASH_LEG_WORDS.find_iter(text) {
            let s = trig.start();
            let e = trig.end();
            if s > 0 && (text_bytes[s - 1].is_ascii_alphanumeric() || text_bytes[s - 1] == b'_') {
                continue;
            }
            if e < text_bytes.len() && (text_bytes[e].is_ascii_alphanumeric() || text_bytes[e] == b'_') {
                continue;
            }
            let after_ws = text[e..].trim_start_matches([' ', '\t']);
            if !after_ws.starts_with(['-', '\u{2013}', '\u{2014}']) {
                continue;
            }
            let mut win_end = (e + 96).min(text.len());
            while win_end < text.len() && !text.is_char_boundary(win_end) {
                win_end += 1;
            }
            if let Some(nl) = text[s..win_end].find('\n') {
                win_end = s + nl;
            }
            let Some(captures) = DASH_LEG_ANCHOR.captures(&text[s..win_end]) else { continue };
            let Some(kind_m) = captures.name("kind") else { continue };
            let Some(pin_m) = captures.name("pin") else { continue };
            let kind_start = s + kind_m.start();
            let kind_end = s + kind_m.end();
            let pin_trimmed = pin_m.as_str().trim_start_matches([' ', '\t']);
            let pin_start = s + pin_m.start() + (pin_m.as_str().len() - pin_trimmed.len());
            let pin_end = pin_start + pin_trimmed.trim_end_matches(['.', ',', ';', ':']).len();
            let line_start = text[..kind_start].rfind('\n').map_or(0, |n| n + 1);
            let before = text[line_start..kind_start].trim_end_matches([' ', '\t']);
            let mut title_start = kind_start;
            let mut pos = before.len();
            let mut words_taken = 0usize;
            while pos > 0 && words_taken < 6 {
                let ws_end = pos;
                while pos > 0 && !matches!(before.as_bytes()[pos - 1], b' ' | b'\t') {
                    pos -= 1;
                }
                let w = &before[pos..ws_end];
                let is_conn = matches!(w, "of" | "the" | "for" | "and" | "&" | "in" | "on" | "to");
                let is_cap = w.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                    && w.chars().all(|c| c.is_ascii_alphabetic() || matches!(c, '\'' | '\u{2019}' | '&' | '-'));
                if is_cap {
                    title_start = line_start + pos;
                    words_taken += 1;
                } else if is_conn && words_taken > 0 {
                    words_taken += 1;
                } else {
                    break;
                }
                while pos > 0 && matches!(before.as_bytes()[pos - 1], b' ' | b'\t') {
                    pos -= 1;
                }
            }
            if title_start == kind_start {
                continue;
            }
            let full = title_start..pin_end;
            if taken.overlaps(&full) || is_non_body(full.start) {
                continue;
            }
            let title_str = &text[title_start..kind_end];
            let auth = if title_str.ends_with("Regulation") || title_str.ends_with("Regulations") {
                Authority::Regulation
            } else if title_str.ends_with("Rules") {
                Authority::CourtRule
            } else if title_str.ends_with("Constitution") || title_str.ends_with("Charter") {
                Authority::Constitution
            } else if title_str.ends_with("Treaty") || title_str.ends_with("Convention") {
                Authority::Treaty
            } else {
                Authority::Statute
            };
            let mut tail = metadata::tail(text, pin_end, taken.next_start(pin_end, text.len()), TailRules::default());
            if let Some((pins, _)) = metadata::pinpoint_group(text, pin_start, pin_end, false) {
                tail.pinpoints = pins;
            }
            let citation = name_reference(text, title_str, full.clone(), auth, "dash_legislation_pinpoint", tail);
            taken.push(citation.full_span.start..citation.full_span.end);
            found.push(citation);
        }
        // Walk backwards from `at para` / `at [12]` up to 5 case-name words in O(1).
        for m in AT_SPACE_DFA.find_iter(text) {
            let at_start = m.start();
            if at_start > 0
                && (text_bytes[at_start - 1].is_ascii_alphanumeric() || text_bytes[at_start - 1] == b'_')
            {
                continue;
            }
            let after_at = text[m.end()..].trim_start_matches([' ', '\t']);
            let Some(&fb) = after_at.as_bytes().first() else { continue };
            if !matches!(fb, b'p' | b'P' | b'[' | 0xC2) {
                continue;
            }
            let mut cap = (at_start + 32).min(text.len());
            while cap < text.len() && !text.is_char_boundary(cap) {
                cap += 1;
            }
            if !CASE_AT_PARA_ANCHOR.is_match(&text[at_start..cap]) {
                continue;
            }
            let line_start = text[..at_start].rfind('\n').map_or(0, |n| n + 1);
            let before = text[line_start..at_start].trim_end_matches([' ', '\t']);
            let end = line_start + before.len();
            let mut start = end;
            let mut pos = before.len();
            let mut words_taken = 0usize;
            while pos > 0 && words_taken < 5 {
                let ws_end = pos;
                while pos > 0 && !matches!(before.as_bytes()[pos - 1], b' ' | b'\t') {
                    pos -= 1;
                }
                let w = &before[pos..ws_end];
                let is_conn = matches!(w, "v" | "v." | "c" | "c." | "of" | "the" | "and" | "for" | "on" | "de" | "du" | "des" | "la" | "le");
                let is_cap = w.len() >= 3
                    && w.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                    && w.chars().all(|c| c.is_ascii_alphabetic() || matches!(c, '\'' | '\u{2019}' | '-'));
                if is_cap {
                    start = line_start + pos;
                    words_taken += 1;
                } else if is_conn && words_taken > 0 {
                    words_taken += 1;
                } else {
                    break;
                }
                while pos > 0 && matches!(before.as_bytes()[pos - 1], b' ' | b'\t') {
                    pos -= 1;
                }
            }
            if start >= end {
                continue;
            }
            let Some(written) = trim_leading_case_signals(text, start, end) else {
                continue;
            };
            let candidate = &text[written.clone()];
            let words: Vec<&str> = candidate.split_whitespace().collect();
            let has_versus_or_re = words.iter().any(|w| matches!(*w, "v" | "v." | "c" | "c." | "Re"));
            let multiword_mixed = words.len() >= 2
                && words.iter().any(|w| w.chars().any(char::is_lowercase));
            if candidate.chars().count() < 3
                || !candidate.chars().next().is_some_and(char::is_uppercase)
                || !(has_versus_or_re || multiword_mixed)
                || generic_party(candidate)
                || has_disqualifying_case_word(candidate)
                || !crate::text::whole_words(text, written.start, written.end)
                || taken.overlaps(&written)
                || is_non_body(written.start)
            {
                continue;
            }
            try_push_tail_reference(
                text,
                candidate,
                written,
                text.len(),
                Authority::Case,
                "bare_case_pinpoint_reference",
                true,
                |tail| !tail.pinpoints.is_empty(),
                &mut taken,
                &mut found,
            );
        }
    }
    // Bare "s 75 of the Act" / "Article 30 of the Treaty" / "s 14 of the amended Act" references
    // when the document cites at least one full enactment.
    if citations.iter().any(|c| c.form == Form::Full && c.authority.is_legislation()) {
        static BARE_ACT_TAIL: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"(?-u)[ \t\r\n]+(?:of|to|under)[ \t\r\n]+the[ \t\r\n]+(?:(?:amended|principal|relevant|governing|applicable)[ \t\r\n]+)?(?:Act|Statute|Ordinance|Code|Regulations?|Rules|Treaty|Convention|Charter|Constitution)\b"
            )
            .expect("bare act tail anchor")
        });
        static BARE_ACT_PROV: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            legal_grammar::compile_rust_table_entry("ref.provision.bare-act").unwrap()
        });
        let mut bare_act_prev_end = 0usize;
        for tail_m in BARE_ACT_TAIL.find_iter(text) {
            if tail_m.start() < bare_act_prev_end {
                continue;
            }
            let win_start = crate::text::window_start(text, tail_m.start(), 140).max(bare_act_prev_end);
            let win = &text[win_start..tail_m.end()];
            let Some(whole) = BARE_ACT_PROV.find(win) else { continue };
            let range = (win_start + whole.start())..(win_start + whole.end());
            bare_act_prev_end = range.end;
            if taken.overlaps(&range) {
                continue;
            }
            let mut citation = blank_citation(
                text,
                Form::Reference,
                Authority::Statute,
                range.clone(),
                "bare_act_reference",
            );
            if let Some(pin) = BARE_ACT_PROV
                .captures(&text[range.clone()])
                .and_then(|c| c.name("pin"))
            {
                if let Some((pins, _)) = metadata::pinpoint_group(
                    text,
                    range.start + pin.start(),
                    range.start + pin.end(),
                    false,
                ) {
                    citation.pinpoints = pins;
                }
            }
            taken.push(range);
            found.push(citation);
        }
        // Bare standalone provisions ("section 12(1)", "s 75", "Article 177", "art 40", "Ord 1, r 8", "Rule 5.1"):
        // - `safest` / `safe`: off
        // - `moderate`: scoped to the same or immediately preceding paragraph of a legislation citation
        // - `aggressive`: anywhere in a document citing legislation
        if !allow_moderate {
            return found;
        }
        let leg_ends: Vec<usize> = citations
            .iter()
            .chain(found.iter())
            .filter(|c| c.authority.is_legislation())
            .map(|c| c.full_span.end)
            .collect();
        let near_legislation = |pos: usize| {
            leg_ends.iter().any(|&end| {
                end <= pos
                    && pos - end <= 1500
                    && text
                        .get(end..pos)
                        .is_some_and(|gap| gap.matches("\n\n").count() <= 1)
            })
        };
        static BARE_STANDALONE_PROV: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            legal_grammar::compile_rust_table_entry("ref.provision.standalone").unwrap()
        });
        static INTERNAL_PROV_AFTER: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            legal_grammar::compile_rust_table_entry("ref.provision.internal-after").unwrap()
        });
        for m in BARE_STANDALONE_PROV.find_iter(text) {
            let range = m.start()..m.end();
            // Uppercase bare `S 823` (capital S without period) is almost always a bill/code/exhibit, not `s 823`.
            if text[range.clone()].starts_with("S ") || text[range.clone()].starts_with("S\t") {
                continue;
            }
            if taken.overlaps(&range)
                || (!allow_aggressive && !near_legislation(range.start))
                || in_unit(range.start, crate::UnitKind::Toc)
                || in_unit(range.start, crate::UnitKind::Index)
                || in_unit(range.start, crate::UnitKind::Heading)
            {
                continue;
            }
            // Skip heading-like "Section 3" / "Article 2" at the start of a line, TOC dot-leader lines, and FORM index lines.
            let line_start = text[..range.start].rfind('\n').map_or(0, |n| n + 1);
            let line_end = text[range.end..].find('\n').map_or(text.len(), |n| range.end + n);
            let line = &text[line_start..line_end];
            if line.contains("....") || line.contains("FORM ") {
                continue;
            }
            let at_line_start = text[line_start..range.start].trim().is_empty();
            let after = &text[range.end..];
            if INTERNAL_PROV_AFTER.is_match(after)
                || after.trim_start_matches([' ', '\t', '\r', '\n']).starts_with("of ")
            {
                continue;
            }
            if at_line_start {
                let after_line = &text[range.end..line_end];
                let trimmed = after_line.trim_start_matches([' ', '\t', '.', ':', '-', '–', '—']);
                if trimmed.is_empty()
                    || after_line.starts_with(':')
                    || after_line.starts_with("  ")
                    || after_line.starts_with('\t')
                {
                    continue;
                }
            }
            let mut citation = blank_citation(
                text,
                Form::Reference,
                Authority::Statute,
                range.clone(),
                "bare_provision_reference",
            );
            if let Some((pins, _)) = metadata::pinpoint_group(text, range.start, range.end, false) {
                citation.pinpoints = pins;
            }
            taken.push(range);
            found.push(citation);
        }
    }
    found
}

/// References to a work by the short form a note part defines for it ("… Report (2019) [IBP]" … "IBP, at 21"):
/// the short form written after the part, word for word and outside every citation, with a pinpoint, or, with
/// `bare`, alone ("the Charter"). `defined` holds each short form and where its definition ends.
/// O(1) suffix guard for `PRE_OF_LOCATOR` (avoids running the full regex when `before`
/// does not end with a preposition/article connector like `"of "`, `"of the "`, `"under "`, `"de l'"`).
#[inline]
fn ends_with_pre_of_connector(before: &str) -> bool {
    if before.ends_with("l'") || before.ends_with("l\u{2019}") {
        return true;
    }
    let trimmed = before.trim_end();
    if trimmed.len() == before.len() {
        return false;
    }
    let bytes = trimmed.as_bytes();
    let check = |w: &[u8]| {
        bytes.len() >= w.len()
            && &bytes[bytes.len() - w.len()..] == w
            && (bytes.len() == w.len() || !bytes[bytes.len() - w.len() - 1].is_ascii_alphanumeric())
    };
    check(b"of")
        || check(b"the")
        || check(b"to")
        || check(b"under")
        || check(b"du")
        || check(b"des")
        || check(b"de")
        || check(b"la")
        || check(b"le")
}

static PRE_OF_LOCATOR: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
    Regex::new(
        r"(?:^|[^A-Za-z0-9])(?P<full>(?P<pin>(?:[Ii]tems?\s*\d[0-9A-Za-z]*\s+of\s+)?(?:(?:[Oo]rders?|[Oo]\.?)\s*\d[0-9A-Za-z]*\s*,?\s*)?(?:[Pp]reamble\s+(?:and|&)\s+)?(?:[Ss]ubsections?|[Ss]ubs?\.?|[Ss]ections?|[Ss]ecs?\.?|[Ss]s?\.?|[Aa]rticles?|[Aa]rts?\.?|[Pp]aragraphs?|[Pp]aras?\.?|[Rr]egulations?|[Rr]egs?\.?|[Rr]ules?|[Rr]r?\.?|[Cc]lauses?|[Cc]ls?\.?|[Ss]ch(?:edules?)?\.?|[Pp]arts?|[Pp]ts?\.?|[Cc]hapters?|[Cc]hs?\.?|¶¶?|§§?)\s*\d[0-9A-Za-z.:-]*(?:\([0-9A-Za-z.]+\))*(?:\s*(?:,|and|&|to|–|-)\s*(?:(?:[Ss]s?\.?|[Rr]r?\.?|[Aa]rts?\.?|[Pp]aras?\.?)\s*)?(?:\([0-9A-Za-z.]+\)|\d[0-9A-Za-z.:-]*(?:\([0-9A-Za-z.]+\))*))*|[Pp]reamble)\s+(?:of|to|under|du|des|de\s+la|de\s+l['’]|de)\s+(?:the\s+|la\s+|le\s+|l['’])?)$"
    ).expect("pre-of locator regex")
});

/// Check whether `text[floor..start]` ends with a pre-`of` statutory locator on the same line
/// (e.g. `s 103(1) of the `, `Regulation 80 of the `, `cl 145(2) of the `).
pub(super) fn pre_of_locator(text: &str, floor: usize, start: usize) -> Option<(usize, Vec<Pinpoint>)> {
    let line_start = text[..start].rfind('\n').map_or(0, |n| n + 1);
    let prev_end = floor.max(line_start);
    let before = text.get(prev_end..start)?;
    if !ends_with_pre_of_connector(before) {
        return None;
    }
    let captures = PRE_OF_LOCATOR.captures(before)?;
    let full = captures.name("full")?;
    let pin = captures.name("pin")?;
    let loc_start = prev_end + full.start();
    let pin_start = prev_end + pin.start();
    let pin_end = prev_end + pin.end();
    let pins = metadata::pinpoint_group(text, pin_start, pin_end, false)
        .map(|(pins, _)| pins)
        .unwrap_or_default();
    Some((loc_start, pins))
}

fn parse_parenthesized_pinpoints(
    text: &str,
    part: &crate::model::Parenthetical,
) -> Option<(Vec<Pinpoint>, usize)> {
    let content = part.content.trim_start();
    let lower = content.to_ascii_lowercase();
    if !["at ", "p ", "pp ", "p.", "pp.", "para", "s ", "ss ", "sec", "art", "§", "¶"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return None;
    }
    let inner_start = part.span.start + 1;
    let inner_end = part.span.end.saturating_sub(1);
    let inner = text.get(inner_start..inner_end)?;
    let trimmed = inner.trim_start();
    let offset = inner_start + (inner.len() - trimmed.len());
    let scan_start = if trimmed.starts_with("At ") || trimmed.starts_with("AT ") {
        offset + 2
    } else {
        offset
    };
    let (pinpoints, phrase) = metadata::pinpoint_group(text, scan_start, inner_end, true)?;
    if pinpoints.is_empty() || phrase.end + 1 < inner_end.saturating_sub(1) {
        return None;
    }
    Some((pinpoints, part.span.end))
}

/// Footnote-opening and note-sentence-opening `At <pinpoint>` (`At [148]`, `At 473–474`, `At para 12`)
/// acting as an implied ibid to the immediately preceding note or sentence's authority.
pub(crate) fn note_at_ibids(
    text: &str,
    notes: &[crate::NoteRange],
    citations: &[Citation],
) -> Vec<Citation> {
    let mut found = Vec::new();
    let overlaps_existing = |range: &Hit, extra: &[Citation]| {
        citations.iter().chain(extra.iter()).any(|citation| {
            let start = citation.full_span.start.min(citation.span.start);
            let end = citation.full_span.end.max(citation.span.end);
            start < range.end && range.start < end
        })
    };
    for note in notes {
        let Some(slice) = text.get(note.start..note.end) else {
            continue;
        };
        let mut starts = Vec::new();
        let leading_ws = slice.len() - slice.trim_start().len();
        let after_ws = &slice[leading_ws..];
        let digits = after_ws.bytes().take_while(u8::is_ascii_digit).count();
        let body_rel = if (1..=4).contains(&digits)
            && after_ws[digits..].starts_with(|c: char| c.is_ascii_whitespace() || c == '.')
        {
            let rest = &after_ws[digits..];
            let skip = rest.len() - rest.trim_start_matches(['.', ' ', '\t']).len();
            leading_ws + digits + skip
        } else {
            leading_ws
        };
        starts.push(note.start + body_rel);
        let mut depth = 0i32;
        for (idx, ch) in slice.char_indices() {
            match ch {
                '(' | '[' => depth += 1,
                ')' | ']' => depth = (depth - 1).max(0),
                '.' | ';' if depth == 0 => {
                    let after = &slice[idx + ch.len_utf8()..];
                    let ws = after.len() - after.trim_start().len();
                    if ws > 0 {
                        starts.push(note.start + idx + ch.len_utf8() + ws);
                    }
                }
                _ => {}
            }
        }
        starts.sort_unstable();
        starts.dedup();
        for at_pos in starts {
            let Some(rest) = text.get(at_pos..note.end) else {
                continue;
            };
            if let Some(after_id) = rest.strip_prefix("Id") {
                if after_id.starts_with(',') || after_id.starts_with(" at ") || after_id.starts_with(" at\t") {
                    let core = at_pos..at_pos + 2;
                    let mut tail = metadata::tail(text, core.end, note.end, TailRules::default());
                    if !tail.pinpoints.is_empty() && !overlaps_existing(&core, &found) {
                        let mut citation = blank_citation(
                            text,
                            Form::Ibid,
                            Authority::Unknown,
                            core.clone(),
                            "reference_grammar",
                        );
                        citation.full_span = span(text, core.start..tail.end.max(core.end));
                        apply_tail(&mut citation, &mut tail);
                        found.push(citation);
                        continue;
                    }
                }
            }
            let Some(after_at_word) = rest.strip_prefix("At") else {
                continue;
            };
            let ws = after_at_word.len() - after_at_word.trim_start_matches([' ', '\t']).len();
            if ws == 0 {
                continue;
            }
            let loc_start = at_pos + 2 + ws;
            let Some((pinpoints, span_end)) = parse_note_at_locator(text, loc_start, note.end)
            else {
                continue;
            };
            if text
                .get(span_end..note.end)
                .is_some_and(|after| after.trim_start().starts_with("of "))
            {
                continue;
            }
            let range = at_pos..span_end;
            if overlaps_existing(&range, &found) {
                continue;
            }
            let mut citation =
                blank_citation(text, Form::Ibid, Authority::Unknown, range, "reference_grammar");
            citation.pinpoints = pinpoints;
            citation.reasons.push("pinpoint_grammar".to_owned());
            found.push(citation);
        }
    }
    found
}

fn parse_note_at_locator(text: &str, start: usize, limit: usize) -> Option<(Vec<Pinpoint>, usize)> {
    let slice = text.get(start..limit)?;
    if slice.starts_with('[') {
        let mut cursor = start;
        let mut pinpoints: Vec<Pinpoint> = Vec::new();
        let mut connect_range = false;
        while cursor < limit {
            let rem = &text[cursor..limit];
            if let Some(after_open) = rem.strip_prefix('[') {
                let Some(close) = after_open.find(']') else {
                    break;
                };
                if close == 0 || close > 20 || after_open[..close].contains(['\n', '[']) {
                    break;
                }
                let val = after_open[..close].trim();
                if !val.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    break;
                }
                let bracket_end = cursor + 1 + close + 1;
                if connect_range {
                    if let Some(prev) = pinpoints.last_mut() {
                        prev.last = Some(val.to_owned());
                        prev.span = span(text, prev.span.start..cursor + 1 + close);
                    }
                    connect_range = false;
                } else {
                    pinpoints.push(Pinpoint {
                        kind: PinpointKind::Paragraph,
                        span: span(text, cursor + 1..cursor + 1 + close),
                        first: val.to_owned(),
                        last: None,
                    });
                }
                cursor = bracket_end;
                let after = &text[cursor..limit];
                let ws = after.len() - after.trim_start_matches([' ', '\t']).len();
                let conn = &after[ws..];
                if let Some(dash) = ['–', '-', '—'].iter().find(|&&d| conn.starts_with(d)) {
                    let after_dash = &conn[dash.len_utf8()..];
                    let ws2 = after_dash.len() - after_dash.trim_start_matches([' ', '\t']).len();
                    if after_dash[ws2..].starts_with('[') {
                        cursor += ws + dash.len_utf8() + ws2;
                        connect_range = true;
                        continue;
                    }
                } else if let Some(word) = ["and", "&", "to"]
                    .iter()
                    .find(|&&w| {
                        conn.starts_with(w)
                            && conn[w.len()..].starts_with(|c: char| c.is_ascii_whitespace())
                    })
                {
                    let after_w = &conn[word.len()..];
                    let ws2 = after_w.len() - after_w.trim_start_matches([' ', '\t']).len();
                    if after_w[ws2..].starts_with('[') {
                        connect_range = *word == "to";
                        cursor += ws + word.len() + ws2;
                        continue;
                    }
                } else if let Some(after_comma) = conn.strip_prefix(',') {
                    let ws2 =
                        after_comma.len() - after_comma.trim_start_matches([' ', '\t']).len();
                    if after_comma[ws2..].starts_with('[') {
                        cursor += ws + 1 + ws2;
                        continue;
                    }
                }
                break;
            }
            break;
        }
        return (!pinpoints.is_empty()).then_some((pinpoints, cursor));
    }
    if let Some((pinpoints, phrase)) = metadata::pinpoint_group(text, start, limit, false) {
        if !pinpoints.is_empty() && phrase.start == start {
            return Some((pinpoints, phrase.end));
        }
    }
    // Bare page number / range: e.g. `At 473–474 per North J.` or `At 13.`
    let digits = slice.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=5).contains(&digits) {
        let mut first_end = start + digits;
        if text[first_end..limit]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase())
            && !text[first_end + 1..limit]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric)
        {
            first_end += 1;
        }
        let first = text[start..first_end].to_owned();
        let mut last = None;
        let mut end = first_end;
        let after_first = &text[first_end..limit];
        let ws1 = after_first.len() - after_first.trim_start_matches([' ', '\t']).len();
        let after_ws1 = &after_first[ws1..];
        if let Some(dash) = ['–', '-', '—'].iter().find(|&&d| after_ws1.starts_with(d)) {
            let after_d = &after_ws1[dash.len_utf8()..];
            let ws2 = after_d.len() - after_d.trim_start_matches([' ', '\t']).len();
            let d2_slice = &after_d[ws2..];
            let d2 = d2_slice.bytes().take_while(u8::is_ascii_digit).count();
            if (1..=5).contains(&d2) {
                let mut l_end = first_end + ws1 + dash.len_utf8() + ws2 + d2;
                if text[l_end..limit]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_lowercase())
                    && !text[l_end + 1..limit]
                        .chars()
                        .next()
                        .is_some_and(char::is_alphanumeric)
                {
                    l_end += 1;
                }
                last = Some(text[first_end + ws1 + dash.len_utf8() + ws2..l_end].to_owned());
                end = l_end;
            }
        }
        let tail = text[end..limit].trim_start_matches([' ', '\t']);
        let valid_after = tail.is_empty()
            || tail.starts_with(['.', ',', ';', ')', ':', '(', '['])
            || ["per ", "citing ", "quoting ", "referring ", "above", "below", "at ", "see "]
                .iter()
                .any(|kw| tail.starts_with(kw));
        if valid_after {
            return Some((
                vec![Pinpoint {
                    kind: PinpointKind::Page,
                    span: span(text, start..end),
                    first,
                    last,
                }],
                end,
            ));
        }
    }
    None
}

pub(crate) fn short_form_references(
    text: &str,
    citations: &[Citation],
    defined: &[(String, usize, bool, Option<Authority>)],
    bare: bool,
    notes: Option<&[crate::NoteRange]>,
) -> Vec<Citation> {
    let mut taken =
        CitationRanges::new(citations.iter().map(|citation| citation.full_span.start..citation.full_span.end));
    let mut found = Vec::new();
    let mut names = defined
        .iter()
        .filter(|(name, _, _, _)| name.chars().count() >= 2 && name.chars().any(char::is_alphabetic))
        .cloned()
        .collect::<Vec<_>>();
    names.sort_by_key(|(name, _, _, _)| std::cmp::Reverse(name.len()));
    let is_title_kind = |name: &str| {
        matches!(
            name.split_whitespace().last(),
            Some(
                "Act"
                    | "Acts"
                    | "Code"
                    | "Codes"
                    | "Law"
                    | "Rules"
                    | "Regulations"
                    | "Charter"
                    | "Convention"
                    | "Treaty"
                    | "Protocol"
                    | "Ordinance"
            )
        )
    };
    let sf_occurrences = Occurrences::new(text, names.iter().map(|(name, ..)| name.as_str()));
    for (name, after, allow_bare, defined_authority) in names {
        let ref_authority = defined_authority.unwrap_or(Authority::Unknown);
        let mut min_next = after;
        for matched in sf_occurrences.within(name.as_str(), after, text.len()) {
            let start = matched.start;
            if start < min_next {
                continue;
            }
            let mut matched_end = matched.end;
            if text.get(matched_end..).is_some_and(|rest| rest.starts_with(" case")) {
                matched_end += 5;
            }
            min_next = matched_end;
            if !crate::text::whole_words(text, start, matched_end)
                || taken.overlaps(&(start..matched_end))
            {
                continue;
            }
            if is_title_kind(&name) && !name.contains(' ') {
                let prev_ws = text[..start].trim_end_matches(' ');
                if prev_ws.chars().next_back().is_some_and(char::is_alphabetic) {
                    let prev_word = prev_ws.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
                    let is_signal_or_lead = matches!(
                        prev_word.to_ascii_lowercase().as_str(),
                        "the" | "a" | "an" | "this" | "that" | "such" | "see" | "also" | "compare"
                            | "contrast" | "under" | "in" | "of" | "to" | "for" | "by" | "at"
                            | "as" | "on" | "per" | "if" | "and" | "or"
                    );
                    if !is_signal_or_lead && prev_word.chars().next().is_some_and(char::is_uppercase) {
                        continue;
                    }
                }
                if let Some(after_of) = text[matched_end..]
                    .trim_start_matches([' ', '\t'])
                    .strip_prefix("of ")
                {
                    if after_of.trim_start().chars().next().is_some_and(char::is_uppercase) {
                        continue;
                    }
                }
            }
            if is_title_kind(&name) {
                let after_ws = text[matched_end..].trim_start_matches([' ', '\t']);
                if after_ws.as_bytes().get(..4).is_some_and(|bytes| {
                    bytes.iter().all(u8::is_ascii_digit)
                        && (bytes.starts_with(b"16")
                            || bytes.starts_with(b"17")
                            || bytes.starts_with(b"18")
                            || bytes.starts_with(b"19")
                            || bytes.starts_with(b"20"))
                }) {
                    continue;
                }
            }
            let line_end = text[matched_end..]
                .find('\n')
                .map_or(text.len(), |n| matched_end + n);
            let limit = taken.next_start(matched_end, text.len()).min(line_end);
            let mut tail = metadata::tail(text, matched_end, limit, TailRules::default());
            if tail.pinpoints.is_empty() {
                if let Some((pinpoints, paren_end)) = tail
                    .parentheticals
                    .first()
                    .and_then(|part| parse_parenthesized_pinpoints(text, part))
                {
                    tail.pinpoints = pinpoints;
                    tail.end = tail.end.max(paren_end);
                }
            }
            if !tail.pinpoints.is_empty() {
                let citation = name_reference(
                    text,
                    &name,
                    start..matched_end,
                    ref_authority,
                    "short_form_reference",
                    tail,
                );
                taken.push(citation.full_span.start..citation.full_span.end);
                found.push(citation);
                continue;
            }
            let line_start = text[..start].rfind('\n').map_or(0, |n| n + 1);
            let prev_end = taken.previous_end(start).max(line_start);
            if let Some(captures) = text
                .get(prev_end..start)
                .filter(|before| ends_with_pre_of_connector(before))
                .and_then(|before| PRE_OF_LOCATOR.captures(before))
            {
                if let Some(full) = captures.name("full") {
                    let loc_start = prev_end + full.start();
                    if !taken.overlaps(&(loc_start..matched_end)) {
                        if let Some(pin) = captures.name("pin") {
                            let pin_start = prev_end + pin.start();
                            let pin_end = prev_end + pin.end();
                            let parsed_pins = metadata::pinpoint_group(text, pin_start, pin_end, false)
                                .map(|(pins, _)| pins)
                                .unwrap_or_default();
                            tail.pinpoints = parsed_pins;
                            let mut citation = name_reference(
                                text,
                                &name,
                                loc_start..matched_end,
                                ref_authority,
                                "short_form_reference",
                                tail,
                            );
                            if !citation.pinpoints.is_empty()
                                && !citation.reasons.iter().any(|r| r == "pinpoint_grammar")
                            {
                                citation.reasons.push("pinpoint_grammar".to_owned());
                            }
                            taken.push(citation.full_span.start..citation.full_span.end);
                            found.push(citation);
                            continue;
                        }
                    }
                }
            }
            if !bare && !allow_bare {
                continue;
            }
            let citation = name_reference(
                text,
                &name,
                start..matched_end,
                ref_authority,
                "short_form_mention",
                tail,
            );
            taken.push(citation.full_span.start..citation.full_span.end);
            found.push(citation);
        }
    }
    // Standalone abbreviated statute pinpoints (`IAA, ss 5, 22(1), 63.`, `CEAA 1992, ss 5–11.`, `CER Act, ss. 4, 11`),
    // pre-of numeric subsections (`374(1)(c) of the TLCA`), known statute titles followed by a statutory pinpoint
    // (`Competition Act at s. 52`), and author-year footnote pinpoints (`Sinclair 2002 at p. 203`).
    {
        static ABBR_STATUTE_PINPOINT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"(?-u)\b(?P<name>(?P<acronym>[A-Z]{2,6})(?:[ \t]+(?:Act|Code|Rules|Reg(?:ulation)?s?))?(?:[ \t]+(?:18|19|20)\d{2})?)\b(?:,?[ \t]+(?:at[ \t]+)?(?:[Ss]ections?|[Ss]ecs?\.?|[Ss]s?\.?|[Aa]rticles?|[Aa]rts?\.?|[Rr]egulations?|[Rr]egs?\.?)[ \t]*\d)"
            )
            .expect("abbreviated statute pinpoint regex")
        });
        static PRE_OF_STATUTE_ACRONYM: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"(?-u)\b(?P<full>(?P<pin>\d{1,4}(?:\([0-9A-Za-z.]+\))+)[ \t]+of[ \t]+(?:the[ \t]+)?(?P<acronym>[A-Z]{2,6}))\b"
            )
            .expect("pre-of statute acronym regex")
        });
        static AUTHOR_YEAR_PINPOINT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"(?-u)\b(?P<year>(?:19|20)\d{2})(?:,[ \t]*|[ \t]+)at[ \t]+(?:pp?\.?[ \t]*)?\d{1,5}\b"
            )
            .expect("author year pinpoint regex")
        });
        static PRE_OF_NAMED_TRIG: std::sync::LazyLock<aho_corasick::AhoCorasick> =
            std::sync::LazyLock::new(|| {
                aho_corasick::AhoCorasick::builder()
                    .build([" of ", " to ", " under ", "\tof ", "\tto ", "\tunder "])
                    .expect("pre-of named trig")
            });
        static PRE_OF_NAMED_SOURCE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"(?-u)\b(?P<pin>(?:[Ss]ubsections?|[Ss]ubs?\.?|[Ss]ections?|[Ss]ecs?\.?|[Ss]s?\.?|[Aa]rticles?|[Aa]rts?\.?|[Pp]aragraphs?|[Pp]aras?\.?|[Rr]egulations?|[Rr]egs?\.?|[Rr]ules?|[Rr]r?\.?|[Cc]lauses?|[Cc]ls?\.?|[Ss]chedules?|[Ss]ch\.?|[Pp]arts?|[Cc]hapters?|[Cc]hs?\.?)[ \t]*\d[0-9A-Za-z.:()-]*(?:[ \t]*(?:,|and|&|to|-)[ \t]*(?:(?:[Ss]s?\.?|[Rr]r?\.?|[Aa]rts?\.?|[Pp]aras?\.?)[ \t]*)?\d[0-9A-Za-z.:()-]*)*)[ \t]+(?:of|to|under)[ \t]+(?:the[ \t]+)?$"
            )
            .expect("pre-of named source regex")
        });
        let scan_ranges: Vec<Range<usize>> = match notes {
            Some(note_list) if !note_list.is_empty() => note_list.iter().map(|n| n.start..n.end).collect(),
            _ => vec![0..text.len()],
        };
        let is_stat_pin = |tail: &metadata::Tail| {
            tail.pinpoints.first().is_some_and(|p| {
                matches!(
                    p.kind,
                    PinpointKind::Section | PinpointKind::Subsection | PinpointKind::Article | PinpointKind::Rule
                )
            })
        };
        let in_notes_mode = notes.is_some_and(|n| !n.is_empty());
        let defined_acronyms: std::collections::HashSet<&str> = defined
            .iter()
            .map(|(n, ..)| n.as_str())
            .collect();
        let is_known_statute_acronym = |acr: &str| -> bool {
            defined_acronyms.contains(acr)
                || matches!(
                    acr,
                    "USC" | "CFR" | "UCC" | "IRC" | "ADA" | "FMLA" | "FLSA" | "ERISA" | "NLRA"
                        | "FRCP" | "FRE" | "FRAP" | "FRCrP" | "FOIA" | "APA" | "CERCLA" | "RCRA"
                        | "HIPAA" | "DMCA" | "CFAA" | "RICO" | "TCPA" | "FDCPA" | "FCRA" | "RESPA"
                        | "TILA" | "ADEA" | "RFRA" | "RLUIPA" | "PLRA" | "AEDPA" | "FTCA" | "FAA"
                        | "ECHR" | "GDPR" | "TRIPS" | "UNCITRAL" | "ICCPR" | "ICESCR" | "CEDAW"
                        | "UNCLOS" | "UDHR" | "UNDRIP" | "TFEU" | "TEU" | "NAFTA" | "USMCA" | "GATT" | "GATS"
                        | "CPR" | "PACE" | "HRA" | "ERA" | "EA" | "IA" | "CA" | "LPA" | "SGA"
                        | "BIA" | "CCAA" | "ITA" | "CBCA" | "OBCA" | "PIPEDA" | "OHRC" | "CHRA"
                        | "IRPA" | "YCJA" | "CDSA" | "IAA" | "CEAA" | "NEB" | "CER"
                        | "ACL" | "TPA" | "FWA" | "RMA" | "NZBORA" | "FTA" | "PLA" | "PPSA"
                        | "IPC" | "CPC" | "CrPC" | "CRPC" | "BNSS" | "BNS" | "BSA" | "IEA" | "IBC"
                        | "ROC" | "RPC" | "NLC" | "SRA" | "WCA" | "LRA" | "PAJA" | "POPIA"
                        | "NEMA" | "BCEA" | "NCA" | "CPA" | "CAMA" | "LFN" | "ACJA" | "BOFIA"
                        | "CAP" | "Cap"
                )
        };
        let has_local_legal_context = |pos: usize, end: usize, taken: &CitationRanges| -> bool {
            if in_notes_mode {
                return true;
            }
            // Inside parentheses `(...)` on the same line
            let line_start = text[..pos].rfind('\n').map_or(0, |n| n + 1);
            let before = &text[line_start..pos];
            let open_parens = before.bytes().filter(|&b| b == b'(').count();
            let close_parens = before.bytes().filter(|&b| b == b')').count();
            if open_parens > close_parens {
                return true;
            }
            // Preceded by a legal cue/signal or semicolon on the same line
            let before_trim = before.trim_end_matches([' ', '\t']);
            if before_trim.ends_with(';') || before_trim.ends_with('(') {
                return true;
            }
            let lower_tail = before_trim
                .get(before_trim.len().saturating_sub(24)..)
                .unwrap_or(before_trim)
                .to_ascii_lowercase();
            if ["see ", "cf. ", "cf ", "citing ", "under ", "pursuant to ", "per ", "in ", "compare "]
                .iter()
                .any(|cue| lower_tail.ends_with(cue))
            {
                return true;
            }
            // Adjacent to another citation within 160 bytes (string cite / legal neighborhood)
            let prev = taken.previous_end(pos);
            let next = taken.next_start(end, text.len());
            (prev > 0 && pos.saturating_sub(prev) <= 160) || next.saturating_sub(end) <= 160
        };
        for range in scan_ranges {
            let Some(slice) = text.get(range.start..range.end) else { continue };
            static ABBR_STAT_TRIG: std::sync::LazyLock<aho_corasick::AhoCorasick> =
                std::sync::LazyLock::new(|| {
                    aho_corasick::AhoCorasick::builder()
                        .build([
                            " s ", " s. ", " ss ", " ss. ", " S ", " S. ", " Ss ", " Ss. ",
                            " sec", " Sec", " section", " Section",
                            " art", " Art", " article", " Article",
                            " reg", " Reg", " regulation", " Regulation",
                        ])
                        .expect("abbr stat trig")
                });
            let mut abbr_prev = 0usize;
            for trig in ABBR_STAT_TRIG.find_iter(slice) {
                if trig.start() < abbr_prev {
                    continue;
                }
                let look_end = (trig.end() + 12).min(slice.len());
                if !slice.as_bytes()[trig.end()..look_end].iter().any(u8::is_ascii_digit) {
                    continue;
                }
                let w_start = crate::text::window_start(slice, trig.start(), 40).max(abbr_prev);
                let mut w_end = (trig.end() + 12).min(slice.len());
                while w_end < slice.len() && !slice.is_char_boundary(w_end) {
                    w_end += 1;
                }
                let Some(m_rel) = ABBR_STATUTE_PINPOINT.find(&slice[w_start..w_end]) else {
                    continue;
                };
                let m_start = w_start + m_rel.start();
                let m_end = w_start + m_rel.end();
                abbr_prev = m_end;
                let Some(captures) = ABBR_STATUTE_PINPOINT.captures(&slice[m_start..m_end]) else { continue };
                let Some(whole) = captures.name("name") else { continue };
                let Some(acronym) = captures.name("acronym") else { continue };
                if is_non_statute_acronym(acronym.as_str()) {
                    continue;
                }
                let start = range.start + m_start + whole.start();
                let end = range.start + m_start + whole.end();
                if !crate::text::whole_words(text, start, end) || taken.overlaps(&(start..end)) {
                    continue;
                }
                // Undefined 2-3 letter acronyms require being defined in-doc, in universal core,
                // carrying an instrument noun ("ER Act"), or standing in local legal context.
                let has_inst_noun = whole.as_str().contains(' ');
                if (2..=3).contains(&acronym.as_str().len())
                    && !has_inst_noun
                    && !is_known_statute_acronym(acronym.as_str())
                    && !has_local_legal_context(start, end, &taken)
                {
                    continue;
                }
                let line_start = text[..start].rfind('\n').map_or(0, |n| n + 1);
                let line_end = text[end..].find('\n').map_or(text.len(), |n| end + n);
                if text[line_start..line_end].contains("....") {
                    continue;
                }
                try_push_tail_reference(
                    text,
                    &text[start..end],
                    start..end,
                    range.end,
                    Authority::Statute,
                    "abbreviated_statute_reference",
                    false,
                    is_stat_pin,
                    &mut taken,
                    &mut found,
                );
            }
            static PRE_OF_STAT_TRIG: std::sync::LazyLock<aho_corasick::AhoCorasick> =
                std::sync::LazyLock::new(|| {
                    aho_corasick::AhoCorasick::builder()
                        .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                        .build([") of ", ") of\t"])
                        .expect("pre-of statute acronym trigger")
                });
            let mut pre_of_stat_prev = 0usize;
            for trig in PRE_OF_STAT_TRIG.find_iter(slice) {
                if trig.start() < pre_of_stat_prev {
                    continue;
                }
                let w_start = crate::text::window_start(slice, trig.start(), 28).max(pre_of_stat_prev);
                let mut w_end = (trig.end() + 16).min(slice.len());
                while w_end < slice.len() && !slice.is_char_boundary(w_end) {
                    w_end += 1;
                }
                let Some(captures) = PRE_OF_STATUTE_ACRONYM.captures(&slice[w_start..w_end]) else { continue };
                let Some(full) = captures.name("full") else { continue };
                let Some(pin) = captures.name("pin") else { continue };
                let Some(acronym) = captures.name("acronym") else { continue };
                pre_of_stat_prev = w_start + full.end();
                if is_non_statute_acronym(acronym.as_str())
                    || (acronym.as_str().len() == 2 && !is_known_statute_acronym(acronym.as_str()))
                {
                    continue;
                }
                let start = range.start + w_start + full.start();
                let end = range.start + w_start + full.end();
                if !crate::text::whole_words(text, start, end) || taken.overlaps(&(start..end)) {
                    continue;
                }
                let mut citation = blank_citation(
                    text,
                    Form::Reference,
                    Authority::Statute,
                    start..end,
                    "abbreviated_statute_reference",
                );
                citation.short_name = Some(acronym.as_str().to_owned());
                let p_start = range.start + w_start + pin.start();
                let p_end = range.start + w_start + pin.end();
                citation.pinpoints.push(Pinpoint {
                    kind: PinpointKind::Section,
                    span: span(text, p_start..p_end),
                    first: text[p_start..p_end].to_owned(),
                    last: None,
                });
                taken.push(start..end);
                found.push(citation);
            }
            // `REGISTRY` is a large multi-jurisdiction statute-title DFA; every match here is only
            // kept if followed by a statutory pinpoint (`is_stat_pin`), so prefilter for pinpoint
            // cues and scan only the 96-byte window before each cue.
            static REG_TITLE_PIN_TRIG: std::sync::LazyLock<aho_corasick::AhoCorasick> =
                std::sync::LazyLock::new(|| {
                    aho_corasick::AhoCorasick::builder()
                        .build([
                            " s ", " s. ", " ss ", " ss. ", " S ", " S. ", " Ss ", " Ss. ",
                            " sec", " Sec", " section", " Section", " subsec", " Subsec",
                            " art", " Art", " article", " Article",
                            " r ", " r. ", " rr ", " rr. ", " rule", " Rule",
                            "§",
                        ])
                        .expect("reg title pin trig")
                });
            let mut reg_win_end = 0usize;
            for trig in REG_TITLE_PIN_TRIG.find_iter(slice) {
                let w_end = trig.start();
                if w_end <= reg_win_end {
                    continue;
                }
                let look_end = (trig.end() + 12).min(slice.len());
                if !slice.as_bytes()[trig.end()..look_end].iter().any(u8::is_ascii_digit) {
                    continue;
                }
                let w_start = crate::text::window_start(slice, w_end, 96).max(reg_win_end);
                reg_win_end = w_end;
                crate::reference_names::for_each_registry_title(&slice[w_start..w_end], |rel_s, rel_e| {
                    let start = range.start + w_start + rel_s;
                    let end = range.start + w_start + rel_e;
                    let title = &text[start..end];
                    if !title.as_bytes().iter().any(|&b| b == b' ' || b == b'\t' || b == b'\n') {
                        return;
                    }
                    if taken.overlaps(&(start..end)) {
                        return;
                    }
                    try_push_tail_reference(
                        text,
                        title,
                        start..end,
                        range.end,
                        Authority::Statute,
                        "short_form_reference",
                        false,
                        is_stat_pin,
                        &mut taken,
                        &mut found,
                    );
                });
            }
            if bare {
            for m_full in AUTHOR_YEAR_PINPOINT.find_iter(slice) {
                let year_start = m_full.start();
                let year_end = year_start + 4;
                let line_start = slice[..year_start].rfind('\n').map_or(0, |n| n + 1);
                let before = slice[line_start..year_start].trim_end_matches([' ', '\t']);
                if before.is_empty() {
                    continue;
                }
                let is_author_word = |w: &str| {
                    w.chars().count() >= 3
                        && w.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                        && w.chars().all(|c| c.is_ascii_alphabetic() || matches!(c, '\'' | '\u{2019}' | '-'))
                };
                // Walk backwards over `Author`, `Author and Author`, or `Author et al.`
                let mut pos = before.len();
                let mut words_rev: Vec<(usize, usize)> = Vec::new();
                while pos > 0 && words_rev.len() < 4 {
                    let w_end = pos;
                    while pos > 0 && !matches!(before.as_bytes()[pos - 1], b' ' | b'\t') {
                        pos -= 1;
                    }
                    words_rev.push((pos, w_end));
                    while pos > 0 && matches!(before.as_bytes()[pos - 1], b' ' | b'\t') {
                        pos -= 1;
                    }
                }
                let cite_start_rel = match words_rev.as_slice() {
                    [(s0, e0), (s1, e1), (s2, e2), ..]
                        if matches!(&before[*s0..*e0], "al." | "al")
                            && &before[*s1..*e1] == "et"
                            && is_author_word(&before[*s2..*e2]) =>
                    {
                        line_start + *s2
                    }
                    [(s0, e0), (s1, e1), (s2, e2), ..]
                        if is_author_word(&before[*s0..*e0])
                            && matches!(&before[*s1..*e1], "and" | "&" | "et")
                            && is_author_word(&before[*s2..*e2]) =>
                    {
                        line_start + *s2
                    }
                    [(s0, e0), ..] if is_author_word(&before[*s0..*e0]) => line_start + *s0,
                    _ => continue,
                };
                let first_end = slice[cite_start_rel..year_start]
                    .find(|c: char| c.is_whitespace())
                    .map_or(year_start, |i| cite_start_rel + i);
                let f = slice[cite_start_rel..first_end].to_ascii_lowercase();
                if matches!(
                    f.as_str(),
                    "january" | "february" | "march" | "april" | "may" | "june" | "july" | "august"
                        | "september" | "october" | "november" | "december" | "spring" | "summer"
                        | "fall" | "autumn" | "winter" | "budget" | "act" | "order" | "report"
                        | "notice" | "bill" | "part" | "section" | "chapter" | "rule" | "canada"
                        | "alberta" | "ontario" | "quebec" | "manitoba" | "saskatchewan"
                        | "since" | "until" | "after" | "before" | "between" | "around" | "circa"
                ) {
                    continue;
                }
                let start = range.start + cite_start_rel;
                let end = range.start + year_end;
                if taken.overlaps(&(start..end)) || !has_local_legal_context(start, end, &taken) {
                    continue;
                }
                try_push_tail_reference(
                    text,
                    &text[start..end],
                    start..end,
                    range.end,
                    Authority::Journal,
                    "author_year_reference",
                    false,
                    |tail| !tail.pinpoints.is_empty(),
                    &mut taken,
                    &mut found,
                );
            }
            }
            let sb = slice.as_bytes();
            for anc in PRE_OF_NAMED_TRIG.find_iter(slice) {
                let mut before = anc.start();
                while before > 0 && matches!(sb[before - 1], b' ' | b'\t') {
                    before -= 1;
                }
                if before == 0 {
                    continue;
                }
                let prev_b = sb[before - 1];
                let ok_before = prev_b.is_ascii_digit()
                    || prev_b == b')'
                    || (prev_b.is_ascii_alphabetic()
                        && before >= 2
                        && (sb[before - 2].is_ascii_digit() || sb[before - 2] == b')'));
                if !ok_before {
                    continue;
                }
                let mut src_start_rel = anc.end();
                while src_start_rel < sb.len() && matches!(sb[src_start_rel], b' ' | b'\t') {
                    src_start_rel += 1;
                }
                if slice[src_start_rel..].starts_with("the ") || slice[src_start_rel..].starts_with("the\t") {
                    src_start_rel += 4;
                    while src_start_rel < sb.len() && matches!(sb[src_start_rel], b' ' | b'\t') {
                        src_start_rel += 1;
                    }
                }
                if !sb.get(src_start_rel).is_some_and(u8::is_ascii_uppercase) {
                    continue;
                }
                let rest = &slice[src_start_rel..];
                let line_end_rel = rest.find('\n').unwrap_or(rest.len());
                let line_rest = &rest[..line_end_rel];
                // Scan forward up to 7 capitalized/connector words in O(1) BEFORE running PRE_OF_NAMED_SOURCE.
                let mut cur = 0usize;
                let mut last_cap_end = 0usize;
                let mut words_seen = 0usize;
                while cur < line_rest.len() && words_seen < 7 {
                    let ws_start = cur;
                    while cur < line_rest.len() && matches!(line_rest.as_bytes()[cur], b' ' | b'\t') {
                        cur += 1;
                    }
                    if cur == line_rest.len() || (words_seen == 0 && cur > ws_start) {
                        break;
                    }
                    let w_start = cur;
                    while cur < line_rest.len() && !matches!(line_rest.as_bytes()[cur], b' ' | b'\t') {
                        cur += 1;
                    }
                    let w_raw = &line_rest[w_start..cur];
                    let w_clean = w_raw.trim_end_matches(['.', ',', ';', ':', ')', ']']);
                    let is_cap = w_clean.as_bytes().first().is_some_and(|b| b.is_ascii_uppercase() || (words_seen > 0 && b.is_ascii_digit()));
                    let is_conn = words_seen > 0 && matches!(w_clean, "of" | "the" | "for" | "and" | "&" | "in" | "on" | "to" | "at");
                    if is_cap {
                        last_cap_end = w_start + w_clean.len();
                        words_seen += 1;
                        if w_raw.len() > w_clean.len() {
                            let is_abbrev_dot = w_raw.ends_with('.')
                                && (w_clean.len() <= 2
                                    || matches!(
                                        w_clean,
                                        "No" | "Ltd" | "Inc" | "Corp" | "Dept" | "Assoc" | "Comm"
                                            | "Govt" | "Dist" | "Stat" | "Supp" | "Reg" | "Sch"
                                            | "Sec" | "Art" | "Ch" | "Pt" | "St" | "Co" | "Exh"
                                    ));
                            if !is_abbrev_dot {
                                break;
                            }
                        }
                    } else if is_conn {
                        words_seen += 1;
                    } else {
                        break;
                    }
                }
                let src_str = line_rest[..last_cap_end].trim_end_matches(['.', ',', ';', ':']);
                if src_str.is_empty() {
                    continue;
                }
                let is_acronym = src_str.len() >= 2
                    && src_str.len() <= 6
                    && src_str.bytes().all(|b| b.is_ascii_uppercase())
                    && !is_non_statute_acronym(src_str);
                let has_source_word = src_str.split_whitespace().any(|w| {
                    matches!(
                        w.trim_matches(|c: char| !c.is_ascii_alphabetic()),
                        "Act" | "Code" | "Ordinance" | "Charter" | "Constitution" | "Treaty"
                            | "Convention" | "Rules" | "Rule" | "Regulations" | "Regulation"
                            | "Directive" | "Order" | "Judgment" | "Decision" | "Resolution"
                            | "Ruling" | "Affidavit" | "Affirmation" | "Exhibit" | "Exh"
                            | "Transcript" | "Statement" | "Claim" | "Defence" | "Defense"
                            | "Complaint" | "Petition" | "Motion" | "Brief" | "Factum"
                            | "Submission" | "Submissions" | "Report" | "Manual" | "Guidelines"
                            | "Policy" | "Protocol" | "Agreement" | "Contract" | "Lease"
                            | "Deed" | "Will" | "Schedule" | "Appendix" | "Annex"
                            | "Memorandum" | "Notice" | "Circular" | "Letter" | "Minutes"
                            | "Pleading" | "Pleadings" | "Summons" | "Application" | "Indictment"
                            | "Information" | "Bill" | "Bylaw" | "Statute" | "Law" | "Laws"
                    )
                });
                if !is_acronym && !has_source_word {
                    continue;
                }
                let line_start_rel = slice[..src_start_rel].rfind('\n').map_or(0, |n| n + 1);
                let win_start_rel = crate::text::window_start(slice, src_start_rel, 120).max(line_start_rel);
                let Some(captures) = PRE_OF_NAMED_SOURCE.captures(&slice[win_start_rel..src_start_rel]) else { continue };
                let Some(pin_rel) = captures.name("pin") else { continue };
                let pin_abs_start = range.start + win_start_rel + pin_rel.start();
                let pin_abs_end = range.start + win_start_rel + pin_rel.end();
                let start = pin_abs_start;
                let end = range.start + src_start_rel + src_str.len();
                if taken.overlaps(&(start..end)) {
                    continue;
                }
                let is_leg = src_str.split_whitespace().any(|w| {
                    matches!(
                        w.trim_matches(|c: char| !c.is_ascii_alphabetic()),
                        "Act" | "Code" | "Ordinance" | "Charter" | "Constitution" | "Treaty"
                            | "Convention" | "Rules" | "Regulations" | "Directive" | "Statute"
                            | "Bill" | "Bylaw"
                    )
                });
                let authority = if is_leg || is_acronym {
                    Authority::Statute
                } else {
                    Authority::Unknown
                };
                let mut citation = blank_citation(
                    text,
                    Form::Reference,
                    authority,
                    start..end,
                    "pre_of_named_source",
                );
                citation.short_name = Some(src_str.to_owned());
                citation.style = Some(span(text, range.start + src_start_rel..end));
                if let Some((pins, _)) =
                    metadata::pinpoint_group(text, pin_abs_start, pin_abs_end, false)
                {
                    citation.pinpoints = pins;
                }
                taken.push(start..end);
                found.push(citation);
            }
            // Local-scope bare statutory provisions (`s 45(2)`, `section 180(1)`, `art 14`, `r 12.1`)
            // when an earlier legislation citation is active within 2,500 bytes.
            let leg_ends: Vec<usize> = citations
                .iter()
                .filter(|c| c.authority.is_legislation())
                .map(|c| c.full_span.end.max(c.span.end))
                .collect();
            if !leg_ends.is_empty() {
                static BARE_PROV_TRIG: std::sync::LazyLock<aho_corasick::AhoCorasick> =
                    std::sync::LazyLock::new(|| {
                        aho_corasick::AhoCorasick::builder()
                            .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                            .build([
                                "section ", "Section ", "sections ", "Sections ",
                                "subsection ", "Subsection ", " sec. ", " Sec. ", " sec ", " Sec ",
                                " s. ", " s ", " ss. ", " ss ", " S. ",
                                "(s. ", "(s ", "(ss. ", "(ss ", "\ns. ", "\ns ",
                                "article ", "Article ", "articles ", "Articles ", " art. ", " Art. ", " art ", " Art ",
                                "rule ", "Rule ", "rules ", "Rules ", " r. ", " r ", " rr. ",
                                "(r. ", "(r ", "\nr. ", "\nr ",
                                "regulation ", "Regulation ", " reg. ", " Reg. ", " reg ", " Reg ",
                                "clause ", "Clause ", " cl. ", " cl ", "§",
                            ])
                            .expect("bare prov trig")
                    });
                static BARE_PROV_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
                    Regex::new(
                        r"^(?:[Ss]ubsections?|[Ss]ubs?\.?|[Ss]ections?|[Ss]ecs?\.?|[Ss]s?\.?|[Aa]rticles?|[Aa]rts?\.?|[Rr]ules?|[Rr]r?\.?|[Rr]egulations?|[Rr]egs?\.?|[Cc]lauses?|[Cc]ls?\.?|§§?)[ \t]*\d{1,4}(?:\([0-9A-Za-z.]+\)|\.[0-9A-Za-z]+|[A-Za-z](?-u:\b))*(?:[ \t]*(?:,|and|&|to|[\u{2013}-])[ \t]*(?:\([0-9A-Za-z.]+\)|\d{1,4}(?:\([0-9A-Za-z.]+\)|\.[0-9A-Za-z]+|[A-Za-z](?-u:\b))*))*"
                    )
                    .expect("bare prov re")
                });
                let mut bp_prev = 0usize;
                for trig in BARE_PROV_TRIG.find_iter(slice) {
                    let mut rel_s = trig.start();
                    if matches!(slice.as_bytes()[rel_s], b' ' | b'(' | b'\n') {
                        rel_s += 1;
                    }
                    if rel_s < bp_prev {
                        continue;
                    }
                    if rel_s > 0
                        && slice.as_bytes()[rel_s - 1].is_ascii_alphanumeric()
                    {
                        continue;
                    }
                    if !slice
                        .as_bytes()
                        .get(trig.end())
                        .is_some_and(|&b| b.is_ascii_digit() || b == b' ' || b == b'\t' || b == 0xC2)
                    {
                        continue;
                    }
                    let mut w_end = (rel_s + 64).min(slice.len());
                    while w_end < slice.len() && !slice.is_char_boundary(w_end) {
                        w_end += 1;
                    }
                    if let Some(nl) = slice[rel_s..w_end].find('\n') {
                        w_end = rel_s + nl;
                    }
                    let Some(m) = BARE_PROV_RE.find(&slice[rel_s..w_end]) else {
                        continue;
                    };
                    let start = range.start + rel_s;
                    let end = range.start + rel_s + m.end();
                    bp_prev = rel_s + m.end();
                    if taken.overlaps(&(start..end)) {
                        continue;
                    }
                    // Never split a trailing pinpoint right after a preceding citation (`Cap 622), s 12`).
                    let prev_end = taken.previous_end(start);
                    if prev_end > 0
                        && text[prev_end..start]
                            .chars()
                            .all(|c| matches!(c, ',' | ')' | ']') || c.is_whitespace())
                    {
                        continue;
                    }
                    // Skip if followed by `of [the] <Capitalized>` (belongs to a named statute/doc).
                    let after = text[end..].trim_start_matches([' ', '\t']);
                    if let Some(rest) = after
                        .strip_prefix("of ")
                        .or_else(|| after.strip_prefix("to "))
                        .or_else(|| after.strip_prefix("under "))
                    {
                        let rest = rest.strip_prefix("the ").unwrap_or(rest).trim_start();
                        if rest.as_bytes().first().is_some_and(u8::is_ascii_uppercase) {
                            continue;
                        }
                    }
                    // Require an active earlier legislation citation within 2,500 bytes.
                    let active_leg = leg_ends
                        .iter()
                        .any(|&le| le <= start && start.saturating_sub(le) <= 2_500);
                    if !active_leg {
                        continue;
                    }
                    let Some((pins, _)) = metadata::pinpoint_group(text, start, end, false) else {
                        continue;
                    };
                    if pins.is_empty() {
                        continue;
                    }
                    let mut citation = blank_citation(
                        text,
                        Form::Reference,
                        Authority::Statute,
                        start..end,
                        "bare_provision_reference",
                    );
                    citation.pinpoints = pins;
                    citation.reasons.push("pinpoint_grammar".to_owned());
                    taken.push(start..end);
                    found.push(citation);
                }
            }
        }
    }
    found
}

/// A locator a note writes outside every citation ([`crate::short_forms::provision_mentions`]) as a reference: its
/// pinpoint the first section or article it writes, its short name the work it names (if any).
pub(crate) fn bare_locator_reference(text: &str, written: Hit, name: Option<String>) -> Citation {
    let mut citation = blank_citation(
        text,
        Form::Reference,
        Authority::Unknown,
        written.clone(),
        "bare_locator",
    );
    let words = &text[written.clone()];
    let digits = words.find(|c: char| c.is_ascii_digit()).unwrap_or(0);
    let first_len = words[digits..]
        .find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '(' | ')')))
        .unwrap_or(words.len() - digits);
    let first = words[digits..digits + first_len].trim_end_matches('.');
    let kind = if words.trim_start().starts_with(['A', 'a']) {
        PinpointKind::Article
    } else {
        PinpointKind::Section
    };
    citation.pinpoints = vec![Pinpoint {
        kind,
        span: span(text, written.start + digits..written.start + digits + first.len()),
        first: first.to_owned(),
        last: None,
    }];
    citation.short_name = name;
    citation
}
