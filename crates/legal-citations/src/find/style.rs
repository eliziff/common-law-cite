//! Style-of-cause, Act-title, secondary-work-title, and signal boundary discovery.

use super::{
    Hit, ANTECEDENT_NAME, AUTHORED_WORK, CASE_FLOOR, CASE_LEAD_IN, CASE_LEFT, CASE_RE_STYLE,
    CASE_VERSUS, COMPANY_FORM, INTRODUCTORY_PREFIX, INTRODUCTORY_SIGNAL, ONLINE_SOURCE,
    PLAIN_WORK, QUOTED_TITLE, QUOTED_WORK, SIGNAL_PREFIX, STATUTE_PART, STATUTE_TITLE,
    STYLE_FLOOR, TRAILING_DATE,
};
use crate::model::Span;
use crate::prefilter::GroupStart;
use crate::text::{grammar_re, in_word_list, javascript_whitespace, word_list, rfind_ascii_versus};
use std::sync::OnceLock;

/// Move `start` past a footnote number and leading signal; reject spans opening inside parens.
pub(super) fn style_span_start(text: &str, mut start: usize, core_start: usize) -> Option<usize> {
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
        let first_len = window.bytes().take_while(u8::is_ascii_alphabetic).count();
        let first_word = &window[..first_len];
        let can_sig = crate::text::matches_ascii_ci(first_word, crate::text::word_list("style_signal_words"));
        let can_intro = crate::text::matches_ascii_ci(first_word, word_list("style_intro_words"));
        if !can_sig && !can_intro { break; }
        let Some(signal) = can_sig.then(|| SIGNAL_PREFIX.find_screened(window)).flatten()
            .or_else(|| can_intro.then(|| INTRODUCTORY_PREFIX.find_screened(window)).flatten())
        else { break };
        // In "See v. City of Seattle", See is the entire left party.
        if CASE_VERSUS.find_screened(&window[signal.end()..]).is_some_and(|v| v.start() == 0) { break; }
        start += signal.end();
    }
    if let Some(dot) = text[start..core_start].find(". ") {
        let after_dot = &text[start + dot + 2..core_start];
        if after_dot.as_bytes().first().is_some_and(u8::is_ascii_uppercase) {
            let first_word = &after_dot[..after_dot.bytes().take_while(u8::is_ascii_alphabetic).count()];
            if crate::text::matches_ascii_ci(first_word, word_list("style_intro_words"))
                && !CASE_VERSUS.find_screened(after_dot).is_some_and(|v| v.start() == 0)
            {
                if let Some(sig) = INTRODUCTORY_PREFIX.find_screened(after_dot).filter(|m| m.start() == 0) {
                    start += dot + 2 + sig.end();
                }
            }
        }
    }
    let depth = text[start..core_start].bytes().try_fold(0i32, |d, b| match b { b'(' => Some(d + 1), b')' => (d > 0).then_some(d - 1), _ => Some(d) })?;
    (depth == 0).then_some(start)
}

/// For every byte of `window`, whether it sits outside quotes, parentheses, brackets, and URLs.
pub(crate) fn top_level(window: &str) -> Vec<bool> {
    let masked: Vec<_> = if window.contains("://") || window.contains("www.") {
        ONLINE_SOURCE.find_all(window).map(|m| m.start()..m.end()).collect()
    } else { Vec::new() };
    let (mut pos, mut round, mut square, mut curly, mut smart, mut straight, mut mi) =
        (vec![false; window.len() + 1], 0u32, 0u32, 0u32, false, false, 0usize);
    let top = |s: bool, t: bool, r: u32, q: u32, c: u32| !s && !t && r == 0 && q == 0 && c == 0;
    for (index, ch) in window.char_indices() {
        while mi < masked.len() && index >= masked[mi].end { mi += 1; }
        if masked.get(mi).is_some_and(|r| r.contains(&index)) { continue; }
        pos[index] = top(smart, straight, round, square, curly);
        let q = smart || straight;
        match ch {
            '\u{201c}' => smart = true, '\u{201d}' => smart = false, '"' => straight = !straight,
            '(' if !q => round += 1, ')' if !q => round = round.saturating_sub(1),
            '[' if !q => square += 1, ']' if !q => square = square.saturating_sub(1),
            '{' if !q => curly += 1, '}' if !q => curly = curly.saturating_sub(1),
            _ => {}
        }
    }
    pos[window.len()] = top(smart, straight, round, square, curly);
    pos
}

/// Reverse iterator over `style.floor` matches in `window`.
fn for_each_styled_floor_rev(window: &str, mut f: impl FnMut(usize, usize) -> bool) {
    if !window.as_bytes().iter().any(|&b| matches!(b, b';' | b'.' | b'!' | b'?')) { return; }
    let mut stack = [(0usize, 0usize); 32];
    let mut n = 0usize;
    let mut spill: Option<Vec<(usize, usize)>> = None;
    for m in STYLE_FLOOR.find_iter(window) {
        let pair = (m.start(), m.end());
        if let Some(v) = &mut spill { v.push(pair); }
        else if n < stack.len() { stack[n] = pair; n += 1; }
        else {
            let mut v = Vec::with_capacity(64);
            v.extend_from_slice(&stack);
            v.push(pair);
            spill = Some(v);
        }
    }
    let slice = spill.as_deref().unwrap_or(&stack[..n]);
    for &(ms, me) in slice.iter().rev() { if f(ms, me) { return; } }
}

/// Advance `floor` past the last semicolon or sentence end outside quotes before the anchor.
pub(crate) fn styled_floor(text: &str, floor: usize, core_start: usize) -> usize {
    let floor = clamp_style_floor(text, floor, core_start);
    let (window, mut result) = (&text[floor..core_start], floor);
    if !window.as_bytes().iter().any(|&b| matches!(b, b';' | b'.' | b'!' | b'?')) { return floor; }
    let has_quote = window.as_bytes().iter().any(|&b| b == b'"' || b == 0xE2);
    let quoted_cell = std::cell::OnceCell::new();
    for_each_styled_floor_rev(window, |ms, me| {
        let quoted = if has_quote {
            quoted_cell.get_or_init(|| crate::text::quotation_spans(window)).as_slice()
        } else { &[] };
        if quoted.iter().any(|q| q.start < ms && me <= q.end)
            || ends_no_sentence(&window[ms..me], &window[me..], &text[floor + me..])
        { return false; }
        result = floor + me;
        true});
    result
}

#[inline]
fn clamp_style_floor(text: &str, floor: usize, core_start: usize) -> usize {
    const MAX_STYLE_WINDOW: usize = 600;
    if core_start.saturating_sub(floor) <= MAX_STYLE_WINDOW { return floor; }
    let min_floor = crate::text::window_start(text, core_start, MAX_STYLE_WINDOW);
    text.get(min_floor..core_start).and_then(|s| s.find('\n').map(|nl| min_floor + nl + 1)).unwrap_or(min_floor).max(floor)
}

fn starts_with_versus(s: &str) -> bool {
    ["v.", "v ", "vs.", "vs ", "Vs.", "Vs ", "Vrs.", "Vrs "].iter().any(|p| s.starts_with(p))
}

fn starts_with_case_sub_style(s: &str) -> bool {
    crate::text::starts_ascii_ci(s.trim_start(), &["ex parte ", "ex rel ", "ex rel.", "ex p.", "ex p ", "in re "])
}

/// Whether a `style.floor` hit does not end a sentence (abbreviation, sub-style, or title punctuation before `(`).
fn ends_no_sentence(matched: &str, after: &str, rest: &str) -> bool {
    let matched = matched.trim_end();
    if matched == ";" && starts_with_case_sub_style(after) { return true; }
    let after_trim = after.trim_start();
    matched.ends_with('.')
        && (after.starts_with(|c: char| c == '(' || (c.is_lowercase() && !starts_with_nobiliary_particle(after_trim)))
            || after_trim.starts_with("& ") || starts_with_versus(after_trim)
            || (crate::text::matches_ascii_ci(matched, crate::text::word_list("style_abbreviations"))
                && !SIGNAL_PREFIX.find_screened(after).is_some_and(|hit| hit.start() == 0)))
        || matched.ends_with(['?', '!']) && rest.starts_with('(')
}

pub(super) fn scope_floor(scopes: &[usize], at: usize) -> usize {
    scopes[..scopes.partition_point(|&start| start <= at)].last().copied().unwrap_or(0)
}

#[inline]
pub(super) fn has_versus_cue(bytes: &[u8]) -> bool {
    bytes.windows(3).any(|w| {
        (matches!(w[0], b' ' | b'\t' | b'\n' | b'\r' | b'(') || w[0] >= 0x80) && matches!(w[1], b'v' | b'V' | b'c' | b'C')
            && (matches!(w[2], b' ' | b'\t' | b'\n' | b'\r' | b'.' | b's' | b'S' | b'e' | b'E' | b'r' | b'R') || w[2] >= 0x80)
    })
}

#[inline]
fn trim_trailing_comma(slice: &str) -> &str {
    let t = slice.trim_end();
    t.strip_suffix(',').map_or(t, str::trim_end)
}

#[inline]
pub(super) fn has_paired_quote(slice: &str) -> bool {
    let b = slice.as_bytes();
    if b.contains(&b'"') { return true; }
    let mut single_on_line = 0u32;
    let (mut has_guill_open, mut has_guill_close) = (false, false);
    let mut i = 0usize;
    while i < b.len() {
        match b[i] {
            b'\'' => {
                single_on_line += 1;
                if single_on_line >= 2 { return true; }
            }
            b'\n' => single_on_line = 0,
            0xC2 if i + 1 < b.len() => match b[i + 1] {
                0xAB => { has_guill_open = true; if has_guill_close { return true; } }
                0xBB => { has_guill_close = true; if has_guill_open { return true; } }
                _ => {}
            },
            0xE2 if i + 2 < b.len() && b[i + 1] == 0x80 => match b[i + 2] {
                0x9C | 0x9D => return true,
                0x98 | 0x99 => {
                    single_on_line += 1;
                    if single_on_line >= 2 { return true; }
                }
                _ => {}
            },
            _ => {}
        }
        i += 1;
    }
    false
}

#[inline]
pub(super) fn has_quoted_work_near_end(slice: &str) -> bool {
    if !has_paired_quote(slice) { return false; }
    let t = slice.trim_end();
    if t.contains(['"', '\u{201c}', '\u{201d}']) { return true; }
    let last_line = t.rsplit('\n').next().unwrap_or(t);
    last_line.rfind(['\'', '\u{2018}', '\u{2019}', '\u{00bb}'])
        .is_some_and(|q| last_line[q..].chars().count() <= 122)
}

#[inline]
fn has_comma_cap(slice: &str) -> bool {
    let b = slice.as_bytes();
    for pos in memchr::memchr_iter(b',', b) {
        let mut i = pos + 1;
        while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n') { i += 1; }
        if i < b.len() && (b[i].is_ascii_uppercase() || b[i].is_ascii_digit() || b[i] >= 0x80) { return true; }
    }
    false
}

pub(super) fn authored_work_start(slice: &str) -> Option<usize> {
    let trimmed = trim_trailing_comma(slice);
    (trimmed.len() >= 4 && has_comma_cap(trimmed))
        .then(|| AUTHORED_WORK.group_start("work", trimmed)).flatten()
}

fn plain_work_start(slice: &str) -> Option<usize> {
    let trimmed = trim_trailing_comma(slice);
    (!trimmed.is_empty()).then(|| PLAIN_WORK.group_start("work", trimmed)).flatten()
}

pub(super) fn authored_work_above(text: &str, core_start: usize, floor: usize) -> usize {
    authored_work_start(&text[floor..core_start]).and_then(|s| style_span_start(text, floor + s, core_start)).unwrap_or(core_start)
}

fn plain_work_above(text: &str, core_start: usize, floor: usize) -> usize {
    plain_work_start(&text[floor..core_start]).and_then(|s| style_span_start(text, floor + s, core_start)).unwrap_or(core_start)
}

/// [`matched_style`] above a styled floor already found ([`styled_floor`]).
pub(super) fn matched_style_above(pattern: &impl GroupStart, group: &str, text: &str, core_start: usize, floor: usize) -> usize {
    pattern.group_start(group, &text[floor..core_start])
        .and_then(|s| style_span_start(text, floor + s, core_start)).unwrap_or(core_start)
}

/// Start of the Act title preceding a statute citation, past any leading Part or Division.
pub(crate) fn statute_style_start(text: &str, core_start: usize, floor: usize) -> usize {
    statute_style_start_above(text, core_start, paragraph_floor(text, floor, core_start))
}

/// [`statute_style_start`] above a paragraph floor already found.
pub(super) fn statute_style_start_above(text: &str, core_start: usize, paragraph: usize) -> usize {
    let floor = styled_floor(text, paragraph, core_start);
    let floor = crate::text::rfind_blank_line_end(&text[floor..core_start]).map_or(floor, |end| floor + end);
    let floor = floor.max(crate::text::window_start(text, core_start, 240));
    if !text[floor..core_start].as_bytes().iter().any(|&b| b.is_ascii_uppercase() || b >= 0x80) { return core_start; }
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
    for &prefix in crate::text::word_list("style_lead_prefixes") {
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
    if let Some(next_word) = text[start..core_start].strip_prefix("Commonwealth ").and_then(|r| r.split_whitespace().next()) {
        if next_word.starts_with(char::is_uppercase) && !in_word_list("style_commonwealth_keep", next_word) {
            start += "Commonwealth ".len();
        }
    }
    let part = STATUTE_PART.find_screened(&text[start..core_start]).filter(|f| f.start() == 0).map_or(0, |f| f.end());
    if part > 0 && text[start + part..core_start].starts_with(char::is_uppercase) { start + part } else { start }
}

#[inline]
pub(super) fn prev_token(s: &str, cur: usize) -> (Option<usize>, usize, &str) {
    if s.is_ascii() {
        let ws = s.as_bytes()[..cur].iter().rposition(u8::is_ascii_whitespace);
        let start = ws.map_or(0, |w| w + 1);
        return (ws, start, &s[start..cur]);
    }
    let ws = s[..cur].rfind(char::is_whitespace);
    let start = ws.map_or(0, |w| w + s[w..].chars().next().map_or(1, char::len_utf8));
    (ws, start, &s[start..cur])
}

/// Advance `floor` past a blank line followed by a standalone 1–3 digit footnote number.
fn blank_note_floor(text: &str, floor: usize, core_start: usize) -> usize {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        regex::Regex::new(r"\n[ \t]*\r?[ \t]*\n[ \t]*\d{1,3}[ \t]+").expect("blank note floor"));
    let window = &text[floor..core_start];
    if !window.as_bytes().windows(2).any(|w| matches!(w, b"\n\n" | b"\n\r" | b"\n " | b"\n\t")) { return floor; }
    RE.find_iter(window).filter_map(|m| {
        let after = floor + m.end();
        text[after..core_start].starts_with(|ch: char| ch.is_uppercase() || matches!(ch, '\u{201c}' | '"')).then_some(after)
    }).last().unwrap_or(floor)
}

/// Start of a treaty title, past its signature date or across multi-clause comma titles.
pub(super) fn treaty_style_start(text: &str, core_start: usize, floor: usize) -> usize {
    let title_end = TRAILING_DATE.find_screened(&text[floor..core_start]).map_or(core_start, |date| floor + date.start());
    let start = statute_style_start(text, title_end, floor);
    if start < title_end {
        let head = text[start..title_end].split_whitespace().next().unwrap_or("");
        if in_word_list("style_treaty_nouns", head) {
            let before = text[floor..start].trim_end_matches([' ', '\t']);
            if let Some(q_start) = word_list("style_treaty_quals").iter().find(|&&q| {
                before.strip_suffix(q).is_some_and(|pre| !pre.ends_with(|c: char| c.is_alphanumeric()))
            }).map(|&q| floor + before.len() - q.len()) {
                if let Some(clean) = style_span_start(text, q_start, title_end).filter(|&c| c < start) { return clean; }
            }
        }
        return start;
    }
    let trimmed_end = floor + text[floor..title_end].trim_end_matches(|c: char| c == ',' || javascript_whitespace(c)).len();
    if trimmed_end == floor { return core_start; }
    let local_floor = styled_floor(text, floor, trimmed_end);
    if let Some(m) = grammar_re!("style.treaty-tail").find_iter(&text[local_floor..trimmed_end]).last() {
        if let Some(clean) = style_span_start(text, local_floor + m.start(), trimmed_end).filter(|&c| c < title_end) { return clean; }
    }
    core_start
}

/// Fallback style start for EU court citations after a dated judgment/order/opinion cue.
pub(super) fn eu_judgment_style_start(text: &str, core_start: usize, floor: usize) -> usize {
    let floor = styled_floor(text, paragraph_floor(text, floor, core_start), core_start);
    let prefix = text[floor..core_start].trim_end_matches(|c: char| javascript_whitespace(c) || matches!(c, ',' | '('));
    let search_from = crate::text::window_start(prefix, prefix.len(), 220);
    let tail = &prefix[search_from..];
    let Some(m) = grammar_re!("style.eu-judgment-cue").find_iter(tail).last() else { return core_start };
    let after = &tail[m.end()..];
    let name = after.trim_start();
    if name.is_empty() || name.contains(';') || crate::text::has_blank_line(name) || name.split_whitespace().count() > 14
        || !name.starts_with(char::is_uppercase)
        || matches!(name.split_whitespace().next(), Some("Article" | "Art." | "Paragraph" | "Para." | "See" | "In"))
    { return core_start; }
    floor + search_from + m.end() + (after.len() - name.len())
}

/// Find the sentence break before a bibliography byline and quoted title.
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
    if let Some((byline, _)) = title.rsplit_once(opener).filter(|(b, _)| b.trim_end().ends_with('.')) {
        return from + byline.trim_end().len();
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
    let floor = crate::text::rfind_blank_line_end(&text[floor..core_start]).map_or(floor, |end| floor + end);
    if has_quoted_work_near_end(&text[floor..core_start]) {
        let quoted = matched_style_above(&*QUOTED_WORK, "work", text, core_start, floor);
        if quoted < core_start { return extend_quoted_author(text, quoted, floor); }
        // Unsigned work starting with its quoted title.
        let blank = text[floor..core_start].len() - text[floor..core_start].trim_start_matches(javascript_whitespace).len();
        if let Some(opening) = style_span_start(text, floor + blank, core_start) {
            if let Some(work) = QUOTED_TITLE.group_start("work", &text[opening..core_start]) {
                return extend_quoted_author(text, opening + work, floor);
            }
        }
    }
    let floor = styled_floor(text, floor, core_start);
    let mut start = if text[floor..core_start].as_bytes().contains(&b',') { authored_work_above(text, core_start, floor) }
        else { core_start };
    if start >= core_start {
        start = plain_work_above(text, core_start, floor);
        if start >= core_start {
            if let Some(nl) = text[floor..core_start].rfind('\n') { start = plain_work_above(text, core_start, floor + nl + 1); }
        }
    }
    if start < core_start && (start == floor || text[..start].ends_with('\n')) {
        let s = &text[start..core_start];
        let mut n = crate::text::count_digits(s.as_bytes(), 0, s.len());
        let plain = (1..=3).contains(&n);
        let mut dec = false;
        while n > 0 && s.as_bytes().get(n) == Some(&b'.') {
            let more = crate::text::count_digits(s.as_bytes(), n + 1, s.len());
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
        if trimmed.starts_with(char::is_uppercase) { return core_start - trimmed.len(); }
    }
    start
}

/// Extend a quoted work title backward across an author byline ending in `. `.
fn extend_quoted_author(text: &str, style_start: usize, floor: usize) -> usize {
    if !text[style_start..].starts_with(['"', '\u{201c}', '\u{2018}', '\'']) { return style_start; }
    let lf = floor.max(crate::text::line_window_start(text, style_start, 80));
    let Some(body) = text[lf..style_start].trim_end_matches([' ', '\t']).strip_suffix('.') else { return style_start };
    let rel = body.rfind([';', '\n']).map_or(0, |i| i + 1);
    let mut cand = body[rel..].trim_start_matches(|c: char| !c.is_alphanumeric());
    if let Some(sig) = SIGNAL_PREFIX.find_screened(cand).or_else(|| INTRODUCTORY_PREFIX.find_screened(cand)).filter(|m| m.start() == 0) {
        cand = cand[sig.end()..].trim_start();
    }
    let mut n = 0usize;
    let ok = cand.split_whitespace().all(|raw| {
        n += 1;
        let w = raw.trim_end_matches([',', '.']);
        let bad_first = n == 1 && in_word_list("style_author_bad_first", w);
        n <= 5 && !bad_first && !w.is_empty() && (w.starts_with(char::is_uppercase) || in_word_list("style_author_connectors", w))});
    if ok && n > 0 { lf + body.len() - cand.len() } else { style_start }
}

/// Resolve conservative style and pre-link pinpoint bounds for an `online_grammar` URL citation.
pub(super) fn online_style_bounds(
    text: &str, core_start: usize, mut lead: usize, floor: usize,
) -> (usize, usize, Option<(usize, usize)>) {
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
    let (direct, trimmed) = (work_style_start(text, lead, floor), text.get(floor..lead).map_or("", |s| s.trim_end_matches([' ', '\t'])));
    if direct < lead { return (direct, lead, inner); }
    let probe_end = trimmed.chars().next_back().and_then(|last| {
        let body = trimmed[..trimmed.len() - last.len_utf8()].trim_end_matches([' ', '\t']);
        let ok = match last {
            '(' => lead == core_start && !body.is_empty(),
            ':' => body.chars().next_back().is_some_and(|c| c.is_alphanumeric() || matches!(c, ')' | '"' | '\u{201d}' | '\u{2019}')),
            '.' | ',' => body.chars().next_back().is_some_and(|c| matches!(c, '"' | '\u{201d}' | '\u{2019}' | '\'' | ')')),
            _ => false,
        };
        ok.then_some(floor + body.len())});
    if let Some(pe) = probe_end {
        let probed = work_style_start(text, pe, floor);
        if probed < pe { return (probed, pe, inner); }
    }
    let end = probe_end.unwrap_or(floor + trimmed.len());
    let lf = floor.max(crate::text::line_window_start(text, end, 220));
    if let Some(m) = text.get(lf..end).and_then(|s| grammar_re!("style.online-author-year").captures(s)).and_then(|c| c.name("work")) {
        return (lf + m.start(), end, inner);
    }
    (core_start, core_start, inner)
}

fn starts_with_next_note(after: &str, target: u32, require_upper: bool) -> bool {
    let s = after.trim_start_matches([' ', '\t']);
    let (head, rest) = s.split_at(s.bytes().take_while(u8::is_ascii_digit).count());
    !head.is_empty() && !head.starts_with('0') && rest.starts_with(' ')
        && (!require_upper || rest[1..].starts_with(|c: char| c.is_ascii_uppercase() || matches!(c, '"' | '\u{201c}' | '(')))
        && head.parse::<u32>().ok() == Some(target)
}

fn is_split_footnote_number(text: &str, start: usize, core_start: usize, prev_trimmed: &str, trimmed_num: &str) -> bool {
    let an_mismatch = prev_trimmed.rsplit(|c: char| !c.is_ascii_alphabetic()).next()
        .is_some_and(|w| w.eq_ignore_ascii_case("an"))
        && !trimmed_num.starts_with('8') && !matches!(trimmed_num, "11" | "18");
    if an_mismatch { return true; }
    let three_digits = (1..=3).contains(&trimmed_num.len()) && trimmed_num.bytes().all(|b| b.is_ascii_digit());
    let tail = &text[core_start..crate::text::window_end(text, core_start, 320)];
    let after_break = tail.find("\n\n").map(|p| &tail[p + 2..]);
    if three_digits && after_break.is_some_and(|a| a.trim_start().starts_with(char::is_lowercase)) { return true; }
    let next_note = trimmed_num.parse::<u32>().ok().is_some_and(|n| {
        after_break.is_some_and(|a| starts_with_next_note(a, n + 1, false))
            || (three_digits && tail.match_indices(&['.', '\n'][..]).any(|(idx, delim)| {
                let ok = delim == "\n" || {
                    let b = tail[..idx].trim_end();
                    b.ends_with(|c: char| matches!(c, ']' | ')') || c.is_ascii_digit())
                        || b.rsplit(|c: char| !c.is_alphabetic()).next().is_some_and(|w| w.len() >= 4)
                };
                ok && starts_with_next_note(&tail[idx + 1..], n + 1, true)
            }))
    });
    next_note || (three_digits && {
        let pre = &text[crate::text::window_start(text, start, 700)..start];
        pre.match_indices(trimmed_num).any(|(idx, _)| {
            let (before, after) = (pre[..idx].chars().next_back(), pre[idx + trimmed_num.len()..].chars().next());
            before.is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '.' | ',' | ')' | '\u{201d}' | '"'))
                && after.is_some_and(|c| c.is_whitespace() || matches!(c, '.' | ',' | ';' | ':' | '(' | '\u{201d}' | '"'))
        })
    })
}

/// Skip a leading paragraph label and `In` ahead of a case style.
fn past_lead_in(text: &str, mut start: usize, core_start: usize) -> usize {
    for _ in 0..3 {
        let slice = &text[start..core_start];
        let sb = slice.as_bytes();
        let may_lead = sb.first().is_some_and(|&b| b.is_ascii_digit() || matches!(b, b'[' | b'(')
            || sb.get(..2).is_some_and(|p| matches!(p, b"TA" | b"Ta" | b"Ca" | b"Pa" | b"Pi" | b"Au" | b"an"
                | b"Al" | b"In" | b"As" | b"Li" | b"Un" | b"Fo" | b"Co")));
        if !may_lead { break; }
        let Some(lead) = CASE_LEAD_IN.find_screened(slice).map(|m| m.end()).filter(|&l| l > 0) else { break };
        let lead_str = &text[start..start + lead];
        if lead_str.trim_end() == "In" && crate::text::starts_ascii_ci(&text[start + lead..core_start], &["re ", "re:"]) {
            break;
        }
        let number = lead_str.chars().all(|c| c.is_ascii_digit() || c.is_whitespace() || ",.-–".contains(c));
        let prev_trimmed = text[..start].trim_end_matches([' ', '\t']);
        let after_word = prev_trimmed.ends_with(char::is_alphabetic);
        let skip_num = !number || !after_word || is_split_footnote_number(text, start, core_start, prev_trimmed, lead_str.trim());
        let after = &text[start + lead..];
        if skip_num && (after.starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit())
            || starts_with_nobiliary_particle(after))
        { start += lead; } else { break; }
    }
    if let Some(len) = ["After ", "Since "].into_iter().find_map(|p| text[start..core_start].strip_prefix(p).map(|_| p.len())) {
        let rest = text[start + len..core_start].trim_start();
        if rest.starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit()) || starts_with_nobiliary_particle(rest) {
            return core_start - rest.len();
        }
    }
    start
}

const NOBILIARY_PARTICLES: &[&str] = &["van der ", "van den ", "de la ", "van ", "von ", "de ", "du "];

fn starts_with_nobiliary_particle(s: &str) -> bool {
    NOBILIARY_PARTICLES.iter().any(|p| s.starts_with(p) && s[p.len()..].starts_with(char::is_uppercase))
}

fn extend_nobiliary_particle(text: &str, start: usize, floor: usize) -> usize {
    if start <= floor { return start; }
    let before = &text[floor..start];
    for p in NOBILIARY_PARTICLES {
        if before.ends_with(p) {
            let p_start = start - p.len();
            let prev = text[floor..p_start].trim_end_matches(char::is_whitespace);
            let prev_word = prev.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
            if prev.is_empty() || prev.ends_with(['(', '[', ';', ',', '.', ':', '\n', '\u{2014}', '\u{2013}'])
                || crate::text::matches_ascii_ci(prev_word, &["in", "see", "cf", "citing", "following", "after", "since", "per", "by", "like", "unlike", "also", "and", "or"])
            { return p_start; }
        }
    }
    start
}

/// Start of a style or Act title: after a quotation, within its paragraph, and under a group heading.
fn paragraph_floor(text: &str, floor: usize, core_start: usize) -> usize {
    let floor = clamp_style_floor(text, floor, core_start);
    let window = &text[floor..core_start];
    if !CASE_FLOOR.may_match(window) { return floor; }
    CASE_FLOOR.find_all(window)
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

/// Cached `style.case-floor` matches for a text, reused across many styles.
pub(super) struct CaseFloors<'t> {
    text: &'t str,
    queries: std::cell::Cell<u32>,
    found: OnceLock<Vec<Hit>>,
}

impl<'t> CaseFloors<'t> {
    pub(super) fn new(text: &'t str) -> Self { Self { text, queries: std::cell::Cell::new(0), found: OnceLock::new() } }

    /// [`paragraph_floor`] from the text's start.
    pub(super) fn paragraph_floor(&self, core_start: usize) -> usize {
        if self.found.get().is_none() && self.queries.get() < 16 {
            self.queries.set(self.queries.get() + 1);
            return paragraph_floor(self.text, 0, core_start);
        }
        let found = self.found.get_or_init(|| CASE_FLOOR.find_all(self.text).map(|found| found.range()).collect());
        let kept = found.partition_point(|hit| hit.end < core_start);
        let (mut at, mut after) = (kept.checked_sub(1).map_or(0, |i| found[i].end), Vec::new());
        while let Some(next) = CASE_FLOOR.find_at(&self.text[..core_start], at).map(|m| m.range()).filter(|r| !r.is_empty()) {
            at = next.end;
            after.push(next);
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

fn find_last_versus(prefix: &str) -> Option<Hit> {
    if !prefix.is_ascii() { return CASE_VERSUS.find_all(prefix).last().map(|m| m.range()); }
    rfind_ascii_versus(prefix, false).map(|(s, e)| s..e)
}

fn case_style_at(text: &str, core_start: usize, orig_floor: usize, depth: u8) -> usize {
    if orig_floor >= core_start { return core_start; }
    let mut floor = orig_floor;
    let window = &text[orig_floor..core_start];
    for_each_styled_floor_rev(window, |ms, me| {
        let raw = &window[ms..me];
        let trimmed = raw.trim_end();
        let after_slice = &text[orig_floor + me..core_start];
        let after_trim = after_slice.trim_start();
        let ok = (raw.starts_with(';') && !starts_with_case_sub_style(after_slice)) || (trimmed.ends_with('.')
                && (!after_slice.starts_with(char::is_lowercase) || starts_with_nobiliary_particle(after_trim))
                && !after_trim.starts_with("& ") && !starts_with_versus(after_trim)
                && (trimmed.strip_suffix('.').is_some_and(|head| {
                        let hb = head.as_bytes();
                        let margin = hb.len() >= 3 && hb[hb.len() - 2] == b'-'
                            && matches!(hb[hb.len() - 3], b'A'..=b'J') && matches!(hb[hb.len() - 1], b'A'..=b'J');
                        margin || head.ends_with(|c: char| c.is_ascii_digit() || matches!(c, ')' | ']'))
                            || (head.chars().count() >= 5 && head.chars().all(char::is_alphabetic)
                                && !crate::text::matches_ascii_ci(trimmed, crate::text::word_list("style_abbreviations")))
                    }) || (after_slice.as_bytes().first().is_some_and(|b| matches!(b.to_ascii_lowercase(),
                        b'a' | b'b' | b'c' | b'd' | b'e' | b'f' | b'o' | b'q' | b'r' | b's'))
                        && SIGNAL_PREFIX.find_screened(&text[orig_floor + me..crate::text::window_end(text, orig_floor + me, 48).min(core_start)]).is_some())));
        if ok { floor = orig_floor + me; true } else { false }
    });
    let floor = blank_note_floor(text, floor, core_start);
    let prefix = text[floor..core_start].trim_end_matches(|c: char| javascript_whitespace(c) || c == ',');
    let Some(versus) = has_versus_cue(prefix.as_bytes()).then(|| find_last_versus(prefix)).flatten() else {
        // A style of cause with one party ("Reference re Secession of Quebec")
        // has no versus token to anchor on.
        static SINGLE_PARTY_PRE: std::sync::LazyLock<aho_corasick::AhoCorasick> = std::sync::LazyLock::new(|| {
            crate::prefilter::dfa_ac(false, [
                "Re", "re", "Ex ", "ex ", "Matter", "matter", "Estate", "estate", "Renvoi",
                "Limited", "Partnership", "Ltd", "Ltée", "Inc", "Corp", "LLP", "LLC", "LP", "L.P", "ULC",
            ])});
        if !SINGLE_PARTY_PRE.is_match(prefix) { return core_start; }
        let mut start = matched_style_above(&*CASE_RE_STYLE, "name", text, core_start, floor);
        let sb = &text[start..core_start];
        let digits = crate::text::count_digits(sb.as_bytes(), 0, sb.len());
        if (1..=4).contains(&digits) && sb.as_bytes().get(digits) == Some(&b'.')
            && sb[digits + 1..].starts_with(char::is_uppercase) { start += digits + 1; }
        // A name set in apposition ("WestJet, an Alberta Partnership, Re") starts before the words read.
        let before = text[..start].trim_end();
        if [", an", ", a"].iter().any(|tail| before.ends_with(tail)) { return core_start; }
        // A company form alone before ", Re" ("Partnership, Re") is a name's last word, its line broken off before it.
        let style = text[start..core_start].trim_end_matches(|character: char| character == ',' || character.is_whitespace());
        if style.strip_suffix(", Re").is_some_and(|name| COMPANY_FORM.is_match(name)) { return core_start; }
        let mut start = if start < core_start { past_lead_in(text, start, core_start) } else { start };
        if start < core_start && depth < 2 && starts_with_case_sub_style(&text[start..core_start]) {
            if let Some(prev_end) = prev_before_semicolon(text, orig_floor, start) {
                let cand = case_style_at(text, prev_end, orig_floor, depth + 1);
                if cand < prev_end { start = cand; }
            }
        }
        return start;
    };
    // A surname can begin with lower-case particles ("v van der Berg").
    let mut right = prefix[versus.end..].split_whitespace();
    let first = right.by_ref().take(4).find(|word| {
        !word.as_bytes().first().is_some_and(u8::is_ascii_lowercase) || !super::PARTICLE.is_match(word)});
    if !first.is_some_and(|word| word.starts_with(|c: char| c.is_uppercase() || c.is_numeric())) { return core_start; }
    let left_slice = &prefix[..versus.start];
    let mut probe_from = 0usize;
    for _ in 0..3 {
        let Some(left) = case_left_start(&left_slice[probe_from..]) else {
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
        if let Some(after_of) = num_end.and_then(|n| s[n..].strip_prefix(" of ").map(|_| start + n + 4))
            .filter(|&at| crate::metadata::pre_locator(text, floor, at, false).is_some())
        { start = after_of; }
        if start > floor && matches!(text.as_bytes()[start - 1], b'i' | b'e')
            && text[start..core_start].starts_with(char::is_uppercase)
            && (start - 1 == floor || !text[..start - 1].chars().next_back().is_some_and(char::is_alphanumeric))
        { start -= 1; }
        if let Some(clean_start) = style_span_start(text, start, core_start) {
            let mut result = clean_start;
            if let Some(prev_end) = prev_before_semicolon(text, orig_floor, result).filter(|&p| p > orig_floor) {
                if starts_with_case_sub_style(&text[result..core_start]) {
                    if let Some(left) = case_left_start(&text[orig_floor..prev_end]) {
                        let raw = extend_nobiliary_particle(text, past_lead_in(text, orig_floor + left, prev_end), orig_floor);
                        if let Some(joined) = style_span_start(text, raw, core_start) { result = joined; }
                    }
                } else if depth < 2 && SIGNAL_PREFIX.find_screened(&text[result..core_start]).is_none() {
                    let cand = case_style_at(text, prev_end, orig_floor, depth + 1);
                    let prev = text.get(cand..prev_end).unwrap_or("").trim_end();
                    let bad_paren = prev.ends_with(')')
                        && prev.rsplit_once('(').is_some_and(|(_, p)| p.contains(',') || p.bytes().any(|b| b.is_ascii_digit()));
                    if cand < prev_end && (CASE_VERSUS.is_match_screened(prev) || prev.starts_with("Re ") || prev.starts_with("In re"))
                        && !prev.ends_with(|c: char| c.is_ascii_digit()) && !prev.ends_with("unreported)")
                        && !crate::text::has_year_bytes(prev.as_bytes()) && !bad_paren
                    { result = cand; }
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

fn case_left_start(slice: &str) -> Option<usize> {
    let s = slice.trim_end();
    (!s.is_empty()).then(|| CASE_LEFT.group_start("left", s)).flatten()
}

fn prev_before_semicolon(text: &str, orig_floor: usize, end: usize) -> Option<usize> {
    let before = text[orig_floor..end].trim_end_matches(javascript_whitespace).strip_suffix(';')?;
    Some(orig_floor + before.trim_end_matches(javascript_whitespace).len())
}

/// A citation's preceding case name or author (`Jordan, supra note 4`, `Roe, 410 U.S. at 153`).
pub(super) fn antecedent_name(text: &str, core_start: usize, floor: usize) -> Option<Hit> {
    let trimmed = trim_trailing_comma(&text[floor..core_start]);
    let Some(&last_b) = trimmed.as_bytes().last() else { return None };
    if last_b < 0x80 && !(last_b.is_ascii_alphanumeric() || matches!(last_b, b'.' | b'\'' | b'&' | b'-' | b')' | b'"')) {
        return None;
    }
    let floor = styled_floor(text, floor, core_start);
    let captures = ANTECEDENT_NAME.captures_screened(&text[floor..core_start])?;
    let name = captures.name("name")?;
    let mut start = past_lead_in(text, style_span_start(text, floor + name.start(), core_start)?, core_start);
    let end = floor + name.end();
    // Removing a signal can consume the entire captured name.
    if start >= end { return None; }
    while start < end {
        let rest = &text[start..end];
        let matched_len = crate::text::word_list("prose_preambles_ci").iter()
            .find(|p| rest.get(..p.len()).is_some_and(|head| head.eq_ignore_ascii_case(p)))
            .map_or_else(|| rest.starts_with("Supreme ").then_some(8), |p| Some(p.len()));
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
    if start >= end { return start; }
    fn trim(s: &str) -> &str { s.trim_end_matches(|c: char| javascript_whitespace(c) || matches!(c, ',' | '[' | '(' | '<')) }
    let mut s = trim(&text[start..end]);
    for suffix in ["reported as", "reported in"] {
        let cut = s.len().saturating_sub(suffix.len());
        if cut > 0 && s.as_bytes()[cut..].eq_ignore_ascii_case(suffix.as_bytes())
            && matches!(s.as_bytes()[cut - 1], b' ' | b'\t' | b'\r' | b'\n' | b',')
        {
            s = trim(&s[..cut]);
            break;
        }
    }
    start + s.len()
}

pub(crate) fn span(text: &str, range: Hit) -> Span {
    Span { text: text[range.clone()].to_owned(), start: range.start, end: range.end }
}

/// The introductory signal immediately in front of `start`, normalized.
pub(super) fn signal(text: &str, floor: usize, start: usize) -> Option<Span> {
    if floor >= start { return None; }
    let win_start = floor.max(crate::text::window_start(text, start, 80));
    let slice = text.get(win_start..start)?;
    let trimmed = slice.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | '.'));
    let tb = trimmed.as_bytes();
    let last_b = *tb.last()?;
    if !last_b.is_ascii_alphabetic() { return None; }
    let mut w_start = tb.len();
    while w_start > 0 && tb[w_start - 1].is_ascii_alphabetic() { w_start -= 1; }
    if !crate::text::matches_ascii_ci(&trimmed[w_start..], word_list("style_signal_tail_words")) { return None; }
    let captures = INTRODUCTORY_SIGNAL.captures_screened(slice)?;
    let whole = captures.get(0)?;
    if win_start > floor && whole.start() == 0
        && !matches!(text[..win_start].chars().next_back(), Some(';' | '(' | ':' | '.' | ',' | '\n' | '\u{2014}' | '\u{2013}'))
    { return None; }
    let matched = captures.name("signal")?;
    let mut normalized = String::with_capacity(matched.len());
    for word in matched.as_str().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        if !normalized.is_empty() { normalized.push(' '); }
        normalized.extend(word.chars().flat_map(char::to_lowercase));
    }
    let text = if normalized.contains("e g") { normalized.replace("e g", "eg") } else { normalized };
    Some(Span { start: win_start + matched.start(), end: win_start + matched.end(), text })
}
