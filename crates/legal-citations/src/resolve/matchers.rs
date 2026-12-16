use super::names::*;
use super::{
    citation_title_has_any, court_spellings, has_wrapped_ascii, unique_resource,
    Citation, Form, Found, History, NoteRange, ReferenceSource, Resolver, SourcePart, Target,
    LONGEST_REPORT,
};
use crate::short_forms;
use crate::text::decimal;

impl<'a, 't> Resolver<'a, 't> {
    /// A supra's own clause in its part: the whole part where the supra is its one citation and writes no short name;
    /// else its own words where they open it, or else the words from the end of the citation before it (or the part's
    /// start) to its end.
    fn supra_clause(&self, part: &'a SourcePart, positions: &[(usize, usize)], position: usize) -> &'a str {
        let citation = &self.citations[position];
        let own = &citation.full_span;
        // Its own words open its clause where they write its name, or a parenthesis it opens ("(supra note 6 at 679)").
        let opened = citation.style.is_some() || own.text.get(..short_forms::supra_position(&own.text).unwrap_or(0))
            .is_some_and(|before| before.chars().any(|c| c.is_alphanumeric() || c == '('));
        if opened { return &own.text; }
        if positions.len() == 1 { return &part.text; }
        let at = positions.iter().position(|&(_, other)| other == position).expect("the part's citation");
        let start = at.checked_sub(1).map_or(part.start, |before| self.citations[positions[before].1].full_span.end).min(own.start);
        self.text.and_then(|text| text.get(start..own.end)).unwrap_or(&own.text)
    }

    /// A supra of a part read from its clause ([`Self::supra_clause`]), or the part's text where the part's supra is no
    /// citation, against the works the notes before named.
    pub(super) fn part_supra(&self, part: &'a SourcePart, positions: &[(usize, usize)], registry: &[ReferenceSource], sequence: u32,
        position: Option<usize>) -> Found {
        let text = position.map_or(part.text.as_str(), |position| self.supra_clause(part, positions, position));
        self.resolve_supra_text(text, registry, Some(sequence), position)

    }

    /// Whether the citation is the subsequent history of a citation earlier in its note.
    pub(super) fn is_history(&self, note: usize, before: usize, index: usize) -> bool {
        self.history_heads.get(&index).is_some_and(|heads| {
            heads.iter().any(|&position| {
                self.note_of[position] == Some(note) && self.citations[position].span.start < before
            })
        })
    }

    /// Whether a part names a source: a citation, a recognized kind of work, a grammar anchor, a pinpoint
    /// ("…, Definitive Proxy Statement (Schedule 14A), at 67"), a web address, a short form of its own or the
    /// year of a work ("Ronald Dworkin, Taking Rights Seriously
    /// (London, Duckworth, 1977)"). A part of plain prose ("This is especially true in the northern
    /// regions.") does none of these.
    pub(super) fn is_source(&self, part: &SourcePart, positions: &[(usize, usize)], fields: &crate::source::SourceFields) -> bool {
        positions.iter().any(|&(_, position)| self.citations[position].form != Form::Unknown)
            || fields.kind != "other" || !fields.short_form.is_empty() || !part.anchors.is_empty()
            || !fields.page_pinpoints.is_empty() || !fields.pinpoint_fragments.is_empty()
            || (!fields.link_candidate.is_empty() && fields.link_candidate != "other")
            || short_forms::names_year(&part.text)
    }

    /// A supra read from `text` against the works `registry` holds. `at`: the reference's position among the
    /// citations, whose pinpoints the locators read and whose place bounds the decisions a party name can name.
    pub(super) fn resolve_supra_text(&self, text: &str, registry: &[ReferenceSource], sequence: Option<u32>, at: Option<usize>) -> Found {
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
                (Some(target), "exact_sf" | "bracket_definition") => Some(target),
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
            if let Some(authority) = self.party_named(text) { return (Some(Target::Authority(authority)), "party_name", written); }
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
    pub(super) fn locator_fits(&self, pins: &[crate::Pinpoint], target: &Target, strict: bool) -> bool {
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
                    K::Section | K::Subsection | K::Article | K::Schedule | K::Clause | K::Rule
                        | K::Order | K::Regulation | K::Recital | K::Division | K::Item | K::Preamble => !matches!(kind, "case" | "journal"),
                    K::Paragraph => kind != "journal",
                    _ => true,
                }
            }
        }
    }

    /// Whether one citation of a work can hold the pinpoint ([`Resolver::locator_fits`]).
    pub(super) fn citation_fits(&self, pin: &crate::Pinpoint, citation: &Citation, strict: bool) -> bool {
        use crate::{Authority as A, Format as F, PinpointKind as K};
        let number = pin.first.parse::<u64>().ok();
        let case = citation.authority == A::Case;
        let article = citation.authority == A::Journal;
        match pin.kind {
            // A section of a statute or regulation whose numbered sections are known lies within them ("s 719" is no
            // section of a forty-section Act). An annual statute's chapter can enact other Acts numbered by their own
            // sections ("Canadian Energy Regulator Act, SC 2019, c 28, s 10"), so its range rules out nothing.
            K::Section | K::Subsection => if case {
                pin.span.text.trim_start().starts_with('§')
            } else {
                (strict || !article)
                    && (!citation.authority.is_legislation()
                        || (!matches!(citation.authority, A::CourtRule | A::Treaty)
                            && !citation_title_has_any(citation, &["directive", "rules"])))
                    && {
                let annual = citation.fields.series.as_deref()
                    .and_then(|series| crate::key::selected_series(citation, crate::registry::registry(), series))
                    .is_some_and(|series| series.kind() == crate::registry::SeriesKind::AnnualStatutes);
                let number = pin.first.split(|c: char| !c.is_ascii_digit()).next().and_then(|digits| digits.parse::<u64>().ok());
                let sections = number.filter(|_| !annual).and_then(|_| self.extent(citation)).and_then(|extent| extent.sections);
                match (number, sections) {
                    (Some(number), Some([low, high])) => low <= number && number <= high,
                    _ => true,
                }
                }
            },
            K::Rule | K::Order | K::Regulation => !case
                && (strict || !article)
                && (!citation.authority.is_legislation()
                    || matches!(citation.authority, A::CourtRule | A::Regulation)
                    || citation_title_has_any(citation, &["rule", "rules", "regulation", "regulations", "order", "procedure"])),
            K::Article => !case
                && (strict || !article)
                && (!citation.authority.is_legislation()
                    || matches!(citation.authority, A::Constitution | A::Treaty)
                    || citation.format == Some(F::Code)
                    || citation.language.as_deref() == Some("fr")
                    || citation_title_has_any(citation, &[
                        "constitution", "charter", "charte", "convention", "treaty",
                        "protocol", "covenant", "directive", "regulation", "regulations",
                        "code", "statute", "articles", "loi", "order", "law",
                    ])),
            K::Schedule | K::Clause | K::Division | K::Recital | K::Item | K::Preamble => !case && (strict || !article),
            K::Part | K::Chapter => !case,
            K::Paragraph => {
                if article && !strict { return false; }
                if citation.authority.is_legislation() && citation.authority != A::CourtRule && number.is_some() {
                    return false;
                }
                match (number, self.extent(citation).and_then(|extent| extent.paragraphs)) {
                    (Some(paragraph), Some(last)) => paragraph <= last,
                    _ => true,
                }
            }
            K::Page => {
                if citation.authority.is_legislation()
                    && (!strict
                        || !matches!(
                            citation.format,
                            Some(F::StatuteVolume | F::RegulationSeries | F::Code)
                        ))
                {
                    return false;
                }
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
                            return unpaged || case && paragraphs.map_or(strict && page <= 150, |last| page <= last);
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

    fn for_each_part_citation(&self, part_idx: usize, mut f: impl FnMut(&Citation)) {
        if let Some(note) = self.part_note.get(part_idx).copied().flatten() {
            for &pos in &self.note_citations[note] { f(&self.citations[pos]); }
        } else {
            for citation in self.citations { f(citation); }
        }
    }

    /// Whether a note part is its citations and little else: the only part whose citation can be taken for its
    /// work when refusing a link ("McCarthy Tétrault, … SBC 2003, c 53" names more than the statute).
    pub(super) fn citation_part(&self, part_idx: usize) -> bool {
        if let Some(cached) = self.citation_part_cache.borrow()[part_idx] {
            return cached;
        }
        let part = &self.source_parts[part_idx];
        let letters = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).count();
        let mut cited = 0;
        self.for_each_part_citation(part_idx, |citation| {
            if citation.form == Form::Full && part.start <= citation.full_span.start && citation.full_span.end <= part.end {
                cited += letters(&citation.full_span.text);
            }
        });
        let total = letters(&part.text);
        let result = cited > 0 && total.saturating_sub(cited) <= 20.max(total / 4);
        self.citation_part_cache.borrow_mut()[part_idx] = Some(result);
        result
    }

    /// What the host knows of a citation's work, by its key: the request's ([`crate::Options::extents`]), else what
    /// the host registered (`registerExtents`). A page is the report's as written ("69 C.R. (3d) 97 at 105" runs in
    /// the C.R., not in "[1989] 1 SCR 1296", whose key it shares), so its last page is read by the citation's own key;
    /// a paragraph is the decision's, read by either.
    fn extent(&self, citation: &Citation) -> Option<crate::Extent> {
        if self.extents.is_empty() && !crate::extents::any_registered() {
            return None;
        }
        let find = |key: &str| self.extents.iter().find(|extent| extent.key == key).cloned()
            .or_else(|| crate::extents::registered(key));
        let own = if citation.alias.is_some() {
            crate::key::key_in(citation, crate::registry::registry())
        } else {
            citation.key.clone()
        };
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
    pub(super) fn bare_locator_target(&self, position: usize, history: &History) -> (Option<Target>, &'static str) {
        let citation = &self.citations[position];
        let statute = |target: &Target| match target {
            Target::Authority(index) => self.position_of(*index)
                .map(|pos| &self.citations[pos])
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
            let before = self.note_of[position].and_then(|note| {
                self.note_citations[note].iter().copied().filter(|&other| {
                    other != position && self.done[other]
                        && !is_bare_locator(&self.citations[other]) && self.citations[other].span.end <= start
                }).max_by_key(|&other| self.citations[other].span.start)
            });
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
    pub(super) fn stands_alone(&self, position: usize) -> bool {
        let Some(text) = self.text else { return false };
        let start = self.citations[position].span.start;
        let floor = crate::text::window_start(text, start, 120);
        let Some(before) = text.get(floor..start) else { return false };
        let clause = before.rsplit(['.', ';', ':', '(', ')', '\n']).next().unwrap_or("");
        clause.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).all(|word|
            crate::text::matches_ascii_ci(word, &["see", "also", "cf", "and", "or", "under", "at", "in", "of", "to"])
                || !word.chars().next().is_some_and(char::is_uppercase) && !word.eq_ignore_ascii_case("ibid"))
    }

    /// The statute a document cites far more than any other before a reference ([`crate::Linking::principal_statute`]):
    /// cited at least three times, and at least twice as often as the next.
    fn principal_statute(&self, _position: usize) -> Option<Target> {
        let (mut first, mut second) = (None::<(Target, usize)>, 0usize);
        for (&target, &count) in &self.leg_target_counts {
            if first.is_none_or(|(_, best)| count > best) {
                if let Some((_, best)) = first { second = second.max(best); }
                first = Some((target, count));
            } else if count > second {
                second = count;
            }
        }
        first.filter(|&(_, count)| count >= 3 && count >= 2 * second).map(|(target, _)| target)
    }

    /// The clause of the text a reference's note hangs from: its words before the note's marker, back to the
    /// sentence's start and never past the marker before it.
    fn body_clause(&self, at: usize) -> Option<&'a str> {
        let (text, notes) = (self.text?, self.notes?);
        let anchor = notes[self.note_of[at]?].anchor?;
        if anchor > text.len() || !text.is_char_boundary(anchor) { return None; }
        let floor = crate::text::window_start(text, anchor, 400);
        let floor = notes.iter().filter_map(|note| note.anchor).filter(|&other| other < anchor).max().map_or(floor, |other| other.max(floor));
        Some(&text[crate::find::styled_floor(text, floor, anchor)..anchor])
    }

    /// eyecite's antecedent rule for a supra its notes leave open: the one earlier decision a party of which is
    /// its name, word for word.
    fn party_named(&self, text: &str) -> Option<usize> {
        let hint = short_forms::reading_hints(text).into_iter().next().unwrap_or_else(|| short_forms::supra_hint(text, true));
        let wanted = words(&hint);
        if wanted.is_empty() || crate::find::generic_party_words(&wanted) { return None; }
        let mut found = Vec::new();
        for (position, citation) in self.citations.iter().enumerate() {
            if citation.form != Form::Full || citation.authority != crate::Authority::Case || !self.done[position] { continue; }
            let parties = citation.parties.as_ref();
            let named = [parties.and_then(|parties| parties.plaintiff.as_deref()), parties.and_then(|parties| parties.defendant.as_deref())]
                .into_iter().flatten().any(|party| contains_words(&words(party), &wanted));
            if named && !found.contains(&self.full_authority[position]) { found.push(self.full_authority[position]); }
        }
        match found.as_slice() { [authority] => Some(*authority), _ => None }
    }

    /// Whether a body-text citation is subordinate to an earlier precedent as subsequent history
    /// (`cert. denied`, `aff'd`, `vacated`) or inside an attached explanatory parenthetical (`(quoting ...)`, `(citing ...)`).
    pub(super) fn is_subordinate_body_citation(&self, position: usize, previous: Option<usize>) -> bool {
        if self.note_of[position].is_some() { return false; }
        let citation = &self.citations[position];
        if self.history_targets.contains(&citation.index) { return true; }
        if let Some(group) = citation.parallel_group {
            if let Some(&head) = self.parallel_heads.get(&group).filter(|&&h| h < position) {
                let prev_before = (0..head).rev()
                    .find(|&o| self.note_of[o].is_none() && self.citations[o].parallel_group != Some(group));
                if self.is_subordinate_body_citation(head, prev_before) { return true; }
            }
        }
        if let Some(before) = self.text.and_then(|t| t.get(crate::text::window_start(t, citation.span.start, 240)..citation.span.start)) {
            let para = &before[crate::text::rfind_blank_line_end(before).unwrap_or(0)..];
            if para.as_bytes().contains(&b'(') {
                let mut depth = 0i32;
                let open_pos = para.char_indices().rev().find_map(|(idx, ch)| match ch {
                    ')' => { depth += 1; None }
                    '(' if depth == 0 => Some(idx),
                    '(' => { depth -= 1; None }
                    _ => None,
                });
                const PAREN_LEADS: [&str; 8] = [
                    "citing ", "quoting ", "quoted in ", "cited in ",
                    "relying on ", "see also ", "accord ", "discussed in ",
                ];
                if open_pos.is_some_and(|open| crate::text::starts_ascii_ci(para[open + 1..].trim_start(), &PAREN_LEADS)) {
                    return true;
                }
            }
        }
        let (Some(prev), Some(text)) = (previous, self.text) else { return false };
        let (prev_end, prev_core_end, start) = (self.citations[prev].full_span.end, self.citations[prev].span.end, citation.span.start);
        if prev_core_end <= start && start < prev_end
            && text.get(prev_core_end..start).filter(|s| !crate::text::has_blank_line(s)).is_some_and(|inner| {
                inner.bytes().fold(0i32, |d, b| match b { b'(' => d + 1, b')' => (d - 1).max(0), _ => d }) > 0
            })
        {
            return true;
        }
        let Some(gap) = text.get(prev_end..start).filter(|g| prev_end <= start && g.len() <= 1200 && !crate::text::has_blank_line(g)) else {
            return false;
        };
        let after_comma = gap.trim_start().strip_prefix(',').unwrap_or(gap).trim_start();
        const HISTORY_LEADS: [&str; 26] = [
            "cert. denied", "cert denied", "cert. granted", "cert. dismissed", "certiorari denied",
            "aff'd", "aff’d", "affirmed", "rev'd", "rev’d", "reversed", "vacated",
            "reh'g denied", "rehearing denied", "leave to appeal refused", "leave to appeal granted",
            "appeal dismissed", "overruled by", "abrogated by", "superseded by",
            "citing ", "quoting ", "quoted in ", "cited in ", "discussed in ", "referring to ",
        ];
        if !gap.contains(';') && crate::text::starts_ascii_ci(after_comma, &HISTORY_LEADS) { return true; }
        if !gap.as_bytes().contains(&b'(') { return false; }
        let prev_full = &self.citations[prev].full_span.text;
        let mut depth = 0i32;
        let mut chars = gap.char_indices().peekable();
        let mut alpha_run = prev_full.chars().rev().take_while(|c| c.is_alphabetic()).count();
        let mut ended_paren_or_digit = prev_full.chars().last().is_some_and(|c| c == ')' || c.is_ascii_digit());
        while let Some((_, ch)) = chars.next() {
            match ch {
                '(' => { depth += 1; alpha_run = 0; ended_paren_or_digit = false; }
                ')' => { depth = (depth - 1).max(0); alpha_run = 0; ended_paren_or_digit = true; }
                ';' if depth == 0 => return false,
                '.' if depth == 0 => {
                    // Ignore single-letter abbreviations (`n.`, `v.`, `p.`, `s.`) before parens; break on sentence periods.
                    if chars.peek().is_none_or(|&(_, next)| next.is_whitespace()) && (ended_paren_or_digit || alpha_run >= 2) {
                        return false;
                    }
                    (alpha_run, ended_paren_or_digit) = (0, false);
                }
                _ if ch.is_alphabetic() => { alpha_run += 1; ended_paren_or_digit = false; }
                _ if ch.is_ascii_digit() => { alpha_run = 0; ended_paren_or_digit = true; }
                _ => { alpha_run = 0; ended_paren_or_digit = false; }
            }
        }
        depth > 0
    }

    /// The decision of the target's chain of history (the decision and its subsequent history) whose court a reference
    /// names in parentheses: after "2023 SCC 14, rev'g 2021 BCCA 222 [Hansman]", "Hansman at para 13 (BCCA)" is the
    /// Court of Appeal's and a later "Ibid at para 3 (SCC)" the Supreme Court's again.
    pub(super) fn history_named(&self, target: &Target, text: &str) -> Option<Target> {
        let Target::Authority(authority) = target else { return None };
        if self.history_targets.is_empty() || !text.contains('(') {
            return None;
        }
        let own = self.authority_members.get(authority).map(Vec::as_slice).unwrap_or(&[]);
        if own.is_empty() {
            return None;
        }
        let mut heads: Vec<usize> = Vec::new();
        for &pos in own {
            if let Some(h) = self.history_heads.get(&self.citations[pos].index) {
                heads.extend_from_slice(h);
            }
        }
        let has_own_history = own.iter().any(|&pos| !self.citations[pos].history.is_empty());
        if !has_own_history && heads.is_empty() {
            return None;
        }
        let histories = |position: usize| self.citations[position].history.iter()
            .filter_map(|item| item.target).filter_map(|index| self.position_of(index));
        let named = |citation: &Citation| citation.court.iter().flat_map(court_spellings)
            .any(|court| has_wrapped_ascii(text, b'(', &court, b')', false));
        let mut found = Vec::new();
        for &position in own.iter().chain(&heads) {
            for pos in std::iter::once(position).chain(histories(position)) {
                if named(&self.citations[pos]) {
                    found.push(self.full_authority[pos]);
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        match found.as_slice() { [one] if one != authority => Some(Target::Authority(*one)), _ => None }
    }

    pub(super) fn previous_citation(&self, position: usize, previous: Option<usize>) -> (Option<Target>, &'static str) {
        let Some(previous) = previous else { return (None, "ibid_no_previous"); };
        let Some(link) = self.resolved[previous] else { return (None, "ibid_after_unresolved"); };
        let prev_end = self.citations[previous].full_span.end.max(self.citations[previous].span.end);
        let between = self.text.and_then(|t| t.get(prev_end..self.citations[position].span.start));
        let between_named = |b: &str| !super::ibid_names_in(b).is_empty();
        if let (Some(curr_note_idx), Some(prev_note_idx), Some(notes)) = (
            self.note_of.get(position).copied().flatten(),
            self.note_of.get(previous).copied().flatten(),
            self.notes,
        ) {
            let (curr_note, prev_note) = (&notes[curr_note_idx], &notes[prev_note_idx]);
            let has_intervening_note = curr_note.number != u32::MAX
                && prev_note.number != u32::MAX
                && curr_note.number > prev_note.number.saturating_add(1)
                && notes.iter().any(|n| {
                    n.sequence == curr_note.sequence
                        && n.number > prev_note.number
                        && n.number < curr_note.number
                });
            if curr_note.sequence != prev_note.sequence || has_intervening_note {
                return (None, "ibid_note_gap");
            }
            if curr_note_idx == prev_note_idx && between.is_some_and(between_named) {
                return (None, "ibid_named_unmatched");
            }
        } else if self.note_of.get(position).copied().flatten().is_none() {
            if !self.linking.implied_ibid
                && self.citations[position].span.text.trim().trim_end_matches('.').eq_ignore_ascii_case("as above")
            {
                return (None, "ibid_prose_as_above");
            }
            let gap = self.citations[position].span.start.saturating_sub(prev_end);
            let max_gap = if !self.linking.implied_ibid { 600 } else { 1_200 };
            if gap > max_gap {
                return (None, "ibid_too_far");
            }
            if let Some(between) = between {
                if gap > 400 && crate::text::has_blank_line(between) {
                    return (None, "ibid_paragraph_gap");
                }
                // An entire non-empty paragraph between `previous` and `ibid` (e.g. an intervening
                // plain-text footnote `138 App no 20834/92 ...` between note 137 and note 139 `Ibid.`)
                // breaks `ibid` continuity even when `gap <= 400`.
                let has_intervening_para = |sep: &str| between.split(sep).skip(1).filter(|s| !s.trim().is_empty()).nth(1).is_some();
                if has_intervening_para("\n\n") || has_intervening_para("\r\n\r\n") {
                    return (None, "ibid_intervening_paragraph");
                }
                // Single-newline intervening numbered footnote (`\n138 Some citation.\n139 Ibid.` or `\n[11] ...\n[12] Ibid.`).
                let (mut prev_numbered_line, mut bracket_notes) = (false, 0u8);
                for line in between.split('\n').skip(1) {
                    if prev_numbered_line {
                        return (None, "ibid_intervening_note_line");
                    }
                    let t = line.trim();
                    if t.strip_prefix('[').and_then(|s| s.split_once(']'))
                        .is_some_and(|(num, _)| (1..=4).contains(&num.len()) && num.bytes().all(|b| b.is_ascii_digit()))
                    {
                        bracket_notes = bracket_notes.saturating_add(1);
                        if bracket_notes >= 2 {
                            return (None, "ibid_intervening_note_line");
                        }
                    }
                    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
                    if (1..=4).contains(&digits) && t[digits..].trim_start_matches(['.', ')', ' ', '\t']).len() >= 8 {
                        prev_numbered_line = true;
                    }
                }
                if !self.linking.implied_ibid
                    && position == previous + 1
                    && crate::source::has_intervening_authority(between)
                {
                    return (None, "ibid_intervening_authority");
                }
                if between_named(between) {
                    return (None, "ibid_named_unmatched");
                }
                // A standalone numbered footnote `ibid.` (`29 ibid. at 266.`) after a paragraph citing
                // multiple distinct authorities is ambiguous in safe mode (matching note-structured `ibid_after_multiple`).
                let opens_numbered_note = {
                    let tail = between.rsplit('\n').next().unwrap_or("").trim_start();
                    let d = tail.bytes().take_while(u8::is_ascii_digit).count();
                    (1..=4).contains(&d)
                        && tail[d..].trim_matches(|c: char| matches!(c, '.' | ')' | ' ' | '\t')).is_empty()
                };
                if !self.linking.implied_ibid && opens_numbered_note && crate::text::has_blank_line(between) {
                    if let Some(text) = self.text {
                        let prev_start = self.citations[previous].span.start;
                        let para_start = crate::text::rfind_blank_line_end(&text[..prev_start]).unwrap_or(0);
                        let multiple = (0..previous).rev()
                            .take_while(|&i| self.citations[i].span.start >= para_start)
                            .any(|i| self.resolved[i].is_some_and(|other| other != link));
                        if multiple {
                            return (None, "ibid_after_multiple");
                        }
                    }
                }
            }
        }
        let citation = &self.citations[position];
        if !self.locator_fits(&citation.pinpoints, &link, true) {
            return (None, "ibid_locator_mismatch");
        }
        let mut fallback = [0usize; 1];
        let target_positions: &[usize] = match &link {
            Target::Authority(authority) => self.authority_members.get(authority).map(Vec::as_slice)
                .unwrap_or_else(|| self.position_of(*authority).map_or(&[], |at| { fallback[0] = at; &fallback })),
            Target::Source(_) => &[],
        };
        // The printed first page can only rule out a page pinpoint.
        // A paragraph or footnote number has an independent sequence.
        let page_pin = citation.pinpoints.first().is_none_or(|pin| pin.kind == crate::PinpointKind::Page);
        if page_pin && target_positions.iter().any(|&at| is_us(&self.citations[at])) {
            let pin = citation.fields.pin_cite.as_ref().or_else(|| citation.pinpoints.first().map(|pin| &pin.span));
            if target_positions.iter().filter(|&&at| is_us(&self.citations[at])).all(|&at| {
                    let target = &self.citations[at];
                    invalid_id_pin(
                        target.authority == crate::Authority::Case
                            && target.format == Some(crate::Format::Reporter),
                        target.fields.page.as_deref(),
                        pin.map(|pin| pin.text.as_str()),
                    )
                })
            {
                return (None, "ibid_invalid_pinpoint");
            }
        }
        (Some(link), "ibid_previous")
    }

    pub(super) fn by_name(&self, position: usize, hint: Option<String>, registry: &[ReferenceSource]) -> (Option<usize>, &'static str) {
        let Some(hint) = hint else {
            return (None, "no_hint");
        };
        const GENERIC_HINTS: &[&str] = &[
            "act", "the act", "code", "the code", "rules", "the rules", "rule",
            "regulation", "regulations", "statute", "ordinance", "order", "bill",
            "according to", "see", "see also", "cf", "compare", "supra", "infra",
            "above", "below", "cited above", "cited below",
            "ltd", "ltd.", "inc", "inc.", "corp", "corp.", "co", "co.",
            "llc", "llp", "ors", "ors.", "anr", "anr.", "pvt", "pvt.", "brief",
        ];
        if GENERIC_HINTS.iter().any(|g| hint.trim().eq_ignore_ascii_case(g)) {
            return (None, "generic_hint");
        }
        // A bare all-caps 2-5 letter token ("SCC", "CLR", "FCR") is a reporter/court abbreviation,
        // not a case name; only resolve it if an earlier work explicitly defined it as its short form.
        let hint_trimmed = hint.trim().trim_matches(|c: char| !c.is_alphanumeric());
        let bare_all_caps_abbrev = hint_trimmed.len() >= 2
            && hint_trimmed.len() <= 5
            && hint_trimmed.chars().all(|c| c.is_ascii_uppercase());
        if !self.linking.short_forms
            && !self.citations[position].authority.is_legislation()
            && bare_all_caps_abbrev
            && !registry.iter().any(|entry| {
                entry
                    .short_form
                    .as_deref()
                    .is_some_and(|sf| sf.eq_ignore_ascii_case(hint_trimmed))
            })
        {
            return (None, "bare_abbrev_hint");
        }
        let is_leg_ref = self.citations[position].authority.is_legislation();
        let ref_court_tag = explicit_court_tag(&self.citations[position].full_span.text);
        let filtered_candidates;
        let candidates: &[(usize, usize)] = if !is_leg_ref && ref_court_tag.is_none() {
            &self.done_full
        } else {
            filtered_candidates = self
                .earlier_full(position)
                .filter(|&(_, other)| {
                    let auth_ok = !is_leg_ref
                        || self.citations[other].authority.is_legislation()
                        || self.citations[other].authority == crate::Authority::Unknown;
                    let court_ok = ref_court_tag.is_none_or(|tag| {
                        candidate_matches_court_tag(&self.citations[other], tag)
                    });
                    auth_ok && court_ok
                })
                .collect::<Vec<_>>();
            &filtered_candidates
        };
        let (target, reason) = self.name_in_registry(&hint, registry, candidates, true);
        let (target, reason) = if target.is_none() && is_leg_ref && matches!(reason, "no_match" | "safe_name_abstain" | "ambiguous_name") {
            match self.year_qualified_legislation(position, &hint, candidates) {
                UniqueAuth::One(auth) => (Some(auth), "name_only"),
                UniqueAuth::Many => (None, "ambiguous_name"),
                UniqueAuth::None => (target, reason),
            }
        } else {
            (target, reason)
        };
        if let Some(authority) = target {
            let hint_years = explicit_years(&hint);
            if !hint_years.is_empty() && is_leg_ref {
                let cand_years: Vec<u16> = candidates.iter()
                    .filter(|&&(auth, _)| auth == authority)
                    .flat_map(|&(_, other)| {
                        let c = &self.citations[other];
                        explicit_years(c.style.as_ref().map(|s| s.text.as_str()).unwrap_or(""))
                            .into_iter()
                            .chain(explicit_years(&c.span.text))
                    })
                    .collect();
                if !cand_years.is_empty() && !hint_years.iter().any(|hy| cand_years.contains(hy)) {
                    return (None, "legislation_year_mismatch");
                }
            }
            if is_leg_ref && !self.linking.short_forms && bare_all_caps_abbrev {
                let (mut explicit_sf, mut style_word, mut has_other_sf) = (false, false, false);
                for &(_, other) in candidates.iter().filter(|&&(auth, _)| auth == authority) {
                    let c = &self.citations[other];
                    if let Some(sf) = c.explicit_short_name.as_deref() {
                        has_other_sf = true;
                        explicit_sf |= sf.eq_ignore_ascii_case(hint_trimmed);
                    }
                    let title = c.style.as_ref().map_or(c.span.text.as_str(), |s| s.text.as_str());
                    style_word |= title.split_whitespace().any(|w| w.eq_ignore_ascii_case(hint_trimmed));
                }
                if !explicit_sf && !style_word && has_other_sf {
                    return (None, "bare_abbrev_hint");
                }
            }
            if !self.linking.name_matching
                && is_leg_ref
                && !hint.as_bytes().windows(4).any(|w| matches!(w[0], b'1' | b'2') && w.iter().all(u8::is_ascii_digit))
            {
                fn stem(w: &str) -> &str { w.strip_suffix('s').filter(|s| s.len() >= 4).unwrap_or(w) }
                let mut norm_hw = words(&hint);
                super::authorities::normalize_leg_words(&mut norm_hw);
                let exact_base = (norm_hw.len() >= 2).then(|| norm_hw.join(" "));
                let auth_exact = exact_base.as_deref().is_some_and(|eb| {
                    self.authority_members.get(&authority).into_iter().flatten().any(|&p| {
                        super::authorities::legislation_base_title(&self.citations[p]).as_deref() == Some(eb)
                    })
                });
                let hw: Vec<String> = words(&hint).into_iter()
                    .filter(|w| w.len() >= 3 && !matches!(w.as_str(), "the" | "and" | "for"))
                    .collect();
                if hw.len() >= 2 {
                    let has_competing = self.done_leg_full.iter().any(|&other| {
                        self.full_authority[other] != authority
                            && self.citations[other].span.start < self.citations[position].span.start
                            && (!auth_exact
                                || super::authorities::legislation_base_title(&self.citations[other]).as_deref().is_none_or(|b| Some(b) == exact_base.as_deref()))
                            && self.name_words(other).iter().any(|nw| hw.iter().all(|h| nw.iter().any(|w| stem(w) == stem(h))))
                    });
                    let end = self.citations[position].full_span.end.max(self.citations[position].span.end);
                    if has_competing || contrasts_with_dated_version(self.text, end, &hint) {
                        return (None, "ambiguous_statute_version");
                    }
                }
            }
            if !self.citations[position].pinpoints.is_empty()
                && !self.locator_fits(&self.citations[position].pinpoints, &Target::Authority(authority), true)
            {
                return (None, "name_locator_mismatch");
            }
            return (Some(authority), reason);
        }
        if reason != "no_match" {
            return (None, reason);
        }
        // In footnote-style judgments, a body-text mention ("Prest v Petrodel Resources Ltd")
        // often immediately precedes the footnote anchor that holds its full citation.
        if self.notes.is_some() && self.note_of.get(position).copied().flatten().is_none() {
            let hint_words = words(&hint);
            if !hint_words.is_empty() && !crate::find::generic_party_words(&hint_words) {
                let noted_map = self.noted_full_by_words.get_or_init(|| {
                    let mut map: std::collections::HashMap<Vec<String>, Vec<(usize, usize)>> = std::collections::HashMap::new();
                    for (other, c) in self.citations.iter().enumerate() {
                        if self.note_of.get(other).copied().flatten().is_some()
                            && c.form == Form::Full
                            && !cites_record(c)
                        {
                            let auth = self.full_authority[other];
                            for nw in self.name_words(other) {
                                map.entry(nw.clone()).or_default().push((auth, other));
                            }
                        }
                    }
                    map
                });
            if let Some(entries) = noted_map.get(&hint_words) {
                if let UniqueAuth::One(authority) = collect_unique_auth(entries.iter().copied()
                    .filter(|&(_, other)| other != position
                        && ref_court_tag.is_none_or(|tag| candidate_matches_court_tag(&self.citations[other], tag)))
                    .map(|(auth, _)| auth))
                {
                    return (Some(authority), "name_only");
                }
            }
            }
        }
        (None, reason)
    }

    /// Refuse loose token-subset matches where a statute/rule short name drops a core
    /// distinguishing modifier from the target title ("Federal Court Rules" vs "Federal
    /// Magistrates Court (Bankruptcy) Rules 2006", "Criminal Code" vs "Criminal Procedure Code").
    fn legislation_modifier_mismatch(&self, hint: &str, authority: usize, candidates: &[(usize, usize)]) -> bool {
        let hint_words = words(hint);
        let is_inst = |w: &str| matches!(w,
            "act" | "acts" | "code" | "codes" | "rules" | "rule" | "regulations" | "regulation"
                | "ordinance" | "directive" | "law" | "laws" | "statute" | "charter" | "constitution"
                | "agreement" | "treaty" | "convention" | "protocol" | "bill" | "bills" | "order" | "orders" | "decree");
        if hint_words.len() < 2 || !hint_words.last().is_some_and(|w| is_inst(w)) { return false; }
        let is_stop = |w: &str| w.bytes().all(|b| b.is_ascii_digit()) || matches!(w,
            "the" | "of" | "for" | "and" | "in" | "on" | "to" | "at" | "by" | "with" | "from"
                | "no" | "cth" | "nsw" | "vic" | "qld" | "sa" | "wa" | "tas" | "act" | "nt"
                | "uk" | "can" | "us" | "nz" | "sg" | "hk" | "my" | "za" | "ie");
        let hint_core: Vec<&str> = hint_words.iter().map(String::as_str).filter(|w| !is_stop(w) && !is_inst(w)).collect();
        if hint_core.is_empty() { return false; }
        let hint_has_amend_or_bill = hint_words.iter().any(|w| matches!(w.as_str(), "amendment" | "amending" | "bill" | "bills"));
        let mut saw_titled_leg = false;
        for &(_, pos) in candidates.iter().filter(|&&(auth, pos)| auth == authority && self.citations[pos].authority.is_legislation()) {
            let c = &self.citations[pos];
            if c.explicit_short_name.as_deref().is_some_and(|sf| words(sf) == hint_words) { return false; }
            let title_words = words(c.style.as_ref().map(|s| s.text.as_str()).unwrap_or(c.span.text.as_str()));
            let span_words = words(&c.span.text);
            let Some(inst_idx) = title_words.iter().rposition(|w| is_inst(w)) else { continue };
            saw_titled_leg = true;
            let cand_amend_or_bill = title_words.iter().chain(span_words.iter())
                .any(|w| matches!(w.as_str(), "amendment" | "amending" | "bill" | "bills"));
            if cand_amend_or_bill && !hint_has_amend_or_bill {
                continue;
            }
            if title_words[..inst_idx].iter().map(String::as_str).filter(|w| !is_stop(w)).all(|w| hint_core.contains(&w)) {
                return false;
            }
        }
        saw_titled_leg
    }

    /// `(authority, position)` of every full citation read before `position`
    /// that a reference can name: a record document's citation is not one.
    fn earlier_full(&self, position: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.done_full.iter().copied().filter(move |&(_, other)| other != position)
    }

    /// The registry owns name tiers; the case-name word comparison only
    /// handles actual case-name references after a genuine registry no-match.
    fn name_in_registry(&self, hint: &str, registry: &[ReferenceSource],
        candidates: &[(usize, usize)], case_name_reference: bool) -> (Option<usize>, &'static str) {
        let hw = words(hint);
        if hw.len() == 1 && (matches!(hw[0].as_str(),
            "supra" | "infra" | "ibid" | "idem" | "id" | "law" | "act" | "code" | "rule" | "rules" | "order" | "orders" | "case" | "cases")
            || crate::find::is_non_statute_acronym(hint.trim())
            || crate::find::generic_party_words(&hw))
        {
            return (None, "no_match");
        }
        let mut cached_is_generic = None;
        if case_name_reference && !hw.is_empty() {
            fn words_hash(ws: &[String]) -> u64 {
                let mut h = 0xcbf29ce484222325u64;
                for w in ws {
                    for &b in w.as_bytes() {
                        h = (h ^ u64::from(b)).wrapping_mul(0x100000001b3);
                    }
                    h = (h ^ 0xff).wrapping_mul(0x100000001b3);
                }
                h
            }
            let unique = if candidates.len() <= 16 {
                collect_unique_auth(
                    candidates.iter().filter(|&&(_, other)| self.name_words(other).contains(&hw)).map(|&(a, _)| a),
                )
            } else {
                let mut idx_guard = self.done_full_by_hash.borrow_mut();
                let (indexed, map) = &mut *idx_guard;
                if *indexed < self.done_full.len() {
                    for &(auth, other) in &self.done_full[*indexed..] {
                        for nw in self.name_words(other) {
                            map.entry(words_hash(nw)).or_default().push((auth, other));
                        }
                    }
                    *indexed = self.done_full.len();
                }
                if let Some(entries) = map.get(&words_hash(&hw)) {
                    let all_done = std::ptr::eq(candidates.as_ptr(), self.done_full.as_ptr());
                    collect_unique_auth(
                        entries
                            .iter()
                            .filter(|&&e @ (_, other)| {
                                (all_done || candidates.contains(&e)) && self.name_words(other).contains(&hw)
                            })
                            .map(|&(a, _)| a),
                    )
                } else {
                    UniqueAuth::None
                }
            };
            if let UniqueAuth::One(authority) = unique {
                let is_gen = crate::find::generic_party_words(&hw);
                cached_is_generic = Some(is_gen);
                if !is_gen { return (Some(authority), "name_only"); }
            }
        }
        let (resource, reason) = if registry.is_empty() {
            (None, "abstain_no_match")
        } else {
            let allowed = (candidates.len() != self.done_full.len())
                .then(|| candidates.iter().map(|&(authority, _)| authority).collect::<std::collections::HashSet<_>>());
            let set = allowed.as_ref().unwrap_or(&self.done_full_set);
            short_forms::resolve_name_filtered(hint, registry, |entry| match entry.target {
                Some(Target::Authority(authority)) => set.contains(&authority),
                _ => true,
            })
        };
        if let Some(Target::Authority(authority)) = resource {
            let two_party = two_party_status(&hw, authority, candidates, self);
            if two_party == TwoParty::Mismatch {
                return (None, "two_party_mismatch");
            }
            let corporate_party_prefix = hw.len() == 1
                && hw[0].len() >= 5
                && !cached_is_generic.unwrap_or_else(|| crate::find::generic_party_words(&hw))
                && candidates.iter().any(|&(id, other)| {
                    id == authority
                        && self.citations[other].authority == crate::Authority::Case
                        && self.citations[other].parties.as_ref().is_some_and(|p| {
                            [p.plaintiff.as_deref(), p.defendant.as_deref()].into_iter().flatten().any(|side| {
                                let sw = words(side);
                                sw.first().is_some_and(|w| w == &hw[0])
                                    && sw[1..].iter().all(|w| matches!(
                                        w.as_str(),
                                        "ltd" | "limited" | "inc" | "incorporated" | "corp" | "corporation"
                                            | "co" | "company" | "pty" | "pvt" | "plc" | "llc" | "llp" | "lp"
                                            | "sa" | "s" | "a" | "nv" | "bv" | "ag" | "gmbh" | "sdn" | "bhd"
                                            | "nominees" | "holdings" | "group" | "properties" | "enterprises"
                                            | "industries" | "international" | "ors" | "anr" | "et" | "al"
                                    ))
                            })
                        })
                });
            if case_name_reference && !self.linking.name_matching
                && !matches!(reason, "exact_sf" | "bracket_definition" | "verbatim")
                && two_party != TwoParty::Match
                && !corporate_party_prefix
                && !(hw.len() >= 2 && candidates.iter().any(|&(id, other)| id == authority && self.name_words(other).iter().any(|name| contains_words(name, &hw))))
            {
                if let Some(auth) = self.legislation_acronym_match(hint, candidates) {
                    return (Some(auth), "acronym");
                }
                return (None, "safe_name_abstain");
            }
            if !matches!(reason, "exact_sf" | "bracket_definition") && self.legislation_modifier_mismatch(hint, authority, candidates) {
                return (None, "legislation_modifier_mismatch");
            }
            return (Some(authority), "name_only");
        }
        if let Some(auth) = self.legislation_acronym_match(hint, candidates) {
            return (Some(auth), "acronym");
        }
        if reason.starts_with("abstain_ambiguous") && hw.len() >= 2 && hw.last().is_some_and(|w| matches!(w.as_str(),
            "act" | "acts" | "code" | "codes" | "rules" | "rule" | "regulations" | "regulation"
                | "ordinance" | "directive" | "law" | "laws" | "statute" | "charter" | "constitution"
                | "agreement" | "treaty" | "convention" | "protocol" | "bill" | "bills" | "order" | "orders"))
        {
            let mut norm_hw = hw.clone();
            super::authorities::normalize_leg_words(&mut norm_hw);
            let wanted = norm_hw.join(" ");
            if let UniqueAuth::One(auth) = collect_unique_auth(candidates.iter().copied()
                .filter(|&(_, o)| self.citations[o].authority.is_legislation()
                    && super::authorities::legislation_base_title(&self.citations[o]).as_deref() == Some(wanted.as_str()))
                .map(|(a, _)| a))
            {
                return (Some(auth), "name_only");
            }
        }
        if reason != "abstain_no_match" || !case_name_reference {
            return (None, if reason.starts_with("abstain_ambiguous") { "ambiguous_name" } else { "no_match" });
        }
        if self.linking.name_matching && !hw.is_empty() {
            let is_gen = cached_is_generic.unwrap_or_else(|| crate::find::generic_party_words(&hw));
            if !is_gen {
                match collect_unique_auth(candidates.iter().filter(|&&(_, o)| self.name_words(o).iter().any(|n| contains_words(n, &hw))).map(|&(a, _)| a)) {
                    UniqueAuth::One(authority) => return (Some(authority), "name_only"),
                    UniqueAuth::Many => return (None, "ambiguous_name"),
                    UniqueAuth::None => {}
                }
            }
        }
        (None, "no_match")
    }

    fn legislation_acronym_match(&self, hint: &str, candidates: &[(usize, usize)]) -> Option<usize> {
        const NOUNS: &[&str] = &[
            "act", "rules", "rule", "regulations", "regulation", "order", "code", "law",
            "bill", "charter", "convention", "directive", "ordinance", "treaty", "protocol",
            "covenant", "statute",
        ];
        let trimmed = crate::text::without_article(hint.trim());
        let (acr, noun) = if let Some((head, tail)) = trimmed.rsplit_once(' ') {
            if !(2..=8).contains(&head.len())
                || !head.bytes().all(|b| b.is_ascii_uppercase())
                || crate::find::is_non_statute_acronym(head)
                || !crate::text::matches_ascii_ci(tail, NOUNS)
            {
                return None;
            }
            (head, Some(tail))
        } else if (3..=8).contains(&trimmed.len())
            && trimmed.bytes().all(|b| b.is_ascii_uppercase())
            && !crate::find::is_non_statute_acronym(trimmed)
        {
            (trimmed, None)
        } else {
            return None;
        };
        let title_matches = |title: &str| {
            let lower = title.to_ascii_lowercase();
            let is_amend_or_bill = (lower.contains("amendment") || lower.contains("amending")
                || (lower.contains("bill") && !noun.is_some_and(|n| n.eq_ignore_ascii_case("bill"))))
                && !acr.ends_with('A') && !acr.ends_with('B');
            if is_amend_or_bill { return false; }
            let Some(noun) = noun else { return acronym_of(title) == acr; };
            let mut prefix_end = None;
            for word in title.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()) {
                if word.eq_ignore_ascii_case(noun) {
                    prefix_end = Some(word.as_ptr() as usize - title.as_ptr() as usize);
                    break;
                }
            }
            prefix_end.is_some_and(|e| acronym_of(title) == acr || acronym_of(&title[..e]) == acr)
        };
        match collect_unique_auth(
            candidates.iter().copied()
                .filter(|&(_, other)| {
                    let c = &self.citations[other];
                    c.authority.is_legislation()
                        && (title_matches(c.style.as_ref().map_or(c.span.text.as_str(), |s| s.text.as_str()))
                            || c.fields.instrument_title.as_deref().is_some_and(title_matches))
                })
                .map(|(auth, _)| auth),
        ) {
            UniqueAuth::One(authority) => Some(authority),
            _ => None,
        }
    }

    /// The record of a work a later reference can name: a part of `note`, or a citation; `kind` is the kind of work
    /// its short forms are inferred for ([`crate::Linking::inferred_short_forms`]).
    pub(super) fn source_record(&self, note: Option<&NoteRange>, verbatim: String, target: Option<Target>,
        short_form: Option<String>, part: Option<usize>, kind: crate::Authority) -> ReferenceSource {
        let names = match target {
            // A decision a note cites without its style of cause is also known by the one the text gives before the
            // note's marker ("… decision in Quebec (Attorney General) v Senneville¹").
            Some(Target::Authority(index)) => self.position_of(index)
                .map(|position| self.names(position).iter().cloned()
                    .chain(self.citations[position].fields.anchor_title.as_ref().map(|title| title.text.clone())).collect())
                .unwrap_or_default(),
            Some(Target::Source(index)) => {
                let part = &self.source_parts[index];
                let mut out = vec![part.text.clone()];
                if self.linking.body_citation_names {
                    self.for_each_part_citation(index, |citation| {
                        if part.start <= citation.span.start && citation.span.end <= part.end {
                            out.extend([&citation.fields.anchor_title, &citation.fields.anchor_mention]
                                .into_iter().flatten().map(|n| n.text.clone()));
                        }
                    });
                }
                out
            }
            None => Vec::new(),
        };
        let infer_kind = (self.linking.inferred_short_forms && target.is_some()).then_some(kind);
        ReferenceSource { note: note.map(|note| note.number), sequence: note.map(|note| note.sequence), verbatim, target,
            names, short_form, infer_kind, part, ..ReferenceSource::default() }
    }

    pub(super) fn short(&self, position: usize, registry: &[ReferenceSource], previous: Option<usize>) -> (Option<usize>, &'static str) {
        let reporters = reporter_readings(&self.citations[position]);
        let (authority, reason) = self.short_direct(position, registry, &reporters);
        if authority.is_some() { return (authority, reason); }
        self.parallel_short(position, previous, &reporters).map_or((None, reason), |p| (Some(p), "short_parallel"))
    }

    fn short_direct(&self, position: usize, registry: &[ReferenceSource], reporters: &[(Option<&str>, String)]) -> (Option<usize>, &'static str) {
        let citation = &self.citations[position];
        if let Some(key) = citation.key.as_deref() {
            if let Some(authority) = unique_resource(
                self.earlier_full(position)
                    .filter(|&(_, other)| {
                        let c = &self.citations[other];
                        c.authority == crate::Authority::Case && c.key.as_deref() == Some(key)
                    })
                    .map(|(authority, _)| Some(authority)),
            ) {
                return (Some(authority), "short_reporter");
            }
        }
        let Some(volume) = citation.fields.volume.as_deref().map(normal_number) else {
            return (None, "short_no_match");
        };
        let pin = citation.fields.page.as_deref()
            .or_else(|| citation.pinpoints.first().map(|pinpoint| pinpoint.first.as_str()))
            .and_then(decimal);
        let mut candidates = Vec::new();
        for (authority, other) in self.earlier_full(position) {
            let candidate = &self.citations[other];
            if candidate.authority != crate::Authority::Case {
                continue;
            }
            let vol_ok = candidate.fields.volume.as_deref().is_some_and(|v| {
                let plain = crate::text::plain_number(v.trim());
                if plain.is_empty() { volume == "0" } else { plain.eq_ignore_ascii_case(&volume) }
            });
            if !vol_ok || !matches_reporter(candidate, reporters) { continue; }
            if let (Some(y1), Some(y2)) = (citation.fields.year_number, candidate.fields.year_number) {
                if y1 != y2 { continue; }
            }
            if let (Some(pin), Some(page)) = (&pin, candidate.fields.page.as_deref().and_then(decimal)) {
                if page > *pin { continue; }
            }
            if let (Some(pin), Some(last_page)) = (&pin, self.extent(candidate).and_then(|extent| extent.last_page)) {
                if *pin > num_bigint::BigUint::from(last_page) { continue; }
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
            let match_us = |wanted: &str| {
                if wanted.is_empty() { return None; }
                unique_resource(candidates.iter().filter(|&&(_, other)| {
                    let candidate = &self.citations[other];
                    let parties = candidate.parties.as_ref();
                    let (plaintiff, defendant) = (
                        parties.and_then(|p| p.plaintiff.as_deref()),
                        parties.and_then(|p| p.defendant.as_deref()),
                    );
                    let style = candidate.style.as_ref().map(|style| style.text.as_str());
                    antecedent_matches(wanted, plaintiff, defendant)
                        || style.is_some_and(|name| !name.is_empty() && name.contains(wanted))
                }).map(|&(authority, _)| Some(authority)))
            };
            let authority = match_us(&hint).or_else(|| {
                (hint.len() > 5 && crate::text::ends_ascii_ci(&hint, &[" case"]))
                    .then(|| strip_antecedent_punctuation(&hint[..hint.len() - 5]))
                    .and_then(|trimmed| match_us(&trimmed))
            });
            return (authority, if authority.is_some() { "short_name" } else { "short_ambiguous" });
        }
        let (authority, _) = self.name_in_registry(&hint, registry, &candidates, false);
        (authority, if authority.is_some() { "short_name" } else { "short_ambiguous" })
    }

    /// Inherit the preceding resolved short form's authority when this short form sits immediately after a comma
    /// (optionally inside brackets) in a different reporter series with no own style or signal.
    fn parallel_short(&self, position: usize, previous: Option<usize>, reporters: &[(Option<&str>, String)]) -> Option<usize> {
        let prev = previous?;
        let prev_cite = &self.citations[prev];
        let citation = &self.citations[position];
        if prev_cite.form != Form::Short
            || citation.style.is_some()
            || citation.signal.is_some()
            || prev_cite.full_span.end > citation.full_span.start
        {
            return None;
        }
        let Some(Target::Authority(authority)) = self.resolved[prev] else { return None; };
        let gap = self.text?.get(prev_cite.full_span.end..citation.full_span.start)?;
        if !gap.chars().all(|character| matches!(character, ',' | '[' | ']') || character.is_whitespace()) {
            return None;
        }
        (!matches_reporter(prev_cite, reporters)).then_some(authority)
    }

    /// Resolve a year-qualified generic legislative short form ("1972 Act", "Act of 1939",
    /// "2010 Regulations", "1998 Rules") to the unique earlier legislative authority of that year
    /// and compatible instrument kind.
    fn year_qualified_legislation(&self, position: usize, hint: &str, candidates: &[(usize, usize)]) -> UniqueAuth {
        let years = explicit_years(hint);
        let [year] = years.as_slice() else { return UniqueAuth::None };
        let hw = words(hint);
        let core: Vec<&str> = hw.iter().map(String::as_str)
            .filter(|w| !matches!(*w, "the" | "of" | "in" | "no") && !w.bytes().all(|b| b.is_ascii_digit()))
            .collect();
        let [noun] = core.as_slice() else { return UniqueAuth::None };
        let has_year = |c: &Citation| {
            c.fields.year_number.and_then(|y| u16::try_from(y).ok()) == Some(*year)
                || explicit_years(&c.span.text).contains(year)
                || c.style.as_ref().is_some_and(|s| explicit_years(&s.text).contains(year))
        };
        let found = collect_unique_auth(
            candidates.iter().copied()
                .filter(|&(_, other)| {
                    let c = &self.citations[other];
                    c.authority.is_legislation() && has_year(c)
                        && super::candidate_matches_leg_noun(c, noun, true).unwrap_or(false)
                })
                .map(|(auth, _)| auth),
        );
        let UniqueAuth::One(auth) = found else { return found };
        // Guard against an earlier unparsed statute of the same year and noun in the prefix.
        if let Some(prefix) = self.text.and_then(|t| t.get(..self.citations[position].span.start)) {
            let year_str = year.to_string();
            let mut off = 0usize;
            while let Some(rel) = prefix[off..].find(&year_str) {
                let at = off + rel;
                let before = &prefix[crate::text::window_start(prefix, at, 48)..at];
                let mut toks = before.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).rev();
                let maybe_noun = match toks.next() {
                    Some(w) if w.eq_ignore_ascii_case("of") || w.eq_ignore_ascii_case("no") => toks.next(),
                    other => other,
                };
                if maybe_noun.is_some_and(|w| w.eq_ignore_ascii_case(noun)) {
                    if let Some(cap) = toks.find(|w| !(w.eq_ignore_ascii_case("of") || w.eq_ignore_ascii_case("no") || w.eq_ignore_ascii_case(noun))) {
                        if cap.len() >= 3 && cap.as_bytes()[0].is_ascii_uppercase()
                            && !matches!(cap, "The" | "This" | "That" | "Said" | "Same" | "Amended" | "Principal")
                            && !self.authority_words_contains(auth, &cap.to_ascii_lowercase())
                        {
                            return UniqueAuth::Many;
                        }
                    }
                }
                off = at + year_str.len();
            }
        }
        UniqueAuth::One(auth)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum TwoParty { None, Match, Mismatch }

fn matches_reporter(citation: &Citation, reporters: &[(Option<&str>, String)]) -> bool {
    reporter_readings(citation).iter().any(|(id, surface)| {
        reporters.iter().any(|(wanted_id, wanted)| {
            surface == wanted && (id.is_none() || wanted_id.is_none() || id == wanted_id)
        })
    })
}

enum UniqueAuth { None, One(usize), Many }

fn collect_unique_auth(iter: impl IntoIterator<Item = usize>) -> UniqueAuth {
    let mut found = UniqueAuth::None;
    for auth in iter {
        match found {
            UniqueAuth::None => found = UniqueAuth::One(auth),
            UniqueAuth::One(prev) if prev != auth => return UniqueAuth::Many,
            _ => {}
        }
    }
    found
}

const COURT_TAGS: &[(&str, &str, bool)] = &[
    ("ZASCA", "SCA", true), ("ZACC", "CC", true), ("ONCA", "ONCA", true), ("ABCA", "ABCA", true),
    ("BCCA", "BCCA", true), ("QCCA", "QCCA", true), ("NSWCA", "NSWCA", true), ("VSCA", "VSCA", true),
    ("UKSC", "UKSC", true), ("EWCA", "EWCA", true), ("EWHC", "EWHC", true), ("NZSC", "NZSC", true),
    ("NZCA", "NZCA", true), ("NZHC", "NZHC", false), ("SGCA", "SGCA", true), ("SGHC", "SGHC", false),
    ("HKCFA", "HKCFA", true), ("HKCA", "HKCA", true), ("HKCFI", "HKCFI", false), ("FCAFC", "FCAFC", true),
    ("SCC", "SCC", true), ("SCA", "SCA", true), ("FCA", "FCA", true), ("HCA", "HCA", true),
    ("QCA", "QCA", false), ("WCC", "WCC", false), ("KZD", "KZD", false), ("KZP", "KZP", false),
    ("ECG", "ECG", false), ("GP", "GP", false), ("GJ", "GJ", false), ("FB", "FB", false),
    ("CC", "CC", false), ("HC", "HC", false), ("FC", "FC", false), ("PC", "PC", false),
    ("HL", "HL", false), ("CA", "CA", true),
];

pub(crate) fn is_court_tag(tok: &str) -> bool {
    COURT_TAGS.iter().any(|&(t, _, _)| t == tok)
}

/// Extract an explicit court-level parenthetical or trailing tag from a reference (`Kirkinis (SCA)`,
/// `Oakes (ONCA)`, `Kloubakov CA`) so it resolves only to a matching court decision.
pub(crate) fn explicit_court_tag(text: &str) -> Option<&'static str> {
    if text.contains('(') {
        if let Some(found) = COURT_TAGS.iter().find_map(|&(tok, norm, _)| has_wrapped_ascii(text, b'(', tok, b')', false).then_some(norm)) {
            return Some(found);
        }
    }
    if !text.as_bytes().windows(2).any(|w| w[0].is_ascii_uppercase() && w[1].is_ascii_uppercase()) {
        return None;
    }
    for &(tok, norm, _) in COURT_TAGS.iter().filter(|&&(_, _, ok)| ok) {
        let mut start = 0;
        while let Some(rel) = text[start..].find(tok) {
            let (abs, end) = (start + rel, start + rel + tok.len());
            if abs > 2 && text.as_bytes()[abs - 1] == b' '
                && (end == text.len() || matches!(text.as_bytes()[end], b' ' | b',' | b'.' | b';' | b')' | b':'))
            {
                return Some(norm);
            }
            start = end;
        }
    }
    None
}

fn candidate_matches_court_tag(candidate: &Citation, tag: &str) -> bool {
    // Only filter Case candidates that carry an explicit court/neutral-citation court identity.
    if candidate.authority != crate::Authority::Case {
        return true;
    }
    let full = candidate.full_span.text.as_str();
    let core = candidate.span.text.as_str();
    let court_text = candidate.fields.court_text.as_deref().unwrap_or("");
    let is_neutral = candidate.format == Some(crate::Format::Neutral);
    if court_text.is_empty() && candidate.court.is_none() && !is_neutral && parenthetical_court_abbrev(full).is_none() {
        return true;
    }
    let matches_str = |s: &str| {
        s.as_bytes().get(s.len().saturating_sub(tag.len())..).is_some_and(|t| t.eq_ignore_ascii_case(tag.as_bytes()))
            || has_wrapped_ascii(s, b'(', tag, b')', true)
            || has_wrapped_ascii(s, b' ', tag, b' ', true)
            || (tag == "CA" && crate::text::contains_ascii_ci(s, b"CA"))
            || (tag == "HC" && (crate::text::contains_ascii_ci(s, b"HC") || crate::text::contains_ascii_ci(s, b"HIGH COURT")))
    };
    matches_str(court_text)
        || candidate.court.as_ref().is_some_and(|c| matches_str(&c.id) || matches_str(&c.text))
        || (is_neutral && crate::text::contains_ascii_ci(core, tag.as_bytes()))
        || has_wrapped_ascii(full, b'(', tag, b')', true)
        || has_wrapped_ascii(full, b' ', tag, b' ', true)
}

/// Detect a parenthetical court abbreviation like `(GP)`, `(WCC)`, `(SCA)`, `(ONCA)` in a full citation.
pub(crate) fn parenthetical_court_abbrev(text: &str) -> Option<&str> {
    let mut rest = text;
    while let Some((_, after)) = rest.split_once('(') {
        let Some((inner, tail)) = after.split_once(')') else { break };
        if (2..=6).contains(&inner.len())
            && inner.bytes().all(|b| b.is_ascii_uppercase())
            && !matches!(inner, "RF" | "PTY" | "LTD" | "INC" | "PLC" | "NO" | "RE" | "SA" | "UK" | "US" | "EU" | "UN" | "ED")
        {
            return Some(inner);
        }
        rest = tail;
    }
    None
}

/// Four-digit enactment years (1600..=2099) written as whole numeric tokens in `value`.
pub(super) fn explicit_years(value: &str) -> Vec<u16> {
    value.split(|c: char| !c.is_ascii_digit())
        .filter(|tok| tok.len() == 4)
        .filter_map(|tok| tok.parse::<u16>().ok())
        .filter(|&yr| (1600..=2099).contains(&yr))
        .collect()
}

/// Whether a yearless statute reference is immediately contrasted with a dated version of the
/// same title ("s. 91(24) of the British North America Act or as offending the British North America Act, 1930").
pub(super) fn contrasts_with_dated_version(text: Option<&str>, end: usize, name: &str) -> bool {
    let Some(after) = text.and_then(|t| t.get(end..crate::text::line_window_end(t, end, 72))) else {
        return false;
    };
    let after_trim = after.trim_start_matches([' ', '\t', ',']);
    if !(after_trim.starts_with("or ") || after_trim.starts_with("as opposed to "))
        || explicit_years(after_trim).is_empty()
    {
        return false;
    }
    let hw = words(name);
    let after_words = words(after_trim);
    hw.len() >= 2 && after_words.windows(hw.len()).any(|w| w == hw.as_slice())
}

/// Compare a two-party case name (`A v B`) against every case candidate of `authority`:
/// `Match` when both sides match a candidate's left/right of `v`, `Mismatch` when every two-party
/// candidate contradicts it, and `None` otherwise.
fn two_party_status(
    hint_words: &[String], authority: usize, candidates: &[(usize, usize)], resolver: &Resolver<'_, '_>,
) -> TwoParty {
    let Some(v_pos) = hint_words.iter().position(|w| w == "v") else { return TwoParty::None };
    let (left, right) = (&hint_words[..v_pos], &hint_words[v_pos + 1..]);
    if left.is_empty() || right.is_empty() { return TwoParty::None; }
    let side_ok = |q: &[String], c: &[String]| q.iter().any(|w| w.len() >= 2 && c.contains(w)) || (q.len() == 1 && c.contains(&q[0]));
    let mut saw_two_party_case = false;
    for &(_, pos) in candidates.iter().filter(|&&(auth, pos)| auth == authority && resolver.citations[pos].authority == crate::Authority::Case) {
        for name_w in resolver.name_words(pos) {
            let Some(cv) = name_w.iter().position(|w| w == "v") else { continue };
            saw_two_party_case = true;
            if side_ok(left, &name_w[..cv]) && side_ok(right, &name_w[cv + 1..]) {
                return TwoParty::Match;
            }
        }
    }
    if saw_two_party_case { TwoParty::Mismatch } else { TwoParty::None }
}
