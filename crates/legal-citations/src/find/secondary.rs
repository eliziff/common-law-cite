//! Secondary citation discovery (statutes, journal articles, books, treaties, URLs, and database forms).

use super::{
    case_style_start_above, matched_style_above, statute_style_start_above, work_style_start_above,
    Anchor, CaseFloors, Hit, StyledFloors, ACCESS_DATE, AUTHORED_WORK, CHARTER, JOURNAL_ARTICLE,
    JOURNAL_PATTERN, LINK_LEAD, ONLINE_SOURCE, QUOTED_WORK, REPORTER_PATTERN, SECONDARY_SCREEN,
};
use crate::metadata;
use crate::model::Authority;
use crate::prefilter::{backtracking, linear};
use crate::text::javascript_whitespace;
use crate::CitationStyle;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use std::cell::OnceCell;
use std::sync::{LazyLock, OnceLock};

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
            } else {
                Grammar::Backtracking(backtracking(self.id))
            }
        })
    }

    /// Each match in `text`, with the named groups it reads where `groups` asks for them.
    fn matches(&self, text: &str, groups: bool) -> Vec<(Hit, Vec<(&str, Hit)>)> {
        match self.grammar() {
            Grammar::Linear(grammar) if !groups => grammar.find_iter(text).map(|found| (found.range(), Vec::new())).collect(),
            Grammar::Linear(grammar) => grammar.captures_iter(text).map(|captures| (captures.get(0).unwrap().range(),
                grammar.capture_names().flatten().filter_map(|name| captures.name(name).map(|group| (name, group.range()))).collect()))
                .collect(),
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
        Some(SecondaryForm { id: &table.entry.id, authority: named(&form.authority), reason: &form.reason,
            guides: form.guides.iter().map(|guide| named(guide)).collect(), linear: form.linear, grammar: OnceLock::new() })
    }).collect()
});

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
    if trimmed.ends_with(':') && !trimmed[..trimmed.len() - 1].contains(char::is_whitespace) { return true; }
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

/// First references to the authorities that never carry a reporter: statutes
/// and regulations, journal articles, monographs and edited collections,
/// parliamentary papers, treaties, database identifiers and online-only sources.
pub(super) fn secondary_hits(
    value: &str,
    primary: &[Hit],
    family: &dyn Fn(&Hit) -> Family,
    styles: Option<&[CitationStyle]>,
) -> Vec<Anchor> {
    let mut found = Vec::new();
    let floors = CaseFloors::new(value);
    let styled = StyledFloors::new(value);
    // A secondary form that begins inside a report or neutral citation misreads that citation and its date ("2030 BCCA
    // 431 (2032)" is no news item), but an article holds one ("(2023) 57:3 RJT 487"), and so do a treaty series block
    // and a gazette page the year and capitals they open with ("1991 GOQ 2, 1447"). The case citations the primary
    // grammars read, by start, with the furthest end one up to each reaches.
    let cases = OnceCell::new();
    let in_case = |at: usize| {
        let (starts, reach) = cases.get_or_init(|| {
            let mut cases: Vec<&Hit> = primary.iter().filter(|core| family(core).0 == Authority::Case).collect();
            cases.sort_by_key(|core| core.start);
            let mut furthest = 0;
            let reach: Vec<usize> = cases.iter().map(|core| { furthest = furthest.max(core.end); furthest }).collect();
            (cases.iter().map(|core| core.start).collect::<Vec<_>>(), reach)
        });
        let before = starts.partition_point(|&start| start <= at);
        before > 0 && reach[before - 1] > at
    };
    let present = SECONDARY_SCREEN.present(value);
    for (_, form) in SECONDARY_FORMS.iter().enumerate().filter(|(slot, form)| present[*slot]
        && (form.guides.is_empty() || styles.is_none_or(|styles| styles.iter().any(|style| form.guides.contains(style))))) {
        let reason = form.reason;
        // What a form's own words leave unread: each filter is pure, so each is asked where its form is found.
        let keep = |hit: &Hit, groups: &[(&str, Hit)]| {
            let (start, matched) = (hit.start, &value[hit.clone()]);
            let read = |name: &str| groups.iter().any(|(group, _)| *group == name);
            match reason {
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
                    && (![
                        "publisher_imprint", "city_comma_imprint", "oscola_imprint", "aglc_imprint",
                        "collection_year", "bare_ed_imprint", "bb_book_imprint", "year_press_imprint",
                    ].into_iter().any(read) || {
                        let floor = styled.floor(start);
                        let authored = {
                            let a = matched_style_above(&*AUTHORED_WORK, "work", value, start, floor);
                            if a < start {
                                a
                            } else if read("collection_year") || read("city_comma_imprint") || read("bare_ed_imprint") || read("bb_book_imprint") || read("year_press_imprint") {
                                matched_style_above(&*QUOTED_WORK, "work", value, start, floor)
                            } else {
                                a
                            }
                        };
                        let style_slice = &value[work_style_start_above(value, start, floor)..start];
                        let has_title_letters = style_slice.chars().filter(|c| c.is_alphabetic()).count() >= 2;
                        let overlaps_case = primary.iter().any(|core|
                            authored < core.end && core.start < start && family(core).0 == Authority::Case);
                        authored != start
                            && has_title_letters
                            && !overlaps_case
                            && !looks_like_court_date_imprint(matched, style_slice)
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
                _ => true,
            }
        };
        let hits: Vec<Hit> = match form.id {
            // The Charter's enacting instrument is its core; the title before it styles it. Without its title or "Part I
            // of", the instrument is the Constitution Act, 1982 or the Canada Act 1982 itself, not the Charter.
            "cite.ca.charter" => CHARTER.captures_all(value).flatten()
                .filter(|captures| captures.name("title").is_some() || captures.name("source")
                    .is_some_and(|source| source.as_str().starts_with("Part") || source.as_str().starts_with("partie")))
                .filter_map(|captures| captures.name("source").map(|source| source.range())).collect(),
            "cite.journal.article" => JOURNAL_ARTICLE.find_all(value).flatten().map(|matched| matched.range()).collect(),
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
            _ => form.matches(value, matches!(reason, "ca_statute_grammar" | "book_grammar")).into_iter()
                .filter(|(hit, groups)| keep(hit, groups)).map(|(hit, _)| hit).collect(),
        };
        found.extend(hits.into_iter().filter(|hit| holds_case(reason) || !in_case(hit.start))
            .map(|hit| Anchor::new(hit, (form.authority, reason))));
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
    const MONTHS: [&str; 28] = [
        "Jan.", "Feb.", "Mar.", "Apr.", "Aug.", "Sept.", "Sep.", "Oct.", "Nov.", "Dec.",
        "Jan ", "Feb ", "Mar ", "Apr ", "May ", "June ", "July ", "Jun ", "Jul ",
        "Aug ", "Sept ", "Sep ", "Oct ", "Nov ", "Dec ", "January ", "February ", "August ",
    ];
    const FULL_MONTHS: [&str; 4] = ["March ", "April ", "September ", "December "];
    if MONTHS.iter().any(|m| inner.contains(m)) || FULL_MONTHS.iter().any(|m| inner.contains(m)) {
        return true;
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
    lower.starts_with("orcid.org/") || lower.starts_with("creativecommons.org/licenses/")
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
                .ok()
                .flatten()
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
    let end = end + ACCESS_DATE.find_screened(&text[end..limit.max(end)]).ok().flatten().map_or(0, |found| found.end());
    metadata::citation_parenthetical(text, end, limit.max(end)).map_or(end, |range| range.end)
}

/// Whether the journal grammar reads all of a core: the one family [`occurrence_family`] names a journal.
pub(super) fn journal_core(core: &str) -> bool {
    JOURNAL_PATTERN.find_screened(core).is_some_and(|hit| hit.start() == 0 && hit.end() == core.len())
}

/// A core's occurrence family, not its registry identity.
pub(super) fn occurrence_family(core: &str) -> Family {
    if journal_core(core) {
        return (Authority::Journal, "journal_grammar");
    }
    let whole = |span: Hit| span.start == 0 && span.end == core.len();
    #[cfg(feature = "us")]
    if crate::us::is_law(core) { return (Authority::Statute, "statute_grammar"); }
    if let Some(captures) = crate::classify::ROUTING.captures(core) {
        if whole(captures.get(0).unwrap().range()) {
            return if captures.name("ca_statute").is_some() {
                (Authority::Statute, "provider_statute_routing")
            } else { (Authority::Case, "provider_routing") };
        }
    }
    if REPORTER_PATTERN.find_screened(core).ok().flatten().is_some_and(|hit| whole(hit.start()..hit.end())) {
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
