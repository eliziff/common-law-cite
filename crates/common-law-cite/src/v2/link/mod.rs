//! Cut B unified zero-allocation linking & resolution engine + public v2 consumer API.

pub mod cluster;
pub mod norm;
pub mod parts;
pub mod ref_pass;
#[cfg(feature = "residual-model")]
pub mod res_kernel;
pub mod residual;
pub mod resolve;

use crate::model::{Authority, Citation, CourtRef, Form, Format, History, Interpretation, NoteRange, SignalKind, Span};
use crate::registry;
use crate::resolve::Resolution;
use crate::source::SourcePart;
use crate::v2::ir::{ByteSpan, CaseCite, CiteId, CiteKind, LegCite, ParsedCite, ParsedParen, ParsedPin, RefCite, SecCite};
use crate::v2::lex::{DocScan, ScanBuffers, SimdMode};
use crate::v2::parse::{self, ParseOutput};
use crate::{Linking, Options, Tier, UnitKind, UnitRange};

pub use cluster::{AuthorityCluster, CiteMeta, ClusterId, KeySlice};
pub use norm::NormalizedPin;
pub use parts::SourcePartSpan;
pub use ref_pass::HistoryEdge;
pub use resolve::ResolutionSlot;

/// Zero-cost unique-winner tracker shared by `cluster` and `resolve`.
#[derive(Clone, Copy, Default)]
pub(crate) enum UniquePicker<T> { #[default] Empty, One(T), Conflict }
impl<T: PartialEq> UniquePicker<T> {
    #[inline(always)] pub fn push(&mut self, val: T) -> bool {
        match self { Self::Empty => { *self = Self::One(val); true } Self::One(p) if *p == val => true, _ => { *self = Self::Conflict; false } }
    }
    #[inline(always)] pub fn finish(self) -> Option<T> { if let Self::One(v) = self { Some(v) } else { None } }
    #[inline(always)] pub fn is_conflict(&self) -> bool { matches!(self, Self::Conflict) }
    #[inline] pub fn pick_unique(iter: impl IntoIterator<Item = T>) -> Option<T> {
        let mut p = Self::Empty; for v in iter { if !p.push(v) { return None; } } p.finish()
    }
}

/// Zero-cost keyed unique-winner tracker (checks uniqueness by `K`, carries payload `T`).
#[derive(Clone, Copy, Default)]
pub(crate) enum UniqueByKey<T, K> { #[default] Empty, One(T, K), Conflict }
impl<T, K: PartialEq> UniqueByKey<T, K> {
    #[inline(always)] pub fn push(&mut self, val: T, key: K) -> bool {
        match self { Self::Empty => { *self = Self::One(val, key); true } Self::One(_, pk) if *pk == key => true, _ => { *self = Self::Conflict; false } }
    }
    #[inline(always)] pub fn finish_val(self) -> Option<T> { if let Self::One(v, _) = self { Some(v) } else { None } }
    #[inline] pub fn pick_unique(iter: impl IntoIterator<Item = (T, K)>) -> Option<T> {
        let mut p = Self::Empty; for (v, k) in iter { if !p.push(v, k) { return None; } } p.finish_val()
    }
}

/// Pick the highest-ranked item from an iterator; returns `(best, tied_at_best_rank)`.
#[inline] pub(crate) fn pick_ranked<T, R: Ord>(iter: impl Iterator<Item = (T, R)>) -> (Option<T>, bool) {
    let (mut best, mut tied) = (None::<(T, R)>, false);
    for (item, rank) in iter {
        match &best {
            None => { best = Some((item, rank)); tied = false; }
            Some((_, br)) => match rank.cmp(br) {
                std::cmp::Ordering::Greater => { best = Some((item, rank)); tied = false; }
                std::cmp::Ordering::Equal => tied = true, std::cmp::Ordering::Less => {}
            },
        }
    }
    (best.map(|(v, _)| v), tied)
}

#[inline] pub(crate) fn clear_fx_map<K, V>(map: &mut crate::fx::FxMap<K, V>) {
    if map.capacity() > 1_024 { *map = crate::fx::FxMap::default(); } else { map.clear(); }
}

#[inline(always)] fn map_raw_out(r2o: &[u32], raw: u32) -> Option<u32> { r2o.get(raw as usize).copied().filter(|&o| o != u32::MAX) }
#[inline(always)] fn shift_span(sp: ByteSpan, off: u32) -> ByteSpan { ByteSpan { start: sp.start + off, end: sp.end + off } }

/// Reusable pooled `K -> Vec<V>` map recycling inner `Vec` allocations across documents.
pub(crate) struct BucketPool<K, V> { map: crate::fx::FxMap<K, u32>, vecs: Vec<Vec<V>>, used: usize }
impl<K, V> Default for BucketPool<K, V> { fn default() -> Self { Self { map: crate::fx::FxMap::default(), vecs: Vec::new(), used: 0 } } }
impl<K: Eq + std::hash::Hash, V> BucketPool<K, V> {
    #[inline] pub fn clear(&mut self) {
        for v in &mut self.vecs[..self.used] { if v.capacity() > 64 { *v = Vec::new(); } else { v.clear(); } }
        self.used = 0; clear_fx_map(&mut self.map);
        if self.vecs.len() > 256 { self.vecs.truncate(256); self.vecs.shrink_to(256); }
    }
    #[inline] pub fn get(&self, key: &K) -> Option<&[V]> { Some(&self.vecs[*self.map.get(key)? as usize]) }
    #[inline] pub fn get_mut(&mut self, key: &K) -> Option<&mut Vec<V>> { Some(&mut self.vecs[*self.map.get(key)? as usize]) }
    #[inline] pub fn entry_vec(&mut self, key: K) -> &mut Vec<V> {
        let idx = *self.map.entry(key).or_insert_with(|| {
            let id = self.used; self.used += 1; if id == self.vecs.len() { self.vecs.push(Vec::new()); } id as u32
        });
        &mut self.vecs[idx as usize]
    }
    #[inline] pub fn active_vecs(&self) -> &[Vec<V>] { &self.vecs[..self.used] }
    #[inline] pub fn iter(&self) -> impl Iterator<Item = (&K, &[V])> {
        let vecs = &self.vecs; self.map.iter().map(move |(k, &idx)| (k, vecs[idx as usize].as_slice()))
    }
}

/// Compact, `Copy` resolved citation mention inside [`ResolvedView`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResolvedCite {
    pub id: CiteId, pub span: ByteSpan, pub full_span: ByteSpan, pub style: Option<ByteSpan>,
    pub authority: Authority, pub form: Form, pub format: Option<Format>, pub signal: SignalKind,
    pub unit_kind: Option<UnitKind>, pub in_quote: bool, pub ambiguous: bool, pub alias_backed: bool,
    pub cluster_id: Option<ClusterId>, pub antecedent: Option<CiteId>,
    pub pins_start: u32, pub pins_len: u16, pub(crate) own_key: KeySlice, pub(crate) raw_index: u32,
}
impl ResolvedCite {
    #[inline] pub const fn pins_range(self) -> std::ops::Range<usize> { self.pins_start as usize..self.pins_start as usize + self.pins_len as usize }
}

/// Compact owned Stage-2 unit artifact cached by incremental paragraph/footnote sessions.
#[derive(Clone, Debug, Default)]
pub struct ParsedUnit { pub cites: Vec<ParsedCite>, pub pins: Vec<ParsedPin>, pub parens: Vec<ParsedParen> }

/// Reusable per-thread arena holding all Cut B buffers.
#[derive(Default)]
pub struct Scratch {
    pub(crate) scan_bufs: ScanBuffers, pub(crate) parsed: ParseOutput, pub(crate) fold_arena: norm::FoldArena,
    pub(crate) quote_map: norm::QuoteMap, pub(crate) inferred_notes: Vec<NoteRange>, pub(crate) parts: Vec<SourcePartSpan>,
    pub(crate) ref_scratch: ref_pass::RefPassScratch, pub(crate) meta: Vec<CiteMeta>, pub(crate) key_buf: String,
    pub(crate) cluster_scratch: cluster::ClusterScratch, pub(crate) clusters: Vec<AuthorityCluster>,
    pub(crate) cluster_keys: Vec<KeySlice>, pub(crate) cluster_members: Vec<u32>,
    pub(crate) norm_pins: Vec<NormalizedPin>, pub(crate) pin_buf: String,
    pub(crate) resolve_scratch: resolve::ResolveScratch, pub(crate) resolved: Vec<ResolvedCite>,
    pub(crate) raw_to_out: Vec<u32>, pub(crate) priority: Vec<String>,
    pub(crate) tmp_note_refs: Vec<(usize, u32)>, pub(crate) tmp_pin_ranges: Vec<(u32, u16)>,
    pub(crate) tmp_is_target: Vec<bool>, pub(crate) tmp_url_counts: crate::fx::FxMap<u64, u32>,
    #[cfg(feature = "residual-model")]
    pub(crate) res_kernel_scratch: res_kernel::ResKernelScratch,
}
impl Scratch {
    pub fn new() -> Self { Self::default() }
    fn reset(&mut self) {
        self.scan_bufs.shrink_if_oversized(); self.parsed.shrink_if_oversized();
        self.parsed.cites.clear(); self.parsed.pins.clear(); self.parsed.parens.clear(); self.fold_arena.clear();
        if self.fold_arena.buf.capacity() > 262_144 { self.fold_arena.buf = Vec::new(); }
        self.quote_map.ranges.clear(); self.inferred_notes.clear(); self.parts.clear(); self.meta.clear();
        self.key_buf.clear(); self.clusters.clear(); self.cluster_keys.clear(); self.cluster_members.clear();
        self.norm_pins.clear(); self.pin_buf.clear(); self.resolved.clear(); self.raw_to_out.clear();
        self.priority.clear(); self.tmp_note_refs.clear(); self.tmp_pin_ranges.clear(); self.tmp_is_target.clear();
        clear_fx_map(&mut self.tmp_url_counts);
    }
}

/// Borrowed Stage-2 view for fast two-stage corpus screening and unit caching.
pub struct Stage2View<'a> { pub text: &'a str, scratch: &'a Scratch }
impl<'a> Stage2View<'a> {
    #[inline] pub fn cites(&self) -> &[ParsedCite] { &self.scratch.parsed.cites }
    #[inline] pub fn has_any_key(&self) -> bool { self.scratch.meta.iter().any(|m| !m.dropped && !m.own_key.is_empty()) }
    pub fn keys(&self) -> impl Iterator<Item = &str> + '_ {
        self.scratch.meta.iter().filter(|m| !m.dropped).filter_map(|m| m.own_key.as_str(&self.scratch.key_buf))
    }
    pub fn to_owned_unit(&self) -> ParsedUnit {
        ParsedUnit { cites: self.scratch.parsed.cites.clone(), pins: self.scratch.parsed.pins.clone(), parens: self.scratch.parsed.parens.clone() }
    }
}

/// Borrowed zero-copy view over a fully extracted, clustered, and resolved document.
pub struct ResolvedView<'a> { pub text: &'a str, scratch: &'a Scratch, eyecite_compat: bool }
impl<'a> ResolvedView<'a> {
    #[inline] pub fn cites(&self) -> &[ResolvedCite] { &self.scratch.resolved }
    #[inline] pub fn clusters(&self) -> &[AuthorityCluster] { &self.scratch.clusters }
    #[inline] pub fn pins(&self) -> &[NormalizedPin] { &self.scratch.norm_pins }
    #[inline] pub fn source_parts(&self) -> &[SourcePartSpan] { &self.scratch.parts }
    #[inline] pub fn history(&self) -> &[HistoryEdge] { &self.scratch.ref_scratch.history }
    #[inline] pub fn cite_history_signal(&self, cite: &ResolvedCite) -> SignalKind {
        let mut best = SignalKind::None;
        for e in &self.scratch.ref_scratch.history {
            if e.from == cite.raw_index && e.kind != SignalKind::None {
                if matches!(e.kind, SignalKind::Overruling | SignalKind::Reversing | SignalKind::Distinguishing | SignalKind::NotFollowing) {
                    return e.kind;
                }
                if best == SignalKind::None { best = e.kind; }
            }
        }
        best
    }
    #[inline] pub fn pin_locator(&self, pin: &NormalizedPin) -> &str {
        &self.scratch.pin_buf[pin.locator_start as usize..pin.locator_start as usize + pin.locator_len as usize]
    }
    #[inline] pub fn cite_own_key(&self, cite: &ResolvedCite) -> Option<&str> { cite.own_key.as_str(&self.scratch.key_buf) }
    #[inline] pub fn cite_structural_key(&self, cite: &ResolvedCite) -> Option<&str> {
        self.scratch.meta.get(cite.raw_index as usize).and_then(|m| m.structural_key.as_str(&self.scratch.key_buf))
    }
    #[inline] pub fn cite_resolved_key(&self, cite: &ResolvedCite) -> Option<&str> {
        self.cite_own_key(cite).or_else(|| self.cluster_keys(self.scratch.clusters.get(cite.cluster_id?.0 as usize)?).next())
    }
    #[inline] pub fn cite_signal_text(&self, cite: &ResolvedCite) -> Option<String> {
        self.scratch.parsed.cites.get(cite.raw_index as usize)?.signal
            .map(|sp| crate::v2::project::canonical_signal_text(sp.slice(self.text)))
    }
    #[inline] pub fn cite_style_text(&self, cite: &ResolvedCite) -> Option<&'a str> {
        let ri = cite.raw_index as usize;
        let c = self.scratch.parsed.cites.get(ri)?;
        let fallback = || match c.kind {
            CiteKind::Leg(LegCite::Titled { .. }) => !(c.diagnostic_reason == "court_rules_grammar" && c.pins_len > 0 && c.span != c.full_span),
            CiteKind::Leg(LegCite::Constitution { .. }) => !crate::text::starts_ascii_ci(c.span.slice(self.text), &["part i of", "part 1 of"]),
            CiteKind::Leg(LegCite::Treaty { series: Some(_), volume: None, number: None, .. }) => true,
            _ => false,
        }.then_some(c.span);
        c.style.or_else(fallback).or(self.scratch.meta[ri].inherited_style).map(|sp| sp.slice(self.text))
    }
    #[inline] pub fn cite_explicit_short(&self, cite: &ResolvedCite) -> Option<&'a str> {
        let ri = cite.raw_index as usize;
        self.scratch.parsed.cites.get(ri)?.explicit_short.or(self.scratch.meta[ri].inherited_short).map(|sp| sp.slice(self.text))
    }
    #[inline] pub fn cite_year(&self, cite: &ResolvedCite) -> Option<i32> {
        let ri = cite.raw_index as usize;
        self.scratch.meta.get(ri)?.year_num.map(i32::from).or(self.scratch.parsed.cites.get(ri)?.year_num)
    }
    #[inline] pub fn cite_parallel_group(&self, cite: &ResolvedCite) -> Option<u32> {
        self.scratch.meta.get(cite.raw_index as usize)?.parallel_group
    }
    pub fn cluster_keys(&self, cluster: &AuthorityCluster) -> impl ExactSizeIterator<Item = &str> + '_ {
        let kb = &self.scratch.key_buf;
        self.scratch.cluster_keys[cluster.keys_start as usize..cluster.keys_start as usize + cluster.keys_len as usize]
            .iter().map(move |ks| ks.as_str(kb).unwrap_or(""))
    }
    pub fn cluster_member_ids(&self, cluster: &AuthorityCluster) -> impl Iterator<Item = CiteId> + '_ {
        let r2o = &self.scratch.raw_to_out;
        self.scratch.cluster_members[cluster.members_start as usize..cluster.members_start as usize + cluster.members_len as usize]
            .iter().filter_map(move |&raw| map_raw_out(r2o, raw).map(CiteId))
    }

    /// Materialize public [`Citation`] DTOs on demand (surviving mentions only).
    pub fn project_citations(&self) -> Vec<Citation> {
        let (reg, raw_parsed, r2o) = (registry::registry(), &self.scratch.parsed, &self.scratch.raw_to_out);
        let mk_span = |sp: ByteSpan| Span { start: sp.start as usize, end: sp.end as usize, text: sp.slice(self.text).to_owned() };
        let map_out = |raw: u32| map_raw_out(r2o, raw).map(|o| o as usize);
        let mut out = Vec::with_capacity(self.scratch.resolved.len());
        let mut last_style_span: Option<ByteSpan> = None;
        for rc in &self.scratch.resolved {
            let ri = rc.raw_index as usize;
            let mut c = crate::v2::project::project_one_citation(self.text, raw_parsed, rc.id.0 as usize, &raw_parsed.cites[ri]);
            let m = &self.scratch.meta[ri];
            c.index = rc.id.0 as usize; c.form = rc.form; c.authority = rc.authority; c.format = rc.format;
            c.jurisdiction = m.jurisdiction.map(str::to_owned); c.language = m.language.map(str::to_owned);
            if m.format == Some(Format::Database) && c.fields.number.is_none() { c.fields.number = c.fields.page.clone(); }
            if let Some(rr) = m.reporter_row.and_then(|r| reg.reporter_by_row(r)) {
                if c.fields.year.is_none() && m.year_num.is_some() && c.fields.volume.as_deref().zip(m.reporter_canonical).is_some_and(|(v, can)| cluster::short_year_century(rr, can, v).is_some()) { c.fields.volume = None; }
                c.fields.reporter_id = Some(rr.id().to_owned());
            }
            if c.fields.year.is_none() { c.fields.year = m.year_num.map(|y| y.to_string()); }
            if let Some(cr) = m.court_row.and_then(|r| reg.court_by_row(r)) {
                c.court = Some(CourtRef { id: cr.id().to_owned(), text: c.fields.series.clone().or_else(|| c.fields.court_text.clone()).or_else(|| c.fields.reporter.clone()).unwrap_or_else(|| cr.id().to_owned()) });
            }
            c.fields.reporter_canonical = m.reporter_canonical.map(|canon| {
                if c.authority == Authority::Journal {
                    if let Some((_, ser)) = c.fields.reporter.as_deref().and_then(cluster::journal_series_split) {
                        if !canon.ends_with(ser) { return format!("{canon} {ser}"); }
                    }
                }
                canon.to_owned()
            });
            if m.ambiguous { populate_ambiguous_interpretations(self.text, &raw_parsed.cites[ri], m, reg, &mut c.interpretations, &mut c.reasons); }
            if m.borrowed_reason == 1 { c.reasons.push("titled_chapter".to_owned()); }
            else if m.borrowed_reason == 2 { c.reasons.push("ocr_twin".to_owned()); }
            c.key = m.own_key.as_str(&self.scratch.key_buf).map(str::to_owned);
            c.alias = m.alias_row.map(crate::aliases::AliasRowHandle::to_alias_target);
            if let Some(mapped) = m.parallel_group.and_then(map_out) { c.parallel_group = Some(mapped); }
            if let Some(st) = raw_parsed.cites[ri].style {
                last_style_span = Some(st);
            } else if c.name.is_none() {
                if let Some(ist) = m.inherited_style.filter(|&ist| Some(ist) != last_style_span) {
                    let st = mk_span(ist);
                    if st.start < c.extent.start { c.extent = mk_span(ByteSpan::new(st.start, c.extent.end)); }
                    c.name = Some(st);
                    last_style_span = Some(ist);
                }
            }
            if rc.full_span.end as usize > c.extent.end { c.extent = mk_span(ByteSpan::new(c.extent.start, rc.full_span.end as usize)); }
            let eff_name = c.name.as_ref().map(|st| st.text.as_str()).or_else(|| m.inherited_style.map(|sp| sp.slice(self.text)));
            if let Some(ich) = m.inherited_chapter { c.fields.chapter = Some(crate::key::chapter_number(ich.slice(self.text)).to_owned()); }
            c.fields.anchor_title = m.anchor_title.map(mk_span); c.fields.anchor_mention = m.anchor_mention.map(mk_span);
            if c.explicit_short_name.is_none() { c.explicit_short_name = m.inherited_short.map(|s| s.slice(self.text).to_owned()); }
            if c.authority == Authority::Case && c.parties.is_none() { c.parties = eff_name.and_then(crate::v2::identity::extract_parties); }
            if c.short_name.is_none() { c.short_name = eff_name.map(str::to_owned); }
            c.antecedent = rc.antecedent.map(|id| id.0 as usize);
            c.history.extend(self.scratch.ref_scratch.history.iter().filter(|e| e.from as usize == ri).map(|edge| History {
                relation: history_kind_label(edge.span.slice(self.text)).to_owned(), span: mk_span(edge.span), target: map_out(edge.to),
            }));
            out.push(c);
        }
        if self.eyecite_compat { crate::apply_eyecite_compat(&mut out, self.text); }
        out
    }

    pub fn project_resolutions(&self) -> Vec<Resolution> {
        self.scratch.resolved.iter().filter(|rc| rc.form != Form::Full).map(|rc| {
            let slot = self.scratch.resolve_scratch.results[rc.raw_index as usize];
            let drop_ref_part = slot.antecedent.is_some() && rc.antecedent.is_none() && rc.form == Form::Reference;
            let (source_part, target_part) = if drop_ref_part { (None, None) } else { (slot.source_part.map(|p| p as usize), slot.target_part.map(|p| p as usize)) };
            let url = target_part.or(source_part).and_then(|pi| self.scratch.parts.get(pi)?.url_span).map(|u| u.slice(self.text).to_owned());
            Resolution { index: rc.id.0 as usize, antecedent: rc.antecedent.map(|id| id.0 as usize), url, source_part, target_part, reason: if drop_ref_part { "antecedent_filtered" } else { slot.reason } }
        }).collect()
    }

    /// Materialize public `authorities` clusters (`Vec<Vec<usize>>`).
    pub fn project_authorities(&self) -> Vec<Vec<usize>> {
        let (mut by_cluster, mut order, mut has_child): (crate::fx::FxMap<u64, Vec<usize>>, Vec<u64>, crate::fx::FxSet<u32>) = Default::default();
        for rc in &self.scratch.resolved { if rc.cluster_id.is_none() { if let Some(ant) = rc.antecedent { has_child.insert(ant.0); } } }
        for rc in &self.scratch.resolved {
            let slot = self.scratch.resolve_scratch.results[rc.raw_index as usize];
            let gk = rc.cluster_id.map(|c| u64::from(c.0))
                .or_else(|| rc.antecedent.map(|a| (1u64 << 32) | u64::from(a.0)))
                .or_else(|| slot.target_part.map(|tp| (2u64 << 32) | u64::from(tp)))
                .or_else(|| has_child.contains(&rc.id.0).then_some((1u64 << 32) | u64::from(rc.id.0)));
            if let Some(gk) = gk { by_cluster.entry(gk).or_insert_with(|| { order.push(gk); Vec::new() }).push(rc.id.0 as usize); }
        }
        order.into_iter().filter_map(|cid| by_cluster.remove(&cid)).collect()
    }
    pub fn project_source_parts(&self) -> Vec<SourcePart> { parts::project_source_parts(self.text, &self.scratch.parts, &self.scratch.priority) }
}

fn populate_ambiguous_interpretations(
    text: &str, c: &ParsedCite, m: &CiteMeta, reg: &registry::Registry,
    out: &mut Vec<Interpretation>, reasons: &mut Vec<String>,
) {
    let yr = m.year_num.and_then(|y| u16::try_from(y).ok());
    let mk = |kind: &str, id: &str, canon: &str, jur: Option<&str>, reason: &str| Interpretation {
        kind: kind.to_owned(), id: id.to_owned(), canonical: canon.to_owned(),
        jurisdiction: jur.map(str::to_owned), selected: false, reason: reason.to_owned(),
    };
    let push_reporters = |surf: &str, is_vol_yr: bool, out: &mut Vec<Interpretation>| {
        for (r, canon) in reg.surface_reporter_run(surf) {
            let outside = yr.is_some_and(|y| cluster::reporter_year_contradicts(r, canon, surf, y, is_vol_yr));
            out.push(mk("reporter", r.id(), canon, r.jurisdiction(), if outside { "year_outside_run" } else { "alternative" }));
        }
    };
    let push_courts = |surf: &str, out: &mut Vec<Interpretation>| {
        for ct in reg.surface_court_run(surf) {
            let outside = yr.is_some_and(|y| ct.start().is_some_and(|s| y < s) || ct.end().is_some_and(|e| y > e));
            out.push(mk("court", ct.id(), ct.neutral().first().unwrap_or(ct.id()), Some(ct.jurisdiction()), if outside { "year_outside_run" } else { "alternative" }));
        }
    };
    let push_series = |surf: &str, out: &mut Vec<Interpretation>| {
        for s in reg.surface_series_run(surf) {
            out.push(mk("series", s.id(), s.abbreviation(), Some(s.jurisdiction()), "alternative"));
        }
    };
    match c.kind {
        CiteKind::Case(CaseCite::Reporter { year, volume, reporter, bracketed, .. }) if m.reporter_row.is_none() => {
            let is_vol_yr = bracketed || volume.is_none_or(|v| year.is_some_and(|y| v.slice(text) == y.slice(text)));
            push_reporters(reporter.slice(text), is_vol_yr, out);
        }
        CiteKind::Ref(RefCite::ShortReporter { reporter, .. }) if m.reporter_row.is_none() => push_reporters(reporter.slice(text), false, out),
        CiteKind::Case(CaseCite::Database { service, .. }) if m.reporter_row.is_none() => push_reporters(service.slice(text).trim_end_matches('.'), false, out),
        CiteKind::Case(CaseCite::Neutral { court, .. }) if m.court_row.is_none() => push_courts(court.slice(text), out),
        CiteKind::Case(CaseCite::Docket { court: Some(court), .. } | CaseCite::Unreported { court: Some(court), .. }) if m.court_row.is_none() => push_courts(court.slice(text), out),
        CiteKind::Sec(SecCite::Journal { volume, journal, .. }) if m.journal_row.is_none() => {
            let vol = volume.and_then(|v| v.slice(text).parse::<u32>().ok());
            for j in reg.surface_journal_run(journal.slice(text)) {
                let reason = if yr.is_some_and(|y| !j.holds(vol, y)) { "year_outside_run" } else { "alternative" };
                out.push(mk("journal", j.id(), j.abbreviation(), j.jurisdiction(), reason));
            }
        }
        CiteKind::Leg(LegCite::ChapterSeries { series, .. }) if m.series_row.is_none() => push_series(crate::v2::project::norm_chap_series(series.slice(text)), out),
        CiteKind::Leg(LegCite::Code { series, .. }) if m.series_row.is_none() => {
            let sr = series.slice(text);
            push_series(crate::v2::project::split_code_chapter(sr).map_or(sr, |(b, _)| b), out);
        }
        CiteKind::Leg(LegCite::Subsidiary { series, number, .. }) if m.series_row.is_none() => {
            let (s, _, terr) = crate::v2::project::norm_subsidiary(series.slice(text), number.slice(text));
            if let Some(t) = terr {
                if let Some(sv) = cluster::format_terr_series(s, t, &mut norm::StackBuf::<32>::new()) { push_series(sv, out); }
            } else { push_series(s, out); }
        }
        CiteKind::Leg(LegCite::Cap { .. }) if m.series_row.is_none() => push_series("Cap.", out),
        _ => {}
    }
    if !out.is_empty() { reasons.push("ambiguous_registry".to_owned()); }
}

fn history_kind_label(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    let first = trimmed.split_whitespace().next().unwrap_or_default();
    let has = |pat: &[u8]| crate::text::contains_ascii_ci(trimmed, pat);
    let starts = |ps: &[&str]| crate::text::starts_ascii_ci(trimmed, ps);
    if starts(&["leave", "autorisation", "permission", "special leave", "application for leave", "application for special leave", "pet."]) {
        return if crate::text::contains_any_ascii_ci(trimmed, &[b"grant", b"allow", b"accord"]) { "leave_granted" } else { "leave_refused" };
    }
    if starts(&["appeal", "appel"]) {
        return if has(b"allow") { "appeal_allowed" } else if has(b"quash") { "appeal_quashed" }
            else if has(b"abandon") { "appeal_abandoned" } else { "appeal_dismissed" };
    }
    if starts(&["cert", "writ of cert"]) {
        return if has(b"grant") { "cert_granted" } else if has(b"dismiss") { "cert_dismissed" } else { "cert_denied" };
    }
    if starts(&["reh"]) { return if has(b"grant") { "rehearing_granted" } else { "rehearing_denied" }; }
    if starts(&["on appeal"]) { return "on_appeal"; }
    if starts(&["sub nom"]) { return "sub_nom"; }
    if starts(&["disapproved"]) { return "disapproved"; }
    if starts(&["distinguish"]) { return "distinguished"; }
    if starts(&["set aside", "setting aside", "quashed", "overturned"]) { return "reversed"; }
    if starts(&["upheld", "upholding", "approved", "followed"]) { return "affirmed"; }
    let ing = first.trim_end_matches('.').as_bytes().last().is_some_and(|b| matches!(b, b'g' | b'G'));
    const VERBS: &[(&str, &str, &str)] = &[
        ("vacat", "vacating", "vacated"), ("remand", "remanding", "remanded"),
        ("abrogat", "abrogating", "abrogated"), ("supersed", "superseding", "superseded"),
    ];
    if let Some(&(_, a, p)) = VERBS.iter().find(|&&(pfx, _, _)| crate::text::starts_ascii_ci(first, &[pfx])) { return if ing { a } else { p }; }
    match (first.as_bytes().first().map(u8::to_ascii_lowercase), ing) {
        (Some(b'a'), true) => "affirming", (Some(b'a'), false) | (Some(b'c'), _) => "affirmed",
        (Some(b'r'), true) => "reversing", (Some(b'r'), false) | (Some(b'i'), _) => "reversed",
        (Some(b'v'), true) => "varying", (Some(b'v'), false) | (Some(b'm'), _) => "varied",
        (Some(b'o'), true) => "overruling", (Some(b'o'), false) => "overruled",
        _ => "related",
    }
}

#[inline] fn with_effective_opts<R>(opts: &Options, f: impl FnOnce(&Options) -> R) -> R {
    if opts.eyecite_compat && opts.jurisdiction_priority.is_empty() { f(&Options { jurisdiction_priority: vec!["us".into()], ..opts.clone() }) } else { f(opts) }
}

pub fn parse_stage2_into<'a>(text: &'a str, opts: &Options, scratch: &'a mut Scratch) -> Stage2View<'a> {
    scratch.reset();
    with_effective_opts(opts, |opts| {
        let scan = DocScan::scan_with_bufs(text, SimdMode::Auto, &mut scratch.scan_bufs);
        parse::parse_all_into(&scan, opts, &mut scratch.parsed);
        scan.recycle(&mut scratch.scan_bufs);
        cluster::identify_all(text, &scratch.parsed.cites, &scratch.parsed.parens, opts, &mut scratch.meta, &mut scratch.key_buf, &mut scratch.fold_arena);
    });
    Stage2View { text, scratch }
}

pub fn extract_into<'a>(text: &'a str, opts: &Options, scratch: &'a mut Scratch) -> ResolvedView<'a> {
    scratch.reset();
    let eyecite_compat = opts.eyecite_compat;
    with_effective_opts(opts, |opts| {
        let scan = DocScan::scan_with_bufs(text, SimdMode::Auto, &mut scratch.scan_bufs);
        parse::parse_all_into(&scan, opts, &mut scratch.parsed);
        run_stage3_on_parsed(&scan, opts, opts.notes.as_deref(), opts.units.as_deref(), scratch);
        #[cfg(feature = "residual-model")]
        if let Some(mode) = opts.residual_mode {
            if opts.resolve {
                let rdoc = residual::build_residuals(&scan, opts, scratch);
                let weights = res_kernel::CiteResWeights::embedded();
                let _ = res_kernel::score_doc(weights, &rdoc, SimdMode::Auto, &mut scratch.res_kernel_scratch);
                let preds = std::mem::take(&mut scratch.res_kernel_scratch.preds);
                res_kernel::apply_predictions_to_scratch(&rdoc, &preds, mode.thresholds(), scratch);
                scratch.res_kernel_scratch.preds = preds;
            }
        }
        scan.recycle(&mut scratch.scan_bufs);
    });
    ResolvedView { text, scratch, eyecite_compat }
}

/// Extract citations and build invariant-pruned residual resolution slots directly from `v2` IR.
pub fn extract_with_residuals_into<'a>(
    text: &'a str, opts: &Options, scratch: &'a mut Scratch,
) -> (ResolvedView<'a>, residual::ResidualDoc) {
    scratch.reset();
    let eyecite_compat = opts.eyecite_compat;
    let res_doc = with_effective_opts(opts, |opts| {
        let scan = DocScan::scan_with_bufs(text, SimdMode::Auto, &mut scratch.scan_bufs);
        parse::parse_all_into(&scan, opts, &mut scratch.parsed);
        run_stage3_on_parsed(&scan, opts, opts.notes.as_deref(), opts.units.as_deref(), scratch);
        let rd = residual::build_residuals(&scan, opts, scratch);
        scan.recycle(&mut scratch.scan_bufs);
        rd
    });
    (ResolvedView { text, scratch, eyecite_compat }, res_doc)
}

pub fn link_units_into<'a>(
    doc_text: &'a str, units: &[(&ParsedUnit, u32)], notes: Option<&[NoteRange]>,
    unit_ranges: Option<&[UnitRange]>, opts: &Options, scratch: &'a mut Scratch,
) -> ResolvedView<'a> {
    scratch.reset();
    let eyecite_compat = opts.eyecite_compat;
    for &(unit, off) in units {
        let (pin_base, paren_base) = (scratch.parsed.pins.len() as u32, scratch.parsed.parens.len() as u32);
        let sh = |sp: ByteSpan| shift_span(sp, off);
        scratch.parsed.pins.extend(unit.pins.iter().map(|p| ParsedPin { kind: p.kind, span: sh(p.span), first: sh(p.first), last: p.last.map(sh) }));
        scratch.parsed.parens.extend(unit.parens.iter().map(|pr| ParsedParen { kind: pr.kind, span: sh(pr.span), content: sh(pr.content) }));
        scratch.parsed.cites.extend(unit.cites.iter().map(|c| ParsedCite {
            span: sh(c.span), full_span: sh(c.full_span), style: c.style.map(sh), signal: c.signal.map(sh),
            kind: shift_cite_kind(c.kind, off), year_num: c.year_num, pins_start: c.pins_start + pin_base, pins_len: c.pins_len,
            pin_cite_span: c.pin_cite_span.map(sh), parens_start: c.parens_start + paren_base, parens_len: c.parens_len,
            explicit_short: c.explicit_short.map(sh), url_span: c.url_span.map(sh), diagnostic_reason: c.diagnostic_reason,
        }));
    }
    with_effective_opts(opts, |opts| {
        let scan = DocScan::scan_with_bufs(doc_text, SimdMode::Auto, &mut scratch.scan_bufs);
        run_stage3_on_parsed(&scan, opts, notes, unit_ranges, scratch);
        scan.recycle(&mut scratch.scan_bufs);
    });
    ResolvedView { text: doc_text, scratch, eyecite_compat }
}

fn shift_cite_kind(kind: CiteKind, off: u32) -> CiteKind {
    macro_rules! sh {
        ($v:expr, $ty:ident { $($var:ident { $($f:ident : $op:ident),* }),+ }) => { match $v { $($ty::$var { $($f,)* } => $ty::$var { $($f: sh!(@$op $f),)* },)+ } };
        (@s $f:ident) => { shift_span($f, off) }; (@o $f:ident) => { $f.map(|sp| shift_span(sp, off)) }; (@k $f:ident) => { $f };
    }
    match kind {
        CiteKind::Case(cc) => CiteKind::Case(sh!(cc, CaseCite {
            Neutral { year: s, court: s, division: o, number: s, bracketed: k }, Reporter { year: o, volume: o, reporter: s, division: o, page: s, bracketed: k },
            CanLii { year: s, number: s }, Database { service: s, year: o, court: o, number: s, bracketed: k },
            Docket { docket: s, year: o, month: o, day: o, court: o }, Unreported { court: o, year: o, month: o, day: o }
        })),
        CiteKind::Leg(lc) => CiteKind::Leg(sh!(lc, LegCite {
            Titled { year: o, jur_paren: o, authority: k }, Numbered { number: s, year: o, authority: k }, ChapterSeries { series: s, year: o, chapter: o, schedule: o, authority: k },
            Code { volume: o, series: s, section: s, authority: k }, Cap { chapter: s, year: o, authority: k }, Subsidiary { series: s, number: s, year: o, authority: k },
            Regnal { regnal: s, chapter: o }, Eu { series: s, number: s, authority: k }, Treaty { series: o, volume: o, number: o, year: o }, Constitution { year: o }, Bill { bill: s, session: o, year: o }
        })),
        CiteKind::Sec(sc) => CiteKind::Sec(sh!(sc, SecCite {
            Journal { volume: o, year: o, journal: s, issue: o, page: o, bracketed: k }, Book { edition: o, place: o, publisher: o, year: o, page: o, chapter: k },
            Report { body: o, number: o, year: o, authority: k }, Url { url: s, bare: k }
        })),
        CiteKind::Ref(RefCite::ShortReporter { volume, reporter, page }) => CiteKind::Ref(RefCite::ShortReporter { volume: volume.map(|sp| shift_span(sp, off)), reporter: shift_span(reporter, off), page: shift_span(page, off) }),
        other => other,
    }
}

fn collect_note_ref_hints(text: &str, cites: &[ParsedCite], out: &mut Vec<(usize, u32)>) {
    out.clear();
    let mut ibid_added = 0usize;
    for c in cites {
        match c.kind {
            CiteKind::Ref(RefCite::Supra { note: Some(n), .. }) => out.push((c.span.start as usize, n)),
            CiteKind::Ref(RefCite::Ibid | RefCite::Supra { .. }) if ibid_added < 8 => { out.push((c.span.start as usize, 0)); ibid_added += 1; }
            _ => {}
        }
    }
    if !out.is_empty() { return; }
    let mut leg_cands = 0usize;
    for c in cites {
        if c.style.is_none() && matches!(c.kind, CiteKind::Leg(LegCite::Cap { .. } | LegCite::Subsidiary { .. } | LegCite::Regnal { .. } | LegCite::Numbered { .. })) {
            let s = c.span.start as usize;
            let lead = text[memchr::memrchr(b'\n', &text.as_bytes()[..s]).map_or(0, |nl| nl + 1)..s].trim();
            if !lead.is_empty() && lead.len() <= 6 && lead.trim_matches(|ch: char| matches!(ch, '[' | ']' | '.' | ')')).bytes().all(|b| b.is_ascii_digit()) {
                out.push((s, 0)); leg_cands += 1; if leg_cands >= 4 { break; }
            }
        }
    }
    if leg_cands < 2 { out.clear(); }
}

fn tag_initial_meta(text: &str, opts: &Options, notes: &[NoteRange], units: &[UnitRange], quote_map: &norm::QuoteMap, cites: &[ParsedCite], meta: &mut [CiteMeta]) {
    let check_book = matches!(opts.detection_tier, Tier::Safest | Tier::Safe);
    for (c, m) in cites.iter().zip(meta.iter_mut()) {
        if m.dropped { continue; }
        let start = c.span.start as usize;
        m.note_idx = norm::note_index_at(notes, start).map(|ni| ni as u32);
        // Bare reporter cite at the start of a footnote whose body anchor sits immediately after a quoted
        // article/case-comment title (`... comment by X entitled “Title”.36` -> `36. 30 Admin. L.R. (3d) 71.`).
        if let Some(ni) = m.note_idx {
            if m.authority == Authority::Case && m.format == Some(Format::Reporter) && c.style.is_none() {
                let nr = &notes[ni as usize];
                if start >= nr.start && start - nr.start <= 12 {
                    let is_comment_anchor = |anc: usize| -> bool {
                        let pre = text.get(crate::text::window_start(text, anc, 260)..anc).unwrap_or("");
                        let line = pre.rsplit('\n').next().unwrap_or(pre).trim_end().trim_end_matches(['.', ',', ';', ' ']);
                        let Some(qch) = line.chars().next_back().filter(|&ch| matches!(ch, '"' | '\u{201d}' | '\'' | '\u{2019}')) else { return false };
                        let body = &line[..line.len() - qch.len_utf8()];
                        let Some(oq) = body.rfind(match qch { '\u{201d}' => '\u{201c}', '\u{2019}' => '\u{2018}', _ => qch }) else { return false };
                        crate::text::contains_any_ascii_ci(&body[..oq], &[b"entitled", b"case comment", b"comment by", b"article by", b"note by", b"paper by", b"essay by"])
                    };
                    let hit_anchor = nr.anchor.is_some_and(is_comment_anchor) || (nr.anchor.is_none() && nr.number > 0 && {
                        let mut nbuf = [0u8; 12];
                        let nstr = {
                            let mut x = nr.number; let mut p = nbuf.len();
                            while x > 0 && p > 0 { p -= 1; nbuf[p] = b'0' + (x % 10) as u8; x /= 10; }
                            std::str::from_utf8(&nbuf[p..]).unwrap_or("")
                        };
                        let lo = crate::text::window_start(text, nr.start, 4000);
                        let hi = crate::text::window_end(text, nr.end, 4000);
                        let win = &text[lo..hi];
                        let mut pos = 0usize;
                        let mut found = false;
                        while let Some(rel) = win[pos..].find(nstr) {
                            let at = lo + pos + rel;
                            let end_n = at + nstr.len();
                            pos += rel + nstr.len();
                            if at >= nr.start && at < nr.end { continue; }
                            let right_ok = end_n >= text.len() || !text.as_bytes()[end_n].is_ascii_alphanumeric();
                            let left_ok = at > 0 && !text.as_bytes()[at - 1].is_ascii_alphanumeric();
                            if left_ok && right_ok && is_comment_anchor(at) { found = true; break; }
                        }
                        found
                    });
                    if hit_anchor {
                        m.authority = Authority::Journal;
                        m.format = Some(Format::Publication);
                    }
                }
            }
        }
        m.unit_kind = norm::unit_kind_at(units, start).or_else(|| m.note_idx.map(|_| UnitKind::Footnote));
        m.in_quote = quote_map.contains(c.span.start); m.in_caption = m.unit_kind == Some(UnitKind::Caption);
        m.in_authority_list = m.unit_kind == Some(UnitKind::AuthorityList);
        if m.in_caption || (opts.skip_authority_lists && m.in_authority_list)
            || (check_book && c.diagnostic_reason == "book_grammar" && m.authority != Authority::BookChapter
                && matches!(c.kind, CiteKind::Sec(SecCite::Book { edition: None, place: None, publisher: None, page: None, .. }))
                && (c.pins_len == 0 || c.style.is_none()))
        { m.dropped = true; }
    }
}

fn run_stage3_on_parsed(scan: &DocScan<'_>, opts: &Options, explicit_notes: Option<&[NoteRange]>, explicit_units: Option<&[UnitRange]>, scratch: &mut Scratch) {
    let (text, full_only) = (scan.text, opts.forms.as_deref() == Some(&[Form::Full]) && !opts.resolve);
    let linking = Linking::chosen(opts.linking.as_ref(), opts.resolution_tier);
    if explicit_notes.is_none() { collect_note_ref_hints(text, &scratch.parsed.cites, &mut scratch.tmp_note_refs); norm::infer_notes_fast(scan, &scratch.tmp_note_refs, &mut scratch.inferred_notes); }
    scratch.quote_map.build(scan);
    let count_in_notes = |ns: &[NoteRange], cites: &[ParsedCite]| cites.iter().filter(|c| norm::note_index_at(ns, c.span.start as usize).is_some()).count();
    let (pre_ref_count, pre_in_notes) = {
        let ns = explicit_notes.unwrap_or(&scratch.inferred_notes);
        if ns.is_empty() { (scratch.parsed.cites.len(), 0) } else { parts::split_note_parts(scan, ns, &scratch.parsed.cites, &mut scratch.parts); (scratch.parsed.cites.len(), count_in_notes(ns, &scratch.parsed.cites)) }
    };
    ref_pass::run_ref_pass(scan, opts, explicit_notes, &linking, full_only, scratch);
    {
        let ns = explicit_notes.unwrap_or(&scratch.inferred_notes);
        if !ns.is_empty() && scratch.parsed.cites.len() != pre_ref_count && count_in_notes(ns, &scratch.parsed.cites) != pre_in_notes { parts::split_note_parts(scan, ns, &scratch.parsed.cites, &mut scratch.parts); }
    }
    cluster::identify_all(text, &scratch.parsed.cites, &scratch.parsed.parens, opts, &mut scratch.meta, &mut scratch.key_buf, &mut scratch.fold_arena);
    let units = explicit_units.unwrap_or(&[]);
    tag_initial_meta(text, opts, explicit_notes.unwrap_or(&scratch.inferred_notes), units, &scratch.quote_map, &scratch.parsed.cites, &mut scratch.meta);
    if explicit_units.is_none() { norm::tag_captions_fast(text, &scratch.parsed.cites, &mut scratch.meta); }
    if !units.iter().any(|u| u.kind == UnitKind::AuthorityList) { norm::tag_authority_lists_fast(scan, explicit_notes.unwrap_or(&scratch.inferred_notes), &scratch.parsed.cites, &mut scratch.meta, opts.skip_authority_lists); }
    cluster::cluster_all(scan, opts, explicit_notes, scratch);
    if !full_only && opts.resolve { classify_repeated_citations(text, &scratch.parsed.cites, &scratch.clusters, &mut scratch.meta, &mut scratch.tmp_is_target); }
    normalize_pins_into(text, &scratch.parsed, &mut scratch.norm_pins, &mut scratch.pin_buf, &mut scratch.tmp_pin_ranges);
    if !full_only && opts.resolve { resolve::resolve_all(scan, opts, &linking, explicit_notes, scratch); }
    else { scratch.resolve_scratch.results.clear(); scratch.resolve_scratch.results.resize(scratch.parsed.cites.len(), ResolutionSlot::default()); }
    apply_filters_and_finalize(text, opts, scratch);
    for place in &opts.jurisdiction_priority { if opts.reads_jurisdiction(Some(place.split(':').next().unwrap_or(place))) { scratch.priority.push(place.clone()); } }
}

fn normalize_pins_into(text: &str, parsed: &parse::ParseOutput, norm_pins: &mut Vec<NormalizedPin>, pin_buf: &mut String, pin_ranges: &mut Vec<(u32, u16)>) {
    pin_ranges.clear(); pin_ranges.reserve(parsed.cites.len());
    for c in &parsed.cites {
        let (start, ps) = (norm_pins.len() as u32, c.pins_start as usize);
        let pe = (ps + c.pins_len as usize).min(parsed.pins.len());
        norm_pins.extend(parsed.pins[ps..pe].iter().map(|p| NormalizedPin::from_parsed(text, p, pin_buf, false)));
        pin_ranges.push((start, (norm_pins.len() as u32 - start).min(u16::MAX as u32) as u16));
    }
}

/// Profile Stage 3 sub-stages on one document (used by `examples/bench_v2_diff.rs`).
#[doc(hidden)]
pub fn profile_stage3_doc(text: &str, opts: &Options, scratch: &mut Scratch, t3: &mut [f64; 9]) -> (usize, usize) {
    macro_rules! timed { ($slot:expr, $e:expr) => {{ let t = std::time::Instant::now(); let r = $e; $slot += t.elapsed().as_secs_f64(); r }}; }
    scratch.reset();
    let linking = Linking::chosen(opts.linking.as_ref(), opts.resolution_tier);
    let scan = DocScan::scan_with_bufs(text, SimdMode::Auto, &mut scratch.scan_bufs);
    parse::parse_all_into(&scan, opts, &mut scratch.parsed);
    let n_parsed = scratch.parsed.cites.len();
    timed!(t3[0], { collect_note_ref_hints(text, &scratch.parsed.cites, &mut scratch.tmp_note_refs); norm::infer_notes_fast(&scan, &scratch.tmp_note_refs, &mut scratch.inferred_notes); });
    timed!(t3[1], scratch.quote_map.build(&scan));
    timed!(t3[2], if !scratch.inferred_notes.is_empty() { parts::split_note_parts(&scan, &scratch.inferred_notes, &scratch.parsed.cites, &mut scratch.parts); });
    timed!(t3[3], ref_pass::run_ref_pass(&scan, opts, None, &linking, false, scratch));
    let n_after = scratch.parsed.cites.len();
    timed!(t3[4], cluster::identify_all(text, &scratch.parsed.cites, &scratch.parsed.parens, opts, &mut scratch.meta, &mut scratch.key_buf, &mut scratch.fold_arena));
    timed!(t3[5], { tag_initial_meta(text, opts, &scratch.inferred_notes, &[], &scratch.quote_map, &scratch.parsed.cites, &mut scratch.meta); norm::tag_captions_fast(text, &scratch.parsed.cites, &mut scratch.meta); norm::tag_authority_lists_fast(&scan, &scratch.inferred_notes, &scratch.parsed.cites, &mut scratch.meta, opts.skip_authority_lists); });
    timed!(t3[6], cluster::cluster_all(&scan, opts, None, scratch));
    timed!(t3[7], normalize_pins_into(text, &scratch.parsed, &mut scratch.norm_pins, &mut scratch.pin_buf, &mut scratch.tmp_pin_ranges));
    timed!(t3[8], resolve::resolve_all(&scan, opts, &linking, None, scratch));
    scan.recycle(&mut scratch.scan_bufs);
    (n_parsed, n_after)
}

fn classify_repeated_citations(
    text: &str, cites: &[ParsedCite], clusters: &[AuthorityCluster],
    meta: &mut [CiteMeta], seen_formatless_head: &mut Vec<bool>,
) {
    seen_formatless_head.clear(); seen_formatless_head.resize(clusters.len(), false);
    for i in 0..meta.len() {
        let m = meta[i];
        if m.dropped || m.form != Form::Full || m.in_authority_list || m.in_quote || m.format.is_some()
            || !m.authority.is_legislation()
            || !matches!(cites[i].kind, CiteKind::Leg(LegCite::Titled { .. } | LegCite::Constitution { .. } | LegCite::Treaty { .. } | LegCite::Bill { .. }))
        { continue; }
        let Some(cidx) = m.cluster_id.map(|c| c.0 as usize).filter(|&ci| ci < seen_formatless_head.len()) else { continue };
        if !seen_formatless_head[cidx] { seen_formatless_head[cidx] = true; continue; }
        if m.year_num.is_some() || cluster::is_modifier_polluted_leg_mention(text, &cites[i]) { continue; }
        let head = clusters[cidx].head_cite;
        if head >= i as u32 || meta[head as usize].in_authority_list { continue; }
        let raw_t = cites[i].style.unwrap_or(cites[i].span).slice(text).trim();
        let is_generic = norm::is_generic_yearless_leg(raw_t) || crate::text::matches_ascii_ci(raw_t, &[
            "code of civil procedure", "national internal revenue code",
        ]);
        if is_generic {
            let head_t = cites[head as usize].style.unwrap_or(cites[head as usize].span).slice(text).trim();
            if !head_t.eq_ignore_ascii_case(raw_t) && !head_t.starts_with(raw_t) { continue; }
            let raw_core = raw_t.strip_prefix("National ").or_else(|| raw_t.strip_prefix("national ")).unwrap_or(raw_t);
            let raw_low = raw_t.to_ascii_lowercase();
            let competing = clusters.iter().enumerate().any(|(oci, cl)| {
                oci != cidx && meta[cl.head_cite as usize].authority.is_legislation() && {
                    let ot = cites[cl.head_cite as usize].style.unwrap_or(cites[cl.head_cite as usize].span).slice(text).trim();
                    crate::text::contains_ascii_ci(ot, raw_core.as_bytes()) || cluster::leg_titles_inverted(&ot.to_ascii_lowercase(), &raw_low)
                }
            });
            if competing { continue; }
        }
        if cites[i].explicit_short.is_some() && cites[head as usize].explicit_short.is_none() { continue; }
        meta[i].form = Form::Reference;
    }
}

fn apply_filters_and_finalize(text: &str, opts: &Options, scratch: &mut Scratch) {
    let (n, doc_year) = (scratch.parsed.cites.len(), norm::infer_document_header_year_fast(text));
    scratch.tmp_is_target.clear(); scratch.tmp_is_target.resize(n, false);
    for slot in &scratch.resolve_scratch.results { if let Some(a) = slot.antecedent.filter(|&a| (a as usize) < n) { scratch.tmp_is_target[a as usize] = true; } }
    clear_fx_map(&mut scratch.tmp_url_counts);
    for i in 0..n {
        let c = &scratch.parsed.cites[i];
        if !scratch.meta[i].dropped && c.style.is_none() && matches!(c.kind, CiteKind::Sec(SecCite::Url { bare: true, .. })) {
            *scratch.tmp_url_counts.entry(norm::fnv1a64(c.span.slice(text).as_bytes())).or_default() += 1;
        }
    }
    for i in 0..n {
        if scratch.meta[i].dropped { continue; }
        let (c, m) = (&scratch.parsed.cites[i], &scratch.meta[i]);
        let mut drop_it = opts.remove_ambiguous && m.ambiguous;
        if !drop_it && m.form == Form::Full && m.format == Some(Format::Reporter) {
            if let CiteKind::Case(CaseCite::Reporter { reporter, page, .. }) = c.kind {
                let rep_s = reporter.slice(text);
                if (1..=3).contains(&rep_s.bytes().filter(u8::is_ascii_alphabetic).count()) {
                    drop_it = doc_year.is_some_and(|dy| m.year_num.is_some_and(|y| i32::from(y) > dy + 1))
                        || page.slice(text).parse::<u32>().is_ok_and(|p| p == 0 || (m.reporter_row.is_none() && p > 15_000));
                }
            }
        }
        if !drop_it && matches!(opts.detection_tier, Tier::Safest | Tier::Safe) {
            drop_it = !opts.detection_tier.allows_form_reason(c.diagnostic_reason) || (
                matches!(c.kind, CiteKind::Sec(SecCite::Url { bare: true, .. })) && c.style.is_none() && !scratch.tmp_is_target[i] && {
                    let sp = c.span.slice(text);
                    scratch.tmp_url_counts.get(&norm::fnv1a64(sp.as_bytes())).copied().unwrap_or(0) >= 3
                        || (is_pathless_url(sp) && !sp.contains("doi.org/") && !crate::text::starts_ascii_ci(sp, &["doi:10.", "doi: 10."]) && !has_url_cue(text, c.span))
                }
            );
        }
        if !drop_it && opts.detection_tier == Tier::Safest {
            let ant = scratch.resolve_scratch.results.get(i).and_then(|r| r.antecedent);
            drop_it = !match m.form {
                Form::Supra | Form::Ibid => true, Form::Short => ant.is_some(), Form::Unknown => false,
                Form::Full => matches!(m.format, Some(Format::Neutral | Format::Reporter | Format::CanLii | Format::Code))
                    || m.authority.is_legislation()
                    || matches!(c.diagnostic_reason, "article_grammar" | "journal_grammar"),
                Form::Reference => matches!(c.diagnostic_reason, "defined_short_form" | "pre_of_named_source" | "bare_act_reference" | "case_name_reference"),
            };
        }
        if drop_it { scratch.meta[i].dropped = true; }
    }
    // Number `raw_to_out` BEFORE filtering by `opts.forms`/`opts.authorities` (preserves antecedent IDs).
    scratch.raw_to_out.clear(); scratch.raw_to_out.resize(n, u32::MAX);
    let mut next_id = 0u32;
    for i in 0..n { if !scratch.meta[i].dropped { scratch.raw_to_out[i] = next_id; next_id += 1; } }
    scratch.resolved.clear(); scratch.resolved.reserve(next_id as usize);
    for i in 0..n {
        let out_id = scratch.raw_to_out[i];
        if out_id == u32::MAX { continue; }
        let m = &scratch.meta[i];
        if opts.authorities.as_ref().is_some_and(|l| !l.contains(&m.authority)) || opts.forms.as_ref().is_some_and(|l| !l.contains(&m.form)) { continue; }
        let c = &scratch.parsed.cites[i];
        let mapped_ant = scratch.resolve_scratch.results.get(i).and_then(|r| r.antecedent).and_then(|a| {
            map_raw_out(&scratch.raw_to_out, a).or_else(|| {
                let cid = scratch.meta.get(a as usize)?.cluster_id?;
                let cl = scratch.clusters.get(cid.0 as usize)?;
                let s = cl.members_start as usize;
                scratch.cluster_members[s..(s + cl.members_len as usize).min(scratch.cluster_members.len())]
                    .iter().find_map(|&mi| map_raw_out(&scratch.raw_to_out, mi))
            }).map(CiteId)
        });
        let (pins_start, pins_len) = scratch.tmp_pin_ranges[i];
        scratch.resolved.push(ResolvedCite {
            id: CiteId(out_id), span: c.span, full_span: ByteSpan { start: c.full_span.start, end: c.full_span.end.max(m.parallel_full_end) },
            style: c.style.or(m.inherited_style),
            authority: m.authority, form: m.form, format: m.format, signal: norm::classify_signal(text, c.signal),
            unit_kind: m.unit_kind, in_quote: m.in_quote, ambiguous: m.ambiguous, alias_backed: m.alias_backed,
            cluster_id: m.cluster_id, antecedent: mapped_ant, pins_start, pins_len, own_key: m.own_key, raw_index: i as u32,
        });
    }
}

#[inline] fn is_pathless_url(url: &str) -> bool {
    let trimmed = url.trim_end_matches('/'); !trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest).contains('/')
}

fn has_url_cue(text: &str, span: ByteSpan) -> bool {
    let (s, e, sp) = (span.start as usize, span.end as usize, span.slice(text));
    let raw_before = &text[..s];
    if raw_before.ends_with('<') && text[e..].starts_with('>') { return true; }
    let host = sp.split_once("://").map_or(sp, |(_, r)| r).trim_end_matches('/').split('/').next().unwrap_or("");
    if host.ends_with(".gov") || host.contains(".gov.") || host.ends_with(".int") || host.ends_with(".gc.ca") || host.contains(".gouv.") { return true; }
    let after = text[e..crate::text::window_end(text, e, 48)].trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, '>' | ')' | ']' | '(' | '[' | ',' | '.'));
    if crate::text::starts_ascii_ci(after, &["accessed", "last accessed", "last visited", "retrieved", "visited"]) || after.as_bytes().windows(4).any(crate::text::is_year_bytes) { return true; }
    let pre = raw_before.trim_end_matches(|ch: char| ch.is_whitespace() || matches!(ch, '(' | '<' | '[' | ':' | ',' | '-' | '\u{2013}' | '\u{2014}'));
    if crate::text::ends_ascii_ci(pre, &["online", "available at", "available on", "website", "site", "url", "link", "at", "from", "via", "@", "e.g.", "see also", "see"]) { return true; }
    let pre_word = pre.rsplit(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ';' | '(' | '[')).next().unwrap_or("");
    pre_word.len() >= 3 && pre_word.as_bytes().iter().any(u8::is_ascii_uppercase) && crate::text::contains_ascii_ci(&raw_before[crate::text::window_start(raw_before, raw_before.len(), 64)..], b"see")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_b_smoke_extract_into_and_stage2_link_units() {
        let doc = "In R v Jordan, 2016 SCC 27 at para 46, the Court set ceilings.\n\nLater, the Court revisited the ceiling. Ibid at para 105.\n\nOrbital Telemetry Act 2021 (\"OTA\"). See s. 4 of the OTA.";
        let mut scratch = Scratch::new();
        let view = extract_into(doc, &Options::default(), &mut scratch);
        assert!(view.cites().len() >= 4, "got {} cites", view.cites().len());
        let ibid = view.cites().iter().find(|c| c.form == Form::Ibid).expect("ibid present");
        let ant = ibid.antecedent.expect("ibid resolved");
        let ant_cite = view.cites().iter().find(|c| c.id == ant).expect("ant cite");
        assert_eq!(view.cite_own_key(ant_cite), Some("4:neutral:2016:scc:27"));
        assert_eq!(view.cite_resolved_key(ibid), Some("4:neutral:2016:scc:27"));
        let (p0, p1) = ("In R v Jordan, 2016 SCC 27 at para 46, the Court set ceilings.", "Later, the Court revisited the ceiling. Ibid at para 105.");
        let s2_0 = parse_stage2_into(p0, &Options::default(), &mut scratch);
        assert!(s2_0.has_any_key()); assert_eq!(s2_0.keys().next(), Some("4:neutral:2016:scc:27"));
        let u0 = s2_0.to_owned_unit();
        let u1 = parse_stage2_into(p1, &Options::default(), &mut scratch).to_owned_unit();
        let joined = format!("{p0}\n\n{p1}");
        let linked = link_units_into(&joined, &[(&u0, 0), (&u1, (p0.len() + 2) as u32)], Some(&[]), None, &Options::default(), &mut scratch);
        let ibid_u = linked.cites().iter().find(|c| c.form == Form::Ibid).expect("ibid linked");
        assert_eq!(linked.cite_resolved_key(ibid_u), Some("4:neutral:2016:scc:27"));
        let ca_only = Options { jurisdictions: Some(vec!["ca".into()]), ..Options::default() };
        let s2_jur = parse_stage2_into("See [2020] UKSC 5 and 2016 SCC 27.", &ca_only, &mut scratch);
        assert_eq!(s2_jur.keys().collect::<Vec<_>>(), vec!["4:neutral:2016:scc:27"]);
        let par_doc = "R v Jordan, 2016 SCC 27, [2016] 1 SCR 631 at para 46.";
        let pv = extract_into(par_doc, &Options::default(), &mut scratch);
        let projected = pv.project_citations();
        assert_eq!(pv.cites()[0].full_span.range(), projected[0].extent.start..projected[0].extent.end);
        assert!(!norm::has_sentence_break("14 févr. 2020") && !norm::has_sentence_break("5 déc. 2020") && norm::has_sentence_break("Held in May. Next."));
    }

    #[test]
    fn wave2_front_matter_host_parts_and_resolution_guards() {
        let mut scratch = Scratch::new();
        // 1. Header + body copies of the same enabling statute share one authority cluster and resolve body refs.
        let fm_body = "IN THE HIGH COURT OF NEW ZEALAND\nUNDER the Resource Management Act 1991\nBETWEEN Alpha\nAND Beta\n\n[1] This appeal concerns the Resource Management Act 1991.\n[2] Under s. 5 of the Act, the council must act.";
        let v1 = extract_into(fm_body, &Options::default(), &mut scratch);
        let body_intro = v1.cites().iter().find(|c| c.form == Form::Full && c.span.start as usize > fm_body.find("[1]").unwrap()).expect("body intro");
        let act_ref = v1.cites().iter().find(|c| c.form == Form::Reference && c.full_span.slice(fm_body).contains("s. 5")).expect("ref");
        let ant1 = v1.cites().iter().find(|c| Some(c.id) == act_ref.antecedent).expect("resolved ant");
        assert_eq!(ant1.cluster_id, body_intro.cluster_id, "body ref must resolve to the same authority cluster as body intro");

        let fm_only = "IN THE HIGH COURT OF NEW ZEALAND\nUNDER the Resource Management Act 1991\nBETWEEN Alpha\nAND Beta\n\n[1] Under s. 5 of the Act, the council must act.";
        let v2 = extract_into(fm_only, &Options::default(), &mut scratch);
        let hdr_intro = v2.cites().iter().find(|c| c.form == Form::Full).expect("header intro");
        let act_ref2 = v2.cites().iter().find(|c| c.form == Form::Reference).expect("ref2");
        assert_eq!(act_ref2.antecedent, Some(hdr_intro.id), "header-only enabling statute still resolves");

        // 2. Edited-book chapter vs host book: host imprint trimmed and `in <Editors>, supra` targets host part.
        let book_doc = "Text1.\n\n1. A. Cayley, 'Prosecuting War Crimes', in M. Bergsmo and C. Wui Ling (eds), State Sovereignty (Torkel Opsahl, 2012) 45.\n2. B. Smith, 'Defending Rights', in Bergsmo and Wui Ling, supra note 1, at 90.\n";
        let v3 = extract_into(book_doc, &Options::default(), &mut scratch);
        let host_part = v3.source_parts().iter().find(|p| p.is_host_container).expect("host part");
        assert!(host_part.span.slice(book_doc).ends_with("2012)"), "host part trims trailing chapter page: {:?}", host_part.span.slice(book_doc));
        let supra_res = v3.project_resolutions().into_iter().find(|r| r.reason == "supra_note_source_part").expect("supra res");
        let target_pi = supra_res.target_part.expect("target_part");
        assert!(v3.source_parts()[target_pi].is_host_container, "in <Editors>, supra must resolve to host container");

        // 3. Different reporter series in different years (`F. Supp.` vs `F. Supp. 2d`) do not merge by style alone.
        let rep_doc = "In Acme Corp. v. Beta Co., 930 F. Supp. 814 (S.D.N.Y. 1996), the court denied dismissal. Later, in Acme Corp. v. Beta Co., 72 F. Supp. 2d 126 (S.D.N.Y. 1999), judgment entered. See 930 F. Supp. at 818.";
        let v4 = extract_into(rep_doc, &Options::default(), &mut scratch);
        let short_c = v4.cites().iter().find(|c| c.form == Form::Short).expect("short cite");
        let ant4 = v4.cites().iter().find(|c| Some(c.id) == short_c.antecedent).expect("short ant");
        assert!(ant4.span.slice(rep_doc).contains("930 F. Supp. 814"), "got {:?}", ant4.span.slice(rep_doc));

        // 4. ALL-CAPS headline finite verb does not bleed into statute title; comma-separated `Ibid, <Case>` preserves Ibid.
        let cap_doc = "HAS THE LAND USE ACT 1978 FAILED?\n\n1. Roe v Wade, 410 U.S. 113 (1973).\n2. Ibid, Smith v Jones [2020] UKSC 5.\n";
        let v5 = extract_into(cap_doc, &Options::default(), &mut scratch);
        assert!(v5.cites().iter().any(|c| c.span.slice(cap_doc) == "LAND USE ACT 1978"), "headline bleed: {:?}", v5.cites().iter().map(|c| c.span.slice(cap_doc)).collect::<Vec<_>>());
        assert!(v5.cites().iter().any(|c| c.form == Form::Ibid), "Ibid in comma-separated multi-cite footnote must not be dropped");
    }

    #[test]
    fn wave3_self_ref_templates_clustering_and_antifit_guards() {
        let mut scratch = Scratch::new();
        // 1. `[YYYY]` neutral header no longer trips `[1]` numbered-list guard; body citations survive.
        let sg_doc = "[1987] SGCA 21\nCA 102/1985\nIN THE COURT OF APPEAL OF SINGAPORE\nBETWEEN Alpha\nAND Beta\n\n[1] In Gamma v Delta [1985] SGCA 4, the Court held that relief was barred.";
        let v_sg = extract_into(sg_doc, &Options::default(), &mut scratch);
        let sg_spans: Vec<&str> = v_sg.cites().iter().map(|c| c.span.slice(sg_doc)).collect();
        assert!(!sg_spans.contains(&"[1987] SGCA 21") && !sg_spans.contains(&"CA 102/1985"), "own SG header leaked: {sg_spans:?}");
        assert!(sg_spans.contains(&"[1985] SGCA 4"), "body SG cite lost: {sg_spans:?}");

        let in_doc = "[2024] 10 S.C.R. 1736 : 2024 INSC 803\nSUPREME COURT OF INDIA\nCIVIL APPELLATE JURISDICTION\nOn appeal from LPA No. 12 of 2015 With Civil Appeal No. 99 of 2018\n\n1. The Court considered State v Rao, 2020 INSC 45.";
        let v_in = extract_into(in_doc, &Options::default(), &mut scratch);
        let in_spans: Vec<&str> = v_in.cites().iter().map(|c| c.span.slice(in_doc)).collect();
        assert!(!in_spans.iter().any(|s| s.contains("2024 INSC 803") || s.contains("1736") || s.contains("99 of 2018")), "own IN header leaked: {in_spans:?}");
        assert!(in_spans.iter().any(|s| s.contains("12 of 2015")) && in_spans.iter().any(|s| s.contains("2020 INSC 45")), "lower-court or body IN cite lost: {in_spans:?}");

        // 2. Declarative EUR-Lex and US Federal Reporter templates.
        let eu_doc = "Judgment of the Court of 15 May 1990.\nAlpha GmbH v Beta SA.\nCase C-2/89.\nEuropean Court Reports 1990 I-01859.\n\n1. The Court followed Case C-10/88.";
        let v_eu = extract_into(eu_doc, &Options::default(), &mut scratch);
        let eu_spans: Vec<&str> = v_eu.cites().iter().map(|c| c.span.slice(eu_doc)).collect();
        assert!(!eu_spans.iter().any(|s| s.contains("C-2/89")), "own EUR-Lex docket leaked: {eu_spans:?}");
        assert!(eu_spans.iter().any(|s| s.contains("C-10/88")), "body EUR-Lex cite lost: {eu_spans:?}");

        let us_doc = "No. 80-1314.\nUnited States Court of Appeals, Tenth Circuit.\nJune 1, 1982.\n\nPlaintiffs rely on Roe v. Wade, 410 U.S. 113 (1973).";
        let v_us = extract_into(us_doc, &Options::default(), &mut scratch);
        let us_spans: Vec<&str> = v_us.cites().iter().map(|c| c.span.slice(us_doc)).collect();
        assert!(!us_spans.iter().any(|s| s.contains("80-1314")), "own US docket leaked: {us_spans:?}");
        assert!(us_spans.iter().any(|s| s.contains("410 U.S. 113")), "body US cite lost: {us_spans:?}");

        // 3. Explicit late-doc scholarly self-cite suppressed without harming external cites.
        let sch_doc = "Journal of Legal Studies\nVol. 65 (2021)\n\nSee 61 Ateneo L.J. 430 (2016) for background.\n\nCite as 65 Ateneo L.J. 953 (2021).\n";
        let v_sch = extract_into(sch_doc, &Options::default(), &mut scratch);
        let sch_spans: Vec<&str> = v_sch.cites().iter().map(|c| c.span.slice(sch_doc)).collect();
        assert!(!sch_spans.iter().any(|s| s.contains("953")), "late-doc Cite as self-cite leaked: {sch_spans:?}");
        assert!(sch_spans.iter().any(|s| s.contains("430")), "external journal cite lost: {sch_spans:?}");

        // 4. Scottish header + body enabling statute share one authority cluster and resolve body refs.
        let sct_doc = "HIGH COURT OF JUSTICIARY\nOPINION OF THE COURT\ndelivered by LORD CARLOWAY\nin\nCROWN APPEAL UNDER SECTION 74 OF THE CRIMINAL PROCEDURE (SCOTLAND) ACT 1995\n\n[1] This appeal arises under the Criminal Procedure (Scotland) Act 1995.\n[2] Under s. 74 of the Act, leave was granted.";
        let v_sct = extract_into(sct_doc, &Options::default(), &mut scratch);
        let body_intro = v_sct.cites().iter().find(|c| c.form == Form::Full && c.span.start as usize > sct_doc.find("[1]").unwrap()).expect("body intro");
        let ref_c = v_sct.cites().iter().find(|c| c.form == Form::Reference && c.full_span.slice(sct_doc).contains("s. 74")).expect("body ref");
        let ant_sct = v_sct.cites().iter().find(|c| Some(c.id) == ref_c.antecedent).expect("resolved ant");
        assert_eq!(ant_sct.cluster_id, body_intro.cluster_id, "body ref must resolve to the same authority cluster as body intro");

        // 5. Distinct treaties/protocols & bills across years do not merge; `Interpretation of Statutes Act` preserved.
        let cl_doc = "The Statute of the International Tribunal for Rwanda differs from the Statute of the International Tribunal. The Protocol to the African Charter on Human and Peoples' Rights supplements the African Charter on Human and Peoples' Rights. Compare the Evidence Bill 1987 with the Evidence Bill 2002, Explanatory Memorandum. See the Interpretation of Statutes Act 1999.";
        let v_cl = extract_into(cl_doc, &Options::default(), &mut scratch);
        let cl_of = |needle: &str| v_cl.cites().iter().find(|c| c.span.slice(cl_doc) == needle).and_then(|c| c.cluster_id);
        let c_rwanda = cl_of("Statute of the International Tribunal for Rwanda");
        let c_icty = cl_of("Statute of the International Tribunal");
        assert!(c_rwanda.is_some() && c_icty.is_some() && c_rwanda != c_icty, "ICTR and ICTY statutes merged: {:?}", v_cl.cites().iter().map(|c| (c.span.slice(cl_doc), c.cluster_id)).collect::<Vec<_>>());
        let c_proto = cl_of("Protocol to the African Charter on Human and Peoples' Rights");
        let c_chart = cl_of("African Charter on Human and Peoples' Rights");
        assert!(c_proto.is_some() && c_chart.is_some() && c_proto != c_chart, "Protocol and African Charter merged!");
        let c_b87 = cl_of("Evidence Bill 1987");
        let c_b02 = cl_of("Evidence Bill 2002");
        assert!(c_b87.is_some() && c_b02.is_some() && c_b87 != c_b02, "Evidence Bill 1987 and Evidence Bill 2002 merged or year lost: {:?}", v_cl.cites().iter().map(|c| c.span.slice(cl_doc)).collect::<Vec<_>>());
        assert!(v_cl.cites().iter().any(|c| c.span.slice(cl_doc) == "Interpretation of Statutes Act 1999"), "WALK_STOP_NOUNS broke Interpretation of Statutes Act");

        // 6. False-merge cluster guards: eKLR, ECLI 4th segment, (UK) vs (Cth), GN numbers, conflicting journal styles, distinct CJEU dockets, and capitalized (Note 1).
        let fm_doc = "In HM v Republic [2017] eKLR and Muruatetu v Republic [2017] eKLR, see ECLI:NL:RBDHA:2013:BY9850 vs ECLI:NL:RBDHA:2013:BY9854. Compare Australia Act 1986 (UK) with Australia Act 1986 (Cth), and Advocate Remuneration Order of 2015, GN. 263 of 2015 with Advocate Remuneration Order of 2015, GN. 264 of 2015. See Case C-216/18 and Case C-327/18.\n\n1. R v Jordan, 2016 SCC 27.\n2. Jordan (Note 1).\n";
        let v_fm = extract_into(fm_doc, &Options::default(), &mut scratch);
        let c_by = |needle: &str| v_fm.cites().iter().filter(|c| c.span.slice(fm_doc) == needle).map(|c| c.cluster_id).collect::<Vec<_>>();
        let eklrs = c_by("[2017] eKLR");
        assert!(eklrs.len() == 2 && eklrs[0] != eklrs[1], "distinct [2017] eKLR cases collapsed: {eklrs:?}");
        assert_ne!(c_by("ECLI:NL:RBDHA:2013:BY9850"), c_by("ECLI:NL:RBDHA:2013:BY9854"), "distinct ECLIs merged");
        assert_ne!(c_by("Australia Act 1986 (UK)"), c_by("Australia Act 1986 (Cth)"), "UK and Cth Australia Acts merged");
        assert_ne!(c_by("GN. 263 of 2015"), c_by("GN. 264 of 2015"), "distinct GN numbers merged");
        assert_ne!(c_by("Case C-216/18"), c_by("Case C-327/18"), "distinct CJEU dockets merged");
        assert!(v_fm.cites().iter().any(|c| c.form == Form::Supra && c.span.slice(fm_doc).contains("Note 1")), "capitalized (Note 1) dropped");
    }

    #[test]
    fn nested_work_statutes_journal_vol_page_and_ibid_prose_guards() {
        let mut scratch = Scratch::new();
        // 1. Nested statute inside a secondary work's title is dropped; quoted prose statutes survive.
        let nested_doc = "The National Credit Act 34 of 2005 ('NCA') applies here. \
            See S Eiselen 'National Credit Act 34 of 2005: The confusion continues' (2012) 75 THRHR 389 \
            and MF Cassim \"The appraisal remedy under the Companies Act 71 of 2008, and the overlap\" (2017) 2 SA Merc LJ 305. \
            As the court stated, \"Section 129 of the National Credit Act 34 of 2005 requires notice.\" \
            Under the NCA, delivery is mandatory.";
        let v_n = extract_into(nested_doc, &Options::default(), &mut scratch);
        let leg_spans: Vec<&str> = v_n.cites().iter().filter(|c| c.authority.is_legislation() && c.form == Form::Full).map(|c| c.span.slice(nested_doc)).collect();
        assert!(!leg_spans.contains(&"71 of 2008"), "statute nested inside quoted journal title leaked: {leg_spans:?}");
        assert_eq!(leg_spans.iter().filter(|&&s| s == "34 of 2005").count(), 2, "expected intro + quoted-prose statute only (not Eiselen title): {leg_spans:?}");
        let thrhr = v_n.cites().iter().find(|c| c.span.slice(nested_doc).contains("THRHR 389")).expect("THRHR journal");
        assert!(thrhr.full_span.slice(nested_doc).contains("S Eiselen"), "journal failed to attach full title across embedded statute: {:?}", thrhr.full_span.slice(nested_doc));

        // 1b. Singapore statute revised-edition parenthetical `(2020 Rev Ed)` must NOT swallow the statute.
        let sg_rev_doc = "The accused faced a charge under s 35(1) of the Road Traffic Act 1961 (2020 Rev Ed) (\"RTA\"). Under s 65B(1) of the RTA, disqualification applies.";
        let v_sgr = extract_into(sg_rev_doc, &Options::default(), &mut scratch);
        let rta_intro = v_sgr.cites().iter().find(|c| c.authority.is_legislation() && c.form == Form::Full && c.span.slice(sg_rev_doc).contains("Road Traffic Act 1961")).expect("SG Road Traffic Act 1961 dropped");
        let rta_ref = v_sgr.cites().iter().find(|c| c.form == Form::Reference && c.full_span.slice(sg_rev_doc).contains("RTA")).expect("RTA ref");
        assert_eq!(rta_ref.antecedent, Some(rta_intro.id), "RTA ref must resolve to Road Traffic Act 1961");

        // 2. Year-first registered journals with volume + `, p. <page>` keep distinct articles in separate clusters.
        let j_doc = "1. X. Groussot, 'Rock the KaZaA', 2008 CML Rev. 45, p. 1760.\n\
            2. J. Malmberg & T. Sigeman, 'Industrial actions', 2008 CML Rev. 45, p. 1130.\n\
            3. L. Azoulai, 'Social market economy', 2008 CML Rev. 45, p. 1335.\n";
        let v_j = extract_into(j_doc, &Options::default(), &mut scratch);
        let cmls: Vec<_> = v_j.cites().iter().filter(|c| c.authority == Authority::Journal).collect();
        assert_eq!(cmls.len(), 3, "expected 3 CML Rev. articles: {:?}", cmls.iter().map(|c| c.span.slice(j_doc)).collect::<Vec<_>>());
        assert!(cmls[0].span.slice(j_doc).contains("1760") && cmls[1].span.slice(j_doc).contains("1130") && cmls[2].span.slice(j_doc).contains("1335"),
            "journal spans dropped page numbers: {:?}", cmls.iter().map(|c| c.span.slice(j_doc)).collect::<Vec<_>>());
        assert_ne!(cmls[0].cluster_id, cmls[1].cluster_id, "distinct CML Rev. vol 45 articles merged");
        assert_ne!(cmls[1].cluster_id, cmls[2].cluster_id, "distinct CML Rev. vol 45 articles merged");

        // 3. `ibid`/`id` skips narrative prose with incidental digits and table captions, while keeping real uncited sources.
        let prose_doc = "Text.\n\n\
            1. Luis H. Francia, History of the Philippines (New York: Overlook Press, 2014). The Philippines had been a colony of Spain from 1565 to 1898. Id. at 45.\n\
            2. (100%)\n\nTable 9. Arguments against/in favor of remand.\n\
            3. Ibid.\n\
            4. S.A. de Vries et al. (eds.), The Protection of Fundamental Rights in the EU After Lisbon, 2013.\n\
            5. Ibid. at 12.\n";
        let v_p = extract_into(prose_doc, &Options::default(), &mut scratch);
        let p_cites = v_p.project_citations();
        let p_res = v_p.project_resolutions();
        let id_cite = p_cites.iter().find(|c| c.core().text == "Id.").expect("Id.");
        let id_res = p_res.iter().find(|r| r.index == id_cite.index).expect("Id. res");
        assert!(id_res.antecedent.is_some(), "Id. should skip narrative prose with years and resolve to Francia: {id_res:?}");
        let ibids: Vec<_> = p_cites.iter().filter(|c| c.core().text == "Ibid.").collect();
        assert_eq!(ibids.len(), 2);
        let table_ibid = p_res.iter().find(|r| r.index == ibids[0].index).expect("table ibid");
        assert!(table_ibid.antecedent.is_none() && table_ibid.target_part.is_none(), "Ibid. must not resolve to table caption: {table_ibid:?}");
        let book_ibid = p_res.iter().find(|r| r.index == ibids[1].index).expect("book ibid");
        assert!(book_ibid.antecedent.is_some() || book_ibid.target_part.is_some(), "Ibid. should still resolve to real uncited edited book: {book_ibid:?}");

        // 4. Collective `Acts 2001-2015` stays separate from singular `Act 2001`.
        let range_doc = "IN THE MATTER OF SECTION 47 OF TEACHING COUNCIL ACTS 2001-2015\n\n\
            1. This application is under s. 47 of the Teaching Council Act 2001 (as amended) (the \"2001 Act\").\n\
            2. Under s. 47(2) of the 2001 Act, the court may order suspension.";
        let v_rng = extract_into(range_doc, &Options::default(), &mut scratch);
        let singular = v_rng.cites().iter().find(|c| c.form == Form::Full && c.span.slice(range_doc) == "Teaching Council Act 2001").expect("singular 2001 Act");
        let collective = v_rng.cites().iter().find(|c| c.form == Form::Full && c.span.slice(range_doc).contains("2001-2015")).expect("collective 2001-2015 Acts");
        assert_ne!(singular.cluster_id, collective.cluster_id, "collective Acts 2001-2015 merged into singular Act 2001");
        let ref_2001 = v_rng.cites().iter().find(|c| c.form == Form::Reference && c.full_span.slice(range_doc).contains("47(2)")).expect("2001 Act ref");
        assert_eq!(ref_2001.antecedent, Some(singular.id), "the 2001 Act must resolve to singular Teaching Council Act 2001, not collective Acts 2001-2015");

        // 5. Footnote anchor titles must never overwrite a titled treaty/statute's own title.
        let anc_doc = "This paper examines the Information Technology Act, 2000.1\n\n1 United Nations Convention on the Rights of the Child, Preamble, opened for signature Nov. 20, 1989.\n";
        let v_anc = extract_into(anc_doc, &Options::default(), &mut scratch);
        let it_act = v_anc.cites().iter().find(|c| c.span.slice(anc_doc).contains("Information Technology Act")).expect("IT Act");
        let uncrc = v_anc.cites().iter().find(|c| c.span.slice(anc_doc).contains("Rights of the Child")).expect("UNCRC");
        assert_ne!(it_act.cluster_id, uncrc.cluster_id, "footnote anchor title merged UNCRC into IT Act 2000");

        // 6. `Id. & Data Privacy Act of 2012` must not swallow `Id.` into the statute title, and authored webpages mentioning a statute stay webpages.
        let web_doc = "1. Id. & Data Privacy Act of 2012, s. 12.\n2. National Privacy Commission, The Data Privacy Act of 2012, available at https://www.privacy.gov.ph/primer.\n";
        let v_web = extract_into(web_doc, &Options::default(), &mut scratch);
        assert!(v_web.cites().iter().any(|c| c.span.slice(web_doc) == "Data Privacy Act of 2012"), "statute swallowed Id. &: {:?}", v_web.cites().iter().map(|c| c.span.slice(web_doc)).collect::<Vec<_>>());
        assert!(v_web.cites().iter().any(|c| c.authority == Authority::Webpage && c.full_span.slice(web_doc).contains("National Privacy Commission")), "authored webpage was swallowed by nested statute");
    }

    #[test]
    fn hardening_cluster_fp_and_docket_supra_guards() {
        let mut scratch = Scratch::new();
        // 1. EU ECR section-prefixed pages, UK/Scottish/PC distinct court tiers, encyclopedia `C.J.`, and quoted case-comment titles stay separate.
        let cl_doc = "See Commission v France [1997] ECR I-6959 and Commission v France [1998] ECR I-6197. \
            Compare Southport Corp v Birkdale [1925] Ch. 794; [1926] A.C. 355 and Dingley v Strathclyde 1998 SC 548; 2000 SC (HL) 77. \
            See also (1953) 86 C.L.R. 570; (1954) A.C. 182; (1954) 88 C.L.R. 413. \
            In Wolf v. McGugin, 37 W. Va. 552, 16 S. E. 797, 5 C. J. 1036. \
            See Gosselin v. Quebec (Attorney General), 2002 SCC 84 and Jessie Givner, \u{201c}Child Poverty: Gosselin v. Quebec (Attorney General)\u{201d} (2005) 24 CFLQ 105.";
        let v_cl = extract_into(cl_doc, &Options::default(), &mut scratch);
        let cl = |needle: &str| v_cl.cites().iter().find(|c| c.span.slice(cl_doc) == needle).and_then(|c| c.cluster_id);
        assert_ne!(cl("[1997] ECR I-6959"), cl("[1998] ECR I-6197"), "distinct ECR I- pages merged");
        assert_ne!(cl("[1925] Ch. 794"), cl("[1926] A.C. 355"), "Ch. and A.C. merged");
        assert_ne!(cl("(1953) 86 C.L.R. 570"), cl("(1954) A.C. 182"), "1953 HCA CLR merged with 1954 PC AC");
        assert_eq!(cl("(1954) A.C. 182"), cl("(1954) 88 C.L.R. 413"), "same-year PC AC and CLR should merge");
        assert_ne!(cl("37 W. Va. 552"), cl("5 C. J. 1036"), "Corpus Juris encyclopedia merged into case");
        assert_ne!(cl("2002 SCC 84"), cl("(2005) 24 CFLQ 105"), "quoted case comment merged into SCC case");
        let sct_doc = "Compare Dingley v Strathclyde 1998 SC 548; 2000 SC (HL) 77.";
        let v_sct = extract_into(sct_doc, &Options { jurisdiction_priority: vec!["uk-sc".into()], ..Options::default() }, &mut scratch);
        let scl = |needle: &str| v_sct.cites().iter().find(|c| c.span.slice(sct_doc) == needle).and_then(|c| c.cluster_id);
        assert_ne!(scl("1998 SC 548"), scl("2000 SC (HL) 77"), "SC and SC (HL) merged");

        // 2. Transitive statute bridges: (Ireland) vs (UK), GN 279 vs GN 436, Evidence Act 1950 [Act 56] vs 1893, SO 2015 vs 2008.
        let leg_doc = "The European Communities Act 1972 applies alongside the European Communities Act, 1972 (Ireland) and the European Communities Act 1972 (UK). \
            Compare Local Customary Law Declaration Order of 1963, GN 279 of 1963 with Local Customary Law Declaration Order of 1963, GN 436 of 1963. \
            See Evidence Act 1950 [Act 56] and Evidence Act 1893. \
            Compare Protection of Public Participation Act, 2015, SO 2015 c 23 with Protection of Public Participation Act, 2008.";
        let v_leg = extract_into(leg_doc, &Options::default(), &mut scratch);
        let lcl = |needle: &str| v_leg.cites().iter().find(|c| c.span.slice(leg_doc) == needle).and_then(|c| c.cluster_id);
        assert_ne!(lcl("European Communities Act, 1972 (Ireland)"), lcl("European Communities Act 1972 (UK)"), "Ireland and UK ECA 1972 bridged");
        assert_ne!(lcl("GN 279 of 1963"), lcl("GN 436 of 1963"), "distinct GN numbers bridged via common title");
        assert_ne!(lcl("Act 56"), lcl("Evidence Act 1893"), "Evidence Act 1950 [Act 56] merged into Evidence Act 1893");
        assert_ne!(lcl("SO 2015 c 23"), lcl("Protection of Public Participation Act, 2008"), "2015 SO merged into 2008 Act");

        // 3. Non-citation FP guards: decimal local rule `LR 83.2`, `(Stock Code: 8050)`, `Attorney-at-Law, No.294/A`, `[2008] O.J. L136/3`, `AR.No. 20 of 2010`.
        let fp_doc = "Under LR 83.2 and L.R. 83.8, counsel (Stock Code: 8050), Attorney-at-Law, No.294/A, Kandy Road, noted AR.No. 20 of 2010 and [2008] O.J. L136/3.";
        let v_fp = extract_into(fp_doc, &Options::default(), &mut scratch);
        let fp_spans: Vec<&str> = v_fp.cites().iter().map(|c| c.span.slice(fp_doc)).collect();
        assert!(!fp_spans.iter().any(|s| s.contains("LR 83") || s.contains("L.R. 83") || s.contains("Stock Code") || s.contains("Law, No.294") || s.contains("AR.No.")), "non-citation FP leaked: {fp_spans:?}");
        assert!(!v_fp.cites().iter().any(|c| c.authority == Authority::Case && c.span.slice(fp_doc).contains("O.J.")), "EU Official Journal parsed as case reporter: {fp_spans:?}");

        // 4. EU docket + styled bare `supra` (`Case 58/88 Olbrechts v Commission, supra`) folds into one citation without spurious supra ref.
        let eu_sup = "In Case 58/88 Olbrechts v Commission [1989] ECR 2643, the Court ruled. See Case 58/88 Olbrechts v Commission, supra.";
        let v_eu = extract_into(eu_sup, &Options::default(), &mut scratch);
        assert!(!v_eu.cites().iter().any(|c| c.form == Form::Supra), "spurious bare supra emitted after docket+style: {:?}", v_eu.cites().iter().map(|c| (c.form, c.full_span.slice(eu_sup))).collect::<Vec<_>>());
        assert!(v_eu.cites().iter().any(|c| c.full_span.slice(eu_sup).contains("Case 58/88 Olbrechts v Commission, supra")), "docket+style+supra did not fold cleanly");

        // 5. Post-rebind parallel_distinct (`1998 SC 548` + `2000 SC (HL) 77` without uk-sc priority) & yearless foreign jur statute guard.
        let sct_def = "Compare Dingley v Strathclyde 1998 SC 548; 2000 SC (HL) 77.";
        let v_sdef = extract_into(sct_def, &Options::default(), &mut scratch);
        let sdcl = |needle: &str| v_sdef.cites().iter().find(|c| c.span.slice(sct_def) == needle).and_then(|c| c.cluster_id);
        assert_ne!(sdcl("1998 SC 548"), sdcl("2000 SC (HL) 77"), "default-priority SC and SC (HL) merged via rebind");
        let brunei_doc = "As per the Subordinate Courts Act of Brunei Darussalam, s. 7A applies. Compare the Subordinate Courts Act 1948.";
        let v_br = extract_into(brunei_doc, &Options::default(), &mut scratch);
        let bcl = |needle: &str| v_br.cites().iter().find(|c| c.span.slice(brunei_doc) == needle).and_then(|c| c.cluster_id);
        assert_ne!(bcl("Subordinate Courts Act of Brunei Darussalam"), bcl("Subordinate Courts Act 1948"), "yearless Brunei statute merged into 1948 Act");

        let hk_ord_doc = "Under s. 35 of the Merchant Shipping Act 1979, c. 39, liability is limited. \
            Her Majesty made the Merchant Shipping Act 1979 (Hong Kong) Order 1980 (S.I. 1980 No. 1514). \
            Section 35 of the Act still governs.";
        let v_hko = extract_into(hk_ord_doc, &Options::default(), &mut scratch);
        let act79 = v_hko.cites().iter().find(|c| c.form == Form::Full && c.authority == Authority::Statute).expect("1979 Act");
        let ord80 = v_hko.cites().iter().find(|c| c.form == Form::Full && c.full_span.slice(hk_ord_doc).contains("Order 1980")).expect("1980 Order");
        assert_eq!(ord80.authority, Authority::Regulation);
        assert_ne!(act79.cluster_id, ord80.cluster_id, "subordinate Order 1980 merged into parent Act 1979");
        let act_ref = v_hko.cites().iter().find(|c| c.form == Form::Reference && c.full_span.slice(hk_ord_doc).contains("the Act")).expect("the Act ref");
        assert_eq!(act_ref.antecedent, Some(act79.id), "Order 1980 polluted leg_noun_map['act']");

        // 6. Host-book `(hereinafter ...)` stays on host part (not stolen by chapter), host comma-year trims pinpoint,
        // and preceding `Ibid.` + trailing narrative prose does not hijack the following note's `Ibid.`.
        let host_doc = "Body.\n\n\
            1 See Dean Candelaria, \u{201c}Reviewing Powers,\u{201d} in SHIFTING PARADIGM: LEGAL EDUCATION 45 et seq. (2019) (hereinafter SHIFTING PARADIGM).\n\n\
            2 SHIFTING PARADIGM, supra note 1 at 54.\n\n\
            3 Id. at 55.\n\n\
            4 T. Kingreen, \u{2018}Fundamental Freedoms\u{2019}, in A. von Bogdandy & J. Bast (eds.), Principles of European Constitutional Law, 2010, p. 532.\n\n\
            5 M. Beringmeier, International Crimes Tribunal (2018), at 51.\n\n\
            6 Ibid., at 50, 51. A number of Committee officials were subsequently sentenced to jail for sedition: see interview with NGO Officer on 30 October 2020.\n\n\
            7 Ibid., at 52.\n";
        let v_host = extract_into(host_doc, &Options::default(), &mut scratch);
        let parts = v_host.source_parts();
        let host_part = parts.iter().position(|p| p.span.slice(host_doc).starts_with("SHIFTING PARADIGM")).expect("host part");
        let ch_part = parts.iter().position(|p| p.span.slice(host_doc).contains("Reviewing Powers")).expect("chapter part");
        assert!(parts[host_part].explicit_short.is_some(), "host part missed (hereinafter SHIFTING PARADIGM)");
        assert!(parts[ch_part].explicit_short.is_none(), "chapter part stole host explicit_short");
        let res_for = |c: &ResolvedCite| v_host.scratch.resolve_scratch.results[c.raw_index as usize];
        let sp_supra = v_host.cites().iter().find(|c| c.span.slice(host_doc) == "supra note 1").expect("SHIFTING PARADIGM supra");
        assert_eq!(res_for(sp_supra).target_part, Some(host_part as u32), "SHIFTING PARADIGM supra resolved to chapter instead of host");
        let id_55 = v_host.cites().iter().find(|c| c.full_span.slice(host_doc).contains("Id. at 55")).expect("Id. at 55");
        assert_eq!(res_for(id_55).target_part, Some(host_part as u32), "Id. at 55 should inherit host book");
        let bog_part = parts.iter().find(|p| p.span.slice(host_doc).starts_with("A. von Bogdandy")).expect("Bogdandy host part");
        assert_eq!(bog_part.span.slice(host_doc), "A. von Bogdandy & J. Bast (eds.), Principles of European Constitutional Law, 2010");
        let ibid_52 = v_host.cites().iter().find(|c| c.full_span.slice(host_doc).contains("Ibid., at 52")).expect("Ibid., at 52");
        assert!(!res_for(ibid_52).target_part.is_some_and(|pi| parts[pi as usize].span.slice(host_doc).contains("Committee officials")), "Ibid. hijacked by narrative prose");

        // 7. Parenthetical `dans <Host>, supra note N` inside French prose stays inside one prose part (no mid-paren chapter split).
        let fr_paren = "Texte.\n\n\
            1. Samantha Lamb, \u{00ab} Taking \u{00bb}, dans Harassment in the Workplace (2017).\n\n\
            2. Cela ne signifie pas toutefois que tout soit simple (Ruben R. Goulart, \u{00ab} Other \u{00bb}, dans Harassment, supra note 1).\n\n\
            3. Ibid., p. 12.\n";
        let v_fr = extract_into(fr_paren, &Options::default(), &mut scratch);
        let fr_parts = v_fr.source_parts();
        assert!(!fr_parts.iter().any(|p| p.span.slice(fr_paren).starts_with("Cela ne signifie") && !p.is_prose_only),
            "mid-paren split marked French prose opener as non-prose source: {:?}",
            fr_parts.iter().map(|p| (p.span.slice(fr_paren), p.is_prose_only, p.is_host_container)).collect::<Vec<_>>());

        // 8. Cap. in Safest, Cap vs Numbered separation, UnitKind::Heading demotion, book imprint split, and court-level separation.
        let cap_doc = "Under s. 117(1) of the Merchant Shipping Ordinance, Cap. 281, notice applies. \
            When one looks at the Merchant Shipping Ordinance 1953 (No. 14 of 1953), it differed. \
            Section 117(1) of the Merchant Shipping Ordinance still governs.";
        let safest_opts = Options { detection_tier: Tier::Safest, resolution_tier: Tier::Safest, ..Options::default() };
        let v_cap = extract_into(cap_doc, &safest_opts, &mut scratch);
        let cap281 = v_cap.cites().iter().find(|c| c.span.slice(cap_doc) == "Cap. 281").expect("Cap. 281 in Safest");
        let no14 = v_cap.cites().iter().find(|c| c.span.slice(cap_doc) == "No. 14 of 1953").expect("No. 14 of 1953");
        assert_ne!(cap281.cluster_id, no14.cluster_id, "Cap. 281 merged with numbered No. 14 of 1953");

        let cap_sep = "Compare Criminal Procedure Code (Chapter 7) with Criminal Procedure Code [Act 593], \
            Limitation Act (Cap 163, 1996 Rev Ed) with UK Limitation Act 1980, \
            Land Act 1965 with Land Act (Cap. 57:01), and Conveyancing Act 1881 with Conveyancing Acts 1881 to 1911.";
        let v_cs = extract_into(cap_sep, &Options::default(), &mut scratch);
        let cscl = |needle: &str| v_cs.cites().iter().find(|c| c.span.slice(cap_sep) == needle).and_then(|c| c.cluster_id);
        assert_ne!(cscl("Chapter 7"), cscl("Act 593"), "Cap. Chapter 7 merged with numbered Act 593");
        assert_ne!(cscl("Cap 163, 1996 Rev Ed"), cscl("UK Limitation Act 1980"), "SG Cap 163 merged with UK Limitation Act 1980");
        assert_eq!(cscl("Land Act 1965"), cscl("Cap. 57:01"), "same-jur Land Act 1965 should bridge to Land Act (Cap. 57:01)");
        assert_ne!(cscl("Conveyancing Act 1881"), cscl("Conveyancing Acts 1881 to 1911"), "singular Act 1881 merged with collective Acts 1881 to 1911");

        let art_hdr = "Section 129(1) of the National Credit Act 34 of 2005 and notice delivery\n\n\
            The implementation of the National Credit Act 34 of 2005 ('NCA') has been important. Section 129 of the NCA applies.";
        let hdr_end = art_hdr.find('\n').unwrap();
        let hdr_opts = Options { units: Some(vec![UnitRange { start: 0, end: hdr_end, kind: UnitKind::Heading }]), ..Options::default() };
        let v_ah = extract_into(art_hdr, &hdr_opts, &mut scratch);
        let nca_ref = v_ah.cites().iter().find(|c| c.form == Form::Reference && c.full_span.slice(art_hdr).contains("NCA")).expect("NCA ref");
        let nca_ant = v_ah.cites().iter().find(|c| Some(c.id) == nca_ref.antecedent).expect("NCA ant");
        assert!(nca_ant.span.start as usize > hdr_end, "NCA resolved to heading instead of body intro");

        let uk_note = "Body.\n\n29 Alan Greene, Permanent States of Emergency (Hart Publishing 2018) 113\u{2013}115. \
            The extreme end of this deference spectrum aligns with what B V Harris terms secondary justiciability.\n\n\
            30 Greene (n 29 above) 31.\n";
        let v_ukn = extract_into(uk_note, &Options::default(), &mut scratch);
        let greene_p = v_ukn.source_parts().iter().find(|p| p.span.slice(uk_note).starts_with("Alan Greene")).expect("Greene part");
        assert!(!greene_p.span.slice(uk_note).contains("B V Harris"), "book part swallowed trailing commentary prose: {:?}", greene_p.span.slice(uk_note));

        let tier_doc = "See Alpha v Beta [2012] 3 HKLRD 470 (CFI); [2013] 2 HKC 580 (CA).";
        let v_td = extract_into(tier_doc, &Options::default(), &mut scratch);
        let tcl = |needle: &str| v_td.cites().iter().find(|c| c.span.slice(tier_doc) == needle).and_then(|c| c.cluster_id);
        assert_ne!(tcl("[2012] 3 HKLRD 470"), tcl("[2013] 2 HKC 580"), "(CFI) and (CA) merged");

        // 9. Year-first generic code (`1939 Tax Code`) doesn't hijack bare `Tax Code`, and short/unbalanced `(citing ...)` parens split cleanly.
        let tax_doc = "Under the 1939 Tax Code, rules differed. Section 248(B) of the Tax Code applies today.";
        let v_tax = extract_into(tax_doc, &Options::default(), &mut scratch);
        let tc39 = v_tax.cites().iter().find(|c| c.full_span.slice(tax_doc).contains("1939 Tax Code")).expect("1939 Tax Code");
        let tc_ref = v_tax.cites().iter().find(|c| c.full_span.slice(tax_doc).contains("248")).expect("Tax Code ref");
        assert!(tc_ref.antecedent != Some(tc39.id) && tc_ref.cluster_id != tc39.cluster_id, "1939 Tax Code hijacked bare Tax Code");

        let cite_par = "Body.\n\n10. Id. at 195 (citing THOMAS MCINTYRE COOLEY, A TREATISE ON TORTS 29 (2d ed. 1888)).\n\n\
            11. COOLEY, supra note 10.\n\n\
            25. Pintor, supra note 24, at 42 (citing Reynato S. Puno, Privacy, Remarks (Mar. 12, 2008) (available at http://example.org/p.pdf (accessed May 5, 2019)).\n\n\
            26. Puno, supra note 25.\n";
        let v_cp = extract_into(cite_par, &Options::default(), &mut scratch);
        let cp_parts = v_cp.source_parts();
        assert!(cp_parts.iter().any(|p| p.span.slice(cite_par).starts_with("(citing THOMAS MCINTYRE COOLEY")), "Id. (citing COOLEY) did not split: {:?}", cp_parts.iter().map(|p| p.span.slice(cite_par)).collect::<Vec<_>>());
        assert!(cp_parts.iter().any(|p| p.span.slice(cite_par).starts_with("(citing Reynato S. Puno")), "unbalanced (citing Puno) did not split");

        // 10. Single-party case style after `Court of Appeal in`, `Conv.` journal separation,
        // Regulation vs primary Cap separation, and mid-sentence `(also published in ...)` split.
        let oakes = "As the Court of Appeal in Oakes [1986] 1 SCR 103 explained, proportionality applies.";
        let v_oa = extract_into(oakes, &Options::default(), &mut scratch);
        assert_eq!(v_oa.cites()[0].style.map(|s| s.slice(oakes)), Some("Oakes"), "single-party style after 'Court of Appeal in' lost");

        let conv = "Cf. Hammond v. Mitchell [1991] 1 W.L.R. 1127; [1992] Conv. 28 (Lawson).";
        let v_cv = extract_into(conv, &Options::default(), &mut scratch);
        let hamm = v_cv.cites().iter().find(|c| c.span.slice(conv) == "[1991] 1 W.L.R. 1127").expect("Hammond");
        let conv_c = v_cv.cites().iter().find(|c| c.span.slice(conv) == "[1992] Conv. 28").expect("Conv");
        assert_eq!(conv_c.authority, Authority::Journal, "Conv. should be Journal");
        assert_ne!(hamm.cluster_id, conv_c.cluster_id, "Conv. journal merged with case Hammond");

        let hk_reg = "Regulation 2 of the Import and Export (Strategic Commodities) Regulations under s 31 of the Import and Export Ordinance (Cap 60). \
            See Export (Strategic Commodities) Regulations, Volume 6, Cap. 60.";
        let v_hkr = extract_into(hk_reg, &Options::default(), &mut scratch);
        let ord = v_hkr.cites().iter().find(|c| c.span.slice(hk_reg) == "Cap 60").expect("Cap 60");
        let reg_c = v_hkr.cites().iter().find(|c| c.full_span.slice(hk_reg).contains("Export (Strategic Commodities) Regulations")).expect("Regulations");
        assert_ne!(ord.cluster_id, reg_c.cluster_id, "Regulation merged with primary Ordinance Cap 60");

        let mid_par = "Body.\n\n13. In Mr L v the Municipality of Hollola, Yearbook of Supreme Court of Finland, 1997 No 141 \
            (also published in Ramcharan (n 2 above) 260-262), the Supreme Court held that the state had an obligation.\n\n\
            14. Also see Mr L v the Municipality of Hollola (n 13 above).\n";
        let v_mp = extract_into(mid_par, &Options::default(), &mut scratch);
        let holl = v_mp.source_parts().iter().find(|p| p.span.slice(mid_par).contains("Hollola")).expect("Hollola part");
        assert!(!holl.span.slice(mid_par).contains("Ramcharan"), "mid-sentence (also published in ...) not split: {:?}", holl.span.slice(mid_par));

        // 11. `Supreme Court of Canada in Suresh, supra`, 3-letter author surname `Tan`, same-para pin owner override.
        let sup_in = "As the Supreme Court of Canada in Suresh, supra explained, the threshold applies.";
        let v_si = extract_into(sup_in, &Options::default(), &mut scratch);
        assert_eq!(v_si.cites()[0].style.map(|s| s.slice(sup_in)), Some("Suresh"), "supra style swallowed 'Supreme Court of Canada in'");

        let tan_doc = "Body.\n\n7 Tham Kai Yau v PP [1977] MLJ 174.\n\n\
            8 Alan Tan Khee Jin, \u{201c}Revisiting Section 300(c) Murder in Singapore\u{201d} [2005] 17 SAcLJ 693 at para 1.\n\n\
            9 Michael Hor, \u{201c}Managing Mens Rea\u{201d} [2006] 18 SAcLJ 314.\n\n\
            10 Tan, supra note 8 at para 43.\n";
        let v_tan = extract_into(tan_doc, &safest_opts, &mut scratch);
        let tan_src = v_tan.cites().iter().find(|c| c.span.slice(tan_doc) == "[2005] 17 SAcLJ 693").expect("SAcLJ");
        let tan_ref = v_tan.cites().iter().find(|c| c.span.slice(tan_doc) == "supra note 8").expect("Tan supra");
        assert_eq!(tan_src.authority, Authority::Journal);
        assert_eq!(tan_ref.antecedent, Some(tan_src.id), "3-letter surname Tan failed to resolve to Journal with para pinpoint");

        let sct_doc = "[16] The defender relied on section 171 of the Companies Act 2006 (\u{201c}the Act\u{201d}).\n\n\
            [30] I was referred to section 11(1) of the Prescription and Limitation (Scotland) Act 1973. No averments prove a case under section 11(3) of the Act.";
        let v_sct = extract_into(sct_doc, &safest_opts, &mut scratch);
        let act73 = v_sct.cites().iter().find(|c| c.span.slice(sct_doc).contains("1973")).expect("1973 Act");
        let act_ref = v_sct.cites().iter().rfind(|c| c.full_span.slice(sct_doc).contains("11(3)")).expect("s 11(3) of the Act");
        assert_eq!(act_ref.antecedent, Some(act73.id), "same-para section 11(3) of the Act bound to Companies Act 2006 instead of 1973 Act");

        // 12. Transitive Cap vs Numbered, Amendment of the Constitution, `. See https://...`, and anti-overfit generalization guards.
        let trans_doc = "Compare Criminal Procedure Code (Chapter 7), Criminal Procedure Code [Act 593], and Criminal Procedure Code. \
            Also compare Indian Patents Act 1970, Patents Act of 1970, and Patents Act (Chapter 49:02).";
        let v_tr = extract_into(trans_doc, &Options::default(), &mut scratch);
        let trcl = |needle: &str| v_tr.cites().iter().find(|c| c.span.slice(trans_doc) == needle).and_then(|c| c.cluster_id);
        assert_ne!(trcl("Chapter 7"), trcl("Act 593"), "transitive merge between Chapter 7 and Act 593");
        assert_ne!(trcl("Indian Patents Act 1970"), trcl("Chapter 49:02"), "transitive merge between Indian Patents Act 1970 and Chapter 49:02");

        let amend_doc = "Under the Constitution of Ireland, rights apply. The Thirteenth Amendment of the Irish Constitution modified Article 40.3.3. \
            Article 40.3.3 of the Constitution still governs.";
        let v_am = extract_into(amend_doc, &safest_opts, &mut scratch);
        let con_ie = v_am.cites().iter().find(|c| c.span.slice(amend_doc) == "Constitution of Ireland").expect("Constitution of Ireland");
        let con_ref = v_am.cites().iter().rfind(|c| c.full_span.slice(amend_doc).contains("Article 40.3.3 of the Constitution")).expect("Art 40.3.3 ref");
        assert_eq!(con_ref.antecedent, Some(con_ie.id), "Amendment of the Irish Constitution stole bare Constitution");

        let url_sep = "Body.\n\n116 See A Page \u{2018}The judicial review caseload\u{2019} (2015) 4 The Juridical Review 337. \
            See https://www.gov.scot/publications/civil-justice-statistics-scotland-2016-17/pages/40/.\n";
        let v_us = extract_into(url_sep, &Options::default(), &mut scratch);
        let jr = v_us.cites().iter().find(|c| c.span.slice(url_sep).contains("Juridical Review")).expect("JR");
        assert!(!jr.full_span.slice(url_sep).contains("https://"), ". See https:// absorbed into journal cite: {:?}", jr.full_span.slice(url_sep));

        // 13. Anti-overfitting generalization guards (unseen titles & real-world legal prose).
        let icj = "Under Article 38 of the Statute of the International Court of Justice, custom applies. See Municipal By-Law 2020.";
        let v_icj = extract_into(icj, &Options::default(), &mut scratch);
        assert!(v_icj.cites().iter().any(|c| c.span.slice(icj) == "Statute of the International Court of Justice"), "ICJ Statute truncated at Justice");
        assert!(v_icj.cites().iter().any(|c| c.span.slice(icj) == "Municipal By-Law 2020"), "Municipal By-Law 2020 rejected on hyphen");

        let repl = "The old rule was replaced by the Companies Act 2006. Section 171 of the Companies Act applies.";
        let v_rep = extract_into(repl, &safest_opts, &mut scratch);
        let ca06 = v_rep.cites().iter().find(|c| c.span.slice(repl) == "Companies Act 2006").expect("Companies Act 2006");
        let ca_ref = v_rep.cites().iter().rfind(|c| c.full_span.slice(repl).contains("Section 171")).expect("s 171 ref");
        assert_eq!(ca_ref.antecedent, Some(ca06.id), "'replaced by' broke indexing of current governing Act");

        let hra_url = "In this case, the Human Rights Act 1998, available at https://www.legislation.gov.uk/ukpga/1998/42, governs.";
        let v_hra = extract_into(hra_url, &Options::default(), &mut scratch);
        assert!(v_hra.cites().iter().any(|c| c.span.slice(hra_url) == "Human Rights Act 1998" && c.full_span.slice(hra_url).contains("https://")), "prose clause blocked statute URL attachment");

        assert_eq!(crate::v2::identity::explicit_title_jur("Indian Mineral Leasing Act"), None);
        assert_eq!(crate::v2::identity::explicit_title_jur("Indian Constitution"), Some("in"));
        assert_eq!(crate::v2::identity::explicit_title_jur("Indian Penal Code"), Some("in"));
        assert_eq!(crate::v2::identity::explicit_title_jur("North American Free Trade Agreement"), None);
        let ld = "As noted by Lord Denning in Donoghue (n 5 above), duty applies.";
        let v_ld = extract_into(ld, &Options::default(), &mut scratch);
        assert_eq!(v_ld.cites()[0].style.map(|s| s.slice(ld)), Some("Donoghue"), "supra style swallowed 'Lord Denning in'");

        // EU Advocate General Opinion splits cleanly from its host CJEU case in footnote parts.
        let ag_doc = "Body.\n\n\
            1 Opinion of AG Trstenjak of 14 April 2010 in Case C-271/08, Commission v Germany, Judgment of 15 July 2010, Para. 183.\n\n\
            2 See Opinion of AG Trstenjak, supra note 1, Para. 185.\n\n\
            3 Ibid., Para. 189.\n";
        let v_ag = extract_into(ag_doc, &safest_opts, &mut scratch);
        let ag_res = v_ag.project_resolutions();
        let ag_cites = v_ag.project_citations();
        let sup_ag = ag_cites.iter().find(|c| c.core().text.contains("supra note 1")).expect("AG supra");
        let sup_r = ag_res.iter().find(|r| r.index == sup_ag.index).expect("AG supra res");
        let tp_idx = sup_r.target_part.expect("AG supra target_part");
        let tp_txt = v_ag.source_parts()[tp_idx].span.slice(ag_doc);
        assert_eq!(tp_txt, "Opinion of AG Trstenjak of 14 April 2010", "AG Opinion part leaked host case: {tp_txt:?}");

        // Semicolon-separated docket string cites must never bridge across distinct cases (`[2003] ECR I-5659; Case C-341/05` or `Case 8/74; Case 120/78`).
        let eu_str = "See Case C-112/00, Schmidberger, [2003] ECR I-5659; Case C-341/05, Laval, [2007] ECR I-11767; Case 8/74, Dassonville; Case 120/78, Cassis de Dijon.";
        let v_es = extract_into(eu_str, &Options::default(), &mut scratch);
        let es_cl = |needle: &str| v_es.cites().iter().find(|c| c.span.slice(eu_str) == needle).and_then(|c| c.cluster_id);
        assert_ne!(es_cl("[2003] ECR I-5659"), es_cl("Case C-341/05"), "semicolon bridged ECR reporter into next EU docket");
        assert_ne!(es_cl("Case 8/74"), es_cl("Case 120/78"), "3-char EU dockets merged");

        // Cross-country reporter abbreviations (e.g. `S.C.R.` CA/IN) must NOT be dropped in `Safest` when `remove_ambiguous` is false.
        let scr_doc = "In United States v. Burns, [2001] 1 S.C.R. 283, the Court ruled. See Burns, supra, at para. 65. \
            Also note Sinopharm Tech Holdings Limited (Stock Code 8156) and Article 214 of the Revised Treaty of Chaguaramas from the High Court of Belize.";
        let v_scr = extract_into(scr_doc, &safest_opts, &mut scratch);
        let burns = v_scr.cites().iter().find(|c| c.span.slice(scr_doc) == "[2001] 1 S.C.R. 283").expect("S.C.R. dropped in Safest");
        let burns_sup = v_scr.cites().iter().find(|c| c.form == Form::Supra).expect("Burns supra");
        assert_eq!(burns_sup.antecedent, Some(burns.id), "Burns supra did not resolve to S.C.R.");
        assert!(!v_scr.cites().iter().any(|c| c.span.slice(scr_doc).contains("Stock Code")), "Stock Code leaked past titled_leg_exclude");
        assert!(v_scr.cites().iter().any(|c| c.span.slice(scr_doc) == "Revised Treaty of Chaguaramas"), "treaty swallowed 'from the High Court of Belize'");

        // Formal EU/UN/Charter legislation must survive `Safest` (single source of truth in `Tier::allows_form_reason`).
        let eu_leg = "Under Directive (EU) 2017/541; [2008] OJ C 115/47; [2012] OJ C326/391; and Part I of the Constitution Act, 1982, being Schedule B to the Canada Act 1982 (UK), 1982, c 11, rights apply.";
        let v_eul = extract_into(eu_leg, &safest_opts, &mut scratch);
        let eul_spans: Vec<&str> = v_eul.cites().iter().map(|c| c.span.slice(eu_leg)).collect();
        assert!(eul_spans.iter().any(|s| s.contains("2017/541")), "EU Directive dropped in Safest: {eul_spans:?}");
        assert!(eul_spans.iter().any(|s| s.contains("OJ C 115/47")), "EU OJ dropped in Safest: {eul_spans:?}");
        assert!(eul_spans.iter().any(|s| s.contains("OJ C326/391")), "Glued EU OJ dropped in Safest: {eul_spans:?}");
        assert!(eul_spans.iter().any(|s| s.contains("Canada Act 1982") || s.contains("Constitution Act, 1982")), "Charter dropped in Safest: {eul_spans:?}");

        // Plain-text opening article title demotion (without explicit Options::units).
        let art_doc = "ISSN 1234-5678\n\nReforming Enforcement under the Data Protection Act 2018\n\nJane Doe\n\nAbstract\n\nThis paper examines the Data Protection Act 2018 (DPA). Under section 12 of the DPA, duties apply.";
        let v_art = extract_into(art_doc, &Options::default(), &mut scratch);
        let body_dpa = v_art.cites().iter().filter(|c| c.form == Form::Full && c.span.slice(art_doc) == "Data Protection Act 2018").nth(1).expect("body DPA");
        let dpa_ref = v_art.cites().iter().find(|c| c.form == Form::Reference && c.full_span.slice(art_doc).contains("DPA")).expect("DPA ref");
        assert_eq!(dpa_ref.antecedent, Some(body_dpa.id), "plain-text opening article title stole canonical head from body intro");

        // ECLI vs foreign Neutral court, distinct ECLI opinions sharing a docket, ChapterSeries year mismatch, and date/comma-pinpoint reporters.
        let t22_doc = "In Schrems v Data Protection Commissioner [2014] IEHC 310, the Irish court referred the question. \
            The CJEU ruled in Maximillian Schrems v Data Protection Commissioner, Case C-362/14, ECLI:EU:C:2015:650. \
            See also Judgment in Case C-209/22, EU:C:2023:634 and Opinion in Case C-209/22, EU:C:2023:249. \
            Under the Patents Act of 1883 and the Patent Act, R.S.C. 1970, c. P-4, rules differed. \
            See Jovellanos v. Dimalanta, L-11736-37, Jan. 30, 1959 105 Phil. 1250; 29 L. Ed. 746,116 U.S. 616; 509 U.S. 155,164.";
        let v22 = extract_into(t22_doc, &Options::default(), &mut scratch);
        let cl22 = |needle: &str| v22.cites().iter().find(|c| c.span.slice(t22_doc).contains(needle)).and_then(|c| c.cluster_id);
        assert_ne!(cl22("[2014] IEHC 310"), cl22("ECLI:EU:C:2015:650"), "Irish IEHC neutral merged with CJEU ECLI");
        assert_ne!(cl22("EU:C:2023:634"), cl22("EU:C:2023:249"), "distinct ECLIs merged via shared docket");
        assert_ne!(cl22("Patents Act of 1883"), cl22("R.S.C. 1970"), "1883 UK Patents Act merged with R.S.C. 1970 Patent Act");
        assert!(v22.cites().iter().any(|c| c.span.slice(t22_doc) == "105 Phil. 1250"), "date year stole 105 Phil. 1250");
        assert!(v22.cites().iter().any(|c| c.span.slice(t22_doc) == "116 U.S. 616"), "tight comma blocked 116 U.S. 616");
        assert!(v22.cites().iter().any(|c| c.span.slice(t22_doc).starts_with("509 U.S. 155")), "tight pinpoint comma rejected 509 U.S. 155,164");

        // Standalone-line endnote numbers (`1\n...\n2\nIbid.`), bilingual Malay Akta competing with English Act, and clause-jur clash window.
        let alone_doc = "Footnotes:\n1\nSmith v. Jones, 100 U.S. 50 (1879).\n2\nIbid., at 55.\n3\nIbid., at 60.\n4\nBrown v. Green, 200 U.S. 10 (1906).\n5\nIbid., at 15.";
        let v_al = extract_into(alone_doc, &Options::default(), &mut scratch);
        let smith = v_al.cites().iter().find(|c| c.span.slice(alone_doc) == "100 U.S. 50").expect("Smith");
        let brown = v_al.cites().iter().find(|c| c.span.slice(alone_doc) == "200 U.S. 10").expect("Brown");
        let ibs: Vec<_> = v_al.cites().iter().filter(|c| c.form == Form::Ibid).collect();
        assert_eq!(ibs.len(), 3);
        assert_eq!(ibs[0].antecedent, Some(smith.id), "note 2 Ibid did not resolve to note 1");
        assert_eq!(ibs[1].antecedent, Some(smith.id), "note 3 Ibid did not resolve to note 1");
        assert_eq!(ibs[2].antecedent, Some(brown.id), "note 5 Ibid did not resolve to note 4");

        // Numbered body paragraphs (`1\nProse ... Id.`) must NOT trigger standalone-line footnote mode.
        let para_doc = "1\nDefendant appeals from a judgment in White v. White Rose Food, 237 F.3d 174 (2d Cir. 2001). The court held against him. Id. at 180.\n2\nOn remand, the court reaffirmed the same rule under White v. White Rose Food, 237 F.3d 174 (2d Cir. 2001). It explained why. Id. at 182.";
        let v_p = extract_into(para_doc, &Options::default(), &mut scratch);
        let white = v_p.cites().iter().find(|c| c.span.slice(para_doc) == "237 F.3d 174").expect("White");
        for ib in v_p.cites().iter().filter(|c| c.form == Form::Ibid) {
            assert_eq!(ib.antecedent, Some(white.id), "numbered body paragraph triggered NoteStyle::Alone");
        }

        let bd_doc = "In Bangladesh, the right of equality before the law is guaranteed in Article 27 of the Constitution, unlike the Indian Constitution.";
        let v_bd = extract_into(bd_doc, &Options::default(), &mut scratch);
        assert!(v_bd.cites().iter().find(|c| c.form == Form::Reference && c.span.slice(bd_doc) == "Constitution").is_none_or(|c| c.antecedent.is_none()), "Bangladesh clause Constitution resolved to Indian Constitution");
    }

    #[test]
    fn structural_bare_provision_and_docket_guards() {
        let mut scratch = Scratch::new();
        let pad = "The court reviewed the record carefully. ".repeat(80); // > 3 KB past last statute
        let doc = format!(
            "Under the Copyright Act 1994 and the High Court Rules 2016, we apply \"s. 13\" and sub-s. (5) of that section. \
             See also Copyright Act 1994: ss. 207(2). Under Rule 8 of the rules, leave is required. \
             Appellant's 2011 filing discussed section 2 (above). \
             {pad}Finally, s. 51 governs here. Moreover, Section 73(2) applies, while section 4 of this paper is unrelated. \
             In BA. No. 1 of 2019 and CRAN 5 of 2016, the Public Officers (Protection) Act 32 was noted."
        );
        let v = extract_into(&doc, &Options::default(), &mut scratch);
        let spans: Vec<&str> = v.cites().iter().map(|c| c.full_span.slice(&doc)).collect();
        assert!(spans.iter().any(|s| *s == "s. 13"), "opening-quote bare provision missed: {spans:?}");
        assert!(spans.iter().any(|s| *s == "sub-s. (5)"), "anaphoric 'of that section' vetoed: {spans:?}");
        assert!(spans.iter().any(|s| *s == "ss. 207(2)"), "colon-adjacent bare provision missed: {spans:?}");
        assert!(spans.iter().any(|s| s.contains("Rule 8 of the rules")), "lowercase 'of the rules' missed: {spans:?}");
        assert!(spans.iter().any(|s| *s == "s. 51"), "unambiguous far 's. 51' dropped: {spans:?}");
        assert!(spans.iter().any(|s| *s == "Section 73(2)"), "unambiguous far 'Section 73(2)' dropped: {spans:?}");
        assert!(!spans.iter().any(|s| *s == "s 2011" || *s == "section 2" || *s == "section 4"), "possessive/internal bare provision leaked: {spans:?}");
        assert!(!v.cites().iter().any(|c| matches!(c.span.slice(&doc), "No. 1 of 2019" | "5 of 2016" | "Act 32")), "docket caption or post-paren bare Act leaked: {spans:?}");
    }

    #[test]
    fn core_cl_precision_and_transitive_cluster_guards() {
        let mut scratch = Scratch::new();
        let fp_doc = "CHAPTER 16: COSTS 29\n\nScope 29\n\nScale costs 29\n\n\
            Send to 943 W. 6 th Ave., Anchorage. CASE NO. 05 C 3198 Plaintiff. \
            See (see for discussion, Marks, 2022, Chap. 8). \
            See EU Law. Text, cases, and materials, 2011, Ch. 11 'Human Rights', p. 396. \
            Draft with 2012 No. 1 overall pick Carlos Correa. \
            See Arbitral Award of ICC Court of Arbitration - Paris No. 7585 of 1992 and SCH Award No. 4366 of 15 June 1994. \
            See DMRC v. DAMEPL, SCC Times, May 6, 2024; (2005) 24 CFLQ 105; (1988) 51 M.L.R 54; [1995] 2 M.L.J. xxix; \
            12 LRC CP14-1999; 149 COM(2012) 130 final; 1 A 2013; 4 B s 5; 1984 Hl 19(15)(HH); \
            2012, C.A.M. 09.08; AR72(E) (AC, 31 May 2004); REPORT ON THE GENDER EQUALITY ACT 10 (Feb. 23, 2011); \
            CRC 19/2630; 1993, Cm 2170; (45 of 2009) [2009] MWSC 16; 48 Smith (1988) 104; \
            Docket 5775\n\nL.R. 7; 21 AP, 1999; 62  Ch 11; (2022), C55-C; Sessional Paper No. 12 of 1866.";
        let v_fp = extract_into(fp_doc, &Options { detection_tier: Tier::Safest, resolution_tier: Tier::Safest, ..Options::default() }, &mut scratch);
        let core_cl: Vec<&str> = v_fp.cites().iter()
            .filter(|c| (c.authority == Authority::Case || c.authority.is_legislation())
                && matches!(c.format, Some(Format::Neutral | Format::Reporter | Format::CanLii | Format::StatuteVolume | Format::RegulationSeries | Format::Code)))
            .map(|c| c.full_span.slice(fp_doc))
            .filter(|s| *s != "[2009] MWSC 16")
            .collect();
        assert!(core_cl.is_empty(), "expected zero CoreCL false positives, got: {core_cl:?}");

        // Transitive clustering must not merge distinct C.A. and H.L. decisions of the same case,
        // and pinpoint page proximity should resolve `Wilts United Dairies at p. 885` to the C.A. report (p. 884).
        let wilts = "104 See Attorney-General v Wilts United Dairies (1922) 91 LJ KB 897 (38 TLR 781).\n\n\
            105 Attorney-General v. Wilts United Dairies Limited (1921) 37 T.L.R. 884 (C.A.); \
            (1922) 38 T.L.R. 781 (H.L.) (\"Wilts United Dairies\").\n\n\
            106 Wilts United Dairies at p. 885.";
        let v_w = extract_into(wilts, &Options { detection_tier: Tier::Safest, resolution_tier: Tier::Safest, ..Options::default() }, &mut scratch);
        let ca = v_w.cites().iter().find(|c| c.span.slice(wilts) == "(1921) 37 T.L.R. 884").expect("CA");
        let hl = v_w.cites().iter().find(|c| c.span.slice(wilts) == "(1922) 38 T.L.R. 781").expect("HL");
        let rf = v_w.cites().iter().find(|c| c.form == Form::Reference && c.full_span.slice(wilts).contains("885")).expect("ref");
        assert_ne!(ca.cluster_id, hl.cluster_id, "distinct CA and HL decisions falsely merged");
        assert_eq!(rf.antecedent, Some(ca.id), "at p. 885 should resolve to 37 T.L.R. 884 (CA), not 38 T.L.R. 781 (HL)");
    }

    #[test]
    fn universal_detcore_and_pass1_resolution_guards() {
        let mut scratch = Scratch::new();
        let safest = Options { detection_tier: Tier::Safest, resolution_tier: Tier::Safest, ..Options::default() };

        // 1. Treaties, journals, short-code/docket/footnote collisions, and commentary titles must not emit CoreCL Case/Statute FPs.
        let det_doc = "Geneva Convention on the Territorial Sea, 516 U.N.T.S. 205; (1958) A.J.I.L. 834; (1958) 52 A.J.I.L. 842. \
            European Convention on Human Rights, 213 UNTS 221(1950). See Rio Declaration, 31 ILM 874 (1992). \
            Reported in (1981) 55 A.L.J. 175. See DJ Solove ‘Conceptualising privacy’ (2002) 90 CLR 1088. \
            See Howard Kislowicz, “Loyola High School v Attorney General of Quebec: On Non-Triviality” (2015) 71:13 SCLR 331. \
            See J. Irvine, “Annotation to Sevidal v. Chopra” (1987), 41 C.C.L.T. 181. \
            See Appellate courts parts 1, 2 and 3 2015 SLT (news) 125, 130. \
            See UN ICCPR 1966, ECHR 1953, AMCHR 1969. \
            47 SO 34 – Public Bills.\n\n29 O 20 r 5(2) read with r 5(5).\n\n4 D 3.10\n\n(vol 10 P 355)\n\n\
            Section 135 Will 244. C.B.R. 1881. R.A.C. 868. [2009] C 286 E/07. \
            58th Parliament, Alert Digest, No 9 of 2018. Gazette No. 9 of 2024. \
            Media Right Monitor, November 2000 No 5(11). NZ Gazette 27/1/1972 No.6 Page 159. \
            (Fredman, 2008, ch. 1; Nussbaum, 1999, ch. 2). Agenda 21 en son chapitre 11. \
            Re Boulekone (90 of 1986). Masangano v Attorney General ((15 of 2007)) [2009] MWHC 31. \
            (Delport Henochsberg on the Companies Act 71 of 2008 Service issue 34 (2024)). \
            Government's Proposals on Uniform Law of Marriage, Government Paper No. 1 of 1969. \
            Cabinet Paper (12 November 2013) CAB 100/2002/1 at [18].";
        let v_det = extract_into(det_doc, &safest, &mut scratch);
        let core_fps: Vec<&str> = v_det.cites().iter()
            .filter(|c| (c.authority == Authority::Case || c.authority.is_legislation())
                && matches!(c.format, Some(Format::Neutral | Format::Reporter | Format::CanLii | Format::StatuteVolume | Format::RegulationSeries | Format::Code)))
            .map(|c| c.full_span.slice(det_doc))
            .filter(|s| !s.contains("[2009] MWHC 31"))
            .collect();
        assert!(core_fps.is_empty(), "expected zero DetCore FPs, got: {core_fps:?}");

        // 2. Sri Lanka SC.FR. dockets & Philippine C.A. court dockets / Off. Gaz.
        let lk_doc = "Respondents in SC.FR. No. 925/2009 and S.C F.R. 206/2008, SC Minutes.";
        let v_lk = extract_into(lk_doc, &Options { jurisdiction_priority: vec!["lk".into()], ..safest.clone() }, &mut scratch);
        assert!(!v_lk.cites().iter().any(|c| c.format == Some(Format::RegulationSeries)), "LK FR docket parsed as RegulationSeries");
        let ph_doc = "People v. Garcia, C.A. No. 8156, Sept. 29, 1941. (Administrative Order No. 19, 22 Off. Gaz., 821.)";
        let v_ph = extract_into(ph_doc, &Options { jurisdiction_priority: vec!["ph".into()], ..safest.clone() }, &mut scratch);
        assert!(!v_ph.cites().iter().any(|c| c.span.slice(ph_doc).contains("C.A. No. 8156")), "PH C.A. docket parsed as statute");
        assert!(!v_ph.cites().iter().any(|c| c.format == Some(Format::Reporter) && c.span.slice(ph_doc).contains("Off. Gaz.")), "PH Off. Gaz. parsed as US Patent Case");

        // 3. Pass-1 resolution guards: judicial post-nominals, preceded-by-v, co-authored treatise,
        //    statute parenthetical `(para N)`, `Ibid, fn N` redirect, and `(Cap. N, Declaration K)` separation.
        let p1_doc = "The Court (Scott C.J.M., Philp J.A. and Twaddle J.A.) heard the appeal. \
            See Renton and Brown paragraphs 9-52 and 9-53 on procedure. \
            The Labour Relations Act 66 of 1995 (the LRA) applied; workers satisfied the requirements of the LRA (para 15). \
            See Brown v HMA 1992 SCCR 59. See Association of Victims v Cameroon (2009) AHRLR 47. \
            See Declaration under Sect. 5 (Cap. 264, Declaration 1) (24 September 1993) and \
            Reciprocal Enforcement of Commonwealth Judgments Act Cap. 264 (RECJA). Awards enforced under RECJA.\n\n\
            2 Case A [2009] CCJ 4 (OJ); Case B [2009] CCJ 1 (OJ).\n\n\
            3 [2013] CCJ 3 (OJ).\n\n\
            4 Ibid, fn 2.\n\n\
            10 IHRDA on behalf of TFA v. Cameroon, para. 71.\n\n\
            11 Scott v. St. Boniface General Hospital (2002), 165 Man. R. (2d) 181.";
        let v_p1 = extract_into(p1_doc, &safest, &mut scratch);
        assert!(!v_p1.cites().iter().any(|c| c.full_span.slice(p1_doc).contains("Scott C.J")), "Scott C.J.M. matched as CaseName");
        assert!(!v_p1.cites().iter().any(|c| c.full_span.slice(p1_doc).contains("Brown paragraphs")), "Renton and Brown matched as CaseName");
        assert!(!v_p1.cites().iter().any(|c| c.full_span.slice(p1_doc).contains("Cameroon, para.")), "v. Cameroon matched as CaseName");
        assert!(!v_p1.cites().iter().any(|c| c.full_span.slice(p1_doc).contains("LRA (para 15)")), "LRA swallowed parenthetical case para");
        let ibid4 = v_p1.cites().iter().find(|c| c.full_span.slice(p1_doc).contains("Ibid, fn 2")).expect("Ibid, fn 2");
        assert_eq!(ibid4.antecedent, None, "ambiguous `Ibid, fn 2` must not fall back to fn 3");
        let cap_decl = v_p1.cites().iter().find(|c| c.span.slice(p1_doc).contains("Declaration 1")).expect("Cap 264 Decl 1");
        let cap_act = v_p1.cites().iter().find(|c| c.full_span.slice(p1_doc).contains("RECJA")).expect("RECJA Act");
        assert_ne!(cap_decl.cluster_id, cap_act.cluster_id, "subsidiary Cap. 264 Declaration merged with parent Act");
    }
}
