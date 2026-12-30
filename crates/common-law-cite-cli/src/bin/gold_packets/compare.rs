use super::{ corpus::read_jsonl, types::{DocGold, Mention, MentionRole, TextSpan} };
use std::{collections::BTreeMap, path::Path};

// Number authorities by first mention (including forward references) before comparing.
pub(super) fn canonicalize(row: &mut DocGold) -> Result<(), String> {
    row.model = None;
    for m in &mut row.mentions { m.internal = false; }
    let mut ids = BTreeMap::new();
    for id in row.mentions.iter().filter_map(|m| m.auth) {
        let next = ids.len();
        ids.entry(id).or_insert(next);
    }
    let renumber = |id: usize| ids.get(&id).copied().ok_or_else(|| format!("{}: authority {id} has no mention", row.doc));
    for m in &mut row.mentions {
        m.auth = m.auth.map(renumber).transpose()?;
        for link in &mut m.hist { link.of = link.of.map(renumber).transpose()?; }
    }
    row.authorities = std::mem::take(&mut row.authorities).into_iter()
        .map(|(id, kind)| renumber(id).map(|key| (key, kind))).collect::<Result<_, _>>()?;
    Ok(())
}

fn cite_body_opt(span: &Option<TextSpan>) -> Option<(usize, usize, &str)> { span.as_ref().map(TextSpan::body) }

fn meta_agree(a: &Mention, b: &Mention, full: bool) -> bool {
    a.name == b.name && cite_body_opt(&a.cite) == cite_body_opt(&b.cite) && a.short == b.short
        && (!full || (a.role == b.role && a.auth == b.auth && a.quoted == b.quoted && a.hist == b.hist))
}

fn fields_agree(a: &Mention, b: &Mention, full: bool) -> bool { a.pin == b.pin && meta_agree(a, b, full) }

// A standalone pinpoint and its source may represent one citation with matching spans and authority.
fn split_matches(joined: &Mention, split: &[Mention], full: bool) -> bool {
    let [first, second, ..] = split else { return false };
    let (pin, source) = if first.pin.is_some() { (first, second) } else { (second, first) };
    joined.auth.is_some() && source.auth.is_some() && pin.auth == source.auth && pin.role == MentionRole::Ref
        && pin.quoted == source.quoted && pin.hist.is_empty() && pin.name.is_none() && pin.cite.is_none()
        && pin.short.is_none() && pin.pin.is_some() && pin.pin == joined.pin && source.pin.is_none()
        && (source.name.is_some() || source.cite.is_some()) && meta_agree(source, joined, full)
}

// Return rows consumed on each side without synthesizing spans or mutating reference rows.
pub(super) fn matching_prefix(gold: &[Mention], candidate: &[Mention], full: bool) -> Option<(usize, usize)> {
    let (g, c) = (gold.first()?, candidate.first()?);
    if fields_agree(g, c, full) { Some((1, 1)) } else if split_matches(c, gold, full) { Some((2, 1)) }
    else if split_matches(g, candidate, full) { Some((1, 2)) } else { None }
}

fn common_prefix(gold: &[Mention], candidate: &[Mention]) -> (usize, usize) {
    let (mut i, mut j) = (0, 0);
    while let Some((g, c)) = matching_prefix(&gold[i..], &candidate[j..], true) { (i, j) = (i + g, j + c); }
    (i, j)
}

pub(super) fn agrees(gold: &DocGold, candidate: &DocGold) -> bool {
    gold.doc == candidate.doc && gold.sha256 == candidate.sha256 && gold.authorities == candidate.authorities
        && common_prefix(&gold.mentions, &candidate.mentions) == (gold.mentions.len(), candidate.mentions.len())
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
    if expected.is_empty() { return Err("empty reference set".into()); }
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
            Some(other) if agrees(doc, &other) => { exact += 1; println!("{id} exact"); }
            Some(other) if common_prefix(&doc.mentions, &other.mentions) == (doc.mentions.len(), other.mentions.len()) =>
                println!("{id} authority types differ"),
            Some(other) => {
                let first = common_prefix(&doc.mentions, &other.mentions).0;
                println!("{id} first difference at mention {} ({} expected, {} received)", first + 1, doc.mentions.len(), other.mentions.len());
            }
        }
    }
    for id in actual.keys() { println!("{id} unexpected"); }
    println!("{exact}/{} exact documents, {} unexpected", expected.len(), actual.len());
    Ok(exact == expected.len() && actual.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn gold(authorities: Value, mentions: Value) -> DocGold {
        serde_json::from_value(json!({"doc":"test","sha256":"abc","authorities":authorities,"mentions":mentions})).unwrap()
    }

    #[test]
    fn exclusions_pinpoints_and_canonical_numbering() {
        let mut doc = gold(json!({"1":"case","2":"rec"}), json!([
            {"role":"src","internal":false,"auth":1,"cite":{"start":0,"end":11,"text":"2016 SCC 27"}},
            {"role":"ref","internal":true,"auth":1,"name":{"start":13,"end":26,"text":"that decision"}},
            {"role":"src","internal":true,"auth":2,"name":{"start":28,"end":34,"text":"letter"}}
        ]));
        assert!(doc.internal_at(13, 26) && !doc.internal_at(0, 26) && !doc.internal_at(25, 32) && !doc.internal_at(40, 44));
        let mut pred = doc.mentions[0].clone();
        pred.internal = true;
        assert!(!doc.internal_mention(&pred));
        doc.retain_external();
        assert_eq!((doc.mentions.len(), doc.authorities.keys().copied().collect::<Vec<_>>()), (1, vec![1]));
        let mut split = gold(json!({"9":"leg"}), json!([
            {"role":"ref","internal":false,"auth":9,"pin":{"start":0,"end":8,"text":"Rule 109"}},
            {"role":"src","internal":false,"auth":9,"name":{"start":16,"end":36,"text":"Federal Courts Rules"},
             "cite":{"start":38,"end":51,"text":"S.O.R./98-106"}}
        ]));
        let mut joined = split.clone();
        let pin = joined.mentions.remove(0).pin;
        joined.mentions[0].pin = pin;
        canonicalize(&mut joined).unwrap();
        canonicalize(&mut split).unwrap();
        assert!(agrees(&split, &joined) && agrees(&joined, &split));
        assert_eq!(matching_prefix(&split.mentions, &joined.mentions, false), Some((2, 1)));
        let mut wrong = split.clone();
        wrong.mentions[0].auth = Some(1);
        assert!(!agrees(&joined, &wrong) && matching_prefix(&wrong.mentions, &joined.mentions, false).is_none());
        let mut bad_start = split.clone();
        bad_start.mentions[0].pin.as_mut().unwrap().start += 1;
        let mut quoted = split.clone();
        quoted.mentions[0].quoted = true;
        let mut extra = split.clone();
        extra.mentions.push(split.mentions[0].clone());
        assert!(!agrees(&bad_start, &joined) && !agrees(&quoted, &joined) && !agrees(&extra, &joined));
        let mut later = split;
        later.mentions.swap(0, 1);
        assert!(agrees(&later, &joined));
        let mk_hist = |a: usize, b: usize| {
            let mut d = gold(json!({a.to_string():"case", b.to_string():"case"}), json!([
                {"role":"src","internal":false,"auth":a,"cite":{"start":0,"end":11,"text":"2016 SCC 27"}},
                {"role":"src","internal":false,"auth":b,"cite":{"start":19,"end":29,"text":"2020 SCC 5"},
                 "hist":[{"of":a,"cue":{"start":13,"end":18,"text":"aff'd"}}]}]));
            canonicalize(&mut d).unwrap();
            d
        };
        let (expected, mut other, mut shortened) = (mk_hist(1, 2), mk_hist(8, 3), mk_hist(8, 3));
        assert_eq!(expected, other);
        other.mentions[1].hist[0].of = other.mentions[1].auth;
        shortened.mentions[0].cite.as_mut().unwrap().end -= 1;
        assert!(expected != other && expected != shortened);
    }
}
