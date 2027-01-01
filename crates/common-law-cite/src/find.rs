//! Public discovery facade backed directly by `v2`.

use crate::model::Citation;
use crate::Options;
use std::ops::Range;

pub(crate) type Hit = Range<usize>;

/// Every citation in document order (unresolved).
pub fn find(text: &str, options: &Options) -> Vec<Citation> {
    let opts = Options { resolve: false, ..options.clone() };
    crate::v2::with_tls_scratch(|s| crate::v2::link::extract_into(text, &opts, s).project_citations())
}

/// Reference occurrences with their inline marker preserved (`Ibid`, `Supra`).
pub fn find_references(text: &str) -> Vec<Citation> {
    let opts = Options { resolve: false, forms: Some(vec![crate::Form::Ibid, crate::Form::Supra]), ..Options::default() };
    crate::v2::with_tls_scratch(|s| crate::v2::link::extract_into(text, &opts, s).project_citations())
}

/// Footnote cross-references (`supra note 4`, `infra footnote 12`, `(n 6)`, `note 11 ci-dessus`).
pub fn note_references(text: &str) -> Vec<crate::model::NoteReference> {
    crate::v2::parse::reference::note_references(text)
}

/// Raw core citation spans for `excerpt.rs` (reuses thread-local v2 buffers).
pub(crate) fn citation_hits(value: &str) -> Vec<Hit> {
    crate::v2::with_tls_scratch(|s| {
        let scan = crate::v2::lex::DocScan::scan_with_bufs(value, crate::v2::lex::SimdMode::Auto, &mut s.scan_bufs);
        crate::v2::parse::parse_all_into(&scan, &Options::default(), &mut s.parsed);
        scan.recycle(&mut s.scan_bufs);
        s.parsed.cites.iter().map(|c| c.span.range()).collect()
    })
}

/// Fast check whether `text` contains at least one core citation.
pub fn has_citation(text: &str) -> bool {
    !citation_hits(text).is_empty() || crate::v2::identity::extract_parties(text).is_some()
}
