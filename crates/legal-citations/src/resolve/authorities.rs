//! Authority clustering by key, parallel group, antecedent, and source part.

use super::Resolution;
use crate::model::{Citation, Form};
use std::collections::HashMap;

/// Cluster citations by authority: the shape eyecite's `resolve_citations`
/// returns. Each cluster lists citation indices in document order; clusters
/// are ordered by their first citation. Unresolved short forms, supra, ibid,
/// references and unknown citations belong to no cluster.
///
/// Full citations merge when they share a parallel group or a key (see
/// [`crate::key`]), so the same authority cited differently merges: `2015 SCC
/// 5` in one note and `[2015] 1 SCR 331` in another join when either appears
/// as a parallel pair anywhere in the document.
pub fn authorities(citations: &[Citation]) -> Vec<Vec<usize>> {
    // Citations built by hand carry no identity yet: they are identified as extraction identifies its own.
    let mut citations = citations.to_vec();
    citations
        .iter_mut()
        .filter(|citation| citation.key.is_none())
        .for_each(|citation| crate::key::identify(citation, true));
    authorities_with_resolutions(&citations, &[], &[])
}

pub(crate) fn authorities_with_resolutions(
    citations: &[Citation],
    links: &[(usize, usize)],
    resolutions: &[Resolution],
) -> Vec<Vec<usize>> {
    cluster_authorities(citations, links, resolutions, true)
}

pub(crate) fn full_clusters(citations: &[Citation], links: &[(usize, usize)]) -> Vec<Vec<usize>> {
    cluster_authorities(citations, links, &[], false)
}

fn find_root(parent: &mut [usize], mut node: usize) -> usize {
    while parent[node] != node {
        parent[node] = parent[parent[node]];
        node = parent[node];
    }
    node
}

fn union(parent: &mut [usize], left: usize, right: usize) {
    let (left, right) = (find_root(parent, left), find_root(parent, right));
    if left != right {
        let (low, high) = if left < right { (left, right) } else { (right, left) };
        parent[high] = low;
    }
}

fn union_first<K: Eq + std::hash::Hash>(
    map: &mut HashMap<K, usize>,
    key: K,
    parent: &mut [usize],
    position: usize,
) {
    match map.entry(key) {
        std::collections::hash_map::Entry::Occupied(entry) => union(parent, position, *entry.get()),
        std::collections::hash_map::Entry::Vacant(entry) => {
            entry.insert(position);
        }
    }
}

fn four_digit_year(word: &str, min: u16) -> Option<u16> {
    (word.len() == 4)
        .then(|| word.parse::<u16>().ok())
        .flatten()
        .filter(|year| (min..=2099).contains(year))
}

fn citation_raw_text(citation: &Citation) -> &str {
    citation.style.as_ref().map(|s| s.text.as_str()).unwrap_or(citation.span.text.as_str())
}

/// Normalized core string when it carries a non-year number (so volume-only `[2013] eKLR` doesn't collide).
fn numbered_core_key(text: &str) -> Option<String> {
    let norm = legal_text::folded_words(text).join(" ");
    (norm.len() >= 8
        && norm.split(' ').any(|w| w.bytes().any(|c| c.is_ascii_digit()) && four_digit_year(w, 1500).is_none()))
        .then_some(norm)
}

fn cluster_authorities(
    citations: &[Citation],
    links: &[(usize, usize)],
    resolutions: &[Resolution],
    link_early_refs: bool,
) -> Vec<Vec<usize>> {
    let contiguous = citations.iter().enumerate().all(|(position, citation)| citation.index == position);
    let position_map: Option<HashMap<usize, usize>> = (!contiguous).then(|| {
        citations
            .iter()
            .enumerate()
            .map(|(position, citation)| (citation.index, position))
            .collect()
    });
    let position_of = |index: usize| -> Option<usize> {
        match &position_map {
            None => (index < citations.len()).then_some(index),
            Some(map) => map.get(&index).copied(),
        }
    };
    let mut parent = (0..citations.len()).collect::<Vec<_>>();
    let source_parts = resolutions
        .iter()
        .filter_map(|resolution| resolution.source_part.map(|source| (resolution.index, source)))
        .collect::<HashMap<_, _>>();
    let member = |citation: &Citation| match citation.form {
        Form::Full => true,
        Form::Unknown => false,
        _ => citation.antecedent.is_some() || source_parts.contains_key(&citation.index),
    };
    let mut by_key: HashMap<&str, usize> = HashMap::new();
    let mut by_leg_title: HashMap<(crate::model::Authority, String), usize> = HashMap::new();
    let mut by_leg_title_year: HashMap<(crate::model::Authority, String, u16), Vec<usize>> = HashMap::new();
    let mut definitions: HashMap<_, Vec<usize>> = HashMap::new();
    let mut by_case_core: HashMap<String, usize> = HashMap::new();
    let mut by_case_style: HashMap<Vec<String>, Vec<usize>> = HashMap::new();
    let mut by_full_style_exact: HashMap<(crate::model::Authority, Vec<String>), Vec<usize>> = HashMap::new();
    let mut by_work_prefix: HashMap<(crate::model::Authority, String), usize> = HashMap::new();
    let mut record_full_style = |auth: crate::model::Authority, sw: Vec<String>, pos: usize| {
        if link_early_refs && sw.len() >= 2 {
            by_full_style_exact.entry((auth, sw)).or_default().push(pos);
        }
    };
    for (position, citation) in citations.iter().enumerate() {
        if !member(citation) { continue; }
        if citation.form == Form::Full && !citation.is_ambiguous() {
            if let Some(group) = citation.parallel_group.and_then(position_of).filter(|&p| !citations[p].is_ambiguous()) {
                union(&mut parent, position, group);
            }
            if let Some(identity) = citation.key.as_deref() {
                union_first(&mut by_key, identity, &mut parent, position);
            } else if citation.authority == crate::model::Authority::Case {
                if let Some(norm) = numbered_core_key(&citation.span.text) {
                    union_first(&mut by_case_core, norm, &mut parent, position);
                }
            } else if matches!(
                citation.authority,
                crate::model::Authority::Book
                    | crate::model::Authority::BookChapter
                    | crate::model::Authority::Journal
                    | crate::model::Authority::GovernmentDocument
                    | crate::model::Authority::ParliamentaryPaper
                    | crate::model::Authority::Treaty
            ) {
                let norm = legal_text::folded_words(citation_raw_text(citation).split('(').next().unwrap_or_default()).join(" ");
                if norm.len() >= 16 && norm.split_whitespace().count() >= 4 {
                    union_first(&mut by_work_prefix, (citation.authority, norm), &mut parent, position);
                } else if matches!(
                    citation.authority,
                    crate::model::Authority::GovernmentDocument
                        | crate::model::Authority::ParliamentaryPaper
                        | crate::model::Authority::Treaty
                ) {
                    if let Some(core) = numbered_core_key(&citation.span.text) {
                        union_first(&mut by_work_prefix, (citation.authority, core), &mut parent, position);
                    }
                }
            } else if citation.authority == crate::model::Authority::Webpage {
                let url = citation.span.text.trim().trim_end_matches(['.', ',', ';', ')', '>']).to_ascii_lowercase();
                if url.starts_with("http://") || url.starts_with("https://") {
                    union_first(&mut by_work_prefix, (citation.authority, url), &mut parent, position);
                }
            }
            if citation.authority == crate::model::Authority::Case {
                if let Some(style) = citation.style.as_ref() {
                    let maybe_clusterable = citation.format != Some(crate::Format::Docket)
                        && (style.text.as_bytes().windows(3).any(|w| {
                            matches!(w[1], b'v' | b'V') && !w[0].is_ascii_alphanumeric() && !w[2].is_ascii_alphanumeric()
                        }) || crate::metadata::single_party(&style.text));
                    if link_early_refs || maybe_clusterable {
                        let sw = super::names::words(&style.text);
                        // A docket can identify a different order between the same parties.
                        // Only a shared key, core or printed parallel links it to a report.
                        let clusterable_style = (sw.len() >= 3 && sw.iter().any(|w| w == "v"))
                            || (sw.len() >= 2 && crate::metadata::single_party(&style.text));
                        if citation.format != Some(crate::Format::Docket) && clusterable_style {
                            let entry = by_case_style.entry(sw.clone()).or_default();
                            for &other in entry.iter() {
                                if !crate::parallel::distinct(&citations[other], citation) {
                                    union(&mut parent, position, other);
                                }
                            }
                            entry.push(position);
                        }
                        record_full_style(crate::model::Authority::Case, sw, position);
                    }
                }
            }
            if citation.authority.is_legislation() {
                if let Some(short) = citation.explicit_short_name.as_deref() {
                    let title = citation.style.as_ref().unwrap_or(&citation.span);
                    definitions.entry((citation.authority, title.text.as_str(), short)).or_default().push(position);
                }
                if let Some(title) = keyless_legislation_cluster_key(citation) {
                    union_first(&mut by_leg_title, (citation.authority, title), &mut parent, position);
                }
                if let Some((base, yr)) = legislation_title_year_key(citation) {
                    by_leg_title_year.entry((citation.authority, base, yr)).or_default().push(position);
                }
                if let Some(style) = citation.style.as_ref().filter(|_| link_early_refs) {
                    record_full_style(citation.authority, super::names::words(&style.text), position);
                }
            }
        } else if let Some(target) = citation.antecedent.and_then(position_of).filter(|&p| !citations[p].is_ambiguous()) {
            union(&mut parent, position, target);
        }
    }
    // "Labour Relations Act (LRA)" and "Labour Relations Act 66 of 1995
    // (LRA)" name the same enactment only if that definition identifies
    // one numbered version. A shared title alone cannot choose a year.
    for positions in definitions.values().filter(|v| v.len() > 1) {
        let mut numbered = positions.iter().copied().filter(|&i| citations[i].fields.number.is_some());
        let Some(first) = numbered.next() else { continue };
        if numbered.any(|i| find_root(&mut parent, i) != find_root(&mut parent, first)) { continue; }
        for &i in positions {
            if citations[i].format.is_none() && citations[i].key.is_none() && citations[i].fields.year.is_none() {
                union(&mut parent, first, i);
            }
        }
    }
    // Unite numbered and unnumbered citations of the same titled enactment & year
    // (e.g. "National Credit Act 34 of 2005" and "National Credit Act 2005") when
    // no conflicting enactment number shares that title and year.
    for positions in by_leg_title_year.values().filter(|v| v.len() > 1) {
        let mut distinct_numbers = std::collections::HashSet::new();
        for &i in positions {
            if let Some(num) = citations[i].fields.number.as_deref() {
                distinct_numbers.insert(num);
            }
        }
        if distinct_numbers.len() <= 1 {
            let first = positions[0];
            for &i in &positions[1..] {
                union(&mut parent, first, i);
            }
        }
    }
    let linked_early_refs = link_early_references(citations, &mut parent, &by_full_style_exact, &source_parts, link_early_refs);
    for (left, right) in links {
        if let (Some(left), Some(right)) = (position_of(*left), position_of(*right)) {
            union(&mut parent, left, right);
        }
    }
    let mut by_source: HashMap<usize, usize> = HashMap::new();
    for (index, source) in &source_parts {
        if let Some(position) = position_of(*index).filter(|&position| !citations[position].is_ambiguous()) {
            union_first(&mut by_source, *source, &mut parent, position);
        }
    }
    let mut clusters: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut cluster_of: HashMap<usize, usize> = HashMap::new();
    for (position, citation) in citations.iter().enumerate() {
        if !member(citation) && !linked_early_refs.get(position).copied().unwrap_or(false) {
            continue;
        }
        let root = find_root(&mut parent, position);
        let slot = *cluster_of.entry(root).or_insert_with(|| {
            clusters.push((position, Vec::new()));
            clusters.len() - 1
        });
        clusters[slot].1.push(citation.index);
    }
    clusters.sort_by_key(|(first, _)| *first);
    clusters.into_iter().map(|(_, members)| members).collect()
}

/// Link unresolved full-name references (`bare_case_style` / `statute_short_name`) that appear
/// before their full citation (e.g. body-text `Cain v Doyle` before footnote `Cain v Doyle (1946) 72 CLR 409`)
/// when they match a unique full authority cluster in the document.
fn link_early_references(
    citations: &[Citation],
    parent: &mut [usize],
    by_full_style_exact: &HashMap<(crate::model::Authority, Vec<String>), Vec<usize>>,
    source_parts: &HashMap<usize, usize>,
    enabled: bool,
) -> Vec<bool> {
    if !enabled || by_full_style_exact.is_empty() {
        return Vec::new();
    }
    let mut linked = vec![false; citations.len()];
    for (position, citation) in citations.iter().enumerate() {
        if citation.form != Form::Reference
            || citation.antecedent.is_some()
            || source_parts.contains_key(&citation.index)
            || !citation
                .reasons
                .iter()
                .any(|r| matches!(r.as_str(), "bare_case_style" | "statute_short_name"))
        {
            continue;
        }
        let Some(name_text) = citation
            .style
            .as_ref()
            .map(|s| s.text.as_str())
            .or(citation.short_name.as_deref())
        else {
            continue;
        };
        let sw = super::names::words(name_text);
        if sw.len() < 2 {
            continue;
        }
        if let Some(targets) = by_full_style_exact.get(&(citation.authority, sw)) {
            let mut root = None;
            if targets.iter().all(|&t| { let r = find_root(parent, t); *root.get_or_insert(r) == r }) {
                if let Some(r) = root {
                    union(parent, position, r);
                    linked[position] = true;
                }
            }
        }
    }
    linked
}

fn statute_words(citation: &Citation) -> Vec<String> {
    let mut words = legal_text::folded_words(citation_raw_text(citation));
    if words
        .first()
        .is_some_and(|w| matches!(w.as_str(), "the" | "le" | "la" | "l"))
    {
        words.remove(0);
    }
    words
}

/// Strip trailing jurisdiction parenthetical tags (`(Cth)`, `(Can.)`, `(UK)`, `(NSW)`, etc.).
fn strip_trailing_jurisdiction(words: &mut Vec<String>) {
    while words.len() >= 3
        && matches!(
            words.last().map(String::as_str),
            Some("cth" | "can" | "uk" | "us" | "au" | "za" | "my" | "in" | "ke" | "ng" | "ph"
                | "scot" | "wales" | "eng" | "nsw" | "vic" | "qld" | "wa" | "sa" | "tas" | "nt"
                | "nz" | "imp" | "ire" | "hk" | "sg")
        )
    {
        words.pop();
    }
}

fn keyless_legislation_cluster_key(citation: &Citation) -> Option<String> {
    // A shared title cannot override a statute's explicit chapter and revision.
    if citation.key.is_some() {
        return None;
    }
    // Numbered instruments retain their identity across variations in
    // the long title (such as "19th October" and "19 October").
    if let (Some(series), Some(number)) = (&citation.fields.series, &citation.fields.number) {
        return Some(format!("{series} {number}"));
    }
    let mut words = statute_words(citation);
    // Truncate trailing pinpoint / chapter / cap tails (`Section 47`, `s 4`, `Cap 129`, `c T-10`)
    // so repeat full citations of the same statute with different pinpoints cluster together,
    // without mistaking a 4-digit enactment year (`Election Petition Rules 2013`) for a pinpoint.
    if let Some(cut) = words.iter().enumerate().skip(2).find_map(|(i, w)| {
        let next_is_num = words.get(i + 1).is_some_and(|n| {
            n.bytes().next().is_some_and(|b| b.is_ascii_digit()) && four_digit_year(n, 1600).is_none()
        });
        (next_is_num
            && matches!(
                w.as_str(),
                "section" | "sections" | "sec" | "s" | "ss" | "article" | "articles" | "art" | "arts"
                    | "rule" | "rules" | "r" | "rr" | "cap" | "chapter" | "ch" | "part" | "schedule"
            ))
        .then_some(i)
    }) {
        words.truncate(cut);
    }
    strip_trailing_jurisdiction(&mut words);
    if words.is_empty() {
        return None;
    }
    let mut joined = words.join(" ");
    if let (Some(number), Some(year)) = (&citation.fields.number, &citation.fields.year) {
        if citation.style.is_some() {
            return Some(format!("{joined} {number} {year}"));
        }
    }
    if let Some(rest) = joined.strip_prefix("code of civil procedure") {
        joined = format!("civil procedure code{rest}");
    } else if let Some(rest) = joined.strip_prefix("code of criminal procedure") {
        joined = format!("criminal procedure code{rest}");
    }
    if joined.len() < 6 {
        return None;
    }
    let has_digit = joined.bytes().any(|b| b.is_ascii_digit());
    (words.len() >= 2 || has_digit).then_some(joined)
}

/// Normalize `"National Credit Act 34 of 2005"` and `"National Credit Act 2005"` to `("national credit act", 2005)`
/// so numbered and unnumbered citations of the same statute cluster together unless two distinct act numbers exist.
fn legislation_title_year_key(citation: &crate::model::Citation) -> Option<(String, u16)> {
    let mut words = statute_words(citation);
    strip_trailing_jurisdiction(&mut words);
    let year = citation
        .fields
        .year_number
        .and_then(|y| u16::try_from(y).ok())
        .or_else(|| words.last().and_then(|w| four_digit_year(w, 1600)))?;
    if words.last().is_some_and(|w| w.parse::<u16>().ok() == Some(year)) {
        words.pop();
    }
    if words.last().is_some_and(|w| w == "of")
        && words
            .get(words.len().saturating_sub(2))
            .is_some_and(|w| w.bytes().all(|b| b.is_ascii_digit()))
    {
        words.truncate(words.len() - 2);
    }
    let base = words.join(" ");
    (words.len() >= 2 && base.len() >= 10).then_some((base, year))
}
