//! Cut B Stage 3b: Zero-allocation typed identity, canonical `AuthorityKey` generation,
//! adjacent parallel grouping, and single `UnionFind` authority clustering.

use crate::aliases::AliasRowHandle;
use crate::fx::{FxMap, FxSet};
use crate::key::{
    chapter_number, expand_two_digit_year, has_ascii_word_ci, named_constitution,
    write_structural_key, KeyWriter, StructuralKeyInput,
};
use crate::model::{Authority, Form, Format, NoteRange, ParentheticalKind};
use crate::parallel::{country_of, is_omitted_vol1, is_ukpc_apex, same_country};
use crate::registry::{self, Court, Journal, Registry, Reporter, ReporterKind, SeriesKind};
use crate::text::{
    ascii_lower_buf, contains_any_ascii_ci, contains_ascii_ci, ends_ascii_ci, find_ascii_ci,
    fold_eq, four_digit_year_str, has_blank_line, is_year_bytes, jurisdiction_within,
    matches_ascii_ci, rfind_ascii_ci, starts_ascii_ci, strip_prefix_ascii_ci,
    title_initials_match, window_end, window_start, within_edit_distance,
    word_list, word_map_get,
};
use crate::v2::identity::{canonical_jur_id, extract_party_slices, is_jur_paren_text, jur_from_paren};
use crate::v2::ir::{ByteSpan, CaseCite, CiteKind, LegCite, ParsedCite, ParsedParen, RefCite, SecCite};
use crate::v2::lex::{tok_flags, DocScan, TokKind};
use crate::v2::link::norm::{
    canonical_leg_noun, clean_party_ref, contrasts_with_dated_version, fmt_u16_4, fnv1a64, fold_leg_singular_stem,
    fold_word_hash, for_each_leg_acronyms, has_contrasting_leg_modifier, head_leg_noun_id,
    in_single_quoted_title, is_amendment_text, is_body_or_non_statute_acr, is_generic_code_title,
    is_generic_yearless_leg, is_ordinal_word, normalize_ref_name, strip_leg_title, FoldArena, FoldKey, NormalizedPin, StackBuf,
    FNV_OFFSET, FNV_PRIME,
};
use crate::v2::link::{clear_fx_map, BucketPool, UniqueByKey, UniquePicker};
use crate::{Options, UnitKind};

const MIX_A: u64 = 0x9e37_79b9_7f4a_7c15;
const MIX_B: u64 = 0xbf58_476d_1ce4_e5b9;
const MIX_C: u64 = 0x517c_c1b7_2722_0a95;
const FR_SERIES: &[&str] = &["lrc", "lc", "lrq", "rlrq", "lq", "dors", "tr", "ccq", "rrq", "lro", "lo", "lrm", "cplm", "lm", "lrnb", "lnb", "lrtno", "ltno", "rtnu"];
const TREATY_REPRINT_TAGS: &[&str] = &["I.L.M", "ILM", "U.N.T.S", "UNTS", "Can. T.S.", "CTS", "E.T.S", "ETS", "A.J.I.L", "AJIL", "L.N.T.S", "LNTS", "C.T.S"];
const EXTRA_GENERIC_CODES: &[&str] = &["code of civil procedure", "rules of court", "internal revenue code"];
const LEG_NUM_JURS: &[&str] = &["nz", "ie", "uk", "uk-sc", "uk-ni"];
const FR_REPORTERS: &[&str] = &["rcs", "rcf", "cf", "rjq", "rdfq", "rdj", "be", "rl", "rjdt", "je", "rdi"];
const PARTY_MAP: &[(&str, &str)] = &[("limited", "ltd"), ("corporation", "corp"), ("company", "co"), ("ag", "attorney general"), ("pp", "public prosecutor"), ("hma", "hm advocate")];
const U_ABBR: &[(&str, &str)] = &[("k", "uk"), ("s", "us"), ("n", "un")];
const REPUBLIC_MID_TAILS: &[&str] = &["democratic socialist republic of ", "united republic of ", "people republic of ", "federal republic of ", "republic of "];
const DOCKET_MAP: &[(&str, &str)] = &[("misc", "miscellaneous"), ("wppil", "writ petition pil"), ("civ", "civil"), ("crim", "criminal"), ("app", "appeal"), ("appl", "application"), ("comm", "commercial"), ("const", "constitutional"), ("cause", "case")];
const DB_JUR: &[(&[&str], &str)] = &[(&["eKLR"], "ke"), (&["G.R", "GR", "A.M", "AM"], "ph"), (&["MANU"], "in")];
type RegnalRow = (&'static [&'static str], &'static [(u8, i16)]);
const REGNAL_TBL: &[RegnalRow] = &[
    (&["hen", "henry"], &[(8, 1509)]), (&["edw", "edward"], &[(6, 1547), (7, 1901), (8, 1936)]),
    (&["mar", "mary"], &[(0, 1553), (1, 1553)]), (&["eliz", "elizabeth"], &[(1, 1558), (2, 1952)]),
    (&["jac", "jas", "james"], &[(1, 1603), (2, 1685)]), (&["cha", "car", "charles"], &[(1, 1625), (2, 1649)]),
    (&["will", "william", "wm"], &[(0, 1689), (3, 1689), (4, 1830)]), (&["anne", "ann"], &[(0, 1702), (1, 1702)]),
    (&["geo", "george"], &[(1, 1714), (2, 1727), (3, 1760), (4, 1820), (5, 1910), (6, 1936)]), (&["vict", "victoria", "vic"], &[(0, 1837), (1, 1837)]),
];

type ChapEntry = Option<(KeySlice, Option<ByteSpan>)>;
type OcrKey = (Option<&'static str>, u64, Option<i16>, u64);
type RegnalRec = (u32, i16, i16, Option<i16>);
type UscPosRec = (u32, Option<u64>);
type RepRunCache<'a> = Option<&'a [Option<(Reporter, &'static str)>]>;

/// Compact 4-byte cluster identifier inside a document.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ClusterId(pub u32);

/// Compact `(start, len)` slice into `Scratch::key_buf`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct KeySlice { pub start: u32, pub len: u16 }

impl KeySlice {
    pub const EMPTY: Self = Self { start: 0, len: 0 };
    #[inline] pub const fn is_empty(self) -> bool { self.len == 0 }
    #[inline] fn from_bounds(start: usize, end: usize) -> Self { Self { start: start as u32, len: (end - start).min(u16::MAX as usize) as u16 } }
    #[inline] pub fn as_str(self, buf: &str) -> Option<&str> { (self.len != 0).then(|| &buf[self.start as usize..self.start as usize + self.len as usize]) }
}

/// Zero-alloc typed identity & clustering metadata computed once per `ParsedCite`.
#[derive(Clone, Copy, Debug)]
pub struct CiteMeta {
    pub authority: Authority, pub form: Form, pub format: Option<Format>, pub jurisdiction: Option<&'static str>,
    pub language: Option<&'static str>, pub court_row: Option<u16>, pub reporter_row: Option<u16>,
    pub reporter_canonical: Option<&'static str>, pub series_row: Option<u16>, pub journal_row: Option<u16>,
    pub year_num: Option<i16>, pub ambiguous: bool, pub alias_backed: bool,
    pub own_key: KeySlice, pub structural_key: KeySlice, pub(crate) alias_row: Option<AliasRowHandle>,
    pub parallel_group: Option<u32>, pub cluster_id: Option<ClusterId>, pub note_idx: Option<u32>,
    pub unit_kind: Option<UnitKind>, pub in_quote: bool, pub in_caption: bool, pub in_authority_list: bool,
    pub dropped: bool, pub inherited_style: Option<ByteSpan>, pub inherited_short: Option<ByteSpan>,
    pub inherited_chapter: Option<ByteSpan>, pub anchor_title: Option<ByteSpan>, pub anchor_mention: Option<ByteSpan>,
    pub parallel_full_end: u32, pub borrowed_reason: u8,
}

impl Default for CiteMeta {
    fn default() -> Self {
        Self {
            authority: Authority::Unknown, form: Form::Full, format: None, jurisdiction: None, language: None,
            court_row: None, reporter_row: None, reporter_canonical: None, series_row: None, journal_row: None,
            year_num: None, ambiguous: false, alias_backed: false, own_key: KeySlice::EMPTY,
            structural_key: KeySlice::EMPTY, alias_row: None, parallel_group: None, cluster_id: None,
            note_idx: None, unit_kind: None, in_quote: false, in_caption: false, in_authority_list: false,
            dropped: false, inherited_style: None, inherited_short: None, inherited_chapter: None,
            anchor_title: None, anchor_mention: None, parallel_full_end: 0, borrowed_reason: 0,
        }
    }
}

/// Compact document-level authority cluster (zero per-cluster heap allocations!).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuthorityCluster {
    pub id: ClusterId, pub head_cite: u32, pub style: Option<ByteSpan>,
    pub authority: Authority, pub jurisdiction: Option<&'static str>,
    pub court_id: Option<u16>, pub reporter_id: Option<u16>, pub year: Option<i16>,
    pub keys_start: u32, pub keys_len: u16, pub members_start: u32, pub members_len: u16,
}

/// Cached legislation canonicalization metadata computed once per cluster in `cluster_all` and reused by `resolve_all`.
#[derive(Clone, Copy, Default)]
pub struct ClusterLegInfo {
    pub canon_fk: FoldKey, pub jur_fk: FoldKey, pub jur_hash: u64, pub head_noun_id: u8, pub is_amendment: bool,
}

/// Tracks a unique dated citation per hash key (`u32::MAX` sentinel on conflict).
#[derive(Default)]
struct UniqueDated(FxMap<u64, (u32, i16)>);

impl UniqueDated {
    #[inline] fn clear(&mut self) { clear_fx_map(&mut self.0); }
    #[inline] fn record(&mut self, key: u64, ci: u32, yr: i16, same: impl FnOnce(u32, i16) -> bool) {
        self.0.entry(key).and_modify(|s| { if s.0 != u32::MAX && !same(s.0, s.1) { s.0 = u32::MAX; } }).or_insert((ci, yr));
    }
    #[inline] fn get(&self, key: u64) -> Option<u32> { self.0.get(&key).copied().filter(|&(d, _)| d != u32::MAX).map(|(d, _)| d) }
}

/// Copyable immutable view bundled across `cluster_all` sub-passes.
#[derive(Clone, Copy)]
struct ClusterView<'a> {
    text: &'a str, options: &'a Options, cites: &'a [ParsedCite],
    meta: &'a [CiteMeta], key_buf: &'a str, reg: &'a Registry,
}
impl<'a> ClusterView<'a> {
    #[inline] fn key(&self, i: usize) -> Option<&'a str> { self.meta[i].own_key.as_str(self.key_buf) }
}

/// Pick state bundled to keep registry pickers concise.
struct PickCtx<'a> { options: &'a Options, jm: crate::v2::parse::JurMask, prio_fast: Option<u32>, ambiguous: &'a mut bool, dropped: &'a mut bool }
impl PickCtx<'_> {
    #[inline(always)] fn reads_jur(&self, jur: Option<&str>) -> bool { reads_jur_fast(self.jm, self.options, jur) }
}
#[inline(always)] fn reads_jur_fast(jm: crate::v2::parse::JurMask, options: &Options, jur: Option<&str>) -> bool {
    if jm.is_all() { true }
    else if !jm.has_sub { jur.is_none_or(|j| jm.has(crate::v2::parse::JurMask::bit_for_jurisdiction(j))) }
    else { options.reads_jurisdiction(jur) }
}
#[inline] fn single_root_prio_bit(options: &Options) -> Option<u32> {
    let [p] = options.jurisdiction_priority.as_slice() else { return None };
    if p.contains(['-', ':']) || p.eq_ignore_ascii_case("sct") || p.eq_ignore_ascii_case("nir") || p.eq_ignore_ascii_case("gb") { return None; }
    let b = crate::v2::parse::JurMask::bit_for_jurisdiction(p);
    (b != crate::v2::parse::JurMask::CARIB && b != crate::v2::parse::JurMask::OTHER).then_some(b)
}
#[inline(always)] fn jur_priority_fast(jur: Option<&str>, options: &Options, prio_fast: Option<u32>) -> usize {
    if let Some(pbit) = prio_fast {
        return match jur { Some(j) if (crate::v2::parse::JurMask::bit_for_jurisdiction(j) & pbit) != 0 => 0, _ => 2 };
    }
    jur_priority(jur, options)
}
#[derive(Clone, Copy, Default)]
struct RepHint<'a> { open_b: Option<&'a str>, year_num: Option<i16>, is_vol_yr: bool, court: Option<Court> }

/// Reusable scratch state for identity, keys, and clustering.
#[derive(Default)]
pub struct ClusterScratch {
    pub parent: Vec<u32>, pub rank: Vec<u8>,
    key_to_cite: FxMap<u64, u32>, neutral_base_to_cite: FxMap<u64, u32>,
    leg_title_to_cite: FxMap<u64, u32>, leg_canon_cache: FxMap<u64, (FoldKey, FoldKey, u64)>,
    pub cluster_leg_info: Vec<ClusterLegInfo>,
    leg_by_year: BucketPool<i16, (u32, FoldKey)>, unique_dated_leg: UniqueDated,
    yearless_legs: Vec<(u32, FoldKey)>, leg_jur_stripped: BucketPool<u64, (u32, u64)>,
    leg_numbered_to_cites: BucketPool<u64, u32>, leg_titles_all: Vec<(u32, FoldKey, i16)>,
    pub_style_to_cite: BucketPool<(u64, i16), u32>, unique_dated_book: UniqueDated,
    yearless_books: Vec<(u32, u64)>, pub_by_yr_imprint: BucketPool<(i16, u64), (u32, FoldKey)>,
    url_to_cite: FxMap<u64, u32>, unkeyed_case_to_cite: FxMap<u64, u32>,
    unique_dated_docket: UniqueDated, yearless_dockets: Vec<(u32, u64)>,
    rep_tuple_to_cite: FxMap<u64, u32>, regnal_to_cite: FxMap<u64, u32>,
    case_style_to_cites: BucketPool<u64, u32>, styled_cases_by_yr: BucketPool<i16, (u32, FoldKey)>,
    chap_map: FxMap<(u64, i16), ChapEntry>, ocr_groups: BucketPool<OcrKey, usize>,
    anchor_seen_note: Vec<bool>, anchor_mentions: Vec<(ByteSpan, usize)>,
    cand_key: String, stat_vols: Vec<usize>, sub_jur_buf: Vec<(u32, u64)>,
    by_two: BucketPool<u64, usize>, acr_map: FxMap<u64, Option<u32>>, acr_cites: Vec<(u32, u64)>,
    code_ranges: Vec<(u32, u64, u32, u32)>, usc_pos_titles: [Vec<UscPosRec>; 4],
    cap_by_title: FxMap<u64, Option<(u32, i16)>>, titled_by_title: FxMap<u64, Option<(u32, i16)>>,
    regnals: Vec<RegnalRec>, untitled_nums: Vec<(u32, i16, Authority, &'static str)>,
    root_to_cluster: FxMap<u32, u32>, cluster_buckets: Vec<Vec<u32>>, used_clusters: usize,
    seen_key_hashes: Vec<u64>,
}

impl ClusterScratch {
    pub fn clear(&mut self) {
        self.parent.clear(); self.rank.clear(); self.cluster_leg_info.clear(); self.yearless_legs.clear(); self.leg_titles_all.clear();
        self.yearless_books.clear(); self.yearless_dockets.clear(); self.anchor_seen_note.clear(); self.anchor_mentions.clear(); self.cand_key.clear();
        self.stat_vols.clear(); self.sub_jur_buf.clear(); self.acr_cites.clear(); self.code_ranges.clear(); self.regnals.clear();
        self.untitled_nums.clear(); self.seen_key_hashes.clear();
        for v in &mut self.usc_pos_titles { v.clear(); }
        self.leg_by_year.clear(); self.leg_jur_stripped.clear(); self.leg_numbered_to_cites.clear(); self.pub_style_to_cite.clear();
        self.pub_by_yr_imprint.clear(); self.case_style_to_cites.clear(); self.styled_cases_by_yr.clear(); self.ocr_groups.clear(); self.by_two.clear();
        self.unique_dated_leg.clear(); self.unique_dated_book.clear(); self.unique_dated_docket.clear();
        for m in [&mut self.key_to_cite, &mut self.neutral_base_to_cite, &mut self.leg_title_to_cite, &mut self.url_to_cite, &mut self.unkeyed_case_to_cite, &mut self.rep_tuple_to_cite, &mut self.regnal_to_cite] { clear_fx_map(m); }
        clear_fx_map(&mut self.root_to_cluster);
        clear_fx_map(&mut self.leg_canon_cache); clear_fx_map(&mut self.chap_map); clear_fx_map(&mut self.acr_map);
        clear_fx_map(&mut self.cap_by_title); clear_fx_map(&mut self.titled_by_title);
        for b in &mut self.cluster_buckets[..self.used_clusters] { if b.capacity() > 64 { *b = Vec::new(); } else { b.clear(); } }
        self.used_clusters = 0;
        if self.cluster_buckets.len() > 256 { self.cluster_buckets.truncate(256); self.cluster_buckets.shrink_to(256); }
    }

    fn init_uf(&mut self, n: usize) { self.parent.clear(); self.parent.extend(0..n as u32); self.rank.clear(); self.rank.resize(n, 0); }
    #[inline] fn find(&mut self, x: u32) -> u32 { uf_find(&mut self.parent, x) }
    #[inline] fn union(&mut self, a: u32, b: u32) { uf_union(&mut self.parent, &mut self.rank, a, b); }
}

#[inline] fn uf_find(parent: &mut [u32], mut x: u32) -> u32 {
    while parent[x as usize] != x { let gp = parent[parent[x as usize] as usize]; parent[x as usize] = gp; x = gp; }
    x
}
#[inline] fn uf_union(parent: &mut [u32], rank: &mut [u8], a: u32, b: u32) {
    let (ra, rb) = (uf_find(parent, a), uf_find(parent, b));
    if ra == rb { return; }
    let (low, high) = if rank[ra as usize] < rank[rb as usize] { (ra, rb) } else { (rb, ra) };
    parent[low as usize] = high;
    if rank[low as usize] == rank[high as usize] { rank[high as usize] = rank[high as usize].saturating_add(1); }
}
#[inline] fn opt_eq<T: PartialEq>(a: Option<T>, b: Option<T>) -> bool { a.zip(b).is_none_or(|(x, y)| x == y) }
#[inline] fn is_short_upper_acr(s: &str) -> bool { (2..=6).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_uppercase()) }
#[inline] fn canon_leg(fold_arena: &mut FoldArena, raw: &str) -> FoldKey { canonicalize_leg_title_for_cluster(fold_arena, strip_leg_org_prefix(strip_leg_title(raw))) }
#[inline] fn norm_url_of<'a>(text: &'a str, c: &ParsedCite) -> &'a str { normalize_url_for_cluster(cite_url_raw(text, c)) }
#[inline] fn pick_unique_root(parent: &mut [u32], iter: impl Iterator<Item = u32>) -> Option<u32> {
    UniqueByKey::pick_unique(iter.map(|ci| (ci, uf_find(parent, ci))))
}
#[inline] fn keys_compat(meta: &[CiteMeta], key_buf: &str, a: usize, b: usize) -> bool {
    let (ka, kb) = (meta[a].own_key.as_str(key_buf), meta[b].own_key.as_str(key_buf));
    opt_eq(ka, kb) || same_statute_series_chapter(ka, kb)
}
#[inline] fn court_of(m: &CiteMeta, reg: &Registry) -> Option<Court> { m.court_row.and_then(|r| reg.court_by_row(r)) }
#[inline] fn reporter_of(m: &CiteMeta, reg: &Registry) -> Option<Reporter> { m.reporter_row.and_then(|r| reg.reporter_by_row(r)) }
#[inline] fn anchor_leg_core<'a>(text: &'a str, c: &ParsedCite, m: &CiteMeta) -> &'a str { strip_leg_title(m.anchor_title.or(c.style).unwrap_or(c.span).slice(text)) }
#[inline] fn ascii_edit(a: &str, b: &str, max_d: usize) -> bool { a.is_ascii() && b.is_ascii() && within_edit_distance(a, b, max_d, true) }
#[inline] fn ascii_edit_224(a: &str, b: &str, max_d: usize) -> bool { a.len() <= 224 && b.len() <= 224 && ascii_edit(a, b, max_d) }
#[inline] fn leg_chap_span(c: &ParsedCite) -> Option<(Option<ByteSpan>, ByteSpan)> {
    match c.kind {
        CiteKind::Leg(LegCite::ChapterSeries { series, chapter: Some(ch), .. }) => Some((Some(series), ch)),
        CiteKind::Leg(LegCite::Cap { chapter, .. }) => Some((None, chapter)),
        _ => None,
    }
}
#[inline] fn is_spaced_suffix(a: &str, b: &str) -> bool {
    (a.len() > b.len() + 4 && a.ends_with(b) && a.as_bytes()[a.len() - b.len() - 1] == b' ')
        || (b.len() > a.len() + 4 && b.ends_with(a) && b.as_bytes()[b.len() - a.len() - 1] == b' ')
}
#[inline] fn record_unique_cluster<V: Copy>(map: &mut FxMap<u64, Option<V>>, key: u64, val: V, val_ci: impl Fn(V) -> u32, root: u32, parent: &mut [u32]) {
    map.entry(key).and_modify(|s| { if let Some(p) = *s { if uf_find(parent, val_ci(p)) != root { *s = None; } } }).or_insert(Some(val));
}
#[inline] fn map_or_insert(map: &mut FxMap<u64, u32>, key: u64, ci: u32) -> Option<u32> {
    match map.entry(key) { std::collections::hash_map::Entry::Occupied(e) => Some(*e.get()), std::collections::hash_map::Entry::Vacant(e) => { e.insert(ci); None } }
}
#[inline] fn split_key<'a, const N: usize>(k: &'a str, prefix: &str) -> Option<[&'a str; N]> {
    let (mut it, mut out) = (k.strip_prefix(prefix)?.split(':'), [""; N]);
    for s in &mut out { *s = it.next()?; }
    it.next().is_none().then_some(out)
}
#[inline] fn cite_parens<'a>(c: &ParsedCite, parens: &'a [ParsedParen]) -> &'a [ParsedParen] {
    let ps = c.parens_start as usize; &parens[ps..(ps + c.parens_len as usize).min(parens.len())]
}
#[inline] fn leg_yr_hash(h: u64, yr: i16) -> u64 { h ^ (yr as u64).wrapping_mul(0x9e37_79b9) }
#[inline] fn id_prefix_compat(a: &str, b: &str) -> bool { (a.len() >= 4 && b.starts_with(a)) || (b.len() >= 4 && a.starts_with(b)) }
#[inline] fn start_page(s: &str) -> &str {
    let t = s.trim();
    for (idx, ch) in t.char_indices() {
        if matches!(ch, '-' | '\u{2013}' | '\u{2014}') && t[..idx].bytes().any(|b| b.is_ascii_digit()) {
            return t[..idx].trim();
        }
    }
    t
}
#[inline] fn is_active_full(m: &CiteMeta) -> bool { !m.dropped && m.form == Form::Full }
#[inline] fn is_active_leg(m: &CiteMeta) -> bool { is_active_full(m) && m.authority.is_legislation() }
#[inline] fn is_year_str(s: &str) -> bool { s.len() == 4 && is_year_bytes(s.as_bytes()) }
#[inline] fn cite_title<'a>(text: &'a str, c: &ParsedCite) -> &'a str { c.style.unwrap_or(c.span).slice(text) }
#[inline] fn leg_core<'a>(text: &'a str, c: &ParsedCite) -> &'a str { strip_leg_title(cite_title(text, c).trim()) }
#[inline] fn last_leg_noun(s: &str) -> &'static str { s.split(|ch: char| !ch.is_alphabetic()).filter_map(canonical_leg_noun).next_back().unwrap_or("act") }
#[inline] fn set_court(m: &mut CiteMeta, ct: Court) { m.court_row = Some(ct.row_id()); m.jurisdiction = Some(ct.jurisdiction()); }
#[inline] fn set_reporter(m: &mut CiteMeta, rep: Reporter, canon: &'static str) {
    m.reporter_row = Some(rep.row_id()); m.reporter_canonical = Some(canon); m.jurisdiction = rep.jurisdiction();
}
#[inline] fn apply_explicit_court(ec: Court, m: &mut CiteMeta) {
    m.court_row = Some(ec.row_id());
    if m.jurisdiction.is_none_or(|cur| jurisdiction_within(ec.jurisdiction(), cur)) { m.jurisdiction = Some(ec.jurisdiction()); }
}
#[inline] fn has_leg_bad_word(s: &str) -> bool { s.contains("amendment") || s.contains("bill") }
#[inline] fn same_explicit_short_ok(text: &str, a: &ParsedCite, b: &ParsedCite) -> bool {
    a.explicit_short.zip(b.explicit_short).is_none_or(|(x, y)| fold_eq(x.slice(text), y.slice(text)))
}
#[inline] fn year_1_digit_typo(a: i16, b: i16) -> bool {
    if a < 1000 || b < 1000 || a == b { return false; }
    let (mut x, mut y, mut d) = (a, b, 0u8);
    for _ in 0..4 { if x % 10 != y % 10 { d += 1; } x /= 10; y /= 10; }
    d == 1
}
#[inline] fn year_typo_ok(a: Option<i16>, b: Option<i16>) -> bool { a.zip(b).is_some_and(|(x, y)| year_1_digit_typo(x, y)) }

#[inline] fn fold_alnum_buf<'a, const N: usize>(s: &str, buf: &'a mut [u8; N]) -> &'a str {
    let mut n = 0usize;
    for &b in s.as_bytes() { if b.is_ascii_alphanumeric() && n < N { buf[n] = b.to_ascii_lowercase(); n += 1; } }
    std::str::from_utf8(&buf[..n]).unwrap_or("")
}
#[inline] fn cached_leg_canon(cs: &mut ClusterScratch, fold_arena: &mut FoldArena, core_title: &str) -> (FoldKey, FoldKey, u64) {
    let k = fnv1a64(core_title.as_bytes());
    if let Some(&cached) = cs.leg_canon_cache.get(&k) { return cached; }
    let c_fk = canonicalize_leg_title_for_cluster(fold_arena, core_title);
    let (j_fk, j_h) = strip_jur_and_paren_leg_title(fold_arena, core_title, Some(c_fk));
    cs.leg_canon_cache.insert(k, (c_fk, j_fk, j_h)); (c_fk, j_fk, j_h)
}
#[inline] fn cite_url_raw<'a>(text: &'a str, c: &ParsedCite) -> &'a str { match c.kind { CiteKind::Sec(SecCite::Url { url, .. }) => url.slice(text), _ => c.url_span.unwrap_or(c.span).slice(text) } }
#[inline] fn strip_possessive(seg: &str) -> &str { ["'s", "\u{2019}s", "'", "\u{2019}"].iter().find_map(|&s| seg.strip_suffix(s)).unwrap_or(seg) }

#[inline] fn pick_with_reads<T, R: Ord>(iter: impl Iterator<Item = (T, Option<&'static str>, R)>, ctx: &mut PickCtx<'_>, same_id: impl Fn(&T, &T) -> bool) -> Option<T> {
    let (mut any_cand, mut any_read, mut best, mut tied) = (false, false, None::<(T, R)>, false);
    for (item, jur, rank) in iter {
        any_cand = true; if !ctx.reads_jur(jur) { continue; } any_read = true;
        update_best(&mut best, &mut tied, item, rank, |a, b| same_id(a, b));
    }
    if any_cand && !any_read && !ctx.jm.is_all() { *ctx.dropped = true; return None; }
    if tied { *ctx.ambiguous = true; return None; }
    best.map(|(v, _)| v)
}
#[inline] fn reporter_vol_year_page_compat(am: &CiteMeta, bm: &CiteMeta, av: Option<&str>, bv: Option<&str>, ap: &str, bp: &str) -> (bool, bool, bool) {
    (opt_eq(av, bv), opt_eq(am.year_num, bm.year_num), start_page(ap) == start_page(bp))
}
#[inline] fn leg_vol_format(authority: Authority) -> Format { if authority == Authority::Regulation { Format::RegulationSeries } else { Format::StatuteVolume } }
#[inline] fn is_canada_act_1982_c11(sp: &str) -> bool {
    sp.contains("Canada Act 1982") && ["c. 11", "c 11", "ch. 11", "ch 11"].iter().any(|p| {
        find_ascii_ci(sp, p.as_bytes()).is_some_and(|i| !sp.as_bytes().get(i + p.len()).is_some_and(u8::is_ascii_alphanumeric))
    })
}
#[inline] pub(crate) fn format_terr_series<'a>(s: &str, t: &str, buf: &'a mut StackBuf<32>) -> Option<&'a str> { buf.push_pair(s, " (", t, ")").then(|| buf.as_str()).flatten() }
#[inline] fn rep_run_iter<'a>(reg: &'a Registry, surface: &str, cached: RepRunCache<'a>) -> impl Iterator<Item = (Reporter, &'static str)> + 'a {
    cached.into_iter().flat_map(|sl| sl.iter().copied().flatten()).chain(cached.is_none().then(|| reg.surface_reporter_run(surface)).into_iter().flatten())
}
#[inline] fn finish_year_pick<T>(hit: Option<T>, rejected_by_year: bool, ctx: &mut PickCtx<'_>) -> Option<T> {
    if hit.is_none() && rejected_by_year { *ctx.ambiguous = true; } hit
}
#[inline] fn observed_ca_court(jm: crate::v2::parse::JurMask, options: &Options, fold_arena: &mut FoldArena, span: &str, pred: impl FnOnce(Court) -> bool) -> Option<Court> {
    reads_jur_fast(jm, options, Some("ca")).then(|| { let fk = fold_arena.fold_compact(span); crate::aliases::observed_court_for_span(fold_arena.as_str(fk)).filter(|&ct| pred(ct)) }).flatten()
}
#[inline] fn update_best<T, R: Ord>(best: &mut Option<(T, R)>, tied: &mut bool, item: T, rank: R, same: impl FnOnce(&T, &T) -> bool) {
    match best {
        None => { *best = Some((item, rank)); *tied = false; }
        Some((prev, br)) => match rank.cmp(br) {
            std::cmp::Ordering::Less => { *best = Some((item, rank)); *tied = false; }
            std::cmp::Ordering::Equal if !same(prev, &item) => *tied = true,
            _ => {}
        },
    }
}
struct RepPair<'a> { ay: bool, by: bool, av: Option<&'a str>, bv: Option<&'a str>, ar: ByteSpan, br: ByteSpan, ap: &'a str, bp: &'a str, same_vol: bool, same_yr: bool, same_pg: bool }
#[inline] fn reporter_pair<'a>(text: &'a str, a: &ParsedCite, am: &CiteMeta, b: &ParsedCite, bm: &CiteMeta) -> Option<RepPair<'a>> {
    let (CiteKind::Case(CaseCite::Reporter { year: ay, volume: av, reporter: ar, page: ap, .. }),
         CiteKind::Case(CaseCite::Reporter { year: by, volume: bv, reporter: br, page: bp, .. })) = (a.kind, b.kind) else { return None };
    let (av, bv, ap, bp) = (av.map(|v| v.slice(text)), bv.map(|v| v.slice(text)), ap.slice(text), bp.slice(text));
    let (same_vol, same_yr, same_pg) = reporter_vol_year_page_compat(am, bm, av, bv, ap, bp);
    Some(RepPair { ay: ay.is_some(), by: by.is_some(), av, bv, ar, br, ap, bp, same_vol, same_yr, same_pg })
}

// ============================================================================
// 1. Zero-Alloc Typed Identity & Canonical Key Generation
// ============================================================================

/// Compute `CiteMeta` (registry identity + canonical `AuthorityKey`) for every citation into `meta` & `key_buf`.
pub fn identify_all(
    text: &str, cites: &[ParsedCite], parens: &[ParsedParen], options: &Options,
    meta: &mut Vec<CiteMeta>, key_buf: &mut String, fold_arena: &mut FoldArena,
) {
    meta.clear(); meta.reserve(cites.len()); key_buf.clear();
    let (reg, jm, prio_fast) = (registry::registry(), crate::v2::parse::JurMask::from_options(options), single_root_prio_bit(options));
    for c in cites {
        let mut year_num = c.year_num.filter(|&y| (1600..=2099).contains(&y)).map(|y| y as i16);
        if year_num.is_none() {
            year_num = cite_parens(c, parens).iter()
                .filter(|p| matches!(p.kind, ParentheticalKind::Date | ParentheticalKind::Court))
                .find_map(|p| extract_paren_year(p.content.slice(text), 2099).map(|y| y as i16));
        }
        let mut m = CiteMeta { authority: c.kind.authority(), year_num, ..CiteMeta::default() };
        classify_one(text, c, parens, (options, jm, prio_fast), reg, fold_arena, &mut m);
        if !jm.is_all() && m.jurisdiction.is_some_and(|j| j != "int" && !reads_jur_fast(jm, options, Some(j))) { m.dropped = true; }
        if m.form == Form::Full && !m.ambiguous && !m.dropped { write_canonical_key(text, c, parens, options.alias_keys, reg, &mut m, (key_buf, fold_arena)); }
        meta.push(m);
    }
}
fn extract_paren_year(content: &str, max_year: i32) -> Option<i32> {
    let b = content.as_bytes();
    (0..b.len().saturating_sub(3)).rev().find_map(|i| {
        (is_year_bytes(&b[i..i + 4]) && (i == 0 || !b[i - 1].is_ascii_digit()) && b.get(i + 4).is_none_or(|c| !c.is_ascii_digit()))
            .then(|| content[i..i + 4].parse::<i32>().ok().filter(|&y| (1600..=max_year).contains(&y))).flatten()
    })
}
#[inline] pub(crate) fn is_series_ordinal(s: &str) -> bool {
    let dlen = s.bytes().take_while(u8::is_ascii_digit).count();
    dlen > 0 && matches!(&s[dlen..], "st" | "nd" | "rd" | "th" | "d")
}
/// Split a trailing ordinal series suffix (`"SCLR (2d)"` -> `("SCLR", "(2d)")`), matching V1 `classify.journal-series`.
#[inline] pub(crate) fn journal_series_split(surface: &str) -> Option<(&str, &str)> {
    let t = surface.trim_end();
    let open = t.strip_suffix(')')?.rfind('(')?;
    if !is_series_ordinal(&t[open + 1..t.len() - 1]) { return None; }
    let base = t[..open].trim_end();
    (!base.is_empty()).then_some((base, &t[open..]))
}
#[inline] fn surface_has_series_marker(s: &str) -> bool {
    let (mut buf, mut n) = ([0u8; 4], 0usize);
    for &b in s.as_bytes().iter().rev() {
        if b.is_ascii_alphanumeric() {
            if n == 0 && b.is_ascii_digit() { return true; }
            if n < 4 { buf[3 - n] = b.to_ascii_lowercase(); }
            n += 1;
        }
    }
    (n >= 2 && matches!(&buf[2..], b"ns" | b"2d" | b"3d"))
        || (n >= 3 && matches!(&buf[1..], b"4th" | b"5th" | b"6th" | b"7th" | b"8th" | b"2nd" | b"3rd"))
}
#[inline] fn reporter_run(rep: Reporter) -> (Option<u16>, Option<u16>) {
    let eds = rep.editions();
    if eds.is_empty() { return (None, None); }
    eds.iter().fold((Some(u16::MAX), Some(0u16)), |(lo, hi), e| (lo.zip(e.start()).map(|(a, b)| a.min(b)), hi.zip(e.end()).map(|(a, b)| a.max(b))))
}
#[inline] pub(crate) fn reporter_year_contradicts(rep: Reporter, canon: &str, surface: &str, yr: u16, is_vol_yr: bool) -> bool {
    let ed = rep.edition_by_abbr(canon).filter(|e| (surface_has_series_marker(surface) || rep.jurisdiction() == Some("us")) && (e.start().is_some() || e.end().is_some()));
    let (start, end) = match ed { Some(e) => (e.start(), e.end()), None => reporter_run(rep) };
    end.is_some_and(|e| yr > e) || (is_vol_yr && start.is_some_and(|s| yr < s))
}
#[inline] pub(crate) fn short_year_century(rep: Reporter, canon: &str, vol: &str) -> Option<u16> {
    let v = (vol.len() == 2).then(|| vol.parse::<u16>().ok()).flatten()?;
    let ed = rep.edition_by_abbr(canon)?;
    UniquePicker::pick_unique(ed.numbering().iter().filter_map(|p| {
        let yr = p.short_year_century()? + v;
        (p.start().is_some_and(|s| yr >= s) && p.end().is_some_and(|e| yr <= e)).then_some(yr)
    }))
}
fn set_db_year_from_vol(text: &str, cc: CaseCite, m: &mut CiteMeta) {
    if m.year_num.is_none() { if let CaseCite::Reporter { volume: Some(v), .. } = cc { m.year_num = v.slice(text).parse::<i16>().ok().filter(|&vy| (1600..=2099).contains(&vy)); } }
}
fn classify_one(text: &str, c: &ParsedCite, parens: &[ParsedParen], (options, jm, prio_fast): (&Options, crate::v2::parse::JurMask, Option<u32>), reg: &Registry, fold_arena: &mut FoldArena, m: &mut CiteMeta) {
    let mut pctx = PickCtx { options, jm, prio_fast, ambiguous: &mut m.ambiguous, dropped: &mut m.dropped };
    m.form = Form::Full;
    match c.kind {
        CiteKind::Case(CaseCite::Neutral { court, division, bracketed, .. }) => {
            m.format = Some(Format::Neutral);
            let (ct_s, mut buf) = (court.slice(text), StackBuf::<64>::new());
            let found = division.map(|div| div.slice(text).trim_matches(['(', ')', ' '])).and_then(|d| {
                [(" (", ")"), (" ", "")].into_iter().find_map(|(s1, s2)| {
                    buf.push_pair(ct_s, s1, d, s2).then(|| buf.as_str().and_then(|s| pick_court(reg, s, &mut pctx, m.year_num, true, bracketed))).flatten()
                })
            });
            if let Some(ct) = found.or_else(|| pick_court(reg, ct_s, &mut pctx, m.year_num, true, bracketed)) {
                *pctx.ambiguous = false; set_court(m, ct);
                if ct.canlii_french() || ct.neutral().iter().enumerate().any(|(i, s)| i % 2 == 1 && fold_eq(s, ct_s)) || ct.canlii_codes_fr().iter().any(|s| fold_eq(s, ct_s)) { m.language = Some("fr"); }
            }
        }
        CiteKind::Case(cc @ CaseCite::Reporter { year, volume, reporter, division, bracketed, .. }) => {
            m.format = Some(Format::Reporter);
            let rep_s = reporter.slice(text);
            let open_b = if bracketed { Some("[") } else if c.span.slice(text).starts_with('(') { Some("(") } else { None };
            let is_vol_yr = bracketed || volume.is_none_or(|v| year.is_some_and(|y| v.slice(text) == y.slice(text)));
            let (mut rep_country, mut multi_country, mut all_db, mut any_rep) = (None::<&str>, false, true, false);
            let (mut canon_p, mut run_cache, mut run_len, mut run_overflow) = (UniquePicker::<&'static str>::default(), [None::<(Reporter, &'static str)>; 8], 0usize, false);
            for (r, can) in reg.surface_reporter_run(rep_s) {
                if run_len < run_cache.len() { run_cache[run_len] = Some((r, can)); run_len += 1; } else { run_overflow = true; }
                any_rep = true; canon_p.push(can); all_db &= r.kind() == ReporterKind::Database;
                if !multi_country {
                    if let Some(rc) = r.jurisdiction().map(country_of) {
                        if rep_country.is_some_and(|p| !p.eq_ignore_ascii_case(rc)) { multi_country = true; } else { rep_country = Some(rc); }
                    }
                }
            }
            let cached = (!run_overflow).then_some(&run_cache[..run_len]);
            let explicit_ct = paren_court_hint(text, parens, c, (options, jm, prio_fast), (!multi_country).then_some(rep_country).flatten(), reg);
            let observed_ct = (explicit_ct.is_none() && (run_len > 1 || run_overflow)
                && cached.is_none_or(|sl| sl.iter().flatten().any(|(r, _)| r.jurisdiction().is_none_or(|j| jurisdiction_within(j, "ca")))))
                .then(|| observed_ca_court(jm, options, fold_arena, c.span.slice(text), |ct| any_rep_supports(reg, rep_s, cached, ct))).flatten();
            if let Some((rep, canon)) = pick_reporter(reg, rep_s, cached, RepHint { open_b, year_num: m.year_num, is_vol_yr, court: explicit_ct.or(observed_ct) }, &mut pctx) {
                set_reporter(m, rep, canon);
                if m.year_num.is_none() && year.is_none() {
                    if let Some(vol) = volume { if let Some(yr) = short_year_century(rep, canon, vol.slice(text)) { m.year_num = Some(yr as i16); } }
                }
                if m.jurisdiction.is_some_and(|j| jurisdiction_within(j, "ca")) && FR_REPORTERS.contains(&fold_alnum_buf(rep_s, &mut [0u8; 16])) { m.language = Some("fr"); }
                if rep.kind() == ReporterKind::Database { m.format = Some(Format::Database); set_db_year_from_vol(text, cc, m); }
                if let Some(ec) = explicit_ct { apply_explicit_court(ec, m); }
                else if let Some(d) = division.filter(|_| c.span.slice(text).ends_with(')')).and_then(|d| {
                    let (jur, ds) = (m.jurisdiction?, d.slice(text).trim_matches(['(', ')', ' ']));
                    reg.surface_court_run(ds).find(|ct| jurisdiction_within(ct.jurisdiction(), jur)).or_else(|| {
                        if jur != "za" { return None; }
                        let mut buf = StackBuf::<16>::new();
                        if buf.push_pair("ZA", "", ds, "") {
                            if let Some(ct) = buf.as_str().and_then(|s| reg.surface_court_run(s).next()) { return Some(ct); }
                        }
                        let mut lbuf = [0u8; 8];
                        let aliased = ascii_lower_buf(ds, &mut lbuf).and_then(|dl| word_map_get("za_hc_division_aliases", dl))?;
                        buf.push_pair("za", aliased, "hc", "").then(|| buf.as_str().and_then(|s| reg.court(s))).flatten()
                    })
                }) { apply_explicit_court(d, m); }
                else if let Some(oc) = observed_ct.or_else(|| {
                    (run_len == 1 && rep.courts().len() != 1 && rep.jurisdiction().is_none_or(|j| jurisdiction_within(j, "ca")))
                        .then(|| observed_ca_court(jm, options, fold_arena, c.span.slice(text), |ct| crate::aliases::reporter_supports_court(rep, ct))).flatten()
                }) { m.court_row = Some(oc.row_id()); }
                else if let Some(dc) = rep.default_court().or_else(|| (rep.courts().len() == 1).then(|| rep.courts().iter().next()).flatten()).and_then(|id| reg.court(id)) { m.court_row = Some(dc.row_id()); }
            } else {
                if any_rep {
                    let same_can = if let UniquePicker::One(can) = canon_p { m.reporter_canonical = Some(can); true } else { false };
                    if all_db { m.format = Some(Format::Database); set_db_year_from_vol(text, cc, m); if same_can { m.ambiguous = false; } }
                }
                if let Some(ec) = explicit_ct { set_court(m, ec); }
            }
        }
        CiteKind::Case(CaseCite::CanLii { .. }) => {
            m.format = Some(Format::CanLii); m.jurisdiction = Some("ca");
            if let Some(ec) = paren_court_hint(text, parens, c, (options, jm, prio_fast), Some("ca"), reg) { apply_explicit_court(ec, m); }
        }
        CiteKind::Case(CaseCite::Database { service, number, .. }) => {
            m.format = Some(Format::Database);
            let svc = service.slice(text).trim_end_matches('.');
            if let Some(&(_, jur)) = DB_JUR.iter().find(|&&(names, _)| matches_ascii_ci(svc, names)) { m.jurisdiction = Some(jur); }
            else if matches!(svc, "ECLI" | "EU" | "CE") && number.slice(text).contains(':') { m.jurisdiction = Some("int"); }
            else {
                if matches_ascii_ci(svc, &["EYB", "REJB", "EXP", "AZ", "SOQUIJ"]) { m.language = Some("fr"); }
                let rh = RepHint { year_num: m.year_num, ..RepHint::default() };
                let picked = pick_reporter(reg, svc, None, rh, &mut pctx).or_else(|| {
                    let mut qbuf = StackBuf::<32>::new();
                    qbuf.push_pair(svc, " ", "No", "").then(|| qbuf.as_str().and_then(|q| pick_reporter(reg, q, None, rh, &mut pctx))).flatten()
                });
                if let Some((rep, canon)) = picked { *pctx.ambiguous = false; set_reporter(m, rep, canon); }
            }
        }
        CiteKind::Case(cc @ (CaseCite::Docket { court, .. } | CaseCite::Unreported { court, .. })) => {
            m.format = Some(Format::Docket);
            if let Some(ct) = court.and_then(|cs| pick_court(reg, cs.slice(text), &mut pctx, m.year_num, false, false)).or_else(|| paren_court_hint(text, parens, c, (options, jm, prio_fast), None, reg)) { set_court(m, ct); }
            if let CaseCite::Docket { docket, .. } = cc {
                if c.diagnostic_reason == "employment_tribunal_grammar" {
                    m.jurisdiction = Some("uk");
                    if m.court_row.is_none() { if let Some(ct) = reg.court_by_surface("ET") { set_court(m, ct); } }
                } else if m.jurisdiction.is_none() {
                    let ds = docket.slice(text);
                    if contains_any_ascii_ci(ds, &[b"-cv-", b"-cr-", b"-mc-", b"-md-", b"-mj-", b"-bk-", b"-ap-", b"-civ-", b"-crim-"]) { m.jurisdiction = Some("us"); }
                    else if c.diagnostic_reason == "court_file_grammar" && (starts_ascii_ci(c.span.slice(text), &["court file", "dossier", "cai,"]) || contains_any_ascii_ci(ds, &[b"(it)", b"(gst)", b"(ei)", b"(cpp)"])) { m.jurisdiction = Some("ca"); }
                }
            }
        }
        CiteKind::Leg(lc) => {
            match lc {
                LegCite::Titled { jur_paren, .. } => { m.jurisdiction = jur_paren.and_then(|jp| jur_from_paren(jp.slice(text))); apply_grammar_jur(c.diagnostic_reason, m); }
                LegCite::Constitution { .. } => {
                    let sp = c.full_span.slice(text);
                    let is_fr = sp.contains("Charte canadienne") || sp.contains("Loi constitutionnelle");
                    if is_fr { m.language = Some("fr"); }
                    if is_fr || contains_any_ascii_ci(sp, &[b"Canada Act", b"Constitution Act"]) { m.jurisdiction = Some("ca"); }
                    m.format = is_canada_act_1982_c11(sp).then_some(Format::StatuteVolume);
                }
                LegCite::ChapterSeries { series, authority, .. } => {
                    let s = crate::v2::project::norm_chap_series(series.slice(text));
                    if matches_ascii_ci(s, &["Fed. Reg.", "Fed Reg", "FR"]) || is_jur_paren_text(s) { m.jurisdiction = jur_from_paren(s).or(m.jurisdiction); }
                    else {
                        m.format = Some(leg_vol_format(authority));
                        if c.diagnostic_reason == "ph_statute_grammar" { m.jurisdiction = Some("ph"); }
                        else { set_fr_series_lang(s, m); resolve_series(reg, s, options, m); }
                    }
                }
                LegCite::Code { series, .. } => {
                    m.format = Some(Format::Code);
                    let sr = series.slice(text);
                    let base = crate::v2::project::split_code_chapter(sr).map_or(sr, |(b, _)| b);
                    set_fr_series_lang(base, m); resolve_series(reg, base, options, m);
                }
                LegCite::Cap { .. } => {
                    m.format = Some(Format::StatuteVolume);
                    if options.jurisdiction_priority.first().map(String::as_str) == Some("hk") { m.jurisdiction = Some("hk"); }
                    resolve_series(reg, "Cap.", options, m);
                }
                LegCite::Subsidiary { series, number, year, authority } => {
                    let (s, num_s, terr) = crate::v2::project::norm_subsidiary(series.slice(text), number.slice(text));
                    if authority == Authority::Regulation && matches_ascii_ci(s, &["S.I.", "S.I", "SI"]) && terr.is_none() && (num_s.split_once('/').is_some_and(|(l, y)| !is_year_str(l) && is_year_str(y)) || starts_ascii_ci(c.span.slice(text).trim(), &["s.i. no", "si no"])) { m.format = Some(Format::RegulationSeries); m.jurisdiction = Some("ie"); }
                    else if authority == Authority::Regulation && !matches_ascii_ci(s, crate::v2::project::GENERIC_NON_GAZETTE) {
                        m.format = Some(Format::RegulationSeries);
                        if let Some(t) = terr {
                            if let Some(sv) = format_terr_series(s, t, &mut StackBuf::<32>::new()) { set_fr_series_lang(s, m); resolve_series(reg, sv, options, m); }
                        } else { resolve_subsidiary_jur(s, c.full_span.slice(text), num_s, year.is_some(), options, m); resolve_series(reg, s, options, m); }
                    }
                }
                LegCite::Regnal { regnal, .. } => {
                    m.format = Some(Format::StatuteVolume); m.jurisdiction = Some("uk");
                    if m.year_num.is_none() && c.style.is_some() {
                        m.year_num = c.style.and_then(|st| st.slice(text).split(|ch: char| !ch.is_ascii_digit()).find(|w| is_year_str(w)).and_then(|w| w.parse().ok()))
                            .or_else(|| regnal_calendar_year_range(regnal.slice(text)).and_then(|(lo, hi, ex)| ex.or_else(|| (lo == hi).then_some(lo))));
                    }
                }
                LegCite::Numbered { authority, .. } => {
                    if authority.is_legislation() { m.format = Some(leg_vol_format(authority)); }
                    m.jurisdiction = options.jurisdiction_priority.first().and_then(|p| LEG_NUM_JURS.iter().copied().find(|&j| j == p.as_str()));
                    if m.year_num.is_none() {
                        m.year_num = c.style.and_then(|st| st.slice(text).split(|ch: char| !ch.is_ascii_digit()).find(|w| is_year_str(w)).and_then(|w| w.parse().ok()));
                    }
                }
                LegCite::Treaty { series, volume, number, .. } => {
                    m.format = (volume.is_some() || number.is_some()).then_some(Format::Publication);
                    if let Some(ser) = series {
                        if matches!(fold_alnum_buf(ser.slice(text), &mut [0u8; 16]), "rtnu" | "rtcan" | "ste" | "stce") { m.language = Some("fr"); }
                    }
                }
                LegCite::Eu { .. } | LegCite::Bill { .. } => {}
            }
            if matches!(lc, LegCite::Titled { .. } | LegCite::Constitution { .. } | LegCite::Regnal { .. }) {
                let raw_t = cite_title(text, c);
                if raw_t.as_bytes().first().is_some_and(|&b| matches!(b | 0x20, b't' | b'l' | b'c' | b'b' | b'a')) && named_constitution(raw_t).is_some() {
                    m.authority = Authority::Constitution;
                    if m.jurisdiction.is_none() { m.jurisdiction = Some("ca"); }
                    if contains_any_ascii_ci(raw_t, &[b"charte", b"loi constitutionnelle", b"acte de l"]) { m.language = Some("fr"); }
                }
            }
        }
        CiteKind::Sec(sc) => match sc {
            SecCite::Journal { volume, journal, .. } => {
                m.format = Some(Format::Publication);
                let (surf, vol) = (journal.slice(text), volume.and_then(|v| v.slice(text).parse::<u32>().ok()));
                let j = pick_journal(reg, surf, vol, m.year_num, &mut pctx).or_else(|| {
                    if m.ambiguous || m.dropped || reg.has_journal_surface(surf) { return None; }
                    let (base, _) = journal_series_split(surf)?;
                    let mut run = reg.surface_journal_run(base);
                    let only = run.next()?;
                    run.next().is_none().then_some(only)
                });
                if let Some(j) = j { m.journal_row = Some(j.row_id()); m.reporter_canonical = Some(j.abbreviation()); m.jurisdiction = j.jurisdiction(); }
            }
            SecCite::Book { .. } | SecCite::Report { .. } => m.format = Some(Format::Publication),
            SecCite::Url { .. } => m.format = Some(Format::Url),
        },
        CiteKind::Ref(rc) => match rc {
            RefCite::Ibid => m.form = Form::Ibid,
            RefCite::Supra { .. } => {
                m.form = Form::Supra;
                let sp = c.span.slice(text);
                if contains_any_ascii_ci(sp, &[b"precit", b"prec.", b"ci-dessus"]) || sp.contains("préc") || sp.contains("Préc") || sp.contains("PRÉC") { m.language = Some("fr"); }
            }
            RefCite::ShortReporter { reporter, .. } => {
                m.form = Form::Short; m.format = Some(Format::Reporter);
                if let Some((rep, canon)) = pick_reporter(reg, reporter.slice(text), None, RepHint { year_num: m.year_num, ..RepHint::default() }, &mut pctx) { set_reporter(m, rep, canon); }
            }
            RefCite::BareProvision if c.diagnostic_reason == "section_symbol" => { m.form = Form::Unknown; m.authority = Authority::Unknown; }
            _ => { m.form = Form::Reference; apply_grammar_jur(c.diagnostic_reason, m); }
        },
    }
}

#[inline] fn apply_grammar_jur(reason: &'static str, m: &mut CiteMeta) {
    match reason { "nz_rule_grammar" => m.jurisdiction = Some("nz"), "hk_instrument_grammar" => m.jurisdiction = Some("hk"), _ => {} }
}
fn jur_priority(jur: Option<&str>, options: &Options) -> usize {
    let fallback = options.jurisdiction_priority.len() * 2;
    let Some(j) = jur else { return fallback };
    let mut best = fallback;
    for (idx, p) in options.jurisdiction_priority.iter().enumerate() {
        let p = p.split(':').next().unwrap_or(p);
        if jurisdiction_within(j, p) { return idx * 2; }
        if best == fallback && jurisdiction_within(p, j) { best = idx * 2 + 1; }
    }
    best
}

fn paren_court_hint(text: &str, parens: &[ParsedParen], c: &ParsedCite, (options, jm, prio_fast): (&Options, crate::v2::parse::JurMask, Option<u32>), preferred_jur: Option<&str>, reg: &Registry) -> Option<Court> {
    let is_day = |s: &str| (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let is_mon = |s: &str| crate::v2::vocab::is_month(s.trim_end_matches('.'));
    fn pop_if(s: &str, pred: fn(&str) -> bool) -> Option<&str> {
        let t = s.trim_end();
        match t.rsplit_once(' ') { Some((h, w)) if pred(w) => Some(h.trim_end_matches([',', ' '])), None if pred(t) => Some(""), _ => None }
    }
    for p in cite_parens(c, parens) {
        let inner = p.content.slice(text).trim();
        if inner.len() > 48 { continue; }
        let mut cand = inner;
        if let Some((h, _)) = inner.rsplit_once(' ').filter(|(_, t)| is_year_bytes(t.trim().as_bytes())) {
            cand = h.trim_end_matches([',', ' ']);
            if let Some((head, last)) = cand.rsplit_once(' ') {
                let lc = last.trim_end_matches(',');
                if is_day(lc) { if let Some(h2) = pop_if(head, is_mon) { cand = h2; } }
                else if is_mon(lc) { let ht = head.trim_end_matches([',', ' ']); cand = pop_if(ht, is_day).unwrap_or(ht); }
            }
        }
        if cand.is_empty() || !cand.bytes().any(|b| b.is_ascii_alphabetic()) { continue; }
        let (mut best, mut tie) = (None::<(Court, (bool, usize))>, false);
        let mut pick = |ct: Court| {
            if !reads_jur_fast(jm, options, Some(ct.jurisdiction())) { return; }
            let pref_miss = preferred_jur.is_some_and(|pj| !jurisdiction_within(ct.jurisdiction(), pj) && !same_country(ct.jurisdiction(), pj));
            update_best(&mut best, &mut tie, ct, (pref_miss, jur_priority_fast(Some(ct.jurisdiction()), options, prio_fast)), |a, b| same_country(a.jurisdiction(), b.jurisdiction()));
        };
        let mut saw = false;
        for ct in reg.surface_court_run(cand) { saw = true; pick(ct); }
        if !saw { reg.for_each_court_by_parenthetical(cand, pick); }
        if !tie { if let Some((ct, _)) = best { return Some(ct); } }
    }
    None
}

fn pick_court(reg: &Registry, surface: &str, ctx: &mut PickCtx<'_>, year_num: Option<i16>, neutral: bool, bracketed: bool) -> Option<Court> {
    let (yr, opts, prio_fast) = (year_num.and_then(|y| u16::try_from(y).ok()), ctx.options, ctx.prio_fast);
    pick_with_reads(reg.surface_court_run(surface).map(|ct| (ct, Some(ct.jurisdiction()), (
        neutral && (jurisdiction_within(ct.jurisdiction(), "ca") == bracketed),
        yr.is_some_and(|y| ct.start().is_some_and(|s| y < s) || ct.end().is_some_and(|e| y > e)),
        jur_priority_fast(Some(ct.jurisdiction()), opts, prio_fast),
        neutral && ct.neutral().is_empty(),
    ))), ctx, |a, b| a.id() == b.id())
}

#[inline] fn any_rep_supports(reg: &Registry, surface: &str, cached: RepRunCache<'_>, ct: Court) -> bool {
    rep_run_iter(reg, surface, cached).any(|(r, _)| crate::aliases::reporter_supports_court(r, ct))
}

fn pick_reporter(
    reg: &Registry, surface: &str, cached: RepRunCache<'_>, h: RepHint<'_>, ctx: &mut PickCtx<'_>,
) -> Option<(Reporter, &'static str)> {
    let (yr, opts, prio_fast, mut rejected_by_year) = (h.year_num.and_then(|y| u16::try_from(y).ok()), ctx.options, ctx.prio_fast, false);
    let (bracketed, paren_year) = (h.open_b == Some("["), h.open_b == Some("("));
    let eff_court = h.court.filter(|&ec| any_rep_supports(reg, surface, cached, ec));
    let mut score = |rep: Reporter, canon: &'static str| {
        if let Some(ec) = eff_court { if !crate::aliases::reporter_supports_court(rep, ec) { return None; } }
        let ed = rep.edition_by_abbr(canon);
        if opts.year_runs && yr.is_some_and(|y| reporter_year_contradicts(rep, canon, surface, y, h.is_vol_yr)) { rejected_by_year = true; return None; }
        let run_out = yr.is_some_and(|y| { let (s, e) = reporter_run(rep); s.is_some_and(|s| y < s) || e.is_some_and(|e| y > e) });
        let year_out = yr.is_some_and(|y| ed.is_some_and(|e| e.start().is_some_and(|s| y < s) || e.end().is_some_and(|e| y > e)));
        let form_contra = (bracketed && !rep.year_volume() && ed.is_none_or(|e| e.numbering().iter().all(|p| !p.year_volume())))
            || (paren_year && rep.year_volume() && ed.is_none_or(|e| e.numbering().iter().all(crate::registry::Numbering::year_volume)));
        let variant = !fold_eq(canon, surface);
        let punct_mis = h.open_b.is_none() && surface.contains('.') && (variant || !canon.contains('.'));
        let rj = rep.jurisdiction().unwrap_or_default();
        let form_match = match h.open_b {
            Some("(") => jurisdiction_within(rj, "au"),
            Some(_) => !jurisdiction_within(rj, "au") && !jurisdiction_within(rj, "us"),
            None if surface.contains('.') => jurisdiction_within(rj, "us"),
            None => !jurisdiction_within(rj, "us"),
        };
        Some(((rep, canon), rep.jurisdiction(), (run_out, punct_mis, jur_priority_fast(rep.jurisdiction(), opts, prio_fast), form_contra, year_out, variant, !form_match, !rep.verified())))
    };
    let hit = pick_with_reads(rep_run_iter(reg, surface, cached).filter_map(|(r, c)| score(r, c)), ctx, |(a, _), (b, _)| a.id() == b.id());
    finish_year_pick(hit, rejected_by_year, ctx)
}

fn pick_journal(reg: &Registry, surface: &str, volume: Option<u32>, year_num: Option<i16>, ctx: &mut PickCtx<'_>) -> Option<Journal> {
    let (opts, prio_fast, yr, mut rejected_by_year) = (ctx.options, ctx.prio_fast, year_num.and_then(|y| u16::try_from(y).ok()), false);
    let hit = pick_with_reads(reg.surface_journal_run(surface).filter_map(|j| {
        if opts.year_runs && yr.is_some_and(|y| !j.holds(volume, y)) { rejected_by_year = true; return None; }
        Some((j, j.jurisdiction(), (jur_priority_fast(j.jurisdiction(), opts, prio_fast), !j.verified())))
    }), ctx, |a, b| a.id() == b.id());
    finish_year_pick(hit, rejected_by_year, ctx)
}

#[inline] fn fold_and_mark_fr<'a>(series: &str, buf: &'a mut [u8; 24], m: &mut CiteMeta) -> &'a str {
    let f = fold_alnum_buf(series, buf);
    if FR_SERIES.contains(&f) || f.starts_with("rgl") || f.starts_with("regl") { m.language = Some("fr"); }
    f
}
#[inline] fn set_fr_series_lang(series: &str, m: &mut CiteMeta) { fold_and_mark_fr(series, &mut [0u8; 24], m); }

fn resolve_subsidiary_jur(series: &str, full_span_text: &str, num_s: &str, has_year: bool, options: &Options, m: &mut CiteMeta) {
    let mut buf = [0u8; 24];
    m.jurisdiction = match fold_and_mark_fr(series, &mut buf, m) {
        "li" | "sl" => Some("nz"),
        "sr" if options.jurisdiction_priority.iter().any(|p| p == "nz") => Some("nz"),
        "si" if num_s.contains('-') && !num_s.contains('/') => Some("ca"),
        "sr" | "si" if full_span_text.contains("N.I") => Some("uk-ni"),
        "sr" if num_s.contains('/') => Some("uk"),
        "si" if num_s.contains('/') || (has_year && !num_s.contains('-')) => Some("uk"),
        "ssi" => Some("uk-sc"), "wsi" | "sro" => Some("uk"),
        "altareg" | "ar" => Some("ca-ab"), "oreg" | "ontreg" | "rro" => Some("ca-on"),
        "bcreg" => Some("ca-bc"), "sor" | "dors" | "tr" | "crc" => Some("ca"), _ => m.jurisdiction,
    };
}

fn resolve_series(reg: &Registry, surface: &str, options: &Options, m: &mut CiteMeta) {
    let prio_fast = single_root_prio_bit(options);
    let mut ctx = PickCtx { options, jm: crate::v2::parse::JurMask::from_options(options), prio_fast, ambiguous: &mut m.ambiguous, dropped: &mut m.dropped };
    let jur_filter = m.jurisdiction;
    if let Some(s) = pick_with_reads(reg.surface_series_run(surface).filter_map(|s| {
        if jur_filter.is_some_and(|j| !jurisdiction_within(j, s.jurisdiction()) && !jurisdiction_within(s.jurisdiction(), j)) { return None; }
        Some((s, Some(s.jurisdiction()), jur_priority_fast(Some(s.jurisdiction()), options, prio_fast)))
    }), &mut ctx, |a, b| a.id() == b.id()) {
        m.series_row = Some(s.row_id());
        if m.jurisdiction.is_none() { m.jurisdiction = Some(s.jurisdiction()); }
        if s.language() == Some("fr") { m.language = Some("fr"); }
        if s.kind() == SeriesKind::Regulations && m.authority == Authority::Statute {
            m.authority = Authority::Regulation; m.format = Some(Format::RegulationSeries);
        }
    }
}

fn write_canonical_key(text: &str, c: &ParsedCite, parens: &[ParsedParen], alias_keys: bool, reg: &Registry, m: &mut CiteMeta, (key_buf, fold_arena): (&mut String, &mut FoldArena)) {
    let start_pos = key_buf.len();
    if write_structural_key_inner(text, c, parens, reg, m, key_buf) {
        m.structural_key = KeySlice::from_bounds(start_pos, key_buf.len());
        m.own_key = m.structural_key;
    }
    if !matches!(m.authority, Authority::Case | Authority::Unknown) { return; }
    let span_s = c.span.slice(text);
    let q = crate::aliases::AliasQuery {
        citation: None, format: m.format, authority: m.authority, jurisdiction: m.jurisdiction,
        reporter_id: reporter_of(m, reg).map(Reporter::id),
        has_year: m.year_num.is_some(), court_id: court_of(m, reg).map(Court::id),
        structural: m.structural_key.as_str(key_buf),
    };
    if let Some((alias_key, handle)) = crate::aliases::resolve_static(&q, || { let fk = fold_arena.fold_compact(span_s); fold_arena.as_str(fk) }) {
        m.alias_row = Some(handle);
        if alias_keys {
            let ak_start = key_buf.len();
            key_buf.push_str(alias_key);
            m.own_key = KeySlice::from_bounds(ak_start, key_buf.len());
            m.alias_backed = true;
        }
    }
}

fn write_structural_key_inner(text: &str, c: &ParsedCite, parens: &[ParsedParen], reg: &Registry, m: &CiteMeta, dst: &mut String) -> bool {
    let mut inp = StructuralKeyInput {
        authority: m.authority, format: m.format, span_text: c.span.slice(text), title_text: cite_title(text, c),
        jurisdiction: m.jurisdiction, year_u16: m.year_num.and_then(|y| u16::try_from(y).ok()),
        series_obj: m.series_row.and_then(|r| reg.series_by_row(r)), dedup_year_vol: true,
        is_unreported_grammar: c.diagnostic_reason == "unreported_grammar",
        ..Default::default()
    };
    let mut ccj_div: Option<&str> = None;
    fn set_db<'a>(inp: &mut StructuralKeyInput<'a>, text: &'a str, m: &CiteMeta, svc_sp: ByteSpan) {
        let svc = svc_sp.slice(text);
        inp.db_canonical = Some(m.reporter_canonical.unwrap_or(svc));
        inp.is_gr = matches_ascii_ci(svc.trim_end_matches('.'), &["G.R", "GR"]);
    }
    match (m.format, c.kind) {
        (Some(Format::Neutral), CiteKind::Case(CaseCite::Neutral { year, court, number, division, .. })) => {
            inp.year = Some(year.slice(text)); inp.number = Some(number.slice(text));
            inp.court_id = court_of(m, reg).map(Court::id);
            inp.court_surface = Some(court.slice(text)); ccj_div = division.map(|d| d.slice(text));
        }
        (Some(Format::CanLii), CiteKind::Case(CaseCite::CanLii { year, number })) => { inp.year = Some(year.slice(text)); inp.number = Some(number.slice(text)); }
        (Some(Format::Reporter), CiteKind::Case(CaseCite::Reporter { year, volume, reporter, division, page, bracketed })) => {
            let rep_s = reporter.slice(text);
            let sy_buf;
            let pair = reporter_of(m, reg).map(|rep| (rep, m.reporter_canonical.unwrap_or(rep_s)));
            let sy_yr = year.is_none().then(|| volume.zip(pair).and_then(|(v, (r, c))| short_year_century(r, c, v.slice(text)))).flatten();
            if let Some(yr) = sy_yr { sy_buf = fmt_u16_4(yr); inp.year = std::str::from_utf8(&sy_buf).ok(); }
            else { inp.year = year.map(|y| y.slice(text)); inp.volume = volume.map(|v| v.slice(text)); }
            inp.page = Some(page.slice(text)); inp.reporter_surface = Some(rep_s); inp.bracketed = bracketed;
            inp.court_text = crate::v2::project::reporter_division_court_text(text, division);
            inp.reporter_pair = pair;
            return write_structural_key(dst, &inp, reg, |_| false);
        }
        (Some(Format::Publication), CiteKind::Sec(SecCite::Journal { volume, year, journal, page, .. })) if m.authority == Authority::Journal => {
            inp.volume = volume.map(|v| v.slice(text)); inp.year = year.map(|y| y.slice(text));
            inp.page = page.map(|p| start_page(p.slice(text))); inp.pin_text = c.pin_cite_span.map(|p| p.slice(text));
            let surf = journal.slice(text);
            let mut jbuf = StackBuf::<64>::new();
            inp.journal_abbr = Some(match m.journal_row.and_then(|r| reg.journal_by_row(r)).map(Journal::abbreviation) {
                Some(abbr) => match journal_series_split(surf) {
                    Some((_, ser)) if !abbr.ends_with(ser) && jbuf.push_pair(abbr, " ", ser, "") => jbuf.as_str().unwrap_or(abbr),
                    _ => abbr,
                },
                None => surf,
            });
            return write_structural_key(dst, &inp, reg, |_| false);
        }
        (Some(Format::Database), CiteKind::Case(CaseCite::Database { service, year, number, .. })) => {
            let (svc_s, num_s) = (service.slice(text).trim_end_matches('.'), number.slice(text));
            if svc_s.eq_ignore_ascii_case("eKLR") { return false; }
            inp.year = year.map(|y| y.slice(text));
            if matches!(svc_s, "ECLI" | "EU" | "CE") && num_s.contains(':') {
                inp.db_canonical = Some("ECLI");
                inp.number = Some(strip_prefix_ascii_ci(num_s, "ecli:").unwrap_or(num_s));
            } else { inp.number = Some(num_s); set_db(&mut inp, text, m, service); }
        }
        (Some(Format::Database), CiteKind::Case(CaseCite::Reporter { reporter, year, volume, page, .. })) => { inp.volume = volume.or(year).map(|y| y.slice(text)); inp.number = Some(page.slice(text)); set_db(&mut inp, text, m, reporter); }
        (Some(Format::Docket), CiteKind::Case(CaseCite::Docket { docket, .. })) => { inp.court_id = court_of(m, reg).map(Court::id); inp.docket = Some(crate::v2::project::strip_docket_prefix(docket.slice(text))); }
        (Some(Format::StatuteVolume | Format::RegulationSeries), CiteKind::Leg(LegCite::ChapterSeries { series, year, chapter, schedule, authority })) => {
            inp.series_surface = Some(crate::v2::project::norm_chap_series(series.slice(text)));
            inp.year = year.map(|y| y.slice(text)); inp.chapter = chapter.map(|ch| ch.slice(text));
            if authority == Authority::Regulation { inp.regulation = schedule.map(|r| r.slice(text)); }
        }
        (Some(Format::StatuteVolume | Format::RegulationSeries), CiteKind::Leg(LegCite::Cap { chapter, year, .. })) => { inp.series_surface = Some("Cap."); inp.year = year.map(|y| y.slice(text)); inp.chapter = Some(chapter.slice(text)); }
        (Some(Format::StatuteVolume), CiteKind::Leg(LegCite::Regnal { regnal, chapter })) => { inp.year = Some(regnal.slice(text)); inp.chapter = chapter.map(|ch| ch.slice(text)); }
        (Some(Format::StatuteVolume), CiteKind::Leg(LegCite::Constitution { .. })) => { inp.is_canada_act_1982_c11 = is_canada_act_1982_c11(c.full_span.slice(text)); }
        (Some(Format::RegulationSeries), CiteKind::Leg(LegCite::Subsidiary { series, number, year, .. })) => {
            let (s, num_s, terr) = crate::v2::project::norm_subsidiary(series.slice(text), number.slice(text));
            inp.year = year.map(|y| y.slice(text));
            if let Some(t) = terr {
                let (mut sb, mut nb) = (StackBuf::<32>::new(), StackBuf::<48>::new());
                let (Some(ss), true) = (format_terr_series(s, t, &mut sb), nb.push_pair(num_s, " ", t, "")) else { return false };
                inp.series_surface = Some(ss); inp.regulation = nb.as_str();
                return write_structural_key(dst, &inp, reg, |_| false);
            }
            inp.series_surface = Some(s);
            if crate::v2::project::sub_has_chapter_label(text, c.span, series, number) { inp.chapter = Some(num_s); } else { inp.number = Some(num_s); }
        }
        (Some(Format::RegulationSeries), CiteKind::Leg(LegCite::Numbered { number, year, .. })) => { inp.number = Some(number.slice(text)); inp.year = year.map(|y| y.slice(text)); }
        (Some(Format::Code), CiteKind::Leg(LegCite::Code { volume, series, section, .. })) => {
            let sr = series.slice(text);
            inp.series_surface = Some(if inp.series_obj.is_some() { sr } else { crate::v2::project::split_code_chapter(sr).map_or(sr, |(b, _)| b) });
            inp.volume = volume.map(|v| v.slice(text)); inp.section = Some(section.slice(text));
        }
        _ => if m.authority != Authority::Constitution { return false; },
    }
    let has_ccj = |t: &str| ccj_div.is_some_and(|d| has_ascii_word_ci(d, t))
        || cite_parens(c, parens).iter().any(|p| has_ascii_word_ci(p.content.slice(text), t));
    write_structural_key(dst, &inp, reg, has_ccj)
}

// ============================================================================
// 2. Adjacent Parallel Grouping + Single Union-Find Authority Clustering
// ============================================================================

/// Group adjacent parallel citations, normalize titled chapters & OCR twins,
/// and build flat [`AuthorityCluster`]s via a single `UnionFind` pass.
pub(crate) fn cluster_all(scan: &DocScan<'_>, options: &Options, explicit_notes: Option<&[NoteRange]>, sc: &mut super::Scratch) {
    let (notes, cites, parens) = (explicit_notes.unwrap_or(&sc.inferred_notes), sc.parsed.cites.as_slice(), sc.parsed.parens.as_slice());
    let (meta, key_buf, fold_arena, cs) = (sc.meta.as_mut_slice(), &mut sc.key_buf, &mut sc.fold_arena, &mut sc.cluster_scratch);
    let (clusters, cluster_keys, cluster_members) = (&mut sc.clusters, &mut sc.cluster_keys, &mut sc.cluster_members);
    cs.clear(); clusters.clear(); cluster_keys.clear(); cluster_members.clear();
    let n = cites.len();
    if n == 0 { return; }
    let reg = registry::registry();
    if options.parallel { group_parallels(scan.text, cites, parens, meta, options, key_buf, fold_arena); }
    collapse_ocr_twins(scan.text, cites, meta, fold_arena, &mut cs.ocr_groups);
    propagate_titled_chapters(scan.text, cites, meta, fold_arena, &mut cs.chap_map);
    attach_anchor_titles(scan, notes, cites, meta, &mut cs.anchor_seen_note, &mut cs.anchor_mentions);
    cs.init_uf(n);
    for (i, m) in meta.iter().enumerate().take(n) {
        if !m.dropped { if let Some(pg) = m.parallel_group { cs.union(pg, i as u32); } }
    }
    let v = ClusterView { text: scan.text, options, cites, meta, key_buf, reg };
    union_exact_keys_and_styles(v, fold_arena, cs);
    union_ambiguous_reporters_and_stat_vols(v, fold_arena, cs);
    union_inline_leg_parallels(v, fold_arena, cs);
    union_stripped_and_numbered_legislation(v, fold_arena, cs);
    union_treaty_prefixes_acronyms_and_usc(v, fold_arena, cs);
    union_statutory_cross_bridges(v, fold_arena, cs);
    union_case_styles(v, fold_arena, cs);
    let mut out = ClusterOut { clusters, keys: cluster_keys, members: cluster_members };
    materialize_clusters(scan.text, cites, meta, key_buf, fold_arena, cs, &mut out);
}

#[inline] fn leg_numbered_conflict(text: &str, a: &ParsedCite, b: &ParsedCite) -> bool {
    match (a.kind, b.kind) {
        (CiteKind::Leg(LegCite::Numbered { number: na, .. }), CiteKind::Leg(LegCite::Numbered { number: nb, .. })) =>
            !na.slice(text).trim().trim_start_matches('0').eq_ignore_ascii_case(nb.slice(text).trim().trim_start_matches('0')),
        (CiteKind::Leg(LegCite::Subsidiary { series: sa, number: na, .. }), CiteKind::Leg(LegCite::Subsidiary { series: sb, number: nb, .. })) =>
            fold_eq(sa.slice(text), sb.slice(text)) && !na.slice(text).trim().trim_start_matches('0').eq_ignore_ascii_case(nb.slice(text).trim().trim_start_matches('0')),
        (CiteKind::Leg(LegCite::Cap { .. }), CiteKind::Leg(LegCite::Numbered { .. }))
        | (CiteKind::Leg(LegCite::Numbered { .. }), CiteKind::Leg(LegCite::Cap { .. })) => true,
        _ => false,
    }
}
#[inline] fn collective_year_range<'a>(text: &'a str, c: &ParsedCite, m: &CiteMeta) -> Option<&'a str> {
    match c.kind {
        CiteKind::Leg(LegCite::Titled { year: Some(ys), .. }) if m.year_num.is_none() => Some(ys.slice(text)),
        _ => None,
    }
}
#[inline] fn cap_styles_conflict(text: &str, a: &ParsedCite, b: &ParsedCite) -> bool {
    a.style.zip(b.style).is_some_and(|(s1, s2)| {
        let (t1, t2) = (strip_leg_title(s1.slice(text)), strip_leg_title(s2.slice(text)));
        !t1.is_empty() && !t2.is_empty() && !fold_eq(t1, t2)
    })
}
fn tail_decision_year(text: &str, c: &ParsedCite) -> Option<i16> {
    let tail = text.get(c.full_span.end as usize..window_end(text, c.full_span.end as usize, 52)).unwrap_or("").split([';', '\n']).next().unwrap_or("");
    let cue = ["order dated ", "order of ", "judgment of ", "judgement of ", "judgment dated ", "judgement dated ", "decision of ", "ruling of "]
        .iter().find_map(|&k| find_ascii_ci(tail, k.as_bytes()).map(|p| &tail[p + k.len()..]))?;
    cue.as_bytes().windows(4).find(|w| is_year_bytes(w)).and_then(|w| std::str::from_utf8(w).ok()?.parse::<i16>().ok())
}
fn arb_stage_conflict(text: &str, a: &ParsedCite, am: &CiteMeta, b: &ParsedCite, bm: &CiteMeta) -> bool {
    if !matches!(a.kind, CiteKind::Case(CaseCite::Docket { .. })) || !matches!(b.kind, CiteKind::Case(CaseCite::Docket { .. })) { return false; }
    if let Some(yb) = tail_decision_year(text, b).filter(|&y| bm.year_num != Some(y)) {
        let ya = tail_decision_year(text, a);
        if ya.map_or(a.span.start < b.span.start, |y| y != yb) { return true; }
    }
    if !matches!((am.year_num, bm.year_num), (Some(y1), Some(y2)) if y1 != y2) { return false; }
    const STAGES: &[(&[&[u8]], u8)] = &[
        (&[b"decision on jurisdiction", b"preliminary objection", b"confirmation of charges"], 1), (&[b"annulment"], 2),
        (&[b"procedural order"], 3), (&[b"award"], 4), (&[b"reparation"], 5), (&[b"sentencing"], 6), (&[b"conviction"], 7), (&[b"appeal"], 8),
    ];
    let stage_of = |c: &ParsedCite| -> u8 {
        let w = text.get(c.full_span.start as usize..window_end(text, c.full_span.end as usize, 64)).unwrap_or("").split([';', '\n']).next().unwrap_or("");
        STAGES.iter().find_map(|&(cues, id)| contains_any_ascii_ci(w, cues).then_some(id)).unwrap_or(0)
    };
    let (s1, s2) = (stage_of(a), stage_of(b)); s1 != 0 && s2 != 0 && s1 != s2
}
fn docket_without_trailing_year(s: &str) -> (&str, Option<i16>) {
    s.rsplit_once(' ').filter(|(_, t)| is_year_str(t)).and_then(|(h, t)| t.parse().ok().map(|y| (h, Some(y)))).unwrap_or((s, None))
}

fn union_exact_keys_and_styles(v: ClusterView<'_>, fold_arena: &mut FoldArena, cs: &mut ClusterScratch) {
    for (i, m) in v.meta.iter().enumerate().take(v.cites.len()) {
        if !is_active_full(m) { continue; }
        if let Some(ks) = m.own_key.as_str(v.key_buf) { union_key_neutral_code(v, i, ks, cs); }
        if m.authority.is_legislation() { union_leg_titles(v, i, fold_arena, cs); }
        else if matches!(m.authority, Authority::Webpage | Authority::Book | Authority::BookChapter | Authority::Journal | Authority::GovernmentDocument | Authority::ParliamentaryPaper) { union_secondary_urls(v, i, fold_arena, cs); }
        else if m.authority == Authority::Case { union_case_rep_dockets(v, i, fold_arena, cs); }
    }
    for &(ci, bh) in &cs.yearless_books { if let Some(d) = cs.unique_dated_book.get(bh) { uf_union(&mut cs.parent, &mut cs.rank, d, ci); } }
    for &(ci, dh) in &cs.yearless_dockets { if let Some(d) = cs.unique_dated_docket.get(dh) { if !arb_stage_conflict(v.text, &v.cites[d as usize], &v.meta[d as usize], &v.cites[ci as usize], &v.meta[ci as usize]) { uf_union(&mut cs.parent, &mut cs.rank, d, ci); } } }
}

fn union_key_neutral_code(v: ClusterView<'_>, i: usize, ks: &str, cs: &mut ClusterScratch) {
    let (text, cites, meta, reg) = (v.text, v.cites, v.meta, v.reg);
    let is_year_only_db = ks.starts_with("4:database:") && { let mut rev = ks.rsplit(':'); matches!((rev.next(), rev.next()), (Some(a), Some(b)) if a == b && is_year_str(a)) };
    if let Some(prev) = (!is_year_only_db).then(|| map_or_insert(&mut cs.key_to_cite, fold_word_hash(ks), i as u32)).flatten().filter(|&p| v.key(p as usize) == Some(ks)) {
        let swapped_cap = ks.starts_with("4:statute:-:") && matches!(cites[i].kind, CiteKind::Leg(LegCite::Cap { .. })) && matches!(cites[prev as usize].kind, CiteKind::Leg(LegCite::Cap { .. })) && cap_styles_conflict(text, &cites[prev as usize], &cites[i]);
        let omnibus_un = (ks.contains("fccc") || ks.contains(":un")) && {
            let dec_id = |idx: usize| -> Option<&str> {
                let clause = text.get(window_start(text, cites[idx].full_span.start as usize, 360)..cites[idx].full_span.end as usize).unwrap_or("").rsplit([';', '\n']).next().unwrap_or("");
                ["decision ", "resolution "].iter().find_map(|&cue| {
                    let tok = clause[rfind_ascii_ci(clause, cue.as_bytes())? + cue.len()..].split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ';' | ')')).next().unwrap_or("");
                    (!tok.is_empty() && tok.bytes().any(|b| b.is_ascii_digit())).then_some(tok)
                })
            };
            dec_id(prev as usize).zip(dec_id(i)).is_some_and(|(a, b)| !a.eq_ignore_ascii_case(b))
        };
        let journal_style_conflict = (meta[i].authority == Authority::Journal
            || (meta[i].authority == Authority::Case && matches!(cites[i].kind, CiteKind::Case(CaseCite::Reporter { year: Some(yr), page, .. }) if start_page(page.slice(text)) == yr.slice(text))))
            && {
                let s1 = cites[prev as usize].style.or(meta[prev as usize].inherited_style).map(|s| normalize_ref_name(s.slice(text)));
                let s2 = cites[i].style.or(meta[i].inherited_style).map(|s| normalize_ref_name(s.slice(text)));
                s1.zip(s2).is_some_and(|(a, b)| a.len() >= 8 && b.len() >= 8 && !fold_eq(a, b) && !shared_content_words_ge2(a, b))
            };
        if !swapped_cap && !omnibus_un && !journal_style_conflict && !arb_stage_conflict(text, &cites[prev as usize], &meta[prev as usize], &cites[i], &meta[i]) { cs.union(prev, i as u32); }
    }
    if let Some([yr_s, ct_id, num_s]) = (meta[i].format == Some(Format::Neutral)).then(|| split_key::<3>(ks, "4:neutral:")).flatten().filter(|[_, c, _]| !c.starts_with("ccj")) {
        let base_ct = court_of(&meta[i], reg).and_then(Court::parent)
            .or_else(|| ct_id.split_once('-').map(|(p, _)| p).filter(|p| p.len() >= 4))
            .or_else(|| (ct_id.len() >= 7).then(|| (5..ct_id.len()).rev().find_map(|k| reg.surface_court_run(&ct_id[..k]).next().filter(|ct| ct.id().eq_ignore_ascii_case(&ct_id[..k])).map(Court::id))).flatten()).unwrap_or(ct_id);
        let bh = fold_word_hash(base_ct).wrapping_mul(MIX_A) ^ fold_word_hash(yr_s).wrapping_mul(MIX_B) ^ fold_word_hash(num_s);
        if let Some(prev) = map_or_insert(&mut cs.neutral_base_to_cite, bh, i as u32) {
            let p_ct = court_of(&meta[prev as usize], reg).map(Court::id).unwrap_or("");
            if p_ct == base_ct || ct_id == base_ct || p_ct == ct_id { cs.union(prev, i as u32); }
        }
    }
    let Some((ser_s, after)) = ks.strip_prefix("4:code:").and_then(|r| r.split_once(':')) else { return };
    let Some((title_s, sec_s)) = after.split_once(':') else { return };
    let fam = match ser_s {
        "cfr" => sec_s.split_once('.').filter(|(p, _)| !title_s.is_empty() && !p.is_empty()).map(|(p, _)| ("cfr_part", p)),
        "usc" if !title_s.is_empty() => {
            let base = sec_s.split('-').next().unwrap_or(sec_s);
            let d_end = base.bytes().take_while(u8::is_ascii_digit).count();
            (d_end >= 2 && base.as_bytes().get(d_end).is_some_and(u8::is_ascii_alphabetic)).then(|| ("usc_fam", &base[..d_end + usize::from(d_end >= 4)]))
        }
        _ if title_s == "-" && !ser_s.is_empty() => sec_s.rsplit_once('-').filter(|(p, _)| !p.is_empty() && p.bytes().any(|b| b.is_ascii_digit())).map(|(p, _)| ("state_code", p)),
        _ => None,
    };
    let Some((tag, part_s)) = fam else { return };
    let ph = fold_word_hash(tag) ^ fold_word_hash(ser_s).wrapping_mul(MIX_C) ^ fold_word_hash(title_s).wrapping_mul(MIX_A) ^ fold_word_hash(part_s).wrapping_mul(MIX_B);
    if let Some(prev) = map_or_insert(&mut cs.key_to_cite, ph, i as u32).filter(|&p| meta[p as usize].authority == meta[i].authority && v.key(p as usize).is_some_and(|pk| pk.starts_with("4:code:"))) { cs.union(prev, i as u32); }
}
fn in_secondary_single_quoted_title(text: &str, start: usize, end: usize) -> bool {
    if !in_single_quoted_title(text, start, end) { return false; }
    let post = text.get(end..window_end(text, end, 160)).unwrap_or("");
    if post.starts_with(':') { return true; }
    let pb = post.as_bytes();
    let Some((rel, q)) = post.match_indices(['\u{2019}', '\'']).find(|&(i, q)| !(i > 0 && pb[i - 1].is_ascii_alphanumeric() && pb.get(i + q.len()).is_some_and(u8::is_ascii_alphanumeric))) else { return false };
    let after = post[rel + q.len()..].trim_start_matches([',', ' ', '\t']);
    let ab = after.as_bytes();
    if ab.len() < 6 || !matches!(ab[0], b'(' | b'[') { return false; }
    let (mut digs, mut n) = ([0u8; 4], 0usize);
    for &b in &ab[1..ab.len().min(7)] {
        if b.is_ascii_digit() { digs[n] = b; n += 1; if n == 4 { break; } }
        else if b != b' ' { return false; }
    }
    n == 4 && is_year_bytes(&digs)
}

fn union_leg_titles(v: ClusterView<'_>, i: usize, fold_arena: &mut FoldArena, cs: &mut ClusterScratch) {
    let (text, cites, meta, key_buf) = (v.text, v.cites, v.meta, v.key_buf);
    if cites[i].pins_len == 0 && in_secondary_single_quoted_title(text, cites[i].full_span.start as usize, cites[i].full_span.end as usize) { return; }
    let stripped = anchor_leg_core(text, &cites[i], &meta[i]);
    if stripped.len() >= 4 {
        let core_title = strip_leg_org_prefix(stripped);
        let (canon_fk, jur_fk, jur_hash) = cached_leg_canon(cs, fold_arena, core_title);
        let yr = meta[i].year_num.unwrap_or(0);
        let (mut unioned, mut prev_jur) = (false, None::<&'static str>);
        if let Some(prev) = map_or_insert(&mut cs.leg_title_to_cite, leg_yr_hash(canon_fk.hash, yr), i as u32) {
            let (_, _, prev_jh) = cached_leg_canon(cs, fold_arena, strip_leg_org_prefix(anchor_leg_core(text, &cites[prev as usize], &meta[prev as usize])));
            let exact_jur_key = meta[prev as usize].jurisdiction == meta[i].jurisdiction && prev_jh == jur_hash && v.key(prev as usize) == v.key(i);
            if meta[prev as usize].year_num == meta[i].year_num && exact_jur_key
                && collective_year_range(text, &cites[prev as usize], &meta[prev as usize]) == collective_year_range(text, &cites[i], &meta[i])
                && !leg_numbered_conflict(text, &cites[prev as usize], &cites[i])
            { cs.union(prev, i as u32); unioned = true; prev_jur = meta[prev as usize].jurisdiction; }
        }
        if yr > 0 {
            let one_sv = |a: usize, b: usize| meta[a].format == Some(Format::StatuteVolume) && cites[a].style.is_some() && meta[b].own_key.is_empty();
            for adj in [yr - 1, yr + 1] {
                if let Some(&prev) = cs.leg_title_to_cite.get(&leg_yr_hash(canon_fk.hash, adj)).filter(|&&p| opt_eq(meta[p as usize].jurisdiction, meta[i].jurisdiction) && (one_sv(p as usize, i) || one_sv(i, p as usize)) && !leg_numbered_conflict(text, &cites[p as usize], &cites[i])) { cs.union(prev, i as u32); }
            }
        }
        if (!unioned || meta[i].jurisdiction != prev_jur) && jur_fk.len >= 4 && !(yr == 0 && contrasts_with_dated_version(text, cites[i].full_span.end as usize, stripped)) { cs.leg_jur_stripped.entry_vec(jur_fk.hash).push((i as u32, jur_hash)); }
        if !unioned {
            cs.leg_titles_all.push((i as u32, canon_fk, yr));
            let fk = fold_arena.fold_words(core_title);
            let (cs_cur, fk_s, fk_diff) = (fold_arena.as_str(canon_fk), fold_arena.as_str(fk), fk.hash != canon_fk.hash);
            if let Some(prev) = cs.leg_by_year.get(&yr).and_then(|bucket| {
                bucket.iter().copied().find(|&(prev, pfk)| {
                    if !opt_eq(meta[prev as usize].jurisdiction, meta[i].jurisdiction) || !keys_compat(meta, key_buf, prev as usize, i)
                        || collective_year_range(text, &cites[prev as usize], &meta[prev as usize]) != collective_year_range(text, &cites[i], &meta[i]) { return false; }
                    let ps = fold_arena.as_str(pfk);
                    if ps == cs_cur {
                        let prev_core = strip_leg_org_prefix(anchor_leg_core(text, &cites[prev as usize], &meta[prev as usize]));
                        let prev_jh = cs.leg_canon_cache.get(&fnv1a64(prev_core.as_bytes())).map_or(0, |&(_, _, h)| h);
                        return meta[prev as usize].jurisdiction == meta[i].jurisdiction && prev_jh == jur_hash && v.key(prev as usize) == v.key(i) && !leg_numbered_conflict(text, &cites[prev as usize], &cites[i]);
                    }
                    let opt_or_inv = |x: &str| leg_titles_optional_act(ps, x) || leg_titles_inverted(ps, x);
                    !leg_numbered_conflict(text, &cites[prev as usize], &cites[i])
                        && (opt_or_inv(cs_cur) || (fk_diff && opt_or_inv(fk_s)) || (yr > 0 && same_year_leg_fuzzy_match(ps, cs_cur)))
                }).map(|(prev, _)| prev)
            }) { cs.union(prev, i as u32); }
            cs.leg_by_year.entry_vec(yr).push((i as u32, canon_fk));
        }
    }
    if let CiteKind::Leg(LegCite::Numbered { number, .. }) = cites[i].kind {
        let np = number.slice(text).trim().trim_start_matches('0');
        if !np.is_empty() { cs.leg_numbered_to_cites.entry_vec(fold_word_hash(last_leg_noun(cite_title(text, &cites[i]))).wrapping_mul(MIX_A) ^ fold_word_hash(np).wrapping_mul(MIX_B) ^ (meta[i].year_num.unwrap_or(0) as u64)).push(i as u32); }
    }
    if let CiteKind::Leg(LegCite::Regnal { regnal, chapter: Some(ch) }) = cites[i].kind { if let Some(prev) = map_or_insert(&mut cs.regnal_to_cite, normalized_regnal_hash(regnal.slice(text), ch.slice(text)), i as u32) { cs.union(prev, i as u32); } }
}
fn union_secondary_urls(v: ClusterView<'_>, i: usize, fold_arena: &mut FoldArena, cs: &mut ClusterScratch) {
    let (text, cites, meta) = (v.text, v.cites, v.meta);
    if meta[i].authority == Authority::Webpage {
        let nu = norm_url_of(text, &cites[i]);
        if nu.len() >= 10 && (nu.contains('/') || cites[i].style.is_some_and(|s| s.slice(text).trim().len() >= 4)) {
            let uh = if nu.contains('/') { fold_word_hash(nu) } else { fold_word_hash(nu) ^ fold_word_hash(cites[i].style.unwrap().slice(text).trim()).wrapping_mul(0x9e37_79b9) };
            if let Some(prev) = map_or_insert(&mut cs.url_to_cite, uh, i as u32) {
                if cites[prev as usize].style.zip(cites[i].style).map_or(nu.contains('/'), |(s1, s2)| fold_eq(s1.slice(text), s2.slice(text))) && norm_url_of(text, &cites[prev as usize]).eq_ignore_ascii_case(nu) { cs.union(prev, i as u32); }
            }
        }
        return;
    }
    let is_gov = matches!(meta[i].authority, Authority::GovernmentDocument | Authority::ParliamentaryPaper);
    let Some(raw_s) = cites[i].style.or(meta[i].inherited_style).map(|s| s.slice(text))
        .or_else(|| is_gov.then(|| cites[i].span.slice(text)).filter(|s| s.len() >= 6 && s.bytes().any(|b| b.is_ascii_digit()))) else { return };
    let norm = normalize_ref_name(raw_s);
    if norm.len() < if is_gov { 6 } else { 10 } || !norm.contains(' ') { return; }
    let (fk, yr) = (normalize_pub_style_for_cluster(fold_arena, norm), meta[i].year_num.unwrap_or(0));
    let book_pg = |idx: usize| match cites[idx].kind { CiteKind::Sec(SecCite::Book { page, .. }) => page.map(|p| p.slice(text).trim()), _ => None };
    let cur_pg = book_pg(i);
    let match_prev = cs.pub_style_to_cite.get(&(fk.hash, yr)).and_then(|bucket| bucket.iter().copied().find(|&prev| {
        meta[prev as usize].authority == meta[i].authority && { let pp = book_pg(prev as usize); if meta[i].authority == Authority::BookChapter { pp == cur_pg } else { opt_eq(pp, cur_pg) } }
    }));
    let cur_imp = cites[i].span.slice(text).trim();
    let imp_h = (meta[i].authority == Authority::Book && yr > 0 && (18..=224).contains(&fk.len) && !contains_any_ascii_ci(raw_s, &[b" in ", b"(ed", b"eds)"])).then(|| fold_word_hash(cur_imp));
    if let Some(prev) = match_prev { cs.union(prev, i as u32); }
    else if let Some(ih) = imp_h {
        let cur_s = fold_arena.as_str(fk);
        if let Some(prev) = cs.pub_by_yr_imprint.get(&(yr, ih)).and_then(|bucket| bucket.iter().copied().find(|&(prev, pfk)| {
            if !cites[prev as usize].span.slice(text).trim().eq_ignore_ascii_case(cur_imp) { return false; }
            let ps = fold_arena.as_str(pfk);
            is_spaced_suffix(cur_s, ps) || (!cur_s.bytes().any(|b| b.is_ascii_digit()) && !ps.bytes().any(|b| b.is_ascii_digit()) && ascii_edit_224(ps, cur_s, 2))
        }).map(|(p, _)| p)) { cs.union(prev, i as u32); }
    }
    cs.pub_style_to_cite.entry_vec((fk.hash, yr)).push(i as u32);
    if meta[i].authority == Authority::Book {
        if yr > 0 { cs.unique_dated_book.record(fk.hash, i as u32, yr, |prev, _| meta[prev as usize].year_num == Some(yr)); } else { cs.yearless_books.push((i as u32, fk.hash)); }
    }
    if let Some(ih) = imp_h { cs.pub_by_yr_imprint.entry_vec((yr, ih)).push((i as u32, fk)); }
}
fn union_case_rep_dockets(v: ClusterView<'_>, i: usize, fold_arena: &mut FoldArena, cs: &mut ClusterScratch) {
    let (text, cites, meta) = (v.text, v.cites, v.meta);
    if let CiteKind::Case(CaseCite::Reporter { year, volume, reporter, page, bracketed, .. }) = cites[i].kind {
        let pg_s = page.slice(text);
        if pg_s.bytes().all(|b| matches!(b, b'_' | b'-')) || year.is_some_and(|y| start_page(pg_s) == y.slice(text)) { return; }
        let (rh, vh, ph) = (fold_word_hash(reporter.slice(text)), volume.or(year).map_or(0, |v| fold_word_hash(v.slice(text))), fold_word_hash(pg_s));
        if let Some(prev) = map_or_insert(&mut cs.rep_tuple_to_cite, rh.wrapping_mul(MIX_A) ^ vh.wrapping_mul(MIX_B) ^ ph, i as u32) {
            let yr_ok = meta[prev as usize].year_num.zip(meta[i].year_num).is_none_or(|(y1, y2)| if volume.is_some() { y1.abs_diff(y2) <= 1 } else { y1 == y2 });
            let keys_ok = v.key(prev as usize).zip(v.key(i)).is_none_or(|(a, b)| a == b || (volume.is_some() && meta[prev as usize].year_num != meta[i].year_num && !a.contains(":pt-") && !b.contains(":pt-")));
            if yr_ok && keys_ok { cs.union(prev, i as u32); }
        }
        if (bracketed || cites[i].span.slice(text).starts_with('(')) && volume.is_none_or(|v| v.slice(text) == "1") {
            if let Some(prev) = year.and_then(|yr_sp| map_or_insert(&mut cs.rep_tuple_to_cite, rh.wrapping_mul(MIX_C) ^ fold_word_hash(yr_sp.slice(text)).wrapping_mul(MIX_B) ^ ph ^ 1, i as u32)).filter(|&p| !parallel_distinct(v, p as usize, i, false)) { cs.union(prev, i as u32); }
        }
    } else if meta[i].own_key.is_empty() && !meta[i].ambiguous {
        if matches!(cites[i].kind, CiteKind::Case(CaseCite::Database { year: Some(y), number, .. }) if y == number || is_year_str(number.slice(text))) { return; }
        let (is_dkt, mut core_raw) = (meta[i].format == Some(Format::Docket), cites[i].span.slice(text).trim());
        if is_dkt { for pref in ["joined cases ", "case ", "matter no.", "matter no ", "file no.", "file no ", "docket no.", "docket no "] { if let Some(rest) = strip_prefix_ascii_ci(core_raw, pref) { core_raw = rest.trim(); break; } } }
        if core_raw.len() < if is_dkt { 4 } else { 8 } || !core_raw.bytes().any(|b| b.is_ascii_digit()) { return; }
        let fk = if is_dkt { normalize_docket_for_cluster(fold_arena, core_raw) } else { fold_arena.fold_compact(core_raw) };
        if fk.len < 4 { return; }
        if let Some(prev) = map_or_insert(&mut cs.unkeyed_case_to_cite, fk.hash, i as u32) {
            if opt_eq(meta[prev as usize].year_num, meta[i].year_num) && meta[prev as usize].format == meta[i].format
                && !arb_stage_conflict(text, &cites[prev as usize], &meta[prev as usize], &cites[i], &meta[i])
                && !parallel_groups_distinct(v, prev as usize, i)
            { cs.union(prev, i as u32); }
        }
        if is_dkt {
            let (base, dkt_yr) = docket_without_trailing_year(fold_arena.as_str(fk));
            if base.len() >= 4 && base.bytes().any(|b| b.is_ascii_digit()) {
                let bh = fold_word_hash(base);
                if let Some(y) = dkt_yr.or(meta[i].year_num) { cs.unique_dated_docket.record(bh, i as u32, y, |_, py| py == y); } else { cs.yearless_dockets.push((i as u32, bh)); }
            }
        }
    }
}
fn union_ambiguous_reporters_and_stat_vols(v: ClusterView<'_>, fold_arena: &mut FoldArena, cs: &mut ClusterScratch) {
    let (text, cites, meta, reg) = (v.text, v.cites, v.meta, v.reg);
    for (idx, mj) in meta.iter().enumerate().take(cites.len()) { if is_active_leg(mj) && mj.format == Some(Format::StatuteVolume) { cs.stat_vols.push(idx); } }
    for (i, c) in cites.iter().enumerate() {
        if !is_active_full(&meta[i]) || !meta[i].ambiguous || meta[i].authority != Authority::Case { continue; }
        let CiteKind::Case(CaseCite::Reporter { year, volume, reporter, page, bracketed, .. }) = c.kind else { continue };
        let (mut picker, mut ybuf, pg_s) = (UniqueByKey::<u32, u32>::default(), [0u8; 4], page.slice(text));
        for (rep, canon) in reg.surface_reporter_run(reporter.slice(text)) {
            cs.cand_key.clear(); let mut kw = KeyWriter(&mut cs.cand_key); kw.hdr(":reporter:").parts(&[rep.id(), ":"]);
            if !kw.fold(canon) { continue; }
            let ok = if rep.year_volume() || bracketed || c.span.slice(text).starts_with('[') {
                year.or(volume).and_then(|ys| four_digit_year_str(ys.slice(text), &mut ybuf)).is_some_and(|y| {
                    kw.sep(y);
                    if let (Some(_), Some(vol)) = (year, volume) { let vs = vol.slice(text); if vs != y { kw.sep_num(vs); } }
                    kw.sep_num(pg_s)
                })
            } else { volume.is_some_and(|vol| kw.sep_num(vol.slice(text)) && kw.sep_num(pg_s)) };
            if !ok { continue; }
            if let Some(&prev) = cs.key_to_cite.get(&fold_word_hash(&cs.cand_key)) { if v.key(prev as usize) == Some(cs.cand_key.as_str()) && !picker.push(prev, uf_find(&mut cs.parent, prev)) { break; } }
        }
        if let Some(prev) = picker.finish_val() { cs.union(prev, i as u32); }
    }
    for sv_pos in 0..cs.stat_vols.len() {
        let i = cs.stat_vols[sv_pos];
        let k_i = v.key(i);
        let Some([j_i, s_i, y_i, c_i]) = k_i.and_then(|k| split_key::<4>(k, "4:statute:")) else { continue };
        if s_i == "cap" && cites[i].style.is_some() {
            let st_i = leg_core(text, &cites[i]);
            if st_i.len() >= 4 {
                let fk_i = canon_leg(fold_arena, st_i);
                if let Some(j) = cs.stat_vols[..sv_pos].iter().copied().find(|&j| same_statute_series_chapter(v.key(j), k_i) && cites[j].style.is_some_and(|sj| canon_leg(fold_arena, sj.slice(text)).hash == fk_i.hash)) { cs.union(j as u32, i as u32); }
            }
        }
        if y_i == "-" {
            if let Some(t) = pick_unique_root(&mut cs.parent, cs.stat_vols.iter().copied().filter(|&j| j != i).filter_map(|j| {
                let [j_j, s_j, y_j, c_j] = v.key(j).and_then(|k| split_key::<4>(k, "4:statute:"))?;
                (j_j == j_i && s_j == s_i && c_j == c_i && is_year_str(y_j)).then_some(j as u32)
            })) {
                let tr = cs.find(t);
                if !cs.stat_vols.iter().any(|&k| uf_find(&mut cs.parent, k as u32) == tr && cap_styles_conflict(text, &cites[i], &cites[k])) { cs.union(t, i as u32); }
            }
        }
    }
}

fn union_stripped_and_numbered_legislation(v: ClusterView<'_>, fold_arena: &mut FoldArena, cs: &mut ClusterScratch) {
    let (text, cites, meta, key_buf) = (v.text, v.cites, v.meta, v.key_buf);
    let union_subgroup = |sub: &[(u32, u64)], parent: &mut [u32], rank: &mut [u8]| {
        if sub.len() < 2 { return; }
        let (mut jur_p, mut sj_p, mut key_p, mut has_unq) = (UniquePicker::<&'static str>::default(), UniquePicker::<u64>::default(), None::<&str>, false);
        for &(idx, sj_h) in sub {
            if let Some(j) = meta[idx as usize].jurisdiction { if !jur_p.push(j) { return; } }
            if sj_h != 0 { if !sj_p.push(sj_h) { return; } } else { has_unq = true; }
            let eff_k = meta[idx as usize].own_key.as_str(key_buf).or_else(|| {
                let nx = idx as usize + 1;
                (nx < cites.len() && uf_find(parent, nx as u32) == uf_find(parent, idx)).then(|| meta[nx].own_key.as_str(key_buf)).flatten()
            });
            if let Some(k) = eff_k {
                if let Some(pk) = key_p { if pk != k && !same_statute_series_chapter(Some(pk), Some(k)) { return; } }
                else { key_p = Some(k); }
            }
        }
        let all_same_yr = meta[sub[0].0 as usize].year_num.is_some() && sub.iter().all(|&(idx, _)| meta[idx as usize].year_num == meta[sub[0].0 as usize].year_num);
        if !all_same_yr && matches!(sj_p, UniquePicker::One(_)) && has_unq {
            let yl_qual_vs_dated_unq = sub.iter().any(|&(idx, sj_h)| sj_h != 0 && meta[idx as usize].year_num.is_none())
                && sub.iter().any(|&(idx, sj_h)| sj_h == 0 && meta[idx as usize].year_num.is_some());
            if yl_qual_vs_dated_unq || sub.iter().any(|&(idx, sj_h)| {
                let raw = leg_core(text, &cites[idx as usize]);
                sj_h == 0 && (is_generic_code_title(raw) || matches_ascii_ci(raw, EXTRA_GENERIC_CODES))
            }) { return; }
        }
        let sub_sj = match sj_p { UniquePicker::One(h) => h, _ => 0 };
        let sub_jur = match jur_p { UniquePicker::One(j) => Some(j), _ => None };
        let cap_jur_mismatch = |idx: usize, sj: u64| {
            matches!(cites[idx].kind, CiteKind::Leg(LegCite::Cap { .. }))
                && ((sub_sj != 0 && sj != sub_sj) || (sub_jur.is_some() && meta[idx].jurisdiction != sub_jur))
        };
        let Some(&(first, _)) = sub.iter().find(|&&(idx, sj)| !cap_jur_mismatch(idx as usize, sj)) else { return };
        let first_core = leg_core(text, &cites[first as usize]).trim();
        if canonical_leg_noun(first_core).is_some() { return; }
        for &(other, o_sj) in sub {
            if other == first || cap_jur_mismatch(other as usize, o_sj) { continue; }
            if keys_compat(meta, key_buf, first as usize, other as usize)
                && collective_year_range(text, &cites[first as usize], &meta[first as usize]) == collective_year_range(text, &cites[other as usize], &meta[other as usize])
                && !leg_numbered_conflict(text, &cites[first as usize], &cites[other as usize]) { uf_union(parent, rank, first, other); }
        }
    };
    for members in cs.leg_jur_stripped.active_vecs() {
        if members.len() < 2 { continue; }
        if UniquePicker::pick_unique(members.iter().filter_map(|&(idx, _)| meta[idx as usize].year_num)).is_some() || members.iter().all(|&(idx, _)| meta[idx as usize].year_num.is_none()) {
            union_subgroup(members, &mut cs.parent, &mut cs.rank);
        } else {
            let (mut seen_yrs, mut nyrs) = ([0i16; 16], 0usize);
            for &(idx, _) in members { if let Some(y) = meta[idx as usize].year_num { if !seen_yrs[..nyrs].contains(&y) && nyrs < seen_yrs.len() { seen_yrs[nyrs] = y; nyrs += 1; } } }
            for &y in &seen_yrs[..nyrs] {
                cs.sub_jur_buf.clear(); cs.sub_jur_buf.extend(members.iter().copied().filter(|&(idx, _)| meta[idx as usize].year_num == Some(y)));
                union_subgroup(&cs.sub_jur_buf, &mut cs.parent, &mut cs.rank);
            }
        }
    }
    for members in cs.leg_numbered_to_cites.active_vecs() {
        for (a_pos, &a) in members.iter().enumerate() {
            let ta = leg_core(text, &cites[a as usize]);
            let (sa, jha) = strip_jur_and_paren_leg_title(fold_arena, ta, None);
            for &b in &members[a_pos + 1..] {
                if uf_find(&mut cs.parent, a) == uf_find(&mut cs.parent, b) || !opt_eq(meta[a as usize].jurisdiction, meta[b as usize].jurisdiction) { continue; }
                let tb = leg_core(text, &cites[b as usize]);
                let (sb, jhb) = strip_jur_and_paren_leg_title(fold_arena, tb, None);
                if jha != 0 && jhb != 0 && jha != jhb { continue; }
                let (sas, sbs) = (fold_arena.as_str(sa), fold_arena.as_str(sb));
                if has_leg_bad_word(sas) != has_leg_bad_word(sbs) { continue; }
                if !ta.contains(' ') || !tb.contains(' ') || sa.hash == sb.hash || fold_eq(ta, tb)
                    || title_initials_match(ta, tb) || title_initials_match(tb, ta) || shared_content_words_ge2(sas, sbs)
                { uf_union(&mut cs.parent, &mut cs.rank, a, b); }
            }
        }
    }
}
fn union_inline_leg_parallels(v: ClusterView<'_>, fold_arena: &mut FoldArena, cs: &mut ClusterScratch) {
    let (text, cites, meta) = (v.text, v.cites, v.meta);
    let mut prev_leg: Option<usize> = None;
    for (i, c) in cites.iter().enumerate() {
        if meta[i].dropped { continue; }
        let ok_leg = meta[i].authority.is_legislation()
            || matches!(c.kind, CiteKind::Ref(RefCite::PreOfNamed { authority }) if authority.is_legislation())
            || matches!(c.kind, CiteKind::Ref(RefCite::BareAct))
            || (meta[i].authority == Authority::Journal && c.style.is_none() && TREATY_REPRINT_TAGS[..8].iter().any(|k| c.span.slice(text).contains(k)));
        if !ok_leg { prev_leg = None; continue; }
        if let Some(p) = prev_leg {
            let (pe, cs_b) = (cites[p].full_span.end as usize, c.full_span.start as usize);
            let gap = if pe <= cs_b && cs_b - pe <= 40 && meta[i].form == Form::Full { &text[pe..cs_b] } else { ";" };
            let clean_gap = !gap.contains(';') && !gap.contains(". ") && !gap.contains("\n\n")
                && (gap.trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '(' | ')' | '[' | ']')).is_empty() || (gap.trim().starts_with('(') && gap.trim().ends_with(')')));
            if clean_gap {
                let p_named_full = matches!(cites[p].kind, CiteKind::Leg(LegCite::Titled { .. } | LegCite::Constitution { .. } | LegCite::Numbered { .. } | LegCite::Treaty { volume: None, .. }));
                let p_named_ref = matches!(cites[p].kind, CiteKind::Ref(RefCite::PreOfNamed { .. } | RefCite::BareAct)) && cs_b - pe <= 24;
                let i_soft = starts_ascii_ci(c.span.slice(text), &["general comment", "resolution", "ga res", "recommendation", "circular"]);
                let i_coded = c.style.is_none() && !i_soft && (matches!(c.kind, CiteKind::Leg(LegCite::Code { .. } | LegCite::ChapterSeries { .. } | LegCite::Regnal { .. } | LegCite::Treaty { volume: Some(_), .. }))
                    || (matches!(c.kind, CiteKind::Leg(LegCite::Cap { .. })) && meta[p].authority == meta[i].authority)
                    || (matches!(c.kind, CiteKind::Leg(LegCite::Subsidiary { .. })) && meta[p].authority != Authority::Statute)
                    || (matches!(c.kind, CiteKind::Leg(LegCite::Numbered { .. })) && meta[p].authority != Authority::Treaty) || meta[i].authority == Authority::Journal);
                let i_paren_named = matches!(c.kind, CiteKind::Leg(LegCite::Titled { .. }) | CiteKind::Ref(RefCite::PreOfNamed { .. })) && gap.contains('(') && !gap.contains(')');
                if meta[p].form == Form::Full && ((p_named_full && i_coded) || (matches!(cites[p].kind, CiteKind::Leg(LegCite::Code { .. })) && i_paren_named)) { cs.union(p as u32, i as u32); }
                else if p_named_ref && i_coded {
                    let raw_p = leg_core(text, &cites[p]);
                    if raw_p.len() >= 4 {
                        let pc = canon_leg(fold_arena, raw_p);
                        if let Some(prev_full) = cs.leg_title_to_cite.get(&leg_yr_hash(pc.hash, meta[i].year_num.unwrap_or(0))).copied().or_else(|| cs.leg_title_to_cite.get(&pc.hash).copied()) { cs.union(prev_full, i as u32); }
                    }
                }
            }
        }
        prev_leg = Some(i);
    }
}
fn union_treaty_prefixes_acronyms_and_usc(v: ClusterView<'_>, _fold_arena: &mut FoldArena, cs: &mut ClusterScratch) {
    let (text, cites, meta) = (v.text, v.cites, v.meta);
    if cs.leg_titles_all.len() >= 2 {
        for (i, c) in cites.iter().enumerate() {
            if !is_active_leg(&meta[i]) { continue; }
            let st = leg_core(text, c);
            if is_short_upper_acr(st) && !is_body_or_non_statute_acr(st) { cs.acr_cites.push((i as u32, fold_word_hash(st))); }
        }
        if !cs.acr_cites.is_empty() {
            for (i, c) in cites.iter().enumerate() {
                if !is_active_leg(&meta[i]) { continue; }
                let st = leg_core(text, c);
                if st.len() < 8 || !st.contains(' ') { continue; }
                let mut reg_acr = |a: &str| { let r = uf_find(&mut cs.parent, i as u32); record_unique_cluster(&mut cs.acr_map, fold_word_hash(a), i as u32, |x| x, r, &mut cs.parent); };
                for_each_leg_acronyms(st, strip_leg_org_prefix(st), false, true, &mut reg_acr);
            }
            for &(aci, ah) in &cs.acr_cites { if let Some(Some(tci)) = cs.acr_map.get(&ah).copied() { uf_union(&mut cs.parent, &mut cs.rank, tci, aci); } }
        }
    }
    let usc_sec = |i: usize| -> Option<(&str, &str)> {
        if !is_active_full(&meta[i]) { return None; }
        let CiteKind::Leg(LegCite::Code { section, .. }) = cites[i].kind else { return None };
        let t_s = v.key(i)?.strip_prefix("4:code:usc:")?.split_once(':')?.0;
        Some((t_s, section.slice(text)))
    };
    for (i, c) in cites.iter().enumerate() {
        let Some((t_s, sec_s)) = usc_sec(i) else { continue };
        if let Some((a_s, b_s)) = sec_s.split_once(['\u{2013}', '\u{2014}', '-']) {
            if let (Some(lo), Some(hi)) = (NormalizedPin::leading_u32(a_s), NormalizedPin::leading_u32(b_s)) { if hi > lo && hi - lo <= 1000 { cs.code_ranges.push((i as u32, fold_word_hash(t_s), lo, hi)); } }
        }
        if let Some(slot) = ["11", "17", "26", "35"].iter().position(|&t| t == t_s) { cs.usc_pos_titles[slot].push((i as u32, c.style.map(|st| fold_word_hash(strip_leg_title(st.slice(text)))))); }
    }
    if !cs.code_ranges.is_empty() {
        for i in 0..cites.len() {
            let Some((t_s, sec_s)) = usc_sec(i) else { continue };
            if let Some(val) = NormalizedPin::leading_u32(sec_s) {
                let th = fold_word_hash(t_s);
                for &(r_ci, rt_h, lo, hi) in &cs.code_ranges { if rt_h == th && val >= lo && val <= hi && r_ci != i as u32 { uf_union(&mut cs.parent, &mut cs.rank, r_ci, i as u32); } }
            }
        }
    }
    for members in &cs.usc_pos_titles {
        if members.len() < 2 { continue; }
        let mut style_p = UniquePicker::<u64>::default();
        for &(_, sh) in members { if let Some(h) = sh { if !style_p.push(h) { break; } } }
        if !style_p.is_conflict() { for &(ci, _) in &members[1..] { uf_union(&mut cs.parent, &mut cs.rank, members[0].0, ci); } }
    }
}
fn pick_unique_titled_by_year(v: ClusterView<'_>, yr: i16, req_auth: Option<Authority>, sub_only: bool, hn_match: Option<&str>, fold_arena: &FoldArena, cs: &mut ClusterScratch) -> Option<u32> {
    pick_unique_root(&mut cs.parent, cs.leg_by_year.get(&yr)?.iter().filter_map(|&(t_ci, t_fk)| {
        if req_auth.is_some_and(|a| v.meta[t_ci as usize].authority != a) || !v.meta[t_ci as usize].own_key.is_empty() || !matches!(v.cites[t_ci as usize].kind, CiteKind::Leg(LegCite::Titled { .. })) { return None; }
        let ts = fold_arena.as_str(t_fk);
        let t_hn = ts.rsplit(' ').next().unwrap_or("");
        if has_leg_bad_word(ts) || hn_match.is_some_and(|hn| t_hn != hn) || (sub_only && !matches!(t_hn, "regulation" | "rule" | "order") && !starts_ascii_ci(ts, &["rule of ", "regulation of ", "order of "])) { return None; }
        Some(t_ci)
    }))
}
fn union_untitled_group<T: Copy>(
    items: &[T], v: ClusterView<'_>, fold_arena: &FoldArena, cs: &mut ClusterScratch,
    same_key: impl Fn(T, T) -> bool,
    info: impl Fn(T) -> (u32, i16, Option<Authority>, bool, Option<&'static str>),
) {
    for &item in items {
        let (n_ci, y, auth, sub_only, hn) = info(item);
        let nr = cs.find(n_ci);
        if items.iter().any(|&o| same_key(item, o) && cs.find(info(o).0) != nr) { continue; }
        if let Some(t) = pick_unique_titled_by_year(v, y, auth, sub_only, hn, fold_arena, cs) { cs.union(t, n_ci); }
    }
}
fn union_statutory_cross_bridges(v: ClusterView<'_>, fold_arena: &mut FoldArena, cs: &mut ClusterScratch) {
    let (text, cites, meta, key_buf) = (v.text, v.cites, v.meta, v.key_buf);
    if cs.leg_titles_all.len() >= 2 && cs.stat_vols.iter().any(|&idx| cites[idx].style.is_some() && matches!(cites[idx].kind, CiteKind::Leg(LegCite::Cap { .. } | LegCite::ChapterSeries { .. }))) {
        for &(ci, canon_fk, yr) in &cs.leg_titles_all {
            let s = fold_arena.as_str(canon_fk);
            if s.len() < 6 || has_leg_bad_word(s) || s.contains("repeal") { continue; }
            let root = uf_find(&mut cs.parent, ci);
            if meta[ci as usize].format == Some(Format::StatuteVolume) && matches!(cites[ci as usize].kind, CiteKind::Leg(LegCite::Cap { .. } | LegCite::ChapterSeries { .. })) {
                record_unique_cluster(&mut cs.cap_by_title, canon_fk.hash, (ci, yr), |(p, _)| p, root, &mut cs.parent);
            } else if meta[ci as usize].own_key.is_empty() && yr > 0 && matches!(cites[ci as usize].kind, CiteKind::Leg(LegCite::Titled { .. })) {
                record_unique_cluster(&mut cs.titled_by_title, canon_fk.hash, (ci, yr), |(p, _)| p, root, &mut cs.parent);
            }
        }
        for (&th, &cap_opt) in &cs.cap_by_title {
            if let (Some((cap_ci, cap_yr)), Some(Some((tit_ci, tit_yr)))) = (cap_opt, cs.titled_by_title.get(&th).copied()) {
                let (_, tit_jh) = strip_jur_and_paren_leg_title(fold_arena, strip_leg_org_prefix(anchor_leg_core(text, &cites[tit_ci as usize], &meta[tit_ci as usize])), None);
                let (_, cap_jh) = strip_jur_and_paren_leg_title(fold_arena, strip_leg_org_prefix(anchor_leg_core(text, &cites[cap_ci as usize], &meta[cap_ci as usize])), None);
                let cap_raw = cites[cap_ci as usize].span.slice(text);
                let tit_raw = cites[tit_ci as usize].style.unwrap_or(cites[tit_ci as usize].span).slice(text);
                let (_, cap_span_jh) = strip_jur_and_paren_leg_title(fold_arena, strip_leg_org_prefix(cap_raw), None);
                let eff_cap_jh = if cap_jh != 0 { cap_jh } else { cap_span_jh };
                let tit_root = uf_find(&mut cs.parent, tit_ci);
                let cap_key = meta[cap_ci as usize].own_key.as_str(key_buf);
                let mut eff_tit_jur = meta[tit_ci as usize].jurisdiction;
                let mut eff_tit_jh = tit_jh;
                let mut cluster_conflict = false;
                for i in 0..cites.len() {
                    if !is_active_leg(&meta[i]) || uf_find(&mut cs.parent, i as u32) != tit_root { continue; }
                    if matches!(cites[i].kind, CiteKind::Leg(LegCite::Numbered { .. }))
                        || meta[i].own_key.as_str(key_buf).zip(cap_key).is_some_and(|(ok, ck)| ok != ck && !same_statute_series_chapter(Some(ok), Some(ck)))
                    { cluster_conflict = true; break; }
                    if i as u32 != tit_ci {
                        if eff_tit_jur.is_none() { eff_tit_jur = meta[i].jurisdiction; }
                        if eff_tit_jh == 0 {
                            let (_, o_jh) = strip_jur_and_paren_leg_title(fold_arena, strip_leg_org_prefix(anchor_leg_core(text, &cites[i], &meta[i])), None);
                            if o_jh != 0 { eff_tit_jh = o_jh; }
                        }
                    }
                }
                let tit_has_jur = eff_tit_jur.is_some() || eff_tit_jh != 0;
                let jur_ok = opt_eq(meta[cap_ci as usize].jurisdiction, eff_tit_jur)
                    && (!tit_has_jur
                        || (eff_tit_jur.is_some() && meta[cap_ci as usize].jurisdiction == eff_tit_jur)
                        || (eff_tit_jh != 0 && eff_cap_jh == eff_tit_jh));
                let has_sub_paren = |s: &str| s.find('(').and_then(|o| s[o + 1..].find(')').map(|c| &s[o + 1..o + 1 + c]))
                    .is_some_and(|in_p| !is_jur_paren_text(in_p) && !in_p.bytes().any(|b| b.is_ascii_digit()) && in_p.len() >= 5);
                let sub_ok = !has_sub_paren(tit_raw) || has_sub_paren(cites[cap_ci as usize].style.map_or("", |st| st.slice(text)));
                let cap_style_yr = cites[cap_ci as usize].style.and_then(|st| st.slice(text).split(|ch: char| !ch.is_ascii_digit()).find(|w| is_year_str(w)).and_then(|w| w.parse::<i16>().ok()));
                let is_series = matches!(cites[cap_ci as usize].kind, CiteKind::Leg(LegCite::ChapterSeries { .. }));
                let yr_ok = cap_style_yr.map_or(cap_yr == 0 || if is_series { cap_yr == tit_yr } else { cap_yr >= tit_yr }, |sy| sy == tit_yr);
                if !cluster_conflict && jur_ok && sub_ok && yr_ok { uf_union(&mut cs.parent, &mut cs.rank, cap_ci, tit_ci); }
            }
        }
    }
    for &i in &cs.stat_vols {
        if let (None, CiteKind::Leg(LegCite::Regnal { regnal, .. })) = (cites[i].style, cites[i].kind) {
            if let Some((y_lo, y_hi, ex)) = regnal_calendar_year_range(regnal.slice(text)) { cs.regnals.push((i as u32, y_lo, y_hi, ex)); }
        }
    }
    for &(r_ci, y_lo, y_hi, exact_opt) in &cs.regnals {
        let r_root = uf_find(&mut cs.parent, r_ci);
        let try_win = |lo: i16, hi: i16, parent: &mut [u32]| {
            if cs.regnals.iter().any(|&(o_ci, o_lo, o_hi, o_ex)| {
                let (e_lo, e_hi) = if lo == hi { o_ex.map_or((o_lo, o_hi), |e| (e, e)) } else { (o_lo, o_hi) };
                uf_find(parent, o_ci) != r_root && e_lo <= hi && lo <= e_hi
            }) { return None; }
            pick_unique_root(parent, cs.leg_titles_all.iter()
                .filter(|&&(t_ci, t_fk, t_yr)| t_yr >= lo && t_yr <= hi && matches!(cites[t_ci as usize].kind, CiteKind::Leg(LegCite::Titled { .. })) && !has_leg_bad_word(fold_arena.as_str(t_fk)))
                .map(|&(t_ci, _, _)| t_ci))
        };
        if let Some(t_ci) = exact_opt.and_then(|ex| try_win(ex, ex, &mut cs.parent)).or_else(|| try_win(y_lo, y_hi, &mut cs.parent)) { uf_union(&mut cs.parent, &mut cs.rank, t_ci, r_ci); }
    }
    for (i, c) in cites.iter().enumerate() {
        if !is_active_full(&meta[i]) || c.style.is_some()
            || matches!(c.kind, CiteKind::Leg(LegCite::Titled { .. } | LegCite::Constitution { .. } | LegCite::Bill { .. } | LegCite::Treaty { volume: None, number: None, .. }))
        { continue; }
        if let CiteKind::Leg(LegCite::Numbered { authority, .. }) = c.kind {
            if let Some(yr) = meta[i].year_num { cs.untitled_nums.push((i as u32, yr, authority, last_leg_noun(c.span.slice(text)))); }
        }
    }
    let nums = std::mem::take(&mut cs.untitled_nums);
    union_untitled_group(&nums, v, fold_arena, cs, |a, b| a.1 == b.1 && a.2 == b.2 && a.3 == b.3, |x| (x.0, x.1, Some(x.2), false, Some(x.3)));
    cs.untitled_nums = nums;
    for &(ci, canon_fk, yr) in &cs.leg_titles_all {
        if yr > 0 { let root = uf_find(&mut cs.parent, ci); cs.unique_dated_leg.record(canon_fk.hash, ci, yr, |prev, _| uf_find(&mut cs.parent, prev) == root); }
        else if collective_year_range(text, &cites[ci as usize], &meta[ci as usize]).is_none()
            && !matches!(cites[ci as usize].kind, CiteKind::Leg(LegCite::Cap { .. }))
        { cs.yearless_legs.push((ci, canon_fk)); }
    }
    for idx in 0..cs.yearless_legs.len() {
        let (ci, fk_yl) = cs.yearless_legs[idx];
        let target_dated = cs.unique_dated_leg.get(fk_yl.hash).or_else(|| {
            let (fa, yl_s) = (&*fold_arena, fold_arena.as_str(fk_yl));
            UniqueByKey::pick_unique(cs.leg_by_year.iter().filter(|&(&byr, _)| byr != 0).flat_map(|(&byr, bucket)| {
                bucket.iter().filter(move |&&(_, pfk)| leg_titles_inverted(fa.as_str(pfk), yl_s)).map(move |&(prev, _)| (prev, byr))
            }))
        });
        if let Some(dated_ci) = target_dated {
            let yl_low = anchor_leg_core(text, &cites[ci as usize], &meta[ci as usize]);
            let (_, _, yl_jh) = cached_leg_canon(cs, fold_arena, strip_leg_org_prefix(yl_low));
            let (_, _, dated_jh) = cached_leg_canon(cs, fold_arena, strip_leg_org_prefix(anchor_leg_core(text, &cites[dated_ci as usize], &meta[dated_ci as usize])));
            let jur_conflict = !opt_eq(meta[dated_ci as usize].jurisdiction, meta[ci as usize].jurisdiction) || (yl_jh != 0 && dated_jh != yl_jh);
            let generic_conflict = is_generic_yearless_leg(yl_low) && {
                let target_root = cs.find(dated_ci);
                let yl_fk = fold_arena.fold_words(yl_low);
                let yl_str = fold_arena.as_str(yl_fk);
                cs.leg_titles_all.iter().any(|&(o_ci, o_fk, oyr)| oyr > 0 && uf_find(&mut cs.parent, o_ci) != target_root && { let os = fold_arena.as_str(o_fk); os.ends_with(yl_str) || leg_titles_inverted(os, yl_str) })
            };
            if !jur_conflict && !generic_conflict && !contrasts_with_dated_version(text, cites[ci as usize].full_span.end as usize, yl_low) && keys_compat(meta, key_buf, dated_ci as usize, ci as usize) { cs.union(dated_ci, ci); }
        }
    }
    if cs.leg_titles_all.len() >= 2 {
        for (idx, &(_, fk, _)) in cs.leg_titles_all.iter().enumerate() {
            let s = fold_arena.as_str(fk);
            if s.len() < 8 { continue; }
            let mut it = s.split(' ');
            if let (Some(w1), Some(w2)) = (it.next(), it.next()) { cs.by_two.entry_vec(fold_word_hash(w1) ^ fold_word_hash(w2).wrapping_mul(MIX_A)).push(idx); }
        }
        for idxs in cs.by_two.active_vecs() {
            if idxs.len() < 2 { continue; }
            for &a_i in idxs {
                let (ai, afk, ayr) = cs.leg_titles_all[a_i];
                let a_s = fold_arena.as_str(afk);
                if a_s.len() < 8 || !a_s.contains(' ') { continue; }
                if let Some(bi) = pick_unique_root(&mut cs.parent, idxs.iter().copied().filter_map(|b_i| {
                    let (bi, bfk, byr) = cs.leg_titles_all[b_i];
                    if a_i == b_i || (ayr > 0 && byr > 0 && ayr != byr) { return None; }
                    let b_s = fold_arena.as_str(bfk);
                    let rest = (b_s.len() > a_s.len() + 4).then(|| b_s.strip_prefix(a_s)).flatten()?;
                    let b_raw = leg_core(text, &cites[bi as usize]);
                    let raw_of_place = ayr != byr && b_raw.rfind(" of ").is_some_and(|p| {
                        let tail = b_raw[p + 4..].trim();
                        let tail = strip_prefix_ascii_ci(tail, "the ").unwrap_or(tail);
                        let mut wc = 0usize;
                        tail.split_whitespace().all(|w| {
                            wc += 1;
                            w.chars().next().is_some_and(char::is_uppercase)
                        }) && (1..=4).contains(&wc)
                    });
                    let jur_tail = raw_of_place || rest.strip_prefix(" of ").is_some_and(|r| {
                        let rt = r.trim();
                        LEG_WORD_TABLES.trailing_jur.contains(rt)
                            || canonical_jur_id(rt).is_some()
                            || crate::v2::identity::explicit_title_jur(rt).is_some()
                            || rt.split(' ').any(|w| LEG_WORD_TABLES.trailing_jur.contains(w) || canonical_jur_id(w).is_some())
                    });
                    (starts_ascii_ci(rest, &[" on ", " of ", " to ", " concerning ", " relating to "])
                        && !jur_tail
                        && head_leg_noun_id(rest).is_none()
                        && !is_amendment_text(rest)
                        && !contains_any_ascii_ci(rest, &[b" for ", b" establishing ", b"establishment", b"order", b"agreement"])).then_some(bi)
                })) {
                    if opt_eq(v.key(ai as usize), v.key(bi as usize)) { uf_union(&mut cs.parent, &mut cs.rank, ai, bi); }
                }
            }
        }
    }
}

fn union_case_styles(v: ClusterView<'_>, fold_arena: &mut FoldArena, cs: &mut ClusterScratch) {
    let (text, options, cites, meta) = (v.text, v.options, v.cites, v.meta);
    for (i, c) in cites.iter().enumerate() {
        if !is_active_full(&meta[i]) || !(meta[i].authority == Authority::Case || (meta[i].authority == Authority::Journal && c.style.is_some_and(|s| extract_party_slices(s.slice(text)).is_some()))) { continue; }
        let raw_st = c.style.or(meta[i].inherited_style).map(|s| s.slice(text).trim()).unwrap_or("");
        if raw_st.ends_with(['"', '\u{201D}', '\u{2019}', '\'', '\u{00BB}']) && !raw_st.starts_with(['"', '\u{201C}', '\u{2018}', '\'', '\u{00AB}']) { continue; }
        let Some(clean) = (!raw_st.is_empty()).then(|| normalize_ref_name(raw_st)).filter(|s| s.len() >= 6) else { continue };
        let is_v_case = extract_party_slices(clean).is_some();
        if !is_v_case && !starts_ascii_ci(clean, &["re ", "in re ", "reference re ", "in the matter of "]) { continue; }
        let fk = fold_case_style_for_cluster(fold_arena, clean);
        let match_prev = cs.case_style_to_cites.get(&fk.hash).and_then(|list| list.iter().copied().find(|&prev| {
            let pu = prev as usize;
            !cluster_groups_distinct(v, &mut cs.parent, pu, i)
                || (!options.eyecite_compat && same_case_style_pin_or_court_suffix(text, &cites[pu], &meta[pu], c, &meta[i]))
                || same_style_case_ocr_or_omitted_vol(text, &cites[pu], &meta[pu], c, &meta[i])
        }));
        let fuzzy_yr = (is_v_case && (14..=224).contains(&fk.len)).then_some(meta[i].year_num).flatten();
        if let Some(prev) = match_prev { cs.union(prev, i as u32); }
        else if let Some(yr) = fuzzy_yr {
            let mut cur_buf = StackBuf::<224>::new(); cur_buf.push_bytes(fold_arena.as_str(fk).as_bytes());
            let cur_s = cur_buf.as_str().unwrap_or("");
            if let Some(prev) = cs.styled_cases_by_yr.get(&yr).and_then(|yl| yl.iter().copied().find(|&(prev, pfk)| {
                let ps = fold_arena.as_str(pfk);
                pfk.hash != fk.hash && ((pfk.len.abs_diff(fk.len) <= 1 && ascii_edit_224(ps, cur_s, 1)) || (pfk.len.abs_diff(fk.len) <= 3 && eq_ignoring_spaces(ps, cur_s)))
                    && (!parallel_distinct(v, prev as usize, i, false) || same_style_case_ocr_or_omitted_vol(text, &cites[prev as usize], &meta[prev as usize], c, &meta[i]))
            }).map(|(p, _)| p)) { cs.union(prev, i as u32); }
            cs.styled_cases_by_yr.entry_vec(yr).push((i as u32, fk));
        }
        let cur_root = cs.find(i as u32);
        if !cs.case_style_to_cites.get(&fk.hash).is_some_and(|list| list.iter().any(|&p| uf_find(&mut cs.parent, p) == cur_root)) { cs.case_style_to_cites.entry_vec(fk.hash).push(i as u32); }
    }
}

#[inline] fn eq_ignoring_spaces(a: &str, b: &str) -> bool { a.bytes().filter(|&c| c != b' ').eq(b.bytes().filter(|&c| c != b' ')) }

struct ClusterOut<'a> { clusters: &'a mut Vec<AuthorityCluster>, keys: &'a mut Vec<KeySlice>, members: &'a mut Vec<u32> }

fn materialize_clusters(text: &str, cites: &[ParsedCite], meta: &mut [CiteMeta], key_buf: &str, fold_arena: &mut FoldArena, cs: &mut ClusterScratch, out: &mut ClusterOut<'_>) {
    for (i, m) in meta.iter_mut().enumerate().take(cites.len()) {
        if !is_active_full(m) { continue; }
        let cid = *cs.root_to_cluster.entry(uf_find(&mut cs.parent, i as u32)).or_insert_with(|| {
            let id = cs.cluster_buckets.len().min(cs.used_clusters);
            if id >= cs.cluster_buckets.len() { cs.cluster_buckets.push(Vec::new()); }
            cs.used_clusters = id + 1;
            id as u32
        });
        cs.cluster_buckets[cid as usize].push(i as u32);
        m.cluster_id = Some(ClusterId(cid));
    }
    for cid in 0..cs.used_clusters {
        let members_start = out.members.len() as u32;
        out.members.extend_from_slice(&cs.cluster_buckets[cid]);
        let members = &out.members[members_start as usize..];
        let is_bad_leg_head = |idx: u32| {
            let (cm, is_leg) = (&cites[idx as usize], meta[idx as usize].authority.is_legislation());
            let raw = cite_title(text, cm).trim();
            (is_leg && (is_short_upper_acr(raw) || is_modifier_polluted_leg_mention(text, cm)))
                || starts_ascii_ci(raw, &["declaration under ", "order under ", "notice under ", "proclamation under ", "commentary on ", "handbook on ", "guide to "])
                || contains_ascii_ci(raw, b"certification of ")
        };
        let is_plain_doc_title = |i: u32| -> bool {
            let m = &meta[i as usize];
            if m.unit_kind.is_some() || m.note_idx.is_some() { return false; }
            let pos = cites[i as usize].full_span.start as usize;
            let ps = text[..pos].rfind("\n\n").map_or(0, |p| p + 2);
            let pe = text[pos..].find("\n\n").map_or(text.len(), |p| pos + p);
            let para = text[ps..pe].trim();
            if para.is_empty() || para.ends_with(['.', '?', '!']) { return false; }
            !text[..ps].split("\n\n").any(|prev| {
                let t = prev.trim();
                t.len() >= 40 && t.ends_with(['.', '?', '!']) && !t.contains("://")
            })
        };
        let head = if members.len() == 1 { members[0] } else {
            members.iter().copied().min_by_key(|&i| {
                if meta[i as usize].in_authority_list { 3u8 }
                else if is_bad_leg_head(i) || meta[i as usize].unit_kind == Some(UnitKind::Heading) || is_plain_doc_title(i) { 2u8 }
                else if meta[i as usize].in_quote { 1u8 }
                else { 0u8 }
            }).unwrap_or(members[0])
        };
        let authority = meta[head as usize].authority;
        let leg_info = if authority.is_legislation() {
            let raw_t = cites[head as usize].style.or(meta[head as usize].inherited_style).unwrap_or(cites[head as usize].span).slice(text).trim();
            let stripped = strip_leg_title(raw_t);
            if stripped.len() >= 3 {
                let (canon_fk, jur_fk, jur_hash) = cached_leg_canon(cs, fold_arena, strip_leg_org_prefix(stripped));
                ClusterLegInfo { canon_fk, jur_fk, jur_hash, head_noun_id: head_leg_noun_id(stripped).map_or(0, |(id, _)| id), is_amendment: is_amendment_text(raw_t) }
            } else { ClusterLegInfo::default() }
        } else { ClusterLegInfo::default() };
        cs.cluster_leg_info.push(leg_info);
        cs.seen_key_hashes.clear();
        let keys_start = out.keys.len() as u32;
        for &idx in members {
            for ks in [meta[idx as usize].own_key, meta[idx as usize].structural_key] {
                if let Some(s) = ks.as_str(key_buf) { let h = fold_word_hash(s); if !cs.seen_key_hashes.contains(&h) { cs.seen_key_hashes.push(h); out.keys.push(ks); } }
            }
        }
        out.clusters.push(AuthorityCluster {
            id: ClusterId(cid as u32), head_cite: head, style: members.iter().find_map(|&i| cites[i as usize].style.or(meta[i as usize].inherited_style)),
            authority, jurisdiction: members.iter().find_map(|&i| meta[i as usize].jurisdiction),
            court_id: members.iter().find_map(|&i| meta[i as usize].court_row), reporter_id: members.iter().find_map(|&i| meta[i as usize].reporter_row),
            year: members.iter().find_map(|&i| meta[i as usize].year_num),
            keys_start, keys_len: (out.keys.len() as u32 - keys_start).min(u16::MAX as u32) as u16,
            members_start, members_len: members.len().min(u16::MAX as usize) as u16,
        });
    }
}

fn pick_shared_meta<T>(meta: &[CiteMeta], mut range: std::ops::Range<usize>, f: impl Fn(&CiteMeta) -> Option<T>) -> Option<T> {
    range.clone().find_map(|k| (!meta[k].ambiguous && matches!(meta[k].format, Some(Format::Neutral | Format::CanLii))).then(|| f(&meta[k])).flatten())
        .or_else(|| range.clone().find_map(|k| (!meta[k].ambiguous).then(|| f(&meta[k])).flatten()))
        .or_else(|| range.find_map(|k| f(&meta[k])))
}

fn group_parallels(text: &str, cites: &[ParsedCite], parens: &[ParsedParen], meta: &mut [CiteMeta], options: &Options, key_buf: &mut String, fold_arena: &mut FoldArena) {
    let (reg, n, mut start) = (registry::registry(), cites.len(), 0usize);
    while start < n {
        if meta[start].dropped { start += 1; continue; }
        let mut end = start + 1;
        while end < n && !meta[end].dropped && parallel_joinable(text, &cites[end - 1], &meta[end - 1], &cites[end], &meta[end])
            && !{ let cv = ClusterView { text, options, cites, meta, key_buf, reg }; (start..end).any(|k| parallel_distinct(cv, k, end, true)) }
        { meta[start].parallel_group = Some(start as u32); meta[end].parallel_group = Some(start as u32); end += 1; }
        if end > start + 1 {
            let shared_style = (start..end).find_map(|k| cites[k].style);
            let shared_short = (start..end).find_map(|k| cites[k].explicit_short);
            let shared_court = pick_shared_meta(meta, start..end, |m| m.court_row);
            let shared_jur = pick_shared_meta(meta, start..end, |m| m.jurisdiction);
            let shared_year = (start..end).find_map(|k| meta[k].year_num);
            let mut rebound = false;
            for k in start..end {
                meta[k].court_row = meta[k].court_row.or(shared_court);
                let wrong_country = shared_jur.zip(meta[k].jurisdiction).is_some_and(|(sj, kj)| !same_country(kj, sj));
                meta[k].jurisdiction = meta[k].jurisdiction.or(shared_jur);
                meta[k].year_num = meta[k].year_num.or(shared_year);
                if (meta[k].ambiguous || wrong_country) && meta[k].format == Some(Format::Reporter) {
                    if let (Some(jur), CiteKind::Case(CaseCite::Reporter { year, volume, reporter, bracketed, .. })) = (shared_jur, cites[k].kind) {
                        let (rep_s, yr_u16) = (reporter.slice(text), meta[k].year_num.and_then(|y| u16::try_from(y).ok()));
                        let is_vol_yr = bracketed || volume.is_none_or(|v| year.is_some_and(|y| v.slice(text) == y.slice(text)));
                        let cand = reg.surface_reporter_run(rep_s)
                            .filter(|&(rep, canon)| rep.jurisdiction().is_some_and(|rj| same_country(rj, jur))
                                && !(options.year_runs && yr_u16.is_some_and(|y| reporter_year_contradicts(rep, canon, rep_s, y, is_vol_yr))))
                            .map(|(rep, canon)| ((rep, canon), rep.id()));
                        if let Some((rep, canon)) = UniqueByKey::pick_unique(cand) {
                            meta[k].ambiguous = false; set_reporter(&mut meta[k], rep, canon);
                            if wrong_country { meta[k].own_key = KeySlice::EMPTY; meta[k].structural_key = KeySlice::EMPTY; }
                            rebound = true;
                        }
                    }
                }
            }
            if rebound {
                // Re-check pairwise compatibility after ambiguous reporters resolve (e.g. `1998 SC 548` -> `sc-scot` vs `2000 SC (HL) 77` -> `sc-hl-uk-sc`).
                let conflict = {
                    let cv = ClusterView { text, options, cites, meta, key_buf, reg };
                    (start..end).any(|a| (a + 1..end).any(|b| parallel_distinct(cv, a, b, true)))
                };
                if conflict {
                    for k in start..end {
                        meta[k].parallel_group = None;
                        if meta[k].own_key.is_empty() && !meta[k].ambiguous && meta[k].form == Form::Full {
                            write_canonical_key(text, &cites[k], parens, options.alias_keys, reg, &mut meta[k], (key_buf, fold_arena));
                        }
                    }
                    start = end;
                    continue;
                }
            }
            let group_has_case = (start..end).any(|j| meta[j].authority == Authority::Case);
            for k in start..end {
                if group_has_case && meta[k].authority == Authority::Journal {
                    meta[k].authority = Authority::Case;
                    if meta[k].format == Some(Format::Publication) { meta[k].format = Some(Format::Reporter); }
                }
                if cites[k].style.is_none() && (k > start || shared_style.is_some()) { meta[k].inherited_style = shared_style; }
                if k > start && cites[k].explicit_short.is_none() { meta[k].inherited_short = shared_short; }
                if meta[k].own_key.is_empty() && !meta[k].ambiguous && meta[k].form == Form::Full { write_canonical_key(text, &cites[k], parens, options.alias_keys, reg, &mut meta[k], (key_buf, fold_arena)); }
            }
            let last = &cites[end - 1];
            if last.parens_len > 0 && cites[start].year_num.is_none() && cites[start].parens_len == 0 && last.full_span.end > cites[start].full_span.end
                && cite_parens(last, parens).iter().any(|p| p.span.end == last.full_span.end && matches!(p.kind, ParentheticalKind::Date | ParentheticalKind::Court))
            { meta[start].parallel_full_end = last.full_span.end; }
        }
        start = end;
    }
}

fn parallel_joinable(text: &str, prev: &ParsedCite, pm: &CiteMeta, cur: &ParsedCite, cm: &CiteMeta) -> bool {
    let bare_cur = cur.style.is_none() && cur.signal.is_none();
    let case_like = |m: &CiteMeta| m.form == Form::Full && matches!(m.authority, Authority::Case | Authority::Unknown)
        && matches!(m.format, Some(Format::Neutral | Format::Reporter | Format::CanLii | Format::Database | Format::Docket));
    let leg_parallel = bare_cur && pm.form == Form::Full && pm.authority.is_legislation()
        && matches!(prev.kind, CiteKind::Leg(LegCite::Titled { .. } | LegCite::Constitution { .. } | LegCite::Treaty { .. }))
        && cm.form == Form::Full && cm.authority.is_legislation()
        && (matches!(cur.kind, CiteKind::Leg(LegCite::Regnal { .. } | LegCite::ChapterSeries { .. } | LegCite::Code { .. }))
            || (matches!(cur.kind, CiteKind::Leg(LegCite::Cap { .. })) && pm.authority == cm.authority))
        && opt_eq(pm.year_num, cm.year_num);
    let end = if prev.full_span.end > cur.full_span.start { prev.span.end as usize } else { prev.full_span.end as usize };
    let start = cur.full_span.start as usize;
    if leg_parallel {
        if start < end || start - end > 24 { return false; }
        let gt = text[end..start].trim();
        return gt.is_empty() || gt.bytes().all(|b| matches!(b, b',' | b';' | b'(' | b')' | b'[' | b']' | b':' | b'=' | b' ' | b'\t'));
    }
    let short_jour = bare_cur && case_like(pm) && cm.form == Form::Full && cm.authority == Authority::Journal
        && matches!(cur.kind, CiteKind::Sec(SecCite::Journal { journal, .. }) if {
            let js = journal.slice(text).trim();
            crate::v2::vocab::vocab().surface_flags(js) & crate::v2::vocab::sflags::REPORTER != 0
        });
    let nom_er = bare_cur && pm.form == Form::Full && pm.authority == Authority::Journal && pm.year_num.is_some_and(|y| y <= 1875) && case_like(cm)
        && matches!(cur.kind, CiteKind::Case(CaseCite::Reporter { reporter, .. }) if matches!(reporter.slice(text).trim(), "ER" | "E.R." | "E.R"));
    let treaty_reprint = bare_cur && pm.form == Form::Full && pm.authority == Authority::Treaty && cm.form == Form::Full
        && matches!(cm.authority, Authority::Journal | Authority::Treaty) && TREATY_REPRINT_TAGS.iter().any(|k| cur.span.slice(text).contains(k));
    let un_comm = bare_cur && case_like(pm) && pm.format == Some(Format::Docket) && cm.form == Form::Full
        && contains_ascii_ci(prev.span.slice(text), b"communication") && contains_ascii_ci(cur.span.slice(text), b"un doc")
        && prev.span.slice(text).split_whitespace().rev().find(|w| w.contains('/') && w.bytes().any(|b| b.is_ascii_digit()))
            .is_some_and(|id| cur.span.slice(text).contains(id.trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '/')));
    let dkt_bridge = case_like(pm) && pm.format == Some(Format::Docket) && prev.style.is_none()
        && case_like(cm) && cm.format != Some(Format::Docket) && cur.style.is_some() && cur.signal.is_none()
        && start >= prev.full_span.end as usize && start - prev.full_span.end as usize <= 6
        && !text.get(prev.full_span.end as usize..start).unwrap_or(";").contains(';');
    if !treaty_reprint && !un_comm && !short_jour && !nom_er && !dkt_bridge && (!case_like(pm) || !case_like(cm) || !bare_cur) { return false; }
    if start < end || start - end > 160 { return false; }
    let (gap, gt) = (&text[end..start], text[end..start].trim());
    if cm.format == Some(Format::Docket) && (gt.contains(';') || gt.eq_ignore_ascii_case("and")) { return false; }
    if treaty_reprint && !gap.contains("\n\n") && !gap.contains(';') {
        let gtrim = gt.trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ':'));
        if gtrim.starts_with('(') && gtrim.ends_with(')') && contains_any_ascii_ci(gtrim, &[b"adopt", b"sign", b"open", b"entered", b"concluded"]) { return true; }
    }
    if has_blank_line(gap) && !matches!(gt, ";" | ":") { return false; }
    if gt.is_empty() { return (!gap.contains('\n') || gap.contains('\t')) && (gap.contains('\t') || prev.style.is_some() || pm.parallel_group.is_some() || pm.format != cm.format); }
    if gt == "." && matches!((pm.format, cm.format), (Some(Format::Database), Some(Format::Reporter)) | (Some(Format::Reporter), Some(Format::Database))) && pm.year_num.is_some() && pm.year_num == cm.year_num { return true; }
    if matches!(gt, "," | ";" | ":" | "/" | "=" | "(" | "[" | ")" | "or" | "and")
        || (gt.len() <= 5 && gt.bytes().all(|b| matches!(b, b',' | b';' | b':' | b'/' | b'=' | b'(' | b'[' | b')' | b']' | b' ' | b'\t')) && gt.bytes().filter(|&b| b == b';').count() <= 1 && !gt.contains("))"))
    { return true; }
    let gt_clean = gt.trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '.' | ',' | ';' | ':' | '(' | ')' | '[' | ']'));
    if matches_ascii_ci(gt_clean, &["or", "also at", "also reported at", "also reported in", "also reported as", "also in", "also cited as", "also cited at", "which is also reported in", "which is also reported at", "reported at", "reported as", "reported in", "reprinted in", "reprinted at"]) { return true; }
    if (gt.ends_with(';') || gt.ends_with(',') || gt.ends_with('[')) && !gt[..gt.len() - 1].contains(';')
        && !gt.contains('\n') && !gt.contains(" v ") && !gt.contains(" v. ") && (pm.format != cm.format || pm.reporter_row != cm.reporter_row)
    {
        let judge_pin = (starts_ascii_ci(gt, &["at ", "per ", "(", "["]) || contains_ascii_ci(gt, b" per "))
            && [" J", " CJ", " MR", " LJ", " JA", " P", " B", ");", "];"].iter().any(|t| gt.contains(t));
        return judge_pin || (pm.format != cm.format && gt.ends_with(';') && gt.len() <= 64 && !gt.contains('.'));
    }
    false
}

#[inline] fn shared_reporter_parts(text: &str, a: &CiteMeta, ar: ByteSpan, b: &CiteMeta, br: ByteSpan, fold: bool) -> bool {
    (a.reporter_row.is_some() && a.reporter_row == b.reporter_row) || if fold { fold_eq(ar.slice(text), br.slice(text)) } else { ar.slice(text).eq_ignore_ascii_case(br.slice(text)) }
}

fn parallel_distinct(v: ClusterView<'_>, ai_idx: usize, bi_idx: usize, adjacent: bool) -> bool {
    let (text, reg) = (v.text, v.reg);
    let (a, am, b, bm) = (&v.cites[ai_idx], &v.meta[ai_idx], &v.cites[bi_idx], &v.meta[bi_idx]);
    if !same_explicit_short_ok(text, a, b) { return true; }
    let ecli = |c: &ParsedCite| -> Option<(&str, &str, &str, &str)> {
        let s = c.span.slice(text).trim();
        let body = find_ascii_ci(s, b"ecli:").map(|p| &s[p + 5..]).unwrap_or(s);
        let mut it = body.split(':');
        let (cc, ct, yr, id) = (it.next()?, it.next()?, it.next()?, it.next()?);
        (cc.len() == 2 && cc.bytes().all(|b| b.is_ascii_alphabetic()) && yr.len() == 4 && is_year_bytes(yr.as_bytes()) && !id.is_empty()).then_some((cc, ct, yr, id))
    };
    if let (Some((ca, cta, ya, ia)), Some((cb, ctb, yb, ib))) = (ecli(a), ecli(b)) {
        if !ca.eq_ignore_ascii_case(cb) || !cta.eq_ignore_ascii_case(ctb) || ya != yb || !ia.eq_ignore_ascii_case(ib) { return true; }
    }
    if ecli(a).is_some_and(|(cc, ..)| bm.format == Some(Format::Neutral) && bm.jurisdiction.is_some_and(|j| !same_country(cc, j)))
        || ecli(b).is_some_and(|(cc, ..)| am.format == Some(Format::Neutral) && am.jurisdiction.is_some_and(|j| !same_country(cc, j)))
    { return true; }
    let is_eu_dkt = |c: &ParsedCite, cm: &CiteMeta| cm.format == Some(Format::Docket) && {
        let s = c.span.slice(text).trim();
        let r = strip_prefix_ascii_ci(s, "joined cases ").or_else(|| strip_prefix_ascii_ci(s, "cases ")).or_else(|| strip_prefix_ascii_ci(s, "case ")).unwrap_or(s);
        r.len() >= 5 && matches!(r.as_bytes()[0], b'C' | b'T' | b'F') && r[1..].starts_with(['-', '\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}', '\u{2014}']) && r.contains('/')
    };
    if !adjacent && ((is_eu_dkt(a, am) && bm.format == Some(Format::Neutral) && !bm.jurisdiction.is_some_and(|j| j.starts_with("eu")))
        || (is_eu_dkt(b, bm) && am.format == Some(Format::Neutral) && !am.jurisdiction.is_some_and(|j| j.starts_with("eu")))) { return true; }
    if am.format == Some(Format::Docket) && bm.format == Some(Format::Docket) {
        fn norm_d<'a>(s: &str, buf: &'a mut [u8; 48]) -> &'a str {
            let mut r = s.trim();
            for p in ["joined cases ", "cases ", "case ", "matter no.", "matter no ", "file no.", "file no ", "docket no.", "docket no "] {
                if let Some(rest) = strip_prefix_ascii_ci(r, p) { r = rest.trim(); break; }
            }
            fold_alnum_buf(r, buf)
        }
        let (mut ab, mut bb) = ([0u8; 48], [0u8; 48]);
        let (da, db) = (norm_d(a.span.slice(text), &mut ab), norm_d(b.span.slice(text), &mut bb));
        if da.len() >= 3 && db.len() >= 3 && da != db { return true; }
    }
    if !adjacent && matches!(a.kind, CiteKind::Case(CaseCite::Unreported { .. })) && matches!(b.kind, CiteKind::Case(CaseCite::Unreported { .. }))
        && am.year_num.zip(bm.year_num).is_some_and(|(ay, by)| ay != by) { return true; }
    if am.format == bm.format && matches!(am.format, Some(Format::Neutral | Format::CanLii)) {
        if let (Some(ak), Some(bk)) = (v.key(ai_idx), v.key(bi_idx)) {
            if ak != bk {
                let div_ok = am.format == Some(Format::Neutral) && matches!((split_key::<3>(ak, "4:neutral:"), split_key::<3>(bk, "4:neutral:")),
                    (Some([ya, ca, na]), Some([yb, cb, nb])) if ya == yb && na == nb && !ca.starts_with("ccj") && !cb.starts_with("ccj") && id_prefix_compat(ca, cb));
                if !div_ok { return true; }
            }
        } else if !a.span.slice(text).eq_ignore_ascii_case(b.span.slice(text)) { return true; }
    }
    let courts_compat = |a_id: &str, b_id: &str, a_par: Option<&str>, b_par: Option<&str>| {
        a_id == b_id || a_par == Some(b_id) || b_par == Some(a_id) || id_prefix_compat(a_id, b_id)
            || (opt_eq(am.year_num, bm.year_num) && is_ukpc_apex(a_id, b_id))
    };
    if let (Some(ac), Some(bc)) = (court_of(am, reg), court_of(bm, reg)) {
        let (ai, bi) = (ac.id(), bc.id());
        if !courts_compat(ai, bi, ac.parent(), bc.parent()) {
            let can_rebind = |c: &ParsedCite, cm: &CiteMeta, tj: &str| cm.format == Some(Format::Reporter)
                && (cm.ambiguous || cm.jurisdiction.is_some_and(|kj| !same_country(kj, tj)))
                && matches!(c.kind, CiteKind::Case(CaseCite::Reporter { reporter, .. })
                    if reg.surface_reporter_run(reporter.slice(text)).any(|(r, _)| r.jurisdiction().is_some_and(|rj| same_country(rj, tj))));
            if !(adjacent && (can_rebind(b, bm, ac.jurisdiction()) || can_rebind(a, am, bc.jurisdiction()))) { return true; }
        }
    }
    let ct_rep_ok = |cm: &CiteMeta, om: &CiteMeta| {
        let (Some(ct), None, Some(rep)) = (court_of(cm, reg), om.court_row, reporter_of(om, reg)) else { return true };
        rep.reprint() || rep.courts().is_empty()
            || (rep.jurisdiction().is_some_and(|rj| !same_country(rj, ct.jurisdiction())) && !rep.courts().iter().any(|id| is_ukpc_apex(id, ct.id())))
            || rep.courts().iter().any(|id| courts_compat(id, ct.id(), None, ct.parent()))
    };
    if !ct_rep_ok(am, bm) || !ct_rep_ok(bm, am) { return true; }
    let court_tier = |c: &ParsedCite, m: &CiteMeta| -> Option<(u8, u8)> {
        let cid = court_of(m, reg).map(Court::id);
        let rid = reporter_of(m, reg).map(Reporter::id);
        if cid == Some("scotus") || matches!(rid, Some("us" | "s-ct" | "l-ed")) { return Some((0, 3)); }
        if matches!(rid, Some("f-2d" | "f-3d" | "f-4th" | "f-appx")) { return Some((0, 2)); }
        if matches!(rid, Some("f-supp" | "f-supp-2d" | "f-supp-3d" | "b-r" | "fed-cl")) { return Some((0, 1)); }
        if matches!(cid, Some("ukhl" | "uksc" | "ukpc")) || matches!(rid, Some("ac" | "hlcas" | "sc-hl-uk-sc")) { return Some((1, 2)); }
        if matches!(rid, Some("ch" | "qb" | "kb" | "fam" | "qbd" | "chd" | "sc-scot")) { return Some((1, 1)); }
        let fs_end = c.explicit_short.map_or(c.full_span.end as usize, |sd| (sd.start as usize).min(c.full_span.end as usize));
        let fs = text.get(c.full_span.start as usize..fs_end).unwrap_or("")
            .trim_end_matches(|ch: char| ch.is_whitespace() || matches!(ch, '(' | '[' | '"' | '\'' | '\u{201C}' | '\u{2018}'));
        let paren = fs.strip_suffix(')').and_then(|r| r.rsplit_once('(')).map(|(_, i)| i.trim());
        paren.and_then(|p| UniquePicker::pick_unique(
            reg.surface_court_run(p)
                .filter(|ct| m.jurisdiction.is_none_or(|j| same_country(ct.jurisdiction(), j)))
                .map(|ct| ct.level().rank()),
        )).map(|rank| (2, rank))
    };
    if let (Some((ca, ta)), Some((cb, tb))) = (court_tier(a, am), court_tier(b, bm)) {
        if ca == cb && ta != tb { return true; }
    }
    if am.court_row.is_none() && bm.court_row.is_none() {
        if let (Some(ar), Some(br)) = (reporter_of(am, reg), reporter_of(bm, reg)) {
            if !ar.reprint() && !br.reprint() && !ar.courts().is_empty() && !br.courts().is_empty()
                && ar.jurisdiction().zip(br.jurisdiction()).is_some_and(|(aj, bj)| same_country(aj, bj))
                && !ar.courts().iter().any(|a_id| br.courts().iter().any(|b_id| courts_compat(a_id, b_id, None, None)))
            { return true; }
        }
    }
    if !adjacent {
        if arb_stage_conflict(text, a, am, b, bm) { return true; }
        let ncode = |c: &ParsedCite| match c.kind {
            CiteKind::Case(CaseCite::Neutral { court, .. }) => Some(court.slice(text)),
            CiteKind::Case(CaseCite::Reporter { volume: None, reporter, bracketed: true, .. }) => { let rs = reporter.slice(text); (rs.len() >= 3 && rs.bytes().all(|b| b.is_ascii_uppercase())).then_some(rs) }
            _ => None,
        };
        if let (Some(ac), Some(bc), Some(ay), Some(by)) = (ncode(a), ncode(b), am.year_num, bm.year_num) { if ay != by && !ac.eq_ignore_ascii_case(bc) { return true; } }
    }
    if let Some(rp) = reporter_pair(text, a, am, b, bm) {
        let reprint_diff = contains_ascii_ci(a.span.slice(text), b"reprint") != contains_ascii_ci(b.span.slice(text), b"reprint");
        let diff_ed = am.reporter_canonical.zip(bm.reporter_canonical).is_some_and(|(x, y)| x != y) || reprint_diff;
        if diff_ed && !reprint_diff && am.reporter_row.is_some() && am.reporter_row == bm.reporter_row { return true; }
        if !adjacent && !rp.same_yr && am.year_num.zip(bm.year_num).is_some_and(|(ay, by)| (ay - by).abs() >= 2)
            && !reporter_of(am, reg).is_some_and(Reporter::reprint) && !reporter_of(bm, reg).is_some_and(Reporter::reprint)
        { return true; }
        if !diff_ed && shared_reporter_parts(text, am, rp.ar, bm, rp.br, true) {
            if !rp.same_pg { return true; }
            let yr_t = !adjacent && year_typo_ok(am.year_num, bm.year_num);
            if let (Some(ak), Some(bk)) = (v.key(ai_idx), v.key(bi_idx)) {
                let sub_ok = (a.span.slice(text).contains('(') != b.span.slice(text).contains('(')) && rp.same_yr;
                if ak != bk && !(is_omitted_vol1(rp.av, rp.bv) && am.year_num == bm.year_num) && !yr_t && !sub_ok { return true; }
            }
            if rp.av.zip(rp.bv).is_some_and(|(a_v, b_v)| a_v != b_v && !(yr_t && a_v.len() == 4 && b_v.len() == 4)) { return true; }
        }
    }
    if let Some((ay, by)) = am.year_num.zip(bm.year_num).filter(|&(ay, by)| (ay - by).abs() > 3) {
        let is_rep = |m: &CiteMeta| reporter_of(m, reg).is_some_and(Reporter::reprint);
        let lag = |x: &CiteMeta, y: &CiteMeta, xy: i16, yy: i16| x.format == Some(Format::Docket) && y.format != Some(Format::Docket) && xy <= yy && yy - xy <= 12;
        let same_rep_pg_t = !adjacent && year_1_digit_typo(ay, by) && matches!((a.kind, b.kind),
            (CiteKind::Case(CaseCite::Reporter { page: ap, .. }), CiteKind::Case(CaseCite::Reporter { page: bp, .. }))
            if am.reporter_row.is_some() && am.reporter_row == bm.reporter_row && start_page(ap.slice(text)) == start_page(bp.slice(text)));
        if !is_rep(am) && !is_rep(bm) && !(adjacent && (lag(am, bm, ay, by) || lag(bm, am, by, ay)))
            && !span_year_range_contains(a.span.slice(text), by) && !span_year_range_contains(b.span.slice(text), ay) && !same_rep_pg_t
        { return true; }
    }
    false
}

fn parallel_groups_distinct(v: ClusterView<'_>, a: usize, b: usize) -> bool {
    let pg_range = |idx: usize| -> std::ops::Range<usize> {
        match v.meta[idx].parallel_group {
            Some(pg) => {
                let s = pg as usize;
                let e = (s..v.cites.len()).take_while(|&k| v.meta[k].parallel_group == Some(pg)).last().map_or(s, |k| k + 1);
                s..e
            }
            None => idx..idx + 1,
        }
    };
    let (ra, rb) = (pg_range(a), pg_range(b));
    ra.clone().any(|ka| rb.clone().any(|kb| parallel_distinct(v, ka, kb, false)))
}

fn cluster_groups_distinct(v: ClusterView<'_>, parent: &mut [u32], a: usize, b: usize) -> bool {
    if parallel_groups_distinct(v, a, b) { return true; }
    let (ra, rb) = (uf_find(parent, a as u32), uf_find(parent, b as u32));
    if ra == rb { return false; }
    let n = v.cites.len();
    for ka in 0..n {
        if !is_active_full(&v.meta[ka]) || uf_find(parent, ka as u32) != ra { continue; }
        for kb in 0..n {
            if !is_active_full(&v.meta[kb]) || uf_find(parent, kb as u32) != rb { continue; }
            if parallel_distinct(v, ka, kb, false) { return true; }
        }
    }
    false
}

fn span_year_range_contains(span_text: &str, yr: i16) -> bool {
    let b = span_text.as_bytes();
    if b.len() < 7 { return false; }
    let skip_sp = |mut k: usize| { while b.get(k) == Some(&b' ') { k += 1; } k };
    for i in 0..=b.len() - 7 {
        if !is_year_bytes(&b[i..i + 4]) { continue; }
        let mut j = skip_sp(i + 4);
        let dlen = if b.get(j) == Some(&b'-') { 1 } else if j + 3 <= b.len() && b[j] == 0xE2 && b[j + 1] == 0x80 && matches!(b[j + 2], 0x93 | 0x94) { 3 } else { continue };
        j = skip_sp(j + dlen);
        let Ok(y1) = span_text[i..i + 4].parse::<i16>() else { continue };
        let y2 = if j + 4 <= b.len() && is_year_bytes(&b[j..j + 4]) { span_text[j..j + 4].parse::<i16>().ok() }
            else if j + 2 <= b.len() && b[j].is_ascii_digit() && b[j + 1].is_ascii_digit() && !b.get(j + 2).is_some_and(u8::is_ascii_digit) {
                span_text[j..j + 2].parse::<i16>().ok().map(|e2| { let y = (y1 / 100) * 100 + e2; if y < y1 { y + 100 } else { y } }).filter(|&y| y - y1 <= 20)
            } else { None };
        if y2.is_some_and(|y| y1 <= yr && yr <= y) { return true; }
    }
    false
}

fn propagate_titled_chapters(text: &str, cites: &[ParsedCite], meta: &mut [CiteMeta], fold_arena: &mut FoldArena, map: &mut FxMap<(u64, i16), ChapEntry>) {
    let (mut has_k, mut has_u) = (false, false);
    for m in meta.iter().take(cites.len()) {
        if is_active_leg(m) && m.year_num.is_some() {
            if m.own_key.is_empty() { has_u = true; } else { has_k = true; }
            if has_k && has_u { break; }
        }
    }
    if !has_k || !has_u { return; }
    clear_fx_map(map);
    for (i, c) in cites.iter().enumerate() {
        if !is_active_leg(&meta[i]) || meta[i].own_key.is_empty() { continue; }
        let t = strip_leg_title(cite_title(text, c));
        if let Some(yr) = (t.len() >= 4).then_some(meta[i].year_num).flatten() {
            let (_, jh) = strip_jur_and_paren_leg_title(fold_arena, t, None);
            let val = (meta[i].own_key, leg_chap_span(c).map(|(_, ch)| ch));
            map.entry((fold_arena.fold_compact(t).hash ^ jh.wrapping_mul(MIX_C), yr)).and_modify(|s| { if s.is_some_and(|p| p.0 != val.0) { *s = None; } }).or_insert(Some(val));
        }
    }
    if map.is_empty() { return; }
    for (i, c) in cites.iter().enumerate() {
        if !is_active_leg(&meta[i]) || !meta[i].own_key.is_empty() { continue; }
        let t = strip_leg_title(cite_title(text, c));
        let (_, jh) = strip_jur_and_paren_leg_title(fold_arena, t, None);
        if let Some(Some((ks, ch))) = meta[i].year_num.and_then(|yr| map.get(&(fold_arena.fold_compact(t).hash ^ jh.wrapping_mul(MIX_C), yr)).copied()) { meta[i].own_key = ks; meta[i].inherited_chapter = ch; meta[i].borrowed_reason = 1; }
    }
}

fn collapse_ocr_twins(text: &str, cites: &[ParsedCite], meta: &mut [CiteMeta], fold_arena: &mut FoldArena, groups: &mut BucketPool<OcrKey, usize>) {
    let chap_str = |idx: usize| { let ch = leg_chap_span(&cites[idx]).unwrap().1; (ch, chapter_number(ch.slice(text))) };
    if cites.iter().enumerate().filter(|(i, c)| is_active_leg(&meta[*i]) && !meta[*i].own_key.is_empty() && leg_chap_span(c).is_some()).take(2).count() < 2 { return; }
    groups.clear();
    for (i, c) in cites.iter().enumerate() {
        if !is_active_leg(&meta[i]) || meta[i].own_key.is_empty() { continue; }
        let Some((ser, ch)) = leg_chap_span(c) else { continue };
        let h = chapter_number(ch.slice(text)).bytes().fold(FNV_OFFSET, |acc, b| {
            let norm = match b { b'G' => b'C', b'O' | b'o' | b'Q' => b'0', b'l' | b'I' => b'1', b'S' => b'5', b'B' => b'8', o => o.to_ascii_uppercase() };
            (acc ^ norm as u64).wrapping_mul(FNV_PRIME)
        });
        groups.entry_vec((meta[i].jurisdiction, ser.map_or(0, |s| fold_word_hash(s.slice(text))), meta[i].year_num, h)).push(i);
    }
    for members in groups.active_vecs() {
        if members.len() < 2 { continue; }
        let (mut counts, mut nc, mut cache, mut ncache) = ([("", 0usize, 0usize, 0usize); 8], 0usize, [("", 0usize); 32], 0usize);
        for &idx in members {
            let (_, ch_s) = chap_str(idx);
            if ncache < cache.len() { cache[ncache] = (ch_s, idx); ncache += 1; }
            let titled = usize::from(cites[idx].style.is_some());
            if let Some(slot) = counts[..nc].iter_mut().find(|c| c.0 == ch_s) { slot.1 += 1; slot.2 += titled; }
            else if nc < counts.len() { counts[nc] = (ch_s, 1, titled, idx); nc += 1; }
        }
        if nc < 2 { continue; }
        counts[..nc].sort_by_key(|a| std::cmp::Reverse((a.1, a.2)));
        if (counts[0].1, counts[0].2) == (counts[1].1, counts[1].2) { continue; }
        let (win_s, _, _, win_idx) = counts[0];
        let (win_ch, win_key) = (leg_chap_span(&cites[win_idx]).unwrap().1, meta[win_idx].own_key);
        let mut style_h = |i: usize| cites[i].style.map(|st| fold_arena.fold_compact(st.slice(text)).hash);
        let win_style = if ncache == members.len() { cache[..ncache].iter().find(|&&(cs, _)| cs == win_s).and_then(|&(_, i)| style_h(i)) }
            else { members.iter().copied().filter(|&i| chap_str(i).1 == win_s).find_map(&mut style_h) };
        for (pos, &idx) in members.iter().enumerate() {
            let ch_s = if pos < ncache { cache[pos].0 } else { chap_str(idx).1 };
            let sh = style_h(idx);
            let same_or_untitled_loser = win_style.is_some() && (win_style == sh || sh.is_none());
            let both_numeric_lead = ch_s.as_bytes().first().is_some_and(u8::is_ascii_digit) && win_s.as_bytes().first().is_some_and(u8::is_ascii_digit);
            if ch_s != win_s && (same_or_untitled_loser || (both_numeric_lead && opt_eq(win_style, sh))) { meta[idx].own_key = win_key; meta[idx].inherited_chapter = Some(win_ch); meta[idx].borrowed_reason = 2; }
        }
    }
}

fn normalized_regnal_hash(regnal: &str, chapter: &str) -> u64 {
    let mut h = FNV_OFFSET;
    let mut mix = |s: &str| {
        for &b in s.as_bytes() { if b.is_ascii_alphanumeric() { h = (h ^ b.to_ascii_lowercase() as u64).wrapping_mul(FNV_PRIME); } }
        h = (h ^ b':' as u64).wrapping_mul(FNV_PRIME);
    };
    for w in regnal.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        mix(REGNAL_TBL.iter().find_map(|&(names, _)| (names[0] != "anne" && !w.eq_ignore_ascii_case("jas") && matches_ascii_ci(w, names)).then_some(names[0])).unwrap_or(w));
    }
    mix(chapter_number(chapter));
    h
}

/// Structural check for `<Place> <Core>` <-> `<Core> of [the] <Place>` statute title inversion.
pub(crate) fn leg_titles_inverted(a: &str, b: &str) -> bool {
    let check = |with_of: &str, prefixed: &str| -> bool {
        let mut search = 0usize;
        while let Some(rel) = with_of[search..].find(" of ") {
            let (left, raw_right) = (&with_of[..search + rel], &with_of[search + rel + 4..]);
            if [Some(raw_right), raw_right.strip_prefix("the ")].into_iter().flatten().any(|r| {
                !left.is_empty() && !r.is_empty() && prefixed.len() == r.len() + 1 + left.len()
                    && prefixed.starts_with(r) && prefixed.as_bytes()[r.len()] == b' ' && prefixed.ends_with(left)
            }) { return true; }
            search += rel + 4;
        }
        false
    };
    check(a, b) || check(b, a)
}

#[inline] fn leg_titles_optional_act(a: &str, b: &str) -> bool { a.strip_suffix(" act") == Some(b) || b.strip_suffix(" act") == Some(a) }

/// Strip optional leading `"United Nations "` / `"UN "` / `"UNGA "` / `"International "` on long (`>= 4` words remaining) convention/treaty titles.
pub(crate) fn strip_leg_org_prefix(s: &str) -> &str {
    for pref in ["united nations ", "un ", "u.n. ", "unga ", "international "] {
        if let Some(rt) = strip_prefix_ascii_ci(s, pref).map(str::trim_start).filter(|rt| rt.split_whitespace().count() >= 4 && starts_ascii_ci(rt, &["convention ", "covenant ", "treaty ", "declaration ", "protocol ", "charter "])) { return rt; }
    }
    s
}

struct LegWordTables {
    republic_prefixes: &'static [&'static str], republic_first_words: FxSet<&'static str>,
    leading_jur_trimmed: FxSet<&'static str>, leading_jur_max_words: usize,
    trailing_jur: FxSet<&'static str>, trailing_jur_max_words: usize,
}

static LEG_WORD_TABLES: std::sync::LazyLock<LegWordTables> = std::sync::LazyLock::new(|| {
    let build_set = |name: &str| {
        let (mut set, mut max_w) = (FxSet::default(), 1usize);
        for &p in word_list(name) { let t = p.trim(); if !t.is_empty() { max_w = max_w.max(t.split_whitespace().count()); set.insert(t); } }
        (set, max_w)
    };
    let republic_prefixes = word_list("republic_prefixes");
    let republic_first_words = republic_prefixes.iter().filter_map(|p| p.split_whitespace().next()).collect();
    let (leading_jur_trimmed, leading_jur_max_words) = build_set("leading_jurisdictions");
    let (trailing_jur, trailing_jur_max_words) = build_set("trailing_jurisdictions");
    LegWordTables { republic_prefixes, republic_first_words, leading_jur_trimmed, leading_jur_max_words, trailing_jur, trailing_jur_max_words }
});

/// Canonicalize legislation titles for same-doc clustering using compiled `word-lists.bin` tables.
pub(crate) fn canonicalize_leg_title_for_cluster(fold_arena: &mut FoldArena, s: &str) -> FoldKey {
    let (mut tmp, mut lbuf) = (StackBuf::<224>::new(), [0u8; 48]);
    let ok = (|| -> Option<()> {
        let mut it = s.split(|c: char| !c.is_alphanumeric() && c != '&' && c != '\'' && c != '\u{2019}').filter(|w| !w.is_empty()).peekable();
        while let Some(raw_seg) = it.next() {
            if raw_seg == "&" { if !tmp.push_tok("and") { return None; } continue; }
            let raw_w = strip_possessive(raw_seg);
            if raw_w.is_empty() || matches_ascii_ci(raw_w, &["the", "le", "la", "les"])
                || (raw_w.eq_ignore_ascii_case("inter") && it.peek().is_some_and(|nx| nx.eq_ignore_ascii_case("american")) && contains_ascii_ci(s, b"convention"))
            { continue; }
            if let Some(&(_, a)) = raw_w.eq_ignore_ascii_case("u").then(|| it.peek().and_then(|nx| U_ABBR.iter().find(|&&(k, _)| nx.eq_ignore_ascii_case(k)))).flatten() {
                it.next();
                if a == "us" && it.peek().is_some_and(|t| t.eq_ignore_ascii_case("a")) { it.next(); }
                if !tmp.push_tok(a) { return None; }
                continue;
            }
            if raw_w.eq_ignore_ascii_case("rep") && it.peek().is_some_and(|t| t.eq_ignore_ascii_case("act")) { if !tmp.push_tok("republic") { return None; } continue; }
            let mapped = if let Some(cn) = canonical_leg_noun(raw_w) { cn }
            else if matches_ascii_ci(raw_w, &["of", "on", "for", "to"]) { "of" }
            else if raw_w.eq_ignore_ascii_case("st") { "saint" }
            else if let Some(lo) = ascii_lower_buf(raw_w, &mut lbuf) {
                if let Some(d) = word_map_get("demonyms", lo) { d }
                else if let Some(sg) = word_map_get("leg_singulars", lo) { sg }
                else if lo == "wales" || lo == "states" || lo.ends_with("os") { lo }
                else if lo.len() >= 5 && lo.ends_with("ies") { if !tmp.push_tok_sfx(&lo[..lo.len() - 3], b"y") { return None; } continue; }
                else { fold_leg_singular_stem(lo) }
            } else { raw_w };
            if !tmp.push_tok(mapped) { return None; }
        }
        Some(())
    })();
    let Some(mut st) = ok.and_then(|()| tmp.as_str()) else { return fold_arena.fold_words(s) };
    if st == "fed r civ p" { return fold_arena.fold_words("federal rule of civil procedure"); }
    let mut un_out = StackBuf::<224>::new();
    if let Some(pos) = st.find("united nation") {
        let ap = pos + "united nation".len();
        if (pos == 0 || st.as_bytes()[pos - 1] == b' ') && (ap == st.len() || st.as_bytes()[ap] == b' ') && un_out.replace_span(st, pos, ap, b"un") { st = un_out.as_str().unwrap_or(st); }
    }
    let tables = &*LEG_WORD_TABLES;
    if tables.republic_first_words.contains(st.split(' ').next().unwrap_or("")) { if let Some(rest) = tables.republic_prefixes.iter().find_map(|&p| st.strip_prefix(p)).filter(|r| r.len() >= 4) { st = rest; } }
    if st.contains("republic") {
        if let Some(rest) = REPUBLIC_MID_TAILS.iter().find_map(|&p| st.strip_prefix(p)).filter(|r| r.len() >= 4) { st = rest; }
        for &tail in REPUBLIC_MID_TAILS {
            if let Some(pos) = st.find(tail).filter(|&p| p >= 3 && st.as_bytes()[p - 3..p] == *b"of " && st.len() - (p + tail.len()) >= 3) {
                let mut mid = StackBuf::<224>::new();
                if let Some(rebuilt) = mid.replace_span(st, pos, pos + tail.len(), b"").then(|| mid.as_str()).flatten() { return fold_arena.fold_words(rebuilt); }
            }
        }
    }
    fold_arena.fold_words(st)
}

fn find_space_cuts(src: &str, max_w: usize, rev: bool) -> ([usize; 6], usize) {
    let (mut pos, mut n, lim) = ([0usize; 6], 0usize, max_w.min(6));
    let push = |idx: usize, pos: &mut [usize; 6], n: &mut usize| -> bool { pos[*n] = idx; *n += 1; *n >= lim };
    if rev { for (idx, &b) in src.as_bytes().iter().enumerate().rev() { if b == b' ' && push(idx, &mut pos, &mut n) { break; } } }
    else { for (idx, &b) in src.as_bytes().iter().enumerate() { if b == b' ' && push(idx, &mut pos, &mut n) { break; } } }
    (pos, n)
}

/// Strip benign mid-title parentheticals and leading/trailing jurisdiction qualifiers for same-doc legislation clustering.
pub(crate) fn strip_jur_and_paren_leg_title(fold_arena: &mut FoldArena, raw_core: &str, pre_canon: Option<FoldKey>) -> (FoldKey, u64) {
    let (mut buf, mut jur_hash, has_paren) = (StackBuf::<224>::new(), 0u64, raw_core.contains('('));
    let cfk = if let Some(pre) = (!has_paren).then_some(pre_canon).flatten() { pre } else {
        let deparen_s = if has_paren && raw_core.len() <= 224 {
            let (b, mut p) = (raw_core.as_bytes(), 0usize);
            while p < b.len() {
                if let Some(rel_cl) = (b[p] == b'(').then(|| b[p + 1..].iter().position(|&c| c == b')')).flatten() {
                    let inner = &raw_core[p + 1..p + 1 + rel_cl];
                    let is_sic = inner.trim().eq_ignore_ascii_case("sic");
                    if is_sic || (!inner.bytes().any(|c| c.is_ascii_digit()) && !contains_any_ascii_ci(inner, &[b"amendment", b"no."])) {
                        if !is_sic && (inner.contains(' ') || contains_any_ascii_ci(inner, &[b"scotland", b"ireland", b"wales"]) || is_jur_paren_text(inner)) { jur_hash = canonical_jur_hash(inner); }
                        p += rel_cl + 2; continue;
                    }
                }
                buf.buf[buf.len] = b[p]; buf.len += 1; p += 1;
            }
            buf.as_str().unwrap_or(raw_core)
        } else { raw_core };
        canonicalize_leg_title_for_cluster(fold_arena, deparen_s)
    };
    let canon_bytes = fold_arena.as_str(cfk).as_bytes();
    if canon_bytes.len() > 224 { return (cfk, jur_hash); }
    buf.len = 0; buf.push_bytes(canon_bytes);
    let orig_s = buf.as_str().unwrap_or("").trim();
    let (mut s, tables) = (orig_s, &*LEG_WORD_TABLES);
    let (sp_pos, nsp) = find_space_cuts(s, tables.leading_jur_max_words, false);
    for &cut in sp_pos[..nsp].iter().rev() { let (pref, rest) = (&s[..cut], &s[cut + 1..]); if pref != "national" && rest.len() >= 4 && rest.contains(' ') && tables.leading_jur_trimmed.contains(pref) { if jur_hash == 0 { jur_hash = canonical_jur_hash(pref); } s = rest; break; } }
    let (sp_pos, nsp) = find_space_cuts(s, tables.trailing_jur_max_words, true);
    for &cut in sp_pos[..nsp].iter().rev() { let tj = &s[cut + 1..]; if tables.trailing_jur.contains(tj) { if s[..cut].ends_with(" for") || s[..cut].ends_with(" for the") { break; } let st = s[..cut].strip_suffix(" of the").or_else(|| s[..cut].strip_suffix(" of")).unwrap_or(&s[..cut]); if st.len() >= 4 && st.contains(' ') { if jur_hash == 0 { jur_hash = canonical_jur_hash(tj); } s = st; break; } } }
    if s.len() == orig_s.len() { (cfk, jur_hash) } else { (fold_arena.fold_words(s), jur_hash) }
}

#[inline] fn canonical_jur_hash(jur: &str) -> u64 { fold_word_hash(canonical_jur_id(jur).unwrap_or(jur)) }

fn same_year_leg_fuzzy_match(a: &str, b: &str) -> bool {
    if a == b { return true; }
    if a.len() < 10 || b.len() < 10 || a.rsplit(' ').next() != b.rsplit(' ').next() { return false; }
    let flag = |s: &str| (s.contains("amendment"), s.contains("bill"), s.contains("order"));
    if flag(a) != flag(b) { return false; }
    if eq_ignoring_spaces(a, b) { return true; }
    if a.bytes().any(|c| c.is_ascii_digit()) || b.bytes().any(|c| c.is_ascii_digit()) { return false; }
    a.len() >= 20 && b.len() >= 20 && ascii_edit_224(a, b, 1)
}

fn shared_content_words_ge2(a: &str, b: &str) -> bool {
    a.split(' ').filter(|&wa| wa.len() >= 4 && canonical_leg_noun(wa).is_none()
        && !matches!(wa, "authority" | "national" | "federal" | "state" | "general" | "public" | "special")
        && b.split(' ').any(|wb| wb == wa)).take(2).count() >= 2
}

fn regnal_calendar_year_range(regnal: &str) -> Option<(i16, i16, Option<i16>)> {
    const ROMAN: &[&str] = &["i", "ii", "iii", "iv", "v", "vi", "vii", "viii"];
    let (mut nums, mut ncnt, mut monarch, mut numeral) = ([0i16; 2], 0usize, "", 0u8);
    for raw in regnal.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        if !monarch.is_empty() && numeral == 0 {
            let mut nbuf = [0u8; 8];
            if let Some(nl) = ascii_lower_buf(raw, &mut nbuf) {
                numeral = if nl.len() == 1 && (b'1'..=b'8').contains(&nl.as_bytes()[0]) { nl.as_bytes()[0] - b'0' }
                    else { ROMAN.iter().position(|&r| r == nl).map_or(0, |p| p as u8 + 1) };
                if numeral != 0 { continue; }
            }
        }
        if raw.bytes().all(|b| b.is_ascii_digit()) { if let Some(v) = raw.parse::<i16>().ok().filter(|&v| (1..=70).contains(&v) && ncnt < 2) { nums[ncnt] = v; ncnt += 1; } }
        else if monarch.is_empty() && (raw.eq_ignore_ascii_case("phil") || REGNAL_TBL.iter().any(|&(names, _)| matches_ascii_ci(raw, names))) { monarch = raw; }
    }
    if ncnt == 0 || monarch.is_empty() { return None; }
    let mut mbuf = [0u8; 16];
    let ml = ascii_lower_buf(monarch, &mut mbuf)?;
    let acc = REGNAL_TBL.iter().find(|&&(names, _)| names.contains(&ml)).and_then(|&(_, rs)| rs.iter().find_map(|&(num, yr)| (num == numeral).then_some(yr)))?;
    let exact_dual = (ncnt == 2 && nums[1] == nums[0] + 1).then_some(acc + nums[0]);
    Some((acc + nums[0] - 1, acc + if ncnt == 2 { nums[1] } else { nums[0] }, exact_dual))
}

fn normalize_pub_style_for_cluster(fold_arena: &mut FoldArena, norm: &str) -> FoldKey {
    let mut buf = StackBuf::<256>::new();
    for seg in norm.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}').filter(|w| !w.is_empty()) {
        let w = strip_possessive(seg);
        if !w.is_empty() && !buf.push_tok(w) { return fold_arena.fold_words(norm); }
    }
    fold_arena.fold_words(buf.as_str().unwrap_or(norm))
}

fn same_style_case_ocr_or_omitted_vol(text: &str, a: &ParsedCite, am: &CiteMeta, b: &ParsedCite, bm: &CiteMeta) -> bool {
    if !same_explicit_short_ok(text, a, b) { return false; }
    if let Some(rp) = reporter_pair(text, a, am, b, bm) {
        if !shared_reporter_parts(text, am, rp.ar, bm, rp.br, true) { return false; }
        let (ap_s, bp_s) = (start_page(rp.ap), start_page(rp.bp));
        let near_num = |x: &str, y: &str, min_eq: usize, min_diff: usize| {
            (x.len() >= min_eq && x.len() == y.len() && ascii_edit(x, y, 1))
                || (x.len().max(y.len()) >= min_diff && x.len().abs_diff(y.len()) == 1 && (x.ends_with(y) || y.ends_with(x)))
        };
        if rp.same_vol && rp.same_yr && (near_num(ap_s, bp_s, 2, 3) || (ap_s.len().max(bp_s.len()) >= 3 && ap_s.len().abs_diff(bp_s.len()) == 1 && (ap_s.starts_with(bp_s) || bp_s.starts_with(ap_s)))) { return true; }
        if rp.same_pg && rp.same_yr && rp.av.zip(rp.bv).is_some_and(|(x, y)| near_num(x, y, 2, 2)) { return true; }
        let vol_yr_t = rp.av.zip(rp.bv).is_some_and(|(x, y)| x.len() == 4 && y.len() == 4 && year_typo_ok(x.parse().ok(), y.parse().ok()));
        if rp.same_pg && ((rp.same_vol && year_typo_ok(am.year_num, bm.year_num)) || vol_yr_t) { return true; }
        let (aspan, bspan) = (a.span.slice(text).trim(), b.span.slice(text).trim());
        return rp.same_yr && rp.same_vol && (aspan.starts_with(bspan) || bspan.starts_with(aspan));
    }
    match (a.kind, b.kind) {
        (CiteKind::Case(CaseCite::Neutral { court: ac, number: an, .. }),
         CiteKind::Case(CaseCite::Neutral { court: bc, number: bn, .. })) => {
            if !((am.court_row.is_some() && am.court_row == bm.court_row) || fold_eq(ac.slice(text), bc.slice(text))) { return false; }
            let (an_s, bn_s) = (an.slice(text), bn.slice(text));
            (an_s == bn_s && am.year_num.zip(bm.year_num).is_some_and(|(x, y)| x.abs_diff(y) <= 1))
                || (am.year_num == bm.year_num && an_s.len() >= 2 && an_s.len() == bn_s.len() && ascii_edit(an_s, bn_s, 1))
        }
        (CiteKind::Sec(SecCite::Journal { journal: jn, page: Some(jp), .. }), CiteKind::Case(CaseCite::Reporter { reporter: rp, page: rpg, .. }))
        | (CiteKind::Case(CaseCite::Reporter { reporter: rp, page: rpg, .. }), CiteKind::Sec(SecCite::Journal { journal: jn, page: Some(jp), .. })) => {
            start_page(jp.slice(text)) == start_page(rpg.slice(text))
                && am.year_num.zip(bm.year_num).is_none_or(|(y1, y2)| y1.abs_diff(y2) <= 2)
                && title_initials_match(jn.slice(text), rp.slice(text))
        }
        _ => false,
    }
}

/// Shared guard for modifier-polluted legislation mentions used in `head_cite` selection and `classify_repeated_citations`.
pub(crate) fn is_modifier_polluted_leg_mention(text: &str, c: &ParsedCite) -> bool {
    if starts_ascii_ci(c.style.unwrap_or(c.span).slice(text).trim(), &["amendment "]) { return true; }
    let (fs_s, fs_e) = (c.full_span.start as usize, c.full_span.end as usize);
    let after = text.get(fs_e..window_end(text, fs_e, 28)).unwrap_or("");
    let attached_ver = after.len() >= 6 && after.as_bytes()[0].is_ascii_uppercase() && after.as_bytes()[1] == b'-' && is_year_bytes(&after.as_bytes()[2..6]);
    if attached_ver || after.starts_with(':') || starts_ascii_ci(after.trim_start(), &["no.", "no ", "draft", "bill", "legislation", "exception", "amendment", "act", "rules", "regulations", "protocol", "implementing", "reservation", "reservations", "(as revised)", "(revised)"]) { return true; }
    if in_single_quoted_title(text, fs_s, fs_e) { return true; }
    let before = text.get(window_start(text, fs_s, 36)..fs_s).unwrap_or("").trim_end();
    if contains_any_ascii_ci(before, &[b"revisions to the", b"version of the"]) || ends_ascii_ci(before, &["irr of", "irr of the"]) { return true; }
    let mut lbuf = [0u8; 24];
    for (idx, w) in before.rsplit(|ch: char| !ch.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).take(2).enumerate() {
        let is_ord = (w.len() >= 3 && w.as_bytes()[0].is_ascii_digit() && matches_ascii_ci(&w[w.len() - 2..], &["st", "nd", "rd", "th"])) || is_ordinal_word(w);
        let is_contrast = has_contrasting_leg_modifier(w)
            || matches_ascii_ci(w, &["amended", "model", "implementing", "spanish", "scottish"])
            || ascii_lower_buf(w, &mut lbuf).is_some_and(|lo| !matches!(lo, "uk" | "us" | "un" | "nz" | "hk" | "eu") && word_map_get("demonyms", lo).is_some_and(|v| v != lo || lo == "botswana"));
        if is_ord || is_contrast { return true; }
        if idx == 0 && !matches_ascii_ci(w, &["the", "of", "to"]) { break; }
    }
    false
}

fn same_case_style_pin_or_court_suffix(text: &str, a: &ParsedCite, am: &CiteMeta, b: &ParsedCite, bm: &CiteMeta) -> bool {
    if !same_explicit_short_ok(text, a, b) { return false; }
    let Some(rp) = reporter_pair(text, a, am, b, bm) else { return false };
    let exact_vol_yr = match (rp.av, rp.bv) { (Some(v1), Some(v2)) => v1 == v2, (None, None) => am.year_num.is_some() && rp.same_yr, _ => false };
    if shared_reporter_parts(text, am, rp.ar, bm, rp.br, true) && exact_vol_yr {
        if let (Ok(p1), Ok(p2)) = (rp.ap.parse::<u32>(), rp.bp.parse::<u32>()) {
            let unshared = a.explicit_short.is_some() != b.explicit_short.is_some();
            let semi_after = |c: &ParsedCite| text.get(c.full_span.end as usize..window_end(text, c.full_span.end as usize, 8)).is_some_and(|s| s.trim_start().starts_with(';'));
            let pair = if p1 < p2 { Some((a, b, bm)) } else if p1 > p2 { Some((b, a, am)) } else { None };
            let ok = pair.is_none_or(|(lo, hi, hm)| !unshared && lo.span.start < hi.span.start && hi.pins_len == 0 && hm.parallel_group.is_none() && !semi_after(hi));
            if p1 >= 20 && p2 >= 20 && p1.abs_diff(p2) <= 25 && ok { return true; }
        }
    }
    if rp.same_pg && rp.same_vol && am.year_num.is_some() && rp.same_yr && rp.ay && rp.by && rp.av.is_none() && rp.bv.is_none() {
        let (mut abuf, mut bbuf) = ([0u8; 32], [0u8; 32]);
        if let (Some(af), Some(bf)) = (ascii_lower_buf(rp.ar.slice(text), &mut abuf), ascii_lower_buf(rp.br.slice(text), &mut bbuf)) { if (af.len() >= 3 && bf.ends_with(af)) || (bf.len() >= 3 && af.ends_with(bf)) { return true; } }
    }
    false
}

#[inline] fn same_statute_series_chapter(a: Option<&str>, b: Option<&str>) -> bool {
    matches!((a.and_then(|k| split_key::<4>(k, "4:statute:")), b.and_then(|k| split_key::<4>(k, "4:statute:"))), (Some([ja, sa, _, ca]), Some([jb, sb, _, cb])) if ja == jb && sa == sb && ca == cb)
}

fn normalize_url_for_cluster(raw: &str) -> &str {
    let mut s = raw.trim().trim_matches(|c: char| matches!(c, '<' | '>' | '(' | ')' | '[' | ']' | '.' | ',' | ';'));
    for pref in ["https://", "http://"] { if let Some(r) = strip_prefix_ascii_ci(s, pref) { s = r; break; } }
    strip_prefix_ascii_ci(s, "www.").unwrap_or(s).trim_end_matches('/')
}

fn normalize_docket_for_cluster(fold_arena: &mut FoldArena, raw: &str) -> FoldKey {
    let raw = rfind_ascii_ci(raw, b" minutes").and_then(|pos| raw[..pos].rsplit_once(',').map(|(h, _)| h)).unwrap_or(raw);
    let (mut buf, mut prev_of, mut lbuf) = (StackBuf::<160>::new(), false, [0u8; 24]);
    for w in raw.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        if matches_ascii_ci(w, &["no", "nos", "number", "numbers"]) { prev_of = false; continue; }
        if w.eq_ignore_ascii_case("of") { prev_of = true; continue; }
        let y4;
        let tok = if w.len() == 6 && w[..2].eq_ignore_ascii_case("of") && is_year_bytes(&w.as_bytes()[2..]) { &w[2..] }
            else if prev_of && w.len() == 2 && w.bytes().all(|b| b.is_ascii_digit()) {
                y4 = expand_two_digit_year(w.as_bytes()[0], w.as_bytes()[1]);
                std::str::from_utf8(&y4).unwrap_or(w)
            } else if w.bytes().all(|b| b.is_ascii_digit()) { let t = w.trim_start_matches('0'); if t.is_empty() { "0" } else { t } }
            else if let Some(m) = ascii_lower_buf(w, &mut lbuf).and_then(|lo| DOCKET_MAP.iter().find_map(|&(k, v)| (k == lo).then_some(v))) { m }
            else if w.len() >= 5 && w.ends_with(['s', 'S']) && !matches!(w.as_bytes()[w.len() - 2] | 0x20, b's' | b'u') { &w[..w.len() - 1] }
            else { w };
        prev_of = false;
        if !buf.push_tok(tok) { return fold_arena.fold_compact(raw); }
    }
    fold_arena.fold_compact(buf.as_str().unwrap_or(raw))
}

fn fold_case_style_for_cluster(fold_arena: &mut FoldArena, clean: &str) -> FoldKey {
    let norm_party = |src: &str, buf: &mut StackBuf<224>| -> bool {
        let (start_len, mut it) = (buf.len, src.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).peekable());
        while let Some(w) = it.next() {
            if matches_ascii_ci(w, &["the", "sdn", "bhd", "pty", "inc", "llc", "llp", "plc", "m"]) { continue; }
            let mapped = if w.eq_ignore_ascii_case("a") && it.peek().is_some_and(|nx| nx.eq_ignore_ascii_case("g")) { it.next(); "attorney general" }
                else if w.eq_ignore_ascii_case("p") && it.peek().is_some_and(|nx| nx.eq_ignore_ascii_case("p")) { it.next(); "public prosecutor" }
                else { PARTY_MAP.iter().find_map(|&(k, v)| w.eq_ignore_ascii_case(k).then_some(v)).unwrap_or(w) };
            let ok = if buf.len == start_len { buf.push_bytes(mapped.as_bytes()) } else { buf.push_tok(mapped) };
            if !ok { return false; }
        }
        buf.len > start_len
    };
    let mut buf = StackBuf::<224>::new();
    if let Some((pl, df)) = extract_party_slices(clean) {
        let (p, d) = (clean_party_ref(pl), clean_party_ref(df));
        if let Some(st) = (!p.is_empty() && !d.is_empty() && norm_party(p, &mut buf) && buf.push_bytes(b" v ") && norm_party(d, &mut buf)).then(|| buf.as_str()).flatten() { return fold_arena.fold_words(st); }
    }
    buf.len = 0;
    if let Some(st) = strip_prefix_ascii_ci(clean, "in re ").or_else(|| strip_prefix_ascii_ci(clean, "re ")).filter(|t| buf.push_bytes(b"re ") && norm_party(t, &mut buf)).and_then(|_| buf.as_str()) { return fold_arena.fold_words(st); }
    fold_arena.fold_words(clean)
}

fn attach_anchor_titles(scan: &DocScan<'_>, notes: &[NoteRange], cites: &[ParsedCite], meta: &mut [CiteMeta], seen_note: &mut Vec<bool>, mentions: &mut Vec<(ByteSpan, usize)>) {
    if notes.is_empty() || !notes.iter().any(|n| n.anchor.is_some()) { return; }
    let (toks, text) = (&scan.tokens, scan.text);
    seen_note.clear(); seen_note.resize(notes.len(), false);
    for (i, c) in cites.iter().enumerate() {
        if !is_active_full(&meta[i]) || c.style.is_some()
            || matches!(c.kind, CiteKind::Leg(LegCite::Titled { .. } | LegCite::Constitution { .. } | LegCite::Bill { .. } | LegCite::Treaty { volume: None, number: None, .. }))
        { continue; }
        let Some(ni_u) = meta[i].note_idx.map(|n| n as usize).filter(|&n| n < notes.len() && !seen_note[n]) else { continue };
        seen_note[ni_u] = true;
        let Some(anchor) = notes[ni_u].anchor else { continue };
        let up = cites.partition_point(|bc| (bc.span.start as usize) < anchor);
        let best_body = (0..up).rev().take_while(|&bi| {
            let bc = &cites[bi];
            anchor.saturating_sub(bc.full_span.end as usize) <= 48 || (bc.span.end as usize) + 128 >= anchor
        }).find(|&bi| {
            let bc = &cites[bi];
            let is_leg_ref = matches!(bc.kind, CiteKind::Ref(RefCite::PreOfNamed { authority }) if authority.is_legislation());
            let is_rev = matches!(c.kind, CiteKind::Leg(LegCite::Cap { .. } | LegCite::ChapterSeries { .. } | LegCite::Subsidiary { .. }));
            !meta[bi].dropped && meta[bi].note_idx.is_none() && (meta[bi].form == Form::Full || is_leg_ref)
                && (bc.full_span.end as usize) <= anchor && anchor.saturating_sub(bc.full_span.end as usize) <= 24
                && (meta[bi].authority.is_legislation() || is_leg_ref) == meta[i].authority.is_legislation()
                && (is_rev || opt_eq(meta[bi].year_num, meta[i].year_num))
        });
        if let Some(bi) = best_body { let bc = &cites[bi]; meta[i].anchor_title = Some(bc.style.unwrap_or(bc.span)); meta[i].year_num = meta[i].year_num.or(meta[bi].year_num); continue; }
        let mut eff_end = scan.tok_at_or_after(anchor);
        while eff_end > 0 && (toks[eff_end - 1].start as usize) >= anchor { eff_end -= 1; }
        for _ in 0..4 {
            let prev = eff_end;
            while eff_end > 0 && matches!(toks[eff_end - 1].kind, TokKind::Dot | TokKind::Comma | TokKind::Semi | TokKind::Colon) { eff_end -= 1; }
            if let Some(open) = (eff_end > 0 && toks[eff_end - 1].kind == TokKind::RParen).then(|| scan.matching_open(eff_end - 1)).flatten().filter(|&o| eff_end - o <= 24 && !toks[o + 1..eff_end - 1].iter().any(|t| matches_ascii_ci(t.slice(text), &["v", "vs", "c"]))) { eff_end = open; }
            if eff_end == prev { break; }
        }
        if eff_end == 0 { continue; }
        let para_floor = scan.tok_at_or_after(scan.para_floor(toks[eff_end - 1].start as usize));
        let sent_floor = (para_floor..eff_end.saturating_sub(1)).rev().find(|&k| toks[k].kind == TokKind::Dot && toks[k + 1].has(tok_flags::SPACE_BEFORE) && !(k > para_floor && toks[k - 1].kind == TokKind::Word && toks[k - 1].len == 1)).map_or(para_floor, |k| k + 1);
        if meta[i].authority.is_legislation() {
            if (sent_floor..eff_end).filter(|&k| toks[k].kind == TokKind::Word && toks[k].has(tok_flags::STARTS_UPPER) && crate::v2::vocab::vocab().first_info(toks[k].slice(text)).is_some_and(|f| f.flags & crate::v2::vocab::sflags::LEG_NOUN != 0)).count() == 1 {
                meta[i].anchor_title = crate::v2::parse::attach::find_leg_style(scan, sent_floor, eff_end);
            }
        } else if meta[i].authority == Authority::Case {
            let short_hint = c.explicit_short.map(|s| s.slice(text).trim());
            let short_ok = |cand: &str| short_hint.is_none_or(|sh| sh.split(|ch: char| !ch.is_alphabetic()).filter(|w| w.len() >= 3).any(|w| contains_ascii_ci(cand, w.as_bytes())));
            mentions.clear();
            for k in sent_floor..eff_end {
                if toks[k].kind != TokKind::Word || !matches_ascii_ci(toks[k].slice(text), &["v", "vs", "c"]) { continue; }
                let end_tok = k + 1 + usize::from(toks.get(k + 1).is_some_and(|t| t.kind == TokKind::Dot && !t.has(tok_flags::SPACE_BEFORE)));
                let mut def_end = end_tok;
                while def_end < eff_end && def_end < end_tok + 10 {
                    let dt = toks[def_end];
                    if dt.kind == TokKind::Word && (dt.has(tok_flags::STARTS_UPPER) || matches!(dt.slice(text), "of" | "the" | "and" | "for" | "de" | "la" | "du" | "des" | "et" | "van" | "von")) { def_end += 1; }
                    else if dt.kind == TokKind::Dash && !dt.has(tok_flags::SPACE_BEFORE) && toks.get(def_end + 1).is_some_and(|t| t.kind == TokKind::Word && !t.has(tok_flags::SPACE_BEFORE)) { def_end += 2; }
                    else if let Some(cl) = (dt.kind == TokKind::LParen).then(|| scan.matching_close(def_end)).flatten().filter(|&cl| cl < eff_end && cl - def_end <= 6) { def_end = cl + 1; }
                    else { break; }
                }
                while def_end > end_tok && toks[def_end - 1].kind == TokKind::Word && !toks[def_end - 1].has(tok_flags::STARTS_UPPER) { def_end -= 1; }
                if let Some(st) = (def_end > end_tok).then(|| crate::v2::parse::attach::find_case_style(scan, sent_floor, def_end)).flatten() { mentions.push((st, def_end)); }
            }
            if let Some((st, def_end)) = (mentions.len() == 1 || short_hint.is_some()).then(|| UniqueByKey::pick_unique(mentions.iter().enumerate().filter(|&(_, &(st, _))| short_ok(st.slice(text))).map(|(mi, &val)| (val, mi)))).flatten() {
                if def_end == eff_end { meta[i].anchor_title = Some(st); } else { meta[i].anchor_mention = Some(st); }
            }
        }
    }
}
