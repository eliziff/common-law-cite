//! Cut B unified zero-allocation linking & resolution engine + public v2 consumer API.

pub mod cluster;
pub mod norm;
pub mod parts;
pub mod ref_pass;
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
            if rc.full_span.end as usize > c.full_span.end { c.full_span = mk_span(rc.full_span); }
            if c.style.is_none() { c.style = m.inherited_style.map(mk_span); }
            if let Some(ich) = m.inherited_chapter { c.fields.chapter = Some(crate::key::chapter_number(ich.slice(self.text)).to_owned()); }
            c.fields.anchor_title = m.anchor_title.map(mk_span); c.fields.anchor_mention = m.anchor_mention.map(mk_span);
            if c.explicit_short_name.is_none() { c.explicit_short_name = m.inherited_short.map(|s| s.slice(self.text).to_owned()); }
            if c.authority == Authority::Case && c.parties.is_none() { c.parties = c.style.as_ref().and_then(|st| crate::v2::identity::extract_parties(&st.text)); }
            if c.short_name.is_none() { c.short_name = c.style.as_ref().map(|st| st.text.clone()); }
            c.antecedent = rc.antecedent.map(|id| id.0 as usize);
            c.history.extend(self.scratch.ref_scratch.history.iter().filter(|e| e.from as usize == ri).map(|edge| History {
                relation: history_kind_label(edge.kind, edge.span.slice(self.text)).to_owned(), span: mk_span(edge.span), target: map_out(edge.to),
            }));
            out.push(c);
        }
        if self.eyecite_compat { crate::apply_eyecite_compat(&mut out, self.text); }
        out
    }

    pub fn project_resolutions(&self) -> Vec<Resolution> {
        self.scratch.resolved.iter().filter(|rc| rc.form != Form::Full).map(|rc| {
            let slot = self.scratch.resolve_scratch.results[rc.raw_index as usize];
            let url = slot.target_part.or(slot.source_part).and_then(|pi| self.scratch.parts.get(pi as usize)?.url_span).map(|u| u.slice(self.text).to_owned());
            Resolution { index: rc.id.0 as usize, antecedent: rc.antecedent.map(|id| id.0 as usize), url, source_part: slot.source_part.map(|p| p as usize), target_part: slot.target_part.map(|p| p as usize), reason: slot.reason }
        }).collect()
    }

    /// Materialize public `authorities` clusters (`Vec<Vec<usize>>`).
    pub fn project_authorities(&self) -> Vec<Vec<usize>> {
        let (mut by_cluster, mut order, mut has_child): (crate::fx::FxMap<u32, Vec<usize>>, Vec<u32>, crate::fx::FxSet<u32>) = Default::default();
        for rc in &self.scratch.resolved { if rc.cluster_id.is_none() { if let Some(ant) = rc.antecedent { has_child.insert(ant.0); } } }
        for rc in &self.scratch.resolved {
            let slot = self.scratch.resolve_scratch.results[rc.raw_index as usize];
            let gk = rc.cluster_id.map(|c| c.0).or_else(|| rc.antecedent.map(|a| 0x8000_0000 | a.0)).or_else(|| slot.target_part.map(|tp| 0x4000_0000 | tp)).or_else(|| has_child.contains(&rc.id.0).then_some(0x8000_0000 | rc.id.0));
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

fn history_kind_label(_kind: SignalKind, raw: &str) -> &'static str {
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
        scan.recycle(&mut scratch.scan_bufs);
    });
    ResolvedView { text, scratch, eyecite_compat }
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

fn tag_initial_meta(opts: &Options, notes: &[NoteRange], units: &[UnitRange], quote_map: &norm::QuoteMap, cites: &[ParsedCite], meta: &mut [CiteMeta]) {
    let check_book = matches!(opts.detection_tier, Tier::Safest | Tier::Safe);
    for (c, m) in cites.iter().zip(meta.iter_mut()) {
        if m.dropped { continue; }
        let start = c.span.start as usize;
        m.note_idx = norm::note_index_at(notes, start).map(|ni| ni as u32);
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
    tag_initial_meta(opts, explicit_notes.unwrap_or(&scratch.inferred_notes), units, &scratch.quote_map, &scratch.parsed.cites, &mut scratch.meta);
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
    timed!(t3[5], { tag_initial_meta(opts, &scratch.inferred_notes, &[], &scratch.quote_map, &scratch.parsed.cites, &mut scratch.meta); norm::tag_captions_fast(text, &scratch.parsed.cites, &mut scratch.meta); norm::tag_authority_lists_fast(&scan, &scratch.inferred_notes, &scratch.parsed.cites, &mut scratch.meta, opts.skip_authority_lists); });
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
                        || (!crate::text::matches_ascii_ci(rep_s.trim_end_matches('.'), &["bpr", "wl", "jol"]) && page.slice(text).parse::<u32>().is_ok_and(|p| p == 0 || p > 15_000));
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
            drop_it = m.ambiguous || !match m.form {
                Form::Supra | Form::Ibid => true, Form::Short => ant.is_some(), Form::Unknown => false,
                Form::Full => matches!(m.format, Some(Format::Neutral | Format::Reporter | Format::CanLii | Format::Code))
                    || (m.authority.is_legislation() && matches!(c.diagnostic_reason, "title_year_statute_grammar" | "ca_statute_grammar" | "uk_statute_grammar" | "statute_grammar" | "titled_statute_grammar" | "hk_instrument_grammar" | "treaty_grammar" | "numbered_statute_grammar" | "ph_statute_grammar" | "court_rules_grammar" | "code_grammar" | "regnal_statute_grammar" | "commonwealth_subsidiary_grammar"))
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
        let mapped_ant = scratch.resolve_scratch.results.get(i).and_then(|r| r.antecedent).and_then(|a| map_raw_out(&scratch.raw_to_out, a).map(CiteId));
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
        assert_eq!(pv.cites()[0].full_span.range(), projected[0].full_span.start..projected[0].full_span.end);
        assert!(!norm::has_sentence_break("14 févr. 2020") && !norm::has_sentence_break("5 déc. 2020") && norm::has_sentence_break("Held in May. Next."));
    }
}
