//! Reporter parallels backed by the A2AJ alias evidence table; rejects conflicting identities.
use crate::{key, registry, Citation, Form, Format};
use legal_grammar::table::{Blob, Rows, Strings, Words};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// Complete alias closure for one citation from an installed source index.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct SourceAliasGroup { pub index: usize, pub keys: Vec<String> }

/// Reciprocal-closure check: asymmetric or conflicting inventories cannot merge cases.
pub(crate) fn source_links(citations: &mut [Citation], evidence: &[SourceAliasGroup]) -> Vec<(usize, usize)> {
    if evidence.is_empty() { return Vec::new(); }
    let candidates: HashMap<_, _> = citations.iter().filter(|c|
        c.form == Form::Full && !c.is_ambiguous()
            && matches!(c.authority, crate::Authority::Case | crate::Authority::Unknown) && c.key.is_some())
        .map(|c| (c.index, c)).collect();
    let observed: HashSet<_> = candidates.values().filter_map(|c| c.key.as_ref()).collect();
    let mut groups: HashMap<Vec<String>, Vec<&Citation>> = HashMap::new();
    let mut signatures: HashMap<&String, HashSet<Vec<String>>> = HashMap::new();
    for item in evidence {
        let Some(&citation) = candidates.get(&item.index) else { continue };
        let key = citation.key.as_ref().unwrap();
        let mut closure = item.keys.clone(); closure.sort(); closure.dedup();
        if !closure.contains(key) { continue; }
        signatures.entry(key).or_default().insert(closure.clone());
        groups.entry(closure).or_default().push(citation);
    }
    let (mut links, mut conflicts) = (Vec::new(), HashSet::new());
    for (closure, mut group) in groups {
        group.sort_by_key(|c| (c.core().start, c.index));
        let mut keys = HashSet::new();
        let unique: Vec<_> = group.iter().filter(|c| keys.insert(c.key.as_ref().unwrap())).collect();
        if closure.iter().any(|k| observed.contains(k) && signatures.get(k).is_none_or(|s| s.len() != 1 || !s.contains(&closure)))
            || unique.iter().enumerate().any(|(i, l)| unique[i + 1..].iter().any(|r| crate::parallel::distinct(l, r)))
        { conflicts.extend(group.iter().map(|c| c.index)); continue; }
        if keys.len() < 2 || !group.iter().any(|c| c.authority == crate::Authority::Case) { continue; }
        links.extend(group[1..].iter().map(|c| (group[0].index, c.index)));
    }
    for citation in citations {
        if conflicts.contains(&citation.index) && !crate::has_reason(citation, "source_alias_conflict") {
            citation.reasons.push("source_alias_conflict".into());
        }
    }
    links
}

pub use crate::model::AliasTarget;
/// Built-in reviewed alias ledger (`apart` distinct-decision pairs, `typo` keys, and `block` surface forms).
pub const DEFAULT_LEDGER_TSV: &str = include_str!("../registry/alias-ledger.tsv");
pub fn compiled() -> &'static [u8] { legal_grammar::data("aliases.bin") }
struct Table { strings: Strings, targets: Rows, observed: Rows, records: Words, blocked: Rows }
const NO_COURT: u32 = u32::MAX;

static TABLE: LazyLock<Table> = LazyLock::new(|| {
    let blob = Blob::new(compiled());
    let strings = blob.strings(0);
    assert_eq!(strings.get(blob.words(2).get(0)), key::KEY_VERSION, "alias keys must match this engine");
    Table { strings, targets: blob.rows(3, 6), observed: blob.rows(4, 6), records: blob.words(5), blocked: blob.rows(6, 1) }
});

#[inline]
fn bloom_pair(words: usize, s: &str) -> (usize, usize) {
    let (mut h1, mut h2) = (0xcbf29ce484222325u64, 0x9e3779b97f4a7c15u64);
    for &b in s.as_bytes() {
        h1 = (h1 ^ u64::from(b)).wrapping_mul(0x100000001b3);
        h2 = h2.rotate_left(5).wrapping_add(u64::from(b)).wrapping_mul(0x517cc1b727220a95);
    }
    let mask = (words * 64 - 1) as u64;
    (((h1 ^ (h1 >> 32)) & mask) as usize, ((h2 ^ (h2 >> 32)) & mask) as usize)
}
fn build_bloom(table: &Table, rows: Rows, words: usize) -> Box<[u64]> {
    let mut bits = vec![0u64; words].into_boxed_slice();
    for r in 0..rows.len() {
        let (b1, b2) = bloom_pair(words, table.strings.get(rows.get(r, 0)));
        bits[b1 >> 6] |= 1u64 << (b1 & 63); bits[b2 >> 6] |= 1u64 << (b2 & 63);
    }
    bits
}
#[inline]
fn bloom_has(bits: &[u64], s: &str) -> bool {
    let (b1, b2) = bloom_pair(bits.len(), s);
    ((bits[b1 >> 6] >> (b1 & 63)) & (bits[b2 >> 6] >> (b2 & 63)) & 1) != 0
}
static TARGETS_BLOOM: LazyLock<Box<[u64]>> = LazyLock::new(|| build_bloom(&TABLE, TABLE.targets, 32_768));
static OBSERVED_BLOOM: LazyLock<Box<[u64]>> = LazyLock::new(|| build_bloom(&TABLE, TABLE.observed, 4_096));

impl Table {
    fn target(&self, rows: Rows, row: usize) -> AliasTarget {
        AliasTarget {
            key: self.strings.get(rows.get(row, 1)).to_owned(),
            citation: self.strings.get(rows.get(row, 2)).to_owned(),
            records: self.records.run(rows.get(row, 3), rows.get(row, 4)).map(|id| self.strings.get(id).to_owned()).collect(),
        }
    }
    fn court(&self, rows: Rows, row: usize) -> Option<&'static str> {
        Some(rows.get(row, 5)).filter(|&id| id != NO_COURT).map(|id| self.strings.get(id))
    }
    fn blocked(&self, form: &str) -> bool { self.blocked.find(self.strings, 0, form).is_some() }
}
pub(crate) fn reporter_supports_court(rep: registry::Reporter, court: registry::Court) -> bool {
    if !rep.courts().is_empty() { return rep.courts().iter().any(|id| id == court.id()); }
    rep.jurisdiction().is_none_or(|j| crate::text::jurisdiction_within(court.jurisdiction(), j) || crate::text::jurisdiction_within(j, court.jurisdiction()))
}
fn explicit_courts(citation: &Citation) -> Option<Vec<registry::Court>> {
    let (reg, mut found): (_, Option<Vec<registry::Court>>) = (registry::registry(), None);
    let surfaces = citation.fields.court_text.iter().map(String::as_str).chain(
        citation.parentheticals.iter().filter(|p| p.kind == crate::ParentheticalKind::Court).map(|p| p.content.as_str()));
    for raw in surfaces {
        let trimmed = raw.trim();
        let mut cands = reg.courts_by_parenthetical(trimmed);
        if cands.is_empty() {
            let base = trimmed.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, ' ' | ',' | '-'));
            if !base.is_empty() { cands = reg.courts_by_parenthetical(base); }
        }
        if cands.is_empty() { continue; }
        match &mut found {
            None => found = Some(cands),
            Some(ex) => ex.retain(|c| cands.iter().any(|x| x.id() == c.id())),
        }
    }
    found
}
fn supports_court_with(rep_id: Option<&str>, explicit: Option<&[registry::Court]>, court_id: Option<&str>, court: &str) -> bool {
    let reg = registry::registry();
    if rep_id.and_then(|id| reg.reporter(id)).zip(reg.court(court)).is_some_and(|(r, c)| !reporter_supports_court(r, c)) { return false; }
    explicit.is_none_or(|cs| cs.iter().any(|c| c.id() == court)) && court_id.is_none_or(|id| id == court)
}
/// Compact handle to a matched row in `aliases.bin` (`targets` or `observed`), avoiding per-hit heap allocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AliasRowHandle { pub(crate) observed: bool, pub(crate) row: u32 }

impl AliasRowHandle {
    #[inline]
    pub(crate) fn key(self) -> &'static str {
        let rows = if self.observed { TABLE.observed } else { TABLE.targets };
        TABLE.strings.get(rows.get(self.row as usize, 1))
    }
    pub(crate) fn to_alias_target(self) -> AliasTarget {
        let rows = if self.observed { TABLE.observed } else { TABLE.targets };
        TABLE.target(rows, self.row as usize)
    }
}
pub(crate) struct AliasQuery<'a> {
    pub citation: Option<&'a Citation>, pub format: Option<Format>, pub authority: crate::Authority,
    pub jurisdiction: Option<&'a str>, pub reporter_id: Option<&'a str>,
    pub has_year: bool, pub court_id: Option<&'a str>, pub structural: Option<&'a str>,
}

fn resolve_inner<'a>(q: &AliasQuery<'_>, fold_span: impl FnOnce() -> &'a str) -> Option<AliasRowHandle> {
    if !matches!(q.authority, crate::Authority::Case | crate::Authority::Unknown)
        || !matches!(q.format, None | Some(Format::Reporter | Format::Neutral | Format::CanLii | Format::Database)) { return None; }
    let mut explicit: Option<Option<Vec<registry::Court>>> = None;
    let mut check_court = |court: &str| {
        let exp = explicit.get_or_insert_with(|| q.citation.and_then(explicit_courts));
        supports_court_with(q.reporter_id, exp.as_deref(), q.court_id, court)
    };
    let target = q.structural.filter(|k| bloom_has(&TARGETS_BLOOM, k)).and_then(|k| TABLE.targets.find(TABLE.strings, 0, k))
        .filter(|&r| TABLE.court(TABLE.targets, r).is_none_or(&mut check_court))
        .map(|row| AliasRowHandle { observed: false, row: row as u32 });
    let is_ca = q.jurisdiction.is_none_or(|j| j == "ca" || j.starts_with("ca-"));
    if !is_ca { return target; }
    let folded = fold_span();
    let obs_bloom = !folded.is_empty() && bloom_has(&OBSERVED_BLOOM, folded);
    if target.is_none() && !obs_bloom { return None; }
    if (q.citation.is_some() || !folded.is_empty()) && TABLE.blocked(folded) { return None; }
    if obs_bloom {
        if let Some(ev) = TABLE.observed.find(TABLE.strings, 0, folded) {
            let bare_ok = !(q.format == Some(Format::Reporter) && !q.has_year && q.structural.is_none());
            if bare_ok && check_court(TABLE.court(TABLE.observed, ev).expect("observed court")) {
                return Some(target.unwrap_or(AliasRowHandle { observed: true, row: ev as u32 }));
            }
        }
    }
    target
}
/// The alias target of a full citation whose structural key is `structural` ([`key::identify`] sets it).
pub(crate) fn resolve(citation: &Citation, structural: Option<&str>) -> Option<AliasTarget> {
    if citation.form != Form::Full || citation.is_ambiguous() { return None; }
    let mut folded = String::new();
    let q = AliasQuery {
        citation: Some(citation), format: citation.format, authority: citation.authority,
        jurisdiction: citation.jurisdiction.as_deref(), reporter_id: citation.fields.reporter_id.as_deref(),
        has_year: citation.fields.year.is_some(),
        court_id: citation.court.as_ref().map(|c| c.id.as_str()), structural,
    };
    resolve_inner(&q, || { folded = legal_text::fold(&citation.core().text); folded.as_str() }).map(AliasRowHandle::to_alias_target)
}
/// Zero-allocation alias lookup for v2 Cut B using precomputed structural key & metadata.
pub(crate) fn resolve_static<'a>(q: &AliasQuery<'_>, fold_span: impl FnOnce() -> &'a str) -> Option<(&'static str, AliasRowHandle)> {
    resolve_inner(q, fold_span).map(|h| (h.key(), h))
}
/// Cold-path observed court lookup for disambiguating competing Canadian reporter surfaces.
pub(crate) fn observed_court_for_span(folded: &str) -> Option<registry::Court> {
    if folded.is_empty() || !bloom_has(&OBSERVED_BLOOM, folded) || TABLE.blocked(folded) { return None; }
    let ev = TABLE.observed.find(TABLE.strings, 0, folded)?;
    registry::registry().court(TABLE.court(TABLE.observed, ev)?)
}
pub(crate) fn canonical(target: &AliasTarget, options: &crate::Options) -> Option<Citation> {
    let mut citations = crate::extract(&target.citation, options);
    (citations.len() == 1).then(|| citations.remove(0))
}
/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() { crate::warm_statics!(TABLE, TARGETS_BLOOM, OBSERVED_BLOOM); }

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const DATA: &str = include_str!("../registry/aliases.json");

    #[test]
    fn every_source_record_is_preserved_and_accounted_for() {
        use sha2::{Digest, Sha256};
        let data: Value = serde_json::from_str(DATA).unwrap();
        let aliases = data["aliases"].as_object().unwrap();
        assert_eq!(aliases.len(), 26_546);
        assert_eq!(data["source"]["sha256"], "d5c65c1d481e8439d6f4508b3ba62199b06fb6d9c6702b4feb83081d8ddcaf29");
        assert_eq!(Sha256::digest(data["aliases"].to_string().as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
            "239e47e1d23c6383c141a47fb36d4f7ea4e913100b5153cfc457c28f5ce6b3d7");
        let mut accounted: HashSet<&str> = HashSet::new();
        for section in ["reviews", "unresolved"] {
            accounted.extend(data[section].as_object().unwrap().keys().map(String::as_str));
        }
        for members in data["conflicts"].as_object().unwrap().values() {
            accounted.extend(members.as_array().unwrap().iter().map(|id| id.as_str().unwrap()));
        }
        let mut records = Vec::new();
        for row in 0..TABLE.targets.len() {
            let (alias_key, target) = (TABLE.strings.get(TABLE.targets.get(row, 0)), TABLE.target(TABLE.targets, row));
            assert!(alias_key.starts_with(&format!("{}:", key::KEY_VERSION)));
            assert!(target.key.starts_with(&format!("{}:", key::KEY_VERSION)));
            assert!(!target.records.is_empty());
            if let Some(next) = TABLE.targets.find(TABLE.strings, 0, &target.key) {
                assert_eq!(TABLE.target(TABLE.targets, next).key, target.key, "unreviewed identity chain");
            }
            records.extend(target.records);
        }
        for row in 0..TABLE.observed.len() { records.extend(TABLE.target(TABLE.observed, row).records); }
        // A target only the table's own evidence names cites it (`inventory`), no ALR record.
        accounted.extend(records.iter().map(String::as_str).filter(|record| *record != "inventory"));
        assert!(data["inventory"].is_object() || !records.iter().any(|record| record == "inventory"));
        assert_eq!(accounted, aliases.keys().map(String::as_str).collect());
        for review in data["reviews"].as_object().unwrap().values() {
            assert!(!review["evidence"].as_array().unwrap().is_empty());
        }
    }

    #[test]
    fn alias_table_honors_permanent_ledger_and_invariants() {
        let data: Value = serde_json::from_str(DATA).unwrap();
        let targets = data["targets"].as_object().unwrap();
        let observed = data["observed"].as_object().unwrap();
        let blocked: HashSet<&str> = data["blockedForms"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let canonical_of = |k: &str| -> String {
            targets.get(k).and_then(|v| v["key"].as_str()).unwrap_or(k).to_owned()
        };

        for line in DEFAULT_LEDGER_TSV.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = trimmed.split('\t').map(str::trim).collect();
            match cols.first().copied() {
                Some("apart") if cols.len() >= 3 => {
                    assert_ne!(
                        canonical_of(cols[1]),
                        canonical_of(cols[2]),
                        "kept-apart pair merged in aliases.json: {} <-> {}",
                        cols[1],
                        cols[2]
                    );
                }
                Some("typo") if cols.len() >= 2 => {
                    assert!(!targets.contains_key(cols[1]), "known typo active as alias key: {}", cols[1]);
                    assert!(
                        !targets.values().any(|v| v["key"].as_str() == Some(cols[1])),
                        "known typo active as target key: {}",
                        cols[1]
                    );
                }
                Some("block") if cols.len() >= 2 => {
                    assert!(blocked.contains(cols[1]), "ledger blockedForm missing from aliases.json: {}", cols[1]);
                    assert!(!observed.contains_key(cols[1]), "ledger blockedForm still live in observed: {}", cols[1]);
                }
                _ => {}
            }
        }

        // Every observed row's `court` must agree with its neutral target court and reporter allowlist.
        let reg = registry::registry();
        for (form, entry) in observed {
            let tk = entry["key"].as_str().unwrap();
            let ct = entry["court"].as_str().unwrap();
            if let Some(rest) = tk.strip_prefix("4:neutral:") {
                let target_ct = rest.split(':').nth(1).unwrap();
                assert_eq!(ct, target_ct, "observed {form} court {ct:?} != neutral target court {target_ct:?} ({tk})");
            } else if let Some(rest) = tk.strip_prefix("4:reporter:") {
                let rid = rest.split(':').next().unwrap();
                if let Some(rep) = reg.reporter(rid) {
                    if !rep.courts().is_empty() {
                        assert!(
                            rep.courts().iter().any(|c| c == ct),
                            "observed {form} court {ct:?} not in reporter {rid} courts {:?} ({tk})",
                            rep.courts()
                        );
                    }
                }
            }
        }
    }
}
