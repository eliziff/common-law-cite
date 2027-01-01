//! Reference, short-form, ibid, supra, signal, and note-reference extraction tests.

use super::downstream_common::{by_span, ext as cite};
use common_law_cite::find::note_references;
use common_law_cite::{extract, Form, NoteDirection, NoteRange, Options, UnitKind, UnitRange};
use common_law_cite_data as _;

#[test]
fn dynamic_case_name_reference_scaling() {
    for count in [0, 7, 48] {
        let mut text = String::from("R v Jordan, 2016 SCC 27. ");
        for i in 0..count {
            let (first, last) = (char::from(b'A' + i % 26), char::from(b'A' + i / 26));
            text.push_str(&format!("R v Kingston{first}{last}, 2020 SCC {}. ", i + 1));
        }
        text.push_str("Jordan at para 12. R v Jordan, 2016 SCC 27. Jordan at para 15.");
        let refs: Vec<_> = cite(&text).into_iter().filter(|c| c.form == Form::Reference).map(|c| c.extent.text).collect();
        assert_eq!(refs, ["Jordan at para 12", "Jordan at para 15"]);
    }
}

#[test]
fn note_references_and_directions() {
    let text = "Smith, supra note 4; see infra, footnote 12; op. cit. note 3; See also footnote 7; \
        Jordan, above n 5; below n 9; Jordan (n 6); voir la note 11 ci-dessus; note 13 ci-dessous; supra notes 14.";
    assert_eq!(note_references(text).into_iter().map(|r| (r.note, r.direction)).collect::<Vec<_>>(), [
        (4, NoteDirection::Back), (12, NoteDirection::Forward), (3, NoteDirection::Back), (7, NoteDirection::Unspecified),
        (5, NoteDirection::Back), (9, NoteDirection::Forward), (6, NoteDirection::Back), (11, NoteDirection::Back),
        (13, NoteDirection::Forward), (14, NoteDirection::Back)]);

    let sample = "Supra, note 4; infra footnotes 12; op cit, footnote 3; SEE ALSO FOOTNOTE 7; \
        see footnote 8; supra note 1234; the notes 5 were taken; \
        voir note 15; voir aussi note 16; voir aussi la note 17; note 18 supra; notes 19 infra; \
        see, n. 20; supra nn. 21; infra fns. 22; see N25million.";
    let found = note_references(sample);
    assert_eq!(found.iter().map(|r| (r.note, r.direction)).collect::<Vec<_>>(), [
        (4, NoteDirection::Back), (12, NoteDirection::Forward), (3, NoteDirection::Back),
        (7, NoteDirection::Unspecified), (8, NoteDirection::Unspecified), (1234, NoteDirection::Back),
        (15, NoteDirection::Unspecified), (16, NoteDirection::Unspecified), (17, NoteDirection::Unspecified),
        (18, NoteDirection::Back), (19, NoteDirection::Forward), (20, NoteDirection::Unspecified),
        (21, NoteDirection::Back), (22, NoteDirection::Forward)]);
}

#[test]
fn note_at_ibids_and_caption_suppression() {
    let chunks = [
        "1 Gard Marine and Energy Ltd v China National Chartering Co Ltd (The Ocean Victory) [2017] UKSC 35.",
        "2 At [148].", "3 At [112]–[115] per Lamer CJ. At [117].", "4 At 473–474 per North J.", "42 At trial, Dr Zelas testified.",
    ];
    let (mut off, mut nz_text, mut nz_notes) = (0usize, String::new(), Vec::new());
    for (i, chunk) in chunks.iter().enumerate() {
        let number = if i == 4 { 42 } else { (i + 1) as u32 };
        nz_notes.push(NoteRange { number, start: off, end: off + chunk.len(), sequence: 0, anchor: None });
        nz_text.push_str(chunk);
        nz_text.push('\n');
        off = nz_text.len();
    }
    let note_cites = extract(&nz_text, &Options { resolve: true, notes: Some(nz_notes), ..Options::default() });
    let gard = by_span(&note_cites, "[2017] UKSC 35");
    assert_eq!(gard.explicit_short_name.as_deref(), Some("The Ocean Victory"));
    for exp in ["At [148]", "At [112]–[115]", "At [117]", "At 473–474"] {
        let ibid = by_span(&note_cites, exp);
        assert_eq!((ibid.form, ibid.antecedent, ibid.pinpoints[0].span.text.as_str()),
            (Form::Ibid, Some(gard.index), &exp[3..]), "{exp}");
    }
    assert!(!note_cites.iter().any(|c| c.core().text.contains("At trial")), "At trial must not be matched as ibid");

    let caption = "R v Jordan, 2016 SCC 27.";
    for reference in ["Ibid.", "Jordan, supra."] {
        let text = format!("{caption}\n\n{reference}");
        let cs = extract(&text, &Options {
            resolve: true, units: Some(vec![UnitRange { start: 0, end: caption.len(), kind: UnitKind::Caption }]),
            ..Options::default()
        });
        assert!(cs.len() == 1 && cs[0].core().start >= caption.len() && cs[0].antecedent.is_none());
        let refs = extract(&text, &Options { resolve: true, forms: Some(vec![cs[0].form]), ..Options::default() });
        assert!(refs.len() == 1 && refs[0].antecedent == Some(0));
    }

    // Appellate headers must suppress the court's own neutral citation while keeping appealed/prior neutral citations.
    let appeal_hdr = "COURT OF APPEAL FOR BRITISH COLUMBIA\nCitation: Shoolestani v. Ichikawa\n2018 BCCA 155\n\n\
        On appeal from: An order of the Supreme Court of British Columbia, dated\n\
        October 7, 2016 (Shoolestani v. Ichikawa, 2016 BCSC 1892,\nVancouver Registry S151691).\n\
        Supplementary Reasons to Paterson v. Burgess, 2017 BCCA 298.\nOral Reasons for Judgment\n[1] The appeal is dismissed.";
    let hdr_cites = extract(appeal_hdr, &Options::default());
    let spans: Vec<&str> = hdr_cites.iter().map(|c| c.core().text.as_str()).collect();
    assert!(!spans.contains(&"2018 BCCA 155"), "own header neutral should be suppressed: {spans:?}");
    assert!(spans.contains(&"2016 BCSC 1892"), "wrapped On appeal from citation must be preserved: {spans:?}");
    assert!(spans.contains(&"2017 BCCA 298"), "prior supplementary reasons citation must be preserved: {spans:?}");
}
