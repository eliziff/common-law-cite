//! End offsets of statute titles (`statute-titles.txt`), the Charter, and document-cited names.

use crate::{extract, Authority, Citation, Options};
use aho_corasick::{AhoCorasick, MatchKind};
use std::io::Read;
use std::sync::LazyLock;

/// Names cited without their title: "the Charter" is the Canadian Charter of Rights and Freedoms.
const UNTITLED: &[&str] = &["Charter", "Charte"];

static REGISTRY: LazyLock<AhoCorasick> = LazyLock::new(|| {
    let mut titles = String::new();
    flate2::read::GzDecoder::new(legal_grammar::data("statute-titles.txt.gz")).read_to_string(&mut titles).expect("statute titles");
    names(titles.lines().chain(UNTITLED.iter().copied()))
});

fn names<'a>(names: impl IntoIterator<Item = &'a str>) -> AhoCorasick {
    AhoCorasick::builder().kind(Some(aho_corasick::AhoCorasickKind::DFA))
        .match_kind(MatchKind::LeftmostLongest).ascii_case_insensitive(true).build(names).expect("reference names")
}

/// Citator-specific reading.
///
/// When `resolve` is `false`, restricts extraction to full citations without footnote pairing or
/// short-form/reference discovery (so short-form statute mentions are omitted), while keeping all
/// authorities so journal/book spans continue to shadow overlapping false-positive case matches.
/// When `resolve` is `true`, keeps full citations across all authorities and resolves references
/// against them, still skipping footnote auto-pairing on plain judgment text.
pub fn read_citator_citations(text: &str, resolve: bool) -> Vec<Citation> {
    extract(text, &Options {
        resolve, forms: (!resolve).then(|| vec![crate::Form::Full]), notes: Some(Vec::new()), ..Options::default()
    })
}

/// The titles of the statutes `citations` cite, and the short forms the text gives them ("[Charter]", "the CHRA").
pub fn cited_names(citations: &[Citation]) -> Vec<String> {
    citations.iter().filter(|c| matches!(c.authority, Authority::Statute | Authority::Constitution))
        .flat_map(|c| {
            let mut out: Vec<String> = c.style.iter().map(|s| s.text.as_str())
                .chain(c.explicit_short_name.as_deref()).chain(c.short_name.as_deref())
                .map(|s| s.trim().trim_end_matches([',', '.', ';', ':']))
                .filter(|s| !s.is_empty()).map(str::to_owned).collect();
            if let Some(st) = c.style.as_ref() {
                let head = crate::v2::link::norm::strip_leg_title(&st.text);
                if head.split_whitespace().count() >= 3 {
                    let mut buf = [0u8; 16];
                    let n = crate::v2::link::norm::acronym_into(head, &mut buf);
                    if n >= 2 {
                        let acr = std::str::from_utf8(&buf[..n]).unwrap_or("");
                        if let Some(y) = c.fields.year.as_deref() { out.push(format!("{acr} {y}")); }
                        out.push(acr.to_owned());
                    }
                }
            }
            out
        }).filter(|name| name.chars().any(char::is_alphabetic)).collect()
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
