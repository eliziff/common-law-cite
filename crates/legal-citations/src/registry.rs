//! Courts, reporters, statute and regulation series, and jurisdictions.
//!
//! The registry is data, not code: every table lives as JSON under
//! `crates/legal-citations/registry/` so non-Rust consumers can read the same
//! source records through the registry API. Canadian, Commonwealth and
//! international entries are authored here; complete Free Law Project sources
//! are copied unchanged into `registry/upstream/` at the versions pinned in
//! `upstream.lock`. Build-time matching indexes preserve citation identity
//! separately from the public source schema. See `registry/README.md`.
//!
//! # Verified and unverified entries
//!
//! Every [`Reporter`] and [`Journal`] carries `verified` (JSON default `true`;
//! only `"verified": false` is ever written). An unverified entry is an
//! abbreviation from an inventory that does not say what it abbreviates: the
//! McGill list entries that neither a name cue (`Rep`, `Cas`, `LJ`, `Rev`, ...)
//! nor a manual identification classified. They are kept so a surface is
//! recognised at all, but they are not evidence of kind:
//!
//! * Lookups prefer a verified entry over an unverified one sharing a surface.
//! * Consumers (the classify stage) must ignore an unverified journal or
//!   reporter whenever it conflicts with grammar evidence, e.g. a
//!   `(1979) 2 EHRR 245` or `[1990] 1 Xyz 12` shape is a case report even if
//!   `Xyz` is only known as an unverified journal, and an unverified entry
//!   alone never turns a citation into a journal article.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Names {
    pub en: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fr: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Jurisdiction {
    /// `ca`, `ca-on`, `uk`, `uk-ew`, `au`, `au-nsw`, `nz`, `us`, `us-ca`, `int`.
    pub id: String,
    pub name: Names,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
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
}

/// Where a public source publishes a court's decisions.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CanLiiRoute {
    /// CanLII jurisdiction path segment (`ca`, `on`, `yk`).
    pub jurisdiction: String,
    /// CanLII database id with its exact casing (`scc`, `fct`, `NBQB`).
    pub database: String,
    /// A series CanLII files under another's abbreviation (`SOR` for the federal regulations a territory kept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    /// How CanLII writes a series' regulation years where it is not two digits before 2000 and four after: `four`,
    /// `two` or `written`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<String>,
    /// The first year CanLII holds an annual series as enacted; an earlier act, and a schedule, is on its consolidated
    /// statutes' page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_enacted_from: Option<String>,
    /// The year of the revision a series' current consolidation replaced: older revisions are CanLII's historical
    /// statutes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub historical_before: Option<String>,
    /// The revision whose own chapters are lettered and whose one supplement's are numbered: a numbered chapter cited
    /// in it is the supplement's (RSA 1980, c 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numbered_supplement: Option<String>,
    /// Where CanLII files a series' statutes' schedules where not with the statutes: `regu`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedules: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Court {
    /// Stable registry id: lowercase neutral code where one exists (`scc`,
    /// `onca`, `ewca-civ`, `hca`), else courts-db's id for US courts.
    pub id: String,
    pub name: Names,
    pub jurisdiction: String,
    pub level: CourtLevel,
    /// Neutral-citation court identifiers, English first (`SCC`, `CSC`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub neutral: Vec<String>,
    /// Other surface forms read in parentheticals and headings (`ON CA`,
    /// `Ont CA`, `C.A. Ont.`, `2d Cir.`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Original courts-db citation string, distinct from other aliases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation_string: Option<String>,
    /// Contradictory source dates retained without inventing corrected bounds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_dates: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canlii: Option<CanLiiRoute>,
    /// The route CanLII uses for decisions cited by the court's French neutral
    /// identifier (`2019 CSC 5` lives under `fr/ca/csc`, not `ca/scc`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canlii_fr: Option<CanLiiRoute>,
    /// CanLII publishes the court's decisions under its French interface only
    /// (Quebec courts: `fr/qc/qcca`), whatever the requested language.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub canlii_french: bool,
    /// Further codes CanLII uses in the ids of this court's decisions (a division's code:
    /// `2014 SSTAD 300` is `ca/sst/doc/2014/2014sstad300`). They build CanLII links only: the
    /// court is not recognized or keyed by them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canlii_codes: Vec<String>,
    /// As [`Court::canlii_codes`], under CanLII's French interface and the `canlii_fr` route when
    /// there is one (`2010 CRTFP 14` is `fr/ca/pslrb/doc/2010/2010crtfp14`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canlii_codes_fr: Vec<String>,
    /// The one code CanLII uses in every decision id of this court, whichever of its neutral codes a citation writes
    /// (`2026 CRAC 18` is `ca/cart/doc/2026/2026cart18`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canlii_id_code: Option<String>,
    /// Where a publisher prints the court's decisions by neutral citation: a URL with `{year}` and `{number}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caselaw: Option<String>,
    /// First and last year the court issued decisions under this identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<u16>,
    /// The court this one succeeded (`onsc` after `oncj-gen`) or sits within.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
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

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Edition {
    /// Canonical abbreviation of the edition (`DLR (4th)`, `F.3d`).
    pub abbreviation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<u16>,
    /// Numbering regimes when this edition changed between continuous and
    /// annually reset volumes. Missing/ambiguous years cannot be guessed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub numbering: Vec<Numbering>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Numbering {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<u16>,
    pub year_volume: bool,
    /// A two-digit report-year locator in this period, e.g. 82 DTC = 1982.
    /// The expanded year must lie within the period's explicit bounds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_year_century: Option<u16>,
    /// Edition implied by this period when the citation omits its series label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    pub evidence: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Reporter {
    /// Stable registry id (`scr`, `dlr`, `ac`, `us`, `f`).
    pub id: String,
    pub name: Names,
    pub kind: ReporterKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jurisdiction: Option<String>,
    /// Courts whose decisions the reporter publishes; empty for general reporters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub courts: Vec<String>,
    /// Reporter-based inference used only when the citation does not name a court.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_court: Option<String>,
    pub editions: Vec<Edition>,
    /// Surface form -> canonical edition abbreviation (`S.C.R.` -> `SCR`,
    /// `R.C.S.` -> `SCR`, `D.L.R. (4th)` -> `DLR (4th)`).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub variations: HashMap<String, String>,
    /// Commonwealth year-as-volume series: `[1932] AC 562`, `[2016] 1 SCR 631`.
    #[serde(default)]
    pub year_volume: bool,
    /// Where the data came from: `authored`, `reporters-db`, `mcgill`.
    pub source: String,
    /// `false` when the source does not establish that this is a law report
    /// (see the module documentation).
    #[serde(default = "verified_default", skip_serializing_if = "is_verified")]
    pub verified: bool,
}

fn verified_default() -> bool {
    true
}

fn is_verified(verified: &bool) -> bool {
    *verified
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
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

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Series {
    /// `rsc`, `sc`, `rso`, `so`, `sor`, `oreg`, `rlrq`, `usc`.
    pub id: String,
    pub name: Names,
    pub kind: SeriesKind,
    pub jurisdiction: String,
    /// Canonical McGill abbreviation (`RSC`, `SOR`, `O Reg`).
    pub abbreviation: String,
    /// Other surface forms, including French and dotted forms (`R.S.C.`, `LRC`, `L.R.C.`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// CanLII legislation database id for the series, when CanLII publishes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canlii: Option<CanLiiRoute>,
}

/// A law journal or other periodical: `McGill LJ`, `Harv. L. Rev.`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Journal {
    pub id: String,
    /// Full title, when the source gives one (the McGill inventory does not).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub abbreviation: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jurisdiction: Option<String>,
    /// Where the data came from: `mcgill`, `reporters-db`.
    pub source: String,
    /// `false` when the source does not establish that this is a periodical
    /// (see the module documentation).
    #[serde(default = "verified_default", skip_serializing_if = "is_verified")]
    pub verified: bool,
    /// The year of its first volume and of its last, where a source states them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<u16>,
    /// Volumes a source shows with the year (or years) they appeared, by volume.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<VolumeYear>,
}

/// A volume of a periodical and the year it appeared, or the years it spans.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct VolumeYear {
    pub volume: u32,
    pub year: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_year: Option<u16>,
}

impl Journal {
    /// Whether the journal can have published `volume` in `year`: within its run, and no earlier than a volume before it
    /// and no later than a volume after it appeared (volumes only follow one another), where a source gives them. A
    /// volume's own anchor bounds nothing, since a volume can span years and its anchor names one of them. What no
    /// source states rules nothing out.
    pub fn holds(&self, volume: Option<u32>, year: u16) -> bool {
        if self.start.is_some_and(|start| year < start) || self.end.is_some_and(|end| year > end) { return false; }
        let Some(volume) = volume else { return true };
        let before = self.anchors.iter().filter(|anchor| anchor.volume < volume).map(|anchor| anchor.year).max();
        let after = self.anchors.iter().filter(|anchor| anchor.volume > volume)
            .map(|anchor| anchor.last_year.unwrap_or(anchor.year)).min();
        before.is_none_or(|first| first <= year) && after.is_none_or(|last| year <= last)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Registry {
    pub jurisdictions: Vec<Jurisdiction>,
    pub courts: Vec<Court>,
    pub reporters: Vec<Reporter>,
    pub series: Vec<Series>,
    #[serde(default)]
    pub journals: Vec<Journal>,
    #[serde(skip)]
    index: Index,
}

/// Surface lookups are single-valued and first-listed-wins, except that a
/// verified reporter or journal always outranks an unverified one: authored
/// tables load before upstream ones, and within a table a Canadian entry is listed
/// before a colliding Commonwealth one (`FCA`, `CLR`, `FCR`, `SI`). The
/// `*s_by_surface` accessors return every entry sharing a surface, in the same
/// order, for callers that disambiguate by context (`[2020] FCA 5` is
/// Australian, `2020 FCA 5` Canadian).
#[derive(Clone, Debug, Default)]
struct Index {
    court_by_id: HashMap<String, usize>,
    court_by_surface: HashMap<String, Vec<usize>>,
    court_by_parenthetical: BTreeMap<String, Vec<usize>>,
    /// Each name CanLII gives a court (its databases, their part before a hyphen, its neutral codes and the codes only
    /// CanLII's decision ids use), folded, with the courts it names and how, in listed order and, within a court, in
    /// that order.
    canlii_names: HashMap<String, Vec<(usize, CanliiName)>>,
    reporter_by_surface: HashMap<String, Vec<(usize, String)>>,
    series_by_surface: HashMap<String, Vec<usize>>,
    journal_by_surface: HashMap<String, Vec<usize>>,
}

/// How a name CanLII gives a court names it: the database of its route (`canlii_fr`'s where `french`) or that
/// database's part before a hyphen (`citt` of `citt-tcce`), one of its neutral codes by position, or one of the codes
/// only CanLII's decision ids use by position (its French ones where `french`).
#[derive(Clone, Copy, Debug)]
enum CanliiName {
    Database { french: bool },
    DatabasePrefix { french: bool },
    Neutral(usize),
    Code { french: bool, at: usize },
}

/// Case- and punctuation-insensitive lookup form of a surface string:
/// `S.C.R.`, `S C R` and `scr` all fold to `scr`; `D.L.R. (4th)` to `dlr4th`.
pub fn fold(surface: &str) -> String {
    surface
        .chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

static NONWORD: LazyLock<regex::Regex> = LazyLock::new(|| {
    let tables = legal_grammar::load_tables().expect("grammar corpus");
    regex::Regex::new(&tables["court.parenthetical.nonword"].entry.pattern)
        .expect("court parenthetical normalization")
});
/// Eyecite helpers.get_court_by_paren uses Unicode regex word characters.
fn parenthetical_fold(surface: &str) -> String {
    NONWORD.replace_all(surface, "").to_lowercase()
}

impl Registry {
    fn indexed(mut self) -> Self {
        let mut index = Index::default();
        for (position, court) in self.courts.iter().enumerate() {
            index.court_by_id.insert(court.id.clone(), position);
            if let Some(surface) = &court.citation_string {
                index.court_by_parenthetical.entry(parenthetical_fold(surface)).or_default().push(position);
            }
            for surface in court.neutral.iter().chain(&court.aliases) {
                let courts = index.court_by_surface.entry(fold(surface)).or_default();
                if !courts.contains(&position) {
                    courts.push(position);
                }
            }
            let mut name = |name: &str, kind| index.canlii_names.entry(fold(name)).or_default().push((position, kind));
            for (french, route) in [(false, &court.canlii), (true, &court.canlii_fr)] {
                let Some(route) = route else { continue };
                name(&route.database, CanliiName::Database { french });
                if let Some((prefix, _)) = route.database.split_once('-') { name(prefix, CanliiName::DatabasePrefix { french }); }
            }
            for (at, code) in court.neutral.iter().enumerate() { name(code, CanliiName::Neutral(at)); }
            for (french, codes) in [(false, &court.canlii_codes), (true, &court.canlii_codes_fr)] {
                for (at, code) in codes.iter().enumerate() { name(code, CanliiName::Code { french, at }); }
            }
        }
        for (position, reporter) in self.reporters.iter().enumerate() {
            // Variations are a HashMap: visit them in a fixed order.
            let mut variations: Vec<_> = reporter.variations.iter().collect();
            variations.sort();
            let surfaces = reporter
                .editions
                .iter()
                .map(|edition| (&edition.abbreviation, &edition.abbreviation))
                .chain(variations);
            for (surface, canonical) in surfaces {
                let reporters = index.reporter_by_surface.entry(fold(surface)).or_default();
                if !reporters.iter().any(|(at, _)| *at == position) {
                    reporters.push((position, canonical.clone()));
                }
            }
        }
        for found in index.reporter_by_surface.values_mut() {
            found.sort_by_key(|(at, _)| !self.reporters[*at].verified);
        }
        for (position, series) in self.series.iter().enumerate() {
            for surface in std::iter::once(&series.abbreviation).chain(&series.variations) {
                let entries = index.series_by_surface.entry(fold(surface)).or_default();
                if !entries.contains(&position) { entries.push(position); }
            }
        }
        for (position, journal) in self.journals.iter().enumerate() {
            for surface in std::iter::once(&journal.abbreviation).chain(&journal.variations) {
                let entries = index.journal_by_surface.entry(fold(surface)).or_default();
                if !entries.contains(&position) { entries.push(position); }
            }
        }
        for entries in index.journal_by_surface.values_mut() {
            entries.sort_by_key(|&at| !self.journals[at].verified);
        }
        self.index = index;
        self
    }

    pub fn court(&self, id: &str) -> Option<&Court> {
        self.index.court_by_id.get(id).map(|&at| &self.courts[at])
    }

    /// The court a neutral identifier or alias names (`SCC`, `CSC`, `ON CA`).
    /// A surface several courts share resolves to the first listed (the
    /// Canadian `fca` for `FCA`); see [`Registry::courts_by_surface`].
    pub fn court_by_surface(&self, surface: &str) -> Option<&Court> {
        self.courts_by_surface(surface).into_iter().next()
    }

    /// Every court a surface names, preferred first (`FCA` -> `fca`, `fca-au`).
    pub fn courts_by_surface(&self, surface: &str) -> Vec<&Court> {
        self.index
            .court_by_surface
            .get(&fold(surface))
            .map(|positions| positions.iter().map(|&at| &self.courts[at]).collect())
            .unwrap_or_default()
    }

    /// Exact court aliases precede the pinned source's citation-string prefix
    /// readings. Return every candidate so context can resolve a unique court.
    pub fn courts_by_parenthetical(&self, surface: &str) -> Vec<&Court> {
        let exact = self.courts_by_surface(surface);
        if !exact.is_empty() { return exact; }
        let normalized = parenthetical_fold(surface);
        if normalized.is_empty() { return Vec::new(); }
        if let Some(positions) = self.index.court_by_parenthetical.get(&normalized) {
            return positions.iter().map(|&at| &self.courts[at]).collect();
        }
        let by_prefix: Vec<&Court> = self.index.court_by_parenthetical.range(normalized.clone()..)
            .take_while(|(prefix, _)| prefix.starts_with(&normalized))
            .flat_map(|(_, positions)| positions.iter().map(|&at| &self.courts[at])).collect();
        if !by_prefix.is_empty() { return by_prefix; }
        self.courts_by_canlii_parenthetical(surface)
    }

    /// CanLII writes the court of a CanLII-number citation as its database id split at the
    /// jurisdiction: "(ON LTB)" is onltb, "(BC WCAT)" bcwcat, "(CA VRAB)" vrab, "(CA CITT)"
    /// citt-tcce. The surface read that way names the court whose CanLII database it is; where
    /// several courts share the database (the Social Security Tribunal's divisions share sst),
    /// the court named for it.
    pub fn courts_by_canlii_parenthetical(&self, surface: &str) -> Vec<&Court> {
        let tokens: Vec<String> = surface.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty())
            .map(|t| t.to_ascii_lowercase()).collect();
        let database = match tokens.as_slice() {
            [code] => code.clone(),
            [jurisdiction, code] if jurisdiction == "ca" => code.clone(),
            [jurisdiction, code] => format!("{jurisdiction}{code}"),
            _ => return Vec::new(),
        };
        let mut courts: Vec<&Court> = Vec::new();
        for (court, kind, name) in self.canlii_names(&database) {
            if matches!(kind, CanliiName::Database { .. } | CanliiName::DatabasePrefix { .. }) && name.eq_ignore_ascii_case(&database)
                && !courts.last().is_some_and(|last| std::ptr::eq(*last, court)) { courts.push(court); }
        }
        let named: Vec<&Court> = courts.iter().copied().filter(|court| court.id == database).collect();
        if courts.len() > 1 && !named.is_empty() { named } else { courts }
    }

    /// Each name CanLII gives a court that folds as `name` does ([`Index::canlii_names`]), with how it names it and the
    /// name as the registry writes it.
    fn canlii_names(&self, name: &str) -> impl Iterator<Item = (&Court, CanliiName, &str)> + '_ {
        self.index.canlii_names.get(&fold(name)).into_iter().flatten().map(|&(at, kind)| {
            let court = &self.courts[at];
            let route = |french: bool| if french { court.canlii_fr.as_ref() } else { court.canlii.as_ref() };
            let written = match kind {
                CanliiName::Database { french } => route(french).unwrap().database.as_str(),
                CanliiName::DatabasePrefix { french } => route(french).unwrap().database.split('-').next().unwrap(),
                CanliiName::Neutral(at) => court.neutral[at].as_str(),
                CanliiName::Code { french: false, at } => court.canlii_codes[at].as_str(),
                CanliiName::Code { french: true, at } => court.canlii_codes_fr[at].as_str(),
            };
            (court, kind, written)
        })
    }

    /// The CanLII route of the decisions whose ids use `code` as written (`SCC`, `CSC`, `SSTAD`, `FCT`): the first
    /// court with a route by whose database, single-word neutral code or CanLII-only code it is, that court's French
    /// route for a French neutral code (one listed second) or a French CanLII-only code.
    pub fn canlii_route(&self, code: &str) -> Option<&CanLiiRoute> {
        self.canlii_names(code).find_map(|(court, kind, name)| {
            let english = court.canlii.as_ref()?;
            let french = court.canlii_fr.as_ref();
            let route = match kind {
                CanliiName::Database { french: false } => english,
                CanliiName::Neutral(at) if !name.contains(char::is_whitespace) => if at % 2 == 1 { french.unwrap_or(english) } else { english },
                CanliiName::Code { french: false, .. } => english,
                CanliiName::Code { french: true, .. } => french.unwrap_or(english),
                _ => return None,
            };
            (name.to_ascii_uppercase() == code).then_some(route)
        })
    }

    /// The court whose CanLII-only decision-id codes include `code` (`SSTAD`, `CRTFP`), `preferred` where its own do,
    /// and whether the code is one of its French ones.
    pub fn canlii_code_court<'r>(&'r self, code: &str, preferred: Option<&'r Court>) -> Option<(&'r Court, bool)> {
        let codes = || self.canlii_names(code).filter_map(|(court, kind, _)| match kind {
            CanliiName::Code { french, .. } => Some((court, french)),
            _ => None,
        });
        let french_of = |court: &Court| codes().any(|(other, french)| french && std::ptr::eq(other, court));
        preferred.filter(|preferred| codes().any(|(court, _)| std::ptr::eq(court, *preferred)))
            .or_else(|| codes().next().map(|(court, _)| court))
            .map(|court| (court, french_of(court)))
    }

    /// The court whose CanLII route, in either language, is `database` (any case) at `jurisdiction`.
    pub fn canlii_database_court(&self, jurisdiction: &str, database: &str) -> Option<&Court> {
        self.canlii_names(database).find_map(|(court, kind, name)| match kind {
            CanliiName::Database { french } => {
                let route = if french { court.canlii_fr.as_ref() } else { court.canlii.as_ref() }?;
                (route.jurisdiction == jurisdiction && name.eq_ignore_ascii_case(database)).then_some(court)
            }
            _ => None,
        })
    }

    /// The reporter and canonical edition abbreviation a surface form names.
    /// Check [`Reporter::verified`] before treating the match as evidence of
    /// kind. A surface several reporters share resolves to the first verified
    /// one listed; see
    /// [`Registry::reporters_by_surface`].
    pub fn reporter_by_surface(&self, surface: &str) -> Option<(&Reporter, &str)> {
        self.reporters_by_surface(surface).into_iter().next()
    }

    /// Every reporter a surface names, verified entries first, then in listed
    /// order (`CLR` -> `clr`,
    /// `clr-au`; `OR` -> Ontario Reports, then reporters-db's Oregon Reports).
    pub fn reporters_by_surface(&self, surface: &str) -> Vec<(&Reporter, &str)> {
        self.index
            .reporter_by_surface
            .get(&fold(surface))
            .map(|found| {
                found
                    .iter()
                    .map(|(at, canonical)| (&self.reporters[*at], canonical.as_str()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The journal an abbreviation names (`McGill LJ`, `Harv. L. Rev.`). Check
    /// [`Journal::verified`] before treating the match as evidence of kind.
    pub fn journal_by_surface(&self, surface: &str) -> Option<&Journal> {
        self.journals_by_surface(surface).into_iter().next()
    }

    pub fn journals_by_surface(&self, surface: &str) -> Vec<&Journal> {
        self.index
            .journal_by_surface
            .get(&fold(surface))
            .map(|entries| entries.iter().map(|&at| &self.journals[at]).collect())
            .unwrap_or_default()
    }

    pub fn series_by_surface(&self, surface: &str) -> Option<&Series> {
        self.series_candidates(surface).into_iter().next()
    }

    pub fn series_candidates(&self, surface: &str) -> Vec<&Series> {
        self.index
            .series_by_surface
            .get(&fold(surface))
            .map(|entries| entries.iter().map(|&at| &self.series[at]).collect())
            .unwrap_or_default()
    }

    pub fn jurisdiction(&self, id: &str) -> Option<&Jurisdiction> {
        self.jurisdictions.iter().find(|jurisdiction| jurisdiction.id == id)
    }
}

/// The jurisdictions this crate was compiled for, comma-separated in a fixed order: legal-citations-data's and the
/// engine's must agree, or the registry holds others' courts and reporters.
pub fn jurisdictions() -> String {
    [
        ("canada", cfg!(feature = "canada")),
        ("uk", cfg!(feature = "uk")),
        ("us", cfg!(feature = "us")),
        ("australia", cfg!(feature = "australia")),
        ("new-zealand", cfg!(feature = "new-zealand")),
        ("ireland", cfg!(feature = "ireland")),
        ("hong-kong", cfg!(feature = "hong-kong")),
        ("singapore", cfg!(feature = "singapore")),
        ("south-africa", cfg!(feature = "south-africa")),
    ].iter().filter(|(_, on)| *on).map(|(name, _)| *name).collect::<Vec<_>>().join(",")
}

fn load() -> Registry {
    let held = std::str::from_utf8(legal_grammar::data("jurisdictions")).expect("jurisdiction names");
    assert_eq!(held, jurisdictions(), "legal-citations-data holds other jurisdictions than this engine reads: give it the engine's features");
    let compressed = legal_grammar::data("registry-index.json.gz");
    crate::embedded_json::<Registry>(compressed, "compiled citation index").indexed()
}

/// Original upstream records and authored extensions, loaded only for registry inspection.
fn source_blob() -> &'static serde_json::Value {
    static SOURCE: LazyLock<serde_json::Value> = LazyLock::new(|| {
        let compressed = legal_grammar::data("registry-source.json.gz");
        crate::embedded_json(compressed, "compiled source registry")
    });
    &SOURCE
}

pub fn source_registry() -> &'static serde_json::Value { &source_blob()["tables"] }

pub(crate) fn source_record(table: &str, id: &str) -> &'static serde_json::Value {
    let blob = source_blob();
    let position = &blob["positions"][table][id];
    &blob["tables"][table][position[0].as_str().expect("source key")]
        [position[1].as_u64().expect("source record") as usize]
}

/// The embedded registry. Its JSON is validated by this crate's tests, so the
/// load cannot fail at runtime for a published build.
pub fn registry() -> &'static Registry {
    static REGISTRY: LazyLock<Registry> = LazyLock::new(load);
    &REGISTRY
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    registry();
    crate::warm_statics!(NONWORD);
}
