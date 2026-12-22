use legal_citations_data as _;
use super::downstream_common::{annotate, annotate_source};
use legal_citations::annotate::{citation_annotations, Annotation, Extent, Unbalanced};
use legal_citations::clean::{clean, Cleaned, Step};
use legal_citations::{Authority, Form, Span};

fn crange(cleaned: &Cleaned, needle: &str) -> std::ops::Range<usize> {
    let start = cleaned.text.find(needle).unwrap_or_else(|| panic!("{needle:?} not in {:?}", cleaned.text));
    start..start + needle.len()
}
fn src_of<'a>(src: &'a str, cleaned: &Cleaned, needle: &str) -> &'a str {
    &src[cleaned.source_range(crange(cleaned, needle)).unwrap()]
}

#[test]
fn clean_steps_and_mapping() {
    let s1 = "<p>Smith &amp; Jones v R&eacute;gie, 2016&nbsp;SCC&#160;27 &#x2014; &bogus; & more</p>";
    let c1 = clean(s1, &[Step::Html]);
    assert_eq!(c1.text, "Smith & Jones v R\u{e9}gie, 2016\u{a0}SCC\u{a0}27 \u{2014} &bogus; & more");
    for (n, e) in [("&", "&amp;"), ("R\u{e9}gie", "R&eacute;gie"), ("2016\u{a0}SCC\u{a0}27", "2016&nbsp;SCC&#160;27")] {
        assert_eq!(src_of(s1, &c1, n), e);
    }
    assert_eq!(clean("<p class=\"a>b\">x <!-- c --> <i>y</i><br/></p>", &[Step::Html]).text, "x  y");
    assert_eq!(clean("a < b and 3<4 but <i>c</i>", &[Step::Html]).text, "a < b and 3<4 but  c");
    let s2 = "R  v\u{a0}\tJordan,\n\n2016   SCC 27";
    let c2 = clean(s2, &[Step::InlineWhitespace]);
    assert_eq!(c2.text, "R v\u{a0} Jordan,\n\n2016 SCC 27");
    assert_eq!(src_of(s2, &c2, "v\u{a0} Jordan"), "v\u{a0}\tJordan");
    assert_eq!(clean(" a \n\n b\u{2003}c ", &[Step::AllWhitespace]).text, " a b c ");
    let s3 = "Signed ______ on _ day\u{200b} of Ju\u{ad}ly\u{feff}";
    let c3 = clean(s3, &[Step::Underscores, Step::ZeroWidth]);
    assert_eq!(c3.text, "Signed  on _ day of July");
    assert_eq!(src_of(s3, &c3, "July"), "Ju\u{ad}ly");
    let s4 = "<p>See  <b>R&nbsp;v   Jordan</b>,\n 2016 SCC 27</p>";
    let c4 = clean(s4, &[Step::Html, Step::AllWhitespace]);
    assert_eq!(c4.text, "See R v Jordan , 2016 SCC 27");
    assert_eq!(src_of(s4, &c4, "2016 SCC 27"), "2016 SCC 27");
    assert_eq!(src_of(s4, &c4, "R v Jordan"), "R&nbsp;v   Jordan");
    let then = clean(s4, &[Step::Html]).then(&[Step::AllWhitespace]);
    assert_eq!((&then.text, then.source_range(0..3)), (&c4.text, c4.source_range(0..3)));
    let id = Cleaned::identity("abc é");
    assert_eq!((id.source_range(1..3), id.source_range(4..6), id.source_range(4..5), id.source_range(2..9)),
        (Some(1..3), Some(4..6), None, None));
    assert_eq!(id.source_offset(id.text.len()), Some(6));
    assert_eq!(id.source_span(&Span { start: 0, end: 3, text: "abc".into() }, "abc é").unwrap().text, "abc");
    for (name, exp) in [
        ("html", Some(Step::Html)), ("xml", Some(Step::Xml)), ("inline_whitespace", Some(Step::InlineWhitespace)),
        ("all_whitespace", Some(Step::AllWhitespace)), ("underscores", Some(Step::Underscores)),
        ("zero_width", Some(Step::ZeroWidth)), ("nope", None),
    ] { assert_eq!(Step::from_name(name), exp); }
}

#[test]
fn annotate_plain_and_html_sources() {
    assert_eq!(annotate("See 2016 SCC 27 and 2015 SCC 5.",
        &[Annotation::new(20, 30, "<a>", "</a>"), Annotation::new(4, 15, "<a>", "</a>")]),
        "See <a>2016 SCC 27</a> and <a>2015 SCC 5</a>.");
    assert_eq!(annotate("abcdef é", &[Annotation::new(0, 4, "[", "]"), Annotation::new(2, 5, "{", "}"),
        Annotation::new(7, 8, "<", ">"), Annotation::new(5, 99, "(", ")")]), "[abcd]{e}f é");
    assert_eq!(annotate("abcd", &[Annotation::new(0, 2, "[", "]"), Annotation::new(2, 4, "(", ")")]), "[ab](cd)");
    let s1 = "<p>See <i>R v Jordan</i>, 2016&nbsp;SCC 27.</p>";
    let c1 = clean(s1, &[Step::Html]);
    let r1 = crange(&c1, "2016\u{a0}SCC 27");
    assert_eq!(annotate_source(s1, &c1, &[Annotation::new(r1.start, r1.end, "<a>", "</a>")], Unbalanced::Skip),
        "<p>See <i>R v Jordan</i>, <a>2016&nbsp;SCC 27</a>.</p>");
    let s2 = "<p>See <i>R v Jordan</i>, 2016 SCC 27.</p>";
    let c2 = clean(s2, &[Step::Html]);
    let r2 = crange(&c2, "R v Jordan , 2016 SCC 27");
    let ann = [Annotation::new(r2.start, r2.end, "<a>", "</a>")];
    for (mode, exp) in [
        (Unbalanced::Unchecked, "<p>See <i><a>R v Jordan</i>, 2016 SCC 27</a>.</p>"),
        (Unbalanced::Skip, "<p>See <a><i>R v Jordan</i>, 2016 SCC 27</a>.</p>"),
        (Unbalanced::Wrap, "<p>See <i><a>R v Jordan</a></i><a>, 2016 SCC 27</a>.</p>"),
    ] { assert_eq!(annotate_source(s2, &c2, &ann, mode), exp); }
    let s3 = "<p>R v <b>Jordan</b>, 2016 SCC 27</p>";
    let c3 = clean(s3, &[Step::Html]);
    let r3 = crange(&c3, "R v  Jordan , 2016 SCC 27");
    assert_eq!(annotate_source(s3, &c3, &[Annotation::new(r3.start, r3.end, "<a>", "</a>")], Unbalanced::Skip),
        "<p><a>R v <b>Jordan</b>, 2016 SCC 27</a></p>");
    let s4 = "<p>R v Jordan,</p><p>2016 SCC 27</p>";
    let c4 = clean(s4, &[Step::Html, Step::AllWhitespace]);
    let r4 = crange(&c4, "R v Jordan, 2016 SCC 27");
    assert_eq!(annotate_source(s4, &c4, &[Annotation::new(r4.start, r4.end, "<a>", "</a>")], Unbalanced::Wrap),
        "<p><a>R v Jordan,</a></p><a></a><p><a>2016 SCC 27</a></p>");
    let text = "R v Jordan, 2016 SCC 27";
    let mut cit = super::downstream_common::cite(0, Form::Full, Authority::Case, &text[12..23], 12).build();
    cit.full_span = Span { start: 0, end: 23, text: text.into() };
    let cs = [cit];
    let core = citation_annotations(&cs, Extent::Core, |_| Some(("<a>".into(), "</a>".into())));
    let full = citation_annotations(&cs, Extent::Full, |_| Some(("<a>".into(), "</a>".into())));
    assert_eq!(annotate(text, &core), "R v Jordan, <a>2016 SCC 27</a>");
    assert_eq!(annotate(text, &full), "<a>R v Jordan, 2016 SCC 27</a>");
    assert!(citation_annotations(&cs, Extent::Full, |_| None).is_empty());
}
