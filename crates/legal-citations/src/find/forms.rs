//! Match citation forms declared by the grammar corpus and reconcile overlapping spans.

mod index;
use index::{
    TRIG_DOCKET, TRIG_COMMONWEALTH_DOCKET, TRIG_AUTHOR_YEAR,
    TRIG_LAW_REFORM, TRIG_PARL_PAPER, TRIG_ENCYCLOPEDIA, TRIG_DICTIONARY, TRIG_MY_STATUTE,
    TRIG_CIVIL_COURT, TRIG_CA_SEC, TRIG_CA_RULES, TRIG_EDITION, TRIG_VOL, TRIG_UKEAT, TRIG_BPR, TRIG_URL, TRIG_FED_DOCKET,
    TRIG_REGNAL, TRIG_PAPER, TRIG_EU, TRIG_FOREIGN_US_CODE, TRIG_IN_PROCEEDING, TRIG_CORRESPONDENCE, TRIG_MANUSCRIPT,
    TRIG_PARL_CW, TRIG_CA_COURT_FILE, TRIG_US_STATE_CODES, TRIG_US_CONST, TRIG_UK_ET, TRIG_UK_INSTR, TRIG_ECHR,
    TREATY_LITERALS, TRIG_ACT_NO, TRIG_BB_JOUR, TRIG_BOOK, TRIG_CHICAGO_NO, TRIG_DATABASE,
    TRIG_ED_YR, TRIG_INTL, TRIG_JOURNAL, TRIG_PUB, TRIG_RSC_YEARLESS, TRIG_SUBSIDIARY,
    TRIG_INSTRUMENT, TRIG_TREATY, TRIG_UNREP_WORD, TRIG_US_CODE, TRIG_US_LEGISLATIVE, TRIG_US_RULE,
    TRIG_UK_NOMINATE, TRIG_INTL_RES, TRIG_CW_SUBSERIES, TRIG_EU_CASE_EXTRA,
    TRIG_STATUTE_CAP, TRIG_TREATY_SPELLED, TRIG_INTL_COMM, TRIG_ZA_REPORTS,
};

use super::{
    authored_work_above, case_style_start_above, matched_style_above, statute_style_start_above,
    styled_floor, work_style_start_above, Anchor, CaseFloors, Hit, ACCESS_DATE, CHARTER,
    JOURNAL_PATTERN, LINK_LEAD, ONLINE_SOURCE, QUOTED_WORK,
};
use crate::metadata;
use crate::model::Authority;
use crate::prefilter::{backtracking, linear};
use crate::text::{has_year_bytes, is_year_bytes, javascript_whitespace, re_static};
use crate::CitationStyle;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use std::cell::OnceCell;
use std::sync::{LazyLock, OnceLock};

#[inline]
fn shift_match(hit: &mut Hit, groups: &mut [(&'static str, Hit)], offset: usize) {
    hit.start += offset;
    hit.end += offset;
    for (_, g) in groups {
        g.start += offset;
        g.end += offset;
    }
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
            if tail[k..].get(..4).is_some_and(is_year_bytes) {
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

const MONTH_PAT: &str = r"(?:Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|June?|July?|Aug(?:ust)?|Sept?(?:ember)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?)";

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
            Grammar::Linear(g) if !self.source.captures => g.find_iter(text).map(|f| (f.range(), Vec::new())).collect(),
            Grammar::Linear(g) => g.captures_iter(text).map(|c| (
                c.get(0).unwrap().range(),
                g.capture_names().flatten().filter_map(|n| c.name(n).map(|m| (n, m.range()))).collect(),
            )).collect(),
            Grammar::Backtracking(g) if !self.source.captures => g.find_iter(text).flatten().map(|f| (f.range(), Vec::new())).collect(),
            Grammar::Backtracking(g) => g.captures_iter(text).flatten().map(|c| (
                c.get(0).unwrap().range(),
                g.capture_names().flatten().filter_map(|n| c.name(n).map(|m| (n, m.range()))).collect(),
            )).collect(),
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
    let trimmed = text.trim();
    if trimmed.is_empty() { return false; }
    if trimmed.ends_with(':') && !trimmed[..trimmed.len() - 1].contains(char::is_whitespace) { return true; }
    if !trimmed.bytes().any(|b| b.is_ascii_digit()) { return false; }
    let postal = trimmed.as_bytes().windows(7).any(|c| {
        c[0].is_ascii_uppercase() && c[1].is_ascii_digit() && c[2].is_ascii_uppercase()
            && c[3] == b' ' && c[4].is_ascii_digit() && c[5].is_ascii_uppercase() && c[6].is_ascii_digit()
    });
    let mut prev = "";
    if postal || trimmed.split_whitespace().any(|w| { let hit = prev == "Suite" && w.starts_with(|c: char| c.is_ascii_digit()); prev = w; hit }) {
        return true;
    }
    const LABELS: [&str; 6] = ["Tel", "Telephone", "Phone", "Fax", "Facsimile", "Ph"];
    text.match_indices(|c: char| c.is_ascii_uppercase()).any(|(at, _)| {
        let word = text[at..].split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
        let rest = &text[at + word.len()..];
        let number = if word.len() == 1 { rest.strip_prefix(": ") } else {
            Some(rest.trim_start_matches(['.', ':', ' '])).filter(|n| n.len() < rest.len())
        };
        (LABELS.contains(&word) || matches!(word, "T" | "F"))
            && !text[..at].chars().next_back().is_some_and(char::is_alphanumeric)
            && number.is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit() || c == '('))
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
    let s = ["pp.", "p.", "para.", "§"].into_iter().find_map(|k| rest.strip_prefix(k))
        .or_else(|| rest.strip_prefix("at").or_else(|| rest.strip_prefix("para"))
            .filter(|s| s.starts_with([' ', '\t', '\u{00a0}'])));
    s.is_some_and(|s| {
        let t = s.trim_start_matches([' ', '\t', '\u{00a0}']);
        t.starts_with(|c: char| c.is_ascii_digit()) || t.starts_with("XXX")
    })
}

fn follows_online(after: &str) -> bool {
    let bytes = after.as_bytes();
    let end = bytes.iter().take(64).position(|&b| b == b';' || b == b'\n').unwrap_or(bytes.len().min(64));
    bytes[..end].windows(8).any(|w| w.eq_ignore_ascii_case(b", online") || w.eq_ignore_ascii_case(b" online:") || w.eq_ignore_ascii_case(b" online "))
}

fn merge_windows(mut windows: Vec<Hit>) -> Vec<Hit> {
    windows.sort_unstable_by_key(|w| w.start);
    windows.dedup_by(|next, cur| { if next.start > cur.end { return false; } cur.end = cur.end.max(next.end); true });
    windows
}

fn title_year_follows(after: &str) -> bool {
    let after = after.strip_prefix(',').unwrap_or(after);
    let trimmed = after.trim_start();
    if trimmed.len() == after.len() { return false; }
    let after_of = ["of", "L.F.N.", "LFN"].into_iter().find_map(|p| {
        trimmed.strip_prefix(p).and_then(|r| {
            let t = r.trim_start();
            (t.len() < r.len()).then_some(t)
        })
    }).unwrap_or(trimmed);
    after_of.as_bytes().get(..4).is_some_and(is_year_bytes)
        && after_of[4..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_')
}

fn retain_mask<T>(items: &mut Vec<T>, keep: Vec<bool>) {
    if keep.iter().any(|&k| !k) {
        let mut iter = keep.into_iter();
        items.retain(|_| iter.next().unwrap_or(true));
    }
}

/// Merge sorted-or-unsorted windows and run `form.matches` once per merged window.
fn run_windowed(value: &str, form: &'static CitationForm, windows: Vec<Hit>, keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool)
    -> Vec<(Hit, Vec<(&'static str, Hit)>)> {
    let mut out = Vec::new();
    for w in merge_windows(windows) {
        for (mut hit, mut gs) in form.matches(&value[w.start..w.end]) {
            shift_match(&mut hit, &mut gs, w.start);
            if keep(&hit, &gs) { out.push((hit, gs)); }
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

fn find_paren_bound(bytes: &[u8], start: usize, bound: usize, step: isize) -> Option<usize> {
    let (push, pop, mut depth, mut i) = if step < 0 { (b')', b'(', 0i32, start) } else { (b'(', b')', 0i32, start) };
    while (step < 0 && i > bound) || (step > 0 && i < bound) {
        if step < 0 { i -= 1; }
        match bytes[i] {
            b'\n' => return None,
            b if b == push => depth += 1,
            b if b == pop => if depth == 0 { return Some(if step > 0 { i + 1 } else { i }); } else { depth -= 1; },
            _ => {}
        }
        if step > 0 { i += 1; }
    }
    None
}

fn scan_trig_regex(
    value: &str,
    hits: impl IntoIterator<Item = (usize, usize)>,
    re: &regex::Regex,
    window: Window,
    family: Family,
    mut accept: impl FnMut(usize, &str) -> bool,
    found: &mut Vec<Anchor>,
) {
    let mut prev_end = 0usize;
    for (m_start, m_end) in hits {
        if m_start < prev_end { continue; }
        let span = match window {
            Window::Line(pre, post) => crate::text::line_window_start(value, m_start, pre)
                ..crate::text::line_window_end(value, m_end, post),
            Window::Text(pre, post) => char_window(value, m_start, m_end, pre, post),
        };
        let w_start = span.start.max(prev_end);
        if let Some(hit) = re.find(&value[w_start..span.end]) {
            let (s, e) = (w_start + hit.start(), w_start + hit.end());
            if accept(s, &value[s..e]) {
                prev_end = e;
                found.push(Anchor::new(s..e, family));
            }
        }
    }
}

fn dfa_prefilter(needles: &[&str]) -> aho_corasick::AhoCorasick {
    // Default builder selects AVX2/SIMD Teddy for <=64 patterns instead of byte-by-byte DFA.
    aho_corasick::AhoCorasick::new(needles).expect("prefilter")
}

macro_rules! dfa_pre {
    ($words:expr) => {{
        static PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| dfa_prefilter($words));
        &PRE
    }};
}

fn form_prefilter_matches(id: &str, value: &str) -> bool {
    match id {
        "cite.secondary.coursepack" => dfa_pre!(&["Coursepack", "coursepack", "Faculty", "Facult"]).is_match(value),
        "cite.parliamentary.record" => dfa_pre!(&["Journals", "Order Paper", "Notice Paper", "Feuilleton",
            "Votes and Proceedings", "s-verbaux", "Sessional Paper", "Official Report of Debates", "Journal des"]).is_match(value),
        "cite.foreign.french-instrument" => dfa_pre!(&["Loi ", "Ordonnance ", "cret ", "Arr"]).is_match(value),
        "cite.journal.bracket-year" => dfa_pre!(&["] RTD", "] D", "] JCP", "] Gaz", "] Rev", "] RDI", "] LPA"]).is_match(value),
        "cite.foreign.commonwealth-parliament" => re_static!(
            r"(?-u:\b)(?:Parliamentary\s+Debates|Hansard|Parl(?:iamentary)?\s+Paper\s+No|H[CL]\s+Deb|Ministerial\s+Document\s+Service|B\d{1,3}-(?:1[6-9]|20)\d{2}\b)"
        ).is_match(value),
        "cite.secondary.intellectual-property" => re_static!(
            r"(?-u:\b)(?:Patent\s+|(?:Can|USA|US|UK|EU)\s+(?:No\s+)?(?:TMA)?\d{5}|USA\s+[A-Za-z]{2,4}\d{6})"
        ).is_match(value),
        "cite.secondary.report" => re_static!(
            r#"(?-u:\b)(?:Report\s+\(|Project\s+No\s+\d|Gazette\s+(?:1[6-9]|20)\d{2}|Hansard,)|[”"],\s*(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)"#
        ).is_match(value),
        _ => true,
    }
}

#[inline]
fn to_windows(value: &str, spans: &[(usize, usize)], pre: usize, post: usize) -> Vec<Hit> {
    spans.iter().map(|&(s, e)| char_window(value, s, e, pre, post)).collect()
}

fn closing_quote_end(bytes: &[u8], i: usize, single: bool, guillemet: bool) -> Option<usize> {
    match bytes[i] {
        b'"' => Some(i + 1),
        b'\'' if single => Some(i + 1),
        0xE2 if bytes.get(i + 1..i + 3).is_some_and(|t| t == [0x80, 0x9D] || (single && t == [0x80, 0x99])) => Some(i + 3),
        0xC2 if guillemet && bytes.get(i + 1) == Some(&0xBB) => Some(i + 2),
        _ => None,
    }
}

pub(super) fn form_anchors(
    value: &str,
    cores: &[Anchor],
    styles: Option<&[CitationStyle]>,
    include_relaxed: bool,
    jurisdictions: Option<&[String]>,
    primary_jur: Option<&str>,
    tier: crate::Tier,
) -> Vec<Anchor> {
    let mut found = Vec::new();
    static FORM_TIMING: OnceLock<bool> = OnceLock::new();
    let time_forms = *FORM_TIMING.get_or_init(|| std::env::var_os("LEGALPDF_FORM_TIMING").is_some());
    let t_screen = time_forms.then(std::time::Instant::now);
    let moderate = matches!(tier, crate::Tier::Moderate | crate::Tier::Aggressive);
    let (trig_hits, candidates) = index::scan(value, moderate, jurisdictions);
    if let Some(t0) = t_screen {
        crate::prof::record_form("form triggers", t0.elapsed().as_nanos() as u64);
    }
    let floors = CaseFloors::new(value);
    // Exclude cases from the spans and work titles of forms that cannot contain them.
    let cases = OnceCell::new();
    let case_ranges = || cases.get_or_init(|| super::CitationRanges::new(
        cores.iter().filter(|core| core.is_case()).map(|core| core.span.clone())
    ));
    let in_case = |at: usize| case_ranges().overlaps(&(at..at + 1));
    let overlaps_case = |start, end| case_ranges().overlaps(&(start..end));
    let has_work_prefix = |start: usize, allow_authored: bool, allow_quoted: bool| -> bool {
        let floor = styled_floor(value, 0, super::style::work_prefix_end(value, start));
        let slice = &value[floor..start];
        let authored = if allow_authored && slice.as_bytes().contains(&b',') {
            authored_work_above(value, start, floor)
        } else {
            start
        };
        let (work_start, from_quoted) = if authored < start {
            (authored, false)
        } else if allow_quoted && slice.contains(['"', '\u{201c}', '\u{201d}', '\'', '\u{2018}', '\u{2019}', '\u{00ab}']) {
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
    // Single pass for closing-quote + parenthetical windows shared by `dated` and `news`.
    // Tuple: `(quote_start, immediate_paren, window_end)`.
    let quote_paren_hits: OnceCell<Vec<(usize, bool, usize)>> = OnceCell::new();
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
                // A parenthetical `(Petition No. 6 of 2014)` right after a case core is explanatory metadata, not a second case,
                // and bracketed ECSC sitting-digest headers (`[BVIHCMAP2013/0024]`) are digest headers rather than citations.
                "commonwealth_docket_grammar" => !(matched.starts_with("Petition ")
                    && value[..start].ends_with('(')
                    && case_ranges().previous(start).is_some_and(|e| value[e..start].trim() == "("))
                    && !(form.id == "cite.carib.case"
                        && start > 0
                        && value.as_bytes()[start - 1] == b'['
                        && value.as_bytes().get(hit.end) == Some(&b']')
                        && !matched.starts_with("CV ")
                        && !matched.starts_with("SCCivApp")),
                // Do not let `No. L-...` inside `G.R. No. L-47915, January 7, 1987` preempt `cite.database`.
                "ph_admin_matter_grammar" => {
                    let before = value[..start].trim_end();
                    !(before.ends_with("G.R.") || before.ends_with("G.R") || before.ends_with("GR.") || before.ends_with("GR"))
                },
                // Philippine Commonwealth Acts (`C.A. No. 650`) do not carry an `of YYYY` docket suffix.
                "ph_statute_grammar" => !(matched.starts_with("C.A.")
                    && value[hit.end..].trim_start().strip_prefix("of").is_some_and(|rest| {
                        let r = rest.trim_start();
                        r.as_bytes().get(..4).is_some_and(is_year_bytes) && (r.starts_with("19") || r.starts_with("20"))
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
                    && {
                        let allow_quoted = [
                            "publisher_imprint", "city_comma_imprint", "collection_year",
                            "bare_ed_imprint", "bb_book_imprint", "year_press_imprint",
                        ].into_iter().any(read);
                        !(allow_quoted || read("oscola_imprint") || read("aglc_imprint"))
                            || (!looks_like_court_date_imprint(matched, &value[crate::text::window_start(value, start, 120)..start])
                                && has_work_prefix(start, true, allow_quoted))
                    },
                // The Charter's name before its enacting instrument styles that citation; it is no other.
                "constitution_name_grammar" => !CHARTER.captures(&value[start..crate::text::window_end(value, start, 256)]).is_some_and(|captures|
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
                "book_edition_grammar" => value[work_style_start_above(value, start, styled_floor(value, 0, start))..start]
                    .chars().any(char::is_alphabetic),
                "news_grammar" => !value[..start].trim_end().strip_suffix(['\'', '\u{2019}']).is_some_and(|p| p.ends_with(['s', 'S'])),
                "report_grammar" => {
                    let after = &value[hit.end..];
                    let line_before = &value[value[..start].rfind('\n').map_or(0, |n| n + 1)..start];
                    let in_short_brackets = value[..start].ends_with('[') && after.contains(']')
                        && !after[..after.find(']').unwrap_or(after.len())].contains('\n');
                    let before_backref = after.split('\n').next().is_some_and(|line| {
                        crate::text::starts_ascii_ci(
                            line.trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == ' '),
                            &[", supra", ", ibid", ", id"],
                        )
                    });
                    let coordinated = ["SOC", "RRA", "Request"].iter().any(|p| matched.starts_with(p))
                        && line_before.trim_end().ends_with(" and");
                    let contains_treaty_series = [
                        "UNTS", "I.L.M.", "ILM", "LNTS", "TIAS", "UKTS", "CTS", "ATS", "CETS", "ETS",
                    ]
                    .iter()
                    .any(|marker| {
                        matched.match_indices(marker).any(|(pos, _)| {
                            let before_ok = pos == 0 || !matched.as_bytes()[pos - 1].is_ascii_alphanumeric();
                            let after_idx = pos + marker.len();
                            let after_ok = after_idx == matched.len()
                                || !matched.as_bytes()[after_idx].is_ascii_alphanumeric();
                            before_ok && after_ok
                        })
                    });
                    !in_short_brackets && !before_backref && !coordinated && !contains_treaty_series
                        && (matched.starts_with('(')
                        || ["SOC", "RRA", "Request", "AUC", "AER", "Budget"]
                            .iter()
                            .any(|prefix| matched.starts_with(prefix))
                        || value[work_style_start_above(value, start, styled_floor(value, 0, start))..start]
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
                "title_year_statute_grammar" => !(matched.ends_with(|c: char| c.is_ascii_digit())
                    && value[hit.end..].strip_prefix('/').is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))),
                "numbered_statute_grammar" => !(matched.starts_with("Decision")
                    && matched.ends_with(|c: char| c.is_ascii_digit())
                    && value[hit.end..].strip_prefix('/').is_some_and(|r| r.starts_with(|c: char| c.is_ascii_alphabetic()))),
                "international_case_grammar" => !(matched.len() == 9
                    && matched.starts_with("ECHR 20")
                    && !value[hit.end..].starts_with([';', ',', '.', ')'])),
                _ => true,
            };
            reason_ok && match form.source.prefix {
                legal_grammar::PrefixGuard::None => true,
                legal_grammar::PrefixGuard::Authored => has_work_prefix(start, true, false),
                legal_grammar::PrefixGuard::Quoted => has_work_prefix(start, false, true),
                legal_grammar::PrefixGuard::Work => has_work_prefix(start, true, true),
            }
        };
        if !form_prefilter_matches(form.id, value) { continue; }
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
            ("cite.foreign.civil-court", TRIG_CIVIL_COURT, 64, 64),
            ("cite.ca.securities", TRIG_CA_SEC, 32, 48),
            ("cite.secondary.manuscript", TRIG_MANUSCRIPT, 120, 16),
            ("cite.foreign.us-code", TRIG_FOREIGN_US_CODE, 140, 96),
            ("cite.ca.court-file", TRIG_CA_COURT_FILE, 64, 120),
            ("cite.foreign.us-constitution", TRIG_US_CONST, 24, 72),
            ("cite.us.state-codes", TRIG_US_STATE_CODES, 16, 64),
            ("cite.parliamentary.commonwealth", TRIG_PARL_CW, 16, 128),
            ("cite.secondary.paper", TRIG_PAPER, 48, 250),
            ("cite.in.numbered-proceeding", TRIG_IN_PROCEEDING, 100, 32),
            ("cite.secondary.correspondence", TRIG_CORRESPONDENCE, 20, 240),
            ("cite.uk.employment-tribunal", TRIG_UK_ET, 10, 4),
            ("cite.uk.nominate", TRIG_UK_NOMINATE, 16, 40),
            ("cite.intl.resolution", TRIG_INTL_RES, 24, 64),
            ("cite.commonwealth.subseries", TRIG_CW_SUBSERIES, 24, 48),
            ("cite.treaty.spelled", TRIG_TREATY_SPELLED, 24, 64),
            ("cite.international.communication", TRIG_INTL_COMM, 24, 80),
        ];
        let bytes = value.as_bytes();
        let hits: Vec<(Hit, Vec<(&'static str, Hit)>)> = if let Some(&(_, bucket, pre, post)) = SIMPLE_WINDOWS.iter().find(|&&(id, ..)| id == form.id) {
            if trig_hits[bucket].is_empty() {
                Vec::new()
            } else {
                run_windowed(value, form, to_windows(value, &trig_hits[bucket], pre, post), &keep)
            }
        } else { match form.id {
            "cite.ca.court-rules" => {
                let windows = trig_hits[TRIG_CA_RULES].iter().filter_map(|&(s, e)| {
                    let ok = match &bytes[s..e] {
                        b"CPR " => bytes[e..(e + 20).min(bytes.len())].iter().any(u8::is_ascii_digit),
                        b"Rules" => {
                            let tail = &bytes[e..(e + 120).min(bytes.len())];
                            has_year_bytes(tail)
                                || tail.windows(3).any(|w| w[0] == b',' && w[1] == b' ' && matches!(w[2], b'r' | b'R'))
                                || (tail.contains(&b',') && tail.iter().any(u8::is_ascii_digit))
                                || bytes[s.saturating_sub(12)..s].ends_with(b"Procedure ")
                                || bytes[s.saturating_sub(8)..s].ends_with(b"Court ")
                        }
                        _ => true,
                    };
                    ok.then(|| char_window(value, s, e, 120, 80))
                }).collect();
                run_windowed(value, form, windows, &keep)
            }
            "cite.secondary.law-reform" => {
                let windows = trig_hits[TRIG_LAW_REFORM].iter().filter_map(|&(s, e)| {
                    let w = char_window(value, s, e, 48, 160);
                    let slice = &bytes[w.clone()];
                    let ok = match bytes[s] {
                        b'D' => bytes[e..(e + 8).min(bytes.len())].iter().any(u8::is_ascii_digit),
                        b'A' if bytes[s + 1] != b'g' && bytes[s + 1] != b's' => slice.iter().any(u8::is_ascii_digit),
                        b'S' if bytes[s + 1] == b'O' => slice.iter().any(u8::is_ascii_digit),
                        b'R' if bytes[s + 1] != b'e' || bytes.get(s + 2) == Some(&b'q') => slice.iter().any(u8::is_ascii_digit),
                        b'B' if bytes[s + 1] == b'u' && bytes.get(s + 2) == Some(&b'd') => slice.iter().any(u8::is_ascii_digit),
                        _ => slice.contains(&b'(') && has_year_bytes(slice),
                    };
                    ok.then_some(w)
                }).collect();
                run_windowed(value, form, windows, &keep)
            }
            // The Charter's enacting instrument is its core; the title before it styles it. Without its title or "Part I
            // of", the instrument is the Constitution Act, 1982 or the Canada Act 1982 itself, not the Charter.
            "cite.ca.charter" => form.matches(value).into_iter().filter_map(|(_, groups)| {
                let source = groups.iter().find(|(name, _)| *name == "source")?.1.clone();
                let styled = groups.iter().any(|(name, _)| *name == "title");
                (styled || value[source.clone()].starts_with("Part") || value[source.clone()].starts_with("partie"))
                    .then_some((source, groups))
            }).collect(),
            "cite.secondary.periodical" => {
                let windows = memchr::memchr3_iter(b'"', b'\'', 0xE2, bytes).filter_map(|i| {
                    let after = closing_quote_end(bytes, i, true, false)?;
                    let next = after + if bytes.get(after..after + 2) == Some(b", ") { 2 } else if bytes.get(after) == Some(&b' ') { 1 } else { return None };
                    let b = *bytes.get(next)?;
                    let w_end = crate::text::window_end(value, after, 180);
                    ((b.is_ascii_uppercase() || b == b'[' || b == b't') && bytes[next..w_end].contains(&b'(')).then_some(i..w_end)
                }).collect();
                run_windowed(value, form, windows, &keep)
            }
            "cite.journal.article" => {
                struct JournalRegexes {
                    paren_paged: regex::Regex, paren_unpaged: regex::Regex, paren_open: regex::Regex,
                    quote: regex::Regex, vancouver: regex::Regex,
                }
                static ART_RE: LazyLock<JournalRegexes> = LazyLock::new(|| {
                    const JWORD: &str = r"[A-Z\u{00c0}-\u{00d6}\u{00d8}-\u{00de}][A-Za-z\u{00c0}-\u{024f}&.'\u{2019}\-]*:?";
                    const JWORD_NO_DOT: &str = r"[A-Z\u{00c0}-\u{00d6}\u{00d8}-\u{00de}](?:[A-Za-z\u{00c0}-\u{024f}&.'\u{2019}\-]*[A-Za-z\u{00c0}-\u{024f}&'\u{2019}\-:])?";
                    const JCONN: &str = r"&|of|the|and|in|for|on|to|with|from|by|into|over|de|du|des|la|le|et|au|aux|\u{00e0}|sur|l['\u{2019}]|d['\u{2019}]|del|della|di|der|f\u{00fc}r|und|y|e|zur";
                    const APAGE: &str = r"(?:[A-Za-z]{1,6}(?:\.[a-z0-9]{1,8})*\.\d{1,10}|[A-Za-z]{1,6}\d{1,10}|\d{1,16})";
                    let jtitle = format!("{JWORD}(?:(?:,?\\s+|\\s*/\\s*)(?:{JWORD}|{JCONN})){{0,30}}");
                    let jtitle_nodot = format!("(?:{JWORD}(?:(?:,?\\s+|\\s*/\\s*)(?:{JWORD}|{JCONN})){{0,29}}(?:,?\\s+|\\s*/\\s*)(?:{JWORD_NO_DOT}|{JCONN})|{JWORD_NO_DOT})");
                    let compile = |pat: String| regex::RegexBuilder::new(&pat).size_limit(8 << 20).build().expect("journal article linear");
                    JournalRegexes {
                        paren_paged: compile(format!(
                            r"^\((?:{MONTH_PAT}\.?\s+)?(?P<year>(?:1[6-9]|20)\d{{2}}(?:\s*[-\u{{2013}}]\s*(?:1[6-9]|20)?\d{{2}})?)\)\s*[,.]?\s*(?:(?P<volume>\d{{1,4}}(?:[/\u{{2013}}-]\d{{1,4}})?)(?:\s*[:(.-]\s*[0-9A-Za-z]{{1,8}}(?:[/.\u{{2013}}\-][0-9A-Za-z]{{1,8}})*\)?)?(?:\s*\([0-9A-Za-z\u{{2013}}\-]{{1,8}}\))?,?\s+)?(?P<journal>{jtitle}(?:\s*\((?:\d[a-z]{{0,2}}|[A-Za-z]{{1,20}})\))?)\s*,?\s+(?:pp?\.?\s*)?(?P<page>{APAGE})\b"
                        )),
                        paren_unpaged: compile(format!(
                            r#"^\((?P<unpaged_year>(?:1[6-9]|20)\d{{2}})\)\s*[,.]?\s*(?:(?P<unpaged_volume>\d{{1,4}}(?:[/\u{{2013}}-]\d{{1,4}})?)(?:\s*[:(.-]\s*[0-9A-Za-z]{{1,8}}\)?)?,?\s+)?(?P<unpaged_journal>{jtitle})\)?(?P<__look>\s*(?:at\s+\d|\[[Ff]orthcoming|\[["\u{{201c}}A-Z]|\(no\s+page))"#
                        )),
                        paren_open: compile(format!(
                            r"^\((?P<open_year>(?:1[6-9]|20)\d{{2}})\)\s*[,.]?\s*(?P<open_volume>\d{{1,4}}(?:[/\u{{2013}}-]\d{{1,4}})?)(?:\s*[:(.-]\s*[0-9A-Za-z]{{1,8}}\)?)?,?\s+(?P<open_journal>{jtitle_nodot})(?P<__look>\s*(?:[.;)\[]|,\s*(?:online|available)\b|\(|$))"
                        )),
                        quote: compile(format!(
                            r"^(?:(?P<bare_volume>\d{{1,4}}):\s*(?P<bare_issue>[0-9A-Za-z]{{1,8}})\s+(?P<bare_journal>{jtitle})\s+(?P<bare_page>{APAGE})\b|(?P<late_volume>\d{{1,4}}):\s*[0-9A-Za-z]{{1,8}}\s+(?P<late_journal>{jtitle})\s+\((?P<late_year>(?:1[6-9]|20)\d{{2}})\)\s+(?P<late_page>{APAGE})\b|(?P<hybrid_volume>\d{{1,4}}(?:[/\u{{2013}}-]\d{{1,4}})?)(?:\s*:\s*[0-9A-Za-z]{{1,8}})?\s+(?P<hybrid_journal>{jtitle})\s+(?:pp?\.?\s*)?(?P<hybrid_page>{APAGE})\s*\((?P<hybrid_year>(?:1[6-9]|20)\d{{2}})\)|(?P<postyear_vol>\d{{1,4}})\s+(?P<postyear_journal>{JWORD}(?:\s+(?:{JWORD}|&|of|the|and|in|for|on|to|de|du|des|la|le|et)){{1,12}})\s+(?P<postyear_page>{APAGE})\b)"
                        )),
                        vancouver: compile(format!(
                            r"\b(?P<vancouver_journal>[A-Z\u{{00c0}}-\u{{00d6}}\u{{00d8}}-\u{{00de}}][A-Za-z\u{{00c0}}-\u{{024f}}.&-]{{1,20}}(?:\s+[A-Z\u{{00c0}}-\u{{00d6}}\u{{00d8}}-\u{{00de}}][A-Za-z\u{{00c0}}-\u{{024f}}.&-]{{1,20}}){{1,5}})\.\s+(?P<vancouver_year>(?:19|20)\d{{2}})(?:\s+[A-Z][a-z]{{2,8}}(?:\s+\d{{1,2}})?)?;\s*(?P<vancouver_vol>\d{{1,4}})(?:\(\d+\))?:(?P<vancouver_page>{APAGE})\b"
                        )),
                    }
                });
                let collect_caps = |re: &'static regex::Regex, caps: regex::Captures<'_>, base: usize| {
                    let end = caps.name("__look").map_or_else(|| caps.get(0).unwrap().end(), |l| l.start());
                    let groups: Vec<_> = re.capture_names().flatten().filter(|n| !n.starts_with("__"))
                        .filter_map(|n| caps.name(n).map(|m| (n, base + m.start()..base + m.end()))).collect();
                    (base + caps.get(0).unwrap().start()..base + end, groups)
                };
                let art_re = &*ART_RE;
                let mut art_hits: Vec<(Hit, Vec<(&'static str, Hit)>)> = Vec::new();
                let mut prev_paren_end = 0usize;
                for i in memchr::memchr_iter(b'(', bytes) {
                    if i < prev_paren_end { continue; }
                    let Some(&b1) = bytes.get(i + 1) else { continue };
                    let sub = &bytes[i + 1..(i + 15).min(bytes.len())];
                    let y_rel = if matches!(b1, b'1' | b'2') { (sub.len() >= 4 && is_year_bytes(&sub[..4])).then_some(0) }
                        else if b1.is_ascii_uppercase() { sub.windows(4).position(is_year_bytes) }
                        else { None };
                    let Some(y_rel) = y_rel.filter(|&r| (r == 0 || !sub[..r].contains(&b'.')) && sub.get(r + 4).is_some_and(|&b| matches!(b, b')' | b'-' | 0xE2))) else { continue };
                    let (w_end, y_end) = (crate::text::line_window_end(value, i, 220), i + 1 + y_rel + 4);
                    if y_end >= w_end { continue; }
                    let paren_close = bytes[y_end..(y_end + 16).min(w_end)].iter().position(|&b| b == b')').map(|rel| y_end + rel + 1);
                    let after_close = paren_close.map_or("", |c| &value[c..w_end]);
                    let after_b = after_close.as_bytes();
                    let first_after = after_b.iter().copied().find(|&b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c | b',' | b'.'));
                    if paren_close.is_some() && !(first_after.is_some_and(|b| b.is_ascii_digit() || b.is_ascii_uppercase() || b >= 0x80)
                        && after_b.iter().any(|&b| b.is_ascii_digit() || b == b'[')) { continue; }
                    let slice = &value[i..w_end];
                    let try_re = |cond: bool, re: &'static regex::Regex| cond.then(|| re.captures(slice).map(|c| collect_caps(re, c, i))).flatten();
                    let matched = try_re(paren_close.is_none() || after_b.iter().any(u8::is_ascii_digit), &art_re.paren_paged)
                        .or_else(|| try_re(after_b.contains(&b'[') || after_close.contains("at ") || after_close.contains("(no "), &art_re.paren_unpaged))
                        .or_else(|| try_re(after_b.iter().copied().find(|&b| !matches!(b, b' ' | b'\t' | b',' | b'.')).is_some_and(|b| b.is_ascii_digit()), &art_re.paren_open));
                    if let Some((hit, groups)) = matched.filter(|(h, g)| keep(h, g)) {
                        prev_paren_end = hit.end;
                        art_hits.push((hit, groups));
                    }
                }
                for i in memchr::memchr3_iter(b'"', 0xE2, 0xC2, bytes) {
                    let Some(after) = closing_quote_end(bytes, i, false, true) else { continue };
                    let k = after + usize::from(bytes.get(after) == Some(&b','));
                    if bytes.get(k).is_some_and(|&c| c == b' ' || c == b'\t') && bytes.get(k + 1).is_some_and(u8::is_ascii_digit) {
                        if let Some(caps) = art_re.quote.captures(&value[k + 1..crate::text::line_window_end(value, after, 220)]) {
                            let (hit, groups) = collect_caps(&art_re.quote, caps, k + 1);
                            if keep(&hit, &groups) { art_hits.push((hit, groups)); }
                        }
                    }
                }
                let vanc_windows: Vec<Hit> = trig_hits[TRIG_JOURNAL].iter().filter_map(|&(i, _)| {
                    let y = i + 2;
                    let semi_end = (y + 36).min(bytes.len());
                    (y + 4 <= bytes.len() && bytes[y + 2].is_ascii_digit() && bytes[y + 3].is_ascii_digit() && bytes[y + 4..semi_end].contains(&b';'))
                        .then(|| crate::text::line_window_start(value, i, 120)..crate::text::line_window_end(value, i, semi_end - i + 48))
                }).collect();
                for w in merge_windows(vanc_windows) {
                    for caps in art_re.vancouver.captures_iter(&value[w.clone()]) {
                        let (hit, groups) = collect_caps(&art_re.vancouver, caps, w.start);
                        if keep(&hit, &groups) { art_hits.push((hit, groups)); }
                    }
                }
                if art_hits.len() > 1 { art_hits = resolve(art_hits, |(hit, _)| hit); }
                for (hit, groups) in &mut art_hits {
                    if value[hit.clone()].ends_with(|c: char| c.is_ascii_digit()) {
                        if let Some(m) = re_static!(r"^[-\u{2013}]\d{1,5}\b").find(&value[hit.end..crate::text::line_window_end(value, hit.end, 12)]) {
                            let (old_end, new_end) = (hit.end, hit.end + m.end());
                            hit.end = new_end;
                            for (name, span) in groups.iter_mut() {
                                if span.end == old_end && matches!(*name, "page" | "bare_page" | "postyear_page") { span.end = new_end; }
                            }
                        }
                    }
                }
                art_hits
            }
            // An alternate or archived link written right after another one is that source's, not a source of its own.
            "cite.url" => {
                let is_word_before = |s: usize| s > 0 && (bytes[s - 1].is_ascii_alphanumeric() || bytes[s - 1] == b'_');
                let url_tail_end = |mut p: usize| {
                    while p < bytes.len() {
                        let b = bytes[p];
                        if b < 0x80 {
                            if b.is_ascii_whitespace() || matches!(b, b'<' | b'>' | b'"') { return p; }
                            p += 1;
                        } else {
                            let ch = value[p..].chars().next().unwrap();
                            if ch.is_whitespace() || matches!(ch, '\u{201c}' | '\u{201d}' | '\u{2018}') { return p; }
                            p += ch.len_utf8();
                        }
                    }
                    bytes.len()
                };
                let (mut raw_matches, mut regex_windows, mut skip_until) = (Vec::new(), Vec::new(), 0usize);
                for &(s, e) in &trig_hits[TRIG_URL] {
                    if s < skip_until { continue; }
                    let mut span = None;
                    match bytes[s] {
                        b'h' | b'H' if !is_word_before(s) => {
                            let mut p = e + usize::from(matches!(bytes.get(e), Some(b's' | b'S')));
                            if bytes.get(p) == Some(&b':') {
                                p += 1;
                                if bytes.get(p..p + 2) == Some(b"//") {
                                    p += 2;
                                    while bytes.get(p).is_some_and(u8::is_ascii_whitespace) { p += 1; }
                                    let end = url_tail_end(p);
                                    if end > p { span = Some(s..end); }
                                } else if bytes[p..(p + 12).min(bytes.len())].contains(&b'/') {
                                    regex_windows.push(char_window(value, s, e, 4, 512));
                                }
                            }
                        }
                        b'w' | b'W' if !is_word_before(s) => { let end = url_tail_end(e); if end > e { span = Some(s..end); } }
                        b'p' | b'P' if !is_word_before(s) => {
                            let end = e + bytes[e..].iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'-').count();
                            if end > e { span = Some(s..end); }
                        }
                        b'h' | b'H' | b'w' | b'W' | b'p' | b'P' => {}
                        _ => {
                            let real_s = if bytes.get(s.saturating_sub(3)..s).is_some_and(|p| p.eq_ignore_ascii_case(b"dx.")) { s - 3 } else { s };
                            if !is_word_before(real_s) {
                                let mut p = e;
                                if bytes[e - 1] == b':' { while bytes.get(p).is_some_and(u8::is_ascii_whitespace) { p += 1; } }
                                if bytes.get(p..p + 3) == Some(b"10.") {
                                    let dlen = bytes[p + 3..].iter().take_while(|b| b.is_ascii_digit()).count();
                                    let d = p + 3 + dlen;
                                    if (4..=9).contains(&dlen) && bytes.get(d) == Some(&b'/') {
                                        let end = url_tail_end(d + 1);
                                        if end > d + 1 { span = Some(real_s..end); }
                                    }
                                }
                            }
                        }
                    }
                    if let Some(hit) = span { skip_until = hit.end; raw_matches.push(hit); }
                }
                for i in memchr::memchr_iter(b'<', bytes) {
                    let tail = &bytes[i + 1..(i + 240).min(bytes.len())];
                    let line_end = memchr::memchr(b'\n', tail).unwrap_or(tail.len());
                    let line = &tail[..line_end];
                    if !line.contains(&b'>') { continue; }
                    let after_ws = &line[line.iter().position(|&b| !b.is_ascii_whitespace()).unwrap_or(line.len())..];
                    let looks_pipe = line.contains(&b'|');
                    if !looks_pipe && std::str::from_utf8(after_ws).is_ok_and(|s| crate::text::starts_ascii_ci(s, &["http", "www.", "doi:", "doi.", "perma.cc/"])) { continue; }
                    if looks_pipe || (after_ws.first().is_some_and(u8::is_ascii_alphabetic) && after_ws.iter().take(64).take_while(|&&b| !b.is_ascii_whitespace()).any(|&b| b == b'.')) {
                        regex_windows.push(i..crate::text::window_end(value, i, line_end + 2));
                    }
                }
                for w in merge_windows(regex_windows) {
                    raw_matches.extend(ONLINE_SOURCE.find_iter(&value[w.clone()]).map(|m| w.start + m.start()..w.start + m.end()));
                }
                if raw_matches.len() > 1 { raw_matches = resolve(raw_matches, |r| r); }
                let (mut link_end, mut links) = (None, Vec::new());
                for matched in raw_matches {
                    let link = link_core(value, matched);
                    let address = &value[link.clone()];
                    let bare = address.split_once("://").map_or(address, |(_, u)| u);
                    let host = bare.strip_prefix("www.").unwrap_or(bare);
                    if crate::text::starts_ascii_ci(host, &["orcid.org/", "creativecommons.org/licenses/"]) { continue; }
                    let doi = crate::text::starts_ascii_ci(host, &["doi.org/", "dx.doi.org/", "doi:"]);
                    if doi && publication_metadata(value, link.start) { continue; }
                    let alternate = link_end.is_some_and(|end| alternate_link(value, end, link.start));
                    link_end = Some(link_end_with_closer(value, &link));
                    if alternate { continue; }
                    if let Some(start) = journal_before_doi(value, link.start, doi).filter(|&s| has_work_prefix(s, false, true)) {
                        let pub_txt = value[start..link.start].trim_end_matches([' ', '\t', '.', ',', '<']);
                        let mut reading = crate::classify::read(pub_txt, "article_grammar")
                            .filter(|r| r.family().0 == Authority::Journal)
                            .unwrap_or_else(|| crate::classify::Reading::new(Authority::Journal, Some(crate::model::Format::Publication), "article_grammar"));
                        reading.fields.url = Some(address.to_owned());
                        found.push(Anchor { reading: Some(Box::new(reading)), ..Anchor::new(start..link_end.unwrap(), (Authority::Journal, "article_grammar")) });
                        continue;
                    }
                    links.push((link, Vec::new()));
                }
                links
            }
            "cite.secondary.dated" | "cite.secondary.news" => {
                let req_imm = form.id == "cite.secondary.dated";
                let quote_hits = quote_paren_hits.get_or_init(|| {
                    memchr::memchr2_iter(b'"', 0xE2, bytes).filter_map(|i| {
                        let after = closing_quote_end(bytes, i, false, false)?;
                        let after_comma = after + 2 * usize::from(bytes.get(after..after + 2) == Some(b", "));
                        let imm = bytes.get(after) == Some(&b'(') || (bytes.get(after) == Some(&b' ') && bytes.get(after + 1) == Some(&b'('))
                            || (after_comma > after && bytes.get(after_comma) == Some(&b'('));
                        if !imm && after_comma == after && bytes.get(after) != Some(&b' ') { return None; }
                        let w_end = crate::text::window_end(value, after, 260);
                        (imm || bytes[after..w_end].contains(&b'(')).then_some((i, imm, w_end))
                    }).collect()
                });
                let windows = quote_hits.iter().filter_map(|&(s, imm, e)| (!req_imm || imm).then_some(s..e)).collect();
                run_windowed(value, form, windows, &keep)
            }
            "cite.statute.numbered" => {
                let filtered: Vec<_> = trig_hits[TRIG_ACT_NO].iter().copied().filter(|&(s, end)| {
                    let tail = &bytes[end..(end + 36).min(bytes.len())];
                    if !tail.iter().any(u8::is_ascii_digit) { return false; }
                    if matches!(
                        &bytes[s..end],
                        b"President" | b"P.O." | b"P. O." | b"Government Notice" | b"Legal Notice"
                            | b"legal Notice" | b"Public Notice" | b"Gazette Notice" | b"Proclamation Notice"
                            | b"Statutory Instrument" | b"Journal of Laws" | b" van 19" | b" van 20" | b"Ley "
                            | b"projet de loi" | b"Loi " | b"Noti\xef\xac\x81cation"
                            | b"Legislative Decree" | b"Legge" | b"legge" | b"Revenue Ruling" | b"Rev. Rul."
                    ) { return true; }
                    if &bytes[s..end] == b"Laws" && tail.starts_with(b" of ") { return true; }
                    if &bytes[s..end] == b"Bill" || (&bytes[s..end] == b"Act" && s > 0 && bytes[s - 1] == b'[') {
                        return true;
                    }
                    let mut p = 0;
                    if tail.get(p) == Some(&b')') { p += 1; }
                    while tail.get(p).is_some_and(|&b| b == b' ' || b == b'\t') { p += 1; }
                    if tail.get(p) == Some(&b',') { p += 1; }
                    while tail.get(p).is_some_and(|&b| b == b' ' || b == b'\t') { p += 1; }
                    let mut crossed_nl = false;
                    if p == 0 && tail.first().is_some_and(|b| matches!(b, b'\r' | b'\n')) {
                        crossed_nl = true;
                        while tail.get(p).is_some_and(u8::is_ascii_whitespace) { p += 1; }
                    }
                    if tail.get(p) == Some(&b'(') { p += 1; }
                    match tail.get(p) {
                        Some(b'N' | b'n') => (matches!(tail.get(p + 1), Some(b'o' | b'O')) && matches!(tail.get(p + 2), Some(b'.' | b's' | b'S' | b':' | b' ' | b'\t' | b'0'..=b'9')))
                            || (!crossed_nl && tail.get(p..p + 6).is_some_and(|w| w.eq_ignore_ascii_case(b"number"))),
                        Some(b'A') if !crossed_nl => tail.get(p + 1).is_some_and(u8::is_ascii_digit),
                        Some(b) if b.is_ascii_digit() => {
                            let rest = &tail[p + tail[p..].iter().take_while(|c| c.is_ascii_digit()).count()..];
                            let after_comma = rest.strip_prefix(b",").unwrap_or(rest);
                            let r = &after_comma[after_comma.iter().take_while(|&&c| c == b' ' || c == b'\t').count()..];
                            (!crossed_nl && (rest.first() == Some(&b'/') || r.first() == Some(&b'(')
                                || (rest.first() == Some(&b'-') && ((s > 0 && bytes[s - 1] == b'(') || &bytes[s..end] == b"Decree"))
                                || (rest.first() == Some(&b')') && s > 0 && bytes[s - 1] == b'(')
                                || (matches!(rest.first(), Some(b' ' | b'\t')) && (
                                    (matches!(r.get(..2), Some(b"of" | b"Of" | b"OF" | b"oF")) && matches!(r.get(2), Some(b' ' | b'\t')))
                                        || (matches!(r.get(..3), Some(b"van" | b"Van")) && matches!(r.get(3), Some(b' ' | b'\t')))
                                        || (r.len() >= 4 && matches!(&r[..2], b"18" | b"19" | b"20") && r[2].is_ascii_digit() && r[3].is_ascii_digit())
                                ))))
                                || (tail[p..].len() >= 4 && matches!(&tail[p..p + 2], b"18" | b"19" | b"20")
                                    && r.first() == Some(&b'('))
                        }
                        Some(b'I' | b'V' | b'X' | b'L' | b'C' | b'D' | b'M') => {
                            let r = tail[p..].iter().take_while(|c| matches!(c, b'I' | b'V' | b'X' | b'L' | b'C' | b'D' | b'M')).count();
                            matches!(tail.get(p + r), Some(b' ' | b'\t'))
                        }
                        _ => false,
                    }
                }).collect();
                let mut numbered = run_windowed(value, form, to_windows(value, &filtered, 48, 44), &keep);
                for (hit, groups) in &mut numbered {
                    if let Some((_, number)) = groups.iter().find(|(g, _)| *g == "designation") {
                        if statute_style_start_above(value, number.start, floors.paragraph_floor(hit.start)) < hit.start { hit.start = number.start; }
                    }
                }
                numbered
            }
            "cite.hk.articles" => {
                // In an unscoped text initials alone cannot choose a jurisdiction.
                if !jurisdictions.is_some_and(|js| js == ["hk"])
                    && !value.contains("Hong Kong") && !value.contains("HKSAR") {
                    continue;
                }
                let comparative = value.contains("Basic Law for ") || value.contains("Grundgesetz");
                form.matches(value).into_iter().filter(|(hit, groups)| {
                    let (name, after) = (&value[hit.clone()], &value[hit.end..]);
                    // Bare initials need a determiner; `(BL)` belongs to the preceding title.
                    if matches!(name, "BL" | "BoR" | "BOR") && !value[..hit.start].ends_with("the ") {
                        return false;
                    }
                    if name.ends_with("Basic Law")
                        && ((comparative && name == "Basic Law" && !after.trim_start().starts_with("(BL)"))
                            || [" Committee", " Drafting", " Consultative", " Reference", " Bulletin", " for "]
                                .iter().any(|suffix| after.starts_with(suffix)))
                    {
                        return false;
                    }
                    if name.ends_with("Bill of Rights") && after.trim_start_matches(']').starts_with(" Ordinance") { return false; }
                    keep(hit, groups)
                }).collect()
            }
            "cite.nz.numbered-rule" => {
                if !jurisdictions.is_some_and(|js| js == ["nz"])
                    && !value.contains("New Zealand") && !value.contains("NZHC") {
                    continue;
                }
                form.matches(value).into_iter().filter(|(hit, groups)| keep(hit, groups)).collect()
            }
            "cite.journal.colon-page" => {
                let mut prev_end = 0usize;
                let windows: Vec<_> = memchr::memchr_iter(b':', bytes).filter_map(|c| {
                    let mut r = c + 1;
                    while bytes.get(r).is_some_and(|&b| b == b' ' || b == b'\t') { r += 1; }
                    if !bytes.get(r).is_some_and(u8::is_ascii_digit) { return None; }
                    let mut l = c;
                    while l > 0 && matches!(bytes[l - 1], b' ' | b'\t') { l -= 1; }
                    if l < 6 || bytes[l - 1] != b')' || bytes[l - 6] != b'('
                        || !matches!(&bytes[l - 5..l - 3], b"19" | b"20")
                        || !bytes[l - 3].is_ascii_digit() || !bytes[l - 2].is_ascii_digit() { return None; }
                    let open = l - 6;
                    if open < prev_end { return None; }
                    let w = crate::text::line_window_start(value, open, 140).max(prev_end)
                        ..crate::text::line_window_end(value, r + 1, 24);
                    prev_end = w.end;
                    Some(w)
                }).collect();
                run_windowed(value, form, windows, &keep)
            }
            "cite.database" => {
                let mut windows = to_windows(value, &trig_hits[TRIG_DATABASE], 32, 80);
                windows.extend(memchr::memchr_iter(b'[', bytes).filter_map(|i| {
                    if i + 10 >= bytes.len() || bytes[i + 5] != b']'
                        || !matches!(&bytes[i + 1..i + 3], b"19" | b"20")
                        || !bytes[i + 3].is_ascii_digit() || !bytes[i + 4].is_ascii_digit() { return None; }
                    let mut p = i + 6;
                    while bytes.get(p).is_some_and(|&b| b == b' ' || b == b'\t') { p += 1; }
                    if p == i + 6 || !bytes.get(p).is_some_and(u8::is_ascii_uppercase) { return None; }
                    let mut n = 1usize;
                    p += 1;
                    while n < 9 && bytes.get(p).is_some_and(|&b| b.is_ascii_uppercase() || b == b'.') { p += 1; n += 1; }
                    let ws = p;
                    while bytes.get(p).is_some_and(|&b| b == b' ' || b == b'\t') { p += 1; }
                    (p > ws && matches!(bytes.get(p..p + 2), Some(b"No" | b"no")))
                        .then(|| char_window(value, i, p + 2, 16, 48))
                }));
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
                let mut windows = to_windows(value, &trig_hits[TRIG_INTL], 64, 160);
                windows.extend(memchr::memchr_iter(b'/', bytes).filter_map(|i| {
                    if !bytes.get(i + 1..i + 3).is_some_and(|d| d[0].is_ascii_digit() && d[1].is_ascii_digit()) { return None; }
                    let mut r = i + 3;
                    while bytes.get(r).is_some_and(|&b| b == b' ' || b == b'\t') { r += 1; }
                    if r == i + 3 || bytes.get(r) != Some(&b'(') { return None; }
                    let mut l = i;
                    let mut digits = 0usize;
                    while l > 0 && digits < 6 && bytes[l - 1].is_ascii_digit() { l -= 1; digits += 1; }
                    if digits < 3 { return None; }
                    let d_start = l;
                    while l > 0 && matches!(bytes[l - 1], b' ' | b'\t') { l -= 1; }
                    (l < d_start && l >= 2 && &bytes[l - 2..l] == b"No")
                        .then(|| char_window(value, l - 2, r + 1, 48, 120))
                }));
                run_windowed(value, form, windows, &keep)
            }
            "cite.int.echr" | "cite.int.echr-app" => {
                let post = if form.id == "cite.int.echr" { 48 } else { 32 };
                let mut windows = to_windows(value, &trig_hits[TRIG_ECHR], 4, post);
                windows.extend(memchr::memchr_iter(b'/', bytes).filter_map(|i| {
                    (i >= 3 && bytes[i - 3..i].iter().all(u8::is_ascii_digit)
                        && bytes.get(i + 1..i + 3).is_some_and(|d| d[0].is_ascii_digit() && d[1].is_ascii_digit()))
                        .then(|| char_window(value, i - 3, i + 3, 32, 64))
                }));
                if windows.is_empty() { Vec::new() } else { run_windowed(value, form, windows, &keep) }
            }
            "cite.statute.cap" => {
                if trig_hits[TRIG_STATUTE_CAP].is_empty() {
                    Vec::new()
                } else {
                    let hits = run_windowed(value, form, to_windows(value, &trig_hits[TRIG_STATUTE_CAP], 24, 48), &|_, _| true);
                    hits.into_iter().filter_map(|(mut hit, mut groups)| {
                        if let Some((ext, year)) = extend_cap_statute_series(value, hit.end) {
                            hit.end = ext;
                            if let Some(year) = year { groups.push(("year", year)); }
                        }
                        keep(&hit, &groups).then_some((hit, groups))
                    }).collect()
                }
            }
            "cite.foreign.eu-case-extra" => {
                if trig_hits[TRIG_EU_CASE_EXTRA].is_empty() {
                    Vec::new()
                } else {
                    let hits = run_windowed(value, form, to_windows(value, &trig_hits[TRIG_EU_CASE_EXTRA], 24, 64), &|_, _| true);
                    hits.into_iter().filter_map(|(mut hit, groups)| {
                        if let Some(ext) = extend_eu_case_ecli(value, &hit) { hit = ext; }
                        keep(&hit, &groups).then_some((hit, groups))
                    }).collect()
                }
            }
            "cite.za.reports-compact" => {
                if trig_hits[TRIG_ZA_REPORTS].is_empty() {
                    Vec::new()
                } else {
                    let hits = run_windowed(value, form, to_windows(value, &trig_hits[TRIG_ZA_REPORTS], 36, 32), &|_, _| true);
                    hits.into_iter().filter_map(|(mut hit, groups)| {
                        if let Some(ext) = extend_za_court_code(value, hit.end) { hit.end = ext; }
                        keep(&hit, &groups).then_some((hit, groups))
                    }).collect()
                }
            }
            "cite.foreign.eu" => {
                if trig_hits[TRIG_EU].is_empty() {
                    Vec::new()
                } else {
                    let mut hits = run_windowed(value, form, to_windows(value, &trig_hits[TRIG_EU], 48, 440), &keep);
                    for (hit, _) in &mut hits {
                        let tail = value.get(hit.end..crate::text::line_window_end(value, hit.end, 72)).unwrap_or("");
                        if let Some(m) = re_static!(r"^\s+of\s+the\s+(?:European\s+Parliament(?:\s+and\s+of\s+the\s+Council)?|Council|Commission)\b").find(tail) {
                            hit.end += m.end();
                        }
                    }
                    hits
                }
            }
            "cite.case.unreported" => {
                let mut windows = Vec::new();
                for i in memchr::memchr_iter(b'(', bytes) {
                    let Some(&b1) = bytes.get(i + 1) else { continue };
                    if b1.is_ascii_digit() {
                        let d_end = i + 2 + usize::from(bytes.get(i + 2).is_some_and(u8::is_ascii_digit));
                        if !bytes.get(d_end).is_some_and(u8::is_ascii_whitespace) { continue; }
                        let mut m_at = d_end + 1;
                        while bytes.get(m_at).is_some_and(u8::is_ascii_whitespace) { m_at += 1; }
                        if !bytes.get(m_at).is_some_and(|&c| matches!(c, b'J' | b'F' | b'M' | b'A' | b'S' | b'O' | b'N' | b'D')) { continue; }
                        let Some(close) = bytes[m_at..(m_at + 20).min(bytes.len())].iter().position(|&c| c == b')').map(|p| m_at + p + 1) else { continue };
                        if bytes[close..(close + 120).min(bytes.len())].iter().any(|&c| c.is_ascii_digit() || c == b'(') {
                            windows.push(i..crate::text::window_end(value, close, 160));
                        }
                    } else if (b1 == b'N' && bytes.get(i + 2) == Some(&b'o')) || (b1 == b'C' && bytes.get(i + 2..i + 5) == Some(b"ase")) {
                        windows.push(char_window(value, i, i + 3, 0, 120));
                    }
                }
                windows.extend(memchr::memchr_iter(b'-', bytes)
                    .filter(|&i| i > 0 && bytes[i - 1].is_ascii_uppercase() && bytes.get(i + 1..i + 6).is_some_and(|d| d.iter().all(u8::is_ascii_digit)))
                    .map(|i| char_window(value, i, i + 6, 36, 48)));
                windows.extend(memchr::memmem::find_iter(bytes, b"Alberta Human Rights Commission").map(|s| char_window(value, s, s + 31, 8, 4)));
                run_windowed(value, form, windows, &keep)
            }
            "cite.neutral.colon" => {
                let windows = memchr::memchr_iter(b':', bytes)
                    .filter(|&i| i >= 4 && is_year_bytes(&bytes[i - 4..i]) && matches!(&bytes[i - 4..i - 2], b"19" | b"20") && bytes.get(i + 1).is_some_and(u8::is_ascii_uppercase))
                    .map(|i| char_window(value, i - 4, i + 2, 0, 32)).collect();
                run_windowed(value, form, windows, &keep)
            }
            "cite.neutral.numberless" => {
                let registry = crate::registry::registry();
                dfa_pre!(&["19", "20"]).find_iter(value).filter_map(|m| {
                    let s = m.start();
                    if (s > 0 && (bytes[s - 1].is_ascii_alphanumeric() || bytes[s - 1] == b'_'))
                        || !bytes.get(s + 2..s + 4).is_some_and(|d| d[0].is_ascii_digit() && d[1].is_ascii_digit())
                    { return None; }
                    let mut p = s + 4;
                    while bytes.get(p).is_some_and(|&b| b == b' ' || b == b'\t') { p += 1; }
                    if p == s + 4 { return None; }
                    let c_start = p;
                    let mut up = 0usize;
                    while up < 6 && bytes.get(p).is_some_and(u8::is_ascii_uppercase) { p += 1; up += 1; }
                    if up < 2 { return None; }
                    let mut tail = 0usize;
                    while tail < 3 && bytes.get(p).is_some_and(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) { p += 1; tail += 1; }
                    if bytes.get(p).is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_')
                        || !registry.has_court_surface(&value[c_start..p]) { return None; }
                    let (hit, groups) = (s..p, vec![("year", s..s + 4), ("court", c_start..p)]);
                    keep(&hit, &groups).then_some((hit, groups))
                }).collect()
            }
            "cite.uk.regnal-statute" => {
                let mut windows = to_windows(value, &trig_hits[TRIG_REGNAL], 24, 32);
                windows.extend(memchr::memchr_iter(b'V', bytes).filter_map(|i| {
                    if i < 2 || !matches!(bytes[i - 1], b' ' | b'\t' | b'\n')
                        || bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase)
                    { return None; }
                    let prev = bytes[..i - 1].iter().rev().find(|&&b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'));
                    if !prev.is_some_and(u8::is_ascii_digit) { return None; }
                    if !bytes[i + 1..(i + 33).min(bytes.len())].iter().any(|&b| b == b'c' || b == b'C')
                        && !bytes[i.saturating_sub(15)..i].contains(&b'S')
                    { return None; }
                    Some(char_window(value, i - 1, i + 1, 24, 32))
                }));
                if windows.is_empty() { Vec::new() } else { run_windowed(value, form, windows, &keep) }
            }
            "cite.foreign.uk-instrument" => {
                let mut windows = to_windows(value, &trig_hits[TRIG_UK_INSTR], 24, 32);
                windows.extend(memchr::memchr_iter(b'/', bytes).filter_map(|i| {
                    (i >= 4 && is_year_bytes(&bytes[i - 4..i]) && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
                        .then(|| char_window(value, i, i + 1, 24, 32))
                }));
                if windows.is_empty() { Vec::new() } else { run_windowed(value, form, windows, &keep) }
            }
            "cite.treaty" if TREATY_LITERALS.is_some() => {
                let mut end = 0;
                let windows = trig_hits[TRIG_TREATY].iter().filter_map(|&(s, e)| (s >= end).then(|| { end = e; char_window(value, s, e, 16, 32) })).collect();
                let mut hits = run_windowed(value, form, windows, &keep);
                for (hit, _) in &mut hits { extend_treaty_span(value, hit); }
                hits
            }
            "cite.book.imprint" => {
                let (mut ed_windows, mut out, mut skip_until) = (Vec::new(), Vec::new(), 0usize);
                let has_yr_or_fth = |s: &[u8]| has_year_bytes(s)
                    || (s.len() >= 11 && memchr::memchr2(b'f', b'F', s).is_some()
                        && s.windows(11).any(|w| w.eq_ignore_ascii_case(b"forthcoming")));
                for i in memchr::memchr_iter(b'(', bytes) {
                    if i < skip_until { continue; }
                    let Some(rel) = memchr::memchr3(b')', b'\n', b'(', &bytes[i + 1..(i + 320).min(bytes.len())]) else { continue };
                    if bytes[i + 1 + rel] != b')' { continue; }
                    let close = i + 2 + rel;
                    let inner = &bytes[i + 1..close - 1];
                    skip_until = close;
                    if inner.len() < 4 { continue; }
                    let ed_before = i >= 3 && {
                        let mut k = i;
                        while k > 0 && matches!(bytes[k - 1], b' ' | b'\t' | b'.' | b',') { k -= 1; }
                        k >= 2 && bytes[k - 1] == b'd' && matches!(bytes[k - 2], b'e' | b'E') && (k == 2 || !bytes[k - 3].is_ascii_alphabetic())
                    };
                    if ed_before {
                        if has_yr_or_fth(inner) { ed_windows.push(crate::text::line_window_start(value, i, 28)..crate::text::line_window_end(value, close, 12)); }
                        continue;
                    }
                    if inner.len() < 6 { continue; }
                    let b0 = inner[0];
                    if !(b0.is_ascii_uppercase() || b0.is_ascii_digit()) { continue; }
                    let colon_pos = memchr::memchr(b':', &inner[..inner.len().min(61)]);
                    let is_press = b0.is_ascii_digit() && inner.ends_with(b"Press") && is_year_bytes(&inner[..4]);
                    let has_edn = b0.is_ascii_digit() && !is_press && inner.windows(4).any(|w| w == b"edn,");
                    if !(b0.is_ascii_uppercase() || is_press || has_edn) { continue; }
                    let has_ed_dot = colon_pos.is_none() && inner.windows(4).any(|w| w == b" ed.");
                    if let Some(colon) = colon_pos {
                        if !has_yr_or_fth(&inner[colon + 1..]) { continue; }
                    } else if has_ed_dot {
                        if !has_yr_or_fth(inner) { continue; }
                    } else if inner.len() > 165 || !(inner.get(inner.len() - 4..).is_some_and(is_year_bytes) || is_press
                        || memchr::memrchr(b';', &inner[inner.len().saturating_sub(45)..]).is_some_and(|rel| {
                            let before = &inner[..inner.len().saturating_sub(45) + rel];
                            let len = before.iter().rposition(|&b| !matches!(b, b' ' | b'\t')).map_or(0, |p| p + 1);
                            len >= 4 && is_year_bytes(&before[len - 4..len])
                        })) { continue; }
                    if ["See ", "See,", "Cf. ", "E.g.", "Compare ", "Accord ", "But ", "Citing ", "Quoting ", "Contra "].iter().any(|p| inner.starts_with(p.as_bytes()))
                        || (inner.contains(&b':') && (inner.windows(3).any(|w| w == b"EU:") || inner.windows(5).any(|w| w == b"ECLI:"))) { continue; }
                    if colon_pos.is_none() && !has_ed_dot && (inner_looks_like_court_date(&value[i + 1..close - 1]) || in_case(i)
                        || !bytes[floors.paragraph_floor(i)..i].iter().any(|&b| matches!(b, b',' | b'"' | b'\'' | 0xE2 | 0xC2))
                        || case_ranges().previous(i).is_some_and(|end| i - end < 32 && value[end..i].chars().filter(|c| c.is_alphabetic()).nth(1).is_none())) {
                        continue;
                    }
                    if let Some((hit, groups)) = match_book_paren(value, i, close, colon_pos) {
                        if keep(&hit, &groups) { out.push((hit, groups)); }
                    }
                }
                let mut prev = 0usize;
                for &(i, end) in &trig_hits[TRIG_BOOK] {
                    if i < prev { continue; }
                    prev = end;
                    let w_end = crate::text::line_window_end(value, i, 120);
                    if has_yr_or_fth(&bytes[i..w_end]) { ed_windows.push(crate::text::line_window_start(value, i, 16)..w_end); }
                }
                if !ed_windows.is_empty() {
                    let ed_hits = run_windowed(value, form, ed_windows, &keep);
                    if !ed_hits.is_empty() {
                        out.retain(|(h, _)| !ed_hits.iter().any(|(e, _)| e.start <= h.start && h.end <= e.end));
                        out.extend(ed_hits);
                    }
                }
                out
            }
            "cite.foreign.titled-statute" => {
                // O(1) linear matcher for `<Title> <Act|Measure|Order|Regulations?|Rules|Bill> [Year] (<ForeignJur>) [, [Year,] c. N]`
                // anchored on the shared `STATUTE_SUFFIX_ANCHOR` (avoids 598-char backtracking NFA).
                let foreign_tail = re_static!(
                    r"^(?P<noun>Act|Measure|Order|Regulations?|Rules|Bill)(?:\s+\[HL\])?(?:\s+(?:\(No\s+\d+\)\s+)?(?P<year>(?:1[6-9]|20)\d{2}))?\s*\((?P<jur_code>U(?:\.K\.|K|\.S\.|S|SA)|N\s?I(?:reland)?|Scot|Wales|Eng|Austl|C(?:th|ommonwealth)|Imp|New\s+South\s+Wales|NSW|Vic(?:\.|toria)?|Q(?:ld|ueensland)|(?:South|Western)\s+Australia|SA|WA|Tas(?:mania)?|Northern\s+Territory|NT|ACT|NZ|S\s?Afr|Ire(?:land)?|India|HK|Sing(?:apore)?|Can(?:ada)?|Ontario|Alta\.?|Jam|Ghana|Kenya|Nigeria)\)(?:\s*,\s*(?:(?:1[6-9]|20)\d{2}\s*,\s*)?c\.?\s*(?P<chapter>\d{1,4}))?"
                );
                let mut out = Vec::new();
                let mut prev_end = 0usize;
                for anchor in &instruments {
                    if anchor.start < prev_end { continue; }
                    let tail_slice = &value[anchor.start..crate::text::line_window_end(value, anchor.end, 48)];
                    if !tail_slice.as_bytes().windows(2).any(|w| w[0] == b'(' && w[1].is_ascii_uppercase()) { continue; }
                    let Some(caps) = foreign_tail.captures(tail_slice) else { continue };
                    let (Some(tm), Some(noun_m), Some(jc_m)) = (caps.get(0), caps.name("noun"), caps.name("jur_code")) else { continue };
                    let (act_end, hit_end) = (anchor.start + noun_m.end(), anchor.start + tm.end());
                    let floor = crate::text::line_window_start(value, anchor.start, 200).max(prev_end);
                    let styled = statute_style_start_above(value, act_end, floor);
                    let title_start = if styled < anchor.start { styled } else {
                        let before = value[floor..anchor.start].trim_end_matches([' ', '\t']);
                        floor + super::walk_backwards_title(
                            before, 15, true,
                            |w| w.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                                && w.chars().all(|c| c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}' | '&' | '-')),
                            |w| matches!(w, "of" | "the" | "and" | "for" | "to" | "etc" | "on" | "in" | "against" | "with" | "from"),
                        )
                    };
                    if title_start < anchor.start {
                        let hit = title_start..hit_end;
                        let mut groups = vec![("jur_code", anchor.start + jc_m.start()..anchor.start + jc_m.end())];
                        for key in ["year", "chapter"] {
                            if let Some(m) = caps.name(key) { groups.push((key, anchor.start + m.start()..anchor.start + m.end())); }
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
                    let word_end = anchor.start + value[anchor.start..].bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
                    let is_ty = form.id == "cite.statute.title-year";
                    if is_ty && !matches!(&value[anchor.start..word_end], "Act" | "Measure" | "Order" | "Regulation" | "Regulations" | "Rules" | "Bill" | "Ordinance" | "Sanhita" | "Adhiniyam") {
                        continue;
                    }
                    if anchor.start < prev_end { continue; }
                    let win_end = crate::text::line_window_end(value, if is_ty { word_end } else { anchor.end }, if is_ty { 32 } else { 48 });
                    if is_ty {
                        if !title_year_follows(&value[word_end..win_end]) { continue; }
                    } else if form.id == "cite.statute.titled" {
                        let after_noun = &value[word_end..win_end];
                        let after_comma = after_noun.strip_prefix(',').unwrap_or(after_noun);
                        let trimmed = after_comma.trim_start();
                        let quick_ok = match trimmed.as_bytes().first() {
                            Some(b'[') => trimmed.as_bytes().get(1).is_some_and(u8::is_ascii_uppercase),
                            Some(b'(') => trimmed.as_bytes().get(1).is_some_and(|&b| b.is_ascii_uppercase() || matches!(b, b't' | b'h' | b'"' | b'\'' | 0xE2)),
                            Some(b'1' | b'2') if trimmed.as_bytes().get(..4).is_some_and(is_year_bytes) => {
                                after_comma.len() < after_noun.len()
                                    || trimmed[4..].trim_start().as_bytes().first().is_some_and(|&b| matches!(b, b'(' | b'['))
                            }
                            _ => false,
                        };
                        if !quick_ok { continue; }
                        let tail_re = re_static!(
                            r#"^(?:,\s*(?:1[6-9]|20)\d{2}\b|(?:,?\s+(?:1[6-9]|20)\d{2})?\s*(?:\[[A-Z][A-Za-z0-9 '\u{2019}-]{0,30}\]|\((?:[A-Z][A-Z0-9]{2,9}(?:\s+(?:Act|Code|Law|Rules|Order|Regulation))?|(?:the\s+|hereinafter\b|hereafter\b|["\u{201c}'\u{2018}])[^()\n]{1,90})\)))"#
                        );
                        if !tail_re.is_match(after_noun) { continue; }
                    }
                    let raw_win_start = crate::text::line_window_start(value, anchor.start, 220).max(prev_end);
                    let mut win_start = value[raw_win_start..anchor.start]
                        .rfind([';', ':', '"', '\u{201c}', '\u{201d}'])
                        .map_or(raw_win_start, |sep| raw_win_start + sep + value[raw_win_start + sep..].chars().next().unwrap().len_utf8());
                    if win_start >= win_end { continue; }
                    if is_ty || form.id == "cite.statute.titled" {
                        // Walk backward over valid statute-title tokens to reject prose ("this Act",
                        // "the Act") in O(1) and tighten `win_start` to the actual title boundary.
                        let before = value[win_start..anchor.start].trim_end_matches([' ', '\t']);
                        if before.is_empty() || before.len() == anchor.start - win_start { continue; }
                        let (mut cur, mut has_upper, mut paren_depth, mut tokens) = (before.len(), false, 0usize, 0usize);
                        while cur > 0 && tokens < 18 {
                            let ws = before[..cur].rfind(char::is_whitespace);
                            let t_start = ws.map_or(0, |w| w + before[w..].chars().next().unwrap().len_utf8());
                            let tok = &before[t_start..cur];
                            let (closes, opens) = (tok.bytes().filter(|&b| b == b')').count(), tok.bytes().filter(|&b| b == b'(').count());
                            let in_paren = paren_depth > 0 || closes > 0;
                            paren_depth = (paren_depth + closes).saturating_sub(opens);
                            if !in_paren {
                                let b0 = tok.as_bytes()[0];
                                if tok.len() <= 2 && tok.bytes().all(|b| b.is_ascii_uppercase())
                                    && before[..t_start].trim_end().as_bytes().last().is_some_and(u8::is_ascii_digit) { break; }
                                if b0.is_ascii_uppercase() || b0 >= 0x80 || b0.is_ascii_digit() || matches!(b0, b'(' | b'&' | b'\'' | b'-') {
                                    has_upper |= b0.is_ascii_uppercase() || b0 >= 0x80;
                                } else {
                                    let bare = tok.trim_matches(|c: char| matches!(c, ',' | '.' | '(' | ')'));
                                    let is_conn = matches!(bare,
                                        "of" | "the" | "and" | "for" | "to" | "on" | "in" | "against" | "with" | "from"
                                            | "a" | "an" | "etc" | "de" | "du" | "des" | "la" | "le" | "les" | "au" | "aux"
                                            | "sur" | "et" | "relatif" | "relative" | "concernant" | "portant" | "modifiant"
                                            | "respecting" | "relating" | "en" | "pour" | "par" | "avec" | "sans" | "contre"
                                            | "ou" | "re" | "s" | "ss" | "c" | "ch" | "no" | "nos" | "pt" | "div" | "sch" | "art" | "reg")
                                        || bare.starts_with("l'") || bare.starts_with("d'") || bare.starts_with("l\u{2019}") || bare.starts_with("d\u{2019}");
                                    if !is_conn { break; }
                                }
                            }
                            tokens += 1;
                            cur = ws.map_or(0, |w| before[..w].trim_end_matches(char::is_whitespace).len());
                        }
                        if !has_upper { continue; }
                        win_start += cur;
                    }
                    for (mut hit, mut groups) in form.matches(&value[win_start..win_end]) {
                        shift_match(&mut hit, &mut groups, win_start);
                        // The definition licences the title, but is a separate
                        // field. Leave it to the same tail reader as dated Acts.
                        let field = |key| groups.iter().find(|(name, _)| *name == key).map(|(_, r)| r);
                        let has_def = field("title").is_some();
                        if let Some(title) = field("title").or_else(|| field("dated_title")) {
                            let Some(start) = super::style_span_start(value, hit.start, title.end) else { continue };
                            let start = super::style::statute_title_start(value, start, title.end);
                            let name = &value[start..title.end];
                            if !name.contains(char::is_whitespace)
                                || (has_def && super::references::continues_title(name, &value[hit.end..]))
                            {
                                continue;
                            }
                            hit.start = start;
                            if has_def { hit.end = field("title_year").unwrap_or(title).end; }
                            if let Some(term) = field("term") {
                                let term = value[term.clone()].trim();
                                let label = metadata::defined_short_form(term);
                                if label.is_some_and(|label| !super::names_instrument(name, label)) { continue; }
                                // An article or protocol number can abbreviate a provision of the treaty, not the treaty itself.
                                let numbered = label.is_some_and(|s| s.bytes().any(|b| b.is_ascii_digit()) && s.bytes().all(|b| b.is_ascii_alphanumeric()));
                                let initials = crate::text::without_article(label.unwrap_or(term));
                                if (label.is_none() || numbered) && !super::title_initials_match(name, initials) { continue; }
                            }
                        } else if is_ty {
                            let Some(start) = super::style_span_start(value, hit.start, hit.end) else { continue };
                            hit.start = super::style::statute_title_start(value, start, hit.end);
                            if let Some(ext) = extend_statutory_instrument_title(value, hit.end) { hit.end = ext; }
                            if let Some(ext) = extend_statute_jur_code(value, hit.end) { hit.end = ext; }
                        }
                        if hit.end > prev_end && keep(&hit, &groups) {
                            prev_end = hit.end;
                            out.push((hit, groups));
                        }
                    }
                }
                out
            }
            _ => form.matches(value).into_iter().filter_map(|(mut hit, mut groups)| {
                match form.id {
                    "cite.statute.cap" => if let Some((ext, year)) = extend_cap_statute_series(value, hit.end) {
                        hit.end = ext;
                        if let Some(year) = year { groups.push(("year", year)); }
                    },
                    "cite.foreign.eu-case" | "cite.foreign.eu-case-extra" => {
                        if let Some(ext) = extend_eu_case_ecli(value, &hit) { hit = ext; }
                    }
                    "cite.za.reports-compact" => {
                        if let Some(ext) = extend_za_court_code(value, hit.end) { hit.end = ext; }
                    }
                    _ => {}
                }
                keep(&hit, &groups).then_some((hit, groups))
            }).collect(),
        } };
        found.extend(hits.into_iter().filter(|(hit, _)| holds_case(reason) || !in_case(hit.start))
            .filter_map(|(mut hit, groups)| {
                // Compare the rule itself when two forms match. A sentence
                // stop is never a reason to prefer a more general grammar.
                if reason == "court_rules_grammar" && value[hit.clone()].ends_with('.')
                    && !matches!(value[..hit.end].as_bytes(), [.., b'.' | b' ', b'P' | b'E', b'.'])
                {
                    hit.end -= 1;
                }
                let reading = crate::classify::from_form(
                    value, form.id, reason, form.authority, form.source.relaxed, &hit, &groups,
                );
                // A year and capitals alone require a registered court, verified by the reader.
                if form.id == "cite.neutral.numberless" && reading.is_none() { return None; }
                Some(Anchor { relaxed: form.source.relaxed, reading: reading.map(Box::new), ..Anchor::new(hit, (form.authority, reason)) })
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
            if m_start < prev_end { continue; }
            let Some(open) = find_paren_bound(bytes, m_start, crate::text::window_start(value, m_start, 180).max(prev_end), -1) else { continue };
            let Some(end) = find_paren_bound(bytes, m_end, (m_end + 180).min(bytes.len()), 1) else { continue };
            if crate::text::has_year_bytes(&bytes[open + 1..end - 1]) && case_style_start_above(value, open, floors.paragraph_floor(open)) != open {
                prev_end = end;
                found.push(Anchor::new(open..end, (Authority::Case, "unreported_grammar")));
            }
        }
    }
    // 2-6, 8, 10-12. Trigger-windowed post-form citation passes.
    static DOCKET_RE: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("cite.docket.numbered"));
    if moderate {
        scan_trig_regex(value, trig_hits[TRIG_DOCKET].iter().copied(), &DOCKET_RE, Window::Text(24, 24), (Authority::Case, "court_file_grammar"), |s, _| !in_case(s), &mut found);
        scan_trig_regex(value, trig_hits[TRIG_COMMONWEALTH_DOCKET].iter().copied(),
            re_static!(r"(?-u:\b)(?:(?:(?:Criminal|Civil|Misc\.?|Election|Constitutional|HCA|HCMP|CACV|SCCivApp)[ \t]+)?(?:[Ss]uit|[Cc]ase|Appeal|Petition|Application)[ \t]+No\.?[ \t]+[A-Z0-9./-]{2,24}(?:[ \t]+of[ \t]+(?:19|20)\d{2})?|\((?:19|20)\d{2}\)[ \t]+LPELR[ \t]*[-\u{2013}][ \t]*\d{3,7}|\d{1,2}[ \t]+NWLR[ \t]*\(Pt\.?[ \t]*\d{1,4}\)[ \t]*\d{1,4}|(?:CA|SC)/[A-Z]{1,4}/\d{1,5}[A-Z]?/\d{2,4}|(?:AG|AI|BB|BM|BS|BZ|DM|GD|GY|JM|KN|KY|LC|MS|TT|VC|VG)[ \t]+(?:19|20)\d{2}[ \t]+(?:CA|HC|SC|PC)[ \t]+\d{1,4}(?:[ \t]+\((?:CARILAW|JustisOne)\))?)\b"),
            Window::Line(32, 56), (Authority::Case, "court_file_grammar"), |s, _| !in_case(s), &mut found);
    } else {
        // In Safe mode, US federal dockets followed immediately by a court+date parenthetical
        // (`No. 3:17-cv-00101 (D. Alaska, filed May 3, 2017)`, `16-cr-000206 (S.D. Ala. Dec. 7, 2016)`) are unambiguous case citations.
        if !trig_hits[TRIG_FED_DOCKET].is_empty() {
            scan_trig_regex(value, trig_hits[TRIG_FED_DOCKET].iter().copied(), &DOCKET_RE, Window::Line(24, 24), (Authority::Case, "court_file_grammar"), |s, matched| {
                if in_case(s) { return false; }
                // Full district-division docket with judge initials (`3:22-cv-00011-SLG`, `Case No. 3:23-cv-00176-SLG`).
                if matched.contains(':') && matched.rsplit('-').next().is_some_and(|seg| (2..=4).contains(&seg.len()) && seg.bytes().all(|b| b.is_ascii_uppercase())) {
                    return true;
                }
                let after = &value[s + matched.len()..crate::text::line_window_end(value, s + matched.len(), 120)];
                let t = after.trim_start_matches([' ', '\t', ',']);
                // Explicitly labeled `Case No.`/`No.` docket followed by inline court + year (`Case No. 16-cv-1053, United States District Court, ..., June 14, 2017`).
                if (matched.starts_with("Case") || matched.starts_with("No")) && after.starts_with(", ") && has_year_bytes(after.as_bytes()) {
                    return true;
                }
                let Some(open) = t.find('(').filter(|&p| p <= 20) else { return false };
                let Some(close) = t[open..].find(')') else { return false };
                if has_year_bytes(t[open..open + close].as_bytes()) { return true; }
                // Allow a short judge/division parenthetical before the court+date parenthetical: `No 22-cv-1461 (PKC) (SDNY, 22 June 2023)`.
                let rest = t[open + close + 1..].trim_start_matches([' ', '\t', ',']);
                close <= 14 && rest.starts_with('(')
                    && rest.find(')').is_some_and(|c2| has_year_bytes(rest[..c2].as_bytes()))
            }, &mut found);
        }
    }
    let trig_passes: [(usize, &regex::Regex, Window, Family, bool); 6] = [
        (TRIG_CHICAGO_NO, re_static!(r"(?-u:\b)\d{1,4},[ \t]*[Nn]o\.?[ \t]+\d{1,4}[ \t]*\((?:19|20)\d{2}\)[ \t]*:[ \t]*\d{1,5}(?:[\u{2013}-]\d{1,5})?"), Window::Text(12, 36), (Authority::Journal, "article_grammar"), true),
        (TRIG_BB_JOUR, re_static!(r"(?-u:\b)\d{1,4}[ \t]+[A-Z][A-Z0-9.&'\u{2019} -]{4,80}[ \t]+\d{1,5}(?:,[ \t]*\d{1,5}(?:[-\u{2013}]\d{1,5})?|[ \t]+passim)?[ \t]+\((?:18|19|20)\d{2}\)"), Window::Line(64, 64), (Authority::Journal, "article_grammar"), false),
        (TRIG_RSC_YEARLESS, re_static!(r"(?-u)\bR\.?S\.?(?:C|O|B\.?C|A|Q)\.?,?[ \t]+c\.?[ \t]+[A-Z]?-?\d+(?:\.\d+)?\b"), Window::Text(0, 24), (Authority::Statute, "ca_statute_grammar"), false),
        (TRIG_PUB, re_static!(r"(?:\([A-Z][A-Za-z'\u{2019}&. -]{1,36}[:,][ \t]*[A-Z][A-Za-z'\u{2019}&. -]{2,48},[ \t]*(?:1[789]|20)\d{2}\)|[A-Z][A-Za-z'\u{2019} -]{1,24}:[ \t]*[A-Z][A-Za-z'\u{2019}&. -]{2,48},[ \t]*(?:1[789]|20)\d{2}(?:[ \t]*\[(?:1[6-9]|20)\d{2}\])?)"), Window::Line(48, 28), (Authority::Book, "book_grammar"), true),
        (TRIG_VOL, re_static!(r"(?-u:\b)[A-Z][A-Za-z &.'\u{2019}-]{2,70},[ \t]*Vol\.?[ \t]*\d{1,4},?[ \t]+No\.?[ \t]*\d{1,4},?[ \t]+pp?\.?[ \t]*\d{1,5}(?:[ \t]*[-\u{2013}][ \t]*\d{1,5})?"), Window::Line(80, 48), (Authority::Journal, "article_grammar"), false),
        (TRIG_UKEAT, re_static!(r"(?-u:\b)(?:UKEATS?/\d{3,4}/\d{2,5}(?:/[A-Z]{2,4})?|EAT(?:/|[ \t]+)\d{3,4}/\d{2}(?:/[A-Z]{2,4})?|TC/\d{4}/\d{4,5}|SCCA[ \t]+(?:No\.?[ \t]+)?\d{1,4}[ \t]+of[ \t]+(?:19|20)\d{2})\b"), Window::Line(4, 24), (Authority::Case, "court_file_grammar"), false),
    ];
    for (bucket, re, win, fam, need_work) in trig_passes {
        scan_trig_regex(value, trig_hits[bucket].iter().copied(), re, win, fam, |s, _| !in_case(s) && (!need_work || has_work_prefix(s, true, true)), &mut found);
    }
    let is_za_mw = jurisdictions.is_some_and(|js| js.len() == 1 && matches!(js[0].as_str(), "za" | "mw"))
        || (jurisdictions.is_none() && matches!(primary_jur, Some("za" | "mw")));
    if is_za_mw {
        let re = re_static!(r"(?m)^[ \t]*\d{1,3}[ \t]+(?P<act>(?:No\.?[ \t]+)?\d{1,3}[ \t]+of[ \t]+(?:19|20)\d{2})[ \t]*(?:[.,;\r\n]|$|\(|as[ \t]+amended)");
        for caps in re.captures_iter(value) {
            if let Some(act) = caps.name("act") {
                if !in_case(act.start()) {
                    found.push(Anchor::new(act.start()..act.end(), (Authority::Statute, "numbered_statute_grammar")));
                }
            }
        }
    }
    // Parenthesized-year statutes, treaties, constitutions, and chapters, anchored on instrument words.
    {
        let bytes = value.as_bytes();
        let mut py_prev = 0usize;
        for anchor in &instruments {
            if anchor.start < py_prev { continue; }
            let word_end = anchor.start + bytes[anchor.start..].iter().take_while(|b| b.is_ascii_alphabetic()).count();
            let word = &value[anchor.start..word_end];
            let treaty_like = matches!(word, "Statute" | "Convention" | "Treaty" | "Covenant" | "Charter" | "Protocol" | "Constitution" | "Declaration" | "Code");
            let look = if treaty_like { 96 } else { 16 };
            let after = &bytes[word_end..(word_end + look).min(bytes.len())];
            let const_of_yr = word == "Constitution" && after.starts_with(b" of ");
            let treaty_has_yr = treaty_like && has_year_bytes(&bytes[word_end..(word_end + 104).min(bytes.len())]);
            if !const_of_yr {
                if treaty_like {
                    if !treaty_has_yr { continue; }
                } else {
                    let mut p = usize::from(after.first() == Some(&b','));
                    while after.get(p).is_some_and(|&b| b == b' ' || b == b'\t') { p += 1; }
                    let paren_yr = p > 0 && after.first() != Some(&b',') && after.get(p) == Some(&b'(')
                        && after.get(p + 1..p + 5).is_some_and(|y| matches!(&y[..2], b"18" | b"19" | b"20") && y[2].is_ascii_digit() && y[3].is_ascii_digit())
                        && after.get(p + 5) == Some(&b')');
                    let ch_ok = p > 0 && after.get(p..p + 2) == Some(b"Ch");
                    if !paren_yr && !ch_ok { continue; }
                }
            }
            let w_end = crate::text::line_window_end(value, anchor.end, if treaty_like { 104 } else { 24 });
            let tail_m = if const_of_yr {
                re_static!(r"^Constitution[ \t]+of[ \t]+(?:1[789]|20)\d{2}\b")
                    .find(&value[anchor.start..w_end]).map(|m| (m.end(), true))
            } else if treaty_like {
                let re_paren = re_static!(r"^(?:Statute|Convention|Treaty|Covenant|Charter|Protocol|Constitution|Declaration|Code)(?:(?P<of>[ \t]+(?:of|on|for|to|against|concerning|regarding|relating[ \t]+to)(?:[ \t]+(?:the|of|on|in|for|to|and|&|by|all|from|[A-Z][A-Za-z'\u{2019}-]{1,24})){1,10})?[ \t]+\((?:18|19|20)\d{2}\))");
                let re_bare = re_static!(r"^(?P<head>Statute|Convention|Treaty|Covenant|Charter|Protocol|Constitution|Declaration|Code)(?:(?P<of>[ \t]+(?:of|on|for|to|against|concerning|regarding|relating[ \t]+to)(?:[ \t]+(?:the|of|on|in|for|to|and|&|by|all|from|[A-Z][A-Za-z'\u{2019}-]{1,24})){1,10}),?[ \t]+(?:1[789]|20)\d{2}\b|,?[ \t]+(?:1[789]|20)\d{2}\b)");
                re_paren.captures(&value[anchor.start..w_end])
                    .map(|c| (c.get(0).unwrap().end(), c.name("of").is_some()))
                    .or_else(|| re_bare.captures(&value[anchor.start..w_end]).and_then(|c| {
                        let m = c.get(0).unwrap();
                        let has_of = c.name("of").is_some();
                        let head = c.name("head").unwrap().as_str();
                        let next_slash = value[anchor.start + m.end()..].starts_with('/');
                        (!next_slash && has_of && head != "Constitution").then_some((m.end(), true))
                    }))
            } else {
                re_static!(r"^(?:Act|Law|Code|Order|Rules|Regulations?|Ordinance)(?:[ \t]+\((?:18|19|20)\d{2}\)|,?[ \t]+Ch(?:ap)?\.?[ \t]+\d{1,4}(?::\d{1,4})?\b)")
                    .find(&value[anchor.start..w_end])
                    .map(|m| (m.end(), false))
            };
            if let Some((m_end, has_of)) = tail_m {
                let hit_end = anchor.start + m_end;
                let tail_after = value[hit_end..crate::text::line_window_end(value, hit_end, 24)].trim_start_matches([' ', '\t', ',', '(']);
                let series_follows = ["Cap", "CAP", "LFN", "L.F.N", "Rev Ed", "R.E.", "Act No", "No."]
                    .iter().any(|p| tail_after.starts_with(p))
                    || (tail_after.len() >= 11 && tail_after.as_bytes()[..4].iter().all(u8::is_ascii_digit) && tail_after[4..].contains("Rev Ed"));
                if series_follows { continue; }
                let title_start = statute_style_start_above(value, word_end, floors.paragraph_floor(anchor.start).max(py_prev));
                if (title_start < anchor.start || has_of) && !in_case(title_start) {
                    let span_start = title_start.min(anchor.start);
                    let mut reading = crate::classify::Reading::new(Authority::Statute, None, "statute_grammar");
                    let yr_slice = value[anchor.start..hit_end].trim_end_matches([')', ' ']);
                    if yr_slice.len() >= 4 && is_year_bytes(&yr_slice.as_bytes()[yr_slice.len() - 4..]) {
                        reading.fields.year = Some(yr_slice[yr_slice.len() - 4..].to_owned());
                    }
                    py_prev = hit_end;
                    found.push(Anchor { reading: Some(Box::new(reading)), ..Anchor::new(span_start..hit_end, (Authority::Statute, "statute_grammar")) });
                }
            }
        }
    }
    // Edition+year and flexible publisher-first book parentheticals.
    scan_trig_regex(value, trig_hits[TRIG_ED_YR].iter().copied(),
        re_static!(r"(?:\(\d{1,2}(?:st|nd|rd|th)[ \t]+ed\.?,?[ \t]*(?:1[89]|20)\d{2}\)|\b\d{1,2}(?:st|nd|rd|th)?[ \t]+ed\.?[ \t]+\((?:1[89]|20)\d{2}\)|\([A-Z][A-Za-z&'. -]{2,36},[ \t]*(?:\d{1,2}(?:st|nd|rd|th)[ \t]+ed\.?,?[ \t]*)?(?:[A-Z][A-Za-z' -]{2,24},?[ \t]*)?(?:1[89]|20)\d{2}\)|\([A-Z][A-Za-z&'. -]{2,44}[ \t]+(?:Press|Publishing|Publishers|Maxwell|Butterworths|LexisNexis)[ \t]+(?:\d{1,2}(?:st|nd|rd|th)[ \t]+ed\.?[ \t]+)?(?:1[89]|20)\d{2}\))"),
        Window::Line(56, 48), (Authority::Book, "book_grammar"),
        |s, matched| !in_case(s) && !looks_like_court_date_imprint(matched, &value[crate::text::window_start(value, s, 120)..s]) && has_work_prefix(s, true, true),
        &mut found);
    // Harvard / APA author-year inline citations: `Zedner (2007: 262)`, `(Smith, 2019)`, `Smith et al. (2018)`.
    if moderate {
        let colon_re = re_static!(r"(?-u:\b)[A-Z][a-z'\u{2019}-]{2,24}(?:[ \t]+(?:and|&)[ \t]+[A-Z][a-z'\u{2019}-]{2,24}|[ \t]+et[ \t]+al\.?)?[ \t]+\((?:19|20)\d{2}[a-z]?(?::[ \t]*\d{1,5}(?:[-\u{2013}]\d{1,5})?|,[ \t]*pp?\.?[ \t]*\d{1,5}(?:[-\u{2013}]\d{1,5})?)\)");
        let et_al_re = re_static!(r"(?-u:\b)[A-Z][a-z'\u{2019}-]{2,24}[ \t]+et[ \t]+al\.?[ \t]+\((?:19|20)\d{2}[a-z]?\)");
        let paren_re = re_static!(r"\([A-Z][a-z'\u{2019}-]{2,24}(?:[ \t]+(?:and|&)[ \t]+[A-Z][a-z'\u{2019}-]{2,24}|[ \t]+et[ \t]+al\.?),[ \t]*(?:19|20)\d{2}[a-z]?(?:(?:,[ \t]*pp?\.?|:[ \t]*)[ \t]*\d{1,5}(?:[-\u{2013}]\d{1,5})?)?\)");
        let mut prev_end = 0usize;
        for &(m_start, m_end) in &trig_hits[TRIG_AUTHOR_YEAR] {
            if m_start < prev_end { continue; }
            let w_start = crate::text::line_window_start(value, m_start, 48).max(prev_end);
            let slice = &value[w_start..crate::text::line_window_end(value, m_end, 28)];
            let hit = if matches!(&value.as_bytes()[m_start..m_end], b"(19" | b"(20") {
                colon_re.find(slice).or_else(|| et_al_re.find(slice))
            } else if include_relaxed { paren_re.find(slice) } else { None };
            if let Some(hit) = hit {
                let (s, e) = (w_start + hit.start(), w_start + hit.end());
                let first_word = value[s..e].trim_start_matches('(').split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
                let is_non_author = crate::metadata::is_english_month(first_word, false) || matches!(first_word,
                    "Spring" | "Summer" | "Fall" | "Autumn" | "Winter"
                        | "Act" | "Bill" | "Code" | "Order" | "Rule" | "Rules" | "Section" | "Article"
                        | "Chapter" | "Part" | "Table" | "Figure" | "Report" | "Budget" | "Notice"
                        | "Canada" | "Australia" | "England" | "Wales" | "Scotland" | "Ireland"
                        | "India" | "Kenya" | "Nigeria" | "Singapore" | "Malaysia" | "Philippines"
                        | "Alberta" | "Ontario" | "Quebec" | "Victoria" | "Queensland"
                        | "See" | "Also" | "Compare" | "Since" | "After" | "Before" | "Between" | "Under");
                if !is_non_author && !in_case(s) {
                    prev_end = e;
                    found.push(Anchor::new(s..e, (Authority::Journal, "article_grammar")));
                }
            }
        }
    }
    // Yearless Nth Edition / Release N treatises.
    scan_trig_regex(value, trig_hits[TRIG_EDITION].iter().copied(),
        re_static!(r"(?-u:\b)(?:\d{1,2}(?:st|nd|rd|th)[ \t]+[Ee]dition|Release[ \t]+\d{1,4})\b"),
        Window::Line(16, 4), (Authority::Book, "book_edition_grammar"),
        |s, matched| {
            let after = s + matched.len();
            !in_case(s)
                && re_static!(r"^(?:[ \t]*,)?[ \t]*(?:at[ \t]+)?(?:p(?:p|ages?)?\.?|para(?:graph)?s?\.?)[ \t]*\d")
                    .is_match(&value[after..crate::text::line_window_end(value, after, 32)])
                && value[work_style_start_above(value, s, styled_floor(value, 0, s))..s].chars().any(char::is_alphabetic)
        }, &mut found);
    if !trig_hits[TRIG_BPR].is_empty() {
        for &(m_start, m_end) in &trig_hits[TRIG_BPR] {
            let w_start = crate::text::line_window_start(value, m_start, 24);
            let w_end = crate::text::line_window_end(value, m_end, 12);
            for caps in re_static!(r"\((?P<year>(?:19|20)\d{2})\)[ \t]+(?P<volume>\d{1,3})[ \t]+BPR[ \t]+(?P<page>\d{4,6})\b")
                .captures_iter(&value[w_start..w_end])
            {
                let whole = caps.get(0).unwrap();
                let span = w_start + whole.start()..w_start + whole.end();
                if in_case(span.start) { continue; }
                let mut r = crate::classify::Reading::new(Authority::Case, Some(crate::model::Format::Reporter), "reporter_grammar");
                r.jurisdiction = Some("au".to_owned());
                (r.fields.year, r.fields.volume, r.fields.reporter, r.fields.page) = (
                    caps.name("year").map(|m| m.as_str().to_owned()), caps.name("volume").map(|m| m.as_str().to_owned()),
                    Some("BPR".to_owned()), caps.name("page").map(|m| m.as_str().to_owned()));
                found.push(Anchor { reading: Some(Box::new(r)), ..Anchor::new(span, (Authority::Case, "reporter_grammar")) });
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
        let before = value[..anchor.span.start].trim_end_matches([' ', ',']);
        crate::text::ends_ascii_ci(before, &["repealed"]) && {
            let prev = before[..before.len() - 8].trim_end().rsplit(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
            !crate::text::matches_ascii_ci(prev, &["not", "the", "a", "this", "now", "said", "formerly"])
        }
    });
    if include_relaxed {
        let proper: Vec<Hit> = found.iter().filter(|a| !a.relaxed).map(|a| a.span.clone()).collect();
        found.retain(|a| !a.relaxed || !proper.iter().any(|p| a.span.start < p.end && p.start < a.span.end));
    }
    // Absorb a trailing URL/DOI directly following a journal, book, report or treaty citation
    // rather than emitting a duplicate bare `online_grammar` hit.
    found.sort_by_key(|a| (a.span.start, std::cmp::Reverse(a.span.end)));
    let mut keep_anchor = vec![true; found.len()];
    let mut last_absorptive: Option<usize> = None;
    for i in 0..found.len() {
        if found[i].family.is_some_and(|(_, r)| r == "online_grammar") {
            if let Some(prev) = last_absorptive.filter(|&p| found[p].span.end <= found[i].span.start) {
                let gap = &value[found[prev].span.end..found[i].span.start];
                if gap.len() <= 8 && gap.bytes().all(|b| matches!(b, b' ' | b'\t' | b'.' | b',' | b':')) {
                    let prev_reason = found[prev].family.map_or("", |(_, r)| r);
                    let url_text = value[found[i].span.clone()].to_owned();
                    let new_end = link_end_with_closer(value, &found[i].span);
                    if found[prev].reading.is_none() {
                        found[prev].reading = crate::classify::read(&value[found[prev].span.clone()], prev_reason).map(Box::new);
                    }
                    found[prev].span.end = new_end;
                    if let Some(reading) = &mut found[prev].reading { reading.fields.url.get_or_insert(url_text); }
                    keep_anchor[i] = false;
                    continue;
                }
            }
        }
        if matches!(found[i].family, Some((Authority::Journal | Authority::Treaty | Authority::BookChapter, r)) if r != "online_grammar") {
            if last_absorptive.is_none_or(|p| found[i].span.end > found[p].span.end) {
                last_absorptive = Some(i);
            }
        } else if found[i].span.start > last_absorptive.map_or(0, |p| found[p].span.end) {
            last_absorptive = None;
        }
    }
    retain_mask(&mut found, keep_anchor);
    let mut found = resolve(found, |anchor| &anchor.span);
    let mut keep_merged = vec![true; found.len()];
    for i in 1..found.len() {
        if found[i].family.is_some_and(|(_, r)| r == "foreign_statute_grammar")
            && found[i].reading.as_ref().is_some_and(|r| {
                r.format == Some(crate::model::Format::StatuteVolume) && r.jurisdiction.as_deref() == Some("uk")
            })
            && found[i - 1].family.is_some_and(|(_, r)| matches!(r, "title_year_statute_grammar" | "titled_statute_grammar"))
            && found[i - 1].span.end <= found[i].span.start
        {
            let gap = &value[found[i - 1].span.end..found[i].span.start];
            if gap.trim_matches(|c: char| c.is_whitespace() || c == ',') == "("
                && value[found[i].span.end..].trim_start().starts_with(')')
            {
                found[i].claimed_style = Some((found[i - 1].span.start, found[i - 1].span.end));
                keep_merged[i - 1] = false;
            }
        }
    }
    retain_mask(&mut found, keep_merged);
    found
}

fn match_book_paren(
    value: &str,
    open: usize,
    close: usize,
    colon_pos: Option<usize>,
) -> Option<(Hit, Vec<(&'static str, Hit)>)> {
    let inner_start = open + 1;
    let inner_end = close - 1;
    let inner = &value[inner_start..inner_end];
    let ib = inner.as_bytes();
    let mut groups: Vec<(&'static str, Hit)> = Vec::new();
    // `inner` is already guaranteed to contain no `(`, `)`, or `\n`.
    let ends_year = |s: &str| s.len() >= 4 && is_year_bytes(&s.as_bytes()[s.len() - 4..]);
    let no_delim = |s: &str, comma: bool| !s.as_bytes().iter().any(|&b| matches!(b, b';' | b':') || (comma && b == b','));
    let is_ord_prefix = |s: &str| -> Option<usize> {
        let d = s.bytes().take_while(u8::is_ascii_digit).count();
        ((1..=2).contains(&d) && matches!(s.get(d..d + 2), Some("st" | "nd" | "rd" | "th"))).then_some(d + 2)
    };
    if let Some(colon) = colon_pos.filter(|_| ib[0].is_ascii_uppercase()) {
        let place = inner[..colon].trim();
        let after_colon = inner[colon + 1..].trim_start();
        let non_place = [
            "see", "cf", "compare", "note", "nb", "n.b.", "suit", "case", "file",
            "application", "petition", "appeal", "received", "accepted", "published",
            "revised", "available", "source", "url", "doi", "accessed", "cited",
            "quoted", "emphasis", "hereinafter", "hereafter", "refer", "ref", "ex",
            "exhibit", "judgment", "decision", "order", "ruling", "section",
            "article", "rule", "regulation", "act", "law", "schedule", "contra",
            "accord", "but see", "e.g.", "i.e.",
        ];
        let place_lower = place.to_ascii_lowercase();
        let is_non_place = non_place.iter().any(|&pfx| {
            place_lower == pfx
                || (place_lower.starts_with(pfx)
                    && matches!(place_lower.as_bytes().get(pfx.len()), Some(b' ' | b'.')))
        }) || ["Law No", "Act No", "Suit No", "Case No", "Decision No", "/PUU-"]
            .iter()
            .any(|m| after_colon.contains(m));
        let acb = after_colon.as_bytes();
        let ok = !is_non_place && (1..=61).contains(&inner[..colon].chars().count()) && acb.windows(4).enumerate().any(|(pos, w)| {
            let mlen = if is_year_bytes(w) { 4 } else if acb.get(pos..pos + 11).is_some_and(|s| s.eq_ignore_ascii_case(b"forthcoming")) { 11 } else { return false };
            after_colon[..pos].chars().count() <= 180 && after_colon[pos + mlen..].chars().count() <= 90
        });
        if !ok { return None; }
        groups.push(("place", inner_start..inner_start + colon));
        groups.push(("imprint", inner_start + (inner.len() - after_colon.len())..inner_end));
    } else {
        let group = if let Some((before_ed, after_ed)) = inner.split_once(" ed.,") {
            (ib[0].is_ascii_uppercase() && (3..=121).contains(&before_ed.chars().count())
                && after_ed.as_bytes().windows(4).enumerate().any(|(pos, w)| {
                    is_year_bytes(w) && (2..=90).contains(&after_ed[..pos].chars().count()) && after_ed[pos + 4..].chars().count() <= 20
                })).then_some("bb_book_imprint")
        } else if inner.ends_with("Press") && ib.get(..4).is_some_and(is_year_bytes) {
            let rest = inner[4..].trim_start();
            (rest.len() < inner.len() - 4 && rest.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                && (4..=81).contains(&rest[..rest.len() - 5].chars().count())).then_some("year_press_imprint")
        } else if ib.contains(&b',') {
            let (head, semi_tail) = inner.split_once(';').map_or((inner, None), |(h, t)| (h, Some(t)));
            let semi_ok = semi_tail.is_none_or(|t| (1..=40).contains(&t.trim_start().chars().count()));
            let head_before_yr = (semi_ok && ib[0].is_ascii_uppercase() && ends_year(head))
                .then(|| head[..head.len() - 4].trim_end().strip_suffix(',')).flatten();
            if head_before_yr.is_some_and(|p| no_delim(p, true) && (2..=91).contains(&p.chars().count())) {
                Some("publisher_imprint")
            } else if head_before_yr.and_then(|s| s.split_once(',')).is_some_and(|(city, rest)| {
                let city_rest = &city[1..];
                let pub_part = rest.trim_start();
                (1..=35).contains(&city_rest.chars().count())
                    && city_rest.chars().all(|c| c.is_ascii_alphabetic() || matches!(c, '.' | '\'' | '\u{2019}' | '-' | ' '))
                    && pub_part.len() < rest.len() && pub_part.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                    && no_delim(pub_part, false) && (3..=81).contains(&pub_part.chars().count())
            }) {
                Some("city_comma_imprint")
            } else if semi_tail.is_none() && ends_year(inner) && inner.contains("edn,")
                && is_ord_prefix(inner).is_some_and(|ord_end| {
                    let after_ord = inner[ord_end..].trim_start();
                    after_ord.len() < inner.len() - ord_end && after_ord.strip_prefix("edn,").is_some_and(|after_edn| {
                        let p = after_edn.trim_start();
                        let before_yr = p[..p.len().saturating_sub(4)].trim_end();
                        before_yr.len() + 1 == p.len().saturating_sub(4)
                            && p.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                            && no_delim(before_yr, true) && (2..=81).contains(&before_yr.chars().count())
                    })
                })
            {
                Some("oscola_imprint")
            } else if semi_tail.is_none() && ib[0].is_ascii_uppercase() && ends_year(inner) && inner.contains(" ed,")
                && inner[..inner.len() - 4].trim_end().strip_suffix("ed,").and_then(|s| s.trim_end().rsplit_once(',')).is_some_and(|(pub_comma, ord)| {
                    let ord_trim = ord.trim_start();
                    is_ord_prefix(ord_trim) == Some(ord_trim.len()) && no_delim(pub_comma, false) && (2..=81).contains(&pub_comma.chars().count())
                })
            {
                Some("aglc_imprint")
            } else { None }
        } else if ib[0].is_ascii_uppercase() && ends_year(inner) && inner.len() >= 7
            && ib[inner.len() - 5].is_ascii_whitespace()
            && no_delim(&inner[..inner.len() - 5], true)
            && (2..=81).contains(&inner[..inner.len() - 5].chars().count())
            && !inner[..inner.len() - 5].bytes().any(|b| b.is_ascii_digit())
            && !(inner.contains(" of ") && ["Act", "Order", "Ordinance", "Decree", "Law", "Notice", "Regulation", "Resolution", "Proclamation", "Bill"].iter().any(|w| inner.contains(w)))
        {
            Some("oscola_imprint")
        } else { None };
        groups.push((group?, inner_start..inner_end));
    }
    let mut hit_end = close;
    let after = &value[close..];
    let trimmed = after.trim_start();
    if trimmed.len() < after.len() {
        let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
        if (1..=6).contains(&digits) && !trimmed[digits..].starts_with(|c: char| c.is_alphanumeric() || c == '_') {
            let fp_start = close + (after.len() - trimmed.len());
            let fp_end = fp_start + digits;
            groups.push(("first_page", fp_start..fp_end));
            hit_end = fp_end;
        }
    }
    Some((open..hit_end, groups))
}

fn inner_looks_like_court_date(inner: &str) -> bool {
    let mut words = inner.split_whitespace().peekable();
    while let Some(word) = words.next() {
        if crate::metadata::is_english_month(word.trim_end_matches('.'), true)
            && words.peek().is_some_and(|next| next.starts_with(|c: char| c.is_ascii_digit()))
        { return true; }
    }
    const COURT_MARKERS: [&str; 12] = ["Cir.", "App.", "Dist.", "Ct.", "Bankr.", "S.D.", "N.D.", "E.D.", "W.D.", "M.D.", "C.D.", "D. "];
    COURT_MARKERS.iter().any(|m| inner.contains(m))
        || inner.split_whitespace().next().and_then(|t| t.strip_prefix("CA")).is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
}

fn looks_like_court_date_imprint(matched: &str, style_slice: &str) -> bool {
    (style_slice.contains("Case ") && style_slice.contains("-cv-"))
        || inner_looks_like_court_date(matched.trim().strip_prefix('(').and_then(|r| r.split(')').next()).unwrap_or(matched))
}

fn publication_metadata(text: &str, start: usize) -> bool {
    let before = &text[crate::text::window_start(text, start, 384)..start];
    let previous = before.trim_end().rsplit('\n').next().unwrap_or_default().trim();
    const METADATA_CUES: &[&[u8]] = &[
        b"cite this article", b"suggested citation", b"published reference",
        b"recommended citation", b"article reuse guidelines", b"issn ",
    ];
    crate::text::starts_ascii_ci(previous, &["Volume "]) || previous.contains(" - Volume ")
        || METADATA_CUES.iter().any(|&cue| crate::text::contains_ascii_ci(before, cue))
        || (start <= 4096 && !previous.contains(['"', '\u{201c}', '\u{201d}', '\u{2018}', '\u{2019}'])
            && !previous.contains(". ") && previous.contains(['-', '\u{2013}'])
            && (previous.contains("Journal ") || previous.contains("Journal,")))
}

fn journal_before_doi(text: &str, at: usize, doi: bool) -> Option<usize> {
    let before = &text[crate::text::window_start(text, at, 180)..at];
    let imprint = before.rsplit_once(['"', '\u{201d}', '\u{2019}', '\u{00bb}'])?.1.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    if imprint.is_empty() || imprint.contains("://") || imprint.contains([';', '>', '\u{201c}']) { return None; }
    if !doi && (imprint.contains('\n') || imprint.len() > 140
        || crate::text::contains_ascii_ci(imprint, b"online:")
        || crate::text::contains_ascii_ci(imprint, b"available at")
        || imprint.trim_end().ends_with('<')
        || !imprint.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ',' | ')' | ']')).ends_with(|c: char| c.is_ascii_digit()))
    { return None; }
    (imprint.chars().any(char::is_alphabetic) && imprint.bytes().any(|b| b.is_ascii_digit())).then_some(at - imprint.len())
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
    // Strip a sentence word glued without whitespace after a file extension (`.shtml.the`, `.pdf.The`).
    if let Some((stem, word)) = text[link.clone()].rsplit_once('.') {
        let lower_ext = stem.rsplit('.').next().unwrap_or("");
        if matches!(lower_ext, "html" | "htm" | "shtml" | "pdf" | "aspx" | "asp" | "php" | "jsp")
            && (1..=10).contains(&word.len())
            && word.bytes().all(|b| b.is_ascii_alphabetic())
            && !matches!(word, "gz" | "bz" | "xz" | "zip" | "bak" | "sig" | "asc" | "map")
        {
            link.end = link.start + stem.len();
        }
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
    let from = floor.max(crate::text::window_start(text, end, 200)).min(end);
    if from >= end {
        return link_start;
    }
    let slice = &text[from..end];
    // `attach.link` always ends with `(?:online...|available\s+at|at)\s*<?\s*$`, so without `"at"` or `"online"` nothing matches.
    if !crate::text::contains_ascii_ci(slice, b"at") && !crate::text::contains_ascii_ci(slice, b"online") {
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
    let max_limit = limit.max(end);
    loop {
        let rest = &text[end..max_limit];
        let gap_rel = rest
            .char_indices()
            .find(|&(_, ch)| !javascript_whitespace(ch) && !matches!(ch, '.' | ',' | ';' | ':' | '\\' | '[' | '<' | '('))
            .map_or(rest.len(), |(rel, _)| rel);
        let gap_end = end + gap_rel;
        if gap_end >= max_limit { break; }
        let has_lt = text.as_bytes()[end..gap_end].contains(&b'<');
        if !has_lt && !matches!(text.as_bytes()[gap_end], b'h' | b'H' | b'w' | b'W' | b'p' | b'P' | b'd' | b'D') {
            break;
        }
        let mut scan_end = crate::text::window_end(text, gap_end, 512).min(max_limit);
        while scan_end < max_limit && !text.as_bytes()[scan_end].is_ascii_whitespace() {
            scan_end = crate::text::window_end(text, scan_end, 64).min(max_limit);
        }
        let Some(next) = ONLINE_SOURCE.find_all(&text[end..scan_end]).next() else { break };
        let next = link_core(text, end + next.start()..end + next.end());
        if !alternate_link(text, end, next.start) { break; }
        end = link_end_with_closer(text, &next);
    }
    // The date it was visited closes the link: "<...> (last visited 1 July 2024)", and an
    // explanation in parentheses after it belongs to the citation.
    let cap = limit.max(end).min(crate::text::window_end(text, end, 64));
    let end = end + ACCESS_DATE.find_screened(&text[end..cap]).map_or(0, |found| found.end());
    metadata::citation_parenthetical(text, end, limit.max(end)).map_or(end, |range| range.end)
}

/// Whether the journal grammar reads all of a core: the one family [`occurrence_family`] names a journal.
pub(super) fn journal_core(core: &str) -> bool {
    JOURNAL_PATTERN.find_screened(core).is_some_and(|hit| hit.start() == 0 && hit.end() == core.len())
}

fn extend_statutory_instrument_title(value: &str, end: usize) -> Option<usize> {
    let tail_end = crate::text::line_window_end(value, end, 140);
    let m = re_static!(r"^\s+\([A-Z][^()\n]{1,100}\)\s+(?:Regulations|Rules|Order|Scheme|Code|Directions|By-?laws),?\s+(?:1[6-9]|20)\d{2}\b(?:\s*\((?:C(?:th)?|Vic|NSW|Qld|SA|WA|Tas|N[TZI]|ACT|UK|Scot|Wales|Imp|Ire|Can(?:ada)?|USA?|Sing(?:apore)?)\))?").find(value.get(end..tail_end)?)?;
    Some(end + m.end())
}

fn tail_after_ws(value: &str, end: usize, max_len: usize, allow_nbsp: bool) -> Option<(usize, &str)> {
    let tail = value.get(end..crate::text::line_window_end(value, end, max_len))?;
    let trimmed = tail.trim_start_matches(|c: char| matches!(c, ' ' | '\t') || (allow_nbsp && c == '\u{a0}'));
    let ws = tail.len() - trimmed.len();
    (ws > 0).then_some((end + ws, trimmed))
}

/// Match an unparenthesized trailing jurisdiction qualifier after a statute year
/// (e.g. `Life Insurance Act 1945 Cth`, `Crimes Act 1958 Vic`).
fn extend_statute_jur_code(value: &str, end: usize) -> Option<usize> {
    if value[..end].ends_with(')') {
        return None;
    }
    let (start, after_ws) = tail_after_ws(value, end, 24, true)?;
    const CODES: &[&str] = &[
        "N.S.W.", "C.T.H.", "Q.L.D.", "V.I.C.", "T.A.S.", "A.C.T.",
        "N.Z.", "N.I.", "U.K.", "U.S.", "S.A.", "W.A.", "N.T.", "Vic.", "Alta.",
        "Canada", "Singapore", "Ireland", "Ontario",
        "Cth", "NSW", "Vic", "Qld", "Tas", "ACT", "Scot", "Wales", "Imp", "Ire",
        "Can", "USA", "Sing", "SA", "WA", "NT", "NZ", "NI", "UK", "US", "HK",
    ];
    let code = match_code(after_ws, CODES, false)?;
    let rest = &after_ws[code.len()..];
    let two_ascii_upper = code.bytes().filter(|b| b.is_ascii_alphabetic()).count() == 2
        && code.bytes().all(|b| b.is_ascii_uppercase() || b == b'.');
    (!(two_ascii_upper && rest.trim_start_matches([' ', '\t', '\u{a0}']).starts_with(|c: char| c.is_ascii_digit())))
        .then_some(start + code.len())
}

const ZA_COURT_CODES: &[&str] = &[
    "SECLD", "NWM", "SCA", "CPD", "WLD", "TPD", "NPD", "ECD", "WCC", "GNP", "GSP",
    "KZP", "KZD", "KZN", "ECG", "ECP", "ECM", "LAC", "CAC", "CC", "AD", "GJ", "GP",
    "FB", "NC", "LP", "MP", "LC",
];

pub(super) fn match_code<'a>(s: &str, codes: &[&'a str], case_insensitive: bool) -> Option<&'a str> {
    codes.iter().copied().find(|&c| {
        let ok = if case_insensitive {
            s.get(..c.len()).is_some_and(|p| p.eq_ignore_ascii_case(c))
        } else {
            s.starts_with(c)
        };
        ok && !s[c.len()..].starts_with(|ch: char| ch.is_ascii_alphanumeric())
    })
}

/// Extend compact South African reports (`2012(8) BCLR 840 CC`, `2017(1) SA 468 SCA`, `2015 6 SA 388 (WCC)`)
/// over a trailing bare or parenthesized ZA court code.
fn extend_za_court_code(value: &str, end: usize) -> Option<usize> {
    let (start, after_ws) = tail_after_ws(value, end, 16, false)?;
    if let Some(inside) = after_ws.strip_prefix('(') {
        return match_code(inside, ZA_COURT_CODES, true)
            .filter(|c| inside[c.len()..].starts_with(')'))
            .map(|c| start + c.len() + 2);
    }
    match_code(after_ws, ZA_COURT_CODES, false).map(|c| start + c.len())
}

/// Extend year-led Commonwealth/South African reporter hits (`[1982] 1 MLJ 112 CA`,
/// `[1960] MLJ 52 , PC`, `2017 (6) SA 435 GP`) across a trailing unparenthesized court suffix.
pub(super) fn extend_cw_court_code(value: &str, anchor: &mut Anchor, limit: usize) {
    let Some((_, reason)) = anchor.family else { return };
    if anchor.span.end >= limit { return; }
    let Some(reading) = anchor.reading.as_mut() else { return };
    let tail = value.get(anchor.span.end..limit.min(crate::text::line_window_end(value, anchor.span.end, 16))).unwrap_or("");
    if reading.format == Some(crate::Format::Neutral) {
        let after = tail.trim_start_matches([' ', '\t']);
        let ws = tail.len() - after.len();
        if ws == 0 { return; }
        let Some(series) = reading.fields.series.clone() else { return };
        const DIVS: &[&str] = &[
            "Admin", "Admlty", "Ch", "Comm", "Fam", "KB", "QB", "TCC", "Pat",
            "IPEC", "SCCO", "AAC", "IAC", "LC", "GRC", "TC", "B", "Costs", "Mercantile",
        ];
        let (ext, div) = if let Some(rest) = after.strip_prefix('(') {
            let Some((inside, _)) = rest.split_once(')') else { return };
            let Some(&div) = DIVS.iter().find(|&&d| d == inside) else { return };
            (ws + 1 + inside.len() + 1, div)
        } else {
            let Some(div) = match_code(after, DIVS, false).filter(|&d| d != "B") else { return };
            (ws + div.len(), div)
        };
        let divided = format!("{series} {div}");
        if crate::registry::registry().has_court_surface(&divided) {
            anchor.span.end += ext;
            reading.fields.series = Some(divided.clone());
            reading.court = Some(divided);
        }
        return;
    }
    if !matches!(reason, "reporter_grammar" | "ng_part_reports_grammar") { return; }
    let rep = reading.fields.reporter_canonical.as_deref()
        .or(reading.fields.reporter.as_deref())
        .map(|s| s.split(" (").next().unwrap_or(s).trim())
        .unwrap_or("");
    let target = matches!(rep,
        "MLJ" | "CLJ" | "AMR" | "MLRA" | "SLR" | "IRLR" | "ICR"
            | "AC" | "WLR" | "All ER" | "QB" | "KB" | "Ch" | "SA" | "SALR" | "SACR" | "BCLR" | "All SA"
            | "NWLR" | "All FWLR" | "FWLR" | "NLR");
    if !target || reading.court.is_some() || reading.fields.court_text.is_some() { return; }
    let no_comma = tail.trim_start_matches([' ', '\t']);
    let (after, has_comma) = no_comma.strip_prefix(',')
        .map_or((no_comma, false), |r| (r.trim_start_matches([' ', '\t']), true));
    let ws_before = tail.len() - after.len();
    if ws_before == 0 { return; }
    const EXTRA: &[&str] = &["F. C.", "F.C.", "P. C.", "P.C.", "C. A.", "C.A.", "EAT", "PC", "JSC", "CA", "FC", "SC", "HC", "HL"];
    let code = if has_comma {
        match_code(after, &EXTRA[..8], false)
            .or_else(|| (!matches!(rep, "AC" | "WLR" | "All ER" | "QB" | "KB" | "Ch" | "IRLR" | "ICR")).then(|| match_code(after, &["CA", "FC", "SC"], false)).flatten())
    } else {
        match_code(after, ZA_COURT_CODES, false).or_else(|| match_code(after, EXTRA, false))
    };
    if let Some(code) = code {
        anchor.span.end += ws_before + code.len();
        reading.fields.court_text = Some(code.to_owned());
        reading.court = Some(code.to_owned());
    }
}

/// Extend a treaty series span backward across AGLC/OSCOLA opening signature/adoption clauses
/// (`opened for signature 19 Dec 1966, `, `(adopted 14 Feb 2001, entered into force ...) `)
/// and forward across trailing `(entered into force ...)` parentheticals.
fn extend_treaty_span(value: &str, hit: &mut Hit) {
    let w_start = crate::text::window_start(value, hit.start, 140);
    let before = &value[w_start..hit.start];
    if let Some(caps) = re_static!(
        r"(?:\(\s*(?:adopted|opened\s+for\s+signature|signed|done)(?:\s+(?:on|at))?\s+[^()\n]{3,120}\)\s*$|(?:,\s*|^\s*)(?P<clause>(?:opened\s+for\s+signature|signed|done)(?:\s+(?:on|at))?\s+(?:\b(?:Jan|Feb|Mar|Apr|Aug|Sept?|Oct|Nov|Dec|Conv|No)\.|[^.;\n]){0,45}\d(?:\b(?:Jan|Feb|Mar|Apr|Aug|Sept?|Oct|Nov|Dec|Conv|No)\.|[^.;\n]){2,85}(?:,|\s+reprinted\s+in)\s*)$)"
    ).captures(before) {
        let start = caps.name("clause").map_or_else(|| caps.get(0).unwrap().start(), |c| c.start());
        if !crate::text::has_blank_line(&before[start..]) {
            hit.start = w_start + start;
        }
    }
    let w_end = crate::text::window_end(value, hit.end, 80);
    if let Some(m) = re_static!(
        r"^\s*\(\s*(?:entered\s+into\s+force|entry\s+into\s+force|in\s+force)\b[^()\n]{3,65}\)"
    ).find(&value[hit.end..w_end]) {
        hit.end += m.end();
    }
}

fn extend_eu_case_ecli(value: &str, hit: &Hit) -> Option<Hit> {
    let matched = &value[hit.clone()];
    let (mut start, mut end) = (hit.start, hit.end);
    if matched.starts_with("EU:") || matched.starts_with("ECLI:") {
        let w_start = crate::text::line_window_start(value, hit.start, 96);
        if let Some(m) = re_static!(r"(?-u:\b)(?:Joined\s+Cases\s+)?[CTF][-\u{2011}\u{2013}]\d{1,4}/\d{2}(?:\s*[PR](?:\(R\))?)?(?:\s*(?:and|,|&)\s*[CTF][-\u{2011}\u{2013}]\d{1,4}/\d{2}(?:\s*[PR](?:\(R\))?)?){0,4},\s*(?:not\s+(?:yet\s+)?published,\s*)?(?:in\s+full,\s*)?$").find(&value[w_start..hit.start]) {
            start = w_start + m.start();
        }
    } else {
        let w_end = crate::text::line_window_end(value, hit.end, 72);
        if let Some(m) = re_static!(r"^,\s*(?:not\s+(?:yet\s+)?published,\s*)?(?:in\s+full,\s*)?(?:ECLI:)?EU:[CTFP]:\s*\d{4}:\s*\d{1,5}\b").find(&value[hit.end..w_end]) {
            end = hit.end + m.end();
        }
    }
    let bare_case = matched.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("case ")) && start == hit.start && end == hit.end;
    if !bare_case && start > 0 && value.as_bytes().get(start - 1) == Some(&b'(') && value.as_bytes().get(end) == Some(&b')') {
        start -= 1;
        end += 1;
    }
    (start < hit.start || end > hit.end).then_some(start..end)
}

fn extend_cap_statute_series(value: &str, end: usize) -> Option<(usize, Option<std::ops::Range<usize>>)> {
    let tail = value.get(end..crate::text::line_window_end(value, end, 96))?;
    if tail.as_bytes().contains(&b'R') {
        if let Some(caps) = re_static!(r"^(?:\s*,)?\s+(?:\[\s*)?R\.?\s*E\.?\s*(?P<year>(?:19|20)\d{2})(?:\s*\])?").captures(tail) {
            return Some((end + caps.get(0)?.end(), caps.name("year").map(|y| end + y.start()..end + y.end())));
        }
    }
    if !tail.as_bytes().contains(&b'L') { return None; }
    let caps = re_static!(r"^(?:\s*,)?\s+(?:L\.?\s*F\.?\s*N\.?(?:\s*\([^)\n]{1,20}\))?|Laws\s+of\s+(?:the\s+)?(?:Federal\s+Republic\s+of\s+Nigeria|Federation\s+of\s+Nigeria|Northern\s+Nigeria|Malawi|Tanzania|Kenya|Uganda|Zambia|[A-Z][a-z]+(?:\s+[A-Z][a-z]+){0,2}\s+State))(?:\s*,?\s*(?P<year>(?:19|20)\d{2}))?\b").captures(tail)?;
    Some((end + caps.get(0)?.end(), caps.name("year").map(|y| end + y.start()..end + y.end())))
}

/// Extend Philippine `G.R. No.` / `G.R. Nos.` past docket ranges/conjunctions (`-20 & 108037-39`)
/// and promulgated date (`, July 22, 2003` or `, 23 March 2022`).
fn extend_ph_gr_tail(value: &str, end: usize) -> Option<(usize, usize, Option<std::ops::Range<usize>>)> {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(&format!(
        r"^(?P<docket>(?:\s*[-–]\s*\d{{1,5}})?(?:\s*(?:&|and)\s*(?:L-)?\d{{1,6}}(?:\s*[-–]\s*\d{{1,5}})?)*)(?:\s*,\s*(?:{MONTH_PAT}\.?\s+\d{{1,2}}\s*,\s*|\d{{1,2}}\s+{MONTH_PAT}\.?\s+)(?P<year>(?:19|20)\d{{2}})\b)?"
    )).expect("ph gr tail"));
    let caps = RE.captures(value.get(end..crate::text::line_window_end(value, end, 72))?)?;
    let full = caps.get(0)?;
    (!full.is_empty()).then(|| (
        end + full.end(),
        end + caps.name("docket").map_or(0, |m| m.end()),
        caps.name("year").map(|y| end + y.start()..end + y.end()),
    ))
}

/// A core's occurrence family, not its registry identity.
pub(super) fn occurrence_family(core: &str) -> Family {
    if journal_core(core) { return (Authority::Journal, "journal_grammar"); }
    if let Some(c) = crate::classify::ROUTING.captures(core).filter(|c| c.get(0).is_some_and(|m| m.range() == (0..core.len()))) {
        return if c.name("ca_statute").is_some() { (Authority::Statute, "provider_statute_routing") } else { (Authority::Case, "provider_routing") };
    }
    if super::anchors::is_reporter_splitter_whole(core) { return (Authority::Case, "reporter_grammar"); }
    (if crate::text::contains_ascii_ci(core, b"canlii") { Authority::Case } else { Authority::Unknown }, "citation_grammar")
}

pub(super) fn warm() {
    index::warm();
    for form in FORMS.iter().filter(|f| f.id != "cite.url") { form.grammar(); }
}
