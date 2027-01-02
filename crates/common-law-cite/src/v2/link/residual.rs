//! Native `v2` invariant-first residual decision builder.
//!
//! Operates directly over `DocScan` + `Scratch` (zero duplicate tokenization, zero regexes,
//! zero DTO round-trips) to surface unresolved citations, ambiguous Pass-1 links, and unparsed
//! bare/short-form spans paired with their **hard-invariant-pruned** feasible candidate sets
//! and compact relational feature vectors.

use crate::fx::{FxMap, FxSet};
use crate::model::{Authority, Form, Format, NoteRange, PinpointKind};
use crate::registry;
use crate::text::{
    contains_any_ascii_ci, contains_ascii_ci, ends_ascii_ci, is_year_bytes,
    jurisdiction_within, matches_ascii_ci, starts_ascii_ci, strip_prefix_ascii_ci, window_end,
    window_start, without_article,
};
use crate::v2::identity::{canonical_jur_id, explicit_title_jur, extract_party_slices};
use crate::v2::ir::{ByteSpan, CaseCite, CiteKind, LegCite, ParsedPin, RefCite, SecCite};
use crate::v2::lex::{tok_flags as tf, DocScan, TokKind};
use crate::v2::link::cluster::{CiteMeta, ClusterId};
use crate::v2::link::norm::{
    clean_party_ref, fold_word_hash, for_each_explicit_short_part,
    for_each_leg_acronyms, head_leg_noun_id, normalize_ref_name,
    strip_leg_title, NormalizedPin,
};
use crate::v2::link::ref_pass::{
    bare_prov_post_ok, bare_prov_prefix_ok, is_internal_self_ref, is_prov_tok_valid_at,
    tail_starts_with_of,
};
use crate::v2::link::resolve::{
    extract_pre_ref_clause_name, is_generic_or_institutional_party, parse_ibid_fn_target,
    pin_kind_compatible_with_auth, reporter_hashes,
};
use crate::v2::link::{map_raw_out, Scratch};
use crate::v2::parse::attach;
use crate::{Extent, Options};

pub const RESIDUAL_M_FEATS: usize = 32;
pub const RESIDUAL_C_FEATS: usize = 40;
pub const RESIDUAL_MAX_CANDS: usize = 16;

/// Structural category of a residual resolution decision point.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum SlotKind {
    /// Pass-1 parsed an explicit citation form (`Ibid`, `Supra`, `Short`, named `Reference`, `BareAct`)
    /// and abstained; invariants prune impossible targets before disambiguation.
    ExplicitDisambig = 0,
    /// Unanchored bare pinpoint/locator (`s. 51`, `at [45]`, `para. 12`) or unparsed lexical short form
    /// (`Vavilov`, `the Act`) requiring both external-vs-prose gating and disambiguation.
    BareGate = 1,
    /// Pass-1 linked a reference, and hard invariants still leave >= 2 competing feasible authorities.
    P1Verify = 2,
}

/// Target authority reference in output coordinates (`ExtractResponse.citations` / `source_parts`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ResidualTarget {
    Cite(u32),
    SourcePart(u32),
}

/// One feasible, invariant-checked candidate authority for a [`ResidualSlot`].
#[derive(Clone, Debug)]
pub struct ResidualCandidate {
    pub auth_id: u32,
    pub target: ResidualTarget,
    pub authority: Authority,
    pub is_core_cl: bool,
    pub is_p1_target: bool,
    pub feats: [f32; RESIDUAL_C_FEATS],
}

/// One residual decision slot in reading order.
#[derive(Clone, Debug)]
pub struct ResidualSlot {
    pub slot_id: u32,
    pub kind: SlotKind,
    /// `0=Ibid, 1=SupraNum, 2=SupraUnnum, 3=ShortRep, 4=NamedRef, 5=BareAct, 6=BareProv, 7=BareLoc, 8=LexAlias`
    pub form_bucket: u8,
    /// Live output `CiteId.0` if already emitted in `ResolvedView::cites()`, else `None`.
    pub cite_id: Option<u32>,
    pub span: ByteSpan,
    pub para_id: u32,
    pub sent_id: u32,
    pub note_id: i32,
    pub quote_id: i32,
    /// Non-zero normalized term cluster ID for document-wide one-sense-per-discourse pooling.
    pub term_id: u32,
    /// Non-zero contiguous same-paragraph same-pin-kind run ID.
    pub pin_run_id: u32,
    /// Number of raw authorities before invariant pruning (diagnostic).
    pub raw_cand_count: u16,
    pub feats: [f32; RESIDUAL_M_FEATS],
    pub cands: Vec<ResidualCandidate>,
}

/// All residual resolution slots and authority graph metadata for one document.
#[derive(Clone, Debug, Default)]
pub struct ResidualDoc {
    pub n_auths: u32,
    pub n_paras: u32,
    pub n_sents: u32,
    pub n_terms: u32,
    pub slots: Vec<ResidualSlot>,
}

// ---------------------------------------------------------------------------
// Internal Authority Representation (built once from v2 Scratch)
// ---------------------------------------------------------------------------

struct AuthEntry {
    auth_id: u32,
    target: ResidualTarget,
    cluster_id: Option<ClusterId>,
    source_part_idx: Option<u32>,
    authority: Authority,
    is_core_cl: bool,
    is_eu: bool,
    is_french: bool,
    uses_article: bool,
    has_neutral: bool,
    has_format: bool,
    is_pdf_url: bool,
    has_style: bool,
    head_noun_id: u8,
    court_tier: u8, // 0=unknown, 1=HighCourt, 2=SCA, 3=ConstitutionalCourt
    year: Option<i16>,
    jurisdiction: Option<&'static str>,
    title_raw: String,
    // Typed work-extent envelope aggregated across ALL parallel keys in the cluster
    ext_last_page: Option<u64>,
    ext_paragraphs: Option<u64>,
    ext_sections: Option<[u64; 2]>,
    // Reporter start pages (for reporter-page bounds checking)
    rep_start_pages: Vec<u32>,
    journal_start_page: Option<u32>,
    // Causal occurrence timeline (sorted by byte_start; includes Pass-1 resolved refs with strict zero-self-echo!)
    occ_bytes: Vec<(u32, u32)>,      // (start_byte, end_byte)
    occ_orders: Vec<(u32, u32)>,     // (reading_order, start_byte)
    occ_notes: Vec<(u32, u32, bool)>, // (note_idx, start_byte, is_main_non_paren) where cited
    occ_quotes: Vec<(i32, u32)>,     // (quote_id, start_byte) where cited
    // Observed pinpoints (byte_start, kind, first_num, dotted_major)
    obs_pins: Vec<(u32, PinpointKind, Option<u32>, Option<u32>)>,
    // Lexical surface sets (normalized hashes from v2::link::norm)
    explicit_short_hashes: FxSet<u64>,
    exact_name_hashes: FxSet<u64>,
    acronym_hashes: FxSet<u64>,
    distinctive_hashes: FxSet<u64>,
    first_byte: u32,
}

impl AuthEntry {
    fn last_prior_byte(&self, pos: u32) -> Option<(u32, u32)> {
        let idx = self.occ_bytes.partition_point(|&(s, _)| s < pos);
        (idx > 0).then(|| self.occ_bytes[idx - 1])
    }

    fn freq_before(&self, pos: u32) -> u32 {
        self.occ_bytes.partition_point(|&(s, _)| s < pos) as u32
    }

    fn local_freq(&self, pos: u32, radius: u32) -> u32 {
        let hi = self.occ_bytes.partition_point(|&(s, _)| s < pos);
        let lo = self.occ_bytes.partition_point(|&(s, _)| s < pos.saturating_sub(radius));
        (hi - lo) as u32
    }

    fn min_order_dist(&self, ord: u32, excl_sb: u32) -> u32 {
        let idx = self.occ_orders.partition_point(|&(o, _)| o < ord);
        let mut best = u32::MAX;
        for &(o, s) in self.occ_orders[..idx].iter().rev() {
            if s != excl_sb { best = best.min(ord - o); break; }
        }
        for &(o, s) in &self.occ_orders[idx..] {
            if s != excl_sb { best = best.min(o - ord); break; }
        }
        best
    }

    fn in_note_excl(&self, ni: u32, excl_sb: u32) -> bool {
        self.occ_notes.iter().any(|&(n, s, _)| n == ni && s != excl_sb)
    }

    fn in_note_main_excl(&self, ni: u32, excl_sb: u32) -> bool {
        self.occ_notes.iter().any(|&(n, s, main)| n == ni && s != excl_sb && main)
    }

    fn in_note_main_before(&self, ni: u32, pos: u32) -> bool {
        self.occ_notes.iter().any(|&(n, s, main)| n == ni && s < pos && main)
    }

    fn in_quote_before(&self, qid: i32, pos: u32) -> bool {
        qid >= 0 && self.occ_quotes.iter().any(|&(q, s)| q == qid && s < pos)
    }

    fn has_any_rule_pin(&self) -> bool {
        self.obs_pins.iter().any(|&(_, k, _, _)| k == PinpointKind::Rule)
    }

    fn fits_extent(&self, pins: &[SimplePin]) -> bool {
        for p in pins {
            let Some(num) = p.last_num.or(p.first_num).map(u64::from) else { continue };
            match p.kind {
                PinpointKind::Page => {
                    if self.ext_last_page.is_some_and(|m| num > m) { return false; }
                }
                PinpointKind::Paragraph => {
                    if self.ext_paragraphs.is_some_and(|m| num > m) { return false; }
                }
                PinpointKind::Section | PinpointKind::Subsection => {
                    if self.ext_sections.is_some_and(|[lo, hi]| num < lo || num > hi) { return false; }
                }
                _ => {}
            }
        }
        true
    }

    fn extent_fit_signal(&self, pins: &[SimplePin]) -> (bool, f32) {
        for p in pins {
            let Some(num) = p.last_num.or(p.first_num).map(u64::from) else { continue };
            match p.kind {
                PinpointKind::Page => if let Some(m) = self.ext_last_page {
                    if num <= m && m > 0 { return (true, (num as f32 / m as f32).clamp(0.0, 1.0)); }
                },
                PinpointKind::Paragraph => if let Some(m) = self.ext_paragraphs {
                    if num <= m && m > 0 { return (true, (num as f32 / m as f32).clamp(0.0, 1.0)); }
                },
                PinpointKind::Section | PinpointKind::Subsection => if let Some([lo, hi]) = self.ext_sections {
                    if num >= lo && num <= hi && hi >= lo {
                        let ratio = ((num - lo) as f32 / (hi - lo).max(1) as f32).clamp(0.0, 1.0);
                        return (true, ratio);
                    }
                },
                _ => {}
            }
        }
        (false, 0.0)
    }

    /// Hard pinpoint-kind & reporter-page feasibility check (enforced on EVERY form).
    fn locator_fits(&self, pins: &[SimplePin], raw_pin: &str, form_bucket: u8, is_named_ref: bool) -> bool {
        if pins.is_empty() { return true; }
        let raw_low = raw_pin.to_ascii_lowercase();
        let at_bracket = raw_low.contains("at [") || raw_low.contains("at para");
        let is_bare = matches!(form_bucket, 0 | 6 | 7); // Ibid | BareProv | BareLoc
        match self.authority {
            a if a.is_legislation() => {
                let has_explicit_page_cue = raw_low.contains("p.") || raw_low.contains("pp.") || raw_low.contains("page");
                for p in pins {
                    match p.kind {
                        PinpointKind::Page if !self.has_format || (a == Authority::Statute && !has_explicit_page_cue) => return false,
                        PinpointKind::Paragraph if a == Authority::Statute && !self.is_eu && (!self.has_format || at_bracket) => return false,
                        PinpointKind::Article if is_bare && a == Authority::Statute && !self.is_french && !self.is_eu && !self.uses_article && !contains_ascii_ci(&self.title_raw, b"code") => return false,
                        PinpointKind::Regulation | PinpointKind::Rule => {
                            let plain_stat = a == Authority::Statute && !self.is_eu
                                && !contains_any_ascii_ci(&self.title_raw, &[b"code", b"rule", b"regulation", b"order", b"procedure"]);
                            if plain_stat && (p.kind == PinpointKind::Regulation || (starts_ascii_ci(raw_pin.trim_start(), &["rule", "r.", "r "]) && !self.has_any_rule_pin())) {
                                return false;
                            }
                        }
                        PinpointKind::Section if form_bucket == 0 && a == Authority::Treaty && raw_pin.contains('§') => return false,
                        _ => {}
                    }
                }
                if is_bare && pins.iter().any(|p| is_prov_kind(p.kind)) {
                    let fk = pins.first().map(|p| p.kind);
                    if !pin_kind_compatible_with_auth(
                        fk,
                        self.authority,
                        self.is_french.then_some("fr"),
                        self.is_eu,
                        &self.title_raw,
                        self.uses_article,
                    ) {
                        return false;
                    }
                }
                true
            }
            Authority::Case => {
                let is_us = self.jurisdiction.is_some_and(|j| j == "us" || j.starts_with("us-"));
                let sec_g = !is_us && raw_pin.contains('§') && !raw_pin.contains('.') && !raw_pin.contains('(');
                if pins.iter().any(|p| is_prov_kind(p.kind) && !(p.kind == PinpointKind::Section && sec_g)) {
                    return false;
                }
                // Reporter page bounds check for Page pinpoints on reporter-only cases (including Supra!)
                let pages: Vec<u32> = pins.iter().filter(|p| p.kind == PinpointKind::Page).filter_map(|p| p.first_num).collect();
                if !pages.is_empty() && !self.rep_start_pages.is_empty() {
                    let has_p_cue = raw_low.contains("p.") || raw_low.contains("page");
                    if self.has_neutral && !has_p_cue {
                        return true;
                    }
                    let max_off = if is_us { 150 } else { 200 };
                    let skip_lo = is_named_ref && !has_p_cue && !matches!(form_bucket, 1 | 2);
                    let fits = self.rep_start_pages.iter().any(|&fpg| {
                        pages.iter().all(|&pg| (skip_lo || pg >= fpg) && pg <= fpg.saturating_add(max_off))
                    });
                    if !fits { return false; }
                }
                true
            }
            Authority::Journal => {
                if pins.iter().any(|p| is_prov_kind(p.kind) || (p.kind == PinpointKind::Paragraph && form_bucket == 0)) {
                    return false;
                }
                if let Some(fpg) = self.journal_start_page {
                    let pages: Vec<u32> = pins.iter().filter(|p| p.kind == PinpointKind::Page).filter_map(|p| p.first_num).collect();
                    if !pages.is_empty() && !matches!(form_bucket, 1 | 2) {
                        if !pages.iter().all(|&pg| pg >= fpg && pg <= fpg.saturating_add(150)) {
                            return false;
                        }
                    }
                }
                true
            }
            Authority::Webpage => {
                let non_pdf = !self.is_pdf_url && (form_bucket == 0 || !self.has_style);
                !pins.iter().any(|p| (p.kind == PinpointKind::Page && non_pdf) || is_prov_kind(p.kind))
            }
            _ => {
                // Secondary/Book/Unknown/SourcePart: never matches bare statutory `s.` / `reg.` / `Schedule`
                // and never matches bare `at [N]` (bracketed paragraph locator -> Case/Tribunal/EU only!).
                if is_bare && (at_bracket || (pins.iter().any(|p| matches!(p.kind, PinpointKind::Section | PinpointKind::Subsection | PinpointKind::Regulation | PinpointKind::Schedule)) && !raw_pin.contains('§'))) {
                    return false;
                }
                true
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SimplePin {
    kind: PinpointKind,
    first_num: Option<u32>,
    last_num: Option<u32>,
    dotted_major: Option<u32>,
    has_sublocator: bool,
}

#[inline]
fn is_prov_kind(k: PinpointKind) -> bool {
    matches!(
        k,
        PinpointKind::Section
            | PinpointKind::Subsection
            | PinpointKind::Article
            | PinpointKind::Rule
            | PinpointKind::Regulation
            | PinpointKind::Clause
            | PinpointKind::Order
            | PinpointKind::Schedule
    )
}

#[inline]
fn is_core_cl_meta(m: &CiteMeta) -> bool {
    (m.authority == Authority::Case || m.authority.is_legislation())
        && matches!(
            m.format,
            Some(
                Format::Neutral
                    | Format::Reporter
                    | Format::CanLii
                    | Format::StatuteVolume
                    | Format::RegulationSeries
                    | Format::Code
            )
        )
}

#[inline]
fn is_stopword_low(w: &str) -> bool {
    matches!(
        w,
        "the" | "of" | "and" | "in" | "to" | "for" | "on" | "at" | "by" | "a" | "an" | "v"
            | "vs" | "re" | "no" | "nos" | "s" | "ss" | "sec" | "section" | "sections" | "sub"
            | "art" | "article" | "articles" | "para" | "paras" | "paragraph" | "p" | "pp"
            | "r" | "rr" | "cl" | "clause" | "that" | "this" | "as" | "with" | "from" | "or"
            | "be" | "is" | "was" | "were" | "are" | "been" | "has" | "have" | "had" | "not"
            | "it" | "its" | "which" | "who" | "whom" | "their" | "they" | "them" | "such"
            | "any" | "all" | "may" | "shall" | "must" | "would" | "could" | "should" | "can"
            | "will" | "under" | "pursuant" | "see" | "also" | "supra" | "ibid" | "id" | "note"
            | "notes" | "n" | "reg" | "regs" | "regulation" | "regulations" | "rule" | "rules"
            | "order" | "part" | "div" | "division" | "sch" | "schedule" | "chapter" | "ch"
            | "pt" | "but" | "if" | "so" | "than" | "then" | "there" | "here" | "where" | "when"
            | "while" | "into" | "about" | "over" | "after" | "before" | "between" | "other"
            | "only" | "more" | "most" | "very" | "upon" | "within" | "without" | "whether"
            | "because" | "however" | "act" | "acts" | "code" | "law" | "laws" | "statute"
            | "statutes" | "bill" | "ordinance" | "directive" | "treaty" | "protocol"
            | "convention" | "charter" | "constitution" | "court" | "state" | "federal"
            | "provincial" | "commonwealth" | "republic" | "canada" | "united" | "states"
            | "kingdom" | "australia" | "zealand" | "south" | "africa" | "india" | "england"
            | "wales" | "scotland" | "ireland" | "ltd" | "limited" | "inc" | "corp"
            | "corporation" | "co" | "pty" | "plc" | "llc" | "llp" | "et" | "al" | "anor"
            | "ors" | "others" | "another" | "minister" | "attorney" | "general" | "director"
            | "commissioner" | "secretary" | "board" | "commission" | "council" | "tribunal"
            | "authority" | "queen" | "king" | "crown" | "rex" | "regina" | "people"
            | "government" | "department" | "ministry" | "public" | "national"
    )
}

/// True if byte position `sb` sits inside an explanatory parenthetical such as
/// `(citing X)`, `(quoting Y)`, `(discussing Z)`, `(applying W)`, `(distinguishing V)`.
/// Under Bluebook/OSCOLA/McGill rules, a nested explanatory parenthetical citation does not
/// become the antecedent of a subsequent `Ibid.` / `Id.`.
fn is_in_explanatory_paren(text: &str, sb: u32) -> bool {
    let pre = text.get(window_start(text, sb as usize, 72)..sb as usize).unwrap_or("");
    let Some(open) = pre.rfind('(') else { return false };
    let inner = &pre[open + 1..];
    if inner.contains(')') || inner.contains('\n') { return false; }
    let trimmed = inner.trim_start();
    starts_ascii_ci(trimmed, &[
        "citing ", "quoting ", "discussing ", "applying ", "distinguishing ",
        "following ", "referring to ", "comparing ", "see also ", "cited in ", "quoted in ",
    ])
}

fn is_short_name_tok(tok: &str) -> bool {
    tok.len() == 2 && tok.as_bytes()[0].is_ascii_uppercase() && tok.as_bytes()[1].is_ascii_lowercase()
        && !matches!(tok, "In" | "Of" | "To" | "At" | "By" | "On" | "Or" | "As" | "An" | "If" | "Re" | "Ex" | "De" | "La" | "Le" | "Du" | "Et" | "El" | "Al" | "No" | "Mr" | "Ms" | "Dr" | "St" | "Jr" | "Sr" | "Co" | "Vs")
}

fn push_distinctive_hashes(text: &str, out: &mut FxSet<u64>) {
    for tok in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        if (tok.len() < 3 && !is_short_name_tok(tok)) || tok.bytes().all(|b| b.is_ascii_digit()) { continue; }
        let low = tok.to_ascii_lowercase();
        if !is_stopword_low(&low) {
            out.insert(fold_word_hash(&low));
        }
    }
}

fn collect_distinctive_vec(text: &str, cap: usize) -> Vec<u64> {
    let mut out = Vec::new();
    for tok in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        if (tok.len() < 3 && !is_short_name_tok(tok)) || tok.bytes().all(|b| b.is_ascii_digit()) { continue; }
        let low = tok.to_ascii_lowercase();
        if !is_stopword_low(&low) {
            let h = fold_word_hash(&low);
            if !out.contains(&h) {
                out.push(h);
                if out.len() >= cap { break; }
            }
        }
    }
    out
}

fn extract_dotted_major_from_str(s: &str) -> Option<u32> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let st = i;
            while i < b.len() && b[i].is_ascii_digit() { i += 1; }
            if i + 1 < b.len() && b[i] == b'.' && b[i + 1].is_ascii_digit() {
                if let Ok(v) = s[st..i].parse::<u32>() {
                    if !(i - st == 4 && (1750..=2035).contains(&v)) { return Some(v); }
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

fn extract_explicit_year(s: &str) -> Option<i16> {
    for tok in s.split(|c: char| !c.is_ascii_digit()) {
        if tok.len() == 4 && is_year_bytes(tok.as_bytes()) {
            if let Ok(y) = tok.parse::<i16>() { return Some(y); }
        }
    }
    None
}

fn extract_self_party_hashes(text: &str) -> FxSet<u64> {
    let mut out = FxSet::default();
    let hdr_end = window_end(text, 0, 1_400);
    let hdr = &text[..hdr_end];
    for line in hdr.lines().take(36) {
        let t = line.trim();
        if t.len() < 3 || t.len() > 140 { continue; }
        if let Some((pl, df)) = extract_party_slices(t) {
            push_distinctive_hashes(clean_party_ref(pl), &mut out);
            push_distinctive_hashes(clean_party_ref(df), &mut out);
        } else if contains_any_ascii_ci(t, &[b"appellant", b"respondent", b"plaintiff", b"defendant", b"applicant", b"petitioner", b"claimant", b"accused"]) {
            push_distinctive_hashes(t, &mut out);
        }
    }
    out
}

fn build_sentence_breaks(scan: &DocScan<'_>) -> Vec<u32> {
    let mut breaks = vec![0u32];
    let toks = &scan.tokens;
    for (i, t) in toks.iter().enumerate() {
        if t.has(tf::BLANK_LINE_BEFORE) {
            if breaks.last().copied() != Some(t.start) { breaks.push(t.start); }
        } else if t.kind == TokKind::Dot && i + 1 < toks.len() && toks[i + 1].has(tf::SPACE_BEFORE) {
            let abbrev = i > 0 && toks[i - 1].kind == TokKind::Word && (toks[i - 1].len <= 2 || crate::v2::link::norm::is_sentence_abbrev(toks[i - 1].slice(scan.text)));
            if !abbrev {
                let b = toks[i + 1].start;
                if breaks.last().copied() != Some(b) { breaks.push(b); }
            }
        }
    }
    breaks
}

fn lookup_extent_for_key(key: &str, opts: &Options, rs: &crate::v2::link::resolve::ResolveScratch) -> Option<Extent> {
    if let Some(&ei) = rs.extent_map.get(&fold_word_hash(key)) {
        return opts.extents.get(ei).cloned();
    }
    crate::extents::registered(key)
}

// ---------------------------------------------------------------------------
// 1. Build Canonical Document Authority Table directly from v2 Scratch
// ---------------------------------------------------------------------------

fn build_auth_table(
    text: &str,
    opts: &Options,
    scratch: &Scratch,
) -> (Vec<AuthEntry>, FxMap<ClusterId, usize>, FxMap<u32, usize>, FxMap<u32, usize>) {
    let mut auths: Vec<AuthEntry> = Vec::new();
    let mut cid_to_auth: FxMap<ClusterId, usize> = FxMap::default();
    let mut raw_to_auth: FxMap<u32, usize> = FxMap::default();
    let mut part_to_auth: FxMap<u32, usize> = FxMap::default();
    let cites = &scratch.parsed.cites;
    let meta = &scratch.meta;
    let rs = &scratch.resolve_scratch;
    let pins_all = &scratch.norm_pins;
    let pin_ranges = &scratch.tmp_pin_ranges;
    let pin_buf = scratch.pin_buf.as_str();

    let quote_id_at = |byte_pos: u32| -> i32 {
        let qs = &scratch.quote_map.ranges;
        let idx = qs.partition_point(|r| r.end <= byte_pos);
        if idx < qs.len() && qs[idx].start <= byte_pos && byte_pos < qs[idx].end { idx as i32 } else { -1 }
    };

    // (a) Every AuthorityCluster with >= 1 live Form::Full member (zero Supra-only dangling clusters!)
    for cl in &scratch.clusters {
        let s = cl.members_start as usize;
        let e = (s + cl.members_len as usize).min(scratch.cluster_members.len());
        let members = &scratch.cluster_members[s..e];
        let mut live_full_out: Option<u32> = None;
        let mut has_live_full = false;
        let mut is_core_cl = false;
        let mut has_neutral = false;
        let mut has_format = false;
        let mut is_eu = false;
        let mut is_french = false;
        let mut is_pdf_url = false;
        let mut has_style = false;
        let mut court_tier: u8 = 0;
        let mut rep_start_pages: Vec<u32> = Vec::new();
        let mut journal_start_page: Option<u32> = None;

        // First pick head_out_id: prefer cluster.head_cite (already demotes plain doc titles
        // and bad leg heads), else first non-caption, non-authority-list body Full member!
        let mut fallback_full_out: Option<u32> = None;
        if let Some(hm) = meta.get(cl.head_cite as usize) {
            if !hm.dropped && hm.form == Form::Full && !hm.in_caption && !hm.in_authority_list {
                if let Some(oid) = map_raw_out(&scratch.raw_to_out, cl.head_cite) {
                    live_full_out = Some(oid);
                    fallback_full_out = Some(oid);
                }
            }
        }
        for &mi in members {
            let m = &meta[mi as usize];
            if m.dropped { continue; }
            if m.form == Form::Full {
                has_live_full = true;
                if let Some(oid) = map_raw_out(&scratch.raw_to_out, mi) {
                    if fallback_full_out.is_none() { fallback_full_out = Some(oid); }
                    if live_full_out.is_none() && !m.in_caption && !m.in_authority_list {
                        live_full_out = Some(oid);
                    }
                }
            }
            if is_core_cl_meta(m) { is_core_cl = true; }
            if m.format == Some(Format::Neutral) { has_neutral = true; }
            if m.format.is_some() { has_format = true; }
            if m.language == Some("fr") { is_french = true; }
            let c = &cites[mi as usize];
            if m.authority == Authority::Case && court_tier == 0 {
                let fs = c.full_span.slice(text);
                let pre_c = text.get(window_start(text, c.full_span.start as usize, 40)..c.full_span.start as usize).unwrap_or("");
                let pre_sent = pre_c.rsplit(['.', ';', '\n']).next().unwrap_or("");
                if fs.contains("(CC)") || fs.contains("ZACC") || fs.contains("CC)") || fs.contains("HKCFA") || fs.contains("UKSC")
                    || contains_ascii_ci(fs, b"constitutional court")
                    || pre_sent.contains("CFA ") || pre_sent.contains("the CFA")
                {
                    court_tier = 3;
                } else if fs.contains("(SCA)") || fs.contains("ZASCA") || fs.contains("HKCA") || fs.contains("EWCA")
                    || contains_ascii_ci(fs, b"supreme court of appeal")
                    || pre_sent.contains("the CA ") || contains_ascii_ci(pre_sent, b"court of appeal")
                {
                    court_tier = 2;
                } else if fs.contains("(HC)") || fs.contains("ZAGPPHC") || fs.contains("ZAWCHC") || fs.contains("ZAFSHC")
                    || fs.contains("ZAKZDHC") || fs.contains("EWHC") || fs.contains("HKCFI")
                {
                    court_tier = 1;
                }
            }
            if matches!(c.kind, CiteKind::Leg(LegCite::Eu { .. })) { is_eu = true; }
            if c.style.or(m.inherited_style).is_some() { has_style = true; }
            if contains_ascii_ci(c.span.slice(text), b".pdf") { is_pdf_url = true; }
            if let CiteKind::Case(CaseCite::Reporter { page, .. }) = c.kind {
                let ps = page.slice(text);
                if !ps.contains('-') {
                    if let Some(fpg) = NormalizedPin::leading_u32(ps) {
                        if !rep_start_pages.contains(&fpg) { rep_start_pages.push(fpg); }
                    }
                }
            } else if let CiteKind::Sec(SecCite::Journal { page: Some(page), .. }) = c.kind {
                if journal_start_page.is_none() {
                    journal_start_page = NormalizedPin::leading_u32(page.slice(text));
                }
            }
        }
        let (true, Some(out_id)) = (has_live_full, live_full_out.or(fallback_full_out)) else { continue };

        // Aggregate extents across ALL keys in this cluster!
        let (mut ext_last_page, mut ext_paragraphs, mut ext_sections): (Option<u64>, Option<u64>, Option<[u64; 2]>) = (None, None, None);
        let ks = cl.keys_start as usize;
        let ke = (ks + cl.keys_len as usize).min(scratch.cluster_keys.len());
        for ksl in &scratch.cluster_keys[ks..ke] {
            if let Some(kstr) = ksl.as_str(&scratch.key_buf) {
                if let Some(ext) = lookup_extent_for_key(kstr, opts, rs) {
                    if let Some(lp) = ext.last_page { ext_last_page = Some(ext_last_page.map_or(lp, |p| p.max(lp))); }
                    if let Some(pr) = ext.paragraphs { ext_paragraphs = Some(ext_paragraphs.map_or(pr, |p| p.max(pr))); }
                    if let Some([lo, hi]) = ext.sections {
                        ext_sections = Some(ext_sections.map_or([lo, hi], |[plo, phi]| [plo.min(lo), phi.max(hi)]));
                    }
                }
            }
        }

        let head_c = &cites[cl.head_cite as usize];
        let head_m = &meta[cl.head_cite as usize];
        let title_str = cl.style.or(head_c.style).or(head_m.inherited_style).unwrap_or(head_c.span).slice(text).trim();
        let stripped_leg = strip_leg_title(title_str);
        let head_noun_id = rs.cluster_head_noun.get(cl.id.0 as usize).copied().filter(|&v| v != 0)
            .or_else(|| head_leg_noun_id(stripped_leg).map(|(id, _)| id))
            .unwrap_or(0);

        let mut explicit_short_hashes = FxSet::default();
        let mut exact_name_hashes = FxSet::default();
        let mut acronym_hashes = FxSet::default();
        let mut distinctive_hashes = FxSet::default();

        let mut occ_bytes: Vec<(u32, u32)> = Vec::new();
        let mut occ_orders: Vec<(u32, u32)> = Vec::new();
        let mut occ_notes: Vec<(u32, u32, bool)> = Vec::new();
        let mut occ_quotes: Vec<(i32, u32)> = Vec::new();
        let mut obs_pins: Vec<(u32, PinpointKind, Option<u32>, Option<u32>)> = Vec::new();

        for &mi in members {
            let m = &meta[mi as usize];
            let c = &cites[mi as usize];
            if m.dropped { continue; }
            occ_bytes.push((c.full_span.start, c.full_span.end));
            let ord = rs.order_pos.get(mi as usize).copied().unwrap_or(mi);
            occ_orders.push((ord, c.full_span.start));
            if let Some(ni) = m.note_idx { occ_notes.push((ni, c.full_span.start, !is_in_explanatory_paren(text, c.full_span.start))); }
            let qid = quote_id_at(c.span.start);
            if qid >= 0 { occ_quotes.push((qid, c.full_span.start)); }

            // Pins on this member
            if let Some(&(ps, pl)) = pin_ranges.get(mi as usize) {
                let p_end = (ps as usize + pl as usize).min(pins_all.len());
                for pin in &pins_all[ps as usize..p_end] {
                    let loc = &pin_buf[pin.locator_start as usize..pin.locator_start as usize + pin.locator_len as usize];
                    let dm = extract_dotted_major_from_str(loc);
                    obs_pins.push((c.span.start, pin.kind, pin.first_num, dm));
                }
            }

            // Lexical surfaces from v2::link::norm
            if let Some(es) = c.explicit_short.or(m.inherited_short) {
                for_each_explicit_short_part(es.slice(text).trim(), |part| {
                    let clean = normalize_ref_name(part);
                    if clean.len() >= 2 {
                        explicit_short_hashes.insert(fold_word_hash(clean));
                        exact_name_hashes.insert(fold_word_hash(clean));
                        push_distinctive_hashes(clean, &mut distinctive_hashes);
                    }
                });
            }
            if let Some(st) = c.style.or(m.inherited_style).or(m.anchor_title) {
                let raw_st = st.slice(text).trim();
                let norm_st = normalize_ref_name(raw_st);
                if norm_st.len() >= 2 {
                    exact_name_hashes.insert(fold_word_hash(norm_st));
                    push_distinctive_hashes(norm_st, &mut distinctive_hashes);
                }
                if m.authority == Authority::Case {
                    if let Some((pl, df)) = extract_party_slices(raw_st) {
                        for party in [pl, df] {
                            let pc = normalize_ref_name(clean_party_ref(party));
                            if pc.len() >= 3 && !is_generic_or_institutional_party(pc) {
                                exact_name_hashes.insert(fold_word_hash(pc));
                                push_distinctive_hashes(pc, &mut distinctive_hashes);
                            }
                        }
                    }
                } else if m.authority.is_legislation() {
                    let sl = strip_leg_title(raw_st);
                    if sl.len() >= 3 {
                        exact_name_hashes.insert(fold_word_hash(sl));
                        push_distinctive_hashes(sl, &mut distinctive_hashes);
                        for_each_leg_acronyms(sl, sl, true, true, |acr| {
                            acronym_hashes.insert(fold_word_hash(acr));
                        });
                    }
                }
            }
        }
        if cl.authority.is_legislation() && stripped_leg.len() >= 3 {
            exact_name_hashes.insert(fold_word_hash(stripped_leg));
            push_distinctive_hashes(stripped_leg, &mut distinctive_hashes);
            for_each_leg_acronyms(stripped_leg, stripped_leg, true, true, |acr| {
                acronym_hashes.insert(fold_word_hash(acr));
            });
        }
        occ_bytes.sort_unstable();
        occ_orders.sort_unstable();
        let first_byte = occ_bytes.first().map_or(head_c.full_span.start, |&(s, _)| s);

        let idx = auths.len();
        cid_to_auth.insert(cl.id, idx);
        for &mi in members {
            raw_to_auth.insert(mi, idx);
        }
        auths.push(AuthEntry {
            auth_id: idx as u32,
            target: ResidualTarget::Cite(out_id),
            cluster_id: Some(cl.id),
            source_part_idx: None,
            authority: cl.authority,
            is_core_cl,
            is_eu,
            is_french,
            uses_article: rs.statute_uses_article.contains(&cl.id),
            has_neutral,
            has_format,
            is_pdf_url,
            has_style,
            head_noun_id,
            court_tier,
            year: cl.year.or(head_m.year_num),
            jurisdiction: cl.jurisdiction.or(head_m.jurisdiction),
            title_raw: title_str.to_owned(),
            ext_last_page,
            ext_paragraphs,
            ext_sections,
            rep_start_pages,
            journal_start_page,
            occ_bytes,
            occ_orders,
            occ_notes,
            occ_quotes,
            obs_pins,
            explicit_short_hashes,
            exact_name_hashes,
            acronym_hashes,
            distinctive_hashes,
            first_byte,
        });
    }

    // (b) Un-cited, non-prose, non-reference-only SourcePartSpan entries (books/articles/reports in notes)
    for (pi, part) in scratch.parts.iter().enumerate() {
        if part.is_reference_only || part.is_prose_only { continue; }
        if part.first_cite.is_some_and(|fc| !meta[fc as usize].dropped) { continue; }
        let raw_txt = part.span.slice(text).trim();
        if raw_txt.len() < 4 { continue; }
        let mut explicit_short_hashes = FxSet::default();
        let mut exact_name_hashes = FxSet::default();
        let mut distinctive_hashes = FxSet::default();
        if let Some(es) = part.explicit_short {
            for_each_explicit_short_part(es.slice(text).trim(), |p| {
                let c = normalize_ref_name(p);
                if c.len() >= 2 {
                    explicit_short_hashes.insert(fold_word_hash(c));
                    exact_name_hashes.insert(fold_word_hash(c));
                    push_distinctive_hashes(c, &mut distinctive_hashes);
                }
            });
        }
        push_distinctive_hashes(raw_txt, &mut distinctive_hashes);
        let idx = auths.len();
        part_to_auth.insert(pi as u32, idx);
        let qid = quote_id_at(part.span.start);
        auths.push(AuthEntry {
            auth_id: idx as u32,
            target: ResidualTarget::SourcePart(pi as u32),
            cluster_id: None,
            source_part_idx: Some(pi as u32),
            authority: part.authority.unwrap_or(Authority::Unknown),
            is_core_cl: false,
            is_eu: false,
            is_french: false,
            uses_article: false,
            has_neutral: false,
            has_format: false,
            is_pdf_url: contains_ascii_ci(raw_txt, b".pdf"),
            has_style: true,
            head_noun_id: 0,
            court_tier: 0,
            year: extract_explicit_year(raw_txt),
            jurisdiction: None,
            title_raw: raw_txt.to_owned(),
            ext_last_page: None,
            ext_paragraphs: None,
            ext_sections: None,
            rep_start_pages: Vec::new(),
            journal_start_page: None,
            occ_bytes: vec![(part.span.start, part.span.end)],
            occ_orders: vec![(u32::MAX / 2, part.span.start)],
            occ_notes: vec![(part.note_idx, part.span.start, !is_in_explanatory_paren(text, part.span.start))],
            occ_quotes: if qid >= 0 { vec![(qid, part.span.start)] } else { Vec::new() },
            obs_pins: Vec::new(),
            explicit_short_hashes,
            exact_name_hashes,
            acronym_hashes: FxSet::default(),
            distinctive_hashes,
            first_byte: part.span.start,
        });
    }

    // (c) Fold Pass-1 resolved citations into their resolved authority's occurrences, notes, quotes,
    //     and observed pinpoints (strict `s != sb` / `s < sb` lookup guarantees zero `P1Verify` self-echo!).
    for (ci, rslot) in rs.results.iter().enumerate() {
        let m = &meta[ci];
        if m.dropped || m.form == Form::Full { continue; }
        let ai_opt = rslot.antecedent
            .and_then(|ant| meta.get(ant as usize).and_then(|am| am.cluster_id).and_then(|cid| cid_to_auth.get(&cid).copied()).or_else(|| raw_to_auth.get(&ant).copied()))
            .or_else(|| rslot.source_part.or(rslot.target_part).and_then(|pi| part_to_auth.get(&pi).copied()));
        let Some(ai) = ai_opt else { continue };
        let c = &cites[ci];
        let a = &mut auths[ai];
        let sb_c = c.full_span.start;
        a.occ_bytes.push((sb_c, c.full_span.end));
        let ord = rs.order_pos.get(ci).copied().unwrap_or(ci as u32);
        a.occ_orders.push((ord, sb_c));
        if let Some(ni) = m.note_idx { a.occ_notes.push((ni, sb_c, !is_in_explanatory_paren(text, sb_c))); }
        let qid = quote_id_at(c.span.start);
        if qid >= 0 { a.occ_quotes.push((qid, sb_c)); }
        if let Some(&(ps, pl)) = pin_ranges.get(ci) {
            let p_end = (ps as usize + pl as usize).min(pins_all.len());
            for pin in &pins_all[ps as usize..p_end] {
                let loc = &pin_buf[pin.locator_start as usize..pin.locator_start as usize + pin.locator_len as usize];
                let dm = extract_dotted_major_from_str(loc);
                a.obs_pins.push((sb_c, pin.kind, pin.first_num, dm));
            }
        }
    }
    for a in &mut auths {
        a.occ_bytes.sort_unstable();
        a.occ_orders.sort_unstable();
        if let Some(&(s, _)) = a.occ_bytes.first() { a.first_byte = s; }
    }

    (auths, cid_to_auth, raw_to_auth, part_to_auth)
}

// ---------------------------------------------------------------------------
// 2. Harvest Unparsed Bare Provisions / Locators & Lexical Short Forms on DocScan
// ---------------------------------------------------------------------------

struct RawResidual {
    kind: SlotKind,
    form_bucket: u8,
    raw_cite_idx: Option<usize>,
    cite_id: Option<u32>,
    span: ByteSpan,
    note_idx: Option<u32>,
    in_quote: bool,
    pins: Vec<SimplePin>,
    raw_pin_str: String,
    name_hint: Option<String>,
    supra_note: Option<u32>,
    short_rep: Option<(u64, u64)>, // (rep_hash, vol_hash)
    bare_noun_id: u8,
    explicit_year: Option<i16>,
    explicit_jur: Option<&'static str>,
    of_owner_hashes: Vec<u64>,
    p1_target_auth: Option<usize>,
    term_hash: u64,
    is_plural_pin: bool,
}

fn extract_trailing_of_owner(post: &str) -> Vec<u64> {
    let mut t = post.trim_start_matches([' ', '\t', ',', ')', ']']);
    // Skip space-separated sibling provision numbers (`ss. 7(e) 53 of the Unfair Competition Act`)
    if let Some((w0, rest0)) = t.split_once(char::is_whitespace) {
        let w0c = w0.trim_end_matches([',', ';']);
        if !w0c.is_empty() && w0c.len() <= 8 && w0c.as_bytes()[0].is_ascii_digit() {
            let r_trim = rest0.trim_start();
            if starts_ascii_ci(r_trim, &["of ", "and ", "or "]) {
                t = r_trim;
            }
        }
    }
    // Skip chained sub-locators like `, Article II of ...`, `, Part IV of ...`, `, Chapter 3 of ...`, `, Schedule 1 of ...`
    for _ in 0..2 {
        let mut words = t.split_whitespace();
        let Some(w0) = words.next() else { break };
        let w0c = w0.trim_end_matches('.');
        if matches_ascii_ci(w0c, &["article", "art", "arts", "part", "pt", "chapter", "ch", "chap", "division", "div", "schedule", "sch", "section", "sec", "s", "rule", "r", "regulation", "reg", "order", "clause", "cl"]) {
            if let Some(after_loc) = t.find(" of ").or_else(|| t.find(" Of ")) {
                if after_loc <= 28 {
                    t = &t[after_loc + 1..];
                    break;
                }
            }
        }
        break;
    }
    let Some(rest) = strip_prefix_ascii_ci(t, "of ") else { return Vec::new() };
    let after = without_article(rest.trim_start()).trim_start();
    // Skip anaphoric `of that section`, `of the Act`, `of this Act`
    let first = after.split(|c: char| !c.is_alphabetic()).next().unwrap_or("");
    if matches_ascii_ci(first, &["this", "that", "said", "same", "the", "section", "subsection", "article", "clause", "rule", "regulation", "paragraph", "act", "code", "constitution", "charter", "rules", "regulations", "order", "ordinance", "convention", "treaty"]) {
        return Vec::new();
    }
    if !first.chars().next().is_some_and(char::is_uppercase) { return Vec::new(); }
    // Take capitalized title phrase up to punctuation/lowercase verb
    let mut words: Vec<&str> = Vec::new();
    for tok in after.split_whitespace().take(8) {
        let clean = tok.trim_end_matches([',', ';', '.', ')', ']']);
        if clean.is_empty() { break; }
        let starts_u = clean.chars().next().is_some_and(char::is_uppercase);
        let is_conn = matches_ascii_ci(clean, &["of", "the", "and", "for", "on", "to", "in"]);
        if starts_u || (is_conn && !words.is_empty()) {
            words.push(clean);
            if tok.ends_with(['.', ';', ')', ']']) { break; }
        } else {
            break;
        }
    }
    if words.is_empty() { return Vec::new(); }
    collect_distinctive_vec(&words.join(" "), 6)
}

fn harvest_extra_bare_pins(
    scan: &DocScan<'_>,
    notes: &[NoteRange],
    taken: &[ByteSpan],
    has_any_leg: bool,
    has_any_case: bool,
    cap_end: u32,
) -> Vec<(ByteSpan, u8, Vec<SimplePin>, bool)> {
    let mut out = Vec::new();
    let (toks, text) = (&scan.tokens, scan.text);
    let overlaps_taken = |sp: ByteSpan| -> bool {
        let i = taken.partition_point(|s| s.start < sp.end);
        i > 0 && taken[i - 1].end > sp.start
    };
    let mut tmp_pins: Vec<ParsedPin> = Vec::new();
    let mut min_ti = 0usize;

    // (a) Unparsed provisions from scan.prov_tokens (e.g., in Safest where ref_pass skipped bare provisions)
    if has_any_leg {
        for &ti_u32 in &scan.prov_tokens {
            let ti = ti_u32 as usize;
            if ti < min_ti { continue; }
            let t = toks[ti];
            if t.start < cap_end || t.kind == TokKind::Pilcrow { continue; }
            if t.kind == TokKind::Word && !is_prov_tok_valid_at(scan, ti, t.slice(text)) { continue; }
            if overlaps_taken(t.span()) || !bare_prov_prefix_ok(scan, ti, t) { continue; }
            let in_note = crate::v2::link::norm::note_index_at(notes, t.start as usize).is_some();
            let lim = window_end(text, t.start as usize, 120);
            tmp_pins.clear();
            let Some((next_t, end_b, _)) = attach::try_consume_pinpoint_group(scan, ti, lim, attach::PinGroupOpts::LEG, &mut tmp_pins) else { continue };
            let sp = ByteSpan::new(t.start as usize, end_b);
            if tmp_pins.is_empty() || overlaps_taken(sp) { continue; }
            if !bare_prov_post_ok(scan, (next_t, t, sp, end_b), &tmp_pins, !in_note) { continue; }
            let pins: Vec<SimplePin> = tmp_pins.iter().map(|pp| {
                let fs = pp.first.slice(text);
                let ls = pp.last.map(|l| l.slice(text));
                SimplePin {
                    kind: pp.kind,
                    first_num: NormalizedPin::leading_u32(fs),
                    last_num: ls.and_then(NormalizedPin::leading_u32),
                    dotted_major: extract_dotted_major_from_str(fs),
                    has_sublocator: fs.contains('('),
                }
            }).collect();
            let is_pl = matches_ascii_ci(t.slice(text), &["ss", "sections", "arts", "articles", "regs", "regulations", "rules", "rr", "paras", "paragraphs", "pp"]);
            out.push((sp, if in_note { 7 } else { 6 }, pins, is_pl));
            min_ti = next_t;
        }
    }

    // (b) Standalone `at [N]` / `at para. N` / `at p. N` (when a Case cluster exists)
    if has_any_case {
        for (ti, &t) in toks.iter().enumerate() {
            if t.start < cap_end || t.kind != TokKind::Word { continue; }
            if !t.slice(text).eq_ignore_ascii_case("at") { continue; }
            if overlaps_taken(t.span()) { continue; }
            let (kind, end_ti, num_opt) = if ti + 3 < toks.len()
                && toks[ti + 1].kind == TokKind::LBracket
                && toks[ti + 2].kind == TokKind::Number
                && toks[ti + 2].len <= 4
                && !toks[ti + 2].has(tf::IS_YEAR)
                && toks[ti + 3].kind == TokKind::RBracket
            {
                (PinpointKind::Paragraph, ti + 4, toks[ti + 2].slice(text).parse::<u32>().ok())
            } else if ti + 2 < toks.len()
                && toks[ti + 1].kind == TokKind::Word
                && matches_ascii_ci(toks[ti + 1].slice(text), &["para", "paras", "p", "pp", "page", "pages"])
            {
                let k = if matches_ascii_ci(toks[ti + 1].slice(text), &["para", "paras"]) { PinpointKind::Paragraph } else { PinpointKind::Page };
                let p = scan.skip_dot(ti + 2);
                if p < toks.len() && toks[p].kind == TokKind::Number && toks[p].len <= 4 && !toks[p].has(tf::IS_YEAR) {
                    (k, p + 1, toks[p].slice(text).parse::<u32>().ok())
                } else { continue; }
            } else { continue; };
            let sp = scan.tok_span(ti, end_ti);
            if overlaps_taken(sp) { continue; }
            // Skip if directly glued to an existing citation within 4 bytes left
            let pi = taken.partition_point(|s| s.end <= sp.start);
            if pi > 0 && sp.start.saturating_sub(taken[pi - 1].end) <= 4 { continue; }
            let tail = text.get(sp.end as usize..window_end(text, sp.end as usize, 32)).unwrap_or("").trim_start();
            if is_internal_self_ref(tail) || starts_ascii_ci(tail, &["above", "below"]) { continue; }
            let is_pl = toks.get(ti + 1).is_some_and(|nt| matches_ascii_ci(nt.slice(text), &["paras", "pp", "pages"]));
            out.push((
                sp,
                7,
                vec![SimplePin { kind, first_num: num_opt, last_num: None, dotted_major: None, has_sublocator: false }],
                is_pl,
            ));
        }
    }
    out
}

/// Harvest unparsed lexical short forms matching live `AuthEntry` titles / surnames / acronyms
/// in ONE linear O(T) scan over `DocScan::tokens` (zero regexes, zero external gazetteer).
fn harvest_lexical_short_forms(
    scan: &DocScan<'_>,
    auths: &[AuthEntry],
    taken: &[ByteSpan],
    self_parties: &FxSet<u64>,
    cap_end: u32,
) -> Vec<(ByteSpan, String, u64, u8)> {
    // Map first-word folded hash -> Vec<(full_phrase_words, term_hash, is_upper_only, bare_noun_id)>
    struct Entry {
        words: Vec<String>,
        term_hash: u64,
        upper_only: bool,
        bare_noun_id: u8,
        min_byte: u32,
    }
    let mut index: FxMap<u64, Vec<Entry>> = FxMap::default();
    let mut seen_terms: FxSet<u64> = FxSet::default();

    let mut add_phrase = |raw: &str, upper_only: bool, bare_noun_id: u8, min_byte: u32| {
        let norm = normalize_ref_name(raw);
        let words: Vec<String> = norm.split_whitespace().map(|w| w.to_ascii_lowercase()).collect();
        if words.is_empty() || words.len() > 6 { return; }
        if words.len() == 1 && (words[0].len() < 3 || is_stopword_low(&words[0]) || is_generic_or_institutional_party(&words[0])) && !upper_only && bare_noun_id == 0 {
            return;
        }
        let fh = fold_word_hash(&words[0]);
        let th = fold_word_hash(&words.join(" "));
        if words.len() == 1 && self_parties.contains(&th) { return; }
        if !seen_terms.insert(th) { return; }
        index.entry(fh).or_default().push(Entry { words, term_hash: th, upper_only, bare_noun_id, min_byte });
    };

    for a in auths {
        if a.source_part_idx.is_some() { continue; }
        let t = a.title_raw.as_str();
        if a.authority == Authority::Case {
            if let Some((pl, df)) = extract_party_slices(t) {
                let pl_c = normalize_ref_name(clean_party_ref(pl));
                let pl_institutional = pl_c.len() < 4
                    || is_generic_or_institutional_party(pl_c)
                    || is_institutional_office_phrase(pl_c)
                    || explicit_title_jur(pl_c).is_some()
                    || canonical_jur_id(pl_c).is_some();
                // Bluebook 10.9(a)(i): only harvest respondent (`df`) for bare prose matching
                // when the first party (`pl`) is a frequent institutional/government litigant.
                let parties: [&str; 2] = [pl, if pl_institutional { df } else { "" }];
                for party in parties {
                    if party.is_empty() { continue; }
                    let pc = normalize_ref_name(clean_party_ref(party));
                    if pc.len() >= 4
                        && !is_generic_or_institutional_party(pc)
                        && !is_institutional_office_phrase(pc)
                        && explicit_title_jur(pc).is_none()
                        && canonical_jur_id(pc).is_none()
                    {
                        add_phrase(pc, false, 0, a.first_byte);
                        let mut parts = pc.split_whitespace();
                        if let (Some(w1), None) = (parts.next(), parts.next()) {
                            if w1.len() >= 4 && explicit_title_jur(w1).is_none() && canonical_jur_id(w1).is_none() {
                                add_phrase(w1, false, 0, a.first_byte);
                            }
                        }
                    }
                }
            }
        } else if a.authority.is_legislation() {
            let sl = strip_leg_title(t);
            if sl.split_whitespace().count() >= 2 && sl.len() >= 6 {
                add_phrase(sl, false, 0, a.first_byte);
            }
            for_each_leg_acronyms(sl, sl, true, true, |acr| {
                if (2..=6).contains(&acr.len()) { add_phrase(acr, true, 0, a.first_byte); }
            });
            if a.head_noun_id != 0 {
                if let Some((_, nw)) = head_leg_noun_id(sl) {
                    add_phrase(&format!("the {nw}"), false, a.head_noun_id, a.first_byte);
                }
            }
        }
    }

    if index.is_empty() { return Vec::new(); }
    let (toks, text) = (&scan.tokens, scan.text);
    let overlaps_taken = |sp: ByteSpan| -> bool {
        let i = taken.partition_point(|s| s.start < sp.end);
        i > 0 && taken[i - 1].end > sp.start
    };
    let mut out = Vec::new();
    let mut ti = 0usize;
    while ti < toks.len() {
        let t = toks[ti];
        if t.start < cap_end || t.kind != TokKind::Word { ti += 1; continue; }
        let w = t.slice(text);
        let is_the = w.eq_ignore_ascii_case("the");
        if !is_the && !t.has(tf::STARTS_UPPER) { ti += 1; continue; }
        let fh = fold_word_hash(&w.to_ascii_lowercase());
        let Some(entries) = index.get(&fh) else { ti += 1; continue };

        let mut best: Option<(usize, u64, u8)> = None;
        for ent in entries {
            if t.start <= ent.min_byte { continue; }
            if ent.upper_only && !t.has(tf::ALL_UPPER) { continue; }
            if ti + ent.words.len() > toks.len() { continue; }
            let mut ok = true;
            for (k, ew) in ent.words.iter().enumerate() {
                let tk = toks[ti + k];
                if tk.kind != TokKind::Word || (k > 0 && tk.has(tf::BLANK_LINE_BEFORE)) { ok = false; break; }
                if !tk.slice(text).eq_ignore_ascii_case(ew) { ok = false; break; }
                if ent.bare_noun_id != 0 && k == 1 && !tk.has(tf::STARTS_UPPER) { ok = false; break; }
            }
            if ok && best.is_none_or(|(bl, _, _)| ent.words.len() > bl) {
                best = Some((ent.words.len(), ent.term_hash, ent.bare_noun_id));
            }
        }
        let Some((mlen, th, b_nid)) = best else { ti += 1; continue };
        let sp = scan.tok_span(ti, ti + mlen);
        if overlaps_taken(sp) { ti += 1; continue; }

        // Root structural guards on harvested lexical aliases (`b_nid == 0`):
        if b_nid == 0 {
            let end_ti = ti + mlen;
            // 1. Never harvest a phrase that is literally a party inside a DIFFERENT `X v. Y` case style!
            let prev_is_v = |pos: usize| -> bool {
                let mut p = pos;
                if p > 0 && toks[p - 1].kind == TokKind::Dot { p -= 1; }
                p > 0 && toks[p - 1].kind == TokKind::Word && matches_ascii_ci(toks[p - 1].slice(text), &["v", "vs", "versus"])
            };
            let next_is_v = |pos: usize| -> bool {
                let mut p = pos;
                // Skip optional `and Another` / `and Others` / `& Ors` / `& Anor`
                if p + 1 < toks.len()
                    && ((toks[p].kind == TokKind::Word && toks[p].slice(text).eq_ignore_ascii_case("and")) || toks[p].kind == TokKind::Amp)
                    && toks[p + 1].kind == TokKind::Word
                    && matches_ascii_ci(toks[p + 1].slice(text), &["others", "ors", "another", "anor"])
                {
                    p += 2;
                    if p < toks.len() && toks[p].kind == TokKind::Dot { p += 1; }
                }
                p < toks.len() && toks[p].kind == TokKind::Word && matches_ascii_ci(toks[p].slice(text), &["v", "vs", "versus"])
            };
            if prev_is_v(ti) || next_is_v(end_ti) {
                ti += 1; continue;
            }

            // 2. Leading personal/judicial honorific guard (covers `Justice Smith`, `Mr Stepson Ruben`, `Lord President (Robertson)`)
            let is_honorific = |w: &str| -> bool {
                matches_ascii_ci(
                    w,
                    &[
                        "justice", "judge", "lord", "lady", "president", "chancellor", "chief",
                        "master", "sir", "baron", "baroness", "viscount", "mr", "mrs", "ms", "dr",
                        "prof", "professor", "counsel", "cj", "lj", "j", "ja", "jca", "jsc",
                    ],
                )
            };
            if mlen <= 2 && ti > 0 {
                let mut p = ti - 1;
                if p > 0 && matches!(toks[p].kind, TokKind::Dot | TokKind::LParen) { p -= 1; }
                if toks[p].kind == TokKind::Word && is_honorific(toks[p].slice(text)) {
                    ti += 1; continue;
                }
                // `Mr Stepson Ruben` (honorific + 1 capitalized given name before surname)
                if mlen == 1 && toks[p].kind == TokKind::Word && toks[p].has(tf::STARTS_UPPER) && p > 0 {
                    let mut p2 = p - 1;
                    if p2 > 0 && toks[p2].kind == TokKind::Dot { p2 -= 1; }
                    if toks[p2].kind == TokKind::Word && is_honorific(toks[p2].slice(text)) {
                        ti += 1; continue;
                    }
                }
            }

            // 3. Trailing judicial post-nominal guard (`Taylor J.`, `Smith LJ`, `Brown CJ`, `Jones QC`)
            if mlen == 1 && end_ti < toks.len() && toks[end_ti].kind == TokKind::Word && toks[end_ti].has(tf::ALL_UPPER) {
                if matches!(toks[end_ti].slice(text), "J" | "JJ" | "CJ" | "LJ" | "LJJ" | "JA" | "JCA" | "JSC" | "MR" | "LC" | "QC" | "KC" | "SC" | "VC") {
                    ti += 1; continue;
                }
            }

            // 4. Corporate/entity/litigant prose guards (any mlen):
            //    `a subsidiary of Vodafone Group plc`, `The Maybank Islamic statements`, `Archyield was tenant of...`
            let pre_l = text.get(window_start(text, sp.start as usize, 24)..sp.start as usize).unwrap_or("").trim_end();
            let post_l = text.get(sp.end as usize..window_end(text, sp.end as usize, 28)).unwrap_or("");
            let post_trim = post_l.trim_start();
            if ends_ascii_ci(pre_l, &["subsidiary of", "branch of", "division of", "director of", "employee of", "shareholder of", "assets of"]) {
                ti += 1; continue;
            }
            if end_ti < toks.len() && toks[end_ti].kind == TokKind::Word && !toks[end_ti].has(tf::BLANK_LINE_BEFORE) {
                let nw = toks[end_ti].slice(text);
                if matches_ascii_ci(nw, &["plc", "ltd", "limited", "inc", "corp", "berhad", "sdn", "gmbh", "llc", "llp"])
                    || (ends_ascii_ci(pre_l, &[" the", "\nthe"]) && !toks[end_ti].has(tf::STARTS_UPPER)
                        && matches_ascii_ci(nw, &["statements", "records", "account", "accounts", "bank", "branch", "hotel", "property", "employees", "staff", "customers", "clients"]))
                {
                    ti += 1; continue;
                }
            }
            if starts_ascii_ci(post_trim, &["was tenant", "was the owner", "was employed", "is a company", "owns ", "owned ", "paid ", "signed ", "purchased ", "sold ", "entered into "]) {
                ti += 1; continue;
            }

            // 5. Possessive person name guard (`Fattal's`), `on behalf of <Person>`, and 2-word full person name (`Martin Mullan`)
            if mlen == 1 {
                let tail = text.get(sp.end as usize..window_end(text, sp.end as usize, 6)).unwrap_or("");
                if tail.starts_with("'s") || tail.starts_with("\u{2019}s") || tail.starts_with("'S") || tail.starts_with("\u{2019}S") {
                    ti += 1; continue;
                }
                if ends_ascii_ci(pre_l, &["behalf of", "against", "arrest of", "death of", "estate of"]) {
                    ti += 1; continue;
                }
                // Bare single-word surname followed directly by another capitalized word (e.g. `Martin Mullan`)
                // is a full person name, unless the next word is a legal/case keyword.
                if end_ti < toks.len()
                    && toks[end_ti].kind == TokKind::Word
                    && toks[end_ti].has(tf::STARTS_UPPER)
                    && !toks[end_ti].has(tf::BLANK_LINE_BEFORE)
                    && toks[end_ti].start.saturating_sub(sp.end) <= 2
                    && !matches_ascii_ci(
                        toks[end_ti].slice(text),
                        &["court", "case", "decision", "judgment", "judgement", "appeal", "test", "rule", "principle", "doctrine", "act", "code", "law", "statute", "constitution", "charter", "supra", "infra", "ibid", "id", "ca", "sc", "hc", "cc", "fc", "uksc", "scc", "hca"],
                    )
                {
                    ti += 1; continue;
                }
            }
        }
        out.push((sp, sp.slice(text).to_owned(), th, b_nid));
        ti += mlen;
    }
    out
}

// ---------------------------------------------------------------------------
// 3. Hard-Invariant Candidate Filter & 40-Dim Relational Feature Builder
// ---------------------------------------------------------------------------

fn is_institutional_office_phrase(s: &str) -> bool {
    let low = s.trim().to_ascii_lowercase();
    contains_any_ascii_ci(
        &low,
        &[
            b"public trustee",
            b"speaker of the",
            b"attorney general",
            b"solicitor general",
            b"director of public prosecutions",
            b"prosecutor general",
            b"lord advocate",
            b"hm advocate",
            b"her majesty's advocate",
            b"his majesty's advocate",
            b"procurator fiscal",
            b"official receiver",
            b"master of the rolls",
            b"city council",
            b"borough council",
            b"county council",
            b"district council",
            b"town council",
            b"regional council",
            b"municipal council",
        ],
    )
}

/// True if a body `Ibid` immediately preceded by a bracketed endnote header (`\n[14]\nIbid.`)
/// is separated from candidate end `le` by an intervening bracketed endnote (`\n[13]\nThe 1957 Memorandum...`)
/// whose text is NOT an `Ibid.` itself (meaning `[14] Ibid.` refers to that intervening un-cited note, not `a`).
fn has_intervening_bracketed_note_block(text: &str, le: u32, sb: u32) -> bool {
    let Some(pre) = text.get(window_start(text, sb as usize, 16)..sb as usize) else { return false };
    let pt = pre.trim_end();
    if !pt.ends_with(']') { return false; }
    let Some(ob) = pt.rfind('[') else { return false };
    let inner = &pt[ob + 1..pt.len() - 1];
    if inner.is_empty() || inner.len() > 4 || !inner.bytes().all(|b| b.is_ascii_digit()) { return false; }
    let cur_hdr_start = sb as usize - (pre.len() - ob);
    if (le as usize) >= cur_hdr_start { return false; }
    let gap = text.get(le as usize..cur_hdr_start).unwrap_or("");
    // Scan for any `\n[M]\n` / `\n[M] ` header inside `gap` whose body does NOT start with `Ibid`/`Id.`
    let gb = gap.as_bytes();
    let mut i = 0usize;
    while i + 3 < gb.len() {
        if gb[i] == b'\n' && gb[i + 1] == b'[' {
            let mut j = i + 2;
            while j < gb.len() && gb[j].is_ascii_digit() { j += 1; }
            if j > i + 2 && j - (i + 2) <= 4 && j < gb.len() && gb[j] == b']' {
                let body = gap[j + 1..].trim_start();
                if !body.is_empty() && !starts_ascii_ci(body, &["ibid", "id.", "id ", "idem"]) {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

/// Hard named-reference structural compatibility check (enforced at the root, zero parameters):
/// 1. `X v. Y` case names: EVERY non-generic side must match >= 1 distinctive token in `a`.
/// 2. `Author, Title` secondary/supra refs: author surname before the first comma must match `a`.
/// 3. Legislative head noun: `Rules` != `Ordinance`, `Order` != `Act`, `Regulation` != `Law`.
/// 4. Multi-token lexical coverage: if >= 2 distinctive hint tokens and not exact/acronym/short,
///    require `lex_rec >= 0.5` (eliminates accidental 1-word hits like `Bank` or `Motor` or `Baseball`).
fn named_ref_hard_compatible(
    nh: &str,
    hint_tokens: &[u64],
    a: &AuthEntry,
    exp_s: bool,
    exact_n: bool,
    acro: bool,
    lex_rec: f32,
) -> bool {
    if exp_s || exact_n || acro {
        return true;
    }

    // 1. `X v. Y` party-side invariant: every non-generic/non-institutional side must match!
    if let Some((pl, df)) = extract_party_slices(nh) {
        let mut checked_any_side = false;
        for side in [pl, df] {
            let clean = normalize_ref_name(clean_party_ref(side));
            if clean.len() < 3 || is_generic_or_institutional_party(clean) || is_institutional_office_phrase(clean) {
                continue;
            }
            let side_toks = collect_distinctive_vec(clean, 6);
            if side_toks.is_empty() { continue; }
            checked_any_side = true;
            let side_hit = side_toks.iter().any(|h| {
                a.distinctive_hashes.contains(h) || a.acronym_hashes.contains(h) || a.explicit_short_hashes.contains(h)
            });
            if !side_hit {
                return false;
            }
        }
        if checked_any_side {
            return true;
        }
    }

    // 2. Legislative head-noun invariant on named legislative references (`Rules` vs `Ordinance`, `Order` vs `Act`, `Rules` vs `Practice Direction`)
    if a.authority.is_legislation() {
        let q_stripped = strip_leg_title(nh);
        let q_head = head_leg_noun_id(q_stripped).map(|(id, _)| id).unwrap_or(0);
        if q_head != 0 && a.head_noun_id != 0 && q_head != a.head_noun_id {
            return false;
        }
        // `... Order` / `... Scheme` / `... Agreement` / `... Treaty` (`head_leg_noun_id == None`) must not match an `Act`/`Ordinance`
        let last_word = q_stripped.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).last().unwrap_or("");
        if q_head == 0 && a.head_noun_id != 0 && matches_ascii_ci(last_word, &[
            "order", "orders", "scheme", "notice", "proclamation", "direction", "directions",
            "agreement", "treaty", "convention", "protocol", "directive", "charter", "covenant", "constitution", "bill",
        ]) {
            return false;
        }
        // Conversely, a `Practice Direction` must not match `Rules`/`Act`/`Ordinance`
        if q_head != 0 && contains_ascii_ci(&a.title_raw, b"practice direction") && !contains_ascii_ci(nh, b"direction") {
            return false;
        }
        // Sub-jurisdiction `of <ProperPlace>` invariant (`Wills Law of Lagos State`, `Wills Law of Kaduna` vs `Laws of Western Region`):
        // if a legislative reference ends with ` of <ProperPlace>` (capitalized geographic/state qualifier), require overlap!
        let nh_clean = nh.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ';' | ')'));
        if let Some(pos) = nh_clean.rfind(" of ").or_else(|| nh_clean.rfind(" Of ")) {
            let tail = nh_clean[pos + 4..].trim();
            let tail = without_article(tail).trim();
            let tail_words: Vec<&str> = tail.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).collect();
            if (1..=3).contains(&tail_words.len())
                && tail_words.iter().all(|w| w.as_bytes()[0].is_ascii_uppercase())
                && !tail_words.iter().any(|w| matches_ascii_ci(w, &[
                    "rights", "freedoms", "justice", "appeals", "appeal", "civil", "criminal", "procedure",
                    "commerce", "trade", "evidence", "limitations", "succession", "parliament", "congress",
                    "court", "courts", "tribunal", "ministers", "government", "law", "laws", "act", "code",
                    "constitution", "charter", "union", "european", "international", "human", "fundamental",
                ]))
            {
                let place_toks = collect_distinctive_vec(tail, 3);
                if !place_toks.is_empty() && !place_toks.iter().any(|h| a.distinctive_hashes.contains(h) || a.acronym_hashes.contains(h)) {
                    return false;
                }
            }
        }
    }

    // 3. `Author, Title` secondary/supra invariant (`Gould, Baseball and Globalization`)
    if !contains_any_ascii_ci(nh, &[b" v ", b" v. ", b" vs ", b" vs. "])
        && !starts_ascii_ci(nh.trim_start(), &["s.", "s ", "ss.", "sec", "section", "art", "article", "r.", "rule", "reg", "order", "part", "chapter", "schedule"])
    {
        if let Some((before_comma, after_comma)) = nh.split_once(',') {
            let bc = before_comma.trim();
            let ac = after_comma.trim();
            if !bc.is_empty() && !ac.is_empty() && !starts_ascii_ci(ac, &["supra", "above", "below", "infra", "op.", "loc.", "at ", "n ", "note "]) {
                let auth_toks = collect_distinctive_vec(bc, 4);
                if !auth_toks.is_empty() {
                    let auth_hit = auth_toks.iter().any(|h| {
                        a.distinctive_hashes.contains(h) || a.acronym_hashes.contains(h) || a.explicit_short_hashes.contains(h)
                    });
                    if !auth_hit {
                        return false;
                    }
                }
            }
        }
    }

    // 4. Multi-token lexical coverage invariant (>= 50% distinctive tokens must match)
    if hint_tokens.len() >= 2 && lex_rec < 0.5 {
        return false;
    }
    true
}

fn lexical_match_scores(
    name_hint: &str,
    hint_tokens: &[u64],
    a: &AuthEntry,
) -> (bool, bool, bool, f32, f32) {
    let norm = normalize_ref_name(name_hint);
    let h_full = fold_word_hash(norm);
    let exp_short = a.explicit_short_hashes.contains(&h_full);
    let exact_name = exp_short || a.exact_name_hashes.contains(&h_full);
    let acro = a.acronym_hashes.contains(&h_full);

    let mut hit = 0usize;
    for &th in hint_tokens {
        if a.distinctive_hashes.contains(&th) || a.acronym_hashes.contains(&th) || a.explicit_short_hashes.contains(&th) {
            hit += 1;
        }
    }
    let recall = if hint_tokens.is_empty() { 0.0 } else { hit as f32 / hint_tokens.len() as f32 };
    let unmatched_proper = {
        let mut prop_tot = 0usize;
        let mut prop_miss = 0usize;
        for tok in name_hint.split(|c: char| !c.is_ascii_alphabetic()) {
            if (tok.len() >= 3 || is_short_name_tok(tok)) && tok.as_bytes()[0].is_ascii_uppercase() {
                let low = tok.to_ascii_lowercase();
                if !is_stopword_low(&low) {
                    prop_tot += 1;
                    let th = fold_word_hash(&low);
                    if !a.distinctive_hashes.contains(&th) && !a.acronym_hashes.contains(&th) && !a.explicit_short_hashes.contains(&th) {
                        prop_miss += 1;
                    }
                }
            }
        }
        if prop_tot == 0 { 0.0 } else { prop_miss as f32 / prop_tot as f32 }
    };
    (exp_short, exact_name, acro, recall, unmatched_proper)
}

/// Build the invariant-pruned [`ResidualDoc`] directly from `DocScan` + `Scratch`.
pub fn build_residuals(scan: &DocScan<'_>, opts: &Options, scratch: &Scratch) -> ResidualDoc {
    let text = scan.text;
    let cites = &scratch.parsed.cites;
    let meta = &scratch.meta;
    let rs = &scratch.resolve_scratch;
    let notes = opts.notes.as_deref().unwrap_or(&scratch.inferred_notes);
    let reg = registry::registry();

    let (auths, cid_to_auth, raw_to_auth, part_to_auth) = build_auth_table(text, opts, scratch);
    if auths.is_empty() {
        return ResidualDoc::default();
    }

    let para_starts = &scan.para_starts;
    let sent_breaks = build_sentence_breaks(scan);
    let self_parties = extract_self_party_hashes(text);
    let has_any_leg = auths.iter().any(|a| a.authority.is_legislation());
    let has_any_case = auths.iter().any(|a| a.authority == Authority::Case);

    let para_of = |b: u32| -> u32 { para_starts.partition_point(|&ps| ps <= b).saturating_sub(1) as u32 };
    let sent_of = |b: u32| -> u32 { sent_breaks.partition_point(|&sb| sb <= b).saturating_sub(1) as u32 };
    let quote_of = |b: u32| -> i32 {
        let qs = &scratch.quote_map.ranges;
        let idx = qs.partition_point(|r| r.end <= b);
        if idx < qs.len() && qs[idx].start <= b && b < qs[idx].end { idx as i32 } else { -1 }
    };
    let cap_end = cites.iter().zip(meta.iter())
        .filter(|(_, m)| m.in_caption)
        .map(|(c, _)| c.full_span.end)
        .max()
        .unwrap_or(0);

    // Collect existing taken spans (live or unresolved parsed cites) so extra harvests never overlap them
    let mut taken: Vec<ByteSpan> = cites.iter().map(|c| c.full_span).collect();
    attach::merge_sorted_spans(&mut taken);

    // Collect all non-dropped, non-bare-pin citation positions for O(log N) true intervening-citation counts!
    let mut all_cite_pos: Vec<(u32, Option<ClusterId>)> = cites.iter().enumerate()
        .filter(|&(ci, c)| {
            let m = &meta[ci];
            !m.dropped && !m.in_caption && !m.in_authority_list
                && !matches!(c.kind, CiteKind::Ref(RefCite::BareProvision | RefCite::BareLocator))
        })
        .map(|(ci, c)| (c.span.start, meta[ci].cluster_id))
        .collect();
    all_cite_pos.sort_unstable_by_key(|&(s, _)| s);

    // Collect all candidate raw residual slots
    let mut raw_slots: Vec<RawResidual> = Vec::new();
    let pins_all = &scratch.norm_pins;
    let pin_ranges = &scratch.tmp_pin_ranges;
    let pin_buf = scratch.pin_buf.as_str();

    for (ci, c) in cites.iter().enumerate() {
        let m = &meta[ci];
        if m.in_caption || m.in_authority_list { continue; }
        if !matches!(m.form, Form::Ibid | Form::Supra | Form::Short | Form::Reference) { continue; }

        let rslot = rs.results.get(ci).copied().unwrap_or_default();
        let is_linked = rslot.antecedent.is_some() || rslot.source_part.is_some();
        let out_id = scratch.raw_to_out.get(ci).copied().unwrap_or(u32::MAX);
        if is_linked && out_id == u32::MAX { continue; }

        let (form_bucket, is_bare_pin) = match c.kind {
            CiteKind::Ref(RefCite::Ibid) => (0u8, false),
            CiteKind::Ref(RefCite::Supra { note: Some(_), .. }) => (1, false),
            CiteKind::Ref(RefCite::Supra { note: None, .. }) => (2, false),
            CiteKind::Ref(RefCite::ShortReporter { .. }) => (3, false),
            CiteKind::Ref(RefCite::BareAct) => (5, false),
            CiteKind::Ref(RefCite::BareProvision) => (6, true),
            CiteKind::Ref(RefCite::BareLocator) => (7, true),
            _ => (4, false), // DefinedInstrument, PreOfNamed, CaseName, repeated Leg
        };

        let kind = if is_linked {
            SlotKind::P1Verify
        } else if is_bare_pin {
            SlotKind::BareGate
        } else {
            SlotKind::ExplicitDisambig
        };

        // Extract normalized pins from v2 Scratch
        let pins: Vec<SimplePin> = pin_ranges.get(ci).map_or_else(Vec::new, |&(ps, pl)| {
            let pe = (ps as usize + pl as usize).min(pins_all.len());
            pins_all[ps as usize..pe].iter().map(|p| {
                let loc = &pin_buf[p.locator_start as usize..p.locator_start as usize + p.locator_len as usize];
                SimplePin {
                    kind: p.kind,
                    first_num: p.first_num,
                    last_num: p.last_num,
                    dotted_major: extract_dotted_major_from_str(loc),
                    has_sublocator: p.has_sublocator,
                }
            }).collect()
        });
        let raw_pin_str = c.pin_cite_span.unwrap_or(c.full_span).slice(text).to_owned();

        // Name hint (reusing v2's own pre-reference clause extractor!)
        let name_hint: Option<String> = match c.kind {
            CiteKind::Ref(RefCite::Ibid) => c.style.map(|s| s.slice(text))
                .or_else(|| extract_pre_ref_clause_name(text, c.span.start as usize, false))
                .map(str::to_owned),
            CiteKind::Ref(RefCite::Supra { .. }) => c.style.map(|s| s.slice(text))
                .or_else(|| extract_pre_ref_clause_name(text, c.span.start as usize, true))
                .map(str::to_owned),
            CiteKind::Ref(RefCite::ShortReporter { .. }) => c.style.map(|s| s.slice(text).to_owned()),
            CiteKind::Ref(RefCite::BareProvision | RefCite::BareLocator) => None,
            CiteKind::Ref(RefCite::BareAct) => None,
            _ => Some(c.style.unwrap_or(c.span).slice(text).trim().to_owned()),
        };

        let supra_note = match c.kind {
            CiteKind::Ref(RefCite::Supra { note, .. }) => note,
            CiteKind::Ref(RefCite::Ibid) => parse_ibid_fn_target(text.get(c.span.end as usize..window_end(text, c.span.end as usize, 24)).unwrap_or("")),
            _ => None,
        };

        let short_rep = match c.kind {
            CiteKind::Ref(RefCite::ShortReporter { volume: Some(vol), reporter, .. }) => {
                let vh = fold_word_hash(vol.slice(text));
                reporter_hashes(reg, reporter.slice(text), m, false).into_iter().flatten().next().map(|rh| (rh, vh))
            }
            _ => None,
        };

        let raw_span_s = c.span.slice(text);
        let bare_noun_id = if matches!(c.kind, CiteKind::Ref(RefCite::BareAct)) {
            head_leg_noun_id(normalize_ref_name(raw_span_s)).map_or(0, |(id, _)| id)
        } else { 0 };

        let explicit_year = m.year_num.or_else(|| extract_explicit_year(c.full_span.slice(text)));
        let explicit_jur = name_hint.as_deref()
            .and_then(|s| explicit_title_jur(s).or_else(|| canonical_jur_id(s)));

        let post = text.get(c.full_span.end as usize..window_end(text, c.full_span.end as usize, 72)).unwrap_or("");
        let of_owner_hashes = if is_bare_pin { extract_trailing_of_owner(post) } else { Vec::new() };
        if is_bare_pin && is_internal_self_ref(post.trim_start()) { continue; }
        // Hard external-owner check on unresolved bare provisions: if `of <Named Act>` has distinctive tokens, keep them to filter!

        let p1_target_auth = if let Some(ant) = rslot.antecedent {
            meta.get(ant as usize).and_then(|am| am.cluster_id).and_then(|cid| cid_to_auth.get(&cid).copied())
                .or_else(|| raw_to_auth.get(&ant).copied())
        } else if let Some(sp) = rslot.source_part {
            part_to_auth.get(&sp).copied()
        } else {
            None
        };

        let term_hash = if let Some(ref nh) = name_hint {
            let n = normalize_ref_name(nh);
            if n.len() >= 2 { fold_word_hash(n) } else { 0 }
        } else if bare_noun_id != 0 {
            fold_word_hash(normalize_ref_name(raw_span_s))
        } else { 0 };

        let is_plural_pin = contains_any_ascii_ci(&raw_pin_str, &[b"ss.", b"sections", b"paras", b"pp.", b"arts.", b"regs.", b"rules"]);

        raw_slots.push(RawResidual {
            kind,
            form_bucket,
            raw_cite_idx: Some(ci),
            cite_id: (out_id != u32::MAX).then_some(out_id),
            span: c.full_span,
            note_idx: m.note_idx,
            in_quote: m.in_quote,
            pins,
            raw_pin_str,
            name_hint,
            supra_note,
            short_rep,
            bare_noun_id,
            explicit_year,
            explicit_jur,
            of_owner_hashes,
            p1_target_auth,
            term_hash,
            is_plural_pin,
        });
    }

    // Extra bare provisions / `at [N]` / `at para. N` not in parsed cites
    for (sp, fb, pins, is_pl) in harvest_extra_bare_pins(scan, notes, &taken, has_any_leg, has_any_case, cap_end) {
        let post = text.get(sp.end as usize..window_end(text, sp.end as usize, 72)).unwrap_or("");
        if is_internal_self_ref(post.trim_start()) { continue; }
        let of_owner_hashes = extract_trailing_of_owner(post);
        if tail_starts_with_of(post.trim_start()) && of_owner_hashes.is_empty() { continue; }
        raw_slots.push(RawResidual {
            kind: SlotKind::BareGate,
            form_bucket: fb,
            raw_cite_idx: None,
            cite_id: None,
            span: sp,
            note_idx: crate::v2::link::norm::note_index_at(notes, sp.start as usize).map(|i| i as u32),
            in_quote: quote_of(sp.start) >= 0,
            pins,
            raw_pin_str: sp.slice(text).to_owned(),
            name_hint: None,
            supra_note: None,
            short_rep: None,
            bare_noun_id: 0,
            explicit_year: None,
            explicit_jur: None,
            of_owner_hashes,
            p1_target_auth: None,
            term_hash: 0,
            is_plural_pin: is_pl,
        });
        taken.push(sp);
    }
    attach::merge_sorted_spans(&mut taken);

    // Extra lexical short forms (using v2::link::norm surfaces, zero shadow gazetteer)
    for (sp, label, th, b_nid) in harvest_lexical_short_forms(scan, &auths, &taken, &self_parties, cap_end) {
        let post = text.get(sp.end as usize..window_end(text, sp.end as usize, 40)).unwrap_or("");
        let pre = text.get(window_start(text, sp.start as usize, 24)..sp.start as usize).unwrap_or("");
        let explicit_year = extract_explicit_year(pre).or_else(|| extract_explicit_year(&post[..window_end(post, 0, 16)]));
        let explicit_jur = explicit_title_jur(&label);
        raw_slots.push(RawResidual {
            kind: SlotKind::BareGate,
            form_bucket: if b_nid != 0 { 5 } else { 8 },
            raw_cite_idx: None,
            cite_id: None,
            span: sp,
            note_idx: crate::v2::link::norm::note_index_at(notes, sp.start as usize).map(|i| i as u32),
            in_quote: quote_of(sp.start) >= 0,
            pins: Vec::new(),
            raw_pin_str: String::new(),
            name_hint: if b_nid == 0 { Some(label) } else { None },
            supra_note: None,
            short_rep: None,
            bare_noun_id: b_nid,
            explicit_year,
            explicit_jur,
            of_owner_hashes: Vec::new(),
            p1_target_auth: None,
            term_hash: th,
            is_plural_pin: false,
        });
    }

    // Sort all residual slots in reading order
    raw_slots.sort_by_key(|r| (r.span.start, r.span.end));

    // Assign compact document-local term_ids (only for terms appearing >= 1 time)
    let mut term_counts: FxMap<u64, u32> = FxMap::default();
    for r in &raw_slots {
        if r.term_hash != 0 { *term_counts.entry(r.term_hash).or_default() += 1; }
    }
    let mut term_hash_to_id: FxMap<u64, u32> = FxMap::default();
    let mut next_term_id = 1u32;

    // Assign pin_run_id (contiguous same-paragraph same-pin-kind mentions within 600 bytes)
    let mut prev_run_key: Option<(u32, u8, u32)> = None; // (para_id, pin_fam, last_end)
    let mut cur_run_id = 0u32;

    let doc_len = text.len().max(1) as f32;
    let mut slots: Vec<ResidualSlot> = Vec::with_capacity(raw_slots.len());

    for r in raw_slots {
        let sb = r.span.start;
        let eb = r.span.end;
        let m_order = r.raw_cite_idx
            .and_then(|ci| rs.order_pos.get(ci).copied())
            .unwrap_or_else(|| {
                let idx = cites.partition_point(|c| c.span.start < sb);
                rs.order_pos.get(idx).copied().unwrap_or(idx as u32)
            });
        let para_id = para_of(sb);
        let sent_id = sent_of(sb);
        let qid = quote_of(sb);
        let note_id = r.note_idx.map_or(-1i32, |n| n as i32);

        // Resolve target footnote index for SupraNum / Ibid fn. N
        let target_note_idx: Option<u32> = r.supra_note.and_then(|tnum| {
            let cur_seq = r.note_idx.and_then(|ni| notes.get(ni as usize)).map_or(0, |nt| nt.sequence);
            rs.note_num_seq.get(&(tnum, cur_seq)).copied()
                .or_else(|| rs.note_num_any.get(&tnum).copied().flatten())
                .or_else(|| notes.iter().enumerate().rev().find(|&(i, nt)| nt.number == tnum && (nt.start as u32) < sb && r.note_idx != Some(i as u32)).map(|(i, _)| i as u32))
        });

        // Precompute lexical hint tokens
        let hint_tokens: Vec<u64> = r.name_hint.as_deref().map_or_else(Vec::new, |s| collect_distinctive_vec(s, 12));
        let is_named_ref = r.name_hint.is_some();

        // Precompute nearby context tokens (+-80B)
        let pre_ctx = text.get(window_start(text, sb as usize, 80)..sb as usize).unwrap_or("");
        let post_ctx = text.get(eb as usize..window_end(text, eb as usize, 80)).unwrap_or("");
        let near_ctx_hashes = {
            let mut v = collect_distinctive_vec(pre_ctx, 8);
            for h in collect_distinctive_vec(post_ctx, 8) {
                if !v.contains(&h) { v.push(h); }
            }
            v
        };

        // Skip internal prose cross-references to the author's own footnotes (`paragraph 54 and footnote 23 above`)
        if r.form_bucket == 1 && r.name_hint.is_none() && r.pins.is_empty() {
            let pre_low = pre_ctx.trim_end().to_ascii_lowercase();
            if pre_low.ends_with(" and")
                && contains_any_ascii_ci(&pre_low[pre_low.len().saturating_sub(28)..], &[b"paragraph", b"para", b"section", b"part", b"chapter", b"page"])
            {
                continue;
            }
        }

        // ---- APPLY ALL 7 HARD INVARIANTS TO BUILD FEASIBLE DOMAIN C_valid ----
        let raw_cand_count = auths.len().min(u16::MAX as usize) as u16;
        let mut feasible: Vec<(usize, bool, bool, bool, f32, f32, bool, bool)> = Vec::new();
        // tuple: (auth_idx, exp_short, exact_name, acro, lex_rec, unm_prop, supra_exact, supra_drift)

        // ShortReporter: restrict strictly to matching (rep_hash, vol_hash) clusters
        let short_rep_set: Option<FxSet<usize>> = if r.form_bucket == 3 {
            let mut set = FxSet::default();
            if let Some((rh, vh)) = r.short_rep {
                if let Some(list) = rs.short_rep_map.get(&(rh, vh)) {
                    for &h in list {
                        if let Some(&ai) = raw_to_auth.get(&h) { set.insert(ai); }
                    }
                }
            }
            Some(set)
        } else { None };

        // Determine if quote has any prior authority for Ibid / BareProv scoping
        let quote_has_prior = r.in_quote && qid >= 0 && auths.iter().any(|a| a.in_quote_before(qid, sb));
        let quote_has_prior_leg = r.in_quote && qid >= 0 && auths.iter().any(|a| a.authority.is_legislation() && a.in_quote_before(qid, sb));
        let has_any_const = auths.iter().any(|a| a.authority == Authority::Constitution && a.last_prior_byte(sb).is_some());
        let post_short = &post_ctx[..window_end(post_ctx, 0, 44)];
        let rights_cue = r.form_bucket == 6 && has_any_const && (
            contains_any_ascii_ci(
                pre_ctx,
                &[b"violates", b"violation of", b"infringement of", b"infringes", b"justified under", b"inconsistent with", b"constitutional right", b"fundamental right", b"criterion of reasonableness in"],
            ) || contains_any_ascii_ci(
                post_short,
                &[b"limitations analysis", b"positive right", b"constitutional right", b"fundamental right"],
            )
        );
        // Trailing foreign jurisdiction right after named legislative ref (`section 21 of the CPA Grenada`)
        let trailing_jur_word = post_ctx.trim_start().split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
        let trailing_jur = (trailing_jur_word.len() >= 4 && trailing_jur_word.as_bytes()[0].is_ascii_uppercase())
            .then(|| explicit_title_jur(trailing_jur_word).or_else(|| canonical_jur_id(trailing_jur_word)))
            .flatten();
        let doc_jur = rs.inferred_doc_jur.or_else(|| opts.jurisdiction_priority.first().map(String::as_str));
        // Explicit legislative mention check (`DefinedInstrument` / `PreOfNamed` / `BareAct` with legislative noun)
        let r_is_explicit_leg = r.form_bucket == 5 || (r.form_bucket == 4 && (
            r.cite_id.and_then(|cid| cites.iter().zip(meta.iter()).enumerate().find(|&(i, _)| scratch.raw_to_out.get(i).copied() == Some(cid)).map(|(_, (_, m))| m.authority.is_legislation())).unwrap_or(false)
            || r.name_hint.as_deref().is_some_and(|nh| {
                let sl = strip_leg_title(nh);
                head_leg_noun_id(sl).is_some()
                    || sl.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).last().is_some_and(|lw| {
                        matches_ascii_ci(lw, &["agreement", "treaty", "convention", "protocol", "directive", "charter", "covenant", "constitution", "bill", "ordinance", "statute", "regulations", "rules"])
                    })
            })
        ));
        // Multi-hop consecutive `Ibid`-only footnote chain walk (`83 I.R.C. -> 84..88 Id.`),
        // ignoring nested explanatory parenthetical citations like `(citing Mahmood (n 40))`,
        // never walking past dropped/non-ibid notes or notes with non-ref secondary sources (`37 Ibid Mramba`),
        // plus 1-hop-further page-fit fallback for bare `At <page>` (`note_at_ibid`) when prev note is > 30 pp away!
        let ibid_chain_notes: Vec<u32> = if r.form_bucket == 0 {
            if let Some(ni) = r.note_idx {
                let mut v = Vec::new();
                let mut cur = rs.prev_note_of.get(ni as usize).copied().flatten();
                for _ in 0..8 {
                    let Some(pni) = cur else { break };
                    v.push(pni);
                    let p_cites = rs.note_cites.get(pni as usize).map(Vec::as_slice).unwrap_or(&[]);
                    let has_live_ibid = p_cites.iter().any(|&pci| !meta[pci as usize].dropped && meta[pci as usize].form == Form::Ibid);
                    let has_main_non_ibid = p_cites.iter().any(|&pci| {
                        !meta[pci as usize].dropped
                            && meta[pci as usize].form != Form::Ibid
                            && !is_in_explanatory_paren(text, cites[pci as usize].full_span.start)
                    });
                    let has_non_ref_part = rs.note_non_ref_parts.get(pni as usize).copied().unwrap_or(0) > 0;
                    let all_ibid = has_live_ibid && !has_main_non_ibid && !has_non_ref_part;
                    if !all_ibid { break; }
                    cur = rs.prev_note_of.get(pni as usize).copied().flatten();
                }
                if starts_ascii_ci(r.span.slice(text).trim_start(), &["at "]) {
                    if let (Some(&last_pni), Some(pg)) = (v.last(), r.pins.iter().find(|p| p.kind == PinpointKind::Page).and_then(|p| p.first_num)) {
                        let close_in_last = auths.iter().any(|a| {
                            a.in_note_excl(last_pni, sb)
                                && a.rep_start_pages.iter().any(|&fpg| pg >= fpg && pg <= fpg.saturating_add(30))
                        });
                        if !close_in_last {
                            if let Some(ppni) = rs.prev_note_of.get(last_pni as usize).copied().flatten() {
                                if !v.contains(&ppni) { v.push(ppni); }
                            }
                        }
                    }
                }
                v
            } else { Vec::new() }
        } else { Vec::new() };
        // Competing-jurisdiction legislative acronym ambiguity check (matching `resolve.rs` `is_safest_ambiguous_leg_acronym`)
        let mut comp_jur_has_counterpart = false;
        let mut comp_jur_tags: Vec<&'static str> = Vec::new();
        let acr_hint_opt: Option<&str> = r.name_hint.as_deref().map(normalize_ref_name).filter(|s| {
            (2..=6).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_uppercase())
        });
        if let Some(acr) = acr_hint_opt {
            let prior = text.get(..sb as usize).unwrap_or("");
            let mut pos = 0usize;
            while let Some(rel) = prior[pos..].find(acr) {
                let at = pos + rel;
                let after_at = at + acr.len();
                pos = after_at;
                let left_ok = at == 0 || !prior.as_bytes()[at - 1].is_ascii_alphanumeric();
                let right_ok = after_at >= prior.len() || !prior.as_bytes()[after_at].is_ascii_alphanumeric();
                if !left_ok || !right_ok { continue; }
                if contains_ascii_ci(&prior[window_start(prior, at, 40)..at], b"counterpart of") {
                    comp_jur_has_counterpart = true;
                }
                let pre_w = prior[window_start(prior, at, 28)..at].trim_end().rsplit(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
                let post_w = prior[after_at..window_end(prior, after_at, 28)].trim_start().split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
                for w in [pre_w, post_w] {
                    if w.len() >= 4 && w.as_bytes()[0].is_ascii_uppercase() {
                        if let Some(wj) = explicit_title_jur(w).or_else(|| canonical_jur_id(w)) {
                            if !comp_jur_tags.contains(&wj) { comp_jur_tags.push(wj); }
                        }
                    }
                }
            }
        }

        for (ai, a) in auths.iter().enumerate() {
            let is_p1 = r.p1_target_auth == Some(ai);

            // Hard authority-family invariant: explicitly legislative references can never resolve to Cases/Journals/Books!
            if r_is_explicit_leg && !a.authority.is_legislation() && !is_p1 {
                continue;
            }
            // Hard trailing foreign-jurisdiction contradiction (`section 21 of the CPA Grenada` vs St. Kitts & Nevis CPA)
            if r_is_explicit_leg && !is_p1 {
                if let Some(tjur) = trailing_jur {
                    let aj = a.jurisdiction.or(doc_jur);
                    if aj.is_some_and(|j| !jurisdiction_within(j, tjur) && !jurisdiction_within(tjur, j))
                        && !contains_ascii_ci(&a.title_raw, trailing_jur_word.as_bytes())
                    {
                        continue;
                    }
                }
            }

            // Invariant 1: Never self-link or link to own enclosing SourcePart; must be causal
            if a.occ_bytes.len() == 1 && (a.occ_bytes[0] == (sb, eb) || (a.source_part_idx.is_some() && a.occ_bytes[0].0 <= sb && eb <= a.occ_bytes[0].1)) {
                continue;
            }
            let is_prior = a.last_prior_byte(sb).is_some()
                || (r.note_idx.is_some() && a.occ_notes.iter().any(|&(ani, _, _)| {
                    let mr = rs.note_rank.get(r.note_idx.unwrap() as usize).copied().unwrap_or(u32::MAX);
                    let ar = rs.note_rank.get(ani as usize).copied().unwrap_or(u32::MAX);
                    ar < mr
                }));
            if !is_prior && !opts.early_references && !(notes.len() >= 2 && r.note_idx.is_none()) && !is_p1 {
                continue;
            }

            // Invariant 2: Form-specific hard scoping!
            let (mut supra_exact, mut supra_drift) = (false, false);
            match r.form_bucket {
                // Ibid: strictly adjacent note / multi-hop Ibid chain / same note / immediate body window
                // (never resolves to a nested explanatory parenthetical `(citing X)`!)
                0 => {
                    if let Some(ni) = r.note_idx {
                        let ok_note = a.in_note_main_before(ni, sb)
                            || ibid_chain_notes.iter().any(|&pni| a.in_note_main_excl(pni, sb))
                            || target_note_idx.is_some_and(|tni| a.in_note_main_excl(tni, sb));
                        if !ok_note && !is_p1 { continue; }
                    } else {
                        if quote_has_prior && !a.in_quote_before(qid, sb) && !is_p1 { continue; }
                        match a.last_prior_byte(sb) {
                            Some((_, le)) if sb.saturating_sub(le) <= 2_500 && !has_intervening_bracketed_note_block(text, le, sb) => {}
                            _ if !is_p1 => continue,
                            _ => {}
                        }
                    }
                }
                // Supra note N: strictly note N (plus N+-1 ONLY on drift/exact lexical match)
                1 => {
                    if let Some(tni) = target_note_idx {
                        if a.in_note_excl(tni, sb) {
                            supra_exact = true;
                        } else {
                            let near = a.occ_notes.iter().any(|&(ani, s, _)| s != sb && ani.abs_diff(tni) == 1);
                            if near && is_named_ref {
                                supra_drift = true;
                            } else if !is_p1 {
                                continue;
                            }
                        }
                    }
                }
                // ShortReporter: strictly matching (vol, reporter)
                3 => {
                    if let Some(ref set) = short_rep_set {
                        if !set.contains(&ai) && !is_p1 { continue; }
                    }
                }
                // BareAct (`the Act`, `the Regulations`, `the Charter`): strictly matching legislative noun!
                5 => {
                    if !a.authority.is_legislation() && !is_p1 { continue; }
                    if r.bare_noun_id != 0 && a.head_noun_id != r.bare_noun_id && !is_p1 {
                        continue;
                    }
                }
                // BareProv / BareLoc: hard trailing `of <Named Instrument>`, quote-scope isolation, and constitutional-rights cue!
                6 | 7 => {
                    if r.form_bucket == 6 && quote_has_prior_leg && !a.in_quote_before(qid, sb) && !is_p1 {
                        continue;
                    }
                    if rights_cue && a.authority == Authority::Statute && !is_p1 {
                        continue;
                    }
                    if !r.of_owner_hashes.is_empty() && !is_p1 {
                        let owner_hit = r.of_owner_hashes.iter().any(|h| {
                            a.distinctive_hashes.contains(h) || a.acronym_hashes.contains(h) || a.explicit_short_hashes.contains(h)
                        });
                        if !owner_hit { continue; }
                    }
                }
                _ => {}
            }

            // Hard lexical compatibility on ANY named reference (Supra with name, CaseName, DefinedInstrument, PreOfNamed, LexAlias)!
            // Exception: an unstyled citation sitting inside the EXACT target footnote of `Supra note N`
            // (standard OSCOLA/Commonwealth style where the name is in body text and fn N holds only the reporter!).
            let (exp_s, exact_n, acro, lex_rec, unm_prop) = if let Some(ref nh) = r.name_hint {
                lexical_match_scores(nh, &hint_tokens, a)
            } else {
                (false, false, false, 0.0, 0.0)
            };
            let unstyled_exact_supra = supra_exact && !a.has_style;
            if is_named_ref && !is_p1 && !unstyled_exact_supra {
                let any_lex = exp_s || exact_n || acro || lex_rec > 0.0;
                if !any_lex {
                    continue;
                }
                if let Some(ref nh) = r.name_hint {
                    if !named_ref_hard_compatible(nh, &hint_tokens, a, exp_s, exact_n, acro, lex_rec) {
                        continue;
                    }
                }
                // If drift note (N+-1), require strong lexical match (never match 1/3 surname overlap like Po Fun Chan -> Chan Shek Him)!
                if supra_drift && !(exp_s || exact_n || acro || (lex_rec >= 0.65 && unm_prop <= 0.34)) {
                    continue;
                }
                // Named case references: if immediate preceding or following clause explicitly names a lower/higher court tier
                // (`High Court judgment in Ramuhovhi`, `In Koon Wing Yee, the CA concluded`), reject candidates whose
                // explicit court tag contradicts that tier!
                if matches!(r.form_bucket, 2 | 4 | 8) && a.authority == Authority::Case && a.court_tier != 0 {
                    let pre_ctx = text.get(window_start(text, sb as usize, 48)..sb as usize).unwrap_or("");
                    let post_cl = text.get(eb as usize..window_end(text, eb as usize, 24)).unwrap_or("").split(['.', ';', '\n']).next().unwrap_or("");
                    let last_sent = pre_ctx.rsplit(['.', ';', '\n']).next().unwrap_or("");
                    let has_hc = (contains_ascii_ci(last_sent, b"high court") || contains_ascii_ci(post_cl, b"high court"))
                        && !contains_ascii_ci(last_sent, b"constitutional court") && !contains_ascii_ci(last_sent, b"supreme court");
                    let has_ca = contains_ascii_ci(last_sent, b"supreme court of appeal")
                        || contains_ascii_ci(last_sent, b"court of appeal")
                        || contains_ascii_ci(post_cl, b"court of appeal")
                        || post_cl.contains("the CA ") || post_cl.ends_with("the CA");
                    let has_cc = (contains_ascii_ci(last_sent, b"constitutional court") || contains_ascii_ci(last_sent, b"court of final appeal") || last_sent.contains("the CFA") || post_cl.contains("the CFA"))
                        && !contains_ascii_ci(last_sent, b"high court");
                    if (has_hc && (a.court_tier == 2 || a.court_tier == 3))
                        || (has_ca && (a.court_tier == 1 || a.court_tier == 3))
                        || (has_cc && (a.court_tier == 1 || a.court_tier == 2))
                    {
                        continue;
                    }
                }
            }

            // Invariant 3: Pinpoint-kind & Authority-subtype lattice (enforced on EVERY form!)
            if !a.locator_fits(&r.pins, &r.raw_pin_str, r.form_bucket, is_named_ref) && !is_p1 {
                continue;
            }

            // Invariant 4: Hard Work-Extent Bounds (`global-extents.pack` across ALL cluster keys!)
            if !a.fits_extent(&r.pins) && !is_p1 {
                continue;
            }

            // Invariant 5: Hard explicit year consistency
            if let (Some(my), Some(ay)) = (r.explicit_year, a.year) {
                let conflict = if a.authority.is_legislation() { my != ay } else { my.abs_diff(ay) > 2 };
                if conflict && !is_p1 { continue; }
            }

            // Invariant 6: Hard explicit jurisdiction consistency (including foreign jurisdiction on unlabeled candidates)
            if let Some(mj) = r.explicit_jur {
                if let Some(aj) = a.jurisdiction {
                    if !jurisdiction_within(aj, mj) && !jurisdiction_within(mj, aj) && !is_p1 {
                        continue;
                    }
                } else if !is_p1 {
                    let doc_matches = opts.jurisdiction_priority.iter().any(|p| jurisdiction_within(p, mj) || jurisdiction_within(mj, p));
                    let cand_has_jur = explicit_title_jur(&a.title_raw).is_some_and(|cj| jurisdiction_within(cj, mj) || jurisdiction_within(mj, cj));
                    if !doc_matches && !cand_has_jur {
                        continue;
                    }
                }
            }

            feasible.push((ai, exp_s, exact_n, acro, lex_rec, unm_prop, supra_exact, supra_drift));
        }

        // If `SupraNum` had exact lexical matches inside note N, drop any N+-1 drift candidates!
        if r.form_bucket == 1 && feasible.iter().any(|x| x.6 && (x.1 || x.2 || x.3 || x.4 > 0.0)) {
            feasible.retain(|x| x.6 || r.p1_target_auth == Some(x.0));
        }

        // For P1Verify: ONLY emit when >= 2 feasible candidates survive AND Pass-1's own target is present!
        // (Never touch uniquely proven P1 links, and never force-switch when P1's target isn't in C_valid!)
        if r.kind == SlotKind::P1Verify
            && (feasible.len() < 2 || r.p1_target_auth.is_none_or(|pa| !feasible.iter().any(|x| x.0 == pa)))
        {
            continue;
        }
        if feasible.is_empty() {
            continue;
        }

        // Sort feasible candidates: P1 target -> supra_exact -> exact lexical -> recency -> doc freq; cap at RESIDUAL_MAX_CANDS
        feasible.sort_by(|a, b| {
            let (aa, ba) = (&auths[a.0], &auths[b.0]);
            let ap1 = r.p1_target_auth == Some(a.0);
            let bp1 = r.p1_target_auth == Some(b.0);
            let ad = aa.last_prior_byte(sb).map_or(aa.first_byte.abs_diff(sb), |(_, e)| sb.saturating_sub(e));
            let bd = ba.last_prior_byte(sb).map_or(ba.first_byte.abs_diff(sb), |(_, e)| sb.saturating_sub(e));
            bp1.cmp(&ap1)
                .then_with(|| b.6.cmp(&a.6))
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| ad.cmp(&bd))
                .then_with(|| ba.freq_before(sb).cmp(&aa.freq_before(sb)))
        });
        if r.form_bucket == 0 && r.note_idx.is_none() {
            // Body Ibid: strictly <= 4 closest surviving authorities
            feasible.truncate(4);
        } else {
            feasible.truncate(RESIDUAL_MAX_CANDS);
        }

        // Hard abstain on false-singleton competing-jurisdiction legislative acronym (the rival jurisdiction's
        // statute is uncited in `auths`, so `k == 1` is structurally ambiguous against that foreign counterpart).
        let comp_jur_acronym = if acr_hint_opt.is_some() {
            feasible.iter().any(|&(ai, ..)| {
                let a = &auths[ai];
                let aj = a.jurisdiction.or(doc_jur);
                comp_jur_has_counterpart || comp_jur_tags.iter().any(|&cj| {
                    aj.is_none_or(|j| !jurisdiction_within(j, cj) && !jurisdiction_within(cj, j))
                        && !contains_ascii_ci(&a.title_raw, cj.as_bytes())
                })
            })
        } else { false };
        if feasible.len() == 1 && comp_jur_acronym && r.explicit_jur.is_none() && trailing_jur.is_none() && r.explicit_year.is_none() && r.p1_target_auth.is_none() {
            continue;
        }

        // Compute recency ranks among surviving feasible candidates
        let mut by_rec: Vec<(usize, u32)> = feasible.iter().enumerate().map(|(pos, &(ai, ..))| {
            let a = &auths[ai];
            let d = a.last_prior_byte(sb).map_or(u32::MAX, |(_, e)| sb.saturating_sub(e));
            (pos, d)
        }).collect();
        by_rec.sort_by_key(|&(_, d)| d);
        let nearest_pos = by_rec.first().map(|&(p, _)| p);
        let second_nearest_pos = by_rec.get(1).map(|&(p, _)| p);

        let first_pin = r.pins.first().copied();
        let pin_fam: u8 = match first_pin.map(|p| p.kind) {
            None => 0,
            Some(PinpointKind::Section | PinpointKind::Subsection) => 1,
            Some(PinpointKind::Article) => 2,
            Some(PinpointKind::Rule | PinpointKind::Regulation | PinpointKind::Order) => 3,
            Some(PinpointKind::Part | PinpointKind::Division | PinpointKind::Schedule | PinpointKind::Clause | PinpointKind::Chapter) => 4,
            Some(PinpointKind::Paragraph) => 5,
            Some(PinpointKind::Page) => 6,
            _ => 0,
        };

        // Check v2 root_owners for bare provisions
        let root_owner_cid: Option<ClusterId> = first_pin.and_then(|fp| {
            let num = fp.first_num?;
            let ktag = match fp.kind {
                PinpointKind::Section | PinpointKind::Subsection => 1u8,
                PinpointKind::Article => 2,
                PinpointKind::Rule | PinpointKind::Order => 3,
                PinpointKind::Regulation => 4,
                _ => return None,
            };
            let s = num.to_string();
            let rh = fold_word_hash(&s);
            rs.root_owners.get(&(ktag, rh)).map(|tr| tr.latest_cid)
        });

        // Build 40-dim relational features per feasible candidate
        let mut cands: Vec<ResidualCandidate> = Vec::with_capacity(feasible.len());
        for (fpos, &(ai, exp_s, exact_n, acro, lex_rec, unm_prop, supra_exact, supra_drift)) in feasible.iter().enumerate() {
            let a = &auths[ai];
            let mut f = [0.0f32; RESIDUAL_C_FEATS];
            let last_pr = a.last_prior_byte(sb);
            let is_prior = last_pr.is_some();
            let byte_dist = last_pr.map_or(a.first_byte.abs_diff(sb), |(_, e)| sb.saturating_sub(e));
            let ord_dist = a.min_order_dist(m_order, sb);
            let cand_para = last_pr.map_or(para_of(a.first_byte), |(s, _)| para_of(s));
            let cand_sent = last_pr.map_or(sent_of(a.first_byte), |(s, _)| sent_of(s));
            let same_sent = is_prior && cand_sent == sent_id;
            let same_para = is_prior && cand_para == para_id;
            let prev_para = is_prior && para_id > 0 && cand_para + 1 == para_id;
            let same_note = r.note_idx.is_some_and(|ni| a.in_note_excl(ni, sb));
            let prev_note = r.note_idx.and_then(|ni| rs.prev_note_of.get(ni as usize).copied().flatten()).is_some_and(|pni| a.in_note_excl(pni, sb));
            let same_quote = qid >= 0 && a.in_quote_before(qid, sb);

            // Count ALL intervening non-bare citations (including ShortReporter/Supra/CaseName) strictly between cand and sb!
            let interv = if let Some((_, le)) = last_pr {
                if le < sb {
                    let lo = all_cite_pos.partition_point(|&(s, _)| s <= le);
                    let hi = all_cite_pos.partition_point(|&(s, _)| s < sb);
                    if lo < hi {
                        all_cite_pos[lo..hi].iter().filter(|&&(_, ocid)| a.cluster_id.is_none() || ocid != a.cluster_id).count() as f32
                    } else { 0.0 }
                } else { 0.0 }
            } else { 0.0 };

            // 0..12: Recency & Discourse Distance
            f[0] = f32::from(is_prior);
            f[1] = (byte_dist as f32).ln_1p() / 12.0;
            f[2] = (ord_dist as f32).ln_1p() / 6.0;
            f[3] = f32::from(same_sent);
            f[4] = f32::from(same_para);
            f[5] = f32::from(prev_para);
            f[6] = f32::from(same_note);
            f[7] = f32::from(prev_note);
            f[8] = f32::from(same_quote);
            f[9] = f32::from(nearest_pos == Some(fpos));
            f[10] = f32::from(second_nearest_pos == Some(fpos));
            f[11] = interv.ln_1p() / 4.0;

            // 12..22: Pinpoint & Extent Physics
            let (mut exact_pin, mut close5, mut inv_d, mut mono_fwd) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            let (mut dot_m, mut dot_c, mut pk_seen) = (false, false, false);
            if let Some(fp) = first_pin {
                let mut min_d = u32::MAX;
                let mut last_prev_num: Option<u32> = None;
                let mut any_cand_dot = false;
                for &(pb, pk, pnum, pdm) in &a.obs_pins {
                    if pb >= sb { continue; }
                    if pk == fp.kind { pk_seen = true; }
                    if let (Some(mn), Some(cn)) = (fp.first_num, pnum) {
                        min_d = min_d.min(mn.abs_diff(cn));
                        last_prev_num = Some(cn);
                    }
                    if let Some(cdm) = pdm {
                        any_cand_dot = true;
                        if fp.dotted_major == Some(cdm) { dot_m = true; }
                    }
                }
                if min_d == 0 { exact_pin = 1.0; }
                if min_d <= 5 { close5 = 1.0; }
                if min_d < u32::MAX { inv_d = 1.0 / (1.0 + (min_d as f32).ln_1p()); }
                if let (Some(mn), Some(lcn)) = (fp.first_num, last_prev_num) {
                    if matches!(fp.kind, PinpointKind::Paragraph | PinpointKind::Page) && mn >= lcn && mn <= lcn.saturating_add(50) {
                        mono_fwd = 1.0;
                    }
                }
                dot_c = fp.dotted_major.is_some() && any_cand_dot && !dot_m;
            }
            let (ext_known, ext_ratio) = a.extent_fit_signal(&r.pins);
            let in_rep_pg = first_pin.filter(|p| p.kind == PinpointKind::Page).and_then(|p| p.first_num)
                .is_some_and(|pg| a.rep_start_pages.iter().any(|&fpg| pg >= fpg && pg <= fpg.saturating_add(120)));

            f[12] = exact_pin;
            f[13] = close5;
            f[14] = inv_d;
            f[15] = mono_fwd;
            f[16] = f32::from(dot_m);
            f[17] = f32::from(dot_c);
            f[18] = f32::from(pk_seen);
            f[19] = f32::from(ext_known);
            f[20] = ext_ratio;
            f[21] = f32::from(in_rep_pg);

            // 22..32: Lexical & Structural Match from v2::link::norm
            let yr_exact = r.explicit_year.is_some() && r.explicit_year == a.year;
            let jur_exact = r.explicit_jur.is_some() && a.jurisdiction.is_some_and(|aj| jurisdiction_within(aj, r.explicit_jur.unwrap()));
            let near_lex = near_ctx_hashes.iter().any(|h| a.distinctive_hashes.contains(h) || a.acronym_hashes.contains(h));

            f[22] = f32::from(exp_s);
            f[23] = f32::from(exact_n);
            f[24] = f32::from(acro);
            f[25] = lex_rec;
            f[26] = unm_prop;
            f[27] = f32::from(yr_exact);
            f[28] = f32::from(jur_exact);
            f[29] = f32::from(supra_exact);
            f[30] = f32::from(supra_drift);
            f[31] = f32::from(near_lex);

            // 32..40: Authority Salience, Class & Pass-1 State
            let is_p1_tgt = r.p1_target_auth == Some(ai);
            f[32] = f32::from(a.is_core_cl);
            f[33] = f32::from(a.authority == Authority::Case);
            f[34] = f32::from(a.authority.is_legislation());
            f[35] = f32::from(a.source_part_idx.is_some());
            f[36] = (a.freq_before(sb) as f32).ln_1p() / 4.0;
            f[37] = (a.local_freq(sb, 1500) as f32).ln_1p() / 3.0;
            f[38] = f32::from(root_owner_cid.is_some() && root_owner_cid == a.cluster_id);
            f[39] = f32::from(is_p1_tgt);

            cands.push(ResidualCandidate {
                auth_id: a.auth_id,
                target: a.target,
                authority: a.authority,
                is_core_cl: a.is_core_cl,
                is_p1_target: is_p1_tgt,
                feats: f,
            });
        }

        // Build 32-dim mention features
        let mut mf = [0.0f32; RESIDUAL_M_FEATS];
        mf[(r.form_bucket as usize).min(8)] = 1.0;
        mf[9] = f32::from(r.kind == SlotKind::P1Verify);
        mf[10 + (pin_fam as usize).min(6)] = 1.0;
        mf[17] = f32::from(first_pin.is_some_and(|p| p.has_sublocator));
        mf[18] = f32::from(first_pin.is_some_and(|p| p.dotted_major.is_some()));
        mf[19] = first_pin.and_then(|p| p.first_num).map_or(0.0, |n| (n as f32).ln_1p() / 7.0);
        mf[20] = f32::from(r.in_quote);
        mf[21] = f32::from(r.note_idx.is_some());
        mf[22] = (sb as f32 / doc_len).clamp(0.0, 1.0);
        let target_note_sources = if r.form_bucket == 1 && r.name_hint.is_none() {
            target_note_idx.map_or(0usize, |tni| {
                let nc = rs.note_cites.get(tni as usize).map_or(0, Vec::len);
                let np = rs.note_non_ref_parts.get(tni as usize).copied().unwrap_or(0) as usize;
                nc.max(np)
            })
        } else { 0 };
        let eff_k = cands.len().max(target_note_sources).max(if comp_jur_acronym { 2 } else { 1 });
        mf[23] = (eff_k as f32).ln_1p() / 3.0;
        mf[24] = f32::from(eff_k == 1);
        mf[25] = f32::from(r.explicit_year.is_some());
        let pre_trim = pre_ctx.trim_end();
        let has_det = ends_ascii_ci(pre_trim, &[" the", " this", " that", " said", " such", " same"])
            || starts_ascii_ci(r.span.slice(text), &["the ", "this ", "that ", "said ", "such ", "same "]);
        let has_pre_cue = ends_ascii_ci(pre_trim, &[" in", " see", " under", " pursuant to", " citing", " quoting", " per", " contra", " following", " applied in", " held in", " of"]);
        let post_trim = post_ctx.trim_start_matches([' ', '\t', ',']);
        let has_post_pin = starts_ascii_ci(post_trim, &["at ", "para", "p.", "pp.", "s.", "ss.", "sec.", "art.", "reg.", "r.", "§", "¶", "["]);
        let term_freq = if r.term_hash != 0 { term_counts.get(&r.term_hash).copied().unwrap_or(1) } else { 0 };
        let span_self_hit = sb < 600 || collect_distinctive_vec(r.span.slice(text), 4).iter().any(|h| self_parties.contains(h));

        mf[26] = f32::from(has_det);
        mf[27] = f32::from(has_pre_cue);
        mf[28] = f32::from(has_post_pin);
        mf[29] = f32::from(r.is_plural_pin);
        mf[30] = (term_freq as f32).ln_1p() / 4.0;
        mf[31] = f32::from(span_self_hit);

        let term_id = if r.term_hash != 0 && term_freq >= 2 {
            *term_hash_to_id.entry(r.term_hash).or_insert_with(|| {
                let id = next_term_id;
                next_term_id += 1;
                id
            })
        } else { 0 };

        let pin_run_id = if pin_fam > 0 {
            match prev_run_key {
                Some((pp, pf, le)) if pp == para_id && pf == pin_fam && sb.saturating_sub(le) <= 600 => {
                    prev_run_key = Some((para_id, pin_fam, eb));
                    cur_run_id
                }
                _ => {
                    cur_run_id += 1;
                    prev_run_key = Some((para_id, pin_fam, eb));
                    cur_run_id
                }
            }
        } else { 0 };

        let slot_id = slots.len() as u32;
        slots.push(ResidualSlot {
            slot_id,
            kind: r.kind,
            form_bucket: r.form_bucket,
            cite_id: r.cite_id,
            span: r.span,
            para_id,
            sent_id,
            note_id,
            quote_id: qid,
            term_id,
            pin_run_id,
            raw_cand_count,
            feats: mf,
            cands,
        });
    }

    ResidualDoc {
        n_auths: auths.len() as u32,
        n_paras: para_starts.len().max(1) as u32,
        n_sents: sent_breaks.len().max(1) as u32,
        n_terms: next_term_id,
        slots,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::link::extract_with_residuals_into;

    #[test]
    fn hard_invariants_prune_impossible_candidates_at_root() {
        let mut scratch = Scratch::new();
        // 1. `Kingsley & Pomeranz, supra note 24, at 114` must NEVER see `McConnell v. FEC` (note 3)
        // 2. `at [45]` must NEVER see a plain Statute; `s. 51` must NEVER see a Case!
        let doc = "See McConnell v. FEC, 540 U.S. 93 (2003). Also see Income Tax Act, R.S.C. 1985, c. 1.\n\n\
            1. McConnell v. FEC, 540 U.S. 93 (2003).\n\n\
            2. Kingsley & Pomeranz, Public Health Policy (2015) at 100.\n\n\
            3. Kingsley & Pomeranz, supra note 2, at 114.\n\n\
            In the discussion, s. 51 applies while the court held at [45] that relief follows.\n\n\
            Further, s. 564 of the Companies Amendment Act does not apply here.";
        let opts = Options {
            detection_tier: crate::Tier::Safest,
            resolution_tier: crate::Tier::Safest,
            ..Options::default()
        };
        let (view, res) = extract_with_residuals_into(doc, &opts, &mut scratch);
        let cites = view.cites();
        // Verify `s. 51` only sees legislation (never McConnell v. FEC)
        let s51 = res.slots.iter().find(|s| s.span.slice(doc) == "s. 51").expect("s. 51 residual");
        assert!(!s51.cands.is_empty() && s51.cands.iter().all(|c| c.authority.is_legislation()), "s. 51 leaked non-leg candidate: {:?}", s51.cands);
        // Verify `at [45]` only sees cases (never Income Tax Act)
        let at45 = res.slots.iter().find(|s| s.span.slice(doc) == "at [45]").expect("at [45] residual");
        assert!(!at45.cands.is_empty() && at45.cands.iter().all(|c| c.authority == Authority::Case), "at [45] leaked non-case candidate: {:?}", at45.cands);
        // Verify `s. 564` followed by `of the Companies Amendment Act` (not in doc) is pruned to EMPTY (zero wrong Act!)
        assert!(!res.slots.iter().any(|s| s.span.slice(doc) == "s. 564"), "s. 564 of unseen Act should have empty feasible set");
        let _ = cites;
    }

    #[test]
    fn named_ref_party_head_noun_and_lexical_harvest_guards() {
        let mut scratch = Scratch::new();
        let doc = "In HM Advocate v Moynihan 2019 SLT 370, the court noted Taylor v Commissioner (1987) 16 FCR 212 \
            and High Court Ordinance Cap 4, s 27 and Land Bank Act, 13 of 1944.\n\n\
            Later, Taylor J. explained that Mr Stepson Moynihan and Taylor's argument differed from \
            Taylor v Clifco [2011] UKSC 5.\n\n\
            Compare HM Advocate v Nicholl (supra), Order 18, Rule 19 of the Rules of the High Court, \
            section 38(1) of the North West Agricultural Bank Act, and Section 21(a), Article II of the Implementing Rules.";
        let opts = Options {
            detection_tier: crate::Tier::Safe,
            resolution_tier: crate::Tier::Safe,
            ..Options::default()
        };
        let (_view, res) = extract_with_residuals_into(doc, &opts, &mut scratch);
        let spans: Vec<&str> = res.slots.iter().map(|s| s.span.slice(doc)).collect();
        // None of `Taylor J.`, `Mr Stepson Moynihan`, `Taylor's`, `Taylor v Clifco` should harvest bare `Taylor`/`Moynihan`
        assert!(!spans.contains(&"Taylor"), "harvested judge/possessive/case-party Taylor: {spans:?}");
        assert!(!spans.contains(&"Moynihan"), "harvested Mr Stepson Moynihan: {spans:?}");
        // `HM Advocate v Nicholl (supra)` must NOT match `HM Advocate v Moynihan`
        assert!(!spans.iter().any(|s| s.contains("Nicholl")), "Nicholl matched Moynihan: {spans:?}");
        // `Rules of the High Court` must NOT match `High Court Ordinance`
        assert!(!spans.iter().any(|s| s.contains("Rules of the High Court")), "Rules matched Ordinance: {spans:?}");
        // `North West Agricultural Bank Act` must NOT match `Land Bank Act`
        assert!(!spans.iter().any(|s| s.contains("North West Agricultural Bank Act")), "North West matched Land Bank: {spans:?}");
        // `Section 21(a)` before `, Article II of the Implementing Rules` must NOT emit bare provision
        assert!(!spans.iter().any(|s| *s == "Section 21(a)"), "Section 21(a) leaked past chained Article II of ...: {spans:?}");
    }

    #[test]
    fn pass1_occurrence_folding_and_jurisdiction_invariants() {
        let mut scratch = Scratch::new();
        let pad = "The court analyzed the procedural history of the dispute carefully. ".repeat(60); // > 3.5 KB
        let doc = format!(
            "In White v. White Rose Food, 72 F. Supp. 2d 126 (E.D.N.Y. 1999), the court reviewed the claim. \
             See also Ramuhovhi v President of the Republic of South Africa 2018 2 SA 1 (CC) (Ramuhovhi CC). \
             {pad}Later, see Dushaw v. Roadway Express, Inc., 66 F.3d 129, 132 (6th Cir. 1995). \
             As noted in White Rose Food, 72 F. Supp. 2d at 136; see also id. at 133, 138. \
             The statute goes further than the High Court judgment in Ramuhovhi on property.\n\n\
             30 Chan Shek Him v Hospital Authority [2014] CHKEC 980.\n\n\
             31 (2007) 10 HKCFAR 676.\n\n\
             34 Po Fun Chan (n 31) [15].\n\n\
             56 Riley, 573 U.S. at 403."
        );
        let opts = Options {
            detection_tier: crate::Tier::Safest,
            resolution_tier: crate::Tier::Safest,
            ..Options::default()
        };
        let (view, res) = extract_with_residuals_into(&doc, &opts, &mut scratch);
        let white_id = view.cites().iter().find(|c| c.span.slice(&doc) == "72 F. Supp. 2d 126").expect("White Rose").id.0;
        // 1. Pass-1 occurrence folding keeps `White Rose Food` in `id. at 133, 138`'s candidate pool despite >3.5KB gap!
        let id_slot = res.slots.iter().find(|s| s.span.slice(&doc).starts_with("id. at 133")).expect("id. at 133 slot");
        assert!(id_slot.cands.iter().any(|c| c.target == ResidualTarget::Cite(white_id)), "White Rose Food missing from id. pool: {:?}", id_slot.cands);
        // 2. `High Court judgment in Ramuhovhi` must prune `Ramuhovhi (CC)` on CaseName/DefinedInstrument/LexAlias
        assert!(!res.slots.iter().any(|s| s.span.slice(&doc) == "Ramuhovhi"), "High Court Ramuhovhi matched CC case");
        // 3. `Po Fun Chan (n 31) [15]` must keep unstyled `(2007) 10 HKCFAR 676` in fn 31 and prune `Chan Shek Him` in fn 30!
        let hk_id = view.cites().iter().find(|c| c.span.slice(&doc) == "(2007) 10 HKCFAR 676").expect("HKCFAR").id.0;
        let chan_id = view.cites().iter().find(|c| c.span.slice(&doc) == "[2014] CHKEC 980").expect("Chan Shek Him").id.0;
        let pfc = res.slots.iter().find(|s| s.span.slice(&doc).contains("Po Fun Chan")).expect("Po Fun Chan slot");
        assert!(pfc.cands.iter().any(|c| c.target == ResidualTarget::Cite(hk_id)), "unstyled exact note 31 pruned: {:?}", pfc.cands);
        assert!(!pfc.cands.iter().any(|c| c.target == ResidualTarget::Cite(chan_id)), "Chan Shek Him drift leaked into Po Fun Chan: {:?}", pfc.cands);
        // 4. `56 Riley, 573 U.S. at 403.` must NOT emit a bogus `note_at_ibid` on `"at 403"`!
        assert!(!res.slots.iter().any(|s| s.span.slice(&doc) == "at 403" && s.form_bucket == 0), "bogus note_at_ibid after U.S. dot");

        // 5. Explanatory parenthetical `(citing Mahmood (n 40))` never hijacks subsequent `ibid`,
        //    and post-span court tier `, the CA concluded` prunes `by the CFA in ...` apex case!
        let doc2 = "The remedy was also considered by the CFA in Koon Wing Yee v Insider Dealing Tribunal [2008] 3 HKLRD 372 (at paragraph 111). \
            In Koon Wing Yee, the CA concluded that relief followed.\n\n\
            40 R (Mahmood) v Secretary of State for the Home Department [2001] 1 WLR 840, 847.\n\n\
            171 Secretary for Security v Sakthevel Prabakar (2004) 7 HKCFAR 187.\n\n\
            172 ibid [79] (Hartmann J).\n\n\
            173 ibid [75] (citing Mahmood (n 40)).\n\n\
            174 ibid [81].";
        let (view2, res2) = extract_with_residuals_into(doc2, &opts, &mut scratch);
        let mahmood_id = view2.cites().iter().find(|c| c.span.slice(doc2) == "[2001] 1 WLR 840").expect("Mahmood").id.0;
        let ib174 = res2.slots.iter().find(|s| s.span.slice(doc2).contains("81"));
        if let Some(slot) = ib174 {
            assert!(!slot.cands.iter().any(|c| c.target == ResidualTarget::Cite(mahmood_id)), "explanatory paren Mahmood hijacked ibid 174: {:?}", slot.cands);
        }
        assert!(!res2.slots.iter().any(|s| s.span.slice(doc2) == "Koon Wing Yee"), "post-span CA Koon Wing Yee matched CFA case");

        // 6. Sovereign names (`Bangladesh`), municipal councils (`Belfast City Council`), corporate/litigant prose
        //    (`subsidiary of Vodafone Group plc`, `The Maybank Islamic statements`, `Archyield was tenant`),
        //    and bracketed endnote intervening text (`\n[13]\nThe 1957 Memorandum...\n[14]\nIbid.`)
        let doc3 = "See Bangladesh vs. Rangamati Food Products, 69 DLR (AD) 432; \
            Vodafone Group plc v Orange Personal Communication Services Ltd [1997] EMLR 84; \
            Belfast City Council v Miss Behavin' Ltd [2007] UKHL 19; \
            Maybank Islamic Berhad v PP [2022] 1 MLRH 144; \
            Archyield Ltd v Network Rail Infrastructure Ltd [2024] LTS 6.\n\n\
            The Supreme Court of Bangladesh reviewed a subsidiary of Vodafone Group plc. \
            Belfast City Council owned the land. The Maybank Islamic statements showed transfers. \
            Archyield was tenant of the hotel.\n\n\
            [10]\nSee [2019] HKCFI 867.\n\
            [13]\nThe 1957 Memorandum, at [9].\n\
            [14]\nIbid., at [10].";
        let (_v3, res3) = extract_with_residuals_into(doc3, &opts, &mut scratch);
        let sp3: Vec<&str> = res3.slots.iter().map(|s| s.span.slice(doc3)).collect();
        for bad in ["Bangladesh", "Vodafone Group", "Belfast City Council", "Maybank Islamic", "Archyield"] {
            assert!(!sp3.contains(&bad), "prose entity `{bad}` leaked as bare case citation: {sp3:?}");
        }
        assert!(!res3.slots.iter().any(|s| s.form_bucket == 0 && s.span.slice(doc3).contains("10")), "bracketed endnote [14] Ibid jumped across [13] Memorandum");

        // 7. Bluebook 10.9(a)(i): never harvest private-party respondents (`df`) when `pl` is distinctive,
        //    while still harvesting respondents of government/Crown cases (`R v. Oakes` -> `Oakes`).
        let doc4 = "In Dunlap v. Cash America Pawn, 158 B.R. 724 (M.D. Tenn. 1993), the court held. \
            See Marbury v. Madison, 5 U.S. 137 (1803), and R. v. Oakes, [1986] 1 S.C.R. 103. \
            Full title would vest in Cash America Pawn. As Madison argued in Congress, Oakes governs.";
        let (_v4, res4) = extract_with_residuals_into(doc4, &opts, &mut scratch);
        let sp4: Vec<&str> = res4.slots.iter().map(|s| s.span.slice(doc4)).collect();
        assert!(!sp4.contains(&"Cash America Pawn"), "private-party respondent Cash America Pawn harvested: {sp4:?}");
        assert!(!sp4.contains(&"Madison"), "private-party respondent Madison harvested: {sp4:?}");
        assert!(sp4.contains(&"Oakes"), "government-plaintiff respondent Oakes must still be harvested: {sp4:?}");
    }
}
