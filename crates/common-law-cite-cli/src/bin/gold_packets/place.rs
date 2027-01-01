use super::corpus::overlap_len;
use super::lines::{numbered_lines, LineSpan};
use super::types::{AuthorityType, CharText, DocGold, HistoryLink, Mention, MentionRole, TextSpan};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// Shared JSON Schema enforced via constrained decoding by both `claude` (`--json-schema`) and `codex` (`--output-schema`).
pub(crate) const EXTRACTION_SCHEMA: &str = r#"{"type":"object","properties":{"mentions":{"type":"array","items":{"type":"object","properties":{"internal":{"type":"boolean"},"line":{"type":"integer"},"role":{"type":"string","enum":["src","ref","toa"]},"auth":{"type":["integer","null"]},"type":{"type":["string","null"],"enum":["case","leg","sec","rec",null]},"name":{"type":["string","null"]},"cite":{"type":["string","null"]},"pin":{"type":["string","null"]},"short":{"type":["string","null"]},"hist":{"type":"array","items":{"type":"object","properties":{"of":{"type":["integer","null"]},"cue":{"type":"string"}},"required":["of","cue"],"additionalProperties":false}},"quoted":{"type":"boolean"}},"required":["internal","line","role","auth","type","name","cite","pin","short","hist","quoted"],"additionalProperties":false}}},"required":["mentions"],"additionalProperties":false}"#;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RawHist { #[serde(default)] pub(crate) of: Option<usize>, pub(crate) cue: String }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RawMention {
    pub(crate) internal: bool,
    pub(crate) line: usize,
    pub(crate) role: MentionRole,
    #[serde(default)] pub(crate) auth: Option<usize>,
    #[serde(rename = "type", default)] pub(crate) auth_type: Option<AuthorityType>,
    #[serde(default)] pub(crate) name: Option<String>,
    #[serde(default)] pub(crate) cite: Option<String>,
    #[serde(default)] pub(crate) pin: Option<String>,
    #[serde(default)] pub(crate) short: Option<String>,
    #[serde(default)] pub(crate) hist: Vec<RawHist>,
    #[serde(default)] pub(crate) quoted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ModelOutput { pub(crate) mentions: Vec<RawMention> }

#[derive(Clone, Debug, Serialize)]
pub(crate) struct FailedMention { pub(crate) raw: RawMention, pub(crate) reason: String }

pub(crate) struct PlacementResult { pub(crate) gold: DocGold, pub(crate) failed: Vec<FailedMention> }

fn normalize_raw(raw: &RawMention) -> RawMention {
    let clean = |o: &Option<String>| o.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let hist = raw.hist.iter().filter_map(|h| {
        let cue = h.cue.trim();
        (!cue.is_empty()).then(|| RawHist { of: h.of, cue: cue.to_owned() })
    }).collect();
    RawMention {
        internal: raw.internal, line: raw.line, role: raw.role, auth: raw.auth, auth_type: raw.auth_type,
        name: clean(&raw.name), cite: clean(&raw.cite), pin: clean(&raw.pin), short: clean(&raw.short),
        hist, quoted: raw.quoted,
    }
}

fn fold_char(ch: char) -> char {
    match ch {
        '\u{2018}' | '\u{2019}' | '\u{02BC}' => '\'',
        '\u{201C}' | '\u{201D}' => '"',
        '\u{2013}' | '\u{2014}' => '-',
        other => other,
    }
}

// Ignore layout whitespace around punctuation while keeping original char indices.
fn folded(s: &str) -> (Vec<char>, Vec<usize>) {
    let (mut chars, mut positions, mut space) = (Vec::new(), Vec::new(), None);
    for (i, ch) in s.chars().enumerate() {
        if ch.is_whitespace() { space = Some(i); continue; }
        if let Some(pos) = space.take() {
            if ch.is_alphanumeric() && chars.last().is_some_and(|c: &char| c.is_alphanumeric()) {
                chars.push(' ');
                positions.push(pos);
            }
        }
        chars.push(fold_char(ch));
        positions.push(i);
    }
    (chars, positions)
}

pub(crate) fn find_all_in_window(doc: &CharText, query: &str, win_start: usize, win_end: usize) -> Vec<TextSpan> {
    let q = query.trim();
    let Some(slice) = doc.slice(win_start, win_end) else { return Vec::new(); };
    if q.is_empty() || slice.is_empty() { return Vec::new(); }
    // Keep layout variants even when a later occurrence matches literally.
    let (needle, _) = folded(q);
    let (haystack, positions) = folded(slice);
    haystack.windows(needle.len()).enumerate().filter_map(|(i, window)| {
        if window != needle { return None; }
        let start = win_start + positions[i];
        let end = win_start + positions[i + needle.len() - 1] + 1;
        doc.slice(start, end).filter(|_| !doc.cuts_token(start) && !doc.cuts_token(end))
            .map(|text| TextSpan { start, end, text: text.to_owned() })
    }).collect()
}

fn span_distance(a: &TextSpan, lo: usize, hi: usize) -> usize {
    if a.end <= lo { lo - a.end } else { a.start.saturating_sub(hi) }
}

// Short gap across a sentence boundary is weaker than explicit attachment ("s 4 of the Act", "Act, s 4").
fn attached(doc: &CharText, left: usize, right: usize) -> bool {
    left >= right || doc.slice(left, right).is_some_and(|gap| matches!(
        gap.trim(),
        "" | "," | ":" | "(" | "[" | ")" | ")," | "]" | "]," | "-" | "\u{2013}" | "\u{2014}"
            | "of" | "of the" | "of this" | "of that" | "of its" | "of the same"
            | "to" | "to the" | "in" | "in the" | "under" | "under the"
    ))
}

fn gap_cost(doc: &CharText, sp: &TextSpan, lo: usize, hi: usize) -> usize {
    let distance = span_distance(sp, lo, hi);
    if distance == 0 || attached(doc, sp.end.min(hi), sp.start.max(lo)) { 0 } else { distance }
}

fn best_fit(doc: &CharText, candidates: Vec<TextSpan>, lo: usize, hi: usize) -> Option<TextSpan> {
    candidates.into_iter().min_by_key(|sp| (gap_cost(doc, sp, lo, hi), span_distance(sp, lo, hi), sp.start))
}

// Match the supplied line to the phrase start (e.g. leading provision or case name).
fn placement_rank(doc: &CharText, m: &Mention, line: LineSpan, cursor: usize) -> (bool, bool, bool, bool, bool, usize, usize) {
    let (start, end) = m.primary_envelope();
    let mut ordered = [m.name.as_ref(), m.cite.as_ref(), m.pin.as_ref(), m.short.as_ref()];
    ordered.sort_by_key(|s| s.map(|s| s.start));
    let (mut right, mut separated) = (start, false);
    for sp in ordered.iter().flatten() {
        separated |= !attached(doc, right, sp.start);
        right = right.max(sp.end);
    }
    let inverted = m.name.as_ref().is_some_and(|name| {
        m.cite.as_ref().is_some_and(|c| c.end <= name.start) || m.pin.as_ref().is_some_and(|p| p.start <= name.start && name.end <= p.end)
    });
    (start < line.start || start >= line.end, separated && end > line.end, start < cursor, separated, inverted, if separated { end - start } else { 0 }, start)
}

fn snap_enclosing_brackets(doc: &CharText, sp: TextSpan) -> TextSpan {
    let trimmed = sp.text.trim();
    if (trimmed.starts_with('[') && trimmed.ends_with(']')) || (trimmed.starts_with('(') && trimmed.ends_with(')'))
        || sp.start == 0 || sp.end >= doc.char_len() { return sp; }
    let left = doc.slice(0, sp.start).unwrap().trim_end();
    let right = doc.slice(sp.end, doc.char_len()).unwrap().trim_start();
    for (open, close) in [("[", "]"), ("(", ")"), ("(\"", "\")"), ("('", "')"), ("(\u{201c}", "\u{201d})"), ("(\u{2018}", "\u{2019})")] {
        if let (Some(before), Some(after)) = (left.strip_suffix(open), right.strip_prefix(close)) {
            let (start, end) = (doc.byte_to_char(before.len()), doc.byte_to_char(doc.text.len() - after.len()));
            return TextSpan { start, end, text: doc.slice(start, end).unwrap().to_owned() };
        }
    }
    sp
}

#[derive(Clone, Copy)]
enum AnchorKind { Cite, Name, Pin }

// Keep the matching occurrence of a numeric pinpoint, avoiding colliding volume/year/note numbers.
fn numeric_pin(doc: &CharText, q: &str, core: &TextSpan, name: Option<&TextSpan>, lo: usize, hi: usize) -> Result<Option<TextSpan>, String> {
    let (mut best, mut rank, mut tied) = (None, usize::MAX, false);
    for p in find_all_in_window(doc, q, lo, hi) {
        let priority = if p.start >= core.start && p.end <= core.end {
            let before = doc.slice(core.start, p.start).unwrap().trim_end();
            if before.ends_with(',') || before.ends_with(" at") || before.ends_with('\u{a7}') { 0 } else { 2 }
        } else if p.start >= core.end {
            let gap = doc.slice(core.end, p.start).unwrap();
            if gap.contains("\n\n") || !matches!(gap.trim(), "" | "," | ":" | "/" | ")" | ")," | "at" | ", at" | "&" | "and" | "(") { continue; }
            1
        } else if p.end <= core.start {
            let following = name.filter(|s| p.end <= s.start && s.start < core.start).unwrap_or(core);
            let gap = doc.slice(p.end, following.start).unwrap();
            if gap.contains("\n\n") || !matches!(gap.trim(), "" | "," | "of" | "of the") { continue; }
            3
        } else { continue; };
        if priority < rank { best = Some(p); rank = priority; tied = false; } else if priority == rank { tied = true; }
    }
    if tied { return Err(format!("ambiguous pinpoint {q:?} for {:?}", core.text)); }
    Ok(best)
}

fn win_hits(doc: &CharText, q: &str, lo: usize, hi: usize, ws: usize, we: usize) -> Vec<TextSpan> {
    find_all_in_window(doc, q, lo.max(ws), hi.min(we))
}

fn try_place_with_anchor(
    doc: &CharText, raw: &RawMention, anchor: &TextSpan, kind: AnchorKind, ws: usize, we: usize,
) -> Result<Mention, String> {
    let fail = |field: &str, q: &str| format!("located anchor {:?} but could not ground {field} {q:?}", anchor.text);
    let cite_sp = matches!(kind, AnchorKind::Cite).then(|| anchor.clone());
    let name_sp = match (kind, &raw.name) {
        (AnchorKind::Name, _) => Some(anchor.clone()),
        (_, Some(q)) => {
            let len = q.chars().count();
            Some(win_hits(doc, q, anchor.start.saturating_sub(240 + len), anchor.end + 160 + len, ws, we).into_iter()
                .min_by_key(|n| (gap_cost(doc, n, anchor.start, anchor.end), n.end > anchor.start, span_distance(n, anchor.start, anchor.end)))
                .ok_or_else(|| fail("name", q))?)
        }
        (_, None) => None,
    };
    let (mut lo, mut hi) = (anchor.start, anchor.end);
    for sp in name_sp.iter().chain(cite_sp.iter()) { lo = lo.min(sp.start); hi = hi.max(sp.end); }
    let short_sp = raw.short.as_deref().map(|q| {
        let start = name_sp.as_ref().map_or(lo, |n| n.end);
        let picked = win_hits(doc, q, start, hi + 280, ws, we).into_iter().next().ok_or_else(|| fail("short", q))?;
        Ok::<_, String>(snap_enclosing_brackets(doc, picked))
    }).transpose()?;
    let pin_sp = match (kind, &raw.pin) {
        (AnchorKind::Pin, _) => Some(anchor.clone()),
        (_, Some(q)) if q.bytes().all(|b| b.is_ascii_digit()) =>
            numeric_pin(doc, q, anchor, name_sp.as_ref(), lo.saturating_sub(140).max(ws), (hi + 180).min(we))?,
        (_, Some(q)) => {
            let mut pins = win_hits(doc, q, lo.saturating_sub(140), hi + 180, ws, we);
            if let Some(short) = &short_sp { pins.retain(|p| p.start < short.start || p.end > short.end); }
            best_fit(doc, pins, lo, hi)
        }
        (_, None) => None,
    };
    if let (Some(q), None) = (&raw.pin, &pin_sp) { return Err(fail("pin", q)); }
    if let Some(sp) = &pin_sp { lo = lo.min(sp.start); hi = hi.max(sp.end); }
    let (mut hist, mut used) = (Vec::with_capacity(raw.hist.len()), Vec::<(usize, usize)>::new());
    for h in &raw.hist {
        let cands = win_hits(doc, &h.cue, lo.saturating_sub(140), hi + 240, ws, we)
            .into_iter().filter(|c| !used.contains(&(c.start, c.end))).collect();
        let cue = best_fit(doc, cands, lo, hi).ok_or_else(|| fail("hist cue", &h.cue))?;
        used.push((cue.start, cue.end));
        hist.push(HistoryLink { of: h.of, cue });
    }
    Ok(Mention {
        role: raw.role, source_role: None, identifiers: Vec::new(), internal: raw.internal, author_error: false, auth: raw.auth,
        name: name_sp, cite: cite_sp, extra_cites: Vec::new(), pin: pin_sp, short: short_sp, hist, quoted: raw.quoted, cite_tags: Vec::new(),
    })
}

fn validate_hist_principals(
    mentions: Vec<Mention>, raw_sources: Vec<RawMention>, extra_present_auths: &HashSet<usize>, failed: &mut Vec<FailedMention>,
) -> Vec<Mention> {
    let mut present_auths = extra_present_auths.clone();
    present_auths.extend(mentions.iter().filter_map(|m| m.auth));
    let mut valid = Vec::with_capacity(mentions.len());
    for (m, raw) in mentions.into_iter().zip(raw_sources) {
        if let Some(missing_id) = m.hist.iter().filter_map(|h| h.of).find(|pid| !present_auths.contains(pid)) {
            failed.push(FailedMention { raw, reason: format!("hist.of references missing auth={missing_id}") });
        } else { valid.push(m); }
    }
    valid
}

type MentionKey = (Option<usize>, (usize, usize), Option<String>, Option<String>, Option<String>);

fn mention_key(m: &Mention) -> MentionKey {
    let text = |span: &TextSpan| span.text.clone();
    (m.auth, m.primary_envelope(), m.name.as_ref().map(text), m.cite.as_ref().map(text), m.pin.as_ref().map(text))
}

struct PlacedRows { authorities: BTreeMap<usize, AuthorityType>, mentions: Vec<Mention>, sources: Vec<RawMention>, failed: Vec<FailedMention> }

fn place_rows_partial(doc: &CharText, rows: &[RawMention], lines: &[LineSpan], base: Option<&DocGold>) -> PlacedRows {
    let max_line = lines.len();
    let mut cursors: Vec<_> = lines.iter().map(|l| l.start).collect();
    let mut seen: HashSet<_> = base.into_iter().flat_map(|d| &d.mentions).map(mention_key).collect();
    let mut definitions: Vec<_> = base.into_iter().flat_map(|d| &d.mentions)
        .filter_map(|m| m.short.as_ref().map(|s| (m.auth, s.start, s.end))).collect();
    let mut authorities = base.map(|d| d.authorities.clone()).unwrap_or_default();
    let (mut mentions, mut placed_raws, mut failed) = (Vec::with_capacity(rows.len()), Vec::with_capacity(rows.len()), Vec::new());
    let mut push_fail = |raw, reason: String| failed.push(FailedMention { raw, reason });
    for raw_orig in rows {
        let raw = normalize_raw(raw_orig);
        if !(1..=max_line).contains(&raw.line) {
            push_fail(raw, format!("line {} out of range (1..={max_line})", raw_orig.line));
            continue;
        }
        if let Some(ty) = raw.auth_type {
            let err = match raw.auth {
                None => Some(format!("type={} requires a numeric auth id", ty.as_str())),
                Some(a) => authorities.get(&a).filter(|&&prev| prev != ty)
                    .map(|prev| format!("conflicting type={} for auth={a} (already {})", ty.as_str(), prev.as_str())),
            };
            if let Some(reason) = err {
                push_fail(raw, reason);
                continue;
            }
        }
        let Some((anchor_kind, anchor_q)) = raw.cite.as_deref().map(|q| (AnchorKind::Cite, q))
            .or_else(|| raw.name.as_deref().map(|q| (AnchorKind::Name, q)))
            .or_else(|| raw.pin.as_deref().map(|q| (AnchorKind::Pin, q)))
        else {
            push_fail(raw, "at least one of name, cite, or pin must be non-empty".to_owned());
            continue;
        };
        let (win_line_start, win_line_end) = (raw.line.saturating_sub(2).max(1), (raw.line + 3).min(max_line));
        let (wide_start, wide_end) = (lines[win_line_start - 1].start, lines[win_line_end - 1].end);
        let (cur, line) = (cursors[raw.line - 1].min(wide_end), lines[raw.line - 1]);
        let mut candidates = find_all_in_window(doc, anchor_q, wide_start, wide_end);
        if raw.role == MentionRole::Ref {
            candidates.retain(|c| !definitions.iter().any(|&(auth, lo, hi)| auth == raw.auth && lo <= c.start && c.end <= hi));
        }
        if candidates.is_empty() {
            let reason = format!("line {}: could not locate {:?} in lines {win_line_start}..={win_line_end}", raw.line, anchor_q);
            push_fail(raw, reason);
            continue;
        }
        // The supplied line identifies the beginning of the whole mention. Rank complete occurrences before claiming any of their fields.
        let mut sibling_err = None;
        let placed = candidates.iter()
            .filter_map(|cand| try_place_with_anchor(doc, &raw, cand, anchor_kind, wide_start, wide_end)
                .map_err(|e| { sibling_err.get_or_insert(e); }).ok())
            .min_by_key(|m| placement_rank(doc, m, line, cur));
        let Some(m) = placed else {
            let reason = sibling_err.unwrap_or_else(|| format!("line {}: duplicate or unplaceable mention {:?}", raw.line, anchor_q));
            push_fail(raw, reason);
            continue;
        };
        if !seen.insert(mention_key(&m)) {
            let reason = format!("line {}: duplicate mention {:?}", raw.line, anchor_q);
            if base.is_none() { push_fail(raw, reason); }
            continue;
        }
        if let (Some(a), Some(ty)) = (raw.auth, raw.auth_type) { authorities.entry(a).or_insert(ty); }
        if base.is_none() {
            let (_, hi) = m.primary_envelope();
            cursors[raw.line - 1] = cursors[raw.line - 1].max(hi);
            for line in &lines[raw.line..win_line_end] {
                if hi > line.start && hi <= line.end { cursors[line.num - 1] = cursors[line.num - 1].max(hi); break; }
            }
        }
        if let Some(s) = &m.short { definitions.push((m.auth, s.start, s.end)); }
        mentions.push(m);
        placed_raws.push(raw);
    }
    PlacedRows { authorities, mentions, sources: placed_raws, failed }
}

pub(crate) fn place_mentions(doc_id: &str, sha256: &str, model: Option<String>, doc: &CharText, rows: &[RawMention]) -> PlacementResult {
    let PlacedRows { authorities, mentions: raw_mentions, sources: raw_sources, mut failed } =
        place_rows_partial(doc, rows, &numbered_lines(doc), None);
    let mentions = validate_hist_principals(raw_mentions, raw_sources, &HashSet::new(), &mut failed);
    PlacementResult {
        gold: DocGold { doc: doc_id.to_owned(), sha256: sha256.to_owned(), model, authorities, mentions },
        failed,
    }
}

pub(crate) fn merge_extra_mentions(base: &DocGold, doc: &CharText, extra: &[RawMention]) -> (DocGold, usize, Vec<FailedMention>) {
    if extra.is_empty() { return (base.clone(), 0, Vec::new()); }
    let PlacedRows { authorities, mentions: cand_mentions, sources: cand_raws, mut failed } =
        place_rows_partial(doc, extra, &numbered_lines(doc), Some(base));
    let existing_auths: HashSet<usize> = base.mentions.iter().filter_map(|m| m.auth).collect();
    let verified_new = validate_hist_principals(cand_mentions, cand_raws, &existing_auths, &mut failed);
    let mut combined = base.mentions.clone();
    let mut added = 0usize;
    let same_text = |a: &Option<TextSpan>, b: &Option<TextSpan>| a.as_ref().map(|s| &s.text) == b.as_ref().map(|s| &s.text);
    for cand in verified_new {
        let (cs, ce) = cand.primary_envelope();
        let dup = combined.iter().any(|ex| {
            let (es, ee) = ex.primary_envelope();
            ex.auth == cand.auth && overlap_len(cs, ce, es, ee) > 0 && same_text(&ex.cite, &cand.cite) && same_text(&ex.name, &cand.name)
        });
        if !dup { combined.push(cand); added += 1; }
    }
    combined.sort_by_key(Mention::primary_envelope);
    let gold = DocGold { doc: base.doc.clone(), sha256: base.sha256.clone(), model: base.model.clone(), authorities, mentions: combined };
    (gold, added, failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(line: usize, role: MentionRole, auth: Option<usize>, auth_type: Option<AuthorityType>,
        name: Option<&str>, cite: Option<&str>, pin: Option<&str>) -> RawMention {
        RawMention {
            internal: false, line, role, auth, auth_type, name: name.map(str::to_owned),
            cite: cite.map(str::to_owned), pin: pin.map(str::to_owned), short: None, hist: vec![], quoted: false,
        }
    }
    fn place_ok(text: &str, rows: &[RawMention]) -> (CharText, DocGold) {
        let doc = CharText::new(text.to_owned());
        let res = place_mentions("p", "", None, &doc, rows);
        assert!(res.failed.is_empty(), "{text}: {:?}", res.failed);
        (doc, res.gold)
    }

    #[derive(serde::Deserialize)]
    struct DefCase { text: String, rows: Vec<RawMention>, #[serde(default)] merge_split: bool,
        short_text: Option<String>, ref_name: String }
    #[derive(serde::Deserialize)]
    struct PlaceFx {
        main_text: String, main_rows: Vec<RawMention>, phrases: Vec<[String; 4]>,
        pages: Vec<[String; 3]>, fail_pages: Vec<[String; 3]>, defs: Vec<DefCase>,
        layout_pairs: Vec<[String; 2]>, partial_doc: String, partial_rows: Vec<RawMention>,
        partial_extra: Vec<RawMention>,
    }
    fn place_fx() -> PlaceFx { serde_json::from_str(include_str!("../../../tests/fixtures/place_cases.json")).unwrap() }

    #[test]
    fn places_all_features_and_definitions() {
        let fx = place_fx();
        let doc = CharText::new(fx.main_text);
        let res = place_mentions("doc1", "deadbeef", Some("claude:opus".into()), &doc, &fx.main_rows);
        assert!(res.failed.is_empty(), "{:?}", res.failed);
        let ms = res.gold.mentions;
        let jc = ms[8].cite.as_ref().unwrap();
        assert_eq!(
            (ms.len(), ms[0].short.as_ref().unwrap().text.as_str(), ms[2].hist[0].cue.text.as_str(),
             jc.text.starts_with("in Peter Oliver, Patrick") && jc.text.ends_with("2017)"), ms[9].hist.len(), ms[10].quoted),
            (11, "[Jordan]", "aff’d", true, 2, true));
        for d in &fx.defs {
            let (doc, full) = place_ok(&d.text, &d.rows);
            assert_eq!(full.mentions[1].name.as_ref().unwrap().start, d.text.rfind(&d.ref_name).unwrap());
            if let Some(st) = &d.short_text {
                let sh = full.mentions[0].short.as_ref().unwrap();
                assert_eq!((sh.text.as_str(), sh.start), (st.as_str(), d.text.find(st).unwrap()));
            }
            if d.merge_split {
                let (_, base) = place_ok(&d.text, &d.rows[..1]);
                let (merged, added, failed) = merge_extra_mentions(&base, &doc, &d.rows[1..]);
                assert!(failed.is_empty() && added == 1 && merged == full);
            }
        }
    }

    #[test]
    fn disambiguates_phrases_footnotes_reporters_and_pages() {
        use {AuthorityType::*, MentionRole::*};
        let fx = place_fx();
        for [text, name, pin, phrase] in &fx.phrases {
            let (doc, gold) = place_ok(text, &[raw(1, Ref, Some(1), None, Some(name), None, Some(pin))]);
            let (lo, hi) = gold.mentions[0].primary_envelope();
            assert_eq!(doc.slice(lo, hi), Some(phrase.as_str()), "{text}");
        }
        let (_, fn_g) = place_ok(
            "62 Defence Act 1990 (New Zealand) s 5(a).\n\n63 Defence Act 1990 (New Zealand) s 5(b).",
            &[raw(1, Src, Some(1), Some(Leg), Some("Defence Act 1990"), None, Some("s 5(a)"))]);
        assert_eq!(fn_g.mentions[0].name.as_ref().unwrap().start, 3);
        let (_, rep) = place_ok("In 2022 (UNa, 2022) and (UNb, 2022).",
            &["UNa", "UNb"].map(|n| raw(1, Src, None, None, Some(n), Some("2022"), None)));
        for m in rep.mentions { assert_eq!(m.name.unwrap().end + 2, m.cite.unwrap().start); }
        let mut hk_row = raw(1, Src, None, None, Some("HK Danmark"),
            Some("C-335/11, 'the judgment in HK Danmark', EU:C:2013:222"), None);
        hk_row.short = Some("'the judgment in HK Danmark'".into());
        let (_, hk) = place_ok("HK Danmark (C-335/11, 'the judgment in HK Danmark', EU:C:2013:222)", &[hk_row]);
        assert_eq!(hk.mentions[0].name.as_ref().unwrap().start, 0);
        for [text, cite, pin] in &fx.pages {
            let (_, g) = place_ok(text, &[raw(1, Src, None, None, None, Some(cite), Some(pin))]);
            let exp = text.find(&format!(", {pin}")).map_or_else(|| text.rfind(pin.as_str()).unwrap(), |i| i + 2);
            assert_eq!(g.mentions[0].pin.as_ref().unwrap().start, exp, "{text}");
        }
    }

    #[test]
    fn boundaries_layout_partial_placement_and_virtual_wrap() {
        let fx = place_fx();
        let bdoc = CharText::new("Hong Kong. Ho cited infra note 186 and infra note 18. Authority.9 In 1982.\nSee also note 9.".into());
        for (q, exp) in [("Ho", "Ho cited"), ("infra note 18", "infra note 18.")] {
            let hits = find_all_in_window(&bdoc, q, 0, bdoc.char_len());
            assert_eq!((hits.len(), hits[0].start), (1, bdoc.text.find(exp).unwrap()));
        }
        let br = place_mentions("p", "", None, &bdoc, &[1, 2].map(|id| raw(1, MentionRole::Ref, Some(id), None, None, Some("9"), None)));
        assert!(br.failed.is_empty() && br.gold.mentions.len() == 2 && br.gold.mentions[0].cite == br.gold.mentions[1].cite);
        for [text, cite, pin] in &fx.fail_pages {
            let r = place_mentions("p", "", None, &CharText::new(text.clone()), &[raw(1, MentionRole::Src, None, None, None, Some(cite), Some(pin))]);
            assert!(r.failed.len() == 1 && r.gold.mentions.is_empty(), "{text}");
        }
        let (_, wg) = place_ok("Section 304 Part\n\nII. However before any charge under Section 304 Part II",
            &[1, 2].map(|line| raw(line, MentionRole::Ref, Some(4), None, None, None, Some("Section 304 Part II"))));
        assert_eq!((wg.mentions[0].pin.as_ref().unwrap().text.as_str(), wg.mentions[1].pin.as_ref().unwrap().text.as_str()),
            ("Section 304 Part\n\nII", "Section 304 Part II"));
        for [src, q] in &fx.layout_pairs {
            let d = CharText::new(format!("\u{c9} {src}."));
            assert_eq!(find_all_in_window(&d, q, 0, d.char_len()),
                [TextSpan { start: 2, end: 2 + src.chars().count(), text: src.to_owned() }]);
        }
        let pdoc = CharText::new(fx.partial_doc);
        let pres = place_mentions("d", "00", None, &pdoc, &fx.partial_rows);
        assert_eq!((pres.gold.mentions.len(), pres.failed.len()), (1, 2));
        let (merged, added, extra_failed) = merge_extra_mentions(&pres.gold, &pdoc, &fx.partial_extra);
        assert!(extra_failed.is_empty() && added == 1 && merged.mentions.len() == 2);
        let parsed: serde_json::Value = serde_json::from_str(EXTRACTION_SCHEMA).unwrap();
        assert_eq!(parsed["required"], serde_json::json!(["mentions"]));
        let single = format!("{}See R v Jordan, 2016 SCC 27 at para 46. {}Compare Id. at 12.", "word ".repeat(96), "text ".repeat(110));
        let wdoc = CharText::new(single.clone());
        let lines = numbered_lines(&wdoc);
        let line_of = |n: &str| {
            let off = single.find(n).unwrap();
            (off, lines.iter().find(|l| off >= l.start && off <= l.end).unwrap().num)
        };
        let ((jo, jl), (io, il)) = (line_of("R v Jordan"), line_of("Id."));
        let wr = place_mentions("wrap", "aa", None, &wdoc, &[
            raw(jl, MentionRole::Src, Some(1), Some(AuthorityType::Case), Some("R v Jordan"), Some("2016 SCC 27"), Some("at para 46")),
            raw(il, MentionRole::Ref, Some(1), None, None, Some("Id."), Some("at 12"))]);
        assert!(wr.failed.is_empty());
        assert_eq!((wr.gold.mentions[0].name.as_ref().unwrap().start, wr.gold.mentions[1].cite.as_ref().unwrap().start), (jo, io));
    }
}
