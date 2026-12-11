use super::candidates::holds_year;
use super::{
    Reading, BOOK, BRACKETED, CANLII, COLON, DATED, FRENCH_REPORTER, FRENCH_SERIES,
    INSTRUMENT_KIND, NEUTRAL, NUMBERLESS, PARENTHESIZED, ROUTING, STATUTE, STATUTE_TITLED,
    TRIBUNAL, UNREPORTED,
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
    crate::find::linear_form("cite.parliamentary.commonwealth").captures(text).is_some_and(|captures|
        captures.name("command_series").is_some() && captures.get(0).is_some_and(|whole| whole.len() == text.len()))
}

/// Build a [`Reading`] directly from the named groups captured during secondary discovery,
/// avoiding redundant regex compilation and re-parsing in [`read`].
pub(crate) fn from_secondary(
    text: &str,
    form_id: &str,
    reason: &'static str,
    authority: Authority,
    relaxed: bool,
    span: &std::ops::Range<usize>,
    groups: &[(&str, std::ops::Range<usize>)],
) -> Option<Reading> {
    let get = |name: &str| -> Option<String> {
        groups
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, r)| text[r.clone()].trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let get_raw = |name: &str| -> Option<&str> {
        groups.iter().find(|(n, _)| *n == name).map(|(_, r)| &text[r.clone()])
    };
    let core = &text[span.clone()];
    match reason {
        "online_grammar" => {
            let mut reading = Reading::new(Authority::Webpage, Some(Format::Url), "online_grammar");
            reading.fields.url = Some(core.replace(['\u{200b}', '\u{00ad}', '\u{feff}'], ""));
            return Some(reading);
        }
        "charter_grammar" => {
            let mut reading = Reading::new(Authority::Constitution, Some(Format::StatuteVolume), "charter_grammar");
            reading.fields.year = Some("1982".to_owned());
            reading.fields.chapter = Some("11".to_owned());
            reading.jurisdiction = Some("ca".to_owned());
            return Some(reading);
        }
        "employment_tribunal_grammar" => {
            let mut reading = Reading::new(Authority::Case, Some(Format::Docket), "employment_tribunal_grammar");
            reading.fields.docket = get("docket").map(|d| d.to_uppercase());
            reading.court = Some("ET".to_owned());
            reading.jurisdiction = Some("uk".to_owned());
            return Some(reading);
        }
        "court_file_grammar" if form_id == "cite.ca.court-file" => {
            let mut reading = Reading::new(Authority::Case, Some(Format::Docket), "court_file_grammar");
            reading.fields.docket = get("docket")
                .or_else(|| get("commercial_docket"))
                .or_else(|| get("tribunal_docket"))
                .or_else(|| get("fc_docket"))
                .or_else(|| get("action_docket"))
                .or_else(|| get("estate_docket"))
                .or_else(|| get("auc_docket"))
                .or_else(|| get("soquij"))
                .or_else(|| get("decision"))
                .or_else(|| get("order_docket"))
                .or_else(|| get("oipc_order"));
            reading.jurisdiction = Some("ca".to_owned());
            return Some(reading);
        }
        "securities_grammar" if form_id == "cite.ca.gazette" => {
            let either = |mcgill: &str, canlii: &str| get(mcgill).or_else(|| get(canlii));
            if let (Some(part), Some(page)) = (either("part", "canlii_part"), either("page", "canlii_page")) {
                let mut reading = Reading::new(Authority::Regulation, Some(Format::RegulationSeries), "securities_grammar");
                reading.fields.series = either("gazette", "canlii_gazette");
                reading.fields.year = either("year", "canlii_year");
                let part = match part.as_str() { "I" => "1", "II" => "2", "III" => "3", p => p };
                let sequence = get("canlii_sequence").map(|s| format!(" [{s}]")).unwrap_or_default();
                reading.fields.regulation = Some(format!("{part}, {page}{sequence}"));
                return Some(reading);
            }
            return Some(Reading::plain(authority, reason, relaxed));
        }
        "cap_statute_grammar" => {
            let mut reading = Reading::new(Authority::Statute, Some(Format::StatuteVolume), "cap_statute_grammar");
            reading.fields.series = Some("Cap".to_owned());
            reading.fields.chapter = get("chapter").or_else(|| get("chap_col"));
            reading.fields.year = get("year");
            return Some(reading);
        }
        "ca_statute_supp_grammar" => {
            let mut reading = Reading::new(Authority::Statute, Some(Format::StatuteVolume), "ca_statute_grammar");
            reading.fields.series = get("series");
            reading.fields.year = get("year");
            reading.fields.chapter = get("chapter");
            reading.jurisdiction = Some("ca".to_owned());
            return Some(reading);
        }
        "book_grammar" if form_id == "cite.book.imprint" => {
            return Some(book_from_groups(&get));
        }
        "conference_grammar" | "relaxed_article_grammar" | "relaxed_unpaged_article_grammar" => {
            let mut reading = Reading { relaxed, ..Reading::new(authority, Some(Format::Publication), reason) };
            reading.fields.year = get("year");
            reading.fields.volume = get("volume");
            reading.fields.reporter = get("journal");
            reading.fields.page = get("page");
            return Some(reading);
        }
        "westminster_grammar" => {
            let debate = ["house", "au_record", "nz_record"]
                .iter()
                .any(|name| get_raw(name).is_some());
            let mut reading = if debate {
                Reading::new(Authority::Debate, Some(Format::Publication), "westminster_grammar")
            } else {
                Reading::new(Authority::ParliamentaryPaper, Some(Format::Publication), "westminster_grammar")
            };
            let fields = &mut reading.fields;
            fields.body = get("house").or_else(|| get("chamber")).or_else(|| get("paper_house"));
            fields.volume = get("volume").or_else(|| get("nz_volume"));
            fields.page = get("column").or_else(|| get("nz_page"));
            fields.series = get("command_series").or_else(|| get("nz_record"));
            fields.number = get("command_number").or_else(|| get("paper_number"));
            fields.session = get("paper_session");
            fields.year = get("command_year")
                .or_else(|| get("sitting").as_deref().and_then(last_year))
                .or_else(|| get("au_sitting").as_deref().and_then(last_year));
            return Some(reading);
        }
        "parliamentary_grammar" => {
            if let Some(bill) = get("bill") {
                let mut reading = Reading::new(Authority::Bill, Some(Format::Publication), "parliamentary_grammar");
                reading.fields.bill = bill
                    .split(',')
                    .next()
                    .and_then(|head| head.split_whitespace().nth(1))
                    .map(str::to_owned);
                return Some(reading);
            }
            if let Some(committee) = get("committee") {
                let mut reading = Reading::new(Authority::ParliamentaryPaper, Some(Format::Publication), "parliamentary_grammar");
                reading.fields.body = Some(committee);
                reading.fields.year = get("committee_sitting").as_deref().and_then(last_year);
                return Some(reading);
            }
            if let Some(official_record) = get("official_record") {
                if let Some(short_bill) = get("short_bill") {
                    let mut reading = Reading::new(Authority::Bill, Some(Format::Publication), "parliamentary_grammar");
                    reading.fields.bill = short_bill.split(',').next().map(str::trim).map(str::to_owned);
                    reading.fields.year = last_year(&short_bill);
                    return Some(reading);
                }
                let mut reading = Reading::new(Authority::Debate, Some(Format::Publication), "parliamentary_grammar");
                reading.fields.body = Some(official_record);
                reading.fields.year = get("official_sitting").as_deref().and_then(last_year);
                return Some(reading);
            }
            if let Some(short_bill) = get("short_bill") {
                let mut reading = Reading::new(Authority::Bill, Some(Format::Publication), "parliamentary_grammar");
                reading.fields.bill = short_bill.split(',').next().map(str::trim).map(str::to_owned);
                reading.fields.year = last_year(&short_bill);
                return Some(reading);
            }
            let mut reading = Reading::new(Authority::Debate, Some(Format::Publication), "parliamentary_grammar");
            let body = format!("{}{}", get_raw("body").unwrap_or(""), get_raw("record").unwrap_or(""));
            reading.fields.body = Some(body.trim().to_owned());
            reading.fields.session = get("session");
            reading.fields.year = get("sitting").as_deref().and_then(last_year);
            return Some(reading);
        }
        // Forms that still need registry-aware primary/special readers in `read()`:
        "reporter_grammar"
        | "journal_grammar"
        | "neutral_grammar"
        | "neutral_colon_grammar"
        | "ca_statute_grammar"
        | "titled_statute_grammar"
        | "database_grammar"
        | "treaty_grammar"
        | "constitution_name_grammar"
        | "unreported_grammar"
        | "article_grammar"
        | "us_journal_grammar" => None,
        _ => Some(Reading::plain(authority, reason, relaxed)),
    }
}

fn book_from_groups(get: &impl Fn(&str) -> Option<String>) -> Reading {
    let mut reading = Reading::new(Authority::Book, Some(Format::Publication), "book_grammar");
    let fields = &mut reading.fields;
    fields.edition = get("edition").or_else(|| get("bare_ed"));
    fields.page = get("first_page");
    fields.place = get("place");
    let city_comma = get("city_comma_imprint");
    let imprint = get("imprint")
        .or_else(|| get("edition_imprint"))
        .or_else(|| get("publisher_imprint"))
        .or_else(|| city_comma.clone())
        .or_else(|| get("bare_ed_imprint"))
        .or_else(|| get("bb_book_imprint"))
        .or_else(|| get("year_press_imprint"));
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
    } else if let Some(year) = get("collection_year") {
        fields.year = Some(year);
    }
    reading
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

/// Read a US federal code/regulation citation ("42 U.S.C. § 1983", "26 C.F.R. § 1.401(a)-1").
fn us_code(core: &str) -> Option<Reading> {
    static US_CODE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?<volume>\d+)\s+(?<series>U\.S\.C\.(?:A\.|S\.)?|C\.F\.R\.)\s*(?:§§?|secs?\.?)\s*(?<section>\S+)$")
            .expect("us_code regex")
    });
    let caps = US_CODE.captures(core)?;
    let series = caps.name("series")?.as_str();
    let authority = if series == "C.F.R." { Authority::Regulation } else { Authority::Statute };
    let mut reading = Reading::new(authority, Some(Format::Code), "code_grammar");
    reading.fields.volume = caps.name("volume").map(|m| m.as_str().to_owned());
    reading.fields.series = Some(series.to_owned());
    reading.fields.section = caps.name("section").map(|m| m.as_str().to_owned());
    reading.jurisdiction = Some("us".to_owned());
    Some(reading)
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
    Some(book_from_groups(&|name| group(&captures, name)))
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
    match reason {
        "unreported_grammar" => return unreported(core).or_else(|| numberless(core)),
        "neutral_colon_grammar" => return neutral(core),
        "book_grammar" => return book(core),
        "article_grammar" => return neutral(core).or_else(|| journal_article(core)).or_else(|| publication(true)),
        "us_journal_grammar" => {
            return publication(true).map(|mut reading| {
                reading.jurisdiction = Some("us".to_owned());
                reading
            })
        }
        _ => {}
    }
    const PRIMARY_REASONS: [&str; 9] = [
        "", "reporter_grammar", "journal_grammar", "neutral_grammar", "ca_statute_grammar",
        "titled_statute_grammar", "database_grammar", "treaty_grammar",
        "constitution_name_grammar",
    ];
    if !PRIMARY_REASONS.contains(&reason) {
        if let Some((static_reason, authority, relaxed, _)) = secondary_form(reason) {
            return Some(Reading::plain(authority, static_reason, relaxed));
        }
    }
    if let Some(reading) = database(core) { return Some(reading); }
    if !verified {
        if let Some(reading) = neutral(core) { return Some(neutral_with_publication(reading)); }
    }
    canlii(core)
        .or_else(|| unreported(core))
        .or_else(|| treaty(core))
        .or_else(|| us_code(core))
        .or_else(|| legislation(core))
        .or_else(|| us_journal(core).then(|| publication(true)).flatten())
        .or_else(|| publication(reason == "journal_grammar"))
        .or_else(|| book(core))
}

/// Whether `core` is a US journal citation in reporters-db (not also a reporter).
fn us_journal(core: &str) -> bool {
    static CANDIDATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        legal_grammar::compile_ecmascript_table_entry("cite.us.reporter.candidate").unwrap()
    });
    CANDIDATE.captures(core).is_some_and(|captures| {
        let citation = captures.name("citation").unwrap();
        let surface: String = captures["reporter"]
            .chars()
            .filter(|c| !crate::text::javascript_whitespace(*c))
            .collect();
        let registry = crate::registry::registry();
        citation.start() == 0
            && citation.end() == core.len()
            && registry.any_journal_by_surface(&surface, |journal| journal.source() == "reporters-db")
            && !registry.any_reporter_by_surface(&surface, |reporter, _| reporter.source() == "reporters-db")
    })
}

