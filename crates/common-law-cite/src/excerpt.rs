//! Classify quoted excerpts as prose, authority list, or mixed for treatment extraction.

use crate::find::citation_hits;
use crate::text::{trim_javascript_whitespace, utf16_len, ScalarText};
use regex::Regex;
use serde::Serialize;
use std::ops::Range;
use std::sync::LazyLock;

type Hit = Range<usize>;

use crate::text::linear as grammar;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct ExcerptClassification {
    pub kind: &'static str,
    pub cite_tokens: usize,
    pub cite_runs: usize,
    pub cite_char_coverage: f64,
    pub function_words: usize,
    pub prose_window: Option<String>,
    pub rule: &'static str,
}

fn function_word(word: &str) -> bool { crate::text::in_word_list("excerpt_function_words", word) }

static NAME_LEADIN: LazyLock<Regex> = LazyLock::new(|| grammar("excerpt.name-leadin"));
static PINPOINT: LazyLock<Regex> = LazyLock::new(|| grammar("excerpt.pinpoint"));
static GLUE: LazyLock<Regex> = LazyLock::new(|| grammar("excerpt.glue"));

fn citation_spans(text: &str, document: &ScalarText<'_>) -> (Vec<Hit>, usize) {
    let hits = citation_hits(text);
    let mut spans: Vec<Hit> = hits.iter().map(|h| {
        NAME_LEADIN.find(&text[..h.start]).map_or(h.start, |m| m.start())
            ..h.end + PINPOINT.find(&text[h.end..]).map_or(0, |m| m.end())
    }).collect();
    spans.sort_by_key(|span| span.start);
    let mut merged: Vec<Hit> = Vec::new();
    for span in spans {
        if let Some(last) = merged.last_mut().filter(|last| {
            document.utf16_at_byte(span.start).unwrap() <= document.utf16_at_byte(last.end).unwrap() + 6
                && GLUE.is_match(&text[last.end..span.start.max(last.end)])
        }) { last.end = last.end.max(span.end); } else { merged.push(span); }
    }
    (merged, hits.len())
}

fn refusal(rule: &'static str) -> ExcerptClassification {
    ExcerptClassification {
        kind: "insufficient", cite_tokens: 0, cite_runs: 0, cite_char_coverage: 0.0,
        function_words: 0, prose_window: None, rule,
    }
}

fn lowercase_words(text: &str) -> usize {
    text.split(|c: char| !c.is_alphabetic() && !matches!(c, '\'' | '\u{2019}' | '-')).filter(|word| {
        let Some(first) = word.chars().next() else { return false };
        if word.is_ascii() { word.len() >= 3 && first.is_ascii_lowercase() }
        else { utf16_len(word) >= 3 && first.len_utf16() == 1 && first.is_lowercase() }
    }).count()
}

fn trim_window_edges(text: &str) -> String {
    static FIRST: LazyLock<Regex> = LazyLock::new(|| grammar("excerpt.window-first"));
    static LAST: LazyLock<Regex> = LazyLock::new(|| grammar("excerpt.window-last"));
    LAST.replace(&FIRST.replace(text, ""), "").into_owned()
}

pub fn classify_citator_excerpt(excerpt: &str) -> ExcerptClassification {
    let text = trim_javascript_whitespace(excerpt);
    let document = ScalarText::new(text);
    let text_length = document.utf16_len();
    if text_length < 60 { return refusal("shorter_than_min_excerpt"); }
    let (spans, cite_tokens) = citation_spans(text, &document);
    let cite_chars: usize = spans.iter().map(|s| document.utf16_at_byte(s.end).unwrap() - document.utf16_at_byte(s.start).unwrap()).sum();
    let cite_char_coverage = cite_chars as f64 / text_length as f64;
    let cite_runs = text.split(';').filter(|seg| !citation_hits(seg).is_empty()).count();
    let (mut segments, mut cursor) = (Vec::new(), 0);
    for span in &spans {
        if span.start > cursor { segments.push(&text[cursor..span.start]); }
        cursor = cursor.max(span.end);
    }
    if cursor < text.len() { segments.push(&text[cursor..]); }
    let function_words = segments.join(" ").to_lowercase()
        .split(|c: char| !c.is_ascii_lowercase() && c != '\'').filter(|w| function_word(w)).count();
    let prose_window = segments.iter().flat_map(|s| s.split('\n')).map(trim_javascript_whitespace)
        .map(|l| (l, lowercase_words(l), utf16_len(l))).max_by_key(|&(_, score, len)| (score, len))
        .filter(|(_, score, len)| *score >= 4 && *len >= 40).map(|(l, _, _)| trim_window_edges(l));
    let build = |kind, rule, prose_window| ExcerptClassification { kind, cite_tokens, cite_runs, cite_char_coverage, function_words, prose_window, rule };
    if cite_runs >= 3 && function_words < cite_runs * 4 { return build("authority_list", "cite_runs>=3_low_function_words", None); }
    if cite_char_coverage > 0.5 && function_words < 8 { return build("authority_list", "cite_coverage>0.5_low_function_words", None); }
    let Some(prose_window) = prose_window else { return refusal("no_prose_window") };
    if cite_char_coverage <= 0.15 && cite_tokens <= 2 { build("prose", "low_cite_coverage", Some(prose_window)) }
    else { build("mixed", "prose_window_with_citations", Some(prose_window)) }
}
