//! The calls legal-citations-model declares (its `engine` module), defined: a crate reading citations through the model
//! compiles against it alone, and the program running it links this crate.
use crate::{Citation, Options};
use std::ops::Range;

#[no_mangle]
pub fn __legal_citations_extract_unresolved(text: &str) -> Vec<Citation> {
    crate::extract(text, &Options { resolve: false, parallel: false, ..Default::default() })
}
#[no_mangle]
pub fn __legal_citations_find_occurrences(text: &str) -> Vec<Citation> { crate::find::find_occurrences(text, &Options::default()) }
#[no_mangle]
pub fn __legal_citations_find_occurrence_spans(text: &str) -> Vec<(Range<usize>, Range<usize>)> {
    crate::find::find_occurrences(text, &Options::default())
        .into_iter()
        .map(|citation| (citation.full_span.start..citation.full_span.end, citation.span.start..citation.span.end))
        .collect()
}
#[no_mangle]
pub fn __legal_citations_find_references(text: &str) -> Vec<Citation> { crate::find::find_references(text) }
#[no_mangle]
pub fn __legal_citations_canadian_report_start(text: &str) -> Option<u32> { crate::cues::canadian_report_start(text) }
#[no_mangle]
pub fn __legal_citations_is_counter_noun(word: &str) -> bool { crate::cues::is_counter_noun(word) }
#[no_mangle]
pub fn __legal_citations_layout_has_citation_cue(text: &str) -> bool { crate::cues::layout_has_citation_cue(text) }
#[no_mangle]
pub fn __legal_citations_layout_is_citation_continuation(text: &str) -> bool { crate::cues::layout_is_citation_continuation(text) }
#[no_mangle]
pub fn __legal_citations_layout_protected_spans(text: &str) -> Vec<Range<usize>> { crate::cues::layout_protected_spans(text) }
#[no_mangle]
pub fn __legal_citations_layout_has_citation_signal(text: &str) -> bool { crate::cues::layout_has_citation_signal(text) }
#[no_mangle]
pub fn __legal_citations_is_citation_shaped_tail(text: &str) -> bool { crate::cues::is_citation_shaped_tail(text) }
