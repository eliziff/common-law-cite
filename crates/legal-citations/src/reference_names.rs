//! Where the names of legal references end in a text: statute titles (registry/statute-titles.txt), the
//! Charter, and the titles and short forms of the statutes the
//! text itself cites. A publisher's citator links these names in the judgments it shows and sets a no-break space
//! after each, so a text fragment's term that runs on past one finds nothing there.

use crate::{extract, short_forms, Authority, Citation, Options};
use aho_corasick::{AhoCorasick, MatchKind};
use std::collections::HashMap;
use std::io::Read;
use std::sync::LazyLock;

/// Names cited without their title: "the Charter" is the Canadian Charter of Rights and Freedoms.
const UNTITLED: &[&str] = &["Charter", "Charte"];

static REGISTRY: LazyLock<AhoCorasick> = LazyLock::new(|| {
    let compressed = legal_grammar::data("statute-titles.txt.gz");
    let mut titles = String::new();
    flate2::read::GzDecoder::new(compressed).read_to_string(&mut titles).expect("statute titles");
    names(titles.lines().chain(UNTITLED.iter().copied()))
});

/// Compact reverse-suffix index (~400 KB) equivalent to `REGISTRY` (`MatchKind::LeftmostLongest`,
/// ASCII case-insensitive, `whole_words`), avoiding 60 MB DFA cache misses on short windows.
struct SuffixIndex {
    /// `(ascii_lowercased_reversed_bytes, byte_len)` sorted lexicographically.
    entries: Vec<(Vec<u8>, usize)>,
    /// Last 6 ASCII-lowercased bytes -> `[lo, hi)` slice in `entries`.
    tail6: HashMap<[u8; 6], (u32, u32)>,
    valid_last_byte: [bool; 256],
}

impl SuffixIndex {
    fn build() -> Self {
        let compressed = legal_grammar::data("statute-titles.txt.gz");
        let mut titles = String::new();
        flate2::read::GzDecoder::new(compressed)
            .read_to_string(&mut titles)
            .expect("statute titles");
        let mut valid_last_byte = [false; 256];
        let mut entries: Vec<(Vec<u8>, usize)> = titles
            .lines()
            .chain(UNTITLED.iter().copied())
            .filter(|line| line.len() >= 6)
            .map(|line| {
                let bytes = line.as_bytes();
                valid_last_byte[bytes[bytes.len() - 1].to_ascii_lowercase() as usize] = true;
                let rev: Vec<u8> = bytes.iter().rev().map(u8::to_ascii_lowercase).collect();
                (rev, bytes.len())
            })
            .collect();
        entries.sort_unstable();
        entries.dedup();
        let mut tail6: HashMap<[u8; 6], (u32, u32)> = HashMap::with_capacity(2048);
        let mut i = 0usize;
        while i < entries.len() {
            let mut key = [0u8; 6];
            key.copy_from_slice(&entries[i].0[..6]);
            let start = i as u32;
            i += 1;
            while i < entries.len() && entries[i].0[..6] == key {
                i += 1;
            }
            tail6.insert(key, (start, i as u32));
        }
        Self {
            entries,
            tail6,
            valid_last_byte,
        }
    }

    fn find_all(&self, text: &str) -> Vec<(usize, usize)> {
        let bytes = text.as_bytes();
        if bytes.len() < 6 {
            return Vec::new();
        }
        let mut raw: Vec<(usize, usize)> = Vec::new();
        for end in 6..=bytes.len() {
            if end < bytes.len() {
                let next_b = bytes[end];
                if next_b < 0x80 {
                    if next_b.is_ascii_alphanumeric() {
                        continue;
                    }
                } else if !text.is_char_boundary(end)
                    || text[end..].chars().next().is_some_and(char::is_alphanumeric)
                {
                    continue;
                }
            }
            if !self.valid_last_byte[bytes[end - 1].to_ascii_lowercase() as usize] {
                continue;
            }
            let key = [
                bytes[end - 1].to_ascii_lowercase(),
                bytes[end - 2].to_ascii_lowercase(),
                bytes[end - 3].to_ascii_lowercase(),
                bytes[end - 4].to_ascii_lowercase(),
                bytes[end - 5].to_ascii_lowercase(),
                bytes[end - 6].to_ascii_lowercase(),
            ];
            let Some(&(lo_u32, hi_u32)) = self.tail6.get(&key) else {
                continue;
            };
            let mut lo = lo_u32 as usize;
            let mut hi = hi_u32 as usize;
            let mut depth = 6usize;
            while lo < hi {
                while lo < hi && self.entries[lo].1 == depth {
                    let start = end - depth;
                    if text.is_char_boundary(start) && crate::text::whole_words(text, start, end) {
                        raw.push((start, end));
                    }
                    lo += 1;
                }
                if lo >= hi || end <= depth {
                    break;
                }
                let next_byte = bytes[end - 1 - depth].to_ascii_lowercase();
                let slice = &self.entries[lo..hi];
                let rel_lo = slice.partition_point(|(rev, _)| rev.get(depth).copied() < Some(next_byte));
                if rel_lo == slice.len() || slice[rel_lo].0.get(depth).copied() != Some(next_byte) {
                    break;
                }
                let rel_hi = rel_lo
                    + slice[rel_lo..]
                        .partition_point(|(rev, _)| rev.get(depth).copied() == Some(next_byte));
                lo += rel_lo;
                hi = lo + (rel_hi - rel_lo);
                depth += 1;
            }
        }
        if raw.len() > 1 {
            raw.sort_unstable_by_key(|&(s, e)| (s, std::cmp::Reverse(e)));
            let mut write = 0usize;
            let mut prev_end = 0usize;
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

/// The citations of a text as its one reading reads them, short forms unresolved: what [`cited_names`] and a citator's
/// edges are both taken from.
pub fn read_citations(text: &str) -> Vec<Citation> {
    extract(text, &Options { resolve: false, ..Options::default() })
}

/// The titles of the statutes `citations` cite, and the short forms the text gives them ("[Charter]", "the CHRA").
pub fn cited_names(citations: &[Citation]) -> Vec<String> {
    citations.iter()
        .filter(|citation| matches!(citation.authority, Authority::Statute | Authority::Constitution))
        .flat_map(|citation| {
            let inferred = short_forms::infer(&citation.full_span.text, crate::Authority::Statute);
            citation.style.iter().map(|style| style.text.clone())
                .chain(citation.explicit_short_name.clone()).chain(citation.short_name.clone()).chain(inferred)
                .map(|name| name.trim().trim_end_matches([',', '.', ';', ':']).to_owned())
                .collect::<Vec<_>>()
        })
        .filter(|name| name.chars().any(char::is_alphabetic))
        .collect()
}

pub(crate) fn for_each_registry_title(text: &str, mut f: impl FnMut(usize, usize)) {
    for (start, end) in SUFFIX_INDEX.find_all(text) {
        f(start, end);
    }
}

/// Byte offsets in `text` where the name of a legal reference ends, each a whole name's end, sorted: a registry's
/// statute title, or one of the names (`cited`, [`cited_names`]) the text's own citations give.
pub fn reference_name_ends(text: &str, cited: &[String]) -> Vec<usize> {
    let own = (!cited.is_empty()).then(|| names(cited.iter().map(String::as_str)));
    let mut ends = REGISTRY.find_iter(text).chain(own.iter().flat_map(|own| own.find_iter(text)))
        .filter(|found| crate::text::whole_words(text, found.start(), found.end()))
        .map(|found| found.end())
        .collect::<Vec<_>>();
    ends.sort_unstable();
    ends.dedup();
    ends
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_index_matches_registry_dfa() {
        let samples = [
            "under the Income Tax Act, the Canada Business Corporations Act, and the Bee Act",
            "Code civil du Québec (L.Q., c. 64), the Charter, and the Criminal Code",
            "Federal Interpretation Act vs Interpretation Act and BANK ACT in Ontario",
            "Autorité ontarienne de réglementation des services financiers (Loi de 2016 sur l') et al.",
        ];
        for sample in samples {
            let dfa: Vec<(usize, usize)> = REGISTRY
                .find_iter(sample)
                .filter(|m| crate::text::whole_words(sample, m.start(), m.end()))
                .map(|m| (m.start(), m.end()))
                .collect();
            let suffix = SUFFIX_INDEX.find_all(sample);
            assert_eq!(suffix, dfa, "mismatch on: {sample}");
        }
    }
}
