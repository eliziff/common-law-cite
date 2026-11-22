//! Cheap citation cues for layout heuristics: whether a line carries,
//! continues or signals a citation, and which spans' digits are citation text
//! rather than note labels.
//!
//! The grammar is the corpus `cue.*` family, read with its own defs.

use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar, MatchGrammar};
use crate::text::DIGITS;
use std::ops::Range;
use std::sync::LazyLock;

/// Legal Structure's partial SCR/RCS page cue for printed pagination.
pub fn canadian_report_start(text: &str) -> Option<u32> {
    static REPORT: LazyLock<CompiledGrammar> = LazyLock::new(||
        legal_grammar::compile_table_entry("header.scr.start-page").unwrap());
    REPORT.captures(text).expect("SCR first-page cue")?
        .name("page")?.as_str().parse().ok()
}

/// SCR/RCS running-head evidence. The caller selects the
/// opening PDF lines; citation identity and reporter spelling stay here.
pub fn matches_reporter_header(text: &str, citations: &[crate::Citation]) -> bool {
    static REPORTER: LazyLock<CompiledGrammar> = LazyLock::new(||
        legal_grammar::compile_ecmascript_backtracking_table_entry("header.scr.reporter").unwrap());
    static PAGE: LazyLock<CompiledGrammar> = LazyLock::new(||
        legal_grammar::compile_ecmascript_backtracking_table_entry("header.scr.page").unwrap());
    citations.iter().filter(|citation| citation.form == crate::Form::Full
        && !citation.is_ambiguous() && citation.fields.reporter_id.as_deref() == Some("scr"))
        .any(|citation| {
            let fields = &citation.fields;
            REPORTER.captures_iter(text).any(|matched| {
                let matched = matched.expect("SCR running-head reporter");
                matched.name("volume").map(|value| value.as_str()) == fields.volume.as_deref()
                    && fields.year.as_deref().is_none_or(|year|
                        matched.name("year").is_some_and(|value| value.as_str() == year))
            }) && PAGE.captures_iter(text).any(|matched|
                matched.expect("SCR running-head page").name("page").map(|value| value.as_str()) == fields.page.as_deref())
        })
}

/// Original legal-pdf-support abbreviation spelling rules, including editions,
/// punctuation, apostrophes and spaced capital abbreviations.
/// A cue grammar, read with its table's defs.
fn layout_cue(id: &str) -> CompiledEcmascriptGrammar {
    legal_grammar::compile_rust_table_entry(id).unwrap_or_else(|error| panic!("{error}"))
}

static LAYOUT_CITATION: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| layout_cue("cue.citation"));
static LAYOUT_CONTINUATION: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| layout_cue("cue.continuation"));
static LAYOUT_PROTECTED: LazyLock<[CompiledEcmascriptGrammar; 6]> = LazyLock::new(|| {
    [
        "cue.protected.reporter", "cue.protected.neutral", "cue.protected.statute",
        "cue.protected.journal", "cue.protected.pinpoint", "cue.protected.code",
    ].map(layout_cue)
});
static LAYOUT_SIGNAL_CASED: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| layout_cue("cue.signal.cased"));
static LAYOUT_SIGNAL_FOLDED: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| layout_cue("cue.signal.folded"));
static CITATION_TAIL: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| layout_cue("cue.citation-tail"));
static COUNTER_NOUN: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| layout_cue("cue.counter-noun"));

/// Whether a line carries or starts a legal citation: a reference or pinpoint word, a signal, a versus token, a court
/// code, a report series, a bracketed or parenthesized year, or a U.S. Code section. The frozen PDF layout cue uses the
/// original table: registry additions are valid citations, but a broader cue here can hide a document heading.
pub fn layout_has_citation_cue(text: &str) -> bool {
    LAYOUT_CITATION.is_match(text) || LAYOUT_PROTECTED[5].is_match(text)
}

/// Whether a line opens with a report series, continuing a citation broken
/// across lines (`S.C.R. 631`).
pub fn layout_is_citation_continuation(text: &str) -> bool {
    LAYOUT_CONTINUATION.is_match(text)
}

/// The byte spans of citation text whose digits must not be read as footnote
/// markers: report, neutral and CanLII citations, statute chapters,
/// periodical blocks, pinpoints and U.S. Code sections, grouped by kind in
/// that order, each the span its grammar reads.
pub fn layout_protected_spans(text: &str) -> Vec<Range<usize>> {
    LAYOUT_PROTECTED.iter().flat_map(|grammar| {
        // Each search starts where the last span ends: a match reads the character on either side of its span.
        let mut spans: Vec<Range<usize>> = Vec::new();
        while let Some(captures) = grammar.captures_at(text, spans.last().map_or(0, |span| span.end)) {
            spans.push(captures.name("span").expect("protected span capture").range());
        }
        spans
    }).collect()
}

/// A report citation of any abbreviation McGill's inventory lists, each written loosely as
/// [`legal_grammar::abbreviation_pattern`] reads it.
static INVENTORY_CITATION: LazyLock<MatchGrammar> = LazyLock::new(|| {
    let abbreviations: Vec<String> = serde_json::from_slice(legal_grammar::data("mcgill-inventory.json"))
        .expect("McGill abbreviation inventory");
    let reporters = abbreviations.iter().filter(|value| value.starts_with(|first: char| first.is_ascii_uppercase()))
        .map(|value| legal_grammar::abbreviation_pattern(value)).collect::<Vec<_>>().join("|");
    MatchGrammar::new(&legal_grammar::fill_table_entry("cue.reporter-inventory", "inventory_reporters", &reporters)
        .expect("citation grammar")).expect("reporter inventory grammar")
});

/// Builds the layout cues' grammars before a document needs them.
pub fn warm_layout() {
    let sample = "See Smith v Jones (1998), 40 OR (3d) 1 at para 4; RSC 1985, c B-3, s 2.";
    let _ = layout_has_citation_cue(sample);
    let _ = layout_is_citation_continuation(sample);
    let _ = layout_protected_spans(sample);
    let _ = layout_has_citation_signal(sample);
    let _ = is_citation_shaped_tail(sample);
    LazyLock::force(&INVENTORY_CITATION);
}

/// Whether text (after NFKC normalization) holds a citation signal: a
/// neutral, report or statute citation, a two-party case name, a section,
/// paragraph or page pinpoint, `supra note`/`ibid`, or a periodical block.
pub fn layout_has_citation_signal(text: &str) -> bool {
    let normalized = crate::text::plain_typography(text);
    if LAYOUT_SIGNAL_CASED.is_match(&normalized) || LAYOUT_SIGNAL_FOLDED.is_match(&normalized) {
        return true;
    }
    DIGITS.find_iter(&normalized).take(2).count() >= 2 && INVENTORY_CITATION.is_match(&normalized)
}

/// Whether the text after a candidate note marker reads as the rest of a
/// citation (` SCR 631`), so the digit before it is not a marker.
pub fn is_citation_shaped_tail(text: &str) -> bool {
    CITATION_TAIL.is_match(text)
}

/// Whether a word counts the number after it (`note 12`, `para 5`, `Figure 3`).
pub fn is_counter_noun(word: &str) -> bool {
    COUNTER_NOUN.is_match(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINES: [&str; 16] = [
        "R v Jordan, 2016 SCC 27 at para 5",
        "[2016] 1 SCR 631",
        "(1994) 117 DLR (4th) 577",
        "Criminal Code, RSC 1985, c C-46, s 718",
        "42 U.S.C. § 1983",
        "Ibid at 7.",
        "Smith, supra note 4",
        "the Court of Appeal for Ontario",
        "INTRODUCTION",
        "Background and Facts",
        "S.C.R. 631, 12 C.C.C. (3d) 1",
        "(2019) 97 Can Bar Rev 1",
        "Tuesday afternoon we ate",
        "à la p. 45",
        "2020 ONSC 1234; 2021 QCCA 5",
        "12 All ER 5",
    ];

    #[test]
    fn cues_keep_every_legacy_cue() {
        for line in LINES {
            let prose = ["the Court of Appeal for Ontario", "INTRODUCTION", "Background and Facts", "Tuesday afternoon we ate"].contains(&line);
            assert_eq!(layout_has_citation_cue(line), !prose, "{line}");
        }
        assert!(layout_has_citation_cue("R. v. Jordan"));
        assert!(layout_has_citation_cue("see 42 U.S.C. § 1983"));
        assert!(!layout_has_citation_cue("Tuesday afternoon we ate"));
        assert!(layout_has_citation_cue("2020 BCSC 5 and 2019 NSCA 7"));
    }

    #[test]
    fn continuation_lines_open_with_a_report_series() {
        assert!(layout_is_citation_continuation("S.C.R. 631"));
        assert!(layout_is_citation_continuation("  D.L.R. (4th) 577"));
        assert!(layout_is_citation_continuation("P.2d 456"));
        assert!(layout_is_citation_continuation("N.R. 1"));
        assert!(!layout_is_citation_continuation("The court held"));
    }

    #[test]
    fn protected_spans_cover_citation_digits_in_bytes() {
        let text = "🦫 R v Jordan, 2016 SCC 27, [2016] 1 SCR 631 at paras 20-25; RSC 1985, c C-46; 42 U.S.C. § 1983.";
        let spans = layout_protected_spans(text);
        let texts = spans.iter().map(|span| &text[span.clone()]).collect::<Vec<_>>();
        assert!(texts.contains(&"[2016] 1 SCR 631"), "{texts:?}");
        assert!(texts.contains(&"2016 SCC 27"), "{texts:?}");
        assert!(texts.contains(&"RSC 1985, c C-46"), "{texts:?}");
        assert!(texts.contains(&"paras 20-25"), "{texts:?}");
        assert!(texts.contains(&"42 U.S.C. § 1983"), "{texts:?}");
        assert!(layout_protected_spans("no digits here").is_empty());
        assert!(layout_protected_spans("footnote 12 only").is_empty());
    }

    #[test]
    fn citation_signals_normalize_and_use_the_registry() {
        assert!(layout_has_citation_signal("R v Jordan, 2016 SCC 27"));
        assert!(layout_has_citation_signal("[2016] 1 S.C.R. 631"));
        assert!(layout_has_citation_signal("Smith v. Jones"));
        assert!(layout_has_citation_signal("Ibid."));
        assert!(layout_has_citation_signal("RSC 1985, c C-46"));
        assert!(layout_has_citation_signal("at\u{a0}p.\u{a0}45"));
        assert!(layout_has_citation_signal("(1990) 71 OR (2d) 725"));
        // A McGill report series outside the legacy token table.
        assert!(layout_has_citation_signal("(1985) 12 Admin LR 5"));
        assert!(!layout_has_citation_signal("the parties met twice in 2019"));
    }

    #[test]
    fn tails_short_forms_and_counter_nouns() {
        assert!(is_citation_shaped_tail(" SCR 631"));
        assert!(!is_citation_shaped_tail(" the court held"));
        assert!(is_counter_noun("paras"));
        assert!(is_counter_noun("Figures"));
        assert!(!is_counter_noun("court"));
    }
}
