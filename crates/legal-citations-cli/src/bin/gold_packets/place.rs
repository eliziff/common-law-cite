use super::corpus::overlap_len;
use super::lines::{numbered_lines, LineSpan};
use super::types::{AuthorityType, CharText, DocGold, HistoryLink, Mention, MentionRole, TextSpan};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// Shared JSON Schema enforced via constrained decoding by both `claude` (`--json-schema`) and `codex` (`--output-schema`).
pub(crate) const EXTRACTION_SCHEMA: &str = r#"{"type":"object","properties":{"mentions":{"type":"array","items":{"type":"object","properties":{"internal":{"type":"boolean"},"line":{"type":"integer"},"role":{"type":"string","enum":["src","ref","toa"]},"auth":{"type":["integer","null"]},"type":{"type":["string","null"],"enum":["case","leg","sec","rec",null]},"name":{"type":["string","null"]},"cite":{"type":["string","null"]},"pin":{"type":["string","null"]},"short":{"type":["string","null"]},"hist":{"type":"array","items":{"type":"object","properties":{"of":{"type":["integer","null"]},"cue":{"type":"string"}},"required":["of","cue"],"additionalProperties":false}},"quoted":{"type":"boolean"}},"required":["internal","line","role","auth","type","name","cite","pin","short","hist","quoted"],"additionalProperties":false}}},"required":["mentions"],"additionalProperties":false}"#;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RawHist {
    #[serde(default)]
    pub(crate) of: Option<usize>,
    pub(crate) cue: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RawMention {
    pub(crate) internal: bool,
    pub(crate) line: usize,
    pub(crate) role: MentionRole,
    #[serde(default)]
    pub(crate) auth: Option<usize>,
    #[serde(rename = "type", default)]
    pub(crate) auth_type: Option<AuthorityType>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) cite: Option<String>,
    #[serde(default)]
    pub(crate) pin: Option<String>,
    #[serde(default)]
    pub(crate) short: Option<String>,
    #[serde(default)]
    pub(crate) hist: Vec<RawHist>,
    #[serde(default)]
    pub(crate) quoted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ModelOutput {
    pub(crate) mentions: Vec<RawMention>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct FailedMention {
    pub(crate) raw: RawMention,
    pub(crate) reason: String,
}

pub(crate) struct PlacementResult {
    pub(crate) gold: DocGold,
    pub(crate) failed: Vec<FailedMention>,
}

fn clean_opt(opt: &Option<String>) -> Option<String> {
    opt.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn normalize_raw(raw: &RawMention) -> RawMention {
    RawMention {
        internal: raw.internal,
        line: raw.line,
        role: raw.role,
        auth: raw.auth,
        auth_type: raw.auth_type,
        name: clean_opt(&raw.name),
        cite: clean_opt(&raw.cite),
        pin: clean_opt(&raw.pin),
        short: clean_opt(&raw.short),
        hist: raw
            .hist
            .iter()
            .filter_map(|h| {
                let cue = h.cue.trim();
                (!cue.is_empty()).then(|| RawHist {
                    of: h.of,
                    cue: cue.to_owned(),
                })
            })
            .collect(),
        quoted: raw.quoted,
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

// Treat whitespace around punctuation as layout. Retain the original
// character indices and never collapse two distinct words or numbers.
fn folded(s: &str) -> (Vec<char>, Vec<usize>) {
    let mut chars = Vec::new();
    let mut positions = Vec::new();
    let mut space = None;
    for (i, ch) in s.chars().enumerate() {
        if ch.is_whitespace() {
            space = Some(i);
            continue;
        }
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

pub(crate) fn find_all_in_window(
    doc: &CharText,
    query: &str,
    win_start: usize,
    win_end: usize,
) -> Vec<TextSpan> {
    let q = query.trim();
    let Some(slice) = doc.slice(win_start, win_end) else {
        return Vec::new();
    };
    if q.is_empty() || slice.is_empty() {
        return Vec::new();
    }
    // Include layout variants even when a later occurrence matches literally.
    // For example, a page break can split the first of two identical pins.
    let (needle, _) = folded(q);
    let (haystack, positions) = folded(slice);
    haystack
        .windows(needle.len())
        .enumerate()
        .filter_map(|(i, window)| {
            if window != needle {
                return None;
            }
            let start = win_start + positions[i];
            let end = win_start + positions[i + needle.len() - 1] + 1;
            if doc.cuts_token(start) || doc.cuts_token(end) {
                return None;
            }
            Some(TextSpan {
                start,
                end,
                text: doc.slice(start, end)?.to_owned(),
            })
        })
        .collect()
}

fn span_distance(a: &TextSpan, lo: usize, hi: usize) -> usize {
    if a.end <= lo {
        lo - a.end
    } else {
        a.start.saturating_sub(hi)
    }
}

// A short gap across a sentence boundary is weaker evidence than the
// explicit link in "section 4 of the Act" or the comma in "Act, s 4".
fn attached(doc: &CharText, left: usize, right: usize) -> bool {
    left >= right || doc.slice(left, right).is_some_and(|gap| {
        matches!(
            gap.trim(),
            "" | "," | ":" | "(" | "[" | ")" | ")," | "]" | "],"
                | "-" | "\u{2013}" | "\u{2014}"
                | "of" | "of the" | "of this" | "of that" | "of its" | "of the same"
                | "to" | "to the" | "in" | "in the" | "under" | "under the"
        )
    })
}

fn gap_cost(doc: &CharText, sp: &TextSpan, lo: usize, hi: usize) -> usize {
    let distance = span_distance(sp, lo, hi);
    if distance == 0 || attached(doc, sp.end.min(hi), sp.start.max(lo)) {
        0
    } else {
        distance
    }
}

fn best_fit(doc: &CharText, candidates: Vec<TextSpan>, lo: usize, hi: usize) -> Option<TextSpan> {
    candidates.into_iter().min_by_key(|sp| {
        (gap_cost(doc, sp, lo, hi), span_distance(sp, lo, hi), sp.start)
    })
}

// A line number describes the start of the phrase, which may be a
// provision before the title or a case name before its reporter.
fn placement_rank(
    doc: &CharText,
    m: &Mention,
    line: LineSpan,
    cursor: usize,
) -> (bool, bool, bool, bool, bool, usize, usize) {
    let (start, end) = m.primary_envelope();
    let mut ordered = [m.name.as_ref(), m.cite.as_ref(), m.pin.as_ref(), m.short.as_ref()];
    ordered.sort_by_key(|s| s.map(|s| s.start));
    let mut right = start;
    let mut separated = false;
    for sp in ordered.iter().flatten() {
        separated |= !attached(doc, right, sp.start);
        right = right.max(sp.end);
    }
    let inverted = m.name.as_ref().is_some_and(|name| {
        m.cite.as_ref().is_some_and(|c| c.end <= name.start)
            || m.pin.as_ref().is_some_and(|p| p.start <= name.start && name.end <= p.end)
    });
    (
        start < line.start || start >= line.end,
        separated && end > line.end,
        start < cursor,
        separated,
        inverted,
        if separated { end - start } else { 0 },
        start,
    )
}

fn snap_enclosing_brackets(doc: &CharText, sp: TextSpan) -> TextSpan {
    let trimmed = sp.text.trim();
    let already_wrapped = (trimmed.starts_with('[') && trimmed.ends_with(']'))
        || (trimmed.starts_with('(') && trimmed.ends_with(')'));
    if already_wrapped || sp.start == 0 || sp.end >= doc.char_len() {
        return sp;
    }
    let left = doc.slice(0, sp.start).unwrap().trim_end();
    let right = doc.slice(sp.end, doc.char_len()).unwrap().trim_start();
    for (open, close) in [
        ("[", "]"),
        ("(", ")"),
        ("(\"", "\")"),
        ("('", "')"),
        ("(\u{201c}", "\u{201d})"),
        ("(\u{2018}", "\u{2019})"),
    ] {
        if let (Some(before), Some(after)) = (left.strip_suffix(open), right.strip_prefix(close)) {
            let start = doc.byte_to_char(before.len());
            let end = doc.byte_to_char(doc.text.len() - after.len());
            return TextSpan {
                start,
                end,
                text: doc.slice(start, end).unwrap().to_owned(),
            };
        }
    }
    sp
}

#[derive(Clone, Copy)]
enum AnchorKind {
    Cite,
    Name,
    Pin,
}

// A page can repeat the volume, opening page, year, or note number.
// Keep the source occurrence, not just the matching digits.
fn numeric_pin(
    doc: &CharText,
    q: &str,
    core: &TextSpan,
    name: Option<&TextSpan>,
    lo: usize,
    hi: usize,
) -> Result<Option<TextSpan>, String> {
    let mut best = None;
    let mut rank = usize::MAX;
    let mut tied = false;
    for p in find_all_in_window(doc, q, lo, hi) {
        let priority = if p.start >= core.start && p.end <= core.end {
            let before = doc.slice(core.start, p.start).unwrap().trim_end();
            if before.ends_with(',') || before.ends_with(" at") || before.ends_with('\u{a7}') {
                0
            } else {
                2
            }
        } else if p.start >= core.end {
            let gap = doc.slice(core.end, p.start).unwrap();
            if gap.contains("\n\n")
                || !matches!(
                    gap.trim(),
                    "" | "," | ":" | "/" | ")" | ")," | "at" | ", at" | "&" | "and" | "("
                )
            {
                continue;
            }
            1
        } else if p.end <= core.start {
            let following = name
                .filter(|s| p.end <= s.start && s.start < core.start)
                .unwrap_or(core);
            let gap = doc.slice(p.end, following.start).unwrap();
            if gap.contains("\n\n") || !matches!(gap.trim(), "" | "," | "of" | "of the") {
                continue;
            }
            3
        } else {
            continue;
        };
        if priority < rank {
            best = Some(p);
            rank = priority;
            tied = false;
        } else if priority == rank {
            tied = true;
        }
    }
    if tied {
        return Err(format!("ambiguous pinpoint {q:?} for {:?}", core.text));
    }
    Ok(best)
}

fn try_place_with_anchor(
    doc: &CharText,
    raw: &RawMention,
    anchor: &TextSpan,
    kind: AnchorKind,
    win_start: usize,
    win_end: usize,
) -> Result<Mention, String> {
    let cite_sp = matches!(kind, AnchorKind::Cite).then(|| anchor.clone());
    let name_sp = match (kind, &raw.name) {
        (AnchorKind::Name, _) => Some(anchor.clone()),
        (_, Some(q)) => {
            let len = q.chars().count();
            let lo = anchor.start.saturating_sub(240 + len).max(win_start);
            let hi = (anchor.end + 160 + len).min(win_end);
            // A name can also occur inside its own short-form definition.
            let found = find_all_in_window(doc, q, lo, hi).into_iter()
                .min_by_key(|n| (
                    gap_cost(doc, n, anchor.start, anchor.end),
                    n.end > anchor.start,
                    span_distance(n, anchor.start, anchor.end),
                ))
                .ok_or_else(|| format!("located anchor {:?} but could not ground name {q:?}", anchor.text))?;
            Some(found)
        }
        (_, None) => None,
    };

    let (mut core_lo, mut core_hi) = (anchor.start, anchor.end);
    if let Some(sp) = &name_sp {
        core_lo = core_lo.min(sp.start);
        core_hi = core_hi.max(sp.end);
    }
    if let Some(sp) = &cite_sp {
        core_lo = core_lo.min(sp.start);
        core_hi = core_hi.max(sp.end);
    }

    // Definitions may precede a pinpoint or a reporter. Searching only past
    // the last field can steal the next use of the short name.
    let short_sp = if let Some(q) = &raw.short {
        let hi = (core_hi + 280).min(win_end);
        let start = name_sp.as_ref().map_or(core_lo, |n| n.end);
        let picked = find_all_in_window(doc, q, start, hi)
            .into_iter()
            .next()
            .ok_or_else(|| {
                format!(
                    "located anchor {:?} but could not ground short {q:?}",
                    anchor.text
                )
            })?;
        Some(snap_enclosing_brackets(doc, picked))
    } else {
        None
    };

    let pin_sp = match (kind, &raw.pin) {
        (AnchorKind::Pin, _) => Some(anchor.clone()),
        (_, Some(q)) if q.bytes().all(|b| b.is_ascii_digit()) => numeric_pin(
            doc,
            q,
            anchor,
            name_sp.as_ref(),
            core_lo.saturating_sub(140).max(win_start),
            (core_hi + 180).min(win_end),
        )?,
        (_, Some(q)) => {
            let lo = core_lo.saturating_sub(140).max(win_start);
            let hi = (core_hi + 180).min(win_end);
            let mut pins = find_all_in_window(doc, q, lo, hi);
            if let Some(short) = &short_sp {
                pins.retain(|p| p.start < short.start || p.end > short.end);
            }
            best_fit(doc, pins, core_lo, core_hi)
        }
        (_, None) => None,
    };
    if let Some(q) = &raw.pin {
        if pin_sp.is_none() {
            return Err(format!(
                "located anchor {:?} but could not ground pin {q:?}",
                anchor.text
            ));
        }
    }

    if let Some(sp) = &pin_sp {
        core_lo = core_lo.min(sp.start);
        core_hi = core_hi.max(sp.end);
    }

    let mut hist_links = Vec::with_capacity(raw.hist.len());
    let mut used_cue_spans: Vec<(usize, usize)> = Vec::new();
    for h in &raw.hist {
        let lo = core_lo.saturating_sub(140).max(win_start);
        let hi = (core_hi + 240).min(win_end);
        let cands: Vec<TextSpan> = find_all_in_window(doc, &h.cue, lo, hi)
            .into_iter()
            .filter(|c| {
                !used_cue_spans
                    .iter()
                    .any(|&(us, ue)| c.start == us && c.end == ue)
            })
            .collect();
        let cue = best_fit(doc, cands, core_lo, core_hi).ok_or_else(|| {
            format!(
                "located anchor {:?} but could not ground hist cue {:?}",
                anchor.text, h.cue
            )
        })?;
        used_cue_spans.push((cue.start, cue.end));
        hist_links.push(HistoryLink { of: h.of, cue });
    }

    Ok(Mention {
        role: raw.role,
        source_role: None,
        identifiers: Vec::new(),
        internal: raw.internal,
        auth: raw.auth,
        name: name_sp,
        cite: cite_sp,
        pin: pin_sp,
        short: short_sp,
        hist: hist_links,
        quoted: raw.quoted,
    })
}

fn validate_hist_principals(
    mentions: Vec<Mention>,
    raw_sources: Vec<RawMention>,
    extra_present_auths: &HashSet<usize>,
    failed: &mut Vec<FailedMention>,
) -> Vec<Mention> {
    let mut present_auths = extra_present_auths.clone();
    for m in &mentions {
        if let Some(a) = m.auth {
            present_auths.insert(a);
        }
    }

    let mut valid = Vec::with_capacity(mentions.len());
    for (m, raw) in mentions.into_iter().zip(raw_sources) {
        if let Some(missing_id) = m
            .hist
            .iter()
            .filter_map(|h| h.of)
            .find(|pid| !present_auths.contains(pid))
        {
            failed.push(FailedMention {
                raw,
                reason: format!("hist.of references missing auth={missing_id}"),
            });
        } else {
            valid.push(m);
        }
    }
    valid
}

type MentionKey = (
    Option<usize>,
    (usize, usize),
    Option<String>,
    Option<String>,
    Option<String>,
);

fn mention_key(m: &Mention) -> MentionKey {
    let text = |span: &TextSpan| span.text.clone();
    (
        m.auth,
        m.primary_envelope(),
        m.name.as_ref().map(text),
        m.cite.as_ref().map(text),
        m.pin.as_ref().map(text),
    )
}

struct PlacedRows {
    authorities: BTreeMap<usize, AuthorityType>,
    mentions: Vec<Mention>,
    sources: Vec<RawMention>,
    failed: Vec<FailedMention>,
}

fn place_rows_partial(
    doc: &CharText,
    rows: &[RawMention],
    lines: &[LineSpan],
    base: Option<&DocGold>,
) -> PlacedRows {
    let max_line = lines.len();
    let mut cursors: Vec<_> = lines.iter().map(|l| l.start).collect();
    let mut seen: HashSet<_> = base
        .into_iter()
        .flat_map(|d| &d.mentions)
        .map(mention_key)
        .collect();
    let mut definitions = Vec::new();
    for m in base.into_iter().flat_map(|d| &d.mentions) {
        if let Some(s) = &m.short {
            definitions.push((m.auth, s.start, s.end));
        }
    }
    let mut authorities = base.map(|d| d.authorities.clone()).unwrap_or_default();

    let mut mentions = Vec::with_capacity(rows.len());
    let mut placed_raws = Vec::with_capacity(rows.len());
    let mut failed = Vec::new();

    for raw_orig in rows {
        let raw = normalize_raw(raw_orig);
        if !(1..=max_line).contains(&raw.line) {
            failed.push(FailedMention {
                raw,
                reason: format!("line {} out of range (1..={max_line})", raw_orig.line),
            });
            continue;
        }

        if let Some(ty) = raw.auth_type {
            let Some(a) = raw.auth else {
                failed.push(FailedMention {
                    raw,
                    reason: format!("type={} requires a numeric auth id", ty.as_str()),
                });
                continue;
            };
            if let Some(&prev) = authorities.get(&a) {
                if prev != ty {
                    failed.push(FailedMention {
                        raw,
                        reason: format!(
                            "conflicting type={} for auth={a} (already {})",
                            ty.as_str(),
                            prev.as_str()
                        ),
                    });
                    continue;
                }
            }
        }

        let (anchor_kind, anchor_q) = if let Some(q) = &raw.cite {
            (AnchorKind::Cite, q.as_str())
        } else if let Some(q) = &raw.name {
            (AnchorKind::Name, q.as_str())
        } else if let Some(q) = &raw.pin {
            (AnchorKind::Pin, q.as_str())
        } else {
            failed.push(FailedMention {
                raw,
                reason: "at least one of name, cite, or pin must be non-empty".to_owned(),
            });
            continue;
        };

        let win_line_start = raw.line.saturating_sub(2).max(1);
        let win_line_end = (raw.line + 3).min(max_line);
        let wide_start = lines[win_line_start - 1].start;
        let wide_end = lines[win_line_end - 1].end;
        let cur = cursors[raw.line - 1].min(wide_end);

        let line = lines[raw.line - 1];
        let mut candidates = find_all_in_window(doc, anchor_q, wide_start, wide_end);
        if raw.role == MentionRole::Ref {
            candidates.retain(|c| {
                !definitions
                    .iter()
                    .any(|&(auth, lo, hi)| auth == raw.auth && lo <= c.start && c.end <= hi)
            });
        }
        if candidates.is_empty() {
            failed.push(FailedMention {
                raw: raw.clone(),
                reason: format!(
                    "line {}: could not locate {:?} in lines {win_line_start}..={win_line_end}",
                    raw.line, anchor_q
                ),
            });
            continue;
        }

        // The supplied line identifies the beginning of the whole mention.
        // Rank complete occurrences before claiming any of their fields.
        let mut sibling_err = None;
        let placed = candidates.iter()
            .filter_map(|cand| {
                try_place_with_anchor(doc, &raw, cand, anchor_kind, wide_start, wide_end)
                    .map_err(|e| { sibling_err.get_or_insert(e); })
                    .ok()
            })
            .min_by_key(|m| placement_rank(doc, m, line, cur));
        let Some(m) = placed else {
            failed.push(FailedMention {
                raw: raw.clone(),
                reason: sibling_err.unwrap_or_else(|| {
                    format!(
                        "line {}: duplicate or unplaceable mention {:?}",
                        raw.line, anchor_q
                    )
                }),
            });
            continue;
        };

        if !seen.insert(mention_key(&m)) {
            if base.is_none() {
                failed.push(FailedMention {
                    reason: format!("line {}: duplicate mention {:?}", raw.line, anchor_q),
                    raw,
                });
            }
            continue;
        }
        if let (Some(a), Some(ty)) = (raw.auth, raw.auth_type) {
            authorities.entry(a).or_insert(ty);
        }

        if base.is_none() {
            let (_, core_hi) = m.primary_envelope();
            let current = raw.line - 1;
            cursors[current] = cursors[current].max(core_hi);
            for i in raw.line..win_line_end {
                if core_hi > lines[i].start && core_hi <= lines[i].end {
                    cursors[i] = cursors[i].max(core_hi);
                    break;
                }
            }
        }

        if let Some(s) = &m.short {
            definitions.push((m.auth, s.start, s.end));
        }
        mentions.push(m);
        placed_raws.push(raw);
    }

    PlacedRows {
        authorities,
        mentions,
        sources: placed_raws,
        failed,
    }
}

pub(crate) fn place_mentions(
    doc_id: &str,
    sha256: &str,
    model: Option<String>,
    doc: &CharText,
    rows: &[RawMention],
) -> PlacementResult {
    let lines = numbered_lines(doc);
    let PlacedRows {
        authorities,
        mentions: raw_mentions,
        sources: raw_sources,
        mut failed,
    } = place_rows_partial(doc, rows, &lines, None);
    let mentions =
        validate_hist_principals(raw_mentions, raw_sources, &HashSet::new(), &mut failed);
    PlacementResult {
        gold: DocGold {
            doc: doc_id.to_owned(),
            sha256: sha256.to_owned(),
            model,
            authorities,
            mentions,
        },
        failed,
    }
}

pub(crate) fn merge_extra_mentions(
    base: &DocGold,
    doc: &CharText,
    extra: &[RawMention],
) -> (DocGold, usize, Vec<FailedMention>) {
    if extra.is_empty() {
        return (base.clone(), 0, Vec::new());
    }
    let lines = numbered_lines(doc);
    let PlacedRows {
        authorities,
        mentions: cand_mentions,
        sources: cand_raws,
        mut failed,
    } = place_rows_partial(doc, extra, &lines, Some(base));
    let existing_auths: HashSet<usize> = base.mentions.iter().filter_map(|m| m.auth).collect();
    let verified_new =
        validate_hist_principals(cand_mentions, cand_raws, &existing_auths, &mut failed);

    let mut combined = base.mentions.clone();
    let mut added_count = 0usize;
    for cand in verified_new {
        let env = cand.primary_envelope();
        let dup = combined.iter().any(|ex| {
            let ex_env = ex.primary_envelope();
            ex.auth == cand.auth
                && overlap_len(env.0, env.1, ex_env.0, ex_env.1) > 0
                && ex.cite.as_ref().map(|s| &s.text) == cand.cite.as_ref().map(|s| &s.text)
                && ex.name.as_ref().map(|s| &s.text) == cand.name.as_ref().map(|s| &s.text)
        });
        if !dup {
            combined.push(cand);
            added_count += 1;
        }
    }

    combined.sort_by_key(|m| {
        let (s, e) = m.primary_envelope();
        (s, e)
    });

    (
        DocGold {
            doc: base.doc.clone(),
            sha256: base.sha256.clone(),
            model: base.model.clone(),
            authorities,
            mentions: combined,
        },
        added_count,
        failed,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(
        line: usize,
        role: MentionRole,
        auth: Option<usize>,
        auth_type: Option<AuthorityType>,
        name: Option<&str>,
        cite: Option<&str>,
        pin: Option<&str>,
    ) -> RawMention {
        RawMention {
            internal: false,
            line,
            role,
            auth,
            auth_type,
            name: name.map(str::to_owned),
            cite: cite.map(str::to_owned),
            pin: pin.map(str::to_owned),
            short: None,
            hist: vec![],
            quoted: false,
        }
    }

    #[test]
    fn places_all_features_including_layout_changes_and_bracket_snap() {
        let text = concat!(
            "R v Jordan, 2016 SCC 27 at para 46 [Jordan], [2016] 1 SCR 631, aff’d 2020 SCC 5.\n",
            "See also Roe v. Wade, 410 U.S. 113, 153 (1973).\n",
            "Under s 7 of the Criminal Code, RSC 1985, c C-46, s 718 (\"the Code\"), § 546(e) applies.\n",
            "Id. at 45. Compare Id. at 49.\n",
            "Martha Jackman and Bruce Porter, “Social and Economic Rights”, in Peter Oliver, Patrick (New York: Oxford University Press, 2017) (“Jackman & Porter”) 843.\n",
            "Also R v\n",
            "Smith, 2018 ONCA 12, leave to appeal refused, recons. denied.\n",
            "Quote: \"See R v Morin, [1992] 1 SCR 771.\"\n",
        );
        let doc = CharText::new(text.to_owned());
        let mut r0 = raw(
            1,
            MentionRole::Src,
            Some(1),
            Some(AuthorityType::Case),
            Some("R v Jordan"),
            Some("2016 SCC 27"),
            Some("at para 46"),
        );
        r0.short = Some("Jordan".to_owned()); // test bracket snapping -> "[Jordan]"
        let r1 = raw(
            1,
            MentionRole::Src,
            Some(1),
            None,
            None,
            Some("[2016] 1 SCR 631"),
            None,
        );
        let mut r2 = raw(
            1,
            MentionRole::Src,
            Some(2),
            Some(AuthorityType::Case),
            None,
            Some("2020 SCC 5"),
            None,
        );
        r2.hist.push(RawHist {
            of: Some(1),
            cue: "aff'd".to_owned(),
        });
        let r3 = raw(
            2,
            MentionRole::Src,
            Some(3),
            Some(AuthorityType::Case),
            Some("Roe v. Wade"),
            Some("410 U.S. 113, 153 (1973)"),
            Some("153"),
        );
        let mut r4 = raw(
            3,
            MentionRole::Src,
            Some(4),
            Some(AuthorityType::Leg),
            Some("Criminal Code"),
            Some("RSC 1985, c C-46"),
            Some("s 718"),
        );
        r4.short = Some("(\"the Code\")".to_owned());
        let r5 = raw(
            3,
            MentionRole::Ref,
            Some(4),
            None,
            None,
            None,
            Some("§ 546(e)"),
        );
        let r6 = raw(
            4,
            MentionRole::Ref,
            Some(3),
            None,
            None,
            Some("Id."),
            Some("at 45"),
        );
        let r7 = raw(
            4,
            MentionRole::Ref,
            Some(3),
            None,
            None,
            Some("Id."),
            Some("at 49"),
        );
        // The publication starts one line after the supplied line number.
        let mut r8 = raw(
            4,
            MentionRole::Src,
            Some(5),
            Some(AuthorityType::Sec),
            Some("Social and Economic Rights"),
            Some("in Peter Oliver, Patrick (New York: Oxford University Press, 2017)"),
            None,
        );
        r8.short = Some("Jackman & Porter".to_owned());
        let mut r9 = raw(
            6,
            MentionRole::Src,
            Some(6),
            Some(AuthorityType::Case),
            Some("R v Smith"),
            Some("2018 ONCA 12"),
            None,
        );
        r9.hist.push(RawHist {
            of: None,
            cue: "leave to appeal refused".to_owned(),
        });
        r9.hist.push(RawHist {
            of: None,
            cue: "recons. denied".to_owned(),
        });
        let mut r10 = raw(
            8,
            MentionRole::Src,
            Some(7),
            Some(AuthorityType::Case),
            Some("R v Morin"),
            Some("[1992] 1 SCR 771"),
            None,
        );
        r10.quoted = true;

        let res = place_mentions(
            "doc1",
            "deadbeef",
            Some("claude:opus".into()),
            &doc,
            &[r0, r1, r2, r3, r4, r5, r6, r7, r8, r9, r10],
        );
        assert!(res.failed.is_empty(), "unexpected failed: {:?}", res.failed);
        let gold = res.gold;
        assert_eq!(gold.mentions.len(), 11);
        assert_eq!(gold.mentions[0].short.as_ref().unwrap().text, "[Jordan]");
        assert_eq!(gold.mentions[2].hist[0].cue.text, "aff’d");
        let jackman_cite = gold.mentions[8].cite.as_ref().unwrap();
        assert!(jackman_cite.text.starts_with("in Peter Oliver, Patrick"));
        assert!(jackman_cite.text.ends_with("2017)"));
        assert_eq!(gold.mentions[9].hist.len(), 2);
        assert!(gold.mentions[10].quoted);
    }

    #[test]
    fn separate_definitions_from_references_in_initial_and_repair_passes() {
        let doc = CharText::new(
            "judgment of 26 June 2014 (\"2014 Judgment\"). In the 2014 Judgment,".into(),
        );
        let mut source = raw(
            1,
            MentionRole::Src,
            Some(1),
            Some(AuthorityType::Case),
            Some("judgment of 26 June 2014"),
            None,
            None,
        );
        source.short = Some("(\"2014 Judgment\")".into());
        let reference = raw(
            1,
            MentionRole::Ref,
            Some(1),
            None,
            Some("2014 Judgment"),
            None,
            None,
        );
        let rows = [source, reference];
        let result = place_mentions("d", "", None, &doc, &rows);
        assert!(result.failed.is_empty());
        assert_eq!(
            result.gold.mentions[1].name.as_ref().unwrap().start,
            doc.text.rfind("2014 Judgment").unwrap()
        );
        let base = place_mentions("d", "", None, &doc, &rows[..1]);
        let (merged, added, failed) = merge_extra_mentions(&base.gold, &doc, &rows[1..]);
        assert!(failed.is_empty());
        assert_eq!(added, 1);
        assert_eq!(merged, result.gold);

        let doc = CharText::new(
            "Irwin Toy Ltd, [1989] 1 SCR 927 [Irwin Toy], at 1003-04\nIrwin Toy, at 1003-04".into(),
        );
        let mut source = raw(
            1,
            MentionRole::Src,
            Some(1),
            Some(AuthorityType::Case),
            Some("Irwin Toy Ltd"),
            Some("[1989] 1 SCR 927"),
            Some("at 1003-04"),
        );
        source.short = Some("Irwin Toy".into());
        let reference = raw(
            2,
            MentionRole::Ref,
            Some(1),
            None,
            Some("Irwin Toy"),
            None,
            Some("at 1003-04"),
        );
        let result = place_mentions("d", "", None, &doc, &[source, reference]);
        assert!(result.failed.is_empty());
        let short = result.gold.mentions[0].short.as_ref().unwrap();
        assert_eq!(short.text, "[Irwin Toy]");
        assert_eq!(short.start, doc.text.find("[Irwin Toy]").unwrap());
        assert_eq!(
            result.gold.mentions[1].name.as_ref().unwrap().start,
            doc.text.rfind("Irwin Toy").unwrap()
        );
    }

    #[test]
    fn repeated_titles_and_pinpoints_stay_in_their_own_phrases() {
        for (text, name, pin, phrase) in [
            ("The Act sets out s 298U of the Act.", "Act", "s 298U", "s 298U of the Act"),
            ("Section 11(d) of the Charter. Section 11(d) protects", "Charter", "Section 11(d)", "Section 11(d) of the Charter"),
            ("Rule 3 of the Act. Rule 4 of the Act.", "Act", "Rule 4", "Rule 4 of the Act"),
            ("First treaty, Article 27; Second treaty, Article 27", "Second treaty", "Article 27", "Second treaty, Article 27"),
            ("Rules 39 and 40 of the Rules.", "Rules", "Rules 39 and 40", "Rules 39 and 40 of the Rules"),
        ] {
            let doc = CharText::new(text.into());
            let item = raw(1, MentionRole::Ref, Some(1), None, Some(name), None, Some(pin));
            let r = place_mentions("p", "", None, &doc, &[item]);
            assert!(r.failed.is_empty(), "{text}: {:?}", r.failed);
            let (lo, hi) = r.gold.mentions[0].primary_envelope();
            assert_eq!(doc.slice(lo, hi), Some(phrase), "{text}");
        }
    }

    #[test]
    fn a_pin_stays_with_its_own_numbered_footnote() {
        let doc = CharText::new("62 Defence Act 1990 (New Zealand) s 5(a).\n\n63 Defence Act 1990 (New Zealand) s 5(b).".into());
        let row = raw(1, MentionRole::Src, Some(1), Some(AuthorityType::Leg), Some("Defence Act 1990"), None, Some("s 5(a)"));
        let r = place_mentions("p", "", None, &doc, &[row]);
        assert!(r.failed.is_empty());
        assert_eq!(r.gold.mentions[0].name.as_ref().unwrap().start, 3);
    }

    #[test]
    fn repeated_reporters_bind_to_their_own_names_and_definitions() {
        let doc = CharText::new("In 2022 (UNa, 2022) and (UNb, 2022).".into());
        let rows = ["UNa","UNb"].map(|n| raw(1, MentionRole::Src, None, None, Some(n), Some("2022"), None));
        let r = place_mentions("p", "", None, &doc, &rows);
        assert!(r.failed.is_empty());
        for m in r.gold.mentions {
            assert_eq!(m.name.unwrap().end + 2, m.cite.unwrap().start);
        }
        let doc = CharText::new("HK Danmark (C-335/11, 'the judgment in HK Danmark', EU:C:2013:222)".into());
        let mut row = raw(1, MentionRole::Src, None, None, Some("HK Danmark"), Some("C-335/11, 'the judgment in HK Danmark', EU:C:2013:222"), None);
        row.short = Some("'the judgment in HK Danmark'".into());
        let r = place_mentions("p", "", None, &doc, &[row]);
        assert!(r.failed.is_empty());
        assert_eq!(r.gold.mentions[0].name.as_ref().unwrap().start, 0);
    }

    #[test]
    fn pages_are_located_as_numbers_in_their_citation_context() {
        for (text, cite, pin) in [
            (
                "543 F.3d 1, 5 (1st Cir. 2008)",
                "543 F.3d 1, 5 (1st Cir. 2008)",
                "5",
            ),
            ("719 F.2d 1, 2 (1983)", "719 F.2d 1, 2 (1983)", "2"),
            (
                "20 H.K.L.J. 279, 279 (1990)",
                "20 H.K.L.J. 279, 279 (1990)",
                "279",
            ),
            ("(London 1967), 7.", "(London 1967)", "7"),
            ("Campbell (n 115) 1", "n 115", "1"),
            ("1950 U.S. 1, 5 (1955)", "1950 U.S. 1, 5 (1955)", "5"),
        ] {
            let doc = CharText::new(text.into());
            let row = raw(1, MentionRole::Src, None, None, None, Some(cite), Some(pin));
            let result = place_mentions("p", "", None, &doc, &[row]);
            assert!(result.failed.is_empty(), "{text}: {:?}", result.failed);
            let located = result.gold.mentions[0].pin.as_ref().unwrap();
            let expected = text
                .find(&format!(", {pin}"))
                .map_or_else(|| text.rfind(pin).unwrap(), |i| i + 2);
            assert_eq!(located.start, expected, "{text}");
        }
    }

    #[test]
    fn rejects_partial_words_and_numbers_but_allows_shared_footnote_markers() {
        let doc = CharText::new("Hong Kong. Ho cited infra note 186 and infra note 18. Authority.9 In 1982.\nSee also note 9.".into());
        for (q, expected) in [("Ho", "Ho cited"), ("infra note 18", "infra note 18.")] {
            let hits = find_all_in_window(&doc, q, 0, doc.char_len());
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].start, doc.text.find(expected).unwrap());
        }
        let rows = [1, 2].map(|id| raw(1, MentionRole::Ref, Some(id), None, None, Some("9"), None));
        let result = place_mentions("p", "", None, &doc, &rows);
        assert!(result.failed.is_empty());
        assert_eq!(result.gold.mentions.len(), 2);
        assert_eq!(result.gold.mentions[0].cite, result.gold.mentions[1].cite);
    }

    #[test]
    fn refuses_ambiguous_or_absent_values() {
        for (text, cite, pin) in [
            ("543 F.3d 1", "543 F.3d 1", "5"),
            (
                "Only the real name, 2016 SCC 27, 4",
                "Only the invented name, 2016 SCC 27, 4",
                "4",
            ),
            ("5 F.3d 5", "5 F.3d 5", "5"),
            (
                "410 U.S. 113, 153 (1973)",
                "410 U.S. 113, 154 (1973)",
                "154",
            ),
        ] {
            let doc = CharText::new(text.into());
            let row = raw(1, MentionRole::Src, None, None, None, Some(cite), Some(pin));
            let result = place_mentions("p", "", None, &doc, &[row]);
            assert_eq!(result.failed.len(), 1, "{text}");
            assert!(result.gold.mentions.is_empty());
        }
    }

    #[test]
    fn earlier_wrapped_occurrence_is_not_lost_to_a_later_literal_match() {
        let doc = CharText::new(
            "Section 304 Part\n\nII. However before any charge under Section 304 Part II".into(),
        );
        let rows = [1, 2].map(|line| {
            raw(
                line,
                MentionRole::Ref,
                Some(4),
                None,
                None,
                None,
                Some("Section 304 Part II"),
            )
        });
        let result = place_mentions("d", "", None, &doc, &rows);
        assert!(result.failed.is_empty());
        let mentions = result.gold.mentions;
        assert_eq!(
            mentions[0].pin.as_ref().unwrap().text,
            "Section 304 Part\n\nII"
        );
        assert_eq!(
            mentions[1].pin.as_ref().unwrap().text,
            "Section 304 Part II"
        );
    }

    #[test]
    fn layout_differences_preserve_all_source_punctuation() {
        for (source, query) in [
            (
                "100 F.4th 312 , 315 n.1 (1st Cir. 2024)",
                "100 F.4th 312, 315 n.1 (1st Cir. 2024)",
            ),
            ("\u{a7} 1158\n(b)(3)(A)", "\u{a7} 1158(b)(3)(A)"),
        ] {
            let doc = CharText::new(format!("\u{c9} {source}."));
            assert_eq!(
                find_all_in_window(&doc, query, 0, doc.char_len()),
                [TextSpan {
                    start: 2,
                    end: 2 + source.chars().count(),
                    text: source.to_owned()
                }]
            );
        }
    }

    #[test]
    fn partial_placement_keeps_valid_rows_and_isolates_only_bad_ones() {
        let doc = CharText::new(
            "Under s 7 of the Canadian Charter of Rights and Freedoms, Id. at 4 applies.\n"
                .to_owned(),
        );
        let good = raw(
            1,
            MentionRole::Src,
            Some(1),
            Some(AuthorityType::Leg),
            Some("Canadian Charter of Rights and Freedoms"),
            None,
            Some("s 7"),
        );
        let bad = raw(
            1,
            MentionRole::Ref,
            Some(99),
            None,
            Some("Totally Missing Case"),
            Some("999 F.9th 999"),
            None,
        );
        let mut bad_hist = raw(
            1,
            MentionRole::Src,
            Some(2),
            Some(AuthorityType::Case),
            Some("Canadian Charter"),
            None,
            None,
        );
        bad_hist.hist.push(RawHist {
            of: Some(99),
            cue: "Id.".to_owned(),
        });

        let res = place_mentions("d", "00", None, &doc, &[good, bad, bad_hist]);
        assert_eq!(res.gold.mentions.len(), 1);
        assert_eq!(res.failed.len(), 2);

        // Surgical merge recovers the missed `Id.`
        let extra = raw(
            1,
            MentionRole::Ref,
            Some(1),
            None,
            None,
            Some("Id."),
            Some("at 4"),
        );
        let (merged, added, extra_failed) = merge_extra_mentions(&res.gold, &doc, &[extra]);
        assert_eq!(added, 1);
        assert!(extra_failed.is_empty());
        assert_eq!(merged.mentions.len(), 2);
    }

    #[test]
    fn schema_is_valid_json_and_virtual_wrap_works() {
        let parsed: serde_json::Value = serde_json::from_str(EXTRACTION_SCHEMA).unwrap();
        assert_eq!(parsed["required"], serde_json::json!(["mentions"]));

        let filler_a = "word ".repeat(96);
        let filler_b = "text ".repeat(110);
        let single_line = format!(
            "{filler_a}See R v Jordan, 2016 SCC 27 at para 46. {filler_b}Compare Id. at 12."
        );
        let doc = CharText::new(single_line.clone());
        let lines = numbered_lines(&doc);
        let jordan_off = single_line.find("R v Jordan").unwrap();
        let jordan_line = lines
            .iter()
            .find(|l| jordan_off >= l.start && jordan_off <= l.end)
            .unwrap()
            .num;
        let id_off = single_line.find("Id.").unwrap();
        let id_line = lines
            .iter()
            .find(|l| id_off >= l.start && id_off <= l.end)
            .unwrap()
            .num;

        let res = place_mentions(
            "wrap",
            "aa",
            None,
            &doc,
            &[
                raw(
                    jordan_line,
                    MentionRole::Src,
                    Some(1),
                    Some(AuthorityType::Case),
                    Some("R v Jordan"),
                    Some("2016 SCC 27"),
                    Some("at para 46"),
                ),
                raw(
                    id_line,
                    MentionRole::Ref,
                    Some(1),
                    None,
                    None,
                    Some("Id."),
                    Some("at 12"),
                ),
            ],
        );
        assert!(res.failed.is_empty());
        assert_eq!(
            res.gold.mentions[0].name.as_ref().unwrap().start,
            jordan_off
        );
        assert_eq!(res.gold.mentions[1].cite.as_ref().unwrap().start, id_off);
    }
}
