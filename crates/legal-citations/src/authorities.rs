//! Document-level authority summaries: representative citation, name, text, and history parent.

use crate::model::{Citation, Form, Format, ParentheticalKind};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize)]
pub struct AuthoritiesRequest {
    pub citations: Vec<Citation>,
    /// Each authority's citations, by index, as `resolve` groups them.
    pub authorities: Vec<Vec<usize>>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
#[cfg_attr(feature = "binding-types", ts(optional_fields, rename = "CitedAuthorityReading"))]
#[serde(rename_all = "camelCase")]
pub struct AuthorityReading {
    /// The full citation that represents the authority; none where it is cited only by reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub representative: Option<usize>,
    /// The name the document gives it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Citation text with trailing court when the core omits it (`"1961 CanLII 7 (SCC)"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation: Option<String>,
    /// The authority (by position in `authorities`) whose subsequent history it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_of: Option<usize>,
}

/// Excludes OCR-twin and chapter-borrowed citations from acting as representatives.
fn borrowed(citation: &Citation) -> bool {
    crate::has_reason(citation, "ocr_twin") || crate::has_reason(citation, "titled_chapter")
}

/// Picks an authority's representative full citation (keyed, non-docket, non-borrowed preferred).
pub fn representative<'a>(full: &[&'a Citation]) -> Option<&'a Citation> {
    let docket = |citation: &Citation| citation.format == Some(Format::Docket);
    full.iter().find(|citation| citation.key.is_some() && citation.format.is_some() && !docket(citation) && !borrowed(citation))
        .or_else(|| full.iter().find(|citation| citation.key.is_some() && !docket(citation) && !borrowed(citation)))
        .or_else(|| full.iter().find(|citation| citation.key.is_some() && !docket(citation)))
        .or_else(|| full.iter().find(|citation| citation.key.is_some())).or_else(|| full.first())
        .copied()
}

/// Document-assigned name from the representative's style/anchor/instrument title or sibling style.
fn name(representative: &Citation, full: &[&Citation]) -> Option<String> {
    let written = |citation: &Citation| citation.style.as_ref().map(|style| crate::text::normalize_javascript_whitespace(&style.text)).filter(|text| !text.is_empty());
    written(representative)
        .or_else(|| representative.fields.anchor_title.as_ref().map(|title| crate::text::normalize_javascript_whitespace(&title.text)))
        .or_else(|| representative.fields.instrument_title.clone()).or_else(|| reference_work_title(representative))
        .or_else(|| full.iter().find_map(|citation| written(citation))).filter(|text| !text.is_empty())
}

/// Opening title of a dictionary or encyclopedia citation before its first `,` or `(`.
fn reference_work_title(citation: &Citation) -> Option<String> {
    (crate::has_reason(citation, "dictionary_grammar") || crate::has_reason(citation, "encyclopedia_grammar")).then(|| {
        let text = citation.span.text.as_str();
        crate::text::normalize_javascript_whitespace(&text[..text.find([',', '(']).unwrap_or(text.len())])
    })
}

/// Build per-authority readings and link subsequent-history children to their parent authority.
pub fn authorities(request: &AuthoritiesRequest) -> Vec<AuthorityReading> {
    let by_index = |index: usize| request.citations.iter().find(|citation| citation.index == index);
    let mut owner = std::collections::HashMap::new();
    let mut readings = request.authorities.iter().enumerate().map(|(position, group)| {
        let full = group.iter().filter_map(|&index| by_index(index)).filter(|citation| citation.form == Form::Full).collect::<Vec<_>>();
        for &index in group { owner.insert(index, position); }
        let Some(chosen) = representative(&full) else { return AuthorityReading::default() };
        // A core that does not name its court (a CanLII ID, a reporter) keeps the court written after it.
        let court = (chosen.format != Some(Format::Neutral)).then(|| chosen.parentheticals.iter()
            .find(|parenthetical| parenthetical.kind == ParentheticalKind::Court)).flatten();
        let citation = crate::text::normalize_javascript_whitespace(&[Some(chosen.span.text.as_str()), court.map(|court| court.span.text.as_str())]
            .into_iter().flatten().collect::<Vec<_>>().join(" "));
        AuthorityReading { representative: Some(chosen.index), name: name(chosen, &full), citation: Some(citation), history_of: None }
    }).collect::<Vec<_>>();
    for citation in &request.citations {
        let Some(&parent) = owner.get(&citation.index) else { continue };
        for target in citation.history.iter().filter_map(|history| history.target) {
            let Some(&child) = owner.get(&target) else { continue };
            if child == parent || readings[child].history_of.is_some() { continue; }
            readings[child].history_of = Some(parent);
            if readings[child].name.is_none() { readings[child].name = readings[parent].name.clone(); }
        }
    }
    readings
}

#[derive(Clone, Debug, Deserialize)]
pub struct CaptionRequest {
    pub text: String,
    /// The identity keys that name the decision.
    pub keys: Vec<String>,
}

/// Style of cause preceding a decision's own citation in a PDF caption (`"Name, citation"`).
pub fn caption_style_of_cause(request: &CaptionRequest) -> Option<String> {
    let balanced = |style: &str, open: char, close: char| style.matches(open).count() == style.matches(close).count();
    let text = crate::text::normalize_javascript_whitespace(&request.text);
    crate::extract(&text, &crate::Options::default()).into_iter().find_map(|citation| {
        let style = citation.style.as_ref()?;
        let key = crate::key::key_for_text(&citation.span.text).ok().or(citation.key.clone())?;
        (citation.authority == crate::model::Authority::Case && request.keys.contains(&key)).then(|| {
            let written = text.get(style.start..style.end).unwrap_or(&style.text);
            // PDF reading order can put the adjacent date column between a caption and its citation.
            let written = &written[..written.to_ascii_lowercase().find(" date:").unwrap_or(written.len())];
            written.trim_end_matches(|character: char| character.is_whitespace() || character == ',').to_owned()
        })
    }).filter(|style| !style.is_empty() && !style.ends_with(':') && balanced(style, '(', ')') && balanced(style, '[', ']'))
}

#[derive(Clone, Debug, Deserialize)]
pub struct PinpointsRequest {
    pub text: String,
    /// The selection, in UTF-16 units.
    pub start: usize,
    pub end: usize,
    /// No pinpoint where the selection has no locator words; else a bare value is a page.
    #[serde(default)]
    pub strict: bool,
}


pub use crate::model::PinpointValue;

/// Pinpoints in a UTF-16 selection, inferring kind from up to three preceding locator words.
pub fn pinpoints_at(request: &PinpointsRequest) -> Vec<PinpointValue> {
    let text = request.text.as_str();
    let byte = |utf16: usize| {
        let mut units = 0;
        for (at, character) in text.char_indices() {
            if units >= utf16 { return at; }
            units += character.len_utf16();
        }
        text.len()
    };
    let utf16 = |byte: usize| text[..byte].encode_utf16().count();
    let (mut start, mut end) = (byte(request.start), byte(request.end).min(text.len()));
    while start < end && text[start..].starts_with(char::is_whitespace) { start += text[start..].chars().next().unwrap().len_utf8(); }
    while end > start && text[..end].ends_with(char::is_whitespace) { end -= text[..end].chars().next_back().unwrap().len_utf8(); }
    if start >= end { return Vec::new(); }
    let mut from = start;
    for _ in 0..=3 {
        for lead in ["Ibid ", "Ibid, "] {
            let read = format!("{lead}{}", &text[from..end]);
            let found = crate::find::find_references(&read).into_iter().flat_map(|citation| citation.pinpoints)
                .filter(|pinpoint| from + pinpoint.span.end > start + lead.len()).collect::<Vec<_>>();
            if !found.is_empty() {
                return found.iter().map(|pinpoint| PinpointValue::read(pinpoint,
                    utf16(from + pinpoint.span.start - lead.len()), utf16(from + pinpoint.span.end - lead.len()))).collect();
            }
        }
        if from == 0 { break; }
        // One more word back, to the space before it.
        from = text[..from.saturating_sub(1)].rfind(' ').map_or(0, |space| space + 1);
    }
    if request.strict { return Vec::new(); }
    let value = text[start..end].split(['-', '\u{2013}', '\u{2014}']).map(str::trim).collect::<Vec<_>>();
    vec![PinpointValue { kind: crate::model::PinpointKind::Page, text: value.join("-"), first: value[0].to_owned(),
        last: value.get(1).map(|last| (*last).to_owned()), start: utf16(start), end: utf16(end) }]
}
