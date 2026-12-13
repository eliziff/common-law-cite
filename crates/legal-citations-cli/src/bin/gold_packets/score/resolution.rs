//! Authority identity is evaluated independently of exact citation extent.
use super::super::corpus::overlap_len;
use super::{occurrences, positions, Citation, ExtractResponse, Form, Mention, MentionRole};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome {
    Missed,
    Unanswered,
    Right,
    Wrong,
    Unverified,
}

#[derive(Default, Serialize)]
pub(super) struct Stats {
    pub total: usize,
    pub missed: usize,
    pub unanswered: usize,
    pub right: usize,
    pub wrong: usize,
    pub unverified: usize,
    pub verified_accuracy_pct: Option<f64>,
    pub right_pct: f64,
}

impl Stats {
    pub fn add(&mut self, outcome: Outcome) {
        self.total += 1;
        match outcome {
            Outcome::Missed => self.missed += 1,
            Outcome::Unanswered => self.unanswered += 1,
            Outcome::Right => self.right += 1,
            Outcome::Wrong => self.wrong += 1,
            Outcome::Unverified => self.unverified += 1,
        }
        let verified = self.right + self.wrong;
        self.verified_accuracy_pct = (verified > 0).then(|| super::pct(self.right, verified));
        self.right_pct = super::pct(self.right, self.total);
    }
}

pub(super) struct Row<'a, P> {
    pub gold_index: usize,
    pub prediction: Option<&'a P>,
    pub outcome: Outcome,
    pub target_auth: Option<usize>,
}

pub(super) fn is_anchor(m: &Mention) -> bool {
    m.role != MentionRole::Ref || m.cite.is_some() || m.name.is_some()
}

// Use actual annotated fields. Text between a title and a distant pinpoint
// is not evidence of authority identity.
fn shared(m: &Mention, start: usize, end: usize) -> (usize, bool) {
    m.fields().into_iter().flatten()
        .map(|s| (overlap_len(start, end, s.start, s.end), (start, end) == (s.start, s.end)))
        .max()
        .unwrap_or_default()
}

pub(super) fn has_link(response: &ExtractResponse, p: &Citation) -> bool {
    p.antecedent.is_some()
        || response.resolutions.iter().any(|r| {
            r.index == p.index && r.antecedent.or(r.source_part).or(r.target_part).is_some()
        })
}

pub(super) fn target<'a>(
    response: &'a ExtractResponse,
    p: &Citation,
) -> Option<(usize, usize, &'a str)> {
    let res = response.resolutions.iter().find(|r| r.index == p.index);
    if let Some(idx) = res.and_then(|r| r.antecedent).or(p.antecedent) {
        let span = &response.citations.iter().find(|c| c.index == idx)?.span;
        return Some((span.start, span.end, &span.text));
    }
    let r = res?;
    let part = response
        .source_parts
        .get(r.source_part.or(r.target_part)?)?;
    Some((part.start, part.end, &part.text))
}

fn identify(
    ms: &[Mention],
    reference: usize,
    (start, end): (usize, usize),
) -> Result<usize, Outcome> {
    // A numbered directive can itself occur inside the title of the
    // regulation amending it. An exact field identifies which one was
    // linked. Otherwise every overlapping authority must agree.
    let exact = ms.iter().any(|m| m.fields().into_iter().flatten()
        .any(|s| (s.start, s.end) == (start, end)));
    let mut target = None;
    let mut self_link = false;
    for (idx, m) in ms.iter().enumerate() {
        let (overlap, complete) = shared(m, start, end);
        if overlap == 0 || (exact && !complete) {
            continue;
        }
        if idx == reference || positions(m) == positions(&ms[reference]) {
            self_link = true;
            continue;
        }
        let id = m.auth.ok_or(Outcome::Unverified)?;
        if target.is_some_and(|other| other != id) {
            return Err(Outcome::Unverified);
        }
        target = Some(id);
    }
    match (target, self_link) {
        (Some(id), false) => Ok(id),
        (None, true) => Err(Outcome::Wrong),
        _ => Err(Outcome::Unverified),
    }
}

pub(super) fn rows<'a>(ms: &[Mention], response: &'a ExtractResponse) -> Vec<Row<'a, Citation>> {
    let references = response.citations.iter()
        .filter(|p| !matches!(p.form, Form::Full | Form::Unknown))
        .map(|p| (p, p.span.start, p.span.end));
    grade(ms, references,
        |p| target(response, p).map(|(s, e, _)| (s, e)),
        |p| has_link(response, p))
}

/// The same authority test is used for native and external predictions.
/// Only the position of the reference is used to select its gold row.
pub(super) fn grade<'a, P: 'a>(
    ms: &[Mention],
    references: impl Iterator<Item = (&'a P, usize, usize)>,
    target: impl Fn(&P) -> Option<(usize, usize)>,
    linked: impl Fn(&P) -> bool,
) -> Vec<Row<'a, P>> {
    let mut anchors = HashMap::new();
    for id in ms.iter().filter(|m| is_anchor(m)).filter_map(|m| m.auth) {
        *anchors.entry(id).or_insert(0usize) += 1;
    }
    let mut rows = Vec::new();
    let mut groups = HashMap::new();
    for (gi, m) in ms.iter().enumerate() {
        let Some(expected) = m.auth else { continue };
        // A reference cannot be its own sole target.
        if m.role != MentionRole::Ref
            || anchors.get(&expected).copied().unwrap_or(0) <= usize::from(is_anchor(m))
        {
            continue;
        }
        let key = positions(m);
        let (slots, _) = groups.entry(key).or_insert_with(|| (Vec::new(), Vec::new()));
        slots.push(rows.len());
        rows.push(Row { gold_index: gi, prediction: None, outcome: Outcome::Missed, target_auth: None });
    }

    // Align by position alone. Include sources in the search so a full
    // citation cannot be credited to a nearby reference. For equal
    // overlaps, prefer a complete field. Any remaining tie is ambiguous.
    let printed: Vec<_> = occurrences(ms).collect();
    for (p, start, end) in references {
        let mut best = (0, false);
        let mut index = None;
        for &(i, m) in &printed {
            let overlap = shared(m, start, end);
            if overlap > best {
                best = overlap;
                index = Some(i);
            } else if overlap == best {
                index = None;
            }
        }
        if let Some((_, predictions)) = index.and_then(|i| groups.get_mut(&positions(&ms[i]))) {
            predictions.push((best, p));
        }
    }
    for (slots, mut predictions) in groups.into_values() {
        if predictions.is_empty() { continue; }
        predictions.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        // A citation to several sources needs one link for each source.
        // Select by position before checking any answers. Match the sets of
        // target IDs without assuming a particular order in the gold file.
        let reference = rows[slots[0]].gold_index;
        let mut other = Vec::new();
        for &(_, p) in predictions.iter().take(slots.len()) {
            let result = match target(p) {
                Some(span) => identify(ms, reference, span),
                None if linked(p) => Err(Outcome::Unverified),
                None => Err(Outcome::Unanswered),
            };
            if let Ok(id) = result {
                if let Some(slot) = slots.iter().copied().find(|&slot| {
                    rows[slot].prediction.is_none() && ms[rows[slot].gold_index].auth == Some(id)
                }) {
                    let row = &mut rows[slot];
                    row.prediction = Some(p);
                    row.target_auth = Some(id);
                    row.outcome = Outcome::Right;
                    continue;
                }
            }
            other.push((p, result));
        }
        let mut rest = other.into_iter();
        for slot in slots {
            let row = &mut rows[slot];
            if row.prediction.is_some() { continue; }
            if let Some((p, result)) = rest.next() {
                row.prediction = Some(p);
                row.target_auth = result.ok();
                row.outcome = result.err().unwrap_or(Outcome::Wrong);
            } else {
                row.outcome = Outcome::Unanswered;
            }
        }
    }
    rows
}
