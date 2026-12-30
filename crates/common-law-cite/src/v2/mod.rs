//! Clean-sheet v2 citation engine (`lex` -> `vocab` -> `parse` -> `link` -> `project`).

pub mod identity;
pub mod ir;
pub mod lex;
pub mod link;
pub mod parse;
pub mod project;
pub mod vocab;

use crate::model::Citation;
use crate::Options;

/// Force-initialize the v2 vocabulary once (analogous to `crate::warm`).
pub fn warm_v2() {
    let _ = vocab::vocab();
}

thread_local! {
    static V2_SCRATCH: std::cell::RefCell<link::Scratch> = std::cell::RefCell::new(link::Scratch::new());
}

/// Run a closure with a thread-local reusable [`link::Scratch`] arena (zero steady-state allocs).
pub(crate) fn with_tls_scratch<R>(f: impl FnOnce(&mut link::Scratch) -> R) -> R {
    V2_SCRATCH.with(|cell| f(&mut cell.borrow_mut()))
}

/// Extract citations with optional linking (`find::find` / `find::find_occurrences`).
pub fn extract_v2(text: &str, options: &Options) -> Vec<Citation> {
    let opts = Options { resolve: false, ..options.clone() };
    with_tls_scratch(|scratch| link::extract_into(text, &opts, scratch).project_citations())
}

/// Reference occurrences with their inline marker preserved (`find::find_references`).
pub fn extract_references_v2(text: &str) -> Vec<Citation> {
    let opts = Options { resolve: false, forms: Some(vec![crate::Form::Ibid, crate::Form::Supra]), ..Options::default() };
    with_tls_scratch(|scratch| link::extract_into(text, &opts, scratch).project_citations())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_a_paragraph_start_and_nz_rules() {
        let opts = Options { resolve: true, ..Options::default() };
        let nz = crate::extract("New Zealand. High Court Rule 4.24 (HCR 4.24). DCR 4.24. HCR 4.27(g).", &opts);
        assert_eq!(nz.len(), 3);
        assert_eq!(nz[2].antecedent, Some(0));

        let def = crate::extract("Defence (Special Undertakings) Act 1952 (Cth).\n\nDefence Act 1990 (New Zealand).", &opts);
        assert_eq!(def.len(), 2);
        assert!(def[1].span.text.contains("Defence Act 1990"));
    }
}
