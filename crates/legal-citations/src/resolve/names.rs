//! Name normalization, acronyms, word matching, and reporter/locator helpers for resolution.

use crate::model::{Citation, Form};
use crate::text::decimal;
use legal_text::fold;
use std::sync::LazyLock;

static RULES: LazyLock<Vec<(regex::Regex, String)>> = LazyLock::new(|| {
    (0..12)
        .map(|index| {
            (
                legal_grammar::compile_rust_table_entry(&format!("ref.antecedent-punctuation.{index}"))
                    .unwrap(),
                if matches!(index, 5 | 11) { "${1}" } else { "" }.to_owned(),
            )
        })
        .collect()
});

pub(super) fn strip_antecedent_punctuation(text: &str) -> String {
    let mut text = text.to_owned();
    for (pattern, replacement) in RULES.iter() {
        text = pattern.replace_all(&text, replacement.as_str()).into_owned();
    }
    text.trim().to_owned()
}

pub(super) fn antecedent_matches(guess: &str, plaintiff: Option<&str>, defendant: Option<&str>) -> bool {
    [plaintiff, defendant]
        .into_iter()
        .flatten()
        .any(|name| !name.is_empty() && name.contains(guess))
}

static PIN: LazyLock<regex::Regex> = LazyLock::new(|| {
    legal_grammar::compile_rust_table_entry("ref.id-page").unwrap()
});

pub(super) fn invalid_id_pin(full_case: bool, page: Option<&str>, pin: Option<&str>) -> bool {
    if full_case && page.is_none() {
        return true;
    }
    let Some(pin) = pin.filter(|pin| !pin.is_empty()) else {
        return false;
    };
    let Some(page) = page.and_then(decimal) else {
        return false;
    };
    let Some(pin) = PIN.captures(pin).and_then(|matched| decimal(&matched[1])) else {
        return true;
    };
    pin < page || pin > page + num_bigint::BigUint::from(150u8)
}

/// A citation of a document of the proceeding's record, not of its decision.
pub(super) fn cites_record(citation: &Citation) -> bool {
    citation
        .parentheticals
        .iter()
        .any(|part| part.kind == crate::ParentheticalKind::Record)
}

pub(super) fn is_us(citation: &Citation) -> bool {
    citation
        .jurisdiction
        .as_deref()
        .is_some_and(|jurisdiction| jurisdiction == "us" || jurisdiction.starts_with("us-"))
}

pub(super) fn authority_of_full(citation: &Citation) -> usize {
    citation.parallel_group.unwrap_or(citation.index)
}

/// Keep unresolved reporter alternatives in the candidate pool. Removing one
/// here could make a different authority appear uniquely resolvable.
pub(super) fn reporter_readings(citation: &Citation) -> Vec<(Option<&str>, String)> {
    let readings = citation
        .interpretations
        .iter()
        .filter(|reading| reading.kind == "reporter")
        .collect::<Vec<_>>();
    let selected = readings.iter().any(|reading| reading.selected);
    if !readings.is_empty() {
        return readings
            .into_iter()
            .filter(|reading| !selected || reading.selected)
            .map(|reading| (Some(reading.id.as_str()), fold(&reading.canonical)))
            .collect();
    }
    let fields = &citation.fields;
    fields
        .reporter_canonical
        .as_deref()
        .or(fields.reporter.as_deref())
        .into_iter()
        .map(|surface| (fields.reporter_id.as_deref(), fold(surface)))
        .collect()
}

pub(super) fn normal_number(value: &str) -> String {
    match crate::text::plain_number(value.trim()) {
        "" => "0".into(),
        plain => plain.to_lowercase(),
    }
}

// Established structure-parser name matching: preserve word boundaries while
// folding accents, case and common case-name connectors.
pub(super) fn words(value: &str) -> Vec<String> {
    let mut output = legal_text::folded_words(value)
        .into_iter()
        .map(|word| match word.as_str() {
            "c" | "vs" | "versus" => "v".to_owned(),
            _ => word,
        })
        .collect::<Vec<_>>();
    if output.first().is_some_and(|word| word == "the") {
        output.remove(0);
    }
    output
}

/// The initials of a title's words, without its articles and conjunctions ("Bankruptcy and
/// Insolvency Act" spells BIA, "Companies' Creditors Arrangement Act" CCAA).
pub(crate) fn acronym_of(title: &str) -> String {
    // Words in parentheses ("Income Tax Act (Canada)") are no part of it.
    let is_stopword = |w: &str| {
        matches!(w.len(), 2 | 3 | 10)
            && ["and", "of", "the", "for", "to", "on", "in", "respecting", "et", "de", "la", "le", "des", "du"]
                .iter()
                .any(|s| w.eq_ignore_ascii_case(s))
    };
    let push_initials = |src: &str, out: &mut String| {
        for raw in src.split(|character: char| character.is_whitespace() || character == '-') {
            let word = raw.trim_matches(|character: char| !character.is_alphanumeric());
            if !word.is_empty() && !is_stopword(word) {
                if let Some(ch) = word.chars().next().filter(|c| c.is_alphabetic()) {
                    out.push(ch.to_ascii_uppercase());
                }
            }
        }
    };
    let mut out = String::new();
    if !title.contains('(') {
        push_initials(title, &mut out);
        return out;
    }
    let mut depth = 0usize;
    let mut stripped = String::with_capacity(title.len());
    for character in title.chars() {
        match character {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => stripped.push(character),
            _ => {}
        }
    }
    push_initials(&stripped, &mut out);
    out
}

pub(super) fn contains_words(haystack: &[String], needle: &[String]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

/// Every name a later reference may use for this full citation.
pub(crate) fn candidate_names(citation: &Citation) -> Vec<String> {
    let mut names = Vec::new();
    names.extend(citation.explicit_short_name.clone());
    names.extend(citation.short_name.clone());
    names.extend(citation.style.as_ref().map(|style| style.text.clone()));
    if let Some(parties) = &citation.parties {
        names.extend(parties.plaintiff.clone());
        names.extend(parties.defendant.clone());
    }
    if !(citation.authority == crate::model::Authority::Case && citation.parties.is_some() && citation.style.is_some()) {
        names.extend(crate::short_forms::infer(&citation.full_span.text, citation.authority));
    }
    if names.is_empty() {
        names.push(citation.full_span.text.clone());
    }
    names
}

/// Whether the text writes the phrase as whole words, in its own case.
pub(super) fn has_words(text: &str, phrase: &str) -> bool {
    text.match_indices(phrase).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + phrase.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// Whether the citation is a locator a note writes outside every citation.
pub(super) fn is_bare_locator(citation: &Citation) -> bool {
    citation.reasons.iter().any(|reason| reason == "bare_locator")
}

/// The name a supra, reference or short form uses: its short name, explicit
/// short name, style or parties, else the text in front of `supra`/`above`/
/// `(n 4)`/`at`.
pub fn reference_name(citation: &Citation) -> Option<String> {
    // A short form is named only by the name written before it ("Roe, 410 U.S. at 153").
    if citation.form == Form::Short {
        return citation.short_name.clone();
    }
    let direct = citation
        .explicit_short_name
        .clone()
        .or_else(|| citation.short_name.clone())
        .or_else(|| citation.style.as_ref().map(|style| style.text.clone()))
        .or_else(|| citation.parties.as_ref().and_then(|parties| parties.plaintiff.clone()));
    let cleaned = |value: &str| {
        let value = value
            .trim()
            .trim_matches(|character: char| {
                ",;:.[]()\"'\u{201c}\u{201d}\u{2018}\u{2019}".contains(character)
                    || character.is_whitespace()
            });
        (!value.is_empty()).then(|| value.to_owned())
    };
    if let Some(name) = direct.as_deref().and_then(cleaned) {
        return Some(name);
    }
    let text = if citation.full_span.text.is_empty() {
        &citation.span.text
    } else {
        &citation.full_span.text
    };
    let lower = text.to_lowercase();
    let cut = [
        "supra", "above", "cited above", "ci-dessus", "(n ", "(n\u{a0}", " at ", " au ", " aux ", " à la ",
        "ibid", " id.",
    ]
    .iter()
    .filter_map(|marker| lower.find(marker))
    .min()?;
    cleaned(&text[..cut])
}

pub(super) fn warm() {
    crate::warm_statics!(RULES, PIN);
}
