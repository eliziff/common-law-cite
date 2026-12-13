use super::{digest, Result, Source};
use legal_citations::registry::registry;
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

// Discovery only. Counts describe literal strings or token windows, not citations.
// Keep byte addresses alongside all excerpts to allow exact checks on the raw text.
fn clip(text: &str, at: usize, before: usize, after: usize) -> (usize, &str) {
    let mut lo = at.saturating_sub(before);
    let mut hi = (at + after).min(text.len());
    while !text.is_char_boundary(lo) {
        lo += 1;
    }
    while !text.is_char_boundary(hi) {
        hi -= 1;
    }
    (lo, &text[lo..hi])
}

#[derive(Default)]
struct Frequency {
    last: usize,
    docs: usize,
    first: String,
}

// A small number of recurring numeric windows can suggest new searches.
// The unrestricted sample in passages.jsonl does not require a number.
fn windows(text: &str, mut visit: impl FnMut(&str, usize)) {
    let mut terms = ["", "", "", ""];
    let mut digits = [false; 4];
    let mut key = String::new();
    for term in text.split_whitespace().chain([""]) {
        terms.rotate_left(1);
        digits.rotate_left(1);
        terms[3] = term;
        digits[3] = term.bytes().any(|b| b.is_ascii_digit());
        if !digits[0] || !(digits[2] || digits[3]) || terms[..3].iter().any(|s| s.len() > 25) {
            continue;
        }
        let end = if digits[2] { 3 } else { 4 };
        if !terms[1..end - 1]
            .iter()
            .any(|s| s.chars().any(char::is_alphabetic))
        {
            continue;
        }
        key.clear();
        for t in &terms[..end] {
            if !key.is_empty() {
                key.push(' ');
            }
            let mut digit = false;
            for c in t.chars() {
                if c.is_ascii_digit() {
                    if !digit {
                        key.push('#');
                    }
                    digit = true;
                } else {
                    key.push(c);
                    digit = false;
                }
            }
        }
        visit(&key, terms[0].as_ptr() as usize - text.as_ptr() as usize);
    }
}

pub(super) struct Survey {
    baseline: HashSet<String>,
    windows: BTreeMap<String, HashMap<String, Frequency>>,
    passages: BufWriter<File>,
    n: usize,
}

impl Survey {
    pub fn new(out: &Path) -> Result<Self> {
        Ok(Self {
            baseline: HashSet::new(),
            windows: BTreeMap::new(),
            n: 0,
            passages: BufWriter::new(File::create(out.join("passages.jsonl"))?),
        })
    }
    pub fn baseline(&mut self, text: &str) {
        windows(text, |key, _| {
            self.baseline.insert(key.to_owned());
        });
    }

    pub fn record(&mut self, j: &str, origin: &str, doc: &Source) -> Result<()> {
        self.n += 1;
        let text = &doc.text;
        let sha = digest(text.as_bytes());
        let at = usize::from_str_radix(&sha[..8], 16)? % (text.len() - 799);
        let (start, sample) = clip(text, at, 0, 800);
        writeln!(
            self.passages,
            "{}",
            json!({"n":self.n,"id":doc.id,"j":j,"source":origin,"genre":doc.genre,"sha256":sha,"bytes":text.len(),"at":start,"text":sample})
        )?;
        let freq = self.windows.entry(j.to_owned()).or_default();
        windows(text, |key, at| {
            if self.baseline.contains(key) {
                return;
            }
            let row = if let Some(f) = freq.get_mut(key) {
                f
            } else {
                freq.entry(key.to_owned()).or_default()
            };
            if row.last == self.n {
                return;
            }
            row.last = self.n;
            row.docs += 1;
            if row.docs == 2 {
                let (start, s) = clip(text, at, 72, 108);
                row.first = json!({"n":self.n,"at":start,"text":s}).to_string();
            }
        });
        Ok(())
    }

    pub fn finish(mut self, out: &Path) -> Result<()> {
        self.passages.flush()?;
        let mut file = BufWriter::new(File::create(out.join("recurring.jsonl"))?);
        for (j, freq) in self.windows {
            let mut items: Vec<_> = freq.into_iter().filter(|(_, f)| f.docs >= 2).collect();
            items.sort_by(|a, b| b.1.docs.cmp(&a.1.docs).then(a.0.cmp(&b.0)));
            for (shape, row) in items {
                // Consult the registry only after collecting the observations.
                // A spelling may have several readings, including ones outside
                // the document's home jurisdiction. None is an expected answer.
                let literal = shape
                    .split_once(' ')
                    .and_then(|(_, r)| r.rsplit_once(' '))
                    .map(|(middle, _)| middle)
                    .unwrap_or("");
                let reg = registry();
                let names = json!({
                    "reporter": reg.has_reporter_surface(literal),
                    "court": reg.has_court_surface(literal),
                    "journal": reg.has_journal_surface(literal),
                    "law": reg.series_by_surface(literal).is_some(),
                });
                writeln!(
                    file,
                    "{{\"j\":{j:?},\"shape\":{},\"docs\":{},\"registry\":{names},\"example\":{}}}",
                    serde_json::to_string(&shape)?,
                    row.docs,
                    row.first
                )?;
            }
        }
        file.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn byte_locations_survive_unicode_and_line_breaks() {
        let text = "内容 [2004]\nSJLS 1 more";
        let mut seen = vec![];
        windows(text, |shape, at| seen.push((shape.to_owned(), &text[at..])));
        assert_eq!(seen, vec![("[#] SJLS #".to_owned(), "[2004]\nSJLS 1 more")]);
        let (lo, s) = clip(text, 2, 0, 15);
        assert_eq!(s, &text[lo..lo + s.len()]);
    }
}
