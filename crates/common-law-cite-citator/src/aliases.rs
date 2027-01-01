//! Evidence-gated corpus-wide parallel-citation discovery, alias-ledger enforcement, and
//! alias-table auditing.
//!
//! Discovers canonical parallel-citation equivalence classes directly from corpus text and
//! document metadata using pure structural keys (`alias_keys: false`), enforcing:
//! - Genuine adjacent `parallel_group` co-citations and authoritative `own_citations` only
//!   (never document-wide coreference clusters that merge within-document typos).
//! - Reviewed [`AliasLedger`] (`apart` distinct-decision pairs, `typo` keys, and `block` surface
//!   forms loaded from `common-law-cite`'s built-in `registry/alias-ledger.tsv` by default).
//! - Structural key hygiene: exact `courts.json` neutral allowlist, no `reporter:unknown:*`,
//!   no `dlr5th`, no 7-part `year == vol` (except `sc-scot`), no `fcr:fc` neutral leaks,
//!   no `scj > 1000`, no `wlr` 1917–1952, no year-in-volume slot on sequential reporters,
//!   closed-series volume ceilings, edition-run `[start - 3, end + 3]` bounds, and print-page
//!   hygiene (rejects OCR trailing junk, range pages, and wild pages on bound print series).
//! - One-per-slot invariants (at most one neutral citation, one CanLII ID, one print citation per
//!   reporter family, one Quicklaw number per service, and at most one bilingual pair `|n1-n2|<=1`
//!   for consecutive Carswell/EYB/REJB numbers).
//! - Hard court-level, tax-vs-federal, `FTR`-trial-only, appellate-only, province, cross-Quicklaw
//!   same-`(year, serial)` typo, confusable-reporter same-`(vol, page)` OCR-swap, and neutral/year
//!   page-leak gates enforced transitively across equivalence clusters.
//! - Corpus-calibrated 2-pass trimmed weighted PAVA (isotonic volume-to-year regression) and
//!   optional dense-volume page-ceiling validation from `work-extents` packs.

use crate::build::{court_info, extract_own_keys_with, DocInput, DocSource};
use crate::format::fnv1a64;
use crate::CitatorError;
use common_law_cite::registry::{registry, CourtLevel, Edition, Numbering, ReporterKind};
use common_law_cite::{extract_into, Authority, Form, Options, Scratch};
use flate2::read::GzDecoder;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

// Province bitmask constants for Canadian provincial-isolation gating.
const PROV_ON: u16 = 1 << 0;
const PROV_BC: u16 = 1 << 1;
const PROV_AB: u16 = 1 << 2;
const PROV_QC: u16 = 1 << 3;
const PROV_SK: u16 = 1 << 4;
const PROV_MB: u16 = 1 << 5;
const PROV_NB: u16 = 1 << 6;
const PROV_NS: u16 = 1 << 7;
const PROV_NL: u16 = 1 << 8;
const PROV_PE: u16 = 1 << 9;
const PROV_YT: u16 = 1 << 10;
const PROV_NT: u16 = 1 << 11;
const PROV_NU: u16 = 1 << 12;
const PROV_FED: u16 = 1 << 13;
const ALL_PROVS: u16 = (1 << 14) - 1;
const PROV_WESTERN: u16 = PROV_BC | PROV_AB | PROV_SK | PROV_MB;
const PROV_WESTERN_TERR: u16 = PROV_WESTERN | PROV_YT | PROV_NT | PROV_NU;
const PROV_ATLANTIC: u16 = PROV_NB | PROV_NS | PROV_NL | PROV_PE;

// ---------------------------------------------------------------------------
// Alias Ledger (single source of truth from `registry/alias-ledger.tsv`)
// ---------------------------------------------------------------------------

/// Reviewed alias exclusions: distinct-decision `apart` pairs, verified `typo` canonical keys,
/// and `block` folded surface forms.
#[derive(Clone, Debug, Default)]
pub struct AliasLedger {
    /// Verified distinct-decision key pairs that must never merge into one equivalence group.
    pub kept_apart: Vec<(String, String)>,
    /// Verified corrupted/typo canonical keys that must never be admitted as alias or target.
    pub known_typos: FxHashSet<String>,
    /// Folded citation surface forms blocked from runtime alias resolution.
    pub blocked_forms: FxHashSet<String>,
}

impl AliasLedger {
    /// Load the built-in reviewed ledger shipped in `common-law-cite/registry/alias-ledger.tsv`.
    pub fn builtin() -> Self {
        Self::parse_tsv(common_law_cite::aliases::DEFAULT_LEDGER_TSV)
    }

    /// Parse a ledger TSV (`apart|typo|block <TAB> key_a [<TAB> key_b [<TAB> reason]]`) OR a
    /// plain two-column `key_a <TAB> key_b` kept-apart TSV. `#` comments and blank lines ignored.
    pub fn parse_tsv(tsv: &str) -> Self {
        let mut ledger = Self::default();
        for line in tsv.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = trimmed.split('\t').map(str::trim).collect();
            if cols.len() < 2 {
                continue;
            }
            match cols[0] {
                "apart" if cols.len() >= 3 => {
                    let (a, b) = (cols[1], cols[2]);
                    if !a.is_empty() && !b.is_empty() && a != b {
                        ledger.kept_apart.push((a.to_owned(), b.to_owned()));
                    }
                }
                "typo" => {
                    if !cols[1].is_empty() {
                        ledger.known_typos.insert(cols[1].to_owned());
                    }
                }
                "block" => {
                    if !cols[1].is_empty() {
                        ledger.blocked_forms.insert(cols[1].to_owned());
                    }
                }
                _ => {
                    // Two-column `key_a\tkey_b[\treason]` kept-apart shorthand.
                    let (a, b) = (cols[0], cols[1]);
                    if !a.is_empty() && !b.is_empty() && a != b {
                        ledger.kept_apart.push((a.to_owned(), b.to_owned()));
                    }
                }
            }
        }
        ledger
    }

    /// Load a ledger TSV file from disk.
    pub fn load_tsv(path: &Path) -> Result<Self, CitatorError> {
        let text = std::fs::read_to_string(path)?;
        Ok(Self::parse_tsv(&text))
    }

    /// Append entries from another ledger into `self`.
    pub fn extend(&mut self, other: Self) {
        self.kept_apart.extend(other.kept_apart);
        self.known_typos.extend(other.known_typos);
        self.blocked_forms.extend(other.blocked_forms);
    }

    /// Check whether a canonical key is recorded as a known typo.
    #[inline]
    pub fn is_typo(&self, key: &str) -> bool {
        self.known_typos.contains(key)
    }
}

// ---------------------------------------------------------------------------
// Dense Work-Extents Page Ceiling Index
// ---------------------------------------------------------------------------

/// Dense reporter-volume maximum page bounds & neutral-citation maximum decision numbers loaded
/// from a `work-extents.txt(.gz)` pack. Only dense volumes (`>= 10` confirmed reports, `max >= 150`)
/// and dense court-years (`>= 45` confirmed decisions, `max >= 40`) are indexed.
#[derive(Clone, Debug, Default)]
pub struct DenseExtents {
    /// Volume prefix (e.g. `reporter:or:or3d:106` or `reporter:fcr:fcr:2004:2`) -> max confirmed page.
    max_pages: FxHashMap<String, u32>,
    /// Neutral `{year}:{court}` (e.g. `2014:onca`) -> max confirmed decision number.
    max_neutrals: FxHashMap<String, u32>,
}

impl DenseExtents {
    /// Parse `V` (volume pages) and `N` (neutral decision numbers) lines from a `work-extents` pack.
    pub fn parse(pack: &str) -> Self {
        let mut max_pages = FxHashMap::default();
        let mut max_neutrals = FxHashMap::default();
        for line in pack.lines() {
            if let Some(rest) = line.strip_prefix("V\t") {
                let Some((vol, items)) = rest.split_once('\t') else { continue };
                if !vol.starts_with("reporter:") {
                    continue;
                }
                let (mut page, mut max_p, mut count) = (0u32, 0u32, 0u32);
                for item in items.split(',') {
                    let mut parts = item.split(':');
                    let Some(gap) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
                    page = page.saturating_add(gap);
                    count += 1;
                    let end = parts
                        .next()
                        .and_then(|s| (!s.is_empty()).then(|| s.parse::<u32>().ok()).flatten())
                        .map_or(page, |span| page.saturating_add(span));
                    if end > max_p {
                        max_p = end;
                    }
                }
                if count >= 10 && max_p >= 150 {
                    max_pages.insert(vol.to_owned(), max_p);
                }
            } else if let Some(rest) = line.strip_prefix("N\t") {
                let mut cols = rest.split('\t');
                let (Some(court), Some(year), Some(items)) = (cols.next(), cols.next(), cols.next()) else {
                    continue;
                };
                let (mut num, mut count) = (0u32, 0u32);
                for item in items.split(',') {
                    let Some(gap) = item.split(':').next().and_then(|s| s.parse::<u32>().ok()) else {
                        continue;
                    };
                    if gap > 0 {
                        num = num.saturating_add(gap);
                        count += 1;
                    }
                }
                if count >= 45 && num >= 40 {
                    max_neutrals.insert(format!("{year}:{court}"), num);
                }
            }
        }
        Self { max_pages, max_neutrals }
    }

    /// Load a plain `.txt` or gzipped `.txt.gz` work-extents pack from disk.
    pub fn load_path(path: &Path) -> Result<Self, CitatorError> {
        let raw = std::fs::read(path)?;
        let text = if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
            let mut dec = GzDecoder::new(raw.as_slice());
            let mut out = String::new();
            dec.read_to_string(&mut out)?;
            out
        } else {
            String::from_utf8(raw).map_err(|e| CitatorError::Format(e.to_string()))?
        };
        Ok(Self::parse(&text))
    }

    /// Number of dense volumes and court-years indexed.
    #[inline]
    pub fn len(&self) -> usize {
        self.max_pages.len() + self.max_neutrals.len()
    }

    /// Whether the dense extents table is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.max_pages.is_empty() && self.max_neutrals.is_empty()
    }

    /// True if `key` wildly exceeds its dense volume page ceiling (`page > 2 * max && diff > 100`)
    /// OR its dense court-year neutral decision ceiling (`num > 1.2 * max && diff > 25`).
    pub fn exceeds_ceiling(&self, key: &str) -> bool {
        let Some(rest) = key.strip_prefix("4:") else { return false };
        if rest.starts_with("reporter:") {
            if self.max_pages.is_empty() {
                return false;
            }
            let Some((vol_prefix, page_s)) = rest.rsplit_once(':') else { return false };
            let Some(page) = parse_u32_strict(page_s) else { return false };
            let Some(&max_p) = self.max_pages.get(vol_prefix) else { return false };
            return page > max_p.saturating_mul(2) && page.saturating_sub(max_p) > 100;
        }
        if let Some(nrest) = rest.strip_prefix("neutral:") {
            if self.max_neutrals.is_empty() {
                return false;
            }
            let Some((yr_court, num_s)) = nrest.rsplit_once(':') else { return false };
            let Some(num) = parse_u32_strict(num_s) else { return false };
            let Some(&max_n) = self.max_neutrals.get(yr_court) else { return false };
            return num > max_n.saturating_add(max_n / 5) && num.saturating_sub(max_n) > 25;
        }
        false
    }
}

// ---------------------------------------------------------------------------
// Options, Evidence, Reports
// ---------------------------------------------------------------------------

/// Configuration for corpus-wide alias discovery.
#[derive(Clone, Debug)]
pub struct AliasOptions {
    /// Number of worker threads (`0` = available CPU threads).
    pub threads: usize,
    /// Minimum distinct documents required to accept a co-cited parallel pair without own-case
    /// metadata (`default: 2`).
    pub min_docs: u32,
    /// Optional lower document threshold for court-decision co-citations (`DocSource::Decision` /
    /// `DocSource::Opinion`).
    pub min_decision_docs: Option<u32>,
    /// Require at least one non-OCR source (own metadata, court decision, or born-digital journal)
    /// to support a pair (`default: true`).
    pub require_non_ocr: bool,
    /// Require journal agreement (at least one journal document) in addition to `min_docs`
    /// (`default: false`).
    pub require_journal_agreement: bool,
    /// Maximum year gap allowed between two exact-year keys (neutral, CanLII, database).
    pub max_exact_year_gap: i32,
    /// Maximum year gap allowed when at least one key is a print reporter citation.
    pub max_reporter_year_gap: i32,
    /// Maximum size of any discovered alias equivalence group.
    pub max_group_size: usize,
    /// Base extraction options (`alias_keys` is always forced `false` during discovery).
    pub extract_options: Options,
    /// Reviewed ledger of `apart` pairs, `typo` keys, and `block` forms (defaults to [`AliasLedger::builtin`]).
    pub ledger: AliasLedger,
    /// Optional path to a `work-extents.txt(.gz)` pack for dense-volume page-ceiling filtering.
    pub extents_path: Option<PathBuf>,
}

impl Default for AliasOptions {
    fn default() -> Self {
        Self {
            threads: 0,
            min_docs: 2,
            min_decision_docs: None,
            require_non_ocr: true,
            require_journal_agreement: false,
            max_exact_year_gap: 1,
            max_reporter_year_gap: 3,
            max_group_size: 32,
            extract_options: Options {
                resolve: false,
                alias_keys: false,
                notes: Some(Vec::new()),
                ..Options::default()
            },
            ledger: AliasLedger::builtin(),
            extents_path: None,
        }
    }
}

/// Provenance counters for a pair of keys observed together in the corpus.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairEvidence {
    pub own_docs: u32,
    pub decision_docs: u32,
    pub journal_digital_docs: u32,
    pub journal_ocr_docs: u32,
    pub journal_other_docs: u32,
    pub unknown_docs: u32,
    pub builtin_alias: bool,
}

impl PairEvidence {
    #[inline]
    pub fn total_co_docs(self) -> u32 {
        self.decision_docs
            + self.journal_digital_docs
            + self.journal_ocr_docs
            + self.journal_other_docs
            + self.unknown_docs
    }

    #[inline]
    pub fn total_docs(self) -> u32 {
        self.own_docs + self.total_co_docs()
    }

    #[inline]
    pub fn non_ocr_docs(self) -> u32 {
        self.own_docs + self.decision_docs + self.journal_digital_docs + self.unknown_docs
    }

    #[inline]
    pub fn journal_docs(self) -> u32 {
        self.journal_digital_docs + self.journal_ocr_docs + self.journal_other_docs
    }

    #[inline]
    pub fn record_co(&mut self, source: DocSource) {
        match source {
            DocSource::Decision | DocSource::Opinion => self.decision_docs += 1,
            DocSource::JournalDigital => self.journal_digital_docs += 1,
            DocSource::JournalOcr => self.journal_ocr_docs += 1,
            DocSource::JournalOther => self.journal_other_docs += 1,
            DocSource::Statute | DocSource::Unknown => self.unknown_docs += 1,
        }
    }

    #[inline]
    pub fn merge_from(&mut self, other: Self) {
        self.own_docs += other.own_docs;
        self.decision_docs += other.decision_docs;
        self.journal_digital_docs += other.journal_digital_docs;
        self.journal_ocr_docs += other.journal_ocr_docs;
        self.journal_other_docs += other.journal_other_docs;
        self.unknown_docs += other.unknown_docs;
        self.builtin_alias |= other.builtin_alias;
    }

    /// Priority tier for merge ordering (higher merges first).
    #[inline]
    pub(crate) fn priority_key(self) -> (u8, u32, u32) {
        let tier = if self.own_docs > 0 {
            4
        } else if self.decision_docs > 0 && self.journal_docs() > 0 {
            3
        } else if self.total_co_docs() > 0 {
            2
        } else if self.builtin_alias {
            1
        } else {
            0
        };
        (tier, self.non_ocr_docs(), self.total_docs())
    }
}

/// One discovered alias mapping (`alias_key -> canonical_key`).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredAlias {
    pub key: String,
    pub citation: String,
    pub alias_citation: String,
    pub own_docs: u32,
    pub support_docs: u32,
    pub decision_docs: u32,
    pub journal_docs: u32,
}

/// An alias key excluded because it competed across incompatible canonical anchors.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AliasConflict {
    pub key: String,
    pub citation: String,
    pub competitors: Vec<(String, u32, u32)>,
}

/// Summary metrics for an alias discovery run.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AliasStats {
    pub docs: u32,
    pub keys_seen: u32,
    pub candidate_pairs: u32,
    pub identities: u32,
    pub targets: u32,
    pub conflicts: u32,
    pub rejected_hygiene: u32,
    pub rejected_typo: u32,
    pub rejected_support: u32,
    pub rejected_kept_apart: u32,
    pub rejected_slot: u32,
    pub rejected_year: u32,
    pub rejected_supreme: u32,
    pub rejected_court_level: u32,
    pub rejected_province: u32,
    pub rejected_scope: u32,
    pub rejected_ocr_swap: u32,
    pub rejected_size: u32,
    pub rejected_pava: u32,
    pub rejected_extents: u32,
    pub bytes_text: u64,
    pub seconds: f64,
    pub mb_per_sec: f64,
}

/// Complete output of [`AliasDiscoverer::discover`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AliasReport {
    pub stats: AliasStats,
    /// `alias_key -> canonical target` (sorted deterministically by key).
    pub targets: BTreeMap<String, DiscoveredAlias>,
    /// Keys excluded due to competing anchor evidence.
    pub conflicts: Vec<AliasConflict>,
}

impl AliasReport {
    /// Export discovered mappings as a TSV (`alias_key\tcanonical_key\tcanonical_citation\talias_citation\town_docs\tsupport_docs`).
    pub fn to_tsv(&self) -> String {
        let mut out = String::with_capacity(self.targets.len() * 80);
        out.push_str("# alias_key\tcanonical_key\tcanonical_citation\talias_citation\town_docs\tsupport_docs\n");
        for (alias, t) in &self.targets {
            out.push_str(alias);
            out.push('\t');
            out.push_str(&t.key);
            out.push('\t');
            out.push_str(&t.citation);
            out.push('\t');
            out.push_str(&t.alias_citation);
            out.push('\t');
            out.push_str(&t.own_docs.to_string());
            out.push('\t');
            out.push_str(&t.support_docs.to_string());
            out.push('\n');
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Key Inspection & Systemic Domain Tables
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum KeyKind {
    Neutral,
    CanLii,
    Reporter,
    Database,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SlotKind {
    /// Strictly at most 1 key per slot (neutral, canlii, print reporter family, Quicklaw/WL/Lexis).
    Unique(u64),
    /// Bilingual sequential database (Carswell*, EYB, REJB): up to 2 keys in the same `(svc, year)`
    /// provided `|num1 - num2| <= 1`.
    BilingualPair { slot: u64, year: i32, num: i64 },
    /// 2001–2004 Federal Court Reports rename (`F.C.` -> `F.C.R.`): allow one `fc` and one `fcr`
    /// key with identical `(year, vol, page)` in the same identity.
    FcrRename { slot: u64, is_fcr: bool, year: i32, vol: u32, page: u32 },
}

/// Bitflags on `KeyMeta` encoding court-level, tax/federal, and structural constraints.
mod kflags {
    pub const SUPREME: u32 = 1 << 0;
    pub const NON_SCC_NEUTRAL: u32 = 1 << 1;
    pub const FED_NON_SCC: u32 = 1 << 2;
    pub const TAX_EXCL: u32 = 1 << 3;
    pub const FED_NON_TAX: u32 = 1 << 4;
    pub const PROV_QL: u32 = 1 << 5;
    pub const CANADIAN_DB: u32 = 1 << 6;
    pub const UK_PC_REPORT: u32 = 1 << 7;
    pub const FTR: u32 = 1 << 8;
    pub const FCA_NEUTRAL: u32 = 1 << 9;
    pub const APPELLATE_ONLY: u32 = 1 << 10;
    pub const TRIAL_PROV_NEUTRAL: u32 = 1 << 11;
    pub const NR: u32 = 1 << 12;
    pub const PROV_NEUTRAL: u32 = 1 << 13;
    pub const CMAR: u32 = 1 << 14;
    pub const CMAC_NEUTRAL: u32 = 1 << 15;
    pub const BOUND_PRINT: u32 = 1 << 16;
    pub const FCR_FC: u32 = 1 << 17;
    pub const FC_NEUTRAL: u32 = 1 << 18;
    pub const ALLER_REPRINT: u32 = 1 << 19;
    pub const US_PRE_LED2D: u32 = 1 << 20;
    pub const US_LED2D_ERA: u32 = 1 << 21;
    pub const LED1: u32 = 1 << 22;
    pub const LED2: u32 = 1 << 23;
    pub const UK_AC: u32 = 1 << 24;
    pub const UK_LOWER_NEUTRAL: u32 = 1 << 25;
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct KeyMeta {
    pub kind: KeyKind,
    pub valid: bool,
    pub rank: u8,
    pub flags: u32,
    pub slot: Option<SlotKind>,
    pub year: Option<i32>,
    pub exact_year: bool,
    pub ed_start: Option<i32>,
    pub ed_end: Option<i32>,
    pub prov_mask: u16,
    pub country: Option<&'static str>,
    /// Quicklaw service group tag + `(year, serial)` for cross-DB same-serial typo rejection.
    pub ql_tag: Option<(u8, i32, i64)>,
    /// Confusable reporter family tag + `(vol, page)` for OCR-swap rejection.
    pub confusable_vp: Option<(u8, u32, u32)>,
    /// Numeric page on a bound print reporter (for year-as-page and neutral-number-as-page checks).
    pub print_page: Option<u32>,
    /// Neutral `(year, num)` for neutral-number leak detection.
    pub neutral_yr_num: Option<(i32, u32)>,
    /// `fcr:fc` `(year, num)` for neutral-as-reporter detection.
    pub fcr_fc_yr_num: Option<(i32, u32)>,
}

fn parse_u32_strict(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn fold_ascii_eq(raw: &str, folded: &str) -> bool {
    let mut it = raw.bytes().filter(u8::is_ascii_alphanumeric).map(|b| b.to_ascii_lowercase());
    for fb in folded.bytes() {
        if it.next() != Some(fb) {
            return false;
        }
    }
    it.next().is_none()
}

fn parse_year(s: &str) -> Option<i32> {
    if s.len() != 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: i32 = s.parse().ok()?;
    (1500..=2100).contains(&y).then_some(y)
}

fn prov_mask_from_jur(jur: &str) -> u16 {
    match jur {
        "ca-on" => PROV_ON,
        "ca-bc" => PROV_BC,
        "ca-ab" => PROV_AB,
        "ca-qc" => PROV_QC,
        "ca-sk" => PROV_SK,
        "ca-mb" => PROV_MB,
        "ca-nb" => PROV_NB,
        "ca-ns" => PROV_NS,
        "ca-nl" => PROV_NL,
        "ca-pe" => PROV_PE,
        "ca-yt" => PROV_YT,
        "ca-nt" => PROV_NT,
        "ca-nu" => PROV_NU,
        _ => ALL_PROVS,
    }
}

fn top_country(jur: &str) -> &'static str {
    let prefix = jur.split('-').next().unwrap_or(jur);
    match prefix {
        "ca" => "ca",
        "uk" => "uk",
        "us" => "us",
        "au" => "au",
        "nz" => "nz",
        "ie" => "ie",
        "za" => "za",
        "in" => "in",
        "sg" => "sg",
        "hk" => "hk",
        "my" => "my",
        "eu" => "eu",
        "int" => "int",
        _ => "other",
    }
}

/// Quicklaw court-group ID (EN/FR equivalents of the same court share a group ID so `tcj`+`aci`
/// or `fcj`+`acf` are allowed while `aci`+`fcj`, `tcj`+`fcj`, `scj`+`fcj`, `scj`+`bcj` are blocked).
fn ql_group_id(svc: &str) -> Option<u8> {
    Some(match svc {
        "scj" | "acs" => 1,
        "fcj" | "acf" => 2,
        "tcj" | "aci" => 3,
        "oj" => 4,
        "bcj" => 5,
        "aj" => 6,
        "qj" | "jq" => 7,
        "sj" => 8,
        "mj" => 9,
        "nbj" => 10,
        "nsj" => 11,
        "nj" | "nfldj" | "nlj" => 12,
        "peij" => 13,
        "ykj" | "ytj" => 14,
        "nwtj" | "ntj" => 15,
        "nuj" => 16,
        _ => return None,
    })
}

/// Confusable reporter family tag for same-`(vol, page)` OCR-swap rejection.
fn confusable_family_id(canon: &str) -> Option<u8> {
    Some(match canon {
        "fcr" => 1,
        "scr" => 2,
        "bclr" => 3,
        "blr" => 4,
        "bcr" => 5,
        "clr" => 6,
        "dlr" => 7,
        "olr" => 8,
        "cbr" => 9,
        "cr" => 10,
        "mcgill-flr" => 11,
        "rfl" => 12,
        "nr" => 13,
        "ar" => 14,
        "ftr" => 15,
        "mcgill-qr" => 16,
        "or" => 17,
        "br-qc" => 18,
        "kb" => 19,
        _ => return None,
    })
}

/// Verified OCR-confusable reporter pairs that must never share identical `(vol, page)` inside one
/// identity (deliberately excludes legitimate parallel pairs such as `ar`/`wac`).
fn is_confusable_rep_pair(a: u8, b: u8) -> bool {
    let (x, y) = if a < b { (a, b) } else { (b, a) };
    matches!(
        (x, y),
        (1, 2)    // fcr <-> scr
        | (1, 15) // fcr <-> ftr
        | (3, 4)  // bclr <-> blr
        | (3, 5)  // bclr <-> bcr
        | (6, 7)  // clr <-> dlr
        | (7, 8)  // dlr <-> olr
        | (4, 7)  // blr <-> dlr
        | (9, 10) // cbr <-> cr
        | (11, 12) // mcgill-flr <-> rfl
        | (13, 14) // nr <-> ar
        | (16, 17) // mcgill-qr <-> or
        | (18, 19) // br-qc <-> kb
    )
}

/// Closed-series `(start_year, end_year, max_vol)` bounds supplementing `reporters.json`.
/// NEVER caps still-open series (`dlr4th`, `ccc3d`, `cpr4th`, etc.).
fn closed_series_bounds(canon: &str, ed: &str, vol: Option<u32>) -> (Option<i32>, Option<i32>, Option<u32>) {
    match (canon, ed) {
        ("olr", "olr") => (Some(1901), Some(1931), Some(66)),
        ("bcr", "bcr") => (Some(1867), Some(1947), Some(63)),
        ("sasklr", "sasklr") => (Some(1907), Some(1931), Some(25)),
        ("mcgill-mpr", "mpr") => (Some(1929), Some(1968), Some(53)),
        ("cbr", "cbr") => (Some(1920), Some(1960), Some(38)),
        ("cbr", "cbrns") => (Some(1960), Some(1990), Some(80)),
        ("cbr", "cbr3d") => (Some(1990), Some(1998), Some(50)),
        ("cbr", "cbr4th") => (Some(1997), Some(2005), Some(50)),
        ("cbr", "cbr5th") => (Some(2004), Some(2014), Some(100)),
        ("cbr", "cbr6th") => (Some(2012), Some(2022), Some(100)),
        ("bclr", "bclr") => (Some(1977), Some(1986), Some(70)),
        ("bclr", "bclr2d") => (Some(1986), Some(1995), Some(100)),
        ("bclr", "bclr3d") => (Some(1995), Some(2002), Some(100)),
        ("bclr", "bclr4th") => (Some(2002), Some(2011), Some(100)),
        ("bclr", "bclr5th") => (Some(2010), None, Some(100)),
        ("or", "or") => (Some(1882), Some(1973), Some(32)),
        ("or", "or2d") => (Some(1974), Some(1991), Some(75)),
        ("or", "or3d") => (Some(1991), None, Some(220)),
        ("ccc", "ccc") => (Some(1898), Some(1962), Some(133)),
        ("ccc", "cccns") => (Some(1963), Some(1970), None),
        ("ccc", "ccc2d") => (Some(1971), Some(1983), Some(70)),
        ("ccc", "ccc3d") => (Some(1983), None, None),
        ("dlr", "dlr") => (Some(1912), Some(1955), Some(70)),
        ("dlr", "dlr2d") => (Some(1956), Some(1968), Some(70)),
        ("dlr", "dlr3d") => (Some(1969), Some(1984), Some(150)),
        ("dlr", "dlr4th") => (Some(1984), None, None),
        ("cr", "cr") => (Some(1946), Some(1967), Some(50)),
        ("cr", "crns") => (Some(1967), Some(1978), Some(40)),
        ("cr", "cr3d") => (Some(1978), Some(1991), Some(80)),
        ("cr", "cr4th") => (Some(1991), Some(1997), Some(50)),
        ("cr", "cr5th") => (Some(1997), Some(2002), Some(50)),
        ("cr", "cr6th") => (Some(2002), Some(2014), Some(100)),
        ("cr", "cr7th") => (Some(2013), None, Some(100)),
        ("rfl", "rfl") => (Some(1971), Some(1978), Some(30)),
        ("rfl", "rfl2d") => (Some(1978), Some(1986), Some(50)),
        ("rfl", "rfl3d") => (Some(1986), Some(1994), Some(50)),
        ("rfl", "rfl4th") => (Some(1994), Some(2000), Some(50)),
        ("rfl", "rfl5th") => (Some(2000), Some(2004), Some(50)),
        ("rfl", "rfl6th") => (Some(2004), Some(2011), Some(100)),
        ("rfl", "rfl7th") => (Some(2011), Some(2018), Some(100)),
        ("rfl", "rfl8th") => (Some(2017), None, Some(100)),
        ("altalr", "altalr") => (Some(1907), Some(1932), Some(26)),
        ("altalr", "altalr2d") => (Some(1976), Some(1992), Some(85)),
        ("altalr", "altalr3d") => (Some(1992), Some(2002), Some(100)),
        ("altalr", "altalr4th") => (Some(1999), Some(2009), Some(100)),
        ("altalr", "altalr5th") => (Some(2008), Some(2014), Some(100)),
        ("altalr", "altalr6th") => (Some(2013), Some(2020), Some(100)),
        // 7-part year-volume `[YYYY] 1..12 W.W.R. N` publishes 12 vols/yr; 6-part 1st series ended at vol 11.
        ("wwr", "wwr") if vol.is_some_and(|v| v >= 1911) => (Some(1911), None, Some(12)),
        ("wwr", "wwr") => (Some(1911), Some(1916), Some(11)),
        ("wwr", "wwrns") => (Some(1951), Some(1970), Some(75)),
        ("cpr", "cpr") => (Some(1941), Some(1971), Some(65)),
        ("cpr", "cpr2d") => (Some(1971), Some(1984), Some(82)),
        ("cpr", "cpr3d") => (Some(1985), Some(1999), Some(87)),
        // `acws:acws` resumed as digital year-numbered `[2021+] A.C.W.S. N`; cap print vols only (`< 2020`).
        ("acws", "acws") if vol.is_some_and(|v| v < 2020) => (Some(1977), Some(1979), Some(3)),
        ("acws", "acws2d") => (Some(1980), Some(1986), Some(41)),
        ("acws", "acws3d") => (Some(1986), Some(2022), Some(343)),
        ("wcb", "wcb") => (Some(1977), Some(1986), Some(17)),
        ("celr", "celr") => (Some(1972), Some(1986), Some(15)),
        ("celr", "celrns") => (Some(1986), Some(2003), Some(50)),
        ("celr", "celr3d") => (Some(2003), Some(2016), Some(100)),
        ("crr", "crr") => (Some(1982), Some(1990), Some(50)),
        ("blr", "blr") => (Some(1977), Some(1990), Some(50)),
        ("blr", "blr2d") => (Some(1990), Some(2000), Some(50)),
        ("blr", "blr3d") => (Some(1999), Some(2004), Some(50)),
        ("blr", "blr4th") => (Some(2004), Some(2012), Some(100)),
        ("blr", "blr5th") => (Some(2011), Some(2020), Some(100)),
        ("adminlr", "adminlr") => (Some(1983), Some(1991), Some(50)),
        ("adminlr", "adminlr2d") => (Some(1991), Some(1998), Some(50)),
        ("etr", "etr") => (Some(1977), Some(1987), Some(27)),
        ("etr", "etr2d") => (Some(1994), Some(2003), Some(50)),
        ("etr", "etr3d") => (Some(2003), Some(2014), Some(100)),
        ("cclt", "cclt") => (Some(1976), Some(1989), Some(50)),
        ("cclt", "cclt2d") => (Some(1990), Some(2000), Some(50)),
        ("cclt", "cclt3d") => (Some(2000), Some(2013), Some(100)),
        ("immlr", "immlr") => (Some(1978), Some(1986), None),
        ("immlr", "immlr2d") => (Some(1987), Some(2000), Some(50)),
        ("immlr", "immlr3d") => (Some(1999), Some(2011), Some(100)),
        ("clr", "clr") => (Some(1983), Some(1992), Some(50)),
        ("clr", "clr2d") => (Some(1992), Some(2000), Some(50)),
        ("clr", "clr3d") => (Some(2000), Some(2011), Some(100)),
        ("clr", "clr4th") => (Some(2011), Some(2020), Some(100)),
        ("ccel", "ccel") => (Some(1983), Some(1994), Some(50)),
        ("ccel", "ccel2d") => (Some(1994), Some(2000), Some(50)),
        ("ccel", "ccel3d") => (Some(2000), Some(2013), Some(100)),
        ("ccli", "ccli") => (Some(1983), Some(1991), Some(50)),
        ("ccli", "ccli2d") => (Some(1991), Some(1998), Some(50)),
        ("ccli", "ccli3d") => (Some(1998), Some(2003), Some(50)),
        ("ccli", "ccli4th") => (Some(2003), Some(2011), Some(100)),
        ("ccli", "ccli5th") => (Some(2011), Some(2020), Some(100)),
        ("cpc", "cpc") => (Some(1976), Some(1985), Some(50)),
        ("cpc", "cpc2d") => (Some(1985), Some(1992), Some(50)),
        ("cpc", "cpc3d") => (Some(1992), Some(1996), Some(50)),
        ("cpc", "cpc4th") => (Some(1996), Some(2000), Some(50)),
        ("cpc", "cpc5th") => (Some(2000), Some(2004), Some(50)),
        ("cpc", "cpc6th") => (Some(2004), Some(2011), Some(100)),
        ("cpc", "cpc7th") => (Some(2011), Some(2018), Some(100)),
        ("mplr", "mplr") => (Some(1976), Some(1990), Some(50)),
        ("mplr", "mplr2d") => (Some(1990), Some(1999), Some(50)),
        ("mplr", "mplr3d") => (Some(1999), Some(2004), Some(50)),
        ("mplr", "mplr4th") => (Some(2004), Some(2012), Some(100)),
        ("mplr", "mplr5th") => (Some(2012), Some(2021), Some(100)),
        ("mvr", "mvr") => (Some(1978), Some(1987), Some(50)),
        ("mvr", "mvr2d") => (Some(1987), Some(1994), Some(50)),
        ("mvr", "mvr3d") => (Some(1994), Some(2000), Some(50)),
        ("mvr", "mvr4th") => (Some(2000), Some(2004), Some(50)),
        ("mvr", "mvr5th") => (Some(2002), Some(2010), Some(100)),
        ("mvr", "mvr6th") => (Some(2010), Some(2017), Some(100)),
        ("mvr", "mvr7th") => (Some(2016), None, Some(100)),
        ("rpr", "rpr") => (Some(1977), Some(1989), Some(50)),
        ("rpr", "rpr2d") => (Some(1989), Some(1996), Some(50)),
        ("rpr", "rpr3d") => (Some(1996), Some(2002), Some(50)),
        ("rpr", "rpr4th") => (Some(2002), Some(2011), Some(100)),
        ("rpr", "rpr5th") => (Some(2011), Some(2019), Some(100)),
        ("mcgill-ppsac", "ppsac") => (Some(1980), Some(1990), None),
        ("oac", "oac") => (Some(1983), Some(2016), Some(360)),
        ("nr", "nr") => (Some(1974), Some(2016), Some(500)),
        ("nbr", "nbr") => (Some(1825), Some(1969), Some(60)),
        ("nbr", "nbr2d") => (Some(1969), Some(2016), Some(460)),
        ("nsr", "nsr") => (Some(1834), Some(1969), Some(65)),
        ("nsr", "nsr2d") => (Some(1970), Some(2016), Some(390)),
        ("manr", "manr") => (Some(1883), Some(1962), Some(70)),
        ("manr", "manr2d") => (Some(1979), Some(2016), Some(340)),
        ("saskr", "saskr") => (Some(1979), Some(2016), Some(490)),
        ("ar", "ar") => (Some(1976), Some(2016), Some(625)),
        ("bcac", "bcac") => (Some(1991), Some(2016), Some(400)),
        ("wac", "wac") => (Some(1990), Some(2016), Some(680)),
        ("apr", "apr") => (Some(1974), Some(2016), Some(1200)),
        ("nfldpeir", "nfldpeir") => (Some(1971), Some(2016), Some(390)),
        ("er", "er") => (Some(1220), Some(1865), Some(176)),
        ("qbd", "qbd") => (Some(1875), Some(1890), Some(25)),
        ("aller", "aller") => (Some(1936), None, None),
        ("qb", "qb") => (Some(1891), None, None),
        ("ch", "ch") => (Some(1891), None, None),
        ("kb", "kb") => (Some(1901), Some(1952), None),
        ("law-j-qb", "lawjqb") => (Some(1831), Some(1949), Some(150)),
        ("s-ct", "sct") => (Some(1882), None, Some(170)),
        ("l-ed", "led") => (Some(1790), Some(1956), Some(100)),
        ("l-ed", "led2d") => (Some(1956), None, None),
        ("p", "p") => (Some(1883), Some(1931), Some(300)),
        ("nys", "nys") => (Some(1888), Some(1938), Some(300)),
        _ => (None, None, None),
    }
}

/// Bound Canadian print series whose individual volumes never reach page 1000.
fn is_tight_bound_print_reporter(canon: &str) -> bool {
    matches!(
        canon,
        "oac" | "bclr" | "apr" | "cbr" | "etr" | "immlr" | "mvr" | "rfl" | "cpc" | "cpr"
            | "cclt" | "ccli" | "ccel" | "blr" | "adminlr" | "mplr" | "rpr" | "celr" | "clr"
            | "ccc" | "cr" | "wac" | "bcac" | "ar" | "manr" | "saskr" | "nbr" | "nsr"
            | "nfldpeir" | "nr" | "ftr"
    )
}

/// Bound Canadian/Commonwealth print reporters whose individual volumes never reach page 1500.
fn is_bound_print_reporter(canon: &str) -> bool {
    matches!(
        canon,
        "scr" | "fcr" | "ftr" | "dlr" | "ccc" | "or" | "bclr" | "cr" | "cpr" | "cpc"
            | "nr" | "wwr" | "oac" | "bcac" | "ar" | "wac" | "apr" | "nsr" | "nbr"
            | "saskr" | "manr" | "cbr" | "rfl" | "etr" | "crr" | "blr" | "adminlr"
            | "cclt" | "ccli" | "ccel" | "immlr" | "mvr" | "rpr" | "mplr" | "celr"
            | "altalr" | "olr" | "bcr" | "sasklr" | "mcgill-mpr" | "excr" | "cmar"
            | "nfldpeir" | "peir" | "nwtr" | "yr" | "wcb" | "lcr" | "crappr" | "tlr"
    )
}

/// Check print-reporter page hygiene: reject `"0"`, OCR junk trailing letters (e.g. `164l`),
/// range pages kept in canonical keys (e.g. `319-320`), and wild page numbers (`>= 1500` on
/// bound print reporters, `>= 5000` on `acws`).
fn page_hygiene_ok(canon: &str, page: &str) -> (bool, Option<u32>) {
    if page.is_empty() || page == "0" {
        return (false, None);
    }
    if let Some(n) = parse_u32_strict(page) {
        if n == 0 {
            return (false, None);
        }
        if is_tight_bound_print_reporter(canon) && n >= 1000 {
            return (false, None);
        }
        if is_bound_print_reporter(canon) && n >= 1500 {
            return (false, None);
        }
        if canon == "us" && n >= 2000 {
            return (false, None);
        }
        if canon == "acws" && n >= 5000 {
            return (false, None);
        }
        return (true, Some(n));
    }
    // Allow genuine hyphenated/prefixed page codes (`chrr` `d-1500`, `cllc` `210-001`, `cr3d` `s-10`, `ilr` `i-6231`, `fc` `f-3`).
    if let Some((left, right)) = page.split_once('-') {
        if let (Some(l), Some(r)) = (parse_u32_strict(left), parse_u32_strict(right)) {
            // Reject page ranges like `319-320` on ordinary print series (preserve CLLC `210-001` where right is zero-padded or < left).
            if canon != "cllc" && l >= 10 && r > l && r.saturating_sub(l) <= 50 {
                return (false, None);
            }
            return (true, None);
        }
        return (true, None);
    }
    // Reject trailing OCR junk letters on numeric pages except legal note/folio suffixes (`n`, `a`, `b`).
    let bytes = page.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_digit() && bytes[bytes.len() - 1].is_ascii_alphabetic() {
        let last = bytes[bytes.len() - 1].to_ascii_lowercase();
        let all_digits_prefix = bytes[..bytes.len() - 1].iter().all(u8::is_ascii_digit);
        if all_digits_prefix && !matches!(last, b'n' | b'a' | b'b') {
            return (false, None);
        }
    }
    (true, None)
}

/// Recognized database services and their `(prov_mask, flags, bilingual_pair)`.
fn database_service_info(svc: &str) -> Option<(u16, u32, bool)> {
    use kflags::*;
    let info = match svc {
        // Supreme Court Quicklaw
        "scj" | "acs" => (ALL_PROVS, SUPREME | CANADIAN_DB, false),
        // Federal non-tax Quicklaw
        "fcj" | "acf" => (PROV_FED, FED_NON_SCC | FED_NON_TAX | PROV_QL | CANADIAN_DB, false),
        // Tax Court Quicklaw (disjoint from non-tax Federal AND SCC)
        "tcj" | "aci" => (PROV_FED, FED_NON_SCC | TAX_EXCL | PROV_QL | CANADIAN_DB, false),
        // Provincial Quicklaw (never SCC)
        "oj" => (PROV_ON, PROV_QL | CANADIAN_DB, false),
        "bcj" => (PROV_BC, PROV_QL | CANADIAN_DB, false),
        "aj" => (PROV_AB, PROV_QL | CANADIAN_DB, false),
        "qj" | "jq" => (PROV_QC, PROV_QL | CANADIAN_DB, false),
        "sj" => (PROV_SK, PROV_QL | CANADIAN_DB, false),
        "mj" => (PROV_MB, PROV_QL | CANADIAN_DB, false),
        "nbj" => (PROV_NB, PROV_QL | CANADIAN_DB, false),
        "nsj" => (PROV_NS, PROV_QL | CANADIAN_DB, false),
        "nj" | "nfldj" | "nlj" => (PROV_NL, PROV_QL | CANADIAN_DB, false),
        "peij" => (PROV_PE, PROV_QL | CANADIAN_DB, false),
        "ykj" | "ytj" => (PROV_YT, PROV_QL | CANADIAN_DB, false),
        "nwtj" | "ntj" => (PROV_NT, PROV_QL | CANADIAN_DB, false),
        "nuj" => (PROV_NU, PROV_QL | CANADIAN_DB, false),
        // National & provincial Carswell (SCC appeals CAN carry provincial Carswell; consecutive EN/FR IDs)
        "carswellnat" => (ALL_PROVS, CANADIAN_DB, true),
        "carswellont" => (PROV_ON, CANADIAN_DB, true),
        "carswellbc" => (PROV_BC | PROV_YT, CANADIAN_DB, true),
        "carswellalta" => (PROV_AB | PROV_NT | PROV_NU, CANADIAN_DB, true),
        "carswellque" => (PROV_QC, CANADIAN_DB, true),
        "carswellsask" => (PROV_SK, CANADIAN_DB, true),
        "carswellman" => (PROV_MB, CANADIAN_DB, true),
        "carswellnb" => (PROV_NB, CANADIAN_DB, true),
        "carswellns" => (PROV_NS, CANADIAN_DB, true),
        "carswellnfld" => (PROV_NL, CANADIAN_DB, true),
        "carswellpei" => (PROV_PE, CANADIAN_DB, true),
        "carswellyukon" => (PROV_YT | PROV_BC, CANADIAN_DB, true),
        "carswellnwt" => (PROV_NT | PROV_AB, CANADIAN_DB, true),
        "carswellnun" => (PROV_NU | PROV_AB, CANADIAN_DB, true),
        // Quebec databases (EYB/REJB can assign consecutive EN/FR IDs; SCC appeals allowed)
        "eyb" | "rejb" => (PROV_QC, CANADIAN_DB, true),
        "az" | "soquij" => (PROV_QC, CANADIAN_DB, false),
        // Canadian tribunal Quicklaw databases
        "clad" | "chrd" => (PROV_FED, FED_NON_SCC | PROV_QL | CANADIAN_DB, false),
        "bcipcd" => (PROV_BC, PROV_QL | CANADIAN_DB, false),
        "oipcd" | "olrbd" => (PROV_ON, PROV_QL | CANADIAN_DB, false),
        // International legal databases
        "wl" | "lexis" => (ALL_PROVS, 0, false),
        _ => return None,
    };
    Some(info)
}

fn regional_reporter_mask(canon: &str) -> Option<u16> {
    match canon {
        "wwr" => Some(PROV_WESTERN),
        "wac" => Some(PROV_WESTERN_TERR),
        "apr" | "mcgill-mpr" => Some(PROV_ATLANTIC),
        "ar" | "altalr" | "awld" => Some(PROV_AB | PROV_NT | PROV_NU),
        "bclr" | "bcr" | "bcwld" | "bcac" => Some(PROV_BC | PROV_YT),
        _ => None,
    }
}

fn reporter_rank(kind: ReporterKind) -> u8 {
    match kind {
        ReporterKind::Official => 1,
        ReporterKind::General => 2,
        ReporterKind::Specialty => 3,
        ReporterKind::Database => 5,
        ReporterKind::Digest => 6,
    }
}

/// Inspect a canonical citation key (`4:...`) to derive its structural validity, slot, court-level
/// flags, edition bounds, jurisdiction/province, year, and canonical ranking.
pub(crate) fn inspect_key(key: &str) -> KeyMeta {
    use kflags::*;
    let invalid = KeyMeta {
        kind: KeyKind::Other,
        valid: false,
        rank: 7,
        flags: 0,
        slot: None,
        year: None,
        exact_year: false,
        ed_start: None,
        ed_end: None,
        prov_mask: ALL_PROVS,
        country: None,
        ql_tag: None,
        confusable_vp: None,
        print_page: None,
        neutral_yr_num: None,
        fcr_fc_yr_num: None,
    };
    let Some(rest) = key.strip_prefix("4:") else { return invalid };
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() < 3 {
        return invalid;
    }
    let reg = registry();
    match parts[0] {
        "neutral" => {
            // 4:neutral:<year>:<court>:<num>
            if parts.len() < 4 {
                return invalid;
            }
            let year = parse_year(parts[1]);
            let court_id = parts[2];
            // Canada adopted SCC neutral citations in 2000 (mirrors `common_law_cite::key`),
            // and never issues > 200 neutral decisions/year (blocks Indian INSC & typo serials).
            if matches!(court_id, "scc" | "csc")
                && (year.is_some_and(|y| y < 2000) || parse_u32_strict(parts[3]).is_some_and(|n| n > 200))
            {
                return invalid;
            }
            // Exact `courts.json` allowlist: eliminates all unregistered/typo neutral tokens.
            let Some(court) = reg.court(court_id) else {
                return invalid;
            };
            let jur = court.jurisdiction();
            let is_supreme = matches!(court_id, "scc" | "csc");
            let is_fed_non_scc = jur == "ca" && !is_supreme;
            let is_tax = matches!(court_id, "tcc" | "cci");
            let is_fc = matches!(court_id, "fc" | "cf" | "fct" | "cfpi");
            let is_fca = matches!(court_id, "fca" | "caf");
            let is_cmac = matches!(court_id, "cmac" | "cacm");
            let is_fed_non_tax = is_fc || is_fca || is_cmac || matches!(court_id, "excc");
            let is_prov = jur.starts_with("ca-");
            let is_trial_prov = is_prov
                && matches!(court.level(), CourtLevel::SuperiorTrial | CourtLevel::InferiorTrial | CourtLevel::Tribunal)
                && court_id != "onsc";
            let prov_mask = if is_fed_non_scc {
                PROV_FED
            } else {
                prov_mask_from_jur(jur)
            };
            let mut flags = 0u32;
            if is_supreme {
                flags |= SUPREME;
            } else {
                flags |= NON_SCC_NEUTRAL;
            }
            if is_fed_non_scc { flags |= FED_NON_SCC; }
            if is_tax { flags |= TAX_EXCL; }
            if is_fed_non_tax { flags |= FED_NON_TAX; }
            if is_fca { flags |= FCA_NEUTRAL; }
            if is_fc { flags |= FC_NEUTRAL; }
            if is_cmac { flags |= CMAC_NEUTRAL; }
            if is_prov { flags |= PROV_NEUTRAL; }
            if is_trial_prov { flags |= TRIAL_PROV_NEUTRAL; }
            if matches!(court_id, "ukpc" | "ukhl") { flags |= UK_PC_REPORT; }
            if matches!(court_id, "ewhc" | "ewca-civ" | "ewca-crim") { flags |= UK_LOWER_NEUTRAL; }
            let valid = year.is_some() && !parts[3].is_empty();
            let neutral_yr_num = year.zip(parse_u32_strict(parts[3]));
            KeyMeta {
                kind: KeyKind::Neutral,
                valid,
                rank: 0,
                flags,
                slot: Some(SlotKind::Unique(fnv1a64(b"neutral"))),
                year,
                exact_year: true,
                ed_start: None,
                ed_end: None,
                prov_mask,
                country: Some(top_country(jur)),
                ql_tag: None,
                confusable_vp: None,
                print_page: None,
                neutral_yr_num,
                fcr_fc_yr_num: None,
            }
        }
        "canlii" => {
            // 4:canlii:<year>:<num>
            let year = parse_year(parts[1]);
            let num = parse_u32_strict(parts[2]);
            let valid = year.is_some() && num.is_some() && num != year.map(|y| y as u32);
            KeyMeta {
                kind: KeyKind::CanLii,
                valid,
                rank: 4,
                flags: CANADIAN_DB,
                slot: Some(SlotKind::Unique(fnv1a64(b"canlii"))),
                year,
                exact_year: true,
                ed_start: None,
                ed_end: None,
                prov_mask: ALL_PROVS,
                country: Some("ca"),
                ql_tag: None,
                confusable_vp: None,
                print_page: None,
                neutral_yr_num: None,
                fcr_fc_yr_num: None,
            }
        }
        "reporter" => {
            // 4:reporter:<canon>:<edition>:<tail...>
            if parts.len() < 5 {
                return invalid;
            }
            let canon = parts[1];
            let ed = parts[2];
            if canon == "unknown" || canon.is_empty() || ed.is_empty() {
                return invalid;
            }
            // Non-existent series guard (`D.L.R.` is still 4th series).
            if canon == "dlr" && ed == "dlr5th" {
                return invalid;
            }
            let Some(rep) = reg.reporter(canon) else {
                return invalid;
            };
            let tail = &parts[3..];
            let last = *tail.last().unwrap_or(&"");
            // Print-reporter page hygiene (rejects 0, OCR junk `164l`, range `319-320`, wild pages).
            let (pg_ok, print_page) = page_hygiene_ok(canon, last);
            if !pg_ok {
                return invalid;
            }
            // Reject C.L.L.C. paragraph-series misparsed as page (`99 C.L.L.C. 210-001` -> page 210).
            if canon == "cllc" && matches!(last, "210" | "220" | "230" | "14") {
                return invalid;
            }
            // Reject 5+ digit typo volumes (e.g. `[1948]1 S.C.R.` -> vol 19481).
            for &seg in &tail[..tail.len() - 1] {
                if let Some(v) = parse_u32_strict(seg) {
                    if v >= 10_000 {
                        return invalid;
                    }
                }
            }
            // Reject 7-part dup-year `year == vol` keys (except `sc-scot:sc`), catches `fcr:fc:YYYY:YYYY:N` & `gtc:2005:2005:N`.
            if tail.len() == 3 && tail[0] == tail[1] && canon != "sc-scot" && parse_year(tail[0]).is_some() {
                return invalid;
            }

            let year = parse_year(tail[0]);
            let vol_u32 = if tail.len() == 3 {
                parse_u32_strict(tail[1])
            } else if year.is_none() {
                parse_u32_strict(tail[0])
            } else {
                None
            };

            // Reject `wlr` in impossible gap era 1917..=1952 (CA Western LR ended 1916; UK Weekly LR began 1953).
            if canon == "wlr" && year.is_some_and(|y| (1917..=1952).contains(&y)) {
                return invalid;
            }
            // Reject 6-part `fcr` (`fc`/`fcr`) keys for years >= 1974 (Federal Court Reports have volumes
            // `[YYYY] 1..4 F.C./F.C.R.` since 1974; 6-part keys are dropped volumes or neutral leaks).
            if canon == "fcr" && matches!(ed, "fc" | "fcr") && tail.len() == 2 && year.is_some_and(|y| y >= 1974) {
                return invalid;
            }
            // Reject 6-part dropped-volume `scr` keys in multi-volume years (1952-1953 and 1975+).
            if canon == "scr" && tail.len() == 2 && year.is_some_and(|y| matches!(y, 1952..=1953) || y >= 1975) {
                return invalid;
            }
            // Reject impossible volumes in 7-part year-volume reporters (`[YYYY] VOL REP PAGE`).
            if tail.len() == 3 {
                if let (Some(y), Some(v)) = (year, vol_u32) {
                    let bad_yv_vol = match (canon, ed) {
                        ("fcr", "fc" | "fcr") => v == 0 || v > 4,
                        ("scr", "scr") => {
                            v == 0
                                || v > 4
                                || (v >= 2 && (matches!(y, 1925..=1951) || matches!(y, 1954..=1969)))
                        }
                        ("dlr", "dlr") => v == 0 || v > if y == 1955 { 5 } else { 4 },
                        ("ac", "ac") | ("qb", "qb") | ("kb", "kb") | ("ch", "ch") | ("nzlr", "nzlr") => v == 0 || v > 3,
                        ("wlr", "wlr") if y >= 1953 => v == 0 || v > 4,
                        ("dtc", "dtc") => v >= 100,
                        ("ccc", "cccns") => v == 0 || v > 5,
                        _ => false,
                    };
                    if bad_yv_vol {
                        return invalid;
                    }
                }
            }
            // Reject dated UK/Commonwealth reporters before their official start or after their close.
            if let Some(y) = year {
                let bad_dated_era = match (canon, ed) {
                    ("aller", "aller") => y < 1936,
                    ("qb", "qb") | ("ch", "ch") => y < 1891,
                    ("kb", "kb") => !(1901..=1952).contains(&y),
                    _ => false,
                };
                if bad_dated_era {
                    return invalid;
                }
            }
            // Determine whether this reporter/edition ever uses year-volume numbering.
            let ed_obj = rep.editions().iter().find(|e| fold_ascii_eq(e.abbreviation(), ed));
            let allows_year_vol = rep.year_volume()
                || ed_obj.is_some_and(|e| e.numbering().iter().any(Numbering::year_volume))
                || matches!(canon, "acws" | "ilr-ca" | "mcgill-rpc" | "own");
            // Reject year-in-volume-slot (`1850..=2100`) on sequential-only reporters!
            if !allows_year_vol && tail.len() == 2 {
                if let Some(v) = parse_u32_strict(tail[0]) {
                    if (1850..=2100).contains(&v) {
                        return invalid;
                    }
                }
            }

            // Closed-series volume ceiling & edition-run year bounds.
            let (cb_start, cb_end, max_vol) = closed_series_bounds(canon, ed, parse_u32_strict(tail[0]));
            if let (Some(mv), Some(v)) = (max_vol, vol_u32) {
                if v > mv {
                    return invalid;
                }
            }
            let reg_start = ed_obj.and_then(Edition::start).map(i32::from);
            let reg_end = ed_obj.and_then(Edition::end).map(i32::from);
            // `wlr` covers both Canadian Western Law Reporter (1905-1916) and UK Weekly Law Reports (1953+);
            // the 1917..=1952 gap is already rejected above, so do not clamp 1905-1916 against UK start 1953.
            let ed_start = if canon == "wlr" && year.is_some_and(|y| y <= 1916) {
                Some(1905)
            } else {
                cb_start.or(reg_start)
            };
            let ed_end = cb_end.or(reg_end);

            let verified = rep.verified();
            let rank = if verified { reporter_rank(rep.kind()) } else { 3 };
            let jur = rep.jurisdiction();
            let is_supreme = canon == "scr" || {
                let cs = rep.courts();
                cs.len() == 1 && cs.first() == Some("scc")
            };
            // NOTE: `dtc` is intentionally NOT in `is_federal_non_scc` because Dominion Tax Cases
            // reports Supreme Court of Canada tax decisions (`2005 SCC 54`, `2002 SCC 46`, etc.)!
            let is_fed_non_scc = matches!(canon, "fcr" | "ftr" | "excr" | "cmar") || {
                let cs = rep.courts();
                !cs.is_empty() && cs.iter().all(|c| matches!(c, "fc" | "fca" | "fct" | "tcc" | "excc" | "cmac"))
            };
            let is_fed_non_tax = matches!(canon, "fcr" | "ftr" | "excr" | "cmar");
            let prov_mask = if is_fed_non_scc {
                PROV_FED
            } else {
                regional_reporter_mask(canon)
                    .unwrap_or_else(|| jur.map_or(ALL_PROVS, prov_mask_from_jur))
            };
            let mut flags = 0u32;
            if is_supreme { flags |= SUPREME; }
            if is_fed_non_scc { flags |= FED_NON_SCC; }
            if is_fed_non_tax { flags |= FED_NON_TAX; }
            if canon == "ftr" { flags |= FTR; }
            if matches!(canon, "bcac" | "wac" | "qac") { flags |= APPELLATE_ONLY; }
            if canon == "nr" { flags |= NR; }
            if canon == "cmar" { flags |= CMAR; }
            if is_bound_print_reporter(canon) { flags |= BOUND_PRINT; }
            if canon == "fcr" && ed == "fc" { flags |= FCR_FC; }
            if canon == "aller" && ed == "allerrep" { flags |= ALLER_REPRINT; }
            if canon == "us" {
                if let Some(v) = vol_u32 {
                    if v < 352 { flags |= US_PRE_LED2D; } else { flags |= US_LED2D_ERA; }
                }
            }
            if canon == "l-ed" && ed == "led" { flags |= LED1; }
            if canon == "l-ed" && ed == "led2d" { flags |= LED2; }
            if canon == "ac" { flags |= UK_AC; }
            if jur == Some("uk")
                && matches!(canon, "ac" | "appcas" | "aller" | "er" | "tlr" | "wlr" | "kb" | "qb" | "ch" | "pc" | "lloyds")
            {
                flags |= UK_PC_REPORT;
            }
            let country = if canon == "wlr" && year.is_some_and(|y| y <= 1916) {
                Some("ca")
            } else {
                jur.map(top_country)
            };
            let slot_hash = fnv1a64(b"reporter:") ^ fnv1a64(canon.as_bytes()).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let slot = if canon == "fcr"
                && matches!(ed, "fc" | "fcr")
                && year.is_some_and(|y| (2001..=2004).contains(&y))
            {
                if let (Some(y), Some(v), Some(p)) = (year, vol_u32, print_page) {
                    SlotKind::FcrRename { slot: slot_hash, is_fcr: ed == "fcr", year: y, vol: v, page: p }
                } else {
                    SlotKind::Unique(slot_hash)
                }
            } else {
                SlotKind::Unique(slot_hash)
            };
            let confusable_vp = confusable_family_id(canon).and_then(|cid| {
                let v = vol_u32.or_else(|| year.map(|y| y as u32))?;
                let p = print_page?;
                Some((cid, v, p))
            });
            let fcr_fc_yr_num = if canon == "fcr" && ed == "fc" && tail.len() == 2 {
                year.zip(parse_u32_strict(last))
            } else {
                None
            };
            KeyMeta {
                kind: KeyKind::Reporter,
                valid: true,
                rank,
                flags,
                slot: Some(slot),
                year,
                exact_year: false,
                ed_start,
                ed_end,
                prov_mask,
                country,
                ql_tag: None,
                confusable_vp,
                print_page: is_bound_print_reporter(canon).then_some(print_page).flatten(),
                neutral_yr_num: None,
                fcr_fc_yr_num,
            }
        }
        "database" => {
            // 4:database:<svc>:<year>:<num>
            if parts.len() < 4 {
                return invalid;
            }
            let svc = parts[1];
            let Some((prov_mask, flags, bilingual)) = database_service_info(svc) else {
                return invalid;
            };
            let year = parse_year(parts[2]);
            let num = parts[3].parse::<i64>().ok();
            // Reject database number equal to its own year (`EYB 2009-163012` misread as 2009:2009),
            // non-positive numbers, and impossible per-service Quicklaw serial spikes.
            let serial_bad = num.is_some_and(|n| match svc {
                "scj" | "acs" => n > 200,
                "fcj" | "acf" => n > 3000,
                "mj" | "nsj" => n > 1000,
                "bcj" => n > 4500,
                _ => false,
            });
            let valid = !serial_bad
                && year.is_some()
                && num.is_some()
                && year.zip(num).is_some_and(|(y, n)| i64::from(y) != n && n > 0);
            if !valid {
                return invalid;
            }
            let (y, n) = (year.unwrap(), num.unwrap());
            let slot_hash = fnv1a64(b"database:") ^ fnv1a64(svc.as_bytes()).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let slot = if bilingual {
                SlotKind::BilingualPair { slot: slot_hash, year: y, num: n }
            } else {
                SlotKind::Unique(slot_hash)
            };
            KeyMeta {
                kind: KeyKind::Database,
                valid: true,
                rank: 5,
                flags,
                slot: Some(slot),
                year: Some(y),
                exact_year: true,
                ed_start: None,
                ed_end: None,
                prov_mask,
                country: if flags & CANADIAN_DB != 0 { Some("ca") } else { None },
                ql_tag: ql_group_id(svc).map(|gid| (gid, y, n)),
                confusable_vp: None,
                print_page: None,
                neutral_yr_num: None,
                fcr_fc_yr_num: None,
            }
        }
        _ => invalid,
    }
}

/// Public check whether a canonical citation key passes all structural hygiene rules.
pub fn is_valid_alias_key(key: &str) -> bool {
    inspect_key(key).valid
}

// ---------------------------------------------------------------------------
// Gated Equivalence-Class Union-Find (Transitive Cluster Invariants)
// ---------------------------------------------------------------------------

/// Reason a candidate parallel edge was rejected by the compatibility gates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GateReject {
    KeptApart,
    Size,
    Slot,
    Year,
    Supreme,
    CourtLevel,
    Province,
    Scope,
    OcrSwap,
}

#[derive(Clone, Debug)]
struct GroupState {
    size: u32,
    flags: u32,
    slots: Vec<SlotKind>,
    min_exact_year: Option<i32>,
    max_exact_year: Option<i32>,
    min_neutral_year: Option<i32>,
    min_dated_rep_year: Option<i32>,
    min_any_year: Option<i32>,
    max_any_year: Option<i32>,
    /// Tightest `[max_ed_start, min_ed_end]` edition-run bounds of reporters in this group.
    max_ed_start: Option<i32>,
    min_ed_end: Option<i32>,
    prov_mask: u16,
    country: Option<&'static str>,
    non_ca_uk_country: bool,
    ql_tags: Vec<(u8, i32, i64)>,
    confusable_vps: Vec<(u8, u32, u32)>,
    print_pages: Vec<u32>,
    neutral_yr_num: Option<(i32, u32)>,
    fcr_fc_yr_num: Option<(i32, u32)>,
    members: Vec<u32>,
}

impl GroupState {
    fn single(id: u32, meta: KeyMeta) -> Self {
        let non_ca_uk = meta.country.is_some_and(|c| c != "ca" && c != "uk");
        Self {
            size: 1,
            flags: meta.flags,
            slots: meta.slot.into_iter().collect(),
            min_exact_year: if meta.exact_year { meta.year } else { None },
            max_exact_year: if meta.exact_year { meta.year } else { None },
            min_neutral_year: (meta.kind == KeyKind::Neutral).then_some(meta.year).flatten(),
            min_dated_rep_year: (meta.kind == KeyKind::Reporter && meta.flags & kflags::ALLER_REPRINT == 0)
                .then_some(meta.year)
                .flatten(),
            min_any_year: meta.year,
            max_any_year: meta.year,
            max_ed_start: meta.ed_start,
            min_ed_end: meta.ed_end,
            prov_mask: meta.prov_mask,
            country: meta.country,
            non_ca_uk_country: non_ca_uk,
            ql_tags: meta.ql_tag.into_iter().collect(),
            confusable_vps: meta.confusable_vp.into_iter().collect(),
            print_pages: meta.print_page.into_iter().collect(),
            neutral_yr_num: meta.neutral_yr_num,
            fcr_fc_yr_num: meta.fcr_fc_yr_num,
            members: vec![id],
        }
    }
}

fn opt_min(a: Option<i32>, b: Option<i32>) -> Option<i32> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

fn opt_max(a: Option<i32>, b: Option<i32>) -> Option<i32> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, y) => x.or(y),
    }
}

fn slots_compatible(sa: &[SlotKind], sb: &[SlotKind]) -> bool {
    let slot_id = |s: SlotKind| match s {
        SlotKind::Unique(h) | SlotKind::BilingualPair { slot: h, .. } | SlotKind::FcrRename { slot: h, .. } => h,
    };
    for &a in sa {
        for &b in sb {
            if slot_id(a) != slot_id(b) {
                continue;
            }
            match (a, b) {
                (
                    SlotKind::BilingualPair { slot: ha, year: ya, num: na },
                    SlotKind::BilingualPair { year: yb, num: nb, .. },
                ) => {
                    if ya != yb || (na - nb).abs() > 1 {
                        return false;
                    }
                    let count_a = sa.iter().filter(|s| slot_id(**s) == ha).count();
                    let count_b = sb.iter().filter(|s| slot_id(**s) == ha).count();
                    if count_a + count_b > 2 {
                        return false;
                    }
                }
                (
                    SlotKind::FcrRename { slot: ha, is_fcr: fa, year: ya, vol: va, page: pa },
                    SlotKind::FcrRename { is_fcr: fb, year: yb, vol: vb, page: pb, .. },
                ) => {
                    if fa == fb || ya != yb || va != vb || pa != pb {
                        return false;
                    }
                    let count_a = sa.iter().filter(|s| slot_id(**s) == ha).count();
                    let count_b = sb.iter().filter(|s| slot_id(**s) == ha).count();
                    if count_a + count_b > 2 {
                        return false;
                    }
                }
                _ => return false,
            }
        }
    }
    true
}

/// Gate-checked Union-Find shared by [`AliasDiscoverer`], [`crate::CitatorBuilder`], and [`audit_alias_map`].
pub(crate) struct GatedUnionFind {
    parent: Vec<u32>,
    groups: Vec<GroupState>,
    kept_apart: FxHashSet<(u32, u32)>,
    max_exact_year_gap: i32,
    max_reporter_year_gap: i32,
    max_group_size: u32,
}

impl GatedUnionFind {
    pub(crate) fn new(
        metas: &[KeyMeta],
        kept_apart: FxHashSet<(u32, u32)>,
        max_exact_year_gap: i32,
        max_reporter_year_gap: i32,
        max_group_size: usize,
    ) -> Self {
        let n = metas.len();
        let groups = metas.iter().enumerate().map(|(i, &m)| GroupState::single(i as u32, m)).collect();
        Self {
            parent: (0..n as u32).collect(),
            groups,
            kept_apart,
            max_exact_year_gap,
            max_reporter_year_gap,
            max_group_size: max_group_size.max(2) as u32,
        }
    }

    pub(crate) fn find(&mut self, mut x: u32) -> u32 {
        while self.parent[x as usize] != x {
            let p = self.parent[x as usize];
            self.parent[x as usize] = self.parent[p as usize];
            x = p;
        }
        x
    }

    /// Attempt to merge the equivalence groups of `a` and `b`.
    /// Hard structural & court-exclusivity invariants (`kept_apart`, `slot`, `size`, `supreme` vs
    /// non-SCC neutral, `tax` vs non-tax federal, `fcr:fc` neutral leak) hold even for `own_metadata`.
    pub(crate) fn try_union(&mut self, a: u32, b: u32, own_metadata: bool) -> Result<bool, GateReject> {
        use kflags::*;
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return Ok(false);
        }
        let (ga, gb) = (&self.groups[ra as usize], &self.groups[rb as usize]);
        let combined_size = ga.size + gb.size;
        if combined_size > self.max_group_size {
            return Err(GateReject::Size);
        }
        if !self.kept_apart.is_empty() {
            for &ma in &ga.members {
                for &mb in &gb.members {
                    let pair = if ma < mb { (ma, mb) } else { (mb, ma) };
                    if self.kept_apart.contains(&pair) {
                        return Err(GateReject::KeptApart);
                    }
                }
            }
        }
        if !slots_compatible(&ga.slots, &gb.slots) {
            return Err(GateReject::Slot);
        }

        let cf = ga.flags | gb.flags;
        let combined_prov = ga.prov_mask & gb.prov_mask;
        let min_any = opt_min(ga.min_any_year, gb.min_any_year);
        let max_any = opt_max(ga.max_any_year, gb.max_any_year);
        let min_ex = opt_min(ga.min_exact_year, gb.min_exact_year);
        let max_ex = opt_max(ga.max_exact_year, gb.max_exact_year);
        let min_neutral = opt_min(ga.min_neutral_year, gb.min_neutral_year);
        let min_dated_rep = opt_min(ga.min_dated_rep_year, gb.min_dated_rep_year);
        let max_ed_start = opt_max(ga.max_ed_start, gb.max_ed_start);
        let min_ed_end = opt_min(ga.min_ed_end, gb.min_ed_end);
        let combined_neutral_yn = ga.neutral_yr_num.or(gb.neutral_yr_num);
        let combined_fcr_fc_yn = ga.fcr_fc_yr_num.or(gb.fcr_fc_yr_num);

        // Hard court-level & neutral-leak invariants (hold even on own_metadata to block corrupted upstream headers!).
        // SCC (`SUPREME`) never merges with any other neutral court (incl. UKPC appeals) or UK report series.
        if cf & SUPREME != 0
            && cf & (NON_SCC_NEUTRAL | UK_PC_REPORT | FED_NON_SCC | TAX_EXCL | PROV_QL) != 0
        {
            return Err(GateReject::Supreme);
        }
        // Tax Court (`tcc`/`tcj`/`aci`) is strictly disjoint from non-tax Federal (`fc`/`fca`/`fcr`/`ftr`/`fcj`).
        if cf & TAX_EXCL != 0 && cf & FED_NON_TAX != 0 {
            return Err(GateReject::CourtLevel);
        }
        // `fcr:fc` neutral-as-reporter leak (`4:reporter:fcr:fc:<yr>:<num>` paired with `4:neutral:<yr>:fc:<num>`).
        if cf & FC_NEUTRAL != 0 && cf & FCR_FC != 0 {
            if let (Some(nyn), Some(fyn)) = (combined_neutral_yn, combined_fcr_fc_yn) {
                if nyn == fyn {
                    return Err(GateReject::CourtLevel);
                }
            }
        }

        if !own_metadata {
            // `F.T.R.` routinely reports both `FC`/`FCTD` and `FCA` decisions, but never `SCC` merits.
            if cf & FTR != 0 && cf & SUPREME != 0 {
                return Err(GateReject::CourtLevel);
            }
            // UK `A.C.` reports apex/PC/HL/UKSC appeals, never lower `EWHC` or `EWCA` neutrals.
            if cf & UK_AC != 0 && cf & UK_LOWER_NEUTRAL != 0 {
                return Err(GateReject::CourtLevel);
            }
            // US Supreme Court `L.Ed.` 1st series ends at `351 U.S.`; `L.Ed.2d` begins at `352 U.S.`.
            if (cf & US_PRE_LED2D != 0 && cf & LED2 != 0) || (cf & US_LED2D_ERA != 0 && cf & LED1 != 0) {
                return Err(GateReject::Year);
            }
            // Appellate-only regional reporters (`bcac`/`wac`/`qac`) cannot merge with trial provincial neutrals.
            if cf & APPELLATE_ONLY != 0 && cf & TRIAL_PROV_NEUTRAL != 0 {
                return Err(GateReject::CourtLevel);
            }
            // `N.R.` covers Federal/SCC/CMAC only, never provincial courts.
            if cf & NR != 0 && cf & PROV_NEUTRAL != 0 {
                return Err(GateReject::CourtLevel);
            }
            // `C.M.A.R.` covers CMAC (or SCC) only.
            if cf & CMAR != 0 && cf & NON_SCC_NEUTRAL != 0 && cf & CMAC_NEUTRAL == 0 {
                return Err(GateReject::CourtLevel);
            }
            // Cross-Quicklaw same-`(year, serial)` 1-letter typo gate (`aci`/`fcj`, `tcj`/`fcj`, `scj`/`fcj`, `scj`/`bcj`).
            for &(ta, ya, na) in &ga.ql_tags {
                for &(tb, yb, nb) in &gb.ql_tags {
                    if ta != tb && ya == yb && na == nb {
                        return Err(GateReject::OcrSwap);
                    }
                }
            }
            // Confusable-reporter same-`(vol, page)` OCR-swap gate (`fcr/scr`, `bclr/blr`, `clr/dlr`, etc.).
            for &(fa, va, pa) in &ga.confusable_vps {
                for &(fb, vb, pb) in &gb.confusable_vps {
                    if va == vb && pa == pb && is_confusable_rep_pair(fa, fb) {
                        return Err(GateReject::OcrSwap);
                    }
                }
            }
            // Bound-print page == group year (`>= 1900`) or == neutral decision number (`>= 500`) leak check.
            let check_pages = |pages: &[u32], yr_lo: Option<i32>, yr_hi: Option<i32>, nyn: Option<(i32, u32)>| -> bool {
                for &p in pages {
                    if p >= 1900 && (yr_lo == Some(p as i32) || yr_hi == Some(p as i32)) {
                        return false;
                    }
                    if let Some((_, num)) = nyn {
                        if num >= 500 && p == num {
                            return false;
                        }
                    }
                }
                true
            };
            if !check_pages(&ga.print_pages, min_any, max_any, combined_neutral_yn)
                || !check_pages(&gb.print_pages, min_any, max_any, combined_neutral_yn)
            {
                return Err(GateReject::OcrSwap);
            }

            // Cross-country scope gate (except pre-1956 UK Privy Council appeals).
            if let (Some(ca), Some(cb)) = (ga.country, gb.country) {
                if ca != cb {
                    let pc_pair = matches!((ca, cb), ("ca", "uk") | ("uk", "ca"))
                        && cf & UK_PC_REPORT != 0
                        && max_any.is_none_or(|y| y <= 1955);
                    if !pc_pair {
                        return Err(GateReject::Scope);
                    }
                }
            }
            if cf & CANADIAN_DB != 0 && (ga.non_ca_uk_country || gb.non_ca_uk_country) {
                return Err(GateReject::Scope);
            }
            // Province gate: non-SCC identities cannot merge incompatible Canadian provinces.
            if cf & SUPREME == 0 && combined_prov == 0 {
                return Err(GateReject::Province);
            }
            // Year proximity gate.
            if let (Some(lo), Some(hi)) = (min_ex, max_ex) {
                if hi - lo > self.max_exact_year_gap {
                    return Err(GateReject::Year);
                }
            }
            if let (Some(lo), Some(hi)) = (min_any, max_any) {
                if hi - lo > self.max_reporter_year_gap {
                    return Err(GateReject::Year);
                }
            }
            // Asymmetric pre-decision reporter floor: a dated reporter cannot report a case 2+ years
            // before its neutral decision year (blocks `2011 DTC 1189 -> 2013 TCC 74`).
            if let (Some(ny), Some(ry)) = (min_neutral, min_dated_rep) {
                if ry < ny - 1 {
                    return Err(GateReject::Year);
                }
            }
            // Edition-run bounds gate (`[ed_start - 3, ed_end + 3]` against any dated key in the group).
            if let (Some(es), Some(lo)) = (max_ed_start, min_any) {
                if lo < es - 3 {
                    return Err(GateReject::Year);
                }
            }
            if let (Some(ee), Some(hi)) = (min_ed_end, max_any) {
                if hi > ee + 3 {
                    return Err(GateReject::Year);
                }
            }
        }

        let combined_country = match (ga.country, gb.country) {
            (Some("ca"), _) | (_, Some("ca")) => Some("ca"),
            (a, b) => a.or(b),
        };
        let combined_non_ca_uk = ga.non_ca_uk_country || gb.non_ca_uk_country;
        let (keep, drop_r) = if ga.size < gb.size { (rb, ra) } else { (ra, rb) };
        self.parent[drop_r as usize] = keep;
        let moved = std::mem::replace(
            &mut self.groups[drop_r as usize],
            GroupState {
                size: 0,
                flags: 0,
                slots: Vec::new(),
                min_exact_year: None,
                max_exact_year: None,
                min_neutral_year: None,
                min_dated_rep_year: None,
                min_any_year: None,
                max_any_year: None,
                max_ed_start: None,
                min_ed_end: None,
                prov_mask: ALL_PROVS,
                country: None,
                non_ca_uk_country: false,
                ql_tags: Vec::new(),
                confusable_vps: Vec::new(),
                print_pages: Vec::new(),
                neutral_yr_num: None,
                fcr_fc_yr_num: None,
                members: Vec::new(),
            },
        );
        let dst = &mut self.groups[keep as usize];
        dst.size = combined_size;
        dst.flags = cf;
        dst.slots.extend(moved.slots);
        dst.min_exact_year = min_ex;
        dst.max_exact_year = max_ex;
        dst.min_neutral_year = min_neutral;
        dst.min_dated_rep_year = min_dated_rep;
        dst.min_any_year = min_any;
        dst.max_any_year = max_any;
        dst.max_ed_start = max_ed_start;
        dst.min_ed_end = min_ed_end;
        dst.prov_mask = combined_prov;
        dst.country = combined_country;
        dst.non_ca_uk_country = combined_non_ca_uk;
        dst.ql_tags.extend(moved.ql_tags);
        dst.confusable_vps.extend(moved.confusable_vps);
        dst.print_pages.extend(moved.print_pages);
        dst.neutral_yr_num = combined_neutral_yn;
        dst.fcr_fc_yr_num = combined_fcr_fc_yn;
        dst.members.extend(moved.members);
        Ok(true)
    }
}

// ---------------------------------------------------------------------------
// Corpus-Calibrated 2-Pass Trimmed Weighted PAVA (Monotonic Volume-to-Year)
// ---------------------------------------------------------------------------

/// Extract `(edition_key, vol)` from a sequential 6-part reporter key `4:reporter:<canon>:<ed>:<vol>:<page>`
/// when `vol in 1..=9999` and the edition is not a known reprint (`er`) or year-numbered series.
fn seq_reporter_vol(key: &str) -> Option<(String, u32)> {
    let rest = key.strip_prefix("4:reporter:")?;
    let mut it = rest.split(':');
    let (canon, ed, seg0, seg1) = (it.next()?, it.next()?, it.next()?, it.next()?);
    if it.next().is_some() || seg1.is_empty() || canon == "er" {
        return None;
    }
    if parse_year(seg0).is_some() {
        return None;
    }
    let vol = parse_u32_strict(seg0)?;
    if vol == 0 || vol >= 10_000 {
        return None;
    }
    Some((format!("{canon}:{ed}"), vol))
}

fn spearman_rho(xs: &[f64], ys: &[f64]) -> f64 {
    let n = xs.len();
    if n < 3 {
        return 0.0;
    }
    let rank_vec = |vals: &[f64]| -> Vec<f64> {
        let mut idx: Vec<usize> = (0..vals.len()).collect();
        idx.sort_unstable_by(|&a, &b| vals[a].total_cmp(&vals[b]));
        let mut ranks = vec![0.0; vals.len()];
        let mut i = 0;
        while i < vals.len() {
            let mut j = i + 1;
            while j < vals.len() && vals[idx[j]] == vals[idx[i]] {
                j += 1;
            }
            let avg = 0.5 * ((i + j - 1) as f64) + 1.0;
            for &k in &idx[i..j] {
                ranks[k] = avg;
            }
            i = j;
        }
        ranks
    };
    let (rx, ry) = (rank_vec(xs), rank_vec(ys));
    let mean = (n as f64 + 1.0) * 0.5;
    let (mut num, mut vx, mut vy) = (0.0, 0.0, 0.0);
    for i in 0..n {
        let (dx, dy) = (rx[i] - mean, ry[i] - mean);
        num += dx * dy;
        vx += dx * dx;
        vy += dy * dy;
    }
    if vx <= 0.0 || vy <= 0.0 {
        0.0
    } else {
        num / (vx * vy).sqrt()
    }
}

/// Weighted Pool Adjacent Violators Algorithm (non-decreasing).
/// Input `pts` must be sorted ascending by `vol`: `(vol, median_year, weight)`.
/// Returns `(vol, fitted_year)` of the same length.
fn weighted_pava(pts: &[(u32, f64, f64)]) -> Vec<(u32, f64)> {
    // Each block stores `(start_idx, end_idx_excl, weighted_sum, total_weight)`.
    let mut blocks: Vec<(usize, usize, f64, f64)> = Vec::with_capacity(pts.len());
    for (i, &(_, y, w)) in pts.iter().enumerate() {
        blocks.push((i, i + 1, y * w, w));
        while blocks.len() >= 2 {
            let len = blocks.len();
            let prev_mean = blocks[len - 2].2 / blocks[len - 2].3;
            let cur_mean = blocks[len - 1].2 / blocks[len - 1].3;
            if prev_mean <= cur_mean {
                break;
            }
            let cur = blocks.pop().unwrap();
            let prev = blocks.last_mut().unwrap();
            prev.1 = cur.1;
            prev.2 += cur.2;
            prev.3 += cur.3;
        }
    }
    let mut out = vec![(0u32, 0.0f64); pts.len()];
    for (s, e, ws, tw) in blocks {
        let val = ws / tw;
        for i in s..e {
            out[i] = (pts[i].0, val);
        }
    }
    out
}

fn eval_curve(curve: &[(u32, f64)], v: u32) -> f64 {
    if curve.is_empty() {
        return 0.0;
    }
    if v <= curve[0].0 {
        return curve[0].1;
    }
    if v >= curve[curve.len() - 1].0 {
        return curve[curve.len() - 1].1;
    }
    match curve.binary_search_by_key(&v, |&(cv, _)| cv) {
        Ok(i) => curve[i].1,
        Err(i) => {
            let (v0, y0) = curve[i - 1];
            let (v1, y1) = curve[i];
            let t = f64::from(v - v0) / f64::from(v1 - v0);
            y0 + t * (y1 - y0)
        }
    }
}

fn median_f64(vals: &mut [i32]) -> f64 {
    vals.sort_unstable();
    let n = vals.len();
    if n % 2 == 1 {
        f64::from(vals[n / 2])
    } else {
        0.5 * f64::from(vals[n / 2 - 1] + vals[n / 2])
    }
}

fn fit_pava_curve(obs: &[(u32, i32)]) -> Vec<(u32, f64)> {
    let mut by_vol: BTreeMap<u32, Vec<i32>> = BTreeMap::new();
    for &(v, y) in obs {
        by_vol.entry(v).or_default().push(y);
    }
    let pts: Vec<(u32, f64, f64)> = by_vol
        .into_iter()
        .map(|(v, mut ys)| {
            let w = ys.len() as f64;
            let med = median_f64(&mut ys);
            (v, med, w)
        })
        .collect();
    weighted_pava(&pts)
}

/// Run corpus-calibrated 2-pass trimmed weighted PAVA over `(alias_key, target_year)` observations.
/// Returns the set of alias keys whose sequential volume disagrees with the edition's calibrated
/// isotonic year curve by `>= 6.0` years — or by `>= 4.0` years when the exact same volume has
/// `>= 3` peer entries agreeing within `<= 1.5` years of the fitted curve.
pub fn find_pava_outliers<'a>(
    observations: impl IntoIterator<Item = (&'a str, i32)>,
) -> FxHashSet<String> {
    let mut by_ed: FxHashMap<String, Vec<(&'a str, u32, i32)>> = FxHashMap::default();
    for (alias_key, target_year) in observations {
        if let Some((ed_key, vol)) = seq_reporter_vol(alias_key) {
            by_ed.entry(ed_key).or_default().push((alias_key, vol, target_year));
        }
    }

    let mut outliers = FxHashSet::default();
    for rows in by_ed.values() {
        if rows.len() < 25 {
            continue;
        }
        let mut distinct_vols = FxHashSet::default();
        let (mut xs, mut ys) = (Vec::with_capacity(rows.len()), Vec::with_capacity(rows.len()));
        for &(_, v, y) in rows {
            distinct_vols.insert(v);
            xs.push(f64::from(v));
            ys.push(f64::from(y));
        }
        if distinct_vols.len() < 6 || spearman_rho(&xs, &ys) < 0.80 {
            continue;
        }
        let raw_pts: Vec<(u32, i32)> = rows.iter().map(|&(_, v, y)| (v, y)).collect();
        let curve1 = fit_pava_curve(&raw_pts);
        // Pass 2: trim initial |r| >= 6.0 outliers first so a single giant volume typo cannot poison p90.
        let trimmed: Vec<(u32, i32)> = raw_pts
            .iter()
            .copied()
            .filter(|&(v, y)| (f64::from(y) - eval_curve(&curve1, v)).abs() < 6.0)
            .collect();
        if trimmed.len() < 20 {
            continue;
        }
        let curve2 = fit_pava_curve(&trimmed);
        let mut res2: Vec<f64> = trimmed.iter().map(|&(v, y)| (f64::from(y) - eval_curve(&curve2, v)).abs()).collect();
        res2.sort_unstable_by(f64::total_cmp);
        let p90 = res2[((res2.len() as f64) * 0.90).floor() as usize % res2.len()];
        if p90 > 2.5 {
            continue;
        }
        // Count tight in-curve peers per volume for single-point volume-typo detection (`|r| >= 4.0`).
        let mut vol_in_curve_peers: FxHashMap<u32, u32> = FxHashMap::default();
        for &(_, v, y) in rows {
            if (f64::from(y) - eval_curve(&curve2, v)).abs() <= 1.5 {
                *vol_in_curve_peers.entry(v).or_insert(0) += 1;
            }
        }
        for &(alias_key, v, y) in rows {
            let signed = f64::from(y) - eval_curve(&curve2, v);
            let peers = vol_in_curve_peers.get(&v).copied().unwrap_or(0);
            // Time-asymmetric PAVA: a decision cannot appear in a volume published 4+ years earlier
            // (`signed >= 4.0`), whereas delayed reporting (e.g. criminal publication bans) can lag
            // by ~4 years (`signed <= -5.0` when >= 3 tight peers confirm the volume's year).
            if signed.abs() >= 6.0 || (peers >= 3 && (signed >= 4.0 || signed <= -5.0)) {
                outliers.insert(alias_key.to_owned());
            }
        }
    }
    outliers
}

/// Audit an arbitrary `(alias_key -> target_key)` map against the **exact same** Rust gates used
/// by [`AliasDiscoverer`] (hygiene, ledger `typo`/`apart`, transitive `GatedUnionFind` cluster
/// invariants, 2-pass trimmed weighted PAVA monotonicity, and optional [`DenseExtents`] ceilings).
///
/// Returns `(accepted_aliases, rejection_reasons)` where `rejection_reasons` maps every dropped
/// `alias_key` to a short machine-readable reason tag.
pub fn audit_alias_map(
    edges: &[(String, String)],
    ledger: &AliasLedger,
    extents: Option<&DenseExtents>,
    max_exact_year_gap: i32,
    max_reporter_year_gap: i32,
    max_group_size: usize,
) -> (FxHashSet<String>, FxHashMap<String, &'static str>) {
    let mut key_to_id: FxHashMap<String, u32> = FxHashMap::default();
    let mut keys: Vec<String> = Vec::new();
    let mut intern = |k: &str| -> u32 {
        if let Some(&id) = key_to_id.get(k) {
            return id;
        }
        let id = keys.len() as u32;
        keys.push(k.to_owned());
        key_to_id.insert(k.to_owned(), id);
        id
    };
    let mut indexed: Vec<(u32, u32)> = Vec::with_capacity(edges.len());
    for (a, b) in edges {
        indexed.push((intern(a), intern(b)));
    }
    let metas: Vec<KeyMeta> = keys.iter().map(|k| inspect_key(k)).collect();

    let mut kept_apart: FxHashSet<(u32, u32)> = FxHashSet::default();
    for (a, b) in &ledger.kept_apart {
        if let (Some(&ka), Some(&kb)) = (key_to_id.get(a), key_to_id.get(b)) {
            if ka != kb {
                kept_apart.insert(if ka < kb { (ka, kb) } else { (kb, ka) });
            }
        }
    }

    let mut uf = GatedUnionFind::new(&metas, kept_apart, max_exact_year_gap, max_reporter_year_gap, max_group_size);
    let mut rejected: FxHashMap<String, &'static str> = FxHashMap::default();
    let mut survivors: Vec<(u32, u32)> = Vec::with_capacity(edges.len());

    for &(ka, kb) in &indexed {
        let (a_str, b_str) = (&keys[ka as usize], &keys[kb as usize]);
        if ledger.is_typo(a_str) || ledger.is_typo(b_str) {
            rejected.insert(a_str.clone(), "ledger_typo");
            continue;
        }
        if !metas[ka as usize].valid || !metas[kb as usize].valid {
            rejected.insert(a_str.clone(), "hygiene");
            continue;
        }
        if extents.is_some_and(|e| e.exceeds_ceiling(a_str) || e.exceeds_ceiling(b_str)) {
            rejected.insert(a_str.clone(), "extents_ceiling");
            continue;
        }
        match uf.try_union(ka, kb, false) {
            Ok(_) => survivors.push((ka, kb)),
            Err(r) => {
                let tag = match r {
                    GateReject::KeptApart => "kept_apart",
                    GateReject::Size => "group_size",
                    GateReject::Slot => "slot_conflict",
                    GateReject::Year => "year_or_edition_bound",
                    GateReject::Supreme => "supreme_exclusivity",
                    GateReject::CourtLevel => "court_level",
                    GateReject::Province => "province_mismatch",
                    GateReject::Scope => "jurisdiction_scope",
                    GateReject::OcrSwap => "ocr_or_page_leak",
                };
                rejected.insert(a_str.clone(), tag);
            }
        }
    }

    // Derive best year per surviving group root so PAVA checks both dated targets AND sibling-dated targets!
    let mut root_year: FxHashMap<u32, i32> = FxHashMap::default();
    for &(ka, kb) in &survivors {
        let r = uf.find(kb);
        if let Some(y) = metas[kb as usize].year.or(metas[ka as usize].year) {
            root_year.entry(r).or_insert(y);
        }
    }
    let pava_obs: Vec<(&str, i32)> = survivors
        .iter()
        .filter_map(|&(ka, kb)| {
            let y = metas[kb as usize].year.or_else(|| root_year.get(&uf.find(kb)).copied())?;
            Some((keys[ka as usize].as_str(), y))
        })
        .collect();
    let pava_outliers = find_pava_outliers(pava_obs);

    let mut accepted = FxHashSet::default();
    for (ka, _) in survivors {
        let a_str = &keys[ka as usize];
        if pava_outliers.contains(a_str) {
            rejected.insert(a_str.clone(), "pava_monotonicity");
        } else {
            accepted.insert(a_str.clone());
        }
    }
    (accepted, rejected)
}

/// Canonical rank of a citation key (`0` neutral, `1` official reporter, `2` general, `3` specialty,
/// `4` CanLII, `5` database, `6` digest, `7` invalid).
pub fn key_canonical_rank(key: &str) -> u8 {
    inspect_key(key).rank
}

/// Merge priority-ordered `(key_a, key_b)` alias edges through [`GatedUnionFind`], [`AliasLedger`],
/// optional [`DenseExtents`], and 2-pass trimmed weighted PAVA, returning `(groups, reject_counts)`.
///
/// Unlike single-direction edge filtering, grouping via Union-Find makes 2-cycles (`A -> B` vs
/// `B -> A` when two sources pick different canonical heads) mathematically impossible.
pub fn merge_alias_groups(
    edges: &[(String, String)],
    ledger: &AliasLedger,
    extents: Option<&DenseExtents>,
    max_exact_year_gap: i32,
    max_reporter_year_gap: i32,
    max_group_size: usize,
) -> (Vec<Vec<String>>, BTreeMap<&'static str, usize>) {
    let mut key_to_id: FxHashMap<String, u32> = FxHashMap::default();
    let mut keys: Vec<String> = Vec::new();
    let mut intern = |k: &str| -> u32 {
        if let Some(&id) = key_to_id.get(k) {
            return id;
        }
        let id = keys.len() as u32;
        keys.push(k.to_owned());
        key_to_id.insert(k.to_owned(), id);
        id
    };
    let mut indexed: Vec<(u32, u32)> = Vec::with_capacity(edges.len());
    for (a, b) in edges {
        indexed.push((intern(a), intern(b)));
    }
    let metas: Vec<KeyMeta> = keys.iter().map(|k| inspect_key(k)).collect();
    let mut kept_apart: FxHashSet<(u32, u32)> = FxHashSet::default();
    for (a, b) in &ledger.kept_apart {
        if let (Some(&ka), Some(&kb)) = (key_to_id.get(a), key_to_id.get(b)) {
            if ka != kb {
                kept_apart.insert(if ka < kb { (ka, kb) } else { (kb, ka) });
            }
        }
    }

    let mut uf = GatedUnionFind::new(&metas, kept_apart, max_exact_year_gap, max_reporter_year_gap, max_group_size);
    let mut reject_counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for &(ka, kb) in &indexed {
        if ka == kb {
            continue;
        }
        let (a_str, b_str) = (&keys[ka as usize], &keys[kb as usize]);
        if ledger.is_typo(a_str) || ledger.is_typo(b_str) {
            *reject_counts.entry("ledger_typo").or_insert(0) += 1;
            continue;
        }
        if !metas[ka as usize].valid || !metas[kb as usize].valid {
            *reject_counts.entry("hygiene").or_insert(0) += 1;
            continue;
        }
        if extents.is_some_and(|e| e.exceeds_ceiling(a_str) || e.exceeds_ceiling(b_str)) {
            *reject_counts.entry("extents_ceiling").or_insert(0) += 1;
            continue;
        }
        if let Err(r) = uf.try_union(ka, kb, false) {
            let tag = match r {
                GateReject::KeptApart => "kept_apart",
                GateReject::Size => "group_size",
                GateReject::Slot => "slot_conflict",
                GateReject::Year => "year_or_edition_bound",
                GateReject::Supreme => "supreme_exclusivity",
                GateReject::CourtLevel => "court_level",
                GateReject::Province => "province_mismatch",
                GateReject::Scope => "jurisdiction_scope",
                GateReject::OcrSwap => "ocr_or_page_leak",
            };
            *reject_counts.entry(tag).or_insert(0) += 1;
        }
    }

    let mut by_root: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for id in 0..keys.len() as u32 {
        if !metas[id as usize].valid || ledger.is_typo(&keys[id as usize]) {
            continue;
        }
        let r = uf.find(id);
        by_root.entry(r).or_default().push(id);
    }

    // 2-pass trimmed weighted PAVA across all multi-member groups using the best year in each group.
    let mut pava_obs: Vec<(&str, i32)> = Vec::new();
    for members in by_root.values() {
        if members.len() < 2 {
            continue;
        }
        let group_year = members
            .iter()
            .filter(|&&m| metas[m as usize].exact_year)
            .filter_map(|&m| metas[m as usize].year)
            .next()
            .or_else(|| members.iter().filter_map(|&m| metas[m as usize].year).next());
        if let Some(y) = group_year {
            for &m in members {
                pava_obs.push((keys[m as usize].as_str(), y));
            }
        }
    }
    let pava_outliers = find_pava_outliers(pava_obs);
    if !pava_outliers.is_empty() {
        *reject_counts.entry("pava_monotonicity").or_insert(0) += pava_outliers.len();
    }

    let mut groups: Vec<Vec<String>> = Vec::new();
    for members in by_root.into_values() {
        if members.len() < 2 {
            continue;
        }
        let cleaned: Vec<String> = members
            .into_iter()
            .map(|id| keys[id as usize].clone())
            .filter(|k| !pava_outliers.contains(k))
            .collect();
        if cleaned.len() >= 2 {
            groups.push(cleaned);
        }
    }
    (groups, reject_counts)
}

// ---------------------------------------------------------------------------
// Corpus Evidence Extraction & Collector
// ---------------------------------------------------------------------------

/// Per-document alias evidence extracted by a worker thread (used both standalone and in shared harvests).
pub(crate) struct DocAliasEvidence {
    pub source: DocSource,
    pub text_bytes: u64,
    pub own_pairs: Vec<(String, String)>,
    pub co_pairs: Vec<(String, String)>,
    /// `(key, surface_text)` observations for choosing the most-written display form per key.
    pub surfaces: Vec<(String, String)>,
}

/// Extract alias evidence from one already-parsed [`common_law_cite::ResolvedView`] (`alias_keys: false`).
pub(crate) fn collect_doc_alias_evidence(
    doc: &DocInput,
    view: &common_law_cite::ResolvedView<'_>,
    own_keys: &[(String, String)],
) -> DocAliasEvidence {
    let mut own_pairs = Vec::new();
    let mut surfaces = Vec::new();
    if own_keys.len() >= 2 && own_keys.len() <= 8 {
        for (i, (ka, _)) in own_keys.iter().enumerate() {
            for (kb, _) in &own_keys[i + 1..] {
                if ka != kb {
                    own_pairs.push((ka.clone(), kb.clone()));
                }
            }
        }
    }
    for (k, raw) in own_keys {
        if !raw.is_empty() && !raw.starts_with("4:") {
            surfaces.push((k.clone(), raw.clone()));
        }
    }

    // Group adjacent `parallel_group` members by structural key, deduplicating pairs per document.
    let mut pg_members: FxHashMap<u32, Vec<String>> = FxHashMap::default();
    let mut seen_surfaces: FxHashSet<String> = FxHashSet::default();
    for rc in view.cites() {
        if rc.form != Form::Full || rc.authority != Authority::Case {
            continue;
        }
        let Some(key) = view.cite_structural_key(rc).filter(|k| !k.is_empty()) else {
            continue;
        };
        if seen_surfaces.insert(key.to_owned()) {
            let span_txt = rc.span.slice(view.text).trim();
            if !span_txt.is_empty() && span_txt.len() <= 96 && !span_txt.contains('\n') {
                surfaces.push((key.to_owned(), span_txt.to_owned()));
            }
        }
        if let Some(pg) = view.cite_parallel_group(rc) {
            let list = pg_members.entry(pg).or_default();
            if !list.iter().any(|existing| existing == key) {
                list.push(key.to_owned());
            }
        }
    }

    let mut co_set: FxHashSet<(String, String)> = FxHashSet::default();
    let mut co_pairs = Vec::new();
    for members in pg_members.values() {
        if members.len() < 2 || members.len() > 10 {
            continue;
        }
        for i in 0..members.len() {
            for j in i + 1..members.len() {
                let (a, b) = if members[i] < members[j] {
                    (members[i].clone(), members[j].clone())
                } else {
                    (members[j].clone(), members[i].clone())
                };
                if a != b && co_set.insert((a.clone(), b.clone())) {
                    co_pairs.push((a, b));
                }
            }
        }
    }

    DocAliasEvidence {
        source: doc.source,
        text_bytes: doc.text.len() as u64,
        own_pairs,
        co_pairs,
        surfaces,
    }
}

/// Incremental aggregator that merges [`DocAliasEvidence`] across a corpus and runs all gates on [`finish`].
#[derive(Default)]
pub(crate) struct AliasCollector {
    docs: u32,
    bytes_text: u64,
    key_to_id: FxHashMap<String, u32>,
    keys: Vec<String>,
    key_doc_counts: Vec<u32>,
    /// Per-key surface form counts (`surface -> count`), capped to top forms to bound RAM.
    key_surfaces: Vec<FxHashMap<String, u32>>,
    pairs: FxHashMap<(u32, u32), PairEvidence>,
}

impl AliasCollector {
    fn intern(&mut self, key: &str) -> u32 {
        if let Some(&id) = self.key_to_id.get(key) {
            return id;
        }
        let id = self.keys.len() as u32;
        let owned = key.to_owned();
        self.key_to_id.insert(owned.clone(), id);
        self.keys.push(owned);
        self.key_doc_counts.push(0);
        self.key_surfaces.push(FxHashMap::default());
        id
    }

    pub(crate) fn push(&mut self, ev: DocAliasEvidence) {
        self.docs += 1;
        self.bytes_text += ev.text_bytes;
        for (k, surf) in ev.surfaces {
            let id = self.intern(&k);
            self.key_doc_counts[id as usize] += 1;
            let map = &mut self.key_surfaces[id as usize];
            if let Some(c) = map.get_mut(&surf) {
                *c += 1;
            } else if map.len() < 8 {
                map.insert(surf, 1);
            }
        }
        for (a, b) in ev.own_pairs {
            let ka = self.intern(&a);
            let kb = self.intern(&b);
            if ka == kb {
                continue;
            }
            let pair = if ka < kb { (ka, kb) } else { (kb, ka) };
            self.pairs.entry(pair).or_default().own_docs += 1;
        }
        for (a, b) in ev.co_pairs {
            let ka = self.intern(&a);
            let kb = self.intern(&b);
            if ka == kb {
                continue;
            }
            let pair = if ka < kb { (ka, kb) } else { (kb, ka) };
            self.pairs.entry(pair).or_default().record_co(ev.source);
        }
    }

    fn best_surface(&self, id: u32) -> String {
        self.key_surfaces[id as usize]
            .iter()
            .max_by(|(sa, ca), (sb, cb)| ca.cmp(cb).then_with(|| sb.cmp(sa)))
            .map(|(s, _)| s.clone())
            .unwrap_or_else(|| self.keys[id as usize].clone())
    }

    pub(crate) fn finish(self, options: &AliasOptions, extents: Option<&DenseExtents>, started: Instant) -> AliasReport {
        let mut stats = AliasStats {
            docs: self.docs,
            keys_seen: self.keys.len() as u32,
            candidate_pairs: self.pairs.len() as u32,
            bytes_text: self.bytes_text,
            ..AliasStats::default()
        };
        let metas: Vec<KeyMeta> = self.keys.iter().map(|k| inspect_key(k)).collect();
        let is_typo: Vec<bool> = self.keys.iter().map(|k| options.ledger.is_typo(k)).collect();

        // Build kept-apart set over interned key IDs.
        let mut kept_apart: FxHashSet<(u32, u32)> = FxHashSet::default();
        for (a, b) in &options.ledger.kept_apart {
            if let (Some(&ka), Some(&kb)) = (self.key_to_id.get(a), self.key_to_id.get(b)) {
                if ka != kb {
                    kept_apart.insert(if ka < kb { (ka, kb) } else { (kb, ka) });
                }
            }
        }

        // Phase 1: Filter edges by ledger typos, structural hygiene, dense extents, and support thresholds.
        let mut eligible: Vec<((u32, u32), PairEvidence)> = Vec::new();
        for (&(ka, kb), &ev) in &self.pairs {
            if is_typo[ka as usize] || is_typo[kb as usize] {
                stats.rejected_typo += 1;
                continue;
            }
            if !metas[ka as usize].valid || !metas[kb as usize].valid {
                stats.rejected_hygiene += 1;
                continue;
            }
            if let Some(ext) = extents {
                if ext.exceeds_ceiling(&self.keys[ka as usize]) || ext.exceeds_ceiling(&self.keys[kb as usize]) {
                    stats.rejected_extents += 1;
                    continue;
                }
            }
            let decision_ok = options.min_decision_docs.is_some_and(|d| ev.decision_docs >= d);
            let supported = ev.own_docs > 0
                || ((ev.total_docs() >= options.min_docs || decision_ok)
                    && (!options.require_non_ocr || ev.non_ocr_docs() > 0)
                    && (!options.require_journal_agreement || ev.journal_docs() > 0));
            if !supported {
                stats.rejected_support += 1;
                continue;
            }
            eligible.push(((ka, kb), ev));
        }

        // Phase 2: Anchor exclusivity / conflict detection for non-anchor keys (`Reporter` / `Database`).
        // Overwhelming dominance (`own1 > 0 && c_own2 == 0`, OR `tot1 >= 5 * c_tot2 && tot1 >= 5`)
        // drops the noisy minority edge instead of blacklisting high-support genuine parallels.
        let is_anchor = |id: u32| matches!(metas[id as usize].kind, KeyKind::Neutral | KeyKind::CanLii);
        let mut non_anchor_anchors: FxHashMap<u32, Vec<(u32, u32, u32)>> = FxHashMap::default();
        for &((ka, kb), ev) in &eligible {
            let (aa, ab) = (is_anchor(ka), is_anchor(kb));
            if aa && !ab {
                non_anchor_anchors.entry(kb).or_default().push((ka, ev.own_docs, ev.total_docs()));
            } else if ab && !aa {
                non_anchor_anchors.entry(ka).or_default().push((kb, ev.own_docs, ev.total_docs()));
            }
        }
        let mut conflicted_keys: FxHashSet<u32> = FxHashSet::default();
        let mut drop_noise_edges: FxHashSet<(u32, u32)> = FxHashSet::default();
        let mut conflicts_out: Vec<AliasConflict> = Vec::new();
        for (non_anchor, mut anchors) in non_anchor_anchors {
            if anchors.len() < 2 {
                continue;
            }
            anchors.sort_unstable_by(|x, y| y.1.cmp(&x.1).then_with(|| y.2.cmp(&x.2)).then_with(|| x.0.cmp(&y.0)));
            let (top_anchor, own1, tot1) = anchors[0];
            let mut truly_competing = Vec::new();
            for &(other, o, t) in &anchors[1..] {
                let p = if top_anchor < other { (top_anchor, other) } else { (other, top_anchor) };
                let compatible_pair = metas[top_anchor as usize].kind != metas[other as usize].kind
                    && self.pairs.get(&p).is_some_and(|e| e.own_docs > 0 || e.total_docs() >= 1);
                if !compatible_pair {
                    truly_competing.push((other, o, t));
                }
            }
            if truly_competing.is_empty() {
                continue;
            }
            let (_, c_own2, c_tot2) = truly_competing[0];
            let clear_winner = (own1 > 0 && c_own2 == 0)
                || (own1 == 0 && c_own2 == 0 && tot1 >= 5 && tot1 >= 5 * c_tot2);
            if clear_winner {
                for &(other, _, _) in &truly_competing {
                    drop_noise_edges.insert(if non_anchor < other { (non_anchor, other) } else { (other, non_anchor) });
                }
            } else {
                conflicted_keys.insert(non_anchor);
                let mut comps = vec![(self.keys[top_anchor as usize].clone(), own1, tot1)];
                for &(other, o, t) in &truly_competing {
                    comps.push((self.keys[other as usize].clone(), o, t));
                }
                conflicts_out.push(AliasConflict {
                    key: self.keys[non_anchor as usize].clone(),
                    citation: self.best_surface(non_anchor),
                    competitors: comps,
                });
            }
        }
        conflicts_out.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        stats.conflicts = conflicts_out.len() as u32;

        // Phase 3: Sort edges deterministically (own metadata first, then cross-source, then highest support).
        eligible.retain(|&(pair, _)| {
            !conflicted_keys.contains(&pair.0)
                && !conflicted_keys.contains(&pair.1)
                && !drop_noise_edges.contains(&pair)
        });
        eligible.sort_unstable_by(|a, b| {
            b.1.priority_key()
                .cmp(&a.1.priority_key())
                .then_with(|| self.keys[a.0 .0 as usize].cmp(&self.keys[b.0 .0 as usize]))
                .then_with(|| self.keys[a.0 .1 as usize].cmp(&self.keys[b.0 .1 as usize]))
        });

        let mut uf = GatedUnionFind::new(
            &metas,
            kept_apart,
            options.max_exact_year_gap,
            options.max_reporter_year_gap,
            options.max_group_size,
        );
        for &((ka, kb), ev) in &eligible {
            if let Err(reason) = uf.try_union(ka, kb, ev.own_docs > 0) {
                match reason {
                    GateReject::KeptApart => stats.rejected_kept_apart += 1,
                    GateReject::Size => stats.rejected_size += 1,
                    GateReject::Slot => stats.rejected_slot += 1,
                    GateReject::Year => stats.rejected_year += 1,
                    GateReject::Supreme => stats.rejected_supreme += 1,
                    GateReject::CourtLevel => stats.rejected_court_level += 1,
                    GateReject::Province => stats.rejected_province += 1,
                    GateReject::Scope => stats.rejected_scope += 1,
                    GateReject::OcrSwap => stats.rejected_ocr_swap += 1,
                }
            }
        }

        // Phase 4: Collect equivalence classes and elect canonical head per identity.
        let mut by_root: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for id in 0..self.keys.len() as u32 {
            if !metas[id as usize].valid || is_typo[id as usize] {
                continue;
            }
            let r = uf.find(id);
            by_root.entry(r).or_default().push(id);
        }

        let mut targets: BTreeMap<String, DiscoveredAlias> = BTreeMap::new();
        let mut pava_input: Vec<(String, i32)> = Vec::new();
        let mut group_heads: FxHashMap<String, usize> = FxHashMap::default();

        for members in by_root.values() {
            if members.len() < 2 {
                continue;
            }
            let head = *members
                .iter()
                .min_by(|&&a, &&b| {
                    metas[a as usize]
                        .rank
                        .cmp(&metas[b as usize].rank)
                        .then_with(|| self.key_doc_counts[b as usize].cmp(&self.key_doc_counts[a as usize]))
                        .then_with(|| self.keys[a as usize].cmp(&self.keys[b as usize]))
                })
                .unwrap();
            let head_key = &self.keys[head as usize];
            let head_cit = self.best_surface(head);
            let group_year = metas[head as usize].year.or_else(|| {
                members.iter().filter_map(|&m| metas[m as usize].year).next()
            });

            for &m in members {
                if m == head {
                    continue;
                }
                let mut best_ev = PairEvidence::default();
                for &other in members {
                    if other == m {
                        continue;
                    }
                    let pair = if m < other { (m, other) } else { (other, m) };
                    if let Some(&ev) = self.pairs.get(&pair) {
                        best_ev.own_docs = best_ev.own_docs.max(ev.own_docs);
                        best_ev.decision_docs = best_ev.decision_docs.max(ev.decision_docs);
                        best_ev.journal_digital_docs = best_ev.journal_digital_docs.max(ev.journal_digital_docs);
                        best_ev.journal_ocr_docs = best_ev.journal_ocr_docs.max(ev.journal_ocr_docs);
                        best_ev.journal_other_docs = best_ev.journal_other_docs.max(ev.journal_other_docs);
                        best_ev.unknown_docs = best_ev.unknown_docs.max(ev.unknown_docs);
                    }
                }
                if let Some(y) = group_year {
                    pava_input.push((self.keys[m as usize].clone(), y));
                }
                targets.insert(
                    self.keys[m as usize].clone(),
                    DiscoveredAlias {
                        key: head_key.clone(),
                        citation: head_cit.clone(),
                        alias_citation: self.best_surface(m),
                        own_docs: best_ev.own_docs,
                        support_docs: best_ev.total_docs(),
                        decision_docs: best_ev.decision_docs,
                        journal_docs: best_ev.journal_docs(),
                    },
                );
                *group_heads.entry(head_key.clone()).or_insert(0) += 1;
            }
        }

        // Phase 5: Corpus-calibrated 2-pass trimmed weighted PAVA monotonicity filter.
        let pava_outliers = find_pava_outliers(pava_input.iter().map(|(k, y)| (k.as_str(), *y)));
        for bad in &pava_outliers {
            if let Some(removed) = targets.remove(bad) {
                stats.rejected_pava += 1;
                if let Some(c) = group_heads.get_mut(&removed.key) {
                    *c = c.saturating_sub(1);
                }
            }
        }
        let identities = group_heads.values().filter(|&&c| c > 0).count() as u32;

        let seconds = started.elapsed().as_secs_f64();
        stats.identities = identities;
        stats.targets = targets.len() as u32;
        stats.seconds = seconds;
        stats.mb_per_sec = if seconds > 0.0 {
            (stats.bytes_text as f64 / 1_048_576.0) / seconds
        } else {
            0.0
        };
        AliasReport { stats, targets, conflicts: conflicts_out }
    }
}

/// Multi-threaded streaming parallel-citation alias discoverer.
pub struct AliasDiscoverer;

impl AliasDiscoverer {
    /// Stream documents across worker threads (with `alias_keys: false`) and return an audited
    /// [`AliasReport`] of verified parallel-citation aliases and rejected conflicts.
    pub fn discover<I, F>(
        options: &AliasOptions,
        docs: I,
        mut on_progress: F,
    ) -> Result<AliasReport, CitatorError>
    where
        I: IntoIterator<Item = DocInput>,
        I::IntoIter: Send,
        F: FnMut(u32, f64),
    {
        let started = Instant::now();
        let dense_extents = match &options.extents_path {
            Some(p) => Some(DenseExtents::load_path(p)?),
            None => None,
        };
        let threads = if options.threads == 0 {
            std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get)
        } else {
            options.threads.max(1)
        };
        let mut base_opts = options.extract_options.clone();
        base_opts.alias_keys = false;
        base_opts.resolve = false;
        base_opts.forms = Some(vec![Form::Full]);

        let (job_tx, job_rx) = mpsc::sync_channel::<DocInput>(threads * 4);
        let job_rx = Arc::new(Mutex::new(job_rx));
        let (res_tx, res_rx) = mpsc::sync_channel::<DocAliasEvidence>(threads * 4);

        let mut collector = AliasCollector::default();
        let iter = docs.into_iter();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                let (rx, tx, opts) = (Arc::clone(&job_rx), res_tx.clone(), &base_opts);
                std::thread::Builder::new()
                    .stack_size(32 << 20)
                    .spawn_scoped(scope, move || {
                        let mut scratch = Scratch::new();
                        loop {
                            let Ok(doc) = rx.lock().unwrap().recv() else { break };
                            let (_, c_jur) = court_info(doc.court.as_deref().unwrap_or(""));
                            let scoped_opts;
                            let eff_opts = if opts.jurisdiction_priority.is_empty() {
                                if let Some(jur) = c_jur {
                                    let mut prio = vec![jur.to_owned()];
                                    if let Some((parent, _)) = jur.split_once('-') {
                                        prio.push(parent.to_owned());
                                    }
                                    let mut o = opts.clone();
                                    o.jurisdiction_priority = prio;
                                    scoped_opts = o;
                                    &scoped_opts
                                } else {
                                    opts
                                }
                            } else {
                                opts
                            };
                            let own_keys = extract_own_keys_with(&doc, eff_opts, &mut scratch);
                            let view = extract_into(&doc.text, eff_opts, &mut scratch);
                            let ev = collect_doc_alias_evidence(&doc, &view, &own_keys);
                            if tx.send(ev).is_err() {
                                break;
                            }
                        }
                    })
                    .expect("spawn alias worker");
            }
            drop(res_tx);

            let producer = scope.spawn(move || {
                for doc in iter {
                    if job_tx.send(doc).is_err() {
                        break;
                    }
                }
            });

            let mut n = 0u32;
            for ev in res_rx {
                collector.push(ev);
                n += 1;
                if n % 10_000 == 0 {
                    on_progress(n, started.elapsed().as_secs_f64());
                }
            }
            producer.join().expect("alias producer thread");
        });

        Ok(collector.finish(options, dense_extents.as_ref(), started))
    }
}
