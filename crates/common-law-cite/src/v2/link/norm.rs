//! Cut B normalization arena, zero-regex antecedent name helpers, canonical pinpoints,
//! quote/unit scope tracking, and fast note/caption/authority-list indexing directly over `&DocScan`.

use crate::model::{Authority, Form, Format, NoteRange, PinpointKind, SignalKind};
use crate::text::{
    ascii_lower_buf, char_prefix, contains_any_ascii_ci, contains_ascii_ci, ends_ascii_ci,
    find_ascii_ci, in_word_list, is_instrument_trigger, is_recent_year_bytes, is_year_bytes,
    matches_ascii_ci, starts_ascii_ci, strip_prefix_ascii_ci, strip_suffix_ascii_ci,
    window_end, window_start, without_article,
};
use crate::v2::ir::{ByteSpan, ParsedCite, ParsedPin};
use crate::v2::lex::{tok_flags, DocScan, TokKind};
use crate::v2::link::cluster::CiteMeta;
use crate::{UnitKind, UnitRange};
use unicode_normalization::UnicodeNormalization;

pub(crate) const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
pub(crate) const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
const BODY_ACRS: &[&str] = &["EC", "EEC", "EU", "Euratom", "PC", "KC", "ICJ", "ECHR", "ECtHR", "CJEU", "ICC", "WTO"];

/// Compact offset/hash handle into [`FoldArena`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)] pub struct FoldKey { pub off: u32, pub len: u16, pub hash: u64 }
/// Reusable per-thread string folding arena (ASCII single-pass fast path; NFD only on non-ASCII).
#[derive(Default)] pub struct FoldArena { pub buf: Vec<u8> }
impl FoldArena {
    #[inline] pub fn clear(&mut self) { self.buf.clear(); }
    #[inline] pub fn as_str(&self, key: FoldKey) -> &str { unsafe { std::str::from_utf8_unchecked(&self.buf[key.off as usize..key.off as usize + key.len as usize]) } }
    pub fn fold_words(&mut self, raw: &str) -> FoldKey { self.fold_core::<true>(raw) }
    pub fn fold_compact(&mut self, raw: &str) -> FoldKey { self.fold_core::<false>(raw) }
    #[inline] fn fold_core<const SPACED: bool>(&mut self, raw: &str) -> FoldKey {
        self.buf.reserve(raw.len() + usize::from(SPACED));
        let (start_len, mut h) = (self.buf.len(), FNV_OFFSET);
        visit_folded_bytes::<SPACED>(raw, |b| { self.buf.push(b); h = (h ^ b as u64).wrapping_mul(FNV_PRIME); });
        let mut raw_len = (self.buf.len() - start_len).min(u16::MAX as usize);
        while raw_len > 0 && start_len + raw_len < self.buf.len() && (self.buf[start_len + raw_len] & 0xC0) == 0x80 { raw_len -= 1; }
        FoldKey { off: start_len as u32, len: raw_len as u16, hash: h }
    }
}

/// Compact fixed-capacity stack byte buffer (zero heap allocation).
pub(crate) struct StackBuf<const N: usize> { pub buf: [u8; N], pub len: usize }

impl<const N: usize> StackBuf<N> {
    #[inline] pub const fn new() -> Self { Self { buf: [0u8; N], len: 0 } }
    #[inline] pub fn push_bytes(&mut self, s: &[u8]) -> bool {
        if self.len + s.len() > N { return false; }
        self.buf[self.len..self.len + s.len()].copy_from_slice(s); self.len += s.len(); true
    }
    #[inline] pub fn push_sep(&mut self, sep: &[u8], s: &[u8]) -> bool {
        if self.len + sep.len() + s.len() > N { return false; }
        self.push_bytes(sep) && self.push_bytes(s)
    }
    #[inline] pub fn push_tok_sfx(&mut self, tok: &str, sfx: &[u8]) -> bool {
        let sep: &[u8] = if self.len > 0 { b" " } else { b"" };
        if self.len + sep.len() + tok.len() + sfx.len() > N { return false; }
        self.push_bytes(sep) && self.push_bytes(tok.as_bytes()) && self.push_bytes(sfx)
    }
    #[inline] pub fn push_tok(&mut self, tok: &str) -> bool { self.push_tok_sfx(tok, b"") }
    #[inline] pub fn push_pair(&mut self, a: &str, s1: &str, b: &str, s2: &str) -> bool {
        self.len = 0; self.push_bytes(a.as_bytes()) && self.push_bytes(s1.as_bytes()) && self.push_bytes(b.as_bytes()) && self.push_bytes(s2.as_bytes())
    }
    #[inline] pub fn replace_span(&mut self, src: &str, start: usize, end: usize, repl: &[u8]) -> bool {
        self.len = 0; let sb = src.as_bytes();
        self.push_bytes(&sb[..start]) && self.push_bytes(repl) && self.push_bytes(&sb[end..])
    }
    #[inline] pub fn as_str(&self) -> Option<&str> { std::str::from_utf8(&self.buf[..self.len]).ok() }
}

/// Strip ASCII dots (and optionally ASCII spaces) into a fixed stack buffer without heap allocation.
#[inline] pub(crate) fn strip_dots_buf<'a, const N: usize>(s: &'a str, buf: &'a mut [u8; N], strip_spaces: bool) -> &'a str {
    let mut n = 0usize;
    for &b in s.as_bytes() { if b != b'.' && (!strip_spaces || b != b' ') && n < N { buf[n] = b; n += 1; } }
    std::str::from_utf8(&buf[..n]).unwrap_or(s)
}

#[inline(always)] fn fnv_byte(h: u64, b: u8) -> u64 { (h ^ b as u64).wrapping_mul(FNV_PRIME) }
#[inline] pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 { bytes.iter().fold(FNV_OFFSET, |h, &b| fnv_byte(h, b)) }
#[inline] pub fn fold_word_hash(s: &str) -> u64 { let mut h = FNV_OFFSET; visit_folded_bytes::<false>(s, |b| h = fnv_byte(h, b)); h }
#[inline(always)] fn digit_run(b: &[u8]) -> usize { b.iter().take_while(|c| c.is_ascii_digit()).count() }
#[inline(always)] fn all_digits_le(s: &str, max: usize) -> bool { (1..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()) }
#[inline(always)] fn mark_caption(m: &mut CiteMeta) { m.in_caption = true; m.dropped = true; }

#[inline(always)] fn start_folded_word<const SPACED: bool>(in_word: &mut bool, wrote: &mut bool, emit: &mut impl FnMut(u8)) {
    if SPACED && !*in_word && *wrote { emit(b' '); }
    *in_word = true; *wrote = true;
}
#[inline(always)] fn visit_folded_bytes<const SPACED: bool>(raw: &str, mut emit: impl FnMut(u8)) {
    let (mut in_word, mut wrote) = (false, false);
    if raw.is_ascii() {
        for &b in raw.as_bytes() {
            if b.is_ascii_alphanumeric() { start_folded_word::<SPACED>(&mut in_word, &mut wrote, &mut emit); emit(b.to_ascii_lowercase()); }
            else if !SPACED || b != b'\'' { in_word = false; }
        }
        return;
    }
    for ch in raw.nfd() {
        if ch.is_ascii_alphanumeric() { start_folded_word::<SPACED>(&mut in_word, &mut wrote, &mut emit); emit((ch as u8).to_ascii_lowercase()); }
        else if ch.is_alphanumeric() {
            start_folded_word::<SPACED>(&mut in_word, &mut wrote, &mut emit);
            for lc in ch.to_lowercase() { let mut enc = [0u8; 4]; for &b in lc.encode_utf8(&mut enc).as_bytes() { emit(b); } }
        } else if SPACED && !matches!(ch as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF) && !matches!(ch, '\'' | '\u{2019}' | '\u{2018}') { in_word = false; }
    }
}
#[inline] fn line_slice_before(text: &str, pos: usize, max_bytes: usize, trim_end: bool) -> &str {
    let lo = window_start(text, pos, max_bytes);
    let win = if trim_end { text[lo..pos].trim_end() } else { &text[lo..pos] };
    match memchr::memrchr(b'\n', win.as_bytes()) { Some(rel) => win[rel + 1..].trim(), None if lo == 0 => win.trim(), None => "" }
}

#[inline] pub(crate) fn line_before(text: &str, pos: usize, max_bytes: usize) -> &str { line_slice_before(text, pos, max_bytes, false) }
#[inline] fn prev_nonempty_line(text: &str, pos: usize, max_bytes: usize) -> &str { line_slice_before(text, pos, max_bytes, true) }
#[inline] pub(crate) fn clause_tail_before(text: &str, pos: usize, max_bytes: usize) -> &str {
    let win = text.get(window_start(text, pos, max_bytes)..pos).unwrap_or("");
    let tail = win.rsplit([';', '\n', '\u{2013}', '\u{2014}']).next().unwrap_or(win);
    tail.rsplit(". ").next().unwrap_or(tail)
}
#[inline] pub(crate) fn has_unmatched_close_paren(gap: &str) -> bool {
    let mut depth = 0i32;
    for b in gap.bytes() { if b == b'(' { depth += 1; } else if b == b')' { if depth == 0 { return true; } depth -= 1; } }
    false
}
/// First-byte-dispatched sentence-break abbreviation check (`""` -> `false`).
#[inline] pub(crate) fn is_sentence_abbrev(w: &str) -> bool {
    let b = w.as_bytes();
    if b.len() == 1 { return true; }
    if b.is_empty() || b.len() > 5 { return false; }
    match b[0] | 0x20 {
        b'a' => matches_ascii_ci(w, &["art", "arts", "apr", "avr", "aug", "al"]), b'c' => matches_ascii_ci(w, &["cf", "ch", "cl", "co", "corp"]),
        b'd' => matches_ascii_ci(w, &["dec", "d\u{00e9}c", "d\u{00c9}c", "dr"]), b'e' => matches_ascii_ci(w, &["ed", "eds", "eg"]),
        b'f' => matches_ascii_ci(w, &["feb", "fev", "fevr", "f\u{00e9}v", "f\u{00e9}vr", "f\u{00c9}v", "f\u{00c9}vr"]),
        b'h' => w.eq_ignore_ascii_case("hon"), b'i' => matches_ascii_ci(w, &["ie", "inc"]), b'j' => matches_ascii_ci(w, &["jan", "janv", "jun", "jul", "juil"]),
        b'l' => w.eq_ignore_ascii_case("ltd"), b'm' => matches_ascii_ci(w, &["mar", "mr", "ms"]), b'n' => matches_ascii_ci(w, &["no", "nos", "nov"]),
        b'o' => w.eq_ignore_ascii_case("oct"), b'p' => matches_ascii_ci(w, &["pp", "para", "paras", "pt", "pts"]), b'r' => matches_ascii_ci(w, &["rev", "rep", "reg", "regs"]),
        b's' => matches_ascii_ci(w, &["sec", "secs", "ss", "sep", "sept", "st", "sup"]), b'v' => matches_ascii_ci(w, &["vs", "vol"]), _ => false,
    }
}
pub(crate) fn has_sentence_break(gap: &str) -> bool {
    let b = gap.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if matches!(c, b'?' | b'!') || (c == b':' && b.get(i + 1).is_some_and(|&nx| matches!(nx, b' ' | b'\n' | b'\r'))) { return true; }
        if c == b'.' && i + 1 < b.len() && (matches!(b[i + 1], b' ' | b'\n' | b'\r' | b'"') || gap[i + 1..].starts_with('\u{201d}'))
            && !is_sentence_abbrev(gap[..i].rsplit(|ch: char| !ch.is_alphabetic()).next().unwrap_or("")) { return true; }
    }
    false
}
#[inline] pub(crate) fn for_each_explicit_short_part(raw_es: &str, mut f: impl FnMut(&str)) {
    let t = raw_es.trim();
    if let Some((l, r)) = t.split_once('/').map(|(a, b)| (a.trim(), b.trim())) {
        if l.len() >= 2 && r.len() >= 2 && !l.bytes().any(|b| b.is_ascii_digit()) && !r.bytes().any(|b| b.is_ascii_digit()) { f(l); f(r); return; }
    }
    f(t);
}
#[inline] pub(crate) fn has_amendment_pre_cue(pre: &str) -> bool { contains_any_ascii_ci(pre, &[b"amended by", b"amending", b"modifi", b"as amended", b"repealed by", b"replaced by"]) }
#[inline] pub(crate) fn is_non_leg_wrapper_title(stripped: &str) -> bool {
    contains_ascii_ci(stripped, b"certification of ") || starts_ascii_ci(stripped, &[
        "amendment to ", "interpreting ", "commentary on ", "command paper ", "law of the ", "explanatory notes",
        "explanations relating to ", "heads of bill", "impact of the ", "memorandum on ", "report on ", "handbook on ", "guide to ",
    ])
}
#[inline] pub(crate) fn is_year_first_generic_code(raw: &str, stripped: &str) -> bool {
    let no_art = without_article(raw.trim()).trim();
    no_art.len() >= 6 && is_year_bytes(&no_art.as_bytes()[..4]) && no_art.as_bytes()[4].is_ascii_whitespace() && is_generic_code_title(stripped)
}
#[inline] pub(crate) fn has_contrasting_leg_modifier(w: &str) -> bool { matches_ascii_ci(w, &["revised", "former", "old", "new", "proposed", "draft", "repealed"]) }

pub(crate) fn in_single_quoted_title(text: &str, start: usize, end: usize) -> bool {
    let (pre, post) = (text.get(window_start(text, start, 160)..start).unwrap_or("").rsplit(['\n', ';']).next().unwrap_or(""), text.get(end..window_end(text, end, 160)).unwrap_or("").split(['\n', ';']).next().unwrap_or(""));
    let intra = |s: &str, i: usize, ql: usize| i > 0 && s.as_bytes()[i - 1].is_ascii_alphanumeric() && s.as_bytes().get(i + ql).is_some_and(u8::is_ascii_alphanumeric);
    let (mut open, mut close) = (0i32, 0i32);
    for (i, ch) in pre.char_indices() {
        match ch { '\u{2018}' => open += 1, '\u{2019}' if !intra(pre, i, ch.len_utf8()) => close += 1, '\'' if !intra(pre, i, 1) => if open <= close { open += 1; } else { close += 1; }, _ => {} }
    }
    open > close && post.char_indices().any(|(i, ch)| matches!(ch, '\u{2019}' | '\'') && !intra(post, i, ch.len_utf8()))
}
#[inline] pub(crate) fn fold_leg_singular_stem(w: &str) -> &str {
    if let Some(m) = crate::text::word_map_get("leg_singulars", w) { return m; }
    if w.len() >= 6 && w.ends_with("ies") { return w; }
    if w.len() >= 6 && ["sses", "shes", "ches", "xes", "zes"].iter().any(|s| w.ends_with(s)) { return &w[..w.len() - 2]; }
    if w.len() >= 5 && w.ends_with('s') && !w.ends_with("ss") && !w.ends_with("us") && !w.ends_with("is") { return &w[..w.len() - 1]; }
    w
}
pub(crate) fn fold_leg_singular_words(fold_arena: &mut FoldArena, raw: &str) -> FoldKey {
    let (mut buf, mut lbuf) = (StackBuf::<192>::new(), [0u8; 48]);
    for w in raw.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        let ok = if let Some(cn) = canonical_leg_noun(w) { buf.push_tok(cn) }
        else if let Some(lo) = ascii_lower_buf(w, &mut lbuf) {
            let st = fold_leg_singular_stem(lo);
            if st == lo && lo.len() >= 5 && lo.ends_with("ies") { buf.push_tok_sfx(&lo[..lo.len() - 3], b"y") } else { buf.push_tok(st) }
        } else { buf.push_tok(w) };
        if !ok { return fold_arena.fold_words(raw); }
    }
    fold_arena.fold_words(buf.as_str().unwrap_or(raw))
}
pub(crate) fn for_each_paren_leg_acronym(raw_title: &str, full_span_s: &str, stripped: &str, mut f: impl FnMut(&str)) {
    let mut abuf = [0u8; 16]; let an = acronym_into(stripped, &mut abuf); let title_acr = std::str::from_utf8(&abuf[..an]).unwrap_or("");
    for (i, src) in [raw_title, full_span_s].into_iter().enumerate() {
        if !src.contains('(') || (i == 1 && src == raw_title) { continue; }
        let mut rest = src;
        while let Some((_, ao)) = rest.split_once('(') {
            let Some((inner_raw, tail)) = ao.split_once(')') else { break };
            rest = tail; let tt = tail.trim_start();
            if tt.as_bytes().first().is_some_and(u8::is_ascii_digit) || tt.split(|c: char| !c.is_ascii_alphabetic()).any(|w| !w.is_empty() && (is_instrument_trigger(w) || matches_ascii_ci(w, &["no", "nos"]))) { continue; }
            let mut inner = inner_raw.trim().trim_matches(|ch: char| matches!(ch, '"' | '\'' | '\u{2018}' | '\u{2019}' | '\u{201c}' | '\u{201d}'));
            if let Some((bc, ac)) = inner.rsplit_once(',') { if is_year_bytes(ac.trim().as_bytes()) { inner = bc.trim(); } }
            if !BODY_ACRS.contains(&inner) && !is_amendment_text(inner) && (2..=8).contains(&inner.len()) && inner.bytes().all(|b| b.is_ascii_alphanumeric()) && (inner.bytes().filter(u8::is_ascii_uppercase).count() >= 2 || inner.eq_ignore_ascii_case("CrPC")) && (!in_word_list("jur_paren_codes", inner) || (!title_acr.is_empty() && title_acr == inner)) && !in_word_list("non_statute_acronym", inner) { f(inner); }
        }
    }
}
/// Zero-regex antecedent reference name normalizer.
pub fn normalize_ref_name(raw: &str) -> &str {
    let mut s = raw.trim().trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':' | '"' | '\'' | '\u{201c}' | '\u{201d}' | '\u{2018}' | '\u{2019}' | '\u{00ab}' | '\u{00bb}' | '(' | ')' | '[' | ']'));
    if let Some(rest) = ["see also ", "see generally ", "but see ", "see ", "cf. ", "cf ", "compare ", "contra ", "accord ", "citing ", "quoting ", "in "].iter().find_map(|&p| strip_prefix_ascii_ci(s, p)) { s = rest.trim_start(); }
    s = without_article(s).trim();
    if let Some(o) = s.strip_suffix(')').and_then(|b| b.rfind('(').filter(|&o| !b[o + 1..].contains('(') && (b[o + 1..].trim().len() <= 8 || b[o + 1..].trim().bytes().all(|c| c.is_ascii_digit())))) { s = s[..o].trim_end(); }
    if let Some(h) = ["'s", "\u{2019}s", "\u{2018}s"].iter().find_map(|&p| s.strip_suffix(p)) { s = h.trim_end(); }
    if let Some(ht) = ["case", "decision", "judgment", "judgement", "opinion", "ruling"].iter().find_map(|&p| strip_suffix_ascii_ci(s, p).filter(|h| h.chars().next_back().is_some_and(char::is_whitespace)).map(str::trim_end).filter(|h| !h.is_empty())) { s = ht; }
    if let Some(ht) = [" et al.", " et al", " & ors", " and others", " and anor"].iter().find_map(|&p| strip_suffix_ascii_ci(s, p).filter(|h| !h.is_empty())) { s = ht.trim_end_matches(|c: char| c.is_whitespace() || c == ','); }
    s.trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ';'))
}
#[inline] fn strip_trailing_tag(s: &str, open_ch: char, close_ch: char) -> Option<&str> {
    let body = s.strip_suffix(close_ch)?; let open = body.rfind(open_ch)?;
    (!body[open + 1..].trim().contains(open_ch) && body[open + 1..].trim().len() <= 24).then(|| body[..open].trim_end_matches(|c: char| c.is_whitespace() || c == ','))
}
pub fn strip_leg_title(raw: &str) -> &str {
    fn trim_sep(x: &str) -> &str { x.trim_end_matches(|c: char| c.is_whitespace() || c == ',') }
    fn strip_of(x: &str) -> &str { strip_suffix_ascii_ci(x, " of").map(str::trim_end).filter(|v| !v.is_empty()).unwrap_or(x) }
    let yr_tail = |x: &str, min_l: usize| x.len() >= min_l && is_year_bytes(&x.as_bytes()[x.len() - 4..]);
    let mut s = without_article(raw.trim()).trim();
    loop {
        let prev = s;
        if let Some(h) = strip_trailing_tag(s, '(', ')').or_else(|| strip_trailing_tag(s, '[', ']')) { s = h; continue; }
        if let Some((head, tail)) = s.rsplit_once(char::is_whitespace) {
            let (tc, mut dl) = (tail.trim_end_matches(['.', ',']), [0u8; 12]);
            let tf = strip_dots_buf(tc, &mut dl, false);
            if (2..=6).contains(&tf.len()) && !tf.eq_ignore_ascii_case("Act") && (in_word_list("jur_paren_codes", tc) || in_word_list("jur_paren_codes", tf) || crate::v2::identity::jur_from_paren(tc).is_some() || crate::v2::identity::jur_from_paren(tf).is_some()) {
                let (ht, pw) = (trim_sep(head), trim_sep(head).rsplit(|c: char| c.is_whitespace() || c == ',').next().unwrap_or(""));
                if yr_tail(pw, 4) || is_instrument_trigger(pw) { s = ht; continue; }
            }
        }
        let sb = s.as_bytes();
        if sb.len() >= 8 && is_year_bytes(&sb[..4]) && sb[4].is_ascii_whitespace() && sb[5].is_ascii_alphabetic() { s = s[5..].trim_start(); continue; }
        if yr_tail(s, 11) {
            if let Some(bd) = ["-", "\u{2013}", "\u{2014}"].iter().find_map(|&d| s[..sb.len() - 4].trim_end().strip_suffix(d)).map(str::trim_end) {
                if yr_tail(bd, 6) && bd[..bd.len() - 4].chars().next_back().is_some_and(|c| c.is_whitespace() || c == ',') { s = strip_of(trim_sep(&bd[..bd.len() - 4])); continue; }
            }
        }
        if yr_tail(s, 7) && sb[sb.len() - 5].is_ascii_alphabetic() && is_instrument_trigger(s[..sb.len() - 4].rsplit(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("")) { s = trim_sep(&s[..sb.len() - 4]); continue; }
        if yr_tail(s, 6) && s[..sb.len() - 4].chars().next_back().is_some_and(|c| c.is_whitespace() || c == ',') {
            s = strip_of(trim_sep(&s[..sb.len() - 4]));
            if let Some((h1, _)) = s.rsplit_once(|c: char| c.is_whitespace() || c == '.').filter(|(_, nt)| all_digits_le(nt.trim_end_matches(','), 5)) {
                let mut h = h1.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.'));
                if let Some(bt) = [" number", " no", " no."].iter().find_map(|&tag| strip_suffix_ascii_ci(h, tag)) { h = trim_sep(bt); }
                if h.contains(' ') && is_instrument_trigger(h.rsplit(|c: char| c.is_whitespace() || c == ',').next().unwrap_or("").trim_end_matches('.')) { s = h.trim_end_matches('.'); }
            }
            continue;
        }
        if s.len() == prev.len() { break; }
    }
    s
}

pub const LEG_NOUN_BUCKETS: usize = 19;
#[inline] pub fn leg_noun_info(w: &str) -> Option<(u8, &'static str, Authority)> {
    let b = w.as_bytes();
    if !(3..=13).contains(&b.len()) { return None; }
    match (b[0] | 0x20, b.len()) {
        (b'a', 3 | 4) if matches_ascii_ci(w, &["act", "acts"]) => Some((1, "act", Authority::Statute)), (b'b', 4 | 5) if matches_ascii_ci(w, &["bill", "bills"]) => Some((15, "bill", Authority::Bill)),
        (b'c', 4 | 5) if matches_ascii_ci(w, &["code", "codes"]) => Some((2, "code", Authority::Statute)), (b'c', 6) if w.eq_ignore_ascii_case("charte") => Some((17, "charte", Authority::Constitution)),
        (b'c', 7 | 8) if matches_ascii_ci(w, &["charter", "charters"]) => Some((3, "charter", Authority::Constitution)), (b'c', 8 | 9) if matches_ascii_ci(w, &["covenant", "covenants"]) => Some((11, "covenant", Authority::Treaty)),
        (b'c', 10 | 11) if matches_ascii_ci(w, &["convention", "conventions"]) => Some((10, "convention", Authority::Treaty)), (b'c', 12) if w.eq_ignore_ascii_case("constitution") => Some((4, "constitution", Authority::Constitution)),
        (b'd', 9 | 10) if matches_ascii_ci(w, &["directive", "directives"]) => Some((13, "directive", Authority::Regulation)), (b'l', 3 | 4) if matches_ascii_ci(w, &["law", "laws"]) => Some((14, "law", Authority::Statute)),
        (b'l', 3 | 4) if matches_ascii_ci(w, &["loi", "lois"]) => Some((16, "loi", Authority::Statute)), (b'o', 9 | 10) if matches_ascii_ci(w, &["ordinance", "ordinances"]) => Some((7, "ordinance", Authority::Statute)),
        (b'p', 8 | 9) if matches_ascii_ci(w, &["protocol", "protocols"]) => Some((12, "protocol", Authority::Treaty)), (b'r', 4 | 5) if matches_ascii_ci(w, &["rule", "rules"]) => Some((6, "rule", Authority::CourtRule)),
        (b'r', 9..=11) if matches_ascii_ci(w, &["regulation", "regulations"]) => Some((5, "regulation", Authority::Regulation)), (b'r', 9..=11) if matches_ascii_ci(w, &["reglement", "r\u{00e8}glement", "r\u{00e8}glements"]) => Some((18, "reglement", Authority::Regulation)),
        (b's', 7 | 8) if matches_ascii_ci(w, &["statute", "statutes"]) => Some((8, "statute", Authority::Statute)), (b't', 6 | 8) if matches_ascii_ci(w, &["treaty", "treaties"]) => Some((9, "treaty", Authority::Treaty)),
        _ => None,
    }
}
#[inline] pub fn canonical_leg_noun(w: &str) -> Option<&'static str> { leg_noun_info(w).map(|(_, name, _)| name) }
#[inline] pub fn leg_noun_id(w: &str) -> Option<u8> { leg_noun_info(w).map(|(id, _, _)| id) }
/// True for foundational/constitutional/treaty noun bucket IDs (`charter`, `constitution`, `treaty`, `convention`, `covenant`, `protocol`).
#[inline] pub(crate) fn is_foundational_leg_noun_id(nid: u8) -> bool { matches!(nid, 3 | 4 | 9 | 10 | 11 | 12) }
pub(crate) fn head_leg_noun_id(title: &str) -> Option<(u8, &'static str)> {
    let (mut head_noun, mut tail_noun, mut saw_amend, mut split_hit) = (None, None, false, false);
    for w in title.split(|ch: char| !ch.is_alphabetic()).filter(|w| !w.is_empty()) {
        if !split_hit {
            if (2..=13).contains(&w.len()) && matches!(w.as_bytes()[0] | 0x20, b't' | b'u' | b'o' | b'a' | b's' | b'i') && matches_ascii_ci(w, &["to", "under", "on", "amending", "supplementing", "implementing"]) {
                if head_noun.is_some() { return head_noun; }
                if saw_amend { return None; }
                split_hit = true; continue;
            }
            if saw_amend && head_noun.is_none() && w.eq_ignore_ascii_case("of") { return None; }
            if let Some((id, name, _)) = leg_noun_info(w) { head_noun = Some((id, name)); }
            else if matches_ascii_ci(w, &["order", "orders", "scheme", "notice", "proclamation"]) { head_noun = None; }
            else if w.len() >= 8 && (w.as_bytes()[0] | 0x20) == b'a' && contains_any_ascii_ci(w, &[b"amendment", b"amending"]) { saw_amend = true; }
        } else if let Some((id, name, _)) = leg_noun_info(w) { tail_noun = Some((id, name)); }
        else if matches_ascii_ci(w, &["order", "orders", "scheme", "notice", "proclamation"]) { tail_noun = None; }
    }
    tail_noun.or(head_noun)
}
pub fn acronym_into(title: &str, buf: &mut [u8; 16]) -> usize {
    let mut n = 0usize;
    for word in title.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && !w.bytes().all(|b| b.is_ascii_digit()) && !matches_ascii_ci(w, &["of", "the", "and", "for", "in", "on", "to", "a", "an", "de", "la", "le", "du", "des", "et"])) {
        if let Some(&b0) = word.as_bytes().first().filter(|b| b.is_ascii_alphabetic()) { if n < buf.len() { buf[n] = b0.to_ascii_uppercase(); n += 1; } }
    }
    n
}
#[inline] pub(crate) fn is_body_or_non_statute_acr(acr: &str) -> bool { BODY_ACRS.contains(&acr) || in_word_list("non_statute_acronym", acr) || in_word_list("jur_paren_codes", acr) }
pub(crate) fn for_each_leg_acronyms(stripped: &str, org_stripped: &str, include_rotated: bool, include_w1_of_w2: bool, mut f: impl FnMut(&str)) {
    let mut emit = |ab: &[u8]| { if (2..=6).contains(&ab.len()) { if let Ok(acr) = std::str::from_utf8(ab) { if !is_body_or_non_statute_acr(acr) { f(acr); } } } };
    for cand_t in [Some(stripped), (org_stripped != stripped).then_some(org_stripped)].into_iter().flatten() {
        let mut abuf = [0u8; 16]; let alen = acronym_into(cand_t, &mut abuf); emit(&abuf[..alen]);
        if include_rotated && (3..=6).contains(&alen) && cand_t.split_once(char::is_whitespace).is_some_and(|(fw, rest)| canonical_leg_noun(fw).is_some() && starts_ascii_ci(rest.trim_start(), &["of "]) && !contains_ascii_ci(rest, b"criminal")) {
            let mut rot = [0u8; 16]; rot[..alen - 1].copy_from_slice(&abuf[1..alen]); rot[alen - 1] = abuf[0]; emit(&rot[..alen]);
        }
        if include_w1_of_w2 {
            let mut wit = cand_t.split_whitespace();
            if let (Some(w1), Some(w2), Some(w3), None) = (wit.next(), wit.next(), wit.next(), wit.next()) {
                if w2.eq_ignore_ascii_case("of") && w1.len() >= 2 && w3.len() >= 2 && w1.as_bytes()[0].is_ascii_uppercase() && w3.as_bytes()[0].is_ascii_uppercase() { emit(&[w1.as_bytes()[0].to_ascii_uppercase(), b'O', w3.as_bytes()[0].to_ascii_uppercase()]); }
            }
        }
    }
}
pub(crate) const CORE_GENERIC_CODES: &[&str] = &["criminal code", "civil code", "penal code", "evidence act", "constitution"];
#[inline] pub(crate) fn is_generic_code_title(s: &str) -> bool {
    let t = s.trim();
    matches_ascii_ci(t, CORE_GENERIC_CODES) || matches_ascii_ci(t, &["code criminel", "code civil", "evidence code", "judicial code", "electoral code", "labour code", "labor code", "tax code", "bankruptcy code", "commercial code", "family code", "company law", "companies act", "income tax act"])
}
#[inline] pub(crate) fn is_generic_yearless_leg(s: &str) -> bool {
    is_generic_code_title(s) || matches_ascii_ci(s.trim(), &["criminal procedure code", "code of criminal procedure", "rules of court", "court rules", "statute of limitations", "internal revenue code"])
}
#[inline] pub(crate) fn is_amendment_text(s: &str) -> bool { contains_any_ascii_ci(s, &[b"amendment", b"amending", b"modifiant"]) }
#[inline] pub(crate) fn is_ordinal_word(w: &str) -> bool { matches_ascii_ci(w, &["first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth", "eleventh", "twelfth"]) }
#[inline] pub(crate) fn fmt_u16_4(y: u16) -> [u8; 4] { [b'0' + (y / 1000) as u8, b'0' + ((y / 100) % 10) as u8, b'0' + ((y / 10) % 10) as u8, b'0' + (y % 10) as u8] }
pub(crate) fn clean_party_ref(raw: &str) -> &str {
    const CORP_SUFS: &[&str] = &[", et al.", ", et al", " et al.", " et al", ", Inc.", ", Inc", " Inc.", " Inc", ", Ltd.", ", Ltd", " Ltd.", " Ltd", " Pty Ltd", " Pty. Ltd.", " Pty Limited", " Sdn Bhd", " Sdn. Bhd.", " Limited", " Corp.", " Corp", " Corporation", " LLC", " L.L.C.", " LLP", " L.L.P.", " PLC", " plc", " Co.", " Co", " Company", " Berhad", " Bhd.", " Bhd", " Pte Ltd", " Pte. Ltd.", " (Pty) Ltd", " (Pvt) Ltd", " Pvt Ltd", " Pvt. Ltd.", " S.A.", " B.V.", " N.V.", " GmbH", " AG", " (Canada)", " (Ontario)", " (Australia)", " (UK)", " (US)"];
    const OTHERS: &[&str] = &[" others", " ors", " ors.", " anor", " anor.", " another", "\nothers", "\nanother"];
    const COUNTS: &[&str] = &["two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "several", "other"];
    fn split_last(x: &str) -> Option<(&str, &str)> { x.rsplit_once(char::is_whitespace).map(|(a, b)| (a.trim_end_matches([',', ' ']), b)) }
    let mut s = raw.trim().trim_matches(|c: char| matches!(c, ',' | '.' | ';' | '"' | '\'' | '\u{201c}' | '\u{201d}' | '\u{2018}' | '\u{2019}'));
    for _ in 0..4 {
        let prev = s;
        if let Some(o) = s.strip_suffix(')').and_then(|b| b.rfind('(')).filter(|&o| o > 2) { s = s[..o].trim_end(); }
        for &tail in OTHERS {
            if let Some((h, mid)) = strip_suffix_ascii_ci(s, tail).and_then(|b| split_last(b.trim_end())) {
                if h.len() >= 3 && (mid.eq_ignore_ascii_case("and") || mid == "&") { s = h; break; }
                if mid.bytes().all(|b| b.is_ascii_digit()) || matches_ascii_ci(mid, COUNTS) {
                    if let Some((h2, _)) = split_last(h).filter(|(a, b)| a.len() >= 3 && (b.eq_ignore_ascii_case("and") || *b == "&")) { s = h2; break; }
                }
            }
        }
        for &suf in CORP_SUFS { if let Some(head) = strip_suffix_ascii_ci(s, suf).filter(|h| h.len() >= 3) { s = head.trim_end_matches([',', ' ']); } }
        if s.len() == prev.len() { break; }
    }
    s.trim()
}
pub(crate) fn expand_range_end_into(first_s: &str, last_s: &str, dst: &mut String) -> Option<u32> {
    if last_s.starts_with('(') {
        let base = first_s.find('(').map_or(first_s, |at| &first_s[..at]); dst.push_str(base); dst.push_str(last_s); NormalizedPin::leading_u32(base)
    } else if first_s.bytes().all(|b| b.is_ascii_digit()) && last_s.bytes().all(|b| b.is_ascii_digit()) && last_s.len() < first_s.len() {
        let exp_s = dst.len(); dst.push_str(&first_s[..first_s.len() - last_s.len()]); dst.push_str(last_s);
        if dst[exp_s..].parse::<u64>().ok() <= first_s.parse::<u64>().ok() { dst.truncate(exp_s); dst.push_str(last_s); }
        NormalizedPin::leading_u32(&dst[exp_s..])
    } else { dst.push_str(last_s); NormalizedPin::leading_u32(last_s) }
}

/// Normalized Pinpoints, Signals, QuoteMap, Unit/Note Lookup
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NormalizedPin {
    pub kind: PinpointKind, pub span: ByteSpan, pub first_num: Option<u32>, pub last_num: Option<u32>,
    pub has_sublocator: bool, pub is_range: bool, pub inherited: bool, pub locator_start: u32, pub locator_len: u16,
}
impl NormalizedPin {
    #[inline] pub fn leading_u32(s: &str) -> Option<u32> {
        let t = s.trim_start_matches(['*', '[', ' ']); let d = digit_run(t.as_bytes());
        (1..=9).contains(&d).then(|| t[..d].parse().ok()).flatten()
    }
    pub fn from_parsed(text: &str, p: &ParsedPin, pin_buf: &mut String, inherited: bool) -> Self {
        let (first_s, last_raw) = (p.first.slice(text).trim(), p.last.map(|l| l.slice(text).trim()));
        let locator_start = pin_buf.len() as u32; pin_buf.push_str(first_s);
        let last_num = last_raw.and_then(|ls| { pin_buf.push('-'); expand_range_end_into(first_s, ls, pin_buf) });
        Self { kind: p.kind, span: p.span, first_num: Self::leading_u32(first_s), last_num, has_sublocator: first_s.contains(['(', '.']) || last_raw.is_some_and(|l| l.contains(['(', '.'])), is_range: last_raw.is_some(), inherited, locator_start, locator_len: (pin_buf.len() - locator_start as usize).min(u16::MAX as usize) as u16 }
    }
}
#[inline] pub fn classify_signal(text: &str, signal: Option<ByteSpan>) -> SignalKind { signal.map_or(SignalKind::None, |sp| SignalKind::parse_surface(sp.slice(text))) }
#[derive(Default)] pub struct QuoteMap { pub ranges: Vec<ByteSpan> }
impl QuoteMap {
    pub fn build(&mut self, scan: &DocScan<'_>) {
        self.ranges.clear();
        let mut min_tok = 0usize;
        for &i_u32 in &scan.quote_open_tokens {
            let i = i_u32 as usize; if i < min_tok { continue; }
            if let Some(close) = scan.matching_close(i) {
                let (s, e) = (scan.tokens[i].start, scan.tokens[close].end() as u32); let len = e.saturating_sub(s);
                if len >= 60 || (len >= 24 && scan.text[s as usize..e as usize].bytes().any(|b| matches!(b, b'.' | b';' | b'?' | b'!'))) {
                    if self.ranges.last().is_none_or(|p| p.end <= s) { self.ranges.push(ByteSpan { start: s, end: e }); }
                    min_tok = close + 1;
                }
            }
        }
    }
    #[inline] pub fn contains(&self, byte_off: u32) -> bool { self.range_of(byte_off).is_some() }
    #[inline] pub fn range_of(&self, byte_off: u32) -> Option<ByteSpan> { find_range(&self.ranges, byte_off as usize, |r| (r.start as usize, r.end as usize)).map(|i| self.ranges[i]) }
}
#[inline] fn find_range<T>(rs: &[T], off: usize, bounds: impl Fn(&T) -> (usize, usize)) -> Option<usize> { let i = rs.partition_point(|r| bounds(r).1 <= off); rs.get(i).filter(|r| { let (s, e) = bounds(r); s <= off && off < e }).map(|_| i) }
#[inline] pub fn unit_kind_at(units: &[UnitRange], byte_off: usize) -> Option<UnitKind> { find_range(units, byte_off, |u| (u.start, u.end)).map(|i| units[i].kind) }
#[inline] pub fn note_index_at(notes: &[NoteRange], byte_off: usize) -> Option<usize> { find_range(notes, byte_off, |n| (n.start, n.end)) }
// Zero-Regex Footnote / Endnote Inference
#[derive(Clone, Copy, Eq, PartialEq)] #[repr(u8)]
enum NoteStyle { Dot = 0, Space = 1, Paren = 2, Caret = 3, Glued = 4, DotGlued = 5, Roman = 6, Bracket = 7, Alone = 8 }
#[inline(always)] fn style_bit(st: NoteStyle) -> u16 { 1u16 << (st as u8) }
#[inline] fn scan_line_end(text: &str, ls: &[u32], li: usize) -> usize { ls.get(li + 1).map_or(text.len(), |&nx| (nx as usize).saturating_sub(1)) }
#[inline] fn note_line_slice<'a>(text: &'a str, ls: &[u32], li: usize) -> (usize, usize, &'a str) {
    let s = ls[li] as usize; let mut e = scan_line_end(text, ls, li);
    if e > s && text.as_bytes()[e - 1] == b'\r' { e -= 1; }
    (s, e, &text[s..e])
}
fn parse_lower_roman(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 8 { return None; }
    let (mut total, mut prev) = (0u32, 0u32);
    for &b in s.as_bytes().iter().rev() {
        let v = match b { b'i' => 1, b'v' => 5, b'x' => 10, b'l' => 50, b'c' => 100, _ => return None };
        if v < prev { total = total.checked_sub(v)?; } else { total += v; prev = v; }
    }
    (1..=200).contains(&total).then_some(total)
}
fn looks_like_reporter_line(rest: &str) -> bool {
    const US_PFXS: &[&str] = &[
        "u.s.c.", "c.f.r.", "u.s.", "u. s.", "s.ct.", "s. ct.", "l.ed.", "l. ed.", "f.2d", "f. 2d", "f.3d", "f. 3d", "f.4th", "f.supp", "f. supp",
        "n.w.", "n. w.", "s.w.", "s. w.", "n.e.", "n. e.", "s.e.", "s. e.", "so.2d", "so. 2d", "so.3d", "so. 3d", "a.2d", "a.3d", "p.2d", "p.3d", "f. app", "fed. appx",
    ];
    const J_CUES: &[&[u8]] = &[b"law review ", b"law journal ", b"l. rev. ", b"l.j. "];
    const NON_J: &[&str] = &["h.r.", "s.r.", "r.a.", "g.r.", "fed. r.", "r.s.m.", "r.s.c.", "s.m.", "s.c."];
    if US_PFXS.iter().any(|&p| strip_prefix_ascii_ci(rest, p).is_some_and(|a| { let at = a.trim_start_matches([' ', '\t', '.']); at.as_bytes().first().is_some_and(|&b| b.is_ascii_digit() || b == b'_') || at.starts_with('\u{00a7}') })) { return true; }
    let head = char_prefix(rest, 64);
    if J_CUES.iter().any(|&c| find_ascii_ci(head, c).is_some_and(|pos| head[pos + c.len()..].trim_start().as_bytes().first().is_some_and(u8::is_ascii_digit))) { return true; }
    if starts_ascii_ci(rest, NON_J) || !rest.as_bytes().first().is_some_and(u8::is_ascii_uppercase) { return false; }
    let b = rest.as_bytes();
    let Some(d1) = b[..b.len().min(6)].iter().position(|&c| c == b'.').filter(|&d| d > 0 && b[..d].iter().all(u8::is_ascii_alphabetic)) else { return false };
    let after1 = rest[d1 + 1..].trim_start();
    if !after1.as_bytes().first().is_some_and(u8::is_ascii_uppercase) || !after1.as_bytes()[..after1.len().min(5)].contains(&b'.') { return false; }
    let sub = char_prefix(after1, 20);
    !contains_ascii_ci(sub, b"no.") && !sub.contains('(') && sub.split_whitespace().any(|tok| { let td = tok.trim_end_matches([',', '.', ';', ')']); all_digits_le(td, 4) && !(td.len() == 4 && is_year_bytes(td.as_bytes())) })
}
#[inline] fn parse_note_num(s: &str) -> Option<(u32, usize)> { let d = digit_run(s.as_bytes()); (1..=4).contains(&d).then(|| s[..d].parse::<u32>().ok().filter(|&n| n > 0 && n <= 3000).map(|n| (n, d))).flatten() }
#[inline] fn starts_note_body(s: &str, cues: &[&str], extra: bool) -> bool { s.as_bytes().first().is_some_and(|&c| c.is_ascii_uppercase() || c >= 0x80 || matches!(c, b'[' | b'(' | b'"' | b'\'') || (extra && matches!(c, b' ' | b'\t' | b'@')) || (c.is_ascii_lowercase() && starts_ascii_ci(s, cues))) }
fn parse_line_marker(line: &str) -> Option<(u32, NoteStyle, bool)> {
    const INLINE_CUES: &[&str] = &["ibid", "id.", "supra", "see ", "infra"];
    const GLUED_CUES: &[&str] = &["ibid", "supra", "infra", "see ", "cf ", "cf.", "art ", "art.", "s ", "s."];
    let t = line.trim_start_matches(|c: char| matches!(c, ' ' | '\t' | '\u{00a0}' | '\u{2000}'..='\u{200a}'));
    let b = t.as_bytes();
    if b.len() < 2 { return None; }
    match b[0] {
        b'[' => { let ao = t[1..].trim_start(); let (n, d) = parse_note_num(ao)?; (!ao[d..].trim_start().strip_prefix(']')?.trim().is_empty()).then_some((n, NoteStyle::Bracket, false)) }
        b'(' => { let (n, d) = parse_note_num(&t[1..])?; (b.get(1 + d) == Some(&b')') && b.get(2 + d).is_some_and(|&c| matches!(c, b' ' | b'\t'))).then_some((n, NoteStyle::Paren, false)) }
        b'^' => parse_note_num(&t[1..]).map(|(n, _)| (n, NoteStyle::Caret, false)),
        b'i' | b'v' | b'x' | b'l' | b'c' => {
            let r = b.iter().take_while(|&&c| matches!(c, b'i' | b'v' | b'x' | b'l' | b'c')).count();
            if !(1..=8).contains(&r) || b.get(r) != Some(&b'.') || t.len() <= r + 2 { return None; }
            starts_note_body(&t[r + 1..], &INLINE_CUES[..4], true).then_some((parse_lower_roman(&t[..r])?, NoteStyle::Roman, false))
        }
        _ => {
            let (n, d) = parse_note_num(t)?;
            if d == 4 && (1600..=2099).contains(&n) { return None; }
            let space_st = || { let r = t[d..].trim_start(); (!r.is_empty()).then(|| (n, NoteStyle::Space, looks_like_reporter_line(r))) };
            match b.get(d).copied() {
                Some(b'.') if b.get(d + 1).is_some_and(|&c| matches!(c, b' ' | b'\t')) => Some((n, NoteStyle::Dot, false)),
                Some(b'.') if starts_note_body(&t[d + 1..], INLINE_CUES, false) => Some((n, NoteStyle::DotGlued, false)),
                Some(b' ' | b'\t') => space_st(),
                Some(c) if c >= 0x80 && t[d..].chars().next().is_some_and(char::is_whitespace) => space_st(),
                Some(_) if starts_note_body(&t[d..], GLUED_CUES, false) => Some((n, NoteStyle::Glued, false)),
                _ => None,
            }
        }
    }
}
fn callout_anchor(toks: &[crate::v2::lex::Token], ti: usize, allow_word_prev: bool) -> Option<usize> {
    if ti == 0 { return None; }
    let t = toks[ti];
    if toks[ti - 1].kind == TokKind::LBracket && toks.get(ti + 1).is_some_and(|nx| nx.kind == TokKind::RBracket && !nx.has(tok_flags::SPACE_BEFORE)) && !t.has(tok_flags::SPACE_BEFORE) && ti >= 2 && matches!(toks[ti - 2].kind, TokKind::Word | TokKind::Dot | TokKind::Comma | TokKind::RParen | TokKind::QuoteClose | TokKind::QuoteStraight) { return Some(toks[ti - 1].start as usize); }
    let prev_ok = matches!(toks[ti - 1].kind, TokKind::Dot | TokKind::Comma | TokKind::RParen | TokKind::QuoteClose | TokKind::QuoteStraight) || (allow_word_prev && toks[ti - 1].kind == TokKind::Word && toks[ti - 1].len >= 3);
    let next_ok = toks.get(ti + 1).is_none_or(|nx| nx.has(tok_flags::SPACE_BEFORE) || matches!(nx.kind, TokKind::Dot | TokKind::Comma | TokKind::Semi) || (allow_word_prev && matches!(nx.kind, TokKind::Colon | TokKind::RParen)));
    (!t.has(tok_flags::SPACE_BEFORE) && !t.has(tok_flags::NEWLINE_BEFORE) && prev_ok && next_ok).then_some(t.start as usize)
}
fn match_callout_anchors(scan: &DocScan<'_>, out: &mut [NoteRange]) {
    let (text, toks, first_start) = (scan.text, &scan.tokens, out[0].start);
    let is_endnote = first_start >= text.len() / 3 && out.windows(2).all(|w| w[1].start.saturating_sub(w[0].end) <= 64);
    let mut matched = Vec::new();
    let parse_tok_num = |tok: &crate::v2::lex::Token| (tok.kind == TokKind::Number && tok.len <= 3).then(|| tok.slice(text).parse::<u32>().ok()).flatten();
    if is_endnote {
        let mut ni = 0usize;
        for (ti, tok) in toks.iter().enumerate() {
            if (tok.start as usize) >= first_start || ni >= out.len() { break; }
            if let Some(num) = parse_tok_num(tok) {
                if let (Some(k), Some(ab)) = ((ni..(ni + 4).min(out.len())).take_while(|&k| out[k].number <= num).find(|&k| out[k].number == num), callout_anchor(toks, ti, true)) { matched.push((k, ab)); ni = k + 1; }
            }
        }
    } else {
        let mut body_cursor = 0usize;
        for (k, nr) in out.iter().enumerate() {
            let (win_s, win_e) = (body_cursor.max(nr.start.saturating_sub(4000)), nr.start);
            for (ti, tok) in toks.iter().enumerate().skip(if win_s < win_e { scan.tok_at_or_after(win_s) } else { toks.len() }) {
                let ts = tok.start as usize; if ts >= win_e { break; }
                if !(k > 0 && ts < out[k - 1].end && ts >= out[k - 1].start) && parse_tok_num(tok) == Some(nr.number) { if let Some(ab) = callout_anchor(toks, ti, false) { matched.push((k, ab)); body_cursor = ab + 1; break; } }
            }
        }
    }
    if matched.len() >= 3 { for (k, ab) in matched { out[k].anchor = Some(ab); } }
}

const NOTE_CONT_CUES: &[&str] = &[
    "see ", "see,", "cf.", "cf ", "ibid", "id.", "id ", "supra", "infra", "art.", "art ", "article ", "section ", "sec.", "s. ", "ss. ",
    "para", "compare ", "contra ", "accord ", "quoting ", "citing ", "available ", "http", "www.", "online:", "note ", "above ", "at ",
];
fn parse_alone_marker(text: &str, ls: &[u32], li: usize) -> Option<(u32, NoteStyle, bool)> {
    let t = note_line_slice(text, ls, li).2.trim();
    let (n, d) = parse_note_num(t)?;
    if d != t.len() || (d == 4 && (1600..=2099).contains(&n)) || li + 1 >= ls.len() { return None; }
    let nx = note_line_slice(text, ls, li + 1).2.trim();
    let b0 = *nx.as_bytes().first()?;
    let nx_ok = (b0.is_ascii_alphanumeric() || b0 >= 0x80 || matches!(b0, b'[' | b'(' | b'"' | b'\''))
        && !parse_note_num(nx).is_some_and(|(_, nd)| nd == nx.len());
    nx_ok.then_some((n, NoteStyle::Alone, false))
}
/// Zero-regex footnote/endnote range detector directly over `DocScan::line_starts`.
pub fn infer_notes_fast(scan: &DocScan<'_>, note_refs: &[(usize, u32)], out: &mut Vec<NoteRange>) {
    out.clear();
    let (text, ls) = (scan.text, &scan.line_starts);
    if note_refs.is_empty() || ls.len() < 2 { return; }
    let line_marker = |k: usize| parse_line_marker(note_line_slice(text, ls, k).2).or_else(|| parse_alone_marker(text, ls, k));
    let (mut active_mask, mut has_numbered_ref, mut bracket_supra, mut bracket_ibid, mut alone_supra, mut alone_ibid) = (0u16, false, 0u32, 0u32, 0u32, 0u32);
    for &(off, target) in note_refs {
        let li = ls.partition_point(|&s| (s as usize) <= off).saturating_sub(1);
        for back in 0..=2usize {
            let Some(k) = li.checked_sub(back) else { break };
            let line = note_line_slice(text, ls, k).2;
            if let Some((num, st, rep_like)) = parse_line_marker(line).or_else(|| (back == 1 && off <= ls[li] as usize + 16).then(|| parse_alone_marker(text, ls, k)).flatten()) {
                if rep_like { continue; }
                if st == NoteStyle::Bracket { if target > 0 && target < num { bracket_supra += 1; has_numbered_ref = true; } else if target == 0 && line.len() <= 64 { bracket_ibid += 1; } break; }
                if st == NoteStyle::Alone { if target > 0 && target < num { alone_supra += 1; has_numbered_ref = true; } else if target == 0 { alone_ibid += 1; } break; }
                if target == 0 || target < num { active_mask |= style_bit(st); if target > 0 { has_numbered_ref = true; } break; }
            }
            if back > 0 && line.trim().is_empty() { break; }
        }
    }
    if bracket_supra >= 2 || (bracket_supra >= 1 && bracket_ibid >= 1 && ls.len() >= 8) { active_mask |= style_bit(NoteStyle::Bracket); }
    if alone_supra >= 2 || alone_ibid >= 2 || (alone_supra >= 1 && alone_ibid >= 1) { active_mask |= style_bit(NoteStyle::Alone); }
    if active_mask == 0 { return; }
    for pair in [style_bit(NoteStyle::Space) | style_bit(NoteStyle::Glued), style_bit(NoteStyle::Dot) | style_bit(NoteStyle::DotGlued)] {
        if active_mask & pair != 0 { active_mask |= pair; }
    }
    let has_st = |st: NoteStyle| active_mask & style_bit(st) != 0;
    let seen_has = |s: &[u64; 48], n: u32| (n as usize >> 6) < s.len() && (s[n as usize >> 6] & (1u64 << (n & 63))) != 0;
    let (mut seq, mut prev_num, mut max_seen, mut seen) = (0u32, 0u32, 0u32, [0u64; 48]);
    let (mut cur, mut consec_blank, mut blank_breaks) = (None::<(u32, usize, usize, u32)>, 0u16, 0u16);
    let flush = |cur: &mut Option<(u32, usize, usize, u32)>, out: &mut Vec<NoteRange>| { if let Some((cn, cs, ce, cseq)) = cur.take() { if ce > cs { out.push(NoteRange { number: cn, start: cs, end: ce, sequence: cseq, anchor: None }); } } };
    for li in 0..ls.len() {
        let (s, e, line) = note_line_slice(text, ls, li);
        let marker = line_marker(li).filter(|&(num, st, rep_like)| {
            !(rep_like && !(prev_num > 0 && num == prev_num.saturating_add(1))) && (has_st(st)
                || (st == NoteStyle::Glued && has_st(NoteStyle::Dot) && prev_num > 0 && num > prev_num && num <= prev_num.saturating_add(3))
                || (matches!(st, NoteStyle::Dot | NoteStyle::Space) && (has_st(NoteStyle::Dot) || has_st(NoteStyle::Space)) && prev_num > 0 && num == prev_num.saturating_add(1)))
        });
        if let Some((num, st, _)) = marker {
            let lim = (li + 60).min(ls.len());
            let has_follower = |n: u32, unseen: bool| (li + 1..lim).any(|k| line_marker(k).is_some_and(|(n2, st2, rep2)| !rep2 && n2 > n && n2 <= n + 3 && has_st(st2) && (!unseen || !seen_has(&seen, n2))));
            let has_run2 = |n: u32, unseen: bool| { let mut p1 = false; (li + 1..lim).any(|k| line_marker(k).is_some_and(|(n2, st2, rep2)| !(!has_st(st2) || (unseen && seen_has(&seen, n2))) && if !p1 && n2 == n + 1 && !rep2 { p1 = true; false } else { p1 && n2 == n + 2 })) };
            let (mut restarted, in_gap) = (false, |k: u32| (num > prev_num && num <= prev_num.saturating_add(k)) || (num > max_seen && num <= max_seen.saturating_add(k)));
            let valid = if prev_num == 0 { (st != NoteStyle::Alone && num <= 5) || ((st == NoteStyle::Alone || has_numbered_ref) && has_follower(num, false)) || has_run2(num, false) }
            else if num == 1 && prev_num >= 2 {
                if !seen_has(&seen, 1) { seen_has(&seen, 2) || has_follower(1, true) }
                else { restarted = (li + 1..lim).any(|k| line_marker(k).is_some_and(|(n2, st2, rep2)| !rep2 && n2 == 2 && has_st(st2))); restarted }
            } else if in_gap(16) { !seen_has(&seen, num) }
            else if in_gap(32) { !seen_has(&seen, num) && has_follower(num, true) }
            else { num < max_seen && !seen_has(&seen, num) && (seen_has(&seen, num + 1) || (num > 1 && seen_has(&seen, num - 1) && num + 2 <= max_seen) || ((num + 10 >= max_seen || has_numbered_ref || seen_has(&seen, 1)) && has_follower(num, true)) || has_run2(num, true)) };
            if valid {
                flush(&mut cur, out);
                if restarted { seq += 1; seen.fill(0); max_seen = 0; }
                cur = Some((num, s, e, seq)); prev_num = num; max_seen = max_seen.max(num);
                if (num as usize >> 6) < seen.len() { seen[num as usize >> 6] |= 1u64 << (num & 63); }
                consec_blank = 0; blank_breaks = 0; continue;
            }
        }
        if let Some((cn, cs, ce, cseq)) = cur {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                if consec_blank == 0 { blank_breaks += 1; }
                consec_blank += 1; if consec_blank >= 3 { flush(&mut cur, out); }
            } else {
                let prev_ended = text.get(cs..ce).and_then(|x| x.trim_end().chars().next_back()).is_some_and(|ch| matches!(ch, '.' | '?' | '!' | ')' | '"' | '\u{201d}' | '\''));
                let head80 = char_prefix(trimmed, 80);
                let cont = starts_ascii_ci(trimmed, NOTE_CONT_CUES) || head80.as_bytes().windows(4).any(is_year_bytes) || contains_any_ascii_ci(head80, &[b" v. ", b" v ", b"http://", b"https://"]);
                if consec_blank > 0 && (blank_breaks >= 2 || (prev_ended && trimmed.len() >= 140 && !cont)) { flush(&mut cur, out); } else { consec_blank = 0; cur = Some((cn, cs, e, cseq)); }
            }
        }
    }
    flush(&mut cur, out);
    if out.len() >= 2 { split_inline_notes(text, out); }
    if out.len() < 3 { if out.len() < 2 { out.clear(); } return; }
    match_callout_anchors(scan, out);
}

fn split_inline_notes(text: &str, out: &mut Vec<NoteRange>) {
    let mut split_out = Vec::with_capacity(out.len() + 8);
    let bytes = text.as_bytes();
    for nr in out.drain(..) {
        let (mut cur_n, mut cur_s, end, mut p) = (nr.number, nr.start, nr.end, nr.start + 1);
        while p + 4 < end {
            if matches!(bytes[p - 1], b' ' | b'\t') && bytes[p].is_ascii_digit() && p >= 2 && matches!(bytes[p - 2], b'.' | b';' | b')' | b']' | b' ') {
                let de = p + digit_run(&bytes[p..end.min(p + 4)]);
                if text[p..de].parse::<u32>().ok() == Some(cur_n + 1) {
                    let had_dot = de < end && bytes[de] == b'.';
                    let rest = text[de + usize::from(de < end && matches!(bytes[de], b'.' | b' ' | b'\t'))..end].trim_start_matches([' ', '\t']);
                    let tail = end - rest.len();
                    if p > cur_s + 4 && (starts_ascii_ci(rest, &["ibid", "id.", "id ", "supra", "see ", "see,"]) || ((had_dot || bytes[p - 2] == b'.') && rest.as_bytes().first().is_some_and(u8::is_ascii_uppercase) && rest.len() >= 10)) {
                        let se = cur_s + text[cur_s..p].trim_end().len();
                        if se > cur_s { split_out.push(NoteRange { number: cur_n, start: cur_s, end: se, ..nr }); }
                        cur_n += 1; cur_s = p; p = tail + 1; continue;
                    }
                }
            }
            p += 1;
        }
        if end > cur_s { split_out.push(NoteRange { number: cur_n, start: cur_s, end, ..nr }); }
    }
    *out = split_out;
}

// Zero-Alloc Caption, Masthead, Header-Year & Authority-List Tagging

const TERM_PREFIXES: &[&str] = &["hilary term", "michaelmas term", "trinity term", "easter term"];
const FRONT_EXTENDED: usize = 12_000; const BACKSHEET_TAIL: usize = 10_000;
const CL_SPAN: u8 = 1; const CL_LEAD: u8 = 2; const CL_OWN: u8 = 4; const CL_OWN_DOT: u8 = 8;
const CAPTION_LABELS: &[(&str, u8)] = &[
    ("a.r. no", 7), ("a.r.no", 7), ("appeal no", 15), ("appeal number", 6), ("application no", 15), ("appellate division", 2), ("ar.no", 7), ("before:", 2), ("c.a. no", 15), ("c. a. no", 15), ("c.p. no", 15), ("ca-g.r.", 15), ("ca(writ)", 7), ("ca writ", 7), ("case cct", 3), ("case name", 4),
    ("case no", 15), ("case number", 15), ("case reference", 6), ("cause no", 2), ("civ. no", 15), ("civ no", 15), ("citation", 4), ("citations", 4), ("civil appeal", 3), ("claim no", 15), ("communication ", 3), ("court file", 2), ("court file no", 15), ("court file nos", 15), ("court file number", 5),
    ("court file number(s)", 4), ("court file numbers", 4), ("cr.m.p.", 7), ("criminal appeal", 3), ("criminal petition", 3), ("dalam mahkamah", 2), ("decision no", 6), ("decision:", 2), ("determination no", 15), ("docket", 6), ("docket no", 15), ("docket number", 15), ("file no", 15), ("file nos", 15),
    ("file number", 7), ("file number(s)", 4), ("file numbers", 4), ("formerly", 2), ("g.r. no", 15), ("general division", 6), ("guaman ", 3), ("high court division", 2), ("high court record", 2), ("high court record no", 15), ("judgment no", 15), ("linked case", 2), ("linked case no", 1), ("lower court file", 2),
    ("lower court file no", 15), ("lower court file number", 5), ("lower court file number(s)", 4), ("lpa no", 15), ("mahkamah ", 2), ("mao case no", 15), ("matter no", 15), ("medium neutral citation", 4), ("misc", 2), ("ncn", 4), ("ncn:", 2), ("neutral citation no", 15), ("official citation", 4), ("orders", 4),
    ("orig", 2), ("pcc case no", 15), ("petition no", 2), ("present:", 2), ("record no", 15), ("ref", 4), ("ref:", 2), ("report", 4), ("report citation", 4), ("reported decision", 4), ("s.c. appeal", 7), ("s.c. (fr)", 7), ("s.c. spl", 1), ("sc appeal", 7),
    ("sc fr", 1), ("sc.fr", 7), ("sc/appeal", 1), ("sc/spl", 1), ("semakan kehakiman", 3), ("suit no", 15), ("tax revision case", 7), ("writ petition", 3),
];

/// Declarative jurisdictional/court-publisher header templates for judgment self-reference detection.
struct CourtHeaderTemplate {
    opening_cues: &'static [&'static [u8]],
    allow_trailing_dot: bool,
    docket_overrides_v_style: bool,
}
const COURT_HEADER_TEMPLATES: &[CourtHeaderTemplate] = &[
    // EUR-Lex / CJEU / General Court
    CourtHeaderTemplate { opening_cues: &[b"judgment of the court", b"judgment of the general court", b"judgment of the court of first instance", b"order of the court", b"european court reports"], allow_trailing_dot: true, docket_overrides_v_style: true },
    // US Federal Reporter / District / Appellate / Supreme Court
    CourtHeaderTemplate { opening_cues: &[b"united states district court", b"united states court of appeals", b"united states bankruptcy court", b"supreme court of the united states"], allow_trailing_dot: true, docket_overrides_v_style: false },
    // UNAT / UNDT / ACHPR
    CourtHeaderTemplate { opening_cues: &[b"united nations appeals tribunal", b"united nations dispute tribunal", b"decision on the communication", b"summary of the complaint", b"summary of the communication"], allow_trailing_dot: true, docket_overrides_v_style: false },
    // PH SC / CA / PCC / OSG
    CourtHeaderTemplate { opening_cues: &[b"republic of the philippines", b"philippine competition commission", b"g.r. no", b"pcc case no"], allow_trailing_dot: true, docket_overrides_v_style: false },
];

#[inline] fn matches_header_template(opening: &str) -> (bool, bool, bool) {
    let (mut hit, mut allow_dot, mut override_v) = (false, false, false);
    for tpl in COURT_HEADER_TEMPLATES {
        if contains_any_ascii_ci(opening, tpl.opening_cues) {
            hit = true;
            allow_dot |= tpl.allow_trailing_dot;
            override_v |= tpl.docket_overrides_v_style;
        }
    }
    (hit, allow_dot, override_v)
}

#[inline] fn hklii_repeated_code_header(opening: &str) -> Option<&str> {
    let mut lines = opening.lines().map(str::trim).filter(|l| !l.is_empty());
    let l1 = lines.next()?; let l2 = lines.next()?;
    let tok1 = l1.split_whitespace().next()?;
    let (pre, yr) = tok1.split_once('/')?;
    if yr.len() == 4 && is_year_bytes(yr.as_bytes()) && pre.len() >= 5 && pre.len() <= 14
        && pre.bytes().take_while(u8::is_ascii_uppercase).count() >= 2
        && pre.bytes().rev().take_while(u8::is_ascii_digit).count() >= 3
        && l2.contains(tok1)
    { Some(tok1) } else { None }
}

#[inline] fn is_coram_tail(after: &str) -> bool {
    contains_any_ascii_ci(after, &[b"lord justice", b"sheriff principal", b" cj", b" jca", b" ja", b" jc", b" ij", b" lj", b" jj", b" j ", b"judge", b"justice"])
}
#[inline] fn any_caption_prefix(s: &str, mask: u8) -> bool { CAPTION_LABELS.iter().any(|&(lbl, f)| f & mask != 0 && starts_ascii_ci(s, &[lbl])) }
#[inline] fn any3(a: &str, b: &str, c: &str, f: fn(&str) -> bool) -> bool { f(a) || (b.as_ptr() != a.as_ptr() && f(b)) || (c.as_ptr() != a.as_ptr() && c.as_ptr() != b.as_ptr() && f(c)) }

#[inline] fn has_court_file_cue(s: &str) -> bool { contains_any_ascii_ci(s, &[b"court file", b"appeal file no"]) }
#[inline] fn has_in_clause(s: &str) -> bool { s.len() <= 140 && (contains_ascii_ci(s, b"(in ") || ends_ascii_ci(s, &["(in"])) }
pub fn tag_captions_fast(text: &str, cites: &[ParsedCite], meta: &mut [CiteMeta]) {
    if cites.is_empty() { return; }
    const FRONT: usize = 2600;
    let (opening, tail_slice) = (char_prefix(text, 1800), &text[window_start(text, text.len(), BACKSHEET_TAIL)..]);
    let has_backsheet = text.len() > 400 && has_court_file_cue(tail_slice);
    let roster: Option<std::ops::Range<usize>> = {
        let (mut first_dkt, mut count): (Option<(usize, usize)>, usize) = (None, 0);
        for (c, m) in cites.iter().zip(meta.iter()) {
            if m.dropped || m.form != Form::Full || m.authority != Authority::Case { continue; }
            let (at, end) = (c.span.start as usize, c.span.end as usize);
            match first_dkt {
                None if at < FRONT && m.format == Some(Format::Docket) => { first_dkt = Some((at, end)); count = 1; }
                Some((s, e)) if m.format == Some(Format::Docket) && at <= e + 768 => { first_dkt = Some((s, end)); count += 1; }
                _ => break,
            }
        }
        first_dkt.filter(|_| count >= 4).and_then(|(rs, re)| text[re..].split('\n').take(8).any(|line| matches_ascii_ci(line.trim_matches([' ', '\t', '.', ':', '\u{2026}']), &["appellant", "appellants", "respondent", "respondents", "petitioner", "petitioners", "plaintiff", "plaintiffs", "defendant", "defendants", "applicant", "applicants", "versus", "vs", "between"])).then_some(rs..re))
    };
    let (tpl_hit, tpl_allow_dot, tpl_override_v) = matches_header_template(opening);
    let hklii_code = hklii_repeated_code_header(opening);
    let has_scholarly = is_scholarly_masthead_opening(opening);
    let single_line = !opening.contains('\n') && contains_any_ascii_ci(opening, &[b"neutral citation:", b"citation:"]);
    let has_between = opening.lines().take(40).any(|l| matches!(l.trim(), "BETWEEN" | "BETWEEN:" | "Between:"));
    let has_scr_insc = !has_scholarly && opening.contains('\n') && opening.lines().take(12).any(|l| {
        let lt = l.trim();
        contains_ascii_ci(lt, b" insc ") && lt.as_bytes().windows(4).any(is_year_bytes)
            && (lt.starts_with('[') || contains_ascii_ci(lt, b"s.c.r.") || contains_ascii_ci(opening, b"supreme court"))
    });
    let has_heading = !has_scholarly && (single_line || (opening.contains('\n') && (has_scr_insc || hklii_code.is_some() || tpl_hit || roster.is_some() || has_court_heading_fast(opening, tpl_allow_dot))) || (cites.first().is_some_and(|c| (c.span.start as usize) < 64) && !contains_ascii_ci(opening, b"\nbackground\n") && (has_between || contains_any_ascii_ci(opening, &[b"judgment", b"counsel for"]))));
    if !has_heading && !has_backsheet {
        suppress_scholarly_masthead_cites(text, cites, meta, has_scholarly);
        return;
    }
    let mut front_limit = if opening.starts_with("WARNING") || opening.contains("PUBLICATION BAN") || contains_any_ascii_ci(opening, &[b"district registry", b"file number:", b"file number(s):", b"court file number", b"european court reports", b"parties\nin case "]) { 4800 } else { FRONT };
    let (mut own_spans, mut own_dockets, mut last_cap_end, mut has_own_neutral): (Vec<&str>, Vec<u64>, usize, bool) = (Vec::new(), Vec::new(), 0, false);
    if let Some(hk) = hklii_code {
        visit_docket_hashes_fast(hk, |h| { if !own_dockets.contains(&h) { own_dockets.push(h); } false });
        if let Some(pos) = hk.bytes().position(|b| b.is_ascii_digit()) {
            visit_docket_hashes_fast(&hk[pos..], |h| { if !own_dockets.contains(&h) { own_dockets.push(h); } false });
        }
    }
    let is_own_dkt = |m: &CiteMeta, c: &ParsedCite| m.format == Some(Format::Docket) || (m.format == Some(Format::Database) && c.diagnostic_reason == "database_grammar");
    fn record_own<'a>(sp: &'a str, spans: &mut Vec<&'a str>, dkts: &mut Vec<u64>, dkt: bool) {
        if !spans.contains(&sp) { spans.push(sp); }
        if dkt { visit_docket_hashes_fast(sp, |h| { if !dkts.contains(&h) { dkts.push(h); } false }); }
    }
    if has_heading {
        for (c, m) in cites.iter().zip(meta.iter()) {
            if m.dropped || m.form != Form::Full || m.authority != Authority::Case { continue; }
            let at = c.span.start as usize; if at >= front_limit { break; }
            let (lead_l, label, prefix) = (line_before(text, at, usize::MAX), prev_nonempty_line(text, c.full_span.start as usize, usize::MAX), prev_nonempty_line(text, at, usize::MAX));
            if !is_other_case_lead(lead_l) && !is_other_case_lead(label) && !is_other_case_lead(prefix) && (is_own_label_fast(lead_l) || is_own_label_fast(label) || is_own_label_fast(prefix) || (single_line && at < 1024 && contains_ascii_ci(&text[window_start(text, at, 32)..at], b"neutral citation:"))) {
                record_own(c.span.slice(text), &mut own_spans, &mut own_dockets, is_own_dkt(m, c));
                if m.format == Some(Format::Neutral) { has_own_neutral = true; }
            }
        }
    }
    for (c, m) in cites.iter().zip(meta.iter_mut()) {
        if m.dropped || m.form != Form::Full { continue; }
        let (at, end, span_s) = (c.span.start as usize, c.span.end as usize, c.span.slice(text));
        if m.authority != Authority::Case {
            if has_heading && at < front_limit && m.note_idx.is_none() && c.diagnostic_reason != "title_year_statute_grammar"
                && !contains_any_ascii_ci(span_s, &[b"act", b"code", b"regulation", b"constitution", b"ordinance", b"charter", b"treaty", b"convention", b"bill", b"rule"])
                && !body_started_fast(&text[..at])
            {
                let lead_l = line_before(text, at, usize::MAX);
                let prev_l = prev_nonempty_line(text, c.full_span.start as usize, usize::MAX);
                let own_non_case = !is_other_case_lead(lead_l) && !is_other_case_lead(prev_l)
                    && (is_own_label_fast(lead_l) || is_own_label_fast(prev_l)
                        || ((lead_l.is_empty() || is_own_label_fast(lead_l)) && starts_ascii_ci(span_s, &["decision no", "decision of the ", "ar.no.", "a.r. no.", "a.r.no."])));
                if own_non_case { mark_caption(m); last_cap_end = last_cap_end.max(end); }
            }
            continue;
        }
        if roster.as_ref().is_some_and(|r| r.contains(&at)) { mark_caption(m); last_cap_end = last_cap_end.max(end); record_own(span_s, &mut own_spans, &mut own_dockets, is_own_dkt(m, c)); continue; }
        let is_docket = m.format == Some(Format::Docket);
        if has_heading && at >= front_limit && at < FRONT_EXTENDED && is_docket && c.style.is_none() {
            let after_e = text[end..window_end(text, end, 96)].split('\n').next().unwrap_or("").trim();
            let standalone = line_before(text, at, usize::MAX).is_empty() && (after_e.is_empty() || after_e.starts_with([')', ']', ',', '(']) || starts_ascii_ci(after_e, &["and ", "with "]));
            if ((last_cap_end > 0 && at <= last_cap_end + if standalone { 4800 } else { 1200 }) || (last_cap_end == 0 && standalone)) && !body_started_fast(&text[if last_cap_end > 0 && last_cap_end <= at { last_cap_end } else { 0 }..at]) { front_limit = (end + 64).min(FRONT_EXTENDED); }
        }
        if has_backsheet && at + BACKSHEET_TAIL >= text.len() && is_docket {
            let (lb, pl) = (line_before(text, at, usize::MAX), prev_nonempty_line(text, at, usize::MAX));
            if has_court_file_cue(span_s) || has_court_file_cue(lb) || has_court_file_cue(pl) { mark_caption(m); continue; }
        }
        if !has_heading { continue; }
        let is_body = at >= front_limit;
        let repeated = !own_spans.is_empty() && own_spans.contains(&span_s);
        let style_has_v = (!is_body || is_docket || (!own_dockets.is_empty() && is_own_dkt(m, c))) && !(tpl_override_v && is_docket && !is_body)
            && c.style.is_some_and(|st| { let ss = st.slice(text); [" v ", " v. ", " vs ", " vs. ", " c. "].iter().any(|&v| ss.contains(v)) });
        let bnd = if is_body { 80 } else { usize::MAX };
        let lead_early = line_before(text, at, if is_body { if is_docket { 160 } else { 80 } } else { usize::MAX });
        let prefix_line = if !lead_early.is_empty() { lead_early } else { prev_nonempty_line(text, at, bnd) };
        let prev_line = if c.full_span.start as usize == at { prefix_line } else { prev_nonempty_line(text, c.full_span.start as usize, bnd) };
        let own_dkt_rep = !own_dockets.is_empty() && !style_has_v && is_own_dkt(m, c)
            && (c.style.is_none() || lead_early.is_empty() || contains_ascii_ci(lead_early, b"(in ") || ends_ascii_ci(lead_early, &["(in"]) || !is_body)
            && { let mut hit = false; visit_docket_hashes_fast(span_s, |h| { hit = own_dockets.contains(&h); hit }); hit };
        let has_cap_label = any3(lead_early, prefix_line, prev_line, is_own_label_fast) || (at < 6000 && starts_ascii_ci(span_s, &["file number", "lower court file number", "court file number", "court file nos"]));
        let maybe_counsel = is_docket && !style_has_v && (at < 14_000 || at + BACKSHEET_TAIL >= text.len() || has_in_clause(lead_early));
        let body_ok = !is_body || repeated || own_dkt_rep || has_cap_label;
        if !body_ok && !maybe_counsel { continue; }
        let lead = if is_body && is_docket && lead_early.is_empty() { line_before(text, at, usize::MAX) } else { lead_early };
        let is_counsel = maybe_counsel && (contains_any_ascii_ci(lead, &[b"for the petitioner", b"for the respondent", b"for the appellant", b"for the applicant", b"for the plaintiff", b"for the defendant", b"advocate-on-record"]) || starts_ascii_ci(lead, &["for appellant", "for respondent", "for petitioner", "counsel for", "solicitor for", "attorney for"]) || has_in_clause(lead) || (lead.is_empty() && { let w = &text[end..window_end(text, end, 320)]; contains_any_ascii_ci(w, &[b"appellant", b"respondent", b"petitioner"]) && contains_any_ascii_ci(w, &[b"with", b"versus", b"\n:\n", b"solicitor for"]) }));
        // Split Indian combined header line (`... arising out of LPA ... With Civil Appeal Nos. ...`) on `" With"` so right side stays own-appeal.
        let eff_lead = if !is_body && is_docket {
            if ends_ascii_ci(lead, &[" with"]) { "With" }
            else { find_ascii_ci(lead, b" with ").map_or(lead, |p| lead[p + 1..].trim_start()) }
        } else { lead };
        let in_own_cap_dkt = !is_body && is_docket && any_caption_prefix(span_s, CL_SPAN);
        let other_lead_hit = is_other_case_lead_opts(eff_lead, in_own_cap_dkt)
            || (prev_line.as_ptr() != lead.as_ptr() && is_other_case_lead_opts(prev_line, in_own_cap_dkt))
            || (prefix_line.as_ptr() != lead.as_ptr() && prefix_line.as_ptr() != prev_line.as_ptr() && is_other_case_lead_opts(prefix_line, in_own_cap_dkt));
        let wrapped_other = !is_body && !has_cap_label && !repeated && m.format != Some(Format::Docket) && {
            let floor = window_start(text, at, 320).max(last_cap_end.min(at));
            let win = &text[floor..at];
            let block = win.rfind("\n\n").map_or(win, |p| &win[p + 2..]);
            is_other_case_lead(block)
        };
        if (!body_ok && !is_counsel) || (!is_counsel && !own_dkt_rep && (wrapped_other || other_lead_hit)) { continue; }
        let (after, next_nws) = (text[end..window_end(text, end, 256)].split('\n').next().unwrap_or("").trim(), text[end..].trim_start());
        let cit_pfxs = ["citation:", "citation :", "official citation:", "official citation :"];
        let labelled = has_cap_label || (at < 2400 && m.format != Some(Format::Reporter) && (starts_ascii_ci(lead, &cit_pfxs) || starts_ascii_ci(prefix_line, &cit_pfxs))) || (single_line && at < 1024 && contains_ascii_ci(&text[window_start(text, at, 32)..at], b"neutral citation:"));
        let standalone = c.full_span.start == 0 || text[..c.full_span.start as usize].trim_end_matches([' ', '\t']).ends_with('\n');
        let hdr_follows = next_nws.starts_with("Date:") || next_nws.starts_with("Citation:") || next_nws.starts_with("File number:");
        let is_title = at < 512 && ((single_line && (after.starts_with(") [") || matches!(m.format, Some(Format::Neutral | Format::Docket)))) || (after.is_empty() && hdr_follows) || (last_cap_end == 0 && (standalone || lead.is_empty()) && (at == 0 || after.is_empty() || after.starts_with(['[', '(', ':']) || after.starts_with("IN THE ") || after.starts_with("Coram:") || after.starts_with("Date of ") || starts_ascii_ci(after, &["record no."]) || looks_like_date_tail(after))));
        let is_par = last_cap_end > 0 && at >= last_cap_end && at - last_cap_end <= 28 && { let g = text[last_cap_end..at].trim(); matches!(g, "" | "," | ":" | "/" | "|") || (is_docket && (g == "&" || matches_ascii_ci(g, &["and", "with", "consolidated with"]))) };
        let is_front = is_counsel || (!(last_cap_end > 0 && at > last_cap_end && body_started_fast(&text[last_cap_end..at])) && at < front_limit && match m.format {
            Some(Format::Docket) if !style_has_v || (at < 512 && (lead.is_empty() || lead == "(" || lead.ends_with(':'))) => front_docket_ok(text, end, span_s, eff_lead, prev_line, after, at < FRONT),
            Some(Format::Neutral) => at < 1500 && (!has_own_neutral || repeated) && front_neutral_ok(lead, after),
            Some(Format::Database) => lead.trim_matches(['[', ' ']).is_empty() && (after.is_empty() || after == "]" || looks_like_date_tail(after.trim_start_matches([',', '.', ' ']).trim_end_matches([']', ' ']))),
            Some(Format::Reporter) => (at < 1200 && ((hdr_follows || prev_line.eq_ignore_ascii_case("report")) && contains_ascii_ci(opening, b"decision content")))
                || (at < 600 && ((at < 80 && lead.is_empty() && after.starts_with(':')) || (after.starts_with(':') && contains_ascii_ci(after, b"insc")) || starts_ascii_ci(lead, &["sheriffdom of "]) || contains_ascii_ci(lead, b"sheriffdom") || (lead.is_empty() && is_trailing_short_docket_fast(after)))),
            _ => false,
        });
        let is_affix = |s: &str| { let st = s.trim().trim_matches(['.', ',', '|', '-', '\u{2013}', '\u{2014}', ' ']); st.is_empty() || st.bytes().all(|b| b.is_ascii_digit()) || (st.starts_with('[') && st.ends_with(']') && looks_like_date_tail(&st[1..st.len() - 1])) || (st.len() <= 24 && (starts_ascii_ci(st, &["page ", "p. ", "pg "]) || ends_ascii_ci(st, &[" page"]) || (st.as_bytes()[0].is_ascii_digit() && contains_ascii_ci(st, b" of ")))) };
        let rep_hdr = repeated && (lead.is_empty() || standalone || is_affix(lead) || lead.ends_with(['\u{2014}', '|']) || !lead.bytes().any(|b| b.is_ascii_lowercase())) && (is_affix(after) || is_trailing_short_docket_fast(after) || is_coram_tail(after));
        if labelled || is_title || is_par || is_front || rep_hdr || own_dkt_rep {
            mark_caption(m);
            if at < front_limit || is_counsel {
                last_cap_end = last_cap_end.max(end);
                record_own(span_s, &mut own_spans, &mut own_dockets, is_own_dkt(m, c));
                if m.format == Some(Format::Neutral) { has_own_neutral = true; }
            }
        }
    }
    if last_cap_end > 0 { for (c, m) in cites.iter().zip(meta.iter_mut()) { if !m.dropped && m.form == Form::Reference && (c.span.end as usize) <= last_cap_end { mark_caption(m); } } }
}

fn front_docket_ok(text: &str, end: usize, span_s: &str, lead: &str, prev_line: &str, after: &str, near_front: bool) -> bool {
    let mut ls = lead.trim_start();
    if let Some(rest) = ls.strip_prefix('(') {
        let d = digit_run(rest.as_bytes());
        if d > 0 && d <= 2 && rest.as_bytes().get(d) == Some(&b')') { ls = rest[d + 1..].trim_start(); }
    }
    let lt = ls.trim_start_matches(['(', '[', '-', '*', ' ']);
    let lead_trim = lt.trim_end_matches(['.', ':', ' ']);
    let trailing_lbl = ends_ascii_ci(lead_trim, &["suit no", "case no", "file no", "appeal no", "petition no", "application no", "record no", "matter no", "docket no"]);
    let label_starts = any_caption_prefix(span_s, CL_SPAN) || (starts_ascii_ci(span_s, &["case "]) && span_s.contains('/') && span_s.bytes().any(|b| b.is_ascii_digit())) || TERM_PREFIXES.iter().any(|&k| starts_ascii_ci(lt, &[k])) || any_caption_prefix(lt, CL_LEAD) || trailing_lbl;
    let subcont = ends_ascii_ci(lead, &["jurisdiction)", "high court division", "appellate division"]) || contains_any_ascii_ci(lead, &[b"justice ", b"coram", b"mahkamah"]) || (contains_ascii_ci(prev_line, b"parties") && starts_ascii_ci(lead, &["in case "]));
    let heading = contains_any_ascii_ci(lead, &[b"tribunal", b"court"]) && (starts_ascii_ci(lead, &["in the ", "before the "]) || !lead.bytes().any(|b| b.is_ascii_lowercase()) || ends_ascii_ci(lead.trim_end_matches([',', '-', '/', ' ']), &["tribunal", "court"]));
    let explicit = ls.is_empty() || matches!(ls, "(" | "[" | "Cases" | "Case" | "Case:") || ls.ends_with(':') || ls.ends_with("Division /") || ls.ends_with("Consolidated with") || label_starts || subcont || heading;
    let party_follows = near_front && contains_any_ascii_ci(&text[end..window_end(text, end, 600)], &[b"between", b"antara", b"plaintiff", b"petitioner", b"\nvs", b"european court reports", b"united states court of appeals", b"united states district court", b"summary of the complaint"]);
    party_follows || (explicit && (label_starts || subcont || after.trim_matches(['.', ',', ';', ' ']).is_empty() || after.starts_with([')', ']', '(', '[', ',', ';', '-', '\u{2013}', '\u{2014}']) || after.as_bytes().first().is_some_and(u8::is_ascii_digit)
        || starts_ascii_ci(after, &["and ", "with ", "between", "before", "in the matter", "appeal number", "date", "coram", "hearing", "decision", "parties", "citation", "catchwords"])
        || is_coram_tail(after)))
}
fn front_neutral_ok(lead: &str, after: &str) -> bool {
    let lead_prose = contains_any_ascii_ci(lead, &[b" held", b" citing", b" quoting", b" following", b" applied", b" distinguished", b" referred"]) || starts_ascii_ci(lead, &["in ", "see ", "under ", "by ", "for ", "on ", "at ", "as ", "to ", "from ", "with "]);
    let heading = starts_ascii_ci(lead, &["sheriffdom of "]) || TERM_PREFIXES.iter().any(|&k| starts_ascii_ci(lead, &[k])) || contains_ascii_ci(lead, b"claim no") || (starts_ascii_ci(lead, &["in the ", "before the "]) && contains_any_ascii_ci(lead, &[b"tribunal", b"court", b"authority", b"officer"]));
    (lead.is_empty() || heading || contains_any_ascii_ci(lead, &[b"citation", b"ncn", b"judgment no", b"case no"]) || (!lead_prose && lead.len() <= 110))
        && (after.is_empty() || heading || after.starts_with([',', '(', '-', '|', ';', ':', '[']) || after.as_bytes().first().is_some_and(u8::is_ascii_digit)
            || looks_like_date_tail(after.trim_start_matches([',', '[', ' ']).trim_end_matches(']')) || is_trailing_short_docket_fast(after)
            || starts_ascii_ci(after, &["between", "before", "on appeal from", "date", "record no", "counsel", "coram", "heard", "decided", "delivered"])
            || contains_any_ascii_ci(after, &[b"lord justice", b"sheriff principal", b" cj", b" j "]))
}

#[inline] fn is_trailing_short_docket_fast(after: &str) -> bool {
    let first = after.split_whitespace().next().unwrap_or("");
    !first.is_empty() && first.len() <= 24 && first.contains('/') && first.bytes().any(|b| b.is_ascii_digit()) && (first.len() == after.len() || contains_any_ascii_ci(after, &[b"lord justice", b"sheriff principal", b"judge"]))
}
#[inline] fn looks_like_date_tail(s: &str) -> bool {
    let t = s.trim(); if t.is_empty() || t.len() > 48 { return false; }
    let mut parts = t.split(|c: char| !c.is_ascii_alphanumeric()); let first = parts.next().unwrap_or("");
    if crate::v2::vocab::is_month(first) { return t.as_bytes().windows(4).any(is_year_bytes); }
    (1..=4).contains(&first.len()) && first.as_bytes()[0].is_ascii_digit() && crate::v2::vocab::is_month(parts.find(|p| !p.is_empty()).unwrap_or(""))
}
fn body_started_fast(gap: &str) -> bool {
    let (mut prev_blank, mut pos) = (false, 0usize);
    while pos < gap.len() {
        let tail = &gap[pos..];
        let (raw, next_pos) = memchr::memchr(b'\n', tail.as_bytes()).map_or((tail, gap.len()), |nl| (&tail[..nl], pos + nl + 1));
        let (t, after) = (raw.strip_suffix('\r').unwrap_or(raw).trim_start_matches([' ', '\t']), &gap[next_pos..]);
        pos = next_pos;
        if t.is_empty() { prev_blank = true; continue; }
        let tm = t.trim_end_matches([' ', '\t', ':']);
        if (starts_ascii_ci(t, &["appearance", "counsel", "judgment", "reasons for judgment", "reasons for decision", "introduction", "background"]) || matches_ascii_ci(tm, &["ruling", "order", "judgment", "decision"]))
            && !(matches_ascii_ci(tm, &["judgment", "appearances", "appearance", "grounds of decision"]) && after.lines().map(str::trim).filter(|l| !l.is_empty()).take(10).any(|nt| contains_any_ascii_ci(nt, &[b"between", b"appellant", b"respondent", b"petitioner", b"applicant", b"ukeat/", b"case cct", b"matter no", b"case no", b"claim no", b"file no", b"neutral citation", b"the court:", b"sgca", b"sghc"]))) { return true; }
        if (t.starts_with("1.") && (t[2..].trim_start().as_bytes().first().is_some_and(u8::is_ascii_uppercase) || (prev_blank && t[2..].trim().is_empty())) && !after.lines().take(9).any(|nl| nl.trim().starts_with("2.") || contains_any_ascii_ci(nl, &[b"respondent", b"appellant", b"petitioner"])))
            || (t.starts_with("[1]") && t[3..].trim_start().as_bytes().first().is_some_and(u8::is_ascii_uppercase)) { return true; }
        prev_blank = false;
    }
    false
}
const MASTHEAD_CUES: &[&[u8]] = &[
    b"issn", b"issn :", b"how to cite", b"cite this article", b"suggested citation", b"this article is brought to you", b"published online", b"cite as:", b"cite as ",
    b"recommended citation", b"provided by:", b"citation:", "r\u{00e9}f\u{00e9}rence :".as_bytes(), b"copyright", b"\xc2\xa9", b"open access", b"creative commons", b"journal homepage",
    b"journal website", b"chicago citation", b"harvard citation", b"apa citation", b"type of publication", b"link to publisher",
    b"table of contents", b"policy research series", b"urn:nbn:", b"article doi:", b"research article", b"special issue", b"disponible", b"submitted:",
];
fn is_scholarly_masthead_opening(opening: &str) -> bool {
    if contains_any_ascii_ci(opening, &MASTHEAD_CUES[..6]) || contains_any_ascii_ci(opening, &[b"doi:", b"keywords:", b"urn:nbn:", b"orcid"]) { return true; }
    let (mut toc_lines, mut has_byline) = (0usize, false);
    for (idx, l) in opening.lines().map(str::trim).filter(|l| !l.is_empty()).take(35).enumerate() {
        let lt = l.trim_end_matches([':', '.']);
        if lt.eq_ignore_ascii_case("abstract") || starts_ascii_ci(l, &["abstract.", "abstract:"]) { return true; }
        if is_toc_dot_leader_line(l) { toc_lines += 1; }
        if idx < 12 && starts_ascii_ci(l, &["by "]) && l.len() <= 80 && l.as_bytes().get(3).is_some_and(u8::is_ascii_uppercase) && !contains_any_ascii_ci(l, &[b"court", b"judge", b"justice"]) { has_byline = true; }
    }
    (toc_lines >= 2 || has_byline) && !has_court_heading_fast(opening, false)
}
fn suppress_scholarly_masthead_cites(text: &str, cites: &[ParsedCite], meta: &mut [CiteMeta], has_scholarly: bool) {
    let mut masthead_spans: Vec<&str> = Vec::new();
    let opening = char_prefix(text, 4000);
    let refs_pos = find_ascii_ci(opening, b"\nreferences\n").or_else(|| find_ascii_ci(opening, b"\nbibliography\n"));
    let allow_masthead = has_scholarly || contains_any_ascii_ci(opening, &[b"consultation paper", b"issues paper", b"provided by:", b"cite as ", b"chicago citation", b"harvard citation", b"apa citation", b"journal website", b"type of publication", b"urn:nbn:"]);
    for (c, m) in cites.iter().zip(meta.iter_mut()) {
        if m.dropped || m.note_idx.is_some() || !matches!(c.diagnostic_reason, "journal_grammar" | "colon_journal_grammar" | "article_grammar" | "online_grammar" | "book_grammar" | "report_grammar") { continue; }
        let (at, end, sp) = (c.span.start as usize, c.span.end as usize, c.span.slice(text));
        let ls = memchr::memrchr(b'\n', &text.as_bytes()[..at]).map_or(0, |nl| nl + 1);
        let le = memchr::memchr(b'\n', &text.as_bytes()[end..]).map_or(text.len(), |nl| end + nl);
        let cur_line = text[ls..le].trim();
        let line_pre = text[ls..at].trim();
        // Report / institutional contact URL lines anywhere outside notes
        if c.diagnostic_reason == "online_grammar" && contains_any_ascii_ci(cur_line, &[b"website www.", b"internet home page address:", b"journal website:"]) {
            mark_caption(m); if !masthead_spans.contains(&sp) { masthead_spans.push(sp); } continue;
        }
        // Explicit same-line self-cite anywhere in document (`Cite as 65 ATENEO L.J. 953 (2021).`, `URN:NBN:...`)
        let explicit_self_line = ends_ascii_ci(line_pre, &["cite as", "cite as:", "how to cite:", "suggested citation:", "recommended citation:"])
            || (contains_ascii_ci(cur_line, b"urn:nbn:") && !starts_ascii_ci(line_pre, &["see ", "cf."]));
        if explicit_self_line && refs_pos.is_none_or(|rp| at < rp) {
            mark_caption(m); if !masthead_spans.contains(&sp) { masthead_spans.push(sp); } continue;
        }
        if !allow_masthead { continue; }
        if at < 4000 && refs_pos.is_none_or(|rp| at < rp) {
            // Line-scoped + adjacent header lines (avoids swallowing external cites inside nearby prose/references)
            let prev_s = if ls > 1 { memchr::memrchr(b'\n', &text.as_bytes()[..ls - 1]).map_or(0, |nl| nl + 1) } else { 0 };
            let next_e = if le + 1 < text.len() { memchr::memchr(b'\n', &text.as_bytes()[le + 1..]).map_or(text.len(), |nl| le + 1 + nl) } else { le };
            let adj = &text[prev_s.max(window_start(text, at, 140))..next_e.min(window_end(text, end, 180))];
            let is_top_banner = at < 300 && matches!(c.diagnostic_reason, "article_grammar" | "journal_grammar" | "colon_journal_grammar") && !starts_ascii_ci(line_pre, &["see ", "cf.", "in "]) && contains_any_ascii_ci(cur_line, &[b"vol", b"issue", b"no.", b"journal", b"review", b"series", b"pp."]);
            let has_doi_masthead = has_scholarly && !starts_ascii_ci(line_pre, &["see ", "cf."]) && contains_any_ascii_ci(cur_line, &[b"doi.org/", b"doi:"]);
            if contains_any_ascii_ci(adj, MASTHEAD_CUES) || has_doi_masthead || is_top_banner || (at < 160 && contains_any_ascii_ci(adj, &[b"abstract", b"keywords", b"doi", b"consultation paper", b"issues paper"])) {
                mark_caption(m); if !masthead_spans.contains(&sp) { masthead_spans.push(sp); }
            }
        } else if masthead_spans.contains(&sp) { mark_caption(m); }
    }
}

#[inline] fn is_toc_dot_leader_line(line: &str) -> bool {
    let t = line.trim_end();
    if t.len() < 12 || !(t.contains("...") || t.contains('\u{2026}')) { return false; }
    let last = t.split_whitespace().next_back().unwrap_or("");
    !last.is_empty() && last.len() <= 5 && (last.bytes().all(|b| b.is_ascii_digit()) || last.bytes().all(|b| matches!(b | 0x20, b'i' | b'v' | b'x' | b'l')))
}
fn visit_docket_hashes_fast(s: &str, mut f: impl FnMut(u64) -> bool) {
    let (mut clean, mut clen, mut digits, mut prev_ws) = ([0u8; 128], 0usize, 0usize, true);
    for ch in s.chars().filter(|&c| c != '.') {
        let ch = if matches!(ch, '\u{2010}'..='\u{2015}') { '-' } else { ch };
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() || c == '-' { digits += usize::from(c.is_ascii_digit()); if clen < clean.len() { clean[clen] = c as u8; clen += 1; } prev_ws = false; }
        else if !prev_ws { if clen < clean.len() { clean[clen] = b' '; clen += 1; } prev_ws = true; }
    }
    let Some(clean_s) = (digits >= 2).then(|| std::str::from_utf8(&clean[..clen]).ok()).flatten() else { return };
    let (mut toks, mut ntoks) = ([""; 24], 0usize);
    for w in clean_s.split_whitespace().filter(|w| !matches!(*w, "no" | "nos" | "of" | "the" | "matter" | "case" | "file" | "suit" | "docket" | "record")) { if ntoks < toks.len() { toks[ntoks] = w; ntoks += 1; } }
    if ntoks == 0 { return; }
    let (pfx_toks, num_toks) = toks[..ntoks].split_at(toks[..ntoks].iter().position(|t| t.bytes().any(|b| b.is_ascii_digit())).unwrap_or(ntoks));
    fn strip_z(t: &str) -> &str { let z = t.trim_start_matches('0'); if z.is_empty() { "0" } else { z } }
    let push = |h: &mut u64, first: &mut bool, part: &[u8]| { if !*first { *h = fnv_byte(*h, b' '); } *first = false; for &b in part { *h = fnv_byte(*h, b); } };
    let (pfx_h, pfx_f) = pfx_toks.iter().fold((FNV_OFFSET, true), |(mut h, mut fl), &t| { push(&mut h, &mut fl, t.as_bytes()); (h, fl) });
    let (mut base_h, mut base_f) = (pfx_h, pfx_f);
    for &t in num_toks { push(&mut base_h, &mut base_f, if t.bytes().all(|b| b.is_ascii_digit()) { strip_z(t) } else { t }.as_bytes()); }
    if f(base_h) { return; }
    let Some(yr) = num_toks.last().copied().filter(|t| all_digits_le(t, 4) && t.len() == 4) else { return };
    let mid = &num_toks[..num_toks.len() - 1];
    let emit_pair = |part: &[u8], f: &mut dyn FnMut(u64) -> bool| { let (mut kh, mut kf) = (pfx_h, pfx_f); push(&mut kh, &mut kf, part); push(&mut kh, &mut kf, yr.as_bytes()); f(kh) };
    if let Some((Ok(lo), Ok(hi))) = (mid.len() == 1).then(|| mid[0].split_once('-')).flatten().map(|(a, b)| (a.parse::<u32>(), b.parse::<u32>())) {
        if hi > lo && hi - lo <= 16 {
            let mut nbuf = [0u8; 10];
            for mut n in lo..=hi {
                let mut pos = nbuf.len();
                while n > 0 || pos == nbuf.len() { pos -= 1; nbuf[pos] = b'0' + (n % 10) as u8; n /= 10; }
                if emit_pair(&nbuf[pos..], &mut f) { return; }
            }
        }
    } else if (2..=18).contains(&mid.len()) && mid.iter().all(|&t| t == "and" || t.bytes().all(|b| b.is_ascii_digit())) {
        for &t in mid.iter().filter(|&&t| t != "and") { if emit_pair(strip_z(t).as_bytes(), &mut f) { return; } }
    }
}
pub fn infer_document_header_year_fast(text: &str) -> Option<i32> {
    let (head, max_year, mut pos) = (char_prefix(text, 1500), crate::current_year() + 1, 0usize);
    let bytes = head.as_bytes();
    while let Some(rel) = memchr::memchr(b':', &bytes[pos..]) {
        let colon = pos + rel; pos = colon + 1;
        let pre = head[memchr::memrchr(b'\n', &bytes[..colon]).map_or(0, |nl| nl + 1)..colon].trim_end_matches([' ', '\t']);
        let cue_ok = ends_ascii_ci(pre, &["decided", "filed", "judgment date"]) || (ends_ascii_ci(pre, &["judgment", "decision", "order"]) && {
            let bn = pre[..pre.rfind([' ', '\t']).unwrap_or(0)].trim_end_matches([' ', '\t']);
            ends_ascii_ci(bn, &["of"]) && ends_ascii_ci(bn[..bn.len().saturating_sub(2)].trim_end_matches([' ', '\t']), &["date"])
        });
        if !cue_ok { continue; }
        let s = colon + 1 + head[colon + 1..].bytes().take_while(|&b| matches!(b, b' ' | b'\t')).count();
        let scan_e = memchr::memchr(b'\n', &bytes[s..]).map_or(bytes.len(), |nl| s + nl).min(s + 44);
        if let Some(y) = (s..scan_e.saturating_sub(3)).find_map(|i| (is_recent_year_bytes(bytes, i) && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) && (i + 4 == bytes.len() || !bytes[i + 4].is_ascii_alphanumeric())).then(|| head[i..i + 4].parse::<i32>().ok().filter(|&y| (1700..=max_year).contains(&y))).flatten()) { return Some(y); }
    }
    None
}
fn has_court_heading_fast(opening: &str, allow_trailing_dot: bool) -> bool {
    const SHORT_PFXS: &[&str] = &["in the ", "before the ", "the supreme court", "supreme court", "court of appeal", "court of session", "high court", "federal court", "district court", "superior court", "constitutional court", "mahkamah", "sheriffdom of", "industrial relations commission", "the high court", "court supreme court", "case type"];
    const SHORT_SUFS: &[&str] = &["court", "tribunal", "division", "registry", "commission", "authority", "review officer", "respondent", "appellant", "applicant", "plaintiff", "defendant"];
    const SHORT_CONTAINS: &[&[u8]] = &[b"federal court of", b"supreme court of", b"high court of", b"court of appeal", b"court of session", b"district registry", b"general division", b"appellate division", b"high court division", b"high court judicial review", b"vice-president"];
    const HEADING_PFXS: &[&str] = &["case name:", "case number:", "case number", "docket:", "dockets:", "docket number:", "file number:", "citation:", "official citation:", "neutral citation no", "between:", "coram:", "parties:", "judgment no.", "judgment no.:", "judgment no:", "judgment of the ", "decision of the ", "counsel for", "matter no", "opinion of advocate general", "opinion of mr advocate general", "opinion of ms advocate general", "in the matter between", "reference no:", "decision content", "decision on the communication", "decision on the complaint", "summary of the communication", "summary of the complaint", "(criminal appeal no", "(civil appeal no", "first section", "second section", "third section", "fourth section", "fifth section", "grand chamber", "en banc", "first division", "second division", "third division", "semakan kehakiman", "guaman ", "dalam mahkamah", "antara", "sheriffdom of ", "high court of justiciary"];
    const TOA_PFXS: &[&str] = &["table of authorities", "list of authorities", "index of authorities"];
    if starts_ascii_ci(opening.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(""), TOA_PFXS) { return false; }
    opening.lines().take(40).map(str::trim).any(|t| !t.is_empty() && t.len() <= 130 && !starts_ascii_ci(t, &["tab ", TOA_PFXS[0], TOA_PFXS[1]])
        && ((t.len() <= 105 && (allow_trailing_dot || !t.ends_with('.')) && (starts_ascii_ci(t, SHORT_PFXS) || ends_ascii_ci(t.trim_end_matches('.'), SHORT_SUFS) || contains_any_ascii_ci(t, SHORT_CONTAINS)))
            || contains_any_ascii_ci(t, &[b"neutral citation", b"mr. justice", b"mrs. justice", b"ms. justice", b"european court reports"]) || (contains_ascii_ci(t, b"court file") && (t.contains(':') || !t.ends_with('.')))
            || (t.eq_ignore_ascii_case("parties") && contains_ascii_ci(opening, b"parties\nin case ")) || starts_ascii_ci(t, HEADING_PFXS)
            || matches_ascii_ci(t, &["between", "case of", "appellant", "respondent", "defendant", "plaintiff", "petitioner", "applicant", "en banc"])))
}
#[inline] fn is_own_label_fast(s: &str) -> bool {
    let t = s.trim().trim_end_matches([':', '-', ' ']);
    if !(3..=64).contains(&t.len()) { return false; }
    if t.len() >= 16 && contains_any_ascii_ci(t, &[b"neutral citation", b"district registry"]) { return true; }
    let td = t.trim_end_matches(['.', ' ']);
    let exact = |x: &str, xd: &str| CAPTION_LABELS.iter().any(|&(lbl, f)| f & CL_OWN != 0 && (x.eq_ignore_ascii_case(lbl) || (f & CL_OWN_DOT != 0 && xd.eq_ignore_ascii_case(lbl))));
    if exact(t, td) { return true; }
    if let Some((_, tail)) = t.rsplit_once(':') {
        let tt = tail.trim();
        let ttd = tt.trim_end_matches(['.', ' ']);
        if (3..=36).contains(&tt.len()) && exact(tt, ttd) { return true; }
    }
    false
}
#[inline] fn is_other_case_lead(s: &str) -> bool { is_other_case_lead_opts(s, false) }
#[inline] fn is_other_case_lead_opts(s: &str, skip_num_lead: bool) -> bool {
    const CUES: &[&[u8]] = &[
        b"see ", b"see:", b"appeal from", b"appealed from", b"on appeal", b"en appel", b"supplementary reasons", b"corrigendum to", b"addendum to",
        b"cases cited", b"arising out of", b"arising from", b"impugned",
        b"from the judgment", b"from the order", b"against the judgment", b"against the order", b"against the decision", b"against decision",
        b"board of appeal", b"passed by", b"related case", b"related decision", b"appealed decision",
    ];
    let (t, b) = (s.trim_start(), s.trim_start().as_bytes());
    let num_lead = !skip_num_lead && b.first().is_some_and(u8::is_ascii_digit) && { let d = digit_run(&b[..b.len().min(3)]); b.get(d) == Some(&b'.') && b.get(d + 1).is_some_and(u8::is_ascii_whitespace) && t[d + 1..].trim_start().as_bytes().first().is_some_and(u8::is_ascii_uppercase) };
    let br_lead = b.first() == Some(&b'[') && {
        let d = digit_run(&b[1..b.len().min(5)]);
        d > 0 && !(d == 4 && is_year_bytes(&b[1..5])) && b.get(1 + d) == Some(&b']') && b.get(2 + d).is_some_and(u8::is_ascii_whitespace)
    };
    num_lead || br_lead || contains_any_ascii_ci(s, CUES)
}
#[inline] fn line_idx_of(ls: &[u32], cur: &mut usize, byte_off: usize) -> usize {
    if *cur < ls.len() && (ls[*cur] as usize) <= byte_off { while *cur + 1 < ls.len() && (ls[*cur + 1] as usize) <= byte_off { *cur += 1; } }
    else { *cur = ls.partition_point(|&l| (l as usize) <= byte_off).saturating_sub(1); }
    *cur
}
#[inline] fn has_ellipsis(s: &str) -> bool { s.contains("...") || s.contains('\u{2026}') }
#[inline] fn lead_is_row(lead: &str, max_len: usize, allow_alpha: bool) -> bool { lead.is_empty() || (lead.len() <= max_len && lead.bytes().all(|b| (if allow_alpha { b.is_ascii_alphanumeric() || b == b' ' } else { b.is_ascii_digit() }) || matches!(b, b'.' | b')' | b'-' | b'*'))) }
/// Shared zero-regex Table of Authorities / Cases Cited detector using pre-indexed `line_starts`.
fn find_authority_list_ranges<T>(text: &str, ls: &[u32], notes: &[NoteRange], items: &[T], info: impl Fn(usize, &T) -> (usize, usize, usize, bool)) -> Vec<std::ops::Range<usize>> {
    if items.is_empty() || ls.is_empty() { return Vec::new(); }
    let (mut lists, mut rs, mut re, mut rc, mut rt, mut prev_li, mut li_cur) = (Vec::new(), None::<usize>, 0usize, 0usize, true, usize::MAX, 0usize);
    let flush = |rs: &mut Option<usize>, re: usize, rc: usize, rt: bool, out: &mut Vec<std::ops::Range<usize>>| { if let Some(s) = rs.take() { if rc >= 5 || (rc >= 2 && rt) { out.push(s..re); } } };
    for (idx, item) in items.iter().enumerate() {
        let (_, cs, ce, eligible) = info(idx, item); if !eligible { continue; }
        let li = line_idx_of(ls, &mut li_cur, cs);
        let (lstart, lead) = (ls[li] as usize, text[ls[li] as usize..cs].trim());
        let is_row = lead_is_row(lead, 5, false);
        let tail = text.get(ce..scan_line_end(text, ls, li)).unwrap_or("").trim().trim_end_matches(['.', ';', ',']);
        let tagged = is_row && matches_ascii_ci(tail, &["cited", "considered", "followed", "applied", "distinguished", "referred to", "mentioned", "discussed", "overruled", "explained", "approved", "doubted"]);
        if is_row && (prev_li == usize::MAX || li <= prev_li + 2) {
            if rs.is_none() { rs = Some(lstart); rt = tagged; } else { rt &= tagged; }
            re = ce; if li != prev_li { rc += 1; } prev_li = li;
        } else { flush(&mut rs, re, rc, rt, &mut lists); rs = is_row.then_some(lstart); re = ce; rc = usize::from(is_row); rt = tagged; prev_li = if is_row { li } else { usize::MAX }; }
    }
    flush(&mut rs, re, rc, rt, &mut lists);
    let (bytes, mut next_ci) = (text.as_bytes(), 0usize);
    for (li, _) in ls.iter().enumerate() {
        let (s, e, _) = note_line_slice(text, ls, li);
        if s + 8 > e || (e - s > 48 && bytes[s] > b' ' && bytes[e - 1] > b' ') { continue; }
        while next_ci < items.len() && info(next_ci, &items[next_ci]).0 < s { next_ci += 1; }
        if next_ci >= items.len() { break; }
        if info(next_ci, &items[next_ci]).1 > e + 320 { continue; }
        let trimmed = text[s..e].trim();
        if !(8..=45).contains(&trimmed.len()) || !matches!(trimmed.as_bytes()[0] | 0x20, b'a' | b'c' | b'd' | b'j' | b'l' | b's' | b't' | b'i' | b'v' | b'x' | b'0'..=b'9') { continue; }
        let heading = trimmed.split_once(' ').filter(|(p, _)| p.len() <= 5 && p.bytes().all(|b| matches!(b.to_ascii_lowercase(), b'i' | b'v' | b'x' | b'l' | b'0'..=b'9'))).map_or(trimmed, |(_, r)| r.trim()).trim_end_matches([':', '.']);
        if !(8..=32).contains(&heading.len()) || has_ellipsis(trimmed) || note_index_at(notes, s).is_some()
            || !matches_ascii_ci(heading, &["acts cited", "authorities", "authorities cited", "autorit\u{00e9}s", "cases cited", "cases referred to", "cases considered", "doctrine", "jurisprudence", "list of authorities", "list of cases", "legislation cited", "l\u{00e9}gislation", "statutes cited", "statutes and regulations cited", "sources cited", "table of authorities", "treaties cited"]) { continue; }
        let mut stop_at = notes.iter().map(|n| n.start).filter(|&at| at >= e).min().unwrap_or(text.len());
        for (lk, &ks_u32) in ls.iter().enumerate().skip(li + 1) {
            let ks = ks_u32 as usize; if ks >= stop_at { break; }
            let kt = text[ks..scan_line_end(text, ls, lk)].trim();
            if (5..=70).contains(&kt.len()) && kt.bytes().filter(u8::is_ascii_alphabetic).count() >= 5 && kt.bytes().filter(u8::is_ascii_alphabetic).all(|b| b.is_ascii_uppercase())
                && !matches_ascii_ci(kt.trim_end_matches(':'), &["CASES", "STATUTES", "LEGISLATION", "RULES", "OTHER AUTHORITIES", "SECONDARY SOURCES", "TREATIES", "REGULATIONS", "TAB AUTHORITY", "AUTHORITY", "AUTHORITIES", "PRIMARY SOURCES", "CASES AND AUTHORITIES"]) { stop_at = ks; break; }
        }
        let (mut end, mut found, mut cli_cur) = (e, false, li);
        for (off, it) in items[next_ci..].iter().enumerate() {
            let (_, cs, ce, _) = info(next_ci + off, it);
            if cs >= stop_at || cs > end + 320 { break; }
            let cli = line_idx_of(ls, &mut cli_cur, cs);
            let (lead, line) = (text[ls[cli] as usize..cs].trim(), &text[ls[cli] as usize..scan_line_end(text, ls, cli)]);
            if !lead_is_row(lead, 8, true) || has_ellipsis(line) || line.contains('\t') { break; }
            found = true; end = end.max(ce.min(stop_at));
        }
        if found { lists.push(s..end); }
    }
    lists.sort_unstable_by_key(|r| r.start);
    lists.dedup_by(|next, prev| if next.start <= prev.end { prev.end = prev.end.max(next.end); true } else { false });
    lists
}

/// True when an undated legislation mention is immediately contrasted on the same line with a dated version (`", or the Companies Act 2006"`).
#[inline]
pub(crate) fn contrasts_with_dated_version(text: &str, end: usize, name: &str) -> bool {
    if !name.contains(' ') { return false; }
    let pl = text.get(end..window_end(text, end, 72)).unwrap_or("").trim_start_matches([' ', '\t', ',']);
    let line = pl.split('\n').next().unwrap_or(pl);
    starts_ascii_ci(line, &["or ", "as opposed to "]) && crate::text::has_year_bytes(line.as_bytes()) && contains_ascii_ci(line, name.as_bytes())
}

/// Fast zero-alloc Table of Authorities / Cases Cited detector using `scan.line_starts`.
pub fn tag_authority_lists_fast(scan: &DocScan<'_>, notes: &[NoteRange], cites: &[ParsedCite], meta: &mut [CiteMeta], skip_authority_lists: bool) {
    let lists = find_authority_list_ranges(scan.text, &scan.line_starts, notes, cites, |i, c| {
        let m = &meta[i]; (c.span.start as usize, c.full_span.start as usize, c.full_span.end as usize, !m.dropped && m.form == Form::Full && m.note_idx.is_none())
    });
    if lists.is_empty() { return; }
    for (c, m) in cites.iter().zip(meta.iter_mut()) {
        if find_range(&lists, c.span.start as usize, |r| (r.start, r.end)).is_some() { m.in_authority_list = true; if skip_authority_lists { m.dropped = true; } }
    }
}
/// Ordered, disjoint authority-list byte ranges for external `Citation` slices (replaces `legal-structure`).
pub(crate) fn authority_list_ranges_for_dtos(text: &str, citations: &[crate::Citation], notes: &[NoteRange]) -> Vec<std::ops::Range<usize>> {
    if citations.is_empty() { return Vec::new(); }
    let mut ls = Vec::with_capacity(64); ls.push(0u32);
    for nl in memchr::memchr_iter(b'\n', text.as_bytes()) { ls.push((nl + 1) as u32); }
    let mut sorted_notes: Vec<NoteRange> = Vec::new();
    let notes_ref = if notes.windows(2).all(|w| w[0].start <= w[1].start) { notes } else { sorted_notes.extend_from_slice(notes); sorted_notes.sort_unstable_by_key(|n| n.start); &sorted_notes };
    let mut sorted_cites: Vec<&crate::Citation> = citations.iter().collect();
    sorted_cites.sort_unstable_by_key(|c| c.core().start);
    find_authority_list_ranges(text, &ls, notes_ref, &sorted_cites, |_, c| (c.core().start, c.extent.start, c.extent.end, c.form == Form::Full && note_index_at(notes_ref, c.core().start).is_none()))
}
