//! Style-of-cause, Act-title, secondary-work-title, and signal boundary discovery.

use super::{
    Hit, ANTECEDENT_NAME, AUTHORED_WORK, CASE_FLOOR, CASE_LEAD_IN, CASE_LEFT, CASE_RE_STYLE,
    CASE_VERSUS, COMPANY_FORM, INTRODUCTORY_PREFIX, INTRODUCTORY_SIGNAL, ONLINE_SOURCE,
    PLAIN_WORK, QUOTED_TITLE, QUOTED_WORK, SIGNAL_PREFIX, STATUTE_PART, STATUTE_TITLE,
    STYLED_FLOOR, TRAILING_DATE,
};
use crate::model::Span;
use crate::prefilter::GroupStart;
use crate::text::javascript_whitespace;
use crate::text::re_static;
use std::sync::OnceLock;

/// Move `start` past a footnote line number and any introductory signal,
/// and reject a span that opens inside a parenthetical.
pub(super) fn style_span_start(text: &str, mut start: usize, core_start: usize) -> Option<usize> {
    // Extracted PDF notes or trailing pinpoint/page numbers before `\n` and
    // indentation are never part of the following style of cause.
    if let Some(line_end) = text[start..core_start].find('\n') {
        let line = text[start..start + line_end].trim_end_matches(['\r', ' ', '\t']);
        if !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit())
            && (start == 0 || text[..start].ends_with('\n') || line.len() <= 5)
        {
            start += line_end + 1;
            start += text[start..core_start].bytes().take_while(|&b| matches!(b, b' ' | b'\t')).count();
        }
    }
    for _ in 0..4 {
        let window = &text[start..core_start];
        let Some(signal) = SIGNAL_PREFIX.find_screened(window).or_else(|| INTRODUCTORY_PREFIX.find_screened(window)) else {
            break;
        };
        // In "See v. City of Seattle", See is the entire left party.
        if CASE_VERSUS.find_screened(&window[signal.end()..]).is_some_and(|v| v.start() == 0) {
            break;
        }
        start += signal.end();
    }
    if let Some(dot) = text[start..core_start].find(". ") {
        let after_dot = &text[start + dot + 2..core_start];
        if after_dot.starts_with(|c: char| c.is_ascii_uppercase())
            && !CASE_VERSUS.find_screened(after_dot).is_some_and(|v| v.start() == 0)
        {
            if let Some(sig) = INTRODUCTORY_PREFIX.find_screened(after_dot).filter(|m| m.start() == 0) {
                start += dot + 2 + sig.end();
            }
        }
    }
    // A style of cause must have balanced parentheses: the digit-tolerant
    // name grammar may otherwise start mid-parenthetical ("1998) v. Smith").
    let depth = text[start..core_start].bytes().try_fold(0i32, |d, b| match b {
        b'(' => Some(d + 1),
        b')' => (d > 0).then_some(d - 1),
        _ => Some(d),
    })?;
    (depth == 0).then_some(start)
}

/// For every byte of `window`, whether it sits outside quotes, parentheses
/// and brackets (and outside a URL, whose `;` is not a delimiter).
pub(crate) fn top_level(window: &str) -> Vec<bool> {
    let masked = if window.contains("://") || window.contains("www.") {
        ONLINE_SOURCE.find_all(window)
            .map(|matched| matched.start()..matched.end())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut positions = vec![false; window.len() + 1];
    let (mut round, mut square, mut curly, mut smart, mut straight) = (0u32, 0u32, 0u32, false, false);
    let mut masked_index = 0;
    for (index, character) in window.char_indices() {
        while masked_index < masked.len() && index >= masked[masked_index].end { masked_index += 1; }
        if masked.get(masked_index).is_some_and(|range| range.contains(&index)) {
            continue;
        }
        positions[index] = !smart && !straight && round == 0 && square == 0 && curly == 0;
        let quoted = smart || straight;
        match character {
            '\u{201c}' => smart = true,
            '\u{201d}' => smart = false,
            '"' => straight = !straight,
            '(' if !quoted => round += 1,
            ')' if !quoted => round = round.saturating_sub(1),
            '[' if !quoted => square += 1,
            ']' if !quoted => square = square.saturating_sub(1),
            '{' if !quoted => curly += 1,
            '}' if !quoted => curly = curly.saturating_sub(1),
            _ => {}
        }
    }
    positions[window.len()] = !smart && !straight && round == 0 && square == 0 && curly == 0;
    positions
}

/// Raise `floor` past the last semicolon or sentence end before the
/// anchor, so a styled span never reaches back over the delimiter that
/// separates it from the authority in front of it. A title's own punctuation
/// is no such delimiter: one inside a quotation the window holds whole ("Why
/// Ferns? Notes on …", "Reeds; or, …") is passed over.
pub(crate) fn styled_floor(text: &str, floor: usize, core_start: usize) -> usize {
    let floor = clamp_style_floor(text, floor, core_start);
    let window = &text[floor..core_start];
    let quoted = quotations(window);
    STYLED_FLOOR.find_all(window)
        .filter(|matched| !quoted.iter().any(|quote| quote.start < matched.start() && matched.end() <= quote.end))
        .filter(|matched| !ends_no_sentence(matched.as_str(), &window[matched.end()..], &text[floor + matched.end()..]))
        .last()
        .map_or(floor, |matched| floor + matched.end())
}

/// Bound backward style floor scans so long prose gaps between citations never scan tens of kilobytes.
#[inline]
fn clamp_style_floor(text: &str, floor: usize, core_start: usize) -> usize {
    const MAX_STYLE_WINDOW: usize = 600;
    if core_start.saturating_sub(floor) <= MAX_STYLE_WINDOW {
        return floor;
    }
    let min_floor = crate::text::window_start(text, core_start, MAX_STYLE_WINDOW);
    // Align to the next newline inside the clamped window when one exists, so quotes/lines aren't split.
    text.get(min_floor..core_start)
        .and_then(|s| s.find('\n').map(|nl| min_floor + nl + 1))
        .unwrap_or(min_floor)
        .max(floor)
}

const ABBREVIATION_PERIODS: &[&str] = &[
    "Co.", "Inc.", "Corp.", "Ltd.", "Serv.", "Servs.", "Comm.", "Comm'n.", "Pub.",
    "Dep't.", "Dept.", "Ass'n.", "Assn.", "Nat'l.", "Nat.", "Fed.", "Tel.", "Telecomm.",
    "Ry.", "R.R.", "Mfg.", "Ins.", "Dist.", "Cnty.", "Hosp.", "Ware.", "Bros.",
    "Univ.", "Immigr.", "Enters.", "Indem.", "Transp.", "Int'l.", "Fin.", "Inv.",
    "Mgmt.", "Elec.", "Educ.", "Crim.", "Const.", "App.", "Supp.", "Mun.", "Admin.",
    "Envtl.", "Gov't.", "Ors.", "Anr.", "Pvt.", "etc.",
];

fn starts_with_versus(s: &str) -> bool {
    ["v.", "v ", "vs.", "vs ", "Vs.", "Vs ", "Vrs.", "Vrs "].iter().any(|p| s.starts_with(p))
}

fn starts_with_case_sub_style(s: &str) -> bool {
    crate::text::starts_ascii_ci(s.trim_start(), &["ex parte ", "ex rel ", "ex rel.", "ex p.", "ex p ", "in re "])
}

/// A floor match that ends no sentence: an abbreviation's period before a parenthesis or a lowercase word the window
/// holds (`after`: "Tacora Resources Inc. (Re)", "Fen Mills Ltd. v Ash"), a known corporate/agency abbreviation inside a
/// party name ("Bluefield Co. v. Pub. Serv. Comm.") unless an introductory signal opens next, a `; Ex parte` / `; In re`
/// sub-style delimiter, a period immediately before `& ` or `v.`, and a title's own question or exclamation mark before
/// a parenthesis (`"Who's Afraid of Gender? (New York: Knopf, 2024)"`).
fn ends_no_sentence(matched: &str, after: &str, rest: &str) -> bool {
    let matched = matched.trim_end();
    if matched == ";" && starts_with_case_sub_style(after) { return true; }
    let after_trim = after.trim_start();
    matched.ends_with('.')
        && (after.starts_with(|c: char| c == '(' || (c.is_lowercase() && !starts_with_nobiliary_particle(after_trim)))
            || after_trim.starts_with("& ")
            || starts_with_versus(after_trim)
            || (crate::text::matches_ascii_ci(matched, ABBREVIATION_PERIODS)
                && !SIGNAL_PREFIX.find_screened(after).is_some_and(|hit| hit.start() == 0)))
        || matched.ends_with(['?', '!']) && rest.starts_with('(')
}

/// The quotations `window` holds whole, each from its opening mark to the mark
/// that closes it. Curly quotations nest; straight ones pair in turn.
fn quotations(window: &str) -> Vec<Hit> {
    if !window.contains('"') && !window.contains('\u{201c}') {
        return Vec::new();
    }
    let mut found = Vec::new();
    let (mut depth, mut opened, mut straight) = (0usize, 0, None);
    for (at, character) in window.char_indices() {
        match character {
            '\u{201c}' => {
                if depth == 0 { opened = at; }
                depth += 1;
            }
            '\u{201d}' if depth > 0 => {
                depth -= 1;
                if depth == 0 { found.push(opened..at); }
            }
            '"' if depth == 0 => match straight.take() {
                Some(start) => found.push(start..at),
                None => straight = Some(at),
            },
            _ => {}
        }
    }
    found
}

pub(super) fn scope_floor(scopes: &[usize], at: usize) -> usize {
    scopes[..scopes.partition_point(|&start| start <= at)]
        .last()
        .copied()
        .unwrap_or(0)
}

/// A text's `style.floor` matches and the quotations it holds whole, found once for the many styles read back to its
/// start ([`styled_floor`] from 0). The grammar reads nothing past a match's end, so each whole-text match that ends
/// before a core is one `&text[..core]` holds; only the text after the last of them is read again. Quotation marks are
/// read left to right, so the quotations closed before a core are the ones `&text[..core]` holds.
pub(super) struct StyledFloors<'t> {
    text: &'t str,
    calls: std::cell::Cell<usize>,
    found: OnceLock<(Vec<Hit>, Vec<Hit>)>,
}

impl<'t> StyledFloors<'t> {
    pub(super) fn new(text: &'t str) -> Self {
        Self { text, calls: std::cell::Cell::new(0), found: OnceLock::new() }
    }

    /// [`styled_floor`] from the text's start.
    pub(super) fn floor(&self, core_start: usize) -> usize {
        // Avoid scanning an entire 100 KB+ document for `STYLED_FLOOR` + `quotations` when
        // only a handful of work titles query the floor; fall back to the whole-doc index
        // once a document exceeds 16 queries.
        let n = self.calls.get() + 1;
        self.calls.set(n);
        if n <= 16 && self.found.get().is_none() {
            return styled_floor(self.text, 0, core_start);
        }
        let (found, quotes) = self.found.get_or_init(||
            (STYLED_FLOOR.find_all(self.text).map(|found| found.range()).collect(), quotations(self.text)));
        let window = &self.text[..core_start];
        let kept = found.partition_point(|hit| hit.end < core_start);
        let mut after = Vec::new();
        let mut at = kept.checked_sub(1).map_or(0, |i| found[i].end);
        // The grammar matches no empty text (it ends on a space), so each search starts where the last match ended.
        while let Some(next) = STYLED_FLOOR.find_at(window, at) {
            at = next.end();
            after.push(next.range());
        }
        // Quotations close in order, so those `window` holds are a prefix and disjoint outer spans.
        let quoted = &quotes[..quotes.partition_point(|quote| quote.end < core_start)];
        after.iter().rev().chain(found[..kept].iter().rev())
            .find(|matched| {
                let qi = quoted.partition_point(|quote| quote.end < matched.end);
                !quoted.get(qi).is_some_and(|quote| quote.start < matched.start)
                    && !ends_no_sentence(&window[matched.start..matched.end], &window[matched.end..], &self.text[matched.end..])
            })
            .map_or(0, |matched| matched.end)
    }
}

/// [`matched_style`] above a styled floor already found ([`styled_floor`]).
pub(super) fn matched_style_above(pattern: &impl GroupStart, group: &str, text: &str, core_start: usize, floor: usize) -> usize {
    pattern
        .group_start(group, &text[floor..core_start])
        .and_then(|start| style_span_start(text, floor + start, core_start))
        .unwrap_or(core_start)
}

/// The Act title a statute citation is styled with ("Criminal Code, RSC 1985").
/// The Act's title, past the Part or Division of it the text names ("Division I of Part III of the
/// Bankruptcy and Insolvency Act" is the Bankruptcy and Insolvency Act).
pub(crate) fn statute_style_start(text: &str, core_start: usize, floor: usize) -> usize {
    statute_style_start_above(text, core_start, paragraph_floor(text, floor, core_start))
}

/// [`statute_style_start`] above a paragraph floor already found.
pub(super) fn statute_style_start_above(text: &str, core_start: usize, paragraph: usize) -> usize {
    let floor = styled_floor(text, paragraph, core_start);
    let floor = text[floor..core_start].rfind("\n\n").map_or(floor, |p| floor + p + 2);
    let mut start = matched_style_above(&*STATUTE_TITLE, "title", text, core_start, floor);
    if start < core_start && text[floor..start].ends_with(", ") && [" and ", " & "].into_iter().any(|j| text[start..core_start].contains(j)) {
        while let Some(before) = text[floor..start].strip_suffix(", ").map(|b| b.trim_end_matches([' ', '\t'])) {
            let Some(item) = before.split_whitespace().next_back()
                .filter(|w| w.starts_with(char::is_uppercase) && w.chars().all(|c| c.is_alphabetic() || matches!(c, '-' | '\'' | '\u{2019}')))
            else { break };
            start = floor + before.len() - item.len();
        }
    }
    statute_title_start(text, start, core_start)
}

pub(super) fn statute_title_start(text: &str, mut start: usize, core_start: usize) -> usize {
    for sep in [" and the said ", " and said "] {
        if let Some(after) = text[start..core_start].rfind(sep).map(|rel| start + rel + sep.len()).filter(|&a| a < core_start) {
            start = after;
        }
    }
    let mut work = core_start - crate::text::without_article(&text[start..core_start]).len();
    for prefix in [
        "Under ", "By ", "From ", "Upon ", "Through ", "Overview of ", "Review of ", "Reform of ",
        "Operation of ", "After ", "As ", "Before ", "Beyond ", "Despite ", "During ", "Except ",
        "For ", "In ", "On ", "Over ", "With ", "Without ", "Moreover ", "Furthermore ", "However ",
        "Nevertheless ", "Nonetheless ", "Pursuant to ", "According to ", "In terms of ", "Provisions of ",
        "provisions of ", "Should ", "Whether ", "Where ", "When ", "Does ", "Did ", "Do ",
        "Can ", "Could ", "Will ", "Would ", "Must ", "May ", "Had ", "Has ", "Have ", "Were ",
        "Was ", "Is ", "Are ", "If ", "Although ", "Because ", "Since ", "While ", "Until ",
        "Unless ", "Whereas ", "Given ", "Having ",
    ] {
        if text[work..core_start].starts_with(prefix) && {
            let after = &text[work + prefix.len()..core_start];
            after.split_whitespace().next().is_some_and(|w| w.eq_ignore_ascii_case("the"))
                || STATUTE_PART.find_screened(after).is_some_and(|m| m.start() == 0)
        } {
            work += prefix.len();
            break;
        }
    }
    let mut start = core_start - crate::text::without_article(&text[work..core_start]).len();
    if let Some(after_cw) = text[start..core_start].strip_prefix("Commonwealth ") {
        if let Some(next_word) = after_cw.split_whitespace().next() {
            if next_word.starts_with(char::is_uppercase)
                && !matches!(
                    next_word,
                    "of" | "Act" | "Bill" | "Code" | "Constitution" | "Electoral" | "Elections"
                        | "Powers" | "Places" | "Bank" | "Grants" | "Inscribed" | "Salaries"
                        | "Superannuation" | "Members" | "Aid" | "Employees" | "Serum"
                        | "Railways" | "Parliament" | "Government"
                )
            {
                start += "Commonwealth ".len();
            }
        }
    }
    let part = STATUTE_PART.find_screened(&text[start..core_start]).filter(|found| found.start() == 0).map_or(0, |found| found.end());
    let start = if part > 0 && text[start + part..core_start].starts_with(char::is_uppercase) { start + part } else { start };
    start
}

/// Advance `floor` past a blank line followed by a standalone 1–3 digit footnote number
/// (`"Workers\n\n133 Sharrment..."`, `"R v Shanahan:\n\n77 Walton..."`) so a PDF-split
/// preceding paragraph and footnote marker never bleed into the style.
fn blank_note_floor(text: &str, floor: usize, core_start: usize) -> usize {
    let window = &text[floor..core_start];
    if let Some(m) = crate::text::re_static!(r"\r?\n[ \t]*\r?\n[ \t]*\d{1,3}[ \t]+").find_iter(window).last() {
        let after = floor + m.end();
        if text[after..core_start].starts_with(|c: char| c.is_uppercase() || matches!(c, '\u{201c}' | '"')) {
            return after;
        }
    }
    floor
}

/// A treaty's title, read past its signature date ("Convention ..., 4 November
/// 1950, 213 UNTS 221") or over multi-clause titles with internal commas
/// ("International Covenant on Economic, Social and Cultural Rights").
pub(super) fn treaty_style_start(text: &str, core_start: usize, floor: usize) -> usize {
    let title_end = TRAILING_DATE.find_screened(&text[floor..core_start])
        .map_or(core_start, |date| floor + date.start());
    let start = statute_style_start(text, title_end, floor);
    if start < title_end {
        let nouns = ["Treaty", "Convention", "Protocol", "Charter", "Covenant", "Agreement", "Accord", "Declaration", "Statute"];
        let quals = [
            "United Nations", "Revised", "Consolidated", "Draft", "Amended", "Uniform", "Model", "Additional",
            "Vienna", "Geneva", "Hague", "Paris", "Berne", "Rome", "Warsaw", "Chicago", "Montreal", "Kyoto",
            "Stockholm", "Aarhus", "Maastricht", "Lisbon", "Amsterdam",
        ];
        let head = text[start..title_end].split_whitespace().next().unwrap_or("");
        if nouns.contains(&head) {
            let before = text[floor..start].trim_end_matches([' ', '\t']);
            if let Some(q) = quals.iter().find(|&&q| {
                before.strip_suffix(q).is_some_and(|pre| !pre.ends_with(|c: char| c.is_alphanumeric()))
            }) {
                let q_start = floor + before.len() - q.len();
                if let Some(clean) = style_span_start(text, q_start, title_end) {
                    if clean < start {
                        return clean;
                    }
                }
            }
        }
        return start;
    }
    let trimmed_end = floor + text[floor..title_end].trim_end_matches(|c: char| c == ',' || javascript_whitespace(c)).len();
    if trimmed_end == floor {
        return core_start;
    }
    let local_floor = styled_floor(text, floor, trimmed_end);
    let tail = &text[local_floor..trimmed_end];
    let treaty_re = crate::text::re_static!(
        r"\b(?:(?:International|Optional|Additional|United\s+Nations|Revised|Consolidated|European|Inter-American|American|African|Universal|Vienna|Geneva|Hague|Paris|Berne|Rome)\s+)?(?:Covenant|Convention|Treaty|Protocol|Charter|Agreement|Accord|Declaration)\s+(?:of|on|for|to|between|concerning|[Ee]stablishing|relating\s+to|regarding)\s+(?:(?:\p{Lu}[\p{L}\p{M}'’-]*|of|the|and|&|for|to|on|in|all|forms|establishing|including|between)(?:,\s+|\s+|$)){1,18}$"
    );
    if let Some(m) = treaty_re.find_iter(tail).last() {
        if let Some(clean) = style_span_start(text, local_floor + m.start(), trimmed_end) {
            if clean < title_end {
                return clean;
            }
        }
    }
    core_start
}

/// Fallback style for single-party / short-name EU court citations after a dated
/// judgment cue ("judgment of 15 February 2017, Natural Instinct ... (T-30/16, ...)",
/// "judgment of 25 January 2024 in MediaMarktSaturn, C-687/21, EU:C:...").
pub(super) fn eu_judgment_style_start(text: &str, core_start: usize, floor: usize) -> usize {
    let floor = styled_floor(text, paragraph_floor(text, floor, core_start), core_start);
    let prefix = text[floor..core_start].trim_end_matches(|c: char| javascript_whitespace(c) || matches!(c, ',' | '('));
    let search_from = crate::text::window_start(prefix, prefix.len(), 220);
    let tail = &prefix[search_from..];
    let cue_re = crate::text::re_static!(
        r"(?i)\b(?:(?:judgment|judgments|order|orders)\s+of\s+(?:the\s+(?:Court|General\s+Court|Grand\s+Chamber|[A-Z][a-z]+\s+Chamber)\s+of\s+)?\d{1,2}\s+(?:Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|June?|July?|Aug(?:ust)?|Sept?(?:ember)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?)\s+\d{4}(?:\s*,\s*|\s+in\s+)|Opinions?\s+(?:of\s+(?:Advocate\s+General|Judge|the\s+Court)\s+\p{Lu}[^\n,();]{1,40}\s+)?in\s+)"
    );
    let Some(m) = cue_re.find_iter(tail).last() else { return core_start };
    let after = &tail[m.end()..];
    let name = after.trim_start();
    if name.is_empty()
        || name.contains(';')
        || name.contains("\n\n")
        || name.split_whitespace().count() > 14
        || !name.starts_with(char::is_uppercase)
        || matches!(name.split_whitespace().next(), Some("Article" | "Art." | "Paragraph" | "Para." | "See" | "In"))
    {
        return core_start;
    }
    floor + search_from + m.end() + (after.len() - name.len())
}

/// A bibliography can end both the byline and the quoted title with a
/// period. Look for the preceding sentence break before those two stops.
/// The work grammar still has to match the author and the title together.
pub(super) fn work_prefix_end(text: &str, core_start: usize) -> usize {
    let from = crate::text::window_start(text, core_start, 600);
    let before = text[from..core_start].trim_end();
    let (title, opener) = match before.chars().next_back() {
        Some('"') => (&before[..before.len() - 1], '"'),
        Some('\u{201d}') => (before.trim_end_matches('\u{201d}'), '\u{201c}'),
        Some('\u{2019}') => (before.trim_end_matches('\u{2019}'), '\u{2018}'),
        Some('\u{00bb}') => (before.trim_end_matches('\u{00bb}'), '\u{00ab}'),
        _ => return core_start,
    };
    if let Some((byline, _)) = title.rsplit_once(opener) {
        let byline = byline.trim_end();
        if byline.ends_with('.') {
            return from + byline.len();
        }
    }
    from + before.len()
}

/// The author and work title a secondary source is styled with.
pub(super) fn work_style_start(text: &str, core_start: usize, floor: usize) -> usize {
    let end = work_prefix_end(text, core_start);
    work_style_start_above(text, core_start, styled_floor(text, floor, end.max(floor)))
}

/// [`work_style_start`] above a styled floor already found ([`styled_floor`]).
pub(super) fn work_style_start_above(text: &str, core_start: usize, floor: usize) -> usize {
    let floor = crate::text::re_static!(r"\r?\n[ \t]*\r?\n")
        .find_iter(&text[floor..core_start])
        .last()
        .map_or(floor, |m| floor + m.end());
    let has_quote = text[floor..core_start].contains(['"', '\u{201c}', '\u{201d}', '\u{00ab}', '\u{00bb}', '\'', '\u{2018}', '\u{2019}']);
    if has_quote {
        let quoted = matched_style_above(&*QUOTED_WORK, "work", text, core_start, floor);
        if quoted < core_start {
            // A blank line before a complete author and title separates
            // them from the preceding entry, even if it ended without a stop.
            if let Some(gap) = text[quoted..core_start].rfind("\n\n") {
                let start = quoted + gap + 2;
                let entry = matched_style_above(&*QUOTED_WORK, "work", text, core_start, start);
                if entry < core_start { return extend_quoted_author(text, entry, floor); }
            }
            return extend_quoted_author(text, quoted, floor);
        }
        // An unsigned work opens with its quoted title where the work begins: past
        // the floor, a note number and any signal, never in running text.
        let blank = text[floor..core_start].len() - text[floor..core_start].trim_start_matches(javascript_whitespace).len();
        if let Some(opening) = style_span_start(text, floor + blank, core_start) {
            if let Some(work) = QUOTED_TITLE.group_start("work", &text[opening..core_start]) {
                return extend_quoted_author(text, opening + work, floor);
            }
        }
    }
    // The author's and the plain title's styles are read above the floor found again from this one, whose window
    // reads its quotations from here.
    let floor = styled_floor(text, floor, core_start);
    let mut start = [(&*AUTHORED_WORK, floor), (&*PLAIN_WORK, floor)]
        .into_iter()
        .chain(text[floor..core_start].rfind('\n').map(|nl| (&*PLAIN_WORK, floor + nl + 1)))
        .map(|(pat, f)| matched_style_above(pat, "work", text, core_start, f))
        .find(|&s| s < core_start)
        .unwrap_or(core_start);
    if start < core_start && (start == floor || text[..start].ends_with('\n')) {
        let s = &text[start..core_start];
        let mut n = s.bytes().take_while(u8::is_ascii_digit).count();
        let plain = (1..=3).contains(&n);
        let mut dec = false;
        while n > 0 && s.as_bytes().get(n) == Some(&b'.') {
            let more = s[n + 1..].bytes().take_while(u8::is_ascii_digit).count();
            if more == 0 { break; }
            n += 1 + more;
            dec = true;
        }
        if plain || dec {
            let after = s[n..].trim_start_matches([' ', '\t']);
            if after.len() < s[n..].len() && after.starts_with(char::is_uppercase) {
                let next = start + s.len() - after.len();
                start = style_span_start(text, next, core_start).unwrap_or(next);
            }
        }
    }
    if let Some(after_word) = ["After ", "Also "].into_iter().find_map(|p| text[start..core_start].strip_prefix(p)) {
        let trimmed = after_word.trim_start();
        if trimmed.starts_with(char::is_uppercase) {
            return core_start - trimmed.len();
        }
    }
    start
}

/// Extend a quoted work title backward across an author byline separated by `. `
/// (`Surden, Harry. “ChatGPT...”`, `Bliss, John. “Teaching Law...”`) above `floor`.
fn extend_quoted_author(text: &str, style_start: usize, floor: usize) -> usize {
    if !text[style_start..].starts_with(['"', '\u{201c}', '\u{2018}', '\'']) {
        return style_start;
    }
    let lf = floor.max(crate::text::line_window_start(text, style_start, 80));
    let Some(body) = text[lf..style_start].trim_end_matches([' ', '\t']).strip_suffix('.') else {
        return style_start;
    };
    let rel = body.rfind([';', '\n']).map_or(0, |i| i + 1);
    let mut cand = body[rel..].trim_start_matches(|c: char| !c.is_alphanumeric());
    if let Some(sig) = SIGNAL_PREFIX.find_screened(cand).or_else(|| INTRODUCTORY_PREFIX.find_screened(cand)).filter(|m| m.start() == 0) {
        cand = cand[sig.end()..].trim_start();
    }
    let mut n = 0usize;
    let ok = cand.split_whitespace().all(|raw| {
        n += 1;
        let w = raw.trim_end_matches([',', '.']);
        let bad_first = n == 1 && matches!(w, "Court" | "Judge" | "Justice" | "Lord" | "Lady" | "Section" | "Article" | "Chapter" | "Part" | "Table" | "Figure" | "Note");
        n <= 5 && !bad_first && !w.is_empty() && (w.starts_with(char::is_uppercase)
            || matches!(w, "and" | "&" | "et" | "al" | "de" | "la" | "van" | "von" | "del" | "da"))
    });
    if ok && n > 0 { lf + body.len() - cand.len() } else { style_start }
}

/// Resolve conservative style and pre-link pinpoint bounds for an `online_grammar` URL citation.
pub(super) fn online_style_bounds(
    text: &str,
    core_start: usize,
    mut lead: usize,
    floor: usize,
) -> (usize, usize, Option<(usize, usize)>) {
    let author_year_title = re_static!(
        r"(?m)(?:^|[;\n])\s*(?P<work>[A-Z][\p{L}'’.-]+(?:[,\s]+(?:[A-Z][\p{L}'’.-]*|et\s+al\.?|&|and)){0,4}\s*\((?:18|19|20)\d{2}\)\s+[A-Z][^;\n.]{2,180})$"
    );
    let mut inner = None;
    let win_start = floor.max(crate::text::line_window_start(text, lead, 48));
    if let Some(rel_at) = text[win_start..lead].rfind(" at ") {
        let at_start = win_start + rel_at + 1;
        if text[win_start..win_start + rel_at].trim_end().ends_with([')', ',', ']', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9']) {
            if let Some((pins, phrase)) = crate::metadata::pinpoint_group(text, at_start, lead, false) {
                if !pins.is_empty() && text[phrase.end..lead].trim_matches(|c: char| matches!(c, '.' | ',' | ')') || c.is_whitespace()).is_empty() {
                    inner = Some((at_start, phrase.end));
                    lead = at_start;
                }
            }
        }
    }
    let direct = work_style_start(text, lead, floor);
    if direct < lead { return (direct, lead, inner); }
    let trimmed = text.get(floor..lead).map_or("", |s| s.trim_end_matches([' ', '\t']));
    let probe_end = if trimmed.is_empty() { None } else {
        let body = trimmed[..trimmed.len() - trimmed.chars().next_back().unwrap().len_utf8()].trim_end_matches([' ', '\t']);
        match trimmed.chars().next_back().unwrap() {
            '(' if lead == core_start && !body.is_empty() => Some(floor + body.len()),
            ':' if body.chars().next_back().is_some_and(|c| c.is_alphanumeric() || matches!(c, ')' | '"' | '\u{201d}' | '\u{2019}')) => Some(floor + body.len()),
            '.' | ',' if body.chars().next_back().is_some_and(|c| matches!(c, '"' | '\u{201d}' | '\u{2019}' | '\'' | ')')) => Some(floor + body.len()),
            _ => None,
        }
    };
    if let Some(pe) = probe_end {
        let probed = work_style_start(text, pe, floor);
        if probed < pe { return (probed, pe, inner); }
    }
    let end = probe_end.unwrap_or(floor + trimmed.len());
    let lf = floor.max(crate::text::line_window_start(text, end, 220));
    if let Some(m) = text.get(lf..end).and_then(|s| author_year_title.captures(s)).and_then(|c| c.name("work")) {
        return (lf + m.start(), end, inner);
    }
    (core_start, core_start, inner)
}

/// Past the label of a numbered paragraph and a leading "In" that open the
/// sentence a case is cited in ("In R v Oak-Elm, 2030 BCPC 512", "12. Smith
/// v Jones"): neither is part of its style of cause.
fn past_lead_in(text: &str, mut start: usize, core_start: usize) -> usize {
    for _ in 0..3 {
        let Some(matched) = CASE_LEAD_IN.find_screened(&text[start..core_start]) else { break };
        let lead = matched.end();
        if lead == 0 { break; }
        // A number alone is a list's paragraph column where a line begins or the row's citation before
        // it ends ("…, [2035] 2 SCR 91 12 Safilo Canada Inc. v. …"); after a word ("See 40 Days for Life
        // v. Dietrich") it is the name's own unless PDF page splitting fused a numbered footnote right after
        // a truncated body word ("can constitute an 44 Batistatos ... \n\n45 PNJ").
        let lead_str = &text[start..start + lead];
        if lead_str.trim_end() == "In" && crate::text::starts_ascii_ci(&text[start + lead..core_start], &["re ", "re:"]) {
            break;
        }
        let number = lead_str.chars().all(|character| character.is_ascii_digit()
            || character.is_whitespace() || ",.-–".contains(character));
        let prev_trimmed = text[..start].trim_end_matches([' ', '\t']);
        let after_word = prev_trimmed.ends_with(char::is_alphabetic);
        let split_footnote = number && after_word && {
            let trimmed_num = lead_str.trim();
            let an_mismatch = prev_trimmed
                .rsplit(|c: char| !c.is_ascii_alphabetic())
                .next()
                .is_some_and(|w| w.eq_ignore_ascii_case("an"))
                && !trimmed_num.starts_with('8')
                && !matches!(trimmed_num, "11" | "18");
            let three_digits = (1..=3).contains(&trimmed_num.len())
                && trimmed_num.bytes().all(|b| b.is_ascii_digit());
            let tail = &text[core_start..crate::text::window_end(text, core_start, 320)];
            let after_break = tail.find("\n\n").map(|p| &tail[p + 2..]);
            let starts_next_note = |after: &str, target: u32, require_upper: bool| {
                let s = after.trim_start_matches([' ', '\t']);
                let (head, rest) = s.split_at(s.bytes().take_while(|b| b.is_ascii_digit()).count());
                !head.is_empty()
                    && !head.starts_with('0')
                    && rest.starts_with(' ')
                    && (!require_upper || rest[1..].starts_with(|c: char| c.is_ascii_uppercase() || matches!(c, '"' | '\u{201c}' | '(')))
                    && head.parse::<u32>().ok() == Some(target)
            };
            let next_note = trimmed_num.parse::<u32>().ok().is_some_and(|n| {
                after_break.is_some_and(|after| starts_next_note(after, n + 1, false))
                    || (three_digits
                        && tail.match_indices(&['.', '\n'][..]).any(|(idx, delim)| {
                            let ok_boundary = if delim == "\n" {
                                true
                            } else {
                                let before = tail[..idx].trim_end();
                                before.ends_with(|c: char| matches!(c, ']' | ')') || c.is_ascii_digit())
                                    || before.rsplit(|c: char| !c.is_alphabetic()).next().is_some_and(|w| w.len() >= 4)
                            };
                            ok_boundary && starts_next_note(&tail[idx + 1..], n + 1, true)
                        }))
            });
            let broken_sentence = three_digits
                && after_break.is_some_and(|after| after.trim_start().starts_with(char::is_lowercase));
            let body_callout = three_digits
                && {
                    let pre = &text[crate::text::window_start(text, start, 700)..start];
                    pre.match_indices(trimmed_num).any(|(idx, _)| {
                        let before = pre[..idx].chars().next_back();
                        let after = pre[idx + trimmed_num.len()..].chars().next();
                        before.is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '.' | ',' | ')' | '\u{201d}' | '"'))
                            && after.is_some_and(|c| c.is_whitespace() || matches!(c, '.' | ',' | ';' | ':' | '(' | '\u{201d}' | '"'))
                    })
                };
            an_mismatch || next_note || broken_sentence || body_callout
        };
        if !(number && after_word && !split_footnote)
            && (text[start + lead..].starts_with(|character: char| character.is_uppercase() || character.is_ascii_digit())
                || starts_with_nobiliary_particle(&text[start + lead..]))
        {
            start += lead;
        } else {
            break;
        }
    }
    if let Some(after_word_lead) = ["After ", "Since "].into_iter().find_map(|p| text[start..core_start].strip_prefix(p).map(|_| p.len())) {
        let rest = text[start + after_word_lead..core_start].trim_start();
        if rest.starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit()) || starts_with_nobiliary_particle(rest) {
            return core_start - rest.len();
        }
    }
    start
}

fn starts_with_nobiliary_particle(s: &str) -> bool {
    ["de la ", "de ", "van der ", "van den ", "van ", "von ", "du "]
        .into_iter()
        .any(|p| s.starts_with(p) && s[p.len()..].starts_with(char::is_uppercase))
}

fn extend_nobiliary_particle(text: &str, start: usize, floor: usize) -> usize {
    if start <= floor {
        return start;
    }
    let before = &text[floor..start];
    for p in ["van der ", "van den ", "de la ", "van ", "von ", "de ", "du "] {
        if before.ends_with(p) {
            let p_start = start - p.len();
            let prev = text[floor..p_start].trim_end_matches(|c: char| c.is_whitespace());
            let prev_word = prev.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
            let valid_prev = prev.is_empty()
                || prev.ends_with(['(', '[', ';', ',', '.', ':', '\n', '\u{2014}', '\u{2013}'])
                || crate::text::matches_ascii_ci(prev_word, &["in", "see", "cf", "citing", "following", "after", "since", "per", "by", "like", "unlike", "also", "and", "or"]);
            if valid_prev {
                return p_start;
            }
        }
    }
    start
}

/// Where a style of cause or an Act's title can start: after a quotation, within its own
/// paragraph, and under a list of authorities' group heading. A heading word that ends the line
/// before the citation itself ("Food and Drug Regulations ⏎ CRC, c 870") is the title, not a heading.
fn paragraph_floor(text: &str, floor: usize, core_start: usize) -> usize {
    let floor = clamp_style_floor(text, floor, core_start);
    CASE_FLOOR.find_all(&text[floor..core_start])
        .filter_map(|found| floor_after(text, floor, core_start, floor + found.start()..floor + found.end()))
        .last().unwrap_or(floor)
}

/// Where a style can start after `found`, a `style.case-floor` match between `floor` and `core_start`.
fn floor_after(text: &str, floor: usize, core_start: usize, found: Hit) -> Option<usize> {
    let matched = &text[found.clone()];
    let at = if matched.starts_with('\n') { found.start + matched.len() - matched.trim_start().len() } else { found.end };
    // A word a name quotes ("Re Toys “R” Us (Canada) Ltd.") closes no quotation the name follows.
    if matched.starts_with(['\u{201d}', '"']) {
        let before = &text[floor..found.start];
        let quoted = before.rfind(['\u{201c}', '"']).map(|open| (&before[..open], &before[open..]));
        if quoted.is_some_and(|(lead, word)| word.chars().count() <= 13 && !word.contains(char::is_whitespace)
            && lead.strip_suffix(' ').is_some_and(|lead| lead.ends_with(char::is_alphabetic))) { return None; }
    }
    // A paragraph that goes on in lower case ("… Inc." then "v 1905393 …") is one name broken across
    // a page, not a new start.
    (!text[at..core_start].trim().is_empty()
        && (!text[at..].starts_with(char::is_lowercase) || starts_with_nobiliary_particle(&text[at..core_start]))).then_some(at)
}

/// A text's `style.case-floor` matches, found once for the many styles read back to its start.
/// A match reads nothing past its end (the grammar asserts nothing there), so each whole-text
/// match that ends before a core is one `&text[..core]` holds too; only the text after the last of
/// them is read again.
pub(super) struct CaseFloors<'t> {
    text: &'t str,
    queries: std::cell::Cell<u32>,
    found: OnceLock<Vec<Hit>>,
}

impl<'t> CaseFloors<'t> {
    pub(super) fn new(text: &'t str) -> Self {
        Self { text, queries: std::cell::Cell::new(0), found: OnceLock::new() }
    }

    /// [`paragraph_floor`] from the text's start.
    pub(super) fn paragraph_floor(&self, core_start: usize) -> usize {
        if self.found.get().is_none() {
            let n = self.queries.get();
            if n < 16 {
                self.queries.set(n + 1);
                return paragraph_floor(self.text, 0, core_start);
            }
        }
        let found = self.found.get_or_init(|| CASE_FLOOR.find_all(self.text).map(|found| found.range()).collect());
        let kept = found.partition_point(|hit| hit.end < core_start);
        let mut at = found[..kept].last().map_or(0, |hit| hit.end);
        let mut after = Vec::new();
        // The grammar matches no empty text, so each search starts where the last match ended.
        while let Some(next) = CASE_FLOOR.find_at(&self.text[..core_start], at).filter(|next| !next.is_empty()) {
            after.push(next.range());
            at = next.end();
        }
        after.into_iter().rev().chain(found[..kept].iter().rev().cloned())
            .find_map(|found| floor_after(self.text, 0, core_start, found)).unwrap_or(0)
    }
}

pub(crate) fn case_style_start(text: &str, core_start: usize, floor: usize) -> usize {
    case_style_start_above(text, core_start, paragraph_floor(text, floor, core_start))
}

/// [`case_style_start`] above a paragraph floor already found.
pub(super) fn case_style_start_above(text: &str, core_start: usize, floor: usize) -> usize {
    case_style_at(text, core_start, floor, 0)
}

fn case_style_at(text: &str, core_start: usize, orig_floor: usize, depth: u8) -> usize {
    if orig_floor >= core_start {
        return core_start;
    }
    // A style of cause opens after a sentence that ends before its signal ("… on the Crown. See
    // R v Oakes"); an abbreviation's period ("Mar. Overseas Corp.") is no sentence's end, nor is one before a
    // lowercase word ("Mobile Homes Inc. and Howard Geisler").
    // No style of cause runs back over a semicolon, which parts one citation from the next.
    // (The last that does, read from the citation back: each is read to the citation, so reading every one is
    // quadratic in the text before it.)
    let floor = STYLED_FLOOR
        .find_all(&text[orig_floor..core_start])
        .filter(|matched| {
            let raw = matched.as_str();
            let trimmed = raw.trim_end();
            let after_slice = &text[orig_floor + matched.end()..core_start];
            let after_trim = after_slice.trim_start();
            (raw.starts_with(';') && !starts_with_case_sub_style(after_slice))
                || (trimmed.ends_with('.')
                    && (!after_slice.starts_with(char::is_lowercase) || starts_with_nobiliary_particle(after_trim))
                    && !after_trim.starts_with("& ")
                    && !starts_with_versus(after_trim)
                    && ({
                        let sig_start = orig_floor + matched.end();
                        let mut sig_end = core_start.min(sig_start + 48);
                        while sig_end < core_start && !text.is_char_boundary(sig_end) {
                            sig_end += 1;
                        }
                        SIGNAL_PREFIX.find_screened(&text[sig_start..sig_end]).is_some()
                    }
                        || trimmed.strip_suffix('.').is_some_and(|head| {
                            let hb = head.as_bytes();
                            let margin = hb.len() >= 3 && hb[hb.len() - 2] == b'-'
                                && matches!(hb[hb.len() - 3], b'A'..=b'J')
                                && matches!(hb[hb.len() - 1], b'A'..=b'J');
                            margin
                                || head.ends_with(|character: char| {
                                    character.is_ascii_digit() || matches!(character, ')' | ']')
                                })
                                || (head.chars().count() >= 5
                                    && head.chars().all(char::is_alphabetic)
                                    && !ABBREVIATION_PERIODS.iter().any(|abbr| trimmed.eq_ignore_ascii_case(abbr)))
                        })))
        })
        .last()
        .map_or(orig_floor, |matched| orig_floor + matched.end());
    let floor = blank_note_floor(text, floor, core_start);
    let prefix = text[floor..core_start]
        .trim_end_matches(|character: char| javascript_whitespace(character) || character == ',');
    let Some(versus) = CASE_VERSUS.find_all(prefix).last() else {
        // A style of cause with one party ("Reference re Secession of Quebec")
        // has no versus token to anchor on.
        let mut start = matched_style_above(&*CASE_RE_STYLE, "name", text, core_start, floor);
        // A list's number set against the name it opens ("3.Re Pacific Exploration") is no part of it.
        let digits = text[start..core_start].len() - text[start..core_start].trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if (1..=4).contains(&digits) && text[start + digits..].starts_with('.')
            && text[start + digits + 1..core_start].starts_with(char::is_uppercase) { start += digits + 1; }
        // A name set in apposition ("WestJet, an Alberta Partnership, Re") starts before the words read.
        let before = text[..start].trim_end();
        if [", an", ", a"].iter().any(|tail| before.ends_with(tail)) { return core_start; }
        // A company form alone before ", Re" ("Partnership, Re") is a name's last word, its line broken off before it.
        let style = text[start..core_start].trim_end_matches(|character: char| character == ',' || character.is_whitespace());
        if style.strip_suffix(", Re").is_some_and(|name| COMPANY_FORM.is_match(name)) { return core_start; }
        let mut start = if start < core_start { past_lead_in(text, start, core_start) } else { start };
        if start < core_start && depth < 2 && starts_with_case_sub_style(&text[start..core_start]) {
            if let Some(before_semi) = text[orig_floor..start].trim_end_matches(javascript_whitespace).strip_suffix(';') {
                let prev_end = orig_floor + before_semi.trim_end_matches(javascript_whitespace).len();
                let cand = case_style_at(text, prev_end, orig_floor, depth + 1);
                if cand < prev_end {
                    start = cand;
                }
            }
        }
        return start;
    };
    // A surname can begin with lower-case particles ("v van der Berg").
    let mut right = prefix[versus.end()..].split_whitespace();
    let first = right.by_ref().take(4).find(|word| !super::PARTICLE.is_match(word));
    if !first.is_some_and(|word| word.starts_with(|c: char| c.is_uppercase() || c.is_numeric())) {
        return core_start;
    }
    let left_slice = &prefix[..versus.start()];
    let mut probe_from = 0usize;
    for _ in 0..3 {
        let Some(left) = CASE_LEFT.group_start("left", &left_slice[probe_from..]) else {
            return core_start;
        };
        let raw_start = floor + probe_from + left;
        let mut start = extend_nobiliary_particle(text, past_lead_in(text, raw_start, core_start), floor);
        let s = &text[start..core_start];
        let num_end = if s.starts_with('[') {
            s[1..].find(']').filter(|&i| i > 0 && s[1..1 + i].bytes().all(|b| b.is_ascii_digit())).map(|i| i + 2)
        } else {
            let n = s.bytes().take_while(|b| b.is_ascii_digit()).count();
            (n > 0).then_some(n)
        };
        if let Some(after_of) = num_end
            .and_then(|n| s[n..].strip_prefix(" of ").map(|_| start + n + 4))
            .filter(|&at| crate::metadata::pre_of_locator(text, floor, at).is_some())
        {
            start = after_of;
        }
        if start > floor && matches!(text.as_bytes()[start - 1], b'i' | b'e')
            && text[start..core_start].starts_with(char::is_uppercase)
            && (start - 1 == floor || !text[..start - 1].chars().next_back().is_some_and(char::is_alphanumeric))
        {
            start -= 1;
        }
        if let Some(clean_start) = style_span_start(text, start, core_start) {
            let mut result = clean_start;
            let before_semi = text[orig_floor..result].trim_end_matches(javascript_whitespace);
            if let Some(before_party) = before_semi.strip_suffix(';') {
                let prev_end = orig_floor + before_party.trim_end_matches(javascript_whitespace).len();
                if prev_end > orig_floor {
                    if starts_with_case_sub_style(&text[result..core_start]) {
                        if let Some(left) = CASE_LEFT.group_start("left", &text[orig_floor..prev_end]) {
                            let raw = extend_nobiliary_particle(text, past_lead_in(text, orig_floor + left, prev_end), orig_floor);
                            if let Some(joined) = style_span_start(text, raw, core_start) {
                                result = joined;
                            }
                        }
                    } else if depth < 2 && SIGNAL_PREFIX.find_screened(&text[result..core_start]).is_none() {
                        let cand = case_style_at(text, prev_end, orig_floor, depth + 1);
                        let prev = text.get(cand..prev_end).unwrap_or("").trim_end();
                        let bad_paren = prev.ends_with(')')
                            && prev.rsplit_once('(').is_some_and(|(_, p)| p.contains(',') || p.bytes().any(|b| b.is_ascii_digit()));
                        if cand < prev_end
                            && (CASE_VERSUS.is_match_screened(prev) || prev.starts_with("Re ") || prev.starts_with("In re"))
                            && !prev.ends_with(|c: char| c.is_ascii_digit())
                            && !prev.ends_with("unreported)")
                            && !crate::text::has_year_bytes(prev.as_bytes())
                            && !bad_paren
                        {
                            result = cand;
                        }
                    }
                }
            }
            return result;
        }
        let Some(sep) = left_slice[probe_from + left..].find([')', '(']) else {
            return core_start;
        };
        probe_from += left + sep + 1;
    }
    core_start
}

/// The case name or author written in front of a `supra`, `(n 4)` or U.S.
/// short form ("Jordan, supra note 4", "Roe, 410 U.S. at 153").
pub(super) fn antecedent_name(text: &str, core_start: usize, floor: usize) -> Option<Hit> {
    let floor = styled_floor(text, floor, core_start);
    let captures = ANTECEDENT_NAME.captures_screened(&text[floor..core_start])?;
    let name = captures.name("name")?;
    let mut start = past_lead_in(text, style_span_start(text, floor + name.start(), core_start)?, core_start);
    let end = floor + name.end();
    // Removing a signal can consume the entire captured name.
    if start >= end { return None; }
    const PROSE_PREAMBLES_CI: &[&str] = &[
        "in the ", "this ", "the ", "court in ", "decision in ", "judgment in ", "case of ", "di dalam kes ",
    ];
    while start < end {
        let rest = &text[start..end];
        let matched_len = PROSE_PREAMBLES_CI.iter()
            .find(|p| rest.get(..p.len()).is_some_and(|head| head.eq_ignore_ascii_case(p)))
            .map(|p| p.len())
            .or_else(|| rest.starts_with("Supreme ").then_some("Supreme ".len()));
        let Some(len) = matched_len else { break };
        let tail = &rest[len..];
        let ok = tail.chars().next().is_some_and(char::is_uppercase)
            && !["Matter of ", "the Matter of ", "Re ", "re "].iter().any(|p| tail.starts_with(p));
        if !ok { break; }
        start += len;
    }
    if start >= end { return None; }
    let end = trim_style_end(text, start, end);
    (start < end).then_some(start..end)
}

/// A style span ends before the comma and spaces that join it to the core.
pub(super) fn trim_style_end(text: &str, start: usize, end: usize) -> usize {
    fn trim(s: &str) -> &str {
        s.trim_end_matches(|c: char| javascript_whitespace(c) || matches!(c, ',' | '[' | '(' | '<'))
    }
    let mut s = trim(&text[start..end]);
    for suffix in ["reported as", "reported in"] {
        let cut = s.len().saturating_sub(suffix.len());
        if cut > 0
            && s.as_bytes()[cut..].eq_ignore_ascii_case(suffix.as_bytes())
            && matches!(s.as_bytes()[cut - 1], b' ' | b'\t' | b'\r' | b'\n' | b',')
        {
            s = trim(&s[..cut]);
            break;
        }
    }
    start + s.len()
}

pub(crate) fn span(text: &str, range: Hit) -> Span {
    Span {
        text: text[range.clone()].to_owned(),
        start: range.start,
        end: range.end,
    }
}

/// The introductory signal immediately in front of `start`, normalized.
pub(super) fn signal(text: &str, floor: usize, start: usize) -> Option<Span> {
    if floor >= start {
        return None;
    }
    let win_start = floor.max(crate::text::window_start(text, start, 80));
    let slice = text.get(win_start..start)?;
    let trimmed = slice.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':'));
    let last_b = *trimmed.as_bytes().last()?;
    if !(last_b.is_ascii_alphabetic() || last_b == b'.' || last_b >= 0x80) {
        return None;
    }
    let captures = INTRODUCTORY_SIGNAL.captures_screened(slice)?;
    let whole = captures.get(0)?;
    if win_start > floor
        && whole.start() == 0
        && !matches!(
            text[..win_start].chars().next_back(),
            Some(';' | '(' | ':' | '.' | ',' | '\n' | '\u{2014}' | '\u{2013}')
        )
    {
        return None;
    }
    let matched = captures.name("signal")?;
    let mut normalized = String::with_capacity(matched.len());
    for word in matched.as_str().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        if !normalized.is_empty() { normalized.push(' '); }
        normalized.extend(word.chars().flat_map(char::to_lowercase));
    }
    let normalized = if normalized.contains("e g") { normalized.replace("e g", "eg") } else { normalized };
    Some(Span {
        start: win_start + matched.start(),
        end: win_start + matched.end(),
        text: normalized,
    })
}
