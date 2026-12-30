//! Zero-`unsafe` reader and sub-millisecond query engine over `.cites` citator indexes.

use crate::format::{
    decode_authority, decode_form, decode_pin_kind, format_date_yyyymmdd, is_negative_signal,
    parse_date_yyyymmdd, read_doc, read_header, read_key, read_mention, read_pin, read_u32_at,
    DocRec, Header, KeyRec, MentionRec, PinRec, SectionOffsets, DOC_REC_SIZE, FLAG_RESOLVED,
    KEY_REC_SIZE, MENTION_ALIAS_BACKED, MENTION_AMBIGUOUS, MENTION_IN_QUOTE, MENTION_REC_SIZE,
    PIN_HAS_SUBLOCATOR, PIN_INHERITED, PIN_IS_RANGE, PIN_NUM_NONE, PIN_REC_SIZE,
};
use crate::CitatorError;
use common_law_cite::key::key_for_text;
use common_law_cite::{Authority, Form, PinpointKind, SignalKind};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Read-only citator index loaded from a `.cites` file.
pub struct Citator {
    data: Vec<u8>,
    header: Header,
    off: SectionOffsets,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SignalFilter {
    #[default]
    All,
    Negative,
    Positive,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    #[default]
    DateDesc,
    DateAsc,
    OccurrencesDesc,
    CourtLevelDesc,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteUpQuery {
    /// Expand to all corpus-discovered parallel citations for the queried authority (default: `true`).
    #[serde(default = "default_true")]
    pub include_parallels: bool,
    /// Include resolved non-full references (`ibid.`, `supra`, short forms; default: `true`).
    #[serde(default = "default_true")]
    pub include_resolved: bool,
    /// Exclude citations appearing inside quotation marks (default: `false`).
    #[serde(default)]
    pub exclude_quotes: bool,
    /// Filter to citing documents from this court code (case-insensitive exact match).
    #[serde(default)]
    pub court: Option<String>,
    /// Minimum court level rank (`1` tribunal .. `5` apex).
    #[serde(default)]
    pub min_court_level: Option<u8>,
    /// Filter citing documents on or after this ISO date (`YYYY`, `YYYY-MM`, or `YYYY-MM-DD`).
    #[serde(default)]
    pub date_from: Option<String>,
    /// Filter citing documents on or before this ISO date.
    #[serde(default)]
    pub date_to: Option<String>,
    /// Filter mentions by treatment signal class.
    #[serde(default)]
    pub signal: SignalFilter,
    /// Filter mentions carrying a pinpoint matching this locator or leading number (e.g. `"46"`, `"718.2"`).
    #[serde(default)]
    pub pinpoint: Option<String>,
    /// Optional pinpoint kind restriction (`Paragraph`, `Section`, `Page`, ...).
    #[serde(default)]
    pub pinpoint_kind: Option<PinpointKind>,
    #[serde(default)]
    pub sort: SortOrder,
    /// Maximum citing documents to return (`0` = all; default: `50`).
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub offset: usize,
}

fn default_true() -> bool { true }
fn default_limit() -> usize { 50 }

impl Default for NoteUpQuery {
    fn default() -> Self {
        Self {
            include_parallels: true,
            include_resolved: true,
            exclude_quotes: false,
            court: None,
            min_court_level: None,
            date_from: None,
            date_to: None,
            signal: SignalFilter::All,
            pinpoint: None,
            pinpoint_kind: None,
            sort: SortOrder::DateDesc,
            limit: 50,
            offset: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinpointHit {
    pub kind: PinpointKind,
    pub locator: String,
    pub first_num: Option<u32>,
    pub is_range: bool,
    pub has_sublocator: bool,
    pub inherited: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteUpMention {
    pub key: String,
    pub byte_start: u32,
    pub byte_end: u32,
    pub form: Form,
    pub signal: SignalKind,
    pub history_signal: SignalKind,
    pub in_quote: bool,
    pub ambiguous: bool,
    pub alias_backed: bool,
    pub pinpoints: Vec<PinpointHit>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteUpDoc {
    pub doc_id: String,
    pub citation: Option<String>,
    pub title: Option<String>,
    pub court: Option<String>,
    pub court_level: Option<u8>,
    pub date: Option<String>,
    pub occurrences: usize,
    pub negative_mentions: usize,
    pub mentions: Vec<NoteUpMention>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteUpResult {
    pub query: String,
    pub resolved_key: Option<String>,
    pub keys_searched: Vec<String>,
    pub total_docs: usize,
    pub total_mentions: usize,
    pub docs: Vec<NoteUpDoc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthorityMetrics {
    pub key: String,
    pub authority: Authority,
    pub parallel_keys: Vec<String>,
    pub citing_docs: usize,
    pub total_mentions: usize,
    pub full_mentions: usize,
    pub resolved_mentions: usize,
    pub negative_mentions: usize,
    pub history_reversals: usize,
    pub earliest_date: Option<String>,
    pub latest_date: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoCited {
    pub key: String,
    pub authority: Authority,
    pub shared_docs: usize,
    pub citing_docs: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopAuthority {
    pub key: String,
    pub authority: Authority,
    pub citing_docs: u32,
    pub total_mentions: u32,
    pub negative_mentions: u32,
    pub parallel_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CitatorStats {
    pub docs: u32,
    pub keys: u32,
    pub parallel_groups: u32,
    pub mentions: u32,
    pub pins: u32,
    pub resolved_indexed: bool,
    pub bytes_index: u64,
}

impl Citator {
    /// Open and validate a `.cites` index file from disk.
    pub fn open(path: &Path) -> Result<Self, CitatorError> {
        let data = std::fs::read(path)?;
        Self::from_bytes(data)
    }

    /// Load and validate a `.cites` index directly from an owned byte buffer.
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, CitatorError> {
        let (header, off) = read_header(&data).map_err(CitatorError::Format)?;
        Ok(Self { data, header, off })
    }

    #[inline] fn doc_rec(&self, id: u32) -> DocRec { read_doc(&self.data, self.off.docs + id as usize * DOC_REC_SIZE) }
    #[inline] fn key_rec(&self, id: u32) -> KeyRec { read_key(&self.data, self.off.keys + id as usize * KEY_REC_SIZE) }
    #[inline] fn mention_rec(&self, id: u32) -> MentionRec { read_mention(&self.data, self.off.mentions + id as usize * MENTION_REC_SIZE) }
    #[inline] fn pin_rec(&self, id: u32) -> PinRec { read_pin(&self.data, self.off.pins + id as usize * PIN_REC_SIZE) }

    #[inline]
    fn str_at(&self, off: u32, len: u16) -> &str {
        if len == 0 { return ""; }
        let start = self.off.strings + off as usize;
        let end = start + len as usize;
        std::str::from_utf8(&self.data[start..end]).unwrap_or("")
    }

    #[inline]
    fn opt_str(&self, off: u32, len: u16) -> Option<String> {
        let s = self.str_at(off, len);
        (!s.is_empty()).then(|| s.to_owned())
    }

    #[inline]
    fn key_str(&self, kid: u32) -> &str {
        let k = self.key_rec(kid);
        self.str_at(k.key_off, k.key_len)
    }

    /// Binary search for an exact canonical key string (`4:...`).
    pub fn find_key_id(&self, key: &str) -> Option<u32> {
        let (mut lo, mut hi) = (0usize, self.header.key_count as usize);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.key_str(mid as u32).cmp(key) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(mid as u32),
            }
        }
        None
    }

    /// Accept either a canonical key (`"4:neutral:2016:scc:27"`) or raw citation text (`"2016 SCC 27"`).
    pub fn resolve_input_key(&self, citation_or_key: &str) -> Option<String> {
        let trimmed = citation_or_key.trim();
        if trimmed.is_empty() { return None; }
        if trimmed.starts_with("4:") {
            return Some(trimmed.to_owned());
        }
        key_for_text(trimmed).ok().filter(|k| !k.is_empty())
    }

    fn equiv_key_ids(&self, kid: u32, include_parallels: bool) -> Vec<u32> {
        if !include_parallels { return vec![kid]; }
        let eid = self.key_rec(kid).equiv_id as usize;
        let start = read_u32_at(&self.data, self.off.equiv_offsets, eid) as usize;
        let end = read_u32_at(&self.data, self.off.equiv_offsets, eid + 1) as usize;
        (start..end).map(|i| read_u32_at(&self.data, self.off.equiv_keys, i)).collect()
    }

    fn decode_pins(&self, m: MentionRec) -> Vec<PinpointHit> {
        let mut out = Vec::with_capacity(m.pins_len as usize);
        for i in 0..m.pins_len as u32 {
            let p = self.pin_rec(m.pins_start + i);
            out.push(PinpointHit {
                kind: decode_pin_kind(p.kind),
                locator: self.str_at(p.loc_off, p.loc_len).to_owned(),
                first_num: (p.first_num != PIN_NUM_NONE).then_some(p.first_num),
                is_range: p.flags & PIN_IS_RANGE != 0,
                has_sublocator: p.flags & PIN_HAS_SUBLOCATOR != 0,
                inherited: p.flags & PIN_INHERITED != 0,
            });
        }
        out
    }

    fn mention_matches_pin(&self, m: MentionRec, target_loc: &str, target_num: Option<u32>, kind_filter: Option<PinpointKind>) -> bool {
        for i in 0..m.pins_len as u32 {
            let p = self.pin_rec(m.pins_start + i);
            if kind_filter.is_some_and(|k| decode_pin_kind(p.kind) != k) { continue; }
            let loc = self.str_at(p.loc_off, p.loc_len);
            if loc.eq_ignore_ascii_case(target_loc) { return true; }
            if let Some(num) = target_num {
                if p.first_num == num { return true; }
                if p.flags & PIN_IS_RANGE != 0 {
                    if let Some((a, b)) = loc.split_once('-') {
                        if let (Ok(lo), Ok(hi)) = (a.parse::<u32>(), b.parse::<u32>()) {
                            if (lo..=hi).contains(&num) { return true; }
                        }
                    }
                }
            }
        }
        false
    }

    fn build_mention(&self, m: MentionRec) -> NoteUpMention {
        NoteUpMention {
            key: self.key_str(m.key_id).to_owned(),
            byte_start: m.byte_start,
            byte_end: m.byte_end,
            form: decode_form(m.form_flags),
            signal: SignalKind::from_u8(m.signal),
            history_signal: SignalKind::from_u8(m.history_signal),
            in_quote: m.form_flags & MENTION_IN_QUOTE != 0,
            ambiguous: m.form_flags & MENTION_AMBIGUOUS != 0,
            alias_backed: m.form_flags & MENTION_ALIAS_BACKED != 0,
            pinpoints: self.decode_pins(m),
        }
    }

    /// Note up an authority (by citation string or canonical `4:...` key), returning citing documents and mentions.
    pub fn noteup(&self, citation_or_key: &str, query: &NoteUpQuery) -> NoteUpResult {
        let resolved_key = self.resolve_input_key(citation_or_key);
        let Some(ref key) = resolved_key else {
            return NoteUpResult {
                query: citation_or_key.to_owned(),
                resolved_key: None,
                keys_searched: Vec::new(),
                total_docs: 0,
                total_mentions: 0,
                docs: Vec::new(),
            };
        };
        let Some(kid) = self.find_key_id(key) else {
            let keys_searched = vec![key.clone()];
            return NoteUpResult {
                query: citation_or_key.to_owned(),
                resolved_key,
                keys_searched,
                total_docs: 0,
                total_mentions: 0,
                docs: Vec::new(),
            };
        };

        let target_kids = self.equiv_key_ids(kid, query.include_parallels);
        let keys_searched: Vec<String> = target_kids.iter().map(|&k| self.key_str(k).to_owned()).collect();
        let court_filter = query.court.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let date_from = query.date_from.as_deref().map_or(0, parse_date_yyyymmdd);
        let date_to = query.date_to.as_deref().map_or(u32::MAX, |s| {
            let d = parse_date_yyyymmdd(s);
            if d == 0 { u32::MAX } else if d % 10_000 == 0 { d + 1231 } else if d % 100 == 0 { d + 31 } else { d }
        });
        let pin_loc = query.pinpoint.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let pin_num = pin_loc.and_then(|s| s.parse::<u32>().ok());

        let mut by_doc: FxHashMap<u32, Vec<MentionRec>> = FxHashMap::default();
        for &tkid in &target_kids {
            let kr = self.key_rec(tkid);
            let pstart = kr.postings_start as usize;
            let pend = pstart + kr.postings_len as usize;
            for p_idx in pstart..pend {
                let m_idx = read_u32_at(&self.data, self.off.postings, p_idx);
                let m = self.mention_rec(m_idx);
                if !query.include_resolved && decode_form(m.form_flags) != Form::Full { continue; }
                if query.exclude_quotes && (m.form_flags & MENTION_IN_QUOTE != 0) { continue; }
                let sig = SignalKind::from_u8(m.signal);
                let hsig = SignalKind::from_u8(m.history_signal);
                let is_neg = is_negative_signal(sig) || is_negative_signal(hsig);
                match query.signal {
                    SignalFilter::All => {}
                    SignalFilter::Negative if !is_neg => continue,
                    SignalFilter::Positive if is_neg || (sig == SignalKind::None && hsig == SignalKind::None) => continue,
                    _ => {}
                }
                if let Some(loc) = pin_loc {
                    if !self.mention_matches_pin(m, loc, pin_num, query.pinpoint_kind) { continue; }
                } else if let Some(pk) = query.pinpoint_kind {
                    let has_kind = (0..m.pins_len as u32).any(|i| decode_pin_kind(self.pin_rec(m.pins_start + i).kind) == pk);
                    if !has_kind { continue; }
                }
                by_doc.entry(m.doc_id).or_default().push(m);
            }
        }

        let mut matched: Vec<(u32, DocRec, Vec<MentionRec>)> = Vec::with_capacity(by_doc.len());
        let mut total_mentions = 0usize;
        for (doc_id, mut mentions) in by_doc {
            let d = self.doc_rec(doc_id);
            if let Some(cf) = court_filter {
                if !self.str_at(d.court_off, d.court_len).eq_ignore_ascii_case(cf) { continue; }
            }
            if let Some(min_lvl) = query.min_court_level {
                if d.court_level < min_lvl { continue; }
            }
            if date_from > 0 && (d.date == 0 || d.date < date_from) { continue; }
            if date_to < u32::MAX && (d.date == 0 || d.date > date_to) { continue; }
            mentions.sort_unstable_by_key(|m| (m.byte_start, m.byte_end));
            total_mentions += mentions.len();
            matched.push((doc_id, d, mentions));
        }

        match query.sort {
            SortOrder::DateDesc => matched.sort_unstable_by(|a, b| (a.1.date == 0).cmp(&(b.1.date == 0)).then_with(|| b.1.date.cmp(&a.1.date)).then_with(|| a.0.cmp(&b.0))),
            SortOrder::DateAsc => matched.sort_unstable_by(|a, b| (a.1.date == 0).cmp(&(b.1.date == 0)).then_with(|| a.1.date.cmp(&b.1.date)).then_with(|| a.0.cmp(&b.0))),
            SortOrder::OccurrencesDesc => matched.sort_unstable_by(|a, b| b.2.len().cmp(&a.2.len()).then_with(|| b.1.court_level.cmp(&a.1.court_level)).then_with(|| b.1.date.cmp(&a.1.date))),
            SortOrder::CourtLevelDesc => matched.sort_unstable_by(|a, b| b.1.court_level.cmp(&a.1.court_level).then_with(|| b.2.len().cmp(&a.2.len())).then_with(|| b.1.date.cmp(&a.1.date))),
        }

        let total_docs = matched.len();
        let start = query.offset.min(total_docs);
        let end = if query.limit == 0 { total_docs } else { (start + query.limit).min(total_docs) };
        let docs = matched[start..end].iter().map(|(_, d, ms)| {
            let neg = ms.iter().filter(|m| is_negative_signal(SignalKind::from_u8(m.signal)) || is_negative_signal(SignalKind::from_u8(m.history_signal))).count();
            NoteUpDoc {
                doc_id: self.str_at(d.ext_id_off, d.ext_id_len).to_owned(),
                citation: self.opt_str(d.citation_off, d.citation_len),
                title: self.opt_str(d.title_off, d.title_len),
                court: self.opt_str(d.court_off, d.court_len),
                court_level: (d.court_level > 0).then_some(d.court_level),
                date: format_date_yyyymmdd(d.date),
                occurrences: ms.len(),
                negative_mentions: neg,
                mentions: ms.iter().map(|&m| self.build_mention(m)).collect(),
            }
        }).collect();

        NoteUpResult { query: citation_or_key.to_owned(), resolved_key, keys_searched, total_docs, total_mentions, docs }
    }

    /// Return all parallel citation keys discovered across the corpus for `citation_or_key`.
    pub fn parallels(&self, citation_or_key: &str) -> Vec<String> {
        let Some(key) = self.resolve_input_key(citation_or_key) else { return Vec::new() };
        let Some(kid) = self.find_key_id(&key) else { return Vec::new() };
        self.equiv_key_ids(kid, true).into_iter().map(|k| self.key_str(k).to_owned()).collect()
    }

    /// Citation metrics and treatment breakdown for an authority.
    pub fn metrics(&self, citation_or_key: &str, include_parallels: bool) -> Option<AuthorityMetrics> {
        let key = self.resolve_input_key(citation_or_key)?;
        let kid = self.find_key_id(&key)?;
        let kr0 = self.key_rec(kid);
        let kids = self.equiv_key_ids(kid, include_parallels);
        let parallel_keys: Vec<String> = kids.iter().map(|&k| self.key_str(k).to_owned()).collect();

        let mut seen_docs = rustc_hash::FxHashSet::default();
        let (mut total, mut full, mut resolved, mut neg, mut reversals) = (0usize, 0usize, 0usize, 0usize, 0usize);
        let (mut earliest, mut latest) = (u32::MAX, 0u32);

        for &tkid in &kids {
            let kr = self.key_rec(tkid);
            let pstart = kr.postings_start as usize;
            let pend = pstart + kr.postings_len as usize;
            for p_idx in pstart..pend {
                let m = self.mention_rec(read_u32_at(&self.data, self.off.postings, p_idx));
                total += 1;
                if decode_form(m.form_flags) == Form::Full { full += 1; } else { resolved += 1; }
                let sig = SignalKind::from_u8(m.signal);
                let hsig = SignalKind::from_u8(m.history_signal);
                if is_negative_signal(sig) || is_negative_signal(hsig) { neg += 1; }
                if matches!(hsig, SignalKind::Reversing | SignalKind::Overruling) { reversals += 1; }
                if seen_docs.insert(m.doc_id) {
                    let date = self.doc_rec(m.doc_id).date;
                    if date > 0 {
                        earliest = earliest.min(date);
                        latest = latest.max(date);
                    }
                }
            }
        }

        Some(AuthorityMetrics {
            key,
            authority: decode_authority(kr0.authority),
            parallel_keys,
            citing_docs: seen_docs.len(),
            total_mentions: total,
            full_mentions: full,
            resolved_mentions: resolved,
            negative_mentions: neg,
            history_reversals: reversals,
            earliest_date: (earliest < u32::MAX).then(|| format_date_yyyymmdd(earliest)).flatten(),
            latest_date: (latest > 0).then(|| format_date_yyyymmdd(latest)).flatten(),
        })
    }

    /// Pick the most canonical representative key in an equivalence group (preferring `neutral` > `reporter` > `canlii` > other, then highest `citing_docs`).
    fn canonical_rep(&self, equiv_id: u32) -> u32 {
        let start = read_u32_at(&self.data, self.off.equiv_offsets, equiv_id as usize) as usize;
        let end = read_u32_at(&self.data, self.off.equiv_offsets, equiv_id as usize + 1) as usize;
        let rank_kind = |k: &str| -> u8 {
            if k.starts_with("4:neutral:") { 4 }
            else if k.starts_with("4:reporter:") { 3 }
            else if k.starts_with("4:canlii:") { 2 }
            else { 1 }
        };
        let mut best = read_u32_at(&self.data, self.off.equiv_keys, start);
        let mut best_score = (self.key_rec(best).citing_docs > 0, rank_kind(self.key_str(best)), self.key_rec(best).citing_docs);
        for i in (start + 1)..end {
            let kid = read_u32_at(&self.data, self.off.equiv_keys, i);
            let kr = self.key_rec(kid);
            let score = (kr.citing_docs > 0, rank_kind(self.key_str(kid)), kr.citing_docs);
            if score > best_score {
                best = kid;
                best_score = score;
            }
        }
        best
    }

    /// Authorities most frequently cited alongside `citation_or_key` in the same documents.
    pub fn co_cited(&self, citation_or_key: &str, authority: Option<Authority>, limit: usize) -> Vec<CoCited> {
        let Some(key) = self.resolve_input_key(citation_or_key) else { return Vec::new() };
        let Some(kid) = self.find_key_id(&key) else { return Vec::new() };
        let kids = self.equiv_key_ids(kid, true);
        let self_equiv = self.key_rec(kid).equiv_id;

        let mut citing_docs = rustc_hash::FxHashSet::default();
        for &tkid in &kids {
            let kr = self.key_rec(tkid);
            for p_idx in kr.postings_start as usize..(kr.postings_start + kr.postings_len) as usize {
                citing_docs.insert(self.mention_rec(read_u32_at(&self.data, self.off.postings, p_idx)).doc_id);
            }
        }

        let mut counts: FxHashMap<u32, usize> = FxHashMap::default();
        let mut seen_in_doc = rustc_hash::FxHashSet::default();
        for doc_id in citing_docs {
            seen_in_doc.clear();
            let d = self.doc_rec(doc_id);
            for m_idx in d.mentions_start..(d.mentions_start + d.mentions_len) {
                let m = self.mention_rec(m_idx);
                let kr = self.key_rec(m.key_id);
                if kr.equiv_id == self_equiv { continue; }
                if authority.is_some_and(|a| decode_authority(kr.authority) != a) { continue; }
                if seen_in_doc.insert(kr.equiv_id) {
                    *counts.entry(kr.equiv_id).or_default() += 1;
                }
            }
        }

        let mut ranked: Vec<(u32, usize)> = counts.into_iter().collect();
        ranked.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(limit.max(1));
        ranked.into_iter().map(|(eid, shared_docs)| {
            let rkid = self.canonical_rep(eid);
            let kr = self.key_rec(rkid);
            CoCited {
                key: self.key_str(rkid).to_owned(),
                authority: decode_authority(kr.authority),
                shared_docs,
                citing_docs: kr.citing_docs,
            }
        }).collect()
    }

    /// Most-cited authorities in the index (optionally filtered by [`Authority`]).
    pub fn top_authorities(&self, authority: Option<Authority>, limit: usize) -> Vec<TopAuthority> {
        let mut ranked: Vec<(u32, u32, u32)> = Vec::new();
        for kid in 0..self.header.key_count {
            let kr = self.key_rec(kid);
            if kr.citing_docs == 0 { continue; }
            if authority.is_some_and(|a| decode_authority(kr.authority) != a) { continue; }
            ranked.push((kid, kr.citing_docs, kr.postings_len));
        }
        ranked.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(limit.max(1));
        ranked.into_iter().map(|(kid, citing_docs, total_mentions)| {
            let kr = self.key_rec(kid);
            let eid = kr.equiv_id as usize;
            let pcount = (read_u32_at(&self.data, self.off.equiv_offsets, eid + 1) - read_u32_at(&self.data, self.off.equiv_offsets, eid)) as usize;
            TopAuthority {
                key: self.key_str(kid).to_owned(),
                authority: decode_authority(kr.authority),
                citing_docs,
                total_mentions,
                negative_mentions: kr.neg_mentions,
                parallel_count: pcount,
            }
        }).collect()
    }

    /// Forward lookup: all mentions cited by document `external_id`.
    pub fn doc_citations(&self, external_id: &str) -> Option<Vec<NoteUpMention>> {
        for did in 0..self.header.doc_count {
            let d = self.doc_rec(did);
            if self.str_at(d.ext_id_off, d.ext_id_len) == external_id {
                let mentions = (d.mentions_start..(d.mentions_start + d.mentions_len))
                    .map(|m_idx| self.build_mention(self.mention_rec(m_idx)))
                    .collect();
                return Some(mentions);
            }
        }
        None
    }

    /// Own canonical keys registered for document `external_id`.
    pub fn doc_own_keys(&self, external_id: &str) -> Option<Vec<String>> {
        for did in 0..self.header.doc_count {
            let d = self.doc_rec(did);
            if self.str_at(d.ext_id_off, d.ext_id_len) == external_id {
                let keys = (d.own_keys_start as usize..(d.own_keys_start as usize + d.own_keys_len as usize))
                    .map(|i| self.key_str(read_u32_at(&self.data, self.off.own_keys, i)).to_owned())
                    .collect();
                return Some(keys);
            }
        }
        None
    }

    /// Index-wide counts and storage summary.
    pub fn stats(&self) -> CitatorStats {
        let mut parallel_groups = 0u32;
        for eid in 0..self.header.equiv_count as usize {
            let a = read_u32_at(&self.data, self.off.equiv_offsets, eid);
            let b = read_u32_at(&self.data, self.off.equiv_offsets, eid + 1);
            if b - a > 1 { parallel_groups += 1; }
        }
        CitatorStats {
            docs: self.header.doc_count,
            keys: self.header.key_count,
            parallel_groups,
            mentions: self.header.mention_count,
            pins: self.header.pin_count,
            resolved_indexed: self.header.flags & FLAG_RESOLVED != 0,
            bytes_index: self.data.len() as u64,
        }
    }
}
