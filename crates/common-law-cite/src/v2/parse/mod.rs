//! Stage 2: Token-level family parsers (`case`, `legislation`, `secondary`, `reference`),
//! precedence-lattice overlap reconciliation, and [`JurMask`] fast-path gating.

pub mod attach;
pub mod case;
pub(crate) mod cur;
pub mod legislation;
pub mod reference;
pub mod secondary;

use crate::model::{Authority, Form};
use crate::registry::Registry;
use crate::v2::ir::{ByteSpan, CiteKind, ParsedCite, ParsedParen, ParsedPin, SecCite};
use crate::v2::lex::{tok_flags as F, DocScan, TokKind as K};
use crate::v2::vocab::{fold_hash, fold_hash_word_ascii, vocab, Vocab};
use crate::Options;

/// Single-source 4-digit ASCII year parser shared by `legislation`, `case`, and `secondary`.
#[inline]
pub(crate) fn parse_year_range_i32(s: &str, lo: i32, hi: i32) -> Option<i32> {
    let b = s.as_bytes();
    if b.len() != 4 || !b.iter().all(u8::is_ascii_digit) { return None; }
    let y = (b[0] - b'0') as i32 * 1000 + (b[1] - b'0') as i32 * 100 + (b[2] - b'0') as i32 * 10 + (b[3] - b'0') as i32;
    (lo..=hi).contains(&y).then_some(y)
}

#[inline]
pub(crate) fn parse_year_i32(s: &str) -> Option<i32> { parse_year_range_i32(s, 1600, 2099) }

/// Compact 32-bit jurisdiction bitmask computed once per document from [`Options::jurisdictions`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JurMask { pub bits: u32, pub has_sub: bool }

impl JurMask {
    pub const CA: u32 = 1 << 0;  pub const US: u32 = 1 << 1;  pub const UK: u32 = 1 << 2;  pub const AU: u32 = 1 << 3;
    pub const NZ: u32 = 1 << 4;  pub const IE: u32 = 1 << 5;  pub const HK: u32 = 1 << 6;  pub const SG: u32 = 1 << 7;
    pub const ZA: u32 = 1 << 8;  pub const IN: u32 = 1 << 9;  pub const MY: u32 = 1 << 10; pub const KE: u32 = 1 << 11;
    pub const NG: u32 = 1 << 12; pub const PH: u32 = 1 << 13; pub const CARIB: u32 = 1 << 14; pub const BD: u32 = 1 << 15;
    pub const LK: u32 = 1 << 16; pub const MW: u32 = 1 << 17; pub const TZ: u32 = 1 << 18; pub const VU: u32 = 1 << 19;
    pub const EU: u32 = 1 << 20; pub const INT: u32 = 1 << 21; pub const PK: u32 = 1 << 22; pub const ZW: u32 = 1 << 23;
    pub const GH: u32 = 1 << 24; pub const UG: u32 = 1 << 25; pub const OTHER: u32 = 1 << 30;
    pub const ALL: Self = Self { bits: u32::MAX, has_sub: false };

    #[inline]
    pub fn bit_for_jurisdiction(jur: &str) -> u32 {
        let b = jur.as_bytes();
        let root_len = b.iter().position(|&c| c == b'-').unwrap_or(b.len());
        match root_len {
            2 => match (b[0] | 0x20, b[1] | 0x20) {
                (b'c', b'a') => Self::CA, (b'u', b's') => Self::US, (b'u', b'k') | (b'g', b'b') => Self::UK,
                (b'a', b'u') => Self::AU, (b'n', b'z') => Self::NZ, (b'i', b'e') => Self::IE,
                (b'h', b'k') => Self::HK, (b's', b'g') => Self::SG, (b'z', b'a') => Self::ZA,
                (b'i', b'n') => Self::IN, (b'm', b'y') => Self::MY, (b'k', b'e') => Self::KE,
                (b'n', b'g') => Self::NG, (b'p', b'h') => Self::PH, (b'b', b'd') => Self::BD,
                (b'l', b'k') => Self::LK, (b'm', b'w') => Self::MW, (b't', b'z') => Self::TZ,
                (b'v', b'u') => Self::VU, (b'e', b'u') => Self::EU, (b'p', b'k') => Self::PK,
                (b'z', b'w') => Self::ZW, (b'g', b'h') => Self::GH, (b'u', b'g') => Self::UG,
                (b'j', b'm') | (b't', b't') | (b'b', b'b') | (b'b', b'm') | (b'k', b'y') | (b'b', b's')
                | (b'a', b'g') | (b'g', b'y') | (b'b', b'z') | (b'l', b'c') | (b'v', b'c') | (b'g', b'd')
                | (b'd', b'm') | (b'k', b'n') => Self::CARIB,
                _ => Self::OTHER,
            },
            3 => match (b[0] | 0x20, b[1] | 0x20, b[2] | 0x20) {
                (b's', b'c', b't') | (b'n', b'i', b'r') => Self::UK,
                (b'c', b'c', b'j') => Self::CARIB,
                (b'i', b'n', b't') => Self::INT,
                _ => Self::OTHER,
            },
            5 if jur[..5].eq_ignore_ascii_case("carib") => Self::CARIB,
            _ => Self::OTHER,
        }
    }

    #[inline]
    pub fn from_options(options: &Options) -> Self {
        let Some(jurs) = options.jurisdictions.as_deref().filter(|j| !j.is_empty()) else { return Self::ALL };
        let (mut bits, mut has_sub) = (0u32, false);
        for j in jurs {
            let b = Self::bit_for_jurisdiction(j);
            if b == Self::OTHER { return Self::ALL; }
            has_sub |= j.contains('-') || b == Self::CARIB;
            bits |= b;
        }
        Self { bits, has_sub }
    }

    #[inline(always)] pub const fn is_all(self) -> bool { self.bits == u32::MAX }
    #[inline(always)] pub const fn has(self, bits: u32) -> bool { (self.bits & bits) != 0 }
}

#[inline]
fn surface_allowed(mask: Option<u32>, jm: JurMask, any_allowed: impl FnOnce() -> bool) -> bool {
    match mask {
        None | Some(0) => true,
        Some(m) if (m & jm.bits) == 0 => false,
        Some(_) if !jm.has_sub => true,
        Some(_) => any_allowed(),
    }
}

/// O(1) Stage-2 check: `false` only when every registered court for `surface` is in unread jurisdictions.
#[inline]
pub(crate) fn court_surface_allowed(voc: &Vocab, reg: &Registry, surface: &str, jm: JurMask, options: &Options) -> bool {
    jm.is_all() || surface_allowed(voc.surface.get(&fold_hash(surface)).map(|si| si.court_jur), jm, || {
        let mut any = false;
        reg.surface_court_run(surface).any(|ct| { any = true; options.reads_jurisdiction(Some(ct.jurisdiction())) }) || !any
    })
}

/// Sub-jurisdiction refinement after [`Vocab::match_surface_jur`] already checked `jm.bits` (0 hashes for root jurs).
#[inline(always)]
pub(crate) fn court_sub_allowed(reg: &Registry, surface: &str, jm: JurMask, options: &Options) -> bool {
    !jm.has_sub || {
        let mut any = false;
        reg.surface_court_run(surface).any(|ct| { any = true; options.reads_jurisdiction(Some(ct.jurisdiction())) }) || !any
    }
}

/// O(1) Stage-2 check: `false` only when every registered reporter for `surface` is in unread jurisdictions.
#[inline]
pub(crate) fn reporter_surface_allowed(voc: &Vocab, reg: &Registry, surface: &str, jm: JurMask, options: &Options) -> bool {
    jm.is_all() || surface_allowed(voc.surface.get(&fold_hash(surface)).map(|si| si.rep_jur), jm, || {
        let mut any = false;
        reg.surface_reporter_run(surface).any(|(rep, _)| { any = true; options.reads_jurisdiction(rep.jurisdiction()) }) || !any
    })
}

/// Sub-jurisdiction refinement after [`Vocab::match_surface_jur`] already checked `jm.bits` (0 hashes for root jurs).
#[inline(always)]
pub(crate) fn reporter_sub_allowed(reg: &Registry, surface: &str, jm: JurMask, options: &Options) -> bool {
    !jm.has_sub || {
        let mut any = false;
        reg.surface_reporter_run(surface).any(|(rep, _)| { any = true; options.reads_jurisdiction(rep.jurisdiction()) }) || !any
    }
}

/// Flat arena of parsed citations, attachments, cached `cap_token` tags, and reusable scratch buffers.
#[derive(Default)]
pub struct ParseOutput {
    pub cites: Vec<ParsedCite>,
    pub pins: Vec<ParsedPin>,
    pub parens: Vec<ParsedParen>,
    pub(crate) cap_hashes: Vec<u64>,
    pub(crate) cap_flags: Vec<u32>,
    pub(crate) keep: Vec<bool>,
    pub(crate) next_hard_start: Vec<usize>,
    pub(crate) reconcile_kept: Vec<ParsedCite>,
    pub(crate) reconcile_starts: Vec<ByteSpan>,
    pub(crate) tmp_spans_a: Vec<ByteSpan>,
    pub(crate) tmp_spans_b: Vec<ByteSpan>,
    pub(crate) tmp_spans_c: Vec<ByteSpan>,
    pub(crate) tmp_defined: Vec<ByteSpan>,
    pub(crate) tmp_seen_titles: Vec<ByteSpan>,
}

impl ParseOutput {
    /// Release mega-doc peak capacities so ordinary documents stay L1/L2-resident across 8 threads.
    #[inline]
    pub(crate) fn shrink_if_oversized(&mut self) {
        if self.cap_hashes.capacity() > 32_768 { self.cap_hashes = Vec::new(); self.cap_flags = Vec::new(); }
        if self.cites.capacity() > 8_192 {
            self.cites = Vec::new(); self.keep = Vec::new(); self.next_hard_start = Vec::new();
            self.reconcile_kept = Vec::new(); self.reconcile_starts = Vec::new();
        }
        if self.pins.capacity() > 16_384 { self.pins = Vec::new(); }
        if self.parens.capacity() > 8_192 { self.parens = Vec::new(); }
    }
}

/// Precompute folded FNV-1a hashes and `Vocab::first_word` flags ONCE per `scan.cap_tokens` entry.
pub fn tag_cap_tokens(scan: &DocScan<'_>, out: &mut ParseOutput) {
    tag_cap_tokens_scoped(scan, JurMask::ALL, out);
}

/// Jurisdiction-scoped variant of [`tag_cap_tokens`]: masks out foreign `COURT`/`REPORTER` first-word flags upfront.
pub(crate) fn tag_cap_tokens_scoped(scan: &DocScan<'_>, jm: JurMask, out: &mut ParseOutput) {
    let (voc, toks, caps) = (vocab(), &scan.tokens, &scan.cap_tokens);
    out.cap_hashes.clear(); out.cap_flags.clear();
    out.cap_hashes.reserve(caps.len()); out.cap_flags.reserve(caps.len());
    let all = jm.is_all();
    for &ci_u32 in caps {
        let t = toks[ci_u32 as usize];
        let w = t.slice(scan.text);
        let h = if t.has(F::HAS_NON_ASCII) { fold_hash(w) } else { fold_hash_word_ascii(w.as_bytes()) };
        out.cap_hashes.push(h);
        out.cap_flags.push(if all { voc.first_flags_by_hash(h) } else { voc.first_flags_for_jur(h, jm.bits) });
    }
}

#[inline]
pub(crate) fn ensure_cap_tags(scan: &DocScan<'_>, out: &mut ParseOutput) {
    if out.cap_flags.len() != scan.cap_tokens.len() { tag_cap_tokens(scan, out); }
}

/// Amortized O(1) monotonic probe into `ParseOutput::cap_flags` for token index `tok_i`.
#[inline]
pub(crate) fn cap_flags_at(caps: &[u32], cap_flags: &[u32], cur: &mut usize, tok_i: usize) -> Option<u32> {
    let t = tok_i as u32;
    if *cur > 0 && caps[*cur - 1] >= t { *cur = caps.partition_point(|&c| c < t); }
    while *cur < caps.len() && caps[*cur] < t { *cur += 1; }
    (*cur < caps.len() && caps[*cur] == t).then(|| cap_flags[*cur])
}

/// Fast zero-hash pre-filter before `Vocab::match_surface(scan, tok_i, wanted)` on case-sensitive surfaces.
#[inline]
pub(crate) fn may_match_cs_surface(scan: &DocScan<'_>, cap_flags: &[u32], cap_cur: &mut usize, tok_i: usize, wanted: u32) -> bool {
    let Some(&tok) = scan.tokens.get(tok_i) else { return false };
    if tok.kind != K::Word || !tok.has(F::HAS_UPPER) { return false; }
    if !tok.has(F::STARTS_UPPER) || (tok.len == 1 && tok.has(F::ALL_UPPER)) { return true; }
    cap_flags_at(&scan.cap_tokens, cap_flags, cap_cur, tok_i).is_some_and(|cf| (cf & wanted) != 0)
}

/// Run all 4 family parsers over `scan`, reconcile overlaps, and attach tails/styles/signals.
pub fn parse_all(scan: &DocScan<'_>, options: &Options) -> ParseOutput {
    let mut out = ParseOutput::default();
    parse_all_into(scan, options, &mut out);
    out
}

/// Run Stage 2 directly into a reusable [`ParseOutput`] arena.
pub fn parse_all_into(scan: &DocScan<'_>, options: &Options, out: &mut ParseOutput) {
    out.cites.clear(); out.pins.clear(); out.parens.clear();
    out.cites.reserve(scan.year_tokens.len() * 2 + 16);
    tag_cap_tokens_scoped(scan, JurMask::from_options(options), out);
    let full_only_unresolved = !options.resolve && options.forms.as_deref() == Some(&[Form::Full]);
    let auths = (!options.resolve).then_some(options.authorities.as_deref()).flatten();
    if auths.is_none_or(|a| a.contains(&Authority::Case)) { case::parse_cases(scan, options, out); }
    if auths.is_none_or(|a| a.iter().any(|x| x.is_legislation() || *x == Authority::Treaty)) { legislation::parse_legislation(scan, options, out); }
    if auths.is_none_or(|a| a.iter().any(|x| matches!(x, Authority::Journal | Authority::Book | Authority::BookChapter | Authority::Webpage | Authority::GovernmentDocument | Authority::ParliamentaryPaper | Authority::Debate))) { secondary::parse_secondary(scan, options, out); }
    if !full_only_unresolved { reference::parse_references(scan, options, out); }
    reconcile_in_place(out);
    attach::attach_all(scan, options, out);
}

/// Keep non-overlapping citations using an explicit `(precedence, span_len)` lattice, reusing `ParseOutput` buffers.
pub fn reconcile_in_place(out: &mut ParseOutput) {
    if out.cites.len() <= 1 { return; }
    // Same-family enclosure: URLs beat strictly contained spans; longer Case spans beat shorter contained Case spans.
    out.cites.sort_unstable_by(|a, b| a.span.start.cmp(&b.span.start).then_with(|| b.span.end.cmp(&a.span.end)).then_with(|| b.kind.precedence().cmp(&a.kind.precedence())));
    let (mut best_case_end, mut best_case_start, mut best_case_prec, mut best_url_start, mut best_url_end) = (0u32, 0u32, 0u8, 0u32, 0u32);
    out.keep.clear(); out.keep.resize(out.cites.len(), true);
    for (idx, c) in out.cites.iter().enumerate() {
        let clen = c.span.len() as u32;
        if c.span.start >= best_url_start && c.span.end <= best_url_end && (best_url_end - best_url_start) > clen { out.keep[idx] = false; continue; }
        if matches!(c.kind, CiteKind::Sec(SecCite::Url { .. })) {
            if c.span.end > best_url_end { best_url_start = c.span.start; best_url_end = c.span.end; }
            continue;
        }
        if matches!(c.kind, CiteKind::Case(_)) {
            let prec = c.kind.precedence();
            // Do not let low-precedence `Unreported` swallow `Neutral`/`Reporter`/`Database` (`prec > 70`),
            // while still allowing `(unreported, CA No.3 of 1981, ...)` to enclose inner `Docket` (`prec == 70`).
            if (best_case_prec >= 70 || prec <= 70) && c.span.end <= best_case_end && c.span.start >= best_case_start && (best_case_end - best_case_start) > clen && (best_case_end - best_case_start) <= clen + 56 {
                out.keep[idx] = false;
            } else if c.span.end > best_case_end || (c.span.end == best_case_end && prec > best_case_prec) {
                best_case_start = c.span.start; best_case_end = c.span.end; best_case_prec = prec;
            }
        }
    }
    if out.keep.iter().any(|&k| !k) {
        let mut wi = 0usize;
        for ri in 0..out.cites.len() { if out.keep[ri] { if wi != ri { out.cites.swap(wi, ri); } wi += 1; } }
        out.cites.truncate(wi);
    }
    out.cites.sort_unstable_by(|a, b| b.kind.precedence().cmp(&a.kind.precedence()).then_with(|| b.span.len().cmp(&a.span.len())).then_with(|| b.pins_len.cmp(&a.pins_len)).then_with(|| a.span.start.cmp(&b.span.start)));
    out.reconcile_kept.clear(); out.reconcile_starts.clear();
    for c in out.cites.drain(..) {
        let idx = out.reconcile_starts.partition_point(|s| s.start < c.span.start);
        if !(idx > 0 && out.reconcile_starts[idx - 1].end > c.span.start) && !(idx < out.reconcile_starts.len() && c.span.end > out.reconcile_starts[idx].start) {
            out.reconcile_starts.insert(idx, c.span);
            out.reconcile_kept.push(c);
        }
    }
    out.reconcile_kept.sort_unstable_by_key(|c| (c.span.start, c.span.end));
    std::mem::swap(&mut out.cites, &mut out.reconcile_kept);
}
