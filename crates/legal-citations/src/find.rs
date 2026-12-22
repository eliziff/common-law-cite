//! Discover citation cores, styled extents, back-references, bare name references,
//! bare section symbols, and introductory signals.

use crate::has_reason;
use crate::metadata::{self, TailRules};
use crate::model::{ Authority, Citation, Form, NoteDirection, NoteReference, Pinpoint, PinpointKind };
use crate::prefilter::Screened;
use crate::text::{count_digits, javascript_whitespace};
use crate::Options;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar, StartGrammar};
use regex::Regex;
use std::ops::Range;

mod anchors;
pub(crate) use anchors::find_us_law_matches;
mod references;
mod forms;
mod style;

pub(crate) use references::{ bare_locator_reference, is_non_statute_acronym, note_at_ibids, short_form_references };
use references::case_name_references;
use anchors::{citation_anchors, Anchor};
pub(crate) use anchors::citation_hits;
use forms::{contact_line, link_end_with_closer, link_lead_start, online_extent};
pub(crate) use forms::{linear_form, form_for_reason};
use style::{
    antecedent_name, authored_work_above, case_style_start_above, eu_judgment_style_start,
    matched_style_above, online_style_bounds, scope_floor, signal, statute_style_start_above,
    style_span_start, treaty_style_start, trim_style_end, work_style_start,
    work_style_start_above, CaseFloors,
};
pub(crate) use style::{case_style_start, span, statute_style_start, styled_floor, top_level};

pub(crate) type Hit = Range<usize>;

use crate::prefilter::linear;

crate::prefilter::grammars! {
    pub(super) built PARTICLE: CompiledEcmascriptGrammar = linear("party.particle");
    built COMPANY_FORM: CompiledEcmascriptGrammar = linear("party.company-form");
    pub(super) built INSTRUMENT_WORD: CompiledEcmascriptGrammar = linear("title.instrument-word");
    pub(super) screened REPORTER_MONTH: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.reporter.month");
    // These styles use native Unicode regex semantics.
    screened CASE_NAME: Screened<Regex> = Screened::linear("style.case-name");
    screened SIGNAL_PREFIX: Screened<CompiledEcmascriptGrammar> = Screened::linear("signal.prefix.toa").unscreened();
    screened INTRODUCTORY_SIGNAL: Screened<CompiledEcmascriptGrammar> = Screened::linear("signal.introductory");
    screened INTRODUCTORY_PREFIX: Screened<CompiledEcmascriptGrammar> = Screened::linear("signal.introductory.prefix");
    screened INLINE_REFERENCE: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.inline.toa");
    screened INLINE_NOTE: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.supra-note.linking");
    screened NOTE_CROSS_REFERENCE: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.note-cross");
    screened ANTECEDENT_NAME: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.antecedent-name");
    pub(super) screened JOURNAL_PATTERN: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.journal.toa");
    pub(crate) built REPORTER_PARTS: CompiledEcmascriptGrammar = linear("cite.reporter.parts");
    pub(crate) built JOURNAL_CUE: CompiledEcmascriptGrammar = linear("cite.journal.title-cue");
    screened LAW_CONTINUATION: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.us.law.continuation");
    pub(super) screened LAW_SUBDIVISION: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.us.law.subdivision");
    // Needs lookahead so pinpoint stays outside core (backtracking dialect).
    pub(crate) built JOURNAL_ARTICLE: &'static CompiledGrammar = forms::backtracking_form("cite.journal.article");
    pub(crate) screened ONLINE_SOURCE: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.url");
    pub(super) built CHARTER: &'static CompiledEcmascriptGrammar = forms::linear_form("cite.ca.charter");
    pub(super) screened CASE_FLOOR: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.case-floor");
    screened MATTER_STYLE: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.matter");
    screened ORDER_OF: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.order-lead");
    screened ACCESS_DATE: Screened<CompiledEcmascriptGrammar> = Screened::linear("attach.access-date");
    pub(super) screened SUPRA_AFTER: Screened<Regex> = Screened::linear("ref.supra-follows").unscreened();
    screened GOVERNMENT_AUTHOR: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.government-author");
    screened LEGISLATIVE_TITLE: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.legislative-title");
    pub(crate) screened CASE_VERSUS: Screened<Regex> = Screened::linear("party.versus");
    screened CASE_LEAD_IN: Screened<Regex> = Screened::linear("style.case-lead-in").unscreened();
    screened CASE_RE_STYLE: Screened<StartGrammar> = Screened::start("style.case-single-party");
    screened STATUTE_TITLE: Screened<StartGrammar> = Screened::start("style.statute-title");
    pub(crate) screened STATUTE_PART: Screened<Regex> = Screened::linear("style.statute-part").unscreened();
    screened TRAILING_DATE: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.trailing-date");
    pub(super) screened BLANK_REPORT: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.blank-report");
    pub(super) screened QUOTED_WORK: Screened<StartGrammar> = Screened::start("style.quoted-work");
    pub(super) screened AUTHORED_WORK: Screened<StartGrammar> = Screened::start("style.authored-work");
    pub(super) screened PLAIN_WORK: Screened<StartGrammar> = Screened::start("style.plain-work");
    pub(super) screened CASE_LEFT: Screened<StartGrammar> = Screened::start("style.case-left");
    pub(super) built STYLE_FLOOR: Regex = crate::text::build_grammar_re("style.floor", true);
    screened QUOTED_TITLE: Screened<StartGrammar> = Screened::start("style.quoted-title");
    pub(super) screened COMMENTED_SUBJECT: Screened<CompiledEcmascriptGrammar> = Screened::linear("attach.commented-subject");
    screened REPRINT: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.reprint");
    screened REPRINT_LOCATION: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.reprint.location");
    pub(crate) screened LINK_LEAD: Screened<CompiledEcmascriptGrammar> = Screened::linear("attach.link");
}
pub(crate) fn reporter_parts(core: &str) -> Option<regex::Captures<'_>> { REPORTER_PARTS.captures(core) }

fn is_crown_folded(folded: &str) -> bool {
    let head = folded.split_once(" in right of ").map_or(folded, |(h, _)| h);
    crate::text::in_word_list("crown_folded", head)
}

/// Fold ASCII words into a stack buffer when ASCII and `<= 96` bytes; else `legal_text::folded_words`.
fn with_folded_words(name: &str, f: impl FnOnce(&str) -> bool) -> bool {
    if name.is_ascii() && name.len() <= 96 {
        let (mut buf, mut len, mut in_word) = ([0u8; 96], 0usize, false);
        for &b in name.as_bytes() {
            if b.is_ascii_alphanumeric() {
                if !in_word && len > 0 { buf[len] = b' '; len += 1; }
                buf[len] = b.to_ascii_lowercase();
                len += 1;
                in_word = true;
            } else { in_word = false; }
        }
        // SAFETY: `buf[..len]` contains only ASCII lowercase alphanumerics and spaces.
        return f(unsafe { std::str::from_utf8_unchecked(&buf[..len]) });
    }
    f(&legal_text::folded_words(name).join(" "))
}

fn generic_party_folded(f: &str) -> bool {
    is_crown_folded(f) || crate::text::in_word_list("generic_party", f)
        || crate::text::word_list("generic_party_prefixes").iter().any(|p| f.starts_with(p))
        || f.ends_with(" court") || f.ends_with(" tribunal")
}

/// A party that names no case of its own: Crown, state/people, AG, geography, or institution.
pub(crate) fn generic_party(name: &str) -> bool { with_folded_words(name, generic_party_folded) }

pub(crate) fn generic_party_words(words: &[String]) -> bool {
    match words {
        [] => false,
        [only] => generic_party_folded(only),
        _ => generic_party_folded(&words.join(" ")),
    }
}

/// The Crown as a party writes it (`R`, `Regina`, `Her Majesty the Queen`, `Sa Majesté le Roi`).
pub(crate) fn crown(name: &str) -> bool { with_folded_words(name, is_crown_folded) }

struct BackReference { form: Form, note: Option<u32>, oscola: bool, french: bool }

enum Core { Full(Anchor), Back(Hit, BackReference), Unknown(Hit, String) }

impl Core {
    fn span(&self) -> &Hit {
        match self { Core::Full(a) => &a.span, Core::Back(s, _) | Core::Unknown(s, _) => s }
    }
}

pub(super) fn blank_citation(text: &str, form: Form, authority: Authority, core: Hit, reason: &str, set_full: bool) -> Citation {
    let full_span = if set_full { span(text, core.clone()) } else { crate::model::Span::default() };
    Citation { form, authority, span: span(text, core), full_span, reasons: vec![reason.to_owned()], ..Citation::default() }
}

pub(super) fn apply_tail(citation: &mut Citation, tail: &mut metadata::Tail) {
    if !tail.pinpoints.is_empty() || tail.pin_cite_kind.is_some() { citation.reasons.push("pinpoint_grammar".to_owned()); }
    citation.pinpoints = std::mem::take(&mut tail.pinpoints);
    citation.parentheticals = std::mem::take(&mut tail.parentheticals);
    citation.fields.pin_cite = tail.pin_cite.take();
    citation.fields.pin_cite_kind = tail.pin_cite_kind.take();
    if let Some(date) = tail.paren_date.take() { metadata::fill_date(&mut citation.fields, date); }
}

/// A reference may inspect the same citation boundaries many times.
pub(crate) struct CitationRanges { starts: Vec<usize>, ends: Vec<usize> }

impl CitationRanges {
    pub(crate) fn new(ranges: impl Iterator<Item = Hit>) -> Self {
        let (mut starts, mut ends): (Vec<_>, Vec<_>) = ranges.map(|r| (r.start, r.end)).unzip();
        starts.sort_unstable();
        ends.sort_unstable();
        Self { starts, ends }
    }
    pub(crate) fn overlaps(&self, r: &Hit) -> bool {
        self.starts.partition_point(|s| *s < r.end) > self.ends.partition_point(|e| *e <= r.start)
    }
    pub(crate) fn previous(&self, start: usize) -> Option<usize> {
        self.ends.partition_point(|e| *e <= start).checked_sub(1).map(|i| self.ends[i])
    }
    pub(super) fn previous_end(&self, start: usize) -> usize { self.previous(start).unwrap_or(0) }
    pub(crate) fn next_start(&self, end: usize, text_end: usize) -> usize {
        self.starts.get(self.starts.partition_point(|s| *s < end)).copied().unwrap_or(text_end)
    }
    fn push(&mut self, range: Hit) {
        for (vals, v) in [(&mut self.starts, range.start), (&mut self.ends, range.end)] {
            if vals.last().is_none_or(|&last| last <= v) { vals.push(v); }
            else { let idx = vals.partition_point(|&x| x < v); vals.insert(idx, v); }
        }
    }
}

pub(super) fn merge_ranges(mut ranges: Vec<Hit>) -> Vec<Hit> {
    ranges.sort_unstable_by_key(|r| r.start);
    ranges.dedup_by(|next, cur| {
        if next.start > cur.end { return false; }
        cur.end = cur.end.max(next.end);
        true
    });
    ranges
}

fn open_range(start: usize, end: usize, taken: &CitationRanges) -> Option<Hit> {
    let range = start..end;
    (!taken.overlaps(&range)).then_some(range)
}

/// Whether an `id.` match sits inside an early reporter ditto citation (`84 id. 157`).
pub(super) fn ditto_reporter_id(text: &str, start: usize, end: usize) -> bool {
    let (before, after) = (&text[..start], &text[end..]);
    let (ws_b, ws_a) = (crate::text::trim_hws_end(before), crate::text::trim_hws_start(after));
    if ws_b.len() == before.len() || ws_a.len() == after.len() { return false; }
    let vol_start = ws_b.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let page_len = crate::text::count_digits(ws_a.as_bytes(), 0, usize::MAX);
    (1..=4).contains(&(ws_b.len() - vol_start)) && !ws_b[..vol_start].ends_with(|c: char| c.is_alphanumeric())
        && (1..=6).contains(&page_len) && !ws_a[page_len..].starts_with(|c: char| c.is_alphanumeric())
        && (text[start..end].starts_with('i') || !ws_b[..vol_start].rsplit('\n').next().unwrap_or("").trim().is_empty())
}

/// Reject ALL-CAPS `SUPRA` used as an acronym in mixed-case prose while keeping legal back-references.
fn is_acronym_supra(text: &str, start: usize, end: usize, after: &str) -> bool {
    let (before, after_trim) = (&text[..start], crate::text::trim_hws_start(after));
    if crate::text::grammar_re!("find.supra-pin-after").is_match(after_trim) { return false; }
    let line_start = crate::text::line_start_of(before, before.len());
    if !text[line_start..crate::text::line_end_of(text, end)].bytes().any(|b| b.is_ascii_lowercase()) { return false; }
    let prev_trim = before[line_start..].trim_end();
    if text[start..end].starts_with(['(', '[']) {
        let prev_word = crate::text::prev_ascii_word(prev_trim);
        if (prev_word.len() >= 3 && prev_word.as_bytes()[0].is_ascii_uppercase()
            && prev_word.bytes().skip(1).any(|b| b.is_ascii_lowercase())) || !prev_trim.ends_with([',', ';', '.'])
        { return true; }
    }
    let prev_tok = prev_trim.rsplit(|c: char| c.is_ascii_whitespace()).next().unwrap_or("");
    crate::text::matches_ascii_ci(prev_tok, crate::text::word_list("acronym_supra_preps"))
        || after_trim.starts_with(['&', '/']) || after_trim.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
}

/// `Ibid`, `Id.`, `supra`, `above n`, `(n 4)`, `précité` and `op. cit.` outside full cores.
fn back_reference_cores(text: &str, taken: &CitationRanges) -> Vec<Core> {
    static BACK_REF_PRE: std::sync::LazyLock<aho_corasick::AhoCorasick> = std::sync::LazyLock::new(|| {
        crate::prefilter::dfa_ac(true, [
            "ibid", "idem", "id.", "id ", "id\t", "id\n", "id\r", "id\u{00a0}",
            "above", "supra", "(n", "(fn", "(note", "et al", "pr\u{00e9}cit", "precit", "pr\u{00c9}cit",
            "op.", "op ", "op\t", "op\n", "op\u{00a0}", "loc.", "loc ", "loc\t", "loc\n", "loc\u{00a0}",
        ])});
    let linear_back_ref = crate::text::grammar_re!("find.back-ref");
    let bytes = text.as_bytes();
    let mut windows: Vec<Hit> = Vec::new();
    for m in BACK_REF_PRE.find_iter(text) {
        let (ms, me, pat) = (m.start(), m.end(), m.pattern().as_usize());
        if bytes[ms] != b'(' && ms > 0 && crate::text::is_ascii_word_byte(bytes[ms - 1]) { continue; }
        if (10..=12).contains(&pat) && !bytes[me..(me + 20).min(bytes.len())].iter().any(u8::is_ascii_digit) { continue; }
        if (17..=26).contains(&pat) && !bytes[me..(me + 12).min(bytes.len())].windows(3).any(|w| w.eq_ignore_ascii_case(b"cit")) {
            continue;
        }
        let (s, e) = (crate::text::window_start(text, ms, 24), crate::text::window_end(text, me, 36));
        if let Some(last) = windows.last_mut().filter(|w| s <= w.end) { last.end = last.end.max(e); }
        else { windows.push(s..e); }
    }
    let mut out = Vec::new();
    for win in windows {
        for captures in linear_back_ref.captures_iter(&text[win.clone()]) {
            let whole = captures.get(0).unwrap();
            let raw = whole.as_str();
            let (match_start, mut match_end) = (win.start + whole.start(), win.start + whole.end());
            let after = &text[match_end..];
            if captures.name("ibid").is_some() {
                if raw.starts_with("ID") || ditto_reporter_id(text, match_start, match_end) { continue; }
                let head = raw.trim_end_matches('.');
                if head.eq_ignore_ascii_case("id") && !raw.ends_with('.') {
                    if !crate::text::grammar_re!("find.id-bare-after").is_match(after) { continue; }
                } else if (head.eq_ignore_ascii_case("ibid") || head.eq_ignore_ascii_case("ibidem")) && !raw.ends_with('.') {
                    if crate::text::grammar_re!("find.ibid-corp-after").is_match(after) { continue; }
                } else if head.eq_ignore_ascii_case("idem") {
                    let mut before = text[..match_start].split_whitespace().rev();
                    let prev = before.next().unwrap_or("");
                    if prev.eq_ignore_ascii_case("ad") || prev.eq_ignore_ascii_case("per")
                        || (prev.eq_ignore_ascii_case("in") && before.next().is_some_and(|s| s.eq_ignore_ascii_case("bis")))
                        || after.split_whitespace().next().is_some_and(|s| s.eq_ignore_ascii_case("per"))
                    { continue; }
                } else if raw.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("as above")) {
                    let follow_re = crate::text::grammar_re!("find.as-above-after");
                    let eff_after = match after.strip_prefix('.') {
                        Some(ad) if follow_re.is_match(ad) => { match_end += 1; ad }
                        Some(_) => after,
                        None if follow_re.is_match(after) => after,
                        None => continue,
                    };
                    let before = text[..match_start].trim_end();
                    let boundary_ok = before.is_empty() || before.ends_with(['.', ';', '\n', '(', '['])
                        || before.bytes().last().is_some_and(|b| b.is_ascii_digit());
                    let prose = eff_after.trim_start().strip_prefix(',').is_some_and(|s| {
                        let r = s.trim_start();
                        r.starts_with(char::is_lowercase) && !r.starts_with("at ") && PinpointKind::read_label(r).is_none()});
                    if !raw.starts_with('A') || !boundary_ok || prose { continue; }
                }
            } else if captures.name("supra").is_some() && captures.name("supra_note").is_none() && !raw.ends_with('.') {
                if crate::text::grammar_re!("find.supra-prose-after").is_match(after)
                    || (raw == "SUPRA" && is_acronym_supra(text, match_start, match_end, after))
                { continue; }
            } else if (captures.name("paren_supra").is_some() || captures.name("bracket_supra").is_some())
                && raw.contains("SUPRA") && is_acronym_supra(text, match_start, match_end, after)
            { continue; }
            if captures.name("cited_above").is_some() && !text[..match_start].trim_end().ends_with([',', '(']) { continue; }
            let Some(range) = open_range(match_start, match_end, taken) else { continue };
            let note = ["supra_note", "above_note", "paren_note_above", "note_above", "oscola_note", "etal_note", "precite_note", "opcit_note"]
                .iter().find_map(|n| captures.name(n)).and_then(|v| v.as_str().parse().ok());
            out.push(Core::Back(range, BackReference {
                form: if captures.name("ibid").is_some() { Form::Ibid } else { Form::Supra },
                note,
                oscola: captures.name("oscola").is_some() || captures.name("paren_note_above").is_some(),
                french: captures.name("precite").is_some(),
            }));
        }
    }
    out
}

fn gap_allows_section_pin(gap: &str) -> bool {
    let trimmed = gap.trim_end_matches(javascript_whitespace);
    trimmed.is_empty() || trimmed == "at" || trimmed.strip_suffix("at").is_some_and(|before| {
        let tail = before.trim_end_matches(|c: char| c.is_whitespace() || c == ',').split(',').next_back().unwrap_or("").trim_start();
        (tail.get(..4).is_some_and(|h| h.eq_ignore_ascii_case("per ")) || tail.get(..6).is_some_and(|h| h.eq_ignore_ascii_case("coram ")))
            && tail.len() <= 80 && !tail.contains([';', '\n', '(', '[', ':']) && !tail.bytes().any(|b| b.is_ascii_digit())
    })
}

fn unwrap_enclosed_core(text: &str, kind_reason: &str, core: &mut Hit, previous_end: usize, limit: usize) -> (usize, usize) {
    if core.start <= previous_end { return (core.start, core.end); }
    let trim_chars: &[char] = if kind_reason == "cap_statute_grammar" { &[' ', '\t', '\r', '\n'] } else { &[' ', '\t'] };
    let left = text[previous_end..core.start].trim_end_matches(trim_chars);
    let raw_right = text.get(core.end..limit).unwrap_or("");
    let right = raw_right.trim_start_matches(trim_chars);
    if !matches!(left.as_bytes().last().zip(right.as_bytes().first()), Some((b'(', b')') | (b'[', b']') | (b'{', b'}'))) {
        return (core.start, core.end);
    }
    let (core_text, open, close) = (&text[core.clone()], previous_end + left.len() - 1, core.end + (raw_right.len() - right.len()) + 1);
    let bracket_year = core_text.as_bytes().get(..5).is_some_and(|b|
        matches!(&b[..2], b"18" | b"19" | b"20") && b[2..4].iter().all(u8::is_ascii_digit) && b[4] == b' ');
    let air_core = core_text.starts_with("AIR ") || core_text.starts_with("A.I.R.");
    match left.as_bytes().last() {
        Some(b'{') => { *core = open..close; (open, close) }
        Some(b'[') if air_core || bracket_year => { *core = open..close; (open, close) }
        Some(b'[') if core_text.starts_with('(') => (open, core.end),
        Some(b'(') if matches!(kind_reason, "cap_statute_grammar" | "ph_statute_grammar") => (open, close),
        Some(b'(') if !core_text.starts_with('(') && (matches!(kind_reason, "ca_statute_grammar" | "law_commission_grammar")
            || air_core || (kind_reason == "foreign_statute_grammar"
                && ["SI ", "S.I. ", "SSI ", "WSI ", "SR "].iter().any(|p| core_text.starts_with(p)))) => {
            let mut end = close;
            if kind_reason == "law_commission_grammar" {
                let tail = text.get(close..limit).unwrap_or("");
                if let Some((_, yr_ws)) = tail.trim_start_matches([' ', '\t']).strip_prefix('(')
                    .and_then(|s| (s.len() + 1 < tail.len()).then(|| s.split_once(' ')).flatten())
                    .filter(|&(mon, _)| metadata::is_english_month(mon, false))
                {
                    let yr = yr_ws.trim_start_matches([' ', '\t']);
                    if yr.len() >= 5 && yr.as_bytes()[4] == b')' && crate::text::is_year_bytes(&yr.as_bytes()[..4]) {
                        end = close + (tail.len() - yr.len()) + 5;
                    }
                }
            }
            *core = open..end;
            (open, end)
        }
        _ => (core.start, core.end),
    }
}

fn for_each_section_symbol(text: &str, mut f: impl FnMut(Hit, Hit)) {
    static RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(||
        Regex::new(r"§§?\s*(\d+[A-Za-z]?(?:[.:\-]\d+[A-Za-z]?)*(?:\([A-Za-z0-9]{1,4}\))*)").expect("section symbol"));
    for c in RE.captures_iter(text) {
        let (whole, sec) = (c.get(0).unwrap(), c.get(1).unwrap());
        f(whole.range(), sec.range());
    }
}

/// Bare `§ 1983` neither inside a citation nor a pinpoint of the preceding reference.
fn unknown_cores(text: &str, cores: &[Core]) -> Vec<Core> {
    if memchr::memchr(0xA7, text.as_bytes()).is_none() { return Vec::new(); }
    let taken = CitationRanges::new(cores.iter().flat_map(|c| {
        std::iter::once(c.span().clone()).chain(match c { Core::Full(a) => a.source_span.clone(), _ => None })
    }));
    let mut out = Vec::new();
    for_each_section_symbol(text, |whole, section| {
        let Some(range) = open_range(whole.start, whole.end, &taken) else { return };
        if taken.previous(range.start).is_some_and(|end| {
            gap_allows_section_pin(text[end..range.start].trim_start_matches(|c: char| javascript_whitespace(c) || c == ','))
        }) { return; }
        if metadata::pinpoint_group(text, range.start, text.len(), false).is_some_and(|(_, ph)| {
            metadata::instrument_after(text[ph.end..].trim_start()).is_some_and(|rest| {
                let t = rest.trim_start();
                crate::text::starts_ascii_ci(t, &["the "]) || t.starts_with(|c: char| c.is_ascii_uppercase())
            })
        }) { return; }
        let line_before = text[taken.previous_end(range.start)..range.start].rsplit('\n').next().unwrap_or("").trim_end_matches([' ', '\t']);
        if line_before.strip_suffix(',').and_then(|s| s.trim_end_matches([' ', '\t']).split_whitespace().last()).is_some_and(|w| {
            matches!(w, "Act" | "Code" | "Law" | "Laws" | "Statute" | "Convention" | "Rules" | "Manual")
        }) { return; }
        let art_before = line_before.strip_suffix(',').map_or(line_before, |s| s.trim_end_matches([' ', '\t']));
        if art_before.rfind("Article").or_else(|| art_before.rfind("Art.")).is_some_and(|at| {
            matches!(PinpointKind::read_label(&art_before[at..]), Some((PinpointKind::Article, _)))
                && metadata::pinpoint_group(art_before, at, art_before.len(), false).is_some_and(|(_, ph)| ph.end == art_before.len())
        }) { return; }
        out.push(Core::Unknown(range, text[section].to_owned()));
    });
    out
}

fn full_citation(text: &str, anchor: Anchor, previous_end: usize, limit: usize, options: Option<&Options>) -> Citation {
    let mut core = anchor.span.clone();
    let source_core = anchor.source_span.as_ref().unwrap_or(&anchor.span);
    let (kind, kind_reason) = anchor.family.unwrap_or((Authority::Unknown, "citation_grammar"));
    if kind.is_legislation() { core.start = core.end - crate::text::without_article(&text[core.clone()]).len(); }
    let (title_end, cap_end) = unwrap_enclosed_core(text, kind_reason, &mut core, previous_end, limit);
    let enclosed_chapter = cap_end > core.end;
    let provision = match kind_reason {
        "court_rules_grammar" | "nz_rule_grammar" => metadata::instrument_provision(text, core.clone(), limit, PinpointKind::Rule),
        "hk_instrument_grammar" => metadata::instrument_provision(text, core.clone(), limit, PinpointKind::Article),
        _ => None,
    };
    if let Some((_, phrase, _)) = &provision { core.end = core.end.max(phrase.end); }
    let kind = if anchor.reading.as_ref().is_some_and(|r| r.family().0 == Authority::Treaty) { Authority::Treaty } else { kind };
    let registry = crate::registry::registry();
    let journal_named_cell = std::cell::OnceCell::new();
    let is_journal_named = |cell: &std::cell::OnceCell<bool>, reporter: Option<&str>| {
        *cell.get_or_init(|| reporter.is_some_and(|s| {
            registry.any_journal_by_surface(s, super::registry::Journal::verified) && !registry.has_reporter_surface(s)
        }))
    };
    let reported = (kind == Authority::Journal
        && !is_journal_named(&journal_named_cell, anchor.reading.as_ref().and_then(|r| r.fields.reporter.as_deref())) && {
        let pre = &text[previous_end.max(crate::text::window_start(text, core.start, 320))..core.start];
        !pre.trim_end().ends_with(['"', '\u{201d}', '\u{00bb}']) && style::has_versus_cue(pre.as_bytes())
    }).then(|| case_style_start(text, core.start, previous_end)).filter(|&start| {
        let cs_start = previous_end.max(crate::text::window_start(text, start, 48));
        start < core.start && CASE_VERSUS.is_match_screened(&text[start..core.start])
            && !text[start..core.start].contains(['\u{201c}', '\u{201d}', '"', '\u{ab}', '\u{bb}'])
            && COMMENTED_SUBJECT.find_screened(&text[cs_start..start]).is_none()});
    let kind = if reported.is_some() { Authority::Case } else { kind };
    let has_section = anchor.reading.as_deref().is_some_and(crate::classify::Reading::has_section);
    let section_suffix = (has_section && source_core.end < limit).then(|| {
        let after = &text[source_core.end..crate::text::window_end(text, source_core.end, 64).min(limit)];
        LAW_SUBDIVISION.captures_screened(after).and_then(|c| c.name("section_suffix"))
            .map(|s| source_core.end..source_core.end + s.end())
            .or_else(|| (kind_reason == "statute_grammar").then(|| metadata::spaced_subdivisions(after))
                .filter(|&l| l > 0).map(|l| source_core.end..source_core.end + l))
    }).flatten();
    if let Some(suffix) = &section_suffix { core.end = core.end.max(suffix.end); }
    let sub_start = section_suffix.as_ref().map_or(source_core.end, |s| s.end);
    let mut subdivision = (has_section && sub_start < limit).then(|| {
        let after = &text[sub_start..crate::text::window_end(text, sub_start, 64).min(limit)];
        let len = metadata::spaced_subdivisions(after);
        (len > 0).then(|| sub_start + after.len() - after.trim_start().len()..sub_start + len)
    }).flatten();
    let core_text = &text[core.clone()];
    let charter = (kind_reason == "charter_grammar").then(|| CHARTER.captures_iter(&text[previous_end..core.end])
        .filter(|c| c.name("source").is_some_and(|s| previous_end + s.end() == core.end))
        .last().and_then(|c| c.name("title").map(|t| (previous_end + t.start(), previous_end + t.end(),
            c.name("pin").map(|p| previous_end + p.start()..previous_end + p.end()))))).flatten();
    let dated_style = (kind_reason == "court_file_grammar").then(|| {
        let window = &text[previous_end..core.start];
        let at = previous_end + window.match_indices(" (").map(|(at, _)| at)
            .filter(|at| window[at + 2..].starts_with(|c: char| c.is_ascii_digit()))
            .chain(ORDER_OF.find_all(&text[previous_end..core.end]).map(|f| f.start()).filter(|at| previous_end + at < core.start)).max()?;
        let floor = crate::text::rfind_blank_line_end(&text[previous_end..at]).map_or(previous_end, |e| previous_end + e);
        Some((case_style_start(text, at, floor), at)).filter(|(s, _)| *s < at)
    }).flatten();
    let (mut online_lead, mut online_inner) = (core.start, None);
    let styled_start = match kind {
        _ if charter.is_some() => charter.as_ref().unwrap().0,
        Authority::Case if kind_reason == "court_file_grammar" => dated_style.map(|(s, _)| s)
            .or_else(|| Some(case_style_start(text, core.start, previous_end)).filter(|s| *s < core.start)).or_else(|| {
                let floor = styled_floor(text, previous_end, core.start);
                let blank = text[floor..core.start].len() - text[floor..core.start].trim_start_matches(javascript_whitespace).len();
                style_span_start(text, floor + blank, core.start).filter(|s| MATTER_STYLE.is_match_screened(&text[*s..core.start]))
            }).unwrap_or(core.start),
        Authority::Case => {
            let start = match anchor.claimed_style {
                Some((cf, cs)) if title_end == anchor.span.start
                    && (cf == previous_end || (cf <= previous_end && previous_end <= cs && cs <= core.start)) => cs,
                _ => case_style_start(text, title_end, previous_end),
            };
            if start >= title_end && matches!(kind_reason, "foreign_court_grammar" | "eu_case_grammar") {
                eu_judgment_style_start(text, title_end, previous_end)
            } else { start }
        }
        _ if matches!(kind_reason, "title_year_statute_grammar" | "titled_statute_grammar" | "titled_treaty_grammar"
            | "dictionary_grammar" | "encyclopedia_grammar") => core.start,
        Authority::Statute if anchor.claimed_style.is_some_and(|(s, _)| s >= previous_end) => anchor.claimed_style.unwrap().0,
        Authority::Statute => {
            let floor = if core_text.split_whitespace().skip(1)
                .any(|w| crate::text::in_word_list("leg_title_nouns", w.trim_end_matches([',', '.', ';', ':'])))
            { previous_end.max(text[..title_end].rfind('\n').map_or(0, |nl| nl + 1)) } else { previous_end };
            statute_style_start(text, title_end, floor)
        }
        Authority::Treaty => treaty_style_start(text, core.start, previous_end),
        Authority::Journal | Authority::Book | Authority::ParliamentaryPaper | Authority::GovernmentDocument =>
            work_style_start(text, core.start, previous_end),
        _ if matches!(kind_reason, "webpage" | "correspondence_grammar" | "archival_grammar") =>
            work_style_start(text, core.start, previous_end),
        _ if kind_reason == "online_grammar" => {
            let (start, lead, inner) = online_style_bounds(text, core.start, link_lead_start(text, core.start, previous_end), previous_end);
            (online_lead, online_inner) = (lead, inner);
            start
        }
        _ => core.start,
    };
    let mut styled_start = styled_start.min(core.start);
    while styled_start < core.start && !text.is_char_boundary(styled_start) { styled_start += 1; }
    let styled_start = if styled_start < core.start && charter.is_none() && (text[styled_start..core.start].matches("\n\n").count() > 2
        || text[styled_start..core.start].chars().count() > 250 || contact_line(&text[styled_start..core.start])
        || core_text.starts_with("Bill ") && core_text.contains(',')) { core.start } else { styled_start };
    let short_pin = anchor.reading.as_ref().and_then(|r| r.short_at).map(|at| source_core.start + at);
    let short_form = short_pin.is_some();
    let bare_page = matches!(kind, Authority::Case | Authority::Journal)
        && anchor.reading.as_ref().is_some_and(|r| r.fields.reporter.is_some());
    let mut tail_start = short_pin.unwrap_or_else(|| subdivision.as_ref().map_or(cap_end, |r| r.end));
    if has_section && tail_start < limit {
        let cap = crate::text::window_end(text, tail_start, 64).min(limit);
        if let Some(cont) = LAW_CONTINUATION.find_screened(&text[tail_start..cap]) {
            let end = tail_start + cont.end();
            if let Some(at) = text[tail_start..end].find('(') { subdivision.get_or_insert(tail_start + at..end).end = end; }
            tail_start = end;
        }
    }
    let mut tail = if options.is_none() {
        metadata::native_tail(text, if has_section || enclosed_chapter { tail_start } else { core.end }, limit)
    } else {
        metadata::tail(text, tail_start, limit, TailRules {
            core_end: Some(core.end), bare_page, oscola: false, leg_parens: kind.is_legislation(),
            inner: (kind_reason == "online_grammar").then(|| {
                online_inner.or_else(|| text[styled_start..core.start].rfind(" at ").map(|at| (styled_start + at + 1, core.start)))
            }).flatten(),
        })
    };
    if tail.pinpoints.is_empty() && tail.end == tail_start && options.is_some() && core.start > previous_end
        && text[previous_end..core.start].trim_end_matches([' ', '\t']).ends_with('(')
        && text.get(tail_start..limit).is_some_and(|s| s.starts_with(')'))
    {
        let after = metadata::tail(text, tail_start + 1, limit, TailRules { leg_parens: kind.is_legislation(), ..TailRules::default() });
        if !after.pinpoints.is_empty() { tail = after; }
    }
    if tail.pinpoints.is_empty() && matches!(kind_reason, "foreign_court_grammar" | "eu_case_grammar") {
        let base = tail.end.max(cap_end);
        if let Some(m) = crate::text::grammar_re!("find.eu-points")
            .captures(text.get(base..limit).unwrap_or("")).and_then(|c| c.name("pin"))
        {
            let pin = span(text, base + m.start()..base + m.end());
            let first = m.as_str().split_whitespace().nth(1).unwrap_or("").to_owned();
            (tail.end, tail.pin_cite_kind) = (pin.end, Some(PinpointKind::Paragraph));
            tail.pinpoints.push(Pinpoint { kind: PinpointKind::Paragraph, first, span: pin.clone(), last: None });
            tail.pin_cite = Some(pin);
        }
    }
    if let Some(pin) = charter.as_ref().and_then(|(_, _, p)| p.clone()) {
        let written = text[pin.clone()].trim_start_matches(|c: char| c == ',' || javascript_whitespace(c));
        let first = written.trim_start_matches(|c: char| !c.is_ascii_digit())
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '.')).next().unwrap_or("");
        let pkind = if written.starts_with("art") { PinpointKind::Article } else { PinpointKind::Section };
        tail.pinpoints.insert(0, Pinpoint { kind: pkind, first: first.to_owned(), span: span(text, pin.end - written.len()..pin.end), last: None });
    }
    let mut prepend_pins = |range: Hit, pkind: Option<PinpointKind>, mut pins: Vec<Pinpoint>| {
        (tail.pin_cite, tail.pin_cite_kind) = (Some(span(text, range)), pkind);
        pins.append(&mut tail.pinpoints);
        tail.pinpoints = pins;
    };
    if let Some(range) = subdivision {
        prepend_pins(range.clone(), Some(PinpointKind::Subsection), metadata::subdivision_values(text, range));
    }
    let provision_title = provision.map(|(title, phrase, pins)| {
        prepend_pins(phrase, pins.first().map(|p| p.kind), pins);
        title});
    let name_end = if let Some((_, te, _)) = &charter { *te }
        else if let Some(end) = dated_style.filter(|(s, _)| *s == styled_start).map(|(_, e)| e) { end }
        else if let Some((_, end)) = anchor.claimed_style.filter(|&(s, _)| kind == Authority::Statute && s == styled_start) { end }
        else if kind_reason == "online_grammar" {
            let lead = link_lead_start(text, core.start, styled_start).min(online_lead).max(styled_start);
            text[styled_start..lead].rfind(" at ").filter(|at| text[styled_start + at + 4..].starts_with(|c: char| c.is_ascii_digit()))
                .map_or(lead, |at| styled_start + at)
        } else { title_end };
    let style_end = trim_style_end(text, styled_start, name_end);
    let blank = (kind == Authority::Case && styled_start < style_end && {
        let trimmed = text[styled_start..style_end].trim_end_matches(|c: char| matches!(c, ',' | '[') || javascript_whitespace(c));
        trimmed.ends_with(['_', '-', '\u{2013}', '\u{2014}'])
    }).then(|| BLANK_REPORT.captures_screened(&text[styled_start..style_end])).flatten();
    let blank_year = blank.as_ref().and_then(|c| c.name("year")).map(|y| y.as_str().to_owned());
    let style_end = blank.map_or(style_end, |c| trim_style_end(text, styled_start, styled_start + c.get(0).unwrap().start()));
    let observed_name = trim_style_punct(&text[styled_start..style_end]);
    let treaty_date_pos = (kind == Authority::Treaty).then(|| TRAILING_DATE.find_screened(observed_name).map(|d| d.start())).flatten();
    let observed_name = treaty_date_pos.map_or(observed_name, |at| observed_name[..at].trim());
    let short_name = if observed_name.is_empty() { tail.short.clone() } else { Some(observed_name.to_owned()) };
    let authority = if kind_reason == "online_grammar" { Authority::Webpage } else { kind };
    if (kind_reason == "title_year_statute_grammar" || (kind_reason == "foreign_statute_grammar" && anchor.claimed_style.is_some()))
        && tail.short.as_deref().is_some_and(|l| !names_instrument(&text[styled_start..core.end], l))
    { (tail.short, tail.short_span) = (None, None); }
    let mut citation = blank_citation(text, if short_form { Form::Short } else { Form::Full }, authority, core.clone(), kind_reason, false);
    if styled_start < style_end {
        citation.reasons.push("same_text_style".to_owned());
        let style_end = if kind == Authority::Treaty {
            treaty_date_pos.map_or_else( || TRAILING_DATE.find_screened(&text[styled_start..core.start])
                    .map_or(style_end, |d| trim_style_end(text, styled_start, styled_start + d.start())),
                |at| trim_style_end(text, styled_start, styled_start + at),
            )
        } else { style_end };
        citation.style = Some(span(text, styled_start..style_end));
    }
    if let Some(title) = provision_title { citation.style = Some(span(text, title)); }
    if authority != Authority::Case && tail.short.is_none() {
        for part in &mut tail.parentheticals {
            if (part.kind == crate::ParentheticalKind::Explanatory
                || (authority.is_legislation() && part.kind == crate::ParentheticalKind::Court))
                && (title_initials_match(&text[styled_start..part.span.start], &part.content)
                    || (authority.is_legislation() && numbered_initials_match(core_text, &part.content)))
            {
                part.kind = crate::ParentheticalKind::Explanatory;
                (tail.short, tail.short_span) = (Some(part.content.clone()), Some(part.span.clone()));
                break;
            }
        }
    }
    apply_tail(&mut citation, &mut tail);
    for (cond, tag) in [
        (tail.short.is_some(), "short_form_suffix"),
        (authority == Authority::Unknown && kind_reason == "citation_grammar", "kind_unclassified"),
        (kind_reason == "online_grammar", "webpage"),
        (short_form, "short_form"),
    ] { if cond { citation.reasons.push(tag.to_owned()); } }
    citation.short_name = short_name;
    let mut full_start = styled_start;
    if short_form && styled_start == core.start {
        if let Some(name) = antecedent_name(text, core.start, previous_end) {
            citation.short_name = Some(text[name.clone()].to_owned());
            citation.style = Some(span(text, name.clone()));
            full_start = name.start;
        }
    }
    if kind_reason == "online_grammar" {
        let closer_end = link_end_with_closer(text, &core);
        tail.end = tail.end.max(online_extent(text, &core, limit));
        if styled_start == core.start && online_lead == core.start && tail.end <= closer_end {
            citation.reasons.push("online_bare".to_owned());
        }
        if styled_start == core.start && closer_end > core.end { full_start -= 1; }
    }
    citation.full_span = span(text, full_start..tail.end);
    citation.explicit_short_name = tail.short;
    citation.fields.explicit_short_span = tail.short_span;
    citation.fields.year = citation.fields.year.take().or(blank_year);
    if let Some((options, reading)) = options.zip(anchor.reading) {
        crate::classify::apply(&mut citation, *reading, options);
        let style = citation.style.as_ref().map_or("", |s| s.text.as_str());
        if !style.is_empty() {
            citation.authority = match citation.authority {
                Authority::Book | Authority::Journal if GOVERNMENT_AUTHOR.is_match_screened(style) => Authority::GovernmentDocument,
                Authority::Journal if reported.is_some()
                    || (!is_journal_named(&journal_named_cell, citation.fields.reporter.as_deref()) && CASE_VERSUS.is_match_screened(style)
                        && !style.contains(['\u{201c}', '\u{201d}', '"', '\u{ab}', '\u{bb}'])) => Authority::Case,
                Authority::Webpage if LEGISLATIVE_TITLE.is_match_screened(style) =>
                    if ["Treaty", "Agreement", "Convention", "Accord", "Covenant", "Protocol"].iter().any(|w| style.contains(w)) {
                        Authority::Treaty
                    } else { Authority::Statute },
                a => a,
            };
        } else if citation.authority == Authority::Journal && reported.is_some() { citation.authority = Authority::Case; }
        if let (Some(suffix), Some(section)) = (section_suffix, &mut citation.fields.section) {
            section.push_str(&text[suffix]);
        }
    }
    if options.is_none() { return citation; }
    let pre_of_leg = citation.form == Form::Full && citation.authority.is_legislation();
    let pre_of_case = citation.pinpoints.is_empty() && citation.form == Form::Full && citation.authority == Authority::Case;
    if pre_of_leg || pre_of_case { attach_pre_of_locator(text, previous_end, &mut citation, pre_of_leg); }
    citation.parties = citation.style.as_ref().filter(|_| citation.authority == Authority::Case).and_then(|s| metadata::parties(&s.text));
    if kind_reason == "charter_grammar" && citation.style.is_none() {
        citation.fields.instrument_title = Some(charter_title(core_text.starts_with("partie")).to_owned());
    }
    if citation.authority == Authority::Case && citation.explicit_short_name.is_none() {
        citation.explicit_short_name = citation.style.as_ref().and_then(|s| style_parenthetical_short_name(&s.text));
    }
    if citation.explicit_short_name.is_none() {
        if let Some((short, sp)) = parenthetical_short_name(&citation) {
            citation.explicit_short_name = Some(short);
            citation.fields.explicit_short_span = Some(sp);
        }
    }
    citation
}

pub(super) fn title_matches_leg_short(authority: Authority, title: &str, content: &str) -> Option<String> {
    if title_initials_match(title, content) { return Some(content.to_owned()); }
    if !authority.is_legislation() { return None; }
    let clean = crate::text::without_article(content.trim().trim_matches(|c: char| "\"'“”‘’«»".contains(c))).trim();
    crate::text::word_list("leg_short_nouns").iter().copied()
        .find(|&n| clean.eq_ignore_ascii_case(n))
        .is_some_and(|noun| legal_text::folded_words(title).iter().any(|w| w == noun)).then(|| content.trim().to_owned())
}

fn parenthetical_short_name(citation: &Citation) -> Option<(String, crate::Span)> {
    let title = citation.style.as_ref().map(|s| s.text.as_str())
        .or(citation.fields.instrument_title.as_deref())
        .or_else(|| citation.authority.is_legislation().then_some(citation.span.text.as_str()))?;
    parenthetical_short_name_for_title(citation, title)
}

fn parenthetical_short_name_for_title(citation: &Citation, title: &str) -> Option<(String, crate::Span)> {
    if citation.form != Form::Full || citation.explicit_short_name.is_some()
        || !matches!(citation.authority, Authority::Case | Authority::Statute | Authority::Regulation | Authority::Treaty | Authority::Constitution)
        || !citation.parentheticals.iter().any(|p| p.kind == crate::ParentheticalKind::Explanatory)
    { return None; }
    let title_words_cell: std::cell::OnceCell<Vec<String>> = std::cell::OnceCell::new();
    let title_words = || title_words_cell.get_or_init(|| legal_text::folded_words(title));
    citation.parentheticals.iter().rev().find_map(|part| {
        let raw = (part.kind == crate::ParentheticalKind::Explanatory).then(|| part.content.trim())?;
        if let Some(leg_short) = title_matches_leg_short(citation.authority, title, raw) {
            return Some((leg_short, part.span.clone()));
        }
        let words: Vec<&str> = raw.split_whitespace().collect();
        let french_art = matches!(words.first().copied(), Some("la" | "le" | "les"))
            || words.first().is_some_and(|w| w.starts_with("l'") || w.starts_with("l\u{2019}"));
        let ok = !raw.is_empty() && raw.len() <= 50 && !raw.contains([';', ':', '?', '!', '\n'])
            && (1..=5).contains(&words.len())
            && (french_art || !words[0].chars().next().is_some_and(char::is_lowercase) || words[0] == "the")
            && !words.iter().enumerate().any(|(i, w)| w.bytes().any(|b| b.is_ascii_digit())
                && !(i + 1 == words.len() && crate::text::is_year_bytes(w.as_bytes()))) && !metadata::is_explanation(raw);
        let is_stop = |fw: &str| generic_party(fw) || crate::text::in_word_list("short_stop_words", fw);
        let distinctive = ok && (words.iter().any(|rw| rw.chars().next().is_some_and(char::is_uppercase)
            && legal_text::folded_words(rw).into_iter().any(|fw| fw.len() >= 3 && !is_stop(&fw) && title_words().contains(&fw)))
            || (french_art && legal_text::folded_words(raw).iter().any(|fw| fw.len() >= 4 && !is_stop(fw) && title_words().contains(fw))));
        distinctive.then(|| (raw.to_owned(), part.span.clone()))
    })
}

pub(super) fn names_instrument(title: &str, label: &str) -> bool {
    let label = crate::text::without_article(label.trim());
    let mut words = label.split_whitespace();
    let (first, last) = (words.next().unwrap_or_default(), words.last());
    if let Some(kw) = last.filter(|w| crate::text::in_word_list("instrument_last_words", w)) {
        if !title.split(|c: char| !c.is_alphanumeric()).any(|p| p == kw) { return false; }
    }
    if first.bytes().any(|c| c.is_ascii_uppercase()) && first.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
        let caps: Vec<u8> = first.bytes().filter(u8::is_ascii_uppercase).collect();
        let tw: Vec<&str> = title.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        if tw.iter().any(|w| w.get(..first.len()).is_some_and(|h| h.eq_ignore_ascii_case(first))) { return true; }
        let initials: Vec<u8> = tw.iter().filter_map(|w| w.as_bytes().first().map(u8::to_ascii_uppercase)).collect();
        return caps.iter().filter(|c| initials.contains(c)).count() * 2 >= caps.len();
    }
    label.split_whitespace().filter(|w| w.starts_with(char::is_uppercase))
        .any(|w| title.split(|c: char| !c.is_alphanumeric()).any(|p| p == w))
}

fn numbered_initials_match(title: &str, raw: &str) -> bool {
    let Some((initials, number)) = raw.split_once(' ') else { return false };
    number.starts_with(|c: char| c.is_ascii_digit())
        && title.trim_end().strip_suffix(number).is_some_and(|h| h.ends_with(char::is_whitespace) && title_initials_match(h, initials))
}

pub(super) fn title_initials_match(title: &str, raw: &str) -> bool {
    let stripped = crate::text::without_article(raw.trim()).trim();
    let head = [" Act", " Code", " Law", " Rules", " Order", " Regulation", " Statute", " Ordinance"]
        .iter().find_map(|s| stripped.strip_suffix(s)).unwrap_or(stripped).trim();
    if !(2..=10).contains(&head.len()) || !head.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
        || head.bytes().filter(u8::is_ascii_uppercase).count() < 2
        || crate::text::in_word_list("title_initials_skip", head) || head.bytes().all(|b| matches!(b, b'I' | b'V' | b'X'))
    { return false; }
    let mut initials = title.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.as_bytes().first());
    head.bytes().filter(u8::is_ascii_uppercase).all(|l| initials.any(|i| i.eq_ignore_ascii_case(&l)))
}

fn style_parenthetical_short_name(style: &str) -> Option<String> {
    let inner = metadata::trailing_paren_inner(style.trim_end())?.trim();
    if let Some(defined) = metadata::defined_short_form(inner) { return Some(defined.to_owned()); }
    let rest = inner.strip_prefix("The ")?;
    (rest.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && inner.split_whitespace().count() >= 2 && inner.len() <= 60
        && !matches!(inner, "The King" | "The Queen" | "The Crown")).then(|| inner.to_owned())
}

fn back_citation(text: &str, core: &Hit, back: &BackReference, previous_end: usize, limit: usize) -> Citation {
    let core_text = &text[core.clone()];
    let inline_reference = (crate::text::contains_ascii_ci(core_text, b"ibid") || crate::text::contains_ascii_ci(core_text, b"supra"))
        .then(|| INLINE_REFERENCE.find_screened(core_text))
        .flatten().map(|m| crate::InlineReference {
            span: span(text, core.start + m.start()..core.start + m.end()),
            note: INLINE_NOTE.captures_screened(m.as_str()).and_then(|c| c.name("note")?.as_str().parse().ok()),});
    let mut tail = if core.end >= limit || text.as_bytes().get(core.end) == Some(&b';') {
        metadata::Tail { end: core.end, ..metadata::Tail::default() }
    } else {
        metadata::tail(text, core.end, limit, TailRules {
            core_end: inline_reference.as_ref().map(|r| r.span.end),
            oscola: back.oscola || back.form == Form::Ibid,
            bare_page: true,
            ..TailRules::default()
        })
    };
    let mut citation = blank_citation(text, back.form, Authority::Unknown, core.clone(), "reference_grammar", false);
    (citation.fields.note, citation.fields.inline_reference) = (back.note, inline_reference);
    if back.french { citation.language = Some("fr".to_owned()); }
    let opened = back.form == Form::Supra && text[..core.start].ends_with(['(', '[']);
    let name = (back.form == Form::Supra).then(|| antecedent_name(text, core.start - usize::from(opened), previous_end)).flatten();
    let start = name.as_ref().map_or(core.start - usize::from(opened), |n| n.start);
    if let Some(name) = name {
        citation.reasons.push("same_text_style".to_owned());
        citation.short_name = Some(text[name.clone()].to_owned());
        citation.style = Some(span(text, name));
    }
    apply_tail(&mut citation, &mut tail);
    citation.full_span = span(text, start..tail.end);
    if citation.form == Form::Supra && citation.style.is_some() && citation.pinpoints.is_empty() {
        attach_pre_of_locator(text, previous_end, &mut citation, false);
    }
    citation
}

fn attach_pre_of_locator(text: &str, previous_end: usize, citation: &mut Citation, legislation: bool) {
    let Some((pin, mut pins)) = metadata::pre_locator(text, previous_end, citation.full_span.start, legislation && citation.pinpoints.is_empty())
        .filter(|(pin, pins)| legislation
            || (pins.first().is_some_and(|p| matches!(p.kind, PinpointKind::Paragraph | PinpointKind::Page))
                && crate::text::matches_ascii_ci(text[pin.end..citation.full_span.start].trim(), &["of", "of the"])))
    else { return };
    let pin_end = citation.fields.pin_cite.as_ref().map_or(pin.end, |p| p.end.max(pin.end));
    citation.full_span = span(text, pin.start..citation.full_span.end);
    (citation.fields.pin_cite_kind, citation.fields.pin_cite) = (pins.first().map(|p| p.kind), Some(span(text, pin.start..pin_end)));
    pins.append(&mut citation.pinpoints);
    citation.pinpoints = pins;
    push_reason(&mut citation.reasons, "pinpoint_grammar");
}

#[inline]
fn trim_style_punct(s: &str) -> &str { s.trim_matches(|c: char| javascript_whitespace(c) || ",;:.".contains(c)) }

#[inline]
fn push_reason(reasons: &mut Vec<String>, tag: &str) {
    if !reasons.iter().any(|r| r == tag) { reasons.push(tag.to_owned()); }
}

pub(super) fn note_boundaries(text_len: usize, notes: &[crate::NoteRange]) -> Vec<usize> {
    let mut bounds = Vec::with_capacity(2 + 2 * notes.len());
    bounds.push(0);
    bounds.extend(notes.iter().flat_map(|n| [n.start, n.end]));
    bounds.push(text_len);
    bounds.sort_unstable();
    bounds.dedup();
    bounds
}

/// Every core in document order: full anchors, back references, then bare section symbols.
fn cores(text: &str, options: &Options, scopes: &[usize], enrich: bool) -> Vec<Core> {
    let Some(notes) = options.notes.as_deref().filter(|n| !n.is_empty()) else {
        return cores_in(text, options, scopes, enrich);
    };
    let boundaries = note_boundaries(text.len(), notes);
    let ranges: Vec<_> = boundaries.windows(2).map(|r| (r[0], r[1])).collect();
    let (text, options): (std::sync::Arc<str>, Options) = (text.into(), options.clone());
    crate::read_each(ranges, move |(start, end)| {
        let shift = |r: &mut Hit| *r = r.start + start..r.end + start;
        cores_in(&text[start..end], &options, &[], enrich).into_iter().map(move |mut core| {
            match &mut core {
                Core::Full(a) => { shift(&mut a.span); if let Some(s) = &mut a.source_span { shift(s); } }
                Core::Back(s, _) | Core::Unknown(s, _) => shift(s),
            }
            core
        }).collect::<Vec<_>>()
    }).into_iter().flatten().collect()
}

fn cores_in(text: &str, options: &Options, scopes: &[usize], enrich: bool) -> Vec<Core> {
    let mut cores: Vec<_> = citation_anchors(text, options, scopes, enrich).into_iter().map(Core::Full).collect();
    if !enrich || (options.forms.as_deref() == Some(&[Form::Full]) && !options.resolve) { return cores; }
    let taken = CitationRanges::new(cores.iter().map(|c| c.span().clone()));
    cores.extend(back_reference_cores(text, &taken));
    cores.sort_by_key(|c| c.span().start);
    let unknown = unknown_cores(text, &cores);
    cores.extend(unknown);
    cores.sort_by_key(|c| c.span().start);
    cores
}

/// Every citation in document order, numbered by position.
pub fn find(text: &str, options: &Options) -> Vec<Citation> { discover(text, options, true).0 }

/// Native citation occurrences, without source-only discoveries or identity/name-reference metadata.
pub fn find_occurrences(text: &str, options: &Options) -> Vec<Citation> { discover(text, options, false).0 }

/// Reference occurrences with their inline marker preserved as a separate span.
pub fn find_references(text: &str) -> Vec<Citation> {
    discover(text, &Options::default(), true).0.into_iter().filter(|c| c.fields.inline_reference.is_some()).collect()
}

fn parse_note_line_number(line: &str) -> Option<(u32, bool)> {
    let t = line.trim_start();
    let d = count_digits(t.as_bytes(), 0, 4);
    if !(1..=3).contains(&d) || t.as_bytes().get(d).is_some_and(u8::is_ascii_digit) { return None; }
    let after = t.as_bytes().get(d).copied();
    let style = after == Some(b'.');
    let bad_post = if style {
        matches!(t.as_bytes().get(d + 1), Some(b'.' | b')' | b']' | b',' | b'0'..=b'9'))
    } else { matches!(after, Some(b')' | b']' | b',')) };
    (!bad_post).then(|| t[..d].parse::<u32>().ok().map(|n| (n, style))).flatten()
}

fn has_note_target_line(text: &str, refs: &[(usize, u32)]) -> bool {
    let bytes = text.as_bytes();
    let mut valid_targets: Vec<(u32, bool)> = Vec::new();
    for &(offset, target) in refs {
        if target == 0 || target > 998 { continue; }
        let line_start = memchr::memrchr2(b'\n', b'\r', &bytes[..offset]).map_or(0, |p| p + 1);
        let line_end = memchr::memchr2(b'\n', b'\r', &bytes[offset..]).map_or(bytes.len(), |p| offset + p);
        if let Some((num, style)) = parse_note_line_number(&text[line_start..line_end]) {
            let pair = (target, style);
            if target < num && !valid_targets.contains(&pair) { valid_targets.push(pair); }
        }
    }
    !valid_targets.is_empty() && text.lines().any(|l| parse_note_line_number(l).is_some_and(|p| valid_targets.contains(&p)))
}

pub(crate) fn discover(text: &str, options: &Options, enrich: bool) -> (Vec<Citation>, Vec<crate::NoteRange>) {
    let mut scopes: Vec<_> = options.notes.iter().flatten().flat_map(|n| [n.start, n.end]).collect();
    scopes.sort_unstable();
    let mut cores = cores(text, options, &scopes, enrich);
    let full_only = options.forms.as_deref() == Some(&[Form::Full]) && !options.resolve;
    if cores.is_empty() {
        let mut refs = if enrich && !full_only {
            case_name_references(text, &[], options.early_references, options.units.as_deref(), options.detection_tier)
        } else { Vec::new() };
        finalize_citations(text, &mut refs);
        return (refs, Vec::new());
    }
    let inferred_notes = if options.notes.is_none() && enrich {
        let refs: Vec<_> = cores.iter().filter_map(|c| match c { Core::Back(s, b) => Some((s.start, b.note?)), _ => None }).collect();
        if has_note_target_line(text, &refs) { legal_structure::citation_note_ranges(text, &refs) } else { Vec::new() }
    } else { Vec::new() };
    scopes.extend(inferred_notes.iter().flat_map(|n| [n.start, n.end]));
    let mut previous: Option<Hit> = None;
    cores.retain(|core| {
        let cur = core.span();
        let def = previous.as_ref().and_then(|prior| {
            let (lead, _) = text.get(prior.end..cur.start)?.split_once('(')?;
            if lead.contains(['.', ';', '\n']) { return None; }
            let range = metadata::citation_parenthetical(text, prior.end + lead.len(), cur.start)?;
            if cur.end >= range.end { return None; }
            let body = &text[range.start + 1..range.end - 1];
            Some(metadata::defined_short_form(body).is_some()
                || (lead.trim().is_empty() && numbered_initials_match(&text[prior.clone()], body)))});
        if def == Some(true) { return false; }
        previous = Some(cur.clone());
        true});
    let (mut citations, mut floors, mut previous_end) = (Vec::with_capacity(cores.len()), Vec::with_capacity(cores.len()), 0);
    {
        let mut cores = cores.into_iter().peekable();
        while let Some(core) = cores.next() {
            let core_span = core.span().clone();
            let scope_end = if !scopes.is_empty() {
                scopes.get(scopes.partition_point(|at| *at <= core_span.start)).copied().unwrap_or(text.len())
            } else { text.len() };
            let limit = cores.peek().map_or(text.len(), |n| n.span().start).min(scope_end);
            let floor = previous_end.min(core_span.start).max(scope_floor(&scopes, core_span.start));
            if let (Core::Full(law), Some(Core::Full(work))) = (&core, cores.peek()) {
                if law.family.is_some_and(|(k, _)| k.is_legislation())
                    && work.family.is_some_and(|(k, _)| matches!(k, Authority::Journal | Authority::Book))
                    && work.span.start <= scope_end && forms::has_closing_quote_before(&text[..work.span.start])
                    && text.get(work_style_start(text, work.span.start, floor)..core_span.start)
                        .is_some_and(|b| b.contains(['“', '‘', '«', '"', '\'']))
                { continue; }
            }
            let mut citation = match core {
                Core::Full(anchor) => full_citation(text, anchor, floor, limit, enrich.then_some(options)),
                Core::Back(sp, back) => {
                    if back.form == Form::Supra && text[sp.end..].starts_with(['-', '\u{2013}', '\u{2014}']) { continue; }
                    let c = back_citation(text, &sp, &back, floor, limit);
                    if c.form == Form::Supra {
                        let prose_style = c.style.as_ref().is_some_and(|s| {
                            let mut w = s.text.split_whitespace();
                            [" v ", " v. ", " vs", " c ", " c. "].iter().all(|v| !s.text.contains(v))
                                && crate::text::in_word_list("supra_prose_starts", w.next().unwrap_or(""))
                                && w.next().is_some_and(|x| x.starts_with(char::is_lowercase))});
                        if (c.style.is_none() || prose_style) && c.fields.note.is_none() && c.pinpoints.is_empty()
                            && c.fields.inline_reference.as_ref().is_none_or(|ir| ir.note.is_none()) && !back.oscola
                        { continue; }
                        let tail_after = text[c.span.end..crate::text::window_end(text, c.full_span.end, 48)].split('\n').next().unwrap_or("");
                        if ["and accompanying text", "text accompanying", "of these reasons", "of this judgment", "of this opinion", "of this decision"]
                            .iter().any(|p| crate::text::contains_ascii_ci(tail_after, p.as_bytes()))
                        { continue; }
                    }
                    c
                }
                Core::Unknown(sp, section) => {
                    let mut c = blank_citation(text, Form::Unknown, Authority::Unknown, sp, "section_symbol", true);
                    c.fields.section = Some(section);
                    c
                }
            };
            if citation.form == Form::Short && citations.last().is_some_and(|s: &Citation| s.form == Form::Supra
                && s.style.is_some() && text[s.full_span.end.min(core_span.start)..core_span.start]
                    .trim_matches(|c: char| c == ',' || javascript_whitespace(c)).is_empty())
            {
                let supra = citations.pop().expect("the supra");
                floors.pop();
                citation.full_span = span(text, supra.full_span.start..citation.full_span.end);
                (citation.short_name, citation.style) = (supra.short_name, supra.style);
            }
            if enrich {
                if let Some(subject) = commented_work(text, &mut citation, &citations, &floors) {
                    citations.truncate(subject);
                    floors.truncate(subject);
                }
                citation.signal = signal(text, floor, citation.full_span.start);
            }
            previous_end = citation.fields.explicit_short_span.iter().chain(&citation.fields.pin_cite)
                .fold(core_span.end, |end, suffix| end.max(suffix.end));
            citations.push(citation);
            floors.push(floor);
        }
    }
    let mut citations = join_links(text, join_legislation(text, citations));
    for i in 0..citations.len() {
        if citations[i].form != Form::Full || citations[i].explicit_short_name.is_some()
            || citations[i].style.is_some() || citations[i].parentheticals.is_empty() { continue; }
        let (auth, mut cursor) = (citations[i].authority, citations[i].full_span.start);
        let mut cluster_title = None;
        for prev in citations[..i].iter().rev() {
            if prev.form != Form::Full || prev.authority != auth || prev.full_span.end > cursor { break; }
            let gap = &text[prev.full_span.end..cursor];
            if !gap.trim_matches(|c: char| matches!(c, ',' | ';' | ' ' | '\t' | '\n' | '\r')).is_empty()
                || crate::text::has_blank_line(gap) { break; }
            if let Some(t) = prev.style.as_ref().map(|s| &s.text).or(prev.fields.instrument_title.as_ref()) {
                cluster_title = Some(t.clone());
                break;
            }
            cursor = prev.full_span.start;
        }
        if let Some((short, sp)) = cluster_title.and_then(|t| parenthetical_short_name_for_title(&citations[i], &t)) {
            (citations[i].explicit_short_name, citations[i].fields.explicit_short_span) = (Some(short), Some(sp));
        }
    }
    citations = expand_ditto_reporter_id(text, citations);
    if enrich && !full_only {
        citations.extend(case_name_references(text, &citations, options.early_references, options.units.as_deref(), options.detection_tier));
    }
    finalize_citations(text, &mut citations);
    (citations, inferred_notes)
}

fn finalize_citations(text: &str, citations: &mut [Citation]) {
    citations.sort_by_key(|c| c.span.start);
    trim_outer_whitespace(text, citations);
    for (i, c) in citations.iter_mut().enumerate() { c.index = i; }
}

/// Note cross-references (`supra note 4`, `infra note 12`, `above n 4`, `(n 4)`, `note 4 ci-dessus`).
pub fn note_references(text: &str) -> Vec<NoteReference> {
    NOTE_CROSS_REFERENCE.captures_all(text).filter_map(|c| {
        let whole = c.get(0)?;
        let (note, direction) = if let Some(n) = c.name("note") {
            let dir = if c.name("back").is_some() { NoteDirection::Back }
                else if c.name("forward").is_some() { NoteDirection::Forward } else { NoteDirection::Unspecified };
            (n, dir)
        } else if let Some(n) = c.name("oscola_note") {
            (n, NoteDirection::Back)
        } else {
            (c.name("fr_note")?, if c.name("fr_back").is_some() { NoteDirection::Back } else { NoteDirection::Forward })
        };
        Some(NoteReference { span: span(text, whole.start()..whole.end()), note: note.as_str().parse().ok()?, direction })
    }).collect()
}

/// Whether `text` holds a citation core or a two-party case name.
pub fn has_citation(text: &str) -> bool { !citation_hits(text).is_empty() || CASE_NAME.is_match_screened(text) }

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() { warm_grammars(); forms::warm(); }

// ---------------------------------------------------------------------------
// Discovery materialization helpers
// ---------------------------------------------------------------------------

fn commented_work(text: &str, citation: &mut Citation, previous: &[Citation], floors: &[usize]) -> Option<usize> {
    if citation.form != Form::Full || citation.style.is_some()
        || !matches!(citation.authority, Authority::Journal | Authority::Book | Authority::BookChapter) { return None; }
    let mut end = citation.span.start;
    for (at, subject) in previous.iter().enumerate().rev() {
        if subject.form != Form::Full || subject.full_span.end > end
            || !text[subject.full_span.end..end].chars().all(|c| c == ',' || javascript_whitespace(c)) { return None; }
        let floor = floors[at].min(subject.full_span.start);
        if let Some(lead) = COMMENTED_SUBJECT.find_screened(&text[floor..subject.full_span.start]) {
            let lead = floor + lead.start();
            let start = work_style_start(text, lead, floor);
            if start >= lead { return None; }
            let style = span(text, start..trim_style_end(text, start, citation.span.start));
            citation.short_name = Some(trim_style_punct(&style.text).to_owned());
            citation.style = Some(style);
            citation.full_span = span(text, start..citation.full_span.end);
            citation.reasons.push("same_text_style".to_owned());
            return Some(at);
        }
        end = subject.full_span.start;
    }
    None
}

fn join_links(text: &str, citations: Vec<Citation>) -> Vec<Citation> {
    let mut joined: Vec<Citation> = Vec::with_capacity(citations.len());
    for citation in citations {
        let link = citation.form == Form::Full && citation.authority == Authority::Webpage && citation.style.is_none();
        let Some(previous) = joined.last_mut().filter(|p| link && p.form == Form::Full
            && p.full_span.end <= citation.full_span.start && {
                let gap = &text[p.full_span.end..citation.full_span.start];
                gap.trim_matches(|c: char| javascript_whitespace(c) || c == ',').is_empty()
                    || LINK_LEAD.find_screened(gap).is_some_and(|l| l.start() == 0 && p.full_span.end + l.end() == citation.full_span.start)
            }) else { joined.push(citation); continue };
        previous.full_span = span(text, previous.full_span.start..citation.full_span.end);
        previous.fields.url = previous.fields.url.take().or(citation.fields.url);
    }
    joined
}

fn join_legislation(text: &str, citations: Vec<Citation>) -> Vec<Citation> {
    let mut joined: Vec<Citation> = Vec::with_capacity(citations.len());
    let is_leg = |c: &Citation| c.form == Form::Full && c.authority.is_legislation();
    for mut citation in citations {
        let Some(previous) = joined.last_mut().filter(|p| is_leg(p) && is_leg(&citation) && p.full_span.end <= citation.full_span.start)
        else { joined.push(citation); continue };
        let gap = &text[previous.full_span.end..citation.full_span.start];
        if gap.len() <= 120 && REPRINT.find_screened(gap).is_some() {
            let cap = crate::text::window_end(text, citation.full_span.end, 80);
            let end = citation.full_span.end + REPRINT_LOCATION.find_screened(&text[citation.full_span.end..cap]).map_or(0, |f| f.end());
            previous.full_span = span(text, previous.full_span.start..end);
            continue;
        }
        let titled = previous.fields.chapter.is_none() && previous.fields.series.is_none();
        let being = gap.trim_matches(javascript_whitespace).strip_prefix(',').map(|r| r.trim_start_matches(javascript_whitespace))
            .is_some_and(|r| matches!(r, "being" | "constituant" | "soit")
                || ((r.starts_with("being ") || r.starts_with("constituant ") || r.starts_with("soit "))
                    && !r.contains(['.', ';', '\n'])
                    && ["Schedule", "Appendix", "annexe", "Annexe"].iter().any(|k| r.contains(k))));
        if titled && being {
            previous.full_span = span(text, previous.full_span.start..citation.full_span.end);
            previous.explicit_short_name = previous.explicit_short_name.take().or(citation.explicit_short_name);
            previous.parentheticals.append(&mut citation.parentheticals);
            if previous.explicit_short_name.is_some() { push_reason(&mut previous.reasons, "short_form_suffix"); }
            continue;
        }
        if titled && previous.pinpoints.is_empty() && citation.style.is_none() && citation.fields.chapter.is_some()
            && gap.trim_matches(javascript_whitespace) == ","
        {
            citation.style = Some(previous.full_span.clone());
            if citation.authority == Authority::Statute { citation.authority = previous.authority; }
            citation.full_span = span(text, previous.full_span.start..citation.full_span.end);
            citation.signal = citation.signal.take().or_else(|| previous.signal.take());
            let mut parens = std::mem::take(&mut previous.parentheticals);
            parens.append(&mut citation.parentheticals);
            citation.parentheticals = parens;
            citation.short_name = citation.short_name.take().or_else(|| previous.short_name.take());
            push_reason(&mut citation.reasons, "same_text_style");
            *previous = citation;
            continue;
        }
        joined.push(citation);
    }
    for citation in &mut joined { name_charter(citation); }
    joined
}

fn charter_title(french: bool) -> &'static str {
    if french { "Charte canadienne des droits et libertés" } else { "Canadian Charter of Rights and Freedoms" }
}

fn name_charter(citation: &mut Citation) {
    if citation.form != Form::Full || !citation.authority.is_legislation() || citation.fields.instrument_title.is_some() { return; }
    let title = citation.style.as_ref().map_or(citation.span.text.as_str(), |s| s.text.as_str());
    let parts = title.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    let eq_words = |exp: &[&str]| parts.clone().count() == exp.len() && parts.clone().zip(exp).all(|(a, b)| a.eq_ignore_ascii_case(b));
    let french = if eq_words(&["constitution", "act", "1982"]) { false }
        else if eq_words(&["loi", "constitutionnelle", "de", "1982"]) { true } else { return };
    let charter = |loc: &str| loc[..loc.bytes().take_while(u8::is_ascii_digit).count()].parse::<u32>().ok().is_some_and(|s| (1..=34).contains(&s));
    let mut sections = citation.pinpoints.iter().filter(|p| matches!(p.kind, PinpointKind::Section | PinpointKind::Subsection | PinpointKind::Article));
    let named = if sections.clone().next().is_none() {
        citation.explicit_short_name.as_deref().is_some_and(|s| matches!(s, "Charter" | "Charte"))
    } else {
        sections.all(|p| charter(&p.first) && p.last.as_deref().is_none_or(charter))
    };
    if named { citation.fields.instrument_title = Some(charter_title(french).to_owned()); }
}

pub(crate) fn filter_citations(citations: Vec<Citation>) -> Vec<Citation> {
    let extent = |c: &Citation, full| { let s = if full { &c.full_span } else { &c.span }; (s.start, s.end) };
    let parse_u64 = |o: &Option<String>| o.as_deref().and_then(|s| s.parse::<u64>().ok());
    let (mut by_span, mut ordered) = (
        crate::fx::FxMap::with_capacity_and_hasher(citations.len(), Default::default()),
        Vec::with_capacity(citations.len()));
    for citation in citations {
        let next = ordered.len();
        let idx = *by_span.entry(extent(&citation, false)).or_insert(next);
        if idx == next { ordered.push(citation); } else { ordered[idx] = citation; }
    }
    ordered.sort_by_key(|c| extent(c, true));
    let mut filtered: Vec<Citation> = Vec::with_capacity(ordered.len());
    for citation in ordered {
        let core = citation.span.text.as_str();
        let wrapped_ok = has_reason(&citation, "court_file_grammar")
            || (citation.authority.is_legislation() && citation.fields.number.is_some())
            || (citation.authority == Authority::CourtRule && citation.style.is_some() && !citation.pinpoints.is_empty())
            || (citation.authority == Authority::Journal && citation.fields.url.is_some());
        if core.contains("....") || citation.full_span.text.contains("....")
            || (crate::text::has_blank_line(core) && !wrapped_ok)
            || (core.contains(" RAM ") && [" RAM 1500", " RAM 2500", " RAM 3500"].iter().any(|m| core.contains(m)))
            || (has_reason(&citation, "court_rules_grammar")
                && ["Making Rule", "Taking Rule", "Giving Rule", "Using Rule"].iter().any(|p| core.starts_with(p)))
        { continue; }
        if citation.form == Form::Full && citation.format == Some(crate::model::Format::Reporter) {
            let rep = citation.fields.reporter.as_deref();
            let rep_letters = rep.map_or(0, |r| r.chars().filter(char::is_ascii_alphabetic).count());
            let short_bad = (1..=3).contains(&rep_letters)
                && !rep.is_some_and(|r| crate::text::matches_ascii_ci(r, &["BPR", "WL", "JOL"]))
                && (parse_u64(&citation.fields.page).is_some_and(|p| p == 0 || p > 15_000)
                    || parse_u64(&citation.fields.volume).is_some_and(|v| v == 0 || (v > 2_500 && !(1600..=2099).contains(&v))));
            let ex_bad = rep.is_some_and(|r| crate::text::matches_ascii_ci(r, &["Ex", "Ex."]))
                && parse_u64(&citation.fields.volume).is_some_and(|v| v > 11);
            if short_bad || ex_bad { continue; }
        }
        if let Some(prev) = filtered.last() {
            let ((start, end), (ps, pe)) = (extent(&citation, true), extent(prev, true));
            if start.max(ps) < end.min(pe) {
                if prev.form == Form::Reference { filtered.pop(); }
                else if citation.form == Form::Reference || (citation.form == Form::Supra && prev.form == Form::Short) { continue; }
            }
        }
        filtered.push(citation);
    }
    for (i, c) in filtered.iter_mut().enumerate() { c.index = i; }
    filtered
}

fn expand_ditto_reporter_id(text: &str, mut citations: Vec<Citation>) -> Vec<Citation> {
    if !text.contains("id.") && !text.contains("Id.") { return citations; }
    let (mut pos, mut extra) = (0usize, Vec::new());
    let mut taken = CitationRanges::new(citations.iter().map(|c| c.span.start..c.span.end));
    let leading_party = |s: &str| -> Option<String> {
        let v_at = s.as_bytes().windows(4).position(|w| w.eq_ignore_ascii_case(b" v. "))?;
        let tok: String = s[..v_at].bytes().filter(u8::is_ascii_alphanumeric).map(|b| char::from(b.to_ascii_lowercase())).collect();
        (tok.len() >= 3).then_some(tok)
    };
    fn rep_of(c: &Citation) -> Option<&str> { c.fields.reporter_canonical.as_deref().or(c.fields.reporter.as_deref()) }
    let same_rep = |a: &Citation, b: &Citation| match (rep_of(a), rep_of(b)) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y), (None, None) => true, _ => false,
    };
    while let Some(rel) = [text[pos..].find("id."), text[pos..].find("Id.")].into_iter().flatten().min() {
        let (id_start, id_end) = (pos + rel, pos + rel + 3);
        pos = id_end;
        if !ditto_reporter_id(text, id_start, id_end) { continue; }
        let ws_before = text[..id_start].trim_end_matches([' ', '\t']);
        let vol_start = ws_before.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let page_start = crate::text::skip_hws(text.as_bytes(), id_end);
        let page_end = page_start + count_digits(text.as_bytes(), page_start, usize::MAX);
        let span_range = vol_start..page_end;
        if taken.overlaps(&span_range) { continue; }
        let Some(prev_case) = citations.iter().chain(extra.iter())
            .filter(|c| c.form == Form::Full && c.authority == Authority::Case
                && c.format == Some(crate::model::Format::Reporter) && c.fields.reporter.is_some()
                && c.full_span.end <= vol_start)
            .max_by_key(|c| c.span.start) else { continue };
        let styled_start = case_style_start(text, vol_start, taken.previous_end(vol_start));
        let style_range = (styled_start < vol_start && text[styled_start..vol_start].chars().any(char::is_alphabetic))
            .then(|| styled_start..trim_style_end(text, styled_start, vol_start));
        let st_text = style_range.as_ref().map(|sr| trim_style_punct(&text[sr.clone()])).filter(|s| !s.is_empty());
        let party_key = st_text.and_then(leading_party);
        let limit = taken.next_start(page_end, text.len()).min(text[page_end..].find('\n').map_or(text.len(), |n| page_end + n));
        let mut tail = metadata::tail(text, page_end, limit, TailRules::default());
        let (vol, mut page) = (text[vol_start..ws_before.len()].to_owned(), text[page_start..page_end].to_owned());
        let earlier = citations.iter().chain(extra.iter()).find(|c| {
            c.form == Form::Full && c.authority == Authority::Case && c.span.start < vol_start
                && c.fields.volume.as_deref() == Some(vol.as_str()) && same_rep(c, prev_case)
                && (c.fields.page.as_deref() == Some(page.as_str())
                    || party_key.as_ref().is_some_and(|pk| c.style.as_ref().map(|sp| sp.text.as_str())
                        .or(c.short_name.as_deref()).and_then(leading_party).as_ref() == Some(pk)))});
        let form = if let Some(earlier) = earlier {
            if let (Ok(pin), Some(Ok(head))) = (page.parse::<u64>(), earlier.fields.page.as_deref().map(str::parse::<u64>)) {
                if pin < head { if let Some(ep) = &earlier.fields.page { page = ep.clone(); } }
            }
            Form::Short
        } else { Form::Full };
        let mut citation = blank_citation(text, form, Authority::Case, span_range.clone(), "ditto_reporter_id", true);
        (citation.format, citation.jurisdiction) = (Some(crate::model::Format::Reporter), prev_case.jurisdiction.clone());
        (citation.fields.volume, citation.fields.page) = (Some(vol), Some(page));
        citation.fields.reporter = prev_case.fields.reporter.clone();
        citation.fields.reporter_canonical = prev_case.fields.reporter_canonical.clone();
        citation.fields.reporter_id = prev_case.fields.reporter_id.clone();
        if let Some(sr) = style_range {
            if let Some(st) = st_text {
                citation.parties = metadata::parties(st);
                citation.short_name = Some(if form == Form::Short {
                    citation.parties.as_ref().and_then(|p| p.plaintiff.clone()).unwrap_or_else(|| st.to_owned())
                } else { st.to_owned() });
            }
            citation.style = Some(span(text, sr.clone()));
            citation.full_span = span(text, sr.start..tail.end);
        } else { citation.full_span = span(text, vol_start..tail.end); }
        apply_tail(&mut citation, &mut tail);
        taken.push(span_range);
        extra.push(citation);
    }
    citations.extend(extra);
    citations
}

/// Walk backwards across up to `max_words` title words (and optional `(Tag)` groups) before an anchor.
pub(super) fn walk_backwards_title(
    before: &str, max_words: usize, allow_parens: bool,
    is_cap: impl Fn(&str) -> bool, is_conn: impl Fn(&str) -> bool,
) -> usize {
    let bytes = before.as_bytes();
    let (mut start, mut pos, mut words) = (before.len(), before.len(), 0usize);
    while pos > 0 && words < max_words {
        if allow_parens && bytes[pos - 1] == b')' {
            let Some(open) = before[..pos - 1].rfind('(').filter(|&o| {
                let inner = &before[o + 1..pos - 1];
                inner.len() <= 40 && !inner.contains('\n')
                    && (inner.starts_with("No ") || inner.as_bytes().first().is_some_and(u8::is_ascii_uppercase))
            }) else { break };
            (start, pos, words) = (open, open, words + 1);
            pos = crate::text::skip_hws_back(bytes, pos);
            continue;
        }
        let ws_end = pos;
        while pos > 0 && !matches!(bytes[pos - 1], b' ' | b'\t') { pos -= 1; }
        let w = &before[pos..ws_end];
        let trimmed = w.trim_start_matches(['(', '[', '"', '“', '‘', '\'']);
        if trimmed.len() < w.len() {
            if is_cap(trimmed) { start = ws_end - trimmed.len(); }
            break;
        } else if is_cap(w) { (start, words) = (pos, words + 1); }
        else if is_conn(w) && words > 0 { words += 1; }
        else { break; }
        pos = crate::text::skip_hws_back(bytes, pos);
    }
    start
}

fn trim_outer_whitespace(text: &str, citations: &mut [Citation]) {
    fn trim_span(text: &str, s: &mut crate::model::Span) {
        let trimmed = s.text.trim();
        if trimmed.is_empty() || trimmed.len() == s.text.len() { return; }
        let start = s.start + (s.text.len() - s.text.trim_start().len());
        let end = s.end.saturating_sub(s.text.len() - s.text.trim_end().len());
        if start < end && end <= text.len() && text.is_char_boundary(start) && text.is_char_boundary(end) {
            *s = span(text, start..end);
        }
    }
    for c in citations.iter_mut() { trim_span(text, &mut c.span); trim_span(text, &mut c.full_span); }
}
