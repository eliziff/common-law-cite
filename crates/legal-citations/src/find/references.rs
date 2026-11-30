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
        let mut found = std::collections::HashMap::<String, Vec<usize>>::new();
        for name in names {
            found.entry(name.to_owned()).or_default();
        }
        let patterns = found.keys().cloned().collect::<Vec<_>>();
        let automaton = aho_corasick::AhoCorasick::new(&patterns).expect("name automaton");
        for matched in automaton.find_overlapping_iter(text) {
            found
                .get_mut(&patterns[matched.pattern().as_usize()])
                .expect("found name")
                .push(matched.start());
        }
        for starts in found.values_mut() {
            starts.sort_unstable();
        }
        Self { names: found }
    }

    /// The name's occurrences in `text[from..to]`, as `str::match_indices` reads them there: left to right,
    /// each search resuming where the last occurrence ends.
    fn within(&self, name: &str, from: usize, to: usize) -> Vec<Range<usize>> {
        let mut resume = from;
        let mut hits = Vec::new();
        for &start in &self.names[name] {
            if start >= resume && start + name.len() <= to {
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
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix))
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
    let caption_lower = if let Some(units) = units.filter(|u| u.iter().any(|r| r.kind == crate::UnitKind::Caption)) {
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
    };
    let in_unit = |pos: usize, kind: crate::UnitKind| {
        units.is_some_and(|u| u.iter().any(|r| r.kind == kind && r.start <= pos && pos < r.end))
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
        let in_caption = is_distinctive_party && caption_lower.contains(&name.to_ascii_lowercase());
        let early = if early_references || is_full_case_style || is_titled_statute || is_distinctive_party {
            occurrences.within(&name, 0, before)
        } else {
            Vec::new()
        };
        let mut matches: Vec<_> = occurrences
            .within(&name, after, text.len())
            .into_iter()
            .chain(early.iter().cloned())
            .collect();
        matches.sort_by_key(|range| (range.start, range.end));
        matches.dedup();
        for matched in matches {
            let (start, end) = (matched.start, matched.end);
            if taken.overlaps(&matched) || !crate::text::whole_words(text, start, end) {
                continue;
            }
            let previous_end = taken.previous_end(start);
            let line_end = text[end..].find('\n').map_or(text.len(), |n| end + n);
            let limit = taken.next_start(end, text.len()).min(line_end);
            let mut tail = metadata::tail(text, end, limit, TailRules::default());
            let mut written = matched.clone();
            if (is_titled_statute || authority == Authority::Case) && tail.pinpoints.is_empty() {
                let line_start = text[..start].rfind('\n').map_or(0, |n| n + 1);
                let prev_end = previous_end.max(line_start);
                if let Some(captures) = text
                    .get(prev_end..start)
                    .and_then(|before| PRE_OF_LOCATOR.captures(before))
                {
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
            let is_titled_statute_hit = is_titled_statute && {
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
            let context_party =
                is_distinctive_party && has_case_context_before(text, previous_end, start);
            let bare_known = is_full_case_style
                || (allow_moderate && (is_titled_statute_hit || context_party))
                || (allow_aggressive && is_distinctive_party && !in_caption);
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
                r"\b(?P<case>(?:R\.?\s+v\.?|R\.?\s+c\.?|Attorney\s+General(?:\s+\([^()\n]{2,40}\))?\s+v\.?)\s+[A-Z][A-Za-z'’-]+(?:\s+(?:of|the|and|de|du|des|la|le|[A-Z][A-Za-z'’-]+)){0,3})(?:[,\s]+(?:at\s+)?(?:[Pp]aras?\.?|[Pp]aragraphs?|¶¶?|\[\d+\]|at\s+\d))"
            )
            .expect("R v pinpoint regex")
        });
        static CASE_AT_PARA: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"\b(?P<case>[A-Z][A-Za-z'’-]{2,}(?:\s+(?:v\.?|c\.?|of|the|and|for|on|de|du|des|la|le|[A-Z][A-Za-z'’-]{2,})){0,4})\s+at\s+(?:[Pp]aras?\.?|[Pp]aragraphs?|¶¶?|\[\d+\])"
            )
            .expect("case at para regex")
        });
        for captures in R_V_PINPOINT.captures_iter(text) {
            let Some(m) = captures.name("case") else { continue };
            let written = m.start()..m.end();
            if taken.overlaps(&written)
                || in_unit(written.start, crate::UnitKind::Toc)
                || in_unit(written.start, crate::UnitKind::Index)
                || in_unit(written.start, crate::UnitKind::Heading)
            {
                continue;
            }
            let previous_end = taken.previous_end(written.start);
            let line_end = text[written.end..].find('\n').map_or(text.len(), |n| written.end + n);
            let limit = taken.next_start(written.end, text.len()).min(line_end);
            let tail = metadata::tail(text, written.end, limit, TailRules::default());
            if tail.pinpoints.is_empty() || taken.overlaps(&(written.start..tail.end)) {
                continue;
            }
            let name = text[written.clone()].to_owned();
            let mut citation = name_reference(
                text,
                &name,
                written.clone(),
                Authority::Case,
                "bare_case_pinpoint_reference",
                tail,
            );
            citation.signal = signal(text, previous_end, written.start);
            taken.push(
                citation
                    .signal
                    .as_ref()
                    .map_or(written.start, |signal| signal.start)..citation.full_span.end,
            );
            found.push(citation);
        }
        for captures in CASE_AT_PARA.captures_iter(text) {
            let Some(matched) = captures.name("case") else { continue };
            let Some(written) = trim_leading_case_signals(text, matched.start(), matched.end()) else {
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
                || in_unit(written.start, crate::UnitKind::Toc)
                || in_unit(written.start, crate::UnitKind::Index)
                || in_unit(written.start, crate::UnitKind::Heading)
            {
                continue;
            }
            let previous_end = taken.previous_end(written.start);
            let line_end = text[written.end..].find('\n').map_or(text.len(), |n| written.end + n);
            let limit = taken.next_start(written.end, text.len()).min(line_end);
            let tail = metadata::tail(text, written.end, limit, TailRules::default());
            if tail.pinpoints.is_empty() || taken.overlaps(&(written.start..tail.end)) {
                continue;
            }
            let mut citation = name_reference(
                text,
                candidate,
                written.clone(),
                Authority::Case,
                "bare_case_pinpoint_reference",
                tail,
            );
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
    // Bare "s 75 of the Act" / "Article 30 of the Treaty" / "s 14 of the amended Act" references
    // when the document cites at least one full enactment.
    if citations.iter().any(|c| c.form == Form::Full && c.authority.is_legislation()) {
        static BARE_ACT_PROV: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            legal_grammar::compile_rust_table_entry("ref.provision.bare-act").unwrap()
        });
        for captures in BARE_ACT_PROV.captures_iter(text) {
            let Some(whole) = captures.get(0) else { continue };
            let range = whole.start()..whole.end();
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
            if let Some(pin) = captures.name("pin") {
                if let Some((pins, _)) = metadata::pinpoint_group(text, pin.start(), pin.end(), false) {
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
            if INTERNAL_PROV_AFTER.is_match(after) {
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
static PRE_OF_LOCATOR: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
    Regex::new(
        r"(?:^|[^A-Za-z0-9])(?P<full>(?P<pin>(?:[Pp]reamble\s+(?:and|&)\s+)?(?:[Ss]ubsections?|[Ss]ubs?\.?|[Ss]ections?|[Ss]ecs?\.?|[Ss]s?\.?|[Aa]rticles?|[Aa]rts?\.?|[Pp]aragraphs?|[Pp]aras?\.?|[Rr]egulations?|[Rr]egs?\.?|[Rr]ules?|[Rr]r?\.?|[Cc]lauses?|[Cc]ls?\.?|[Ss]ch(?:edules?)?\.?|[Pp]arts?|[Pp]ts?\.?|[Cc]hapters?|[Cc]hs?\.?|¶¶?|§§?)\s*\d[0-9A-Za-z.:-]*(?:\([0-9A-Za-z.]+\))*(?:\s*(?:,|and|&|to|–|-)\s*(?:(?:[Ss]s?\.?|[Rr]r?\.?|[Aa]rts?\.?|[Pp]aras?\.?)\s*)?\d[0-9A-Za-z.:-]*(?:\([0-9A-Za-z.]+\))*)*|[Pp]reamble)\s+(?:of|to|under|du|des|de\s+la|de\s+l['’]|de)\s+(?:the\s+|la\s+|le\s+|l['’])?)$"
    ).expect("pre-of locator regex")
});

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
    for (name, after, allow_bare, defined_authority) in names {
        let ref_authority = defined_authority.unwrap_or(Authority::Unknown);
        let mut from = after;
        while let Some(offset) = text.get(from..).and_then(|rest| rest.find(name.as_str())) {
            let start = from + offset;
            let mut matched_end = start + name.len();
            if text.get(matched_end..).is_some_and(|rest| rest.starts_with(" case")) {
                matched_end += 5;
            }
            from = matched_end;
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
                r"\b(?P<name>(?P<acronym>[A-Z]{2,6})(?:\s+(?:Act|Code|Rules|Reg(?:ulation)?s?))?(?:\s+(?:18|19|20)\d{2})?)\b(?:,?\s+(?:at\s+)?(?:[Ss]ections?|[Ss]ecs?\.?|[Ss]s?\.?|[Aa]rticles?|[Aa]rts?\.?|[Rr]egulations?|[Rr]egs?\.?|§§?)\s*\d)"
            )
            .expect("abbreviated statute pinpoint regex")
        });
        static PRE_OF_STATUTE_ACRONYM: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"\b(?P<full>(?P<pin>\d{1,4}(?:\([0-9A-Za-z.]+\))+)\s+of\s+(?:the\s+)?(?P<acronym>[A-Z]{2,6}))\b"
            )
            .expect("pre-of statute acronym regex")
        });
        static AUTHOR_YEAR_PINPOINT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"\b(?P<cite>(?P<first>[A-Z][A-Za-z'’-]{2,})(?:\s+(?:and|&|et)\s+[A-Z][A-Za-z'’-]{2,}|\s+et\s+al\.?)?\s+(?:19|20)\d{2})(?:,\s*|\s+)at\s+(?:pp?\.?\s*)?\d{1,5}\b"
            )
            .expect("author year pinpoint regex")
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
        for range in scan_ranges {
            let Some(slice) = text.get(range.start..range.end) else { continue };
            for captures in ABBR_STATUTE_PINPOINT.captures_iter(slice) {
                let Some(whole) = captures.name("name") else { continue };
                let Some(acronym) = captures.name("acronym") else { continue };
                if is_non_statute_acronym(acronym.as_str()) {
                    continue;
                }
                let start = range.start + whole.start();
                let end = range.start + whole.end();
                if !crate::text::whole_words(text, start, end) || taken.overlaps(&(start..end)) {
                    continue;
                }
                let line_start = text[..start].rfind('\n').map_or(0, |n| n + 1);
                let line_end = text[end..].find('\n').map_or(text.len(), |n| end + n);
                if text[line_start..line_end].contains("....") {
                    continue;
                }
                let limit = taken.next_start(end, range.end).min(line_end);
                let tail = metadata::tail(text, end, limit, TailRules::default());
                if !is_stat_pin(&tail) || taken.overlaps(&(start..tail.end)) {
                    continue;
                }
                let citation = name_reference(
                    text,
                    &text[start..end],
                    start..end,
                    Authority::Statute,
                    "abbreviated_statute_reference",
                    tail,
                );
                taken.push(citation.full_span.start..citation.full_span.end);
                found.push(citation);
            }
            for captures in PRE_OF_STATUTE_ACRONYM.captures_iter(slice) {
                let Some(full) = captures.name("full") else { continue };
                let Some(pin) = captures.name("pin") else { continue };
                let Some(acronym) = captures.name("acronym") else { continue };
                if is_non_statute_acronym(acronym.as_str()) {
                    continue;
                }
                let start = range.start + full.start();
                let end = range.start + full.end();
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
                let p_start = range.start + pin.start();
                let p_end = range.start + pin.end();
                citation.pinpoints.push(Pinpoint {
                    kind: PinpointKind::Section,
                    span: span(text, p_start..p_end),
                    first: text[p_start..p_end].to_owned(),
                    last: None,
                });
                taken.push(start..end);
                found.push(citation);
            }
            for (rel_s, rel_e) in crate::reference_names::registry_title_matches(slice) {
                let start = range.start + rel_s;
                let end = range.start + rel_e;
                let title = &text[start..end];
                if title.split_whitespace().count() < 2 || taken.overlaps(&(start..end)) {
                    continue;
                }
                let line_end = text[end..].find('\n').map_or(text.len(), |n| end + n);
                let limit = taken.next_start(end, range.end).min(line_end);
                let tail = metadata::tail(text, end, limit, TailRules::default());
                if !is_stat_pin(&tail) || taken.overlaps(&(start..tail.end)) {
                    continue;
                }
                let citation = name_reference(
                    text,
                    title,
                    start..end,
                    Authority::Statute,
                    "short_form_reference",
                    tail,
                );
                taken.push(citation.full_span.start..citation.full_span.end);
                found.push(citation);
            }
            for captures in AUTHOR_YEAR_PINPOINT.captures_iter(slice) {
                let Some(cite) = captures.name("cite") else { continue };
                let Some(first) = captures.name("first") else { continue };
                let f = first.as_str().to_ascii_lowercase();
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
                let start = range.start + cite.start();
                let end = range.start + cite.end();
                if taken.overlaps(&(start..end)) {
                    continue;
                }
                let line_end = text[end..].find('\n').map_or(text.len(), |n| end + n);
                let limit = taken.next_start(end, range.end).min(line_end);
                let tail = metadata::tail(text, end, limit, TailRules::default());
                if tail.pinpoints.is_empty() || taken.overlaps(&(start..tail.end)) {
                    continue;
                }
                let citation = name_reference(
                    text,
                    cite.as_str(),
                    start..end,
                    Authority::Journal,
                    "author_year_reference",
                    tail,
                );
                taken.push(citation.full_span.start..citation.full_span.end);
                found.push(citation);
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
