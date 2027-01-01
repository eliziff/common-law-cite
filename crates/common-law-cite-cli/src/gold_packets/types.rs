use common_law_cite::model::NoteRange;
use common_law_cite::UnitRange;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ManifestRow {
    pub id: String,
    #[serde(alias = "text_file")]
    pub corpus_path: String,
    #[serde(default)] pub units_file: Option<String>,
    #[serde(default, alias = "genre")] pub bucket: String,
    #[serde(default)] pub era: String,
    #[serde(default)] pub reporter: String,
    #[serde(default)] pub jurisdiction: String,
    #[serde(default = "default_style")] pub style: String,
    #[serde(default)] pub cite: String,
    #[serde(default)] pub title: String,
}

pub fn default_style() -> String { "bluebook".to_owned() }

/// UTF-8 string paired with its char-index -> byte-offset lookup table for O(1) char slicing.
pub struct CharText { pub text: String, pub char_bytes: Vec<usize> }

impl CharText {
    pub fn new(text: String) -> Self {
        let mut char_bytes: Vec<usize> = text.char_indices().map(|(b, _)| b).collect();
        char_bytes.push(text.len());
        Self { text, char_bytes }
    }
    pub fn char_len(&self) -> usize { self.char_bytes.len() - 1 }
    pub fn slice(&self, start: usize, end: usize) -> Option<&str> {
        (start <= end && end <= self.char_len()).then(|| &self.text[self.char_bytes[start]..self.char_bytes[end]])
    }
    // OCR and footnotes can join letters to numbers. Never take a prefix
    // of a number, or part of an ordinary Latin word, as a literal hit.
    pub fn cuts_token(&self, at: usize) -> bool {
        if at == 0 || at >= self.char_len() { return false; }
        let (l, r) = (self.text.as_bytes()[self.char_bytes[at - 1]], self.text.as_bytes()[self.char_bytes[at]]);
        (l.is_ascii_digit() && r.is_ascii_digit()) || (l.is_ascii_alphabetic() && r.is_ascii_alphabetic())
    }
    pub fn byte_to_char(&self, byte_idx: usize) -> usize {
        self.char_bytes.binary_search(&byte_idx).unwrap_or_else(|i| i.saturating_sub(1))
    }
}

pub struct LoadedDoc {
    pub text: CharText, pub notes: Vec<NoteRange>,
    pub units: Vec<UnitRange>, pub sha256: String,
}

/// Character-offset span inside a document (`start` inclusive, `end` exclusive).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSpan { pub start: usize, pub end: usize, pub text: String }

/// Ignore enclosing wrappers around numbered enactments and short forms while keeping source positions.
fn numbered_body(text: &str) -> bool {
    let Some(at) = text.find(|c: char| !c.is_ascii_alphabetic()) else { return false };
    let (label, rest) = text.split_at(at);
    let value = rest.strip_prefix('.').unwrap_or(rest).trim_start();
    let chapter = ["Cap", "Chap", "Chapter", "c"].iter().any(|s| label.eq_ignore_ascii_case(s));
    let value = match label {
        "Act" | "Bill" | "SI" => value.strip_prefix("No. ").or_else(|| value.strip_prefix("No ")).unwrap_or(value),
        "No" => value,
        _ if chapter => value,
        _ => return false,
    };
    let Some(id) = value.split([',', ' ', '\t']).next().filter(|s| !s.is_empty()) else { return false };
    if chapter && id.chars().all(|c| "IVXLCDM".contains(c)) { return true; }
    // Alphanumeric chapters and amendments include "Cap P8" and "Act A1395".
    let id = if chapter || label == "Act" { id.strip_prefix(|c: char| c.is_ascii_uppercase()).unwrap_or(id) } else { id };
    id.starts_with(|c: char| c.is_ascii_digit()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '/')
}

/// Ignore only enclosing delimiters. The source occurrence still matters.
pub fn cite_body(start: usize, end: usize, text: &str) -> (usize, usize, &str) {
    let original = (start, end, text);
    if !text.starts_with('(') && !text.ends_with(['.', ',', ';', ':']) { return original; }
    let bare = text.strip_suffix(['.', ',', ';', ':']).unwrap_or(text);
    let nested = bare.strip_prefix('(').and_then(|s| s.strip_suffix(')')).filter(|s| !s.contains(['(', ')']));
    let inner = nested.unwrap_or(bare);
    if nested.is_some() && numbered_body(inner) { return (start + 1, start + 1 + inner.chars().count(), inner); }
    let token = if nested.is_some() { inner.strip_suffix('.').unwrap_or(inner) } else { inner };
    let note = token.split_once(char::is_whitespace).is_some_and(|(label, value)| {
        let label = label.strip_suffix('.').unwrap_or(label);
        (label.eq_ignore_ascii_case("n") || label.eq_ignore_ascii_case("note"))
            && !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())});
    if note || ["supra", "infra", "ibid", "idem", "id", "ibidem", "as above"].iter().any(|w| token.eq_ignore_ascii_case(w)) {
        let start = start + usize::from(nested.is_some());
        (start, start + token.chars().count(), token)
    } else { original }
}

impl TextSpan {
    pub fn body(&self) -> (usize, usize, &str) { cite_body(self.start, self.end, &self.text) }
}

pub fn span_str(span: &Option<TextSpan>) -> &str { span.as_ref().map_or("", |s| s.text.as_str()) }

pub fn span_bounds(spans: impl Iterator<Item = (usize, usize)>) -> Option<(usize, usize)> {
    spans.reduce(|(lo, hi), (s, e)| (lo.min(s), hi.max(e)))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryLink {
    #[serde(default, skip_serializing_if = "Option::is_none")] pub of: Option<usize>,
    pub cue: TextSpan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorityType { Case, Leg, Sec, Rec, Journal, Book }

impl AuthorityType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Case => "case", Self::Leg => "leg", Self::Sec => "sec",
            Self::Rec => "rec", Self::Journal => "journal", Self::Book => "book",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MentionRole { #[default] Src, Ref, Toa, SelfHeader }

fn is_false(v: &bool) -> bool { !*v }

/// Source labels are editorial annotations. Omission means unreviewed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceRole { Introducing, Parallel, RepeatedFull, NameOnly }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identifier { pub kind: String, #[serde(flatten)] pub span: TextSpan }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mention {
    pub role: MentionRole,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub source_role: Option<SourceRole>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub identifiers: Vec<Identifier>,
    /// Preserved for future coreference training; formal citations always grade as external.
    pub internal: bool,
    #[serde(default, skip_serializing_if = "is_false")] pub author_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub auth: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub name: Option<TextSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub cite: Option<TextSpan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub extra_cites: Vec<TextSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub pin: Option<TextSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub short: Option<TextSpan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub hist: Vec<HistoryLink>,
    #[serde(default, skip_serializing_if = "is_false")] pub quoted: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub cite_tags: Vec<String>,
}

impl Mention {
    pub fn fields(&self) -> [Option<&TextSpan>; 4] {
        [self.name.as_ref(), self.cite.as_ref(), self.pin.as_ref(), self.short.as_ref()]
    }
    pub fn all_fields(&self) -> impl Iterator<Item = &TextSpan> {
        self.fields().into_iter().flatten().chain(self.extra_cites.iter())
    }
    pub fn spans(&self) -> impl Iterator<Item = &TextSpan> {
        self.all_fields().chain(self.hist.iter().map(|h| &h.cue))
    }
    /// Bound the principal fields for source review. They can be disjoint.
    pub fn primary_envelope(&self) -> (usize, usize) {
        span_bounds([&self.name, &self.cite, &self.pin].into_iter().flatten().map(|s| (s.start, s.end)))
            .or_else(|| self.short.as_ref().map(|sp| (sp.start, sp.end)))
            .unwrap_or((0, 0))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocGold {
    pub doc: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub model: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")] pub authorities: BTreeMap<usize, AuthorityType>,
    pub mentions: Vec<Mention>,
}

impl DocGold {
    #[inline]
    pub fn is_non_external(m: &Mention) -> bool { m.internal || m.author_error || m.role == MentionRole::SelfHeader }
    fn mention_envelope(m: &Mention) -> Option<(usize, usize)> {
        span_bounds(m.spans().map(|s| (s.start, s.end)))
    }
    fn overlaps_external(&self, start: usize, end: usize) -> bool {
        self.mentions.iter().filter(|m| !Self::is_non_external(m)).flat_map(Mention::spans)
            .any(|field| start < field.end && end > field.start)
    }
    // Only gold can exempt a prediction (internal record or judgment self-header); overlaps with external fields still count.
    pub fn internal_at(&self, start: usize, end: usize) -> bool {
        if self.overlaps_external(start, end) { return false; }
        self.mentions.iter().filter(|m| Self::is_non_external(m)).filter_map(Self::mention_envelope).any(|(es, ee)| {
            start < ee && end > es && ((start <= es && end >= ee) || (start >= es && end <= ee))
        })
    }
    pub fn only_internal(&self, mut fields: impl Iterator<Item = (usize, usize)>) -> bool {
        let Some(first) = fields.next() else { return false };
        self.internal_at(first.0, first.1) && !fields.any(|(s, e)| self.overlaps_external(s, e))
    }
    pub fn internal_mention(&self, m: &Mention) -> bool { self.only_internal(m.spans().map(|s| (s.start, s.end))) }
    pub fn check_source(&self, text: &CharText, sha256: &str) -> Result<(), String> {
        if sha256 != self.sha256 { return Err(format!("hash mismatch for {}", self.doc)); }
        for span in self.mentions.iter().flat_map(Mention::spans) {
            if span.start >= span.end || text.slice(span.start, span.end) != Some(span.text.as_str()) {
                return Err(format!("gold text mismatch in {} at {}..{}", self.doc, span.start, span.end));
            }
        }
        for (i, m) in self.mentions.iter().enumerate() {
            if m.role != MentionRole::Src && (m.source_role.is_some() || !m.identifiers.is_empty()) {
                return Err(format!("source annotation on non-source {} row {i}", self.doc));
            }
            let (start, end) = m.primary_envelope();
            for (j, id) in m.identifiers.iter().enumerate() {
                let s = &id.span;
                if id.kind.trim().is_empty() || s.start < start || s.end > end || s.start >= s.end
                    || text.slice(s.start, s.end) != Some(s.text.as_str())
                    || m.identifiers[..j].iter().any(|prev| prev.span == *s)
                { return Err(format!("invalid identifier in {} row {i} at {}..{}", self.doc, s.start, s.end)); }
            }
        }
        Ok(())
    }
    pub fn retain_external(&mut self) { self.mentions.retain(|m| !Self::is_non_external(m)); self.prune_types(); }
    pub fn prune_types(&mut self) {
        let ids: std::collections::HashSet<_> = self.mentions.iter().filter_map(|m| m.auth).collect();
        self.authorities.retain(|id, _| ids.contains(id));
    }
}
