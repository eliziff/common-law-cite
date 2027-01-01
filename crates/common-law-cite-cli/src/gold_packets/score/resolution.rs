//! Authority identity is evaluated independently of exact citation extent.
//! Every emitted external link is graded as Right or Wrong based on whether it resolves
//! unambiguously to the same gold authority (checking the target's full-citation cluster
//! so 1st vs 2nd full citation of the same authority is Right, while false merges are Wrong).
use super::super::corpus::overlap_len;
use super::{occurrences, positions, Citation, ExtractResponse, Form, Mention, MentionRole};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome { Missed, Unanswered, Right, Wrong }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtraReason { SameAuthSrc, NoGoldOverlap, DuplicateSlot, WrongTarget, IneligibleRef }

#[derive(Default, Serialize)]
pub struct Stats {
    pub total: usize,
    pub missed: usize,
    pub unanswered: usize,
    pub right: usize,
    pub wrong: usize,
    pub ref_right: usize,
    pub precision_pct: Option<f64>,
    pub right_pct: f64,
}

impl Stats {
    fn recompute(&mut self) {
        let emitted = self.right + self.wrong;
        self.precision_pct = (emitted > 0).then(|| super::pct(self.right, emitted));
        self.right_pct = super::pct(self.ref_right, self.total);
    }
    pub fn add(&mut self, outcome: Outcome) {
        self.total += 1;
        match outcome {
            Outcome::Missed => self.missed += 1,
            Outcome::Unanswered => self.unanswered += 1,
            Outcome::Right => { self.right += 1; self.ref_right += 1; }
            Outcome::Wrong => self.wrong += 1,
        }
        self.recompute();
    }
    pub fn add_link(&mut self, outcome: Outcome) {
        if outcome == Outcome::Right { self.right += 1; } else { self.wrong += 1; }
        self.recompute();
    }
}

pub struct Row<'a, P> {
    pub gold_index: usize,
    pub prediction: Option<&'a P>,
    pub outcome: Outcome,
    pub target_auth: Option<usize>,
}

pub struct ExtraLink<'a, P> {
    pub prediction: &'a P,
    pub gold_index: Option<usize>,
    pub outcome: Outcome,
    pub target_auth: Option<usize>,
    pub reason: ExtraReason,
}

#[derive(Default)]
pub struct GradeResult<'a, P> {
    pub rows: Vec<Row<'a, P>>,
    pub extra: Vec<ExtraLink<'a, P>>,
}

pub fn is_anchor(m: &Mention) -> bool { m.role != MentionRole::Ref || m.cite.is_some() || m.name.is_some() }

// Match against actual annotated fields rather than inter-field gap text.
fn shared(m: &Mention, start: usize, end: usize) -> (usize, bool) {
    m.fields().into_iter().flatten().map(|s| (overlap_len(start, end, s.start, s.end), (start, end) == (s.start, s.end)))
        .max().unwrap_or_default()
}

pub fn has_link(response: &ExtractResponse, p: &Citation) -> bool {
    p.antecedent.is_some() || response.resolutions.iter()
        .any(|r| r.index == p.index && r.antecedent.or(r.source_part).or(r.target_part).is_some())
}

pub fn target<'a>(response: &'a ExtractResponse, p: &Citation) -> Option<(usize, usize, &'a str)> {
    let res = response.resolutions.iter().find(|r| r.index == p.index);
    if let Some(idx) = res.and_then(|r| r.antecedent).or(p.antecedent) {
        let span = response.citations.iter().find(|c| c.index == idx)?.core();
        return Some((span.start, span.end, &span.text));
    }
    let part = response.source_parts.get(res?.source_part.or(res?.target_part)?)?;
    Some((part.start, part.end, &part.text))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelfLink { Reject, Skip, Allow }

fn matches_mention_extent(m: &Mention, span: (usize, usize)) -> bool {
    let all = super::span_bounds(m.fields().into_iter().flatten().map(|s| (s.start, s.end)));
    let id = super::span_bounds([m.name.as_ref(), m.cite.as_ref()].into_iter().flatten().map(|s| (s.start, s.end)));
    all == Some(span) || id == Some(span)
}

fn identify_span(ms: &[Mention], reference: usize, (start, end): (usize, usize), self_mode: SelfLink) -> Result<Option<usize>, Outcome> {
    // 3-tier exactness: (1) full mention extent (`all` or `name+cite`, distinguishing a host book
    // from an enclosing chapter whose `<cite>` shares the exact same range), (2) single field match
    // (e.g. a directive inside an amending title), (3) unanimous overlap across all overlapping mentions.
    let exact_extent = ms.iter().any(|m| matches_mention_extent(m, (start, end)));
    let exact_field = !exact_extent && ms.iter().any(|m| m.fields().into_iter().flatten().any(|s| (s.start, s.end) == (start, end)));
    let (mut target, mut self_link) = (None, false);
    for (idx, m) in ms.iter().enumerate() {
        let is_ext = matches_mention_extent(m, (start, end));
        if exact_extent && !is_ext { continue; }
        let (overlap, complete) = m.fields().into_iter().flatten()
            .map(|s| (overlap_len(start, end, s.start, s.end), (start, end) == (s.start, s.end)))
            .max().unwrap_or_default();
        if !is_ext && (overlap == 0 || (exact_field && !complete)) { continue; }
        if idx == reference || positions(m) == positions(&ms[reference]) {
            match self_mode {
                SelfLink::Reject => { self_link = true; continue; }
                SelfLink::Skip => continue,
                SelfLink::Allow => {}
            }
        }
        let id = m.auth.ok_or(Outcome::Wrong)?;
        if target.is_some_and(|other| other != id) { return Err(Outcome::Wrong); }
        target = Some(id);
    }
    if self_link { Err(Outcome::Wrong) } else { Ok(target) }
}

pub fn identify(ms: &[Mention], reference: usize, span: (usize, usize)) -> Result<usize, Outcome> {
    identify_span(ms, reference, span, SelfLink::Reject)?.ok_or(Outcome::Wrong)
}

// Match a Citation against a gold Mention using its semantic fields (preferring `cite`, falling back to `name`/`pin`
// when e.g. gold annotated `<name>Furniss v Dawson</name>` without tagging the trailing `(supra)` marker).
fn shared_cite(m: &Mention, p: &Citation) -> (usize, bool) {
    if let Some(c) = p.cite.as_ref() {
        let hit = shared(m, c.start, c.end);
        if hit.0 > 0 { return hit; }
    }
    let fb = [p.name.as_ref(), p.pin.as_ref()].into_iter().flatten()
        .map(|s| shared(m, s.start, s.end)).max().unwrap_or_default();
    if fb.0 > 0 { fb } else { shared(m, p.extent.start, p.extent.end) }
}

pub fn rows<'a>(ms: &[Mention], response: &'a ExtractResponse) -> GradeResult<'a, Citation> {
    let cite_by_idx: HashMap<usize, &Citation> = response.citations.iter().map(|c| (c.index, c)).collect();
    let mut cluster_by_idx: HashMap<usize, &[usize]> = HashMap::new();
    for members in &response.authorities {
        for &mi in members { cluster_by_idx.insert(mi, members.as_slice()); }
    }
    let references = response.citations.iter()
        .filter(|p| !matches!(p.form, Form::Full | Form::Unknown) || has_link(response, p));
    grade_with(ms, references, shared_cite, |p, gi| {
        let res = response.resolutions.iter().find(|r| r.index == p.index);
        if let Some(ant_idx) = res.and_then(|r| r.antecedent).or(p.antecedent) {
            if ant_idx == p.index { return Some(Err(Outcome::Wrong)); }
            let Some(ant) = cite_by_idx.get(&ant_idx) else { return Some(Err(Outcome::Wrong)); };
            let (ac, pc) = (ant.core(), p.core());
            if overlap_len(ac.start, ac.end, pc.start, pc.end) > 0 {
                return Some(Err(Outcome::Wrong));
            }
            let direct_self = if ms[gi].role != MentionRole::Ref { SelfLink::Allow } else { SelfLink::Reject };
            match identify_span(ms, gi, (ac.start, ac.end), direct_self) {
                Ok(Some(id)) => return Some(Ok(id)),
                Err(e) => return Some(Err(e)),
                Ok(None) => {}
            }
            let mut auth = None;
            if let Some(members) = cluster_by_idx.get(&ant_idx) {
                for &mi in *members {
                    if mi == ant_idx || mi == p.index { continue; }
                    let Some(mc) = cite_by_idx.get(&mi) else { continue };
                    if mc.form != Form::Full { continue; }
                    let mcc = mc.core();
                    match identify_span(ms, gi, (mcc.start, mcc.end), SelfLink::Skip) {
                        Ok(Some(id)) if auth.is_some_and(|other| other != id) => return Some(Err(Outcome::Wrong)),
                        Ok(Some(id)) => auth = Some(id),
                        Ok(None) => {}
                        Err(e) => return Some(Err(e)),
                    }
                }
            }
            return Some(auth.ok_or(Outcome::Wrong));
        }
        let part = res.and_then(|r| r.source_part.or(r.target_part))
            .and_then(|pi| response.source_parts.get(pi))?;
        Some(identify(ms, gi, (part.start, part.end)))
    }, |p| has_link(response, p))
}

/// Shared authority-identity grader for external span-only predictions.
pub fn grade<'a, P: 'a>(
    ms: &[Mention],
    references: impl Iterator<Item = (&'a P, usize, usize)>,
    target: impl Fn(&P) -> Option<(usize, usize)>,
    linked: impl Fn(&P) -> bool,
) -> GradeResult<'a, P> {
    let spans: Vec<(&'a P, usize, usize)> = references.collect();
    let out = grade_with(ms, spans.iter(), |m, &(_, s, e)| shared(m, s, e), |&(p, _, _), gi| target(p).map(|span| identify(ms, gi, span)), |&(p, _, _)| linked(p));
    GradeResult {
        rows: out.rows.into_iter().map(|r| Row { gold_index: r.gold_index, prediction: r.prediction.map(|&(p, _, _)| p), outcome: r.outcome, target_auth: r.target_auth }).collect(),
        extra: out.extra.into_iter().map(|e| ExtraLink { prediction: e.prediction.0, gold_index: e.gold_index, outcome: e.outcome, target_auth: e.target_auth, reason: e.reason }).collect(),
    }
}

fn grade_with<'a, P: 'a>(
    ms: &[Mention],
    references: impl Iterator<Item = &'a P>,
    overlap_of: impl Fn(&Mention, &P) -> (usize, bool),
    resolve_target: impl Fn(&P, usize) -> Option<Result<usize, Outcome>>,
    linked: impl Fn(&P) -> bool,
) -> GradeResult<'a, P> {
    let mut anchors = HashMap::new();
    for id in ms.iter().filter(|m| is_anchor(m)).filter_map(|m| m.auth) { *anchors.entry(id).or_insert(0usize) += 1; }
    let (mut rows, mut groups) = (Vec::new(), HashMap::new());
    for (gi, m) in ms.iter().enumerate() {
        let Some(expected) = m.auth else { continue };
        if m.role != MentionRole::Ref || anchors.get(&expected).copied().unwrap_or(0) <= usize::from(is_anchor(m)) { continue; }
        let (slots, _) = groups.entry(positions(m)).or_insert_with(|| (Vec::new(), Vec::new()));
        slots.push(rows.len());
        rows.push(Row { gold_index: gi, prediction: None, outcome: Outcome::Missed, target_auth: None });
    }
    let printed: Vec<_> = occurrences(ms).collect();
    let mut extra = Vec::new();
    let mut src_extra_candidates: Vec<((usize, bool), usize, &'a P)> = Vec::new();
    for p in references {
        let (mut best, mut tied) = ((0, false), Vec::new());
        for &(i, m) in &printed {
            let overlap = overlap_of(m, p);
            if overlap.0 == 0 { continue; }
            if overlap > best { best = overlap; tied.clear(); tied.push(i); }
            else if overlap == best { tied.push(i); }
        }
        let index = match tied.as_slice() {
            [] => None,
            [only] => Some(*only),
            many => {
                // Break equal-overlap ties by preferring a Ref slot (or matching target auth when linked).
                let is_linked = linked(p);
                many.iter().copied().find(|&gi| {
                    groups.contains_key(&positions(&ms[gi]))
                        && is_linked
                        && ms[gi].auth.is_some_and(|exp| resolve_target(p, gi) == Some(Ok(exp)))
                }).or_else(|| many.iter().copied().find(|&gi| groups.contains_key(&positions(&ms[gi]))))
                .or_else(|| {
                    is_linked.then(|| many.iter().copied().find(|&gi| {
                        ms[gi].auth.is_some_and(|exp| resolve_target(p, gi) == Some(Ok(exp)))
                    })).flatten()
                })
                .or(Some(many[0]))
            }
        };
        if let Some((_, preds)) = index.and_then(|i| groups.get_mut(&positions(&ms[i]))) {
            preds.push((best, p));
        } else if linked(p) {
            if let Some(gi) = index {
                let m = &ms[gi];
                if m.role != MentionRole::Ref {
                    src_extra_candidates.push((best, gi, p));
                } else {
                    let target_auth = resolve_target(p, gi).and_then(Result::ok);
                    extra.push(ExtraLink {
                        prediction: p, gold_index: Some(gi), outcome: Outcome::Wrong,
                        target_auth, reason: ExtraReason::IneligibleRef,
                    });
                }
            } else {
                extra.push(ExtraLink {
                    prediction: p, gold_index: None, outcome: Outcome::Wrong, target_auth: None,
                    reason: ExtraReason::NoGoldOverlap,
                });
            }
        }
    }
    for (slots, mut preds) in groups.into_values() {
        if preds.is_empty() { continue; }
        preds.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        let (reference, mut other) = (rows[slots[0]].gold_index, Vec::new());
        for &(_, p) in preds.iter().take(slots.len()) {
            let result = match resolve_target(p, reference) {
                Some(r) => r,
                None if linked(p) => Err(Outcome::Wrong),
                None => Err(Outcome::Unanswered),
            };
            if let Ok(id) = result {
                if let Some(slot) = slots.iter().copied().find(|&s| rows[s].prediction.is_none() && ms[rows[s].gold_index].auth == Some(id)) {
                    (rows[slot].prediction, rows[slot].target_auth, rows[slot].outcome) = (Some(p), Some(id), Outcome::Right);
                    continue;
                }
            }
            other.push((p, result));
        }
        // Additional linked predictions overlapping an already-filled gold slot: count as Wrong only if
        // they resolve to the wrong authority (right-authority split spans neither fail nor double-count).
        for &(_, p) in preds.iter().skip(slots.len()) {
            if linked(p) {
                let res = resolve_target(p, reference).unwrap_or(Err(Outcome::Wrong));
                let right_auth = res.is_ok_and(|id| slots.iter().any(|&s| ms[rows[s].gold_index].auth == Some(id)));
                if !right_auth {
                    extra.push(ExtraLink {
                        prediction: p, gold_index: Some(reference), outcome: Outcome::Wrong,
                        target_auth: res.ok(), reason: ExtraReason::DuplicateSlot,
                    });
                }
            }
        }
        let mut rest = other.into_iter();
        for slot in slots {
            let row = &mut rows[slot];
            if row.prediction.is_some() { continue; }
            if let Some((p, result)) = rest.next() {
                (row.prediction, row.target_auth, row.outcome) = (Some(p), result.ok(), result.err().unwrap_or(Outcome::Wrong));
            } else { row.outcome = Outcome::Unanswered; }
        }
    }
    // Grade emitted links landing on non-Ref mentions (e.g. repeated/name-only Src linked to the same authority).
    src_extra_candidates.sort_by_key(|(score, _, _)| std::cmp::Reverse(*score));
    let mut claimed_src_pos = HashSet::new();
    for (_, gi, p) in src_extra_candidates {
        let pos = positions(&ms[gi]);
        let res = resolve_target(p, gi).unwrap_or(Err(Outcome::Wrong));
        if !claimed_src_pos.insert(pos) {
            let right_auth = ms[gi].auth.is_some_and(|exp| res == Ok(exp));
            if !right_auth {
                extra.push(ExtraLink {
                    prediction: p, gold_index: Some(gi), outcome: Outcome::Wrong,
                    target_auth: res.ok(), reason: ExtraReason::DuplicateSlot,
                });
            }
            continue;
        }
        match (ms[gi].auth, res) {
            (Some(exp), Ok(got)) if got == exp => extra.push(ExtraLink {
                prediction: p, gold_index: Some(gi), outcome: Outcome::Right,
                target_auth: Some(got), reason: ExtraReason::SameAuthSrc,
            }),
            (_, got) => extra.push(ExtraLink {
                prediction: p, gold_index: Some(gi), outcome: Outcome::Wrong,
                target_auth: got.ok(), reason: ExtraReason::WrongTarget,
            }),
        }
    }
    GradeResult { rows, extra }
}
