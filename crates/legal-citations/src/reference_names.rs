//! End offsets of statute titles (`statute-titles.txt`), the Charter, and document-cited names.

use crate::{extract, short_forms, Authority, Citation, Options};
use aho_corasick::{AhoCorasick, MatchKind};
use std::io::Read;
use std::sync::LazyLock;

/// Names cited without their title: "the Charter" is the Canadian Charter of Rights and Freedoms.
const UNTITLED: &[&str] = &["Charter", "Charte"];

fn statute_titles() -> String {
    let mut titles = String::new();
    flate2::read::GzDecoder::new(legal_grammar::data("statute-titles.txt.gz"))
        .read_to_string(&mut titles)
        .expect("statute titles");
    titles
}

static REGISTRY: LazyLock<AhoCorasick> = LazyLock::new(|| {
    let titles = statute_titles();
    names(titles.lines().chain(UNTITLED.iter().copied()))});

/// Reverse-suffix index (~400 KB) equivalent to `REGISTRY`, avoiding large DFA cache misses.
struct SuffixIndex {
    /// `(ascii_lowercased_reversed_bytes, byte_len)` sorted lexicographically.
    entries: Vec<(Vec<u8>, usize)>,
    /// Last 6 ASCII-lowercased bytes -> `[lo, hi)` slice in `entries`.
    tail6: crate::fx::FxMap<[u8; 6], (u32, u32)>,
    valid_last_byte: [bool; 256],
}

impl SuffixIndex {
    fn build() -> Self {
        let titles = statute_titles();
        let mut valid_last_byte = [false; 256];
        let mut entries: Vec<(Vec<u8>, usize)> = titles.lines().chain(UNTITLED.iter().copied()).filter(|line| line.len() >= 6)
            .map(|line| {
                let bytes = line.as_bytes();
                valid_last_byte[bytes[bytes.len() - 1].to_ascii_lowercase() as usize] = true;
                (bytes.iter().rev().map(u8::to_ascii_lowercase).collect(), bytes.len())
            })
            .collect();
        entries.sort_unstable();
        entries.dedup();
        let mut tail6: crate::fx::FxMap<[u8; 6], (u32, u32)> =
            crate::fx::FxMap::with_capacity_and_hasher(2048, Default::default());
        let mut i = 0usize;
        while i < entries.len() {
            let mut key = [0u8; 6];
            key.copy_from_slice(&entries[i].0[..6]);
            let start = i as u32;
            i += 1;
            while i < entries.len() && entries[i].0[..6] == key { i += 1; }
            tail6.insert(key, (start, i as u32));
        }
        Self { entries, tail6, valid_last_byte }
    }

    fn find_all(&self, text: &str) -> Vec<(usize, usize)> {
        let bytes = text.as_bytes();
        if bytes.len() < 6 { return Vec::new(); }
        let mut raw: Vec<(usize, usize)> = Vec::new();
        for end in 6..=bytes.len() {
            if end < bytes.len() {
                let next_b = bytes[end];
                if next_b < 0x80 {
                    if next_b.is_ascii_alphanumeric() { continue; }
                } else if !text.is_char_boundary(end) || text[end..].chars().next().is_some_and(char::is_alphanumeric)
                { continue; }
            }
            if !self.valid_last_byte[bytes[end - 1].to_ascii_lowercase() as usize] { continue; }
            let key = [0, 1, 2, 3, 4, 5].map(|k| bytes[end - 1 - k].to_ascii_lowercase());
            let Some(&(lo_u32, hi_u32)) = self.tail6.get(&key) else { continue };
            let (mut lo, mut hi, mut depth) = (lo_u32 as usize, hi_u32 as usize, 6usize);
            while lo < hi {
                while lo < hi && self.entries[lo].1 == depth {
                    let start = end - depth;
                    if text.is_char_boundary(start) && crate::text::whole_words(text, start, end) { raw.push((start, end)); }
                    lo += 1;
                }
                if lo >= hi || end <= depth { break; }
                let next_byte = bytes[end - 1 - depth].to_ascii_lowercase();
                let slice = &self.entries[lo..hi];
                let rel_lo = slice.partition_point(|(rev, _)| rev.get(depth).copied() < Some(next_byte));
                if rel_lo == slice.len() || slice[rel_lo].0.get(depth).copied() != Some(next_byte) { break; }
                let rel_hi = rel_lo + slice[rel_lo..].partition_point(|(rev, _)| rev.get(depth).copied() == Some(next_byte));
                lo += rel_lo;
                hi = lo + (rel_hi - rel_lo);
                depth += 1;
            }
        }
        if raw.len() > 1 {
            raw.sort_unstable_by_key(|&(s, e)| (s, std::cmp::Reverse(e)));
            let (mut write, mut prev_end) = (0usize, 0usize);
            for i in 0..raw.len() {
                let (s, e) = raw[i];
                if s >= prev_end {
                    raw[write] = (s, e);
                    write += 1;
                    prev_end = e;
                }
            }
            raw.truncate(write);
        }
        raw
    }
}

static SUFFIX_INDEX: LazyLock<SuffixIndex> = LazyLock::new(SuffixIndex::build);

fn names<'a>(names: impl IntoIterator<Item = &'a str>) -> AhoCorasick {
    AhoCorasick::builder()
        .kind(Some(aho_corasick::AhoCorasickKind::DFA))
        .match_kind(MatchKind::LeftmostLongest)
        .ascii_case_insensitive(true)
        .build(names)
        .expect("reference names")
}

/// Citator-specific reading.
///
/// When `resolve` is `false`, restricts extraction to full citations without footnote pairing or
/// short-form/reference discovery (so short-form statute mentions are omitted), while keeping all
/// authorities so journal/book spans continue to shadow overlapping false-positive case matches.
/// When `resolve` is `true`, keeps full citations across all authorities and resolves references
/// against them, still skipping footnote auto-pairing on plain judgment text.
pub fn read_citator_citations(text: &str, resolve: bool) -> Vec<Citation> {
    let options = if resolve {
        Options { resolve: true, notes: Some(Vec::new()), ..Options::default() }
    } else {
        Options {
            resolve: false,
            forms: Some(vec![crate::Form::Full]),
            notes: Some(Vec::new()),
            ..Options::default()
        }
    };
    extract(text, &options)
}

/// The titles of the statutes `citations` cite, and the short forms the text gives them ("[Charter]", "the CHRA").
pub fn cited_names(citations: &[Citation]) -> Vec<String> {
    citations.iter().filter(|citation| matches!(citation.authority, Authority::Statute | Authority::Constitution))
        .flat_map(|citation| {
            let inferred = short_forms::infer(&citation.full_span.text, crate::Authority::Statute);
            citation.style.iter().map(|style| style.text.clone())
                .chain(citation.explicit_short_name.clone()).chain(citation.short_name.clone()).chain(inferred)
                .map(|name| name.trim().trim_end_matches([',', '.', ';', ':']).to_owned())
                .collect::<Vec<_>>()
        }).filter(|name| name.chars().any(char::is_alphabetic))
        .collect()
}

pub(crate) fn for_each_registry_title(text: &str, mut f: impl FnMut(usize, usize)) {
    for (start, end) in SUFFIX_INDEX.find_all(text) { f(start, end); }
}

/// Sorted whole-word end byte offsets of registry titles and `cited` names in `text`.
pub fn reference_name_ends(text: &str, cited: &[String]) -> Vec<usize> {
    let own = (!cited.is_empty()).then(|| names(cited.iter().map(String::as_str)));
    let mut ends = REGISTRY.find_iter(text).chain(own.iter().flat_map(|own| own.find_iter(text)))
        .filter(|found| crate::text::whole_words(text, found.start(), found.end())).map(|found| found.end())
        .collect::<Vec<_>>();
    ends.sort_unstable();
    ends.dedup();
    ends
}
