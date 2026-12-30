//! JSON-in, JSON-out surface shared by Python, WASM, and CLI bindings via [`call`].
//! Requests are camelCase JSON objects (`deny_unknown_fields`); citation JSON is
//! versioned by [`SCHEMA_VERSION`]. Offsets use `offsetUnit` (`byte` default, `char`, `utf16`).
use crate::format::{self as format_stage, Language};
use crate::model::{Authority, Citation, Form, Span};
use crate::text::ScalarText;
use crate::{annotate as annotate_stage, clean as clean_stage, key as key_stage, registry as registry_stage, url as url_stage, OffsetUnit, Options};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
mod types;
pub use types::*;
/// Citation JSON schema version; bumped only on breaking changes.
pub const SCHEMA_VERSION: u32 = 5;
/// Dispatch one JSON request (empty string allowed for arg-less methods).
pub fn call(method: &str, request_json: &str) -> Result<String, ApiError> {
    let req = if request_json.trim().is_empty() { Value::Object(Map::new()) }
        else { serde_json::from_str(request_json).map_err(|e| ApiError::invalid(format!("request is not valid JSON: {e}")))? };
    call_json(method, req)
}
pub fn call_json(method: &str, request: Value) -> Result<String, ApiError> {
    let mut bytes = Vec::new();
    dispatch(method, request, &mut serde_json::Serializer::new(&mut bytes))?;
    Ok(String::from_utf8(bytes).expect("JSON is UTF-8"))
}
/// [`call`] over parsed JSON values.
pub fn call_value(method: &str, request: Value) -> Result<Value, ApiError> { dispatch(method, request, serde_json::value::Serializer) }
fn dispatch<S: serde::Serializer>(method: &str, request: Value, output: S) -> Result<S::Ok, ApiError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| serialize_response(method, request, output)))
        .unwrap_or_else(|_| Err(ApiError::new(ErrorCode::InternalError, "citation engine failed to process request")))
}
fn serialize_response<S: serde::Serializer>(method: &str, request: Value, output: S) -> Result<S::Ok, ApiError> {
    let result = match method {
        "extract" => extract(&parse(method, request)?)?.serialize(output),
        "registerExtents" => { crate::extents::register(&parse::<RegisterExtentsRequest>(method, request)?.pack); ().serialize(output) }
        "resolve" => resolve(&parse(method, request)?)?.serialize(output),
        "authorities" => crate::authorities::authorities(&parse(method, request)?).serialize(output),
        "splitSources" => split_sources(&parse(method, request)?).serialize(output),
        "key" => key(&parse(method, request)?).serialize(output),
        "keyForText" => key_for_text(&parse(method, request)?)?.serialize(output),
        "format" => format(&parse(method, request)?)?.serialize(output),
        "url" => url(&parse(method, request)?)?.serialize(output),
        "sourceAnchor" => { let r: SourceAnchorRequest = parse(method, request)?; r.labels.iter().map(|l| url_stage::source_anchor_within(&r.url, &r.kind, l, r.depth)).collect::<Vec<_>>().serialize(output) }
        "annotate" => annotate(&parse(method, request)?)?.serialize(output),
        "clean" => clean(&parse(method, request)?)?.serialize(output),
        "registry" => registry(&parse(method, request)?)?.serialize(output),
        "hasCitation" => has_citation(&parse(method, request)?).serialize(output),
        "version" => { parse::<Empty>(method, request)?; version().serialize(output) }
        "warm" => {
            let warm: WarmRequest = parse(method, request)?;
            if let Some(step) = warm.step { return Ok(serde_json::json!({ "steps": crate::warm_step(step) }).serialize(output).expect("response serializes")); }
            match warm.part.as_deref() {
                None => crate::warm(), Some("layout") => crate::cues::warm_layout(),
                Some(o) => return Err(ApiError::invalid(format!("unknown warm part {o:?}; expected \"layout\""))),
            }
            Value::Object(Map::new()).serialize(output)
        }
        other => return Err(ApiError::new(ErrorCode::UnknownMethod, format!("unknown method {other:?}"))),
    };
    Ok(result.expect("response serializes"))
}
fn parse<T: for<'de> Deserialize<'de>>(method: &str, mut request: Value) -> Result<T, ApiError> {
    if !request.is_object() { return Err(ApiError::invalid(format!("{method}: request must be a JSON object"))); }
    normalize_options(method, &mut request)?;
    serde_json::from_value(request).map_err(|error| ApiError::invalid(format!("{method}: {error}")))
}
fn normalize_options(method: &str, request: &mut Value) -> Result<(), ApiError> {
    let object = request.as_object_mut().ok_or_else(|| ApiError::invalid("request must be an object"))?;
    if !matches!(method, "extract" | "keyForText" | "format" | "url" | "annotate") { return Ok(()); }
    static OPTION_NAMES: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        serde_json::to_value(Options::default()).expect("options serialize").as_object().unwrap().keys().cloned().collect()
    });
    let mut options = object.remove("options").unwrap_or_else(|| serde_json::json!({}));
    let target = options.as_object_mut().ok_or_else(|| ApiError::invalid("options must be an object"))?;
    for name in OPTION_NAMES.iter() {
        if let Some(value) = object.remove(name) {
            if target.insert(name.clone(), value).is_some() { return Err(ApiError::invalid(format!("duplicate option {name:?}"))); }
        }
    }
    let extracts = match method {
        "format" | "url" => object.get("text").is_some_and(|v| !v.is_null()),
        "annotate" => object.get("annotations").is_none_or(Value::is_null),
        _ => true,
    };
    if !extracts {
        if !target.is_empty() { return Err(ApiError::invalid(format!("{method}: extraction options require text extraction"))); }
        if matches!(method, "format" | "url") && object.contains_key("offsetUnit") { return Err(ApiError::invalid(format!("{method}: offsetUnit requires text extraction"))); }
    }
    object.insert("options".into(), options);
    Ok(())
}

/// Each note's [`QuoteCitationUnit`], read on the engine's reading threads.
pub fn quote_citation_units(texts: Vec<String>) -> Vec<QuoteCitationUnit> { crate::read_each(texts, |text| quote_citation_unit(&text)) }
fn quote_citation_unit(text: &str) -> QuoteCitationUnit {
    let priority = crate::source::default_jurisdiction_priority();
    let citations = crate::extract(text, &Options { resolve: false, jurisdiction_priority: priority.clone(), ..Default::default() });
    let mut split = crate::source::split_cited(text, true, &priority, &citations);
    let refs: Vec<_> = split.parts.iter().map(|part| {
        let starting: Vec<_> = citations.iter().filter(|c| part.start <= c.span.start && c.span.start < part.end).cloned().collect();
        crate::source::references(std::slice::from_ref(part), Some(&starting), str::len).into_iter().next()
            .and_then(|item| item.references.into_iter().next()).map(|r| r.text).unwrap_or_default()
    }).collect();
    split_in_unit(text, OffsetUnit::Utf16, &mut split);
    let parts = split.parts.into_iter().zip(refs).map(|(source, reference)| QuoteCitationPart { reference, source, first_page: None }).collect();
    QuoteCitationUnit { status: split.status, reasons: split.reasons, parts, delimiters: split.delimiters }
}
pub fn split_sources(request: &SplitSourcesRequest) -> crate::source::SourceSplit {
    let mut result = crate::source::split(&request.text, request.recall_first, &request.jurisdiction_priority);
    split_in_unit(&request.text, request.offset_unit, &mut result);
    result
}
fn split_in_unit(text: &str, unit: OffsetUnit, split: &mut crate::source::SourceSplit) {
    let document = ScalarText::new(text);
    in_unit(&document, unit, &mut [], &mut split.parts);
    for (s, e, _) in &mut split.delimiters { (*s, *e) = (from_byte(&document, *s, unit), from_byte(&document, *e, unit)); }
}
fn try_map_part_offsets(parts: &mut [crate::source::SourcePart], convert: &mut dyn FnMut(usize) -> Result<usize, ApiError>) -> Result<(), ApiError> {
    for part in parts {
        for (s, e) in &mut part.anchor_spans { (*s, *e) = (convert(*s)?, convert(*e)?); }
        (part.start, part.end) = (convert(part.start)?, convert(part.end)?);
    }
    Ok(())
}
type ExtractedAll = (Vec<Citation>, Vec<crate::source::SourcePart>, Vec<crate::resolve::Resolution>, Vec<Vec<usize>>);
fn extract_all(document: &ScalarText<'_>, options: &Options, unit: OffsetUnit) -> Result<ExtractedAll, ApiError> {
    let options = byte_options(document, options, unit)?;
    let (mut citations, mut parts, resolutions, authorities) = crate::extract_with_parts(document.value, &options);
    in_unit(document, unit, &mut citations, &mut parts);
    Ok((citations, parts, resolutions, authorities))
}
/// [`crate::extract`] with offsets converted to `request.offset_unit`.
pub fn extract(request: &ExtractRequest) -> Result<ExtractResponse, ApiError> {
    let (citations, source_parts, resolutions, authorities) = extract_all(&ScalarText::new(&request.text), &request.options, request.offset_unit)?;
    Ok(ExtractResponse { schema_version: SCHEMA_VERSION, offset_unit: request.offset_unit, authorities, citations, source_parts, resolutions })
}
fn from_byte(document: &ScalarText<'_>, byte: usize, unit: OffsetUnit) -> usize {
    match unit {
        OffsetUnit::Byte => byte, OffsetUnit::Char => document.scalar_at_byte(byte).expect("source boundary"),
        OffsetUnit::Utf16 => document.utf16_at_byte(byte).expect("source boundary"),
    }
}
fn byte_options(document: &ScalarText<'_>, options: &Options, unit: OffsetUnit) -> Result<Options, ApiError> {
    if let Some(p) = options.jurisdiction_priority.iter().find(|p| registry_stage::registry().jurisdiction(p).is_none()) {
        return Err(ApiError::invalid(format!("unknown jurisdiction priority {p:?}")));
    }
    let mut options = options.clone();
    if let Some(notes) = options.notes.as_mut() { byte_notes(document, notes, unit, "options.notes[]")?; check_notes("extract", notes)?; }
    if let Some(units) = options.units.as_mut() {
        for u in units { (u.start, u.end) = byte_range(document, u.start, u.end, unit, "options.units[]", Some("extract: unit starts after its end"))?; }
    }
    Ok(options)
}
fn check_notes(method: &str, notes: &[crate::NoteRange]) -> Result<(), ApiError> {
    if let Some(n) = notes.iter().find(|n| n.start > n.end) {
        return Err(ApiError::new(ErrorCode::InvalidOffset, format!("{method}: note {} starts after its end", n.number)));
    }
    let mut ranges: Vec<_> = notes.iter().map(|n| (n.start, n.end)).collect();
    ranges.sort_unstable();
    if ranges.windows(2).any(|p| p[0].1 > p[1].0) { return Err(ApiError::invalid(format!("{method}: note ranges overlap"))); }
    Ok(())
}
fn byte_notes(document: &ScalarText<'_>, notes: &mut [crate::NoteRange], unit: OffsetUnit, what: &str) -> Result<(), ApiError> {
    for note in notes {
        (note.start, note.end) = byte_range(document, note.start, note.end, unit, what, None)?;
        if let Some(a) = note.anchor { note.anchor = Some(to_byte(document, a, unit, &format!("{what}.anchor"))?); }
    }
    Ok(())
}
fn byte_range(document: &ScalarText<'_>, start: usize, end: usize, unit: OffsetUnit, what: &str, inverted_msg: Option<&str>) -> Result<(usize, usize), ApiError> {
    let (s, e) = (to_byte(document, start, unit, &format!("{what}.start"))?, to_byte(document, end, unit, &format!("{what}.end"))?);
    if let Some(msg) = inverted_msg.filter(|_| s > e) { return Err(ApiError::new(ErrorCode::InvalidOffset, msg)); }
    Ok((s, e))
}
fn to_byte(document: &ScalarText<'_>, offset: usize, unit: OffsetUnit, what: &str) -> Result<usize, ApiError> {
    match unit {
        OffsetUnit::Byte => document.value.is_char_boundary(offset).then_some(offset),
        OffsetUnit::Char => document.byte_at_scalar(offset), OffsetUnit::Utf16 => document.byte_at_utf16(offset),
    }.ok_or_else(|| ApiError::new(ErrorCode::InvalidOffset, format!("{what}: {offset} is not a {unit:?} boundary inside the text")))
}
fn in_unit(document: &ScalarText<'_>, unit: OffsetUnit, citations: &mut [Citation], parts: &mut [crate::source::SourcePart]) {
    if unit == OffsetUnit::Byte { return; }
    let mut convert = |byte| Ok::<_, ApiError>(from_byte(document, byte, unit));
    let _ = try_map_citation_offsets(citations, &mut convert);
    let _ = try_map_part_offsets(parts, &mut convert);
}
fn try_map_citation_offsets(citations: &mut [Citation], convert: &mut dyn FnMut(usize) -> Result<usize, ApiError>) -> Result<(), ApiError> {
    let mut conv = |s: &mut Span| -> Result<(), ApiError> { (s.start, s.end) = (convert(s.start)?, convert(s.end)?); Ok(()) };
    for c in citations {
        conv(&mut c.span)?; conv(&mut c.full_span)?;
        for slot in [&mut c.fields.pin_cite, &mut c.fields.explicit_short_span, &mut c.fields.anchor_title,
            &mut c.fields.anchor_mention, &mut c.signal, &mut c.style] { if let Some(s) = slot.as_mut() { conv(s)?; } }
        if let Some(r) = c.fields.inline_reference.as_mut() { conv(&mut r.span)?; }
        for s in c.pinpoints.iter_mut().map(|p| &mut p.span).chain(c.parentheticals.iter_mut().map(|p| &mut p.span)).chain(c.history.iter_mut().map(|h| &mut h.span)) { conv(s)?; }
    }
    Ok(())
}
pub fn resolve(request: &ResolveRequest) -> Result<ResolveResponse, ApiError> {
    let (unit, document) = (request.offset_unit, request.text.as_deref().map(ScalarText::new));
    let (mut citations, mut notes, mut source_parts) = (request.citations.clone(), request.notes.clone(), request.source_parts.clone());
    crate::source::read_host_fields(&mut source_parts);
    if unit != OffsetUnit::Byte {
        let doc = document.as_ref().ok_or_else(|| ApiError::invalid("resolve: an offsetUnit other than byte needs the text"))?;
        let mut byte = |offset| to_byte(doc, offset, unit, "resolve");
        try_map_citation_offsets(&mut citations, &mut byte)?; try_map_part_offsets(&mut source_parts, &mut byte)?;
        if let Some(n) = notes.as_mut() { byte_notes(doc, n, unit, "notes[]")?; }
    }
    let mut indices = std::collections::HashSet::new();
    for c in &mut citations {
        if !indices.insert(c.index) { return Err(ApiError::invalid("resolve: citation indices must be unique")); }
        if c.span.start > c.span.end { return Err(ApiError::invalid("resolve: citation start is after its end")); }
        c.antecedent = None; c.reasons.retain(|r| r != "source_alias_conflict"); key_stage::identify(c, true);
    }
    if let Some(n) = notes.as_deref() { check_notes("resolve", n)?; }
    if !source_parts.is_empty() {
        let notes = notes.as_deref().filter(|n| !n.is_empty()).ok_or_else(|| ApiError::invalid("resolve: sourceParts require note ranges"))?;
        let mut parts: Vec<_> = source_parts.iter().collect();
        parts.sort_by_key(|p| (p.start, p.end));
        if parts.windows(2).any(|p| p[0].end > p[1].start) { return Err(ApiError::invalid("resolve: source parts overlap")); }
        if parts.iter().any(|p| p.start >= p.end || !notes.iter().any(|n| n.start <= p.start && p.end <= n.end)
            || p.anchor_spans.iter().any(|&(s, e)| s >= e || s < p.start || e > p.end)
            || p.anchor_spans.windows(2).any(|pair| pair[0] > pair[1]))
        { return Err(ApiError::invalid("resolve: invalid source part extent or anchors")); }
    }
    citations.sort_by_key(|c| (c.span.start, c.index));
    if request.alias_groups.iter().any(|g| !indices.contains(&g.index)) { return Err(ApiError::invalid("resolve: alias group refers to an unknown citation index")); }
    let links = crate::aliases::source_links(&mut citations, &request.alias_groups);
    let order = request.reading_order.as_ref().map(|order| {
        if order.len() != citations.len() || order.iter().copied().collect::<std::collections::HashSet<_>>() != indices {
            return Err(ApiError::invalid("resolve: readingOrder must contain every citation index exactly once"));
        }
        let pos: std::collections::HashMap<_, _> = citations.iter().enumerate().map(|(i, c)| (c.index, i)).collect();
        Ok(order.iter().map(|i| pos[i]).collect())
    }).transpose()?;
    let linking = crate::Linking::chosen(request.linking.as_ref(), request.resolution_tier);
    let resolutions = crate::resolve::resolve_with_sources(&citations, crate::resolve::ResolveInput {
        notes: notes.as_deref(), links: &links, reading_order: order, source_parts: &source_parts, extents: &request.extents, check_locators: linking.locators, text: request.text.as_deref(),
    });
    crate::resolve::set_antecedents(&mut citations, &resolutions);
    let authorities = crate::resolve::authorities_with_resolutions(&citations, &links, &resolutions, request.text.as_deref());
    if let Some(doc) = document.as_ref() { in_unit(doc, unit, &mut citations, &mut []); }
    Ok(ResolveResponse { citations, resolutions, authorities })
}

/// The identity key of one full citation (see [`crate::key`]); `null` for back references and unkeyed authorities.
pub fn key(request: &KeyRequest) -> KeyResponse {
    let mut c = request.citation.clone();
    key_stage::identify(&mut c, true);
    KeyResponse { key_version: key_stage::KEY_VERSION.to_owned(), key: c.key }
}
/// The key of the single citation in `text`, plus every citation's key.
pub fn key_for_text(request: &ExtractRequest) -> Result<KeyForTextResponse, ApiError> {
    let citations = extract_all(&ScalarText::new(&request.text), &request.options, request.offset_unit)?.0;
    let (key, reason, message) = match key_stage::text_key(&citations, &request.text) {
        Ok(k) => (Some(k), None, None), Err(e) => (None, Some(e.reason().to_owned()), Some(e.to_string())),
    };
    let keys = citations.iter().map(|c| CitationKey {
        index: c.index, text: c.span.text.clone(),
        key: c.key.clone().or_else(|| citations.iter().find(|t| t.index == c.authority_index())?.key.clone()),
    }).collect();
    Ok(KeyForTextResponse { key_version: key_stage::KEY_VERSION.to_owned(), key, reason, message, keys })
}
fn format_style(request: &FormatRequest) -> Result<format_stage::Style, ApiError> {
    let guide = match request.style.as_deref() {
        None => crate::CitationStyle::Mcgill,
        Some(s) => crate::CitationStyle::from_name(s).ok_or_else(|| ApiError::invalid(format!(
            "format: unsupported style {:?}; expected mcgill, coal, oscola, aglc, nzlsg, or bluebook", s.trim().to_ascii_lowercase()
        )))?,
    };
    let language = api_language("format", request.language.as_deref())?;
    let range_dash = match request.range_dash.as_deref() {
        None | Some("-") => "-", Some("\u{2013}") => "\u{2013}",
        Some(o) => return Err(ApiError::invalid(format!("format: rangeDash must be \"-\" or \"\u{2013}\", got {o:?}"))),
    };
    Ok(format_stage::Style { language, range_dash, guide })
}
fn api_language(method: &str, code: Option<&str>) -> Result<Language, ApiError> {
    match code.map(|c| c.trim().to_ascii_lowercase()).as_deref().map(|c| c.split('-').next().unwrap_or(c)) {
        None | Some("en") => Ok(Language::En), Some("fr") => Ok(Language::Fr),
        Some(_) => Err(ApiError::invalid(format!("{method}: language must be en or fr"))),
    }
}
fn request_citations(method: &str, citation: &Option<Citation>, text: &Option<String>, options: &Options, offset_unit: OffsetUnit)
    -> Result<(Vec<Citation>, Vec<crate::resolve::Resolution>), ApiError>
{
    match (citation, text) {
        (Some(c), None) => Ok((vec![c.clone()], Vec::new())),
        (None, Some(t)) => { let (c, _, r, _) = extract_all(&ScalarText::new(t), options, offset_unit)?; Ok((c, r)) }
        _ => Err(ApiError::invalid(format!("{method}: pass exactly one of `citation` or `text`"))),
    }
}
pub fn format(request: &FormatRequest) -> Result<FormatResponse, ApiError> {
    let style = format_style(request)?;
    if let Some(pin) = &request.pinpoint {
        if request.citation.is_some() || request.text.is_some() { return Err(ApiError::invalid("format: pass one of `citation`, `text` or `pinpoint`")); }
        let items: Vec<_> = pin.locators.iter().map(|l| (l.first.as_str(), l.last.as_deref())).collect();
        return Ok(FormatResponse { citations: Vec::new(), pinpoint: Some(format_stage::pinpoint(pin.kind, &items, style)) });
    }
    let (citations, _) = request_citations("format", &request.citation, &request.text, &request.options, request.offset_unit)?;
    let formatted = citations.iter().map(|c| {
        let label = Some(format_stage::pinpoints(&c.pinpoints, style)).filter(|l| !l.is_empty());
        let formatted = match c.form {
            Form::Full => Some(format_stage::full(c, style)),
            Form::Ibid => Some(format_stage::ibid_in(label.as_deref(), style)),
            Form::Supra => c.fields.note.and_then(|note| {
                let short = c.antecedent.and_then(|a| citations.iter().find(|x| x.index == a)).map(|a| format_stage::short_label(a, style.language))
                    .or_else(|| c.style.as_ref().map(|s| s.text.trim().trim_end_matches(',').trim().to_owned()).filter(|n| !n.is_empty()))?;
                Some(format_stage::supra_in(&short, note, label.as_deref(), style))
            }),
            _ => None,
        };
        Formatted { index: c.index, formatted }
    }).collect();
    Ok(FormatResponse { citations: formatted, pinpoint: None })
}
/// Public-source URL of each citation; back references inherit their antecedent's URL.
pub fn url(request: &UrlRequest) -> Result<UrlResponse, ApiError> {
    let (citations, resolutions) = request_citations("url", &request.citation, &request.text, &request.options, request.offset_unit)?;
    let language = api_language("url", request.language.as_deref())?;
    let source_urls: std::collections::HashMap<_, _> = resolutions.into_iter().filter_map(|r| r.url.map(|u| (r.index, u))).collect();
    let urls = citations.iter().map(|c| {
        let authority = citations.iter().find(|x| x.index == c.authority_index()).unwrap_or(c);
        let url = source_urls.get(&c.index).cloned().or_else(|| {
            let page = url_stage::url(authority, language)?;
            #[cfg(feature = "canada")]
            if request.anchor { return Some(url_stage::with_pinpoint(&page, c)); }
            Some(page)
        });
        CitationUrl { index: c.index, url }
    }).collect();
    Ok(UrlResponse { urls })
}
fn clean_steps(method: &str, names: &[String]) -> Result<Vec<clean_stage::Step>, ApiError> {
    names.iter().map(|n| clean_stage::Step::from_name(n).ok_or_else(|| ApiError::invalid(format!(
        "{method}: unknown clean step {n:?}; expected html, xml, inline_whitespace, all_whitespace, underscores or zero_width"
    )))).collect()
}
fn form_name(form: Form) -> &'static str {
    match form { Form::Full => "full", Form::Short => "short", Form::Supra => "supra", Form::Ibid => "ibid", Form::Reference => "reference", Form::Unknown => "unknown" }
}
fn authority_name(a: Authority) -> &'static str {
    match a {
        Authority::Case => "case", Authority::Statute => "statute", Authority::Regulation => "regulation", Authority::Constitution => "constitution",
        Authority::CourtRule => "court_rule", Authority::Treaty => "treaty", Authority::Bill => "bill", Authority::Debate => "debate",
        Authority::ParliamentaryPaper => "parliamentary_paper", Authority::GovernmentDocument => "government_document", Authority::Journal => "journal",
        Authority::Book => "book", Authority::BookChapter => "book_chapter", Authority::Webpage => "webpage", Authority::Unknown => "unknown",
    }
}
fn template(value: &str, c: &Citation) -> String {
    let mut out = value.replace("{index}", &c.index.to_string());
    for (tok, rep) in [("{key}", c.key.as_deref().unwrap_or_default()), ("{form}", form_name(c.form)), ("{authority}", authority_name(c.authority))] {
        if out.contains(tok) { out = out.replace(tok, rep); }
    }
    if out.contains("{url}") { out = out.replace("{url}", &url_stage::url(c, Language::En).unwrap_or_default()); }
    out
}
fn planned_annotations(request: &AnnotateRequest) -> Result<Vec<annotate_stage::PreparedAnnotation>, ApiError> {
    let (unbalanced, document) = (request.unbalanced_tags, ScalarText::new(&request.text));
    let annotations = match &request.annotations {
        Some(list) => list.iter().map(|a| {
            let (start, end) = byte_range(&document, a.start, a.end, request.offset_unit, "annotations[]", Some("annotation start is after its end"))?;
            Ok(annotate_stage::Annotation { start, end, ..a.clone() })
        }).collect::<Result<Vec<_>, _>>()?,
        None => {
            let citations = crate::extract(&request.text, &byte_options(&document, &request.options, request.offset_unit)?);
            annotate_stage::citation_annotations(&citations, request.span, |c| Some((template(&request.before, c), template(&request.after, c))))
        }
    };
    let source = request.source.as_deref().unwrap_or(&request.text);
    if let Some(offsets) = &request.source_offsets {
        if request.alignment.is_some() || !request.clean_steps.is_empty() { return Err(ApiError::invalid("annotate: sourceOffsets cannot be combined with alignment or cleanSteps")); }
        if offsets.len() != annotations.len() { return Err(ApiError::invalid("annotate: sourceOffsets must have one span per annotation")); }
        let doc = ScalarText::new(source);
        let mapped = offsets.iter().map(|[s, e]| byte_range(&doc, *s, *e, request.offset_unit, "sourceOffsets[]", None).map(|(a, b)| a..b)).collect::<Result<Vec<_>, _>>()?;
        return Ok(annotate_stage::prepare(source, &annotations, unbalanced, |i, _| Some(mapped[i].clone())));
    }
    if request.alignment.is_some() && !request.clean_steps.is_empty() { return Err(ApiError::invalid("annotate: alignment and cleanSteps are mutually exclusive")); }
    let cleaned = if source == request.text && request.alignment.is_none() { clean_stage::Cleaned::identity(source) }
    else if request.clean_steps.is_empty() {
        let map = clean_stage::SpanUpdater::new(&request.text, source, &clean_stage::placeholder_markup(source), request.alignment.as_deref()).map_err(ApiError::invalid)?;
        return Ok(annotate_stage::prepare(source, &annotations, unbalanced, |_, a| Some(map.byte(a.start, true)?..map.byte(a.end, false)?)));
    } else {
        let cleaned = clean_stage::clean(source, &clean_steps("annotate", &request.clean_steps)?);
        if cleaned.text != request.text { return Err(ApiError::invalid("annotate: cleaning source with cleanSteps does not produce text")); }
        cleaned
    };
    Ok(annotate_stage::source_annotations(source, &cleaned, &annotations, unbalanced))
}
pub fn annotate(request: &AnnotateRequest) -> Result<AnnotateResponse, ApiError> {
    Ok(AnnotateResponse { text: annotate_stage::render(request.source.as_deref().unwrap_or(&request.text), &planned_annotations(request)?) })
}
pub fn clean(request: &CleanRequest) -> Result<CleanResponse, ApiError> {
    Ok(CleanResponse { text: clean_stage::clean(&request.text, &clean_steps("clean", &request.steps)?).text })
}
/// The table names [`registry`] accepts, read from the serialized registry.
pub fn registry_tables() -> Vec<String> {
    registry_stage::try_source_registry().map(|s| s.as_object().expect("registry tables").keys().cloned().collect()).unwrap_or_default()
}
/// Source records retain upstream field names and values; matching uses the compiled index.
pub fn registry(request: &RegistryRequest) -> Result<Value, ApiError> {
    let source = registry_stage::try_source_registry().ok_or_else(|| ApiError::invalid(
        "registry: source records are not included in this build (enable the `registry-source` feature)",
    ))?;
    let Some(table) = request.table.as_deref() else {
        if request.surface.is_some() { return Err(ApiError::invalid("registry: `surface` needs a `table`")); }
        return Ok(source.clone());
    };
    let data = source.get(table).ok_or_else(|| ApiError::invalid(format!("registry: unknown table {table:?}; expected one of {}", registry_tables().join(", "))))?;
    let Some(surface) = request.surface.as_deref() else { return Ok(data.clone()) };
    let index = registry_stage::registry();
    let row = |id: &str| -> Value {
        if matches!(table, "courts" | "jurisdictions") {
            data.as_array().expect("source records").iter().find(|r| r["id"].as_str() == Some(id)).expect("compiled index refers to source record").clone()
        } else { registry_stage::try_source_record(table, id).expect("compiled source record").clone() }
    };
    let rows = match table {
        "courts" => index.courts_by_surface(surface).iter().map(|c| row(c.id())).collect(),
        "reporters" => index.reporters_by_surface(surface).into_iter().map(|(r, c)| serde_json::json!({"reporter": row(r.id()), "canonical": c})).collect(),
        "laws" => index.series_candidates(surface).iter().map(|s| row(s.id())).collect(),
        "journals" => index.journals_by_surface(surface).iter().map(|j| row(j.id())).collect(),
        "jurisdictions" => index.jurisdiction(surface).into_iter().map(|j| row(j.id())).collect(),
        _ => return Err(ApiError::invalid(format!("registry: table {table:?} has no surface lookup"))),
    };
    Ok(Value::Array(rows))
}
pub fn has_citation(request: &HasCitationRequest) -> HasCitationResponse { HasCitationResponse { has_citation: crate::has_citation(&request.text) } }
fn upstream_pins() -> Map<String, Value> {
    let blob = legal_grammar::table::Blob::new(legal_grammar::data("pins.bin"));
    let (strings, rows) = (blob.strings(0), blob.rows(2, 4));
    (0..rows.len()).map(|r| (strings.get(rows.get(r, 0)).to_owned(), serde_json::json!({
        "repository": strings.get(rows.get(r, 1)), "version": strings.get(rows.get(r, 2)), "commit": strings.get(rows.get(r, 3)),
    }))).collect()
}
pub fn version() -> VersionResponse {
    let registry = registry_stage::registry();
    let mut sources = std::collections::BTreeMap::new();
    for s in registry.reporters().iter().map(registry_stage::Reporter::source).chain(registry.journals().iter().map(registry_stage::Journal::source)) {
        *sources.entry(s.to_owned()).or_insert(0) += 1;
    }
    VersionResponse {
        version: env!("CARGO_PKG_VERSION").to_owned(), schema_version: SCHEMA_VERSION, key_version: key_stage::KEY_VERSION.to_owned(),
        grammar: GrammarVersion {
            format: legal_grammar::GRAMMAR_CORPUS_FORMAT.to_owned(),
            entries: legal_grammar::load_tables().map_or(0, std::collections::BTreeMap::len),
            sha256: legal_grammar::grammar_corpus_sha256().to_owned(),
        },
        registry: RegistryVersion {
            jurisdictions: registry.jurisdictions().len(), courts: registry.courts().len(), reporters: registry.reporters().len(),
            series: registry.series().len(), journals: registry.journals().len(), sources, upstream: upstream_pins(),
        },
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn ok_json(method: &str, request: &str) -> Value { serde_json::from_str(&call(method, request).unwrap()).unwrap() }
    #[test]
    fn errors_and_validation() {
        for (method, req, code, needle) in [
            ("nope", "{}", ErrorCode::UnknownMethod, None),
            ("extract", r#"{"text":"x","options":{"resolv":true}}"#, ErrorCode::InvalidRequest, Some("resolv")),
            ("extract", r#"{"text":"é","offsetUnit":"byte","options":{"notes":[{"number":1,"start":1,"end":2}]}}"#, ErrorCode::InvalidOffset, None),
            ("clean", r#"{"text":"x","steps":["bogus"]}"#, ErrorCode::InvalidRequest, None),
        ] {
            let err = call(method, req).unwrap_err();
            assert_eq!(err.code, code, "{method} {req}");
            if let Some(s) = needle { assert!(err.message.contains(s), "{}", err.message); }
        }
    }
    #[test]
    fn envelopes_formatting_and_annotations() {
        let r = ok_json("extract", r#"{"text":"nothing here","offsetUnit":"utf16"}"#);
        assert_eq!((r["schemaVersion"].as_u64(), r["offsetUnit"].as_str(), r["citations"].is_array()), (Some(SCHEMA_VERSION as u64), Some("utf16"), true));
        let pin = r#"{"pinpoint":{"kind":"paragraph","locators":[{"first":"12","last":"14"}]}}"#;
        assert_eq!(ok_json("format", pin)["pinpoint"], "at paras 12-14");
        assert_eq!(ok_json("clean", r#"{"text":"a  <i>b</i>","steps":["html","all_whitespace"]}"#)["text"], "a b");
        let ann = serde_json::json!({ "text": "é 1 U.S. 1", "offsetUnit": "char", "annotations": [{"start": 2, "end": 10, "before": "<a>", "after": "</a>"}] });
        assert_eq!(call_value("annotate", ann).unwrap()["text"], "é <a>1 U.S. 1</a>");
        let v = ok_json("version", "");
        assert_eq!((v["schemaVersion"].as_u64(), v["version"].as_str()), (Some(SCHEMA_VERSION as u64), Some(env!("CARGO_PKG_VERSION"))));
    }
    #[test]
    fn registry_feature_contract() {
        if cfg!(feature = "registry-source") {
            assert!(registry_tables().iter().any(|t| t == "journals"));
            assert!(call("registry", r#"{"table":"nope"}"#).unwrap_err().message.contains("journals"));
            assert!(call("registry", r#"{"table":"courts","surface":"SCC"}"#).is_ok());
        } else {
            assert!(registry_tables().is_empty());
            assert!(call("registry", r#"{"table":"courts"}"#).unwrap_err().message.contains("registry-source"));
        }
    }
}
