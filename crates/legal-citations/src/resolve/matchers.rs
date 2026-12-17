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
    /// else its own words where they open it, or else from the end of the prior citation (or part start) to its end.
    fn supra_clause(&self, part: &'a SourcePart, positions: &[(usize, usize)], position: usize) -> &'a str {
        let (citation, own) = (&self.citations[position], &self.citations[position].full_span);
        let opened = citation.style.is_some() || own.text.get(..short_forms::supra_position(&own.text).unwrap_or(0))
            .is_some_and(|before| before.chars().any(|c| c.is_alphanumeric() || c == '('));
        if opened { return &own.text; }
        if positions.len() == 1 { return &part.text; }
        let at = positions.iter().position(|&(_, other)| other == position).expect("the part's citation");
        let start = at.checked_sub(1).map_or(part.start, |b| self.citations[positions[b].1].full_span.end).min(own.start);
        self.text.and_then(|text| text.get(start..own.end)).unwrap_or(&own.text)
    }

    pub(super) fn part_supra(&self, part: &'a SourcePart, positions: &[(usize, usize)], registry: &[ReferenceSource],
        sequence: u32, position: Option<usize>) -> Found {
        let text = position.map_or(part.text.as_str(), |p| self.supra_clause(part, positions, p));
        self.resolve_supra_text(text, registry, Some(sequence), position)
    }

    /// Whether the citation is the subsequent history of a citation earlier in its note.
    pub(super) fn is_history(&self, note: usize, before: usize, index: usize) -> bool {
        self.history_heads.get(&index).is_some_and(|heads| {
            heads.iter().any(|&p| self.note_of[p] == Some(note) && self.citations[p].span.start < before)
        })
    }

    /// Whether a part names a source rather than plain prose.
    pub(super) fn is_source(&self, part: &SourcePart, positions: &[(usize, usize)], fields: &crate::source::SourceFields) -> bool {
        positions.iter().any(|&(_, p)| self.citations[p].form != Form::Unknown)
            || fields.kind != "other" || !fields.short_form.is_empty() || !part.anchors.is_empty()
            || !fields.page_pinpoints.is_empty() || !fields.pinpoint_fragments.is_empty()
            || (!fields.link_candidate.is_empty() && fields.link_candidate != "other")
            || short_forms::names_year(&part.text)
    }

    /// A supra read from `text` against `registry`.
    pub(super) fn resolve_supra_text(&self, text: &str, registry: &[ReferenceSource], sequence: Option<u32>, at: Option<usize>) -> Found {
        let (notes, linking) = (short_forms::written_notes(text), self.linking);
        let written = notes.first().copied();
        let named = || {
            let hint = short_forms::reading_hints(text).into_iter().next().unwrap_or_default();
            match short_forms::resolve_name(&hint, registry) {
                (Some(target), "exact_sf" | "bracket_definition") => Some(target),
                _ => None,
            }
        };
        let pins = at.map(|p| self.citations[p].pinpoints.clone()).unwrap_or_default();
        let fits = |e: &ReferenceSource| e.target.is_none_or(|t| e.part.is_some_and(|p| !self.citation_part(p)) || self.locator_fits(&pins, &t, true));
        let prefers = |e: &ReferenceSource| e.target.is_none_or(|t| self.locator_fits(&pins, &t, false));
        let fits: Option<&dyn Fn(&ReferenceSource) -> bool> = (linking.locators && !pins.is_empty()).then_some(&fits);
        let prefers: Option<&dyn Fn(&ReferenceSource) -> bool> = (linking.locators && !pins.is_empty()).then_some(&prefers);
        if let (Some(number), Some(notes)) = (written, self.notes) {
            let carrying = notes.iter().filter(|n| u64::from(n.number) == number && sequence.is_none_or(|s| n.sequence == s)).count();
            if carrying == 0 { if let Some(target) = named() { return (Some(target), "named_short_form", written); } }
            if carrying != 1 { return (None, if carrying == 0 { "note_out_of_range" } else { "ambiguous_note" }, written); }
        }
        let scoped: Vec<_> = registry.iter().filter(|e| written.is_none() || sequence.is_none_or(|s| e.sequence.is_none_or(|o| o == s))).collect();
        let matching = short_forms::Matching {
            matching: linking.name_matching, descriptive: linking.descriptive_names, document: registry,
            short_forms: linking.short_forms, fits, prefers, best_fit: linking.note_best_fit,
            body: at.filter(|_| linking.body_names).and_then(|p| self.body_clause(p)),
        };
        let drift_check = |target: Target| -> Option<bool> {
            let written = written.filter(|_| linking.confirmed_drift)?;
            if scoped.iter().any(|e| e.in_note(written) && e.target == Some(target)) { return None; }
            let drifted = self.drift.zip(i64::try_from(written).ok()).map(|(d, w)| w + d);
            Some(drifted.is_some_and(|n| scoped.iter().any(|e| e.note.is_some_and(|o| i64::from(o) == n) && e.target == Some(target))))
        };
        let (strict, reason) = short_forms::resolve_supra(text, written, &scoped, sequence, &matching);
        if let Some(target) = strict {
            return match drift_check(target) {
                Some(true) => (Some(target), "note_drift", written),
                Some(false) => (None, "unconfirmed_note_drift", written),
                None => (Some(target), reason, written),
            };
        }
        if linking.party_names && reason != "locator_conflict" {
            if let Some(auth) = self.party_named(text) { return (Some(Target::Authority(auth)), "party_name", written); }
        }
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

    /// Whether a reference with `pins` can sit in `target` (`strict` refuses only impossible links).
    pub(super) fn locator_fits(&self, pins: &[crate::Pinpoint], target: &Target, strict: bool) -> bool {
        let Some(pin) = pins.first() else { return true };
        match target {
            Target::Authority(auth) => self.authority_members.get(auth).is_none_or(|g| {
                g.iter().any(|&p| self.citation_fits(pin, &self.citations[p], strict))
            }),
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
        let (number, case, article) = (pin.first.parse::<u64>().ok(), citation.authority == A::Case, citation.authority == A::Journal);
        match pin.kind {
            K::Section | K::Subsection if case => pin.span.text.trim_start().starts_with('§'),
            K::Section | K::Subsection => (strict || !article)
                && (!citation.authority.is_legislation()
                    || (!matches!(citation.authority, A::CourtRule | A::Treaty) && !citation_title_has_any(citation, &["directive", "rules"])))
                && (self.extents.is_empty() || {
                    let annual = citation.fields.series.as_deref()
                        .and_then(|s| crate::key::selected_series(citation, crate::registry::registry(), s))
                        .is_some_and(|s| s.kind() == crate::registry::SeriesKind::AnnualStatutes);
                    let num = pin.first.split(|c: char| !c.is_ascii_digit()).next().and_then(|d| d.parse::<u64>().ok());
                    let secs = num.filter(|_| !annual).and_then(|_| self.extent(citation)).and_then(|e| e.sections);
                    !matches!((num, secs), (Some(n), Some([lo, hi])) if !(lo..=hi).contains(&n))
                }),
            K::Rule | K::Order | K::Regulation => !case && (strict || !article)
                && (!citation.authority.is_legislation()
                    || matches!(citation.authority, A::CourtRule | A::Regulation)
                    || citation_title_has_any(citation, &["rule", "rules", "regulation", "regulations", "order", "procedure"])),
            K::Article => !case && (strict || !article)
                && (!citation.authority.is_legislation()
                    || matches!(citation.authority, A::Constitution | A::Treaty)
                    || citation.format == Some(F::Code)
                    || citation.language.as_deref() == Some("fr")
                    || citation_title_has_any(citation, &[
                        "constitution", "charter", "charte", "convention", "treaty", "protocol", "covenant",
                        "directive", "regulation", "regulations", "code", "statute", "articles", "loi", "order", "law",
                    ])),
            K::Schedule | K::Clause | K::Division | K::Recital | K::Item | K::Preamble => !case && (strict || !article),
            K::Part | K::Chapter => !case,
            K::Paragraph => {
                if (article && !strict) || (citation.authority.is_legislation() && citation.authority != A::CourtRule && number.is_some()) {
                    return false;
                }
                !matches!((number, self.extent(citation).and_then(|e| e.paragraphs)), (Some(p), Some(last)) if p > last)
            }
            K::Page => {
                if (citation.authority.is_legislation() && (!strict || !matches!(citation.format, Some(F::StatuteVolume | F::RegulationSeries | F::Code))))
                    || (!strict && case && matches!(citation.format, Some(F::Neutral | F::CanLii)))
                { return false; }
                let first = citation.fields.page.as_deref().and_then(|p| p.parse::<u64>().ok());
                match (number, first) {
                    (Some(page), Some(first)) if citation.format == Some(F::Reporter) || article => {
                        let extent = self.extent(citation);
                        if page < first {
                            let unpaged = citation.pinpoints.iter().any(|o| o.kind == K::Page && o.first.parse::<u64>().is_ok_and(|n| n < first));
                            let paras = extent.as_ref().and_then(|e| e.paragraphs);
                            return unpaged || case && paras.map_or(strict && page <= 150, |last| page <= last);
                        }
                        extent.and_then(|e| e.last_page).map_or(!case || page <= first + LONGEST_REPORT, |last| page <= last)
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

    /// Whether a note part is its citations and little else.
    pub(super) fn citation_part(&self, part_idx: usize) -> bool {
        if let Some(cached) = self.citation_part_cache.borrow()[part_idx] { return cached; }
        let part = &self.source_parts[part_idx];
        let letters = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).count();
        let mut cited = 0;
        self.for_each_part_citation(part_idx, |c| {
            if c.form == Form::Full && part.start <= c.full_span.start && c.full_span.end <= part.end { cited += letters(&c.full_span.text); }
        });
        let total = letters(&part.text);
        let result = cited > 0 && total.saturating_sub(cited) <= 20.max(total / 4);
        self.citation_part_cache.borrow_mut()[part_idx] = Some(result);
        result
    }

    /// What the host knows of a citation's work by its own or canonical key.
    fn extent(&self, citation: &Citation) -> Option<crate::Extent> {
        if self.extents.is_empty() && !crate::extents::any_registered() { return None; }
        let find = |key: &str| self.extents.iter().find(|e| e.key == key).cloned().or_else(|| crate::extents::registered(key));
        let own = if citation.alias.is_some() { crate::key::key_in(citation, crate::registry::registry()) } else { citation.key.clone() };
        let written = own.as_deref().and_then(find);
        let identity = citation.key.as_deref().filter(|k| own.as_deref() != Some(*k)).and_then(find);
        match (written, identity) {
            (Some(w), id) => Some(crate::Extent { paragraphs: w.paragraphs.or(id.and_then(|e| e.paragraphs)), ..w }),
            (None, id) => id.map(|e| crate::Extent { last_page: None, ..e }),
        }
    }

    /// Resolve a bare locator to its unique fitting statute via name, implied ibid, body clause, or principal statute.
    pub(super) fn bare_locator_target(&self, position: usize, history: &History) -> (Option<Target>, &'static str) {
        let citation = &self.citations[position];
        let statute = |target: &Target| matches!(target, Target::Authority(i)
            if self.position_of(*i).is_some_and(|p| self.citations[p].authority.is_legislation())
                && self.locator_fits(&citation.pinpoints, target, true));
        if let Some(name) = citation.short_name.as_deref() {
            let target = short_forms::resolve_named(name, &history.records).filter(|t| statute(t));
            return (target, if target.is_some() { "bare_locator_named" } else { "bare_locator_unmatched" });
        }
        let implied = self.linking.implied_ibid.then(|| {
            let start = citation.span.start;
            let before = self.note_of[position].and_then(|note| {
                self.note_citations[note].iter().copied().filter(|&o| {
                    o != position && self.done[o] && !is_bare_locator(&self.citations[o]) && self.citations[o].span.end <= start
                }).max_by_key(|&o| self.citations[o].span.start)
            });
            before.map_or_else(|| history.previous_note_sources.iter().rev().find_map(|&t| t), |o| self.resolved[o])
        }).flatten().filter(|t| statute(t));
        let named = self.linking.body_names.then(|| self.body_clause(position)).flatten().and_then(|clause| {
            let targets: std::collections::HashSet<Target> = history.records.iter().filter(|r| {
                r.short_form.iter().chain(&r.names).map(|n| n.split(',').next().unwrap_or("").trim())
                    .filter(|n| n.chars().filter(|c| c.is_alphabetic()).count() >= 4)
                    .any(|n| has_words(clause, n))
            }).filter_map(|r| r.target).filter(|t| statute(t)).collect();
            (targets.len() == 1).then(|| targets.into_iter().next()).flatten()
        });
        match (implied, named) {
            (Some(i), Some(n)) if i != n => (None, "bare_locator_conflict"),
            (Some(i), _) => (Some(i), "implied_ibid"),
            (None, Some(n)) => (Some(n), "bare_locator_body"),
            (None, None) => match self.principal_statute(position).filter(|_| self.linking.principal_statute && self.stands_alone(position)) {
                Some(t) if statute(&t) => (Some(t), "principal_statute"),
                _ => (None, "bare_locator_unresolved"),
            },
        }
    }

    /// Whether a locator stands alone in its clause with no unparsed work name before it.
    pub(super) fn stands_alone(&self, position: usize) -> bool {
        let Some(text) = self.text else { return false };
        let start = self.citations[position].span.start;
        let Some(before) = text.get(crate::text::window_start(text, start, 120)..start) else { return false };
        before.rsplit(['.', ';', ':', '(', ')', '\n']).next().unwrap_or("")
            .split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).all(|w| {
                crate::text::matches_ascii_ci(w, &["see", "also", "cf", "and", "or", "under", "at", "in", "of", "to"])
                    || (!w.chars().next().is_some_and(char::is_uppercase) && !w.eq_ignore_ascii_case("ibid"))
            })
    }

    /// The statute cited >= 3 times and >= 2x as often as the runner-up.
    fn principal_statute(&self, _position: usize) -> Option<Target> {
        let (mut first, mut second) = (None::<(Target, usize)>, 0usize);
        for (&target, &count) in &self.leg_target_counts {
            if first.is_none_or(|(_, best)| count > best) {
                if let Some((_, best)) = first { second = second.max(best); }
                first = Some((target, count));
            } else if count > second { second = count; }
        }
        first.filter(|&(_, count)| count >= 3 && count >= 2 * second).map(|(t, _)| t)
    }

    /// The sentence clause of body text before a note's anchor marker.
    fn body_clause(&self, at: usize) -> Option<&'a str> {
        let (text, notes) = (self.text?, self.notes?);
        let anchor = notes[self.note_of[at]?].anchor?;
        if anchor > text.len() || !text.is_char_boundary(anchor) { return None; }
        let floor = crate::text::window_start(text, anchor, 400);
        let floor = notes.iter().filter_map(|n| n.anchor).filter(|&o| o < anchor).max().map_or(floor, |o| o.max(floor));
        Some(&text[crate::find::styled_floor(text, floor, anchor)..anchor])
    }

    /// Unique earlier decision whose party contains the supra's name words.
    fn party_named(&self, text: &str) -> Option<usize> {
        let hint = short_forms::reading_hints(text).into_iter().next().unwrap_or_else(|| short_forms::supra_hint(text, true));
        let wanted = words(&hint);
        if wanted.is_empty() || crate::find::generic_party_words(&wanted) { return None; }
        let mut found = Vec::new();
        for (position, c) in self.citations.iter().enumerate() {
            if c.form != Form::Full || c.authority != crate::Authority::Case || !self.done[position] { continue; }
            let p = c.parties.as_ref();
            let named = [p.and_then(|p| p.plaintiff.as_deref()), p.and_then(|p| p.defendant.as_deref())]
                .into_iter().flatten().any(|party| contains_words(&words(party), &wanted));
            if named && !found.contains(&self.full_authority[position]) { found.push(self.full_authority[position]); }
        }
        match found.as_slice() { [auth] => Some(*auth), _ => None }
    }

    /// Whether a body-text citation is subordinate as subsequent history or inside an explanatory parenthetical.
    pub(super) fn is_subordinate_body_citation(&self, position: usize, previous: Option<usize>) -> bool {
        if self.note_of[position].is_some() { return false; }
        let citation = &self.citations[position];
        if self.history_targets.contains(&citation.index) { return true; }
        if let Some(group) = citation.parallel_group {
            if let Some(&head) = self.parallel_heads.get(&group).filter(|&&h| h < position) {
                let prev_before = (0..head).rev().find(|&o| self.note_of[o].is_none() && self.citations[o].parallel_group != Some(group));
                if self.is_subordinate_body_citation(head, prev_before) { return true; }
            }
        }
        if let Some(before) = self.text.and_then(|t| t.get(crate::text::window_start(t, citation.span.start, 240)..citation.span.start)) {
            let para = &before[crate::text::rfind_blank_line_end(before).unwrap_or(0)..];
            if para.as_bytes().contains(&b'(') {
                let mut depth = 0i32;
                let open = para.char_indices().rev().find_map(|(idx, ch)| match ch {
                    ')' => { depth += 1; None }
                    '(' if depth == 0 => Some(idx),
                    '(' => { depth -= 1; None }
                    _ => None,
                });
                const PAREN_LEADS: [&str; 8] = ["citing ", "quoting ", "quoted in ", "cited in ", "relying on ", "see also ", "accord ", "discussed in "];
                if open.is_some_and(|o| crate::text::starts_ascii_ci(para[o + 1..].trim_start(), &PAREN_LEADS)) { return true; }
            }
        }
        let (Some(prev), Some(text)) = (previous, self.text) else { return false };
        let (prev_end, prev_core_end, start) = (self.citations[prev].full_span.end, self.citations[prev].span.end, citation.span.start);
        if prev_core_end <= start && start < prev_end
            && text.get(prev_core_end..start).filter(|s| !crate::text::has_blank_line(s))
                .is_some_and(|inner| inner.bytes().fold(0i32, |d, b| match b { b'(' => d + 1, b')' => (d - 1).max(0), _ => d }) > 0)
        { return true; }
        let Some(gap) = text.get(prev_end..start).filter(|g| prev_end <= start && g.len() <= 1200 && !crate::text::has_blank_line(g)) else { return false };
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
        let (mut depth, mut chars) = (0i32, gap.char_indices().peekable());
        let mut alpha_run = prev_full.chars().rev().take_while(|c| c.is_alphabetic()).count();
        let mut ended_paren_or_digit = prev_full.chars().last().is_some_and(|c| c == ')' || c.is_ascii_digit());
        while let Some((_, ch)) = chars.next() {
            match ch {
                '(' => { depth += 1; alpha_run = 0; ended_paren_or_digit = false; }
                ')' => { depth = (depth - 1).max(0); alpha_run = 0; ended_paren_or_digit = true; }
                ';' if depth == 0 => return false,
                '.' if depth == 0 => {
                    if chars.peek().is_none_or(|&(_, n)| n.is_whitespace()) && (ended_paren_or_digit || alpha_run >= 2) { return false; }
                    (alpha_run, ended_paren_or_digit) = (0, false);
                }
                _ if ch.is_alphabetic() => { alpha_run += 1; ended_paren_or_digit = false; }
                _ if ch.is_ascii_digit() => { alpha_run = 0; ended_paren_or_digit = true; }
                _ => { alpha_run = 0; ended_paren_or_digit = false; }
            }
        }
        depth > 0
    }

    /// Decision in `target`'s subsequent-history chain whose court is named in parentheses in `text`.
    pub(super) fn history_named(&self, target: &Target, text: &str) -> Option<Target> {
        let Target::Authority(auth) = target else { return None };
        let own = (!self.history_targets.is_empty() && text.contains('(')).then(|| self.authority_members.get(auth).map(Vec::as_slice)).flatten()?;
        let heads: Vec<usize> = own.iter().filter_map(|&p| self.history_heads.get(&self.citations[p].index)).flatten().copied().collect();
        if heads.is_empty() && !own.iter().any(|&p| !self.citations[p].history.is_empty()) { return None; }
        let named = |c: &Citation| c.court.iter().flat_map(court_spellings).any(|ct| has_wrapped_ascii(text, b'(', &ct, b')', false));
        let mut found = Vec::new();
        for &p in own.iter().chain(&heads) {
            let hist = self.citations[p].history.iter().filter_map(|h| h.target.and_then(|i| self.position_of(i)));
            for pos in std::iter::once(p).chain(hist) {
                if named(&self.citations[pos]) { found.push(self.full_authority[pos]); }
            }
        }
        found.sort_unstable();
        found.dedup();
        match found.as_slice() { [one] if one != auth => Some(Target::Authority(*one)), _ => None }
    }

    pub(super) fn previous_citation(&self, position: usize, previous: Option<usize>) -> (Option<Target>, &'static str) {
        let Some(previous) = previous else { return (None, "ibid_no_previous") };
        let Some(link) = self.resolved[previous] else { return (None, "ibid_after_unresolved") };
        let prev_end = self.citations[previous].full_span.end.max(self.citations[previous].span.end);
        let between = self.text.and_then(|t| t.get(prev_end..self.citations[position].span.start));
        let between_named = |b: &str| !super::ibid_names_in(b).is_empty();
        if let (Some(ci), Some(pi), Some(notes)) = (
            self.note_of.get(position).copied().flatten(), self.note_of.get(previous).copied().flatten(), self.notes,
        ) {
            let (cn, pn) = (&notes[ci], &notes[pi]);
            let gap_note = cn.number != u32::MAX && pn.number != u32::MAX && cn.number > pn.number.saturating_add(1)
                && notes.iter().any(|n| n.sequence == cn.sequence && n.number > pn.number && n.number < cn.number);
            if cn.sequence != pn.sequence || gap_note { return (None, "ibid_note_gap"); }
            if ci == pi && between.is_some_and(between_named) { return (None, "ibid_named_unmatched"); }
        } else if self.note_of.get(position).copied().flatten().is_none() {
            if !self.linking.implied_ibid && self.citations[position].span.text.trim().trim_end_matches('.').eq_ignore_ascii_case("as above") {
                return (None, "ibid_prose_as_above");
            }
            let gap = self.citations[position].span.start.saturating_sub(prev_end);
            if gap > if !self.linking.implied_ibid { 600 } else { 1_200 } { return (None, "ibid_too_far"); }
            if let Some(between) = between {
                if gap > 400 && crate::text::has_blank_line(between) { return (None, "ibid_paragraph_gap"); }
                let has_para = |sep: &str| between.split(sep).skip(1).filter(|s| !s.trim().is_empty()).nth(1).is_some();
                if has_para("\n\n") || has_para("\r\n\r\n") { return (None, "ibid_intervening_paragraph"); }
                let (mut prev_num_line, mut bracket_notes) = (false, 0u8);
                for line in between.split('\n').skip(1) {
                    if prev_num_line { return (None, "ibid_intervening_note_line"); }
                    let t = line.trim();
                    if t.strip_prefix('[').and_then(|s| s.split_once(']'))
                        .is_some_and(|(num, _)| (1..=4).contains(&num.len()) && num.bytes().all(|b| b.is_ascii_digit()))
                    {
                        bracket_notes = bracket_notes.saturating_add(1);
                        if bracket_notes >= 2 { return (None, "ibid_intervening_note_line"); }
                    }
                    let d = t.bytes().take_while(u8::is_ascii_digit).count();
                    if (1..=4).contains(&d) && t[d..].trim_start_matches(['.', ')', ' ', '\t']).len() >= 8 { prev_num_line = true; }
                }
                if !self.linking.implied_ibid && position == previous + 1 && crate::source::has_intervening_authority(between) {
                    return (None, "ibid_intervening_authority");
                }
                if between_named(between) { return (None, "ibid_named_unmatched"); }
                let tail = between.rsplit('\n').next().unwrap_or("").trim_start();
                let d = tail.bytes().take_while(u8::is_ascii_digit).count();
                let opens_note = (1..=4).contains(&d) && tail[d..].trim_matches(|c: char| matches!(c, '.' | ')' | ' ' | '\t')).is_empty();
                if !self.linking.implied_ibid && opens_note && crate::text::has_blank_line(between) {
                    if let Some(text) = self.text {
                        let para_start = crate::text::rfind_blank_line_end(&text[..self.citations[previous].span.start]).unwrap_or(0);
                        if (0..previous).rev().take_while(|&i| self.citations[i].span.start >= para_start)
                            .any(|i| self.resolved[i].is_some_and(|other| other != link))
                        { return (None, "ibid_after_multiple"); }
                    }
                }
            }
        }
        let citation = &self.citations[position];
        if !self.locator_fits(&citation.pinpoints, &link, true) { return (None, "ibid_locator_mismatch"); }
        let mut fallback = [0usize; 1];
        let target_positions: &[usize] = match &link {
            Target::Authority(a) => self.authority_members.get(a).map(Vec::as_slice)
                .unwrap_or_else(|| self.position_of(*a).map_or(&[], |at| { fallback[0] = at; &fallback })),
            Target::Source(_) => &[],
        };
        if citation.pinpoints.first().is_none_or(|p| p.kind == crate::PinpointKind::Page)
            && target_positions.iter().any(|&at| is_us(&self.citations[at]))
        {
            let pin = citation.fields.pin_cite.as_ref().or_else(|| citation.pinpoints.first().map(|p| &p.span));
            if target_positions.iter().filter(|&&at| is_us(&self.citations[at])).all(|&at| {
                let t = &self.citations[at];
                invalid_id_pin(t.authority == crate::Authority::Case && t.format == Some(crate::Format::Reporter),
                    t.fields.page.as_deref(), pin.map(|p| p.text.as_str()))
            }) { return (None, "ibid_invalid_pinpoint"); }
        }
        (Some(link), "ibid_previous")
    }

    pub(super) fn by_name(&self, position: usize, hint: Option<String>, registry: &[ReferenceSource]) -> (Option<usize>, &'static str) {
        let Some(hint) = hint else { return (None, "no_hint") };
        const GENERIC_HINTS: &[&str] = &[
            "act", "the act", "code", "the code", "rules", "the rules", "rule", "regulation", "regulations",
            "statute", "ordinance", "order", "bill", "according to", "see", "see also", "cf", "compare",
            "supra", "infra", "above", "below", "cited above", "cited below", "ltd", "ltd.", "inc", "inc.",
            "corp", "corp.", "co", "co.", "llc", "llp", "ors", "ors.", "anr", "anr.", "pvt", "pvt.", "brief",
        ];
        if GENERIC_HINTS.iter().any(|g| hint.trim().eq_ignore_ascii_case(g)) { return (None, "generic_hint"); }
        let hint_trimmed = hint.trim().trim_matches(|c: char| !c.is_alphanumeric());
        let bare_caps = (2..=5).contains(&hint_trimmed.len()) && hint_trimmed.chars().all(|c| c.is_ascii_uppercase());
        let is_leg_ref = self.citations[position].authority.is_legislation();
        if !self.linking.short_forms && !is_leg_ref && bare_caps
            && !registry.iter().any(|e| e.short_form.as_deref().is_some_and(|sf| sf.eq_ignore_ascii_case(hint_trimmed)))
        { return (None, "bare_abbrev_hint"); }
        let ref_court_tag = explicit_court_tag(&self.citations[position].full_span.text);
        let filtered: Vec<_>;
        let base: &[(usize, usize)] = if is_leg_ref { &self.done_leg_or_unknown } else { &self.done_full };
        let candidates: &[(usize, usize)] = if ref_court_tag.is_none() {
            base
        } else {
            filtered = base.iter().copied().filter(|&(_, o)| {
                o != position && ref_court_tag.is_none_or(|t| candidate_matches_court_tag(&self.citations[o], t))
            }).collect();
            &filtered
        };
        let (target, reason) = self.name_in_registry(&hint, registry, candidates, true);
        let (target, reason) = if target.is_none() && is_leg_ref && matches!(reason, "no_match" | "safe_name_abstain" | "ambiguous_name") {
            match self.year_qualified_legislation(position, &hint, candidates) {
                UniqueAuth::One(a) => (Some(a), "name_only"),
                UniqueAuth::Many => (None, "ambiguous_name"),
                UniqueAuth::None => (target, reason),
            }
        } else { (target, reason) };
        if let Some(authority) = target {
            let hint_years = explicit_years(&hint);
            if !hint_years.is_empty() && is_leg_ref {
                let cand_years: Vec<u16> = candidates.iter().filter(|&&(a, _)| a == authority).flat_map(|&(_, o)| {
                    let c = &self.citations[o];
                    explicit_years(c.style.as_ref().map_or("", |s| s.text.as_str())).into_iter().chain(explicit_years(&c.span.text))
                }).collect();
                if !cand_years.is_empty() && !hint_years.iter().any(|hy| cand_years.contains(hy)) {
                    return (None, "legislation_year_mismatch");
                }
            }
            if is_leg_ref && !self.linking.short_forms && bare_caps {
                let (mut explicit_sf, mut style_word, mut has_other_sf) = (false, false, false);
                for &(_, o) in candidates.iter().filter(|&&(a, _)| a == authority) {
                    let c = &self.citations[o];
                    if let Some(sf) = c.explicit_short_name.as_deref() { has_other_sf = true; explicit_sf |= sf.eq_ignore_ascii_case(hint_trimmed); }
                    let title = c.style.as_ref().map_or(c.span.text.as_str(), |s| s.text.as_str());
                    style_word |= title.split_whitespace().any(|w| w.eq_ignore_ascii_case(hint_trimmed));
                }
                if !explicit_sf && !style_word && has_other_sf { return (None, "bare_abbrev_hint"); }
            }
            if !self.linking.name_matching && is_leg_ref
                && !hint.as_bytes().windows(4).any(|w| matches!(w[0], b'1' | b'2') && w.iter().all(u8::is_ascii_digit))
            {
                fn stem(w: &str) -> &str { w.strip_suffix('s').filter(|s| s.len() >= 4).unwrap_or(w) }
                let mut norm_hw = words(&hint);
                super::authorities::normalize_leg_words(&mut norm_hw);
                let exact_base = (norm_hw.len() >= 2).then(|| norm_hw.join(" "));
                let auth_exact = exact_base.as_deref().is_some_and(|eb| {
                    self.authority_members.get(&authority).into_iter().flatten()
                        .any(|&p| super::authorities::legislation_base_title(&self.citations[p]).as_deref() == Some(eb))
                });
                let hw: Vec<String> = words(&hint).into_iter().filter(|w| w.len() >= 3 && !matches!(w.as_str(), "the" | "and" | "for")).collect();
                if hw.len() >= 2 {
                    let has_competing = self.done_leg_full.iter().any(|&o| {
                        self.full_authority[o] != authority && self.citations[o].span.start < self.citations[position].span.start
                            && (!auth_exact || super::authorities::legislation_base_title(&self.citations[o]).as_deref().is_none_or(|b| Some(b) == exact_base.as_deref()))
                            && self.name_words(o).iter().any(|nw| hw.iter().all(|h| nw.iter().any(|w| stem(w) == stem(h))))
                    });
                    if has_competing || contrasts_with_dated_version(self.text, self.citations[position].full_span.end.max(self.citations[position].span.end), &hint) {
                        return (None, "ambiguous_statute_version");
                    }
                }
            }
            if !self.citations[position].pinpoints.is_empty() && !self.locator_fits(&self.citations[position].pinpoints, &Target::Authority(authority), true) {
                return (None, "name_locator_mismatch");
            }
            return (Some(authority), reason);
        }
        if reason != "no_match" { return (None, reason); }
        if self.notes.is_some() && self.note_of.get(position).copied().flatten().is_none() {
            let hint_words = words(&hint);
            if !hint_words.is_empty() && !crate::find::generic_party_words(&hint_words) {
                let noted_map = self.noted_full_by_words.get_or_init(|| {
                    let mut map: std::collections::HashMap<Vec<String>, Vec<(usize, usize)>> = std::collections::HashMap::new();
                    for (o, c) in self.citations.iter().enumerate() {
                        if self.note_of.get(o).copied().flatten().is_some() && c.form == Form::Full && !cites_record(c) {
                            for nw in self.name_words(o) { map.entry(nw.clone()).or_default().push((self.full_authority[o], o)); }
                        }
                    }
                    map
                });
                if let Some(entries) = noted_map.get(&hint_words) {
                    if let UniqueAuth::One(a) = collect_unique_auth(entries.iter().copied()
                        .filter(|&(_, o)| o != position && ref_court_tag.is_none_or(|t| candidate_matches_court_tag(&self.citations[o], t)))
                        .map(|(a, _)| a))
                    { return (Some(a), "name_only"); }
                }
            }
        }
        (None, reason)
    }

    /// Refuse loose token-subset matches where a statute/rule short name drops a core distinguishing modifier.
    fn legislation_modifier_mismatch(&self, hint: &str, authority: usize, candidates: &[(usize, usize)]) -> bool {
        let hint_words = words(hint);
        if hint_words.is_empty() { return false; }
        let hint_amend = hint_words.iter().any(|w| matches!(w.as_str(), "amendment" | "amending" | "bill" | "bills"));
        if hint_words.len() < 2 || !hint_words.last().is_some_and(|w| is_leg_inst_word(w)) {
            let trimmed = hint.trim().trim_matches(|c: char| !c.is_alphanumeric());
            if hint_amend || !((2..=6).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_uppercase())) { return false; }
            let mut saw_leg = false;
            for &(_, pos) in candidates.iter().filter(|&&(a, p)| a == authority && self.citations[p].authority.is_legislation()) {
                let c = &self.citations[pos];
                if c.explicit_short_name.as_deref().is_some_and(|sf| words(sf) == hint_words) { return false; }
                saw_leg = true;
                if !citation_title_has_any(c, &["amendment", "amending"]) { return false; }
            }
            return saw_leg;
        }
        let is_stop = |w: &str| w.bytes().all(|b| b.is_ascii_digit()) || matches!(w,
            "the" | "of" | "for" | "and" | "in" | "on" | "to" | "at" | "by" | "with" | "from"
            | "no" | "cth" | "nsw" | "vic" | "qld" | "sa" | "wa" | "tas" | "act" | "nt"
            | "uk" | "can" | "us" | "nz" | "sg" | "hk" | "my" | "za" | "ie");
        let hint_core: Vec<&str> = hint_words.iter().map(String::as_str).filter(|w| !is_stop(w) && !is_leg_inst_word(w)).collect();
        if hint_core.is_empty() { return false; }
        let mut saw_titled_leg = false;
        for &(_, pos) in candidates.iter().filter(|&&(a, p)| a == authority && self.citations[p].authority.is_legislation()) {
            let c = &self.citations[pos];
            if c.explicit_short_name.as_deref().is_some_and(|sf| words(sf) == hint_words) { return false; }
            let title_words = words(c.style.as_ref().map_or(c.span.text.as_str(), |s| s.text.as_str()));
            let Some(inst_idx) = title_words.iter().rposition(|w| is_leg_inst_word(w)) else { continue };
            saw_titled_leg = true;
            if !hint_amend && title_words.iter().chain(words(&c.span.text).iter()).any(|w| matches!(w.as_str(), "amendment" | "amending" | "bill" | "bills")) {
                continue;
            }
            if title_words[..inst_idx].iter().map(String::as_str).filter(|w| !is_stop(w)).all(|w| hint_core.contains(&w)) { return false; }
        }
        saw_titled_leg
    }

    fn earlier_full(&self, position: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.done_full.iter().copied().filter(move |&(_, other)| other != position)
    }

    fn name_in_registry(&self, hint: &str, registry: &[ReferenceSource],
        candidates: &[(usize, usize)], case_name_reference: bool) -> (Option<usize>, &'static str) {
        let hw = words(hint);
        if hw.len() == 1 && (matches!(hw[0].as_str(),
            "supra" | "infra" | "ibid" | "idem" | "id" | "law" | "act" | "code" | "rule" | "rules" | "order" | "orders" | "case" | "cases")
            || crate::find::is_non_statute_acronym(hint.trim()) || crate::find::generic_party_words(&hw))
        { return (None, "no_match"); }
        let mut cached_is_generic = None;
        if case_name_reference && !hw.is_empty() {
            fn words_hash(ws: &[String]) -> u64 {
                ws.iter().fold(0xcbf29ce484222325u64, |h, w| {
                    let h = w.bytes().fold(h, |acc, b| (acc ^ u64::from(b)).wrapping_mul(0x100000001b3));
                    (h ^ 0xff).wrapping_mul(0x100000001b3)
                })
            }
            let unique = if candidates.len() <= 16 {
                collect_unique_auth(candidates.iter().filter(|&&(_, o)| self.name_words(o).contains(&hw)).map(|&(a, _)| a))
            } else {
                let mut guard = self.done_full_by_hash.borrow_mut();
                let (indexed, map) = &mut *guard;
                for &(auth, o) in &self.done_full[*indexed..] {
                    for nw in self.name_words(o) { map.entry(words_hash(nw)).or_default().push((auth, o)); }
                }
                *indexed = self.done_full.len();
                let (all_done, all_leg) = (std::ptr::eq(candidates.as_ptr(), self.done_full.as_ptr()), std::ptr::eq(candidates.as_ptr(), self.done_leg_or_unknown.as_ptr()));
                map.get(&words_hash(&hw)).map_or(UniqueAuth::None, |entries| {
                    collect_unique_auth(entries.iter().filter(|&&e @ (_, o)| {
                        (all_done || (all_leg && (self.citations[o].authority.is_legislation() || self.citations[o].authority == crate::Authority::Unknown)) || candidates.contains(&e))
                            && self.name_words(o).contains(&hw)
                    }).map(|&(a, _)| a))
                })
            };
            if let UniqueAuth::One(auth) = unique {
                let is_gen = crate::find::generic_party_words(&hw);
                cached_is_generic = Some(is_gen);
                if !is_gen { return (Some(auth), "name_only"); }
            }
        }
        let (resource, reason) = if registry.is_empty() {
            (None, "abstain_no_match")
        } else {
            let (is_all_done, is_all_leg) = (std::ptr::eq(candidates.as_ptr(), self.done_full.as_ptr()), std::ptr::eq(candidates.as_ptr(), self.done_leg_or_unknown.as_ptr()));
            let allowed = (!is_all_done && !is_all_leg).then(|| candidates.iter().map(|&(a, _)| a).collect::<std::collections::HashSet<_>>());
            let set = if is_all_done { &self.done_full_set } else if is_all_leg { &self.done_leg_or_unknown_set } else { allowed.as_ref().unwrap() };
            short_forms::resolve_name_filtered(hint, registry, |e| match e.target { Some(Target::Authority(a)) => set.contains(&a), _ => true })
        };
        if let Some(Target::Authority(authority)) = resource {
            let two_party = two_party_status(&hw, authority, candidates, self);
            if two_party == TwoParty::Mismatch { return (None, "two_party_mismatch"); }
            let corp_prefix = hw.len() == 1 && hw[0].len() >= 5
                && !cached_is_generic.unwrap_or_else(|| crate::find::generic_party_words(&hw))
                && candidates.iter().any(|&(id, o)| {
                    id == authority && self.citations[o].authority == crate::Authority::Case
                        && self.citations[o].parties.as_ref().is_some_and(|p| {
                            [p.plaintiff.as_deref(), p.defendant.as_deref()].into_iter().flatten().any(|side| {
                                let sw = words(side);
                                sw.first().is_some_and(|w| w == &hw[0]) && sw[1..].iter().all(|w| matches!(w.as_str(),
                                    "ltd" | "limited" | "inc" | "incorporated" | "corp" | "corporation" | "co" | "company"
                                    | "pty" | "pvt" | "plc" | "llc" | "llp" | "lp" | "sa" | "s" | "a" | "nv" | "bv" | "ag"
                                    | "gmbh" | "sdn" | "bhd" | "nominees" | "holdings" | "group" | "properties"
                                    | "enterprises" | "industries" | "international" | "ors" | "anr" | "et" | "al"))
                            })
                        })
                });
            if case_name_reference && !self.linking.name_matching
                && !matches!(reason, "exact_sf" | "bracket_definition" | "verbatim")
                && two_party != TwoParty::Match && !corp_prefix
                && !(hw.len() >= 2 && candidates.iter().any(|&(id, o)| id == authority && self.name_words(o).iter().any(|n| contains_words(n, &hw))))
            {
                return self.legislation_acronym_match(hint, candidates).map_or((None, "safe_name_abstain"), |a| (Some(a), "acronym"));
            }
            if !matches!(reason, "exact_sf" | "bracket_definition") && self.legislation_modifier_mismatch(hint, authority, candidates) {
                return (None, "legislation_modifier_mismatch");
            }
            return (Some(authority), "name_only");
        }
        if let Some(auth) = self.legislation_acronym_match(hint, candidates) { return (Some(auth), "acronym"); }
        if reason.starts_with("abstain_ambiguous") && hw.len() >= 2 && hw.last().is_some_and(|w| is_leg_inst_word(w) && w != "decree") {
            let mut norm_hw = hw.clone();
            super::authorities::normalize_leg_words(&mut norm_hw);
            let wanted = norm_hw.join(" ");
            if let UniqueAuth::One(auth) = collect_unique_auth(candidates.iter().copied()
                .filter(|&(_, o)| self.citations[o].authority.is_legislation()
                    && super::authorities::legislation_base_title(&self.citations[o]).as_deref() == Some(wanted.as_str()))
                .map(|(a, _)| a))
            { return (Some(auth), "name_only"); }
        }
        if reason != "abstain_no_match" || !case_name_reference {
            return (None, if reason.starts_with("abstain_ambiguous") { "ambiguous_name" } else { "no_match" });
        }
        if self.linking.name_matching && !hw.is_empty() && !cached_is_generic.unwrap_or_else(|| crate::find::generic_party_words(&hw)) {
            match collect_unique_auth(candidates.iter().filter(|&&(_, o)| self.name_words(o).iter().any(|n| contains_words(n, &hw))).map(|&(a, _)| a)) {
                UniqueAuth::One(a) => return (Some(a), "name_only"),
                UniqueAuth::Many => return (None, "ambiguous_name"),
                UniqueAuth::None => {}
            }
        }
        (None, "no_match")
    }

    fn legislation_acronym_match(&self, hint: &str, candidates: &[(usize, usize)]) -> Option<usize> {
        const NOUNS: &[&str] = &[
            "act", "rules", "rule", "regulations", "regulation", "order", "code", "law",
            "bill", "charter", "convention", "directive", "ordinance", "treaty", "protocol", "covenant", "statute",
        ];
        let trimmed = crate::text::without_article(hint.trim());
        let trimmed = trimmed.split_once(' ').and_then(|(h, r)| (h.ends_with("'s") || h.ends_with("\u{2019}s")).then_some(r.trim_start())).unwrap_or(trimmed);
        let (acr, noun) = if let Some((h, t)) = trimmed.rsplit_once(' ') {
            if !(2..=8).contains(&h.len()) || !h.bytes().all(|b| b.is_ascii_uppercase()) || crate::find::is_non_statute_acronym(h) || !crate::text::matches_ascii_ci(t, NOUNS) {
                return None;
            }
            (h, Some(t))
        } else if (3..=8).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_uppercase()) && !crate::find::is_non_statute_acronym(trimmed) {
            (trimmed, None)
        } else { return None };
        let title_matches = |title: &str| {
            let lower = title.to_ascii_lowercase();
            let amend_or_bill = (lower.contains("amendment") || lower.contains("amending")
                || (lower.contains("bill") && !noun.is_some_and(|n| n.eq_ignore_ascii_case("bill"))))
                && !acr.ends_with('A') && !acr.ends_with('B');
            if amend_or_bill { return false; }
            let Some(noun) = noun else { return acronym_of(title) == acr };
            title.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty())
                .find(|w| w.eq_ignore_ascii_case(noun))
                .map(|w| w.as_ptr() as usize - title.as_ptr() as usize)
                .is_some_and(|e| acronym_of(title) == acr || acronym_of(&title[..e]) == acr)
        };
        match collect_unique_auth(candidates.iter().copied().filter(|&(_, o)| {
            let c = &self.citations[o];
            c.authority.is_legislation()
                && (title_matches(c.style.as_ref().map_or(c.span.text.as_str(), |s| s.text.as_str()))
                    || c.fields.instrument_title.as_deref().is_some_and(title_matches))
        }).map(|(a, _)| a)) {
            UniqueAuth::One(a) => Some(a),
            _ => None,
        }
    }

    pub(super) fn source_record(&self, note: Option<&NoteRange>, verbatim: String, target: Option<Target>,
        short_form: Option<String>, part: Option<usize>, kind: crate::Authority) -> ReferenceSource {
        let names = match target {
            Some(Target::Authority(index)) => self.position_of(index).map(|p| {
                self.names(p).iter().cloned().chain(self.citations[p].fields.anchor_title.as_ref().map(|t| t.text.clone())).collect()
            }).unwrap_or_default(),
            Some(Target::Source(index)) => {
                let part = &self.source_parts[index];
                let mut out = vec![part.text.clone()];
                if self.linking.body_citation_names {
                    self.for_each_part_citation(index, |c| {
                        if part.start <= c.span.start && c.span.end <= part.end {
                            out.extend([&c.fields.anchor_title, &c.fields.anchor_mention].into_iter().flatten().map(|n| n.text.clone()));
                        }
                    });
                }
                out
            }
            None => Vec::new(),
        };
        let infer_kind = (self.linking.inferred_short_forms && target.is_some()).then_some(kind);
        ReferenceSource { note: note.map(|n| n.number), sequence: note.map(|n| n.sequence), verbatim, target, names, short_form, infer_kind, part, ..Default::default() }
    }

    pub(super) fn short(&self, position: usize, registry: &[ReferenceSource], previous: Option<usize>) -> (Option<usize>, &'static str) {
        let reporters = reporter_readings(&self.citations[position]);
        let (auth, reason) = self.short_direct(position, registry, &reporters);
        if auth.is_some() { return (auth, reason); }
        self.parallel_short(position, previous, &reporters).map_or((None, reason), |p| (Some(p), "short_parallel"))
    }

    fn short_direct(&self, position: usize, registry: &[ReferenceSource], reporters: &[(Option<&str>, String)]) -> (Option<usize>, &'static str) {
        let citation = &self.citations[position];
        if let Some(key) = citation.key.as_deref() {
            if let Some(auth) = unique_resource(self.earlier_full(position)
                .filter(|&(_, o)| self.citations[o].authority == crate::Authority::Case && self.citations[o].key.as_deref() == Some(key))
                .map(|(a, _)| Some(a)))
            { return (Some(auth), "short_reporter"); }
        }
        let Some(volume) = citation.fields.volume.as_deref().map(normal_number) else { return (None, "short_no_match") };
        let pin = citation.fields.page.as_deref().or_else(|| citation.pinpoints.first().map(|p| p.first.as_str())).and_then(decimal);
        let candidates: Vec<_> = self.earlier_full(position).filter(|&(_, o)| {
            let c = &self.citations[o];
            c.authority == crate::Authority::Case
                && c.fields.volume.as_deref().is_some_and(|v| {
                    let plain = crate::text::plain_number(v.trim());
                    if plain.is_empty() { volume == "0" } else { plain.eq_ignore_ascii_case(&volume) }
                })
                && matches_reporter(c, reporters)
                && !matches!((citation.fields.year_number, c.fields.year_number), (Some(y1), Some(y2)) if y1 != y2)
                && !matches!((&pin, c.fields.page.as_deref().and_then(decimal)), (Some(p), Some(pg)) if pg > *p)
                && !matches!((&pin, self.extent(c).and_then(|e| e.last_page)), (Some(p), Some(last)) if *p > num_bigint::BigUint::from(last))
        }).collect();
        if let Some(auth) = unique_resource(candidates.iter().map(|&(a, _)| Some(a))) { return (Some(auth), "short_reporter"); }
        if candidates.is_empty() { return (None, "short_no_match"); }
        let Some(hint) = reference_name(citation) else { return (None, "short_ambiguous") };
        if is_us(citation) {
            let hint = strip_antecedent_punctuation(&hint);
            let match_us = |w: &str| (!w.is_empty()).then(|| unique_resource(candidates.iter().filter(|&&(_, o)| {
                let (c, p) = (&self.citations[o], self.citations[o].parties.as_ref());
                antecedent_matches(w, p.and_then(|p| p.plaintiff.as_deref()), p.and_then(|p| p.defendant.as_deref()))
                    || c.style.as_ref().is_some_and(|s| !s.text.is_empty() && s.text.contains(w))
            }).map(|&(a, _)| Some(a)))).flatten();
            let auth = match_us(&hint).or_else(|| (hint.len() > 5 && crate::text::ends_ascii_ci(&hint, &[" case"]))
                .then(|| strip_antecedent_punctuation(&hint[..hint.len() - 5])).and_then(|t| match_us(&t)));
            return (auth, if auth.is_some() { "short_name" } else { "short_ambiguous" });
        }
        let (auth, _) = self.name_in_registry(&hint, registry, &candidates, false);
        (auth, if auth.is_some() { "short_name" } else { "short_ambiguous" })
    }

    fn parallel_short(&self, position: usize, previous: Option<usize>, reporters: &[(Option<&str>, String)]) -> Option<usize> {
        let (prev, cur) = (&self.citations[previous?], &self.citations[position]);
        if prev.form != Form::Short || cur.style.is_some() || cur.signal.is_some() || prev.full_span.end > cur.full_span.start { return None; }
        let Some(Target::Authority(auth)) = self.resolved[previous?] else { return None };
        let gap = self.text?.get(prev.full_span.end..cur.full_span.start)?;
        (gap.chars().all(|c| matches!(c, ',' | '[' | ']') || c.is_whitespace()) && !matches_reporter(prev, reporters)).then_some(auth)
    }

    /// Resolve a year-qualified generic legislative short form ("1972 Act", "Act of 1939") to its unique earlier statute.
    fn year_qualified_legislation(&self, position: usize, hint: &str, candidates: &[(usize, usize)]) -> UniqueAuth {
        let years = explicit_years(hint);
        let [year] = years.as_slice() else { return UniqueAuth::None };
        let hw = words(hint);
        let core: Vec<&str> = hw.iter().map(String::as_str).filter(|w| !matches!(*w, "the" | "of" | "in" | "no") && !w.bytes().all(|b| b.is_ascii_digit())).collect();
        let [noun] = core.as_slice() else { return UniqueAuth::None };
        let has_year = |c: &Citation| c.fields.year_number.and_then(|y| u16::try_from(y).ok()) == Some(*year)
            || explicit_years(&c.span.text).contains(year) || c.style.as_ref().is_some_and(|s| explicit_years(&s.text).contains(year));
        let found = collect_unique_auth(candidates.iter().copied().filter(|&(_, o)| {
            let c = &self.citations[o];
            c.authority.is_legislation() && has_year(c) && super::candidate_matches_leg_noun(c, noun, true).unwrap_or(false)
        }).map(|(a, _)| a));
        let UniqueAuth::One(auth) = found else { return found };
        if let Some(prefix) = self.text.and_then(|t| t.get(..self.citations[position].span.start)) {
            let (year_str, mut off) = (year.to_string(), 0usize);
            while let Some(rel) = prefix[off..].find(&year_str) {
                let at = off + rel;
                let mut toks = prefix[crate::text::window_start(prefix, at, 48)..at].split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).rev();
                let maybe_noun = match toks.next() { Some(w) if w.eq_ignore_ascii_case("of") || w.eq_ignore_ascii_case("no") => toks.next(), other => other };
                if maybe_noun.is_some_and(|w| w.eq_ignore_ascii_case(noun)) {
                    if let Some(cap) = toks.find(|w| !(w.eq_ignore_ascii_case("of") || w.eq_ignore_ascii_case("no") || w.eq_ignore_ascii_case(noun))) {
                        if cap.len() >= 3 && cap.as_bytes()[0].is_ascii_uppercase()
                            && !matches!(cap, "The" | "This" | "That" | "Said" | "Same" | "Amended" | "Principal")
                            && !self.authority_words_contains(auth, &cap.to_ascii_lowercase())
                        { return UniqueAuth::Many; }
                    }
                }
                off = at + year_str.len();
            }
        }
        UniqueAuth::One(auth)
    }
}

fn is_leg_inst_word(w: &str) -> bool {
    matches!(w, "act" | "acts" | "code" | "codes" | "rules" | "rule" | "regulations" | "regulation"
        | "ordinance" | "directive" | "law" | "laws" | "statute" | "charter" | "constitution"
        | "agreement" | "treaty" | "convention" | "protocol" | "bill" | "bills" | "order" | "orders" | "decree")
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum TwoParty { None, Match, Mismatch }

fn matches_reporter(citation: &Citation, reporters: &[(Option<&str>, String)]) -> bool {
    reporter_readings(citation).iter().any(|(id, surface)| {
        reporters.iter().any(|(wid, w)| surface == w && (id.is_none() || wid.is_none() || id == wid))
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

pub(crate) fn is_court_tag(tok: &str) -> bool { COURT_TAGS.iter().any(|&(t, _, _)| t == tok) }

pub(crate) fn explicit_court_tag(text: &str) -> Option<&'static str> {
    if text.contains('(') {
        if let Some(found) = COURT_TAGS.iter().find_map(|&(tok, norm, _)| has_wrapped_ascii(text, b'(', tok, b')', false).then_some(norm)) {
            return Some(found);
        }
    }
    if !text.as_bytes().windows(2).any(|w| w[0].is_ascii_uppercase() && w[1].is_ascii_uppercase()) { return None; }
    for &(tok, norm, _) in COURT_TAGS.iter().filter(|&&(_, _, ok)| ok) {
        let mut start = 0;
        while let Some(rel) = text[start..].find(tok) {
            let (abs, end) = (start + rel, start + rel + tok.len());
            if abs > 2 && text.as_bytes()[abs - 1] == b' ' && (end == text.len() || matches!(text.as_bytes()[end], b' ' | b',' | b'.' | b';' | b')' | b':')) {
                return Some(norm);
            }
            start = end;
        }
    }
    None
}

fn candidate_matches_court_tag(candidate: &Citation, tag: &str) -> bool {
    if candidate.authority != crate::Authority::Case { return true; }
    let (full, core, ct, is_neutral) = (
        candidate.full_span.text.as_str(), candidate.span.text.as_str(),
        candidate.fields.court_text.as_deref().unwrap_or(""), candidate.format == Some(crate::Format::Neutral),
    );
    if ct.is_empty() && candidate.court.is_none() && !is_neutral && parenthetical_court_abbrev(full).is_none() { return true; }
    let matches_str = |s: &str| {
        s.as_bytes().get(s.len().saturating_sub(tag.len())..).is_some_and(|t| t.eq_ignore_ascii_case(tag.as_bytes()))
            || has_wrapped_ascii(s, b'(', tag, b')', true) || has_wrapped_ascii(s, b' ', tag, b' ', true)
            || (tag == "CA" && crate::text::contains_ascii_ci(s, b"CA"))
            || (tag == "HC" && (crate::text::contains_ascii_ci(s, b"HC") || crate::text::contains_ascii_ci(s, b"HIGH COURT")))
    };
    matches_str(ct) || candidate.court.as_ref().is_some_and(|c| matches_str(&c.id) || matches_str(&c.text))
        || (is_neutral && crate::text::contains_ascii_ci(core, tag.as_bytes()))
        || has_wrapped_ascii(full, b'(', tag, b')', true) || has_wrapped_ascii(full, b' ', tag, b' ', true)
}

pub(crate) fn parenthetical_court_abbrev(text: &str) -> Option<&str> {
    let mut rest = text;
    while let Some((_, after)) = rest.split_once('(') {
        let Some((inner, tail)) = after.split_once(')') else { break };
        if (2..=6).contains(&inner.len()) && inner.bytes().all(|b| b.is_ascii_uppercase())
            && !matches!(inner, "RF" | "PTY" | "LTD" | "INC" | "PLC" | "NO" | "RE" | "SA" | "UK" | "US" | "EU" | "UN" | "ED")
        { return Some(inner); }
        rest = tail;
    }
    None
}

pub(super) fn explicit_years(value: &str) -> Vec<u16> {
    value.split(|c: char| !c.is_ascii_digit()).filter(|t| t.len() == 4)
        .filter_map(|t| t.parse::<u16>().ok()).filter(|y| (1600..=2099).contains(y)).collect()
}

pub(super) fn contrasts_with_dated_version(text: Option<&str>, end: usize, name: &str) -> bool {
    let Some(after) = text.and_then(|t| t.get(end..crate::text::line_window_end(t, end, 72))) else { return false };
    let after_trim = after.trim_start_matches([' ', '\t', ',']);
    if !(after_trim.starts_with("or ") || after_trim.starts_with("as opposed to ")) || explicit_years(after_trim).is_empty() { return false; }
    let (hw, aw) = (words(name), words(after_trim));
    hw.len() >= 2 && aw.windows(hw.len()).any(|w| w == hw.as_slice())
}

fn two_party_status(hint_words: &[String], authority: usize, candidates: &[(usize, usize)], resolver: &Resolver<'_, '_>) -> TwoParty {
    let Some(v_pos) = hint_words.iter().position(|w| w == "v") else { return TwoParty::None };
    let (left, right) = (&hint_words[..v_pos], &hint_words[v_pos + 1..]);
    if left.is_empty() || right.is_empty() { return TwoParty::None; }
    let side_ok = |q: &[String], c: &[String]| q.iter().any(|w| w.len() >= 2 && c.contains(w)) || (q.len() == 1 && c.contains(&q[0]));
    let mut saw = false;
    for &(_, pos) in candidates.iter().filter(|&&(a, p)| a == authority && resolver.citations[p].authority == crate::Authority::Case) {
        for nw in resolver.name_words(pos) {
            let Some(cv) = nw.iter().position(|w| w == "v") else { continue };
            saw = true;
            if side_ok(left, &nw[..cv]) && side_ok(right, &nw[cv + 1..]) { return TwoParty::Match; }
        }
    }
    if saw { TwoParty::Mismatch } else { TwoParty::None }
}
