use super::candidates::holds_year;
use super::{Reading, CANLII, DATED, FRENCH_REPORTER, FRENCH_SERIES, INSTRUMENT_KIND, NEUTRAL, PARENTHESIZED, ROUTING};
use crate::find::{form_for_reason, linear_form, JOURNAL_CUE};
use crate::model::{Authority, Fields, Format};
use crate::registry::registry;
use legal_grammar::CompiledEcmascriptGrammar;
use legal_text::fold;
use regex::Captures;

type GetFn<'a> = dyn Fn(&str) -> Option<String> + 'a;

fn is_digits(s: &str) -> bool { !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) }
fn whole<'t>(p: &CompiledEcmascriptGrammar, core: &'t str) -> Option<Captures<'t>> {
    p.find(core).filter(|m| m.start() == 0 && m.end() == core.len()).and_then(|_| p.captures(core))
}
fn group(c: &Captures<'_>, name: &str) -> Option<String> {
    c.name(name).map(|m| m.as_str().trim().to_owned()).filter(|v| !v.is_empty())
}
fn first_of(get: &GetFn<'_>, names: &[&str]) -> Option<String> { names.iter().find_map(|n| get(n)) }
fn with_whole<T>(p: &CompiledEcmascriptGrammar, core: &str, f: impl FnOnce(&GetFn<'_>) -> T) -> Option<T> {
    let c = whole(p, core)?;
    Some(f(&|n| group(&c, n)))
}
fn last_year(value: &str) -> Option<String> {
    let b = value.as_bytes();
    (0..b.len().saturating_sub(3)).rev()
        .find(|&i| b[i..i + 4].iter().all(u8::is_ascii_digit)
            && !b.get(i + 4).is_some_and(u8::is_ascii_digit) && (i == 0 || !b[i - 1].is_ascii_digit()))
        .map(|i| value[i..i + 4].to_owned())
}
fn r_new(auth: Authority, fmt: Option<Format>, reason: &'static str, jur: Option<&str>) -> Reading {
    Reading { jurisdiction: jur.map(Into::into), ..Reading::new(auth, fmt, reason) }
}
fn r_with(mut r: Reading, init: impl FnOnce(&mut Reading)) -> Option<Reading> { init(&mut r); Some(r) }
fn verified_pub(surface: &str) -> (bool, bool) {
    (registry().any_reporter_by_surface(surface, |r, _| r.verified()),
        registry().any_journal_by_surface(surface, super::super::registry::Journal::verified))
}
fn canlii_reading(year: Option<String>, number: Option<String>) -> Reading {
    let mut r = Reading::new(Authority::Case, Some(Format::CanLii), "canlii_grammar");
    (r.fields.year, r.fields.number, r.fields.reporter) = (year, number, Some("CanLII".to_owned()));
    r
}

pub(super) fn neutral(core: &str) -> Option<Reading> {
    for (entry, pat, bracketed) in [
        ("cite.neutral.tribunal", linear_form("cite.neutral.tribunal"), false),
        ("cite.neutral.bracketed", linear_form("cite.neutral.bracketed"), true),
        ("cite.neutral.colon", linear_form("cite.neutral.colon"), false),
        ("cite.neutral", &*NEUTRAL, false),
        ("cite.neutral.parenthesized", &*PARENTHESIZED, false),
    ] {
        let Some(c) = whole(pat, core) else { continue };
        let mut surface = group(&c, "court")?;
        if crate::text::matches_ascii_ci(&surface, &["ISSN", "ISBN", "ISMN"]) { return None; }
        if matches!(entry, "cite.neutral.parenthesized" | "cite.neutral.colon") {
            if entry == "cite.neutral.parenthesized" && surface == "CanLII" {
                return Some(canlii_reading(group(&c, "year"), group(&c, "num")));
            }
            if !registry().has_court_surface(&surface) { return None; }
        }
        if let Some(div) = group(&c, "division") {
            let divided = format!("{surface} {div}");
            if registry().has_court_surface(&divided) { surface = divided; }
        }
        if !registry().has_court_surface(&surface) && verified_pub(&surface) != (false, false) { return None; }
        let mut r = Reading::new(Authority::Case, Some(Format::Neutral), "neutral_grammar");
        if entry != "cite.neutral.bracketed" {
            if let Some(canon) = legal_grammar::canonical_group(entry, "court", &surface) {
                if !canon.chars().eq(surface.chars().filter(|&ch| ch != '.').flat_map(char::to_lowercase)) {
                    r.language = Some("fr");
                }
            }
        }
        (r.fields.year, r.fields.number) = (group(&c, "year"), group(&c, "num"));
        (r.fields.series, r.court, r.bracketed) = (Some(surface.clone()), Some(surface), bracketed);
        return Some(r);
    }
    None
}

fn canlii(core: &str) -> Option<Reading> {
    let c = whole(&CANLII, core)?;
    Some(canlii_reading(group(&c, "year"), group(&c, "number")))
}

fn database_from(get: &GetFn<'_>) -> Option<Reading> {
    let mut r = Reading::new(Authority::Case, Some(Format::Database), "database_grammar");
    let (jur, lang, br, yr, rep, num) = match (
        get("service"), get("paren_wl_year"), get("ql_service"), get("soquij"),
        get("exp_year"), get("manu_court"), get("ecli").or_else(|| get("ce_ecli")), get("eklr"), get("ph_gr"),
    ) {
        (Some(s), ..) => (None, None, false, get("year"), s, get("number")),
        (_, Some(y), ..) => (None, None, false, Some(y), "WL".into(), get("paren_wl_number")),
        (_, _, Some(s), ..) => (None, None, true, get("ql_year"), s, get("ql_number")),
        (_, _, _, Some(s), ..) => {
            let num = get("soquij_number")?;
            (None, Some("fr"), false, num.get(..4).map(str::to_owned), s, Some(num))
        }
        (_, _, _, _, Some(y), ..) => (None, Some("fr"), false, Some(y), "EXP".into(), get("exp_number")),
        (_, _, _, _, _, Some(ct), ..) => {
            r.fields.court_text = Some(ct);
            (Some("in"), None, false, get("manu_year"), "MANU".into(), get("manu_number"))
        }
        (_, _, _, _, _, _, Some(ecli), ..) => (
            Some("int"), None, false, get("ecli_year").or_else(|| get("ce_year")),
            "ECLI".into(), Some(ecli.strip_prefix("ECLI:").unwrap_or(&ecli).into()),
        ),
        (_, _, _, _, _, _, _, Some(s), _) => (Some("ke"), None, true, get("eklr_year"), s, None),
        (_, _, _, _, _, _, _, _, Some(gr)) => {
            let num = gr.split_whitespace().last().map(str::to_owned);
            r.fields.docket = Some(gr);
            (Some("ph"), None, false, get("year"), "G.R.".into(), num)
        }
        _ => (None, Some("fr"), false, None, "AZ".into(), get("azimut_number")),
    };
    (r.jurisdiction, r.language, r.bracketed) = (jur.map(Into::into), lang, br);
    (r.fields.year, r.fields.reporter, r.fields.number) = (yr, Some(rep), num);
    Some(r)
}

fn treaty_from(get: &GetFn<'_>) -> Reading {
    let mut r = Reading::new(Authority::Treaty, Some(Format::Publication), "treaty_grammar");
    let f = &mut r.fields;
    if let Some(s) = get("series") { (f.volume, f.page, f.series) = (get("volume"), get("page"), Some(s)); }
    else if let Some(s) = get("ts_series") { (f.year, f.number, f.series) = (get("ts_year"), get("ts_number"), Some(s)); }
    else { (f.series, f.number) = get("tias").map_or_else(|| (get("ets"), get("ets_number")), |t| (Some(t), get("tias_number"))); }
    if matches!(f.series.as_deref().map(fold).as_deref(), Some("rtnu" | "rtcan" | "ste" | "stce")) { r.language = Some("fr"); }
    r
}

fn unreported_from(get: &GetFn<'_>) -> Reading {
    let mut r = Reading::new(Authority::Case, Some(Format::Docket), "unreported_grammar");
    let f = &mut r.fields;
    (f.year, f.month, f.day, f.place, f.docket, r.court) = (
        first_of(get, &["year", "bare_year", "hr_year"]),
        first_of(get, &["month", "bare_month"]),
        first_of(get, &["day", "bare_day"]),
        first_of(get, &["place", "city"]),
        first_of(get, &["docket", "fed_docket", "city_docket"]),
        first_of(get, &["court", "court_after", "court_code", "bare_court", "city_court", "hr_court"]));
    r
}

fn numberless_from(get: &GetFn<'_>) -> Option<Reading> {
    let surface = get("court")?;
    if !registry().has_court_surface(&surface) || verified_pub(&surface) != (false, false) { return None; }
    r_with(Reading::new(Authority::Case, Some(Format::Docket), "unreported_grammar"),
        |r| (r.fields.year, r.court) = (get("year"), Some(surface)))
}

fn book_from(get: &GetFn<'_>) -> Reading {
    let mut r = Reading::new(Authority::Book, Some(Format::Publication), "book_grammar");
    let f = &mut r.fields;
    (f.edition, f.page, f.place) = (get("edition").or_else(|| get("bare_ed")), get("first_page"), get("place"));
    let city_comma = get("city_comma_imprint");
    let imp = first_of(get, &[
        "imprint", "edition_imprint", "publisher_imprint", "city_comma_imprint",
        "bare_ed_imprint", "bb_book_imprint", "year_press_imprint",
    ]);
    if let Some(imp) = imp {
        f.year = last_year(&imp);
        if let Some((pl, rest)) = city_comma.as_deref().and_then(|s| s.split_once(','))
            .or_else(|| f.place.is_none().then(|| imp.split_once(':')).flatten())
        {
            (f.place, f.publisher) = (Some(pl.trim().to_owned()), rest.split(',').next().map(|v| v.trim().to_owned()));
        } else {
            f.publisher = imp.split([',', ';']).map(str::trim)
                .find(|part| !part.is_empty() && !is_digits(part)).map(str::to_owned);
        }
    } else { f.year = get("collection_year"); }
    r
}

fn westminster_from(get: &GetFn<'_>, reason: &'static str) -> Reading {
    let auth = if ["house", "au_record", "nz_record"].iter().any(|n| get(n).is_some()) {
        Authority::Debate
    } else { Authority::ParliamentaryPaper };
    let mut r = Reading::new(auth, Some(Format::Publication), reason);
    let f = &mut r.fields;
    (f.body, f.volume, f.page, f.series, f.number, f.session) = (
        first_of(get, &["house", "chamber", "paper_house"]),
        first_of(get, &["volume", "nz_volume"]),
        first_of(get, &["column", "nz_page"]),
        first_of(get, &["command_series", "nz_record"]),
        first_of(get, &["command_number", "paper_number"]),
        get("paper_session"),
    );
    f.year = get("command_year").or_else(|| first_of(get, &["sitting", "au_sitting"]).as_deref().and_then(last_year));
    r
}

fn parliamentary_from<'t>(get: &GetFn<'_>, raw: &dyn Fn(&str) -> Option<&'t str>, reason: &'static str) -> Reading {
    if let Some(bill) = get("bill").or_else(|| get("short_bill")) {
        let mut r = Reading::new(Authority::Bill, Some(Format::Publication), reason);
        let head = bill.split(',').next();
        if raw("bill").is_some() { r.fields.bill = head.and_then(|h| h.split_whitespace().nth(1)).map(str::to_owned); }
        else { (r.fields.bill, r.fields.year) = (head.map(|h| h.trim().to_owned()), last_year(&bill)); }
        return r;
    }
    if let Some((b, sit, auth)) = [
        ("committee", "committee_sitting", Authority::ParliamentaryPaper),
        ("official_record", "official_sitting", Authority::Debate),
    ].into_iter().find_map(|(bk, sk, auth)| get(bk).map(|b| (b, sk, auth))) {
        let mut r = Reading::new(auth, Some(Format::Publication), reason);
        (r.fields.body, r.fields.year) = (Some(b), get(sit).as_deref().and_then(last_year));
        return r;
    }
    let mut r = Reading::new(Authority::Debate, Some(Format::Publication), reason);
    let body = format!("{}{}", raw("body").unwrap_or(""), raw("record").unwrap_or(""));
    (r.fields.body, r.fields.session, r.fields.year) = (
        Some(body.trim().to_owned()), get("session"), get("sitting").as_deref().and_then(last_year));
    r
}

pub(crate) fn is_command_paper(text: &str) -> bool {
    linear_form("cite.parliamentary.commonwealth").captures(text).is_some_and(|c|
        c.name("command_series").is_some() && c.get(0).is_some_and(|w| w.len() == text.len()))
}

pub(crate) fn from_form(
    text: &str, form_id: &str, reason: &'static str, authority: Authority, relaxed: bool,
    span: &std::ops::Range<usize>, groups: &[(&str, std::ops::Range<usize>)],
) -> Option<Reading> {
    let get_raw = |name: &str| groups.iter().find(|(n, _)| *n == name).map(|(_, r)| &text[r.clone()]);
    let get = |name: &str| get_raw(name).map(|s| s.trim().to_owned()).filter(|v| !v.is_empty());
    let core = &text[span.clone()];
    match reason {
        "foreign_statute_grammar" => match form_id {
            "cite.foreign.titled-statute" if get_raw("chapter").is_none() =>
                r_with(Reading::new(authority, None, reason), |r| {
                    r.fields.year = get("year");
                    r.jurisdiction = get_raw("jur_code")
                        .and_then(|c| crate::text::word_map_get("jur_map", c.trim()).map(Into::into));
                }),
            "cite.foreign.titled-statute" => None,
            "cite.foreign.eu" => r_with(Reading::plain(authority, reason, relaxed), |r| {
                (r.fields.series, r.fields.number) = (get("eu_series"), get("eu_number"));
            }),
            "cite.foreign.uk-instrument" if core.starts_with("S.I. No") || core.starts_with("SI No") =>
                Some(r_new(Authority::Regulation, Some(Format::RegulationSeries), reason, Some("ie"))),
            "cite.foreign.uk-instrument" if [
                "SI ", "S.I. ", "SSI ", "WSI ", "SR ", "S.R. ", "SR&O ", "ASP ", "NAWM ", "anaw ", "asc ", "asp ", "nia ",
            ].iter().any(|p| core.starts_with(p)) =>
                Some(r_new(authority, Some(Format::StatuteVolume), reason, Some("uk"))),
            _ if get_raw("session").is_some() || get_raw("series").is_some() => {
                let is_sess = get_raw("session").is_some();
                let fmt = if is_sess { Format::StatuteVolume } else { Format::Code };
                r_with(r_new(authority, Some(fmt), reason, Some("us")), |r| {
                    (r.fields.series, r.fields.volume) = (get(if is_sess { "session" } else { "series" }), get("volume"));
                    if is_sess { r.fields.page = get("page"); }
                    else { (r.fields.chapter, r.fields.section) = (get("chapter"), get("section")); }
                })
            }
            _ => Some(Reading::plain(authority, reason, relaxed)),
        },
        "online_grammar" => r_with(r_new(Authority::Webpage, Some(Format::Url), reason, None),
            |r| r.fields.url = Some(core.replace(['\u{200b}', '\u{00ad}', '\u{feff}'], ""))),
        "charter_grammar" => r_with(r_new(Authority::Constitution, Some(Format::StatuteVolume), reason, Some("ca")),
            |r| (r.fields.year, r.fields.chapter) = (Some("1982".into()), Some("11".into()))),
        "employment_tribunal_grammar" => r_with(r_new(Authority::Case, Some(Format::Docket), reason, Some("uk")),
            |r| (r.fields.docket, r.court) = (get("docket").map(|d| d.to_uppercase()), Some("ET".into()))),
        "commonwealth_docket_grammar" => r_with(r_new(Authority::Case, Some(Format::Docket), reason, None),
            |r| r.fields.docket = Some(core.to_owned())),
        "court_file_grammar" if form_id == "cite.ca.court-file" => r_with(
            r_new(Authority::Case, Some(Format::Docket), reason, Some("ca")),
            |r| r.fields.docket = first_of(&get, &[
                "docket", "commercial_docket", "tribunal_docket", "fc_docket", "action_docket",
                "estate_docket", "auc_docket", "soquij", "decision", "order_docket", "oipc_order",
            ])),
        "securities_grammar" if form_id == "cite.ca.gazette" => {
            let either = |m: &str, c: &str| get(m).or_else(|| get(c));
            let (part, page) = either("part", "canlii_part").zip(either("page", "canlii_page"))
                .unwrap_or_else(|| (String::new(), String::new()));
            if part.is_empty() { return Some(Reading::plain(authority, reason, relaxed)); }
            r_with(r_new(Authority::Regulation, Some(Format::RegulationSeries), reason, None), |r| {
                (r.fields.series, r.fields.year) = (either("gazette", "canlii_gazette"), either("year", "canlii_year"));
                let part = match part.as_str() { "I" => "1", "II" => "2", "III" => "3", p => p };
                let seq = get("canlii_sequence").map(|s| format!(" [{s}]")).unwrap_or_default();
                r.fields.regulation = Some(format!("{part}, {page}{seq}"));
            })
        }
        "hk_instrument_grammar" | "nz_rule_grammar" => {
            let (jur, title) = if reason == "hk_instrument_grammar" {
                ("hk", if get_raw("basic").is_some() { "Basic Law" } else { "Hong Kong Bill of Rights" })
            } else { ("nz", if get_raw("high").is_some() { "High Court Rules" } else { "District Court Rules" }) };
            r_with(r_new(authority, None, reason, Some(jur)), |r| r.fields.instrument_title = Some(title.into()))
        }
        "numbered_statute_grammar" => r_with(r_new(Authority::Statute, Some(Format::StatuteVolume), reason, None),
            |r| (r.fields.number, r.fields.year) = (get("number"), get("year").or_else(|| get("slash_year")))),
        "cap_statute_grammar" => r_with(r_new(Authority::Statute, Some(Format::StatuteVolume), reason, None), |r| {
            (r.fields.series, r.fields.chapter, r.fields.year) = (
                Some("Cap".into()), first_of(&get, &["chapter", "chap_col", "chap_lc"]), get("year"));
        }),
        "ca_statute_supp_grammar" => r_with(r_new(Authority::Statute, Some(Format::StatuteVolume), "ca_statute_grammar", Some("ca")),
            |r| (r.fields.series, r.fields.year, r.fields.chapter) = (get("series"), get("year"), get("chapter"))),
        "book_grammar" if form_id == "cite.book.imprint" => Some(book_from(&get)),
        "conference_grammar" | "relaxed_article_grammar" | "relaxed_unpaged_article_grammar" => r_with(
            Reading { relaxed, ..Reading::new(authority, Some(Format::Publication), reason) },
            |r| (r.fields.year, r.fields.volume, r.fields.reporter, r.fields.page) =
                (get("year"), get("volume"), get("journal"), get("page"))),
        "westminster_grammar" => Some(westminster_from(&get, reason)),
        "parliamentary_grammar" => Some(parliamentary_from(&get, &get_raw, reason)),
        "database_grammar" if form_id == "cite.database" => database_from(&get),
        "treaty_grammar" if form_id == "cite.treaty" => Some(treaty_from(&get)),
        "unreported_grammar" if form_id == "cite.case.unreported" => Some(unreported_from(&get)),
        "unreported_grammar" if form_id == "cite.neutral.numberless" => numberless_from(&get),
        "ca_statute_grammar" if form_id == "cite.ca.statute.first" => ca_statute_from(&get, get_raw("schedule_label").is_some()),
        "titled_treaty_grammar" | "titled_statute_grammar" => r_with(Reading::new(authority, None, reason),
            |r| r.fields.year = get("year").or_else(|| get("title_year"))),
        "title_year_statute_grammar" => r_with(Reading::new(Authority::Statute, None, reason), |r| r.fields.year = last_year(core)),
        "article_grammar" if form_id == "cite.journal.article" && !groups.is_empty() =>
            neutral(core).or_else(|| Some(journal_from(&get))),
        "za_reports_grammar" | "ng_part_reports_grammar" | "ng_lpelr_grammar" | "in_reports_grammar"
        | "ph_statute_grammar" | "foreign_court_grammar" => parse_special(core, authority, reason)
            .or_else(|| Some(Reading::plain(authority, reason, relaxed))),
        "reporter_grammar" if form_id == "cite.au.bpr" => r_with(
            r_new(Authority::Case, Some(Format::Reporter), reason, Some("au")),
            |r| (r.fields.year, r.fields.volume, r.fields.reporter, r.fields.page) =
                (get("year"), get("volume"), Some("BPR".into()), get("page"))),
        "reporter_grammar" | "journal_grammar" | "neutral_grammar" | "neutral_colon_grammar"
        | "ca_statute_grammar" | "database_grammar" | "treaty_grammar" | "constitution_name_grammar"
        | "unreported_grammar" | "article_grammar" | "us_journal_grammar" => None,
        _ => Some(Reading::plain(authority, reason, relaxed)),
    }
}

fn reported_from_parts(c: &Captures<'_>, journal: bool, unbr_year: Option<&str>) -> Option<Reading> {
    let fields = Fields {
        reporter: Some(group(c, "reporter")?), year: group(c, "year").or_else(|| unbr_year.map(str::to_owned)),
        volume: group(c, "volume"), page: group(c, "page"), ..Fields::default()
    };
    Some(reported_fields(fields, journal, false, group(c, "open"), c.name("at").map(|m| m.start())))
}

pub(crate) fn reported_fields(
    fields: Fields, journal: bool, issued: bool, open: Option<String>, short_at: Option<usize>,
) -> Reading {
    let surface = fields.reporter.as_deref().expect("reporter grammar capture");
    let (known_rep, known_jour) = verified_pub(surface);
    let is_journal = issued || (journal && (!known_rep || known_jour))
        || (known_jour && !known_rep) || (!known_rep && JOURNAL_CUE.is_match(surface));
    let (auth, fmt, rsn) = if is_journal { (Authority::Journal, Some(Format::Publication), "journal_grammar") }
        else { (Authority::Case, Some(Format::Reporter), "reporter_grammar") };
    let mut r = Reading::new(auth, fmt, rsn);
    (r.short_at, r.bracketed, r.open) = (short_at, open.as_deref() == Some("["), open);
    if matches!(surface.as_bytes().first(), Some(b'R' | b'C' | b'B' | b'J')) && FRENCH_REPORTER.is_match(surface) {
        r.language = Some("fr");
    }
    r.fields = fields;
    r.fields.page = r.fields.page.filter(|p| !p.bytes().all(|b| b == b'_'));
    if r.fields.year.is_none() && r.fields.volume.as_deref().is_some_and(|v| v.len() == 4) {
        let as_year = r.fields.volume.as_deref().and_then(|v| v.parse::<u16>().ok());
        let (mut any, mut all_yv, mut any_run, mut run_yv) = (false, true, false, true);
        for (rep, _) in registry().surface_reporter_run(r.fields.reporter.as_deref().unwrap_or_default()) {
            let yv = rep.year_volume();
            (any, all_yv) = (true, all_yv && yv);
            if as_year.is_some_and(|y| holds_year(rep, y)) { (any_run, run_yv) = (true, run_yv && yv); }
        }
        if if any_run { run_yv } else { any && all_yv } { r.fields.year = r.fields.volume.take(); }
    }
    r
}

fn us_code(core: &str) -> Option<Reading> {
    if !core.starts_with(|c: char| c.is_ascii_digit()) { return None; }
    let (_, title, rep, sec) = crate::find::find_us_law_matches(core).into_iter()
        .find(|(span, ..)| span.start == 0 && span.end == core.len())?;
    us_code_reading_parts(core[title].trim(), core[rep].trim(), core[sec].trim())
}

pub(crate) fn us_code_reading_parts(title: &str, reporter: &str, section: &str) -> Option<Reading> {
    if title.is_empty() || reporter.is_empty() || section.is_empty() { return None; }
    let is_cfr = reporter.bytes().filter(u8::is_ascii_alphanumeric).map(|b| b.to_ascii_lowercase()).eq(*b"cfr");
    let auth = if is_cfr { Authority::Regulation } else { Authority::Statute };
    r_with(r_new(auth, Some(Format::Code), "code_grammar", Some("us")), |r| {
        (r.fields.volume, r.fields.series, r.fields.section) = (Some(title.into()), Some(reporter.into()), Some(section.into()));
    })
}

fn journal_from(get: &GetFn<'_>) -> Reading {
    let fields = Fields {
        year: first_of(get, &["year", "unpaged_year", "open_year", "late_year", "hybrid_year", "vancouver_year"]),
        volume: first_of(get, &["volume", "unpaged_volume", "open_volume", "bare_volume", "late_volume", "hybrid_volume", "vancouver_vol", "postyear_vol"]),
        reporter: first_of(get, &["journal", "unpaged_journal", "open_journal", "bare_journal", "late_journal", "hybrid_journal", "vancouver_journal", "postyear_journal"]),
        page: first_of(get, &["page", "bare_page", "late_page", "hybrid_page", "vancouver_page", "postyear_page"]),
        ..Fields::default()
    };
    if get("issue").is_none() && get("bare_issue").is_none() {
        if let Some(surface) = fields.reporter.as_deref() {
            if verified_pub(surface) == (true, false) { return reported_fields(fields, true, false, None, None); }
        }
    }
    Reading { fields, ..Reading::new(Authority::Journal, Some(Format::Publication), "article_grammar") }
}

fn journal_article(core: &str) -> Option<Reading> {
    fn ending<'t>(text: &'t str, core: &str) -> Option<legal_grammar::GrammarCaptures<'t>> {
        crate::find::JOURNAL_ARTICLE.captures(text).ok().flatten()
            .filter(|c| c.get(0).is_some_and(|w| w.end() == text.len() && w.start() == text.len() - core.len()))
    }
    let quoted = format!("\u{201d} {core}");
    let c = ending(core, core).or_else(|| ending(&quoted, core))?;
    Some(journal_from(&|name| c.name(name).map(|m| m.as_str().trim().to_owned()).filter(|v| !v.is_empty())))
}

fn ca_statute_from(get: &GetFn<'_>, has_schedule_label: bool) -> Option<Reading> {
    let mut r = Reading::new(Authority::Statute, Some(Format::StatuteVolume), "statute_grammar");
    let f = &mut r.fields;
    if let Some(series) = get("series") {
        (f.series, f.year, f.chapter) = (Some(series), get("year"), get("chapter"));
        f.volume = get("volume").filter(|v| f.year.as_ref() != Some(v));
        f.schedule = get("schedule").or_else(|| has_schedule_label.then(String::new));
    } else if get("rcs_series").is_some() {
        (f.series, f.year, f.chapter) = (Some("RSC".into()), get("rcs_year"), get("rcs_chapter"));
    } else if let Some(series) = get("compiled_series") {
        (f.series, f.chapter) = (Some(series), get("compiled_chapter"));
        if let Some(reg) = get("compiled_regulation") {
            (f.regulation, r.authority, r.format) = (Some(reg), Some(Authority::Regulation), Some(Format::RegulationSeries));
        }
    } else if let Some(regnal) = get("regnal") {
        (f.regnal, f.chapter) = (Some(regnal), get("regnal_chapter"));
    } else if let Some(yr) = get("stat_year").or_else(|| get("yr_jur")) {
        (f.year, f.chapter) = (Some(yr), get("stat_chapter"));
    } else {
        (r.authority, r.format) = (Some(Authority::Regulation), Some(Format::RegulationSeries));
        if let Some(oic) = get("oic_num") {
            (f.series, f.regulation) = (Some("OIC".into()), Some(oic));
        } else if let Some(inst) = get("instrument") {
            let (series, num) = inst.split_once('/')?;
            match get("instrument_territory") {
                Some(t) => (f.series, f.regulation) = (Some(format!("{series} ({t})")), Some(format!("{num} {t}"))),
                None => (f.series, f.regulation, r.jurisdiction) = (Some(series.into()), Some(num.into()), Some("ca".into())),
            }
        } else if let Some(ch) = get("consolidated_chapter") {
            (f.series, f.chapter) = (Some("CRC".into()), Some(ch));
        } else if let Some(series) = get("rr_series") {
            (f.series, f.year, f.regulation) = (Some(series), get("rr_year"), get("rr_number"));
        } else if let Some(reg) = get("fr_regulation") {
            let sp = reg.rfind(char::is_whitespace)?;
            (f.series, f.regulation) = (Some(reg[..sp].trim().into()), Some(reg[sp..].trim().into()));
        } else {
            let reg = get("regulation")?;
            let sp = reg.rfind("Reg").map(|i| i + 3).filter(|&i| !reg[i..].starts_with(|c: char| c.is_ascii_alphabetic()))
                .or_else(|| reg.rfind("OIC").map(|i| i + 3)).map(|i| {
                    let rest = reg[i..].trim_start_matches('.').trim_start();
                    reg.len() - rest.strip_prefix("(Nu)").unwrap_or(rest).len()
                }).unwrap_or_else(|| {
                    let d = reg.find(|c: char| c.is_ascii_digit()).unwrap_or(0);
                    reg[..d].char_indices().rev().find(|(_, c)| c.is_whitespace())
                        .filter(|_| d > 0).map_or(d, |(i, sp)| i + sp.len_utf8())
                });
            (f.series, f.regulation) = (Some(reg[..sp].trim().trim_end_matches('.').into()), Some(reg[sp..].trim().into()));
        }
    }
    if f.series.as_deref().is_some_and(|s| FRENCH_SERIES.is_match(s)) { r.language = Some("fr"); }
    Some(r)
}

fn titled_statute(core: &str) -> Option<Reading> {
    let c = whole(linear_form("cite.statute.titled"), core)?;
    r_with(Reading::new(Authority::Statute, None, "titled_statute_grammar"),
        |r| r.fields.year = group(&c, "year").or_else(|| group(&c, "title_year")))
}

fn legislation(core: &str) -> Option<Reading> {
    if let Some(c) = whole(linear_form("cite.ca.statute.first"), core) {
        return ca_statute_from(&|n| group(&c, n), c.name("schedule_label").is_some());
    }
    if let Some(r) = titled_statute(core) { return Some(r); }
    let ca = whole(&ROUTING, core).and_then(|c| group(&c, "ca_statute"))?;
    let (series, year) = ca.rsplit_once(char::is_whitespace)?;
    r_with(Reading::new(Authority::Statute, Some(Format::StatuteVolume), "statute_grammar"),
        |r| (r.fields.series, r.fields.year) = (Some(series.trim().into()), Some(year.into())))
}

pub(super) fn instrument_kind(title: &str, r: &mut Reading) {
    let Some(c) = INSTRUMENT_KIND.captures(title.trim()) else { return };
    if c.name("constitution").is_some() { r.authority = Some(Authority::Constitution); }
    else if c.name("court_rule").is_some() { r.authority = Some(Authority::CourtRule); }
    else if c.name("treaty").is_some() && r.format.is_none() && !title.split(|ch: char| !ch.is_alphabetic())
        .any(|w| crate::text::matches_ascii_ci(w, &["act", "acts", "ordinance", "bill", "measure", "adhiniyam", "sanhita"]))
    { r.authority = Some(Authority::Treaty); }
    else if c.name("regulation").is_some() && r.format.is_none() { r.authority = Some(Authority::Regulation); }
}

fn report_caps(c: &Captures<'_>, reason: &'static str, jur: &str, upper: Option<bool>) -> Reading {
    let mut r = r_new(Authority::Case, Some(Format::Reporter), reason, Some(jur));
    (r.open, r.bracketed) = (group(c, "open"), group(c, "open").as_deref() == Some("["));
    (r.fields.year, r.fields.volume, r.fields.reporter, r.fields.page) = (
        group(c, "year").or_else(|| group(c, "year2")),
        group(c, "vol").or_else(|| group(c, "vol_bare")),
        group(c, "rep").or_else(|| group(c, "ilr_court").map(|ct| format!("ILR {ct}"))),
        group(c, "page"));
    if let Some(up) = upper {
        r.fields.court_text = group(c, "court").map(|ct| if up { ct.to_ascii_uppercase() } else { ct });
        r.court.clone_from(&r.fields.court_text);
    }
    r
}

fn parse_in_reports(core: &str, reason: &'static str) -> Option<Reading> {
    if let Some(c) = crate::text::grammar_re!("readers.in-ilr").captures(core.trim()) {
        return Some(report_caps(&c, reason, "in", None));
    }
    static AIR_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        regex::Regex::new(r"(?i)^AIR\s+(\d{4})\s+(.+?)\s+(\d+)(?:\s+\(([^()]+)\))?$").expect("AIR regex"));
    let c = AIR_RE.captures(core.trim())?;
    let mut court = c[2].trim().to_owned();
    if let Some(s) = [" page", " p.", " p"].into_iter()
        .find(|s| court.len() > s.len() && crate::text::ends_ascii_ci(&court, &[s]))
    { court.truncate(court.len() - s.len()); }
    court = court.strip_prefix('(').and_then(|s| s.strip_suffix(')')).filter(|s| !s.is_empty()).unwrap_or(&court).to_owned();
    if let Some(b) = c.get(4).map(|m| m.as_str()).filter(|b| !b.is_empty()) { court = format!("{court} ({b})"); }
    if court.is_empty() { return None; }
    r_with(r_new(Authority::Case, Some(Format::Reporter), reason, Some("in")), |r| {
        let f = &mut r.fields;
        (f.reporter, f.reporter_canonical, f.reporter_id) = (Some("AIR".into()), Some("AIR".into()), Some("air-in".into()));
        (f.year, f.court_text, f.page) = (Some(c[1].into()), Some(court), Some(c[3].into()));
    })
}

fn parse_special(core: &str, authority: Authority, reason: &'static str) -> Option<Reading> {
    let trimmed = core.trim();
    match reason {
        "za_reports_grammar" => crate::text::grammar_re!("readers.za-report").captures(trimmed)
            .map(|c| report_caps(&c, reason, "za", Some(true))),
        "ng_part_reports_grammar" => crate::text::grammar_re!("readers.ng-part-report").captures(trimmed)
            .map(|c| report_caps(&c, reason, "ng", None)),
        "ng_lpelr_grammar" => crate::text::grammar_re!("readers.ng-lpelr").captures(trimmed)
            .map(|c| report_caps(&c, reason, "ng", Some(false))),
        "in_reports_grammar" => parse_in_reports(core, reason),
        "ph_statute_grammar" => {
            let c = crate::text::grammar_re!("readers.ph-statute").captures(trimmed)?;
            r_with(r_new(authority, Some(Format::StatuteVolume), reason, Some("ph")), |r| {
                (r.fields.series, r.fields.chapter, r.fields.year) = (group(&c, "series"), group(&c, "chapter"), group(&c, "year"));
            })
        }
        _ => {
            static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
                regex::Regex::new(r"(?:^|[\s,;()])(?:ECLI:)?(EU:[A-Z]{1,4}:(\d{4}):[A-Za-z0-9-]+)(?:$|[\s,;()])").expect("ECLI"));
            let c = RE.captures(core)?;
            r_with(r_new(Authority::Case, Some(Format::Database), reason, Some("int")),
                |r| (r.fields.reporter, r.fields.year, r.fields.number) = (Some("ECLI".into()), Some(c[2].into()), Some(c[1].into())))
        }
    }
}

fn split_unbr_year_vol(core: &str) -> (Option<&str>, &str) {
    let b = core.as_bytes();
    if b.len() > 6 && crate::text::is_recent_year_bytes(b, 0) && b[4].is_ascii_whitespace() {
        let rest = core[4..].trim_start();
        let d = crate::text::count_digits(rest.as_bytes(), 0, rest.len());
        if (1..=3).contains(&d) && rest.as_bytes().get(d).is_some_and(u8::is_ascii_whitespace) { return (Some(&core[..4]), rest); }
    }
    (None, core)
}

pub(crate) fn read(core: &str, reason: &str) -> Option<Reading> {
    if let Some(rsn) = match reason {
        "reporter_grammar" => Some("reporter_grammar"), "in_reports_grammar" => Some("in_reports_grammar"), _ => None,
    } {
        if let Some(r) = parse_in_reports(core, rsn) { return Some(r); }
    }
    if let Some(rest) = whole(&DATED, core).and_then(|c| group(&c, "citation")) {
        let reg = |r: &Reading| r.court.as_deref().is_some_and(|s| registry().has_court_surface(s));
        if let Some(r) = canlii(&rest).or_else(|| neutral(&rest).filter(reg)) { return Some(r); }
    }
    let (unbr_year, parts_core) = split_unbr_year_vol(core);
    let parts = crate::find::reporter_parts(parts_core);
    let verified = parts.as_ref().and_then(|c| c.name("reporter")).is_some_and(|s| verified_pub(s.as_str()) != (false, false));
    let pub_read = |journal| parts.as_ref().and_then(|c| reported_from_parts(c, journal, unbr_year));
    let neutral_with_pub = |mut r: Reading| {
        if r.court.as_deref().is_some_and(|s| registry().has_reporter_surface(s) || registry().has_journal_surface(s)) {
            r.alternatives.extend(pub_read(false));
        }
        r
    };
    let database = |c| with_whole(linear_form("cite.database"), c, database_from).flatten();
    let treaty = |c| with_whole(linear_form("cite.treaty"), c, treaty_from);
    let unreported = |c| with_whole(linear_form("cite.case.unreported"), c, unreported_from);
    let book = |c| with_whole(linear_form("cite.book.imprint"), c, book_from);
    if verified {
        if let Some(r) = neutral(core) { return Some(neutral_with_pub(r)); }
        if let Some(r) = database(core).or_else(|| pub_read(reason == "journal_grammar")) { return Some(r); }
    }
    match reason {
        "unreported_grammar" => return unreported(core).or_else(|| with_whole(linear_form("cite.neutral.numberless"), core, numberless_from).flatten()),
        "neutral_colon_grammar" => return neutral(core),
        "book_grammar" => return book(core),
        "article_grammar" => return neutral(core).or_else(|| journal_article(core)).or_else(|| pub_read(true)),
        "us_journal_grammar" => return pub_read(true).map(|r| Reading { jurisdiction: Some("us".into()), ..r }),
        "treaty_grammar" => return treaty(core),
        "database_grammar" => return database(core),
        "ca_statute_grammar" => return legislation(core),
        "titled_statute_grammar" => if let Some(r) = titled_statute(core) { return Some(r); },
        "statute_grammar" => return us_code(core).or_else(|| legislation(core)),
        _ => {}
    }
    const STRUCTURAL: [&str; 9] = [
        "", "reporter_grammar", "journal_grammar", "neutral_grammar", "ca_statute_grammar",
        "titled_statute_grammar", "database_grammar", "treaty_grammar", "constitution_name_grammar"];
    if !STRUCTURAL.contains(&reason) {
        let ecli = (reason == "foreign_court_grammar")
            .then(|| parse_special(core, Authority::Case, "foreign_court_grammar")).flatten();
        if let Some(r) = ecli.or_else(|| form_for_reason(reason).map(|(sr, auth, rel)| Reading::plain(auth, sr, rel))) {
            return Some(r);
        }
    }
    if let Some(r) = database(core) { return Some(r); }
    if !verified { if let Some(r) = neutral(core) { return Some(neutral_with_pub(r)); } }
    canlii(core).or_else(|| unreported(core)).or_else(|| treaty(core)).or_else(|| us_code(core))
        .or_else(|| legislation(core)).or_else(|| us_journal(core).then(|| pub_read(true)).flatten())
        .or_else(|| pub_read(reason == "journal_grammar")).or_else(|| book(core))
}

fn us_journal(core: &str) -> bool {
    static CAND: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        legal_grammar::compile_ecmascript_table_entry("cite.us.reporter.candidate").unwrap());
    CAND.captures(core).is_some_and(|c| {
        let cite = c.name("citation").unwrap();
        let surf: String = c["reporter"].chars().filter(|ch| !crate::text::javascript_whitespace(*ch)).collect();
        let reg = registry();
        cite.start() == 0 && cite.end() == core.len()
            && reg.any_journal_by_surface(&surf, |j| j.source() == "reporters-db")
            && !reg.any_reporter_by_surface(&surf, |r, _| r.source() == "reporters-db")
    })
}
