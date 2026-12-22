//! Name normalization, acronyms, word matching, and reporter/locator helpers for resolution.

use crate::model::{Citation, Form};
use crate::text::decimal;
use legal_text::fold;
use std::sync::LazyLock;

static RULES: LazyLock<Vec<(regex::Regex, &'static str)>> = LazyLock::new(|| {
    (0..12).map(|index| {
        let id = format!("ref.antecedent-punctuation.{index}");
        (legal_grammar::compile_rust_table_entry(&id).unwrap(), if matches!(index, 5 | 11) { "${1}" } else { "" })
    }).collect()});

pub(super) fn strip_antecedent_punctuation(text: &str) -> String {
    RULES.iter().fold(text.to_owned(), |acc, (p, r)| p.replace_all(&acc, *r).into_owned()).trim().to_owned()
}

pub(super) fn antecedent_matches(guess: &str, plaintiff: Option<&str>, defendant: Option<&str>) -> bool {
    [plaintiff, defendant].into_iter().flatten().any(|name| !name.is_empty() && name.contains(guess))
}

static PIN: LazyLock<regex::Regex> = LazyLock::new(|| legal_grammar::compile_rust_table_entry("ref.id-page").unwrap());

pub(super) fn invalid_id_pin(full_case: bool, page: Option<&str>, pin: Option<&str>) -> bool {
    if full_case && page.is_none() { return true; }
    let (Some(pin_raw), Some(page_str)) = (pin.filter(|p| !p.is_empty()), page) else { return false };
    let Some(cap) = PIN.captures(pin_raw) else { return page_str.parse::<u64>().is_ok() || decimal(page_str).is_some() };
    let pin_str = &cap[1];
    if let (Ok(pg_n), Ok(pin_n)) = (page_str.parse::<u64>(), pin_str.parse::<u64>()) {
        return pin_n < pg_n || pin_n > pg_n.saturating_add(150);
    }
    let Some(page) = decimal(page_str) else { return false };
    decimal(pin_str).is_none_or(|pin| pin < page || pin > page + num_bigint::BigUint::from(150u8))
}

/// A citation of a document of the proceeding's record, not of its decision.
pub(super) fn cites_record(citation: &Citation) -> bool {
    citation.parentheticals.iter().any(|part| part.kind == crate::ParentheticalKind::Record)
}

pub(super) fn is_us(citation: &Citation) -> bool {
    citation.jurisdiction.as_deref().is_some_and(|j| j == "us" || j.starts_with("us-"))
}

pub(super) fn authority_of_full(citation: &Citation) -> usize { citation.parallel_group.unwrap_or(citation.index) }

/// Keep unresolved reporter alternatives in the candidate pool.
pub(super) fn reporter_readings(citation: &Citation) -> Vec<(Option<&str>, String)> {
    let (readings, fields) = (citation.interpretations.iter().filter(|r| r.kind == "reporter").collect::<Vec<_>>(), &citation.fields);
    if !readings.is_empty() {
        let selected = readings.iter().any(|r| r.selected);
        return readings.into_iter().filter(|r| !selected || r.selected).map(|r| (Some(r.id.as_str()), fold(&r.canonical))).collect();
    }
    fields.reporter_canonical.as_deref().or(fields.reporter.as_deref()).into_iter()
        .map(|surface| (fields.reporter_id.as_deref(), fold(surface))).collect()
}

pub(super) fn normal_number(value: &str) -> String {
    match crate::text::plain_number(value.trim()) {
        "" => "0".into(),
        plain => plain.to_lowercase(),
    }
}

/// Folded word tokens preserving boundaries (`map_vs` folds `c`/`vs`/`versus` to `v`).
pub(super) fn tokenize_folded_words(value: &str, map_vs: bool, drop_lead: &[&str]) -> Vec<String> {
    let mut output = legal_text::folded_words(value);
    if map_vs {
        for w in &mut output {
            if matches!(w.as_str(), "c" | "vs" | "versus") {
                w.clear();
                w.push('v');
            }
        }
    }
    if output.first().is_some_and(|w| drop_lead.contains(&w.as_str())) { output.remove(0); }
    output
}

pub(super) fn words(value: &str) -> Vec<String> { tokenize_folded_words(value, true, &["the"]) }

/// Initials of a title's non-stop words, ignoring parentheticals.
pub(crate) fn acronym_of(title: &str) -> String {
    let stripped: std::borrow::Cow<'_, str> = if !title.contains('(') { std::borrow::Cow::Borrowed(title) } else {
        let mut depth = 0usize;
        std::borrow::Cow::Owned(title.chars().filter(|&ch| match ch {
            '(' => { depth += 1; false }
            ')' => { depth = depth.saturating_sub(1); false }
            _ => depth == 0,
        }).collect())
    };
    const STOP: &[&str] = &["and", "of", "the", "for", "to", "on", "in", "respecting", "et", "de", "la", "le", "des", "du"];
    stripped.split(|c: char| c.is_whitespace() || c == '-').map(|raw| raw.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty() && !(matches!(w.len(), 2 | 3 | 10) && STOP.iter().any(|s| w.eq_ignore_ascii_case(s))))
        .filter_map(|w| w.chars().next().filter(|c| c.is_alphabetic()).map(|c| c.to_ascii_uppercase()))
        .collect()
}

pub(super) fn contains_words(haystack: &[String], needle: &[String]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

pub(crate) fn four_digit_year(word: &str, min: u16) -> Option<u16> {
    (word.len() == 4).then(|| word.parse::<u16>().ok()).flatten().filter(|y| (min..=2099).contains(y))
}

pub(crate) fn is_leg_amendment(raw: &str) -> bool {
    crate::text::contains_ascii_ci(raw, b"amendment") || crate::text::contains_ascii_ci(raw, b"amending")
}

pub(crate) fn is_leg_inst_word(w: &str) -> bool {
    matches!(w, "act" | "acts" | "code" | "codes" | "rules" | "rule" | "regulations" | "regulation"
        | "ordinance" | "ordinances" | "directive" | "law" | "laws" | "statute" | "statutes" | "charter"
        | "constitution" | "agreement" | "treaty" | "convention" | "protocol" | "bill" | "bills" | "order" | "orders" | "decree")
}

pub(crate) fn is_valid_leg_head(head: &str) -> bool {
    head.starts_with(|ch: char| ch.is_ascii_uppercase())
        && head.split_whitespace().last().is_some_and(|w| matches!(
            w, "Act" | "Acts" | "Code" | "Codes" | "Law" | "Rules" | "Regulations"
                | "Charter" | "Convention" | "Treaty" | "Protocol" | "Ordinance"
        ))
}

pub(crate) fn strip_leg_title(raw: &str) -> (&str, Option<&str>) {
    let mut s = raw;
    if let Some(i) = s.rfind('(').filter(|&i| i > 0 && s.ends_with(')')) {
        let inner = &s[i + 1..s.len() - 1];
        if inner.len() <= 12 && !inner.bytes().any(|b| b.is_ascii_digit()) {
            s = s[..i].trim_end();
        }
    }
    let b = s.as_bytes();
    let yr = (b.len() >= 6 && crate::text::is_year_bytes(&b[b.len() - 4..])
        && s[..s.len() - 4].ends_with(|c: char| c.is_ascii_whitespace() || c == ','))
        .then(|| &s[s.len() - 4..]);
    let head = yr.map_or(s, |_| {
        let mut h = s[..s.len() - 4].trim_end_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if let Some(i) = h.rfind(" of") {
            let t = h[..i].trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
            if t.len() < i && (t.ends_with("Act") || t.ends_with("No.") || t.ends_with("No")) {
                let tc = t.trim_end_matches(|c: char| c == '.' || c.is_ascii_whitespace());
                h = tc.strip_suffix("No").unwrap_or(t).trim_end();
            }
        }
        h
    });
    (crate::text::without_article(head), yr)
}

pub(crate) fn leg_alias_key(raw: &str) -> String {
    let s = crate::text::without_article(raw.trim());
    let rest = ["la ", "le ", "les ", "l'", "l\u{2019}"].iter()
        .find_map(|p| s.get(..p.len()).filter(|h| h.eq_ignore_ascii_case(p)).map(|_| s[p.len()..].trim_start()))
        .unwrap_or(s);
    fold(rest)
}

pub(crate) fn is_generic_leg_noun(name: &str) -> bool {
    let t = crate::text::without_article(name.trim());
    t.bytes().all(|b| b.is_ascii_alphabetic()) && crate::text::matches_ascii_ci(t, &[
        "act", "regulations", "regulation", "order", "rules", "code", "law", "bill", "ordinance", "charter",
    ])
}

/// Visit candidate names for a full citation (direct spellings first, then inferred).
pub(crate) fn for_each_candidate_name<'a>(
    citation: &'a Citation,
    mut emit: impl FnMut(std::borrow::Cow<'a, str>, bool),
) -> usize {
    use crate::model::Authority;
    use std::borrow::Cow;
    let mut seen: [&'a str; 5] = [""; 5];
    let mut count = 0usize;
    let mut push_unique = |s: &'a str| {
        if !seen[..count].contains(&s) {
            seen[count] = s;
            count += 1;
            emit(Cow::Borrowed(s), false);
        }
    };
    if let Some(s) = citation.explicit_short_name.as_deref() { push_unique(s); }
    if let Some(s) = citation.short_name.as_deref() { push_unique(s); }
    if let Some(s) = citation.style.as_ref().map(|style| style.text.as_str()) { push_unique(s); }
    if citation.authority.is_legislation() && citation.style.is_none() && citation.format.is_none() {
        push_unique(&citation.span.text);
    }
    if let Some(parties) = &citation.parties {
        for s in [parties.plaintiff.as_deref(), parties.defendant.as_deref()].into_iter().flatten() { push_unique(s); }
    }
    let ft = citation.full_span.text.as_str();
    let is_work = matches!(
        citation.authority,
        Authority::Journal | Authority::Book | Authority::BookChapter | Authority::GovernmentDocument | Authority::Webpage);
    let skip_work = is_work && citation.style.is_none() && {
        let s = ft.trim_start();
        s.as_bytes().first().is_some_and(u8::is_ascii_digit) || crate::text::starts_ascii_ci(s, &["http", "www."])
    };
    let skip_infer = (!citation.authority.is_legislation() && citation.authority != Authority::Case && !is_work)
        || (citation.authority.is_legislation() && !crate::short_forms::has_act_keyword(ft))
        || (citation.authority == Authority::Case
            && ((citation.parties.is_some() && citation.style.is_some()) || !crate::short_forms::has_party_vs_cue(ft)))
        || skip_work;
    if !skip_infer {
        for inferred in crate::short_forms::infer(ft, citation.authority) {
            if !seen[..count].contains(&inferred.as_str()) { emit(Cow::Owned(inferred), true); }
        }
    }
    count
}

/// Every name a later reference may use for this full citation.
pub(crate) fn candidate_names(citation: &Citation) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for_each_candidate_name(citation, |name, is_inferred| {
        if !is_inferred || !names.iter().any(|existing| existing == name.as_ref()) { names.push(name.into_owned()); }
    });
    if names.is_empty() { names.push(citation.full_span.text.clone()); }
    names
}

/// Whether the text writes the phrase as whole words, in its own case.
pub(super) fn has_words(text: &str, phrase: &str) -> bool {
    text.match_indices(phrase).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(char::is_alphanumeric)
            && !text[at + phrase.len()..].chars().next().is_some_and(char::is_alphanumeric)
    })
}

/// Whether the citation is a locator a note writes outside every citation.
pub(super) fn is_bare_locator(citation: &Citation) -> bool { crate::has_reason(citation, "bare_locator") }

/// The name a supra, reference or short form uses.
pub fn reference_name(citation: &Citation) -> Option<String> {
    // A short form is named only by the name written before it ("Roe, 410 U.S. at 153").
    if citation.form == Form::Short { return citation.short_name.clone(); }
    let direct = citation.explicit_short_name.as_deref()
        .or(citation.short_name.as_deref()).or_else(|| citation.style.as_ref().map(|s| s.text.as_str()))
        .or_else(|| citation.parties.as_ref().and_then(|p| p.plaintiff.as_deref()));
    let cleaned = |value: &str| {
        let v = value.trim().trim_matches(|c: char| ",;:.[]()\"'\u{201c}\u{201d}\u{2018}\u{2019}".contains(c) || c.is_whitespace());
        (!v.is_empty()).then(|| v.to_owned())
    };
    if let Some(name) = direct.and_then(cleaned) { return Some(name); }
    let text = super::written_text(citation);
    let lower = text.to_lowercase();
    const MARKERS: [&str; 12] = [
        "supra", "above", "cited above", "ci-dessus", "(n ", "(n\u{a0}", " at ", " au ", " aux ", " à la ", "ibid", " id."];
    cleaned(&text[..MARKERS.iter().filter_map(|m| lower.find(m)).min()?])
}

pub(super) fn warm() { crate::warm_statics!(RULES, PIN); }
