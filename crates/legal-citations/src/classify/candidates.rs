use super::Reading;
use crate::model::{Citation, Fields};
use crate::registry::{registry, Court, Journal, Reporter};
use legal_text::fold;

/// A country preference also covers its provinces/states; unrelated ids never
/// match by an accidental string prefix.
pub(super) fn within(jurisdiction: &str, parent: &str) -> bool {
    jurisdiction == parent || jurisdiction.strip_prefix(parent).is_some_and(|rest| rest.starts_with('-'))
}

pub(super) fn priority(jurisdiction: Option<&str>, options: &crate::Options) -> usize {
    options.jurisdiction_priority.iter().position(|preferred| {
        jurisdiction.is_some_and(|jurisdiction| within(jurisdiction, preferred))
    }).unwrap_or(options.jurisdiction_priority.len())
}

/// Intersect written court readings. An empty intersection is contradictory
/// evidence, not absence of evidence; an ambiguous surface retains every court.
pub(super) fn written_courts(citation: &Citation) -> impl Iterator<Item = String> + '_ {
    citation.fields.court_text.iter().cloned().chain(citation.parentheticals.iter()
        .filter(|part| part.kind == crate::ParentheticalKind::Court)
        .filter_map(|part| crate::metadata::read_court(&part.content).and_then(|reading| reading.court)))
}

/// (unnamed, precedence, form contradicted, year outside, variant, form unmatched, unverified): the lowest wins.
pub(super) type Score = (bool, usize, bool, bool, bool, bool, bool);

pub(crate) fn explicit_courts(citation: &Citation) -> Option<Vec<Court>> {
    let mut found: Option<Vec<Court>> = None;
    for surface in written_courts(citation) {
        let candidates = registry().courts_by_parenthetical(&surface);
        if candidates.is_empty() { continue; }
        if let Some(found) = &mut found {
            found.retain(|court| candidates.iter().any(|candidate| candidate.id() == court.id()));
        } else {
            found = Some(candidates);
        }
    }
    found
}

pub(crate) fn reporter_supports_court(reporter: Reporter, court: Court) -> bool {
    if !reporter.courts().is_empty() {
        return reporter.courts().iter().any(|id| id == court.id());
    }
    reporter.jurisdiction().is_none_or(|jurisdiction| {
        within(court.jurisdiction(), jurisdiction) || within(jurisdiction, court.jurisdiction())
    })
}

/// The reason a citation the registry places only in jurisdictions the reading leaves out carries; it is not read
/// ([`crate::Options::jurisdictions`]).
pub(crate) const NOT_READ: &str = "jurisdiction_not_read";

/// Marks a citation [`NOT_READ`] when the registry rows that could identify it are all of jurisdictions left out.
pub(super) fn mark_not_read<'a>(citation: &mut Citation, options: &crate::Options, jurisdictions: impl Iterator<Item = Option<&'a str>>) {
    let mut jurisdictions = jurisdictions.peekable();
    if jurisdictions.peek().is_some() && jurisdictions.all(|jurisdiction| !options.reads_jurisdiction(jurisdiction)) {
        citation.reasons.push(NOT_READ.to_owned());
    }
}

/// Select only a unique best reading. Equal-ranked meanings stay unresolved.
/// Scores exclude contradictory written courts before applying preferences.
pub(super) fn select(
    citation: &mut Citation,
    mut readings: Vec<crate::Interpretation>,
    scores: Vec<Option<Score>>,
    context: Option<&str>,
) -> Option<usize> {
    let best = scores.iter().flatten().min().copied();
    let winners = scores.iter().enumerate().filter(|(_, score)| score.is_some() && **score == best)
        .map(|(at, _)| at).collect::<Vec<_>>();
    let chosen = if let [only] = winners.as_slice() { Some(*only) } else { None };
    let count = readings.len();
    for (at, reading) in readings.iter_mut().enumerate() {
        reading.selected = chosen == Some(at);
        reading.reason = if scores[at].is_none() { match context {
            Some("explicit_court") => "court_conflict",
            Some("observed_alias") => "observed_alias_conflict",
            Some("citation_grammar") => "citation_form_conflict",
            _ => "jurisdiction_conflict",
        } }
            else if !reading.selected { "alternative" }
            else if scores[at].is_some_and(|score| !score.0) && scores.iter().flatten().any(|other| other.0) { "citation_form" }
            else if scores[at].is_some_and(|score|
                scores.iter().flatten().any(|other| other.1 > score.1)) { "jurisdiction_priority" }
            else if let Some(context) = context { context }
            else if count == 1 { "unique_match" }
            else if scores[at].is_some_and(|score| !score.2) && scores.iter().flatten().any(|other| other.1 == scores[at].unwrap().1 && other.2) { "citation_form" }
            else if scores[at].is_some_and(|(_, _, _, outside, _, _, _)| !outside)
                && scores.iter().flatten().any(|(_, _, _, outside, _, _, _)| *outside) {
                if reading.kind == "court" { "court_period" } else { "reporter_period" } }
            else { "citation_form" }.to_owned();
    }
    if count > 1 || chosen.is_none() {
        citation.interpretations.extend(readings);
    }
    if count > 0 && chosen.is_none() {
        citation.reasons.push("ambiguous_registry".to_owned());
    }
    chosen
}

pub(super) fn court_score(court: Court, surface: &str, reading: &Reading, neutral: bool,
    explicit: Option<&[Court]>, reporter: Option<Reporter>, options: &crate::Options) -> Option<Score> {
    if !options.reads_jurisdiction(Some(court.jurisdiction())) { return None; }
    if explicit.is_some_and(|written| !written.iter().any(|candidate| candidate.id() == court.id())) { return None; }
    if reporter.map_or_else(|| reading.jurisdiction.as_deref().is_some_and(|jurisdiction|
        !within(court.jurisdiction(), jurisdiction) && !within(jurisdiction, court.jurisdiction())),
        |reporter| !reporter_supports_court(reporter, court)) { return None; }
    // A neutral citation is written as its court's jurisdiction writes them: a Canadian one never brackets its year
    // ("2020 FCA 5"), a Commonwealth one does ("[2020] FCA 5"). Where the identifier is several courts' and one
    // of them writes the form, a court that does not is no reading of it, whatever the jurisdictions' order.
    let identifies = |court: Court| court.neutral().iter().any(|code| fold(code) == fold(surface));
    let writes = |court: Court| within(court.jurisdiction(), "ca") != reading.bracketed;
    if neutral && identifies(court) && !writes(court) && registry().courts_by_surface(surface).into_iter()
        .any(|other| other.id() != court.id() && identifies(other) && writes(other)) { return None; }
    // Where courts share an identifier ("NBBR" is the Court of Queen's Bench and, from 2022, the Court of King's
    // Bench), the one that sat in the citation's year reads it before one that did not.
    let year = year_of(&reading.fields);
    let outside = year.is_some_and(|year| !ran(court.start(), court.end(), year));
    Some((false, priority(Some(court.jurisdiction()), options), false, outside, neutral && !identifies(court),
        neutral && !writes(court), false))
}

pub(super) fn court_for(surface: &str, reading: &Reading, neutral: bool, citation: &mut Citation, options: &crate::Options) -> Option<Court> {
    let candidates = if neutral { registry().courts_by_surface(surface) } else {
        let mut candidates: Vec<Court> = Vec::new();
        for written in written_courts(citation) {
            for court in registry().courts_by_parenthetical(&written) {
                if !candidates.iter().any(|other| other.id() == court.id()) { candidates.push(court); }
            }
        }
        candidates
    };
    let reporter = reading.fields.reporter_id.as_deref()
        .and_then(|id| registry().reporters().iter().find(|reporter| reporter.id() == id));
    let explicit = explicit_courts(citation);
    if neutral { mark_not_read(citation, options, candidates.iter().map(|court| Some(court.jurisdiction()))); }
    let readings = candidates.iter().map(|court| crate::Interpretation {
        kind: "court".into(), id: court.id().to_owned(), canonical: court.neutral().first().map_or_else(|| surface.to_owned(), str::to_owned),
        jurisdiction: Some(court.jurisdiction().to_owned()), selected: false, reason: String::new(),
    }).collect();
    let mut scores = candidates.iter().map(|court| court_score(*court, surface, reading, neutral,
        explicit.as_deref(), reporter, options)).collect::<Vec<_>>();
    // A neutral citation names its court. A parenthetical after it that names none of its courts belongs to
    // another part of the reference ("274 NR 47, 2001 FCA 93 at para 43 (CA)") or names the case ("2015 FCA 95
    // (Martin)"); it does not unname the court.
    let mut context = explicit.as_ref().map(|_| "explicit_court");
    if neutral && explicit.is_some() && scores.iter().all(Option::is_none) {
        scores = candidates.iter().map(|court| court_score(*court, surface, reading, neutral, None, reporter, options)).collect();
        context = None;
    }
    // Nor does one after a report that names none of the courts its reporter reports ("(C.A.)", read only as US
    // courts, after "79 B.C.L.R. (2d) 360"): the court is unknown, not in doubt.
    if !neutral && reporter.is_some() && scores.iter().all(Option::is_none) { return None; }
    select(citation, readings, scores, context).map(|at| candidates[at])
}

fn source_match(canonical: &str, name: &str, editions: &[crate::SourceEdition]) -> bool {
    editions.iter().any(|edition| edition.short_name == canonical && edition.reporter.name == name)
}

pub(super) fn reporter_candidates(surface: &str, fields: &Fields) -> Vec<(Reporter, &'static str)> {
    let mut candidates = registry().reporters_by_surface(surface);
    for edition in fields.exact_editions.iter().chain(&fields.variation_editions) {
        for candidate in registry().reporters_by_surface(&edition.short_name) {
            if candidate.0.name().en == edition.reporter.name && !candidates.iter().any(|other|
                other.0.id() == candidate.0.id() && other.1 == candidate.1) {
                candidates.push(candidate);
            }
        }
    }
    candidates
}

/// `surface` without a trailing ordinal series ("SCLR (2d)" -> "SCLR"), or all of it where it has none.
pub(super) fn journal_base(surface: &str) -> &str {
    static SERIES: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let series = SERIES.get_or_init(|| legal_grammar::compile_rust_table_entry("classify.journal-series").unwrap());
    series.find(surface).map_or(surface, |found| &surface[..found.start()])
}

/// The one journal the registry knows by `surface` without its ordinal series, where it has a series.
pub(super) fn series_journal(surface: &str) -> Option<Journal> {
    let base = journal_base(surface);
    let journals = if base.len() < surface.len() { registry().journals_by_surface(base) } else { Default::default() };
    (journals.len() == 1).then(|| journals[0])
}

pub(super) fn journal_candidates(surface: &str, fields: &Fields) -> Vec<Journal> {
    let mut candidates = registry().journals_by_surface(surface);
    for edition in fields.exact_editions.iter().chain(&fields.variation_editions) {
        for journal in registry().journals_by_surface(&edition.short_name) {
            if journal.name() == Some(edition.reporter.name.as_str())
                && !candidates.iter().any(|other| other.id() == journal.id()) {
                candidates.push(journal);
            }
        }
    }
    candidates
}

/// Whether a reporter ran in `year`: from its first edition's start, where every edition gives one, to its last
/// edition's end, where every edition gives one.
pub(crate) fn holds_year(reporter: Reporter, year: u16) -> bool {
    let (start, end) = run(reporter);
    ran(start, end, year)
}

/// A reporter's run: from its first edition's start, where every edition gives one, to its last edition's end, where
/// every edition gives one.
fn run(reporter: Reporter) -> (Option<u16>, Option<u16>) {
    let editions = reporter.editions();
    (editions.iter().map(|edition| edition.start()).collect::<Option<Vec<_>>>().and_then(|starts| starts.into_iter().min()),
        editions.iter().map(|edition| edition.end()).collect::<Option<Vec<_>>>().and_then(|ends| ends.into_iter().max()))
}

/// The year a citation's fields give, as a number.
pub(super) fn year_of(fields: &Fields) -> Option<u16> {
    fields.year.as_deref().and_then(|year| year.parse().ok())
}

/// Whether a period from `start` to `end`, either open, holds `year`.
fn ran(start: Option<u16>, end: Option<u16>, year: u16) -> bool {
    start.is_none_or(|start| start <= year) && end.is_none_or(|end| year <= end)
}

/// Whether the citation's year rules out `canonical`, an edition of `reporter` ([`crate::Options::year_runs`]): the
/// edition had ended by that year, or, where the year is the volume, had not begun. A decision can be reported a year or
/// more after it was decided, never before, so a decision's year before an edition began rules nothing out. Only an
/// edition whose series the citation writes ("C.C.C. (3d)", "W.W.R. (N.S.)") speaks for itself: writers leave the series
/// out ("[1968] 1 C.C.C. 14" is the New Series, "(2004), 30 B.C.L.R. 103" the fourth) and keep an older name for a later
/// series ("[2007] 4 F.C. 3"), so otherwise, and where the edition gives no years, the reporter's run (all its
/// editions) does.
pub(super) fn year_contradicts(reporter: Reporter, canonical: &str, fields: &Fields) -> bool {
    let Some(year) = year_of(fields) else { return false };
    let is_volume = fields.volume.as_deref() == fields.year.as_deref();
    // A reporters-db reporter's series is always written ("F." is the first, "F.2d" the second), as the US grammars'
    // exact editions say.
    let written_series = reporter.source() == "reporters-db" && !fields.exact_editions.is_empty()
        || fields.reporter.as_deref().is_some_and(|written| {
        let written = fold(written);
        written.ends_with("ns") || written.chars().last().is_some_and(|last| last.is_ascii_digit())
            || ["2d", "3d", "4th", "5th", "6th", "7th", "8th", "2nd", "3rd"].iter().any(|series| written.ends_with(series))
    });
    let edition = reporter.editions().iter().find(|edition| edition.abbreviation() == canonical)
        .filter(|edition| written_series && (edition.start().is_some() || edition.end().is_some()));
    let (start, end) = match edition {
        Some(edition) => (edition.start(), edition.end()),
        None => run(reporter),
    };
    end.is_some_and(|end| year > end) || is_volume && start.is_some_and(|start| year < start)
}

/// Whether the citation's form rules out `canonical` as numbered by year: such a series is cited by its year in square
/// brackets before the volume ("[1950] P. 190"), so one without them (`bracketed`, as its key reads it) whose volume is
/// not its year ("465 P. 50 (1970)", "(1953), 253 P. 675", the Pacific Reporter) reads, among reporters the setting
/// ranks alike, another first. Writers put a decision's year in parentheses before their own series ("(1974), 1 S.C.R.
/// 729"), so it ranks after the setting.
fn year_form_contradicts(reporter: Reporter, canonical: &str, bracketed: bool, fields: &Fields) -> bool {
    // A run of years is read by its first ("(1877-78) 3 A.C. 193").
    let Some(year) = fields.year.as_deref().and_then(|year| year.get(..4)).and_then(|year| year.parse::<u16>().ok())
        else { return false };
    if bracketed || fields.volume.as_deref().is_none_or(|volume| volume == year.to_string()) { return false; }
    let periods: Vec<bool> = reporter.editions().iter().filter(|edition| edition.abbreviation() == canonical)
        .flat_map(|edition| edition.numbering().iter())
        .filter(|period| ran(period.start(), period.end(), year))
        .map(crate::registry::Numbering::year_volume).collect();
    if periods.is_empty() { reporter.year_volume() } else { periods.iter().all(|year_volume| *year_volume) }
}

/// Whether the reporters-db editions the US grammars name exactly speak for the citation: unless its year falls outside
/// every one of them ("(1926), 41 BR 412" is not the Bankruptcy Reporter, begun in 1979; "(1994), 122 A.L.R. 41" not
/// the American Law Reports' first series, ended in 1948).
pub(super) fn named_editions_hold(candidates: &[(Reporter, &str)], fields: &Fields) -> bool {
    let Some(year) = year_of(fields) else { return true };
    let mut named = candidates.iter().filter(|(reporter, canonical)| reporter.source() == "reporters-db"
        && source_match(canonical, reporter.name().en, &fields.exact_editions)).peekable();
    if named.peek().is_none() { return true; }
    !named.all(|(reporter, canonical)| reporter.editions().iter().find(|edition| edition.abbreviation() == *canonical)
        .is_some_and(|edition| !ran(edition.start(), edition.end(), year)))
}

pub(super) struct ReporterScoreContext<'a> {
    pub(super) surface: &'a str,
    pub(super) open: Option<&'a str>,
    pub(super) fields: &'a Fields,
    pub(super) jurisdiction: Option<&'a str>,
    pub(super) explicit: Option<&'a [Court]>,
    pub(super) observed: Option<Court>,
    pub(super) mirrored: bool,
    pub(super) editions_hold: bool,
    pub(super) bracketed: bool,
    pub(super) options: &'a crate::Options,
}

/// `mirrored`: a reporters-db row carries this reporter's identity, so the editions the US grammars read speak for it.
/// `editions_hold`: [`named_editions_hold`].
pub(super) fn reporter_score(reporter: Reporter, canonical: &str, ctx: &ReporterScoreContext<'_>) -> Option<Score> {
    let ReporterScoreContext {
        surface,
        open,
        fields,
        jurisdiction,
        explicit,
        observed,
        mirrored,
        editions_hold,
        bracketed,
        options,
    } = *ctx;
    let source_exact = !fields.exact_editions.is_empty();
    let source_captured = source_exact || !fields.variation_editions.is_empty();
    let exact = source_match(canonical, reporter.name().en, &fields.exact_editions);
    // The US grammars' editions come from reporters-db and so name only its reporters: they rule out the reporters-db
    // rows they do not name, and an authored reporter only where a reporters-db row carries its identity. An authored
    // reporter they cannot know ("[1961] B.R. 771", Quebec's King's Bench reports) is read by the setting, after the
    // edition they name while that edition holds the citation's year ("337 Or. 433" is the Oregon Reports, "465 P. 50
    // (1970)" the Pacific Reporter); a court the citation names, or a year, decides between them first.
    if source_exact && !exact && (reporter.source() == "reporters-db" || mirrored) { return None; }
    let unnamed = source_exact && !exact && editions_hold;
    if !source_exact && source_captured && reporter.source() == "reporters-db"
        && !source_match(canonical, reporter.name().en, &fields.variation_editions) { return None; }
    if jurisdiction.zip(reporter.jurisdiction()).is_some_and(|(written, candidate)|
        !within(written, candidate) && !within(candidate, written)) { return None; }
    if explicit.is_some_and(|courts| !courts.iter().any(|court| reporter_supports_court(reporter, *court))) { return None; }
    if observed.is_some_and(|court| !reporter_supports_court(reporter, court)) { return None; }
    if !options.reads_jurisdiction(reporter.jurisdiction()) { return None; }
    if options.year_runs && year_contradicts(reporter, canonical, fields) { return None; }
    let jurisdiction = reporter.jurisdiction().unwrap_or_default();
    let form_matches = match open {
        Some("(") => within(jurisdiction, "au"),
        Some(_) => !within(jurisdiction, "au") && !within(jurisdiction, "us"),
        None if surface.contains('.') => within(jurisdiction, "us"),
        None => !within(jurisdiction, "us"),
    };
    let outside_edition = year_of(fields).is_some_and(|year| {
        reporter.editions().iter().find(|edition| edition.abbreviation() == canonical)
            .is_some_and(|edition| !ran(edition.start(), edition.end(), year))
    });
    let variant = if !source_exact && reporter.source() == "reporters-db" && source_captured { true }
        else { fold(canonical) != fold(surface) };
    Some((unnamed, priority(reporter.jurisdiction(), options), year_form_contradicts(reporter, canonical, bracketed, fields),
        outside_edition, variant, !form_matches, !reporter.verified()))
}

pub(super) fn reporter_for(surface: &str, open: Option<&str>, fields: &Fields, jurisdiction: Option<&str>, citation: &mut Citation, options: &crate::Options) -> Option<(Reporter, String)> {
    // Custom source grammars can recognize spellings beyond a literal alias.
    // Their edition records identify candidates without parsing the text again.
    let candidates = reporter_candidates(surface, fields);
    mark_not_read(citation, options, candidates.iter().map(|(reporter, _)| reporter.jurisdiction()));
    let source_captured = !fields.exact_editions.is_empty() || !fields.variation_editions.is_empty();
    // A written court rules reporters out only where it is one of theirs: one the registry places with none of them
    // ("(C.A.)", read only as US courts, after "79 B.C.L.R. (2d) 360") says nothing of which it is.
    let explicit = explicit_courts(citation).filter(|courts| candidates.iter()
        .any(|(reporter, _)| courts.iter().any(|court| reporter_supports_court(*reporter, *court))));
    let observed = crate::aliases::observed_court(citation).filter(|court| {
        let supported = candidates.iter().any(|(reporter, _)| reporter_supports_court(*reporter, *court));
        if !supported { citation.reasons.push("observed_alias_conflict".to_owned()); }
        supported
    });
    let readings = candidates.iter().map(|(reporter, canonical)| crate::Interpretation {
        kind: "reporter".into(), id: reporter.id().to_owned(), canonical: (*canonical).to_owned(),
        jurisdiction: reporter.jurisdiction().map(str::to_owned), selected: false, reason: String::new(),
    }).collect();
    let editions_hold = named_editions_hold(&candidates, fields);
    let bracketed = open == Some("[") || citation.span.text.trim_start().starts_with('[');
    let mut scores = candidates.iter().map(|(reporter, canonical)| {
        let mirrored = candidates.iter().any(|(other, _)| other.source() == "reporters-db" && other.id() == reporter.id());
        let ctx = ReporterScoreContext {
            surface,
            open,
            fields,
            jurisdiction,
            explicit: explicit.as_deref(),
            observed,
            mirrored,
            editions_hold,
            bracketed,
            options,
        };
        reporter_score(*reporter, canonical, &ctx)
    }).collect::<Vec<_>>();
    // The citation's year is the text's own evidence and outranks the setting: a reporter whose run (all its editions)
    // does not hold it is no reading where another's does ("12 B.R. 45 (1981)" is not Quebec's King's Bench reports,
    // which ended in 1966).
    if let Some(year) = year_of(fields) {
        let held: Vec<bool> = candidates.iter().map(|(reporter, _)| holds_year(*reporter, year)).collect();
        if scores.iter().zip(&held).any(|(score, held)| score.is_some() && *held) {
            for (score, held) in scores.iter_mut().zip(&held) { if !held { *score = None; } }
        }
    }
    let by_year: Vec<String> = candidates.iter().filter(|(reporter, canonical)| options.year_runs
        && year_contradicts(*reporter, canonical, fields)).map(|(reporter, _)| reporter.id().to_owned()).collect();
    let chosen = select(citation, readings, scores, explicit.as_ref().map(|_| "explicit_court")
        .or(observed.map(|_| "observed_alias"))
        .or(source_captured.then_some("citation_grammar"))).map(|at| (candidates[at].0, candidates[at].1.to_owned()));
    for reading in citation.interpretations.iter_mut().filter(|reading| reading.kind == "reporter" && by_year.contains(&reading.id)) {
        reading.reason = "year_outside_run".to_owned();
    }
    chosen
}

pub(super) fn journal_score(entry: Journal, fields: &Fields, jurisdiction: Option<&str>, options: &crate::Options) -> Option<Score> {
    let source_exact = !fields.exact_editions.is_empty();
    let source_captured = source_exact || !fields.variation_editions.is_empty();
    let name = entry.name().unwrap_or("");
    let exact = source_match(entry.abbreviation(), name, &fields.exact_editions);
    if source_exact && !exact { return None; }
    if !source_exact && source_captured && entry.source() == "reporters-db"
        && !source_match(entry.abbreviation(), name, &fields.variation_editions) { return None; }
    if jurisdiction.zip(entry.jurisdiction()).is_some_and(|(written, candidate)|
        !within(written, candidate) && !within(candidate, written)) { return None; }
    if !options.reads_jurisdiction(entry.jurisdiction()) { return None; }
    // An article's year is its volume's ([`crate::Options::year_runs`]).
    if options.year_runs && year_of(fields).is_some_and(|year|
        !entry.holds(fields.volume.as_deref().and_then(|volume| volume.parse().ok()), year)) { return None; }
    Some((false, priority(entry.jurisdiction(), options), false, false,
        !source_exact && source_captured && entry.source() == "reporters-db", false, !entry.verified()))
}
