//! Cheap citation cues for layout heuristics using the corpus `cue.*` family.

use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar, StartGrammar};
use std::ops::Range;
use std::sync::LazyLock;

/// Legal Structure's partial SCR/RCS page cue for printed pagination.
pub fn canadian_report_start(text: &str) -> Option<u32> {
    static REPORT: LazyLock<CompiledGrammar> = LazyLock::new(||
        legal_grammar::compile_table_entry("header.scr.start-page").unwrap());
    REPORT.captures(text).expect("SCR first-page cue")?.name("page")?.as_str().parse().ok()
}

/// SCR/RCS running-head evidence from opening PDF lines using citation identity and reporter spelling.
pub fn matches_reporter_header(text: &str, citations: &[crate::Citation]) -> bool {
    static REPORTER: LazyLock<CompiledGrammar> = LazyLock::new(||
        legal_grammar::compile_ecmascript_backtracking_table_entry("header.scr.reporter").unwrap());
    static PAGE: LazyLock<CompiledGrammar> = LazyLock::new(||
        legal_grammar::compile_ecmascript_backtracking_table_entry("header.scr.page").unwrap());
    citations.iter().filter(|c| c.form == crate::Form::Full
        && !c.is_ambiguous() && c.fields.reporter_id.as_deref() == Some("scr"))
        .any(|c| {
            let f = &c.fields;
            REPORTER.captures_iter(text).any(|m| {
                let m = m.expect("SCR running-head reporter");
                m.name("volume").map(|v| v.as_str()) == f.volume.as_deref()
                    && f.year.as_deref().is_none_or(|y| m.name("year").is_some_and(|v| v.as_str() == y))
            }) && PAGE.captures_iter(text).any(|m|
                m.expect("SCR running-head page").name("page").map(|v| v.as_str()) == f.page.as_deref())
        })
}

crate::text::rust_entries! {
    CUE_CITATION => "cue.citation",
    LAYOUT_CONTINUATION => "cue.continuation",
    LAYOUT_SIGNAL_CASED => "cue.signal.cased",
    LAYOUT_SIGNAL_FOLDED => "cue.signal.folded",
    CITATION_TAIL => "cue.citation-tail",
}

static LAYOUT_PROTECTED: LazyLock<[CompiledEcmascriptGrammar; 6]> = LazyLock::new(|| [
    "cue.protected.reporter", "cue.protected.neutral", "cue.protected.statute",
    "cue.protected.journal", "cue.protected.pinpoint", "cue.protected.code",
].map(|id| legal_grammar::compile_rust_table_entry(id).unwrap_or_else(|e| panic!("{e}"))));

/// Report citation of any McGill inventory abbreviation (`{{inventory_reporters}}` folded at build time).
static INVENTORY_CITATION: LazyLock<StartGrammar> = LazyLock::new(|| legal_grammar::compile_match_table_entry("cue.reporter-inventory").expect("reporter inventory grammar"));

/// Whether a line carries or starts a legal citation (uses the frozen layout table).
pub fn layout_has_citation_cue(text: &str) -> bool {
    !text.is_empty() && (CUE_CITATION.is_match(text) || (has_two_digit_runs(text.as_bytes()) && has_code_cue(text.as_bytes()) && LAYOUT_PROTECTED[5].is_match(text)))
}

#[inline]
fn has_code_cue(b: &[u8]) -> bool {
    let has = |u: u8, l: u8| b.contains(&u) || b.contains(&l);
    (has(b'U', b'u') && has(b'S', b's')) || (has(b'C', b'c') && has(b'F', b'f'))
}

/// Whether a line opens with a report series, continuing a broken citation (`S.C.R. 631`).
pub fn layout_is_citation_continuation(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) && LAYOUT_CONTINUATION.is_match(trimmed)
}

fn has_pinpoint_cue(b: &[u8]) -> bool {
    b.iter().enumerate().any(|(i, &c)| {
        if !c.is_ascii_digit() || i < 2 { return false; }
        let prev = b[i - 1];
        if prev >= 0x80 { return true; }
        if !prev.is_ascii_whitespace() { return false; }
        let mut k = i - 1;
        while k > 0 && b[k - 1].is_ascii_whitespace() { k -= 1; }
        if k > 0 && b[k - 1] == b'.' { k -= 1; }
        if k == 0 { return false; }
        match b[k - 1].to_ascii_lowercase() {
            b't' => k >= 2 && b[k - 2].eq_ignore_ascii_case(&b'a') && (k == 2 || !b[k - 3].is_ascii_alphanumeric()),
            b'p' => (k == 1 || !b[k - 2].is_ascii_alphanumeric())
                || (k >= 2 && b[k - 2].eq_ignore_ascii_case(&b'p') && (k == 2 || !b[k - 3].is_ascii_alphanumeric())),
            b's' => (k == 1 || !b[k - 2].is_ascii_alphanumeric())
                || (k >= 2 && b[k - 2].eq_ignore_ascii_case(&b's') && (k == 2 || !b[k - 3].is_ascii_alphanumeric()))
                || (k >= 5 && (b[k - 5..k].eq_ignore_ascii_case(b"pages") || b[k - 5..k].eq_ignore_ascii_case(b"paras"))),
            b'e' => k >= 4 && b[k - 4..k].eq_ignore_ascii_case(b"page"),
            b'a' => k >= 4 && b[k - 4..k].eq_ignore_ascii_case(b"para"),
            _ => false,
        }
    })
}

#[inline]
fn has_two_digit_runs(b: &[u8]) -> bool {
    let (mut runs, mut in_dig) = (0u8, false);
    for &c in b {
        if c.is_ascii_digit() { if !in_dig { runs += 1; if runs >= 2 { return true; } in_dig = true; } }
        else { in_dig = false; }
    }
    false
}

/// Byte spans of citation digits that must not be read as footnote markers.
pub fn layout_protected_spans(text: &str) -> Vec<Range<usize>> {
    let b = text.as_bytes();
    if !b.iter().any(u8::is_ascii_digit) { return Vec::new(); }
    let (two_runs, has_alpha, has_year) = (has_two_digit_runs(b), b.iter().any(u8::is_ascii_alphabetic), crate::text::has_year_bytes(b));
    let run = [two_runs && has_alpha, two_runs && has_year && has_alpha, has_year && has_alpha && (b.contains(&b'c') || b.contains(&b'C')),
        two_runs && has_year && b.contains(&b'(') && b.contains(&b')'), has_pinpoint_cue(b), two_runs && has_code_cue(b)];
    let mut spans = Vec::new();
    for (idx, (grammar, &ok)) in LAYOUT_PROTECTED.iter().zip(&run).enumerate() {
        if !ok { continue; }
        // `neutral`, `statute`, `journal`, `code` have `(?<span>...)` equal to the full match `0`.
        if matches!(idx, 1 | 2 | 3 | 5) {
            spans.extend(grammar.find_iter(text).map(|m| m.range()));
        } else if grammar.is_match(text) {
            let mut pos = 0;
            while let Some(c) = grammar.captures_at(text, pos) {
                let r = c.name("span").expect("protected span capture").range();
                pos = if r.end > pos { r.end } else { pos + text[pos..].chars().next().map_or(1, char::len_utf8) };
                spans.push(r);
            }
        }
    }
    spans
}

/// Builds the layout cues' grammars before a document needs them.
pub fn warm_layout() {
    let sample = "See Smith v Jones (1998), 40 OR (3d) 1 at para 4; RSC 1985, c B-3, s 2.";
    let _ = (layout_has_citation_cue(sample), layout_is_citation_continuation(sample),
        layout_protected_spans(sample), layout_has_citation_signal(sample), is_citation_shaped_tail(sample));
    LazyLock::force(&INVENTORY_CITATION);
}

/// Whether NFKC-normalized text contains a citation signal.
pub fn layout_has_citation_signal(text: &str) -> bool {
    let n = crate::text::plain_typography(text);
    LAYOUT_SIGNAL_CASED.is_match(&n) || LAYOUT_SIGNAL_FOLDED.is_match(&n) || INVENTORY_CITATION.is_match(&n)
}

/// Whether text after a candidate note marker continues a citation (` SCR 631`).
pub fn is_citation_shaped_tail(text: &str) -> bool {
    !text.is_empty() && CITATION_TAIL.is_match(text)
}

/// Whether a word counts the number after it (`note 12`, `para 5`, `Figure 3`).
pub fn is_counter_noun(word: &str) -> bool {
    word.is_ascii() && (2..=10).contains(&word.len())
        && crate::text::in_word_list("counter_nouns", &word.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_and_signals() {
        for (line, want) in [
            ("R v Jordan, 2016 SCC 27 at para 5", true), ("[2016] 1 SCR 631", true),
            ("(1994) 117 DLR (4th) 577", true), ("Criminal Code, RSC 1985, c C-46, s 718", true),
            ("42 U.S.C. § 1983", true), ("Ibid at 7.", true), ("Smith, supra note 4", true),
            ("the Court of Appeal for Ontario", false), ("INTRODUCTION", false),
            ("Background and Facts", false), ("S.C.R. 631, 12 C.C.C. (3d) 1", true),
            ("(2019) 97 Can Bar Rev 1", true), ("Tuesday afternoon we ate", false),
            ("à la p. 45", true), ("2020 ONSC 1234; 2021 QCCA 5", true), ("12 All ER 5", true),
            ("R. v. Jordan", true), ("see 42 U.S.C. § 1983", true),
            ("2020 BCSC 5 and 2019 NSCA 7", true),
        ] { assert_eq!(layout_has_citation_cue(line), want, "{line}"); }
        for s in [
            "R v Jordan, 2016 SCC 27", "[2016] 1 S.C.R. 631", "Smith v. Jones", "Ibid.",
            "RSC 1985, c C-46", "at\u{a0}p.\u{a0}45", "(1990) 71 OR (2d) 725",
            "(1985) 12 Admin LR 5", // McGill report series outside the legacy token table.
        ] { assert!(layout_has_citation_signal(s), "{s}"); }
        assert!(!layout_has_citation_signal("the parties met twice in 2019"));
    }

    #[test]
    fn continuations_spans_tails_and_counters() {
        for s in ["S.C.R. 631", "  D.L.R. (4th) 577", "P.2d 456", "N.R. 1"] {
            assert!(layout_is_citation_continuation(s), "{s}");
        }
        assert!(!layout_is_citation_continuation("The court held"));
        let text = "🦫 R v Jordan, 2016 SCC 27, [2016] 1 SCR 631 at paras 20-25; RSC 1985, c C-46; 42 U.S.C. § 1983.";
        let texts: Vec<_> = layout_protected_spans(text).into_iter().map(|s| &text[s]).collect();
        for exp in ["[2016] 1 SCR 631", "2016 SCC 27", "RSC 1985, c C-46", "paras 20-25", "42 U.S.C. § 1983"] {
            assert!(texts.contains(&exp), "{exp} missing from {texts:?}");
        }
        for empty in ["no digits here", "footnote 12 only"] { assert!(layout_protected_spans(empty).is_empty(), "{empty}"); }
        assert!(is_citation_shaped_tail(" SCR 631") && !is_citation_shaped_tail(" the court held"));
        assert!(is_counter_noun("paras") && is_counter_noun("Figures") && !is_counter_noun("court"));
    }
}
