use super::Reading;
use crate::model::{Citation, Fields};
use crate::registry::{registry, Court, Journal, Reporter};
use legal_text::fold;

fn canonical_jurisdiction(code: &str) -> &str {
    match code { "sct" => "uk-sc", "nir" => "uk-ni", _ => code }
}

pub(super) fn within(jurisdiction: &str, parent: &str) -> bool {
    let (j, p) = (canonical_jurisdiction(jurisdiction), canonical_jurisdiction(parent));
    j == p || j.strip_prefix(p).is_some_and(|rest| rest.starts_with('-'))
}

pub(super) fn compatible_jurisdiction(a: &str, b: &str) -> bool { within(a, b) || within(b, a) }

pub(super) fn interpretation(kind: &str, id: &str, canonical: String, jurisdiction: Option<String>) -> crate::Interpretation {
    crate::Interpretation { kind: kind.into(), id: id.into(), canonical, jurisdiction, selected: false, reason: String::new() }
}

pub(super) fn priority(jurisdiction: Option<&str>, options: &crate::Options) -> usize {
    let fallback = options.jurisdiction_priority.len() * 2;
    let Some(jurisdiction) = jurisdiction else { return fallback; };
    let mut best = fallback;
    for (idx, preferred) in options.jurisdiction_priority.iter().enumerate() {
        if within(jurisdiction, preferred) { return idx * 2; }
        if best == fallback && within(preferred, jurisdiction) { best = idx * 2 + 1; }
    }
    best
}

/// Intersect written court surfaces (contradictory evidence yields empty slice).
pub(super) fn written_courts(citation: &Citation) -> impl Iterator<Item = String> + '_ {
    citation.fields.court_text.iter().cloned().chain(citation.parentheticals.iter()
        .filter(|part| part.kind == crate::ParentheticalKind::Court)
        .filter_map(|part| crate::metadata::read_court(&part.content).and_then(|reading| reading.court)))
}

/// (unnamed, precedence, form contradicted, year outside, variant, form unmatched, unverified): the lowest wins.
pub(super) type Score = (bool, usize, bool, bool, bool, bool, bool);

#[derive(Default)]
pub(super) struct ExplicitCourts {
    common_multi: Option<Vec<Court>>,
    pub entries: Vec<(String, Vec<Court>)>,
}

impl ExplicitCourts {
    pub(crate) fn common(&self) -> Option<&[Court]> {
        self.common_multi.as_deref().or_else(|| (self.entries.len() == 1).then(|| self.entries[0].1.as_slice()))
    }
}

pub(super) fn explicit_courts_info(citation: &Citation) -> ExplicitCourts {
    if citation.fields.court_text.is_none()
        && !citation.parentheticals.iter().any(|part| part.kind == crate::ParentheticalKind::Court)
    { return ExplicitCourts::default(); }
    let mut found: Option<Vec<Court>> = None;
    let mut entries: Vec<(String, Vec<Court>)> = Vec::new();
    for surface in written_courts(citation) {
        let candidates = registry().courts_by_parenthetical(&surface);
        if candidates.is_empty() { continue; }
        if !entries.is_empty() {
            found.get_or_insert_with(|| entries[0].1.clone())
                .retain(|court| candidates.iter().any(|c| c.id() == court.id()));
        }
        entries.push((surface, candidates));
    }
    ExplicitCourts { common_multi: found, entries }
}

pub(crate) fn explicit_courts(citation: &Citation) -> Option<Vec<Court>> {
    explicit_courts_info(citation).common().map(<[Court]>::to_vec)
}

pub(crate) fn reporter_supports_court(reporter: Reporter, court: Court) -> bool {
    if !reporter.courts().is_empty() { return reporter.courts().iter().any(|id| id == court.id()); }
    reporter.jurisdiction().is_none_or(|jurisdiction| compatible_jurisdiction(court.jurisdiction(), jurisdiction))
}

pub(crate) const NOT_READ: &str = "jurisdiction_not_read";

pub(super) fn mark_not_read<'a>(citation: &mut Citation, options: &crate::Options, jurisdictions: impl Iterator<Item = Option<&'a str>>) {
    let mut jurisdictions = jurisdictions.peekable();
    if jurisdictions.peek().is_some() && jurisdictions.all(|jurisdiction| !options.reads_jurisdiction(jurisdiction)) {
        citation.reasons.push(NOT_READ.to_owned());
    }
}

pub(super) fn choose_one<T: Copy>(
    candidates: &[T], citation: &mut Citation, context: Option<&str>,
    score: impl Fn(T) -> Option<Score>, to_interp: impl Fn(T) -> crate::Interpretation,
) -> Option<T> {
    if let [only] = candidates { return score(*only).map(|_| *only); }
    let readings = candidates.iter().copied().map(to_interp).collect();
    let scores = candidates.iter().copied().map(score).collect();
    select(citation, readings, scores, context).map(|at| candidates[at])
}

/// Select only a unique best reading; equal-ranked meanings stay unresolved.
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
        let s = scores[at];
        reading.reason = if s.is_none() { match context {
            Some("explicit_court") => "court_conflict",
            Some("observed_alias") => "observed_alias_conflict",
            _ => "jurisdiction_conflict",
        } } else if !reading.selected { "alternative" }
            else if s.is_some_and(|x| !x.0) && scores.iter().flatten().any(|o| o.0) { "citation_form" }
            else if s.is_some_and(|x| scores.iter().flatten().any(|o| o.1 > x.1)) { "jurisdiction_priority" }
            else if let Some(context) = context { context } else if count == 1 { "unique_match" }
            else if s.is_some_and(|x| !x.2 && scores.iter().flatten().any(|o| o.1 == x.1 && o.2)) { "citation_form" }
            else if s.is_some_and(|x| !x.3) && scores.iter().flatten().any(|o| o.3) {
                if reading.kind == "court" { "court_period" } else { "reporter_period" }
            } else { "citation_form" }.to_owned();
    }
    if count > 1 || chosen.is_none() { citation.interpretations.extend(readings); }
    if count > 0 && chosen.is_none() { citation.reasons.push("ambiguous_registry".to_owned()); }
    chosen
}

pub(super) fn court_score(court: Court, surface: &str, reading: &Reading, neutral: bool,
    explicit: Option<&[Court]>, reporter: Option<Reporter>, options: &crate::Options) -> Option<Score> {
    if !options.reads_jurisdiction(Some(court.jurisdiction())) { return None; }
    if explicit.is_some_and(|written| !written.contains(&court)) { return None; }
    if reporter.map_or_else(
        || reading.jurisdiction.as_deref().is_some_and(|j| !compatible_jurisdiction(court.jurisdiction(), j)),
        |reporter| !reporter_supports_court(reporter, court),
    ) { return None; }
    let identifies = |court: Court| court.neutral().iter().any(|code| fold(code) == fold(surface));
    let writes = |court: Court| within(court.jurisdiction(), "ca") != reading.bracketed;
    if neutral && identifies(court) && !writes(court) && registry().any_court_by_surface(surface,
        |other| other.id() != court.id() && identifies(other) && writes(other)) { return None; }
    let year = year_of(&reading.fields);
    let outside = year.is_some_and(|year| !ran(court.start(), court.end(), year));
    Some((false, priority(Some(court.jurisdiction()), options), false, outside, neutral && !identifies(court),
        neutral && !writes(court), false))
}

pub(super) fn court_for(
    surface: &str, reading: &Reading, neutral: bool,
    citation: &mut Citation, options: &crate::Options, courts: &ExplicitCourts,
) -> Option<Court> {
    let explicit = courts.common();
    let owned_candidates: Vec<Court>;
    let candidates: &[Court] = if neutral {
        owned_candidates = registry().courts_by_surface(surface);
        &owned_candidates
    } else if let Some(only) = match courts.entries.as_slice() {
        [(_, only)] if !only.iter().enumerate().any(|(i, c)| only[i + 1..].contains(c)) => Some(only.as_slice()),
        _ => None,
    } {
        only
    } else {
        let mut deduped: Vec<Court> = Vec::new();
        for (_, group) in &courts.entries {
            for &c in group { if !deduped.contains(&c) { deduped.push(c); } }
        }
        owned_candidates = deduped;
        &owned_candidates
    };
    let explicit_for_score = (neutral || courts.entries.len() > 1).then_some(explicit).flatten();
    let reporter = reading.fields.reporter_id.as_deref().and_then(|id| registry().reporter(id));
    if neutral { mark_not_read(citation, options, candidates.iter().map(|court| Some(court.jurisdiction()))); }
    let score_with = |exp| candidates.iter().map(move |&c| court_score(c, surface, reading, neutral, exp, reporter, options));
    if let [only] = candidates {
        if court_score(*only, surface, reading, neutral, explicit_for_score, reporter, options).is_some()
            || (neutral && explicit.is_some() && court_score(*only, surface, reading, neutral, None, reporter, options).is_some())
        { return Some(*only); }
        if !neutral && reporter.is_some() { return None; }
    }
    let mut scores: Vec<_> = score_with(explicit_for_score).collect();
    // Ignore an explicit court parenthetical after a neutral or reporter citation if it matches none of its courts.
    let mut context = explicit.map(|_| "explicit_court");
    if neutral && explicit.is_some() && scores.iter().all(Option::is_none) {
        scores = score_with(None).collect();
        context = None;
    }
    if !neutral && reporter.is_some() && scores.iter().all(Option::is_none) { return None; }
    let readings = candidates.iter().map(|court| interpretation(
        "court", court.id(),
        court.neutral().first().map_or_else(|| surface.to_owned(), str::to_owned),
        Some(court.jurisdiction().to_owned()),
    )).collect();
    select(citation, readings, scores, context).map(|at| candidates[at])
}

/// `surface` without a trailing ordinal series ("SCLR (2d)" -> "SCLR"), or all of it where it has none.
pub(super) fn journal_base(surface: &str) -> &str {
    if !surface.as_bytes().last().is_some_and(|&b| b == b')' || b.is_ascii_digit() || matches!(b, b'S' | b's' | b'd' | b'h')) {
        return surface;
    }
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

pub(crate) fn holds_year(reporter: Reporter, year: u16) -> bool {
    let (start, end) = run(reporter);
    ran(start, end, year)
}

fn run(reporter: Reporter) -> (Option<u16>, Option<u16>) {
    let editions = reporter.editions();
    if editions.is_empty() { return (None, None); }
    let (mut min_start, mut max_end) = (Some(u16::MAX), Some(0));
    for ed in editions.iter() {
        min_start = min_start.zip(ed.start()).map(|(a, b)| a.min(b));
        max_end = max_end.zip(ed.end()).map(|(a, b)| a.max(b));
    }
    (min_start, max_end)
}

pub(super) fn year_of(fields: &Fields) -> Option<u16> { fields.year.as_deref().and_then(|year| year.parse().ok()) }

fn ran(start: Option<u16>, end: Option<u16>, year: u16) -> bool {
    start.is_none_or(|start| start <= year) && end.is_none_or(|end| year <= end)
}

/// Whether the citation's year rules out `canonical` ([`crate::Options::year_runs`]).
fn surface_has_written_series(fields: &Fields) -> bool {
    fields.reporter.as_deref().is_some_and(|written| {
        if written.is_ascii() {
            let last_alnum = written.bytes().rfind(u8::is_ascii_alphanumeric);
            last_alnum.is_some_and(|b| b.is_ascii_digit()) || {
                let mut buf = [0u8; 4];
                let mut n = 0usize;
                for &b in written.as_bytes().iter().rev() {
                    if b.is_ascii_alphanumeric() {
                        if n < 4 { buf[3 - n] = b.to_ascii_lowercase(); }
                        n += 1;
                    }
                }
                (n >= 2 && &buf[2..] == b"ns") || (n >= 2 && matches!(&buf[2..], b"2d" | b"3d"))
                    || (n >= 3 && matches!(&buf[1..], b"4th" | b"5th" | b"6th" | b"7th" | b"8th" | b"2nd" | b"3rd"))
            }
        } else {
            let written = fold(written);
            written.ends_with("ns") || written.chars().last().is_some_and(|last| last.is_ascii_digit())
                || ["2d", "3d", "4th", "5th", "6th", "7th", "8th", "2nd", "3rd"].iter().any(|series| written.ends_with(series))
        }
    })
}

fn year_contradicts_with(
    reporter: Reporter,
    edition: Option<crate::registry::Edition>,
    year: Option<u16>,
    written_series: bool,
    fields: &Fields,
) -> bool {
    let Some(year) = year else { return false };
    let is_volume = fields.volume.as_deref() == fields.year.as_deref();
    let edition = edition.filter(|ed| (written_series || reporter.jurisdiction() == Some("us")) && (ed.start().is_some() || ed.end().is_some()));
    let (start, end) = match edition {
        Some(edition) => (edition.start(), edition.end()),
        None => run(reporter),
    };
    end.is_some_and(|end| year > end) || is_volume && start.is_some_and(|start| year < start)
}

/// Whether the citation's form rules out `canonical` as numbered by year.
fn year_form_contradicts_with(
    reporter: Reporter,
    edition: Option<crate::registry::Edition>,
    bracketed: bool,
    fields: &Fields,
) -> bool {
    // A run of years is read by its first ("(1877-78) 3 A.C. 193").
    let Some(year) = fields.year.as_deref().and_then(|year| year.get(..4)).and_then(|year| year.parse::<u16>().ok())
        else { return false };
    if bracketed || fields.volume.as_deref().is_none_or(|volume| volume.parse::<u16>().ok() == Some(year)) { return false; }
    let (mut any_period, mut all_year_vol) = (false, true);
    if let Some(edition) = edition {
        for period in edition.numbering().iter().filter(|period| ran(period.start(), period.end(), year)) {
            any_period = true;
            if !period.year_volume() { all_year_vol = false; break; }
        }
    }
    if !any_period { reporter.year_volume() } else { all_year_vol }
}

pub(super) struct ReporterScoreContext<'a> {
    pub(super) surface: &'a str,
    pub(super) open: Option<&'a str>,
    pub(super) fields: &'a Fields,
    pub(super) jurisdiction: Option<&'a str>,
    pub(super) explicit: Option<&'a [Court]>,
    pub(super) observed: Option<Court>,
    pub(super) bracketed: bool,
    pub(super) options: &'a crate::Options,
}

fn fold_eq(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        let ia = a.bytes().filter(u8::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase());
        let ib = b.bytes().filter(u8::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase());
        ia.eq(ib)
    } else { fold(a) == fold(b) }
}

pub(super) fn reporter_score(reporter: Reporter, canonical: &str, ctx: &ReporterScoreContext<'_>) -> Option<Score> {
    let ReporterScoreContext { surface, open, fields, jurisdiction,
        explicit, observed, bracketed, options } = *ctx;
    if !options.reads_jurisdiction(reporter.jurisdiction()) { return None; }
    if jurisdiction.zip(reporter.jurisdiction()).is_some_and(|(w, c)| !compatible_jurisdiction(w, c)) { return None; }
    if explicit.is_some_and(|courts| !courts.iter().any(|court| reporter_supports_court(reporter, *court))) { return None; }
    if observed.is_some_and(|court| !reporter_supports_court(reporter, court)) { return None; }
    let year = year_of(fields);
    let edition = reporter.editions().iter().find(|edition| edition.abbreviation() == canonical);
    if options.year_runs && year_contradicts_with(reporter, edition, year, surface_has_written_series(fields), fields) { return None; }
    // Prefer an exact dotted reporter to its undotted homonym when no year brackets are present.
    let variant = !fold_eq(canonical, surface);
    let punctuation_mismatch = open.is_none() && surface.contains('.') && (variant || !canonical.contains('.'));
    let jurisdiction = reporter.jurisdiction().unwrap_or_default();
    let form_matches = match open {
        Some("(") => within(jurisdiction, "au"),
        Some(_) => !within(jurisdiction, "au") && !within(jurisdiction, "us"),
        None if surface.contains('.') => within(jurisdiction, "us"),
        None => !within(jurisdiction, "us"),
    };
    let outside_edition = year.is_some_and(|y| edition.is_some_and(|e| !ran(e.start(), e.end(), y)));
    Some((punctuation_mismatch, priority(reporter.jurisdiction(), options), year_form_contradicts_with(reporter, edition, bracketed, fields),
        outside_edition, variant, !form_matches, !reporter.verified()))
}

pub(super) fn reporter_for(
    surface: &str, open: Option<&str>, fields: &Fields, jurisdiction: Option<&str>,
    citation: &mut Citation, options: &crate::Options, precomputed_explicit: Option<&[Court]>,
) -> (Option<(Reporter, String)>, Option<crate::registry::Court>) {
    let mut run = registry().surface_reporter_run(surface);
    let (one, many);
    let candidates: &[_] = if run.len() == 1 { one = [run.next().unwrap()]; &one } else { many = run.collect::<Vec<_>>(); &many };
    mark_not_read(citation, options, candidates.iter().map(|(r, _)| r.jurisdiction()));
    let explicit = precomputed_explicit.filter(|courts| candidates.iter()
        .any(|(r, _)| courts.iter().any(|c| reporter_supports_court(*r, *c))));
    let ca_possible = options.reads_jurisdiction(Some("ca")) && (candidates.is_empty()
            || candidates.iter().any(|(reporter, _)| reporter.jurisdiction().is_none_or(|j| within(j, "ca"))));
    let observed = ca_possible.then(|| crate::aliases::observed_court(citation)).flatten().filter(|court| {
        let supported = candidates.iter().any(|(reporter, _)| reporter_supports_court(*reporter, *court));
        if !supported { citation.reasons.push("observed_alias_conflict".to_owned()); }
        supported});
    let ctx = ReporterScoreContext {
        surface, open, fields, jurisdiction, explicit, observed, options,
        bracketed: open == Some("[") || citation.span.text.trim_start().starts_with('['),
    };
    if let [(reporter, canonical)] = candidates {
        if reporter_score(*reporter, canonical, &ctx).is_some() {
            return (Some((*reporter, (*canonical).to_owned())), observed);
        }
    }
    let readings = candidates.iter().map(|(reporter, canonical)| interpretation(
        "reporter", reporter.id(), (*canonical).to_owned(), reporter.jurisdiction().map(str::to_owned),
    )).collect();
    let mut scores = candidates.iter().map(|(r, can)| reporter_score(*r, can, &ctx)).collect::<Vec<_>>();
    // Among multiple matching reporters, prefer those whose run holds the citation year.
    if scores.iter().filter(|s| s.is_some()).count() > 1 {
        if let Some(year) = year_of(fields) {
            let held: Vec<bool> = candidates.iter().map(|(reporter, _)| holds_year(*reporter, year)).collect();
            if scores.iter().zip(&held).any(|(score, held)| score.is_some() && *held) {
                for (score, held) in scores.iter_mut().zip(&held) { if !held { *score = None; } }
            }
        }
    }
    let chosen = select(citation, readings, scores, explicit.as_ref().map(|_| "explicit_court")
        .or(observed.map(|_| "observed_alias"))).map(|at| (candidates[at].0, candidates[at].1.to_owned()));
    if options.year_runs && (candidates.len() > 1 || chosen.is_none()) {
        let year = year_of(fields);
        let written_series = surface_has_written_series(fields);
        for reading in citation.interpretations.iter_mut().filter(|reading| reading.kind == "reporter") {
            if candidates.iter().any(|(reporter, canonical)| {
                reporter.id() == reading.id
                    && year_contradicts_with(*reporter, reporter.editions().iter().find(|e| e.abbreviation() == *canonical), year, written_series, fields)
            }) { reading.reason = "year_outside_run".to_owned(); }
        }
    }
    (chosen, observed)
}

pub(super) fn journal_score(entry: Journal, fields: &Fields, jurisdiction: Option<&str>, options: &crate::Options) -> Option<Score> {
    if !options.reads_jurisdiction(entry.jurisdiction()) { return None; }
    if jurisdiction.zip(entry.jurisdiction()).is_some_and(|(w, c)| !compatible_jurisdiction(w, c)) { return None; }
    // An article's year is its volume's ([`crate::Options::year_runs`]).
    if options.year_runs && year_of(fields).is_some_and(|year|
        !entry.holds(fields.volume.as_deref().and_then(|volume| volume.parse().ok()), year)) { return None; }
    Some((false, priority(entry.jurisdiction(), options), false, false, false, false, !entry.verified()))
}
