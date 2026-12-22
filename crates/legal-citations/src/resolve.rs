//! Attach short forms, supra, ibid and references to their antecedents.
//!
//! Each authority is identified by its full citation index (or parallel group head).
//! Record-document citations cluster with their decision without supplying antecedents.
//! Note numbering and reading order come from the caller's [`NoteRange`] metadata.

use crate::has_reason;
use crate::model::{Authority, Citation, Form, Format, PinpointKind};
use crate::{Linking, NoteRange};
use crate::source::SourcePart;
use crate::short_forms;
use matchers::{HScope, History};
use serde::Serialize;
use crate::fx::{FxMap as HashMap, FxSet as HashSet};
use std::cell::{OnceCell, RefCell};

mod authorities;
mod matchers;
mod names;

pub(crate) use matchers::{explicit_court_tag, is_court_tag, parenthetical_court_abbrev};
pub use authorities::authorities;
pub(crate) use authorities::authorities_with_resolutions;
pub(crate) use names::{
    acronym_of, candidate_names, for_each_candidate_name, is_generic_leg_noun,
    is_leg_amendment, is_valid_leg_head, leg_alias_key, strip_leg_title,
};
pub use names::reference_name;
use names::*;

/// How one non-full citation was (or was not) resolved.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Resolution {
    pub index: usize,
    pub antecedent: Option<usize>,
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
    fn none(index: usize, reason: &'static str) -> Self {
        Self { index, antecedent: None, url: None, source_part: None, target_part: None, reason }
    }
}

#[cfg_attr(not(feature = "canada"), allow(unused_variables))]
fn prefers_fallback(kind: &str, text: &str) -> bool {
    #[cfg(feature = "canada")] return crate::url::source_prefers_fallback(kind, text);
    #[cfg(not(feature = "canada"))] false
}

#[inline]
pub(super) fn ascii_lower_buf<'b>(s: &str, buf: &'b mut [u8; 16]) -> Option<&'b str> {
    let slot = buf.get_mut(..s.len())?;
    slot.copy_from_slice(s.as_bytes());
    slot.make_ascii_lowercase();
    std::str::from_utf8(slot).ok()
}

pub(super) fn strip_note_number(words: &str) -> &str {
    let trimmed = words.trim_start();
    let digits = crate::text::count_digits(trimmed.as_bytes(), 0, usize::MAX);
    if (1..=4).contains(&digits) && trimmed[digits..].starts_with(|c: char| c.is_whitespace() || c == '.') {
        trimmed[digits..].trim_start_matches(['.', ' ', '\t'])
    } else { words }
}

#[inline]
pub(super) fn fold_paren_depth(init: i32, bytes: &[u8]) -> i32 {
    bytes.iter().fold(init, |d, &b| match b { b'(' => d + 1, b')' => (d - 1).max(0), _ => d })
}

#[inline]
pub(super) fn paren_depth_bytes(bytes: &[u8]) -> i32 { fold_paren_depth(0, bytes) }

pub(super) fn rfind_open_paren(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    s.char_indices().rev().find_map(|(idx, ch)| match ch {
        ')' => { depth += 1; None }
        '(' if depth == 0 => Some(idx),
        '(' => { depth -= 1; None }
        _ => None,
    })
}

pub(crate) enum Unique<T> { None, One(T), Many }

impl<T> Unique<T> {
    pub(crate) fn by(iter: impl IntoIterator<Item = T>, mut same: impl FnMut(&T, &T) -> bool) -> Self {
        let mut iter = iter.into_iter();
        let Some(first) = iter.next() else { return Self::None };
        if iter.all(|item| same(&first, &item)) { Self::One(first) } else { Self::Many }
    }

    pub(crate) fn by_eq(iter: impl IntoIterator<Item = T>) -> Self where T: PartialEq { Self::by(iter, PartialEq::eq) }

    pub(crate) fn one(self) -> Option<T> {
        match self { Self::One(value) => Some(value), _ => None }
    }
}

fn unique_resource<T: PartialEq>(resources: impl IntoIterator<Item = Option<T>>) -> Option<T> {
    Unique::by_eq(resources).one().flatten()
}

/// Set [`Citation::antecedent`] on every short form, supra, ibid and reference, read one by one at the default tier.
pub fn resolve(citations: &mut [Citation]) { set_antecedents(citations, &resolve_with_reasons(citations)); }

pub(crate) fn set_antecedents(citations: &mut [Citation], resolutions: &[Resolution]) {
    let mut positions = HashMap::with_capacity_and_hasher(citations.len(), Default::default());
    for (pos, c) in citations.iter().enumerate() { positions.entry(c.index).or_insert(pos); }
    for r in resolutions { if let Some(&pos) = positions.get(&r.index) { citations[pos].antecedent = r.antecedent; } }
}

pub(crate) struct ResolveInput<'a> {
    pub(crate) notes: Option<&'a [NoteRange]>,
    pub(crate) links: &'a [(usize, usize)],
    pub(crate) reading_order: Option<Vec<usize>>,
    pub(crate) source_parts: &'a [SourcePart],
    pub(crate) linking: &'a Linking,
    pub(crate) extents: &'a [crate::Extent],
    pub(crate) text: Option<&'a str>,
    pub(crate) authority_list: Option<&'a [std::ops::Range<usize>]>,
    pub(crate) authority_table: Option<&'a crate::authority_table::AuthorityTable>,
    pub(crate) need_urls: bool,
}

/// The resolution of every non-full citation with the reason for it, without changing the citations.
pub fn resolve_with_reasons(citations: &[Citation]) -> Vec<Resolution> {
    let linking = Linking::for_tier(crate::Tier::default());
    resolve_with_sources(citations, ResolveInput {
        notes: None, links: &[], reading_order: None, source_parts: &[], linking: &linking,
        extents: &[], text: None, authority_list: None, authority_table: None, need_urls: true,
    })
}

pub(crate) fn resolve_with_sources(citations: &[Citation], input: ResolveInput<'_>) -> Vec<Resolution> {
    let ResolveInput { notes, links, reading_order, source_parts, linking, extents, text, authority_list, authority_table, need_urls } = input;
    if !need_urls && citations.iter().all(|c| c.form == Form::Full) { return Vec::new(); }
    let notes = notes.filter(|n| !n.is_empty());
    let notes_sorted = notes.is_some_and(|ns| ns.windows(2).all(|w| w[0].start <= w[1].start));
    let find_note = |start: usize, end: usize| -> Option<usize> {
        let ns = notes?;
        if notes_sorted { ns.partition_point(|n| n.start <= start).checked_sub(1).filter(|&i| end <= ns[i].end) }
        else { ns.iter().position(|n| n.start <= start && end <= n.end) }
    };
    let note_of: Vec<Option<usize>> = citations.iter().map(|c| find_note(c.span.start, c.span.start + 1)).collect();
    let inferred;
    let lists = match authority_list {
        Some(ranges) => ranges,
        None => { inferred = text.map(|t| legal_structure::authority_list_ranges(t, citations, notes.unwrap_or_default())).unwrap_or_default(); &inferred }
    };
    let in_authority_list: HashSet<_> = if lists.is_empty() { HashSet::default() } else {
        citations.iter().filter(|c| lists.iter().any(|r| r.contains(&c.span.start))).map(|c| c.index).collect()
    };
    let full_indices: HashSet<usize> = citations.iter().filter(|c| c.form == Form::Full).map(|c| c.index).collect();
    let clustered: HashMap<_, _> = authorities::full_clusters(citations, links).into_iter().flat_map(|cluster| {
        let first = cluster.iter().copied().find(|i| full_indices.contains(i) && !in_authority_list.contains(i))
            .or_else(|| cluster.iter().copied().find(|i| full_indices.contains(i))).unwrap_or(cluster[0]);
        cluster.into_iter().map(move |i| (i, first))
    }).collect();
    let full_authority: Vec<_> = citations.iter()
        .map(|c| clustered.get(&c.index).copied().unwrap_or_else(|| authority_of_full(c))).collect();
    let (mut authority_members, mut history_heads, mut parallel_heads, mut ambiguous_indices) = (
        HashMap::<usize, Vec<usize>>::default(), HashMap::<usize, Vec<usize>>::default(),
        HashMap::<usize, usize>::default(), HashSet::default());
    for (pos, c) in citations.iter().enumerate() {
        if c.form == Form::Full { authority_members.entry(full_authority[pos]).or_default().push(pos); }
        for item in &c.history { if let Some(t) = item.target { history_heads.entry(t).or_default().push(pos); } }
        if note_of[pos].is_none() { if let Some(g) = c.parallel_group { parallel_heads.entry(g).or_insert(pos); } }
        if c.is_ambiguous() { ambiguous_indices.insert(c.index); }
    }
    let history_targets: HashSet<usize> = history_heads.keys().copied().collect();
    let note_count = notes.map_or(0, <[_]>::len);
    let (mut note_counts, mut note_counts_any_seq) = (HashMap::<(u32, u32), usize>::default(), HashMap::<u32, usize>::default());
    for n in notes.into_iter().flatten() {
        *note_counts.entry((n.number, n.sequence)).or_default() += 1;
        *note_counts_any_seq.entry(n.number).or_default() += 1;
    }
    let mut note_citations = vec![Vec::new(); note_count];
    for (pos, &note) in note_of.iter().enumerate() { if let Some(n) = note { note_citations[n].push(pos); } }
    for list in &mut note_citations {
        if !list.windows(2).all(|w| citations[w[0]].span.start <= citations[w[1]].span.start) {
            list.sort_by_key(|&pos| citations[pos].span.start);
        }
    }
    let (mut note_parts, mut part_note) = (vec![Vec::new(); note_count], vec![None; source_parts.len()]);
    for (part_idx, part) in source_parts.iter().enumerate() {
        if let Some(n) = find_note(part.start, part.end) { (note_parts[n].push(part_idx), part_note[part_idx] = Some(n)); }
    }
    let owned_table;
    let authority_table = match authority_table {
        Some(table) => table,
        None => {
            owned_table = crate::authority_table::AuthorityTable::build(citations, source_parts, notes.unwrap_or(&[]));
            &owned_table
        }
    };
    let has_ibid_or_short = reading_order.is_some() || citations.iter().any(|c| matches!(c.form, Form::Ibid | Form::Short));
    let has_record_readers = citations.iter().any(|c| c.form != Form::Full) && (!source_parts.is_empty() || citations.iter().any(|c| {
        matches!(c.form, Form::Supra | Form::Ibid) || (c.form == Form::Short && !names::is_us(c))
            || (c.form == Form::Reference && !is_bare_ref(c) && !is_bare_locator(c))
    }));
    let positions = (!citations.iter().enumerate().all(|(p, c)| c.index == p))
        .then(|| citations.iter().enumerate().map(|(p, c)| (c.index, p)).collect());
    let mut resolver = Resolver {
        citations, text, extents, notes, note_of, full_authority, authority_members, reading_order, source_parts,
        linking, in_authority_list, history_targets, history_heads, parallel_heads, ambiguous_indices,
        note_citations, note_parts, part_note, idx: DoneState::default(),
        authority_positions: HashMap::default(), leg_target_counts: HashMap::default(), authority_table,
        instrument_titles: HashMap::default(), named_leg_intros: HashMap::default(),
        bare_foundational_intros: HashMap::default(), note_counts, note_counts_any_seq,
        resolved: vec![None; citations.len()], done: vec![false; citations.len()],
        source_urls: HashMap::default(), source_origins: HashMap::default(), renumbered: false, drift: None,
        names: citations.iter().map(|_| OnceCell::new()).collect(),
        name_words: citations.iter().map(|_| OnceCell::new()).collect(),
        authority_words_cache: RefCell::new(HashMap::default()),
        citation_part_cache: RefCell::new(vec![None; source_parts.len()]),
        done_full_by_hash: RefCell::new((0, HashMap::default())),
        noted_full_by_words: OnceCell::new(), prior_statute_words: OnceCell::new(),
        positions, need_urls, has_ibid_or_short, has_record_readers,
    };
    if linking.renumbered_notes || linking.confirmed_drift {
        let drifts = resolver.renumbering();
        resolver.renumbered = linking.renumbered_notes && drifts.len() >= 3;
        let mut counts = HashMap::default();
        for drift in &drifts { *counts.entry(*drift).or_insert(0usize) += 1; }
        resolver.drift = counts.into_iter().max_by_key(|&(d, c)| (c, -d.abs()))
            .filter(|&(_, c)| c >= 2 && c * 2 >= drifts.len()).map(|(d, _)| d);
    }
    resolver.run()
}

fn title_or_span(c: &Citation) -> &str { c.style.as_ref().map_or(c.span.text.as_str(), |s| s.text.as_str()) }

fn years_overlap(a: &[u16], b: &[u16]) -> bool { a.is_empty() || b.is_empty() || a.iter().any(|y| b.contains(y)) }

fn court_spellings(court: &crate::CourtRef) -> [String; 2] { [court.id.to_uppercase(), court.text.clone()] }

const LONGEST_REPORT: u64 = 350;

#[derive(Default)]
struct DoneState {
    full: Vec<(usize, usize)>,
    full_set: HashSet<usize>,
    case_by_volume: HashMap<String, Vec<(usize, usize)>>,
    leg_or_unknown: Vec<(usize, usize)>,
    leg_or_unknown_set: HashSet<usize>,
    leg_full: Vec<usize>,
    leg_refs: Vec<usize>,
    leg_by_root: HashMap<(PinpointKind, String), Vec<(usize, usize, bool)>>,
}

struct Resolver<'a, 't> {
    citations: &'a [Citation],
    text: Option<&'a str>,
    extents: &'a [crate::Extent],
    notes: Option<&'a [NoteRange]>,
    note_of: Vec<Option<usize>>,
    resolved: Vec<Option<Target>>,
    done: Vec<bool>,
    full_authority: Vec<usize>,
    authority_members: HashMap<usize, Vec<usize>>,
    reading_order: Option<Vec<usize>>,
    source_parts: &'a [SourcePart],
    source_urls: HashMap<Target, String>,
    source_origins: HashMap<Target, usize>,
    renumbered: bool,
    drift: Option<i64>,
    names: Vec<OnceCell<Vec<String>>>,
    name_words: Vec<OnceCell<Vec<Vec<String>>>>,
    linking: &'a Linking,
    in_authority_list: HashSet<usize>,
    history_targets: HashSet<usize>,
    history_heads: HashMap<usize, Vec<usize>>,
    parallel_heads: HashMap<usize, usize>,
    ambiguous_indices: HashSet<usize>,
    note_citations: Vec<Vec<usize>>,
    note_parts: Vec<Vec<usize>>,
    part_note: Vec<Option<usize>>,
    idx: DoneState,
    authority_positions: HashMap<usize, Vec<usize>>,
    leg_target_counts: HashMap<Target, usize>,
    authority_table: &'t crate::authority_table::AuthorityTable,
    instrument_titles: HashMap<&'a str, Option<Target>>,
    named_leg_intros: HashMap<String, (usize, usize)>,
    bare_foundational_intros: HashMap<&'static str, (usize, usize)>,
    note_counts: HashMap<(u32, u32), usize>,
    note_counts_any_seq: HashMap<u32, usize>,
    authority_words_cache: RefCell<HashMap<usize, HashSet<String>>>,
    citation_part_cache: RefCell<Vec<Option<bool>>>,
    done_full_by_hash: RefCell<(usize, HashMap<u64, Vec<(usize, usize)>>)>,
    noted_full_by_words: OnceCell<HashMap<Vec<String>, Vec<(usize, usize)>>>,
    prior_statute_words: OnceCell<Vec<PriorStatuteWord>>,
    positions: Option<HashMap<usize, usize>>,
    need_urls: bool,
    has_ibid_or_short: bool,
    has_record_readers: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum PartRole { Authority, Reference, OpaqueWork, SubordinateHistory, Prose }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum Target { Authority(usize), Source(usize) }

type Found = (Option<Target>, &'static str, Option<u64>);

struct PartState {
    history: History,
    previous: Option<usize>,
    seen: Vec<bool>,
    output: Vec<Resolution>,
}

impl<'a, 't> Resolver<'a, 't> {
    #[inline]
    pub(super) fn note_at(&self, pos: usize) -> Option<usize> { self.note_of.get(pos).copied().flatten() }

    pub(super) fn auth_member_slice<'s>(&'s self, auth: usize, fallback: &'s mut [usize; 1]) -> &'s [usize] {
        self.authority_members.get(&auth).map(Vec::as_slice).unwrap_or_else(|| match self.position_of(auth) {
            Some(p) => { fallback[0] = p; &fallback[..] }
            None => &[],
        })
    }

    #[inline]
    pub(super) fn position_of(&self, index: usize) -> Option<usize> {
        match &self.positions {
            None => (index < self.citations.len()).then_some(index),
            Some(map) => map.get(&index).copied(),
        }
    }

    fn names(&self, position: usize) -> &[String] {
        self.names[position].get_or_init(|| candidate_names(&self.citations[position]))
    }

    fn name_words(&self, position: usize) -> &[Vec<String>] {
        self.name_words[position].get_or_init(|| self.names(position).iter().map(|n| words(n)).collect())
    }

    fn renumbering(&self) -> Vec<i64> {
        let Some(notes) = self.notes else { return Vec::new(); };
        if !self.citations.iter().any(|c| c.form == Form::Supra && c.fields.note.is_some()) { return Vec::new(); }
        let rank = self.reading_rank(notes);
        let (mut by_name, mut numbered) = (HashMap::<String, Vec<(usize, u64)>>::default(), HashSet::default());
        for (at, other) in self.citations.iter().enumerate() {
            let Some(note) = (other.form == Form::Full).then(|| self.note_of[at]).flatten() else { continue };
            let note_num = u64::from(notes[note].number);
            numbered.insert(note_num);
            for raw in [other.explicit_short_name.as_deref(), other.short_name.as_deref()].into_iter().flatten() {
                let entry = by_name.entry(legal_text::fold(raw)).or_default();
                if entry.last().is_none_or(|&(p, _)| p != at) { entry.push((at, note_num)); }
            }
        }
        let mut drifts = Vec::new();
        for (at, citation) in self.citations.iter().enumerate() {
            let Some(written) = (citation.form == Form::Supra).then(|| citation.fields.note.map(u64::from)).flatten()
                .filter(|w| numbered.contains(w)) else { continue };
            let hint = legal_text::fold(&short_forms::supra_hint(written_text(citation), true));
            let Some(matches) = (!hint.is_empty()).then(|| by_name.get(&hint)).flatten() else { continue };
            let pos_rank = rank(at);
            if let Some(c) = Unique::by_eq(matches.iter().filter(|&&(o, _)| rank(o) < pos_rank).map(|&(_, n)| n))
                .one().filter(|&c| c != written)
            { drifts.push(c as i64 - written as i64); }
        }
        drifts
    }

    fn reading_rank<'n>(&'n self, notes: &'n [NoteRange]) -> impl Fn(usize) -> (usize, u8, u32, i64, usize) + 'n {
        let any_anchored = notes.iter().any(|n| n.anchor.is_some());
        let effective_anchors = if any_anchored {
            let mut anchors: Vec<usize> = notes.iter().map(|n| n.anchor.unwrap_or(n.start)).collect();
            let mut ordered: Vec<usize> = (0..notes.len()).filter(|&i| notes[i].anchor.is_some() || notes[i].number != u32::MAX).collect();
            ordered.sort_by_key(|&i| (notes[i].sequence, notes[i].number, notes[i].start, i));
            let mut last = 0usize;
            for i in ordered { if let Some(a) = notes[i].anchor { last = a; } else { anchors[i] = last; } }
            anchors
        } else { Vec::new() };
        let unanchored_prefix = if !any_anchored {
            let mut by_end: Vec<_> = notes.iter().filter(|n| n.number != u32::MAX && n.sequence != u32::MAX)
                .map(|n| (n.end, (n.sequence, n.number, n.end))).collect();
            by_end.sort_unstable_by_key(|&(e, k)| (e, k));
            let mut best = (0u32, 0u32, 0usize);
            for (i, (_, key)) in by_end.iter_mut().enumerate() { if i == 0 || *key > best { best = *key; } else { *key = best; } }
            by_end
        } else { Vec::new() };
        move |position: usize| {
            let start = self.citations[position].span.start;
            if any_anchored {
                match self.note_of[position] {
                    Some(note) => (effective_anchors[note], 1, notes[note].sequence, notes[note].number as i64, start),
                    None => (start, 0, 0, -1, start),
                }
            } else {
                let (seq, num) = match self.note_of[position] {
                    Some(note) => (notes[note].sequence, notes[note].number as i64),
                    None => unanchored_prefix.partition_point(|&(e, _)| e <= start).checked_sub(1)
                        .map_or((0, -1), |i| { let (s, n, _) = unanchored_prefix[i].1; (s, n as i64) }),
                };
                (0, 0, seq, num, start)
            }
        }
    }

    fn order(&self) -> Vec<usize> {
        if let Some(order) = &self.reading_order { return order.clone(); }
        let mut order: Vec<_> = (0..self.citations.len()).collect();
        if let Some(notes) = self.notes {
            let rank = self.reading_rank(notes);
            order.sort_by_key(|&pos| rank(pos));
        } else { order.sort_by_key(|&pos| self.citations[pos].span.start); }
        order
    }

    fn run(mut self) -> Vec<Resolution> {
        let mut history = History::default();
        history.track_by_target = self.notes.is_some();
        let mut st = PartState { history, previous: None, seen: vec![false; self.citations.len()], output: Vec::new() };
        let note_count = self.notes.map_or(0, <[_]>::len);
        let has_anchors = self.notes.is_some_and(|ns| ns.iter().any(|n| n.anchor.is_some()));
        let mut empty_notes: Vec<usize> = (0..note_count).filter(|&n| self.note_citations[n].is_empty()).collect();
        if self.reading_order.is_none() {
            if let Some(ns) = self.notes { empty_notes.sort_by_key(|&n| (ns[n].sequence, ns[n].number, n)); }
        }
        let (mut empty_cursor, mut handled_notes) = (0usize, vec![false; note_count]);
        for position in self.order() {
            if st.seen[position] { continue; }
            if self.in_authority_list.contains(&self.citations[position].index) {
                if self.citations[position].form == Form::Full {
                    self.process_citation(position, &mut st.history, &mut None, &mut st.output, None, true);
                } else { st.output.push(Resolution::none(self.citations[position].index, "authority_list")); }
                st.seen[position] = true;
                continue;
            }
            if let Some(note) = self.note_of[position].filter(|_| !self.source_parts.is_empty()) {
                while let Some(&other) = empty_notes.get(empty_cursor) {
                    let before = match self.notes.filter(|_| self.reading_order.is_none()) {
                        Some(ns) => (ns[other].sequence, ns[other].number) < (ns[note].sequence, ns[note].number),
                        None => other < note,
                    };
                    if !before { break; }
                    empty_cursor += 1;
                    self.dispatch_note(other, has_anchors, &mut handled_notes, &mut st);
                }
                self.dispatch_note(note, has_anchors, &mut handled_notes, &mut st);
            } else {
                let record_full = self.source_parts.is_empty() || self.note_of[position].is_none();
                self.process_citation(position, &mut st.history, &mut st.previous, &mut st.output, None, record_full);
                st.seen[position] = true;
            }
        }
        if !self.source_parts.is_empty() {
            for &note in &empty_notes[empty_cursor..] { self.dispatch_note(note, has_anchors, &mut handled_notes, &mut st); }
        }
        st.output.sort_by_key(|r| r.index);
        st.output
    }

    fn dispatch_note(&mut self, note: usize, has_anchors: bool, handled: &mut [bool], st: &mut PartState) {
        if std::mem::replace(&mut handled[note], true) { return; }
        let saved = has_anchors.then_some(st.previous);
        self.process_note(note, st);
        if let Some(prev) = saved { st.previous = prev; }
    }

    fn process_note(&mut self, note: usize, state: &mut PartState) {
        let part_indices = &self.note_parts[note];
        let mut parts: Vec<_> = part_indices.iter().map(|&i| (self.source_parts[i].start, 0u8, i)).collect();
        let parts_sorted = part_indices.windows(2).all(|w| self.source_parts[w[0]].start <= self.source_parts[w[1]].start);
        parts.extend(self.note_citations[note].iter().copied().filter(|&pos| {
            let c = &self.citations[pos];
            let in_part = |p: usize| self.source_parts[p].start <= c.span.start && c.span.end <= self.source_parts[p].end;
            if parts_sorted && part_indices.len() > 4 {
                let idx = part_indices.partition_point(|&p| self.source_parts[p].start <= c.span.start);
                !part_indices[..idx].iter().rev().take_while(|&&p| c.span.start < self.source_parts[p].end).any(|&p| in_part(p))
                    && idx.checked_sub(1).is_none_or(|i| !in_part(part_indices[i]))
            } else { !part_indices.iter().any(|&p| in_part(p)) }
        }).map(|pos| (self.citations[pos].span.start, 1u8, pos)));
        parts.sort_unstable();
        let prior_records = state.history.records.len();
        state.history.note_sources.clear();
        state.history.principal = None;
        let mut paren_depth = 0i32;
        for (_, event, index) in parts {
            if event == 0 {
                self.process_part(note, index, prior_records, paren_depth > 0, state);
                paren_depth = fold_paren_depth(paren_depth, self.source_parts[index].text.as_bytes());
            } else if !state.seen[index] {
                self.process_citation(index, &mut state.history, &mut state.previous, &mut state.output, None, true);
                state.seen[index] = true;
                if self.citations[index].form == Form::Full { state.history.note_sources.push(self.resolved[index]); }
            }
        }
        let history = &mut state.history;
        history.previous_note_sources = history.note_sources.clone();
        history.last_part_target = history.note_sources.first().map(|first| {
            if history.note_sources.iter().all(|t| t == first) { *first } else { None }});
        history.last_part_sequence = self.notes.expect("owned note")[note].sequence;
        history.previous_note_records = (prior_records, history.records.len());
    }

    fn process_part(&mut self, note: usize, part_index: usize, prior_records: usize, in_parens: bool, state: &mut PartState) {
        let sibling = state.history.note_sources.last().copied();
        let (part, range) = (&self.source_parts[part_index], &self.notes.expect("owned note")[note]);
        let fields = &part.fields;
        let note_cites = &self.note_citations[note];
        let hi = note_cites.partition_point(|&pos| self.citations[pos].span.start < part.end);
        let lo = note_cites[..hi].partition_point(|&pos| self.citations[pos].span.start < part.start);
        let (mut bare, mut positions) = (Vec::new(), Vec::new());
        for &pos in &note_cites[lo..hi] {
            let c = &self.citations[pos];
            if !state.seen[pos] && c.span.end <= part.end {
                if is_bare_locator(c) { bare.push(pos); } else { positions.push((c.span.start, pos)); }
            }
        }
        let (bare, positions) = (&bare, &mut positions);
        if positions.is_empty() && note_cites[..hi].iter().rev().any(|&p| {
            let c = &self.citations[p];
            !is_bare_locator(c) && part.start < c.span.end
        }) { return; }
        let mut ref_form = short_forms::reference_form(&part.text);
        let full: Vec<_> = if positions.is_empty() {
            Vec::new()
        } else {
            positions.sort_unstable();
            let web = |p: usize| self.citations[p].authority == Authority::Webpage;
            if positions.iter().any(|&(_, p)| self.citations[p].form == Form::Full && !web(p)) {
                positions.retain(|&(_, p)| {
                    let kept = self.citations[p].form != Form::Full || !web(p);
                    if !kept { state.seen[p] = true; }
                    kept});
            }
            let signal = |words: &str| short_forms::strip_signals(strip_note_number(words)).trim().is_empty();
            if ref_form.is_none() && positions.first().is_some_and(|&(_, p)| {
                self.citations[p].form == Form::Ibid
                    && (part.text.get(..self.citations[p].span.start.saturating_sub(part.start)).is_some_and(signal)
                        || !short_forms::ibid_hint(strip_note_number(&part.text)).is_empty())
            }) { ref_form = Some(Form::Ibid); }
            positions.iter().map(|&(_, p)| &self.citations[p]).filter(|c| c.form == Form::Full && !cites_record(c)).collect()
        };
        let own_url = if self.need_urls {
            #[cfg(feature = "canada")]
            let fallback = crate::url::source_fallback(&full, fields, part)
                .filter(|(i, _)| full.iter().any(|c| c.index == *i && !c.is_ambiguous()));
            #[cfg(not(feature = "canada"))]
            let fallback: Option<(usize, String)> = None;
            let explicit = ref_form.is_none() && !fields.link_candidate.is_empty()
                && !fields.link_candidate.eq_ignore_ascii_case("other")
                && !(fallback.is_some() && prefers_fallback(&fields.kind, &part.text));
            #[cfg_attr(not(feature = "canada"), allow(unused_mut))]
            let mut url = part.resolved_url.clone().or_else(|| if explicit { Some(fields.link_candidate.clone()) }
                else { fallback.as_ref().map(|(_, u)| u.clone()) });
            #[cfg(feature = "canada")]
            if let Some(u) = &mut url {
                if part.resolved_url.is_none() { *u = crate::url::source_first_pinpoint(u, &fields.pinpoint_fragments); }
            }
            url
        } else { None };
        let titled = |pos: usize| {
            let Some(before) = part.text.get(..self.citations[pos].full_span.start.saturating_sub(part.start)) else { return false };
            QUOTE_PAIRS.into_iter().enumerate().any(|(idx, (open_ch, close_ch))| {
                let min_words = if idx >= 2 { 2 } else { 0 };
                let Some(close) = before.rfind(close_ch) else { return false };
                let Some(open) = before[..close].rfind(open_ch) else { return false };
                before[..open].trim_end().ends_with(',') && before[close..].chars().skip(1).any(char::is_alphanumeric)
                    && (min_words == 0 || before[open..close].split_whitespace().count() >= min_words)
            })
        };
        let passing = full.is_empty() && !positions.is_empty() && positions.iter().all(|&(_, p)| titled(p));
        let target_full: Vec<_> = full.iter().copied().filter(|c| !embedded_in_part_title(part, c)).collect();
        let unparsed_secondary = ref_form.is_none() && !passing && target_full.is_empty() && !positions.is_empty()
            && ((!full.is_empty()) || is_unparsed_secondary_work(part, positions, self.citations));
        let own_target = if ref_form.is_none() || passing {
            if target_full.is_empty() {
                ((positions.is_empty() || passing || unparsed_secondary) && !fields.reasons.iter().any(|r| r == "embedded_second_source"))
                    .then_some(Target::Source(part_index))
            } else {
                unique_resource(positions.iter().filter(|&&(_, p)| self.citations[p].form == Form::Full && !embedded_in_part_title(part, &self.citations[p]))
                    .map(|&(_, p)| (!self.citations[p].is_ambiguous() && !cites_record(&self.citations[p])).then_some(self.full_authority[p])))
                    .map(Target::Authority)
            }
        } else { None };
        if let Some(target) = own_target {
            self.source_origins.entry(target).or_insert(part_index);
            if let Some(url) = own_url.filter(|u| !u.is_empty() && !u.eq_ignore_ascii_case("other")) {
                self.source_urls.entry(target).or_insert(url);
            }
        }
        let several = !positions.is_empty() && (positions.len() > 1 || positions.iter().any(|&(_, p)| self.citations[p].form == Form::Supra && self.citations[p].style.is_some()));
        let parallel = !positions.is_empty() && full.len() == positions.len() && matches!(own_target, Some(Target::Authority(_)));
        let several_full = several && !parallel && positions.iter().any(|&(_, p)| self.citations[p].form == Form::Full);
        let part_result = self.resolve_part_reference(part, range, &state.history, state.previous, sibling, positions, ref_form, prior_records, several);
        let part_slice = |from: usize, to: usize| part.text.get(from.saturating_sub(part.start)..to.saturating_sub(part.start));
        for (idx, &(_, position)) in positions.iter().enumerate() {
            let citation = &self.citations[position];
            let own = match citation.form {
                Form::Supra if several => Some(self.part_supra(part, positions, &state.history, prior_records, range.sequence, Some(position))),
                Form::Ibid => idx.checked_sub(1).map(|i| positions[i].1).map(|other| {
                    let between = part_slice(self.citations[other].full_span.end, citation.span.start).unwrap_or("");
                    let names = ibid_names_in(between);
                    if !names.is_empty() { return Self::ibid_named_result(&names, &state.history, state.history.scope_all()); }
                    let start = citation.span.start.saturating_sub(part.start);
                    let tail = part.text.get(start..).unwrap_or("");
                    let end = positions[idx + 1..].iter().find(|&&(s, _)| s > citation.span.start)
                        .map_or(tail.len(), |&(s, _)| s.saturating_sub(part.start)).min(tail.len());
                    if let Some(f) = self.ibid_from_notes(&tail[..end], &state.history, prior_records, Some(range.sequence), Some(position)) {
                        return f;
                    }
                    if between.split_once(';').is_some_and(|(_, after)| crate::text::has_year_bytes(after.as_bytes())
                        || after.split(['"', '\u{201c}', '\u{2018}']).nth(1).is_some_and(|q| q.len() >= 10))
                    { return (None, "ibid_intervening_authority", None); }
                    match self.resolved[other] {
                        Some(t) if self.ibid_locator_conflict(&citation.pinpoints, &t) => (None, "ibid_locator_conflict", None),
                        Some(t) => (Some(t), "ibid_previous", None),
                        None => (None, "ibid_after_unresolved", None),
                    }
                }),
                _ => None,
            };
            let found = own.or_else(|| matches!(citation.form, Form::Supra | Form::Ibid).then_some(part_result).flatten());
            self.process_citation(position, &mut state.history, &mut state.previous, &mut state.output, found, several_full && citation.form == Form::Full);
            state.seen[position] = true;
        }
        for &position in bare.iter() {
            self.process_citation(position, &mut state.history, &mut state.previous, &mut state.output, None, false);
            state.seen[position] = true;
        }
        self.record_part(note, part, range, part_index, in_parens, positions, &full, ref_form, own_target, part_result, several_full, passing, &mut state.history);
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_part_reference(&self, part: &crate::source::SourcePart, range: &NoteRange, history: &History,
        previous: Option<usize>, sibling: Option<Option<Target>>, positions: &[(usize, usize)],
        ref_form: Option<Form>, prior_records: usize, several: bool) -> Option<Found> {
        let part_result = match ref_form? {
            Form::Supra if several => return None,
            Form::Supra => self.part_supra(part, positions, history, prior_records, range.sequence,
                positions.iter().map(|&(_, p)| p).find(|&p| self.citations[p].form == Form::Supra)),
            Form::Ibid => {
                let ibid_hint = short_forms::ibid_hint(strip_note_number(&part.text));
                if !ibid_hint.is_empty() { return Some(Self::ibid_named_result(&[ibid_hint], history, history.scope_prev_note())); }
                let ibid_pos = positions.iter().map(|&(_, p)| p).find(|&p| self.citations[p].form == Form::Ibid);
                if let Some(f) = self.ibid_from_notes(&part.text, history, prior_records, Some(range.sequence), ibid_pos) { f }
                else {
                    let first_prior = positions.first().map(|&(_, p)| &self.citations[p])
                        .filter(|c| c.form == Form::Ibid).and_then(|c| part.text.get(..c.span.start.saturating_sub(part.start)));
                    let prior_names = first_prior.map(ibid_names_in).unwrap_or_default();
                    let named = Self::ibid_named_result(&prior_names, history, history.scope_prev_note());
                    let tail_unmatched = !prior_names.is_empty() && first_prior.is_some_and(|p| p.trim_end().ends_with(','));
                    if named.0.is_some() || tail_unmatched { named }
                    else if let Some((t, _)) = history.passed_history.as_ref()
                        .filter(|(_, cs)| cs.iter().any(|c| part.text.contains(&format!("({c})"))))
                    { (*t, "ibid_history", None) } else {
                        let before_ibid = first_prior.unwrap_or("");
                        let intervening_cite = before_ibid.as_bytes().windows(5).enumerate().any(|(i, w)| {
                            w[4] == b')' && matches!(w[0], b'1' | b'2') && crate::text::is_year_bytes(&w[..4])
                                && before_ibid[..i].rfind('(').is_some_and(|open| i - open <= 40)});
                        let same_seq = history.last_part_sequence == range.sequence;
                        let prior = (!intervening_cite)
                            .then(|| sibling.or_else(|| history.last_part_target.filter(|_| same_seq))).flatten();
                        let mut result = if intervening_cite { (None, "ibid_intervening_authority") }
                            else if let Some(target) = prior {
                                let r = if target.is_none() { "ibid_after_unresolved" }
                                    else if sibling.is_some() { "ibid_previous" } else { "ibid_previous_note" };
                                (target, r)
                            } else if self.reading_order.is_some() && previous.is_some_and(|p| self.note_of[p].is_none()) {
                                positions.first().map_or((None, "ibid_no_previous"), |&(_, p)| self.previous_citation(p, previous))
                            } else { (None, "ibid_no_previous") };
                        let pins: &[crate::model::Pinpoint] = ibid_pos.map_or(&[], |p| &self.citations[p].pinpoints);
                        if result.0.is_none() && sibling.is_none() && !pins.is_empty() && same_seq {
                            let works: HashSet<_> = history.previous_note_sources.iter().flatten().collect();
                            let fitting: Vec<_> = works.iter().copied().filter(|w| self.locator_fits(pins, w, false)).collect();
                            if works.len() > 1 && fitting.len() == 1 { result = (Some(*fitting[0]), "ibid_locator"); }
                        }
                        if result.0.as_ref().is_some_and(|t| self.ibid_locator_conflict(pins, t)) {
                            result = (None, "ibid_locator_conflict");
                        }
                        (result.0, result.1, None)
                    }
                }
            }
            _ => return None,
        };
        let (target, reason, note) = part_result;
        Some(match target.and_then(|t| self.history_named(&t, &part.text)) {
            Some(named) => (Some(named), "history_court", note), None => (target, reason, note),
        })
    }

    fn ibid_from_notes(
        &self, text: &str, history: &History, limit: usize, seq: Option<u32>, pos: Option<usize>,
    ) -> Option<Found> {
        (!short_forms::written_notes(text).is_empty()).then(|| self.resolve_supra_text(text, history, limit, seq, pos))
    }

    fn ibid_named_result(names: &[impl AsRef<str>], history: &History, sc: HScope) -> Found {
        let target = names.iter().find_map(|n| history.resolve_named(sc, n.as_ref()));
        (target, if target.is_some() { "ibid_named" } else { "ibid_named_unmatched" }, None)
    }

    fn fits_if_locators(&self, pins: &[crate::model::Pinpoint], target: &Target) -> bool {
        !self.linking.locators || self.locator_fits(pins, target, true)
    }

    fn ibid_locator_conflict(&self, pins: &[crate::model::Pinpoint], target: &Target) -> bool {
        self.linking.locators && !pins.is_empty() && self.source_origins.get(target).is_none_or(|&p| self.citation_part(p))
            && !self.locator_fits(pins, target, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn record_part(&self, note: usize, part: &crate::source::SourcePart, range: &NoteRange, part_index: usize, in_parens: bool,
        positions: &[(usize, usize)], full: &[&Citation], ref_form: Option<Form>, own_target: Option<Target>,
        part_result: Option<Found>, several_full: bool, passing: bool, history: &mut History) {
        let fields = &part.fields;
        let part_target = part_result.filter(|_| !passing).map_or_else(|| own_target.or_else(||
            unique_resource(positions.iter().map(|&(_, p)| self.resolved[p]))), |(t, _, _)| t);
        let mut short_form = (!fields.short_form.is_empty()).then(|| fields.short_form.clone()).or_else(||
            full.first().filter(|_| full.len() == 1).and_then(|c| c.explicit_short_name.clone().or_else(|| c.short_name.clone())));
        if self.linking.short_forms {
            short_form = short_form.map(|s| short_forms::clean_short_form(&s)).filter(|s| !s.is_empty());
        }
        let work_kind = full.first().map_or_else(|| crate::source::kind_authority(&fields.kind).unwrap_or(Authority::Unknown), |c| c.authority);
        let role = if ref_form.is_some() { PartRole::Reference }
            else if !full.is_empty() && full.iter().all(|c| self.is_history(note, part.start, c.index)) { PartRole::SubordinateHistory }
            else if in_parens || !self.is_source(part, positions, fields) { PartRole::Prose }
            else if full.is_empty() { PartRole::OpaqueWork } else { PartRole::Authority };
        if self.linking.short_forms && (role == PartRole::SubordinateHistory || in_parens) && !several_full && part.text.contains('[') {
            if let (Some(short), Some(principal)) = (short_form.clone(), history.principal) {
                let mut said: Vec<_> = short.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
                said.extend(short.split('(').skip(1).map(|i| legal_text::fold(i.split(')').next().unwrap_or(""))));
                let named_court = full.iter().flat_map(|c| c.court.iter())
                    .flat_map(|ct| [legal_text::fold(&ct.id), legal_text::fold(&ct.text)]).filter(|ct| ct.len() >= 2)
                    .any(|ct| said.contains(&ct));
                if !named_court {
                    history.set_record_short_form(principal, short);
                    short_form = None;
                }
            }
        }
        let record_target = if self.linking.name_matching && role == PartRole::Prose && !in_parens { None } else { part_target };
        if !several_full {
            let rec = self.source_record(Some(range), part.text.clone(), record_target, short_form, Some(part_index), work_kind);
            if let Some(t) = rec.target { history.target_parts.entry(t).or_default().push((rec.note, part_index)); }
            history.push_record(rec);
            if matches!(role, PartRole::Authority | PartRole::OpaqueWork) { history.principal = Some(history.records.len() - 1); }
        }
        if role == PartRole::SubordinateHistory {
            history.passed_history = Some((part_target, full.iter().flat_map(|c| c.court.iter().flat_map(court_spellings)).collect()));
            return;
        }
        if role == PartRole::Prose { return; }
        if ref_form.is_none() { history.passed_history = None; }
        history.note_sources.push(part_target);
    }

    fn process_citation(&mut self, position: usize, history: &mut History, previous: &mut Option<usize>,
        output: &mut Vec<Resolution>, found: Option<Found>, record_full: bool) {
        let citation = &self.citations[position];
        let range = self.note_of[position].and_then(|i| self.notes.map(|ns| &ns[i]));
        if citation.form == Form::Full {
            let (is_record, auth) = (cites_record(citation), self.full_authority[position]);
            self.resolved[position] = (!citation.is_ambiguous() && !is_record).then_some(Target::Authority(auth));
            self.done[position] = true;
            self.authority_positions.entry(auth).or_default().push(position);
            if !is_record {
                self.idx.full.push((auth, position));
                self.idx.full_set.insert(auth);
                if citation.authority == Authority::Case {
                    if let Some(vol) = citation.fields.volume.as_deref() {
                        self.idx.case_by_volume.entry(normal_number(vol)).or_default().push((auth, position));
                    }
                }
                if citation.authority.is_legislation() || citation.authority == Authority::Unknown {
                    self.idx.leg_or_unknown.push((auth, position));
                    self.idx.leg_or_unknown_set.insert(auth);
                }
            }
            if citation.authority.is_legislation() {
                self.record_leg_target(position, position, self.resolved[position], true);
            }
            if record_full && self.has_record_readers {
                history.push_record(self.source_record(range, citation.full_span.text.clone(), self.resolved[position],
                    citation.explicit_short_name.clone().or_else(|| citation.short_name.clone())
                        .or_else(|| citation.style.as_ref().map(|s| s.text.clone())), None, citation.authority));
            }
            if self.has_ibid_or_short && !(citation.authority == Authority::Webpage && citation.style.is_none()
                    && (citation.span.text.contains("perma.cc/") || citation.span.text.contains("web.archive.org/")))
                && !self.is_subordinate_body_citation(position, *previous)
            { *previous = Some(position); }
            return;
        }
        let written = written_text(citation);
        let (mut target, mut reason, note) = match found.or_else(|| self.defined_instrument(citation)) {
            Some(found) => found,
            None => match citation.form {
                Form::Ibid => {
                    let seq = range.map(|n| n.sequence);
                    if let Some(found) = self.notes.and_then(|_| {
                        self.ibid_from_notes(written, history, history.records.len(), seq, Some(position))
                    }) {
                        found
                    } else if !short_forms::written_notes(written).is_empty() {
                        (None, "supra_no_notes", None)
                    } else {
                        let (target, reason) = self.previous_citation(position, *previous);
                        if target.is_none() && reason == "ibid_named_unmatched" {
                            let gap = previous.and_then(|p| {
                                self.text.and_then(|t| t.get(cite_end(&self.citations[p])..citation.span.start))});
                            let names = gap.map(short_forms::ibid_names).unwrap_or_default();
                            let named = Self::ibid_named_result(&names, history, history.scope_all()).0
                                .filter(|t| self.fits_if_locators(&citation.pinpoints, t));
                            (named, if named.is_some() { "ibid_named" } else { "ibid_named_unmatched" }, None)
                        } else { (target, reason, None) }
                    }
                }
                Form::Supra if self.notes.is_none() => {
                    let name = reference_name(citation);
                    if !self.linking.name_matching && citation.span.text.bytes().any(|b| b.is_ascii_digit()) {
                        let explicit = name.as_deref().and_then(|n| history.resolve_exact_or_bracket(history.scope_all(), n));
                        if explicit.is_some() { (explicit, "short_form", None) } else if let Some(n) = name {
                            match self.resolve_table_alias(&n, position, false, false) {
                                crate::authority_table::AliasLookup::Unique(auth) => self.fit_target(citation, Target::Authority(auth), self.linking.locators),
                                crate::authority_table::AliasLookup::Ambiguous => (None, "ambiguous_name", None),
                                crate::authority_table::AliasLookup::None => {
                                    let (a, r) = self.by_name(position, Some(n), history, history.scope_all());
                                    (a.map(Target::Authority), if a.is_some() { r } else { "supra_no_notes" }, None)
                                }
                            }
                        } else { (None, "supra_no_notes", None) }
                    } else {
                        let (a, r) = self.by_name(position, name, history, history.scope_all());
                        (a.map(Target::Authority), r, None)
                    }
                }
                Form::Supra => self.resolve_supra_text(written, history, history.records.len(), range.map(|n| n.sequence), Some(position)),
                Form::Reference if citation.reasons.iter().any(|r| r.starts_with("short_form_")) => {
                    let sc = history.scope_all();
                    let t = citation.short_name.as_deref().and_then(|n| history.resolve_named(sc, n))
                        .filter(|t| self.fits_if_locators(&citation.pinpoints, t));
                    if t.is_some() { (t, "short_form", None) }
                    else { self.resolve_named_reference(position, history, sc, Some("short_form_unmatched")) }
                }
                Form::Reference if is_bare_locator(citation) => { let (t, r) = self.bare_locator_target(position, history); (t, r, None) }
                Form::Reference if is_bare_ref(citation)
                    || (citation.authority.is_legislation() && citation.style.as_ref().is_some_and(|s| is_generic_leg_noun(&s.text))) => {
                    let (a, r) = self.resolve_bare_legislation(position);
                    (a.map(Target::Authority), r, None)
                }
                Form::Reference => self.resolve_named_reference(position, history, history.scope_all(), None),
                Form::Short => { let (a, r) = self.short(position, history, history.scope_all(), *previous); (a.map(Target::Authority), r, None) }
                Form::Unknown => (None, "unknown_form", None),
                Form::Full => unreachable!(),
            },
        };
        if target.is_some_and(|t| citation.is_ambiguous() || matches!(t, Target::Authority(i) if self.ambiguous_indices.contains(&i))) {
            (target, reason) = (None, "ambiguous_authority");
        }
        if let Some(named) = target.and_then(|t| self.history_named(&t, &citation.full_span.text)) {
            (target, reason) = (Some(named), "history_court");
        }
        (self.resolved[position], self.done[position]) = (target, true);
        if let Some(t @ Target::Authority(auth)) = target {
            self.authority_positions.entry(auth).or_default().push(position);
            if let Some(auth_pos) = self.position_of(auth).filter(|&p| self.citations[p].authority.is_legislation()) {
                self.record_leg_target(position, auth_pos, Some(t), false);
            }
        }
        if self.has_ibid_or_short && !is_bare_locator(citation) && !has_reason(citation, "bare_provision_reference")
            && !(has_reason(citation, "defined_instrument_reference") && citation.pinpoints.is_empty())
            && !self.is_subordinate_body_citation(position, *previous)
        { *previous = Some(position); }
        let source_part = target.and_then(|t| self.source_origins.get(&t).copied());
        let url = self.need_urls.then(|| target.and_then(|t| self.source_urls.get(&t))
            .map(|u| short_forms::reanchor_reference(u, &citation.full_span.text))).flatten();
        let antecedent = match target { Some(Target::Authority(i)) => Some(i), _ => None };
        let target_part = target.filter(|_| !self.source_parts.is_empty()).and_then(|t| {
            let entries = history.target_parts.get(&t)?;
            let note = note.or_else(|| (citation.form == Form::Supra).then_some(citation.fields.note).flatten().map(u64::from));
            note.and_then(|num| entries.iter().rev().find(|&&(n, _)| n.is_some_and(|v| u64::from(v) == num)).map(|&(_, p)| p))
                .or_else(|| entries.last().map(|&(_, p)| p))});
        output.push(Resolution { index: citation.index, antecedent, url, source_part, target_part, reason });
        if record_full && self.has_record_readers {
            history.push_record(self.source_record(range, citation.full_span.text.clone(), target, citation.short_name.clone(), None, citation.authority));
        }
    }

    fn resolve_table_alias(
        &self, name: &str, at: usize, leg_only: bool, explicit_only: bool,
    ) -> crate::authority_table::AliasLookup {
        self.authority_table.resolve_alias_with(name, at, leg_only, explicit_only, |b| {
            let pos = (!self.in_authority_list.contains(&b.citation_index)).then(|| self.position_of(b.citation_index))??;
            if !self.done[pos] || cites_record(&self.citations[pos]) { return None; }
            let auth = if self.citations[pos].form == Form::Reference {
                match self.resolved[pos] { Some(Target::Authority(a)) => a, _ => self.citations[pos].index }
            } else { self.full_authority[pos] };
            Some((auth, b.ambiguous || self.citations[pos].is_ambiguous()))
        })
    }

    fn record_leg_target(&mut self, position: usize, auth_pos: usize, target: Option<Target>, is_full: bool) {
        let c = &self.citations[position];
        if let Some(t) = target.filter(|_| is_full || !is_bare_locator(c)) {
            *self.leg_target_counts.entry(t).or_default() += 1;
        }
        if !self.in_authority_list.contains(&c.index) {
            if is_full { self.idx.leg_full.push(position); }
            self.record_leg_ref(position, auth_pos);
            if is_full {
                if let Some(title) = instrument_title(&self.citations[position]) { self.instrument_titles.insert(title, target); }
            }
        }
    }

    fn fit_target(&self, citation: &Citation, target: Target, enforce_loc: bool) -> Found {
        if enforce_loc && !self.locator_fits(&citation.pinpoints, &target, true) { (None, "name_locator_mismatch", None) }
        else { (Some(target), "named_short_form", None) }
    }

    fn defined_instrument(&self, citation: &Citation) -> Option<Found> {
        if citation.form != Form::Reference { return None; }
        let is_leg = citation.authority.is_legislation();
        let ref_years = if is_leg { matchers::explicit_years(&citation.span.text) } else { Vec::new() };
        let auth_ok = |auth: usize, generic_noun: bool| -> bool {
            if !is_leg { return true; }
            if !ref_years.is_empty() {
                let mut fb = [0usize; 1];
                let members = self.auth_member_slice(auth, &mut fb);
                if !members.is_empty() {
                    let cand_years: Vec<u16> = members.iter().flat_map(|&pos| {
                        let c = &self.citations[pos];
                        matchers::explicit_years(&c.span.text).into_iter()
                            .chain(c.fields.year_number.and_then(|y| u16::try_from(y).ok()))
                    }).collect();
                    if !years_overlap(&ref_years, &cand_years) { return false; }
                }
            } else if citation.style.as_ref().map(|s| s.text.as_str()).or(citation.short_name.as_deref())
                .is_some_and(|name| matchers::contrasts_with_dated_version(self.text, cite_end(citation), name))
            { return false; }
            !(generic_noun && self.generic_alias_superseded_by_root(citation, auth))
        };
        if is_leg {
            if let Some(target) = instrument_title(citation).and_then(|t| self.instrument_titles.get(t)).copied() {
                if let Some(Target::Authority(auth)) = target { if !auth_ok(auth, false) { return None; } }
                return Some(target.map_or((None, "ambiguous_name", None), |t| self.fit_target(citation, t, true)));
            }
        }
        if is_leg && citation.short_name.as_deref().is_some_and(|s|
            crate::text::starts_ascii_ci(s, &["that ", "this ", "such ", "said ", "ce ", "cet ", "cette ", "ledit ", "ladite "]))
        { return None; }
        let is_short_ref = has_reason(citation, "short_form_mention") || has_reason(citation, "short_form_reference");
        if (is_leg && !has_reason(citation, "bare_act_reference")) || is_short_ref {
            let name = citation.short_name.as_deref().filter(|_| !is_leg)
                .or_else(|| citation.style.as_ref().map(|s| s.text.as_str())).or(citation.short_name.as_deref());
            if let Some(name) = name {
                let generic_noun = is_generic_leg_noun(name);
                use crate::authority_table::AliasLookup as AL;
                for explicit_only in [true, false] {
                    if !explicit_only && (!is_leg || generic_noun) { break; }
                    match self.resolve_table_alias(name, citation.span.start, is_leg, explicit_only) {
                        AL::Ambiguous if explicit_only && is_leg && !generic_noun => return Some((None, "ambiguous_name", None)),
                        AL::Unique(auth) if explicit_only && generic_noun && is_leg && self.generic_alias_superseded_by_root(citation, auth) => {
                            if let Some(local) = self.position_of(citation.index)
                                .and_then(|pos| self.unique_paragraph_legislation(pos, 1_000, |a| self.locator_fits(&citation.pinpoints, &Target::Authority(a), true)))
                                .filter(|&a| a != auth)
                            { return Some((Some(Target::Authority(local)), "bare_act_legislation", None)); }
                            break;
                        }
                        AL::Unique(auth) if auth_ok(auth, explicit_only && generic_noun) => {
                            let found = self.fit_target(citation, Target::Authority(auth), is_leg || self.linking.locators);
                            if (explicit_only && is_leg) || found.0.is_some() { return Some(found); }
                            break;
                        }
                        AL::None if explicit_only && is_leg && !generic_noun => continue,
                        _ => break,
                    }
                }
            }
        }
        (is_leg && has_reason(citation, "defined_instrument_reference")).then_some((None, "short_form_unmatched", None))
    }

    fn local_preceding(&self, position: usize, other: usize, max_gap: usize, no_blank: bool) -> bool {
        let (citation, other_end) = (&self.citations[position], cite_end(&self.citations[other]));
        if other_end > citation.span.start { return false; }
        match (self.note_at(position), self.note_at(other)) {
            (Some(a), Some(b)) => a == b,
            (None, None) => citation.span.start.saturating_sub(other_end) <= max_gap
                && self.text.and_then(|t| t.get(other_end..citation.span.start)).is_none_or(|b| {
                    (!no_blank || !crate::text::has_blank_line(b))
                        && !self.has_named_statute_in(other_end, citation.span.start, citation.pinpoints.first().map(|p| p.kind), None, &[], None)
                }),
            _ => false,
        }
    }

    fn resolve_named_reference(&mut self, position: usize, history: &History, sc: HScope, unmatched: Option<&'static str>) -> Found {
        let (authority, reason) = self.by_name(position, reference_name(&self.citations[position]), history, sc);
        if authority.is_some() { (authority.map(Target::Authority), reason, None) }
        else if matches!(reason, "no_match" | "ambiguous_name" | "generic_hint") { self.resolve_named_leg_intro(position, unmatched.unwrap_or(reason)) }
        else { (None, unmatched.unwrap_or(reason), None) }
    }

    fn resolve_named_leg_intro(&mut self, position: usize, reason: &'static str) -> Found {
        let citation = &self.citations[position];
        let Some(key) = (!self.in_authority_list.contains(&citation.index)).then(|| specific_legislation_key(citation)).flatten()
        else { return (None, reason, None); };
        let key_words: Vec<&str> = key.split_whitespace().collect();
        let key_has_act = key_words.iter().any(|&w| matches!(w, "act" | "acts" | "bill" | "statute" | "statutes"));
        if self.idx.leg_full.iter().any(|&other| self.name_words(other).iter().any(|nw| {
            key_words.iter().all(|kw| nw.iter().any(|w| w == kw))
                && (key_has_act || !nw.iter().any(|w| matches!(w.as_str(), "act" | "acts" | "bill")))
        })) { return (None, reason, None); }
        let found_intro = self.named_leg_intros.get(&key).copied().or_else(|| {
            if key_words.len() >= 2 {
                let key_is_undated_const = key_words.last() == Some(&"constitution");
                Unique::by(self.named_leg_intros.iter().filter_map(|(existing_key, &pair)| {
                    let ew: Vec<&str> = existing_key.split_whitespace().collect();
                    let paren_const = key_is_undated_const && self.text.is_some_and(|t| {
                        let fc = &self.citations[pair.1];
                        t[..fc.full_span.start].trim_end().ends_with('(') && t[fc.full_span.end..].trim_start().starts_with(')')
                    });
                    (!paren_const && ew.len() > key_words.len() && key_words.iter().all(|kw| ew.contains(kw))).then_some(pair)
                }), |a, b| a.0 == b.0).one()
            } else if key_words.len() == 1 && (3..=8).contains(&key.len()) {
                let raw = citation.style.as_ref().map_or("", |s| s.text.trim());
                raw.bytes().all(|b| b.is_ascii_uppercase()).then(|| {
                    Unique::by(self.named_leg_intros.values().copied().filter(|&(_, pos)| {
                        acronym_of(title_or_span(&self.citations[pos])) == raw
                    }), |a, b| a.0 == b.0).one()
                }).flatten()
            } else { None }});
        let Some((first_idx, first_pos)) = found_intro else {
            if !self.in_secondary_title(position) { self.named_leg_intros.insert(key, (citation.index, position)); }
            return (None, reason, None);
        };
        let (style_text, first_cite) = (citation.style.as_ref().map_or("", |s| s.text.as_str()), &self.citations[first_pos]);
        let (ref_years, first_years) = (matchers::explicit_years(&citation.span.text), matchers::explicit_years(&first_cite.span.text));
        let ok = years_overlap(&ref_years, &first_years) && same_prov_family(citation, first_cite)
            && citation.pinpoints.first().is_none_or(|p| self.citation_fits(p, first_cite, true))
            && !matchers::contrasts_with_dated_version(self.text, cite_end(citation), style_text);
        if ok { (Some(Target::Authority(first_idx)), "named_legislation_first", None) } else { (None, reason, None) }
    }

    fn in_secondary_title(&self, position: usize) -> bool {
        let Some(text) = self.text else { return false };
        let c = &self.citations[position];
        let (s, e) = (c.full_span.start.min(c.span.start), cite_end(c));
        let ls = crate::text::line_window_start(text, s, 220);
        let le = crate::text::line_window_end(text, e, 160);
        let before = &text[ls..s];
        let after = &text[e..le];
        // Embedded inside a single-line quoted article/chapter title (`'Traditional ... under Article 159 of the Constitution of Kenya'`).
        let open_q = before.rfind(|ch| QUOTE_PAIRS.iter().any(|&(o, _)| o == ch));
        let close_q = after.find(|ch| QUOTE_PAIRS.iter().any(|&(_, c)| c == ch));
        if let (Some(oq), Some(cq)) = (open_q, close_q) {
            let inner = &before[oq..];
            let has_close_before = inner.chars().skip(1).any(|ch| QUOTE_PAIRS.iter().any(|&(_, c)| c == ch));
            if !has_close_before && (s - (ls + oq)) + (e - s) + cq <= 220 { return true; }
        }
        // Secondary guide/commentary heading (`Guide on Article 2 of the European Convention on Human Rights`).
        let bt = before.trim_end();
        crate::text::ends_ascii_ci(bt, &["guide on", "commentary on", "comment on", "note on", "notes on"])
    }

    fn resolve_bare_legislation(&mut self, position: usize) -> (Option<usize>, &'static str) {
        let citation = &self.citations[position];
        let is_bare_prov = has_reason(citation, "bare_provision_reference");
        let fits = |auth: usize| self.locator_fits(&citation.pinpoints, &Target::Authority(auth), true);
        let lead_word = citation.style.as_ref().and_then(|s| {
            (s.start > citation.span.start).then(|| citation.span.text.get(..s.start - citation.span.start)
                .and_then(|l| l.split_whitespace().last())).flatten()});
        let (is_that, is_this) = (lead_word.is_some_and(|w| matches!(w, "that" | "those" | "same" | "said")),
            lead_word.is_some_and(|w| matches!(w, "this" | "these")));
        if !is_bare_prov && !is_that && !is_this {
            if let Some(style) = citation.style.as_ref() {
                let stripped = style.text.split_once(char::is_whitespace).and_then(|(h, r)| {
                    crate::text::matches_ascii_ci(h, &["said", "same", "amended", "principal", "relevant", "governing",
                        "applicable", "impugned", "present", "current"]).then_some(r.trim_start())});
                for cand in std::iter::once(style.text.as_str()).chain(stripped) {
                    if let crate::authority_table::AliasLookup::Unique(auth) = self.resolve_table_alias(cand, citation.span.start, true, true) {
                        if !self.generic_alias_superseded_by_root(citation, auth) && fits(auth) { return (Some(auth), "bare_act_legislation"); }
                    }
                }
            }
        }
        let pin_kind = citation.pinpoints.first().map(|p| p.kind);
        let ref_noun = title_or_span(citation).split_whitespace().last();
        let ref_noun_clean = ref_noun.map(|n| n.trim_end_matches(|c: char| !c.is_alphabetic()).to_ascii_lowercase());
        if is_bare_prov {
            if citation.pinpoints.iter().any(|p| p.first.contains('/')) { return (None, "no_match"); }
            if let Some((a, w)) = self.resolve_bare_provision_by_root(position, pin_kind, &fits) { return (Some(a), w); }
            if !self.linking.principal_statute { return (None, "no_match"); }
            let found = self.local_legislation(position, 120, true, true, false, false, fits);
            return (found, if found.is_some() { "bare_act_legislation" } else { "no_match" });
        }
        let bare_foundational_key = ["constitution", "charter", "convention", "covenant", "treaty"]
            .into_iter().find(|&k| ref_noun_clean.as_deref() == Some(k));
        let has_bare_foundational = bare_foundational_key.is_some_and(|k| self.bare_foundational_intros.contains_key(k));
        let mut matching_authorities: std::collections::BTreeSet<usize> = Default::default();
        if !has_bare_foundational {
            matching_authorities.extend(self.idx.leg_full.iter().copied()
                .filter(|&o| self.citations[o].span.start < citation.span.start && self.resolved[o].is_some() && self.legislation_fits(citation, o))
                .map(|o| self.full_authority[o]));
            matching_authorities.extend(self.named_leg_intros.values().copied()
                .filter(|&(_, pos)| self.citations[pos].span.start < citation.span.start && self.legislation_fits(citation, pos))
                .map(|(idx, _)| idx));
        }
        if matching_authorities.is_empty() {
            if let Some(key) = bare_foundational_key.filter(|_| !is_that && !is_this && !self.in_authority_list.contains(&citation.index)) {
                if let Some(&(first_idx, first_pos)) = self.bare_foundational_intros.get(key) {
                    let fc = &self.citations[first_pos];
                    if same_prov_family(citation, fc) && citation.pinpoints.first().is_none_or(|p| self.citation_fits(p, fc, true))
                        && !matchers::contrasts_with_dated_version(self.text, cite_end(citation), key)
                    { return (Some(first_idx), "foundational_legislation_first"); }
                } else if !self.has_named_statute_in(0, citation.span.start, pin_kind, ref_noun, &[], None) {
                    self.bare_foundational_intros.insert(key, (citation.index, position));
                }
            }
            return (None, "no_match");
        }
        if !is_that && !is_this && matching_authorities.len() == 1 {
            let only = matching_authorities.pop_first().unwrap();
            let near_ok = bare_foundational_key.is_some() || self.authority_positions.get(&only).is_some_and(|ps| {
                ps.iter().any(|&o| o != position && !self.in_authority_list.contains(&self.citations[o].index)
                    && !is_bare_ref(&self.citations[o]) && self.local_preceding(position, o, 6_000, false))});
            if near_ok && !self.has_prior_conflicting_statute(only, citation.span.start, pin_kind, ref_noun) && fits(only) {
                return (Some(only), "bare_act_legislation");
            }
            return self.resolve_bare_provision_by_root(position, pin_kind, &fits).map_or((None, "no_match"), |(a, w)| (Some(a), w));
        }
        if !self.linking.principal_statute {
            let found = if is_that { self.local_legislation(position, 350, true, true, true, false, &fits) }
                else { self.unique_paragraph_legislation(position, 350, &fits) };
            return found.map(|a| (Some(a), "bare_act_legislation"))
                .or_else(|| (!is_this).then(|| self.resolve_bare_provision_by_root(position, pin_kind, &fits)).flatten().map(|(a, w)| (Some(a), w)))
                .unwrap_or((None, "no_match"));
        }
        let found = self.local_legislation(position, 350, false, false, false, false, fits);
        (found, if found.is_some() { "bare_act_legislation" } else { "no_match" })
    }

    fn record_leg_ref(&mut self, position: usize, auth_pos: usize) {
        self.idx.leg_refs.push(position);
        let c = &self.citations[position];
        if c.pinpoints.is_empty() { return; }
        let bare = is_bare_ref(c);
        for key in c.pinpoints.iter().filter_map(provision_root_key) {
            let bucket = self.idx.leg_by_root.entry(key).or_default();
            if bucket.last().is_none_or(|&(p, _, _)| p != position) { bucket.push((position, auth_pos, bare)); }
        }
    }

    fn resolve_bare_provision_by_root(&self, position: usize, pin_kind: Option<PinpointKind>, fits: &impl Fn(usize) -> bool) -> Option<(usize, &'static str)> {
        let citation = &self.citations[position];
        let ref_roots: Vec<_> = citation.pinpoints.iter().filter_map(provision_root_key).collect();
        if ref_roots.is_empty() { return None; }
        let has_specific_root = ref_roots.iter().any(|(_, r)| r.contains('.')
            || r[..crate::text::count_digits(r.as_bytes(), 0, usize::MAX)].parse::<u32>().is_ok_and(|n| n >= 25));
        let (mut same_para, mut doc_roots, mut doc_latest) = (
            std::collections::BTreeSet::new(), std::collections::BTreeSet::new(), 0usize);
        for key in &ref_roots {
            let Some(entries) = self.idx.leg_by_root.get(key) else { continue };
            for &(other, auth_pos, is_bare) in entries {
                if is_bare || other == position || !self.legislation_fits(citation, auth_pos) { continue; }
                let other_end = cite_end(&self.citations[other]);
                if other_end > citation.span.start { continue; }
                let auth = self.full_authority[auth_pos];
                if self.local_preceding(position, other, 1_200, true) { same_para.insert(auth); }
                if has_specific_root && self.citations[auth_pos].authority != Authority::CourtRule {
                    doc_roots.insert(auth);
                    doc_latest = doc_latest.max(other_end);
                }
            }
        }
        let is_amendment_auth = |auth: usize| self.authority_members.get(&auth)
            .is_some_and(|ms| ms.iter().any(|&p| citation_title_has_any(&self.citations[p], &["amendment", "amending"])));
        let try_only = |set: &std::collections::BTreeSet<usize>, ok: bool, reason| {
            if ok && set.len() == 1 {
                let only = *set.iter().next().unwrap();
                if !is_amendment_auth(only) && fits(only) { return Some((only, reason)); }
            }
            None
        };
        try_only(&same_para, true, "bare_provision_same_root").or_else(|| {
            let in_range = citation.span.start.saturating_sub(doc_latest) <= 2_500;
            let clear = doc_roots.len() == 1 && (self.linking.principal_statute
                || !self.has_named_statute_in(doc_latest, citation.span.start, pin_kind, None, &[], doc_roots.iter().next().copied()));
            try_only(&doc_roots, in_range && clear, "bare_provision_root_affinity")
        })
    }

    fn generic_alias_superseded_by_root(&self, citation: &Citation, auth: usize) -> bool {
        let Some(entries) = citation.pinpoints.first().and_then(provision_root_key).and_then(|r| self.idx.leg_by_root.get(&r)) else { return false };
        if entries.iter().any(|&(p, ap, _)| self.full_authority[ap] == auth && self.citations[p].span.start < citation.span.start) { return false; }
        let auth_latest = self.authority_members.get(&auth).into_iter().flatten()
            .filter(|&&p| self.citations[p].span.start < citation.span.start).map(|&p| self.citations[p].span.end).max().unwrap_or(0);
        entries.iter().rev().any(|&(other, auth_pos, _)| {
            let c = &self.citations[other];
            self.full_authority[auth_pos] != auth && c.span.start > auth_latest && c.span.end < citation.span.start
                && citation.span.start.saturating_sub(c.span.end) <= 1_000
                && self.text.and_then(|t| t.get(c.span.end..citation.span.start)).is_none_or(|b| !crate::text::has_blank_line(b))
        })
    }

    #[inline]
    fn legislation_auth_pos(&self, other: usize) -> Option<usize> {
        let c = &self.citations[other];
        if c.form == Form::Full && c.authority.is_legislation() { Some(other) }
        else if let Some(Target::Authority(idx)) = self.resolved[other] { self.position_of(idx).filter(|&p| self.citations[p].authority.is_legislation()) }
        else { None }
    }

    fn unique_paragraph_legislation(&self, position: usize, max_gap: usize, fits: impl Fn(usize) -> bool) -> Option<usize> {
        self.local_legislation(position, max_gap, true, true, true, true, fits)
    }

    fn local_legislation(&self, position: usize, max_gap: usize, no_blank: bool, skip_bare: bool, require_unique: bool, whole_paragraph: bool, fits: impl Fn(usize) -> bool) -> Option<usize> {
        let citation = &self.citations[position];
        let my_note = self.note_at(position);
        let para_start = if whole_paragraph && my_note.is_none() {
            self.text.and_then(|t| t.get(..citation.span.start)).and_then(crate::text::rfind_blank_line_end).unwrap_or(0)
        } else { 0 };
        let (mut seen, mut best) = (std::collections::BTreeSet::new(), None::<(usize, usize)>);
        for &other in self.idx.leg_refs.iter().rev() {
            if other == position || (skip_bare && is_bare_ref(&self.citations[other])) { continue; }
            let other_end = cite_end(&self.citations[other]);
            if whole_paragraph {
                if self.note_at(other) != my_note || other_end > citation.span.start || self.citations[other].span.start < para_start { continue; }
            } else if !self.local_preceding(position, other, max_gap, no_blank) { continue; }
            let Some(auth_pos) = self.legislation_auth_pos(other).filter(|&p| self.legislation_fits(citation, p)) else { continue };
            let amended_by_subordinate = citation_title_has_any(&self.citations[other], &["amendment", "amending"])
                && self.text.and_then(|t| {
                    let s = self.citations[other].style.as_ref().map_or(self.citations[other].span.start, |st| st.start);
                    t.get(crate::text::window_start(t, s, 32)..s)
                }).is_some_and(|before| {
                    let b = before.trim_end();
                    let b = b.strip_suffix("the").or_else(|| b.strip_suffix("The")).map_or(b, str::trim_end);
                    crate::text::ends_ascii_ci(b, &["as amended by"])});
            if amended_by_subordinate { continue; }
            let auth = self.full_authority[auth_pos];
            if !whole_paragraph && !fits(auth) { continue; }
            if require_unique { seen.insert(auth); }
            if whole_paragraph && seen.len() > 1 { return None; }
            if best.is_none_or(|(pe, _)| other_end > pe) { best = Some((other_end, auth)); }
        }
        let (other_end, auth) = best?;
        if (require_unique && seen.len() != 1)
            || (whole_paragraph && (citation.span.start.saturating_sub(other_end) > max_gap || !fits(auth)
                || self.has_named_statute_in(para_start, citation.span.start, citation.pinpoints.first().map(|p| p.kind), None, &[], Some(auth))))
        { return None; }
        Some(auth)
    }

    fn legislation_fits(&self, reference: &Citation, candidate_pos: usize) -> bool {
        let candidate = &self.citations[candidate_pos];
        let is_bare_act = has_reason(reference, "bare_act_reference")
            || (has_reason(reference, "pre_of_named_source") && reference.style.as_ref().is_some_and(|s| !s.text.trim().contains(char::is_whitespace)));
        if !is_bare_act && !has_reason(reference, "bare_provision_reference") { return true; }
        if is_bare_act {
            let Some(raw_noun) = title_or_span(reference).split_whitespace().last() else { return true };
            let mut buf = [0u8; 16];
            let Some(noun) = ascii_lower_buf(raw_noun.trim_end_matches(|c: char| !c.is_alphabetic()), &mut buf) else { return true };
            return candidate_matches_leg_noun(candidate, noun, false).unwrap_or(true);
        }
        if reference.span.text.trim_start().get(..3).is_some_and(|h| h.eq_ignore_ascii_case("reg"))
            && !candidate_matches_leg_noun(candidate, "regulation", false).unwrap_or(false)
        { return false; }
        reference.pinpoints.first().is_none_or(|pin| self.citation_fits(pin, candidate, true))
    }

    pub(super) fn authority_words_contains(&self, auth: usize, lower_word: &str) -> bool {
        let mut cache = self.authority_words_cache.borrow_mut();
        cache.entry(auth).or_insert_with(|| {
            let mut fb = [0usize; 1];
            self.auth_member_slice(auth, &mut fb).iter().flat_map(|&p| {
                let c = &self.citations[p];
                [c.style.as_ref().map(|s| s.text.as_str()), Some(c.span.text.as_str())]
            }).flatten().flat_map(words).collect()
        }).contains(lower_word)
    }

    fn has_named_statute_in(&self, start_pos: usize, end_pos: usize, pin_kind: Option<PinpointKind>, ref_noun: Option<&str>, only_spans: &[(usize, usize)], only_auth: Option<usize>) -> bool {
        if self.text.is_none() || start_pos >= end_pos { return false; }
        let entries = self.prior_statute_words.get_or_init(|| self.text.map(index_prior_statute_words).unwrap_or_default());
        if entries.is_empty() { return false; }
        let noun_lower = ref_noun.map(|n| n.trim_end_matches(|c: char| !c.is_alphabetic()).to_ascii_lowercase());
        let first = entries.partition_point(|e| e.prev_off < start_pos);
        entries[first..].iter().take_while(|e| e.word_end <= end_pos).any(|e| {
            statute_word_compatible(e.kind, noun_lower.as_deref(), pin_kind)
                && !only_spans.iter().any(|&(s, end)| s <= e.prev_off && e.prev_off < end)
                && !only_auth.is_some_and(|auth| self.authority_words_contains(auth, &e.prev_lower))
        })
    }

    fn has_prior_conflicting_statute(&self, only: usize, before_pos: usize, pin_kind: Option<PinpointKind>, ref_noun: Option<&str>) -> bool {
        if self.text.is_none() { return false; }
        let only_spans: Vec<_> = self.authority_positions.get(&only).into_iter().flatten().copied().chain(self.position_of(only))
            .map(|i| &self.citations[i]).filter(|c| !self.in_authority_list.contains(&c.index))
            .map(|c| (c.full_span.start.min(c.span.start), cite_end(c))).collect();
        self.has_named_statute_in(0, before_pos, pin_kind, ref_noun, &only_spans, Some(only))
    }
}

pub(super) fn candidate_matches_leg_noun(candidate: &Citation, noun: &str, exclude_plural_acts: bool) -> Option<bool> {
    let has = |w: &str| citation_title_has_any(candidate, &[w]);
    Some(match noun {
        "constitution" => has("constitution") && !citation_title_has_any(candidate, &["order", "ordinance", "bill", "amendment"]),
        "charter" | "charte" => citation_title_has_any(candidate, &["charter", "charte"]),
        "treaty" => candidate.authority == Authority::Treaty || has("treaty"),
        "directive" => has("directive") && !citation_title_has_any(candidate, &["regulation", "regulations", "act", "order"]),
        "convention" | "covenant" | "protocol" | "bill" | "order" => has(noun),
        "regulation" | "regulations" => candidate.authority == Authority::Regulation || citation_title_has_any(candidate, &["regulation", "regulations"]),
        "rule" | "rules" => candidate.authority == Authority::CourtRule || citation_title_has_any(candidate, &["rule", "rules"]),
        "ordinance" => citation_title_has_any(candidate, &["ordinance", "ordinances"]),
        "code" => candidate.format == Some(Format::Code) || has("code"),
        "act" | "statute" | "law" => candidate.authority == Authority::Statute
            && !citation_title_has_any(candidate, &["directive", "regulation", "regulations", "rule", "rules"])
            && (!exclude_plural_acts || !has("acts")) && (has(noun) || !citation_title_has_any(candidate, &[
                "code", "crpc", "cpc", "ipc", "ppc", "ordinance", "constitution", "charter", "treaty", "convention",
            ])),
        _ => return None,
    })
}

#[inline]
fn is_bare_ref(c: &Citation) -> bool {
    c.reasons.iter().any(|r| matches!(r.as_str(), "bare_provision_reference" | "bare_act_reference"))
}
#[inline] fn cite_end(c: &Citation) -> usize { c.full_span.end.max(c.span.end) }
#[inline]
fn same_prov_family(a: &Citation, b: &Citation) -> bool {
    !matches!((a.pinpoints.first().map(|p| p.kind), b.pinpoints.first().map(|p| p.kind)),
        (Some(PinpointKind::Article), Some(PinpointKind::Section | PinpointKind::Subsection))
        | (Some(PinpointKind::Section | PinpointKind::Subsection), Some(PinpointKind::Article)))
}
#[inline]
pub(super) fn written_text(c: &Citation) -> &str {
    if c.full_span.text.is_empty() { &c.span.text } else { &c.full_span.text }
}

fn specific_legislation_key(c: &Citation) -> Option<String> {
    if c.form != Form::Reference || !c.authority.is_legislation() || is_bare_ref(c) { return None; }
    let raw = c.style.as_ref()?.text.trim().trim_matches(|ch: char| matches!(ch, ',' | '.' | ';' | ':' | '(' | ')'));
    let trimmed = raw.strip_prefix("the ").or_else(|| raw.strip_prefix("The ")).unwrap_or(raw).trim();
    if trimmed.is_empty() { return None; }
    if has_reason(c, "pre_of_named_source") && (3..=6).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_alphabetic())
        && trimmed.bytes().filter(u8::is_ascii_uppercase).count() >= 2 && !crate::find::is_non_statute_acronym(trimmed)
    { return Some(trimmed.to_ascii_lowercase()); }
    let mut ws = names::words(trimmed);
    authorities::normalize_leg_words(&mut ws);
    if ws.len() < 2 { return None; }
    let is_subdiv = |w: &str| crate::text::in_word_list("resolve_subdiv_words", w);
    if ws.windows(2).any(|p| matches!(p[1].as_str(), "to" | "of") && is_subdiv(&p[0]))
        || (is_subdiv(&ws[0]) && ws[1..].iter().any(|w| matches!(w.as_str(), "to" | "of")))
    { return None; }
    let is_leg_noun = |w: &str| matches!(w, "charte" | "loi" | "covenant" | "proclamation")
        || (w != "agreement" && is_leg_inst_word(w));
    let is_generic = |w: &str| w.bytes().all(|b| b.is_ascii_digit()) || crate::text::in_word_list("resolve_stop_words", w);
    (ws.iter().any(|w| is_leg_noun(w)) && ws.iter().any(|w| w.len() >= 3 && !is_leg_noun(w) && !is_generic(w)))
        .then(|| authorities::canonical_leg_title(&ws))
}

pub(super) fn ibid_names_in(between: &str) -> Vec<String> {
    if !between.bytes().any(|b| b.is_ascii_alphabetic() || b >= 0x80) { return Vec::new(); }
    if between.contains('\n') && strip_note_number(between.rsplit('\n').next().unwrap_or("")).trim().is_empty() {
        return Vec::new();
    }
    let names = short_forms::ibid_names(between);
    if !names.is_empty() { return names; }
    let line = strip_note_number(between.rsplit('\n').next().unwrap_or(between));
    let names = short_forms::ibid_names(line);
    if !names.is_empty() { return names; }
    if let Some((_, tail)) = line.rsplit_once(". ") {
        let trimmed = tail.trim_end();
        if trimmed.ends_with(',') && trimmed.chars().any(char::is_uppercase) { return short_forms::ibid_names(tail); }
    }
    Vec::new()
}

const QUOTE_PAIRS: [(char, char); 4] = [('\u{201c}', '\u{201d}'), ('"', '"'), ('\u{2018}', '\u{2019}'), ('\'', '\'')];

fn embedded_in_part_title(part: &SourcePart, citation: &Citation) -> bool {
    if !matches!(citation.authority, Authority::Case) && !citation.authority.is_legislation() { return false; }
    let rel_start = citation.full_span.start.saturating_sub(part.start);
    let rel_end = citation.full_span.end.saturating_sub(part.start);
    let (Some(before), Some(after)) = (part.text.get(..rel_start), part.text.get(rel_end..)) else { return false };
    let in_quotes = QUOTE_PAIRS.into_iter().any(|(open, close)| {
        before.rfind(open).is_some_and(|oq| !before[oq + open.len_utf8()..].contains(close) && after.contains(close))});
    if in_quotes { return true; }
    citation.authority.is_legislation() && crate::text::starts_ascii_ci(
        short_forms::strip_signals(strip_note_number(before)).trim_start(),
        &["explanatory memorandum", "explanatory note", "commentary on", "guide on", "report on", "review of"],
    )
}

fn is_unparsed_secondary_work(part: &SourcePart, positions: &[(usize, usize)], citations: &[Citation]) -> bool {
    if !positions.iter().all(|&(_, p)| citations[p].form == Form::Reference) { return false; }
    let stripped = short_forms::strip_signals(strip_note_number(&part.text)).trim();
    if stripped.is_empty() { return false; }
    let total_cite_len: usize = positions.iter().map(|&(_, p)| {
        let c = &citations[p];
        c.full_span.end.max(c.span.end).saturating_sub(c.full_span.start.min(c.span.start))
    }).sum();
    if total_cite_len.saturating_mul(3) >= stripped.len() { return false; }
    if short_forms::names_year(&part.text) || crate::text::contains_ascii_ci(&part.text, b"[hereinafter")
        || crate::text::contains_ascii_ci(&part.text, b"(hereinafter")
        || QUOTE_PAIRS[..3].iter().any(|&(o, c)| part.text.find(o).and_then(|i| part.text[i + o.len_utf8()..].find(c)).is_some_and(|n| n >= 10))
        || positions.iter().all(|&(_, p)| part.text.get(..citations[p].span.start.saturating_sub(part.start))
            .is_some_and(|b| paren_depth_bytes(b.as_bytes()) > 0))
    { return true; }
    let first_start = positions.iter().map(|&(_, p)| citations[p].full_span.start.min(citations[p].span.start)).min().unwrap_or(part.start);
    let prefix = short_forms::strip_signals(strip_note_number(part.text.get(..first_start.saturating_sub(part.start)).unwrap_or(""))).trim();
    prefix.len() >= 25 && prefix.chars().any(char::is_uppercase)
}

fn provision_root_key(pin: &crate::Pinpoint) -> Option<(PinpointKind, String)> {
    let kind = match pin.kind {
        PinpointKind::Subsection => PinpointKind::Section,
        k @ (PinpointKind::Section | PinpointKind::Article | PinpointKind::Rule | PinpointKind::Clause | PinpointKind::Schedule) => k,
        _ => return None,
    };
    let root = pin.first.split('(').next().unwrap_or(&pin.first).trim().to_ascii_lowercase();
    (!root.is_empty() && root.as_bytes()[0].is_ascii_digit()).then_some((kind, root))
}

pub(crate) fn warm() { names::warm(); }

pub(super) fn contains_ascii_word(haystack: &str, needle: &str) -> bool {
    let (hb, nb) = (haystack.as_bytes(), needle.as_bytes());
    if nb.is_empty() || nb.len() > hb.len() { return false; }
    let (lo, hi) = (nb[0].to_ascii_lowercase(), nb[0].to_ascii_uppercase());
    let limit = hb.len() - nb.len() + 1;
    memchr::memchr2_iter(lo, hi, &hb[..limit]).any(|i| {
        hb[i..i + nb.len()].eq_ignore_ascii_case(nb) && (i == 0 || !hb[i - 1].is_ascii_alphabetic())
            && (i + nb.len() == hb.len() || !hb[i + nb.len()].is_ascii_alphabetic())
    })
}

pub(super) fn citation_title_has_any(citation: &Citation, words: &[&str]) -> bool {
    let parts = [citation.style.as_ref().map(|s| s.text.as_str()), Some(citation.span.text.as_str()),
        citation.fields.instrument_title.as_deref(), citation.explicit_short_name.as_deref()];
    words.iter().any(|w| parts.iter().flatten().any(|p| contains_ascii_word(p, w)))
}

pub(super) fn has_wrapped_ascii(haystack: &str, open: u8, needle: &str, close: u8, ci: bool) -> bool {
    let (hb, nb) = (haystack.as_bytes(), needle.as_bytes());
    !nb.is_empty() && hb.len() >= nb.len() + 2 && hb.windows(nb.len() + 2).any(|w| {
        w[0] == open && w[1 + nb.len()] == close
            && if ci { w[1..1 + nb.len()].eq_ignore_ascii_case(nb) } else { &w[1..1 + nb.len()] == nb }
    })
}

struct PriorStatuteWord { prev_off: usize, word_end: usize, prev_lower: String, kind: u16 }

#[inline]
fn statute_word_compatible(kind: u16, noun_lower: Option<&str>, pin_kind: Option<PinpointKind>) -> bool {
    let mask = match noun_lower {
        Some("act" | "statute" | "law") => 1 | 2,
        Some("code") => 8,
        Some("ordinance") => 2 | 4,
        Some("bill") => 16,
        Some("constitution") => 32,
        Some("charter") => 64,
        Some("treaty" | "convention" | "covenant" | "protocol") => 128,
        Some("regulation" | "regulations") => 256 | 512,
        Some("rule" | "rules") => 1024 | 2048,
        _ => match pin_kind {
            Some(PinpointKind::Section | PinpointKind::Subsection) => 1 | 8 | 2 | 16,
            Some(PinpointKind::Article) => 32 | 64 | 128 | 4096 | 8,
            Some(PinpointKind::Rule) => 2048 | 512 | 8192,
            _ => !(8192 | 4 | 1024),
        },
    };
    kind & mask != 0
}

fn index_prior_statute_words(text: &str) -> Vec<PriorStatuteWord> {
    // Bitmask: Act/Statute/Law=1, Ordinance=2, Ordinances=4, Code=8, Bill=16, Constitution=32, Charter=64,
    // Treaty/Conv/Cov/Proto=128, Regulation=256, Regulations=512, Rule=1024, Rules=2048, Directive=4096, Order=8192.
    const WORDS: &[(&str, u16)] = &[
        ("Act", 1), ("Statute", 1), ("Law", 1), ("Ordinance", 2), ("Ordinances", 4),
        ("Code", 8), ("Codes", 8), ("Bill", 16), ("Constitution", 32), ("Charter", 64),
        ("Charte", 64), ("Treaty", 128), ("Convention", 128), ("Covenant", 128), ("Protocol", 128),
        ("Regulation", 256), ("Regulations", 512), ("Rule", 1024), ("Rules", 2048),
        ("Directive", 4096), ("Order", 8192)];
    static AC: std::sync::LazyLock<aho_corasick::AhoCorasick> = std::sync::LazyLock::new(|| {
        aho_corasick::AhoCorasick::builder().kind(Some(aho_corasick::AhoCorasickKind::DFA))
            .match_kind(aho_corasick::MatchKind::LeftmostLongest)
            .build(WORDS.iter().map(|&(w, _)| w)).expect("prior statute words DFA")});
    let after_ws = |s: &str| s.rfind(char::is_whitespace).map_or(0, |i| i + s[i..].chars().next().unwrap().len_utf8());
    let mut out = Vec::new();
    for m in AC.find_iter(text) {
        let (ws, we) = (m.start(), m.end());
        let seg_start = after_ws(&text[..ws]);
        let seg_end = we + text[we..].find(char::is_whitespace).unwrap_or(text.len() - we);
        if text[seg_start..ws].chars().any(char::is_alphanumeric) || text[we..seg_end].chars().any(char::is_alphanumeric) { continue; }
        let before = text[..seg_start].trim_end_matches(|c: char| !c.is_alphanumeric());
        if before.is_empty() { continue; }
        let prev_seg = after_ws(before);
        let raw_prev = &before[prev_seg..];
        let lead = raw_prev.len() - raw_prev.trim_start_matches(|c: char| !c.is_alphanumeric()).len();
        let prev_word = &raw_prev[lead..];
        if prev_word.len() >= 2 && prev_word.as_bytes()[0].is_ascii_uppercase()
            && !matches!(prev_word, "The" | "This" | "That" | "An" | "Said" | "Same" | "Amended" | "Principal")
        {
            out.push(PriorStatuteWord { prev_off: prev_seg + lead, word_end: we,
                prev_lower: prev_word.to_ascii_lowercase(), kind: WORDS[m.pattern().as_usize()].1 });
        }
    }
    out
}

use crate::find::{case_style_start, span, statute_style_start, styled_floor, CASE_VERSUS, INSTRUMENT_WORD, PARTICLE};
use crate::model::Span;

pub(crate) fn anchor_titles(text: &str, citations: &mut [Citation], notes: &[crate::NoteRange]) {
    let mut anchors: Vec<usize> = notes.iter().filter_map(|o| o.anchor).collect();
    anchors.sort_unstable();
    let mut cit_order: Vec<(usize, usize)> = citations.iter().enumerate().map(|(i, c)| (c.full_span.start, i)).collect();
    cit_order.sort_unstable();
    for note in notes {
        let Some(anchor) = note.anchor.filter(|&a| a <= text.len() && text.is_char_boundary(a) && (a <= note.start || note.end <= a)) else { continue };
        let bound = anchors.partition_point(|&o| o < anchor).checked_sub(1).map_or(0, |i| anchors[i])
            .max(crate::text::rfind_blank_line_end(&text[..anchor]).unwrap_or(0));
        let Some(&(_, cit_idx)) = cit_order.get(cit_order.partition_point(|&(s, _)| s < note.start)).filter(|&&(s, _)| s < note.end) else { continue };
        let citation = &mut citations[cit_idx];
        if citation.form == Form::Full && citation.authority == Authority::Case && citation.style.as_ref().is_none_or(|s| s.text.trim().is_empty()) {
            citation.fields.anchor_title = anchor_case_name(text, anchor, bound, citation.fields.explicit_short_span.as_ref());
            if citation.fields.anchor_title.is_none() { citation.fields.anchor_mention = anchor_case_mention(text, anchor, bound); }
            continue;
        }
        if citation.form != Form::Full || !citation.authority.is_legislation() || citation.style.is_some() { continue; }
        let end = text[..anchor].trim_end_matches(|c: char| c.is_whitespace() || ".,;:)\u{201d}\u{2019}\"'".contains(c)).len();
        let floor = crate::text::window_start(text, end, 600).max(bound).min(end);
        let start = statute_style_start(text, end, floor);
        let instruments = text[styled_floor(text, floor, end)..end].split(|c: char| !c.is_alphanumeric()).filter(|w| INSTRUMENT_WORD.is_match(w)).count();
        if start < end && instruments == 1 { citation.fields.anchor_title = Some(span(text, start..end)); }
    }
}

fn anchor_case_name(text: &str, anchor: usize, bound: usize, short: Option<&Span>) -> Option<Span> {
    let closing = |v: &str| v.trim_end_matches(|c: char| c.is_whitespace() || ".,;:\u{201d}\u{2019}\"'".contains(c)).len();
    let mut end = closing(&text[..anchor]);
    if text[..end].ends_with(')') {
        let open = rfind_open_paren(&text[..end - 1])?;
        if !text[open + 1..].starts_with(char::is_lowercase) { return None; }
        end = closing(&text[..open]);
    }
    let floor = styled_floor(text, crate::text::window_start(text, end, 300).max(bound).min(end), end);
    let start = case_style_start(text, end, floor);
    if start >= end { return None; }
    let parties = CASE_VERSUS.find_all(&text[start..end]).last().map_or(start, |v| start + v.end());
    if text[parties..end].split(|c: char| c.is_whitespace() || c == ',').any(|w| {
        w.starts_with(char::is_lowercase) && (!w.as_bytes()[0].is_ascii_lowercase() || !PARTICLE.is_match(w))
    }) { return None; }
    let words = |v: &str| v.split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|w| w.chars().count() > 2 && w.starts_with(char::is_uppercase)).map(str::to_lowercase).collect::<Vec<_>>();
    let name = words(&text[start..end]);
    let agrees = match short {
        Some(s) => words(&s.text).iter().any(|w| name.contains(w)),
        None => CASE_VERSUS.find_all(&text[styled_floor(text, floor, end)..end]).count() == 1,
    };
    agrees.then(|| span(text, start..end))
}

fn anchor_case_mention(text: &str, anchor: usize, bound: usize) -> Option<Span> {
    let floor = styled_floor(text, crate::text::window_start(text, anchor, 400).max(bound).min(anchor), anchor);
    let mut versus = CASE_VERSUS.find_all(&text[floor..anchor]);
    let (Some(only), None) = (versus.next(), versus.next()) else { return None };
    let mut end = floor + only.end();
    for word in text[end..anchor].split_inclusive(char::is_whitespace) {
        let bare = word.trim_end();
        let name = bare.trim_end_matches([',', '.', ';', ':', ')', '\u{201d}']);
        if name.is_empty() || !(name.starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit())
            || (name.as_bytes()[0].is_ascii_lowercase() && PARTICLE.is_match(name))) { break; }
        if name.len() < bare.len() { end += name.len(); break; }
        end += word.len();
    }
    let end = text[..end].trim_end().len();
    let start = case_style_start(text, end, floor);
    (start < end).then(|| span(text, start..end))
}

fn instrument_title(c: &Citation) -> Option<&str> { c.fields.instrument_title.as_deref().filter(|_| c.format.is_none()) }

pub(crate) fn classify_repeated_citations(citations: &mut [Citation], authority_list: &[std::ops::Range<usize>]) {
    let (mut seen, mut instruments) = (HashSet::<(String, String, String)>::default(), HashSet::default());
    for c in citations.iter_mut() {
        if c.form != Form::Full || (c.authority != Authority::Case && c.fields.instrument_title.is_none())
            || authority_list.iter().any(|r| r.contains(&c.span.start)) { continue; }
        if let Some(title) = instrument_title(c) {
            if !instruments.insert(title.to_owned()) { c.form = Form::Reference; }
            continue;
        }
        let key = match c.format {
            Some(Format::Reporter) => {
                let (Some(v), Some(r), Some(p)) = (c.fields.volume.as_deref(), c.fields.reporter_canonical.as_deref().or(c.fields.reporter.as_deref()), c.fields.page.as_deref()) else { continue };
                (v.to_owned(), r.to_ascii_lowercase(), p.to_owned())
            }
            Some(Format::Neutral) => {
                let (Some(y), Some(ct), Some(n)) = (c.fields.year.as_deref(), c.court.as_ref().map(|ct| ct.id.as_str()).or(c.fields.reporter.as_deref()), c.fields.number.as_deref().or(c.fields.page.as_deref())) else { continue };
                (y.to_owned(), ct.to_ascii_lowercase(), n.to_owned())
            }
            _ => continue,
        };
        let explicit_at = c.fields.pin_cite.as_ref()
            .is_some_and(|p| p.text.trim_start().get(..3).is_some_and(|h| h.eq_ignore_ascii_case("at ")));
        if c.style.is_none() && !c.pinpoints.is_empty() && !explicit_at && seen.contains(&key) { c.form = Form::Short; }
        else { seen.insert(key); }
    }
}


