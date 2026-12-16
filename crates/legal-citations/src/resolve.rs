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

/// Whether a part's own link gives way to its source fallback: a Canadian case citing the SCR.
#[cfg_attr(not(feature = "canada"), allow(unused_variables))]
fn prefers_fallback(kind: &str, text: &str) -> bool {
    #[cfg(feature = "canada")]
    return crate::url::source_prefers_fallback(kind, text);
    #[cfg(not(feature = "canada"))]
    false
}

pub(super) fn strip_note_number(words: &str) -> &str {
    let trimmed = words.trim_start();
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=4).contains(&digits)
        && trimmed[digits..].starts_with(|c: char| c.is_whitespace() || c == '.')
    {
        trimmed[digits..].trim_start_matches(['.', ' ', '\t'])
    } else {
        words
    }
}

fn unique_resource<T: PartialEq>(resources: impl IntoIterator<Item = Option<T>>) -> Option<T> {
    let mut resources = resources.into_iter();
    let first = resources.next()?;
    resources.all(|resource| resource == first).then_some(first).flatten()
}

/// Set [`Citation::antecedent`] on every short form, supra, ibid and reference, read one by one at the default tier.
pub fn resolve(citations: &mut [Citation]) {
    let resolutions = resolve_with_reasons(citations);
    set_antecedents(citations, &resolutions);
}

/// Each resolution's antecedent on its citation, the first that holds its index.
pub(crate) fn set_antecedents(citations: &mut [Citation], resolutions: &[Resolution]) {
    let mut positions = HashMap::with_capacity(citations.len());
    for (position, citation) in citations.iter().enumerate() { positions.entry(citation.index).or_insert(position); }
    for resolution in resolutions {
        if let Some(&position) = positions.get(&resolution.index) { citations[position].antecedent = resolution.antecedent; }
    }
}

/// Shared document inputs for [`resolve_with_sources`].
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
        notes: None,
        links: &[],
        reading_order: None,
        source_parts: &[],
        linking: &linking,
        extents: &[],
        text: None,
        authority_list: None,
        authority_table: None,
        need_urls: true,
    })
}

/// Resolve references against ordered citation and source-part identities with `linking`'s mechanisms. A document's
/// notes split into parts are read as their rows; citations outside them one by one. URLs enrich the result after an
/// antecedent has been identified.
pub(crate) fn resolve_with_sources(citations: &[Citation], input: ResolveInput<'_>) -> Vec<Resolution> {
    let ResolveInput { notes, links, reading_order, source_parts, linking, extents, text, authority_list, authority_table, need_urls } = input;
    if !need_urls && citations.iter().all(|c| c.form == Form::Full) {
        return Vec::new();
    }
    let notes = notes.filter(|notes| !notes.is_empty());
    let notes_sorted = notes.is_some_and(|ns| ns.windows(2).all(|w| w[0].start <= w[1].start));
    let find_note = |offset: usize| -> Option<usize> {
        let ns = notes?;
        if notes_sorted {
            let idx = ns.partition_point(|n| n.start <= offset);
            idx.checked_sub(1).filter(|&i| offset < ns[i].end)
        } else {
            ns.iter().position(|n| n.start <= offset && offset < n.end)
        }
    };
    let note_of: Vec<Option<usize>> = citations.iter().map(|citation| find_note(citation.span.start)).collect();
    let inferred;
    let lists = match authority_list {
        Some(ranges) => ranges,
        None => {
            inferred = text.map(|text| legal_structure::authority_list_ranges(
                text, citations, notes.unwrap_or_default())).unwrap_or_default();
            &inferred
        }
    };
    let in_authority_list: std::collections::HashSet<_> = citations.iter()
        .filter(|c| lists.iter().any(|range| range.contains(&c.span.start)))
        .map(|c| c.index).collect();
    let full_indices: HashSet<usize> = citations.iter().filter(|c| c.form == Form::Full).map(|c| c.index).collect();
    let clustered = authorities::full_clusters(citations, links).into_iter().flat_map(|cluster| {
        let first = cluster.iter().copied()
            .find(|index| full_indices.contains(index) && !in_authority_list.contains(index))
            .or_else(|| cluster.iter().copied().find(|index| full_indices.contains(index)))
            .unwrap_or(cluster[0]);
        cluster.into_iter().map(move |index| (index, first))
    }).collect::<HashMap<_, _>>();
    let full_authority: Vec<_> = citations.iter().map(|citation|
        clustered.get(&citation.index).copied().unwrap_or_else(|| authority_of_full(citation))).collect();
    let mut authority_members = HashMap::<usize, Vec<usize>>::new();
    let mut history_heads: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut parallel_heads: HashMap<usize, usize> = HashMap::new();
    let mut ambiguous_indices = HashSet::new();
    for (position, citation) in citations.iter().enumerate() {
        if citation.form == Form::Full {
            authority_members.entry(full_authority[position]).or_default().push(position);
        }
        for item in &citation.history {
            if let Some(target_idx) = item.target {
                history_heads.entry(target_idx).or_default().push(position);
            }
        }
        if note_of[position].is_none() {
            if let Some(group) = citation.parallel_group {
                parallel_heads.entry(group).or_insert(position);
            }
        }
        if citation.is_ambiguous() {
            ambiguous_indices.insert(citation.index);
        }
    }
    let history_targets: HashSet<usize> = history_heads.keys().copied().collect();
    let note_count = notes.map_or(0, <[_]>::len);
    let mut note_citations = vec![Vec::new(); note_count];
    for (position, &note) in note_of.iter().enumerate() {
        if let Some(n) = note { note_citations[n].push(position); }
    }
    let mut note_parts = vec![Vec::new(); note_count];
    let mut part_note = vec![None; source_parts.len()];
    if let Some(notes) = notes {
        for (part_idx, part) in source_parts.iter().enumerate() {
            let n = if notes_sorted {
                notes.partition_point(|n| n.start <= part.start).checked_sub(1).filter(|&n| part.end <= notes[n].end)
            } else {
                notes.iter().position(|r| r.start <= part.start && part.end <= r.end)
            };
            if let Some(n) = n {
                note_parts[n].push(part_idx);
                part_note[part_idx] = Some(n);
            }
        }
    }
    let owned_table;
    let authority_table = match authority_table {
        Some(table) => table,
        None => {
            owned_table = crate::authority_table::AuthorityTable::build(
                citations,
                source_parts,
                notes.unwrap_or(&[]),
            );
            &owned_table
        }
    };
    let has_any_ref = citations.iter().any(|c| c.form != Form::Full);
    let has_ibid_or_short = reading_order.is_some()
        || citations.iter().any(|c| matches!(c.form, Form::Ibid | Form::Short));
    let has_record_readers = has_any_ref
        && (!source_parts.is_empty()
            || citations.iter().any(|c| {
                matches!(c.form, Form::Supra | Form::Ibid | Form::Short)
                    || (c.form == Form::Reference && !is_bare_ref(c) && !is_bare_locator(c))
            }));
    let dense_indices = citations.iter().enumerate().all(|(pos, c)| c.index == pos);
    let positions = if dense_indices {
        HashMap::new()
    } else {
        citations.iter().enumerate().map(|(position, citation)| (citation.index, position)).collect()
    };
    let mut resolver = Resolver {
        citations, text, extents, notes, note_of, full_authority, authority_members, reading_order, source_parts, linking,
        in_authority_list, history_targets, history_heads, parallel_heads,
        ambiguous_indices, note_citations, note_parts, part_note,
        done_full: Vec::new(), done_full_set: HashSet::new(),
        done_leg_or_unknown: Vec::new(), done_leg_or_unknown_set: HashSet::new(),
        done_leg_full: Vec::new(), done_leg_refs: Vec::new(),
        done_leg_by_root: HashMap::new(),
        authority_positions: HashMap::new(), leg_target_counts: HashMap::new(),
        authority_table, instrument_titles: HashMap::new(),
        named_leg_intros: HashMap::new(), bare_foundational_intros: HashMap::new(),
        resolved: vec![None; citations.len()], done: vec![false; citations.len()],
        source_urls: HashMap::new(), source_origins: HashMap::new(), renumbered: false, drift: None,
        names: citations.iter().map(|_| OnceCell::new()).collect(),
        name_words: citations.iter().map(|_| OnceCell::new()).collect(),
        authority_words_cache: RefCell::new(HashMap::new()),
        citation_part_cache: RefCell::new(vec![None; source_parts.len()]),
        done_full_by_hash: RefCell::new((0, HashMap::new())),
        noted_full_by_words: OnceCell::new(),
        prior_statute_words: OnceCell::new(),
        positions,
        dense_indices,
        need_urls,
        has_ibid_or_short,
        has_record_readers,
    };
    if linking.renumbered_notes || linking.confirmed_drift {
        let drifts = resolver.renumbering();
        // A document renumbered its notes when at least three supras each name exactly one earlier citation in
        // another note than the one they number; its drift is the distance most of them share.
        resolver.renumbered = linking.renumbered_notes && drifts.len() >= 3;
        let mut counts = HashMap::new();
        for drift in &drifts { *counts.entry(*drift).or_insert(0usize) += 1; }
        resolver.drift = counts.into_iter().max_by_key(|&(drift, count)| (count, -drift.abs()))
            .filter(|&(_, count)| count >= 2 && count * 2 >= drifts.len()).map(|(drift, _)| drift);
    }
    resolver.run()
}

/// The ways a reference writes a court in parentheses: its id in capitals ("ONSC") and its name as cited.
fn court_spellings(court: &crate::CourtRef) -> [String; 2] {
    [court.id.to_uppercase(), court.text.clone()]
}

/// The most pages a reported decision is taken to run past its first page where its extent is unknown: a rule of
/// thumb standing in for lengths profiled by reporter, court and year.
const LONGEST_REPORT: u64 = 350;

struct Resolver<'a, 't> {
    citations: &'a [Citation],
    /// The document the citations and notes are spans of, where the caller gives it.
    text: Option<&'a str>,
    /// What the host knows of works' extents ([`crate::Options::extents`]).
    extents: &'a [crate::Extent],
    notes: Option<&'a [NoteRange]>,
    /// Note position (into `notes`) holding each citation.
    note_of: Vec<Option<usize>>,
    /// Resolved authority of each citation position.
    resolved: Vec<Option<Target>>,
    done: Vec<bool>,
    full_authority: Vec<usize>,
    authority_members: HashMap<usize, Vec<usize>>,
    reading_order: Option<Vec<usize>>,
    source_parts: &'a [SourcePart],
    source_urls: HashMap<Target, String>,
    source_origins: HashMap<Target, usize>,
    /// Whether a document's supra note numbers drift from the notes their names cite (its notes
    /// were renumbered and its supras were not).
    renumbered: bool,
    /// The distance most of a document's drifting supras share between the note they write and the one that cites
    /// the work they name ([`Self::renumbering`]).
    drift: Option<i64>,
    /// Each citation's [`candidate_names`], and the [`words`] of each, read once.
    names: Vec<OnceCell<Vec<String>>>,
    name_words: Vec<OnceCell<Vec<Vec<String>>>>,
    /// The mechanisms references link with.
    linking: &'a Linking,
    /// Indices of full/reference citations sitting inside a Table/List of Authorities.
    in_authority_list: std::collections::HashSet<usize>,
    /// Citation indices referenced as subsequent history (`citation.history[..].target`).
    history_targets: HashSet<usize>,
    /// Target citation index → head citation positions whose `history` points to it.
    history_heads: HashMap<usize, Vec<usize>>,
    /// Earliest body-text citation position for each `parallel_group`.
    parallel_heads: HashMap<usize, usize>,
    /// Citation indices that are ambiguous, for O(1) lookup during resolution.
    ambiguous_indices: HashSet<usize>,
    /// Citation positions belonging to each note, indexed by note position.
    note_citations: Vec<Vec<usize>>,
    /// Source-part indices belonging to each note, indexed by note position.
    note_parts: Vec<Vec<usize>>,
    /// Note position holding each source part.
    part_note: Vec<Option<usize>>,
    /// `(authority, position)` of each completed non-record `Form::Full` citation.
    done_full: Vec<(usize, usize)>,
    /// Authority IDs present in `done_full` for O(1) membership checks.
    done_full_set: HashSet<usize>,
    /// Subset of `done_full` whose authority is legislation or unknown.
    done_leg_or_unknown: Vec<(usize, usize)>,
    /// Authority IDs present in `done_leg_or_unknown` for O(1) membership checks.
    done_leg_or_unknown_set: HashSet<usize>,
    /// Positions of completed non-authority-list `Form::Full` legislation citations.
    done_leg_full: Vec<usize>,
    /// Positions of completed non-authority-list legislation citations (full or resolved to legislation).
    done_leg_refs: Vec<usize>,
    /// Index from `(PinpointKind, root)` to `(citation_pos, authority_pos, is_bare)` for completed legislative refs.
    done_leg_by_root: HashMap<(PinpointKind, String), Vec<(usize, usize, bool)>>,
    /// Authority index → citation positions belonging to that authority (full or resolved so far).
    authority_positions: HashMap<usize, Vec<usize>>,
    /// Count of completed non-bare-locator citations resolved to each legislative authority target.
    leg_target_counts: HashMap<Target, usize>,
    /// Document-wide authority aliases built once and queried in reading order.
    authority_table: &'t crate::authority_table::AuthorityTable,
    /// Only a jurisdiction-specific reading can use a conventional title.
    /// Plain "Basic Law" may name a different country's constitution.
    instrument_titles: HashMap<&'a str, Option<Target>>,
    /// First unresolved mention `(citation_index, position)` of a specific named legislative
    /// instrument that has no earlier formal `Form::Full` citation in the document.
    named_leg_intros: HashMap<String, (usize, usize)>,
    /// First unresolved mention `(citation_index, position)` of a bare foundational instrument
    /// (`"constitution"`, `"charter"`) when no formal or named counterpart precedes it.
    bare_foundational_intros: HashMap<&'static str, (usize, usize)>,
    /// Cached normalized title/span words per authority.
    authority_words_cache: RefCell<HashMap<usize, HashSet<String>>>,
    /// Cached `citation_part` decision per source-part index.
    citation_part_cache: RefCell<Vec<Option<bool>>>,
    /// Lazily synced zero-alloc hash index from `words_hash(nw)` → `(authority, position)` for completed `done_full`.
    done_full_by_hash: RefCell<(usize, HashMap<u64, Vec<(usize, usize)>>)>,
    /// Lazily built index from `name_words` → `(authority, position)` for noted `Form::Full` citations.
    noted_full_by_words: OnceCell<HashMap<Vec<String>, Vec<(usize, usize)>>>,
    /// Lazily indexed `<CapitalizedWord> <InstrumentWord>` pairs across `self.text`.
    prior_statute_words: OnceCell<Vec<PriorStatuteWord>>,
    /// Each citation's position by its index (empty when `dense_indices` is true).
    positions: HashMap<usize, usize>,
    /// True when `citations[i].index == i` for every citation (avoids `positions` HashMap).
    dense_indices: bool,
    /// Whether callers read `Resolution.url` (false for `crate::extract`).
    need_urls: bool,
    /// Whether any `Form::Ibid`, `Form::Short`, or custom `reading_order` reads `previous`.
    has_ibid_or_short: bool,
    /// Whether any non-bare reference or source part reads `history.records`.
    has_record_readers: bool,
}

/// Functional role of a note `SourcePart` for linking and `ibid` barrier handling.
#[derive(Clone, Copy, Eq, PartialEq)]
enum PartRole {
    Authority,
    Reference,
    OpaqueWork,
    SubordinateHistory,
    Prose,
}

/// What a reference resolves to: an authority (a full citation's index, or its parallel group's first), or a note
/// part ([`SourcePart`]) naming a work no citation names.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum Target {
    Authority(usize),
    Source(usize),
}

/// A reference's reading: what it resolves to, why, and the note number a supra's reading wrote.
type Found = (Option<Target>, &'static str, Option<u64>);

#[derive(Default)]
struct History {
    records: Vec<ReferenceSource>,
    last_part_target: Option<Option<Target>>,
    /// Numbering sequence of the note that set `last_part_target`; ibid stays within its own.
    last_part_sequence: u32,
    /// Split rows: the subsequent history an ibid passed over ("…, rev'g 2022 ONSC 5886"), with the
    /// courts it names, which an ibid naming that court ("Ibid at para 192 (ONSC)") cites instead.
    passed_history: Option<(Option<Target>, Vec<String>)>,
    /// The records the note before the current one registered, which a named ibid reads.
    previous_note_records: (usize, usize),
    /// Split rows: the works each part of the note before named, which an ibid's pinpoint can choose among.
    previous_note_sources: Vec<Option<Target>>,
    /// The record of the current note's principal citation, which a short form written after its subsequent
    /// history or a parenthetical names ([`crate::Linking::short_forms`]).
    principal: Option<usize>,
    /// Split rows: what each part of the current note an ibid could continue from names.
    note_sources: Vec<Option<Target>>,
    /// Index from `Target` → `(note_number, part_index)` for O(1) `target_part` lookup.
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
        if self.dense_indices {
            (index < self.citations.len()).then_some(index)
        } else {
            self.positions.get(&index).copied()
        }
    }

    fn names(&self, position: usize) -> &[String] {
        self.names[position].get_or_init(|| candidate_names(&self.citations[position]))
    }

    fn name_words(&self, position: usize) -> &[Vec<String>] {
        self.name_words[position].get_or_init(|| self.names(position).iter().map(|name| words(name)).collect())
    }

    /// How far each supra whose name is exactly one earlier citation's numbers another note than that
    /// citation's: the citation's note less the one written.
    fn renumbering(&self) -> Vec<i64> {
        let Some(notes) = self.notes else { return Vec::new(); };
        if !self.citations.iter().any(|c| c.form == Form::Supra && c.fields.note.is_some()) {
            return Vec::new();
        }
        let rank = self.reading_rank(notes);
        let mut by_name: HashMap<String, Vec<(usize, u64)>> = HashMap::new();
        let mut numbered = HashSet::new();
        for (at, other) in self.citations.iter().enumerate() {
            if other.form != Form::Full { continue; }
            let Some(note) = self.note_of[at] else { continue };
            let note_num = u64::from(notes[note].number);
            numbered.insert(note_num);
            for raw in [other.explicit_short_name.as_deref(), other.short_name.as_deref()].into_iter().flatten() {
                let entry = by_name.entry(legal_text::fold(raw)).or_default();
                if entry.last().is_none_or(|&(p, _)| p != at) {
                    entry.push((at, note_num));
                }
            }
        }
        let mut drifts = Vec::new();
        for (at, citation) in self.citations.iter().enumerate() {
            if citation.form != Form::Supra { continue; }
            let Some(written) = citation.fields.note.map(u64::from) else { continue };
            if !numbered.contains(&written) { continue; }
            let hint = legal_text::fold(&short_forms::supra_hint(written_text(citation), true));
            if hint.is_empty() { continue; }
            let Some(matches) = by_name.get(&hint) else { continue };
            let pos_rank = rank(at);
            let mut cited: Option<u64> = None;
            let mut unique = true;
            for &(other, note_num) in matches {
                if rank(other) < pos_rank {
                    match cited {
                        None => cited = Some(note_num),
                        Some(prev) if prev == note_num => {}
                        Some(_) => { unique = false; break; }
                    }
                }
            }
            if unique {
                if let Some(cited) = cited.filter(|&c| c != written) {
                    drifts.push(cited as i64 - written as i64);
                }
            }
        }
        drifts
    }

    /// Logical reading-order rank for `position` given `notes`: when any note supplies a body `anchor`,
    /// footnotes sort right after their body anchor rather than at the end of a concatenated unit buffer,
    /// while unanchored numbered notes inherit the preceding anchored note's anchor so footnote numbering stays monotone.
    fn reading_rank<'n>(&'n self, notes: &'n [NoteRange]) -> impl Fn(usize) -> (usize, u8, u32, i64, usize) + 'n {
        let any_anchored = notes.iter().any(|note| note.anchor.is_some());
        let effective_anchors = if any_anchored {
            let mut anchors: Vec<usize> = notes.iter().map(|n| n.anchor.unwrap_or(n.start)).collect();
            let mut ordered: Vec<usize> = (0..notes.len())
                .filter(|&i| notes[i].anchor.is_some() || notes[i].number != u32::MAX)
                .collect();
            ordered.sort_by_key(|&i| (notes[i].sequence, notes[i].number, notes[i].start, i));
            let mut last = 0usize;
            for i in ordered {
                if let Some(a) = notes[i].anchor {
                    last = a;
                } else {
                    anchors[i] = last;
                }
            }
            anchors
        } else {
            Vec::new()
        };
        // Precompute prefix-max `(sequence, number, end)` sorted by `note.end` for O(log M) rank queries.
        let unanchored_prefix = if !any_anchored {
            let mut by_end: Vec<(usize, (u32, u32, usize))> = notes
                .iter()
                .filter(|n| n.number != u32::MAX && n.sequence != u32::MAX)
                .map(|n| (n.end, (n.sequence, n.number, n.end)))
                .collect();
            by_end.sort_unstable_by_key(|&(end, key)| (end, key));
            let mut best = (0u32, 0u32, 0usize);
            for (i, (_, key)) in by_end.iter_mut().enumerate() {
                if i == 0 || *key > best { best = *key; } else { *key = best; }
            }
            by_end
        } else {
            Vec::new()
        };
        move |position: usize| {
            let citation = &self.citations[position];
            if any_anchored {
                if let Some(note) = self.note_of[position] {
                    let n = &notes[note];
                    let anchor = effective_anchors[note];
                    (anchor, 1u8, n.sequence, n.number as i64, citation.span.start)
                } else {
                    (citation.span.start, 0u8, 0u32, -1i64, citation.span.start)
                }
            } else {
                let (sequence, number) = match self.note_of[position] {
                    Some(note) => (notes[note].sequence, notes[note].number as i64),
                    None => {
                        let idx = unanchored_prefix.partition_point(|&(end, _)| end <= citation.span.start);
                        idx.checked_sub(1).map_or((0, -1), |i| {
                            let (seq, num, _) = unanchored_prefix[i].1;
                            (seq, num as i64)
                        })
                    }
                };
                (0, 0, sequence, number, citation.span.start)
            }
        }
    }

    /// Citations in reading order: notes in their supplied order, and a
    /// citation outside every note after the last note that starts before it.
    fn order(&self) -> Vec<usize> {
        if let Some(order) = &self.reading_order { return order.clone(); }
        let mut order = (0..self.citations.len()).collect::<Vec<_>>();
        if let Some(notes) = self.notes {
            let rank = self.reading_rank(notes);
            order.sort_by_key(|&position| rank(position));
        } else {
            order.sort_by_key(|&position| self.citations[position].span.start);
        }
        order
    }

    fn run(mut self) -> Vec<Resolution> {
        let mut history = History::default();
        let mut output = Vec::new();
        let mut previous = None;
        let mut seen = vec![false; self.citations.len()];
        let note_count = self.notes.map_or(0, <[_]>::len);
        let has_anchors = self.notes.is_some_and(|notes| notes.iter().any(|note| note.anchor.is_some()));
        let has_citations: Vec<bool> = self.note_citations.iter().map(|list| !list.is_empty()).collect();
        let mut empty_notes_remaining = has_citations.iter().filter(|&&has| !has).count();
        let mut handled_notes = vec![false; note_count];
        for position in self.order() {
            if seen[position] { continue; }
            if self.in_authority_list.contains(&self.citations[position].index) {
                // A listed authority can be named explicitly, but is never
                // the preceding source for an Id. in the body.
                if self.citations[position].form == Form::Full {
                    self.process_citation(position, &mut history, &mut None, &mut output, None, true);
                } else {
                    output.push(Resolution {
                        index: self.citations[position].index,
                        antecedent: None,
                        url: None,
                        source_part: None,
                        target_part: None,
                        reason: "authority_list",
                    });
                }
                seen[position] = true;
                continue;
            }
            if let Some(note) = self.note_of[position].filter(|_| !self.source_parts.is_empty()) {
                if empty_notes_remaining > 0 {
                    let missing = (0..note_count).filter(|&other|
                        !handled_notes[other] && !has_citations[other]
                            && if self.reading_order.is_none() {
                                let notes = self.notes.unwrap();
                                (notes[other].sequence, notes[other].number) < (notes[note].sequence, notes[note].number)
                            } else { other < note }).collect::<Vec<_>>();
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
            let remaining = (0..note_count).filter(|&note| !handled_notes[note] && !has_citations[note])
                .collect::<Vec<_>>();
            for note in remaining {
                self.dispatch_note(note, has_anchors, &mut history, &mut previous, &mut seen, &mut output);
            }
        }
        output.sort_by_key(|resolution| resolution.index);
        output
    }

    fn dispatch_note(&mut self, note: usize, has_anchors: bool, history: &mut History,
        previous: &mut Option<usize>, seen: &mut [bool], output: &mut Vec<Resolution>) {
        if has_anchors {
            let mut note_previous = *previous;
            self.process_note(note, history, &mut note_previous, seen, output);
        } else {
            self.process_note(note, history, previous, seen, output);
        }
    }

    fn process_note(&mut self, note: usize, history: &mut History, previous: &mut Option<usize>,
        seen: &mut [bool], output: &mut Vec<Resolution>) {
        let mut parts = self.note_parts[note].iter().map(|&index|
            (self.source_parts[index].start, 0u8, index)).collect::<Vec<_>>();
        let part_indices = &self.note_parts[note];
        parts.extend(self.note_citations[note].iter().copied().filter(|&position| {
            let citation = &self.citations[position];
            !part_indices.iter().any(|&part| {
                let part = &self.source_parts[part];
                part.start <= citation.span.start && citation.span.end <= part.end
            })
        }).map(|position| (self.citations[position].span.start, 1u8, position)));
        parts.sort_unstable();
        let prior_records = history.records.len();
        history.note_sources.clear();
        history.principal = None;
        let mut state = PartState { history, previous, seen, output };
        let mut paren_depth = 0i32;
        for (_, event, index) in parts {
            if event == 0 {
                let in_parens = paren_depth > 0;
                self.process_part(note, index, prior_records, in_parens, &mut state);
                for b in self.source_parts[index].text.bytes() {
                    match b {
                        b'(' => paren_depth += 1,
                        b')' => paren_depth = (paren_depth - 1).max(0),
                        _ => {}
                    }
                }
            } else if !state.seen[index] {
                self.process_citation(index, state.history, state.previous, state.output, None, true);
                state.seen[index] = true;
                // A citation the splitter cut across parts ("Bill S-208, An Act to Amend the Criminal Code (" |
                // "Independence of the Judiciary), …") is a source the note names, as a part would be.
                if self.citations[index].form == Form::Full {
                    let target = self.resolved[index];
                    state.history.note_sources.push(target);
                }
            }
        }
        // An ibid after a note follows it only when the whole note names one authority; the note's prose, inner
        // parentheticals and subsequent history do not count.
        history.previous_note_sources = history.note_sources.clone();
        // Do not carry the last identified work across a note we could
        // not read. "Id." continues the immediately preceding note.
        history.last_part_target = history.note_sources.first().map(|first| {
            if history.note_sources.iter().all(|target| target == first) { *first } else { None }
        });
        history.last_part_sequence = self.notes.expect("owned note")[note].sequence;
        history.previous_note_records = (prior_records, history.records.len());
    }

    fn process_part(&mut self, note: usize, part_index: usize, prior_records: usize, in_parens: bool, state: &mut PartState<'_>) {
        let history = &mut *state.history;
        let previous = &mut *state.previous;
        let seen = &mut *state.seen;
        let output = &mut *state.output;
        // The work the part before in this note named, which an ibid opening this part continues from.
        let sibling = history.note_sources.last().copied();
        let part = &self.source_parts[part_index];
        let range = &self.notes.expect("owned note")[note];
        let fields = &part.fields;
        // A bare locator is no citation of the part's: it is resolved after them, and changes none of their readings.
        let in_part = |position: usize, citation: &Citation| !seen[position]
            && part.start <= citation.span.start && citation.span.end <= part.end;
        let mut bare = Vec::new();
        let mut positions = Vec::new();
        for &position in &self.note_citations[note] {
            let citation = &self.citations[position];
            if in_part(position, citation) {
                if is_bare_locator(citation) {
                    bare.push(position);
                } else {
                    positions.push((citation.span.start, position));
                }
            }
        }
        positions.sort_unstable();
        // A web address a part cites beside another of its citations is where that work is read, no work of its own.
        let web = |position: usize| self.citations[position].authority == crate::Authority::Webpage;
        if positions.iter().any(|&(_, position)|
            self.citations[position].form == Form::Full && !web(position)) {
            positions.retain(|&(_, position)| {
                let kept = self.citations[position].form != Form::Full || !web(position);
                if !kept { seen[position] = true; }
                kept
            });
        }
        let mut ref_form = short_forms::reference_form(&part.text);
        // A part opening with an ibid the finder reads in another spelling (Bluebook "Id. at 9", "See id.", NZLSG "12 At [148]") is an ibid.
        let signal = |words: &str| {
            short_forms::strip_signals(strip_note_number(words)).trim().is_empty()
        };
        if ref_form.is_none() && positions.first().is_some_and(|&(_, position)| {
            self.citations[position].form == Form::Ibid
                && (part.text.get(..self.citations[position].span.start.saturating_sub(part.start)).is_some_and(signal)
                    || !short_forms::ibid_hint(strip_note_number(&part.text)).is_empty())
        }) {
            ref_form = Some(Form::Ibid);
        }
        let full = positions.iter().map(|&(_, position)| &self.citations[position])
            .filter(|citation| citation.form == Form::Full && !cites_record(citation)).collect::<Vec<_>>();
        let own_url = if self.need_urls {
            #[cfg(feature = "canada")]
            let fallback = crate::url::source_fallback(&full, fields, part)
                .filter(|(index, _)| full.iter().any(|citation| citation.index == *index && !citation.is_ambiguous()));
            #[cfg(not(feature = "canada"))]
            let fallback: Option<(usize, String)> = None;
            // Explicit URLs on reference parts are cleared before the part's
            // link is resolved.
            let explicit = ref_form.is_none() && !fields.link_candidate.is_empty()
                && !fields.link_candidate.eq_ignore_ascii_case("other")
                && !(fallback.is_some() && prefers_fallback(&fields.kind, &part.text));
            #[cfg_attr(not(feature = "canada"), allow(unused_mut))]
            let mut url = part.resolved_url.clone().or_else(|| if explicit { Some(fields.link_candidate.clone()) }
                else { fallback.as_ref().map(|(_, url)| url.clone()) });
            #[cfg(feature = "canada")]
            if let Some(u) = &mut url {
                if part.resolved_url.is_none() {
                    *u = crate::url::source_first_pinpoint(u, &fields.pinpoint_fragments);
                }
            }
            url
        } else {
            None
        };
        // A part inside a citation that runs past it ("Part I of the Constitution Act, 1982, being" |
        // "Schedule B to the Canada Act 1982 (UK), 1982, c 11 [Charter]") is that citation's, which
        // records itself: it is no source of its own.
        let straddled = positions.is_empty() && self.note_citations[note].iter().any(|&position| {
            let citation = &self.citations[position];
            !is_bare_locator(citation) && citation.span.start < part.end && part.start < citation.span.end
        });
        if straddled { return; }
        // A part that writes its work's authors and title before all it reads as references, with words between, is
        // that work's ("Roderick J. Wood, “The Reform of Judgement Enforcement Law in Alberta” (1995) 25 CBLJ at 110";
        // "Kerri A Froc and Elizabeth Sheehy, “Last Among Equals …” 2022 73 UNBLJ 268 … in Brown (SCC), supra
        // note 2"), not a reference's: "Netolitzky, “History #2,” supra note 24" is one reference, and a quotation
        // ("the Court held that “…” in Haida, supra note 4") is its reference's words.
        let titled = |position: usize| {
            let at = self.citations[position].full_span.start.saturating_sub(part.start);
            let Some(before) = part.text.get(..at) else { return false };
            let quoted = |open_ch: &[char], close_ch: &[char], min_words: usize| {
                let Some(close) = before.rfind(close_ch) else { return false };
                let Some(open) = before[..close].rfind(open_ch) else { return false };
                before[..open].trim_end().ends_with(',')
                    && before[close..].chars().skip(1).any(char::is_alphanumeric)
                    && (min_words == 0 || before[open..close].split_whitespace().count() >= min_words)
            };
            quoted(&['\u{201c}', '"'], &['\u{201d}', '"'], 0)
                || quoted(&['\u{2018}', '\''], &['\u{2019}', '\''], 2)
        };
        let passing = full.is_empty() && !positions.is_empty() && positions.iter().all(|&(_, position)| titled(position));
        let own_target = if ref_form.is_none() || passing {
            if full.is_empty() {
                // An opaque source can be associated without inventing a
                // citation identity. A record citation remains a barrier.
                ((positions.is_empty() || passing)
                    && !fields.reasons.iter().any(|reason| reason == "embedded_second_source"))
                    .then_some(Target::Source(part_index))
            } else {
                unique_resource(positions.iter().filter(|&&(_, position)| self.citations[position].form == Form::Full)
                    .map(|&(_, position)| (!self.citations[position].is_ambiguous() && !cites_record(&self.citations[position]))
                        .then_some(self.full_authority[position])))
                    .map(Target::Authority)
            }
        } else { None };
        if let Some(target) = own_target {
            self.source_origins.entry(target).or_insert(part_index);
            if let Some(url) = own_url.filter(|url| !url.is_empty() && !url.eq_ignore_ascii_case("other")) {
                self.source_urls.entry(target).or_insert(url);
            }
        };
        // A part that holds several citations ("R v A, 2022 ONSC 1 [A], citing B, supra note 9")
        // is no one reference, and the words around a supra that writes its short name are not
        // that name ("citing B, supra note 9"): each such supra is resolved by its own clause, and
        // each full citation in such a part is a record a later reference can name.
        let several = positions.len() > 1 || positions.iter().any(|&(_, position)|
            self.citations[position].form == Form::Supra && self.citations[position].style.is_some());
        // Two parallel reports in one part can define a single short form
        // after the last report. Register that part once, with its definition.
        let parallel = full.len() == positions.len() && matches!(own_target, Some(Target::Authority(_)));
        let several_full = several && !parallel && positions.iter().any(|&(_, position)| self.citations[position].form == Form::Full);
        let part_result = self.resolve_part_reference(part, range, history, *previous, sibling, &positions, ref_form, prior_records, several);
        for &(_, position) in &positions {
            let citation = &self.citations[position];
            let own = (several && citation.form == Form::Supra).then(|| self.part_supra(part, &positions,
                &history.records[..prior_records], range.sequence, Some(position)));
            // An ibid after another citation in its own part continues that citation, the nearest before it
            // ("Mikisew, supra note 10 applies this test (ibid at para 31)").
            let before = positions.iter().map(|&(_, other)| other).take_while(|&other| other != position).last();
            // One written with a name of its own ("Delgamuukw, ibid at para 165, Tsilhqot’in, ibid at paras 83–84")
            // is the work that name names, and none where no work bears it.
            let names = before.filter(|_| citation.form == Form::Ibid)
                .and_then(|other| part.text.get(self.citations[other].full_span.end.saturating_sub(part.start)
                    ..citation.span.start.saturating_sub(part.start)))
                .map(ibid_names_in)
                .unwrap_or_default();
            let own = own.or_else(|| (!names.is_empty()).then(|| {
                let target = names.iter().find_map(|name| short_forms::resolve_named(name, &history.records));
                (target, if target.is_some() { "ibid_named" } else { "ibid_named_unmatched" }, None)
            }));
            let ibid_note_clause = (citation.form == Form::Ibid && before.is_some()).then(|| {
                let start = citation.span.start.saturating_sub(part.start);
                let tail = part.text.get(start..).unwrap_or("");
                let end = positions
                    .iter()
                    .filter(|&&(s, _)| s > citation.span.start)
                    .map(|&(s, _)| s.saturating_sub(part.start))
                    .min()
                    .unwrap_or(tail.len())
                    .min(tail.len());
                let clause = &tail[..end];
                (!short_forms::written_notes(clause).is_empty()).then_some(clause)
            }).flatten();
            let own = own.or_else(|| {
                ibid_note_clause.map(|clause| {
                    self.resolve_supra_text(clause, &history.records[..prior_records], Some(range.sequence), Some(position))
                })
            });
            let own = own.or_else(|| before.filter(|_| citation.form == Form::Ibid).map(|other| {
                let between = part.text.get(
                    self.citations[other].full_span.end.saturating_sub(part.start)
                        ..citation.span.start.saturating_sub(part.start),
                ).unwrap_or("");
                let intervening_semi = between.split_once(';').is_some_and(|(_, after)| {
                    let b = after.as_bytes();
                    crate::text::has_year_bytes(b)
                        || after.split(['"', '\u{201c}', '\u{2018}']).nth(1).is_some_and(|q| q.len() >= 10)
                });
                if intervening_semi {
                    return (None, "ibid_intervening_authority", None);
                }
                match self.resolved[other] {
                    Some(target) if self.ibid_locator_conflict(&citation.pinpoints, &target) => {
                        (None, "ibid_locator_conflict", None)
                    }
                    Some(target) => (Some(target), "ibid_previous", None),
                    None => (None, "ibid_after_unresolved", None),
                }
            }));
            let found = own.or_else(|| matches!(citation.form, Form::Supra | Form::Ibid).then_some(part_result).flatten());
            let record = several_full && citation.form == Form::Full;
            self.process_citation(position, history, previous, output, found, record);
            seen[position] = true;
        }
        for position in bare {
            self.process_citation(position, history, previous, output, None, false);
            seen[position] = true;
        }
        self.record_part(note, part, range, part_index, in_parens, &positions, &full, ref_form, own_target, part_result, several_full, passing, history);
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_part_reference(&self, part: &crate::source::SourcePart, range: &NoteRange, history: &History,
        previous: Option<usize>, sibling: Option<Option<Target>>, positions: &[(usize, usize)],
        ref_form: Option<Form>, prior_records: usize, several: bool) -> Option<Found> {
        // The work of the note before that an ibid opening its part names ("Tham, “Anti-Assignment Clauses”, ibid at
        // 290", "See also Ktunaxa ibid at para 79"), which the plain "Name, ibid" form does not read. Words that name
        // no work there leave the ibid to the rules below: they are as often a lead-in as a name.
        let part_prior_names = positions.first().filter(|_| ref_form == Some(Form::Ibid)).map(|&(_, position)| &self.citations[position])
            .filter(|citation| citation.form == Form::Ibid)
            .and_then(|citation| part.text.get(..citation.span.start.saturating_sub(part.start)))
            .map(ibid_names_in)
            .unwrap_or_default();
        let part_named = (!part_prior_names.is_empty()).then(|| {
            let (start, end) = history.previous_note_records;
            part_prior_names.iter().find_map(|name| short_forms::resolve_named(name, &history.records[start..end]))
        }).flatten();
        let part_tail_named_unmatched = part_named.is_none() && !part_prior_names.is_empty()
            && positions.first().map(|&(_, pos)| &self.citations[pos])
                .and_then(|c| part.text.get(..c.span.start.saturating_sub(part.start)))
                .is_some_and(|prior| prior.trim_end().ends_with(','));
        let ibid_hint = (ref_form == Some(Form::Ibid))
            .then(|| short_forms::ibid_hint(strip_note_number(&part.text)))
            .filter(|hint| !hint.is_empty());
        let part_result: Option<Found> = match (ref_form, ibid_hint.as_deref()) {
            (Some(Form::Supra), _) if several => None,
            (Some(Form::Supra), _) => Some(self.part_supra(part, positions, &history.records[..prior_records], range.sequence,
                positions.iter().map(|&(_, position)| position).find(|&position| self.citations[position].form == Form::Supra))),
            // A named ibid continues the source its name names in the note before, and no other.
            (Some(Form::Ibid), Some(hint)) => {
                let (start, end) = history.previous_note_records;
                let target = short_forms::resolve_named(hint, &history.records[start..end]);
                Some((target, if target.is_some() { "ibid_named" } else { "ibid_named_unmatched" }, None))
            }
            (Some(Form::Ibid), _) if !short_forms::written_notes(&part.text).is_empty() => {
                let ibid_pos = positions.iter().map(|&(_, position)| position)
                    .find(|&position| self.citations[position].form == Form::Ibid);
                Some(self.resolve_supra_text(&part.text, &history.records[..prior_records], Some(range.sequence), ibid_pos))
            }
            (Some(Form::Ibid), _) if part_named.is_some() => Some((part_named, "ibid_named", None)),
            (Some(Form::Ibid), _) if part_tail_named_unmatched => Some((None, "ibid_named_unmatched", None)),
            (Some(Form::Ibid), _) if history.passed_history.as_ref().is_some_and(|(_, courts)|
                courts.iter().any(|court| part.text.contains(&format!("({court})")))) =>
                Some((history.passed_history.as_ref().and_then(|(target, _)| *target), "ibid_history", None)),
            (Some(Form::Ibid), _) => {
                let before_ibid = positions.first().map(|&(_, pos)| &self.citations[pos])
                    .filter(|c| c.form == Form::Ibid)
                    .and_then(|c| part.text.get(..c.span.start.saturating_sub(part.start)))
                    .unwrap_or("");
                let intervening_cite = before_ibid.as_bytes().windows(5).enumerate().any(|(i, w)| {
                    w[4] == b')' && matches!(w[0], b'1' | b'2') && crate::text::is_year_bytes(&w[..4])
                        && before_ibid[..i].rfind('(').is_some_and(|open| i - open <= 40)
                });
                let prior = if intervening_cite {
                    None
                } else {
                    sibling.or_else(|| history.last_part_target.filter(|_| history.last_part_sequence == range.sequence))
                };
                let mut result = if intervening_cite {
                    (None, "ibid_intervening_authority")
                } else if let Some(target) = prior {
                    let reason = if target.is_none() { "ibid_after_unresolved" }
                        else if sibling.is_some() { "ibid_previous" } else { "ibid_previous_note" };
                    (target, reason)
                } else if self.reading_order.is_some()
                    && previous.is_some_and(|position| self.note_of[position].is_none()) {
                    positions.first().map_or((None, "ibid_no_previous"), |&(_, position)|
                        self.previous_citation(position, previous))
                } else { (None, "ibid_no_previous") };
                let pins: &[crate::model::Pinpoint] = positions.iter().map(|&(_, position)| position)
                    .find(|&position| self.citations[position].form == Form::Ibid)
                    .map_or(&[], |position| &self.citations[position].pinpoints);
                // An ibid after a note of several works continues the one its pinpoint fits.
                if result.0.is_none() && sibling.is_none() && !pins.is_empty() && history.last_part_sequence == range.sequence {
                    let works = history.previous_note_sources.iter().flatten().collect::<std::collections::HashSet<_>>();
                    let fitting = works.iter().copied().filter(|work| self.locator_fits(pins, work, false)).collect::<Vec<_>>();
                    if works.len() > 1 && fitting.len() == 1 { result = (Some(*fitting[0]), "ibid_locator"); }
                }
                // A pinpoint the work it would continue cannot hold refuses the link.
                if result.0.as_ref().is_some_and(|target| self.ibid_locator_conflict(pins, target)) {
                    result = (None, "ibid_locator_conflict");
                }
                Some((result.0, result.1, None))
            }
            _ => None,
        };
        // A reference naming a court of its decision's chain of history continues from that decision.
        part_result.map(|(target, reason, note)|
            match target.and_then(|target| self.history_named(&target, &part.text)) {
                Some(named) => (Some(named), "history_court", note),
                None => (target, reason, note),
            })
    }

    fn ibid_locator_conflict(&self, pins: &[crate::model::Pinpoint], target: &Target) -> bool {
        self.linking.locators
            && !pins.is_empty()
            && self.source_origins.get(target).is_none_or(|&part| self.citation_part(part))
            && !self.locator_fits(pins, target, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn record_part(&self, note: usize, part: &crate::source::SourcePart, range: &NoteRange, part_index: usize, in_parens: bool,
        positions: &[(usize, usize)], full: &[&Citation], ref_form: Option<Form>, own_target: Option<Target>,
        part_result: Option<Found>, several_full: bool, passing: bool, history: &mut History) {
        let fields = &part.fields;
        let part_target = part_result.filter(|_| !passing).map_or_else(|| own_target.or_else(||
            unique_resource(positions.iter().map(|&(_, position)| self.resolved[position]))),
            |(target, _, _)| target);
        // A part citing one authority is known by that citation's short form when the part names none.
        let mut short_form = (!fields.short_form.is_empty()).then(|| fields.short_form.clone()).or_else(||
            full.first().filter(|_| full.len() == 1).and_then(|citation|
                citation.explicit_short_name.clone().or_else(|| citation.short_name.clone())));
        if self.linking.short_forms {
            short_form = short_form.map(|short| short_forms::clean_short_form(&short)).filter(|short| !short.is_empty());
        }
        let work_kind = full.first().map_or_else(|| crate::source::kind_authority(&fields.kind).unwrap_or(crate::Authority::Unknown),
            |citation| citation.authority);
        let role = if ref_form.is_some() {
            PartRole::Reference
        } else if !full.is_empty() && full.iter().all(|citation| self.is_history(note, part.start, citation.index)) {
            PartRole::SubordinateHistory
        } else if in_parens || !self.is_source(part, positions, fields) {
            PartRole::Prose
        } else if full.is_empty() {
            PartRole::OpaqueWork
        } else {
            PartRole::Authority
        };
        let subordinate_or_enclosed = role == PartRole::SubordinateHistory || in_parens;
        if self.linking.short_forms && subordinate_or_enclosed && !several_full && part.text.contains('[') {
            if let (Some(short), Some(principal)) = (short_form.clone(), history.principal) {
                let mut said = short.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty())
                    .map(str::to_lowercase).collect::<Vec<_>>();
                said.extend(short.split('(').skip(1).map(|inside| legal_text::fold(inside.split(')').next().unwrap_or(""))));
                let named_court = full.iter().flat_map(|citation| citation.court.iter())
                    .flat_map(|court| [legal_text::fold(&court.id), legal_text::fold(&court.text)]).filter(|court| court.len() >= 2)
                    .any(|court| said.contains(&court));
                if !named_court {
                    history.records[principal].set_short_form(short);
                    short_form = None;
                }
            }
        }
        let prose = role == PartRole::Prose && !in_parens;
        let record_target = if self.linking.name_matching && prose { None } else { part_target };
        if !several_full {
            let rec = self.source_record(Some(range), part.text.clone(), record_target, short_form,
                Some(part_index), work_kind);
            if let Some(t) = rec.target {
                history.target_parts.entry(t).or_default().push((rec.note, part_index));
            }
            history.records.push(rec);
            if role == PartRole::Authority || role == PartRole::OpaqueWork {
                history.principal = Some(history.records.len() - 1);
            }
        }
        if role == PartRole::SubordinateHistory {
            let courts = full.iter().flat_map(|citation| citation.court.iter().flat_map(court_spellings)).collect();
            history.passed_history = Some((part_target, courts));
            return;
        }
        if role == PartRole::Prose { return; }
        if ref_form.is_none() { history.passed_history = None; }
        history.note_sources.push(part_target);
    }


    /// Resolve one citation, by `found` where its part read it, and record it where `record_full` asks: a full
    /// citation is a work a later reference can name.
    fn process_citation(&mut self, position: usize, history: &mut History, previous: &mut Option<usize>,
        output: &mut Vec<Resolution>, found: Option<Found>, record_full: bool) {
        let citation = &self.citations[position];
        let range = self.note_of[position].and_then(|index| self.notes.map(|notes| &notes[index]));
        if citation.form == Form::Full {
            let is_record = cites_record(citation);
            let auth = self.full_authority[position];
            self.resolved[position] = (!citation.is_ambiguous() && !is_record)
                .then_some(Target::Authority(auth));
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
                if let Some(target) = self.resolved[position] {
                    *self.leg_target_counts.entry(target).or_default() += 1;
                }
                if !self.in_authority_list.contains(&citation.index) {
                    self.done_leg_full.push(position);
                    self.record_leg_ref(position, position);
                    let target = self.resolved[position];
                    if let Some(title) = instrument_title(citation) {
                        self.instrument_titles.insert(title, target);
                    }
                }
            }
            if record_full && self.has_record_readers {
                history.records.push(self.source_record(range, citation.full_span.text.clone(), self.resolved[position],
                    citation.explicit_short_name.clone().or_else(|| citation.short_name.clone())
                        .or_else(|| citation.style.as_ref().map(|style| style.text.clone())), None, citation.authority));
            }
            if self.has_ibid_or_short {
                let is_archive_link = citation.authority == Authority::Webpage
                    && citation.style.is_none()
                    && (citation.span.text.contains("perma.cc/")
                        || citation.span.text.contains("web.archive.org/"));
                if !is_archive_link && !self.is_subordinate_body_citation(position, *previous) {
                    *previous = Some(position);
                }
            }
            return;
        }
        let written = written_text(citation);
        let (mut target, mut reason, note) = match found.or_else(|| self.defined_instrument(citation)) {
            Some(found) => found,
            None => match citation.form {
                Form::Ibid if !short_forms::written_notes(written).is_empty() => {
                    if self.notes.is_none() {
                        (None, "supra_no_notes", None)
                    } else {
                        self.resolve_supra_text(written, &history.records, range.map(|note| note.sequence), Some(position))
                    }
                }
                Form::Ibid => {
                    let (target, reason) = self.previous_citation(position, *previous);
                    if target.is_none() && reason == "ibid_named_unmatched" {
                        let named = previous
                            .and_then(|prev| self.text.and_then(|t| t.get(cite_end(&self.citations[prev])..citation.span.start)))
                            .map(short_forms::ibid_names)
                            .unwrap_or_default()
                            .into_iter()
                            .find_map(|name| short_forms::resolve_named(&name, &history.records))
                            .filter(|t| !self.linking.locators || self.locator_fits(&citation.pinpoints, t, true));
                        (named, if named.is_some() { "ibid_named" } else { "ibid_named_unmatched" }, None)
                    } else {
                        (target, reason, None)
                    }
                }
                // A supra in a text without notes numbers none: its name names its work.
                // If it explicitly cites a note number (`above n 1`, `supra note 21`) and we have
                // no notes to verify that note, only resolve in Safest/Safe if its name is an
                // explicitly defined short form (`[Jordan]`) — otherwise abstain rather than guessing.
                Form::Supra if self.notes.is_none() => {
                    if !self.linking.name_matching
                        && citation.span.text.bytes().any(|b| b.is_ascii_digit())
                    {
                        let explicit = reference_name(citation).and_then(|name| {
                            let pool: Vec<_> = history.records.iter().collect();
                            let (target, reason) = short_forms::resolve_name(&name, &pool);
                            matches!(reason, "exact_sf" | "bracket_definition")
                                .then_some(target)
                                .flatten()
                        });
                        (explicit, if explicit.is_some() { "short_form" } else { "supra_no_notes" }, None)
                    } else {
                        let (authority, reason) = self.by_name(position, reference_name(citation), &history.records);
                        (authority.map(Target::Authority), reason, None)
                    }
                }
                Form::Supra => self.resolve_supra_text(written, &history.records, range.map(|note| note.sequence), Some(position)),
                // A work's own short form written after it: the work that defines it, whatever kind of work;
                // fall back to general name and undated-legislation resolution when no explicit short form matched.
                Form::Reference if citation.reasons.iter().any(|reason| reason.starts_with("short_form_")) => {
                    let target = citation.short_name.as_deref()
                        .and_then(|name| short_forms::resolve_named(name, &history.records))
                        .filter(|target| !self.linking.locators || self.locator_fits(&citation.pinpoints, target, true));
                    if target.is_some() {
                        (target, "short_form", None)
                    } else {
                        self.resolve_named_reference(position, &history.records, Some("short_form_unmatched"))
                    }
                }
                Form::Reference if is_bare_locator(citation) => {
                    let (target, reason) = self.bare_locator_target(position, history);
                    (target, reason, None)
                }
                Form::Reference if is_bare_ref(citation)
                    || (citation.authority.is_legislation()
                        && citation.style.as_ref().is_some_and(|s| is_generic_leg_noun(&s.text))) =>
                {
                    let (authority, reason) = self.resolve_bare_legislation(position);
                    (authority.map(Target::Authority), reason, None)
                }
                Form::Reference => self.resolve_named_reference(position, &history.records, None),
                Form::Short => {
                    let (authority, reason) = self.short(position, &history.records, *previous);
                    (authority.map(Target::Authority), reason, None)
                }
                Form::Unknown => (None, "unknown_form", None),
                Form::Full => unreachable!(),
            },
        };
        if target.is_some_and(|target| citation.is_ambiguous() || match target {
            Target::Authority(index) => self.ambiguous_indices.contains(&index),
            Target::Source(_) => false,
        }) {
            target = None;
            reason = "ambiguous_authority";
        }
        if let Some(named) = target.and_then(|target| self.history_named(&target, &citation.full_span.text)) {
            target = Some(named);
            reason = "history_court";
        }
        self.resolved[position] = target;
        self.done[position] = true;
        if let Some(t @ Target::Authority(auth)) = target {
            self.authority_positions.entry(auth).or_default().push(position);
            if let Some(auth_pos) = self.position_of(auth).filter(|&p| self.citations[p].authority.is_legislation()) {
                if !is_bare_locator(citation) {
                    *self.leg_target_counts.entry(t).or_default() += 1;
                }
                if !self.in_authority_list.contains(&citation.index) {
                    self.record_leg_ref(position, auth_pos);
                }
            }
        }
        // An ibid never continues a bare locator, bare provision, pinpointless inline acronym, or subordinate clause.
        if self.has_ibid_or_short
            && !is_bare_locator(citation)
            && !has_reason(citation, "bare_provision_reference")
            && !(has_reason(citation, "defined_instrument_reference") && citation.pinpoints.is_empty())
            && !self.is_subordinate_body_citation(position, *previous)
        {
            *previous = Some(position);
        }
        let source_part = target.and_then(|target| self.source_origins.get(&target).copied());
        let url = if self.need_urls {
            target.and_then(|target| self.source_urls.get(&target))
                .map(|url| short_forms::reanchor_reference(url, &citation.full_span.text))
        } else {
            None
        };
        let antecedent = match target {
            Some(Target::Authority(index)) => Some(index),
            _ => None,
        };
        // The part the reference names: of the note a supra numbers (the one its reading wrote, else its own text's), the
        // latest part naming the work, else the latest part naming it anywhere.
        let target_part = target.filter(|_| !self.source_parts.is_empty()).and_then(|target| {
            let entries = history.target_parts.get(&target)?;
            let note = note.or_else(|| (citation.form == Form::Supra).then_some(citation.fields.note).flatten().map(u64::from));
            if let Some(number) = note {
                if let Some(&(_, part)) = entries.iter().rev().find(|&&(n, _)| n.is_some_and(|v| u64::from(v) == number)) {
                    return Some(part);
                }
            }
            entries.last().map(|&(_, part)| part)
        });
        output.push(Resolution { index: citation.index, antecedent, url, source_part, target_part, reason });
        if record_full && self.has_record_readers {
            history.records.push(self.source_record(range, citation.full_span.text.clone(), target,
                citation.short_name.clone(), None, citation.authority));
        }
    }

    fn resolve_table_alias(&self, name: &str, at: usize, leg_only: bool, explicit_only: bool) -> crate::authority_table::AliasLookup {
        self.authority_table.resolve_alias_with(name, at, leg_only, explicit_only, |b| {
            let pos = (!self.in_authority_list.contains(&b.citation_index)).then(|| self.position_of(b.citation_index))??;
            (self.done[pos] && !cites_record(&self.citations[pos])).then(|| (self.full_authority[pos], b.ambiguous || self.citations[pos].is_ambiguous()))
        })
    }

    fn fit_target(&self, citation: &Citation, target: Target, enforce_loc: bool) -> Found {
        if enforce_loc && !self.locator_fits(&citation.pinpoints, &target, true) {
            (None, "name_locator_mismatch", None)
        } else {
            (Some(target), "named_short_form", None)
        }
    }

    /// Use what the document explicitly defined, independently of how
    /// the reference was written ("s 2 of the PRA" or "PRA, s 2").
    fn defined_instrument(&self, citation: &Citation) -> Option<Found> {
        if citation.form != Form::Reference { return None; }
        let is_leg = citation.authority.is_legislation();
        let ref_years = if is_leg { matchers::explicit_years(&citation.span.text) } else { Vec::new() };
        let auth_ok = |auth: usize, generic_noun: bool| -> bool {
            if !is_leg {
                return true;
            }
            if !ref_years.is_empty() {
                if let Some(members) = self.authority_members.get(&auth) {
                    let cand_years: Vec<u16> = members
                        .iter()
                        .flat_map(|&pos| {
                            let c = &self.citations[pos];
                            let mut ys = matchers::explicit_years(&c.span.text);
                            if let Some(yr) = c.fields.year_number.and_then(|y| u16::try_from(y).ok()) {
                                ys.push(yr);
                            }
                            ys
                        })
                        .collect();
                    if !cand_years.is_empty() && !ref_years.iter().any(|y| cand_years.contains(y)) {
                        return false;
                    }
                }
            } else if let Some(name) = citation.style.as_ref().map(|s| s.text.as_str()).or(citation.short_name.as_deref()) {
                if matchers::contrasts_with_dated_version(self.text, cite_end(citation), name) {
                    return false;
                }
            }
            if generic_noun && self.generic_alias_superseded_by_root(citation, auth) {
                return false;
            }
            true
        };
        if is_leg {
            if let Some(target) = instrument_title(citation).and_then(|t| self.instrument_titles.get(t)).copied() {
                if let Some(Target::Authority(auth)) = target {
                    if !auth_ok(auth, false) { return None; }
                }
                return Some(target.map_or((None, "ambiguous_name", None), |t| self.fit_target(citation, t, true)));
            }
        }
        let is_demo = is_leg && citation.short_name.as_deref().is_some_and(|s| {
            crate::text::starts_ascii_ci(s, &["that ", "this ", "such ", "said ", "ce ", "cet ", "cette ", "ledit ", "ladite "])
        });
        if is_demo { return None; }
        let is_short_ref = has_reason(citation, "short_form_mention") || has_reason(citation, "short_form_reference");
        if (is_leg && !has_reason(citation, "bare_act_reference")) || is_short_ref {
            let name = citation.short_name.as_deref().filter(|_| !is_leg)
                .or_else(|| citation.style.as_ref().map(|s| s.text.as_str()))
                .or(citation.short_name.as_deref());
            if let Some(name) = name {
                let generic_noun = is_generic_leg_noun(name);
                match self.resolve_table_alias(name, citation.span.start, is_leg, true) {
                    crate::authority_table::AliasLookup::Ambiguous if is_leg && !generic_noun => return Some((None, "ambiguous_name", None)),
                    crate::authority_table::AliasLookup::Unique(auth) if generic_noun && is_leg && self.generic_alias_superseded_by_root(citation, auth) => {
                        if let Some(local_auth) = self
                            .position_of(citation.index)
                            .and_then(|pos| {
                                self.unique_paragraph_legislation(pos, 1_000, |a| {
                                    self.locator_fits(&citation.pinpoints, &Target::Authority(a), true)
                                })
                            })
                            .filter(|&a| a != auth)
                        {
                            return Some((Some(Target::Authority(local_auth)), "bare_act_legislation", None));
                        }
                    }
                    crate::authority_table::AliasLookup::Unique(auth) if auth_ok(auth, generic_noun) => {
                        let found = self.fit_target(citation, Target::Authority(auth), is_leg || self.linking.locators);
                        if is_leg || found.0.is_some() { return Some(found); }
                    }
                    crate::authority_table::AliasLookup::None if is_leg && !generic_noun => {
                        if let crate::authority_table::AliasLookup::Unique(auth) =
                            self.resolve_table_alias(name, citation.span.start, true, false)
                        {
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
        let citation = &self.citations[position];
        let other_end = cite_end(&self.citations[other]);
        if other_end > citation.span.start { return false; }
        match (self.note_of.get(position).copied().flatten(), self.note_of.get(other).copied().flatten()) {
            (Some(a), Some(b)) => a == b,
            (None, None) => citation.span.start.saturating_sub(other_end) <= max_gap
                && self.text.and_then(|t| t.get(other_end..citation.span.start)).is_none_or(|between| {
                    (!no_blank || !crate::text::has_blank_line(between))
                        && !self.has_named_statute_in(other_end, citation.span.start, citation.pinpoints.first().map(|p| p.kind), None, &[], None)
                }),
            _ => false,
        }
    }

    fn resolve_named_reference(&mut self, position: usize, records: &[ReferenceSource], unmatched: Option<&'static str>) -> Found {
        let (authority, reason) = self.by_name(position, reference_name(&self.citations[position]), records);
        if authority.is_some() {
            (authority.map(Target::Authority), reason, None)
        } else if matches!(reason, "no_match" | "ambiguous_name" | "generic_hint") {
            self.resolve_named_leg_intro(position, unmatched.unwrap_or(reason))
        } else {
            (None, unmatched.unwrap_or(reason), None)
        }
    }

    fn resolve_named_leg_intro(&mut self, position: usize, reason: &'static str) -> Found {
        let citation = &self.citations[position];
        let Some(key) = (!self.in_authority_list.contains(&citation.index))
            .then(|| specific_legislation_key(citation)).flatten()
        else { return (None, reason, None); };
        let key_words: Vec<&str> = key.split_whitespace().collect();
        let key_has_act = key_words.iter().any(|&w| matches!(w, "act" | "acts" | "bill" | "statute" | "statutes"));
        if self.done_leg_full.iter().any(|&other| {
            self.name_words(other).iter().any(|nw| {
                key_words.iter().all(|kw| nw.iter().any(|w| w == kw))
                    && (key_has_act || !nw.iter().any(|w| matches!(w.as_str(), "act" | "acts" | "bill")))
            })
        }) {
            return (None, reason, None);
        }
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
                        t[..fc.full_span.start].trim_end().ends_with('(')
                            && t[fc.full_span.end..].trim_start().starts_with(')')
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
        let style_text = citation.style.as_ref().map_or("", |s| s.text.as_str());
        let first_cite = &self.citations[first_pos];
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
            (s.start > citation.span.start).then(|| {
                citation.span.text.get(..s.start - citation.span.start)
                    .and_then(|lead| lead.split_whitespace().last())
            }).flatten()
        });
        let is_that = lead_word.is_some_and(|w| matches!(w, "that" | "those" | "same" | "said"));
        let is_this = lead_word.is_some_and(|w| matches!(w, "this" | "these"));
        if !is_bare_prov && !is_that && !is_this {
            if let Some(style) = citation.style.as_ref() {
                let stripped = style.text.split_once(char::is_whitespace).and_then(|(head, rest)| {
                    crate::text::matches_ascii_ci(head, &[
                        "said", "same", "amended", "principal", "relevant", "governing",
                        "applicable", "impugned", "present", "current",
                    ]).then_some(rest.trim_start())
                });
                for candidate_name in std::iter::once(style.text.as_str()).chain(stripped) {
                    if let crate::authority_table::AliasLookup::Unique(auth) =
                        self.resolve_table_alias(candidate_name, citation.span.start, true, true)
                    {
                        if !self.generic_alias_superseded_by_root(citation, auth) && fits(auth) {
                            return (Some(auth), "bare_act_legislation");
                        }
                    }
                }
            }
        }
        // Safe resolution handles unambiguous single-authority bare Act references and tight
        // same-paragraph local continuations; document-wide proximity/frequency inference across
        // multiple statutes requires principal_statute.
        let pin_kind = citation.pinpoints.first().map(|p| p.kind);
        let ref_noun = citation.style.as_ref().map_or(citation.span.text.as_str(), |s| s.text.as_str())
            .split_whitespace().last();
        let ref_noun_clean = ref_noun
            .map(|n| n.trim_end_matches(|c: char| !c.is_alphabetic()).to_ascii_lowercase());
        if is_bare_prov {
            if citation.pinpoints.iter().any(|p| p.first.contains('/')) {
                return (None, "no_match");
            }
            if let Some(hit) = self.resolve_bare_provision_by_root(position, pin_kind, &fits) {
                return (Some(hit.0), hit.1);
            }
            if !self.linking.principal_statute {
                return (None, "no_match");
            }
            let found = self.local_legislation(position, 120, true, true, false, false, fits);
            return (found, if found.is_some() { "bare_act_legislation" } else { "no_match" });
        }
        let bare_foundational_key = ["constitution", "charter", "convention", "covenant", "treaty"]
            .into_iter().find(|&k| ref_noun_clean.as_deref() == Some(k));
        let has_bare_foundational = bare_foundational_key.is_some_and(|k| self.bare_foundational_intros.contains_key(k));
        let mut matching_authorities: std::collections::BTreeSet<usize> = if !is_bare_prov && has_bare_foundational {
            std::collections::BTreeSet::new()
        } else {
            self.done_leg_full.iter().copied()
                .filter(|&other| self.citations[other].span.start < citation.span.start
                    && self.resolved[other].is_some() && self.legislation_fits(citation, other))
                .map(|other| self.full_authority[other]).collect()
        };
        // Also include undated named legislative introductions (e.g. "Constitution of Kenya" for
        // "the Constitution", "European Convention on Human Rights" for "the Convention",
        // "Penal Code" for "the Code") when they fit the bare noun — unless a standalone bare
        // Constitution/Charter was already introduced earlier (so a later "Quebec Charter" or
        // "African Charter" does not hijack bare "the Charter").
        if !is_bare_prov && !has_bare_foundational {
            for &(intro_idx, intro_pos) in self.named_leg_intros.values() {
                if self.citations[intro_pos].span.start < citation.span.start
                    && self.legislation_fits(citation, intro_pos)
                {
                    matching_authorities.insert(intro_idx);
                }
            }
        }
        if matching_authorities.is_empty() {
            // Bare foundational instrument ("s 109 of the Constitution", "s 7 of the Charter")
            // with no earlier formal/named counterpart in the document: link repeats to first mention
            // provided no distinct named Constitution/Charter appears earlier in the text.
            if !is_bare_prov && !is_that && !is_this && !self.in_authority_list.contains(&citation.index) {
                if let Some(key) = bare_foundational_key {
                    if let Some(&(first_idx, first_pos)) = self.bare_foundational_intros.get(key) {
                        let first_cite = &self.citations[first_pos];
                        let loc_ok = same_prov_family(citation, first_cite) && citation.pinpoints.first()
                            .is_none_or(|p| self.citation_fits(p, first_cite, true));
                        if loc_ok && !matchers::contrasts_with_dated_version(self.text, cite_end(citation), key) {
                            return (Some(first_idx), "foundational_legislation_first");
                        }
                    } else if !self.has_named_statute_in(0, citation.span.start, pin_kind, ref_noun, &[], None) {
                        self.bare_foundational_intros.insert(key, (citation.index, position));
                    }
                }
            }
            return (None, "no_match");
        }
        if !is_that && !is_this && matching_authorities.len() == 1 {
            let only = *matching_authorities.iter().next().unwrap();
            let near_ok = bare_foundational_key.is_some() || self.authority_positions.get(&only).is_some_and(|positions| {
                positions.iter().any(|&other| {
                    other != position
                        && !self.in_authority_list.contains(&self.citations[other].index)
                        && !is_bare_ref(&self.citations[other])
                        && self.local_preceding(position, other, 6_000, false)
                })
            });
            if near_ok
                && !self.has_prior_conflicting_statute(only, citation.span.start, pin_kind, ref_noun)
                && fits(only)
            {
                return (Some(only), "bare_act_legislation");
            }
            if let Some((auth, why)) = self.resolve_bare_provision_by_root(position, pin_kind, &fits) {
                return (Some(auth), why);
            }
            return (None, "no_match");
        }
        if !self.linking.principal_statute {
            // An explicit demonstrative ("s 151C of that Act", "s 4 of the same Act") is a local
            // anaphor pointing to the immediately preceding compatible legislation in the same
            // paragraph/note when unambiguous. A non-demonstrative "the Act" resolves locally when
            // strictly one compatible statute appears in the current paragraph, or via unique root affinity.
            let found = if is_that {
                self.local_legislation(position, 350, true, true, true, false, &fits)
            } else {
                self.unique_paragraph_legislation(position, 350, &fits)
            };
            if let Some(auth) = found {
                return (Some(auth), "bare_act_legislation");
            }
            if !is_this {
                if let Some((auth, why)) = self.resolve_bare_provision_by_root(position, pin_kind, &fits) {
                    return (Some(auth), why);
                }
            }
            return (None, "no_match");
        }
        let found = self.local_legislation(position, 350, false, false, false, false, fits);
        (found, if found.is_some() { "bare_act_legislation" } else { "no_match" })
    }

    /// Record a completed non-authority-list legislative citation and index its provision roots.
    fn record_leg_ref(&mut self, position: usize, auth_pos: usize) {
        self.done_leg_refs.push(position);
        let c = &self.citations[position];
        if c.pinpoints.is_empty() { return; }
        let bare = is_bare_ref(c);
        for key in c.pinpoints.iter().filter_map(provision_root_key) {
            let bucket = self.done_leg_by_root.entry(key).or_default();
            if bucket.last().is_none_or(|&(p, _, _)| p != position) {
                bucket.push((position, auth_pos, bare));
            }
        }
    }

    /// Resolve a bare provision (`s. 24(2)`, `section 172`) by exact root-section continuation in
    /// the same paragraph, or unique cross-paragraph specific-root affinity (`>= 25` or dotted).
    fn resolve_bare_provision_by_root(&self, position: usize, pin_kind: Option<PinpointKind>, fits: &impl Fn(usize) -> bool) -> Option<(usize, &'static str)> {
        let citation = &self.citations[position];
        let ref_roots: Vec<_> = citation.pinpoints.iter().filter_map(provision_root_key).collect();
        if ref_roots.is_empty() { return None; }
        let has_specific_root = ref_roots.iter().any(|(_, r)| {
            let lead = r.bytes().take_while(u8::is_ascii_digit).count();
            r.contains('.') || r[..lead].parse::<u32>().is_ok_and(|n| n >= 25)
        });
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
        let is_amendment_auth = |auth: usize| {
            self.authority_members.get(&auth).is_some_and(|ms| {
                ms.iter().all(|&p| citation_title_has_any(&self.citations[p], &["amendment", "amending"]))
            })
        };
        if same_para.len() == 1 {
            let only = *same_para.iter().next().unwrap();
            if !is_amendment_auth(only) && fits(only) { return Some((only, "bare_provision_same_root")); }
        }
        if doc_roots.len() == 1 && citation.span.start.saturating_sub(doc_latest) <= 2_500 {
            let only = *doc_roots.iter().next().unwrap();
            if !is_amendment_auth(only) && (self.linking.principal_statute || !self.has_named_statute_in(doc_latest, citation.span.start, pin_kind, None, &[], Some(only))) && fits(only) {
                return Some((only, "bare_provision_root_affinity"));
            }
        }
        None
    }

    /// True when a bare generic alias ("s 6(1) of the Act") repeats the exact provision root
    /// of a different statute just cited in the same paragraph that `auth` never cited.
    fn generic_alias_superseded_by_root(&self, citation: &Citation, auth: usize) -> bool {
        let Some(entries) = citation.pinpoints.first().and_then(provision_root_key).and_then(|r| self.done_leg_by_root.get(&r)) else { return false };
        if entries.iter().any(|&(pos, auth_pos, _)| self.full_authority[auth_pos] == auth && self.citations[pos].span.start < citation.span.start) {
            return false;
        }
        let auth_latest = self.authority_members.get(&auth).into_iter().flatten()
            .filter(|&&pos| self.citations[pos].span.start < citation.span.start).map(|&pos| self.citations[pos].span.end).max().unwrap_or(0);
        entries.iter().rev().any(|&(other, auth_pos, _)| {
            let c = &self.citations[other];
            self.full_authority[auth_pos] != auth && c.span.start > auth_latest && c.span.end < citation.span.start
                && citation.span.start.saturating_sub(c.span.end) <= 1_000
                && self.text.and_then(|t| t.get(c.span.end..citation.span.start)).is_none_or(|b| !crate::text::has_blank_line(b))
        })
    }

    /// Authority position for a completed legislative citation (either full or already resolved).
    #[inline]
    fn legislation_auth_pos(&self, other: usize) -> Option<usize> {
        let c = &self.citations[other];
        if c.form == Form::Full && c.authority.is_legislation() { Some(other) }
        else if let Some(Target::Authority(auth_idx)) = self.resolved[other] {
            self.position_of(auth_idx).filter(|&p| self.citations[p].authority.is_legislation())
        } else { None }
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
            // A statute introduced solely as a subordinate amending clause ("as amended by the X (Amendment) Act 2003")
            // is not the principal Act targeted by a following "of that Act" / "of the Act".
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
            if best.is_none_or(|(prev_end, _)| other_end > prev_end) { best = Some((other_end, auth)); }
        }
        let (other_end, auth) = best?;
        if (require_unique && seen.len() != 1)
            || (whole_paragraph && (citation.span.start.saturating_sub(other_end) > max_gap || !fits(auth)
                || self.has_named_statute_in(para_start, citation.span.start, citation.pinpoints.first().map(|p| p.kind), None, &[], Some(auth))))
        {
            return None;
        }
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
        {
            return false;
        }
        reference.pinpoints.first().is_none_or(|pin| self.citation_fits(pin, candidate, true))
    }

    pub(super) fn authority_words_contains(&self, auth: usize, lower_word: &str) -> bool {
        let mut cache = self.authority_words_cache.borrow_mut();
        cache.entry(auth).or_insert_with(|| {
            let fallback_pos = self.position_of(auth);
            let members = self.authority_members.get(&auth).map(Vec::as_slice).unwrap_or_else(|| fallback_pos.as_slice());
            members.iter().flat_map(|&pos| [self.citations[pos].style.as_ref().map(|s| s.text.as_str()), Some(self.citations[pos].span.text.as_str())])
                .flatten().flat_map(words).collect()
        }).contains(lower_word)
    }

    fn has_named_statute_in(&self, start_pos: usize, end_pos: usize, pin_kind: Option<PinpointKind>, ref_noun: Option<&str>, only_spans: &[(usize, usize)], only_auth: Option<usize>) -> bool {
        if self.text.is_none() || start_pos >= end_pos { return false; }
        let entries = self.prior_statute_words.get_or_init(|| self.text.map(index_prior_statute_words).unwrap_or_default());
        if entries.is_empty() { return false; }
        let noun_lower = ref_noun.map(|n| n.trim_end_matches(|c: char| !c.is_alphabetic()).to_ascii_lowercase());
        let first = entries.partition_point(|e| e.prev_off < start_pos);
        entries[first..].iter().take_while(|e| e.word_end <= end_pos).any(|entry| {
            statute_word_compatible(entry.kind, noun_lower.as_deref(), pin_kind)
                && !only_spans.iter().any(|&(s, e)| s <= entry.prev_off && entry.prev_off < e)
                && !only_auth.is_some_and(|auth| self.authority_words_contains(auth, &entry.prev_lower))
        })
    }

    fn has_prior_conflicting_statute(&self, only: usize, before_pos: usize, pin_kind: Option<PinpointKind>, ref_noun: Option<&str>) -> bool {
        if self.text.is_none() { return false; }
        let only_spans: Vec<_> = self.authority_positions.get(&only).into_iter().flatten().copied().chain(self.position_of(only))
            .map(|idx| &self.citations[idx]).filter(|c| !self.in_authority_list.contains(&c.index))
            .map(|c| (c.full_span.start.min(c.span.start), cite_end(c))).collect();
        self.has_named_statute_in(0, before_pos, pin_kind, ref_noun, &only_spans, Some(only))
    }
}

/// Whether `candidate` matches a lowercased legislative noun (`"act"`, `"regulations"`, `"code"`, …);
/// returns `None` for unrecognized nouns so callers can choose open vs strict fallback.
pub(super) fn candidate_matches_leg_noun(candidate: &Citation, noun: &str, exclude_plural_acts: bool) -> Option<bool> {
    let has = |w: &str| citation_title_has_any(candidate, &[w]);
    Some(match noun {
        "constitution" => has("constitution") && !citation_title_has_any(candidate, &["order", "ordinance", "bill", "amendment"]),
        "charter" | "charte" => citation_title_has_any(candidate, &["charter", "charte"]),
        "treaty" => candidate.authority == Authority::Treaty || has("treaty"),
        "directive" => has("directive") && !citation_title_has_any(candidate, &["regulation", "regulations", "act", "order"]),
        "convention" | "covenant" | "protocol" | "bill" | "order" => has(noun),
        "regulation" | "regulations" => candidate.authority == Authority::Regulation
            || citation_title_has_any(candidate, &["regulation", "regulations"]),
        "rule" | "rules" => candidate.authority == Authority::CourtRule
            || citation_title_has_any(candidate, &["rule", "rules"]),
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
fn is_bare_ref(c: &Citation) -> bool {
    c.reasons.iter().any(|r| matches!(r.as_str(), "bare_provision_reference" | "bare_act_reference"))
}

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
    !matches!(
        (a.pinpoints.first().map(|p| p.kind), b.pinpoints.first().map(|p| p.kind)),
        (Some(PinpointKind::Article), Some(PinpointKind::Section | PinpointKind::Subsection))
            | (Some(PinpointKind::Section | PinpointKind::Subsection), Some(PinpointKind::Article))
    )
}

#[inline]
fn written_text(c: &Citation) -> &str {
    if c.full_span.text.is_empty() { &c.span.text } else { &c.full_span.text }
}

/// Canonical title key for a specific named legislative/constitutional/treaty/rule `Form::Reference`
/// (e.g. "Penal Code", "Australian Constitution", "European Convention on Human Rights", "IPC")
/// so repeated mentions in documents without a year/chapter citation link to their first mention.
fn specific_legislation_key(c: &Citation) -> Option<String> {
    if c.form != Form::Reference || !c.authority.is_legislation() || is_bare_ref(c) {
        return None;
    }
    let raw = c.style.as_ref()?.text.trim().trim_matches(|ch: char| matches!(ch, ',' | '.' | ';' | ':' | '(' | ')'));
    let trimmed = raw.strip_prefix("the ").or_else(|| raw.strip_prefix("The ")).unwrap_or(raw).trim();
    if trimmed.is_empty() { return None; }
    if has_reason(c, "pre_of_named_source")
        && (3..=6).contains(&trimmed.len())
        && trimmed.bytes().all(|b| b.is_ascii_alphabetic())
        && trimmed.bytes().filter(u8::is_ascii_uppercase).count() >= 2
        && !crate::find::is_non_statute_acronym(trimmed)
    {
        return Some(trimmed.to_ascii_lowercase());
    }
    let mut ws = names::words(trimmed);
    authorities::normalize_leg_words(&mut ws);
    if ws.len() < 2 { return None; }
    // Subdivision phrases ("Sixth Schedule to the Constitution", "Chapter XXI of the Sanitation Code",
    // "Part IV of the Act") locate a part of another instrument rather than naming a distinct statute.
    let is_subdiv = |w: &str| matches!(w,
        "schedule" | "schedules" | "part" | "parts" | "chapter" | "chapters"
            | "division" | "subdivision" | "appendix" | "annex" | "annexure" | "preamble"
    );
    if ws.windows(2).any(|pair| matches!(pair[1].as_str(), "to" | "of") && is_subdiv(&pair[0]))
        || (is_subdiv(&ws[0]) && ws[1..].iter().any(|w| matches!(w.as_str(), "to" | "of")))
    {
        return None;
    }
    let is_leg_noun = |w: &str| matches!(w,
        "act" | "acts" | "code" | "codes" | "constitution" | "charter" | "charte"
            | "convention" | "treaty" | "covenant" | "protocol" | "rules" | "rule"
            | "regulations" | "regulation" | "ordinance" | "ordinances" | "statute" | "statutes"
            | "directive" | "decree" | "proclamation" | "order" | "bill" | "law" | "laws" | "loi"
    );
    let is_generic = |w: &str| w.bytes().all(|b| b.is_ascii_digit()) || matches!(w,
        "the" | "of" | "for" | "and" | "in" | "on" | "to" | "at" | "by" | "with" | "from" | "under" | "as" | "no"
            | "this" | "that" | "these" | "those" | "said" | "same" | "such" | "amended" | "amending"
            | "principal" | "relevant" | "governing" | "applicable" | "impugned" | "present" | "current"
            | "former" | "earlier" | "previous" | "prior" | "new" | "old" | "other" | "another"
            | "state" | "federal" | "provincial" | "national" | "municipal" | "local" | "domestic" | "foreign"
            | "common" | "case" | "customary" | "natural" | "statutory" | "existing" | "proposed"
            | "draft" | "model" | "uniform" | "original" | "revised" | "consolidated" | "repealed"
            | "subsequent" | "preceding" | "following" | "subject" | "disputed"
            | "aforesaid" | "abovementioned" | "aforementioned"
    );
    if ws.iter().any(|w| is_leg_noun(w)) && ws.iter().any(|w| w.len() >= 3 && !is_leg_noun(w) && !is_generic(w)) {
        Some(authorities::canonical_leg_title(&ws))
    } else {
        None
    }
}

pub(super) fn ibid_names_in(between: &str) -> Vec<String> {
    let names = short_forms::ibid_names(between);
    if !names.is_empty() { return names; }
    let line = strip_note_number(between.rsplit('\n').next().unwrap_or(between));
    let names = short_forms::ibid_names(line);
    if !names.is_empty() { return names; }
    if let Some((_, tail)) = line.rsplit_once(". ") {
        let trimmed = tail.trim_end();
        if trimmed.ends_with(',') && trimmed.chars().any(char::is_uppercase) {
            return short_forms::ibid_names(tail);
        }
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

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    names::warm();
}

pub(super) fn contains_ascii_word(haystack: &str, needle: &str) -> bool {
    let (hb, nb) = (haystack.as_bytes(), needle.as_bytes());
    if nb.is_empty() || nb.len() > hb.len() { return false; }
    let mut i = 0;
    while i + nb.len() <= hb.len() {
        if hb[i..i + nb.len()].eq_ignore_ascii_case(nb)
            && (i == 0 || !hb[i - 1].is_ascii_alphabetic())
            && (i + nb.len() == hb.len() || !hb[i + nb.len()].is_ascii_alphabetic())
        {
            return true;
        }
        i += 1;
    }
    false
}

pub(super) fn citation_title_has_any(citation: &Citation, words: &[&str]) -> bool {
    let parts = [
        citation.style.as_ref().map(|s| s.text.as_str()),
        Some(citation.span.text.as_str()),
        citation.fields.instrument_title.as_deref(),
        citation.explicit_short_name.as_deref(),
    ];
    words.iter().any(|word| parts.iter().flatten().any(|p| contains_ascii_word(p, word)))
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

struct PriorStatuteWord {
    prev_off: usize,
    word_end: usize,
    prev_lower: String,
    kind: InstKind,
}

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
            _ => matches!(kind, I::Act | I::Code | I::Rules | I::Regulation | I::Regulations | I::Ordinance | I::Charter | I::Constitution | I::Treaty | I::Directive | I::Bill),
        },
    }
}

fn index_prior_statute_words(text: &str) -> Vec<PriorStatuteWord> {
    use InstKind as I;
    const WORDS: &[(&str, InstKind)] = &[
        ("Act", I::Act), ("Statute", I::Act), ("Law", I::Act),
        ("Ordinance", I::Ordinance), ("Ordinances", I::Ordinances),
        ("Code", I::Code), ("Codes", I::Code), ("Bill", I::Bill),
        ("Constitution", I::Constitution), ("Charter", I::Charter), ("Charte", I::Charter),
        ("Treaty", I::Treaty), ("Convention", I::Treaty), ("Covenant", I::Treaty), ("Protocol", I::Treaty),
        ("Regulation", I::Regulation), ("Regulations", I::Regulations),
        ("Rule", I::Rule), ("Rules", I::Rules), ("Directive", I::Directive), ("Order", I::Order),
    ];
    static AC: std::sync::LazyLock<aho_corasick::AhoCorasick> = std::sync::LazyLock::new(|| {
        aho_corasick::AhoCorasick::builder()
            .match_kind(aho_corasick::MatchKind::LeftmostLongest)
            .build(WORDS.iter().map(|&(w, _)| w))
            .expect("prior statute words DFA")
    });
    let mut out = Vec::new();
    for m in AC.find_iter(text) {
        let (ws, we) = (m.start(), m.end());
        let seg_start = text[..ws].rfind(char::is_whitespace)
            .map_or(0, |i| i + text[i..].chars().next().unwrap().len_utf8());
        let seg_end = we + text[we..].find(char::is_whitespace).unwrap_or(text.len() - we);
        if text[seg_start..ws].chars().any(char::is_alphanumeric)
            || text[we..seg_end].chars().any(char::is_alphanumeric)
        {
            continue;
        }
        let before = text[..seg_start].trim_end_matches(|c: char| !c.is_alphanumeric());
        if before.is_empty() { continue; }
        let prev_seg = before.rfind(char::is_whitespace)
            .map_or(0, |i| i + before[i..].chars().next().unwrap().len_utf8());
        let raw_prev = &before[prev_seg..];
        let lead = raw_prev.len() - raw_prev.trim_start_matches(|c: char| !c.is_alphanumeric()).len();
        let prev_word = &raw_prev[lead..];
        if prev_word.len() >= 2
            && prev_word.as_bytes()[0].is_ascii_uppercase()
            && !matches!(prev_word, "The" | "This" | "That" | "An" | "Said" | "Same" | "Amended" | "Principal")
        {
            out.push(PriorStatuteWord {
                prev_off: prev_seg + lead,
                word_end: we,
                prev_lower: prev_word.to_ascii_lowercase(),
                kind: WORDS[m.pattern().as_usize()].1,
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Resolution anchor naming, authority-list exclusion, and repeat-reporter demotion
// ---------------------------------------------------------------------------

use crate::find::{
    case_style_start, span, statute_style_start, styled_floor,
    CASE_VERSUS, INSTRUMENT_WORD, PARTICLE,
};
use crate::model::Span;

pub(crate) fn anchor_titles(text: &str, citations: &mut [Citation], notes: &[crate::NoteRange]) {
    let mut anchors: Vec<usize> = notes.iter().filter_map(|other| other.anchor).collect();
    anchors.sort_unstable();
    let mut cit_order: Vec<(usize, usize)> = citations
        .iter()
        .enumerate()
        .map(|(i, citation)| (citation.full_span.start, i))
        .collect();
    cit_order.sort_unstable();
    for note in notes {
        let Some(anchor) = note.anchor.filter(|&anchor| anchor <= text.len() && text.is_char_boundary(anchor)
            && (anchor <= note.start || note.end <= anchor)) else { continue };
        // The text the note hangs from: its paragraph's, back to the marker of the note before it at the furthest.
        let bound = anchors.partition_point(|&other| other < anchor).checked_sub(1)
            .map_or(0, |idx| anchors[idx])
            .max(crate::text::rfind_blank_line_end(&text[..anchor]).unwrap_or(0));
        let pos = cit_order.partition_point(|&(start, _)| start < note.start);
        let Some(&(_, cit_idx)) = cit_order.get(pos).filter(|&&(start, _)| start < note.end) else { continue };
        let citation = &mut citations[cit_idx];
        if citation.form == Form::Full && citation.authority == Authority::Case
            && citation.style.as_ref().is_none_or(|style| style.text.trim().is_empty()) {
            citation.fields.anchor_title = anchor_case_name(text, anchor, bound, citation.fields.explicit_short_span.as_ref());
            if citation.fields.anchor_title.is_none() { citation.fields.anchor_mention = anchor_case_mention(text, anchor, bound); }
            continue;
        }
        if citation.form != Form::Full || !citation.authority.is_legislation() || citation.style.is_some() {
            continue;
        }
        let end = text[..anchor].trim_end_matches(|character: char| character.is_whitespace()
            || ".,;:)\u{201d}\u{2019}\"'".contains(character)).len();
        let floor = crate::text::window_start(text, end, 600).max(bound).min(end);
        let start = statute_style_start(text, end, floor);
        let sentence = &text[styled_floor(text, floor, end)..end];
        let instruments = sentence.split(|character: char| !character.is_alphanumeric())
            .filter(|word| INSTRUMENT_WORD.is_match(word))
            .count();
        if start < end && instruments == 1 {
            citation.fields.anchor_title = Some(span(text, start..end));
        }
    }
}

/// A note that cites a decision without its style of cause, because the text names the decision
/// right before the note's marker (McGill: a style of cause given in the text is not repeated in the
/// note), takes that style of cause: "In R v Mabior,¹" with "¹ 2012 SCC 47 [Mabior]." It is read as
/// a style of cause is read before a citation, past the closing punctuation and an aside in
/// parentheses ("R v Mann and Mann (which affirmed …)²"), and kept only when the note's short form
/// names one of its parties or, the note giving none, it is the only style of cause in its sentence.
fn anchor_case_name(text: &str, anchor: usize, bound: usize, short: Option<&Span>) -> Option<Span> {
    let closing = |value: &str| value.trim_end_matches(|character: char| character.is_whitespace()
        || ".,;:\u{201d}\u{2019}\"'".contains(character)).len();
    let mut end = closing(&text[..anchor]);
    if text[..end].ends_with(')') {
        let mut depth = 0;
        let open = text[..end].char_indices().rev().find(|&(_, character)| {
            depth += match character { ')' => 1, '(' => -1, _ => 0 };
            depth == 0
        })?.0;
        // An aside, not a court or a party's own parenthetical ("Quebec (Attorney General)").
        if !text[open + 1..].starts_with(char::is_lowercase) { return None; }
        end = closing(&text[..open]);
    }
    let floor = styled_floor(text, crate::text::window_start(text, end, 300).max(bound).min(end), end);
    let start = case_style_start(text, end, floor);
    if start >= end { return None; }
    // The text runs on past a party's name to the marker ("R v Toth in 52,³", "R v Le, the Supreme
    // Court held …⁴"): a word in lower case that no party name takes ends it, and no name is read.
    let parties = CASE_VERSUS.find_all(&text[start..end]).last().map_or(start, |versus| start + versus.end());
    if text[parties..end].split(|character: char| character.is_whitespace() || character == ',').any(|word|
        word.starts_with(char::is_lowercase) && !PARTICLE.is_match(word)) { return None; }
    let words = |value: &str| value.split(|character: char| !character.is_alphanumeric() && character != '-')
        .filter(|word| word.chars().count() > 2 && word.starts_with(char::is_uppercase))
        .map(str::to_lowercase).collect::<Vec<_>>();
    let name = words(&text[start..end]);
    let agrees = match short {
        Some(short) => words(&short.text).iter().any(|word| name.contains(word)),
        None => CASE_VERSUS.find_all(&text[styled_floor(text, floor, end)..end]).count() == 1,
    };
    agrees.then(|| span(text, start..end))
}

/// The one style of cause the sentence a note hangs from gives, read up to the end of its second
/// party's name ("In R v Le, the Supreme Court held …¹" gives "R v Le"); none where the sentence
/// gives none or several.
fn anchor_case_mention(text: &str, anchor: usize, bound: usize) -> Option<Span> {
    let floor = styled_floor(text, crate::text::window_start(text, anchor, 400).max(bound).min(anchor), anchor);
    let mut versus = CASE_VERSUS.find_all(&text[floor..anchor]);
    let (Some(only), None) = (versus.next(), versus.next()) else { return None };
    // The second party runs over capitalized words and the particles a name takes, to the first
    // word that is neither or the punctuation that closes the name.
    let mut end = floor + only.end();
    for word in text[end..anchor].split_inclusive(char::is_whitespace) {
        let bare = word.trim_end();
        let name = bare.trim_end_matches([',', '.', ';', ':', ')', '\u{201d}']);
        if name.is_empty() || !(name.starts_with(|character: char| character.is_uppercase() || character.is_ascii_digit())
            || PARTICLE.is_match(name)) { break; }
        if name.len() < bare.len() { end += name.len(); break; }
        end += word.len();
    }
    let end = text[..end].trim_end().len();
    let start = case_style_start(text, end, floor);
    (start < end).then(|| span(text, start..end))
}

/// A conventional name such as "BL" identifies the instrument without a
/// printed definition. A formal chapter or enactment stays a full citation.
fn instrument_title(c: &Citation) -> Option<&str> {
    c.fields.instrument_title.as_deref().filter(|_| c.format.is_none())
}

/// Repeated instrument names become references. An unstyled pinpoint to a
/// previously cited report or neutral citation becomes a short case citation.
/// A table of authorities cannot introduce either.
pub(crate) fn classify_repeated_citations(citations: &mut [Citation], authority_list: &[std::ops::Range<usize>]) {
    let (mut seen, mut instruments) = (std::collections::HashSet::<(String, String, String)>::new(), std::collections::HashSet::new());
    for c in citations.iter_mut() {
        if c.form != Form::Full || (c.authority != Authority::Case && c.fields.instrument_title.is_none())
            || authority_list.iter().any(|r| r.contains(&c.span.start))
        {
            continue;
        }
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
        if c.style.is_none() && !c.pinpoints.is_empty() && !explicit_at && seen.contains(&key) {
            c.form = Form::Short;
        } else {
            seen.insert(key);
        }
    }
}


