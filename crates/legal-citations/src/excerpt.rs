//! Classify quoted excerpts as prose, authority list, or mixed for treatment extraction.

use crate::find::citation_hits;
use crate::text::{trim_javascript_whitespace, utf16_len, ScalarText};
use regex::Regex;
use serde::Serialize;
use std::ops::Range;
use std::sync::LazyLock;

type Hit = Range<usize>;

use crate::prefilter::linear as grammar;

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
    let tokens = hits.len();
    let mut spans = Vec::with_capacity(tokens);
    for hit in hits {
        let start = NAME_LEADIN.find(&text[..hit.start]).map_or(hit.start, |m| m.start());
        let end = hit.end + PINPOINT.find(&text[hit.end..]).map_or(0, |m| m.end());
        spans.push(start..end);
    }
    spans.sort_by_key(|span| span.start);
    let mut merged: Vec<Hit> = Vec::new();
    for span in spans {
        if let Some(last) = merged.last_mut().filter(|last| {
            document.utf16_at_byte(span.start).unwrap() <= document.utf16_at_byte(last.end).unwrap() + 6
                && GLUE.is_match(&text[last.end..span.start.max(last.end)])
        }) {
            last.end = last.end.max(span.end);
        } else { merged.push(span); }
    }
    (merged, tokens)
}

fn refusal(rule: &'static str) -> ExcerptClassification {
    ExcerptClassification {
        kind: "insufficient", cite_tokens: 0, cite_runs: 0, cite_char_coverage: 0.0,
        function_words: 0, prose_window: None, rule,
    }
}

fn lowercase_words(text: &str) -> usize {
    let lowercase = crate::text::re_static!(r"^\p{Ll}$");
    crate::text::re_static!(r"[\p{L}'’-]+").find_iter(text).filter(|word| {
        let word = word.as_str();
        let first = word.chars().next().unwrap();
        if word.is_ascii() {
            word.len() >= 3 && first.is_ascii_lowercase()
        } else { utf16_len(word) >= 3 && first.len_utf16() == 1 && lowercase.is_match(&word[..first.len_utf8()]) }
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
    let cite_chars: usize = spans.iter()
        .map(|s| document.utf16_at_byte(s.end).unwrap() - document.utf16_at_byte(s.start).unwrap())
        .sum();
    let cite_char_coverage = cite_chars as f64 / text_length as f64;
    let cite_runs = text.split(';').filter(|segment| !citation_hits(segment).is_empty())
        .count();
    let (mut segments, mut cursor) = (Vec::new(), 0);
    for span in &spans {
        if span.start > cursor { segments.push(&text[cursor..span.start]); }
        cursor = cursor.max(span.end);
    }
    if cursor < text.len() { segments.push(&text[cursor..]); }
    let words = segments.join(" ").to_lowercase();
    let function_words = words
        .split(|character: char| !character.is_ascii_lowercase() && character != '\'').filter(|word| function_word(word))
        .count();
    let best = segments.iter().flat_map(|segment| segment.split('\n')).map(trim_javascript_whitespace)
        .map(|line| (line, lowercase_words(line), utf16_len(line)))
        .max_by_key(|&(_, score, len)| (score, len));
    let prose_window = best.filter(|(_, score, len)| *score >= 4 && *len >= 40).map(|(line, _, _)| trim_window_edges(line));
    let build = |kind, rule, prose_window| ExcerptClassification {
        kind, cite_tokens, cite_runs, cite_char_coverage, function_words, prose_window, rule,
    };
    if cite_runs >= 3 && function_words < cite_runs * 4 {
        return build("authority_list", "cite_runs>=3_low_function_words", None);
    }
    if cite_char_coverage > 0.5 && function_words < 8 {
        return build("authority_list", "cite_coverage>0.5_low_function_words", None);
    }
    let Some(prose_window) = prose_window else { return refusal("no_prose_window") };
    if cite_char_coverage <= 0.15 && cite_tokens <= 2 {
        build("prose", "low_cite_coverage", Some(prose_window))
    } else { build("mixed", "prose_window_with_citations", Some(prose_window)) }
}
