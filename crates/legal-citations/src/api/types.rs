//! Request, response, and error types exposed through [`super`].

use crate::model::{Citation, PinpointKind};
use crate::{annotate as annotate_stage, clean as clean_stage, OffsetUnit, Options};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt;

/// Why a call failed. Serialized as `{"code": ..., "message": ...}`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum ErrorCode {
    /// No method has the name.
    UnknownMethod,
    /// The request is not valid JSON or does not match the method's shape.
    InvalidRequest,
    /// An offset in the request is out of range or splits a character.
    InvalidOffset,
    /// The engine failed while processing this request.
    InternalError,
}

impl ApiError {
    pub(super) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(super) fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidRequest, message)
    }

    /// The error as a JSON object string.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("error serializes")
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for ApiError {}

/// What the host knows of works' extents, for every later extraction: a works pack (see extents::register).
#[derive(Deserialize)]
pub(super) struct RegisterExtentsRequest {
    pub(super) pack: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Empty {}

// ---------------------------------------------------------------- extract

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct SplitSourcesRequest {
    pub text: String,
    #[serde(default)]
    pub recall_first: bool,
    #[serde(default = "crate::source::default_jurisdiction_priority")]
    pub jurisdiction_priority: Vec<String>,
    #[serde(default)]
    pub offset_unit: OffsetUnit,
}

impl Default for SplitSourcesRequest {
    fn default() -> Self {
        Self {
            text: String::new(),
            recall_first: false,
            jurisdiction_priority: crate::source::default_jurisdiction_priority(),
            offset_unit: OffsetUnit::default(),
        }
    }
}

/// The fields of a source written as `text` (a split part carries its own, [`crate::source::SourcePart::fields`]).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct SourceFieldsRequest {
    pub text: String,
    #[serde(default)]
    pub jurisdiction_priority: Option<Vec<String>>,
}

/// A note's parts as the note splitter gives them (UTF-16 offsets), each with the first authority it refers to and
/// its citation fields: what a quotation's check reads of the note that cites its sources.
#[derive(Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct QuoteCitationUnit {
    pub status: &'static str,
    pub reasons: Vec<&'static str>,
    pub parts: Vec<QuoteCitationPart>,
    pub delimiters: Vec<(usize, usize, String)>,
}

/// A note's part and the first authority it refers to, as written; a draft's note part also keeps the page its first
/// full citation of a report starts at.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct QuoteCitationPart {
    #[serde(flatten)]
    pub source: crate::source::SourcePart,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "binding-types", ts(optional))]
    pub first_page: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct ExtractRequest {
    pub text: String,
    #[serde(default)]
    pub options: Options,
    /// Unit of every offset in the response, and of `options.notes` ranges.
    #[serde(default)]
    pub offset_unit: OffsetUnit,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct ExtractResponse {
    pub schema_version: u32,
    pub offset_unit: OffsetUnit,
    pub citations: Vec<Citation>,
    pub source_parts: Vec<crate::source::SourcePart>,
    pub authorities: Vec<Vec<usize>>,
    /// How each reference resolved (with `options.resolve`), its source part indexed into
    /// `source_parts`: the antecedent of a reference to a book, report or page no citation names.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "binding-types", ts(optional = nullable))]
    pub resolutions: Vec<crate::resolve::Resolution>,
}

// ---------------------------------------------------------------- resolve

/// Resolve an existing citation list without extracting it again. Note ranges
/// and citation spans must use the same offset unit; resolution slices the
/// document only for the body-name rules, and only when given its text.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct ResolveRequest {
    pub citations: Vec<Citation>,
    /// Source boundaries emitted by extract, in the same offset unit as citations and notes.
    #[serde(default)]
    pub source_parts: Vec<crate::source::SourcePart>,
    /// See [`crate::Options::resolution_tier`].
    #[serde(default)]
    pub resolution_tier: crate::Tier,
    /// See [`crate::Options::linking`].
    #[serde(default)]
    pub linking: Option<crate::Linking>,
    /// See [`crate::Options::extents`].
    #[serde(default)]
    pub extents: Vec<crate::Extent>,
    /// Citation indices in document reading order, when footnote anchors are known.
    #[serde(default)]
    pub reading_order: Option<Vec<usize>>,
    #[serde(default)]
    pub notes: Option<Vec<crate::NoteRange>>,
    #[serde(default)]
    pub alias_groups: Vec<crate::aliases::SourceAliasGroup>,
    /// The text the citations and notes were found in, for the body before a note's marker that the body-name rules
    /// read ([`crate::Linking::body_names`]), as `extract` reads its own text.
    #[serde(default)]
    pub text: Option<String>,
    /// Unit of every offset in the request and the response; a unit other than bytes needs `text`.
    #[serde(default)]
    pub offset_unit: OffsetUnit,
}

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct ResolveResponse {
    pub citations: Vec<Citation>,
    pub resolutions: Vec<crate::resolve::Resolution>,
    pub authorities: Vec<Vec<usize>>,
}

// ---------------------------------------------------------------- key

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct KeyRequest {
    pub citation: Citation,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct KeyResponse {
    pub key_version: String,
    pub key: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct CitationKey {
    pub index: usize,
    /// The citation core as written.
    pub text: String,
    pub key: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct KeyForTextResponse {
    pub key_version: String,
    /// The key of the one full citation `text` holds (`R v Jordan, 2016 SCC
    /// 27`), per [`crate::key::key_for_text`]; `null` with a `reason` otherwise.
    pub key: Option<String>,
    /// `no_citation`, `multiple_citations` or `no_identity` when `key` is null.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Every citation's key in document order; a back reference carries the
    /// key of the authority it resolves to.
    pub keys: Vec<CitationKey>,
}

// ---------------------------------------------------------------- format

/// Format citations (`citation` or every citation in `text`) or a bare
/// pinpoint, in McGill style.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct FormatRequest {
    #[serde(default)]
    pub citation: Option<Citation>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub pinpoint: Option<PinpointRequest>,
    #[serde(default)]
    pub options: Options,
    #[serde(default)]
    pub offset_unit: OffsetUnit,
    /// Citation style: `mcgill` (default), `coal`, `oscola`, `aglc`, `nzlsg`, `bluebook`.
    #[serde(default)]
    pub style: Option<String>,
    /// `en` (default) or `fr`.
    #[serde(default)]
    pub language: Option<String>,
    /// Range separator: `-` (default) or `–` (U+2013).
    #[serde(default)]
    pub range_dash: Option<String>,
}

/// `{kind: "paragraph", locators: [{first: "12", last: "14"}]}` →
/// `at paras 12-14`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct PinpointRequest {
    pub kind: PinpointKind,
    pub locators: Vec<Locator>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
#[cfg_attr(feature = "binding-types", ts(rename = "PinpointLocator"))]
pub struct Locator {
    pub first: String,
    #[serde(default)]
    #[cfg_attr(feature = "binding-types", ts(optional))]
    pub last: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Formatted {
    pub index: usize,
    /// `null` for forms the formatter does not render (short forms,
    /// references, unknown).
    pub formatted: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct FormatResponse {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<Formatted>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinpoint: Option<String>,
}

// ---------------------------------------------------------------- url

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct UrlRequest {
    #[serde(default)]
    pub citation: Option<Citation>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub options: Options,
    #[serde(default)]
    pub offset_unit: OffsetUnit,
    /// `en` (default) or `fr`: the language of the page to link.
    #[serde(default)]
    pub language: Option<String>,
    /// Append the anchor of a single pinpoint (`#par12`) when the source has one.
    #[serde(default)]
    pub anchor: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct CitationUrl {
    pub index: usize,
    pub url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct UrlResponse {
    pub urls: Vec<CitationUrl>,
}

// ---------------------------------------------------------------- annotate

/// Insert markup into `text`, or into `source` (the markup `text` was cleaned
/// from with `cleanSteps`), preserving the source's tags.
///
/// Either pass explicit `annotations` (spans of `text` in `offsetUnit`, like
/// eyecite's `annotate_citations`), or leave them out and every citation found
/// in `text` is wrapped in `before`/`after`, templates in which `{index}`,
/// `{key}`, `{form}`, `{authority}` and `{url}` are substituted.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct AnnotateRequest {
    pub text: String,
    #[serde(default)]
    pub options: Options,
    #[serde(default)]
    pub annotations: Option<Vec<annotate_stage::Annotation>>,
    #[serde(default)]
    pub before: String,
    #[serde(default)]
    pub after: String,
    /// Which extent of each found citation to wrap: `span` (the core,
    /// eyecite's `span()`, default) or `fullSpan`.
    #[serde(default)]
    pub span: annotate_stage::Extent,
    /// Original markup `text` was cleaned from; the result is that markup,
    /// annotated. Cleaning `source` with `cleanSteps` must give `text`.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub clean_steps: Vec<String>,
    /// Character-count diff steps supplied by a host's stdlib aligner.
    #[serde(default)]
    pub alignment: Option<Vec<clean_stage::DiffStep>>,
    /// Source spans returned by a host-provided offset updater, in input order
    /// and offsetUnit. Ordering still uses the original extraction spans.
    #[serde(default)]
    pub source_offsets: Option<Vec<[usize; 2]>>,
    /// How to treat an annotation whose source range crosses tags unevenly
    /// (eyecite's `unbalanced_tags`): `unchecked` (default), `skip`, `wrap`.
    #[serde(default)]
    pub unbalanced_tags: annotate_stage::Unbalanced,
    /// Unit of `annotations` offsets.
    #[serde(default)]
    pub offset_unit: OffsetUnit,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct AnnotateResponse {
    pub text: String,
}

// ---------------------------------------------------------------- clean

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct CleanRequest {
    pub text: String,
    /// eyecite-compatible step names: `html`, `xml`, `inline_whitespace`,
    /// `all_whitespace`, `underscores`, plus `zero_width`; applied in order.
    #[serde(default)]
    pub steps: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct CleanResponse {
    pub text: String,
}

// ---------------------------------------------------------------- registry

/// `{}` returns the whole registry; `{table}` one table (`jurisdictions`,
/// `courts`, `reporters`, `series`, `journals`); `{table, surface}` the
/// entries of that table a surface form names, preferred first
/// (`{"table": "courts", "surface": "FCA"}` → Canadian `fca`, then `fca-au`;
/// `{"table": "reporters", "surface": "S.C.R."}` →
/// `[{"reporter": {...}, "canonical": "SCR"}]`).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct RegistryRequest {
    #[serde(default)]
    pub table: Option<String>,
    #[serde(default)]
    pub surface: Option<String>,
}

// ---------------------------------------------------------------- misc

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct HasCitationRequest {
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct HasCitationResponse {
    pub has_citation: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct GrammarVersion {
    /// `legal-grammar-corpus:v1`.
    pub format: String,
    /// Number of grammar entries across all tables.
    pub entries: usize,
    /// SHA-256 of the embedded `grammar-corpus.json`.
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct RegistryVersion {
    pub jurisdictions: usize,
    pub courts: usize,
    pub reporters: usize,
    pub series: usize,
    pub journals: usize,
    /// Reporter and journal entries by data source (`mcgill`, `reporters-db`, ...).
    pub sources: std::collections::BTreeMap<String, usize>,
    /// Upstream data versions (`reporters-db`, `courts-db`) the generated
    /// entries were built from, as pinned in `upstream.lock`.
    pub upstream: Map<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct VersionResponse {
    /// The `legal-citations` crate version.
    pub version: String,
    pub schema_version: u32,
    pub key_version: String,
    pub grammar: GrammarVersion,
    pub registry: RegistryVersion,
}
