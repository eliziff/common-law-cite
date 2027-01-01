//! Legislation, constitution, treaty, and parliamentary extraction tests.

use super::downstream_common::{ext as cite, ext_one as one, ext_res, pin, pin_of, pins, style_of};
use common_law_cite::{extract, Form, NoteRange, Options, PinpointKind};
use common_law_cite_data as _;

#[derive(serde::Deserialize)]
struct LegFx {
    pin_cases: Vec<(String, String, Vec<[String; 2]>)>, rule_cases: Vec<[String; 3]>,
    tails: Vec<String>, cap_cases: Vec<[String; 3]>, def_cases: Vec<[String; 4]>, prose_empty: Vec<String>,
}
fn leg_fx() -> LegFx { serde_json::from_str(include_str!("fixtures/extract_legislation.json")).unwrap() }

#[test]
fn legislation_fixture_tables_and_notes() {
    use PinpointKind::*;
    let fx = leg_fx();
    for (text, title, expected) in &fx.pin_cases {
        let expected: Vec<_> = expected.iter().map(|[k, v]| pin(match k.as_str() {
            "Article" => Article, "Section" => Section, "Subsection" => Subsection, "Clause" => Clause,
            "Paragraph" => Paragraph, "Regulation" => Regulation, "Rule" => Rule, "Part" => Part, _ => Order,
        }, v)).collect();
        let c = one(text);
        assert_eq!((style_of(&c), pins(&c)), (Some(title.as_str()), expected), "{text}");
        for v in &c.pinpoints { assert_eq!(&text[v.span.start..v.span.end], v.span.text); }
    }
    for [text, title, pin_text] in &fx.rule_cases {
        let c = one(text);
        assert_eq!((style_of(&c), pin_of(&c), c.pinpoints.is_empty()),
            (Some(title.as_str()), Some(pin_text.as_str()), false), "{text}");
    }
    for tail in &fx.tails {
        let text = format!("Section 12 of the Act applies. {tail}");
        let got: Vec<_> = cite(&text).into_iter().map(|c| c.extent.text).collect();
        assert_eq!(got, ["Section 12 of the Act"], "{text}");
    }
    for [name, chapter, short] in &fx.cap_cases {
        let c = one(&format!("See {name} ({chapter}) {short}."));
        assert_eq!((style_of(&c), c.core().text.as_str(), c.extent.text.as_str(),
             c.short_def.as_ref().map(|s| s.text.as_str())),
            (Some(name.as_str()), chapter.as_str(), format!("{name} ({chapter}) {short}").as_str(), Some(short.as_str())));
    }
    for [unit, title, def, name] in &fx.def_cases {
        let text = format!("Under {unit} 4 of the {title} {def}. See {unit} 8 of the {name}.");
        let cs = ext_res(&text);
        assert_eq!(cs.len(), 2, "{text}: {cs:#?}");
        assert_eq!((cs[0].form, cs[0].core().text.as_str(), pin_of(&cs[0]),
             cs[0].short_def.as_ref().map(|s| s.text.as_str()), cs[0].explicit_short_name.as_deref()),
            (Form::Full, title.as_str(), Some(format!("{unit} 4").as_str()), Some(def.as_str()), Some(name.as_str())), "{text}");
        assert_eq!((style_of(&cs[1]), pin_of(&cs[1]), cs[1].antecedent),
            (Some(name.as_str()), Some(format!("{unit} 8").as_str()), Some(cs[0].index)), "{text}");
    }
    for prose in &fx.prose_empty { assert!(cite(prose).is_empty(), "{prose}"); }

    let notes_text = "Fanti v Boto [2008] ZACC 12 (hereafter the Fanti case).\nId at para 5.\nSupra fn 1.\nId fn 12.";
    let notes = [(1, 0, 55), (2, 56, 69), (3, 70, 81), (4, 82, 91)]
        .into_iter().map(|(number, start, end)| NoteRange { number, start, end, sequence: 0, anchor: None }).collect();
    let fn_cites = extract(notes_text, &Options { resolve: true, notes: Some(notes), ..Options::default() });
    assert_eq!((fn_cites[1].form, fn_cites[1].antecedent, fn_cites[2].form, fn_cites[2].fields.note,
         fn_cites[2].antecedent, fn_cites[3].form, fn_cites[3].antecedent),
        (Form::Ibid, Some(0), Form::Supra, Some(1), Some(0), Form::Ibid, Some(0)));
}
