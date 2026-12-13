//! Compare what can be written down, without asking a parser what is a citation.
//! The private observations are deliberately independent of any proposed wire format.
use super::{
    corpus::{read_jsonl, sha256_hex},
    types::{CharText, DocGold, Mention, MentionRole, TextSpan},
    Result,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[derive(Deserialize)]
struct Review {
    doc: String,
    sha256: String,
    rows: Vec<Observation>,
}
#[derive(Deserialize)]
struct Observation {
    index: usize,
    auth: usize,
    #[serde(default)]
    lookup: Vec<Lookup>,
    #[serde(default)]
    speaker: Vec<TextSpan>,
    status: Option<Status>,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Partial,
    Layout,
    Uncertain,
}
#[derive(Deserialize)]
struct Lookup {
    kind: String,
    parts: Vec<TextSpan>,
}

#[derive(Default)]
struct Count {
    rows: usize,
    partial: usize,
    layout: usize,
    uncertain: usize,
    extra: usize,
    keys: usize,
    whole: usize,
    single: usize,
    inside: usize,
    one_range: usize,
    speakers: usize,
}

impl Count {
    fn observe(&mut self, row: &Observation) {
        self.rows += 1;
        self.speakers += usize::from(!row.speaker.is_empty());
        self.extra += row.lookup.len().saturating_sub(1);
        match row.status {
            Some(Status::Partial) => self.partial += 1,
            Some(Status::Layout) => self.layout += 1,
            Some(Status::Uncertain) => self.uncertain += 1,
            None => (),
        }
    }
    fn add(&mut self, src: &CharText, m: &Mention, parts: &[TextSpan]) {
        self.keys += 1;
        let contains =
            |field: &TextSpan, part: &TextSpan| field.start <= part.start && field.end >= part.end;
        if let [part] = parts {
            let fields = [m.name.as_ref(), m.cite.as_ref()];
            self.whole += usize::from(fields.contains(&Some(part)));
            self.single += usize::from(fields.into_iter().flatten().any(|f| contains(f, part)));
        }
        self.inside += usize::from(
            parts
                .iter()
                .all(|p| m.fields().into_iter().flatten().any(|f| contains(f, p))),
        );
        // Generous upper bound. Even punctuation between the parts can be
        // swallowed by the proposed single span. Never use this for scoring.
        self.one_range += usize::from(parts.windows(2).all(|p| {
            !src.slice(p[0].end, p[1].start)
                .unwrap()
                .chars()
                .any(char::is_alphanumeric)
        }));
    }
    fn print(&self, label: &str) {
        println!(
            "{label}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.rows,
            self.partial,
            self.layout,
            self.uncertain,
            self.extra,
            self.keys,
            self.whole,
            self.single,
            self.inside,
            self.one_range,
            self.speakers
        );
    }
}

fn validate(g: &DocGold, t: &CharText, review: &Review) -> Result<()> {
    g.check_source(t, &sha256_hex(t.text.as_bytes()))?;
    let expected = g
        .mentions
        .iter()
        .enumerate()
        .filter(|(_, m)| !m.internal && m.role == MentionRole::Src)
        .map(|(i, _)| i);
    if g.sha256 != review.sha256 || !expected.eq(review.rows.iter().map(|r| r.index)) {
        return Err(format!(
            "{}: review needs the complete set of external source rows in source-file order",
            g.doc
        )
        .into());
    }
    for obs in &review.rows {
        let m = &g.mentions[obs.index];
        let valid = |p: &TextSpan| p.start < p.end && t.slice(p.start, p.end) == Some(&p.text);
        if m.auth != Some(obs.auth)
            || obs.status.is_some() != obs.lookup.is_empty()
            || !obs.speaker.iter().all(valid)
            || obs.lookup.iter().any(|key| {
                key.kind.is_empty()
                    || key.parts.is_empty()
                    || !key.parts.iter().all(valid)
                    || key.parts.windows(2).any(|pair| pair[0].end > pair[1].start)
            })
        {
            return Err(format!(
                "{} row {}: review differs from the source or authority",
                g.doc, obs.index
            )
            .into());
        }
    }
    Ok(())
}

pub(super) fn run(root: &Path, out: &Path) -> Result<()> {
    let mut total = Count::default();
    let mut families = BTreeMap::<String, Count>::new();
    let mut seen = BTreeSet::new();
    println!("group\trows\tpartial\tlayout\tuncertain\textra\tlookups\twhole_name_or_cite\tone_subspan\tparts_in_fields\tone_range\tspeakers");
    for review in read_jsonl::<Review>(&out.join("requirements.jsonl"))? {
        let j = review.doc.split_once('-').ok_or("missing group")?.0;
        if !seen.insert(j.to_owned()) {
            return Err(format!("duplicate group {j}").into());
        }
        let g = read_jsonl::<DocGold>(&root.join(format!("gold/version2/{j}.jsonl")))?
            .into_iter()
            .find(|g| g.doc == review.doc)
            .ok_or("unknown document")?;
        let src = CharText::new(fs::read_to_string(
            root.join(format!("text/{}.txt", g.doc)),
        )?);
        validate(&g, &src, &review)?;
        let mut group = Count::default();
        for obs in &review.rows {
            let m = &g.mentions[obs.index];
            group.observe(obs);
            total.observe(obs);
            for k in &obs.lookup {
                group.add(&src, m, &k.parts);
                total.add(&src, m, &k.parts);
                families
                    .entry(k.kind.clone())
                    .or_default()
                    .add(&src, m, &k.parts);
            }
        }
        group.print(j)
    }
    if seen
        != super::corpus::jurisdiction_files(&root.join("gold/version2"))?
            .into_keys()
            .collect()
    {
        return Err("missing group in review".into());
    }
    total.print("all");
    println!("basis\tlookups\twhole_name_or_cite\tone_subspan\tparts_in_fields\tone_range");
    for (kind, c) in families {
        println!(
            "{kind}\t{}\t{}\t{}\t{}\t{}",
            c.keys, c.whole, c.single, c.inside, c.one_range
        )
    }
    Ok(())
}
