//! Text cleaning with source offset maps (eyecite `clean_text`).
//! Steps: `Html`, `Xml`, `InlineWhitespace`, `AllWhitespace`, `Underscores`, `ZeroWidth`.
use crate::model::Span;
use crate::text::python_whitespace as is_space;
use serde::{Deserialize, Serialize};
use std::ops::Range;
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum DiffOperation { #[serde(rename = "=")] Equal, #[serde(rename = "+")] Insert, #[serde(rename = "-")] Delete }
pub type DiffStep = (DiffOperation, usize);
type Diff = (DiffOperation, Vec<char>);
fn diff(before: &str, after: &str) -> Vec<Diff> { diff_main(&before.chars().collect::<Vec<_>>(), &after.chars().collect::<Vec<_>>()) }
fn common_prefix(l: &[char], r: &[char]) -> usize { l.iter().zip(r).take_while(|(a, b)| a == b).count() }
fn common_suffix(l: &[char], r: &[char]) -> usize { l.iter().rev().zip(r.iter().rev()).take_while(|(a, b)| a == b).count() }
fn diff_main(old: &[char], new: &[char]) -> Vec<Diff> {
    use DiffOperation::*;
    if old == new { return if old.is_empty() { Vec::new() } else { vec![(Equal, old.to_vec())] }; }
    let prefix = common_prefix(old, new);
    let (old, new, written) = (&old[prefix..], &new[prefix..], &old[..prefix]);
    let suffix = common_suffix(old, new);
    let mut diffs = if prefix > 0 { vec![(Equal, written.to_vec())] } else { Vec::new() };
    diffs.extend(compute(&old[..old.len() - suffix], &new[..new.len() - suffix]));
    if suffix > 0 { diffs.push((Equal, old[old.len() - suffix..].to_vec())); }
    cleanup_merge(&mut diffs); diffs
}
fn compute(old: &[char], new: &[char]) -> Vec<Diff> {
    use DiffOperation::*;
    if old.is_empty() { return vec![(Insert, new.to_vec())]; }
    if new.is_empty() { return vec![(Delete, old.to_vec())]; }
    let (long, short, edit) = if old.len() > new.len() { (old, new, Delete) } else { (new, old, Insert) };
    if let Some(at) = long.windows(short.len()).position(|w| w == short) {
        return vec![(edit, long[..at].to_vec()), (Equal, short.to_vec()), (edit, long[at + short.len()..].to_vec())];
    }
    if short.len() == 1 { return vec![(Delete, old.to_vec()), (Insert, new.to_vec())]; }
    bisect(old, new)
}
fn advance_myers(v: &[isize], offset: isize, k: isize, d: isize) -> (isize, isize) {
    let at = offset + k;
    let x = if k == -d || (k != d && v[(at - 1) as usize] < v[(at + 1) as usize]) { v[(at + 1) as usize] } else { v[(at - 1) as usize] + 1 };
    (x, x - k)
}
struct MyersCtx<'a> { old: &'a [char], new: &'a [char], offset: isize, length: isize, delta: isize }
impl MyersCtx<'_> {
    fn step(&self, d: isize, forward: bool, check: bool, v: &mut [isize], v_other: &[isize], krange: &mut (isize, isize)) -> Option<(isize, isize)> {
        let (n, m, mut k) = (self.old.len() as isize, self.new.len() as isize, krange.0 - d);
        while k < d + 1 - krange.1 {
            let (mut x, mut y) = advance_myers(v, self.offset, k, d);
            while x < n && y < m && if forward { self.old[x as usize] == self.new[y as usize] } else { self.old[(n - x - 1) as usize] == self.new[(m - y - 1) as usize] } { x += 1; y += 1; }
            v[(self.offset + k) as usize] = x;
            if x > n { krange.1 += 2; } else if y > m { krange.0 += 2; } else if check {
                let other = self.offset + self.delta - k;
                if (0..self.length).contains(&other) && v_other[other as usize] != -1 {
                    if forward && x >= n - v_other[other as usize] { return Some((x, y)); }
                    if !forward && v_other[other as usize] >= n - x { let x1 = v_other[other as usize]; return Some((x1, self.offset + x1 - other)); }
                }
            }
            k += 2;
        }
        None
    }
}
/// Myers' middle snake: the diff split where the forward and reverse paths meet.
fn bisect(old: &[char], new: &[char]) -> Vec<Diff> {
    let (n, m) = (old.len() as isize, new.len() as isize);
    let max_d = (n + m + 1) / 2;
    let ctx = MyersCtx { old, new, offset: max_d, length: 2 * max_d, delta: n - m };
    let (front, mut v1, mut v2, mut k1, mut k2) = (ctx.delta % 2 != 0, vec![-1isize; ctx.length as usize], vec![-1isize; ctx.length as usize], (0, 0), (0, 0));
    (v1[(ctx.offset + 1) as usize], v2[(ctx.offset + 1) as usize]) = (0, 0);
    let split = |x: isize, y: isize| {
        let mut d = diff_main(&old[..x as usize], &new[..y as usize]); d.extend(diff_main(&old[x as usize..], &new[y as usize..])); d
    };
    for d in 0..max_d {
        if let Some((x, y)) = ctx.step(d, true, front, &mut v1, &v2, &mut k1) { return split(x, y); }
        if let Some((x, y)) = ctx.step(d, false, !front, &mut v2, &v1, &mut k2) { return split(x, y); }
    }
    vec![(DiffOperation::Delete, old.to_vec()), (DiffOperation::Insert, new.to_vec())]
}
/// Diff Match Patch's `diff_cleanupMerge`.
fn cleanup_merge(diffs: &mut Vec<Diff>) {
    use DiffOperation::*;
    diffs.push((Equal, Vec::new()));
    let (mut ptr, mut dels, mut ins, mut deleted, mut inserted) = (0, 0, 0, Vec::new(), Vec::new());
    while ptr < diffs.len() {
        match diffs[ptr].0 {
            Insert => { ins += 1; inserted.extend_from_slice(&diffs[ptr].1); ptr += 1; }
            Delete => { dels += 1; deleted.extend_from_slice(&diffs[ptr].1); ptr += 1; }
            Equal => {
                if dels + ins > 1 {
                    if dels != 0 && ins != 0 {
                        let pre = common_prefix(&inserted, &deleted);
                        if pre != 0 {
                            match (ptr - dels - ins).checked_sub(1).filter(|&at| diffs[at].0 == Equal) {
                                Some(at) => diffs[at].1.extend_from_slice(&inserted[..pre]),
                                None => { diffs.insert(0, (Equal, inserted[..pre].to_vec())); ptr += 1; }
                            }
                            inserted.drain(..pre); deleted.drain(..pre);
                        }
                        let suf = common_suffix(&inserted, &deleted);
                        if suf != 0 { diffs[ptr].1.splice(0..0, inserted.split_off(inserted.len() - suf)); deleted.truncate(deleted.len() - suf); }
                    }
                    let merged: Vec<_> = [(Delete, std::mem::take(&mut deleted)), (Insert, std::mem::take(&mut inserted))].into_iter().filter(|(_, t)| !t.is_empty()).collect();
                    ptr -= dels + ins; let count = merged.len();
                    diffs.splice(ptr..ptr + dels + ins, merged); ptr += count + 1;
                } else if ptr != 0 && diffs[ptr - 1].0 == Equal {
                    let eq = diffs.remove(ptr).1; diffs[ptr - 1].1.extend(eq);
                } else { ptr += 1; }
                (dels, ins) = (0, 0); deleted.clear(); inserted.clear();
            }
        }
    }
    if diffs.last().is_some_and(|(_, t)| t.is_empty()) { diffs.pop(); }
    let (mut changed, mut ptr) = (false, 1);
    while ptr + 1 < diffs.len() {
        if diffs[ptr - 1].0 == Equal && diffs[ptr + 1].0 == Equal {
            let (prev, next, edit) = (diffs[ptr - 1].1.clone(), diffs[ptr + 1].1.clone(), diffs[ptr].1.clone());
            if edit.ends_with(&prev) && !prev.is_empty() {
                diffs[ptr].1 = [&prev[..], &edit[..edit.len() - prev.len()]].concat();
                diffs[ptr + 1].1.splice(0..0, prev); diffs.remove(ptr - 1); changed = true;
            } else if edit.starts_with(&next) {
                diffs[ptr - 1].1.extend_from_slice(&next);
                diffs[ptr].1 = [&edit[next.len()..], &next[..]].concat(); diffs.remove(ptr + 1); changed = true;
            }
        }
        ptr += 1;
    }
    if changed { cleanup_merge(diffs); }
}
/// Eyecite `utils.placeholder_markup` matching `<([/a-z])[^>]+>`, preserving character counts.
pub(crate) fn placeholder_markup(source: &str) -> String {
    let (bytes, mut out, mut i) = (source.as_bytes(), String::with_capacity(source.len()), 0);
    while i < bytes.len() {
        if bytes[i] == b'<' && bytes.get(i + 1).is_some_and(|&b| b == b'/' || b.is_ascii_lowercase()) {
            if let Some(rel) = source[i + 2..].find('>').filter(|&r| r > 0) {
                let closing = bytes[i + 1] == b'/';
                out.push_str(if closing { "</" } else { "<" });
                out.extend(std::iter::repeat_n('X', source[i + 2..i + 2 + rel].chars().count() + usize::from(!closing)));
                out.push('>'); i += rel + 3; continue;
            }
        }
        let ch = source[i..].chars().next().unwrap(); out.push(ch); i += ch.len_utf8();
    }
    out
}
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Step { Html, Xml, InlineWhitespace, AllWhitespace, Underscores, ZeroWidth }
impl Step {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name { "html" => Self::Html, "xml" => Self::Xml, "inline_whitespace" => Self::InlineWhitespace, "all_whitespace" => Self::AllWhitespace, "underscores" => Self::Underscores, "zero_width" => Self::ZeroWidth, _ => return None })
    }
}
/// Cleaned text with its exact map back to the source.
#[derive(Clone, Debug, Default)]
pub struct Cleaned { pub text: String, starts: Vec<usize>, ends: Vec<usize>, source_len: usize, initial_end: usize, terminal_start: usize }
#[derive(Clone, Copy, Debug)]
struct Unit { character: char, start: usize, end: usize }
impl Cleaned {
    /// Align caller-supplied text to this document's visible text, composing the edit map with the source map.
    pub fn align(&self, text: &str) -> Self {
        if self.text == text { return self.clone(); }
        let (orig, mut at, mut mapped) = (self.units(), 0, Vec::with_capacity(text.chars().count()));
        for (op, chars) in diff(&self.text, text) {
            for character in chars {
                match op {
                    DiffOperation::Equal => { mapped.push(orig[at]); at += 1; } DiffOperation::Delete => at += 1,
                    DiffOperation::Insert => { let o = orig.get(at).map_or(self.source_len, |u| u.start); mapped.push(Unit { character, start: o, end: o }); }
                }
            }
        }
        Self::from_units(mapped, self.source_len)
    }
    pub fn identity(source: &str) -> Self { Self::from_units(units(source), source.len()) }
    fn from_units(units: Vec<Unit>, source_len: usize) -> Self {
        let (mut text, mut starts, mut ends) = (String::with_capacity(units.len()), Vec::with_capacity(units.len()), Vec::with_capacity(units.len()));
        for u in &units {
            text.push(u.character); let n = u.character.len_utf8();
            starts.resize(starts.len() + n, u.start); ends.resize(ends.len() + n, u.end);
        }
        Self { text, initial_end: starts.first().copied().unwrap_or(source_len), terminal_start: ends.last().copied().unwrap_or(source_len), starts, ends, source_len }
    }
    fn units(&self) -> Vec<Unit> { self.text.char_indices().map(|(o, character)| Unit { character, start: self.starts[o], end: self.ends[o] }).collect() }
    pub fn source_offset(&self, offset: usize) -> Option<usize> {
        if offset == self.text.len() { Some(self.terminal_start) } else { self.text.is_char_boundary(offset).then(|| self.starts[offset]) }
    }
    pub fn source_range(&self, range: Range<usize>) -> Option<Range<usize>> {
        if range.start > range.end || range.end > self.text.len() || !self.text.is_char_boundary(range.start) || !self.text.is_char_boundary(range.end) { return None; }
        Some(self.source_offset(range.start)?..if range.end == 0 { self.initial_end } else { self.ends[range.end - 1] })
    }
    pub fn source_span(&self, span: &Span, source: &str) -> Option<Span> {
        let range = self.source_range(span.start..span.end)?;
        Some(Span { text: source.get(range.clone())?.to_owned(), start: range.start, end: range.end })
    }
    pub fn then(&self, steps: &[Step]) -> Cleaned { apply(self.units(), self.source_len, steps) }
}
/// Pinned Eyecite SpanUpdater mapping cleaned UTF-8 byte offsets back to source bytes.
pub(crate) struct SpanUpdater<'a> { before: crate::text::ScalarText<'a>, after: crate::text::ScalarText<'a>, updates: Vec<(usize, usize, bool)> }
impl<'a> SpanUpdater<'a> {
    pub fn new(text: &'a str, source: &'a str, target: &str, supplied: Option<&[DiffStep]>) -> Result<Self, &'static str> {
        let (before, after) = (crate::text::ScalarText::new(text), crate::text::ScalarText::new(source));
        let generated;
        let steps = match supplied { Some(s) => s, None => { generated = diff(text, target).into_iter().map(|(op, c)| (op, c.len())).collect::<Vec<_>>(); &generated } };
        let ((mut old, mut new), (old_len, new_len), mut updates) = ((0, 0), (before.len(), after.len()), Vec::new());
        for &(op, n) in steps {
            match op {
                DiffOperation::Equal => { if n > old_len - old || n > new_len - new { return Err("alignment exceeds text length"); } updates.push((old, new, true)); old += n; new += n; }
                DiffOperation::Insert => { if n > new_len - new { return Err("alignment exceeds source length"); } new += n; }
                DiffOperation::Delete => { if n > old_len - old { return Err("alignment exceeds text length"); } updates.push((old, new, false)); old += n; }
            }
        }
        if old != old_len || new != new_len { return Err("alignment does not cover text and source"); }
        Ok(Self { before, after, updates })
    }
    pub fn byte(&self, byte: usize, right: bool) -> Option<usize> {
        let offset = self.before.scalar_at_byte(byte)?;
        let pos = self.updates.partition_point(|&(s, _, _)| if right { s <= offset } else { s < offset });
        let &(start, target, rel) = self.updates.get(pos.checked_sub(1).or_else(|| self.updates.len().checked_sub(1))?)?;
        self.after.byte_at_scalar(if rel { target.checked_add(offset)?.checked_sub(start)? } else { target })
    }
}
fn units(text: &str) -> Vec<Unit> { text.char_indices().map(|(start, character)| Unit { character, start, end: start + character.len_utf8() }).collect() }
pub fn clean(source: &str, steps: &[Step]) -> Cleaned { apply(units(source), source.len(), steps) }
fn apply(mut current: Vec<Unit>, source_len: usize, steps: &[Step]) -> Cleaned {
    for step in steps {
        match step {
            Step::Html => current = html(&current),
            Step::Xml => if current.len() >= 7 && b"<?xml".iter().enumerate().all(|(i, &b)| current[i].character == b as char) {
                let line_end = current[5..].iter().position(|u| u.character == '\n').map_or(current.len(), |p| 5 + p);
                if let Some(k) = current[5..line_end].windows(2).position(|w| w[0].character == '?' && w[1].character == '>') { current.drain(..7 + k); }
            },
            Step::InlineWhitespace => collapse_in_place(&mut current, |c| matches!(c, ' ' | '\t')),
            Step::AllWhitespace => collapse_in_place(&mut current, |c| c == '\u{200b}' || is_space(c)),
            Step::Underscores => underscores_in_place(&mut current),
            Step::ZeroWidth => current.retain(|u| !matches!(u.character, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}' | '\u{ad}')),
        }
    }
    Cleaned::from_units(current, source_len)
}
fn collapse_in_place(units: &mut Vec<Unit>, matches: impl Fn(char) -> bool) {
    let (mut w, mut in_run) = (0usize, false);
    for r in 0..units.len() {
        let u = units[r];
        if matches(u.character) {
            if in_run { units[w - 1].end = units[w - 1].end.max(u.end); continue; }
            units[w] = Unit { character: ' ', ..u }; in_run = true;
        } else { units[w] = u; in_run = false; }
        w += 1;
    }
    units.truncate(w);
}
fn underscores_in_place(units: &mut Vec<Unit>) {
    let (mut w, mut pos) = (0usize, 0usize);
    while pos < units.len() {
        let mut end = pos + 1;
        if units[pos].character == '_' { while end < units.len() && units[end].character == '_' { end += 1; } }
        if units[pos].character != '_' || end - pos == 1 { units[w] = units[pos]; w += 1; }
        pos = end;
    }
    units.truncate(w);
}
struct Html<'a> { input: &'a [Unit], output: Vec<Unit> }
impl Html<'_> {
    fn char_at(&self, pos: usize) -> Option<char> { self.input.get(pos).map(|u| u.character) }
    fn starts_with_ignore_case(&self, pos: usize, lit: &str) -> bool { lit.chars().enumerate().all(|(o, e)| self.char_at(pos + o).is_some_and(|ch| ch.eq_ignore_ascii_case(&e))) }
    fn tag_end(&self, start: usize) -> Option<usize> {
        let (mut pos, mut prev_sig) = (start + 1, '<');
        while let Some(ch) = self.char_at(pos) {
            match ch {
                '>' => return Some(pos + 1),
                '"' | '\'' if prev_sig == '=' => { pos = (pos + 1..self.input.len()).find(|&at| self.input[at].character == ch)? + 1; prev_sig = ch; continue; }
                _ => { if !ch.is_whitespace() { prev_sig = ch; } pos += 1; }
            }
        }
        None
    }
    fn find_ignore_case(&self, from: usize, lit: &str) -> Option<usize> { (from..self.input.len()).find(|&p| self.starts_with_ignore_case(p, lit)) }
    fn entity(&self, start: usize) -> Option<(char, usize)> {
        let (mut name, mut pos) = (String::new(), start + 1);
        while let Some(ch) = self.char_at(pos) {
            if ch == ';' { break; }
            if !(ch.is_ascii_alphanumeric() || ch == '#') || name.len() > 32 { return None; }
            name.push(ch); pos += 1;
        }
        self.char_at(pos).filter(|&ch| ch == ';')?;
        let decoded = if let Some(num) = name.strip_prefix('#') {
            let val = match num.strip_prefix(['x', 'X']) { Some(h) => u32::from_str_radix(h, 16).ok()?, None => num.parse::<u32>().ok()? };
            char::from_u32(val).filter(|&c| c != '\0').unwrap_or('\u{fffd}')
        } else { crate::text::word_map_get("named_entities", &name).and_then(|s| s.chars().next())? };
        Some((decoded, pos + 1))
    }
    fn run(mut self) -> Vec<Unit> {
        let mut pos = 0;
        while pos < self.input.len() {
            let unit = self.input[pos];
            match unit.character {
                '<' if self.starts_with_ignore_case(pos, "<!--") => { pos = self.find_ignore_case(pos + 4, "-->").map_or(self.input.len(), |c| c + 3); continue; }
                '<' if self.char_at(pos + 1).is_some_and(|n| n.is_ascii_alphabetic() || matches!(n, '/' | '!' | '?')) => {
                    if let Some(end) = self.tag_end(pos) { pos = self.tag(pos, end); continue; }
                }
                '&' => if let Some((character, end)) = self.entity(pos) {
                    self.output.push(Unit { character, start: self.input[pos].start, end: self.input[end - 1].end }); pos = end; continue;
                },
                _ => {}
            }
            self.output.push(unit); pos += 1;
        }
        self.output
    }
    fn tag(&self, start: usize, end: usize) -> usize {
        let (ns, ie) = (start + 1, end - 1);
        let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | ':' | '_');
        let Some(close_tag) = [("script", "</script"), ("style", "</style")].into_iter().find_map(|(o, c)| {
            (self.starts_with_ignore_case(ns, o) && (ns + o.len() >= ie || !is_name(self.input[ns + o.len()].character))).then_some(c)
        }) else { return end };
        if self.input[ns..ie].iter().rev().find(|u| !u.character.is_whitespace()).is_some_and(|u| u.character == '/') { return end; }
        self.find_ignore_case(end, close_tag).map_or(self.input.len(), |c| self.tag_end(c).unwrap_or(self.input.len()))
    }
}
/// The text eyecite's `html` step keeps, each character mapped to its source.
#[cfg(feature = "html")]
fn html(input: &[Unit]) -> Vec<Unit> {
    let mapped = Html { input, output: Vec::with_capacity(input.len()) }.run();
    let doc = scraper::Html::parse_document(&input.iter().map(|u| u.character).collect::<String>());
    let text = doc.tree.root().descendants().filter_map(|node| {
        let value = node.value().as_text()?;
        if value.text.chars().all(|ch| matches!(ch, ' ' | '\t' | '\r' | '\n')) { return None; }
        if node.parent().and_then(|p| p.value().as_element()).is_some_and(|p| matches!(p.name(), "style" | "link" | "head" | "page-number" | "script") || p.attr("class") == Some("star-pagination")) { return None; }
        Some(value.text.as_ref())
    }).collect::<Vec<&str>>().join(" ");
    Cleaned::from_units(mapped, input.last().map_or(0, |u| u.end)).align(&text).units()
}
#[cfg(not(feature = "html"))]
fn html(input: &[Unit]) -> Vec<Unit> { Html { input, output: Vec::with_capacity(input.len()) }.run() }
