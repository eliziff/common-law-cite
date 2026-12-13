use super::{
    corpus::read_jsonl,
    types::{DocGold, Mention, MentionRole, TextSpan},
};
use std::{collections::BTreeMap, path::Path};

// Authority numbers are arbitrary within each document. Number by first mention,
// including forward references, before comparing the complete ordered labels.
pub(super) fn canonicalize(row: &mut DocGold) -> Result<(), String> {
    row.model = None;
    for m in &mut row.mentions {
        m.internal = false;
    }
    let mut ids = BTreeMap::new();
    for id in row.mentions.iter().filter_map(|m| m.auth) {
        let next = ids.len();
        ids.entry(id).or_insert(next);
    }
    let renumber = |id: usize| {
        ids.get(&id)
            .copied()
            .ok_or_else(|| format!("{}: authority {id} has no mention", row.doc))
    };
    for m in &mut row.mentions {
        m.auth = m.auth.map(renumber).transpose()?;
        for link in &mut m.hist {
            link.of = link.of.map(renumber).transpose()?;
        }
    }
    row.authorities = std::mem::take(&mut row.authorities)
        .into_iter()
        .map(|(id, kind)| renumber(id).map(|key| (key, kind)))
        .collect::<Result<_, _>>()?;
    Ok(())
}

// A standalone pinpoint and its source can represent one annotated citation.
// Require both exact spans and the same known authority on the split side.
fn split_matches(joined: &Mention, split: &[Mention], full: bool) -> bool {
    let [first, second, ..] = split else {
        return false;
    };
    let (pin, source) = if first.pin.is_some() {
        (first, second)
    } else {
        (second, first)
    };
    joined.auth.is_some()
        && source.auth.is_some()
        && pin.auth == source.auth
        && pin.role == MentionRole::Ref
        && pin.quoted == source.quoted
        && pin.hist.is_empty()
        && pin.name.is_none()
        && pin.cite.is_none()
        && pin.short.is_none()
        && pin.pin.is_some()
        && pin.pin == joined.pin
        && source.pin.is_none()
        && (source.name.is_some() || source.cite.is_some())
        && source.name == joined.name
        && source.cite.as_ref().map(TextSpan::body) == joined.cite.as_ref().map(TextSpan::body)
        && source.short == joined.short
        && (!full
            || (source.auth == joined.auth
                && source.role == joined.role
                && source.quoted == joined.quoted
                && source.hist == joined.hist))
}

// Return the number of rows consumed on each side. No synthesized spans or
// changes to the reference set, and no row can satisfy a second comparison.
pub(super) fn matching_prefix(
    gold: &[Mention],
    candidate: &[Mention],
    full: bool,
) -> Option<(usize, usize)> {
    let (g, c) = (gold.first()?, candidate.first()?);
    let same = g.name == c.name
        && g.cite.as_ref().map(TextSpan::body) == c.cite.as_ref().map(TextSpan::body)
        && g.pin == c.pin
        && g.short == c.short
        && (!full || (g.role == c.role && g.auth == c.auth && g.quoted == c.quoted && g.hist == c.hist));
    if same {
        Some((1, 1))
    } else if split_matches(c, gold, full) {
        Some((2, 1))
    } else if split_matches(g, candidate, full) {
        Some((1, 2))
    } else {
        None
    }
}

fn common_prefix(gold: &[Mention], candidate: &[Mention]) -> (usize, usize) {
    let (mut i, mut j) = (0, 0);
    while let Some((g, c)) = matching_prefix(&gold[i..], &candidate[j..], true) {
        i += g;
        j += c;
    }
    (i, j)
}

pub(super) fn agrees(gold: &DocGold, candidate: &DocGold) -> bool {
    gold.doc == candidate.doc
        && gold.sha256 == candidate.sha256
        && gold.authorities == candidate.authorities
        && common_prefix(&gold.mentions, &candidate.mentions)
            == (gold.mentions.len(), candidate.mentions.len())
}

fn documents(path: &Path) -> Result<BTreeMap<String, DocGold>, String> {
    let mut docs = BTreeMap::new();
    for row in read_jsonl::<DocGold>(path)? {
        if let Some(duplicate) = docs.insert(row.doc.clone(), row) {
            return Err(format!("{}: duplicate {}", path.display(), duplicate.doc));
        }
    }
    Ok(docs)
}

pub(super) fn run(reference: &Path, candidate: &Path) -> Result<bool, String> {
    let mut expected = documents(reference)?;
    if expected.is_empty() {
        return Err("empty reference set".into());
    }
    let mut actual = documents(candidate)?;
    let mut exact = 0;
    for (id, doc) in &mut expected {
        let mut candidate = actual.remove(id);
        if let Some(other) = &mut candidate {
            other.mentions.retain(|m| !doc.internal_mention(m));
            other.prune_types();
            canonicalize(other)?;
        }
        doc.retain_external();
        canonicalize(doc)?;
        match candidate {
            None => println!("{id} missing"),
            Some(other) if other.sha256 != doc.sha256 => println!("{id} source hash differs"),
            Some(other) if agrees(doc, &other) => {
                exact += 1;
                println!("{id} exact");
            }
            Some(other) => {
                let (first, next) = common_prefix(&doc.mentions, &other.mentions);
                if (first, next) == (doc.mentions.len(), other.mentions.len()) {
                    println!("{id} authority types differ");
                } else {
                    println!(
                        "{id} first difference at mention {} ({} expected, {} received)",
                        first + 1,
                        doc.mentions.len(),
                        other.mentions.len()
                    );
                }
            }
        }
    }
    for id in actual.keys() {
        println!("{id} unexpected");
    }
    println!(
        "{exact}/{} exact documents, {} unexpected",
        expected.len(),
        actual.len()
    );
    Ok(exact == expected.len() && actual.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gold_controls_exclusions_even_when_the_same_authority_is_cited_formally() {
        let mut doc: DocGold = serde_json::from_value(serde_json::json!({
            "doc":"test","sha256":"abc","authorities":{"1":"case","2":"rec"},
            "mentions":[
                {"role":"src","internal":false,"auth":1,"cite":{"start":0,"end":11,"text":"2016 SCC 27"}},
                {"role":"ref","internal":true,"auth":1,"name":{"start":13,"end":26,"text":"that decision"}},
                {"role":"src","internal":true,"auth":2,"name":{"start":28,"end":34,"text":"letter"}}
            ]
        })).unwrap();
        assert!(doc.internal_at(13, 26));
        assert!(!doc.internal_at(0, 26));
        assert!(!doc.internal_at(25, 32));
        assert!(!doc.internal_at(40, 44));
        let mut prediction = doc.mentions[0].clone();
        prediction.internal = true;
        assert!(!doc.internal_mention(&prediction));
        doc.retain_external();
        assert_eq!(doc.mentions.len(), 1);
        assert_eq!(doc.authorities.keys().copied().collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn attached_and_separate_pinpoints_agree_only_for_the_same_authority() {
        let mut split: DocGold = serde_json::from_value(serde_json::json!({
            "doc":"test","sha256":"abc","authorities":{"9":"leg"},
            "mentions":[
                {"role":"ref","internal":false,"auth":9,"pin":{"start":0,"end":8,"text":"Rule 109"}},
                {"role":"src","internal":false,"auth":9,"name":{"start":16,"end":36,"text":"Federal Courts Rules"},
                 "cite":{"start":38,"end":51,"text":"S.O.R./98-106"}}
            ]
        }))
        .unwrap();
        let mut joined = split.clone();
        let pin = joined.mentions.remove(0).pin;
        joined.mentions[0].pin = pin;
        canonicalize(&mut joined).unwrap();
        canonicalize(&mut split).unwrap();
        assert!(agrees(&split, &joined));
        assert!(agrees(&joined, &split));
        assert_eq!(
            matching_prefix(&split.mentions, &joined.mentions, false),
            Some((2, 1))
        );
        let mut wrong = split.clone();
        wrong.mentions[0].auth = Some(1);
        assert!(!agrees(&joined, &wrong));
        assert_eq!(
            matching_prefix(&wrong.mentions, &joined.mentions, false),
            None
        );
        wrong = split.clone();
        wrong.mentions[0].pin.as_mut().unwrap().start += 1;
        assert!(!agrees(&wrong, &joined));
        wrong = split.clone();
        wrong.mentions[0].quoted = true;
        assert!(!agrees(&wrong, &joined));
        wrong = split.clone();
        wrong.mentions.push(split.mentions[0].clone());
        assert!(!agrees(&wrong, &joined));
        let mut later = split.clone();
        later.mentions.swap(0, 1);
        assert!(agrees(&later, &joined));
    }

    #[test]
    fn numbering_is_free_but_link_targets_and_extents_must_match() {
        let row = |first: usize, second: usize| {
            let mut doc: DocGold = serde_json::from_value(serde_json::json!({
                "doc":"test", "sha256":"abc", "authorities":{(first.to_string()):"case", (second.to_string()):"case"},
                "mentions":[
                    {"role":"src","internal":false,"auth":first,"cite":{"start":0,"end":11,"text":"2016 SCC 27"}},
                    {"role":"src","internal":false,"auth":second,"cite":{"start":19,"end":29,"text":"2020 SCC 5"},
                     "hist":[{"of":first,"cue":{"start":13,"end":18,"text":"aff'd"}}]}
                ]
            })).unwrap();
            canonicalize(&mut doc).unwrap();
            doc
        };
        let expected = row(1, 2);
        let mut other = row(8, 3);
        assert_eq!(expected, other);
        other.mentions[1].hist[0].of = other.mentions[1].auth;
        assert_ne!(expected, other);
        let mut shortened = row(8, 3);
        shortened.mentions[0].cite.as_mut().unwrap().end -= 1;
        assert_ne!(expected, shortened);
    }
}
