//! Text utilities: JS coordinates/whitespace ([`legal_text`]) and Python grammar helpers.

pub use legal_text::*;

pub(crate) fn modern_year(number: &str) -> bool {
    number.len() == 4 && (number.starts_with("19") || number.starts_with("20")) && number.bytes().all(|byte| byte.is_ascii_digit())
}

pub(crate) fn is_year_bytes(bytes: &[u8]) -> bool {
    bytes.len() == 4 && matches!(&bytes[..2], b"16" | b"17" | b"18" | b"19" | b"20")
        && bytes[2..].iter().all(u8::is_ascii_digit)
}

/// Whether `bytes[pos..pos + 4]` is an ASCII four-digit year in `1700..=2099`.
#[inline]
pub(crate) fn is_recent_year_bytes(bytes: &[u8], pos: usize) -> bool {
    pos + 4 <= bytes.len() && matches!(&bytes[pos..pos + 2], b"17" | b"18" | b"19" | b"20")
        && bytes[pos + 2].is_ascii_digit() && bytes[pos + 3].is_ascii_digit()
}

pub(crate) fn without_article(title: &str) -> &str {
    if title.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("the")) {
        let rest = title[3..].trim_start();
        if !rest.is_empty() && rest.len() < title.len() - 3 { return rest; }
    }
    title
}

/// Python's `\s` and `str.isspace`: Unicode whitespace and ASCII information separators.
pub(crate) fn python_whitespace(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

/// First char boundary from `at - bytes` before `at`.
pub(crate) fn window_start(text: &str, at: usize, bytes: usize) -> usize {
    (at.saturating_sub(bytes)..at).find(|&start| text.is_char_boundary(start)).unwrap_or(at)
}

/// Search only the window, even when a flattened document occupies one line.
pub(crate) fn line_window_start(text: &str, at: usize, bytes: usize) -> usize {
    let start = window_start(text, at, bytes);
    text[start..at].rfind('\n').map_or(start, |nl| start + nl + 1)
}

/// Char boundary up to `bytes` after `at` (rounded up).
pub(crate) fn window_end(text: &str, at: usize, bytes: usize) -> usize {
    let mut end = at.saturating_add(bytes).min(text.len());
    while end < text.len() && !text.is_char_boundary(end) { end += 1; }
    end
}

/// Like [`window_end`], clamped at the first `\n` between `at` and that bound.
pub(crate) fn line_window_end(text: &str, at: usize, bytes: usize) -> usize {
    let end = window_end(text, at, bytes);
    text.get(at..end).and_then(|s| s.find('\n'))
        .map_or(end, |nl| at + nl)
}

/// Start byte offset of the line containing `pos` (0 when on the first line).
#[inline]
pub(crate) fn line_start_of(text: &str, pos: usize) -> usize { text[..pos].rfind('\n').map_or(0, |n| n + 1) }

/// End byte offset (before `\n`) of the line containing `pos` (`text.len()` on the last line).
#[inline]
pub(crate) fn line_end_of(text: &str, pos: usize) -> usize { text[pos..].find('\n').map_or(text.len(), |n| pos + n) }

/// Line-clamped byte window around `start..end`.
#[inline]
pub(crate) fn line_window(text: &str, start: usize, end: usize, pre: usize, post: usize) -> std::ops::Range<usize> {
    line_window_start(text, start, pre)..line_window_end(text, end, post)
}

/// Whether `text` contains a blank line (`\n\n` or `\r\n\r\n`).
#[inline]
pub(crate) fn has_blank_line(text: &str) -> bool { text.contains("\n\n") || text.contains("\r\n\r\n") }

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

/// NFKC with typographic quotes, dashes, and NBSP folded to ASCII and BOMs dropped.
pub(crate) fn plain_typography(text: &str) -> std::borrow::Cow<'_, str> {
    use unicode_normalization::UnicodeNormalization;
    if text.is_ascii() { return std::borrow::Cow::Borrowed(text); }
    let fold_char = |character: char| match character {
        '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' => Some('\''),
        '\u{201c}' | '\u{201d}' | '\u{201e}' => Some('"'),
        '\u{2010}'..='\u{2014}' => Some('-'),
        '\u{00a0}' => Some(' '),
        '\u{feff}' => None,
        _ => Some(character),
    };
    // Avoid full NFKC machinery when non-ASCII chars are strictly known typographic punctuation/spaces.
    if text.chars().all(|c| c.is_ascii() || matches!(c, '\u{2018}'..='\u{201e}' | '\u{2010}'..='\u{2014}' | '\u{00a0}' | '\u{feff}')) {
        return text.chars().filter_map(fold_char).collect::<String>().into();
    }
    text.nfkc().filter_map(fold_char).collect::<String>().into()
}

/// Parse Unicode decimal digits into an arbitrary-precision integer.
pub(crate) fn decimal(value: &str) -> Option<num_bigint::BigUint> {
    if value.bytes().all(|b| b.is_ascii_digit()) { return value.parse().ok(); }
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
pub(crate) fn warm() { crate::warm_statics!(DIGITS); }

#[inline]
pub(crate) fn has_year_bytes(bytes: &[u8]) -> bool { bytes.windows(4).any(is_year_bytes) }

#[inline]
pub(crate) fn count_digits(bytes: &[u8], pos: usize, cap: usize) -> usize {
    bytes[pos..].iter().take(cap).take_while(|b| b.is_ascii_digit()).count()
}

#[inline]
pub(crate) fn is_ascii_word_byte(b: u8) -> bool { b.is_ascii_alphanumeric() || b == b'_' }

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

/// Skip ASCII whitespace and UTF-8 no-break space (`\u{00a0}`) forward from `pos`.
#[inline]
pub(crate) fn skip_ws_bytes(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        match bytes[pos] {
            b' ' | b'\t' | b'\r' | b'\n' => pos += 1,
            0xC2 if bytes.get(pos + 1) == Some(&0xA0) => pos += 2,
            _ => break,
        }
    }
    pos
}

/// Skip ASCII whitespace and UTF-8 no-break space (`\u{00a0}`) backward from `pos`.
#[inline]
pub(crate) fn skip_ws_bytes_back(bytes: &[u8], mut pos: usize) -> usize {
    while pos > 0 {
        match bytes[pos - 1] {
            b' ' | b'\t' | b'\r' | b'\n' => pos -= 1,
            0xA0 if pos >= 2 && bytes[pos - 2] == 0xC2 => pos -= 2,
            _ => break,
        }
    }
    pos
}

#[inline]
pub(crate) fn skip_hws(bytes: &[u8], mut pos: usize) -> usize {
    while bytes.get(pos).is_some_and(|&b| b == b' ' || b == b'\t') { pos += 1; }
    pos
}

#[inline]
pub(crate) fn skip_hws_back(bytes: &[u8], mut pos: usize) -> usize {
    while pos > 0 && matches!(bytes[pos - 1], b' ' | b'\t') { pos -= 1; }
    pos
}

#[inline]
pub(crate) fn skip_ascii_ws(bytes: &[u8], mut pos: usize) -> usize {
    while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) { pos += 1; }
    pos
}

#[inline]
pub(crate) fn skip_ascii_ws_back(bytes: &[u8], mut pos: usize) -> usize {
    while pos > 0 && bytes[pos - 1].is_ascii_whitespace() { pos -= 1; }
    pos
}

#[inline]
pub(crate) fn lead_len(s: &str, pred: impl FnMut(char) -> bool) -> usize { s.len() - s.trim_start_matches(pred).len() }

#[inline] pub(crate) fn trim_hws_start(s: &str) -> &str { s.trim_start_matches([' ', '\t']) }
#[inline] pub(crate) fn trim_hws_end(s: &str) -> &str { s.trim_end_matches([' ', '\t']) }
#[inline] pub(crate) fn starts_digit(s: &str) -> bool { s.as_bytes().first().is_some_and(u8::is_ascii_digit) }
#[inline] pub(crate) fn ends_digit(s: &str) -> bool { s.as_bytes().last().is_some_and(u8::is_ascii_digit) }
#[inline] pub(crate) fn prev_ascii_word(s: &str) -> &str { s.rsplit(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("") }
#[inline] pub(crate) fn next_ascii_word(s: &str) -> &str { s.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("") }

#[inline]
pub(crate) fn strip_word_ci<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    (s.get(..word.len()).is_some_and(|h| h.eq_ignore_ascii_case(word))
        && !s[word.len()..].starts_with(|c: char| c.is_ascii_alphabetic())).then(|| &s[word.len()..])
}

#[inline]
pub(crate) fn skip_js_ws_step(value: &str, bytes: &[u8], mut p: usize, rev: bool) -> usize {
    while if rev { p > 0 } else { p < bytes.len() } {
        let b = bytes[if rev { p - 1 } else { p }];
        if b < 0x80 {
            if !b.is_ascii_whitespace() { break; }
            p = if rev { p - 1 } else { p + 1 };
        } else {
            let ch = if rev { value[..p].chars().next_back() } else { value[p..].chars().next() };
            let Some(ch) = ch.filter(|&c| javascript_whitespace(c)) else { break };
            p = if rev { p - ch.len_utf8() } else { p + ch.len_utf8() };
        }
    }
    p
}

#[derive(Clone, Copy)]
pub(crate) struct ByteCursor<'a> { pub s: &'a str, pub b: &'a [u8], pub p: usize }

impl<'a> ByteCursor<'a> {
    #[inline(always)] pub(crate) fn new(s: &'a str, p: usize) -> Self { Self { s, b: s.as_bytes(), p } }
    #[inline(always)] pub(crate) fn rest(&self) -> &'a str { &self.s[self.p..] }
    #[inline(always)] pub(crate) fn peek(&self) -> Option<u8> { self.b.get(self.p).copied() }
    #[inline(always)] pub(crate) fn eat(&mut self, byte: u8) -> bool {
        let ok = self.peek() == Some(byte);
        if ok { self.p += 1; }
        ok
    }
    #[inline(always)] pub(crate) fn eat_slice(&mut self, pat: &[u8]) -> bool {
        let ok = self.b.get(self.p..self.p + pat.len()) == Some(pat);
        if ok { self.p += pat.len(); }
        ok
    }
    #[inline(always)] pub(crate) fn eat_while(&mut self, mut pred: impl FnMut(u8) -> bool) -> usize {
        let start = self.p;
        while self.p < self.b.len() && pred(self.b[self.p]) { self.p += 1; }
        self.p - start
    }
    #[inline(always)] pub(crate) fn eat_max(&mut self, cap: usize, mut pred: impl FnMut(u8) -> bool) -> usize {
        let start = self.p;
        let lim = self.b.len().min(start + cap);
        while self.p < lim && pred(self.b[self.p]) { self.p += 1; }
        self.p - start
    }
    #[inline(always)] pub(crate) fn eat_digits(&mut self) -> usize { self.eat_while(|c| c.is_ascii_digit()) }
    #[inline(always)] pub(crate) fn req_digits(&mut self) -> Option<usize> {
        let n = self.eat_digits();
        (n > 0).then_some(n)
    }
    #[inline(always)] pub(crate) fn skip_hws(&mut self) { self.p = skip_hws(self.b, self.p); }
    #[inline(always)] pub(crate) fn skip_ascii_ws(&mut self) { self.p = skip_ascii_ws(self.b, self.p); }
    #[inline(always)] pub(crate) fn skip_js_ws(&mut self) -> usize {
        let start = self.p;
        self.p = skip_js_ws_step(self.s, self.b, self.p, false);
        self.p - start
    }
    #[inline(always)] pub(crate) fn req_js_ws(&mut self) -> Option<usize> {
        let n = self.skip_js_ws();
        (n > 0).then_some(n)
    }
    #[inline(always)] pub(crate) fn eat_dash(&mut self) -> bool {
        if self.eat(b'-') { return true; }
        if self.peek() == Some(0xE2)
            && matches!(self.b.get(self.p + 1..self.p + 3), Some([0x80, 0x90] | [0x80, 0x91] | [0x80, 0x93]))
        { self.p += 3; return true; }
        false
    }
}

/// Last ASCII versus token (`v.`, `v`, `c`, `vs.`, `Vrs`, `versus`) in `style`.
/// `trim_left`: include leading spaces (`metadata::parties`) vs start at token (`style::find_last_versus`).
#[inline]
pub(crate) fn rfind_ascii_versus(style: &str, trim_left: bool) -> Option<(usize, usize)> {
    let b = style.as_bytes();
    let skip_ws_b = |mut i: usize| { while i > 0 && b[i - 1].is_ascii_whitespace() { i -= 1; } i };
    let mut i = b.len();
    while i >= 3 {
        if b[i - 1].is_ascii_whitespace()
            && (!trim_left || b.get(i).is_some_and(|&c| c.is_ascii_uppercase() || c.is_ascii_digit()))
        {
            let ws_end = i;
            let tok_end = skip_ws_b(i - 1);
            let word_end = tok_end - usize::from(tok_end > 0 && b[tok_end - 1] == b'.');
            let mut word_start = word_end;
            while word_start > 0 && is_ascii_word_byte(b[word_start - 1]) { word_start -= 1; }
            let ok = if trim_left {
                matches!(&b[word_start..word_end], [b'v' | b'V' | b'c' | b'C'] | [b'v' | b'V', b's' | b'S'])
                    && word_start > 0 && b[word_start - 1] == b' '
            } else {
                matches!(&b[word_start..word_end], b"v" | b"V" | b"c" | b"vs" | b"Vs" | b"vrs" | b"Vrs" | b"versus")
            };
            if ok {
                let start = if trim_left { skip_ws_b(word_start - 1) } else { word_start };
                if !trim_left || start > 0 { return Some((start, ws_end)); }
            }
            i = word_start;
            continue;
        }
        i -= 1;
    }
    None
}

#[allow(unused_macros)]
macro_rules! re_static {
    ($pat:expr) => {{
        static RE: ::std::sync::LazyLock<::regex::Regex> =
            ::std::sync::LazyLock::new(|| ::regex::Regex::new($pat).expect("static regex"));
        &RE
    }};
}
pub(crate) use re_static;

pub(crate) fn build_grammar_re(id: &str, unicode: bool) -> regex::Regex {
    regex::RegexBuilder::new(&legal_grammar::rust_table_entry_source(id).expect("grammar entry").0)
        .unicode(unicode).size_limit(8 << 20).build().expect("grammar regex")
}
#[allow(unused_macros)]
macro_rules! grammar_re { ($id:literal) => {{ static RE: ::std::sync::LazyLock<::regex::Regex> = ::std::sync::LazyLock::new(|| crate::text::build_grammar_re($id, true)); &*RE }}; }
#[allow(unused_macros)]
pub(crate) use grammar_re;

struct WordLists {
    sets: crate::fx::FxMap<&'static str, Box<[&'static str]>>,
    maps: crate::fx::FxMap<&'static str, Box<[(&'static str, &'static str)]>>,
}

static WORD_LISTS: std::sync::LazyLock<WordLists> = std::sync::LazyLock::new(|| {
    let blob = legal_grammar::table::Blob::new(legal_grammar::data("word-lists.bin"));
    let (strings, set_rows, set_pool) = (blob.strings(0), blob.rows(2, 3), blob.words(3));
    let (map_rows, map_pool) = (blob.rows(4, 3), blob.rows(5, 2));
    let sets = (0..set_rows.len()).map(|r| {
        let items = set_pool.run(set_rows.get(r, 1), set_rows.get(r, 2)).map(|id| strings.get(id)).collect();
        (strings.get(set_rows.get(r, 0)), items)
    }).collect();
    let maps = (0..map_rows.len()).map(|r| {
        let (s, l) = (map_rows.get(r, 1) as usize, map_rows.get(r, 2) as usize);
        let items = (s..s + l).map(|i| (strings.get(map_pool.get(i, 0)), strings.get(map_pool.get(i, 1)))).collect();
        (strings.get(map_rows.get(r, 0)), items)
    }).collect();
    WordLists { sets, maps }
});

#[inline]
pub(crate) fn in_word_list(list: &str, key: &str) -> bool {
    WORD_LISTS.sets[list].binary_search(&key).is_ok()
}

#[inline]
pub(crate) fn word_list(list: &str) -> &'static [&'static str] {
    &WORD_LISTS.sets[list]
}

#[inline]
pub(crate) fn word_map_get(map: &str, key: &str) -> Option<&'static str> {
    let pairs = &WORD_LISTS.maps[map];
    pairs.binary_search_by_key(&key, |&(k, _)| k).ok().map(|i| pairs[i].1)
}

/// Quotations held wholly within `window` (curly quotes nest; straight quotes pair in turn).
pub(crate) fn quotation_spans(window: &str) -> Vec<std::ops::Range<usize>> {
    if !window.contains('"') && !window.contains('\u{201c}') { return Vec::new(); }
    let (mut found, mut depth, mut opened, mut straight) = (Vec::new(), 0usize, 0, None);
    for (at, ch) in window.char_indices() {
        match ch {
            '\u{201c}' => { if depth == 0 { opened = at; } depth += 1; }
            '\u{201d}' if depth > 0 => { depth -= 1; if depth == 0 { found.push(opened..at); } }
            '"' if depth == 0 => match straight.take() {
                Some(start) => found.push(start..at),
                None => straight = Some(at),
            },
            _ => {}
        }
    }
    found
}

/// Prefix of at most `max_chars` Unicode scalar values.
#[inline]
pub(crate) fn char_prefix(s: &str, max_chars: usize) -> &str {
    &s[..s.char_indices().nth(max_chars).map_or(s.len(), |(i, _)| i)]
}

/// Whether edit distance between `left` and `right` is at most `max` (optional adjacent swap for `max == 1`).
pub(crate) fn within_edit_distance(left: &str, right: &str, max: usize, allow_swap: bool) -> bool {
    if left == right { return true; }
    let (l, r): (Vec<_>, Vec<_>) = (left.chars().collect(), right.chars().collect());
    if l.len().abs_diff(r.len()) > max { return false; }
    if max == 1 {
        let (mut i, mut j, mut edits) = (0, 0, 0);
        while i < l.len() && j < r.len() {
            if l[i] == r[j] { (i, j) = (i + 1, j + 1); continue; }
            if edits > 0 { return false; }
            edits = 1;
            let swap = allow_swap && l.len() == r.len() && i + 1 < l.len() && l[i] == r[j + 1] && l[i + 1] == r[j];
            i += if swap { 2 } else { usize::from(l.len() >= r.len()) };
            j += if swap { 2 } else { usize::from(r.len() >= l.len()) };
        }
        return edits + (l.len() - i) + (r.len() - j) <= 1;
    }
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
