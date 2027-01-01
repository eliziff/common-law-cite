//! Deterministic source splitter preserving document delimiters and prose.
use crate::{model::NoteRange, text};
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::LazyLock};
mod fields;
pub(crate) use fields::kind_authority;
use fields::{bare_link, extract_fields};
macro_rules! pattern {
    (linear; $($name:ident => $id:literal),+ $(,)?) => { $(pub(super) static $name: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| text::linear($id));)+ };
    ($($name:ident => $id:literal),+ $(,)?) => { $(pub(super) static $name: LazyLock<CompiledGrammar> = LazyLock::new(|| text::backtracking($id));)+ };
}
pattern! {
    linear;
    URL => "cite.url", LINK => "attach.link", ONLINE_ADDRESS => "cite.url.online-unbracketed",
    PURE_REFERENCE => "ref.pure.splitter", SIGNAL => "signal.prefix.splitter",
    PARAGRAPH => "pinpoint.para.splitter", SECTION => "pinpoint.section.splitter",
    PAGE => "pinpoint.page.splitter", QUOTED => "cite.quoted", EMBEDDED => "signal.embedded.splitter",
    PIN_SEPARATOR => "pinpoint.list-separator", PIN_NUMBER => "pinpoint.number.splitter",
    PROVISION_VALUE => "pinpoint.provision-value", ESSAY => "title.essay-collection",
    IBID => "ref.ibid.splitter", AUTHORS => "ref.author-separator.comma",
}
pattern! { SOURCE_SIGNAL => "signal.source" }
text::rust_entries! {
    PURE_CLAUSE => "source.pure-reference-clause", DOUBLE_QUOTED_TITLE => "source.title.double-quoted",
    SINGLE_QUOTED_TITLE => "source.title.single-quoted", REF_TOKEN => "ref.token",
    SUPRA_RE => "ref.registry.supra", AUTHOR_TOKEN => "ref.author-token",
}
pub(crate) type Cited = (usize, usize, usize, &'static str);
/// The finder's citations as the splitter takes them: a part holding one is of its kind, and no cut falls inside one.
fn cited_extents(citations: &[crate::Citation]) -> Vec<Cited> {
    use crate::model::{Authority::*, Form, Format};
    citations.iter().filter(|c| c.form == Form::Full).filter_map(|c| {
        let kind = match c.authority {
            Case => if c.format == Some(Format::Neutral) { "neutral" } else { "reporter" },
            Statute | Regulation | Constitution | CourtRule | Treaty | Bill => "statute",
            Journal => "journal",
            Book | BookChapter | ParliamentaryPaper | GovernmentDocument | Debate => "book",
            Webpage => "url", _ => return None,
        };
        let core = c.core();
        Some((c.name.as_ref().map_or(core.start, |s| s.start.min(core.start)), core.start, core.end, kind))
    }).scan(0, |prev_end, (from, start, end, kind)| {
        let from = from.max((*prev_end).min(start)); *prev_end = end; Some((from, start, end, kind))
    }).collect()
}
#[inline]
pub(super) fn is_reference(s: &str) -> bool {
    (text::contains_ascii_ci(s, b"supra") || text::contains_ascii_ci(s, b"ibid")) && REF_TOKEN.is_match(s)
}
pub(super) fn supra_position(s: &str) -> Option<usize> {
    let may = text::contains_any_ascii_ci(s, &[b"supra", b"above", b"(n", b"(f", b"precit", b"cit"]);
    may.then(|| SUPRA_RE.find(s).map(|m| m.start())).flatten()
}
pub(super) fn surname(name: &str) -> Option<String> {
    const SKIP: &[&str] = &["et", "al", "eds", "ed", "kc", "qc"];
    AUTHOR_TOKEN.find_iter(name).map(|t| t.as_str()).filter(|t| !text::matches_ascii_ci(t, SKIP)).last().map(|s| s.trim_matches('.').to_owned())
}
fn top_level(s: &str) -> Vec<bool> {
    let (mut out, mut paren, mut bracket, mut curly, mut straight) = (vec![false; s.len()], 0usize, 0usize, 0usize, false);
    for (i, ch) in s.char_indices() {
        out[i] = paren == 0 && bracket == 0 && curly == 0 && !straight;
        match ch {
            '(' => paren += 1, ')' => paren = paren.saturating_sub(1), '[' => bracket += 1, ']' => bracket = bracket.saturating_sub(1),
            '\u{201c}' => curly += 1, '\u{201d}' => curly = curly.saturating_sub(1), '"' => straight = !straight, _ => {}
        }
    }
    out
}
fn collapsed_chars_gt(text: &str, max_chars: usize) -> bool {
    let (mut count, mut in_ws) = (0usize, true);
    for ch in text.chars() {
        let ws = text::javascript_whitespace(ch);
        if !ws || !in_ws { count += 1; if count > max_chars { return true; } }
        in_ws = ws;
    }
    false
}
/// Up to four pure ibid/supra clauses in <= 400 chars, or `None` to fall back to the recall splitter.
pub fn pure_reference_parts(note: &str) -> Option<Vec<SourcePart>> {
    if collapsed_chars_gt(note, 400) || !is_reference(note) { return None; }
    let mut cursor = 0;
    let clauses = note.split(';').map(|clause| {
        let start = cursor + clause.len() - clause.trim_start().len();
        cursor += clause.len() + 1;
        let trimmed = clause.trim();
        (!trimmed.is_empty() && PURE_CLAUSE.is_match(clause)).then(|| SourcePart::reference(start, trimmed))
    }).collect::<Option<Vec<_>>>()?;
    (clauses.len() <= 4).then_some(clauses)
}
/// The quoted titles a secondary-source citation writes, double-quoted first, each once.
pub fn quoted_titles(text: &str) -> Vec<String> {
    let key = |v: &str| legal_text::folded_words(v).join(" ");
    let mut seen = BTreeSet::new();
    [&*DOUBLE_QUOTED_TITLE, &*SINGLE_QUOTED_TITLE].into_iter()
        .flat_map(|pat| pat.captures_iter(text).map(|f| f[1].trim().to_owned()))
        .filter(|t| !t.is_empty() && !key(t).is_empty() && seen.insert(key(t))).collect()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct SourcePart {
    pub start: usize,
    pub end: usize,
    pub text: String,
    #[serde(default)]
    #[cfg_attr(feature = "binding-types", ts(as = "Option<Vec<String>>", optional))]
    pub anchors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_url: Option<String>,
    #[serde(default = "default_jurisdiction_priority")]
    #[cfg_attr(feature = "binding-types", ts(as = "Option<Vec<String>>", optional))]
    pub jurisdiction_priority: Vec<String>,
    #[serde(default)]
    #[cfg_attr(feature = "binding-types", ts(as = "Option<Vec<(usize, usize)>>", optional))]
    pub anchor_spans: Vec<(usize, usize)>,
    #[serde(default)]
    pub fields: SourceFields,
}

pub(crate) fn default_jurisdiction_priority() -> Vec<String> { Vec::new() }
impl SourcePart {
    fn new(start: usize, text: &str, anchors: Vec<String>, anchor_spans: Vec<(usize, usize)>) -> Self {
        Self { start, end: start + text.len(), text: text.into(), anchors, resolved_url: None,
            jurisdiction_priority: Vec::new(), anchor_spans, fields: SourceFields::default() }
    }
    fn reference(start: usize, text: &str) -> Self { Self::new(start, text, vec!["reference".into()], Vec::new()) }
    fn read_fields(&mut self, citations: &[crate::Citation], sorted: bool, overlap: bool) {
        let slice = if sorted && !overlap { &citations[citations.partition_point(|c| c.core().start < self.start)..] } else { citations };
        let cited: Vec<_> = slice.iter()
            .take_while(|c| !sorted || c.core().start < self.end || (!overlap && c.core().start == self.end))
            .filter(|c| c.form != crate::Form::Unknown && if overlap { c.core().start < self.end && self.start < c.core().end } else { self.start <= c.core().start && c.core().end <= self.end }).collect();
        self.fields = extract_fields(&self.text, &self.anchors, &cited);
    }
}
/// The fields of each part a host named without them (no status: no split read it), read as it enters.
pub(crate) fn read_host_fields(parts: &mut [SourcePart]) {
    for part in parts.iter_mut().filter(|p| p.fields.status.is_empty()) {
        let priority = if part.jurisdiction_priority.is_empty() { default_jurisdiction_priority() } else { part.jurisdiction_priority.clone() };
        let citations = crate::find::find(&part.text, &crate::Options { jurisdiction_priority: priority, relaxed: true, ..Default::default() });
        let cited: Vec<_> = citations.iter().filter(|c| c.form != crate::Form::Unknown).collect();
        part.fields = extract_fields(&part.text, &part.anchors, &cited);
    }
}
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct SourceSplit {
    pub status: &'static str, pub parts: Vec<SourcePart>,
    pub delimiters: Vec<(usize, usize, String)>, pub reasons: Vec<&'static str>,
}
/// A part's extracted fields (empty when omitted by a host).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
#[serde(default)]
pub struct SourceFields {
    #[cfg_attr(feature = "binding-types", ts(as = "Option<String>", optional))]
    pub status: String,
    pub corrected: String, pub kind: String,
    #[cfg_attr(feature = "binding-types", ts(as = "Option<String>", optional))]
    pub link_candidate: String,
    pub pinpoint_fragments: Vec<String>, pub page_pinpoints: Vec<String>,
    pub bare_citation: String, pub citation_with_style: String, pub short_form: String,
    #[cfg_attr(feature = "binding-types", ts(as = "Option<Vec<String>>", optional))]
    pub reasons: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct FragmentLocator {
    #[cfg_attr(feature = "binding-types", ts(type = "\"paragraph\" | \"section\""))]
    pub kind: &'static str, pub label: String,
}
/// Parse `par12` / `sec6(1)(c)` / `sec6subsec1` fragment locators.
pub fn fragment_locator(fragment: &str) -> Option<FragmentLocator> {
    let f = &fragment[..fragment.find([':', '&', '#', '?']).unwrap_or(fragment.len())];
    let (kind, label) = f.strip_prefix("par").map(|l| ("paragraph", l.to_owned()))
        .or_else(|| f.strip_prefix("sec").map(|l| ("section", l.split_once("subsec").map_or_else(|| l.to_owned(), |(s, u)| format!("{s}({u})")))))?;
    (!label.is_empty() && !label.contains(['\n', '\r', '\u{2028}', '\u{2029}'])).then_some(FragmentLocator { kind, label })
}
type Anchor = (usize, usize, &'static str);
type Boundary = (usize, usize, &'static str);
#[inline] pub(super) fn matches(pattern: &CompiledEcmascriptGrammar, text: &str) -> bool { pattern.is_match(text) }
#[inline] pub(super) fn full_match(pattern: &CompiledEcmascriptGrammar, text: &str) -> bool { pattern.find(text).is_some_and(|m| m.start() == 0 && m.end() == text.len()) }
fn abstain(reason: &'static str) -> SourceSplit { SourceSplit { status: "abstain", parts: Vec::new(), delimiters: Vec::new(), reasons: vec![reason] } }
fn anchors_in(start: usize, end: usize, cited: &[Cited]) -> Vec<Anchor> {
    let mut out: Vec<Anchor> = Vec::new();
    for &(_, left, right, kind) in cited {
        if start <= left && right <= end {
            let item = (left - start, right - start, kind);
            if let Some(prev) = out.last_mut().filter(|p| item.0 < p.1) { if item.1 - item.0 > prev.1 - prev.0 { *prev = item; } }
            else { out.push(item); }
        }
    }
    out
}
fn anchor_spans(text: &str, found: &[Anchor]) -> Vec<(usize, usize)> {
    let mut spans: Vec<_> = found.iter().map(|&(s, e, _)| (s, e)).collect();
    if text.as_bytes().contains(&b'"') || text.contains('\u{201c}') { spans.extend(QUOTED.find_iter(text).map(|f| (f.start(), f.end()))); }
    spans.sort_unstable(); spans.dedup(); spans
}
fn strict_part(text: &str, start: usize, end: usize, cited: &[Cited], with_spans: bool) -> Option<SourcePart> {
    let raw = &text[start..end];
    let value = raw.trim();
    if value.is_empty() { return None; }
    let start = start + raw.len() - raw.trim_start().len();
    let pure_ref = (text::contains_ascii_ci(value, b"ibid") || text::contains_ascii_ci(value, b"supra")) && full_match(&PURE_REFERENCE, value);
    let found = if pure_ref { Vec::new() } else { anchors_in(start, start + value.len(), cited) };
    let kinds = if pure_ref { vec!["reference".into()] } else {
        if found.is_empty() || found.windows(2).any(|p| { let gap = &value[p[0].1..p[1].0]; gap.trim() != "," && !(p[1].2 == "url" && full_match(&LINK, gap)) }) { return None; }
        found.iter().map(|(_, _, k)| (*k).to_owned()).collect()
    };
    let spans = if with_spans { anchor_spans(value, &found).into_iter().map(|(l, r)| (start + l, start + r)).collect() } else { Vec::new() };
    Some(SourcePart::new(start, value, kinds, spans))
}
fn clamp_char(text: &str, pos: usize) -> usize {
    let mut p = pos.min(text.len());
    while p > 0 && !text.is_char_boundary(p) { p -= 1; }
    p
}
fn delimiters_for(text: &str, parts: &[SourcePart]) -> Vec<(usize, usize, String)> {
    parts.windows(2).map(|p| (p[0].end, p[1].start, text.get(p[0].end..p[1].start).unwrap_or("").to_owned())).collect()
}
/// Recall-first splitting backed by `v2::link::parts::split_note_parts` (zero regexes, reused TLS scratch).
fn split_recall_v2(text: &str, priority: &[String], citations: &[crate::Citation]) -> SourceSplit {
    if text.trim().is_empty() { return abstain("empty"); }
    let (cited, sorted) = (cited_extents(citations), citations.windows(2).all(|w| w[0].core().start <= w[1].core().start));
    let opts = crate::Options { jurisdiction_priority: priority.to_vec(), relaxed: true, ..crate::Options::unresolved() };
    let parts = crate::v2::with_tls_scratch(|scratch| {
        let scan = crate::v2::lex::DocScan::scan_with_bufs(text, crate::v2::lex::SimdMode::Auto, &mut scratch.scan_bufs);
        crate::v2::parse::parse_all_into(&scan, &opts, &mut scratch.parsed);
        let note = NoteRange { number: 0, start: 0, end: text.len(), sequence: 0, anchor: None };
        crate::v2::link::parts::split_note_parts(&scan, &[note], &scratch.parsed.cites, &mut scratch.parts);
        scan.recycle(&mut scratch.scan_bufs);
        let mut parts = Vec::with_capacity(scratch.parts.len());
        for sp in &scratch.parts {
            let (rs, re) = (clamp_char(text, sp.span.start as usize), clamp_char(text, sp.span.end as usize));
            if rs >= re { continue; }
            let raw = &text[rs..re];
            let trimmed = raw.trim();
            if trimmed.is_empty() { continue; }
            let start = rs + raw.len() - raw.trim_start().len();
            let end = start + trimmed.len();
            let anchors = if sp.is_reference_only { vec!["reference".into()] } else {
                let found = anchors_in(start, end, &cited);
                if !found.is_empty() { found.into_iter().map(|(_, _, k)| k.to_owned()).collect() } else {
                    match sp.authority {
                        Some(crate::Authority::Case) => vec!["reporter".into()],
                        Some(a) if a.is_legislation() => vec!["statute".into()],
                        Some(crate::Authority::Journal) => vec!["journal".into()],
                        Some(crate::Authority::Book | crate::Authority::BookChapter) => vec!["book".into()],
                        Some(crate::Authority::Webpage) => vec!["url".into()], _ => Vec::new(),
                    }
                }
            };
            let mut part = SourcePart {
                start, end, text: trimmed.to_owned(), anchors,
                resolved_url: sp.url_span.and_then(|u| text.get(u.start as usize..u.end as usize).map(str::to_owned)),
                jurisdiction_priority: priority.to_vec(), anchor_spans: Vec::new(), fields: SourceFields::default(),
            };
            part.read_fields(citations, sorted, true);
            parts.push(part);
        }
        parts
    });
    if parts.is_empty() { return abstain("empty_parts"); }
    let reasons = if parts.len() > 1 { vec!["note_parts"] } else { vec!["single_citation_or_prose"] };
    SourceSplit { status: "deterministic_complete", delimiters: delimiters_for(text, &parts), parts, reasons }
}
/// Strict splitting used by `conformance/cases/registry-routes.json` and quote verification.
fn split_strict(text: &str, cited: &[Cited]) -> SourceSplit {
    if text.trim().is_empty() { return abstain("empty"); }
    let top = top_level(text);
    let mut boundaries: Vec<Boundary> = text.match_indices(';').filter(|(p, _)| top[*p]).map(|(p, _)| (p, p + 1, "top_level_semicolon")).collect();
    for found in SOURCE_SIGNAL.captures_iter(text) {
        let found = found.expect("source signal");
        let pos = found.name("sentence").or_else(|| found.name("inline")).unwrap().start();
        if !top[pos] { continue; }
        let start = boundaries.iter().filter(|(l, r, _)| *l <= pos && *r <= pos).map(|(_, r, _)| *r).max().unwrap_or(0);
        let end = boundaries.iter().filter(|(l, _, _)| *l >= pos).map(|(l, _, _)| *l).min().unwrap_or(text.len());
        if strict_part(text, start, pos, cited, false).is_some() && strict_part(text, pos, end, cited, false).is_some() {
            boundaries.push((pos, pos, "explicit_source_signal"));
        }
    }
    boundaries.sort_unstable();
    if boundaries.is_empty() {
        return if full_match(&PURE_REFERENCE, text) {
            SourceSplit { status: "deterministic_complete", parts: vec![strict_part(text, 0, text.len(), cited, true).unwrap()], delimiters: Vec::new(), reasons: vec!["pure_reference"] }
        } else { abstain("no_supported_boundary") };
    }
    let starts = std::iter::once(0).chain(boundaries.iter().map(|(_, r, _)| *r));
    let ends = boundaries.iter().map(|(l, _, _)| *l).chain([text.len()]);
    let mut parts = Vec::new();
    for (s, e) in starts.zip(ends) {
        match strict_part(text, s, e, cited, true) { Some(p) => parts.push(p), None => return abstain("unconsumed_or_ambiguous_clause") }
    }
    if parts.is_empty() { return abstain("empty_parts"); }
    let reasons = ["top_level_semicolon", "explicit_source_signal"].into_iter().filter(|&r| boundaries.iter().any(|(_, _, used)| *used == r)).collect();
    SourceSplit { status: "deterministic_complete", delimiters: delimiters_for(text, &parts), parts, reasons }
}
/// The recall-first split also reads the text's citations with the finder ([`cited_extents`]).
pub fn split(text: &str, recall_first: bool, jurisdiction_priority: &[String]) -> SourceSplit {
    if text.trim().is_empty() { return abstain("empty"); }
    let citations = crate::find::find(text, &crate::Options { jurisdiction_priority: jurisdiction_priority.to_vec(), relaxed: true, ..Default::default() });
    split_cited(text, recall_first, jurisdiction_priority, &citations)
}
/// [`split`] on the citations read in `text` already.
pub(crate) fn split_cited(text: &str, recall_first: bool, jurisdiction_priority: &[String], citations: &[crate::Citation]) -> SourceSplit {
    if recall_first { return split_recall_v2(text, jurisdiction_priority, citations); }
    let mut result = split_strict(text, &cited_extents(citations));
    let sorted = citations.windows(2).all(|w| w[0].core().start <= w[1].core().start);
    for part in &mut result.parts { part.jurisdiction_priority = jurisdiction_priority.to_vec(); part.read_fields(citations, sorted, false); }
    result
}

/// What a part cites, in the caller's offsets: a recognized "citation", or the "bare"
/// citation or "link" of a source the finder does not recognize. Prose is never one.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Reference {
    pub start: usize, pub end: usize, pub text: String, pub form: &'static str, pub authority: crate::Authority,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "binding-types", ts(optional))]
    pub link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "binding-types", ts(optional))]
    pub citation: Option<usize>,
}
/// A split part that cites, with what it cites.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct ReferencePart { pub part: SourcePart, pub references: Vec<Reference> }
/// Authority references, built on the note split: the parts that cite. `citations` share the parts' offsets; without them
/// each part is read on its own, and `measure` counts a prefix of a part's text in those offsets.
pub fn references(parts: &[SourcePart], citations: Option<&[crate::Citation]>, measure: impl Fn(&str) -> usize) -> Vec<ReferencePart> {
    use crate::Authority;
    let link_in = |t: &str| URL.find(t).map(|m| bare_link(m.as_str()).to_owned());
    parts.iter().filter_map(|part| {
        let at = |b: usize| part.start + measure(&part.text[..b]);
        let cited = |c: &crate::Citation, start, end, citation| Reference { start, end,
            text: c.core().text.clone(), form: "citation", authority: c.authority,
            link: c.fields.url.clone().or_else(|| link_in(&c.extent.text)), citation };
        let mut refs: Vec<_> = match citations {
            Some(cs) => cs.iter().filter(|c| c.form != crate::Form::Unknown && c.core().start < part.end && part.start < c.core().end)
                .map(|c| cited(c, c.core().start, c.core().end, Some(c.index))).collect(),
            None => crate::extract(&part.text, &crate::Options { resolve: false, relaxed: true, ..Default::default() }).iter()
                .filter(|c| c.form != crate::Form::Unknown).map(|c| cited(c, at(c.core().start), at(c.core().end), None)).collect(),
        };
        if refs.is_empty() && !part.anchors.is_empty() {
            let (f, linked) = (&part.fields, part.anchors.iter().all(|a| a == "url"));
            let core = if linked { &f.link_candidate } else { &f.bare_citation };
            let span = part.text.find(core.as_str()).filter(|_| !core.is_empty()).map(|s| (s, s + core.len()))
                .or_else(|| Some((part.anchor_spans.first()?.0.saturating_sub(part.start), part.anchor_spans.iter().map(|&(_, e)| e).max()?.saturating_sub(part.start))));
            let authority = kind_authority(&f.kind).unwrap_or(if linked { Authority::Webpage } else { Authority::Unknown });
            refs.extend(span.map(|(s, e)| Reference { start: at(s), end: at(e), text: part.text[s..e].into(),
                form: if linked { "link" } else { "bare" }, authority,
                link: (f.link_candidate != "other").then(|| f.link_candidate.clone()), citation: None }));
        }
        (!refs.is_empty()).then(|| ReferencePart { part: part.clone(), references: refs })
    }).collect()
}
pub(crate) fn warm() {
    crate::warm_statics!(
        PURE_CLAUSE, DOUBLE_QUOTED_TITLE, SINGLE_QUOTED_TITLE, REF_TOKEN, SUPRA_RE, AUTHOR_TOKEN,
        URL, LINK, ONLINE_ADDRESS, PURE_REFERENCE, SIGNAL, SOURCE_SIGNAL, PARAGRAPH, SECTION, PAGE,
        QUOTED, EMBEDDED, PIN_SEPARATOR, PIN_NUMBER, PROVISION_VALUE, ESSAY, IBID, AUTHORS,
    );
}
