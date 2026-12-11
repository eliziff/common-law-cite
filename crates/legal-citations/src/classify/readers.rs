use super::candidates::holds_year;
use super::{
    Reading, BOOK, BRACKETED, CANLII, COLON, COMMONWEALTH_PARLIAMENTARY, COURT_FILE,
    DATED, EMPLOYMENT_TRIBUNAL, FRENCH_REPORTER, FRENCH_SERIES, GAZETTE, INSTRUMENT_KIND, NEUTRAL,
    NUMBERLESS, PARENTHESIZED, PARLIAMENTARY, ROUTING, STATUTE, STATUTE_TITLED, TRIBUNAL,
    UNREPORTED,
};
use crate::find::{linear_form, secondary_form, JOURNAL_CUE};
use crate::model::{Authority, Fields, Format};
use crate::registry::registry;
use legal_grammar::CompiledEcmascriptGrammar;
use legal_text::fold;
use regex::Captures;

fn whole<'t>(pattern: &CompiledEcmascriptGrammar, core: &'t str) -> Option<Captures<'t>> {
    let matched = pattern.find(core)?;
    (matched.start() == 0 && matched.end() == core.len())
        .then(|| pattern.captures(core))
        .flatten()
}

fn group(captures: &Captures<'_>, name: &str) -> Option<String> {
    captures
        .name(name)
        .map(|value| value.as_str().trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn fancy_group(captures: &legal_grammar::GrammarCaptures<'_>, name: &str) -> Option<String> {
    captures
        .name(name)
        .map(|value| value.as_str().trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The last four-digit year in `value`.
fn last_year(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    (0..bytes.len().saturating_sub(3))
        .rev()
        .find(|&at| {
            bytes[at..at + 4].iter().all(u8::is_ascii_digit)
                && !bytes.get(at + 4).is_some_and(u8::is_ascii_digit)
                && (at == 0 || !bytes[at - 1].is_ascii_digit())
        })
        .map(|at| value[at..at + 4].to_owned())
}

pub(super) fn neutral(core: &str) -> Option<Reading> {
    for (entry, pattern, bracketed) in [
        ("cite.neutral.tribunal", &*TRIBUNAL, false),
        ("cite.neutral.bracketed", &*BRACKETED, true),
        ("cite.neutral.colon", &*COLON, false),
        ("cite.neutral", &*NEUTRAL, false),
        ("cite.neutral.parenthesized", &*PARENTHESIZED, false),
    ] {
        let Some(captures) = whole(pattern, core) else {
            continue;
        };
        let mut surface = group(&captures, "court")?;
        if surface.eq_ignore_ascii_case("ISSN")
            || surface.eq_ignore_ascii_case("ISBN")
            || surface.eq_ignore_ascii_case("ISMN")
        {
            return None;
        }
        // A year written in parentheses, as a report's is, or with colons ("2023:DHC:4512"), leaves only
        // CanLII's or a registered court's identifier a decision.
        if entry == "cite.neutral.parenthesized" || entry == "cite.neutral.colon" {
            if entry == "cite.neutral.parenthesized" && surface == "CanLII" {
                return Some(canlii_reading(group(&captures, "year"), group(&captures, "num")));
            }
            if !registry().has_court_surface(&surface) {
                return None;
            }
        }
        if let Some(division) = group(&captures, "division") {
            let divided = format!("{surface} {division}");
            if registry().has_court_surface(&divided) {
                surface = divided;
            }
        }
        // A year followed by a known reporter (2001 DTC 5123) is not an
        // invented court identifier. Actual court/reporter collisions retain
        // the neutral grammar and are handled by their contextual readings.
        if !registry().has_court_surface(&surface) && verified_publication(&surface) != (false, false)
        {
            return None;
        }
        let canonical = legal_grammar::canonical_group(entry, "court", &surface);
        let written = legal_grammar::canonical_group(entry, "court", "")
            .map(|_| surface.to_lowercase().replace('.', ""));
        let mut reading = Reading::new(Authority::Case, Some(Format::Neutral), "neutral_grammar");
        // The grammar maps only the French identifiers onto their English
        // counterparts (CSC -> scc, Trib conc -> comp trib).
        if canonical.is_some() && canonical != written && entry != "cite.neutral.bracketed" {
            reading.language = Some("fr");
        }
        reading.fields.year = group(&captures, "year");
        reading.fields.number = group(&captures, "num");
        reading.fields.series = Some(surface.clone());
        reading.court = Some(surface);
        reading.bracketed = bracketed;
        return Some(reading);
    }
    None
}

/// Whether the registry knows a verified reporter, and a verified journal, written `surface`.
fn verified_publication(surface: &str) -> (bool, bool) {
    (registry().any_reporter_by_surface(surface, |reporter, _| reporter.verified()),
        registry().any_journal_by_surface(surface, |journal| journal.verified()))
}

fn canlii(core: &str) -> Option<Reading> {
    let captures = whole(&CANLII, core)?;
    Some(canlii_reading(group(&captures, "year"), group(&captures, "number")))
}

fn canlii_reading(year: Option<String>, number: Option<String>) -> Reading {
    let mut reading = Reading::new(Authority::Case, Some(Format::CanLii), "canlii_grammar");
    reading.fields.year = year;
    reading.fields.number = number;
    reading.fields.reporter = Some("CanLII".to_owned());
    reading
}

fn database(core: &str) -> Option<Reading> {
    let captures = whole(linear_form("cite.database"), core)?;
    let mut reading = Reading::new(Authority::Case, Some(Format::Database), "database_grammar");
    let fields = &mut reading.fields;
    if let Some(service) = group(&captures, "service") {
        fields.year = group(&captures, "year");
        fields.reporter = Some(service);
        fields.number = group(&captures, "number");
    } else if let Some(service) = group(&captures, "ql_service") {
        fields.year = group(&captures, "ql_year");
        fields.reporter = Some(service);
        fields.number = group(&captures, "ql_number");
        reading.bracketed = true;
    } else if let Some(service) = group(&captures, "soquij") {
        let number = group(&captures, "soquij_number")?;
        fields.year = number.get(..4).map(str::to_owned);
        fields.reporter = Some(service);
        fields.number = Some(number);
        reading.language = Some("fr");
    } else if let Some(court) = group(&captures, "manu_court") {
        fields.year = group(&captures, "manu_year");
        fields.reporter = Some("MANU".to_owned());
        fields.number = group(&captures, "manu_number");
        fields.court_text = Some(court);
        reading.jurisdiction = Some("in".to_owned());
    } else if let Some(ecli) = group(&captures, "ecli") {
        fields.year = group(&captures, "ecli_year");
        fields.reporter = Some("ECLI".to_owned());
        fields.number = Some(ecli);
        reading.jurisdiction = Some("int".to_owned());
    } else if let Some(eklr) = group(&captures, "eklr") {
        fields.year = group(&captures, "eklr_year");
        fields.reporter = Some(eklr);
        reading.bracketed = true;
        reading.jurisdiction = Some("ke".to_owned());
    } else if let Some(gr) = group(&captures, "ph_gr") {
        fields.docket = Some(gr.clone());
        fields.reporter = Some("G.R.".to_owned());
        fields.number = gr.split_whitespace().last().map(str::to_owned);
        reading.jurisdiction = Some("ph".to_owned());
    } else {
        fields.reporter = Some("AZ".to_owned());
        fields.number = group(&captures, "azimut_number");
        reading.language = Some("fr");
    }
    Some(reading)
}

fn treaty(core: &str) -> Option<Reading> {
    let captures = whole(linear_form("cite.treaty"), core)?;
    let mut reading = Reading::new(Authority::Treaty, Some(Format::Publication), "treaty_grammar");
    let fields = &mut reading.fields;
    if let Some(series) = group(&captures, "series") {
        fields.volume = group(&captures, "volume");
        fields.page = group(&captures, "page");
        fields.series = Some(series);
    } else if let Some(series) = group(&captures, "ts_series") {
        fields.year = group(&captures, "ts_year");
        fields.number = group(&captures, "ts_number");
        fields.series = Some(series);
    } else if let Some(tias) = group(&captures, "tias") {
        fields.series = Some(tias);
        fields.number = group(&captures, "tias_number");
    } else {
        fields.series = group(&captures, "ets");
        fields.number = group(&captures, "ets_number");
    }
    let series = fields.series.as_deref().map(fold).unwrap_or_default();
    if matches!(series.as_str(), "rtnu" | "rtcan" | "ste" | "stce") {
        reading.language = Some("fr");
    }
    Some(reading)
}

fn unreported(core: &str) -> Option<Reading> {
    let captures = whole(&UNREPORTED, core)?;
    let mut reading = Reading::new(Authority::Case, Some(Format::Docket), "unreported_grammar");
    reading.fields.year = group(&captures, "year")
        .or_else(|| group(&captures, "bare_year"))
        .or_else(|| group(&captures, "hr_year"));
    reading.fields.month = group(&captures, "month").or_else(|| group(&captures, "bare_month"));
    reading.fields.day = group(&captures, "day").or_else(|| group(&captures, "bare_day"));
    reading.fields.place = group(&captures, "place").or_else(|| group(&captures, "city"));
    reading.fields.docket = group(&captures, "docket")
        .or_else(|| group(&captures, "fed_docket"))
        .or_else(|| group(&captures, "city_docket"));
    reading.court = group(&captures, "court")
        .or_else(|| group(&captures, "court_after"))
        .or_else(|| group(&captures, "court_code"))
        .or_else(|| group(&captures, "bare_court"))
        .or_else(|| group(&captures, "city_court"))
        .or_else(|| group(&captures, "hr_court"));
    Some(reading)
}

/// A neutral citation written without its decision number: a registered court's year, an unreported decision.
fn numberless(core: &str) -> Option<Reading> {
    let captures = whole(&NUMBERLESS, core)?;
    let surface = group(&captures, "court")?;
    let registry = registry();
    if !registry.has_court_surface(&surface) || verified_publication(&surface) != (false, false) {
        return None;
    }
    let mut reading = Reading::new(Authority::Case, Some(Format::Docket), "unreported_grammar");
    reading.fields.year = group(&captures, "year");
    reading.court = Some(surface);
    Some(reading)
}

pub(crate) fn is_command_paper(text: &str) -> bool {
    COMMONWEALTH_PARLIAMENTARY.captures(text).is_some_and(|captures|
        captures.name("command_series").is_some() && captures.get(0).is_some_and(|whole| whole.len() == text.len()))
}

fn parliamentary(core: &str) -> Option<Reading> {
    if let Some(captures) = whole(&COMMONWEALTH_PARLIAMENTARY, core) {
        let debate = ["house", "au_record", "nz_record"]
            .iter()
            .any(|name| captures.name(name).is_some());
        let mut reading = if debate {
            Reading::new(Authority::Debate, Some(Format::Publication), "westminster_grammar")
        } else {
            Reading::new(Authority::ParliamentaryPaper, Some(Format::Publication), "westminster_grammar")
        };
        let fields = &mut reading.fields;
        fields.body = group(&captures, "house").or_else(|| group(&captures, "chamber")).or_else(|| group(&captures, "paper_house"));
        fields.volume = group(&captures, "volume").or_else(|| group(&captures, "nz_volume"));
        fields.page = group(&captures, "column").or_else(|| group(&captures, "nz_page"));
        fields.series = group(&captures, "command_series").or_else(|| group(&captures, "nz_record"));
        fields.number = group(&captures, "command_number").or_else(|| group(&captures, "paper_number"));
        fields.session = group(&captures, "paper_session");
        fields.year = group(&captures, "command_year")
            .or_else(|| group(&captures, "sitting").as_deref().and_then(last_year))
            .or_else(|| group(&captures, "au_sitting").as_deref().and_then(last_year));
        return Some(reading);
    }
    let captures = whole(&PARLIAMENTARY, core)?;
    if let Some(bill) = group(&captures, "bill") {
        let mut reading = Reading::new(Authority::Bill, Some(Format::Publication), "parliamentary_grammar");
        let number = bill
            .split(',')
            .next()
            .and_then(|head| head.split_whitespace().nth(1))
            .map(str::to_owned);
        reading.fields.bill = number;
        return Some(reading);
    }
    if let Some(committee) = group(&captures, "committee") {
        let mut reading = Reading::new(Authority::ParliamentaryPaper, Some(Format::Publication), "parliamentary_grammar");
        reading.fields.body = Some(committee);
        reading.fields.year = group(&captures, "committee_sitting").as_deref().and_then(last_year);
        return Some(reading);
    }
    if let Some(official_record) = group(&captures, "official_record") {
        if let Some(short_bill) = group(&captures, "short_bill") {
        let mut reading = Reading::new(Authority::Bill, Some(Format::Publication), "parliamentary_grammar");
        reading.fields.bill = short_bill.split(',').next().map(str::trim).map(str::to_owned);
        reading.fields.year = last_year(&short_bill);
        return Some(reading);
    }
    let mut reading = Reading::new(Authority::Debate, Some(Format::Publication), "parliamentary_grammar");
        reading.fields.body = Some(official_record);
        reading.fields.year = group(&captures, "official_sitting").as_deref().and_then(last_year);
        return Some(reading);
    }
    if let Some(short_bill) = group(&captures, "short_bill") {
        let mut reading = Reading::new(Authority::Bill, Some(Format::Publication), "parliamentary_grammar");
        reading.fields.bill = short_bill.split(',').next().map(str::trim).map(str::to_owned);
        reading.fields.year = last_year(&short_bill);
        return Some(reading);
    }
    let mut reading = Reading::new(Authority::Debate, Some(Format::Publication), "parliamentary_grammar");
    let body = format!(
        "{}{}",
        captures.name("body").map_or("", |value| value.as_str()),
        captures.name("record").map_or("", |value| value.as_str())
    );
    reading.fields.body = Some(body.trim().to_owned());
    reading.fields.session = group(&captures, "session");
    reading.fields.year = group(&captures, "sitting").as_deref().and_then(last_year);
    Some(reading)
}

/// `[2016] 1 SCR 631`, `(1992) 175 CLR 1`, `410 U.S. 113`, `123 F.3d at 456`,
/// and the journals written the same way (`(2019) 97 Can Bar Rev 1`).
fn reported_from_parts(captures: &Captures<'_>, journal: bool) -> Option<Reading> {
    let fields = Fields {
        reporter: Some(group(captures, "reporter")?),
        year: group(captures, "year"),
        volume: group(captures, "volume"),
        page: group(captures, "page"),
        ..Fields::default()
    };
    Some(reported_fields(fields, journal, false, group(captures, "open"),
        captures.name("at").map(|matched| matched.start())))
}

/// Classify fields captured by a reporter grammar without parsing its core again. `issued`: the citation writes an
/// issue after its volume ("(2016) 54:2 Alta L R 383"), which a journal has and a report does not.
pub(crate) fn reported_fields(
    fields: Fields, journal: bool, issued: bool, open: Option<String>, short_at: Option<usize>,
) -> Reading {
    let surface = fields.reporter.as_deref().expect("reporter grammar capture");
    let (known_reporter, known_journal) = verified_publication(surface);
    let is_journal = issued || (journal && (!known_reporter || known_journal))
        || (known_journal && !known_reporter)
        || (!known_reporter && JOURNAL_CUE.is_match(surface));
    let mut reading = if is_journal {
        Reading::new(Authority::Journal, Some(Format::Publication), "journal_grammar")
    } else {
        Reading::new(Authority::Case, Some(Format::Reporter), "reporter_grammar")
    };
    reading.short_at = short_at;
    reading.open = open;
    reading.bracketed = reading.open.as_deref() == Some("[");
    if FRENCH_REPORTER.is_match(surface) {
        reading.language = Some("fr");
    }
    // A volume of four digits is the year where every reporter of the name running that year is numbered by year
    // ("1932 AC 562": the Appeal Cases, also "AC", ended in 1890), not where one counts by volume ("2015 WL 2375225");
    // where none ran then ("1953 K.B. 792"), every reporter of the name decides.
    let as_year = fields.volume.as_deref().and_then(|volume| volume.parse::<u16>().ok());
    let named = registry().reporters_by_surface(surface);
    let running: Vec<_> = named.iter().filter(|(reporter, _)| as_year.is_none_or(|year| holds_year(*reporter, year))).collect();
    let running = if running.is_empty() { named.iter().collect() } else { running };
    let year_volume = !running.is_empty() && running.iter().all(|(reporter, _)| reporter.year_volume());
    reading.fields = fields;
    reading.fields.page = reading.fields.page.filter(|page| !page.chars().all(|c| c == '_'));
    if reading.fields.year.is_none()
        && reading.fields.volume.as_deref().is_some_and(|volume| volume.len() == 4)
        && year_volume
    {
        reading.fields.year = reading.fields.volume.take();
    }
    reading
}

/// Use the fields and source family captured by the pinned U.S. extractor.
#[cfg(feature = "us")]
pub(crate) fn extracted(core: &str, mut fields: Fields, short_at: Option<usize>) -> Reading {
    let group = |name: &str| fields.source_groups.get(name).cloned().flatten();
    fields.reporter = group("reporter");
    fields.year = group("year");
    fields.volume = group("volume").or_else(|| group("title"));
    fields.page = group("page");
    fields.section = group("section");
    fields.chapter = group("chapter");
    fields.month = group("month");
    fields.day = group("day");
    fields.number = group("number").or_else(|| group("law"));
    fields.docket = group("docket_number");
    fields.regulation = group("reg").or_else(|| group("rule"));
    if fields.page.as_deref().is_some_and(|page| !page.is_empty() && page.chars().all(|c| c == '_')) {
        fields.source_groups.insert("page".to_owned(), None);
    }
    let editions = if fields.exact_editions.is_empty() { &fields.variation_editions } else { &fields.exact_editions };
    // Eyecite _extract_full_citation: reporters, then laws, then journals.
    let reporter = editions.iter().any(|edition| edition.reporter.source == "reporters");
    let law = !reporter && editions.iter().any(|edition| edition.reporter.source == "laws");
    let journal = !reporter && !law;
    if law {
        let regulation = editions.iter().all(|edition| edition.reporter.cite_type.starts_with("admin_"));
        // reporters-db labels CFR's title number `chapter`. Preserve that
        // original group, while retaining the engine's existing title field.
        if editions.iter().all(|edition| edition.short_name == "C.F.R.") {
            fields.volume = fields.chapter.take();
        }
        if editions.iter().all(|edition| edition.short_name == "Pub. L.") {
            fields.number = fields.volume.take();
        }
        fields.series = fields.reporter.take();
        let mut reading = Reading::new(if regulation { Authority::Regulation } else { Authority::Statute },
            Some(Format::Code), "code_grammar");
        reading.fields = fields;
        reading.short_at = short_at;
        return reading;
    }
    if fields.reporter.as_deref().is_some_and(|surface| !registry().courts_by_surface(surface).is_empty()) {
        if let Some(mut reading) = neutral(core) {
            reading.alternatives.push(reported_fields(fields.clone(), journal, false, None, short_at));
            reading.fields.source_groups = fields.source_groups;
            reading.fields.exact_editions = fields.exact_editions;
            reading.fields.variation_editions = fields.variation_editions;
            return reading;
        }
    }
    reported_fields(fields, journal, false, None, short_at)
}

fn journal_article(core: &str) -> Option<Reading> {
    // A block written straight after the article's quoted title is read where it was found, after that title's
    // closing quotation mark.
    fn ending<'t>(text: &'t str, core: &str) -> Option<legal_grammar::GrammarCaptures<'t>> {
        crate::find::JOURNAL_ARTICLE.captures(text).ok().flatten().filter(|captures| captures.get(0)
            .is_some_and(|whole| whole.end() == text.len() && whole.start() == text.len() - core.len()))
    }
    let quoted = format!("\u{201d} {core}");
    let captures = ending(core, core).or_else(|| ending(&quoted, core))?;
    let mut reading = Reading::new(Authority::Journal, Some(Format::Publication), "article_grammar");
    let fields = &mut reading.fields;
    let first = |names: &[&str]| names.iter().find_map(|name| fancy_group(&captures, name));
    fields.year = first(&["year", "unpaged_year", "open_year", "late_year", "hybrid_year", "vancouver_year"]);
    fields.volume = first(&["volume", "unpaged_volume", "open_volume", "bare_volume", "late_volume", "hybrid_volume", "vancouver_vol", "postyear_vol"]);
    fields.reporter = first(&["journal", "unpaged_journal", "open_journal", "bare_journal", "late_journal", "hybrid_journal", "vancouver_journal", "postyear_journal"]);
    fields.page = first(&["page", "bare_page", "late_page", "hybrid_page", "vancouver_page", "postyear_page"]);
    Some(reading)
}

/// A book read from its imprint; one a chapter of a collection is found so from its style ([`apply`]).
fn book(core: &str) -> Option<Reading> {
    let captures = whole(&BOOK, core)?;
    let mut reading = Reading::new(Authority::Book, Some(Format::Publication), "book_grammar");
    let fields = &mut reading.fields;
    fields.edition = group(&captures, "edition").or_else(|| group(&captures, "bare_ed"));
    fields.page = group(&captures, "first_page");
    fields.place = group(&captures, "place");
    let city_comma = group(&captures, "city_comma_imprint");
    let imprint = group(&captures, "imprint").or_else(|| group(&captures, "edition_imprint"))
        .or_else(|| group(&captures, "publisher_imprint"))
        .or_else(|| city_comma.clone())
        .or_else(|| group(&captures, "bare_ed_imprint"))
        .or_else(|| group(&captures, "bb_book_imprint"))
        .or_else(|| group(&captures, "year_press_imprint"));
    if let Some(imprint) = imprint {
        fields.year = last_year(&imprint);
        if let Some((city, rest)) = city_comma.as_deref().and_then(|raw| raw.split_once(',')) {
            fields.place = Some(city.trim().to_owned());
            fields.publisher = rest.split(',').next().map(|value| value.trim().to_owned());
        } else {
            let publisher = imprint
                .split([',', ';'])
                .map(str::trim)
                .find(|part| !part.is_empty() && !part.chars().all(|character| character.is_ascii_digit()))
                .map(str::to_owned);
            if fields.place.is_some() {
                fields.publisher = publisher;
            } else if let Some((place, publisher)) = imprint.split_once(':') {
                fields.place = Some(place.trim().to_owned());
                fields.publisher = publisher.split(',').next().map(|value| value.trim().to_owned());
            } else {
                fields.publisher = publisher;
            }
        }
    } else if let Some(year) = group(&captures, "collection_year") {
        fields.year = Some(year);
    }
    Some(reading)
}

/// The Canadian statute and regulation citation shapes.
fn legislation(core: &str) -> Option<Reading> {
    if let Some(captures) = whole(&STATUTE, core) {
        let mut reading = Reading::new(Authority::Statute, Some(Format::StatuteVolume), "statute_grammar");
        let fields = &mut reading.fields;
        if let Some(series) = group(&captures, "series") {
            fields.series = Some(series);
            fields.year = group(&captures, "year");
            // The volume as written, where it says more than its year: `1980-81`, `1975(2)`, `1986 (Supp)`.
            fields.volume = group(&captures, "volume").filter(|volume| fields.year.as_ref() != Some(volume));
            fields.chapter = group(&captures, "chapter");
            // A schedule with no number of its own (`SO 2000, c 36, Sch`) is the chapter's one schedule.
            fields.schedule = group(&captures, "schedule")
                .or_else(|| captures.name("schedule_label").map(|_| String::new()));
        } else if group(&captures, "rcs_series").is_some() {
            // The Revised Statutes of Canada written with the Supreme Court Reports' French abbreviation.
            fields.series = Some("RSC".to_owned());
            fields.year = group(&captures, "rcs_year");
            fields.chapter = group(&captures, "rcs_chapter");
        } else if let Some(series) = group(&captures, "compiled_series") {
            fields.series = Some(series);
            fields.chapter = group(&captures, "compiled_chapter");
            // A chapter's regulation by its number (`RRS c E-9.1 Reg 2`).
            if let Some(regulation) = group(&captures, "compiled_regulation") {
                fields.regulation = Some(regulation);
                reading.authority = Some(Authority::Regulation);
                reading.format = Some(Format::RegulationSeries);
            }
        } else if let Some(regnal) = group(&captures, "regnal") {
            fields.regnal = Some(regnal);
            fields.chapter = group(&captures, "regnal_chapter");
        } else if let Some(stat_year) = group(&captures, "stat_year") {
            fields.year = Some(stat_year);
            fields.chapter = group(&captures, "stat_chapter");
        } else {
            reading.authority = Some(Authority::Regulation);
            reading.format = Some(Format::RegulationSeries);
            if let Some(oic) = group(&captures, "oic_num") {
                fields.series = Some("OIC".to_owned());
                fields.regulation = Some(oic);
            } else if let Some(instrument) = group(&captures, "instrument") {
                let (series, number) = instrument.split_once('/')?;
                // A federal regulation a territory kept is its own (`SOR/78-68 NT`): the series it is filed under.
                match group(&captures, "instrument_territory") {
                    Some(territory) => {
                        fields.series = Some(format!("{series} ({territory})"));
                        fields.regulation = Some(format!("{number} {territory}"));
                    }
                    None => {
                        fields.series = Some(series.to_owned());
                        fields.regulation = Some(number.to_owned());
                        reading.jurisdiction = Some("ca".to_owned());
                    }
                }
            } else if let Some(chapter) = group(&captures, "consolidated_chapter") {
                fields.series = Some("CRC".to_owned());
                fields.chapter = Some(chapter);
            } else if let Some(series) = group(&captures, "rr_series") {
                fields.series = Some(series);
                fields.year = group(&captures, "rr_year");
                fields.regulation = group(&captures, "rr_number");
            } else if let Some(regulation) = group(&captures, "fr_regulation") {
                let split = regulation.rfind(char::is_whitespace)?;
                fields.series = Some(regulation[..split].trim().to_owned());
                fields.regulation = Some(regulation[split..].trim().to_owned());
            } else {
                let regulation = group(&captures, "regulation")?;
                // The number follows the instrument's word (`PEI Reg EC342/06`, `NWT Reg R-071-2022`, `YOIC 2020/68`);
                // a series that names none (`NLR 54/02`) ends at the first digit.
                let split = regulation.rfind("Reg").map(|at| at + 3).or_else(|| regulation.rfind("OIC").map(|at| at + 3))
                    .map(|at| {
                        let rest = regulation[at..].trim_start_matches('.').trim_start();
                        let rest = rest.strip_prefix("(Nu)").unwrap_or(rest);
                        regulation.len() - rest.len()
                    })
                    .unwrap_or_else(|| {
                        // Else at the space before the number (`CR Nu R-011-2005`), or its first digit (`NLR54/02`).
                        let digit = regulation.find(|character: char| character.is_ascii_digit()).unwrap_or(0);
                        regulation[..digit].char_indices().rev().find(|(_, character)| character.is_whitespace())
                            .filter(|_| digit > 0).map_or(digit, |(at, space)| at + space.len_utf8())
                    });
                fields.series = Some(regulation[..split].trim().trim_end_matches('.').to_owned());
                fields.regulation = Some(regulation[split..].trim().to_owned());
            }
        }
        if fields.series.as_deref().is_some_and(|series| FRENCH_SERIES.is_match(series)) {
            reading.language = Some("fr");
        }
        return Some(reading);
    }
    if let Some(captures) = whole(&STATUTE_TITLED, core) {
        let mut reading = Reading::new(Authority::Statute, None, "titled_statute_grammar");
        reading.fields.year = group(&captures, "year").or_else(|| group(&captures, "title_year"));
        return Some(reading);
    }
    let captures = whole(&ROUTING, core).filter(|captures| captures.name("ca_statute").is_some())?;
    let statute = group(&captures, "ca_statute")?;
    let (series, year) = statute.rsplit_once(char::is_whitespace)?;
    let mut reading = Reading::new(Authority::Statute, Some(Format::StatuteVolume), "statute_grammar");
    reading.fields.series = Some(series.trim().to_owned());
    reading.fields.year = Some(year.to_owned());
    Some(reading)
}

/// Constitution, court rules, treaty or regulation, as the title names it.
pub(super) fn instrument_kind(title: &str, reading: &mut Reading) {
    let Some(captures) = INSTRUMENT_KIND.captures(title.trim()) else {
        return;
    };
    let statute_volume = reading.format == Some(Format::StatuteVolume);
    if captures.name("constitution").is_some() {
        reading.authority = Some(Authority::Constitution);
    } else if captures.name("court_rule").is_some() {
        reading.authority = Some(Authority::CourtRule);
    } else if captures.name("treaty").is_some() && !statute_volume && reading.format.is_none() {
        reading.authority = Some(Authority::Treaty);
    } else if captures.name("regulation").is_some() && reading.format.is_none() {
        reading.authority = Some(Authority::Regulation);
    }
}

pub(crate) fn read(core: &str, reason: &str) -> Option<Reading> {
    // A neutral or CanLII citation after its decision's year in parentheses ("Hamilton v Open Window Bakery Ltd (2003),
    // 2004 SCC 9") is that citation, not a report whose volume is a year: when its identifier is CanLII's or a court's.
    if let Some(rest) = whole(&DATED, core).and_then(|captures| group(&captures, "citation")) {
        let registered = |reading: &Reading| reading.court.as_deref()
            .is_some_and(|surface| registry().has_court_surface(surface));
        if let Some(reading) = canlii(&rest).or_else(|| neutral(&rest).filter(registered)) {
            return Some(reading);
        }
    }
    // Preserve verified reporter and journal forms before generic families.
    let parts = crate::find::reporter_parts(core);
    let verified = parts.as_ref().and_then(|captures| captures.name("reporter")).is_some_and(|surface| {
        verified_publication(surface.as_str()) != (false, false)
    });
    let publication = |journal| parts.as_ref().and_then(|captures| reported_from_parts(captures, journal));
    let neutral_with_publication = |mut reading: Reading| {
        if reading.court.as_deref().is_some_and(|surface|
            registry().has_reporter_surface(surface)
                || registry().has_journal_surface(surface)) {
            reading.alternatives.extend(publication(false));
        }
        reading
    };
    if verified {
        if let Some(reading) = neutral(core) { return Some(neutral_with_publication(reading)); }
        // A database's identifier its own grammar reads whole is no report of the registered name: "EYB 2008-151766"
        // is La Référence's document 151766 of 2008, not pages 2008 to 151766.
        if let Some(reading) = database(core) { return Some(reading); }
        if let Some(reading) = publication(reason == "journal_grammar") { return Some(reading); }
    }
    // A notice or regulation by its gazette, part and page: `(1991) A Gaz I, 1609`, `1991 GOQ 2, 1447 [2]`.
    if reason == "securities_grammar" {
        if let Some(captures) = whole(&GAZETTE, core) {
            let either = |mcgill: &str, canlii: &str| group(&captures, mcgill).or_else(|| group(&captures, canlii));
            let mut reading = Reading::new(Authority::Regulation, Some(Format::RegulationSeries), "securities_grammar");
            reading.fields.series = either("gazette", "canlii_gazette");
            reading.fields.year = either("year", "canlii_year");
            let part = either("part", "canlii_part")?;
            let part = match part.as_str() { "I" => "1", "II" => "2", "III" => "3", part => part }.to_owned();
            let sequence = group(&captures, "canlii_sequence").map(|sequence| format!(" [{sequence}]")).unwrap_or_default();
            reading.fields.regulation = Some(format!("{part}, {}{sequence}", either("page", "canlii_page")?));
            return Some(reading);
        }
    }
    match reason {
        "online_grammar" => {
            let mut reading = Reading::new(Authority::Webpage, Some(Format::Url), "online_grammar");
            reading.fields.url = Some(core.replace(['\u{200b}', '\u{00ad}', '\u{feff}'], ""));
            return Some(reading);
        }
        "unreported_grammar" => return unreported(core).or_else(|| numberless(core)),
        "neutral_colon_grammar" => return neutral(core),
        "court_file_grammar" => {
            // An unreported order, endorsement or decision, known by the file it was made under.
            let captures = whole(&COURT_FILE, core)?;
            let mut reading = Reading::new(Authority::Case, Some(Format::Docket), "court_file_grammar");
            reading.fields.docket = group(&captures, "docket").or_else(|| group(&captures, "commercial_docket"))
                .or_else(|| group(&captures, "tribunal_docket")).or_else(|| group(&captures, "fc_docket"))
                .or_else(|| group(&captures, "action_docket")).or_else(|| group(&captures, "estate_docket"))
                .or_else(|| group(&captures, "auc_docket")).or_else(|| group(&captures, "soquij"))
                .or_else(|| group(&captures, "decision")).or_else(|| group(&captures, "order_docket"))
                .or_else(|| group(&captures, "oipc_order"));
            reading.jurisdiction = Some("ca".to_owned());
            return Some(reading);
        }
        "employment_tribunal_grammar" => {
            // An Employment Tribunal decision, known by its case number.
            let captures = whole(&EMPLOYMENT_TRIBUNAL, core)?;
            let mut reading = Reading::new(Authority::Case, Some(Format::Docket), "employment_tribunal_grammar");
            reading.fields.docket = group(&captures, "docket").map(|docket| docket.to_uppercase());
            reading.court = Some("ET".to_owned());
            reading.jurisdiction = Some("uk".to_owned());
            return Some(reading);
        }
        "charter_grammar" => {
            let mut reading = Reading::new(Authority::Constitution, Some(Format::StatuteVolume), "charter_grammar");
            reading.fields.year = Some("1982".to_owned());
            reading.fields.chapter = Some("11".to_owned());
            reading.jurisdiction = Some("ca".to_owned());
            return Some(reading);
        }
        "book_grammar" => return book(core),
        "article_grammar" => return neutral(core).or_else(|| journal_article(core)).or_else(|| publication(true)),
        "us_journal_grammar" => {
            return publication(true).map(|mut reading| {
                reading.jurisdiction = Some("us".to_owned());
                reading
            })
        }
        "cap_statute_grammar" => {
            let captures = linear_form("cite.statute.cap").captures(core)?;
            let mut reading = Reading::new(Authority::Statute, Some(Format::StatuteVolume), "cap_statute_grammar");
            reading.fields.series = Some("Cap".to_owned());
            reading.fields.chapter = group(&captures, "chapter").or_else(|| group(&captures, "chap_col"));
            reading.fields.year = group(&captures, "year");
            return Some(reading);
        }
        "ca_statute_supp_grammar" => {
            let captures = linear_form("cite.ca.statute-supp").captures(core)?;
            let mut reading = Reading::new(Authority::Statute, Some(Format::StatuteVolume), "ca_statute_grammar");
            reading.fields.series = group(&captures, "series");
            reading.fields.year = group(&captures, "year");
            reading.fields.chapter = group(&captures, "chapter");
            reading.jurisdiction = Some("ca".to_owned());
            return Some(reading);
        }
        _ => {}
    }
    const PRIMARY_REASONS: [&str; 11] = [
        "", "reporter_grammar", "journal_grammar", "neutral_grammar", "ca_statute_grammar",
        "titled_statute_grammar", "parliamentary_grammar", "database_grammar", "treaty_grammar",
        "constitution_name_grammar", "westminster_grammar",
    ];
    if !PRIMARY_REASONS.contains(&reason) {
        if let Some((static_reason, authority, relaxed, linear_grammar)) = secondary_form(reason) {
            let mut reading = Reading { relaxed, ..Reading::new(authority, None, static_reason) };
            if matches!(reason, "conference_grammar" | "relaxed_article_grammar" | "relaxed_unpaged_article_grammar") {
                if let Some(captures) = linear_grammar.and_then(|re| re.captures(core))
                    .filter(|c| c.get(0).is_some_and(|m| m.start() == 0 && m.end() == core.len()))
                {
                    let get = |name: &str| captures.name(name).map(|m| m.as_str().to_owned());
                    reading.format = Some(Format::Publication);
                    reading.fields.year = get("year");
                    reading.fields.volume = get("volume");
                    reading.fields.reporter = get("journal");
                    reading.fields.page = get("page");
                }
            }
            return Some(reading);
        }
    }
    if let Some(reading) = database(core) { return Some(reading); }
    if !verified {
        if let Some(reading) = neutral(core) { return Some(neutral_with_publication(reading)); }
    }
    canlii(core)
        .or_else(|| unreported(core))
        .or_else(|| treaty(core))
        .or_else(|| parliamentary(core))
        .or_else(|| legislation(core))
        .or_else(|| us_journal(core).then(|| publication(true)).flatten())
        .or_else(|| publication(reason == "journal_grammar"))
        .or_else(|| book(core))
}

/// Whether `core` is a US journal citation, by the US extractors (none without the `us` feature).
#[cfg_attr(not(feature = "us"), allow(unused_variables))]
fn us_journal(core: &str) -> bool {
    #[cfg(feature = "us")]
    return crate::us::is_journal(core);
    #[cfg(not(feature = "us"))]
    false
}

