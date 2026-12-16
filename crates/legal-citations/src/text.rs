//! Text as the pipeline reads it: JavaScript's coordinates and white space ([`legal_text`]), and the Python readings
//! the citation grammar was written against.

pub use legal_text::*;

pub(crate) fn modern_year(number: &str) -> bool {
    number.len() == 4 && (number.starts_with("19") || number.starts_with("20")) && number.bytes().all(|byte| byte.is_ascii_digit())
}

pub(crate) fn is_year_bytes(bytes: &[u8]) -> bool {
    bytes.len() == 4
        && matches!(&bytes[..2], b"16" | b"17" | b"18" | b"19" | b"20")
        && bytes[2..].iter().all(u8::is_ascii_digit)
}

pub(crate) fn without_article(title: &str) -> &str {
    if title.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("the")) {
        let rest = title[3..].trim_start();
        if !rest.is_empty() && rest.len() < title.len() - 3 {
            return rest;
        }
    }
    title
}

/// Python's `\s` and `str.isspace`: Unicode whitespace and ASCII information separators.
pub(crate) fn python_whitespace(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

/// Where a window of at most `bytes` before `at` opens in `text`: the first character boundary from `at - bytes`.
pub(crate) fn window_start(text: &str, at: usize, bytes: usize) -> usize {
    (at.saturating_sub(bytes)..at).find(|&start| text.is_char_boundary(start)).unwrap_or(at)
}

/// Search only the window, even when a flattened document occupies one line.
pub(crate) fn line_window_start(text: &str, at: usize, bytes: usize) -> usize {
    let start = window_start(text, at, bytes);
    text[start..at].rfind('\n').map_or(start, |nl| start + nl + 1)
}

/// Where a window of at most `bytes` after `at` closes in `text` (at or before EOF), rounded up to a char boundary.
pub(crate) fn window_end(text: &str, at: usize, bytes: usize) -> usize {
    let mut end = at.saturating_add(bytes).min(text.len());
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    end
}

/// Like [`window_end`], clamped at the first `\n` between `at` and that bound.
pub(crate) fn line_window_end(text: &str, at: usize, bytes: usize) -> usize {
    let end = window_end(text, at, bytes);
    text.get(at..end)
        .and_then(|s| s.find('\n'))
        .map_or(end, |nl| at + nl)
}

/// Whether `text` contains a blank line (`\n\n` or `\r\n\r\n`).
#[inline]
pub(crate) fn has_blank_line(text: &str) -> bool {
    text.contains("\n\n") || text.contains("\r\n\r\n")
}

/// Byte offset immediately after the last blank line (`\r?\n[ \t]*\r?\n`) in `text`.
#[inline]
pub(crate) fn rfind_blank_line_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut end = bytes.len();
    while let Some(nl) = memchr::memrchr(b'\n', &bytes[..end]) {
        let mut p = nl;
        if p > 0 && bytes[p - 1] == b'\r' { p -= 1; }
        while p > 0 && matches!(bytes[p - 1], b' ' | b'\t') { p -= 1; }
        if p > 0 && bytes[p - 1] == b'\n' { return Some(nl + 1); }
        end = nl;
    }
    None
}

/// Whether `text[start..end]` is whole words: no letter or digit runs on at either side.
pub(crate) fn whole_words(text: &str, start: usize, end: usize) -> bool {
    !text[..start].chars().next_back().is_some_and(char::is_alphanumeric)
        && !text[end..].chars().next().is_some_and(char::is_alphanumeric)
}

/// A run of decimal digits (`\d`, Unicode's Nd), as the grammars read one.
pub(crate) static DIGITS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\d+").unwrap());
/// A number as written without its leading zeros (`007` is `7`, `000` is `0`).
pub(crate) fn plain_number(digits: &str) -> &str {
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() && !digits.is_empty() { "0" } else { trimmed }
}

/// `text` in NFKC, with typographic quotes, dashes and no-break spaces folded to ASCII and byte order marks dropped.
pub(crate) fn plain_typography(text: &str) -> std::borrow::Cow<'_, str> {
    use unicode_normalization::UnicodeNormalization;
    if text.is_ascii() { return std::borrow::Cow::Borrowed(text); }
    text.nfkc().filter_map(|character| match character {
        '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' => Some('\''),
        '\u{201c}' | '\u{201d}' | '\u{201e}' => Some('"'),
        '\u{2010}'..='\u{2014}' => Some('-'),
        '\u{00a0}' => Some(' '),
        '\u{feff}' => None,
        _ => Some(character),
    }).collect::<String>().into()
}

/// Unicode decimal digits are stored in contiguous runs of ten in Unicode.
/// Convert their numeric representation without limiting Python's integer size.
pub(crate) fn decimal(value: &str) -> Option<num_bigint::BigUint> {
    if value.bytes().all(|b| b.is_ascii_digit()) {
        return value.parse().ok();
    }
    let digit = |character: char| DIGITS.is_match(character.encode_utf8(&mut [0; 4]));
    let ascii = value.chars().map(|character| {
        if character.is_ascii_digit() { return Some(character); }
        if !digit(character) { return None; }
        let mut start = character as u32;
        while start > 0 && char::from_u32(start - 1).is_some_and(digit) { start -= 1; }
        Some(char::from(b'0' + ((character as u32 - start) % 10) as u8))
    }).collect::<Option<String>>()?;
    ascii.parse().ok()
}

/// The four digits of a year string, or `None` when it has any other count.
#[cfg_attr(not(any(feature = "canada", feature = "uk")), allow(dead_code))]
pub(crate) fn four_digit_year(value: &str) -> Option<String> {
    let digits = value.chars().filter(char::is_ascii_digit).collect::<String>();
    (digits.len() == 4).then_some(digits)
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    crate::warm_statics!(DIGITS);
}

#[inline]
pub(crate) fn has_year_bytes(bytes: &[u8]) -> bool {
    bytes.windows(4).any(is_year_bytes)
}

#[inline]
pub(crate) fn matches_ascii_ci(word: &str, candidates: &[&str]) -> bool {
    candidates.iter().any(|c| word.eq_ignore_ascii_case(c))
}

#[inline]
pub(crate) fn contains_ascii_ci(haystack: &str, needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.as_bytes().windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

#[inline]
pub(crate) fn starts_ascii_ci(haystack: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| haystack.as_bytes().get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p.as_bytes())))
}

#[inline]
pub(crate) fn ends_ascii_ci(haystack: &str, suffixes: &[&str]) -> bool {
    suffixes.iter().any(|p| haystack.as_bytes().get(haystack.len().saturating_sub(p.len())..).is_some_and(|t| t.eq_ignore_ascii_case(p.as_bytes())))
}

#[allow(unused_macros)]
macro_rules! re_static {
    ($pat:expr) => {{
        static RE: ::std::sync::LazyLock<::regex::Regex> = ::std::sync::LazyLock::new(|| {
            ::regex::Regex::new($pat).expect("static regex")
        });
        &RE
    }};
}
pub(crate) use re_static;
