use super::{
    full_match, matches, SourceFields, AUTHORS, EMBEDDED, ESSAY, IBID, ONLINE_ADDRESS, PAGE,
    PARAGRAPH, PIN_NUMBER, PIN_SEPARATOR, PROVISION_VALUE, PURE_REFERENCE, SECTION, SIGNAL, URL,
};
use crate::text;
use num_bigint::BigUint;
use std::borrow::Cow;

fn strip_signals(s: &str) -> Cow<'_, str> {
    let trimmed = s.trim();
    if trimmed.is_empty() || !trimmed.as_bytes()[0].is_ascii_alphabetic() { return Cow::Borrowed(trimmed); }
    let first_len = trimmed.bytes().take_while(u8::is_ascii_alphabetic).count();
    if !text::matches_ascii_ci(&trimmed[..first_len], text::word_list("signal_lead"))
        || SIGNAL.find_screened(trimmed).is_none()
    { return Cow::Borrowed(trimmed); }
    let mut value = trimmed.to_owned();
    for _ in 0..3 {
        let stripped = SIGNAL.replace_all(&value, "");
        if stripped == value { break; }
        value = stripped.trim().to_owned();
    }
    Cow::Owned(value)
}

fn short_form(text: &str, kind: &str) -> String {
    if let Some(value) = text.as_bytes().contains(&b'[').then(|| crate::metadata::explicit_short_form_label(text)).flatten()
        .or_else(|| text.as_bytes().contains(&b')').then(|| crate::metadata::defined_short_form_suffix(text)).flatten())
    {
        if !value.chars().all(char::is_numeric) && !crate::metadata::is_date_bracket(value)
            && !crate::metadata::is_editorial(value)
        { return value.into(); }
    }
    if crate::short_forms::is_reference(text) {
        if matches(&IBID, text) { return "Ibid".into(); }
        let end = crate::short_forms::supra_position(text).unwrap_or(text.len());
        return text[..end].trim_matches([' ', ',', ';', ':', '.']).into();
    }
    if matches!(kind, "journal" | "book" | "essay_collection" | "report") {
        let (prefix, from_colon) = if let Some(position) = text.find(['"', '“']) {
            let prefix = text[..position].trim_matches([' ', ',']);
            prefix.rsplit_once(':').map_or((prefix, false), |(_, tail)| (tail.trim(), true))
        } else { (text.split(',').next().unwrap_or(text).trim(), false) };
        let prefix = if from_colon { strip_signals(prefix) } else { Cow::Borrowed(prefix) };
        return AUTHORS.split(&prefix)
            .filter_map(crate::short_forms::surname).collect::<Vec<_>>().join(" and ");
    }
    String::new()
}

fn pin_values(value: &str, expand_ranges: bool) -> Vec<String> {
    let mut values = Vec::new();
    for item in PIN_SEPARATOR.split(value) {
        let numbers = PIN_NUMBER.find_all(item).map(|found| found.as_str()).collect::<Vec<_>>();
        let Some(first) = numbers.first() else { continue; };
        values.push((*first).to_owned());
        if expand_ranges && numbers.len() > 1 && !first.contains('.') && !numbers[1].contains('.') {
            let start: BigUint = first.parse().expect("decimal pinpoint");
            let mut end: BigUint = numbers[1].parse().expect("decimal pinpoint");
            if numbers[1].len() < first.len() {
                let magnitude = BigUint::from(10u8).pow(numbers[1].len() as u32);
                end += &start - (&start % &magnitude);
                if end < start { end += magnitude; }
            }
            if end > start && &end - &start <= BigUint::from(100u8) {
                let mut number = start + 1u8;
                while number <= end { values.push(number.to_string()); number += 1u8; }
            }
        }
    }
    values
}

fn pinpoints(text: &str, kind: &str, citations: &[&crate::Citation]) -> (Vec<String>, Vec<String>) {
    if !text.bytes().any(|b| b.is_ascii_digit()) { return (Vec::new(), Vec::new()); }
    let (case, law, unresolved) = (
        matches!(kind, "case" | "unreported"),
        matches!(kind, "statute" | "regulation" | "legislation"),
        matches!(kind, "" | "other"));
    if case || unresolved {
        if let Some(found) = PARAGRAPH.captures_screened(text) {
            return (pin_values(&found["values"], false).into_iter().map(|value| format!("par{value}")).collect(), Vec::new());
        }
    }
    if law || unresolved {
        let reporters = citations.iter().filter(|citation| citation.authority == crate::Authority::Case)
            .flat_map(|citation| {
                let core = spaced(&citation.span.text);
                text.match_indices(core.as_str()).map(|(start, _)| start..start + core.len()).collect::<Vec<_>>()
            }).collect::<Vec<_>>();
        let provision = SECTION.captures_all(text)
            .find(|found| !reporters.iter().any(|span| span.contains(&found.get(0).unwrap().start())));
        if let Some(provision) = provision {
            let mut values = Vec::new();
            for item in PIN_SEPARATOR.split(&provision["values"]) {
                if let Some(found) = PROVISION_VALUE.find_screened(item) {
                    values.push(format!("sec{}", found.as_str().chars().filter(|c| !c.is_whitespace()).collect::<String>().replace('–', "-")));
                }
            }
            return (values, Vec::new());
        }
    }
    if !law {
        if let Some(found) = PAGE.captures_screened(text) {
            return (Vec::new(), pin_values(&found["values"], true).into_iter()
                .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())).map(|v| text::plain_number(&v).to_owned()).collect());
        }
    }
    (Vec::new(), Vec::new())
}

fn kind(s: &str, anchors: &[String]) -> &'static str {
    if anchors.is_empty() { return "other"; }
    if (text::contains_ascii_ci(s, b"ibid") || text::contains_ascii_ci(s, b"supra")) && full_match(&PURE_REFERENCE, s) {
        return "other";
    }
    let has = |k: &str| anchors.iter().any(|a| a == k);
    if has("book") { return if matches(&ESSAY, s) { "essay_collection" } else { "book" }; }
    if has("journal") && s.contains(['"', '“']) { return "journal"; }
    if has("statute") { return "statute"; }
    if has("neutral") || has("reporter") { return "case"; }
    if has("journal") { return "journal"; }
    "other"
}

/// The authority a part of a [`kind`] cites; none for an "other" part.
pub(crate) fn kind_authority(kind: &str) -> Option<crate::Authority> {
    use crate::Authority;
    Some(match kind {
        "case" => Authority::Case,
        "statute" => Authority::Statute,
        "journal" => Authority::Journal,
        "book" | "essay_collection" => Authority::Book,
        _ => return None,
    })
}

fn bare_citation(text: &str, kind: &str, citations: &[&crate::Citation]) -> String {
    let stripped = crate::metadata::strip_short_form(text);
    let value = stripped.trim().trim_end_matches(['.', ',', ';', ':']).trim();
    if crate::short_forms::is_reference(value) { return value.into(); }
    let start = citations.iter().filter(|c| c.form == crate::Form::Full && match kind {
        "case" => c.authority == crate::Authority::Case,
        "statute" => matches!(c.authority, crate::Authority::Statute | crate::Authority::Regulation | crate::Authority::Constitution),
        "journal" => c.authority == crate::Authority::Journal && c.fields.volume.is_some(),
        _ => false,
    }).filter_map(|c| value.find(spaced(&c.span.text).as_str())).min();
    value[start.unwrap_or(0)..].into()
}

fn embedded_source(s: &str, citations: &[&crate::Citation]) -> bool {
    for signal in EMBEDDED.find_all(s) {
        if s[..signal.start()].chars().count() < 3 { continue; }
        let tail = &s[signal.end()..text::window_end(s, signal.end(), 320)];
        if crate::short_forms::is_reference(tail) || citations.iter().any(|citation| citation.form == crate::Form::Full
            && citation.authority != crate::Authority::Webpage
            && tail.contains(spaced(&citation.span.text).as_str())) { return true; }
    }
    false
}

pub(super) fn bare_link(found: &str) -> &str { found.trim_matches(['<', '>', '[', ']', '.', ',', ';', ' ']) }

/// Path tail after a stray space breaking a hyphenated URL slug mid-word.
fn broken_address_tail<'a>(text: &'a str, end: usize, raw: &str) -> Option<&'a str> {
    if !raw.ends_with(|c: char| c.is_ascii_alphanumeric()) { return None; }
    let rest = text[end..].strip_prefix(' ')?;
    if !rest.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) { return None; }
    let word = rest.split(char::is_whitespace).next().unwrap_or("").trim_end_matches(['.', ',', ';', ':', ')', ']', '>']);
    word.contains('/').then_some(word)
}

fn rejoins(link: &str, tail: &str) -> bool {
    link.rsplit('/').next().is_some_and(|s| s.contains('-')) && tail.split('/').next().is_some_and(|s| s.contains('-'))
        && tail.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-/_%.#?=&~".contains(c))
}

pub(crate) fn spaced(text: &str) -> String { text.replace(typeset_space, " ") }

fn typeset_space(character: char) -> bool { character != ' ' && character.is_whitespace() && !character.is_control() }

pub(super) fn extract_fields(text: &str, anchors: &[String], citations: &[&crate::Citation]) -> SourceFields {
    extract_fields_inner(text, anchors, citations, true)
}

fn extract_link(s: &str) -> String {
    let may_have_url = s.contains("://") || s.contains('<')
        || text::contains_ascii_ci(s, b"www.") || text::contains_ascii_ci(s, b"doi")
        || text::contains_ascii_ci(s, b"perma.cc");
    let found = may_have_url.then(|| URL.find_screened(s)).flatten().map(|f| (f.as_str(), f.end(), false)).or_else(|| {
        text::contains_ascii_ci(s, b"online").then(|| ONLINE_ADDRESS.captures_screened(s)).flatten()
            .map(|f| { let a = f.name("address").unwrap(); (a.as_str(), a.end(), true) })
    });
    let Some((raw, end, unbracketed)) = found else { return "other".to_owned() };
    let site = |link: &str| link.split_once("://").map_or(link, |(_, r)| r).trim_start_matches("www.").to_owned();
    let domain = site(bare_link(raw));
    let (raw, end, unbracketed) = (!domain.contains('/')).then(|| URL.find_screened(&s[end..])).flatten()
        .filter(|next| site(bare_link(next.as_str())).strip_prefix(domain.as_str()).is_some_and(|p| p.starts_with('/')))
        .map_or((raw, end, unbracketed), |next| (next.as_str(), end + next.end(), false));
    let link = bare_link(raw);
    match broken_address_tail(s, end, raw) {
        Some(tail) if rejoins(link, tail) => format!("{link}{tail}"),
        Some(_) if unbracketed => "other".to_owned(),
        _ => link.to_owned(),
    }
}

pub(super) fn extract_fields_inner(
    raw: &str, anchors: &[String], citations: &[&crate::Citation], full_fields: bool,
) -> SourceFields {
    let trimmed = raw.trim();
    let spaced_owned;
    let s = if !trimmed.is_ascii() && trimmed.chars().any(typeset_space) {
        spaced_owned = spaced(trimmed);
        spaced_owned.as_str()
    } else { trimmed };
    let (kind, styled) = (kind(s, anchors), strip_signals(s));
    let sf = short_form(&styled, kind);
    let need_pin_and_url = full_fields || (citations.is_empty() && kind == "other" && anchors.is_empty() && sf.is_empty());
    let (fragments, pages) = if need_pin_and_url { pinpoints(&styled, kind, citations) } else { (Vec::new(), Vec::new()) };
    let link = if need_pin_and_url { extract_link(s) } else { "other".to_owned() };
    let mut reasons = Vec::new();
    let has_full = citations.iter().any(|c| c.form == crate::Form::Full);
    let need_embedded = full_fields || (!has_full
        && (text::contains_ascii_ci(&styled, b"supra") || text::contains_ascii_ci(&styled, b"ibid")));
    if need_embedded && embedded_source(&styled, citations) { reasons.push("embedded_second_source"); }
    let (corrected, bare, citation_with_style) = if full_fields {
        if styled.is_empty() { reasons.push("missing_citation_surface"); }
        let bare = bare_citation(&styled, kind, citations);
        if bare.is_empty() { reasons.push("missing_bare_citation"); }
        (s.into(), bare, styled.into_owned())
    } else { (String::new(), String::new(), String::new()) };
    SourceFields {
        status: if !full_fields || reasons.is_empty() { "complete" } else { "partial" }.into(),
        corrected, kind: kind.into(), link_candidate: link, pinpoint_fragments: fragments,
        page_pinpoints: pages, bare_citation: bare, short_form: sf, citation_with_style,
        reasons: reasons.into_iter().map(String::from).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typeset_space_is_never_ascii() { assert!((0u8..=127).all(|b| !typeset_space(b as char))); }
}
