use super::types::CharText;
use std::fmt::Write as _;

const MAX_DISPLAY_LINE_CHARS: usize = 500;
const MIN_VIRTUAL_SPLIT_OFFSET: usize = 250;

#[derive(Clone, Copy, Debug)]
pub(crate) struct LineSpan {
    pub(crate) num: usize,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

fn push_wrapped_segments(doc: &CharText, raw_start: usize, raw_end: usize, out: &mut Vec<LineSpan>) {
    let raw_len = raw_end.saturating_sub(raw_start);
    if raw_len <= MAX_DISPLAY_LINE_CHARS {
        out.push(LineSpan {
            num: out.len() + 1,
            start: raw_start,
            end: raw_end,
        });
        return;
    }

    let Some(slice) = doc.slice(raw_start, raw_end) else {
        return;
    };
    let chars: Vec<char> = slice.chars().collect();
    let n = chars.len();
    let mut pos = 0usize;

    while pos < n {
        while pos < n && chars[pos].is_whitespace() {
            pos += 1;
        }
        if pos >= n {
            break;
        }
        let split = if n - pos <= MAX_DISPLAY_LINE_CHARS {
            n
        } else {
            let max_at = pos + MAX_DISPLAY_LINE_CHARS;
            let min_at = pos + MIN_VIRTUAL_SPLIT_OFFSET;
            let sentence_k = (min_at..=max_at).rev().find(|&k| {
                k < n
                    && k > pos
                    && matches!(chars[k - 1], '.' | '?' | '!' | ';')
                    && chars[k].is_whitespace()
            });
            let ws_k = sentence_k.or_else(|| {
                (min_at..=max_at)
                    .rev()
                    .find(|&k| k < n && chars[k].is_whitespace())
            });
            ws_k.unwrap_or(max_at)
        };
        let mut seg_end = split;
        while seg_end > pos && chars[seg_end - 1].is_whitespace() {
            seg_end -= 1;
        }
        if seg_end > pos {
            out.push(LineSpan {
                num: out.len() + 1,
                start: raw_start + pos,
                end: raw_start + seg_end,
            });
        }
        pos = split;
    }
}

pub(crate) fn numbered_lines(doc: &CharText) -> Vec<LineSpan> {
    let mut out = Vec::new();
    let bytes = doc.text.as_bytes();
    let mut pos = 0usize;
    while pos <= bytes.len() {
        let rel_nl = doc.text[pos..].find('\n');
        let line_end_nl = rel_nl.map_or(bytes.len(), |i| pos + i);
        let mut line_end = line_end_nl;
        if line_end > pos && bytes[line_end - 1] == b'\r' {
            line_end -= 1;
        }
        let slice = &doc.text[pos..line_end];
        if !slice.trim().is_empty() {
            let raw_start = doc.byte_to_char(pos);
            let raw_end = doc.byte_to_char(line_end);
            push_wrapped_segments(doc, raw_start, raw_end, &mut out);
        }
        if rel_nl.is_none() {
            break;
        }
        pos = line_end_nl + 1;
    }
    out
}

pub(crate) fn format_numbered_lines(doc: &CharText) -> String {
    let lines = numbered_lines(doc);
    let mut out = String::new();
    for (idx, ls) in lines.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if let Some(s) = doc.slice(ls.start, ls.end) {
            let _ = write!(&mut out, "{} | {s}", ls.num);
        }
    }
    out
}
