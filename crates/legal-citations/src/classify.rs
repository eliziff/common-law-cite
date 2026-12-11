//! Decide [`Authority`](crate::Authority) and [`Format`](crate::Format) and parse
//! [`Fields`](crate::Fields) from the grammar's named groups.
//!
//! Discovery carries the recognized core and its parsed groups into classification;
//! the registry then supplies canonical
//! reporters, court ids, jurisdictions and languages. A surface the registry
//! does not know keeps its grammar reading, so an empty or partial registry
//! degrades to fewer ids, never to a different classification.

use crate::model::{Authority, Citation, CourtRef, Fields, Format, PinpointKind};
use crate::registry::{registry, ReporterKind, SeriesKind};
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use std::sync::LazyLock;

use crate::prefilter::{backtracking, linear};

mod candidates;
mod readers;

pub(crate) use candidates::{explicit_courts, holds_year, reporter_supports_court, NOT_READ};
#[cfg(feature = "us")]
pub(crate) use readers::extracted;
pub(crate) use readers::{is_command_paper, read, reported_fields};
use readers::instrument_kind;
use candidates::*;

pub(super) static NEUTRAL: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("cite.neutral"));
pub(super) static TRIBUNAL: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("cite.neutral.tribunal"));
pub(super) static BRACKETED: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("cite.neutral.bracketed"));
pub(super) static COLON: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("cite.neutral.colon"));
pub(super) static PARENTHESIZED: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("cite.neutral.parenthesized"));
pub(super) static DATED: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("cite.neutral.dated"));
pub(super) static CANLII: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("cite.canlii"));
pub(super) static STATUTE: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("cite.ca.statute.first"));
pub(super) static STATUTE_TITLED: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("cite.statute.titled"));
pub(super) static GAZETTE: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("cite.ca.gazette"));
pub(crate) static ROUTING: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("cite.provider-routing"));
pub(super) static BOOK: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("cite.book.imprint"));
pub(super) static UNREPORTED: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("cite.case.unreported"));
pub(super) static NUMBERLESS: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("cite.neutral.numberless"));
pub(super) static COURT_FILE: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("cite.ca.court-file"));
pub(super) static EMPLOYMENT_TRIBUNAL: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("cite.uk.employment-tribunal"));
pub(super) static PARLIAMENTARY: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("cite.parliamentary.paper"));
pub(super) static COMMONWEALTH_PARLIAMENTARY: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("cite.parliamentary.commonwealth"));
pub(super) static FRENCH_REPORTER: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("reporter.language.fr"));
pub(super) static INSTRUMENT_KIND: LazyLock<CompiledEcmascriptGrammar> =
    LazyLock::new(|| linear("title.instrument-kind"));
static BOOK_CHAPTER: LazyLock<CompiledGrammar> =
    LazyLock::new(|| backtracking("title.book-chapter"));
/// The French series names of the shared series defs (`LRC`, `LC`, `RLRQ`, `DORS`, `TR`).
pub(super) static FRENCH_SERIES: LazyLock<CompiledEcmascriptGrammar> = LazyLock::new(|| linear("classify.fr-series"));

/// What a core reads as.
#[derive(Clone, Debug, Default)]
pub(super) struct Reading {
    pub(super) authority: Option<Authority>,
    pub(super) format: Option<Format>,
    pub(crate) fields: Fields,
    /// A written court surface; the registry establishes its identity.
    pub(super) court: Option<String>,
    pub(super) bracketed: bool,
    pub(super) open: Option<String>,
    pub(crate) short_at: Option<usize>,
    pub(super) language: Option<&'static str>,
    pub(super) jurisdiction: Option<String>,
    pub(super) reason: &'static str,
    pub(super) relaxed: bool,
    /// Other families parsed from the same core during discovery.
    pub(super) alternatives: Vec<Reading>,
}

impl Reading {
    /// The family the reading's core is styled and claimed as: a case, a journal, a book, a treaty, a parliamentary
    /// paper, any other legislation as a statute, anything else as unknown; and the reason that reads it.
    pub(crate) fn family(&self) -> (Authority, &'static str) {
        let authority = match self.authority {
            Some(authority @ (Authority::Case | Authority::Journal | Authority::Treaty)) => authority,
            Some(Authority::Book | Authority::BookChapter) => Authority::Book,
            Some(Authority::ParliamentaryPaper | Authority::Debate) => Authority::ParliamentaryPaper,
            Some(authority) if authority.is_legislation() => Authority::Statute,
            _ => Authority::Unknown,
        };
        (authority, self.reason)
    }
    pub(crate) fn reported(&self) -> bool { self.fields.reporter.is_some() && self.fields.volume.is_some() }
    pub(crate) fn has_section(&self) -> bool { self.format == Some(Format::Code) && self.fields.section.is_some() }
    pub(crate) fn source_captured(&self) -> bool { !self.fields.source_groups.is_empty() }
    pub(super) fn new(authority: Authority, format: Option<Format>, reason: &'static str) -> Self {
        Self {
            authority: Some(authority),
            format,
            reason,
            ..Self::default()
        }
    }
}

/// Complete a reading from the registry: court ids, canonical reporters,
/// series jurisdictions and languages.
fn resolve(reading: &mut Reading, citation: &mut Citation, options: &crate::Options) -> Option<CourtRef> {
    let registry = registry();
    let mut court = None;
    let core_court = reading.court.is_some();
    if let Some(surface) = reading.court.take() {
        if let Some(found) = court_for(&surface, reading, true, citation, options) {
            reading.jurisdiction.get_or_insert_with(|| found.jurisdiction().to_owned());
            court = Some(CourtRef {
                id: found.id().to_owned(),
                text: surface,
            });
        } else if registry.courts_by_surface(&surface).is_empty() {
            citation.reasons.push("unverified_court".to_owned());
        }
    }
    let fields = &mut reading.fields;
    if reading.authority == Some(Authority::Journal) {
        let surface = fields.reporter.clone().unwrap_or_default();
        let candidates = journal_candidates(&surface, fields);
        // A journal printed with its series ("(2012), 57 SCLR (2d) 111"): the journal the registry knows without the
        // series, the series kept in its name.
        if candidates.is_empty() {
            if let Some(journal) = series_journal(&surface) {
                fields.reporter_canonical = Some(format!("{} {}", journal.abbreviation(), surface[journal_base(&surface).len()..].trim()));
                if let Some(jurisdiction) = journal.jurisdiction() {
                    reading.jurisdiction.get_or_insert_with(|| jurisdiction.to_owned());
                }
            }
        }
        mark_not_read(citation, options, candidates.iter().map(|entry| entry.jurisdiction()));
        let source_captured = !fields.exact_editions.is_empty() || !fields.variation_editions.is_empty();
        let readings = candidates.iter().map(|entry| crate::Interpretation {
            kind: "journal".into(), id: entry.id().to_owned(), canonical: entry.abbreviation().to_owned(),
            jurisdiction: entry.jurisdiction().map(str::to_owned), selected: false, reason: String::new(),
        }).collect();
        let scores = candidates.iter().map(|entry| journal_score(*entry, fields,
            reading.jurisdiction.as_deref(), options)).collect();
        if let Some(journal) = select(citation, readings, scores,
            reading.jurisdiction.as_ref().map(|_| "explicit_jurisdiction")
                .or(source_captured.then_some("citation_grammar"))).map(|at| candidates[at]) {
            fields.reporter_canonical = Some(journal.abbreviation().to_owned());
            if let Some(jurisdiction) = journal.jurisdiction() {
                reading.jurisdiction.get_or_insert_with(|| jurisdiction.to_owned());
            }
        }
    } else if let Some(surface) = fields.reporter.clone() {
        // Quicklaw is catalogued with its number marker (`OJ No`).
        let lookup = if reading.format == Some(Format::Database)
            && registry.reporters_by_surface(&surface).is_empty()
        { format!("{surface} No") } else { surface.clone() };
        let found = reporter_for(&lookup, reading.open.as_deref(), fields,
            reading.jurisdiction.as_deref(), citation, options);
        if let Some((reporter, canonical)) = found {
            if let Some(volume) = fields.volume.as_deref().filter(|volume| volume.len() == 2) {
                if let Some(edition) = reporter.editions().iter().find(|edition| edition.abbreviation() == canonical) {
                    let years: std::collections::BTreeSet<_> = edition.numbering().iter().filter_map(|period| {
                        let year = period.short_year_century()? + volume.parse::<u16>().ok()?;
                        (period.start().is_some_and(|start| year >= start)
                            && period.end().is_some_and(|end| year <= end)).then_some(year)
                    }).collect();
                    if years.len() == 1 {
                        fields.year = years.first().map(u16::to_string);
                        fields.volume = None;
                    }
                }
            }
            fields.reporter_canonical = Some(canonical);
            fields.reporter_id = Some(reporter.id().to_owned());
            if let Some(jurisdiction) = reporter.jurisdiction() {
                reading.jurisdiction.get_or_insert_with(|| jurisdiction.to_owned());
            }
            if reporter.kind() == ReporterKind::Database {
                if reading.format == Some(Format::Reporter) {
                    reading.format = Some(Format::Database);
                    fields.number = fields.number.take().or_else(|| fields.page.clone());
                }
                // The reporter grammar captures a database's written citation
                // year as its volume. Keep that year before a later decision-
                // date parenthetical (which may name a different year).
                if reading.format == Some(Format::Database)
                    && fields.source_groups.get("year").and_then(Option::as_ref).is_none() {
                    fields.year = fields.volume.as_deref()
                        .filter(|volume| volume.len() == 4 && volume.bytes().all(|byte| byte.is_ascii_digit()))
                        .map(str::to_owned).or(fields.year.take());
                }
            }
            if court.is_none() && reading.authority == Some(Authority::Case) && explicit_courts(citation).is_none() {
                let observed = crate::aliases::observed_court(citation)
                    .filter(|court| reporter_supports_court(reporter, *court));
                let inferred = observed.map(crate::registry::Court::id).or(reporter.default_court()).or_else(|| {
                    let mut courts = reporter.courts().iter();
                    courts.next().filter(|_| courts.next().is_none())
                });
                if let Some(found) = inferred.and_then(|id| registry.court(id)) {
                    court = Some(CourtRef { id: found.id().to_owned(), text: surface });
                    citation.reasons.push(if observed.is_some() { "observed_alias" } else { "reporter_court" }.to_owned());
                }
            }
        } else {
            // Shared spelling can be certain even when reporter identity is
            // not: Bankruptcy Reports and other B.R. reporters all print B.R.
            let candidates = registry.reporters_by_surface(&surface);
            if let Some((_, canonical)) = candidates.first() {
                if candidates.iter().all(|(_, other)| other == canonical) {
                    fields.reporter_canonical = Some((*canonical).to_owned());
                }
            }
        }
    }
    if matches!(
        reading.format,
        Some(Format::StatuteVolume | Format::RegulationSeries | Format::Code)
    ) {
        let candidates = fields.series.as_deref().map(|surface| registry.series_candidates(surface)).unwrap_or_default();
        mark_not_read(citation, options, candidates.iter().map(|entry| Some(entry.jurisdiction())));
        let readings = candidates.iter().map(|entry| crate::Interpretation {
            kind: "series".into(), id: entry.id().to_owned(), canonical: entry.abbreviation().to_owned(),
            jurisdiction: Some(entry.jurisdiction().to_owned()), selected: false, reason: String::new(),
        }).collect();
        let scores = candidates.iter().map(|entry| {
            if !options.reads_jurisdiction(Some(entry.jurisdiction())) { return None; }
            if reading.jurisdiction.as_deref().is_some_and(|written| {
                !within(written, entry.jurisdiction()) && !within(entry.jurisdiction(), written)
            }) { return None; }
            Some((false, priority(Some(entry.jurisdiction()), options), false, false, false, false, false))
        }).collect();
        if let Some(series) = select(citation, readings, scores, reading.jurisdiction.as_ref().map(|_| "explicit_jurisdiction")).map(|at| candidates[at]) {
            reading.jurisdiction.get_or_insert_with(|| series.jurisdiction().to_owned());
            if series.language() == Some("fr") {
                reading.language = Some("fr");
            }
            if series.kind() == SeriesKind::Regulations && reading.authority == Some(Authority::Statute) {
                reading.authority = Some(Authority::Regulation);
                reading.format = Some(Format::RegulationSeries);
            }
        }
    }
    if !core_court && explicit_courts(citation).is_some() {
        let surface = written_courts(citation).find(|surface| !registry.courts_by_parenthetical(surface).is_empty());
        if let Some(surface) = surface {
            if let Some(found) = court_for(&surface, reading, false, citation, options) {
                court = Some(CourtRef { id: found.id().to_owned(), text: surface });
                // The written court refines a series-wide jurisdiction.
                if reading.jurisdiction.as_deref().is_none_or(|current| within(found.jurisdiction(), current)) {
                    reading.jurisdiction = Some(found.jurisdiction().to_owned());
                }
                citation.reasons.push("court_parenthetical".to_owned());
            }
        }
    }
    court
}

/// A core can be both a neutral citation and a publication citation. Resolve
/// the family before its registry identity; the ordinary registry selectors
/// still decide among courts, reporters, or journals within that family.
fn competing_family(citation: &mut Citation, reading: Reading, options: &crate::Options) -> Reading {
    if reading.format != Some(Format::Neutral) { return reading; }
    let Some(mut reported) = reading.alternatives.first().cloned() else { return reading; };
    let mut neutral = reading.clone();
    neutral.alternatives.clear();
    reported.alternatives.clear();
    reported.authority = Some(Authority::Case);
    reported.format = Some(Format::Reporter);
    reported.reason = "reporter_grammar";
    let Some(court_surface) = neutral.court.clone() else { return reading; };
    let Some(publication_surface) = reported.fields.reporter.clone() else { return reading; };
    let source = &reading.fields;
    let written_jurisdiction = reading.jurisdiction.as_deref();
    neutral.jurisdiction.clone_from(&reading.jurisdiction);
    let mut publication_fields = reported.fields.clone();
    publication_fields.exact_editions.clone_from(&source.exact_editions);
    publication_fields.variation_editions.clone_from(&source.variation_editions);
    publication_fields.year = publication_fields.year.or_else(|| citation.fields.year.clone());
    let courts = registry().courts_by_surface(&court_surface);
    let reporters = reporter_candidates(&publication_surface, &publication_fields);
    let journals = journal_candidates(&publication_surface, &publication_fields);
    if courts.is_empty() || (reporters.is_empty() && journals.is_empty()) { return reading; }

    let explicit = explicit_courts(citation);
    let observed = crate::aliases::observed_court(citation)
        .filter(|court| reporters.iter().any(|(reporter, _)| reporter_supports_court(*reporter, *court)));
    let court_rank = courts.iter().filter_map(|court| court_score(*court, &court_surface, &neutral, true,
        explicit.as_deref(), None, options)).min();
    // A neutral citation written unbracketed is no publication's form.
    let publication_form = !neutral.bracketed;
    let published = |(unnamed, priority, contradicted, period, variant, form, verified): Score|
        (unnamed, priority, contradicted, period, variant, form || publication_form, verified);
    let editions_hold = named_editions_hold(&reporters, &publication_fields);
    let reported_bracketed = reported.open.as_deref() == Some("[") || citation.span.text.trim_start().starts_with('[');
    let reporter_rank = reporters.iter().filter_map(|(reporter, canonical)| {
        let ctx = ReporterScoreContext {
            surface: &publication_surface,
            open: reported.open.as_deref(),
            fields: &publication_fields,
            jurisdiction: written_jurisdiction,
            explicit: explicit.as_deref(),
            observed,
            mirrored: reporters.iter().any(|(other, _)| other.source() == "reporters-db" && other.id() == reporter.id()),
            editions_hold,
            bracketed: reported_bracketed,
            options,
        };
        reporter_score(*reporter, canonical, &ctx).map(published)
    }).min();
    let journal_rank = if explicit.is_some() { None } else {
        journals.iter().filter_map(|journal| journal_score(*journal, &publication_fields,
            written_jurisdiction, options).map(published)).min()
    };
    let mut journal_reading = reported.clone();
    journal_reading.authority = Some(Authority::Journal);
    journal_reading.format = Some(Format::Publication);
    journal_reading.reason = "journal_grammar";
    let mut alternatives = Vec::new();
    let mut scores = Vec::new();
    let mut interpretations = Vec::new();
    for (available, next, score, kind, surface, jurisdiction) in [
        (true, neutral, court_rank, "court", &court_surface,
            (courts.len() == 1).then(|| courts[0].jurisdiction().to_owned())),
        (!reporters.is_empty(), reported, reporter_rank, "reporter", &publication_surface,
            (reporters.len() == 1).then(|| reporters[0].0.jurisdiction().map(str::to_owned)).flatten()),
        (!journals.is_empty(), journal_reading, journal_rank, "journal", &publication_surface,
            (journals.len() == 1).then(|| journals[0].jurisdiction().map(str::to_owned)).flatten()),
    ] {
        if !available { continue; }
        alternatives.push(next);
        scores.push(score);
        interpretations.push(crate::Interpretation {
            kind: "family".into(), id: kind.into(), canonical: surface.to_string(),
            jurisdiction, selected: false, reason: String::new(),
        });
    }
    let chosen = select(citation, interpretations, scores,
        explicit.as_ref().map(|_| "explicit_court")
            .or(written_jurisdiction.map(|_| "explicit_jurisdiction")));
    let Some(chosen) = chosen else { return reading; };
    let next = &alternatives[chosen];
    if next.authority == reading.authority && next.format == reading.format { return reading; }
    let mut next = next.clone();
    next.fields.source_groups = reading.fields.source_groups;
    next.fields.exact_editions = reading.fields.exact_editions;
    next.fields.variation_editions = reading.fields.variation_editions;
    next.short_at = reading.short_at;
    next.jurisdiction = next.jurisdiction.or(reading.jurisdiction);
    next
}

pub(crate) fn apply(citation: &mut Citation, mut reading: Reading, options: &crate::Options) {
    reading = competing_family(citation, reading, options);
    reading.fields.court_text = citation.fields.court_text.clone();
    reading.fields.year = reading.fields.year.or_else(|| citation.fields.year.clone());
    reading.fields.month = reading.fields.month.or_else(|| citation.fields.month.clone());
    reading.fields.day = reading.fields.day.or_else(|| citation.fields.day.clone());
    let style = citation.style.as_ref().map_or("", |style| style.text.as_str()).to_owned();
    if reading.authority == Some(Authority::Book) && BOOK_CHAPTER.is_match(&style).unwrap_or(false) {
        reading.authority = Some(Authority::BookChapter);
    }
    // The Charter's title styles its citation, so its language is read here, where the style is known.
    if reading.reason == "charter_grammar" && style.starts_with("Charte") {
        reading.language = Some("fr");
    }
    if matches!(
        reading.authority,
        Some(Authority::Statute | Authority::Regulation)
    ) {
        let title = if style.is_empty() { citation.span.text.as_str() } else { style.as_str() };
        instrument_kind(title, &mut reading);    }
    // A chapter-numbered Quebec regulation carries its number as a rule
    // (`RLRQ, c C-25.01, r 0.1`; `RRQ 1981, c M-20, r 1`): part of its identity, not a pinpoint.
    if reading.format == Some(Format::StatuteVolume)
        && reading.fields.series.as_deref().is_some_and(|series| reading.fields.year.is_none()
            || crate::registry::registry().series_by_surface(series)
                .is_some_and(|series| series.kind() == crate::registry::SeriesKind::Regulations))
        && citation.pinpoints.first().is_some_and(|pinpoint| pinpoint.kind == PinpointKind::Rule)
    {
        let rule = citation.pinpoints.remove(0);
        reading.fields.regulation = Some(rule.first);
        reading.authority = Some(Authority::Regulation);
        reading.format = Some(Format::RegulationSeries);
    }
    if let Some(date) = crate::metadata::parenthetical_date(citation) {
        reading.fields.year = reading.fields.year.or(date.year);
        reading.fields.month = reading.fields.month.or(date.month);
        reading.fields.day = reading.fields.day.or(date.day);
    }
    let court = resolve(&mut reading, citation, options);
    if let Some(authority) = reading.authority {
        citation.authority = authority;
    }
    citation.format = reading.format;
    // What the citation's tail and token read stays its own.
    let read = std::mem::take(&mut citation.fields);
    citation.fields = crate::Fields { note: read.note, pin_cite: read.pin_cite, pin_cite_kind: read.pin_cite_kind,
        explicit_short_span: read.explicit_short_span, ..reading.fields };
    if court.is_some() {
        citation.court = court;
    }
    if reading.jurisdiction.is_some() {
        citation.jurisdiction = reading.jurisdiction;
    }
    if let Some(language) = reading.language {
        citation.language = Some(language.to_owned());
    }
    if !citation.reasons.iter().any(|reason| reason == reading.reason) {
        citation.reasons.push(reading.reason.to_owned());
    }
    citation.relaxed = reading.relaxed;
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    crate::warm_statics!(
        NEUTRAL, TRIBUNAL, BRACKETED, PARENTHESIZED, DATED, CANLII, STATUTE, STATUTE_TITLED, ROUTING,
        BOOK, UNREPORTED, COURT_FILE, EMPLOYMENT_TRIBUNAL, PARLIAMENTARY, COMMONWEALTH_PARLIAMENTARY,
        FRENCH_REPORTER, INSTRUMENT_KIND, BOOK_CHAPTER, FRENCH_SERIES, GAZETTE
    );
}
