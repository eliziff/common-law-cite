//! Standalone DTO resolver & authority clusterer for `api::resolve` and direct `Citation` callers.
//! Full document extraction uses Cut B (`v2::link`) directly with zero DTO round-trips; this module
//! operates on pre-built `&[Citation]` slices supplied through `api::resolve` or Rust tests.
use crate::fx::{FxMap as HashMap, FxSet as HashSet};
use crate::model::{Authority, Citation, Form, Format, NoteRange};
use crate::source::SourcePart;
use crate::v2::link::norm::{acronym_into, normalize_ref_name, note_index_at, strip_leg_title};
use crate::{text, Extent};
use legal_text::{fold, folded_words};
use serde::Serialize;
/// How one non-full citation was (or was not) resolved.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Resolution {
    pub index: usize, pub antecedent: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Index into `ExtractResponse.sourceParts`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_part: Option<usize>,
    /// Part the reference names directly (indexed into `ExtractResponse.sourceParts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_part: Option<usize>,
    /// Machine-readable resolution reason (e.g. `ibid_previous`, `note_and_name`, `short_reporter`).
    pub reason: &'static str,
}
impl Resolution {
    fn none(index: usize, reason: &'static str) -> Self { Self { index, antecedent: None, url: None, source_part: None, target_part: None, reason } }
    fn to_target(index: usize, t: ResolvedTarget, parts: &[SourcePart], reason: &'static str) -> Self {
        Self { index, antecedent: t.auth_index, url: t.source_part.and_then(|pi| parts.get(pi)).and_then(|p| p.resolved_url.clone()), source_part: t.source_part, target_part: t.source_part, reason }
    }
}
pub(crate) struct ResolveInput<'a> {
    pub(crate) notes: Option<&'a [NoteRange]>, pub(crate) links: &'a [(usize, usize)],
    pub(crate) reading_order: Option<Vec<usize>>, pub(crate) source_parts: &'a [SourcePart],
    pub(crate) extents: &'a [Extent], pub(crate) check_locators: bool, pub(crate) text: Option<&'a str>,
}
/// Set [`Citation::antecedent`] on every non-full citation using default linking.
pub fn resolve(citations: &mut [Citation]) { set_antecedents(citations, &resolve_with_reasons(citations)); }
pub(crate) fn set_antecedents(citations: &mut [Citation], resolutions: &[Resolution]) {
    let pos: HashMap<usize, usize> = citations.iter().enumerate().map(|(p, c)| (c.index, p)).collect();
    for r in resolutions { if let Some(&p) = pos.get(&r.index) { citations[p].antecedent = r.antecedent; } }
}
/// Resolve every non-full citation with reasons without mutating `citations`.
pub fn resolve_with_reasons(citations: &[Citation]) -> Vec<Resolution> {
    resolve_with_sources(citations, ResolveInput { notes: None, links: &[], reading_order: None, source_parts: &[], extents: &[], check_locators: true, text: None })
}
/// Group citations belonging to the same authority (by key, parallel group, neutral court/year/num, and antecedent).
pub fn authorities(citations: &[Citation]) -> Vec<Vec<usize>> {
    let mut owned = citations.to_vec();
    for c in owned.iter_mut().filter(|c| c.key.is_none()) { crate::key::identify(c, true); }
    cluster_citations(&owned, &[], &[], true)
}
struct UnionFind(Vec<usize>);
impl UnionFind {
    fn find(&mut self, mut x: usize) -> usize { while self.0[x] != x { self.0[x] = self.0[self.0[x]]; x = self.0[x]; } x }
    fn union(&mut self, a: usize, b: usize) { let (ra, rb) = (self.find(a), self.find(b)); if ra != rb { self.0[ra.max(rb)] = ra.min(rb); } }
    fn link<K: Eq + std::hash::Hash>(&mut self, map: &mut HashMap<K, usize>, key: K, p: usize) {
        if let Some(&first) = map.get(&key) { self.union(first, p); } else { map.insert(key, p); }
    }
}
fn num_or_page(c: &Citation) -> Option<&str> { c.fields.number.as_deref().or(c.fields.page.as_deref()) }
pub(crate) fn cluster_citations(citations: &[Citation], links: &[(usize, usize)], resolutions: &[Resolution], include_refs: bool) -> Vec<Vec<usize>> {
    let n = citations.len();
    if n == 0 { return Vec::new(); }
    let idx_to_pos: HashMap<usize, usize> = citations.iter().enumerate().map(|(p, c)| (c.index, p)).collect();
    let (mut uf, mut by_pg) = (UnionFind((0..n).collect()), HashMap::default());
    for (p, c) in citations.iter().enumerate() { if let Some(pg) = c.parallel_group { uf.link(&mut by_pg, pg, p); } }
    for &(a, b) in links { if let (Some(&pa), Some(&pb)) = (idx_to_pos.get(&a), idx_to_pos.get(&b)) { uf.union(pa, pb); } }
    let (mut by_key, mut by_neutral, mut by_leg): (HashMap<_, usize>, HashMap<_, usize>, HashMap<_, usize>) = (HashMap::default(), HashMap::default(), HashMap::default());
    let (mut by_rep, mut by_style): (HashMap<_, Vec<usize>>, HashMap<_, Vec<usize>>) = (HashMap::default(), HashMap::default());
    let mut by_leg_dated: HashMap<String, (usize, Option<i32>)> = HashMap::default();
    let mut leg_yearless: Vec<(usize, String)> = Vec::new();
    for (p, c) in citations.iter().enumerate() {
        if c.form != Form::Full { continue; }
        if let Some(k) = crate::key::identity(c) { uf.link(&mut by_key, k, p); }
        if c.format == Some(Format::Neutral) {
            if let (Some(ct), Some(yr), Some(num)) = (c.court.as_ref().map(|x| x.id.as_str()), c.fields.year.as_deref(), num_or_page(c)) {
                let nk = (if ct.starts_with("ccj-") { ct } else { ct.split('-').next().unwrap_or(ct) }, yr, num);
                if let Some(&first) = by_neutral.get(&nk) {
                    if !matches!((citations[first].key.as_deref(), c.key.as_deref()), (Some(a), Some(b)) if a != b) { uf.union(first, p); }
                } else { by_neutral.insert(nk, p); }
            }
        }
        if c.authority == Authority::Case {
            if let (Some(rep), Some(pg)) = (c.fields.reporter.as_deref(), c.fields.page.as_deref()) {
                let (rf, pf, vy) = (fold(rep), fold(pg), c.fields.volume.as_deref().or(c.fields.year.as_deref()).unwrap_or(""));
                let bucket = by_rep.entry((rf.clone(), fold(vy), pf.clone())).or_default();
                if let Some(&prev) = bucket.iter().find(|&&prev| {
                    let pc = &citations[prev];
                    !matches!((pc.key.as_deref(), c.key.as_deref()), (Some(a), Some(b)) if a != b && !(c.fields.volume.is_some() && pc.fields.year_number != c.fields.year_number && !a.contains(":pt-") && !b.contains(":pt-")))
                        && !matches!((pc.fields.year_number, c.fields.year_number), (Some(y1), Some(y2)) if if c.fields.volume.is_some() { y1.abs_diff(y2) > 1 } else { y1 != y2 })
                }) { uf.union(prev, p); }
                bucket.push(p);
                // Optional volume `1` on bracketed year-volume reporters (`[1969] I.R. 24` <-> `[1969] 1 I.R. 24`).
                if c.core().text.starts_with('[') && c.fields.year.is_some() && c.fields.volume.as_deref().is_none_or(|v| v == "1") {
                    let b1 = by_rep.entry((rf, format!("y1:{}", c.fields.year.as_deref().unwrap_or("")), pf)).or_default();
                    if let Some(&prev) = b1.first() { uf.union(prev, p); }
                    b1.push(p);
                }
            }
            if let Some((pl, df)) = c.name.as_ref().map(|s| s.text.as_str()).or(c.short_name.as_deref()).and_then(|s| crate::v2::identity::extract_party_slices(normalize_ref_name(s))) {
                let ks = format!("{} v {}", folded_words(crate::v2::link::ref_pass::clean_party_ref(pl)).join(" "), folded_words(crate::v2::link::ref_pass::clean_party_ref(df)).join(" "));
                if ks.len() >= 6 {
                    let list = by_style.entry(ks).or_default();
                    if let Some(&prev) = list.iter().find(|&&prev| {
                        let pc = &citations[prev];
                        !matches!((pc.fields.year_number, c.fields.year_number), (Some(a), Some(b)) if a.abs_diff(b) > 3)
                            && !matches!((&pc.court, &c.court), (Some(a), Some(b)) if a.id != b.id && !(a.id.len() >= 4 && b.id.starts_with(a.id.as_str())) && !(b.id.len() >= 4 && a.id.starts_with(b.id.as_str())))
                            && !(pc.format == c.format && matches!(c.format, Some(Format::Neutral | Format::CanLii)) && (pc.fields.year != c.fields.year || num_or_page(pc) != num_or_page(c)))
                    }) { uf.union(prev, p); }
                    list.push(p);
                }
            }
        } else if c.authority.is_legislation() {
            let stripped = strip_leg_title(c.name.as_ref().map_or(c.core().text.as_str(), |s| s.text.as_str()));
            if stripped.len() >= 4 {
                let (ft, yr) = (folded_words(stripped).join(" "), c.fields.year_number);
                uf.link(&mut by_leg, (ft.clone(), yr), p);
                if yr.is_some() { by_leg_dated.entry(ft).and_modify(|s| if s.1 != yr { s.0 = usize::MAX; }).or_insert((p, yr)); } else { leg_yearless.push((p, ft)); }
            }
        }
    }
    for (p, ft) in leg_yearless { if let Some(&(dp, _)) = by_leg_dated.get(&ft) { if dp != usize::MAX { uf.union(dp, p); } } }
    let (mut has_ref, mut by_part) = (vec![false; n], HashMap::default());
    if include_refs {
        for (p, c) in citations.iter().enumerate() { if let Some(&ap) = c.antecedent.and_then(|a| idx_to_pos.get(&a)) { uf.union(ap, p); } }
        for r in resolutions {
            if let Some(&p) = idx_to_pos.get(&r.index) {
                if let Some(a) = r.antecedent {
                    has_ref[p] = true;
                    if let Some(&ap) = idx_to_pos.get(&a) { uf.union(ap, p); }
                } else if let Some(sp) = r.source_part {
                    has_ref[p] = true;
                    uf.link(&mut by_part, sp, p);
                }
            }
        }
    }
    let (mut groups, mut order): (HashMap<usize, Vec<usize>>, Vec<usize>) = (HashMap::default(), Vec::new());
    for (p, c) in citations.iter().enumerate() {
        if c.form != Form::Full && !(include_refs && (c.antecedent.is_some() || has_ref[p])) { continue; }
        let root = uf.find(p);
        groups.entry(root).or_insert_with(|| { order.push(root); Vec::new() }).push(c.index);
    }
    order.into_iter().filter_map(|r| { let mut g = groups.remove(&r)?; g.sort_unstable(); Some(g) }).collect()
}

/// The name a supra, reference or short form uses.
pub fn reference_name(citation: &Citation) -> Option<String> {
    if citation.form == Form::Short { return citation.short_name.clone(); }
    let clean = |value: &str| {
        let v = if citation.form == Form::Supra {
            let mut s = normalize_ref_name(value);
            while let Some((h, t)) = s.trim_end().rsplit_once(char::is_whitespace) {
                if h.len() >= 3 && text::matches_ascii_ci(t, &["case", "decision", "discussed", "cited"]) { s = h.trim_end(); } else { break; }
            }
            normalize_ref_name(s)
        } else { value.trim().trim_matches(|c: char| ",;:.[]()\"'\u{201c}\u{201d}\u{2018}\u{2019}".contains(c) || c.is_whitespace()) };
        (!v.is_empty()).then(|| v.to_owned())
    };
    let direct = citation.explicit_short_name.as_deref().or(citation.short_name.as_deref())
        .or_else(|| citation.name.as_ref().map(|s| s.text.as_str())).or_else(|| citation.parties.as_ref().and_then(|p| p.plaintiff.as_deref()));
    if let Some(name) = direct.and_then(clean) { return Some(name); }
    if citation.form == Form::Reference && citation.authority.is_legislation() { if let Some(name) = clean(&citation.core().text) { return Some(name); } }
    let src = if !citation.extent.text.is_empty() { &citation.extent.text } else { &citation.core().text };
    let lower = src.to_lowercase();
    const MARKERS: [&str; 16] = ["supra", "above", "cited above", "ci-dessus", "pr\u{00e9}cit\u{00e9}", "precite", "pr\u{00e9}c.", "prec.", "(n ", "(n\u{a0}", " at ", " au ", " aux ", " à la ", "ibid", " id."];
    clean(&src[..MARKERS.iter().filter_map(|m| lower.find(m)).min()?])
}

#[derive(Clone, Copy, Debug)] struct ResolvedTarget { auth_index: Option<usize>, source_part: Option<usize> }
#[derive(Clone, Copy)] enum Slot { Empty, Target(ResolvedTarget), Unresolved }
impl Slot {
    fn resolve(self, hit: &'static str, no_prev: &'static str) -> Result<(ResolvedTarget, &'static str), &'static str> {
        match self { Self::Target(t) => Ok((t, hit)), Self::Unresolved => Err("ibid_after_unresolved"), Self::Empty => Err(no_prev) }
    }
}
fn part_index_for(parts: &[SourcePart], start: usize, end: usize) -> Option<usize> {
    parts.iter().position(|p| p.start <= start && end <= p.end).or_else(|| parts.iter().position(|p| p.start <= start && start < p.end))
}
struct NameNeedle { folded: String, words: Vec<String> }
impl NameNeedle {
    fn new(name: &str) -> Self { Self { folded: fold(name), words: folded_words(name) } }
    fn matches_str(&self, s: &str, allow_sub: bool, check_fold: bool) -> bool {
        !s.is_empty() && ((check_fold && fold(s) == self.folded) || (allow_sub && !self.words.is_empty() && folded_words(s).windows(self.words.len()).any(|w| w == self.words)))
    }
    fn matches_part(&self, p: &SourcePart) -> bool {
        self.matches_str(&p.fields.short_form, false, true) || self.matches_str(&p.text, true, false)
    }
    fn matches_cand(&self, c: &Citation, part: Option<&SourcePart>, exact: bool) -> bool {
        if c.explicit_short_name.as_deref().is_some_and(|e| self.matches_str(e, !exact, true)) { return true; }
        if exact { return false; }
        if c.short_name.as_deref().is_some_and(|sn| self.matches_str(sn, true, true)) { return true; }
        if let Some(st) = c.name.as_ref() {
            if self.matches_str(&st.text, true, true) { return true; }
            let head = strip_leg_title(&st.text);
            if head.split_whitespace().count() >= 3 {
                let mut buf = [0u8; 16];
                let n = acronym_into(head, &mut buf);
                if n >= 2 && fold(std::str::from_utf8(&buf[..n]).unwrap_or("")) == self.folded { return true; }
            }
        }
        c.parties.as_ref().is_some_and(|pt| [pt.plaintiff.as_deref(), pt.defendant.as_deref()].into_iter().flatten().any(|p| !text::generic_party(p) && self.matches_str(p, true, true)))
            || self.matches_str(&c.extent.text, true, true) || part.is_some_and(|p| self.matches_part(p))
    }
}
fn parse_u64_num(s: Option<&str>) -> Option<u64> { let p = text::plain_number(s?.trim()); (!p.is_empty()).then(|| p.parse::<u64>().ok()).flatten() }
fn unique_target(cands: &[ResolvedTarget]) -> Option<ResolvedTarget> {
    let f = *cands.first()?;
    cands.iter().all(|c| match (f.auth_index, c.auth_index) { (Some(a), Some(b)) => a == b, (None, None) => c.source_part == f.source_part, _ => false }).then_some(f)
}
fn match_seen_full(
    name: &str, seen_full: &[usize], citations: &[Citation], parts: &[SourcePart],
    part_of: &[Option<usize>], auth_head: &[usize], fail: &mut &'static str,
) -> Option<(ResolvedTarget, &'static str)> {
    let needle = NameNeedle::new(name);
    if needle.folded.is_empty() { *fail = "no_hint"; return None; }
    for exact in [true, false] {
        let hits: Vec<ResolvedTarget> = seen_full.iter().copied()
            .filter(|&fp| needle.matches_cand(&citations[fp], part_of[fp].and_then(|pi| parts.get(pi)), exact))
            .map(|fp| ResolvedTarget { auth_index: Some(auth_head[fp]), source_part: part_of[fp] }).collect();
        if !hits.is_empty() { return unique_target(&hits).map(|t| (t, "name_only")).or_else(|| { *fail = "ambiguous_name"; None }); }
    }
    *fail = "no_match"; None
}
pub(crate) fn resolve_with_sources(citations: &[Citation], input: ResolveInput<'_>) -> Vec<Resolution> {
    let ResolveInput { notes, links, reading_order, source_parts, extents, check_locators, text } = input;
    let (notes, n) = (notes.unwrap_or(&[]), citations.len());
    if n == 0 { return Vec::new(); }
    let notes_sorted = notes.windows(2).all(|w| w[0].end <= w[1].start);
    let note_idx = |pos| if notes_sorted { note_index_at(notes, pos) } else { notes.iter().position(|nr| nr.start <= pos && pos < nr.end) };
    let idx_to_pos: HashMap<usize, usize> = citations.iter().enumerate().map(|(p, c)| (c.index, p)).collect();
    let note_of: Vec<Option<usize>> = citations.iter().map(|c| note_idx(c.core().start)).collect();
    let part_of: Vec<Option<usize>> = citations.iter().map(|c| part_index_for(source_parts, c.core().start, c.core().end)).collect();
    let mut auth_head: Vec<usize> = citations.iter().map(|c| c.parallel_group.unwrap_or(c.index)).collect();
    for cl in cluster_citations(citations, links, &[], false) {
        let head = cl.iter().copied().find(|&i| idx_to_pos.get(&i).is_some_and(|&p| citations[p].form == Form::Full)).unwrap_or(cl[0]);
        for idx in cl { if let Some(&p) = idx_to_pos.get(&idx) { auth_head[p] = head; } }
    }
    let toa = text.map(|t| crate::v2::link::norm::authority_list_ranges_for_dtos(t, citations, notes)).unwrap_or_default();
    let in_toa: Vec<bool> = citations.iter().map(|c| toa.iter().any(|r| r.contains(&c.core().start))).collect();
    let mut note_order: Vec<usize> = (0..notes.len()).collect();
    note_order.sort_by_key(|&ni| (notes[ni].sequence, notes[ni].number, notes[ni].start));
    let order: Vec<usize> = reading_order.unwrap_or_else(|| {
        if notes.is_empty() { return (0..n).collect(); }
        let mut rank = vec![0usize; notes.len()];
        for (r, &ni) in note_order.iter().enumerate() { rank[ni] = r; }
        let mut ord: Vec<usize> = (0..n).collect();
        ord.sort_by_key(|&p| note_of[p].map_or((0u8, 0, citations[p].core().start, citations[p].index), |ni| (1, rank[ni], citations[p].core().start, citations[p].index))); ord
    });
    let (mut parts_in_note, mut prev_note) = (vec![Vec::new(); notes.len()], vec![None; notes.len()]);
    for (pi, sp) in source_parts.iter().enumerate() { if let Some(ni) = note_idx(sp.start) { parts_in_note[ni].push(pi); } }
    for w in note_order.windows(2) { if notes[w[0]].sequence == notes[w[1]].sequence { prev_note[w[1]] = Some(w[0]); } }
    struct ResState { last_global: Slot, last_in_note: Vec<Slot>, note_targets: Vec<Vec<ResolvedTarget>> }
    impl ResState {
        fn record(&mut self, ni: Option<usize>, slot: Slot) {
            self.last_global = slot;
            if let Some(u) = ni { self.last_in_note[u] = slot; if let Slot::Target(t) = slot { self.note_targets[u].push(t); } }
        }
    }
    let (mut seen_full, mut results, mut note_cited_parts) = (Vec::new(), vec![None; n], vec![HashSet::default(); notes.len()]);
    let mut st = ResState { last_global: Slot::Empty, last_in_note: vec![Slot::Empty; notes.len()], note_targets: vec![Vec::new(); notes.len()] };
    let extent_for = |pos: usize| { let k = check_locators.then(|| citations[pos].key.as_deref()).flatten()?; extents.iter().find(|e| e.key == k).cloned().or_else(|| crate::extents::registered(k)) };
    for &pos in &order {
        let (c, ni, own_part) = (&citations[pos], note_of[pos], part_of[pos]);
        if let (Some(u), Some(pi)) = (ni, own_part) { note_cited_parts[u].insert(pi); }
        if c.form == Form::Full {
            if c.parentheticals.iter().any(|p| p.kind == crate::ParentheticalKind::Record) { st.record(ni, Slot::Target(ResolvedTarget { auth_index: None, source_part: own_part })); }
            else if !in_toa[pos] { seen_full.push(pos); st.record(ni, Slot::Target(ResolvedTarget { auth_index: Some(auth_head[pos]), source_part: own_part })); }
            continue;
        }
        let res = match c.form {
            Form::Unknown => Resolution::none(c.index, "unknown_form"),
            Form::Ibid => {
                let out = match (ni, ni.map(|u| st.last_in_note[u])) {
                    (Some(_), Some(slot @ (Slot::Target(_) | Slot::Unresolved))) => slot.resolve("ibid_previous", "ibid_no_previous"),
                    (Some(u), Some(Slot::Empty)) => match prev_note[u] {
                        Some(pu) => if matches!(st.last_in_note[pu], Slot::Empty) {
                            parts_in_note[pu].last().map(|&sp| (ResolvedTarget { auth_index: None, source_part: Some(sp) }, "ibid_previous_note")).ok_or("ibid_no_previous")
                        } else { st.last_in_note[pu].resolve("ibid_previous_note", "ibid_no_previous") },
                        None => match st.last_global { Slot::Target(t) => Ok((t, "ibid_previous")), _ => Err("ibid_no_previous") },
                    },
                    _ => st.last_global.resolve("ibid_previous", "ibid_no_previous"),
                };
                out.map_or_else(|r| Resolution::none(c.index, r), |(t, r)| Resolution::to_target(c.index, t, source_parts, r))
            }
            Form::Supra | Form::Reference => {
                let (ref_name, note_num) = (reference_name(c), (c.form == Form::Supra).then_some(c.fields.note).flatten());
                let mut fail = if ref_name.is_none() && note_num.is_none() { "no_hint" } else { "no_match" };
                let chosen = if let Some(tn) = note_num {
                    let seq = ni.map_or(0, |u| notes[u].sequence);
                    let mut tns: Vec<usize> = notes.iter().enumerate().filter(|(_, nr)| nr.number == tn && nr.sequence == seq).map(|(i, _)| i).collect();
                    if tns.is_empty() { tns = notes.iter().enumerate().filter(|(_, nr)| nr.number == tn).map(|(i, _)| i).collect(); }
                    let mut cands: Vec<ResolvedTarget> = Vec::new();
                    for &tu in &tns {
                        cands.extend(st.note_targets[tu].iter().copied());
                        cands.extend(parts_in_note[tu].iter().copied().filter(|pi| !note_cited_parts[tu].contains(pi)).map(|pi| ResolvedTarget { auth_index: None, source_part: Some(pi) }));
                    }
                    if let Some(name) = ref_name.as_deref() {
                        let needle = NameNeedle::new(name);
                        let matched: Vec<ResolvedTarget> = cands.into_iter().filter(|rt| {
                            let p = rt.source_part.and_then(|pi| source_parts.get(pi));
                            rt.auth_index.and_then(|ai| idx_to_pos.get(&ai)).is_some_and(|&ap| needle.matches_cand(&citations[ap], p, false))
                                || p.is_some_and(|sp| needle.matches_part(sp))
                        }).collect();
                        unique_target(&matched).map(|t| (t, "note_and_name")).or_else(|| { if !matched.is_empty() { fail = "ambiguous_name"; } None })
                    } else { unique_target(&cands).map(|t| (t, "note_number")) }
                } else { ref_name.as_deref().filter(|nm| !text::generic_party(nm)).and_then(|nm| match_seen_full(nm, &seen_full, citations, source_parts, &part_of, &auth_head, &mut fail)) };
                chosen.map_or_else(|| Resolution::none(c.index, fail), |(t, r)| Resolution::to_target(c.index, t, source_parts, r))
            }
            Form::Short => {
                let (s_rep, s_vol) = (crate::key::reporter_surface(&c.fields).map(fold), c.fields.volume.as_deref().map(text::plain_number));
                let s_pin = parse_u64_num(c.fields.page.as_deref()).or_else(|| c.pinpoints.first().and_then(|p| parse_u64_num(Some(&p.first))));
                let mut cands: Vec<usize> = seen_full.iter().copied().filter(|&fp| {
                    let fc = &citations[fp];
                    s_rep.is_some() && s_rep == crate::key::reporter_surface(&fc.fields).map(fold)
                        && s_vol == fc.fields.volume.as_deref().map(text::plain_number)
                        && !matches!((s_pin, parse_u64_num(fc.fields.page.as_deref())), (Some(sp), Some(fpg)) if sp < fpg || extent_for(fp).is_some_and(|e| e.last_page.is_some_and(|lp| sp > lp)))
                }).collect();
                let mut reason = "short_reporter";
                if let Some(name) = reference_name(c) {
                    let needle = NameNeedle::new(&name);
                    let named: Vec<usize> = cands.iter().copied().filter(|&fp| needle.matches_cand(&citations[fp], part_of[fp].and_then(|pi| source_parts.get(pi)), false)).collect();
                    if !named.is_empty() { cands = named; reason = "short_name"; }
                }
                let mut heads: Vec<usize> = cands.iter().map(|&fp| auth_head[fp]).collect();
                heads.sort_unstable();
                heads.dedup();
                match heads.as_slice() {
                    [head] => Resolution::to_target(c.index, ResolvedTarget { auth_index: Some(*head), source_part: part_of[cands.into_iter().find(|&p| auth_head[p] == *head).unwrap()] }, source_parts, reason),
                    [] => Resolution::none(c.index, "short_no_match"),
                    _ => Resolution::none(c.index, "short_ambiguous"),
                }
            }
            Form::Full => unreachable!(),
        };
        st.record(ni, if res.antecedent.is_some() || res.source_part.is_some() { Slot::Target(ResolvedTarget { auth_index: res.antecedent, source_part: res.source_part }) } else { Slot::Unresolved });
        results[pos] = Some(res);
    }
    results.into_iter().flatten().collect()
}

/// Checks whether `pins` (on a mention of `form`) are structurally compatible with `target`
/// (and its `cluster_members`), applying the same authority/pinpoint rules, reporter page-range bounds,
/// and registered work extents as the v2 resolver.
pub fn locator_fits_target(
    target: &Citation,
    pins: &[crate::model::Pinpoint],
    pin_raw: &str,
    form: Form,
    cluster_members: &[&Citation],
) -> bool {
    use crate::model::{Authority, Format, PinpointKind};
    if pins.is_empty() { return true; }

    // 1. Registered work extents check (page <= last_page, para <= paragraphs, sec in [lo, hi])
    if crate::extents::any_registered() {
        let mut any_ext_ok = false;
        let mut any_ext_found = false;
        for c in std::iter::once(target).chain(cluster_members.iter().copied()) {
            if let Some(k) = c.key.as_deref() {
                if let Some(ext) = crate::extents::registered(k) {
                    any_ext_found = true;
                    if crate::extents::pinpoints_within_extent(&ext, pins) {
                        any_ext_ok = true;
                        break;
                    }
                }
            }
        }
        if any_ext_found && !any_ext_ok { return false; }
    }

    const PROV_KINDS: &[PinpointKind] = &[
        PinpointKind::Section, PinpointKind::Subsection, PinpointKind::Article,
        PinpointKind::Rule, PinpointKind::Regulation, PinpointKind::Clause,
    ];
    let is_statute_pin = |k: PinpointKind| matches!(
        k,
        PinpointKind::Section | PinpointKind::Subsection | PinpointKind::Article
            | PinpointKind::Rule | PinpointKind::Regulation | PinpointKind::Clause
            | PinpointKind::Order | PinpointKind::Schedule | PinpointKind::Division
    );
    let pages: Vec<u32> = pins.iter()
        .filter(|p| p.kind == PinpointKind::Page)
        .filter_map(|p| crate::NormalizedPin::leading_u32(&p.first))
        .collect();
    let title_low = target.fields.instrument_title.as_deref()
        .or_else(|| target.name.as_ref().map(|n| n.text.as_str()))
        .unwrap_or(&target.extent.text)
        .to_ascii_lowercase();
    let is_eu = target.jurisdiction.as_deref().is_some_and(|j| j == "eu" || j.starts_with("eu-"));

    match target.authority {
        a if a.is_legislation() => {
            let raw_low = pin_raw.to_ascii_lowercase();
            let raw_t = raw_low.trim_start();
            let is_bare_ref = form == Form::Ibid
                || (form == Form::Reference && (raw_t.starts_with("art") || raw_t.starts_with("s.") || raw_t.starts_with("s ") || raw_t.starts_with("sec") || raw_t.starts_with("sub") || raw_t.starts_with("reg") || raw_t.starts_with("rule") || raw_t.starts_with("r.") || raw_t.starts_with("r ") || raw_t.starts_with("para") || raw_t.starts_with("at ") || raw_t.starts_with("p.") || raw_t.starts_with('§')));
            let explicit_at_para = raw_low.contains("at para") || raw_low.contains("at [");
            let plain_stat = a == Authority::Statute && !is_eu
                && !["code", "rule", "regulation", "order", "procedure"].iter().any(|w| title_low.contains(w));
            for pin in pins {
                match pin.kind {
                    PinpointKind::Page if target.format.is_none() => return false,
                    PinpointKind::Paragraph if a == Authority::Statute && !is_eu && explicit_at_para => return false,
                    PinpointKind::Article if is_bare_ref && a == Authority::Statute && target.language.as_deref() != Some("fr") && !is_eu => return false,
                    PinpointKind::Regulation if plain_stat => return false,
                    PinpointKind::Rule if plain_stat && {
                        (raw_t.starts_with("rule") || raw_t.starts_with("r.") || raw_t.starts_with("r "))
                            && !std::iter::once(target).chain(cluster_members.iter().copied())
                                .any(|m| m.pinpoints.iter().any(|x| x.kind == PinpointKind::Rule))
                    } => return false,
                    PinpointKind::Section if form == Form::Ibid && a == Authority::Treaty && pin_raw.contains('§') => return false,
                    _ => {}
                }
            }
            true
        }
        Authority::Webpage => {
            let non_pdf = !target.extent.text.to_ascii_lowercase().contains(".pdf") && (form == Form::Ibid || target.name.is_none());
            !pins.iter().any(|p| (p.kind == PinpointKind::Page && non_pdf) || is_statute_pin(p.kind))
        }
        Authority::Journal => {
            if pins.iter().any(|p| is_statute_pin(p.kind) || (p.kind == PinpointKind::Paragraph && form == Form::Ibid)) { return false; }
            if !pages.is_empty() && form != Form::Supra {
                if let Some(fpg) = target.fields.page.as_deref().and_then(crate::NormalizedPin::leading_u32) {
                    if !pages.iter().any(|&p| p >= fpg && p <= fpg.saturating_add(150)) { return false; }
                }
            }
            true
        }
        Authority::Case => {
            let is_us = target.jurisdiction.as_deref().is_some_and(|j| j == "us" || j.starts_with("us-"));
            let sec_g = !is_us && pin_raw.contains('§') && !pin_raw.contains('.') && !pin_raw.contains('(');
            if pins.iter().any(|p| PROV_KINDS.contains(&p.kind) && !(p.kind == PinpointKind::Section && sec_g)) { return false; }
            if pages.is_empty() || form == Form::Supra || !matches!(form, Form::Ibid | Form::Reference) { return true; }
            // If the case cluster also has a Neutral citation, bare `at N` may be a paragraph number rather than a reporter page.
            if std::iter::once(target).chain(cluster_members.iter().copied()).any(|m| m.format == Some(Format::Neutral))
                && !pin_raw.to_ascii_lowercase().contains("p.")
            {
                return true;
            }
            let max_off = if is_us { 150 } else { 200 };
            let (mut any_rep, mut fits) = (false, false);
            for m in std::iter::once(target).chain(cluster_members.iter().copied()) {
                if m.format != Some(Format::Reporter) { continue; }
                if let Some(ps) = m.fields.page.as_deref() {
                    if ps.bytes().all(|b| matches!(b, b'_' | b'-')) { any_rep = true; continue; }
                    if !ps.contains('-') {
                        if let Some(fpg) = crate::NormalizedPin::leading_u32(ps) {
                            any_rep = true;
                            if pages.iter().any(|&p| p >= fpg && p <= fpg.saturating_add(max_off)) { fits = true; }
                        }
                    }
                }
            }
            !any_rep || fits
        }
        _ => true,
    }
}
