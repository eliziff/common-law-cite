//! Courts, reporters, statute/regulation series, and jurisdictions loaded from `registry-index.bin`.
use legal_grammar::table::{Blob, Rows, Strings, Words};
use legal_text::fold;
use std::marker::PhantomData;
use std::sync::LazyLock;

const NONE: u32 = u32::MAX;

#[inline]
fn fold_ascii_with<'a>(surface: &str, keep_underscore: bool, buf: &'a mut [u8; 128], heap: &'a mut String, fallback: fn(&str) -> String) -> &'a str {
    if surface.is_ascii() {
        let mut n = 0usize;
        for &b in surface.as_bytes() {
            if b.is_ascii_alphanumeric() || (keep_underscore && b == b'_') {
                if n == buf.len() {
                    heap.clear();
                    heap.extend(surface.bytes().filter(|&c| c.is_ascii_alphanumeric() || (keep_underscore && c == b'_')).map(|c| c.to_ascii_lowercase() as char));
                    return heap.as_str();
                }
                buf[n] = b.to_ascii_lowercase(); n += 1;
            }
        }
        // SAFETY: Every pushed byte is ASCII (`b <= 0x7f`), so `&buf[..n]` is valid UTF-8.
        return unsafe { std::str::from_utf8_unchecked(&buf[..n]) };
    }
    *heap = fallback(surface);
    heap.as_str()
}
#[inline]
fn fold_with<'a>(surface: &str, buf: &'a mut [u8; 128], heap: &'a mut String) -> &'a str { fold_ascii_with(surface, false, buf, heap, fold) }

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Names { pub en: &'static str, pub fr: Option<&'static str> }

macro_rules! enum_from_u32 {
    ($ty:ident, $msg:literal, $($v:ident),+ $(,)?) => {
        impl $ty { fn from_u32(v: u32) -> Self { const ALL: &[$ty] = &[$($ty::$v),+]; ALL.get(v as usize).copied().unwrap_or_else(|| panic!($msg, v)) } }
    };
}
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CourtLevel { Apex, Appellate, SuperiorTrial, InferiorTrial, Tribunal }
impl CourtLevel {
    /// 5 apex, 4 appellate, 3 superior trial, 2 inferior trial, 1 tribunal.
    pub fn rank(self) -> u8 { match self { Self::Apex => 5, Self::Appellate => 4, Self::SuperiorTrial => 3, Self::InferiorTrial => 2, Self::Tribunal => 1 } }
}
enum_from_u32!(CourtLevel, "unknown court level {}", Apex, Appellate, SuperiorTrial, InferiorTrial, Tribunal);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ReporterKind { Official, General, Specialty, Database, Digest }
enum_from_u32!(ReporterKind, "unknown reporter kind {}", Official, General, Specialty, Database, Digest);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SeriesKind { RevisedStatutes, AnnualStatutes, Regulations, Code, Dockets, Filings, Treaties }
enum_from_u32!(SeriesKind, "unknown series kind {}", RevisedStatutes, AnnualStatutes, Regulations, Code, Dockets, Filings, Treaties);

/// A contiguous slice of interned strings from `str_pool`.
#[derive(Clone, Copy, Debug)]
pub struct StrSlice { start: u32, len: u32 }
impl StrSlice {
    pub fn len(self) -> usize { self.len as usize }
    pub fn is_empty(self) -> bool { self.len == 0 }
    pub fn first(self) -> Option<&'static str> { self.get(0) }
    pub fn get(self, index: usize) -> Option<&'static str> {
        (index < self.len as usize).then(|| { let r = registry(); r.strings.get(r.str_pool.get(self.start as usize + index)) })
    }
    pub fn iter(self) -> impl ExactSizeIterator<Item = &'static str> {
        let r = registry(); (self.start..self.start + self.len).map(move |at| r.strings.get(r.str_pool.get(at as usize)))
    }
}
impl IntoIterator for StrSlice {
    type Item = &'static str;
    type IntoIter = std::iter::Map<std::ops::Range<u32>, fn(u32) -> &'static str>;
    fn into_iter(self) -> Self::IntoIter {
        fn read(at: u32) -> &'static str { let r = registry(); r.strings.get(r.str_pool.get(at as usize)) }
        (self.start..self.start + self.len).map(read)
    }
}
/// A contiguous slice of `(surface, canonical)` pairs from `kv_pool`.
#[derive(Clone, Copy, Debug)]
pub struct VariationsSlice { start: u32, len: u32 }
impl VariationsSlice {
    pub fn len(self) -> usize { self.len as usize }
    pub fn is_empty(self) -> bool { self.len == 0 }
    pub fn get(self, key: &str) -> Option<&'static str> { self.iter().find_map(|(k, v)| (k == key).then_some(v)) }
    pub fn iter(self) -> impl ExactSizeIterator<Item = (&'static str, &'static str)> {
        let r = registry();
        (self.start..self.start + self.len).map(move |row| (r.strings.get(r.kv_pool.get(row as usize, 0)), r.strings.get(r.kv_pool.get(row as usize, 1))))
    }
    pub fn values(self) -> impl ExactSizeIterator<Item = &'static str> { self.iter().map(|(_, v)| v) }
}
/// A typed slice over consecutive rows of an entity table.
#[derive(Clone, Copy, Debug)]
pub struct TableSlice<T> { start: u32, len: u32, _marker: PhantomData<T> }
impl<T: From<u32> + Copy> TableSlice<T> {
    fn new(start: u32, len: u32) -> Self { Self { start, len, _marker: PhantomData } }
    pub fn len(self) -> usize { self.len as usize }
    pub fn is_empty(self) -> bool { self.len == 0 }
    pub fn get(self, index: usize) -> Option<T> { (index < self.len as usize).then_some(T::from(self.start + index as u32)) }
    pub fn iter(self) -> impl ExactSizeIterator<Item = T> { (self.start..self.start + self.len).map(T::from) }
}
macro_rules! row_handle {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $name(u32);
        impl $name { #[inline] pub fn row_id(self) -> u16 { self.0 as u16 } }
        impl From<u32> for $name { fn from(v: u32) -> Self { Self(v) } }
    };
}
macro_rules! row_fields {
    ($rows:ident; $($name:ident : $kind:ident $args:tt),* $(,)?) => { $(row_fields!(@one $rows; $name : $kind $args);)* };
    (@one $rows:ident; $n:ident : str ($c:expr)) => { pub fn $n(self) -> &'static str { let r = registry(); r.strings.get(r.$rows.get(self.0 as usize, $c)) } };
    (@one $rows:ident; $n:ident : opt_str ($c:expr)) => { pub fn $n(self) -> Option<&'static str> { let r = registry(); r.opt_str(r.$rows.get(self.0 as usize, $c)) } };
    (@one $rows:ident; $n:ident : names ($e:expr, $f:expr)) => {
        pub fn $n(self) -> Names { let r = registry(); Names { en: r.strings.get(r.$rows.get(self.0 as usize, $e)), fr: r.opt_str(r.$rows.get(self.0 as usize, $f)) } }
    };
    (@one $rows:ident; $n:ident : bool ($c:expr)) => { pub fn $n(self) -> bool { registry().$rows.get(self.0 as usize, $c) != 0 } };
    (@one $rows:ident; $n:ident : u32 ($c:expr)) => { pub fn $n(self) -> u32 { registry().$rows.get(self.0 as usize, $c) } };
    (@one $rows:ident; $n:ident : u16 ($c:expr)) => { pub fn $n(self) -> u16 { registry().$rows.get(self.0 as usize, $c) as u16 } };
    (@one $rows:ident; $n:ident : opt_u16 ($c:expr)) => { pub fn $n(self) -> Option<u16> { opt_u16(registry().$rows.get(self.0 as usize, $c)) } };
    (@one $rows:ident; $n:ident : str_slice ($s:expr, $l:expr)) => {
        pub fn $n(self) -> StrSlice { let r = registry(); StrSlice { start: r.$rows.get(self.0 as usize, $s), len: r.$rows.get(self.0 as usize, $l) } }
    };
    (@one $rows:ident; $n:ident : variations ($s:expr, $l:expr)) => {
        pub fn $n(self) -> VariationsSlice { let r = registry(); VariationsSlice { start: r.$rows.get(self.0 as usize, $s), len: r.$rows.get(self.0 as usize, $l) } }
    };
    (@one $rows:ident; $n:ident : table_slice ($ty:ty; $s:expr, $l:expr)) => {
        pub fn $n(self) -> TableSlice<$ty> { let r = registry(); TableSlice::new(r.$rows.get(self.0 as usize, $s), r.$rows.get(self.0 as usize, $l)) }
    };
    (@one $rows:ident; $n:ident : canlii ($c:expr)) => {
        pub fn $n(self) -> Option<CanLiiRoute> { let i = registry().$rows.get(self.0 as usize, $c); (i != NONE).then_some(CanLiiRoute(i)) }
    };
    (@one $rows:ident; $n:ident : enum_u32 ($ty:ty; $c:expr)) => { pub fn $n(self) -> $ty { <$ty>::from_u32(registry().$rows.get(self.0 as usize, $c)) } };
}
row_handle!(CanLiiRoute);
impl CanLiiRoute {
    row_fields!(canlii_routes; jurisdiction: str(0), database: str(1), series: opt_str(2), year: opt_str(3),
        as_enacted_from: opt_str(4), historical_before: opt_str(5), numbered_supplement: opt_str(6), schedules: opt_str(7));
}
row_handle!(Jurisdiction);
impl Jurisdiction { row_fields!(jurisdictions_rows; id: str(0), name: names(1, 2), parent: opt_str(3)); }
row_handle!(Court);
impl Court {
    row_fields!(courts_rows; id: str(0), name: names(1, 2), jurisdiction: str(3), level: enum_u32(CourtLevel; 4),
        neutral: str_slice(5, 6), aliases: str_slice(7, 8), canlii: canlii(10), canlii_fr: canlii(11), canlii_french: bool(12),
        canlii_codes: str_slice(13, 14), canlii_codes_fr: str_slice(15, 16), canlii_id_code: opt_str(17), caselaw: opt_str(18),
        start: opt_u16(19), end: opt_u16(20), parent: opt_str(21));
}
row_handle!(Edition);
impl Edition { row_fields!(editions_rows; abbreviation: str(0), start: opt_u16(1), end: opt_u16(2), numbering: table_slice(Numbering; 3, 4)); }
row_handle!(Numbering);
impl Numbering { row_fields!(numberings_rows; start: opt_u16(0), end: opt_u16(1), year_volume: bool(2), short_year_century: opt_u16(3), edition: opt_str(4), evidence: str(5)); }
row_handle!(Reporter);
impl Reporter {
    row_fields!(reporters_rows; id: str(0), name: names(1, 2), kind: enum_u32(ReporterKind; 3),
        jurisdiction: opt_str(4), courts: str_slice(5, 6), default_court: opt_str(7), editions: table_slice(Edition; 8, 9),
        variations: variations(10, 11), year_volume: bool(12), source: str(13), verified: bool(14), reprint: bool(15));
    pub(crate) fn edition_by_abbr(self, canonical: &str) -> Option<Edition> { self.editions().iter().find(|e| e.abbreviation() == canonical) }
}
row_handle!(Series);
impl Series {
    row_fields!(series_rows; id: str(0), name: names(1, 2), kind: enum_u32(SeriesKind; 3),
        jurisdiction: str(4), abbreviation: str(5), variations: str_slice(6, 7), language: opt_str(8), canlii: canlii(9));
}
row_handle!(VolumeYear);
impl VolumeYear { row_fields!(volume_years_rows; volume: u32(0), year: u16(1), last_year: opt_u16(2)); }
row_handle!(Journal);
impl Journal {
    row_fields!(journals_rows; id: str(0), name: opt_str(1), abbreviation: str(2), variations: str_slice(3, 4),
        jurisdiction: opt_str(5), source: str(6), verified: bool(7), start: opt_u16(8), end: opt_u16(9), anchors: table_slice(VolumeYear; 10, 11));
    pub fn holds(self, volume: Option<u32>, year: u16) -> bool {
        if self.start().is_some_and(|s| year < s) || self.end().is_some_and(|e| year > e) { return false; }
        let Some(volume) = volume else { return true };
        let anchors = self.anchors();
        let before = anchors.iter().filter(|a| a.volume() < volume).map(VolumeYear::year).max();
        let after = anchors.iter().filter(|a| a.volume() > volume).map(|a| a.last_year().unwrap_or_else(|| a.year())).min();
        before.is_none_or(|first| first <= year) && after.is_none_or(|last| year <= last)
    }
}
fn opt_u16(v: u32) -> Option<u16> { (v != NONE).then_some(v as u16) }

#[derive(Clone, Copy, Debug)]
enum CanliiName { Database { french: bool }, DatabasePrefix { french: bool }, Neutral(usize), Code { french: bool, at: usize } }
impl CanliiName {
    fn from_raw(kind: u32, detail: u32) -> Self {
        match kind {
            0 => Self::Database { french: false }, 1 => Self::Database { french: true },
            2 => Self::DatabasePrefix { french: false }, 3 => Self::DatabasePrefix { french: true },
            4 => Self::Neutral(detail as usize), 5 => Self::Code { french: false, at: detail as usize }, 6 => Self::Code { french: true, at: detail as usize },
            other => panic!("unknown canlii name kind {other}"),
        }
    }
}
struct IndexedTable { rows: Rows, cache: std::sync::OnceLock<crate::fx::FxMap<&'static str, u32>> }
impl IndexedTable {
    fn new(rows: Rows) -> Self { Self { rows, cache: Default::default() } }
    fn map(&self, strings: Strings) -> &crate::fx::FxMap<&'static str, u32> {
        self.cache.get_or_init(|| {
            let mut m = crate::fx::FxMap::with_capacity_and_hasher(self.rows.len(), Default::default());
            for row in 0..self.rows.len() { m.insert(strings.get(self.rows.get(row, 0)), row as u32); }
            m
        })
    }
    fn row(&self, strings: Strings, surface: &str) -> Option<usize> { with_folded_key(surface, |k| self.map(strings).get(k).map(|&r| r as usize)) }
    fn range(&self, strings: Strings, surface: &str) -> std::ops::Range<usize> {
        self.row(strings, surface).map_or(0..0, |r| { let s = self.rows.get(r, 1) as usize; s..s + self.rows.get(r, 2) as usize })
    }
    fn run(&self, strings: Strings, pool: Words, surface: &str) -> impl ExactSizeIterator<Item = u32> {
        self.range(strings, surface).map(move |i| pool.get(i))
    }
}
#[inline]
fn with_folded_key<R>(surface: &str, f: impl FnOnce(&str) -> R) -> R {
    let (mut buf, mut heap) = ([0u8; 128], String::new());
    f(fold_with(surface, &mut buf, &mut heap))
}
pub struct Registry {
    strings: Strings, jurisdictions_rows: Rows, courts_rows: Rows, reporters_rows: Rows, editions_rows: Rows,
    numberings_rows: Rows, series_rows: Rows, journals_rows: Rows, volume_years_rows: Rows, canlii_routes: Rows,
    constitutional_docs: Rows, str_pool: Words, kv_pool: Rows, court_by_id: Rows, court_by_surface: IndexedTable,
    court_by_parenthetical: IndexedTable, canlii_names_idx: Rows, canlii_pool: Rows, reporter_by_surface: IndexedTable,
    reporter_pool: Rows, series_by_surface: IndexedTable, journal_by_surface: IndexedTable, idx_pool: Words,
    reporter_id_map: std::sync::OnceLock<std::collections::HashMap<&'static str, Reporter>>,
}
// `court.parenthetical.nonword` is `[^\w]`, whose Unicode Mark/Connector_Punctuation differs from `is_alphanumeric() || '_'`.
static NONWORD: LazyLock<regex::Regex> = LazyLock::new(|| legal_grammar::compile_rust_table_entry("court.parenthetical.nonword").expect("court parenthetical normalization"));
fn parenthetical_fold(surface: &str) -> String { NONWORD.replace_all(surface, "").to_lowercase() }

macro_rules! surface_lookups {
    ($ty:ident, $table:ident, $one:ident, $has:ident, $all:ident) => {
        pub fn $one(&self, s: &str) -> Option<$ty> { self.$table.run(self.strings, self.idx_pool, s).next().map($ty) }
        pub fn $has(&self, s: &str) -> bool { self.$table.row(self.strings, s).is_some() }
        pub fn $all(&self, s: &str) -> Vec<$ty> { self.$table.run(self.strings, self.idx_pool, s).map($ty).collect() }
    };
}
impl Registry {
    fn opt_str(&self, id: u32) -> Option<&'static str> { (id != NONE).then(|| self.strings.get(id)) }
    pub fn jurisdictions(&self) -> TableSlice<Jurisdiction> { TableSlice::new(0, self.jurisdictions_rows.len() as u32) }
    pub fn courts(&self) -> TableSlice<Court> { TableSlice::new(0, self.courts_rows.len() as u32) }
    pub fn court_by_row(&self, row: u16) -> Option<Court> { ((row as usize) < self.courts_rows.len()).then_some(Court(row as u32)) }
    pub fn reporters(&self) -> TableSlice<Reporter> { TableSlice::new(0, self.reporters_rows.len() as u32) }
    pub fn reporter_by_row(&self, row: u16) -> Option<Reporter> { ((row as usize) < self.reporters_rows.len()).then_some(Reporter(row as u32)) }
    pub fn series(&self) -> TableSlice<Series> { TableSlice::new(0, self.series_rows.len() as u32) }
    pub fn series_by_row(&self, row: u16) -> Option<Series> { ((row as usize) < self.series_rows.len()).then_some(Series(row as u32)) }
    pub fn journals(&self) -> TableSlice<Journal> { TableSlice::new(0, self.journals_rows.len() as u32) }
    pub fn journal_by_row(&self, row: u16) -> Option<Journal> { ((row as usize) < self.journals_rows.len()).then_some(Journal(row as u32)) }

    pub fn jurisdiction(&self, id: &str) -> Option<Jurisdiction> { self.jurisdictions_rows.find(self.strings, 0, id).map(|r| Jurisdiction(r as u32)) }
    pub fn court(&self, id: &str) -> Option<Court> { self.court_by_id.find(self.strings, 0, id).map(|r| Court(self.court_by_id.get(r, 1))) }
    pub fn reporter(&self, id: &str) -> Option<Reporter> {
        self.reporter_id_map.get_or_init(|| self.reporters().iter().map(|r| (r.id(), r)).collect()).get(id).copied()
    }
    pub(crate) fn surface_reporter_run(&self, surface: &str) -> impl ExactSizeIterator<Item = (Reporter, &'static str)> + '_ {
        self.reporter_by_surface.range(self.strings, surface)
            .map(|p| (Reporter(self.reporter_pool.get(p, 0)), self.strings.get(self.reporter_pool.get(p, 1))))
    }
    pub(crate) fn surface_court_run(&self, s: &str) -> impl Iterator<Item = Court> + '_ { self.court_by_surface.run(self.strings, self.idx_pool, s).map(Court) }
    pub(crate) fn surface_journal_run(&self, s: &str) -> impl Iterator<Item = Journal> + '_ { self.journal_by_surface.run(self.strings, self.idx_pool, s).map(Journal) }
    pub(crate) fn surface_series_run(&self, s: &str) -> impl Iterator<Item = Series> + '_ { self.series_by_surface.run(self.strings, self.idx_pool, s).map(Series) }
    surface_lookups!(Court, court_by_surface, court_by_surface, has_court_surface, courts_by_surface);

    fn exact_court_row<'a>(&self, surface: &str, buf: &'a mut [u8; 128], heap: &'a mut String) -> (Option<(Rows, usize)>, &'a str) {
        if let Some(row) = self.court_by_surface.row(self.strings, surface) { return (Some((self.court_by_surface.rows, row)), ""); }
        let norm = fold_ascii_with(surface, true, buf, heap, parenthetical_fold);
        let hit = (!norm.is_empty()).then(|| self.court_by_parenthetical.map(self.strings).get(norm)
            .map(|&r| (self.court_by_parenthetical.rows, r as usize))).flatten();
        (hit, norm)
    }
    pub fn has_court_parenthetical(&self, surface: &str) -> bool {
        let (mut buf, mut heap) = ([0u8; 128], String::new());
        self.exact_court_row(surface, &mut buf, &mut heap).0.is_some()
    }
    pub fn for_each_court_by_parenthetical(&self, surface: &str, mut f: impl FnMut(Court)) {
        let (mut buf, mut heap) = ([0u8; 128], String::new());
        let (exact, norm) = self.exact_court_row(surface, &mut buf, &mut heap);
        if let Some((rows, row)) = exact {
            for c in self.idx_pool.run(rows.get(row, 1), rows.get(row, 2)).map(Court) { f(c); }
            return;
        }
        if norm.is_empty() { return; }
        let rows = &self.court_by_parenthetical.rows;
        let start = legal_grammar::table::partition_point(rows.len(), |r| self.strings.get(rows.get(r, 0)) < norm);
        let mut any_prefix = false;
        for r in start..rows.len() {
            if !self.strings.get(rows.get(r, 0)).starts_with(norm) { break; }
            for c in self.idx_pool.run(rows.get(r, 1), rows.get(r, 2)).map(Court) { any_prefix = true; f(c); }
        }
        if any_prefix { return; }
        let (mut toks, mut count) = (["", ""], 0usize);
        for part in surface.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()) {
            if count == 2 { return; }
            toks[count] = part; count += 1;
        }
        let database = match count {
            1 => fold_with(toks[0], &mut buf, &mut heap),
            2 if toks[0].eq_ignore_ascii_case("ca") => fold_with(toks[1], &mut buf, &mut heap),
            2 if toks[0].len() + toks[1].len() <= buf.len() => {
                let mut n = 0usize;
                for &b in toks[0].as_bytes().iter().chain(toks[1].as_bytes()) { buf[n] = b.to_ascii_lowercase(); n += 1; }
                std::str::from_utf8(&buf[..n]).unwrap_or("")
            }
            2 => { heap = toks[0].bytes().chain(toks[1].bytes()).map(|b| b.to_ascii_lowercase() as char).collect(); heap.as_str() }
            _ => return,
        };
        let (mut out, mut n_out, mut named, mut n_named) = ([Court(0); 16], 0usize, [Court(0); 16], 0usize);
        for (court, kind, name) in self.canlii_names(database) {
            if matches!(kind, CanliiName::Database { .. } | CanliiName::DatabasePrefix { .. })
                && name.eq_ignore_ascii_case(database) && (n_out == 0 || out[n_out - 1] != court)
            {
                if n_out < out.len() { out[n_out] = court; n_out += 1; }
                if court.id() == database && n_named < named.len() { named[n_named] = court; n_named += 1; }
            }
        }
        for &c in if n_out > 1 && n_named > 0 { &named[..n_named] } else { &out[..n_out] } { f(c); }
    }
    pub fn courts_by_parenthetical(&self, surface: &str) -> Vec<Court> {
        let mut out = Vec::new(); self.for_each_court_by_parenthetical(surface, |c| out.push(c)); out
    }
    fn canlii_names(&self, name: &str) -> impl Iterator<Item = (Court, CanliiName, &'static str)> + '_ {
        let range = with_folded_key(name, |k| self.canlii_names_idx.find(self.strings, 0, k)).map_or(0..0, |r| {
            let s = self.canlii_names_idx.get(r, 1); s..s + self.canlii_names_idx.get(r, 2)
        });
        range.map(|p| {
            let court = Court(self.canlii_pool.get(p as usize, 0));
            let kind = CanliiName::from_raw(self.canlii_pool.get(p as usize, 1), self.canlii_pool.get(p as usize, 2));
            let rt = |fr: bool| if fr { court.canlii_fr() } else { court.canlii() };
            let written = match kind {
                CanliiName::Database { french } => rt(french).unwrap().database(),
                CanliiName::DatabasePrefix { french } => rt(french).unwrap().database().split('-').next().unwrap(),
                CanliiName::Neutral(at) => court.neutral().get(at).unwrap(),
                CanliiName::Code { french: false, at } => court.canlii_codes().get(at).unwrap(),
                CanliiName::Code { french: true, at } => court.canlii_codes_fr().get(at).unwrap(),
            };
            (court, kind, written)
        })
    }
    pub fn canlii_route(&self, code: &str) -> Option<CanLiiRoute> {
        self.canlii_names(code).find_map(|(court, kind, name)| {
            let (en, fr) = (court.canlii()?, court.canlii_fr());
            let route = match kind {
                CanliiName::Database { french: false } | CanliiName::Code { french: false, .. } => en,
                CanliiName::Neutral(at) if !name.contains(char::is_whitespace) => if at % 2 == 1 { fr.unwrap_or(en) } else { en },
                CanliiName::Code { french: true, .. } => fr.unwrap_or(en),
                _ => return None,
            };
            (name.to_ascii_uppercase() == code).then_some(route)
        })
    }
    pub fn canlii_code_court(&self, code: &str, preferred: Option<Court>) -> Option<(Court, bool)> {
        let codes = || self.canlii_names(code).filter_map(|(c, k, _)| match k { CanliiName::Code { french, .. } => Some((c, french)), _ => None });
        preferred.filter(|p| codes().any(|(c, _)| c == *p)).or_else(|| codes().next().map(|(c, _)| c))
            .map(|c| (c, codes().any(|(o, fr)| fr && o == c)))
    }
    pub fn canlii_database_court(&self, jur: &str, db: &str) -> Option<Court> {
        self.canlii_names(db).find_map(|(court, kind, name)| match kind {
            CanliiName::Database { french } => {
                let rt = if french { court.canlii_fr() } else { court.canlii() }?;
                (rt.jurisdiction() == jur && name.eq_ignore_ascii_case(db)).then_some(court)
            }
            _ => None,
        })
    }
    pub fn reporter_by_surface(&self, s: &str) -> Option<(Reporter, &'static str)> { self.surface_reporter_run(s).next() }
    pub fn has_reporter_surface(&self, s: &str) -> bool { self.reporter_by_surface.row(self.strings, s).is_some() }
    pub fn reporters_by_surface(&self, s: &str) -> Vec<(Reporter, &'static str)> { self.surface_reporter_run(s).collect() }
    surface_lookups!(Journal, journal_by_surface, journal_by_surface, has_journal_surface, journals_by_surface);
    pub fn series_by_surface(&self, s: &str) -> Option<Series> { self.series_by_surface.run(self.strings, self.idx_pool, s).next().map(Series) }
    pub fn series_candidates(&self, s: &str) -> Vec<Series> { self.series_by_surface.run(self.strings, self.idx_pool, s).map(Series).collect() }
    pub fn constitutional_document(&self, doc: &str) -> Option<&'static str> {
        self.constitutional_docs.find(self.strings, 0, doc).map(|r| self.strings.get(self.constitutional_docs.get(r, 1)))
    }
    pub fn constitutional_documents(&self) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
        (0..self.constitutional_docs.len()).map(|r| (self.strings.get(self.constitutional_docs.get(r, 0)), self.strings.get(self.constitutional_docs.get(r, 1))))
    }
}
fn load() -> Registry {
    let held = std::str::from_utf8(legal_grammar::data("jurisdictions")).expect("jurisdiction names");
    assert_eq!(held, legal_grammar::compiled_jurisdictions!(),
        "common-law-cite-data holds other jurisdictions than this engine reads: give it the engine's features");
    let blob = Blob::new(legal_grammar::data("registry-index.bin"));
    Registry {
        strings: blob.strings(0), jurisdictions_rows: blob.rows(2, 4), courts_rows: blob.rows(3, 22), reporters_rows: blob.rows(4, 16),
        editions_rows: blob.rows(5, 5), numberings_rows: blob.rows(6, 6), series_rows: blob.rows(7, 10), journals_rows: blob.rows(8, 12),
        volume_years_rows: blob.rows(9, 3), canlii_routes: blob.rows(10, 8), constitutional_docs: blob.rows(11, 2),
        str_pool: blob.words(12), kv_pool: blob.rows(13, 2), court_by_id: blob.rows(14, 2),
        court_by_surface: IndexedTable::new(blob.rows(15, 3)), court_by_parenthetical: IndexedTable::new(blob.rows(16, 3)),
        canlii_names_idx: blob.rows(17, 3), canlii_pool: blob.rows(18, 3), reporter_by_surface: IndexedTable::new(blob.rows(19, 3)),
        reporter_pool: blob.rows(20, 2), series_by_surface: IndexedTable::new(blob.rows(21, 3)),
        journal_by_surface: IndexedTable::new(blob.rows(22, 3)), idx_pool: blob.words(23), reporter_id_map: Default::default(),
    }
}
fn try_source_blob() -> Option<&'static serde_json::Value> {
    #[cfg(feature = "registry-source")]
    {
        static SOURCE: LazyLock<Option<serde_json::Value>> = LazyLock::new(|| {
            use std::io::Read;
            let mut bytes = Vec::new();
            flate2::read::GzDecoder::new(legal_grammar::try_data("registry-source.json.gz")?).read_to_end(&mut bytes).expect("compiled source registry");
            Some(serde_json::from_slice(&bytes).expect("compiled source registry"))
        });
        SOURCE.as_ref()
    }
    #[cfg(not(feature = "registry-source"))]
    None
}
pub fn try_source_registry() -> Option<&'static serde_json::Value> { try_source_blob().map(|b| &b["tables"]) }
pub fn source_registry() -> &'static serde_json::Value { try_source_registry().expect("registry source records require the `registry-source` feature") }
pub(crate) fn try_source_record(table: &str, id: &str) -> Option<&'static serde_json::Value> {
    let blob = try_source_blob()?;
    let pos = &blob["positions"][table][id];
    Some(&blob["tables"][table][pos[0].as_str().expect("source key")][pos[1].as_u64().expect("source record") as usize])
}
/// The embedded registry.
pub fn registry() -> &'static Registry { static REGISTRY: LazyLock<Registry> = LazyLock::new(load); &REGISTRY }
/// The embedded newline-delimited list of known statute titles from the registry data.
pub fn statute_titles() -> String {
    use std::io::Read;
    let mut titles = String::new();
    flate2::read::GzDecoder::new(legal_grammar::data("statute-titles.txt.gz")).read_to_string(&mut titles).expect("statute titles");
    titles
}
/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    let r = registry();
    let _ = (r.has_reporter_surface(""), r.has_journal_surface(""), r.has_court_surface(""), r.series_by_surface(""));
    let _ = r.courts_by_parenthetical("");
    crate::warm_statics!(NONWORD);
}
