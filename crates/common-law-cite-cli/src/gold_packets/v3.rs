//! Load version3 gold packets (`authorities` + inline-tagged `mentions`) into `DocGold`.
use super::{
    lines::{numbered_lines, LineSpan},
    types::{span_bounds, AuthorityType, CharText, DocGold, HistoryLink, Mention, MentionRole, SourceRole, TextSpan},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const PRIMARY: &[&str] = &["name", "cite", "pin", "short"];
const DETAILS: &[&str] = &[
    "court", "division", "series", "volume", "issue", "pages", "number", "docket", "chapter",
    "date", "url", "note", "author", "title"];
const NON_DATE_CITE_DETAILS: &[&str] = &["docket", "series", "number", "pages", "url"];

fn is_false(v: &bool) -> bool { !*v }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct V3Doc {
    pub doc: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub model: Option<String>,
    pub authorities: Vec<V3Authority>,
    pub mentions: Vec<V3Mention>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct V3Authority {
    pub id: usize,
    #[serde(rename = "type")] pub kind: AuthorityType,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct V3Mention {
    pub auth: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub role: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")] pub internal: bool,
    #[serde(default, skip_serializing_if = "is_false")] pub author_error: bool,
    #[serde(default, skip_serializing_if = "is_false")] pub quoted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub forms: Option<Vec<Vec<V3Excerpt>>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct V3Excerpt {
    pub line: usize,
    pub text: String,
}

struct Mark<'a> { tag: &'a str, start: usize, end: usize }

fn known(key: &str) -> bool {
    PRIMARY.contains(&key) || DETAILS.contains(&key) || key == "history" || key.starts_with("history ")
}

fn untag<'a>(marked: &'a str) -> Result<(String, Vec<Mark<'a>>), String> {
    let (mut text, mut tags, mut open, mut chars, mut input) = (String::new(), Vec::new(), Vec::new(), 0usize, marked);
    while !input.is_empty() {
        if let Some((tag, rest)) = input.strip_prefix('<').and_then(|s| s.split_once('>')) {
            let key = tag.strip_prefix('/').unwrap_or(tag);
            if known(key) {
                if tag.starts_with('/') {
                    let mark: &mut Mark<'a> = &mut tags[open.pop().ok_or_else(|| format!("unmatched closing tag {tag}"))?];
                    if mark.tag.split(' ').next() != Some(key) || key.contains(' ') { return Err(format!("mismatched closing tag {tag}")); }
                    if mark.start == chars { return Err(format!("empty field {key}")); }
                    mark.end = chars;
                } else {
                    open.push(tags.len());
                    tags.push(Mark { tag, start: chars, end: 0 });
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
    if !open.is_empty() { return Err("unclosed tag".into()); }
    Ok((text, tags))
}

fn locate(doc: &CharText, lines: &[LineSpan], line: usize, plain: &str) -> Result<impl Fn(usize) -> usize, String> {
    let first = line.checked_sub(1).ok_or("line numbering starts at one")?;
    let mut parts = plain.split('\n').peekable();
    let (mut origin, mut pos, mut i) = (Vec::new(), 0usize, first);
    while let Some(part) = parts.next() {
        let line = lines.get(i).ok_or("line outside document")?;
        let src = doc.slice(line.start, line.end).unwrap();
        let last = parts.peek().is_none();
        let at = match (i == first, last) {
            (true, true) => {
                if part.is_empty() { return Err("empty excerpt".into()); }
                let byte = src.find(part).ok_or("excerpt absent from line")?;
                if src.rfind(part) != Some(byte) { return Err("ambiguous excerpt, include surrounding context".into()); }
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
            if m.tag == "name" { name_end = m.end; }
            !(m.tag == "date" && m.end == name_end && m.end - m.start == 4 && !doc.cuts_token(m.start)
                && doc.slice(m.start, m.end).unwrap().bytes().all(|b| b.is_ascii_digit()))});
    }
    for i in 0..marks.len() {
        let (before, after) = marks.split_at_mut(i + 1);
        let cite = &mut before[i];
        if cite.tag != "cite" { continue; }
        if let Some(pair) = after.windows(2).find(|p| {
            p[0].tag == "pages" && p[1].tag == "pin" && p[1].end == cite.end
                && doc.slice(p[0].end, p[1].start).is_some_and(|gap| gap.trim() == ",")
        }) { cite.end = pair[0].end; }
    }
}

fn history_target(tag: &str) -> Result<Option<usize>, String> {
    if !tag.starts_with("history ") { return Ok(None); }
    tag.strip_prefix("history of=\"").and_then(|s| s.strip_suffix('"')).and_then(|s| s.parse().ok())
        .map(Some).ok_or_else(|| format!("invalid history tag <{tag}>"))
}

fn span_from(doc: &CharText, start: usize, end: usize) -> Result<TextSpan, String> {
    Ok(TextSpan { start, end, text: doc.slice(start, end).ok_or("invalid tag range")?.to_owned() })
}

fn pick_cite(marks: &[Mark<'_>]) -> Option<(usize, usize)> {
    let mut first = None;
    for (idx, m) in marks.iter().enumerate() {
        if m.tag != "cite" { continue; }
        first.get_or_insert((m.start, m.end));
        if marks[idx + 1..].iter().any(|inner| inner.start >= m.start && inner.end <= m.end && NON_DATE_CITE_DETAILS.contains(&inner.tag)) {
            return Some((m.start, m.end));
        }
    }
    first
}

pub fn resolve_mention(
    m: &V3Mention,
    authorities: &BTreeMap<usize, AuthorityType>,
    doc: &CharText,
    lines: &[LineSpan],
) -> Result<Vec<Mention>, String> {
    let legislation = m.auth.and_then(|id| authorities.get(&id)).is_some_and(|kind| *kind == AuthorityType::Leg);
    let forms = match (m.line, m.text.as_deref(), m.forms.as_ref()) {
        (Some(line), Some(text), None) => vec![vec![V3Excerpt { line, text: text.to_owned() }]],
        (None, None, Some(forms)) => forms.clone(),
        _ => return Err("mention must provide either line+text or forms".into()),
    };
    let role_str = m.role.as_deref().unwrap_or("ref");
    let mut out = Vec::new();
    for (form_idx, form) in forms.iter().enumerate() {
        for part in form {
            let (plain, mut marks) = untag(&part.text)?;
            let absolute = locate(doc, lines, part.line, &plain).map_err(|e| format!("line {}: {e}", part.line))?;
            for mark in &mut marks { (mark.start, mark.end) = (absolute(mark.start), absolute(mark.end)); }
            comparison_spans(doc, legislation, &mut marks);
            if !marks.iter().any(|mark| PRIMARY.contains(&mark.tag)) { continue; }
            let find_span = |tag: &str| marks.iter().find(|m| m.tag == tag).map(|m| span_from(doc, m.start, m.end)).transpose();
            let (name, short) = (find_span("name")?, find_span("short")?);
            let cite_bounds = pick_cite(&marks);
            let cite = cite_bounds.map(|(s, e)| span_from(doc, s, e)).transpose()?;
            let extra_cites = marks.iter()
                .filter(|m| m.tag == "cite" && Some((m.start, m.end)) != cite_bounds)
                .map(|m| span_from(doc, m.start, m.end))
                .collect::<Result<Vec<_>, String>>()?;
            let mut cite_tags: Vec<String> = cite_bounds.map_or_else(Vec::new, |(cs, ce)| {
                marks.iter().filter(|m| DETAILS.contains(&m.tag) && m.start >= cs && m.end <= ce)
                    .map(|m| m.tag.to_owned()).collect()
            });
            cite_tags.sort();
            cite_tags.dedup();
            let pin = span_bounds(marks.iter().filter(|m| m.tag == "pin").map(|m| (m.start, m.end)))
                .map(|(s, e)| span_from(doc, s, e)).transpose()?;
            let hist = marks.iter().filter(|m| m.tag == "history" || m.tag.starts_with("history "))
                .map(|m| Ok(HistoryLink { of: history_target(m.tag)?, cue: span_from(doc, m.start, m.end)? }))
                .collect::<Result<Vec<_>, String>>()?;
            let role = (role_str, form_idx > 0);
            let (role, source_role) = match role {
                ("self_header", _) => (MentionRole::SelfHeader, None),
                ("toa", _) => (MentionRole::Toa, None),
                (_, true) => (MentionRole::Src, Some(SourceRole::Parallel)),
                ("intro" | "repeat", false) if form.len() > 1 && cite.is_none() => (MentionRole::Src, Some(SourceRole::NameOnly)),
                ("intro", false) => (MentionRole::Src, Some(SourceRole::Introducing)),
                ("repeat", false) => (MentionRole::Src, Some(SourceRole::RepeatedFull)),
                ("ref", false) => (MentionRole::Ref, None),
                (other, _) => return Err(format!("unknown role {other}")),
            };
            out.push(Mention {
                role, source_role, identifiers: Vec::new(), internal: m.internal, author_error: m.author_error,
                auth: m.auth, name, cite, extra_cites, pin, short, hist, quoted: m.quoted, cite_tags});
        }
    }
    Ok(out)
}

pub fn convert_v3(row: V3Doc, doc: &CharText, sha256: &str) -> Result<DocGold, String> {
    if row.sha256 != sha256 { return Err(format!("hash mismatch for {}", row.doc)); }
    let mut authorities = BTreeMap::new();
    for auth in row.authorities {
        if authorities.insert(auth.id, auth.kind).is_some() { return Err(format!("{}: duplicate authority {}", row.doc, auth.id)); }
    }
    let lines = numbered_lines(doc);
    let mut mentions = Vec::new();
    for (idx, m) in row.mentions.iter().enumerate() {
        let mut resolved = resolve_mention(m, &authorities, doc, &lines)
            .map_err(|e| format!("{}: mention {}: {e}", row.doc, idx + 1))?;
        mentions.append(&mut resolved);
    }
    Ok(DocGold { doc: row.doc, sha256: row.sha256, model: row.model, authorities, mentions })
}

pub fn load_row(raw: &str, doc: &CharText, sha256: &str) -> Result<DocGold, String> {
    convert_v3(serde_json::from_str(raw).map_err(|e| e.to_string())?, doc, sha256)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::corpus::sha256_hex;

    #[test]
    fn loads_v3_parallel_split_and_comparison() {
        let mut fx: serde_json::Value = serde_json::from_str(include_str!("../../tests/fixtures/v3_sample.json")).unwrap();
        let text = fx["text"].as_str().unwrap().to_owned();
        let (doc, sha) = (CharText::new(text.clone()), sha256_hex(text.as_bytes()));
        fx["doc"]["sha256"] = serde_json::json!(sha);
        let gold = load_row(&fx["doc"].to_string(), &doc, &sha).unwrap();
        gold.check_source(&doc, &sha).unwrap();
        let ms = &gold.mentions;
        assert_eq!(
            (gold.authorities.get(&4), gold.authorities.get(&5), ms.len(), ms[0].source_role, ms[1].source_role, ms[3].source_role),
            (Some(&AuthorityType::Journal), Some(&AuthorityType::Book), 7,
             Some(SourceRole::Introducing), Some(SourceRole::Parallel), Some(SourceRole::NameOnly)));
        assert_eq!(
            (ms[4].cite.as_ref().unwrap().text.as_str(), ms[4].pin.as_ref().unwrap().text.as_str(),
             ms[5].quoted, ms[6].internal, ms[6].hist[0].of),
            ("407 SCRA 201", "209", true, true, Some(1)));
    }

    #[test]
    fn preserves_extra_cites_and_author_error_flag() {
        let text = "See Ibid., 69 L. Ed. at 551.\nSupra n. 99.\n".to_owned();
        let (doc, sha) = (CharText::new(text.clone()), sha256_hex(text.as_bytes()));
        let raw = serde_json::json!({
            "doc": "multi_cite_test",
            "sha256": sha,
            "authorities": [{"id": 1, "type": "case"}],
            "mentions": [
                {"auth": 1, "line": 1, "text": "See <cite>Ibid.</cite>, <cite><volume>69</volume> <series>L. Ed.</series></cite> <pin>at 551</pin>."},
                {"auth": 1, "author_error": true, "line": 2, "text": "<cite>Supra n. 99</cite>."}
            ]
        }).to_string();
        let mut gold = load_row(&raw, &doc, &sha).unwrap();
        gold.check_source(&doc, &sha).unwrap();
        assert_eq!(gold.mentions[0].cite.as_ref().unwrap().text, "69 L. Ed.");
        assert_eq!(gold.mentions[0].extra_cites.len(), 1);
        assert_eq!(gold.mentions[0].extra_cites[0].text, "Ibid.");
        assert!(!gold.mentions[0].author_error && gold.mentions[1].author_error);
        assert!(gold.internal_at(29, 40));
        gold.retain_external();
        assert_eq!(gold.mentions.len(), 1);
    }
}
