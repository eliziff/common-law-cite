//! Decide [`Authority`](crate::Authority), [`Format`](crate::Format) and [`Fields`](crate::Fields).

use crate::model::{Authority, Citation, CourtRef, Fields, Format, PinpointKind};
use crate::registry::{registry, ReporterKind, SeriesKind};
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use crate::prefilter::{backtracking, grammars, linear};

mod candidates;
mod readers;

pub(crate) use candidates::{explicit_courts, holds_year, reporter_supports_court, NOT_READ};
pub(crate) use readers::{from_form, is_command_paper, read, reported_fields, us_code_reading_parts};
use readers::instrument_kind;
use candidates::*;

grammars! {
    pub(super) built NEUTRAL: CompiledEcmascriptGrammar = linear("cite.neutral");
    pub(super) built PARENTHESIZED: CompiledEcmascriptGrammar = linear("cite.neutral.parenthesized");
    pub(super) built DATED: CompiledEcmascriptGrammar = linear("cite.neutral.dated");
    pub(super) built CANLII: CompiledEcmascriptGrammar = linear("cite.canlii");
    pub(crate) built ROUTING: CompiledEcmascriptGrammar = linear("cite.provider-routing");
    pub(super) built FRENCH_REPORTER: CompiledEcmascriptGrammar = linear("reporter.language.fr");
    pub(super) built INSTRUMENT_KIND: CompiledEcmascriptGrammar = linear("title.instrument-kind");
    built BOOK_CHAPTER: CompiledGrammar = backtracking("title.book-chapter");
    pub(super) built FRENCH_SERIES: CompiledEcmascriptGrammar = linear("classify.fr-series");
}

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
    /// Family used for styling/claiming (`Case`, `Journal`, `Treaty`, `Book`, `ParliamentaryPaper`, `Statute`, `Unknown`).
    pub(crate) fn family(&self) -> (Authority, &'static str) {
        let authority = match self.authority {
            Some(a @ (Authority::Case | Authority::Journal | Authority::Treaty)) => a,
            Some(Authority::Book | Authority::BookChapter) => Authority::Book,
            Some(Authority::ParliamentaryPaper | Authority::Debate) => Authority::ParliamentaryPaper,
            Some(a) if a.is_legislation() => Authority::Statute,
            _ => Authority::Unknown,
        };
        (authority, self.reason)
    }
    pub(crate) fn reported(&self) -> bool { self.fields.reporter.is_some() && self.fields.volume.is_some() }
    pub(crate) fn has_section(&self) -> bool { self.format == Some(Format::Code) && self.fields.section.is_some() }
    pub(crate) fn plain(authority: Authority, reason: &'static str, relaxed: bool) -> Self {
        Self { authority: Some(authority), reason, relaxed, ..Self::default() }
    }
    pub(super) fn new(authority: Authority, format: Option<Format>, reason: &'static str) -> Self {
        Self { authority: Some(authority), format, reason, ..Self::default() }
    }
    pub(super) fn set_jurisdiction(&mut self, jur: Option<&str>) {
        if let Some(j) = jur { self.jurisdiction.get_or_insert_with(|| j.to_owned()); }
    }
}

/// Complete a reading from the registry (court ids, canonical reporters, series jurisdictions, languages).
fn resolve(reading: &mut Reading, citation: &mut Citation, options: &crate::Options) -> Option<CourtRef> {
    let registry = registry();
    let mut court = None;
    let courts = explicit_courts_info(citation);
    let core_court = reading.court.is_some();
    if let Some(surface) = reading.court.take() {
        if let Some(found) = court_for(&surface, reading, true, citation, options, &courts) {
            reading.set_jurisdiction(Some(found.jurisdiction()));
            court = Some(CourtRef { id: found.id().to_owned(), text: surface });
        } else if !registry.has_court_surface(&surface) { citation.reasons.push("unverified_court".to_owned()); }
    }
    if reading.authority == Some(Authority::Journal) {
        let surface = reading.fields.reporter.as_deref().unwrap_or("");
        let candidates = registry.journals_by_surface(surface);
        let mut resolved = candidates.is_empty().then(|| series_journal(surface)).flatten().map(|j| {
            (format!("{} {}", j.abbreviation(), surface[journal_base(surface).len()..].trim()), j.jurisdiction())});
        mark_not_read(citation, options, candidates.iter().map(|e| e.jurisdiction()));
        let jur = reading.jurisdiction.as_deref();
        if let Some(j) = choose_one(
            &candidates, citation, jur.map(|_| "explicit_jurisdiction"),
            |e| journal_score(e, &reading.fields, jur, options),
            |e| interpretation("journal", e.id(), e.abbreviation().to_owned(), e.jurisdiction().map(str::to_owned)),
        ) { resolved = Some((j.abbreviation().to_owned(), j.jurisdiction())); }
        if let Some((canon, jur)) = resolved {
            reading.fields.reporter_canonical = Some(canon);
            reading.set_jurisdiction(jur);
        }
    } else if reading.fields.reporter.as_deref().is_some_and(|s| !(reading.format == Some(Format::Database) && s == "G.R.")) {
        let (mut set_canonical, mut set_jur) = (None, None);
        {
            let surface = reading.fields.reporter.as_deref().unwrap();
            let quicklaw = (reading.format == Some(Format::Database) && !registry.has_reporter_surface(surface))
                .then(|| format!("{surface} No"));
            let (found, observed_alias) = reporter_for(quicklaw.as_deref().unwrap_or(surface), reading.open.as_deref(),
                &reading.fields, reading.jurisdiction.as_deref(), citation, options, courts.common());
            if let Some((reporter, canonical)) = found {
                if let Some(vol) = reading.fields.volume.as_deref().filter(|v| v.len() == 2).and_then(|v| v.parse::<u16>().ok()) {
                    if let Some(ed) = reporter.editions().iter().find(|e| e.abbreviation() == canonical) {
                        let (mut unique, mut multiple) = (None, false);
                        for p in ed.numbering().iter() {
                            let Some(yr) = p.short_year_century().map(|c| c + vol) else { continue };
                            if p.start().is_some_and(|s| yr >= s) && p.end().is_some_and(|e| yr <= e) {
                                if unique.is_some_and(|u| u != yr) { multiple = true; break; }
                                unique = Some(yr);
                            }
                        }
                        if !multiple {
                            if let Some(yr) = unique {
                                (reading.fields.year, reading.fields.volume) = (Some(yr.to_string()), None);
                            }
                        }
                    }
                }
                reading.fields.reporter_canonical = Some(canonical);
                reading.fields.reporter_id = Some(reporter.id().to_owned());
                set_jur = reporter.jurisdiction();
                if reporter.kind() == ReporterKind::Database {
                    if reading.format == Some(Format::Reporter) {
                        reading.format = Some(Format::Database);
                        reading.fields.number = reading.fields.number.take().or_else(|| reading.fields.page.clone());
                    }
                    if reading.format == Some(Format::Database) {
                        reading.fields.year = reading.fields.volume.as_deref()
                            .filter(|v| v.len() == 4 && v.bytes().all(|b| b.is_ascii_digit()))
                            .map(str::to_owned).or(reading.fields.year.take());
                    }
                }
                if court.is_none() && reading.authority == Some(Authority::Case) && courts.common().is_none() {
                    let observed = observed_alias.filter(|c| reporter_supports_court(reporter, *c));
                    let inferred = observed.map(crate::registry::Court::id).or(reporter.default_court()).or_else(|| {
                        let mut cs = reporter.courts().iter();
                        cs.next().filter(|_| cs.next().is_none())});
                    if let Some(found) = inferred.and_then(|id| registry.court(id)) {
                        court = Some(CourtRef { id: found.id().to_owned(), text: surface.to_owned() });
                        citation.reasons.push(if observed.is_some() { "observed_alias" } else { "reporter_court" }.to_owned());
                    }
                }
            } else {
                let mut run = registry.surface_reporter_run(surface);
                if let Some((_, canonical)) = run.next() {
                    if run.all(|(_, other)| other == canonical) { set_canonical = Some(canonical.to_owned()); }
                }
            }
        }
        reading.set_jurisdiction(set_jur);
        if let Some(canonical) = set_canonical { reading.fields.reporter_canonical = Some(canonical); }
    }
    if matches!(reading.format, Some(Format::StatuteVolume | Format::RegulationSeries | Format::Code)) {
        let candidates = reading.fields.series.as_deref().map(|s| registry.series_candidates(s)).unwrap_or_default();
        mark_not_read(citation, options, candidates.iter().map(|e| Some(e.jurisdiction())));
        let jur = reading.jurisdiction.as_deref();
        let ok = |j: &str| options.reads_jurisdiction(Some(j)) && !jur.is_some_and(|w| !compatible_jurisdiction(w, j));
        let chosen = choose_one(
            &candidates, citation, jur.map(|_| "explicit_jurisdiction"),
            |e| ok(e.jurisdiction()).then(|| (false, priority(Some(e.jurisdiction()), options), false, false, false, false, false)),
            |e| interpretation("series", e.id(), e.abbreviation().to_owned(), Some(e.jurisdiction().to_owned())));
        if let Some(series) = chosen {
            reading.set_jurisdiction(Some(series.jurisdiction()));
            if series.language() == Some("fr") { reading.language = Some("fr"); }
            if series.kind() == SeriesKind::Regulations && reading.authority == Some(Authority::Statute) {
                reading.authority = Some(Authority::Regulation);
                reading.format = Some(Format::RegulationSeries);
            }
        }
    }
    if !core_court && courts.common().is_some() {
        if let Some((surface, _)) = courts.entries.first() {
            if let Some(found) = court_for(surface, reading, false, citation, options, &courts) {
                court = Some(CourtRef { id: found.id().to_owned(), text: surface.clone() });
                // The written court refines a series-wide jurisdiction.
                if reading.jurisdiction.as_deref().is_none_or(|cur| within(found.jurisdiction(), cur)) {
                    reading.jurisdiction = Some(found.jurisdiction().to_owned());
                }
                citation.reasons.push("court_parenthetical".to_owned());
            }
        }
    }
    court
}

/// Disambiguate a core that matches both neutral and publication grammars.
fn competing_family(citation: &mut Citation, reading: &Reading, options: &crate::Options) -> Option<Reading> {
    if reading.format != Some(Format::Neutral) { return None; }
    let (mut neutral, mut reported) = (reading.clone(), reading.alternatives.first()?.clone());
    neutral.alternatives.clear();
    reported.alternatives.clear();
    (reported.authority, reported.format, reported.reason) = (Some(Authority::Case), Some(Format::Reporter), "reporter_grammar");
    let court_surface = neutral.court.clone()?;
    let publication_surface = reported.fields.reporter.clone()?;
    let written_jurisdiction = reading.jurisdiction.as_deref();
    let mut publication_fields = reported.fields.clone();
    publication_fields.year = publication_fields.year.or_else(|| citation.fields.year.clone());
    let courts = registry().courts_by_surface(&court_surface);
    let reporters = registry().reporters_by_surface(&publication_surface);
    let journals = registry().journals_by_surface(&publication_surface);
    if courts.is_empty() || (reporters.is_empty() && journals.is_empty()) { return None; }
    let explicit = explicit_courts(citation);
    let observed = crate::aliases::observed_court(citation)
        .filter(|c| reporters.iter().any(|(r, _)| reporter_supports_court(*r, *c)));
    let court_rank = courts.iter().filter_map(|c| {
        court_score(*c, &court_surface, &neutral, true, explicit.as_deref(), None, options)
    }).min();
    // A neutral citation written unbracketed is no publication's form.
    let pub_form = !neutral.bracketed;
    let published = |(u, p, c, per, v, form, ver): Score| (u, p, c, per, v, form || pub_form, ver);
    let rctx = ReporterScoreContext {
        surface: &publication_surface, open: reported.open.as_deref(), fields: &publication_fields,
        jurisdiction: written_jurisdiction, explicit: explicit.as_deref(), observed, options,
        bracketed: reported.open.as_deref() == Some("[") || citation.span.text.trim_start().starts_with('['),
    };
    let reporter_rank = reporters.iter().filter_map(|(r, can)| reporter_score(*r, can, &rctx).map(published)).min();
    let journal_rank = explicit.is_none().then(|| journals.iter()
        .filter_map(|j| journal_score(*j, &publication_fields, written_jurisdiction, options).map(published)).min()).flatten();
    let journal_reading = Reading {
        authority: Some(Authority::Journal), format: Some(Format::Publication), reason: "journal_grammar", ..reported.clone()
    };
    let (mut alternatives, mut scores, mut interpretations) = (Vec::new(), Vec::new(), Vec::new());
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
        interpretations.push(interpretation("family", kind, surface.to_string(), jurisdiction));
    }
    let ctx_reason = explicit.as_ref().map(|_| "explicit_court").or(written_jurisdiction.map(|_| "explicit_jurisdiction"));
    let chosen = select(citation, interpretations, scores, ctx_reason)?;
    let next = &alternatives[chosen];
    if next.authority == reading.authority && next.format == reading.format { return None; }
    let mut next = next.clone();
    next.short_at = reading.short_at;
    next.jurisdiction = next.jurisdiction.or_else(|| reading.jurisdiction.clone());
    Some(next)
}

pub(crate) fn apply(citation: &mut Citation, reading: Reading, options: &crate::Options) {
    let mut reading = competing_family(citation, &reading, options).unwrap_or(reading);
    let (rf, cf) = (&mut reading.fields, &citation.fields);
    rf.court_text = rf.court_text.take().or_else(|| cf.court_text.clone());
    rf.year = rf.year.take().or_else(|| cf.year.clone());
    rf.month = rf.month.take().or_else(|| cf.month.clone());
    rf.day = rf.day.take().or_else(|| cf.day.clone());
    let style = citation.style.as_ref().map_or("", |s| s.text.as_str());
    if reading.authority == Some(Authority::Book) && (style.contains("in ") || style.contains("dans "))
        && (style.contains("ed") || style.contains("éd") || style.contains("dir"))
        && BOOK_CHAPTER.is_match(style).unwrap_or(false)
    { reading.authority = Some(Authority::BookChapter); }
    if reading.reason == "charter_grammar" && style.starts_with("Charte") { reading.language = Some("fr"); }
    if matches!(reading.authority, Some(Authority::Statute | Authority::Regulation)) {
        instrument_kind(if style.is_empty() { &citation.span.text } else { style }, &mut reading);
    }
    if reading.format == Some(Format::StatuteVolume)
        && reading.fields.series.as_deref().is_some_and(|s| reading.fields.year.is_none()
            || registry().series_by_surface(s).is_some_and(|s| s.kind() == SeriesKind::Regulations))
        && citation.pinpoints.first().is_some_and(|p| p.kind == PinpointKind::Rule)
    {
        reading.fields.regulation = Some(citation.pinpoints.remove(0).first);
        (reading.authority, reading.format) = (Some(Authority::Regulation), Some(Format::RegulationSeries));
    }
    if !citation.parentheticals.is_empty()
        && reading.fields.year.is_none() && reading.fields.month.is_none() && reading.fields.day.is_none()
    {
        if let Some(date) = crate::metadata::parenthetical_date(citation) {
            crate::metadata::fill_date(&mut reading.fields, date);
        }
    }
    if reading.reason == "cap_statute_grammar" && reading.jurisdiction.is_none()
        && options.jurisdiction_priority.first().map(String::as_str) == Some("hk")
    { reading.jurisdiction = Some("hk".to_owned()); }
    let court = resolve(&mut reading, citation, options);
    if let Some(authority) = reading.authority { citation.authority = authority; }
    citation.format = reading.format;
    let read = std::mem::take(&mut citation.fields);
    citation.fields = crate::Fields { note: read.note, pin_cite: read.pin_cite, pin_cite_kind: read.pin_cite_kind,
        explicit_short_span: read.explicit_short_span, ..reading.fields };
    if court.is_some() { citation.court = court; }
    if reading.jurisdiction.is_some() { citation.jurisdiction = reading.jurisdiction; }
    if let Some(language) = reading.language { citation.language = Some(language.to_owned()); }
    if !crate::has_reason(citation, reading.reason) { citation.reasons.push(reading.reason.to_owned()); }
    citation.relaxed = reading.relaxed;
}

pub(crate) fn warm() { warm_grammars(); }
