//! Extraction stages (find, classify, metadata) through `extract`.

use super::downstream_common::{ext as cite, ext_one as one, pins, range, run_fixtures, style_of};
use common_law_cite::{Form, PinpointKind};
use common_law_cite_data as _;

#[test]
fn presence_utf8_offsets_and_excerpt_classification() {
    assert!(!common_law_cite::has_citation("no citation here at all"));
    assert!(common_law_cite::has_citation("R. v. Jordan, 2016 SCC 27"));
    assert!(common_law_cite::has_citation("Éditions Écosociété Inc. v. Banro Corp."));

    let off = one("🦫 Éditions Écosociété Inc. v. Banro Corp., 2012 SCC 18 at para 7");
    assert_eq!((off.full_span.start, off.span.start, style_of(&off), off.pinpoints[0].first.as_str()),
        ("🦫 ".len(), "🦫 Éditions Écosociété Inc. v. Banro Corp., ".len(),
         Some("Éditions Écosociété Inc. v. Banro Corp."), "7"));

    let refs = cite("🦫 Ibid at para 7; Smith, supra note 4 at pp. 10-11.");
    assert_eq!((refs.len(), refs[0].form, refs[0].span.start, refs[0].pinpoints[0].first.as_str(),
         refs[1].form, refs[1].fields.note, pins(&refs[1])),
        (2, Form::Ibid, "🦫 ".len(), "7", Form::Supra, Some(4), vec![range(PinpointKind::Page, "10", "11")]));

    use common_law_cite::excerpt::classify_citator_excerpt;
    assert_eq!(classify_citator_excerpt(
        "R v Oakes, [1986] 1 SCR 103; R v Jordan, 2016 SCC 27; R v Grant, 2009 SCC 32; R v Mann, 2004 SCC 52."
    ).kind, "authority_list");
    assert_eq!(classify_citator_excerpt(
        "The court considered whether the delay was unreasonable in the circumstances of the case, \
        and it held that the trial judge was right to stay the proceedings."
    ).kind, "prose");
    assert_eq!(classify_citator_excerpt("too short").kind, "insufficient");
}

#[test]
fn extract_fixture_suite() { run_fixtures(include_str!("fixtures/extract.json")); }
