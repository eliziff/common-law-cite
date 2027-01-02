//! Cut B Stage 3a: Zero-regex single-pass reference discovery & subsequent history linking.
//!
//! Operates directly on `&DocScan` + `&mut ParseOutput`, replacing `find/references.rs`,
//! `authority_table.rs`, `short_forms.rs`, `note_bare_locator_references`, and `metadata::attach`
//! subsequent-history linking without building per-document `AhoCorasick` automata or running regexes.

use crate::model::{Authority, NoteDirection, NoteRange, PinpointKind, SignalKind};
use crate::text::{
    ascii_lower_buf, char_prefix, contains_any_ascii_ci, contains_ascii_ci,
    in_word_list, is_instrument_trigger, is_roman_ascii, is_year_bytes, matches_ascii_ci,
    starts_ascii_ci, strip_prefix_ascii_ci, window_end, window_start,
};
use crate::v2::ir::{ByteSpan, CiteKind, ParsedCite, ParsedParen, ParsedPin, RefCite};
use crate::v2::lex::{tok_flags, DocScan, TokKind, Token};
pub(crate) use crate::v2::link::norm::{clean_party_ref, is_amendment_text};
use crate::v2::link::norm::{
    canonical_leg_noun, fold_word_hash, for_each_explicit_short_part, for_each_leg_acronyms,
    for_each_paren_leg_acronym, has_contrasting_leg_modifier, is_body_or_non_statute_acr,
    is_ordinal_word, note_index_at, strip_leg_title, FoldArena, FoldKey,
};
use crate::v2::link::parts::SourcePartSpan;
use crate::v2::parse::attach;
use crate::{Linking, Options, Tier};

/// Compact subsequent-history edge between two citations (`aff'd`, `rev'd`, `leave to appeal ref'd`, etc.).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryEdge { pub from: u32, pub to: u32, pub kind: SignalKind, pub span: ByteSpan }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AliasKind { ExplicitShort, InferredLeg, CaseName, PartShort }

/// Flat alias entry stored in `RefPassScratch::aliases` (chained per first-word hash, zero heap per entry).
#[derive(Clone, Copy, Debug)]
struct AliasEntry {
    pub next: u32, pub after_byte: u32, pub authority: Authority, pub kind: AliasKind, pub folded: FoldKey,
    /// Precomputed hash of word 1 (`0` for 1-word aliases) to skip >98% of multi-word bucket misses in 1 compare.
    pub second_word_hash: u64, pub word_count: u8, pub upper_only: bool, pub distinctive: bool,
}

impl AliasEntry {
    #[inline] fn new(after_byte: u32, authority: Authority, kind: AliasKind, folded: FoldKey, raw: &str, fold_arena: &FoldArena) -> Self {
        let mut w_it = fold_arena.as_str(folded).split(' ');
        let _w0 = w_it.next();
        let second_word_hash = w_it.next().map_or(0, fold_word_hash);
        let word_count = (if second_word_hash == 0 { 1 } else { 2 + w_it.count() }).min(u8::MAX as usize) as u8;
        let upper_only = word_count == 1 && raw.len() <= 8 && raw.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
        let distinctive = matches!(kind, AliasKind::ExplicitShort | AliasKind::PartShort) && ((word_count >= 2 && raw.len() >= 7) || (upper_only && raw.len() >= 3));
        Self { next: u32::MAX, after_byte, authority, kind, folded, second_word_hash, word_count, upper_only, distinctive }
    }
}

/// Reusable scratch allocations for `ref_pass` (cleared and reused across documents).
pub struct RefPassScratch {
    pub history: Vec<HistoryEdge>, aliases: Vec<AliasEntry>, head_by_first: crate::fx::FxMap<u64, u32>,
    /// 16,384-bit (2 KB, L1-resident) dual-bit Bloom filter keyed directly on first-word hash `fh`.
    first_word_bits: [u64; 256], taken: Vec<ByteSpan>, pending_taken: Vec<ByteSpan>,
    pending: Vec<ParsedCite>, leg_ends: Vec<u32>, inferred_seen: crate::fx::FxMap<u64, (u64, u16, u32)>, inferred_buf: Vec<AliasEntry>,
}
impl Default for RefPassScratch {
    fn default() -> Self {
        Self { history: Vec::new(), aliases: Vec::new(), head_by_first: crate::fx::FxMap::default(), first_word_bits: [0u64; 256], taken: Vec::new(), pending_taken: Vec::new(), pending: Vec::new(), leg_ends: Vec::new(), inferred_seen: crate::fx::FxMap::default(), inferred_buf: Vec::new() }
    }
}

#[inline(always)] fn bloom_bits(fh: u64) -> (usize, u64, usize, u64) {
    let (b1, b2) = ((fh & 16383) as usize, (fh.rotate_right(17) & 16383) as usize);
    (b1 >> 6, 1u64 << (b1 & 63), b2 >> 6, 1u64 << (b2 & 63))
}
#[inline] fn push_alias_bucket_into(bits: &mut [u64; 256], head_by_first: &mut crate::fx::FxMap<u64, u32>, aliases: &mut Vec<AliasEntry>, fh: u64, mut entry: AliasEntry) {
    let (w1, m1, w2, m2) = bloom_bits(fh);
    bits[w1] |= m1; bits[w2] |= m2;
    entry.next = head_by_first.get(&fh).copied().unwrap_or(u32::MAX);
    head_by_first.insert(fh, aliases.len() as u32);
    aliases.push(entry);
}
impl RefPassScratch {
    pub fn clear(&mut self) {
        self.history.clear(); self.aliases.clear(); crate::v2::link::clear_fx_map(&mut self.head_by_first);
        self.first_word_bits.fill(0); self.taken.clear(); self.pending_taken.clear(); self.pending.clear();
        self.leg_ends.clear(); crate::v2::link::clear_fx_map(&mut self.inferred_seen); self.inferred_buf.clear();
    }
    #[inline(always)] fn may_have_first_hash(&self, fh: u64) -> bool { let (w1, m1, w2, m2) = bloom_bits(fh); (self.first_word_bits[w1] & m1) != 0 && (self.first_word_bits[w2] & m2) != 0 }
    #[inline] fn push_alias_bucket(&mut self, fh: u64, entry: AliasEntry) { push_alias_bucket_into(&mut self.first_word_bits, &mut self.head_by_first, &mut self.aliases, fh, entry); }
}

/// Borrowed mutable arenas bundled to keep internal emitter signatures compact.
struct Arenas<'a> { pins: &'a mut Vec<ParsedPin>, parens: &'a mut Vec<ParsedParen>, rs: &'a mut RefPassScratch }
/// Immutable inputs for the single-pass alias/generic reference token scan.
struct ScanCtx<'a, 't> {
    scan: &'a DocScan<'t>, options: &'a Options, linking: &'a Linking,
    has_any_leg: bool, first_leg_byte: u32, cap_hashes: &'a [u64], cap_flags: &'a [u32], fold_arena: &'a FoldArena,
}
/// Mutable output buffers for bare provision discovery.
struct BareOut<'a> { taken: &'a [ByteSpan], pins: &'a mut Vec<ParsedPin>, pending: &'a mut Vec<ParsedCite> }
#[derive(Clone, Copy)]
struct Win { floor: usize, limit: usize, last_end: u32 }
impl Win { #[inline] fn at(scan: &DocScan<'_>, taken: &[ByteSpan], tc: usize, last_end: u32, sp: ByteSpan, tail_max: usize) -> Self { Self { floor: TakenSet::prev_end_near(taken, tc, sp.start).max(last_end as usize), limit: TakenSet::next_start_near(taken, tc, sp.end, (sp.end as usize + tail_max).min(scan.text.len())), last_end } } }
#[inline(always)] fn advance_taken(taken: &[ByteSpan], cursor: &mut usize, pos: u32) { while *cursor < taken.len() && taken[*cursor].end <= pos { *cursor += 1; } }
#[inline(always)] fn tok_word_nonl(scan: &DocScan<'_>, ti: usize, f: impl FnOnce(Token, &str) -> bool) -> bool { scan.tokens.get(ti).is_some_and(|&t| t.kind == TokKind::Word && !t.has(tok_flags::NEWLINE_BEFORE) && f(t, t.slice(scan.text))) }
#[inline(always)] fn cite_min_start(c: &ParsedCite) -> u32 { c.full_span.start.min(c.span.start) }
#[inline(always)] fn is_sub_tok(t: Token, text: &str) -> bool { t.kind == TokKind::Word && t.len == 3 && t.slice(text).eq_ignore_ascii_case("sub") }
#[inline(always)] fn is_glued_dash_word(toks: &[Token], p: usize) -> bool { toks.get(p).is_some_and(|t| t.kind == TokKind::Dash && !t.has(tok_flags::SPACE_BEFORE)) && toks.get(p + 1).is_some_and(|x| x.kind == TokKind::Word && !x.has(tok_flags::SPACE_BEFORE)) }
#[inline] fn cite_span(c: &ParsedCite) -> ByteSpan { ByteSpan { start: c.signal.map_or(c.full_span.start, |sig| sig.start.min(c.full_span.start)), end: c.full_span.end } }
const PRE_PREPS: &[&str] = &["of", "to", "under", "in", "de", "du", "des"];
const COURT_CTX_WORDS: &[&str] = &["jurisprudence", "judgment", "judgments", "decision", "decisions"];

#[inline] fn left_hyphen_or_slash(text: &str, byte_off: u32) -> bool { byte_off > 0 && matches!(text.as_bytes()[byte_off as usize - 1], b'-' | b'/') }
fn for_each_note(scan: &DocScan<'_>, notes: &[NoteRange], taken: &mut Vec<ByteSpan>, pending_taken: &mut Vec<ByteSpan>, mut f: impl FnMut(usize, usize, &[ByteSpan], &mut Vec<ByteSpan>)) {
    pending_taken.clear();
    for note in notes {
        let (ns, ne) = (note.start.min(scan.text.len()), note.end.min(scan.text.len()));
        if ns < ne { f(ns, ne, taken, pending_taken); }
    }
    TakenSet::flush_pending(taken, pending_taken);
}
/// Run subsequent history detection, `note_at_ibids`, alias/case-name/legislation reference discovery,
/// and bare note provision discovery directly over `&DocScan` + `&mut Scratch`.
pub(crate) fn run_ref_pass(scan: &DocScan<'_>, options: &Options, explicit_notes: Option<&[NoteRange]>, linking: &Linking, full_only: bool, sc: &mut super::Scratch) {
    let (notes, parts, out, fold_arena, scratch) = (explicit_notes.unwrap_or(&sc.inferred_notes), sc.parts.as_slice(), &mut sc.parsed, &mut sc.fold_arena, &mut sc.ref_scratch);
    scratch.clear();
    if full_only { detect_history_and_amendments(scan, &out.cites, scratch); return; }
    if out.cites.len() >= 2 { fix_explicit_short_history_and_amendments(scan, &mut out.cites); }
    TakenSet::rebuild(&out.cites, &mut scratch.taken);
    if !notes.is_empty() { find_note_at_ibids(scan, notes, &mut out.pins, &mut scratch.taken, &mut scratch.pending_taken, &mut scratch.pending); }
    build_alias_index(scan, notes, parts, &out.cites, options, fold_arena, scratch);
    let mut first_leg_byte = u32::MAX;
    for c in &out.cites { if c.kind.authority().is_legislation() && !matches!(c.kind, CiteKind::Ref(_)) { first_leg_byte = first_leg_byte.min(c.full_span.end); scratch.leg_ends.push(c.full_span.end); } }
    scratch.leg_ends.sort_unstable();
    crate::v2::parse::ensure_cap_tags(scan, out);
    scan_alias_and_generic_refs(&ScanCtx { scan, options, linking, has_any_leg: !scratch.leg_ends.is_empty(), first_leg_byte, cap_hashes: &out.cap_hashes, cap_flags: &out.cap_flags, fold_arena }, &mut Arenas { pins: &mut out.pins, parens: &mut out.parens, rs: scratch });
    if options.detection_tier != Tier::Safest {
        if !scratch.pending.is_empty() {
            let mut added_leg = false;
            for p in &scratch.pending {
                scratch.taken.push(cite_span(p));
                if matches!(p.kind, CiteKind::Ref(RefCite::PreOfNamed { authority }) if authority.is_legislation()) { first_leg_byte = first_leg_byte.min(p.full_span.end); scratch.leg_ends.push(p.full_span.end); added_leg = true; }
            }
            if added_leg { scratch.leg_ends.sort_unstable(); }
            TakenSet::sort_and_merge(&mut scratch.taken);
        }
        if !notes.is_empty() { find_note_bare_locators(scan, notes, &mut out.pins, &mut scratch.taken, &mut scratch.pending_taken, &mut scratch.pending); }
        if !scratch.leg_ends.is_empty() && first_leg_byte < scan.text.len() as u32 && !options.eyecite_compat { find_body_bare_provisions(scan, first_leg_byte as usize, notes, &scratch.leg_ends, &mut out.pins, &scratch.taken, &mut scratch.pending); }
    }
    if !scratch.pending.is_empty() { out.cites.append(&mut scratch.pending); out.cites.sort_by_key(|c| (c.span.start, c.span.end)); }
    if !out.cites.is_empty() { detect_history_and_amendments(scan, &out.cites, scratch); }
}

struct TakenSet;
impl TakenSet {
    fn rebuild(cites: &[ParsedCite], taken: &mut Vec<ByteSpan>) { taken.clear(); taken.reserve(cites.len()); for c in cites { taken.push(cite_span(c)); if let Some(es) = c.explicit_short.filter(|es| es.end > c.full_span.end) { taken.push(es); } } Self::sort_and_merge(taken); }
    #[inline(always)] fn sort_and_merge(taken: &mut Vec<ByteSpan>) { attach::merge_sorted_spans(taken); }
    fn flush_pending(taken: &mut Vec<ByteSpan>, pending_taken: &mut Vec<ByteSpan>) { if !pending_taken.is_empty() { taken.extend_from_slice(pending_taken); pending_taken.clear(); Self::sort_and_merge(taken); } }
    #[inline] fn overlaps(taken: &[ByteSpan], span: ByteSpan) -> bool { let i = taken.partition_point(|s| s.start < span.end); i > 0 && taken[i - 1].end > span.start }
    #[inline] fn prev_end(taken: &[ByteSpan], byte_off: u32) -> usize { taken.get(taken.partition_point(|s| s.end <= byte_off).wrapping_sub(1)).map_or(0, |s| s.end as usize) }
    #[inline] fn next_start(taken: &[ByteSpan], byte_off: u32, max_end: usize) -> usize { taken.get(taken.partition_point(|s| s.start < byte_off)).map_or(max_end, |s| (s.start as usize).min(max_end)) }
    #[inline(always)] fn prev_end_near(taken: &[ByteSpan], mut i: usize, byte_off: u32) -> usize {
        i = i.min(taken.len()); while i < taken.len() && taken[i].end <= byte_off { i += 1; } while i > 0 && taken[i - 1].end > byte_off { i -= 1; }
        if i > 0 { taken[i - 1].end as usize } else { 0 }
    }
    #[inline(always)] fn next_start_near(taken: &[ByteSpan], mut i: usize, byte_off: u32, max_end: usize) -> usize {
        i = i.min(taken.len()); while i < taken.len() && taken[i].start < byte_off { i += 1; }
        taken.get(i).map_or(max_end, |s| (s.start as usize).min(max_end))
    }
}

#[inline] fn emit_ref_cite(pending: &mut Vec<ParsedCite>, span: ByteSpan, kind: CiteKind, pins_start: usize, pins_len: usize, pin_cite_span: Option<ByteSpan>, diagnostic_reason: &'static str) {
    pending.push(ParsedCite { span, full_span: span, style: None, signal: None, kind, year_num: None, pins_start: pins_start as u32, pins_len: pins_len.min(u16::MAX as usize) as u16, pin_cite_span, parens_start: 0, parens_len: 0, explicit_short: None, url_span: None, diagnostic_reason });
}
#[inline] fn commit_cand(scan: &DocScan<'_>, mut cand: ParsedCite, min_floor: usize, rs: &mut RefPassScratch) -> u32 {
    cand.signal = attach::find_leading_signal(scan, pre_locator_floor(scan, min_floor, cand.full_span.start as usize), cand.full_span.start as usize);
    let end = cand.full_span.end; rs.pending.push(cand); end
}
struct PreSpec { target_ti: usize, style: ByteSpan, eff_end: usize, allow_direct: bool, ref_kind: RefCite, year_num: Option<i32>, reason: &'static str, short_limit: Option<usize> }
fn try_emit_pre_of_named(scan: &DocScan<'_>, win: Win, spec: PreSpec, a: &mut Arenas<'_>) -> Option<u32> {
    let (floor, pm) = (pre_locator_floor(scan, win.floor, scan.tokens[spec.target_ti].start as usize), a.pins.len());
    let Some((pre_sp, pin_sp)) = parse_pre_locator_before(scan, floor, spec.target_ti, spec.allow_direct, a.pins) else { a.pins.truncate(pm); return None; };
    let written = ByteSpan::new(pre_sp.start as usize, spec.eff_end);
    if written.start < win.last_end || TakenSet::overlaps(&a.rs.taken, written) { a.pins.truncate(pm); return None; }
    let mut cand = ParsedCite::new(written, CiteKind::Ref(spec.ref_kind), spec.year_num, spec.reason);
    cand.style = Some(spec.style); cand.signal = attach::find_leading_signal(scan, floor, written.start as usize);
    cand.pins_start = pm as u32; cand.pins_len = (a.pins.len() - pm).min(u16::MAX as usize) as u16; cand.pin_cite_span = Some(pin_sp);
    if let Some(lim) = spec.short_limit { attach::try_attach_explicit_short_only(scan, &mut cand, lim); }
    let end = cand.full_span.end; a.rs.pending.push(cand); Some(end)
}
/// Shared tail-pin candidate builder/committer for generic, alias, and anchored-acronym references.
#[inline] fn attach_and_maybe_commit(scan: &DocScan<'_>, sp: (ByteSpan, ByteSpan), meta: (CiteKind, Option<i32>, &'static str), tail: (usize, bool), win: Win, a: &mut Arenas<'_>, accept: impl FnOnce(bool, &[ParsedPin]) -> bool) -> Option<u32> {
    let (pm, prm) = (a.pins.len(), a.parens.len());
    let mut cand = ParsedCite::new(sp.0, meta.0, meta.1, meta.2);
    cand.style = Some(sp.1); cand.pins_start = pm as u32; cand.parens_start = prm as u32;
    if tail.0 == usize::MAX || can_have_tail_tok(scan, tail.0, win.limit, tail.1) { attach::attach_one_tail(scan, &mut cand, win.limit, a.pins, a.parens); }
    if accept(cand.pins_len > 0, &a.pins[pm..]) && cand.full_span.start >= win.last_end && !TakenSet::overlaps(&a.rs.taken, cand.full_span) { return Some(commit_cand(scan, cand, win.floor, a.rs)); }
    a.pins.truncate(pm); a.parens.truncate(prm); None
}

// -- 1. Subsequent History & Amendment Detection --

enum PairHistory { None, AmendTheft, Edge { gap_s: usize, rel_s: usize, rel_e: usize, kind: SignalKind } }

fn scan_history_pair(text: &str, a: &ParsedCite, b: &ParsedCite) -> PairHistory {
    let b_start = cite_min_start(b);
    let gap_s = if a.full_span.end <= b_start { a.full_span.end as usize }
        else if a.span.end <= b_start && a.kind.authority() == Authority::Case && b.kind.authority() == Authority::Case { a.span.end as usize }
        else { return PairHistory::None; };
    let gap_e = b_start as usize;
    if gap_e <= gap_s || gap_e - gap_s > 640 { return PairHistory::None; }
    let gap = &text[gap_s..gap_e];
    if gap.contains("\n\n") { return PairHistory::None; }
    if !gap.contains(';') && gap.len() <= 180 && a.kind.authority().is_legislation() && b.kind.authority().is_legislation() && contains_any_ascii_ci(gap, &[b"amended by", b"modifi"]) {
        return if !is_amendment_text(a.style.unwrap_or(a.span).slice(text)) { PairHistory::AmendTheft } else { PairHistory::None };
    }
    let bare = |c: &ParsedCite| matches!(c.kind, CiteKind::Ref(RefCite::BareProvision | RefCite::BareLocator));
    if bare(a) || bare(b) || (gap.contains(';') && !gap.trim_start().starts_with([';', '('])) { return PairHistory::None; }
    let tail_base = if gap.len() > 160 { window_start(gap, gap.len(), 160) } else { 0 };
    let Some((kind, rel_s, rel_e)) = find_history_cue_in_slice(&gap[tail_base..], true).map(|(k, s, e)| (k, tail_base + s, tail_base + e))
        .or_else(|| (tail_base > 0).then(|| find_history_cue_in_slice(&gap[..window_end(gap, 0, 160)], false)).flatten()) else { return PairHistory::None };
    let (rest, non_t) = (&gap[rel_e..], b.signal.is_some() || matches!(b.kind, CiteKind::Ref(RefCite::ShortReporter { .. } | RefCite::Ibid)));
    if !non_t && !rest.starts_with(". ") && !rest.starts_with(".\n") && !rest.starts_with(".\r") && (gap.len() <= 180 || (!rest.contains(". ") && !rest.contains(';'))) { PairHistory::Edge { gap_s, rel_s, rel_e, kind } } else { PairHistory::None }
}
fn fix_explicit_short_history_and_amendments(scan: &DocScan<'_>, cites: &mut [ParsedCite]) {
    let shares_word = |a: &str, b: &str| a.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 2)
        .any(|aw| b.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 2).any(|bw| crate::text::fold_eq(aw, bw)));
    for i in (0..cites.len().saturating_sub(1)).rev() {
        let Some(es) = cites[i + 1].explicit_short else { continue };
        match scan_history_pair(scan.text, &cites[i], &cites[i + 1]) {
            PairHistory::AmendTheft => cites[i + 1].explicit_short = None,
            PairHistory::Edge { .. } if cites[i].explicit_short.is_none() && cites[i + 1].style.is_none_or(|st| !shares_word(es.slice(scan.text), st.slice(scan.text))) => {
                cites[i].explicit_short = cites[i + 1].explicit_short.take();
                let (fs, fe, es_s) = (cites[i + 1].full_span.start as usize, cites[i + 1].full_span.end as usize, es.start as usize);
                if es_s > fs && es_s <= fe {
                    if let Some(open) = scan.text[fs..es_s].rfind(['[', '(']) {
                        let trimmed = scan.text[fs..fs + open].trim_end();
                        if !trimmed.is_empty() { cites[i + 1].full_span.end = (fs + trimmed.len()) as u32; }
                    }
                }
            }
            _ => {}
        }
    }
}
fn detect_history_and_amendments(scan: &DocScan<'_>, cites: &[ParsedCite], scratch: &mut RefPassScratch) {
    const OUTCOME_CUES: &[&[u8]] = &[b"refus", b"ref'd", "ref\u{2019}d".as_bytes(), b"denied", b"den.", b"dismiss", b"grant", b"allow", b"accord", b"rejet", b"overrul", b"quash", b"abandon", b"vacat", b"remand"];
    for (i, a) in cites.iter().enumerate() {
        if i + 1 < cites.len() {
            if let PairHistory::Edge { gap_s, rel_s, rel_e, kind } = scan_history_pair(scan.text, a, &cites[i + 1]) {
                scratch.history.push(HistoryEdge { from: i as u32, to: (i + 1) as u32, kind, span: ByteSpan::new(gap_s + rel_s, gap_s + rel_e) }); continue;
            }
        }
        if a.kind.authority() == Authority::Case || matches!(a.kind, CiteKind::Ref(RefCite::Supra { .. } | RefCite::CaseName)) {
            let (ts, lim) = (a.full_span.end as usize, cites.get(i + 1).map_or(scan.text.len(), |b| cite_min_start(b) as usize).min(window_end(scan.text, a.full_span.end as usize, 160)));
            if ts < lim {
                let raw = &scan.text[ts..lim]; let seg = &raw[..raw.find("\n\n").unwrap_or(raw.len())];
                if let Some((kind, rs, re)) = find_history_cue_in_slice(seg, false) {
                    if (rs <= 4 && seg[..rs].bytes().all(|b| b.is_ascii_whitespace() || matches!(b, b',' | b';' | b'('))) || contains_any_ascii_ci(&seg[rs..re], OUTCOME_CUES) { scratch.history.push(HistoryEdge { from: i as u32, to: u32::MAX, kind, span: ByteSpan::new(ts + rs, ts + re) }); }
                }
            }
        }
    }
}

fn find_history_cue_in_slice(slice: &str, has_target: bool) -> Option<(SignalKind, usize, usize)> {
    let fb = slice.trim_start().as_bytes().first().copied().unwrap_or(0);
    let is_s = matches!(fb | 0x20, b'a' | b'c' | b'd' | b'f' | b'i' | b'l' | b'm' | b'o' | b'p' | b'q' | b'r' | b's' | b'u' | b'v' | b'w');
    if !matches!(fb, b',' | b';' | b'(' | b')' | b'[') && !is_s && !slice.bytes().any(|b| matches!(b, b',' | b';' | b'(' | b')' | b'[')) { return None; }
    match_history_phrase_at(slice, 0, has_target).or_else(|| slice.bytes().enumerate().find_map(|(i, b)| (matches!(b, b',' | b';' | b'(' | b')' | b'[') && i + 1 < slice.len()).then(|| match_history_phrase_at(slice, i + 1, has_target)).flatten()))
}

use SignalKind as S;
const HIST_A: &[(&str, S)] = &[("application for leave to appeal refused", S::Other), ("application for leave to appeal dismissed", S::Other), ("application for leave to appeal granted", S::Other), ("application for leave to appeal", S::Other), ("application for special leave refused", S::Other), ("application for special leave", S::Other), ("autorisation de pourvoi", S::Other), ("autorisation d'appel", S::Other), ("appeal dismissed", S::Affirming), ("appeal allowed", S::Reversing), ("appeal quashed", S::Reversing), ("appeal abandoned", S::Other), ("appel rejet\u{00e9}", S::Reversing), ("aff'd.", S::Affirming), ("affd.", S::Affirming), ("aff'd", S::Affirming), ("affd", S::Affirming), ("affirmed", S::Affirming), ("aff'g.", S::Affirming), ("aff'g", S::Affirming), ("affirming", S::Affirming), ("approved", S::Affirming), ("abrogated", S::Reversing), ("abrogating", S::Reversing)];
const HIST_C: &[(&str, S)] = &[("certiorari denied", S::Other), ("certiorari granted", S::Other), ("certiorari dismissed", S::Other), ("cert. dismissed", S::Other), ("cert dismissed", S::Other), ("cert. denied", S::Other), ("cert denied", S::Other), ("cert. den.", S::Other), ("cert. granted", S::Other), ("cert granted", S::Other), ("confirmed", S::Affirming), ("conf.", S::Affirming), ("confirm\u{00e9}e", S::Affirming), ("confirm\u{00e9}s", S::Affirming), ("confirm\u{00e9}", S::Affirming), ("confirme", S::Affirming)];
const HIST_L: &[(&str, S)] = &[("leave to appeal to scc refused", S::Other), ("leave to appeal to s.c.c. refused", S::Other), ("leave to appeal s.c.c. ref'd", S::Other), ("leave to appeal scc ref'd", S::Other), ("leave to appeal refused", S::Other), ("leave to appeal ref'd", S::Other), ("leave to appeal denied", S::Other), ("leave to appeal dismissed", S::Other), ("leave to appeal granted", S::Other), ("leave to appeal allowed", S::Other), ("leave to appeal", S::Other), ("leave ref'd", S::Other), ("leave refused", S::Other), ("leave denied", S::Other), ("leave dismissed", S::Other), ("leave granted", S::Other), ("leave allowed", S::Other)];
const HIST_R: &[(&str, S)] = &[("rehearing granted", S::Other), ("reh'g granted", S::Other), ("rehearing denied", S::Other), ("reh'g denied", S::Other), ("rev'd.", S::Reversing), ("revd.", S::Reversing), ("rev'd", S::Reversing), ("revd", S::Reversing), ("reversed", S::Reversing), ("rev'g.", S::Reversing), ("rev'g", S::Reversing), ("reversing", S::Reversing), ("remanded", S::Reversing), ("remanding", S::Reversing)];
const HIST_QUALIFIERS: &[&str] = &["on other grounds", "on appeal from", "on appeal", "in part", "with reasons", "without reasons", "sub nom.", "sub nom", "refused", "ref'd", "denied", "dismissed", "granted", "allowed", "refus\u{00e9}e", "refusee", "accord\u{00e9}e", "accordee", "rejet\u{00e9}e", "rejetee"];
const BARE_SOLO_BLOCK: &[&str] = &["chapter", "chapters", "appendix", "annex", "annexes", "item", "items", "part", "parts", "pt", "pts", "division", "divisions", "para", "paras", "paragraph", "paragraphs"];

#[inline] fn match_cue(hay: &str, cue: &str) -> Option<usize> {
    let (hb, cb, mut hi, mut ci) = (hay.as_bytes(), cue.as_bytes(), 0usize, 0usize);
    while ci < cb.len() {
        let c = cb[ci];
        if c == b'\'' {
            if hb.get(hi) == Some(&b'\'') { hi += 1; } else if hb.get(hi..hi + 3) == Some(&[0xE2, 0x80, 0x99]) { hi += 3; } else { return None; }
        } else if hb.get(hi).is_some_and(|&h| if c.is_ascii() { h.eq_ignore_ascii_case(&c) } else { h == c }) { hi += 1; } else { return None; }
        ci += 1;
    }
    (cue.ends_with('.') || hb.get(hi).is_none_or(|&b| !b.is_ascii_alphabetic())).then_some(hi)
}

fn match_history_phrase_at(gap: &str, start_off: usize, has_target: bool) -> Option<(SignalKind, usize, usize)> {
    let rest = &gap[start_off..];
    let lead = start_off + rest.len() - rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | '[' | ']')).len();
    let s = &gap[lead..];
    if s.len() < 2 { return None; }
    let cues: &[(&str, S)] = match (s.as_bytes()[0] | 0x20, s.as_bytes()[1] | 0x20) {
        (b'a', b'p' | b'u' | b'f' | b'b') => HIST_A, (b'c', b'e' | b'o') => HIST_C, (b'l', b'e') => HIST_L, (b'r', b'e') => HIST_R,
        (b'd', b'i') => &[("disapproved", S::Distinguishing), ("distinguished", S::Distinguishing), ("distinguishing", S::Distinguishing)],
        (b'f', b'o') => &[("followed", S::Affirming)], (b'q', b'u') => &[("quashed", S::Reversing)], (b'u', b'p') => &[("upheld", S::Affirming), ("upholding", S::Affirming)],
        (b'i', b'n') => &[("inf.", S::Reversing), ("infirm\u{00e9}e", S::Reversing), ("infirm\u{00e9}s", S::Reversing), ("infirm\u{00e9}", S::Reversing), ("infirme", S::Reversing)], (b'm', b'o') => &[("mod'd.", S::Other), ("mod'd", S::Other), ("modified", S::Other), ("modifi\u{00e9}e", S::Other), ("modifi\u{00e9}s", S::Other), ("modifi\u{00e9}", S::Other), ("modifie", S::Other)],
        (b'o', b'v' | b'n') => &[("overturned", S::Reversing), ("over-ruled", S::Overruling), ("overruled", S::Overruling), ("overruling", S::Overruling), ("on appeal from", S::Other), ("on appeal", S::Other)],
        (b'p', b'e') => &[("permission to appeal refused", S::Other), ("permission to appeal granted", S::Other), ("permission to appeal", S::Other), ("pet. denied", S::Other)],
        (b's', b'p' | b'e' | b'u') => &[("special leave refused", S::Other), ("special leave granted", S::Other), ("special leave", S::Other), ("setting aside", S::Reversing), ("set aside", S::Reversing), ("superseded", S::Reversing), ("superseding", S::Reversing), ("sub nom.", S::Other), ("sub nom", S::Other)],
        (b'v', b'a') => &[("vacated", S::Reversing), ("vacating", S::Reversing), ("var'd.", S::Other), ("var'd", S::Other), ("var'g.", S::Other), ("var'g", S::Other), ("varied", S::Other), ("varying", S::Other)],
        (b'w', b'r') => &[("writ of certiorari denied", S::Other), ("writ of certiorari granted", S::Other), ("writ of certiorari dismissed", S::Other)],
        _ => return None,
    };
    let (kind, mut rel_e) = cues.iter().find_map(|&(cue, k)| match_cue(s, cue).map(|l| (k, l)))?;
    for _ in 0..3 {
        let tail = &s[rel_e..]; let ws = tail.len() - tail.trim_start().len(); let tr = &tail[ws..];
        if let Some(qlen) = HIST_QUALIFIERS.iter().find_map(|&q| match_cue(tr, q)) { rel_e += ws + qlen; continue; }
        if starts_ascii_ci(tr, &["to "]) || tr.starts_with("\u{00e0} ") {
            let lim = &tr[..window_end(tr, 0, tr.len().min(64))];
            if let Some(end_w) = lim.char_indices().find_map(|(off, _)| HIST_QUALIFIERS[8..].iter().find_map(|&w| match_cue(&lim[off..], w)).map(|l| off + l)).filter(|&e| !tr[..e].contains([';', '\n'])) { rel_e += ws + end_w; continue; }
        }
        if let Some(cl) = tr.starts_with('(').then(|| tr.find(')')).flatten().filter(|&cl| cl > 1 && cl <= 24 && !tr[1..cl].contains([';', '\n']) && !tr[1..cl].bytes().any(|b| b.is_ascii_digit())) { rel_e += ws + cl + 1; continue; }
        if has_target { if let Some(plen) = ["in", "by", "par"].iter().find_map(|&p| match_cue(tr, p)) { let rem = tr[plen..].trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ':')); if rem.is_empty() || (!rem.contains(';') && rem.len() <= 80 && rem.as_bytes()[0].is_ascii_uppercase()) { rel_e += ws + plen; break; } } }
        break;
    }
    Some((kind, lead, lead + rel_e))
}

// -- 2. Note-initial `At [148]` / `At 473–474` Ibids --

fn find_note_at_ibids(scan: &DocScan<'_>, notes: &[NoteRange], pins_arena: &mut Vec<ParsedPin>, taken: &mut Vec<ByteSpan>, pending_taken: &mut Vec<ByteSpan>, pending: &mut Vec<ParsedCite>) {
    let toks = &scan.tokens;
    for_each_note(scan, notes, taken, pending_taken, |ns, ne, taken, pt| {
        let (mut ti, end_ti) = (scan.tok_at_or_after(ns), scan.tok_at_or_after(ne));
        if ti < end_ti && toks[ti].kind == TokKind::Number && toks[ti].len <= 4 && !TakenSet::overlaps(taken, toks[ti].span()) { ti = skip_glued_dot(scan, ti + 1).min(end_ti); }
        let (mut at_sent, mut last_end) = (true, 0u32);
        while ti < end_ti {
            if at_sent && scan.is_word_ci(ti, "at") && toks[ti].start >= last_end && !TakenSet::overlaps(taken, toks[ti].span()) {
                let (at_s, pm) = (toks[ti].start, pins_arena.len());
                if let Some((next_t, end_b, pin_sp)) = attach::try_consume_pinpoint_group(scan, ti, TakenSet::next_start(taken, at_s, ne), attach::PinGroupOpts { allow_bare_page: true, ..attach::PinGroupOpts::PLAIN }, pins_arena) {
                    let after_ok = toks.get(next_t).is_none_or(|nt| (nt.start as usize) >= ne || matches!(nt.kind, TokKind::Dot | TokKind::Semi | TokKind::LParen | TokKind::LBracket | TokKind::Colon) || nt.has(tok_flags::NEWLINE_BEFORE)
                        || (nt.kind == TokKind::Word && matches_ascii_ci(nt.slice(scan.text), &["per", "coram", "at", "see", "cf"]))
                        || (nt.kind == TokKind::Comma && toks.get(next_t + 1).is_none_or(|n2| (n2.start as usize) >= ne || matches!(n2.kind, TokKind::LParen | TokKind::LBracket) || (n2.kind == TokKind::Word && matches_ascii_ci(n2.slice(scan.text), &["per", "coram", "at", "para", "paras", "p", "pp", "s", "ss", "art", "fn", "n"])))));
                    let sp = ByteSpan::new(at_s as usize, end_b);
                    if after_ok && !TakenSet::overlaps(taken, sp) && pins_arena.len() > pm {
                        pt.push(sp); last_end = sp.end;
                        emit_ref_cite(pending, sp, CiteKind::Ref(RefCite::Ibid), pm, pins_arena.len() - pm, Some(pin_sp), "note_at_ibid");
                        ti = next_t; at_sent = false; continue;
                    }
                    pins_arena.truncate(pm);
                }
            }
            at_sent = (toks[ti].kind == TokKind::Semi
                || (toks[ti].kind == TokKind::Dot
                    && !(ti > 0 && toks[ti - 1].kind == TokKind::Word && toks[ti - 1].len == 1)
                    && toks.get(ti + 1).is_some_and(|nx| scan.text.as_bytes()[nx.start as usize] == b'A')))
                && toks.get(ti + 1).is_some_and(|nx| nx.has(tok_flags::SPACE_BEFORE) || nx.has(tok_flags::NEWLINE_BEFORE));
            ti += 1;
        }
    });
}

// -- 3. Flat Document Alias & Case-Name Index (Zero Aho-Corasick) --

fn build_alias_index(scan: &DocScan<'_>, notes: &[NoteRange], parts: &[SourcePartSpan], cites: &[ParsedCite], options: &Options, fold_arena: &mut FoldArena, scratch: &mut RefPassScratch) {
    let earlier = |off: u32| if options.early_references { 0 } else { note_index_at(notes, off as usize).and_then(|ni| notes[ni].anchor).map_or(off, |a| off.min(a as u32)) };
    for p in parts {
        if let Some(es) = p.explicit_short {
            let raw = clean_alias_surface(es.slice(scan.text));
            if raw.len() < 2 { continue; }
            let auth = p.authority.unwrap_or(Authority::Unknown);
            if auth == Authority::Unknown && raw.bytes().all(|b| b.is_ascii_uppercase()) {
                let pre_end = (es.start as usize).min(p.span.end as usize);
                let pre = &scan.text[window_start(scan.text, pre_end, 160).max(p.span.start as usize)..pre_end];
                if contains_any_ascii_ci(pre, &[b"commissioners", b"tribunal", b"court", b"board", b"committee", b"authority", b"ministry", b"department", b"council", b"agency", b"bank"])
                    && !contains_any_ascii_ci(pre, &[b"report", b"comment", b"paper", b"guideline", b"study", b"review", b"manual", b"handbook", b"policy", b"statement", b"memorandum", b"submission", b"brief", b"opinion", b"decision", b"ruling", b"award", b"order", b"resolution", b"directive", b"act", b"code", b"rule", b"bill", b"treaty", b"convention", b"charter", b"constitution", b"draft"])
                { continue; }
            }
            insert_alias_entry(raw, earlier(p.span.end), auth, AliasKind::PartShort, fold_arena, scratch);
        }
    }
    for c in cites {
        let is_full = !matches!(c.kind, CiteKind::Ref(_));
        if !is_full && !(matches!(c.kind, CiteKind::Ref(RefCite::PreOfNamed { authority }) if authority.is_legislation()) && c.explicit_short.is_some()) { continue; }
        let (auth, after) = (c.kind.authority(), earlier(c.full_span.end));
        if let Some(es) = c.explicit_short {
            let (raw_es, mut nparts) = (es.slice(scan.text).trim(), 0usize);
            for_each_explicit_short_part(raw_es, |part| { nparts += 1; let cl = clean_alias_surface(part); if alias_allowed(cl, true, auth) { insert_alias_entry(cl, after, auth, AliasKind::ExplicitShort, fold_arena, scratch); } });
            if nparts == 1 && auth.is_legislation() {
                let cl = clean_alias_surface(raw_es);
                if let Some((head, yr)) = (!is_amendment_text(cl)).then(|| cl.rsplit_once(' ')).flatten().map(|(h, y)| (h.trim_end_matches([',', ' ']), y.trim())) { if is_year_bytes(yr.as_bytes()) && crate::text::is_upper_ascii(head, 2, 8) && !is_non_statute_acronym(head) { stage_inferred_alias(head, fold_word_hash(cl), after, auth, fold_arena, scratch); } }
            }
        }
        if is_full && auth.is_legislation() {
            let raw_t = c.style.unwrap_or(c.span).slice(scan.text).trim();
            if !is_amendment_text(raw_t) {
                let (stripped, vh) = (strip_leg_title(raw_t), fold_word_hash(raw_t) ^ (c.year_num.unwrap_or(0) as u64).wrapping_mul(0x9e37_79b9));
                for_each_paren_leg_acronym(raw_t, c.full_span.slice(scan.text), stripped, |inner| stage_inferred_alias(inner, vh, after, auth, fold_arena, scratch));
                if has_leg_head_noun(stripped) {
                    if stripped.split_whitespace().count() >= 2 && stripped.len() >= 6 { stage_inferred_alias(stripped, vh, after, auth, fold_arena, scratch); }
                    if c.explicit_short.is_none() { for_each_leg_acronyms(stripped, crate::v2::link::cluster::strip_leg_org_prefix(stripped), false, false, |acr| stage_inferred_alias(acr, vh, after, auth, fold_arena, scratch)); }
                }
            }
        }
        if is_full && auth == Authority::Case { if let Some(st) = c.style { index_case_names(st.slice(scan.text).trim(), after, fold_arena, scratch); } }
    }
    for &(_, count, idx) in scratch.inferred_seen.values() {
        if count != 1 { continue; }
        let entry = scratch.inferred_buf[idx as usize];
        let first_w = fold_arena.as_str(entry.folded).split(' ').next().unwrap_or("");
        if !first_w.is_empty() { push_alias_bucket_into(&mut scratch.first_word_bits, &mut scratch.head_by_first, &mut scratch.aliases, fold_word_hash(first_w), entry); }
    }
}

fn clean_alias_surface(raw: &str) -> &str {
    let s = raw.trim().trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’' | '«' | '»' | '(' | ')' | '[' | ']' | '.' | ','));
    let stripped = crate::text::without_article(s).trim();
    if stripped.len() >= 2 { stripped } else { s.trim() }
}
fn alias_allowed(clean: &str, explicit: bool, auth: Authority) -> bool {
    if !(2..=80).contains(&clean.len()) || (!clean.contains(char::is_whitespace) && (canonical_leg_noun(clean).is_some() || matches_ascii_ci(clean, &["decree", "schedule"]))) { return false; }
    let mut lbuf = [0u8; 32];
    if ascii_lower_buf(clean, &mut lbuf).is_some_and(|lo| in_word_list("backref_skip_words", lo) || (!clean.contains(char::is_whitespace) && in_word_list("auth_excluded_single", lo))) { return false; }
    if !(explicit && auth.is_legislation()) && clean.bytes().all(|b| b.is_ascii_uppercase()) && is_non_statute_acronym(clean) { return false; }
    ascii_lower_buf(clean.split_whitespace().last().unwrap_or(""), &mut lbuf).is_none_or(|lo| !in_word_list("auth_excluded_last", lo))
}
#[inline] fn is_non_statute_acronym(acr: &str) -> bool { in_word_list("non_statute_acronym", acr) }
#[inline] fn has_leg_head_noun(title: &str) -> bool { title.split(|c: char| !c.is_alphabetic()).any(|w| !w.is_empty() && is_instrument_trigger(w)) }
#[inline] fn alias_priority(k: AliasKind) -> u8 { match k { AliasKind::ExplicitShort => 4, AliasKind::PartShort => 3, AliasKind::InferredLeg => 2, AliasKind::CaseName => 1 } }
fn insert_alias_entry(raw: &str, after_byte: u32, authority: Authority, kind: AliasKind, fold_arena: &mut FoldArena, scratch: &mut RefPassScratch) {
    let folded = fold_arena.fold_words(raw);
    let Some(first_w) = (folded.len > 0).then(|| fold_arena.as_str(folded).split(' ').next().unwrap_or("")).filter(|w| !w.is_empty()) else { return };
    let (entry, fh) = (AliasEntry::new(after_byte, authority, kind, folded, raw, fold_arena), fold_word_hash(first_w));
    let (folded_s, mut cur) = (fold_arena.as_str(folded), scratch.head_by_first.get(&fh).copied().unwrap_or(u32::MAX));
    while cur != u32::MAX {
        let e = &mut scratch.aliases[cur as usize];
        if e.folded.hash == folded.hash && e.kind == kind && e.authority == authority && e.upper_only == entry.upper_only && fold_arena.as_str(e.folded) == folded_s {
            e.after_byte = e.after_byte.min(after_byte); e.distinctive |= entry.distinctive; return;
        }
        cur = e.next;
    }
    scratch.push_alias_bucket(fh, entry);
}
fn stage_inferred_alias(raw: &str, var_hash: u64, after_byte: u32, auth: Authority, fold_arena: &mut FoldArena, scratch: &mut RefPassScratch) {
    let clean = clean_alias_surface(raw);
    if !alias_allowed(clean, false, auth) { return; }
    let folded = fold_arena.fold_words(clean);
    if folded.len == 0 { return; }
    match scratch.inferred_seen.get_mut(&folded.hash) {
        Some((pv, count, _)) if *pv != var_hash => *count = count.saturating_add(1),
        Some((_, _, idx)) => { let slot = &mut scratch.inferred_buf[*idx as usize]; slot.after_byte = slot.after_byte.min(after_byte); }
        None => { let idx = scratch.inferred_buf.len() as u32; scratch.inferred_buf.push(AliasEntry::new(after_byte, auth, AliasKind::InferredLeg, folded, clean, fold_arena)); scratch.inferred_seen.insert(folded.hash, (var_hash, 1, idx)); }
    }
}
fn index_case_names(style_s: &str, after_byte: u32, fold_arena: &mut FoldArena, scratch: &mut RefPassScratch) {
    if let Some((p, d)) = crate::v2::identity::extract_party_slices(style_s) {
        if style_s.len() <= 64 { insert_alias_entry(style_s, after_byte, Authority::Case, AliasKind::CaseName, fold_arena, scratch); }
        let (cp, cd) = (clean_party_ref(p), clean_party_ref(d));
        for c in [cp, cd] { if good_case_party_name(c) { insert_alias_entry(c, after_byte, Authority::Case, AliasKind::CaseName, fold_arena, scratch); } }
        let (mut buf, need) = ([0u8; 160], cp.len() + 3 + cd.len());
        if (cp != p || cd != d) && cp.len() >= 2 && cd.len() >= 2 && cp.len() + cd.len() <= 56 && need <= buf.len() {
            buf[..cp.len()].copy_from_slice(cp.as_bytes()); buf[cp.len()..cp.len() + 3].copy_from_slice(b" v "); buf[cp.len() + 3..need].copy_from_slice(cd.as_bytes());
            if let Ok(pair) = std::str::from_utf8(&buf[..need]) { insert_alias_entry(pair, after_byte, Authority::Case, AliasKind::CaseName, fold_arena, scratch); }
        }
    } else if let Some(rest) = strip_prefix_ascii_ci(style_s, "re ").or_else(|| strip_prefix_ascii_ci(style_s, "in re ")).or_else(|| strip_prefix_ascii_ci(style_s, "reference re ")) {
        let c = clean_party_ref(rest);
        if good_case_party_name(c) { insert_alias_entry(c, after_byte, Authority::Case, AliasKind::CaseName, fold_arena, scratch); }
    }
}
fn good_case_party_name(s: &str) -> bool {
    let mut lbuf = [0u8; 32];
    (3..=60).contains(&s.len()) && s.chars().next().is_some_and(char::is_uppercase) && !crate::text::generic_party(s)
        && ascii_lower_buf(s, &mut lbuf).is_none_or(|lo| !in_word_list("backref_skip_words", lo) && !in_word_list("disqualifying_case_words", lo) && !in_word_list("auth_excluded_single", lo))
        && !(!s.contains(' ') && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_uppercase()))
}

// -- 4. Single-Pass Token Scan for Alias, Generic Legislation & Case-Name Refs --

fn scan_alias_and_generic_refs(ctx: &ScanCtx<'_, '_>, a: &mut Arenas<'_>) {
    let (scan, options, linking) = (ctx.scan, ctx.options, ctx.linking);
    let (toks, cap_toks, mut i_cap, mut tc, mut last_end) = (&scan.tokens, &scan.cap_tokens, 0usize, 0usize, 0u32);
    while i_cap < cap_toks.len() {
        let (cap_idx, ti) = (i_cap, cap_toks[i_cap] as usize);
        i_cap += 1;
        let (t, t_start) = (toks[ti], toks[ti].start);
        if t_start < last_end { continue; }
        advance_taken(&a.rs.taken, &mut tc, t_start);
        if a.rs.taken.get(tc).is_some_and(|sp| sp.start < t.end() as u32 && sp.end > t_start) { continue; }
        let (is_leg_noun, mut matched_indexed) = ((ctx.cap_flags[cap_idx] & crate::v2::vocab::sflags::REF_LEG_NOUN) != 0 && !t.has(tok_flags::ALL_UPPER), false);
        if is_leg_noun {
            if let Some(end) = try_emit_generic_leg_ref(scan, ti, (tc, last_end), ctx.has_any_leg && (t_start >= ctx.first_leg_byte || options.early_references), options, linking, a) { last_end = last_end.max(end); continue; }
        }
        if !a.rs.aliases.is_empty() {
            let non_ascii = t.has(tok_flags::HAS_NON_ASCII);
            let fh = if non_ascii { fold_word_hash(t.slice(scan.text)) } else { ctx.cap_hashes[cap_idx] };
            let next_tk = a.rs.taken.get(tc).map_or(u32::MAX, |sp| sp.start);
            if let Some((entry, end_ti, name_span)) = (non_ascii || a.rs.may_have_first_hash(fh)).then(|| find_best_alias_at(scan, ti, fh, non_ascii, next_tk, ctx.fold_arena, a.rs)).flatten() {
                if !(entry.kind == AliasKind::CaseName && tok_word_nonl(scan, end_ti, |_, nw| canonical_leg_noun(nw).is_some())) {
                    matched_indexed = true;
                    if !(options.eyecite_compat && entry.kind == AliasKind::CaseName) { if let Some(end) = try_emit_alias_ref(scan, (ti, end_ti, name_span, is_leg_noun), (tc, last_end), entry, options, linking, a) { last_end = last_end.max(end); continue; } }
                }
            }
        }
        if !matched_indexed && !options.eyecite_compat && options.detection_tier != Tier::Safest && t.has(tok_flags::ALL_UPPER) && (3..=6).contains(&t.len) && !left_hyphen_or_slash(scan.text, t_start) {
            let (w, bytes) = (t.slice(scan.text), scan.text.as_bytes());
            let nx = scan.skip_comma(ti + 1 + usize::from(scan.is_num_le(ti + 1, 2)));
            let maybe_prov = toks.get(nx).is_some_and(|x| !x.has(tok_flags::NEWLINE_BEFORE) && (x.kind == TokKind::Section || (x.kind == TokKind::Word && x.len <= 11 && matches!(bytes[x.start as usize] | 0x20, b's' | b'a' | b'r' | b'c'))))
                || (ti > 0 && toks[ti - 1].kind == TokKind::Word && toks[ti - 1].len <= 5 && matches!(bytes[toks[ti - 1].start as usize] | 0x20, b'o' | b't' | b'u' | b'i' | b'd' | b'l') && has_pre_prep_before(scan, ti));
            if !is_all_caps_stop_or_roman(w) && maybe_prov && !is_body_or_non_statute_acr(w) { if let Some(end) = try_emit_provision_anchored_acronym(scan, ti, (tc, last_end), a) { last_end = last_end.max(end); } }
        }
    }
    for &ti_u32 in &scan.low_trigger_tokens {
        let ti = ti_u32 as usize;
        if toks[ti].slice(scan.text) != "directive" || TakenSet::overlaps(&a.rs.taken, toks[ti].span()) { continue; }
        try_emit_generic_leg_ref(scan, ti, (a.rs.taken.partition_point(|sp| sp.end <= toks[ti].start), 0), false, options, linking, a);
    }
    if ctx.has_any_leg && !options.eyecite_compat {
        for &(ti_u32, _) in &scan.competing_noun_tokens {
            let ti = ti_u32 as usize;
            let t = toks[ti];
            if t.has(tok_flags::STARTS_UPPER) || TakenSet::overlaps(&a.rs.taken, t.span()) { continue; }
            if !matches!(t.slice(scan.text), "act" | "code" | "charter" | "convention" | "constitution" | "rules" | "ordinance" | "protocol" | "covenant") { continue; }
            if ti >= 2 && scan.is_word_ci(ti - 1, "the") && scan.is_word_ci(ti - 2, "of") {
                try_emit_generic_leg_ref(scan, ti, (a.rs.taken.partition_point(|sp| sp.end <= t.start), 0), false, options, linking, a);
            }
        }
    }
}

#[inline] fn skip_alias_sep_toks(toks: &[Token], mut ti: usize) -> usize {
    while ti < toks.len() && matches!(toks[ti].kind, TokKind::Dot | TokKind::Dash | TokKind::QuoteStraight | TokKind::QuoteClose | TokKind::Amp) && !toks[ti].has(tok_flags::NEWLINE_BEFORE) { ti += 1; }
    ti
}

fn find_best_alias_at(scan: &DocScan<'_>, ti: usize, fh: u64, non_ascii: bool, next_tk_start: u32, fold_arena: &FoldArena, scratch: &RefPassScratch) -> Option<(AliasEntry, usize, ByteSpan)> {
    let head = *scratch.head_by_first.get(&fh)?;
    let (toks, t) = (&scan.tokens, scan.tokens[ti]);
    let (t_start, w, mut nwh_opt, mut best) = (t.start, t.slice(scan.text), None, None::<(AliasEntry, usize, ByteSpan)>);
    let mut cur = head;
    while cur != u32::MAX {
        let entry = scratch.aliases[cur as usize]; cur = entry.next;
        if entry.second_word_hash != 0 {
            let nwh = *nwh_opt.get_or_insert_with(|| { let nx = skip_alias_sep_toks(toks, ti + 1); if nx < toks.len() && !toks[nx].has(tok_flags::BLANK_LINE_BEFORE) { fold_word_hash(toks[nx].slice(scan.text)) } else { 0 } });
            if entry.second_word_hash != nwh { continue; }
        }
        if (entry.after_byte > t_start && !(entry.kind == AliasKind::CaseName && (entry.word_count >= 2 || entry.folded.len >= 5))) || (entry.upper_only && !t.has(tok_flags::ALL_UPPER)) { continue; }
        let matched = if entry.word_count == 1 && !non_ascii && entry.folded.len > 0 {
            let target = fold_arena.as_str(entry.folded);
            (t.len as usize == target.len() && w.eq_ignore_ascii_case(target) && !(toks.get(ti + 1).is_some_and(|x| x.kind == TokKind::Dot && !x.has(tok_flags::SPACE_BEFORE)) && toks.get(ti + 2).is_some_and(|nx| nx.kind == TokKind::Word && !nx.has(tok_flags::SPACE_BEFORE) && nx.len == 1))).then_some((ti + 1, t.end()))
        } else { match_alias_tokens(scan, ti, entry, fold_arena) };
        if let Some((end_ti, end_b)) = matched { let sp = ByteSpan::new(t_start as usize, end_b); if !(sp.end > next_tk_start && TakenSet::overlaps(&scratch.taken, sp)) && best.is_none_or(|(prev, _, psp)| sp.len() > psp.len() || (sp.len() == psp.len() && alias_priority(entry.kind) > alias_priority(prev.kind))) { best = Some((entry, end_ti, sp)); } }
    }
    best
}

#[inline] fn has_leg_deriv_next(scan: &DocScan<'_>, end_ti: usize, upper_only: bool, include_deriv: bool) -> bool {
    tok_word_nonl(scan, end_ti, |_, nw| {
        (include_deriv && (matches_ascii_ci(nw, &["amendment", "amendments", "protocol", "contact", "report", "speech", "legislation", "draft", "reservation", "reservations"])
            || (nw.eq_ignore_ascii_case("general") && scan.is_word_ci(end_ti + 1, "comment"))))
        || (upper_only && matches_ascii_ci(nw, &["pd", "practice", "act", "acts", "code", "rule", "rules", "regulation", "regulations", "order", "orders", "ordinance", "bill", "charter", "treaty", "convention", "directive", "agreement", "protocol", "covenant", "breach", "breaches", "application", "applications", "proceedings"]))
    })
}
/// Shared trailing descriptive-title veto (`"Law on Contracts"`, `"Convention against Torture"`).
#[inline] fn has_leg_desc_prep_after(scan: &DocScan<'_>, end_ti: usize, preps: &[&str], blocked: &[&str]) -> bool {
    tok_word_nonl(scan, end_ti, |_, nw| matches_ascii_ci(nw, preps)) && tok_word_nonl(scan, end_ti + 1, |_, w2| !matches_ascii_ci(w2, blocked))
}
#[inline] fn can_have_tail_tok(scan: &DocScan<'_>, ti: usize, limit: usize, full: bool) -> bool {
    scan.tokens.get(ti).is_some_and(|nx| (nx.start as usize) < limit && !nx.has(tok_flags::BLANK_LINE_BEFORE) && match nx.kind {
        TokKind::Comma | TokKind::Section | TokKind::Pilcrow | TokKind::LParen | TokKind::LBracket | TokKind::Dash => true,
        TokKind::Colon | TokKind::Number | TokKind::OtherPunct => full,
        TokKind::Dot => full && scan.tokens.get(ti + 1).is_some_and(|x| x.kind == TokKind::LBracket),
        TokKind::Word => {
            let b0 = scan.text.as_bytes()[nx.start as usize] | 0x20;
            if full {
                matches!(b0, b'a' | b'c' | b'd' | b'e' | b'f' | b'h' | b'i' | b'l' | b'n' | b'o' | b'p' | b'r' | b's' | b't' | b'u' | b'v' | b'w')
                    && !matches!(nx.slice(scan.text), "is" | "was" | "are" | "were" | "had" | "has" | "have" | "held" | "that" | "which" | "with" | "from" | "for" | "and" | "or" | "the" | "to" | "of" | "as" | "not" | "it" | "its" | "they" | "this" | "these" | "those" | "will" | "would" | "should" | "could" | "can" | "may" | "must" | "did" | "does" | "do")
            } else { matches!(b0, b's' | b'a' | b'r' | b'c' | b'p' | b'd' | b'o' | b'i' | b'u' | b'b' | b'n' | b'f' | b't' | b'v') }
        }
        _ => false,
    })
}

#[inline] fn in_short_def_paren(scan: &DocScan<'_>, start_ti: usize, end_ti: usize, max_back: usize, allow_def_words: bool) -> bool {
    let toks = &scan.tokens;
    let closed_after = toks.get(end_ti).is_some_and(|t| t.kind == TokKind::RParen || (matches!(t.kind, TokKind::QuoteClose | TokKind::QuoteStraight) && toks.get(end_ti + 1).is_some_and(|x| x.kind == TokKind::RParen)));
    if !closed_after { return false; }
    let mut p = start_ti;
    for _ in 0..max_back {
        if p == 0 { break; }
        p -= 1;
        if toks[p].kind == TokKind::LParen { return true; }
        let ok = if allow_def_words { matches!(toks[p].kind, TokKind::QuoteOpen | TokKind::QuoteStraight | TokKind::Comma) || (toks[p].kind == TokKind::Word && matches_ascii_ci(toks[p].slice(scan.text), &["the", "in", "short", "commonly", "known", "as", "hereinafter", "hereafter", "referred", "to", "called"])) }
            else { matches!(toks[p].kind, TokKind::QuoteOpen | TokKind::QuoteStraight) || toks[p].slice(scan.text).eq_ignore_ascii_case("the") };
        if !ok { break; }
    }
    false
}

fn match_alias_tokens(scan: &DocScan<'_>, start_ti: usize, entry: AliasEntry, fold_arena: &FoldArena) -> Option<(usize, usize)> {
    let (toks, mut ti, mut last_end) = (&scan.tokens, start_ti, scan.tokens[start_ti].end());
    for (wi, expected_word) in fold_arena.as_str(entry.folded).split(' ').enumerate() {
        if wi > 0 { ti = skip_alias_sep_toks(toks, ti); }
        if ti >= toks.len() || (wi > 0 && toks[ti].has(tok_flags::BLANK_LINE_BEFORE)) { return None; }
        let tw = toks[ti].slice(scan.text);
        if tw.is_ascii() && expected_word.is_ascii() {
            if !tw.bytes().filter(u8::is_ascii_alphanumeric).map(|b| b.to_ascii_lowercase()).eq(expected_word.bytes()) { return None; }
        } else if fold_word_hash(tw) != fold_word_hash(expected_word) { return None; }
        last_end = toks[ti].end(); ti += 1;
    }
    if ti < toks.len() && toks[ti].kind == TokKind::Dot && !toks[ti].has(tok_flags::SPACE_BEFORE) {
        if toks.get(ti + 1).is_some_and(|nx| nx.kind == TokKind::Word && !nx.has(tok_flags::SPACE_BEFORE) && nx.len == 1) { return None; }
        if ti >= start_ti + 2 && toks[ti - 1].kind == TokKind::Word && toks[ti - 1].len == 1 && toks[ti - 2].kind == TokKind::Dot && !toks[ti - 1].has(tok_flags::SPACE_BEFORE) { last_end = toks[ti].end(); ti += 1; }
    }
    Some((ti, last_end))
}

#[inline] fn skip_glued_dot(scan: &DocScan<'_>, i: usize) -> usize {
    i + usize::from(scan.tokens.get(i).is_some_and(|x| x.kind == TokKind::Dot && !x.has(tok_flags::SPACE_BEFORE)))
}
#[inline] fn is_pin_label_tok(scan: &DocScan<'_>, ti: usize) -> bool {
    scan.tokens.get(ti).is_some_and(|t| t.kind == TokKind::Section || (t.kind == TokKind::Word && t.len <= 16 && attach::match_tail_pin_label(scan, ti, t.slice(scan.text)).is_some()))
}
#[inline] fn year_tok_at(scan: &DocScan<'_>, ti: usize) -> Option<(usize, usize, Option<i32>)> { scan.tokens.get(ti).filter(|t| t.has(tok_flags::IS_YEAR) && !t.has(tok_flags::NEWLINE_BEFORE)).map(|t| (ti, t.end(), t.slice(scan.text).parse().ok())) }
#[inline] fn trailing_year_after(scan: &DocScan<'_>, end_ti: usize) -> Option<(usize, usize, Option<i32>)> { year_tok_at(scan, end_ti + 1) }

fn extend_trailing_leg_title(scan: &DocScan<'_>, noun_ti: usize) -> Option<(usize, usize, Option<i32>)> {
    let (toks, n, nx) = (&scan.tokens, scan.tokens.len(), noun_ti + 1);
    if nx >= n || toks[nx].has(tok_flags::BLANK_LINE_BEFORE) { return None; }
    if toks[nx].kind == TokKind::Comma { return trailing_year_after(scan, nx); }
    if let Some(yr) = year_tok_at(scan, nx) { return Some(yr); }
    if toks[nx].kind == TokKind::LParen {
        if let Some(cl) = scan.matching_close(nx).filter(|&c| c <= nx + 6) {
            let inner = scan.text.get(toks[nx].end()..toks[cl].start as usize).unwrap_or("").trim();
            if starts_ascii_ci(inner, &["amendment", "no.", "no ", "consolidated", "revised", "repeal", "transitional"]) { return Some(trailing_year_after(scan, cl).unwrap_or((cl, toks[cl].end(), None))); }
        }
    }
    if tok_word_nonl(scan, nx, |_, w| matches_ascii_ci(w, &["of", "against", "on", "for", "concerning", "relating", "sur", "de", "du", "des"])) {
        let k = nx + 1 + usize::from(scan.is_word_any(nx + 1, &["the", "to", "la", "le", "les"]));
        if k < n && toks[k].has(tok_flags::IS_YEAR) && scan.is_word_ci(nx, "of") { return Some((k, toks[k].end(), toks[k].slice(scan.text).parse().ok())); }
        if scan.is_cap(k) {
            let (mut end_ti, mut words, mut p) = (k, 1usize, k + 1);
            while p < n && words < 7 && !toks[p].has(tok_flags::NEWLINE_BEFORE) {
                if scan.is_cap(p) { end_ti = p; words += 1; p += 1; }
                else if is_glued_dash_word(toks, p) { end_ti = p + 1; words += 1; p += 2; }
                else if scan.is_word_any(p, &["of", "and", "the", "for", "on", "in", "to", "de", "des", "et", "du", "la"]) && scan.is_cap(p + 1) { p += 1; }
                else { break; }
            }
            return Some(trailing_year_after(scan, end_ti).unwrap_or((end_ti, toks[end_ti].end(), None)));
        }
    }
    None
}
fn walk_leg_title_start(scan: &DocScan<'_>, noun_ti: usize) -> (usize, usize) {
    let (toks, mut start_ti, mut words, mut p) = (&scan.tokens, noun_ti, 0usize, noun_ti);
    while p > 0 && words < 7 && !toks[p].has(tok_flags::NEWLINE_BEFORE) {
        let prev = toks[p - 1];
        if prev.kind == TokKind::Word && prev.has(tok_flags::STARTS_UPPER) {
            if matches_ascii_ci(prev.slice(scan.text), &["the", "that", "this", "these", "those", "said", "same", "under", "pursuant", "in", "on", "of", "to", "by", "for", "from", "with", "without", "as", "at", "see", "cf", "section", "sections", "article", "articles", "rule", "rules", "clause", "clauses", "part", "chapter", "schedule", "subsection", "sub", "when", "where", "while", "if", "unless", "although", "however", "whereas", "beneath", "between", "against", "within", "before", "after", "during", "both", "each", "every", "any", "all", "no", "neither", "either", "its", "their", "our"]) { break; }
            start_ti = p - 1; words += 1; p -= 1;
        } else if prev.kind == TokKind::Dash && !prev.has(tok_flags::SPACE_BEFORE) && p >= 2 && scan.is_cap(p - 2) {
            start_ti = p - 2; words += 1; p -= 2;
        } else if words > 0 && p >= 2 && scan.is_cap(p - 2) && (prev.kind == TokKind::Amp || (prev.kind == TokKind::Word && matches_ascii_ci(prev.slice(scan.text), &["of", "and", "for", "on", "to", "in", "the"]))) {
            if matches_ascii_ci(toks[p - 2].slice(scan.text), &["section", "sections", "article", "articles", "part", "schedule", "provision", "provisions", "purposes", "meaning", "definition", "terms", "virtue", "force", "operation", "effect", "application", "breach", "contravention", "violation", "pursuance", "respect"]) { break; }
            p -= 1;
        } else if prev.kind == TokKind::RParen && !toks[p].has(tok_flags::NEWLINE_BEFORE) {
            if let Some(open) = scan.matching_open(p - 1).filter(|&o| p - o <= 8 && o > 0 && !toks[o].has(tok_flags::NEWLINE_BEFORE)) {
                if toks[open - 1].kind == TokKind::RParen { p = open; continue; }
                if scan.is_cap(open - 1) && !matches_ascii_ci(toks[open - 1].slice(scan.text), &["the", "that", "this", "of", "in", "under", "section", "sections", "article", "articles", "rule", "rules", "clause", "clauses", "part", "chapter", "schedule", "subsection"]) { start_ti = open - 1; words += 1; p = open - 1; continue; }
            }
            break;
        } else { break; }
    }
    (start_ti, words)
}

fn try_emit_generic_leg_ref(scan: &DocScan<'_>, noun_ti: usize, cur: (usize, u32), allow_bare_generic: bool, options: &Options, linking: &Linking, a: &mut Arenas<'_>) -> Option<u32> {
    let (toks, noun, (tc, last_end)) = (&scan.tokens, scan.tokens[noun_ti].slice(scan.text), cur);
    let auth = crate::v2::parse::legislation::leg_authority(noun);
    let trailing = extend_trailing_leg_title(scan, noun_ti);
    let (name_end_ti, name_end, trailing_yr) = trailing.unwrap_or((noun_ti, toks[noun_ti].end(), None));
    let (title_start_ti, title_words) = walk_leg_title_start(scan, noun_ti);
    let is_named = title_words > 0 || (trailing.is_some() && trailing_yr.is_none());
    if !is_named && matches_ascii_ci(noun, &["rule", "rules", "regulation", "regulations"])
        && toks.get(noun_ti + 1).is_some_and(|nx| !nx.has(tok_flags::NEWLINE_BEFORE) && ((nx.kind == TokKind::Number && !nx.has(tok_flags::IS_YEAR)) || nx.kind == TokKind::LParen || (nx.kind == TokKind::Dash && !nx.has(tok_flags::SPACE_BEFORE) && toks.get(noun_ti + 2).is_some_and(|n2| n2.kind == TokKind::Number)) || (nx.kind == TokKind::Word && is_roman_container_tok(nx.slice(scan.text)))))
    { return None; }
    if is_named {
        let title_span = ByteSpan::new(toks[title_start_ti].start as usize, name_end);
        if title_span.start < last_end || TakenSet::overlaps(&a.rs.taken, title_span) { return None; }
        let (has_pre, can_tail) = (has_pre_prep_before(scan, title_start_ti), can_have_tail_tok(scan, name_end_ti + 1, scan.text.len(), false));
        if !has_pre && !can_tail { return None; }
        let win = Win::at(scan, &a.rs.taken, tc, last_end, title_span, 120);
        let direct = !has_pre && title_start_ti > 0 && title_start_ti < noun_ti && !toks[title_start_ti - 1].has(tok_flags::BLANK_LINE_BEFORE) && matches!(toks[title_start_ti - 1].kind, TokKind::Number | TokKind::RParen | TokKind::RBracket | TokKind::Word);
        if has_pre || direct { let short_lim = TakenSet::next_start_near(&a.rs.taken, tc, title_span.end, (name_end + 64).min(scan.text.len())); if let Some(end) = try_emit_pre_of_named(scan, win, PreSpec { target_ti: title_start_ti, style: title_span, eff_end: name_end, allow_direct: direct, ref_kind: RefCite::PreOfNamed { authority: auth }, year_num: trailing_yr, reason: "pre_of_named_source", short_limit: Some(short_lim) }, a) { return Some(end); } }
        if !can_tail { return None; }
        let req_stat = matches!(noun, "Law" | "Rule" | "Rules");
        return attach_and_maybe_commit(scan, (title_span, title_span), (CiteKind::Ref(RefCite::PreOfNamed { authority: auth }), trailing_yr, "pre_of_named_source"), (usize::MAX, true), win, a, |has_pin, pins| has_pin && (!req_stat || trailing_yr.is_some() || pins.iter().any(|p| !matches!(p.kind, PinpointKind::Page | PinpointKind::Paragraph | PinpointKind::Footnote))));
    }
    if noun_ti > 0 && toks[noun_ti - 1].kind == TokKind::RParen && !toks[noun_ti].has(tok_flags::NEWLINE_BEFORE) { return None; }
    if (matches_ascii_ci(noun, &["act", "law", "ordinance"]) && toks.get(name_end_ti + 1).is_some_and(|nx| !nx.has(tok_flags::NEWLINE_BEFORE) && nx.kind == TokKind::Number && !nx.has(tok_flags::IS_YEAR) && nx.len <= 4))
        || (matches_ascii_ci(noun, &["law", "convention", "treaty", "protocol", "directive", "regulation"]) && has_leg_desc_prep_after(scan, name_end_ti + 1, &["on", "relating", "concerning", "against"], &["which", "that", "this", "its", "their", "the", "a", "an", "any", "all"]))
    { return None; }
    let (mut start_ti, mut has_year, mut year_num, mut has_det) = (noun_ti, trailing_yr.is_some(), trailing_yr, false);
    if !has_year && start_ti > 0 && toks[start_ti - 1].has(tok_flags::IS_YEAR) && !toks[start_ti - 1].has(tok_flags::NEWLINE_BEFORE) { has_year = true; year_num = toks[start_ti - 1].slice(scan.text).parse().ok(); start_ti -= 1; }
    if start_ti > 0 && tok_word_nonl(scan, start_ti - 1, |_, _| true) {
        let pw = toks[start_ti - 1].slice(scan.text);
        if pw.eq_ignore_ascii_case("said") && start_ti >= 2 && scan.is_word_any(start_ti - 2, &["the", "that"]) { has_det = true; start_ti -= 2; }
        else if matches_ascii_ci(pw, &["the", "that", "la", "le", "du", "de"]) { has_det = true; start_ti -= 1; }
    }
    if has_det && start_ti == noun_ti - 1 && scan.is_word_ci(start_ti, "de") { return None; }
    let (name_start, name_span) = (toks[start_ti].start, ByteSpan::new(toks[start_ti].start as usize, name_end));
    if left_hyphen_or_slash(scan.text, name_start) || (start_ti > 0 && toks[start_ti - 1].kind == TokKind::Dash && !toks[start_ti].has(tok_flags::SPACE_BEFORE)) || in_short_def_paren(scan, start_ti, name_end_ti + 1, 8, true) { return None; }
    let has_pre = has_pre_prep_before(scan, start_ti);
    let bare_comma_pin = !has_det && !has_year && matches!(noun, "Constitution" | "Code" | "Act" | "Charter") && scan.is_kind(name_end_ti, TokKind::Comma) && !toks.get(name_end_ti + 1).is_some_and(|t| t.has(tok_flags::BLANK_LINE_BEFORE)) && is_pin_label_tok(scan, name_end_ti + 1);
    if (!has_pre && !bare_comma_pin && (!allow_bare_generic || (!has_det && !has_year))) || TakenSet::overlaps(&a.rs.taken, name_span) { return None; }
    let (win, style_s) = (Win::at(scan, &a.rs.taken, tc, last_end, name_span, 120), ByteSpan::new(toks[if has_year && trailing_yr.is_none() { noun_ti - 1 } else { noun_ti }].start as usize, name_end));
    if has_pre { if let Some(end) = try_emit_pre_of_named(scan, win, PreSpec { target_ti: start_ti, style: style_s, eff_end: name_end, allow_direct: false, ref_kind: RefCite::PreOfNamed { authority: auth }, year_num, reason: "bare_act_reference", short_limit: None }, a) { return Some(end); } }
    if !bare_comma_pin && (!allow_bare_generic || (!has_det && !has_year)) { return None; }
    let allow_no_pin = !bare_comma_pin && !matches!(noun, "Order" | "Agreement" | "Rule" | "Protocol" | "Covenant" | "Law") && options.detection_tier != Tier::Safest && (linking.bare_mentions || has_year || matches!(noun, "Charter" | "Charte"));
    attach_and_maybe_commit(scan, (name_span, style_s), (CiteKind::Ref(RefCite::BareAct), year_num, "bare_act_reference"), (name_end_ti + 1, false), win, a, |has_pin, _| has_pin || allow_no_pin)
}

fn has_trailing_judicial_title(scan: &DocScan<'_>, end_ti: usize) -> bool {
    let toks = &scan.tokens;
    let Some(t0) = toks.get(end_ti).filter(|t| t.kind == TokKind::Word && !t.has(tok_flags::NEWLINE_BEFORE)) else { return false };
    let w0 = t0.slice(scan.text);
    // Undotted judicial post-nominals (`Scott CJ`, `Scott CJM`, `Philp JA`, `Steele JJA`, `Morgan LCJ`, `Smith LJ`, `Denning MR`).
    if t0.has(tok_flags::ALL_UPPER) && matches!(w0, "CJ" | "CJM" | "CJO" | "CJC" | "CJBC" | "CJQ" | "CJS" | "CJA" | "CJNS" | "LCJ" | "JA" | "JJA" | "JJ" | "JSC" | "LJ" | "LJJ" | "MR" | "VC" | "AJ" | "AJA" | "DJ" | "MJ" | "QC" | "KC") {
        return true;
    }
    // Single-letter dotted judicial post-nominals (`Scott C.J.`, `Scott C.J.M.`, `Philp J.A.`, `MacInnes J.`, `Smith L.J.`, `Denning M.R.`).
    let has_dot = toks.get(end_ti + 1).is_some_and(|d| d.kind == TokKind::Dot && !d.has(tok_flags::SPACE_BEFORE));
    if !has_dot { return false; }
    if w0 == "J" || w0 == "JJ" { return true; }
    if t0.len == 1 && matches!(w0, "C" | "L" | "M" | "V" | "A" | "D" | "Q" | "K") {
        if let Some(t2) = toks.get(end_ti + 2).filter(|t| t.kind == TokKind::Word && !t.has(tok_flags::NEWLINE_BEFORE)) {
            let w2 = t2.slice(scan.text);
            let pair_ok = matches!((w0, w2), ("C", "J") | ("L", "J") | ("L", "C") | ("M", "R") | ("V", "C") | ("A", "J") | ("D", "J") | ("Q", "C") | ("K", "C"));
            if pair_ok && toks.get(end_ti + 3).is_some_and(|d| d.kind == TokKind::Dot && !d.has(tok_flags::SPACE_BEFORE)) {
                return true;
            }
        }
    }
    false
}

fn try_emit_alias_ref(scan: &DocScan<'_>, pos: (usize, usize, ByteSpan, bool), cur: (usize, u32), entry: AliasEntry, options: &Options, linking: &Linking, a: &mut Arenas<'_>) -> Option<u32> {
    let (toks, (start_ti, end_ti, name_span, is_leg_noun), (tc, last_end)) = (&scan.tokens, pos, cur);
    if left_hyphen_or_slash(scan.text, name_span.start) || in_short_def_paren(scan, start_ti, end_ti, 3, false) { return None; }
    if entry.kind == AliasKind::CaseName && !toks[start_ti].has(tok_flags::NEWLINE_BEFORE) {
        if start_ti > 0 {
            let p_ti = if toks[start_ti - 1].kind == TokKind::Dot && start_ti >= 2 { start_ti - 2 } else { start_ti - 1 };
            // Never match the respondent inside an unparsed full case (`IHRDA ... v. Cameroon, para. 71`).
            if toks[p_ti].kind == TokKind::Word && !toks[p_ti].has(tok_flags::NEWLINE_BEFORE) && matches_ascii_ci(toks[p_ti].slice(scan.text), &["v", "vs", "versus"]) { return None; }
        }
        if entry.word_count == 1 && has_trailing_judicial_title(scan, end_ti) { return None; }
    }
    if entry.kind == AliasKind::CaseName && entry.word_count == 1 && start_ti > 0 && !toks[start_ti].has(tok_flags::NEWLINE_BEFORE) {
        let followed_by_v = tok_word_nonl(scan, end_ti, |_, w| matches!(w, "v" | "vs" | "versus" | "c"));
        if !followed_by_v {
            let p_ti = if toks[start_ti - 1].kind == TokKind::Dot && start_ti >= 2 { start_ti - 2 } else { start_ti - 1 };
            if toks[p_ti].kind == TokKind::Word && matches_ascii_ci(toks[p_ti].slice(scan.text), &["lord", "lady", "justice", "judge", "sir", "dame", "prof", "professor", "dr", "mr", "mrs", "ms", "miss", "hon", "j", "jj", "lj", "ljj", "cj", "p", "vc", "lc", "ja", "jja", "scj", "qc", "kc", "adv", "baron", "baroness", "viscount", "earl"]) { return None; }
            if toks[start_ti - 1].kind == TokKind::Amp && start_ti >= 2 && scan.is_cap(start_ti - 2) && !toks[start_ti - 1].has(tok_flags::NEWLINE_BEFORE) { return None; }
            // Co-authored treatise `<Author> and <Name>` (e.g. `Renton and Brown paragraphs 9-52`), unless `<Author>` is itself a cited alias.
            if scan.is_word_ci(start_ti - 1, "and") && start_ti >= 2 && scan.is_cap(start_ti - 2) && !toks[start_ti - 1].has(tok_flags::NEWLINE_BEFORE)
                && !a.rs.may_have_first_hash(fold_word_hash(toks[start_ti - 2].slice(scan.text)))
            { return None; }
        }
    }
    if entry.authority.is_legislation() && start_ti > 0 && tok_word_nonl(scan, start_ti - 1, |_, pw| has_contrasting_leg_modifier(pw) && !contains_ascii_ci(name_span.slice(scan.text), pw.as_bytes())) { return None; }
    let (trailing_yr, eff_end_ti, eff_span) = if entry.authority.is_legislation() { year_tok_at(scan, end_ti).map_or((None, end_ti, name_span), |(_, ye, yr)| (yr, end_ti + 1, ByteSpan::new(name_span.start as usize, ye))) } else { (None, end_ti, name_span) };
    if entry.authority.is_legislation() && has_leg_deriv_next(scan, end_ti, entry.upper_only, true) { return None; }
    if entry.word_count == 1 && is_leg_noun && (extend_trailing_leg_title(scan, start_ti).is_some() || has_leg_desc_prep_after(scan, start_ti + 1, &["against", "concerning", "relating", "on", "of", "for", "sur"], &["which", "that", "this", "its", "their", "a", "an", "any", "all", "some"])) { return None; }
    let win = Win::at(scan, &a.rs.taken, tc, last_end, ByteSpan::new(name_span.start as usize, eff_span.end as usize), 120);
    if entry.after_byte <= name_span.start && (entry.authority.is_legislation() || matches!(entry.authority, Authority::Case | Authority::Book | Authority::Journal)) {
        let allow_direct = entry.authority.is_legislation();
        let maybe_pre = has_pre_prep_before(scan, start_ti) || (allow_direct && (start_ti.saturating_sub(10)..start_ti).rev().any(|k| !toks[k].has(tok_flags::BLANK_LINE_BEFORE) && matches!(toks[k].kind, TokKind::Section | TokKind::Pilcrow | TokKind::Number)));
        if maybe_pre {
            let (ref_k, reason) = if entry.authority == Authority::Case { (RefCite::CaseName, "case_name_reference") } else { (RefCite::PreOfNamed { authority: entry.authority }, "pre_of_named_source") };
            if let Some(end) = try_emit_pre_of_named(scan, win, PreSpec { target_ti: start_ti, style: name_span, eff_end: eff_span.end as usize, allow_direct, ref_kind: ref_k, year_num: trailing_yr, reason, short_limit: None }, a) { return Some(end); }
        }
    }
    // Accuracy fix (a): `<Alias>, note N[, at <pin>]` on `DefinedInstrument` / `CaseName`.
    if entry.after_byte <= name_span.start && scan.is_kind(eff_end_ti, TokKind::Comma) && tok_word_nonl(scan, eff_end_ti + 1, |_, w| w.eq_ignore_ascii_case("note")) {
        if let Some(numt) = toks.get(eff_end_ti + 2).filter(|t| !t.has(tok_flags::NEWLINE_BEFORE) && t.kind == TokKind::Number && (1..=4).contains(&t.len) && !t.has(tok_flags::IS_YEAR) && t.end() <= win.limit) {
            let is_range = toks.get(eff_end_ti + 3).is_some_and(|d| d.kind == TokKind::Dash && toks.get(eff_end_ti + 4).is_some_and(|n2| n2.kind == TokKind::Number));
            if let Some(note_n) = (!is_range).then(|| numt.slice(scan.text).parse::<u32>().ok().filter(|&n| n > 0)).flatten() {
                let note_sp = ByteSpan::new(toks[eff_end_ti + 1].start as usize, numt.end());
                let full_sp = ByteSpan::new(name_span.start as usize, note_sp.end as usize);
                if full_sp.start >= last_end && !TakenSet::overlaps(&a.rs.taken, full_sp) {
                    let mut cand = ParsedCite::new(note_sp, CiteKind::Ref(RefCite::Supra { note: Some(note_n), direction: NoteDirection::Unspecified }), trailing_yr, "supra_note");
                    cand.full_span = full_sp; cand.style = Some(name_span); cand.pins_start = a.pins.len() as u32; cand.parens_start = a.parens.len() as u32;
                    attach::attach_one_tail(scan, &mut cand, win.limit, a.pins, a.parens);
                    return Some(commit_cand(scan, cand, win.floor, a.rs));
                }
            }
        }
    }
    let (kind, reason) = match entry.kind {
        AliasKind::CaseName => (CiteKind::Ref(RefCite::CaseName), "case_name_reference"),
        AliasKind::ExplicitShort | AliasKind::PartShort => (CiteKind::Ref(RefCite::DefinedInstrument { authority: entry.authority }), "defined_short_form"),
        AliasKind::InferredLeg => (CiteKind::Ref(RefCite::DefinedInstrument { authority: entry.authority }), "inferred_leg_short_form"),
    };
    let (acr_txt, floor) = (name_span.slice(scan.text), pre_locator_floor(scan, win.floor, name_span.start as usize));
    let case_ctx = || has_case_ref_context(scan, start_ti, end_ti, floor);
    attach_and_maybe_commit(scan, (eff_span, name_span), (kind, trailing_yr, reason), (eff_end_ti, true), win, a, |has_pin, _| {
        if entry.after_byte > name_span.start { return has_pin && entry.kind == AliasKind::CaseName; }
        if !has_pin && alias_bare_vetoed(scan, start_ti, eff_end_ti, name_span, acr_txt, entry) { return false; }
        has_pin || match entry.kind {
            AliasKind::ExplicitShort => (options.detection_tier != Tier::Safest && (linking.bare_mentions || (entry.authority.is_legislation() && ((entry.upper_only && acr_txt.len() >= 3 && !is_non_statute_acronym(acr_txt)) || (entry.word_count >= 2 && acr_txt.split(|ch: char| !ch.is_alphabetic()).next_back().and_then(canonical_leg_noun).is_some()))))) || (entry.authority == Authority::Case && case_ctx()),
            AliasKind::PartShort => (options.detection_tier != Tier::Safest && linking.bare_mentions && entry.distinctive) || (entry.authority == Authority::Case && case_ctx()),
            AliasKind::InferredLeg => options.detection_tier != Tier::Safest && linking.bare_mentions && (entry.word_count >= 2 || entry.upper_only),
            AliasKind::CaseName => options.detection_tier != Tier::Safest && linking.bare_mentions && case_ctx(),
        }
    })
}

fn alias_bare_vetoed(scan: &DocScan<'_>, start_ti: usize, eff_end_ti: usize, name_span: ByteSpan, acr_txt: &str, entry: AliasEntry) -> bool {
    let toks = &scan.tokens;
    let in_book = entry.authority.is_legislation() && ((scan.is_kind(eff_end_ti, TokKind::Colon) && scan.is_cap(eff_end_ti + 1)) || (start_ti >= 3 && scan.is_word_ci(start_ti - 1, "the") && scan.is_word_any(start_ti - 2, &["of", "on", "between"]) && scan.is_word_any(start_ti - 3, &["review", "commentary", "interactions", "analysis", "handbook", "guide"])));
    let bad_acro = entry.upper_only && entry.authority.is_legislation() && (name_span.len() < 3 || (start_ti > 0 && scan.is_word_any(start_ti - 1, &["a", "an", "any", "each", "every", "for"]))
        || (scan.is_num_le(eff_end_ti, 2) && !toks[eff_end_ti].has(tok_flags::NEWLINE_BEFORE) && toks.get(eff_end_ti + 1).is_some_and(|t| t.kind == TokKind::Word && crate::v2::vocab::is_month(t.slice(scan.text))))
        || is_glued_dash_word(toks, eff_end_ti)
        || (tok_word_nonl(scan, eff_end_ti, |t, _| t.has(tok_flags::STARTS_UPPER) && !t.has(tok_flags::ALL_UPPER)) && tok_word_nonl(scan, eff_end_ti + 1, |t, _| t.has(tok_flags::STARTS_UPPER))));
    let is_court = matches!(acr_txt, "ECHR" | "ECtHR" | "CJEU" | "ICJ" | "ICC" | "WTO");
    (is_court && acr_txt != "ECHR") || in_book || bad_acro
        || (is_court && (start_ti.saturating_sub(4)..start_ti).any(|k| scan.is_word_any(k, COURT_CTX_WORDS) || scan.is_word_any(k, &["practice", "before", "institutions", "caselaw"])))
        || (entry.upper_only && tok_word_nonl(scan, eff_end_ti, |nx, nw| !nx.has(tok_flags::STARTS_UPPER) && (in_word_list("attributive_roles", nw) || (is_court && (matches_ascii_ci(nw, COURT_CTX_WORDS) || matches_ascii_ci(nw, &["held", "stated", "ruled", "imposed", "found", "concluded", "decided", "observed", "noted", "emphasized", "emphasised", "case", "cases"]))))))
}
fn has_case_ref_context(scan: &DocScan<'_>, start_ti: usize, end_ti: usize, floor_byte: usize) -> bool {
    let toks = &scan.tokens;
    if toks.iter().take(end_ti).skip(start_ti).any(|tok| tok.kind == TokKind::Word && matches!(tok.slice(scan.text), "v" | "vs" | "versus" | "c")) { return true; }
    if start_ti > 0 && (toks[start_ti - 1].start as usize) >= floor_byte {
        let mut p = start_ti - 1;
        if p > 0 && matches!(toks[p].kind, TokKind::Dot | TokKind::Comma | TokKind::QuoteOpen | TokKind::QuoteStraight) { p -= 1; }
        if !toks[p].has(tok_flags::NEWLINE_BEFORE) && scan.is_word_any(p, &["in", "see", "cf", "contra", "accord", "compare", "citing", "quoting", "following", "applying", "applied", "distinguished", "distinguishing", "overruled", "reversing", "affirming", "under", "per", "dans", "voir", "suivant"]) { return true; }
    }
    tok_word_nonl(scan, end_ti, |_, w| matches_ascii_ci(w, &["held", "established", "decided", "ruled", "found", "confirmed", "affirmed", "recognized", "recognised", "explained", "concluded", "considered", "addressed", "concerned", "stands", "applies", "governs", "requires", "sets"]))
}

#[inline] pub(crate) fn pre_locator_floor(scan: &DocScan<'_>, min_floor: usize, target_start: usize) -> usize {
    let mut para_f = scan.para_floor(target_start);
    if para_f > min_floor {
        let pt = scan.tok_at_or_after(para_f);
        if pt > 0 && pt < scan.tokens.len() && scan.tokens[pt].kind == TokKind::Number && (matches!(scan.tokens[pt - 1].kind, TokKind::Pilcrow) || is_pin_label_tok(scan, pt - 1)) && (scan.tokens[pt - 1].start as usize) >= min_floor { para_f = scan.tokens[pt - 1].start as usize; }
    }
    min_floor.max(para_f)
}
#[inline] fn has_pre_prep_before(scan: &DocScan<'_>, target_ti: usize) -> bool {
    let (toks, bytes, mut k, lo) = (&scan.tokens, scan.text.as_bytes(), target_ti, target_ti.saturating_sub(8));
    while k > lo {
        k -= 1;
        let tk = toks[k];
        if tk.kind == TokKind::Word && (2..=5).contains(&tk.len) && matches!(bytes[tk.start as usize] | 0x20, b'o' | b't' | b'u' | b'i' | b'd') && matches_ascii_ci(tk.slice(scan.text), PRE_PREPS) { return true; }
        if matches!(tk.kind, TokKind::Semi | TokKind::Colon) || tk.has(tok_flags::BLANK_LINE_BEFORE) { break; }
    }
    false
}

/// Shared `of/in[/to] [the] <provision>` chaining loop across pre-locator, note bare, and body bare provision scans.
fn chain_of_provisions(scan: &DocScan<'_>, mut cur: (usize, usize, ByteSpan), limit: usize, (preps, require_label, max_steps): (&[&str], bool, usize), pins_arena: &mut Vec<ParsedPin>) -> (usize, usize, ByteSpan) {
    let toks = &scan.tokens;
    for _ in 0..max_steps {
        if !(cur.0 < toks.len() && (toks[cur.0].start as usize) < limit && scan.is_word_any(cur.0, preps)) { break; }
        let is_to = scan.is_word_ci(cur.0, "to");
        let prev_kind = pins_arena.last().map(|p| p.kind);
        let nxt = cur.0 + 1 + usize::from(scan.is_word_ci(cur.0 + 1, "the"));
        if !require_label || is_pin_label_tok(scan, nxt) {
            let pm = pins_arena.len();
            if let Some((nt2, eb2, sp2)) = attach::try_consume_pinpoint_group(scan, nxt, limit, attach::PinGroupOpts { is_leg: require_label, ..attach::PinGroupOpts::PLAIN }, pins_arena) {
                if is_to && prev_kind.is_some() && pins_arena.get(pm).is_some_and(|p| Some(p.kind) != prev_kind) {
                    pins_arena.truncate(pm);
                    break;
                }
                cur = (nt2, eb2, cur.2.union(sp2)); continue;
            }
        }
        break;
    }
    cur
}

pub(crate) fn parse_pre_locator_before(scan: &DocScan<'_>, floor_byte: usize, target_ti: usize, allow_direct: bool, pins_arena: &mut Vec<ParsedPin>) -> Option<(ByteSpan, ByteSpan)> {
    let (toks, floor_ti) = (&scan.tokens, scan.tok_at_or_after(floor_byte));
    if target_ti <= floor_ti { return None; }
    let (mut prep_end, is_acro) = (target_ti, toks.get(target_ti).is_some_and(|t| t.kind == TokKind::Word && t.has(tok_flags::ALL_UPPER) && (2..=6).contains(&t.len)));
    for _ in 0..6 {
        let prev = prep_end;
        if prep_end > floor_ti {
            let p1 = toks[prep_end - 1];
            if matches!(p1.kind, TokKind::QuoteOpen | TokKind::QuoteStraight) || p1.has(tok_flags::IS_YEAR) || scan.is_word_any(prep_end - 1, &["the", "that", "this", "said", "same", "our", "la", "le", "les", "amended", "applicable", "relevant", "present", "existing", "international"]) || (is_acro && scan.is_word_any(prep_end - 1, &["commonwealth", "federal", "state", "provincial", "national"])) { prep_end -= 1; }
            else if p1.kind == TokKind::QuoteClose && prep_end >= floor_ti + 2 && scan.is_word_ci(prep_end - 2, "l") { prep_end -= 2; }
        }
        if prep_end == prev { break; }
    }
    let (mut had_prep, mut lim_ti) = (false, prep_end);
    if prep_end > floor_ti && scan.is_word_any(prep_end - 1, PRE_PREPS) {
        had_prep = true; lim_ti = prep_end - 1 - usize::from(prep_end - 1 > floor_ti && toks[prep_end - 2].kind == TokKind::LBracket);
    }
    if (!had_prep && !allow_direct) || lim_ti <= floor_ti { return None; }
    if !had_prep && allow_direct {
        if prep_end < target_ti && toks[lim_ti - 1].kind == TokKind::Comma { return None; }
        if prep_end == target_ti && is_acro && toks[lim_ti - 1].kind == TokKind::Comma { lim_ti -= 1; if lim_ti <= floor_ti { return None; } }
    }
    if toks[lim_ti - 1].kind == TokKind::Semi || (!had_prep && toks[target_ti].has(tok_flags::BLANK_LINE_BEFORE)) { return None; }
    let lim_b = toks[lim_ti].start as usize;
    if had_prep && scan.is_word_ci(lim_ti - 1, "preamble") { let sp = toks[lim_ti - 1].span(); pins_arena.push(ParsedPin { kind: PinpointKind::Preamble, span: sp, first: sp, last: None }); return Some((sp, sp)); }
    if lim_ti >= floor_ti + 2 && scan.is_word_any(lim_ti - 1, &["schedule", "schedules", "sched"]) && toks[lim_ti - 2].kind == TokKind::Word && { let w = toks[lim_ti - 2].slice(scan.text); is_ordinal_word(w) || matches_ascii_ci(w, &["last", "final"]) } {
        let (ord_sp, sp) = (toks[lim_ti - 2].span(), ByteSpan::new(toks[lim_ti - 2].start as usize, toks[lim_ti - 1].end()));
        pins_arena.push(ParsedPin { kind: PinpointKind::Schedule, span: sp, first: ord_sp, last: None }); return Some((sp, sp));
    }
    let mut end_ti = lim_ti - 1;
    while end_ti > floor_ti && matches!(toks[end_ti].kind, TokKind::Comma | TokKind::Dot) { end_ti -= 1; }
    let et = toks[end_ti];
    let valid_end = matches!(et.kind, TokKind::Number | TokKind::RParen | TokKind::RBracket | TokKind::OtherPunct)
        || (et.kind == TokKind::Word && (et.len <= 3 || et.slice(scan.text).bytes().any(|b| b.is_ascii_digit()) || is_roman_ascii(et.slice(scan.text), 7) || matches_ascii_ci(et.slice(scan.text), &["seqq", "quater", "quinquies"]) || (end_ti > floor_ti && toks[end_ti - 1].kind == TokKind::Dot && !et.has(tok_flags::SPACE_BEFORE))));
    if !valid_end { return None; }
    let is_lbl = |k: usize| toks[k].kind == TokKind::Pilcrow || is_pin_label_tok(scan, k);
    let (search_lo, mut cands, mut nc) = (lim_ti.saturating_sub(22).max(floor_ti), [0usize; 6], 0usize);
    for k in (search_lo..lim_ti).rev() {
        let tk = toks[k];
        if matches!(tk.kind, TokKind::Semi | TokKind::Colon) { break; }
        if is_lbl(k) && nc < cands.len() { cands[nc] = k; nc += 1; }
        if tk.has(tok_flags::BLANK_LINE_BEFORE) && !(tk.kind == TokKind::Number && k > search_lo && is_lbl(k - 1)) { break; }
    }
    for &st_ti in cands[..nc].iter().rev() {
        let pm = pins_arena.len();
        let Some((nt, eb, sp)) = attach::try_consume_pinpoint_group(scan, st_ti, lim_b, attach::PinGroupOpts::PLAIN, pins_arena) else { pins_arena.truncate(pm); continue; };
        let (next_t, end_b, pin_sp) = chain_of_provisions(scan, (nt, eb, sp), lim_b, (&["of", "to", "in"], false, 3), pins_arena);
        if scan.text.get(end_b..lim_b).unwrap_or("x").trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ')')).is_empty() && next_t <= lim_ti && pins_arena.len() > pm { return Some((ByteSpan::new(toks[st_ti].start as usize, end_b), pin_sp)); }
        pins_arena.truncate(pm);
    }
    None
}

// -- 5. Bare Provision References (Shared Guards & Emitter Across Footnotes & Body) --

/// Shared prefix validity checks for bare provision labels across footnotes and body prose
/// (including accuracy fix (b): ported `R. (2d)` / `(3d)` guard to footnotes!).
pub(super) fn bare_prov_prefix_ok(scan: &DocScan<'_>, ti: usize, t: Token) -> bool {
    let (toks, bytes, sb) = (&scan.tokens, scan.text.as_bytes(), t.start);
    let prev_b = (sb > 0).then(|| bytes[sb as usize - 1]);
    if prev_b.is_some_and(|b| matches!(b, b'/' | b'-') || b.is_ascii_alphanumeric() || (b == b'\'' && sb >= 2 && bytes[sb as usize - 2].is_ascii_alphanumeric())) { return false; }
    if t.kind == TokKind::Word && !t.has(tok_flags::SPACE_BEFORE) && ti > 0 && !matches!(toks[ti - 1].kind, TokKind::LParen | TokKind::LBracket | TokKind::Comma | TokKind::Semi | TokKind::QuoteOpen | TokKind::QuoteStraight) { return false; }
    if t.kind == TokKind::Word && t.slice(scan.text).eq_ignore_ascii_case("s") && ti >= 2 && matches!(toks[ti - 1].kind, TokKind::QuoteStraight | TokKind::QuoteClose) && !toks[ti - 1].has(tok_flags::SPACE_BEFORE) && toks[ti - 2].kind == TokKind::Word { return false; }
    !(t.len == 1 && bytes[sb as usize] == b'R' && (scan.is_word_any(ti + 1, &["v", "c"]) || { let rp = scan.skip_dot(ti + 1); scan.is_kind(rp, TokKind::LParen) && scan.is_num_le(rp + 1, 1) && toks.get(rp + 2).is_some_and(|nx| !nx.has(tok_flags::SPACE_BEFORE) && matches_ascii_ci(nx.slice(scan.text), &["d", "nd", "rd", "th"])) }))
}
/// Shared post-match FP guards across footnotes and body prose (including accuracy fix (b)).
pub(super) fn bare_prov_post_ok(scan: &DocScan<'_>, (next_t, t, sp, end_b): (usize, Token, ByteSpan, usize), new_pins: &[ParsedPin], body: bool) -> bool {
    let (toks, bytes, raw_sp, sb) = (&scan.tokens, scan.text.as_bytes(), sp.slice(scan.text), t.start as usize);
    let tail = scan.text.get(end_b..window_end(scan.text, end_b, 48)).unwrap_or("").trim_start_matches([' ', '\t', ',']);
    if (bytes.get(end_b) == Some(&b'.') && bytes.get(end_b + 1).is_some_and(u8::is_ascii_uppercase))
        || toks.get(next_t).is_some_and(|nx| nx.kind == TokKind::LBracket && !nx.has(tok_flags::SPACE_BEFORE)) || tail_starts_with_of(tail) { return false; }
    let sec_like = t.kind == TokKind::Section || (t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), &["s", "ss", "sec", "section", "sections"]));
    let tail_dir = starts_ascii_ci(tail, &["above", "below"]) || tail.strip_prefix('(').and_then(|r| r.split_once(')')).is_some_and(|(inner, after)| starts_ascii_ci(inner.trim_start(), &["above", "below"]) || starts_ascii_ci(after.trim_start_matches([' ', '\t', ',']), &["above", "below"]));
    if (sec_like && (tail_dir || contains_any_ascii_ci(&scan.text[window_start(scan.text, sb, if body { 28 } else { 24 })..sb], &[b"see below", b"discussed in"]))) || is_internal_self_ref(tail) { return false; }
    if t.kind == TokKind::Word {
        let tw = t.slice(scan.text);
        if matches_ascii_ci(tw, &["reg", "regs", "regulation", "regulations"]) && ((toks.get(next_t).is_some_and(|nx| nx.kind == TokKind::Slash && !nx.has(tok_flags::SPACE_BEFORE)) && toks.get(next_t + 1).is_some_and(|ny| ny.kind == TokKind::Number && matches!(ny.len, 2 | 4))) || raw_sp.rsplit_once('/').is_some_and(|(_, r)| matches!(r.len(), 2 | 4) && r.bytes().all(|b| b.is_ascii_digit())) || raw_sp.rsplit_once('-').is_some_and(|(_, r)| r.len() >= 3 && r.bytes().all(|b| b.is_ascii_digit()))) { return false; }
        if tw.eq_ignore_ascii_case("ord") && (toks.get(next_t).is_some_and(|nx| nx.kind == TokKind::Word && is_en_fr_it_month(nx.slice(scan.text))) || (scan.is_kind(next_t, TokKind::Slash) && scan.is_year(next_t + 1))) { return false; }
    }
    // Reject ALL-CAPS statutory text section headings at line start (`SEC. 3.\n` / `SECTION 3.\n`).
    if body && t.kind == TokKind::Word && t.has(tok_flags::ALL_UPPER) && t.has(tok_flags::NEWLINE_BEFORE)
        && matches!(t.slice(scan.text), "SEC" | "SECTION" | "ART" | "ARTICLE")
        && bytes.get(end_b) == Some(&b'.')
        && bytes.get(end_b + 1).is_some_and(|&b| matches!(b, b'\n' | b'\r') || (b == b' ' && bytes.get(end_b + 2) == Some(&b'-')))
    { return false; }
    // Reject title-cased bare provision words embedded inside a quoted article/short-form title
    // (e.g. `Young, “Section 7”`, `“The Other Section 7”`, `“Section 7”, supra`).
    if body && t.kind == TokKind::Word && t.len >= 4 && bytes[sb].is_ascii_uppercase() && !t.has(tok_flags::ALL_UPPER)
        && scan.text.get(end_b..).is_some_and(|r| r.starts_with(['"', '\u{201d}']))
    {
        let q_ch = scan.text[end_b..].chars().next().unwrap_or('"');
        let open_q = if q_ch == '\u{201d}' { '\u{201c}' } else { '"' };
        let pre_q = scan.text.get(window_start(scan.text, sb, 48)..sb).unwrap_or("");
        if let Some(oq) = pre_q.rfind(open_q) {
            let inner_pre = pre_q[oq + open_q.len_utf8()..].trim();
            if !inner_pre.contains('\n') {
                let pre_comma = pre_q[..oq].trim_end().ends_with(',');
                let inner_title = !inner_pre.is_empty()
                    && inner_pre.split_whitespace().count() <= 5
                    && inner_pre.split_whitespace().next_back().is_some_and(|w| !matches_ascii_ci(w, &["under", "in", "of", "to", "by", "see", "per", "for", "apply", "applies", "violates", "pursuant", "with", "from"]));
                let after_q = scan.text.get(end_b + q_ch.len_utf8()..window_end(scan.text, end_b + q_ch.len_utf8(), 24)).unwrap_or("").trim_start_matches([' ', '\t', ',']);
                let post_bib = starts_ascii_ci(after_q, &["supra", "at ", "note ", "("]);
                if pre_comma || inner_title || post_bib { return false; }
            }
        }
    }
    if new_pins.len() == 1 && ((t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), if body { &BARE_SOLO_BLOCK[..13] } else { BARE_SOLO_BLOCK })) || (body && new_pins[0].kind == PinpointKind::Paragraph)) { return false; }
    if !body { return true; }
    !(starts_ascii_ci(raw_sp, &["section "]) && (starts_ascii_ci(tail, &["examines ", "reviews ", "contends ", "argues ", "discusses ", "proposes ", "explores ", "addresses ", "outlines ", "concludes ", "turns ", "introduces ", "presents ", "focuses ", "sets out ", "analyses ", "analyzes ", "considers ", "provides an overview", "begins ", "summarises ", "summarizes ", "we ", "i ", "this paper ", "this article ", "this chapter ", "ministry of", "department of"]) || contains_ascii_ci(char_prefix(tail, 24), b"prohibition"))
        || starts_ascii_ci(tail, &["conference", "statement", "drugs", "prescriptions", "medication", "substances", "prohibition"])
        || tok_word_nonl(scan, next_t, |_, w| matches_ascii_ci(w, &["block", "sd", "survey"])) || tok_word_nonl(scan, next_t + 1, |_, w| matches_ascii_ci(w, &["block", "survey"]))
        || (t.kind == TokKind::Word && matches_ascii_ci(t.slice(scan.text), &["par", "pars", "sch", "schedule", "cl", "clause", "clauses"]) && contains_any_ascii_ci(&scan.text[window_start(scan.text, sb, 64)..sb], &[b"affidavit", b"exhibit", b"annexure", b"contract", b"agreement", b"lease", b"policy", b"charterparty"])))
}
/// Shared emission kernel for `find_note_bare_locators` and `find_body_bare_provisions`.
fn try_emit_bare_prov_at(scan: &DocScan<'_>, ti: usize, t: Token, limit: usize, body: bool, out: &mut BareOut<'_>) -> Option<(usize, ByteSpan)> {
    let pm = out.pins.len();
    let (nt, eb, psp) = attach::try_consume_pinpoint_group(scan, ti, limit, attach::PinGroupOpts::LEG, out.pins)?;
    let (next_t, end_b, pin_sp) = chain_of_provisions(scan, (nt, eb, psp), limit, (&["of", "in"], true, 2), out.pins);
    let sp = ByteSpan::new(t.start as usize, end_b);
    if out.pins.len() > pm && !is_adjacent_to_taken(scan.text, out.taken, sp) && (body || !TakenSet::overlaps(out.taken, sp)) && bare_prov_post_ok(scan, (next_t, t, sp, end_b), &out.pins[pm..], body) {
        emit_ref_cite(out.pending, sp, CiteKind::Ref(if body { RefCite::BareProvision } else { RefCite::BareLocator }), pm, out.pins.len() - pm, Some(pin_sp), if body { "bare_provision_reference" } else { "bare_locator" });
        return Some((next_t, sp));
    }
    out.pins.truncate(pm); None
}

fn find_note_bare_locators(scan: &DocScan<'_>, notes: &[NoteRange], pins_arena: &mut Vec<ParsedPin>, taken: &mut Vec<ByteSpan>, pending_taken: &mut Vec<ByteSpan>, pending: &mut Vec<ParsedCite>) {
    let (toks, provs, bytes) = (&scan.tokens, &scan.prov_tokens, scan.text.as_bytes());
    if provs.is_empty() { return; }
    for_each_note(scan, notes, taken, pending_taken, |ns, ne, taken, pt| {
        let (mut pi, mut min_ti, mut last_end) = (provs.partition_point(|&ti| (toks[ti as usize].start as usize) < ns), 0usize, 0u32);
        while pi < provs.len() {
            let ti = provs[pi] as usize; pi += 1;
            if ti < min_ti { continue; }
            let (t, sb) = (toks[ti], toks[ti].start);
            if (sb as usize) >= ne { break; }
            if sb < last_end || (t.kind == TokKind::Word && !is_prov_tok_valid_at(scan, ti, t.slice(scan.text))) || TakenSet::overlaps(taken, t.span()) || !bare_prov_prefix_ok(scan, ti, t)
                || (t.len == 1 && matches!(bytes[sb as usize], b's' | b'S') && ti > 0 && toks[ti - 1].kind == TokKind::Number && !t.has(tok_flags::SPACE_BEFORE))
                || !((ti + 1..(ti + 6).min(toks.len())).any(|k| toks[k].kind == TokKind::Number || (toks[k].kind == TokKind::Word && (bytes[toks[k].start as usize].is_ascii_digit() || is_roman_container_tok(toks[k].slice(scan.text))))) || has_paren_letter_prov_chain(scan, ti))
            { continue; }
            let mut out = BareOut { taken, pins: pins_arena, pending };
            if let Some((next_t, sp)) = try_emit_bare_prov_at(scan, ti, t, TakenSet::next_start(taken, sb, ne), false, &mut out) { pt.push(sp); last_end = sp.end; min_ti = next_t; }
        }
    });
}
fn find_body_bare_provisions(scan: &DocScan<'_>, start_byte: usize, notes: &[NoteRange], leg_ends: &[u32], pins_arena: &mut Vec<ParsedPin>, taken: &[ByteSpan], pending: &mut Vec<ParsedCite>) {
    let (toks, provs, bytes) = (&scan.tokens, &scan.prov_tokens, scan.text.as_bytes());
    if provs.is_empty() { return; }
    let mut pi = provs.partition_point(|&ti| (toks[ti as usize].start as usize) < start_byte);
    let (mut min_ti, mut tc, mut nc, mut lc, mut pc, mut latest_end) = (0usize, 0usize, 0usize, 0usize, 0usize, 0u32);
    let mut out = BareOut { taken, pins: pins_arena, pending };
    while pi < provs.len() {
        let ti = provs[pi] as usize; pi += 1;
        if ti < min_ti || toks[ti].kind == TokKind::Pilcrow { continue; }
        let (t, sb) = (toks[ti], toks[ti].start);
        while lc < leg_ends.len() && leg_ends[lc] <= sb { lc += 1; }
        let last_leg = if lc > 0 { leg_ends[lc - 1] } else { 0 };
        if last_leg == 0 {
            if let Some(&tb) = leg_ends.get(lc) { pi += provs[pi..].partition_point(|&pti| toks[pti as usize].start < tb); continue; } break;
        }
        let far_from_leg = sb.saturating_sub(last_leg) > 2_500 && !(latest_end > 0 && sb.saturating_sub(latest_end) <= 2_500 && sb.saturating_sub(last_leg) <= 12_000);
        if far_from_leg {
            // Beyond the 2.5 KB / 12 KB window, still allow unambiguous statutory forms (`s.`, `ss.`, `sec.`, `sub-s.`,
            // `subsection`, `§`, `art.`, `reg.`, or capitalized `Section`/`Article`/`Regulation` with subsection parens or alphanumeric like `73ABA`)
            // while keeping bare lowercase `section 2` / `clause 4` / `rule 5` gated to avoid academic paper section noise.
            let is_strong_stat = t.kind == TokKind::Section || (t.kind == TokKind::Word && {
                let tw = t.slice(scan.text);
                matches_ascii_ci(tw, &["s", "ss", "sec", "secs", "sub", "subs", "subsec", "subsection", "subsections", "art", "arts", "reg", "regs"])
                    || (t.has(tok_flags::STARTS_UPPER) && matches_ascii_ci(tw, &["section", "sections", "article", "articles", "regulation", "regulations"])
                        && (ti + 1..=(ti + 3).min(toks.len().saturating_sub(1))).any(|k| !toks[k].has(tok_flags::NEWLINE_BEFORE) && (toks[k].kind == TokKind::LParen || (toks[k].kind == TokKind::Word && bytes[toks[k].start as usize].is_ascii_digit()))))
            });
            if !is_strong_stat { continue; }
        }
        if t.kind == TokKind::Word && !is_prov_tok_valid_at(scan, ti, t.slice(scan.text)) { continue; }
        while nc < notes.len() && notes[nc].end <= sb as usize { nc += 1; }
        if notes.get(nc).is_some_and(|n| n.start <= sb as usize && (sb as usize) < n.end) { continue; }
        advance_taken(out.taken, &mut tc, sb);
        if out.taken.get(tc).is_some_and(|sp| sp.start <= sb && sb < sp.end) || !bare_prov_prefix_ok(scan, ti, t) { continue; }
        if scan.is_word_ci(ti, "rule") && toks.get(ti + 1).is_some_and(|nx| nx.kind == TokKind::LBracket && nx.has(tok_flags::NEWLINE_BEFORE)) { continue; }
        if matches!(bytes[sb as usize], b's' | b'S' | b'r' | b'R') && ((sb >= 2 && bytes[sb as usize - 1] == b'.' && bytes[sb as usize - 2].is_ascii_alphabetic()) || (t.len == 1 && bytes[sb as usize] == b'R' && ti > 0 && toks[ti - 1].kind == TokKind::Word && toks[ti - 1].len == 1 && toks[ti - 1].has(tok_flags::ALL_UPPER) && !t.has(tok_flags::NEWLINE_BEFORE))) { continue; }
        let mut vt_i = skip_glued_dot(scan, ti + 1 + if is_sub_tok(t, scan.text) { 1 + usize::from(toks.get(ti + 1).is_some_and(|x| x.kind == TokKind::Dash && !x.has(tok_flags::SPACE_BEFORE))) } else { 0 });
        if scan.is_word_any(vt_i, &["no", "nos"]) { vt_i = skip_glued_dot(scan, vt_i + 1); }
        if !toks.get(vt_i).is_some_and(|vt| !vt.has(tok_flags::BLANK_LINE_BEFORE) && match vt.kind { TokKind::Number => true, TokKind::LParen => toks.get(vt_i + 1).is_some_and(|x| x.kind == TokKind::Number) || has_paren_letter_prov_chain(scan, ti), TokKind::Word => bytes[vt.start as usize].is_ascii_digit() || is_roman_container_tok(vt.slice(scan.text)), _ => false }) { continue; }
        if (ti.saturating_sub(3)..ti).any(|k| !toks[k].has(tok_flags::NEWLINE_BEFORE) && scan.is_word_any(k, &["lot", "blk", "block", "plan", "parcel", "concession", "survey", "dp"])) { continue; }
        if t.has(tok_flags::ALL_UPPER) && t.len >= 4 && toks.get(ti + 1).is_some_and(|nx| nx.kind == TokKind::Number && !nx.has(tok_flags::NEWLINE_BEFORE)) && tok_word_nonl(scan, ti + 2, |x, _| x.has(tok_flags::ALL_UPPER) && x.len >= 3) { continue; }
        if t.len == 1 && bytes[sb as usize] == b'S' && toks.get(ti + 1).is_some_and(|nx| !nx.has(tok_flags::SPACE_BEFORE) && nx.kind == TokKind::Number) && contains_any_ascii_ci(scan.text.get(toks[ti + 1].end()..window_end(scan.text, toks[ti + 1].end(), 24)).unwrap_or(""), &[b"drug", b"prescription", b"poison"]) { continue; }
        while pc < scan.para_starts.len() && (scan.para_starts[pc] as usize) <= sb as usize { pc += 1; }
        let limit = out.taken.get(tc).map_or(scan.text.len(), |sp| sp.start as usize).min(scan.para_starts.get(pc).map_or(scan.text.len(), |&s| s as usize)).min(window_end(scan.text, sb as usize, 160));
        if let Some((next_t, sp)) = try_emit_bare_prov_at(scan, ti, t, limit, true, &mut out) { latest_end = sp.end; min_ti = next_t; }
    }
}

#[inline] fn is_en_fr_it_month(w: &str) -> bool { crate::v2::vocab::is_month(w) || matches_ascii_ci(w, &["gennaio", "febbraio", "marzo", "aprile", "maggio", "giugno", "luglio", "agosto", "settembre", "ottobre", "novembre", "dicembre"]) }
#[inline] pub(super) fn is_roman_container_tok(s: &str) -> bool { is_roman_ascii(s, 7) && !s.bytes().any(|b| b.is_ascii_lowercase()) }

fn has_paren_letter_prov_chain(scan: &DocScan<'_>, ti: usize) -> bool {
    let (toks, p) = (&scan.tokens, skip_glued_dot(scan, ti + 1));
    if !toks.get(p).is_some_and(|t| t.kind == TokKind::LParen && !t.has(tok_flags::BLANK_LINE_BEFORE)) { return false; }
    for (k, tok) in toks.iter().enumerate().take((p + 20).min(toks.len())).skip(p + 1) {
        if tok.has(tok_flags::BLANK_LINE_BEFORE) || matches!(tok.kind, TokKind::Semi | TokKind::Dot) { break; }
        if scan.is_word_any(k, &["of", "in"]) && is_pin_label_tok(scan, k + 1 + usize::from(scan.is_word_ci(k + 1, "the"))) { return true; }
    }
    false
}

pub(super) fn is_prov_tok_valid_at(scan: &DocScan<'_>, ti: usize, w: &str) -> bool {
    let b0 = w.as_bytes()[0] | 0x20;
    if b0 == b'o' && matches!(w.len(), 1 | 5) {
        return scan.tokens.get(ti + 1).is_some_and(|nx| !nx.has(tok_flags::NEWLINE_BEFORE) && ((nx.kind == TokKind::Number && nx.len <= 3 && !nx.has(tok_flags::IS_YEAR))
            || (nx.kind == TokKind::Word && is_roman_container_tok(nx.slice(scan.text)) && !(nx.slice(scan.text) == "I" && (!w.starts_with('O') || scan.tokens.get(ti + 2).is_some_and(|n2| n2.kind == TokKind::Word && !n2.has(tok_flags::STARTS_UPPER)))))));
    }
    if b0 == b's' && is_sub_tok(scan.tokens[ti], scan.text) {
        let hyphen = scan.tokens.get(ti + 1).is_some_and(|x| x.kind == TokKind::Dash && !x.has(tok_flags::SPACE_BEFORE)) && scan.tokens.get(ti + 2).is_some_and(|x| x.kind == TokKind::Word && !x.has(tok_flags::SPACE_BEFORE) && matches_ascii_ci(x.slice(scan.text), &["s", "ss", "sec", "section", "sections", "cl", "clause", "clauses", "reg", "regulation", "regulations", "rule", "rules", "para"]));
        let space = tok_word_nonl(scan, ti + 1, |_, s| matches_ascii_ci(s, &["section", "sections", "rule", "rules", "clause", "clauses", "regulation", "regulations"]));
        return hyphen || space;
    }
    true
}
#[inline] fn is_all_caps_stop_or_roman(w: &str) -> bool {
    is_roman_container_tok(w) || (w.len() <= 4 && w.ends_with(['A', 'B']) && is_roman_container_tok(&w[..w.len() - 1]))
        || matches!(w, "THE" | "THAT" | "THIS" | "THESE" | "THOSE" | "WHICH" | "WHO" | "WHAT" | "WHERE" | "WHEN" | "WHILE" | "UNDER" | "WITH" | "FROM" | "INTO" | "ONTO" | "UPON" | "OVER" | "ABOVE" | "BELOW" | "BEFORE" | "AFTER" | "BETWEEN" | "AGAINST" | "WITHOUT" | "WITHIN" | "THROUGH" | "DURING" | "ABOUT" | "SINCE" | "UNTIL" | "UNLESS" | "PART" | "PARTS" | "SECTION" | "SECTIONS" | "ARTICLE" | "ARTICLES" | "ORDER" | "ORDERS" | "RULE" | "RULES" | "CLAUSE" | "CLAUSES" | "SCHEDULE" | "CHAPTER" | "DIVISION" | "PARAGRAPH" | "APPEAL" | "COURT" | "ACT" | "LAW" | "CODE" | "SHALL" | "MUST" | "WILL" | "BEING" | "HAVING" | "SAID" | "SUCH" | "EACH" | "EVERY" | "OTHER" | "BOTH" | "ONLY" | "ALSO" | "THEN" | "THERE" | "HERE" | "AND" | "FOR" | "NOT" | "BUT" | "NOR" | "ALL" | "ANY" | "ARE" | "WAS" | "WERE" | "HAS" | "HAVE" | "HAD" | "MAY" | "CAN" | "ITS" | "THEIR" | "OUR" | "YOUR" | "HIS" | "HER" | "ONE" | "TWO" | "THREE" | "SEE" | "PER" | "VIA" | "RE" | "NO" | "NOS")
}

fn try_emit_provision_anchored_acronym(scan: &DocScan<'_>, ti: usize, cur: (usize, u32), a: &mut Arenas<'_>) -> Option<u32> {
    let (toks, (tc, last_end), mut end_ti) = (&scan.tokens, cur, ti + 1);
    if scan.is_num_le(end_ti, 2) && !toks[end_ti].has(tok_flags::NEWLINE_BEFORE) && ti > 0 && scan.is_word_any(ti - 1, &["of", "the", "under", "in"]) { end_ti += 1; }
    let name_span = scan.tok_span(ti, end_ti);
    if name_span.start < last_end || TakenSet::overlaps(&a.rs.taken, name_span) || has_leg_deriv_next(scan, end_ti, true, false) { return None; }
    let win = Win::at(scan, &a.rs.taken, tc, last_end, name_span, 80);
    if let Some(end) = try_emit_pre_of_named(scan, win, PreSpec { target_ti: ti, style: name_span, eff_end: name_span.end as usize, allow_direct: false, ref_kind: RefCite::PreOfNamed { authority: Authority::Statute }, year_num: None, reason: "pre_of_named_source", short_limit: None }, a) { return Some(end); }
    let next_i = scan.skip_comma(end_ti);
    if !toks.get(next_i).is_some_and(|x| !x.has(tok_flags::NEWLINE_BEFORE) && (x.kind == TokKind::Section || (x.kind == TokKind::Word && matches_ascii_ci(x.slice(scan.text), &["s", "ss", "sec", "section", "sections", "art", "arts", "article", "articles", "reg", "regs", "regulation", "rule", "rules", "cl", "clause", "sch", "schedule"])))) { return None; }
    attach_and_maybe_commit(scan, (name_span, name_span), (CiteKind::Ref(RefCite::PreOfNamed { authority: Authority::Statute }), None, "pre_of_named_source"), (usize::MAX, true), win, a, |has_pin, _| has_pin)
}

#[inline] pub(super) fn tail_starts_with_of(tail: &str) -> bool {
    let check_of = |s: &str| {
        if !starts_ascii_ci(s, &["of ", "of\t", "of\n", "of\r"]) { return false; }
        let after = s[2..].trim_start();
        // Do not veto anaphoric intra-provision parents (`sub-s. (5) of that section`, `sub-s. (1) of the section`).
        if let Some(rest) = ["this ", "that ", "the "].iter().find_map(|&p| strip_prefix_ascii_ci(after, p)) {
            let w = rest.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
            if matches_ascii_ci(w, &["section", "subsection", "article", "clause", "rule", "regulation", "paragraph", "subrule", "subclause"]) {
                return false;
            }
        }
        true
    };
    check_of(tail) || tail.strip_prefix('(').and_then(|rest| rest.split_once(')')).is_some_and(|(inner, after)| inner.len() <= 8 && !inner.contains('(') && check_of(after.trim_start_matches([' ', '\t', ','])))
}
fn is_adjacent_to_taken(text: &str, taken: &[ByteSpan], sp: ByteSpan) -> bool {
    let joined_prev = |gap: &str| matches!(gap.trim_matches(|c: char| c.is_whitespace() || c == ','), "" | "at");
    let joined_next = |gap: &str| matches!(gap.trim_matches(|c: char| c.is_whitespace() || ",:".contains(c)), "" | "at");
    let prev_e = TakenSet::prev_end(taken, sp.start);
    let next_s = TakenSet::next_start(taken, sp.end, text.len());
    (prev_e > 0 && text.get(prev_e..sp.start as usize).is_some_and(joined_prev)) || (next_s < text.len() && text.get(sp.end as usize..next_s).is_some_and(joined_next))
}

/// Bilingual structural self-reference check (`infra`, `of this judgment`, `de la présente décision`).
pub(super) fn is_internal_self_ref(tail: &str) -> bool {
    if starts_ascii_ci(tail, &["infra", "supra", "hereof", "herein"]) { return true; }
    if let Some(rest) = ["of this ", "of these ", "in this ", "in these "].iter().find_map(|&p| strip_prefix_ascii_ci(tail, p)) {
        let n = rest.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
        return matches_ascii_ci(n, &["judgment", "judgement", "decision", "order", "opinion", "paper", "article", "report", "chapter", "section", "essay", "thesis", "note", "brief", "factum", "submission", "reasons", "practice", "guideline", "guidelines", "circular", "guidance"]) || ((2..=6).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_uppercase()) && !matches!(n, "ACT" | "CODE" | "LAW" | "BILL"));
    }
    ["du présent ", "de la présente ", "de l'actuel ", "des présents ", "des présentes "].iter().find_map(|&p| strip_prefix_ascii_ci(tail, p)).is_some_and(|rest| {
        let n = rest.split(|c: char| !c.is_alphabetic()).next().unwrap_or("");
        ["jugement", "décision", "decision", "arrêt", "arret", "ordonnance", "article", "rapport", "chapitre", "mémoire", "memoire", "motifs"].iter().any(|w| n.eq_ignore_ascii_case(w))
    })
}
