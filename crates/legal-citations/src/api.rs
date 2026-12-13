//! JSON-in, JSON-out surface shared by the Python, WASM and CLI bindings.
//!
//! Every binding forwards `(method, request JSON)` to [`call`] and parses the
//! response JSON, so behavior, validation and offset conversion live here once.
//! The typed helpers ([`extract`], [`key`], ...) are the same operations for
//! Rust callers that want to skip JSON.
//!
//! Requests are JSON objects with camelCase keys; unknown keys are rejected so
//! a typo never silently falls back to a default. Responses are JSON objects.
//! Citation JSON is versioned by [`SCHEMA_VERSION`]; its TypeScript declarations are generated from the types. Each method's request and response are the types [`call`] reads and writes for it.
//!
//! Offsets in requests and responses are in the request's `offsetUnit`
//! (`byte`, `char` = Unicode scalar values, `utf16` = JavaScript code units),
//! default `byte`. Bindings set their language's natural unit.

use crate::format::{self as format_stage, Language};
use crate::model::{Citation, Form, Span};
use crate::text::ScalarText;
use crate::{
    annotate as annotate_stage, clean as clean_stage, key as key_stage,
    registry as registry_stage, url as url_stage, OffsetUnit, Options,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

mod types;
pub use types::*;

/// Version of the citation JSON shape.
/// Bumped on any breaking change to the serialized [`Citation`] shape; additive
/// optional fields do not bump it.
pub const SCHEMA_VERSION: u32 = 5;

/// Dispatch one JSON request. `request_json` may be empty for methods that take
/// no arguments.
pub fn call(method: &str, request_json: &str) -> Result<String, ApiError> {
    let request = if request_json.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(request_json)
            .map_err(|error| ApiError::invalid(format!("request is not valid JSON: {error}")))?
    };
    call_json(method, request)
}

/// Serialize the typed response directly for bindings and JSON Lines clients.
pub fn call_json(method: &str, request: Value) -> Result<String, ApiError> {
    let mut bytes = Vec::new();
    dispatch(method, request, &mut serde_json::Serializer::new(&mut bytes))?;
    Ok(String::from_utf8(bytes).expect("JSON is UTF-8"))
}

/// [`call`] over parsed JSON values.
pub fn call_value(method: &str, request: Value) -> Result<Value, ApiError> {
    dispatch(method, request, serde_json::value::Serializer)
}

fn dispatch<S: serde::Serializer>(method: &str, request: Value, output: S) -> Result<S::Ok, ApiError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| serialize_response(method, request, output)))
        .unwrap_or_else(|_| Err(ApiError::new(ErrorCode::InternalError, "citation engine failed to process request")))
}

fn serialize_response<S: serde::Serializer>(method: &str, request: Value, output: S) -> Result<S::Ok, ApiError> {
    let result = match method {
        "extract" => extract(&parse(method, request)?)?.serialize(output),
        "registerExtents" => {
            let request: RegisterExtentsRequest = parse(method, request)?;
            crate::extents::register(&request.pack);
            ().serialize(output)
        }
        "resolve" => resolve(&parse(method, request)?)?.serialize(output),
        "authorities" => crate::authorities::authorities(&parse(method, request)?).serialize(output),
        "splitSources" => {
            let request: SplitSourcesRequest = parse(method, request)?;
            split_sources(&request).serialize(output)
        }
        "sourceFields" => {
            let request: SourceFieldsRequest = parse(method, request)?;
            crate::source::extract_text_fields(&request.text, request.jurisdiction_priority.as_deref().is_some_and(crate::source::us_jurisdiction)).serialize(output)
        }
        "key" => key(&parse(method, request)?).serialize(output),
        "keyForText" => key_for_text(&parse(method, request)?)?.serialize(output),
        "format" => format(&parse(method, request)?)?.serialize(output),
        "url" => url(&parse(method, request)?)?.serialize(output),
        "sourceAnchor" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Request { url: String, kind: String, labels: Vec<String>, depth: Option<usize> }
            let request: Request = parse(method, request)?;
            request.labels.iter().map(|label| url_stage::source_anchor_within(&request.url, &request.kind, label, request.depth))
                .collect::<Vec<_>>().serialize(output)
        },
        "annotate" => annotate(&parse(method, request)?)?.serialize(output),
        "clean" => clean(&parse(method, request)?)?.serialize(output),
        "registry" => registry(&parse(method, request)?)?.serialize(output),
        "hasCitation" => has_citation(&parse(method, request)?).serialize(output),
        "version" => {
            parse::<Empty>(method, request)?;
            version().serialize(output)
        }
        "warm" => {
            // `part: "layout"` builds only the cues a document's layout reads (a PDF parser's first
            // derivation); none builds everything. `step: N` builds only the warm-up's Nth step and answers how
            // many steps there are (`{"steps": …}`), for a host that stops warming when a document arrives.
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Warm { #[serde(default)] part: Option<String>, #[serde(default)] step: Option<usize> }
            let warm = parse::<Warm>(method, request)?;
            if let Some(step) = warm.step {
                return Ok(serde_json::json!({ "steps": crate::warm_step(step) }).serialize(output).expect("response serializes"));
            }
            match warm.part.as_deref() {
                None => crate::warm(),
                Some("layout") => crate::cues::warm_layout(),
                Some(other) => return Err(ApiError::new(ErrorCode::InvalidRequest,
                    format!("unknown warm part {other:?}; expected \"layout\""))),
            }
            Value::Object(Map::new()).serialize(output)
        }
        other => return Err(ApiError::new(ErrorCode::UnknownMethod, format!("unknown method {other:?}"))),
    };
    Ok(result.expect("response serializes"))
}

/// `page` at the CanLII anchor of `citation`'s pinpoint (only CanLII pages have one; none without `canada`).
#[cfg_attr(not(feature = "canada"), allow(unused_variables))]
fn with_pinpoint(page: &str, citation: &crate::Citation) -> String {
    #[cfg(feature = "canada")]
    return url_stage::with_pinpoint(page, citation);
    #[cfg(not(feature = "canada"))]
    page.to_owned()
}

fn parse<T: for<'de> Deserialize<'de>>(method: &str, mut request: Value) -> Result<T, ApiError> {
    if !request.is_object() {
        return Err(ApiError::invalid(format!(
            "{method}: request must be a JSON object"
        )));
    }
    normalize_options(method, &mut request)?;
    serde_json::from_value(request).map_err(|error| ApiError::invalid(format!("{method}: {error}")))
}

/// Normalize convenience-call options once, at the engine boundary.
fn normalize_options(method: &str, request: &mut Value) -> Result<(), ApiError> {
    let object = request.as_object_mut().ok_or_else(|| ApiError::invalid("request must be an object"))?;
    if !matches!(method, "extract" | "keyForText" | "format" | "url" | "annotate") { return Ok(()); }
    static OPTION_NAMES: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        serde_json::to_value(Options::default()).expect("options serialize")
            .as_object().unwrap().keys().cloned().collect()
    });
    let mut options = object.remove("options").unwrap_or_else(|| serde_json::json!({}));
    let target = options.as_object_mut().ok_or_else(|| ApiError::invalid("options must be an object"))?;
    for name in OPTION_NAMES.iter() {
        if let Some(value) = object.remove(name) {
            if target.insert(name.clone(), value).is_some() {
                return Err(ApiError::invalid(format!("duplicate option {name:?}")));
            }
        }
    }
    let has_extraction_options = !target.is_empty();
    let parsed: Options = serde_json::from_value(options.clone()).map_err(|error| ApiError::invalid(error.to_string()))?;
    for priority in &parsed.jurisdiction_priority {
        if registry_stage::registry().jurisdiction(priority).is_none() {
            return Err(ApiError::invalid(format!("unknown jurisdiction priority {priority:?}")));
        }
    }
    let extracts = match method {
        "format" | "url" => object.get("text").is_some_and(|value| !value.is_null()),
        "annotate" => object.get("annotations").is_none_or(Value::is_null),
        _ => true,
    };
    if !extracts && has_extraction_options {
        return Err(ApiError::invalid(format!("{method}: extraction options require text extraction")));
    }
    if matches!(method, "format" | "url") && !extracts && object.contains_key("offsetUnit") {
        return Err(ApiError::invalid(format!("{method}: offsetUnit requires text extraction")));
    }
    object.insert("options".into(), options);
    Ok(())
}

// ---------------------------------------------------------------- extract

/// Each note's [`QuoteCitationUnit`], the notes read on the engine's reading threads.
pub fn quote_citation_units(texts: Vec<String>) -> Vec<QuoteCitationUnit> {
    crate::read_each(texts, |text| quote_citation_unit(&text))
}

/// The note split recall-first, each part with the first authority it refers to: of the citations the split read, the first
/// that starts in it.
fn quote_citation_unit(text: &str) -> QuoteCitationUnit {
    let priority = crate::source::default_jurisdiction_priority();
    let citations = crate::extract(text, &Options { resolve: false, jurisdiction_priority: priority.clone(), ..Default::default() });
    let mut split = crate::source::split_cited(text, true, &priority, &citations);
    let references = split.parts.iter().map(|part| {
        let starting = citations.iter().filter(|citation| part.start <= citation.span.start && citation.span.start < part.end)
            .cloned().collect::<Vec<_>>();
        crate::source::references(std::slice::from_ref(part), Some(&starting), str::len).into_iter().next()
            .and_then(|item| item.references.into_iter().next()).map(|reference| reference.text).unwrap_or_default()
    }).collect::<Vec<_>>();
    split_in_unit(text, OffsetUnit::Utf16, &mut split);
    let parts = split.parts.into_iter().zip(references).map(|(source, reference)| QuoteCitationPart { reference, source, first_page: None }).collect();
    QuoteCitationUnit { status: split.status, reasons: split.reasons, parts, delimiters: split.delimiters }
}

pub fn split_sources(request: &SplitSourcesRequest) -> crate::source::SourceSplit {
    let mut result = crate::source::split(&request.text, request.recall_first, &request.jurisdiction_priority);
    split_in_unit(&request.text, request.offset_unit, &mut result);
    result
}

/// A split's parts and delimiters in `unit`.
fn split_in_unit(text: &str, unit: OffsetUnit, split: &mut crate::source::SourceSplit) {
    let document = ScalarText::new(text);
    in_unit(&document, unit, &mut [], &mut split.parts);
    for (start, end, _) in &mut split.delimiters {
        *start = from_byte(&document, *start, unit);
        *end = from_byte(&document, *end, unit);
    }
}

/// Every offset in `parts` (their extents and anchor spans) mapped by `convert`.
fn map_part_offsets(parts: &mut [crate::source::SourcePart], convert: impl Fn(usize) -> usize) {
    for part in parts {
        for (start, end) in &mut part.anchor_spans {
            *start = convert(*start);
            *end = convert(*end);
        }
        part.start = convert(part.start);
        part.end = convert(part.end);
    }
}

/// [`crate::extract`] with offsets converted to `request.offset_unit`.
pub fn extract(request: &ExtractRequest) -> Result<ExtractResponse, ApiError> {
    let document = ScalarText::new(&request.text);
    let (citations, source_parts, resolutions) = extract_citations(&document, &request.options, request.offset_unit)?;
    Ok(ExtractResponse {
        schema_version: SCHEMA_VERSION,
        offset_unit: request.offset_unit,
        authorities: crate::resolve::authorities_with_resolutions(&citations, &[], &resolutions),
        citations,
        source_parts,
        resolutions,
    })
}

fn from_byte(document: &ScalarText<'_>, byte: usize, unit: OffsetUnit) -> usize {
    match unit {
        OffsetUnit::Byte => byte,
        OffsetUnit::Char => document.scalar_at_byte(byte).expect("source boundary"),
        OffsetUnit::Utf16 => document.utf16_at_byte(byte).expect("source boundary"),
    }
}

type ExtractedCitations = (Vec<Citation>, Vec<crate::source::SourcePart>, Vec<crate::resolve::Resolution>);

fn extract_citations(
    document: &ScalarText<'_>,
    options: &Options,
    unit: OffsetUnit,
) -> Result<ExtractedCitations, ApiError> {
    let options = byte_options(document, options, unit)?;
    let (mut citations, mut parts, resolutions) = crate::extract_with_parts(document.value, &options);
    in_unit(document, unit, &mut citations, &mut parts);
    Ok((citations, parts, resolutions))
}

fn byte_options(document: &ScalarText<'_>, options: &Options, unit: OffsetUnit) -> Result<Options, ApiError> {
    let mut options = options.clone();
    if let Some(notes) = options.notes.as_mut() {
        byte_notes(document, notes, unit, "options.notes[]")?;
        check_notes("extract", notes)?;
    }
    if let Some(units) = options.units.as_mut() {
        for u in units {
            u.start = to_byte(document, u.start, unit, "options.units[].start")?;
            u.end = to_byte(document, u.end, unit, "options.units[].end")?;
            if u.start > u.end {
                return Err(ApiError::new(
                    ErrorCode::InvalidOffset,
                    "extract: unit starts after its end",
                ));
            }
        }
    }
    Ok(options)
}

/// Every note starts before it ends and no two overlap.
fn check_notes(method: &str, notes: &[crate::NoteRange]) -> Result<(), ApiError> {
    if let Some(note) = notes.iter().find(|note| note.start > note.end) {
        return Err(ApiError::new(ErrorCode::InvalidOffset, format!("{method}: note {} starts after its end", note.number)));
    }
    let mut ranges = notes.iter().map(|note| (note.start, note.end)).collect::<Vec<_>>();
    ranges.sort_unstable();
    if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(ApiError::invalid(format!("{method}: note ranges overlap")));
    }
    Ok(())
}

/// Note ranges and anchors in `unit` read as byte offsets of `document`.
fn byte_notes(document: &ScalarText<'_>, notes: &mut [crate::NoteRange], unit: OffsetUnit, what: &str) -> Result<(), ApiError> {
    for note in notes {
        note.start = to_byte(document, note.start, unit, &format!("{what}.start"))?;
        note.end = to_byte(document, note.end, unit, &format!("{what}.end"))?;
        if let Some(anchor) = note.anchor {
            note.anchor = Some(to_byte(document, anchor, unit, &format!("{what}.anchor"))?);
        }
    }
    Ok(())
}

fn to_byte(
    document: &ScalarText<'_>,
    offset: usize,
    unit: OffsetUnit,
    what: &str,
) -> Result<usize, ApiError> {
    let byte = match unit {
        OffsetUnit::Byte => document.value.is_char_boundary(offset).then_some(offset),
        OffsetUnit::Char => document.byte_at_scalar(offset),
        OffsetUnit::Utf16 => document.byte_at_utf16(offset),
    };
    byte.ok_or_else(|| {
        ApiError::new(
            ErrorCode::InvalidOffset,
            format!("{what}: {offset} is not a {unit:?} boundary inside the text"),
        )
    })
}

/// Every byte offset the engine gives (citations' spans, pinpoints, parentheticals and history; parts' extents and
/// anchors) in `unit`; the engine's offsets are always character boundaries of `document`.
fn in_unit(document: &ScalarText<'_>, unit: OffsetUnit, citations: &mut [Citation], parts: &mut [crate::source::SourcePart]) {
    if unit == OffsetUnit::Byte { return; }
    let convert = |byte| from_byte(document, byte, unit);
    map_citation_offsets(citations, convert);
    map_part_offsets(parts, convert);
}

/// Every offset in `citations` (spans, pinpoints, parentheticals, history) mapped by `convert`.
fn map_citation_offsets(citations: &mut [Citation], convert: impl Fn(usize) -> usize) {
    let convert_span = |span: &mut Span| {
        span.start = convert(span.start);
        span.end = convert(span.end);
    };
    for citation in citations {
        convert_span(&mut citation.span);
        convert_span(&mut citation.full_span);
        if let Some(pin_cite) = citation.fields.pin_cite.as_mut() {
            convert_span(pin_cite);
        }
        if let Some(short) = citation.fields.explicit_short_span.as_mut() {
            convert_span(short);
        }
        if let Some(reference) = citation.fields.inline_reference.as_mut() {
            convert_span(&mut reference.span);
        }
        if let Some(title) = citation.fields.anchor_title.as_mut() {
            convert_span(title);
        }
        if let Some(mention) = citation.fields.anchor_mention.as_mut() {
            convert_span(mention);
        }
        if let Some(signal) = citation.signal.as_mut() {
            convert_span(signal);
        }
        if let Some(style) = citation.style.as_mut() {
            convert_span(style);
        }
        for pinpoint in &mut citation.pinpoints {
            convert_span(&mut pinpoint.span);
        }
        for parenthetical in &mut citation.parentheticals {
            convert_span(&mut parenthetical.span);
        }
        for history in &mut citation.history {
            convert_span(&mut history.span);
        }
    }
}

// ---------------------------------------------------------------- resolve

pub fn resolve(request: &ResolveRequest) -> Result<ResolveResponse, ApiError> {
    let unit = request.offset_unit;
    let document = request.text.as_deref().map(ScalarText::new);
    let mut citations = request.citations.clone();
    let mut notes = request.notes.clone();
    let mut source_parts = request.source_parts.clone();
    crate::source::read_host_fields(&mut source_parts);
    if unit != OffsetUnit::Byte {
        let Some(document) = document.as_ref() else {
            return Err(ApiError::invalid("resolve: an offsetUnit other than byte needs the text"));
        };
        // The resolver reads offsets as bytes of the text; the citations go back in `unit`.
        let failed = std::cell::Cell::new(None);
        let byte = |offset| to_byte(document, offset, unit, "resolve").unwrap_or_else(|_| { failed.set(Some(offset)); 0 });
        map_citation_offsets(&mut citations, byte);
        map_part_offsets(&mut source_parts, byte);
        if let Some(offset) = failed.get() {
            return Err(ApiError::new(ErrorCode::InvalidOffset,
                format!("resolve: {offset} is not a {unit:?} boundary inside the text")));
        }
        if let Some(notes) = notes.as_mut() { byte_notes(document, notes, unit, "notes[]")?; }
    }
    let mut indices = std::collections::HashSet::new();
    for citation in &mut citations {
        if !indices.insert(citation.index) {
            return Err(ApiError::invalid("resolve: citation indices must be unique"));
        }
        if citation.span.start > citation.span.end {
            return Err(ApiError::invalid("resolve: citation start is after its end"));
        }
        // Recompute identity and references from the supplied records. A caller
        // may have removed or edited citations since the previous resolution.
        citation.antecedent = None;
        citation.reasons.retain(|reason| reason != "source_alias_conflict");
        key_stage::identify(citation, true);
    }
    if let Some(notes) = notes.as_deref() { check_notes("resolve", notes)?; }
    if !source_parts.is_empty() {
        let Some(notes) = notes.as_deref().filter(|notes| !notes.is_empty()) else {
            return Err(ApiError::invalid("resolve: sourceParts require note ranges"));
        };
        let mut parts = source_parts.iter().collect::<Vec<_>>();
        parts.sort_by_key(|part| (part.start, part.end));
        if parts.windows(2).any(|pair| pair[0].end > pair[1].start) {
            return Err(ApiError::invalid("resolve: source parts overlap"));
        }
        for part in &parts {
            if part.start >= part.end || !notes.iter().any(|note|
                note.start <= part.start && part.end <= note.end)
                || part.anchor_spans.iter().any(|&(start, end)|
                    start >= end || start < part.start || end > part.end)
                || part.anchor_spans.windows(2).any(|pair| pair[0] > pair[1]) {
                return Err(ApiError::invalid("resolve: invalid source part extent or anchors"));
            }
        }
    }
    citations.sort_by_key(|citation| (citation.span.start, citation.index));
    if request.alias_groups.iter().any(|group| !indices.contains(&group.index)) {
        return Err(ApiError::invalid("resolve: alias group refers to an unknown citation index"));
    }
    let links = crate::aliases::source_links(&mut citations, &request.alias_groups);
    let order = request.reading_order.as_ref().map(|order| {
        let positions = citations.iter().enumerate().map(|(position, citation)| (citation.index, position))
            .collect::<std::collections::HashMap<_, _>>();
        if order.len() != citations.len() || order.iter().copied().collect::<std::collections::HashSet<_>>() != indices {
            return Err(ApiError::invalid("resolve: readingOrder must contain every citation index exactly once"));
        }
        Ok(order.iter().map(|index| positions[index]).collect::<Vec<_>>())
    }).transpose()?;
    let linking = crate::Linking::chosen(request.linking.as_ref(), request.resolution_tier);
    let resolutions = crate::resolve::resolve_with_sources(&citations, crate::resolve::ResolveInput {
        notes: notes.as_deref(),
        links: &links,
        reading_order: order,
        source_parts: &source_parts,
        linking: &linking,
        extents: &request.extents,
        text: request.text.as_deref(),
        authority_list: None,
        authority_table: None,
    });
    crate::resolve::set_antecedents(&mut citations, &resolutions);
    let authorities = crate::resolve::authorities_with_resolutions(&citations, &links, &resolutions);
    if let Some(document) = document.as_ref() { in_unit(document, unit, &mut citations, &mut []); }
    Ok(ResolveResponse { citations, resolutions, authorities })
}

// ---------------------------------------------------------------- key

/// The identity key of one full citation (see [`crate::key`]); `null` for
/// back references and authorities without a stable identity.
pub fn key(request: &KeyRequest) -> KeyResponse {
    let mut citation = request.citation.clone();
    key_stage::identify(&mut citation, true);
    KeyResponse { key_version: key_stage::KEY_VERSION.to_owned(), key: citation.key }
}

/// The key of the single citation in `text`, plus every citation's key.
pub fn key_for_text(request: &ExtractRequest) -> Result<KeyForTextResponse, ApiError> {
    let citations = extract_citations(&ScalarText::new(&request.text), &request.options, request.offset_unit)?.0;
    let (key, reason, message) = match key_stage::text_key(&citations, &request.text) {
        Ok(key) => (Some(key), None, None),
        Err(error) => (None, Some(error.reason().to_owned()), Some(error.to_string())),
    };
    let keys = citations
        .iter()
        .map(|citation| CitationKey {
            index: citation.index,
            text: citation.span.text.clone(),
            key: citation
                .key
                .clone()
                .or_else(|| citations.iter().find(|target| target.index == citation.authority_index())?.key.clone()),
        })
        .collect();
    Ok(KeyForTextResponse {
        key_version: key_stage::KEY_VERSION.to_owned(),
        key,
        reason,
        message,
        keys,
    })
}

// ---------------------------------------------------------------- format

fn format_style(request: &FormatRequest) -> Result<format_stage::Style, ApiError> {
    let guide = match request.style.as_deref().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("mcgill") => crate::CitationStyle::Mcgill,
        Some("coal") => crate::CitationStyle::Coal,
        Some("oscola") => crate::CitationStyle::Oscola,
        Some("aglc") => crate::CitationStyle::Aglc,
        Some("nzlsg") => crate::CitationStyle::Nzlsg,
        Some("bluebook") => crate::CitationStyle::Bluebook,
        Some(other) => {
            return Err(ApiError::invalid(format!(
                "format: unsupported style {other:?}; expected mcgill, coal, oscola, aglc, nzlsg, or bluebook"
            )));
        }
    };
    let language = api_language("format", request.language.as_deref())?;
    let range_dash = match request.range_dash.as_deref() {
        None | Some("-") => "-",
        Some("\u{2013}") => "\u{2013}",
        Some(other) => {
            return Err(ApiError::invalid(format!(
                "format: rangeDash must be \"-\" or \"\u{2013}\", got {other:?}"
            )))
        }
    };
    Ok(format_stage::Style {
        language,
        range_dash,
        guide,
    })
}

fn api_language(method: &str, code: Option<&str>) -> Result<Language, ApiError> {
    let Some(code) = code else { return Ok(Language::En); };
    match code.trim().to_ascii_lowercase().split('-').next() {
        Some("en") => Ok(Language::En),
        Some("fr") => Ok(Language::Fr),
        _ => Err(ApiError::invalid(format!("{method}: language must be en or fr"))),
    }
}

fn request_citations(
    method: &str,
    citation: &Option<Citation>,
    text: &Option<String>,
    options: &Options,
    offset_unit: OffsetUnit,
) -> Result<(Vec<Citation>, Vec<crate::resolve::Resolution>), ApiError> {
    match (citation, text) {
        (Some(citation), None) => Ok((vec![citation.clone()], Vec::new())),
        (None, Some(text)) => {
            let (citations, _, resolutions) = extract_citations(&ScalarText::new(text), options, offset_unit)?;
            Ok((citations, resolutions))
        }
        _ => Err(ApiError::invalid(format!(
            "{method}: pass exactly one of `citation` or `text`"
        ))),
    }
}

/// One citation rendered in McGill form: full citations with their pinpoints,
/// `Ibid` and `supra note N` back references. `citations` is the document the
/// citation came from, used to name a supra's antecedent.
pub fn format_citation(
    citation: &Citation,
    citations: &[Citation],
    style: format_stage::Style,
) -> Option<String> {
    let label =
        Some(format_stage::pinpoints(&citation.pinpoints, style)).filter(|label| !label.is_empty());
    match citation.form {
        Form::Full => Some(format_stage::full(citation, style)),
        Form::Ibid => Some(format_stage::ibid_in(label.as_deref(), style)),
        Form::Supra => {
            let note = citation.fields.note?;
            let short = citation
                .antecedent
                .and_then(|antecedent| {
                    citations
                        .iter()
                        .find(|candidate| candidate.index == antecedent)
                })
                .map(|antecedent| format_stage::short_label(antecedent, style.language))
                .or_else(|| {
                    citation
                        .style
                        .as_ref()
                        .map(|span| span.text.trim().trim_end_matches(',').trim().to_owned())
                        .filter(|name| !name.is_empty())
                })?;
            Some(format_stage::supra_in(&short, note, label.as_deref(), style))
        }
        _ => None,
    }
}

pub fn format(request: &FormatRequest) -> Result<FormatResponse, ApiError> {
    let style = format_style(request)?;
    if let Some(pinpoint) = &request.pinpoint {
        if request.citation.is_some() || request.text.is_some() {
            return Err(ApiError::invalid(
                "format: pass one of `citation`, `text` or `pinpoint`",
            ));
        }
        let items = pinpoint
            .locators
            .iter()
            .map(|locator| (locator.first.as_str(), locator.last.as_deref()))
            .collect::<Vec<_>>();
        return Ok(FormatResponse {
            citations: Vec::new(),
            pinpoint: Some(format_stage::pinpoint(pinpoint.kind, &items, style)),
        });
    }
    let (citations, _) =
        request_citations("format", &request.citation, &request.text, &request.options, request.offset_unit)?;
    Ok(FormatResponse {
        citations: citations
            .iter()
            .map(|citation| Formatted {
                index: citation.index,
                formatted: format_citation(citation, &citations, style),
            })
            .collect(),
        pinpoint: None,
    })
}

// ---------------------------------------------------------------- url

/// The public-source URL of each citation (CanLII, Justice Laws, Find Case
/// Law, legislation.gov.uk, CourtListener). A back reference gets its
/// antecedent's URL; `null` when no source is certain.
pub fn url(request: &UrlRequest) -> Result<UrlResponse, ApiError> {
    let (citations, resolutions) = request_citations("url", &request.citation, &request.text, &request.options, request.offset_unit)?;
    let language = api_language("url", request.language.as_deref())?;
    let source_urls = resolutions.into_iter().filter_map(|resolution|
        resolution.url.map(|url| (resolution.index, url)))
        .collect::<std::collections::HashMap<_, _>>();
    let urls = citations
        .iter()
        .map(|citation| {
            let authority = citations
                .iter()
                .find(|candidate| candidate.index == citation.authority_index())
                .unwrap_or(citation);
            let explicit = source_urls.get(&citation.index).cloned();
            let url = explicit.or_else(|| url_stage::url(authority, language)).map(|page| {
                if request.anchor && !source_urls.contains_key(&citation.index) {
                    with_pinpoint(&page, citation)
                } else {
                    page
                }
            });
            CitationUrl {
                index: citation.index,
                url,
            }
        })
        .collect();
    Ok(UrlResponse { urls })
}

// ---------------------------------------------------------------- annotate

fn clean_steps(method: &str, names: &[String]) -> Result<Vec<clean_stage::Step>, ApiError> {
    names
        .iter()
        .map(|name| {
            clean_stage::Step::from_name(name).ok_or_else(|| {
                ApiError::invalid(format!(
                    "{method}: unknown clean step {name:?}; expected html, xml, inline_whitespace, all_whitespace, underscores or zero_width"
                ))
            })
        })
        .collect()
}

fn template(value: &str, citation: &Citation) -> String {
    let mut output = value.replace("{index}", &citation.index.to_string());
    if output.contains("{key}") {
        output = output.replace("{key}", citation.key.as_deref().unwrap_or_default());
    }
    if output.contains("{form}") {
        output = output.replace("{form}", &serde_value_name(&citation.form));
    }
    if output.contains("{authority}") {
        output = output.replace("{authority}", &serde_value_name(&citation.authority));
    }
    if output.contains("{url}") {
        let url = url_stage::url(citation, Language::En).unwrap_or_default();
        output = output.replace("{url}", &url);
    }
    output
}

fn serde_value_name<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => name,
        _ => String::new(),
    }
}

fn planned_annotations(request: &AnnotateRequest) -> Result<Vec<annotate_stage::PreparedAnnotation>, ApiError> {
    let unbalanced = request.unbalanced_tags;
    let document = ScalarText::new(&request.text);
    let annotations = match &request.annotations {
        Some(annotations) => {
            annotations
                .iter()
                .map(|annotation| {
                    let start = to_byte(
                        &document,
                        annotation.start,
                        request.offset_unit,
                        "annotations[].start",
                    )?;
                    let end = to_byte(
                        &document,
                        annotation.end,
                        request.offset_unit,
                        "annotations[].end",
                    )?;
                    if start > end {
                        return Err(ApiError::new(
                            ErrorCode::InvalidOffset,
                            "annotation start is after its end",
                        ));
                    }
                    Ok(annotate_stage::Annotation { start, end, ..annotation.clone() })
                })
                .collect::<Result<Vec<_>, _>>()?
        }
        None => {
            let options = byte_options(&document, &request.options, request.offset_unit)?;
            let citations = crate::extract(&request.text, &options);
            annotate_stage::citation_annotations(&citations, request.span, |citation| {
                Some((
                    template(&request.before, citation),
                    template(&request.after, citation),
                ))
            })
        }
    };
    let source = request.source.as_deref().unwrap_or(&request.text);
    if let Some(offsets) = &request.source_offsets {
        if request.alignment.is_some() || !request.clean_steps.is_empty() {
            return Err(ApiError::invalid("annotate: sourceOffsets cannot be combined with alignment or cleanSteps"));
        }
        if offsets.len() != annotations.len() {
            return Err(ApiError::invalid("annotate: sourceOffsets must have one span per annotation"));
        }
        let document = ScalarText::new(source);
        let mapped = offsets.iter().map(|[start, end]| Ok(
            to_byte(&document, *start, request.offset_unit, "sourceOffsets[].start")?..
            to_byte(&document, *end, request.offset_unit, "sourceOffsets[].end")?
        )).collect::<Result<Vec<_>, ApiError>>()?;
        return Ok(annotate_stage::prepare(source, &annotations, unbalanced, |index, _| Some(mapped[index].clone())));
    }
    if request.alignment.is_some() && !request.clean_steps.is_empty() {
        return Err(ApiError::invalid("annotate: alignment and cleanSteps are mutually exclusive"));
    }
    let cleaned = if source == request.text && request.alignment.is_none() {
        clean_stage::Cleaned::identity(source)
    } else if request.clean_steps.is_empty() {
        let map = clean_stage::SpanUpdater::new(&request.text, source,
            &clean_stage::placeholder_markup(source), request.alignment.as_deref()).map_err(ApiError::invalid)?;
        return Ok(annotate_stage::prepare(source, &annotations, unbalanced, |_, annotation|
            Some(map.byte(annotation.start, true)?..map.byte(annotation.end, false)?)));
    } else {
        let cleaned = clean_stage::clean(source, &clean_steps("annotate", &request.clean_steps)?);
        if cleaned.text != request.text {
            return Err(ApiError::invalid("annotate: cleaning source with cleanSteps does not produce text"));
        }
        cleaned
    };
    Ok(annotate_stage::source_annotations(source, &cleaned, &annotations, unbalanced))
}

pub fn annotate(request: &AnnotateRequest) -> Result<AnnotateResponse, ApiError> {
    Ok(AnnotateResponse { text: annotate_stage::render(
        request.source.as_deref().unwrap_or(&request.text), &planned_annotations(request)?) })
}

// ---------------------------------------------------------------- clean

pub fn clean(request: &CleanRequest) -> Result<CleanResponse, ApiError> {
    let steps = clean_steps("clean", &request.steps)?;
    Ok(CleanResponse {
        text: clean_stage::clean(&request.text, &steps).text,
    })
}

// ---------------------------------------------------------------- registry

/// The table names [`registry`] accepts, read from the serialized registry so
/// a new table is picked up without touching this file.
pub fn registry_tables() -> Vec<String> {
    registry_stage::try_source_registry()
        .map(|source| source.as_object().expect("registry tables").keys().cloned().collect())
        .unwrap_or_default()
}

fn unknown_table(table: &str) -> ApiError {
    ApiError::invalid(format!("registry: unknown table {table:?}; expected one of {}", registry_tables().join(", ")))
}

/// Source records retain upstream field names and values; matching uses the compiled index.
pub fn registry(request: &RegistryRequest) -> Result<Value, ApiError> {
    let source = registry_stage::try_source_registry().ok_or_else(|| {
        ApiError::invalid("registry: source records are not included in this build (enable the `registry-source` feature)")
    })?;
    let Some(table) = request.table.as_deref() else {
        if request.surface.is_some() { return Err(ApiError::invalid("registry: `surface` needs a `table`")); }
        return Ok(source.clone());
    };
    let data = source.get(table).ok_or_else(|| unknown_table(table))?;
    let Some(surface) = request.surface.as_deref() else { return Ok(data.clone()); };
    let index = registry_stage::registry();
    let row = |id: &str| -> Value {
        if table == "courts" || table == "jurisdictions" {
            data.as_array().expect("source records").iter().find(|row| row["id"].as_str() == Some(id))
                .expect("compiled index refers to source record").clone()
        } else {
            registry_stage::try_source_record(table, id)
                .expect("compiled source record")
                .clone()
        }
    };
    Ok(match table {
        "courts" => Value::Array(index.courts_by_surface(surface).iter().map(|court| row(court.id())).collect()),
        "reporters" => Value::Array(index.reporters_by_surface(surface).into_iter().map(|(reporter, canonical)|
            serde_json::json!({"reporter": row(reporter.id()), "canonical": canonical})).collect()),
        "laws" => Value::Array(index.series_candidates(surface).iter().map(|series| row(series.id())).collect()),
        "journals" => Value::Array(index.journals_by_surface(surface).iter().map(|journal| row(journal.id())).collect()),
        "jurisdictions" => Value::Array(index.jurisdiction(surface).into_iter().map(|jurisdiction| row(jurisdiction.id())).collect()),
        _ => return Err(ApiError::invalid(format!("registry: table {table:?} has no surface lookup"))),
    })
}

// ---------------------------------------------------------------- misc

pub fn has_citation(request: &HasCitationRequest) -> HasCitationResponse {
    HasCitationResponse {
        has_citation: crate::has_citation(&request.text),
    }
}

fn upstream_pins() -> Map<String, Value> {
    let blob = legal_grammar::table::Blob::new(legal_grammar::data("pins.bin"));
    let strings = blob.strings(0);
    let rows = blob.rows(2, 4);
    let mut map = Map::new();
    for row in 0..rows.len() {
        let project = strings.get(rows.get(row, 0)).to_owned();
        let entry = serde_json::json!({
            "repository": strings.get(rows.get(row, 1)),
            "version": strings.get(rows.get(row, 2)),
            "commit": strings.get(rows.get(row, 3)),
        });
        map.insert(project, entry);
    }
    map
}

pub fn version() -> VersionResponse {
    let registry = registry_stage::registry();
    let mut sources = std::collections::BTreeMap::new();
    for source in registry
        .reporters()
        .iter()
        .map(registry_stage::Reporter::source)
        .chain(registry.journals().iter().map(registry_stage::Journal::source))
    {
        *sources.entry(source.to_owned()).or_insert(0) += 1;
    }
    VersionResponse {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        schema_version: SCHEMA_VERSION,
        key_version: key_stage::KEY_VERSION.to_owned(),
        grammar: GrammarVersion {
            format: legal_grammar::GRAMMAR_CORPUS_FORMAT.to_owned(),
            entries: legal_grammar::load_tables().map_or(0, std::collections::BTreeMap::len),
            sha256: legal_grammar::grammar_corpus_sha256().to_owned(),
        },
        registry: RegistryVersion {
            jurisdictions: registry.jurisdictions().len(),
            courts: registry.courts().len(),
            reporters: registry.reporters().len(),
            series: registry.series().len(),
            journals: registry.journals().len(),
            sources,
            upstream: upstream_pins(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok_json(method: &str, request: &str) -> Value {
        serde_json::from_str(&call(method, request).unwrap()).unwrap()
    }

    #[test]
    fn unknown_method_and_option_are_errors() {
        assert_eq!(
            call("nope", "{}").unwrap_err().code,
            ErrorCode::UnknownMethod
        );
        let error = call("extract", r#"{"text":"x","options":{"resolv":true}}"#).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(error.message.contains("resolv"));
    }

    #[test]
    fn extract_envelope() {
        let response = ok_json("extract", r#"{"text":"nothing here","offsetUnit":"utf16"}"#);
        assert_eq!(response["schemaVersion"], SCHEMA_VERSION);
        assert_eq!(response["offsetUnit"], "utf16");
        assert!(response["citations"].is_array());
    }

    #[test]
    fn note_offsets_are_validated() {
        let error = call(
            "extract",
            r#"{"text":"é","offsetUnit":"byte","options":{"notes":[{"number":1,"start":1,"end":2}]}}"#,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidOffset);
    }

    #[test]
    fn pinpoint_formatting_and_clean() {
        let response = ok_json(
            "format",
            r#"{"pinpoint":{"kind":"paragraph","locators":[{"first":"12","last":"14"}]}}"#,
        );
        assert_eq!(response["pinpoint"], "at paras 12-14");
        let response = ok_json("clean", r#"{"text":"a  <i>b</i>","steps":["html","all_whitespace"]}"#);
        assert_eq!(response["text"], "a b");
        assert_eq!(
            call("clean", r#"{"text":"x","steps":["bogus"]}"#)
                .unwrap_err()
                .code,
            ErrorCode::InvalidRequest
        );
    }

    #[test]
    fn explicit_annotations_use_the_offset_unit() {
        let request = serde_json::json!({
            "text": "é 1 U.S. 1",
            "annotations": [{"start": 2, "end": 10, "before": "<a>", "after": "</a>"}],
            "offsetUnit": "char",
        });
        let response = call_value("annotate", request).unwrap();
        assert_eq!(response["text"], "é <a>1 U.S. 1</a>");
    }

    #[test]
    #[cfg(feature = "registry-source")]
    fn registry_tables_and_errors() {
        assert!(registry_tables().iter().any(|table| table == "journals"));
        let error = call("registry", r#"{"table":"nope"}"#).unwrap_err();
        assert!(error.message.contains("journals"));
        assert!(call("registry", r#"{"table":"courts","surface":"SCC"}"#).is_ok());
    }

    #[test]
    #[cfg(not(feature = "registry-source"))]
    fn registry_without_source_feature_returns_clear_error() {
        assert!(registry_tables().is_empty());
        let error = call("registry", r#"{"table":"courts"}"#).unwrap_err();
        assert!(error.message.contains("registry-source"));
    }

    #[test]
    fn version_reports_schema() {
        let response = ok_json("version", "");
        assert_eq!(response["schemaVersion"], SCHEMA_VERSION);
        assert_eq!(response["version"], env!("CARGO_PKG_VERSION"));
    }
}
