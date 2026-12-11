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
    #[serde(default = "default_jurisdiction")]
    pub(crate) jurisdiction: String,
    #[serde(default = "default_style")]
    pub(crate) style: String,
    #[serde(default)]
    pub(crate) cite: String,
    #[serde(default)]
    pub(crate) title: String,
}

pub(crate) fn default_jurisdiction() -> String {
    "us".to_owned()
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
}

impl AuthorityType {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Case => "case",
            Self::Leg => "leg",
            Self::Sec => "sec",
            Self::Rec => "rec",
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Mention {
    pub(crate) role: MentionRole,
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
