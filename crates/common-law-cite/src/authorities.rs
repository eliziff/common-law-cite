//! Document-level authority summaries: representative citation, name, text, and history parent.

use crate::model::{Citation, Form, Format, ParentheticalKind};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize)]
pub struct AuthoritiesRequest { pub citations: Vec<Citation>, pub authorities: Vec<Vec<usize>> }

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
fn borrowed(c: &Citation) -> bool { crate::has_reason(c, "ocr_twin") || crate::has_reason(c, "titled_chapter") }

/// Picks an authority's representative full citation (keyed, non-docket, non-borrowed preferred).
pub fn representative<'a>(full: &[&'a Citation]) -> Option<&'a Citation> {
    let (keyed, nd) = (|c: &Citation| c.key.is_some(), |c: &Citation| c.format != Some(Format::Docket));
    full.iter().find(|c| keyed(c) && c.format.is_some() && nd(c) && !borrowed(c))
        .or_else(|| full.iter().find(|c| keyed(c) && nd(c) && !borrowed(c)))
        .or_else(|| full.iter().find(|c| keyed(c) && nd(c)))
        .or_else(|| full.iter().find(|c| keyed(c))).or_else(|| full.first()).copied()
}

/// Document-assigned name from the representative's style/anchor/instrument title or sibling style.
fn name(rep: &Citation, full: &[&Citation]) -> Option<String> {
    let norm = crate::text::normalize_javascript_whitespace;
    let written = |c: &Citation| c.name.as_ref().map(|s| norm(&s.text)).or_else(|| c.short_name.as_deref().map(norm)).filter(|t| !t.is_empty());
    written(rep).or_else(|| rep.fields.anchor_title.as_ref().map(|t| norm(&t.text)))
        .or_else(|| rep.fields.instrument_title.clone()).or_else(|| reference_work_title(rep))
        .or_else(|| full.iter().find_map(|c| written(c))).filter(|t| !t.is_empty())
}

/// Opening title of a dictionary, encyclopedia, or classic treatise citation before its first `,` or `(`.
fn reference_work_title(c: &Citation) -> Option<String> {
    let core = &c.core().text;
    (crate::has_reason(c, "book_treatise_grammar") || crate::has_reason(c, "dictionary_grammar") || crate::has_reason(c, "encyclopedia_grammar"))
        .then(|| crate::text::normalize_javascript_whitespace(&core[..core.find([',', '(']).unwrap_or(core.len())]))
}

/// Build per-authority readings and link subsequent-history children to their parent authority.
pub fn authorities(request: &AuthoritiesRequest) -> Vec<AuthorityReading> {
    let by_idx: crate::fx::FxMap<usize, &Citation> = request.citations.iter().map(|c| (c.index, c)).collect();
    let mut owner = crate::fx::FxMap::default();
    let mut readings: Vec<_> = request.authorities.iter().enumerate().map(|(pos, group)| {
        let full: Vec<_> = group.iter().filter_map(|idx| by_idx.get(idx).copied()).filter(|c| c.form == Form::Full).collect();
        for &idx in group { owner.insert(idx, pos); }
        let Some(chosen) = representative(&full) else { return AuthorityReading::default() };
        let court = (chosen.format != Some(Format::Neutral)).then(|| chosen.parentheticals.iter().find(|p| p.kind == ParentheticalKind::Court)).flatten();
        let core = &chosen.core().text;
        let citation = crate::text::normalize_javascript_whitespace(&match court { Some(c) => format!("{core} {}", c.span.text), None => core.clone() });
        AuthorityReading { representative: Some(chosen.index), name: name(chosen, &full), citation: Some(citation), history_of: None }
    }).collect();
    for citation in &request.citations {
        let Some(&parent) = owner.get(&citation.index) else { continue };
        for target in citation.history.iter().filter_map(|h| h.target) {
            let Some(&child) = owner.get(&target) else { continue };
            if child == parent || readings[child].history_of.is_some() { continue; }
            readings[child].history_of = Some(parent);
            if readings[child].name.is_none() { readings[child].name = readings[parent].name.clone(); }
        }
    }
    readings
}

#[derive(Clone, Debug, Deserialize)]
pub struct CaptionRequest { pub text: String, pub keys: Vec<String> }

/// Style of cause preceding a decision's own citation in a PDF caption (`"Name, citation"`).
pub fn caption_style_of_cause(request: &CaptionRequest) -> Option<String> {
    let balanced = |style: &str, open: char, close: char| style.matches(open).count() == style.matches(close).count();
    let text = crate::text::normalize_javascript_whitespace(&request.text);
    crate::extract(&text, &crate::Options::default()).into_iter().find_map(|citation| {
        let style = citation.name.as_ref()?;
        let key = citation.key.as_deref().map(str::to_owned).or_else(|| crate::key::key_for_text(&citation.core().text).ok())?;
        (citation.authority == crate::model::Authority::Case && request.keys.contains(&key)).then(|| {
            let written = text.get(style.start..style.end).unwrap_or(&style.text);
            // PDF reading order can put the adjacent date column between a caption and its citation.
            let written = &written[..written.to_ascii_lowercase().find(" date:").unwrap_or(written.len())];
            written.trim_end_matches(|character: char| character.is_whitespace() || character == ',').to_owned()
        })
    }).filter(|style| !style.is_empty() && !style.ends_with(':') && balanced(style, '(', ')') && balanced(style, '[', ']'))
}

#[derive(Clone, Debug, Deserialize)]
pub struct PinpointsRequest { pub text: String, pub start: usize, pub end: usize, #[serde(default)] pub strict: bool }

pub use crate::model::PinpointValue;

/// Pinpoints in a UTF-16 selection, inferring kind from up to three preceding locator words.
pub fn pinpoints_at(request: &PinpointsRequest) -> Vec<PinpointValue> {
    let text = request.text.as_str();
    let utf16 = |byte: usize| crate::text::utf16_len(&text[..byte]);
    let (mut start, mut end) = (crate::text::utf16_byte_ceil(text, request.start), crate::text::utf16_byte_ceil(text, request.end).min(text.len()));
    let trimmed = text.get(start..end).unwrap_or("").trim();
    if trimmed.is_empty() { return Vec::new(); }
    start += text[start..end].find(trimmed).unwrap_or(0);
    end = start + trimmed.len();
    let mut from = start;
    for _ in 0..=3 {
        for lead in ["Ibid ", "Ibid, "] {
            let read = format!("{lead}{}", &text[from..end]);
            let found: Vec<_> = crate::find::find_references(&read).into_iter().flat_map(|c| c.pinpoints)
                .filter(|p| from + p.span.end > start + lead.len()).collect();
            if !found.is_empty() {
                return found.iter().map(|p| PinpointValue::read(p, utf16(from + p.span.start - lead.len()), utf16(from + p.span.end - lead.len()))).collect();
            }
        }
        if from == 0 { break; }
        from = text[..from.saturating_sub(1)].rfind(' ').map_or(0, |sp| sp + 1);
    }
    if request.strict { return Vec::new(); }
    let value: Vec<_> = trimmed.split(['-', '\u{2013}', '\u{2014}']).map(str::trim).collect();
    vec![PinpointValue { kind: crate::model::PinpointKind::Page, text: value.join("-"), first: value[0].to_owned(),
        last: value.get(1).map(|l| (*l).to_owned()), start: utf16(start), end: utf16(end) }]
}
