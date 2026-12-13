//! Discover non-core references to authorities earlier in the text: bare case-name
//! references, defined short-form mentions, pre-`of` locators, footnote-opening
//! `At <pinpoint>` ibids, and bare section/article locators.

use super::style::{signal, span};
use super::{apply_tail, blank_citation, generic_party, CitationRanges, Hit};
use crate::metadata::{self, TailRules};
use crate::model::{Authority, Citation, Form, Pinpoint, PinpointKind};
use crate::text::javascript_whitespace;
use regex::Regex;

/// Shared tail-parsing + overlap-guard + citation-push helper for reference matchers.
#[allow(clippy::too_many_arguments)]
fn try_push_tail_reference(
    text: &str,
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
    let limit = taken
        .next_start(written.end, max_end)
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
    taken.push(
        citation
            .signal
            .as_ref()
            .map_or(start, |sig| sig.start)..citation.full_span.end,
    );
    found.push(citation);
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
    apply_tail(&mut citation, &mut tail);
    citation
}

/// A provision linked with "of" owns the title even when a comma and
/// another provision follow: "Article 6 of the Charter, Article 7 ...".
fn leading_provision(
    text: &str, name: Hit, authority: Authority, taken: &CitationRanges,
) -> Option<Citation> {
    if !authority.is_legislation() { return None; }
    let floor = taken.previous_end(name.start);
    let (pin, pins) = metadata::pre_of_locator(text, floor, name.start)?;
    let mut tail = metadata::Tail { end: name.end, ..Default::default() };
    tail.append_group(text, pin.start, pins, pin.end);
    let written = pin.start..name.end;
    Some(name_reference(text, name, written, authority, "pre_of_named_source", tail))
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
            | "SCC" | "SCRA" | "AIR" | "INSC" | "ECR" | "ECLI" | "CLR" | "ALR"
            | "FCR" | "FLR" | "WLR" | "MLJ" | "ALLER" | "EWCA" | "EWHC" | "UKSC"
            | "NSWSC" | "FCA"
    )
}

fn is_leading_case_signal(word: &str) -> bool {
    let w = word.trim_end_matches([',', '.']);
    [
        "see", "also", "compare", "contrast", "citing", "quoting", "following",
        "applying", "distinguishing", "per", "in", "as", "for", "but",
        "however", "thus", "here", "there", "indeed", "accordingly",
        "moreover", "similarly", "conversely", "consider", "under",
    ]
    .iter()
    .any(|s| w.eq_ignore_ascii_case(s))
}

fn has_disqualifying_case_word(name: &str) -> bool {
    const DISQUALIFYING: &[&str] = &[
        "justice", "chief", "judge", "judges", "justices", "lord", "lady",
        "sir", "madam", "dr", "prof", "plaintiff", "plaintiffs",
        "defendant", "defendants", "appellant", "appellants", "respondent",
        "respondents", "applicant", "applicants", "claimant", "claimants",
        "intervener", "interveners", "crown", "court", "courts",
        "tribunal", "tribunals", "board", "panel", "commission",
        "committee", "government", "minister", "parliament", "majority",
        "dissent", "note", "notes", "footnote", "footnotes", "section",
        "sections", "article", "articles", "chapter", "part", "table",
        "figure", "appendix", "schedule", "page", "pages", "para",
        "paras", "paragraph", "rule", "order", "report", "act", "code",
        "statute", "regulation", "regulations", "charter", "constitution",
        "convention", "treaty", "directive", "ordinance", "bylaw",
        "protocol", "agreement", "contract", "bill", "notice", "motion",
        "affidavit", "affidavits", "aeic", "brief", "exhibit", "record", "transcript",
        "evidence", "trial", "appeal", "review", "summary", "discussion",
        "submission", "submissions", "defence", "defense", "reply", "statement",
        "analysis", "introduction", "conclusion", "background", "facts",
        "issue", "issues", "reasons", "holding", "decision", "judgment",
        "ibid", "id", "supra", "infra", "above", "below", "op",
    ];
    name.split_whitespace().any(|raw| {
        let w = raw.trim_matches(|c: char| !c.is_alphabetic());
        DISQUALIFYING.iter().any(|d| w.eq_ignore_ascii_case(d))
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
    use aho_corasick::{AhoCorasick, AhoCorasickKind};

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
        let ac = AhoCorasick::builder().kind(Some(AhoCorasickKind::DFA))
            .build(patterns).expect("reference cues");
        (ac, owners)
    });
    let (ac, owners) = &*INDEX;
    let mut cues = ReferenceCues::default();
    for hit in ac.find_overlapping_iter(text) {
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
        if patterns.len() <= 3 || (patterns.len() <= 32 && text.len() <= 96 * 1024) {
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
        } else {
            let automaton = aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::NoncontiguousNFA))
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
    tier: crate::Tier,
) -> Vec<Citation> {
    let allow_safe = tier != crate::Tier::Safest;
    let allow_moderate = matches!(tier, crate::Tier::Moderate | crate::Tier::Aggressive);
    let allow_aggressive = tier == crate::Tier::Aggressive;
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
            .map_or_else(|| citation.written_start(), |signal| signal.start.min(citation.written_start()))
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
            for c in PERSON_TITLE.captures_iter(text) {
                if let Some(n) = c.name("name") {
                    set.insert(n.as_str().to_ascii_lowercase());
                }
            }
            for c in LITIGANT_APPOS.captures_iter(text) {
                if let Some(n) = c.name("name") {
                    set.insert(n.as_str().to_ascii_lowercase());
                }
            }
            set
        })
    };
    let mut found: Vec<Citation> = Vec::new();
    let mut matches: Vec<Hit> = Vec::new();
    for ((name, after, before, authority), starts) in names.into_iter().zip(occurrences.iter()) {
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
            if !crate::text::whole_words(text, start, end) || taken.overlaps(matched) {
                continue;
            }
            if authority.is_legislation() && continues_title(&name, &text[end..]) {
                continue;
            }
            // An inferred author in a secondary source cannot claim
            // the last word of a legislative title ("Basic Law, art 104").
            if !authority.is_legislation() && authority != Authority::Case
                && !name.contains(' ') && title_before_pin(text, end, taken.previous_end(start))
                    .is_some_and(|title| title.start < start)
            {
                continue;
            }
            let previous_end = taken.previous_end(start);
            if let Some(mut citation) = leading_provision(text, matched.clone(), authority, &taken) {
                citation.signal = signal(text, previous_end, citation.span.start);
                taken.push(citation.written_start()..citation.full_span.end);
                found.push(citation);
                continue;
            }
            let next_start = taken.next_start(end, text.len());
            let need_tail = is_full_case_style
                || is_titled_statute
                || allow_moderate
                || allow_aggressive
                || (previous_end > 0 && start.saturating_sub(previous_end) <= 16)
                || metadata::tail_can_have_pinpoint_or_paren(text, end, next_start);
            let line_end = if need_tail || is_titled_statute || allow_safe {
                text[end..].find('\n').map_or(text.len(), |n| end + n)
            } else {
                next_start
            };
            let limit = next_start.min(line_end);
            let mut tail = if need_tail {
                metadata::tail(text, end, limit, TailRules::default())
            } else {
                metadata::Tail { end, ..metadata::Tail::default() }
            };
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
            if authority == Authority::Case && tail.pinpoints.is_empty() {
                if let Some((pin, pins)) = metadata::pre_of_locator(text, previous_end, start) {
                    if !taken.overlaps(&(pin.start..end)) {
                        written = pin.start..end;
                        tail.append_group(text, pin.start, pins, pin.end);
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
                && (!conjoined || is_early)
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
            let mut citation = name_reference(text, matched.clone(), written.clone(), authority, reason, tail);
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
        static DASH_LEG_ANCHOR: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r"^(?P<kind>Act|Code|Regulation|Regulations|Rules|Ordinance|Charter|Constitution|Treaty|Convention|Directive)[ \t]*[-–—](?P<pin>[ \t]*(?:[Cc]lauses?|[Ss]ections?|[Ss]ubsections?|[Aa]rticles?|[Rr]ules?|[Rr]egulations?|[Ss]chedules?|[Pp]arts?|[Ss]s?\.?|[Aa]rts?\.?|[Rr]r?\.?|[Cc]ls?\.?)[ \t]*[0-9][0-9A-Za-z.:()-]*(?:[ \t]*(?:,|and|&|to|–|-)[ \t]*[0-9][0-9A-Za-z.:()-]*)*)"
            )
            .expect("dash legislation anchor regex")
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
        let cues = reference_cues(text);
        if cues.crown {
            for captures in R_V_PINPOINT.captures_iter(text) {
                let Some(m) = captures.name("case") else { continue };
                let written = m.start()..m.end();
                if taken.overlaps(&written) || is_non_body(written.start) {
                    continue;
                }
                try_push_tail_reference(
                    text,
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
        if cues.applicant {
            for m in R_PAREN_V.find_iter(text) {
                let written = m.start()..m.end();
                if taken.overlaps(&written) || is_non_body(written.start) {
                    continue;
                }
                let limit = taken.next_start(written.end, text.len());
                let tail = metadata::tail(text, written.end, limit, TailRules::default());
                let citation = name_reference(text, written.clone(), written, Authority::Case, "bare_jr_case_style", tail);
                taken.push(citation.full_span.start..citation.full_span.end);
                found.push(citation);
            }
        }
        // Walk backwards from a legislation keyword (`Act - s. 5`) up to 6 title words in O(1).
        let text_bytes = text.as_bytes();
        for trig in cues.legislation {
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
            let win_end = crate::text::line_window_end(text, e, 96);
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
            let title_start = line_start + super::walk_backwards_title(
                before,
                6,
                false,
                |w| {
                    w.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                        && w.chars().all(|c| c.is_ascii_alphabetic() || matches!(c, '\'' | '\u{2019}' | '&' | '-'))
                },
                |w| matches!(w, "of" | "the" | "for" | "and" | "&" | "in" | "on" | "to"),
            );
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
            let citation = name_reference(text, title_start..kind_end, full, auth, "dash_legislation_pinpoint", tail);
            taken.push(citation.full_span.start..citation.full_span.end);
            found.push(citation);
        }
        // Walk backwards from `at para` / `at [12]` up to 5 case-name words in O(1).
        for m in cues.pinpoints {
            let at_start = m.start() + 1;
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
            let cap = crate::text::window_end(text, at_start, 32);
            if !CASE_AT_PARA_ANCHOR.is_match(&text[at_start..cap]) {
                continue;
            }
            let line_start = text[..at_start].rfind('\n').map_or(0, |n| n + 1);
            let before = text[line_start..at_start].trim_end_matches([' ', '\t']);
            let end = line_start + before.len();
            let start = line_start + super::walk_backwards_title(
                before,
                5,
                false,
                |w| {
                    w.len() >= 3
                        && w.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                        && w.chars().all(|c| c.is_ascii_alphabetic() || matches!(c, '\'' | '\u{2019}' | '-'))
                },
                |w| matches!(w, "v" | "v." | "c" | "c." | "of" | "the" | "and" | "for" | "on" | "de" | "du" | "des" | "la" | "le"),
            );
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
    found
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
            let Some((pinpoints, span_end)) = metadata::note_at_locator(text, loc_start, note.end)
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
        && rest.as_bytes().get(..4).is_some_and(|year| {
            matches!(&year[..2], b"16" | b"17" | b"18" | b"19" | b"20")
                && year[2..].iter().all(u8::is_ascii_digit)
        })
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
    next.starts_with(char::is_uppercase)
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
        if matches!(word, "this" | "that" | "those" | "these" | "said" | "amended" | "principal"
            | "relevant" | "governing" | "applicable")
        {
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
        let year = word.len() == 4 && word.bytes().all(|b| b.is_ascii_digit()) && matches!(word.get(..2), Some("16"|"17"|"18"|"19"|"20"));
        if word.is_empty() || !(year || word.starts_with(char::is_uppercase)
            || i > 0 && matches!(word, "(Amendment)" | "(revised)" | "(Revised)"))
        {
            break;
        }
        if i == 0 && !linked {
            if !instrument_noun(word) && !known(word) { return None; }
            // "ss. 50, 18.2 Rule 398" starts a new provision at Rule.
            if PinpointKind::from_label(word).is_some()
                && rest.starts_with(|c: char| c.is_ascii_digit() || c == '(')
            {
                return None;
            }
        }
        end = offset + word.len();
        legislation |= instrument_noun(word) || i == 0 && known(word);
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
            // Only a comma directly on the title can introduce a year.
            // In “the Act”, the closing quote ends the reference.
            if legislation && token.strip_suffix(',') == Some(word) {
                if let Some(year) = rest.get(..4).filter(|year| year.bytes().all(|b| b.is_ascii_digit())
                    && matches!(year.get(..2), Some("17"|"18"|"19"|"20")) && !rest[4..].starts_with(char::is_alphanumeric))
                {
                    end = raw.len() - rest.len() + year.len();
                }
            }
            break;
        }
        if !linked || year && legislation { break; }
    }
    let title = &raw[..end];
    let acronym = (2..=6).contains(&end) && title.bytes().all(|b| b.is_ascii_uppercase())
        && (known(title) || !is_non_statute_acronym(title));
    if instrument_noun(title) {
        return Some((title, Authority::Statute, "bare_act_reference"));
    }
    let authority = if legislation || acronym { Authority::Statute } else if other { Authority::Unknown } else { return None; };
    Some((title, authority, "pre_of_named_source"))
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
    let (pins, phrase) = metadata::pinpoint_group(text, start, limit, false)?;
    let order_rule = pins[0].kind == PinpointKind::Order && pins.get(1).is_some_and(|p| p.kind == PinpointKind::Rule);
    let end = phrase.end;
    let suffix = &text[end..limit];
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
    let named = (suffix.len() > after.len()).then(|| provision_title(title, linked.is_some(), known)).flatten();
    let mut citation = if let Some((name, authority, reason)) = named {
        let name_start = limit - raw.len();
        let name_end = name_start + name.len();
        let mut c = blank_citation(text, Form::Reference, authority, start..name_end, reason);
        c.style = Some(span(text, name_start..name_end));
        if reason != "bare_act_reference" { c.short_name = Some(name.to_owned()); }
        c
    } else if let Some(title) = title_before_pin(text, start, taken.previous_end(start)) {
        let mut c = blank_citation(text, Form::Reference, Authority::Statute, title.start..end, "short_form_reference");
        c.style = Some(span(text, title.clone()));
        if !instrument_noun(&text[title.clone()]) {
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
        let previous = taken.previous_end(start);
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
        blank_citation(text, Form::Reference, Authority::Statute, start..end, "bare_provision_reference")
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
    let mut taken =
        CitationRanges::new(citations.iter().map(|citation| citation.written_start()..citation.full_span.end));
    let mut found = Vec::new();
    let mut standalone = Vec::new();
    let allow_pinless_mention = bare || !matches!(tier, crate::Tier::Safest | crate::Tier::Safe);
    if tier != crate::Tier::Safest && !defined.is_empty() {
        let names = defined
            .iter()
            .filter(|(name, _)| name.chars().count() >= 2 && name.chars().any(char::is_alphabetic))
            .collect::<Vec<_>>();
        let sf_occurrences = Occurrences::new(text, names.iter().map(|(name, ..)| name.as_str()));
        for ((name, definition), starts) in names.into_iter().zip(sf_occurrences.iter()) {
            let after = definition.after;
            let ref_authority = definition.authority.unwrap_or(Authority::Unknown);
            let explicit = definition.explicit_instrument.filter(|_| ref_authority.is_legislation()
                && (name.len() >= 3 && name.bytes().all(|b| b.is_ascii_uppercase())
                    && !is_non_statute_acronym(name) || is_titled_legislation_name(name)));
            let mut min_next = after;
            for matched in within(starts, name.len(), after..text.len()) {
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
                if continues_title(name, &text[matched_end..]) {
                    continue;
                }
                if instrument_noun(name) {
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
                if let Some(citation) = leading_provision(text, matched.clone(), ref_authority, &taken) {
                    taken.push(citation.full_span.start..citation.full_span.end);
                    found.push(citation);
                    continue;
                }
                let limit = taken.next_start(matched_end, text.len()).min(
                    crate::text::line_window_end(text, matched_end, text.len().saturating_sub(matched_end)),
                );
                let defined_here = explicit.is_some_and(|at| start >= at) && matched.end == matched_end;
                let pinless_kept = !defined_here && allow_pinless_mention && (bare || definition.distinctive);
                let mut cached_tail = (pinless_kept
                    || metadata::tail_can_have_pinpoint_or_paren(text, matched_end, limit))
                .then(|| {
                    let mut tail = metadata::tail(text, matched_end, limit, TailRules::default());
                    if tail.pinpoints.is_empty() {
                        if let Some((pinpoints, paren_end)) = tail
                            .parentheticals
                            .first()
                            .and_then(|part| metadata::parenthesized_pinpoints(text, part))
                        {
                            tail.pinpoints = pinpoints;
                            tail.end = tail.end.max(paren_end);
                        }
                    }
                    tail
                });
                if cached_tail.as_ref().is_some_and(|t| !t.pinpoints.is_empty()) {
                    let citation = name_reference(
                        text,
                        matched.clone(),
                        start..matched_end,
                        ref_authority,
                        "short_form_reference",
                        cached_tail.take().unwrap(),
                    );
                    taken.push(citation.full_span.start..citation.full_span.end);
                    found.push(citation);
                    continue;
                }
                if let Some((pin, pins)) = (!ref_authority.is_legislation())
                    .then(|| metadata::pre_of_locator(text, taken.previous_end(start), start)).flatten()
                {
                    if !taken.overlaps(&(pin.start..matched_end)) {
                        let mut tail = cached_tail.unwrap_or_else(|| {
                            metadata::tail(text, matched_end, limit, TailRules::default())
                        });
                        tail.append_group(text, pin.start, pins, pin.end);
                        let citation = name_reference(
                            text,
                            matched.clone(),
                            pin.start..matched_end,
                            ref_authority,
                            "short_form_reference",
                            tail,
                        );
                        taken.push(citation.full_span.start..citation.full_span.end);
                        found.push(citation);
                        continue;
                    }
                }
                if defined_here {
                    // "Article 10 ECHR" is one reference. Let the provision
                    // reader claim its name before emitting standalone uses.
                    standalone.push((matched, ref_authority));
                } else if pinless_kept {
                    let citation = name_reference(
                        text,
                        matched.clone(),
                        start..matched_end,
                        ref_authority,
                        "short_form_mention",
                        cached_tail.unwrap(),
                    );
                    taken.push(citation.full_span.start..citation.full_span.end);
                    found.push(citation);
                }
            }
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
        let mut leg_ends: Vec<_> = citations.iter().chain(&found)
            .filter(|c| c.authority.is_legislation())
            .map(|c| {
                let title = c.style.as_ref().unwrap_or(&c.span);
                let leading = c.fields.pin_cite.as_ref().is_some_and(|pin| pin.end <= title.start);
                (c.full_span.end.max(c.span.end), leading)
            })
            .collect();
        leg_ends.extend(standalone.iter().map(|(name, _)| (name.end, false)));
        leg_ends.sort_unstable();
        let notes = notes.unwrap_or_default();
        // A document with notes still has body references. Keep every
        // boundary so a title cannot run into a neighbouring note.
        let mut boundaries = Vec::with_capacity(2 + 2 * notes.len());
        boundaries.push(0);
        boundaries.extend(notes.iter().flat_map(|n| [n.start, n.end]));
        boundaries.push(text.len());
        boundaries.sort_unstable();
        boundaries.dedup();
        let is_stat_pin = |tail: &metadata::Tail| {
            tail.pinpoints.first().is_some_and(|p| {
                matches!(
                    p.kind,
                    PinpointKind::Section | PinpointKind::Subsection | PinpointKind::Article | PinpointKind::Rule
                )
            })
        };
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
                        | "TCGA" | "RHC" | "ECHR" | "GDPR" | "TRIPS" | "UNCITRAL" | "ICCPR" | "ICESCR" | "CEDAW"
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
            if notes.iter().any(|n| n.start <= pos && end <= n.end) {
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
        let mut latest_instrument = None;
        for pair in boundaries.windows(2) {
            let range = pair[0]..pair[1];
            let Some(slice) = text.get(range.clone()) else { continue };
            // One trigger scan serves both title-before-pin and pin-before-title
            // readings, including a list which repeats the section label.
            let cues: Vec<_> = metadata::PROVISION_CUE.find_iter(slice)
                .filter(|hit| {
                    // Allow a quotation opening with 'Article 6', not the
                    // possessive "s" in "Smith's 2014 work".
                    !(hit.as_str().starts_with(['s', 'S']) && slice[..hit.start()]
                        .strip_suffix(['\'', '\u{2019}', '\u{2018}', '\u{201f}'])
                        .is_some_and(|before| before.ends_with(char::is_alphanumeric)))
                        && !taken.overlaps(&(range.start + hit.start()..range.start + hit.end()))
                }).collect();
            if tier != crate::Tier::Safest {
            let mut abbr_prev = 0usize;
            for hit in &cues {
                let (trig_s, trig_e) = (hit.start(), hit.end());
                if hit.as_str().starts_with(')') { continue; }
                if trig_s < abbr_prev {
                    continue;
                }
                let w_start = crate::text::window_start(slice, trig_s, 40).max(abbr_prev);
                let w_end = crate::text::window_end(slice, trig_e, 12);
                let Some(captures) = ABBR_STATUTE_PINPOINT.captures(&slice[w_start..w_end]) else {
                    continue;
                };
                abbr_prev = w_start + captures.get(0).unwrap().end();
                let Some(whole) = captures.name("name") else { continue };
                let Some(acronym) = captures.name("acronym") else { continue };
                if is_non_statute_acronym(acronym.as_str()) {
                    continue;
                }
                let start = range.start + w_start + whole.start();
                let end = range.start + w_start + whole.end();
                // The abbreviation following a provision belongs to it
                // ("Article 3 TEU, Article 37 of the Charter").
                if text[..start].trim_end().ends_with(|c: char| c.is_ascii_digit() || c == ')') {
                    let at = cues.partition_point(|m| range.start + m.start() < start);
                    if at > 0 && metadata::pinpoint_group(text, range.start + cues[at - 1].start(), start, false)
                        .is_some_and(|(_, prior)| text[prior.end..start].trim().is_empty()) {
                        continue;
                    }
                }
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
            let mut pre_of_stat_prev = 0usize;
            for hit in &cues {
                let (trig_s, trig_e) = (hit.start(), hit.end());
                if !hit.as_str().starts_with(')') { continue; }
                if trig_s < pre_of_stat_prev {
                    continue;
                }
                let w_start = crate::text::window_start(slice, trig_s, 28).max(pre_of_stat_prev);
                let w_end = crate::text::window_end(slice, trig_e, 16);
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
                let name_start = range.start + w_start + acronym.start();
                let end = range.start + w_start + full.end();
                if continues_title(acronym.as_str(), &text[end..]) { continue; }
                let numeric = range.start + w_start + pin.start()..range.start + w_start + pin.end();
                // An explicit cue is read by the same provision grammar
                // as other titles. Only the label-free form is special here.
                if metadata::pre_of_locator(text, taken.previous_end(numeric.start), name_start).is_some() {
                    continue;
                }
                let start = range.start + w_start + full.start();
                let pins = vec![Pinpoint {
                    kind: PinpointKind::Section,
                    first: text[numeric.clone()].to_owned(),
                    span: span(text, numeric),
                    last: None,
                }];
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
                citation.style = Some(span(text, name_start..end));
                citation.short_name = Some(acronym.as_str().to_owned());
                citation.pinpoints = pins;
                taken.push(start..end);
                found.push(citation);
            }
            // `REGISTRY` is a large multi-jurisdiction statute-title DFA; scan only the 96-byte window before each cue.
            let mut reg_win_end = 0usize;
            for hit in &cues {
                if hit.as_str().starts_with(')') { continue; }
                let w_end = hit.start();
                if w_end <= reg_win_end {
                    continue;
                }
                // `try_push_tail_reference` requires a pinpoint immediately following the title;
                // skip the expensive 8.4k-title DFA when no title-ending token precedes this cue.
                let before_raw = slice[crate::text::window_start(slice, w_end, 24).max(reg_win_end)..w_end].trim_end();
                let before_cue = before_raw.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
                let raw_prev = before_cue
                    .rsplit(|c: char| !c.is_ascii_alphanumeric())
                    .next()
                    .unwrap_or("");
                if raw_prev.is_empty()
                    || (!before_raw.ends_with(')') && raw_prev.as_bytes()[0].is_ascii_lowercase())
                {
                    continue;
                }
                let prev_word = raw_prev.to_ascii_lowercase();
                if matches!(
                    prev_word.as_str(),
                    "the" | "of" | "in" | "to" | "for" | "with" | "by" | "from" | "on"
                        | "at" | "this" | "that" | "these" | "those" | "such" | "a" | "an"
                        | "and" | "or" | "under" | "pursuant" | "section" | "subsection"
                        | "article" | "rule" | "clause" | "paragraph" | "part"
                ) {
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
            }
            for cue in cues {
                if cue.as_str().starts_with(')') { continue; }
                let start = range.start + cue.start();
                if taken.overlaps(&(start..range.start + cue.end())) { continue; }
                let before = leg_ends.partition_point(|&(end, _)| end <= start);
                let previous = leg_ends[..before].last().copied();
                let nearby = previous.is_some_and(|(end, _)| start - end <= 2_500)
                    || latest_instrument.is_some_and(|end| start.saturating_sub(end) <= 2_500);
                let allow_bare = tier != crate::Tier::Safest && nearby;
                let leading = previous.and_then(|(end, leading)| leading.then_some(end));
                if let Some(citation) = provision_reference(text, start..range.end, &taken, allow_bare, latest_instrument.max(leading), &is_known_statute_acronym) {
                    if citation.style.is_some() && citation.authority.is_legislation() {
                        latest_instrument = Some(citation.full_span.end);
                    }
                    taken.push(citation.full_span.start..citation.full_span.end);
                    found.push(citation);
                }
            }
        }
    }
    for (name, authority) in standalone {
        if taken.overlaps(&name) { continue; }
        taken.push(name.clone());
        found.push(name_reference(
            text, name.clone(), name, authority, "defined_instrument_reference", metadata::Tail::default(),
        ));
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
    if let Some(title) = name.as_deref() {
        if let Some(offset) = words.rfind(title) {
            citation.style = Some(span(text, written.start + offset..written.start + offset + title.len()));
        }
    }
    if let Some((pins, _)) = metadata::pinpoint_group(text, written.start, written.end, false) {
        citation.pinpoints = pins;
        citation.short_name = name;
        return citation;
    }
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
