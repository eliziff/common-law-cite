//! Match citation forms declared by the grammar corpus and reconcile overlapping spans.

mod index;
use index::{
    TRIG_DOCKET, TRIG_COMMONWEALTH_DOCKET, TRIG_AUTHOR_YEAR,
    TRIG_LAW_REFORM, TRIG_PARL_PAPER, TRIG_ENCYCLOPEDIA, TRIG_DICTIONARY, TRIG_MY_STATUTE,
    TRIG_CIVIL_COURT, TRIG_CA_SEC, TRIG_CA_RULES,
    TREATY_LITERALS, TRIG_ACT_NO, TRIG_BB_JOUR, TRIG_BOOK, TRIG_CHICAGO_NO, TRIG_DATABASE,
    TRIG_ED_YR, TRIG_INTL, TRIG_JOURNAL, TRIG_PUB, TRIG_QUOTE, TRIG_RSC_YEARLESS, TRIG_SUBSIDIARY,
    TRIG_INSTRUMENT, TRIG_TREATY, TRIG_UNREP_WORD, TRIG_US_CODE, TRIG_US_LEGISLATIVE, TRIG_US_RULE,
};

use super::{
    case_style_start_above, matched_style_above, statute_style_start_above, work_style_start_above,
    Anchor, CaseFloors, Hit, StyledFloors, ACCESS_DATE, AUTHORED_WORK, CHARTER,
    JOURNAL_PATTERN, LINK_LEAD, ONLINE_SOURCE, QUOTED_WORK,
};
use crate::metadata;
use crate::model::Authority;
use crate::prefilter::{backtracking, linear};
use crate::text::javascript_whitespace;
use crate::CitationStyle;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use std::cell::OnceCell;
use std::sync::{LazyLock, OnceLock};

#[inline]
fn is_4digit_year(s: &[u8]) -> bool {
    s.len() >= 4
        && ((s[0] == b'1' && (b'6'..=b'9').contains(&s[1])) || (s[0] == b'2' && s[1] == b'0'))
        && s[2].is_ascii_digit()
        && s[3].is_ascii_digit()
}

/// Only an instrument word followed by a year, jurisdiction or definition
/// needs the title grammars. Its position comes from the shared form scan.
fn instrument_windows(value: &str, words: &[(usize, usize)]) -> Vec<Hit> {
    let bytes = value.as_bytes();
    let mut hits = Vec::new();
    for &(s, e) in words {
        if (s > 0 && (bytes[s - 1].is_ascii_alphanumeric() || bytes[s - 1] == b'_'))
            || (e < bytes.len() && (bytes[e].is_ascii_alphanumeric() || bytes[e] == b'_'))
        {
            continue;
        }
        let max_end = (e + 96).min(bytes.len());
        let line_end = bytes[e..max_end].iter().position(|&b| b == b'\n').map_or(max_end, |n| e + n);
        let tail = &bytes[e..line_end];
        let mut found_end = None;
        for (k, &b) in tail.iter().enumerate() {
            if is_4digit_year(&tail[k..]) {
                found_end = Some(e + k + 4);
                break;
            }
            if matches!(b, b'[' | b'(') && tail.get(k + 1).is_some_and(|c| c.is_ascii_uppercase() || matches!(c, b'h' | b't' | b'"' | b'\'' | 0xe2)) {
                let close = if b == b'(' { b')' } else { b']' };
                found_end = tail[k + 1..].iter().position(|&c| c == close).map(|p| e + k + 2 + p);
                if found_end.is_some() { break; }
            }
        }
        if let Some(end) = found_end {
            hits.push(s..end);
        }
    }
    hits
}

/// A family and the reason that names it: (case, "reporter_grammar"). A family is the authority its core is styled
/// and claimed as ([`crate::classify::Reading::family`]).
pub(super) type Family = (Authority, &'static str);

/// Runtime fields for a grammar corpus entry. Compile its matcher on first use.
struct CitationForm {
    id: &'static str,
    authority: Authority,
    source: &'static legal_grammar::SourceForm,
    guides: Vec<CitationStyle>,
    grammar: OnceLock<Grammar>,
}

enum Grammar {
    Linear(CompiledEcmascriptGrammar),
    Backtracking(CompiledGrammar),
}

impl CitationForm {
    fn grammar(&'static self) -> &'static Grammar {
        self.grammar.get_or_init(|| {
            if self.source.linear {
                Grammar::Linear(linear(self.id))
            } else if let Ok(re) = legal_grammar::compile_ecmascript_table_entry(self.id) {
                Grammar::Linear(re)
            } else {
                Grammar::Backtracking(backtracking(self.id))
            }
        })
    }

    /// Read named fields only for forms whose readers consume them.
    fn matches(&'static self, text: &str) -> Vec<(Hit, Vec<(&'static str, Hit)>)> {
        match self.grammar() {
            Grammar::Linear(grammar) if !self.source.captures => grammar.find_iter(text).map(|found| (found.range(), Vec::new())).collect(),
            Grammar::Linear(grammar) => grammar.captures_iter(text).map(|captures| {
                let range = captures.get(0).unwrap().range();
                let mut named = Vec::with_capacity(8);
                for name in grammar.capture_names().flatten() {
                    if let Some(group) = captures.name(name) {
                        named.push((name, group.range()));
                    }
                }
                (range, named)
            }).collect(),
            Grammar::Backtracking(grammar) if !self.source.captures => grammar.find_iter(text).flatten().map(|found| (found.range(), Vec::new())).collect(),
            Grammar::Backtracking(grammar) => grammar.captures_iter(text).flatten().map(|captures| (captures.get(0).unwrap().range(),
                grammar.capture_names().flatten().filter_map(|name| captures.name(name).map(|group| (name, group.range()))).collect()))
                .collect(),
        }
    }
}

static FORMS: LazyLock<Vec<CitationForm>> = LazyLock::new(|| {
    fn named<T: serde::de::DeserializeOwned>(name: &str) -> T {
        serde_json::from_value(name.into()).unwrap_or_else(|error| panic!("citation form {name}: {error}"))
    }
    legal_grammar::load_tables().expect("grammar corpus").values().filter_map(|table| {
        let form = table.entry.source.as_ref()?;
        Some(CitationForm {
            id: &table.entry.id, authority: named(&form.authority), source: form,
            guides: form.guides.iter().map(|guide| named(guide)).collect(),
            grammar: OnceLock::new(),
        })
    }).collect()
});

/// Classify an already recognized form without compiling its matcher.
pub(crate) fn form_for_reason(reason: &str) -> Option<(&'static str, Authority, bool)> {
    let form = FORMS.iter().find(|form| form.source.reason == reason)?;
    Some((&form.source.reason, form.authority, form.source.relaxed))
}

fn grammar_for(id: &str) -> &'static Grammar {
    FORMS.iter().find(|form| form.id == id).unwrap_or_else(|| panic!("no citation form {id}")).grammar()
}

pub(super) fn backtracking_form(id: &str) -> &'static CompiledGrammar {
    match grammar_for(id) {
        Grammar::Backtracking(grammar) => grammar,
        Grammar::Linear(_) => panic!("{id} is read linearly"),
    }
}

/// A linear citation form's grammar, which classification reads cores by too.
pub(crate) fn linear_form(id: &str) -> &'static CompiledEcmascriptGrammar {
    match grammar_for(id) {
        Grammar::Linear(grammar) => grammar,
        Grammar::Backtracking(_) => panic!("{id} is read backtracking"),
    }
}

/// What a name before a citation is not: a letterhead's or counsel block's contact line (a
/// telephone or fax number with its label, "Tel: 613.288.0149", "T: (613) 241-6789"; an address
/// with a suite or a postal code, "Suite 1200 Toronto, Ontario M5G 1Z8") or a lone label ("French:").
pub(super) fn contact_line(text: &str) -> bool {
    // A label alone ("French:", "URL:") names the link after it, not a work.
    let trimmed = text.trim();
    if trimmed.is_empty() { return false; }
    if trimmed.ends_with(':') && !trimmed[..trimmed.len() - 1].contains(char::is_whitespace) { return true; }
    // Postal codes, suite numbers, and phone/fax labels all require at least one ASCII digit.
    if !trimmed.bytes().any(|b| b.is_ascii_digit()) { return false; }
    // An address: a suite and a Canadian postal code ("Suite 1200 Toronto, Ontario M5G 1Z8").
    let postal = if trimmed.is_ascii() {
        trimmed.as_bytes().windows(7).any(|code| {
            code[0].is_ascii_uppercase()
                && code[1].is_ascii_digit()
                && code[2].is_ascii_uppercase()
                && code[3] == b' '
                && code[4].is_ascii_digit()
                && code[5].is_ascii_uppercase()
                && code[6].is_ascii_digit()
        })
    } else {
        let characters = trimmed.chars().collect::<Vec<_>>();
        characters.windows(7).any(|code| {
            code[0].is_ascii_uppercase()
                && code[1].is_ascii_digit()
                && code[2].is_ascii_uppercase()
                && code[3] == ' '
                && code[4].is_ascii_digit()
                && code[5].is_ascii_uppercase()
                && code[6].is_ascii_digit()
        })
    };
    let mut prev_word = "";
    let has_suite = trimmed.split_whitespace().any(|word| {
        let hit = prev_word == "Suite" && word.starts_with(|c: char| c.is_ascii_digit());
        prev_word = word;
        hit
    });
    if postal || has_suite { return true; }
    const LABELS: [&str; 6] = ["Tel", "Telephone", "Phone", "Fax", "Facsimile", "Ph"];
    text.match_indices(|character: char| character.is_ascii_uppercase()).any(|(at, _)| {
        let word = text[at..].split(|character: char| !character.is_ascii_alphabetic()).next().unwrap_or("");
        let rest = &text[at + word.len()..];
        // A single letter is a label only with its colon ("T: (613) 241-6789").
        let number = if word.len() == 1 { rest.strip_prefix(": ") } else {
            Some(rest.trim_start_matches(['.', ':', ' '])).filter(|number| number.len() < rest.len())
        };
        (LABELS.contains(&word) || word == "T" || word == "F")
            && !text[..at].chars().next_back().is_some_and(char::is_alphanumeric)
            && number.is_some_and(|number| number.starts_with(|character: char| character.is_ascii_digit() || character == '('))
    })
}

/// One of each run of overlapping hits: the earliest, the longest of those that start there, the first of those as long.
pub(super) fn resolve<T>(mut found: Vec<T>, span: impl Fn(&T) -> &Hit) -> Vec<T> {
    found.sort_by(|left, right| span(left).start.cmp(&span(right).start).then_with(|| span(right).end.cmp(&span(left).end)));
    let mut resolved: Vec<T> = Vec::new();
    for hit in found {
        if !resolved.last().is_some_and(|previous| span(&hit).start < span(previous).end) { resolved.push(hit); }
    }
    resolved
}

/// Whether a form holds the case citation it opens with or contains: an article, a treaty series block, a gazette page.
pub(super) fn holds_case(reason: &str) -> bool {
    matches!(reason, "article_grammar" | "treaty_grammar" | "securities_grammar")
}

pub(super) fn has_closing_quote_before(before: &str) -> bool {
    matches!(before.trim_end().chars().next_back(), Some('\u{201d}' | '"' | '\u{00bb}' | '\u{2019}' | '\''))
}

fn has_trailing_pinpoint(after: &str) -> bool {
    let rest = after.trim_start_matches([' ', '\t', ',']);
    let after_kw = if let Some(s) = rest.strip_prefix("pp.")
        .or_else(|| rest.strip_prefix("p."))
        .or_else(|| rest.strip_prefix("para."))
        .or_else(|| rest.strip_prefix('§'))
    {
        s
    } else if let Some(s) = rest.strip_prefix("at").or_else(|| rest.strip_prefix("para")) {
        if !s.starts_with([' ', '\t', '\u{00a0}']) { return false; }
        s
    } else {
        return false;
    };
    let trim_kw = after_kw.trim_start_matches([' ', '\t', '\u{00a0}']);
    trim_kw.starts_with(|c: char| c.is_ascii_digit()) || trim_kw.starts_with("XXX")
}

fn follows_online(after: &str) -> bool {
    let bytes = after.as_bytes();
    let end = bytes.iter().take(64).position(|&b| b == b';' || b == b'\n').unwrap_or(bytes.len().min(64));
    bytes[..end].windows(8).any(|w| {
        w.eq_ignore_ascii_case(b", online")
            || w.eq_ignore_ascii_case(b" online:")
            || w.eq_ignore_ascii_case(b" online ")
    })
}

fn merge_windows(mut windows: Vec<Hit>) -> Vec<Hit> {
    windows.sort_unstable_by_key(|w| w.start);
    windows.dedup_by(|next, current| {
        if next.start > current.end { return false; }
        current.end = current.end.max(next.end);
        true
    });
    windows
}

fn title_year_follows(after: &str) -> bool {
    let after = after.strip_prefix(',').unwrap_or(after);
    let trimmed = after.trim_start();
    if trimmed.len() == after.len() {
        return false;
    }
    let after_of = if let Some(rest) = trimmed.strip_prefix("of") {
        let r = rest.trim_start();
        if r.len() < rest.len() { r } else { trimmed }
    } else {
        trimmed
    };
    let b = after_of.as_bytes();
    is_4digit_year(b) && after_of[4..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_')
}

/// Merge sorted-or-unsorted windows and run `form.matches` once per merged window.
fn run_windowed(
    value: &str,
    form: &'static CitationForm,
    windows: Vec<Hit>,
    keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool,
) -> Vec<(Hit, Vec<(&'static str, Hit)>)> {
    if windows.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for w in merge_windows(windows) {
        for (mut hit, mut gs) in form.matches(&value[w.start..w.end]) {
            hit.start += w.start;
            hit.end += w.start;
            for (_, g) in &mut gs {
                g.start += w.start;
                g.end += w.start;
            }
            if keep(&hit, &gs) {
                out.push((hit, gs));
            }
        }
    }
    out
}

#[inline]
fn char_window(value: &str, start: usize, end: usize, pre: usize, post: usize) -> Hit {
    crate::text::window_start(value, start, pre)..crate::text::window_end(value, end, post)
}

enum Window {
    Line(usize, usize),
    Text(usize, usize),
}

fn scan_trig_regex(
    value: &str,
    hits: &[(usize, usize)],
    re: &regex::Regex,
    window: Window,
    family: Family,
    mut accept: impl FnMut(usize, &str) -> bool,
    found: &mut Vec<Anchor>,
) {
    let mut prev_end = 0usize;
    for &(m_start, m_end) in hits {
        if m_start < prev_end {
            continue;
        }
        let span = match window {
            Window::Line(pre, post) => crate::text::line_window_start(value, m_start, pre)
                ..crate::text::line_window_end(value, m_end, post),
            Window::Text(pre, post) => char_window(value, m_start, m_end, pre, post),
        };
        let w_start = span.start.max(prev_end);
        let w_end = span.end;
        if let Some(hit) = re.find(&value[w_start..w_end]) {
            let s = w_start + hit.start();
            let e = w_start + hit.end();
            if accept(s, &value[s..e]) {
                prev_end = e;
                found.push(Anchor::new(s..e, family));
            }
        }
    }
}

fn scan_dfa_regex(
    value: &str,
    ac: &aho_corasick::AhoCorasick,
    re: &regex::Regex,
    window: Window,
    family: Family,
    accept: impl FnMut(usize, &str) -> bool,
    found: &mut Vec<Anchor>,
) {
    let mut iter = ac.find_iter(value).peekable();
    if iter.peek().is_none() {
        return;
    }
    let hits: Vec<(usize, usize)> = iter.map(|m| (m.start(), m.end())).collect();
    scan_trig_regex(value, &hits, re, window, family, accept, found);
}

fn dfa_prefilter(needles: &[&str]) -> aho_corasick::AhoCorasick {
    aho_corasick::AhoCorasick::builder()
        .kind(Some(aho_corasick::AhoCorasickKind::DFA))
        .build(needles)
        .expect("prefilter DFA")
}

fn dfa_window_spec(id: &str) -> Option<(&'static aho_corasick::AhoCorasick, usize, usize)> {
    match id {
        "cite.secondary.manuscript" => {
            static PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                dfa_prefilter(&["forthcoming", "Forthcoming", "unpublished", "Unpublished"])
            });
            Some((&PRE, 120, 16))
        }
        "cite.foreign.us-code" => {
            static PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                dfa_prefilter(&["§", "Stat", "Pub L", "PubL", "Fed Reg", "USC", "CFR", "Acts ", "Laws "])
            });
            Some((&PRE, 140, 96))
        }
        "cite.ca.court-file" => {
            static PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                dfa_prefilter(&[
                    "Court File", "Court file", "Action No", "Action Number", "Appeal No", "Appeal Number",
                    "File No", "File Number", "file No", "Bankruptcy Estate", "AUC ", "AER ", "EUB ",
                    "NEB ", "CER ", "OEB ", "BCUC ", "CRTC ", "SOQUIJ ", "CV-", "CT-", "T-", "A-",
                    "IMM-", "Order F", "Order P", "Justice ", "Decision No",
                ])
            });
            Some((&PRE, 64, 120))
        }
        "cite.foreign.us-constitution" => {
            static PRE: LazyLock<aho_corasick::AhoCorasick> =
                LazyLock::new(|| dfa_prefilter(&["Const"]));
            Some((&PRE, 24, 72))
        }
        "cite.us.state-codes" => {
            static PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                dfa_prefilter(&[
                    "ILCS", "NRS", "ORS", "RCW", "KRS", "MCL", "WAC", "OAR", "OAC", "CPLR",
                    "K.S.A.", "N.J.S.A.", "N.J.A.C.", "T.C.A.", "AS ", "AS\t", "AS\n",
                    "AAC", "VAC", "L.P.R.A.", "La.",
                ])
            });
            Some((&PRE, 16, 64))
        }
        _ => None,
    }
}

fn form_prefilter_matches(id: &str, value: &str) -> bool {
    match id {
        "cite.secondary.coursepack" => {
            static PRE: LazyLock<aho_corasick::AhoCorasick> =
                LazyLock::new(|| dfa_prefilter(&["Coursepack", "coursepack", "Faculty", "Facult"]));
            PRE.is_match(value)
        }
        "cite.parliamentary.record" => {
            static PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                dfa_prefilter(&[
                    "Journals", "Order Paper", "Notice Paper", "Feuilleton",
                    "Votes and Proceedings", "s-verbaux", "Sessional Paper",
                    "Official Report of Debates", "Journal des",
                ])
            });
            PRE.is_match(value)
        }
        "cite.parliamentary.commonwealth" => {
            static PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                dfa_prefilter(&[
                    "HC ", "HL ", "Parliamentary Debates", "NZPD",
                    "(Cm ", "(Cmnd ", "(Cmd ", "(Cd ",
                ])
            });
            PRE.is_match(value)
        }
        "cite.foreign.french-instrument" => {
            static PRE: LazyLock<aho_corasick::AhoCorasick> =
                LazyLock::new(|| dfa_prefilter(&["Loi ", "Ordonnance ", "cret ", "Arr"]));
            PRE.is_match(value)
        }
        "cite.secondary.paper" => {
            static PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                dfa_prefilter(&[
                    "Working Paper", "Working paper", "Research Paper", "Research paper",
                    "Discussion Paper", "Discussion paper", "Occasional Paper", "Occasional paper",
                    "Issues Brief", "Issues brief", "Policy Brief", "Policy brief", "Staff Study",
                    "delivered at", "delivered to", "delivered for", "delivered before",
                    "presented at", "presented to", "presented for", "presented before",
                    "given at", "given to", "given for", "given before",
                    "prepared at", "prepared to", "prepared for", "prepared before",
                ])
            });
            PRE.is_match(value)
        }
        "cite.journal.bracket-year" => {
            static PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                dfa_prefilter(&["] RTD", "] D", "] JCP", "] Gaz", "] Rev", "] RDI", "] LPA"])
            });
            PRE.is_match(value)
        }
        "cite.foreign.commonwealth-parliament" => {
            static PRE: LazyLock<regex::Regex> = LazyLock::new(|| {
                regex::Regex::new(
                    r"(?-u:\b)(?:Parliamentary\s+Debates|Hansard|Parl(?:iamentary)?\s+Paper\s+No|H[CL]\s+Deb|Ministerial\s+Document\s+Service|B\d{1,3}-(?:1[6-9]|20)\d{2}\b)"
                ).expect("foreign cw parliament prefilter")
            });
            PRE.is_match(value)
        }
        "cite.secondary.intellectual-property" => {
            static PRE: LazyLock<regex::Regex> = LazyLock::new(|| {
                regex::Regex::new(
                    r"(?-u:\b)(?:Patent\s+|(?:Can|USA|US|UK|EU)\s+(?:No\s+)?(?:TMA)?\d{5}|USA\s+[A-Za-z]{2,4}\d{6})"
                ).expect("ip prefilter")
            });
            PRE.is_match(value)
        }
        "cite.secondary.report" => {
            static PRE: LazyLock<regex::Regex> = LazyLock::new(|| {
                regex::Regex::new(
                    r#"(?-u:\b)(?:Report\s+\(|Project\s+No\s+\d|Gazette\s+(?:1[6-9]|20)\d{2}|Hansard,)|[”"],\s*(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)"#
                ).expect("secondary report prefilter")
            });
            PRE.is_match(value)
        }
        _ => true,
    }
}

#[inline]
fn to_windows(value: &str, spans: &[(usize, usize)], pre: usize, post: usize) -> Vec<Hit> {
    spans.iter().map(|&(s, e)| char_window(value, s, e, pre, post)).collect()
}

pub(super) fn form_anchors(
    value: &str,
    cores: &[Anchor],
    styles: Option<&[CitationStyle]>,
    include_relaxed: bool,
    jurisdictions: Option<&[String]>,
    tier: crate::Tier,
) -> Vec<Anchor> {
    let mut found = Vec::new();
    static FORM_TIMING: OnceLock<bool> = OnceLock::new();
    let time_forms = *FORM_TIMING.get_or_init(|| std::env::var_os("LEGALPDF_FORM_TIMING").is_some());
    let t_screen = time_forms.then(std::time::Instant::now);
    let moderate = matches!(tier, crate::Tier::Moderate | crate::Tier::Aggressive);
    let (trig_hits, candidates) = index::scan(value, moderate);
    if let Some(t0) = t_screen {
        crate::prof::record_form("form triggers", t0.elapsed().as_nanos() as u64);
    }
    let floors = CaseFloors::new(value);
    let styled = StyledFloors::new(value);
    // Exclude cases from the spans and work titles of forms that cannot contain them.
    let cases = OnceCell::new();
    let case_ranges = || cases.get_or_init(|| super::CitationRanges::new(
        cores.iter().filter(|core| core.is_case()).map(|core| core.span.clone())
    ));
    let in_case = |at: usize| case_ranges().overlaps(&(at..at + 1));
    let overlaps_case = |start, end| case_ranges().overlaps(&(start..end));
    let has_work_prefix = |start: usize, allow_authored: bool, allow_quoted: bool| -> bool {
        let floor = styled.floor(super::style::work_prefix_end(value, start));
        let authored = if allow_authored {
            matched_style_above(&*AUTHORED_WORK, "work", value, start, floor)
        } else {
            start
        };
        let (work_start, from_quoted) = if authored < start {
            (authored, false)
        } else if allow_quoted {
            (matched_style_above(&*QUOTED_WORK, "work", value, start, floor), true)
        } else {
            return false;
        };
        if work_start == start || overlaps_case(work_start, start) {
            return false;
        }
        let style_start = if from_quoted
            || !value[work_start..start].contains(['"', '\u{201c}', '\u{201d}', '\u{00ab}', '\u{00bb}', '\'', '\u{2018}', '\u{2019}'])
        {
            work_start
        } else {
            work_style_start_above(value, start, floor)
        };
        value[style_start..start].chars().filter(|c| c.is_alphabetic()).nth(1).is_some()
    };
    let instruments = instrument_windows(value, &trig_hits[TRIG_INSTRUMENT]);
    // Single pass for closing-quote + parenthetical windows shared by `dated`, `news`, and `periodical`.
    // Tuple: `(quote_start, is_single_quote, immediate_paren, window_end)`.
    let quote_paren_hits: OnceCell<Vec<(usize, bool, bool, usize)>> = OnceCell::new();
    for form in candidates {
        if (form.source.relaxed && !include_relaxed)
            || (!form.source.jurisdictions.is_empty()
                && !form.source.jurisdictions.iter().any(|code| crate::listed(jurisdictions, Some(code))))
            || !tier.allows_form_reason(&form.source.reason)
            || (!form.guides.is_empty()
                && styles.is_some_and(|styles| !styles.iter().any(|style| form.guides.contains(style))))
        {
            continue;
        }
        let t_form = time_forms.then(std::time::Instant::now);
        let reason = form.source.reason.as_str();
        // What a form's own words leave unread: each filter is pure, so each is asked where its form is found.
        let keep = |hit: &Hit, groups: &[(&str, Hit)]| {
            let (start, matched) = (hit.start, &value[hit.clone()]);
            let read = |name: &str| groups.iter().any(|(group, _)| *group == name);
            let reason_ok = match reason {
                // Most year/court pairs already belong to a numbered neutral citation.
                "unreported_grammar" => !in_case(start)
                    && case_style_start_above(value, start, floors.paragraph_floor(start)) != start,
                // Philippine Commonwealth Acts (`C.A. No. 650`) do not carry an `of YYYY` docket suffix.
                "ph_statute_grammar" => !(matched.starts_with("C.A.")
                    && value[hit.end..].trim_start().strip_prefix("of").is_some_and(|rest| {
                        let r = rest.trim_start();
                        r.len() >= 4
                            && r.as_bytes()[..4].iter().all(u8::is_ascii_digit)
                            && (r.starts_with("19") || r.starts_with("20"))
                    })),
                // A revised volume and year without a chapter ("RSA 2000") cites nothing unless an Act's title leads it
                // ("Companies' Creditors Arrangement Act, R.S.C. 1985") or it is cited for its appendix ("RSC 1985, App II, No 5").
                "ca_statute_grammar" => !(read("series") && !read("chapter") && !read("schedule_label"))
                    || value[hit.end..].trim_start_matches([',', ' ']).starts_with("App")
                    || statute_style_start_above(value, start, floors.paragraph_floor(start)) != start,
                // A command paper's number and year ("(Cm 3782, 1997)") are its parliamentary series, not an imprint. A
                // court/date tail is no publisher's imprint, and an authored work cannot claim a case core as its title.
                "book_grammar" => !crate::classify::is_command_paper(matched)
                    && !ACCESS_DATE.is_match_screened(matched)
                    && (![
                        "publisher_imprint", "city_comma_imprint", "oscola_imprint", "aglc_imprint",
                        "collection_year", "bare_ed_imprint", "bb_book_imprint", "year_press_imprint",
                    ].into_iter().any(read) || {
                        let court_date_ok = {
                            let pre_window = &value[crate::text::window_start(value, start, 120)..start];
                            !looks_like_court_date_imprint(matched, pre_window)
                        };
                        court_date_ok && {
                            let allow_quoted = ["publisher_imprint", "collection_year", "city_comma_imprint", "bare_ed_imprint", "bb_book_imprint", "year_press_imprint"]
                                .into_iter().any(read);
                            has_work_prefix(start, true, allow_quoted)
                        }
                    }),
                // The Charter's name before its enacting instrument styles that citation; it is no other.
                "constitution_name_grammar" => !CHARTER.captures(&value[start..]).is_some_and(|captures|
                    captures.name("title").is_some_and(|title| title.start() == 0) && captures.name("source").is_some()),
                // A file number in parentheses identifies the proceeding a sentence speaks of ("the class proceeding
                // (Court File No. T-402-19) was filed"), and so does one a sentence names after a word of its prose ("a
                // Notice of Discontinuance with the Court of Appeal for Court File No. A-290-21"); neither cites a decision.
                "court_file_grammar" => !(value[..start].ends_with('(') && value[hit.end..].starts_with(')'))
                    && (!matched.starts_with("Court") || !value[..start].strip_suffix(' ').is_some_and(|before| {
                        let word = &before[before.char_indices().rev().find(|(_, c)| !c.is_alphabetic())
                            .map_or(0, |(at, c)| at + c.len_utf8())..];
                        !word.is_empty() && word.chars().all(char::is_lowercase)
                            && before.len() > word.len() && before[..before.len() - word.len()].ends_with(' ')
                    })),
                "book_edition_grammar" => value[work_style_start_above(value, start, styled.floor(start))..start]
                    .chars().any(char::is_alphabetic),
                "news_grammar" => {
                    let prefix = value[..start].trim_end();
                    let plural_possessive = (prefix.ends_with('\u{2019}') || prefix.ends_with('\''))
                        && prefix[..prefix.len() - prefix.chars().next_back().map_or(0, char::len_utf8)]
                            .ends_with(['s', 'S']);
                    !plural_possessive
                }
                "report_grammar" => {
                    let after = &value[hit.end..];
                    let line_before = &value[value[..start].rfind('\n').map_or(0, |n| n + 1)..start];
                    let in_short_brackets = value[..start].ends_with('[') && after.contains(']')
                        && !after[..after.find(']').unwrap_or(after.len())].contains('\n');
                    let before_backref = after.split('\n').next().is_some_and(|line| {
                        let tail = line.trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == ' ');
                        let lower = tail.to_ascii_lowercase();
                        lower.starts_with(", supra") || lower.starts_with(", ibid") || lower.starts_with(", id")
                    });
                    let coordinated = ["SOC", "RRA", "Request"].iter().any(|p| matched.starts_with(p))
                        && line_before.trim_end().ends_with(" and");
                    !in_short_brackets && !before_backref && !coordinated && (matched.starts_with('(')
                        || ["SOC", "RRA", "Request", "AUC", "AER", "Budget"]
                            .iter()
                            .any(|prefix| matched.starts_with(prefix))
                        || value[work_style_start_above(value, start, styled.floor(start))..start]
                            .chars().any(char::is_alphabetic))
                }
                // Named `online: Publisher` must not hold a URL (`cite.url` handles those).
                "webpage" => ONLINE_SOURCE.find_screened(matched).is_none(),
                // O(1) structural byte checks before prefix regexes.
                "relaxed_article_grammar" => has_closing_quote_before(&value[..start]),
                "relaxed_unpaged_article_grammar" => has_trailing_pinpoint(&value[hit.end..]),
                "relaxed_dated_grammar" => has_closing_quote_before(&value[..start])
                    && has_trailing_pinpoint(&value[hit.end..])
                    && !follows_online(&value[hit.end..]),
                "relaxed_book_grammar" => value[..start].trim_end().ends_with(','),
                _ => true,
            };
            reason_ok && match form.source.prefix {
                legal_grammar::PrefixGuard::None => true,
                legal_grammar::PrefixGuard::Authored => has_work_prefix(start, true, false),
                legal_grammar::PrefixGuard::Quoted => has_work_prefix(start, false, true),
                legal_grammar::PrefixGuard::Work => has_work_prefix(start, true, true),
            }
        };
        if !form_prefilter_matches(form.id, value) {
            continue;
        }
        const SIMPLE_WINDOWS: &[(&str, usize, usize, usize)] = &[
            ("cite.us.code-section", TRIG_US_CODE, 120, 140),
            ("cite.foreign.us-legislative", TRIG_US_LEGISLATIVE, 360, 120),
            ("cite.us.court-rule", TRIG_US_RULE, 80, 120),
            ("cite.us.named-court-rule", TRIG_US_RULE, 80, 120),
            ("cite.subsidiary.commonwealth", TRIG_SUBSIDIARY, 48, 96),
            ("cite.parliamentary.paper", TRIG_PARL_PAPER, 100, 220),
            ("cite.secondary.encyclopedia", TRIG_ENCYCLOPEDIA, 0, 280),
            ("cite.secondary.dictionary", TRIG_DICTIONARY, 96, 200),
            ("cite.my.statute", TRIG_MY_STATUTE, 160, 80),
            ("cite.secondary.periodical", TRIG_QUOTE, 4, 180),
            ("cite.foreign.civil-court", TRIG_CIVIL_COURT, 64, 64),
            ("cite.ca.securities", TRIG_CA_SEC, 32, 48),
            ("cite.ca.court-rules", TRIG_CA_RULES, 120, 80),
        ];
        let hits: Vec<(Hit, Vec<(&'static str, Hit)>)> = if let Some(&(ac, pre, post)) =
            dfa_window_spec(form.id).as_ref()
        {
            let windows = ac
                .find_iter(value)
                .map(|m| char_window(value, m.start(), m.end(), pre, post))
                .collect();
            run_windowed(value, form, windows, &keep)
        } else if let Some(&(_, bucket, pre, post)) =
            SIMPLE_WINDOWS.iter().find(|&&(id, ..)| id == form.id)
        {
            run_windowed(value, form, to_windows(value, &trig_hits[bucket], pre, post), &keep)
        } else if form.id == "cite.secondary.law-reform" {
            let bytes = value.as_bytes();
            let windows = to_windows(value, &trig_hits[TRIG_LAW_REFORM], 48, 160)
                .into_iter()
                .filter(|w| bytes[w.clone()].iter().any(u8::is_ascii_digit))
                .collect();
            run_windowed(value, form, windows, &keep)
        } else {
        match form.id {
            // The Charter's enacting instrument is its core; the title before it styles it. Without its title or "Part I
            // of", the instrument is the Constitution Act, 1982 or the Canada Act 1982 itself, not the Charter.
            "cite.ca.charter" => form.matches(value).into_iter().filter_map(|(_, groups)| {
                let source = groups.iter().find(|(name, _)| *name == "source")?.1.clone();
                let styled = groups.iter().any(|(name, _)| *name == "title");
                (styled || value[source.clone()].starts_with("Part") || value[source.clone()].starts_with("partie"))
                    .then_some((source, groups))
            }).collect(),
            "cite.journal.article" => {
                let bytes = value.as_bytes();
                let mut windows: Vec<Hit> = Vec::new();
                for &(i, after) in &trig_hits[TRIG_JOURNAL] {
                    match bytes[i] {
                        b'(' => {
                            let sub = &bytes[i + 1..(i + 15).min(bytes.len())];
                            if let Some(y_rel) = sub.windows(4).position(is_4digit_year) {
                                let valid_lead = y_rel == 0 || (sub[0].is_ascii_uppercase() && !sub[..y_rel].contains(&b'.'));
                                if valid_lead && sub.get(y_rel + 4).is_some_and(|&b| matches!(b, b')' | b'-' | 0xE2)) {
                                    let w_end = crate::text::line_window_end(value, i, 220);
                                    let y_end = i + 1 + y_rel + 4;
                                    if y_end < w_end {
                                        let paren_close = bytes[y_end..(y_end + 16).min(w_end)].iter().position(|&b| b == b')').map(|rel| y_end + rel + 1);
                                        let tail_ok = paren_close.is_none_or(|close| {
                                            let tail = &bytes[close..w_end];
                                            let first = tail.iter().find(|&&b| !matches!(b, b' ' | b'\t' | b',' | b'.'));
                                            first.is_none_or(|&b| !b.is_ascii_lowercase()) && tail.iter().any(|&b| b.is_ascii_digit() || b == b'[')
                                        });
                                        if tail_ok { windows.push(i..w_end); }
                                    }
                                }
                            }
                        }
                        byte if byte != b'.' => {
                            let k = after + usize::from(bytes.get(after) == Some(&b','));
                            if bytes.get(k).is_some_and(|&c| c == b' ' || c == b'\t') && bytes.get(k + 1).is_some_and(u8::is_ascii_digit) {
                                windows.push(i..crate::text::line_window_end(value, after, 220));
                            }
                        }
                        _ => {
                            let y_start = i + 2;
                            if y_start + 4 <= bytes.len() && bytes[y_start + 2].is_ascii_digit() && bytes[y_start + 3].is_ascii_digit() {
                                let semi_end = (y_start + 36).min(bytes.len());
                                if bytes[y_start + 4..semi_end].contains(&b';') {
                                    windows.push(crate::text::line_window_start(value, i, 120)..crate::text::line_window_end(value, i, semi_end - i + 48));
                                }
                            }
                        }
                    }
                }
                static ART_PAGE_RANGE: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(r"^[-\u{2013}]\d{1,5}\b").expect("article page range")
                });
                let mut art_hits = run_windowed(value, form, windows, &keep);
                for (hit, groups) in &mut art_hits {
                    if value[hit.clone()].ends_with(|c: char| c.is_ascii_digit()) {
                        let tail_end = crate::text::line_window_end(value, hit.end, 12);
                        if let Some(m) = ART_PAGE_RANGE.find(&value[hit.end..tail_end]) {
                            let old_end = hit.end;
                            let new_end = old_end + m.end();
                            hit.end = new_end;
                            for (name, span) in groups.iter_mut() {
                                if span.end == old_end && matches!(*name, "page" | "bare_page" | "postyear_page") {
                                    span.end = new_end;
                                }
                            }
                        }
                    }
                }
                art_hits
            }
            // An alternate or archived link written right after another one is that source's, not a source of its own.
            "cite.url" => {
                let mut link_end = None;
                let mut links = Vec::new();
                for matched in ONLINE_SOURCE.find_iter(value) {
                    let link = link_core(value, matched.range());
                    let address = &value[link.clone()];
                    let bare = address.split_once("://").map_or(address, |(_, url)| url);
                    let host = bare.strip_prefix("www.").unwrap_or(bare);
                    if prefix(host, "orcid.org/") || prefix(host, "creativecommons.org/licenses/") {
                        continue;
                    }
                    let doi = prefix(host, "doi.org/") || prefix(host, "dx.doi.org/") || prefix(host, "doi:");
                    if doi && publication_metadata(value, link.start) {
                        continue;
                    }
                    let alternate = link_end.is_some_and(|end| alternate_link(value, end, link.start));
                    link_end = Some(link_end_with_closer(value, &link));
                    if alternate { continue; }
                    if doi {
                        if let Some(start) = journal_before_doi(value, link.start)
                            .filter(|&start| has_work_prefix(start, false, true))
                        {
                            let publication = value[start..link.start].trim_end_matches([' ', '\t', '.', ',', '<']);
                            let mut reading = crate::classify::read(publication, "article_grammar")
                                .filter(|r| r.family().0 == Authority::Journal)
                                .unwrap_or_else(|| crate::classify::Reading::new(Authority::Journal,
                                    Some(crate::model::Format::Publication), "article_grammar"));
                            reading.fields.url = Some(address.to_owned());
                            found.push(Anchor {
                                reading: Some(Box::new(reading)),
                                ..Anchor::new(start..link_end.unwrap(), (Authority::Journal, "article_grammar"))
                            });
                            continue;
                        }
                    }
                    links.push((link, Vec::new()));
                }
                links
            }
            "cite.secondary.dated" | "cite.secondary.news" | "cite.secondary.periodical" => {
                let allow_single = form.id == "cite.secondary.periodical";
                let require_immediate_paren = form.id == "cite.secondary.dated";
                let quote_hits = quote_paren_hits.get_or_init(|| {
                    let bytes = value.as_bytes();
                    let mut out = Vec::new();
                    for &(i, after) in &trig_hits[TRIG_QUOTE] {
                        let is_single = matches!(&value[i..after], "'" | "\u{2019}");
                        let immediate_paren = bytes.get(after) == Some(&b'(')
                            || (bytes.get(after) == Some(&b' ') && bytes.get(after + 1) == Some(&b'('))
                            || (bytes.get(after) == Some(&b',')
                                && bytes.get(after + 1) == Some(&b' ')
                                && bytes.get(after + 2) == Some(&b'('));
                        let spaced_lead = bytes.get(after) == Some(&b' ')
                            || (bytes.get(after) == Some(&b',') && bytes.get(after + 1) == Some(&b' '));
                        if immediate_paren || spaced_lead {
                            let w_end = crate::text::window_end(value, after, 260);
                            if immediate_paren || (spaced_lead && bytes[after..w_end].contains(&b'(')) {
                                out.push((i, is_single, immediate_paren, w_end));
                            }
                        }
                    }
                    out
                });
                let windows: Vec<Hit> = quote_hits
                    .iter()
                    .filter_map(|&(start, is_single, immediate_paren, end)| {
                        let ok = if require_immediate_paren {
                            !is_single && immediate_paren
                        } else if allow_single {
                            true
                        } else {
                            !is_single
                        };
                        ok.then_some(start..end)
                    })
                    .collect();
                run_windowed(value, form, windows, &keep)
            }
            "cite.statute.numbered" => {
                let bytes = value.as_bytes();
                let filtered: Vec<(usize, usize)> = trig_hits[TRIG_ACT_NO]
                    .iter()
                    .copied()
                    .filter(|&(_, end)| bytes[end..(end + 28).min(bytes.len())].iter().any(u8::is_ascii_digit))
                    .collect();
                let windows = to_windows(value, &filtered, 1, 32);
                let mut numbered = run_windowed(value, form, windows, &keep);
                for (hit, groups) in &mut numbered {
                    // "Act" belongs to a preceding title if there is one.
                    // A standalone "Act 66 of 1995" keeps its designator.
                    if let Some((_, number)) = groups.iter().find(|(g, _)| *g == "designation") {
                        if statute_style_start_above(value, number.start, floors.paragraph_floor(hit.start)) < hit.start {
                            hit.start = number.start;
                        }
                    }
                }
                numbered
            }
            "cite.hk.articles" => {
                // In an unscoped text initials alone cannot choose a jurisdiction.
                let scoped = jurisdictions.is_some_and(|js| js == ["hk"]);
                if !scoped && !value.contains("Hong Kong") && !value.contains("HKSAR") {
                    continue;
                }
                let comparative = value.contains("Basic Law for ") || value.contains("Grundgesetz");
                form.matches(value).into_iter().filter(|(hit, groups)| {
                    let name = &value[hit.clone()];
                    let after = &value[hit.end..];
                    if matches!(name, "BL" | "BoR" | "BOR") {
                        // Bare initials need a determiner. A definition like (BL)
                        // belongs to the title preceding it.
                        if !value[..hit.start].ends_with("the ") { return false; }
                    }
                    if name.ends_with("Basic Law") {
                        if comparative && name == "Basic Law" && !after.trim_start().starts_with("(BL)") {
                            return false;
                        }
                        if [" Committee", " Drafting", " Consultative", " Reference", " Bulletin", " for "]
                            .iter().any(|suffix| after.starts_with(suffix))
                        {
                            return false;
                        }
                    }
                    if name.ends_with("Bill of Rights") && after.trim_start_matches(']').starts_with(" Ordinance") { return false; }
                    keep(hit, groups)
                }).collect()
            }
            "cite.nz.numbered-rule" => {
                let scoped = jurisdictions.is_some_and(|js| js == ["nz"]);
                if !scoped && !value.contains("New Zealand") && !value.contains("NZHC") {
                    continue;
                }
                form.matches(value).into_iter().filter(|(hit, groups)| keep(hit, groups)).collect()
            }
            "cite.journal.colon-page" => {
                static COLON_PAGE_ANCHOR: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(r"(?-u)\((?:19|20)\d{2}\)[ \t]*:[ \t]*\d").expect("colon page anchor")
                });
                let mut prev_end = 0usize;
                let windows: Vec<_> = COLON_PAGE_ANCHOR.find_iter(value).filter_map(|anc| {
                    if anc.start() < prev_end { return None; }
                    let w = crate::text::line_window_start(value, anc.start(), 140).max(prev_end)
                        ..crate::text::line_window_end(value, anc.end(), 24);
                    prev_end = w.end;
                    Some(w)
                }).collect();
                run_windowed(value, form, windows, &keep)
            }
            "cite.database" => {
                static DB_QL_NO: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(r"(?-u)\[(?:19|20)\d{2}\][ \t]+[A-Z][A-Z.]{0,8}[ \t]+[Nn]o").expect("database ql no prefilter")
                });
                let mut windows = to_windows(value, &trig_hits[TRIG_DATABASE], 32, 80);
                windows.extend(DB_QL_NO.find_iter(value).map(|m| char_window(value, m.start(), m.end(), 16, 48)));
                let mut hits = run_windowed(value, form, windows, &keep);
                for (hit, groups) in &mut hits {
                    if let Some((_, gr_range)) = groups.iter_mut().find(|(k, _)| *k == "ph_gr") {
                        if let Some((ext, gr_end, year)) = extend_ph_gr_tail(value, hit.end) {
                            gr_range.end = gr_end;
                            hit.end = ext;
                            if let Some(year) = year {
                                groups.push(("year", year));
                            }
                        }
                    }
                }
                hits
            }
            "cite.case.international" => {
                static INTL_NO_APP: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(r"(?-u)No[ \t]+\d{3,6}/\d{2}[ \t]+\(").expect("intl app no")
                });
                let mut windows = to_windows(value, &trig_hits[TRIG_INTL], 64, 160);
                windows.extend(INTL_NO_APP.find_iter(value).map(|m| char_window(value, m.start(), m.end(), 48, 120)));
                run_windowed(value, form, windows, &keep)
            }
            "cite.case.unreported" => {
                static UNREP_PRE: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(
                        r"(?-u)\(\d{1,2}[ \t]+(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z.]*[ \t]+(?:1[6-9]|20)\d{2}\)|\((?:Case[ \t]+)?No\.?[ \t]+|[A-Z]{1,4}-\d{5,8}|Alberta Human Rights Commission"
                    ).expect("unreported prefilter")
                });
                let windows = UNREP_PRE.find_iter(value).map(|m| char_window(value, m.start(), m.end(), 64, 180)).collect();
                run_windowed(value, form, windows, &keep)
            }
            "cite.neutral.numberless" => {
                static NUMBERLESS_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(r"(?-u)\b(?P<year>(?:19|20)\d{2})[ \t]+(?P<court>[A-Z]{2,6}[A-Z0-9]{0,3})\b")
                        .expect("numberless neutral")
                });
                let registry = crate::registry::registry();
                NUMBERLESS_RE
                    .captures_iter(value)
                    .filter_map(|caps| {
                        let whole = caps.get(0)?;
                        let y = caps.name("year")?;
                        let c = caps.name("court")?;
                        if !registry.has_court_surface(c.as_str()) {
                            return None;
                        }
                        let hit = whole.range();
                        let groups = vec![("year", y.range()), ("court", c.range())];
                        keep(&hit, &groups).then_some((hit, groups))
                    })
                    .collect()
            }
            "cite.uk.employment-tribunal" => {
                static ET_PRE: LazyLock<aho_corasick::AhoCorasick> =
                    LazyLock::new(|| dfa_prefilter(&["/19", "/20"]));
                let bytes = value.as_bytes();
                let windows = ET_PRE
                    .find_iter(value)
                    .filter_map(|m| {
                        let (s, e) = (m.start(), m.end());
                        (s >= 6
                            && bytes[s - 6..s].iter().all(u8::is_ascii_digit)
                            && bytes.get(e..e + 2).is_some_and(|d| d.iter().all(u8::is_ascii_digit)))
                        .then(|| char_window(value, s, e, 10, 4))
                    })
                    .collect();
                run_windowed(value, form, windows, &keep)
            }
            "cite.foreign.uk-instrument" => {
                static UK_INST_TRIG: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                    dfa_prefilter(&["/", "ASP ", "NAWM ", "anaw ", "asc ", " No"])
                });
                let bytes = value.as_bytes();
                let windows: Vec<Hit> = UK_INST_TRIG
                    .find_iter(value)
                    .filter_map(|m| {
                        let (s, e) = (m.start(), m.end());
                        if &bytes[s..e] == b"/" {
                            if !(s >= 4
                                && is_4digit_year(&bytes[s - 4..s])
                                && bytes.get(e).is_some_and(u8::is_ascii_digit))
                            {
                                return None;
                            }
                        } else if &bytes[s..e] == b" No"
                            && (bytes.get(e).is_some_and(u8::is_ascii_alphabetic)
                                || !bytes[e..(e + 24).min(bytes.len())].iter().any(u8::is_ascii_digit))
                        {
                            return None;
                        }
                        Some(char_window(value, s, e, 24, 32))
                    })
                    .collect();
                run_windowed(value, form, windows, &keep)
            }
            "cite.treaty" if TREATY_LITERALS.is_some() => {
                let mut end = 0;
                let windows = trig_hits[TRIG_TREATY].iter().filter_map(|&(start, after)| {
                    if start < end { return None; }
                    end = after;
                    Some(char_window(value, start, after, 16, 32))
                }).collect();
                run_windowed(value, form, windows, &keep)
            }
            "cite.book.imprint" => {
                let bytes = value.as_bytes();
                let mut windows: Vec<Hit> = Vec::new();
                let has_year_or_forthcoming = |s: &[u8]| -> bool {
                    s.windows(4).any(is_4digit_year)
                        || (s.len() >= 11 && s.windows(11).any(|w| w.eq_ignore_ascii_case(b"forthcoming")))
                };
                let (mut skip_until, mut previous_end) = (0usize, 0usize);
                for &(i, end) in &trig_hits[TRIG_BOOK] {
                    if i < previous_end { continue; }
                    previous_end = end;
                    if bytes[i] == b'(' {
                        if i < skip_until { continue; }
                        let max_end = (i + 320).min(bytes.len());
                        let Some(close) = bytes[i + 1..max_end].iter().position(|&b| b == b')' || b == b'\n' || b == b'(')
                            .filter(|&rel| bytes[i + 1 + rel] == b')').map(|rel| i + 1 + rel + 1) else { continue };
                        let inner = &bytes[i + 1..close - 1];
                        let has_edn = inner.windows(4).any(|w| w == b"edn,");
                        let is_press = is_4digit_year(inner) && inner.ends_with(b"Press");
                        let valid_open = inner.len() >= 6 && (inner[0].is_ascii_uppercase() || is_press || (inner[0].is_ascii_digit() && has_edn));
                        let colon_pos = inner.iter().position(|&b| b == b':').filter(|&p| p <= 60);
                        let has_sig_prefix = inner.len() >= 6 && [
                            "See ", "See,", "Cf. ", "E.g.", "Compare ", "Accord ", "But ", "Citing ", "Quoting ", "Contra ",
                        ].iter().any(|p| inner.starts_with(p.as_bytes()));
                        let has_ecli = inner.windows(3).any(|w| w == b"EU:") || inner.windows(5).any(|w| w == b"ECLI:");
                        let ed_start = crate::text::window_start(value, i, 16);
                        let ed_before = {
                            let ed = value[ed_start..i].trim_end_matches([' ', '\t', '.', ',']);
                            ed.ends_with("ed") || ed.ends_with("Ed")
                        };
                        let shape_ok = valid_open && !has_sig_prefix && !has_ecli && if let Some(colon) = colon_pos {
                            has_year_or_forthcoming(&inner[colon + 1..])
                        } else if inner.windows(4).any(|w| w == b" ed.") {
                            has_year_or_forthcoming(inner)
                        } else {
                            inner.len() <= 165 && {
                                let tail_year = is_4digit_year(&inner[inner.len() - 4..])
                                    || inner.ends_with(b"Press")
                                    || inner[inner.len().saturating_sub(45)..].iter().rposition(|&b| b == b';').is_some_and(|rel| {
                                        let before = &inner[..inner.len().saturating_sub(45) + rel];
                                        let len = before.iter().rposition(|&b| !matches!(b, b' ' | b'\t')).map_or(0, |p| p + 1);
                                        len >= 4 && is_4digit_year(&before[len - 4..len])
                                    });
                                let par_floor = floors.paragraph_floor(i);
                                let has_work_marker = ed_before
                                    || bytes[par_floor..i].iter().any(|&b| matches!(b, b',' | b'"' | b'\'' | 0xE2 | 0xC2));
                                tail_year && has_work_marker && !inner_looks_like_court_date(&value[i + 1..close - 1]) && !in_case(i)
                                    && !case_ranges().previous(i).is_some_and(|end| {
                                        i - end < 32 && value[end..i].chars().filter(|c| c.is_alphabetic()).nth(1).is_none()
                                            && !ed_before
                                    })
                            }
                        };
                        if shape_ok {
                            let w_start = if ed_before { crate::text::line_window_start(value, i, 28) } else { i };
                            windows.push(w_start..crate::text::line_window_end(value, close, 12));
                        }
                        skip_until = close;
                    } else {
                        let w_end = crate::text::line_window_end(value, i, 120);
                        if has_year_or_forthcoming(&bytes[i..w_end]) {
                            windows.push(crate::text::line_window_start(value, i, 16)..w_end);
                        }
                    }
                }
                run_windowed(value, form, windows, &keep)
            }
            "cite.foreign.titled-statute" => {
                // O(1) linear matcher for `<Title> <Act|Measure|Order|Regulations?|Rules|Bill> [Year] (<ForeignJur>) [, [Year,] c. N]`
                // anchored on the shared `STATUTE_SUFFIX_ANCHOR` (avoids 598-char backtracking NFA).
                static FOREIGN_JUR_TAIL: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(
                        r"^(?P<noun>Act|Measure|Order|Regulations?|Rules|Bill)(?:\s+\[HL\])?(?:\s+(?:\(No\s+\d+\)\s+)?(?P<year>(?:1[6-9]|20)\d{2}))?\s*\((?P<jur_code>UK|U\.K\.|NI|N\s?Ireland|Scot|Wales|Eng|Austl|Cth|Commonwealth|New\s+South\s+Wales|NSW|Victoria|Vic|Queensland|Qld|South\s+Australia|SA|Western\s+Australia|WA|Tasmania|Tas|Northern\s+Territory|NT|ACT|NZ|S\s?Afr|Ire|Ireland|India|HK|Sing|Jam|Ghana|Kenya|Nigeria)\)(?:\s*,\s*(?:(?:1[6-9]|20)\d{2}\s*,\s*)?c\.?\s*(?P<chapter>\d{1,4}))?"
                    ).expect("foreign jur tail")
                });
                let mut out = Vec::new();
                let mut prev_end = 0usize;
                for anchor in &instruments {
                    if anchor.start < prev_end {
                        continue;
                    }
                    let win_end = crate::text::line_window_end(value, anchor.end, 48);
                    let tail_slice = &value[anchor.start..win_end];
                    if !tail_slice
                        .as_bytes()
                        .windows(2)
                        .any(|w| w[0] == b'(' && w[1].is_ascii_uppercase())
                    {
                        continue;
                    }
                    let Some(caps) = FOREIGN_JUR_TAIL.captures(tail_slice) else {
                        continue;
                    };
                    let (Some(tm), Some(noun_m), Some(jc_m)) =
                        (caps.get(0), caps.name("noun"), caps.name("jur_code"))
                    else {
                        continue;
                    };
                    let act_end = anchor.start + noun_m.end();
                    let hit_end = anchor.start + tm.end();
                    let floor = crate::text::line_window_start(value, anchor.start, 200)
                        .max(prev_end);
                    let styled = statute_style_start_above(value, act_end, floor);
                    let title_start = if styled < anchor.start {
                        styled
                    } else {
                        let before = value[floor..anchor.start].trim_end_matches([' ', '\t']);
                        floor + super::walk_backwards_title(
                            before,
                            15,
                            true,
                            |w| {
                                w.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                                    && w.chars().all(|c| c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}' | '&' | '-'))
                            },
                            |w| matches!(w, "of" | "the" | "and" | "for" | "to" | "etc" | "on" | "in" | "against"),
                        )
                    };
                    if title_start < anchor.start {
                        let hit = title_start..hit_end;
                        let mut groups = vec![
                            ("jur_code", anchor.start + jc_m.start()..anchor.start + jc_m.end()),
                        ];
                        if let Some(y) = caps.name("year") {
                            groups.push(("year", anchor.start + y.start()..anchor.start + y.end()));
                        }
                        if let Some(ch) = caps.name("chapter") {
                            groups.push(("chapter", anchor.start + ch.start()..anchor.start + ch.end()));
                        }
                        if keep(&hit, &groups) {
                            prev_end = hit_end;
                            out.push((hit, groups));
                        }
                    }
                }
                out
            }
            "cite.statute.titled" | "cite.statute.title-year" | "cite.treaty.titled" => {
                let mut out = Vec::new();
                let mut prev_end = 0usize;
                for anchor in &instruments {
                    let word_len = value[anchor.start..]
                        .bytes()
                        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                        .count();
                    let word_end = anchor.start + word_len;
                    if form.id == "cite.statute.title-year"
                        && !matches!(
                            &value[anchor.start..word_end],
                            "Act" | "Measure" | "Order" | "Regulation" | "Regulations"
                                | "Rules" | "Bill" | "Ordinance" | "Sanhita" | "Adhiniyam"
                        )
                    {
                        continue;
                    }
                    let win_start = crate::text::line_window_start(value, anchor.start, 220)
                        .max(prev_end);
                    let win_end = if form.id == "cite.statute.title-year" {
                        crate::text::line_window_end(value, word_end, 32)
                    } else {
                        crate::text::line_window_end(value, anchor.end, 48)
                    };
                    if win_start >= win_end {
                        continue;
                    }
                    let tail = &value.as_bytes()[anchor.start..win_end];
                    if (form.id == "cite.statute.title-year" && !title_year_follows(&value[word_end..win_end]))
                        || (form.id == "cite.statute.titled"
                            && !tail.contains(&b'(')
                            && !tail.contains(&b'[')
                            && !(tail.contains(&b',') && tail.windows(4).any(is_4digit_year)))
                    {
                        continue;
                    }
                    for (mut hit, mut groups) in form.matches(&value[win_start..win_end]) {
                        hit.start += win_start;
                        hit.end += win_start;
                        for (_, g) in &mut groups {
                            g.start += win_start;
                            g.end += win_start;
                        }
                        // The definition licences the title, but is a separate
                        // field. Leave it to the same tail reader as dated Acts.
                        let field = |key| groups.iter().find(|(name, _)| *name == key).map(|(_, r)| r);
                        if let Some(title) = field("title") {
                            let Some(start) = super::style_span_start(value, hit.start, title.end) else { continue };
                            let start = super::style::statute_title_start(value, start, title.end);
                            let name = &value[start..title.end];
                            if !name.contains(char::is_whitespace)
                                || super::references::continues_title(name, &value[hit.end..])
                            {
                                continue;
                            }
                            hit.start = start;
                            hit.end = field("title_year").unwrap_or(title).end;
                            if let Some(term) = field("term") {
                                let term = value[term.clone()].trim();
                                let label = metadata::defined_short_form(term);
                                if label.is_some_and(|label| !super::names_instrument(name, label)) {
                                    continue;
                                }
                                // An article or protocol number can abbreviate a
                                // provision of the treaty, not the treaty itself.
                                let numbered = label.is_some_and(|s| s.bytes().any(|b| b.is_ascii_digit())
                                    && s.bytes().all(|b| b.is_ascii_alphanumeric()));
                                let initials = crate::text::without_article(label.unwrap_or(term));
                                if (label.is_none() || numbered) && !super::title_initials_match(name, initials) {
                                    continue;
                                }
                            }
                        } else if form.id == "cite.statute.title-year" {
                            let Some(start) = super::style_span_start(value, hit.start, hit.end) else { continue };
                            hit.start = super::style::statute_title_start(value, start, hit.end);
                            if let Some(ext) = extend_statutory_instrument_title(value, hit.end) {
                                hit.end = ext;
                            }
                            if let Some(ext) = extend_statute_jur_code(value, hit.end) {
                                hit.end = ext;
                            }
                        }
                        if hit.end > prev_end && keep(&hit, &groups) {
                            prev_end = hit.end;
                            out.push((hit, groups));
                        }
                    }
                }
                out
            }
            "cite.statute.cap" => form.matches(value).into_iter()
                .filter_map(|(mut hit, mut groups)| {
                    if let Some((ext, year)) = extend_cap_statute_series(value, hit.end) {
                        hit.end = ext;
                        if let Some(year) = year {
                            groups.push(("year", year));
                        }
                    }
                    keep(&hit, &groups).then_some((hit, groups))
                }).collect(),
            "cite.foreign.eu-case" | "cite.foreign.eu-case-extra" => form.matches(value).into_iter()
                .filter_map(|(mut hit, groups)| {
                    if let Some(ext) = extend_eu_case_ecli(value, &hit) {
                        hit = ext;
                    }
                    keep(&hit, &groups).then_some((hit, groups))
                }).collect(),
            "cite.za.reports-compact" => form.matches(value).into_iter()
                .filter_map(|(mut hit, groups)| {
                    if let Some(ext) = extend_za_court_code(value, hit.end) {
                        hit.end = ext;
                    }
                    keep(&hit, &groups).then_some((hit, groups))
                }).collect(),
            _ => form.matches(value).into_iter()
                .filter(|(hit, groups)| keep(hit, groups)).collect(),
        } };
        found.extend(hits.into_iter().filter(|(hit, _)| holds_case(reason) || !in_case(hit.start))
            .filter_map(|(mut hit, groups)| {
                // Compare the rule itself when two forms match. A sentence
                // stop is never a reason to prefer a more general grammar.
                if reason == "court_rules_grammar" && value[hit.clone()].ends_with('.') {
                    hit.end -= 1;
                }
                let reading = crate::classify::from_form(
                    value,
                    form.id,
                    reason,
                    form.authority,
                    form.source.relaxed,
                    &hit,
                    &groups,
                );
                // A year and capitals alone require a registered court, verified by the reader.
                if form.id == "cite.neutral.numberless" && reading.is_none() { return None; }
                Some(Anchor {
                    relaxed: form.source.relaxed,
                    reading: reading.map(Box::new),
                    ..Anchor::new(hit, (form.authority, reason))
                })
            }));
        if let Some(t0) = t_form {
            crate::prof::record_form(form.id, t0.elapsed().as_nanos() as u64);
        }
    }
    // High-precision universal formal citation forms not covered by the individual grammars above
    // (each guarded by a tiny SIMD DFA trigger so non-matching docs pay ~0 ns):
    // 1. Unreported decision parentheticals: `(unreported, ..., 25 May 1995)` / `(NSWSC, 13 Feb 1990, unreported)`
    {
        let bytes = value.as_bytes();
        let mut prev_end = 0usize;
        for &(m_start, m_end) in &trig_hits[TRIG_UNREP_WORD] {
            if m_start < prev_end {
                continue;
            }
            let scan_start = crate::text::window_start(value, m_start, 180);
            // Walk backwards tracking paren depth so nested `(NSW)` / `(Vic)` don't stop us.
            let mut open = None;
            let mut depth = 0i32;
            let mut k = m_start;
            while k > scan_start {
                k -= 1;
                match bytes[k] {
                    b'\n' => break,
                    b')' => depth += 1,
                    b'(' => {
                        if depth == 0 {
                            open = Some(k);
                            break;
                        }
                        depth -= 1;
                    }
                    _ => {}
                }
            }
            let Some(open) = open else { continue };
            if open < prev_end {
                continue;
            }
            let max_end = (m_end + 180).min(bytes.len());
            let mut close = None;
            let mut j = m_end;
            let mut fdepth = 0i32;
            while j < max_end {
                match bytes[j] {
                    b'\n' => break,
                    b'(' => fdepth += 1,
                    b')' => {
                        if fdepth == 0 {
                            close = Some(j + 1);
                            break;
                        }
                        fdepth -= 1;
                    }
                    _ => {}
                }
                j += 1;
            }
            let Some(end) = close else { continue };
            let inner = &bytes[open + 1..end - 1];
            if inner.windows(4).any(is_4digit_year) && case_style_start_above(value, open, floors.paragraph_floor(open)) != open {
                prev_end = end;
                found.push(Anchor::new(open..end, (Authority::Case, "unreported_grammar")));
            }
        }
    }
    // 2. US federal dockets (`No 22-cv-1461`), AU Federal Court dockets (`VID 111 of 2005`),
    //    and lowercase/joined CJEU dockets (`Case C-6&9/90`, `c-398/09`).
    if moderate {
        static DOCKET_RE: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("cite.docket.numbered"));
        scan_trig_regex(value, &trig_hits[TRIG_DOCKET], &DOCKET_RE, Window::Text(24, 24), (Authority::Case, "court_file_grammar"), |s, _| !in_case(s), &mut found);
    }
    // 3. Bluebook law review / journal articles & Chicago `Vol, no N (YYYY): P`.
    {
        static CHICAGO_NO_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?-u:\b)\d{1,4},[ \t]*[Nn]o\.?[ \t]+\d{1,4}[ \t]*\((?:19|20)\d{2}\)[ \t]*:[ \t]*\d{1,5}(?:[\u{2013}-]\d{1,5})?"
            )
            .expect("chicago no re")
        });
        static BB_JOUR_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?-u:\b)\d{1,4}[ \t]+[A-Z][A-Z0-9.&'\u{2019} -]{4,80}[ \t]+\d{1,5}(?:,[ \t]*\d{1,5}(?:[-\u{2013}]\d{1,5})?)?[ \t]+\((?:18|19|20)\d{2}\)"
            )
            .expect("bb journal re")
        });
        scan_trig_regex(value, &trig_hits[TRIG_CHICAGO_NO], &CHICAGO_NO_RE, Window::Text(12, 36), (Authority::Journal, "article_grammar"), |s, _| !in_case(s) && has_work_prefix(s, true, true), &mut found);
        scan_trig_regex(value, &trig_hits[TRIG_BB_JOUR], &BB_JOUR_RE, Window::Line(64, 64), (Authority::Journal, "article_grammar"), |s, _| !in_case(s), &mut found);
    }
    // 4. Yearless R.S.C. chapter (`R.S.C. c. T-10`).
    {
        static RSC_YEARLESS_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"(?-u)\bR\.?S\.?(?:C|O|B\.?C|A|Q)\.?,?[ \t]+c\.?[ \t]+[A-Z]?-?\d+(?:\.\d+)?\b")
                .expect("rsc yearless re")
        });
        scan_trig_regex(value, &trig_hits[TRIG_RSC_YEARLESS], &RSC_YEARLESS_RE, Window::Text(0, 24), (Authority::Statute, "ca_statute_grammar"), |s, _| !in_case(s), &mut found);
    }
    // 5. Unparenthesized `City: <Known Legal/Academic Publisher>, YYYY` & `(& City, ... Press, YYYY)` book imprints.
    {
        static PUB_IMPRINT_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?:\([A-Z][A-Za-z'\u{2019}&. -]{1,36}[:,][ \t]*[A-Z][A-Za-z'\u{2019}&. -]{2,48},[ \t]*(?:1[789]|20)\d{2}\)|[A-Z][A-Za-z'\u{2019} -]{1,24}:[ \t]*[A-Z][A-Za-z'\u{2019}&. -]{2,48},[ \t]*(?:1[789]|20)\d{2}(?:[ \t]*\[(?:1[6-9]|20)\d{2}\])?)"
            )
            .expect("book pub imprint re")
        });
        scan_trig_regex(value, &trig_hits[TRIG_PUB], &PUB_IMPRINT_RE, Window::Line(48, 28), (Authority::Book, "book_grammar"), |s, _| !in_case(s) && has_work_prefix(s, true, true), &mut found);
    }
    // 6. Commonwealth / African / Caribbean / NZ dockets, appeals, LPELR, NWLR, and CARILAW.
    if moderate {
        static CW_DOCKET_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?-u:\b)(?:(?:(?:Criminal|Civil|Misc\.?|Election|Constitutional|HCA|HCMP|CACV|SCCivApp)[ \t]+)?(?:[Ss]uit|[Cc]ase|Appeal|Petition|Application)[ \t]+No\.?[ \t]+[A-Z0-9./-]{2,24}(?:[ \t]+of[ \t]+(?:19|20)\d{2})?|\((?:19|20)\d{2}\)[ \t]+LPELR[ \t]*[-\u{2013}][ \t]*\d{3,7}|\d{1,2}[ \t]+NWLR[ \t]*\(Pt\.?[ \t]*\d{1,4}\)[ \t]*\d{1,4}|(?:CA|SC)/[A-Z]{1,4}/\d{1,5}[A-Z]?/\d{2,4}|(?:AG|AI|BB|BM|BS|BZ|DM|GD|GY|JM|KN|KY|LC|MS|TT|VC|VG)[ \t]+(?:19|20)\d{2}[ \t]+(?:CA|HC|SC|PC)[ \t]+\d{1,4}(?:[ \t]+\((?:CARILAW|JustisOne)\))?)\b"
            )
            .expect("cw docket re")
        });
        scan_trig_regex(value, &trig_hits[TRIG_COMMONWEALTH_DOCKET], &CW_DOCKET_RE, Window::Line(32, 56), (Authority::Case, "court_file_grammar"), |s, _| !in_case(s), &mut found);
    }
    // 7. Parenthesized-year statutes and chapters, anchored on the same instrument words.
    {
        static PAREN_YR_TAIL: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"^(?:Act|Law|Code|Order|Rules|Regulations?|Ordinance)(?:[ \t]+\((?:18|19|20)\d{2}\)|,?[ \t]+Ch(?:ap)?\.?[ \t]+\d{1,4}(?::\d{1,4})?\b)"
            )
            .expect("paren yr statute tail")
        });
        let mut py_prev = 0usize;
        for anchor in &instruments {
            if anchor.start < py_prev {
                continue;
            }
            let w_end = crate::text::line_window_end(value, anchor.end, 24);
            if let Some(tail_m) = PAREN_YR_TAIL.find(&value[anchor.start..w_end]) {
                let hit_end = anchor.start + tail_m.end();
                let floor = floors.paragraph_floor(anchor.start).max(py_prev);
                let title_start = statute_style_start_above(value, anchor.start, floor);
                if title_start < anchor.start && !in_case(title_start) {
                    py_prev = hit_end;
                    found.push(Anchor::new(title_start..hit_end, (Authority::Statute, "statute_grammar")));
                }
            }
        }
    }
    // 8. Edition+year and flexible publisher-first book parentheticals.
    {
        static ED_YR_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?:\(\d{1,2}(?:st|nd|rd|th)[ \t]+ed\.?,?[ \t]*(?:1[89]|20)\d{2}\)|\b\d{1,2}(?:st|nd|rd|th)?[ \t]+ed\.?[ \t]+\((?:1[89]|20)\d{2}\)|\([A-Z][A-Za-z&'. -]{2,36},[ \t]*(?:\d{1,2}(?:st|nd|rd|th)[ \t]+ed\.?,?[ \t]*)?(?:[A-Z][A-Za-z' -]{2,24},?[ \t]*)?(?:1[89]|20)\d{2}\)|\([A-Z][A-Za-z&'. -]{2,44}[ \t]+(?:Press|Publishing|Publishers|Maxwell|Butterworths|LexisNexis)[ \t]+(?:\d{1,2}(?:st|nd|rd|th)[ \t]+ed\.?[ \t]+)?(?:1[89]|20)\d{2}\))"
            )
            .expect("ed yr book re")
        });
        scan_trig_regex(value, &trig_hits[TRIG_ED_YR], &ED_YR_RE, Window::Line(56, 48), (Authority::Book, "book_grammar"), |s, matched| {
            let pre = &value[crate::text::window_start(value, s, 120)..s];
            !in_case(s) && !looks_like_court_date_imprint(matched, pre) && has_work_prefix(s, true, true)
        }, &mut found);
    }
    // 9. Harvard / APA author-year inline citations:
    //    `Zedner (2007: 262)`, `(Smith, 2019)`, `(Smith & Jones, 2020, p. 14)`, `Smith et al. (2018)`.
    if moderate {
        static HARVARD_COLON_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?-u:\b)[A-Z][a-z'\u{2019}-]{2,24}(?:[ \t]+(?:and|&)[ \t]+[A-Z][a-z'\u{2019}-]{2,24}|[ \t]+et[ \t]+al\.?)?[ \t]+\((?:19|20)\d{2}[a-z]?(?::[ \t]*\d{1,5}(?:[-\u{2013}]\d{1,5})?|,[ \t]*pp?\.?[ \t]*\d{1,5}(?:[-\u{2013}]\d{1,5})?)\)"
            )
            .expect("harvard colon re")
        });
        static HARVARD_ET_AL_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?-u:\b)[A-Z][a-z'\u{2019}-]{2,24}[ \t]+et[ \t]+al\.?[ \t]+\((?:19|20)\d{2}[a-z]?\)"
            )
            .expect("harvard et al re")
        });
        static HARVARD_PAREN_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"\([A-Z][a-z'\u{2019}-]{2,24}(?:[ \t]+(?:and|&)[ \t]+[A-Z][a-z'\u{2019}-]{2,24}|[ \t]+et[ \t]+al\.?),[ \t]*(?:19|20)\d{2}[a-z]?(?:(?:,[ \t]*pp?\.?|:[ \t]*)[ \t]*\d{1,5}(?:[-\u{2013}]\d{1,5})?)?\)"
            )
            .expect("harvard paren re")
        });
        let mut prev_end = 0usize;
        for &(m_start, m_end) in &trig_hits[TRIG_AUTHOR_YEAR] {
            if m_start < prev_end {
                continue;
            }
            let w_start = crate::text::line_window_start(value, m_start, 48).max(prev_end);
            let w_end = crate::text::line_window_end(value, m_end, 28);
            let slice = &value[w_start..w_end];
            let hit = if matches!(&value.as_bytes()[m_start..m_end], b"(19" | b"(20") {
                HARVARD_COLON_RE.find(slice).or_else(|| HARVARD_ET_AL_RE.find(slice))
            } else if include_relaxed {
                HARVARD_PAREN_RE.find(slice)
            } else {
                None
            };
            if let Some(hit) = hit {
                let s = w_start + hit.start();
                let e = w_start + hit.end();
                let matched = &value[s..e];
                let first_word = matched
                    .trim_start_matches('(')
                    .split(|c: char| !c.is_ascii_alphabetic())
                    .next()
                    .unwrap_or("");
                let is_non_author = matches!(
                    first_word,
                    "January" | "February" | "March" | "April" | "May" | "June" | "July" | "August"
                        | "September" | "October" | "November" | "December"
                        | "Spring" | "Summer" | "Fall" | "Autumn" | "Winter"
                        | "Act" | "Bill" | "Code" | "Order" | "Rule" | "Rules" | "Section" | "Article"
                        | "Chapter" | "Part" | "Table" | "Figure" | "Report" | "Budget" | "Notice"
                        | "Canada" | "Australia" | "England" | "Wales" | "Scotland" | "Ireland"
                        | "India" | "Kenya" | "Nigeria" | "Singapore" | "Malaysia" | "Philippines"
                        | "Alberta" | "Ontario" | "Quebec" | "Victoria" | "Queensland"
                        | "See" | "Also" | "Compare" | "Since" | "After" | "Before" | "Between" | "Under"
                );
                if !is_non_author && !in_case(s) {
                    prev_end = e;
                    found.push(Anchor::new(s..e, (Authority::Journal, "article_grammar")));
                }
            }
        }
    }
    // 10. Yearless Nth Edition / Release N treatises with pinpoints (`Winfield & Jolowicz on Tort, 16th Edition, at pages 595-596`).
    {
        static ED_REL_AC: LazyLock<aho_corasick::AhoCorasick> =
            LazyLock::new(|| dfa_prefilter(&["Edition", "Release "]));
        static ED_REL_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"(?-u:\b)(?:\d{1,2}(?:st|nd|rd|th)[ \t]+Edition|Release[ \t]+\d{1,4})\b")
                .expect("yearless book edition re")
        });
        static ED_REL_TAIL_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"^(?:[ \t]*,)?[ \t]*(?:at[ \t]+)?(?:p(?:p|ages?)?\.?|para(?:graph)?s?\.?)[ \t]*\d")
                .expect("yearless book edition tail re")
        });
        scan_dfa_regex(
            value,
            &ED_REL_AC,
            &ED_REL_RE,
            Window::Line(16, 4),
            (Authority::Book, "book_edition_grammar"),
            |s, matched| {
                let after = s + matched.len();
                let tail_end = crate::text::line_window_end(value, after, 32);
                !in_case(s)
                    && ED_REL_TAIL_RE.is_match(&value[after..tail_end])
                    && value[work_style_start_above(value, s, styled.floor(s))..s]
                        .chars()
                        .any(char::is_alphabetic)
            },
            &mut found,
        );
    }
    // 11. `Journal, Vol. N[,] No. M, pp. X-Y` articles (`Pace Environmental Law Review, Vol. 7, No. 1, pp. 3-22`).
    {
        static VOL_NO_AC: LazyLock<aho_corasick::AhoCorasick> =
            LazyLock::new(|| dfa_prefilter(&["Vol.", "Vol "]));
        static VOL_NO_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?-u:\b)[A-Z][A-Za-z &.'\u{2019}-]{2,70},[ \t]*Vol\.?[ \t]*\d{1,4},?[ \t]+No\.?[ \t]*\d{1,4},?[ \t]+pp?\.?[ \t]*\d{1,5}(?:[ \t]*[-\u{2013}][ \t]*\d{1,5})?"
            )
            .expect("journal vol no pp re")
        });
        scan_dfa_regex(
            value,
            &VOL_NO_AC,
            &VOL_NO_RE,
            Window::Line(80, 48),
            (Authority::Journal, "article_grammar"),
            |s, _| !in_case(s),
            &mut found,
        );
    }
    // 12. UK/Caribbean/AU tribunal dockets and reporters (`UKEAT/0023/15`, `SCCA 15 of 2010`, `(1993) 6 BPR 97457`).
    {
        static TRIB_AC: LazyLock<aho_corasick::AhoCorasick> =
            LazyLock::new(|| dfa_prefilter(&["UKEAT/", "SCCA "]));
        static TRIB_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?-u:\b)(?:UKEAT/\d{4}/\d{2,5}|SCCA[ \t]+(?:No\.?[ \t]+)?\d{1,4}[ \t]+of[ \t]+(?:19|20)\d{2})\b"
            )
            .expect("uk carib tribunal docket re")
        });
        scan_dfa_regex(
            value,
            &TRIB_AC,
            &TRIB_RE,
            Window::Line(4, 24),
            (Authority::Case, "court_file_grammar"),
            |s, _| !in_case(s),
            &mut found,
        );
        if value.contains(" BPR ") {
            static BPR_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
                regex::Regex::new(r"\((?P<year>(?:19|20)\d{2})\)[ \t]+(?P<volume>\d{1,3})[ \t]+(?P<reporter>BPR)[ \t]+(?P<page>\d{4,6})\b")
                    .expect("bpr reporter re")
            });
            for caps in BPR_RE.captures_iter(value) {
                let Some(whole) = caps.get(0) else { continue };
                if in_case(whole.start()) {
                    continue;
                }
                let mut reading = crate::classify::Reading::new(
                    Authority::Case,
                    Some(crate::model::Format::Reporter),
                    "reporter_grammar",
                );
                reading.jurisdiction = Some("au".to_owned());
                reading.fields.year = caps.name("year").map(|m| m.as_str().to_owned());
                reading.fields.volume = caps.name("volume").map(|m| m.as_str().to_owned());
                reading.fields.reporter = caps.name("reporter").map(|m| m.as_str().to_owned());
                reading.fields.page = caps.name("page").map(|m| m.as_str().to_owned());
                found.push(Anchor {
                    relaxed: false,
                    reading: Some(Box::new(reading)),
                    ..Anchor::new(whole.range(), (Authority::Case, "reporter_grammar"))
                });
            }
        }
    }
    // A year in parentheses right after a report and closing its sentence is that report's date ("410 U.S. 113
    // (1973). Roe at 240"), no article's.
    found.retain(|anchor| !anchor.family.is_some_and(|(_, reason)| reason == "article_grammar")
        || !value[anchor.span.clone()].split_once(')').is_some_and(|(_, after)| after.starts_with('.'))
        || !case_ranges().previous(anchor.span.start)
            .is_some_and(|end| value[end..anchor.span.start].trim().is_empty()));
    // An enactment the reproduced text of another names in its own history ("3 [Repealed, SOR/2009-223,
    // s. 4]", "(e) repealed AR 143/2011 s2 (4)") is that text's note, not a citation.
    found.retain(|anchor| !anchor.family.is_some_and(|(authority, _)| authority == Authority::Statute) || !{
        // Each character lowercases to at least one, whatever precedes it (but for a Greek sigma,
        // no letter of these words), so the thirteen read here come from the last sixteen.
        let before = value[..anchor.span.start].trim_end_matches([' ', ',']);
        let tail = before.char_indices().rev().nth(15).map_or(0, |(at, _)| at);
        let before = before[tail..].to_lowercase();
        before.ends_with("repealed") && !before.ends_with(" not repealed")
    });
    // 10. Space-less Indian Judgment Today (`JT 2007 (5) SC529`) and `Rule 65, F.R.Civ.P.`.
    if value.contains("JT ") {
        static IN_JT_COMPACT: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"\bJT[ \t]+(?:19|20)\d{2}[ \t]*\(\d{1,2}\)[ \t]*SC[ \t]*\d{1,5}\b")
                .expect("in jt compact")
        });
        for m in IN_JT_COMPACT.find_iter(value) {
            if !in_case(m.start()) {
                let hit = m.range();
                let reading = crate::classify::from_form(
                    value,
                    "cite.in.reports-extended",
                    "in_reports_grammar",
                    Authority::Case,
                    false,
                    &hit,
                    &[],
                );
                found.push(Anchor {
                    relaxed: false,
                    reading: reading.map(Box::new),
                    ..Anchor::new(hit, (Authority::Case, "in_reports_grammar"))
                });
            }
        }
    }
    if value.contains("Rule ") && (value.contains("F.R.") || value.contains("Fed. R.")) {
        static RULE_COMMA_FRCP: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"\bRule[ \t]+\d[0-9A-Za-z.:-]*(?:\([^()\n]{1,12}\))*,[ \t]*(?:Fed\.[ \t]*R\.[ \t]*(?:Civ|Crim|App|Evid|Bankr)\.[ \t]*P\.|F\.R\.(?:Civ|Crim|A|Evid|B)\.?P\.|F\.R\.E\.)"
            )
            .expect("rule comma frcp")
        });
        for m in RULE_COMMA_FRCP.find_iter(value) {
            if !in_case(m.start()) {
                found.push(Anchor {
                    relaxed: false,
                    reading: Some(Box::new(crate::classify::Reading::plain(
                        Authority::CourtRule,
                        "court_rules_grammar",
                        false,
                    ))),
                    ..Anchor::new(m.range(), (Authority::CourtRule, "court_rules_grammar"))
                });
            }
        }
    }
    if include_relaxed {
        let proper: Vec<Hit> = found.iter().filter(|a| !a.relaxed).map(|a| a.span.clone()).collect();
        found.retain(|a| !a.relaxed || !proper.iter().any(|p| a.span.start < p.end && p.start < a.span.end));
    }
    resolve(found, |anchor| &anchor.span)
}

fn inner_looks_like_court_date(inner: &str) -> bool {
    // Books do not put exact month+day dates inside bare `(Publisher, Year)` imprints.
    let mut words = inner.split_whitespace().peekable();
    while let Some(word) = words.next() {
        let is_month = matches!(
            word.trim_end_matches('.'),
            "Jan" | "Feb" | "Mar" | "Apr" | "May" | "Jun" | "Jul" | "Aug" | "Sep" | "Sept" | "Oct" | "Nov" | "Dec"
                | "January" | "February" | "March" | "April" | "June" | "July" | "August" | "September" | "October" | "November" | "December"
        );
        if is_month && words.peek().is_some_and(|next| next.starts_with(|c: char| c.is_ascii_digit())) {
            return true;
        }
    }
    const COURT_MARKERS: [&str; 12] = [
        "Cir.", "App.", "Dist.", "Ct.", "Bankr.", "S.D.", "N.D.", "E.D.", "W.D.", "M.D.", "C.D.", "D. ",
    ];
    if COURT_MARKERS.iter().any(|m| inner.contains(m)) {
        return true;
    }
    // Federal circuit shorthand like `CA8 2003`, `CA2 2010`, `BAP 2015`.
    let first_tok = inner.split_whitespace().next().unwrap_or("");
    if let Some(rest) = first_tok.strip_prefix("CA") {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
    }
    false
}

/// Whether a parenthetical matching a publisher/OSCOLA imprint is actually a court-date tail
/// (`(Minn. App. 2000)`, `(CA8 2003)`, `(D. Wyo. June 7, 2022)`) rather than a book imprint.
fn looks_like_court_date_imprint(matched: &str, style_slice: &str) -> bool {
    if style_slice.contains("Case ") && style_slice.contains("-cv-") {
        return true;
    }
    let inner = matched
        .trim()
        .strip_prefix('(')
        .and_then(|rest| rest.split(')').next())
        .unwrap_or(matched);
    inner_looks_like_court_date(inner)
}

fn prefix(value: &str, prefix: &str) -> bool {
    value.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix))
}

/// A journal's masthead and its recommended citation identify the document itself.
fn publication_metadata(text: &str, start: usize) -> bool {
    let before = &text[crate::text::window_start(text, start, 384)..start];
    let previous = before.trim_end().rsplit('\n').next().unwrap_or_default().trim();
    if prefix(previous, "Volume ") || previous.contains(" - Volume ") {
        return true;
    }
    let lower = before.to_ascii_lowercase();
    if lower.contains("cite this article") || lower.contains("suggested citation")
        || lower.contains("published reference") || lower.contains("recommended citation")
        || lower.contains("article reuse guidelines") || lower.contains("issn ")
    {
        return true;
    }
    // A journal line with volume and pages on the first page, without an
    // author or article title. A bare DOI in an ordinary note is a source.
    start <= 4096 && !previous.contains(['"', '\u{201c}', '\u{201d}', '\u{2018}', '\u{2019}'])
        && !previous.contains(". ")
        && previous.contains(['-', '\u{2013}'])
        && (previous.contains("Journal ") || previous.contains("Journal,"))
}

/// In a bibliography the DOI concludes the imprint after the quoted title.
/// The journal name or page range can wrap to the next line.
fn journal_before_doi(text: &str, at: usize) -> Option<usize> {
    let from = crate::text::window_start(text, at, 180);
    let before = &text[from..at];
    let (_, tail) = before.rsplit_once(['"', '\u{201d}', '\u{2019}', '\u{00bb}'])?;
    let imprint = tail.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    if imprint.contains("://") || imprint.contains([';', '>', '\u{201c}']) {
        return None;
    }
    (imprint.chars().any(char::is_alphabetic) && imprint.bytes().any(|b| b.is_ascii_digit()))
        .then_some(at - imprint.len())
}

/// A link without the sentence punctuation after it, or a closing bracket
/// that encloses it rather than belonging to it ("<https://example.org/a>.",
/// "[https://example.org/a]").
fn link_core(text: &str, mut link: Hit) -> Hit {
    // A link written without its scheme is found with the bracket that opens it.
    link.start = link.end - text[link.clone()].trim_start_matches(['<', ' ']).len();
    while let Some(last) = text[link.clone()].chars().next_back() {
        let unbalanced = |open: char| text[link.clone()].matches(open).count()
            < text[link.clone()].matches(last).count();
        let trailing = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '\u{2019}' | '\u{201d}' => true,
            ')' => unbalanced('('),
            ']' => unbalanced('['),
            '}' => unbalanced('{'),
            '>' => unbalanced('<'),
            _ => false,
        };
        if !trailing || link.end - last.len_utf8() <= link.start { break; }
        link.end -= last.len_utf8();
    }
    link
}

/// The end of a link and of the bracket that encloses it ("<url>", "[url]").
pub(super) fn link_end_with_closer(text: &str, link: &Hit) -> usize {
    let closer = match text[..link.start].chars().next_back() {
        Some('<') => '>',
        Some('[') => ']',
        _ => return link.end,
    };
    if text[link.end..].starts_with(closer) { link.end + closer.len_utf8() } else { link.end }
}

/// Only punctuation, brackets and spaces between one link and the next.
fn alternate_link(text: &str, end: usize, start: usize) -> bool {
    end <= start && text[end..start].chars().all(|character| javascript_whitespace(character)
        || ".,;:\\[<(".contains(character))
}

/// Where the words that introduce a link begin ("(June 2006), online: <"),
/// so the work they follow styles it; the link itself when none do.
pub(super) fn link_lead_start(text: &str, link_start: usize, floor: usize) -> usize {
    let end = link_start - text[..link_start].strip_suffix(['<', '[']).map_or(0, |_| 1);
    let from = floor.max(end.saturating_sub(200)).min(end);
    if from >= end {
        return link_start;
    }
    let window = &text.as_bytes()[from..end];
    // `attach.link` always ends with `(?:online...|available\s+at|at)\s*<?\s*$`,
    // so if the slice contains neither `"at"` nor `"online"` (ASCII case-insensitive), no start offset can match.
    let has_keyword = window.windows(2).any(|w| w.eq_ignore_ascii_case(b"at"))
        || window.windows(6).any(|w| w.eq_ignore_ascii_case(b"online"));
    if !has_keyword {
        return link_start;
    }
    let can_start_link_lead = |at: usize| -> bool {
        let b = text.as_bytes()[at];
        if b < 0x80 {
            matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c | b'(' | b',' | b'o' | b'O' | b'a' | b'A')
        } else {
            text[at..end].chars().next().is_some_and(javascript_whitespace)
        }
    };
    (from..end)
        .filter(|&at| text.is_char_boundary(at) && can_start_link_lead(at))
        .find(|&at| {
            LINK_LEAD
                .find_screened(&text[at..end])
                .is_some_and(|found| found.start() == 0 && found.end() == end - at)
        })
        .unwrap_or(link_start)
}

/// A link citation's extent: its own enclosing bracket and the alternate or
/// archived links written right after it, each with its bracket.
pub(super) fn online_extent(text: &str, link: &Hit, limit: usize) -> usize {
    let mut end = link_end_with_closer(text, link);
    while let Some(next) = ONLINE_SOURCE.find_all(&text[end..limit.max(end)]).next() {
        let next = link_core(text, end + next.start()..end + next.end());
        if !alternate_link(text, end, next.start) { break; }
        end = link_end_with_closer(text, &next);
    }
    // The date it was visited closes the link: "<...> (last visited 1 July 2024)", and an
    // explanation in parentheses after it belongs to the citation.
    let end = end + ACCESS_DATE.find_screened(&text[end..limit.max(end)]).map_or(0, |found| found.end());
    metadata::citation_parenthetical(text, end, limit.max(end)).map_or(end, |range| range.end)
}

/// Whether the journal grammar reads all of a core: the one family [`occurrence_family`] names a journal.
pub(super) fn journal_core(core: &str) -> bool {
    JOURNAL_PATTERN.find_screened(core).is_some_and(|hit| hit.start() == 0 && hit.end() == core.len())
}

fn extend_statutory_instrument_title(value: &str, end: usize) -> Option<usize> {
    static SI_SUFFIX: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^\s+\([A-Z][^()\n]{1,100}\)\s+(?:Regulations|Rules|Order|Scheme|Code|Directions|By-?laws),?\s+(?:1[6-9]|20)\d{2}\b(?:\s*\((?:Cth|Vic|NSW|Qld|SA|WA|Tas|N[TZI]|ACT|UK|Scot|Wales|Imp|Ire)\))?").unwrap()
    });
    let tail_end = crate::text::line_window_end(value, end, 140);
    let m = SI_SUFFIX.find(value.get(end..tail_end)?)?;
    Some(end + m.end())
}

/// Match an unparenthesized trailing jurisdiction qualifier after a statute year
/// (e.g. `Life Insurance Act 1945 Cth`, `Crimes Act 1958 Vic`).
fn extend_statute_jur_code(value: &str, end: usize) -> Option<usize> {
    if value[..end].ends_with(')') {
        return None;
    }
    let tail_end = crate::text::line_window_end(value, end, 24);
    let tail = value.get(end..tail_end)?;
    let ws = tail.len() - tail.trim_start_matches([' ', '\t', '\u{a0}']).len();
    if ws == 0 {
        return None;
    }
    let after_ws = &tail[ws..];
    const CODES: &[&str] = &[
        "N.S.W.", "C.T.H.", "Q.L.D.", "V.I.C.", "T.A.S.", "A.C.T.",
        "N.Z.", "N.I.", "U.K.", "S.A.", "W.A.", "N.T.",
        "Cth", "NSW", "Vic", "Qld", "Tas", "ACT", "Scot", "Wales", "Imp", "Ire",
        "SA", "WA", "NT", "NZ", "NI", "UK",
    ];
    for code in CODES {
        if let Some(rest) = after_ws.strip_prefix(code) {
            if rest.starts_with(|c: char| c.is_ascii_alphanumeric()) {
                continue;
            }
            let two_ascii_upper = code.bytes().filter(|b| b.is_ascii_alphabetic()).count() == 2
                && code.bytes().all(|b| b.is_ascii_uppercase() || b == b'.');
            if two_ascii_upper
                && rest.trim_start_matches([' ', '\t', '\u{a0}']).starts_with(|c: char| c.is_ascii_digit())
            {
                continue;
            }
            return Some(end + ws + code.len());
        }
    }
    None
}

/// Extend compact South African reports (`2012(8) BCLR 840 CC`, `2017(1) SA 468 SCA`, `2015 6 SA 388 (WCC)`)
/// over a trailing bare or parenthesized ZA court code.
fn extend_za_court_code(value: &str, end: usize) -> Option<usize> {
    let tail_end = crate::text::line_window_end(value, end, 16);
    let tail = value.get(end..tail_end)?;
    let ws = tail.len() - tail.trim_start_matches([' ', '\t']).len();
    if ws == 0 {
        return None;
    }
    let after_ws = &tail[ws..];
    const ZA_COURTS: &[&str] = &[
        "SECLD", "NWM", "SCA", "CPD", "WLD", "TPD", "NPD", "ECD", "WCC", "GNP", "GSP",
        "KZP", "KZD", "KZN", "ECG", "ECP", "ECM", "LAC", "CAC", "CC", "AD", "GJ", "GP",
        "FB", "NC", "LP", "MP", "LC",
    ];
    if let Some(inside) = after_ws.strip_prefix('(') {
        for code in ZA_COURTS {
            if let Some(rest) = inside.get(..code.len()).filter(|s| s.eq_ignore_ascii_case(code)).map(|_| &inside[code.len()..]) {
                if rest.starts_with(')') {
                    return Some(end + ws + 1 + code.len() + 1);
                }
            }
        }
    }
    for code in ZA_COURTS {
        if let Some(rest) = after_ws.strip_prefix(code) {
            if !rest.starts_with(|c: char| c.is_ascii_alphanumeric()) {
                return Some(end + ws + code.len());
            }
        }
    }
    None
}

/// Extend an `EU:C:YYYY:NNNN` ECLI match backward across a preceding CJEU/GC docket
/// (`T‑30/16, not published, `), or extend a CJEU docket forward across a trailing ECLI
/// (including spaced `EU:C: 2024: 72`) and paired outer parentheses.
fn extend_eu_case_ecli(value: &str, hit: &Hit) -> Option<Hit> {
    static EU_PREFIX: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?-u:\b)[CTF][-\u{2011}\u{2013}]\d{1,4}/\d{2}(?:\s*[PR])?,\s*(?:not\s+(?:yet\s+)?published,\s*)?(?:in\s+full,\s*)?$"
        ).expect("eu case prefix")
    });
    static EU_ECLI_SUFFIX: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"^,\s*(?:not\s+(?:yet\s+)?published,\s*)?(?:in\s+full,\s*)?(?:ECLI:)?EU:[CTFP]:\s*\d{4}:\s*\d{1,5}\b"
        ).expect("eu ecli suffix")
    });
    let matched = &value[hit.clone()];
    let mut start = hit.start;
    let mut end = hit.end;
    if matched.starts_with("EU:") || matched.starts_with("ECLI:") {
        let w_start = crate::text::line_window_start(value, hit.start, 72);
        if let Some(m) = EU_PREFIX.find(&value[w_start..hit.start]) {
            start = w_start + m.start();
        }
    } else {
        let w_end = crate::text::line_window_end(value, hit.end, 72);
        if let Some(m) = EU_ECLI_SUFFIX.find(&value[hit.end..w_end]) {
            end = hit.end + m.end();
        }
    }
    if start > 0 && value.as_bytes().get(start - 1) == Some(&b'(') && value.as_bytes().get(end) == Some(&b')') {
        start -= 1;
        end += 1;
    }
    (start < hit.start || end > hit.end).then_some(start..end)
}

fn extend_cap_statute_series(value: &str, end: usize) -> Option<(usize, Option<std::ops::Range<usize>>)> {
    static CAP_SERIES: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^(?:\s*,)?\s+(?:L\.?\s*F\.?\s*N\.?(?:\s*\([^)\n]{1,20}\))?|Laws\s+of\s+(?:the\s+)?(?:Federal\s+Republic\s+of\s+Nigeria|Federation\s+of\s+Nigeria|Northern\s+Nigeria|[A-Z][a-z]+(?:\s+[A-Z][a-z]+){0,2}\s+State))(?:\s*,?\s*(?P<year>(?:19|20)\d{2}))?\b").unwrap()
    });
    let tail_end = crate::text::line_window_end(value, end, 96);
    let tail = value.get(end..tail_end)?;
    if !tail.as_bytes().iter().any(|&b| b == b'L') {
        return None;
    }
    let caps = CAP_SERIES.captures(tail)?;
    let full = caps.get(0)?;
    let year = caps.name("year").map(|y| end + y.start()..end + y.end());
    Some((end + full.end(), year))
}

/// Extend Philippine `G.R. No.` / `G.R. Nos.` past docket ranges/conjunctions (`-20 & 108037-39`)
/// and promulgated date (`, July 22, 2003` or `, 23 March 2022`).
fn extend_ph_gr_tail(value: &str, end: usize) -> Option<(usize, usize, Option<std::ops::Range<usize>>)> {
    static PH_GR_TAIL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"^(?P<docket>(?:\s*[-–]\s*\d{1,5})?(?:\s*(?:&|and)\s*(?:L-)?\d{1,6}(?:\s*[-–]\s*\d{1,5})?)*)(?:\s*,\s*(?:(?:Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|June?|July?|Aug(?:ust)?|Sept?(?:ember)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?)\.?\s+\d{1,2}\s*,\s*|\d{1,2}\s+(?:Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|June?|July?|Aug(?:ust)?|Sept?(?:ember)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?)\.?\s+)(?P<year>(?:19|20)\d{2})\b)?"
        ).expect("ph gr tail")
    });
    let tail_end = crate::text::line_window_end(value, end, 72);
    let tail = value.get(end..tail_end)?;
    let caps = PH_GR_TAIL.captures(tail)?;
    let full = caps.get(0)?;
    if full.is_empty() {
        return None;
    }
    let gr_end = end + caps.name("docket").map_or(0, |m| m.end());
    let year = caps.name("year").map(|y| end + y.start()..end + y.end());
    Some((end + full.end(), gr_end, year))
}

/// A core's occurrence family, not its registry identity.
pub(super) fn occurrence_family(core: &str) -> Family {
    if journal_core(core) {
        return (Authority::Journal, "journal_grammar");
    }
    if let Some(captures) = crate::classify::ROUTING.captures(core)
        .filter(|c| c.get(0).is_some_and(|m| m.range() == (0..core.len())))
    {
        return if captures.name("ca_statute").is_some() {
            (Authority::Statute, "provider_statute_routing")
        } else { (Authority::Case, "provider_routing") };
    }
    if super::anchors::is_reporter_splitter_whole(core) {
        return (Authority::Case, "reporter_grammar");
    }
    (if core.to_ascii_lowercase().contains("canlii") { Authority::Case } else { Authority::Unknown }, "citation_grammar")
}

pub(super) fn warm() {
    index::warm();
    // Links have a separate reader that also handles archived copies.
    for form in FORMS
        .iter()
        .filter(|form| form.id != "cite.url")
    {
        form.grammar();
    }
}
