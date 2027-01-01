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
    assert_eq!((off.extent.start, off.core().start, style_of(&off), off.pinpoints[0].first.as_str()),
        ("🦫 ".len(), "🦫 Éditions Écosociété Inc. v. Banro Corp., ".len(),
         Some("Éditions Écosociété Inc. v. Banro Corp."), "7"));

    let refs = cite("🦫 Ibid at para 7; Smith, supra note 4 at pp. 10-11.");
    assert_eq!((refs.len(), refs[0].form, refs[0].core().start, refs[0].pinpoints[0].first.as_str(),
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

#[test]
fn parenthesized_neutral_and_lowercase_list_item_after_neutral() {
    use common_law_cite::{extract, Format, Options};

    // Parenthesized neutral citations must not be treated as parenthesized-year reporters.
    for (text, want_key) in [
        ("The Court dismissed the application (2017 FC 917).", "4:neutral:2017:fc:917"),
        ("La Cour a rejeté la demande (2017 CF 917).", "4:neutral:2017:fc:917"),
        ("The Supreme Court held (2017 SCC 123) that...", "4:neutral:2017:scc:123"),
    ] {
        let cites = extract(text, &Options::default());
        assert_eq!(cites.len(), 1, "expected 1 cite in {text:?}, got {cites:?}");
        assert_eq!(cites[0].format, Some(Format::Neutral), "expected neutral format for {text:?}");
        assert_eq!(cites[0].key.as_deref(), Some(want_key), "unexpected key for {text:?}");
    }

    // Genuine bracketed/parenthesized-year reporters still parse as reporters.
    let rep = extract("Smith v. Jones, [2001] 2 FC 123 and (2017) 5 SCC 10.", &Options::default());
    assert_eq!(rep.len(), 2);
    assert_eq!(rep[0].format, Some(Format::Reporter));
    assert_eq!(rep[1].format, Some(Format::Reporter));

    // Lowercase enumerated list markers like `(a)` after a neutral cite are not court divisions.
    let list = extract("Tracey v. Canada (Attorney General), 2015 FC 1300\n(a) Constitutional issues", &Options::default());
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].format, Some(Format::Neutral));
    assert_eq!(list[0].key.as_deref(), Some("4:neutral:2015:fc:1300"));
    assert_eq!(list[0].core().text, "2015 FC 1300");
}
