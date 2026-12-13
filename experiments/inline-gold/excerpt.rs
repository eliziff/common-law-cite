//! Literal placement shared by the two offline annotation experiments.
use super::{lines::LineSpan, types::CharText};

pub(super) struct Mark<'a> {
    pub tag: &'a str,
    pub start: usize,
    pub end: usize,
}

// Only recognised tags are markup. Angle-bracketed URLs are source text.
pub(super) fn untag(
    marked: &str,
    known: impl Fn(&str) -> bool,
) -> Result<(String, Vec<Mark<'_>>), String> {
    let mut text = String::new();
    let mut tags: Vec<Mark<'_>> = vec![];
    let mut open: Vec<usize> = vec![];
    let mut chars = 0;
    let mut input = marked;
    while !input.is_empty() {
        if let Some((tag, rest)) = input.strip_prefix('<').and_then(|s| s.split_once('>')) {
            let key = tag.strip_prefix('/').unwrap_or(tag);
            if known(key) {
                if tag.starts_with('/') {
                    let index = open
                        .pop()
                        .ok_or_else(|| format!("unmatched closing tag {tag}"))?;
                    let mark = &mut tags[index];
                    if mark.tag.split(' ').next() != Some(key) || key.contains(' ') {
                        return Err(format!("mismatched closing tag {tag}"));
                    }
                    if mark.start == chars {
                        return Err(format!("empty field {key}"));
                    }
                    mark.end = chars;
                } else {
                    open.push(tags.len());
                    tags.push(Mark {
                        tag,
                        start: chars,
                        end: 0,
                    });
                }
                input = rest;
                continue;
            }
        }
        let ch = input.chars().next().unwrap();
        text.push(ch);
        chars += 1;
        input = &input[ch.len_utf8()..];
    }
    if !open.is_empty() {
        return Err("unclosed tag".into());
    }
    Ok((text, tags))
}

// Numbered lines can omit blank lines, CRs and spaces at wrap points.
// Match only on the indicated display line and map endpoints back to the
// original text. No field is searched for independently.
pub(super) fn locate(
    doc: &CharText,
    lines: &[LineSpan],
    line: usize,
    plain: &str,
) -> Result<impl Fn(usize) -> usize, String> {
    let first = line.checked_sub(1).ok_or("line numbering starts at one")?;
    let mut parts = plain.split('\n').peekable();
    let mut origin = Vec::new();
    let mut pos = 0;
    let mut i = first;
    while let Some(part) = parts.next() {
        let line = lines.get(i).ok_or("line outside document")?;
        let src = doc.slice(line.start, line.end).unwrap();
        let last = parts.peek().is_none();
        let at = match (i == first, last) {
            (true, true) => {
                if part.is_empty() {
                    return Err("empty excerpt".into());
                }
                let byte = src.find(part).ok_or("excerpt absent from line")?;
                if src.rfind(part) != Some(byte) {
                    return Err("ambiguous excerpt, include surrounding context".into());
                }
                byte
            }
            (true, false) if src.ends_with(part) && !part.is_empty() => src.len() - part.len(),
            (false, true) if src.starts_with(part) && !part.is_empty() => 0,
            (false, false) if src == part => 0,
            _ => return Err(format!("excerpt differs on line {}", i + 1)),
        };
        origin.push((pos, doc.byte_to_char(doc.char_bytes[line.start] + at)));
        pos += part.chars().count() + 1;
        i += 1;
    }
    Ok(move |offset: usize| {
        let (base, start) = origin[origin.partition_point(|&(at, _)| at <= offset) - 1];
        start + (offset - base)
    })
}
