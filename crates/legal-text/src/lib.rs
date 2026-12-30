//! Text as JavaScript reads it, over one unchanged Rust string: coordinates in bytes, scalars and UTF-16 code units,
//! and ECMAScript's white space. Every crate that matches JavaScript's offsets or trimming uses this one.
//!
//! Bytes are UTF-8 boundaries, scalars are Rust `char`s, and UTF-16 offsets are
//! JavaScript code units. Exact conversions reject split characters; only the
//! named floor/ceil methods round. CR, LF, and CRLF are never normalized.

use std::{borrow::Cow, ops::Range, sync::OnceLock};

pub const JS_WHITESPACE_CLASS: &str = r"[\u{0009}-\u{000d}\u{0020}\u{00a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}]";

pub struct ScalarCoordinates {
    offsets: Vec<[usize; 3]>,
    scalar_len: usize,
    utf16_len: usize,
}

impl ScalarCoordinates {
    #[inline]
    pub fn new(value: &str) -> Self {
        if value.is_ascii() { return Self { offsets: Vec::new(), scalar_len: value.len(), utf16_len: value.len() }; }
        const STRIDE: usize = 256;
        let mut offsets = Vec::new();
        // A run of ASCII advances all three axes together, so its checkpoints are placed
        // without reading its characters one by one.
        let bytes = value.as_bytes();
        let (mut byte, mut scalar_len, mut utf16_len) = (0usize, 0usize, 0usize);
        while byte < bytes.len() {
            let run = bytes[byte..].iter().position(|v| !v.is_ascii()).unwrap_or(bytes.len() - byte);
            let mut checkpoint = scalar_len.next_multiple_of(STRIDE);
            while checkpoint < scalar_len + run {
                let ahead = checkpoint - scalar_len;
                offsets.push([checkpoint, byte + ahead, utf16_len + ahead]);
                checkpoint += STRIDE;
            }
            byte += run; scalar_len += run; utf16_len += run;
            if let Some(&lead) = bytes.get(byte) {
                if scalar_len % STRIDE == 0 { offsets.push([scalar_len, byte, utf16_len]); }
                // A lead byte gives its character's length; four bytes are two UTF-16 units.
                let (width, units) = match lead { 0xF0.. => (4, 2), 0xE0.. => (3, 1), _ => (2, 1) };
                byte += width; scalar_len += 1; utf16_len += units;
            }
        }
        if offsets.last().is_none_or(|o| o[0] != scalar_len) { offsets.push([scalar_len, value.len(), utf16_len]); }
        Self { offsets, scalar_len, utf16_len }
    }
}

pub struct ScalarText<'a> {
    pub value: &'a str,
    /// Sparse `[scalar, byte, utf16]` checkpoints; ASCII is identity.
    offsets: Cow<'a, [[usize; 3]]>,
    scalar_len: usize,
    utf16_len: usize,
    lines: OnceLock<Vec<[usize; 3]>>,
}

impl<'a> ScalarText<'a> {
    #[inline]
    pub fn new(value: &'a str) -> Self {
        let c = ScalarCoordinates::new(value);
        Self { value, offsets: Cow::Owned(c.offsets), scalar_len: c.scalar_len, utf16_len: c.utf16_len, lines: OnceLock::new() }
    }

    #[inline]
    pub fn with_coordinates(value: &'a str, c: &'a ScalarCoordinates) -> Self {
        Self {
            value, offsets: Cow::Borrowed(&c.offsets),
            scalar_len: c.scalar_len, utf16_len: c.utf16_len, lines: OnceLock::new(),
        }
    }

    #[inline]
    pub fn with_same_coordinates<'b>(&'b self, value: &'b str) -> ScalarText<'b> {
        debug_assert!(self.value.char_indices().map(|(b, c)| (b, c.len_utf8()))
            .eq(value.char_indices().map(|(b, c)| (b, c.len_utf8()))));
        ScalarText {
            value, offsets: Cow::Borrowed(self.offsets.as_ref()),
            scalar_len: self.scalar_len, utf16_len: self.utf16_len, lines: OnceLock::new(),
        }
    }

    #[inline]
    pub fn len(&self) -> usize { self.scalar_len }
    #[inline]
    pub fn is_empty(&self) -> bool { self.scalar_len == 0 }
    #[inline]
    pub fn utf16_len(&self) -> usize { self.utf16_len }
    #[inline]
    pub fn lines(&self) -> &[[usize; 3]] { self.lines.get_or_init(|| self.line_map()) }

    /// Each line's `[byte start, byte end, UTF-16 start]`, its end before a CR that ends it.
    #[inline]
    pub fn line_map(&self) -> Vec<[usize; 3]> {
        let mut lines = Vec::new();
        let (mut byte_start, mut utf16_start) = (0, 0);
        for raw in self.value.split('\n') {
            let text = raw.strip_suffix('\r').unwrap_or(raw);
            lines.push([byte_start, byte_start + text.len(), utf16_start]);
            let newline = usize::from(byte_start + raw.len() < self.value.len());
            byte_start += raw.len() + newline;
            if self.offsets.is_empty() { utf16_start = byte_start; }
            else { utf16_start += utf16_len(raw) + newline; }
        }
        lines
    }

    #[inline]
    fn checkpoint(&self, value: usize, axis: usize) -> [usize; 3] {
        self.offsets[self.offsets.partition_point(|offset| offset[axis] <= value) - 1]
    }

    #[inline]
    pub fn scalar_at_byte(&self, byte: usize) -> Option<usize> {
        if byte > self.value.len() || !self.value.is_char_boundary(byte) { return None; }
        if self.offsets.is_empty() { return Some(byte); }
        let offset = self.checkpoint(byte, 1);
        Some(offset[0] + self.value[offset[1]..byte].chars().count())
    }

    #[inline]
    pub fn scalar(&self, byte: usize) -> usize {
        self.scalar_at_byte(byte).expect("byte offset must be an in-bounds UTF-8 boundary")
    }

    #[inline]
    fn scalar_checkpoint(&self, scalar: usize) -> Option<Option<[usize; 3]>> {
        if scalar > self.scalar_len { return None; }
        Some((!self.offsets.is_empty()).then(|| self.checkpoint(scalar, 0)))
    }

    #[inline]
    pub fn byte_at_scalar(&self, scalar: usize) -> Option<usize> {
        let Some(offset) = self.scalar_checkpoint(scalar)? else { return Some(scalar); };
        if offset[0] == scalar { return Some(offset[1]); }
        self.value[offset[1]..].char_indices().nth(scalar - offset[0]).map(|(b, _)| offset[1] + b)
    }

    #[inline]
    pub fn byte(&self, scalar: usize) -> usize { self.byte_at_scalar(scalar).expect("scalar offset must be in bounds") }

    #[inline]
    pub fn utf16_at_scalar(&self, scalar: usize) -> Option<usize> {
        let Some(offset) = self.scalar_checkpoint(scalar)? else { return Some(scalar); };
        Some(self.value[offset[1]..].chars().take(scalar - offset[0]).fold(offset[2], |sum, c| sum + c.len_utf16()))
    }

    #[inline]
    pub fn utf16(&self, scalar: usize) -> usize { self.utf16_at_scalar(scalar).expect("scalar offset must be in bounds") }

    #[inline]
    pub fn scalar_at_utf16(&self, utf16: usize) -> Option<usize> {
        self.byte_bounds_at_utf16(utf16).and_then(|(_, _, scalar)| scalar)
    }

    #[inline]
    pub fn utf16_at_byte(&self, byte: usize) -> Option<usize> {
        if byte > self.value.len() || !self.value.is_char_boundary(byte) { return None; }
        if self.offsets.is_empty() { return Some(byte); }
        let offset = self.checkpoint(byte, 1);
        Some(offset[2] + self.value[offset[1]..byte].encode_utf16().count())
    }

    #[inline]
    pub fn utf16_of_byte(&self, byte: usize) -> usize {
        self.utf16_at_byte(byte).expect("byte offset must be an in-bounds UTF-8 boundary")
    }

    #[inline]
    pub fn byte_of_utf16(&self, utf16: usize) -> usize {
        self.byte_at_utf16(utf16).expect("UTF-16 offset must be an in-bounds scalar boundary")
    }

    #[inline]
    pub fn byte_at_utf16(&self, utf16: usize) -> Option<usize> {
        self.byte_bounds_at_utf16(utf16).and_then(|(floor, ceil, _)| (floor == ceil).then_some(floor))
    }

    #[inline]
    fn byte_bounds_at_utf16(&self, utf16: usize) -> Option<(usize, usize, Option<usize>)> {
        if utf16 > self.utf16_len { return None; }
        if self.offsets.is_empty() { return Some((utf16, utf16, Some(utf16))); }
        let offset = self.checkpoint(utf16, 2);
        if offset[2] == utf16 { return Some((offset[1], offset[1], Some(offset[0]))); }
        let [mut scalar, mut byte, mut used] = offset;
        let bytes = self.value.as_bytes();
        loop {
            // A run of ASCII advances all three axes together.
            let run = bytes[byte..].iter().take(utf16 - used).take_while(|v| v.is_ascii()).count();
            (scalar, byte, used) = (scalar + run, byte + run, used + run);
            if used == utf16 { return Some((byte, byte, Some(scalar))); }
            let character = self.value[byte..].chars().next()?;
            let next = used + character.len_utf16();
            if utf16 < next { return Some((byte, byte + character.len_utf8(), None)); }
            (scalar, byte, used) = (scalar + 1, byte + character.len_utf8(), next);
            if used == utf16 { return Some((byte, byte, Some(scalar))); }
        }
    }

    #[inline]
    pub fn byte_at_utf16_floor(&self, utf16: usize) -> Option<usize> { self.byte_bounds_at_utf16(utf16).map(|(f, _, _)| f) }
    #[inline]
    pub fn byte_at_utf16_ceil(&self, utf16: usize) -> Option<usize> { self.byte_bounds_at_utf16(utf16).map(|(_, c, _)| c) }
    #[inline]
    pub fn slice(&self, range: Range<usize>) -> Option<&'a str> {
        self.value.get(self.byte_at_scalar(range.start)?..self.byte_at_scalar(range.end)?)
    }
    #[inline]
    pub fn slice_utf16(&self, range: Range<usize>) -> Option<&'a str> {
        (range.start <= range.end).then(|| self.value.get(self.byte_at_utf16(range.start)?..self.byte_at_utf16(range.end)?))
            .flatten()
    }
}

#[inline]
pub fn utf16_len(value: &str) -> usize {
    if value.is_ascii() { value.len() } else { value.encode_utf16().count() }
}

/// Return the shortest valid UTF-8 prefix containing `limit` JavaScript code
/// units. The final scalar is retained when the limit splits a surrogate pair.
#[inline]
pub fn utf16_prefix_ceil(value: &str, limit: usize) -> &str {
    if value.is_ascii() { return &value[..value.len().min(limit)]; }
    let mut utf16 = 0;
    for (byte, character) in value.char_indices() {
        if utf16 >= limit { return &value[..byte]; }
        utf16 += character.len_utf16();
    }
    value
}

/// Byte offset of [`utf16_prefix_ceil`].
#[inline]
pub fn utf16_byte_ceil(value: &str, limit: usize) -> usize { utf16_prefix_ceil(value, limit).len() }

/// Prefix of at most `max_chars` Unicode scalar values.
#[inline]
pub fn char_prefix(s: &str, max_chars: usize) -> &str {
    &s[..s.char_indices().nth(max_chars).map_or(s.len(), |(i, _)| i)]
}

/// A number as written without its leading zeros (`007` is `7`, `000` is `0`).
#[inline]
pub fn plain_number(digits: &str) -> &str {
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() && !digits.is_empty() { "0" } else { trimmed }
}

/// Each line's `(byte_start, byte_end)`, excluding trailing `\r` / `\n`.
#[inline]
pub fn line_byte_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut lines = Vec::new();
    let mut byte_start = 0usize;
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        lines.push((byte_start, byte_start + line.len()));
        byte_start += raw.len() + usize::from(byte_start + raw.len() < text.len());
    }
    lines
}

/// Return at most the final `limit` Unicode scalars without indexing the prefix.
#[inline]
pub fn last_scalars(value: &str, limit: usize) -> &str {
    if limit == 0 || value.is_ascii() { return &value[value.len().saturating_sub(limit)..]; }
    &value[value.char_indices().nth_back(limit - 1).map_or(0, |at| at.0)..]
}

#[inline]
pub fn equal_fold(left: &str, right: &str) -> bool {
    if left.is_ascii() && right.is_ascii() { left.eq_ignore_ascii_case(right) }
    else { left.chars().flat_map(char::to_lowercase).eq(right.chars().flat_map(char::to_lowercase)) }
}

/// The code points matched by ECMAScript `\s`: Unicode WhiteSpace plus line
/// terminators and BOM, deliberately excluding U+0085.
#[inline]
pub fn javascript_whitespace(character: char) -> bool {
    character == '\u{feff}' || (character != '\u{0085}' && character.is_whitespace())
}

#[inline]
pub fn trim_javascript_whitespace(value: &str) -> &str { value.trim_matches(javascript_whitespace) }

#[inline]
pub fn trim_javascript_start(value: &str) -> &str { value.trim_start_matches(javascript_whitespace) }

/// Collapse ECMAScript whitespace runs to one ASCII space and trim runs at
/// both ends. Non-whitespace code points, including U+0085, are unchanged.
#[inline]
pub fn normalize_javascript_whitespace(value: &str) -> String { collapse(value, javascript_whitespace) }

/// JavaScript's `value.trim().replace(/[ \t\r\n\f\v]+/g, " ")`: ECMAScript
/// whitespace trimmed at both ends, each run of ASCII blanks within one space;
/// other whitespace within, NBSP among it, is kept as written.
pub fn normalize_blank_whitespace(value: &str) -> String {
    collapse(trim_javascript_whitespace(value), |character| matches!(character, ' ' | '\t' | '\r' | '\n' | '\u{000c}' | '\u{000b}'))
}

/// `value` with each run of `blank` characters between others one space, and none at either end.
fn collapse(value: &str, blank: impl Fn(char) -> bool) -> String {
    let mut normalized = String::with_capacity(value.len());
    let mut separating = false;
    for character in value.chars() {
        if blank(character) { separating = !normalized.is_empty(); }
        else { if separating { normalized.push(' '); } normalized.push(character); separating = false; }
    }
    normalized
}

/// A surface's characters as names compare them: compatibility forms decomposed (NFKD), accents dropped, lower case.
fn folded_characters(surface: &str) -> impl Iterator<Item = char> + '_ {
    use unicode_normalization::UnicodeNormalization;
    surface.nfkd().filter(|character| !unicode_normalization::char::is_combining_mark(*character)).flat_map(char::to_lowercase)
}

/// A surface as names compare it ("Québec (P.G.)" is "quebecpg"): its folded letters and digits.
pub fn fold(surface: &str) -> String {
    if surface.is_ascii() {
        return surface.bytes().filter(u8::is_ascii_alphanumeric).map(|b| b.to_ascii_lowercase() as char).collect();
    }
    folded_characters(surface).filter(|c| c.is_alphanumeric()).collect()
}

/// A surface's folded words ("Québec (P.G.)" is "quebec", "p", "g"): its folded letters and digits, split at anything else.
pub fn folded_words(surface: &str) -> Vec<String> {
    let mut words = Vec::new();
    if surface.is_ascii() {
        let (bytes, mut i) = (surface.as_bytes(), 0);
        while i < bytes.len() {
            while i < bytes.len() && !bytes[i].is_ascii_alphanumeric() { i += 1; }
            if i == bytes.len() { break; }
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphanumeric() { i += 1; }
            words.push(bytes[start..i].iter().map(|b| b.to_ascii_lowercase() as char).collect());
        }
        return words;
    }
    let mut current = String::new();
    for ch in folded_characters(surface) {
        if ch.is_alphanumeric() { current.push(ch); }
        else if !current.is_empty() { words.push(std::mem::take(&mut current)); }
    }
    if !current.is_empty() { words.push(current); }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_lines_whitespace_and_folding() {
        let empty = ScalarText::new("");
        assert_eq!(
            (empty.byte_at_scalar(0), empty.scalar_at_byte(0),
             empty.byte_at_utf16(0), empty.scalar_at_utf16(0), empty.slice(0..0)),
            (Some(0), Some(0), Some(0), Some(0), Some("")));
        let value = "A\u{301}\u{1f9ab}\u{6587}";
        let text = ScalarText::new(value);
        let mut utf16 = 0;
        for (scalar, (byte, ch)) in value.char_indices().enumerate() {
            assert_eq!(
                (text.byte_at_scalar(scalar), text.scalar_at_byte(byte), text.utf16_at_scalar(scalar),
                 text.utf16_at_byte(byte), text.scalar_at_utf16(utf16), text.byte_at_utf16(utf16)),
                (Some(byte), Some(scalar), Some(utf16), Some(utf16), Some(scalar), Some(byte)));
            utf16 += ch.len_utf16();
        }
        assert_eq!(
            (text.byte_at_scalar(text.len()), text.scalar_at_byte(value.len()),
             text.utf16_at_scalar(text.len()), text.byte_at_utf16(utf16), text.scalar_at_utf16(utf16)),
            (Some(value.len()), Some(text.len()), Some(utf16), Some(value.len()), Some(text.len())));
        assert!(ScalarText::new(&format!("\u{201c}{}", "a".repeat(1024))).offsets.len() < 10);
        let orig = ScalarText::new("\u{1f9ab} a");
        let rec = orig.with_same_coordinates("\u{1f98a}\na");
        assert!(matches!(&rec.offsets, Cow::Borrowed(_)) && rec.utf16_at_byte(5) == orig.utf16_at_byte(5));
        assert_eq!((rec.lines(), orig.lines()), (&[[0, 4, 0], [5, 6, 3]][..], &[[0, 6, 0]][..]));
        let nb = ScalarText::new("a\u{1f9ab}b");
        assert_eq!(
            (nb.scalar_at_byte(2), nb.utf16_at_byte(2), nb.byte_at_scalar(4), nb.byte_at_utf16(2),
             nb.scalar_at_utf16(2), nb.byte_at_utf16_floor(2), nb.byte_at_utf16_ceil(2),
             nb.byte_at_utf16(1), nb.byte_at_utf16(3), nb.byte_at_utf16(4)),
            (None, None, None, None, None, Some(1), Some(5), Some(1), Some(5), Some(6)));
        assert_eq!(
            (nb.slice(1..2), nb.slice(std::ops::Range { start: 2, end: 1 }), nb.slice(0..4), nb.byte_at_utf16_floor(5), nb.byte_at_utf16_ceil(5)),
            (Some("\u{1f9ab}"), None, None, None, None));
        let crlf = "a\rb\r\nc\nd";
        let ct = ScalarText::new(crlf);
        assert_eq!((ct.len(), ct.utf16_len(), ct.utf16_at_byte(crlf.find('\n').unwrap()), ct.slice(1..5)),
            (8, 8, Some(4), Some("\rb\r\n")));
        let ws = [
            '\u{0009}', '\u{000a}', '\u{000b}', '\u{000c}', '\u{000d}', '\u{0020}', '\u{00a0}',
            '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
            '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200a}', '\u{2028}', '\u{2029}',
            '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}'];
        assert!(ws.into_iter().all(javascript_whitespace) && !javascript_whitespace('\u{0085}') && !javascript_whitespace('\u{180e}'));
        for (raw, exp) in [("\r\n A\u{feff}\tB\u{0085}\n", "A B\u{0085}"), ("\r", ""), ("\n", ""), ("\r\n", "")] {
            assert_eq!(normalize_javascript_whitespace(raw), exp);
        }
        for s in [
            "Québec (P.G.) v. Lacombe, 2010 SCC 38", "Smith & Co. Ltd. v. Re Pacific Construction Inc.",
            "  ---   123-456   ", "",
        ] {
            let exp: Vec<_> = folded_characters(s).map(|c| if c.is_alphanumeric() { c } else { ' ' })
                .collect::<String>().split_whitespace().map(str::to_owned).collect();
            assert_eq!(folded_words(s), exp);
        }
    }
}
