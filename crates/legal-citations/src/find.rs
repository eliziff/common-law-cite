//! Discover citation cores and their styled extent: full citations, U.S.
//! short forms, `Ibid`/`Id.`, `supra`/`above n`/`(n 4)`/`précité`, bare
//! case-name references, bare section symbols, and the introductory signal in
//! front of each. Classification and metadata happen in later stages.
//!
//! Explanations remain attached as metadata outside the cited text.

use crate::metadata::{self, TailRules};
use crate::model::{
    Authority, Citation, Form, NoteDirection, NoteReference, Pinpoint, PinpointKind,
};
use crate::prefilter::Screened;
use crate::text::javascript_whitespace;
use crate::Options;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar, StartGrammar};
use regex::Regex;
use std::ops::Range;

mod anchors;
pub(crate) use anchors::US_LAW;
mod references;
mod forms;
mod style;

pub(crate) use references::{
    bare_locator_reference, is_non_statute_acronym, note_at_ibids, short_form_references,
};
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
    pub(super) screened CITATION_PATTERN: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.in-text");
    pub(super) screened REPORTER_MONTH: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.reporter.month");
    pub(super) screened REPORTER_WORD: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.reporter.word");
    // These styles use native Unicode regex semantics.
    screened CASE_NAME: Screened<Regex> = Screened::linear("style.case-name");
    screened SIGNAL_PREFIX: Screened<CompiledEcmascriptGrammar> = Screened::linear("signal.prefix.toa").unscreened();
    screened INTRODUCTORY_SIGNAL: Screened<CompiledEcmascriptGrammar> = Screened::linear("signal.introductory");
    screened INTRODUCTORY_PREFIX: Screened<CompiledEcmascriptGrammar> = Screened::linear("signal.introductory.prefix");
    screened INLINE_REFERENCE: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.inline.toa");
    screened INLINE_NOTE: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.supra-note.linking");
    screened NOTE_CROSS_REFERENCE: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.note-cross");
    screened ANTECEDENT_NAME: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.antecedent-name");
    screened SECTION_SYMBOL: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.section-symbol");
    pub(super) screened JOURNAL_PATTERN: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.journal.toa");
    pub(crate) built REPORTER_PARTS: CompiledEcmascriptGrammar = linear("cite.reporter.parts");
    pub(crate) built JOURNAL_CUE: CompiledEcmascriptGrammar = linear("cite.journal.title-cue");
    screened LAW_CONTINUATION: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.us.law.continuation");
    pub(super) screened LAW_SUBDIVISION: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.us.law.subdivision");
    // Article without a first page ("… (2020) The Journal of Value Inquiry at 1")
    // needs a lookahead so the pinpoint stays outside the core, which is the
    // backtracking dialect rather than the linear one.
    pub(crate) built JOURNAL_ARTICLE: &'static CompiledGrammar = forms::backtracking_form("cite.journal.article");
    pub(crate) screened ONLINE_SOURCE: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.url");
    pub(super) built CHARTER: &'static CompiledEcmascriptGrammar = forms::linear_form("cite.ca.charter");
    pub(super) screened CASE_FLOOR: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.case-floor");
    // "In the Matter of ...": a proceeding a court file names when no style of cause does.
    screened MATTER_STYLE: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.matter");
    // ", Order of Madam Justice Ash": which order of which judge the matter before it names.
    screened ORDER_OF: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.order-lead");
    screened ACCESS_DATE: Screened<CompiledEcmascriptGrammar> = Screened::linear("attach.access-date");
    pub(super) screened SUPRA_AFTER: Screened<Regex> = Screened::linear("ref.supra-follows").unscreened();
    screened GOVERNMENT_AUTHOR: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.government-author");
    screened LEGISLATIVE_TITLE: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.legislative-title");
    // The parties' own versus grammar (metadata splits a style on it): "v", "v.", "c.", "vs." and "versus".
    pub(crate) screened CASE_VERSUS: Screened<Regex> = Screened::linear("party.versus");
    // What can open a numbered paragraph ahead of its first case: the paragraph's
    // own label ("12.", "[12]", "(a)") and a leading "In". Neither is part of a
    // party name, although the party grammar accepts numbers and capitals.
    screened CASE_LEAD_IN: Screened<Regex> = Screened::linear("style.case-lead-in").unscreened();
    // "Reference re Secession of Quebec" / "Re Residential Tenancies Act" /
    // "Renvoi relatif à la sécession du Québec" / "Moore (Re)": a style of cause
    // with one party instead of two.
    screened CASE_RE_STYLE: Screened<StartGrammar> = Screened::start("style.case-single-party");
    // The title a statute or treaty citation is styled with, ending in the
    // instrument word and optionally carrying its own regnal year and jurisdiction.
    screened STATUTE_TITLE: Screened<StartGrammar> = Screened::start("style.statute-title");
    // The Part or Division of an Act a title names before the Act's own: "Division I of Part III of the".
    pub(crate) screened STATUTE_PART: Screened<Regex> = Screened::linear("style.statute-part").unscreened();
    screened TRAILING_DATE: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.trailing-date");
    pub(super) screened BLANK_REPORT: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.blank-report");
    // "Author, \u{201c}Article Title\u{201d}" (and any "in Editor, ed," lead-in):
    // the styled part of a secondary source sitting in front of its publication
    // block.
    pub(super) screened QUOTED_WORK: Screened<StartGrammar> = Screened::start("style.quoted-work");
    // An unsigned work that opens with its quoted title.
    screened QUOTED_TITLE: Screened<StartGrammar> = Screened::start("style.quoted-title");
    // "…", Case Comment on <decision>: the words that make a citation the subject
    // of the commentary cited after it.
    pub(super) screened COMMENTED_SUBJECT: Screened<CompiledEcmascriptGrammar> = Screened::linear("attach.commented-subject");
    screened REPRINT: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.reprint");
    screened REPRINT_LOCATION: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.reprint.location");
    // The words that introduce a work's link: "(June 2006), online: <".
    pub(crate) screened LINK_LEAD: Screened<CompiledEcmascriptGrammar> = Screened::linear("attach.link");
}
pub(crate) fn reporter_parts(core: &str) -> Option<regex::Captures<'_>> { REPORTER_PARTS.captures(core) }

fn is_crown_folded(folded: &str) -> bool {
    let head = folded.split_once(" in right of ").map_or(folded, |(h, _)| h);
    matches!(head,
        "r" | "rex" | "regina" | "reginam" | "queen" | "king" | "crown"
        | "the queen" | "the king" | "the crown" | "her majesty" | "his majesty"
        | "her majesty queen" | "his majesty queen" | "her majesty king" | "his majesty king"
        | "her majesty the queen" | "his majesty the queen"
        | "her majesty the king" | "his majesty the king"
        | "sa majeste la reine" | "sa majeste le roi"
    )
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
    is_crown_folded(f) || matches!(f,
        "the state" | "people" | "attorney general" | "hksar" | "united kingdom" | "great britain"
        | "northern ireland" | "european union" | "european commission" | "european parliament"
        | "republic of south africa" | "republic of kenya" | "republic of singapore"
        | "republic of the philippines" | "federal republic of nigeria" | "government of malaysia"
        | "union of india" | "state of" | "public prosecutor" | "director of public prosecutions"
        | "office of the ombudsman" | "ombudsman" | "solicitor general" | "advocate general"
        | "prosecutor general" | "registrar of" | "court of justice" | "court of appeal"
        | "court of appeals" | "supreme court" | "high court" | "federal court" | "district court"
        | "circuit court" | "constitutional court" | "sandiganbayan" | "privy council"
        | "house of lords" | "commissioner of" | "secretary of state" | "minister of"
        | "ministry of" | "department of" | "internal revenue" | "securities and exchange commission"
        | "federal trade commission" | "commission" | "council" | "parliament" | "government"
        | "republic" | "state" | "kingdom" | "tribunal" | "court" | "ministry" | "minister"
        | "department" | "board" | "agency" | "authority" | "secretary" | "senate" | "congress"
        | "committee" | "bank" | "union"
        | "alabama" | "alaska" | "arizona" | "arkansas" | "california" | "colorado" | "connecticut"
        | "delaware" | "florida" | "georgia" | "hawaii" | "idaho" | "illinois" | "indiana" | "iowa"
        | "kansas" | "kentucky" | "louisiana" | "maine" | "maryland" | "massachusetts" | "michigan"
        | "minnesota" | "mississippi" | "missouri" | "montana" | "nebraska" | "nevada"
        | "new hampshire" | "new jersey" | "new mexico" | "new york" | "north carolina"
        | "north dakota" | "ohio" | "oklahoma" | "oregon" | "pennsylvania" | "rhode island"
        | "south carolina" | "south dakota" | "tennessee" | "texas" | "utah" | "vermont" | "virginia"
        | "washington" | "west virginia" | "wisconsin" | "wyoming" | "alberta" | "british columbia"
        | "manitoba" | "new brunswick" | "newfoundland" | "nova scotia" | "ontario" | "quebec"
        | "saskatchewan" | "canada" | "united states" | "america" | "england" | "wales" | "scotland"
        | "ireland" | "france" | "germany" | "spain" | "italy" | "australia" | "new zealand"
        | "india" | "singapore" | "hong kong" | "malaysia" | "philippines" | "kenya" | "nigeria"
        | "south africa" | "belize" | "guyana" | "barbados" | "jamaica" | "trinidad" | "tobago"
        | "dominica" | "grenada" | "bahamas" | "suriname" | "london" | "paris" | "new south wales"
        | "queensland" | "victoria" | "south australia" | "western australia" | "tasmania"
        | "northern territory" | "australian capital territory" | "holland" | "netherlands"
        | "belgium" | "switzerland" | "sweden" | "norway" | "denmark" | "finland" | "austria"
        | "portugal" | "greece" | "poland" | "europe" | "commonwealth" | "sydney" | "melbourne"
        | "brisbane" | "perth" | "adelaide" | "canberra" | "auckland" | "wellington" | "toronto"
        | "ottawa" | "montreal" | "vancouver" | "dublin" | "delhi" | "mumbai" | "chennai" | "kolkata"
        | "lagos" | "nairobi" | "johannesburg" | "pretoria" | "cape town" | "kuala lumpur" | "manila"
    ) || [
        "office of the ", "court of ", "ministry of ", "department of ",
        "director of ", "commissioner of ", "secretary of ", "minister of ", "minister for ",
    ].iter().any(|p| f.starts_with(p)) || f.ends_with(" court") || f.ends_with(" tribunal")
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

/// The Crown as a party writes it ("R", "Regina", "Her Majesty the Queen in right of Ontario", "Sa Majesté le Roi").
pub(crate) fn crown(name: &str) -> bool { with_folded_words(name, is_crown_folded) }

struct BackReference { form: Form, note: Option<u32>, oscola: bool, french: bool }

enum Core { Full(Anchor), Back(Hit, BackReference), Unknown(Hit, String) }

impl Core {
    fn span(&self) -> &Hit {
        match self { Core::Full(a) => &a.span, Core::Back(s, _) | Core::Unknown(s, _) => s }
    }
}

pub(super) fn blank_citation(text: &str, form: Form, authority: Authority, core: Hit, reason: &str) -> Citation {
    Citation { form, authority, span: span(text, core.clone()), full_span: span(text, core),
        reasons: vec![reason.to_owned()], ..Citation::default() }
}

pub(super) fn apply_tail(citation: &mut Citation, tail: &mut metadata::Tail) {
    if !tail.pinpoints.is_empty() || tail.pin_cite_kind.is_some() {
        citation.reasons.push("pinpoint_grammar".to_owned());
    }
    citation.pinpoints = std::mem::take(&mut tail.pinpoints);
    citation.parentheticals = std::mem::take(&mut tail.parentheticals);
    citation.fields.pin_cite = tail.pin_cite.take();
    citation.fields.pin_cite_kind = tail.pin_cite_kind.take();
    if let Some(date) = tail.paren_date.take() {
        citation.fields.year = citation.fields.year.take().or(date.year);
        citation.fields.month = citation.fields.month.take().or(date.month);
        citation.fields.day = citation.fields.day.take().or(date.day);
    }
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
    fn previous(&self, start: usize) -> Option<usize> {
        self.ends.partition_point(|e| *e <= start).checked_sub(1).map(|i| self.ends[i])
    }
    pub(super) fn previous_end(&self, start: usize) -> usize { self.previous(start).unwrap_or(0) }
    pub(super) fn next_start(&self, end: usize, text_end: usize) -> usize {
        self.starts.get(self.starts.partition_point(|s| *s < end)).copied().unwrap_or(text_end)
    }
    fn push(&mut self, range: Hit) {
        for (vals, v) in [(&mut self.starts, range.start), (&mut self.ends, range.end)] {
            if vals.last().is_none_or(|&last| last <= v) { vals.push(v); }
            else { let idx = vals.partition_point(|&x| x < v); vals.insert(idx, v); }
        }
    }
}

fn open_range(start: usize, end: usize, taken: &CitationRanges) -> Option<Hit> {
    let range = start..end;
    (!taken.overlaps(&range)).then_some(range)
}

/// Whether an `id.` match sits inside an early reporter ditto citation (`84 id. 157`).
pub(super) fn ditto_reporter_id(text: &str, start: usize, end: usize) -> bool {
    let (before, after) = (&text[..start], &text[end..]);
    let (ws_b, ws_a) = (before.trim_end_matches([' ', '\t']), after.trim_start_matches([' ', '\t']));
    if ws_b.len() == before.len() || ws_a.len() == after.len() { return false; }
    let vol_start = ws_b.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let page_len = ws_a.len() - ws_a.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    (1..=4).contains(&(ws_b.len() - vol_start))
        && !ws_b[..vol_start].ends_with(|c: char| c.is_alphanumeric())
        && (1..=6).contains(&page_len)
        && !ws_a[page_len..].starts_with(|c: char| c.is_alphanumeric())
        && (text[start..end].starts_with('i') || !ws_b[..vol_start].rsplit('\n').next().unwrap_or("").trim().is_empty())
}

/// `Ibid`, `Id.`, `supra`, `above n`, `(n 4)`, `précité` and `op. cit.` outside full cores.
fn back_reference_cores(text: &str, taken: &CitationRanges) -> Vec<Core> {
    static BACK_REF_PRE: std::sync::LazyLock<aho_corasick::AhoCorasick> = std::sync::LazyLock::new(|| {
        aho_corasick::AhoCorasick::builder()
            .ascii_case_insensitive(true).kind(Some(aho_corasick::AhoCorasickKind::DFA))
            .build([
                "ibid", "idem", "id.", "id ", "id\t", "id\n", "id\r",
                "above", "supra", "(n", "(fn", "(note", "et al",
                "op.", "op ", "loc.", "loc ", "pr\u{00e9}cit", "precit", "pr\u{00c9}cit",
            ]).expect("back-ref prefilter")
    });
    static LINEAR_BACK_REF: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)(?<ibid>\bibid(?:em)?\b\.?|\bidem\b\.?|\bid\s*\.|\bid\b|\bas\s+above\b)",
            r"|\(\s*(?<paren_supra>supra\.?)\s*\)|\[\s*(?<bracket_supra>supra\.?)\s*\]",
            r"|(?<cited_above>\bcited\s+above\b|\babove-cited\b)",
            r"|\b(?<supra>supra)\b(?:,?\s+(?:notes?\s+|(?:nn?|fns?)(?:\.\s*|\s+))(?<supra_note>\d+)\b|\.?)",
            r"|\b(?<above>above)\s+(?:notes?\s+|(?:nn?|fns?)(?:\.\s*|\s+))(?<above_note>\d+)\b",
            r"|\((?<oscola>(?:n|fn)(?:\.\s*|\s+)(?<oscola_note>\d+)(?:\s+above)?)\)",
            r"|\((?:notes?|nn?\.?)\s+(?<paren_note_above>\d+)\s+above\)",
            r"|\b(?:notes?|nn?\.?)\s+(?<note_above>\d+)\s+above\b",
            r"|\bet\s+al\.?,?\s+note\s+(?<etal_note>\d{1,4})\b",
            r"|(?<precite>\bpr[ée]cit[ée]e?s?)\b(?:,?\s+(?:note|n)\s+(?<precite_note>\d+))?",
            r"|(?<opcit>\b(?:op|loc)\.?\s*cit\.?)(?:,?\s+(?:notes?\s+|(?:nn?|fns?)(?:\.\s*|\s+))(?<opcit_note>\d+))?",
        )).expect("linear back-reference regex")
    });
    let bytes = text.as_bytes();
    let mut windows: Vec<Hit> = Vec::new();
    for m in BACK_REF_PRE.find_iter(text) {
        let (ms, me, pat) = (m.start(), m.end(), m.pattern().as_usize());
        if (bytes[ms] != b'(' && ms > 0 && bytes[ms - 1].is_ascii_alphanumeric())
            || ((3..=6).contains(&pat) && !bytes[me..].iter().find(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                .is_some_and(|b| matches!(b.to_ascii_lowercase(), b'f' | b'a' | b'p' | b'[')))
            || ((13..=16).contains(&pat) && !crate::text::contains_ascii_ci(&text[me..crate::text::window_end(text, me, 12)], b"cit"))
        { continue; }
        let (s, e) = (crate::text::window_start(text, ms, 24), crate::text::window_end(text, me, 36));
        if let Some(last) = windows.last_mut().filter(|w| s <= w.end) { last.end = last.end.max(e); }
        else { windows.push(s..e); }
    }
    let mut out = Vec::new();
    for win in windows {
        for captures in LINEAR_BACK_REF.captures_iter(&text[win.clone()]) {
            let whole = captures.get(0).unwrap();
            let raw = whole.as_str();
            let (match_start, mut match_end) = (win.start + whole.start(), win.start + whole.end());
            let after = &text[match_end..];
            if captures.name("ibid").is_some() {
                if raw.starts_with("ID") || ditto_reporter_id(text, match_start, match_end) { continue; }
                let head = raw.trim_end_matches('.');
                if head.eq_ignore_ascii_case("id") && !raw.ends_with('.') {
                    if !crate::text::re_static!(r"(?i-u)^\s+(?:fn\.?|at\b|para\b|pp?\.|\[\d)").is_match(after) { continue; }
                } else if (head.eq_ignore_ascii_case("ibid") || head.eq_ignore_ascii_case("ibidem")) && !raw.ends_with('.') {
                    if crate::text::re_static!(r"(?i-u)^\s+(?:Ltd|Limited|Inc|Corporation|Corp)\b").is_match(after) { continue; }
                } else if head.eq_ignore_ascii_case("idem") {
                    let mut before = text[..match_start].split_whitespace().rev();
                    let prev = before.next().unwrap_or("");
                    if prev.eq_ignore_ascii_case("ad") || prev.eq_ignore_ascii_case("per")
                        || (prev.eq_ignore_ascii_case("in") && before.next().is_some_and(|s| s.eq_ignore_ascii_case("bis")))
                        || after.split_whitespace().next().is_some_and(|s| s.eq_ignore_ascii_case("per"))
                    { continue; }
                } else if raw.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("as above")) {
                    let follow_re = crate::text::re_static!(r"(?i-u)^\s*(?:[,.;:\n\[]|$|at\b|para\b|pp?\.|s\.)");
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
                        r.starts_with(char::is_lowercase) && !r.starts_with("at ") && PinpointKind::read_label(r).is_none()
                    });
                    if !raw.starts_with('A') || !boundary_ok || prose { continue; }
                }
            } else if captures.name("supra").is_some() && captures.name("supra_note").is_none() && !raw.ends_with('.')
                && crate::text::re_static!(r"(?i-u)^\s+(?:orbital|(?:Part|Section)\s+[IVXLCDM]+\b)").is_match(after)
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
                    let b = yr.as_bytes();
                    if b.len() >= 5 && b[4] == b')' && matches!(&b[..2], b"19" | b"20") && b[2..4].iter().all(u8::is_ascii_digit) {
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

/// Bare `§ 1983` neither inside a citation nor a pinpoint of the preceding reference.
fn unknown_cores(text: &str, cores: &[Core]) -> Vec<Core> {
    let taken = CitationRanges::new(cores.iter().flat_map(|c| {
        std::iter::once(c.span().clone()).chain(match c { Core::Full(a) => a.source_span.clone(), _ => None })
    }));
    SECTION_SYMBOL.captures_all(text).filter_map(|captures| {
        let whole = captures.get(0).unwrap();
        let range = open_range(whole.start(), whole.end(), &taken)?;
        if taken.previous(range.start).is_some_and(|end| {
            gap_allows_section_pin(text[end..range.start].trim_start_matches(|c: char| javascript_whitespace(c) || c == ','))
        }) { return None; }
        if metadata::pinpoint_group(text, range.start, text.len(), false).is_some_and(|(_, ph)| {
            metadata::instrument_after(text[ph.end..].trim_start()).is_some_and(|rest| {
                let t = rest.trim_start();
                crate::text::starts_ascii_ci(t, &["the "]) || t.starts_with(|c: char| c.is_ascii_uppercase())
            })
        }) { return None; }
        let line_before = text[taken.previous_end(range.start)..range.start].rsplit('\n').next().unwrap_or("").trim_end_matches([' ', '\t']);
        if line_before.strip_suffix(',').and_then(|s| s.trim_end_matches([' ', '\t']).split_whitespace().last()).is_some_and(|w| {
            matches!(w, "Act" | "Code" | "Law" | "Laws" | "Statute" | "Convention" | "Rules" | "Manual")
        }) { return None; }
        let art_before = line_before.strip_suffix(',').map_or(line_before, |s| s.trim_end_matches([' ', '\t']));
        if art_before.rfind("Article").or_else(|| art_before.rfind("Art.")).is_some_and(|at| {
            matches!(PinpointKind::read_label(&art_before[at..]), Some((PinpointKind::Article, _)))
                && metadata::pinpoint_group(art_before, at, art_before.len(), false).is_some_and(|(_, ph)| ph.end == art_before.len())
        }) { return None; }
        Some(Core::Unknown(range, captures["section"].to_owned()))
    }).collect()
}

fn full_citation(text: &str, anchor: Anchor, previous_end: usize, limit: usize, options: Option<&Options>) -> Citation {
    let mut core = anchor.span.clone();
    let source_core = anchor.source_span.as_ref().unwrap_or(&anchor.span);
    let (kind, kind_reason) = anchor.family.unwrap_or((Authority::Unknown, "citation_grammar"));
    if kind.is_legislation() {
        core.start = core.end - crate::text::without_article(&text[core.clone()]).len();
    }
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
    let journal_named = anchor.reading.as_ref().and_then(|r| r.fields.reporter.as_deref()).is_some_and(|s|
        registry.any_journal_by_surface(s, super::registry::Journal::verified) && !registry.has_reporter_surface(s));
    let reported = (kind == Authority::Journal && !journal_named && {
        let pre = &text[previous_end.max(crate::text::window_start(text, core.start, 320))..core.start];
        !pre.trim_end().ends_with(['"', '\u{201d}', '\u{00bb}']) && pre.as_bytes().windows(3).any(|w| {
            (matches!(w[0], b' ' | b'\t' | b'\n' | b'\r' | b'(') || w[0] >= 0x80)
                && matches!(w[1], b'v' | b'V' | b'c' | b'C')
                && (matches!(w[2], b' ' | b'\t' | b'\n' | b'\r' | b'.' | b's' | b'S' | b'e' | b'E' | b'r' | b'R') || w[2] >= 0x80)
        })
    }).then(|| case_style_start(text, core.start, previous_end)).filter(|&start| {
        let cs_start = previous_end.max(crate::text::window_start(text, start, 48));
        start < core.start
            && CASE_VERSUS.is_match_screened(&text[start..core.start])
            && !text[start..core.start].contains(['\u{201c}', '\u{201d}', '"', '\u{ab}', '\u{bb}'])
            && COMMENTED_SUBJECT.find_screened(&text[cs_start..start]).is_none()
    });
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
            let floor = if core_text.split_whitespace().skip(1).any(|w| matches!(
                w.trim_end_matches([',', '.', ';', ':']),
                "Act" | "Acts" | "Code" | "Law" | "Laws" | "Statute" | "Ordinance" | "Order"
                    | "Rule" | "Rules" | "Regulation" | "Regulations" | "Charter" | "Constitution"
                    | "Bill" | "Directive" | "Treaty" | "Convention" | "By-law" | "Bylaw"
            )) { previous_end.max(text[..title_end].rfind('\n').map_or(0, |nl| nl + 1)) } else { previous_end };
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
    let styled_start = if styled_start < core.start && charter.is_none() && (text[styled_start..core.start].matches("\n\n").count() > 2
        || text[styled_start..core.start].chars().count() > 250
        || contact_line(&text[styled_start..core.start])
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
        if let Some(m) = crate::text::re_static!(r"^,\s*(?P<pin>points?\s+\d+(?:\.\d+)?(?:\s*(?:[-–]|to|and)\s*\d+(?:\.\d+)?)*)")
            .captures(text.get(base..limit).unwrap_or("")).and_then(|c| c.name("pin"))
        {
            let pin = span(text, base + m.start()..base + m.end());
            (tail.end, tail.pin_cite_kind) = (pin.end, Some(PinpointKind::Paragraph));
            tail.pinpoints.push(Pinpoint { kind: PinpointKind::Paragraph, first: m.as_str().split_whitespace().nth(1).unwrap_or("").to_owned(), span: pin.clone(), last: None });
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
        title
    });
    let name_end = if let Some((_, te, _)) = &charter { *te }
        else if let Some(end) = dated_style.filter(|(s, _)| *s == styled_start).map(|(_, e)| e) { end }
        else if let Some((_, end)) = anchor.claimed_style.filter(|&(s, _)| kind == Authority::Statute && s == styled_start) { end }
        else if kind_reason == "online_grammar" {
            let lead = link_lead_start(text, core.start, styled_start).min(online_lead).max(styled_start);
            text[styled_start..lead].rfind(" at ").filter(|at| text[styled_start + at + 4..].starts_with(|c: char| c.is_ascii_digit()))
                .map_or(lead, |at| styled_start + at)
        } else { title_end };
    let style_end = trim_style_end(text, styled_start, name_end);
    let blank = (kind == Authority::Case && styled_start < style_end)
        .then(|| BLANK_REPORT.captures_screened(&text[styled_start..style_end])).flatten();
    let blank_year = blank.as_ref().and_then(|c| c.name("year")).map(|y| y.as_str().to_owned());
    let style_end = blank.map_or(style_end, |c| trim_style_end(text, styled_start, styled_start + c.get(0).unwrap().start()));
    let observed_name = trim_style_punct(&text[styled_start..style_end]);
    let observed_name = if kind == Authority::Treaty {
        TRAILING_DATE.find_screened(observed_name).map_or(observed_name, |d| observed_name[..d.start()].trim())
    } else { observed_name };
    let short_name = if observed_name.is_empty() { tail.short.clone() } else { Some(observed_name.to_owned()) };
    let authority = if kind_reason == "online_grammar" { Authority::Webpage } else { kind };
    if (kind_reason == "title_year_statute_grammar" || (kind_reason == "foreign_statute_grammar" && anchor.claimed_style.is_some()))
        && tail.short.as_deref().is_some_and(|l| !names_instrument(&text[styled_start..core.end], l))
    { (tail.short, tail.short_span) = (None, None); }
    let mut citation = blank_citation(text, if short_form { Form::Short } else { Form::Full }, authority, core.clone(), kind_reason);
    if styled_start < style_end {
        citation.reasons.push("same_text_style".to_owned());
        let style_end = if kind == Authority::Treaty {
            TRAILING_DATE.find_screened(&text[styled_start..core.start])
                .map_or(style_end, |d| trim_style_end(text, styled_start, styled_start + d.start()))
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
                    || (!journal_named && CASE_VERSUS.is_match_screened(style)
                        && !style.contains(['\u{201c}', '\u{201d}', '"', '\u{ab}', '\u{bb}'])) => Authority::Case,
                Authority::Webpage if LEGISLATIVE_TITLE.is_match_screened(style) =>
                    if ["Treaty", "Agreement", "Convention", "Accord", "Covenant", "Protocol"].iter().any(|w| style.contains(w)) {
                        Authority::Treaty
                    } else { Authority::Statute },
                a => a,
            };
        } else if citation.authority == Authority::Journal && reported.is_some() {
            citation.authority = Authority::Case;
        }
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
        citation.fields.instrument_title = Some(if core_text.starts_with("partie") {
            "Charte canadienne des droits et libertés" } else { "Canadian Charter of Rights and Freedoms" }.to_owned());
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
    ["act", "akta", "loi", "statute", "ordinance", "code", "rule", "rules", "regulation", "regulations",
     "charter", "charte", "constitution", "convention", "treaty", "directive", "protocol", "covenant", "bill", "order"]
        .into_iter().find(|&n| clean.eq_ignore_ascii_case(n))
        .is_some_and(|noun| legal_text::folded_words(title).iter().any(|w| w == noun))
        .then(|| content.trim().to_owned())
}

fn parenthetical_short_name(citation: &Citation) -> Option<(String, crate::Span)> {
    let title = citation.style.as_ref().map(|s| s.text.as_str())
        .or(citation.fields.instrument_title.as_deref())
        .or_else(|| citation.authority.is_legislation().then_some(citation.span.text.as_str()))?;
    parenthetical_short_name_for_title(citation, title)
}

fn parenthetical_short_name_for_title(citation: &Citation, title: &str) -> Option<(String, crate::Span)> {
    if citation.form != Form::Full || citation.explicit_short_name.is_some() || citation.parentheticals.is_empty()
        || !matches!(citation.authority, Authority::Case | Authority::Statute | Authority::Regulation | Authority::Treaty | Authority::Constitution)
    { return None; }
    let title_words = legal_text::folded_words(title);
    citation.parentheticals.iter().rev().find_map(|part| {
        let raw = (part.kind == crate::ParentheticalKind::Explanatory).then(|| part.content.trim())?;
        if let Some(leg_short) = title_matches_leg_short(citation.authority, title, raw) {
            return Some((leg_short, part.span.clone()));
        }
        let words: Vec<&str> = raw.split_whitespace().collect();
        let french_art = matches!(words.first().copied(), Some("la" | "le" | "les"))
            || words.first().is_some_and(|w| w.starts_with("l'") || w.starts_with("l\u{2019}"));
        let ok = !raw.is_empty() && raw.len() <= 50 && !raw.contains([';', ':', '?', '!', '\n'])
            && !metadata::is_explanation(raw) && (1..=5).contains(&words.len())
            && (french_art || !words[0].chars().next().is_some_and(char::is_lowercase) || words[0] == "the")
            && !words.iter().enumerate().any(|(i, w)| w.bytes().any(|b| b.is_ascii_digit())
                && !(i + 1 == words.len() && crate::text::is_year_bytes(w.as_bytes())));
        let is_stop = |fw: &str| generic_party(fw) || matches!(fw,
            "the" | "and" | "for" | "from" | "with" | "act" | "akta" | "law" | "loi" | "code" | "rule" | "rules"
            | "order" | "case" | "cases" | "ltd" | "pty" | "inc" | "corp" | "limited" | "company" | "sur" | "des"
            | "les" | "une" | "par" | "pour" | "dans");
        let distinctive = ok && (words.iter().any(|rw| rw.chars().next().is_some_and(char::is_uppercase)
            && legal_text::folded_words(rw).into_iter().any(|fw| fw.len() >= 3 && !is_stop(&fw) && title_words.contains(&fw)))
            || (french_art && legal_text::folded_words(raw).iter().any(|fw| fw.len() >= 4 && !is_stop(fw) && title_words.contains(fw))));
        distinctive.then(|| (raw.to_owned(), part.span.clone()))
    })
}

pub(super) fn names_instrument(title: &str, label: &str) -> bool {
    let label = crate::text::without_article(label.trim());
    let mut words = label.split_whitespace();
    let (first, last) = (words.next().unwrap_or_default(), words.last());
    if let Some(kw) = last.filter(|w| matches!(*w,
        "Act" | "Order" | "Regulations" | "Regulation" | "Rules" | "Rule" | "Code"
        | "Directive" | "Convention" | "Treaty" | "Ordinance" | "Bill"
    )) {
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
    const SKIP: &[&str] = &[
        "UK", "NZ", "US", "USA", "EU", "UN", "CA", "CAN", "AUS", "CTH", "NSW", "VIC", "QLD",
        "WA", "SA", "TAS", "NT", "ACT", "IMP", "SCOT", "NI", "QC", "ON", "BC", "AB", "MB", "SK",
        "NB", "NS", "PE", "NL", "YT", "NU", "HL", "PC", "SC", "HC", "FC", "CF", "ED", "EDS",
        "SUPRA", "INFRA", "IBID", "ID", "EN", "FR", "CC", "SCA",
    ];
    let stripped = crate::text::without_article(raw.trim()).trim();
    let head = [" Act", " Code", " Law", " Rules", " Order", " Regulation", " Statute", " Ordinance"]
        .iter().find_map(|s| stripped.strip_suffix(s)).unwrap_or(stripped).trim();
    if !(2..=10).contains(&head.len())
        || !head.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
        || head.bytes().filter(u8::is_ascii_uppercase).count() < 2
        || SKIP.contains(&head) || head.bytes().all(|b| matches!(b, b'I' | b'V' | b'X'))
    { return false; }
    let mut initials = title.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.as_bytes().first());
    head.bytes().filter(u8::is_ascii_uppercase).all(|l| initials.any(|i| i.eq_ignore_ascii_case(&l)))
}

fn style_parenthetical_short_name(style: &str) -> Option<String> {
    let inner = metadata::trailing_paren_inner(style.trim_end())?.trim();
    if let Some(defined) = metadata::defined_short_form(inner) { return Some(defined.to_owned()); }
    let rest = inner.strip_prefix("The ")?;
    (rest.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && inner.split_whitespace().count() >= 2 && inner.len() <= 60
        && !matches!(inner, "The King" | "The Queen" | "The Crown")).then(|| inner.to_owned())
}

fn back_citation(text: &str, core: &Hit, back: &BackReference, previous_end: usize, limit: usize) -> Citation {
    let inline_reference = INLINE_REFERENCE.find_screened(&text[core.clone()]).map(|m| crate::InlineReference {
        span: span(text, core.start + m.start()..core.start + m.end()),
        note: INLINE_NOTE.captures_screened(m.as_str()).and_then(|c| c.name("note")?.as_str().parse().ok()),
    });
    let mut tail = metadata::tail(text, core.end, limit, TailRules {
        core_end: inline_reference.as_ref().map(|r| r.span.end),
        oscola: back.oscola || back.form == Form::Ibid,
        bare_page: true,
        ..TailRules::default()
    });
    let mut citation = blank_citation(text, back.form, Authority::Unknown, core.clone(), "reference_grammar");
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

/// Every core in document order: full anchors, back references, then bare section symbols.
fn cores(text: &str, options: &Options, scopes: &[usize], enrich: bool) -> Vec<Core> {
    let Some(notes) = &options.notes else { return cores_in(text, options, scopes, enrich); };
    let mut boundaries: Vec<_> = notes.iter().flat_map(|n| [n.start, n.end]).chain([0, text.len()]).collect();
    boundaries.sort_unstable();
    boundaries.dedup();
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
    if !enrich { return cores; }
    let taken = CitationRanges::new(cores.iter().map(|c| c.span().clone()));
    cores.extend(crate::prof::measure(&crate::prof::BACK_REFS_NS, || back_reference_cores(text, &taken)));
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

pub(crate) fn discover(text: &str, options: &Options, enrich: bool) -> (Vec<Citation>, Vec<crate::NoteRange>) {
    let mut scopes: Vec<_> = options.notes.iter().flatten().flat_map(|n| [n.start, n.end]).collect();
    scopes.sort_unstable();
    let mut cores = cores(text, options, &scopes, enrich);
    if cores.is_empty() {
        let mut refs = if enrich {
            case_name_references(text, &[], options.early_references, options.units.as_deref(), options.detection_tier)
        } else { Vec::new() };
        finalize_citations(text, &mut refs);
        return (refs, Vec::new());
    }
    let inferred_notes = if options.notes.is_none() && enrich {
        let refs: Vec<_> = cores.iter().filter_map(|c| match c { Core::Back(s, b) => Some((s.start, b.note?)), _ => None }).collect();
        legal_structure::citation_note_ranges(text, &refs)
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
                || (lead.trim().is_empty() && numbered_initials_match(&text[prior.clone()], body)))
        });
        if def == Some(true) { return false; }
        previous = Some(cur.clone());
        true
    });
    let (mut citations, mut floors, mut previous_end) = (Vec::with_capacity(cores.len()), Vec::with_capacity(cores.len()), 0);
    crate::prof::measure(&crate::prof::DISCOVER_LOOP_NS, || {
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
                    && work.span.start <= scope_end
                    && forms::has_closing_quote_before(&text[..work.span.start])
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
                                && matches!(w.next().unwrap_or(""), "As" | "It" | "We" | "They" | "This" | "That" | "These" | "Those" | "There" | "Here")
                                && w.next().is_some_and(|x| x.starts_with(char::is_lowercase))
                        });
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
                    let mut c = blank_citation(text, Form::Unknown, Authority::Unknown, sp, "section_symbol");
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
    });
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
    if enrich {
        citations.extend(crate::prof::measure(&crate::prof::CASE_NAME_REFS_NS, || {
            case_name_references(text, &citations, options.early_references, options.units.as_deref(), options.detection_tier)
        }));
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
                else if c.name("forward").is_some() { NoteDirection::Forward }
                else { NoteDirection::Unspecified };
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

fn name_charter(citation: &mut Citation) {
    if citation.form != Form::Full || !citation.authority.is_legislation() || citation.fields.instrument_title.is_some() { return; }
    let title = citation.style.as_ref().map_or(citation.span.text.as_str(), |s| s.text.as_str());
    let parts = title.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    let eq_words = |exp: &[&str]| parts.clone().count() == exp.len() && parts.clone().zip(exp).all(|(a, b)| a.eq_ignore_ascii_case(b));
    let french = if eq_words(&["constitution", "act", "1982"]) { false }
        else if eq_words(&["loi", "constitutionnelle", "de", "1982"]) { true }
        else { return };
    let charter = |loc: &str| loc[..loc.bytes().take_while(u8::is_ascii_digit).count()].parse::<u32>().ok().is_some_and(|s| (1..=34).contains(&s));
    let mut sections = citation.pinpoints.iter().filter(|p| matches!(p.kind, PinpointKind::Section | PinpointKind::Subsection | PinpointKind::Article));
    let named = if sections.clone().next().is_none() {
        citation.explicit_short_name.as_deref().is_some_and(|s| matches!(s, "Charter" | "Charte"))
    } else {
        sections.all(|p| charter(&p.first) && p.last.as_deref().is_none_or(charter))
    };
    if named {
        citation.fields.instrument_title = Some(if french { "Charte canadienne des droits et libertés" }
            else { "Canadian Charter of Rights and Freedoms" }.to_owned());
    }
}

pub(crate) fn filter_citations(citations: Vec<Citation>) -> Vec<Citation> {
    let extent = |c: &Citation, full| { let s = if full { &c.full_span } else { &c.span }; (s.start, s.end) };
    let has_reason = |c: &Citation, t: &str| c.reasons.iter().any(|r| r == t);
    let parse_u64 = |o: &Option<String>| o.as_deref().and_then(|s| s.parse::<u64>().ok());
    let (mut by_span, mut ordered) = (std::collections::HashMap::new(), Vec::new());
    for citation in citations {
        let next = ordered.len();
        let idx = *by_span.entry(extent(&citation, false)).or_insert(next);
        if idx == next { ordered.push(citation); } else { ordered[idx] = citation; }
    }
    ordered.sort_by_key(|c| extent(c, true));
    let mut filtered: Vec<Citation> = Vec::new();
    for citation in ordered {
        let core = citation.span.text.as_str();
        let wrapped_ok = has_reason(&citation, "court_file_grammar")
            || (citation.authority.is_legislation() && citation.fields.number.is_some())
            || (citation.authority == Authority::CourtRule && citation.style.is_some() && !citation.pinpoints.is_empty())
            || (citation.authority == Authority::Journal && citation.fields.url.is_some());
        if core.contains("....") || citation.full_span.text.contains("....")
            || (crate::text::has_blank_line(core) && !wrapped_ok)
            || [" RAM 1500", " RAM 2500", " RAM 3500"].iter().any(|m| core.contains(m))
            || (has_reason(&citation, "court_rules_grammar")
                && ["Making Rule", "Taking Rule", "Giving Rule", "Using Rule"].iter().any(|p| core.starts_with(p)))
        { continue; }
        if citation.form == Form::Full && citation.format == Some(crate::model::Format::Reporter) {
            let rep = citation.fields.reporter.as_deref();
            let rep_letters = rep.map_or(0, |r| r.chars().filter(char::is_ascii_alphabetic).count());
            let short_bad = (1..=3).contains(&rep_letters)
                && !rep.is_some_and(|r| {
                    r.eq_ignore_ascii_case("BPR")
                        || r.eq_ignore_ascii_case("WL")
                        || r.eq_ignore_ascii_case("JOL")
                })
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
        let page_start = id_end + text[id_end..].bytes().take_while(|&b| matches!(b, b' ' | b'\t')).count();
        let page_end = page_start + text[page_start..].bytes().take_while(u8::is_ascii_digit).count();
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
                        .or(c.short_name.as_deref()).and_then(leading_party).as_ref() == Some(pk)))
        });
        let form = if let Some(earlier) = earlier {
            if let (Ok(pin), Some(Ok(head))) = (page.parse::<u64>(), earlier.fields.page.as_deref().map(str::parse::<u64>)) {
                if pin < head { if let Some(ep) = &earlier.fields.page { page = ep.clone(); } }
            }
            Form::Short
        } else { Form::Full };
        let mut citation = blank_citation(text, form, Authority::Case, span_range.clone(), "ditto_reporter_id");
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

/// Walk backwards across up to `max_words` whitespace-delimited title words (and optional
/// inline `(Tag)` groups) before an anchor, returning the byte offset inside `before` where
/// the title opens (`before.len()` when nothing qualifies).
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
            while pos > 0 && matches!(bytes[pos - 1], b' ' | b'\t') { pos -= 1; }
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
        while pos > 0 && matches!(bytes[pos - 1], b' ' | b'\t') { pos -= 1; }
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
