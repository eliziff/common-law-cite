//! Lazy streaming corpus ingest from directories (`.txt`/`.md`) and JSONL files (O(1) RAM).

use crate::build::{DocInput, DocSource};
use crate::CitatorError;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Stream [`DocInput`]s lazily from files/directories or JSONL inputs without holding all texts in memory.
pub fn stream_inputs(paths: Vec<PathBuf>, jsonl: bool) -> Result<Box<dyn Iterator<Item = DocInput> + Send>, CitatorError> {
    if jsonl {
        Ok(Box::new(JsonlStream::new(paths)?))
    } else {
        let mut files = Vec::new();
        for path in paths {
            if path.is_dir() {
                collect_dir_files(&path, &path, &mut files)?;
            } else {
                files.push((path.display().to_string(), path));
            }
        }
        Ok(Box::new(files.into_iter().filter_map(|(id, path)| {
            let text = fs::read_to_string(&path).ok()?;
            Some(DocInput { id, text, ..DocInput::default() })
        })))
    }
}

fn collect_dir_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), CitatorError> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_dir_files(root, &path, out)?;
        } else if path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "txt" | "md" | "text")) {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

struct JsonlStream {
    paths: std::vec::IntoIter<PathBuf>,
    cur_path: PathBuf,
    cur_reader: Option<BufReader<File>>,
    line_no: usize,
    buf: String,
}

impl JsonlStream {
    fn new(paths: Vec<PathBuf>) -> Result<Self, CitatorError> {
        for p in &paths {
            if !p.is_file() {
                return Err(CitatorError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("JSONL input not found: {}", p.display()),
                )));
            }
        }
        Ok(Self { paths: paths.into_iter(), cur_path: PathBuf::new(), cur_reader: None, line_no: 0, buf: String::new() })
    }
}

impl Iterator for JsonlStream {
    type Item = DocInput;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.cur_reader.is_none() {
                let next_path = self.paths.next()?;
                let file = File::open(&next_path).ok()?;
                self.cur_path = next_path;
                self.cur_reader = Some(BufReader::with_capacity(256 * 1024, file));
                self.line_no = 0;
            }
            self.buf.clear();
            let n = self.cur_reader.as_mut()?.read_line(&mut self.buf).ok()?;
            if n == 0 {
                self.cur_reader = None;
                continue;
            }
            self.line_no += 1;
            let trimmed = self.buf.trim();
            if trimmed.is_empty() { continue; }
            let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) else { continue };
            let Some(text) = obj.get("text").and_then(Value::as_str) else { continue };
            let str_opt = |k: &str| obj.get(k).and_then(Value::as_str).map(str::to_owned);
            let id = str_opt("id").unwrap_or_else(|| format!("{}:{}", self.cur_path.display(), self.line_no));
            let own_citations = obj.get("ownCitations").or_else(|| obj.get("own_citations"))
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            let u32_opt = |k: &str| obj.get(k).and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok());
            let source = match obj.get("source").and_then(Value::as_str).unwrap_or("") {
                "decision" => DocSource::Decision,
                "statute" | "law" => DocSource::Statute,
                "journalDigital" | "journal_digital" => DocSource::JournalDigital,
                "journalOcr" | "journal_ocr" => DocSource::JournalOcr,
                "journalOther" | "journal_other" => DocSource::JournalOther,
                "opinion" => DocSource::Opinion,
                _ => DocSource::Unknown,
            };
            return Some(DocInput {
                id,
                text: text.to_owned(),
                citation: str_opt("citation"),
                title: str_opt("title").or_else(|| str_opt("name")),
                court: str_opt("court"),
                date: str_opt("date"),
                own_citations,
                source,
                paragraphs: u32_opt("paragraphs"),
                first_page: u32_opt("firstPage").or_else(|| u32_opt("first_page")),
                last_page: u32_opt("lastPage").or_else(|| u32_opt("last_page")),
                page_count: u32_opt("pageCount").or_else(|| u32_opt("page_count")),
                section_low: u32_opt("sectionLow").or_else(|| u32_opt("section_low")),
                section_high: u32_opt("sectionHigh").or_else(|| u32_opt("section_high")),
            });
        }
    }
}
