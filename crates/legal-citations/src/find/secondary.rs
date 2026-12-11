//! Secondary citation discovery (statutes, journal articles, books, treaties, URLs, and database forms).

use super::{
    case_style_start_above, matched_style_above, statute_style_start_above, work_style_start_above,
    Anchor, CaseFloors, Hit, StyledFloors, ACCESS_DATE, AUTHORED_WORK, CHARTER, JOURNAL_ARTICLE,
    JOURNAL_PATTERN, LINK_LEAD, ONLINE_SOURCE, QUOTED_WORK, SECONDARY_SCREEN,
};
use crate::metadata;
use crate::model::Authority;
use crate::prefilter::{backtracking, linear};
use crate::text::javascript_whitespace;
use crate::CitationStyle;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use std::cell::OnceCell;
use std::sync::{LazyLock, OnceLock};

/// Fast DFA + O(1) 60-byte tail check replacing the 60-char Unicode regex for statute suffix anchors.
fn find_statute_suffix_anchors(value: &str) -> Vec<Hit> {
    static STATUTE_WORDS: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
        aho_corasick::AhoCorasick::builder()
            .kind(Some(aho_corasick::AhoCorasickKind::DFA))
            .match_kind(aho_corasick::MatchKind::LeftmostLongest)
            .build([
                "Acts", "Act", "Codes", "Code", "Regulations", "Regulation", "Rules",
                "Bill", "Ordinance", "Measure", "Order", "Convention", "Treaty",
                "Charter", "Protocol", "Sanhita", "Adhiniyam",
            ])
            .expect("statute words dfa")
    });
    let bytes = value.as_bytes();
    let mut hits = Vec::new();
    for m in STATUTE_WORDS.find_iter(value) {
        let s = m.start();
        let e = m.end();
        // ASCII word boundary on both sides
        if s > 0 && (bytes[s - 1].is_ascii_alphanumeric() || bytes[s - 1] == b'_') {
            continue;
        }
        if e < bytes.len() && (bytes[e].is_ascii_alphanumeric() || bytes[e] == b'_') {
            continue;
        }
        // Check within 68 bytes (same line) for a 4-digit year `(16..20)dd`, `[A-Z`, or `(A-Z`.
        let max_end = (e + 68).min(bytes.len());
        let line_end = bytes[e..max_end].iter().position(|&b| b == b'\n').map_or(max_end, |n| e + n);
        let tail = &bytes[e..line_end];
        let mut found_end = None;
        let mut k = 0usize;
        while k < tail.len() {
            let b = tail[k];
            if (b == b'1' || b == b'2') && k + 4 <= tail.len() {
                if ((b == b'1' && (b'6'..=b'9').contains(&tail[k + 1]))
                    || (b == b'2' && tail[k + 1] == b'0'))
                    && tail[k + 2].is_ascii_digit()
                    && tail[k + 3].is_ascii_digit()
                {
                    found_end = Some(e + k + 4);
                    break;
                }
            } else if (b == b'[' || b == b'(')
                && tail.get(k + 1).is_some_and(u8::is_ascii_uppercase)
            {
                let close_end = if b == b'(' {
                    tail[k + 1..].iter().position(|&c| c == b')').map(|p| e + k + 2 + p)
                } else {
                    Some(e + k + 2)
                };
                if let Some(ce) = close_end {
                    found_end = Some(ce);
                    break;
                }
            }
            k += 1;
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

/// A citation form no reporter, journal or imprint the primary grammars read carries, as its corpus entry describes it
/// ([`legal_grammar::SourceForm`]): the authority it cites, the reason it gives and the guides that prescribe it (every
/// guide's form where it names none). Its grammar is compiled, in the dialect its entry gives, the first time a text it
/// can match is read, and only for a reading of a guide that prescribes it.
struct SecondaryForm {
    id: &'static str,
    authority: Authority,
    reason: &'static str,
    guides: Vec<CitationStyle>,
    linear: bool,
    relaxed: bool,
    prefix: legal_grammar::PrefixGuard,
    grammar: OnceLock<Grammar>,
}

enum Grammar {
    Linear(CompiledEcmascriptGrammar),
    Backtracking(CompiledGrammar),
}

impl SecondaryForm {
    fn grammar(&self) -> &Grammar {
        self.grammar.get_or_init(|| {
            if self.linear {
                Grammar::Linear(linear(self.id))
            } else if let Ok(re) = legal_grammar::compile_ecmascript_table_entry(self.id) {
                Grammar::Linear(re)
            } else {
                Grammar::Backtracking(backtracking(self.id))
            }
        })
    }

    /// Each match in `text`, with the named groups it reads where `groups` asks for them.
    /// Uses fast lazy-DFA `find_iter` across the full text and only runs `captures` on matched slices.
    fn matches(&self, text: &str, groups: bool) -> Vec<(Hit, Vec<(&str, Hit)>)> {
        match self.grammar() {
            Grammar::Linear(grammar) if !groups => grammar.find_iter(text).map(|found| (found.range(), Vec::new())).collect(),
            Grammar::Linear(grammar) => grammar.find_iter(text).map(|found| {
                let range = found.range();
                let mut named = Vec::new();
                if let Some(captures) = grammar.captures(&text[range.clone()]) {
                    for name in grammar.capture_names().flatten() {
                        if let Some(group) = captures.name(name) {
                            named.push((name, range.start + group.start()..range.start + group.end()));
                        }
                    }
                }
                (range, named)
            }).collect(),
            Grammar::Backtracking(grammar) if !groups => grammar.find_iter(text).flatten().map(|found| (found.range(), Vec::new())).collect(),
            Grammar::Backtracking(grammar) => grammar.captures_iter(text).flatten().map(|captures| (captures.get(0).unwrap().range(),
                grammar.capture_names().flatten().filter_map(|name| captures.name(name).map(|group| (name, group.range()))).collect()))
                .collect(),
        }
    }
}

pub(super) fn secondary_screen_ids() -> Vec<(&'static str, crate::prefilter::Dialect)> {
    SECONDARY_FORMS
        .iter()
        .map(|form| {
            (
                form.id,
                if form.linear {
                    crate::prefilter::Dialect::Linear
                } else {
                    crate::prefilter::Dialect::Backtracking
                },
            )
        })
        .collect()
}

static SECONDARY_FORMS: LazyLock<Vec<SecondaryForm>> = LazyLock::new(|| {
    fn named<T: serde::de::DeserializeOwned>(name: &str) -> T {
        serde_json::from_value(name.into()).unwrap_or_else(|error| panic!("secondary form {name}: {error}"))
    }
    legal_grammar::load_tables().expect("grammar corpus").values().filter_map(|table| {
        let form = table.entry.source.as_ref()?;
        Some(SecondaryForm {
            id: &table.entry.id, authority: named(&form.authority), reason: &form.reason,
            guides: form.guides.iter().map(|guide| named(guide)).collect(),
            linear: form.linear, relaxed: form.relaxed, prefix: form.prefix, grammar: OnceLock::new(),
        })
    }).collect()
});

/// A secondary form's static reason, authority, relaxed flag, and linear grammar (when linear).
pub(crate) fn secondary_form(reason: &str) -> Option<(&'static str, Authority, bool, Option<&'static CompiledEcmascriptGrammar>)> {
    let form = SECONDARY_FORMS.iter().find(|form| form.reason == reason)?;
    let linear = form.linear.then(|| match form.grammar() {
        Grammar::Linear(grammar) => grammar,
        Grammar::Backtracking(_) => unreachable!(),
    });
    Some((form.reason, form.authority, form.relaxed, linear))
}

/// A linear secondary form's grammar, which classification reads cores by too.
pub(crate) fn linear_form(id: &str) -> &'static CompiledEcmascriptGrammar {
    match SECONDARY_FORMS.iter().find(|form| form.id == id).unwrap_or_else(|| panic!("no secondary form {id}")).grammar() {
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
    let characters = trimmed.chars().collect::<Vec<_>>();
    let postal = characters.windows(7).any(|code| code[0].is_ascii_uppercase() && code[1].is_ascii_digit()
        && code[2].is_ascii_uppercase() && code[3] == ' ' && code[4].is_ascii_digit()
        && code[5].is_ascii_uppercase() && code[6].is_ascii_digit());
    if postal || trimmed.split_whitespace().collect::<Vec<_>>().windows(2)
        .any(|pair| pair[0] == "Suite" && pair[1].starts_with(|c: char| c.is_ascii_digit())) { return true; }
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

/// Whether a number is a year of the twentieth or twenty-first century as written ("1987", "2021").
pub(super) fn modern_year(number: &str) -> bool {
    number.len() == 4 && (number.starts_with("19") || number.starts_with("20")) && number.bytes().all(|byte| byte.is_ascii_digit())
}

fn has_closing_quote_before(before: &str) -> bool {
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
        if !s.starts_with(|c: char| matches!(c, ' ' | '\t' | '\u{00a0}')) { return false; }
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

/// Merge sorted-or-unsorted windows and run `form.matches` once per merged window.
fn run_windowed(
    value: &str,
    form: &SecondaryForm,
    mut windows: Vec<Hit>,
    groups: bool,
    keep: &impl Fn(&Hit, &[(&str, Hit)]) -> bool,
) -> Vec<Hit> {
    if windows.is_empty() {
        return Vec::new();
    }
    windows.sort_by_key(|w| w.start);
    let mut merged: Vec<Hit> = Vec::with_capacity(windows.len());
    for w in windows {
        if let Some(last) = merged.last_mut() {
            if w.start <= last.end {
                last.end = last.end.max(w.end);
                continue;
            }
        }
        merged.push(w);
    }
    let mut out = Vec::new();
    for w in merged {
        for (mut hit, mut gs) in form.matches(&value[w.start..w.end], groups) {
            hit.start += w.start;
            hit.end += w.start;
            for (_, g) in &mut gs {
                g.start += w.start;
                g.end += w.start;
            }
            if keep(&hit, &gs) {
                out.push(hit);
            }
        }
    }
    out
}

#[inline]
fn char_window(value: &str, start: usize, end: usize, pre: usize, post: usize) -> Hit {
    let w_start = crate::text::window_start(value, start, pre);
    let mut w_end = (end + post).min(value.len());
    while w_end < value.len() && !value.is_char_boundary(w_end) {
        w_end += 1;
    }
    w_start..w_end
}

/// First references to the authorities that never carry a reporter: statutes
/// and regulations, journal articles, monographs and edited collections,
/// parliamentary papers, treaties, database identifiers and online-only sources.
pub(super) fn secondary_hits(
    value: &str,
    primary: &[Hit],
    family: &dyn Fn(&Hit) -> Family,
    styles: Option<&[CitationStyle]>,
    include_relaxed: bool,
    jurisdictions: Option<&[String]>,
    tier: crate::SplitTier,
) -> Vec<Anchor> {
    let mut found = Vec::new();
    let floors = CaseFloors::new(value);
    let styled = StyledFloors::new(value);
    // A secondary form that begins inside a report or neutral citation misreads that citation and its date ("2030 BCCA
    // 431 (2032)" is no news item), but an article holds one ("(2023) 57:3 RJT 487"), and so do a treaty series block
    // and a gazette page the year and capitals they open with ("1991 GOQ 2, 1447"). The case citations the primary
    // grammars read, by start, with the furthest end one up to each reaches.
    let cases = OnceCell::new();
    let case_ranges = || -> &(Vec<usize>, Vec<usize>) {
        cases.get_or_init(|| {
            let mut cases: Vec<&Hit> = primary.iter().filter(|core| family(core).0 == Authority::Case).collect();
            cases.sort_by_key(|core| core.start);
            let mut furthest = 0;
            let reach: Vec<usize> = cases.iter().map(|core| { furthest = furthest.max(core.end); furthest }).collect();
            (cases.iter().map(|core| core.start).collect::<Vec<_>>(), reach)
        })
    };
    let in_case = |at: usize| {
        let (starts, reach) = case_ranges();
        let before = starts.partition_point(|&start| start <= at);
        before > 0 && reach[before - 1] > at
    };
    let overlaps_case = |span_start: usize, span_end: usize| {
        let (starts, reach) = case_ranges();
        let before = starts.partition_point(|&start| start < span_end);
        before > 0 && reach[before - 1] > span_start
    };
    let has_work_prefix = |start: usize, allow_authored: bool, allow_quoted: bool| -> bool {
        let floor = styled.floor(start);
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
        let style_start = if from_quoted {
            work_start
        } else {
            work_style_start_above(value, start, floor)
        };
        value[style_start..start].chars().filter(|c| c.is_alphabetic()).count() >= 2
    };
    let allows_form_jur = |id: &str| -> bool {
        let Some(jurs) = jurisdictions else { return true };
        let has = |code: &str| {
            jurs.iter()
                .any(|j| j == code || j.strip_prefix(code).is_some_and(|r| r.starts_with('-')))
        };
        if id.starts_with("cite.ca.") { return has("ca"); }
        if id.starts_with("cite.us.") || id.starts_with("cite.foreign.us-") { return has("us"); }
        if id.starts_with("cite.in.") { return has("in"); }
        if id.starts_with("cite.za.") { return has("za"); }
        if id.starts_with("cite.ng.") { return has("ng"); }
        if id.starts_with("cite.ph.") { return has("ph"); }
        if id.starts_with("cite.my.") { return has("my"); }
        if id.starts_with("cite.sg.") { return has("sg"); }
        if id.starts_with("cite.hk.") { return has("hk"); }
        if id.starts_with("cite.au.") { return has("au"); }
        if id.starts_with("cite.nz.") { return has("nz"); }
        if id.starts_with("cite.ie.") { return has("ie"); }
        if id.starts_with("cite.uk.") || id == "cite.foreign.uk-instrument" { return has("uk"); }
        if id.starts_with("cite.ke.") { return has("ke"); }
        if id.starts_with("cite.carib.") { return has("carib"); }
        if id == "cite.docket.ng-sg-hk" { return has("ng") || has("sg") || has("hk"); }
        if id == "cite.docket.nz-in-za" { return has("nz") || has("in") || has("za"); }
        if id.starts_with("cite.eu.") || id.starts_with("cite.foreign.eu-") {
            return has("uk") || has("ie") || has("int") || has("eu");
        }
        if matches!(
            id,
            "cite.foreign.french-parliament"
                | "cite.foreign.french-instrument"
                | "cite.secondary.jurisclasseur"
                | "cite.foreign.civil-court"
        ) {
            return has("ca") || has("fr") || has("int");
        }
        true
    };
    let statute_suffix_hits: OnceCell<Vec<Hit>> = OnceCell::new();
    let allows_form_tier = |reason: &str| -> bool {
        if tier == crate::SplitTier::Safest && reason == "book_grammar" {
            return false;
        }
        if !matches!(tier, crate::SplitTier::Safest | crate::SplitTier::Safe) {
            return true;
        }
        !matches!(
            reason,
            "court_file_grammar"
                | "commonwealth_docket_grammar"
                | "ke_case_grammar"
                | "in_writ_grammar"
                | "database_grammar"
                | "online_grammar"
                | "report_grammar"
                | "encyclopedia_grammar"
                | "paper_grammar"
                | "parliamentary_grammar"
                | "constitution_name_grammar"
                | "law_commission_grammar"
                | "foreign_court_grammar"
                | "news_grammar"
        )
    };
    let needed: Vec<bool> = SECONDARY_FORMS
        .iter()
        .map(|form| {
            (!form.relaxed || include_relaxed)
                && allows_form_jur(form.id)
                && allows_form_tier(form.reason)
                && (form.guides.is_empty()
                    || styles.is_none_or(|styles| styles.iter().any(|style| form.guides.contains(style))))
        })
        .collect();
    static SEC_PROF: OnceLock<bool> = OnceLock::new();
    let sec_prof = *SEC_PROF.get_or_init(|| std::env::var_os("LEGALPDF_SECONDARY_TIMING").is_some());
    let t_screen = sec_prof.then(std::time::Instant::now);
    let present = SECONDARY_SCREEN.present_for(value, &needed);
    if let Some(t0) = t_screen {
        crate::prof::record_secondary("screen.present_for", t0.elapsed().as_nanos() as u64);
    }
    for (_, form) in SECONDARY_FORMS.iter().enumerate().filter(|(slot, _)| present[*slot]) {
        let t_form = sec_prof.then(std::time::Instant::now);
        let reason = form.reason;
        // What a form's own words leave unread: each filter is pure, so each is asked where its form is found.
        let keep = |hit: &Hit, groups: &[(&str, Hit)]| {
            let (start, matched) = (hit.start, &value[hit.clone()]);
            let read = |name: &str| groups.iter().any(|(group, _)| *group == name);
            let reason_ok = match reason {
                // A year and capitals cite a decision only where they are a registered court's.
                "unreported_grammar" => case_style_start_above(value, start, floors.paragraph_floor(start)) != start
                    && (form.id != "cite.neutral.numberless" || crate::classify::read(matched, reason).is_some()),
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
                        let pre_window = &value[crate::text::window_start(value, start, 120)..start];
                        !looks_like_court_date_imprint(matched, pre_window) && {
                            let allow_quoted = ["publisher_imprint", "collection_year", "city_comma_imprint", "bare_ed_imprint", "bb_book_imprint", "year_press_imprint"]
                                .into_iter().any(read);
                            has_work_prefix(start, true, allow_quoted)
                        }
                    }),
                // The Charter's name before its enacting instrument styles that citation; it is no other.
                "constitution_name_grammar" => !CHARTER.captures_all(&value[start..]).flatten().next().is_some_and(|captures|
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
            reason_ok && match form.prefix {
                legal_grammar::PrefixGuard::None => true,
                legal_grammar::PrefixGuard::Authored => has_work_prefix(start, true, false),
                legal_grammar::PrefixGuard::Quoted => has_work_prefix(start, false, true),
                legal_grammar::PrefixGuard::Work => has_work_prefix(start, true, true),
            }
        };
        if form.id == "cite.secondary.dictionary" {
            static DICT_PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                aho_corasick::AhoCorasick::builder()
                    .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                    .build(["Dictionary", "Dictionnaire", "Lexicon"])
                    .expect("dictionary prefilter")
            });
            if !DICT_PRE.is_match(value) {
                continue;
            }
        }
        if form.id == "cite.secondary.coursepack" {
            static COURSE_PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                aho_corasick::AhoCorasick::builder()
                    .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                    .build(["Coursepack", "coursepack", "Faculty", "Facult"])
                    .expect("coursepack prefilter")
            });
            if !COURSE_PRE.is_match(value) {
                continue;
            }
        }
        if form.id == "cite.secondary.manuscript" {
            static MS_PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                aho_corasick::AhoCorasick::builder()
                    .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                    .build(["forthcoming", "Forthcoming", "unpublished", "Unpublished"])
                    .expect("manuscript prefilter")
            });
            if !MS_PRE.is_match(value) {
                continue;
            }
        }
        if form.id == "cite.secondary.encyclopedia" {
            static ENCYC_PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                aho_corasick::AhoCorasick::builder()
                    .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                    .build(["Canadian Encyclopedic Digest", "CED", "Halsbury"])
                    .expect("encyclopedia prefilter")
            });
            if !ENCYC_PRE.is_match(value) {
                continue;
            }
        }
        if form.id == "cite.parliamentary.record" {
            static PARL_REC_PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                aho_corasick::AhoCorasick::builder()
                    .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                    .build([
                        "Journals", "Order Paper", "Notice Paper", "Feuilleton",
                        "Votes and Proceedings", "s-verbaux", "Sessional Paper",
                        "Official Report of Debates", "Journal des",
                    ])
                    .expect("parliamentary record prefilter")
            });
            if !PARL_REC_PRE.is_match(value) {
                continue;
            }
        }
        if form.id == "cite.parliamentary.commonwealth" {
            static PARL_CW_PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                aho_corasick::AhoCorasick::builder()
                    .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                    .build([
                        "HC ", "HL ", "Parliamentary Debates", "NZPD",
                        "(Cm ", "(Cmnd ", "(Cmd ", "(Cd ",
                    ])
                    .expect("commonwealth parliamentary prefilter")
            });
            if !PARL_CW_PRE.is_match(value) {
                continue;
            }
        }
        if form.id == "cite.foreign.commonwealth-parliament" {
            static CW_PARL_PRE: LazyLock<regex::Regex> = LazyLock::new(|| {
                regex::Regex::new(
                    r"(?-u:\b)(?:Parliamentary\s+Debates|Hansard|Parl(?:iamentary)?\s+Paper\s+No|H[CL]\s+Deb|Ministerial\s+Document\s+Service|B\d{1,3}-(?:1[6-9]|20)\d{2}\b)"
                )
                .expect("foreign cw parliament prefilter")
            });
            if !CW_PARL_PRE.is_match(value) {
                continue;
            }
        }
        if form.id == "cite.secondary.intellectual-property" {
            static IP_PRE: LazyLock<regex::Regex> = LazyLock::new(|| {
                regex::Regex::new(
                    r"(?-u:\b)(?:Patent\s+|(?:Can|USA|US|UK|EU)\s+(?:No\s+)?(?:TMA)?\d{5}|USA\s+[A-Za-z]{2,4}\d{6})"
                )
                .expect("ip prefilter")
            });
            if !IP_PRE.is_match(value) {
                continue;
            }
        }
        if form.id == "cite.secondary.report" {
            static SEC_REP_PRE: LazyLock<regex::Regex> = LazyLock::new(|| {
                regex::Regex::new(
                    r#"(?-u:\b)(?:Report\s+\(|Project\s+No\s+\d|Gazette\s+(?:1[6-9]|20)\d{2}|Hansard,)|[”"],\s*(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)"#
                )
                .expect("secondary report prefilter")
            });
            if !SEC_REP_PRE.is_match(value) {
                continue;
            }
        }
        if form.id == "cite.foreign.french-instrument" {
            static FR_INST_PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                aho_corasick::AhoCorasick::builder()
                    .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                    .build(["Loi ", "Ordonnance ", "cret ", "Arr"])
                    .expect("french instrument prefilter")
            });
            if !FR_INST_PRE.is_match(value) {
                continue;
            }
        }
        if form.id == "cite.secondary.paper"
            && ![
                "Working Paper", "Working paper", "Research Paper", "Research paper",
                "Discussion Paper", "Discussion paper", "Occasional Paper", "Occasional paper",
                "Issues Brief", "Issues brief", "Policy Brief", "Policy brief", "Staff Study",
                "delivered at", "delivered to", "delivered for", "delivered before",
                "presented at", "presented to", "presented for", "presented before",
                "given at", "given to", "given for", "given before",
                "prepared at", "prepared to", "prepared for", "prepared before",
            ]
                .iter()
                .any(|needle| value.contains(needle))
        {
            continue;
        }
        let hits: Vec<Hit> = match form.id {
            // The Charter's enacting instrument is its core; the title before it styles it. Without its title or "Part I
            // of", the instrument is the Constitution Act, 1982 or the Canada Act 1982 itself, not the Charter.
            "cite.ca.charter" => CHARTER.captures_all(value).flatten()
                .filter(|captures| captures.name("title").is_some() || captures.name("source")
                    .is_some_and(|source| source.as_str().starts_with("Part") || source.as_str().starts_with("partie")))
                .filter_map(|captures| captures.name("source").map(|source| source.range())).collect(),
            "cite.journal.article" => {
                // Every branch of `cite.journal.article` opens with either:
                // (a) `(` followed within 20 bytes by a 4-digit year `(16|17|18|19|20)dd`,
                // (b) a closing quote (`"`, `”`, `»`) followed by optional `,` + space + ASCII digit, or
                // (c) Vancouver `. (19|20)dd ... ;` with digits after `;`.
                // Jump straight to triggers via a tiny static DFA instead of scanning byte-by-byte.
                static JOURNAL_TRIG: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                    aho_corasick::AhoCorasick::builder()
                        .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                        .build(["(", "\"", "\u{201d}", "\u{00bb}", ". 19", ". 20"])
                        .expect("journal article triggers")
                });
                let bytes = value.as_bytes();
                let mut windows: Vec<Hit> = Vec::new();
                let is_year4 = |slice: &[u8]| -> bool {
                    slice.len() >= 4
                        && ((slice[0] == b'1' && (b'6'..=b'9').contains(&slice[1]))
                            || (slice[0] == b'2' && slice[1] == b'0'))
                        && slice[2].is_ascii_digit()
                        && slice[3].is_ascii_digit()
                };
                for m in JOURNAL_TRIG.find_iter(value) {
                    let i = m.start();
                    match m.pattern().as_usize() {
                        0 => {
                            let probe_end = (i + 24).min(bytes.len());
                            if bytes[i + 1..probe_end].windows(4).any(is_year4) {
                                let mut w_end = (i + 220).min(bytes.len());
                                while w_end < bytes.len() && !value.is_char_boundary(w_end) {
                                    w_end += 1;
                                }
                                if let Some(nl) = value[i..w_end].find('\n') {
                                    w_end = i + nl;
                                }
                                windows.push(i..w_end);
                            }
                        }
                        1..=3 => {
                            let after = m.end();
                            let mut k = after;
                            if bytes.get(k) == Some(&b',') {
                                k += 1;
                            }
                            if bytes.get(k).is_some_and(|c| *c == b' ' || *c == b'\t') {
                                k += 1;
                                if bytes.get(k).is_some_and(u8::is_ascii_digit) {
                                    let mut w_end = (after + 220).min(bytes.len());
                                    while w_end < bytes.len() && !value.is_char_boundary(w_end) {
                                        w_end += 1;
                                    }
                                    if let Some(nl) = value[after..w_end].find('\n') {
                                        w_end = after + nl;
                                    }
                                    windows.push(i..w_end);
                                }
                            }
                        }
                        _ => {
                            let y_start = i + 2;
                            if y_start + 4 <= bytes.len()
                                && bytes[y_start + 2].is_ascii_digit()
                                && bytes[y_start + 3].is_ascii_digit()
                            {
                                let semi_end = (y_start + 36).min(bytes.len());
                                if bytes[y_start + 4..semi_end].contains(&b';') {
                                    let line_start = value[..i].rfind('\n').map_or(0, |n| n + 1);
                                    let mut w_start = crate::text::window_start(value, i, 120).max(line_start);
                                    while w_start > line_start && !value.is_char_boundary(w_start) {
                                        w_start -= 1;
                                    }
                                    let mut w_end = (semi_end + 48).min(bytes.len());
                                    while w_end < bytes.len() && !value.is_char_boundary(w_end) {
                                        w_end += 1;
                                    }
                                    if let Some(nl) = value[i..w_end].find('\n') {
                                        w_end = i + nl;
                                    }
                                    windows.push(w_start..w_end);
                                }
                            }
                        }
                    }
                }
                windows.sort_by_key(|w| w.start);
                let mut merged: Vec<Hit> = Vec::with_capacity(windows.len());
                for w in windows {
                    if let Some(last) = merged.last_mut() {
                        if w.start <= last.end {
                            last.end = last.end.max(w.end);
                            continue;
                        }
                    }
                    merged.push(w);
                }
                let mut out = Vec::new();
                for w in merged {
                    for matched in JOURNAL_ARTICLE.find_all(&value[w.start..w.end]).flatten() {
                        out.push(w.start + matched.start()..w.start + matched.end());
                    }
                }
                out
            }
            // An alternate or archived link written right after another one is that source's, not a source of its own.
            "cite.url" => {
                let mut link_end = None;
                ONLINE_SOURCE.find_all(value).filter_map(|matched| {
                    let link = link_core(value, matched.range());
                    if non_citation_url(&value[link.clone()]) {
                        return None;
                    }
                    let alternate = link_end.is_some_and(|end| alternate_link(value, end, link.start));
                    link_end = Some(link_end_with_closer(value, &link));
                    (!alternate).then_some(link)
                }).collect()
            }
            "cite.secondary.dated" | "cite.secondary.news" | "cite.secondary.periodical" => {
                // All 3 backtracking forms open immediately after a closing quote:
                // - dated:      `["”](?:, | )?\(`
                // - news:       `["”](?:, | )` + `(` within 260 bytes
                // - periodical: `["”’'](?:, | )` + `(` within 260 bytes
                let bytes = value.as_bytes();
                let allow_single = form.id == "cite.secondary.periodical";
                let require_immediate_paren = form.id == "cite.secondary.dated";
                let mut windows: Vec<Hit> = Vec::new();
                let mut i = 0usize;
                while i < bytes.len() {
                    let b = bytes[i];
                    let qlen = if b == b'"' {
                        1
                    } else if b == 0xE2 && bytes.get(i + 1) == Some(&0x80) && bytes.get(i + 2) == Some(&0x9D) {
                        3 // ”
                    } else if allow_single && b == b'\'' {
                        1
                    } else if allow_single
                        && b == 0xE2
                        && bytes.get(i + 1) == Some(&0x80)
                        && bytes.get(i + 2) == Some(&0x99)
                    {
                        3 // ’
                    } else {
                        i += 1;
                        continue;
                    };
                    let after = i + qlen;
                    let matched_lead = if require_immediate_paren {
                        bytes.get(after) == Some(&b'(')
                            || (bytes.get(after) == Some(&b' ') && bytes.get(after + 1) == Some(&b'('))
                            || (bytes.get(after) == Some(&b',')
                                && bytes.get(after + 1) == Some(&b' ')
                                && bytes.get(after + 2) == Some(&b'('))
                    } else {
                        bytes.get(after) == Some(&b' ')
                            || (bytes.get(after) == Some(&b',') && bytes.get(after + 1) == Some(&b' '))
                    };
                    if matched_lead {
                        let mut w_end = (after + 260).min(bytes.len());
                        while w_end < bytes.len() && !value.is_char_boundary(w_end) {
                            w_end += 1;
                        }
                        if require_immediate_paren || bytes[after..w_end].contains(&b'(') {
                            windows.push(i..w_end);
                        }
                    }
                    i += qlen;
                }
                let mut merged: Vec<Hit> = Vec::with_capacity(windows.len());
                for w in windows {
                    if let Some(last) = merged.last_mut() {
                        if w.start <= last.end {
                            last.end = last.end.max(w.end);
                            continue;
                        }
                    }
                    merged.push(w);
                }
                let mut out = Vec::new();
                for w in merged {
                    for (mut hit, mut groups) in form.matches(&value[w.start..w.end], false) {
                        hit.start += w.start;
                        hit.end += w.start;
                        for (_, g) in &mut groups {
                            g.start += w.start;
                            g.end += w.start;
                        }
                        if keep(&hit, &groups) {
                            out.push(hit);
                        }
                    }
                }
                out
            }
            "cite.us.code-section" => {
                // Every match of `cite.us.code-section` contains `§`, `\br\.`, or `(Code|Statutes|Laws) [Ann.] Sec`.
                static US_CODE_ANCHOR: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(
                        r"§|(?-u:\b)r\.|(?-u:\b)(?:Code|Statutes|Laws)(?:\s+Ann\.?)?\s+[Ss]ecs?"
                    )
                    .expect("us code anchor")
                });
                let mut merged: Vec<Hit> = Vec::new();
                for m in US_CODE_ANCHOR.find_iter(value) {
                    let w_start = crate::text::window_start(value, m.start(), 120);
                    let mut w_end = (m.end() + 140).min(value.len());
                    while w_end < value.len() && !value.is_char_boundary(w_end) {
                        w_end += 1;
                    }
                    if let Some(last) = merged.last_mut() {
                        if w_start <= last.end {
                            last.end = last.end.max(w_end);
                            continue;
                        }
                    }
                    merged.push(w_start..w_end);
                }
                let mut out = Vec::new();
                for w in merged {
                    for (mut hit, mut groups) in form.matches(&value[w.start..w.end], false) {
                        hit.start += w.start;
                        hit.end += w.start;
                        for (_, g) in &mut groups {
                            g.start += w.start;
                            g.end += w.start;
                        }
                        if keep(&hit, &groups) {
                            out.push(hit);
                        }
                    }
                }
                out
            }
            "cite.us.court-rule" => {
                // Every branch of `cite.us.court-rule` contains one of these exact rule tokens.
                static US_RULE_ANCHOR: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                    aho_corasick::AhoCorasick::builder()
                        .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                        .build([
                            "R.", "Rule", "MCR", "SDCL", "HRCP", "M.R.C.P.", "N.D.R.Civ.P.",
                            "Pa.R.C.P.",
                        ])
                        .expect("us court rule anchor")
                });
                let mut merged: Vec<Hit> = Vec::new();
                for m in US_RULE_ANCHOR.find_iter(value) {
                    let w_start = crate::text::window_start(value, m.start(), 80);
                    let mut w_end = (m.end() + 120).min(value.len());
                    while w_end < value.len() && !value.is_char_boundary(w_end) {
                        w_end += 1;
                    }
                    if let Some(last) = merged.last_mut() {
                        if w_start <= last.end {
                            last.end = last.end.max(w_end);
                            continue;
                        }
                    }
                    merged.push(w_start..w_end);
                }
                let mut out = Vec::new();
                for w in merged {
                    for (mut hit, mut groups) in form.matches(&value[w.start..w.end], false) {
                        hit.start += w.start;
                        hit.end += w.start;
                        for (_, g) in &mut groups {
                            g.start += w.start;
                            g.end += w.start;
                        }
                        if keep(&hit, &groups) {
                            out.push(hit);
                        }
                    }
                }
                out
            }
            "cite.journal.colon-page" => {
                static COLON_PAGE_ANCHOR: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(r"(?-u)\((?:19|20)\d{2}\)[ \t]*:[ \t]*\d").expect("colon page anchor")
                });
                let mut out = Vec::new();
                let mut prev_end = 0usize;
                for anc in COLON_PAGE_ANCHOR.find_iter(value) {
                    if anc.start() < prev_end {
                        continue;
                    }
                    let line_start = value[..anc.start()].rfind('\n').map_or(0, |n| n + 1);
                    let win_start = crate::text::window_start(value, anc.start(), 140)
                        .max(line_start)
                        .max(prev_end);
                    let mut win_end = (anc.end() + 24).min(value.len());
                    while win_end < value.len() && !value.is_char_boundary(win_end) {
                        win_end += 1;
                    }
                    if let Some(nl) = value[anc.end()..win_end].find('\n') {
                        win_end = anc.end() + nl;
                    }
                    for (mut hit, mut groups) in form.matches(&value[win_start..win_end], false) {
                        hit.start += win_start;
                        hit.end += win_start;
                        for (_, g) in &mut groups {
                            g.start += win_start;
                            g.end += win_start;
                        }
                        if hit.end > prev_end && keep(&hit, &groups) {
                            prev_end = hit.end;
                            out.push(hit);
                        }
                    }
                }
                out
            }
            "cite.database" => {
                static DB_PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                    aho_corasick::AhoCorasick::builder()
                        .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                        .build([
                            "Carswell", "WLNR", "WL ", "WL\t", "LEXIS", "SCC", "JE ", "EYB",
                            "REJB", "AZ-", "MANU/", "ECLI:", "eKLR", "G.R.",
                        ])
                        .expect("database prefilter")
                });
                static DB_QL_NO: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(r"(?-u)\[(?:19|20)\d{2}\][ \t]+[A-Z][A-Z.]{0,8}[ \t]+[Nn]o")
                        .expect("database ql no prefilter")
                });
                let mut windows: Vec<Hit> = DB_PRE
                    .find_iter(value)
                    .map(|m| char_window(value, m.start(), m.end(), 32, 80))
                    .collect();
                windows.extend(
                    DB_QL_NO
                        .find_iter(value)
                        .map(|m| char_window(value, m.start(), m.end(), 16, 48)),
                );
                run_windowed(value, form, windows, false, &keep)
            }
            "cite.case.international" => {
                static INTL_PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                    aho_corasick::AhoCorasick::builder()
                        .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                        .build([
                            "PCIJ", "ICJ", "Inter-Am", "ECHR", "EHRR", "Eur", "IT-", "ICTR-",
                            "ICC-", "SCSL-", "STL-", "ICSID", "GATT", "WTO", "OEA/Ser", "USA-",
                            "CDA-", "MEX-", "ECC-", "BISD", "PCA", "IMT",
                        ])
                        .expect("intl prefilter")
                });
                static INTL_NO_APP: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(r"(?-u)No[ \t]+\d{3,6}/\d{2}[ \t]+\(").expect("intl app no")
                });
                let mut windows: Vec<Hit> = INTL_PRE
                    .find_iter(value)
                    .map(|m| char_window(value, m.start(), m.end(), 64, 160))
                    .collect();
                windows.extend(
                    INTL_NO_APP
                        .find_iter(value)
                        .map(|m| char_window(value, m.start(), m.end(), 48, 120)),
                );
                run_windowed(value, form, windows, false, &keep)
            }
            "cite.subsidiary.commonwealth" => {
                static SUB_PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                    aho_corasick::AhoCorasick::builder()
                        .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                        .build([
                            "P.U.(", "PU(", "P.U(", "PU.(", "G.N.", "GN ", "G.N ", "S.R.O.",
                            "SRO", "L.N.", "LN ", "LFN", "UNGA", "G.A.", "GA ", "C.F.R.", "CFR",
                        ])
                        .expect("subsidiary prefilter")
                });
                let windows: Vec<Hit> = SUB_PRE
                    .find_iter(value)
                    .map(|m| char_window(value, m.start(), m.end(), 48, 96))
                    .collect();
                run_windowed(value, form, windows, false, &keep)
            }
            "cite.case.unreported" => {
                static UNREP_PRE: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(
                        r"(?-u)\(\d{1,2}[ \t]+(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)|\((?:Case[ \t]+)?No\.?[ \t]+|[A-Z]{1,4}-\d{5,8}|Alberta Human Rights Commission"
                    )
                    .expect("unreported prefilter")
                });
                let windows: Vec<Hit> = UNREP_PRE
                    .find_iter(value)
                    .map(|m| char_window(value, m.start(), m.end(), 64, 180))
                    .collect();
                run_windowed(value, form, windows, false, &keep)
            }
            "cite.book.imprint" => {
                static BOOK_TRIG: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
                    aho_corasick::AhoCorasick::builder()
                        .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                        .build([
                            "(", " ed.", " ed,", " ed ", " Ed.", " Ed,", " Ed ",
                            "\ted.", "\ted,", "\ted ", "\tEd.", "\tEd,", "\tEd ",
                        ])
                        .expect("book imprint triggers")
                });
                let bytes = value.as_bytes();
                let mut windows: Vec<Hit> = Vec::new();
                let has_year_or_forthcoming = |s: &[u8]| -> bool {
                    if s.windows(4).any(|w| {
                        ((w[0] == b'1' && (b'6'..=b'9').contains(&w[1])) || (w[0] == b'2' && w[1] == b'0'))
                            && w[2].is_ascii_digit()
                            && w[3].is_ascii_digit()
                    }) {
                        return true;
                    }
                    s.len() >= 11
                        && s.windows(2).any(|w| {
                            (w[0] == b'f' || w[0] == b'F') && (w[1] == b'o' || w[1] == b'O')
                        })
                        && s.windows(11).any(|w| w.eq_ignore_ascii_case(b"forthcoming"))
                };
                let mut skip_until = 0usize;
                for m in BOOK_TRIG.find_iter(value) {
                    let i = m.start();
                    if m.pattern().as_usize() == 0 {
                        if i < skip_until {
                            continue;
                        }
                        let max_end = (i + 320).min(bytes.len());
                        let mut j = i + 1;
                        let mut found_close = None;
                        while j < max_end {
                            let b = bytes[j];
                            if b == b')' {
                                found_close = Some(j + 1);
                                break;
                            }
                            if b == b'\n' || b == b'(' {
                                break;
                            }
                            j += 1;
                        }
                        if let Some(close) = found_close {
                            let inner = &bytes[i + 1..close - 1];
                            if inner.len() >= 6
                                && inner.iter().any(u8::is_ascii_uppercase)
                                && has_year_or_forthcoming(inner)
                                && !looks_like_court_date_imprint(
                                    &value[i..close],
                                    &value[crate::text::window_start(value, i, 120)..i],
                                )
                            {
                                let line_start = value[..i].rfind('\n').map_or(0, |n| n + 1);
                                let mut w_start = crate::text::window_start(value, i, 28).max(line_start);
                                while w_start > line_start && !value.is_char_boundary(w_start) {
                                    w_start -= 1;
                                }
                                let mut w_end = (close + 12).min(bytes.len());
                                while w_end < bytes.len() && !value.is_char_boundary(w_end) {
                                    w_end += 1;
                                }
                                if let Some(nl) = value[close..w_end].find('\n') {
                                    w_end = close + nl;
                                }
                                windows.push(w_start..w_end);
                            }
                            skip_until = close;
                        }
                    } else {
                        let idx = i;
                        let line_start = value[..idx].rfind('\n').map_or(0, |n| n + 1);
                        let mut w_start = crate::text::window_start(value, idx, 16).max(line_start);
                        while w_start > line_start && !value.is_char_boundary(w_start) {
                            w_start -= 1;
                        }
                        let mut w_end = (idx + 120).min(bytes.len());
                        while w_end < bytes.len() && !value.is_char_boundary(w_end) {
                            w_end += 1;
                        }
                        if let Some(nl) = value[idx..w_end].find('\n') {
                            w_end = idx + nl;
                        }
                        if has_year_or_forthcoming(&bytes[idx..w_end]) {
                            windows.push(w_start..w_end);
                        }
                    }
                }
                // Merge overlapping windows and match once per window.
                windows.sort_by_key(|w| w.start);
                let mut merged: Vec<Hit> = Vec::with_capacity(windows.len());
                for w in windows {
                    if let Some(last) = merged.last_mut() {
                        if w.start <= last.end {
                            last.end = last.end.max(w.end);
                            continue;
                        }
                    }
                    merged.push(w);
                }
                let mut out = Vec::new();
                for w in merged {
                    for (mut hit, mut groups) in form.matches(&value[w.start..w.end], true) {
                        hit.start += w.start;
                        hit.end += w.start;
                        for (_, g) in &mut groups {
                            g.start += w.start;
                            g.end += w.start;
                        }
                        if keep(&hit, &groups) {
                            out.push(hit);
                        }
                    }
                }
                out
            }
            "cite.foreign.titled-statute" => {
                // O(1) linear matcher for `<Title> <Act|Measure|Order|Regulations?|Rules|Bill> [Year] (<ForeignJur>) [, [Year,] c. N]`
                // anchored on the shared `STATUTE_SUFFIX_ANCHOR` (avoids 598-char backtracking NFA).
                static FOREIGN_JUR_TAIL: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(
                        r"^(?:Act|Measure|Order|Regulations?|Rules|Bill)(?:\s+\[HL\])?(?:\s+(?:\(No\s+\d+\)\s+)?(?:1[6-9]|20)\d{2})?\s*\((?:UK|U\.K\.|NI|N\s?Ireland|Scot|Wales|Eng|Austl|Cth|Commonwealth|New\s+South\s+Wales|NSW|Victoria|Vic|Queensland|Qld|South\s+Australia|SA|Western\s+Australia|WA|Tasmania|Tas|Northern\s+Territory|NT|ACT|NZ|S\s?Afr|Ire|Ireland|India|HK|Sing|Jam|Ghana|Kenya|Nigeria)\)(?:\s*,\s*(?:(?:1[6-9]|20)\d{2}\s*,\s*)?c\.?\s*\d{1,4})?"
                    ).expect("foreign jur tail")
                });
                let anchors = statute_suffix_hits.get_or_init(|| find_statute_suffix_anchors(value));
                let mut out = Vec::new();
                let mut prev_end = 0usize;
                for anchor in anchors {
                    if anchor.start < prev_end {
                        continue;
                    }
                    let mut win_end = (anchor.end + 48).min(value.len());
                    while win_end < value.len() && !value.is_char_boundary(win_end) {
                        win_end += 1;
                    }
                    win_end = value[anchor.end..win_end]
                        .find('\n')
                        .map_or(win_end, |n| anchor.end + n);
                    let tail_slice = &value[anchor.start..win_end];
                    if !tail_slice
                        .as_bytes()
                        .windows(2)
                        .any(|w| w[0] == b'(' && w[1].is_ascii_uppercase())
                    {
                        continue;
                    }
                    let Some(tm) = FOREIGN_JUR_TAIL.find(tail_slice) else {
                        continue;
                    };
                    let hit_end = anchor.start + tm.end();
                    let line_start = value[..anchor.start].rfind('\n').map_or(0, |n| n + 1);
                    let floor = crate::text::window_start(value, anchor.start, 200)
                        .max(line_start)
                        .max(prev_end);
                    let before = value[floor..anchor.start].trim_end_matches([' ', '\t']);
                    let mut title_start = anchor.start;
                    let mut pos = before.len();
                    let mut words = 0usize;
                    while pos > 0 && words < 15 {
                        if before.as_bytes()[pos - 1] == b')' {
                            if let Some(open) = before[..pos - 1].rfind('(') {
                                let inner = &before[open + 1..pos - 1];
                                if inner.len() <= 40
                                    && !inner.contains('\n')
                                    && (inner.starts_with("No ")
                                        || inner.as_bytes().first().is_some_and(u8::is_ascii_uppercase))
                                {
                                    title_start = floor + open;
                                    pos = open;
                                    words += 1;
                                    while pos > 0 && matches!(before.as_bytes()[pos - 1], b' ' | b'\t') {
                                        pos -= 1;
                                    }
                                    continue;
                                }
                            }
                            break;
                        }
                        let ws_end = pos;
                        while pos > 0 && !matches!(before.as_bytes()[pos - 1], b' ' | b'\t') {
                            pos -= 1;
                        }
                        let w = &before[pos..ws_end];
                        let is_conn = matches!(w, "of" | "the" | "and" | "for" | "to" | "etc" | "on" | "in");
                        let is_cap = w.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                            && w.chars().all(|c| c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}' | '&' | '-'));
                        if is_cap {
                            title_start = floor + pos;
                            words += 1;
                        } else if is_conn && words > 0 {
                            words += 1;
                        } else {
                            break;
                        }
                        while pos > 0 && matches!(before.as_bytes()[pos - 1], b' ' | b'\t') {
                            pos -= 1;
                        }
                    }
                    if title_start < anchor.start {
                        let hit = title_start..hit_end;
                        if keep(&hit, &[]) {
                            prev_end = hit_end;
                            out.push(hit);
                        }
                    }
                }
                out
            }
            "cite.statute.titled" | "cite.statute.title-year" => {
                // Compute the rare legislation suffix anchor ONCE per document and reuse across all 3 forms.
                let anchors = statute_suffix_hits.get_or_init(|| find_statute_suffix_anchors(value));
                let mut out = Vec::new();
                let mut prev_end = 0usize;
                for anchor in anchors {
                    let line_start = value[..anchor.start].rfind('\n').map_or(0, |n| n + 1);
                    let win_start = crate::text::window_start(value, anchor.start, 220)
                        .max(line_start)
                        .max(prev_end);
                    let mut win_end = (anchor.end + 48).min(value.len());
                    while win_end < value.len() && !value.is_char_boundary(win_end) {
                        win_end += 1;
                    }
                    win_end = value[anchor.end..win_end]
                        .find('\n')
                        .map_or(win_end, |n| anchor.end + n);
                    if win_start >= win_end {
                        continue;
                    }
                    if form.id == "cite.foreign.titled-statute"
                        && !value[anchor.start..win_end]
                            .as_bytes()
                            .windows(2)
                            .any(|w| w[0] == b'(' && w[1].is_ascii_uppercase())
                    {
                        continue;
                    }
                    for (mut hit, mut groups) in form.matches(&value[win_start..win_end], false) {
                        hit.start += win_start;
                        hit.end += win_start;
                        for (_, g) in &mut groups {
                            g.start += win_start;
                            g.end += win_start;
                        }
                        if hit.end > prev_end && keep(&hit, &groups) {
                            prev_end = hit.end;
                            out.push(hit);
                        }
                    }
                }
                out
            }
            _ => form.matches(value, matches!(reason, "ca_statute_grammar" | "book_grammar")).into_iter()
                .filter(|(hit, groups)| keep(hit, groups)).map(|(hit, _)| hit).collect(),
        };
        found.extend(hits.into_iter().filter(|hit| holds_case(reason) || !in_case(hit.start))
            .map(|hit| Anchor { relaxed: form.relaxed, ..Anchor::new(hit, (form.authority, reason)) }));
        if let Some(t0) = t_form {
            crate::prof::record_secondary(form.id, t0.elapsed().as_nanos() as u64);
        }
    }
    // High-precision universal formal citation forms not covered by the individual grammars above
    // (each guarded by a tiny SIMD DFA trigger so non-matching docs pay ~0 ns):
    // 1. Unreported decision parentheticals: `(unreported, ..., 25 May 1995)` / `(NSWSC, 13 Feb 1990, unreported)`
    {
        static UNREP_WORD: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
            aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                .ascii_case_insensitive(true)
                .build(["unreported"])
                .expect("unreported word dfa")
        });
        let bytes = value.as_bytes();
        let mut prev_end = 0usize;
        for m in UNREP_WORD.find_iter(value) {
            if m.start() < prev_end {
                continue;
            }
            let scan_start = crate::text::window_start(value, m.start(), 180);
            // Walk backwards tracking paren depth so nested `(NSW)` / `(Vic)` don't stop us.
            let mut open = None;
            let mut depth = 0i32;
            let mut k = m.start();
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
            let max_end = (m.end() + 180).min(bytes.len());
            let mut close = None;
            let mut j = m.end();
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
            let has_year = inner.windows(4).any(|w| {
                ((w[0] == b'1' && (b'8'..=b'9').contains(&w[1])) || (w[0] == b'2' && w[1] == b'0'))
                    && w[2].is_ascii_digit()
                    && w[3].is_ascii_digit()
            });
            if has_year && case_style_start_above(value, open, floors.paragraph_floor(open)) != open {
                prev_end = end;
                found.push(Anchor::new(open..end, (Authority::Case, "unreported_grammar")));
            }
        }
    }
    // 2. US federal dockets (`No 22-cv-1461`), AU Federal Court dockets (`VID 111 of 2005`),
    //    and lowercase/joined CJEU dockets (`Case C-6&9/90`, `c-398/09`).
    if !matches!(tier, crate::SplitTier::Safest | crate::SplitTier::Safe) {
        static DOCKET_TRIG: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
            aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                .build([
                    "-cv-", "-cr-", "-mc-", "-bk-", "-mj-",
                    "VID ", "NSD ", "QUD ", "WAD ", "SAD ", "ACD ", "TAD ", "NTD ",
                    "C-", "c-",
                ])
                .expect("docket trig dfa")
        });
        static DOCKET_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?-u)\b(?:(?:(?:Case|Civil|Criminal|Action|Docket)?[ \t]*No\.?[ \t]+)?\d{1,2}:?\d{2}-(?:cv|cr|mc|bk|mj)-\d{3,6}|(?:VID|NSD|QUD|WAD|SAD|ACD|TAD|NTD)[ \t]+\d{1,5}[ \t]+of[ \t]+(?:19|20)\d{2}|(?:Case[ \t]+)?[Cc]-\d{1,4}&\d{1,4}/\d{2}|c-\d{1,4}/\d{2})\b"
            )
            .expect("docket re")
        });
        let mut prev_end = 0usize;
        for m in DOCKET_TRIG.find_iter(value) {
            if m.start() < prev_end {
                continue;
            }
            let w_start = crate::text::window_start(value, m.start(), 24).max(prev_end);
            let mut w_end = (m.end() + 24).min(value.len());
            while w_end < value.len() && !value.is_char_boundary(w_end) {
                w_end += 1;
            }
            if let Some(hit) = DOCKET_RE.find(&value[w_start..w_end]) {
                let s = w_start + hit.start();
                let e = w_start + hit.end();
                if !in_case(s) {
                    prev_end = e;
                    found.push(Anchor::new(s..e, (Authority::Case, "court_file_grammar")));
                }
            }
        }
    }
    // 3. Bluebook law review / journal articles (`26 COMMON MARKET LAW REVIEW 595, 611 (1989)`,
    //    `27 ASIA-PAC. J. ON HUM. RTS. & L. 30, 37 (2026)`) and Chicago `Vol, no N (YYYY): P`.
    {
        static CHICAGO_NO_TRIG: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
            aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                .build([", no ", ", no. ", ", No ", ", No. "])
                .expect("chicago no trig")
        });
        static CHICAGO_NO_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?-u:\b)\d{1,4},[ \t]*[Nn]o\.?[ \t]+\d{1,4}[ \t]*\((?:19|20)\d{2}\)[ \t]*:[ \t]*\d{1,5}(?:[\u{2013}-]\d{1,5})?"
            )
            .expect("chicago no re")
        });
        let mut prev_end = 0usize;
        for m in CHICAGO_NO_TRIG.find_iter(value) {
            if m.start() < prev_end {
                continue;
            }
            let w_start = crate::text::window_start(value, m.start(), 12).max(prev_end);
            let mut w_end = (m.end() + 36).min(value.len());
            while w_end < value.len() && !value.is_char_boundary(w_end) {
                w_end += 1;
            }
            if let Some(hit) = CHICAGO_NO_RE.find(&value[w_start..w_end]) {
                let s = w_start + hit.start();
                let e = w_start + hit.end();
                if !in_case(s) && has_work_prefix(s, true, true) {
                    prev_end = e;
                    found.push(Anchor::new(s..e, (Authority::Journal, "article_grammar")));
                }
            }
        }
        static BB_JOUR_TRIG: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
            aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                .build([
                    "LAW REVIEW", "LAW JOURNAL", "YEARBOOK OF", "HUM. RTS.",
                    "L. REV.", "LAW REV.", "LEGAL STUDIES",
                ])
                .expect("bb journal trig")
        });
        static BB_JOUR_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?-u:\b)\d{1,4}[ \t]+[A-Z][A-Z0-9.&'\u{2019} -]{4,80}[ \t]+\d{1,5}(?:,[ \t]*\d{1,5}(?:[-\u{2013}]\d{1,5})?)?[ \t]+\((?:18|19|20)\d{2}\)"
            )
            .expect("bb journal re")
        });
        let mut bb_prev = 0usize;
        for m in BB_JOUR_TRIG.find_iter(value) {
            if m.start() < bb_prev {
                continue;
            }
            let line_start = value[..m.start()].rfind('\n').map_or(0, |n| n + 1);
            let w_start = crate::text::window_start(value, m.start(), 64).max(line_start).max(bb_prev);
            let mut w_end = (m.end() + 64).min(value.len());
            while w_end < value.len() && !value.is_char_boundary(w_end) {
                w_end += 1;
            }
            if let Some(nl) = value[m.end()..w_end].find('\n') {
                w_end = m.end() + nl;
            }
            if let Some(hit) = BB_JOUR_RE.find(&value[w_start..w_end]) {
                let s = w_start + hit.start();
                let e = w_start + hit.end();
                if !in_case(s) {
                    bb_prev = e;
                    found.push(Anchor::new(s..e, (Authority::Journal, "article_grammar")));
                }
            }
        }
    }
    // 4. Yearless R.S.C. chapter (`R.S.C. c. T-10`) & parenthesized-year statutes (`Chinese Copyright Law (2020)`).
    {
        static RSC_YEARLESS_TRIG: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
            aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                .build(["R.S.C.", "RSC", "R.S.O.", "R.S.B.C.", "R.S.A.", "R.S.Q."])
                .expect("rsc yearless trig")
        });
        static RSC_YEARLESS_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"(?-u)\bR\.?S\.?(?:C|O|B\.?C|A|Q)\.?,?[ \t]+c\.?[ \t]+[A-Z]?-?\d+(?:\.\d+)?\b")
                .expect("rsc yearless re")
        });
        let mut prev_end = 0usize;
        for m in RSC_YEARLESS_TRIG.find_iter(value) {
            if m.start() < prev_end {
                continue;
            }
            let mut w_end = (m.end() + 24).min(value.len());
            while w_end < value.len() && !value.is_char_boundary(w_end) {
                w_end += 1;
            }
            if let Some(hit) = RSC_YEARLESS_RE.find(&value[m.start()..w_end]) {
                let s = m.start() + hit.start();
                let e = m.start() + hit.end();
                if !in_case(s) {
                    prev_end = e;
                    found.push(Anchor::new(s..e, (Authority::Statute, "ca_statute_grammar")));
                }
            }
        }
    }
    // 5. Unparenthesized `City: <Known Legal/Academic Publisher>, YYYY` & `(& City, ... Press, YYYY)` book imprints.
    {
        static PUB_TRIG: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
            aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                .build([
                    "University Press", "Clarendon Press", "LexisNexis", "Butterworths",
                    "Sweet & Maxwell", "Hart Publishing", "Carswell", "Routledge",
                ])
                .expect("book pub trig")
        });
        static PUB_IMPRINT_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?:\([A-Z][A-Za-z'\u{2019}&. -]{1,36}[:,][ \t]*[A-Z][A-Za-z'\u{2019}&. -]{2,48},[ \t]*(?:1[789]|20)\d{2}\)|[A-Z][A-Za-z'\u{2019} -]{1,24}:[ \t]*[A-Z][A-Za-z'\u{2019}&. -]{2,48},[ \t]*(?:1[789]|20)\d{2}(?:[ \t]*\[(?:1[6-9]|20)\d{2}\])?)"
            )
            .expect("book pub imprint re")
        });
        let mut prev_end = 0usize;
        for m in PUB_TRIG.find_iter(value) {
            if m.start() < prev_end {
                continue;
            }
            let line_start = value[..m.start()].rfind('\n').map_or(0, |n| n + 1);
            let w_start = crate::text::window_start(value, m.start(), 48).max(line_start).max(prev_end);
            let mut w_end = (m.end() + 28).min(value.len());
            while w_end < value.len() && !value.is_char_boundary(w_end) {
                w_end += 1;
            }
            if let Some(nl) = value[m.end()..w_end].find('\n') {
                w_end = m.end() + nl;
            }
            if let Some(hit) = PUB_IMPRINT_RE.find(&value[w_start..w_end]) {
                let s = w_start + hit.start();
                let e = w_start + hit.end();
                if !in_case(s) && has_work_prefix(s, true, true) {
                    prev_end = e;
                    found.push(Anchor::new(s..e, (Authority::Book, "book_grammar")));
                }
            }
        }
    }
    // 6. Commonwealth / African / Caribbean / NZ dockets, appeals, LPELR, NWLR, CARILAW, and Tenancy Tribunal.
    if !matches!(tier, crate::SplitTier::Safest | crate::SplitTier::Safe) {
        static CW_DOCKET_TRIG: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
            aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                .build([
                    "Suit No", "suit No", "Case No", "case No", "Appeal No", "Petition No",
                    "Application No", "LPELR", "NWLR", "CA/", "SC/", "CARILAW", "JustisOne", "TT ",
                ])
                .expect("cw docket trig")
        });
        static CW_DOCKET_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?-u:\b)(?:(?:(?:Criminal|Civil|Misc\.?|Election|Constitutional|HCA|HCMP|CACV|SCCivApp)[ \t]+)?(?:[Ss]uit|[Cc]ase|Appeal|Petition|Application)[ \t]+No\.?[ \t]+[A-Z0-9./-]{2,24}(?:[ \t]+of[ \t]+(?:19|20)\d{2})?|\((?:19|20)\d{2}\)[ \t]+LPELR[ \t]*[-\u{2013}][ \t]*\d{3,7}|\d{1,2}[ \t]+NWLR[ \t]*\(Pt\.?[ \t]*\d{1,4}\)[ \t]*\d{1,4}|(?:CA|SC)/[A-Z]{1,4}/\d{1,5}[A-Z]?/\d{2,4}|(?:AG|AI|BB|BM|BS|BZ|DM|GD|GY|JM|KN|KY|LC|MS|TT|VC|VG)[ \t]+(?:19|20)\d{2}[ \t]+(?:CA|HC|SC|PC)[ \t]+\d{1,4}(?:[ \t]+\((?:CARILAW|JustisOne)\))?|TT[ \t]+[A-Z][A-Za-z]+(?:[ \t]+[A-Z][A-Za-z]+)?[ \t]+\d{5,8},[ \t]+\d{1,2}[ \t]+(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]*[ \t]+(?:19|20)\d{2})\b"
            )
            .expect("cw docket re")
        });
        let mut prev_end = 0usize;
        for m in CW_DOCKET_TRIG.find_iter(value) {
            if m.start() < prev_end {
                continue;
            }
            let line_start = value[..m.start()].rfind('\n').map_or(0, |n| n + 1);
            let w_start = crate::text::window_start(value, m.start(), 32).max(line_start).max(prev_end);
            let mut w_end = (m.end() + 56).min(value.len());
            while w_end < value.len() && !value.is_char_boundary(w_end) {
                w_end += 1;
            }
            if let Some(nl) = value[m.end()..w_end].find('\n') {
                w_end = m.end() + nl;
            }
            if let Some(hit) = CW_DOCKET_RE.find(&value[w_start..w_end]) {
                let s = w_start + hit.start();
                let e = w_start + hit.end();
                if !in_case(s) {
                    prev_end = e;
                    found.push(Anchor::new(s..e, (Authority::Case, "court_file_grammar")));
                }
            }
        }
    }
    // 7. Universal `Act N of YYYY` / `Act No. N of YYYY` / `Bill No N of YYYY` / `Act No N/YY`
    //    and `<Title> (Act|Law|Code|...) (YYYY)` / `<Title> Act, Ch. N`.
    {
        static ACT_NO_TRIG: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
            aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                .build(["Act ", "Bill ", "Decree ", "Ordinance ", "Proclamation "])
                .expect("act no trig")
        });
        static ACT_NO_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?-u)\b(?:Act|Bill|Decree|Ordinance|Proclamation)[ \t]+(?:No\.?[ \t]+)?\d{1,4}(?:[ \t]+of[ \t]+(?:18|19|20)\d{2}|/(?:19|20)?\d{2})\b"
            )
            .expect("act no re")
        });
        let mut prev_end = 0usize;
        for m in ACT_NO_TRIG.find_iter(value) {
            if m.start() < prev_end {
                continue;
            }
            let mut w_end = (m.end() + 28).min(value.len());
            while w_end < value.len() && !value.is_char_boundary(w_end) {
                w_end += 1;
            }
            if let Some(hit) = ACT_NO_RE.find(&value[m.start()..w_end]) {
                let s = m.start() + hit.start();
                let e = m.start() + hit.end();
                if !in_case(s) {
                    prev_end = e;
                    found.push(Anchor::new(s..e, (Authority::Statute, "statute_grammar")));
                }
            }
        }
        // Parenthesized-year statutes & `Ch. N` statutes anchored on the already-computed statute suffixes.
        static PAREN_YR_TAIL: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"^(?:Act|Law|Code|Order|Rules|Regulations?|Ordinance)(?:[ \t]+\((?:18|19|20)\d{2}\)|,?[ \t]+Ch(?:ap)?\.?[ \t]+\d{1,4}(?::\d{1,4})?\b)"
            )
            .expect("paren yr statute tail")
        });
        let anchors = statute_suffix_hits.get_or_init(|| find_statute_suffix_anchors(value));
        let mut py_prev = 0usize;
        for anchor in anchors {
            if anchor.start < py_prev {
                continue;
            }
            let mut w_end = (anchor.end + 24).min(value.len());
            while w_end < value.len() && !value.is_char_boundary(w_end) {
                w_end += 1;
            }
            if let Some(nl) = value[anchor.end..w_end].find('\n') {
                w_end = anchor.end + nl;
            }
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
    // 8. Edition+year and flexible publisher-first book parentheticals:
    //    `(4th ed., 1996)`, `(3rd ed, 2017)`, `(LexisNexis, Wellington, 2015)`, `2 ed (2022)`,
    //    `(1937, The Law Book Co. of Australasia Ltd)`, `(Univ. Pa. Press 1998)`.
    {
        static ED_YR_TRIG: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
            aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                .build([
                    " ed, ", " ed., ", " ed. ", " ed (", " ed)", " ed.)",
                    "Press ", "Publishing ", "Publishers ", "Maxwell ", "Butterworths ", "LexisNexis",
                ])
                .expect("ed yr book trig")
        });
        static ED_YR_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"(?:\(\d{1,2}(?:st|nd|rd|th)[ \t]+ed\.?,?[ \t]*(?:1[89]|20)\d{2}\)|\b\d{1,2}(?:st|nd|rd|th)?[ \t]+ed\.?[ \t]+\((?:1[89]|20)\d{2}\)|\([A-Z][A-Za-z&'. -]{2,36},[ \t]*(?:\d{1,2}(?:st|nd|rd|th)[ \t]+ed\.?,?[ \t]*)?(?:[A-Z][A-Za-z' -]{2,24},?[ \t]*)?(?:1[89]|20)\d{2}\)|\([A-Z][A-Za-z&'. -]{2,44}[ \t]+(?:Press|Publishing|Publishers|Maxwell|Butterworths|LexisNexis)[ \t]+(?:\d{1,2}(?:st|nd|rd|th)[ \t]+ed\.?[ \t]+)?(?:1[89]|20)\d{2}\))"
            )
            .expect("ed yr book re")
        });
        let mut prev_end = 0usize;
        for m in ED_YR_TRIG.find_iter(value) {
            if m.start() < prev_end {
                continue;
            }
            let line_start = value[..m.start()].rfind('\n').map_or(0, |n| n + 1);
            let w_start = crate::text::window_start(value, m.start(), 56).max(line_start).max(prev_end);
            let mut w_end = (m.end() + 48).min(value.len());
            while w_end < value.len() && !value.is_char_boundary(w_end) {
                w_end += 1;
            }
            if let Some(nl) = value[m.end()..w_end].find('\n') {
                w_end = m.end() + nl;
            }
            if let Some(hit) = ED_YR_RE.find(&value[w_start..w_end]) {
                let s = w_start + hit.start();
                let e = w_start + hit.end();
                let matched = &value[s..e];
                let pre = &value[crate::text::window_start(value, s, 120)..s];
                if !in_case(s)
                    && !looks_like_court_date_imprint(matched, pre)
                    && has_work_prefix(s, true, true)
                {
                    prev_end = e;
                    found.push(Anchor::new(s..e, (Authority::Book, "book_grammar")));
                }
            }
        }
    }
    // 9. Harvard / APA author-year inline citations:
    //    `Zedner (2007: 262)`, `(Smith, 2019)`, `(Smith & Jones, 2020, p. 14)`, `Smith et al. (2018)`.
    if !matches!(tier, crate::SplitTier::Safest | crate::SplitTier::Safe) {
        static HARVARD_TRIG: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
            aho_corasick::AhoCorasick::builder()
                .kind(Some(aho_corasick::AhoCorasickKind::DFA))
                .build(["(19", "(20", ", 19", ", 20"])
                .expect("harvard trig")
        });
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
        for m in HARVARD_TRIG.find_iter(value) {
            if m.start() < prev_end {
                continue;
            }
            let line_start = value[..m.start()].rfind('\n').map_or(0, |n| n + 1);
            let w_start = crate::text::window_start(value, m.start(), 48).max(line_start).max(prev_end);
            let mut w_end = (m.end() + 28).min(value.len());
            while w_end < value.len() && !value.is_char_boundary(w_end) {
                w_end += 1;
            }
            if let Some(nl) = value[m.end()..w_end].find('\n') {
                w_end = m.end() + nl;
            }
            let slice = &value[w_start..w_end];
            let hit = if m.pattern().as_usize() < 2 {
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
    // A year in parentheses right after a report and closing its sentence is that report's date ("410 U.S. 113
    // (1973). Roe at 240"), no article's.
    found.retain(|anchor| !anchor.family.is_some_and(|(_, reason)| reason == "article_grammar")
        || !value[anchor.span.clone()].split_once(')').is_some_and(|(_, after)| after.starts_with('.'))
        || !primary.iter().any(|core| core.end <= anchor.span.start && value[core.end..anchor.span.start].trim().is_empty()
            && family(core).0 == Authority::Case));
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
    if include_relaxed {
        let proper: Vec<Hit> = found.iter().filter(|a| !a.relaxed).map(|a| a.span.clone()).collect();
        found.retain(|a| !a.relaxed || !proper.iter().any(|p| a.span.start < p.end && p.start < a.span.end));
    }
    resolve(found, |anchor| &anchor.span)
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

/// Whether `link` is a non-citation researcher/license metadata badge (ORCID or Creative Commons).
fn non_citation_url(link: &str) -> bool {
    let bare = link
        .trim_start()
        .strip_prefix("https://")
        .or_else(|| link.trim_start().strip_prefix("http://"))
        .unwrap_or_else(|| link.trim_start());
    let bare = bare.strip_prefix("www.").unwrap_or(bare);
    let lower = bare.to_ascii_lowercase();
    lower.starts_with("orcid.org/")
        || lower.starts_with("creativecommons.org/licenses/")
        || lower.starts_with("doi.org/")
        || lower.starts_with("dx.doi.org/")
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

/// A core's occurrence family, not its registry identity.
#[cfg_attr(not(feature = "us"), allow(unused_variables))]
pub(super) fn occurrence_family(core: &str, reads_us: bool) -> Family {
    if journal_core(core) {
        return (Authority::Journal, "journal_grammar");
    }
    let whole = |span: Hit| span.start == 0 && span.end == core.len();
    #[cfg(feature = "us")]
    if reads_us && crate::us::is_law(core) { return (Authority::Statute, "statute_grammar"); }
    if crate::classify::ROUTING.find(core).is_some_and(|m| whole(m.range())) {
        if let Some(captures) = crate::classify::ROUTING.captures(core) {
            return if captures.name("ca_statute").is_some() {
                (Authority::Statute, "provider_statute_routing")
            } else { (Authority::Case, "provider_routing") };
        }
    }
    if super::anchors::is_reporter_splitter_whole(core) {
        return (Authority::Case, "reporter_grammar");
    }
    (if core.to_ascii_lowercase().contains("canlii") { Authority::Case } else { Authority::Unknown }, "citation_grammar")
}

pub(super) fn warm() {
    LazyLock::force(&SECONDARY_FORMS);
    // The Charter, the journal article and the link are read by their own statics.
    for form in SECONDARY_FORMS
        .iter()
        .filter(|form| !matches!(form.id, "cite.ca.charter" | "cite.journal.article" | "cite.url"))
    {
        form.grammar();
    }
}
