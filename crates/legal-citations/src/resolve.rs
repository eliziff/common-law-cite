//! Attach short forms, supra, ibid and references to their antecedents.
//!
//! Semantics follow eyecite's `resolve_citations`, extended for McGill and
//! OSCOLA footnote practice. A citation's *authority* is the full citation it
//! ultimately names; a parallel group counts as one authority whose index is
//! the group's first member ([`Citation::parallel_group`]). Every antecedent
//! this module sets is such an index, never another short form.
//!
//! * [`Form::Ibid`] (`Ibid`, `Id.`) follows the preceding source part or
//!   citation in reading order when it supplies one unambiguous authority.
//!   An unresolved or mixed source part cannot supply an antecedent.
//! * [`Form::Supra`] with a note number (`Jordan, supra note 4`, `(n 4)`)
//!   uses the ordered source-part registry and its short-form matching tiers.
//!   The reference's numbering sequence constrains note matches. Safe linking
//!   abstains on conflicting or missing evidence; aggressive linking may use
//!   the separate inferred-name and bare-note fallback.
//! * [`Form::Reference`] (`Jordan at para 12`) matches its name against
//!   earlier authorities; only a unique match resolves.
//! * [`Form::Short`] (`123 F.3d at 456`) matches an earlier full citation
//!   with the same reporter and volume;
//!   several candidates are narrowed by name, else it stays unresolved.
//!
//! A full citation of a record document (`(Transcript of hearing at 14)`)
//! names its case, so it keys and clusters with it, but a reference to it
//! locates that document: it never resolves to the decision.
//!
//! Name matching uses the exact-short-form, token-short-form, verbatim
//! and bracket-definition tiers, followed by its inferred-short-form lookup.
//! U.S. reporter short forms use Eyecite's party-name matching primitive.
//!
//! Note numbering and reading order are the caller's: this module honours
//! [`NoteRange::number`] and [`NoteRange::sequence`] and never infers numbering.

use crate::model::{Authority, Citation, Form, Format, PinpointKind};
use crate::{Linking, NoteRange};
use crate::source::SourcePart;
use crate::short_forms::{self, ReferenceSource};
use serde::Serialize;
use std::{cell::{OnceCell, RefCell}, collections::{HashMap, HashSet}};

mod authorities;
mod matchers;
mod names;

pub(crate) use matchers::{explicit_court_tag, is_court_tag, parenthetical_court_abbrev};
pub use authorities::authorities;
pub(crate) use authorities::authorities_with_resolutions;
pub(crate) use names::acronym_of;
pub(crate) use names::candidate_names;
pub use names::reference_name;
use names::*;

/// How one non-full citation was (or was not) resolved.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Resolution {
    /// [`Citation::index`] of the reference.
    pub index: usize,
    /// The authority it resolves to (a full citation's index, or its parallel
    /// group's first index).
    pub antecedent: Option<usize>,
    /// Optional navigation URL of the matched source. Its absence has no
    /// effect on association or authority identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Matched source's origin, indexed into ExtractResponse.sourceParts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_part: Option<usize>,
    /// Split rows: the part the reference names directly, indexed into ExtractResponse.sourceParts: the
    /// part of the note a supra numbers that holds its source, else the latest part that does; the part
    /// an ibid continues from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_part: Option<usize>,
    /// Machine-readable reason:
    ///
    /// * ibid: `ibid_previous`, `ibid_previous_note`, `ibid_after_multiple`, `ibid_after_unresolved`,
    ///   `ibid_no_previous`, `ibid_invalid_pinpoint`;
    /// * supra and references: `note_and_name`, `note_only`, `name_only`,
    ///   `ambiguous_note`, `ambiguous_name`, `note_out_of_range`,
    ///   `note_without_authority`, `note_name_conflict`, `no_match`, `no_hint`,
    ///   `named_short_form`, `acronym`;
    /// * short forms: `short_reporter`, `short_name`, `short_ambiguous`,
    ///   `short_no_match`;
    /// * `unknown_form` for [`Form::Unknown`].
    pub reason: &'static str,
}

#[cfg_attr(not(feature = "canada"), allow(unused_variables))]
fn prefers_fallback(kind: &str, text: &str) -> bool {
    #[cfg(feature = "canada")] return crate::url::source_prefers_fallback(kind, text);
    #[cfg(not(feature = "canada"))] false
}

pub(super) fn strip_note_number(words: &str) -> &str {
    let trimmed = words.trim_start();
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=4).contains(&digits) && trimmed[digits..].starts_with(|c: char| c.is_whitespace() || c == '.') {
        trimmed[digits..].trim_start_matches(['.', ' ', '\t'])
    } else { words }
}

fn unique_resource<T: PartialEq>(resources: impl IntoIterator<Item = Option<T>>) -> Option<T> {
    let mut resources = resources.into_iter();
    let first = resources.next()?;
    resources.all(|r| r == first).then_some(first).flatten()
}

/// Set [`Citation::antecedent`] on every short form, supra, ibid and reference, read one by one at the default tier.
pub fn resolve(citations: &mut [Citation]) { set_antecedents(citations, &resolve_with_reasons(citations)); }

pub(crate) fn set_antecedents(citations: &mut [Citation], resolutions: &[Resolution]) {
    let mut positions = HashMap::with_capacity(citations.len());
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
    let find_note = |offset: usize| -> Option<usize> {
        let ns = notes?;
        if notes_sorted { ns.partition_point(|n| n.start <= offset).checked_sub(1).filter(|&i| offset < ns[i].end) }
        else { ns.iter().position(|n| n.start <= offset && offset < n.end) }
    };
    let note_of: Vec<Option<usize>> = citations.iter().map(|c| find_note(c.span.start)).collect();
    let inferred;
    let lists = match authority_list {
        Some(ranges) => ranges,
        None => { inferred = text.map(|t| legal_structure::authority_list_ranges(t, citations, notes.unwrap_or_default())).unwrap_or_default(); &inferred }
    };
    let in_authority_list: HashSet<_> = citations.iter().filter(|c| lists.iter().any(|r| r.contains(&c.span.start))).map(|c| c.index).collect();
    let full_indices: HashSet<usize> = citations.iter().filter(|c| c.form == Form::Full).map(|c| c.index).collect();
    let clustered: HashMap<_, _> = authorities::full_clusters(citations, links).into_iter().flat_map(|cluster| {
        let first = cluster.iter().copied().find(|i| full_indices.contains(i) && !in_authority_list.contains(i))
            .or_else(|| cluster.iter().copied().find(|i| full_indices.contains(i))).unwrap_or(cluster[0]);
        cluster.into_iter().map(move |i| (i, first))
    }).collect();
    let full_authority: Vec<_> = citations.iter().map(|c| clustered.get(&c.index).copied().unwrap_or_else(|| authority_of_full(c))).collect();
    let (mut authority_members, mut history_heads, mut parallel_heads, mut ambiguous_indices) =
        (HashMap::<usize, Vec<usize>>::new(), HashMap::<usize, Vec<usize>>::new(), HashMap::<usize, usize>::new(), HashSet::new());
    for (pos, c) in citations.iter().enumerate() {
        if c.form == Form::Full { authority_members.entry(full_authority[pos]).or_default().push(pos); }
        for item in &c.history { if let Some(t) = item.target { history_heads.entry(t).or_default().push(pos); } }
        if note_of[pos].is_none() { if let Some(g) = c.parallel_group { parallel_heads.entry(g).or_insert(pos); } }
        if c.is_ambiguous() { ambiguous_indices.insert(c.index); }
    }
    let history_targets: HashSet<usize> = history_heads.keys().copied().collect();
    let note_count = notes.map_or(0, <[_]>::len);
    let mut note_citations = vec![Vec::new(); note_count];
    for (pos, &note) in note_of.iter().enumerate() { if let Some(n) = note { note_citations[n].push(pos); } }
    let (mut note_parts, mut part_note) = (vec![Vec::new(); note_count], vec![None; source_parts.len()]);
    if let Some(notes) = notes {
        for (part_idx, part) in source_parts.iter().enumerate() {
            let n = if notes_sorted {
                notes.partition_point(|n| n.start <= part.start).checked_sub(1).filter(|&n| part.end <= notes[n].end)
            } else { notes.iter().position(|r| r.start <= part.start && part.end <= r.end) };
            if let Some(n) = n { note_parts[n].push(part_idx); part_note[part_idx] = Some(n); }
        }
    }
    let owned_table;
    let authority_table = match authority_table {
        Some(table) => table,
        None => { owned_table = crate::authority_table::AuthorityTable::build(citations, source_parts, notes.unwrap_or(&[])); &owned_table }
    };
    let has_any_ref = citations.iter().any(|c| c.form != Form::Full);
    let has_ibid_or_short = reading_order.is_some() || citations.iter().any(|c| matches!(c.form, Form::Ibid | Form::Short));
    let has_record_readers = has_any_ref && (!source_parts.is_empty() || citations.iter().any(|c| {
        matches!(c.form, Form::Supra | Form::Ibid | Form::Short) || (c.form == Form::Reference && !is_bare_ref(c) && !is_bare_locator(c))
    }));
    let dense_indices = citations.iter().enumerate().all(|(pos, c)| c.index == pos);
    let positions = if dense_indices { HashMap::new() } else { citations.iter().enumerate().map(|(p, c)| (c.index, p)).collect() };
    let mut resolver = Resolver {
        citations, text, extents, notes, note_of, full_authority, authority_members, reading_order, source_parts, linking,
        in_authority_list, history_targets, history_heads, parallel_heads, ambiguous_indices, note_citations, note_parts, part_note,
        done_full: Vec::new(), done_full_set: HashSet::new(), done_leg_or_unknown: Vec::new(), done_leg_or_unknown_set: HashSet::new(),
        done_leg_full: Vec::new(), done_leg_refs: Vec::new(), done_leg_by_root: HashMap::new(),
        authority_positions: HashMap::new(), leg_target_counts: HashMap::new(),
        authority_table, instrument_titles: HashMap::new(), named_leg_intros: HashMap::new(), bare_foundational_intros: HashMap::new(),
        resolved: vec![None; citations.len()], done: vec![false; citations.len()],
        source_urls: HashMap::new(), source_origins: HashMap::new(), renumbered: false, drift: None,
        names: citations.iter().map(|_| OnceCell::new()).collect(), name_words: citations.iter().map(|_| OnceCell::new()).collect(),
        authority_words_cache: RefCell::new(HashMap::new()), citation_part_cache: RefCell::new(vec![None; source_parts.len()]),
        done_full_by_hash: RefCell::new((0, HashMap::new())), noted_full_by_words: OnceCell::new(), prior_statute_words: OnceCell::new(),
        positions, dense_indices, need_urls, has_ibid_or_short, has_record_readers,
    };
    if linking.renumbered_notes || linking.confirmed_drift {
        let drifts = resolver.renumbering();
        resolver.renumbered = linking.renumbered_notes && drifts.len() >= 3;
        let mut counts = HashMap::new();
        for drift in &drifts { *counts.entry(*drift).or_insert(0usize) += 1; }
        resolver.drift = counts.into_iter().max_by_key(|&(d, c)| (c, -d.abs()))
            .filter(|&(_, c)| c >= 2 && c * 2 >= drifts.len()).map(|(d, _)| d);
    }
    resolver.run()
}

fn court_spellings(court: &crate::CourtRef) -> [String; 2] { [court.id.to_uppercase(), court.text.clone()] }

const LONGEST_REPORT: u64 = 350;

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
    done_full: Vec<(usize, usize)>,
    done_full_set: HashSet<usize>,
    done_leg_or_unknown: Vec<(usize, usize)>,
    done_leg_or_unknown_set: HashSet<usize>,
    done_leg_full: Vec<usize>,
    done_leg_refs: Vec<usize>,
    done_leg_by_root: HashMap<(PinpointKind, String), Vec<(usize, usize, bool)>>,
    authority_positions: HashMap<usize, Vec<usize>>,
    leg_target_counts: HashMap<Target, usize>,
    authority_table: &'t crate::authority_table::AuthorityTable,
    instrument_titles: HashMap<&'a str, Option<Target>>,
    named_leg_intros: HashMap<String, (usize, usize)>,
    bare_foundational_intros: HashMap<&'static str, (usize, usize)>,
    authority_words_cache: RefCell<HashMap<usize, HashSet<String>>>,
    citation_part_cache: RefCell<Vec<Option<bool>>>,
    done_full_by_hash: RefCell<(usize, HashMap<u64, Vec<(usize, usize)>>)>,
    noted_full_by_words: OnceCell<HashMap<Vec<String>, Vec<(usize, usize)>>>,
    prior_statute_words: OnceCell<Vec<PriorStatuteWord>>,
    positions: HashMap<usize, usize>,
    dense_indices: bool,
    need_urls: bool,
    has_ibid_or_short: bool,
    has_record_readers: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum PartRole { Authority, Reference, OpaqueWork, SubordinateHistory, Prose }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum Target { Authority(usize), Source(usize) }

type Found = (Option<Target>, &'static str, Option<u64>);

#[derive(Default)]
struct History {
    records: Vec<ReferenceSource>,
    last_part_target: Option<Option<Target>>,
    last_part_sequence: u32,
    passed_history: Option<(Option<Target>, Vec<String>)>,
    previous_note_records: (usize, usize),
    previous_note_sources: Vec<Option<Target>>,
    principal: Option<usize>,
    note_sources: Vec<Option<Target>>,
    target_parts: HashMap<Target, Vec<(Option<u32>, usize)>>,
}

struct PartState<'s> {
    history: &'s mut History,
    previous: &'s mut Option<usize>,
    seen: &'s mut [bool],
    output: &'s mut Vec<Resolution>,
}

impl<'a, 't> Resolver<'a, 't> {
    #[inline]
    pub(super) fn position_of(&self, index: usize) -> Option<usize> {
        if self.dense_indices { (index < self.citations.len()).then_some(index) } else { self.positions.get(&index).copied() }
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
        let (mut by_name, mut numbered) = (HashMap::<String, Vec<(usize, u64)>>::new(), HashSet::new());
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
            let (mut cited, mut unique) = (None, true);
            for &(other, note_num) in matches {
                if rank(other) < pos_rank {
                    if *cited.get_or_insert(note_num) != note_num { unique = false; break; }
                }
            }
            if unique { if let Some(c) = cited.filter(|&c| c != written) { drifts.push(c as i64 - written as i64); } }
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
        } else {
            order.sort_by_key(|&pos| self.citations[pos].span.start);
        }
        order
    }

    fn run(mut self) -> Vec<Resolution> {
        let (mut history, mut output, mut previous) = (History::default(), Vec::new(), None);
        let mut seen = vec![false; self.citations.len()];
        let note_count = self.notes.map_or(0, <[_]>::len);
        let has_anchors = self.notes.is_some_and(|ns| ns.iter().any(|n| n.anchor.is_some()));
        let has_citations: Vec<bool> = self.note_citations.iter().map(|l| !l.is_empty()).collect();
        let mut empty_notes_remaining = has_citations.iter().filter(|&&h| !h).count();
        let mut handled_notes = vec![false; note_count];
        for position in self.order() {
            if seen[position] { continue; }
            if self.in_authority_list.contains(&self.citations[position].index) {
                if self.citations[position].form == Form::Full {
                    self.process_citation(position, &mut history, &mut None, &mut output, None, true);
                } else {
                    output.push(Resolution { index: self.citations[position].index, antecedent: None, url: None,
                        source_part: None, target_part: None, reason: "authority_list" });
                }
                seen[position] = true;
                continue;
            }
            if let Some(note) = self.note_of[position].filter(|_| !self.source_parts.is_empty()) {
                if empty_notes_remaining > 0 {
                    let missing: Vec<_> = (0..note_count).filter(|&other| !handled_notes[other] && !has_citations[other]
                        && if self.reading_order.is_none() {
                            let ns = self.notes.unwrap();
                            (ns[other].sequence, ns[other].number) < (ns[note].sequence, ns[note].number)
                        } else { other < note }).collect();
                    for other in missing {
                        self.dispatch_note(other, has_anchors, &mut history, &mut previous, &mut seen, &mut output);
                        handled_notes[other] = true;
                        empty_notes_remaining -= 1;
                    }
                }
                if !handled_notes[note] {
                    self.dispatch_note(note, has_anchors, &mut history, &mut previous, &mut seen, &mut output);
                    handled_notes[note] = true;
                }
            } else {
                self.process_citation(position, &mut history, &mut previous, &mut output, None,
                    self.source_parts.is_empty() || self.note_of[position].is_none());
                seen[position] = true;
            }
        }
        if !self.source_parts.is_empty() {
            for note in (0..note_count).filter(|&n| !handled_notes[n] && !has_citations[n]).collect::<Vec<_>>() {
                self.dispatch_note(note, has_anchors, &mut history, &mut previous, &mut seen, &mut output);
            }
        }
        output.sort_by_key(|r| r.index);
        output
    }

    fn dispatch_note(&mut self, note: usize, has_anchors: bool, history: &mut History,
        previous: &mut Option<usize>, seen: &mut [bool], output: &mut Vec<Resolution>) {
        if has_anchors { let mut np = *previous; self.process_note(note, history, &mut np, seen, output); }
        else { self.process_note(note, history, previous, seen, output); }
    }

    fn process_note(&mut self, note: usize, history: &mut History, previous: &mut Option<usize>,
        seen: &mut [bool], output: &mut Vec<Resolution>) {
        let part_indices = &self.note_parts[note];
        let mut parts: Vec<_> = part_indices.iter().map(|&i| (self.source_parts[i].start, 0u8, i)).collect();
        parts.extend(self.note_citations[note].iter().copied().filter(|&pos| {
            let c = &self.citations[pos];
            !part_indices.iter().any(|&p| { let p = &self.source_parts[p]; p.start <= c.span.start && c.span.end <= p.end })
        }).map(|pos| (self.citations[pos].span.start, 1u8, pos)));
        parts.sort_unstable();
        let prior_records = history.records.len();
        history.note_sources.clear();
        history.principal = None;
        let mut state = PartState { history, previous, seen, output };
        let mut paren_depth = 0i32;
        for (_, event, index) in parts {
            if event == 0 {
                self.process_part(note, index, prior_records, paren_depth > 0, &mut state);
                for b in self.source_parts[index].text.bytes() {
                    match b { b'(' => paren_depth += 1, b')' => paren_depth = (paren_depth - 1).max(0), _ => {} }
                }
            } else if !state.seen[index] {
                self.process_citation(index, state.history, state.previous, state.output, None, true);
                state.seen[index] = true;
                if self.citations[index].form == Form::Full { state.history.note_sources.push(self.resolved[index]); }
            }
        }
        history.previous_note_sources = history.note_sources.clone();
        history.last_part_target = history.note_sources.first().map(|first| {
            if history.note_sources.iter().all(|t| t == first) { *first } else { None }
        });
        history.last_part_sequence = self.notes.expect("owned note")[note].sequence;
        history.previous_note_records = (prior_records, history.records.len());
    }

    fn process_part(&mut self, note: usize, part_index: usize, prior_records: usize, in_parens: bool, state: &mut PartState<'_>) {
        let (history, previous, seen, output) = (&mut *state.history, &mut *state.previous, &mut *state.seen, &mut *state.output);
        let sibling = history.note_sources.last().copied();
        let (part, range) = (&self.source_parts[part_index], &self.notes.expect("owned note")[note]);
        let fields = &part.fields;
        let (mut bare, mut positions) = (Vec::new(), Vec::new());
        for &pos in &self.note_citations[note] {
            let c = &self.citations[pos];
            if !seen[pos] && part.start <= c.span.start && c.span.end <= part.end {
                if is_bare_locator(c) { bare.push(pos); } else { positions.push((c.span.start, pos)); }
            }
        }
        positions.sort_unstable();
        let web = |p: usize| self.citations[p].authority == Authority::Webpage;
        if positions.iter().any(|&(_, p)| self.citations[p].form == Form::Full && !web(p)) {
            positions.retain(|&(_, p)| { let kept = self.citations[p].form != Form::Full || !web(p); if !kept { seen[p] = true; } kept });
        }
        let mut ref_form = short_forms::reference_form(&part.text);
        let signal = |words: &str| short_forms::strip_signals(strip_note_number(words)).trim().is_empty();
        if ref_form.is_none() && positions.first().is_some_and(|&(_, p)| {
            self.citations[p].form == Form::Ibid
                && (part.text.get(..self.citations[p].span.start.saturating_sub(part.start)).is_some_and(signal)
                    || !short_forms::ibid_hint(strip_note_number(&part.text)).is_empty())
        }) { ref_form = Some(Form::Ibid); }
        let full: Vec<_> = positions.iter().map(|&(_, p)| &self.citations[p]).filter(|c| c.form == Form::Full && !cites_record(c)).collect();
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
        let straddled = positions.is_empty() && self.note_citations[note].iter().any(|&p| {
            let c = &self.citations[p];
            !is_bare_locator(c) && c.span.start < part.end && part.start < c.span.end
        });
        if straddled { return; }
        let titled = |pos: usize| {
            let Some(before) = part.text.get(..self.citations[pos].full_span.start.saturating_sub(part.start)) else { return false };
            let quoted = |open_ch: &[char], close_ch: &[char], min_words: usize| {
                let close = before.rfind(close_ch)?;
                let open = before[..close].rfind(open_ch)?;
                Some(before[..open].trim_end().ends_with(',')
                    && before[close..].chars().skip(1).any(char::is_alphanumeric)
                    && (min_words == 0 || before[open..close].split_whitespace().count() >= min_words))
            };
            quoted(&['\u{201c}', '"'], &['\u{201d}', '"'], 0) == Some(true)
                || quoted(&['\u{2018}', '\''], &['\u{2019}', '\''], 2) == Some(true)
        };
        let passing = full.is_empty() && !positions.is_empty() && positions.iter().all(|&(_, p)| titled(p));
        let own_target = if ref_form.is_none() || passing {
            if full.is_empty() {
                ((positions.is_empty() || passing) && !fields.reasons.iter().any(|r| r == "embedded_second_source"))
                    .then_some(Target::Source(part_index))
            } else {
                unique_resource(positions.iter().filter(|&&(_, p)| self.citations[p].form == Form::Full)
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
        let several = positions.len() > 1 || positions.iter().any(|&(_, p)| self.citations[p].form == Form::Supra && self.citations[p].style.is_some());
        let parallel = full.len() == positions.len() && matches!(own_target, Some(Target::Authority(_)));
        let several_full = several && !parallel && positions.iter().any(|&(_, p)| self.citations[p].form == Form::Full);
        let part_result = self.resolve_part_reference(part, range, history, *previous, sibling, &positions, ref_form, prior_records, several);
        for &(_, position) in &positions {
            let citation = &self.citations[position];
            let own = (several && citation.form == Form::Supra).then(|| self.part_supra(part, &positions,
                &history.records[..prior_records], range.sequence, Some(position)));
            let before = positions.iter().map(|&(_, o)| o).take_while(|&o| o != position).last();
            let names = before.filter(|_| citation.form == Form::Ibid)
                .and_then(|o| part.text.get(self.citations[o].full_span.end.saturating_sub(part.start)..citation.span.start.saturating_sub(part.start)))
                .map(ibid_names_in).unwrap_or_default();
            let own = own.or_else(|| (!names.is_empty()).then(|| {
                let target = names.iter().find_map(|n| short_forms::resolve_named(n, &history.records));
                (target, if target.is_some() { "ibid_named" } else { "ibid_named_unmatched" }, None)
            }));
            let own = own.or_else(|| (citation.form == Form::Ibid && before.is_some()).then(|| {
                let start = citation.span.start.saturating_sub(part.start);
                let tail = part.text.get(start..).unwrap_or("");
                let end = positions.iter().filter(|&&(s, _)| s > citation.span.start)
                    .map(|&(s, _)| s.saturating_sub(part.start)).min().unwrap_or(tail.len()).min(tail.len());
                let clause = &tail[..end];
                (!short_forms::written_notes(clause).is_empty()).then(||
                    self.resolve_supra_text(clause, &history.records[..prior_records], Some(range.sequence), Some(position)))
            }).flatten());
            let own = own.or_else(|| before.filter(|_| citation.form == Form::Ibid).map(|other| {
                let between = part.text.get(self.citations[other].full_span.end.saturating_sub(part.start)..citation.span.start.saturating_sub(part.start)).unwrap_or("");
                if between.split_once(';').is_some_and(|(_, after)| crate::text::has_year_bytes(after.as_bytes())
                    || after.split(['"', '\u{201c}', '\u{2018}']).nth(1).is_some_and(|q| q.len() >= 10))
                { return (None, "ibid_intervening_authority", None); }
                match self.resolved[other] {
                    Some(t) if self.ibid_locator_conflict(&citation.pinpoints, &t) => (None, "ibid_locator_conflict", None),
                    Some(t) => (Some(t), "ibid_previous", None),
                    None => (None, "ibid_after_unresolved", None),
                }
            }));
            let found = own.or_else(|| matches!(citation.form, Form::Supra | Form::Ibid).then_some(part_result).flatten());
            self.process_citation(position, history, previous, output, found, several_full && citation.form == Form::Full);
            seen[position] = true;
        }
        for position in bare { self.process_citation(position, history, previous, output, None, false); seen[position] = true; }
        self.record_part(note, part, range, part_index, in_parens, &positions, &full, ref_form, own_target, part_result, several_full, passing, history);
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_part_reference(&self, part: &crate::source::SourcePart, range: &NoteRange, history: &History,
        previous: Option<usize>, sibling: Option<Option<Target>>, positions: &[(usize, usize)],
        ref_form: Option<Form>, prior_records: usize, several: bool) -> Option<Found> {
        let first_ibid_prior = positions.first().filter(|_| ref_form == Some(Form::Ibid))
            .map(|&(_, p)| &self.citations[p]).filter(|c| c.form == Form::Ibid)
            .and_then(|c| part.text.get(..c.span.start.saturating_sub(part.start)));
        let part_prior_names = first_ibid_prior.map(ibid_names_in).unwrap_or_default();
        let (ps, pe) = history.previous_note_records;
        let part_named = part_prior_names.iter().find_map(|n| short_forms::resolve_named(n, &history.records[ps..pe]));
        let part_tail_named_unmatched = part_named.is_none() && !part_prior_names.is_empty()
            && first_ibid_prior.is_some_and(|p| p.trim_end().ends_with(','));
        let ibid_hint = (ref_form == Some(Form::Ibid))
            .then(|| short_forms::ibid_hint(strip_note_number(&part.text))).filter(|h| !h.is_empty());
        let part_result: Option<Found> = match (ref_form, ibid_hint.as_deref()) {
            (Some(Form::Supra), _) if several => None,
            (Some(Form::Supra), _) => Some(self.part_supra(part, positions, &history.records[..prior_records], range.sequence,
                positions.iter().map(|&(_, p)| p).find(|&p| self.citations[p].form == Form::Supra))),
            (Some(Form::Ibid), Some(hint)) => {
                let t = short_forms::resolve_named(hint, &history.records[ps..pe]);
                Some((t, if t.is_some() { "ibid_named" } else { "ibid_named_unmatched" }, None))
            }
            (Some(Form::Ibid), _) if !short_forms::written_notes(&part.text).is_empty() => {
                let ibid_pos = positions.iter().map(|&(_, p)| p).find(|&p| self.citations[p].form == Form::Ibid);
                Some(self.resolve_supra_text(&part.text, &history.records[..prior_records], Some(range.sequence), ibid_pos))
            }
            (Some(Form::Ibid), _) if part_named.is_some() => Some((part_named, "ibid_named", None)),
            (Some(Form::Ibid), _) if part_tail_named_unmatched => Some((None, "ibid_named_unmatched", None)),
            (Some(Form::Ibid), _) if history.passed_history.as_ref().is_some_and(|(_, cs)| cs.iter().any(|c| part.text.contains(&format!("({c})")))) =>
                Some((history.passed_history.as_ref().and_then(|(t, _)| *t), "ibid_history", None)),
            (Some(Form::Ibid), _) => {
                let before_ibid = first_ibid_prior.unwrap_or("");
                let intervening_cite = before_ibid.as_bytes().windows(5).enumerate().any(|(i, w)| {
                    w[4] == b')' && matches!(w[0], b'1' | b'2') && crate::text::is_year_bytes(&w[..4])
                        && before_ibid[..i].rfind('(').is_some_and(|open| i - open <= 40)
                });
                let prior = (!intervening_cite).then(|| sibling.or_else(|| history.last_part_target.filter(|_| history.last_part_sequence == range.sequence))).flatten();
                let mut result = if intervening_cite { (None, "ibid_intervening_authority") }
                    else if let Some(target) = prior {
                        (target, if target.is_none() { "ibid_after_unresolved" } else if sibling.is_some() { "ibid_previous" } else { "ibid_previous_note" })
                    } else if self.reading_order.is_some() && previous.is_some_and(|p| self.note_of[p].is_none()) {
                        positions.first().map_or((None, "ibid_no_previous"), |&(_, p)| self.previous_citation(p, previous))
                    } else { (None, "ibid_no_previous") };
                let pins: &[crate::model::Pinpoint] = positions.iter().map(|&(_, p)| p)
                    .find(|&p| self.citations[p].form == Form::Ibid).map_or(&[], |p| &self.citations[p].pinpoints);
                if result.0.is_none() && sibling.is_none() && !pins.is_empty() && history.last_part_sequence == range.sequence {
                    let works: HashSet<_> = history.previous_note_sources.iter().flatten().collect();
                    let fitting: Vec<_> = works.iter().copied().filter(|w| self.locator_fits(pins, w, false)).collect();
                    if works.len() > 1 && fitting.len() == 1 { result = (Some(*fitting[0]), "ibid_locator"); }
                }
                if result.0.as_ref().is_some_and(|t| self.ibid_locator_conflict(pins, t)) { result = (None, "ibid_locator_conflict"); }
                Some((result.0, result.1, None))
            }
            _ => None,
        };
        part_result.map(|(target, reason, note)| match target.and_then(|t| self.history_named(&t, &part.text)) {
            Some(named) => (Some(named), "history_court", note), None => (target, reason, note),
        })
    }

    fn ibid_locator_conflict(&self, pins: &[crate::model::Pinpoint], target: &Target) -> bool {
        self.linking.locators && !pins.is_empty()
            && self.source_origins.get(target).is_none_or(|&p| self.citation_part(p))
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
            else if full.is_empty() { PartRole::OpaqueWork }
            else { PartRole::Authority };
        if self.linking.short_forms && (role == PartRole::SubordinateHistory || in_parens) && !several_full && part.text.contains('[') {
            if let (Some(short), Some(principal)) = (short_form.clone(), history.principal) {
                let mut said: Vec<_> = short.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
                said.extend(short.split('(').skip(1).map(|i| legal_text::fold(i.split(')').next().unwrap_or(""))));
                let named_court = full.iter().flat_map(|c| c.court.iter())
                    .flat_map(|ct| [legal_text::fold(&ct.id), legal_text::fold(&ct.text)]).filter(|ct| ct.len() >= 2)
                    .any(|ct| said.contains(&ct));
                if !named_court { history.records[principal].set_short_form(short); short_form = None; }
            }
        }
        let record_target = if self.linking.name_matching && role == PartRole::Prose && !in_parens { None } else { part_target };
        if !several_full {
            let rec = self.source_record(Some(range), part.text.clone(), record_target, short_form, Some(part_index), work_kind);
            if let Some(t) = rec.target { history.target_parts.entry(t).or_default().push((rec.note, part_index)); }
            history.records.push(rec);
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
                self.done_full.push((auth, position));
                self.done_full_set.insert(auth);
                if citation.authority.is_legislation() || citation.authority == Authority::Unknown {
                    self.done_leg_or_unknown.push((auth, position));
                    self.done_leg_or_unknown_set.insert(auth);
                }
            }
            if citation.authority.is_legislation() {
                if let Some(t) = self.resolved[position] { *self.leg_target_counts.entry(t).or_default() += 1; }
                if !self.in_authority_list.contains(&citation.index) {
                    self.done_leg_full.push(position);
                    self.record_leg_ref(position, position);
                    if let Some(title) = instrument_title(citation) { self.instrument_titles.insert(title, self.resolved[position]); }
                }
            }
            if record_full && self.has_record_readers {
                history.records.push(self.source_record(range, citation.full_span.text.clone(), self.resolved[position],
                    citation.explicit_short_name.clone().or_else(|| citation.short_name.clone())
                        .or_else(|| citation.style.as_ref().map(|s| s.text.clone())), None, citation.authority));
            }
            if self.has_ibid_or_short
                && !(citation.authority == Authority::Webpage && citation.style.is_none()
                    && (citation.span.text.contains("perma.cc/") || citation.span.text.contains("web.archive.org/")))
                && !self.is_subordinate_body_citation(position, *previous)
            { *previous = Some(position); }
            return;
        }
        let written = written_text(citation);
        let (mut target, mut reason, note) = match found.or_else(|| self.defined_instrument(citation)) {
            Some(found) => found,
            None => match citation.form {
                Form::Ibid if !short_forms::written_notes(written).is_empty() => if self.notes.is_none() {
                    (None, "supra_no_notes", None)
                } else { self.resolve_supra_text(written, &history.records, range.map(|n| n.sequence), Some(position)) },
                Form::Ibid => {
                    let (target, reason) = self.previous_citation(position, *previous);
                    if target.is_none() && reason == "ibid_named_unmatched" {
                        let named = previous.and_then(|p| self.text.and_then(|t| t.get(cite_end(&self.citations[p])..citation.span.start)))
                            .map(short_forms::ibid_names).unwrap_or_default().into_iter()
                            .find_map(|n| short_forms::resolve_named(&n, &history.records))
                            .filter(|t| !self.linking.locators || self.locator_fits(&citation.pinpoints, t, true));
                        (named, if named.is_some() { "ibid_named" } else { "ibid_named_unmatched" }, None)
                    } else { (target, reason, None) }
                }
                Form::Supra if self.notes.is_none() => if !self.linking.name_matching && citation.span.text.bytes().any(|b| b.is_ascii_digit()) {
                    let explicit = reference_name(citation).and_then(|name| {
                        let pool: Vec<_> = history.records.iter().collect();
                        let (t, r) = short_forms::resolve_name(&name, &pool);
                        matches!(r, "exact_sf" | "bracket_definition").then_some(t).flatten()
                    });
                    (explicit, if explicit.is_some() { "short_form" } else { "supra_no_notes" }, None)
                } else {
                    let (a, r) = self.by_name(position, reference_name(citation), &history.records);
                    (a.map(Target::Authority), r, None)
                },
                Form::Supra => self.resolve_supra_text(written, &history.records, range.map(|n| n.sequence), Some(position)),
                Form::Reference if citation.reasons.iter().any(|r| r.starts_with("short_form_")) => {
                    let t = citation.short_name.as_deref().and_then(|n| short_forms::resolve_named(n, &history.records))
                        .filter(|t| !self.linking.locators || self.locator_fits(&citation.pinpoints, t, true));
                    if t.is_some() { (t, "short_form", None) }
                    else { self.resolve_named_reference(position, &history.records, Some("short_form_unmatched")) }
                }
                Form::Reference if is_bare_locator(citation) => { let (t, r) = self.bare_locator_target(position, history); (t, r, None) }
                Form::Reference if is_bare_ref(citation)
                    || (citation.authority.is_legislation() && citation.style.as_ref().is_some_and(|s| is_generic_leg_noun(&s.text))) => {
                    let (a, r) = self.resolve_bare_legislation(position);
                    (a.map(Target::Authority), r, None)
                }
                Form::Reference => self.resolve_named_reference(position, &history.records, None),
                Form::Short => { let (a, r) = self.short(position, &history.records, *previous); (a.map(Target::Authority), r, None) }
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
                if !is_bare_locator(citation) { *self.leg_target_counts.entry(t).or_default() += 1; }
                if !self.in_authority_list.contains(&citation.index) { self.record_leg_ref(position, auth_pos); }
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
                .or_else(|| entries.last().map(|&(_, p)| p))
        });
        output.push(Resolution { index: citation.index, antecedent, url, source_part, target_part, reason });
        if record_full && self.has_record_readers {
            history.records.push(self.source_record(range, citation.full_span.text.clone(), target, citation.short_name.clone(), None, citation.authority));
        }
    }

    fn resolve_table_alias(&self, name: &str, at: usize, leg_only: bool, explicit_only: bool) -> crate::authority_table::AliasLookup {
        self.authority_table.resolve_alias_with(name, at, leg_only, explicit_only, |b| {
            let pos = (!self.in_authority_list.contains(&b.citation_index)).then(|| self.position_of(b.citation_index))??;
            (self.done[pos] && !cites_record(&self.citations[pos])).then(|| (self.full_authority[pos], b.ambiguous || self.citations[pos].is_ambiguous()))
        })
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
                if let Some(members) = self.authority_members.get(&auth) {
                    let cand_years: Vec<u16> = members.iter().flat_map(|&pos| {
                        let c = &self.citations[pos];
                        matchers::explicit_years(&c.span.text).into_iter().chain(c.fields.year_number.and_then(|y| u16::try_from(y).ok()))
                    }).collect();
                    if !cand_years.is_empty() && !ref_years.iter().any(|y| cand_years.contains(y)) { return false; }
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
                match self.resolve_table_alias(name, citation.span.start, is_leg, true) {
                    AL::Ambiguous if is_leg && !generic_noun => return Some((None, "ambiguous_name", None)),
                    AL::Unique(auth) if generic_noun && is_leg && self.generic_alias_superseded_by_root(citation, auth) => {
                        if let Some(local) = self.position_of(citation.index)
                            .and_then(|pos| self.unique_paragraph_legislation(pos, 1_000, |a| self.locator_fits(&citation.pinpoints, &Target::Authority(a), true)))
                            .filter(|&a| a != auth)
                        { return Some((Some(Target::Authority(local)), "bare_act_legislation", None)); }
                    }
                    AL::Unique(auth) if auth_ok(auth, generic_noun) => {
                        let found = self.fit_target(citation, Target::Authority(auth), is_leg || self.linking.locators);
                        if is_leg || found.0.is_some() { return Some(found); }
                    }
                    AL::None if is_leg && !generic_noun => {
                        if let AL::Unique(auth) = self.resolve_table_alias(name, citation.span.start, true, false) {
                            if auth_ok(auth, false) {
                                let found = self.fit_target(citation, Target::Authority(auth), true);
                                if found.0.is_some() { return Some(found); }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        (is_leg && has_reason(citation, "defined_instrument_reference")).then_some((None, "short_form_unmatched", None))
    }

    fn local_preceding(&self, position: usize, other: usize, max_gap: usize, no_blank: bool) -> bool {
        let (citation, other_end) = (&self.citations[position], cite_end(&self.citations[other]));
        if other_end > citation.span.start { return false; }
        match (self.note_of.get(position).copied().flatten(), self.note_of.get(other).copied().flatten()) {
            (Some(a), Some(b)) => a == b,
            (None, None) => citation.span.start.saturating_sub(other_end) <= max_gap
                && self.text.and_then(|t| t.get(other_end..citation.span.start)).is_none_or(|b| {
                    (!no_blank || !crate::text::has_blank_line(b))
                        && !self.has_named_statute_in(other_end, citation.span.start, citation.pinpoints.first().map(|p| p.kind), None, &[], None)
                }),
            _ => false,
        }
    }

    fn resolve_named_reference(&mut self, position: usize, records: &[ReferenceSource], unmatched: Option<&'static str>) -> Found {
        let (authority, reason) = self.by_name(position, reference_name(&self.citations[position]), records);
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
        if self.done_leg_full.iter().any(|&other| self.name_words(other).iter().any(|nw| {
            key_words.iter().all(|kw| nw.iter().any(|w| w == kw))
                && (key_has_act || !nw.iter().any(|w| matches!(w.as_str(), "act" | "acts" | "bill")))
        })) { return (None, reason, None); }
        let found_intro = self.named_leg_intros.get(&key).copied().or_else(|| {
            fn pick_unique(mut iter: impl Iterator<Item = (usize, usize)>) -> Option<(usize, usize)> {
                let first = iter.next()?;
                iter.all(|(a, _)| a == first.0).then_some(first)
            }
            if key_words.len() >= 2 {
                let key_is_undated_const = key_words.last() == Some(&"constitution");
                pick_unique(self.named_leg_intros.iter().filter_map(|(existing_key, &pair)| {
                    let ew: Vec<&str> = existing_key.split_whitespace().collect();
                    let paren_const = key_is_undated_const && self.text.is_some_and(|t| {
                        let fc = &self.citations[pair.1];
                        t[..fc.full_span.start].trim_end().ends_with('(') && t[fc.full_span.end..].trim_start().starts_with(')')
                    });
                    (!paren_const && ew.len() > key_words.len() && key_words.iter().all(|kw| ew.contains(kw))).then_some(pair)
                }))
            } else if key_words.len() == 1 && (3..=8).contains(&key.len()) {
                let raw = citation.style.as_ref().map_or("", |s| s.text.trim());
                raw.bytes().all(|b| b.is_ascii_uppercase()).then(|| {
                    pick_unique(self.named_leg_intros.values().copied().filter(|&(_, pos)| {
                        let c = &self.citations[pos];
                        acronym_of(c.style.as_ref().map_or(c.span.text.as_str(), |s| s.text.as_str())) == raw
                    }))
                }).flatten()
            } else { None }
        });
        let Some((first_idx, first_pos)) = found_intro else {
            self.named_leg_intros.insert(key, (citation.index, position));
            return (None, reason, None);
        };
        let (style_text, first_cite) = (citation.style.as_ref().map_or("", |s| s.text.as_str()), &self.citations[first_pos]);
        let (ref_years, first_years) = (matchers::explicit_years(&citation.span.text), matchers::explicit_years(&first_cite.span.text));
        let ok = (ref_years.is_empty() || first_years.is_empty() || ref_years.iter().any(|y| first_years.contains(y)))
            && same_prov_family(citation, first_cite)
            && citation.pinpoints.first().is_none_or(|p| self.citation_fits(p, first_cite, true))
            && !matchers::contrasts_with_dated_version(self.text, cite_end(citation), style_text);
        if ok { (Some(Target::Authority(first_idx)), "named_legislation_first", None) } else { (None, reason, None) }
    }

    fn resolve_bare_legislation(&mut self, position: usize) -> (Option<usize>, &'static str) {
        let citation = &self.citations[position];
        let is_bare_prov = has_reason(citation, "bare_provision_reference");
        let fits = |auth: usize| self.locator_fits(&citation.pinpoints, &Target::Authority(auth), true);
        let lead_word = citation.style.as_ref().and_then(|s| {
            (s.start > citation.span.start).then(|| citation.span.text.get(..s.start - citation.span.start)
                .and_then(|l| l.split_whitespace().last())).flatten()
        });
        let (is_that, is_this) = (lead_word.is_some_and(|w| matches!(w, "that" | "those" | "same" | "said")),
            lead_word.is_some_and(|w| matches!(w, "this" | "these")));
        if !is_bare_prov && !is_that && !is_this {
            if let Some(style) = citation.style.as_ref() {
                let stripped = style.text.split_once(char::is_whitespace).and_then(|(h, r)| {
                    crate::text::matches_ascii_ci(h, &["said", "same", "amended", "principal", "relevant", "governing",
                        "applicable", "impugned", "present", "current"]).then_some(r.trim_start())
                });
                for cand in std::iter::once(style.text.as_str()).chain(stripped) {
                    if let crate::authority_table::AliasLookup::Unique(auth) = self.resolve_table_alias(cand, citation.span.start, true, true) {
                        if !self.generic_alias_superseded_by_root(citation, auth) && fits(auth) { return (Some(auth), "bare_act_legislation"); }
                    }
                }
            }
        }
        let pin_kind = citation.pinpoints.first().map(|p| p.kind);
        let ref_noun = citation.style.as_ref().map_or(citation.span.text.as_str(), |s| s.text.as_str()).split_whitespace().last();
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
        let mut matching_authorities: std::collections::BTreeSet<usize> = if has_bare_foundational {
            Default::default()
        } else {
            let mut set: std::collections::BTreeSet<_> = self.done_leg_full.iter().copied()
                .filter(|&o| self.citations[o].span.start < citation.span.start && self.resolved[o].is_some() && self.legislation_fits(citation, o))
                .map(|o| self.full_authority[o]).collect();
            for &(idx, pos) in self.named_leg_intros.values() {
                if self.citations[pos].span.start < citation.span.start && self.legislation_fits(citation, pos) { set.insert(idx); }
            }
            set
        };
        if matching_authorities.is_empty() {
            if !is_that && !is_this && !self.in_authority_list.contains(&citation.index) {
                if let Some(key) = bare_foundational_key {
                    if let Some(&(first_idx, first_pos)) = self.bare_foundational_intros.get(key) {
                        let fc = &self.citations[first_pos];
                        if same_prov_family(citation, fc) && citation.pinpoints.first().is_none_or(|p| self.citation_fits(p, fc, true))
                            && !matchers::contrasts_with_dated_version(self.text, cite_end(citation), key)
                        { return (Some(first_idx), "foundational_legislation_first"); }
                    } else if !self.has_named_statute_in(0, citation.span.start, pin_kind, ref_noun, &[], None) {
                        self.bare_foundational_intros.insert(key, (citation.index, position));
                    }
                }
            }
            return (None, "no_match");
        }
        if !is_that && !is_this && matching_authorities.len() == 1 {
            let only = matching_authorities.pop_first().unwrap();
            let near_ok = bare_foundational_key.is_some() || self.authority_positions.get(&only).is_some_and(|ps| ps.iter().any(|&o| {
                o != position && !self.in_authority_list.contains(&self.citations[o].index) && !is_bare_ref(&self.citations[o])
                    && self.local_preceding(position, o, 6_000, false)
            }));
            if near_ok && !self.has_prior_conflicting_statute(only, citation.span.start, pin_kind, ref_noun) && fits(only) {
                return (Some(only), "bare_act_legislation");
            }
            if let Some((a, w)) = self.resolve_bare_provision_by_root(position, pin_kind, &fits) { return (Some(a), w); }
            return (None, "no_match");
        }
        if !self.linking.principal_statute {
            let found = if is_that { self.local_legislation(position, 350, true, true, true, false, &fits) }
                else { self.unique_paragraph_legislation(position, 350, &fits) };
            if let Some(auth) = found { return (Some(auth), "bare_act_legislation"); }
            if !is_this { if let Some((a, w)) = self.resolve_bare_provision_by_root(position, pin_kind, &fits) { return (Some(a), w); } }
            return (None, "no_match");
        }
        let found = self.local_legislation(position, 350, false, false, false, false, fits);
        (found, if found.is_some() { "bare_act_legislation" } else { "no_match" })
    }

    fn record_leg_ref(&mut self, position: usize, auth_pos: usize) {
        self.done_leg_refs.push(position);
        let c = &self.citations[position];
        if c.pinpoints.is_empty() { return; }
        let bare = is_bare_ref(c);
        for key in c.pinpoints.iter().filter_map(provision_root_key) {
            let bucket = self.done_leg_by_root.entry(key).or_default();
            if bucket.last().is_none_or(|&(p, _, _)| p != position) { bucket.push((position, auth_pos, bare)); }
        }
    }

    fn resolve_bare_provision_by_root(&self, position: usize, pin_kind: Option<PinpointKind>, fits: &impl Fn(usize) -> bool) -> Option<(usize, &'static str)> {
        let citation = &self.citations[position];
        let ref_roots: Vec<_> = citation.pinpoints.iter().filter_map(provision_root_key).collect();
        if ref_roots.is_empty() { return None; }
        let has_specific_root = ref_roots.iter().any(|(_, r)| r.contains('.')
            || r[..r.bytes().take_while(u8::is_ascii_digit).count()].parse::<u32>().is_ok_and(|n| n >= 25));
        let (mut same_para, mut doc_roots, mut doc_latest) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new(), 0usize);
        for key in &ref_roots {
            let Some(entries) = self.done_leg_by_root.get(key) else { continue };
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
            .is_some_and(|ms| ms.iter().all(|&p| citation_title_has_any(&self.citations[p], &["amendment", "amending"])));
        if same_para.len() == 1 {
            let only = *same_para.iter().next().unwrap();
            if !is_amendment_auth(only) && fits(only) { return Some((only, "bare_provision_same_root")); }
        }
        if doc_roots.len() == 1 && citation.span.start.saturating_sub(doc_latest) <= 2_500 {
            let only = *doc_roots.iter().next().unwrap();
            if !is_amendment_auth(only) && (self.linking.principal_statute
                || !self.has_named_statute_in(doc_latest, citation.span.start, pin_kind, None, &[], Some(only))) && fits(only)
            { return Some((only, "bare_provision_root_affinity")); }
        }
        None
    }

    fn generic_alias_superseded_by_root(&self, citation: &Citation, auth: usize) -> bool {
        let Some(entries) = citation.pinpoints.first().and_then(provision_root_key).and_then(|r| self.done_leg_by_root.get(&r)) else { return false };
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
        let my_note = self.note_of.get(position).copied().flatten();
        let para_start = if whole_paragraph && my_note.is_none() {
            self.text.and_then(|t| t.get(..citation.span.start)).and_then(crate::text::rfind_blank_line_end).unwrap_or(0)
        } else { 0 };
        let (mut seen, mut best) = (std::collections::BTreeSet::new(), None::<(usize, usize)>);
        for &other in self.done_leg_refs.iter().rev() {
            if other == position || (skip_bare && is_bare_ref(&self.citations[other])) { continue; }
            let other_end = cite_end(&self.citations[other]);
            if whole_paragraph {
                if self.note_of.get(other).copied().flatten() != my_note || other_end > citation.span.start || self.citations[other].span.start < para_start { continue; }
            } else if !self.local_preceding(position, other, max_gap, no_blank) { continue; }
            let Some(auth_pos) = self.legislation_auth_pos(other).filter(|&p| self.legislation_fits(citation, p)) else { continue };
            let amended_by_subordinate = citation_title_has_any(&self.citations[other], &["amendment", "amending"])
                && self.text.and_then(|t| {
                    let s = self.citations[other].style.as_ref().map_or(self.citations[other].span.start, |st| st.start);
                    t.get(crate::text::window_start(t, s, 32)..s)
                }).is_some_and(|before| {
                    let b = before.trim_end();
                    let b = b.strip_suffix("the").or_else(|| b.strip_suffix("The")).map_or(b, str::trim_end);
                    crate::text::ends_ascii_ci(b, &["as amended by"])
                });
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
            let Some(raw_noun) = reference.style.as_ref().map_or(reference.span.text.as_str(), |s| s.text.as_str()).split_whitespace().last() else { return true };
            let noun = raw_noun.trim_end_matches(|c: char| !c.is_alphabetic());
            let mut buf = [0u8; 16];
            let Some(slot) = buf.get_mut(..noun.len()) else { return true };
            slot.copy_from_slice(noun.as_bytes());
            slot.make_ascii_lowercase();
            return candidate_matches_leg_noun(candidate, std::str::from_utf8(slot).unwrap_or(""), false).unwrap_or(true);
        }
        if reference.span.text.trim_start().get(..3).is_some_and(|h| h.eq_ignore_ascii_case("reg"))
            && !candidate_matches_leg_noun(candidate, "regulation", false).unwrap_or(false)
        { return false; }
        reference.pinpoints.first().is_none_or(|pin| self.citation_fits(pin, candidate, true))
    }

    pub(super) fn authority_words_contains(&self, auth: usize, lower_word: &str) -> bool {
        let mut cache = self.authority_words_cache.borrow_mut();
        cache.entry(auth).or_insert_with(|| {
            let fb = self.position_of(auth);
            let members = self.authority_members.get(&auth).map(Vec::as_slice).unwrap_or_else(|| fb.as_slice());
            members.iter().flat_map(|&p| [self.citations[p].style.as_ref().map(|s| s.text.as_str()), Some(self.citations[p].span.text.as_str())])
                .flatten().flat_map(words).collect()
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
            && (!exclude_plural_acts || !has("acts")),
        _ => return None,
    })
}

#[inline]
fn has_reason(c: &Citation, tag: &str) -> bool { c.reasons.iter().any(|r| r == tag) }
#[inline]
fn is_bare_ref(c: &Citation) -> bool { c.reasons.iter().any(|r| matches!(r.as_str(), "bare_provision_reference" | "bare_act_reference")) }
#[inline]
fn is_generic_leg_noun(name: &str) -> bool {
    crate::text::matches_ascii_ci(name.trim(), &[
        "act", "the act", "regulations", "the regulations", "regulation", "the regulation",
        "order", "the order", "rules", "the rules", "code", "the code",
        "law", "the law", "bill", "the bill", "ordinance", "the ordinance", "charter", "the charter",
    ])
}
#[inline]
fn cite_end(c: &Citation) -> usize { c.full_span.end.max(c.span.end) }
#[inline]
fn same_prov_family(a: &Citation, b: &Citation) -> bool {
    !matches!((a.pinpoints.first().map(|p| p.kind), b.pinpoints.first().map(|p| p.kind)),
        (Some(PinpointKind::Article), Some(PinpointKind::Section | PinpointKind::Subsection))
        | (Some(PinpointKind::Section | PinpointKind::Subsection), Some(PinpointKind::Article)))
}
#[inline]
fn written_text(c: &Citation) -> &str { if c.full_span.text.is_empty() { &c.span.text } else { &c.full_span.text } }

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
    let is_subdiv = |w: &str| matches!(w, "schedule" | "schedules" | "part" | "parts" | "chapter" | "chapters"
        | "division" | "subdivision" | "appendix" | "annex" | "annexure" | "preamble");
    if ws.windows(2).any(|p| matches!(p[1].as_str(), "to" | "of") && is_subdiv(&p[0]))
        || (is_subdiv(&ws[0]) && ws[1..].iter().any(|w| matches!(w.as_str(), "to" | "of")))
    { return None; }
    let is_leg_noun = |w: &str| matches!(w, "act" | "acts" | "code" | "codes" | "constitution" | "charter" | "charte"
        | "convention" | "treaty" | "covenant" | "protocol" | "rules" | "rule" | "regulations" | "regulation"
        | "ordinance" | "ordinances" | "statute" | "statutes" | "directive" | "decree" | "proclamation" | "order" | "bill" | "law" | "laws" | "loi");
    let is_generic = |w: &str| w.bytes().all(|b| b.is_ascii_digit()) || matches!(w,
        "the" | "of" | "for" | "and" | "in" | "on" | "to" | "at" | "by" | "with" | "from" | "under" | "as" | "no"
        | "this" | "that" | "these" | "those" | "said" | "same" | "such" | "amended" | "amending" | "principal"
        | "relevant" | "governing" | "applicable" | "impugned" | "present" | "current" | "former" | "earlier"
        | "previous" | "prior" | "new" | "old" | "other" | "another" | "state" | "federal" | "provincial"
        | "national" | "municipal" | "local" | "domestic" | "foreign" | "common" | "case" | "customary"
        | "natural" | "statutory" | "existing" | "proposed" | "draft" | "model" | "uniform" | "original"
        | "revised" | "consolidated" | "repealed" | "subsequent" | "preceding" | "following" | "subject"
        | "disputed" | "aforesaid" | "abovementioned" | "aforementioned");
    (ws.iter().any(|w| is_leg_noun(w)) && ws.iter().any(|w| w.len() >= 3 && !is_leg_noun(w) && !is_generic(w)))
        .then(|| authorities::canonical_leg_title(&ws))
}

pub(super) fn ibid_names_in(between: &str) -> Vec<String> {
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
    !nb.is_empty() && nb.len() <= hb.len() && (0..=hb.len() - nb.len()).any(|i| {
        hb[i..i + nb.len()].eq_ignore_ascii_case(nb)
            && (i == 0 || !hb[i - 1].is_ascii_alphabetic())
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

#[derive(Clone, Copy)]
enum InstKind { Act, Ordinance, Ordinances, Code, Bill, Constitution, Charter, Treaty, Regulation, Regulations, Rule, Rules, Directive, Order }

struct PriorStatuteWord { prev_off: usize, word_end: usize, prev_lower: String, kind: InstKind }

#[inline]
fn statute_word_compatible(kind: InstKind, noun_lower: Option<&str>, pin_kind: Option<PinpointKind>) -> bool {
    use InstKind as I;
    match noun_lower {
        Some("act" | "statute" | "law") => matches!(kind, I::Act | I::Ordinance),
        Some("code") => matches!(kind, I::Code),
        Some("ordinance") => matches!(kind, I::Ordinance | I::Ordinances),
        Some("bill") => matches!(kind, I::Bill),
        Some("constitution") => matches!(kind, I::Constitution),
        Some("charter") => matches!(kind, I::Charter),
        Some("treaty" | "convention" | "covenant" | "protocol") => matches!(kind, I::Treaty),
        Some("regulation" | "regulations") => matches!(kind, I::Regulation | I::Regulations),
        Some("rule" | "rules") => matches!(kind, I::Rule | I::Rules),
        _ => match pin_kind {
            Some(PinpointKind::Section | PinpointKind::Subsection) => matches!(kind, I::Act | I::Code | I::Ordinance | I::Bill),
            Some(PinpointKind::Article) => matches!(kind, I::Constitution | I::Charter | I::Treaty | I::Directive | I::Code),
            Some(PinpointKind::Rule) => matches!(kind, I::Rules | I::Regulations | I::Order),
            _ => !matches!(kind, I::Order | I::Ordinances | I::Rule),
        },
    }
}

fn index_prior_statute_words(text: &str) -> Vec<PriorStatuteWord> {
    use InstKind as I;
    const WORDS: &[(&str, InstKind)] = &[
        ("Act", I::Act), ("Statute", I::Act), ("Law", I::Act), ("Ordinance", I::Ordinance), ("Ordinances", I::Ordinances),
        ("Code", I::Code), ("Codes", I::Code), ("Bill", I::Bill), ("Constitution", I::Constitution), ("Charter", I::Charter),
        ("Charte", I::Charter), ("Treaty", I::Treaty), ("Convention", I::Treaty), ("Covenant", I::Treaty), ("Protocol", I::Treaty),
        ("Regulation", I::Regulation), ("Regulations", I::Regulations), ("Rule", I::Rule), ("Rules", I::Rules),
        ("Directive", I::Directive), ("Order", I::Order),
    ];
    static AC: std::sync::LazyLock<aho_corasick::AhoCorasick> = std::sync::LazyLock::new(|| {
        aho_corasick::AhoCorasick::builder().match_kind(aho_corasick::MatchKind::LeftmostLongest)
            .build(WORDS.iter().map(|&(w, _)| w)).expect("prior statute words DFA")
    });
    let mut out = Vec::new();
    for m in AC.find_iter(text) {
        let (ws, we) = (m.start(), m.end());
        let seg_start = text[..ws].rfind(char::is_whitespace).map_or(0, |i| i + text[i..].chars().next().unwrap().len_utf8());
        let seg_end = we + text[we..].find(char::is_whitespace).unwrap_or(text.len() - we);
        if text[seg_start..ws].chars().any(char::is_alphanumeric) || text[we..seg_end].chars().any(char::is_alphanumeric) { continue; }
        let before = text[..seg_start].trim_end_matches(|c: char| !c.is_alphanumeric());
        if before.is_empty() { continue; }
        let prev_seg = before.rfind(char::is_whitespace).map_or(0, |i| i + before[i..].chars().next().unwrap().len_utf8());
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
        let mut depth = 0;
        let open = text[..end].char_indices().rev().find(|&(_, c)| { depth += match c { ')' => 1, '(' => -1, _ => 0 }; depth == 0 })?.0;
        if !text[open + 1..].starts_with(char::is_lowercase) { return None; }
        end = closing(&text[..open]);
    }
    let floor = styled_floor(text, crate::text::window_start(text, end, 300).max(bound).min(end), end);
    let start = case_style_start(text, end, floor);
    if start >= end { return None; }
    let parties = CASE_VERSUS.find_all(&text[start..end]).last().map_or(start, |v| start + v.end());
    if text[parties..end].split(|c: char| c.is_whitespace() || c == ',').any(|w| w.starts_with(char::is_lowercase) && !PARTICLE.is_match(w)) { return None; }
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
        if name.is_empty() || !(name.starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit()) || PARTICLE.is_match(name)) { break; }
        if name.len() < bare.len() { end += name.len(); break; }
        end += word.len();
    }
    let end = text[..end].trim_end().len();
    let start = case_style_start(text, end, floor);
    (start < end).then(|| span(text, start..end))
}

fn instrument_title(c: &Citation) -> Option<&str> { c.fields.instrument_title.as_deref().filter(|_| c.format.is_none()) }

pub(crate) fn classify_repeated_citations(citations: &mut [Citation], authority_list: &[std::ops::Range<usize>]) {
    let (mut seen, mut instruments) = (HashSet::<(String, String, String)>::new(), HashSet::new());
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
        let explicit_at = c.fields.pin_cite.as_ref().is_some_and(|p| p.text.trim_start().get(..3).is_some_and(|h| h.eq_ignore_ascii_case("at ")));
        if c.style.is_none() && !c.pinpoints.is_empty() && !explicit_at && seen.contains(&key) { c.form = Form::Short; }
        else { seen.insert(key); }
    }
}


