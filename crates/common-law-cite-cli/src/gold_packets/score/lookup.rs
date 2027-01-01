//! The expected identifiers are source spans in gold. Neither the wording
//! of a mention nor its position relative to other mentions determines them.
use super::{ authority_type_label, occurrences, Citation, DocGold, Form, MentionRole, RoleRecallStats, SourceRole };
use common_law_cite::model::Authority;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Default, Serialize)]
pub(super) struct Report {
    by_identifier: BTreeMap<String, Breakdown>,
    case_style: RoleRecallStats,
    sources_with_identifiers: usize,
    sources_without_identifiers: BTreeMap<&'static str, RoleRecallStats>,
    references_by_fields: BTreeMap<String, RoleRecallStats>,
}

#[derive(Default, Serialize)]
struct Breakdown {
    exact: RoleRecallStats,
    by_role: BTreeMap<SourceRole, RoleRecallStats>,
    wrong_authority_type: usize,
    marked_short: usize,
}

const FIELDS: [&str; 4] = ["name", "body", "pinpoint", "definition"];

pub(super) fn field_list(fields: [bool; 4]) -> String {
    FIELDS.into_iter().zip(fields).filter_map(|(name, set)| set.then_some(name)).collect::<Vec<_>>().join("+")
}

impl Report {
    pub(super) fn record(&mut self, doc: &DocGold, preds: &[Citation], pairs: &[Option<usize>]) {
        let (mut spans, mut styles) = (HashMap::new(), HashSet::new());
        for p in preds {
            if let Some(n) = p.name.as_ref() { styles.insert((n.start, n.end)); }
            let core = p.core();
            spans.entry((core.start, core.end, core.text.as_str())).or_insert(p);
        }
        for (i, m) in occurrences(&doc.mentions) {
            match m.role {
                MentionRole::Ref => {
                    self.references_by_fields.entry(field_list(m.fields().map(|s| s.is_some()))).or_default().add(pairs[i].is_some());
                    continue;
                }
                MentionRole::Toa | MentionRole::SelfHeader => continue,
                MentionRole::Src => {}
            }
            let kind = authority_type_label(doc, m);
            if let Some(n) = m.name.as_ref().filter(|_| kind == "case") { self.case_style.add(styles.remove(&(n.start, n.end))); }
            if m.identifiers.is_empty() {
                self.sources_without_identifiers.entry(kind).or_default().add(pairs[i].is_some());
                continue;
            }
            self.sources_with_identifiers += 1;
            for id in &m.identifiers {
                let p = spans.remove(&(id.span.start, id.span.end, id.span.text.as_str()));
                let stats = self.by_identifier.entry(id.kind.clone()).or_default();
                stats.exact.add(p.is_some());
                if let Some(role) = m.source_role { stats.by_role.entry(role).or_default().add(p.is_some()); }
                if let Some(p) = p {
                    let predicted = match p.authority {
                        Authority::Case => "case", a if a.is_legislation() => "leg",
                        Authority::Unknown => "unknown", _ => "sec",
                    };
                    stats.wrong_authority_type += usize::from(predicted != kind);
                    stats.marked_short += usize::from(p.form == Form::Short);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common_law_cite::model::Span;

    fn prediction(text: &str) -> Citation {
        let s = Span { start: 0, end: text.chars().count(), text: text.into() };
        Citation { extent: s.clone(), cite: Some(s), ..Default::default() }
    }
    fn gold(auths: serde_json::Value, mentions: serde_json::Value) -> DocGold {
        serde_json::from_value(serde_json::json!({"doc":"test","sha256":"","authorities":auths,"mentions":mentions})).unwrap()
    }

    #[test]
    fn identifier_matching_is_exact_and_typed() {
        let d1 = gold(serde_json::json!({"1":"leg","2":"case"}), serde_json::json!([
            {"role":"src","auth":1,"internal":false,"cite":{"start":0,"end":18,"text":"Cap. 4 sub. leg. A"},
             "identifiers":[{"kind":"chapter","start":0,"end":18,"text":"Cap. 4 sub. leg. A"}]},
            {"role":"src","auth":2,"internal":false,"cite":{"start":21,"end":33,"text":"700 F.3d 297"}}
        ]));
        let mut r1 = Report::default();
        for v in ["Cap. 4", "Cap. 4 sub. leg. A"] { r1.record(&d1, &[prediction(v)], &[None, None]); }
        let ch = &r1.by_identifier["chapter"];
        assert_eq!(((ch.exact.gold, ch.exact.recalled), r1.by_identifier.len(), r1.sources_without_identifiers["case"].gold),
            ((2, 1), 1, 2));
        let d2 = gold(serde_json::json!({"1":"case"}), serde_json::json!([
            {"role":"src","auth":1,"internal":false,"cite":{"start":0,"end":22,"text":"C-485/20, EU:C:2022:85"},
             "identifiers":[{"kind":"docket","start":0,"end":8,"text":"C-485/20"},
                {"kind":"ecli","start":10,"end":22,"text":"EU:C:2022:85"}]}
        ]));
        let mut r2 = Report::default();
        r2.record(&d2, &[prediction("C-485/20, EU:C:2022:85"), prediction("C-485/20")], &[None]);
        assert_eq!((r2.by_identifier["docket"].exact.recalled, r2.by_identifier["ecli"].exact.recalled, r2.sources_with_identifiers),
            (1, 0, 1));
    }
}
