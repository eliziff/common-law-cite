use legal_citations_data as _;

use legal_citations::{extract, format, source, Options};

#[test]
fn arbitrary_unicode_and_broken_punctuation_never_panic() {
    let nasty_inputs = [
        "",
        " \t\n\r\u{00a0}\u{200b}\u{feff}",
        "(((([[[[{{{{“““\"\"\"'''''",
        ")))) ]]]] }}}} ””” \"\"\" ;;; ::: ...",
        "R. v. 💀, [2020] 1 SCR 100 at paras 1–999999999999999999999999999999;",
        "Été à Québec c. Société d’État, 2020 QCCA 123 (CanLII) [« Court »], online: <https://example.com/a\u{200b}b>",
        "123 F.3d at 456 (citing Id. at § 1983(a)(b)(c) and supra note 99999999999999999999);",
        &"(".repeat(300),
        &"2016 SCC 27; ".repeat(80),
        "Cap 99999Z, 2020 Rev Ed, s 1(2)(a)-(z); 2016 (4) SA 1 (CC) [1]-[9999999999]",
    ];

    for input in nasty_inputs {
        let citations = extract(input, &Options::default());
        for citation in &citations {
            assert!(input.is_char_boundary(citation.span.start));
            assert!(input.is_char_boundary(citation.span.end));
            assert!(citation.span.start <= citation.span.end);
            assert!(citation.span.end <= input.len());
            assert!(input.is_char_boundary(citation.full_span.start));
            assert!(input.is_char_boundary(citation.full_span.end));
            assert!(citation.full_span.start <= citation.full_span.end);
            assert!(citation.full_span.end <= input.len());
            let _ = format::full(citation, format::Style::default());
        }
        let split = source::split(input, true, &["ca".into()]);
        for part in &split.parts {
            assert!(input.is_char_boundary(part.start));
            assert!(input.is_char_boundary(part.end));
            assert!(part.start <= part.end && part.end <= input.len());
        }
    }
}

#[test]
fn unicode_boundary_slices_never_panic() {
    let inputs = [
        "100 F.3d 10 (1996); 100 F.3d 20 (1997). Plaintiff’s claim in 100 F.3d at 15, §\u{00a0}4.",
        "“Alpha” v. “Beta”, 2023 SCC OnLine Del 12; “Alpha”’s view, cited above, at §\u{00a0}9.",
        "Doe v. Roe, 456 SCRA 1 (Rollo at 3). Id. at 2—see “Note’s Title”, supra.",
        "Author Name\u{00a0}, Title (2020) [2020] UKSC 1; Foo v Bar\u{00a0}, [2021] 1 SCR 5.",
    ];
    for text in inputs {
        let opts = Options { resolve: true, ..Options::default() };
        let citations = extract(text, &opts);
        for c in citations {
            assert!(text.is_char_boundary(c.span.start) && text.is_char_boundary(c.span.end));
            assert!(text.is_char_boundary(c.full_span.start) && text.is_char_boundary(c.full_span.end));
        }
    }
}
