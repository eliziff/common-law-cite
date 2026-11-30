use super::{
    full_match, matches, SourceFields, AUTHORS, EMBEDDED, ESSAY, IBID, ONLINE_ADDRESS, PAGE,
    PARAGRAPH, PIN_NUMBER, PIN_SEPARATOR, PROVISION_VALUE, PURE_REFERENCE, SECTION, SIGNAL, URL,
};
use num_bigint::BigUint;

fn strip_signals(text: &str) -> String {
    let mut value = text.trim().to_owned();
    for _ in 0..3 {
        let stripped = SIGNAL.replace_all(&value, "");
        if stripped == value { break; }
        value = stripped.trim().to_owned();
    }
    value
}

fn short_form(text: &str, kind: &str) -> String {
    if let Some(value) = crate::metadata::explicit_short_form_label(text)
        .or_else(|| crate::metadata::defined_short_form_suffix(text))
    {
        if !value.chars().all(char::is_numeric)
            && !crate::metadata::is_date_bracket(value)
            && !crate::metadata::is_editorial(value)
        {
            return value.into();
        }
    }
    if crate::short_forms::is_reference(text) {
        if matches(&IBID, text) { return "Ibid".into(); }
        let value = strip_signals(text);
        let end = crate::short_forms::supra_position(&value).unwrap_or(value.len());
        return value[..end].trim_matches([' ', ',', ';', ':', '.']).into();
    }
    if matches!(kind, "journal" | "book" | "essay_collection" | "report") {
        let prefix = if let Some(position) = text.find(['"', '“']) {
            let prefix = text[..position].trim_matches([' ', ',']);
            prefix.rsplit_once(':').map_or(prefix, |(_, tail)| tail.trim())
        } else { text.split(',').next().unwrap_or(text).trim() };
        let prefix = strip_signals(prefix);
        return AUTHORS.split(&prefix).map(|name| name.expect("author separator"))
            .filter_map(crate::short_forms::surname).collect::<Vec<_>>().join(" and ");
    }
    String::new()
}

fn pin_values(value: &str, expand_ranges: bool) -> Vec<String> {
    let mut values = Vec::new();
    for item in PIN_SEPARATOR.split(value) {
        let item = item.expect("pinpoint list separator");
        let numbers = PIN_NUMBER.find_all(item).map(|found| found.expect("pinpoint number").as_str()).collect::<Vec<_>>();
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
    let case = matches!(kind, "case" | "unreported");
    let law = matches!(kind, "statute" | "regulation" | "legislation");
    let unresolved = matches!(kind, "" | "other");
    if case || unresolved {
        if let Some(found) = PARAGRAPH.captures(text).expect("paragraph pinpoint") {
            return (pin_values(&found["values"], false).into_iter().map(|value| format!("par{value}")).collect(), Vec::new());
        }
    }
    if law || unresolved {
        let reporters = citations.iter().filter(|citation| citation.authority == crate::Authority::Case)
            .flat_map(|citation| {
                let core = spaced(&citation.span.text);
                text.match_indices(core.as_str()).map(|(start, _)| start..start + core.len()).collect::<Vec<_>>()
            }).collect::<Vec<_>>();
        let provision = SECTION.captures_all(text).map(|found| found.expect("provision pinpoint"))
            .find(|found| !reporters.iter().any(|span| span.contains(&found.get(0).unwrap().start())));
        if let Some(provision) = provision {
            let mut values = Vec::new();
            for item in PIN_SEPARATOR.split(&provision["values"]) {
                if let Some(found) = PROVISION_VALUE.find(item.expect("provision separator")).expect("provision value") {
                    values.push(format!("sec{}", found.as_str().chars().filter(|c| !c.is_whitespace()).collect::<String>().replace('–', "-")));
                }
            }
            return (values, Vec::new());
        }
    }
    if !law {
        if let Some(found) = PAGE.captures(text).expect("page pinpoint") {
            return (Vec::new(), pin_values(&found["values"], true).into_iter().filter(|value| value.bytes().all(|c| c.is_ascii_digit()))
                .map(|value| value.parse::<BigUint>().expect("decimal pinpoint").to_string()).collect());
        }
    }
    (Vec::new(), Vec::new())
}

fn kind(text: &str, anchors: &[String]) -> &'static str {
    if full_match(&PURE_REFERENCE, text) { return "other"; }
    if anchors.iter().any(|kind| kind == "book") { return if matches(&ESSAY, text) { "essay_collection" } else { "book" }; }
    if anchors.iter().any(|kind| kind == "journal") && text.contains(['"', '“']) { return "journal"; }
    if anchors.iter().any(|kind| kind == "statute") { return "statute"; }
    if anchors.iter().any(|kind| matches!(kind.as_str(), "neutral" | "reporter")) { return "case"; }
    if anchors.iter().any(|kind| kind == "journal") { return "journal"; }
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
    // A part cut before what follows it ends on the comma or semicolon that led on ("2009 BCSC 386,"), no citation's.
    let value = stripped.trim().trim_end_matches(['.', ',', ';', ':']).trim();
    if crate::short_forms::is_reference(value) { return value.into(); }
    let want = |citation: &&crate::Citation| citation.form == crate::Form::Full && match kind {
        "case" => citation.authority == crate::Authority::Case,
        "statute" => matches!(citation.authority, crate::Authority::Statute | crate::Authority::Regulation | crate::Authority::Constitution),
        "journal" => citation.authority == crate::Authority::Journal && citation.fields.volume.is_some(),
        _ => false,
    };
    let start = citations.iter().filter(|citation| want(citation))
        .filter_map(|citation| value.find(spaced(&citation.span.text).as_str()))
        .min();
    value[start.unwrap_or(0)..].into()
}

fn embedded_source(text: &str, citations: &[&crate::Citation]) -> bool {
    for signal in EMBEDDED.find_all(text) {
        let signal = signal.expect("embedded source signal");
        if text[..signal.start()].chars().count() < 3 { continue; }
        let tail = text[signal.end()..].chars().take(320).collect::<String>();
        if crate::short_forms::is_reference(&tail) || citations.iter().any(|citation| citation.form == crate::Form::Full
            && citation.authority != crate::Authority::Webpage
            && tail.contains(spaced(&citation.span.text).as_str())) {
            return true;
        }
    }
    false
}

/// A link without the brackets that enclose it or the punctuation after it ("[perma.cc/KN7T-FJ4C].").
pub(super) fn bare_link(found: &str) -> &str {
    found.trim_matches(['<', '>', '[', ']', '.', ',', ';', ' '])
}

/// The path an address runs on with after a stray space that broke it mid-word ("…/rights-for-nature-ho
/// w-granting-a-river-personhood-could-help-protect-it-157117/"): one space, then a lowercase word holding a "/".
fn broken_address_tail<'a>(text: &'a str, end: usize, raw: &str) -> Option<&'a str> {
    if !raw.ends_with(|c: char| c.is_ascii_alphanumeric()) { return None; }
    let rest = text[end..].strip_prefix(' ')?;
    if !rest.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) { return None; }
    let word = rest.split(char::is_whitespace).next().unwrap_or("");
    let word = word.trim_end_matches(['.', ',', ';', ':', ')', ']', '>']);
    word.contains('/').then_some(word)
}

/// Whether the broken pieces join unmistakably: both sides of the space lie inside hyphenated slug words and the
/// rest holds only the characters of a lowercase path.
fn rejoins(link: &str, tail: &str) -> bool {
    link.rsplit('/').next().is_some_and(|segment| segment.contains('-'))
        && tail.split('/').next().is_some_and(|segment| segment.contains('-'))
        && tail.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-/_%.#?=&~".contains(c))
}

/// A typeset space in a citation ("Int\u{2009}J", a no-break space) read as the space the source
/// grammars match.
pub(crate) fn spaced(text: &str) -> String {
    text.replace(typeset_space, " ")
}

fn typeset_space(character: char) -> bool {
    character != ' ' && character.is_whitespace() && !character.is_control()
}

/// The fields of a source written `text`, with the splitter's `anchors` in it and the finder's `citations`.
pub(super) fn extract_fields(text: &str, anchors: &[String], citations: &[&crate::Citation]) -> SourceFields {
    // The fields are text, with no offsets to keep.
    let spaced = spaced(text.trim());
    let text = spaced.as_str();
    let kind = kind(text, anchors);
    let styled = strip_signals(text);
    let (fragments, pages) = pinpoints(&styled, kind, citations);
    // An address written after "online:" without its scheme or brackets is read when no other is written.
    let found = URL.find(text).expect("source URL").map(|found| (found.as_str(), found.end(), false))
        .or_else(|| ONLINE_ADDRESS.captures(text).expect("unbracketed online address")
            .map(|found| { let address = found.name("address").unwrap(); (address.as_str(), address.end(), true) }));
    // A site's name written before the address it stands for ("<publications.gc.ca>
    // [https://publications.gc.ca/collections/…pdf]") gives way to that address.
    let found = found.map(|(raw, end, unbracketed)| {
        let site = |link: &str| link.split_once("://").map_or(link, |(_, rest)| rest).trim_start_matches("www.").to_owned();
        let domain = site(bare_link(raw));
        let full = (!domain.contains('/')).then(|| URL.find(&text[end..]).expect("source URL")).flatten()
            .filter(|next| site(bare_link(next.as_str())).strip_prefix(domain.as_str()).is_some_and(|path| path.starts_with('/')));
        full.map_or((raw, end, unbracketed), |next| (next.as_str(), end + next.end(), false))
    });
    let link = found.map_or_else(|| "other".to_owned(), |(raw, end, unbracketed)| {
        let link = bare_link(raw);
        match broken_address_tail(text, end, raw) {
            Some(tail) if rejoins(link, tail) => format!("{link}{tail}"),
            // An unbracketed address a space visibly breaks, past mending, is no address to link.
            Some(_) if unbracketed => "other".to_owned(),
            _ => link.to_owned(),
        }
    });
    let mut reasons = Vec::new();
    if embedded_source(&styled, citations) { reasons.push("embedded_second_source"); }
    if styled.is_empty() { reasons.push("missing_citation_surface"); }
    let bare = bare_citation(&styled, kind, citations);
    if bare.is_empty() { reasons.push("missing_bare_citation"); }
    SourceFields { status: if reasons.is_empty() { "complete" } else { "partial" }.into(),
        corrected: text.into(), kind: kind.into(), link_candidate: link, pinpoint_fragments: fragments,
        page_pinpoints: pages, bare_citation: bare, short_form: short_form(&styled, kind),
        citation_with_style: styled, reasons: reasons.into_iter().map(String::from).collect() }
}
