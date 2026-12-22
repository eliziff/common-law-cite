use super::names::*;
use super::{
    authorities, citation_title_has_any, cite_end, court_spellings, has_wrapped_ascii, title_or_span,
    unique_resource, years_overlap, Citation, Form, Found, NoteRange, Resolver, SourcePart, Target,
    Unique, LONGEST_REPORT,
};
use crate::fx::{FxMap, FxSet};
use crate::text::{char_prefix, decimal, within_edit_distance};
use crate::{short_forms, text, Authority};
use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::HashSet;
use unicode_casefold::UnicodeCaseFold;

#[inline]
fn is_upper_len(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_uppercase())
}

#[inline] fn trim_brackets_ws(s: &str) -> &str { s.trim_matches(['[', ']', '(', ')', ' ']) }
#[inline] fn trim_name_norm(s: &str) -> &str { s.trim_matches(['[', ']', '(', ')', ' ', '.']) }

fn unique_target<'a>(entries: impl IntoIterator<Item = &'a ReferenceSource>) -> Option<Target> {
    Unique::by_eq(entries.into_iter().map(|e| e.target)).one().flatten()
}
fn unique_identified<'a>(entries: impl IntoIterator<Item = &'a ReferenceSource>) -> Option<Target> {
    Unique::by_eq(entries.into_iter().filter_map(|e| e.target)).one()
}

fn filtered_word_tokens(value: &str, min: usize) -> impl Iterator<Item = String> + '_ {
    value.split(|c: char| !c.is_alphanumeric()).filter(move |w| w.chars().count() >= min)
        .map(|w| w.case_fold().collect::<String>()).filter(|w| !short_forms::REFERENCE_WORDS.contains(&w.as_str()))
}

fn word_tokens(value: &str, min: usize) -> Vec<String> { filtered_word_tokens(value, min).collect() }

fn ref_tokens_norm(raw: &str) -> Vec<String> {
    raw.trim_matches(['[', ']', '(', ')']).split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
        .filter(|t| t.len() >= 3 && !short_forms::REFERENCE_WORDS.contains(t)).map(str::to_owned).collect()
}

fn name_key(value: &str) -> String {
    let stripped: String = short_forms::ref_normalize(value).chars().filter(|c| !"\"'“”«»‹›‘’".contains(*c)).collect();
    text::normalize_javascript_whitespace(stripped.trim_matches(|c: char| c.is_whitespace() || "[](),.;:".contains(c)))
}

#[inline]
fn alnum_tri(w: &[u8]) -> Option<u32> {
    (w[0].is_ascii_alphanumeric() && w[1].is_ascii_alphanumeric() && w[2].is_ascii_alphanumeric())
        .then(|| (w[0] as u32) | ((w[1] as u32) << 8) | ((w[2] as u32) << 16))
}

#[inline]
fn push_unique_sorted(list: &mut Vec<usize>, idx: usize) {
    let pos = list.partition_point(|&x| x < idx);
    if list.get(pos) != Some(&idx) { list.insert(pos, idx); }
}

#[inline]
fn slice_range(list: &[usize], start: usize, end: usize) -> &[usize] {
    let hi = list.partition_point(|&i| i < end);
    let lo = if start == 0 { 0 } else { list[..hi].partition_point(|&i| i < start) };
    &list[lo..hi]
}

fn push_trigrams(map: &mut FxMap<u32, Vec<usize>>, text: &str, idx: usize, unique_sorted: bool) {
    for tri in text.as_bytes().windows(3).filter_map(alnum_tri) {
        let list = map.entry(tri).or_default();
        if unique_sorted { push_unique_sorted(list, idx); } else if list.last() != Some(&idx) { list.push(idx); }
    }
}

#[derive(Clone, Debug)]
struct SourceCore {
    match_text: String,
    short_norm: String,
    brackets: [Vec<String>; 2],
    norm_names: Vec<String>,
    is_ref: bool,
}

#[derive(Clone, Debug)]
struct SourceHeavy {
    work_words: HashSet<String>,
    inferred: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ReferenceSource {
    pub note: Option<u32>,
    pub sequence: Option<u32>,
    pub verbatim: String,
    pub target: Option<Target>,
    pub names: Vec<String>,
    pub short_form: Option<String>,
    pub infer_kind: Option<Authority>,
    pub part: Option<usize>,
    core: OnceCell<Box<SourceCore>>,
    heavy: OnceCell<Box<SourceHeavy>>,
}

impl ReferenceSource {
    #[inline] fn short_opt(&self) -> Option<&str> { self.short_form.as_deref().filter(|s| !s.is_empty()) }
    #[inline] pub(super) fn in_note(&self, n: u64) -> bool { self.note.is_some_and(|v| u64::from(v) == n) }

    fn core(&self) -> &SourceCore {
        self.core.get_or_init(|| {
            let cap = self.short_form.as_deref().map_or(0, str::len)
                + self.names.iter().map(|n| n.len() + 1).sum::<usize>() + 200;
            let mut raw = String::with_capacity(cap);
            if let Some(sf) = &self.short_form { raw.push_str(sf); }
            for name in &self.names { raw.push(' '); raw.push_str(name); }
            raw.push(' ');
            raw.push_str(char_prefix(&self.verbatim, 200));
            let short_norm = self.short_form.as_deref().map(short_forms::ref_normalize).unwrap_or_default();
            let brackets = if self.verbatim.as_bytes().contains(&b'[') {
                [short_forms::extract_brackets(&self.verbatim, false), short_forms::extract_brackets(&self.verbatim, true)]
            } else { [Vec::new(), Vec::new()] };
            let norm_names = self.names.iter().map(|p| trim_name_norm(&short_forms::ref_normalize(p)).to_owned()).collect();
            Box::new(SourceCore {
                match_text: short_forms::ref_normalize(&raw), short_norm, brackets, norm_names,
                is_ref: short_forms::is_reference_raw(&self.verbatim),
            })
        })
    }

    fn heavy(&self) -> &SourceHeavy {
        self.heavy.get_or_init(|| {
            let mut years = String::new();
            let verbatim = short_forms::strip_publication_facts(&self.verbatim, &mut years);
            let mut work_words = HashSet::new();
            for piece in self.short_form.iter().map(String::as_str).chain(self.names.iter().map(String::as_str))
                .chain([char_prefix(&verbatim, 240), years.as_str()])
            { work_words.extend(filtered_word_tokens(piece, 1)); }
            let inferred = self.infer_kind.map_or_else(Vec::new, |k| short_forms::infer(&self.verbatim, k));
            Box::new(SourceHeavy { work_words, inferred })
        })
    }

    fn is_ref(&self) -> bool { self.core().is_ref }
    fn work_words(&self) -> &HashSet<String> { &self.heavy().work_words }
    fn inferred_forms(&self) -> &[String] { &self.heavy().inferred }
    fn brackets(&self, clean: bool) -> &[String] { &self.core().brackets[usize::from(clean)] }
}

#[derive(Default)]
struct HistoryIndex {
    str_cursor: usize,
    tri_cursor: usize,
    calls: usize,
    tri_calls: usize,
    exact_sf: FxMap<String, Vec<usize>>,
    brackets_raw: FxMap<String, Vec<usize>>,
    norm_names: FxMap<String, Vec<usize>>,
    trigrams: FxMap<u32, Vec<usize>>,
}

impl HistoryIndex {
    fn sync_strs(&mut self, records: &[ReferenceSource]) {
        for (idx, e) in records.iter().enumerate().skip(self.str_cursor) {
            self.insert_str_entry(idx, e, false);
        }
        self.str_cursor = records.len();
    }
    fn insert_str_entry(&mut self, idx: usize, e: &ReferenceSource, sorted: bool) {
        let c = e.core();
        let push = |list: &mut Vec<usize>| {
            if sorted { push_unique_sorted(list, idx); } else { list.push(idx); }
        };
        if let Some(exact) = e.short_opt().map(|_| trim_brackets_ws(&c.short_norm)).filter(|s| !s.is_empty()) {
            push(self.exact_sf.entry(exact.to_owned()).or_default());
        }
        if sorted { return; }
        if e.verbatim.as_bytes().contains(&b'[') {
            for b in &c.brackets[0] { self.brackets_raw.entry(b.clone()).or_default().push(idx); }
        }
        for p in c.norm_names.iter().filter(|p| !p.is_empty()) {
            self.norm_names.entry(p.clone()).or_default().push(idx);
        }
    }
    fn update_short_form(&mut self, idx: usize, e: &ReferenceSource) {
        if self.str_cursor > idx { self.insert_str_entry(idx, e, true); }
        if self.tri_cursor > idx && (e.short_form.is_some() || !e.names.is_empty() || !e.verbatim.is_empty()) {
            push_trigrams(&mut self.trigrams, &e.core().match_text, idx, true);
        }
    }
    fn sync_trigrams(&mut self, records: &[ReferenceSource]) {
        if self.tri_cursor >= records.len() { return; }
        if self.trigrams.is_empty() { self.trigrams.reserve(2048); }
        for (idx, e) in records.iter().enumerate().skip(self.tri_cursor) {
            if e.short_form.is_some() || !e.names.is_empty() || !e.verbatim.is_empty() {
                push_trigrams(&mut self.trigrams, &e.core().match_text, idx, false);
            }
        }
        self.tri_cursor = records.len();
    }
}

#[derive(Clone, Copy)]
pub(super) struct HScope { pub start: usize, pub end: usize, pub seq: Option<u32> }

#[derive(Default)]
pub(super) struct History {
    pub(super) records: Vec<ReferenceSource>,
    by_note: FxMap<u32, Vec<usize>>,
    with_short_form: Vec<usize>,
    with_bracket: Vec<usize>,
    pub(super) track_by_target: bool,
    by_target: FxMap<Target, Vec<usize>>,
    resolve_idx: RefCell<HistoryIndex>,
    only_seq: Option<u32>,
    has_other_seq: bool,
    pub(super) last_part_target: Option<Option<Target>>,
    pub(super) last_part_sequence: u32,
    pub(super) passed_history: Option<(Option<Target>, Vec<String>)>,
    pub(super) previous_note_records: (usize, usize),
    pub(super) previous_note_sources: Vec<Option<Target>>,
    pub(super) principal: Option<usize>,
    pub(super) note_sources: Vec<Option<Target>>,
    pub(super) target_parts: FxMap<Target, Vec<(Option<u32>, usize)>>,
}

#[inline]
fn seq_ok(sf: Option<u32>, e: &ReferenceSource) -> bool { sf.is_none_or(|s| e.sequence.is_none_or(|o| o == s)) }

impl History {
    pub(super) fn push_record(&mut self, rec: ReferenceSource) {
        let idx = self.records.len();
        if let Some(n) = rec.note { self.by_note.entry(n).or_default().push(idx); }
        if rec.short_form.is_some() { self.with_short_form.push(idx); }
        if rec.verbatim.as_bytes().contains(&b'[') { self.with_bracket.push(idx); }
        if self.track_by_target {
            if let Some(t) = rec.target { self.by_target.entry(t).or_default().push(idx); }
        }
        if let Some(s) = rec.sequence {
            match self.only_seq {
                None if !self.has_other_seq => self.only_seq = Some(s),
                Some(prev) if prev != s => {
                    self.only_seq = None;
                    self.has_other_seq = true;
                }
                _ => {}
            }
        }
        self.records.push(rec);
    }

    pub(super) fn set_record_short_form(&mut self, idx: usize, short: String) {
        let rec = &mut self.records[idx];
        let was_none = rec.short_form.is_none();
        rec.short_form = Some(short);
        rec.core.take();
        rec.heavy.take();
        self.resolve_idx.borrow_mut().update_short_form(idx, rec);
        if was_none { push_unique_sorted(&mut self.with_short_form, idx); }
    }

    pub(super) fn scope_all(&self) -> HScope { self.scope(0, self.records.len(), None) }
    pub(super) fn scope_prev_note(&self) -> HScope {
        self.scope(self.previous_note_records.0, self.previous_note_records.1, None)
    }
    pub(super) fn scope(&self, start: usize, end: usize, seq: Option<u32>) -> HScope {
        let eff = seq.filter(|&s| self.has_other_seq || self.only_seq.is_some_and(|o| o != s));
        let end = end.min(self.records.len());
        HScope { start: start.min(end), end, seq: eff }
    }

    fn iter_all(&self, sc: HScope) -> impl Iterator<Item = &ReferenceSource> + Clone {
        self.records[sc.start..sc.end].iter().filter(move |e| seq_ok(sc.seq, e))
    }
    fn iter_indices<'s>(&'s self, indices: &'s [usize], sc: HScope) -> impl Iterator<Item = &'s ReferenceSource> + Clone {
        slice_range(indices, sc.start, sc.end).iter().map(|&i| &self.records[i]).filter(move |e| seq_ok(sc.seq, e))
    }
    fn iter_sf(&self, sc: HScope) -> impl Iterator<Item = &ReferenceSource> + Clone {
        self.iter_indices(&self.with_short_form, sc)
    }
    pub(super) fn any_short_form(&self, sc: HScope, pred: impl FnMut(&ReferenceSource) -> bool) -> bool {
        self.iter_sf(sc).any(pred)
    }

    fn origins_for(&self, sc: HScope, target: Target, exclude_note: Option<u32>, name: &Name) -> Option<bool> {
        if !self.track_by_target { return None; }
        let mut any_origin = false;
        for o in self.by_target.get(&target).into_iter().flat_map(|l| self.iter_indices(l, sc)) {
            if o.note == exclude_note || o.is_ref() { continue; }
            any_origin = true;
            if name.named_by(o) || (!name.wanted.is_empty() && name.short_of(o) == name.wanted) { return Some(true); }
        }
        Some(!any_origin)
    }

    fn unique_str_idx(
        &self, sc: HScope, pick: fn(&HistoryIndex) -> &FxMap<String, Vec<usize>>, key: &str,
        allow: impl Fn(&ReferenceSource) -> bool,
    ) -> Option<Target> {
        self.resolve_idx.borrow_mut().sync_strs(&self.records);
        let idx = self.resolve_idx.borrow();
        unique_target(self.iter_indices(pick(&idx).get(key)?, sc).filter(|e| allow(e)))
    }

    fn unique_bracket(
        &self, sc: HScope, key: &str, clean: bool, use_idx: bool, allow: impl Fn(&ReferenceSource) -> bool,
    ) -> Option<Target> {
        if !clean && use_idx { return self.unique_str_idx(sc, |i| &i.brackets_raw, key, allow); }
        (!key.is_empty()).then(|| unique_target(
            self.iter_indices(&self.with_bracket, sc)
                .filter(|&e| allow(e) && e.verbatim.contains('[') && e.brackets(clean).iter().any(|b| b == key)),
        )).flatten()
    }

    pub(super) fn resolve_named(&self, sc: HScope, hint: &str) -> Option<Target> {
        if let (Some(t), "exact_sf" | "token_sf" | "bracket_definition") =
            self.resolve_hint(sc, None, hint, None, false, false, false, None, None, &[], |_| true, false)
        { return Some(t); }
        let norm = short_forms::ref_normalize(hint);
        let name = trim_name_norm(&norm);
        if name.is_empty() { return None; }
        if sc.end - sc.start >= 8 { return self.unique_str_idx(sc, |i| &i.norm_names, name, |_| true); }
        unique_target(self.iter_all(sc).filter(|e| e.core().norm_names.iter().any(|p| p == name)))
    }

    pub(super) fn resolve_exact_or_bracket(&self, sc: HScope, hint: &str) -> Option<Target> {
        let norm_owned = short_forms::ref_normalize(hint);
        let norm = trim_brackets_ws(&norm_owned);
        if norm.is_empty() { return None; }
        let use_idx = sc.end - sc.start >= 8;
        let exact = if use_idx { self.unique_str_idx(sc, |i| &i.exact_sf, norm, |_| true) } else {
            unique_target(self.iter_sf(sc).filter(|e| trim_brackets_ws(&e.core().short_norm) == norm))
        };
        exact.or_else(|| self.unique_bracket(sc, norm, false, use_idx, |_| true))
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_hint(
        &self, sc: HScope, number: Option<u64>, hint: &str, sequence: Option<u32>,
        words_mode: bool, clean_sf: bool, best_fit: bool,
        resolver: Option<&Resolver<'_, '_>>, body: Option<&str>, pins: &[crate::Pinpoint],
        allow: impl Fn(&ReferenceSource) -> bool, try_verb: bool,
    ) -> (Option<Target>, &'static str) {
        let name = Name::new(hint, words_mode, clean_sf);
        let fits_on = |e: &ReferenceSource| {
            resolver.is_none_or(|r| {
                e.target.is_none_or(|t| e.part.is_some_and(|p| !r.citation_part(p)) || r.locator_fits(pins, &t, true))
            })
        };
        let numbered = match number.map(|n| self.note_reading(sc, &name, hint, n, sequence, clean_sf, best_fit, resolver, body, pins)) {
            Some((t, r)) if t.is_some() || !matches!(r, "note_name_conflict" | "note_without_authority") => return (t, r),
            numbered => numbered.map(|(_, r)| r),
        };
        if name.normalized.is_empty() && name.tokens.is_empty() { return (None, numbered.unwrap_or("abstain_no_hint")); }
        let (mut abstain, cell, span_len) = ("abstain_no_match", &self.resolve_idx, sc.end - sc.start);
        let use_idx = {
            let mut idx = cell.borrow_mut();
            idx.calls += 1;
            idx.str_cursor > 0 || (idx.calls >= 2 && span_len >= 16)
        };
        for (method, ambiguous) in [
            ("exact_sf", "abstain_ambiguous_exact_sf"),
            ("token_sf", "abstain_ambiguous_token_sf"),
            ("token_verb", "abstain_ambiguous_token_verb"),
        ] {
            let (is_exact, use_verb) = (method == "exact_sf", method == "token_verb");
            let empty = if is_exact { name.wanted.is_empty() } else { name.tokens.is_empty() };
            if (!try_verb && use_verb) || (numbered.is_some() && !is_exact) || empty { continue; }
            let use_tri = !is_exact && !name.words && {
                let mut idx = cell.borrow_mut();
                idx.tri_calls += 1;
                idx.tri_cursor > 0 || (idx.tri_calls >= 3 && span_len >= 48)
            };
            let (mut any, mut conflict, mut unique) = (false, false, None::<Option<Target>>);
            let mut check = |e: &ReferenceSource| {
                let hit = if is_exact { name.short_of(e) == name.wanted }
                    else if use_verb { name.named_by(e) } else { name.short_named(e) };
                if !hit || !fits_on(e) { return false; }
                any = true;
                if name.words && e.target.is_none() { return false; }
                match unique {
                    None => unique = Some(e.target),
                    Some(prev) if prev != e.target => { conflict = true; return true; }
                    _ => {}
                }
                false
            };
            if is_exact && use_idx && !name.clean && !name.keyed {
                cell.borrow_mut().sync_strs(&self.records);
                if let Some(list) = cell.borrow().exact_sf.get(&name.wanted) {
                    for e in self.iter_indices(list, sc) {
                        if allow(e) && check(e) { break; }
                    }
                }
            } else if use_tri {
                cell.borrow_mut().sync_trigrams(&self.records);
                let idx = cell.borrow();
                let mut best: Option<&[usize]> = None;
                for tri in name.tokens.iter().flat_map(|t| t.as_bytes().windows(3).filter_map(alnum_tri)) {
                    let Some(list) = idx.trigrams.get(&tri) else {
                        best = Some(&[]);
                        break;
                    };
                    if best.is_none_or(|b| list.len() < b.len()) { best = Some(list.as_slice()); }
                }
                if let Some(list) = best {
                    for e in self.iter_indices(list, sc) {
                        if allow(e) && check(e) { break; }
                    }
                } else {
                    drop(idx);
                    if use_verb { self.iter_all(sc).any(|e| allow(e) && check(e)); }
                    else { self.iter_sf(sc).any(|e| allow(e) && check(e)); }
                }
            } else if use_verb {
                self.iter_all(sc).any(|e| allow(e) && check(e));
            } else {
                self.iter_sf(sc).any(|e| allow(e) && check(e));
            }
            if !any { continue; }
            if !conflict {
                if let Some(Some(t)) = unique { return (Some(t), method); }
            }
            abstain = ambiguous;
            break;
        }
        if !name.normalized.is_empty() {
            if let Some(t) = self.unique_bracket(sc, &name.normalized, clean_sf, use_idx, &allow) {
                return (Some(t), "bracket_definition");
            }
        }
        (None, numbered.unwrap_or(abstain))
    }

    #[allow(clippy::too_many_arguments)]
    fn note_reading(
        &self, sc: HScope, name: &Name, hint: &str, number: u64, sequence: Option<u32>,
        clean_sf: bool, best_fit: bool, resolver: Option<&Resolver<'_, '_>>,
        body: Option<&str>, pins: &[crate::Pinpoint],
    ) -> (Option<Target>, &'static str) {
        let in_num: Vec<_> = u32::try_from(number).ok().and_then(|n| self.by_note.get(&n))
            .map_or_else(Vec::new, |l| self.iter_indices(l, sc).collect());
        if in_num.is_empty() { return (None, "note_without_authority"); }
        let local = sequence.filter(|&seq| in_num.iter().any(|e| e.sequence == Some(seq)));
        if local.is_none() && sequence.is_some() {
            let mut seqs = in_num.iter().filter_map(|e| e.sequence).peekable();
            if seqs.peek().is_some() && Unique::by_eq(seqs).one().is_none() { return (None, "abstain_ambiguous_note_number_scope"); }
        }
        let mut sources: Vec<_> = match local {
            Some(seq) => in_num.into_iter().filter(|e| e.sequence == Some(seq)).collect(),
            None => in_num,
        };
        let unnamed = name.normalized.is_empty() && name.tokens.is_empty();
        let named_here = || sources.iter().any(|e| name.named_by(e) || name.short_of(e) == name.wanted);
        if let Some(r) = resolver.filter(|_| unnamed || named_here()) {
            let fitting: Vec<_> = sources.iter().copied().filter(|e| {
                e.target.is_none_or(|t| e.part.is_some_and(|p| !r.citation_part(p)) || r.locator_fits(pins, &t, true))
            }).collect();
            if fitting.iter().all(|e| e.target.is_none()) && sources.iter().any(|e| e.target.is_some()) {
                return (None, "locator_conflict");
            }
            sources = fitting;
        }
        let pick_pref = |pool: &[&ReferenceSource]| resolver.and_then(|r| {
            unique_identified(pool.iter().copied().filter(|e| e.target.is_none_or(|t| r.locator_fits(pins, &t, false))))
        });
        if unnamed {
            return name.pick(sources.iter().copied()).map(|t| (t, "note_only"))
                .or_else(|| body.and_then(|b| body_named(b, &sources)))
                .or_else(|| pick_pref(&sources).map(|t| (t, "locator_preferred")))
                .map_or((None, "ambiguous_note"), |(t, r)| (Some(t), r));
        }
        let exact_sf = |e: &&ReferenceSource| { let s = name.short_of(e); !s.is_empty() && s == name.wanted };
        if !name.wanted.is_empty() && (name.words || sources.len() > 1) {
            if let Some(t) = name.pick(sources.iter().copied().filter(exact_sf)) { return (Some(t), "note_short_form"); }
        }
        let origin_agrees = |e: &ReferenceSource| !e.is_ref() || e.target.is_none_or(|t| self.origins_for(sc, t, e.note, name).unwrap_or(true));
        let named: Vec<_> = sources.iter().copied().filter(|e| name.named_by(e) && origin_agrees(e)).collect();
        if let Some(t) = name.pick(named.iter().copied()) { return (Some(t), "note_number"); }
        if named.len() > 1 {
            let in_short = (name.tokens.len() >= 2).then(|| name.pick(named.iter().copied().filter(|e| name.short_named(e)))).flatten();
            let in_names = (!name.tokens.is_empty()).then(|| name.pick(named.iter().copied().filter(|e| {
                e.names.iter().chain(e.short_form.iter()).any(|n| {
                    let norm = short_forms::ref_normalize(n);
                    name.tokens.iter().all(|tok| norm.contains(tok.as_str()))
                })
            }))).flatten();
            if let Some(t) = in_short.or(in_names) { return (Some(t), "note_short_form"); }
            let ws = word_tokens(hint, 1);
            let (mut best, mut target, mut tied) = (0usize, None, false);
            for e in &named {
                if let Some(t) = e.target {
                    let score = ws.iter().filter(|w| e.work_words().contains(*w)).count();
                    if score > best {
                        best = score;
                        target = Some(t);
                        tied = false;
                    } else if score == best && target != Some(t) {
                        tied = true;
                    }
                }
            }
            if !tied && best >= 1 { if let Some(t) = target { return (Some(t), "distinguishing_words"); } }
            if let Some(t) = pick_pref(&named) { return (Some(t), "locator_preferred"); }
        }
        if let Some(t) = name.pick(named.iter().copied().filter(|e| !e.is_ref())) { return (Some(t), "note_number"); }
        let suffix: Vec<_> = sources.iter().copied().filter(|e| {
            let short = ref_tokens_norm(&short_forms::ref_normalize(e.short_form.as_deref().unwrap_or("")));
            short.len() >= 2 && name.tokens.ends_with(&short)
        }).collect();
        let bracket = |pool: &[&ReferenceSource]| (!name.normalized.is_empty()).then(|| unique_target(
            pool.iter().copied().filter(|e| e.verbatim.contains('[') && e.brackets(clean_sf).iter().any(|b| b == &name.normalized)),
        )).flatten();
        if !named.is_empty() {
            return bracket(&named).or_else(|| unique_target(suffix.iter().copied()))
                .map_or((None, "abstain_ambiguous_note_number"), |t| (Some(t), "bracket_definition"));
        }
        if let Some(t) = unique_target(suffix.iter().copied()) { return (Some(t), "note_number_short_form_suffix"); }
        if !suffix.is_empty() { return (None, "abstain_ambiguous_note_number_suffix"); }
        if let Some(t) = bracket(&sources) { return (Some(t), "bracket_definition"); }
        if let [word] = word_tokens(hint, 5).as_slice() {
            let near = sources.iter().copied()
                .filter(|e| e.work_words().iter().any(|h| word != h && within_edit_distance(word, h, 1, false)));
            if let Some(t) = unique_identified(near) { return (Some(t), "near_name"); }
        }
        let descriptive = resolver.is_some_and(|r| r.linking.descriptive_names);
        if descriptive && !name.tokens.is_empty()
            && !self.records[..sc.end].iter().any(|e| { let h = e.work_words(); name.tokens.iter().all(|t| h.contains(t)) })
        {
            if let Some(t) = unique_identified(sources.iter().copied()) { return (Some(t), "note_single_work"); }
        }
        if best_fit {
            let ws = word_tokens(hint, 4);
            let held = |e: &ReferenceSource| {
                let h = e.work_words();
                let exact = ws.iter().filter(|w| h.contains(*w)).count();
                let near = ws.iter().filter(|w| !h.contains(*w) && w.chars().count() >= 5
                    && h.iter().any(|o| within_edit_distance(w, o, 1, true))).count();
                (exact, near)
            };
            let scored: Vec<_> = sources.iter().filter_map(|e| e.target.map(|t| (held(e), t))).collect();
            let best = scored.iter().map(|((e, n), _)| e + n).max().unwrap_or(0);
            let leaders = scored.iter().filter(|((e, n), _)| e + n == best);
            let telling = leaders.clone().all(|((e, n), _)| *n > 0 || *e >= 2);
            let elsewhere = self.iter_all(sc).any(|e| !e.in_note(number) && e.target.is_some()
                && !sources.iter().any(|own| own.target == e.target) && held(e).0 == ws.len());
            if !ws.is_empty() && best > 0 && telling && !elsewhere {
                if let Some(t) = Unique::by_eq(leaders.map(|(_, t)| *t)).one() { return (Some(t), "note_best_fit"); }
            }
        }
        (None, "note_name_conflict")
    }

    fn inferred_fallback(&self, sc: HScope, text: &str, notes: &[u64]) -> Option<(Target, &'static str)> {
        let cands = short_forms::reference_candidates(text);
        let reg: Vec<_> = self.iter_all(sc).filter(|e| notes.is_empty() || notes.iter().any(|&n| e.in_note(n))).collect();
        if let Some(&n) = notes.first().filter(|_| cands.is_empty() && short_forms::note_digits(text).next().is_some()) {
            if let Some(t) = unique_target(reg.iter().copied().filter(|e| e.in_note(n) && !e.is_ref())) {
                return Some((t, "bare_note_unique_citation"));
            }
        }
        let keys: HashSet<_> = cands.iter().map(|v| legal_text::fold(v)).collect();
        let inf: Vec<_> = reg.iter().copied()
            .filter(|e| e.inferred_forms().iter().any(|f| keys.contains(&legal_text::fold(f)))).collect();
        if inf.is_empty() { return None; }
        let auth = reg.iter().copied().filter(|e| keys.contains(&legal_text::fold(e.short_form.as_deref().unwrap_or(""))));
        unique_target(inf.into_iter().chain(auth)).map(|t| (t, "inferred_short_form"))
    }
}

struct Name { normalized: String, tokens: Vec<String>, wanted: String, words: bool, clean: bool, keyed: bool }

impl Name {
    fn new(hint: &str, words: bool, clean: bool) -> Self {
        let raw_norm = short_forms::ref_normalize(hint);
        let normalized = trim_brackets_ws(&raw_norm).to_owned();
        let keyed = clean || words;
        let mut tokens = if words { word_tokens(hint, 3) } else { ref_tokens_norm(&raw_norm) };
        tokens.extend(hint.split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() == 2 && w.bytes().all(|c| c.is_ascii_uppercase())).map(str::to_ascii_lowercase));
        let wanted = if keyed { name_key(hint) } else { normalized.clone() };
        Self { tokens, wanted, normalized, words, clean, keyed }
    }
    fn named_by(&self, e: &ReferenceSource) -> bool {
        if self.words {
            let held = e.work_words();
            self.tokens.iter().all(|t| held.contains(t))
        } else {
            let text = &e.core().match_text;
            self.tokens.iter().all(|t| text.contains(t.as_str()))
        }
    }
    fn short_of<'a>(&self, e: &'a ReferenceSource) -> Cow<'a, str> {
        let Some(short) = e.short_opt() else { return Cow::Borrowed("") };
        if !self.clean && !self.keyed { return Cow::Borrowed(trim_brackets_ws(&e.core().short_norm)); }
        let s = if self.clean { short_forms::clean_short_form(short) } else { short.to_owned() };
        Cow::Owned(if self.keyed { name_key(&s) } else { trim_brackets_ws(&short_forms::ref_normalize(&s)).to_owned() })
    }
    fn short_named(&self, e: &ReferenceSource) -> bool {
        let Some(short) = e.short_opt().filter(|_| !self.tokens.is_empty()) else { return false };
        let names_article = |words: fn(&str) -> Vec<String>| {
            let Some(q) = short.find(['“', '"', '«']).filter(|&q| short[..q].trim_end().ends_with(',')) else { return true };
            let authors = words(&short[..q]);
            self.tokens.iter().any(|t| authors.contains(t)) || words(&short[q..]).starts_with(&self.tokens)
        };
        if self.words {
            let held = word_tokens(short, 1);
            self.tokens.iter().all(|t| held.contains(t)) && names_article(|v| word_tokens(v, 3))
        } else {
            let written = &e.core().short_norm;
            self.tokens.iter().all(|t| written.contains(t.as_str()))
                && names_article(|v| ref_tokens_norm(&short_forms::ref_normalize(v)))
        }
    }
    fn pick<'a>(&self, pool: impl IntoIterator<Item = &'a ReferenceSource>) -> Option<Target> {
        if self.words { unique_identified(pool) } else { unique_target(pool) }
    }
}

fn body_named(body: &str, pool: &[&ReferenceSource]) -> Option<(Target, &'static str)> {
    let said = legal_text::folded_words(body);
    let ids: Vec<_> = pool.iter().copied().filter(|e| e.target.is_some()).collect();
    let short = ids.iter().copied().filter(|e| {
        let s = legal_text::folded_words(&short_forms::clean_short_form(e.short_form.as_deref().unwrap_or("")));
        !s.is_empty() && said.windows(s.len()).any(|w| w == s.as_slice())
    });
    if let Some(t) = unique_identified(short) { return Some((t, "body_short_form")); }
    let ws: Vec<Vec<_>> = ids.iter().map(|e| {
        crate::format::distinctive_party_words(e.names.first().unwrap_or(&e.verbatim)).into_iter()
            .filter(|w| w.chars().count() >= 4 && w.chars().all(char::is_alphabetic)).collect()
    }).collect();
    let named = ids.iter().enumerate().filter(|&(at, _)| ws[at].iter().any(|w| said.contains(w)
        && !ws.iter().enumerate().any(|(o, th)| o != at && th.contains(w)))).map(|(_, e)| *e);
    unique_identified(named).map(|t| (t, "body_name"))
}

impl<'a, 't> Resolver<'a, 't> {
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

    pub(super) fn part_supra(&self, part: &'a SourcePart, positions: &[(usize, usize)], history: &History,
        limit: usize, sequence: u32, position: Option<usize>) -> Found {
        self.resolve_supra_text(position.map_or(part.text.as_str(), |p| self.supra_clause(part, positions, p)),
            history, limit, Some(sequence), position)
    }

    pub(super) fn is_history(&self, note: usize, before: usize, index: usize) -> bool {
        self.history_heads.get(&index).is_some_and(|heads| {
            heads.iter().any(|&p| self.note_of[p] == Some(note) && self.citations[p].span.start < before)
        })
    }

    pub(super) fn is_source(&self, part: &SourcePart, positions: &[(usize, usize)], fields: &crate::source::SourceFields) -> bool {
        positions.iter().any(|&(_, p)| self.citations[p].form != Form::Unknown)
            || fields.kind != "other" || !fields.short_form.is_empty() || !part.anchors.is_empty()
            || !fields.page_pinpoints.is_empty() || !fields.pinpoint_fragments.is_empty()
            || (!fields.link_candidate.is_empty() && fields.link_candidate != "other") || short_forms::names_year(&part.text)
    }

    pub(super) fn resolve_supra_text(&self, text: &str, history: &History, limit: usize, sequence: Option<u32>, at: Option<usize>) -> Found {
        let (notes, linking) = (short_forms::written_notes(text), self.linking);
        let written = notes.first().copied();
        let sc = history.scope(0, limit, written.and(sequence));
        let named = || {
            let hint = short_forms::reading_hints(text).into_iter().next().unwrap_or_default();
            history.resolve_exact_or_bracket(sc, &hint)
        };
        let pins = at.map_or(&[][..], |p| self.citations[p].pinpoints.as_slice());
        let check_locs = linking.locators && !pins.is_empty();
        if let (Some(number), Some(_)) = (written, self.notes) {
            let carrying = u32::try_from(number).ok().map_or(0, |n32| match sequence {
                Some(s) => self.note_counts.get(&(n32, s)).copied().unwrap_or(0),
                None => self.note_counts_any_seq.get(&n32).copied().unwrap_or(0)});
            if carrying == 0 { if let Some(target) = named() { return (Some(target), "named_short_form", written); } }
            if carrying != 1 { return (None, if carrying == 0 { "note_out_of_range" } else { "ambiguous_note" }, written); }
        }
        let body = at.filter(|_| linking.body_names).and_then(|p| self.body_clause(p));
        let drift_check = |target: Target| -> Option<bool> {
            let written = written.filter(|_| linking.confirmed_drift)?;
            let has_target_in = |num: u64| history.iter_all(sc).any(|e| e.in_note(num) && e.target == Some(target));
            if has_target_in(written) { return None; }
            let drifted = self.drift.zip(i64::try_from(written).ok()).and_then(|(d, w)| u64::try_from(w + d).ok());
            Some(drifted.is_some_and(has_target_in))
        };
        let hints = short_forms::reading_hints(text);
        let loc_resolver = check_locs.then_some(self);
        let hint_list: Vec<&str> = if hints.is_empty() { vec![""] } else { hints.iter().map(String::as_str).collect() };
        let (mut first, mut hit) = (None, None);
        for hint in hint_list {
            let res = history.resolve_hint(
                sc, written, hint, sequence, linking.name_matching, linking.short_forms,
                linking.note_best_fit, loc_resolver, body, pins, |_| true, true,
            );
            if res.0.is_some() {
                hit = Some(res);
                break;
            }
            first.get_or_insert(res);
        }
        let (strict, reason) = hit.unwrap_or_else(|| first.expect("a hint"));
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
        if let Some((t, r)) = linking.inferred_short_forms.then(|| history.inferred_fallback(sc, text, &notes)).flatten() {
            return (Some(t), r, written);
        }
        (None, reason, written)
    }

    pub(super) fn locator_fits(&self, pins: &[crate::Pinpoint], target: &Target, strict: bool) -> bool {
        let Some(first) = pins.first() else { return true };
        let pin = if first.kind == crate::PinpointKind::Paragraph {
            pins.iter().find(|p| matches!(p.kind, crate::PinpointKind::Article | crate::PinpointKind::Section
                | crate::PinpointKind::Subsection | crate::PinpointKind::Rule
                | crate::PinpointKind::Schedule | crate::PinpointKind::Recital)).unwrap_or(first)
        } else { first };
        match target {
            Target::Authority(auth) => {
                let mut fb = [0usize; 1];
                let members = self.auth_member_slice(*auth, &mut fb);
                members.is_empty() || members.iter().any(|&p| self.citation_fits(pin, &self.citations[p], strict))
            }
            Target::Source(_) if strict => true,
            Target::Source(index) => {
                use crate::PinpointKind as K;
                let kind = self.source_parts[*index].fields.kind.as_str();
                match pin.kind {
                    K::Section | K::Subsection | K::Article | K::Schedule | K::Clause | K::Rule
                    | K::Order | K::Regulation | K::Recital | K::Division | K::Item | K::Preamble => !matches!(kind, "case" | "journal"),
                    K::Paragraph => kind != "journal",
                    _ => true,
                }
            }
        }
    }

    pub(super) fn citation_fits(&self, pin: &crate::Pinpoint, citation: &Citation, strict: bool) -> bool {
        use crate::{Authority as A, Format as F, PinpointKind as K};
        let (number, case, article) = (pin.first.parse::<u64>().ok(), citation.authority == A::Case, citation.authority == A::Journal);
        match pin.kind {
            K::Section | K::Subsection if case => pin.span.text.trim_start().starts_with('§'),
            K::Section | K::Subsection => (strict || !article) && (!citation.authority.is_legislation()
                    || (!matches!(citation.authority, A::CourtRule | A::Treaty) && !citation_title_has_any(citation, &["directive", "rules"])))
                && (self.extents.is_empty() || {
                    let annual = citation.fields.series.as_deref()
                        .and_then(|s| crate::key::selected_series(citation, crate::registry::registry(), s))
                        .is_some_and(|s| s.kind() == crate::registry::SeriesKind::AnnualStatutes);
                    let num = pin.first.split(|c: char| !c.is_ascii_digit()).next().and_then(|d| d.parse::<u64>().ok());
                    let secs = num.filter(|_| !annual).and_then(|_| self.extent(citation)).and_then(|e| e.sections);
                    !matches!((num, secs), (Some(n), Some([lo, hi])) if !(lo..=hi).contains(&n))
                }),
            K::Rule | K::Order | K::Regulation => !case && (strict || !article) && (!citation.authority.is_legislation()
                    || matches!(citation.authority, A::CourtRule | A::Regulation)
                    || citation_title_has_any(citation, &["rule", "rules", "regulation", "regulations", "order", "procedure"])),
            K::Article => !case && (strict || !article) && (!citation.authority.is_legislation()
                    || matches!(citation.authority, A::Constitution | A::Treaty) || citation.format == Some(F::Code)
                    || citation.language.as_deref() == Some("fr") || citation_title_has_any(citation, &[
                        "constitution", "charter", "charte", "convention", "treaty", "protocol", "covenant",
                        "directive", "regulation", "regulations", "code", "statute", "articles", "loi", "order", "law",
                        "declaration", "rights",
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

    pub(super) fn bare_locator_target(&self, position: usize, history: &History) -> (Option<Target>, &'static str) {
        let citation = &self.citations[position];
        let statute = |target: &Target| matches!(target, Target::Authority(i)
            if self.position_of(*i).is_some_and(|p| self.citations[p].authority.is_legislation())
                && self.locator_fits(&citation.pinpoints, target, true));
        if let Some(name) = citation.short_name.as_deref() {
            let target = history.resolve_named(history.scope_all(), name).filter(|t| statute(t));
            return (target, if target.is_some() { "bare_locator_named" } else { "bare_locator_unmatched" });
        }
        let implied = self.linking.implied_ibid.then(|| {
            let start = citation.span.start;
            let before = self.note_of[position].and_then(|note| {
                self.note_citations[note].iter().copied().filter(|&o| {
                    o != position && self.done[o] && !is_bare_locator(&self.citations[o]) && self.citations[o].span.end <= start
                }).max_by_key(|&o| self.citations[o].span.start)});
            before.map_or_else(|| history.previous_note_sources.iter().rev().find_map(|&t| t), |o| self.resolved[o])
        }).flatten().filter(|t| statute(t));
        let named = self.linking.body_names.then(|| self.body_clause(position)).flatten().and_then(|clause| {
            let targets: FxSet<Target> = history.records.iter().filter(|r| {
                r.short_form.iter().chain(&r.names).map(|n| n.split(',').next().unwrap_or("").trim())
                    .filter(|n| n.chars().filter(|c| c.is_alphabetic()).count() >= 4)
                    .any(|n| has_words(clause, n))
            }).filter_map(|r| r.target).filter(|t| statute(t)).collect();
            (targets.len() == 1).then(|| targets.into_iter().next()).flatten()});
        match (implied, named) {
            (Some(i), Some(n)) if i != n => (None, "bare_locator_conflict"),
            (Some(i), _) => (Some(i), "implied_ibid"),
            (None, Some(n)) => (Some(n), "bare_locator_body"),
            (None, None) => match self.principal_statute().filter(|_| self.linking.principal_statute && self.stands_alone(position)) {
                Some(t) if statute(&t) => (Some(t), "principal_statute"),
                _ => (None, "bare_locator_unresolved"),
            },
        }
    }

    pub(super) fn stands_alone(&self, position: usize) -> bool {
        let Some(text) = self.text else { return false };
        let start = self.citations[position].span.start;
        let Some(before) = text.get(text::window_start(text, start, 120)..start) else { return false };
        before.rsplit(['.', ';', ':', '(', ')', '\n']).next().unwrap_or("")
            .split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).all(|w| {
                text::matches_ascii_ci(w, &["see", "also", "cf", "and", "or", "under", "at", "in", "of", "to"])
                    || (!w.chars().next().is_some_and(char::is_uppercase) && !w.eq_ignore_ascii_case("ibid"))
            })
    }

    fn principal_statute(&self) -> Option<Target> {
        let (mut first, mut second) = (None::<(Target, usize)>, 0usize);
        for (&target, &count) in &self.leg_target_counts {
            if first.is_none_or(|(_, best)| count > best) {
                if let Some((_, best)) = first { second = second.max(best); }
                first = Some((target, count));
            } else if count > second { second = count; }
        }
        first.filter(|&(_, count)| count >= 3 && count >= 2 * second).map(|(t, _)| t)
    }

    fn body_clause(&self, at: usize) -> Option<&'a str> {
        let (text, notes) = (self.text?, self.notes?);
        let anchor = notes[self.note_of[at]?].anchor?;
        if anchor > text.len() || !text.is_char_boundary(anchor) { return None; }
        let floor = text::window_start(text, anchor, 400);
        let floor = notes.iter().filter_map(|n| n.anchor).filter(|&o| o < anchor).max().map_or(floor, |o| o.max(floor));
        Some(&text[crate::find::styled_floor(text, floor, anchor)..anchor])
    }

    fn party_named(&self, text: &str) -> Option<usize> {
        let hint = short_forms::reading_hints(text).into_iter().next().unwrap_or_else(|| short_forms::supra_hint(text, true));
        let wanted = words(&hint);
        if wanted.is_empty() || crate::find::generic_party_words(&wanted) { return None; }
        let mut found = Vec::new();
        for (position, c) in self.citations.iter().enumerate() {
            if c.form != Form::Full || c.authority != Authority::Case || !self.done[position] { continue; }
            let p = c.parties.as_ref();
            let named = [p.and_then(|p| p.plaintiff.as_deref()), p.and_then(|p| p.defendant.as_deref())]
                .into_iter().flatten().any(|party| contains_words(&words(party), &wanted));
            if named && !found.contains(&self.full_authority[position]) { found.push(self.full_authority[position]); }
        }
        match found.as_slice() { [auth] => Some(*auth), _ => None }
    }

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
        if let Some(before) = self.text.and_then(|t| t.get(text::window_start(t, citation.span.start, 240)..citation.span.start)) {
            let para = &before[text::rfind_blank_line_end(before).unwrap_or(0)..];
            const PAREN_LEADS: [&str; 8] = [
                "citing ", "quoting ", "quoted in ", "cited in ", "relying on ", "see also ", "accord ", "discussed in "];
            if para.as_bytes().contains(&b'(') && super::rfind_open_paren(para)
                .is_some_and(|o| text::starts_ascii_ci(para[o + 1..].trim_start(), &PAREN_LEADS))
            { return true; }
        }
        let (Some(prev), Some(text)) = (previous, self.text) else { return false };
        let (prev_end, prev_core_end, start) = (
            self.citations[prev].full_span.end, self.citations[prev].span.end, citation.span.start);
        if prev_core_end <= start && start < prev_end
            && text.get(prev_core_end..start).filter(|s| !text::has_blank_line(s))
                .is_some_and(|inner| super::paren_depth_bytes(inner.as_bytes()) > 0)
        { return true; }
        let Some(gap) = text.get(prev_end..start)
            .filter(|g| prev_end <= start && g.len() <= 1200 && !text::has_blank_line(g)) else { return false };
        let after_comma = gap.trim_start().strip_prefix(',').unwrap_or(gap).trim_start();
        if !gap.contains(';') && text::starts_ascii_ci(after_comma, text::word_list("history_leads")) { return true; }
        if !gap.as_bytes().contains(&b'(') { return false; }
        let prev_full = &self.citations[prev].full_span.text;
        let (mut depth, mut chars) = (0i32, gap.char_indices().peekable());
        let mut alpha_run = prev_full.chars().rev().take_while(|c| c.is_alphabetic()).count();
        let mut ended_paren_or_digit = prev_full.chars().last().is_some_and(|c| c == ')' || c.is_ascii_digit());
        while let Some((_, ch)) = chars.next() {
            match ch {
                '(' => (depth, alpha_run, ended_paren_or_digit) = (depth + 1, 0, false),
                ')' => (depth, alpha_run, ended_paren_or_digit) = ((depth - 1).max(0), 0, true),
                ';' if depth == 0 => return false,
                '.' if depth == 0 => {
                    if chars.peek().is_none_or(|&(_, n)| n.is_whitespace()) && (ended_paren_or_digit || alpha_run >= 2) {
                        return false;
                    }
                    (alpha_run, ended_paren_or_digit) = (0, false);
                }
                _ if ch.is_alphabetic() => (alpha_run, ended_paren_or_digit) = (alpha_run + 1, false),
                _ if ch.is_ascii_digit() => (alpha_run, ended_paren_or_digit) = (0, true),
                _ => (alpha_run, ended_paren_or_digit) = (0, false),
            }
        }
        depth > 0
    }

    pub(super) fn history_named(&self, target: &Target, text: &str) -> Option<Target> {
        let Target::Authority(auth) = target else { return None };
        let own = (!self.history_targets.is_empty() && text.contains('('))
            .then(|| self.authority_members.get(auth).map(Vec::as_slice)).flatten()?;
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
        let prev_end = cite_end(&self.citations[previous]);
        let between = self.text.and_then(|t| t.get(prev_end..self.citations[position].span.start));
        let between_named = |b: &str| !super::ibid_names_in(b).is_empty();
        if let (Some(ci), Some(pi), Some(notes)) = (self.note_at(position), self.note_at(previous), self.notes) {
            let (cn, pn) = (&notes[ci], &notes[pi]);
            let gap_note = cn.number != u32::MAX && pn.number != u32::MAX && cn.number > pn.number.saturating_add(1)
                && notes.iter().any(|n| n.sequence == cn.sequence && n.number > pn.number && n.number < cn.number);
            if cn.sequence != pn.sequence || gap_note { return (None, "ibid_note_gap"); }
            if ci == pi && between.is_some_and(between_named) { return (None, "ibid_named_unmatched"); }
        } else if self.note_at(position).is_none() {
            if !self.linking.implied_ibid && self.citations[position].span.text.trim().trim_end_matches('.').eq_ignore_ascii_case("as above") {
                return (None, "ibid_prose_as_above");
            }
            let gap = self.citations[position].span.start.saturating_sub(prev_end);
            if gap > if !self.linking.implied_ibid { 600 } else { 1_200 } { return (None, "ibid_too_far"); }
            if let Some(between) = between {
                if gap > 400 && text::has_blank_line(between) { return (None, "ibid_paragraph_gap"); }
                let has_para = |sep: &str| between.split(sep).skip(1).filter(|s| !s.trim().is_empty()).nth(1).is_some();
                if has_para("\n\n") || has_para("\r\n\r\n") { return (None, "ibid_intervening_paragraph"); }
                let (mut prev_num_line, mut bracket_notes) = (false, 0u8);
                for line in between.split('\n').skip(1) {
                    if prev_num_line { return (None, "ibid_intervening_note_line"); }
                    let t = line.trim();
                    if t.strip_prefix('[').and_then(|s| s.split_once(']'))
                        .is_some_and(|(n, _)| (1..=4).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
                    {
                        bracket_notes = bracket_notes.saturating_add(1);
                        if bracket_notes >= 2 { return (None, "ibid_intervening_note_line"); }
                    }
                    let d = text::count_digits(t.as_bytes(), 0, usize::MAX);
                    prev_num_line = (1..=4).contains(&d) && t[d..].trim_start_matches(['.', ')', ' ', '\t']).len() >= 8;
                }
                if !self.linking.implied_ibid && position == previous + 1 && crate::source::has_intervening_authority(between) {
                    return (None, "ibid_intervening_authority");
                }
                if between_named(between) { return (None, "ibid_named_unmatched"); }
                let tail = between.rsplit('\n').next().unwrap_or("").trim_start();
                let d = text::count_digits(tail.as_bytes(), 0, usize::MAX);
                let opens_note = (1..=4).contains(&d) && tail[d..].trim_matches(|c: char| matches!(c, '.' | ')' | ' ' | '\t')).is_empty();
                if !self.linking.implied_ibid && opens_note && text::has_blank_line(between) {
                    if let Some(text) = self.text {
                        let para_start = text::rfind_blank_line_end(&text[..self.citations[previous].span.start]).unwrap_or(0);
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
            Target::Authority(a) => self.auth_member_slice(*a, &mut fallback),
            Target::Source(_) => &[],
        };
        if citation.pinpoints.first().is_none_or(|p| p.kind == crate::PinpointKind::Page)
            && target_positions.iter().any(|&at| is_us(&self.citations[at]))
        {
            let pin = citation.fields.pin_cite.as_ref().or_else(|| citation.pinpoints.first().map(|p| &p.span));
            if target_positions.iter().filter(|&&at| is_us(&self.citations[at])).all(|&at| {
                let t = &self.citations[at];
                invalid_id_pin(t.authority == Authority::Case && t.format == Some(crate::Format::Reporter),
                    t.fields.page.as_deref(), pin.map(|p| p.text.as_str()))
            }) { return (None, "ibid_invalid_pinpoint"); }
        }
        (Some(link), "ibid_previous")
    }

    pub(super) fn by_name(&self, position: usize, hint: Option<String>, history: &History, sc: HScope) -> (Option<usize>, &'static str) {
        let Some(hint) = hint else { return (None, "no_hint") };
        if text::word_list("generic_hints").iter().any(|g| hint.trim().eq_ignore_ascii_case(g)) {
            return (None, "generic_hint");
        }
        let hint_trimmed = hint.trim().trim_matches(|c: char| !c.is_alphanumeric());
        let bare_caps = is_upper_len(hint_trimmed, 2, 5);
        let is_leg_ref = self.citations[position].authority.is_legislation();
        if !self.linking.short_forms && !is_leg_ref && bare_caps
            && !history.any_short_form(sc, |e| e.short_form.as_deref().is_some_and(|sf| sf.eq_ignore_ascii_case(hint_trimmed)))
        {
            let anonymized_case_party = !is_court_tag(hint_trimmed) && !crate::find::is_non_statute_acronym(hint_trimmed)
                && self.idx.full.iter().any(|&(_, o)| {
                    let c = &self.citations[o];
                    c.authority == Authority::Case && c.parties.as_ref().is_some_and(|p| {
                        p.plaintiff.as_deref() == Some(hint_trimmed) || p.defendant.as_deref() == Some(hint_trimmed)
                    })});
            if !anonymized_case_party { return (None, "bare_abbrev_hint"); }
        }
        let ref_court_tag = explicit_court_tag(&self.citations[position].full_span.text);
        let filtered: Vec<_>;
        let base: &[(usize, usize)] = if is_leg_ref { &self.idx.leg_or_unknown } else { &self.idx.full };
        let candidates: &[(usize, usize)] = if ref_court_tag.is_none() { base } else {
            filtered = base.iter().copied().filter(|&(_, o)| {
                o != position && ref_court_tag.is_none_or(|t| candidate_matches_court_tag(&self.citations[o], t))
            }).collect();
            &filtered
        };
        let hw = words(&hint);
        let (target, reason) = self.name_in_registry(&hint, &hw, history, sc, candidates, true);
        let (target, reason) = if target.is_none() && is_leg_ref && matches!(reason, "no_match" | "safe_name_abstain" | "ambiguous_name") {
            match self.year_qualified_legislation(position, &hint, candidates) {
                Unique::One(a) => (Some(a), "name_only"),
                Unique::Many => (None, "ambiguous_name"),
                Unique::None => (target, reason),
            }
        } else { (target, reason) };
        if let Some(authority) = target {
            let hint_years = explicit_years(&hint);
            if !hint_years.is_empty() && is_leg_ref {
                let cand_years: Vec<u16> = candidates.iter().filter(|&&(a, _)| a == authority).flat_map(|&(_, o)| {
                    let c = &self.citations[o];
                    explicit_years(c.style.as_ref().map_or("", |s| s.text.as_str()))
                        .into_iter().chain(explicit_years(&c.span.text))
                }).collect();
                if !years_overlap(&hint_years, &cand_years) { return (None, "legislation_year_mismatch"); }
            }
            if is_leg_ref && !self.linking.short_forms && bare_caps {
                let (mut exact_sf, mut explicit_sf, mut style_word, mut has_other_sf) = (false, false, false, false);
                for &(_, o) in candidates.iter().filter(|&&(a, _)| a == authority) {
                    let c = &self.citations[o];
                    if let Some(sf) = c.explicit_short_name.as_deref() {
                        has_other_sf = true;
                        let eq = sf.eq_ignore_ascii_case(hint_trimmed);
                        exact_sf |= eq;
                        explicit_sf |= eq || acronym_of(sf).eq_ignore_ascii_case(hint_trimmed)
                            || sf.split_whitespace().last().is_some_and(|w| w.eq_ignore_ascii_case(hint_trimmed));
                    }
                    style_word |= title_or_span(c).split_whitespace().any(|w| w.eq_ignore_ascii_case(hint_trimmed));
                }
                if !explicit_sf && !style_word && has_other_sf { return (None, "bare_abbrev_hint"); }
                if !exact_sf && hint_trimmed.len() >= 3 && self.idx.leg_full.iter().any(|&o| {
                    self.full_authority[o] != authority && self.citations[o].span.start < self.citations[position].span.start
                        && acronym_of(title_or_span(&self.citations[o])).eq_ignore_ascii_case(hint_trimmed)
                }) { return (None, "ambiguous_name"); }
            }
            if !self.linking.name_matching && is_leg_ref
                && !hint.as_bytes().windows(4).any(|w| matches!(w[0], b'1' | b'2') && w.iter().all(u8::is_ascii_digit))
            {
                fn stem(w: &str) -> &str { w.strip_suffix('s').filter(|s| s.len() >= 4).unwrap_or(w) }
                let mut norm_hw = hw.clone();
                authorities::normalize_leg_words(&mut norm_hw);
                let exact_base = (norm_hw.len() >= 2).then(|| norm_hw.join(" "));
                let auth_exact = exact_base.as_deref().is_some_and(|eb| {
                    self.authority_members.get(&authority).into_iter().flatten()
                        .any(|&p| authorities::legislation_base_title(&self.citations[p]).as_deref() == Some(eb))});
                let hw_f: Vec<&str> = hw.iter().map(String::as_str).filter(|w| w.len() >= 3 && !matches!(*w, "the" | "and" | "for")).collect();
                if hw_f.len() >= 2 {
                    let has_competing = self.idx.leg_full.iter().any(|&o| {
                        self.full_authority[o] != authority && self.citations[o].span.start < self.citations[position].span.start
                            && (!auth_exact || authorities::legislation_base_title(&self.citations[o]).as_deref().is_none_or(|b| Some(b) == exact_base.as_deref()))
                            && self.name_words(o).iter().any(|nw| hw_f.iter().all(|&h| nw.iter().any(|w| stem(w) == stem(h))))
                    });
                    if has_competing || contrasts_with_dated_version(self.text, cite_end(&self.citations[position]), &hint) {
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
        if self.notes.is_some() && self.note_at(position).is_none() && !hw.is_empty() && !crate::find::generic_party_words(&hw) {
            let noted_map = self.noted_full_by_words.get_or_init(|| {
                let mut map: FxMap<Vec<String>, Vec<(usize, usize)>> = FxMap::default();
                for (o, c) in self.citations.iter().enumerate() {
                    if self.note_at(o).is_some() && c.form == Form::Full && !cites_record(c) {
                        for nw in self.name_words(o) { map.entry(nw.clone()).or_default().push((self.full_authority[o], o)); }
                    }
                }
                map});
            if let Some(a) = noted_map.get(&hw).and_then(|entries| Unique::by_eq(entries.iter().copied()
                .filter(|&(_, o)| o != position && ref_court_tag.is_none_or(|t| candidate_matches_court_tag(&self.citations[o], t)))
                .map(|(a, _)| a)).one())
            { return (Some(a), "name_only"); }
        }
        (None, reason)
    }

    fn legislation_modifier_mismatch(&self, hint: &str, hint_words: &[String], authority: usize, candidates: &[(usize, usize)]) -> bool {
        if hint_words.is_empty() { return false; }
        let hint_amend = hint_words.iter().any(|w| matches!(w.as_str(), "amendment" | "amending" | "bill" | "bills"));
        if hint_words.len() < 2 || !hint_words.last().is_some_and(|w| is_leg_inst_word(w)) {
            let trimmed = hint.trim().trim_matches(|c: char| !c.is_alphanumeric());
            if hint_amend || !is_upper_len(trimmed, 2, 6) { return false; }
            let mut saw_leg = false;
            for &(_, pos) in candidates.iter().filter(|&&(a, p)| a == authority && self.citations[p].authority.is_legislation()) {
                let c = &self.citations[pos];
                if c.explicit_short_name.as_deref().is_some_and(|sf| words(sf) == hint_words) { return false; }
                saw_leg = true;
                if !citation_title_has_any(c, &["amendment", "amending"]) { return false; }
            }
            return saw_leg;
        }
        let is_stop = |w: &str| w.bytes().all(|b| b.is_ascii_digit()) || text::in_word_list("matcher_stop_words", w);
        let last_word = hint_words.last().map(String::as_str).unwrap_or("");
        let check_noun = text::in_word_list("leg_check_nouns", last_word);
        let hint_core: Vec<&str> = hint_words.iter().map(String::as_str).filter(|w| !is_stop(w) && !is_leg_inst_word(w)).collect();
        if hint_core.is_empty() && !check_noun { return false; }
        let mut saw_titled_leg = false;
        for &(_, pos) in candidates.iter().filter(|&&(a, p)| a == authority && self.citations[p].authority.is_legislation()) {
            let c = &self.citations[pos];
            if check_noun && super::candidate_matches_leg_noun(c, last_word, false) == Some(false) {
                saw_titled_leg = true;
                continue;
            }
            if c.explicit_short_name.as_deref().is_some_and(|sf| words(sf) == hint_words) { return false; }
            if hint_core.is_empty() { return false; }
            let title_words = words(title_or_span(c));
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
        self.idx.full.iter().copied().filter(move |&(_, other)| other != position)
    }

    fn name_in_registry(&self, hint: &str, hw: &[String], history: &History, sc: HScope,
        candidates: &[(usize, usize)], case_name_reference: bool) -> (Option<usize>, &'static str) {
        if hw.len() == 1 && (text::in_word_list("registry_name_stops", &hw[0])
            || crate::find::is_non_statute_acronym(hint.trim()) || crate::find::generic_party_words(hw))
        { return (None, "no_match"); }
        let mut cached_is_generic = None;
        let is_all_done = std::ptr::eq(candidates.as_ptr(), self.idx.full.as_ptr());
        let is_all_leg = std::ptr::eq(candidates.as_ptr(), self.idx.leg_or_unknown.as_ptr());
        if case_name_reference && !hw.is_empty() {
            fn words_hash(ws: &[String]) -> u64 {
                use std::hash::{Hash, Hasher};
                let mut h = crate::fx::FxHasher::default();
                ws.hash(&mut h);
                h.finish()
            }
            let unique = if candidates.len() <= 16 {
                Unique::by_eq(candidates.iter().filter(|&&(_, o)| self.name_words(o).iter().any(|n| n.as_slice() == hw)).map(|&(a, _)| a))
            } else {
                let mut guard = self.done_full_by_hash.borrow_mut();
                let (indexed, map) = &mut *guard;
                for &(auth, o) in &self.idx.full[*indexed..] {
                    for nw in self.name_words(o) { map.entry(words_hash(nw)).or_default().push((auth, o)); }
                }
                *indexed = self.idx.full.len();
                map.get(&words_hash(hw)).map_or(Unique::None, |entries| {
                    Unique::by_eq(entries.iter().filter(|&&e @ (_, o)| {
                        (is_all_done || (is_all_leg && (self.citations[o].authority.is_legislation() || self.citations[o].authority == Authority::Unknown)) || candidates.contains(&e))
                            && self.name_words(o).iter().any(|n| n.as_slice() == hw)
                    }).map(|&(a, _)| a))
                })
            };
            if let Unique::One(auth) = unique {
                let is_gen = crate::find::generic_party_words(hw);
                cached_is_generic = Some(is_gen);
                if !is_gen { return (Some(auth), "name_only"); }
            }
        }
        let (resource, reason) = if sc.end == sc.start { (None, "abstain_no_match") } else {
            let allowed = (!is_all_done && !is_all_leg).then(|| candidates.iter().map(|&(a, _)| a).collect::<FxSet<_>>());
            let set = if is_all_done { &self.idx.full_set } else if is_all_leg { &self.idx.leg_or_unknown_set } else { allowed.as_ref().unwrap() };
            let try_verb = !(case_name_reference && !self.linking.name_matching && hw.len() == 1 && hw[0].len() < 5);
            history.resolve_hint(sc, None, hint, None, false, false, false, None, None, &[],
                |e| match e.target { Some(Target::Authority(a)) => set.contains(&a), _ => true }, try_verb)
        };
        if let Some(Target::Authority(authority)) = resource {
            let two_party = two_party_status(hw, authority, candidates, self);
            if two_party == TwoParty::Mismatch { return (None, "two_party_mismatch"); }
            let corp_prefix = hw.len() == 1 && hw[0].len() >= 5
                && !cached_is_generic.unwrap_or_else(|| crate::find::generic_party_words(hw))
                && candidates.iter().any(|&(id, o)| {
                    id == authority && self.citations[o].authority == Authority::Case
                        && self.citations[o].parties.as_ref().is_some_and(|p| {
                            [p.plaintiff.as_deref(), p.defendant.as_deref()].into_iter().flatten().any(|side| {
                                let sw = words(side);
                                sw.first().is_some_and(|w| w == &hw[0]) && sw[1..].iter().all(|w| text::in_word_list("corp_suffixes", w))
                            })
                        })});
            if case_name_reference && !self.linking.name_matching
                && !matches!(reason, "exact_sf" | "bracket_definition" | "verbatim")
                && two_party != TwoParty::Match && !corp_prefix
                && !(hw.len() >= 2 && candidates.iter().any(|&(id, o)| id == authority && self.name_words(o).iter().any(|n| contains_words(n, hw))))
            {
                return self.legislation_acronym_match(hint, candidates).map_or((None, "safe_name_abstain"), |a| (Some(a), "acronym"));
            }
            if !matches!(reason, "exact_sf" | "bracket_definition") && self.legislation_modifier_mismatch(hint, hw, authority, candidates) {
                return (None, "legislation_modifier_mismatch");
            }
            return (Some(authority), "name_only");
        }
        if let Some(auth) = self.legislation_acronym_match(hint, candidates) { return (Some(auth), "acronym"); }
        if reason.starts_with("abstain_ambiguous") && hw.len() >= 2 && hw.last().is_some_and(|w| is_leg_inst_word(w) && w != "decree") {
            let mut norm_hw = hw.to_vec();
            authorities::normalize_leg_words(&mut norm_hw);
            let wanted = norm_hw.join(" ");
            if let Some(auth) = Unique::by_eq(candidates.iter().copied()
                .filter(|&(_, o)| self.citations[o].authority.is_legislation()
                    && authorities::legislation_base_title(&self.citations[o]).as_deref() == Some(wanted.as_str()))
                .map(|(a, _)| a)).one()
            { return (Some(auth), "name_only"); }
        }
        if reason != "abstain_no_match" || !case_name_reference {
            return (None, if reason.starts_with("abstain_ambiguous") { "ambiguous_name" } else { "no_match" });
        }
        if self.linking.name_matching && !hw.is_empty() && !cached_is_generic.unwrap_or_else(|| crate::find::generic_party_words(hw)) {
            match Unique::by_eq(candidates.iter().filter(|&&(_, o)| self.name_words(o).iter().any(|n| contains_words(n, hw))).map(|&(a, _)| a)) {
                Unique::One(a) => return (Some(a), "name_only"),
                Unique::Many => return (None, "ambiguous_name"),
                Unique::None => {}
            }
        }
        (None, "no_match")
    }

    fn legislation_acronym_match(&self, hint: &str, candidates: &[(usize, usize)]) -> Option<usize> {
        let is_noun = |w: &str| {
            let mut buf = [0u8; 16];
            super::ascii_lower_buf(w, &mut buf).is_some_and(|lw| {
                !matches!(lw, "acts" | "codes" | "laws" | "statutes" | "constitution" | "agreement" | "bills" | "orders" | "decree")
                    && is_leg_inst_word(lw)
            })
        };
        let trimmed = text::without_article(hint.trim());
        let trimmed = trimmed.split_once(' ')
            .and_then(|(h, r)| (h.ends_with("'s") || h.ends_with("\u{2019}s")).then_some(r.trim_start())).unwrap_or(trimmed);
        let (acr, noun) = if let Some((h, t)) = trimmed.rsplit_once(' ') {
            if !is_upper_len(h, 2, 8) || crate::find::is_non_statute_acronym(h) || !is_noun(t) { return None; }
            (h, Some(t))
        } else if is_upper_len(trimmed, 3, 8) && !crate::find::is_non_statute_acronym(trimmed) { (trimmed, None) }
        else { return None };
        let title_matches = |title: &str| {
            let lower = title.to_ascii_lowercase();
            let amend_or_bill = (lower.contains("amendment") || lower.contains("amending")
                || (lower.contains("bill") && !noun.is_some_and(|n| n.eq_ignore_ascii_case("bill"))))
                && !acr.ends_with('A') && !acr.ends_with('B');
            if amend_or_bill { return false; }
            let Some(noun) = noun else { return acronym_of(title) == acr };
            title.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).find(|w| w.eq_ignore_ascii_case(noun))
                .map(|w| w.as_ptr() as usize - title.as_ptr() as usize)
                .is_some_and(|e| acronym_of(title) == acr || acronym_of(&title[..e]) == acr)
        };
        Unique::by_eq(candidates.iter().copied().filter(|&(_, o)| {
            let c = &self.citations[o];
            c.authority.is_legislation() && [
                Some(title_or_span(c)), c.fields.instrument_title.as_deref(), c.explicit_short_name.as_deref(),
            ].into_iter().flatten().any(title_matches)
        }).map(|(a, _)| a)).one()
    }

    pub(super) fn source_record(&self, note: Option<&NoteRange>, verbatim: String, target: Option<Target>,
        short_form: Option<String>, part: Option<usize>, kind: Authority) -> ReferenceSource {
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
                        }});
                }
                out
            }
            None => Vec::new(),
        };
        let infer_kind = (self.linking.inferred_short_forms && target.is_some()).then_some(kind);
        ReferenceSource {
            note: note.map(|n| n.number), sequence: note.map(|n| n.sequence), verbatim,
            target, names, short_form, infer_kind, part, ..Default::default()
        }
    }

    pub(super) fn short(&self, position: usize, history: &History, sc: HScope, previous: Option<usize>) -> (Option<usize>, &'static str) {
        let reporters = reporter_readings(&self.citations[position]);
        let (auth, reason) = self.short_direct(position, history, sc, &reporters);
        if auth.is_some() { return (auth, reason); }
        self.parallel_short(position, previous, &reporters).map_or((None, reason), |p| (Some(p), "short_parallel"))
    }

    fn short_direct(&self, position: usize, history: &History, sc: HScope, reporters: &[(Option<&str>, String)]) -> (Option<usize>, &'static str) {
        let citation = &self.citations[position];
        if let Some(key) = citation.key.as_deref() {
            if let Some(auth) = unique_resource(self.earlier_full(position).filter(|&(_, o)| {
                self.citations[o].authority == Authority::Case && self.citations[o].key.as_deref() == Some(key)
            }).map(|(a, _)| Some(a))) { return (Some(auth), "short_reporter"); }
        }
        let Some(volume) = citation.fields.volume.as_deref().map(normal_number) else { return (None, "short_no_match") };
        let pin_str = citation.fields.page.as_deref().or_else(|| citation.pinpoints.first().map(|p| p.first.as_str()));
        let (pin_u64, pin_big) = (pin_str.and_then(|s| s.parse::<u64>().ok()), OnceCell::<Option<num_bigint::BigUint>>::new());
        let big_pin = |ps: &str| pin_big.get_or_init(|| decimal(ps)).as_ref();
        let page_gt = |pg: &str, p_str: &str| pin_u64.zip(pg.parse::<u64>().ok())
            .map_or_else(|| big_pin(p_str).is_some_and(|p| decimal(pg).is_some_and(|pgb| pgb > *p)), |(pn, pgn)| pgn > pn);
        let last_gt = |last: u64, p_str: &str| pin_u64
            .map_or_else(|| big_pin(p_str).is_some_and(|p| *p > num_bigint::BigUint::from(last)), |pn| pn > last);
        let candidates: Vec<_> = self.idx.case_by_volume.get(&volume).into_iter().flatten().copied().filter(|&(_, o)| {
            if o == position { return false; }
            let c = &self.citations[o];
            matches_reporter(c, reporters)
                && !matches!((citation.fields.year_number, c.fields.year_number), (Some(y1), Some(y2)) if y1 != y2)
                && !pin_str.is_some_and(|ps| c.fields.page.as_deref().is_some_and(|pg| page_gt(pg, ps)))
                && !pin_str.is_some_and(|ps| self.extent(c).and_then(|e| e.last_page).is_some_and(|last| last_gt(last, ps)))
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
            let auth = match_us(&hint).or_else(|| (hint.len() > 5 && text::ends_ascii_ci(&hint, &[" case"]))
                .then(|| strip_antecedent_punctuation(&hint[..hint.len() - 5])).and_then(|t| match_us(&t)));
            return (auth, if auth.is_some() { "short_name" } else { "short_ambiguous" });
        }
        let (auth, _) = self.name_in_registry(&hint, &words(&hint), history, sc, &candidates, false);
        (auth, if auth.is_some() { "short_name" } else { "short_ambiguous" })
    }

    fn parallel_short(&self, position: usize, previous: Option<usize>, reporters: &[(Option<&str>, String)]) -> Option<usize> {
        let (prev, cur) = (&self.citations[previous?], &self.citations[position]);
        if prev.form != Form::Short || cur.style.is_some() || cur.signal.is_some() || prev.full_span.end > cur.full_span.start { return None; }
        let Some(Target::Authority(auth)) = self.resolved[previous?] else { return None };
        let gap = self.text?.get(prev.full_span.end..cur.full_span.start)?;
        (gap.chars().all(|c| matches!(c, ',' | '[' | ']') || c.is_whitespace()) && !matches_reporter(prev, reporters)).then_some(auth)
    }

    fn year_qualified_legislation(&self, position: usize, hint: &str, candidates: &[(usize, usize)]) -> Unique<usize> {
        let years = explicit_years(hint);
        let [year] = years.as_slice() else { return Unique::None };
        let hw = words(hint);
        let core: Vec<&str> = hw.iter().map(String::as_str)
            .filter(|w| !matches!(*w, "the" | "of" | "in" | "no") && !w.bytes().all(|b| b.is_ascii_digit())).collect();
        let [noun] = core.as_slice() else { return Unique::None };
        let has_year = |c: &Citation| c.fields.year_number.and_then(|y| u16::try_from(y).ok()) == Some(*year)
            || explicit_years(&c.span.text).contains(year) || c.style.as_ref().is_some_and(|s| explicit_years(&s.text).contains(year));
        let found = Unique::by_eq(candidates.iter().copied().filter(|&(_, o)| {
            let c = &self.citations[o];
            c.authority.is_legislation() && has_year(c) && super::candidate_matches_leg_noun(c, noun, true).unwrap_or(false)
        }).map(|(a, _)| a));
        let Unique::One(auth) = found else { return found };
        let Some(prefix) = self.text.and_then(|t| t.get(..self.citations[position].span.start)) else { return Unique::One(auth); };
        let (year_str, mut off) = (year.to_string(), 0usize);
        while let Some(rel) = prefix[off..].find(&year_str) {
            let at = off + rel;
            let mut toks = prefix[text::window_start(prefix, at, 48)..at]
                .split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).rev();
            let maybe_noun = match toks.next() {
                Some(w) if w.eq_ignore_ascii_case("of") || w.eq_ignore_ascii_case("no") => toks.next(),
                other => other,
            };
            if maybe_noun.is_some_and(|w| w.eq_ignore_ascii_case(noun)) {
                if let Some(cap) = toks.find(|w| !(w.eq_ignore_ascii_case("of") || w.eq_ignore_ascii_case("no") || w.eq_ignore_ascii_case(noun))) {
                    if cap.len() >= 3 && cap.as_bytes()[0].is_ascii_uppercase()
                        && !matches!(cap, "The" | "This" | "That" | "Said" | "Same" | "Amended" | "Principal")
                        && !self.authority_words_contains(auth, &cap.to_ascii_lowercase())
                    { return Unique::Many; }
                }
            }
            off = at + year_str.len();
        }
        Unique::One(auth)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum TwoParty { None, Match, Mismatch }

fn matches_reporter(citation: &Citation, reporters: &[(Option<&str>, String)]) -> bool {
    reporter_readings(citation).iter().any(|(id, surface)| {
        reporters.iter().any(|(wid, w)| surface == w && (id.is_none() || wid.is_none() || id == wid))
    })
}

const COURT_TAGS: &[(&str, bool)] = &[
    ("ZASCA", true), ("ZACC", true), ("ONCA", true), ("ABCA", true), ("BCCA", true), ("QCCA", true),
    ("NSWCA", true), ("VSCA", true), ("UKSC", true), ("EWCA", true), ("EWHC", true), ("NZSC", true),
    ("NZCA", true), ("NZHC", false), ("SGCA", true), ("SGHC", false), ("HKCFA", true), ("HKCA", true),
    ("HKCFI", false), ("FCAFC", true), ("SCC", true), ("SCA", true), ("FCA", true), ("HCA", true),
    ("QCA", false), ("WCC", false), ("KZD", false), ("KZP", false), ("ECG", false), ("GP", false),
    ("GJ", false), ("FB", false), ("CC", false), ("HC", false), ("FC", false), ("PC", false),
    ("HL", false), ("CA", true),
];

#[inline] fn norm_court_tag(tok: &'static str) -> &'static str { match tok { "ZASCA" => "SCA", "ZACC" => "CC", _ => tok } }

pub(crate) fn is_court_tag(tok: &str) -> bool { COURT_TAGS.iter().any(|&(t, _)| t == tok) }

pub(crate) fn explicit_court_tag(text: &str) -> Option<&'static str> {
    let bytes = text.as_bytes();
    if bytes.contains(&b'(') {
        let mut best: Option<(usize, &'static str)> = None;
        for open in memchr::memchr_iter(b'(', bytes) {
            let tail = &bytes[open + 1..(open + 8).min(bytes.len())];
            let Some(inner) = memchr::memchr(b')', tail).map(|r| &tail[..r])
                .filter(|s| (2..=5).contains(&s.len()) && s.iter().all(u8::is_ascii_uppercase)) else { continue };
            let Some((idx, &(tok, _))) = std::str::from_utf8(inner).ok()
                .and_then(|tok| COURT_TAGS.iter().enumerate().find(|(_, &(t, _))| t == tok)) else { continue };
            if best.is_none_or(|(b_idx, _)| idx < b_idx) {
                best = Some((idx, norm_court_tag(tok)));
                if idx == 0 { break; }
            }
        }
        if let Some((_, norm)) = best { return Some(norm); }
    }
    if bytes.windows(2).any(|w| w[0].is_ascii_uppercase() && w[1].is_ascii_uppercase()) {
        for &(tok, _) in COURT_TAGS.iter().filter(|&&(_, ok)| ok) {
            let mut start = 0;
            while let Some(rel) = text[start..].find(tok) {
                let (abs, end) = (start + rel, start + rel + tok.len());
                if abs > 2 && bytes[abs - 1] == b' ' && bytes.get(end).is_none_or(|&b| b" ,.;):".contains(&b)) {
                    return Some(norm_court_tag(tok));
                }
                start = end;
            }
        }
    }
    None
}

fn candidate_matches_court_tag(candidate: &Citation, tag: &str) -> bool {
    if candidate.authority != Authority::Case { return true; }
    let (full, core, ct, is_neutral) = (
        candidate.full_span.text.as_str(), candidate.span.text.as_str(),
        candidate.fields.court_text.as_deref().unwrap_or(""), candidate.format == Some(crate::Format::Neutral));
    if ct.is_empty() && candidate.court.is_none() && !is_neutral && parenthetical_court_abbrev(full).is_none() { return true; }
    let matches_str = |s: &str| {
        s.as_bytes().get(s.len().saturating_sub(tag.len())..).is_some_and(|t| t.eq_ignore_ascii_case(tag.as_bytes()))
            || has_wrapped_ascii(s, b'(', tag, b')', true) || has_wrapped_ascii(s, b' ', tag, b' ', true)
            || (tag == "CA" && text::contains_ascii_ci(s, b"CA"))
            || (tag == "HC" && (text::contains_ascii_ci(s, b"HC") || text::contains_ascii_ci(s, b"HIGH COURT")))
    };
    matches_str(ct) || candidate.court.as_ref().is_some_and(|c| matches_str(&c.id) || matches_str(&c.text))
        || (is_neutral && text::contains_ascii_ci(core, tag.as_bytes()))
        || has_wrapped_ascii(full, b'(', tag, b')', true) || has_wrapped_ascii(full, b' ', tag, b' ', true)
}

pub(crate) fn parenthetical_court_abbrev(text: &str) -> Option<&str> {
    let mut rest = text;
    while let Some((_, after)) = rest.split_once('(') {
        let Some((inner, tail)) = after.split_once(')') else { break };
        if is_upper_len(inner, 2, 6) && !text::in_word_list("court_abbrev_skip", inner) { return Some(inner); }
        rest = tail;
    }
    None
}

pub(super) fn explicit_years(value: &str) -> Vec<u16> {
    if !value.bytes().any(|b| b.is_ascii_digit()) { return Vec::new(); }
    value.split(|c: char| !c.is_ascii_digit()).filter_map(|t| four_digit_year(t, 1600)).collect()
}

pub(super) fn contrasts_with_dated_version(text: Option<&str>, end: usize, name: &str) -> bool {
    let Some(after) = text.and_then(|t| t.get(end..text::line_window_end(t, end, 72))) else { return false };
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
    for &(_, pos) in candidates.iter().filter(|&&(a, p)| a == authority && resolver.citations[p].authority == Authority::Case) {
        for nw in resolver.name_words(pos) {
            let Some(cv) = nw.iter().position(|w| w == "v") else { continue };
            saw = true;
            if side_ok(left, &nw[..cv]) && side_ok(right, &nw[cv + 1..]) { return TwoParty::Match; }
        }
    }
    if saw { TwoParty::Mismatch } else { TwoParty::None }
}
