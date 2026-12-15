//! Versioned identity keys for authorities.
//!
//! # Lookup key v3 (durable contract)
//!
//! A key identifies an *authority*, never a particular way of writing it: the
//! same decision, statute or regulation written in any supported variant
//! (English or French series, dotted or undotted abbreviations, reporter
//! variations known to the registry) yields the same key, and two different
//! authorities never share one. Pinpoints, parentheticals, styles of cause,
//! signals and history never enter a key. Databases are keyed on this string,
//! so its grammar below only ever changes together with [`KEY_VERSION`].
//!
//! ```text
//! key        = "3:" kind ":" component *( ":" component )
//! component  = 1*( a-z / 0-9 / "-" / "." )  |  "-"   ; "-" alone = absent
//! ```
//!
//! Component normalizers:
//!
//! * **fold** — NFKC, lowercase, keep only alphanumerics (`S.C.R.`, `S C R`
//!   and `SCR` → `scr`; `D.L.R. (4th)` → `dlr4th`). This is exactly
//!   [`legal_text::fold`], the registry's own surface-matching form.
//! * **ident** — NFKC, lowercase; every dash (`‐‑‒–—―−`) becomes `-`; a `.`
//!   between two digits is kept; alphanumerics are kept; every other run of
//!   characters becomes a single `-`; leading and trailing `-` are removed
//!   (`C-46` → `c-46`, `S-22.6` → `s-22.6`, `1 (2nd Supp)` → `1-2nd-supp`).
//! * **num** — ident, then leading zeros are stripped from an all-digit value
//!   (`005` → `5`, `0` stays `0`).
//! * **year** — the value's digits; a two-digit regulation year is expanded
//!   with a fixed pivot (`00`–`49` → `20xx`, `50`–`99` → `19xx`).
//!
//! Registry ids (court, series) are used verbatim; they are stable by the
//! registry's own contract. When the registry does not know a court, reporter
//! or series, the written surface is folded instead.
//!
//! Kinds, decided by [`Citation::format`] (and [`Authority::Journal`]):
//!
//! | kind | shape | example |
//! |---|---|---|
//! | `neutral` | `3:neutral:{year}:{court}:{num}` | `2015 SCC 5`, `2015 CSC 5` → `3:neutral:2015:scc:5` |
//! | `reporter` | `3:reporter:{reporter-id}:{rep}:{num volume}:{num page}` | `26 DLR (4th) 200` → `3:reporter:dlr:dlr4th:26:200`; `410 U.S. 113` → `3:reporter:us:us:410:113` |
//! | `reporter` (year as volume) | `3:reporter:{reporter-id}:{rep}:{year}[:{num volume}]:{num page}` | `[2015] 1 SCR 331`, `[2015] 1 R.C.S. 331` → `3:reporter:scr:scr:2015:1:331`; `[1932] AC 562` → `3:reporter:ac:ac:1932:562` |
//! | `canlii` | `3:canlii:{year}:{num}` | `2004 CanLII 12345 (ON CA)` → `3:canlii:2004:12345` |
//! | `database` | `3:database:{db}:{year}:{num}` | `2019 CarswellOnt 123` → `3:database:carswellont:2019:123`; `[2019] OJ No 45` → `3:database:oj:2019:45`; `EYB 2008-151766` → `3:database:eyb:2008:151766` |
//! | `docket` | `3:docket:{court}:{ident docket}` | needs a registry court |
//! | `statute` | `3:statute:{jur}:{series}:{ident year}:{ident chapter}` | `RSC 1985, c C-46`, `LRC 1985, ch C-46` → `3:statute:ca:rsc:1985:c-46` |
//! | `regulation` | `3:regulation:{jur}:{series}:{year}:{ident number}` | `SOR/2002-227` → `3:regulation:ca:sor:2002:227`; `O Reg 191/11` → `3:regulation:ca-on:oreg:2011:191`; `CRC, c 870` → `3:regulation:ca:crc:-:870` |
//! | `code` | `3:code:{series}:{ident title}:{ident section}` | `42 U.S.C. § 1983` → `3:code:usc:42:1983` |
//! | `journal` | `3:journal:{journal}:{num volume}:{num page}` | `(2010) 55:3 McGill LJ 1` → `3:journal:mcgilllj:55:1` |
//!
//! Details:
//!
//! * `{court}` is the registry court id of [`Citation::court`], else of the
//!   neutral identifier ([`Fields::series`]) looked up in the registry, else
//!   the fold of that identifier.
//! * `{rep}` and `{db}` are the fold of the registry's canonical edition
//!   abbreviation for [`Fields::reporter_canonical`] or [`Fields::reporter`],
//!   else the fold of the written abbreviation. `{journal}` is the fold of the
//!   registry journal's abbreviation, else as `{rep}`. A
//!   database abbreviation drops a trailing `No` (`OJ No` → `oj`).
//! * Reporter keys include the selected registry id and edition so identical
//!   abbreviations from different jurisdictions never share an identity.
//! * The year is part of a reporter key when its edition's numbering regime
//!   marks `year_volume`, falling back to the reporter's default; an ambiguous
//!   or missing year across numbering regimes produces no key. For a reporter
//!   the registry does not know, the year is used when
//!   the citation opens with a bracketed year (`[1999] 2 XYZ 5`). A
//!   continuously numbered reporter requires its volume.
//! * A journal volume drops its issue (`55:3` and `55(3)` → `55`); a journal
//!   without a volume uses the year in its place.
//! * `{series}` is the registry series id for [`Fields::series`], else its
//!   fold, else `-` (titled acts cited by year and chapter only). `{jur}` is
//!   the registry series jurisdiction, else [`Citation::jurisdiction`], else
//!   `-`. A statute chapter drops a leading `c`/`ch`/`chap` label.
//! * A regulation number comes from [`Fields::regulation`] (else
//!   [`Fields::number`]), which may carry its year (`191/11`, `2002-227`). A
//!   chapter-numbered regulation (`CRC, c 870`; `RLRQ, c C-12, r 1`) is keyed
//!   by chapter (`870`; `c-12-r-1`) and its year component is always `-`,
//!   because consolidations are identified by chapter alone.
//! * A code section drops subdivisions (`1983(a)` → `1983`); a missing title is `-`.
//!   Additional captured identity fields (chapter, subject, act, issue, etc.)
//!   follow as named components. These are source groups, not trailing metadata.
//!   Resources identified by other fields use `-` for the absent section.
//! * No key: non-[`Form::Full`] citations, books, webpages, bills, debates,
//!   papers, citations without a [`Format`], and any citation missing a
//!   required component, or unresolved registry interpretations. Keys are never
//!   guessed from free text.

use crate::model::{Authority, Citation, Form, Format};
use crate::text::four_digit_year as year;
use legal_text::fold;
use crate::registry::{self, Journal, Registry, Reporter, Series};
use std::fmt;
use unicode_normalization::UnicodeNormalization;
use std::sync::LazyLock;

static CODE_SECTION: LazyLock<legal_grammar::CompiledEcmascriptGrammar> = LazyLock::new(|| {
    legal_grammar::compile_ecmascript_table_entry("cite.us.code.section").expect("code section grammar")
});

pub const KEY_VERSION: &str = "4";

/// A citation's identity, set once: its alias target (an observed parallel's), and its key, the alias target's where
/// `alias_keys` and there is one, else its structural key.
pub(crate) fn identify(citation: &mut Citation, alias_keys: bool) {
    let structural = key_in(citation, registry::registry());
    citation.alias = crate::aliases::resolve(citation, structural.as_deref());
    citation.key = citation.alias.as_ref().filter(|_| alias_keys).map(|target| target.key.clone()).or(structural);
}

/// A citation's identity whatever `alias_keys` chose: its alias target's key, else its own.
pub(crate) fn identity(citation: &Citation) -> Option<&str> {
    citation.alias.as_ref().map(|target| target.key.as_str()).or(citation.key.as_deref())
}

/// Write `"4:kind:a:b..."` straight into a single buffer without intermediate `Vec<String>`/`join` allocs.
fn finish_key(parts: &[&str]) -> String {
    let cap = KEY_VERSION.len() + parts.iter().map(|p| 1 + p.len()).sum::<usize>();
    let mut out = String::with_capacity(cap);
    out.push_str(KEY_VERSION);
    for part in parts {
        out.push(':');
        out.push_str(part);
    }
    out
}

/// The structural v3 key against `registry`, before evidence-backed parallels.
pub fn key_in(citation: &Citation, registry: &Registry) -> Option<String> {
    if citation.form != Form::Full {
        return None;
    }
    if in_doubt(citation) {
        return None;
    }
    // The Constitution Acts and the Charter are known by their names, whatever chapter is written.
    if citation.authority.is_legislation() {
        let title = citation.style.as_ref().map(|style| style.text.as_str())
            .or(citation.fields.instrument_title.as_deref()).unwrap_or(&citation.span.text);
        if let Some(key) = named_constitution(title) {
            return Some(finish_key(&[key]));
        }
    }
    match citation.format? {
        Format::Neutral => neutral(citation, registry),
        Format::Reporter | Format::Publication if citation.authority == Authority::Journal => journal(citation, registry),
        Format::Reporter => reporter(citation, registry),
        Format::CanLii => {
            let y = year(citation.fields.year.as_deref()?)?;
            let n = num(citation.fields.number.as_deref().or(citation.fields.page.as_deref())?)?;
            Some(finish_key(&["canlii", &y, &n]))
        }
        Format::Database => database(citation, registry),
        Format::Docket => docket(citation, registry),
        Format::StatuteVolume => statute(citation, registry),
        Format::RegulationSeries => regulation(citation, registry),
        Format::Code => code(citation, registry),
        Format::Publication | Format::Url => None,
    }
}

/// Why [`key_for_text`] could not produce a key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyError {
    /// No full citation was found.
    NoCitation,
    /// More than one full citation was found (a parallel pair counts as two).
    Multiple(usize),
    /// One citation was found but it has no stable identity (a book, a URL).
    NoIdentity,
}

impl KeyError {
    /// The reason a response names (`no_citation`, `multiple_citations`, `no_identity`).
    pub fn reason(&self) -> &'static str {
        match self { Self::NoCitation => "no_citation", Self::Multiple(_) => "multiple_citations", Self::NoIdentity => "no_identity" }
    }
}

impl fmt::Display for KeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCitation => formatter.write_str("no citation was found"),
            Self::Multiple(count) => write!(
                formatter,
                "citation must identify one citation form; {count} citations were found"
            ),
            Self::NoIdentity => formatter.write_str("the citation has no stable identity"),
        }
    }
}

impl std::error::Error for KeyError {}

/// The key of the single full citation in `text`. Replaces
/// `caselaw_citation_lookup_key`, which fell back to normalizing arbitrary text.
///
/// ```
/// # use legal_citations_data as _;
/// assert_eq!(
///     legal_citations::key::key_for_text("R v Jordan, 2016 SCC 27").as_deref(),
///     Ok("4:neutral:2016:scc:27"),
/// );
/// ```
pub fn key_for_text(text: &str) -> Result<String, KeyError> {
    let options = crate::Options {
        resolve: false,
        parallel: false,
        notes: None,
        ..Default::default()
    };
    text_key(&crate::extract(text, &options), text)
}

/// The key of the single full citation of those extracted from `text`, or of the Charter where `text` names it by its
/// short name alone, with a pinpoint ("Charter, s 8", "s 7 of the Charter").
pub(crate) fn text_key(citations: &[Citation], text: &str) -> Result<String, KeyError> {
    match single_key(citations) {
        Err(KeyError::NoCitation) if charter_short_name(text) => Ok(format!("{KEY_VERSION}:{CHARTER_KEY}")),
        result => result,
    }
}

pub(crate) const CHARTER_KEY: &str = "statute:ca:-:1982:11";
pub(crate) const CONSTITUTION_1867_KEY: &str = "statute:-:-:30-31-vict:3";

/// The key of a constitutional instrument named by its title, English or French: the Charter and the
/// Constitution Act, 1982 are chapter 11 of the Canada Act 1982; the Constitution Act, 1867 (the British
/// North America Act, 1867) is 30 & 31 Vict, c 3.
fn named_constitution(title: &str) -> Option<&'static str> {
    let folded = title.nfkc().collect::<String>().to_lowercase().replace('’', "'");
    let words = folded.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|word| !word.is_empty()).collect::<Vec<_>>();
    let words = match words.as_slice() {
        ["the" | "la" | "le", rest @ ..] => rest,
        all => all,
    };
    // A parenthetical jurisdiction after the title ("Constitution Act, 1867 (UK)") is no part of it.
    let words = words.strip_suffix(&["uk"][..]).unwrap_or(words);
    match words {
        ["canadian", "charter", "of" | "af", "rights", "and", "freedoms"]
        | ["charte", "canadienne", "des", "droits", "et", "libertés" | "libertes"]
        | ["constitution", "act", "1982"] | ["loi", "constitutionnelle", "de", "1982"] => Some(CHARTER_KEY),
        ["constitution", "act", "1867"] | ["british", "north", "america", "act", "1867"]
        | ["loi", "constitutionnelle", "de", "1867"]
        | ["acte", "de", "l'amérique" | "l'amerique", "du", "nord", "britannique", "1867"] => Some(CONSTITUTION_1867_KEY),
        _ => None,
    }
}

/// Whether `text` is the Charter's short name and a pinpoint, and nothing else.
fn charter_short_name(text: &str) -> bool {
    let words = text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect::<Vec<_>>();
    words.iter().any(|word| matches!(*word, "Charter" | "Charte")) && words.iter().all(|word| matches!(*word,
        "Charter" | "Charte" | "s" | "ss" | "art" | "arts" | "section" | "sections" | "article" | "articles"
        | "of" | "the" | "la" | "de" | "and" | "et" | "to" | "à")
        || word.chars().next().is_some_and(|c| c.is_ascii_digit()) && word.len() <= 6)
}

pub(crate) fn single_key(citations: &[Citation]) -> Result<String, KeyError> {
    let full = citations
        .iter()
        .filter(|citation| citation.form == Form::Full)
        .collect::<Vec<_>>();
    match full.as_slice() {
        [] => Err(KeyError::NoCitation),
        [only] => only.key.clone().ok_or(KeyError::NoIdentity),
        many => Err(KeyError::Multiple(many.len())),
    }
}

// ---------------------------------------------------------------------------
// Kinds

fn neutral(citation: &Citation, registry: &Registry) -> Option<String> {
    let fields = &citation.fields;
    let court = court_id(citation, registry)?;
    let court = match court.as_str() {
        "ccj" => {
            let has = |target: &str| {
                citation
                    .parentheticals
                    .iter()
                    .map(|p| p.content.as_str())
                    .chain(fields.court_text.as_deref())
                    .any(|s| {
                        s.split(|c: char| !c.is_ascii_alphanumeric())
                            .any(|w| w.eq_ignore_ascii_case(target))
                    })
            };
            match (has("aj"), has("oj")) {
                (true, false) => "ccj-aj".to_owned(),
                (false, true) => "ccj-oj".to_owned(),
                _ => return None,
            }
        }
        _ => court,
    };
    let y = year(fields.year.as_deref()?)?;
    let n = num(fields.number.as_deref().or(fields.page.as_deref())?)?;
    Some(finish_key(&["neutral", &y, &court, &n]))
}

/// The citation's registry court: its own, else the one its neutral identifier names.
fn registry_court(citation: &Citation, registry: &Registry) -> Option<String> {
    citation.court.as_ref().filter(|court| !court.id.is_empty()).map(|court| court.id.clone())
        .or_else(|| registry.court_by_surface(citation.fields.series.as_deref()?).map(|court| court.id().to_owned()))
}

fn court_id(citation: &Citation, registry: &Registry) -> Option<String> {
    registry_court(citation, registry).or_else(|| nonempty(fold(citation.fields.series.as_deref()?)))
}

/// The reporter id/edition component and whether its numbering uses the year
/// (`None` when the registry does not know the reporter).
pub(crate) fn reporter_component(
    citation: &Citation,
    registry: &Registry,
) -> Option<(String, Option<bool>)> {
    let fields = &citation.fields;
    let surfaces = [fields.reporter_canonical.as_deref(), fields.reporter.as_deref()];
    if citation.authority == Authority::Journal {
        if let Some(journal) = surfaces
            .iter()
            .flatten()
            .find_map(|surface| selected_journal(citation, registry, surface))
        {
            return Some((nonempty(fold(journal.abbreviation()))?, None));
        }
    }
    let known = selected_reporter(citation, registry);
    match known {
        Some((reporter, canonical)) => {
            let edition = reporter.editions().iter().find(|edition| edition.abbreviation() == canonical)?;
            let year = fields.year.as_deref().and_then(|year| year.parse::<u16>().ok());
            let (year_volume, canonical) = if edition.numbering().is_empty() {
                (reporter.year_volume(), canonical)
            } else {
                let policies: Vec<_> = edition.numbering().iter().filter(|period| {
                    year.is_none_or(|year| period.start().is_none_or(|start| year >= start)
                        && period.end().is_none_or(|end| year <= end))
                }).map(|period| (period.year_volume(), period.edition().unwrap_or(canonical))).collect();
                let first = *policies.first()?;
                if policies.iter().any(|policy| *policy != first) { return None; }
                first
            };
            Some((format!("{}:{}", reporter.id(), nonempty(fold(canonical))?), Some(year_volume)))
        }
        None => {
            if fields.reporter_id.is_some() { return None; }
            let written = fields.reporter_canonical.as_deref().or(fields.reporter.as_deref())?;
            if registry.has_reporter_surface(written) { return None; }
            if citation.authority == Authority::Journal {
                return Some((nonempty(fold(written))?, None));
            }
            Some((format!("unknown:{}", nonempty(fold(written))?), None))
        }
    }
}

fn air_court(fields: &crate::model::Fields, span: &str) -> Option<String> {
    let raw = fields.court_text.clone().or_else(|| {
        let tokens: Vec<&str> = span.split_whitespace().collect();
        if tokens.len() >= 4
            && fold(tokens[0]) == "air"
            && tokens[1].len() == 4
            && tokens[1].bytes().all(|b| b.is_ascii_digit())
        {
            let mut middle = &tokens[2..tokens.len() - 1];
            if middle.len() >= 2
                && middle
                    .last()
                    .is_some_and(|w| matches!(w.to_ascii_lowercase().as_str(), "page" | "p." | "p"))
            {
                middle = &middle[..middle.len() - 1];
            }
            (!middle.is_empty()).then(|| middle.join(" "))
        } else {
            None
        }
    })?;
    let folded = fold(&raw);
    if folded == "supremecourt" {
        return Some("sc".to_owned());
    }
    nonempty(folded)
}

fn nwlr_part(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        if bytes[i] == b'(' && bytes[i + 1].eq_ignore_ascii_case(&b'p') {
            let mut j = if bytes[i + 2].eq_ignore_ascii_case(&b't') {
                i + 3
            } else if bytes.get(i + 2..i + 5).is_some_and(|w| w.eq_ignore_ascii_case(b"art")) {
                i + 5
            } else {
                i += 1;
                continue;
            };
            if bytes.get(j) == Some(&b'.') {
                j += 1;
            }
            while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
                j += 1;
            }
            let start = j;
            while bytes.get(j).is_some_and(u8::is_ascii_digit) {
                j += 1;
            }
            if j > start && bytes.get(j) == Some(&b')') {
                return Some(&text[start..j]);
            }
        }
        i += 1;
    }
    None
}

fn reporter(citation: &Citation, registry: &Registry) -> Option<String> {
    let fields = &citation.fields;
    let (component, year_volume) = reporter_component(citation, registry)?;
    // A page in Roman numerals is a volume's front matter ("[1987] 1 S.C.R. ix"), no decision's report.
    let page = num(fields.page.as_deref()?).filter(|page| !page.chars().all(|c| matches!(c, 'i' | 'v' | 'x' | 'l' | 'c' | 'd' | 'm')))?;
    if component.starts_with("air-in:") {
        let y = year(fields.year.as_deref()?)?;
        let court = air_court(fields, &citation.span.text)?;
        return Some(finish_key(&["reporter", &component, &y, &court, &page]));
    }
    if component.starts_with("nwlr-ng:") {
        let part = nwlr_part(&citation.span.text)?;
        let pt = format!("pt-{part}");
        return Some(finish_key(&["reporter", &component, &pt, &page]));
    }
    let volume = fields.volume.as_deref().and_then(num);
    let bracketed = citation.span.text.trim_start().starts_with('[');
    let with_year = year_volume.unwrap_or(bracketed);
    if with_year {
        let y = year(fields.year.as_deref()?)?;
        if let Some(v) = volume.as_deref() {
            Some(finish_key(&["reporter", &component, &y, v, &page]))
        } else {
            Some(finish_key(&["reporter", &component, &y, &page]))
        }
    } else {
        let v = volume?;
        Some(finish_key(&["reporter", &component, &v, &page]))
    }
}

fn journal(citation: &Citation, registry: &Registry) -> Option<String> {
    let fields = &citation.fields;
    let (component, _) = reporter_component(citation, registry)?;
    // In "2010 CML Rev. 47, pp. 1658-1660" the first number is
    // the year and the second the journal volume. No article start page
    // is supplied. That pair can name many unrelated articles.
    if fields.volume.as_deref().and_then(|s| s.parse::<u16>().ok()).is_some_and(|n| (1600..=2099).contains(&n))
        && fields.pin_cite.as_ref().is_some_and(|pin| pin.text.starts_with("p.") || pin.text.starts_with("pp.")) {
        return None;
    }
    let page = num(fields.page.as_deref()?)?;
    let volume = fields
        .volume
        .as_deref()
        .map(|volume| volume.split([':', '(']).next().unwrap_or(volume))
        .and_then(num);
    let volume = match volume {
        Some(volume) => volume,
        None => year(fields.year.as_deref()?)?,
    };
    Some(finish_key(&["journal", &component, &volume, &page]))
}

fn database(citation: &Citation, registry: &Registry) -> Option<String> {
    let fields = &citation.fields;
    let surface = fields
        .reporter_canonical
        .as_deref()
        .or(fields.reporter.as_deref())
        .or(fields.series.as_deref())?;
    let canonical = registry.reporter_by_surface(surface).map_or(surface, |(_, canonical)| canonical);
    let trimmed = canonical.trim().trim_end_matches('.');
    let trimmed = trimmed.len().checked_sub(3).filter(|&at| trimmed.get(at..).is_some_and(|tail| tail.eq_ignore_ascii_case(" no")))
        .map_or(trimmed, |at| &trimmed[..at]);
    // Source reporter grammars capture a database's citation year as
    // its volume. A parenthetical decision date is separate metadata.
    let y = year(fields.volume.as_deref().or(fields.year.as_deref())?)?;
    // A SOQUIJ number begins with its year ("EYB 2008-151766"): the number is what follows it.
    let number = fields.number.as_deref().or(fields.page.as_deref())?;
    let number = number
        .strip_prefix(y.as_str())
        .and_then(|rest| rest.strip_prefix('-'))
        .unwrap_or(number);
    let folded = nonempty(fold(trimmed))?;
    let n = num(number)?;
    Some(finish_key(&["database", &folded, &y, &n]))
}

fn docket(citation: &Citation, registry: &Registry) -> Option<String> {
    // A dated unreported decision is not the file itself: several decisions
    // can share a docket. Keep a document-local identity until its decision
    // identity can be represented without conflating those decisions.
    if citation.reasons.iter().any(|reason| reason == "unreported_grammar") { return None; }
    let fields = &citation.fields;
    let court = registry_court(citation, registry)?;
    let docket = fields.docket.as_deref().or(fields.number.as_deref())?;
    let d = nonempty(ident(docket))?;
    Some(finish_key(&["docket", &court, &d]))
}

fn series_parts(citation: &Citation, registry: &Registry) -> (String, String) {
    let written = citation.fields.series.as_deref();
    let known = written.and_then(|series| selected_series(citation, registry, series));
    let series = match (known, written) {
        (Some(series), _) => series.id().to_owned(),
        (None, Some(written)) => nonempty(fold(written)).unwrap_or_else(|| "-".into()),
        (None, None) => "-".into(),
    };
    let jurisdiction = known
        .map(|series| series.jurisdiction().to_owned())
        .or_else(|| citation.jurisdiction.clone())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "-".into());
    (jurisdiction, series)
}

/// A chapter without its label (`c C-46`, `ch. 5`, `chapitre 3`): the corpus's `url.chapter-label`.
pub(crate) fn chapter_number(chapter: &str) -> &str {
    static LABEL: LazyLock<regex::Regex> = LazyLock::new(|| legal_grammar::compile_rust_table_entry("url.chapter-label").unwrap());
    let chapter = chapter.trim();
    LABEL.find(chapter).map_or(chapter, |label| chapter[label.end()..].trim()).trim()
}

fn statute(citation: &Citation, registry: &Registry) -> Option<String> {
    let fields = &citation.fields;
    let chapter = nonempty(ident(chapter_number(fields.chapter.as_deref()?)))?;
    let (jurisdiction, series) = series_parts(citation, registry);
    let year = fields
        .year
        .as_deref()
        .or(fields.regnal.as_deref())
        .and_then(|value| nonempty(ident(value)))
        .unwrap_or_else(|| "-".into());
    Some(finish_key(&["statute", &jurisdiction, &series, &year, &chapter]))
}

fn regulation(citation: &Citation, registry: &Registry) -> Option<String> {
    let fields = &citation.fields;
    let (jurisdiction, series) = series_parts(citation, registry);
    let written = fields.regulation.as_deref().or(fields.number.as_deref());
    let (year_part, number) = if let Some(chapter) = fields.chapter.as_deref() {
        let mut number = nonempty(ident(chapter_number(chapter)))?;
        if let Some(regulation) = written {
            let regulation = regulation
                .trim()
                .trim_start_matches(['r', 'R'])
                .trim_start_matches(['.', ' ']);
            number = format!("{number}-r-{}", nonempty(ident(regulation))?);
        }
        ("-".to_owned(), number)
    } else {
        let written = written?.trim();
        let written = written
            .strip_prefix("Reg")
            .or_else(|| written.strip_prefix("reg"))
            .map_or(written, |rest| rest.trim_start_matches(['.', ' ']));
        let (embedded_year, number) = split_regulation_number(written);
        let year = embedded_year
            .or(fields.year.as_deref())
            .and_then(regulation_year)
            .unwrap_or_else(|| "-".into());
        (year, num(number)?)
    };
    Some(finish_key(&["regulation", &jurisdiction, &series, &year_part, &number]))
}

fn digit_pair<'a>(left: &'a str, right: &'a str) -> Option<(&'a str, &'a str)> {
    let digits = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit());
    let (left, right) = (left.trim(), right.trim());
    (digits(left) && digits(right)).then_some((left, right))
}

/// `191/11` → (`11`, `191`); `2002-227` → (`2002`, `227`); `227` → (None, `227`).
fn split_regulation_number(value: &str) -> (Option<&str>, &str) {
    if let Some((number, year)) = value
        .split_once('/')
        .and_then(|(l, r)| digit_pair(l, r))
        .filter(|(_, year)| matches!(year.len(), 2 | 4))
    {
        return (Some(year), number);
    }
    for dash in ['-', '\u{2013}', '\u{2010}', '\u{2011}'] {
        if let Some((year, number)) = value
            .split_once(dash)
            .and_then(|(l, r)| digit_pair(l, r))
            .filter(|(year, _)| matches!(year.len(), 2 | 4))
        {
            return (Some(year), number);
        }
    }
    (None, value)
}

fn regulation_year(value: &str) -> Option<String> {
    let digits = value.chars().filter(char::is_ascii_digit).collect::<String>();
    match digits.len() {
        4 => Some(digits),
        2 => {
            let two: u32 = digits.parse().ok()?;
            Some(format!("{}{digits}", if two < 50 { "20" } else { "19" }))
        }
        _ => None,
    }
}

fn code(citation: &Citation, registry: &Registry) -> Option<String> {
    let fields = &citation.fields;
    let surface = fields.series.as_deref().or(fields.reporter.as_deref())?;
    let series = match selected_series(citation, registry, surface) {
        Some(series) => series.id().to_owned(),
        None => nonempty(fold(surface))?,
    };
    let section = fields
        .section
        .as_deref()
        .or(fields.page.as_deref())
        .or_else(|| citation.pinpoints.first().map(|pinpoint| pinpoint.first.as_str()));
    let section = {
        let section = section?;
        let trimmed = section.trim().trim_start_matches(['§', ' ', '\u{a0}']);
        let sb = trimmed.as_bytes();
        if sb.first().is_some_and(u8::is_ascii_digit)
            && sb.iter().all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-' | b'_'))
        {
            nonempty(ident(trimmed))?
        } else {
            let captures = CODE_SECTION.captures(trimmed)?;
            nonempty(ident(captures.name("section")?.as_str()))?
        }
    };
    let title = fields
        .volume
        .as_deref()
        .and_then(|value| nonempty(ident(value)))
        .unwrap_or_else(|| "-".into());
    (title != "-" || section != "-").then(|| finish_key(&["code", &series, &title, &section]))
}

// ---------------------------------------------------------------------------
// Normalizers

fn nonempty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

/// See the module documentation (`ident`).
pub fn ident(value: &str) -> String {
    if value.is_ascii() {
        let bytes = value.as_bytes();
        let mut output = String::with_capacity(bytes.len());
        let mut pending_separator = false;
        for (position, &b) in bytes.iter().enumerate() {
            let keep_dot = b == b'.'
                && position > 0
                && bytes[position - 1].is_ascii_digit()
                && bytes.get(position + 1).is_some_and(u8::is_ascii_digit);
            if b.is_ascii_alphanumeric() || keep_dot {
                if pending_separator && !output.is_empty() {
                    output.push('-');
                }
                pending_separator = false;
                output.push(b.to_ascii_lowercase() as char);
            } else {
                pending_separator = true;
            }
        }
        return output;
    }
    let characters = value.nfkc().flat_map(char::to_lowercase).collect::<Vec<_>>();
    let mut output = String::with_capacity(characters.len());
    let mut pending_separator = false;
    for (position, &character) in characters.iter().enumerate() {
        let keep_dot = character == '.'
            && position > 0
            && characters[position - 1].is_ascii_digit()
            && characters.get(position + 1).is_some_and(char::is_ascii_digit);
        if character.is_alphanumeric() || keep_dot {
            if pending_separator && !output.is_empty() {
                output.push('-');
            }
            pending_separator = false;
            output.push(character);
        } else {
            // Dashes, spaces, parentheses and other punctuation all separate.
            pending_separator = true;
        }
    }
    output
}

fn num(value: &str) -> Option<String> {
    // A blank page (`___`) folds to nothing and is not an identity.
    let value = ident(value);
    if value.is_empty() {
        return None;
    }
    if value.chars().all(|character| character.is_ascii_digit()) {
        return Some(crate::text::plain_number(&value).into());
    }
    Some(value)
}

// ---------------------------------------------------------------------------
// Registry access that works on the embedded (indexed) registry and on a
// registry assembled by hand (tests, callers with their own tables).

/// Reuse classification's selected identity in keys, ranking and URLs. Never
/// perform a new first-match lookup that changes a jurisdictional choice.
pub(crate) fn selected_reporter(citation: &Citation, registry: &Registry) -> Option<(Reporter, &'static str)> {
    let fields = &citation.fields;
    if let Some(id) = &fields.reporter_id {
        let reporter = registry.reporter(id)?;
        let canonical = fields.reporter_canonical.as_deref()?;
        let edition = reporter.editions().iter().find(|edition| edition.abbreviation() == canonical)?;
        return Some((reporter, edition.abbreviation()));
    }
    if citation.interpretations.iter().any(|reading| reading.kind == "reporter") { return None; }
    let surface = fields.reporter_canonical.as_deref().or(fields.reporter.as_deref())?;
    {
        let candidates = registry.reporters_by_surface(surface);
        let compatible: Vec<_> = candidates.into_iter().filter(|(reporter, _)| {
            citation.jurisdiction.as_deref().is_none_or(|jurisdiction| reporter.jurisdiction().is_some_and(|candidate| {
                jurisdiction == candidate || jurisdiction.strip_prefix(candidate).is_some_and(|rest| rest.starts_with('-'))
            }))
        }).collect();
        if let [only] = compatible.as_slice() { Some(*only) } else { None }
    }
}

/// Whether a part of the citation's identity is in doubt ([`Citation::is_ambiguous`]): its court only for a neutral
/// citation or a docket, not for a report or law whose parenthetical names several courts ("477 P. 2d 62 (Okl.)").
fn in_doubt(citation: &Citation) -> bool {
    let court_keyed = matches!(citation.format, Some(Format::Neutral | Format::Docket));
    citation.interpretations.iter().any(|reading| (court_keyed || reading.kind != "court")
        && !citation.interpretations.iter().any(|candidate| candidate.kind == reading.kind && candidate.selected))
}

/// The registry row of `kind` classification selected for the citation, else the one `surface` names; none in doubt.
fn selected<T: Copy>(
    citation: &Citation,
    kind: &str,
    mut rows: impl Iterator<Item = T>,
    id: fn(T) -> &'static str,
    by_surface: Option<T>,
) -> Option<T> {
    if in_doubt(citation) { return None; }
    match citation.interpretations.iter().find(|entry| entry.kind == kind && entry.selected) {
        Some(chosen) => rows.find(|row| id(*row) == chosen.id),
        None => by_surface,
    }
}

pub(crate) fn selected_journal(citation: &Citation, registry: &Registry, surface: &str) -> Option<Journal> {
    selected(citation, "journal", registry.journals().iter(), Journal::id, registry.journal_by_surface(surface))
}

pub(crate) fn selected_series(citation: &Citation, registry: &Registry, surface: &str) -> Option<Series> {
    selected(citation, "series", registry.series().iter(), Series::id, registry.series_by_surface(surface))
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    crate::warm_statics!(
        CODE_SECTION
    );
}

// ---------------------------------------------------------------------------
// Post-key identity normalization (titled chapters & OCR twin deduplication)
// ---------------------------------------------------------------------------

/// A statute cited by its title and its revision's year without a chapter ("Companies' Creditors
/// Arrangement Act, R.S.C. 1985;") is the chapter the same document cites under that title, series
/// and year, when exactly one chapter is cited so: it takes that citation's chapter and key, and
/// says so in its reasons ("titled_chapter").
pub(crate) fn titled_chapters(citations: &mut [Citation]) {
    let series = |citation: &Citation| citation.fields.series.as_deref().map(legal_text::fold);
    let title = |citation: &Citation| citation.style.as_ref().map(|style| legal_text::fold(&style.text)).filter(|title| !title.is_empty());
    let legislation = |citation: &Citation| citation.form == Form::Full && citation.authority.is_legislation();
    if !citations.iter().any(|citation| legislation(citation) && citation.fields.chapter.is_none()
        && citation.fields.year.is_some() && citation.style.is_some()) { return; }
    let mut chapters = std::collections::HashMap::new();
    for citation in citations.iter().filter(|citation| legislation(citation) && citation.fields.year.is_some()) {
        let (Some(chapter), Some(key), Some(title)) = (&citation.fields.chapter, &citation.key, title(citation)) else { continue };
        let identity = (title, series(citation), citation.fields.year.clone());
        let value = (chapter.clone(), key.clone());
        chapters.entry(identity).and_modify(|known: &mut Option<(String, String)>| {
            if known.as_ref().is_some_and(|known| *known != value) { *known = None; }
        }).or_insert(Some(value));
    }
    for citation in citations.iter_mut() {
        if !legislation(citation) || citation.fields.chapter.is_some() || citation.fields.year.is_none() { continue; }
        let Some(own_title) = title(citation) else { continue };
        let identity = (own_title, series(citation), citation.fields.year.clone());
        if let Some(Some((chapter, key))) = chapters.get(&identity) {
            citation.fields.chapter = Some(chapter.clone());
            citation.key = Some(key.clone());
            citation.reasons.push("titled_chapter".to_owned());
        }
    }
}

/// A statute's chapter read with a recognizer's confusion ("R.S.C. 1985, c. G-36" for "c C-36":
/// G for C, O or Q for 0, l or I for 1, S for 5, B for 8) is the chapter the document cites more
/// often in the same year and jurisdiction whose letters and digits it confuses with, or, cited as
/// often, the one cited with its Act's title. It takes that citation's chapter and key, and says so
/// in its reasons ("ocr_twin"). Chapters cited alike are left as written.
pub(crate) fn ocr_twins(citations: &mut [Citation]) {
    if citations
        .iter()
        .filter(|c| c.form == Form::Full && c.authority.is_legislation() && c.key.is_some() && c.fields.chapter.is_some())
        .take(2)
        .count()
        < 2
    {
        return;
    }
    let confused = |chapter: &str| chapter.chars().map(|character| match character {
        'G' => 'C', 'O' | 'o' | 'Q' => '0', 'l' | 'I' => '1', 'S' => '5', 'B' => '8',
        other => other.to_ascii_uppercase() }).collect::<String>();
    let mut groups = std::collections::HashMap::<(Option<String>, Option<String>, String), Vec<usize>>::new();
    for (at, citation) in citations.iter().enumerate() {
        let Some(chapter) = citation.fields.chapter.as_deref() else { continue };
        if citation.form != Form::Full || !citation.authority.is_legislation() || citation.key.is_none() { continue; }
        groups.entry((citation.jurisdiction.clone(), citation.fields.year.clone(), confused(chapter))).or_default().push(at);
    }
    for members in groups.into_values() {
        let mut counts = std::collections::HashMap::<&str, usize>::new();
        for &at in &members { *counts.entry(citations[at].fields.chapter.as_deref().unwrap()).or_default() += 1; }
        if counts.len() < 2 { continue; }
        // The form cited more often is the chapter; between forms cited as often, the one cited with
        // its Act's title is ("Companies' Creditors Arrangement Act, RSC 1985, c C-36" over a
        // heading's "R.S.C. 1985, c. G-36").
        let titled = |chapter: &str| members.iter().filter(|&&at| citations[at].fields.chapter.as_deref() == Some(chapter)
            && citations[at].style.as_ref().is_some_and(|style| !style.text.trim().is_empty())).count();
        let mut ranked = counts.into_iter().map(|(chapter, count)| (chapter, count, titled(chapter))).collect::<Vec<_>>();
        ranked.sort_by_key(|left| std::cmp::Reverse((left.1, left.2)));
        if (ranked[0].1, ranked[0].2) == (ranked[1].1, ranked[1].2) { continue; }
        let chapter = ranked[0].0.to_owned();
        let Some(twin) = members.iter().find(|&&at| citations[at].fields.chapter.as_deref() == Some(chapter.as_str())).copied() else { continue };
        let key = citations[twin].key.clone();
        for &at in &members {
            if citations[at].fields.chapter.as_deref() == Some(chapter.as_str()) { continue; }
            citations[at].fields.chapter = Some(chapter.clone());
            citations[at].key = key.clone();
            citations[at].reasons.push("ocr_twin".to_owned());
        }
    }
}


