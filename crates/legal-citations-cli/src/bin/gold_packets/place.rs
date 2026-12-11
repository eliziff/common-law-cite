use super::corpus::overlap_len;
use super::types::{AuthorityType, CharText, DocGold, HistoryLink, Mention, MentionRole, TextSpan};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

const MAX_DISPLAY_LINE_CHARS: usize = 500;
const MIN_VIRTUAL_SPLIT_OFFSET: usize = 250;

/// Shared JSON Schema enforced via constrained decoding by both `claude` (`--json-schema`) and `codex` (`--output-schema`).
pub(crate) const EXTRACTION_SCHEMA: &str = r#"{"type":"object","properties":{"mentions":{"type":"array","items":{"type":"object","properties":{"line":{"type":"integer"},"role":{"type":"string","enum":["src","ref","toa"]},"auth":{"type":["integer","null"]},"type":{"type":["string","null"],"enum":["case","leg","sec","rec",null]},"name":{"type":["string","null"]},"cite":{"type":["string","null"]},"pin":{"type":["string","null"]},"short":{"type":["string","null"]},"hist":{"type":"array","items":{"type":"object","properties":{"of":{"type":["integer","null"]},"cue":{"type":"string"}},"required":["of","cue"],"additionalProperties":false}},"quoted":{"type":"boolean"}},"required":["line","role","auth","type","name","cite","pin","short","hist","quoted"],"additionalProperties":false}}},"required":["mentions"],"additionalProperties":false}"#;

#[derive(Clone, Copy, Debug)]
pub(crate) struct LineSpan {
    pub(crate) num: usize,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RawHist {
    #[serde(default)]
    pub(crate) of: Option<usize>,
    pub(crate) cue: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RawMention {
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

fn push_wrapped_segments(doc: &CharText, raw_start: usize, raw_end: usize, out: &mut Vec<LineSpan>) {
    let raw_len = raw_end.saturating_sub(raw_start);
    if raw_len <= MAX_DISPLAY_LINE_CHARS {
        out.push(LineSpan {
            num: out.len() + 1,
            start: raw_start,
            end: raw_end,
        });
        return;
    }

    let Some(slice) = doc.slice(raw_start, raw_end) else {
        return;
    };
    let chars: Vec<char> = slice.chars().collect();
    let n = chars.len();
    let mut pos = 0usize;

    while pos < n {
        while pos < n && chars[pos].is_whitespace() {
            pos += 1;
        }
        if pos >= n {
            break;
        }
        let split = if n - pos <= MAX_DISPLAY_LINE_CHARS {
            n
        } else {
            let max_at = pos + MAX_DISPLAY_LINE_CHARS;
            let min_at = pos + MIN_VIRTUAL_SPLIT_OFFSET;
            let sentence_k = (min_at..=max_at).rev().find(|&k| {
                k < n
                    && k > pos
                    && matches!(chars[k - 1], '.' | '?' | '!' | ';')
                    && chars[k].is_whitespace()
            });
            let ws_k = sentence_k.or_else(|| {
                (min_at..=max_at)
                    .rev()
                    .find(|&k| k < n && chars[k].is_whitespace())
            });
            ws_k.unwrap_or(max_at)
        };
        let mut seg_end = split;
        while seg_end > pos && chars[seg_end - 1].is_whitespace() {
            seg_end -= 1;
        }
        if seg_end > pos {
            out.push(LineSpan {
                num: out.len() + 1,
                start: raw_start + pos,
                end: raw_start + seg_end,
            });
        }
        pos = split;
    }
}

pub(crate) fn numbered_lines(doc: &CharText) -> Vec<LineSpan> {
    let mut out = Vec::new();
    let bytes = doc.text.as_bytes();
    let mut pos = 0usize;
    while pos <= bytes.len() {
        let rel_nl = doc.text[pos..].find('\n');
        let line_end_nl = rel_nl.map_or(bytes.len(), |i| pos + i);
        let mut line_end = line_end_nl;
        if line_end > pos && bytes[line_end - 1] == b'\r' {
            line_end -= 1;
        }
        let slice = &doc.text[pos..line_end];
        if !slice.trim().is_empty() {
            let raw_start = doc.byte_to_char(pos);
            let raw_end = doc.byte_to_char(line_end);
            push_wrapped_segments(doc, raw_start, raw_end, &mut out);
        }
        if rel_nl.is_none() {
            break;
        }
        pos = line_end_nl + 1;
    }
    out
}

pub(crate) fn format_numbered_lines(doc: &CharText) -> String {
    let lines = numbered_lines(doc);
    let mut out = String::new();
    for (idx, ls) in lines.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if let Some(s) = doc.slice(ls.start, ls.end) {
            let _ = write!(&mut out, "{} | {s}", ls.num);
        }
    }
    out
}

fn clean_opt(opt: &Option<String>) -> Option<String> {
    opt.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn normalize_raw(raw: &RawMention) -> RawMention {
    RawMention {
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

fn normalize_query(q: &str) -> Vec<char> {
    let mut out = Vec::new();
    for ch in q.trim().chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && out.last().copied() != Some(' ') {
                out.push(' ');
            }
        } else {
            out.push(fold_char(ch));
        }
    }
    if out.last().copied() == Some(' ') {
        out.pop();
    }
    out
}

#[derive(Clone, Debug)]
struct WordToken {
    norm: String,
    start: usize,
    end: usize,
}

fn alnum_tokens(s: &str, base_char_offset: usize) -> Vec<WordToken> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut cur_start = 0usize;

    for (rel_idx, ch) in s.chars().enumerate() {
        if ch.is_alphanumeric() {
            if cur.is_empty() {
                cur_start = base_char_offset + rel_idx;
            }
            for lc in fold_char(ch).to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            tokens.push(WordToken {
                norm: std::mem::take(&mut cur),
                start: cur_start,
                end: base_char_offset + rel_idx,
            });
        }
    }
    if !cur.is_empty() {
        let len = s.chars().count();
        tokens.push(WordToken {
            norm: cur,
            start: cur_start,
            end: base_char_offset + len,
        });
    }
    tokens
}

fn char_bigrams(s: &str) -> HashMap<(char, char), usize> {
    let folded: Vec<char> = s
        .chars()
        .map(|c| {
            if c.is_whitespace() {
                ' '
            } else {
                fold_char(c).to_ascii_lowercase()
            }
        })
        .collect();
    let mut map: HashMap<(char, char), usize> = HashMap::new();
    for pair in folded.windows(2) {
        *map.entry((pair[0], pair[1])).or_default() += 1;
    }
    map
}

fn bigram_dice(a: &str, b: &str) -> f64 {
    let ma = char_bigrams(a);
    let mb = char_bigrams(b);
    let na: usize = ma.values().sum();
    let nb: usize = mb.values().sum();
    if na == 0 || nb == 0 {
        return 0.0;
    }
    let overlap: usize = ma
        .iter()
        .map(|(k, &ca)| ca.min(*mb.get(k).unwrap_or(&0)))
        .sum();
    (2.0 * overlap as f64) / ((na + nb) as f64)
}

fn word_multiset_stats(q_words: &[String], span_words: &[WordToken]) -> (usize, f64, f64, f64) {
    let mut q_counts: HashMap<&str, usize> = HashMap::new();
    for w in q_words {
        *q_counts.entry(w.as_str()).or_default() += 1;
    }
    let mut s_counts: HashMap<&str, usize> = HashMap::new();
    for w in span_words {
        *s_counts.entry(w.norm.as_str()).or_default() += 1;
    }
    let overlap: usize = q_counts
        .iter()
        .map(|(k, &cq)| cq.min(*s_counts.get(k).unwrap_or(&0)))
        .sum();
    let f1 = if q_words.is_empty() || span_words.is_empty() {
        0.0
    } else {
        (2.0 * overlap as f64) / ((q_words.len() + span_words.len()) as f64)
    };
    let recall = if q_words.is_empty() {
        0.0
    } else {
        (overlap as f64) / (q_words.len() as f64)
    };
    let precision = if span_words.is_empty() {
        0.0
    } else {
        (overlap as f64) / (span_words.len() as f64)
    };
    (overlap, f1, recall, precision)
}

fn fuzzy_find_in_window(
    doc: &CharText,
    query: &str,
    win_start: usize,
    win_end: usize,
) -> Vec<TextSpan> {
    let trimmed = query.trim();
    let q_char_len = trimmed.chars().count();
    if q_char_len < 6 || win_start >= win_end || win_end > doc.char_len() {
        return Vec::new();
    }
    let Some(slice) = doc.slice(win_start, win_end) else {
        return Vec::new();
    };

    let w_tokens = alnum_tokens(slice, win_start);
    let q_tokens: Vec<String> = alnum_tokens(trimmed, 0)
        .into_iter()
        .map(|t| t.norm)
        .collect();

    if q_tokens.len() >= 2 && w_tokens.len() >= 2 {
        let min_len = (q_char_len * 45 / 100).max(4);
        let max_len = (q_char_len * 18 / 10).max(q_char_len + 20);
        let start_targets: Vec<&str> = if q_tokens.len() >= 3 {
            vec![q_tokens[0].as_str(), q_tokens[1].as_str()]
        } else {
            vec![q_tokens[0].as_str()]
        };
        let end_targets: Vec<&str> = if q_tokens.len() >= 3 {
            vec![
                q_tokens[q_tokens.len() - 1].as_str(),
                q_tokens[q_tokens.len() - 2].as_str(),
            ]
        } else {
            vec![q_tokens[q_tokens.len() - 1].as_str()]
        };

        let mut best: Option<(f64, usize, usize)> = None;
        for (i, wt_start) in w_tokens.iter().enumerate() {
            if !start_targets.contains(&wt_start.norm.as_str()) {
                continue;
            }
            for j in i..w_tokens.len() {
                let wt_end = &w_tokens[j];
                let span_len = wt_end.end.saturating_sub(wt_start.start);
                if span_len > max_len {
                    break;
                }
                if span_len < min_len || !end_targets.contains(&wt_end.norm.as_str()) {
                    continue;
                }
                let Some(cand_text) = doc.slice(wt_start.start, wt_end.end) else {
                    continue;
                };
                let (wov, wf1, wrec, wprec) = word_multiset_stats(&q_tokens, &w_tokens[i..=j]);
                let dice = bigram_dice(trimmed, cand_text);
                let combined = 0.6 * wf1 + 0.4 * dice;
                let accepted = (q_tokens.len() >= 4
                    && wov >= 4
                    && dice >= 0.50
                    && (wrec >= 0.78 || wprec >= 0.75))
                    || combined >= 0.75;
                if accepted && best.is_none_or(|(bscore, _, _)| combined > bscore) {
                    best = Some((combined, wt_start.start, wt_end.end));
                }
            }
        }
        if let Some((_, start, end)) = best {
            if let Some(verbatim) = doc.slice(start, end) {
                return vec![TextSpan {
                    start,
                    end,
                    text: verbatim.to_owned(),
                }];
            }
        }
    }

    // Tier 3B: Sliding char-bigram Dice fallback for compact identifiers/typos
    let slice_len = win_end - win_start;
    if slice_len < 4 {
        return Vec::new();
    }
    let step = (q_char_len / 6).max(1);
    let mut best_slide: Option<(f64, usize, usize)> = None;
    let mut off = win_start;
    while off < win_end {
        let cand_end = (off + q_char_len).min(win_end);
        if cand_end - off >= (q_char_len * 7 / 10).max(4) {
            if let Some(cand_text) = doc.slice(off, cand_end) {
                let dice = bigram_dice(trimmed, cand_text);
                if dice >= 0.84 && best_slide.is_none_or(|(b, _, _)| dice > b) {
                    best_slide = Some((dice, off, cand_end));
                }
            }
        }
        if cand_end == win_end {
            break;
        }
        off += step;
    }
    if let Some((_, mut s, mut e)) = best_slide {
        if let Some(raw_slice) = doc.slice(s, e) {
            let trimmed_start = raw_slice.chars().take_while(|c| !c.is_alphanumeric()).count();
            let trimmed_end = raw_slice
                .chars()
                .rev()
                .take_while(|c| !c.is_alphanumeric())
                .count();
            if s + trimmed_start < e.saturating_sub(trimmed_end) {
                s += trimmed_start;
                e -= trimmed_end;
            }
        }
        if let Some(verbatim) = doc.slice(s, e) {
            return vec![TextSpan {
                start: s,
                end: e,
                text: verbatim.to_owned(),
            }];
        }
    }

    Vec::new()
}

pub(crate) fn find_all_in_window(
    doc: &CharText,
    query: &str,
    win_start: usize,
    win_end: usize,
) -> Vec<TextSpan> {
    let trimmed = query.trim();
    if trimmed.is_empty() || win_start >= win_end || win_end > doc.char_len() {
        return Vec::new();
    }
    let byte_start = doc.char_bytes[win_start];
    let byte_end = doc.char_bytes[win_end];
    let slice = &doc.text[byte_start..byte_end];

    // Tier 1: Exact substring match
    let exact: Vec<TextSpan> = slice
        .match_indices(trimmed)
        .map(|(rel_b, m)| {
            let s = doc.byte_to_char(byte_start + rel_b);
            let e = doc.byte_to_char(byte_start + rel_b + m.len());
            TextSpan {
                start: s,
                end: e,
                text: m.to_owned(),
            }
        })
        .collect();
    if !exact.is_empty() {
        return exact;
    }

    // Tier 2: Whitespace-collapsed & typographic quote/dash normalized match
    let nq = normalize_query(trimmed);
    if nq.is_empty() {
        return Vec::new();
    }

    let mut norm_chars: Vec<char> = Vec::with_capacity(win_end - win_start);
    let mut orig_starts: Vec<usize> = Vec::with_capacity(win_end - win_start);
    let mut orig_ends: Vec<usize> = Vec::with_capacity(win_end - win_start);

    for (rel_idx, ch) in slice.chars().enumerate() {
        let abs_idx = win_start + rel_idx;
        if ch.is_whitespace() {
            if norm_chars.is_empty() {
                continue;
            }
            if norm_chars.last().copied() == Some(' ') {
                if let Some(last_end) = orig_ends.last_mut() {
                    *last_end = abs_idx + 1;
                }
            } else {
                norm_chars.push(' ');
                orig_starts.push(abs_idx);
                orig_ends.push(abs_idx + 1);
            }
        } else {
            norm_chars.push(fold_char(ch));
            orig_starts.push(abs_idx);
            orig_ends.push(abs_idx + 1);
        }
    }
    if norm_chars.last().copied() == Some(' ') {
        norm_chars.pop();
        orig_starts.pop();
        orig_ends.pop();
    }

    if norm_chars.len() >= nq.len() {
        let mut out = Vec::new();
        let mut i = 0usize;
        while i + nq.len() <= norm_chars.len() {
            if norm_chars[i..i + nq.len()] == nq[..] {
                let start = orig_starts[i];
                let end = orig_ends[i + nq.len() - 1];
                if let Some(verbatim) = doc.slice(start, end) {
                    out.push(TextSpan {
                        start,
                        end,
                        text: verbatim.to_owned(),
                    });
                }
                i += nq.len();
            } else {
                i += 1;
            }
        }
        if !out.is_empty() {
            return out;
        }
    }

    // Tier 3: LangExtract-style word-anchored + bigram Dice fuzzy alignment
    fuzzy_find_in_window(doc, trimmed, win_start, win_end)
}

fn span_distance(a: &TextSpan, lo: usize, hi: usize) -> usize {
    if a.end <= lo {
        lo - a.end
    } else if a.start >= hi {
        a.start - hi
    } else {
        0
    }
}

fn pick_nearest(candidates: Vec<TextSpan>, target_lo: usize, target_hi: usize) -> Option<TextSpan> {
    candidates
        .into_iter()
        .min_by_key(|c| (span_distance(c, target_lo, target_hi), c.start))
}

fn snap_enclosing_brackets(doc: &CharText, sp: TextSpan) -> TextSpan {
    let trimmed = sp.text.trim();
    let already_wrapped = (trimmed.starts_with('[') && trimmed.ends_with(']'))
        || (trimmed.starts_with('(') && trimmed.ends_with(')'));
    if already_wrapped || sp.start == 0 || sp.end >= doc.char_len() {
        return sp;
    }
    let prev = doc.slice(sp.start - 1, sp.start);
    let next = doc.slice(sp.end, sp.end + 1);
    if matches!((prev, next), (Some("["), Some("]")) | (Some("("), Some(")"))) {
        if let Some(wrapped) = doc.slice(sp.start - 1, sp.end + 1) {
            return TextSpan {
                start: sp.start - 1,
                end: sp.end + 1,
                text: wrapped.to_owned(),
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

fn try_place_with_anchor(
    doc: &CharText,
    raw: &RawMention,
    anchor: &TextSpan,
    kind: AnchorKind,
    win_start: usize,
    win_end: usize,
) -> Result<Mention, String> {
    let name_sp = match (kind, &raw.name) {
        (AnchorKind::Name, _) => Some(anchor.clone()),
        (_, Some(q)) => {
            let lo = anchor.start.saturating_sub(240).max(win_start);
            let hi = (anchor.end + 160).min(win_end);
            pick_nearest(find_all_in_window(doc, q, lo, hi), anchor.start, anchor.end)
        }
        (_, None) => None,
    };
    if let Some(q) = &raw.name {
        if name_sp.is_none() {
            return Err(format!("located anchor {:?} but could not ground name {q:?}", anchor.text));
        }
    }

    let cite_sp = match (kind, &raw.cite) {
        (AnchorKind::Cite, _) => Some(anchor.clone()),
        (_, Some(q)) => {
            let lo = anchor.start.saturating_sub(180).max(win_start);
            let hi = (anchor.end + 240).min(win_end);
            pick_nearest(find_all_in_window(doc, q, lo, hi), anchor.start, anchor.end)
        }
        (_, None) => None,
    };
    if let Some(q) = &raw.cite {
        if cite_sp.is_none() {
            return Err(format!("located anchor {:?} but could not ground cite {q:?}", anchor.text));
        }
    }

    let (mut core_lo, mut core_hi) = (anchor.start, anchor.end);
    if let Some(sp) = &name_sp {
        core_lo = core_lo.min(sp.start);
        core_hi = core_hi.max(sp.end);
    }
    if let Some(sp) = &cite_sp {
        core_lo = core_lo.min(sp.start);
        core_hi = core_hi.max(sp.end);
    }

    let pin_sp = match (kind, &raw.pin) {
        (AnchorKind::Pin, _) => Some(anchor.clone()),
        (_, Some(q)) => {
            let inside = cite_sp.as_ref().and_then(|csp| {
                pick_nearest(
                    find_all_in_window(doc, q, csp.start, csp.end),
                    csp.start,
                    csp.end,
                )
            });
            inside.or_else(|| {
                let lo = core_lo.saturating_sub(140).max(win_start);
                let hi = (core_hi + 180).min(win_end);
                pick_nearest(find_all_in_window(doc, q, lo, hi), core_lo, core_hi)
            })
        }
        (_, None) => None,
    };
    if let Some(q) = &raw.pin {
        if pin_sp.is_none() {
            return Err(format!("located anchor {:?} but could not ground pin {q:?}", anchor.text));
        }
    }

    if let Some(sp) = &pin_sp {
        core_lo = core_lo.min(sp.start);
        core_hi = core_hi.max(sp.end);
    }

    let short_sp = match &raw.short {
        Some(q) => {
            let hi = (core_hi + 280).min(win_end);
            let picked = pick_nearest(find_all_in_window(doc, q, core_hi, hi), core_hi, core_hi)
                .or_else(|| pick_nearest(find_all_in_window(doc, q, core_lo, hi), core_lo, core_hi))
                .ok_or_else(|| format!("located anchor {:?} but could not ground short {q:?}", anchor.text))?;
            Some(snap_enclosing_brackets(doc, picked))
        }
        None => None,
    };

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
        let cue = pick_nearest(cands, core_lo, core_hi).ok_or_else(|| {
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

#[allow(clippy::type_complexity)]
fn place_rows_partial(
    doc: &CharText,
    rows: &[RawMention],
    lines: &[LineSpan],
    base_authorities: Option<&BTreeMap<usize, AuthorityType>>,
    skip_keys: Option<&HashSet<(usize, usize, Option<String>, Option<String>, Option<String>)>>,
) -> (
    BTreeMap<usize, AuthorityType>,
    Vec<Mention>,
    Vec<RawMention>,
    Vec<FailedMention>,
) {
    let max_line = lines.len();
    let line_map: HashMap<usize, LineSpan> = lines.iter().map(|l| (l.num, *l)).collect();
    let mut cursors: HashMap<usize, usize> = lines.iter().map(|l| (l.num, l.start)).collect();
    let mut seen: HashSet<(usize, usize, Option<String>, Option<String>, Option<String>)> =
        skip_keys.cloned().unwrap_or_default();
    let mut authorities = base_authorities.cloned().unwrap_or_default();

    let mut mentions = Vec::with_capacity(rows.len());
    let mut placed_raws = Vec::with_capacity(rows.len());
    let mut failed = Vec::new();

    for raw_orig in rows {
        let raw = normalize_raw(raw_orig);
        let Some(ls) = line_map.get(&raw.line).copied() else {
            failed.push(FailedMention {
                raw,
                reason: format!("line {} out of range (1..={max_line})", raw_orig.line),
            });
            continue;
        };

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
        let wide_start = line_map.get(&win_line_start).map_or(ls.start, |l| l.start);
        let wide_end = line_map.get(&win_line_end).map_or(ls.end, |l| l.end);
        let cur = cursors.get(&raw.line).copied().unwrap_or(ls.start).min(wide_end);

        let mut candidates = find_all_in_window(doc, anchor_q, cur, wide_end);
        if candidates.is_empty() && cur > wide_start {
            candidates = find_all_in_window(doc, anchor_q, wide_start, wide_end);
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

        let mut placed: Option<Mention> = None;
        let mut sibling_err: Option<String> = None;
        let mut already_present = false;
        for cand in candidates {
            match try_place_with_anchor(doc, &raw, &cand, anchor_kind, wide_start, wide_end) {
                Ok(m) => {
                    let env = m.primary_envelope();
                    let key = (
                        env.0,
                        env.1,
                        m.name.as_ref().map(|s| s.text.clone()),
                        m.cite.as_ref().map(|s| s.text.clone()),
                        m.pin.as_ref().map(|s| s.text.clone()),
                    );
                    if seen.contains(&key) {
                        if skip_keys.is_some() {
                            already_present = true;
                            break;
                        }
                        continue;
                    }
                    placed = Some(m);
                    break;
                }
                Err(e) => {
                    if sibling_err.is_none() {
                        sibling_err = Some(e);
                    }
                }
            }
        }

        if already_present {
            continue;
        }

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

        let (core_lo, core_hi) = m.primary_envelope();
        let dup_key = (
            core_lo,
            core_hi,
            m.name.as_ref().map(|s| s.text.clone()),
            m.cite.as_ref().map(|s| s.text.clone()),
            m.pin.as_ref().map(|s| s.text.clone()),
        );
        seen.insert(dup_key);

        if let (Some(a), Some(ty)) = (raw.auth, raw.auth_type) {
            authorities.entry(a).or_insert(ty);
        }

        if skip_keys.is_none() {
            let entry = cursors.entry(raw.line).or_insert(ls.start);
            *entry = (*entry).max(core_hi);
            for next_ln in (raw.line + 1)..=win_line_end {
                if let Some(nls) = line_map.get(&next_ln) {
                    if core_hi > nls.start && core_hi <= nls.end {
                        let next_entry = cursors.entry(next_ln).or_insert(nls.start);
                        *next_entry = (*next_entry).max(core_hi);
                    }
                }
            }
        }

        mentions.push(m);
        placed_raws.push(raw);
    }

    (authorities, mentions, placed_raws, failed)
}

pub(crate) fn place_mentions(
    doc_id: &str,
    sha256: &str,
    model: Option<String>,
    doc: &CharText,
    rows: &[RawMention],
) -> PlacementResult {
    let lines = numbered_lines(doc);
    let (authorities, raw_mentions, raw_sources, mut failed) =
        place_rows_partial(doc, rows, &lines, None, None);
    let mentions = validate_hist_principals(raw_mentions, raw_sources, &HashSet::new(), &mut failed);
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
    let existing_keys: HashSet<(usize, usize, Option<String>, Option<String>, Option<String>)> =
        base.mentions
            .iter()
            .map(|m| {
                let env = m.primary_envelope();
                (
                    env.0,
                    env.1,
                    m.name.as_ref().map(|s| s.text.clone()),
                    m.cite.as_ref().map(|s| s.text.clone()),
                    m.pin.as_ref().map(|s| s.text.clone()),
                )
            })
            .collect();

    let (authorities, cand_mentions, cand_raws, mut failed) = place_rows_partial(
        doc,
        extra,
        &lines,
        Some(&base.authorities),
        Some(&existing_keys),
    );
    let existing_auths: HashSet<usize> = base.mentions.iter().filter_map(|m| m.auth).collect();
    let verified_new =
        validate_hist_principals(cand_mentions, cand_raws, &existing_auths, &mut failed);

    let mut combined = base.mentions.clone();
    let mut added_count = 0usize;
    for cand in verified_new {
        let env = cand.primary_envelope();
        let dup = combined.iter().any(|ex| {
            let ex_env = ex.primary_envelope();
            overlap_len(env.0, env.1, ex_env.0, ex_env.1) > 0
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
    fn places_all_features_including_fuzzy_repair_and_bracket_snap() {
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
        let mut r0 = raw(1, MentionRole::Src, Some(1), Some(AuthorityType::Case), Some("R v Jordan"), Some("2016 SCC 27"), Some("at para 46"));
        r0.short = Some("Jordan".to_owned()); // test bracket snapping -> "[Jordan]"
        let r1 = raw(1, MentionRole::Src, Some(1), None, None, Some("[2016] 1 SCR 631"), None);
        let mut r2 = raw(1, MentionRole::Src, Some(2), Some(AuthorityType::Case), None, Some("2020 SCC 5"), None);
        r2.hist.push(RawHist { of: Some(1), cue: "aff'd".to_owned() });
        let r3 = raw(2, MentionRole::Src, Some(3), Some(AuthorityType::Case), Some("Roe v. Wade"), Some("410 U.S. 113, 153 (1973)"), Some("153"));
        let mut r4 = raw(3, MentionRole::Src, Some(4), Some(AuthorityType::Leg), Some("Criminal Code"), Some("RSC 1985, c C-46"), Some("s 718"));
        r4.short = Some("(\"the Code\")".to_owned());
        let r5 = raw(3, MentionRole::Ref, Some(4), None, None, None, Some("§ 546(e)"));
        let r6 = raw(4, MentionRole::Ref, Some(3), None, None, Some("Id."), Some("at 45"));
        let r7 = raw(4, MentionRole::Ref, Some(3), None, None, Some("Id."), Some("at 49"));
        // Real broken-PDF line where Opus supplied fuller publication text on line 5 (test off-by-1 window line=4 too!)
        let mut r8 = raw(
            4,
            MentionRole::Src,
            Some(5),
            Some(AuthorityType::Sec),
            Some("Social and Economic Rights"),
            Some("in Peter Oliver, Patrick Maklem & Nathalie Des Rosiers, eds, The Oxford Handbook of the Canadian Constitution (New York: Oxford University Press, 2017) 843"),
            None,
        );
        r8.short = Some("Jackman & Porter".to_owned());
        let mut r9 = raw(6, MentionRole::Src, Some(6), Some(AuthorityType::Case), Some("R v Smith"), Some("2018 ONCA 12"), None);
        r9.hist.push(RawHist { of: None, cue: "leave to appeal refused".to_owned() });
        r9.hist.push(RawHist { of: None, cue: "recons. denied".to_owned() });
        let mut r10 = raw(8, MentionRole::Src, Some(7), Some(AuthorityType::Case), Some("R v Morin"), Some("[1992] 1 SCR 771"), None);
        r10.quoted = true;

        let res = place_mentions("doc1", "deadbeef", Some("claude:opus".into()), &doc, &[r0, r1, r2, r3, r4, r5, r6, r7, r8, r9, r10]);
        assert!(res.failed.is_empty(), "unexpected failed: {:?}", res.failed);
        let gold = res.gold;
        assert_eq!(gold.mentions.len(), 11);
        assert_eq!(gold.mentions[0].short.as_ref().unwrap().text, "[Jordan]");
        assert_eq!(gold.mentions[2].hist[0].cue.text, "aff’d");
        let jackman_cite = gold.mentions[8].cite.as_ref().unwrap();
        assert!(jackman_cite.text.starts_with("in Peter Oliver, Patrick"));
        assert!(jackman_cite.text.ends_with("843"));
        assert_eq!(gold.mentions[9].hist.len(), 2);
        assert!(gold.mentions[10].quoted);
    }

    #[test]
    fn partial_placement_keeps_valid_rows_and_isolates_only_bad_ones() {
        let doc = CharText::new(
            "Under s 7 of the Canadian Charter of Rights and Freedoms, Id. at 4 applies.\n".to_owned(),
        );
        let good = raw(1, MentionRole::Src, Some(1), Some(AuthorityType::Leg), Some("Canadian Charter of Rights and Freedoms"), None, Some("s 7"));
        let bad = raw(1, MentionRole::Ref, Some(99), None, Some("Totally Missing Case"), Some("999 F.9th 999"), None);
        let mut bad_hist = raw(1, MentionRole::Src, Some(2), Some(AuthorityType::Case), Some("Canadian Charter"), None, None);
        bad_hist.hist.push(RawHist { of: Some(99), cue: "Id.".to_owned() });

        let res = place_mentions("d", "00", None, &doc, &[good, bad, bad_hist]);
        assert_eq!(res.gold.mentions.len(), 1);
        assert_eq!(res.failed.len(), 2);

        // Surgical merge recovers the missed `Id.`
        let extra = raw(1, MentionRole::Ref, Some(1), None, None, Some("Id."), Some("at 4"));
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
        let jordan_line = lines.iter().find(|l| jordan_off >= l.start && jordan_off <= l.end).unwrap().num;
        let id_off = single_line.find("Id.").unwrap();
        let id_line = lines.iter().find(|l| id_off >= l.start && id_off <= l.end).unwrap().num;

        let res = place_mentions(
            "wrap",
            "aa",
            None,
            &doc,
            &[
                raw(jordan_line, MentionRole::Src, Some(1), Some(AuthorityType::Case), Some("R v Jordan"), Some("2016 SCC 27"), Some("at para 46")),
                raw(id_line, MentionRole::Ref, Some(1), None, None, Some("Id."), Some("at 12")),
            ],
        );
        assert!(res.failed.is_empty());
        assert_eq!(res.gold.mentions[0].name.as_ref().unwrap().start, jordan_off);
        assert_eq!(res.gold.mentions[1].cite.as_ref().unwrap().start, id_off);
    }
}
