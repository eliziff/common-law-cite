use super::candidates::holds_year;
use super::{
    Reading, BOOK, BRACKETED, CANLII, COLON, DATED, FRENCH_REPORTER, FRENCH_SERIES,
    INSTRUMENT_KIND, NEUTRAL, NUMBERLESS, PARENTHESIZED, ROUTING, STATUTE, STATUTE_TITLED,
    TRIBUNAL, UNREPORTED,
};
use crate::find::{linear_form, form_for_reason, JOURNAL_CUE};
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
        registry().any_journal_by_surface(surface, super::super::registry::Journal::verified))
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

fn database_from_groups(get: &impl Fn(&str) -> Option<String>) -> Option<Reading> {
    let mut reading = Reading::new(Authority::Case, Some(Format::Database), "database_grammar");
    let fields = &mut reading.fields;
    if let Some(service) = get("service") {
        fields.year = get("year");
        fields.reporter = Some(service);
        fields.number = get("number");
    } else if let Some(service) = get("ql_service") {
        fields.year = get("ql_year");
        fields.reporter = Some(service);
        fields.number = get("ql_number");
        reading.bracketed = true;
    } else if let Some(service) = get("soquij") {
        let number = get("soquij_number")?;
        fields.year = number.get(..4).map(str::to_owned);
        fields.reporter = Some(service);
        fields.number = Some(number);
        reading.language = Some("fr");
    } else if let Some(court) = get("manu_court") {
        fields.year = get("manu_year");
        fields.reporter = Some("MANU".to_owned());
        fields.number = get("manu_number");
        fields.court_text = Some(court);
        reading.jurisdiction = Some("in".to_owned());
    } else if let Some(ecli) = get("ecli") {
        fields.year = get("ecli_year");
        fields.reporter = Some("ECLI".to_owned());
        fields.number = Some(ecli.strip_prefix("ECLI:").unwrap_or(&ecli).to_owned());
        reading.jurisdiction = Some("int".to_owned());
    } else if let Some(eklr) = get("eklr") {
        fields.year = get("eklr_year");
        fields.reporter = Some(eklr);
        reading.bracketed = true;
        reading.jurisdiction = Some("ke".to_owned());
    } else if let Some(gr) = get("ph_gr") {
        fields.docket = Some(gr.clone());
        fields.reporter = Some("G.R.".to_owned());
        fields.number = gr.split_whitespace().last().map(str::to_owned);
        fields.year = get("year");
        reading.jurisdiction = Some("ph".to_owned());
    } else {
        fields.reporter = Some("AZ".to_owned());
        fields.number = get("azimut_number");
        reading.language = Some("fr");
    }
    Some(reading)
}

fn database(core: &str) -> Option<Reading> {
    let captures = whole(linear_form("cite.database"), core)?;
    database_from_groups(&|name| group(&captures, name))
}

fn treaty_from_groups(get: &impl Fn(&str) -> Option<String>) -> Reading {
    let mut reading = Reading::new(Authority::Treaty, Some(Format::Publication), "treaty_grammar");
    let fields = &mut reading.fields;
    if let Some(series) = get("series") {
        fields.volume = get("volume");
        fields.page = get("page");
        fields.series = Some(series);
    } else if let Some(series) = get("ts_series") {
        fields.year = get("ts_year");
        fields.number = get("ts_number");
        fields.series = Some(series);
    } else if let Some(tias) = get("tias") {
        fields.series = Some(tias);
        fields.number = get("tias_number");
    } else {
        fields.series = get("ets");
        fields.number = get("ets_number");
    }
    let series = fields.series.as_deref().map(fold).unwrap_or_default();
    if matches!(series.as_str(), "rtnu" | "rtcan" | "ste" | "stce") {
        reading.language = Some("fr");
    }
    reading
}

fn treaty(core: &str) -> Option<Reading> {
    let captures = whole(linear_form("cite.treaty"), core)?;
    Some(treaty_from_groups(&|name| group(&captures, name)))
}

fn unreported_from_groups(get: &impl Fn(&str) -> Option<String>) -> Reading {
    let mut reading = Reading::new(Authority::Case, Some(Format::Docket), "unreported_grammar");
    reading.fields.year = get("year")
        .or_else(|| get("bare_year"))
        .or_else(|| get("hr_year"));
    reading.fields.month = get("month").or_else(|| get("bare_month"));
    reading.fields.day = get("day").or_else(|| get("bare_day"));
    reading.fields.place = get("place").or_else(|| get("city"));
    reading.fields.docket = get("docket")
        .or_else(|| get("fed_docket"))
        .or_else(|| get("city_docket"));
    reading.court = get("court")
        .or_else(|| get("court_after"))
        .or_else(|| get("court_code"))
        .or_else(|| get("bare_court"))
        .or_else(|| get("city_court"))
        .or_else(|| get("hr_court"));
    reading
}

fn unreported(core: &str) -> Option<Reading> {
    let captures = whole(&UNREPORTED, core)?;
    Some(unreported_from_groups(&|name| group(&captures, name)))
}

fn numberless_from_groups(get: &impl Fn(&str) -> Option<String>) -> Option<Reading> {
    let surface = get("court")?;
    let registry = registry();
    if !registry.has_court_surface(&surface) || verified_publication(&surface) != (false, false) {
        return None;
    }
    let mut reading = Reading::new(Authority::Case, Some(Format::Docket), "unreported_grammar");
    reading.fields.year = get("year");
    reading.court = Some(surface);
    Some(reading)
}

/// A neutral citation written without its decision number: a registered court's year, an unreported decision.
fn numberless(core: &str) -> Option<Reading> {
    let captures = whole(&NUMBERLESS, core)?;
    numberless_from_groups(&|name| group(&captures, name))
}

pub(crate) fn is_command_paper(text: &str) -> bool {
    crate::find::linear_form("cite.parliamentary.commonwealth").captures(text).is_some_and(|captures|
        captures.name("command_series").is_some() && captures.get(0).is_some_and(|whole| whole.len() == text.len()))
}

/// Build a [`Reading`] directly from the named groups captured during citation form matching,
/// avoiding redundant regex compilation and re-parsing in [`read`].
pub(crate) fn from_form(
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
        "foreign_statute_grammar" if form_id == "cite.foreign.titled-statute" => {
            if get_raw("chapter").is_some() {
                return None;
            }
            let mut reading = Reading::new(authority, None, reason);
            reading.fields.year = get("year");
            reading.jurisdiction = get_raw("jur_code").and_then(|code| {
                const JUR_MAP: &[(&str, &str)] = &[
                    ("Cth", "au"), ("Austl", "au"), ("Commonwealth", "au"), ("New South Wales", "au"),
                    ("NSW", "au"), ("Victoria", "au"), ("Vic", "au"), ("Queensland", "au"), ("Qld", "au"),
                    ("South Australia", "au"), ("SA", "au"), ("Western Australia", "au"), ("WA", "au"),
                    ("Tasmania", "au"), ("Tas", "au"), ("Northern Territory", "au"), ("NT", "au"), ("ACT", "au"),
                    ("UK", "uk"), ("U.K.", "uk"), ("NI", "uk"), ("N Ireland", "uk"), ("NIreland", "uk"),
                    ("Scot", "uk"), ("Wales", "uk"), ("Eng", "uk"),
                    ("NZ", "nz"), ("S Afr", "za"), ("SAfr", "za"), ("Ire", "ie"), ("Ireland", "ie"),
                    ("India", "in"), ("HK", "hk"), ("Sing", "sg"), ("Jam", "carib"),
                    ("Kenya", "ke"), ("Nigeria", "ng"),
                ];
                let c = code.trim();
                JUR_MAP.iter().find_map(|&(k, v)| (k == c).then(|| v.to_owned()))
            });
            Some(reading)
        }
        "foreign_statute_grammar" if form_id == "cite.foreign.eu" => {
            let mut reading = Reading::plain(authority, reason, relaxed);
            reading.fields.series = get("eu_series");
            reading.fields.number = get("eu_number");
            Some(reading)
        }
        "foreign_statute_grammar" if get_raw("session").is_some() => {
            let mut reading = Reading::new(authority, Some(Format::StatuteVolume), reason);
            reading.fields.series = get("session");
            reading.fields.volume = get("volume");
            reading.fields.page = get("page");
            reading.jurisdiction = Some("us".to_owned());
            Some(reading)
        }
        "foreign_statute_grammar" if get_raw("series").is_some() => {
            let mut reading = Reading::new(authority, Some(Format::Code), reason);
            reading.fields.series = get("series");
            reading.fields.volume = get("volume");
            reading.fields.chapter = get("chapter");
            reading.fields.section = get("section");
            reading.jurisdiction = Some("us".to_owned());
            Some(reading)
        }
        "online_grammar" => {
            let mut reading = Reading::new(Authority::Webpage, Some(Format::Url), "online_grammar");
            reading.fields.url = Some(core.replace(['\u{200b}', '\u{00ad}', '\u{feff}'], ""));
            Some(reading)
        }
        "charter_grammar" => {
            let mut reading = Reading::new(Authority::Constitution, Some(Format::StatuteVolume), "charter_grammar");
            reading.fields.year = Some("1982".to_owned());
            reading.fields.chapter = Some("11".to_owned());
            reading.jurisdiction = Some("ca".to_owned());
            Some(reading)
        }
        "employment_tribunal_grammar" => {
            let mut reading = Reading::new(Authority::Case, Some(Format::Docket), "employment_tribunal_grammar");
            reading.fields.docket = get("docket").map(|d| d.to_uppercase());
            reading.court = Some("ET".to_owned());
            reading.jurisdiction = Some("uk".to_owned());
            Some(reading)
        }
        "commonwealth_docket_grammar" => {
            let mut reading = Reading::new(Authority::Case, Some(Format::Docket), reason);
            reading.fields.docket = Some(core.to_owned());
            Some(reading)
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
            Some(reading)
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
            Some(Reading::plain(authority, reason, relaxed))
        }
        "hk_instrument_grammar" | "nz_rule_grammar" => {
            let mut reading = Reading::new(authority, None, reason);
            let (jurisdiction, title) = if reason == "hk_instrument_grammar" {
                ("hk", if get_raw("basic").is_some() { "Basic Law" } else { "Hong Kong Bill of Rights" })
            } else {
                ("nz", if get_raw("high").is_some() { "High Court Rules" } else { "District Court Rules" })
            };
            reading.fields.instrument_title = Some(title.into());
            reading.jurisdiction = Some(jurisdiction.into());
            Some(reading)
        }
        "numbered_statute_grammar" => {
            let mut reading = Reading::new(Authority::Statute, Some(Format::StatuteVolume), reason);
            reading.fields.number = get("number");
            reading.fields.year = get("year").or_else(|| get("slash_year"));
            Some(reading)
        }
        "cap_statute_grammar" => {
            let mut reading = Reading::new(Authority::Statute, Some(Format::StatuteVolume), "cap_statute_grammar");
            reading.fields.series = Some("Cap".to_owned());
            reading.fields.chapter = get("chapter").or_else(|| get("chap_col"));
            reading.fields.year = get("year");
            Some(reading)
        }
        "ca_statute_supp_grammar" => {
            let mut reading = Reading::new(Authority::Statute, Some(Format::StatuteVolume), "ca_statute_grammar");
            reading.fields.series = get("series");
            reading.fields.year = get("year");
            reading.fields.chapter = get("chapter");
            reading.jurisdiction = Some("ca".to_owned());
            Some(reading)
        }
        "book_grammar" if form_id == "cite.book.imprint" => {
            Some(book_from_groups(&get))
        }
        "conference_grammar" | "relaxed_article_grammar" | "relaxed_unpaged_article_grammar" => {
            let mut reading = Reading { relaxed, ..Reading::new(authority, Some(Format::Publication), reason) };
            reading.fields.year = get("year");
            reading.fields.volume = get("volume");
            reading.fields.reporter = get("journal");
            reading.fields.page = get("page");
            Some(reading)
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
            Some(reading)
        }
        "parliamentary_grammar" => {
            let parl = |auth| Reading::new(auth, Some(Format::Publication), "parliamentary_grammar");
            if let Some(bill) = get("bill") {
                let mut reading = parl(Authority::Bill);
                reading.fields.bill = bill.split(',').next()
                    .and_then(|head| head.split_whitespace().nth(1)).map(str::to_owned);
                return Some(reading);
            }
            if let Some(committee) = get("committee") {
                let mut reading = parl(Authority::ParliamentaryPaper);
                reading.fields.body = Some(committee);
                reading.fields.year = get("committee_sitting").as_deref().and_then(last_year);
                return Some(reading);
            }
            if let Some(short_bill) = get("short_bill") {
                let mut reading = parl(Authority::Bill);
                reading.fields.bill = short_bill.split(',').next().map(str::trim).map(str::to_owned);
                reading.fields.year = last_year(&short_bill);
                return Some(reading);
            }
            if let Some(official_record) = get("official_record") {
                let mut reading = parl(Authority::Debate);
                reading.fields.body = Some(official_record);
                reading.fields.year = get("official_sitting").as_deref().and_then(last_year);
                return Some(reading);
            }
            let mut reading = parl(Authority::Debate);
            let body = format!("{}{}", get_raw("body").unwrap_or(""), get_raw("record").unwrap_or(""));
            reading.fields.body = Some(body.trim().to_owned());
            reading.fields.session = get("session");
            reading.fields.year = get("sitting").as_deref().and_then(last_year);
            Some(reading)
        }
        "database_grammar" if form_id == "cite.database" => database_from_groups(&get),
        "treaty_grammar" if form_id == "cite.treaty" => Some(treaty_from_groups(&get)),
        "unreported_grammar" if form_id == "cite.case.unreported" => Some(unreported_from_groups(&get)),
        "unreported_grammar" if form_id == "cite.neutral.numberless" => numberless_from_groups(&get),
        "ca_statute_grammar" if form_id == "cite.ca.statute.first" => {
            ca_statute_from_groups(&get, get_raw("schedule_label").is_some())
        }
        "titled_treaty_grammar" | "titled_statute_grammar" => {
            let mut reading = Reading::new(authority, None, reason);
            reading.fields.year = get("year").or_else(|| get("title_year"));
            Some(reading)
        }
        "title_year_statute_grammar" => {
            let mut reading = Reading::new(Authority::Statute, None, "title_year_statute_grammar");
            reading.fields.year = last_year(core);
            Some(reading)
        }
        "article_grammar" if form_id == "cite.journal.article" && !groups.is_empty() => {
            neutral(core).or_else(|| Some(journal_from_groups(&get)))
        }
        "za_reports_grammar" | "ng_part_reports_grammar" | "in_reports_grammar" | "ph_statute_grammar" | "foreign_court_grammar" => match reason {
            "za_reports_grammar" => parse_za_reports(core),
            "ng_part_reports_grammar" => parse_ng_part_reports(core),
            "in_reports_grammar" => parse_in_reports(core, reason),
            "ph_statute_grammar" => parse_ph_statute(core, authority, reason),
            _ => parse_ecli(core, reason),
        }.or_else(|| Some(Reading::plain(authority, reason, relaxed))),
        // Forms that still read from core/registry in `read()`:
        "reporter_grammar"
        | "journal_grammar"
        | "neutral_grammar"
        | "neutral_colon_grammar"
        | "ca_statute_grammar"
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
    let grammar = &*crate::find::US_LAW;
    if !core.starts_with(|c: char| c.is_ascii_digit()) || !grammar.may_match(core) { return None; }
    us_code_fields(&grammar.captures(core)?)
}

pub(crate) fn us_code_fields(captures: &Captures<'_>) -> Option<Reading> {
    let series = group(captures, "reporter")?;
    let authority = if fold(&series) == "cfr" { Authority::Regulation } else { Authority::Statute };
    let mut reading = Reading::new(authority, Some(Format::Code), "code_grammar");
    reading.fields.volume = group(captures, "title");
    reading.fields.series = Some(series);
    reading.fields.section = group(captures, "section");
    reading.jurisdiction = Some("us".to_owned());
    Some(reading)
}

fn journal_from_groups(get: &impl Fn(&str) -> Option<String>) -> Reading {
    let first = |names: &[&str]| names.iter().find_map(|name| get(name));
    let fields = Fields {
        year: first(&["year", "unpaged_year", "open_year", "late_year", "hybrid_year", "vancouver_year"]),
        volume: first(&["volume", "unpaged_volume", "open_volume", "bare_volume", "late_volume", "hybrid_volume", "vancouver_vol", "postyear_vol"]),
        reporter: first(&["journal", "unpaged_journal", "open_journal", "bare_journal", "late_journal", "hybrid_journal", "vancouver_journal", "postyear_journal"]),
        page: first(&["page", "bare_page", "late_page", "hybrid_page", "vancouver_page", "postyear_page"]),
        ..Fields::default()
    };
    let has_issue = get("issue").is_some() || get("bare_issue").is_some();
    if !has_issue {
        if let Some(surface) = fields.reporter.as_deref() {
            if verified_publication(surface) == (true, false) {
                return reported_fields(fields, true, false, None, None);
            }
        }
    }
    let mut reading = Reading::new(Authority::Journal, Some(Format::Publication), "article_grammar");
    reading.fields = fields;
    reading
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
    Some(journal_from_groups(&|name| fancy_group(&captures, name)))
}

/// A book read from its imprint; one a chapter of a collection is found so from its style ([`apply`]).
fn book(core: &str) -> Option<Reading> {
    let captures = whole(&BOOK, core)?;
    Some(book_from_groups(&|name| group(&captures, name)))
}

fn ca_statute_from_groups(get: &impl Fn(&str) -> Option<String>, has_schedule_label: bool) -> Option<Reading> {
    let mut reading = Reading::new(Authority::Statute, Some(Format::StatuteVolume), "statute_grammar");
    let fields = &mut reading.fields;
    if let Some(series) = get("series") {
        fields.series = Some(series);
        fields.year = get("year");
        // The volume as written, where it says more than its year: `1980-81`, `1975(2)`, `1986 (Supp)`.
        fields.volume = get("volume").filter(|volume| fields.year.as_ref() != Some(volume));
        fields.chapter = get("chapter");
        // A schedule with no number of its own (`SO 2000, c 36, Sch`) is the chapter's one schedule.
        fields.schedule = get("schedule")
            .or_else(|| has_schedule_label.then(String::new));
    } else if get("rcs_series").is_some() {
        // The Revised Statutes of Canada written with the Supreme Court Reports' French abbreviation.
        fields.series = Some("RSC".to_owned());
        fields.year = get("rcs_year");
        fields.chapter = get("rcs_chapter");
    } else if let Some(series) = get("compiled_series") {
        fields.series = Some(series);
        fields.chapter = get("compiled_chapter");
        // A chapter's regulation by its number (`RRS c E-9.1 Reg 2`).
        if let Some(regulation) = get("compiled_regulation") {
            fields.regulation = Some(regulation);
            reading.authority = Some(Authority::Regulation);
            reading.format = Some(Format::RegulationSeries);
        }
    } else if let Some(regnal) = get("regnal") {
        fields.regnal = Some(regnal);
        fields.chapter = get("regnal_chapter");
    } else if let Some(stat_year) = get("stat_year") {
        fields.year = Some(stat_year);
        fields.chapter = get("stat_chapter");
    } else {
        reading.authority = Some(Authority::Regulation);
        reading.format = Some(Format::RegulationSeries);
        if let Some(oic) = get("oic_num") {
            fields.series = Some("OIC".to_owned());
            fields.regulation = Some(oic);
        } else if let Some(instrument) = get("instrument") {
            let (series, number) = instrument.split_once('/')?;
            // A federal regulation a territory kept is its own (`SOR/78-68 NT`): the series it is filed under.
            match get("instrument_territory") {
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
        } else if let Some(chapter) = get("consolidated_chapter") {
            fields.series = Some("CRC".to_owned());
            fields.chapter = Some(chapter);
        } else if let Some(series) = get("rr_series") {
            fields.series = Some(series);
            fields.year = get("rr_year");
            fields.regulation = get("rr_number");
        } else if let Some(regulation) = get("fr_regulation") {
            let split = regulation.rfind(char::is_whitespace)?;
            fields.series = Some(regulation[..split].trim().to_owned());
            fields.regulation = Some(regulation[split..].trim().to_owned());
        } else {
            let regulation = get("regulation")?;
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
    Some(reading)
}

/// The Canadian statute and regulation citation shapes.
fn legislation(core: &str) -> Option<Reading> {
    if let Some(captures) = whole(&STATUTE, core) {
        return ca_statute_from_groups(&|name| group(&captures, name), captures.name("schedule_label").is_some());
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

/// Shared reading builder for regional report regexes capturing `year`, `vol`/`vol_bare`, `rep`, `page`, and optional `open`.
fn report_caps_reading(caps: &Captures<'_>, year_group: &str, reason: &'static str, jurisdiction: &str) -> Reading {
    let mut reading = Reading::new(Authority::Case, Some(Format::Reporter), reason);
    reading.open = caps.name("open").map(|m| m.as_str().to_owned());
    reading.bracketed = reading.open.as_deref() == Some("[");
    reading.fields.year = caps.name(year_group).map(|m| m.as_str().to_owned());
    reading.fields.volume = caps.name("vol").or_else(|| caps.name("vol_bare")).map(|m| m.as_str().to_owned());
    reading.fields.reporter = caps.name("rep").map(|m| m.as_str().to_owned());
    reading.fields.page = caps.name("page").map(|m| m.as_str().to_owned());
    reading.jurisdiction = Some(jurisdiction.to_owned());
    reading
}

/// Parse compact South African reports (`2012(8) BCLR 840 CC`, `(2017)(1) SA 468`, `2015 6 SA 388 (WCC)`).
fn parse_za_reports(core: &str) -> Option<Reading> {
    let caps = crate::text::re_static!(
        r"^\(?(?P<year>(?:1[89]|20)\d{2})\)?\s*(?:\((?P<vol>\d{1,2})\)|(?P<vol_bare>\d{1,2}))\s*(?P<rep>All\s+SA|SA(?:LR|CR)?|BCLR)\s+(?P<page>\d{1,4})(?:\s+\(?(?P<court>[A-Za-z]{2,6})\)?)?$"
    ).captures(core.trim())?;
    let mut reading = report_caps_reading(&caps, "year", "za_reports_grammar", "za");
    reading.fields.court_text = caps.name("court").map(|m| m.as_str().to_ascii_uppercase());
    reading.court = reading.fields.court_text.clone();
    Some(reading)
}

/// Parse Nigerian part-parenthetical law reports (`(1992) 9 NWLR (pt 264) 156`, `(1990) 4 NWLR (Part 145) 528`).
fn parse_ng_part_reports(core: &str) -> Option<Reading> {
    let caps = crate::text::re_static!(
        r"^(?P<open>[\[(])(?P<year>(?:19|20)\d{2})[\])]\s*(?:(?P<vol>\d{1,3}(?:\s*[-–]\s*\d{1,3})?)\s+)?(?P<rep>(?:All|ALL)\s+FWLR|FWLR|NWLR|N\.?L\.?L\.?R\.?|S\.?C\.?N\.?J\.?|All\s+NLR|MJSC|S\.?C\.?)\s*\((?:[Pp][Tt]\.?|[Pp]art)\s*(?:\d{1,4}|[IVX]{1,4})\)\s*(?:(?:[Pp]g?|[Pp]age)\.?\s*)?(?P<page>\d{1,5})$"
    ).captures(core.trim())?;
    Some(report_caps_reading(&caps, "year", "ng_part_reports_grammar", "ng"))
}

/// Parse `AIR <year> <court> [page] <num>` and `[(YYYY)] ILR [vol] <Court> <page>` reports.
fn parse_in_reports(core: &str, reason: &'static str) -> Option<Reading> {
    if let Some(caps) = crate::text::re_static!(
        r"^(?:\((?P<year>(?:18|19|20)\d{2})\)\s+)?I\.?L\.?R\.?\s+(?:\((?P<year2>(?:18|19|20)\d{2})\)\s+|(?P<vol>\d{1,4})\s+)?(?P<court>[A-Za-z. ]{2,16})\s+(?P<page>\d{1,5})$"
    ).captures(core.trim()) {
        let mut reading = Reading::new(Authority::Case, Some(Format::Reporter), reason);
        reading.fields.year = caps.name("year").or_else(|| caps.name("year2")).map(|m| m.as_str().to_owned());
        reading.fields.volume = caps.name("vol").map(|m| m.as_str().to_owned());
        let court = caps.name("court")?.as_str().trim();
        reading.fields.reporter = Some(format!("ILR {court}"));
        reading.fields.page = caps.name("page").map(|m| m.as_str().to_owned());
        reading.jurisdiction = Some("in".to_owned());
        return Some(reading);
    }
    let tokens: Vec<&str> = core.split_whitespace().collect();
    if tokens.len() < 4 || fold(tokens[0]) != "air" {
        return None;
    }
    let year = tokens[1];
    if year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let page = *tokens.last()?;
    if page.is_empty() || !page.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut middle = &tokens[2..tokens.len() - 1];
    if middle.len() >= 2
        && middle
            .last()
            .is_some_and(|w| matches!(w.to_ascii_lowercase().as_str(), "page" | "p." | "p"))
    {
        middle = &middle[..middle.len() - 1];
    }
    if middle.is_empty() {
        return None;
    }
    let mut reading = Reading::new(Authority::Case, Some(Format::Reporter), reason);
    reading.fields.reporter = Some("AIR".to_owned());
    reading.fields.reporter_canonical = Some("AIR".to_owned());
    reading.fields.reporter_id = Some("air-in".to_owned());
    reading.fields.year = Some(year.to_owned());
    reading.fields.court_text = Some(middle.join(" "));
    reading.fields.page = Some(page.to_owned());
    reading.jurisdiction = Some("in".to_owned());
    Some(reading)
}

/// Parse numbered Philippine enactments (`Republic Act No. 3019`, `PD 478`, `E.O. No. 98`, `B.P. Blg. 129`, `C.A. No. 141`).
fn parse_ph_statute(core: &str, authority: Authority, reason: &'static str) -> Option<Reading> {
    let caps = crate::text::re_static!(
        r"^(?P<series>R\.?A\.?|Republic\s+Act|E\.?O\.?|Executive\s+Order|P\.?D\.?|Presidential\s+Decree|B\.?P\.?|C\.?A\.?)\s*(?:Blg\.?\s*)?(?:No\.?\s*)?(?P<chapter>\d{1,6})(?:\s+of\s+(?P<year>(?:19|20)\d{2}))?$"
    ).captures(core.trim())?;
    let mut reading = Reading::new(authority, Some(Format::StatuteVolume), reason);
    reading.fields.series = caps.name("series").map(|m| m.as_str().to_owned());
    reading.fields.chapter = caps.name("chapter").map(|m| m.as_str().to_owned());
    reading.fields.year = caps.name("year").map(|m| m.as_str().to_owned());
    reading.jurisdiction = Some("ph".to_owned());
    Some(reading)
}

/// Parse an ECLI token embedded in a `foreign_court_grammar` span (e.g. `C-165/16, EU:C:2017:862`).
fn parse_ecli(core: &str, reason: &'static str) -> Option<Reading> {
    for raw in core.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')')) {
        let token = raw.strip_prefix("ECLI:").unwrap_or(raw);
        let Some(rest) = token.strip_prefix("EU:") else {
            continue;
        };
        let mut parts = rest.split(':');
        let (Some(court), Some(year), Some(num)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if parts.next().is_some()
            || !(1..=4).contains(&court.len())
            || !court.bytes().all(|b| b.is_ascii_uppercase())
            || year.len() != 4
            || !year.bytes().all(|b| b.is_ascii_digit())
            || num.is_empty()
            || !num.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            continue;
        }
        let mut reading = Reading::new(Authority::Case, Some(Format::Database), reason);
        reading.fields.reporter = Some("ECLI".to_owned());
        reading.fields.year = Some(year.to_owned());
        reading.fields.number = Some(token.to_owned());
        reading.jurisdiction = Some("int".to_owned());
        return Some(reading);
    }
    None
}

pub(crate) fn read(core: &str, reason: &str) -> Option<Reading> {
    if let Some(air_reason) = ["reporter_grammar", "in_reports_grammar"].into_iter().find(|&r| r == reason) {
        if let Some(reading) = parse_in_reports(core, air_reason) {
            return Some(reading);
        }
    }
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
        "treaty_grammar" => return treaty(core),
        "database_grammar" => return database(core),
        "ca_statute_grammar" => return legislation(core),
        "titled_statute_grammar" => {
            if let Some(captures) = whole(&STATUTE_TITLED, core) {
                let mut reading = Reading::new(Authority::Statute, None, "titled_statute_grammar");
                reading.fields.year = group(&captures, "year").or_else(|| group(&captures, "title_year"));
                return Some(reading);
            }
        }
        "statute_grammar" => return us_code(core).or_else(|| legislation(core)),
        _ => {}
    }
    const STRUCTURAL_REASONS: [&str; 9] = [
        "", "reporter_grammar", "journal_grammar", "neutral_grammar", "ca_statute_grammar",
        "titled_statute_grammar", "database_grammar", "treaty_grammar",
        "constitution_name_grammar",
    ];
    if !STRUCTURAL_REASONS.contains(&reason) {
        if reason == "foreign_court_grammar" {
            if let Some(reading) = parse_ecli(core, "foreign_court_grammar") {
                return Some(reading);
            }
        }
        if let Some((static_reason, authority, relaxed)) = form_for_reason(reason) {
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

