//! The accepted packet is the model's exact tagged JSON. Coordinates are
//! read from that packet, never reconstructed from detached field values.
use super::{
    excerpt::{self, Mark},
    lines::{numbered_lines, LineSpan},
    types::CharText,
};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use std::{
    collections::{HashMap, HashSet},
    num::NonZeroUsize,
};

pub(super) const SCHEMA: &str = include_str!("gold.schema.json");
#[allow(dead_code)]
pub(super) const OPENAI_SCHEMA: &str = include_str!("gold.openai.schema.json");
const PRIMARY: &[&str] = &["name", "cite", "pin", "short"];
const DETAILS: &[&str] = &[
    "court",
    "division",
    "series",
    "volume",
    "issue",
    "pages",
    "number",
    "docket",
    "chapter",
    "date",
    "url",
    "note",
    "author",
    "title",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet<'a> {
    #[serde(borrow)]
    authorities: Vec<&'a RawValue>,
    #[serde(borrow)]
    mentions: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorityRow {
    id: NonZeroUsize,
    #[serde(rename = "type")]
    kind: String,
}

// Serde structs also accept positional arrays. Require field names at each
// boundary, without erasing duplicate keys through a JSON value tree.
fn object<'a, T: Deserialize<'a>>(raw: &'a str) -> Result<T, String> {
    if !raw.trim_start().starts_with('{') {
        return Err("expected a JSON object with named fields".into());
    }
    serde_json::from_str(raw).map_err(|e| e.to_string())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mention<'a> {
    #[serde(deserialize_with = "Option::deserialize")]
    auth: Option<NonZeroUsize>,
    #[serde(default, deserialize_with = "present")]
    role: Option<String>,
    #[serde(default, deserialize_with = "present")]
    internal: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    quoted: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    line: Option<usize>,
    #[serde(default, deserialize_with = "present")]
    text: Option<String>,
    #[serde(default, borrow, deserialize_with = "present")]
    forms: Option<Vec<Vec<&'a RawValue>>>,
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Excerpt {
    line: usize,
    text: String,
}

fn known(key: &str) -> bool {
    PRIMARY.contains(&key)
        || DETAILS.contains(&key)
        || key == "history"
        || key.starts_with("history ")
}

fn place<'a>(
    doc: &CharText,
    lines: &[LineSpan],
    part: &'a Excerpt,
) -> Result<Vec<Mark<'a>>, String> {
    let (plain, mut marks) = excerpt::untag(&part.text, known)?;
    if marks.is_empty() {
        return Err("excerpt has no tags".into());
    }
    let absolute = excerpt::locate(doc, lines, part.line, &plain)?;
    for m in &mut marks {
        m.start = absolute(m.start);
        m.end = absolute(m.end);
        let text = doc.slice(m.start, m.end).ok_or("invalid tag position")?;
        if text.is_empty() || text.trim() != text {
            return Err(format!("empty or padded <{}>", m.tag));
        }
    }
    Ok(marks)
}

fn history_target(tag: &str) -> Result<Option<NonZeroUsize>, String> {
    if !tag.starts_with("history ") {
        return Ok(None);
    }
    tag.strip_prefix("history of=\"")
        .and_then(|s| s.strip_suffix('"'))
        .and_then(|s| s.parse().ok())
        .map(Some)
        .ok_or_else(|| format!("invalid history tag <{tag}>"))
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Spans {
    Written,
    Comparison,
}

// These two nesting choices leave the exact title, opening page and pinpoint intact.
fn comparison_spans(doc: &CharText, legislation: bool, marks: &mut Vec<Mark<'_>>) {
    if legislation {
        let mut name_end = 0;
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

pub(super) fn check(doc: &CharText, raw: &str) -> Result<usize, String> {
    visit(doc, raw, Spans::Written, |_, _, _, _| {})
}

pub(super) fn visit(
    doc: &CharText,
    raw: &str,
    spans: Spans,
    mut field: impl FnMut(usize, usize, usize, &Mark<'_>),
) -> Result<usize, String> {
    let packet: Packet = object(raw)?;
    let schema: serde_json::Value = serde_json::from_str(SCHEMA).unwrap();
    let kinds = schema["properties"]["authorities"]["items"]["properties"]["type"]["enum"]
        .as_array()
        .unwrap();
    let mut typed = HashMap::new();
    let mut used = HashSet::new();
    for (i, raw) in packet.authorities.iter().enumerate() {
        let row: AuthorityRow = object(raw.get()).map_err(|e| format!("authority {}: {e}", i + 1))?;
        if !kinds.iter().any(|t| t == &row.kind) {
            return Err(format!("authority {}: invalid type {}", row.id, row.kind));
        }
        if typed.insert(row.id, row.kind).is_some() {
            return Err(format!("duplicate authority {}", row.id));
        }
    }
    let mut introduced = HashSet::new();
    let mut repeats = Vec::new();
    let mut principals = HashSet::new();
    let lines = numbered_lines(doc);
    for (i, raw) in packet.mentions.iter().enumerate() {
        let n = i + 1;
        let row: Mention = object(raw.get()).map_err(|e| format!("mention {n}: {e}"))?;
        if let Some(id) = row.auth {
            if !typed.contains_key(&id) {
                return Err(format!("mention {n}: undeclared authority {id}"));
            }
            used.insert(id);
        }
        if row.role.as_deref() == Some("ref") {
            return Err(format!("mention {n}: omit role for references"));
        }
        let role = row.role.as_deref().unwrap_or("ref");
        match (role, row.auth) {
            ("ref", _) | ("toa", Some(_)) => (),
            ("intro", Some(id)) if introduced.insert(id) => (),
            ("repeat", Some(id)) => repeats.push((n, id)),
            _ => return Err(format!("mention {n}: invalid role for this authority")),
        }
        if row.internal == Some(false) || row.quoted == Some(false) {
            return Err(format!("mention {n}: omit false flags"));
        }
        let forms: Vec<Vec<Excerpt>> = match (row.line, row.text, row.forms) {
            (Some(line), Some(text), None) => vec![vec![Excerpt { line, text }]],
            (None, None, Some(raw_forms)) => {
                if raw_forms.is_empty() {
                    return Err(format!("mention {n}: empty forms"));
                }
                let mut parsed = Vec::with_capacity(raw_forms.len());
                for form in raw_forms {
                    if form.is_empty() {
                        return Err(format!("mention {n}: empty form"));
                    }
                    let mut parts = Vec::with_capacity(form.len());
                    for raw_part in form {
                        parts.push(
                            object::<Excerpt>(raw_part.get())
                                .map_err(|e| format!("mention {n}: {e}"))?,
                        );
                    }
                    parsed.push(parts);
                }
                parsed
            }
            _ => return Err(format!("mention {n}: provide either line+text or forms")),
        };
        let legislation = row
            .auth
            .and_then(|id| typed.get(&id))
            .is_some_and(|kind| kind == "leg");
        for (form_no, form) in forms.iter().enumerate() {
            let mut primary = false;
            for (part_no, part) in form.iter().enumerate() {
                let mut marks = place(doc, &lines, part)
                    .map_err(|e| format!("mention {n}, line {}: {e}", part.line))?;
                if spans == Spans::Comparison {
                    comparison_spans(doc, legislation, &mut marks);
                }
                for m in marks {
                    primary |= PRIMARY.contains(&m.tag);
                    if m.tag == "short" && row.auth.is_none() {
                        return Err(format!("mention {n}: definition without a target"));
                    }
                    if let Some(target) = history_target(m.tag)? {
                        if row.auth.is_none() || row.auth == Some(target) {
                            return Err(format!("mention {n}: invalid history target"));
                        }
                        principals.insert(target);
                    }
                    field(n, form_no + 1, part_no + 1, &m);
                }
            }
            if !primary {
                return Err(format!("mention {n}: missing primary field"));
            }
        }
    }
    // A body mention paired with an endnote can precede an earlier note in the packet.
    for (n, id) in repeats {
        if !introduced.contains(&id) {
            return Err(format!("mention {n}: repeat without an introduction"));
        }
    }
    if !principals.iter().all(|id| typed.contains_key(id)) {
        return Err("undeclared procedural history target".into());
    }
    if let Some(unused) = typed.keys().find(|id| !used.contains(id)) {
        return Err(format!("unused authority {unused} in authorities list"));
    }
    Ok(packet.mentions.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn marked(
        source: &str,
        line: usize,
        marked: &str,
    ) -> Result<Vec<(String, usize, usize)>, String> {
        let doc = CharText::new(source.into());
        let part = Excerpt {
            line,
            text: marked.into(),
        };
        Ok(place(&doc, &numbered_lines(&doc), &part)?
            .into_iter()
            .map(|m| (m.tag.to_owned(), m.start, m.end))
            .collect())
    }

    #[test]
    fn identical_digits_and_line_aliases_are_never_searched_independently() {
        let s = "543 F.3d 1, 5 (1st Cir. 2008)";
        assert_eq!(
            marked(
                s,
                1,
                "<cite><volume>543</volume> F.3d 1, <pin>5</pin> (1st Cir. 2008)</cite>"
            )
            .unwrap(),
            [
                ("cite".into(), 0, s.len()),
                ("volume".into(), 0, 3),
                ("pin".into(), 12, 13)
            ]
        );
        assert!(marked(s, 1, "<pin>5</pin>").is_err());
        assert!(marked("aaa", 1, "<pin>aa</pin>").is_err());
        let s = "É😀\r\n\r\nId.\r\nId.";
        assert_eq!(
            marked(s, 3, "<cite>Id.</cite>").unwrap(),
            [("cite".into(), 11, 14)]
        );
        let s = "É < § 405\r\n\r\n(g) applies.";
        assert_eq!(
            marked(s, 1, "<pin>§ 405\n(g)</pin>").unwrap(),
            [("pin".into(), 4, 16)]
        );
    }

    #[test]
    fn keeps_repeated_dockets_and_urls_in_order() {
        let s = "G.R. Nos. 238875, 239483 & 240954 at 4.";
        let fields = marked(s,1,"<cite>G.R. Nos. <docket>238875</docket>, <docket>239483</docket> & <docket>240954</docket></cite> <pin>at 4</pin>").unwrap();
        assert_eq!(
            fields
                .iter()
                .map(|(_, l, h)| &s[*l..*h])
                .collect::<Vec<_>>(),
            [
                "G.R. Nos. 238875, 239483 & 240954",
                "238875",
                "239483",
                "240954",
                "at 4"
            ]
        );
        let s = "<https://doi.org/10.1234/xyz> and 10.1234/xyz";
        assert_eq!(
            marked(
                s,
                1,
                "<cite><<url>https://doi.org/10.1234/xyz</url>></cite> and <cite><url>10.1234/xyz</url></cite>"
            )
            .unwrap(),
            [
                ("cite".into(), 0, 29),
                ("url".into(), 1, 28),
                ("cite".into(), 34, s.len()),
                ("url".into(), 34, s.len())
            ]
        );
    }

    #[test]
    fn rejects_ambiguous_or_unbound_annotations() {
        for bad in [
            "<cite>a<pin>b</cite></pin>",
            "<cite>ab",
            "<cite>ab</cite></cite>",
            "<date>ab</date>",
            "<name>a</name>c",
            "ab",
        ] {
            let raw = json!({"authorities":[{"id":1,"type":"book"}],"mentions":[{"auth":1,"role":"intro","line":1,"text":bad}]});
            assert!(
                check(&CharText::new("ab".into()), &raw.to_string()).is_err(),
                "{bad}"
            );
        }
        let doc = CharText::new("Affirmed 1".into());
        let auths = r#"[{"id":1,"type":"case"}]"#;
        let input = r#"{"auth":1,"role":"intro","line":1,"text":"<history>Affirmed</history> <cite>1</cite>"}"#;
        let packet = |a: &str, rows: &str| check(&doc, &format!(r#"{{"authorities":{a},"mentions":[{rows}]}}"#));
        assert_eq!(packet(auths, input), Ok(1));
        assert_eq!(
            packet(auths, &format!("{input},{}", input.replace("intro", "repeat"))),
            Ok(2)
        );
        assert_eq!(
            packet(auths, &format!("{},{}", input.replace(r#","role":"intro""#, ""), input)),
            Ok(2)
        );
        assert!(check(&doc, &format!("[[{input}]]")).is_err());
        for (a, rows) in [
            (r#"[{"id":1,"type":"case"},{"id":1,"type":"case"}]"#, input.to_string()),
            (r#"[{"id":1,"type":"unknown"}]"#, input.to_string()),
            (r#"[{"id":1,"type":"case"},{"id":2,"type":"case"}]"#, input.to_string()),
            ("[]", input.to_string()),
            (auths, input.replace("\"auth\":1", "\"auth\":1,\"auth\":2")),
            (auths, input.replace("\"auth\":1", "\"auth\":null")),
            (auths, input.replace("\"auth\":1,", "")),
            (auths, input.replace("intro", "ref")),
            (auths, input.replace("intro", "repeat")),
            (auths, input.replace(r#""intro""#, r#"{"intro":null}"#)),
            (auths, input.replace(r#""role":"intro","#, r#""role":"intro","internal":false,"#)),
            (auths, input.replace(r#""role":"intro","#, r#""role":"intro","quoted":false,"#)),
            (auths, r#"{"auth":1,"role":"intro","line":1,"text":"<cite>1</cite>","forms":[[{"line":1,"text":"<cite>1</cite>"}]]}"#.into()),
            (auths, r#"{"auth":1,"role":"intro","forms":[[{"line":1,"text":"<cite>1</cite>"}]]}"#.replace(r#"{"line":1,"text":"<cite>1</cite>"}"#, r#"[1,"<cite>1</cite>"]"#)),
            (auths, r#"[1,"intro",1,"<cite>1</cite>"]"#.into()),
            (auths, input.replace("<history>", r#"<history of=\"2\">"#)),
            (auths, input.replace("<history>", r#"<history of=\"1\">"#)),
            (auths, format!("{input},{input}")),
        ] {
            assert!(packet(a, &rows).is_err(), "{a} {rows}");
        }
    }

    #[test]
    fn quoted_flag_only_allows_true() {
        let doc = CharText::new("subsection (2)".into());
        let mut packet = json!({
            "authorities":[{"id":1,"type":"leg"}],
            "mentions":[
                {"auth":1,"quoted":true,"line":1,"text":"<pin>subsection (2)</pin>"}
            ]
        });
        assert_eq!(check(&doc, &packet.to_string()), Ok(1));
        packet["mentions"][0]
            .as_object_mut()
            .unwrap()
            .remove("quoted");
        assert_eq!(check(&doc, &packet.to_string()), Ok(1));
        for bad in [json!(false), json!(null)] {
            packet["mentions"][0]["quoted"] = bad;
            assert!(check(&doc, &packet.to_string()).is_err());
        }
    }

    #[test]
    fn comparison_preserves_pinpoints_and_separately_printed_dates() {
        let doc = CharText::new("343 SCRA 755, 764\n543 F.3d 1, 5 (1st Cir. 2008)\nReal Property Act 1900\nReal Property Act 1900 (2005)\nReport 1900".into());
        let raw = json!({
            "authorities":[
                {"id":1,"type":"case"},
                {"id":2,"type":"case"},
                {"id":3,"type":"leg"},
                {"id":4,"type":"sec"}
            ],
            "mentions":[
                {"auth":1,"role":"intro","line":1,"text":"<cite>343 SCRA <pages>755</pages>, <pin>764</pin></cite>"},
                {"auth":2,"role":"intro","line":2,"text":"<cite>543 F.3d <pages>1</pages>, <pin>5</pin> (1st Cir. <date>2008</date>)</cite>"},
                {"auth":3,"role":"intro","line":3,"text":"<name>Real Property Act 1900</name>"},
                {"auth":3,"role":"repeat","line":4,"text":"<name>Real Property Act <date>1900</date></name> (<date>2005</date>)"},
                {"auth":4,"role":"intro","line":5,"text":"<name>Report <date>1900</date></name>"}
            ]
        }).to_string();
        let fields = |spans, input: &str| {
            let mut fields = vec![];
            visit(&doc, input, spans, |n, _, _, m| {
                fields.push((n, m.tag.to_owned(), m.start, m.end));
            })
            .unwrap();
            fields
        };
        let flat = raw
            .replace(
                "</pages>, <pin>764</pin></cite>",
                "</pages></cite>, <pin>764</pin>",
            )
            .replace("Act <date>1900</date>", "Act 1900");
        let expected = fields(Spans::Written, &flat);
        assert_ne!(fields(Spans::Written, &raw), expected);
        assert_eq!(fields(Spans::Comparison, &raw), expected);
        let missing = flat.replace("<pin>764</pin>", "764");
        assert_ne!(fields(Spans::Comparison, &missing), expected);
    }

    #[test]
    fn source_ranges_keep_their_form_and_excerpt() {
        let doc = CharText::new("X 123, 9\r\nY 31, 3\r\nper Z".into());
        let raw = json!({
            "authorities":[{"id":7,"type":"case"}],
            "mentions":[{"auth":7,"role":"intro",
                "forms":[[{"line":1,"text":"<cite>X 123</cite>, <pin>9</pin>"}],
                         [{"line":2,"text":"<cite>Y 31</cite>, <pin>3</pin>"},
                          {"line":3,"text":"per <author>Z</author>"}]]}]
        });
        let mut seen = vec![];
        visit(
            &doc,
            &raw.to_string(),
            Spans::Written,
            |n, form, part, mark| {
                seen.push((n, form, part, doc.slice(mark.start, mark.end).unwrap()));
            },
        )
        .unwrap();
        assert_eq!(
            seen,
            [
                (1, 1, 1, "X 123"),
                (1, 1, 1, "9"),
                (1, 2, 1, "Y 31"),
                (1, 2, 1, "3"),
                (1, 2, 2, "Z")
            ]
        );
    }

    #[test]
    fn a_body_mention_can_repeat_a_citation_in_an_earlier_endnote() {
        let doc =
            CharText::new("A v B illustrates this.\n1 2010 SCC 8.\n2 2010 SCC 8, para 12.".into());
        let mut raw = json!({
            "authorities":[{"id":1,"type":"case"}],
            "mentions":[
                {"auth":1,"role":"repeat","forms":[[
                    {"line":1,"text":"<name>A v B</name> illustrates"},
                    {"line":3,"text":"2 <cite>2010 SCC 8</cite>, <pin>para 12</pin>"}
                ]]},
                {"auth":1,"role":"intro","line":2,"text":"1 <cite>2010 SCC 8</cite>"}
            ]
        });
        assert_eq!(check(&doc, &raw.to_string()).unwrap(), 2);
        raw["mentions"][1]
            .as_object_mut()
            .unwrap()
            .remove("role");
        assert!(check(&doc, &raw.to_string()).is_err());
    }

    #[test]
    fn qualified_short_name_can_precede_the_full_citation() {
        let doc = CharText::new("A v B (Merits) (n 4) [52]\nA v B (2020)".into());
        let raw = json!({
            "authorities":[{"id":1,"type":"case"}],
            "mentions":[
                {"auth":1,"line":1,"text":"<name>A v B (Merits)</name> <cite>(n <note>4</note>)</cite> <pin>[52]</pin>"},
                {"auth":1,"role":"intro","line":2,"text":"<name>A v B</name> <cite>(<date>2020</date>)</cite>"}
            ]
        });
        let mut fields = vec![];
        visit(&doc, &raw.to_string(), Spans::Written, |n, _, _, m| {
            fields.push((n, doc.slice(m.start, m.end).unwrap()));
        })
        .unwrap();
        assert_eq!(
            fields,
            [
                (1, "A v B (Merits)"),
                (1, "(n 4)"),
                (1, "4"),
                (1, "[52]"),
                (2, "A v B"),
                (2, "(2020)"),
                (2, "2020")
            ]
        );
    }

    fn excerpts(raw: &str) -> impl Iterator<Item = Excerpt> + '_ {
        object::<Packet>(raw)
            .unwrap()
            .mentions
            .into_iter()
            .flat_map(|m| {
                let m = object::<Mention>(m.get()).unwrap();
                if let Some(forms) = m.forms {
                    forms
                        .into_iter()
                        .flatten()
                        .map(|part| object::<Excerpt>(part.get()).unwrap())
                        .collect::<Vec<_>>()
                } else {
                    vec![Excerpt {
                        line: m.line.unwrap(),
                        text: m.text.unwrap(),
                    }]
                }
            })
    }

    #[test]
    #[ignore = "requires the private tagged excerpts and public source text"]
    fn international_excerpts_match_their_original_positions() {
        use crate::corpus::{read_jsonl, sha256_hex};
        use std::{fs, path::Path};
        #[derive(Deserialize)]
        struct Sample {
            doc: String,
            sha256: String,
            ranges: Vec<[usize; 2]>,
            packet: Box<RawValue>,
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks");
        let cases =
            read_jsonl::<Sample>(&root.join("local-data/citation-forms/tagged-excerpts.jsonl"))
                .unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let text =
                fs::read_to_string(root.join(format!("public/text/{}.txt", case.doc))).unwrap();
            assert_eq!(sha256_hex(text.as_bytes()), case.sha256, "{}", case.doc);
            let doc = CharText::new(text);
            let lines = numbered_lines(&doc);
            let raw = case.packet.get();
            assert_eq!(check(&doc, raw), Ok(1), "{}", case.doc);
            let ranges: Vec<_> = excerpts(raw)
                .map(|part| {
                    let (plain, _) = excerpt::untag(&part.text, known).unwrap();
                    let at = excerpt::locate(&doc, &lines, part.line, &plain).unwrap();
                    [at(0), at(plain.chars().count())]
                })
                .collect();
            assert_eq!(ranges, case.ranges, "{}", case.doc);
        }
    }

    #[test]
    fn prompt_examples_make_one_valid_packet() {
        let prompt = include_str!("prompt.txt");
        let auths = prompt
            .lines()
            .find_map(|s| s.strip_prefix("authorities: "))
            .unwrap();
        let rows = prompt
            .lines()
            .filter_map(|s| s.strip_prefix("- {\"auth\":"))
            .map(|s| format!("{{\"auth\":{s}"))
            .collect::<Vec<_>>();
        assert!(!rows.is_empty());
        let raw = format!(
            r#"{{"authorities":{auths},"mentions":[{}]}}"#,
            rows.join(",")
        );
        let mut lines = Vec::<String>::new();
        for part in excerpts(&raw) {
            let (plain, _) = excerpt::untag(&part.text, known).unwrap();
            for (i, s) in plain.lines().enumerate() {
                let n = part.line + i;
                if lines.len() < n {
                    lines.resize(n - 1, ".".into());
                    lines.push(s.into());
                } else {
                    lines[n - 1].push(' ');
                    lines[n - 1].push_str(s);
                }
            }
        }
        assert_eq!(
            check(&CharText::new(lines.join("\n")), &raw).unwrap(),
            rows.len()
        );
    }
}
