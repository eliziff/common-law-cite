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
        if value.is_ascii() {
            return Self {
                offsets: Vec::new(),
                scalar_len: value.len(),
                utf16_len: value.len(),
            };
        }
        const STRIDE: usize = 256;
        let mut offsets = Vec::new();
        // A run of ASCII advances all three axes together, so its checkpoints are placed
        // without reading its characters one by one.
        let bytes = value.as_bytes();
        let (mut byte, mut scalar_len, mut utf16_len) = (0usize, 0usize, 0usize);
        while byte < bytes.len() {
            let run = bytes[byte..]
                .iter()
                .position(|value| !value.is_ascii())
                .unwrap_or(bytes.len() - byte);
            let mut checkpoint = scalar_len.next_multiple_of(STRIDE);
            while checkpoint < scalar_len + run {
                let ahead = checkpoint - scalar_len;
                offsets.push([checkpoint, byte + ahead, utf16_len + ahead]);
                checkpoint += STRIDE;
            }
            byte += run;
            scalar_len += run;
            utf16_len += run;
            if let Some(&lead) = bytes.get(byte) {
                if scalar_len % STRIDE == 0 {
                    offsets.push([scalar_len, byte, utf16_len]);
                }
                // A lead byte gives its character's length; four bytes are two UTF-16 units.
                let (width, units) = match lead {
                    0xF0.. => (4, 2),
                    0xE0.. => (3, 1),
                    _ => (2, 1),
                };
                byte += width;
                scalar_len += 1;
                utf16_len += units;
            }
        }
        if offsets.last().is_none_or(|offset| offset[0] != scalar_len) {
            offsets.push([scalar_len, value.len(), utf16_len]);
        }
        Self {
            offsets,
            scalar_len,
            utf16_len,
        }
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
        let coordinates = ScalarCoordinates::new(value);
        Self {
            value,
            offsets: Cow::Owned(coordinates.offsets),
            scalar_len: coordinates.scalar_len,
            utf16_len: coordinates.utf16_len,
            lines: OnceLock::new(),
        }
    }

    #[inline]
    pub fn with_coordinates(value: &'a str, coordinates: &'a ScalarCoordinates) -> Self {
        Self {
            value,
            offsets: Cow::Borrowed(&coordinates.offsets),
            scalar_len: coordinates.scalar_len,
            utf16_len: coordinates.utf16_len,
            lines: OnceLock::new(),
        }
    }

    #[inline]
    pub fn with_same_coordinates<'b>(&'b self, value: &'b str) -> ScalarText<'b> {
        debug_assert!(self
            .value
            .char_indices()
            .map(|(byte, character)| (byte, character.len_utf8()))
            .eq(value
                .char_indices()
                .map(|(byte, character)| (byte, character.len_utf8()))));
        ScalarText {
            value,
            offsets: Cow::Borrowed(self.offsets.as_ref()),
            scalar_len: self.scalar_len,
            utf16_len: self.utf16_len,
            lines: OnceLock::new(),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.scalar_len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.scalar_len == 0
    }

    #[inline]
    pub fn utf16_len(&self) -> usize {
        self.utf16_len
    }

    #[inline]
    pub fn lines(&self) -> &[[usize; 3]] {
        self.lines.get_or_init(|| self.line_map())
    }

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
            if self.offsets.is_empty() {
                utf16_start = byte_start;
            } else {
                utf16_start += utf16_len(raw) + newline;
            }
        }
        lines
    }

    #[inline]
    fn checkpoint(&self, value: usize, axis: usize) -> [usize; 3] {
        self.offsets[self.offsets.partition_point(|offset| offset[axis] <= value) - 1]
    }

    #[inline]
    pub fn scalar_at_byte(&self, byte: usize) -> Option<usize> {
        if byte > self.value.len() || !self.value.is_char_boundary(byte) {
            return None;
        }
        if self.offsets.is_empty() {
            return Some(byte);
        }
        let offset = self.checkpoint(byte, 1);
        Some(offset[0] + self.value[offset[1]..byte].chars().count())
    }

    #[inline]
    pub fn scalar(&self, byte: usize) -> usize {
        self.scalar_at_byte(byte)
            .expect("byte offset must be an in-bounds UTF-8 boundary")
    }

    #[inline]
    pub fn byte_at_scalar(&self, scalar: usize) -> Option<usize> {
        if scalar > self.scalar_len {
            return None;
        }
        if self.offsets.is_empty() {
            return Some(scalar);
        }
        let offset = self.checkpoint(scalar, 0);
        if offset[0] == scalar {
            return Some(offset[1]);
        }
        self.value[offset[1]..]
            .char_indices()
            .nth(scalar - offset[0])
            .map(|(byte, _)| offset[1] + byte)
    }

    #[inline]
    pub fn byte(&self, scalar: usize) -> usize {
        self.byte_at_scalar(scalar)
            .expect("scalar offset must be in bounds")
    }

    #[inline]
    pub fn utf16_at_scalar(&self, scalar: usize) -> Option<usize> {
        if scalar > self.scalar_len {
            return None;
        }
        if self.offsets.is_empty() {
            return Some(scalar);
        }
        let offset = self.checkpoint(scalar, 0);
        let utf16 = self.value[offset[1]..]
            .chars()
            .take(scalar - offset[0])
            .fold(offset[2], |sum, c| sum + c.len_utf16());
        Some(utf16)
    }

    #[inline]
    pub fn utf16(&self, scalar: usize) -> usize {
        self.utf16_at_scalar(scalar)
            .expect("scalar offset must be in bounds")
    }

    #[inline]
    pub fn scalar_at_utf16(&self, utf16: usize) -> Option<usize> {
        self.byte_bounds_at_utf16(utf16)
            .and_then(|(_, _, scalar)| scalar)
    }

    #[inline]
    pub fn utf16_at_byte(&self, byte: usize) -> Option<usize> {
        if byte > self.value.len() || !self.value.is_char_boundary(byte) {
            return None;
        }
        if self.offsets.is_empty() {
            return Some(byte);
        }
        let offset = self.checkpoint(byte, 1);
        Some(offset[2] + self.value[offset[1]..byte].encode_utf16().count())
    }

    #[inline]
    pub fn utf16_of_byte(&self, byte: usize) -> usize {
        self.utf16_at_byte(byte)
            .expect("byte offset must be an in-bounds UTF-8 boundary")
    }

    #[inline]
    pub fn byte_of_utf16(&self, utf16: usize) -> usize {
        self.byte_at_utf16(utf16)
            .expect("UTF-16 offset must be an in-bounds scalar boundary")
    }

    #[inline]
    pub fn byte_at_utf16(&self, utf16: usize) -> Option<usize> {
        self.byte_bounds_at_utf16(utf16)
            .and_then(|(floor, ceil, _)| (floor == ceil).then_some(floor))
    }

    #[inline]
    fn byte_bounds_at_utf16(&self, utf16: usize) -> Option<(usize, usize, Option<usize>)> {
        if utf16 > self.utf16_len {
            return None;
        }
        if self.offsets.is_empty() {
            return Some((utf16, utf16, Some(utf16)));
        }
        let offset = self.checkpoint(utf16, 2);
        if offset[2] == utf16 {
            return Some((offset[1], offset[1], Some(offset[0])));
        }
        let [mut scalar, mut byte, mut used] = offset;
        let bytes = self.value.as_bytes();
        loop {
            // A run of ASCII advances all three axes together.
            let run = bytes[byte..].iter().take(utf16 - used).take_while(|value| value.is_ascii()).count();
            (scalar, byte, used) = (scalar + run, byte + run, used + run);
            if used == utf16 {
                return Some((byte, byte, Some(scalar)));
            }
            let character = self.value[byte..].chars().next()?;
            let next = used + character.len_utf16();
            if utf16 < next {
                return Some((byte, byte + character.len_utf8(), None));
            }
            (scalar, byte, used) = (scalar + 1, byte + character.len_utf8(), next);
            if used == utf16 {
                return Some((byte, byte, Some(scalar)));
            }
        }
    }

    #[inline]
    pub fn byte_at_utf16_floor(&self, utf16: usize) -> Option<usize> {
        self.byte_bounds_at_utf16(utf16).map(|(floor, _, _)| floor)
    }

    #[inline]
    pub fn byte_at_utf16_ceil(&self, utf16: usize) -> Option<usize> {
        self.byte_bounds_at_utf16(utf16).map(|(_, ceil, _)| ceil)
    }

    #[inline]
    pub fn slice(&self, range: Range<usize>) -> Option<&'a str> {
        self.value
            .get(self.byte_at_scalar(range.start)?..self.byte_at_scalar(range.end)?)
    }

    #[inline]
    pub fn slice_utf16(&self, range: Range<usize>) -> Option<&'a str> {
        if range.start > range.end {
            return None;
        }
        self.value
            .get(self.byte_at_utf16(range.start)?..self.byte_at_utf16(range.end)?)
    }
}

#[inline]
pub fn utf16_len(value: &str) -> usize {
    if value.is_ascii() {
        value.len()
    } else {
        value.encode_utf16().count()
    }
}

/// Return the shortest valid UTF-8 prefix containing `limit` JavaScript code
/// units. The final scalar is retained when the limit splits a surrogate pair.
#[inline]
pub fn utf16_prefix_ceil(value: &str, limit: usize) -> &str {
    if value.is_ascii() {
        return &value[..value.len().min(limit)];
    }
    let mut utf16 = 0;
    for (byte, character) in value.char_indices() {
        if utf16 >= limit {
            return &value[..byte];
        }
        utf16 += character.len_utf16();
    }
    value
}

/// Return at most the final `limit` Unicode scalars without indexing the prefix.
#[inline]
pub fn last_scalars(value: &str, limit: usize) -> &str {
    if limit == 0 || value.is_ascii() {
        return &value[value.len().saturating_sub(limit)..];
    }
    let at = limit - 1;
    let byte = value.char_indices().nth_back(at).map_or(0, |at| at.0);
    &value[byte..]
}

#[inline]
pub fn equal_fold(left: &str, right: &str) -> bool {
    if left.is_ascii() && right.is_ascii() {
        left.eq_ignore_ascii_case(right)
    } else {
        left.chars().flat_map(char::to_lowercase).eq(right.chars().flat_map(char::to_lowercase))
    }
}

/// The code points matched by ECMAScript `\s`: Unicode WhiteSpace plus line
/// terminators and BOM, deliberately excluding U+0085.
#[inline]
pub fn javascript_whitespace(character: char) -> bool {
    character == '\u{feff}' || (character != '\u{0085}' && character.is_whitespace())
}

#[inline]
pub fn trim_javascript_whitespace(value: &str) -> &str {
    value.trim_matches(javascript_whitespace)
}

#[inline]
pub fn trim_javascript_start(value: &str) -> &str {
    value.trim_start_matches(javascript_whitespace)
}

/// Collapse ECMAScript whitespace runs to one ASCII space and trim runs at
/// both ends. Non-whitespace code points, including U+0085, are unchanged.
#[inline]
pub fn normalize_javascript_whitespace(value: &str) -> String {
    collapse(value, javascript_whitespace)
}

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
        if blank(character) {
            separating = !normalized.is_empty();
        } else {
            if separating {
                normalized.push(' ');
            }
            normalized.push(character);
            separating = false;
        }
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
        let mut out = String::with_capacity(surface.len());
        for &b in surface.as_bytes() {
            if b.is_ascii_alphanumeric() {
                out.push(b.to_ascii_lowercase() as char);
            }
        }
        return out;
    }
    folded_characters(surface).filter(|character| character.is_alphanumeric()).collect()
}

/// A surface's folded words ("Québec (P.G.)" is "quebec", "p", "g"): its folded letters and digits, split at anything else.
pub fn folded_words(surface: &str) -> Vec<String> {
    if surface.is_ascii() {
        let mut words = Vec::new();
        let bytes = surface.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            while i < bytes.len() && !bytes[i].is_ascii_alphanumeric() {
                i += 1;
            }
            if i == bytes.len() {
                break;
            }
            let mut word = String::new();
            while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
                word.push(bytes[i].to_ascii_lowercase() as char);
                i += 1;
            }
            words.push(word);
        }
        return words;
    }
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in folded_characters(surface) {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_round_trip_empty_combining_and_non_bmp_text() {
        let empty = ScalarText::new("");
        assert_eq!(empty.byte_at_scalar(0), Some(0));
        assert_eq!(empty.scalar_at_byte(0), Some(0));
        assert_eq!(empty.byte_at_utf16(0), Some(0));
        assert_eq!(empty.scalar_at_utf16(0), Some(0));
        assert_eq!(empty.slice(0..0), Some(""));

        let value = "A\u{301}\u{1f9ab}\u{6587}";
        let text = ScalarText::new(value);
        let mut utf16 = 0;
        for (scalar, (byte, character)) in value.char_indices().enumerate() {
            assert_eq!(text.byte_at_scalar(scalar), Some(byte));
            assert_eq!(text.scalar_at_byte(byte), Some(scalar));
            assert_eq!(text.utf16_at_scalar(scalar), Some(utf16));
            assert_eq!(text.utf16_at_byte(byte), Some(utf16));
            assert_eq!(text.scalar_at_utf16(utf16), Some(scalar));
            assert_eq!(text.byte_at_utf16(utf16), Some(byte));
            utf16 += character.len_utf16();
        }
        assert_eq!(text.byte_at_scalar(text.len()), Some(value.len()));
        assert_eq!(text.scalar_at_byte(value.len()), Some(text.len()));
        assert_eq!(text.utf16_at_scalar(text.len()), Some(utf16));
        assert_eq!(text.byte_at_utf16(utf16), Some(value.len()));
        assert_eq!(text.scalar_at_utf16(utf16), Some(text.len()));
    }

    #[test]
    fn non_ascii_coordinate_index_stays_sparse() {
        let value = format!("\u{201c}{}", "a".repeat(1024));
        assert!(ScalarText::new(&value).offsets.len() < 10);
    }

    #[test]
    fn same_length_view_borrows_coordinates_but_indexes_its_own_lines() {
        let original = ScalarText::new("\u{1f9ab} a");
        let recovered = original.with_same_coordinates("\u{1f98a}\na");

        assert!(matches!(&recovered.offsets, Cow::Borrowed(_)));
        assert_eq!(recovered.utf16_at_byte(5), original.utf16_at_byte(5));
        assert_eq!(recovered.lines(), &[[0, 4, 0], [5, 6, 3]]);
        assert_eq!(original.lines(), &[[0, 6, 0]]);
    }

    #[test]
    fn exact_coordinates_and_slices_reject_non_boundaries() {
        let text = ScalarText::new("a\u{1f9ab}b");
        assert_eq!(text.scalar_at_byte(2), None);
        assert_eq!(text.utf16_at_byte(2), None);
        assert_eq!(text.byte_at_scalar(4), None);
        assert_eq!(text.byte_at_utf16(2), None);
        assert_eq!(text.scalar_at_utf16(2), None);
        assert_eq!(text.byte_at_utf16_floor(2), Some(1));
        assert_eq!(text.byte_at_utf16_ceil(2), Some(5));
        assert_eq!(text.byte_at_utf16(1), Some(1));
        assert_eq!(text.byte_at_utf16(3), Some(5));
        assert_eq!(text.byte_at_utf16(4), Some(6));
        assert_eq!(text.slice(1..2), Some("\u{1f9ab}"));
        assert_eq!(text.slice(2..1), None);
        assert_eq!(text.slice(0..4), None);
        assert_eq!(text.byte_at_utf16_floor(5), None);
        assert_eq!(text.byte_at_utf16_ceil(5), None);
    }

    #[test]
    fn cr_lf_and_crlf_keep_original_coordinates() {
        let value = "a\rb\r\nc\nd";
        let text = ScalarText::new(value);
        assert_eq!(text.len(), 8);
        assert_eq!(text.utf16_len(), 8);
        assert_eq!(text.utf16_at_byte(value.find('\n').unwrap()), Some(4));
        assert_eq!(text.slice(1..5), Some("\rb\r\n"));
    }

    #[test]
    fn javascript_whitespace_matches_ecmascript_exactly() {
        let whitespace = [
            '\u{0009}', '\u{000a}', '\u{000b}', '\u{000c}', '\u{000d}', '\u{0020}', '\u{00a0}',
            '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
            '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200a}', '\u{2028}', '\u{2029}',
            '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}',
        ];
        assert!(whitespace.into_iter().all(javascript_whitespace));
        assert!(!javascript_whitespace('\u{0085}'));
        assert!(!javascript_whitespace('\u{180e}'));
    }

    #[test]
    fn javascript_whitespace_normalization_preserves_non_whitespace() {
        assert_eq!(
            normalize_javascript_whitespace("\r\n A\u{feff}\tB\u{0085}\n"),
            "A B\u{0085}"
        );
        assert_eq!(normalize_javascript_whitespace("\r"), "");
        assert_eq!(normalize_javascript_whitespace("\n"), "");
        assert_eq!(normalize_javascript_whitespace("\r\n"), "");
    }

    fn baseline_folded_words(surface: &str) -> Vec<String> {
        folded_characters(surface)
            .map(|character| if character.is_alphanumeric() { character } else { ' ' })
            .collect::<String>()
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn folded_words_parity_and_bench() {
        let samples = [
            "Québec (P.G.) v. Lacombe, 2010 SCC 38",
            "Smith & Co. Ltd. v. Re Pacific Construction Inc.",
            "  ---   123-456   ",
            "",
        ];
        for s in samples {
            assert_eq!(folded_words(s), baseline_folded_words(s));
        }
        let ascii = "Smith & Sons Construction Corp. v. Attorney General of Canada Inc.";
        let t0 = std::time::Instant::now();
        for _ in 0..5000 {
            std::hint::black_box(baseline_folded_words(ascii));
        }
        let base_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = std::time::Instant::now();
        for _ in 0..5000 {
            std::hint::black_box(folded_words(ascii));
        }
        let opt_ms = t1.elapsed().as_secs_f64() * 1000.0;
        eprintln!("[bench] folded_words: baseline={:.2}ms opt={:.2}ms speedup={:.2}x", base_ms, opt_ms, base_ms / opt_ms);
    }
}
