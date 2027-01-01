//! Zero-cost inline token cursor, rigid pattern table matcher, and compact emission helpers
//! shared across Stage-2 parsers (`case`, `legislation`, `secondary`, `reference`, `attach`).

use crate::model::PinpointKind;
use crate::v2::ir::{ByteSpan, CaseCite, CiteKind, ParsedCite, ParsedPin};
use crate::v2::lex::{tok_flags, DocScan, TokKind, Token};
use crate::v2::parse::{parse_year_i32, ParseOutput};
use crate::v2::vocab;

pub(crate) const NO_KW: &[&str] = &["no", "nos"];
pub(crate) const NO_NUM_KW: &[&str] = &["no", "nos", "number"];
pub(crate) const UNREP_KW: &[&str] = &["unreported", "unrep"];
pub(crate) const ORD_KW: &[&str] = &["st", "nd", "rd", "th"];
pub(crate) const REV_KW: &[&str] = &["rev", "revised"];
pub(crate) const ED_KW: &[&str] = &["ed", "edn", "edition"];
pub(crate) const PART_SUPP_KW: &[&str] = &["pt", "part", "supp", "suppl", "supl"];
pub(crate) const SUPP_KW: &[&str] = PART_SUPP_KW.split_at(2).1;
pub(crate) const AND_ET_TO: &[&str] = &["and", "et", "to"];
pub(crate) const P_KW: &[&str] = &["p", "pp"];
pub(crate) const P_PG_KW: &[&str] = &["p", "pp", "pg", "pgs", "page", "pages"];
pub(crate) const MONARCH_ABBREVS: &[&str] = &[
    "edw", "edward", "eliz", "elizabeth", "geo", "george", "hen", "henry", "jac", "james", "car", "cha",
    "charles", "will", "wm", "william", "vict", "vic", "victoria", "ann", "anne", "mar", "mary", "phil", "philip", "rich", "richard",
];

#[inline(always)] pub(crate) fn is_english_aux(w: &str) -> bool {
    crate::text::matches_ascii_ci(w, &["did", "does", "do", "is", "are", "was", "were", "has", "have", "had", "will", "would", "can", "could", "cannot", "should", "shall", "may", "might", "must", "be", "been", "being"])
}
#[inline(always)] pub(crate) fn is_tight(scan: &DocScan<'_>, i: usize, k: TokKind) -> bool {
    scan.tokens.get(i).is_some_and(|t| t.kind == k && !t.has(tok_flags::SPACE_BEFORE))
}
#[inline(always)] pub(crate) fn is_no_nl(scan: &DocScan<'_>, i: usize, k: TokKind) -> bool {
    scan.tokens.get(i).is_some_and(|t| t.kind == k && !t.has(tok_flags::NEWLINE_BEFORE))
}
#[inline(always)] pub(crate) fn is_tight_dot(scan: &DocScan<'_>, i: usize) -> bool { is_tight(scan, i, TokKind::Dot) }
#[inline(always)] pub(crate) fn skip_tight_dot(scan: &DocScan<'_>, i: usize) -> usize { i + usize::from(is_tight_dot(scan, i)) }
#[inline(always)] pub(crate) fn is_non_yr_num(scan: &DocScan<'_>, i: usize, max_len: u16) -> bool {
    scan.tokens.get(i).is_some_and(|t| t.kind == TokKind::Number && t.len <= max_len && !t.has(tok_flags::IS_YEAR))
}
#[inline(always)] pub(crate) fn is_upper_range(scan: &DocScan<'_>, i: usize, lo: u16, hi: u16) -> bool {
    scan.tokens.get(i).is_some_and(|t| t.kind == TokKind::Word && t.has(tok_flags::ALL_UPPER) && (lo..=hi).contains(&t.len))
}
#[inline(always)] pub(crate) fn close_le(scan: &DocScan<'_>, open: usize, max_off: usize) -> Option<usize> {
    scan.matching_close(open).filter(|&cl| cl <= open + max_off)
}
#[inline(always)] pub(crate) fn close_paren_within(scan: &DocScan<'_>, i: usize, max: usize) -> Option<usize> {
    scan.is_kind(i, TokKind::LParen).then(|| scan.close_within(i, max)).flatten()
}
#[inline(always)] pub(crate) fn tok_eq_any(scan: &DocScan<'_>, i: usize, ws: &[&str]) -> bool {
    scan.tokens.get(i).is_some_and(|t| ws.contains(&t.slice(scan.text)))
}
#[inline(always)] pub(crate) fn no_nl(scan: &DocScan<'_>, i: usize) -> bool {
    scan.tokens.get(i).is_some_and(|t| !t.has(tok_flags::NEWLINE_BEFORE))
}
#[inline(always)] pub(crate) fn no_bl(scan: &DocScan<'_>, i: usize) -> bool {
    scan.tokens.get(i).is_some_and(|t| !t.has(tok_flags::BLANK_LINE_BEFORE))
}

/// Match a dotted initialism like `U.S.C.` / `C.F.R.` / `L.R.` starting at `start`.
#[inline]
pub(crate) fn eat_dotted(scan: &DocScan<'_>, start: usize, letters: &[u8], tight: bool, ci: bool, req_internal_dots: bool) -> Option<usize> {
    let mut k = start;
    for (idx, &ch) in letters.iter().enumerate() {
        let t = *scan.tokens.get(k)?;
        if t.kind != TokKind::Word || t.len != 1 || (idx > 0 && tight && t.has(tok_flags::SPACE_BEFORE)) { return None; }
        let b = t.slice(scan.text).as_bytes()[0];
        if if ci { !b.eq_ignore_ascii_case(&ch) } else { b != ch } { return None; }
        k += 1;
        if is_tight_dot(scan, k) { k += 1; } else if req_internal_dots && idx + 1 < letters.len() { return None; }
    }
    Some(k)
}

/// Consume `open YYYY close` (e.g., `(1998)` or `[2020]`) returning `(after_close, year_span, year_i32)`.
#[inline]
pub(crate) fn eat_wrapped_year(scan: &DocScan<'_>, i: usize, open: TokKind, close: TokKind) -> Option<(usize, ByteSpan, Option<i32>)> {
    let toks = &scan.tokens;
    if i + 2 >= toks.len() || toks[i].kind != open || toks[i + 2].kind != close { return None; }
    let (sp, yn) = scan.tok_year(i + 1)?;
    Some((i + 3, sp, yn))
}

/// Extend a page token `pg_end` (exclusive) across an optional `-N` range on the same line.
#[inline]
pub(crate) fn extend_page_range(scan: &DocScan<'_>, pg_end: usize, same_line: bool) -> usize {
    let toks = &scan.tokens;
    let ok = pg_end + 1 < toks.len() && toks[pg_end].kind == TokKind::Dash
        && toks[pg_end + 1].kind == TokKind::Number && toks[pg_end + 1].len <= 5
        && (!same_line || (!toks[pg_end].has(tok_flags::NEWLINE_BEFORE) && !toks[pg_end + 1].has(tok_flags::NEWLINE_BEFORE)));
    if ok { pg_end + 2 } else { pg_end }
}

/// Spec for scanning a legislative/code provision identifier (`1983`, `78u(d)(2)`, `1.401(a)-1`, `45A(1)(b)`).
#[derive(Clone, Copy)]
pub(crate) struct IdScanSpec {
    pub allow_space_paren: bool, pub allow_brackets: bool, pub allow_dash_upper: bool,
    pub allow_sub_parens: bool, pub max_word: u16,
}

/// Shared zero-alloc provision/section identifier scanner starting at `start`.
#[inline]
pub(crate) fn scan_prov_id(scan: &DocScan<'_>, start: usize, limit_byte: usize, spec: IdScanSpec) -> Option<usize> {
    let (toks, first) = (&scan.tokens, *scan.tokens.get(start)?);
    if first.kind != TokKind::Number && !(first.kind == TokKind::Word && first.len <= spec.max_word && first.slice(scan.text).bytes().any(|b| b.is_ascii_digit())) {
        return None;
    }
    let mut k = start + 1;
    while k < toks.len() && (toks[k].start as usize) < limit_byte {
        let t = toks[k];
        if t.has(tok_flags::NEWLINE_BEFORE) { break; }
        if t.has(tok_flags::SPACE_BEFORE) {
            if !spec.allow_space_paren || t.kind != TokKind::LParen { break; }
            let Some(cl) = close_le(scan, k, 3).filter(|&cl| cl == k + 2 && (toks[k + 1].kind == TokKind::Number || (toks[k + 1].kind == TokKind::Word && toks[k + 1].len <= 3))) else { break };
            k = cl + 1;
            continue;
        }
        match t.kind {
            TokKind::Word if t.len <= spec.max_word => k += 1,
            TokKind::Dot | TokKind::Dash | TokKind::Slash | TokKind::Colon => {
                let ok = toks.get(k + 1).is_some_and(|nx| !nx.has(tok_flags::SPACE_BEFORE) && (nx.kind == TokKind::Number
                    || (nx.kind == TokKind::Word && nx.len <= spec.max_word
                        && (t.kind != TokKind::Dash || spec.allow_dash_upper || !nx.has(tok_flags::ALL_UPPER) || nx.len <= 2))));
                if !ok { break; }
                k += 2;
            }
            TokKind::LParen | TokKind::LBracket if (t.kind == TokKind::LParen && spec.allow_sub_parens) || (t.kind == TokKind::LBracket && spec.allow_brackets) => {
                let max_off = if t.kind == TokKind::LParen { 4 } else { 3 };
                let Some(cl) = close_le(scan, k, max_off).filter(|&cl| cl > k + 1 && cl - k <= 3 && !toks[cl].has(tok_flags::NEWLINE_BEFORE)) else { break };
                k = cl + 1;
            }
            _ => break,
        }
    }
    Some(k)
}

/// Zero-allocation cursor over `DocScan::tokens`.
#[derive(Clone, Copy)]
pub(crate) struct TokCur<'a> { pub scan: &'a DocScan<'a>, pub i: usize }

impl<'a> TokCur<'a> {
    #[inline(always)] pub const fn new(scan: &'a DocScan<'a>, i: usize) -> Self { Self { scan, i } }
    #[inline(always)] pub fn tok(&self) -> Option<Token> { self.scan.tokens.get(self.i).copied() }
    #[inline(always)] pub fn tok_at(&self, off: usize) -> Option<Token> { self.scan.tokens.get(self.i + off).copied() }
    #[inline(always)] pub fn word(&self) -> Option<&'a str> { self.tok().filter(|t| t.kind == TokKind::Word).map(|t| t.slice(self.scan.text)) }
    #[inline(always)] pub fn is_kind(&self, k: TokKind) -> bool { self.tok().is_some_and(|t| t.kind == k) }
    #[inline(always)] pub fn is_tight_kind(&self, k: TokKind) -> bool { self.tok().is_some_and(|t| t.kind == k && !t.has(tok_flags::SPACE_BEFORE)) }
    #[inline(always)] pub fn is_num(&self, max_len: u16) -> bool { self.tok().is_some_and(|t| t.kind == TokKind::Number && t.len <= max_len) }
    #[inline(always)] pub fn is_ci(&self, w: &str) -> bool { self.word().is_some_and(|s| s.eq_ignore_ascii_case(w)) }
    #[inline(always)] pub fn is_any_ci(&self, ws: &[&str]) -> bool { self.word().is_some_and(|s| crate::text::matches_ascii_ci(s, ws)) }
    #[inline(always)] pub fn eat_kind(&mut self, k: TokKind) -> bool { if self.is_kind(k) { self.i += 1; true } else { false } }
    #[inline(always)] pub fn eat_tight(&mut self, k: TokKind) -> bool { if self.is_tight_kind(k) { self.i += 1; true } else { false } }
    #[inline(always)] pub fn eat_dot(&mut self) -> bool { self.eat_kind(TokKind::Dot) }
    #[inline(always)] pub fn eat_comma(&mut self) -> bool { self.eat_kind(TokKind::Comma) }
    #[inline(always)] pub fn eat_ci(&mut self, w: &str) -> bool { if self.is_ci(w) { self.i += 1; true } else { false } }
    #[inline(always)] pub fn eat_any_ci(&mut self, ws: &[&str]) -> bool { if self.is_any_ci(ws) { self.i += 1; true } else { false } }

    /// Consume `No[.]` / `Nos[.]` / `No(s)[.]` / `Number` + optional `.` / `:` / `°`.
    #[inline(always)]
    pub fn eat_no_prefix(&mut self) -> bool {
        if !self.eat_any_ci(NO_NUM_KW) { return false; }
        if self.is_tight_kind(TokKind::LParen) && self.tok_at(2).is_some_and(|t| t.kind == TokKind::RParen)
            && self.tok_at(1).is_some_and(|t| t.kind == TokKind::Word && t.slice(self.scan.text).eq_ignore_ascii_case("s"))
        { self.i += 3; }
        let _ = self.eat_dot() || self.eat_kind(TokKind::Colon)
            || (self.tok().is_some_and(|t| t.kind == TokKind::OtherPunct && matches!(t.slice(self.scan.text), "°" | "º")) && { self.i += 1; true });
        true
    }

    /// Consume `D[ord] Mon[.] [,] YYYY` or `Mon[.] D[ord][,] YYYY` or `DD.MM.YYYY`.
    #[inline]
    pub fn eat_date(&mut self) -> Option<(ByteSpan, Option<i32>)> {
        let save = self.i;
        let eat_day = |c: &mut Self| {
            let Some(d) = c.tok().filter(|t| t.kind == TokKind::Number && t.len <= 2) else { return false };
            c.i += 1;
            if c.tok().is_some_and(|t| t.kind == TokKind::Word && !t.has(tok_flags::SPACE_BEFORE) && {
                let s = t.slice(c.scan.text);
                crate::text::matches_ascii_ci(s, ORD_KW) || (d.slice(c.scan.text) == "1" && s.eq_ignore_ascii_case("er"))
            }) { c.i += 1; }
            true
        };
        let eat_mon = |c: &mut Self| {
            if !c.word().is_some_and(vocab::is_month) { return false; }
            c.i += 1; c.eat_dot(); true
        };
        let tight_ok = |c: &Self, off: usize, pred: fn(Token) -> bool| c.tok_at(off).is_some_and(|t| !t.has(tok_flags::SPACE_BEFORE) && pred(t));
        let is_sep = |t: Token| matches!(t.kind, TokKind::Dot | TokKind::Slash);
        let ok = if self.is_num(2) {
            if tight_ok(self, 1, is_sep) && tight_ok(self, 2, |t| t.kind == TokKind::Number && t.len <= 2)
                && tight_ok(self, 3, is_sep) && tight_ok(self, 4, |t| t.has(tok_flags::IS_YEAR))
            {
                let (ysp, ynum) = self.scan.tok_year(self.i + 4)?;
                self.i += 5;
                return Some((ysp, ynum));
            }
            eat_day(self);
            eat_mon(self)
        } else {
            eat_mon(self) && eat_day(self)
        };
        if ok {
            self.eat_comma();
            if let Some(yr) = self.scan.tok_year(self.i) { self.i += 1; return Some(yr); }
        }
        self.i = save;
        None
    }

    /// Consume optional `[,] p.|pp. N[-M]`.
    #[inline]
    pub fn eat_page_trail(&mut self) -> bool {
        let save = self.i;
        self.eat_comma();
        if !self.eat_any_ci(P_KW) { self.i = save; return false; }
        self.eat_dot();
        if !self.is_num(6) { self.i = save; return false; }
        self.i += 1;
        if self.eat_kind(TokKind::Dash) && self.is_num(6) { self.i += 1; }
        true
    }

    /// Consume up to `max` chained items separated by `,` / `and` / `et` / `to` / `&`.
    #[inline]
    pub fn eat_plural_chain(&mut self, max: usize, mut item: impl FnMut(&mut Self) -> bool) {
        for _ in 0..max {
            let save = self.i;
            let (had_c, had_j) = (self.eat_comma(), self.eat_any_ci(AND_ET_TO) || self.eat_kind(TokKind::Amp));
            if !(had_c || had_j) || !item(self) { self.i = save; break; }
        }
    }
}

/// Declarative token pattern element for rigid docket / prefix citation forms.
#[derive(Clone, Copy)]
pub(crate) enum Pat {
    Lit(&'static str), LitAny(&'static [&'static str]), Sym(TokKind), TightSym(TokKind), OptSym(TokKind),
    Num(u16, u16), TightNum(u16, u16), Year, Yr2Or4, Upper(u16, u16), TightUpper(u16, u16), Month, OptNo,
}

/// Match a rigid `Pat` slice starting at token `start`, returning `(end_excl, opt_year_span, opt_year_num)`.
#[inline]
pub(crate) fn match_pat(scan: &DocScan<'_>, start: usize, pat: &[Pat]) -> Option<(usize, Option<ByteSpan>, Option<i32>)> {
    let mut c = TokCur::new(scan, start);
    let (mut y_sp, mut y_num) = (None, None);
    for &p in pat {
        match p {
            Pat::Lit(s) => if !c.eat_ci(s) { return None; },
            Pat::LitAny(ws) => if !c.eat_any_ci(ws) { return None; },
            Pat::Sym(k) => if !c.eat_kind(k) { return None; },
            Pat::TightSym(k) => if !c.eat_tight(k) { return None; },
            Pat::OptSym(k) => { c.eat_kind(k); }
            Pat::Num(lo, hi) | Pat::TightNum(lo, hi) => {
                let t = c.tok()?;
                if t.kind != TokKind::Number || (matches!(p, Pat::TightNum(..)) && t.has(tok_flags::SPACE_BEFORE)) || !(lo..=hi).contains(&t.len) { return None; }
                c.i += 1;
            }
            Pat::Year => { let (sp, yn) = scan.tok_year(c.i)?; y_sp = Some(sp); y_num = yn; c.i += 1; }
            Pat::Yr2Or4 => {
                let t = c.tok()?;
                if t.kind != TokKind::Number || !matches!(t.len, 2 | 4) { return None; }
                if t.has(tok_flags::IS_YEAR) { y_sp = Some(t.span()); y_num = parse_year_i32(t.slice(scan.text)); }
                c.i += 1;
            }
            Pat::Upper(lo, hi) | Pat::TightUpper(lo, hi) => {
                let t = c.tok()?;
                if t.kind != TokKind::Word || (matches!(p, Pat::TightUpper(..)) && t.has(tok_flags::SPACE_BEFORE))
                    || !t.has(tok_flags::ALL_UPPER) || !(lo..=hi).contains(&t.len) { return None; }
                c.i += 1;
            }
            Pat::Month => { if !c.word().is_some_and(vocab::is_month) { return None; } c.i += 1; }
            Pat::OptNo => { c.eat_no_prefix(); }
        }
    }
    Some((c.i, y_sp, y_num))
}

#[inline(always)] pub(crate) fn push_case(out: &mut ParseOutput, span: ByteSpan, kind: CaseCite, y_num: Option<i32>, reason: &'static str) {
    out.cites.push(ParsedCite::new(span, CiteKind::Case(kind), y_num, reason));
}
#[inline(always)] pub(crate) fn push_docket(out: &mut ParseOutput, span: ByteSpan, year: Option<ByteSpan>, y_num: Option<i32>, reason: &'static str) {
    out.cites.push(ParsedCite::new(span, CiteKind::Case(CaseCite::Docket { docket: span, year, month: None, day: None, court: None }), y_num, reason));
}
#[inline(always)] pub(crate) fn push_styled(out: &mut ParseOutput, span: ByteSpan, full_span: ByteSpan, style: Option<ByteSpan>, kind: CiteKind, y_num: Option<i32>, reason: &'static str) {
    let mut c = ParsedCite::new(span, kind, y_num, reason);
    c.full_span = full_span; c.style = style;
    out.cites.push(c);
}
#[inline(always)] pub(crate) fn push_pinned(
    out: &mut ParseOutput, (span, full_span, style): (ByteSpan, ByteSpan, Option<ByteSpan>), kind: CiteKind,
    (pin_kind, pin_spans, pin_cite_span): (PinpointKind, &[ByteSpan], ByteSpan), y_num: Option<i32>, reason: &'static str,
) {
    let ps = out.pins.len() as u32;
    out.pins.extend(pin_spans.iter().map(|&sp| ParsedPin { kind: pin_kind, span: sp, first: sp, last: None }));
    let mut c = ParsedCite::new(span, kind, y_num, reason);
    c.full_span = full_span; c.style = style;
    c.pins_start = ps; c.pins_len = pin_spans.len().min(u16::MAX as usize) as u16;
    c.pin_cite_span = Some(pin_cite_span);
    out.cites.push(c);
}
