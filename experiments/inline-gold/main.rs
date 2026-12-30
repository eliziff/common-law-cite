//! Inline annotation prototype. The only source positions supplied by an annotator are line numbers and tags.
#[allow(dead_code)]
#[path = "../../crates/common-law-cite-cli/src/bin/gold_packets/corpus.rs"]
mod corpus;
#[allow(dead_code)]
#[path = "../../crates/common-law-cite-cli/src/bin/gold_packets/lines.rs"]
mod lines;
#[allow(dead_code)]
#[path = "../../crates/common-law-cite-cli/src/bin/gold_packets/types.rs"]
mod types;

#[allow(dead_code)]
#[path = "../../crates/common-law-cite-cli/src/bin/gold_packets/compare.rs"]
mod compare;
mod excerpt;
mod opus;
#[path = "../../crates/common-law-cite-cli/src/bin/gold_packets/prompt.rs"]
mod prompt;
#[path = "../../crates/common-law-cite-cli/src/bin/gold_packets/responses.rs"]
mod responses;
use corpus::{jurisdiction_files, load_doc, read_jsonl, sha256_hex};
use common_law_cite_data as _;
use lines::{numbered_lines, LineSpan};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};
use types::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    mentions: Vec<Row>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cue {
    of: Option<usize>,
    cue: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    internal: bool,
    line: usize,
    role: MentionRole,
    auth: Option<usize>,
    #[serde(rename = "type")]
    kind: Option<AuthorityType>,
    text: String,
    hist: Vec<Cue>,
    quoted: bool,
}

const FIELDS: [&str; 4] = ["name", "cite", "pin", "short"];

fn untag(marked: &str) -> Result<(String, Vec<excerpt::Mark<'_>>), String> {
    let (text, marks) = excerpt::untag(marked, |key| {
        FIELDS.contains(&key)
            || key
                .strip_prefix("cue")
                .is_some_and(|n| n.parse::<usize>().is_ok())
    })?;
    for (i, m) in marks.iter().enumerate() {
        if marks[..i].iter().any(|prior| prior.tag == m.tag) {
            return Err(format!("duplicate tag {}", m.tag));
        }
    }
    Ok((text, marks))
}

fn read_row(doc: &CharText, lines: &[LineSpan], row: &Row) -> Result<Mention, String> {
    let (plain, mut tags) = untag(&row.text)?;
    let plain = CharText::new(plain);
    let absolute = excerpt::locate(doc, lines, row.line, &plain.text)?;
    let mut take = |tag: &str, cue: Option<&str>| -> Result<Option<TextSpan>, String> {
        let Some(index) = tags.iter().position(|m| m.tag == tag) else {
            return Ok(None);
        };
        let mark = tags.swap_remove(index);
        let (lo, hi) = (mark.start, mark.end);
        if cue.is_some() && plain.slice(lo, hi) != cue {
            return Err("history cue differs".into());
        }
        let (start, end) = (absolute(lo), absolute(hi));
        let text = doc.slice(start, end).ok_or("invalid span")?;
        if text.trim().is_empty() {
            return Err(format!("empty field {tag}"));
        }
        Ok(Some(TextSpan {
            start,
            end,
            text: text.to_owned(),
        }))
    };
    let [name, cite, pin, short] = FIELDS.map(|tag| take(tag, None));
    let mut m = Mention {
        role: row.role,
        source_role: None,
        identifiers: Vec::new(),
        internal: row.internal,
        auth: row.auth,
        quoted: row.quoted,
        name: name?,
        cite: cite?,
        pin: pin?,
        short: short?,
        hist: vec![],
        cite_tags: vec![],
    };
    // A later footnote or a collective definition can contain only the
    // short form. Keep it at that location on each applicable authority.
    if m.fields().iter().all(Option::is_none) {
        return Err("missing mention".into());
    }
    if m.short.is_some() && m.auth.is_none() {
        return Err("definition without an authority".into());
    }
    for (i, h) in row.hist.iter().enumerate() {
        let cue = take(&format!("cue{}", i + 1), Some(&h.cue))?.ok_or("missing history cue")?;
        m.hist.push(HistoryLink { of: h.of, cue });
    }
    if let Some(mark) = tags.first() {
        return Err(format!("unknown tag {}", mark.tag));
    }
    Ok(m)
}

fn decode(packet: &Packet, doc: &CharText, id: &str) -> Result<DocGold, String> {
    let lines = numbered_lines(doc);
    let mut authorities = BTreeMap::new();
    let mut mentions = Vec::new();
    for (i, row) in packet.mentions.iter().enumerate() {
        let m = read_row(doc, &lines, row)
            .map_err(|e| format!("{id} mention {} line {}: {e}", i + 1, row.line))?;
        if let Some(ty) = row.kind {
            let auth = m.auth.ok_or("authority type without ID")?;
            if authorities.insert(auth, ty).is_some() {
                return Err(format!("repeated type for authority {auth}"));
            }
        }
        mentions.push(m);
    }
    for h in mentions.iter().flat_map(|m| &m.hist) {
        if h.of.is_some() && !mentions.iter().any(|m| m.auth == h.of) {
            return Err("missing history principal".into());
        }
    }
    Ok(DocGold {
        doc: id.into(),
        sha256: sha256_hex(doc.text.as_bytes()),
        model: None,
        authorities,
        mentions,
    })
}

fn encode_row(doc: &CharText, lines: &[LineSpan], m: &Mention) -> Result<Row, String> {
    let fields = FIELDS
        .into_iter()
        .zip([&m.name, &m.cite, &m.pin, &m.short])
        .filter_map(|(key, s)| s.as_ref().map(|s| (key.to_owned(), s)))
        .chain(
            m.hist
                .iter()
                .enumerate()
                .map(|(i, h)| (format!("cue{}", i + 1), &h.cue)),
        );
    let mut events = Vec::new();
    for (order, (tag, s)) in fields.enumerate() {
        if doc.slice(s.start, s.end) != Some(s.text.as_str()) || s.start == s.end {
            return Err(format!("invalid {tag} at {}", s.start));
        }
        // A history cue can cover exactly the name. Close ties inside out.
        events.push((s.start, 1, !s.end, order, format!("<{tag}>")));
        events.push((s.end, 0, !s.start, !order, format!("</{tag}>")));
    }
    events.sort();
    let start = events.first().ok_or("no fields")?.0;
    let end = events.last().unwrap().0;
    let first = lines.partition_point(|l| l.end <= start);
    let last = lines.partition_point(|l| l.end < end);
    let lo = lines[first].start;
    let hi = lines[last].end;
    let (mut left, mut right) = (start, end);
    if first == last {
        // Include context only for an ambiguous excerpt.
        let line = doc.slice(lo, hi).unwrap();
        loop {
            let q = doc.slice(left, right).unwrap();
            let b = doc.char_bytes[left] - doc.char_bytes[lo];
            if line.find(q) == Some(b) && line.rfind(q) == Some(b) {
                break;
            }
            left = left.saturating_sub(1).max(lo);
            right = (right + 1).min(hi);
        }
    }
    let mut text = String::new();
    let mut tags = events.into_iter().peekable();
    for l in &lines[first..=last] {
        if l.start > lo {
            text.push('\n');
        }
        let mut pos = l.start.max(left);
        while tags.peek().is_some_and(|event| event.0 <= l.end) {
            let (at, _, _, _, tag) = tags.next().unwrap();
            text.push_str(doc.slice(pos, at).ok_or("tag falls in a line separator")?);
            text.push_str(&tag);
            pos = at;
        }
        text.push_str(doc.slice(pos, l.end.min(right)).unwrap());
    }
    let hist = m
        .hist
        .iter()
        .map(|h| {
            let cue = lines[first..=last]
                .iter()
                .filter(|l| l.end > h.cue.start && l.start < h.cue.end)
                .map(|l| {
                    doc.slice(l.start.max(h.cue.start), l.end.min(h.cue.end))
                        .unwrap()
                })
                .collect::<Vec<_>>()
                .join("\n");
            Cue { of: h.of, cue }
        })
        .collect();
    Ok(Row {
        internal: m.internal,
        line: first + 1,
        role: m.role,
        auth: m.auth,
        kind: None,
        text,
        hist,
        quoted: m.quoted,
    })
}

fn check(root: &Path) -> Result<(), String> {
    let mut docs = 0;
    let mut mentions = 0;
    let mut fields = 0;
    let mut history = 0;
    let mut mutations = 0;
    let mut multiline = 0;
    for (jur, path) in jurisdiction_files(&root.join("gold/version2"))? {
        let man = root.join("manifests").join(format!("{jur}.jsonl"));
        let index: HashMap<_, _> = read_jsonl::<ManifestRow>(&man)?
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        for gold in read_jsonl::<DocGold>(&path)? {
            let row = index.get(&gold.doc).ok_or("missing manifest row")?;
            let loaded = load_doc(
                &row.corpus_path,
                row.units_file.as_deref(),
                Some(root),
                &man,
            )?;
            let doc = &loaded.text;
            let lines = numbered_lines(doc);
            let mut packet = Packet {
                mentions: Vec::new(),
            };
            let mut typed = BTreeMap::new();
            // Historic gold can retain a type even where only a table entry
            // or a reference survives. Preserve that evidence in the round trip.
            for (i, m) in gold.mentions.iter().enumerate().rev() {
                if let Some(id) = m.auth {
                    if m.role == MentionRole::Src {
                        typed.insert(id, i);
                    } else {
                        typed.entry(id).or_insert(i);
                    }
                }
            }
            for (i, m) in gold.mentions.iter().enumerate() {
                let mut r = encode_row(doc, &lines, m)
                    .map_err(|e| format!("{} row {}: {e}", gold.doc, i + 1))?;
                if let Some(id) = m.auth.filter(|id| typed.get(id) == Some(&i)) {
                    r.kind = gold.authorities.get(&id).copied();
                }
                multiline += usize::from(r.text.contains('\n'));
                r.text.insert(0, '\u{0}');
                if read_row(doc, &lines, &r).is_ok() {
                    return Err("accepted altered source".into());
                }
                r.text.remove(0);
                mutations += 1;
                packet.mentions.push(r);
                fields += [&m.name, &m.cite, &m.pin, &m.short]
                    .into_iter()
                    .flatten()
                    .count();
                history += m.hist.len();
            }
            let bytes = serde_json::to_vec(&packet).map_err(|e| e.to_string())?;
            let parsed = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            let mut actual = decode(&parsed, doc, &gold.doc)?;
            actual.model = gold.model.clone();
            if actual != gold {
                return Err(format!("{} changed on round trip", gold.doc));
            }
            docs += 1;
            mentions += gold.mentions.len();
        }
    }
    if docs == 0 || mentions == 0 {
        return Err("empty corpus".into());
    }
    println!("{docs} documents, {mentions} mentions ({multiline} multiline), {fields} fields, {history} history cues identical. {mutations} altered rows rejected.");
    Ok(())
}

fn main() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks/public");
    if let Some(path) = args.next() {
        if path == "--opus" {
            return opus::run();
        }
        if path == "--review" {
            let dir = args.next().ok_or("missing saved run directory")?;
            return opus::review(&root, Path::new(&dir));
        }
        let path = Path::new(&path);
        let doc = CharText::new(std::fs::read_to_string(path).map_err(|e| e.to_string())?);
        let packet = serde_json::from_reader(std::io::stdin().lock()).map_err(|e| e.to_string())?;
        let gold = decode(&packet, &doc, &path.file_stem().unwrap().to_string_lossy())?;
        serde_json::to_writer(std::io::stdout().lock(), &gold).map_err(|e| e.to_string())
    } else {
        check(&root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mark(src: &str, text: &str) -> Result<Mention, String> {
        let doc = CharText::new(src.into());
        let row = Row {
            internal: false,
            line: 1,
            role: MentionRole::Src,
            auth: Some(1),
            kind: None,
            text: text.into(),
            hist: vec![],
            quoted: false,
        };
        read_row(&doc, &numbered_lines(&doc), &row)
    }

    #[test]
    fn excerpt_positions_are_exact() {
        for (source, marked, start, end) in [
            (
                "543 F.3d 1, 5 (1st Cir. 2008)",
                "<cite>543 F.3d 1, <pin>5</pin> (1st Cir. 2008)</cite>",
                12,
                13,
            ),
            (
                "20 H.K.L.J. 279, 279 (1990)",
                "<cite>20 H.K.L.J. 279, <pin>279</pin> (1990)</cite>",
                17,
                20,
            ),
            (
                "Campbell (n 115) 1",
                "<name>Campbell</name> (<cite>n 115</cite>) <pin>1</pin>",
                17,
                18,
            ),
            (
                "s 682(1)(d) of the Fair Work Act 2009 (Cth)",
                "<pin>s 682(1)(d)</pin> of the <name>Fair Work Act 2009 (Cth)</name>",
                0,
                11,
            ),
        ] {
            let pin = mark(source, marked).unwrap().pin.unwrap();
            assert_eq!((pin.start, pin.end), (start, end));
            assert_eq!(pin.text, &source[start..end]);
        }
        let pin = mark(
            "\u{c9} < \u{a7} 405\r\n\r\n(g) applies.",
            "<pin>\u{a7} 405\n(g)</pin>",
        )
        .unwrap()
        .pin
        .unwrap();
        assert_eq!(
            pin,
            TextSpan {
                start: 4,
                end: 16,
                text: "\u{a7} 405\r\n\r\n(g)".into()
            }
        );
    }
    #[test]
    fn same_span_can_be_both_name_and_history_cue() {
        let text = "resolution denying reconsideration";
        let doc = CharText::new(text.into());
        let lines = numbered_lines(&doc);
        let mut mention = mark(text, &format!("<name>{text}</name>")).unwrap();
        mention.hist.push(HistoryLink {
            of: Some(7),
            cue: mention.name.clone().unwrap(),
        });
        let encoded = encode_row(&doc, &lines, &mention).unwrap();
        assert_eq!(read_row(&doc, &lines, &encoded).unwrap(), mention);
    }

    #[test]
    fn repeated_name_is_placed_by_its_tag() {
        let src = "judgment of 26 June 2014 (\"2014 Judgment\"). In the 2014 Judgment,";
        let m = mark(src, "In the <name>2014 Judgment</name>,").unwrap();
        assert_eq!(m.name.unwrap().start, src.rfind("2014 Judgment").unwrap());
    }
    #[test]
    fn unique_context_is_outside_the_field() {
        assert!(mark("Hong Kong. Ho", "<name>Ho</name>").is_err());
        assert_eq!(
            mark("Hong Kong. Ho", ". <name>Ho</name>")
                .unwrap()
                .name
                .unwrap()
                .start,
            11
        );
        assert!(mark("aaa", "<name>aa</name>").is_err());
        assert!(mark("First\nSecond", "<name>Second</name>").is_err());
        let src = "substances (subs pars 130-133)";
        let m = mark(src, "<name>subs</name> <pin>pars 130-133</pin>").unwrap();
        assert_eq!(m.name.unwrap().start, 12);
    }
    #[test]
    fn detached_definition_preserves_each_target() {
        let doc = CharText::new("Act A, Act B. Collectively [Acts]".into());
        let packet: Packet = serde_json::from_str(r#"{"mentions":[
          {"line":1,"internal":false,"role":"src","auth":1,"type":"leg","text":"<name>Act A</name>","hist":[],"quoted":false},
          {"line":1,"internal":false,"role":"src","auth":2,"type":"leg","text":"<name>Act B</name>","hist":[],"quoted":false},
          {"line":1,"internal":false,"role":"src","auth":1,"type":null,"text":"<short>[Acts]</short>","hist":[],"quoted":false},
          {"line":1,"internal":false,"role":"src","auth":2,"type":null,"text":"<short>[Acts]</short>","hist":[],"quoted":false}
        ]}"#).unwrap();
        let gold = decode(&packet, &doc, "example").unwrap();
        for (m, id) in gold.mentions[2..].iter().zip([1, 2]) {
            assert_eq!(m.auth, Some(id));
            assert_eq!(m.primary_envelope(), (27, 33));
            assert_eq!(m.short.as_ref().unwrap().text, "[Acts]");
        }
    }
    #[test]
    fn shared_marker_is_retained_for_both_authorities() {
        let doc = CharText::new("uncommon.9 However, in February 1982".into());
        let packet:Packet=serde_json::from_str(r#"{"mentions":[
          {"line":1,"internal":false,"role":"ref","auth":26,"type":null,"text":".<cite>9</cite>","hist":[],"quoted":false},
          {"line":1,"internal":false,"role":"ref","auth":22,"type":null,"text":".<cite>9</cite>","hist":[],"quoted":false}
        ]}"#).unwrap();
        let gold = decode(&packet, &doc, "example").unwrap();
        assert_eq!(gold.mentions.len(), 2);
        for (m, auth) in gold.mentions.iter().zip([26, 22]) {
            assert_eq!(m.auth, Some(auth));
            assert_eq!(m.cite.as_ref().unwrap().start, 9);
        }
    }
    #[test]
    fn rejects_altered_source_and_bad_tags() {
        for row in [
            "<cite>543 F.3d 1, <pin>6</pin></cite>",
            "<cite>543 F.3d 1, <pin>5</cite>",
            "<cite>543 F.3d 1, <pin></pin>5</cite>",
            "<cite>543 F.3d 1, <other>5</other></cite>",
            "<cite>543 F.3d 1, <pin>5</pin></pin></cite>",
            "<cite>543 F.3d 1, <pin>5</pin></cite> ",
            "<cite>543 F.3d 1</cite>, <cite>5</cite>",
            "543 F.3d 1, 5",
        ] {
            assert!(mark("543 F.3d 1, 5", row).is_err(), "{row}");
        }
    }
    #[test]
    fn prompt_examples_decode() {
        let examples = include_str!("prompt.txt")
            .lines()
            .filter_map(|s| s.strip_prefix("- {"));
        for json in examples {
            let mut r: Row = serde_json::from_str(&format!("{{{json}")).unwrap();
            r.line = 1;
            let doc = CharText::new(untag(&r.text).unwrap().0);
            read_row(&doc, &numbered_lines(&doc), &r).unwrap();
        }
    }
}
