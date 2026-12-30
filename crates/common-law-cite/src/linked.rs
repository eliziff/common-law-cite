//! The calls common-law-cite-model declares (its `engine` module), defined: a crate reading citations through the model
//! compiles against it alone, and the program running it links this crate.
use crate::{Citation, Options};
use std::ops::Range;

#[no_mangle]
pub fn __common_law_cite_extract_unresolved(text: &str) -> Vec<Citation> {
    crate::extract(text, &Options::unresolved())
}
#[no_mangle]
pub fn __common_law_cite_find_occurrence_spans(text: &str) -> Vec<(Range<usize>, Range<usize>)> {
    let opts = Options { resolve: false, ..Options::default() };
    crate::v2::with_tls_scratch(|scratch| {
        crate::v2::link::extract_into(text, &opts, scratch)
            .cites().iter().map(|c| (c.full_span.range(), c.span.range())).collect()
    })
}
#[no_mangle]
pub fn __common_law_cite_find_references(text: &str) -> Vec<Citation> { crate::find::find_references(text) }
#[no_mangle]
pub fn __common_law_cite_canadian_report_start(text: &str) -> Option<u32> { crate::cues::canadian_report_start(text) }
#[no_mangle]
pub fn __common_law_cite_is_counter_noun(word: &str) -> bool { crate::cues::is_counter_noun(word) }
#[no_mangle]
pub fn __common_law_cite_layout_has_citation_cue(text: &str) -> bool { crate::cues::layout_has_citation_cue(text) }
#[no_mangle]
pub fn __common_law_cite_layout_is_citation_continuation(text: &str) -> bool { crate::cues::layout_is_citation_continuation(text) }
#[no_mangle]
pub fn __common_law_cite_layout_protected_spans(text: &str) -> Vec<Range<usize>> { crate::cues::layout_protected_spans(text) }
#[no_mangle]
pub fn __common_law_cite_layout_has_citation_signal(text: &str) -> bool { crate::cues::layout_has_citation_signal(text) }
#[no_mangle]
pub fn __common_law_cite_is_citation_shaped_tail(text: &str) -> bool { crate::cues::is_citation_shaped_tail(text) }
