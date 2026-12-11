//! Courts, reporters, statute and regulation series, and jurisdictions.
//!
//! The registry is data, not code: every table lives as JSON under
//! `crates/legal-citations/registry/` and is compiled at build time into
//! `registry-index.bin`, read in place as a zero-copy [`Blob`] of byte-planed
//! integer tables and sorted lookup indexes.

use legal_grammar::table::{Blob, Rows, Strings, Words};
use legal_text::fold;
use std::marker::PhantomData;
use std::sync::LazyLock;

const NONE: u32 = u32::MAX;

#[inline]
fn fold_with<'a>(surface: &str, buf: &'a mut [u8; 128], heap: &'a mut String) -> &'a str {
    if surface.is_ascii() && surface.len() <= buf.len() {
        let mut n = 0usize;
        for &b in surface.as_bytes() {
            if b.is_ascii_alphanumeric() {
                buf[n] = b.to_ascii_lowercase();
                n += 1;
            }
        }
        // SAFETY: Every pushed byte is ASCII (`b <= 0x7f`), so `&buf[..n]` is valid UTF-8.
        return unsafe { std::str::from_utf8_unchecked(&buf[..n]) };
    }
    *heap = fold(surface);
    heap.as_str()
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Names {
    pub en: &'static str,
    pub fr: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CourtLevel {
    /// Final court of appeal: SCC, UKSC, HCA, JCPC, SCOTUS.
    Apex,
    Appellate,
    SuperiorTrial,
    InferiorTrial,
    Tribunal,
}

impl CourtLevel {
    /// 5 apex, 4 appellate, 3 superior trial, 2 inferior trial, 1 tribunal.
    pub fn rank(self) -> u8 {
        match self {
            Self::Apex => 5,
            Self::Appellate => 4,
            Self::SuperiorTrial => 3,
            Self::InferiorTrial => 2,
            Self::Tribunal => 1,
        }
    }

    fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Apex,
            1 => Self::Appellate,
            2 => Self::SuperiorTrial,
            3 => Self::InferiorTrial,
            4 => Self::Tribunal,
            other => panic!("unknown court level {other}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ReporterKind {
    /// Official reports: SCR, FCR, AC, CLR, U.S.
    Official,
    /// Unofficial general or regional reports: DLR, OR, WWR, All ER, F.3d.
    General,
    /// Subject reports: CCC, CR, CPR, BLR.
    Specialty,
    /// Commercial database identifiers: CarswellOnt, OJ No, WL.
    Database,
    /// Case digests that do not report full text: ACWS, WCB. Never the
    /// preferred citation of a parallel group.
    Digest,
}

impl ReporterKind {
    fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Official,
            1 => Self::General,
            2 => Self::Specialty,
            3 => Self::Database,
            4 => Self::Digest,
            other => panic!("unknown reporter kind {other}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SeriesKind {
    RevisedStatutes,
    AnnualStatutes,
    Regulations,
    Code,
    /// An agency's numbered dockets (`ASBCA No. 61234`, `CFPB No. 2019-3`).
    Dockets,
    /// Numbered filings with an agency (`U.S. Patent No. 5,000,000`, a securities registration).
    Filings,
    /// A treaty series (`UNTS`, `CTS`).
    Treaties,
}

impl SeriesKind {
    fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::RevisedStatutes,
            1 => Self::AnnualStatutes,
            2 => Self::Regulations,
            3 => Self::Code,
            4 => Self::Dockets,
            5 => Self::Filings,
            6 => Self::Treaties,
            other => panic!("unknown series kind {other}"),
        }
    }
}

/// A contiguous slice of interned strings from `str_pool`.
#[derive(Clone, Copy, Debug)]
pub struct StrSlice {
    start: u32,
    len: u32,
}

impl StrSlice {
    pub fn len(self) -> usize {
        self.len as usize
    }

    pub fn is_empty(self) -> bool {
        self.len == 0
    }

    pub fn first(self) -> Option<&'static str> {
        self.get(0)
    }

    pub fn get(self, index: usize) -> Option<&'static str> {
        (index < self.len as usize).then(|| {
            let reg = registry();
            reg.strings.get(reg.str_pool.get(self.start as usize + index))
        })
    }

    pub fn iter(self) -> impl ExactSizeIterator<Item = &'static str> {
        let reg = registry();
        (self.start..self.start + self.len).map(move |at| reg.strings.get(reg.str_pool.get(at as usize)))
    }
}

impl IntoIterator for StrSlice {
    type Item = &'static str;
    type IntoIter = std::iter::Map<std::ops::Range<u32>, fn(u32) -> &'static str>;

    fn into_iter(self) -> Self::IntoIter {
        fn read(at: u32) -> &'static str {
            let reg = registry();
            reg.strings.get(reg.str_pool.get(at as usize))
        }
        (self.start..self.start + self.len).map(read)
    }
}

/// A contiguous slice of `(surface, canonical)` pairs from `kv_pool`.
#[derive(Clone, Copy, Debug)]
pub struct VariationsSlice {
    start: u32,
    len: u32,
}

impl VariationsSlice {
    pub fn len(self) -> usize {
        self.len as usize
    }

    pub fn is_empty(self) -> bool {
        self.len == 0
    }

    pub fn get(self, key: &str) -> Option<&'static str> {
        let reg = registry();
        for row in self.start..self.start + self.len {
            if reg.strings.get(reg.kv_pool.get(row as usize, 0)) == key {
                return Some(reg.strings.get(reg.kv_pool.get(row as usize, 1)));
            }
        }
        None
    }

    pub fn iter(self) -> impl ExactSizeIterator<Item = (&'static str, &'static str)> {
        let reg = registry();
        (self.start..self.start + self.len).map(move |row| {
            (
                reg.strings.get(reg.kv_pool.get(row as usize, 0)),
                reg.strings.get(reg.kv_pool.get(row as usize, 1)),
            )
        })
    }

    pub fn values(self) -> impl ExactSizeIterator<Item = &'static str> {
        self.iter().map(|(_, value)| value)
    }
}

/// A typed slice over consecutive rows of an entity table.
#[derive(Clone, Copy, Debug)]
pub struct TableSlice<T> {
    start: u32,
    len: u32,
    _marker: PhantomData<T>,
}

impl<T: From<u32> + Copy> TableSlice<T> {
    fn new(start: u32, len: u32) -> Self {
        Self { start, len, _marker: PhantomData }
    }

    pub fn len(self) -> usize {
        self.len as usize
    }

    pub fn is_empty(self) -> bool {
        self.len == 0
    }

    pub fn get(self, index: usize) -> Option<T> {
        (index < self.len as usize).then_some(T::from(self.start + index as u32))
    }

    pub fn iter(self) -> impl ExactSizeIterator<Item = T> {
        (self.start..self.start + self.len).map(T::from)
    }
}

/// Where a public source publishes a court's or series' decisions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CanLiiRoute(u32);

impl CanLiiRoute {
    /// CanLII jurisdiction path segment (`ca`, `on`, `yk`).
    pub fn jurisdiction(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.canlii_routes.get(self.0 as usize, 0))
    }

    /// CanLII database id with its exact casing (`scc`, `fct`, `NBQB`).
    pub fn database(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.canlii_routes.get(self.0 as usize, 1))
    }

    /// A series CanLII files under another's abbreviation (`SOR` for the federal regulations a territory kept).
    pub fn series(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.canlii_routes.get(self.0 as usize, 2))
    }

    /// How CanLII writes a series' regulation years (`four`, `two`, or `written`).
    pub fn year(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.canlii_routes.get(self.0 as usize, 3))
    }

    /// The first year CanLII holds an annual series as enacted.
    pub fn as_enacted_from(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.canlii_routes.get(self.0 as usize, 4))
    }

    /// The year of the revision a series' current consolidation replaced.
    pub fn historical_before(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.canlii_routes.get(self.0 as usize, 5))
    }

    /// The revision whose own chapters are lettered and whose one supplement's are numbered.
    pub fn numbered_supplement(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.canlii_routes.get(self.0 as usize, 6))
    }

    /// Where CanLII files a series' statutes' schedules where not with the statutes (`regu`).
    pub fn schedules(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.canlii_routes.get(self.0 as usize, 7))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Jurisdiction(u32);

impl From<u32> for Jurisdiction {
    fn from(v: u32) -> Self { Self(v) }
}

impl Jurisdiction {
    pub fn id(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.jurisdictions_rows.get(self.0 as usize, 0))
    }

    pub fn name(self) -> Names {
        let reg = registry();
        Names {
            en: reg.strings.get(reg.jurisdictions_rows.get(self.0 as usize, 1)),
            fr: reg.opt_str(reg.jurisdictions_rows.get(self.0 as usize, 2)),
        }
    }

    pub fn parent(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.jurisdictions_rows.get(self.0 as usize, 3))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Court(u32);

impl From<u32> for Court {
    fn from(v: u32) -> Self { Self(v) }
}

impl Court {
    pub fn id(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.courts_rows.get(self.0 as usize, 0))
    }

    pub fn name(self) -> Names {
        let reg = registry();
        Names {
            en: reg.strings.get(reg.courts_rows.get(self.0 as usize, 1)),
            fr: reg.opt_str(reg.courts_rows.get(self.0 as usize, 2)),
        }
    }

    pub fn jurisdiction(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.courts_rows.get(self.0 as usize, 3))
    }

    pub fn level(self) -> CourtLevel {
        let reg = registry();
        CourtLevel::from_u32(reg.courts_rows.get(self.0 as usize, 4))
    }

    pub fn neutral(self) -> StrSlice {
        let reg = registry();
        StrSlice {
            start: reg.courts_rows.get(self.0 as usize, 5),
            len: reg.courts_rows.get(self.0 as usize, 6),
        }
    }

    pub fn aliases(self) -> StrSlice {
        let reg = registry();
        StrSlice {
            start: reg.courts_rows.get(self.0 as usize, 7),
            len: reg.courts_rows.get(self.0 as usize, 8),
        }
    }

    pub fn citation_string(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.courts_rows.get(self.0 as usize, 9))
    }

    pub fn canlii(self) -> Option<CanLiiRoute> {
        let reg = registry();
        let idx = reg.courts_rows.get(self.0 as usize, 10);
        (idx != NONE).then_some(CanLiiRoute(idx))
    }

    pub fn canlii_fr(self) -> Option<CanLiiRoute> {
        let reg = registry();
        let idx = reg.courts_rows.get(self.0 as usize, 11);
        (idx != NONE).then_some(CanLiiRoute(idx))
    }

    pub fn canlii_french(self) -> bool {
        registry().courts_rows.get(self.0 as usize, 12) != 0
    }

    pub fn canlii_codes(self) -> StrSlice {
        let reg = registry();
        StrSlice {
            start: reg.courts_rows.get(self.0 as usize, 13),
            len: reg.courts_rows.get(self.0 as usize, 14),
        }
    }

    pub fn canlii_codes_fr(self) -> StrSlice {
        let reg = registry();
        StrSlice {
            start: reg.courts_rows.get(self.0 as usize, 15),
            len: reg.courts_rows.get(self.0 as usize, 16),
        }
    }

    pub fn canlii_id_code(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.courts_rows.get(self.0 as usize, 17))
    }

    pub fn caselaw(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.courts_rows.get(self.0 as usize, 18))
    }

    pub fn start(self) -> Option<u16> {
        opt_u16(registry().courts_rows.get(self.0 as usize, 19))
    }

    pub fn end(self) -> Option<u16> {
        opt_u16(registry().courts_rows.get(self.0 as usize, 20))
    }

    pub fn parent(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.courts_rows.get(self.0 as usize, 21))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Edition(u32);

impl From<u32> for Edition {
    fn from(v: u32) -> Self { Self(v) }
}

impl Edition {
    pub fn abbreviation(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.editions_rows.get(self.0 as usize, 0))
    }

    pub fn start(self) -> Option<u16> {
        opt_u16(registry().editions_rows.get(self.0 as usize, 1))
    }

    pub fn end(self) -> Option<u16> {
        opt_u16(registry().editions_rows.get(self.0 as usize, 2))
    }

    pub fn numbering(self) -> TableSlice<Numbering> {
        let reg = registry();
        TableSlice::new(
            reg.editions_rows.get(self.0 as usize, 3),
            reg.editions_rows.get(self.0 as usize, 4),
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Numbering(u32);

impl From<u32> for Numbering {
    fn from(v: u32) -> Self { Self(v) }
}

impl Numbering {
    pub fn start(self) -> Option<u16> {
        opt_u16(registry().numberings_rows.get(self.0 as usize, 0))
    }

    pub fn end(self) -> Option<u16> {
        opt_u16(registry().numberings_rows.get(self.0 as usize, 1))
    }

    pub fn year_volume(self) -> bool {
        registry().numberings_rows.get(self.0 as usize, 2) != 0
    }

    pub fn short_year_century(self) -> Option<u16> {
        opt_u16(registry().numberings_rows.get(self.0 as usize, 3))
    }

    pub fn edition(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.numberings_rows.get(self.0 as usize, 4))
    }

    pub fn evidence(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.numberings_rows.get(self.0 as usize, 5))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Reporter(u32);

impl From<u32> for Reporter {
    fn from(v: u32) -> Self { Self(v) }
}

impl Reporter {
    pub fn id(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.reporters_rows.get(self.0 as usize, 0))
    }

    pub fn name(self) -> Names {
        let reg = registry();
        Names {
            en: reg.strings.get(reg.reporters_rows.get(self.0 as usize, 1)),
            fr: reg.opt_str(reg.reporters_rows.get(self.0 as usize, 2)),
        }
    }

    pub fn kind(self) -> ReporterKind {
        ReporterKind::from_u32(registry().reporters_rows.get(self.0 as usize, 3))
    }

    pub fn jurisdiction(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.reporters_rows.get(self.0 as usize, 4))
    }

    pub fn courts(self) -> StrSlice {
        let reg = registry();
        StrSlice {
            start: reg.reporters_rows.get(self.0 as usize, 5),
            len: reg.reporters_rows.get(self.0 as usize, 6),
        }
    }

    pub fn default_court(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.reporters_rows.get(self.0 as usize, 7))
    }

    pub fn editions(self) -> TableSlice<Edition> {
        let reg = registry();
        TableSlice::new(
            reg.reporters_rows.get(self.0 as usize, 8),
            reg.reporters_rows.get(self.0 as usize, 9),
        )
    }

    pub fn variations(self) -> VariationsSlice {
        let reg = registry();
        VariationsSlice {
            start: reg.reporters_rows.get(self.0 as usize, 10),
            len: reg.reporters_rows.get(self.0 as usize, 11),
        }
    }

    pub fn year_volume(self) -> bool {
        registry().reporters_rows.get(self.0 as usize, 12) != 0
    }

    pub fn source(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.reporters_rows.get(self.0 as usize, 13))
    }

    pub fn verified(self) -> bool {
        registry().reporters_rows.get(self.0 as usize, 14) != 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Series(u32);

impl From<u32> for Series {
    fn from(v: u32) -> Self { Self(v) }
}

impl Series {
    pub fn id(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.series_rows.get(self.0 as usize, 0))
    }

    pub fn name(self) -> Names {
        let reg = registry();
        Names {
            en: reg.strings.get(reg.series_rows.get(self.0 as usize, 1)),
            fr: reg.opt_str(reg.series_rows.get(self.0 as usize, 2)),
        }
    }

    pub fn kind(self) -> SeriesKind {
        SeriesKind::from_u32(registry().series_rows.get(self.0 as usize, 3))
    }

    pub fn jurisdiction(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.series_rows.get(self.0 as usize, 4))
    }

    pub fn abbreviation(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.series_rows.get(self.0 as usize, 5))
    }

    pub fn variations(self) -> StrSlice {
        let reg = registry();
        StrSlice {
            start: reg.series_rows.get(self.0 as usize, 6),
            len: reg.series_rows.get(self.0 as usize, 7),
        }
    }

    pub fn language(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.series_rows.get(self.0 as usize, 8))
    }

    pub fn canlii(self) -> Option<CanLiiRoute> {
        let reg = registry();
        let idx = reg.series_rows.get(self.0 as usize, 9);
        (idx != NONE).then_some(CanLiiRoute(idx))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VolumeYear(u32);

impl From<u32> for VolumeYear {
    fn from(v: u32) -> Self { Self(v) }
}

impl VolumeYear {
    pub fn volume(self) -> u32 {
        registry().volume_years_rows.get(self.0 as usize, 0)
    }

    pub fn year(self) -> u16 {
        registry().volume_years_rows.get(self.0 as usize, 1) as u16
    }

    pub fn last_year(self) -> Option<u16> {
        opt_u16(registry().volume_years_rows.get(self.0 as usize, 2))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Journal(u32);

impl From<u32> for Journal {
    fn from(v: u32) -> Self { Self(v) }
}

impl Journal {
    pub fn id(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.journals_rows.get(self.0 as usize, 0))
    }

    pub fn name(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.journals_rows.get(self.0 as usize, 1))
    }

    pub fn abbreviation(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.journals_rows.get(self.0 as usize, 2))
    }

    pub fn variations(self) -> StrSlice {
        let reg = registry();
        StrSlice {
            start: reg.journals_rows.get(self.0 as usize, 3),
            len: reg.journals_rows.get(self.0 as usize, 4),
        }
    }

    pub fn jurisdiction(self) -> Option<&'static str> {
        let reg = registry();
        reg.opt_str(reg.journals_rows.get(self.0 as usize, 5))
    }

    pub fn source(self) -> &'static str {
        let reg = registry();
        reg.strings.get(reg.journals_rows.get(self.0 as usize, 6))
    }

    pub fn verified(self) -> bool {
        registry().journals_rows.get(self.0 as usize, 7) != 0
    }

    pub fn start(self) -> Option<u16> {
        opt_u16(registry().journals_rows.get(self.0 as usize, 8))
    }

    pub fn end(self) -> Option<u16> {
        opt_u16(registry().journals_rows.get(self.0 as usize, 9))
    }

    pub fn anchors(self) -> TableSlice<VolumeYear> {
        let reg = registry();
        TableSlice::new(
            reg.journals_rows.get(self.0 as usize, 10),
            reg.journals_rows.get(self.0 as usize, 11),
        )
    }

    /// Whether the journal can have published `volume` in `year`.
    pub fn holds(self, volume: Option<u32>, year: u16) -> bool {
        if self.start().is_some_and(|start| year < start) || self.end().is_some_and(|end| year > end) {
            return false;
        }
        let Some(volume) = volume else { return true };
        let anchors = self.anchors();
        let before = anchors.iter().filter(|a| a.volume() < volume).map(|a| a.year()).max();
        let after = anchors.iter().filter(|a| a.volume() > volume).map(|a| a.last_year().unwrap_or_else(|| a.year())).min();
        before.is_none_or(|first| first <= year) && after.is_none_or(|last| year <= last)
    }
}

fn opt_u16(v: u32) -> Option<u16> {
    (v != NONE).then_some(v as u16)
}

fn partition_point(len: usize, before: impl Fn(usize) -> bool) -> usize {
    let (mut low, mut high) = (0, len);
    while low < high {
        let mid = low + (high - low) / 2;
        if before(mid) { low = mid + 1 } else { high = mid }
    }
    low
}

/// How a name CanLII gives a court names it.
#[derive(Clone, Copy, Debug)]
enum CanliiName {
    Database { french: bool },
    DatabasePrefix { french: bool },
    Neutral(usize),
    Code { french: bool, at: usize },
}

impl CanliiName {
    fn from_raw(kind: u32, detail: u32) -> Self {
        match kind {
            0 => Self::Database { french: false },
            1 => Self::Database { french: true },
            2 => Self::DatabasePrefix { french: false },
            3 => Self::DatabasePrefix { french: true },
            4 => Self::Neutral(detail as usize),
            5 => Self::Code { french: false, at: detail as usize },
            6 => Self::Code { french: true, at: detail as usize },
            other => panic!("unknown canlii name kind {other}"),
        }
    }
}

pub struct Registry {
    strings: Strings,
    jurisdictions_rows: Rows,
    courts_rows: Rows,
    reporters_rows: Rows,
    editions_rows: Rows,
    numberings_rows: Rows,
    series_rows: Rows,
    journals_rows: Rows,
    volume_years_rows: Rows,
    canlii_routes: Rows,
    constitutional_docs: Rows,
    str_pool: Words,
    kv_pool: Rows,
    court_by_id: Rows,
    court_by_surface: Rows,
    court_by_parenthetical: Rows,
    canlii_names_idx: Rows,
    canlii_pool: Rows,
    reporter_by_surface: Rows,
    reporter_pool: Rows,
    series_by_surface: Rows,
    journal_by_surface: Rows,
    idx_pool: Words,
    reporter_id_map: std::sync::OnceLock<std::collections::HashMap<&'static str, Reporter>>,
}

static NONWORD: LazyLock<regex::Regex> = LazyLock::new(|| {
    legal_grammar::compile_rust_table_entry("court.parenthetical.nonword")
        .expect("court parenthetical normalization")
});

fn parenthetical_fold(surface: &str) -> String {
    NONWORD.replace_all(surface, "").to_lowercase()
}

impl Registry {
    fn opt_str(&self, id: u32) -> Option<&'static str> {
        (id != NONE).then(|| self.strings.get(id))
    }

    pub fn jurisdictions(&self) -> TableSlice<Jurisdiction> {
        TableSlice::new(0, self.jurisdictions_rows.len() as u32)
    }

    pub fn courts(&self) -> TableSlice<Court> {
        TableSlice::new(0, self.courts_rows.len() as u32)
    }

    pub fn reporters(&self) -> TableSlice<Reporter> {
        TableSlice::new(0, self.reporters_rows.len() as u32)
    }

    pub fn series(&self) -> TableSlice<Series> {
        TableSlice::new(0, self.series_rows.len() as u32)
    }

    pub fn journals(&self) -> TableSlice<Journal> {
        TableSlice::new(0, self.journals_rows.len() as u32)
    }

    pub fn jurisdiction(&self, id: &str) -> Option<Jurisdiction> {
        self.jurisdictions_rows.find(self.strings, 0, id).map(|row| Jurisdiction(row as u32))
    }

    pub fn court(&self, id: &str) -> Option<Court> {
        self.court_by_id
            .find(self.strings, 0, id)
            .map(|row| Court(self.court_by_id.get(row, 1)))
    }

    pub fn reporter(&self, id: &str) -> Option<Reporter> {
        let map = self.reporter_id_map.get_or_init(|| {
            self.reporters()
                .iter()
                .map(|r| (r.id(), r))
                .collect()
        });
        map.get(id).copied()
    }

    fn surface_row(&self, table: &Rows, surface: &str) -> Option<usize> {
        let mut buf = [0u8; 128];
        let mut heap = String::new();
        let key = fold_with(surface, &mut buf, &mut heap);
        table.find(self.strings, 0, key)
    }

    fn surface_idx_run<'a>(&'a self, table: &'a Rows, surface: &str) -> impl Iterator<Item = u32> + 'a {
        self.surface_row(table, surface)
            .into_iter()
            .flat_map(move |row| self.idx_pool.run(table.get(row, 1), table.get(row, 2)))
    }

    fn surface_reporter_run(&self, surface: &str) -> impl Iterator<Item = (Reporter, &'static str)> + '_ {
        self.surface_row(&self.reporter_by_surface, surface)
            .into_iter()
            .flat_map(move |row| {
                let start = self.reporter_by_surface.get(row, 1);
                let len = self.reporter_by_surface.get(row, 2);
                (start..start + len).map(|p| {
                    (
                        Reporter(self.reporter_pool.get(p as usize, 0)),
                        self.strings.get(self.reporter_pool.get(p as usize, 1)),
                    )
                })
            })
    }

    pub fn court_by_surface(&self, surface: &str) -> Option<Court> {
        self.surface_idx_run(&self.court_by_surface, surface).next().map(Court)
    }

    pub fn has_court_surface(&self, surface: &str) -> bool {
        self.surface_row(&self.court_by_surface, surface).is_some()
    }

    pub fn any_court_by_surface(&self, surface: &str, mut pred: impl FnMut(Court) -> bool) -> bool {
        self.surface_idx_run(&self.court_by_surface, surface).map(Court).any(|c| pred(c))
    }

    pub fn courts_by_surface(&self, surface: &str) -> Vec<Court> {
        self.surface_idx_run(&self.court_by_surface, surface).map(Court).collect()
    }

    pub fn courts_by_parenthetical(&self, surface: &str) -> Vec<Court> {
        let exact = self.courts_by_surface(surface);
        if !exact.is_empty() {
            return exact;
        }
        let normalized = parenthetical_fold(surface);
        if normalized.is_empty() {
            return Vec::new();
        }
        if let Some(row) = self.court_by_parenthetical.find(self.strings, 0, &normalized) {
            return self.idx_pool
                .run(self.court_by_parenthetical.get(row, 1), self.court_by_parenthetical.get(row, 2))
                .map(Court)
                .collect();
        }
        let rows = &self.court_by_parenthetical;
        let start = partition_point(rows.len(), |r| self.strings.get(rows.get(r, 0)) < normalized.as_str());
        let mut by_prefix = Vec::new();
        for r in start..rows.len() {
            if !self.strings.get(rows.get(r, 0)).starts_with(&normalized) {
                break;
            }
            by_prefix.extend(self.idx_pool.run(rows.get(r, 1), rows.get(r, 2)).map(Court));
        }
        if !by_prefix.is_empty() {
            return by_prefix;
        }
        self.courts_by_canlii_parenthetical(surface)
    }

    pub fn courts_by_canlii_parenthetical(&self, surface: &str) -> Vec<Court> {
        let tokens: Vec<String> = surface
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        let database = match tokens.as_slice() {
            [code] => code.clone(),
            [jurisdiction, code] if jurisdiction == "ca" => code.clone(),
            [jurisdiction, code] => format!("{jurisdiction}{code}"),
            _ => return Vec::new(),
        };
        let mut courts: Vec<Court> = Vec::new();
        for (court, kind, name) in self.canlii_names(&database) {
            if matches!(kind, CanliiName::Database { .. } | CanliiName::DatabasePrefix { .. })
                && name.eq_ignore_ascii_case(&database)
                && !courts.last().is_some_and(|last| *last == court)
            {
                courts.push(court);
            }
        }
        let named: Vec<Court> = courts.iter().copied().filter(|court| court.id() == database).collect();
        if courts.len() > 1 && !named.is_empty() { named } else { courts }
    }

    fn canlii_names(&self, name: &str) -> impl Iterator<Item = (Court, CanliiName, &'static str)> + '_ {
        let key = fold(name);
        let range = self
            .canlii_names_idx
            .find(self.strings, 0, &key)
            .map_or(0..0, |row| {
                let start = self.canlii_names_idx.get(row, 1);
                let len = self.canlii_names_idx.get(row, 2);
                start..start + len
            });
        range.map(|p| {
            let court = Court(self.canlii_pool.get(p as usize, 0));
            let kind = CanliiName::from_raw(
                self.canlii_pool.get(p as usize, 1),
                self.canlii_pool.get(p as usize, 2),
            );
            let route = |french: bool| if french { court.canlii_fr() } else { court.canlii() };
            let written = match kind {
                CanliiName::Database { french } => route(french).unwrap().database(),
                CanliiName::DatabasePrefix { french } => route(french).unwrap().database().split('-').next().unwrap(),
                CanliiName::Neutral(at) => court.neutral().get(at).unwrap(),
                CanliiName::Code { french: false, at } => court.canlii_codes().get(at).unwrap(),
                CanliiName::Code { french: true, at } => court.canlii_codes_fr().get(at).unwrap(),
            };
            (court, kind, written)
        })
    }

    pub fn canlii_route(&self, code: &str) -> Option<CanLiiRoute> {
        self.canlii_names(code).find_map(|(court, kind, name)| {
            let english = court.canlii()?;
            let french = court.canlii_fr();
            let route = match kind {
                CanliiName::Database { french: false } => english,
                CanliiName::Neutral(at) if !name.contains(char::is_whitespace) => {
                    if at % 2 == 1 { french.unwrap_or(english) } else { english }
                }
                CanliiName::Code { french: false, .. } => english,
                CanliiName::Code { french: true, .. } => french.unwrap_or(english),
                _ => return None,
            };
            (name.to_ascii_uppercase() == code).then_some(route)
        })
    }

    pub fn canlii_code_court(&self, code: &str, preferred: Option<Court>) -> Option<(Court, bool)> {
        let codes = || self.canlii_names(code).filter_map(|(court, kind, _)| match kind {
            CanliiName::Code { french, .. } => Some((court, french)),
            _ => None,
        });
        let french_of = |court: Court| codes().any(|(other, french)| french && other == court);
        preferred
            .filter(|preferred| codes().any(|(court, _)| court == *preferred))
            .or_else(|| codes().next().map(|(court, _)| court))
            .map(|court| (court, french_of(court)))
    }

    pub fn canlii_database_court(&self, jurisdiction: &str, database: &str) -> Option<Court> {
        self.canlii_names(database).find_map(|(court, kind, name)| match kind {
            CanliiName::Database { french } => {
                let route = if french { court.canlii_fr() } else { court.canlii() }?;
                (route.jurisdiction() == jurisdiction && name.eq_ignore_ascii_case(database)).then_some(court)
            }
            _ => None,
        })
    }

    pub fn reporter_by_surface(&self, surface: &str) -> Option<(Reporter, &'static str)> {
        self.surface_reporter_run(surface).next()
    }

    pub fn has_reporter_surface(&self, surface: &str) -> bool {
        self.surface_row(&self.reporter_by_surface, surface).is_some()
    }

    pub fn any_reporter_by_surface(
        &self,
        surface: &str,
        mut pred: impl FnMut(Reporter, &'static str) -> bool,
    ) -> bool {
        self.surface_reporter_run(surface).any(|(r, name)| pred(r, name))
    }

    pub fn reporters_by_surface(&self, surface: &str) -> Vec<(Reporter, &'static str)> {
        self.surface_reporter_run(surface).collect()
    }

    pub fn journal_by_surface(&self, surface: &str) -> Option<Journal> {
        self.surface_idx_run(&self.journal_by_surface, surface).next().map(Journal)
    }

    pub fn has_journal_surface(&self, surface: &str) -> bool {
        self.surface_row(&self.journal_by_surface, surface).is_some()
    }

    pub fn any_journal_by_surface(&self, surface: &str, mut pred: impl FnMut(Journal) -> bool) -> bool {
        self.surface_idx_run(&self.journal_by_surface, surface).map(Journal).any(|j| pred(j))
    }

    pub fn journals_by_surface(&self, surface: &str) -> Vec<Journal> {
        self.surface_idx_run(&self.journal_by_surface, surface).map(Journal).collect()
    }

    pub fn series_by_surface(&self, surface: &str) -> Option<Series> {
        self.surface_idx_run(&self.series_by_surface, surface).next().map(Series)
    }

    pub fn series_candidates(&self, surface: &str) -> Vec<Series> {
        self.surface_idx_run(&self.series_by_surface, surface).map(Series).collect()
    }

    pub fn constitutional_document(&self, document: &str) -> Option<&'static str> {
        self.constitutional_docs
            .find(self.strings, 0, document)
            .map(|row| self.strings.get(self.constitutional_docs.get(row, 1)))
    }

    pub fn constitutional_documents(&self) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
        (0..self.constitutional_docs.len()).map(|row| {
            (
                self.strings.get(self.constitutional_docs.get(row, 0)),
                self.strings.get(self.constitutional_docs.get(row, 1)),
            )
        })
    }
}

fn load() -> Registry {
    let held = std::str::from_utf8(legal_grammar::data("jurisdictions")).expect("jurisdiction names");
    assert_eq!(
        held,
        legal_grammar::compiled_jurisdictions!(),
        "legal-citations-data holds other jurisdictions than this engine reads: give it the engine's features"
    );
    let blob = Blob::new(legal_grammar::data("registry-index.bin"));
    Registry {
        strings: blob.strings(0),
        jurisdictions_rows: blob.rows(2, 4),
        courts_rows: blob.rows(3, 22),
        reporters_rows: blob.rows(4, 15),
        editions_rows: blob.rows(5, 5),
        numberings_rows: blob.rows(6, 6),
        series_rows: blob.rows(7, 10),
        journals_rows: blob.rows(8, 12),
        volume_years_rows: blob.rows(9, 3),
        canlii_routes: blob.rows(10, 8),
        constitutional_docs: blob.rows(11, 2),
        str_pool: blob.words(12),
        kv_pool: blob.rows(13, 2),
        court_by_id: blob.rows(14, 2),
        court_by_surface: blob.rows(15, 3),
        court_by_parenthetical: blob.rows(16, 3),
        canlii_names_idx: blob.rows(17, 3),
        canlii_pool: blob.rows(18, 3),
        reporter_by_surface: blob.rows(19, 3),
        reporter_pool: blob.rows(20, 2),
        series_by_surface: blob.rows(21, 3),
        journal_by_surface: blob.rows(22, 3),
        idx_pool: blob.words(23),
        reporter_id_map: std::sync::OnceLock::new(),
    }
}

/// Original upstream records and authored extensions, loaded only when `registry-source` is linked.
fn try_source_blob() -> Option<&'static serde_json::Value> {
    #[cfg(feature = "registry-source")]
    {
        static SOURCE: LazyLock<Option<serde_json::Value>> = LazyLock::new(|| {
            use std::io::Read;
            let compressed = legal_grammar::try_data("registry-source.json.gz")?;
            let mut bytes = Vec::new();
            flate2::read::GzDecoder::new(compressed)
                .read_to_end(&mut bytes)
                .expect("compiled source registry");
            Some(serde_json::from_slice(&bytes).expect("compiled source registry"))
        });
        return SOURCE.as_ref();
    }
    #[cfg(not(feature = "registry-source"))]
    None
}

pub fn try_source_registry() -> Option<&'static serde_json::Value> {
    try_source_blob().map(|blob| &blob["tables"])
}

pub fn source_registry() -> &'static serde_json::Value {
    try_source_registry().expect("registry source records require the `registry-source` feature")
}

pub(crate) fn try_source_record(table: &str, id: &str) -> Option<&'static serde_json::Value> {
    let blob = try_source_blob()?;
    let position = &blob["positions"][table][id];
    Some(
        &blob["tables"][table][position[0].as_str().expect("source key")]
            [position[1].as_u64().expect("source record") as usize],
    )
}

/// The embedded registry.
pub fn registry() -> &'static Registry {
    static REGISTRY: LazyLock<Registry> = LazyLock::new(load);
    &REGISTRY
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    registry();
    crate::warm_statics!(NONWORD);
}
