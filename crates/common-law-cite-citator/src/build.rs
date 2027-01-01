//! Multi-threaded zero-copy citator index builder with corpus-wide parallel-citation discovery.
//!
//! Uses a single per-document string arena inside each worker and interns keys & pinpoints
//! immediately on arrival in the collector thread, keeping peak RAM low even on 200k+ case corpora.

use crate::aliases::{inspect_key, AliasLedger, GatedUnionFind, PairEvidence};
use crate::format::{
    encode_authority, encode_form, encode_pin_kind, fnv1a64, is_negative_signal, parse_date_yyyymmdd,
    write_index, DocRec, Header, KeyRec, MentionRec, PinRec, StringPool, FLAG_RESOLVED,
    MENTION_ALIAS_BACKED, MENTION_AMBIGUOUS, MENTION_IN_QUOTE, PIN_HAS_SUBLOCATOR, PIN_INHERITED,
    PIN_IS_RANGE, PIN_NUM_NONE,
};
use crate::{Citator, CitatorError};
use common_law_cite::key::key_for_text_into;
use common_law_cite::registry::registry;
use common_law_cite::{extract_into, Authority, CiteId, Form, Options, ResolvedCite, Scratch, SignalKind};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

/// Provenance class of an input document (used by alias discovery and extents harvesting).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DocSource {
    #[default]
    Unknown,
    Decision,
    Statute,
    JournalDigital,
    JournalOcr,
    JournalOther,
    Opinion,
}

/// Input document streamed into [`CitatorBuilder`], [`AliasDiscoverer`](crate::AliasDiscoverer),
/// or [`ExtentsHarvester`](crate::ExtentsHarvester).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocInput {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub citation: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub court: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    /// This document's own citation strings (parallel citations for the document itself).
    /// Used both to exclude self-citations and to seed authoritative parallel-citation links.
    #[serde(default)]
    pub own_citations: Vec<String>,
    /// Optional document provenance class (decision, statute, born-digital journal, OCR journal).
    #[serde(default)]
    pub source: DocSource,
    /// Optional precomputed last numbered paragraph of this decision (used by extents harvesting).
    #[serde(default)]
    pub paragraphs: Option<u32>,
    /// Optional first page of a journal article or reported work.
    #[serde(default)]
    pub first_page: Option<u32>,
    /// Optional last page of a journal article or reported work.
    #[serde(default)]
    pub last_page: Option<u32>,
    /// Optional total page count (used as `first_page + page_count - 1` when `last_page` is absent).
    #[serde(default)]
    pub page_count: Option<u32>,
    /// Optional lowest numbered section of a statute or regulation.
    #[serde(default)]
    pub section_low: Option<u32>,
    /// Optional highest numbered section of a statute or regulation.
    #[serde(default)]
    pub section_high: Option<u32>,
}

/// Configuration for building a `.cites` citator index.
#[derive(Clone, Debug)]
pub struct BuildOptions {
    /// Number of worker threads (`0` = available CPU threads).
    pub threads: usize,
    /// Resolve short-form, `ibid.`, `supra`, and named references to their full authority keys.
    pub resolve: bool,
    /// Restrict indexed citations to these authority types (`None` = all keyed authorities).
    pub authorities: Option<Vec<Authority>>,
    /// Base extraction options passed to `common_law_cite::extract_into`.
    pub extract_options: Options,
    /// Maximum size of any discovered parallel-citation equivalence group (guards against false transitive chains).
    pub max_parallel_group: usize,
    /// Minimum distinct documents required for an untrusted adjacent parallel-group link (`default: 1`;
    /// set to `2` on large corpora to filter one-off co-citation typos).
    pub min_parallel_docs: u32,
    /// Reviewed alias ledger (`apart` pairs, `typo` keys, `block` forms; defaults to [`AliasLedger::builtin`]).
    pub ledger: AliasLedger,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            threads: 0,
            resolve: true,
            authorities: None,
            extract_options: Options { resolve: true, notes: Some(Vec::new()), ..Options::default() },
            max_parallel_group: 12,
            min_parallel_docs: 1,
            ledger: AliasLedger::builtin(),
        }
    }
}

/// Summary returned after building a `.cites` index.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildStats {
    pub docs: u32,
    pub keys: u32,
    pub parallel_groups: u32,
    pub parallel_links: u32,
    pub mentions: u32,
    pub full_mentions: u32,
    pub resolved_mentions: u32,
    pub self_citations_skipped: u64,
    pub pins: u32,
    pub bytes_text: u64,
    pub bytes_index: u64,
    pub seconds: f64,
    pub mb_per_sec: f64,
}

#[derive(Clone, Copy)]
struct StrSpan(u32, u16);

impl StrSpan {
    #[inline]
    fn push(buf: &mut String, s: &str) -> Self {
        let len = s.len().min(u16::MAX as usize);
        let mut end = len;
        while end > 0 && !s.is_char_boundary(end) { end -= 1; }
        let start = buf.len() as u32;
        buf.push_str(&s[..end]);
        Self(start, end as u16)
    }
    #[inline]
    fn slice(self, buf: &str) -> &str {
        &buf[self.0 as usize..self.0 as usize + self.1 as usize]
    }
}

struct ExtractedPin {
    kind: u8,
    flags: u8,
    first_num: u32,
    loc: StrSpan,
}

struct ExtractedMention {
    key: StrSpan,
    authority: u8,
    byte_start: u32,
    byte_end: u32,
    form_flags: u8,
    signal: u8,
    history_signal: u8,
    pins_start: u32,
    pins_len: u8,
}

#[derive(Clone, Copy)]
enum PairKind {
    OwnMetadata,
    ParallelGroup,
    BuiltinAlias,
}

struct ExtractedDoc {
    seq: u32,
    source: DocSource,
    id: StrSpan,
    citation: StrSpan,
    title: StrSpan,
    court: StrSpan,
    court_level: u8,
    date: u32,
    content_hash: u64,
    text_bytes: u64,
    own_keys: Vec<StrSpan>,
    mentions: Vec<ExtractedMention>,
    pins: Vec<ExtractedPin>,
    parallel_pairs: Vec<(StrSpan, StrSpan, PairKind)>,
    str_buf: String,
    full_mentions: u32,
    resolved_mentions: u32,
    self_skipped: u64,
}

/// Compact collector-side per-doc staging (all strings already interned into `StringPool` / raw key IDs).
struct StagedDoc {
    seq: u32,
    rec: DocRec,
    own_raw_keys: Vec<u32>,
    mentions: Vec<MentionRec>,
}

#[inline]
fn find_cite(cites: &[ResolvedCite], id: CiteId) -> Option<&ResolvedCite> {
    if let Some(rc) = cites.get(id.0 as usize).filter(|rc| rc.id == id) { return Some(rc); }
    cites.binary_search_by_key(&id.0, |rc| rc.id.0).ok().map(|i| &cites[i])
}

#[inline]
pub(crate) fn resolve_full<'a>(cites: &'a [ResolvedCite], start: &'a ResolvedCite) -> Option<&'a ResolvedCite> {
    let mut cur = start;
    for _ in 0..8 {
        let Some(prev) = cur.antecedent else { break };
        cur = find_cite(cites, prev)?;
        if cur.form == Form::Full { return Some(cur); }
    }
    (cur.form == Form::Full).then_some(cur)
}

pub(crate) fn court_info(code: &str) -> (u8, Option<&'static str>) {
    let trimmed = code.trim();
    if trimmed.is_empty() { return (0, None); }
    registry().courts_by_surface(trimmed).first()
        .map_or((0, None), |c| (c.level().rank(), Some(c.jurisdiction())))
}

/// Extract a document's own citation keys `(key, raw_surface)` respecting `opts.alias_keys`.
pub(crate) fn extract_own_keys_with(doc: &DocInput, opts: &Options, scratch: &mut Scratch) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(doc.own_citations.len() + 1);
    let mut seen: FxHashSet<String> = FxHashSet::default();
    let mut raw_opts = opts.clone();
    raw_opts.resolve = false;
    raw_opts.forms = Some(vec![Form::Full]);

    let mut add = |raw: &str, scratch: &mut Scratch| {
        let trimmed = raw.trim();
        if trimmed.is_empty() { return; }
        if trimmed.starts_with("4:") {
            if seen.insert(trimmed.to_owned()) {
                out.push((trimmed.to_owned(), String::new()));
            }
            return;
        }
        if raw_opts.alias_keys {
            if let Ok(k) = key_for_text_into(trimmed, scratch) {
                if !k.is_empty() && seen.insert(k.clone()) {
                    out.push((k, trimmed.to_owned()));
                }
            }
            return;
        }
        let view = extract_into(trimmed, &raw_opts, scratch);
        for rc in view.cites() {
            if rc.form != Form::Full { continue; }
            if let Some(k) = view.cite_structural_key(rc).filter(|k| !k.is_empty()) {
                if seen.insert(k.to_owned()) {
                    out.push((k.to_owned(), rc.span.slice(view.text).trim().to_owned()));
                }
            }
        }
    };
    if let Some(c) = doc.citation.as_deref() { add(c, scratch); }
    for c in &doc.own_citations { add(c, scratch); }
    out
}

fn extract_one_doc(seq: u32, doc: DocInput, opts: &Options, auth_mask: u32, resolve: bool, scratch: &mut Scratch) -> ExtractedDoc {
    let mut str_buf = String::with_capacity(512);
    let id_sp = StrSpan::push(&mut str_buf, &doc.id);
    let cit_sp = StrSpan::push(&mut str_buf, doc.citation.as_deref().unwrap_or(""));
    let title_sp = StrSpan::push(&mut str_buf, doc.title.as_deref().unwrap_or(""));
    let court_str = doc.court.as_deref().unwrap_or("");
    let court_sp = StrSpan::push(&mut str_buf, court_str);
    let (c_level, c_jur) = court_info(court_str);
    let date = doc.date.as_deref().map_or(0, parse_date_yyyymmdd);

    let mut own_keys = Vec::with_capacity(doc.own_citations.len() + 1);
    let mut own_set: FxHashSet<String> = FxHashSet::default();
    let own_opts = Options { alias_keys: opts.alias_keys, resolve: false, ..Options::default() };
    let mut add_own = |raw: &str, scratch: &mut Scratch, str_buf: &mut String| {
        let trimmed = raw.trim();
        if trimmed.is_empty() { return; }
        let key = if trimmed.starts_with("4:") {
            Some(trimmed.to_owned())
        } else if opts.alias_keys {
            key_for_text_into(trimmed, scratch).ok().filter(|k| !k.is_empty())
        } else {
            let v = extract_into(trimmed, &own_opts, scratch);
            (v.cites().len() == 1).then(|| v.cite_own_key(&v.cites()[0]).map(str::to_owned)).flatten().filter(|k| !k.is_empty())
        };
        if let Some(k) = key {
            if own_set.insert(k.clone()) { own_keys.push(StrSpan::push(str_buf, &k)); }
        }
    };
    if let Some(c) = doc.citation.as_deref() { add_own(c, scratch, &mut str_buf); }
    for c in &doc.own_citations { add_own(c, scratch, &mut str_buf); }

    let mut parallel_pairs = Vec::new();
    if own_keys.len() >= 2 && own_keys.len() <= 8 {
        for &other in &own_keys[1..] {
            parallel_pairs.push((own_keys[0], other, PairKind::OwnMetadata));
        }
    }

    let scoped_opts;
    let eff_opts = if opts.jurisdiction_priority.is_empty() {
        if let Some(jur) = c_jur {
            let mut prio = vec![jur.to_owned()];
            if let Some((parent, _)) = jur.split_once('-') { prio.push(parent.to_owned()); }
            let mut o = opts.clone();
            o.jurisdiction_priority = prio;
            scoped_opts = o;
            &scoped_opts
        } else { opts }
    } else { opts };

    let content_hash = fnv1a64(doc.text.as_bytes());
    let text_bytes = doc.text.len() as u64;
    let view = extract_into(&doc.text, eff_opts, scratch);
    let cites = view.cites();
    let all_pins = view.pins();

    // Harvest parallel case citations ONLY from genuine adjacent `parallel_group`s using
    // structural keys as written (NOT document-wide `AuthorityCluster`s, which also merge
    // same-style OCR typos like `Vavilov, 2019 SCC 69` for within-document coreference).
    let mut pg_heads: FxHashMap<u32, StrSpan> = FxHashMap::default();
    let mut seen_pg_pairs: FxHashSet<(String, String)> = FxHashSet::default();
    for rc in cites {
        if rc.form != Form::Full || rc.authority != Authority::Case { continue; }
        let Some(pg) = view.cite_parallel_group(rc) else { continue };
        let Some(key) = view.cite_structural_key(rc).or_else(|| view.cite_own_key(rc)).filter(|k| !k.is_empty()) else { continue };
        let ksp = StrSpan::push(&mut str_buf, key);
        match pg_heads.entry(pg) {
            std::collections::hash_map::Entry::Vacant(e) => { e.insert(ksp); }
            std::collections::hash_map::Entry::Occupied(e) => {
                let head = *e.get();
                let head_s = head.slice(&str_buf);
                if head_s != key {
                    let pair_k = if head_s < key { (head_s.to_owned(), key.to_owned()) } else { (key.to_owned(), head_s.to_owned()) };
                    if seen_pg_pairs.insert(pair_k) {
                        parallel_pairs.push((head, ksp, PairKind::ParallelGroup));
                    }
                }
            }
        }
    }

    let mut mentions = Vec::new();
    let mut pins = Vec::new();
    let (mut full_mentions, mut resolved_mentions, mut self_skipped) = (0u32, 0u32, 0u64);

    for rc in cites {
        // Record built-in verified alias pairs (`rc.alias_backed`), passed through the same
        // hygiene/slot/jurisdiction gates during finalization so legacy typos cannot pollute groups.
        if rc.form == Form::Full && rc.authority == Authority::Case && rc.alias_backed {
            if let (Some(own), Some(struc)) = (view.cite_own_key(rc), view.cite_structural_key(rc)) {
                if !own.is_empty() && !struc.is_empty() && own != struc {
                    let a = StrSpan::push(&mut str_buf, own);
                    let b = StrSpan::push(&mut str_buf, struc);
                    parallel_pairs.push((a, b, PairKind::BuiltinAlias));
                }
            }
        }
        let (target, is_full) = if rc.form == Form::Full {
            (rc, true)
        } else if resolve {
            let Some(t) = resolve_full(cites, rc) else { continue };
            (t, false)
        } else {
            continue;
        };
        let auth_u8 = encode_authority(target.authority);
        if auth_mask != u32::MAX && (auth_mask & (1u32 << auth_u8)) == 0 { continue; }
        let Some(key) = view.cite_own_key(target).or_else(|| view.cite_resolved_key(target)) else { continue };
        if key.is_empty() { continue; }
        if own_set.contains(key) {
            if is_full { self_skipped += 1; }
            continue;
        }
        if is_full { full_mentions += 1; } else { resolved_mentions += 1; }

        let pins_start = pins.len() as u32;
        let mut pins_len = 0u8;
        for p in &all_pins[rc.pins_range()] {
            if pins_len == u8::MAX { break; }
            let loc = view.pin_locator(p);
            let mut pflags = 0u8;
            if p.is_range { pflags |= PIN_IS_RANGE; }
            if p.has_sublocator { pflags |= PIN_HAS_SUBLOCATOR; }
            if p.inherited { pflags |= PIN_INHERITED; }
            pins.push(ExtractedPin {
                kind: encode_pin_kind(p.kind),
                flags: pflags,
                first_num: p.first_num.unwrap_or(PIN_NUM_NONE),
                loc: StrSpan::push(&mut str_buf, loc),
            });
            pins_len += 1;
        }

        let mut form_flags = encode_form(rc.form);
        if rc.in_quote { form_flags |= MENTION_IN_QUOTE; }
        if rc.ambiguous { form_flags |= MENTION_AMBIGUOUS; }
        if rc.alias_backed { form_flags |= MENTION_ALIAS_BACKED; }

        let hist_sig = view.cite_history_signal(rc);
        mentions.push(ExtractedMention {
            key: StrSpan::push(&mut str_buf, key),
            authority: auth_u8,
            byte_start: rc.span.start,
            byte_end: rc.span.end,
            form_flags,
            signal: rc.signal as u8,
            history_signal: hist_sig as u8,
            pins_start,
            pins_len,
        });
    }

    ExtractedDoc {
        seq,
        source: doc.source,
        id: id_sp,
        citation: cit_sp,
        title: title_sp,
        court: court_sp,
        court_level: c_level,
        date,
        content_hash,
        text_bytes,
        own_keys,
        mentions,
        pins,
        parallel_pairs,
        str_buf,
        full_mentions,
        resolved_mentions,
        self_skipped,
    }
}

/// Streaming multi-threaded builder for `.cites` citator indexes.
pub struct CitatorBuilder;

impl CitatorBuilder {
    /// Build a `.cites` index on disk from any streaming iterator of [`DocInput`]s.
    pub fn build_to_path<I, F>(
        output: &Path,
        options: &BuildOptions,
        docs: I,
        mut on_progress: F,
    ) -> Result<BuildStats, CitatorError>
    where
        I: IntoIterator<Item = DocInput>,
        I::IntoIter: Send,
        F: FnMut(u32, u32, f64),
    {
        let started = Instant::now();
        let threads = if options.threads == 0 {
            std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get)
        } else {
            options.threads.max(1)
        };
        let mut extract_opts = options.extract_options.clone();
        extract_opts.resolve = options.resolve;
        if !options.resolve {
            extract_opts.forms = Some(vec![Form::Full]);
        }
        let auth_mask: u32 = match &options.authorities {
            None => u32::MAX,
            Some(list) => list.iter().fold(0u32, |m, &a| m | (1u32 << encode_authority(a))),
        };
        let resolve = options.resolve;

        let (job_tx, job_rx) = mpsc::sync_channel::<(u32, DocInput)>(threads * 4);
        let job_rx = Arc::new(Mutex::new(job_rx));
        let (res_tx, res_rx) = mpsc::sync_channel::<ExtractedDoc>(threads * 4);

        let mut pool = StringPool::default();
        let mut raw_key_to_id: FxHashMap<String, u32> = FxHashMap::default();
        let mut raw_keys: Vec<(String, u8)> = Vec::new();
        let mut pair_votes: FxHashMap<(u32, u32), PairEvidence> = FxHashMap::default();
        let mut pins_out: Vec<PinRec> = Vec::new();
        let mut staged: Vec<StagedDoc> = Vec::new();
        let mut stats = BuildStats::default();

        let intern_key = |k: &str, auth: u8, map: &mut FxHashMap<String, u32>, vec: &mut Vec<(String, u8)>| -> u32 {
            if let Some(&id) = map.get(k) { return id; }
            let id = vec.len() as u32;
            let owned = k.to_owned();
            map.insert(owned.clone(), id);
            vec.push((owned, auth));
            id
        };

        let iter = docs.into_iter();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                let (rx, tx, opts) = (Arc::clone(&job_rx), res_tx.clone(), &extract_opts);
                std::thread::Builder::new().stack_size(32 << 20).spawn_scoped(scope, move || {
                    let mut scratch = Scratch::new();
                    loop {
                        let Ok((seq, doc)) = rx.lock().unwrap().recv() else { break };
                        let out = extract_one_doc(seq, doc, opts, auth_mask, resolve, &mut scratch);
                        if tx.send(out).is_err() { break; }
                    }
                }).expect("spawn citator worker");
            }
            drop(res_tx);

            let producer = scope.spawn(move || {
                for (seq, doc) in iter.enumerate() {
                    if job_tx.send((seq as u32, doc)).is_err() { break; }
                }
            });

            for d in res_rx {
                stats.bytes_text += d.text_bytes;
                stats.full_mentions += d.full_mentions;
                stats.resolved_mentions += d.resolved_mentions;
                stats.self_citations_skipped += d.self_skipped;

                let sb = &d.str_buf;
                let (ext_id_off, ext_id_len) = pool.push_raw(d.id.slice(sb));
                let (court_off, court_len) = pool.intern(d.court.slice(sb));
                let (citation_off, citation_len) = pool.push_raw(d.citation.slice(sb));
                let (title_off, title_len) = pool.push_raw(d.title.slice(sb));

                let mut own_raw_keys = Vec::with_capacity(d.own_keys.len());
                for sp in &d.own_keys {
                    let ks = sp.slice(sb);
                    let own_auth = if ks.starts_with("4:statute:") || ks.starts_with("4:code:") { Authority::Statute }
                        else if ks.starts_with("4:regulation:") { Authority::Regulation }
                        else if ks.starts_with("4:journal:") { Authority::Journal }
                        else { Authority::Case };
                    let rkid = intern_key(ks, encode_authority(own_auth), &mut raw_key_to_id, &mut raw_keys);
                    own_raw_keys.push(rkid);
                }

                for &(a, b, kind) in &d.parallel_pairs {
                    let (sa, sb_s) = (a.slice(sb), b.slice(sb));
                    if sa == sb_s { continue; }
                    let ka = intern_key(sa, encode_authority(Authority::Case), &mut raw_key_to_id, &mut raw_keys);
                    let kb = intern_key(sb_s, encode_authority(Authority::Case), &mut raw_key_to_id, &mut raw_keys);
                    if ka == kb { continue; }
                    let pair = if ka < kb { (ka, kb) } else { (kb, ka) };
                    let ev = pair_votes.entry(pair).or_default();
                    match kind {
                        PairKind::OwnMetadata => ev.own_docs += 1,
                        PairKind::ParallelGroup => ev.record_co(d.source),
                        PairKind::BuiltinAlias => ev.builtin_alias = true,
                    }
                }

                let doc_pin_base = pins_out.len() as u32;
                for p in &d.pins {
                    let (loc_off, loc_len) = pool.intern(p.loc.slice(sb));
                    pins_out.push(PinRec { loc_off, first_num: p.first_num, loc_len, kind: p.kind, flags: p.flags });
                }

                let mut mentions = Vec::with_capacity(d.mentions.len());
                for m in &d.mentions {
                    let rkid = intern_key(m.key.slice(sb), m.authority, &mut raw_key_to_id, &mut raw_keys);
                    mentions.push(MentionRec {
                        doc_id: 0,
                        key_id: rkid,
                        byte_start: m.byte_start,
                        byte_end: m.byte_end,
                        pins_start: doc_pin_base + m.pins_start,
                        pins_len: m.pins_len,
                        form_flags: m.form_flags,
                        signal: m.signal,
                        history_signal: m.history_signal,
                    });
                }

                staged.push(StagedDoc {
                    seq: d.seq,
                    rec: DocRec {
                        content_hash: d.content_hash,
                        ext_id_off,
                        ext_id_len,
                        court_off,
                        court_len,
                        citation_off,
                        citation_len,
                        title_off,
                        title_len,
                        date: d.date,
                        mentions_start: 0,
                        mentions_len: 0,
                        own_keys_start: 0,
                        own_keys_len: 0,
                        court_level: d.court_level,
                        flags: 0,
                    },
                    own_raw_keys,
                    mentions,
                });

                let n = staged.len() as u32;
                if n % 10_000 == 0 {
                    on_progress(n, stats.full_mentions + stats.resolved_mentions, started.elapsed().as_secs_f64());
                }
            }
            producer.join().expect("citator producer thread");
        });
        drop(raw_key_to_id);

        // Deterministic document ordering by original input sequence.
        staged.sort_unstable_by_key(|d| d.seq);
        let key_count = raw_keys.len();

        // Sort keys lexicographically and build raw_id -> sorted_id remap table.
        let mut order: Vec<u32> = (0..key_count as u32).collect();
        order.sort_unstable_by(|&a, &b| raw_keys[a as usize].0.cmp(&raw_keys[b as usize].0));
        let mut remap = vec![0u32; key_count];
        for (sorted_id, &raw_id) in order.iter().enumerate() {
            remap[raw_id as usize] = sorted_id as u32;
        }

        // Corpus-wide parallel-citation equivalence discovery sharing the exact evidence gates
        // from `crate::aliases` (`GatedUnionFind` + built-in/custom `AliasLedger`).
        let sorted_metas: Vec<_> = order.iter().map(|&rid| inspect_key(&raw_keys[rid as usize].0)).collect();
        let sorted_typos: Vec<bool> = order.iter().map(|&rid| options.ledger.is_typo(&raw_keys[rid as usize].0)).collect();
        let mut kept_apart: FxHashSet<(u32, u32)> = FxHashSet::default();
        if !options.ledger.kept_apart.is_empty() {
            for (a, b) in &options.ledger.kept_apart {
                if let (Ok(ia), Ok(ib)) = (
                    order.binary_search_by(|&rid| raw_keys[rid as usize].0.as_str().cmp(a.as_str())),
                    order.binary_search_by(|&rid| raw_keys[rid as usize].0.as_str().cmp(b.as_str())),
                ) {
                    if ia != ib {
                        let (x, y) = (ia as u32, ib as u32);
                        kept_apart.insert(if x < y { (x, y) } else { (y, x) });
                    }
                }
            }
        }
        let min_docs = options.min_parallel_docs.max(1);
        let mut voted: Vec<((u32, u32), PairEvidence)> = pair_votes.into_iter().filter_map(|((ra, rb), ev)| {
            if raw_keys[ra as usize].1 != encode_authority(Authority::Case)
                || raw_keys[rb as usize].1 != encode_authority(Authority::Case)
            {
                return None;
            }
            let (ka, kb) = (remap[ra as usize], remap[rb as usize]);
            if !sorted_metas[ka as usize].valid
                || !sorted_metas[kb as usize].valid
                || sorted_typos[ka as usize]
                || sorted_typos[kb as usize]
            {
                return None;
            }
            if ev.own_docs == 0 && !ev.builtin_alias && ev.total_docs() < min_docs {
                return None;
            }
            Some((if ka < kb { (ka, kb) } else { (kb, ka) }, ev))
        }).collect();
        voted.sort_unstable_by(|a, b| b.1.priority_key().cmp(&a.1.priority_key()).then_with(|| a.0.cmp(&b.0)));

        let mut uf = GatedUnionFind::new(&sorted_metas, kept_apart, 1, 3, options.max_parallel_group);
        let mut parallel_links = 0u32;
        for ((ka, kb), ev) in voted {
            if uf.try_union(ka, kb, ev.own_docs > 0).unwrap_or(false) {
                parallel_links += 1;
            }
        }

        let mut root_to_equiv: FxHashMap<u32, u32> = FxHashMap::default();
        let mut equiv_members: Vec<Vec<u32>> = Vec::new();
        let mut key_equiv = vec![0u32; key_count];
        for kid in 0..key_count as u32 {
            let root = uf.find(kid);
            let eid = *root_to_equiv.entry(root).or_insert_with(|| {
                let id = equiv_members.len() as u32;
                equiv_members.push(Vec::new());
                id
            });
            key_equiv[kid as usize] = eid;
            equiv_members[eid as usize].push(kid);
        }
        let equiv_count = equiv_members.len();
        let parallel_groups = equiv_members.iter().filter(|g| g.len() > 1).count() as u32;
        let mut equiv_offsets = Vec::with_capacity(equiv_count + 1);
        let mut equiv_keys = Vec::with_capacity(key_count);
        equiv_offsets.push(0u32);
        for grp in &equiv_members {
            equiv_keys.extend_from_slice(grp);
            equiv_offsets.push(equiv_keys.len() as u32);
        }

        let mut key_recs: Vec<KeyRec> = Vec::with_capacity(key_count);
        for (sorted_id, &raw_id) in order.iter().enumerate() {
            let (ref k, auth) = raw_keys[raw_id as usize];
            let (key_off, key_len) = pool.intern(k);
            key_recs.push(KeyRec {
                key_off,
                key_len,
                authority: auth,
                flags: 0,
                equiv_id: key_equiv[sorted_id],
                postings_start: 0,
                postings_len: 0,
                citing_docs: 0,
                neg_mentions: 0,
            });
        }
        drop(raw_keys);
        drop(order);

        // Finalize contiguous doc/mention/own_key arrays and compute posting counts.
        let total_mentions: usize = staged.iter().map(|d| d.mentions.len()).sum();
        let mut docs_out: Vec<DocRec> = Vec::with_capacity(staged.len());
        let mut mentions_out: Vec<MentionRec> = Vec::with_capacity(total_mentions);
        let mut own_keys_out: Vec<u32> = Vec::new();
        let mut last_doc_for_key = vec![u32::MAX; key_count];

        for (doc_idx, mut sd) in staged.into_iter().enumerate() {
            let doc_id = doc_idx as u32;
            let own_start = own_keys_out.len() as u32;
            for rkid in sd.own_raw_keys {
                own_keys_out.push(remap[rkid as usize]);
            }
            sd.rec.own_keys_start = own_start;
            sd.rec.own_keys_len = (own_keys_out.len() as u32 - own_start).min(u16::MAX as u32) as u16;

            let m_start = mentions_out.len() as u32;
            for mut m in sd.mentions {
                let kid = remap[m.key_id as usize];
                m.doc_id = doc_id;
                m.key_id = kid;
                let kr = &mut key_recs[kid as usize];
                kr.postings_len += 1;
                if last_doc_for_key[kid as usize] != doc_id {
                    last_doc_for_key[kid as usize] = doc_id;
                    kr.citing_docs += 1;
                }
                let sig = SignalKind::from_u8(m.signal);
                let hsig = SignalKind::from_u8(m.history_signal);
                if is_negative_signal(sig) || is_negative_signal(hsig) {
                    kr.neg_mentions += 1;
                }
                mentions_out.push(m);
            }
            sd.rec.mentions_start = m_start;
            sd.rec.mentions_len = mentions_out.len() as u32 - m_start;
            docs_out.push(sd.rec);
        }

        // Build inverted postings CSR (mention indices grouped by key_id, ordered by doc_id).
        let mut cursor = 0u32;
        let mut write_pos = Vec::with_capacity(key_count);
        for kr in &mut key_recs {
            kr.postings_start = cursor;
            write_pos.push(cursor);
            cursor += kr.postings_len;
        }
        let mut postings = vec![0u32; mentions_out.len()];
        for (m_idx, m) in mentions_out.iter().enumerate() {
            let slot = &mut write_pos[m.key_id as usize];
            postings[*slot as usize] = m_idx as u32;
            *slot += 1;
        }

        let header = Header {
            flags: if options.resolve { FLAG_RESOLVED } else { 0 },
            engine_hash: fnv1a64(env!("CARGO_PKG_VERSION").as_bytes()),
            doc_count: docs_out.len() as u32,
            key_count: key_recs.len() as u32,
            equiv_count: equiv_count as u32,
            mention_count: mentions_out.len() as u32,
            pin_count: pins_out.len() as u32,
            own_key_count: own_keys_out.len() as u32,
            strings_len: pool.buf.len() as u64,
        };

        let bytes_index = write_index(
            output,
            &header,
            &docs_out,
            &key_recs,
            &equiv_offsets,
            &equiv_keys,
            &mentions_out,
            &pins_out,
            &postings,
            &own_keys_out,
            &pool.buf,
        )?;

        let seconds = started.elapsed().as_secs_f64();
        stats.docs = header.doc_count;
        stats.keys = header.key_count;
        stats.parallel_groups = parallel_groups;
        stats.parallel_links = parallel_links;
        stats.mentions = header.mention_count;
        stats.pins = header.pin_count;
        stats.bytes_index = bytes_index;
        stats.seconds = seconds;
        stats.mb_per_sec = if seconds > 0.0 { (stats.bytes_text as f64 / 1_048_576.0) / seconds } else { 0.0 };
        Ok(stats)
    }

    /// Build a `.cites` index to `output` and immediately open it for querying.
    pub fn build_and_open<I>(output: &Path, options: &BuildOptions, docs: I) -> Result<(Citator, BuildStats), CitatorError>
    where
        I: IntoIterator<Item = DocInput>,
        I::IntoIter: Send,
    {
        let stats = Self::build_to_path(output, options, docs, |_, _, _| {})?;
        let citator = Citator::open(output)?;
        Ok((citator, stats))
    }
}
