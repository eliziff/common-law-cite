//! Which data would disappear if we simplified the existing labels?
//! All comparisons use source-checked gold only. No name or citation grammar.
use super::corpus::{jurisdiction_files, read_jsonl, sha256_hex};
use super::types::{AuthorityType, CharText, DocGold, MentionRole};
use super::Result;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

#[derive(Default, Serialize)]
struct Profile {
    docs: usize,
    annotations: usize,
    external: usize,
    distinct_field_sets: usize,
    fixed_order_disjoint: usize,
    any_order_disjoint: usize,
    nested_or_disjoint: usize,
    body_before_name: usize,
    locator_before_name: usize,
    locator_inside_body: usize,
    definition_before_name: usize,
    shared_references: usize,
    shared_targets: usize,
    case_authorities: usize,
    case_multiple_rows: usize,
    case_multiple_bodies: usize,
    case_with_and_without_body: usize,
    case_names_shared: usize,
    case_bodies_shared: usize,
    docs_sharing_name: usize,
    docs_sharing_body: usize,
    mixed_scope_authorities: usize,
    authorities: usize,
    reference_before_source: usize,
    table_before_source: usize,
    history_rows: usize,
    quoted_rows: usize,
    identifiers: usize,
    role_labels: usize,
}

impl Profile {
    fn add(&mut self, g: &DocGold) {
        self.docs += 1;
        self.annotations += g.mentions.len();
        let mut scope = HashMap::<usize, (bool, bool)>::new();
        let mut external_sources = HashMap::new();
        // All keys below are document-local. Count only literal agreement.
        // A repeated string cannot tell us whether two forms are parallel.
        let mut cases = HashMap::<usize, (usize, HashSet<Option<&str>>)>::new();
        let mut names = HashMap::<&str, HashSet<usize>>::new();
        let mut bodies = HashMap::<&str, HashSet<usize>>::new();
        for m in &g.mentions {
            if let Some(id) = m.auth {
                let s = scope.entry(id).or_default();
                s.0 |= m.internal;
                s.1 |= !m.internal;
                if !m.internal && m.role == MentionRole::Src {
                    let at = m.primary_envelope().0;
                    let first = external_sources.entry(id).or_insert(at);
                    *first = (*first).min(at);
                    if g.authorities.get(&id) == Some(&AuthorityType::Case) {
                        let (rows, printed) = cases.entry(id).or_default();
                        *rows += 1;
                        printed.insert(m.cite.as_ref().map(|s| s.text.as_str()));
                        if let Some(n) = &m.name {
                            names.entry(&n.text).or_default().insert(id);
                        }
                        if let Some(c) = &m.cite {
                            bodies.entry(&c.text).or_default().insert(id);
                        }
                    }
                }
            }
        }
        self.authorities += scope.len();
        self.case_authorities += cases.len();
        for (rows, mut printed) in cases.into_values() {
            self.case_multiple_rows += usize::from(rows > 1);
            self.case_with_and_without_body +=
                usize::from(printed.remove(&None) && !printed.is_empty());
            self.case_multiple_bodies += usize::from(printed.len() > 1);
        }
        let shared =
            |map: &HashMap<&str, HashSet<usize>>| map.values().filter(|ids| ids.len() > 1).count();
        self.case_names_shared += shared(&names);
        self.case_bodies_shared += shared(&bodies);
        self.docs_sharing_name += usize::from(shared(&names) > 0);
        self.docs_sharing_body += usize::from(shared(&bodies) > 0);
        self.mixed_scope_authorities += scope.values().filter(|p| p.0 && p.1).count();
        let mut occurrences = HashSet::new();
        let mut ref_targets = HashMap::<_, HashSet<usize>>::new();
        for m in g.mentions.iter().filter(|m| !m.internal) {
            self.external += 1;
            self.identifiers += m.identifiers.len();
            self.role_labels += usize::from(m.source_role.is_some());
            let fields = m.fields().map(|s| s.map(|v| (v.start, v.end)));
            if let Some(id) = m.auth {
                if m.role == MentionRole::Ref {
                    ref_targets.entry(fields).or_default().insert(id);
                }
                if external_sources
                    .get(&id)
                    .is_some_and(|pos| m.primary_envelope().1 <= *pos)
                {
                    self.reference_before_source += usize::from(m.role == MentionRole::Ref);
                    self.table_before_source += usize::from(m.role == MentionRole::Toa);
                }
            }
            self.quoted_rows += usize::from(m.quoted);
            self.history_rows += usize::from(!m.hist.is_empty());
            if !occurrences.insert(fields) {
                continue;
            }
            self.distinct_field_sets += 1;
            let [name, body, pin, short] = fields;
            self.body_before_name += usize::from(body.zip(name).is_some_and(|(b, n)| b.0 < n.0));
            self.locator_before_name += usize::from(pin.zip(name).is_some_and(|(p, n)| p.1 <= n.0));
            self.locator_inside_body +=
                usize::from(pin.zip(body).is_some_and(|(p, b)| p.0 > b.0 && p.1 < b.1));
            self.definition_before_name +=
                usize::from(short.zip(name).is_some_and(|(s, n)| s.0 < n.0));
            let mut ranges: Vec<_> = fields.into_iter().flatten().collect();
            let disjoint = |v: &[(usize, usize)]| v.windows(2).all(|w| w[0].1 <= w[1].0);
            self.fixed_order_disjoint += usize::from(disjoint(&ranges));
            ranges.sort_unstable();
            self.any_order_disjoint += usize::from(disjoint(&ranges));
            let crossing = ranges
                .iter()
                .any(|&(a, b)| ranges.iter().any(|&(c, d)| a < c && c < b && b < d));
            self.nested_or_disjoint += usize::from(!crossing);
        }
        for ids in ref_targets.values().filter(|ids| ids.len() > 1) {
            self.shared_references += 1;
            self.shared_targets += ids.len();
        }
    }
}

pub(super) fn run(root: &Path, out: &Path) -> Result<()> {
    let mut all = Profile::default();
    let mut file = BufWriter::new(File::create(out.join("gold.jsonl"))?);
    for (j, path) in jurisdiction_files(&root.join("gold/version2"))? {
        let mut counts = Profile::default();
        for g in read_jsonl::<DocGold>(&path)? {
            let text = CharText::new(fs::read_to_string(
                root.join("text").join(format!("{}.txt", g.doc)),
            )?);
            g.check_source(&text, &sha256_hex(text.text.as_bytes()))?;
            counts.add(&g);
            all.add(&g);
        }
        writeln!(file, "{}", serde_json::json!({"j":j,"counts":counts}))?;
    }
    file.flush()?;
    println!("{}", serde_json::to_string(&all)?);
    Ok(())
}
