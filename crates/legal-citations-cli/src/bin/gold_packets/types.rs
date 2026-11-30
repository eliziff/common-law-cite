use legal_citations::model::NoteRange;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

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

#[derive(Deserialize)]
pub(crate) struct CorpusDocJson {
    pub(crate) text: String,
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

#[derive(Deserialize)]
pub(crate) struct EyeciteCacheFile {
    pub(crate) by_id: HashMap<String, EyeciteDocEntry>,
}

#[derive(Deserialize)]
pub(crate) struct EyeciteDocEntry {
    pub(crate) citations: Vec<EyeciteCite>,
}

#[derive(Clone, Deserialize)]
pub(crate) struct EyeciteCite {
    pub(crate) form: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
    #[serde(default)]
    pub(crate) full_start: Option<usize>,
    #[serde(default)]
    pub(crate) full_end: Option<usize>,
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) target: Option<EyeciteTarget>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct SpanRef {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) text: String,
}

#[derive(Clone, Deserialize)]
pub(crate) struct EyeciteTarget {
    pub(crate) start: usize,
    pub(crate) end: usize,
    #[serde(default)]
    pub(crate) text: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct AuthorityEntry {
    pub(crate) aid: String,
    pub(crate) core_start: usize,
    pub(crate) core_end: usize,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) text: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct CandidateEntry {
    pub(crate) cid: String,
    pub(crate) form: String,
    pub(crate) tag: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) full_start: usize,
    pub(crate) full_end: usize,
    pub(crate) text: String,
    pub(crate) eng_aid: Option<String>,
    pub(crate) eng_target: Option<SpanRef>,
    pub(crate) eye_aid: Option<String>,
    pub(crate) eye_target: Option<SpanRef>,
    pub(crate) auto_accepted: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct AutoAcceptEntry {
    pub(crate) cid: Option<String>,
    pub(crate) form: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) full_start: usize,
    pub(crate) full_end: usize,
    pub(crate) text: String,
    pub(crate) target: SpanRef,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct DocIndex {
    pub(crate) id: String,
    pub(crate) corpus_path: String,
    #[serde(default)]
    pub(crate) units_file: Option<String>,
    pub(crate) bucket: String,
    pub(crate) era: String,
    pub(crate) reporter: String,
    pub(crate) jurisdiction: String,
    #[serde(default = "default_style")]
    pub(crate) style: String,
    pub(crate) authorities: Vec<AuthorityEntry>,
    pub(crate) candidates: Vec<CandidateEntry>,
    pub(crate) auto_accepts: Vec<AutoAcceptEntry>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct PacketIndexFile {
    pub(crate) docs: Vec<DocIndex>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DecisionRow {
    pub(crate) doc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) aid: Option<String>,
    pub(crate) action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) form: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) target_aid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) target_quote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) span_quote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) context_quote: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) alt_target_aids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) start: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) end: Option<usize>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct TargetSpan {
    pub(crate) unit: usize,
    pub(crate) note_id: Option<String>,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) text: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct GoldRow {
    pub(crate) doc: String,
    #[serde(default)]
    pub(crate) bucket: String,
    #[serde(default)]
    pub(crate) era: String,
    #[serde(default)]
    pub(crate) reporter: String,
    #[serde(default = "default_jurisdiction")]
    pub(crate) jurisdiction: String,
    #[serde(default = "default_style")]
    pub(crate) style: String,
    pub(crate) form: String,
    #[serde(default)]
    pub(crate) unit: usize,
    #[serde(default)]
    pub(crate) note_id: Option<String>,
    pub(crate) start: usize,
    pub(crate) end: usize,
    #[serde(default)]
    pub(crate) full_start: Option<usize>,
    #[serde(default)]
    pub(crate) full_end: Option<usize>,
    pub(crate) text: String,
    pub(crate) scored: bool,
    pub(crate) target: Option<TargetSpan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) alt_targets: Vec<TargetSpan>,
}

#[derive(Deserialize)]
pub(crate) struct DocFieldOnly {
    pub(crate) doc: String,
}

pub(crate) struct LoadedDoc {
    pub(crate) text: CharText,
    pub(crate) notes: Vec<NoteRange>,
    pub(crate) unit_spans: Vec<(usize, usize, usize)>,
}

impl LoadedDoc {
    pub(crate) fn unit_of(&self, char_offset: usize) -> usize {
        if self.unit_spans.is_empty() {
            return 0;
        }
        let pos = self.unit_spans.partition_point(|&(s, _, _)| s <= char_offset);
        if pos > 0 {
            let (s, e, ord) = self.unit_spans[pos - 1];
            if char_offset >= s && char_offset <= e {
                return ord;
            }
        }
        pos.saturating_sub(1)
    }
}
