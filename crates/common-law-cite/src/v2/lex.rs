//! Stage 1: Single-pass SIMD (AVX2) + portable scalar structural lexer.
//!
//! Classifies 64 bytes at a time into parallel bitmasks (`ws`, `nl`, `digit`, `upper`,
//! `lower`, `punct`, `non_ascii`), then emits a compact 8-byte `Token` stream,
//! paragraph/line floors, year token index, and balanced delimiter pairs in one pass.

/// Explicit byte-classification backend (used for runtime dispatch and parity testing).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SimdMode { Auto, Scalar, Avx2 }

/// Parallel 64-byte classification bitmasks (bit `i` corresponds to `block[i]`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BlockMasks { pub ws: u64, pub nl: u64, pub digit: u64, pub upper: u64, pub lower: u64, pub punct: u64, pub non_ascii: u64 }

/// Compact token kind (1 byte).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum TokKind {
    Word = 0, Number = 1, LParen = 2, RParen = 3, LBracket = 4, RBracket = 5,
    Comma = 6, Dot = 7, Semi = 8, Colon = 9, Slash = 10, Dash = 11, Amp = 12,
    QuoteOpen = 13, QuoteClose = 14, QuoteStraight = 15, Section = 16, Pilcrow = 17, Newline = 18, OtherPunct = 19,
}

/// Bitflags packed into `Token::flags`.
pub mod tok_flags {
    pub const HAS_UPPER: u8 = 1 << 0; pub const ALL_UPPER: u8 = 1 << 1;
    pub const STARTS_UPPER: u8 = 1 << 2; pub const IS_YEAR: u8 = 1 << 3;
    pub const HAS_NON_ASCII: u8 = 1 << 4; pub const SPACE_BEFORE: u8 = 1 << 5;
    pub const NEWLINE_BEFORE: u8 = 1 << 6; pub const BLANK_LINE_BEFORE: u8 = 1 << 7;
}

/// Compact 8-byte token referencing the original UTF-8 text without allocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Token { pub start: u32, pub len: u16, pub kind: TokKind, pub flags: u8 }

impl Token {
    #[inline] pub fn end(self) -> usize { self.start as usize + self.len as usize }
    #[inline(always)] pub const fn span(self) -> crate::v2::ir::ByteSpan { crate::v2::ir::ByteSpan { start: self.start, end: self.start + self.len as u32 } }
    #[inline] pub fn slice(self, text: &str) -> &str { &text[self.start as usize..self.end()] }
    #[inline] pub fn has(self, flag: u8) -> bool { self.flags & flag != 0 }
    #[inline(always)] fn is_year_span(self) -> Option<crate::v2::ir::ByteSpan> { self.has(tok_flags::IS_YEAR).then(|| self.span()) }
}

/// Offset-free trigger word table backing both `TRIG_BITSET` and `classify_trigger_word`.
const TW_PROV: u16 = 1 << 0; const TW_URL: u16 = 1 << 1; const TW_REF: u16 = 1 << 2;
const TW_REF_NA: u16 = 1 << 4; const TW_LOW_CI: u16 = 1 << 5; const TW_LOW_EX: u16 = 1 << 6; const TW_NOUN: u16 = 1 << 7;
const fn tw_noun(id: u16) -> u16 { TW_NOUN | (id << 8) }

const TRIG_WORDS: &[(&str, u16)] = &[
    // Provision labels (plus multi-category overlaps: `chapter`, `rule`, `rules`, `directive`)
    ("art", TW_PROV), ("arts", TW_PROV), ("article", TW_PROV), ("articles", TW_PROV), ("cl", TW_PROV), ("cls", TW_PROV),
    ("clause", TW_PROV), ("clauses", TW_PROV), ("chapter", TW_PROV | TW_LOW_EX), ("chapters", TW_PROV), ("div", TW_PROV),
    ("divs", TW_PROV), ("division", TW_PROV), ("divisions", TW_PROV), ("ord", TW_PROV), ("order", TW_PROV), ("pt", TW_PROV),
    ("pts", TW_PROV), ("par", TW_PROV), ("pars", TW_PROV), ("part", TW_PROV), ("parts", TW_PROV), ("rr", TW_PROV),
    ("reg", TW_PROV), ("regs", TW_PROV), ("regulation", TW_PROV), ("regulations", TW_PROV), ("rule", TW_PROV | tw_noun(6)),
    ("rules", TW_PROV | tw_noun(7)), ("ss", TW_PROV), ("sec", TW_PROV), ("sch", TW_PROV), ("sub", TW_PROV), ("secs", TW_PROV),
    ("subs", TW_PROV), ("sched", TW_PROV), ("subsec", TW_PROV), ("section", TW_PROV), ("subrule", TW_PROV), ("sections", TW_PROV),
    ("schedule", TW_PROV), ("subrules", TW_PROV), ("subclause", TW_PROV), ("subsection", TW_PROV), ("subclauses", TW_PROV),
    ("subsections", TW_PROV), ("subregulation", TW_PROV), ("subregulations", TW_PROV),
    // URL openers & reference triggers
    ("http", TW_URL), ("https", TW_URL), ("www", TW_URL), ("perma", TW_URL), ("doi", TW_URL), ("online", TW_URL),
    ("id", TW_REF), ("ibid", TW_REF), ("idem", TW_REF), ("infra", TW_REF), ("ibidem", TW_REF), ("op", TW_REF),
    ("loc", TW_REF), ("supra", TW_REF), ("below", TW_REF), ("above", TW_REF), ("fn", TW_REF), ("fns", TW_REF),
    ("nn", TW_REF), ("note", TW_REF), ("notes", TW_REF), ("footnote", TW_REF), ("footnotes", TW_REF),
    ("prec", TW_REF), ("precite", TW_REF), ("precitee", TW_REF), ("precites", TW_REF), ("precitees", TW_REF),
    ("pr\u{00e9}c", TW_REF_NA), ("pr\u{00e9}cit\u{00e9}", TW_REF_NA), ("pr\u{00e9}cit\u{00e9}e", TW_REF_NA), ("pr\u{00e9}cit\u{00e9}s", TW_REF_NA), ("pr\u{00e9}cit\u{00e9}es", TW_REF_NA),
    // Competing legislative nouns (0..=13) & lowercase / docket triggers
    ("act", tw_noun(0)), ("bill", tw_noun(1)), ("code", tw_noun(2)), ("charter", tw_noun(3)), ("convention", tw_noun(4)),
    ("constitution", tw_noun(5)), ("directive", tw_noun(8) | TW_LOW_EX), ("ordinance", tw_noun(9)), ("law", tw_noun(10)),
    ("protocol", tw_noun(11)), ("covenant", tw_noun(12)), ("decision", tw_noun(13)),
    ("app", TW_LOW_CI), ("appl", TW_LOW_CI), ("application", TW_LOW_CI), ("no", TW_LOW_CI), ("nos", TW_LOW_CI), ("nomor", TW_LOW_EX),
    ("writ", TW_LOW_EX), ("projet", TW_LOW_EX), ("resolution", TW_LOW_EX), ("resolutions", TW_LOW_EX), ("cap", TW_LOW_EX),
    ("chap", TW_LOW_EX), ("case", TW_LOW_EX), ("chapitre", TW_LOW_EX), ("communication", TW_LOW_EX), ("communications", TW_LOW_EX),
];

/// Register bitmask for starting letters in `TRIG_WORDS`.
const TRIG_B0_MASK: u32 = {
    let (mut m, mut i) = (0u32, 0usize);
    while i < TRIG_WORDS.len() { m |= 1u32 << ((TRIG_WORDS[i].0.as_bytes()[0] | 0x20) - b'a'); i += 1; }
    m
};

#[inline(always)]
const fn trig_bit_idx(b0: u8, b1: u8, bl: u8, len: u8) -> usize {
    let h = (b0 as u32).wrapping_mul(0x9E37_79B1) ^ (b1 as u32).wrapping_mul(0x85EB_CA77)
        ^ (bl as u32).wrapping_mul(0xC2B2_AE3D) ^ (len as u32).wrapping_mul(0x27D4_EB2F);
    ((h ^ (h >> 14)) & 16383) as usize
}

/// 2-KB L1-resident trigger bitset rejecting >99.4% of English words in 3 instructions inline.
const TRIG_BITSET: [u64; 256] = {
    let (mut bits, mut i) = ([0u64; 256], 0usize);
    while i < TRIG_WORDS.len() {
        let w = TRIG_WORDS[i].0.as_bytes();
        let idx = trig_bit_idx(w[0] | 0x20, w[1] | 0x20, w[w.len() - 1] | 0x20, w.len() as u8);
        bits[idx >> 6] |= 1u64 << (idx & 63);
        i += 1;
    }
    bits
};

macro_rules! scan_vec_fields {
    ($mac:ident) => {
        $mac!(tokens, pair, line_starts, para_starts, year_tokens, cap_tokens, num_tokens,
              url_tokens, ref_tokens, low_trigger_tokens, prov_tokens, colon_tokens, quote_open_tokens, competing_noun_tokens)
    };
}

#[derive(Default)]
struct ScanVecs {
    tokens: Vec<Token>, pair: Vec<(u32, u32)>, line_starts: Vec<u32>, para_starts: Vec<u32>,
    year_tokens: Vec<u32>, cap_tokens: Vec<u32>, num_tokens: Vec<u32>, url_tokens: Vec<u32>,
    ref_tokens: Vec<u32>, low_trigger_tokens: Vec<u32>, prov_tokens: Vec<u32>,
    colon_tokens: Vec<u32>, quote_open_tokens: Vec<u32>, competing_noun_tokens: Vec<(u32, u8)>,
}

impl ScanVecs {
    #[inline] fn clear_all(&mut self) { macro_rules! c { ($($f:ident),+) => { $(self.$f.clear();)+ }; } scan_vec_fields!(c); }
    #[inline] fn from_scan(s: DocScan<'_>) -> Self { macro_rules! b { ($($f:ident),+) => { Self { $($f: s.$f,)+ } }; } scan_vec_fields!(b) }
    #[inline] fn into_scan<'a>(self, text: &'a str, pair_mask: usize) -> DocScan<'a> {
        macro_rules! b { ($($f:ident),+) => { DocScan { text, pair_mask, $($f: self.$f,)+ } }; }
        scan_vec_fields!(b)
    }
}

#[inline(always)] const fn bit_range(lo_bit: u64, end: usize) -> u64 { (if end == 64 { u64::MAX } else { (1u64 << end) - 1 }) ^ (lo_bit - 1) }
#[inline(always)] fn word_flags(mut f: u8, starts_up: bool, has_up: bool, has_lo: bool) -> u8 {
    if starts_up { f |= tok_flags::STARTS_UPPER; }
    if has_up { f |= tok_flags::HAS_UPPER; }
    if has_up && !has_lo { f |= tok_flags::ALL_UPPER; }
    f
}
#[inline(always)] fn is_encl_kind(kind: TokKind) -> bool {
    matches!(kind, TokKind::LParen | TokKind::RParen | TokKind::LBracket | TokKind::RBracket | TokKind::QuoteOpen | TokKind::QuoteClose | TokKind::QuoteStraight)
}

#[derive(Clone, Copy)]
enum OpenRun { None, Word { start: usize, flags: u8 }, Num { start: usize, flags: u8 } }

struct ScanState<'t> { text: &'t str, bytes: &'t [u8], v: ScanVecs, encl_tokens: Vec<u32>, open: OpenRun, gap_flags: u8 }

impl<'t> ScanState<'t> {
    #[inline(always)]
    fn push_tok(&mut self, start: usize, len: usize, kind: TokKind, flags: u8, force_encl: bool) -> u32 {
        let idx = self.v.tokens.len() as u32;
        self.v.tokens.push(Token { start: start as u32, len: len as u16, kind, flags });
        if force_encl || flags >= tok_flags::BLANK_LINE_BEFORE { self.encl_tokens.push(idx); }
        idx
    }

    #[inline(always)]
    fn push_word_chars(&mut self, abs: usize, starts_up: bool, has_up: bool, has_lo: bool, non_ascii_flag: u8) {
        match &mut self.open {
            OpenRun::Word { flags, .. } => {
                *flags |= non_ascii_flag | if has_up { tok_flags::HAS_UPPER } else { 0 };
                if has_lo { *flags &= !tok_flags::ALL_UPPER; }
            }
            _ => {
                self.flush_open(abs);
                self.open = OpenRun::Word { start: abs, flags: word_flags(self.gap_flags | non_ascii_flag, starts_up, has_up, has_lo) };
                self.gap_flags = 0;
            }
        }
    }

    #[inline(always)]
    fn push_punct(&mut self, abs: usize, len: usize, kind: TokKind, extra_flag: u8) -> u32 {
        self.flush_open(abs);
        let pidx = self.push_tok(abs, len, kind, self.gap_flags | extra_flag, is_encl_kind(kind));
        self.gap_flags = 0;
        pidx
    }

    #[inline(never)]
    fn classify_trigger_word(&mut self, start: usize, end: usize, idx: u32, len: u16, flags: u8, b0: u8) {
        let (w, v) = (&self.text[start..end], &mut self.v);
        for &(kw, tag) in TRIG_WORDS {
            let kb = kw.as_bytes();
            if kb.len() == len as usize && kb[0] == b0 && (w.eq_ignore_ascii_case(kw) || (tag & TW_REF_NA != 0 && flags & tok_flags::HAS_NON_ASCII != 0 && w.to_lowercase() == kw)) {
                if tag & TW_PROV != 0 { v.prov_tokens.push(idx); }
                if tag & TW_URL != 0 { v.url_tokens.push(idx); }
                if tag & TW_REF != 0 || (tag & TW_REF_NA != 0 && flags & tok_flags::HAS_NON_ASCII != 0) { v.ref_tokens.push(idx); }
                if tag & TW_NOUN != 0 { v.competing_noun_tokens.push((idx, (tag >> 8) as u8)); }
                if tag & TW_LOW_CI != 0 || (tag & TW_LOW_EX != 0 && flags & tok_flags::STARTS_UPPER == 0 && w == kw) {
                    v.low_trigger_tokens.push(idx);
                }
                return;
            }
        }
    }

    #[inline(always)]
    fn emit_word(&mut self, start: usize, end: usize, flags: u8) {
        let mut raw_len = (end - start).min(u16::MAX as usize);
        if flags & tok_flags::HAS_NON_ASCII != 0 {
            while raw_len > 0 && !self.text.is_char_boundary(start + raw_len) { raw_len -= 1; }
        }
        let idx = self.push_tok(start, raw_len, TokKind::Word, flags, false);
        if flags & tok_flags::STARTS_UPPER != 0 { self.v.cap_tokens.push(idx); }
        if raw_len == 1 {
            let raw0 = self.bytes[start];
            match raw0 | 0x20 {
                b'o' | b'r' => self.v.prov_tokens.push(idx),
                b's' => {
                    let is_possessive = flags & tok_flags::SPACE_BEFORE == 0 && idx >= 2
                        && matches!(self.v.tokens[idx as usize - 1].kind, TokKind::QuoteClose | TokKind::QuoteStraight)
                        && !self.v.tokens[idx as usize - 1].has(tok_flags::SPACE_BEFORE)
                        && self.v.tokens[idx as usize - 2].kind == TokKind::Word;
                    if !is_possessive { self.v.prov_tokens.push(idx); }
                }
                b'n' if raw0 == b'n' => self.v.ref_tokens.push(idx),
                _ => {}
            }
        } else if (2..=14).contains(&raw_len) {
            let b0 = self.bytes[start] | 0x20;
            let off = b0.wrapping_sub(b'a');
            if off < 26 && (TRIG_B0_MASK & (1u32 << off)) != 0 {
                let bi = trig_bit_idx(b0, self.bytes[start + 1] | 0x20, self.bytes[start + raw_len - 1] | 0x20, raw_len as u8);
                if (TRIG_BITSET[bi >> 6] & (1u64 << (bi & 63))) != 0 {
                    self.classify_trigger_word(start, end, idx, raw_len as u16, flags, b0);
                }
            }
        }
    }

    #[inline(always)]
    fn emit_num(&mut self, start: usize, end: usize, mut flags: u8) {
        let len = (end - start).min(u16::MAX as usize);
        if len == 4 {
            let b = &self.bytes[start..start + 4];
            let val = (b[0] - b'0') as u32 * 1000 + (b[1] - b'0') as u32 * 100 + (b[2] - b'0') as u32 * 10 + (b[3] - b'0') as u32;
            if (1500..=2099u32).contains(&val) { flags |= tok_flags::IS_YEAR; }
        }
        let idx = self.push_tok(start, len, TokKind::Number, flags, false);
        self.v.num_tokens.push(idx);
        if flags & tok_flags::IS_YEAR != 0 { self.v.year_tokens.push(idx); }
    }

    #[inline(always)]
    fn flush_open(&mut self, end: usize) {
        match std::mem::replace(&mut self.open, OpenRun::None) {
            OpenRun::None => {}
            OpenRun::Word { start, flags } => self.emit_word(start, end, flags),
            OpenRun::Num { start, flags } => self.emit_num(start, end, flags),
        }
    }

    /// Monomorphized block consumer (`HAS_NON_ASCII = false` compiles to pure-ASCII hot loop).
    #[inline(always)]
    fn consume_block_impl<const HAS_NON_ASCII: bool>(&mut self, base: usize, n: usize, masks: BlockMasks) -> usize {
        if self.v.tokens.capacity() - self.v.tokens.len() < n { self.v.tokens.reserve(n); }
        let valid = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
        let (alpha, digit, ws) = ((masks.upper | masks.lower) & valid, masks.digit & valid, masks.ws & valid);
        let non_ascii = if HAS_NON_ASCII { masks.non_ascii & valid } else { 0 };
        let mut i = 0usize;
        while i < n {
            let bit = 1u64 << i;
            if HAS_NON_ASCII && non_ascii & bit != 0 {
                let abs = base + i;
                let ch = self.text[abs..].chars().next().unwrap();
                let clen = ch.len_utf8();
                if ch.is_whitespace() {
                    self.flush_open(abs);
                    self.gap_flags |= tok_flags::SPACE_BEFORE;
                } else if ch.is_alphabetic() {
                    let is_up = ch.is_uppercase();
                    self.push_word_chars(abs, is_up, is_up, ch.is_lowercase(), tok_flags::HAS_NON_ASCII);
                } else {
                    let kind = char_punct_kind(ch);
                    let pidx = self.push_punct(abs, clen, kind, tok_flags::HAS_NON_ASCII);
                    if kind == TokKind::Section { self.v.ref_tokens.push(pidx); self.v.prov_tokens.push(pidx); }
                    else if kind == TokKind::Pilcrow { self.v.prov_tokens.push(pidx); }
                    else if kind == TokKind::QuoteOpen && matches!(ch, '\u{201C}' | '\u{00AB}') { self.v.quote_open_tokens.push(pidx); }
                }
                i += clen;
                continue;
            }
            if ws & bit != 0 {
                self.flush_open(base + i);
                let run_end = i + (ws >> i).trailing_ones() as usize;
                let mut nl_in_run = masks.nl & bit_range(bit, run_end);
                self.gap_flags |= tok_flags::SPACE_BEFORE;
                while nl_in_run != 0 {
                    let k = nl_in_run.trailing_zeros() as usize;
                    nl_in_run &= nl_in_run - 1;
                    let next_line = (base + k + 1) as u32;
                    self.v.line_starts.push(next_line);
                    if self.gap_flags & tok_flags::NEWLINE_BEFORE != 0 {
                        if self.gap_flags & tok_flags::BLANK_LINE_BEFORE == 0 {
                            self.v.para_starts.push(next_line);
                            self.gap_flags |= tok_flags::BLANK_LINE_BEFORE;
                        }
                    } else { self.gap_flags |= tok_flags::NEWLINE_BEFORE; }
                }
                i = run_end;
                continue;
            }
            if alpha & bit != 0 {
                let run_end = i + (alpha >> i).trailing_ones() as usize;
                let span_mask = bit_range(bit, run_end);
                let (starts_up, has_up, has_lo) = ((masks.upper & bit) != 0, (masks.upper & span_mask) != 0, (masks.lower & span_mask) != 0);
                if run_end < n && matches!(self.open, OpenRun::None) && (!HAS_NON_ASCII || (non_ascii & (1u64 << run_end)) == 0) {
                    self.emit_word(base + i, base + run_end, word_flags(self.gap_flags, starts_up, has_up, has_lo));
                    // Fast single-space consume (~80% of words): skips an entire loop iteration + `flush_open`.
                    if run_end + 1 < n && ((ws >> run_end) & 3) == 1 && ((masks.nl >> run_end) & 1) == 0 {
                        self.gap_flags = tok_flags::SPACE_BEFORE;
                        i = run_end + 1;
                        continue;
                    }
                    self.gap_flags = 0;
                } else {
                    self.push_word_chars(base + i, starts_up, has_up, has_lo, 0);
                }
                i = run_end;
                continue;
            }
            if digit & bit != 0 {
                let run_end = i + (digit >> i).trailing_ones() as usize;
                if run_end < n && matches!(self.open, OpenRun::None) {
                    self.emit_num(base + i, base + run_end, self.gap_flags);
                    self.gap_flags = 0;
                } else if !matches!(self.open, OpenRun::Num { .. }) {
                    self.flush_open(base + i);
                    self.open = OpenRun::Num { start: base + i, flags: self.gap_flags };
                    self.gap_flags = 0;
                }
                i = run_end;
                continue;
            }
            let (abs, b) = (base + i, self.bytes[base + i]);
            let kind = ascii_punct_kind(b);
            let pidx = self.push_punct(abs, 1, kind, 0);
            if kind == TokKind::Colon { self.v.colon_tokens.push(pidx); }
            else if b == b'"' { self.v.quote_open_tokens.push(pidx); }
            else if b == b'<' && self.bytes.get(abs + 1).is_some_and(u8::is_ascii_alphanumeric) { self.v.url_tokens.push(pidx); }
            i += 1;
        }
        i
    }

    #[inline(always)]
    fn consume_block(&mut self, base: usize, n: usize, masks: BlockMasks) -> usize {
        let valid = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
        if (masks.non_ascii & valid) == 0 { self.consume_block_impl::<false>(base, n, masks) }
        else { self.consume_block_impl::<true>(base, n, masks) }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    unsafe fn scan_avx2(&mut self) {
        let (len, ptr, mut base) = (self.bytes.len(), self.bytes.as_ptr(), 0usize);
        while base + 64 <= len {
            let masks = classify_block_avx2_impl::<false>(ptr.add(base));
            base += if masks.non_ascii == 0 { self.consume_block_impl::<false>(base, 64, masks) }
                    else { self.consume_block_impl::<true>(base, 64, masks) };
        }
        self.scan_tail(base);
    }

    fn scan_tail(&mut self, mut base: usize) {
        let len = self.bytes.len();
        while base < len {
            let n = (len - base).min(64);
            let masks = classify_block_scalar(&self.bytes[base..base + n]);
            base += self.consume_block(base, n, masks);
        }
    }
}

#[inline(always)] fn ensure_cap<T>(v: &mut Vec<T>, min: usize) { if v.capacity() < min { v.reserve(min - v.capacity()); } }
#[inline(always)] fn floor_at(starts: &[u32], byte_off: usize) -> usize {
    starts[starts.partition_point(|&s| (s as usize) <= byte_off).saturating_sub(1)] as usize
}

/// Reusable backing vectors for [`DocScan`] so multi-doc runs perform zero Stage-1 heap allocations.
#[derive(Default)]
pub struct ScanBuffers { vecs: ScanVecs, paren_stack: Vec<u32>, bracket_stack: Vec<u32>, quote_stack: Vec<u32>, encl_tokens: Vec<u32> }

impl ScanBuffers {
    /// Release mega-doc peak capacities so ordinary documents stay L1/L2-resident across 8 threads.
    #[inline] pub(crate) fn shrink_if_oversized(&mut self) {
        if self.vecs.tokens.capacity() > 65_536 { self.vecs = ScanVecs::default(); self.encl_tokens = Vec::new(); }
    }
}

/// Single-pass lexical & structural index of a document.
pub struct DocScan<'a> {
    pub text: &'a str, pub tokens: Vec<Token>,
    /// Compact open-addressed power-of-2 delimiter partner table (empty = `u32::MAX`).
    pub pair: Vec<(u32, u32)>, pair_mask: usize,
    pub line_starts: Vec<u32>, pub para_starts: Vec<u32>, pub year_tokens: Vec<u32>, pub cap_tokens: Vec<u32>,
    pub num_tokens: Vec<u32>, pub url_tokens: Vec<u32>, pub ref_tokens: Vec<u32>, pub low_trigger_tokens: Vec<u32>,
    pub prov_tokens: Vec<u32>, pub colon_tokens: Vec<u32>, pub quote_open_tokens: Vec<u32>,
    pub competing_noun_tokens: Vec<(u32, u8)>,
}

impl<'a> DocScan<'a> {
    pub fn scan(text: &'a str) -> Self { Self::scan_with(text, SimdMode::Auto) }
    pub fn scan_with(text: &'a str, mode: SimdMode) -> Self { Self::scan_with_bufs(text, mode, &mut ScanBuffers::default()) }
    #[inline] pub fn recycle(self, bufs: &mut ScanBuffers) { bufs.vecs = ScanVecs::from_scan(self); }

    /// Lex and index `text` reusing all backing capacities from `bufs`.
    pub fn scan_with_bufs(text: &'a str, mode: SimdMode, bufs: &mut ScanBuffers) -> Self {
        let use_avx2 = matches!(mode, SimdMode::Auto | SimdMode::Avx2) && has_avx2();
        let (bytes, est) = (text.as_bytes(), text.len() / 5 + 16);
        let mut v = std::mem::take(&mut bufs.vecs);
        v.clear_all();
        ensure_cap(&mut v.tokens, est); ensure_cap(&mut v.line_starts, bytes.len() / 64 + 4);
        ensure_cap(&mut v.cap_tokens, est / 4 + 8); ensure_cap(&mut v.num_tokens, est / 12 + 8);
        let mut encl_tokens = std::mem::take(&mut bufs.encl_tokens);
        encl_tokens.clear(); ensure_cap(&mut encl_tokens, est / 10 + 8);
        v.line_starts.push(0); v.para_starts.push(0);

        let mut st = ScanState { text, bytes, v, encl_tokens, open: OpenRun::None, gap_flags: 0 };
        if use_avx2 {
            #[cfg(target_arch = "x86_64")] unsafe { st.scan_avx2(); }
            #[cfg(not(target_arch = "x86_64"))] st.scan_tail(0);
        } else { st.scan_tail(0); }
        st.flush_open(bytes.len());

        let pair_mask = build_enclosure_pairs_into(
            bytes, &st.v.tokens, &st.encl_tokens, &mut st.v.pair,
            &mut bufs.paren_stack, &mut bufs.bracket_stack, &mut bufs.quote_stack,
        );
        bufs.encl_tokens = st.encl_tokens;
        st.v.into_scan(text, pair_mask)
    }

    #[inline] pub fn slice(&self, tok_idx: usize) -> &'a str { self.tokens[tok_idx].slice(self.text) }
    #[inline] pub fn para_floor(&self, byte_off: usize) -> usize { floor_at(&self.para_starts, byte_off) }
    #[inline] pub fn line_floor(&self, byte_off: usize) -> usize { floor_at(&self.line_starts, byte_off) }
    #[inline] pub fn para_before(&self, byte_off: usize, max_bytes: usize) -> &'a str {
        &self.text[self.para_floor(byte_off).max(crate::text::window_start(self.text, byte_off, max_bytes))..byte_off]
    }
    #[inline] pub fn clause_before(&self, byte_off: usize, max_bytes: usize) -> &'a str {
        let pre = self.para_before(byte_off, max_bytes); pre.rsplit(';').next().unwrap_or(pre)
    }
    #[inline] pub fn has_versus(s: &str) -> bool { s.contains(" v ") || s.contains(" v. ") || s.contains(" vs ") || s.contains(" vs. ") }
    #[inline] fn pair_lookup(&self, idx: usize) -> Option<usize> {
        if self.pair.is_empty() { return None; }
        let key = idx as u32;
        let mut slot = (key.wrapping_mul(0x9E37_79B1) as usize) & self.pair_mask;
        loop {
            let (k, v) = self.pair[slot];
            if k == key { return Some(v as usize); }
            if k == u32::MAX { return None; }
            slot = (slot + 1) & self.pair_mask;
        }
    }
    #[inline] pub fn has_pair(&self, idx: usize) -> bool { self.pair_lookup(idx).is_some() }
    #[inline] pub fn matching_close(&self, open_i: usize) -> Option<usize> { self.pair_lookup(open_i).filter(|&p| p > open_i) }
    #[inline] pub fn matching_open(&self, close_i: usize) -> Option<usize> { self.pair_lookup(close_i).filter(|&p| p < close_i) }
    #[inline] pub fn tok_at_or_after(&self, byte_off: usize) -> usize { self.tokens.partition_point(|t| t.start < byte_off as u32) }
    #[inline] pub fn tok_after_byte(&self, byte_end: usize) -> usize { self.tokens.partition_point(|t| t.end() <= byte_end) }
    #[inline(always)] pub fn tok_span(&self, s: usize, e: usize) -> crate::v2::ir::ByteSpan {
        crate::v2::ir::ByteSpan::new(self.tokens[s].start as usize, self.tokens[e - 1].end())
    }
    #[inline(always)] pub fn is_kind(&self, i: usize, k: TokKind) -> bool { self.tokens.get(i).is_some_and(|t| t.kind == k) }
    #[inline(always)] pub fn is_cap(&self, i: usize) -> bool { self.tokens.get(i).is_some_and(|t| t.kind == TokKind::Word && t.has(tok_flags::STARTS_UPPER)) }
    #[inline(always)] pub fn is_year(&self, i: usize) -> bool { self.tokens.get(i).is_some_and(|t| t.has(tok_flags::IS_YEAR)) }
    #[inline(always)] pub fn is_num_le(&self, i: usize, m: u16) -> bool { self.tokens.get(i).is_some_and(|t| t.kind == TokKind::Number && t.len <= m) }
    #[inline(always)] pub fn is_word_ci(&self, i: usize, w: &str) -> bool { self.tokens.get(i).is_some_and(|t| t.kind == TokKind::Word && t.slice(self.text).eq_ignore_ascii_case(w)) }
    #[inline(always)] pub fn is_word_any(&self, i: usize, l: &[&str]) -> bool { self.tokens.get(i).is_some_and(|t| t.kind == TokKind::Word && crate::text::matches_ascii_ci(t.slice(self.text), l)) }
    #[inline(always)] pub fn skip_opt(&self, i: usize, k: TokKind) -> usize { if self.is_kind(i, k) { i + 1 } else { i } }
    #[inline(always)] pub fn skip_dot(&self, i: usize) -> usize { self.skip_opt(i, TokKind::Dot) }
    #[inline(always)] pub fn skip_comma(&self, i: usize) -> usize { self.skip_opt(i, TokKind::Comma) }
    #[inline(always)] pub fn skip_label_dot(&self, i: usize, l: &[&str]) -> Option<usize> { self.is_word_any(i, l).then(|| self.skip_dot(i + 1)) }
    #[inline(always)] pub fn close_within(&self, open_i: usize, max_toks: usize) -> Option<usize> { self.matching_close(open_i).filter(|&c| c > open_i + 1 && c - open_i <= max_toks) }
    #[inline(always)] pub fn tok_year(&self, i: usize) -> Option<(crate::v2::ir::ByteSpan, Option<i32>)> {
        let sp = self.tokens.get(i)?.is_year_span()?;
        Some((sp, crate::v2::parse::parse_year_i32(sp.slice(self.text))))
    }
}

/// Benchmark helper: classify every 64-byte block without emitting tokens (measures raw Stage-1a SIMD ceiling).
pub fn scan_masks_checksum(bytes: &[u8], mode: SimdMode) -> u64 {
    let use_avx2 = matches!(mode, SimdMode::Auto | SimdMode::Avx2) && has_avx2();
    let (mut acc, mut base) = (0u64, 0usize);
    while base < bytes.len() {
        let m = if use_avx2 && base + 64 <= bytes.len() {
            #[cfg(target_arch = "x86_64")] unsafe { classify_block_avx2(bytes.as_ptr().add(base)) }
            #[cfg(not(target_arch = "x86_64"))] classify_block_scalar(&bytes[base..base + 64])
        } else { classify_block_scalar(&bytes[base..(base + 64).min(bytes.len())]) };
        acc ^= m.ws.wrapping_add(m.digit).wrapping_add(m.upper).wrapping_add(m.punct).wrapping_add(m.nl);
        base += 64;
    }
    acc
}

const ASCII_PUNCT_LUT: [TokKind; 256] = {
    let mut t = [TokKind::OtherPunct; 256];
    t[b'(' as usize] = TokKind::LParen; t[b')' as usize] = TokKind::RParen; t[b'[' as usize] = TokKind::LBracket; t[b']' as usize] = TokKind::RBracket;
    t[b',' as usize] = TokKind::Comma; t[b'.' as usize] = TokKind::Dot; t[b';' as usize] = TokKind::Semi; t[b':' as usize] = TokKind::Colon;
    t[b'/' as usize] = TokKind::Slash; t[b'-' as usize] = TokKind::Dash; t[b'&' as usize] = TokKind::Amp;
    t[b'"' as usize] = TokKind::QuoteStraight; t[b'\'' as usize] = TokKind::QuoteStraight;
    t
};

#[inline(always)] fn ascii_punct_kind(b: u8) -> TokKind { ASCII_PUNCT_LUT[b as usize] }
#[inline(always)] fn char_punct_kind(ch: char) -> TokKind {
    if ch.is_ascii() { return ascii_punct_kind(ch as u8); }
    match ch {
        '\u{201C}' | '\u{2018}' | '\u{00AB}' => TokKind::QuoteOpen,
        '\u{201D}' | '\u{2019}' | '\u{201F}' | '\u{201B}' | '\u{00BB}' => TokKind::QuoteClose,
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' => TokKind::Dash,
        '\u{00A7}' => TokKind::Section, '\u{00B6}' => TokKind::Pilcrow, '\u{037E}' => TokKind::Semi,
        _ => TokKind::OtherPunct,
    }
}

fn build_enclosure_pairs_into(
    bytes: &[u8], tokens: &[Token], encl_tokens: &[u32], pair: &mut Vec<(u32, u32)>,
    parens: &mut Vec<u32>, brackets: &mut Vec<u32>, curly_quotes: &mut Vec<u32>,
) -> usize {
    pair.clear(); parens.clear(); brackets.clear(); curly_quotes.clear();
    if encl_tokens.is_empty() { return 0; }
    // Open-addressed power-of-2 table (~8 KB instead of 120 KB dense array).
    let cap = encl_tokens.len().saturating_mul(2).max(16).next_power_of_two();
    pair.resize(cap, (u32::MAX, u32::MAX));
    let mask = cap - 1;
    let mut put = |a: u32, b: u32| {
        for (k, v) in [(a, b), (b, a)] {
            let mut s = (k.wrapping_mul(0x9E37_79B1) as usize) & mask;
            while pair[s].0 != u32::MAX { s = (s + 1) & mask; }
            pair[s] = (k, v);
        }
    };
    let mut straight_dq: Option<u32> = None;
    for &idx in encl_tokens {
        let tok = tokens[idx as usize];
        if tok.flags >= tok_flags::BLANK_LINE_BEFORE { straight_dq = None; curly_quotes.clear(); }
        match tok.kind {
            TokKind::LParen => parens.push(idx),
            TokKind::RParen => if let Some(open) = parens.pop() { put(open, idx); },
            TokKind::LBracket => brackets.push(idx),
            TokKind::RBracket => if let Some(open) = brackets.pop() { put(open, idx); },
            TokKind::QuoteOpen => curly_quotes.push(idx),
            TokKind::QuoteClose => if let Some(open) = curly_quotes.pop() { put(open, idx); },
            TokKind::QuoteStraight if tok.len == 1 && bytes.get(tok.start as usize) == Some(&b'"') => if let Some(open) = straight_dq.take() { put(open, idx); } else { straight_dq = Some(idx); },
            _ => {}
        }
    }
    mask
}

#[inline] pub fn has_avx2() -> bool {
    #[cfg(target_arch = "x86_64")] { std::arch::is_x86_feature_detected!("avx2") }
    #[cfg(not(target_arch = "x86_64"))] { false }
}

/// Portable scalar reference classifier for up to 64 bytes.
pub fn classify_block_scalar(block: &[u8]) -> BlockMasks {
    debug_assert!(block.len() <= 64);
    let mut m = BlockMasks::default();
    for (i, &b) in block.iter().enumerate() {
        let bit = 1u64 << i;
        if b >= 0x80 { m.non_ascii |= bit; continue; }
        match b {
            b'\n' => { m.ws |= bit; m.nl |= bit; }
            b' ' | b'\t' | b'\r' => m.ws |= bit,
            b'0'..=b'9' => m.digit |= bit, b'A'..=b'Z' => m.upper |= bit, b'a'..=b'z' => m.lower |= bit,
            b'"' | b'&' | b'\'' | b'(' | b')' | b',' | b'-' | b'.' | b'/' | b':' | b';' | b'[' | b']' => m.punct |= bit,
            _ => {}
        }
    }
    m
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn classify_block_avx2_impl<const NEED_PUNCT: bool>(ptr: *const u8) -> BlockMasks {
    use std::arch::x86_64::*;
    #[inline(always)]
    unsafe fn classify32<const NEED_PUNCT: bool>(v: __m256i) -> (u32, u32, u32, u32, u32, u32, u32) {
        let non_ascii = _mm256_movemask_epi8(v) as u32;
        let eq_nl = _mm256_cmpeq_epi8(v, _mm256_set1_epi8(b'\n' as i8));
        let nl = _mm256_movemask_epi8(eq_nl) as u32;
        let a = _mm256_movemask_epi8(_mm256_cmpgt_epi8(_mm256_set1_epi8(-102i8), _mm256_add_epi8(_mm256_or_si256(v, _mm256_set1_epi8(0x20i8)), _mm256_set1_epi8(0x1Fi8)))) as u32;
        let b5 = _mm256_movemask_epi8(_mm256_slli_epi16(v, 2)) as u32;
        let (upper, lower) = (a & !b5, a & b5);
        let digit = _mm256_movemask_epi8(_mm256_cmpgt_epi8(_mm256_set1_epi8(-118i8), _mm256_add_epi8(v, _mm256_set1_epi8(0x50i8)))) as u32;
        let (ws, punct) = if NEED_PUNCT {
            let lo_lut = _mm256_setr_epi8(0x20, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x02, 0x02, 0x03, 0x05, 0x0C, 0x02, 0x0B, 0x02, 0x02, 0x20, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x02, 0x02, 0x03, 0x05, 0x0C, 0x02, 0x0B, 0x02, 0x02);
            let hi_lut = _mm256_setr_epi8(0x01, 0x00, 0x22, 0x04, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x22, 0x04, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00);
            let mask_0f = _mm256_set1_epi8(0x0F);
            let cls = _mm256_and_si256(_mm256_shuffle_epi8(lo_lut, _mm256_and_si256(v, mask_0f)), _mm256_shuffle_epi8(hi_lut, _mm256_and_si256(_mm256_srli_epi16(v, 4), mask_0f)));
            let zero = _mm256_setzero_si256();
            (_mm256_movemask_epi8(_mm256_cmpgt_epi8(_mm256_and_si256(cls, _mm256_set1_epi8(0x21)), zero)) as u32,
             _mm256_movemask_epi8(_mm256_cmpgt_epi8(_mm256_and_si256(cls, _mm256_set1_epi8(0x0E)), zero)) as u32)
        } else {
            let ws = _mm256_movemask_epi8(_mm256_or_si256(
                _mm256_or_si256(_mm256_cmpeq_epi8(v, _mm256_set1_epi8(b' ' as i8)), eq_nl),
                _mm256_or_si256(_mm256_cmpeq_epi8(v, _mm256_set1_epi8(b'\t' as i8)), _mm256_cmpeq_epi8(v, _mm256_set1_epi8(b'\r' as i8))),
            )) as u32;
            (ws, 0)
        };
        (ws, nl, digit, upper, lower, punct, non_ascii)
    }
    let (ws0, nl0, d0, u0, l0, p0, na0) = classify32::<NEED_PUNCT>(_mm256_loadu_si256(ptr as *const __m256i));
    let (ws1, nl1, d1, u1, l1, p1, na1) = classify32::<NEED_PUNCT>(_mm256_loadu_si256(ptr.add(32) as *const __m256i));
    let pair = |a: u32, b: u32| (a as u64) | ((b as u64) << 32);
    BlockMasks { ws: pair(ws0, ws1), nl: pair(nl0, nl1), digit: pair(d0, d1), upper: pair(u0, u1), lower: pair(l0, l1), punct: if NEED_PUNCT { pair(p0, p1) } else { 0 }, non_ascii: pair(na0, na1) }
}

/// AVX2 64-byte parallel classifier (`2 x 32-byte` `__m256i` lanes).
///
/// # Safety
/// Caller must ensure `is_x86_feature_detected!("avx2")` is true and `ptr` is valid for 64 readable bytes.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
pub unsafe fn classify_block_avx2(ptr: *const u8) -> BlockMasks { classify_block_avx2_impl::<true>(ptr) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avx2_matches_scalar_on_all_256_bytes() {
        if !has_avx2() { return; }
        let all: [u8; 256] = std::array::from_fn(|i| i as u8);
        for chunk in all.chunks_exact(64) {
            let scalar = classify_block_scalar(chunk);
            #[cfg(target_arch = "x86_64")] let simd = unsafe { classify_block_avx2(chunk.as_ptr()) };
            #[cfg(not(target_arch = "x86_64"))] let simd = scalar;
            assert_eq!(scalar, simd, "AVX2 mask mismatch on chunk starting at 0x{:02x}", chunk[0]);
        }
    }

    #[test]
    fn doc_scan_avx2_and_scalar_are_identical() {
        let sample = concat!(
            "As the Court held in R v Jordan, 2016 SCC 27 at para 5 (citing [1986] 1 SCR 103), ",
            "s. 11(b) of the Canadian Charter of Rights and Freedoms applies.\n\n",
            "See also Brown v. Board of Education, 347 U.S. 483 (1954); 42 U.S.C. § 1983; ",
            "“Égalité” — Re: Smith & Jones Ltd., Case C-362/14, EU:C:2015:650.\n",
            "1234567890123456789012345678901234567890123456789012345678901234boundaryword9999end\n"
        );
        let (a, b) = (DocScan::scan_with(sample, SimdMode::Scalar), DocScan::scan_with(sample, SimdMode::Avx2));
        assert_eq!(a.tokens, b.tokens); assert_eq!(a.pair, b.pair);
        assert_eq!(a.line_starts, b.line_starts); assert_eq!(a.para_starts, b.para_starts);
        assert_eq!(a.year_tokens, b.year_tokens); assert_eq!(a.cap_tokens, b.cap_tokens); assert_eq!(a.num_tokens, b.num_tokens);
        assert!(a.year_tokens.iter().any(|&i| a.tokens[i as usize].slice(sample) == "2016"));
        assert!(a.year_tokens.iter().any(|&i| a.tokens[i as usize].slice(sample) == "1954"));
        assert_eq!(a.para_starts.len(), 2);
    }
}
