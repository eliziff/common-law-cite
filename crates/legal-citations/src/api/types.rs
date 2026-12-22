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
    pub(super) fn new(code: ErrorCode, message: impl Into<String>) -> Self { Self { code, message: message.into() } }
    pub(super) fn invalid(message: impl Into<String>) -> Self { Self::new(ErrorCode::InvalidRequest, message) }
    /// The error as a JSON object string.
    pub fn to_json(&self) -> String { serde_json::to_string(self).expect("error serializes") }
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

macro_rules! api_struct {
    (serde; $($(#[$meta:meta])* pub struct $name:ident { $($body:tt)* })*) => {$(
        #[derive(Clone, Debug, Deserialize, Serialize)]
        #[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
        $(#[$meta])*
        pub struct $name { $($body)* }
    )*};
    (camel; $($(#[$meta:meta])* pub struct $name:ident { $($body:tt)* })*) => {$(
        #[derive(Clone, Debug, Deserialize, Serialize)]
        #[serde(rename_all = "camelCase")]
        #[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
        $(#[$meta])*
        pub struct $name { $($body)* }
    )*};
    (req; $($(#[$meta:meta])* pub struct $name:ident { $($body:tt)* })*) => {$(
        #[derive(Clone, Debug, Default, Deserialize, Serialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        #[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
        $(#[$meta])*
        pub struct $name { $($body)* }
    )*};
    (req_opt; $($(#[$meta:meta])* pub struct $name:ident { $($body:tt)* })*) => {$(
        #[derive(Clone, Debug, Default, Deserialize, Serialize)]
        #[serde(default, rename_all = "camelCase", deny_unknown_fields)]
        #[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
        $(#[$meta])*
        pub struct $name { $($body)* }
    )*};
}

api_struct! {
    serde;
    /// A note's part and first authority reference (drafts also store `first_page`).
    #[serde(rename_all = "camelCase")]
    pub struct QuoteCitationPart {
        #[serde(flatten)]
        pub source: crate::source::SourcePart,
        pub reference: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "binding-types", ts(optional))]
        pub first_page: Option<String>,
    }

    /// Resolve existing citations without re-extracting.
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ResolveRequest {
        pub citations: Vec<Citation>,
        #[serde(default)]
        pub source_parts: Vec<crate::source::SourcePart>,
        #[serde(default)]
        pub resolution_tier: crate::Tier,
        #[serde(default)]
        pub linking: Option<crate::Linking>,
        #[serde(default)]
        pub extents: Vec<crate::Extent>,
        /// Citation indices in document reading order, when footnote anchors are known.
        #[serde(default)]
        pub reading_order: Option<Vec<usize>>,
        #[serde(default)]
        pub notes: Option<Vec<crate::NoteRange>>,
        #[serde(default)]
        pub alias_groups: Vec<crate::aliases::SourceAliasGroup>,
        /// Source text (required for body-name rules and non-byte `offsetUnit`).
        #[serde(default)]
        pub text: Option<String>,
        #[serde(default)]
        pub offset_unit: OffsetUnit,
    }

    #[serde(deny_unknown_fields)]
    pub struct KeyRequest { pub citation: Citation }

    pub struct CitationKey {
        pub index: usize,
        /// The citation core as written.
        pub text: String,
        pub key: Option<String>,
    }

    /// `{kind: "paragraph", locators: [{first: "12", last: "14"}]}` → `at paras 12-14`.
    #[serde(deny_unknown_fields)]
    pub struct PinpointRequest { pub kind: PinpointKind, pub locators: Vec<Locator> }

    #[serde(deny_unknown_fields)]
    #[cfg_attr(feature = "binding-types", ts(rename = "PinpointLocator"))]
    pub struct Locator {
        pub first: String,
        #[serde(default)]
        #[cfg_attr(feature = "binding-types", ts(optional))]
        pub last: Option<String>,
    }

    pub struct Formatted {
        pub index: usize,
        /// `null` for forms the formatter does not render (short forms, references, unknown).
        pub formatted: Option<String>,
    }

    #[derive(Default)]
    pub struct FormatResponse {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub citations: Vec<Formatted>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub pinpoint: Option<String>,
    }

    pub struct CitationUrl { pub index: usize, pub url: Option<String> }

    pub struct UrlResponse { pub urls: Vec<CitationUrl> }

    pub struct AnnotateResponse { pub text: String }

    pub struct CleanResponse { pub text: String }

    /// `{}` → full registry; `{table}` → one table; `{table, surface}` → matching entries.
    #[derive(Default)]
    #[serde(default, deny_unknown_fields)]
    pub struct RegistryRequest { pub table: Option<String>, pub surface: Option<String> }

    #[derive(Default)]
    #[serde(deny_unknown_fields)]
    pub struct HasCitationRequest { pub text: String }
}

api_struct! {
    camel;
    pub struct KeyResponse { pub key_version: String, pub key: Option<String> }

    pub struct KeyForTextResponse {
        pub key_version: String,
        pub key: Option<String>,
        /// `no_citation`, `multiple_citations` or `no_identity` when `key` is null.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub message: Option<String>,
        pub keys: Vec<CitationKey>,
    }

    pub struct HasCitationResponse { pub has_citation: bool }

    pub struct GrammarVersion {
        pub format: String,
        pub entries: usize,
        pub sha256: String,
    }

    pub struct RegistryVersion {
        pub jurisdictions: usize,
        pub courts: usize,
        pub reporters: usize,
        pub series: usize,
        pub journals: usize,
        pub sources: std::collections::BTreeMap<String, usize>,
        pub upstream: Map<String, Value>,
    }

    pub struct VersionResponse {
        pub version: String,
        pub schema_version: u32,
        pub key_version: String,
        pub grammar: GrammarVersion,
        pub registry: RegistryVersion,
    }
}

api_struct! {
    req;
    pub struct SourceFieldsRequest {
        pub text: String,
        #[serde(default)]
        pub jurisdiction_priority: Option<Vec<String>>,
    }

    pub struct ExtractRequest {
        pub text: String,
        #[serde(default)]
        pub options: Options,
        #[serde(default)]
        pub offset_unit: OffsetUnit,
    }

    /// Insert markup into `text` (or `source` via `cleanSteps`/`alignment`/`sourceOffsets`).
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
        #[serde(default)]
        pub span: annotate_stage::Extent,
        #[serde(default)]
        pub source: Option<String>,
        #[serde(default)]
        pub clean_steps: Vec<String>,
        #[serde(default)]
        pub alignment: Option<Vec<clean_stage::DiffStep>>,
        #[serde(default)]
        pub source_offsets: Option<Vec<[usize; 2]>>,
        #[serde(default)]
        pub unbalanced_tags: annotate_stage::Unbalanced,
        #[serde(default)]
        pub offset_unit: OffsetUnit,
    }

    pub struct CleanRequest {
        pub text: String,
        /// `html`, `xml`, `inline_whitespace`, `all_whitespace`, `underscores`, `zero_width`.
        #[serde(default)]
        pub steps: Vec<String>,
    }
}

api_struct! {
    req_opt;
    /// Format citations (`citation` or `text`) or a bare `pinpoint`.
    pub struct FormatRequest {
        pub citation: Option<Citation>,
        pub text: Option<String>,
        pub pinpoint: Option<PinpointRequest>,
        pub options: Options,
        pub offset_unit: OffsetUnit,
        /// `mcgill` (default), `coal`, `oscola`, `aglc`, `nzlsg`, or `bluebook`.
        pub style: Option<String>,
        pub language: Option<String>,
        pub range_dash: Option<String>,
    }

    pub struct UrlRequest {
        pub citation: Option<Citation>,
        pub text: Option<String>,
        pub options: Options,
        pub offset_unit: OffsetUnit,
        pub language: Option<String>,
        pub anchor: bool,
    }
}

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
            text: String::new(), recall_first: false,
            jurisdiction_priority: crate::source::default_jurisdiction_priority(),
            offset_unit: OffsetUnit::default(),
        }
    }
}

/// Note parts (UTF-16 offsets) with each part's first authority reference.
#[derive(Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct QuoteCitationUnit {
    pub status: &'static str,
    pub reasons: Vec<&'static str>,
    pub parts: Vec<QuoteCitationPart>,
    pub delimiters: Vec<(usize, usize, String)>,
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "binding-types", ts(optional = nullable))]
    pub resolutions: Vec<crate::resolve::Resolution>,
}

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct ResolveResponse {
    pub citations: Vec<Citation>,
    pub resolutions: Vec<crate::resolve::Resolution>,
    pub authorities: Vec<Vec<usize>>,
}
