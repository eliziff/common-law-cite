//! Authority clustering by key, parallel group, antecedent, and source part.

use super::Resolution;
use crate::model::{Authority, Citation, Form};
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

fn unique_root(parent: &mut [usize], iter: impl IntoIterator<Item = usize>) -> Option<usize> {
    let mut only = None;
    for pos in iter {
        let r = find_root(parent, pos);
        if *only.get_or_insert(r) != r { return None; }
    }
    only
}

fn four_digit_year(word: &str, min: u16) -> Option<u16> {
    (word.len() == 4).then(|| word.parse::<u16>().ok()).flatten().filter(|y| (min..=2099).contains(y))
}

fn citation_raw_text(citation: &Citation) -> &str {
    citation.style.as_ref().map_or(citation.span.text.as_str(), |s| s.text.as_str())
}

/// Normalized core string when it carries a non-year number (so volume-only `[2013] eKLR` doesn't collide).
/// Splits compact digit-letter boundaries (`1WLR` -> `1 wlr`, `T30` -> `t 30`) and drops leading `case` / `joined cases`.
fn numbered_core_key(text: &str) -> Option<String> {
    let mut split = String::with_capacity(text.len() + 4);
    let mut prev: Option<char> = None;
    for ch in text.chars() {
        if let Some(p) = prev {
            if (p.is_ascii_digit() && ch.is_ascii_alphabetic())
                || (p.is_ascii_alphabetic() && ch.is_ascii_digit())
            {
                split.push(' ');
            }
        }
        split.push(ch);
        prev = Some(ch);
    }
    let mut words = legal_text::folded_words(&split);
    if words.first().is_some_and(|w| w == "joined") && words.get(1).is_some_and(|w| w == "cases") {
        words.drain(..2);
    } else if words.first().is_some_and(|w| w == "case") && words.len() >= 3 {
        words.remove(0);
    }
    let norm = words.join(" ");
    (norm.len() >= 6 && words.iter().any(|w| w.bytes().any(|c| c.is_ascii_digit()) && four_digit_year(w, 1500).is_none())).then_some(norm)
}

fn cluster_authorities(citations: &[Citation], links: &[(usize, usize)], resolutions: &[Resolution], link_early_refs: bool) -> Vec<Vec<usize>> {
    let contiguous = citations.iter().enumerate().all(|(p, c)| c.index == p);
    let position_map: Option<HashMap<usize, usize>> = (!contiguous).then(|| citations.iter().enumerate().map(|(p, c)| (c.index, p)).collect());
    let position_of = |index: usize| match &position_map {
        None => (index < citations.len()).then_some(index),
        Some(map) => map.get(&index).copied(),
    };
    let mut parent: Vec<usize> = (0..citations.len()).collect();
    let source_parts: HashMap<_, _> = resolutions.iter().filter_map(|r| r.source_part.map(|s| (r.index, s))).collect();
    let member = |c: &Citation| match c.form {
        Form::Full => true,
        Form::Unknown => false,
        _ => c.antecedent.is_some() || source_parts.contains_key(&c.index),
    };
    let (mut by_key, mut by_leg_title, mut by_case_core, mut by_work_prefix) = (
        HashMap::<&str, usize>::new(), HashMap::<(bool, String), usize>::new(),
        HashMap::<String, usize>::new(), HashMap::<(Authority, String), usize>::new(),
    );
    let (mut by_leg_title_year, mut by_leg_base, mut by_cap_chapter, mut definitions) = (
        HashMap::<(bool, String, u16), Vec<usize>>::new(), HashMap::<(bool, String), Vec<usize>>::new(),
        HashMap::<String, Vec<usize>>::new(), HashMap::<_, Vec<usize>>::new(),
    );
    let (mut by_case_style, mut by_full_style_exact): (HashMap<Vec<String>, Vec<usize>>, HashMap<(Authority, Vec<String>), Vec<usize>>) = Default::default();
    let mut by_ambig_case: HashMap<(Vec<String>, String), usize> = HashMap::new();
    let mut by_case_vrp: HashMap<(String, String, String), Vec<usize>> = HashMap::new();
    let mut ambig_cases: Vec<usize> = Vec::new();
    let mut last_full_leg: Option<usize> = None;
    let mut last_eu_case: Option<usize> = None;
    let mut record_full_style = |auth: Authority, sw: Vec<String>, pos: usize| {
        if link_early_refs && sw.len() >= 2 { by_full_style_exact.entry((auth, sw)).or_default().push(pos); }
    };
    for (position, citation) in citations.iter().enumerate() {
        if !member(citation) { continue; }
        if citation.form == Form::Full && !citation.is_ambiguous() {
            if let Some(group) = citation.parallel_group.and_then(position_of).filter(|&p| !citations[p].is_ambiguous()) {
                union(&mut parent, position, group);
            }
            if let Some(identity) = citation.key.as_deref() {
                union_first(&mut by_key, identity, &mut parent, position);
                if matches!(citation.authority, Authority::Case | Authority::Journal)
                    && matches!(citation.format, Some(crate::Format::Reporter | crate::Format::Publication))
                {
                    if let Some(norm) = numbered_core_key(&citation.span.text) {
                        union_first(&mut by_case_core, norm, &mut parent, position);
                    }
                }
            } else if citation.authority == Authority::Case {
                if let Some(norm) = numbered_core_key(&citation.span.text) {
                    union_first(&mut by_case_core, norm, &mut parent, position);
                }
            } else if matches!(citation.authority, Authority::Book | Authority::BookChapter | Authority::Journal
                | Authority::GovernmentDocument | Authority::ParliamentaryPaper | Authority::Treaty)
            {
                let norm = legal_text::folded_words(citation_raw_text(citation).split('(').next().unwrap_or_default()).join(" ");
                if norm.len() >= 16 && norm.split_whitespace().count() >= 4 {
                    union_first(&mut by_work_prefix, (citation.authority, norm), &mut parent, position);
                } else if matches!(citation.authority, Authority::GovernmentDocument | Authority::ParliamentaryPaper | Authority::Treaty) {
                    if let Some(core) = numbered_core_key(&citation.span.text) {
                        union_first(&mut by_work_prefix, (citation.authority, core), &mut parent, position);
                    }
                }
            } else if citation.authority == Authority::Webpage {
                let url = citation.span.text.trim().trim_end_matches(['.', ',', ';', ')', '>']).to_ascii_lowercase();
                if url.starts_with("http://") || url.starts_with("https://") {
                    union_first(&mut by_work_prefix, (citation.authority, url), &mut parent, position);
                }
            }
            if citation.authority == Authority::Case {
                if let (Some(rep), Some(vol), Some(page)) = (
                    citation.fields.reporter.as_deref(),
                    citation.fields.volume.as_deref(),
                    citation.fields.page.as_deref(),
                ) {
                    by_case_vrp.entry((legal_text::fold(rep), vol.to_owned(), page.to_owned())).or_default().push(position);
                }
                if let Some(style) = citation.style.as_ref() {
                    let maybe_clusterable = citation.format != Some(crate::Format::Docket)
                        && (style.text.as_bytes().windows(3).any(|w| matches!(w[1], b'v' | b'V') && !w[0].is_ascii_alphanumeric() && !w[2].is_ascii_alphanumeric())
                            || crate::metadata::single_party(&style.text));
                    if link_early_refs || maybe_clusterable {
                        let sw = super::names::words(&style.text);
                        // A docket can identify a different order between the same parties; only a shared key, core or printed parallel links it.
                        let clusterable_style = (sw.len() >= 3 && sw.iter().any(|w| w == "v"))
                            || (sw.len() >= 2 && crate::metadata::single_party(&style.text));
                        if citation.format != Some(crate::Format::Docket) && clusterable_style {
                            let norm_sw = normalize_case_cluster_words(&sw);
                            let entry = by_case_style.entry(norm_sw).or_default();
                            for &other in entry.iter() {
                                if !crate::parallel::distinct(&citations[other], citation) { union(&mut parent, position, other); }
                            }
                            entry.push(position);
                        }
                        record_full_style(Authority::Case, sw, position);
                    }
                    // EU style: `Case C-106/89, Marleasing SA v ... [1990] ECR I-4135` places the docket right before the style.
                    if let Some(eu_pos) = last_eu_case {
                        let eu = &citations[eu_pos];
                        if style.start >= eu.span.end && style.start - eu.span.end <= 6 && !crate::parallel::distinct(eu, citation) {
                            union(&mut parent, eu_pos, position);
                        }
                    }
                } else if citation.reasons.iter().any(|r| matches!(r.as_str(), "eu_case_grammar" | "foreign_court_grammar"))
                    && citation.span.text.contains('/')
                {
                    last_eu_case = Some(position);
                }
            }
            if citation.authority.is_legislation() {
                if let Some(prev_pos) = last_full_leg {
                    let prev = &citations[prev_pos];
                    let near_full = citation.span.start >= prev.full_span.end && citation.span.start - prev.full_span.end <= 8;
                    let inside_paren = citation.span.start >= prev.span.end && citation.span.start <= prev.span.end + 12
                        && citation.span.end <= prev.full_span.end;
                    let has_num = |c: &Citation| c.fields.chapter.is_some() || c.fields.number.is_some() || c.fields.regnal.is_some()
                        || c.reasons.iter().any(|r| matches!(r.as_str(), "numbered_statute_grammar" | "cap_statute_grammar"));
                    let adjacent = (near_full || inside_paren)
                        && citation.style.is_none()
                        && ((!has_num(prev) && has_num(citation)) || (has_num(prev) && !has_num(citation) && prev.style.is_none()))
                        && match (prev.fields.year_number, citation.fields.year_number) { (Some(a), Some(b)) => (a - b).abs() <= 1, _ => true };
                    if adjacent { union(&mut parent, prev_pos, position); }
                }
                last_full_leg = Some(position);
                if let Some(short) = citation.explicit_short_name.as_deref() {
                    let title = citation.style.as_ref().unwrap_or(&citation.span);
                    definitions.entry((citation.authority, title.text.as_str(), short)).or_default().push(position);
                }
                let is_reg = citation.authority == Authority::Regulation;
                if let Some(title) = keyless_legislation_cluster_key(citation) {
                    union_first(&mut by_leg_title, (is_reg, title), &mut parent, position);
                }
                if let Some((base, yr)) = legislation_title_year_key(citation) {
                    by_leg_title_year.entry((is_reg, base, yr)).or_default().push(position);
                }
                if let Some(base) = legislation_base_title(citation) {
                    by_leg_base.entry((is_reg, base)).or_default().push(position);
                }
                if let Some(deparen) = legislation_base_title_no_parens(citation) {
                    by_leg_base.entry((is_reg, deparen)).or_default().push(position);
                }
                if let Some((_, ch)) = citation.key.as_deref().and_then(|k| k.split(":cap:").nth(1)).and_then(|r| r.split_once(':')) {
                    by_cap_chapter.entry(ch.to_owned()).or_default().push(position);
                }
                if let Some(style) = citation.style.as_ref().filter(|_| link_early_refs) {
                    record_full_style(citation.authority, super::names::words(&style.text), position);
                }
            }
        } else if citation.form == Form::Full && citation.is_ambiguous() && citation.authority == Authority::Case {
            ambig_cases.push(position);
            if let (Some(style), Some(core)) = (citation.style.as_ref(), numbered_core_key(&citation.span.text)) {
                let sw = super::names::words(&style.text);
                if sw.len() >= 3 && sw.iter().any(|w| w == "v") {
                    union_first(&mut by_ambig_case, (normalize_case_cluster_words(&sw), core), &mut parent, position);
                }
            }
        } else if let Some(target) = citation.antecedent.and_then(position_of).filter(|&p| !citations[p].is_ambiguous()) {
            union(&mut parent, position, target);
        }
    }
    // Ambiguous full cases (`[1990] 3 SCR 1235`, `38 TLR 781`) join a unique unambiguous cluster sharing
    // the exact normalized two-party style (compatible year) or exact `(reporter, volume, page)`.
    for pos in ambig_cases {
        let c = &citations[pos];
        let mut linked = false;
        if let Some(style) = c.style.as_ref() {
            let sw = super::names::words(&style.text);
            if sw.len() >= 3 && sw.iter().any(|w| w == "v") {
                if let Some(targets) = by_case_style.get(&normalize_case_cluster_words(&sw)) {
                    let compat = targets.iter().copied().filter(|&t| match (citations[t].fields.year_number, c.fields.year_number) {
                        (Some(a), Some(b)) => (a - b).abs() <= 2,
                        _ => true,
                    });
                    if let Some(r) = unique_root(&mut parent, compat) {
                        union(&mut parent, r, pos);
                        linked = true;
                    }
                }
            }
        }
        if !linked {
            if let (Some(rep), Some(vol), Some(page)) = (c.fields.reporter.as_deref(), c.fields.volume.as_deref(), c.fields.page.as_deref()) {
                if let Some(targets) = by_case_vrp.get(&(legal_text::fold(rep), vol.to_owned(), page.to_owned())) {
                    if let Some(r) = unique_root(&mut parent, targets.iter().copied()) {
                        union(&mut parent, r, pos);
                    }
                }
            }
        }
    }
    // Same-definition enactments ("Labour Relations Act (LRA)" and "Labour Relations Act 66 of 1995 (LRA)").
    for positions in definitions.values().filter(|v| v.len() > 1) {
        let Some(first) = unique_root(&mut parent, positions.iter().copied().filter(|&i| citations[i].fields.number.is_some())) else { continue };
        for &i in positions {
            if citations[i].format.is_none() && citations[i].key.is_none() && citations[i].fields.year.is_none() {
                union(&mut parent, first, i);
            }
        }
    }
    // Numbered + unnumbered citations of the same titled enactment & year when no conflicting act number exists.
    for positions in by_leg_title_year.values().filter(|v| v.len() > 1) {
        let mut distinct_numbers = std::collections::HashSet::new();
        for &i in positions {
            if let Some(num) = citations[i].fields.number.as_deref() { distinct_numbers.insert(num); }
        }
        if distinct_numbers.len() <= 1 {
            for &i in &positions[1..] { union(&mut parent, positions[0], i); }
        }
    }
    // Leading-jurisdiction prefixed statutes ("United Kingdom Terrorism Act 2006" == "Terrorism Act 2006",
    // "South African Copyright Act 98 of 1978" == "Copyright Act 98 of 1978").
    for ((is_reg, base, yr), positions) in &by_leg_title_year {
        if let Some(targets) = strip_leading_jurisdiction(base).and_then(|s| by_leg_title_year.get(&(*is_reg, s.to_owned(), *yr))) {
            if let Some(first_root) = unique_root(&mut parent, targets.iter().copied()) {
                for &p in positions { union(&mut parent, first_root, p); }
            }
        }
    }
    for ((is_reg, base), positions) in &by_leg_base {
        if let Some(targets) = strip_leading_jurisdiction(base).and_then(|s| by_leg_base.get(&(*is_reg, s.to_owned()))) {
            if let Some(first_root) = unique_root(&mut parent, targets.iter().copied()) {
                let target_yr = citations[first_root].fields.year_number;
                for &p in positions {
                    if target_yr.is_none() || citations[p].fields.year_number.is_none() || citations[p].fields.year_number == target_yr {
                        union(&mut parent, first_root, p);
                    }
                }
            }
        }
    }
    // Yearless, keyless titled statute with its unique keyed/dated whole-statute counterpart (never a single `:code:` section),
    // and unique revised-laws `:cap:` citation with its unique enactment-year/numbered counterpart of the same base title.
    for ((_, base), positions) in &by_leg_base {
        if positions.len() <= 1 { continue; }
        let specific = positions.iter().copied().filter(|&i| {
            let c = &citations[i];
            !c.key.as_deref().is_some_and(|k| k.contains(":code:")) && (c.key.is_some() || c.fields.year.is_some() || c.fields.number.is_some())
        });
        if let Some(only_root) = unique_root(&mut parent, specific) {
            for &i in positions {
                let c = &citations[i];
                if c.key.is_none() && c.fields.year.is_none() && c.fields.number.is_none() { union(&mut parent, only_root, i); }
            }
        } else if !base.contains("amendment") && !base.contains("bill") {
            let cap_root = unique_root(&mut parent, positions.iter().copied().filter(|&i| {
                let c = &citations[i];
                c.key.as_deref().is_some_and(|k| k.contains(":cap:"))
                    && (c.fields.year.is_none()
                        || ["LFN", "L.F.N", "Laws of", "RE ", "R.E."].iter().any(|m| c.span.text.contains(m)))
            }));
            let enacted_root = unique_root(&mut parent, positions.iter().copied().filter(|&i| {
                let c = &citations[i];
                !c.key.as_deref().is_some_and(|k| k.contains(":cap:") || k.contains(":code:"))
                    && (c.fields.year.is_some() || c.fields.number.is_some() || legislation_title_year_key(c).is_some())
            }));
            if let (Some(cr), Some(er)) = (cap_root, enacted_root) {
                union(&mut parent, cr, er);
            }
        }
    }
    // Editionless `Cap 352` with its unique revised-edition counterpart `Cap. 352 [R.E. 2023]` when titles do not conflict,
    // and different revised editions of the same `Cap` sharing the same base title (`Land Titles Act, Cap 157, 1985 ed` == `1994 ed`).
    for positions in by_cap_chapter.values().filter(|v| v.len() > 1) {
        let mut by_title: HashMap<String, usize> = HashMap::new();
        for &i in positions {
            if let Some(b) = legislation_base_title(&citations[i]) {
                union_first(&mut by_title, b, &mut parent, i);
            }
        }
        if let Some(only_root) = unique_root(&mut parent, positions.iter().copied().filter(|&i| citations[i].fields.year.is_some())) {
            let root_base = legislation_base_title(&citations[only_root]);
            for &i in positions {
                if citations[i].fields.year.is_none() {
                    let b = legislation_base_title(&citations[i]);
                    if b.is_none() || root_base.is_none() || b == root_base { union(&mut parent, only_root, i); }
                }
            }
        }
    }
    let linked_early_refs = link_early_references(citations, &mut parent, &by_full_style_exact, &by_leg_base, &source_parts, link_early_refs);
    for (left, right) in links {
        if let (Some(left), Some(right)) = (position_of(*left), position_of(*right)) { union(&mut parent, left, right); }
    }
    let mut by_source: HashMap<usize, usize> = HashMap::new();
    for (index, source) in &source_parts {
        if let Some(position) = position_of(*index).filter(|&p| !citations[p].is_ambiguous()) {
            union_first(&mut by_source, *source, &mut parent, position);
        }
    }
    let (mut clusters, mut cluster_of): (Vec<(usize, Vec<usize>)>, HashMap<usize, usize>) = Default::default();
    for (position, citation) in citations.iter().enumerate() {
        if !member(citation) && !linked_early_refs.get(position).copied().unwrap_or(false) { continue; }
        let root = find_root(&mut parent, position);
        let slot = *cluster_of.entry(root).or_insert_with(|| { clusters.push((position, Vec::new())); clusters.len() - 1 });
        clusters[slot].1.push(citation.index);
    }
    clusters.sort_by_key(|(first, _)| *first);
    clusters.into_iter().map(|(_, members)| members).collect()
}

/// Link unresolved full-name references that appear before their full citation when they match a unique full cluster.
fn link_early_references(
    citations: &[Citation],
    parent: &mut [usize],
    by_full_style_exact: &HashMap<(Authority, Vec<String>), Vec<usize>>,
    by_leg_base: &HashMap<(bool, String), Vec<usize>>,
    source_parts: &HashMap<usize, usize>,
    enabled: bool,
) -> Vec<bool> {
    if !enabled { return Vec::new(); }
    let mut linked = vec![false; citations.len()];
    let mut link_unique = |position: usize, targets: &[usize]| -> bool {
        let Some(r) = unique_root(parent, targets.iter().copied()) else { return false };
        union(parent, position, r);
        linked[position] = true;
        true
    };
    let mut orphan_leg_refs: HashMap<(bool, String), Vec<usize>> = HashMap::new();
    let mut bare_constitutions: Vec<usize> = Vec::new();
    for (position, citation) in citations.iter().enumerate() {
        if citation.form != Form::Reference || citation.antecedent.is_some() || source_parts.contains_key(&citation.index) {
            continue;
        }
        if citation.reasons.iter().any(|r| r == "bare_act_reference")
            && citation.style.as_ref().is_some_and(|s| s.text.eq_ignore_ascii_case("Constitution"))
        {
            bare_constitutions.push(position);
            continue;
        }
        if !citation.reasons.iter().any(|r| matches!(r.as_str(),
            "bare_case_style" | "bare_jr_case_style" | "case_name_reference" | "statute_short_name" | "pre_of_named_source" | "short_form_reference" | "defined_instrument_reference"))
        {
            continue;
        }
        let Some(name_text) = citation.style.as_ref().map(|s| s.text.as_str()).or(citation.short_name.as_deref()) else { continue };
        let sw = super::names::words(name_text);
        if sw.len() < 2 { continue; }
        if by_full_style_exact.get(&(citation.authority, sw)).is_some_and(|t| link_unique(position, t)) { continue; }
        if citation.authority.is_legislation()
            || (citation.authority == Authority::Unknown
                && citation.reasons.iter().any(|r| r == "pre_of_named_source"))
        {
            if let Some(b) = legislation_base_title(citation) {
                let is_reg = citation.authority == Authority::Regulation;
                if citation.authority.is_legislation() {
                    if let Some(targets) = by_leg_base.get(&(is_reg, b.clone()))
                        .or_else(|| strip_leading_jurisdiction(&b).and_then(|s| by_leg_base.get(&(is_reg, s.to_owned()))))
                    {
                        if link_unique(position, targets) { continue; }
                    }
                }
                // Repeated named legislation/agreement references (`Article 13 of the Federal Constitution`,
                // `paragraph 13 of the Memorandum of Agreement`) with no `Form::Full` anchor cluster by base title.
                if !matches!(b.as_str(), "this act" | "that act" | "said act" | "such act" | "same act" | "amendment act" | "amending act" | "principal act" | "old act" | "new act") {
                    orphan_leg_refs.entry((is_reg, b)).or_default().push(position);
                }
            }
        }
    }
    for positions in orphan_leg_refs.values().filter(|v| v.len() > 1) {
        let first = positions[0];
        linked[first] = true;
        for &pos in &positions[1..] {
            union(parent, first, pos);
            linked[pos] = true;
        }
    }
    if !bare_constitutions.is_empty() {
        let const_candidates: Vec<usize> = by_leg_base.iter()
            .filter(|((_, b), _)| b.contains("constitution"))
            .flat_map(|(_, v)| v.iter().copied())
            .chain(orphan_leg_refs.iter()
                .filter(|((_, b), _)| b.contains("constitution"))
                .flat_map(|(_, v)| v.iter().copied()))
            .collect();
        if let Some(r) = unique_root(parent, const_candidates) {
            linked[r] = true;
            for pos in bare_constitutions {
                union(parent, r, pos);
                linked[pos] = true;
            }
        }
    }
    linked
}

fn statute_words(citation: &Citation) -> Vec<String> {
    let mut words = legal_text::folded_words(citation_raw_text(citation));
    if words.first().is_some_and(|w| matches!(w.as_str(), "the" | "le" | "la" | "l")) { words.remove(0); }
    words
}

/// Strip trailing jurisdiction parenthetical tags (`(Cth)`, `(Can.)`, `(UK)`, `(NSW)`, `(Ontario)`, etc.),
/// never stripping the object of `"of"` (`Constitution of the Federal Republic of Nigeria`, `Criminal Code of Canada`).
pub(super) fn strip_trailing_jurisdiction(words: &mut Vec<String>) {
    while words.len() >= 3 && words[words.len() - 2] != "of" && matches!(words.last().map(String::as_str), Some(
        "cth" | "can" | "uk" | "us" | "au" | "za" | "my" | "in" | "ke" | "ng" | "ph"
            | "scot" | "wales" | "eng" | "nsw" | "vic" | "qld" | "wa" | "sa" | "tas" | "nt" | "nz" | "imp" | "ire" | "hk" | "sg"
            | "ontario" | "alberta" | "quebec" | "manitoba" | "saskatchewan" | "victoria" | "queensland" | "tasmania"
            | "canada" | "australia" | "ireland" | "india" | "singapore" | "malaysia" | "nigeria" | "kenya"
            | "bangladesh" | "malawi" | "tanzania" | "vanuatu"
    )) {
        words.pop();
    }
}

/// Drop `"of"` right before a trailing 4-digit year (`"Data Protection Act of 2018"` -> `"Data Protection Act 2018"`).
pub(super) fn strip_of_before_year(words: &mut Vec<String>, min_year: u16) {
    if words.len() >= 3 && words.last().is_some_and(|w| four_digit_year(w, min_year).is_some()) && words[words.len() - 2] == "of" {
        words.remove(words.len() - 2);
    }
}

/// Normalize party-plural tails (`& ors`, `and 2 others`, `& anr`, `et al`) and corporate abbreviations for case clustering.
fn normalize_case_cluster_words(sw: &[String]) -> Vec<String> {
    let slice = if sw.len() >= 3 && sw[0] == "in" && sw[1] == "re" { &sw[1..] } else { sw };
    let mut out: Vec<String> = Vec::with_capacity(slice.len() + 1);
    for w in slice {
        match w.as_str() {
            "the" if slice.len() >= 4 => continue,
            "vs" => out.push("v".into()),
            "ltd" => out.push("limited".into()),
            "inc" => out.push("incorporated".into()),
            "co" => out.push("company".into()),
            "ag" => { out.push("attorney".into()); out.push("general".into()); }
            _ => out.push(w.clone()),
        }
    }
    while out.len() >= 3 {
        let last = out.last().map(String::as_str);
        if matches!(last, Some("ors" | "others" | "anr" | "another" | "al")) {
            out.pop();
            if out.last().is_some_and(|w| w.bytes().all(|b| b.is_ascii_digit())) { out.pop(); }
            if out.last().is_some_and(|w| matches!(w.as_str(), "and" | "et")) { out.pop(); }
        } else {
            break;
        }
    }
    out
}

fn strip_leading_jurisdiction(s: &str) -> Option<&str> {
    [
        "united kingdom ", "united states ", "new zealand ", "south african ", "hong kong ", "sri lankan ",
        "uk ", "us ", "australian ", "canadian ", "indian ", "singapore ", "irish ", "nsw ", "ontario ", "victorian ",
        "nigerian ", "kenyan ", "malaysian ", "philippine ", "bangladesh ", "bangladeshi ", "malawi ", "tanzanian ",
        "jamaican ", "ghanaian ", "scottish ", "english ", "british ",
    ].into_iter().find_map(|p| s.strip_prefix(p).filter(|r| r.len() >= 8))
}

pub(super) fn normalize_leg_words(words: &mut Vec<String>) {
    strip_trailing_jurisdiction(words);
    strip_of_before_year(words, 1600);
    for w in words.iter_mut() {
        match w.as_str() {
            "regulations" => *w = "regulation".into(),
            "acts" => *w = "act".into(),
            "conventions" => *w = "convention".into(),
            "rights" => *w = "right".into(),
            "imports" => *w = "import".into(),
            "exports" => *w = "export".into(),
            "sheriffs" => *w = "sheriff".into(),
            "processes" => *w = "process".into(),
            "services" => *w = "service".into(),
            "communications" => *w = "communication".into(),
            "persons" => *w = "person".into(),
            "procedures" => *w = "procedure".into(),
            _ => {}
        }
    }
}

fn strip_trailing_num_of(words: &mut Vec<String>) {
    if words.last().is_some_and(|w| w == "of")
        && words.get(words.len().saturating_sub(2)).is_some_and(|w| w.bytes().all(|b| b.is_ascii_digit()))
    {
        words.truncate(words.len() - 2);
    }
}

pub(super) fn canonical_leg_title(words: &[String]) -> String {
    let joined = words.join(" ");
    if let Some(rest) = joined.strip_prefix("code of civil procedure") { return format!("civil procedure code{rest}"); }
    if let Some(rest) = joined.strip_prefix("code of criminal procedure") { return format!("criminal procedure code{rest}"); }
    if joined == "european convention of human right" { return "european convention on human right".into(); }
    if joined == "hk bill of right" { return "hong kong bill of right".into(); }
    if joined == "statute of limitations act" { return "statute of limitations".into(); }
    if let Some(rest) = joined.strip_prefix("statute of the ") {
        if rest.len() >= 6 && !rest.contains(" of ") { return format!("{rest} statute"); }
    }
    let norm_country = |s: &str| match s {
        "indian" | "india" => Some("india"),
        "south african" | "south africa" => Some("south africa"),
        "bangladeshi" | "bangladesh" => Some("bangladesh"),
        "irish" | "ireland" => Some("ireland"),
        "kenyan" | "kenya" => Some("kenya"),
        "nigerian" | "nigeria" => Some("nigeria"),
        "malawian" | "malawi" => Some("malawi"),
        "tanzanian" | "tanzania" => Some("tanzania"),
        "ugandan" | "uganda" => Some("uganda"),
        "ghanaian" | "ghana" => Some("ghana"),
        "canadian" | "canada" => Some("canada"),
        "australian" | "australia" => Some("australia"),
        "malaysian" | "malaysia" => Some("malaysia"),
        "singapore" | "singaporean" => Some("singapore"),
        "philippine" | "philippines" => Some("philippines"),
        "sri lankan" | "sri lanka" => Some("sri lanka"),
        "vanuatu" => Some("vanuatu"),
        "botswana" | "botswanan" => Some("botswana"),
        "zimbabwe" | "zimbabwean" => Some("zimbabwe"),
        "namibia" | "namibian" => Some("namibia"),
        "zambia" | "zambian" => Some("zambia"),
        "pakistan" | "pakistani" => Some("pakistan"),
        "jamaica" | "jamaican" => Some("jamaica"),
        "barbados" => Some("barbados"),
        "fiji" | "fijian" => Some("fiji"),
        "german" | "germany" => Some("germany"),
        "french" | "france" => Some("france"),
        "united states" | "american" | "us" => Some("united states"),
        "british" | "uk" | "united kingdom" => Some("united kingdom"),
        _ => None,
    };
    fn strip_republic(s: &str) -> &str {
        for p in ["the people s republic of ", "people s republic of ", "the federal republic of ", "federal republic of ",
            "the democratic socialist republic of ", "the united republic of ", "united republic of ", "the republic of ", "republic of "] {
            if let Some(r) = s.strip_prefix(p) { return r; }
        }
        s
    }
    let stripped_yr = joined.rsplit_once(' ').filter(|(_, y)| four_digit_year(y, 1600).is_some()).map_or(joined.as_str(), |(h, _)| h);
    let yr_suffix = &joined[stripped_yr.len()..];
    if let Some(rest) = stripped_yr.strip_prefix("constitution of ") {
        if let Some(c) = norm_country(strip_republic(rest)) { return format!("{c} constitution{yr_suffix}"); }
    } else if let Some(rest) = stripped_yr.strip_suffix(" constitution") {
        let rest = rest.split_once(' ').filter(|(y, _)| four_digit_year(y, 1600).is_some()).map_or(rest, |(_, t)| t);
        if let Some(c) = norm_country(strip_republic(rest)) { return format!("{c} constitution{yr_suffix}"); }
    }
    joined
}

/// Base title without leading/trailing enactment year, trailing jurisdiction, or `"<num> of"` for cross-matching enactments.
pub(super) fn legislation_base_title(citation: &Citation) -> Option<String> {
    let mut words = statute_words(citation);
    normalize_leg_words(&mut words);
    if words.len() >= 3 && words.first().is_some_and(|w| four_digit_year(w, 1600).is_some()) { words.remove(0); }
    if words.last().is_some_and(|w| four_digit_year(w, 1600).is_some()) { words.pop(); }
    strip_trailing_num_of(&mut words);
    let joined = canonical_leg_title(&words);
    (words.len() >= 2 && joined.len() >= 8).then_some(joined)
}

/// Secondary base title with an internal parenthetical clause removed (`Foo (Establishment, etc) Act` -> `foo act`).
fn legislation_base_title_no_parens(citation: &Citation) -> Option<String> {
    let raw = citation_raw_text(citation);
    let open = raw.find('(')?;
    let close = raw[open..].find(')')? + open;
    if close + 1 >= raw.len() { return None; }
    let mut stripped = String::with_capacity(raw.len());
    stripped.push_str(&raw[..open]);
    stripped.push(' ');
    stripped.push_str(&raw[close + 1..]);
    let mut words = legal_text::folded_words(&stripped);
    if words.first().is_some_and(|w| matches!(w.as_str(), "the" | "le" | "la" | "l")) { words.remove(0); }
    normalize_leg_words(&mut words);
    if words.len() >= 3 && words.first().is_some_and(|w| four_digit_year(w, 1600).is_some()) { words.remove(0); }
    if words.last().is_some_and(|w| four_digit_year(w, 1600).is_some()) { words.pop(); }
    strip_trailing_num_of(&mut words);
    let joined = canonical_leg_title(&words);
    (words.len() >= 3 && joined.len() >= 14).then_some(joined)
}

fn keyless_legislation_cluster_key(citation: &Citation) -> Option<String> {
    if citation.key.is_some() { return None; }
    if let (Some(series), Some(number)) = (&citation.fields.series, &citation.fields.number) {
        return Some(format!("{series} {number}"));
    }
    let mut words = statute_words(citation);
    // Truncate trailing pinpoint/chapter tails (`Section 47`, `Cap 129`), unless another headword follows (`Competition Act (Chapter 50B) ... Regulations 2007`).
    if let Some(cut) = words.iter().enumerate().skip(2).find_map(|(i, w)| {
        let next_is_num = words.get(i + 1).is_some_and(|n| n.bytes().next().is_some_and(|b| b.is_ascii_digit()) && four_digit_year(n, 1600).is_none());
        let headword_follows = words[i + 1..].iter().any(|t| matches!(t.as_str(),
            "act" | "regulation" | "regulations" | "order" | "rules" | "rule" | "code" | "treaty" | "convention"));
        (next_is_num && !headword_follows && matches!(w.as_str(),
            "section" | "sections" | "sec" | "s" | "ss" | "article" | "articles" | "art" | "arts"
                | "rule" | "rules" | "r" | "rr" | "cap" | "chapter" | "ch" | "part" | "schedule")).then_some(i)
    }) {
        words.truncate(cut);
    }
    normalize_leg_words(&mut words);
    if words.is_empty() { return None; }
    if let (Some(number), Some(year)) = (&citation.fields.number, &citation.fields.year) {
        if citation.style.is_some() { return Some(format!("{} {number} {year}", words.join(" "))); }
    }
    let joined = canonical_leg_title(&words);
    (joined.len() >= 6 && (words.len() >= 2 || joined.bytes().any(|b| b.is_ascii_digit()))).then_some(joined)
}

/// Normalize `"National Credit Act 34 of 2005"` and `"National Credit Act 2005"` to `("national credit act", 2005)`.
fn legislation_title_year_key(citation: &Citation) -> Option<(String, u16)> {
    let mut words = statute_words(citation);
    normalize_leg_words(&mut words);
    let year = citation.fields.year_number.and_then(|y| u16::try_from(y).ok())
        .or_else(|| words.last().and_then(|w| four_digit_year(w, 1600)))?;
    if words.last().is_some_and(|w| w.parse::<u16>().ok() == Some(year)) { words.pop(); }
    strip_trailing_num_of(&mut words);
    let base = canonical_leg_title(&words);
    (words.len() >= 2 && base.len() >= 10).then_some((base, year))
}
