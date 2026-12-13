use legal_citations::model::NoteRange;
use legal_citations::UnitRange;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct ManifestRow {
    pub(crate) id: String,
    #[serde(alias = "text_file")]
    pub(crate) corpus_path: String,
    #[serde(default)]
    pub(crate) units_file: Option<String>,
    #[serde(default, alias = "genre")]
    pub(crate) bucket: String,
    #[serde(default)]
    pub(crate) era: String,
    #[serde(default)]
    pub(crate) reporter: String,
    #[serde(default)]
    pub(crate) jurisdiction: String,
    #[serde(default = "default_style")]
    pub(crate) style: String,
    #[serde(default)]
    pub(crate) cite: String,
    #[serde(default)]
    pub(crate) title: String,
}

pub(crate) fn default_style() -> String {
    "bluebook".to_owned()
}

/// UTF-8 string paired with its char-index -> byte-offset lookup table for O(1) char slicing.
pub(crate) struct CharText {
    pub(crate) text: String,
    pub(crate) char_bytes: Vec<usize>,
}

impl CharText {
    pub(crate) fn new(text: String) -> Self {
        let mut char_bytes: Vec<usize> = text.char_indices().map(|(b, _)| b).collect();
        char_bytes.push(text.len());
        Self { text, char_bytes }
    }

    pub(crate) fn char_len(&self) -> usize {
        self.char_bytes.len() - 1
    }

    pub(crate) fn slice(&self, start: usize, end: usize) -> Option<&str> {
        if start <= end && end <= self.char_len() {
            Some(&self.text[self.char_bytes[start]..self.char_bytes[end]])
        } else {
            None
        }
    }

    // OCR and footnotes can join letters to numbers. Never take a prefix
    // of a number, or part of an ordinary Latin word, as a literal hit.
    pub(crate) fn cuts_token(&self, at: usize) -> bool {
        if at == 0 || at >= self.char_len() {
            return false;
        }
        let left = self.text.as_bytes()[self.char_bytes[at - 1]];
        let right = self.text.as_bytes()[self.char_bytes[at]];
        (left.is_ascii_digit() && right.is_ascii_digit())
            || (left.is_ascii_alphabetic() && right.is_ascii_alphabetic())
    }

    pub(crate) fn byte_to_char(&self, byte_idx: usize) -> usize {
        self.char_bytes
            .binary_search(&byte_idx)
            .unwrap_or_else(|i| i.saturating_sub(1))
    }
}

pub(crate) struct LoadedDoc {
    pub(crate) text: CharText,
    pub(crate) notes: Vec<NoteRange>,
    pub(crate) units: Vec<UnitRange>,
    pub(crate) sha256: String,
}

/// Character-offset span inside a document (`start` inclusive, `end` exclusive).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TextSpan {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) text: String,
}

/// A wrapper around a chapter or enactment number does not identify the law.
/// Keep the entire contents, including the edition and any subdivision.
fn numbered_body(text: &str) -> bool {
    let Some(at) = text.find(|c: char| !c.is_ascii_alphabetic()) else {
        return false;
    };
    let (label, rest) = text.split_at(at);
    let value = rest.strip_prefix('.').unwrap_or(rest).trim_start();
    let chapter = ["Cap", "Chap", "Chapter", "c"]
        .iter()
        .any(|s| label.eq_ignore_ascii_case(s));
    let value = match label {
        "Act" | "Bill" | "SI" => value
            .strip_prefix("No. ")
            .or_else(|| value.strip_prefix("No "))
            .unwrap_or(value),
        "No" => value,
        _ if chapter => value,
        _ => return false,
    };
    let Some(id) = value
        .split([',', ' ', '\t'])
        .next()
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    if chapter && id.chars().all(|c| "IVXLCDM".contains(c)) {
        return true;
    }
    // Alphanumeric chapters and amendments include "Cap P8" and "Act A1395".
    let id = if chapter || label == "Act" {
        id.strip_prefix(|c: char| c.is_ascii_uppercase())
            .unwrap_or(id)
    } else {
        id
    };
    id.starts_with(|c: char| c.is_ascii_digit())
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '/')
}

/// Ignore only enclosing delimiters. The source occurrence still matters.
pub(crate) fn cite_body(start: usize, end: usize, text: &str) -> (usize, usize, &str) {
    let original = (start, end, text);
    if !text.starts_with('(') && !text.ends_with(['.', ',', ';', ':']) {
        return original;
    }
    let bare = text.strip_suffix(['.', ',', ';', ':']).unwrap_or(text);
    let nested = bare
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .filter(|s| !s.contains(['(', ')']));
    let inner = nested.unwrap_or(bare);
    if nested.is_some() && numbered_body(inner) {
        return (start + 1, start + 1 + inner.chars().count(), inner);
    }
    let token = if nested.is_some() {
        inner.strip_suffix('.').unwrap_or(inner)
    } else {
        inner
    };
    let note = token
        .split_once(char::is_whitespace)
        .is_some_and(|(label, value)| {
            let label = label.strip_suffix('.').unwrap_or(label);
            (label.eq_ignore_ascii_case("n") || label.eq_ignore_ascii_case("note"))
                && !value.is_empty()
                && value.bytes().all(|b| b.is_ascii_digit())
        });
    if note
        || ["supra", "infra", "ibid", "idem", "id", "ibidem", "as above"]
            .iter()
            .any(|word| token.eq_ignore_ascii_case(word))
    {
        let start = start + usize::from(nested.is_some());
        (start, start + token.chars().count(), token)
    } else {
        original
    }
}

impl TextSpan {
    pub(crate) fn body(&self) -> (usize, usize, &str) {
        cite_body(self.start, self.end, &self.text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HistoryLink {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) of: Option<usize>,
    pub(crate) cue: TextSpan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AuthorityType {
    Case,
    Leg,
    Sec,
    Rec,
    Journal,
    Book,
}

impl AuthorityType {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Case => "case",
            Self::Leg => "leg",
            Self::Sec => "sec",
            Self::Rec => "rec",
            Self::Journal => "journal",
            Self::Book => "book",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MentionRole {
    #[default]
    Src,
    Ref,
    Toa,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Source labels are editorial annotations. Omission means unreviewed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SourceRole {
    Introducing,
    Parallel,
    RepeatedFull,
    NameOnly,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Identifier {
    pub(crate) kind: String,
    #[serde(flatten)]
    pub(crate) span: TextSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Mention {
    pub(crate) role: MentionRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source_role: Option<SourceRole>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) identifiers: Vec<Identifier>,
    /// Preserve the record for future learned coreference training.
    /// Formal citations always grade as external, even in this case's history.
    pub(crate) internal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) auth: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<TextSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cite: Option<TextSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pin: Option<TextSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) short: Option<TextSpan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) hist: Vec<HistoryLink>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) quoted: bool,
}

impl Mention {
    pub(crate) fn fields(&self) -> [Option<&TextSpan>; 4] {
        [
            self.name.as_ref(),
            self.cite.as_ref(),
            self.pin.as_ref(),
            self.short.as_ref(),
        ]
    }

    pub(crate) fn spans(&self) -> impl Iterator<Item = &TextSpan> {
        self.fields()
            .into_iter()
            .flatten()
            .chain(self.hist.iter().map(|h| &h.cue))
    }

    /// Bound the principal fields for source review. They can be disjoint.
    pub(crate) fn primary_envelope(&self) -> (usize, usize) {
        let mut lo = usize::MAX;
        let mut hi = 0usize;
        for sp in [&self.name, &self.cite, &self.pin].into_iter().flatten() {
            lo = lo.min(sp.start);
            hi = hi.max(sp.end);
        }
        if lo == usize::MAX {
            if let Some(sp) = &self.short {
                return (sp.start, sp.end);
            }
            return (0, 0);
        }
        (lo, hi)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DocGold {
    pub(crate) doc: String,
    pub(crate) sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) authorities: BTreeMap<usize, AuthorityType>,
    pub(crate) mentions: Vec<Mention>,
}

impl DocGold {
    // Only gold can exempt a prediction. An unrelated false positive still
    // counts, as does a prediction that also covers an external field.
    pub(crate) fn internal_at(&self, start: usize, end: usize) -> bool {
        let mut internal = false;
        for m in &self.mentions {
            for field in m.spans() {
                if start >= field.end || end <= field.start {
                    continue;
                }
                if !m.internal {
                    return false;
                }
                internal |= (start <= field.start && end >= field.end)
                    || (start >= field.start && end <= field.end);
            }
        }
        internal
    }

    pub(crate) fn only_internal(&self, mut fields: impl Iterator<Item = (usize, usize)>) -> bool {
        let Some(first) = fields.next() else {
            return false;
        };
        self.internal_at(first.0, first.1) && fields.all(|(s, e)| self.internal_at(s, e))
    }

    pub(crate) fn internal_mention(&self, m: &Mention) -> bool {
        self.only_internal(m.spans().map(|s| (s.start, s.end)))
    }

    pub(crate) fn check_source(&self, text: &CharText, sha256: &str) -> Result<(), String> {
        if sha256 != self.sha256 {
            return Err(format!("hash mismatch for {}", self.doc));
        }
        for span in self.mentions.iter().flat_map(Mention::spans) {
            if span.start >= span.end
                || text.slice(span.start, span.end) != Some(span.text.as_str())
            {
                return Err(format!(
                    "gold text mismatch in {} at {}..{}",
                    self.doc, span.start, span.end
                ));
            }
        }
        for (i, m) in self.mentions.iter().enumerate() {
            if m.role != MentionRole::Src && (m.source_role.is_some() || !m.identifiers.is_empty())
            {
                return Err(format!(
                    "source annotation on non-source {} row {i}",
                    self.doc
                ));
            }
            let (start, end) = m.primary_envelope();
            for (j, id) in m.identifiers.iter().enumerate() {
                let s = &id.span;
                if id.kind.trim().is_empty()
                    || s.start < start
                    || s.end > end
                    || s.start >= s.end
                    || text.slice(s.start, s.end) != Some(s.text.as_str())
                    || m.identifiers[..j].iter().any(|prev| prev.span == *s)
                {
                    return Err(format!(
                        "invalid identifier in {} row {i} at {}..{}",
                        self.doc, s.start, s.end
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn retain_external(&mut self) {
        self.mentions.retain(|m| !m.internal);
        self.prune_types();
    }

    pub(crate) fn prune_types(&mut self) {
        let ids: std::collections::HashSet<_> =
            self.mentions.iter().filter_map(|m| m.auth).collect();
        self.authorities.retain(|id, _| ids.contains(id));
    }
}
