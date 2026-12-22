//! Reporter parallels backed by the A2AJ alias evidence table; rejects conflicting identities.

use crate::{key, registry, Citation, Form, Format};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use legal_grammar::table::{Blob, Rows, Strings, Words};
use std::sync::LazyLock;

/// Complete alias closure for one citation from an installed source index.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct SourceAliasGroup {
    pub index: usize,
    pub keys: Vec<String>,
}

/// Reciprocal-closure check: asymmetric or conflicting inventories cannot merge cases.
pub(crate) fn source_links(citations: &mut [Citation], evidence: &[SourceAliasGroup]) -> Vec<(usize, usize)> {
    if evidence.is_empty() { return Vec::new(); }
    let candidates: HashMap<_, _> = citations.iter().filter(|citation|
        citation.form == Form::Full && !citation.is_ambiguous()
            && matches!(citation.authority, crate::Authority::Case | crate::Authority::Unknown)
            && citation.key.is_some()).map(|citation| (citation.index, citation)).collect();
    let observed: HashSet<_> = candidates.values().filter_map(|citation| citation.key.as_ref()).collect();
    let mut groups: HashMap<Vec<String>, Vec<&Citation>> = HashMap::new();
    let mut signatures: HashMap<&String, HashSet<Vec<String>>> = HashMap::new();
    for item in evidence {
        let Some(&citation) = candidates.get(&item.index) else { continue };
        let key = citation.key.as_ref().unwrap();
        let mut closure = item.keys.clone();
        closure.sort();
        closure.dedup();
        if !closure.contains(key) { continue; }
        signatures.entry(key).or_default().insert(closure.clone());
        groups.entry(closure).or_default().push(citation);
    }
    let mut links = Vec::new();
    let mut conflicts = HashSet::new();
    for (closure, mut group) in groups {
        group.sort_by_key(|citation| (citation.span.start, citation.index));
        let mut keys = HashSet::new();
        let unique: Vec<_> = group.iter().filter(|citation| keys.insert(citation.key.as_ref().unwrap())).collect();
        if closure.iter().any(|key| observed.contains(key)
                && signatures.get(key).is_none_or(|signatures| signatures.len() != 1 || !signatures.contains(&closure)))
            || unique.iter().enumerate().any(|(index, left)| unique[index + 1..].iter()
                .any(|right| crate::parallel::distinct(left, right))) {
            conflicts.extend(group.iter().map(|citation| citation.index));
            continue;
        }
        if keys.len() < 2 || !group.iter().any(|citation| citation.authority == crate::Authority::Case) { continue; }
        links.extend(group[1..].iter().map(|citation| (group[0].index, citation.index)));
    }
    for citation in citations {
        if conflicts.contains(&citation.index) && !crate::has_reason(citation, "source_alias_conflict") {
            citation.reasons.push("source_alias_conflict".into());
        }
    }
    links
}

/// Compiled `aliases.bin` bytes built from `registry/aliases.json`.
pub use crate::model::AliasTarget;

pub fn compiled() -> &'static [u8] { legal_grammar::data("aliases.bin") }


/// Compiled targets by structural key, observed spellings by folded form, and blocked forms.
struct Table {
    strings: Strings,
    targets: Rows,
    observed: Rows,
    records: Words,
    blocked: Rows,
}

const NO_COURT: u32 = u32::MAX;

static TABLE: LazyLock<Table> = LazyLock::new(|| {
    let blob = Blob::new(compiled());
    let strings = blob.strings(0);
    assert_eq!(strings.get(blob.words(2).get(0)), key::KEY_VERSION, "alias keys must match this engine");
    Table { strings, targets: blob.rows(3, 6), observed: blob.rows(4, 6), records: blob.words(5), blocked: blob.rows(6, 1) }
});

#[inline]
fn bloom_hashes(s: &str) -> (u64, u64) {
    let mut h1 = 0xcbf29ce484222325u64;
    let mut h2 = 0x9e3779b97f4a7c15u64;
    for &b in s.as_bytes() {
        h1 = (h1 ^ u64::from(b)).wrapping_mul(0x100000001b3);
        h2 = h2.rotate_left(5).wrapping_add(u64::from(b)).wrapping_mul(0x517cc1b727220a95);
    }
    (h1 ^ (h1 >> 32), h2 ^ (h2 >> 32))
}

#[inline]
fn bloom_pair<const WORDS: usize>(s: &str) -> (usize, usize) {
    let mask = (WORDS * 64 - 1) as u64;
    let (h1, h2) = bloom_hashes(s);
    ((h1 & mask) as usize, (h2 & mask) as usize)
}

fn build_bloom<const WORDS: usize>(table: &Table, rows: Rows) -> Box<[u64; WORDS]> {
    let mut bits = vec![0u64; WORDS].into_boxed_slice();
    for r in 0..rows.len() {
        let (b1, b2) = bloom_pair::<WORDS>(table.strings.get(rows.get(r, 0)));
        bits[b1 >> 6] |= 1u64 << (b1 & 63);
        bits[b2 >> 6] |= 1u64 << (b2 & 63);
    }
    bits.try_into().expect("bloom length")
}

#[inline]
fn bloom_has<const WORDS: usize>(bits: &[u64; WORDS], s: &str) -> bool {
    let (b1, b2) = bloom_pair::<WORDS>(s);
    ((bits[b1 >> 6] >> (b1 & 63)) & (bits[b2 >> 6] >> (b2 & 63)) & 1) != 0
}

static TARGETS_BLOOM: LazyLock<Box<[u64; 32_768]>> = LazyLock::new(|| build_bloom(&TABLE, TABLE.targets));
static OBSERVED_BLOOM: LazyLock<Box<[u64; 4_096]>> = LazyLock::new(|| build_bloom(&TABLE, TABLE.observed));

impl Table {
    /// The target of a `rows` row: its key, citation and records.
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

/// Source evidence for observed spellings, including misspellings without a structural reading.
pub(crate) fn observed_form(text: &str) -> bool { TABLE.observed.find(TABLE.strings, 0, &legal_text::fold(text)).is_some() }

fn supports_court(citation: &Citation, court: &str) -> bool {
    let registry = registry::registry();
    let reporter = citation.fields.reporter_id.as_deref().and_then(|id| registry.reporter(id));
    if reporter.zip(registry.court(court)).is_some_and(|(reporter, court)|
        !crate::classify::reporter_supports_court(reporter, court)) { return false; }
    crate::classify::explicit_courts(citation).is_none_or(|courts|
        courts.iter().any(|candidate| candidate.id() == court))
        && citation.court.as_ref().is_none_or(|candidate| candidate.id == court)
}

/// The observed row of the citation's written form (`form`, folded), when that form identifies its record and court.
fn observed(citation: &Citation, form: &str, structural: Option<&str>) -> Option<usize> {
    if !bloom_has(&OBSERVED_BLOOM, form) { return None; }
    let evidence = TABLE.observed.find(TABLE.strings, 0, form)?;
    // Bare volume/page without a year cannot safely identify a record when the reporter lacks a structural key.
    if citation.format == Some(Format::Reporter) && citation.fields.year.is_none() {
        let registry = registry::registry();
        let surface = citation.fields.reporter.as_deref()?;
        if registry.reporters_by_surface(surface).len() == 1 && structural.is_none() { return None; }
    }
    if !supports_court(citation, observed_court_id(evidence)) { return None; }
    Some(evidence)
}

fn observed_court_id(row: usize) -> &'static str { TABLE.court(TABLE.observed, row).expect("observed court") }

pub(crate) fn observed_court(citation: &Citation) -> Option<registry::Court> {
    let form = legal_text::fold(&citation.span.text);
    if !bloom_has(&OBSERVED_BLOOM, &form) || TABLE.observed.find(TABLE.strings, 0, &form).is_none() || TABLE.blocked(&form) {
        return None;
    }
    let structural = key::key_in(citation, registry::registry());
    registry::registry().court(observed_court_id(observed(citation, &form, structural.as_deref())?))
}

/// The alias target of a full citation whose structural key is `structural` ([`key::identify`] sets it).
pub(crate) fn resolve(citation: &Citation, structural: Option<&str>) -> Option<AliasTarget> {
    if citation.form != Form::Full || citation.is_ambiguous()
        || !matches!(citation.authority, crate::Authority::Case | crate::Authority::Unknown)
        || !matches!(citation.format, None | Some(Format::Reporter | Format::Neutral | Format::CanLii | Format::Database))
    { return None; }
    let structural_hit = structural.filter(|key| bloom_has(&TARGETS_BLOOM, key));
    let target = structural_hit.and_then(|key| TABLE.targets.find(TABLE.strings, 0, key))
        .filter(|&row| TABLE.court(TABLE.targets, row).is_none_or(|court| supports_court(citation, court)))
        .map(|row| TABLE.target(TABLE.targets, row));
    let ca_possible = citation.jurisdiction.as_deref().is_none_or(|j| j == "ca" || j.starts_with("ca-"));
    if target.is_none() && !ca_possible { return None; }
    let form = legal_text::fold(&citation.span.text);
    if TABLE.blocked(&form) { return None; }
    if let Some(evidence) = observed(citation, &form, structural) {
        // Keep full provenance for equivalent structural spellings; exact observed form still wins on conflict.
        let key = TABLE.strings.get(TABLE.observed.get(evidence, 1));
        return target.filter(|target| target.key == key).or_else(|| Some(TABLE.target(TABLE.observed, evidence)));
    }
    target
}

/// The one citation an alias target's citation reads as under `options`; none where it reads as more or none.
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
}
