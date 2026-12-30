//! Text utilities: JS coordinates/whitespace ([`legal_text`]) and Python grammar helpers.

pub use legal_text::*;

#[inline]
pub(crate) fn is_year_bytes(bytes: &[u8]) -> bool {
    bytes.len() == 4 && matches!(&bytes[..2], b"16" | b"17" | b"18" | b"19" | b"20") && bytes[2..].iter().all(u8::is_ascii_digit)
}

/// Whether `bytes[pos..pos + 4]` is an ASCII four-digit year in `1700..=2099`.
#[inline]
pub(crate) fn is_recent_year_bytes(bytes: &[u8], pos: usize) -> bool {
    bytes.get(pos..pos + 4).is_some_and(|w| matches!(&w[..2], b"17" | b"18" | b"19" | b"20") && w[2..].iter().all(u8::is_ascii_digit))
}
pub(crate) fn without_article(title: &str) -> &str {
    strip_prefix_ascii_ci(title, "the").and_then(|a| { let r = a.trim_start(); (!r.is_empty() && r.len() < a.len()).then_some(r) }).unwrap_or(title)
}
#[inline] pub(crate) fn strip_prefix_ascii_ci<'a>(s: &'a str, p: &str) -> Option<&'a str> { s.get(..p.len()).filter(|h| h.eq_ignore_ascii_case(p)).map(|_| &s[p.len()..]) }
#[inline] pub(crate) fn strip_suffix_ascii_ci<'a>(s: &'a str, p: &str) -> Option<&'a str> { let c = s.len().checked_sub(p.len())?; s.get(c..).filter(|t| t.eq_ignore_ascii_case(p)).map(|_| &s[..c]) }
#[inline]
fn canon_jur(j: &str) -> &str {
    if j.eq_ignore_ascii_case("sct") { "uk-sc" } else if j.eq_ignore_ascii_case("nir") { "uk-ni" } else if j.eq_ignore_ascii_case("gb") { "uk" } else { j }
}
#[inline]
pub(crate) fn jurisdiction_within(jurisdiction: &str, parent: &str) -> bool {
    let (j, p) = (canon_jur(jurisdiction), canon_jur(parent));
    j.eq_ignore_ascii_case(p) || strip_prefix_ascii_ci(j, p).is_some_and(|rest| rest.starts_with('-'))
}
#[inline]
pub(crate) fn fold_eq(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.bytes().filter(u8::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase())
            .eq(b.bytes().filter(u8::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()))
    } else { fold(a) == fold(b) }
}
#[inline] pub(crate) fn is_ascii_digits(s: &str) -> bool { !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) }
#[inline] pub(crate) fn in_year_range(start: Option<u16>, end: Option<u16>, year: u16) -> bool { start.is_none_or(|s| s <= year) && end.is_none_or(|e| year <= e) }
/// Python's `\s` and `str.isspace`: Unicode whitespace and ASCII information separators.
pub(crate) fn python_whitespace(c: char) -> bool { c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c) }
/// First char boundary from `at - bytes` before `at`.
pub(crate) fn window_start(text: &str, at: usize, bytes: usize) -> usize { (at.saturating_sub(bytes)..at).find(|&s| text.is_char_boundary(s)).unwrap_or(at) }
/// Char boundary up to `bytes` after `at` (rounded up).
pub(crate) fn window_end(text: &str, at: usize, bytes: usize) -> usize {
    let mut end = at.saturating_add(bytes).min(text.len());
    while end < text.len() && !text.is_char_boundary(end) { end += 1; }
    end
}
/// Whether `text` contains a blank line (`\n\n` or `\r\n\r\n`).
#[inline] pub(crate) fn has_blank_line(text: &str) -> bool { text.contains("\n\n") || text.contains("\r\n\r\n") }
/// Whether `text[start..end]` is whole words: no letter or digit runs on at either side.
pub(crate) fn whole_words(text: &str, start: usize, end: usize) -> bool {
    !text[..start].chars().next_back().is_some_and(char::is_alphanumeric)
        && !text[end..].chars().next().is_some_and(char::is_alphanumeric)
}

/// NFKC with typographic quotes, dashes, and NBSP folded to ASCII and BOMs dropped.
pub(crate) fn plain_typography(text: &str) -> std::borrow::Cow<'_, str> {
    use unicode_normalization::UnicodeNormalization;
    if text.is_ascii() { return std::borrow::Cow::Borrowed(text); }
    let fold_char = |c: char| match c {
        '\u{2018}'..='\u{201b}' => Some('\''), '\u{201c}'..='\u{201e}' => Some('"'),
        '\u{2010}'..='\u{2014}' => Some('-'), '\u{00a0}' => Some(' '), '\u{feff}' => None, _ => Some(c),
    };
    if text.chars().all(|c| c.is_ascii() || matches!(c, '\u{2018}'..='\u{201e}' | '\u{2010}'..='\u{2014}' | '\u{00a0}' | '\u{feff}')) {
        return text.chars().filter_map(fold_char).collect::<String>().into();
    }
    text.nfkc().filter_map(fold_char).collect::<String>().into()
}
/// Zero-allocation four-digit year extractor into a 4-byte stack buffer.
#[inline]
pub(crate) fn four_digit_year_str<'a>(value: &str, buf: &'a mut [u8; 4]) -> Option<&'a str> {
    let mut n = 0usize;
    for &b in value.as_bytes() {
        if b.is_ascii_digit() { if n == 4 { return None; } buf[n] = b; n += 1; }
    }
    // SAFETY: all 4 bytes are ASCII digits.
    (n == 4).then(|| unsafe { std::str::from_utf8_unchecked(&buf[..4]) })
}
/// Declare lazily compiled Rust-syntax grammar statics from `grammar-corpus.bin`.
macro_rules! rust_entries {
    ($($vis:vis $name:ident => $entry:expr),* $(,)?) => {
        $($vis static $name: ::std::sync::LazyLock<::regex::Regex> = ::std::sync::LazyLock::new(||
            legal_grammar::compile_rust_table_entry($entry).unwrap_or_else(|e| panic!("{e}")));)*
    };
}
pub(crate) use rust_entries;
/// A table entry compiled as an ECMAScript (linear-time) grammar.
pub(crate) fn linear(id: &str) -> legal_grammar::CompiledEcmascriptGrammar { legal_grammar::compile_ecmascript_table_entry(id).unwrap_or_else(|e| panic!("{e}")) }
/// A table entry compiled as a backtracking grammar.
pub(crate) fn backtracking(id: &str) -> legal_grammar::CompiledGrammar { legal_grammar::compile_table_entry(id).unwrap_or_else(|e| panic!("{e}")) }
fn is_crown_folded(folded: &str) -> bool {
    in_word_list("crown_folded", folded.split_once(" in right of ").map_or(folded, |(h, _)| h))
}
fn with_folded_words(name: &str, f: impl FnOnce(&str) -> bool) -> bool {
    if name.is_ascii() && name.len() <= 96 {
        let (mut buf, mut len, mut in_word) = ([0u8; 96], 0usize, false);
        for &b in name.as_bytes() {
            if b.is_ascii_alphanumeric() {
                if !in_word && len > 0 { buf[len] = b' '; len += 1; }
                buf[len] = b.to_ascii_lowercase(); len += 1; in_word = true;
            } else { in_word = false; }
        }
        // SAFETY: `buf[..len]` contains only ASCII lowercase alphanumerics and spaces.
        return f(unsafe { std::str::from_utf8_unchecked(&buf[..len]) });
    }
    f(&legal_text::folded_words(name).join(" "))
}
fn generic_party_folded(f: &str) -> bool {
    is_crown_folded(f) || in_word_list("generic_party", f)
        || word_list("generic_party_prefixes").iter().any(|p| f.starts_with(p))
        || f.ends_with(" court") || f.ends_with(" tribunal")
}
/// A party that names no case of its own: Crown, state/people, AG, geography, or institution.
pub(crate) fn generic_party(name: &str) -> bool { with_folded_words(name, generic_party_folded) }
/// The Crown as a party writes it (`R`, `Regina`, `Her Majesty the Queen`, `Sa Majesté le Roi`).
pub(crate) fn crown(name: &str) -> bool { with_folded_words(name, is_crown_folded) }
pub(crate) fn title_initials_match(title: &str, raw: &str) -> bool {
    let stripped = without_article(raw.trim()).trim();
    let head = [" Act", " Code", " Law", " Rules", " Order", " Regulation", " Statute", " Ordinance"]
        .iter().find_map(|s| stripped.strip_suffix(s)).unwrap_or(stripped).trim();
    if !(2..=10).contains(&head.len()) || !head.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
        || head.bytes().filter(u8::is_ascii_uppercase).count() < 2
        || in_word_list("title_initials_skip", head) || head.bytes().all(|b| matches!(b, b'I' | b'V' | b'X'))
    { return false; }
    let mut initials = title.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.as_bytes().first());
    head.bytes().filter(u8::is_ascii_uppercase).all(|l| initials.any(|i| i.eq_ignore_ascii_case(&l)))
}
const EDITORIAL_PREFIXES: &[&str] = &[
    "unpublished", "unreported", "forthcoming", "archived", "sic", "emphasis", "my emphasis", "our emphasis",
    "citation", "footnote", "translated", "translation", "ellipsis", "omitted", "internal quotation",
    "brackets", "alteration", "soulignement", "notes omises", "non publi\u{00e9}", "notre traduction",
    "date of use", "signed", "or ",
];
/// Zero-regex superset of `bracket.editorial` (`[emphasis added]`, `[forthcoming]`, `[on file]`, `[sic]`, etc.).
pub(crate) fn is_editorial(text: &str) -> bool {
    let t = text.trim_start();
    starts_ascii_ci(t, EDITORIAL_PREFIXES)
        || strip_prefix_ascii_ci(t, "on").is_some_and(|r| r.starts_with(char::is_whitespace) && starts_ascii_ci(r.trim_start(), &["file"]))
}

const EXPL_VERBS: &[&str] = &[
    "addressing", "adopting", "affirming", "applying", "approving", "citing", "collecting", "comparing", "concluding", "declining", "defining", "denying", "describing", "discussing",
    "distinguishing", "emphasizing", "emphasising", "explaining", "finding", "holding", "interpreting", "noting", "observing", "providing", "quoting", "recognizing", "recognising",
    "rejecting", "relying", "reporting", "reviewing", "ruling", "stating", "suggesting", "taking", "upholding", "see", "accord", "where", "which",
];
const EXPL_MOD_NOUNS: &[&str] = &["emphasis", "emphases", "quotation", "citation", "citations", "alteration", "alterations", "footnote", "footnotes", "bracket", "brackets", "punctuation", "ellipsis", "ellipses", "reference", "references"];
const EXPL_MOD_VERBS: &[&str] = &["added", "omitted", "supplied", "original", "altered", "removed", "deleted", "mine", "ours"];

/// Zero-alloc fast equivalent of `parenthetical.explanation`.
pub(crate) fn is_explanation(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() { return false; }
    // 1. Introductory explanation verb + non-empty tail, or `cleaned up`.
    if let Some(ws) = bytes.iter().position(u8::is_ascii_whitespace) {
        let (first, rest) = (&text[..ws], text[ws..].trim_start());
        if !rest.is_empty() && (matches_ascii_ci(first, EXPL_VERBS)
            || (first.eq_ignore_ascii_case("cleaned") && rest.eq_ignore_ascii_case("up"))) { return true; }
    }
    // 2. Quoted clause of 5+ words (`"..."` / `“...”` / `«...»`).
    for (idx, ch) in text.char_indices() {
        if matches!(ch, '"' | '\u{201c}' | '\u{00ab}') {
            let (mut words, mut in_w) = (0usize, false);
            for c in text[idx + ch.len_utf8()..].chars() {
                if matches!(c, '"' | '\u{201d}' | '\u{00bb}') { break; }
                if c.is_whitespace() { in_w = false; }
                else if !in_w { words += 1; in_w = true; if words >= 5 { return true; } }
            }
        }
    }
    // 3. Emphasis/alteration/omission or short participial clause.
    let (mut saw_mod, mut has_paren, mut clause_hit, mut prev) = (false, false, false, "");
    let (mut word_idx, mut i) = (0usize, 0usize);
    while i < bytes.len() {
        if matches!(bytes[i], b'(' | b')') { has_paren = true; }
        if !bytes[i].is_ascii_alphabetic() { i += 1; continue; }
        let s = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() { i += 1; }
        if clause_hit { return true; }
        let w = &text[s..i];
        if !saw_mod && matches_ascii_ci(w, EXPL_MOD_NOUNS) { saw_mod = true; }
        else if saw_mod && matches_ascii_ci(w, EXPL_MOD_VERBS) { return true; }
        if !has_paren && (1..=7).contains(&word_idx)
            && ((matches_ascii_ci(prev, &["recognizing", "recognising"]) && w.eq_ignore_ascii_case("that"))
                || (prev.eq_ignore_ascii_case("was") && w.eq_ignore_ascii_case("not"))
                || (prev.eq_ignore_ascii_case("is") && matches_ascii_ci(w, &["not", "whether"]))
                || matches_ascii_ci(w, &["denied", "considered", "requires"]))
        {
            if !text[i..].trim_start().is_empty() { return true; }
            clause_hit = true;
        }
        prev = w; word_idx += 1;
    }
    false
}
pub(crate) fn is_date_bracket(text: &str) -> bool {
    let (mut count, mut has_year, mut has_day, mut has_month) = (0usize, false, false, false);
    for raw in text.split_whitespace() {
        count += 1;
        if count > 4 { return false; }
        let alnum = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        has_year |= is_year_bytes(alnum.as_bytes());
        has_day |= (1..=2).contains(&alnum.len()) && is_ascii_digits(alnum);
        let alpha = raw.trim_matches(|c: char| !c.is_alphabetic());
        has_month |= crate::v2::vocab::is_month(alpha);
    }
    has_year && has_day && has_month
}
/// Zero-regex equivalent of `shortform.splitter`: `\s*\[(?<short>[^\[\]]{2,60})\]\s*\.?\s*$`.
fn find_short_form_suffix(text: &str) -> Option<(usize, &str)> {
    let te = text.trim_end();
    let bc = te.strip_suffix('.').map_or(te, str::trim_end).strip_suffix(']')?;
    let open = bc.rfind('[')?;
    let inner = &bc[open + 1..];
    (!inner.contains(']') && (2..=60).contains(&inner.chars().count())).then(|| (text[..open].trim_end().len(), inner))
}
pub(crate) fn explicit_short_form_label(text: &str) -> Option<&str> {
    let lbl = find_short_form_suffix(text)?.1.trim();
    let mut prev_tab = false;
    if lbl.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).any(|w| {
        let bad = prev_tab && w.as_bytes()[0].is_ascii_digit();
        prev_tab = w.eq_ignore_ascii_case("tab");
        bad
    }) { return None; }
    Some(lbl)
}

const LEG_SHORT_NOUNS: &[&str] = &[
    "Act", "Code", "Law", "Rules", "Regulation", "Regulations", "Ordinance", "Constitution",
    "Convention", "Charter", "Treaty", "Protocol", "Statute", "Order", "Decree", "Schedule", "Ain",
];
const DATED_LEG_NOUNS: &[&str] = &[
    "Act", "Code", "Law", "Regulation", "Regulations", "Rules", "Ordinance", "Loi",
    "Constitution", "Convention", "Charter", "Treaty", "Directive", "Protocol", "Bill",
];

#[inline]
fn starts_year_ws(s: &str) -> bool {
    s.as_bytes().get(..5).is_some_and(|b| b[..4].iter().all(u8::is_ascii_digit) && b[4].is_ascii_whitespace())
}
#[inline]
fn strip_the_opt(s: &str) -> (&str, bool) {
    s.strip_prefix("the ").or_else(|| s.strip_prefix("The ")).map_or((s, false), |a| (a.trim_start(), true))
}
fn strip_lead_kw<'a>(s: &'a str, kws: &[&str], seps: &[char]) -> Option<&'a str> {
    kws.iter().find_map(|kw| {
        let after = strip_prefix_ascii_ci(s, kw)?;
        let ap = after.strip_prefix(seps).unwrap_or(after);
        let aw = ap.trim_start();
        (aw.len() < ap.len()).then_some(aw)
    })
}
/// Zero-regex equivalent of `attach.defined-term` (zero cross-thread `regex_automata::Pool` contention!).
fn parse_defined_term_zero_regex(cand: &str, leg: bool) -> Option<&str> {
    const HEREIN: &[&str] = &["hereinafter", "herein", "hereafter", "ci-après", "ci-apres"];
    const REF_AS: &[&str] = &["referred to as ", "cited as ", "known as ", "called "];
    const D_Q: &[char] = &['"', '\u{201c}', '\u{201d}', '\u{00ab}', '\u{00bb}'];
    const S_Q: &[char] = &['\'', '\u{2018}', '\u{2019}'];
    let (mut rest, mut has_lead, mut is_for_in_short, mut had_the_only) = (cand, false, false, false);
    if let Some(a) = strip_lead_kw(rest, HEREIN, &[':', ',']) {
        rest = strip_prefix_ascii_ci(a, "also ").map_or(a, str::trim_start);
        rest = REF_AS.iter().find_map(|p| strip_prefix_ascii_ci(rest, p)).map_or(rest, str::trim_start);
        (rest, has_lead) = (strip_the_opt(rest).0, true);
    } else if let Some(a) = REF_AS[..3].iter().find_map(|p| strip_prefix_ascii_ci(strip_prefix_ascii_ci(rest, "also ").map_or(rest, str::trim_start), p)) {
        (rest, has_lead) = (strip_the_opt(a.trim_start()).0, true);
    } else if let Some(a) = strip_lead_kw(rest, &["for short", "in short"], &[',']) {
        (rest, has_lead, is_for_in_short) = (strip_the_opt(a).0, true, true);
    } else {
        (rest, had_the_only) = strip_the_opt(rest);
    }
    // 1. Quoted short form (`"..."`, `“...”`, `«...»`, `'...'`, `‘...’`, or mixed quotes when `has_lead`).
    let (fc, lc) = (rest.chars().next()?, rest.chars().next_back()?);
    let (d_o, d_c) = (matches!(fc, '"' | '\u{201c}' | '\u{00ab}'), matches!(lc, '"' | '\u{201d}' | '\u{00bb}'));
    let (s_o, s_c) = (matches!(fc, '\'' | '\u{2018}'), matches!(lc, '\'' | '\u{2019}'));
    if rest.len() > fc.len_utf8() + lc.len_utf8() {
        let inner = &rest[fc.len_utf8()..rest.len() - lc.len_utf8()];
        if (2..=60).contains(&inner.chars().count()) {
            let (no_d, no_s) = (!inner.contains(D_Q), !inner.contains(S_Q));
            if (d_o && d_c && no_d) || (s_o && s_c && no_s) || (has_lead && (d_o || s_o) && (d_c || s_c) && no_d && no_s) {
                return Some(inner.trim());
            }
        }
    }
    // 2. Bare unquoted short form after explicit defining lead-in.
    if has_lead && !is_for_in_short {
        let cap = |c: char| c.is_ascii_uppercase() || matches!(c, '\u{00C0}'..='\u{00D6}' | '\u{00D8}'..='\u{00DE}' | 'Ā' | 'Ē' | 'Ī' | 'Ō' | 'Ū');
        let bad = |c: char| D_Q.contains(&c) || S_Q.contains(&c) || matches!(c, '(' | ')' | '\n' | ',' | '.' | ';' | ':');
        let core = rest.strip_suffix(')').and_then(|b| {
            let op = b.rfind('(')?;
            let tag = &b[op + 1..];
            ((2..=6).contains(&tag.len()) && tag.bytes().all(|c| c.is_ascii_alphabetic())).then(|| b[..op].trim_end())
        }).unwrap_or(rest);
        let body = if starts_year_ws(core) {
            let ay = core[5..].trim_start();
            ay.chars().next().is_some_and(cap).then_some((ay, 36usize))
        } else { core.chars().next().is_some_and(cap).then_some((core, 46usize)) };
        if let Some((b_str, max_c)) = body {
            if (2..=max_c).contains(&b_str.chars().count()) && !b_str.chars().any(bad) { return Some(rest.trim()); }
        }
    }
    // 3. Unquoted dated or legislative short forms (`2005 Act`, `the 1995 Act`, `Act of 1995`, `(the Act)` when `leg`).
    if !has_lead {
        let bare = if had_the_only { rest } else { cand };
        if starts_year_ws(bare) && DATED_LEG_NOUNS.contains(&bare[5..].trim_start()) { return Some(cand.trim()); }
        if !had_the_only && ["Act", "Code", "Law", "Loi", "Constitution", "Convention"].iter().any(|kw| {
            bare.strip_prefix(kw).is_some_and(|after| {
                let a = after.trim_start();
                a.len() < after.len() && a.strip_prefix("of ").or_else(|| a.strip_prefix("de "))
                    .is_some_and(|ao| { let y = ao.trim_start(); y.len() == 4 && is_ascii_digits(y) })
            })
        }) { return Some(cand.trim()); }
        if leg && LEG_SHORT_NOUNS.contains(&bare) && bare != "Ain" { return Some(cand.trim()); }
    }
    None
}
fn may_match_defined_term(text: &str) -> bool {
    text.as_bytes().iter().any(|&c| matches!(c, b'"' | b'\'' | 0xC2 | 0xE2))
        || starts_ascii_ci(text, &["herein", "hereaf", "ci-apr", "also", "referr", "cited", "known", "for ", "in "])
        || starts_year_ws(text)
        || text.strip_prefix("the").or_else(|| text.strip_prefix("The")).is_some_and(|r| {
            let t = r.trim_start();
            let ts = t.strip_prefix("said ").or_else(|| t.strip_prefix("Said ")).map_or(t, str::trim_start);
            t.len() < r.len() && (starts_year_ws(t) || LEG_SHORT_NOUNS.contains(&ts))
        })
        || ["Act", "Code", "Law", "Loi", "Constitution", "Convention", "Ain"].iter()
            .any(|kw| text.strip_prefix(kw).is_some_and(|r| r.is_empty() || r.as_bytes().first().is_some_and(u8::is_ascii_whitespace)))
        || LEG_SHORT_NOUNS.contains(&text)
}
pub(crate) fn defined_short_form(text: &str) -> Option<&str> { defined_short_form_for(text, false) }
pub(crate) fn defined_short_form_for(text: &str, leg: bool) -> Option<&str> {
    let text = text.trim();
    if !may_match_defined_term(text) { return None; }
    let primary = if starts_ascii_ci(text, &["hereinafter ", "hereafter ", "referred to as ", "cited as "]) {
        text.split_once(" or ").map_or(text, |(first, _)| first)
    } else { text };
    parse_defined_term_zero_regex(primary, leg).or_else(|| {
        if leg {
            if let Some(at) = primary.strip_prefix("the ").or_else(|| primary.strip_prefix("The ")) {
                let said = at.strip_prefix("said ").or_else(|| at.strip_prefix("Said ")).map(str::trim_start);
                if said.is_some_and(|n| LEG_SHORT_NOUNS.contains(&n)) || at.trim() == "Ain" { return Some(primary); }
            }
        }
        if let Some(rest) = strip_prefix_ascii_ci(primary, "for short")
            .filter(|r| r.starts_with(|c: char| c.is_whitespace() || matches!(c, ',' | ':')))
        {
            let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':'))
                .trim_matches(|c: char| matches!(c, '"' | '\'' | '\u{2018}' | '\u{2019}' | '\u{201c}' | '\u{201d}' | '.'));
            if !rest.is_empty() && rest.len() <= 60 && rest.split_whitespace().count() <= 6
                && !rest.contains([';', '\n']) && without_article(rest).chars().next().is_some_and(char::is_uppercase)
            { return Some(rest); }
        }
        let (left, right) = text.split_once(" or ")?;
        let is_q = |s: &str| s.starts_with(['"', '\'', '\u{2018}', '\u{201c}']);
        let (left, right) = (left.trim(), right.trim());
        is_q(left).then(|| parse_defined_term_zero_regex(left, leg)).flatten()
            .or_else(|| is_q(right).then(|| parse_defined_term_zero_regex(right, leg)).flatten().filter(|s| {
                let bare = without_article(s);
                bare.contains(char::is_whitespace) || bare.bytes().all(|b| b.is_ascii_uppercase())
            }))
    })
}
pub(crate) fn defined_short_form_suffix(text: &str) -> Option<&str> {
    let close = text.trim_end().trim_end_matches('.').strip_suffix(')')?;
    let mut depth = 1i32;
    let open = close.char_indices().rev().find_map(|(at, ch)| {
        depth += match ch { ')' => 1, '(' => -1, _ => 0 };
        (depth == 0).then_some(at)
    })?;
    defined_short_form(&close[open + 1..])
}
pub(crate) fn strip_short_form(text: &str) -> String {
    if !text.contains('[') { return text.to_owned(); }
    find_short_form_suffix(text).map_or_else(|| text.to_owned(), |(start, _)| text[..start].to_owned())
}

#[inline] pub(crate) fn has_year_bytes(bytes: &[u8]) -> bool { bytes.windows(4).any(is_year_bytes) }
#[inline] pub(crate) fn is_upper_ascii(s: &str, min: usize, max: usize) -> bool { (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_uppercase()) }
/// True iff `s` is a non-empty ASCII Roman numeral (`I/V/X/L/C/D/M`, case-insensitive) of length `<= max_len`.
#[inline]
pub(crate) fn is_roman_ascii(s: &str, max_len: usize) -> bool {
    !s.is_empty() && s.len() <= max_len && s.bytes().all(|b| matches!(b | 0x20, b'i' | b'v' | b'x' | b'l' | b'c' | b'd' | b'm'))
}
#[inline]
pub(crate) fn find_ascii_ci(haystack: &str, needle: &[u8]) -> Option<usize> {
    let (hb, nlen) = (haystack.as_bytes(), needle.len());
    if nlen == 0 || nlen > hb.len() { return None; }
    if hb.len() < 16 { return hb.windows(nlen).position(|w| w.eq_ignore_ascii_case(needle)); }
    let (b0, search, mut pos) = (needle[0], &hb[..hb.len() - nlen + 1], 0usize);
    let (lo, hi) = (b0 | 0x20, (b0 | 0x20) & !0x20);
    while let Some(off) = if b0.is_ascii_alphabetic() { memchr::memchr2(lo, hi, &search[pos..]) } else { memchr::memchr(b0, &search[pos..]) } {
        let at = pos + off;
        if nlen == 1 || hb[at + 1..at + nlen].eq_ignore_ascii_case(&needle[1..]) { return Some(at); }
        pos = at + 1;
    }
    None
}
#[inline]
pub(crate) fn rfind_ascii_ci(haystack: &str, needle: &[u8]) -> Option<usize> {
    let hb = haystack.as_bytes();
    if needle.is_empty() || needle.len() > hb.len() { return None; }
    (0..=hb.len() - needle.len()).rev().find(|&i| hb[i..i + needle.len()].eq_ignore_ascii_case(needle))
}
#[inline]
pub(crate) fn ascii_lower_buf<'b>(s: &str, buf: &'b mut [u8]) -> Option<&'b str> {
    let slot = buf.get_mut(..s.len())?;
    slot.copy_from_slice(s.as_bytes()); slot.make_ascii_lowercase();
    std::str::from_utf8(slot).ok()
}
#[inline] pub(crate) fn matches_ascii_ci(word: &str, candidates: &[&str]) -> bool { candidates.iter().any(|c| word.eq_ignore_ascii_case(c)) }
#[inline] pub(crate) fn contains_ascii_ci(haystack: &str, needle: &[u8]) -> bool { find_ascii_ci(haystack, needle).is_some() }
#[inline] pub(crate) fn contains_any_ascii_ci(haystack: &str, needles: &[&[u8]]) -> bool { needles.iter().any(|n| contains_ascii_ci(haystack, n)) }
#[inline] pub(crate) fn starts_ascii_ci(haystack: &str, prefixes: &[&str]) -> bool { prefixes.iter().any(|p| haystack.as_bytes().get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p.as_bytes()))) }
#[inline] pub(crate) fn ends_ascii_ci(haystack: &str, suffixes: &[&str]) -> bool { suffixes.iter().any(|p| haystack.as_bytes().get(haystack.len().saturating_sub(p.len())..).is_some_and(|t| t.eq_ignore_ascii_case(p.as_bytes()))) }
#[inline] pub(crate) fn starts_digit(s: &str) -> bool { s.as_bytes().first().is_some_and(u8::is_ascii_digit) }
#[allow(unused_macros)]
macro_rules! re_static {
    ($pat:expr) => {{ static RE: ::std::sync::LazyLock<::regex::Regex> = ::std::sync::LazyLock::new(|| ::regex::Regex::new($pat).expect("static regex")); &RE }};
}
pub(crate) use re_static;
#[inline]
fn ascii_ci_fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b.to_ascii_lowercase() as u64).wrapping_mul(0x0000_0100_0000_01b3))
}
macro_rules! define_word_lists {
    (sets: [$($s:ident),* $(,)?], maps: [$($m:ident),* $(,)?] $(,)?) => {
        struct WordLists {
            lists: crate::fx::FxMap<&'static str, Box<[&'static str]>>,
            sets: crate::fx::FxMap<&'static str, crate::fx::FxSet<&'static str>>,
            maps: crate::fx::FxMap<&'static str, crate::fx::FxMap<&'static str, &'static str>>,
            instrument_triggers_ci: crate::fx::FxSet<u64>,
            $($s: crate::fx::FxSet<&'static str>,)* $($m: crate::fx::FxMap<&'static str, &'static str>,)*
        }
        static WORD_LISTS: std::sync::LazyLock<WordLists> = std::sync::LazyLock::new(|| {
            let blob = legal_grammar::table::Blob::new(legal_grammar::data("word-lists.bin"));
            let (strings, set_rows, set_pool, map_rows, map_pool) = (blob.strings(0), blob.rows(2, 3), blob.words(3), blob.rows(4, 3), blob.rows(5, 2));
            let (mut lists, mut sets, mut maps): (crate::fx::FxMap<_, Box<[&'static str]>>, crate::fx::FxMap<_, crate::fx::FxSet<&'static str>>, crate::fx::FxMap<_, crate::fx::FxMap<&'static str, &'static str>>) = Default::default();
            for r in 0..set_rows.len() {
                let items: Box<[&'static str]> = set_pool.run(set_rows.get(r, 1), set_rows.get(r, 2)).map(|id| strings.get(id)).collect();
                let name = strings.get(set_rows.get(r, 0));
                sets.insert(name, items.iter().copied().collect()); lists.insert(name, items);
            }
            for r in 0..map_rows.len() {
                let (s, l) = (map_rows.get(r, 1) as usize, map_rows.get(r, 2) as usize);
                maps.insert(strings.get(map_rows.get(r, 0)), (s..s + l).map(|i| (strings.get(map_pool.get(i, 0)), strings.get(map_pool.get(i, 1)))).collect());
            }
            let instrument_triggers_ci = lists["instrument_triggers"].iter().map(|&w| ascii_ci_fnv(w)).collect();
            WordLists { $($s: sets.remove(stringify!($s)).unwrap_or_default(),)* $($m: maps.remove(stringify!($m)).unwrap_or_default(),)* lists, sets, maps, instrument_triggers_ci }
        });
        #[inline(always)] pub(crate) fn in_word_list(list: &str, key: &str) -> bool {
            let wl = &*WORD_LISTS;
            match list { $(stringify!($s) => wl.$s.contains(key),)* _ => wl.sets[list].contains(key) }
        }
        #[inline(always)] pub(crate) fn word_map_get(map: &str, key: &str) -> Option<&'static str> {
            let wl = &*WORD_LISTS;
            match map { $(stringify!($m) => wl.$m.get(key).copied(),)* _ => wl.maps[map].get(key).copied() }
        }
    };
}
define_word_lists! {
    sets: [
        jur_paren_codes, non_statute_acronym, trailing_jurisdictions, leading_jurisdictions,
        title_connectors, auth_excluded_single, auth_excluded_last, backref_skip_words,
        disqualifying_case_words, distinctive_party_generic, attributive_roles, titled_leg_exclude,
    ],
    maps: [leg_singulars, demonyms],
}
/// Capitalized or ALL-CAPS legislative instrument noun (`Act`, `ACT`, `Regulation`, `REGULATION`),
/// rejecting lowercase prose (`act`).
#[inline] pub(crate) fn is_instrument_trigger(word: &str) -> bool {
    word.as_bytes().first().is_some_and(u8::is_ascii_uppercase) && WORD_LISTS.instrument_triggers_ci.contains(&ascii_ci_fnv(word))
}
#[inline] pub(crate) fn word_list(list: &str) -> &'static [&'static str] { &WORD_LISTS.lists[list] }
fn within_edit_1<T: Eq>(l: &[T], r: &[T], allow_swap: bool) -> bool {
    if l.len().abs_diff(r.len()) > 1 { return false; }
    let (mut i, mut j, mut edits) = (0, 0, 0);
    while i < l.len() && j < r.len() {
        if l[i] == r[j] { (i, j) = (i + 1, j + 1); continue; }
        if edits > 0 { return false; }
        edits = 1;
        let swap = allow_swap && l.len() == r.len() && i + 1 < l.len() && l[i] == r[j + 1] && l[i + 1] == r[j];
        i += if swap { 2 } else { usize::from(l.len() >= r.len()) };
        j += if swap { 2 } else { usize::from(r.len() >= l.len()) };
    }
    edits + (l.len() - i) + (r.len() - j) <= 1
}
/// Whether edit distance between `left` and `right` is at most `max` (optional adjacent swap for `max <= 2`).
/// Uses zero-alloc stack DP for ASCII slices up to 224 bytes.
pub(crate) fn within_edit_distance(left: &str, right: &str, max: usize, allow_swap: bool) -> bool {
    if left == right { return true; }
    if left.is_ascii() && right.is_ascii() {
        let (ab, bb) = (left.as_bytes(), right.as_bytes());
        if ab.len().abs_diff(bb.len()) > max { return false; }
        if max == 1 { return within_edit_1(ab, bb, allow_swap); }
        if allow_swap && ab.len() == bb.len() {
            let (mut diffs, mut nd) = ([0usize; 3], 0usize);
            for (k, (&a, &b)) in ab.iter().zip(bb).enumerate() {
                if a != b { if nd >= 3 { break; } diffs[nd] = k; nd += 1; }
            }
            if nd <= 1 || (nd == 2 && diffs[1] == diffs[0] + 1 && ab[diffs[0]] == bb[diffs[1]] && ab[diffs[1]] == bb[diffs[0]]) { return true; }
        }
        if max <= 2 && ab.len() <= 224 && bb.len() <= 224 {
            let (mut prev, mut curr) = ([0u8; 225], [0u8; 225]);
            for (j, slot) in prev.iter_mut().take(bb.len() + 1).enumerate() { *slot = j as u8; }
            for (i, &ac) in ab.iter().enumerate() {
                curr[0] = (i + 1) as u8;
                let mut row_min = curr[0];
                for (j, &bc) in bb.iter().enumerate() {
                    let d = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + u8::from(ac != bc));
                    curr[j + 1] = d; row_min = row_min.min(d);
                }
                if (row_min as usize) > max { return false; }
                std::mem::swap(&mut prev, &mut curr);
            }
            return (prev[bb.len()] as usize) <= max;
        }
    }
    let (l, r): (Vec<_>, Vec<_>) = (left.chars().collect(), right.chars().collect());
    if l.len().abs_diff(r.len()) > max { return false; }
    if max == 1 { return within_edit_1(&l, &r, allow_swap); }
    let mut prev: Vec<usize> = (0..=r.len()).collect();
    for (row, &lc) in l.iter().enumerate() {
        let mut cur = vec![row + 1; r.len() + 1];
        for (col, &rc) in r.iter().enumerate() {
            cur[col + 1] = (prev[col] + usize::from(lc != rc)).min(prev[col + 1] + 1).min(cur[col] + 1);
        }
        prev = cur;
    }
    prev[r.len()] <= max
}
