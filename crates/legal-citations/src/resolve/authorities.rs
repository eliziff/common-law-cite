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
    let position_of = citations
        .iter()
        .enumerate()
        .map(|(position, citation)| (citation.index, position))
        .collect::<HashMap<_, _>>();
    let mut parent = (0..citations.len()).collect::<Vec<_>>();
    fn find(parent: &mut [usize], mut node: usize) -> usize {
        while parent[node] != node {
            parent[node] = parent[parent[node]];
            node = parent[node];
        }
        node
    }
    fn union(parent: &mut [usize], left: usize, right: usize) {
        let (left, right) = (find(parent, left), find(parent, right));
        if left != right {
            let (low, high) = if left < right { (left, right) } else { (right, left) };
            parent[high] = low;
        }
    }
    let source_parts = resolutions
        .iter()
        .filter_map(|resolution| resolution.source_part.map(|source| (resolution.index, source)))
        .collect::<HashMap<_, _>>();
    let member = |citation: &Citation| match citation.form {
        Form::Full => true,
        Form::Unknown => false,
        _ => citation.antecedent.is_some() || source_parts.contains_key(&citation.index),
    };
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for (position, citation) in citations.iter().enumerate() {
        if !member(citation) {
            continue;
        }
        if citation.form == Form::Full && !citation.is_ambiguous() {
            if let Some(&group) = citation
                .parallel_group
                .as_ref()
                .and_then(|group| position_of.get(group))
                .filter(|&&position| !citations[position].is_ambiguous())
            {
                union(&mut parent, position, group);
            }
            let identity = citation.key.clone();
            if let Some(identity) = identity {
                match by_key.get(&identity) {
                    Some(&other) => union(&mut parent, position, other),
                    None => {
                        by_key.insert(identity, position);
                    }
                }
            }
        } else if let Some(&target) = citation
            .antecedent
            .as_ref()
            .and_then(|antecedent| position_of.get(antecedent))
            .filter(|&&position| !citations[position].is_ambiguous())
        {
            union(&mut parent, position, target);
        }
    }
    for (left, right) in links {
        if let (Some(&left), Some(&right)) = (position_of.get(left), position_of.get(right)) {
            union(&mut parent, left, right);
        }
    }
    let mut by_source: HashMap<usize, usize> = HashMap::new();
    for (index, source) in &source_parts {
        if let Some(&position) = position_of
            .get(index)
            .filter(|&&position| !citations[position].is_ambiguous())
        {
            match by_source.get(source) {
                Some(&other) => union(&mut parent, position, other),
                None => {
                    by_source.insert(*source, position);
                }
            }
        }
    }
    let mut clusters: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut cluster_of: HashMap<usize, usize> = HashMap::new();
    for (position, citation) in citations.iter().enumerate() {
        if !member(citation) {
            continue;
        }
        let root = find(&mut parent, position);
        let slot = *cluster_of.entry(root).or_insert_with(|| {
            clusters.push((position, Vec::new()));
            clusters.len() - 1
        });
        clusters[slot].1.push(citation.index);
    }
    clusters.sort_by_key(|(first, _)| *first);
    clusters.into_iter().map(|(_, members)| members).collect()
}
