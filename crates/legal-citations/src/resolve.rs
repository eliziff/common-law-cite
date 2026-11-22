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

use crate::key;
use crate::model::{Citation, Form};
use crate::registry::fold;
use crate::{Linking, NoteRange};
use crate::source::SourcePart;
use crate::short_forms::{self, ReferenceSource};
use serde::Serialize;
use std::{cell::OnceCell, collections::HashMap};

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

fn unique_resource<T: PartialEq>(resources: impl IntoIterator<Item = Option<T>>) -> Option<T> {
    let mut resources = resources.into_iter();
    let first = resources.next()?;
    resources.all(|resource| resource == first).then_some(first).flatten()
}

static RULES: std::sync::LazyLock<Vec<(regex::Regex, String)>> = std::sync::LazyLock::new(|| {
    let tables = legal_grammar::load_tables().unwrap();
    (0..12).map(|index| {
        let entry = &tables[&format!("ref.antecedent-punctuation.{index}")].entry;
        (regex::Regex::new(&entry.pattern).unwrap(), if matches!(index, 5 | 11) { "${1}" } else { "" }.to_owned())
    }).collect()
});
fn strip_antecedent_punctuation(text: &str) -> String {
    let mut text = text.to_owned();
    for (pattern, replacement) in RULES.iter() {
        text = pattern.replace_all(&text, replacement.as_str()).into_owned();
    }
    text.trim().to_owned()
}

fn antecedent_matches(guess: &str, plaintiff: Option<&str>, defendant: Option<&str>) -> bool {
    [plaintiff, defendant].into_iter().flatten().any(|name| !name.is_empty() && name.contains(guess))
}

use crate::text::decimal;

static PIN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(&legal_grammar::load_tables().unwrap()["ref.id-page"].entry.pattern).unwrap()
});
fn invalid_id_pin(full_case: bool, page: Option<&str>, pin: Option<&str>) -> bool {
    if full_case && page.is_none() { return true; }
    let Some(pin) = pin.filter(|pin| !pin.is_empty()) else { return false };
    let Some(page) = page.and_then(decimal) else { return false };
    let Some(pin) = PIN.captures(pin).and_then(|matched| decimal(&matched[1])) else { return true };
    pin < page || pin > page + num_bigint::BigUint::from(150u8)
}


/// Set [`Citation::antecedent`] on every short form, supra, ibid and reference, read one by one at the default tier.
pub fn resolve(citations: &mut [Citation]) {
    for resolution in resolve_with_reasons(citations) {
        if let Some(citation) = citations.iter_mut().find(|citation| citation.index == resolution.index) {
            citation.antecedent = resolution.antecedent;
        }
    }
}

/// The resolution of every non-full citation with the reason for it, without changing the citations.
pub fn resolve_with_reasons(citations: &[Citation]) -> Vec<Resolution> {
    resolve_with_sources(citations, None, &[], None, &[], &Linking::for_tier(crate::SplitTier::default()), &[], None)
}

/// Resolve references against ordered citation and source-part identities with `linking`'s mechanisms. A document's
/// notes split into parts are read as their rows; citations outside them one by one. URLs enrich the result after an
/// antecedent has been identified.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_with_sources(
    citations: &[Citation], notes: Option<&[NoteRange]>, links: &[(usize, usize)],
    reading_order: Option<Vec<usize>>, source_parts: &[SourcePart], linking: &Linking,
    extents: &[crate::Extent], text: Option<&str>,
) -> Vec<Resolution> {
    let notes = notes.filter(|notes| !notes.is_empty());
    let note_of = citations.iter().map(|citation| notes.and_then(|notes| notes.iter().position(|note|
        note.start <= citation.span.start && citation.span.start < note.end))).collect();
    let clustered = authorities_with_resolutions(citations, links, &[]).into_iter().flat_map(|cluster| {
        let first = cluster[0];
        cluster.into_iter().map(move |index| (index, first))
    }).collect::<HashMap<_, _>>();
    let full_authority: Vec<_> = citations.iter().map(|citation|
        clustered.get(&citation.index).copied().unwrap_or_else(|| authority_of_full(citation))).collect();
    let mut authority_members = HashMap::<usize, Vec<usize>>::new();
    for (position, _) in citations.iter().enumerate().filter(|(_, citation)| citation.form == Form::Full) {
        authority_members.entry(full_authority[position]).or_default().push(position);
    }
    let mut resolver = Resolver {
        citations, text, extents, notes, note_of, full_authority, authority_members, reading_order, source_parts, linking,
        resolved: vec![None; citations.len()], done: vec![false; citations.len()],
        source_urls: HashMap::new(), source_origins: HashMap::new(), renumbered: false, drift: None,
        names: citations.iter().map(|_| OnceCell::new()).collect(),
        name_words: citations.iter().map(|_| OnceCell::new()).collect(),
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

/// The most pages a reported decision is taken to run past its first page where its extent is unknown: a rule of
/// thumb standing in for lengths profiled by reporter, court and year.
const LONGEST_REPORT: u64 = 350;

struct Resolver<'a> {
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
}

impl<'a> Resolver<'a> {
    fn names(&self, position: usize) -> &[String] {
        self.names[position].get_or_init(|| candidate_names(&self.citations[position]))
    }

    fn name_words(&self, position: usize) -> &[Vec<String>] {
        self.name_words[position].get_or_init(|| self.names(position).iter().map(|name| words(name)).collect())
    }

    /// The note a supra's name cites, and the note its number names, where the name is exactly
    /// one earlier full citation's short form or name and the numbered note cites something else.
    /// `names` holds each full citation's normalized short forms where it stands in a note, and
    /// `numbered` the numbers of the notes that hold a full citation.
    fn name_note_drift(&self, position: usize, names: &[Vec<String>], numbered: &std::collections::HashSet<u64>)
        -> Option<i64> {
        let citation = &self.citations[position];
        let text = if citation.full_span.text.is_empty() { &citation.span.text } else { &citation.full_span.text };
        let written = *short_forms::written_notes(text).first()?;
        let hint = short_forms::normalize(&short_forms::supra_hint(text, true));
        if hint.is_empty() { return None; }
        let notes = self.notes?;
        let mut named = self.citations.iter().enumerate().filter(|(at, other)|
            other.span.start < citation.span.start && names[*at].contains(&hint))
            .filter_map(|(at, _)| self.note_of[at]).map(|note| u64::from(notes[note].number)).collect::<Vec<_>>();
        named.dedup();
        let [cited] = named.as_slice() else { return None };
        (numbered.contains(&written) && *cited != written).then(|| *cited as i64 - written as i64)
    }

    /// How far each supra whose name is exactly one earlier citation's numbers another note than that
    /// citation's: the citation's note less the one written.
    fn renumbering(&self) -> Vec<i64> {
        let noted_full = |at: usize| self.citations[at].form == Form::Full && self.note_of[at].is_some();
        let names = (0..self.citations.len()).map(|at| if noted_full(at) {
            let other = &self.citations[at];
            [other.explicit_short_name.as_deref(), other.short_name.as_deref()].into_iter().flatten()
                .map(short_forms::normalize).collect()
        } else { Vec::new() }).collect::<Vec<_>>();
        let numbered = self.notes.map(|notes| (0..self.citations.len()).filter(|&at| noted_full(at))
            .filter_map(|at| self.note_of[at]).map(|note| u64::from(notes[note].number)).collect()).unwrap_or_default();
        (0..self.citations.len()).filter(|&at| self.citations[at].form == Form::Supra)
            .filter_map(|at| self.name_note_drift(at, &names, &numbered)).collect()
    }

    /// Citations in reading order: notes in their supplied order, and a
    /// citation outside every note after the last note that starts before it.
    fn order(&self) -> Vec<usize> {
        if let Some(order) = &self.reading_order { return order.clone(); }
        let mut order = (0..self.citations.len()).collect::<Vec<_>>();
        if let Some(notes) = self.notes {
            let rank = |position: usize| -> (u32, i64, usize) {
                let citation = &self.citations[position];
                let note_rank = match self.note_of[position] {
                    Some(note) => Some(note),
                    None => notes
                        .iter()
                        .enumerate()
                        .filter(|(_, note)| note.end <= citation.span.start)
                        .max_by_key(|(_, note)| note.end)
                        .map(|(note, _)| note),
                };
                let (sequence, number) = note_rank.map_or((0, -1), |note|
                    (notes[note].sequence, notes[note].number as i64));
                (sequence, number, citation.span.start)
            };
            order.sort_by_key(|&position| rank(position));
        }
        order
    }

    fn run(mut self) -> Vec<Resolution> {
        let mut history = History::default();
        let mut output = Vec::new();
        let mut previous = None;
        let mut seen = vec![false; self.citations.len()];
        let note_count = self.notes.map_or(0, |notes| notes.len());
        let has_citations = (0..note_count).map(|note|
            self.note_of.iter().any(|&owner| owner == Some(note))).collect::<Vec<_>>();
        let mut handled_notes = vec![false; note_count];
        for position in self.order() {
            if seen[position] { continue; }
            if let Some(note) = self.note_of[position].filter(|_| !self.source_parts.is_empty()) {
                let missing = (0..note_count).filter(|&other|
                    !handled_notes[other] && !has_citations[other]
                        && if self.reading_order.is_none() {
                            let notes = self.notes.unwrap();
                            (notes[other].sequence, notes[other].number) < (notes[note].sequence, notes[note].number)
                        } else { other < note }).collect::<Vec<_>>();
                for other in missing {
                    self.process_note(other, &mut history, &mut previous, &mut seen, &mut output);
                    handled_notes[other] = true;
                }
                if !handled_notes[note] {
                    self.process_note(note, &mut history, &mut previous, &mut seen, &mut output);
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
                self.process_note(note, &mut history, &mut previous, &mut seen, &mut output);
            }
        }
        output.sort_by_key(|resolution| resolution.index);
        output
    }

    fn process_note(&mut self, note: usize, history: &mut History, previous: &mut Option<usize>,
        seen: &mut [bool], output: &mut Vec<Resolution>) {
        let range = self.notes.expect("owned note")[note].clone();
        let mut parts = self.source_parts.iter().enumerate().filter(|(_, part)|
            range.start <= part.start && part.end <= range.end).map(|(index, part)|
            (part.start, 0u8, index)).collect::<Vec<_>>();
        let part_indices = parts.iter().map(|(_, _, index)| *index).collect::<Vec<_>>();
        parts.extend(self.citations.iter().enumerate().filter(|(position, citation)|
            self.note_of[*position] == Some(note)
                && !part_indices.iter().any(|&part| {
                    let part = &self.source_parts[part];
                    part.start <= citation.span.start && citation.span.end <= part.end
                })).map(|(position, citation)| (citation.span.start, 1u8, position)));
        parts.sort_unstable();
        let prior_records = history.records.len();
        let mut sibling: Option<Option<Target>> = None;
        history.note_sources.clear();
        history.principal = None;
        for (_, event, index) in parts {
            if event == 0 {
                self.process_part(note, index, prior_records, history, previous, seen, output, &mut sibling);
            } else if !seen[index] {
                self.process_citation(index, history, previous, output, None, true);
                seen[index] = true;
                // A citation the splitter cut across parts ("Bill S-208, An Act to Amend the Criminal Code (" |
                // "Independence of the Judiciary), …") is a source the note names, as a part would be.
                if self.citations[index].form == Form::Full {
                    let target = self.resolved[index];
                    history.note_sources.push(target);
                    sibling = Some(target);
                    history.last_part_target = Some(target);
                }
            }
        }
        // An ibid after a note follows it only when the whole note names one authority; the note's prose, inner
        // parentheticals and subsequent history do not count.
        history.previous_note_sources = history.note_sources.clone();
        if !history.note_sources.is_empty() {
            let distinct = history.note_sources.iter().collect::<std::collections::HashSet<_>>();
            history.last_part_target = Some(if distinct.len() == 1 { history.note_sources[0] } else { None });
        }
        history.last_part_sequence = range.sequence;
        history.previous_note_records = (prior_records, history.records.len());
    }

    #[allow(clippy::too_many_arguments)]
    fn process_part(&mut self, note: usize, part_index: usize, prior_records: usize, history: &mut History,
        previous: &mut Option<usize>, seen: &mut [bool], output: &mut Vec<Resolution>, sibling: &mut Option<Option<Target>>) {
        let part = &self.source_parts[part_index];
        let range = &self.notes.expect("owned note")[note];
        let fields = &part.fields;
        // A bare locator is no citation of the part's: it is resolved after them, and changes none of their readings.
        let in_part = |position: usize, citation: &Citation| !seen[position] && self.note_of[position] == Some(note)
            && part.start <= citation.span.start && citation.span.end <= part.end;
        let bare = self.citations.iter().enumerate()
            .filter(|&(position, citation)| in_part(position, citation) && is_bare_locator(citation))
            .map(|(position, _)| position).collect::<Vec<_>>();
        let mut positions = self.citations.iter().enumerate()
            .filter(|&(position, citation)| in_part(position, citation) && !is_bare_locator(citation))
            .map(|(position, citation)| (citation.span.start, position)).collect::<Vec<_>>();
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
        let mut kind = short_forms::reference_kind(&part.text);
        // A part opening with an ibid the finder reads in another spelling (Bluebook "Id. at 9", "See id.") is an ibid.
        let signal = |words: &str| words.split_whitespace().all(|word| matches!(
            word.trim_end_matches([',', '.']).to_ascii_lowercase().as_str(), "see" | "also" | "but" | "cf" | "accord" | "compare" | "generally" | "e.g"));
        if kind.is_empty() && positions.first().is_some_and(|&(_, position)| self.citations[position].form == Form::Ibid
            && part.text.get(..self.citations[position].span.start.saturating_sub(part.start)).is_some_and(signal)) {
            kind = "ibid";
        }
        let full = positions.iter().map(|&(_, position)| &self.citations[position])
            .filter(|citation| citation.form == Form::Full && !cites_record(citation)).collect::<Vec<_>>();
        #[cfg(feature = "canada")]
        let fallback = crate::url::source_fallback(&full, &fields, part)
            .filter(|(index, _)| full.iter().any(|citation| citation.index == *index && !citation.is_ambiguous()));
        #[cfg(not(feature = "canada"))]
        let fallback: Option<(usize, String)> = None;
        // Explicit URLs on reference parts are cleared before the part's
        // link is resolved.
        let explicit = kind.is_empty() && !fields.link_candidate.is_empty()
            && fields.link_candidate.to_lowercase() != "other"
            && !(fallback.is_some() && prefers_fallback(&fields.kind, &part.text));
        #[cfg_attr(not(feature = "canada"), allow(unused_mut))]
        let mut own_url = part.resolved_url.clone().or_else(|| if explicit { Some(fields.link_candidate.clone()) }
            else { fallback.as_ref().map(|(_, url)| url.clone()) });
        #[cfg(feature = "canada")]
        if let Some(url) = &mut own_url {
            if part.resolved_url.is_none() {
                *url = crate::url::source_first_pinpoint(url, &fields.pinpoint_fragments);
            }
        }
        // A part inside a citation that runs past it ("Part I of the Constitution Act, 1982, being" |
        // "Schedule B to the Canada Act 1982 (UK), 1982, c 11 [Charter]") is that citation's, which
        // records itself: it is no source of its own.
        let straddled = positions.is_empty() && self.citations.iter().enumerate().any(|(position, citation)|
            self.note_of[position] == Some(note) && !is_bare_locator(citation)
                && citation.span.start < part.end && part.start < citation.span.end);
        if straddled { return; }
        // A part that writes its work's authors and title before all it reads as references, with words between, is
        // that work's ("Roderick J. Wood, “The Reform of Judgement Enforcement Law in Alberta” (1995) 25 CBLJ at 110";
        // "Kerri A Froc and Elizabeth Sheehy, “Last Among Equals …” 2022 73 UNBLJ 268 … in Brown (SCC), supra
        // note 2"), not a reference's: "Netolitzky, “History #2,” supra note 24" is one reference, and a quotation
        // ("the Court held that “…” in Haida, supra note 4") is its reference's words.
        let titled = |position: usize| {
            let at = self.citations[position].full_span.start.saturating_sub(part.start);
            let Some(before) = part.text.get(..at) else { return false };
            let Some(close) = before.rfind(['”', '"']) else { return false };
            let Some(open) = before[..close].rfind(['“', '"']) else { return false };
            before[..open].trim_end().ends_with(',') && before[close..].chars().skip(1).any(char::is_alphanumeric)
        };
        let passing = full.is_empty() && !positions.is_empty() && positions.iter().all(|&(_, position)| titled(position));
        let own_target = if kind.is_empty() || passing {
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
        let several_full = several && positions.iter().any(|&(_, position)| self.citations[position].form == Form::Full);
        // The work of the note before that an ibid opening its part names ("Tham, “Anti-Assignment Clauses”, ibid at
        // 290", "See also Ktunaxa ibid at para 79"), which the plain "Name, ibid" form does not read. Words that name
        // no work there leave the ibid to the rules below: they are as often a lead-in as a name.
        let part_named = positions.first().filter(|_| kind == "ibid").map(|&(_, position)| &self.citations[position])
            .filter(|citation| citation.form == Form::Ibid)
            .and_then(|citation| part.text.get(..citation.span.start.saturating_sub(part.start)))
            .and_then(|prior| {
                let (start, end) = history.previous_note_records;
                short_forms::ibid_names(prior).iter().find_map(|name| short_forms::resolve_named(name, &history.records[start..end]))
            });
        // Each whole part is resolved once.
        let ibid_hint = (kind == "ibid").then(|| short_forms::ibid_hint(&part.text)).filter(|hint| !hint.is_empty());
        let part_result: Option<Found> = match (kind, ibid_hint.as_deref()) {
            ("supra", _) if several => None,
            ("supra", _) => Some(self.part_supra(part, &positions, &history.records[..prior_records], range.sequence, positions.iter().map(|&(_, position)| position)
                .find(|&position| self.citations[position].form == Form::Supra))),
            // A named ibid continues the source its name names in the note before, and no other.
            ("ibid", Some(hint)) => {
                let (start, end) = history.previous_note_records;
                let target = short_forms::resolve_named(hint, &history.records[start..end]);
                Some((target, if target.is_some() { "ibid_named" } else { "ibid_named_unmatched" }, None))
            }
            ("ibid", _) if part_named.is_some() => Some((part_named, "ibid_named", None)),
            ("ibid", _) if history.passed_history.as_ref().is_some_and(|(_, courts)|
                courts.iter().any(|court| part.text.contains(&format!("({court})")))) =>
                Some((history.passed_history.as_ref().and_then(|(target, _)| *target), "ibid_history", None)),
            ("ibid", _) => {
                let prior = (*sibling).or_else(|| history.last_part_target.filter(|_| history.last_part_sequence == range.sequence));
                let mut result = if let Some(target) = prior {
                    let reason = if target.is_none() { "ibid_after_unresolved" }
                        else if sibling.is_some() { "ibid_previous" } else { "ibid_previous_note" };
                    (target, reason)
                } else if self.reading_order.is_some()
                    && previous.is_some_and(|position| self.note_of[position].is_none()) {
                    positions.first().map_or((None, "ibid_no_previous"), |&(_, position)|
                        self.previous_citation(position, *previous))
                } else { (None, "ibid_no_previous") };
                let pins = positions.iter().map(|&(_, position)| position)
                    .find(|&position| self.citations[position].form == Form::Ibid)
                    .map(|position| self.citations[position].pinpoints.clone()).unwrap_or_default();
                // An ibid after a note of several works continues the one its pinpoint fits.
                if result.0.is_none() && sibling.is_none() && !pins.is_empty() && history.last_part_sequence == range.sequence {
                    let works = history.previous_note_sources.iter().flatten().collect::<std::collections::HashSet<_>>();
                    let fitting = works.iter().copied().filter(|work| self.locator_fits(&pins, work, false)).collect::<Vec<_>>();
                    if works.len() > 1 && fitting.len() == 1 { result = (Some(*fitting[0]), "ibid_locator"); }
                }
                // A pinpoint the work it would continue cannot hold refuses the link.
                if self.linking.locators && !pins.is_empty()
                    && result.0.as_ref().is_some_and(|target| self.source_origins.get(target).is_none_or(|&part| self.citation_part(part))
                        && !self.locator_fits(&pins, target, true)) {
                    result = (None, "ibid_locator_conflict");
                }
                Some((result.0, result.1, None))
            }
            _ => None,
        };
        // A reference naming a court of its decision's chain of history continues from that decision.
        let part_result = part_result.map(|(target, reason, note)|
            match target.and_then(|target| self.history_named(&target, &part.text)) {
                Some(named) => (Some(named), "history_court", note),
                None => (target, reason, note),
            });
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
                .map(short_forms::ibid_names).unwrap_or_default();
            let own = own.or_else(|| (!names.is_empty()).then(|| {
                let target = names.iter().find_map(|name| short_forms::resolve_named(name, &history.records));
                (target, if target.is_some() { "ibid_named" } else { "ibid_named_unmatched" }, None)
            }));
            let own = own.or_else(|| before.filter(|_| citation.form == Form::Ibid).map(|other| match self.resolved[other] {
                Some(target) => (Some(target), "ibid_previous", None),
                None => (None, "ibid_after_unresolved", None),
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
        let part_target = part_result.filter(|_| !passing).map_or_else(|| own_target.or_else(||
            unique_resource(positions.iter().map(|&(_, position)| self.resolved[position]))),
            |(target, _, _)| target);
        // One emitted source part is registered, after resolving every reference
        // in its note. Discovered cores remain separate Citation identities, but
        // must not multiply the source-part registry or make a numbered supra
        // look ambiguous by counting one part more than once.
        // A part citing one authority is known by that citation's short form when the part names none.
        let mut short_form = (!fields.short_form.is_empty()).then(|| fields.short_form.clone()).or_else(||
            full.first().filter(|_| full.len() == 1).and_then(|citation|
                citation.explicit_short_name.clone().or_else(|| citation.short_name.clone())));
        if self.linking.short_forms {
            short_form = short_form.map(|short| short_forms::clean_short_form(&short)).filter(|short| !short.is_empty());
        }
        let work_kind = full.first().map_or(fields.kind.as_str(), |citation| inference_kind(citation));
        // Prose, a part inside another part's parentheses ("Criminal Code, …, s 241.2(2) (" | "As amended by …") and a
        // decision's subsequent history ("rev'g 2022 ONSC 5886") are no source an ibid continues from; the history
        // stays at hand for an ibid that names its court.
        let history_part = kind.is_empty() && !full.is_empty()
            && full.iter().all(|citation| self.is_history(note, part.start, citation.index));
        let prose = kind.is_empty() && !self.is_source(part, &positions, fields);
        let enclosed = kind.is_empty() && self.inside_parentheses(note, part.start);
        // A short form bracketed after a decision's subsequent history or a parenthetical names the citation
        // they follow ("…, aff'g … 2021 BCSC 2344 [Rooney]"), unless it names the history's court ("[Hak QCCA]").
        if self.linking.short_forms && (history_part || enclosed) && !several_full && part.text.contains('[') {
            if let (Some(short), Some(principal)) = (short_form.clone(), history.principal) {
                let key = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
                let mut said = short.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty())
                    .map(str::to_lowercase).collect::<Vec<_>>();
                said.extend(short.split('(').skip(1).map(|inside| key(inside.split(')').next().unwrap_or(""))));
                let named_court = full.iter().flat_map(|citation| citation.court.iter())
                    .flat_map(|court| [key(&court.id), key(&court.text)]).filter(|court| court.len() >= 2)
                    .any(|court| said.contains(&court));
                if !named_court {
                    history.records[principal].short_form = Some(short);
                    short_form = None;
                }
            }
        }
        // A part of prose names no work a reference could name.
        let record_target = if self.linking.name_matching && prose { None } else { part_target };
        // Such a part is recorded by its full citations, not as one more source.
        if !several_full {
            history.records.push(self.source_record(Some(range), part.text.clone(), record_target, short_form,
                Some(part_index), work_kind));
            if kind.is_empty() && !history_part && !prose && !enclosed {
                history.principal = Some(history.records.len() - 1);
            }
        }
        if history_part {
            let courts = full.iter().flat_map(|citation| citation.court.iter()
                .flat_map(|court| [court.id.to_uppercase(), court.text.clone()])).collect();
            history.passed_history = Some((part_target, courts));
            return;
        }
        if prose || enclosed { return; }
        if kind.is_empty() { history.passed_history = None; }
        history.note_sources.push(part_target);
        *sibling = Some(part_target);
        history.last_part_target = Some(part_target);
    }

    /// A supra's own clause in its part: the whole part where the supra is its one citation and writes no short name;
    /// else its own words where they open it, or else the words from the end of the citation before it (or the part's
    /// start) to its end.
    fn supra_clause(&self, part: &'a SourcePart, positions: &[(usize, usize)], position: usize) -> &'a str {
        let citation = &self.citations[position];
        if positions.len() == 1 && citation.style.is_none() { return &part.text; }
        let own = &citation.full_span;
        // Its own words open its clause where they write its name, or a parenthesis it opens ("(supra note 6 at 679)").
        let opened = citation.style.is_some() || own.text.get(..short_forms::supra_position(&own.text).unwrap_or(0))
            .is_some_and(|before| before.chars().any(|c| c.is_alphanumeric() || c == '('));
        if opened { return &own.text; }
        let at = positions.iter().position(|&(_, other)| other == position).expect("the part's citation");
        let start = at.checked_sub(1).map_or(part.start, |before| self.citations[positions[before].1].full_span.end).min(own.start);
        self.text.and_then(|text| text.get(start..own.end)).unwrap_or(&own.text)
    }

    /// A supra of a part read from its clause ([`Self::supra_clause`]), or the part's text where the part's supra is no
    /// citation, against the works the notes before named.
    fn part_supra(&self, part: &'a SourcePart, positions: &[(usize, usize)], registry: &[ReferenceSource], sequence: u32,
        position: Option<usize>) -> Found {
        let text = position.map_or(part.text.as_str(), |position| self.supra_clause(part, positions, position));
        self.resolve_supra_text(text, registry, Some(sequence), position)

    }

    /// Whether the citation is the subsequent history of a citation earlier in its note.
    fn is_history(&self, note: usize, before: usize, index: usize) -> bool {
        self.citations.iter().enumerate().any(|(position, other)| self.note_of[position] == Some(note)
            && other.span.start < before && other.history.iter().any(|item| item.target == Some(index)))
    }

    /// Whether a part names a source: a citation, a recognized kind of work, a grammar anchor, a pinpoint
    /// ("…, Definitive Proxy Statement (Schedule 14A), at 67"), a web address, a short form of its own or the
    /// year of a work ("Ronald Dworkin, Taking Rights Seriously
    /// (London, Duckworth, 1977)"). A part of plain prose ("This is especially true in the northern
    /// regions.") does none of these.
    fn is_source(&self, part: &SourcePart, positions: &[(usize, usize)], fields: &crate::source::SourceFields) -> bool {
        positions.iter().any(|&(_, position)| self.citations[position].form != Form::Unknown)
            || fields.kind != "other" || !fields.short_form.is_empty() || !part.anchors.is_empty()
            || !fields.page_pinpoints.is_empty() || !fields.pinpoint_fragments.is_empty()
            || (!fields.link_candidate.is_empty() && fields.link_candidate != "other")
            || short_forms::names_year(&part.text)
    }

    /// Whether a part starts inside parentheses an earlier part of its note opened.
    fn inside_parentheses(&self, note: usize, start: usize) -> bool {
        let range = &self.notes.expect("owned note")[note];
        let depth = self.source_parts.iter().filter(|part| range.start <= part.start && part.end <= start)
            .flat_map(|part| part.text.chars()).fold(0i32, |depth, c| match c {
                '(' => depth + 1, ')' => (depth - 1).max(0), _ => depth });
        depth > 0
    }

    /// A supra read from `text` against the works `registry` holds. `at`: the reference's position among the
    /// citations, whose pinpoints the locators read and whose place bounds the decisions a party name can name.
    fn resolve_supra_text(&self, text: &str, registry: &[ReferenceSource], sequence: Option<u32>, at: Option<usize>) -> Found {
        // Note identifiers need not be globally unique: a host may have
        // restarted numbering, so a numbered reference can only consult the
        // matching numbering sequence, including the inferred fallbacks.
        let notes = short_forms::written_notes(text);
        let written = notes.first().copied();
        let linking = self.linking;
        // A short name written exactly as one earlier citation's short form names it, whatever
        // note number is written with it.
        let named = || {
            let hint = short_forms::reading_hints(text).into_iter().next().unwrap_or_default();
            match short_forms::resolve_name(&hint, registry) {
                (Some(target), "exact_sf" | "token_sf" | "bracket_definition") => Some(target),
                _ => None,
            }
        };
        let pins = at.map(|position| self.citations[position].pinpoints.clone()).unwrap_or_default();
        // A work is refused only where its part is its citation; where several fit, the likelier is chosen.
        let fits = |entry: &ReferenceSource| entry.target.is_none_or(|target|
            entry.part.is_some_and(|part| !self.citation_part(part)) || self.locator_fits(&pins, &target, true));
        let prefers = |entry: &ReferenceSource| entry.target.is_none_or(|target| self.locator_fits(&pins, &target, false));
        let fits: Option<&dyn Fn(&ReferenceSource) -> bool> = (linking.locators && !pins.is_empty()).then_some(&fits);
        let prefers: Option<&dyn Fn(&ReferenceSource) -> bool> = (linking.locators && !pins.is_empty()).then_some(&prefers);
        if let (Some(number), Some(notes)) = (written, self.notes) {
            let carrying = notes.iter().filter(|note| u64::from(note.number) == number
                && sequence.is_none_or(|sequence| note.sequence == sequence)).count();
            if carrying == 0 { if let Some(target) = named() { return (Some(target), "named_short_form", written); } }
            if carrying != 1 { return (None, if carrying == 0 { "note_out_of_range" } else { "ambiguous_note" }, written); }
        }
        let scoped = registry.iter().filter(|entry|
            written.is_none() || sequence.is_none_or(|sequence| entry.sequence.is_none_or(|owner| owner == sequence)))
            .collect::<Vec<_>>();
        let matching = short_forms::Matching { matching: linking.name_matching, descriptive: linking.descriptive_names,
            document: registry, short_forms: linking.short_forms, fits, prefers,
            body: at.filter(|_| linking.body_names).and_then(|position| self.body_clause(position)),
            best_fit: linking.note_best_fit };
        // A name found past the note the supra writes is taken only from the note its document's drift points to
        // ("Legal Profession Act, supra note 5" for the Act in note 6, where its supras run one short): `None` where
        // the target is the written note's or the rule is off, else whether the drift confirms it.
        let drift_check = |target: Target| -> Option<bool> {
            let written = written.filter(|_| linking.confirmed_drift)?;
            if scoped.iter().any(|entry| entry.in_note(written) && entry.target == Some(target)) { return None; }
            let drifted = self.drift.zip(i64::try_from(written).ok()).map(|(drift, written)| written + drift);
            Some(drifted.is_some_and(|note| scoped.iter().any(|entry|
                entry.note.is_some_and(|own| i64::from(own) == note) && entry.target == Some(target))))
        };
        let (strict, reason) = short_forms::resolve_supra(text, written, &scoped, sequence, &matching);
        if let Some(target) = strict {
            return match drift_check(target) {
                Some(true) => (Some(target), "note_drift", written),
                Some(false) => (None, "unconfirmed_note_drift", written),
                None => (Some(target), reason, written),
            };
        }
        // eyecite's antecedent rule: the one earlier decision a party of which is the supra's name.
        if linking.party_names && reason != "locator_conflict" {
            if let Some(authority) = self.party_named(text, at) { return (Some(Target::Authority(authority)), "party_name", written); }
        }
        // A note that holds no authority leaves the name to say which one is meant. A note that
        // cites another work than the name is a conflict, and stays unresolved, unless the document
        // renumbered its notes: several supras name works their numbered notes do not cite.
        if reason == "note_without_authority" || reason == "note_name_conflict" && self.renumbered {
            if let Some(target) = named() {
                return match drift_check(target) {
                    Some(false) => (None, "unconfirmed_note_drift", written),
                    _ => (Some(target), "named_short_form", written),
                };
            }
        }
        if linking.inferred_short_forms {
            if let Some((target, reason)) = short_forms::inferred_fallback(text, &notes, &scoped) {
                return (Some(target), reason, written);
            }
        }
        (None, reason, written)
    }

    /// Whether a reference with these pinpoints can be in the work ([`crate::Linking::locators`]): any citation
    /// of a decision's parallel group may hold its pinpoint. `strict` reads only what cannot be otherwise (a
    /// section of a decision, a page outside a report's or article's pages, a paragraph past a decision's last),
    /// for refusing a link; otherwise it also reads what writers' habits make likely (a paragraph is no article's,
    /// a page no statute's nor a decision's cited only by its neutral citation), for choosing among candidates.
    fn locator_fits(&self, pins: &[crate::Pinpoint], target: &Target, strict: bool) -> bool {
        let Some(pin) = pins.first() else { return true; };
        match target {
            Target::Authority(authority) => {
                self.authority_members.get(authority).is_none_or(|group|
                    group.iter().any(|&position| self.citation_fits(pin, &self.citations[position], strict)))
            }
            Target::Source(index) => {
                if strict { return true; }
                let kind = self.source_parts[*index].fields.kind.as_str();
                use crate::PinpointKind as K;
                match pin.kind {
                    K::Section | K::Subsection | K::Article | K::Schedule | K::Clause | K::Rule => !matches!(kind, "case" | "journal"),
                    K::Paragraph => kind != "journal",
                    _ => true,
                }
            }
        }
    }

    /// Whether one citation of a work can hold the pinpoint ([`Resolver::locator_fits`]).
    fn citation_fits(&self, pin: &crate::Pinpoint, citation: &Citation, strict: bool) -> bool {
        use crate::{Authority as A, Format as F, PinpointKind as K};
        let number = pin.first.parse::<u64>().ok();
        let case = citation.authority == A::Case;
        let article = citation.authority == A::Journal;
        match pin.kind {
            // A section of a statute or regulation whose numbered sections are known lies within them ("s 719" is no
            // section of a forty-section Act). An annual statute's chapter can enact other Acts numbered by their own
            // sections ("Canadian Energy Regulator Act, SC 2019, c 28, s 10"), so its range rules out nothing.
            K::Section | K::Subsection => !case && (strict || !article) && {
                const ANNUAL: &[&str] = &["sc", "sa", "sbc", "sm", "snb", "snl", "sns", "so", "spei", "sq", "ss", "snwt",
                    "snu", "sy", "lc", "lq", "lo", "lnb", "lm", "lnwt", "ltn-o"];
                let number = pin.first.split(|c: char| !c.is_ascii_digit()).next().and_then(|digits| digits.parse::<u64>().ok());
                let sections = number.and_then(|_| self.extent(citation)).filter(|extent| extent.key.split(':').nth(3)
                    .is_some_and(|series| !ANNUAL.contains(&series))).and_then(|extent| extent.sections);
                match (number, sections) {
                    (Some(number), Some([low, high])) => low <= number && number <= high,
                    _ => true,
                }
            },
            K::Article | K::Schedule | K::Clause | K::Rule => !case && (strict || !article),
            K::Paragraph => {
                if article && !strict { return false; }
                match (number, self.extent(citation).and_then(|extent| extent.paragraphs)) {
                    (Some(paragraph), Some(last)) => paragraph <= last,
                    _ => true,
                }
            }
            K::Page => {
                if !strict && citation.authority.is_legislation() { return false; }
                if !strict && case && matches!(citation.format, Some(F::Neutral | F::CanLii)) { return false; }
                let first = citation.fields.page.as_deref().and_then(|page| page.parse::<u64>().ok());
                match (number, first) {
                    (Some(page), Some(first)) if citation.format == Some(F::Reporter) || article => {
                        let extent = self.extent(citation);
                        if page < first {
                            // A citation pinpointing below its own "first page" ("Working Papers, Paper 234 at 1")
                            // gives no first page. Below a report's first page a number is the decision's paragraph
                            // where it has that many ("CCH, supra note 143 at 28"); where its paragraphs are
                            // unknown only the likelier work is preferred.
                            let unpaged = citation.pinpoints.iter().any(|own| own.kind == K::Page
                                && own.first.parse::<u64>().is_ok_and(|own| own < first));
                            let paragraphs = extent.as_ref().and_then(|extent| extent.paragraphs);
                            return unpaged || case && paragraphs.map_or(strict, |last| page <= last);
                        }
                        // A report whose extent is unknown is taken to run no more than LONGEST_REPORT pages.
                        extent.and_then(|extent| extent.last_page)
                            .map_or(!case || page <= first + LONGEST_REPORT, |last| page <= last)
                    }
                    _ => true,
                }
            }
            K::Footnote => true,
        }
    }

    /// Whether a note part is its citations and little else: the only part whose citation can be taken for its
    /// work when refusing a link ("McCarthy Tétrault, … SBC 2003, c 53" names more than the statute).
    fn citation_part(&self, part: usize) -> bool {
        let part = &self.source_parts[part];
        let letters = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).count();
        let mut cited = 0;
        for citation in self.citations.iter().filter(|citation| citation.form == Form::Full
            && part.start <= citation.full_span.start && citation.full_span.end <= part.end) {
            cited += letters(&citation.full_span.text);
        }
        let total = letters(&part.text);
        cited > 0 && total.saturating_sub(cited) <= 20.max(total / 4)
    }

    /// What the host knows of a citation's work, by its key: the request's ([`crate::Options::extents`]), else what
    /// the host registered (`registerExtents`). A page is the report's as written ("69 C.R. (3d) 97 at 105" runs in
    /// the C.R., not in "[1989] 1 SCR 1296", whose key it shares), so its last page is read by the citation's own key;
    /// a paragraph is the decision's, read by either.
    fn extent(&self, citation: &Citation) -> Option<crate::Extent> {
        let find = |key: &str| self.extents.iter().find(|extent| extent.key == key).cloned()
            .or_else(|| crate::extents::registered(key));
        let own = crate::key::key_in(citation, crate::registry::registry());
        let written = own.as_deref().and_then(find);
        let identity = citation.key.as_deref().filter(|key| own.as_deref() != Some(*key)).and_then(find);
        match (written, identity) {
            (Some(written), identity) => Some(crate::Extent {
                paragraphs: written.paragraphs.or(identity.and_then(|identity| identity.paragraphs)), ..written }),
            (None, identity) => identity.map(|identity| crate::Extent { last_page: None, ..identity }),
        }
    }

    /// The work a bare locator refers to, only where the evidence is one work its
    /// locator fits: the work it names; else the work an implied ibid continues ([`crate::Linking::implied_ibid`]) and
    /// the one the text before its note's marker names ([`crate::Linking::body_names`]), where they do not disagree.
    /// A section or article is only a statute's, within the sections it is known to number.
    fn bare_locator_target(&self, position: usize, history: &History) -> (Option<Target>, &'static str) {
        let citation = &self.citations[position];
        let statute = |target: &Target| match target {
            Target::Authority(index) => self.citations.iter().find(|other| other.index == *index)
                .is_some_and(|other| other.authority.is_legislation()) && self.locator_fits(&citation.pinpoints, target, true),
            Target::Source(_) => false,
        };
        let unique = |targets: std::collections::HashSet<Target>| (targets.len() == 1).then(|| targets.into_iter().next()).flatten();
        if let Some(name) = citation.short_name.as_deref() {
            let target = short_forms::resolve_named(name, &history.records).filter(|target| statute(target));
            let reason = if target.is_some() { "bare_locator_named" } else { "bare_locator_unmatched" };
            return (target, reason);
        }
        // An implied ibid: the work the note cites just before it, or, where it opens its note, the one work the note
        // before ends on.
        let implied = self.linking.implied_ibid.then(|| {
            let start = citation.span.start;
            let before = (0..self.citations.len()).filter(|&other| other != position && self.done[other]
                && self.note_of[other].is_some() && self.note_of[other] == self.note_of[position]
                && !is_bare_locator(&self.citations[other]) && self.citations[other].span.end <= start)
                .max_by_key(|&other| self.citations[other].span.start);
            match before {
                Some(other) => self.resolved[other],
                None => history.previous_note_sources.iter().rev().find_map(|&target| target),
            }
        }).flatten().filter(|target| statute(target));
        // The work the text before the note's marker names.
        let named = self.linking.body_names.then(|| self.body_clause(position)).flatten().and_then(|clause| {
            unique(history.records.iter().filter(|record| record.short_form.iter().chain(&record.names)
                .map(|name| name.split(',').next().unwrap_or("").trim())
                .filter(|name| name.chars().filter(|c| c.is_alphabetic()).count() >= 4)
                .any(|name| has_words(clause, name)))
                .filter_map(|record| record.target).filter(|target| statute(target)).collect())
        });
        match (implied, named) {
            (Some(implied), Some(named)) if implied != named => (None, "bare_locator_conflict"),
            (Some(implied), _) => (Some(implied), "implied_ibid"),
            (None, Some(named)) => (Some(named), "bare_locator_body"),
            (None, None) => match self.principal_statute(position).filter(|_| self.linking.principal_statute && self.stands_alone(position)) {
                Some(target) if statute(&target) => (Some(target), "principal_statute"),
                _ => (None, "bare_locator_unresolved"),
            },
        }
    }

    /// Whether a locator stands alone in its clause, no name written before it ("s. 503", "See section 469"), unlike
    /// one whose work its words name though the finder read none ("Competition Act at s. 52", "Ibid, c 37, s 37(1)").
    fn stands_alone(&self, position: usize) -> bool {
        let Some(text) = self.text else { return false };
        let start = self.citations[position].span.start;
        let mut floor = start.saturating_sub(120);
        while !text.is_char_boundary(floor) { floor += 1; }
        let Some(before) = text.get(floor..start) else { return false };
        let clause = before.rsplit(['.', ';', ':', '(', ')', '\n']).next().unwrap_or("");
        clause.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).all(|word|
            matches!(word.to_lowercase().as_str(), "see" | "also" | "cf" | "and" | "or" | "under" | "at" | "in" | "of" | "to")
                || !word.chars().next().is_some_and(char::is_uppercase) && word.to_lowercase() != "ibid")
    }

    /// The statute a document cites far more than any other before a reference ([`crate::Linking::principal_statute`]):
    /// cited at least three times, and at least twice as often as the next.
    fn principal_statute(&self, position: usize) -> Option<Target> {
        let legislation = self.citations.iter().filter(|citation| citation.authority.is_legislation())
            .map(|citation| citation.index).collect::<std::collections::HashSet<_>>();
        let mut counts = HashMap::<Target, usize>::new();
        for other in (0..self.citations.len()).filter(|&other| self.done[other] && other != position
            && !is_bare_locator(&self.citations[other]) && self.citations[other].span.start < self.citations[position].span.start) {
            let Some(target @ Target::Authority(index)) = self.resolved[other] else { continue };
            if legislation.contains(&index) { *counts.entry(target).or_default() += 1; }
        }
        let mut ranked = counts.into_iter().collect::<Vec<_>>();
        ranked.sort_by(|left, right| right.1.cmp(&left.1));
        match ranked.as_slice() {
            [(target, count), rest @ ..] if *count >= 3 && rest.first().is_none_or(|(_, next)| *count >= 2 * next) => Some(*target),
            _ => None,
        }
    }

    /// The clause of the text a reference's note hangs from: its words before the note's marker, back to the
    /// sentence's start and never past the marker before it.
    fn body_clause(&self, at: usize) -> Option<&'a str> {
        let (text, notes) = (self.text?, self.notes?);
        let anchor = notes[self.note_of[at]?].anchor?;
        if anchor > text.len() || !text.is_char_boundary(anchor) { return None; }
        let mut floor = anchor.saturating_sub(400);
        while !text.is_char_boundary(floor) { floor += 1; }
        let floor = notes.iter().filter_map(|note| note.anchor).filter(|&other| other < anchor).max().map_or(floor, |other| other.max(floor));
        Some(&text[crate::find::styled_floor(text, floor, anchor)..anchor])
    }

    /// eyecite's antecedent rule for a supra its notes leave open: the one earlier decision a party of which is
    /// its name, word for word.
    fn party_named(&self, text: &str, at: Option<usize>) -> Option<usize> {
        let hint = short_forms::reading_hints(text).into_iter().next().unwrap_or_else(|| short_forms::supra_hint(text, true));
        let wanted = words(&hint);
        if wanted.is_empty() || is_crown(&wanted) { return None; }
        let before = at.map_or(usize::MAX, |position| self.citations[position].span.start);
        let mut found = Vec::new();
        for (position, citation) in self.citations.iter().enumerate() {
            if citation.form != Form::Full || citation.authority != crate::Authority::Case || citation.span.start >= before
                || !self.done[position] { continue; }
            let parties = citation.parties.as_ref();
            let named = [parties.and_then(|parties| parties.plaintiff.as_deref()), parties.and_then(|parties| parties.defendant.as_deref())]
                .into_iter().flatten().any(|party| contains_words(&words(party), &wanted));
            if named && !found.contains(&self.full_authority[position]) { found.push(self.full_authority[position]); }
        }
        match found.as_slice() { [authority] => Some(*authority), _ => None }
    }

    /// Resolve one citation, by `found` where its part read it, and record it where `record_full` asks: a full
    /// citation is a work a later reference can name.
    fn process_citation(&mut self, position: usize, history: &mut History, previous: &mut Option<usize>,
        output: &mut Vec<Resolution>, found: Option<Found>, record_full: bool) {
        let citation = &self.citations[position];
        let range = self.note_of[position].and_then(|index| self.notes.map(|notes| &notes[index]));
        if citation.form == Form::Full {
            self.resolved[position] = (!citation.is_ambiguous() && !cites_record(citation))
                .then_some(Target::Authority(self.full_authority[position]));
            self.done[position] = true;
            if record_full {
                history.records.push(self.source_record(range, citation.full_span.text.clone(), self.resolved[position],
                    citation.explicit_short_name.clone().or_else(|| citation.short_name.clone())
                        .or_else(|| citation.style.as_ref().map(|style| style.text.clone())), None, inference_kind(citation)));
            }
            *previous = Some(position);
            return;
        }
        let written = if citation.full_span.text.is_empty() { &citation.span.text } else { &citation.full_span.text };
        let (mut target, mut reason, note) = match found {
            Some(found) => found,
            None => match citation.form {
                Form::Ibid => {
                    let (target, reason) = self.previous_citation(position, *previous);
                    (target, reason, None)
                }
                // A supra in a text without notes numbers none: its name names its work.
                Form::Supra if self.notes.is_none() => {
                    let (authority, reason) = self.by_name(position, reference_name(citation), &history.records);
                    (authority.map(Target::Authority), reason, None)
                }
                Form::Supra => self.resolve_supra_text(written, &history.records, range.map(|note| note.sequence), Some(position)),
                // A work's own short form written after it: the work that defines it, whatever kind of work.
                Form::Reference if citation.reasons.iter().any(|reason| reason.starts_with("short_form_")) => {
                    let target = citation.short_name.as_deref()
                        .and_then(|name| short_forms::resolve_named(name, &history.records))
                        .filter(|target| !self.linking.locators || self.locator_fits(&citation.pinpoints, target, true));
                    (target, if target.is_some() { "short_form" } else { "short_form_unmatched" }, None)
                }
                Form::Reference if is_bare_locator(citation) => {
                    let (target, reason) = self.bare_locator_target(position, history);
                    (target, reason, None)
                }
                Form::Reference => {
                    let (authority, reason) = self.by_name(position, reference_name(citation), &history.records);
                    (authority.map(Target::Authority), reason, None)
                }
                Form::Short => {
                    let (authority, reason) = self.short(position, &history.records);
                    (authority.map(Target::Authority), reason, None)
                }
                Form::Unknown => (None, "unknown_form", None),
                Form::Full => unreachable!(),
            },
        };
        if target.is_some_and(|target| citation.is_ambiguous() || match target {
            Target::Authority(index) => self.citations.iter()
                .any(|candidate| candidate.index == index && candidate.is_ambiguous()),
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
        // An ibid never continues a bare locator: it continues the work the locator's own note cites.
        if !is_bare_locator(citation) { *previous = Some(position); }
        let source_part = target.and_then(|target| self.source_origins.get(&target).copied());
        let url = target.and_then(|target| self.source_urls.get(&target))
            .map(|url| short_forms::reanchor_reference(url, &citation.full_span.text));
        let antecedent = match target {
            Some(Target::Authority(index)) => Some(index),
            _ => None,
        };
        // The part the reference names: of the note a supra numbers (the one its reading wrote, else its own text's), the
        // latest part naming the work, else the latest part naming it anywhere.
        let target_part = target.filter(|_| !self.source_parts.is_empty()).and_then(|target| {
            let note = note.or_else(|| (citation.form == Form::Supra).then(|| short_forms::written_notes(written).first().copied()).flatten());
            let naming = || history.records.iter().rev().filter(|record| record.target == Some(target) && record.part.is_some());
            naming().find(|record| note.is_some_and(|number| record.in_note(number))).or_else(|| naming().next())
                .and_then(|record| record.part)
        });
        output.push(Resolution { index: citation.index, antecedent, url, source_part, target_part, reason });
        if record_full {
            history.records.push(self.source_record(range, citation.full_span.text.clone(), target,
                citation.short_name.clone(), None, inference_kind(citation)));
        }
    }

    /// The decision of the target's chain of history (the decision and its subsequent history) whose court a reference
    /// names in parentheses: after "2023 SCC 14, rev'g 2021 BCCA 222 [Hansman]", "Hansman at para 13 (BCCA)" is the
    /// Court of Appeal's and a later "Ibid at para 3 (SCC)" the Supreme Court's again.
    fn history_named(&self, target: &Target, text: &str) -> Option<Target> {
        let Target::Authority(authority) = target else { return None };
        let position_of = |index: usize| self.citations.iter().position(|citation| citation.index == index);
        let histories = |position: usize| self.citations[position].history.iter()
            .filter_map(|item| item.target).filter_map(position_of).collect::<Vec<_>>();
        let own = (0..self.citations.len()).filter(|&position| self.full_authority[position] == *authority).collect::<Vec<_>>();
        let heads = (0..self.citations.len())
            .filter(|&position| histories(position).iter().any(|other| own.contains(other))).collect::<Vec<_>>();
        let chain = own.iter().chain(&heads).flat_map(|&position| std::iter::once(position).chain(histories(position)));
        let named = |citation: &Citation| citation.court.iter()
            .flat_map(|court| [court.id.to_uppercase(), court.text.clone()])
            .any(|court| !court.is_empty() && text.contains(&format!("({court})")));
        let mut found = chain.filter(|&position| named(&self.citations[position]))
            .map(|position| self.full_authority[position]).collect::<Vec<_>>();
        found.sort_unstable();
        found.dedup();
        match found.as_slice() { [one] if one != authority => Some(Target::Authority(*one)), _ => None }
    }

    fn previous_citation(&self, position: usize, previous: Option<usize>) -> (Option<Target>, &'static str) {
        let Some(previous) = previous else { return (None, "ibid_no_previous"); };
        let Some(link) = self.resolved[previous].clone() else { return (None, "ibid_after_unresolved"); };
        let target = match &link {
            Target::Authority(index) => self.citations.iter().find(|citation| citation.index == *index),
            Target::Source(_) => None,
        };
        let citation = &self.citations[position];
        let pin = citation.fields.source_case_name.as_ref()
            .filter(|source| source.full_span_end.is_some()).map(|source| source.pin_cite.as_ref())
            .unwrap_or_else(|| citation.fields.pin_cite.as_ref()
                .or_else(|| citation.pinpoints.first().map(|pin| &pin.span)));
        if target.is_some_and(|target| is_us(target) && invalid_id_pin(
            target.authority == crate::Authority::Case && target.format == Some(crate::Format::Reporter),
            target.fields.page.as_deref(), pin.map(|pin| pin.text.as_str()),
        )) {
            return (None, "ibid_invalid_pinpoint");
        }
        (Some(link), "ibid_previous")
    }

    fn by_name(&self, position: usize, hint: Option<String>, registry: &[ReferenceSource]) -> (Option<usize>, &'static str) {
        if self.citations[position].form == Form::Reference && self.citations[position].fields.source_case_name.is_some() {
            // Feed the same exact metadata-value matching used by the facade.
            // Resource tokens include ambiguous candidates; the shared resolver
            // keeps them in the pool and vetoes an uncertain identity.
            // The one earlier full citation a party name of the reference is among the metadata of; an ambiguous
            // citation of that authority vetoes it.
            let reference = &self.citations[position];
            let parties = reference.parties.as_ref();
            let values = [parties.and_then(|p| p.plaintiff.as_deref()), parties.and_then(|p| p.defendant.as_deref())]
                .into_iter().flatten().filter(|value| !value.is_empty()).collect::<Vec<_>>();
            let named = self.earlier_full(position).filter(|&(_, other)| {
                let citation = &self.citations[other];
                let (fields, parties) = (&citation.fields, citation.parties.as_ref());
                let source = fields.source_case_name.as_ref();
                let written = source.filter(|name| name.full_span_end.is_some());
                let metadata = [parties.and_then(|p| p.plaintiff.as_deref()), parties.and_then(|p| p.defendant.as_deref()),
                    source.and_then(|name| name.antecedent_guess.as_deref()),
                    written.map_or(fields.pin_cite.as_ref(), |name| name.pin_cite.as_ref()).map(|pin| pin.text.as_str()),
                    fields.year.as_deref(), fields.month.as_deref(), fields.day.as_deref(),
                    fields.extra.as_deref(), fields.publisher.as_deref(),
                    citation.court.as_ref().map(|court| court.id.as_str()),
                    written.map(|name| name.parenthetical.as_deref()).unwrap_or_else(||
                        citation.parentheticals.iter().find(|part| part.kind == crate::ParentheticalKind::Explanatory)
                            .map(|part| part.content.as_str()))];
                values.iter().any(|value| metadata.contains(&Some(*value)))
            }).map(|(authority, _)| Some(authority)).collect::<Vec<_>>();
            let matched = !named.is_empty();
            let authority = unique_resource(named).filter(|&authority| !reference.is_ambiguous()
                && !self.earlier_full(position).any(|(other, at)| other == authority && self.citations[at].is_ambiguous()));
            return (authority, if authority.is_some() { "name_only" } else if matched { "ambiguous_name" } else { "no_match" });
        }
        let Some(hint) = hint else {
            return (None, "no_hint");
        };
        let candidates = self.earlier_full(position).collect::<Vec<_>>();
        self.name_in_registry(&hint, registry, &candidates, true)
    }

    /// `(authority, position)` of every full citation read before `position`
    /// that a reference can name: a record document's citation is not one.
    fn earlier_full(&self, position: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
        (0..self.citations.len())
            .filter(move |&other| other != position && self.done[other] && self.citations[other].form == Form::Full
                && !cites_record(&self.citations[other]))
            .map(|other| (self.full_authority[other], other))
    }

    /// The registry owns name tiers; the case-name word comparison only
    /// handles actual case-name references after a genuine registry no-match.
    fn name_in_registry(&self, hint: &str, registry: &[ReferenceSource],
        candidates: &[(usize, usize)], case_name_reference: bool) -> (Option<usize>, &'static str) {
        let allowed = candidates.iter().map(|(authority, _)| *authority).collect::<std::collections::HashSet<_>>();
        let pool = registry.iter().filter(|entry| match entry.target {
            Some(Target::Authority(authority)) => allowed.contains(&authority),
            _ => true,
        }).collect::<Vec<_>>();
        // A reference written word for word as one earlier citation's own name or bracketed short
        // form ("U.S. Steel S.C." for "… 2015 ONSC 5103 [U.S. Steel S.C.]") names it, though
        // another citation shares some of its words ("U.S. Steel Canada Inc. (Re)").
        if case_name_reference {
            let hint_words = words(hint);
            let mut exact = candidates.iter().filter(|(_, other)| self.name_words(*other).iter()
                .any(|name| *name == hint_words)).map(|(authority, _)| *authority).collect::<Vec<_>>();
            exact.dedup();
            if !hint_words.is_empty() && !is_crown(&hint_words) {
                if let [authority] = exact.as_slice() { return (Some(*authority), "name_only"); }
            }
        }
        let (resource, reason) = short_forms::resolve_name(hint, &pool);
        if let Some(Target::Authority(authority)) = resource { return (Some(authority), "name_only"); }
        if reason != "abstain_no_match" || !case_name_reference {
            return (None, if reason.starts_with("abstain_ambiguous") { "ambiguous_name" } else { "no_match" });
        }
        let hint_words = words(hint);
        if !hint_words.is_empty() && !is_crown(&hint_words) {
            let mut exact = Vec::new();
            let mut loose = Vec::new();
            for &(authority, other) in candidates {
                let names = self.name_words(other);
                if names.iter().any(|name| *name == hint_words) && !exact.contains(&authority) {
                    exact.push(authority);
                }
                if names.iter().any(|name| contains_words(name, &hint_words))
                    && !loose.contains(&authority) {
                    loose.push(authority);
                }
            }
            let matches = if exact.len() == 1 { exact } else { loose };
            if let [authority] = matches.as_slice() { return (Some(*authority), "name_only"); }
            if matches.len() > 1 { return (None, "ambiguous_name"); }
        }
        // An acronym names the one enactment the document cites in full whose title's words it
        // spells ("CCAA" for the Companies' Creditors Arrangement Act). A brief may give that
        // title only in its heading, in capitals, or in its list of authorities at its end.
        if hint.len() >= 2 && hint.len() <= 8 && hint.chars().all(|character| character.is_ascii_uppercase()) {
            let mut spelled = Vec::new();
            for (other, citation) in self.citations.iter().enumerate() {
                let authority = self.full_authority[other];
                if citation.form != Form::Full || !citation.authority.is_legislation()
                    || spelled.contains(&authority) { continue; }
                if citation.style.as_ref().is_some_and(|style| acronym_of(&style.text) == hint) {
                    spelled.push(authority);
                }
            }
            if let [authority] = spelled.as_slice() { return (Some(*authority), "acronym"); }
        }
        (None, "no_match")
    }

    /// The record of a work a later reference can name: a part of `note`, or a citation; `kind` is the kind of work
    /// its short forms are inferred for ([`crate::Linking::inferred_short_forms`]).
    fn source_record(&self, note: Option<&NoteRange>, verbatim: String, target: Option<Target>,
        short_form: Option<String>, part: Option<usize>, kind: &str) -> ReferenceSource {
        let names = match target {
            // A decision a note cites without its style of cause is also known by the one the text gives before the
            // note's marker ("… decision in Quebec (Attorney General) v Senneville¹").
            Some(Target::Authority(index)) => self.citations.iter().position(|citation| citation.index == index)
                .map(|position| self.names(position).iter().cloned()
                    .chain(self.citations[position].fields.anchor_title.as_ref().map(|title| title.text.clone())).collect())
                .unwrap_or_default(),
            Some(Target::Source(index)) => {
                let part = &self.source_parts[index];
                std::iter::once(part.text.clone()).chain(self.citations.iter()
                    .filter(|citation| self.linking.body_citation_names && part.start <= citation.span.start
                        && citation.span.end <= part.end)
                    .flat_map(|citation| [&citation.fields.anchor_title, &citation.fields.anchor_mention])
                    .flatten().map(|name| name.text.clone())).collect()
            }
            None => Vec::new(),
        };
        let inferred = if self.linking.inferred_short_forms && target.is_some() {
            short_forms::infer(&verbatim, kind).into_iter().map(|form| form.value).collect()
        } else { Vec::new() };
        ReferenceSource { note: note.map(|note| note.number), sequence: note.map(|note| note.sequence), verbatim, target,
            names, short_form, inferred, part }
    }

    fn short(&self, position: usize, registry: &[ReferenceSource]) -> (Option<usize>, &'static str) {
        let citation = &self.citations[position];
        let reporters = reporter_readings(citation);
        let Some(volume) = citation.fields.volume.as_deref().map(normal_number) else {
            return (None, "short_no_match");
        };
        let pin = citation.fields.page.as_deref()
            .or_else(|| citation.pinpoints.first().map(|pinpoint| pinpoint.first.as_str()))
            .and_then(decimal);
        let mut candidates = Vec::new();
        for (authority, other) in self.earlier_full(position) {
            let candidate = &self.citations[other];
            if candidate.authority != crate::Authority::Case
                || !reporter_readings(candidate).iter().any(|(id, surface)| reporters.iter().any(|(wanted_id, wanted)| {
                    surface == wanted && (id.is_none() || wanted_id.is_none() || id == wanted_id)
                }))
                || candidate.fields.volume.as_deref().map(normal_number).as_deref() != Some(volume.as_str())
            {
                continue;
            }
            if let (Some(pin), Some(page)) = (&pin, candidate.fields.page.as_deref().and_then(decimal)) {
                if page > *pin { continue; }
            }
            candidates.push((authority, other));
        }
        if let Some(authority) = unique_resource(candidates.iter().map(|&(authority, _)| Some(authority))) {
            return (Some(authority), "short_reporter");
        }
        if candidates.is_empty() { return (None, "short_no_match"); }
        let Some(hint) = reference_name(citation) else { return (None, "short_ambiguous"); };
        if is_us(citation) {
            let hint = strip_antecedent_punctuation(&hint);
            let authority = unique_resource(candidates.iter().filter(|&&(_, other)| {
                let candidate = &self.citations[other];
                let parties = candidate.parties.as_ref();
                let (plaintiff, defendant) = (parties.and_then(|p| p.plaintiff.as_deref()), parties.and_then(|p| p.defendant.as_deref()));
                antecedent_matches(&hint, plaintiff, defendant)
            }).map(|&(authority, _)| Some(authority)));
            return (authority, if authority.is_some() { "short_name" } else { "short_ambiguous" });
        }
        let (authority, _) = self.name_in_registry(&hint, registry, &candidates, false);
        (authority, if authority.is_some() { "short_name" } else { "short_ambiguous" })
    }
}

/// A citation of a document of the proceeding's record, not of its decision.
fn cites_record(citation: &Citation) -> bool {
    citation.parentheticals.iter().any(|part| part.kind == crate::ParentheticalKind::Record)
}

fn is_us(citation: &Citation) -> bool {
    citation.jurisdiction.as_deref().is_some_and(|jurisdiction| jurisdiction == "us" || jurisdiction.starts_with("us-"))
}

fn authority_of_full(citation: &Citation) -> usize {
    citation.parallel_group.unwrap_or(citation.index)
}

/// Keep unresolved reporter alternatives in the candidate pool. Removing one
/// here could make a different authority appear uniquely resolvable.
fn reporter_readings(citation: &Citation) -> Vec<(Option<&str>, String)> {
    let readings = citation.interpretations.iter().filter(|reading| reading.kind == "reporter").collect::<Vec<_>>();
    let selected = readings.iter().any(|reading| reading.selected);
    if !readings.is_empty() {
        return readings.into_iter().filter(|reading| !selected || reading.selected)
            .map(|reading| (Some(reading.id.as_str()), fold(&reading.canonical))).collect();
    }
    let fields = &citation.fields;
    fields.reporter_canonical.as_deref().or(fields.reporter.as_deref()).into_iter()
        .map(|surface| (fields.reporter_id.as_deref(), fold(surface))).collect()
}

fn normal_number(value: &str) -> String {
    match crate::text::plain_number(value.trim()) { "" => "0".into(), plain => plain.to_lowercase() }
}

// Established structure-parser name matching: preserve word boundaries while
// folding accents, case and common case-name connectors.
fn words(value: &str) -> Vec<String> {
    let folded = crate::text::folded_words(value);
    let mut output = folded.split_whitespace().map(|word| match word {
        "c" | "vs" | "versus" => "v".to_owned(),
        other => other.to_owned(),
    }).collect::<Vec<_>>();
    if output.first().is_some_and(|word| word == "the") { output.remove(0); }
    output
}

/// The initials of a title's words, without its articles and conjunctions ("Bankruptcy and
/// Insolvency Act" spells BIA, "Companies' Creditors Arrangement Act" CCAA).
fn acronym_of(title: &str) -> String {
    // Words in parentheses ("Income Tax Act (Canada)") are no part of it.
    let mut depth = 0usize;
    let title = title.chars().filter(|&character| {
        match character { '(' => depth += 1, ')' => { depth = depth.saturating_sub(1); return false; } _ => {} }
        depth == 0
    }).collect::<String>();
    title.split(|character: char| character.is_whitespace() || character == '-')
        .map(|word| word.trim_matches(|character: char| !character.is_alphanumeric()))
        .filter(|word| !word.is_empty() && !matches!(word.to_lowercase().as_str(),
            "and" | "of" | "the" | "for" | "to" | "on" | "in" | "respecting" | "et" | "de" | "la" | "le" | "des" | "du"))
        .filter(|word| word.chars().next().is_some_and(char::is_alphabetic))
        .map(|word| word.chars().next().unwrap().to_ascii_uppercase())
        .collect()
}

fn is_crown(words: &[String]) -> bool {
    matches!(words.join(" ").as_str(),
        "r" | "regina" | "rex" | "reginam" | "queen" | "king" | "her majesty the queen"
        | "his majesty the king" | "her majesty" | "his majesty" | "sa majeste la reine"
        | "sa majeste le roi" | "united states" | "people" | "state" | "commonwealth")
}

fn contains_words(haystack: &[String], needle: &[String]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

fn inference_kind(citation: &Citation) -> &'static str {
    match citation.authority {
        crate::Authority::Case => "case",
        crate::Authority::Regulation => "regulation",
        authority if authority.is_legislation() => "statute",
        crate::Authority::Journal => "journal", crate::Authority::Book => "book",
        crate::Authority::BookChapter => "essay_collection",
        crate::Authority::GovernmentDocument => "report", crate::Authority::Webpage => "website",
        _ => "other",
    }
}

/// Every name a later reference may use for this full citation.
pub(crate) fn candidate_names(citation: &Citation) -> Vec<String> {
    let mut names = Vec::new();
    names.extend(citation.explicit_short_name.clone());
    names.extend(citation.short_name.clone());
    names.extend(citation.style.as_ref().map(|style| style.text.clone()));
    if let Some(source) = &citation.fields.source_case_name {
        names.extend(source.antecedent_guess.clone());
    }
    if let Some(parties) = &citation.parties {
        names.extend(parties.plaintiff.clone());
        names.extend(parties.defendant.clone());
    }
    names.extend(crate::short_forms::infer(&citation.full_span.text, inference_kind(citation)).into_iter().map(|form| form.value));
    if names.is_empty() {
        names.push(citation.full_span.text.clone());
    }
    names
}

/// Whether the text writes the phrase as whole words, in its own case.
fn has_words(text: &str, phrase: &str) -> bool {
    text.match_indices(phrase).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + phrase.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// Whether the citation is a locator a note writes outside every citation.
fn is_bare_locator(citation: &Citation) -> bool {
    citation.reasons.iter().any(|reason| reason == "bare_locator")
}

/// The name a supra, reference or short form uses: its short name, explicit
/// short name, style or parties, else the text in front of `supra`/`above`/
/// `(n 4)`/`at`.
pub fn reference_name(citation: &Citation) -> Option<String> {
    if citation.form == Form::Short {
        if let Some(name) = &citation.fields.source_case_name {
            return name.antecedent_guess.clone();
        }
    }
    let direct = citation
        .explicit_short_name
        .clone()
        .or_else(|| citation.short_name.clone())
        .or_else(|| citation.style.as_ref().map(|style| style.text.clone()))
        .or_else(|| citation.parties.as_ref().and_then(|parties| parties.plaintiff.clone()));
    let cleaned = |value: &str| {
        let value = value
            .trim()
            .trim_matches(|character: char| ",;:.[]()\"'\u{201c}\u{201d}\u{2018}\u{2019}".contains(character) || character.is_whitespace());
        (!value.is_empty()).then(|| value.to_owned())
    };
    if let Some(name) = direct.as_deref().and_then(cleaned) {
        return Some(name);
    }
    let text = if citation.full_span.text.is_empty() {
        &citation.span.text
    } else {
        &citation.full_span.text
    };
    let lower = text.to_lowercase();
    let cut = [
        "supra", "above", "ci-dessus", "(n ", "(n\u{a0}", " at ", " au ", " aux ", " à la ", "ibid", " id.",
    ]
    .iter()
    .filter_map(|marker| lower.find(marker))
    .min()?;
    cleaned(&text[..cut])
}

/// Cluster citations by authority: the shape eyecite's `resolve_citations`
/// returns. Each cluster lists citation indices in document order; clusters
/// are ordered by their first citation. Unresolved short forms, supra, ibid,
/// references and unknown citations belong to no cluster.
///
/// Full citations merge when they share a parallel group or a key (see
/// [`crate::key`]), so the same authority cited differently merges: `2015 SCC
/// 5` in one note and `[2015] 1 SCR 331` in another join when either appears
/// as a parallel pair anywhere in the document.
pub fn authorities(citations: &[Citation]) -> Vec<Vec<usize>> {
    authorities_with_resolutions(citations, &[], &[])
}

pub(crate) fn authorities_with_resolutions(citations: &[Citation], links: &[(usize, usize)], resolutions: &[Resolution]) -> Vec<Vec<usize>> {
    let position_of = citations
        .iter()
        .enumerate()
        .map(|(position, citation)| (citation.index, position))
        .collect::<HashMap<_, _>>();
    let mut parent = (0..citations.len()).collect::<Vec<_>>();
    fn find(parent: &mut [usize], mut node: usize) -> usize {
        while parent[node] != node {
            parent[node] = parent[parent[node]];
            node = parent[node];
        }
        node
    }
    fn union(parent: &mut [usize], left: usize, right: usize) {
        let (left, right) = (find(parent, left), find(parent, right));
        if left != right {
            let (low, high) = if left < right { (left, right) } else { (right, left) };
            parent[high] = low;
        }
    }
    let source_parts = resolutions.iter().filter_map(|resolution|
        resolution.source_part.map(|source| (resolution.index, source)))
        .collect::<HashMap<_, _>>();
    let member = |citation: &Citation| match citation.form {
        Form::Full => true,
        Form::Unknown => false,
        _ => citation.antecedent.is_some() || source_parts.contains_key(&citation.index),
    };
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for (position, citation) in citations.iter().enumerate() {
        if !member(citation) {
            continue;
        }
        if citation.form == Form::Full && !citation.is_ambiguous() {
            if let Some(&group) = citation.parallel_group.as_ref().and_then(|group| position_of.get(group))
                .filter(|&&position| !citations[position].is_ambiguous()) {
                union(&mut parent, position, group);
            }
            let identity = citation.key.clone().or_else(|| key::key(citation));
            if let Some(identity) = identity {
                match by_key.get(&identity) {
                    Some(&other) => union(&mut parent, position, other),
                    None => {
                        by_key.insert(identity, position);
                    }
                }
            }
        } else if let Some(&target) = citation.antecedent.as_ref().and_then(|antecedent| position_of.get(antecedent))
            .filter(|&&position| !citations[position].is_ambiguous()) {
            union(&mut parent, position, target);
        }
    }
    for (left, right) in links {
        if let (Some(&left), Some(&right)) = (position_of.get(left), position_of.get(right)) {
            union(&mut parent, left, right);
        }
    }
    let mut by_source: HashMap<usize, usize> = HashMap::new();
    for (index, source) in &source_parts {
        if let Some(&position) = position_of.get(index).filter(|&&position| !citations[position].is_ambiguous()) {
            match by_source.get(source) {
                Some(&other) => union(&mut parent, position, other),
                None => { by_source.insert(*source, position); }
            }
        }
    }
    let mut clusters: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut cluster_of: HashMap<usize, usize> = HashMap::new();
    for (position, citation) in citations.iter().enumerate() {
        if !member(citation) {
            continue;
        }
        let root = find(&mut parent, position);
        let slot = *cluster_of.entry(root).or_insert_with(|| {
            clusters.push((position, Vec::new()));
            clusters.len() - 1
        });
        clusters[slot].1.push(citation.index);
    }
    clusters.sort_by_key(|(first, _)| *first);
    clusters.into_iter().map(|(_, members)| members).collect()
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    crate::warm_statics!(RULES, PIN);
}
