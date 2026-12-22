//! Authority clustering by key, parallel group, antecedent, and source part.

use super::names::{four_digit_year, words};
use super::Resolution;
use crate::fx::{FxMap as HashMap, FxSet as HashSet};
use crate::model::{Authority, Citation, Form};

pub fn authorities(citations: &[Citation]) -> Vec<Vec<usize>> {
    let mut citations = citations.to_vec();
    for c in citations.iter_mut().filter(|c| c.key.is_none()) { crate::key::identify(c, true); }
    authorities_with_resolutions(&citations, &[], &[])
}

pub(crate) fn authorities_with_resolutions(
    citations: &[Citation], links: &[(usize, usize)], resolutions: &[Resolution],
) -> Vec<Vec<usize>> { cluster_authorities(citations, links, resolutions, true) }

pub(crate) fn full_clusters(citations: &[Citation], links: &[(usize, usize)]) -> Vec<Vec<usize>> {
    cluster_authorities(citations, links, &[], false)
}

struct UnionFind(Vec<usize>);

impl UnionFind {
    fn new(n: usize) -> Self { Self((0..n).collect()) }
    fn find(&mut self, mut node: usize) -> usize {
        while self.0[node] != node {
            self.0[node] = self.0[self.0[node]];
            node = self.0[node];
        }
        node
    }
    fn union(&mut self, l: usize, r: usize) {
        let (l, r) = (self.find(l), self.find(r));
        if l != r { self.0[l.max(r)] = l.min(r); }
    }
    fn union_first<K: Eq + std::hash::Hash>(&mut self, map: &mut HashMap<K, usize>, key: K, pos: usize) {
        match map.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => self.union(pos, *e.get()),
            std::collections::hash_map::Entry::Vacant(e) => { e.insert(pos); }
        }
    }
    fn unique_root(&mut self, iter: impl IntoIterator<Item = usize>) -> Option<usize> {
        super::Unique::by_eq(iter.into_iter().map(|p| self.find(p))).one()
    }
    fn union_group(
        &mut self, positions: &[usize], mut pred: impl FnMut(usize) -> bool, mut target: impl FnMut(usize) -> bool,
    ) {
        if let Some(root) = self.unique_root(positions.iter().copied().filter(|&i| pred(i))) {
            for &i in positions {
                if target(i) { self.union(root, i); }
            }
        }
    }
}

fn citation_raw_text(c: &Citation) -> &str {
    c.style.as_ref().or_else(|| c.authority.is_legislation().then_some(c.fields.anchor_title.as_ref()).flatten())
        .map_or(c.span.text.as_str(), |s| s.text.as_str())
}

fn numbered_core_key(text: &str) -> Option<String> {
    let mut split = String::with_capacity(text.len() + 4);
    let mut prev: Option<char> = None;
    for ch in text.chars() {
        if prev.is_some_and(|p| {
            (p.is_ascii_digit() && ch.is_ascii_alphabetic()) || (p.is_ascii_alphabetic() && ch.is_ascii_digit())
        }) {
            split.push(' ');
        }
        split.push(ch);
        prev = Some(ch);
    }
    let mut ws = legal_text::folded_words(&split);
    if matches!((ws.first().map(String::as_str), ws.get(1).map(String::as_str)), (Some("joined"), Some("cases"))) {
        ws.drain(..2);
    } else if ws.len() >= 3 && ws.first().is_some_and(|w| w == "case") { ws.remove(0); }
    let norm = ws.join(" ");
    (norm.len() >= 6 && ws.iter().any(|w| w.bytes().any(|c| c.is_ascii_digit()) && four_digit_year(w, 1500).is_none()))
        .then_some(norm)
}

fn case_style_has_v(sw: &[String]) -> bool { sw.len() >= 3 && sw.iter().any(|w| w == "v") }

fn union_stripped<K: Eq + std::hash::Hash>(
    map: &HashMap<K, Vec<usize>>, uf: &mut UnionFind,
    key_fn: impl Fn(&K) -> Option<K>, allow: impl Fn(usize, usize) -> bool,
) {
    for (key, positions) in map {
        if let Some(root) = key_fn(key).and_then(|k| map.get(&k)).and_then(|t| uf.unique_root(t.iter().copied())) {
            for &p in positions { if allow(root, p) { uf.union(root, p); } }
        }
    }
}

#[derive(Default)]
struct LegIndex<'a> {
    title: HashMap<(bool, String), usize>,
    title_year: HashMap<(bool, String, u16), Vec<usize>>,
    base: HashMap<(bool, String), Vec<usize>>,
    cap_chapter: HashMap<String, Vec<usize>>,
    defs: HashMap<(Authority, &'a str, &'a str), Vec<usize>>,
}

impl<'a> LegIndex<'a> {
    fn cluster(&self, citations: &[Citation], uf: &mut UnionFind) {
        for ps in self.defs.values().filter(|v| v.len() > 1) {
            uf.union_group(ps, |i| citations[i].fields.number.is_some(), |i| {
                let c = &citations[i];
                c.format.is_none() && c.key.is_none() && c.fields.year.is_none()
            });
        }
        for ps in self.title_year.values().filter(|v| v.len() > 1) {
            if ps.iter().filter_map(|&i| citations[i].fields.number.as_deref()).collect::<HashSet<_>>().len() <= 1 {
                for &i in &ps[1..] { uf.union(ps[0], i); }
            }
        }
        union_stripped(&self.title_year, uf, |(r, b, y)| {
            strip_leading_jurisdiction(b).map(|s| (*r, s.to_owned(), *y))
        }, |_, _| true);
        union_stripped(&self.base, uf, |(r, b)| {
            strip_leading_jurisdiction(b).map(|s| (*r, s.to_owned()))
        }, |root, p| {
            citations[root].fields.year_number.zip(citations[p].fields.year_number).is_none_or(|(a, b)| a == b)
        });
        for ((_, base), ps) in self.base.iter().filter(|(_, p)| p.len() > 1) {
            let is_spec = |c: &Citation| !c.key.as_deref().is_some_and(|k| k.contains(":code:"))
                && (c.key.is_some() || c.fields.year.is_some() || c.fields.number.is_some());
            if let Some(only) = uf.unique_root(ps.iter().copied().filter(|&i| is_spec(&citations[i]))) {
                for &i in ps {
                    let c = &citations[i];
                    if c.key.is_none() && c.fields.year.is_none() && c.fields.number.is_none() { uf.union(only, i); }
                }
            } else if !base.contains("amendment") && !base.contains("bill") {
                let cap = uf.unique_root(ps.iter().copied().filter(|&i| {
                    let c = &citations[i];
                    c.key.as_deref().is_some_and(|k| k.contains(":cap:")) && (c.fields.year.is_none()
                        || ["LFN", "L.F.N", "Laws of", "RE ", "R.E."].iter().any(|m| c.span.text.contains(m)))
                }));
                let enacted = uf.unique_root(ps.iter().copied().filter(|&i| {
                    let c = &citations[i];
                    !c.key.as_deref().is_some_and(|k| k.contains(":cap:") || k.contains(":code:"))
                        && (c.fields.year.is_some() || c.fields.number.is_some()
                            || legislation_title_year_key_with(c, &statute_norm_words(c)).is_some())
                }));
                if let (Some(cr), Some(er)) = (cap, enacted) { uf.union(cr, er); }
            }
        }
        for ps in self.cap_chapter.values().filter(|v| v.len() > 1) {
            let mut by_title = HashMap::default();
            for &i in ps {
                if let Some(b) = legislation_base_title(&citations[i]) {
                    uf.union_first(&mut by_title, b, i);
                }
            }
            if let Some(only) = uf.unique_root(ps.iter().copied().filter(|&i| citations[i].fields.year.is_some())) {
                let root_base = legislation_base_title(&citations[only]);
                for &i in ps {
                    if citations[i].fields.year.is_none()
                        && legislation_base_title(&citations[i])
                            .zip(root_base.as_ref())
                            .is_none_or(|(b, r)| &b == r)
                    {
                        uf.union(only, i);
                    }
                }
            }
        }
    }
}

fn cluster_authorities(
    citations: &[Citation], links: &[(usize, usize)], resolutions: &[Resolution], link_early_refs: bool,
) -> Vec<Vec<usize>> {
    let contiguous = citations.iter().enumerate().all(|(p, c)| c.index == p);
    let pos_map: Option<HashMap<usize, usize>> = (!contiguous)
        .then(|| citations.iter().enumerate().map(|(p, c)| (c.index, p)).collect());
    let pos_of = |i: usize| match &pos_map { None => (i < citations.len()).then_some(i), Some(m) => m.get(&i).copied() };
    let mut uf = UnionFind::new(citations.len());
    let source_parts: HashMap<_, _> = resolutions.iter().filter_map(|r| r.source_part.map(|s| (r.index, s))).collect();
    let member = |c: &Citation| match c.form {
        Form::Full => true,
        Form::Unknown => false,
        _ => c.antecedent.is_some() || source_parts.contains_key(&c.index),
    };
    let (mut by_key, mut by_case_core, mut by_work_prefix) = (
        HashMap::default(), HashMap::default(), HashMap::<Authority, HashMap<String, usize>>::default());
    let mut leg = LegIndex::default();
    let (mut by_case_style, mut by_full_style_exact): (
        HashMap<String, Vec<usize>>, HashMap<(Authority, Vec<String>), Vec<usize>>,
    ) = Default::default();
    let (mut by_ambig_case, mut by_case_vrp, mut ambig_cases) =
        (HashMap::default(), HashMap::<(String, String, String), Vec<usize>>::default(), Vec::new());
    let has_ambig_cases = citations.iter().any(|c| c.form == Form::Full && c.is_ambiguous() && c.authority == Authority::Case);
    let (mut last_full_leg, mut last_leg_merged_num, mut last_eu_case) = (None::<usize>, false, None::<usize>);
    let mut record_style = |auth: Authority, sw: Vec<String>, pos: usize| {
        if link_early_refs && sw.len() >= 2 { by_full_style_exact.entry((auth, sw)).or_default().push(pos); }
    };
    let union_num = |text: &str, map: &mut HashMap<String, usize>, uf: &mut UnionFind, pos: usize| {
        if let Some(norm) = numbered_core_key(text) { uf.union_first(map, norm, pos); }
    };
    for (pos, c) in citations.iter().enumerate() {
        if !member(c) { continue; }
        if c.form == Form::Full && !c.is_ambiguous() {
            if let Some(g) = c.parallel_group.and_then(pos_of).filter(|&p| !citations[p].is_ambiguous()) { uf.union(pos, g); }
            if let Some(id) = c.key.as_deref() {
                uf.union_first(&mut by_key, id, pos);
                if matches!(c.authority, Authority::Case | Authority::Journal)
                    && matches!(c.format, Some(crate::Format::Reporter | crate::Format::Publication))
                { union_num(&c.span.text, &mut by_case_core, &mut uf, pos); }
            } else if c.authority == Authority::Case {
                union_num(&c.span.text, &mut by_case_core, &mut uf, pos);
            } else if matches!(c.authority, Authority::Book | Authority::BookChapter | Authority::Journal
                | Authority::GovernmentDocument | Authority::ParliamentaryPaper | Authority::Treaty)
            {
                let ws = legal_text::folded_words(citation_raw_text(c).split('(').next().unwrap_or_default());
                let norm = ws.join(" ");
                let map = by_work_prefix.entry(c.authority).or_default();
                if norm.len() >= 16 && ws.len() >= 4 { uf.union_first(map, norm, pos); }
                else if matches!(c.authority, Authority::GovernmentDocument | Authority::ParliamentaryPaper | Authority::Treaty) {
                    union_num(&c.span.text, map, &mut uf, pos);
                }
            } else if c.authority == Authority::Webpage {
                let url = c.span.text.trim().trim_end_matches(['.', ',', ';', ')', '>']).to_ascii_lowercase();
                if url.starts_with("http://") || url.starts_with("https://") {
                    uf.union_first(by_work_prefix.entry(c.authority).or_default(), url, pos);
                }
            }
            if c.authority == Authority::Case {
                if has_ambig_cases {
                    if let (Some(rep), Some(vol), Some(pg)) = (
                        c.fields.reporter.as_deref(), c.fields.volume.as_deref(), c.fields.page.as_deref(),
                    ) {
                        by_case_vrp.entry((legal_text::fold(rep), vol.to_owned(), pg.to_owned())).or_default().push(pos);
                    }
                }
                if let Some(style) = c.style.as_ref() {
                    let sw = words(&style.text);
                    if c.format != Some(crate::Format::Docket)
                        && (case_style_has_v(&sw) || (sw.len() >= 2 && crate::metadata::single_party(&style.text)))
                    {
                        let entry = by_case_style.entry(normalize_case_cluster_key(&sw)).or_default();
                        for &other in entry.iter() {
                            if !crate::parallel::distinct(&citations[other], c) { uf.union(pos, other); }
                        }
                        entry.push(pos);
                    }
                    record_style(Authority::Case, sw, pos);
                    if let Some(eu_pos) = last_eu_case {
                        let eu = &citations[eu_pos];
                        if style.start >= eu.span.end && style.start - eu.span.end <= 6 && !crate::parallel::distinct(eu, c) {
                            uf.union(eu_pos, pos);
                        }
                    }
                } else if c.reasons.iter().any(|r| matches!(r.as_str(), "eu_case_grammar" | "foreign_court_grammar"))
                    && c.span.text.contains('/')
                { last_eu_case = Some(pos); }
            }
            if c.authority.is_legislation() {
                let mut merged_num = false;
                if let Some(prev_pos) = last_full_leg {
                    let prev = &citations[prev_pos];
                    let near = c.span.start >= prev.full_span.end && c.span.start - prev.full_span.end <= 8;
                    let inside = c.span.start >= prev.span.end && c.span.start <= prev.span.end + 12
                        && c.span.end <= prev.full_span.end;
                    let has_num = |x: &Citation| x.fields.chapter.is_some() || x.fields.number.is_some()
                        || x.fields.regnal.is_some()
                        || x.reasons.iter().any(|r| matches!(r.as_str(), "numbered_statute_grammar" | "cap_statute_grammar"));
                    let same_kind = prev.authority == c.authority
                        || (prev.authority == Authority::Regulation && c.authority == Authority::Statute && !has_num(prev)
                            && c.reasons.iter().any(|r| matches!(r.as_str(), "numbered_statute_grammar" | "cap_statute_grammar")));
                    let adj = same_kind
                        && (near || inside)
                        && c.style.is_none()
                        && ((!has_num(prev) && has_num(c))
                            || (has_num(prev) && !has_num(c) && prev.style.is_none() && !last_leg_merged_num))
                        && prev.fields.year_number.zip(c.fields.year_number).is_none_or(|(a, b)| (a - b).abs() <= 1);
                    if adj {
                        uf.union(prev_pos, pos);
                        merged_num = has_num(c) && !has_num(prev);
                    }
                }
                last_full_leg = Some(pos);
                last_leg_merged_num = merged_num;
                if let Some(short) = c.explicit_short_name.as_deref() {
                    leg.defs.entry((c.authority, super::title_or_span(c), short)).or_default().push(pos);
                }
                let (is_reg, raw_ws) = (c.authority == Authority::Regulation, statute_words_from_text(citation_raw_text(c)));
                let mut norm_ws = raw_ws.clone();
                normalize_leg_words(&mut norm_ws);
                if c.key.is_none() {
                    if let Some(t) = keyless_legislation_cluster_key_with(c, &raw_ws, &norm_ws) {
                        uf.union_first(&mut leg.title, (is_reg, t), pos);
                    }
                }
                if let Some((base, yr)) = legislation_title_year_key_with(c, &norm_ws) {
                    leg.title_year.entry((is_reg, base, yr)).or_default().push(pos);
                }
                if let Some(base) = finalize_base_title(norm_ws, 2, 8) { leg.base.entry((is_reg, base)).or_default().push(pos); }
                if let Some(dp) = legislation_base_title_no_parens(c) { leg.base.entry((is_reg, dp)).or_default().push(pos); }
                if let Some((_, ch)) = c.key.as_deref().and_then(|k| k.split(":cap:").nth(1)).and_then(|r| r.split_once(':')) {
                    leg.cap_chapter.entry(ch.to_owned()).or_default().push(pos);
                }
                if let Some(style) = c.style.as_ref().filter(|_| link_early_refs) { record_style(c.authority, words(&style.text), pos); }
            }
        } else if c.form == Form::Full && c.is_ambiguous() && c.authority == Authority::Case {
            ambig_cases.push(pos);
            if let (Some(style), Some(core)) = (c.style.as_ref(), numbered_core_key(&c.span.text)) {
                let sw = words(&style.text);
                if case_style_has_v(&sw) { uf.union_first(&mut by_ambig_case, (normalize_case_cluster_key(&sw), core), pos); }
            }
        } else if let Some(target) = c.antecedent.and_then(pos_of).filter(|&p| !citations[p].is_ambiguous()) {
            uf.union(pos, target);
        }
    }
    for &pos in &ambig_cases {
        let c = &citations[pos];
        let style_root = c.style.as_ref().and_then(|style| {
            let sw = words(&style.text);
            case_style_has_v(&sw).then(|| by_case_style.get(&normalize_case_cluster_key(&sw))).flatten()
                .and_then(|ts| uf.unique_root(ts.iter().copied().filter(|&t| {
                    citations[t].fields.year_number.zip(c.fields.year_number).is_none_or(|(a, b)| (a - b).abs() <= 2)
                })))
        });
        let root = style_root.or_else(|| {
            let (rep, vol, pg) = (c.fields.reporter.as_deref()?, c.fields.volume.as_deref()?, c.fields.page.as_deref()?);
            uf.unique_root(by_case_vrp.get(&(legal_text::fold(rep), vol.to_owned(), pg.to_owned()))?.iter().copied())
        });
        if let Some(r) = root { uf.union(r, pos); }
    }
    leg.cluster(citations, &mut uf);
    let linked_early = link_early_references(citations, &mut uf, &by_full_style_exact, &leg.base, &source_parts, link_early_refs);
    for (l, r) in links { if let (Some(l), Some(r)) = (pos_of(*l), pos_of(*r)) { uf.union(l, r); } }
    let mut by_source = HashMap::default();
    for (idx, src) in &source_parts {
        if let Some(p) = pos_of(*idx).filter(|&p| !citations[p].is_ambiguous()) { uf.union_first(&mut by_source, *src, p); }
    }
    let (mut clusters, mut cluster_of): (Vec<(usize, Vec<usize>)>, HashMap<usize, usize>) = Default::default();
    for (pos, c) in citations.iter().enumerate() {
        if !member(c) && !linked_early.get(pos).copied().unwrap_or(false) { continue; }
        let slot = *cluster_of.entry(uf.find(pos)).or_insert_with(|| {
            clusters.push((pos, Vec::new()));
            clusters.len() - 1
        });
        clusters[slot].1.push(c.index);
    }
    clusters.sort_by_key(|(first, _)| *first);
    clusters.into_iter().map(|(_, members)| members).collect()
}

fn link_early_references(
    citations: &[Citation], uf: &mut UnionFind,
    by_full_style_exact: &HashMap<(Authority, Vec<String>), Vec<usize>>,
    by_leg_base: &HashMap<(bool, String), Vec<usize>>,
    source_parts: &HashMap<usize, usize>, enabled: bool,
) -> Vec<bool> {
    if !enabled { return Vec::new(); }
    let mut linked = vec![false; citations.len()];
    let mut link_unique = |pos: usize, targets: &[usize]| -> bool {
        let Some(r) = uf.unique_root(targets.iter().copied()) else { return false };
        uf.union(pos, r);
        linked[pos] = true;
        true
    };
    let (mut orphans, mut bare_consts) = (HashMap::<(bool, String), Vec<usize>>::default(), Vec::new());
    for (pos, c) in citations.iter().enumerate() {
        if c.form != Form::Reference || c.antecedent.is_some() || source_parts.contains_key(&c.index) { continue; }
        if crate::has_reason(c, "bare_act_reference") && c.style.as_ref().is_some_and(|s| s.text.eq_ignore_ascii_case("Constitution")) {
            bare_consts.push(pos);
            continue;
        }
        if !c.reasons.iter().any(|r| matches!(r.as_str(),
            "bare_case_style" | "bare_jr_case_style" | "case_name_reference" | "statute_short_name"
            | "pre_of_named_source" | "short_form_reference" | "defined_instrument_reference"))
        { continue; }
        let Some(name_text) = c.style.as_ref().map(|s| s.text.as_str()).or(c.short_name.as_deref()) else { continue };
        let sw = words(name_text);
        if sw.len() < 2 { continue; }
        if by_full_style_exact.get(&(c.authority, sw)).is_some_and(|t| link_unique(pos, t)) { continue; }
        if c.authority.is_legislation() || (c.authority == Authority::Unknown && crate::has_reason(c, "pre_of_named_source")) {
            if let Some(b) = legislation_base_title(c) {
                let is_reg = c.authority == Authority::Regulation;
                if c.authority.is_legislation() {
                    if let Some(ts) = by_leg_base.get(&(is_reg, b.clone()))
                        .or_else(|| strip_leading_jurisdiction(&b).and_then(|s| by_leg_base.get(&(is_reg, s.to_owned()))))
                    { if link_unique(pos, ts) { continue; } }
                }
                if !matches!(b.as_str(), "this act" | "that act" | "said act" | "such act" | "same act"
                    | "amendment act" | "amending act" | "principal act" | "old act" | "new act")
                { orphans.entry((is_reg, b)).or_default().push(pos); }
            }
        }
    }
    for ps in orphans.values().filter(|v| v.len() > 1) {
        for &pos in ps {
            linked[pos] = true;
            if pos != ps[0] { uf.union(ps[0], pos); }
        }
    }
    if let Some(r) = uf.unique_root(by_leg_base.iter().chain(orphans.iter())
        .filter(|((_, b), _)| b.contains("constitution")).flat_map(|(_, v)| v.iter().copied()))
        .filter(|_| !bare_consts.is_empty())
    {
        linked[r] = true;
        for pos in bare_consts {
            uf.union(r, pos);
            linked[pos] = true;
        }
    }
    linked
}

fn statute_words_from_text(raw: &str) -> Vec<String> { super::names::tokenize_folded_words(raw, false, &["the", "le", "la", "l"]) }

fn statute_norm_words(c: &Citation) -> Vec<String> {
    let mut ws = statute_words_from_text(citation_raw_text(c));
    normalize_leg_words(&mut ws);
    ws
}

pub(super) fn strip_trailing_jurisdiction(ws: &mut Vec<String>) {
    while ws.len() >= 3 && ws[ws.len() - 2] != "of"
        && ws.last().is_some_and(|w| crate::text::in_word_list("trailing_jurisdictions", w))
    { ws.pop(); }
}

pub(super) fn strip_of_before_year(ws: &mut Vec<String>, min_year: u16) {
    if ws.len() >= 3 && ws.last().is_some_and(|w| four_digit_year(w, min_year).is_some()) && ws[ws.len() - 2] == "of" {
        ws.remove(ws.len() - 2);
    }
}

fn normalize_case_cluster_key(sw: &[String]) -> String {
    let slice = if sw.len() >= 3 && sw[0] == "in" && sw[1] == "re" { &sw[1..] } else { sw };
    let mut out: Vec<&str> = Vec::with_capacity(slice.len() + 1);
    for w in slice {
        if w == "the" && slice.len() >= 4 { continue; }
        match w.as_str() {
            "vs" => out.push("v"), "ltd" => out.push("limited"), "inc" => out.push("incorporated"),
            "co" => out.push("company"), "ag" => out.extend_from_slice(&["attorney", "general"]), s => out.push(s),
        }
    }
    while out.len() >= 3 && matches!(*out.last().unwrap(), "ors" | "others" | "anr" | "another" | "al") {
        out.pop();
        if out.last().is_some_and(|t| t.bytes().all(|b| b.is_ascii_digit())) { out.pop(); }
        if out.last().is_some_and(|t| matches!(*t, "and" | "et")) { out.pop(); }
    }
    out.join(" ")
}

fn strip_leading_jurisdiction(s: &str) -> Option<&str> {
    crate::text::word_list("leading_jurisdictions").iter().find_map(|&p| s.strip_prefix(p).filter(|r| r.len() >= 8))
}

pub(super) fn normalize_leg_words(ws: &mut Vec<String>) {
    strip_trailing_jurisdiction(ws);
    strip_of_before_year(ws, 1600);
    for w in ws.iter_mut() { if let Some(sg) = crate::text::word_map_get("leg_singulars", w) { *w = sg.into(); } }
}

fn strip_trailing_num_of(ws: &mut Vec<String>) {
    if ws.last().is_some_and(|w| w == "of")
        && ws.get(ws.len().saturating_sub(2)).is_some_and(|w| w.bytes().all(|b| b.is_ascii_digit()))
    { ws.truncate(ws.len() - 2); }
}

pub(super) fn canonical_leg_title(ws: &[String]) -> String {
    let joined = ws.join(" ");
    for (pat, rep) in [("code of civil procedure", "civil procedure code"), ("code of criminal procedure", "criminal procedure code")] {
        if let Some(rest) = joined.strip_prefix(pat) { return format!("{rep}{rest}"); }
    }
    match joined.as_str() {
        "european convention of human right" => return "european convention on human right".into(),
        "hk bill of right" => return "hong kong bill of right".into(),
        "statute of limitations act" => return "statute of limitations".into(),
        _ => {}
    }
    if let Some(rest) = joined.strip_prefix("statute of the ").filter(|r| r.len() >= 6 && !r.contains(" of ")) {
        return format!("{rest} statute");
    }
    let stripped_yr = joined.rsplit_once(' ')
        .filter(|(_, y)| four_digit_year(y, 1600).is_some()).map_or(joined.as_str(), |(h, _)| h);
    let yr_suffix = &joined[stripped_yr.len()..];
    let country_rest = stripped_yr.strip_prefix("constitution of ").or_else(|| {
        stripped_yr.strip_suffix(" constitution").map(|r| {
            r.split_once(' ').filter(|(y, _)| four_digit_year(y, 1600).is_some()).map_or(r, |(_, t)| t)
        })
    });
    if let Some(c) = country_rest.and_then(|r| {
        let stripped = crate::text::word_list("republic_prefixes").iter()
            .filter_map(|&p| r.strip_prefix(p)).min_by_key(|x| x.len()).unwrap_or(r);
        crate::text::word_map_get("demonyms", stripped)
    }) { return format!("{c} constitution{yr_suffix}"); }
    joined
}

pub(super) fn legislation_base_title(c: &Citation) -> Option<String> { finalize_base_title(statute_norm_words(c), 2, 8) }

fn finalize_base_title(mut ws: Vec<String>, min_words: usize, min_len: usize) -> Option<String> {
    if ws.len() >= 3 && ws.first().is_some_and(|w| four_digit_year(w, 1600).is_some()) { ws.remove(0); }
    if ws.last().is_some_and(|w| four_digit_year(w, 1600).is_some()) { ws.pop(); }
    strip_trailing_num_of(&mut ws);
    let joined = canonical_leg_title(&ws);
    (ws.len() >= min_words && joined.len() >= min_len).then_some(joined)
}

fn legislation_base_title_no_parens(c: &Citation) -> Option<String> {
    let raw = citation_raw_text(c);
    let open = raw.find('(')?;
    let close = raw[open..].find(')')? + open;
    if close + 1 >= raw.len() { return None; }
    let inner = &raw[open + 1..close];
    if inner.bytes().any(|b| b.is_ascii_digit()) { return None; }
    let lower = inner.to_ascii_lowercase();
    if ["amendment", "amending", "repeal", "no.", "no ", "northern ireland", "scotland", "wales", "england", "ireland"]
        .iter().any(|kw| lower.contains(kw))
    { return None; }
    let mut ws = statute_words_from_text(&format!("{} {}", &raw[..open], &raw[close + 1..]));
    normalize_leg_words(&mut ws);
    finalize_base_title(ws, 3, 14)
}

fn keyless_legislation_cluster_key_with(c: &Citation, raw_ws: &[String], norm_ws: &[String]) -> Option<String> {
    if c.key.is_some() { return None; }
    if let (Some(series), Some(number)) = (&c.fields.series, &c.fields.number) { return Some(format!("{series} {number}")); }
    let cut = raw_ws.iter().enumerate().skip(2).find_map(|(i, w)| {
        let next_num = raw_ws.get(i + 1).is_some_and(|n| {
            n.bytes().next().is_some_and(|b| b.is_ascii_digit()) && four_digit_year(n, 1600).is_none()
        });
        let headword = raw_ws[i + 1..].iter().any(|t| matches!(t.as_str(),
            "act" | "regulation" | "regulations" | "order" | "rules" | "rule" | "code" | "treaty" | "convention"));
        (next_num && !headword && matches!(w.as_str(),
            "section" | "sections" | "sec" | "s" | "ss" | "article" | "articles" | "art" | "arts"
            | "rule" | "rules" | "r" | "rr" | "cap" | "chapter" | "ch" | "part" | "schedule")).then_some(i)
    });
    let owned;
    let ws: &[String] = if let Some(cut) = cut {
        let mut trunc = raw_ws[..cut].to_vec();
        normalize_leg_words(&mut trunc);
        owned = trunc;
        &owned
    } else { norm_ws };
    if ws.is_empty() { return None; }
    if let (Some(num), Some(yr)) = (&c.fields.number, &c.fields.year) {
        if c.style.is_some() { return Some(format!("{} {num} {yr}", ws.join(" "))); }
    }
    let joined = canonical_leg_title(ws);
    (joined.len() >= 6 && (ws.len() >= 2 || joined.bytes().any(|b| b.is_ascii_digit()))).then_some(joined)
}

fn legislation_title_year_key_with(c: &Citation, norm_ws: &[String]) -> Option<(String, u16)> {
    let year = c.fields.year_number.and_then(|y| u16::try_from(y).ok())
        .or_else(|| norm_ws.last().and_then(|w| four_digit_year(w, 1600)))?;
    let mut ws = norm_ws.to_vec();
    if ws.last().is_some_and(|w| w.parse::<u16>().ok() == Some(year)) { ws.pop(); }
    strip_trailing_num_of(&mut ws);
    let base = canonical_leg_title(&ws);
    (ws.len() >= 2 && base.len() >= 10).then_some((base, year))
}
