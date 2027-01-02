//! Cut B Stage 3c: High-precision single linear reading-order resolver over `CiteId` and `AuthorityCluster`.
//!
//! Resolves `Ibid`, `Supra`, `Short` reporter citations, and `Reference` mentions (`the Act`,
//! `s. 4 of the OTA`, `In Oakes`, bare provisions) in one deterministic reading-order pass
//! with strict ambiguity abstention, `SourcePartSpan` un-cited source guards, quote-scope isolation,
//! provision root-affinity indexing, and zero regexes.

use crate::model::{Authority, Form, Format, NoteRange, ParentheticalKind, PinpointKind};
use crate::registry::{self, Registry};
use crate::text::{
    ascii_lower_buf, contains_any_ascii_ci, contains_ascii_ci, ends_ascii_ci, find_ascii_ci,
    fold_eq, generic_party, has_blank_line, in_word_list, is_upper_ascii, is_year_bytes,
    jurisdiction_within, matches_ascii_ci, rfind_ascii_ci, starts_ascii_ci, strip_prefix_ascii_ci,
    strip_suffix_ascii_ci, window_end, window_start, without_article, word_map_get,
};
use crate::v2::identity::{
    explicit_title_jur, extract_party_slices, jur_from_paren, title_is_foreign_for_doc,
};
use crate::v2::ir::{ByteSpan, CaseCite, CiteKind, LegCite, ParsedCite, ParsedParen, RefCite, SecCite};
use crate::v2::lex::{tok_flags, DocScan, TokKind};
use crate::v2::link::cluster::{
    canonicalize_leg_title_for_cluster, strip_jur_and_paren_leg_title, strip_leg_org_prefix,
    AuthorityCluster, CiteMeta, ClusterId, ClusterLegInfo,
};
use crate::v2::link::norm::{
    self, acronym_into, canonical_leg_noun, clean_party_ref, clause_tail_before, fmt_u16_4,
    fnv1a64, fold_leg_singular_words, fold_word_hash, for_each_explicit_short_part,
    for_each_leg_acronyms, for_each_paren_leg_acronym, has_amendment_pre_cue, has_sentence_break,
    has_unmatched_close_paren, head_leg_noun_id, in_single_quoted_title, is_amendment_text,
    is_non_leg_wrapper_title, leg_noun_id, line_before, normalize_ref_name, strip_leg_title,
    FoldArena, FoldKey, NormalizedPin, QuoteMap, StackBuf, CORE_GENERIC_CODES, LEG_NOUN_BUCKETS,
};
use crate::v2::link::parts::SourcePartSpan;
use crate::v2::link::ref_pass::HistoryEdge;
use crate::v2::link::{clear_fx_map, pick_ranked, BucketPool, UniqueByKey, UniquePicker};
use crate::{Extent, Linking, Options, Tier};

const SYNTH_BIT: u32 = 0x8000_0000;
const NO_NOTE_RANK: u32 = u32::MAX;
const COMPETING_NOUNS: [&str; 14] = ["Act", "Bill", "Code", "Charter", "Convention", "Constitution", "Rule", "Rules", "Directive", "Ordinance", "Law", "Protocol", "Covenant", "Decision"];
const FOUNDATIONAL_ATTR_CUES: &[&str] = &["cited in", "quoted in", "noted by", "as cited in", "as quoted in"];
const LEG_DET_WORDS: &[&[u8]] = &[b"that ", b"said ", b"this ", b"these ", b"present ", b"current ", b"new ", b"old ", b"former "];
const PROV_KINDS: &[PinpointKind] = &[PinpointKind::Section, PinpointKind::Subsection, PinpointKind::Article, PinpointKind::Rule, PinpointKind::Regulation, PinpointKind::Clause];
const COMP_LEG_KWS: [(&[u8], bool); 15] = [
    (b"Act", false), (b"Akta", false), (b"Bill", false), (b"Code", false), (b"Charter", false), (b"Convention", false),
    (b"Constitution", false), (b"Directive", false), (b"Kanun", false), (b"Law", true), (b"Ordinance", false),
    (b"Rules", false), (b"Regulation", false), (b"Statute", true), (b"Treaty", true),
];

type Res = (Option<u32>, Option<u32>, &'static str);
type LegHist = (u32, u32, ClusterId, Authority);
type LegNounSlot = (u32, ClusterId, Option<i16>, u32);
type RootOwnerHit = (u32, ClusterId, u32, bool, bool, bool);
type RootOwnerRes = (Option<RootOwnerHit>, bool, bool);

#[inline(always)] fn is_synth(cid: ClusterId) -> bool { (cid.0 & SYNTH_BIT) != 0 }
#[inline(always)] fn is_foundational(cn: &str) -> bool { matches!(cn, "constitution" | "charter" | "convention" | "covenant" | "treaty" | "protocol") }
#[inline(always)] fn is_statute_pin_kind(k: PinpointKind) -> bool { matches!(k, PinpointKind::Section | PinpointKind::Subsection | PinpointKind::Article | PinpointKind::Rule | PinpointKind::Regulation) }
#[inline(always)] fn bump_unique<T: Copy + Eq>(slot: &mut Option<Option<T>>, v: T) { *slot = match *slot { None => Some(Some(v)), Some(Some(p)) if p == v => Some(Some(v)), _ => Some(None) }; }
#[inline] fn push_unique_u32(v: &mut Vec<u32>, val: u32) { if !v.contains(&val) { v.push(val); } }
#[inline] fn first_alpha_word(s: &str) -> &str { s.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("") }
#[inline] fn first_alnum_word(s: &str) -> &str { s.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("") }
#[inline] fn last_ascii_alpha(s: &str) -> &str { s.rsplit(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("") }
#[inline] fn last_alpha_word(s: &str) -> &str { if s.ends_with(|c: char| c.is_alphabetic()) { s.rsplit(|c: char| !c.is_alphabetic()).next().unwrap_or("") } else { "" } }
#[inline] fn split_trailing_paren(s: &str) -> Option<(&str, &str)> { s.trim().strip_suffix(')').and_then(|b| b.rsplit_once('(')) }
#[inline] pub(super) fn reporter_hashes(reg: &Registry, raw: &str, m: &CiteMeta, with_lr: bool) -> [Option<u64>; 4] {
    let lr = with_lr.then(|| strip_prefix_ascii_ci(raw, "l.r. ").or_else(|| strip_prefix_ascii_ci(raw, "lr ")).map(|r| fold_word_hash(r.trim()))).flatten();
    [Some(fold_word_hash(raw)), lr, m.reporter_canonical.map(fold_word_hash), m.reporter_row.and_then(|r| reg.reporter_by_row(r)).map(|r| fold_word_hash(r.id()))]
}
#[inline] fn is_upper_stop(w: &str) -> bool { matches!(w, "IN" | "OF" | "TO" | "AT" | "BY" | "ON" | "OR" | "AS" | "AN" | "IF" | "THE" | "AND" | "FOR") }
#[inline] fn is_generic_leg_pre_cap(pw: &str, mode: u8) -> bool {
    matches_ascii_ci(pw, &["The", "This", "That", "Said", "Such", "Under", "See", "Section", "Article", "Rule", "Regulation", "Order", "Part", "Chapter", "Schedule", "Clause", "In", "Of", "By", "To", "At", "On", "As", "An", "And", "Or", "For", "From", "With", "Pursuant", "Contra", "Compare", "Accord", "Draft", "Proposed", "New", "Old", "Amended", "Revised", "Former", "Federal", "National", "Local", "Current", "Present", "Original", "Relevant", "Applicable", "Governing"])
        || (mode >= 1 && matches_ascii_ci(pw, &["Same", "Principal", "Amending", "Enabling", "State", "Commonwealth", "Provincial", "Parent", "Primary", "Existing", "Written"]))
        || (mode >= 2 && matches_ascii_ci(pw, &["Per", "Our", "Their", "Its", "Each", "Every", "Any", "Into", "Impugned", "Municipal"]))
}
#[inline] fn is_trailing_jur_word(w: &str, buf: &mut [u8; 64]) -> bool { w.len() >= 4 && w.as_bytes()[0].is_ascii_uppercase() && ascii_lower_buf(w, buf).is_some_and(|lo| in_word_list("trailing_jurisdictions", lo)) }
#[inline] fn starts_upper(s: &str) -> bool { s.chars().next().is_some_and(char::is_uppercase) }
#[inline] fn leg_filter_of(a: Authority) -> Option<bool> { if a.is_legislation() { Some(true) } else if a != Authority::Unknown { Some(false) } else { None } }
#[inline] fn is_usable_lookup_name(clean: &str, lf: Option<bool>) -> bool { clean.len() >= 2 && (lf == Some(true) || !is_generic_or_institutional_party(clean)) }
#[inline] fn pages_in_range(pages: &[u32], fpg: u32, check_lo: bool, max_off: u32) -> bool { pages.iter().all(|&sp| (!check_lo || sp >= fpg) && sp <= fpg.saturating_add(max_off)) }
#[inline] fn reset_note_vecs(v: &mut Vec<Vec<u32>>, used: usize) { clear_nested_vecs(&mut v[..used]); if v.len() > 256 { v.truncate(256); v.shrink_to(256); } }
#[inline] fn author_surname(s: &str) -> Option<&str> { s.split_whitespace().last().filter(|w| w.len() >= 3 && starts_upper(w)) }
#[inline] fn parse_four_digit_year(s: &str) -> Option<i16> { let t = s.trim(); (t.len() == 4 && is_year_bytes(t.as_bytes())).then(|| t.parse().ok()).flatten() }
#[inline] fn extract_year(year_num: Option<i16>, clean: &str) -> Option<i16> { year_num.or_else(|| clean.split(|ch: char| !ch.is_ascii_digit()).find_map(parse_four_digit_year)) }
#[inline] fn valid_jur_fk(fold: &FoldArena, canon: FoldKey, jur: FoldKey, jur_h: u64) -> Option<FoldKey> {
    (jur_h != 0 && jur.hash != canon.hash && jur.len >= 4 && !matches_ascii_ci(fold.as_str(jur), CORE_GENERIC_CODES)).then_some(jur)
}
#[inline] fn leg_title_hashes(fold: &mut FoldArena, stripped: &str) -> (FoldKey, Option<FoldKey>) {
    let core = strip_leg_org_prefix(stripped);
    let canon = canonicalize_leg_title_for_cluster(fold, core);
    let (jur, jur_h) = strip_jur_and_paren_leg_title(fold, core, Some(canon));
    (canon, valid_jur_fk(fold, canon, jur, jur_h))
}
#[inline(always)] fn alias_visible(s: &AliasSlot, at_order: u32, my_nr: Option<u32>) -> bool {
    if let Some(mr) = my_nr { if s.note_rank != NO_NOTE_RANK { return s.note_rank < mr || (s.note_rank == mr && s.after_order <= at_order); } }
    s.after_order <= at_order
}
#[inline] fn pick_unique_name_slot(slots: &[NameSlot], mut keep: impl FnMut(&NameSlot) -> bool) -> Option<u32> {
    UniqueByKey::pick_unique(slots.iter().filter(|s| keep(s)).map(|s| (s.head_cite, s.cluster_id)))
}
#[inline] fn unique_name_by(rs: &ResolveScratch, h: u64, keep: impl FnMut(&NameSlot) -> bool) -> Option<u32> {
    rs.name_map.get(&h).and_then(|sl| pick_unique_name_slot(sl, keep))
}
#[inline] fn unique_alias_by(rs: &ResolveScratch, h: u64, at_order: u32, my_nr: Option<u32>, mut keep: impl FnMut(&AliasSlot) -> bool) -> Option<u32> {
    rs.alias_map.get(&h).and_then(|sl| UniquePicker::pick_unique(sl.iter().filter(|s| alias_visible(s, at_order, my_nr) && keep(s)).map(|s| s.head_cite)))
}
#[inline] fn collect_note_parts(parts: &[u32], out: &mut [u32; 16], mut keep: impl FnMut(u32) -> bool) -> usize {
    let mut n = 0usize;
    for &pi in parts { if keep(pi) && n < 16 { out[n] = pi; n += 1; } }
    n
}
#[inline] fn propagate_cluster_auth(meta: &mut [CiteMeta], ci: usize, ti: u32, set_auth: bool) {
    meta[ci].cluster_id = meta[ti as usize].cluster_id;
    if set_auth && meta[ci].authority == Authority::Unknown { meta[ci].authority = meta[ti as usize].authority; }
}
#[inline] fn inline_paren_after<'a>(ctx: &Ctx<'a>, ci: usize, max_win: usize) -> Option<&'a str> {
    ctx.win_post(ctx.cites[ci].span.end as usize, max_win).trim_start().strip_prefix('(').and_then(|r| r.split_once(')')).map(|(i, _)| i.trim())
}
#[inline] fn acronym_eq(raw: &str, target: &str, min_len: usize) -> bool {
    let mut ab = [0u8; 16];
    let al = acronym_into(raw, &mut ab);
    al >= min_len && std::str::from_utf8(&ab[..al]).is_ok_and(|a| a.eq_ignore_ascii_case(target))
}
#[inline] fn gap_blocks_prov(gap: &str, ht: &str) -> bool { has_unmatched_close_paren(gap) || gap_has_competing_leg_noun_cs(gap, ht, true) }
#[inline] fn is_in_host_position(ctx: &Ctx<'_>, c: &ParsedCite) -> bool {
    if c.style.is_some_and(|s| starts_ascii_ci(s.slice(ctx.text).trim_start(), &["in ", "dans "])) { return true; }
    let start = c.style.map_or(c.span.start, |s| s.start.min(c.span.start)) as usize;
    let pre = ctx.win_pre(start, 24).trim_end_matches([' ', '\t', '"', '\'', '\u{2018}', '\u{201c}']);
    let Some(before_prep) = strip_suffix_ascii_ci(pre, "in").or_else(|| strip_suffix_ascii_ci(pre, "dans")) else { return false };
    let bt = before_prep.trim_end_matches([' ', '\t']);
    if bt.len() == before_prep.len() && !bt.ends_with(',') { return false; }
    bt.ends_with([',', '"', '\'', '\u{2019}', '\u{201d}', '\u{00bb}'])
        || contains_any_ascii_ci(ctx.win_pre(start, 160), &[b"', in", "\u{2019}, in".as_bytes(), b"\", in", "\u{201d}, in".as_bytes(), "\u{00bb}, dans".as_bytes(), "\u{00bb} dans".as_bytes()])
}
#[inline] pub(super) fn parse_ibid_fn_target(post: &str) -> Option<u32> {
    let t = post.trim_start_matches(['.', ',', ' ', '\t']);
    let rest = ["fn.", "fn ", "n.", "n ", "note "].iter().find_map(|&p| strip_prefix_ascii_ci(t, p))?.trim_start();
    let dlen = rest.bytes().take_while(u8::is_ascii_digit).count();
    if dlen == 0 || dlen > 4 { return None; }
    let after = rest[dlen..].trim_start();
    if after.starts_with(['-', '\u{2013}', '\u{2014}']) { return None; }
    rest[..dlen].parse::<u32>().ok().filter(|&n| n > 0)
}
#[inline] fn part_matches_query(ctx: &Ctx<'_>, p: SourcePartSpan, q_str: &str, needle: Option<&[u8]>, req_d: Option<u8>, multi_only: bool, fold: &mut FoldArena) -> bool {
    let pr = p.span.slice(ctx.text);
    if req_d.is_some_and(|ch| !contains_ascii_ci(pr, &[b'(', ch, b')'])) || needle.is_some_and(|nd| pr.is_ascii() && !contains_ascii_ci(pr, nd)) { return false; }
    let pf = fold.fold_words(pr);
    let ps = fold.as_str(pf);
    contains_whole_phrase(ps, q_str) || ((!multi_only || q_str.contains(' ')) && content_words_subset(ps, q_str))
}
#[inline] fn is_proto1_title(ht: &str, fk: Option<PinpointKind>) -> bool { fk == Some(PinpointKind::Article) && contains_any_ascii_ci(ht, &[b"first protocol", b"protocol 1", b"protocol no. 1"]) }
#[inline] fn strip_any_prefix_ci<'a>(s: &'a str, pfxs: &[&str]) -> &'a str { pfxs.iter().find_map(|&p| strip_prefix_ascii_ci(s, p)).map_or(s, str::trim_start) }
#[inline] fn clear_nested_vecs<T>(vecs: &mut [Vec<T>]) { for v in vecs { if v.capacity() > 64 { *v = Vec::new(); } else { v.clear(); } } }
#[inline] fn collect_pin_pages(pins: &[NormalizedPin]) -> ([u32; 4], usize) {
    let (mut pages, mut np) = ([0u32; 4], 0usize);
    for p in pins { if p.kind == PinpointKind::Page { if let Some(sp) = p.first_num { if np < 4 { pages[np] = sp; np += 1; } } } }
    (pages, np)
}

/// Stack-backed copy of a folded string (`<= 256B` inline zero-alloc, zero memset via `MaybeUninit`).
#[allow(clippy::large_enum_variant)]
enum FoldBuf { Stack([std::mem::MaybeUninit<u8>; 256], usize), Heap(String) }
impl FoldBuf {
    #[inline] fn from_str(s: &str) -> Self {
        let n = s.len();
        if n <= 256 {
            let mut b = [std::mem::MaybeUninit::<u8>::uninit(); 256];
            // SAFETY: non-overlapping valid slice copy of `n` UTF-8 bytes.
            unsafe { std::ptr::copy_nonoverlapping(s.as_bytes().as_ptr(), b.as_mut_ptr() as *mut u8, n); }
            Self::Stack(b, n)
        } else { Self::Heap(s.to_owned()) }
    }
    #[inline] fn as_str(&self) -> &str {
        match self {
            // SAFETY: initialized from valid UTF-8 in `from_str`.
            Self::Stack(b, n) => unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(b.as_ptr() as *const u8, *n)) },
            Self::Heap(s) => s.as_str(),
        }
    }
}

/// Per-citation resolution result stored flat in `Scratch::resolutions`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ResolutionSlot { pub antecedent: Option<u32>, pub source_part: Option<u32>, pub target_part: Option<u32>, pub reason: &'static str }

#[derive(Clone, Copy, Debug)]
struct AliasSlot { head_cite: u32, cluster_id: ClusterId, authority: Authority, explicit: bool, after_order: u32, note_rank: u32 }
#[derive(Clone, Copy, Debug)]
struct NameSlot { head_cite: u32, cluster_id: ClusterId, authority: Authority }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NoteTarget { Auth(u32), Part(u32) }
#[derive(Clone, Copy, Debug)]
pub(super) struct RootTrack { pub(super) doc_unique: Option<(u32, ClusterId)>, pub(super) latest_head: u32, pub(super) latest_cid: ClusterId, pub(super) latest_byte: u32, pub(super) prev_other_byte: u32 }

/// Mutable Stage-3c working bundle eliminating repetitive `(meta, fold_arena, rs)` parameters.
struct Env<'m, 'f, 'r> { meta: &'m mut [CiteMeta], fold: &'f mut FoldArena, rs: &'r mut ResolveScratch }
impl Env<'_, '_, '_> {
    #[inline] fn add_name_folded(&mut self, s: &str, slot: NameSlot) { let fk = self.fold.fold_words(s); self.rs.add_name(fk.hash, slot); }
    #[inline] fn vis(&self, ci: usize) -> (u32, Option<u32>) { (self.rs.order_of(ci), self.rs.note_rank_of(self.meta[ci].note_idx)) }
}

/// Reusable per-thread scratch state for Stage 3c resolution.
#[derive(Default)]
pub struct ResolveScratch {
    pub results: Vec<ResolutionSlot>,
    pub(super) cite_own_part: Vec<Option<u32>>, order: Vec<u32>, pub(super) order_pos: Vec<u32>, unanchored_prefix: Vec<(u32, u32)>,
    pub(super) note_cites: Vec<Vec<u32>>, pub(super) note_parts: Vec<Vec<u32>>, used_notes: usize, pub(super) note_non_ref_parts: Vec<u16>,
    pub(super) note_num_seq: crate::fx::FxMap<(u32, u32), u32>, pub(super) note_num_any: crate::fx::FxMap<u32, Option<u32>>,
    pub(super) short_rep_map: BucketPool<(u64, u64), u32>, alias_map: BucketPool<u64, AliasSlot>,
    part_alias_map: BucketPool<u64, (u32, u32, u32)>, name_map: BucketPool<u64, NameSlot>,
    leg_noun_map: [Vec<LegNounSlot>; LEG_NOUN_BUCKETS], competing_noun_cache: crate::fx::FxMap<(u32, u8), (u32, u32, u32)>,
    pub(super) root_owners: crate::fx::FxMap<(u8, u64), RootTrack>, pub(super) statute_uses_article: crate::fx::FxSet<ClusterId>,
    leg_history: Vec<LegHist>, dedup_leg_clusters: Vec<LegHist>, cluster_indexed_hash: Vec<u64>, pub(super) cluster_head_noun: Vec<u8>,
    short_cands: Vec<u32>, noun_occ: [Vec<u32>; 14], noun_scanned_ti: usize,
    part_unique_leg: Vec<Option<Option<(u32, u32)>>>, pub(super) extent_map: crate::fx::FxMap<u64, usize>,
    last_auth_by_note: Vec<Option<NoteTarget>>,
    note_unique_auth: Vec<Option<Option<NoteTarget>>>, note_unique_leg: Vec<Option<Option<u32>>>,
    pub(super) prev_note_of: Vec<Option<u32>>, pub(super) note_rank: Vec<u32>, note_ord: Vec<usize>,
    is_history_target: Vec<bool>, early_ref_cites: Vec<u32>, pub(super) inferred_doc_jur: Option<&'static str>,
}

impl ResolveScratch {
    pub fn clear(&mut self) {
        self.results.clear(); self.cite_own_part.clear(); self.order.clear(); self.order_pos.clear(); self.unanchored_prefix.clear();
        reset_note_vecs(&mut self.note_cites, self.used_notes); reset_note_vecs(&mut self.note_parts, self.used_notes);
        self.used_notes = 0;
        self.note_non_ref_parts.clear(); clear_fx_map(&mut self.note_num_seq); clear_fx_map(&mut self.note_num_any);
        self.short_rep_map.clear(); self.alias_map.clear(); self.part_alias_map.clear(); self.name_map.clear();
        clear_nested_vecs(&mut self.leg_noun_map); clear_fx_map(&mut self.competing_noun_cache); clear_fx_map(&mut self.root_owners);
        self.statute_uses_article.clear(); self.leg_history.clear(); self.dedup_leg_clusters.clear();
        self.cluster_indexed_hash.clear(); self.cluster_head_noun.clear(); self.short_cands.clear();
        if self.noun_scanned_ti > 0 { for v in &mut self.noun_occ { v.clear(); } self.noun_scanned_ti = 0; }
        self.part_unique_leg.clear(); clear_fx_map(&mut self.extent_map);
        self.last_auth_by_note.clear(); self.note_unique_auth.clear(); self.note_unique_leg.clear();
        self.prev_note_of.clear(); self.note_rank.clear(); self.note_ord.clear();
        self.is_history_target.clear(); self.early_ref_cites.clear(); self.inferred_doc_jur = None;
    }
    #[inline] fn add_alias(&mut self, hash: u64, slot: AliasSlot) { let v = self.alias_map.entry_vec(hash); if !v.iter().any(|s| s.cluster_id == slot.cluster_id && s.explicit == slot.explicit) { v.push(slot); } }
    #[inline] fn add_name(&mut self, hash: u64, slot: NameSlot) { let v = self.name_map.entry_vec(hash); if !v.iter().any(|s| s.cluster_id == slot.cluster_id) { v.push(slot); } }
    #[inline] fn record_note_auth(&mut self, ni: u32, target: NoteTarget) { let u = ni as usize; self.last_auth_by_note[u] = Some(target); bump_unique(&mut self.note_unique_auth[u], target); }
    #[inline] fn record_note_leg(&mut self, ni: u32, own_part: Option<u32>, head: u32, end: u32) {
        bump_unique(&mut self.note_unique_leg[ni as usize], head);
        if let Some(pu) = own_part.map(|pi| pi as usize) { self.part_unique_leg[pu] = match self.part_unique_leg[pu] { None => Some(Some((head, end))), Some(Some((p, pe))) if p == head => Some(Some((head, pe.max(end)))), _ => Some(None) }; }
    }
    #[inline] fn with_part(&self, h: u32, reason: &'static str) -> Res { (Some(h), self.cite_own_part[h as usize], reason) }
    #[inline] fn target_res(&self, t: NoteTarget, reason: &'static str) -> Res { match t { NoteTarget::Auth(h) => self.with_part(h, reason), NoteTarget::Part(pi) => (None, Some(pi), reason) } }
    #[inline] fn note_num_fast(&self, tnum: u32, seq: u32) -> Option<u32> { self.note_num_seq.get(&(tnum, seq)).copied().or_else(|| self.note_num_any.get(&tnum).copied().flatten()) }
    #[inline] fn is_prior_note(&self, early: bool, cur_ni: Option<u32>, p_ni: u32, p_end: u32, at: u32) -> bool {
        early || match cur_ni { Some(cni) if (p_ni as usize) < self.note_rank.len() && (cni as usize) < self.note_rank.len() => self.note_rank[p_ni as usize] < self.note_rank[cni as usize] || (p_ni == cni && p_end <= at), _ => p_end <= at }
    }
    #[inline] fn bump_leg_noun_end(&mut self, nid: u8, cid: ClusterId, end: u32) {
        if nid != 0 && (nid as usize) < LEG_NOUN_BUCKETS { if let Some(s) = self.leg_noun_map[nid as usize].iter_mut().find(|s| s.1 == cid) { s.3 = s.3.max(end); } }
    }
    #[inline] fn note_rank_of(&self, note_idx: Option<u32>) -> Option<u32> { note_idx.and_then(|ni| self.note_rank.get(ni as usize).copied()) }
    #[inline] fn order_of(&self, ci: usize) -> u32 { self.order_pos.get(ci).copied().unwrap_or(u32::MAX) }
    /// Incrementally index pre-filtered `scan.competing_noun_tokens` strictly up to `scan_end`.
    fn ensure_noun_index_up_to(&mut self, scan: &DocScan<'_>, scan_end: usize) {
        let (toks, tb, src, mut ti) = (&scan.tokens, scan.text.as_bytes(), &scan.competing_noun_tokens, self.noun_scanned_ti);
        while ti < src.len() {
            let (tok_idx, nid) = src[ti]; let (idx, tok) = (tok_idx as usize, toks[tok_idx as usize]);
            if (tok.start as usize) >= scan_end { break; }
            ti += 1;
            if !tb[tok.start as usize].is_ascii_uppercase() && !((idx > 0 && toks[idx - 1].kind == TokKind::Word && toks[idx - 1].has(tok_flags::ALL_UPPER) && (2..=6).contains(&toks[idx - 1].len)) || scan.is_word_ci(idx + 1, "of")) { continue; }
            self.noun_occ[nid as usize].push(tok.start);
        }
        self.noun_scanned_ti = ti;
    }
}

/// Zero-cost borrowed context eliminating wide parameter lists across Stage 3c.
struct Ctx<'a> {
    scan: &'a DocScan<'a>, text: &'a str, opts: &'a Options, linking: &'a Linking,
    notes: &'a [NoteRange], parts: &'a [SourcePartSpan], history: &'a [HistoryEdge],
    quote_map: &'a QuoteMap, cites: &'a [ParsedCite], parens: &'a [ParsedParen],
    pins: &'a [NormalizedPin], pin_ranges: &'a [(u32, u16)], pin_buf: &'a str,
    clusters: &'a [AuthorityCluster], cluster_members: &'a [u32],
    cluster_leg_info: &'a [ClusterLegInfo], key_buf: &'a str, reg: &'a Registry,
    has_extents: bool,
}
impl<'a> Ctx<'a> {
    #[inline] fn style_of(&self, meta: &[CiteMeta], i: usize) -> Option<ByteSpan> { self.cites[i].style.or(meta[i].inherited_style) }
    #[inline] fn explicit_short_of(&self, meta: &[CiteMeta], i: usize) -> Option<ByteSpan> { self.cites[i].explicit_short.or(meta[i].inherited_short) }
    #[inline] fn embedded_part(&self, rs: &ResolveScratch, ci: usize) -> Option<u32> { rs.cite_own_part[ci].filter(|&pi| self.is_embedded_part(pi)) }
    #[inline] fn fold_norm_hash(&self, fold: &mut FoldArena, sp: ByteSpan) -> u64 { fold.fold_words(normalize_ref_name(sp.slice(self.text))).hash }
    #[inline] fn explicit_short_matches(&self, meta: &[CiteMeta], fold: &mut FoldArena, ci: u32, q_hash: u64) -> bool { self.explicit_short_of(meta, ci as usize).is_some_and(|es| self.fold_norm_hash(fold, es) == q_hash) }
    #[inline] fn part_is_cited(&self, meta: &[CiteMeta], p: SourcePartSpan) -> bool { p.first_cite.is_some_and(|fc| !meta[fc as usize].dropped) }
    #[inline] fn is_live_full(&self, meta: &[CiteMeta], ci: u32) -> bool { !meta[ci as usize].dropped && meta[ci as usize].form == Form::Full && !self.has_record(ci as usize) }
    #[inline] fn is_subordinate(&self, ci: usize, m: &CiteMeta, ds: &DocState, rs: &ResolveScratch) -> bool { is_subordinate_cite(self, ci, m.note_idx.map_or(ds.last_auth.is_some(), |n| rs.last_auth_by_note[n as usize].is_some()), ds.max_paren_end) }
    #[inline] fn record_leg_cite(&self, ci: usize, head: u32, cid: ClusterId, auth: Authority, in_quote: bool, rs: &mut ResolveScratch) {
        let byte_end = self.cites[ci].full_span.end;
        if !in_quote { record_provision_roots(self, ci, head, cid, byte_end, rs); }
        rs.leg_history.push((byte_end, head, cid, auth));
        if let Some(s) = rs.dedup_leg_clusters.iter_mut().find(|s| s.2 == cid) { s.0 = s.0.max(byte_end); } else { rs.dedup_leg_clusters.push((byte_end, head, cid, auth)); }
    }
    #[inline] fn title(&self, meta: &[CiteMeta], i: usize) -> &'a str { self.style_of(meta, i).unwrap_or(self.cites[i].span).slice(self.text) }
    #[inline] fn note_style(&self, meta: &[CiteMeta], i: usize) -> Option<ByteSpan> { self.style_of(meta, i).or(meta[i].anchor_title).or(meta[i].anchor_mention) }
    #[inline] fn head(&self, meta: &[CiteMeta], i: u32) -> u32 { meta[i as usize].cluster_id.map_or(i, |cid| self.clusters[cid.0 as usize].head_cite) }
    #[inline] fn is_eu(&self, i: usize) -> bool { matches!(self.cites[i].kind, CiteKind::Leg(LegCite::Eu { .. })) }
    #[inline] fn pins_of(&self, ci: usize) -> &'a [NormalizedPin] { self.pin_ranges.get(ci).map_or(&[], |&(ps, pl)| { let s = (ps as usize).min(self.pins.len()); &self.pins[s..(s + pl as usize).min(self.pins.len())] }) }
    #[inline] fn first_pin_kind(&self, ci: usize) -> Option<PinpointKind> { self.pins_of(ci).first().map(|p| p.kind) }
    #[inline] fn parens_of(&self, ci: usize) -> &'a [ParsedParen] { let s = self.cites[ci].parens_start as usize; &self.parens[s..(s + self.cites[ci].parens_len as usize).min(self.parens.len())] }
    #[inline] fn has_record(&self, ci: usize) -> bool { self.parens_of(ci).iter().any(|p| p.kind == ParentheticalKind::Record) }
    #[inline] fn members_of(&self, h: u32, meta: &[CiteMeta]) -> &'a [u32] { meta[h as usize].cluster_id.and_then(|cid| self.clusters.get(cid.0 as usize)).map_or(&[], |cl| { let s = cl.members_start as usize; &self.cluster_members[s..(s + cl.members_len as usize).min(self.cluster_members.len())] }) }
    #[inline] fn win_pre(&self, pos: usize, n: usize) -> &'a str { self.text.get(window_start(self.text, pos, n)..pos).unwrap_or("") }
    #[inline] fn win_post(&self, pos: usize, n: usize) -> &'a str { self.text.get(pos..window_end(self.text, pos, n)).unwrap_or("") }
    #[inline] fn same_para(&self, a: u32, b: u32) -> bool { self.text.get(a as usize..b as usize).is_some_and(|g| !has_blank_line(g)) }
    #[inline] fn for_each_member(&self, h: u32, meta: &[CiteMeta], mut f: impl FnMut(u32)) { let mems = self.members_of(h, meta); if mems.is_empty() { f(h); } else { for &m in mems { f(m); } } }
    #[inline] fn doc_jur(&self, rs: &ResolveScratch) -> Option<&'a str> { self.opts.jurisdiction_priority.first().map(String::as_str).or(rs.inferred_doc_jur) }
    #[inline] fn raw_name(&self, ci: usize) -> &'a str { self.cites[ci].style.unwrap_or(self.cites[ci].span).slice(self.text).trim() }
    #[inline] fn pin_slice(&self, ci: usize) -> &'a str { self.cites[ci].pin_cite_span.unwrap_or(self.cites[ci].full_span).slice(self.text) }
    #[inline] fn is_embedded_part(&self, pi: u32) -> bool { let pt = self.parts[pi as usize]; pt.first_cite.is_none() && !pt.is_reference_only && !pt.is_prose_only }
    fn same_sent_leg_unique(&self, start: u32, max_d: u32, fk: Option<PinpointKind>, subsec: bool, meta: &[CiteMeta], rs: &ResolveScratch) -> UniqueByKey<(u32, u32), ClusterId> {
        let mut uniq = UniqueByKey::Empty;
        for &(le, head, cid, _) in rs.leg_history.iter().rev() {
            if le > start { continue; }
            if start - le > max_d { break; }
            let gap = self.text.get(le as usize..start as usize).unwrap_or("");
            if gap.contains(';') || if subsec { gap.contains(['.', '\n']) } else { has_blank_line(gap) || has_sentence_break(gap) } { break; }
            if (if subsec { is_amendment_text(self.title(meta, head as usize)) } else { self.is_amend_head(meta, head) }) || !self.compat(fk, meta, rs, head) { return UniqueByKey::Conflict; }
            if !uniq.push((head, le), if subsec { ClusterId(head) } else { cid }) { break; }
        }
        uniq
    }
    #[inline] fn cur_seq(&self, m: &CiteMeta) -> u32 { m.note_idx.and_then(|ni| self.notes.get(ni as usize)).map_or(0, |nt| nt.sequence) }
    #[inline] fn is_amend_pre(&self, byte_start: usize) -> bool { let pre = clause_tail_before(self.text, byte_start, 48); has_amendment_pre_cue(pre) || contains_any_ascii_ci(pre, &[b"gazette ", b"amendment ", b"inserted by", b"substituted by", b"introducing "]) }
    #[inline] fn is_amend_head(&self, meta: &[CiteMeta], h: u32) -> bool { is_amendment_text(self.title(meta, h as usize)) || self.is_amend_pre(self.cites[h as usize].full_span.start as usize) }
    #[inline] fn is_prior_ref(&self, c: &ParsedCite, m: &CiteMeta, ts: u32, tu: usize, rs: &ResolveScratch) -> bool { self.opts.early_references || ts < c.span.start || m.note_idx.is_some_and(|cni| rs.note_rank[tu] < rs.note_rank[cni as usize]) }
    #[inline] fn is_synth_const_clash(&self, ci: usize, h: u32, cid: ClusterId, nw: &str) -> bool { is_synth(cid) && nw == "constitution" && matches!((self.first_pin_kind(ci), self.first_pin_kind(h as usize)), (Some(PinpointKind::Article), Some(PinpointKind::Section)) | (Some(PinpointKind::Section), Some(PinpointKind::Article))) }
    #[inline] fn compat(&self, kind: Option<PinpointKind>, meta: &[CiteMeta], rs: &ResolveScratch, h: u32) -> bool { let hm = &meta[h as usize]; pin_kind_compatible_with_auth(kind, hm.authority, hm.language, self.is_eu(h as usize), self.title(meta, h as usize), hm.cluster_id.is_some_and(|cid| rs.statute_uses_article.contains(&cid))) }
    #[inline] fn lookup_note_num(&self, target_num: u32, c: &ParsedCite, m: &CiteMeta, rs: &ResolveScratch) -> Option<u32> {
        let cur_seq = self.cur_seq(m);
        rs.note_num_fast(target_num, cur_seq).or_else(|| self.notes.iter().enumerate().rev().find(|&(i, nt)| nt.number == target_num && nt.start < c.span.start as usize && m.note_idx != Some(i as u32) && (m.note_idx.is_none() || nt.sequence <= cur_seq)).map(|(i, _)| i as u32))
    }
}

#[derive(Default)]
struct DocState { last_auth: Option<u32>, multi: bool, last_quote: Option<(u32, ByteSpan)>, last_end: u32, max_paren_end: u32 }
impl DocState {
    #[inline] fn bump_paren(&mut self, ctx: &Ctx<'_>, ci: usize) {
        if ctx.cites[ci].parens_len > 0 { for pr in ctx.parens_of(ci) { if matches!(pr.kind, ParentheticalKind::Source | ParentheticalKind::Explanatory) { self.max_paren_end = self.max_paren_end.max(pr.span.end); } } }
    }
    #[inline] fn clear_scope(&mut self, m: &CiteMeta, rs: &mut ResolveScratch) {
        if m.note_idx.is_none() && !m.in_quote { self.last_auth = None; self.multi = false; }
        if let Some(ni) = m.note_idx { rs.last_auth_by_note[ni as usize] = None; rs.note_unique_auth[ni as usize] = Some(None); }
    }
    #[inline] fn update_auth(&mut self, ctx: &Ctx<'_>, ci: usize, head: u32, check_same_sent: bool, note_t: Option<NoteTarget>, env: &mut Env<'_, '_, '_>) {
        let (c, m) = (&ctx.cites[ci], &env.meta[ci]);
        if m.in_quote { if let Some(qr) = ctx.quote_map.range_of(c.span.start) { self.last_quote = Some((head, qr)); } }
        else if m.note_idx.is_none() {
            self.multi = check_same_sent && self.last_end > 0 && ctx.text.as_bytes().get((self.last_end - 1) as usize) != Some(&b'.') && self.last_auth.is_some_and(|p| p != head) && c.span.start > self.last_end && !ctx.text[self.last_end as usize..c.span.start as usize].contains(['.', ';', '\n']);
            self.last_auth = Some(head); self.last_end = c.full_span.end;
        }
        if let (Some(ni), Some(nt)) = (m.note_idx, note_t) { env.rs.record_note_auth(ni, nt); }
    }
}

fn pick_root_owner(ctx: &Ctx<'_>, ci_start: u32, my_pins: &[NormalizedPin], rs: &ResolveScratch, allow_cid: Option<&[LegNounSlot]>, req_prev_blank: bool) -> RootOwnerRes {
    let (mut best, mut seen): (Option<RootOwnerHit>, bool) = (None, false);
    for pin in my_pins {
        let Some((ktag, rhash, is_dot, spec)) = provision_root_key(pin, ctx.pin_buf) else { continue };
        let Some(&tr) = rs.root_owners.get(&(ktag, rhash)) else { continue };
        let cand = if let Some((h, cid)) = tr.doc_unique {
            allow_cid.is_none_or(|l| l.iter().any(|&(_, lc, _, _)| lc == cid)).then_some((h, cid, tr.latest_byte, is_dot, spec, true))
        } else if allow_cid.is_none_or(|l| l.iter().any(|&(_, lc, _, _)| lc == tr.latest_cid))
            && tr.latest_byte <= ci_start && ci_start - tr.latest_byte <= 1_200 && ctx.same_para(tr.latest_byte, ci_start)
            && (!req_prev_blank || tr.prev_other_byte == 0 || tr.prev_other_byte > tr.latest_byte || !ctx.same_para(tr.prev_other_byte, ci_start))
        {
            Some((tr.latest_head, tr.latest_cid, tr.latest_byte, is_dot && allow_cid.is_none(), spec && allow_cid.is_none(), false))
        } else { return (None, seen, true); };
        if let Some(info) = cand { seen = true; if best.is_some_and(|(_, pc, _, _, _, _)| pc != info.1) { return (None, true, true); } best.get_or_insert(info); }
    }
    (best, seen, false)
}

fn is_subordinate_cite(ctx: &Ctx<'_>, ci: usize, has_prior: bool, max_paren_end: u32) -> bool {
    let c = &ctx.cites[ci];
    if let Some(sig) = c.signal {
        let ss = sig.slice(ctx.text).trim();
        let b0 = ss.as_bytes().first().map_or(0, |b| b | 0x20);
        if matches!(b0, b'q' | b'c' | b'r' | b'a' | b'n') && sig.start > 0 && (starts_ascii_ci(ss, FOUNDATIONAL_ATTR_CUES) || starts_ascii_ci(ss, &["quoting", "citing", "referencing", "relying on", "cited by"])) {
            if ctx.text.as_bytes()[..sig.start as usize].iter().rev().take(6).any(|&b| b == b'(' || b == b',') { return true; }
            if has_prior || starts_ascii_ci(ss, FOUNDATIONAL_ATTR_CUES) {
                let pre = ctx.win_pre(sig.start as usize, 48);
                if !pre.contains(';') && !pre.contains(". ") && !pre.contains('\n') { return true; }
            }
        }
    }
    // R8: unattached attribution (`cited in`/`quoted in`/`noted by` even without prior auth; `citing`/`quoting` with prior auth).
    let (tb, mut p) = (ctx.text.as_bytes(), c.style.map_or(c.span.start, |s| s.start.min(c.span.start)) as usize);
    while p > 0 && matches!(tb[p - 1], b' ' | b'\t' | b'\n' | b'\r' | b',' | b':') { p -= 1; }
    if p >= 6 && matches!(tb[p - 1] | 0x20, b'n' | b'y' | b'g') {
        let pre = ctx.win_pre(p, 20);
        if ends_ascii_ci(pre, FOUNDATIONAL_ATTR_CUES) || (has_prior && ends_ascii_ci(pre, &["cited by", "citing", "quoting"])) { return true; }
    }
    if ci > 0 && c.span.start < max_paren_end && (ci.saturating_sub(6)..ci).any(|pi| ctx.parens_of(pi).iter().any(|pr| matches!(pr.kind, ParentheticalKind::Source | ParentheticalKind::Explanatory) && pr.span.start <= c.span.start && c.span.end <= pr.span.end)) { return true; }
    if has_prior && c.span.start > 12 {
        let pre = ctx.win_pre(c.span.start as usize, 220);
        let mut depth = 0i32;
        for (idx, &b) in pre.as_bytes().iter().enumerate().rev() {
            match b {
                b')' => depth += 1,
                b'(' if depth == 0 => { let ins = &pre[idx + 1..]; return !has_blank_line(ins) && starts_ascii_ci(ins.trim_start(), &["citing ", "citing\n", "quoting ", "quoting\n", "cited in ", "quoted in ", "cited by ", "noted by ", "as cited in ", "as quoted in ", "see also ", "relying on "]); }
                b'(' => depth -= 1, _ => {}
            }
        }
    }
    false
}

fn infer_doc_jur_from_meta(text: &str, cites: &[ParsedCite], meta: &[CiteMeta]) -> Option<&'static str> {
    let (mut country, mut nc, mut sub, mut ns, mut total, mut raw) = ([("", 0u32); 16], 0usize, [("", 0u32); 16], 0usize, 0u32, 0u32);
    let bump = |arr: &mut [(&'static str, u32); 16], len: &mut usize, k: &'static str, w: u32| {
        if let Some(s) = arr[..*len].iter_mut().find(|(x, _)| x.eq_ignore_ascii_case(k)) { s.1 += w; } else if *len < 16 { arr[*len] = (k, w); *len += 1; }
    };
    for (i, m) in meta.iter().enumerate() {
        if m.dropped { continue; }
        let Some(j) = m.jurisdiction.or_else(|| m.authority.is_legislation().then(|| explicit_title_jur(cites[i].style.or(m.inherited_style).unwrap_or(cites[i].span).slice(text))).flatten()) else { continue };
        if j.eq_ignore_ascii_case("int") || j.eq_ignore_ascii_case("eu") { continue; }
        let (w, root) = (if m.authority.is_legislation() || m.format == Some(Format::Neutral) { 3u32 } else { 1u32 }, j.split('-').next().unwrap_or(j));
        total += w; raw += 1; bump(&mut country, &mut nc, root, w);
        if j.contains('-') { bump(&mut sub, &mut ns, j, w); }
    }
    if raw < 2 || total < 2 { return None; }
    let (best_c, best_cnt) = country[..nc].iter().copied().max_by_key(|&(_, c)| c)?;
    if best_cnt * 2 <= total { return None; }
    if let Some(&(bs, sc)) = sub[..ns].iter().max_by_key(|&&(_, c)| c) {
        if bs.split('-').next().unwrap_or("").eq_ignore_ascii_case(best_c) && sc * 5 > total * 3 { return Some(bs); }
    }
    Some(best_c)
}

fn unify_synthetic_cluster(old_h: u32, old_cid: ClusterId, head: u32, cid: ClusterId, auth: Authority, env: &mut Env<'_, '_, '_>) {
    for (j, mj) in env.meta.iter_mut().enumerate() { if mj.cluster_id == Some(old_cid) || (j == old_h as usize && mj.cluster_id.is_none()) { mj.cluster_id = Some(cid); } }
    for e in &mut env.rs.leg_history { if e.2 == old_cid { e.1 = head; e.2 = cid; e.3 = auth; } }
    if let Some(pos) = env.rs.dedup_leg_clusters.iter().position(|e| e.2 == old_cid) {
        let end = env.rs.dedup_leg_clusters.swap_remove(pos).0;
        if let Some(s) = env.rs.dedup_leg_clusters.iter_mut().find(|e| e.2 == cid) { s.0 = s.0.max(end); } else { env.rs.dedup_leg_clusters.push((end, head, cid, auth)); }
    }
    for list in &mut env.rs.leg_noun_map { for s in list.iter_mut() { if s.1 == old_cid { s.0 = head; s.1 = cid; } } }
    for tr in env.rs.root_owners.values_mut() {
        if tr.latest_cid == old_cid { tr.latest_head = head; tr.latest_cid = cid; }
        if tr.doc_unique.is_some_and(|(_, uc)| uc == old_cid) { tr.doc_unique = Some((head, cid)); }
    }
    if env.rs.statute_uses_article.remove(&old_cid) { env.rs.statute_uses_article.insert(cid); }
}

fn register_explicit_short(ctx: &Ctx<'_>, ci: usize, raw_es: &str, target: (u32, ClusterId, Authority), env: &mut Env<'_, '_, '_>) {
    let ((head, cid, auth), (c, m)) = (target, (&ctx.cites[ci], &env.meta[ci]));
    let (after, note_rank) = (env.rs.order_of(ci), env.rs.note_rank_of(m.note_idx).unwrap_or(NO_NOTE_RANK));
    let (s, bytes, lo) = (c.span.start as usize, ctx.text.as_bytes(), window_start(ctx.text, c.span.start as usize, 256));
    let deep_bq = match memchr::memrchr(b'\n', &bytes[lo..s]) { Some(rel) => bytes[lo + rel + 1..s].iter().take_while(|&&b| b == b' ').count() >= 10, None if lo == 0 => bytes[..s].iter().take_while(|&&b| b == b' ').count() >= 10, None => false };
    let head_wrapper = is_non_leg_wrapper_title(strip_leg_title(ctx.title(env.meta, ci).trim()));
    for_each_explicit_short_part(raw_es.trim(), |raw_part| {
        let clean = normalize_ref_name(raw_part);
        let is_gen = auth.is_legislation() && is_pure_generic_leg_name(clean);
        let pair_case = auth == Authority::Case && contains_ascii_ci(clean, b" and ") && !clean.contains(" v ") && !clean.contains(" v. ")
            && !ctx.style_of(env.meta, ci).is_some_and(|st| { let ss = st.slice(ctx.text); clean.split(" and ").all(|seg| contains_ascii_ci(ss, seg.trim().as_bytes())) });
        if clean.len() < 2 || matches!(clean, "PC" | "KC") || is_generic_procedural_alias(clean) || pair_case || (is_gen && head_wrapper) { return; }
        let exp = !(is_gen && deep_bq);
        let fk = env.fold.fold_words(clean);
        env.rs.add_alias(fk.hash, AliasSlot { head_cite: head, cluster_id: cid, authority: auth, explicit: exp, after_order: after, note_rank });
        let fkr = env.fold.fold_words(raw_part);
        if fkr.hash != fk.hash && !is_generic_procedural_alias(raw_part) { env.rs.add_alias(fkr.hash, AliasSlot { head_cite: head, cluster_id: cid, authority: auth, explicit: exp, after_order: after, note_rank }); }
        if let Some((ah, yr)) = (auth.is_legislation() && !is_amendment_text(clean)).then(|| clean.rsplit_once(' ')).flatten().map(|(h, y)| (h.trim_end_matches([',', ' ']), y.trim())) {
            if is_year_bytes(yr.as_bytes()) && is_upper_ascii(ah, 2, 8) && !in_word_list("non_statute_acronym", ah) { env.rs.add_alias(fold_word_hash(ah), AliasSlot { head_cite: head, cluster_id: cid, authority: auth, explicit: false, after_order: after, note_rank }); }
        }
    });
}

#[derive(Clone, Copy)]
enum LegIdxMode { Full, SynthNamed, SynthGeneric }

fn index_leg_names_and_noun(title: &str, slot: NameSlot, eff_yr: Option<i16>, end: u32, cli: Option<&ClusterLegInfo>, mode: LegIdxMode, env: &mut Env<'_, '_, '_>) {
    if matches!(mode, LegIdxMode::Full | LegIdxMode::SynthNamed) {
        let fk = env.fold.fold_words(title);
        env.rs.add_name(fk.hash, slot);
        let (cfk, jopt) = match cli {
            Some(info) => (info.canon_fk, valid_jur_fk(env.fold, info.canon_fk, info.jur_fk, info.jur_hash)),
            None => leg_title_hashes(env.fold, title),
        };
        if cfk.hash != fk.hash && cfk.len >= 4 { env.rs.add_name(cfk.hash, slot); }
        if let Some(jf) = jopt { env.rs.add_name(jf.hash, slot); }
    } else if eff_yr.is_some() {
        env.add_name_folded(title, slot);
    }
    if !matches!(mode, LegIdxMode::Full) {
        if let Some((nid, _)) = head_leg_noun_id(title) {
            let l = &mut env.rs.leg_noun_map[nid as usize];
            if !l.iter().any(|s| s.1 == slot.cluster_id) { l.push((slot.head_cite, slot.cluster_id, eff_yr, end)); }
        }
    }
}

fn register_synth_leg(ctx: &Ctx<'_>, ci: usize, auth: Authority, eff_yr: Option<i16>, index_name: bool, env: &mut Env<'_, '_, '_>) {
    let c = &ctx.cites[ci]; let scid = ClusterId(SYNTH_BIT | ci as u32);
    ctx.record_leg_cite(ci, ci as u32, scid, auth, false, env.rs);
    let raw_t = c.style.unwrap_or(c.span).slice(ctx.text).trim();
    let (stripped, clean) = (strip_leg_title(raw_t), normalize_ref_name(raw_t));
    let mode = if index_name && stripped.len() >= 4 && stripped.contains(' ') && !is_pure_generic_leg_name(stripped) { LegIdxMode::SynthNamed } else { LegIdxMode::SynthGeneric };
    index_leg_names_and_noun(if index_name { stripped } else { clean }, NameSlot { head_cite: ci as u32, cluster_id: scid, authority: auth }, eff_yr, c.full_span.end, None, mode, env);
    if let Some(es) = c.explicit_short { register_explicit_short(ctx, ci, es.slice(ctx.text), (ci as u32, scid, auth), env); }
}

// Stage 3c Entrypoint & Reading Order

/// Resolve all non-full citations in one reading-order pass and propagate `cluster_id`.
pub(crate) fn resolve_all(scan: &DocScan<'_>, options: &Options, linking: &Linking, explicit_notes: Option<&[NoteRange]>, sc: &mut super::Scratch) {
    let (notes, parts, history, quote_map) = (explicit_notes.unwrap_or(&sc.inferred_notes), sc.parts.as_slice(), sc.ref_scratch.history.as_slice(), &sc.quote_map);
    let (cites, parens, pins, pin_ranges, pin_buf) = (sc.parsed.cites.as_slice(), sc.parsed.parens.as_slice(), sc.norm_pins.as_slice(), sc.tmp_pin_ranges.as_slice(), sc.pin_buf.as_str());
    let (clusters, cluster_members, cluster_leg_info, key_buf) = (sc.clusters.as_slice(), sc.cluster_members.as_slice(), sc.cluster_scratch.cluster_leg_info.as_slice(), sc.key_buf.as_str());
    let (meta, fold_arena, rs) = (sc.meta.as_mut_slice(), &mut sc.fold_arena, &mut sc.resolve_scratch);
    rs.clear();
    let n = cites.len();
    rs.results.resize(n, ResolutionSlot { antecedent: None, source_part: None, target_part: None, reason: "unresolved" });
    rs.cite_own_part.resize(n, None);
    if n == 0 || !options.resolve { return; }
    let reg = registry::registry();
    if options.jurisdiction_priority.is_empty() { rs.inferred_doc_jur = infer_doc_jur_from_meta(scan.text, cites, meta); }
    rs.cluster_indexed_hash.resize(clusters.len(), 0); rs.cluster_head_noun.resize(clusters.len(), 0);
    if linking.locators && !options.extents.is_empty() { for (ei, ext) in options.extents.iter().enumerate() { rs.extent_map.insert(fold_word_hash(&ext.key), ei); } }
    let has_extents = linking.locators && (!rs.extent_map.is_empty() || crate::extents::any_registered());
    let ctx = Ctx { scan, text: scan.text, opts: options, linking, notes, parts, history, quote_map, cites, parens, pins, pin_ranges, pin_buf, clusters, cluster_members, cluster_leg_info, key_buf, reg, has_extents };
    let mut env = Env { meta, fold: fold_arena, rs };
    index_notes_and_parts(&ctx, &mut env);
    let has_anchors = build_reading_order(&ctx, env.meta, env.rs);
    // R4(a): pre-register footnote explicit short forms keyed by logical `note_rank`.
    for step in 0..env.rs.order.len() {
        let ci = env.rs.order[step] as usize; let m = env.meta[ci];
        if m.dropped || m.in_caption || m.form != Form::Full { continue; }
        let (Some(_), Some(cid), Some(es)) = (m.note_idx, m.cluster_id, ctx.explicit_short_of(env.meta, ci)) else { continue };
        register_explicit_short(&ctx, ci, es.slice(ctx.text), (clusters[cid.0 as usize].head_cite, cid, m.authority), &mut env);
    }
    let (confirmed_drift, mut ds) = (detect_confirmed_note_drift(&ctx, &mut env), DocState::default());
    for step in 0..env.rs.order.len() {
        let ci = env.rs.order[step] as usize; let m = env.meta[ci];
        if m.in_caption { continue; }
        if m.in_authority_list { if m.form == Form::Full { index_full_authority(&ctx, ci, &mut env); } continue; }
        if m.form == Form::Full { handle_full_citation(&ctx, ci, &mut env, &mut ds); ds.bump_paren(&ctx, ci); continue; }
        let res = match m.form { Form::Ibid => resolve_ibid(&ctx, ci, &ds, &mut env), Form::Supra => resolve_supra(&ctx, ci, confirmed_drift, &mut env), Form::Short => resolve_short_reporter(&ctx, ci, &mut env), Form::Reference => resolve_reference(&ctx, ci, &mut env), Form::Full | Form::Unknown => (None, None, "skipped") };
        commit_resolved(&ctx, ci, res, &mut env, &mut ds); ds.bump_paren(&ctx, ci);
    }
    run_post_pass(&ctx, has_anchors, &mut env);
}

fn index_notes_and_parts(ctx: &Ctx<'_>, env: &mut Env<'_, '_, '_>) {
    let (meta, fold, rs, nc) = (&*env.meta, &mut *env.fold, &mut *env.rs, ctx.notes.len());
    if rs.note_cites.len() < nc { rs.note_cites.resize_with(nc, Vec::new); }
    if rs.note_parts.len() < nc { rs.note_parts.resize_with(nc, Vec::new); }
    rs.used_notes = nc; rs.note_non_ref_parts.resize(nc, 0); rs.last_auth_by_note.resize(nc, None);
    rs.note_unique_auth.resize(nc, None); rs.note_unique_leg.resize(nc, None); rs.part_unique_leg.resize(ctx.parts.len(), None);
    rs.prev_note_of.resize(nc, None); rs.note_rank.resize(nc, 0); rs.is_history_target.resize(ctx.cites.len(), false);
    for e in ctx.history { if (e.to as usize) < ctx.cites.len() { rs.is_history_target[e.to as usize] = true; } }
    if nc > 0 {
        rs.note_ord.clear(); rs.note_ord.extend(0..nc);
        rs.note_ord.sort_by_key(|&ni| (ctx.notes[ni].sequence, ctx.notes[ni].number, ctx.notes[ni].start));
        for (rank, &ni) in rs.note_ord.iter().enumerate() { rs.note_rank[ni] = rank as u32; }
        let caller = ctx.opts.notes.is_some();
        for w in rs.note_ord.windows(2) {
            if ctx.notes[w[0]].sequence == ctx.notes[w[1]].sequence && (caller || ctx.notes[w[1]].number == u32::MAX || ctx.notes[w[0]].number.saturating_add(1) == ctx.notes[w[1]].number) { rs.prev_note_of[w[1]] = Some(w[0] as u32); }
        }
    }
    for (ni, note) in ctx.notes.iter().enumerate().filter(|(_, n)| n.number != u32::MAX) {
        rs.note_num_seq.insert((note.number, note.sequence), ni as u32);
        rs.note_num_any.entry(note.number).and_modify(|s| *s = None).or_insert(Some(ni as u32));
    }
    let skip_prose = ctx.opts.resolution_tier != Tier::Safest;
    for (pi, p) in ctx.parts.iter().enumerate() {
        let ni = p.note_idx as usize;
        if ni < nc { rs.note_parts[ni].push(pi as u32); if !p.is_reference_only && !p.is_host_container && !(skip_prose && p.is_prose_only) { rs.note_non_ref_parts[ni] = rs.note_non_ref_parts[ni].saturating_add(1); } }
        if let Some(es) = p.explicit_short.filter(|es| !ctx.quote_map.contains(es.start)) {
            let c = normalize_ref_name(es.slice(ctx.text));
            if c.len() >= 2 && !is_generic_procedural_alias(c) {
                rs.part_alias_map.entry_vec(fold.fold_words(c).hash).push((pi as u32, p.note_idx, if ctx.opts.early_references { 0 } else { p.span.end }));
            }
        }
    }
    for (ci, m) in meta.iter().enumerate().filter(|(_, m)| !m.dropped) {
        let Some(nu) = m.note_idx.map(|ni| ni as usize).filter(|&nu| nu < nc) else { continue };
        rs.note_cites[nu].push(ci as u32);
        let (cs, np) = (ctx.cites[ci].span.start, &rs.note_parts[nu]);
        if let Some(&pi) = np.get(np.partition_point(|&pi| ctx.parts[pi as usize].span.end <= cs)).filter(|&&pi| { let sp = ctx.parts[pi as usize].span; sp.start <= cs && cs < sp.end }) { rs.cite_own_part[ci] = Some(pi); }
    }
}
fn build_reading_order(ctx: &Ctx<'_>, meta: &[CiteMeta], rs: &mut ResolveScratch) -> bool {
    let n = ctx.cites.len(); rs.order.reserve(n);
    for (i, m) in meta.iter().enumerate().take(n) { if !m.dropped { rs.order.push(i as u32); } }
    let has_anchors = ctx.notes.iter().any(|nt| nt.anchor.is_some());
    if has_anchors {
        rs.order.sort_by_key(|&ci| (meta[ci as usize].note_idx.and_then(|ni| ctx.notes.get(ni as usize)).and_then(|nt| nt.anchor).unwrap_or(ctx.cites[ci as usize].span.start as usize), meta[ci as usize].note_idx.is_some(), ctx.cites[ci as usize].span.start));
    } else if !ctx.notes.is_empty() {
        for (ni, nt) in ctx.notes.iter().enumerate().filter(|(_, nt)| nt.number != u32::MAX && nt.sequence != u32::MAX) { rs.unanchored_prefix.push((nt.end as u32, rs.note_rank[ni] + 1)); }
        rs.unanchored_prefix.sort_unstable_by_key(|&(e, _)| e);
        let mut max_r = 0u32;
        for e in &mut rs.unanchored_prefix { if e.1 > max_r { max_r = e.1; } else { e.1 = max_r; } }
        let (nr, pref) = (&rs.note_rank, &rs.unanchored_prefix);
        rs.order.sort_by_key(|&ci| match meta[ci as usize].note_idx {
            None => { let s = ctx.cites[ci as usize].span.start; let idx = pref.partition_point(|&(ne, _)| ne <= s); (if idx == 0 { 0 } else { pref[idx - 1].1 }, 1u8, s) }
            Some(ni) => (nr[ni as usize] + 1, 0u8, ctx.cites[ci as usize].span.start),
        });
    }
    rs.order_pos.resize(n, u32::MAX);
    for (step, &ci) in rs.order.iter().enumerate() { rs.order_pos[ci as usize] = step as u32; }
    has_anchors
}
fn handle_full_citation(ctx: &Ctx<'_>, ci: usize, env: &mut Env<'_, '_, '_>, ds: &mut DocState) {
    let (c, m) = (ctx.cites[ci], env.meta[ci]);
    if ctx.has_record(ci) { ds.clear_scope(&m, env.rs); return; }
    let head = ctx.head(env.meta, ci as u32);
    index_full_authority(ctx, ci, env);
    let is_sub = ctx.is_subordinate(ci, &m, ds, env.rs);
    if m.note_idx.is_none() && !m.in_quote && (env.rs.is_history_target[ci] || is_sub) {
        ds.last_end = ds.last_end.max(c.full_span.end + u32::from(is_sub && ctx.text.as_bytes().get(c.full_span.end as usize) == Some(&b')')));
    } else { ds.update_auth(ctx, ci, head, true, None, env); }
    if let Some(ni) = m.note_idx {
        let emb = ctx.embedded_part(env.rs, ci);
        let in_sib = env.rs.cite_own_part[ci].is_some_and(|pi| ctx.parts[pi as usize].first_cite.is_some_and(|fc| fc != ci as u32 && !env.meta[fc as usize].dropped && (ctx.cites[fc as usize].style.is_some_and(|st| st.start <= c.span.start && c.span.end <= st.end) || (c.span.end <= ctx.cites[fc as usize].span.start && m.authority.is_legislation() && !env.meta[fc as usize].authority.is_legislation()))));
        if !env.rs.is_history_target[ci] && !is_sub && !in_sib { env.rs.record_note_auth(ni, emb.map_or(NoteTarget::Auth(head), NoteTarget::Part)); }
        if m.authority.is_legislation() && emb.is_none() && !is_sub && !in_sib { env.rs.record_note_leg(ni, env.rs.cite_own_part[ci], head, c.full_span.end); }
    }
}
fn commit_resolved(ctx: &Ctx<'_>, ci: usize, res: Res, env: &mut Env<'_, '_, '_>, ds: &mut DocState) {
    let ((c, m), (mut ant_raw, tp_raw, reason)) = ((ctx.cites[ci], env.meta[ci]), res);
    if let (Form::Reference, Some(t)) = (m.form, ant_raw) {
        if env.meta[t as usize].authority == Authority::Case {
            let (pages, np) = collect_pin_pages(ctx.pins_of(ci));
            if np > 0 {
                let fits_span = |tgt: u32, max_off: u32| -> bool {
                    let mut ok = false;
                    ctx.for_each_member(tgt, env.meta, |mi| {
                        if env.meta[mi as usize].format == Some(Format::Reporter) {
                            if let CiteKind::Case(CaseCite::Reporter { page, .. }) = ctx.cites[mi as usize].kind {
                                let ps = page.slice(ctx.text);
                                if !ps.contains('-') { if let Some(fpg) = NormalizedPin::leading_u32(ps) { if pages_in_range(&pages[..np], fpg, true, max_off) { ok = true; } } }
                            }
                        }
                    });
                    ok
                };
                if !fits_span(t, 50) {
                    let t_cid = env.meta[t as usize].cluster_id;
                    let mut sib = (!ctx.history.is_empty()).then(|| t_cid.and_then(|tc| UniquePicker::pick_unique(ctx.history.iter().filter_map(|e| {
                        if (e.to as usize) >= env.meta.len() || (e.from as usize) >= env.meta.len() { return None; }
                        let o = if env.meta[e.to as usize].cluster_id == Some(tc) { e.from } else if env.meta[e.from as usize].cluster_id == Some(tc) { e.to } else { return None };
                        (!env.meta[o as usize].dropped && env.meta[o as usize].cluster_id != Some(tc) && env.meta[o as usize].authority == Authority::Case && fits_span(o, 30)).then_some(ctx.head(env.meta, o))
                    })))).flatten();
                    if sib.is_none() {
                        let cn = normalize_ref_name(ctx.raw_name(ci));
                        if cn.len() >= 4 {
                            let fk = env.fold.fold_words(cn);
                            if let Some(sl) = env.rs.name_map.get(&fk.hash) {
                                sib = UniqueByKey::pick_unique(sl.iter().filter(|s| s.authority == Authority::Case && Some(s.cluster_id) != t_cid && fits_span(s.head_cite, 30)).map(|s| (s.head_cite, s.cluster_id)));
                            }
                            if sib.is_none() && cn.len() >= 8 {
                                let mut cand_rep: Option<(u32, Option<i16>, u32, bool)> = None;
                                let mut conflict = false;
                                let t_rep = env.meta[t as usize].reporter_row;
                                let rep_page_of = |idx: u32| -> Option<u32> {
                                    match ctx.cites[idx as usize].kind {
                                        CiteKind::Case(CaseCite::Reporter { page, .. }) => NormalizedPin::leading_u32(page.slice(ctx.text)),
                                        _ => None,
                                    }
                                };
                                for j in 0..ctx.cites.len() as u32 {
                                    let jm = env.meta[j as usize];
                                    if jm.dropped || jm.form != Form::Full || jm.authority != Authority::Case || jm.cluster_id == t_cid { continue; }
                                    let jst = ctx.cites[j as usize].style.map_or("", |sp| sp.slice(ctx.text));
                                    if !contains_ascii_ci(jst, cn.as_bytes()) || !fits_span(j, 30) { continue; }
                                    let (jy, jp, same_r) = (jm.year_num, rep_page_of(j), t_rep.is_some() && jm.reporter_row == t_rep);
                                    let h = ctx.head(env.meta, j);
                                    match cand_rep {
                                        None => cand_rep = Some((h, jy, jp.unwrap_or(0), same_r)),
                                        Some((ph, _, _, psr)) if ph == h => { if same_r && !psr { cand_rep = Some((h, jy, jp.unwrap_or(0), true)); } }
                                        Some((_, py, pp, psr)) if py == jy && pp == jp.unwrap_or(0) => { if same_r && !psr { cand_rep = Some((h, jy, jp.unwrap_or(0), true)); } }
                                        _ => { conflict = true; break; }
                                    }
                                }
                                if !conflict { sib = cand_rep.map(|(h, _, _, _)| h); }
                            }
                        }
                    }
                    if let Some(sh) = sib { ant_raw = Some(sh); }
                }
            }
        }
    }
    let ant = ant_raw.filter(|&t| (!ctx.has_extents || pinpoints_within_extent(ctx, t, ci, env.meta, env.rs)) && locator_fits_authority(ctx, ci, &m, t, reason, env.meta));
    let rpart = (ant_raw.is_none() || ant.is_some()).then_some(tp_raw).flatten().or_else(|| ant.and_then(|a| env.rs.cite_own_part[a as usize]));
    env.rs.results[ci] = ResolutionSlot { antecedent: ant, source_part: rpart, target_part: rpart, reason: if ant.is_some() || rpart.is_some() || matches!(reason, "ibid_after_unresolved" | "short_ambiguous") { reason } else { "unresolved" } };
    let is_sub = ctx.is_subordinate(ci, &m, ds, env.rs);
    if let Some(ti) = ant {
        let (cid, t_auth) = (env.meta[ti as usize].cluster_id, env.meta[ti as usize].authority);
        propagate_cluster_auth(env.meta, ci, ti, !matches!(m.form, Form::Ibid | Form::Supra));
        let head = cid.map_or(ti, |id| ctx.clusters[id.0 as usize].head_cite);
        let is_named_leg = matches!(c.kind, CiteKind::Ref(RefCite::PreOfNamed { .. } | RefCite::DefinedInstrument { .. } | RefCite::BareAct) | CiteKind::Leg(_));
        // R4(b): persist explicit_short defined on a resolved reference citation.
        if let (Some(es), Some(cl_id)) = (c.explicit_short, cid) { register_explicit_short(ctx, ci, es.slice(ctx.text), (head, cl_id, t_auth), env); }
        if let (true, Some(cl_id)) = (t_auth.is_legislation(), cid) {
            if is_named_leg {
                ctx.record_leg_cite(ci, head, cl_id, t_auth, false, env.rs);
                let ref_nid = head_leg_noun_id(strip_leg_title(c.style.unwrap_or(c.span).slice(ctx.text))).map(|(id, _)| id);
                // R2: acronym-only DefinedInstrument must NOT bump h_title's leg_noun_map entry.
                if !(matches!(c.kind, CiteKind::Ref(RefCite::DefinedInstrument { .. })) && ref_nid.is_none()) {
                    let cached = if !is_synth(cl_id) && ctx.cluster_leg_info.get(cl_id.0 as usize).is_some_and(|i| !i.is_amendment) { env.rs.cluster_head_noun.get(cl_id.0 as usize).copied().unwrap_or(0) } else { 0 };
                    if let Some(h) = (cached != 0).then_some(cached).or_else(|| head_leg_noun_id(strip_leg_title(ctx.title(env.meta, head as usize))).map(|(id, _)| id)) { env.rs.bump_leg_noun_end(h, cl_id, c.full_span.end); }
                }
                if let Some(rid) = ref_nid { env.rs.bump_leg_noun_end(rid, cl_id, c.full_span.end); }
            } else if matches!(c.kind, CiteKind::Ref(RefCite::BareProvision)) {
                for pin in ctx.pins_of(ci) { if let Some(tr) = provision_root_key(pin, ctx.pin_buf).and_then(|(k, rh, _, _)| env.rs.root_owners.get_mut(&(k, rh))).filter(|tr| tr.latest_cid == cl_id) { tr.latest_byte = tr.latest_byte.max(c.full_span.end); } }
            }
        }
        let inline_leg = m.note_idx.is_some_and(|ni| matches!(c.kind, CiteKind::Ref(RefCite::PreOfNamed { .. } | RefCite::BareAct)) && matches!(env.rs.last_auth_by_note[ni as usize], Some(NoteTarget::Auth(ph)) if env.meta[ph as usize].authority == Authority::Case) && { let pre = ctx.win_pre(c.span.start as usize, 28); !pre.contains(';') && !pre.contains(". ") });
        let emb = m.note_idx.and_then(|_| ctx.embedded_part(env.rs, ci));
        let passive = is_sub || matches!(c.kind, CiteKind::Ref(RefCite::BareLocator | RefCite::BareProvision)) || (matches!(c.kind, CiteKind::Ref(RefCite::DefinedInstrument { .. })) && c.pins_len == 0) || inline_leg;
        if !passive { ds.update_auth(ctx, ci, head, false, Some(emb.map_or(NoteTarget::Auth(head), NoteTarget::Part)), env); }
        else if let (Some(ni), Some(pi)) = (m.note_idx, emb) { if !is_sub { env.rs.record_note_auth(ni, NoteTarget::Part(pi)); } }
        if let Some(ni) = m.note_idx { if t_auth.is_legislation() && is_named_leg && emb.is_none() && !is_sub { env.rs.record_note_leg(ni, env.rs.cite_own_part[ci], head, c.full_span.end); } }
    } else if let Some(pi) = rpart { if let Some(ni) = m.note_idx { if !is_sub { env.rs.record_note_auth(ni, NoteTarget::Part(pi)); } } }
    else {
        let push_early = match c.kind {
            CiteKind::Ref(RefCite::PreOfNamed { authority }) => {
                if authority.is_legislation() { register_synth_leg(ctx, ci, authority, m.year_num, true, env); true }
                else { m.note_idx.is_none() || ctx.opts.early_references }
            }
            CiteKind::Leg(_) if m.cluster_id.is_some() => { env.meta[ci].form = Form::Full; false }
            CiteKind::Ref(RefCite::BareAct) => {
                let clean = normalize_ref_name(ctx.raw_name(ci));
                let (eff_yr, cn) = (extract_year(m.year_num, clean), head_leg_noun_id(clean).map(|(_, s)| s));
                if eff_yr.is_some() || cn.is_some_and(is_foundational) {
                    register_synth_leg(ctx, ci, match cn { Some("constitution" | "charter") => Authority::Constitution, Some("convention" | "covenant" | "treaty" | "protocol") => Authority::Treaty, _ => m.authority }, eff_yr, false, env);
                }
                true
            }
            CiteKind::Ref(RefCite::DefinedInstrument { .. } | RefCite::CaseName) => m.note_idx.is_none() || ctx.opts.early_references,
            _ if matches!(m.form, Form::Supra | Form::Ibid | Form::Short | Form::Unknown) && !is_sub => {
                ds.clear_scope(&m, env.rs);
                ctx.opts.early_references && m.form == Form::Supra
            }
            _ => false,
        };
        if push_early { env.rs.early_ref_cites.push(ci as u32); }
    }
}

fn run_post_pass(ctx: &Ctx<'_>, has_anchors: bool, env: &mut Env<'_, '_, '_>) {
    for ei in 0..env.rs.early_ref_cites.len() {
        let ci = env.rs.early_ref_cites[ei] as usize;
        if env.rs.results[ci].antecedent.is_some() || env.meta[ci].dropped { continue; }
        let ((c, m), name_raw) = ((ctx.cites[ci], env.meta[ci]), ctx.raw_name(ci));
        let clean = normalize_ref_name(name_raw);
        if clean.len() < 2 { continue; }
        let is_gen = is_pure_generic_leg_name(clean);
        let allow_endnote = !has_anchors && !ctx.notes.is_empty() && m.note_idx.is_none();
        if (allow_endnote || ctx.opts.early_references) && !is_gen {
            let wl = match c.kind {
                CiteKind::Ref(RefCite::CaseName) => Some(false),
                CiteKind::Ref(RefCite::PreOfNamed { authority } | RefCite::DefinedInstrument { authority }) => leg_filter_of(authority),
                _ => None,
            };
            let reason = if allow_endnote { "endnote_unique_match" } else { "early_reference" };
            if let Some(hit) = lookup_unique_endnote_authority(name_raw, wl, allow_endnote, env).filter(|&h| locator_fits_authority(ctx, ci, &m, h, reason, env.meta)) {
                if allow_endnote { env.rs.results[ci].antecedent = Some(hit); env.rs.results[ci].reason = reason; }
                propagate_cluster_auth(env.meta, ci, hit, true);
                continue;
            }
        }
        if m.cluster_id.is_none() && (m.authority.is_legislation() || matches!(c.kind, CiteKind::Ref(RefCite::BareAct))) && matches!(c.kind, CiteKind::Ref(RefCite::PreOfNamed { .. } | RefCite::BareAct)) {
            let mut tcid = if is_gen {
                head_leg_noun_id(clean).and_then(|(nid, cn)| {
                    let (yr, list) = (extract_year(m.year_num, clean), &env.rs.leg_noun_map[nid as usize]);
                    let yr_ok = |cy: Option<i16>| yr.is_none() || cy.is_none() || yr == cy;
                    UniquePicker::pick_unique(list.iter().filter(|&&(_, cid, cy, _)| !is_synth(cid) && yr_ok(cy)).map(|&(_, cid, _, _)| cid)).or_else(|| {
                        (cn == "constitution").then(|| UniquePicker::pick_unique(list.iter().filter(|&&(h, cid, cy, _)| !is_synth(cid) && yr_ok(cy) && !is_pure_generic_leg_name(normalize_ref_name(ctx.title(env.meta, h as usize).trim()))).map(|&(_, cid, _, _)| cid))).flatten()
                    })
                })
            } else { lookup_by_name_strict(ctx, strip_leg_title(name_raw), u32::MAX, None, Some(true), env).and_then(|h| env.meta[h as usize].cluster_id) };
            if tcid.is_none() && matches!(c.kind, CiteKind::Ref(RefCite::PreOfNamed { .. })) {
                let (cfk, jopt) = leg_title_hashes(env.fold, strip_leg_title(name_raw));
                tcid = env.rs.name_map.get(&jopt.map_or(cfk.hash, |jf| jf.hash)).and_then(|sl| UniquePicker::pick_unique(sl.iter().filter(|s| s.authority.is_legislation() && !is_synth(s.cluster_id)).map(|s| s.cluster_id)));
            }
            if let Some(cid) = tcid.filter(|&cid| !is_synth(cid)) { env.meta[ci].cluster_id = Some(cid); }
        }
    }
}

// Full-Citation Indexing

fn index_full_authority(ctx: &Ctx<'_>, ci: usize, env: &mut Env<'_, '_, '_>) {
    let (c, m) = (ctx.cites[ci], env.meta[ci]);
    let Some(cid) = m.cluster_id else { return };
    let (cid_u, head) = (cid.0 as usize, ctx.clusters[cid.0 as usize].head_cite);
    if let CiteKind::Case(CaseCite::Reporter { volume: Some(vol), reporter, .. }) = c.kind {
        let vh = fold_word_hash(vol.slice(ctx.text));
        for h in reporter_hashes(ctx.reg, reporter.slice(ctx.text), &m, true).into_iter().flatten() {
            let v = env.rs.short_rep_map.entry_vec((h, vh));
            if !v.iter().any(|&prev| env.meta[prev as usize].cluster_id == Some(cid)) { v.push(ci as u32); }
        }
    }
    let th = ctx.note_style(env.meta, ci).map_or(1u64, |sp| fnv1a64(sp.slice(ctx.text).trim().as_bytes()).max(2));
    if ci != head as usize && cid_u < env.rs.cluster_indexed_hash.len() && env.rs.cluster_indexed_hash[cid_u] == th && ctx.explicit_short_of(env.meta, ci).is_none() {
        if m.authority.is_legislation() {
            ctx.record_leg_cite(ci, head, cid, m.authority, m.in_quote, env.rs);
            if let Some(&cn_id) = env.rs.cluster_head_noun.get(cid_u) { env.rs.bump_leg_noun_end(cn_id, cid, c.full_span.end); }
        }
        return;
    }
    if cid_u < env.rs.cluster_indexed_hash.len() && (env.rs.cluster_indexed_hash[cid_u] == 0 || (env.rs.cluster_indexed_hash[cid_u] == 1 && th > 1)) { env.rs.cluster_indexed_hash[cid_u] = th; }
    if let Some(es) = ctx.explicit_short_of(env.meta, ci) { register_explicit_short(ctx, ci, es.slice(ctx.text), (head, cid, m.authority), env); }
    if m.authority.is_legislation() { index_full_legislation(ctx, ci, head, cid, env); }
    index_full_case_or_secondary(ctx, ci, head, cid, env);
}

fn index_full_legislation(ctx: &Ctx<'_>, ci: usize, head: u32, cid: ClusterId, env: &mut Env<'_, '_, '_>) {
    let ((c, m), (after, nr)) = ((ctx.cites[ci], env.meta[ci]), (env.rs.order_of(ci), env.rs.note_rank_of(env.meta[ci].note_idx).unwrap_or(NO_NOTE_RANK)));
    ctx.record_leg_cite(ci, head, cid, m.authority, m.in_quote, env.rs);
    let raw_t = ctx.title(env.meta, ci).trim(); let stripped = strip_leg_title(raw_t);
    if stripped.len() < 3 { return; }
    let (no_art, slot) = (without_article(raw_t).trim(), NameSlot { head_cite: head, cluster_id: cid, authority: m.authority });
    let cli = (!is_synth(cid) && ci == head as usize).then(|| ctx.cluster_leg_info.get(cid.0 as usize)).flatten();
    let year_first = no_art.len() >= 6 && is_year_bytes(&no_art.as_bytes()[..4]) && no_art.as_bytes()[4].is_ascii_whitespace();
    if norm::is_year_first_generic_code(raw_t, stripped) {
        env.add_name_folded(no_art, slot);
    } else {
        if year_first { env.add_name_folded(no_art, slot); }
        let fk = env.fold.fold_words(stripped);
        let (mut rep, mut nrep) = ([(0u32, ClusterId(0)); 8], 0usize);
        if let Some(slots) = env.rs.name_map.get_mut(&fk.hash) {
            for s in slots.iter_mut().filter(|s| is_synth(s.cluster_id) && s.authority.is_legislation()) { if nrep < 8 { rep[nrep] = (s.head_cite, s.cluster_id); nrep += 1; } *s = slot; }
        }
        for &(sci, scid) in &rep[..nrep] { unify_synthetic_cluster(sci, scid, head, cid, m.authority, env); }
        let stem = fold_leg_singular_words(env.fold, stripped);
        if stem.hash != fk.hash && stem.len >= 4 { env.rs.add_name(stem.hash, slot); }
        index_leg_names_and_noun(stripped, slot, m.year_num, c.full_span.end, cli, LegIdxMode::Full, env);
    }
    let base_acr = AliasSlot { head_cite: head, cluster_id: cid, authority: m.authority, explicit: false, after_order: after, note_rank: nr };
    if !cli.map_or_else(|| is_amendment_text(raw_t), |i| i.is_amendment) { for_each_paren_leg_acronym(raw_t, c.full_span.slice(ctx.text), stripped, |inner| env.rs.add_alias(fold_word_hash(inner), base_acr)); }
    for_each_leg_acronyms(stripped, strip_leg_org_prefix(stripped), true, true, |acr| env.rs.add_alias(fold_word_hash(acr), base_acr));
    if let Some((pfx, lw)) = stripped.rsplit_once(char::is_whitespace).filter(|(_, lw)| canonical_leg_noun(lw).is_some()) {
        let (mut pbuf, mut comb) = ([0u8; 16], StackBuf::<32>::new()); let plen = acronym_into(pfx, &mut pbuf);
        if (2..=6).contains(&plen) && comb.push_bytes(&pbuf[..plen]) && comb.push_tok(lw) { if let Some(s) = comb.as_str() { let fk = env.fold.fold_words(s); env.rs.add_alias(fk.hash, base_acr); } }
    }
    let line = ctx.win_post(c.full_span.end as usize, 80).split(['\n', '.', ';']).next().unwrap_or("").trim_start();
    if !is_non_leg_wrapper_title(stripped) && !(line.starts_with('(') && contains_any_ascii_ci(line, &[b"rules", b"regulations", b" order"])) {
        let nid = cli.map_or_else(|| head_leg_noun_id(stripped).map_or(0, |(id, _)| id), |i| i.head_noun_id);
        if nid != 0 {
            if (cid.0 as usize) < env.rs.cluster_head_noun.len() { env.rs.cluster_head_noun[cid.0 as usize] = nid; }
            let doc_jur = ctx.doc_jur(env.rs);
            let unify_old = {
                let list = &mut env.rs.leg_noun_map[nid as usize];
                // R5: refuse unifying synthetic foundational noun onto a Full cite whose explicit_title_jur conflicts with doc_jur.
                if norm::is_foundational_leg_noun_id(nid) && list.len() == 1 && is_synth(list[0].1) && (list[0].2.is_none() || m.year_num.is_none() || list[0].2 == m.year_num) && !title_is_foreign_for_doc(raw_t, doc_jur) {
                    let old = (list[0].0, list[0].1); list[0] = (head, cid, m.year_num.or(list[0].2), list[0].3.max(c.full_span.end)); Some(old)
                } else if let Some(s) = list.iter_mut().find(|s| s.1 == cid) { s.3 = s.3.max(c.full_span.end); None } else { list.push((head, cid, m.year_num, c.full_span.end)); None }
            };
            if let Some((oh, ocid)) = unify_old { unify_synthetic_cluster(oh, ocid, head, cid, m.authority, env); }
        }
    }
}
fn index_full_case_or_secondary(ctx: &Ctx<'_>, ci: usize, head: u32, cid: ClusterId, env: &mut Env<'_, '_, '_>) {
    let m = env.meta[ci];
    let Some(st) = ctx.note_style(env.meta, ci) else { return };
    let (style_s, slot) = (st.slice(ctx.text).trim(), NameSlot { head_cite: head, cluster_id: cid, authority: m.authority });
    let norm_full = normalize_ref_name(style_s);
    if norm_full.len() >= 2 { env.add_name_folded(norm_full, slot); }
    if m.authority == Authority::Case {
        if let Some((pl, df)) = extract_party_slices(style_s) {
            for party in [pl, df] {
                let clean = normalize_ref_name(clean_party_ref(party));
                if clean.len() < 3 || is_generic_or_institutional_party(clean) { continue; }
                env.add_name_folded(clean, slot);
                let (mut wc, mut w1, mut w2, mut wl) = (0usize, "", "", "");
                for w in clean.split_whitespace() { if wc == 0 { w1 = w; } else if wc == 1 { w2 = w; } wl = w; wc += 1; }
                if w1.len() >= 4 && !is_generic_or_institutional_party(w1) { env.rs.add_name(fold_word_hash(w1), slot); }
                if (2..=3).contains(&wc) && wl.len() >= 4 && starts_upper(wl) && !is_generic_or_institutional_party(wl) && !is_non_surname_org_word(wl) && !is_non_given_name_first_word(w1) { env.rs.add_name(fold_word_hash(wl), slot); }
                if wc >= 4 {
                    let end = (w2.as_ptr() as usize + w2.len()).saturating_sub(clean.as_ptr() as usize);
                    if (5..=clean.len()).contains(&end) && !is_generic_or_institutional_party(&clean[..end]) { env.add_name_folded(&clean[..end], slot); }
                }
            }
        } else if let Some(rest) = strip_prefix_ascii_ci(style_s, "re ").or_else(|| strip_prefix_ascii_ci(style_s, "in re ")).or_else(|| strip_suffix_ascii_ci(style_s, "(re)")).or_else(|| strip_suffix_ascii_ci(style_s, "(in re)")) {
            let clean = normalize_ref_name(clean_party_ref(rest));
            if clean.len() >= 3 && !is_generic_or_institutional_party(clean) { env.add_name_folded(clean, slot); }
        }
        return;
    }
    if !matches!(m.authority, Authority::Journal | Authority::Book | Authority::BookChapter | Authority::GovernmentDocument | Authority::ParliamentaryPaper) { return; }
    let Some((a_raw, t_raw)) = style_s.split_once(',') else {
        let mut it = style_s.split_whitespace();
        if let (Some(w1), Some(w2), Some(w3)) = (it.next(), it.next(), it.next()) {
            let w3c = w3.trim_end_matches(|ch: char| !ch.is_ascii_alphanumeric());
            if w1.len() >= 3 && w1.as_bytes()[0].is_ascii_uppercase() && (w2.eq_ignore_ascii_case("and") || w2 == "&") && w3c.len() >= 3 && w3c.as_bytes()[0].is_ascii_uppercase() {
                let mut pb = StackBuf::<64>::new();
                if pb.push_pair(w1, " and ", w3c, "") { if let Some(s) = pb.as_str() { env.add_name_folded(s, slot); } }
            }
        }
        if let Some(pre_on) = find_ascii_ci(style_s, b" on ").map(|p| normalize_ref_name(&style_s[..p])).filter(|s| s.len() >= 6 && s.contains(' ')) { env.add_name_folded(pre_on, slot); }
        return;
    };
    let a_clean = normalize_ref_name(strip_author_role_suffix(a_raw));
    let sep = [" and ", " & ", "&"].into_iter().find(|&s| a_clean.contains(s));
    if sep.is_none() { if let Some(sn) = author_surname(a_clean) { env.rs.add_name(fold_word_hash(sn), slot); } }
    if a_clean.len() >= 3 { env.add_name_folded(a_clean, slot); }
    if let Some(sep) = sep {
        let (mut jb, mut cb, mut nsn) = (StackBuf::<96>::new(), StackBuf::<96>::new(), 0usize);
        for sn in a_clean.split(sep).filter_map(author_surname) {
            if !jb.push_sep(if nsn > 0 { b" and " } else { b"" }, sn.as_bytes()) { break; }
            let _ = cb.push_tok(sn);
            nsn += 1;
        }
        if nsn >= 2 {
            if let Some(s) = jb.as_str() { env.add_name_folded(s, slot); }
            if let Some(s) = cb.as_str() { env.add_name_folded(s, slot); }
        }
    }
    let tc = normalize_ref_name(t_raw);
    if tc.len() >= 10 && tc.contains(' ') {
        env.add_name_folded(tc, slot);
        if let Some(pcc) = tc.split_once(':').map(|(pc, _)| normalize_ref_name(pc)).filter(|s| s.len() >= 10 && s.contains(' ')) { env.add_name_folded(pcc, slot); }
    }
}

fn record_provision_roots(ctx: &Ctx<'_>, ci: usize, head: u32, cid: ClusterId, byte_end: u32, rs: &mut ResolveScratch) {
    let my_pins = ctx.pins_of(ci);
    if my_pins.is_empty() || ctx.is_amend_pre(ctx.cites[ci].full_span.start as usize) || contains_ascii_ci(ctx.cites[ci].full_span.slice(ctx.text), b"gazette ") { return; }
    for pin in my_pins {
        if pin.kind == PinpointKind::Article { rs.statute_uses_article.insert(cid); }
        let Some((k, rh, _, _)) = provision_root_key(pin, ctx.pin_buf) else { continue };
        rs.root_owners.entry((k, rh))
            .and_modify(|s| { if s.latest_cid == cid { s.latest_byte = s.latest_byte.max(byte_end); } else { s.doc_unique = None; s.prev_other_byte = s.latest_byte; s.latest_head = head; s.latest_cid = cid; s.latest_byte = byte_end; } })
            .or_insert(RootTrack { doc_unique: Some((head, cid)), latest_head: head, latest_cid: cid, latest_byte: byte_end, prev_other_byte: 0 });
    }
}

fn provision_root_key(pin: &NormalizedPin, pin_buf: &str) -> Option<(u8, u64, bool, bool)> {
    let ktag = match pin.kind { PinpointKind::Section | PinpointKind::Subsection => 1, PinpointKind::Article => 2, PinpointKind::Rule => 3, PinpointKind::Regulation => 4, PinpointKind::Order => 5, PinpointKind::Clause => 6, _ => return None };
    let loc = pin_buf.get(pin.locator_start as usize..pin.locator_start as usize + pin.locator_len as usize)?;
    let first = loc.split('-').next().unwrap_or(loc).trim();
    let root = first.find('(').map_or(first, |i| &first[..i]).trim();
    if root.is_empty() || !root.as_bytes()[0].is_ascii_digit() { return None; }
    let dist = root.contains('.') || root.bytes().any(|b| b.is_ascii_alphabetic());
    Some((ktag, fold_word_hash(root), dist, dist || pin.first_num.is_some_and(|n| n >= 25)))
}

// Ibid & Supra Resolvers

enum NoteTargetLookup { Target(NoteTarget), UncitedConflict, MultiOrUnresolved, Empty }

fn unique_note_target(ctx: &Ctx<'_>, u: usize, skip_prose: bool, meta: &[CiteMeta], rs: &ResolveScratch) -> NoteTargetLookup {
    let (mut upart, mut ucnt) = (None, 0usize);
    for &pi in &rs.note_parts[u] {
        let p = ctx.parts[pi as usize];
        if !p.is_reference_only && !p.is_host_container && !(skip_prose && p.is_prose_only) && !ctx.part_is_cited(meta, p) {
            ucnt += 1; if !p.is_prose_only { upart = Some(pi); }
        }
    }
    if ucnt > 0 {
        let other = rs.note_cites[u].iter().any(|&pci| !meta[pci as usize].dropped && rs.cite_own_part[pci as usize] != upart && !rs.cite_own_part[pci as usize].is_some_and(|hp| ctx.parts[hp as usize].is_host_container) && !(meta[pci as usize].form == Form::Ibid && upart.is_some_and(|up| ctx.cites[pci as usize].span.start >= ctx.parts[up as usize].span.start)));
        if ucnt == 1 && !other && rs.note_non_ref_parts[u] == 1 { if let Some(pi) = upart { return NoteTargetLookup::Target(NoteTarget::Part(pi)); } }
        return NoteTargetLookup::UncitedConflict;
    }
    if let Some(Some(uniq)) = rs.note_unique_auth[u] { return NoteTargetLookup::Target(uniq); }
    let mut pick = UniquePicker::Empty;
    for &pci in &rs.note_cites[u] {
        if meta[pci as usize].dropped || rs.is_history_target[pci as usize] || ctx.has_record(pci as usize) { continue; }
        let t = if meta[pci as usize].form == Form::Full { NoteTarget::Auth(ctx.head(meta, pci)) }
            else if let Some(a) = rs.results[pci as usize].antecedent { NoteTarget::Auth(ctx.head(meta, a)) }
            else if let Some(tp) = rs.results[pci as usize].target_part { NoteTarget::Part(tp) }
            else { return NoteTargetLookup::MultiOrUnresolved; };
        if !pick.push(t) { return NoteTargetLookup::MultiOrUnresolved; }
    }
    pick.finish().map_or(NoteTargetLookup::Empty, NoteTargetLookup::Target)
}

fn match_named_ibid_adj(ctx: &Ctx<'_>, raw: &str, c: &ParsedCite, ni: u32, env: &mut Env<'_, '_, '_>) -> Option<(Option<u32>, Option<u32>)> {
    let q = prepare_supra_query(raw, env.fold)?;
    let (u, prefer_host) = (ni as usize, is_in_host_position(ctx, c));
    let mut pp = [0u32; 16];
    let np = collect_note_parts(&env.rs.note_parts[u], &mut pp, |pi| ctx.parts[pi as usize].span.end <= c.span.start);
    if np > 0 { if let Some((pi, pc)) = match_name_in_note_parts(ctx, &q, &pp[..np], env.meta, env.fold, prefer_host) { return Some((pc, Some(pi))); } }
    if let Some(pu) = env.rs.prev_note_of[u].map(|p| p as usize) {
        if prefer_host {
            if let Some((pi, pc)) = match_name_in_note_parts(ctx, &q, &env.rs.note_parts[pu], env.meta, env.fold, true).filter(|&(pi, _)| ctx.parts[pi as usize].is_host_container) { return Some((pc, Some(pi))); }
        }
        if let Some((h, _, _)) = match_name_in_note(ctx, &q, pu, true, env) { return Some((Some(h), env.rs.cite_own_part[h as usize])); }
        if let Some((pi, pc)) = match_name_in_note_parts(ctx, &q, &env.rs.note_parts[pu], env.meta, env.fold, prefer_host) { return Some((pc, Some(pi))); }
    }
    None
}

fn resolve_ibid(ctx: &Ctx<'_>, ci: usize, ds: &DocState, env: &mut Env<'_, '_, '_>) -> Res {
    let ((c, m), (my_order, my_nr), safest) = ((ctx.cites[ci], env.meta[ci]), env.vis(ci), ctx.opts.resolution_tier == Tier::Safest);
    if !ctx.cites[ci].span.slice(ctx.text).ends_with('.') && !ctx.win_post(c.span.end as usize, 1).starts_with('.') {
        let post = ctx.win_post(c.span.end as usize, 64);
        if let Some(rest) = post.strip_prefix(' ') {
            let mut it = rest.split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ';' | '\n')).filter(|w| !w.is_empty());
            if let (Some(w1), Some(w2), Some(w3)) = (it.next(), it.next(), it.next()) {
                let w3c = w3.trim_end_matches(|ch: char| !ch.is_alphabetic());
                if w1.len() >= 3 && starts_upper(w1) && w3c.len() >= 3 && starts_upper(w3c)
                    && matches_ascii_ci(w2, &["and", "&", "v", "v.", "vs", "vs."])
                    && !matches_ascii_ci(w1, &["The", "See", "Book", "Part", "Chapter", "Section", "Article", "Rule", "Order", "Para", "Paras", "Judge", "Justice", "Lord", "Lady", "Sir", "Chief"])
                { return (None, None, "ibid_trailing_name"); }
            }
        }
    }
    if let Some(raw) = c.style.map(|s| s.slice(ctx.text)).or_else(|| extract_pre_ref_clause_name(ctx.text, c.span.start as usize, false)) {
        if !safest { if let Some(hit) = lookup_by_name_strict(ctx, raw, my_order, my_nr, None, env) { return env.rs.with_part(hit, "ibid_named"); } }
        if let Some(ni) = m.note_idx { if let Some((hit, tp)) = match_named_ibid_adj(ctx, raw, &c, ni, env) { return (hit, tp, "ibid_named_note"); } }
        return (None, None, "ibid_named_miss");
    }
    if m.in_quote { return if safest { (None, None, "ibid_safest_skip") } else { match ds.last_quote { Some((q, qr)) if ctx.quote_map.range_of(c.span.start) == Some(qr) => (Some(q), None, "ibid_quote_previous"), _ => (None, None, "ibid_quote_unresolved") } }; }
    if let Some(ni) = m.note_idx {
        let (u, skip_prose) = (ni as usize, !safest);
        if let Some(tnum) = parse_ibid_fn_target(ctx.win_post(c.span.end as usize, 24)) {
            if let Some(tni) = ctx.lookup_note_num(tnum, &c, &m, env.rs).filter(|&tni| tni != ni && env.rs.note_rank[tni as usize] < env.rs.note_rank[u]) {
                let tu = tni as usize;
                if env.rs.note_non_ref_parts[tu] <= 1 {
                    if let NoteTargetLookup::Target(t) = unique_note_target(ctx, tu, skip_prose, env.meta, env.rs) {
                        return env.rs.target_res(t, "ibid_fn_redirect");
                    }
                } else {
                    // Explicit cross-note redirect to an earlier multi-authority footnote (`Ibid, fn 2`) must not fall back to the previous footnote.
                    let post_t = ctx.win_post(c.span.end as usize, 24).trim_start_matches(['.', ',', ' ', '\t']);
                    if starts_ascii_ci(post_t, &["fn.", "fn ", "note "]) {
                        return (None, None, "ibid_fn_ambiguous");
                    }
                }
            }
        }
        if let Some(pos) = env.rs.cite_own_part[ci].and_then(|mp| env.rs.note_parts[u].iter().position(|&p| p == mp)).filter(|&pos| pos > 0) {
            let (prev_pi, pp) = (env.rs.note_parts[u][pos - 1], ctx.parts[env.rs.note_parts[u][pos - 1] as usize]);
            if !ctx.part_is_cited(env.meta, pp) && !(skip_prose && pp.is_prose_only) { return if safest { (None, None, "ibid_safest_skip") } else if !pp.is_reference_only && !pp.is_prose_only { (None, Some(prev_pi), "ibid_same_note") } else { (None, None, "ibid_uncited_prev_part") }; }
        }
        if let Some(pt) = env.rs.last_auth_by_note[u] { return if safest { (None, None, "ibid_safest_skip") } else { env.rs.target_res(pt, "ibid_same_note") }; }
        if env.rs.note_unique_auth[u] == Some(None) { return (None, None, "ibid_after_unresolved"); }
        let Some(prev_u32) = env.rs.prev_note_of[u] else { return (None, None, "ibid_ambiguous_note") };
        let pu = prev_u32 as usize;
        if env.rs.note_non_ref_parts[pu] > 1 {
            if ctx.pins_of(ci).iter().any(|p| PROV_KINDS.contains(&p.kind)) {
                if let Some(Some(ul)) = env.rs.note_unique_leg[pu] {
                    if env.rs.note_parts[pu].iter().all(|&pi| ctx.part_is_cited(env.meta, ctx.parts[pi as usize])) { return env.rs.with_part(ul, "ibid_prev_note_kind"); }
                }
            }
            return (None, None, "ibid_after_unresolved");
        }
        if c.parens_len > 0 && !ctx.history.is_empty() {
            for pr in ctx.parens_of(ci) {
                if let Some(ct) = ctx.reg.court_by_surface(pr.content.slice(ctx.text).trim()) {
                    if let Some(e) = ctx.history.iter().find(|e| env.meta.get(e.to as usize).is_some_and(|m| !m.dropped && m.note_idx == Some(prev_u32) && m.court_row == Some(ct.row_id()))) { return env.rs.with_part(e.to, "ibid_history"); }
                }
            }
        }
        return match unique_note_target(ctx, pu, skip_prose, env.meta, env.rs) {
            NoteTargetLookup::Target(t) => {
                // In `Tier::Safest`, bare `At <page>` (`note_at_ibid` — no `Ibid.`/`Id.`) must not blindly link
                // across footnotes to a reporter case >40 pages earlier when an earlier nearby footnote has a strictly closer page fit.
                if safest && c.diagnostic_reason == "note_at_ibid" {
                    if let NoteTarget::Auth(h) = t {
                        if env.meta[h as usize].authority == Authority::Case {
                            let (pages, np) = collect_pin_pages(ctx.pins_of(ci));
                            if np > 0 {
                                let p = pages[0];
                                let min_delta = |cand_h: u32| -> Option<u32> {
                                    let mut best = None::<u32>;
                                    ctx.for_each_member(cand_h, env.meta, |mi| {
                                        if env.meta[mi as usize].format == Some(Format::Reporter) {
                                            if let CiteKind::Case(CaseCite::Reporter { page, .. }) = ctx.cites[mi as usize].kind {
                                                if let Some(fpg) = NormalizedPin::leading_u32(page.slice(ctx.text)) {
                                                    if p >= fpg {
                                                        let d = p - fpg;
                                                        best = Some(best.map_or(d, |b| b.min(d)));
                                                    }
                                                }
                                            }
                                        }
                                    });
                                    best
                                };
                                if let Some(d_prev) = min_delta(h).filter(|&d| d > 40) {
                                    let mut cur_pu = env.rs.prev_note_of[pu];
                                    for _ in 0..3 {
                                        let Some(epu) = cur_pu else { break };
                                        for &eci in &env.rs.note_cites[epu as usize] {
                                            let em = env.meta[eci as usize];
                                            if em.dropped || em.form != Form::Full || em.authority != Authority::Case { continue; }
                                            let eh = ctx.head(env.meta, eci);
                                            if eh != h && min_delta(eh).is_some_and(|ed| ed < d_prev) {
                                                return (None, None, "ibid_safest_skip");
                                            }
                                        }
                                        cur_pu = env.rs.prev_note_of[epu as usize];
                                    }
                                }
                            }
                        }
                    }
                }
                env.rs.target_res(t, "ibid_previous_note")
            }
            NoteTargetLookup::UncitedConflict => (None, None, "ibid_prev_note_uncited"),
            NoteTargetLookup::MultiOrUnresolved => (None, None, "ibid_after_unresolved"),
            NoteTargetLookup::Empty => (None, None, "ibid_ambiguous_note"),
        };
    }
    if !ctx.notes.is_empty() {
        let lp = line_before(ctx.text, c.span.start as usize, 64);
        let orphan = !lp.is_empty() && if lp.as_bytes()[0].is_ascii_digit() {
            let d = lp.bytes().take_while(u8::is_ascii_digit).count(); d <= 4 && matches!(lp[d..].trim(), "" | "." | ")")
        } else { lp.strip_prefix('[').and_then(|r| r.split_once(']')).is_some_and(|(num, tail)| { let nt = num.trim(); !nt.is_empty() && nt.len() <= 4 && nt.bytes().all(|b| b.is_ascii_digit()) && tail.trim().is_empty() }) };
        if orphan { return (None, None, "ibid_orphan_footnote_marker"); }
    }
    if let (false, false, Some(prev)) = (safest, ds.multi, ds.last_auth) {
        let (max_same, max_blank) = match ctx.opts.resolution_tier { Tier::Safest | Tier::Safe => (650u32, 400u32), _ => (2_500u32, 1_000u32) };
        if c.span.start >= ds.last_end && c.span.start - ds.last_end <= max_same {
            let between = ctx.text.get(ds.last_end as usize..c.span.start as usize).unwrap_or("");
            if !(c.span.start - ds.last_end > max_blank && has_blank_line(between)) && !contains_any_ascii_ci(between, &[b" v. ", b" v ", b" c. ", b" c "]) && !gap_has_intervening_work(between) { return (Some(prev), None, "ibid_previous"); }
        }
    }
    (None, None, "ibid_ambiguous")
}

/// R3(a): plural note range (`notes 4-5`, `nn. 4–5`, `note 4-5`).
fn is_plural_note_range(ctx: &Ctx<'_>, c: &ParsedCite) -> bool {
    if c.span.slice(ctx.text).split(|ch: char| !ch.is_ascii_alphabetic()).any(|w| matches_ascii_ci(w, &["nn", "notes"])) { return true; }
    let post = ctx.win_post(c.span.end as usize, 12).trim_start();
    post.strip_prefix('-').or_else(|| post.strip_prefix('\u{2013}')).or_else(|| post.strip_prefix('\u{2014}'))
        .is_some_and(|r| r.trim_start().as_bytes().first().is_some_and(u8::is_ascii_digit))
}

/// Shared R3(b) (supra) & R9 (ibid) pre-reference clause name extractor using `norm::is_sentence_abbrev`.
pub(super) fn extract_pre_ref_clause_name(text: &str, start: usize, for_supra: bool) -> Option<&str> {
    if start < if for_supra { 3 } else { 4 } { return None; }
    let mut tp = text[window_start(text, start, if for_supra { 96 } else { 110 })..start].trim_end();
    let open_p = !for_supra && tp.ends_with('(');
    if open_p { tp = tp[..tp.len() - 1].trim_end(); }
    if tp.is_empty() || matches!(tp.chars().next_back()?, '.' | ';' | ':' | '(' | '[' | '\n' | '\r' | '!' | '?') { return None; }
    let (ends_c, mut cs) = (tp.ends_with(','), 0usize);
    for (idx, ch) in tp.char_indices().rev() {
        if matches!(ch, ';' | '\n' | '\r') || (for_supra && matches!(ch, '(' | '[')) { cs = idx + ch.len_utf8(); break; }
        if !for_supra && ch == ':' && !contains_any_ascii_ci(&tp[..idx], &[b"see ", b"cited in "]) { cs = idx + 1; break; }
        if ch == '.' && tp.as_bytes().get(idx + 1).is_some_and(u8::is_ascii_whitespace) {
            let w = last_ascii_alpha(&tp[..idx]);
            if w.len() >= 3 && !norm::is_sentence_abbrev(w) { cs = idx + 1; break; }
        }
    }
    let mut cl = tp[cs..].trim().trim_end_matches(',').trim();
    if cl.is_empty() { return None; }
    if for_supra {
        if let Some(h) = ["op. cit.", "op cit", "loc. cit.", "loc cit", "et al.", "et al"].iter().find_map(|&t| strip_suffix_ascii_ci(cl, t)) { cl = h.trim_end_matches([',', ' ']); }
        if let Some(at) = [", see also ", ", see ", ", e.g., ", ", e.g. ", ", cf. ", ", compare ", ", contra ", ", accord ", ", citing ", ", quoting ", ", in "].iter().find_map(|&sig| rfind_ascii_ci(cl, sig.as_bytes()).map(|p| p + sig.len())) { cl = cl[at..].trim_start(); }
        let cl = strip_any_prefix_ci(cl, &["see also ", "see ", "cf. ", "cf ", "compare ", "contra ", "accord ", "citing ", "quoting ", "in ", "as in ", "e.g. ", "e.g., "]).trim_matches(|c: char| matches!(c, '"' | '\'' | '\u{2018}' | '\u{2019}' | '\u{201c}' | '\u{201d}' | ',' | ' '));
        let wc = cl.split_whitespace().count();
        let (first, last) = (cl.split_whitespace().next().unwrap_or(""), cl.split_whitespace().last().unwrap_or(""));
        if !(3..=72).contains(&cl.len()) || !(1..=6).contains(&wc) || cl.bytes().any(|b| b.is_ascii_digit()) || !starts_upper(first) || !starts_upper(last) { return None; }
        if wc == 1 && matches_ascii_ci(cl.trim_end_matches('.'), &["the", "this", "that", "these", "those", "it", "he", "she", "they", "we", "his", "her", "its", "their", "here", "there", "thus", "hence", "therefore", "however", "moreover", "furthermore", "accordingly", "indeed", "note", "notes", "see", "also", "above", "below", "supra", "infra", "ibid", "id", "contra", "compare", "accord", "cf", "para", "paras", "paragraph", "section", "article", "rule", "order", "page", "pages", "court", "tribunal", "judge", "parliament", "congress", "government", "commission", "counsel", "plaintiff", "defendant", "appellant", "respondent", "petitioner", "applicant", "claimant", "further", "specifically", "notably", "generally", "similarly", "alternatively", "conversely", "finally", "first", "second", "third", "discussed", "explained", "held", "noted", "stated", "observed"]) { return None; }
        let mut caps = 0usize;
        for w in cl.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphabetic())).filter(|w| !w.is_empty()) {
            if starts_upper(w) { caps += 1; } else if !matches_ascii_ci(w, &["of", "and", "the", "in", "on", "to", "for", "de", "la", "le", "van", "von", "v", "c", "et", "al"]) { return None; }
        }
        return (caps >= 1 && !matches_ascii_ci(last.trim_end_matches('.'), &["court", "tribunal", "judge", "held", "noted"])).then_some(cl);
    }
    if ends_c || open_p { if let Some(t) = [", see ", ", cited in ", ", voir ", " dans ", " position of "].iter().find_map(|&m| rfind_ascii_ci(cl, m.as_bytes()).map(|p| cl[p + m.len()..].trim_start()).filter(|t| t.len() >= 4)) { cl = t; } }
    cl = strip_any_prefix_ci(cl, &["see also ", "see further ", "see e.g. ", "see e.g., ", "see, e.g., ", "see ", "cited in ", "cf. ", "cf ", "compare ", "contra ", "accord ", "in ", "dans ", "voir ", "also "]);
    let d = cl.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=4).contains(&d) { let r = cl[d..].trim_start_matches(['.', ' ', '\t']); if starts_upper(r) { cl = r; } }
    if !(4..=96).contains(&cl.len()) || !cl.chars().next().is_some_and(|c| c.is_uppercase() || matches!(c, '"' | '\u{201c}' | '\'' | '\u{2018}')) { return None; }
    if contains_any_ascii_ci(cl, &[b" v ", b" v. ", b" vs ", b" vs. "]) { return Some(cl); }
    if starts_ascii_ci(cl, &["the court", "the tribunal", "the judge", "the plaintiff", "the defendant", "the appellant", "the respondent", "this is", "that is", "it was", "he held", "she held", "they held", "for example", "however", "moreover", "furthermore", "indeed", "similarly", "accordingly"]) { return None; }
    let (wc, caps) = (cl.split_whitespace().count(), cl.split_whitespace().filter(|w| starts_upper(w.trim_start_matches(['"', '\u{201c}', '\'', '\u{2018}']))).count());
    ((ends_c || open_p) && wc <= 9 && (cl.contains(['"', '\u{201c}', '\u{2018}']) || caps * 2 >= wc)
        || (!ends_c && !open_p && (1..=3).contains(&wc) && caps == wc && !matches_ascii_ci(cl, &["The", "This", "That", "Court", "Parliament", "Congress", "Section", "Article", "Rule", "Order", "Para", "Page", "Note", "Above", "Below", "Ibid", "Id", "Supra", "Infra"]))).then_some(cl)
}

fn try_match_note_hit(ctx: &Ctx<'_>, ci: usize, q: &SupraQuery, st: &str, nu: usize, drift: Option<isize>, env: &mut Env<'_, '_, '_>) -> Option<Res> {
    let ((c, m), (is_drift, delta)) = ((ctx.cites[ci], env.meta[ci]), (drift.is_some(), drift.unwrap_or(0)));
    let prefer_host = is_in_host_position(ctx, &c);
    if prefer_host && !is_drift {
        if let Some((pi, pc)) = match_name_in_note_parts(ctx, q, &env.rs.note_parts[nu], env.meta, env.fold, true)
            .filter(|&(pi, _)| ctx.parts[pi as usize].is_host_container && ctx.is_prior_ref(&c, &m, ctx.parts[pi as usize].span.start, nu, env.rs))
        {
            return Some((pc, Some(pi), "supra_note_source_part"));
        }
    }
    if let Some((hit, via_exp, is_dir)) = match_name_in_note(ctx, q, nu, true, env).filter(|&(h, _, _)| ctx.is_prior_ref(&c, &m, ctx.cites[h as usize].span.start, nu, env.rs)) {
        if !is_drift && !via_exp {
            // R7a: allow `!is_dir` override whenever `note_non_ref_parts[nu] >= 1`.
            let check_other = (!is_dir && env.rs.note_non_ref_parts[nu] >= 1) || (env.rs.note_non_ref_parts[nu] > 1 && matches!(env.meta[hit as usize].authority, Authority::Journal | Authority::Book | Authority::BookChapter) && !style_matches_author_prefix(ctx.text, ctx.note_style(env.meta, hit as usize), st));
            if check_other {
                let (hp, mut cp) = (env.rs.cite_own_part[hit as usize], [0u32; 16]);
                let cn = collect_note_parts(&env.rs.note_parts[nu], &mut cp, |pi2| Some(pi2) != hp && !ctx.parts[pi2 as usize].is_reference_only && (!is_dir || !ctx.part_is_cited(env.meta, ctx.parts[pi2 as usize])));
                if cn > 0 { if let Some((pi2, pc2)) = match_name_in_note_parts(ctx, q, &cp[..cn], env.meta, env.fold, prefer_host).filter(|&(pi2, _)| ctx.is_prior_ref(&c, &m, ctx.parts[pi2 as usize].span.start, nu, env.rs)) { return Some((pc2, Some(pi2), "supra_note_source_part")); } }
            }
        }
        if !is_drift || ctx.opts.resolution_tier != Tier::Safest {
            return Some(env.rs.with_part(hit, if is_drift { "supra_confirmed_drift" } else if via_exp && matches!(ctx.opts.resolution_tier, Tier::Moderate | Tier::Aggressive) { "note_short_form" } else if env.rs.note_non_ref_parts[nu] <= 1 { "note_number" } else { "note_and_name" }));
        }
    }
    let clean = q.clean();
    let part_ok = !is_drift || (delta.abs() <= 3 && !(!clean.contains(' ') && matches_ascii_ci(clean, &["guidelines", "guideline", "report", "act", "rules", "rule", "decision", "order", "protocol", "comment", "paper", "review", "draft", "study", "note", "letter", "annex", "appendix", "manual", "handbook", "policy", "summary", "schedule"])));
    part_ok.then(|| match_name_in_note_parts(ctx, q, &env.rs.note_parts[nu], env.meta, env.fold, prefer_host)).flatten()
        .filter(|&(pi, _)| ctx.is_prior_ref(&c, &m, ctx.parts[pi as usize].span.start, nu, env.rs))
        .map(|(pi, pc)| (pc, Some(pi), if is_drift { "supra_confirmed_drift_part" } else { "supra_note_source_part" }))
}

fn resolve_supra(ctx: &Ctx<'_>, ci: usize, confirmed_drift: Option<isize>, env: &mut Env<'_, '_, '_>) -> Res {
    match ctx.cites[ci].kind {
        CiteKind::Ref(RefCite::Supra { note: Some(target_num), .. }) => resolve_supra_numbered(ctx, ci, target_num, confirmed_drift, env),
        _ => resolve_supra_unnumbered(ctx, ci, env),
    }
}

fn resolve_supra_numbered(ctx: &Ctx<'_>, ci: usize, target_num: u32, confirmed_drift: Option<isize>, env: &mut Env<'_, '_, '_>) -> Res {
    let ((c, m), (my_order, my_nr)) = ((ctx.cites[ci], env.meta[ci]), env.vis(ci));
    if is_plural_note_range(ctx, &c) { return (None, None, "supra_plural_range"); }
    let style_s = c.style.map(|s| s.slice(ctx.text)).or_else(|| extract_pre_ref_clause_name(ctx.text, c.span.start as usize, true));
    let Some(tni) = ctx.lookup_note_num(target_num, &c, &m, env.rs) else {
        if let Some(st) = style_s {
            if ctx.notes.is_empty() || ctx.linking.renumbered_notes {
                if let Some(h) = lookup_by_name_strict(ctx, st, my_order, my_nr, None, env) { return (Some(h), None, if ctx.notes.is_empty() { "supra_name" } else { "supra_renumbered_name" }); }
            } else {
                let clean = normalize_ref_name(st);
                if clean.len() >= 2 {
                    let fk = env.fold.fold_words(clean);
                    if let Some(h) = unique_alias_by(env.rs, fk.hash, my_order, my_nr, |s| s.explicit) { return env.rs.with_part(h, "supra_explicit_short"); }
                    if let Some(pi) = lookup_unique_part_alias(fk.hash, m.note_idx, c.span.start, ctx.opts.early_references, env.rs) { return (None, Some(pi), "supra_explicit_short_part"); }
                }
            }
        }
        return (None, None, "supra_missing_note");
    };
    if m.note_idx == Some(tni) { return (None, None, "supra_self_note"); }
    if !ctx.opts.early_references && m.note_idx.is_some_and(|cni| env.rs.note_rank[tni as usize] > env.rs.note_rank[cni as usize]) { return (None, None, "supra_forward_note"); }
    let u = tni as usize;
    if let Some(st) = style_s {
        let q_opt = prepare_supra_query(st, env.fold);
        if let Some(ref q) = q_opt { if let Some(res) = try_match_note_hit(ctx, ci, q, st, u, None, env) { return res; } }
        // R3(c): require `sm.note_idx == Some(tni)` AND `head_leg_noun_id(q.clean()).is_none()`.
        if ctx.opts.resolution_tier != Tier::Safest && confirmed_drift.is_none() && env.rs.note_non_ref_parts[u] <= 1 && q_opt.as_ref().is_none_or(|q| head_leg_noun_id(q.clean()).is_none()) {
            if let NoteTargetLookup::Target(NoteTarget::Auth(sh)) = unique_note_target(ctx, u, ctx.opts.resolution_tier != Tier::Safest, env.meta, env.rs) {
                let (sc, sm) = (&ctx.cites[sh as usize], &env.meta[sh as usize]);
                if sm.form == Form::Full && sm.authority == Authority::Case && ctx.note_style(env.meta, sh as usize).is_none() && ctx.explicit_short_of(env.meta, sh as usize).is_none() && sm.note_idx == Some(tni) && sc.span.start <= (ctx.notes[u].start as u32).saturating_add(16) && ctx.is_prior_ref(&c, &m, sc.span.start, u, env.rs) {
                    return env.rs.with_part(sh, "supra_note_unstyled_full");
                }
            }
        }
        if let Some(ref q) = q_opt {
            if ctx.opts.resolution_tier != Tier::Safest && !is_upper_ascii(q.clean(), 2, 3) && q.req_disambig.is_none() {
                let ds = [confirmed_drift, Some(1), Some(-1)];
                for (i, d) in ds.into_iter().enumerate() {
                    let Some(dv) = d.filter(|_| !ds[..i].contains(&d)) else { continue };
                    let nb = u as isize + dv;
                    if nb < 0 || (nb as usize) >= ctx.notes.len() { continue; }
                    let nbu = nb as usize;
                    if ctx.notes[nbu].sequence == ctx.notes[u].sequence && m.note_idx != Some(nbu as u32) && (ctx.opts.early_references || m.note_idx.is_none_or(|cni| env.rs.note_rank[nbu] < env.rs.note_rank[cni as usize])) {
                        if let Some(res) = try_match_note_hit(ctx, ci, q, st, nbu, Some(dv), env) { return res; }
                    }
                }
            }
        }
        if ctx.linking.renumbered_notes { if let Some(h) = lookup_by_name_strict(ctx, st, my_order, my_nr, None, env) { return (Some(h), None, "supra_renumbered_name"); } }
        return (None, None, "supra_note_name_mismatch");
    }
    if env.rs.note_non_ref_parts[u] > 1 { return (None, None, "supra_note_multi_part"); }
    let is_bare_op_cit = starts_ascii_ci(c.span.slice(ctx.text).trim_start(), &["op. cit", "op cit"]);
    match unique_note_target(ctx, u, ctx.opts.resolution_tier != Tier::Safest, env.meta, env.rs) {
        NoteTargetLookup::Target(NoteTarget::Auth(h)) if ctx.is_prior_ref(&c, &m, ctx.cites[h as usize].span.start, u, env.rs) => {
            // Bare `op. cit. (note N)` preceded by a semicolon/author list refers to secondary literature, not an unrelated Case in note N.
            if is_bare_op_cit && env.meta[h as usize].authority == Authority::Case {
                let pre = ctx.text.get(window_start(ctx.text, c.span.start as usize, 24)..c.span.start as usize).unwrap_or("").trim_end();
                if pre.ends_with(';') { return (None, None, "op_cit_case_mismatch"); }
            }
            env.rs.with_part(h, "note_number")
        }
        NoteTargetLookup::Target(NoteTarget::Part(pi)) if ctx.is_prior_ref(&c, &m, ctx.parts[pi as usize].span.start, u, env.rs) => (None, Some(pi), "note_number"),
        NoteTargetLookup::UncitedConflict => (None, None, "supra_note_uncited"), _ => (None, None, "supra_note_unresolved"),
    }
}

fn resolve_supra_unnumbered(ctx: &Ctx<'_>, ci: usize, env: &mut Env<'_, '_, '_>) -> Res {
    let ((c, m), Some(st)) = ((ctx.cites[ci], env.meta[ci]), ctx.cites[ci].style) else { return (None, None, "supra_unresolved") };
    let (my_order, my_nr) = env.vis(ci);
    if let Some(h) = lookup_by_name_strict(ctx, st.slice(ctx.text), my_order, my_nr, None, env) { return (Some(h), None, "supra_name"); }
    let clean = normalize_ref_name(strip_author_role_suffix(st.slice(ctx.text)));
    if clean.len() >= 2 {
        let fk = env.fold.fold_words(clean);
        if let Some(pi) = lookup_unique_part_alias(fk.hash, m.note_idx, c.span.start, ctx.opts.early_references, env.rs) { return (None, Some(pi), "supra_part_alias"); }
        if clean.len() >= 4 && !ctx.parts.is_empty() && !is_generic_or_institutional_party(clean) {
            let (qb, needle) = (FoldBuf::from_str(env.fold.as_str(fk)), longest_distinctive_needle(clean));
            let qs = qb.as_str();
            if let Some(pi) = UniquePicker::pick_unique(ctx.parts.iter().enumerate().filter(|&(_, p)| {
                !p.is_reference_only && !p.is_prose_only && !ctx.part_is_cited(env.meta, *p)
                    && env.rs.is_prior_note(ctx.opts.early_references, m.note_idx, p.note_idx, p.span.end, c.span.start)
                    && part_matches_query(ctx, *p, qs, needle, None, true, env.fold)
            }).map(|(pi, _)| pi as u32)) { return (None, Some(pi), "supra_unique_part"); }
        }
    }
    (None, None, "supra_unresolved")
}

// Short Reporter Resolver

fn bluebook_tokens_match(haystack: &str, query_raw: &str) -> bool {
    let (mut matched, mut buf) = (0usize, [0u8; 48]);
    for rt in query_raw.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '[' | ']')) {
        let (is_ab, tr) = (rt.ends_with('.'), rt.trim_matches(|c: char| !c.is_ascii_alphanumeric()));
        let Some(q) = (tr.len() >= 3).then(|| ascii_lower_buf(tr, &mut buf)).flatten() else { continue };
        if matches!(q, "the" | "and" | "for" | "inc" | "ltd" | "llc" | "corp" | "case" | "supra" | "infra") { continue; }
        let ok = haystack.split(' ').any(|hw| {
            hw == q || (hw.len() > q.len() && hw.as_bytes()[0] == q.as_bytes()[0] && (hw.starts_with(q) || ((is_ab || q.len() >= 4) && {
                let (mut qi, qb) = (0usize, q.as_bytes());
                hw.as_bytes().iter().any(|&hb| { if hb == qb[qi] { qi += 1; qi == qb.len() } else { false } })
            })))
        });
        if !ok { return false; }
        matched += 1;
    }
    matched >= 1
}

fn resolve_short_reporter(ctx: &Ctx<'_>, ci: usize, env: &mut Env<'_, '_, '_>) -> Res {
    let mut cands = std::mem::take(&mut env.rs.short_cands);
    cands.clear();
    let res = resolve_short_reporter_inner(ctx, ci, &mut cands, env);
    env.rs.short_cands = cands;
    res
}

fn short_member_matches(ctx: &Ctx<'_>, h: u32, meta: &[CiteMeta], fold: &mut FoldArena, q: (&str, &str, &str, &str), exact: bool) -> (bool, bool) {
    let ((st_str, st_cmp, st_clean, no_inre), mut ok, mut has_style) = (q, false, false);
    ctx.for_each_member(h, meta, |mi| {
        if ok { return; }
        for sp in [ctx.cites[mi as usize].style, meta[mi as usize].inherited_style, ctx.cites[mi as usize].explicit_short, meta[mi as usize].inherited_short].into_iter().flatten() {
            has_style = true;
            let raw = sp.slice(ctx.text); let hf = fold.fold_words(raw); let hs = fold.as_str(hf);
            if exact {
                let hit_w = contains_whole_phrase(hs, st_str);
                let hit_c = !hit_w && st_cmp.len() >= 5 && { let hcf = fold.fold_compact(raw); fold.as_str(hcf).contains(st_cmp) };
                let hit_a = !hit_w && !hit_c && is_upper_ascii(st_clean, 3, 8) && acronym_eq(raw, st_clean, 3);
                if hit_w || hit_c || hit_a { ok = true; return; }
            } else if content_words_subset(hs, st_str) || bluebook_tokens_match(hs, no_inre) { ok = true; return; }
        }
    });
    (ok, has_style)
}
fn resolve_short_reporter_inner(ctx: &Ctx<'_>, ci: usize, cands: &mut Vec<u32>, env: &mut Env<'_, '_, '_>) -> Res {
    let (c, m) = (ctx.cites[ci], env.meta[ci]);
    let CiteKind::Ref(RefCite::ShortReporter { volume, reporter, page }) = c.kind else { return (None, None, "short_no_fields") };
    let Some(vol) = volume else { return (None, None, "short_no_vol") };
    let vh = fold_word_hash(vol.slice(ctx.text));
    for rh in reporter_hashes(ctx.reg, reporter.slice(ctx.text), &m, false).into_iter().flatten() { if let Some(list) = env.rs.short_rep_map.get(&(rh, vh)) { for &h in list { push_unique_u32(cands, h); } } }
    if c.style.is_none() {
        if let Some(pi) = (0..ci).rev().find(|&j| !env.meta[j].dropped) {
            if env.meta[pi].form == Form::Short {
                if let (Some(pa), CiteKind::Ref(RefCite::ShortReporter { reporter: pr, .. })) = (env.rs.results[pi].antecedent, ctx.cites[pi].kind) {
                    let (pe, cs) = (ctx.cites[pi].full_span.end as usize, c.full_span.start as usize);
                    if !fold_eq(pr.slice(ctx.text), reporter.slice(ctx.text)) && pe <= cs && cs - pe <= 12 && matches!(ctx.text.get(pe..cs).unwrap_or("").trim(), "" | "," | ";" | ", [" | "[" | ", (" | "(") && (cands.is_empty() || cands.iter().any(|&h| ctx.head(env.meta, h) == ctx.head(env.meta, pa))) {
                        return (Some(pa), None, "short_reporter_parallel");
                    }
                }
            }
        }
    }
    if cands.is_empty() { return (None, None, "short_reporter_miss"); }
    if ctx.has_extents { cands.retain(|&h| pinpoints_within_extent(ctx, h, ci, env.meta, env.rs)); if cands.is_empty() { return (None, None, "short_reporter_extent_miss"); } }
    if let Some(yr) = m.year_num { cands.retain(|&h| ctx.cites[h as usize].year_num.is_none_or(|hy| hy == i32::from(yr))); if cands.is_empty() { return (None, None, "short_reporter_year_mismatch"); } }
    let spg = NormalizedPin::leading_u32(page.slice(ctx.text));
    let rep_page = |h: u32| match ctx.cites[h as usize].kind { CiteKind::Case(CaseCite::Reporter { page: fp, .. }) => NormalizedPin::leading_u32(fp.slice(ctx.text)), _ => None };
    let starts_after = |h: u32, sp: u32| rep_page(h).is_some_and(|fpg| sp < fpg);
    if let Some(st) = c.style {
        let mut st_t = st.slice(ctx.text);
        for pat in [".\"", ".\u{201d}", ".'", ".\u{2019}"] {
            if let Some(p) = st_t.rfind(pat) { let tl = st_t[p + pat.len()..].trim(); if tl.len() >= 3 && starts_upper(tl) { st_t = tl; break; } }
        }
        let no_inre = strip_prefix_ascii_ci(st_t, "in re ").or_else(|| strip_prefix_ascii_ci(st_t, "re ")).unwrap_or(st_t);
        let st_clean = normalize_ref_name(no_inre);
        let (sfk, cfk) = (env.fold.fold_words(st_clean), env.fold.fold_compact(st_clean));
        let (sb, cb) = (FoldBuf::from_str(env.fold.as_str(sfk)), FoldBuf::from_str(env.fold.as_str(cfk)));
        let q = (sb.as_str(), cb.as_str(), st_clean, no_inre);
        let (mut pick, mut any_styled) = (UniquePicker::Empty, false);
        for &h in cands.iter() { let (ok, hs) = short_member_matches(ctx, h, env.meta, env.fold, q, true); any_styled |= hs; if ok && !pick.push(h) { break; } }
        if let Some(h) = pick.finish() { return (Some(h), None, "short_reporter_and_name"); }
        if cands.len() == 1 && !spg.is_some_and(|sp| starts_after(cands[0], sp)) {
            if !any_styled { return (Some(cands[0]), None, "short_reporter_unstyled_full"); }
            if short_member_matches(ctx, cands[0], env.meta, env.fold, q, false).0 { return (Some(cands[0]), None, "short_reporter_and_name"); }
        }
        return (None, None, "short_reporter_name_mismatch");
    }
    if cands.len() == 1 { return if spg.is_some_and(|sp| starts_after(cands[0], sp)) { (None, None, "short_reporter_page_before_start") } else { (Some(cands[0]), None, "short_reporter") }; }
    spg.and_then(|sp| UniquePicker::pick_unique(cands.iter().copied().filter(|&h| rep_page(h).is_some_and(|fpg| fpg <= sp)))).map_or((None, None, "short_ambiguous"), |h| (Some(h), None, "short_reporter_page_fit"))
}

// Reference & Alias Resolution

#[inline] fn has_anaphoric_leg_det(full_s: &str, pre_win: &str, allow_br: bool) -> bool {
    contains_any_ascii_ci(full_s, LEG_DET_WORDS)
        || (allow_br && { let pt = pre_win.trim_end(); pt.ends_with(']') || ends_ascii_ci(pt, &["that", "said", "this", "present", "current", "former"]) })
}

fn has_leg_context_veto(ctx: &Ctx<'_>, c: &ParsedCite, clean: &str, pre_win: &str, post_win: &str, is_gen: bool, q_yr: Option<i16>) -> bool {
    if !is_gen && q_yr.is_none() && norm::contrasts_with_dated_version(ctx.text, c.full_span.end as usize, clean) { return true; }
    if clean.len() <= 8 && !clean.contains(' ') {
        if strip_prefix_ascii_ci(post_win.trim_start(), "of ").is_some_and(|r| { let rt = r.trim_start(); starts_upper(rt) && !starts_ascii_ci(rt, &["the ", "this ", "that ", "section", "part", "article", "rule"]) }) { return true; }
        if pre_win.trim_end().ends_with(']') {
            let pl = ctx.win_pre(c.span.start as usize, 48).trim_end();
            if pl.rfind('[').is_some_and(|op| { let inner = pl[op + 1..pl.len() - 1].trim(); starts_upper(inner) && !matches_ascii_ci(inner, &["the", "this", "that", "see", "at"]) }) { return true; }
        }
    }
    let pre_long = ctx.win_pre(c.span.start as usize, 36);
    if contains_ascii_ci(pre_long, b"protocol") && contains_any_ascii_ci(pre_long, &[b"protocol additional to", b"additional protocol to", b"optional protocol to"]) { return true; }
    let pre_cl = clause_tail_before(ctx.text, c.span.start as usize, 48);
    if pre_cl.len() >= 12 && contains_any_ascii_ci(pre_cl, &[b"general comment no", b"guidelines on ", b"protocol to amend ", b"annotations to ", b"amendments to "]) { return true; }
    if !is_gen {
        let post_t = post_win.trim_start();
        let kw_hit = ["Implementing Rules", "Regulations", "Rules", "Order", "Amendments", "Amendment"].iter().any(|&kw| {
            post_t.strip_prefix(kw).is_some_and(|r| r.as_bytes().first().is_none_or(|b| !b.is_ascii_alphanumeric()))
        });
        if kw_hit && !ends_ascii_ci(clean, &["rules", "regulations", "order", "amendment", "amendments"]) { return true; }
    }
    c.pins_len == 0 && !is_gen && in_single_quoted_title(ctx.text, c.full_span.start as usize, c.full_span.end as usize)
}

struct AliasQuery<'a> { name_raw: &'a str, clean: &'a str, is_leg: bool, is_gen: bool, leg_only: bool, q_yr: Option<i16>, pre_cap: Option<&'a str> }

/// In `Tier::Safest`, a bare legislative acronym (`CPA`) is ambiguous if earlier text explicitly qualified
/// that acronym with a foreign/competing jurisdiction (`Grenadian CPA`, `CPA Grenada`, `counterpart of the CPA`).
fn is_safest_ambiguous_leg_acronym(ctx: &Ctx<'_>, at_byte: u32, clean: &str, hit: u32, meta: &[CiteMeta]) -> bool {
    if ctx.opts.resolution_tier != Tier::Safest || !is_upper_ascii(clean, 2, 6) { return false; }
    let ht = ctx.title(meta, hit as usize);
    let hit_jur = meta[hit as usize].jurisdiction.or_else(|| explicit_title_jur(ht));
    let prior = ctx.text.get(..at_byte as usize).unwrap_or("");
    let mut pos = 0usize;
    while let Some(rel) = prior[pos..].find(clean) {
        let at = pos + rel;
        let after_at = at + clean.len();
        pos = after_at;
        let left_ok = at == 0 || !prior.as_bytes()[at - 1].is_ascii_alphanumeric();
        let right_ok = after_at >= prior.len() || !prior.as_bytes()[after_at].is_ascii_alphanumeric();
        if !left_ok || !right_ok { continue; }
        let pre_w = last_ascii_alpha(prior[window_start(prior, at, 32)..at].trim_end());
        let post_w = first_alpha_word(prior[after_at..window_end(prior, after_at, 32)].trim_start());
        let pre_ctx = prior[window_start(prior, at, 40)..at].trim_end();
        if contains_ascii_ci(pre_ctx, b"counterpart of") { return true; }
        for w in [pre_w, post_w] {
            if w.len() >= 4 && w.as_bytes()[0].is_ascii_uppercase() {
                if let Some(wj) = explicit_title_jur(w).or_else(|| crate::v2::identity::canonical_jur_id(w)) {
                    if hit_jur != Some(wj) && !contains_ascii_ci(ht, w.as_bytes()) { return true; }
                }
            }
        }
    }
    false
}

fn try_resolve_leg_alias(ctx: &Ctx<'_>, ci: usize, q: &AliasQuery<'_>, env: &mut Env<'_, '_, '_>) -> Option<Res> {
    let ((c, m), (my_order, my_nr)) = ((ctx.cites[ci], env.meta[ci]), env.vis(ci));
    let allow_2 = c.pins_len > 0 || c.diagnostic_reason == "hk_instrument_grammar";
    let contrasts = |hit: u32, meta: &[CiteMeta]| {
        if !q.is_leg { return false; }
        let ht = ctx.title(meta, hit as usize);
        // R4(c): reject DefinedInstrument alias match when preceded/followed by proper/jurisdiction word not in target title.
        let post_trim = ctx.win_post(c.full_span.end as usize, 40).trim_start();
        let post_jur_clash = {
            let pw = first_alpha_word(post_trim);
            pw.len() >= 4 && pw.as_bytes()[0].is_ascii_uppercase()
                && explicit_title_jur(pw).or_else(|| crate::v2::identity::canonical_jur_id(pw))
                    .is_some_and(|pj| !contains_ascii_ci(ht, pw.as_bytes()) && meta[hit as usize].jurisdiction != Some(pj) && explicit_title_jur(ht) != Some(pj))
        };
        (q.q_yr.is_some() && meta[hit as usize].year_num.is_some() && meta[hit as usize].year_num != q.q_yr)
            || q.pre_cap.is_some_and(|pw| !contains_ascii_ci(ht, pw.as_bytes()))
            || post_jur_clash
            || strip_prefix_ascii_ci(post_trim, "of ").is_some_and(|ao| {
                let pl = first_alpha_word(ao);
                pl.len() >= 4 && pl.as_bytes()[0].is_ascii_uppercase() && !matches_ascii_ci(pl, &["Section", "Article", "Part", "Chapter", "Schedule", "Rule", "Order", "Paragraph"]) && !contains_ascii_ci(ht, pl.as_bytes())
            })
    };
    let check_h = |h: u64, ql: usize, reason: &'static str, meta: &[CiteMeta], rs: &ResolveScratch| -> Option<Res> {
        let (hit, is_exp) = pick_unique_alias_info(rs.alias_map.get(&h)?, my_order, my_nr, q.leg_only, q.q_yr, meta)?;
        // Quote-local alias guard: if reference is inside a quote that parenthetically defines this short form locally, don't bind to an external global alias.
        if m.in_quote && !meta[hit as usize].in_quote {
            if let Some(qr) = ctx.quote_map.range_of(c.span.start) {
                let q_pre = ctx.text.get(qr.start as usize..c.span.start as usize).unwrap_or("");
                if q_pre.split('(').skip(1).filter_map(|s| s.split_once(')').map(|(i, _)| i)).any(|inner| {
                    let body = without_article(inner.trim().trim_matches(|ch: char| matches!(ch, '"' | '\'' | '\u{2018}' | '\u{2019}' | '\u{201c}' | '\u{201d}' | ' '))).trim();
                    body.eq_ignore_ascii_case(q.clean)
                        || crate::text::defined_short_form(inner).is_some_and(|ds| without_article(ds).trim().eq_ignore_ascii_case(q.clean))
                }) { return None; }
            }
            if ctx.opts.resolution_tier == Tier::Safest && q.is_leg && is_upper_ascii(q.clean, 2, 6) {
                let ht = ctx.title(meta, hit as usize);
                let q_slice = ctx.quote_map.range_of(c.span.start).and_then(|qr| ctx.text.get(qr.start as usize..c.span.start as usize)).unwrap_or("");
                let core_ht = strip_leg_title(ht);
                if core_ht.len() < 5 || !contains_ascii_ci(q_slice, core_ht.as_bytes()) { return None; }
            }
        }
        if q.is_leg && !q.is_gen && is_safest_ambiguous_leg_acronym(ctx, c.span.start, q.clean, hit, meta) {
            return None;
        }
        let gen_comp = q.is_gen && (other_statute_owns_pin_root_in_para(ctx, ci, c.span.start, meta[hit as usize].cluster_id, is_exp, rs)
            || (q.q_yr.is_none() && other_same_noun_in_para(ctx.text, q.clean, meta[hit as usize].cluster_id, c.span.start, is_exp, rs))
            || (ctx.opts.resolution_tier == Tier::Safest && is_exp && {
                let alias_cid = meta[hit as usize].cluster_id;
                let alias_last = rs.leg_history.iter().rev().find(|&&(le, _, cid, _)| le <= c.span.start && Some(cid) == alias_cid).map_or(0, |&(le, _, _, _)| le);
                (!ctx.same_para(alias_last, c.span.start) || c.span.start.saturating_sub(alias_last) > 3_000)
                    && rs.leg_history.iter().rev().take_while(|&&(le, _, _, _)| le > alias_last).any(|&(le, oh, ocid, oa)| le < c.span.start && Some(ocid) != alias_cid && oa == meta[hit as usize].authority && ctx.same_para(le, c.span.start) && c.span.start.saturating_sub(le) <= 1_600 && !is_amendment_text(ctx.title(meta, oh as usize)))
            }));
        if (ql <= 2 && !is_exp && !allow_2) || gen_comp || contrasts(hit, meta) { return None; }
        Some((Some(hit), None, reason))
    };
    let fk = env.fold.fold_words(q.clean);
    if let Some(r) = check_h(fk.hash, q.clean.len(), "alias_match", env.meta, env.rs) { return Some(r); }
    let fkr = env.fold.fold_words(q.name_raw);
    if fkr.hash != fk.hash { if let Some(r) = check_h(fkr.hash, q.name_raw.len(), "alias_raw_match", env.meta, env.rs) { return Some(r); } }
    if q.is_leg && !q.is_gen {
        if let Some((jt, at)) = q.clean.split_once(' ').map(|(j, a)| (j, a.trim())).filter(|(_, a)| !a.contains(' ') && (2..=8).contains(&a.len())) {
            if let Some(pj) = jur_from_paren(jt) {
                if let Some(h) = unique_alias_by(env.rs, fold_word_hash(at), my_order, my_nr, |s| s.authority.is_legislation() && (env.meta[s.head_cite as usize].jurisdiction.is_some_and(|j| jurisdiction_within(j, pj)) || contains_ascii_ci(ctx.title(env.meta, s.head_cite as usize), jt.as_bytes()))) {
                    return Some((Some(h), None, "alias_jur_prefix"));
                }
            }
        }
    }
    (!q.is_gen).then(|| lookup_unique_part_alias(fk.hash, m.note_idx, c.span.start, false, env.rs).map(|pi| (None, Some(pi), "part_alias_match"))).flatten()
}

fn resolve_reference(ctx: &Ctx<'_>, ci: usize, env: &mut Env<'_, '_, '_>) -> Res {
    let ((c, m), name_raw) = ((ctx.cites[ci], env.meta[ci]), ctx.raw_name(ci));
    match c.kind {
        CiteKind::Ref(RefCite::BareLocator | RefCite::BareProvision) => resolve_bare_provision(ctx, ci, env),
        CiteKind::Ref(RefCite::DefinedInstrument { authority } | RefCite::PreOfNamed { authority }) => {
            let (is_leg, clean, pre_win, post_win) = (authority.is_legislation(), normalize_ref_name(name_raw), ctx.win_pre(c.span.start as usize, 20), ctx.win_post(c.full_span.end as usize, 36));
            let is_gen = is_leg && is_pure_generic_leg_name(clean);
            let is_ana = is_gen && has_anaphoric_leg_det(c.span.slice(ctx.text), pre_win, true);
            let pre_t = pre_win.trim_end();
            let pre_yr = pre_t.rsplit(|ch: char| !ch.is_ascii_digit()).next().filter(|w| pre_t.ends_with(w)).and_then(parse_four_digit_year);
            let post_yr = post_win.starts_with([' ', ',']).then(|| parse_four_digit_year(first_alnum_word(post_win.trim_start_matches([' ', ','])))).flatten();
            let q_yr = extract_year(m.year_num.or(pre_yr).or(post_yr), clean);
            let pre_cap = (is_leg && !is_gen && matches!(c.kind, CiteKind::Ref(RefCite::DefinedInstrument { .. }))).then(|| {
                let pw = last_ascii_alpha(pre_t);
                (pw.len() >= 3 && pw.as_bytes()[0].is_ascii_uppercase() && !is_generic_leg_pre_cap(pw, 0)).then_some(pw)
            }).flatten();
            if is_leg && has_leg_context_veto(ctx, &c, clean, pre_win, post_win, is_gen, q_yr) { return (None, None, "leg_context_veto"); }
            let (my_order, my_nr) = env.vis(ci);
            if !is_ana {
                let aq = AliasQuery { name_raw, clean, is_leg, is_gen, leg_only: is_leg && !matches!(c.kind, CiteKind::Ref(RefCite::DefinedInstrument { authority: Authority::Unknown })), q_yr, pre_cap };
                if let Some(r) = try_resolve_leg_alias(ctx, ci, &aq, env) { return r; }
            }
            if !is_gen {
                let (lf, mut lbuf) = (leg_filter_of(authority), [0u8; 64]);
                let trailing_jur = is_leg && strip_prefix_ascii_ci(post_win.trim_start(), "of ").or_else(|| strip_prefix_ascii_ci(post_win.trim_start(), "in ")).is_some_and(|r| is_trailing_jur_word(first_alpha_word(r.trim_start()), &mut lbuf));
                let post_bad = is_leg && { let pt = post_win.trim_start(); let pb = pt.as_bytes(); starts_ascii_ci(pt, &["now ", "(now "]) || (pb.len() >= 5 && matches!(pb[0], b'1' | b'2') && pb[1] == b' ' && pb[2].is_ascii_digit() && pb[3].is_ascii_digit() && pb[4].is_ascii_digit()) };
                let yr_ok = |hit: u32, meta: &[CiteMeta]| -> bool {
                    if !is_leg { return true; }
                    if post_bad || (pre_yr.is_some() && meta[hit as usize].year_num.is_none()) { return false; }
                    let ht = ctx.title(meta, hit as usize);
                    if trailing_jur { let jw = post_win.split_whitespace().nth(1).unwrap_or(""); if !jw.is_empty() && !contains_ascii_ci(ht, jw.as_bytes()) { return false; } }
                    {
                        let pw = first_alpha_word(post_win.trim_start());
                        if pw.len() >= 4 && pw.as_bytes()[0].is_ascii_uppercase() {
                            if let Some(pj) = explicit_title_jur(pw).or_else(|| crate::v2::identity::canonical_jur_id(pw)) {
                                if !contains_ascii_ci(ht, pw.as_bytes()) && meta[hit as usize].jurisdiction != Some(pj) && explicit_title_jur(ht) != Some(pj) { return false; }
                            }
                        }
                    }
                    if ctx.opts.resolution_tier == Tier::Safest && m.in_quote && !meta[hit as usize].in_quote && is_upper_ascii(clean, 2, 6) {
                        let q_slice = ctx.quote_map.range_of(c.span.start).and_then(|qr| ctx.text.get(qr.start as usize..c.span.start as usize)).unwrap_or("");
                        let core_ht = strip_leg_title(ht);
                        if core_ht.len() < 5 || !contains_ascii_ci(q_slice, core_ht.as_bytes()) { return false; }
                    }
                    if is_safest_ambiguous_leg_acronym(ctx, c.span.start, clean, hit, meta) { return false; }
                    if let Some(ao) = strip_prefix_ascii_ci(post_win.trim_start(), "of ") {
                        let aot = without_article(ao.trim_start()).trim_start();
                        let pl = first_alpha_word(aot);
                        if let Some(pj) = explicit_title_jur(pl).or_else(|| crate::v2::identity::canonical_jur_id(pl)) {
                            if !contains_ascii_ci(ht, pl.as_bytes()) && explicit_title_jur(ht) != Some(pj) { return false; }
                        }
                    }
                    if let Some(qj) = explicit_title_jur(clean) { if explicit_title_jur(ht) != Some(qj) { return false; } }
                    q_yr.is_none() || meta[hit as usize].year_num.is_none() || q_yr == meta[hit as usize].year_num
                };
                let bare_leg_comp = |hit: u32, fold: &mut FoldArena, rs: &ResolveScratch, meta: &[CiteMeta]| -> bool {
                    if !(is_leg && ctx.opts.resolution_tier == Tier::Safest && q_yr.is_none() && explicit_title_jur(clean).is_none()) { return false; }
                    let Some((nid, _)) = head_leg_noun_id(clean) else { return false };
                    let hit_cid = meta[hit as usize].cluster_id;
                    let qfk = fold.fold_words(clean);
                    let qb = FoldBuf::from_str(fold.as_str(qfk));
                    let qs = qb.as_str();
                    if !qs.contains(' ') { return false; }
                    rs.leg_noun_map[nid as usize].iter().any(|&(oh, ocid, _, lb)| {
                        if Some(ocid) == hit_cid || lb > c.span.start { return false; }
                        let ot = ctx.title(meta, oh as usize);
                        if is_amendment_text(ot) { return false; }
                        let ofk = fold.fold_words(strip_leg_title(ot));
                        let os = fold.as_str(ofk);
                        os.strip_prefix(qs).and_then(|r| r.strip_prefix(" of ")).is_some_and(|jur_r| {
                            !jur_r.is_empty() && !is_year_bytes(jur_r.as_bytes())
                        })
                    })
                };
                if let Some(h) = lookup_by_name_strict(ctx, name_raw, my_order, my_nr, lf, env).filter(|&h| yr_ok(h, env.meta) && !bare_leg_comp(h, env.fold, env.rs, env.meta)) { return (Some(h), None, if is_leg { "leg_title_match" } else { "short_name_match" }); }
                if is_leg {
                    let st = strip_leg_title(name_raw);
                    if st.len() >= 3 && st != name_raw && !is_pure_generic_leg_name(st) { if let Some(h) = lookup_by_name_strict(ctx, st, my_order, my_nr, Some(true), env).filter(|&h| yr_ok(h, env.meta) && !bare_leg_comp(h, env.fold, env.rs, env.meta)) { return (Some(h), None, "leg_title_match"); } }
                    let base = if st.len() >= 3 { st } else { clean };
                    let qb = ["state ", "commonwealth ", "federal ", "provincial "].into_iter().find_map(|p| strip_prefix_ascii_ci(base, p).map(str::trim_start).filter(|r| r.len() >= 6 && r.contains(' '))).unwrap_or(base);
                    if !starts_ascii_ci(clean, &["former ", "old ", "new ", "revised ", "repealed ", "draft "]) && qb.len() >= 8 && qb.contains(' ') && !is_pure_generic_leg_name(qb) {
                        if let Some(h) = lookup_unique_leg_phrase(ctx, qb, m.year_num, c.span.start, env).filter(|&h| yr_ok(h, env.meta) && !bare_leg_comp(h, env.fold, env.rs, env.meta)) { return (Some(h), None, "leg_partial_title_match"); }
                    }
                }
                return (None, None, "ref_named_miss");
            }
            resolve_generic_leg_noun(ctx, ci, clean, post_win, env.meta, env.rs)
        }
        CiteKind::Ref(RefCite::BareAct) => {
            let (clean, post_win) = (normalize_ref_name(name_raw), ctx.win_post(c.full_span.end as usize, 24));
            let q_yr = extract_year(m.year_num, clean);
            if !has_anaphoric_leg_det(c.span.slice(ctx.text), "", false) {
                if let Some(r) = try_resolve_leg_alias(ctx, ci, &AliasQuery { name_raw, clean, is_leg: true, is_gen: true, leg_only: true, q_yr, pre_cap: None }, env) { return r; }
                // R6(c): run real dated `leg_year_noun` BEFORE non-synthetic `leg_dated_bare_match`.
                if q_yr.is_some() {
                    let gn = resolve_generic_leg_noun(ctx, ci, clean, post_win, env.meta, env.rs);
                    if gn.0.is_some() { return gn; }
                    let fk = env.fold.fold_words(clean);
                    return unique_name_by(env.rs, fk.hash, |s| s.authority.is_legislation() && !is_synth(s.cluster_id)).map_or(gn, |h| (Some(h), None, "leg_dated_bare_match"));
                }
            }
            resolve_generic_leg_noun(ctx, ci, clean, post_win, env.meta, env.rs)
        }
        CiteKind::Ref(RefCite::CaseName) => {
            match lookup_case_with_court_tag(ctx, ci, name_raw, env) {
                CourtTagMatch::Hit(h) => return (Some(h), None, "case_name_court_tag"),
                CourtTagMatch::Mismatch => return (None, None, "case_name_court_mismatch"),
                CourtTagMatch::NoTag => {}
            }
            let q_yr = m.year_num.or_else(|| ctx.parens_of(ci).iter().find_map(|p| parse_four_digit_year(p.content.slice(ctx.text))))
                .or_else(|| inline_paren_after(ctx, ci, 10).and_then(parse_four_digit_year));
            let single_tok = !normalize_ref_name(name_raw).contains(' ');
            if single_tok && {
                let mut pre = ctx.win_pre(c.span.start as usize, 36).trim_end();
                while let Some(w) = pre.rsplit_once(|ch: char| ch.is_whitespace()).map(|(_, t)| t).or_else(|| (!pre.is_empty()).then_some(pre)) {
                    let wc = w.trim_end_matches('.');
                    if wc.len() <= 2 && wc.bytes().all(|b| b.is_ascii_uppercase() || b == b'.') { pre = pre[..pre.len() - w.len()].trim_end(); } else { break; }
                }
                let pw = last_ascii_alpha(pre);
                matches_ascii_ci(pw, &["justice", "judge", "lord", "lady", "sir", "baron", "viscount", "chancellor", "president", "cj", "lj", "j", "ja", "jca", "jsc"])
            } { return (None, None, "case_name_judge_prefix"); }
            lookup_by_name_strict(ctx, name_raw, env.rs.order_of(ci), env.rs.note_rank_of(m.note_idx), Some(false), env)
                .filter(|&h| q_yr.zip(env.meta[h as usize].year_num).is_none_or(|(y1, y2)| y1.abs_diff(y2) <= 3))
                .map_or((None, None, "case_name_unresolved"), |h| (Some(h), None, "case_name_match"))
        }
        CiteKind::Leg(_) => {
            if m.year_num.is_none() && norm::contrasts_with_dated_version(ctx.text, c.full_span.end as usize, strip_leg_title(name_raw)) { return (None, None, "leg_context_veto"); }
            if let Some(cid) = m.cluster_id {
                let h = ctx.clusters[cid.0 as usize].head_cite;
                let ht = ctx.title(env.meta, h as usize).trim();
                let is_bare_acr = (2..=6).contains(&ht.len()) && ht.bytes().all(|b| b.is_ascii_uppercase());
                if h != ci as u32 && env.rs.order_pos[h as usize] < env.rs.order_pos[ci] && !is_bare_acr { return (Some(h), None, "repeated_leg_cluster"); }
            }
            let (my_order, my_nr) = env.vis(ci);
            lookup_by_name_strict(ctx, name_raw, my_order, my_nr, Some(true), env).map_or((None, None, "repeated_leg_unresolved"), |h| (Some(h), None, "leg_title_match"))
        }
        _ => (None, None, "ref_unknown"),
    }
}

// Bare Provision & Generic Legislation Noun Resolvers

fn resolve_bare_provision(ctx: &Ctx<'_>, ci: usize, env: &mut Env<'_, '_, '_>) -> Res {
    let ((c, m), start, end) = ((ctx.cites[ci], env.meta[ci]), ctx.cites[ci].span.start as usize, ctx.cites[ci].full_span.end as usize);
    let (pre, post_raw) = (ctx.win_pre(start, 24).trim_end(), ctx.win_post(end, 48));
    let prev_w = last_ascii_alpha(pre);
    if matches_ascii_ci(prev_w, &["old", "new", "former", "previous", "prior", "earlier", "repealed", "proposed", "draft"]) { return (None, None, "bare_prov_temporal"); }
    if is_upper_ascii(prev_w, 2, 8) && !is_upper_stop(prev_w) && !matches!(prev_w, "SEE" | "PER" | "NOR" | "BUT") { return (None, None, "bare_prov_preceded_by_acronym"); }
    let post = post_raw.strip_prefix('-').and_then(|r| { let al = r.bytes().take_while(u8::is_ascii_alphanumeric).count(); (1..=3).contains(&al).then(|| r[al..].trim_start()) }).unwrap_or(post_raw.trim_start());
    let mut lbuf = [0u8; 64];
    let ext_owner = starts_ascii_ci(post, &["of ", "of\t", "of\n", "of\r"])
        || (post.starts_with('(') && post.find(')').is_some_and(|cl| (cl <= 8 && starts_ascii_ci(post[cl + 1..].trim_start(), &["of ", "of\t", "of\n"])) || (cl <= 28 && contains_any_ascii_ci(&post[1..cl], &[b"act", b"code", b"rules", b"ordinance"]))))
        || ((post.starts_with(',') || starts_ascii_ci(post, &["and ", "or ", "& "])) && post.split([';', '\n']).next().is_some_and(|ln| ln.find(" of ").is_some_and(|p| p <= 32 && !has_sentence_break(&ln[..p]) && starts_upper(without_article(ln[p + 4..].trim_start()).trim_start()))))
        || { let tu = post.trim_start_matches([',', ' ']).split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ';' | ')')).next().unwrap_or("").trim_start_matches('[').trim_end_matches(']'); let t = tu.trim_end_matches('.');
            (!tu.is_empty() && tu.bytes().all(|b| b.is_ascii_alphabetic() || b == b'.') && t.contains('.') && tu.as_bytes()[0].is_ascii_uppercase()) || (is_upper_ascii(t, 2, 6) && !is_upper_stop(t) && !matches!(t, "IS" | "ARE" | "BE" | "NOT")) || matches!(t, "CrPC" | "BoR" | "C.P.C" | "Cr.P.C") || t.eq_ignore_ascii_case("charter") }
        || ((pre.ends_with("'s") || pre.ends_with("\u{2019}s")) && is_trailing_jur_word(last_ascii_alpha(pre.trim_end_matches(['s', '\'', '\u{2019}'])), &mut lbuf));
    if ext_owner { return (None, None, "bare_provision_external_owner"); }
    let my_pins = ctx.pins_of(ci);
    if my_pins.is_empty() { return (None, None, "bare_prov_no_pin"); }
    let (fk, (my_order, my_nr)) = (my_pins.first().map(|p| p.kind), env.vis(ci));
    // 1. Forward conjoined (R6(b): drop standalone `CiteKind::Leg(_)` without `" of "`).
    for nc_i in ci + 1..(ci + 4).min(ctx.cites.len()) {
        if env.meta[nc_i].dropped { continue; }
        let nc = ctx.cites[nc_i];
        if (nc.span.start as usize) > end + 80 { break; }
        let Some(gap) = ctx.text.get(end..nc.full_span.start as usize) else { break };
        if gap.contains(['.', ';', '\n', '(', ')']) || !matches!(gap.trim(), "" | "," | "and" | "or" | "&" | ", and" | ", or" | "to" | "read with" | "as read with" | "read together with" | "read in conjunction with") { break; }
        let has_of = nc.full_span.slice(ctx.text).contains(" of ");
        if env.meta[nc_i].authority.is_legislation() && (has_of || matches!(nc.kind, CiteKind::Ref(RefCite::PreOfNamed { .. } | RefCite::DefinedInstrument { .. }))) {
            let cand_h = if env.meta[nc_i].form == Form::Full && !env.meta[nc_i].ambiguous { Some(ctx.head(env.meta, nc_i as u32)) }
                else if matches!(nc.kind, CiteKind::Ref(RefCite::PreOfNamed { .. } | RefCite::DefinedInstrument { .. })) {
                    env.rs.results[nc_i].antecedent.map(|a| ctx.head(env.meta, a)).or_else(|| { let rn = normalize_ref_name(ctx.raw_name(nc_i)); (rn.len() >= 2 && !is_pure_generic_leg_name(rn)).then(|| pick_unique_alias_info(env.rs.alias_map.get(&fold_word_hash(rn))?, my_order, my_nr, true, env.meta[nc_i].year_num, env.meta).map(|(h, _)| h)).flatten() })
                } else { None };
            if let Some(h) = cand_h.filter(|&h| has_of || ctx.compat(fk, env.meta, env.rs, h)) { return (Some(h), None, "bare_provision_conjoined"); }
        }
    }
    // 2. Possessive (`its s. 5`).
    if prev_w.eq_ignore_ascii_case("its") {
        if let Some(h) = UniquePicker::pick_unique(env.rs.leg_history.iter().rev().filter(|&&(le, _, _, _)| le <= c.span.start).take_while(|&&(le, _, _, _)| c.span.start - le <= 250 && ctx.text.get(le as usize..start).is_none_or(|g| !g.contains(['.', ';', '\n']))).filter(|&&(_, h, _, _)| ctx.compat(fk, env.meta, env.rs, h)).map(|&(_, h, _, _)| h)) {
            return (Some(h), None, "bare_provision_possessive");
        }
    }
    // 3. Same-sentence `subsection (N)` / `sub-s 2`.
    let is_sub = starts_ascii_ci(c.span.slice(ctx.text).trim_start(), &["sub", "s-s"]);
    if is_sub {
        if !m.in_quote {
            if let Some((h, le)) = ctx.same_sent_leg_unique(c.span.start, 250, fk, true, env.meta, env.rs).finish_val() {
                let gap = ctx.text.get(le as usize..start).unwrap_or("");
                if !contains_any_ascii_ci(gap, &[b"repealing ", b"amending ", b"amended ", b"does not apply", b"subject to", b"offence under", b"for the time being in force", b"contemplated in", b"notwithstanding"]) && !gap_blocks_prov(gap, ctx.title(env.meta, h as usize)) { return (Some(h), None, "bare_provision_subsec"); }
            }
        }
        if !my_pins.iter().any(|p| p.has_sublocator) { return (None, None, "bare_prov_subsec_unresolved"); }
    }
    // 4. Provision root-affinity.
    let (rres, rseen, rconf) = try_bare_prov_root_affinity(ctx, &c, my_pins, fk, env.meta, env.rs);
    if let Some(h) = rres { return (Some(h), None, "bare_provision_root_affinity"); }
    // 5. Note-local unique legislation (R11).
    if ctx.opts.resolution_tier != Tier::Safest && m.note_idx.is_some() && !m.in_quote {
        if let Some(Some((ul, le))) = env.rs.cite_own_part[ci].and_then(|pi| env.rs.part_unique_leg[pi as usize]) {
            let gap = ctx.text.get(le as usize..start).unwrap_or("");
            if c.span.start >= le && c.span.start - le <= 240 && !ctx.is_amend_head(env.meta, ul) && ctx.compat(fk, env.meta, env.rs, ul) && !has_sentence_break(gap) && !gap_blocks_prov(gap, ctx.title(env.meta, ul as usize)) { return (Some(ul), None, "bare_locator_same_note"); }
        }
    }
    if !rseen && !rconf && !m.in_quote && !is_sub && m.note_idx.is_none() && fk.is_some_and(|k| PROV_KINDS.contains(&k) || k == PinpointKind::Order) { return try_bare_prov_fallback(ctx, &c, prev_w, fk, env.meta, env.rs); }
    (None, None, "bare_provision_unresolved")
}

fn try_bare_prov_root_affinity(ctx: &Ctx<'_>, c: &ParsedCite, my_pins: &[NormalizedPin], fk: Option<PinpointKind>, meta: &[CiteMeta], rs: &ResolveScratch) -> (Option<u32>, bool, bool) {
    let (owner, seen, conf) = pick_root_owner(ctx, c.span.start, my_pins, rs, None, true);
    if conf { return (None, seen, true); }
    let Some((head, cid, last_b, is_dot, spec, is_du)) = owner else { return (None, false, false) };
    let (start, ha, ht, same_para) = (c.span.start as usize, meta[head as usize].authority, ctx.title(meta, head as usize), ctx.same_para(last_b, c.span.start));
    if (!same_para && ha == Authority::Constitution && title_is_foreign_for_doc(ht, ctx.doc_jur(rs))) || (is_proto1_title(ht, fk) && my_pins.iter().any(|p| p.kind == PinpointKind::Article && p.first_num.is_some_and(|n| n > 6))) || ctx.is_amend_head(meta, head) || !ctx.compat(fk, meta, rs, head) { return (None, true, false); }
    let max_d = if !is_du { 1_200 } else if matches!(ctx.opts.resolution_tier, Tier::Safest) { if is_dot || spec { 2_500 } else { 1_200 } } else if is_dot && ha != Authority::CourtRule { 25_000 } else if spec && ha != Authority::CourtRule { 6_000 } else { 3_500 };
    let skip = is_du && ha != Authority::CourtRule && (is_dot || (spec && matches!(ctx.opts.resolution_tier, Tier::Moderate | Tier::Aggressive)));
    if c.span.start.saturating_sub(last_b) <= max_d && (is_du || same_para) && (skip || (!rs.leg_history.iter().rev().take_while(|&&(le, _, _, _)| !(ctx.notes.is_empty() && le <= last_b)).any(|&(le, oh, ocid, oa)| le > last_b && le < c.span.start && ocid != cid && match fk {
        Some(PinpointKind::Section | PinpointKind::Subsection) => matches!(oa, Authority::Statute | Authority::Constitution | Authority::Bill),
        Some(PinpointKind::Rule | PinpointKind::Order) => matches!(oa, Authority::CourtRule | Authority::Regulation | Authority::Statute),
        Some(PinpointKind::Regulation) => oa == Authority::Regulation,
        Some(PinpointKind::Article) => oa.is_legislation(),
        _ => true,
    } && ctx.compat(fk, meta, rs, oh)) && { let g = ctx.text.get(last_b as usize..start).unwrap_or(""); !gap_has_competing_leg_noun_cs(g, ht, true) })) { return (Some(head), true, false); }
    (None, true, false)
}
fn try_bare_prov_fallback(ctx: &Ctx<'_>, c: &ParsedCite, prev_word: &str, fk: Option<PinpointKind>, meta: &[CiteMeta], rs: &mut ResolveScratch) -> Res {
    let (start, pre_48) = (c.span.start as usize, clause_tail_before(ctx.text, c.span.start as usize, 48));
    let pre_ver = contains_any_ascii_ci(pre_48, &[b"house version", b"senate version", b"consultation draft"]);
    if !pre_ver {
        if let Some((head, le)) = ctx.same_sent_leg_unique(c.span.start, 220, fk, false, meta, rs).finish_val() {
            let (ht, gap, pag) = (ctx.title(meta, head as usize), ctx.text.get(le as usize..start).unwrap_or(""), ctx.text.get(window_start(ctx.text, le as usize, 40)..start).unwrap_or(""));
            let proto1 = is_proto1_title(ht, fk) && NormalizedPin::leading_u32(c.span.slice(ctx.text).split_whitespace().last().unwrap_or("")).is_some_and(|n| n > 6);
            let bill_acr = meta[head as usize].authority == Authority::Bill && fk == Some(PinpointKind::Section) && gap.split(|ch: char| !ch.is_ascii_alphabetic()).any(|w| (3..=8).contains(&w.len()) && w.bytes().filter(u8::is_ascii_uppercase).count() >= 2 && !contains_ascii_ci(ht, w.as_bytes()));
            if (fk != Some(PinpointKind::Rule) || contains_any_ascii_ci(ht, &[b"rule", b"code"])) && !title_is_foreign_for_doc(ht, ctx.doc_jur(rs)) && !proto1 && !bill_acr && !gap_has_comparative_cue(pag) && !contains_any_ascii_ci(gap, &[b"repealing ", b"amending ", b"amended ", b"but also "]) && !gap_blocks_prov(gap, ht) {
                return if ctx.opts.resolution_tier == Tier::Safest { (None, None, "bare_provision_safest_skip") } else { (Some(head), None, "bare_provision_same_sent") };
            }
        }
        if !(prev_word.len() >= 3 && starts_upper(prev_word) && !is_generic_leg_pre_cap(prev_word, 0) && !matches_ascii_ci(prev_word, &["Rules"])) {
            if let Some((head, cid, le)) = UniquePicker::pick_unique(rs.dedup_leg_clusters.iter().copied().filter(|&(_, h, _, _)| ctx.cites[h as usize].full_span.end <= c.span.start && ctx.compat(fk, meta, rs, h)).map(|(le, h, cid, _)| (h, cid, le.min(c.span.start)))) {
                let (dist, ht) = (c.span.start.saturating_sub(le), ctx.title(meta, head as usize));
                let dist_ok = match ctx.opts.resolution_tier { Tier::Safest => dist <= 800, Tier::Safe => dist <= 1_500, _ => true };
                let rights = meta[head as usize].authority == Authority::Statute && matches!(fk, Some(PinpointKind::Section | PinpointKind::Subsection)) && contains_any_ascii_ci(pre_48, &[b"violates", b"violation of", b"justified under"]);
                let rule_ok = fk != Some(PinpointKind::Rule) || (meta[head as usize].authority == Authority::CourtRule && contains_ascii_ci(ht, b"rule"));
                if dist_ok && !is_synth(cid) && !rights && !ctx.is_amend_head(meta, head) && rule_ok && !gap_has_competing_leg_noun_cs(ctx.text.get(window_start(ctx.text, start, 600).max(le as usize)..start).unwrap_or(""), ht, false) {
                    let comp = match fk {
                        Some(PinpointKind::Section | PinpointKind::Subsection) => any_competing_noun(ctx.scan, head, ht, start, &[0, 1, 2, 5, 3], rs) || (contains_ascii_ci(ht, b"akta") && contains_ascii_ci(&ctx.text[..start.min(ctx.text.len())], b"kanun")),
                        Some(PinpointKind::Rule) => any_competing_noun(ctx.scan, head, ht, start, &[7, 6], rs),
                        Some(PinpointKind::Article) => any_competing_noun(ctx.scan, head, ht, start, &[8, 4, 5, 3, 2], rs) || ((meta[head as usize].authority == Authority::Regulation || ctx.is_eu(head as usize)) && has_competing_noun(ctx.scan, head, 13, "Decision", ht, start, rs)),
                        _ => head_leg_noun_id(strip_leg_title(ht)).is_some_and(|(_, hn)| !no_competing_noun(ctx.scan, head, hn, ht, start, rs)),
                    };
                    if !comp { return (Some(head), None, "bare_provision_unique"); }
                }
            }
        }
    }
    (None, None, "bare_provision_unresolved")
}

fn resolve_generic_leg_noun(ctx: &Ctx<'_>, ci: usize, clean: &str, post_win: &str, meta: &[CiteMeta], rs: &mut ResolveScratch) -> Res {
    let ((c, m), Some((nid, nw))) = ((ctx.cites[ci], meta[ci]), head_leg_noun_id(clean)) else { return (None, None, "ref_unresolved") };
    // R5: veto bare "Protocol" followed by digit, `No.`, or Roman numeral (`Protocol 1`, `Protocol IV`).
    if nw == "protocol" && is_pure_generic_leg_name(clean) && {
        let tok = first_alnum_word(post_win.trim_start());
        !tok.is_empty() && (tok.as_bytes()[0].is_ascii_digit() || matches_ascii_ci(tok, &["no", "nos"]) || matches!(tok, "I" | "II" | "III" | "IV" | "V" | "VI" | "VII" | "VIII" | "IX" | "X" | "XI" | "XII" | "XIII" | "XIV" | "XV" | "XVI"))
    } { return (None, None, "protocol_numbered_veto"); }
    if rs.leg_noun_map[nid as usize].is_empty() { return (None, None, "ref_unresolved"); }
    if let Some(yr) = extract_year(m.year_num, clean) {
        let (mut pr, mut am) = (UniquePicker::Empty, UniquePicker::Empty);
        for &(h, _, cy, _) in &rs.leg_noun_map[nid as usize] { if cy == Some(yr) { if !is_amendment_text(ctx.title(meta, h as usize)) { pr.push(h); } am.push(h); } }
        let chosen = if let Some(h) = pr.finish() {
            let (ht, yb, win) = (ctx.title(meta, h as usize), fmt_u16_4(yr as u16), ctx.win_pre(c.span.start as usize, 1200));
            let (ys, mut pos, mut comp) = (std::str::from_utf8(&yb).unwrap_or(""), 0usize, false);
            while let Some(rel) = win[pos..].find(ys) {
                let at = pos + rel;
                if gap_has_competing_leg_noun_cs(win[window_start(win, at, 40)..at].trim_end_matches(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '(' | '[')), ht, true) { comp = true; break; }
                pos = at + 4;
            }
            (!comp).then_some(h)
        } else if !pr.is_conflict() { am.finish().filter(|&h| no_competing_noun(ctx.scan, h, nw, ctx.title(meta, h as usize), c.span.start as usize, rs)) } else { None };
        return chosen.map_or((None, None, "leg_year_noun_ambiguous"), |h| (Some(h), None, "leg_year_noun"));
    }
    let my_pins = ctx.pins_of(ci);
    if !my_pins.is_empty() {
        if let (Some((h, cid, lb, is_dot, spec, _)), _, false) = pick_root_owner(ctx, c.span.start, my_pins, rs, Some(&rs.leg_noun_map[nid as usize]), false) {
            if c.span.start.saturating_sub(lb) <= if is_dot { 10_000 } else { 3_500 } && ((is_dot || spec) || !rs.leg_history.iter().rev().any(|&(le, _, ocid, oa)| le > lb && le < c.span.start && ocid != cid && oa == meta[h as usize].authority)) { return (Some(h), None, "leg_noun_root_affinity"); }
        }
    }
    let full_s = c.span.slice(ctx.text);
    let comp_self = contains_any_ascii_ci(full_s, &[b"our ", b"present ", b"this ", b"new ", b"old ", b"former "]);
    if rs.leg_noun_map[nid as usize].len() == 1 {
        let (h, scid, _, lb) = rs.leg_noun_map[nid as usize][0];
        let (found, ht, dj) = (is_foundational(nw), ctx.title(meta, h as usize), ctx.doc_jur(rs));
        let subnat_const = nw == "constitution" && dj.is_some_and(|d| !d.contains('-')) && explicit_title_jur(ht).is_some_and(|tj| tj.contains('-'));
        let clause_jur_clash = (found || matches!(nw, "act" | "code")) && explicit_title_jur(ht).is_some_and(|hj| {
            explicit_title_jur(clause_tail_before(ctx.text, c.span.start as usize, 160)).is_some_and(|cj| cj != hj && !jurisdiction_within(cj, hj) && !jurisdiction_within(hj, cj))
        });
        if (found || !matches!(ctx.opts.resolution_tier, Tier::Safest | Tier::Safe) || (lb <= c.span.start && c.span.start - lb <= 6_000)) && !comp_self && !ctx.is_synth_const_clash(ci, h, scid, nw)
            && !(nw == "constitution" && is_amendment_text(ht)) && !subnat_const && !clause_jur_clash
            && !((found || matches!(nw, "act" | "code")) && title_is_foreign_for_doc(ht, dj)) && !ctx.is_amend_pre(ctx.cites[h as usize].full_span.start as usize)
            && !rs.leg_history.iter().rev().take_while(|&&(le, _, _, _)| le > lb).any(|&(le, oh, ocid, oa)| {
                if le >= c.span.start || ocid == scid || oa != meta[h as usize].authority { return false; }
                if m.in_quote && !meta[h as usize].in_quote { return true; }
                let ot = ctx.title(meta, oh as usize);
                ht.split(|ch: char| !ch.is_ascii_alphabetic()).any(|w| {
                    w.len() >= 5 && leg_noun_id(w).is_none()
                        && !matches_ascii_ci(w, &["amended", "amendment", "revised", "edition", "consolidated", "general", "national", "federal", "state", "commonwealth", "laws", "law"])
                        && contains_ascii_ci(ot, w.as_bytes())
                })
            })
            && no_competing_noun(ctx.scan, h, nw, ht, c.span.start as usize, rs) { return (Some(h), None, "leg_unique_noun"); }
    }
    let list = &rs.leg_noun_map[nid as usize];
    if !comp_self {
        if let Some(Some(ul)) = m.note_idx.and_then(|ni| rs.note_unique_leg[ni as usize]) { if list.iter().any(|&(h, _, _, _)| h == ul) { return (Some(ul), None, "leg_same_note_noun"); } }
        let (dj, pmax, mut pm, mut pc) = (ctx.doc_jur(rs), match ctx.opts.resolution_tier { Tier::Safest => 450, Tier::Safe => 900, _ => 1_200 }, None::<(u32, bool)>, false);
        for &(h, cid, _, lb) in list {
            let ht = ctx.title(meta, h as usize);
            let subnat_const = nw == "constitution" && dj.is_some_and(|d| !d.contains('-')) && explicit_title_jur(ht).is_some_and(|tj| tj.contains('-'));
            if lb > c.span.start || c.span.start - lb > pmax || !ctx.same_para(lb, c.span.start) || ctx.is_amend_head(meta, h) || subnat_const || (matches!(nw, "constitution" | "charter") && list.len() > 1 && title_is_foreign_for_doc(ht, dj)) || ctx.is_synth_const_clash(ci, h, cid, nw) { continue; }
            let real = !is_synth(cid);
            match pm { None => pm = Some((h, real)), Some((p, _)) if p == h => {}, Some((_, false)) if real => pm = Some((h, true)), Some((_, true)) if !real => {}, _ => { pc = true; break; } }
        }
        if !pc { if let Some((h, _)) = pm { return (Some(h), None, "leg_same_para_noun"); } }
    }
    if contains_any_ascii_ci(full_s, &[b"that ", b"said "]) {
        let safe = matches!(ctx.opts.resolution_tier, Tier::Safest | Tier::Safe);
        let (tmax, mut best, mut tie) = (if safe { 450 } else { 1_500 }, None::<(u32, u32)>, false);
        for &(h, _, _, lb) in list {
            if lb > c.span.start || c.span.start - lb > tmax || (safe && !ctx.same_para(lb, c.span.start)) || is_amendment_text(ctx.title(meta, h as usize)) { continue; }
            match best {
                Some((bh, bb)) if bh != h => {
                    if ctx.text.get(bb.min(lb) as usize..bb.max(lb) as usize).is_some_and(|g| !g.contains(". ") && !g.contains([';', '\n'])) && bb.abs_diff(lb) < 250 { tie = true; }
                    else if lb > bb { best = Some((h, lb)); tie = false; }
                }
                None => best = Some((h, lb)), _ => {}
            }
        }
        if !tie { if let Some((h, _)) = best { return (Some(h), None, "leg_that_noun"); } }
    }
    (None, None, "ref_unresolved")
}

// Table-Driven Compatibility, Lookup & Guard Helpers

#[inline] pub(super) fn pin_kind_compatible_with_auth(kind: Option<PinpointKind>, auth: Authority, lang: Option<&str>, is_eu: bool, ht: &str, uses_art: bool) -> bool {
    if !auth.is_legislation() { return false; }
    if kind.is_some_and(|k| PROV_KINDS.contains(&k))
        && (contains_ascii_ci(ht, b"general comment") || starts_ascii_ci(strip_leg_title(ht), &["general comment", "circular", "ga res", "resolution "])) { return false; }
    match kind {
        Some(PinpointKind::Section | PinpointKind::Subsection) => matches!(auth, Authority::Statute | Authority::Constitution | Authority::Bill) && !is_eu && !(auth == Authority::Constitution && (uses_art || contains_ascii_ci(ht, b"basic law"))),
        Some(PinpointKind::Rule) => matches!(auth, Authority::CourtRule | Authority::Regulation) || (auth == Authority::Statute && contains_any_ascii_ci(ht, &[b"code", b"rule"])),
        // R6(a): only veto Regulation pin on " order"/" orders" when title doesn't mention "regulation".
        Some(PinpointKind::Regulation) => auth == Authority::Regulation && !(ends_ascii_ci(strip_leg_title(ht).trim_end(), &[" order", " orders"]) && !contains_ascii_ci(ht, b"regulation")),
        Some(PinpointKind::Order) => matches!(auth, Authority::CourtRule | Authority::Regulation) || (auth == Authority::Statute && contains_ascii_ci(ht, b"code")),
        Some(PinpointKind::Clause) => (auth == Authority::Bill && !contains_ascii_ci(ht, b"bill of rights")) || contains_ascii_ci(ht, b"schedule"),
        Some(PinpointKind::Article) => is_eu || matches!(auth, Authority::Treaty | Authority::Constitution | Authority::Regulation) || (auth == Authority::Statute && (lang == Some("fr") || uses_art || contains_ascii_ci(ht, b"code"))),
        Some(PinpointKind::Paragraph | PinpointKind::Page | PinpointKind::Footnote) => false,
        _ => true,
    }
}
#[inline] fn gap_has_comparative_cue(gap: &str) -> bool {
    contains_any_ascii_ci(gap, &[b"similar to", b"similar in terms to", b"like our", b"analogous to", b"corresponding to", b"compared to", b"compared with", b"equivalent to", b"also applied to", b"in conjunction with", b"no violation of"])
        || (contains_ascii_ci(gap, b"between ") && contains_ascii_ci(gap, b" and ")) || (contains_ascii_ci(gap, b"both ") && contains_ascii_ci(gap, b" and "))
}
fn gap_has_intervening_work(between: &str) -> bool {
    if contains_any_ascii_ci(between, &[b"http://", b"https://", b"www."]) { return true; }
    let (b, mut blanks, mut i) = (between.as_bytes(), 0u8, 0usize);
    let digits_end = |s: usize| s + b[s..(s + 4).min(b.len())].iter().take_while(|c| c.is_ascii_digit()).count();
    while i < b.len() {
        if matches!(b[i], b'(' | b'[') && i + 5 < b.len() && is_year_bytes(&b[i + 1..i + 5]) && matches!(b[i + 5], b')' | b']') { return true; }
        if b[i] == b'\n' {
            let (mut j, mut nls) = (i + 1, 1u8);
            while j < b.len() && matches!(b[j], b'\r' | b'\n' | b' ' | b'\t') { if b[j] == b'\n' { nls = nls.saturating_add(1); } j += 1; }
            if nls >= 2 {
                blanks = blanks.saturating_add(1);
                if blanks >= 2 { return true; }
                if b.get(j).is_some_and(u8::is_ascii_digit) { let d = digits_end(j); if b.get(d).is_some_and(|&c| matches!(c, b'.' | b')' | b' ') || c.is_ascii_uppercase()) { return true; } }
                else if b.get(j) == Some(&b'[') { let mut ds = j + 1; while b.get(ds) == Some(&b' ') { ds += 1; } let d = digits_end(ds); if d > ds && b.get(d) == Some(&b']') { return true; } }
            }
            i = j; continue;
        }
        if b[i] == b',' {
            for k in i + 1..(i + 40).min(b.len()) {
                if b[k] == b'\n' { break; }
                if b[k] == b'"' || (k + 2 < b.len() && b[k] == 0xE2 && b[k + 1] == 0x80 && matches!(b[k + 2], 0x98 | 0x9C)) {
                    let lw = between[..i].trim_end().rsplit(|c: char| !c.is_alphabetic()).next().unwrap_or("");
                    if lw.len() >= 3 && starts_upper(lw) { return true; }
                    break;
                }
            }
        }
        i += 1;
    }
    false
}
fn is_pure_generic_leg_name(clean: &str) -> bool {
    let mut it = clean.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty());
    let Some(w1) = it.next() else { return false };
    let ln = |w: &str| leg_noun_id(w).is_some();
    match (it.next(), it.next(), it.next()) {
        (None, _, _) => ln(w1),
        (Some(w2), None, _) => ((is_year_bytes(w1.as_bytes()) || matches_ascii_ci(w1, &["said", "same", "present", "current"])) && ln(w2)) || (ln(w1) && is_year_bytes(w2.as_bytes())),
        (Some(w2), Some(w3), None) => ln(w1) && w2.eq_ignore_ascii_case("of") && is_year_bytes(w3.as_bytes()),
        _ => false,
    }
}

fn gap_has_competing_leg_noun_cs(gap: &str, h_title: &str, include_broad: bool) -> bool {
    let (gb, n, mut i) = (gap.as_bytes(), gap.len(), 0usize);
    while i < n {
        if matches!(gb[i], b'A' | b'B' | b'C' | b'D' | b'K' | b'L' | b'O' | b'R' | b'S' | b'T') {
            let r = &gb[i..];
            if let Some(&(kw, _)) = COMP_LEG_KWS.iter().find(|&&(kw, broad)| (!broad || include_broad) && r.starts_with(kw)) {
                if (i == 0 || !gb[i - 1].is_ascii_alphanumeric()) && (i + kw.len() >= n || !gb[i + kw.len()].is_ascii_alphanumeric()) {
                    if !contains_ascii_ci(h_title, kw) { return true; }
                    let pw = last_alpha_word(gap[..i].trim_end_matches([' ', '\t']));
                    if pw.len() >= 4 && starts_upper(pw) && !is_generic_leg_pre_cap(pw, 1) && !contains_ascii_ci(h_title, pw.as_bytes()) { return true; }
                }
                i += kw.len(); continue;
            }
        }
        i += 1;
    }
    false
}
#[inline] fn no_competing_noun(scan: &DocScan<'_>, h: u32, nw: &str, ht: &str, at: usize, rs: &mut ResolveScratch) -> bool { COMPETING_NOUNS.iter().position(|&c| c.eq_ignore_ascii_case(nw)).is_none_or(|id| !has_competing_noun(scan, h, id as u8, nw, ht, at, rs)) }
#[inline] fn any_competing_noun(scan: &DocScan<'_>, head: u32, ht: &str, start: usize, ids: &[u8], rs: &mut ResolveScratch) -> bool { ids.iter().any(|&id| has_competing_noun(scan, head, id, COMPETING_NOUNS[id as usize], ht, start, rs)) }
fn has_competing_noun(scan: &DocScan<'_>, head: u32, nid: u8, noun: &str, sole_title: &str, at: usize, rs: &mut ResolveScratch) -> bool {
    let (text, end) = (scan.text, at.min(scan.text.len()));
    rs.ensure_noun_index_up_to(scan, end);
    let (ws, key, occ) = (window_start(text, end, 48_000), (head, nid), &rs.noun_occ[nid as usize]);
    let (from, sf, lh, cache) = match rs.competing_noun_cache.get(&key).copied() {
        Some((_, _, lh)) if lh != u32::MAX && (lh as usize) >= ws && (lh as usize) < end => return true,
        Some((sf, st, lh)) if end >= st as usize => if end == st as usize && ws >= sf as usize { return false; } else { (if ws >= sf as usize { ws.max(window_start(text, st as usize, 32)) } else { ws }, sf.min(ws as u32), lh, true) },
        Some((sf, st, u32::MAX)) if ws >= sf as usize && end <= st as usize => return false,
        Some(_) => return scan_competing_noun(text, noun, sole_title, ws, end, occ).is_some(),
        None => (ws, ws as u32, u32::MAX, true),
    };
    let res = scan_competing_noun(text, noun, sole_title, from, end, occ);
    if cache { rs.competing_noun_cache.insert(key, match res { Some(hit) => (sf, (hit as usize + noun.len()).min(end) as u32, hit), None => (sf, end as u32, lh) }); }
    res.is_some()
}
fn scan_competing_noun(text: &str, noun: &str, sole_title: &str, start: usize, end: usize, occ: &[u32]) -> Option<u32> {
    let nlen = noun.len();
    if start + nlen > end || occ.is_empty() { return None; }
    let (tb, is_dec) = (text.as_bytes(), noun.eq_ignore_ascii_case("decision"));
    for &pu in &occ[occ.partition_point(|&p| (p as usize) < start)..] {
        let abs = pu as usize;
        if abs + nlen > end { break; }
        let (after, pre) = (text[abs + nlen..end].trim_start(), text[start..abs].trim_end_matches([' ', '\t']));
        if !tb[abs].is_ascii_uppercase() {
            let of_u = strip_prefix_ascii_ci(after, "of ").map(|r| without_article(r).trim_start()).is_some_and(|r| r.as_bytes().first().is_some_and(u8::is_ascii_uppercase));
            let pa = last_ascii_alpha(pre);
            if !of_u && !(is_upper_ascii(pa, 2, 6) && !is_upper_stop(pa)) { continue; }
        }
        if let Some(rest) = strip_prefix_ascii_ci(after, "of ") {
            let nw = without_article(rest).trim_start().split(|c: char| !c.is_alphabetic()).next().unwrap_or("");
            let gen_of = (noun.eq_ignore_ascii_case("act") && matches_ascii_ci(nw, &["parliament", "congress", "god", "state", "indemnity", "grace", "legislature", "assembly"]))
                || (matches_ascii_ci(noun, &["rule", "rules"]) && matches_ascii_ci(nw, &["law", "evidence", "court", "courts", "natural", "construction"]))
                || (noun.eq_ignore_ascii_case("code") && matches_ascii_ci(nw, &["conduct", "ethics", "practice"]));
            if !gen_of && nw.len() >= 3 && (starts_upper(nw) || noun.eq_ignore_ascii_case("code")) && !contains_ascii_ci(sole_title, nw.as_bytes()) { return Some(pu); }
        }
        if (noun.eq_ignore_ascii_case("directive") || is_dec) && (after.as_bytes().first().is_some_and(u8::is_ascii_digit) || (is_dec && starts_ascii_ci(after, &["no.", "no "]))) {
            let r = if is_dec { strip_prefix_ascii_ci(after, "no.").or_else(|| strip_prefix_ascii_ci(after, "no ")).map_or(after, str::trim_start) } else { after };
            let nt = r.split(|c: char| c.is_whitespace() || matches!(c, ',' | ')')).next().unwrap_or("");
            if nt.as_bytes().first().is_some_and(u8::is_ascii_digit) && !contains_ascii_ci(sole_title, nt.as_bytes()) { return Some(pu); }
        }
        let pw = last_alpha_word(pre);
        if is_dec {
            if matches_ascii_ci(pw, &["Commission", "Council", "Framework", "Implementing", "Parliament", "ECB", "EFTA"]) && !contains_ascii_ci(sole_title, pw.as_bytes()) { return Some(pu); }
            continue;
        }
        if pw.len() >= 3 && starts_upper(pw) && !is_generic_leg_pre_cap(pw, 2) && !contains_ascii_ci(sole_title, pw.as_bytes()) { return Some(pu); }
    }
    None
}

fn other_same_noun_in_para(text: &str, clean: &str, alias_cid: Option<ClusterId>, at: u32, is_exp: bool, rs: &ResolveScratch) -> bool {
    let Some((nid, _)) = head_leg_noun_id(clean) else { return false };
    let (list, max_p) = (&rs.leg_noun_map[nid as usize], if is_exp { 400u32 } else { 1_200u32 });
    let alias_last = list.iter().filter(|s| Some(s.1) == alias_cid).map(|s| s.3).max().unwrap_or(0);
    list.iter().any(|&(_, cid, _, lb)| Some(cid) != alias_cid && lb <= at && if is_exp {
        at - lb <= max_p && text.get(lb as usize..at as usize).is_some_and(|g| !has_blank_line(g) && !g.contains(';') && !has_sentence_break(g))
    } else { (at - lb <= max_p && text.get(lb as usize..at as usize).is_some_and(|g| !has_blank_line(g))) || (at - lb <= 3_500 && lb > alias_last) })
}

pub(super) fn is_generic_or_institutional_party(s: &str) -> bool {
    let t = s.trim().trim_end_matches('.');
    t.len() < 3 || generic_party(t)
        || matches_ascii_ci(t, &["ltd", "limited", "inc", "corp", "corporation", "co", "pty", "llc", "llp", "plc", "anor", "ors", "others", "another", "dpp", "ag", "r", "rex", "regina", "state", "republic", "people", "crown", "government", "minister", "commissioner", "secretary", "director", "attorney", "board", "commission", "tribunal", "court"])
        || t.split(|c: char| !c.is_alphabetic()).any(|w| matches_ascii_ci(w, &["court", "tribunal"]))
}

/// R4(a): logical `note_rank` visibility; conflicting explicit aliases abstain cleanly.
fn pick_unique_alias_info(slots: &[AliasSlot], at_order: u32, my_nr: Option<u32>, leg_only: bool, q_yr: Option<i16>, meta: &[CiteMeta]) -> Option<(u32, bool)> {
    for exp_only in [true, false] {
        let mut pick = UniquePicker::Empty;
        for s in slots {
            if !alias_visible(s, at_order, my_nr) || (exp_only && !s.explicit) || (leg_only && !s.authority.is_legislation()) { continue; }
            if q_yr.is_some_and(|qy| meta.get(s.head_cite as usize).and_then(|m| m.year_num).is_some_and(|hy| hy != qy)) { continue; }
            if !pick.push(s.head_cite) { break; }
        }
        match pick {
            UniquePicker::One(h) => return Some((h, exp_only)),
            UniquePicker::Conflict => return None,
            UniquePicker::Empty => {}
        }
    }
    None
}

fn other_statute_owns_pin_root_in_para(ctx: &Ctx<'_>, ci: usize, at: u32, alias_cid: Option<ClusterId>, is_exp: bool, rs: &ResolveScratch) -> bool {
    let max_d = if is_exp { 600 } else { 1_200 };
    ctx.pins_of(ci).iter().any(|pin| {
        let Some((k, rh, dist, _)) = provision_root_key(pin, ctx.pin_buf) else { return false };
        let Some(&tr) = rs.root_owners.get(&(k, rh)) else { return false };
        ((!is_exp || (dist && ctx.opts.resolution_tier == Tier::Safest)) && tr.doc_unique.is_some_and(|(_, uc)| Some(uc) != alias_cid))
            || (Some(tr.latest_cid) != alias_cid && tr.latest_byte <= at && at - tr.latest_byte <= max_d && ctx.same_para(tr.latest_byte, at))
    })
}

fn lookup_name_hash(rs: &ResolveScratch, h: u64, lf: Option<bool>) -> Option<Option<u32>> {
    let mut pick = UniqueByKey::Empty;
    for s in rs.name_map.get(&h)? { if lf.is_none_or(|wl| s.authority.is_legislation() == wl) && !pick.push(s.head_cite, s.cluster_id) { return Some(None); } }
    pick.finish_val().map(Some)
}

fn lookup_by_name_strict(ctx: &Ctx<'_>, raw: &str, at_order: u32, my_nr: Option<u32>, lf: Option<bool>, env: &mut Env<'_, '_, '_>) -> Option<u32> {
    let col = collapse_spaced_ocr_letters(raw);
    let clean = normalize_ref_name(strip_author_role_suffix(col.as_deref().unwrap_or(raw)));
    if !is_usable_lookup_name(clean, lf) { return None; }
    let fk = env.fold.fold_words(clean);
    if let Some(h) = env.rs.alias_map.get(&fk.hash).and_then(|sl| pick_unique_alias_info(sl, at_order, my_nr, lf == Some(true), None, env.meta).map(|(h, _)| h)) { return Some(h); }
    if let Some(r) = lookup_name_hash(env.rs, fk.hash, lf) { return r; }
    let pc = clean_party_ref(clean);
    if pc.len() >= 3 && pc != clean { let a = env.fold.fold_words(pc); if a.hash != fk.hash { if let Some(r) = lookup_name_hash(env.rs, a.hash, lf) { return r; } } }
    if lf == Some(true) {
        let stem = fold_leg_singular_words(env.fold, clean);
        if stem.hash != fk.hash && stem.len >= 4 { if let Some(r) = lookup_name_hash(env.rs, stem.hash, lf) { return r; } }
        if clean.contains(' ') { // C1b: canonicalized & jur-stripped fallback preserving jur_hash conflict guard.
            let (cf, jopt) = leg_title_hashes(env.fold, clean);
            if cf.hash != fk.hash && cf.hash != stem.hash && cf.len >= 4 { if let Some(r) = lookup_name_hash(env.rs, cf.hash, lf) { return r; } }
            if let Some(jf) = jopt {
                let qj = explicit_title_jur(clean);
                if let Some(h) = unique_name_by(env.rs, jf.hash, |s| s.authority.is_legislation() && qj.is_none_or(|q| explicit_title_jur(ctx.title(env.meta, s.head_cite as usize)) == Some(q))) { return Some(h); }
            }
        }
    }
    let style_ok = |hc: u32, needle: &str| { let st = ctx.cites[hc as usize].style.map_or("", |sp| sp.slice(ctx.text)); st.is_empty() || contains_ascii_ci(st, needle.as_bytes()) };
    if let Some((pl, df)) = extract_party_slices(clean) {
        for (p, other) in [(df, pl), (pl, df)] {
            let pcl = normalize_ref_name(clean_party_ref(p));
            if is_generic_or_institutional_party(pcl) { continue; }
            let (pf, ocl) = (env.fold.fold_words(pcl), Some(normalize_ref_name(clean_party_ref(other))).filter(|o| !is_generic_or_institutional_party(o)));
            if let Some(h) = unique_name_by(env.rs, pf.hash, |s| s.authority == Authority::Case && ocl.is_none_or(|oc| style_ok(s.head_cite, oc))) { return Some(h); }
        }
    } else if lf != Some(true) {
        fn distinct_last(s: &str) -> Option<&str> { s.split_whitespace().last().filter(|w| w.len() >= 4 && leg_noun_id(w).is_none() && !is_generic_or_institutional_party(w)) }
        if let Some((bc, ac)) = clean.split_once(',') {
            let sn = distinct_last(normalize_ref_name(strip_author_role_suffix(bc)));
            if let Some(h) = sn.and_then(|w| unique_name_by(env.rs, fold_word_hash(w), |s| !s.authority.is_legislation())) { return Some(h); }
            let acc = normalize_ref_name(ac);
            if acc.len() >= 8 { let af = env.fold.fold_words(acc); if let Some(h) = unique_name_by(env.rs, af.hash, |s| !s.authority.is_legislation() && sn.is_none_or(|w| style_ok(s.head_cite, w))) { return Some(h); } }
        }
        if clean.split_whitespace().count() <= 3 {
            if let Some(lw) = distinct_last(clean) {
                let has_pre = clean.contains(' ');
                return unique_name_by(env.rs, fold_word_hash(lw), |s| !s.authority.is_legislation() && !(has_pre && s.authority == Authority::Case && {
                    let st = ctx.cites[s.head_cite as usize].style.map_or("", |sp| sp.slice(ctx.text));
                    !st.is_empty() && !clean.split_whitespace().take_while(|&w| !std::ptr::eq(w, lw)).all(|pw| { let pwc = pw.trim_matches(|c: char| !c.is_alphabetic()); pwc.len() < 3 || matches_ascii_ci(pwc, &["the", "and", "for", "van", "von", "bin", "binti"]) || contains_ascii_ci(st, pwc.as_bytes()) })
                }));
            }
        }
    }
    None
}

fn lookup_unique_endnote_authority(raw: &str, lf: Option<bool>, require_note: bool, env: &mut Env<'_, '_, '_>) -> Option<u32> {
    let clean = normalize_ref_name(raw);
    if !is_usable_lookup_name(clean, lf) { return None; }
    let fk = env.fold.fold_words(clean);
    if let Some(slots) = env.rs.alias_map.get(&fk.hash) {
        for exp_only in [true, false] {
            if let Some(h) = UniqueByKey::pick_unique(slots.iter().filter(|s| (!exp_only || s.explicit) && lf.is_none_or(|wl| s.authority.is_legislation() == wl) && (!require_note || env.meta[s.head_cite as usize].note_idx.is_some())).map(|s| (s.head_cite, s.cluster_id))) { return Some(h); }
        }
    }
    let fks = env.fold.fold_words(if lf == Some(true) { strip_leg_title(raw) } else { clean });
    for hk in [fk.hash, fks.hash] {
        let Some(slots) = env.rs.name_map.get(&hk) else { continue };
        let mut uniq = UniqueByKey::Empty;
        for s in slots.iter().filter(|s| lf.is_none_or(|wl| s.authority.is_legislation() == wl) && !is_synth(s.cluster_id)) {
            if require_note && env.meta[s.head_cite as usize].note_idx.is_none() { uniq = UniqueByKey::Conflict; break; }
            if !uniq.push(s.head_cite, s.cluster_id) { break; }
        }
        if let Some(h) = uniq.finish_val() { return Some(h); }
    }
    None
}
fn strip_author_role_suffix(s: &str) -> &str {
    let base = split_trailing_paren(s).filter(|&(_, i)| { let ic = i.trim().trim_end_matches('.'); (1..=4).contains(&ic.len()) && (matches_ascii_ci(ic, &["ed", "eds", "dir", "dirs"]) || (ic.len() == 1 && ic.as_bytes()[0].is_ascii_alphabetic())) }).map_or(s.trim(), |(b, _)| b.trim_end());
    ["et al.", "et al"].iter().find_map(|&suf| strip_suffix_ascii_ci(base, suf)).map_or(base, |b| b.trim_end_matches([',', ' ']))
}
fn is_jur_or_org_prefix(skipped: &str) -> bool {
    let (st, wc, mut lbuf) = (skipped.trim(), skipped.split_whitespace().count(), [0u8; 64]);
    st.is_empty() || (wc <= 3 && (explicit_title_jur(st).is_some() || matches_ascii_ci(st, &["united nations", "un", "international", "european", "european union", "eu", "african", "african union", "commonwealth", "federal", "state", "provincial", "national", "inter american", "council of europe"])
        || (wc == 1 && ascii_lower_buf(st, &mut lbuf).is_some_and(|lo| in_word_list("trailing_jurisdictions", lo) || in_word_list("leading_jurisdictions", lo) || word_map_get("demonyms", lo).is_some()))))
}
fn lookup_unique_leg_phrase(ctx: &Ctx<'_>, query: &str, q_yr: Option<i16>, at: u32, env: &mut Env<'_, '_, '_>) -> Option<u32> {
    let (q_nid, q_fk) = (head_leg_noun_id(query).map(|(id, _)| id), env.fold.fold_words(query));
    let qb = env.fold.as_str(q_fk).as_bytes();
    if !(8..=160).contains(&qb.len()) { return None; }
    let mut q_buf = [0u8; 160]; q_buf[..qb.len()].copy_from_slice(qb);
    let (qs, mut uniq) = (std::str::from_utf8(&q_buf[..qb.len()]).ok()?, UniqueByKey::Empty);
    let mut chk = |h: u32, cid: ClusterId, cy: Option<i16>, fold: &mut FoldArena| -> bool {
        if is_synth(cid) || ctx.cites[h as usize].full_span.end > at || (q_yr.is_some() && cy.is_some() && q_yr != cy) { return true; }
        let rt = ctx.title(env.meta, h as usize);
        if is_amendment_text(rt) { return true; }
        let st = strip_leg_title(rt);
        if q_yr.is_none() && norm::is_year_first_generic_code(rt, st) { return true; }
        if st.len() < qs.len() { return true; }
        let hf = fold.fold_words(st); let hs = fold.as_str(hf);
        find_whole_phrase(hs, qs).is_none_or(|p| (p != 0 && !is_jur_or_org_prefix(&hs[..p])) || uniq.push(h, cid))
    };
    if let Some(nid) = q_nid { for &(h, cid, cy, _) in &env.rs.leg_noun_map[nid as usize] { if !chk(h, cid, cy, env.fold) { return None; } } }
    else { for &(_, h, cid, _) in &env.rs.dedup_leg_clusters { if !chk(h, cid, env.meta[h as usize].year_num, env.fold) { return None; } } }
    uniq.finish_val()
}

#[inline] fn is_non_surname_org_word(w: &str) -> bool { matches_ascii_ci(w, &["group", "services", "holdings", "company", "association", "authority", "council", "society", "trust", "fund", "bank", "department", "office", "agency", "center", "centre", "institute", "university", "hospital", "police", "district", "county", "city", "town", "village", "province", "territory", "union", "party", "club", "church", "school", "college", "committee", "canada", "america", "australia", "zealand", "england", "wales", "ireland", "scotland", "india", "kenya", "nigeria", "africa", "singapore", "malaysia", "states", "kingdom", "republic", "enterprises", "industries", "systems", "solutions", "partners", "properties", "investments", "management", "international", "national", "general", "insurance", "financial", "capital", "construction", "development", "engineering", "transport", "energy", "power", "water", "health"]) }
#[inline] fn is_non_given_name_first_word(w: &str) -> bool { matches_ascii_ci(w, &["the", "re", "ex", "in", "attorney", "solicitor", "director", "minister", "secretary", "commissioner", "president", "chief", "lord", "royal", "national", "federal", "canadian", "british", "american", "australian", "irish", "indian", "south", "north", "east", "west", "new", "united", "general", "public", "private", "first", "second", "central", "city", "county", "state", "local", "high", "supreme", "bank", "board", "commission", "council", "department", "office", "authority", "society", "association", "university", "hospital"]) }
#[inline] fn is_generic_procedural_alias(clean: &str) -> bool { !clean.contains(' ') && matches_ascii_ci(clean, &["award", "judgment", "judgement", "decision", "order", "report", "opinion", "ruling", "brief", "memorandum", "motion", "petition", "reply"]) }

fn longest_distinctive_needle(raw: &str) -> Option<&[u8]> {
    let (b, mut best, mut i): (&[u8], Option<&[u8]>, usize) = (raw.as_bytes(), None, 0);
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || matches!(b[i], b',' | b';' | b':' | b'(' | b')' | b'[' | b']' | b'.')) { i += 1; }
        let s = i; while i < b.len() && !(b[i].is_ascii_whitespace() || matches!(b[i], b',' | b';' | b':' | b'(' | b')' | b'[' | b']' | b'.')) { i += 1; }
        let t = &b[s..i];
        if t.len() >= 4 && t.iter().all(u8::is_ascii_alphabetic) && std::str::from_utf8(t).is_ok_and(|w| !matches_ascii_ci(w, &["from", "with", "into", "that", "this", "case", "note", "supra", "above", "below", "court", "state"])) && best.is_none_or(|p| t.len() > p.len()) { best = Some(t); }
    }
    best
}

struct SupraQuery { clean_buf: FoldBuf, q_hash: u64, q_buf: FoldBuf, needle: [u8; 32], needle_len: u8, req_disambig: Option<u8> }
impl SupraQuery {
    #[inline] fn clean(&self) -> &str { self.clean_buf.as_str() }
    #[inline] fn needle(&self) -> Option<&[u8]> { (self.needle_len > 0).then_some(&self.needle[..self.needle_len as usize]) }
}
fn prepare_supra_query(raw: &str, fold: &mut FoldArena) -> Option<SupraQuery> {
    let col = collapse_spaced_ocr_letters(raw);
    let eff = col.as_deref().unwrap_or(raw);
    let clean = normalize_ref_name(strip_author_role_suffix(eff));
    if clean.len() < 2 { return None; }
    let q_fk = fold.fold_words(clean);
    let (mut needle, mut needle_len) = ([0u8; 32], 0u8);
    if let Some(nd) = longest_distinctive_needle(eff).filter(|nd| nd.len() <= needle.len()) {
        needle[..nd.len()].copy_from_slice(nd);
        needle_len = nd.len() as u8;
    }
    let req_disambig = split_trailing_paren(eff).map(|(_, i)| i.trim()).filter(|i| i.len() == 1 && i.as_bytes()[0].is_ascii_alphabetic()).map(|i| i.as_bytes()[0].to_ascii_lowercase());
    Some(SupraQuery { clean_buf: FoldBuf::from_str(clean), q_hash: q_fk.hash, q_buf: FoldBuf::from_str(fold.as_str(q_fk)), needle, needle_len, req_disambig })
}
#[inline] fn style_matches_author_prefix(text: &str, style: Option<ByteSpan>, query: &str) -> bool {
    let Some(sp) = style else { return false };
    let ss = sp.slice(text);
    let pfx = &ss[..ss.find(['\u{2018}', '\u{201c}', '"', ',']).unwrap_or(ss.len())];
    pfx.trim().len() >= 2 && normalize_ref_name(query).split(|c: char| !c.is_alphabetic())
        .filter(|w| w.len() >= 2 && !matches_ascii_ci(w, &["the", "and", "for", "van", "von", "der", "den", "del", "des", "les"]))
        .any(|w| pfx.split(|c: char| !c.is_alphabetic()).any(|pw| pw.eq_ignore_ascii_case(w)))
}

fn match_name_in_note(ctx: &Ctx<'_>, q: &SupraQuery, nu: usize, check_maps: bool, env: &mut Env<'_, '_, '_>) -> Option<(u32, bool, bool)> {
    let (meta, fold, rs) = (&*env.meta, &mut *env.fold, &*env.rs);
    let note_cites = &rs.note_cites[nu];
    if note_cites.is_empty() { return None; }
    let (clean, q_hash, q_str) = (q.clean(), q.q_hash, q.q_buf.as_str());
    let resolve_nc = |pci: u32| -> Option<(u32, bool)> {
        if meta[pci as usize].form == Form::Full { (!rs.cite_own_part[pci as usize].is_some_and(|pi| ctx.is_embedded_part(pi))).then(|| (ctx.head(meta, pci), true)) }
        else { rs.results[pci as usize].antecedent.filter(|_| !rs.cite_own_part[pci as usize].is_some_and(|pi| !ctx.parts[pi as usize].is_reference_only)).map(|a| (ctx.head(meta, a), false)) }
    };
    let (mut ep, mut ed) = (UniquePicker::Empty, false);
    let (mut dp, mut tp, mut sd, mut stp) = (UniquePicker::Empty, UniquePicker::Empty, UniquePicker::Empty, UniquePicker::Empty);
    for &pci in note_cites {
        if ctx.has_record(pci as usize) { continue; }
        let Some((h, d)) = resolve_nc(pci) else { continue };
        if !ep.is_conflict() && ctx.explicit_short_matches(meta, fold, h, q_hash) { ed |= d; ep.push(h); }
        let mut hit = check_maps && meta[h as usize].cluster_id.is_some_and(|cid| rs.alias_map.get(&q_hash).is_some_and(|sl| sl.iter().any(|s| s.cluster_id == cid)) || rs.name_map.get(&q_hash).is_some_and(|sl| sl.iter().any(|s| s.cluster_id == cid)));
        let mut sub = false;
        if let Some(st) = ctx.note_style(meta, h as usize) {
            let sf = fold.fold_words(st.slice(ctx.text)); let ss = fold.as_str(sf);
            if !hit { hit = ss == q_str || contains_whole_phrase(ss, q_str) || acronym_eq(strip_leg_title(st.slice(ctx.text)), clean, 2); }
            if !hit { sub = content_words_subset(ss, q_str); }
        }
        if hit { if d { dp.push(h); } else { tp.push(h); } }
        if sub { if d { sd.push(h); } else { stp.push(h); } }
    }
    if let Some(h) = ep.finish() { return Some((h, true, ed)); }
    let finish_dual = |d: UniquePicker<u32>, t: UniquePicker<u32>| if d.is_conflict() { Some(None) } else if let Some(h) = d.finish() { Some(Some((h, true))) } else if t.is_conflict() { Some(None) } else { t.finish().map(|h| Some((h, false))) };
    finish_dual(dp, tp).or_else(|| finish_dual(sd, stp)).flatten().map(|(h, d)| (h, false, d))
}

/// R10(c): keep distinctive 2–3 char non-stopwords (`OAU`, `WTO`, `ICC`, initials for `NSW` -> `New South Wales`)
/// and require `>= 1` non-`canonical_leg_noun` word.
fn content_words_subset(haystack: &str, query: &str) -> bool {
    let (mut matched, mut non_leg) = (0usize, 0usize);
    for w in query.split(' ').filter(|w| w.len() >= 2) {
        if matches!(w, "al" | "an" | "at" | "by" | "do" | "et" | "go" | "he" | "if" | "in" | "is" | "it" | "my" | "no" | "of" | "on" | "or" | "re" | "so" | "to" | "up" | "us" | "vs" | "we" | "all" | "and" | "are" | "but" | "can" | "did" | "for" | "get" | "got" | "had" | "has" | "her" | "him" | "his" | "how" | "its" | "let" | "may" | "new" | "not" | "now" | "off" | "old" | "one" | "our" | "out" | "own" | "per" | "put" | "saw" | "say" | "see" | "she" | "sub" | "the" | "too" | "two" | "use" | "van" | "von" | "was" | "way" | "who" | "why" | "yet" | "you" | "vol" | "art" | "sec" | "reg" | "par" | "opp" | "ors" | "eds" | "etc" | "from" | "with" | "into" | "that" | "this" | "case" | "note" | "supra" | "above" | "below" | "etal" | "anor" | "others" | "another" | "court" | "state" | "minister" | "queen" | "king") { continue; }
        let ok = contains_whole_phrase(haystack, w) || (w.is_ascii() && w.len() <= 3 && {
            let (ab, mut ws, mut pos) = (w.as_bytes(), [0u8; 3], 0usize);
            haystack.split(' ').filter(|x| !x.is_empty()).any(|hw| {
                let fb = hw.as_bytes()[0];
                if pos < ab.len() { ws[pos] = fb; pos += 1; } else { ws.copy_within(1..ab.len(), 0); ws[ab.len() - 1] = fb; }
                pos == ab.len() && ws[..ab.len()] == *ab
            })
        });
        if !ok { return false; }
        matched += 1; if canonical_leg_noun(w).is_none() { non_leg += 1; }
    }
    matched >= 1 && non_leg >= 1
}

#[inline] fn find_whole_phrase(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() { return None; }
    let (hb, mut s) = (haystack.as_bytes(), 0usize);
    while let Some(rel) = haystack[s..].find(needle) {
        let (p, e) = (s + rel, s + rel + needle.len());
        if (p == 0 || hb[p - 1] == b' ') && (e == hb.len() || hb[e] == b' ') { return Some(p); }
        s = p + 1;
    }
    None
}
#[inline] fn contains_whole_phrase(haystack: &str, needle: &str) -> bool { find_whole_phrase(haystack, needle).is_some() }

fn match_name_in_note_parts(ctx: &Ctx<'_>, q: &SupraQuery, note_parts: &[u32], meta: &[CiteMeta], fold: &mut FoldArena, prefer_host: bool) -> Option<(u32, Option<u32>)> {
    if note_parts.is_empty() { return None; }
    let (q_hash, q_str, needle, req_d) = (q.q_hash, q.q_buf.as_str(), q.needle(), q.req_disambig);
    let (mut exp, mut pick, mut host_pick) = (UniqueByKey::Empty, UniquePicker::Empty, UniquePicker::Empty);
    for &pi in note_parts {
        let p = ctx.parts[pi as usize];
        if p.is_reference_only || p.is_prose_only { continue; }
        if !matches!(exp, UniqueByKey::Conflict) && p.explicit_short.is_some_and(|es| ctx.fold_norm_hash(fold, es) == q_hash) {
            let mc = p.first_cite.filter(|&fc| ctx.is_live_full(meta, fc) && ctx.explicit_short_matches(meta, fold, fc, q_hash));
            exp.push((pi, mc), pi);
        }
        let target_pick = if p.is_host_container { &mut host_pick } else { &mut pick };
        if !target_pick.is_conflict() && part_matches_query(ctx, p, q_str, needle, req_d, false, fold) {
            let mc = p.first_cite.filter(|&fc| ctx.is_live_full(meta, fc) && (
                ctx.style_of(meta, fc as usize).is_some_and(|st| { let sf = fold.fold_words(st.slice(ctx.text)); let ss = fold.as_str(sf); contains_whole_phrase(ss, q_str) || content_words_subset(ss, q_str) })
                || ctx.explicit_short_matches(meta, fold, fc, q_hash)));
            target_pick.push((pi, mc));
        }
    }
    exp.finish_val().or_else(|| if prefer_host { host_pick.finish().or_else(|| pick.finish()) } else { pick.finish().or_else(|| host_pick.finish()) })
}

#[inline] fn collapse_spaced_ocr_letters(raw: &str) -> Option<String> {
    let t = raw.trim(); let b = t.as_bytes();
    if b.len() < 5 || b[1] != b' ' { return None; }
    let (mut tot, mut single, mut low) = (0usize, 0usize, 0usize);
    for w in t.split(' ').filter(|w| !w.is_empty()) {
        tot += 1; let c = w.trim_end_matches([',', '.', ';', ':']);
        if c.len() == 1 && c.as_bytes()[0].is_ascii_alphabetic() { single += 1; if c.as_bytes()[0].is_ascii_lowercase() { low += 1; } }
    }
    if tot < 4 || single != tot || low < 2 { return None; }
    let mut out = String::with_capacity(t.len());
    for w in t.split(' ').filter(|w| !w.is_empty()) { if !out.is_empty() && w.as_bytes()[0].is_ascii_uppercase() { out.push(' '); } out.push_str(w); }
    Some(out)
}

fn locator_fits_authority(ctx: &Ctx<'_>, ci: usize, m: &CiteMeta, target: u32, reason: &str, meta: &[CiteMeta]) -> bool {
    let (tm, my_pins) = (meta[target as usize], ctx.pins_of(ci));
    if my_pins.is_empty() { return true; }
    match tm.authority {
        a if a.is_legislation() => {
            let is_eu = ctx.is_eu(target as usize);
            let is_un = m.form == Form::Ibid || matches!(ctx.cites[ci].kind, CiteKind::Ref(RefCite::BareProvision | RefCite::BareLocator));
            let ibid_p = m.form == Form::Ibid && contains_any_ascii_ci(ctx.cites[ci].full_span.slice(ctx.text), &[b"at para", b"at ["]);
            let mut plain_stat: Option<bool> = None;
            for pin in my_pins {
                match pin.kind {
                    // MUST NOT veto `Format::Code` (`ResolveTest.test_id_resolution#4`).
                    PinpointKind::Page if tm.format.is_none() => return false,
                    PinpointKind::Paragraph if tm.authority == Authority::Statute && !is_eu && (tm.format.is_none() || (ibid_p && tm.format == Some(Format::StatuteVolume))) => return false,
                    PinpointKind::Article if is_un && tm.authority == Authority::Statute && tm.language != Some("fr") && !is_eu => return false,
                    PinpointKind::Regulation | PinpointKind::Rule => {
                        if *plain_stat.get_or_insert_with(|| tm.authority == Authority::Statute && !is_eu && !contains_any_ascii_ci(ctx.title(meta, target as usize), &[b"code", b"rule", b"regulation", b"order", b"procedure"]))
                            && (pin.kind == PinpointKind::Regulation || (starts_ascii_ci(ctx.pin_slice(ci).trim_start(), &["rule", "r.", "r "]) && !ctx.members_of(target, meta).iter().any(|&mi| ctx.pins_of(mi as usize).iter().any(|x| x.kind == PinpointKind::Rule))))
                        { return false; }
                    }
                    PinpointKind::Section if m.form == Form::Ibid && tm.authority == Authority::Treaty && ctx.pin_slice(ci).contains('§') => return false,
                    _ => {}
                }
            }
            true
        }
        Authority::Webpage => {
            let non_pdf = !contains_ascii_ci(ctx.cites[target as usize].span.slice(ctx.text), b".pdf") && (m.form == Form::Ibid || ctx.style_of(meta, target as usize).is_none());
            !my_pins.iter().any(|p| (p.kind == PinpointKind::Page && non_pdf) || is_statute_pin_kind(p.kind))
        }
        Authority::Journal => {
            let ((pages, np), named_s) = (collect_pin_pages(my_pins), m.form == Form::Supra && ctx.cites[ci].style.is_some());
            let pv = named_s && (reason == "supra_confirmed_drift" || !ctx.cites[ci].style.is_some_and(|st| style_matches_author_prefix(ctx.text, ctx.style_of(meta, target as usize), st.slice(ctx.text))));
            // R10(b): veto Article on Authority::Journal.
            if my_pins.iter().any(|p| is_statute_pin_kind(p.kind) || (p.kind == PinpointKind::Paragraph && (m.form == Form::Ibid || pv))) { return false; }
            if np > 0 { if let CiteKind::Sec(SecCite::Journal { page: Some(fp), .. }) = ctx.cites[target as usize].kind {
                if let Some(fpg) = NormalizedPin::leading_u32(fp.slice(ctx.text)) { return pages_in_range(&pages[..np], fpg, !named_s, if named_s { 250 } else { 150 }); }
            } }
            true
        }
        Authority::Case => {
            let ((pages, np), is_us) = (collect_pin_pages(my_pins), tm.jurisdiction.is_some_and(|j| j == "us" || j.starts_with("us-")));
            let pin_raw = ctx.pin_slice(ci);
            let sec_g = !is_us && pin_raw.contains('§') && !pin_raw.contains('.') && !pin_raw.contains('(');
            if my_pins.iter().any(|p| PROV_KINDS.contains(&p.kind) && !(p.kind == PinpointKind::Section && sec_g)) { return false; }
            if np == 0 || (m.form == Form::Supra && ctx.cites[ci].style.is_some()) || !matches!(m.form, Form::Ibid | Form::Supra | Form::Reference) { return true; }
            let named_ref_bare_at = m.form == Form::Reference && ctx.cites[ci].style.is_some()
                && !contains_any_ascii_ci(pin_raw, &[b"page", b"p.", b"pp."]);
            let (mut any_rep, mut fits) = (false, false);
            let max_off = if is_us { 150 } else { 200 };
            ctx.for_each_member(target, meta, |mi| {
                if meta[mi as usize].format != Some(Format::Reporter) { return; }
                if let CiteKind::Case(CaseCite::Reporter { page, .. }) = ctx.cites[mi as usize].kind {
                    let ps = page.slice(ctx.text);
                    if ps.bytes().all(|b| matches!(b, b'_' | b'-')) { any_rep = true; return; }
                    if !ps.contains('-') { if let Some(fpg) = NormalizedPin::leading_u32(ps) { any_rep = true; if pages_in_range(&pages[..np], fpg, !named_ref_bare_at, max_off) { fits = true; } } }
                }
            });
            !any_rep || fits
        }
        _ => true,
    }
}

fn lookup_unique_part_alias(alias_h: u64, cur_ni: Option<u32>, at: u32, early: bool, rs: &ResolveScratch) -> Option<u32> {
    UniquePicker::pick_unique(rs.part_alias_map.get(&alias_h)?.iter().filter(|&&(_, p_ni, ab)| rs.is_prior_note(early, cur_ni, p_ni, ab, at)).map(|&(pi, _, _)| pi))
}
enum CourtTagMatch { Hit(u32), Mismatch, NoTag }
fn lookup_case_with_court_tag(ctx: &Ctx<'_>, ci: usize, name_raw: &str, env: &mut Env<'_, '_, '_>) -> CourtTagMatch {
    let is_ct = |s: &str, max_len: usize| !s.is_empty() && s.len() <= max_len && ctx.reg.surface_court_run(s).next().is_some();
    let Some(ct_s) = ctx.parens_of(ci).iter().map(|p| p.content.slice(ctx.text).trim()).find(|s| is_ct(s, 24))
        .or_else(|| inline_paren_after(ctx, ci, 28).filter(|s| is_ct(s, 20))) else { return CourtTagMatch::NoTag };
    let clean = normalize_ref_name(name_raw);
    let Some(slots) = (clean.len() >= 3).then(|| env.rs.name_map.get(&env.fold.fold_words(clean).hash)).flatten() else { return CourtTagMatch::Mismatch };
    let ct_ok = |idx: u32| env.meta[idx as usize].court_row.is_some_and(|cr| ctx.reg.surface_court_run(ct_s).any(|ct| ct.row_id() == cr));
    UniqueByKey::pick_unique(slots.iter().filter(|s| s.authority == Authority::Case).filter_map(|s| {
        ct_ok(s.head_cite).then_some((s.head_cite, s.cluster_id)).or_else(|| ctx.history.iter().find_map(|e| {
            let o = if e.from == s.head_cite { e.to } else if e.to == s.head_cite { e.from } else { return None };
            ((o as usize) < env.meta.len() && !env.meta[o as usize].dropped && ct_ok(o)).then(|| (o, env.meta[o as usize].cluster_id.unwrap_or(ClusterId(o))))
        }))
    })).map_or(CourtTagMatch::Mismatch, CourtTagMatch::Hit)
}

fn detect_confirmed_note_drift(ctx: &Ctx<'_>, env: &mut Env<'_, '_, '_>) -> Option<isize> {
    if ctx.notes.len() < 6 { return None; }
    let (mut votes, mut checked) = ([0u16; 25], 0usize);
    let note_has = |nu: usize, q: &SupraQuery, env: &mut Env<'_, '_, '_>| match_name_in_note(ctx, q, nu, false, env).is_some() || match_name_in_note_parts(ctx, q, &env.rs.note_parts[nu], env.meta, env.fold, false).is_some();
    for (ci, c) in ctx.cites.iter().enumerate() {
        if checked >= 24 { break; }
        if env.meta[ci].dropped || env.meta[ci].form != Form::Supra { continue; }
        let (Some(st_sp), CiteKind::Ref(RefCite::Supra { note: Some(tnum), .. })) = (c.style, c.kind) else { continue };
        let Some(tni) = env.rs.note_num_fast(tnum, ctx.cur_seq(&env.meta[ci])) else { continue };
        let u = tni as usize; checked += 1;
        let Some(q) = prepare_supra_query(st_sp.slice(ctx.text), env.fold).filter(|q| !note_has(u, q, env)) else { continue };
        let mut uniq_d = UniquePicker::Empty;
        for d in -12isize..=12isize {
            let nb = u as isize + d;
            if d != 0 && nb >= 0 && (nb as usize) < ctx.notes.len() && ctx.notes[nb as usize].sequence == ctx.notes[u].sequence && env.meta[ci].note_idx != Some(nb as u32) && note_has(nb as usize, &q, env) && !uniq_d.push(d) { break; }
        }
        if let Some(d) = uniq_d.finish() { votes[(d + 12) as usize] = votes[(d + 12) as usize].saturating_add(1); }
    }
    let (best, tied) = pick_ranked(votes.iter().enumerate().filter(|&(_, &v)| v >= 2).map(|(idx, &v)| (idx as isize - 12, v)));
    (!tied).then_some(best).flatten()
}

fn pinpoints_within_extent(ctx: &Ctx<'_>, target: u32, ci: usize, meta: &[CiteMeta], rs: &ResolveScratch) -> bool {
    let Some(tk) = meta[target as usize].own_key.as_str(ctx.key_buf) else { return true };
    let owned_reg;
    let ext: &Extent = if let Some(&ei) = rs.extent_map.get(&fold_word_hash(tk)) { &ctx.opts.extents[ei] } else if let Some(re) = crate::extents::registered(tk) { owned_reg = re; &owned_reg } else { return true };
    !ctx.pins_of(ci).iter().any(|pin| pin.last_num.or(pin.first_num).map(u64::from).is_some_and(|num| match pin.kind {
        PinpointKind::Page => ext.last_page.is_some_and(|m| num > m),
        PinpointKind::Paragraph => ext.paragraphs.is_some_and(|m| num > m),
        PinpointKind::Section | PinpointKind::Subsection => ext.sections.is_some_and(|[lo, hi]| num < lo || num > hi),
        _ => false,
    }))
}
