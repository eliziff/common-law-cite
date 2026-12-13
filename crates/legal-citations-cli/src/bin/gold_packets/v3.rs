//! Load version3 gold packets (`authorities` + inline-tagged `mentions`) into `DocGold`.
use super::{
    lines::{numbered_lines, LineSpan},
    types::{AuthorityType, CharText, DocGold, HistoryLink, Mention, MentionRole, SourceRole, TextSpan},
};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::BTreeMap;

const PRIMARY: &[&str] = &["name", "cite", "pin", "short"];
const DETAILS: &[&str] = &[
    "court", "division", "series", "volume", "issue", "pages", "number", "docket", "chapter",
    "date", "url", "note", "author", "title",
];
const NON_DATE_CITE_DETAILS: &[&str] = &["docket", "series", "number", "pages", "url"];

#[derive(Deserialize)]
struct Probe<'a> {
    #[serde(default, borrow)]
    authorities: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct V3Doc {
    doc: String,
    sha256: String,
    #[serde(default)]
    model: Option<String>,
    authorities: Vec<V3Authority>,
    mentions: Vec<V3Mention>,
}

#[derive(Deserialize)]
struct V3Authority {
    id: usize,
    #[serde(rename = "type")]
    kind: AuthorityType,
}

#[derive(Deserialize)]
struct V3Mention {
    auth: Option<usize>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    internal: bool,
    #[serde(default)]
    quoted: bool,
    line: Option<usize>,
    text: Option<String>,
    forms: Option<Vec<Vec<V3Excerpt>>>,
}

#[derive(Deserialize)]
struct V3Excerpt {
    line: usize,
    text: String,
}

struct Mark<'a> {
    tag: &'a str,
    start: usize,
    end: usize,
}

fn known(key: &str) -> bool {
    PRIMARY.contains(&key)
        || DETAILS.contains(&key)
        || key == "history"
        || key.starts_with("history ")
}

fn untag<'a>(marked: &'a str) -> Result<(String, Vec<Mark<'a>>), String> {
    let mut text = String::new();
    let mut tags: Vec<Mark<'a>> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut chars = 0usize;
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

fn locate(
    doc: &CharText,
    lines: &[LineSpan],
    line: usize,
    plain: &str,
) -> Result<impl Fn(usize) -> usize, String> {
    let first = line.checked_sub(1).ok_or("line numbering starts at one")?;
    let mut parts = plain.split('\n').peekable();
    let mut origin = Vec::new();
    let mut pos = 0usize;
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

fn comparison_spans(doc: &CharText, legislation: bool, marks: &mut Vec<Mark<'_>>) {
    if legislation {
        let mut name_end = 0usize;
        marks.retain(|m| {
            if m.tag == "name" {
                name_end = m.end;
            }
            !(m.tag == "date"
                && m.end == name_end
                && m.end - m.start == 4
                && !doc.cuts_token(m.start)
                && doc
                    .slice(m.start, m.end)
                    .unwrap()
                    .bytes()
                    .all(|b| b.is_ascii_digit()))
        });
    }
    for i in 0..marks.len() {
        let (before, after) = marks.split_at_mut(i + 1);
        let cite = &mut before[i];
        if cite.tag != "cite" {
            continue;
        }
        if let Some(pair) = after.windows(2).find(|pair| {
            let (pages, pin) = (&pair[0], &pair[1]);
            pages.tag == "pages"
                && pin.tag == "pin"
                && pin.end == cite.end
                && doc
                    .slice(pages.end, pin.start)
                    .is_some_and(|gap| gap.trim() == ",")
        }) {
            cite.end = pair[0].end;
        }
    }
}

fn history_target(tag: &str) -> Result<Option<usize>, String> {
    if !tag.starts_with("history ") {
        return Ok(None);
    }
    tag.strip_prefix("history of=\"")
        .and_then(|s| s.strip_suffix('"'))
        .and_then(|s| s.parse().ok())
        .map(Some)
        .ok_or_else(|| format!("invalid history tag <{tag}>"))
}

fn span_from(doc: &CharText, start: usize, end: usize) -> Result<TextSpan, String> {
    let text = doc
        .slice(start, end)
        .ok_or("invalid tag range")?
        .to_owned();
    Ok(TextSpan { start, end, text })
}

fn pick_cite(marks: &[Mark<'_>]) -> Option<(usize, usize)> {
    let mut first = None;
    for (idx, m) in marks.iter().enumerate() {
        if m.tag != "cite" {
            continue;
        }
        first.get_or_insert((m.start, m.end));
        let has_non_date = marks[idx + 1..].iter().any(|inner| {
            inner.start >= m.start
                && inner.end <= m.end
                && NON_DATE_CITE_DETAILS.contains(&inner.tag)
        });
        if has_non_date {
            return Some((m.start, m.end));
        }
    }
    first
}

fn convert_v3(row: V3Doc, doc: &CharText, sha256: &str) -> Result<DocGold, String> {
    if row.sha256 != sha256 {
        return Err(format!("hash mismatch for {}", row.doc));
    }
    let mut authorities = BTreeMap::new();
    for auth in row.authorities {
        if authorities.insert(auth.id, auth.kind).is_some() {
            return Err(format!("{}: duplicate authority {}", row.doc, auth.id));
        }
    }
    let lines = numbered_lines(doc);
    let mut mentions = Vec::new();
    for (idx, m) in row.mentions.into_iter().enumerate() {
        let n = idx + 1;
        let legislation = m
            .auth
            .and_then(|id| authorities.get(&id))
            .is_some_and(|kind| *kind == AuthorityType::Leg);
        let forms = match (m.line, m.text, m.forms) {
            (Some(line), Some(text), None) => vec![vec![V3Excerpt { line, text }]],
            (None, None, Some(forms)) => forms,
            _ => {
                return Err(format!(
                    "{}: mention {n} must provide either line+text or forms",
                    row.doc
                ))
            }
        };
        let role_str = m.role.as_deref().unwrap_or("ref");
        for (form_idx, form) in forms.iter().enumerate() {
            for part in form {
                let (plain, mut marks) = untag(&part.text)
                    .map_err(|e| format!("{}: mention {n}: {e}", row.doc))?;
                let absolute = locate(doc, &lines, part.line, &plain)
                    .map_err(|e| format!("{}: mention {n}, line {}: {e}", row.doc, part.line))?;
                for mark in &mut marks {
                    mark.start = absolute(mark.start);
                    mark.end = absolute(mark.end);
                }
                comparison_spans(doc, legislation, &mut marks);
                if !marks.iter().any(|mark| PRIMARY.contains(&mark.tag)) {
                    continue;
                }
                let name = marks
                    .iter()
                    .find(|mark| mark.tag == "name")
                    .map(|mark| span_from(doc, mark.start, mark.end))
                    .transpose()?;
                let cite = pick_cite(&marks)
                    .map(|(start, end)| span_from(doc, start, end))
                    .transpose()?;
                let mut pin_bounds: Option<(usize, usize)> = None;
                for mark in &marks {
                    if mark.tag == "pin" {
                        pin_bounds = Some(match pin_bounds {
                            Some((s, e)) => (s.min(mark.start), e.max(mark.end)),
                            None => (mark.start, mark.end),
                        });
                    }
                }
                let pin = pin_bounds
                    .map(|(start, end)| span_from(doc, start, end))
                    .transpose()?;
                let short = marks
                    .iter()
                    .find(|mark| mark.tag == "short")
                    .map(|mark| span_from(doc, mark.start, mark.end))
                    .transpose()?;
                let mut hist = Vec::new();
                for mark in &marks {
                    if mark.tag == "history" || mark.tag.starts_with("history ") {
                        hist.push(HistoryLink {
                            of: history_target(mark.tag)?,
                            cue: span_from(doc, mark.start, mark.end)?,
                        });
                    }
                }
                let (role, source_role) = if form_idx > 0 {
                    if role_str == "toa" {
                        (MentionRole::Toa, None)
                    } else {
                        (MentionRole::Src, Some(SourceRole::Parallel))
                    }
                } else if form.len() > 1
                    && cite.is_none()
                    && matches!(role_str, "intro" | "repeat")
                {
                    (MentionRole::Src, Some(SourceRole::NameOnly))
                } else {
                    match role_str {
                        "intro" => (MentionRole::Src, Some(SourceRole::Introducing)),
                        "repeat" => (MentionRole::Src, Some(SourceRole::RepeatedFull)),
                        "toa" => (MentionRole::Toa, None),
                        "ref" => (MentionRole::Ref, None),
                        other => return Err(format!("{}: mention {n}: unknown role {other}", row.doc)),
                    }
                };
                mentions.push(Mention {
                    role,
                    source_role,
                    identifiers: Vec::new(),
                    internal: m.internal,
                    auth: m.auth,
                    name,
                    cite,
                    pin,
                    short,
                    hist,
                    quoted: m.quoted,
                });
            }
        }
    }
    Ok(DocGold {
        doc: row.doc,
        sha256: row.sha256,
        model: row.model,
        authorities,
        mentions,
    })
}

pub(crate) fn load_row(raw: &str, doc: &CharText, sha256: &str) -> Result<DocGold, String> {
    let probe: Probe = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    if probe
        .authorities
        .is_some_and(|a| a.get().trim_start().starts_with('['))
    {
        let v3: V3Doc = serde_json::from_str(raw).map_err(|e| e.to_string())?;
        convert_v3(v3, doc, sha256)
    } else {
        serde_json::from_str::<DocGold>(raw).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::sha256_hex;

    #[test]
    fn loads_v3_parallel_split_comparison_and_v2_passthrough() {
        let text = "R v Jordan, 2016 SCC 27; [2016] 1 SCR 631\nCriminal Code, RSC 1985, c C-46, s 718\nSee Smith v Jones, 2020 ONCA 5 at 42.\n407 SCRA 201, 209\nStone, \"Damages\"\naff'd, 2021 SCC 1\n";
        let doc = CharText::new(text.into());
        let sha = sha256_hex(text.as_bytes());
        let v3 = serde_json::json!({
            "doc": "sample",
            "sha256": sha,
            "model": "opus",
            "authorities": [
                {"id": 1, "type": "case"},
                {"id": 2, "type": "leg"},
                {"id": 3, "type": "case"},
                {"id": 4, "type": "journal"},
                {"id": 5, "type": "book"}
            ],
            "mentions": [
                {"auth": 1, "role": "intro", "forms": [
                    [{"line": 1, "text": "<name>R v Jordan</name>, <cite><date>2016</date> <court>SCC</court> <number>27</number></cite>"}],
                    [{"line": 1, "text": "<cite>[<date>2016</date>] <volume>1</volume> <series>SCR</series> <pages>631</pages></cite>"}]
                ]},
                {"auth": 2, "role": "intro", "line": 2, "text": "<name>Criminal Code</name>, <cite><series>RSC</series> <date>1985</date>, <chapter>c C-46</chapter></cite>, <pin>s 718</pin>"},
                {"auth": 3, "role": "intro", "forms": [
                    [{"line": 3, "text": "<name>Smith v Jones</name>"}, {"line": 4, "text": "<cite><volume>407</volume> <series>SCRA</series> <pages>201</pages>, <pin>209</pin></cite>"}]
                ]},
                {"auth": 4, "role": "intro", "quoted": true, "line": 5, "text": "<name><author>Stone</author>, \"<title>Damages</title>\"</name>"},
                {"auth": 5, "internal": true, "line": 6, "text": "<history of=\"1\">aff'd</history>, <cite><date>2021</date> <court>SCC</court> <number>1</number></cite>"}
            ]
        });
        let gold = load_row(&v3.to_string(), &doc, &sha).unwrap();
        gold.check_source(&doc, &sha).unwrap();
        assert_eq!(gold.authorities.get(&4), Some(&AuthorityType::Journal));
        assert_eq!(gold.authorities.get(&5), Some(&AuthorityType::Book));
        assert_eq!(gold.mentions.len(), 7);
        assert_eq!(gold.mentions[0].source_role, Some(SourceRole::Introducing));
        assert_eq!(gold.mentions[1].source_role, Some(SourceRole::Parallel));
        assert_eq!(gold.mentions[3].source_role, Some(SourceRole::NameOnly));
        assert_eq!(gold.mentions[4].cite.as_ref().unwrap().text, "407 SCRA 201");
        assert_eq!(gold.mentions[4].pin.as_ref().unwrap().text, "209");
        assert!(gold.mentions[5].quoted);
        assert!(gold.mentions[6].internal);
        assert_eq!(gold.mentions[6].hist[0].of, Some(1));

        let v2 = serde_json::to_string(&gold).unwrap();
        let roundtrip = load_row(&v2, &doc, &sha).unwrap();
        assert_eq!(roundtrip, gold);
    }
}
