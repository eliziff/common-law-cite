//! Versioned authority identity keys (`4:{kind}:{component}...`, `-` for absent).
//! Normalizers: `fold` (`legal_text::fold`), `ident` (NFKC lowercase, digit-dots kept),
//! `num` (`ident` stripping leading zeros).

use crate::model::{Authority, Citation, Form, Format};
use crate::text::four_digit_year as year;
use legal_text::fold;
use crate::registry::{self, Journal, Registry, Reporter, Series};
use std::fmt;
use unicode_normalization::UnicodeNormalization;
use std::sync::LazyLock;

static CODE_SECTION: LazyLock<legal_grammar::CompiledEcmascriptGrammar> = LazyLock::new(|| {
    legal_grammar::compile_ecmascript_table_entry("cite.us.code.section").expect("code section grammar")});

pub const KEY_VERSION: &str = "4";

/// Set `citation.alias` and `citation.key` (using alias target when `alias_keys`).
pub(crate) fn identify(citation: &mut Citation, alias_keys: bool) {
    let structural = key_in(citation, registry::registry());
    citation.alias = crate::aliases::resolve(citation, structural.as_deref());
    citation.key = citation.alias.as_ref().filter(|_| alias_keys).map(|t| t.key.clone()).or(structural);
}

pub(crate) fn identity(citation: &Citation) -> Option<&str> {
    citation.alias.as_ref().map(|t| t.key.as_str()).or(citation.key.as_deref())
}

fn finish_key(parts: &[&str]) -> String {
    let mut out = String::with_capacity(KEY_VERSION.len() + parts.iter().map(|p| 1 + p.len()).sum::<usize>());
    out.push_str(KEY_VERSION);
    for p in parts { out.extend([":", p]); }
    out
}

/// Structural key against `registry`, before evidence-backed parallels.
pub fn key_in(citation: &Citation, registry: &Registry) -> Option<String> {
    if citation.form != Form::Full || in_doubt(citation) { return None; }
    // The Constitution Acts and the Charter are known by their names, whatever chapter is written.
    if citation.authority.is_legislation() {
        let title = citation.style.as_ref().map(|style| style.text.as_str())
            .or(citation.fields.instrument_title.as_deref()).unwrap_or(&citation.span.text);
        if let Some(key) = named_constitution(title) { return Some(finish_key(&[key])); }
    }
    match citation.format? {
        Format::Neutral => neutral(citation, registry),
        Format::Reporter | Format::Publication if citation.authority == Authority::Journal => journal(citation, registry),
        Format::Reporter | Format::Publication if citation.authority == Authority::Case => reporter(citation, registry),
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
    NoCitation,
    Multiple(usize),
    NoIdentity,
}

impl KeyError {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::NoCitation => "no_citation",
            Self::Multiple(_) => "multiple_citations",
            Self::NoIdentity => "no_identity",
        }
    }
}

impl std::error::Error for KeyError {}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCitation => f.write_str("no citation was found"),
            Self::Multiple(n) => write!(f, "citation must identify one citation form; {n} citations were found"),
            Self::NoIdentity => f.write_str("the citation has no stable identity"),
        }
    }
}

/// Key of the single full citation in `text` (replacing `caselaw_citation_lookup_key`).
///
/// ```
/// # use legal_citations_data as _;
/// assert_eq!(
///     legal_citations::key::key_for_text("R v Jordan, 2016 SCC 27").as_deref(),
///     Ok("4:neutral:2016:scc:27"),
/// );
/// ```
pub fn key_for_text(text: &str) -> Result<String, KeyError> {
    let options = crate::Options { resolve: false, parallel: false, notes: None, ..Default::default() };
    text_key(&crate::extract(text, &options), text)
}

/// Single full citation's key, or the Charter key for bare Charter + pinpoint mentions.
pub(crate) fn text_key(citations: &[Citation], text: &str) -> Result<String, KeyError> {
    match single_key(citations) {
        Err(KeyError::NoCitation) if charter_short_name(text) => Ok(format!("{KEY_VERSION}:{CHARTER_KEY}")),
        result => result,
    }
}

pub(crate) const CHARTER_KEY: &str = "statute:ca:-:1982:11";
pub(crate) const CONSTITUTION_1867_KEY: &str = "statute:-:-:30-31-vict:3";

fn named_constitution(title: &str) -> Option<&'static str> {
    if ![b"charter".as_slice(), b"charte", b"constit", b"am"].iter()
        .any(|p| crate::text::contains_ascii_ci(title, p))
    { return None; }
    let folded = title.nfkc().collect::<String>().to_lowercase().replace('’', "'");
    let words: Vec<_> = folded.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    let words = match words.as_slice() { ["the" | "la" | "le", rest @ ..] => rest, all => all };
    match words.strip_suffix(&["uk"][..]).unwrap_or(words) {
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
    let full: Vec<_> = citations.iter().filter(|c| c.form == Form::Full).collect();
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
    let court = if court == "ccj" {
        let has = |target: &str| citation.parentheticals.iter().map(|p| p.content.as_str())
            .chain(fields.court_text.as_deref())
            .any(|s| s.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w.eq_ignore_ascii_case(target)));
        match (has("aj"), has("oj")) {
            (true, false) => "ccj-aj".to_owned(),
            (false, true) => "ccj-oj".to_owned(),
            _ => return None,
        }
    } else { court };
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
pub(crate) fn reporter_component(citation: &Citation, registry: &Registry) -> Option<(String, Option<bool>)> {
    let fields = &citation.fields;
    let surfaces = [fields.reporter_canonical.as_deref(), fields.reporter.as_deref()];
    if citation.authority == Authority::Journal {
        if let Some(j) = surfaces.iter().flatten().find_map(|s| selected_journal(citation, registry, s)) {
            return Some((nonempty(fold(j.abbreviation()))?, None));
        }
    }
    let known = selected_reporter(citation, registry);
    match known {
        Some((reporter, canonical)) => {
            let edition = reporter.editions().iter().find(|e| e.abbreviation() == canonical)?;
            let yr = fields.year.as_deref().and_then(|y| y.parse::<u16>().ok());
            let (year_volume, canonical) = if edition.numbering().is_empty() {
                (reporter.year_volume(), canonical)
            } else {
                let mut first: Option<(bool, &'static str)> = None;
                for p in edition.numbering().iter().filter(|p| yr.is_none_or(|y|
                    p.start().is_none_or(|s| y >= s) && p.end().is_none_or(|e| y <= e))) {
                    let policy = (p.year_volume(), p.edition().unwrap_or(canonical));
                    if first.is_some_and(|prev| prev != policy) { return None; }
                    first = Some(policy);
                }
                first?
            };
            Some((format!("{}:{}", reporter.id(), nonempty(fold(canonical))?), Some(year_volume)))
        }
        None => {
            if fields.reporter_id.is_some() { return None; }
            let written = fields.reporter_canonical.as_deref().or(fields.reporter.as_deref())?;
            if registry.has_reporter_surface(written) { return None; }
            if citation.authority == Authority::Journal { return Some((nonempty(fold(written))?, None)); }
            Some((format!("unknown:{}", nonempty(fold(written))?), None))
        }
    }
}

fn air_court(fields: &crate::model::Fields, span: &str) -> Option<String> {
    let raw = fields.court_text.clone().or_else(|| {
        let tokens: Vec<&str> = span.split_whitespace().collect();
        if tokens.len() < 4 || fold(tokens[0]) != "air"
            || tokens[1].len() != 4 || !tokens[1].bytes().all(|b| b.is_ascii_digit())
        { return None; }
        let mut middle = &tokens[2..tokens.len() - 1];
        if middle.len() >= 2 && middle.last().is_some_and(|w| crate::text::matches_ascii_ci(w, &["page", "p.", "p"])) {
            middle = &middle[..middle.len() - 1];
        }
        (!middle.is_empty()).then(|| middle.join(" "))
    })?;
    let folded = fold(&raw);
    if folded == "supremecourt" { Some("sc".to_owned()) } else { nonempty(folded) }
}

fn nwlr_part(text: &str) -> Option<&str> {
    let mut rest = text;
    while let Some(open) = rest.find('(') {
        rest = &rest[open + 1..];
        let body = if rest.get(..4).is_some_and(|w| w.eq_ignore_ascii_case("part")) { &rest[4..] }
            else if rest.get(..2).is_some_and(|w| w.eq_ignore_ascii_case("pt")) { rest[2..].strip_prefix('.').unwrap_or(&rest[2..]) }
            else { continue };
        let digits = body.trim_start();
        let len = digits.bytes().take_while(u8::is_ascii_digit).count();
        if len > 0 && digits.as_bytes().get(len) == Some(&b')') { return Some(&digits[..len]); }
    }
    None
}

fn reporter(citation: &Citation, registry: &Registry) -> Option<String> {
    let fields = &citation.fields;
    let (component, year_volume) = reporter_component(citation, registry)?;
    let page = num(fields.page.as_deref()?).filter(|p| !p.chars().all(|c| matches!(c, 'i' | 'v' | 'x' | 'l' | 'c' | 'd' | 'm')))?;
    if component.starts_with("air-in:") {
        let (y, court) = (year(fields.year.as_deref()?)?, air_court(fields, &citation.span.text)?);
        return Some(finish_key(&["reporter", &component, &y, &court, &page]));
    }
    if component.starts_with("nwlr-ng:") || component.ends_with(":allfwlr") || component.ends_with(":fwlr") {
        return Some(finish_key(&["reporter", &component, &format!("pt-{}", nwlr_part(&citation.span.text)?), &page]));
    }
    let volume = fields.volume.as_deref().and_then(num);
    if year_volume.unwrap_or(citation.span.text.trim_start().starts_with('[')) {
        let (y, v) = match fields.year.as_deref().and_then(year) {
            Some(y) => (y, volume.as_deref()),
            None => (year(fields.volume.as_deref()?)?, None),
        };
        Some(match v {
            Some(v) => finish_key(&["reporter", &component, &y, v, &page]),
            None => finish_key(&["reporter", &component, &y, &page]),
        })
    } else { Some(finish_key(&["reporter", &component, &volume?, &page])) }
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
    let volume = fields.volume.as_deref().map(|volume| volume.split([':', '(']).next().unwrap_or(volume))
        .and_then(num).or_else(|| fields.year.as_deref().and_then(year))?;
    Some(finish_key(&["journal", &component, &volume, &page]))
}

fn database(citation: &Citation, registry: &Registry) -> Option<String> {
    let fields = &citation.fields;
    let number = fields.number.as_deref().or(fields.page.as_deref())?;
    if fields.reporter.as_deref() == Some("G.R.") {
        return Some(finish_key(&["database", "gr", "-", &nonempty(ident(number))?]));
    }
    let surface = fields.reporter_canonical.as_deref().or(fields.reporter.as_deref()).or(fields.series.as_deref())?;
    let canonical = registry.reporter_by_surface(surface).map_or(surface, |(_, canonical)| canonical);
    let trimmed = canonical.trim().trim_end_matches('.');
    let trimmed = trimmed.len().checked_sub(3).filter(|&at| trimmed.get(at..).is_some_and(|tail| tail.eq_ignore_ascii_case(" no")))
        .map_or(trimmed, |at| &trimmed[..at]);
    let db = nonempty(fold(trimmed))?;
    // Source reporter grammars capture a database's citation year as its volume.
    let y = year(fields.volume.as_deref().or(fields.year.as_deref())?)?;
    // A SOQUIJ number begins with its year ("EYB 2008-151766"): the number is what follows it.
    let number = number.strip_prefix(y.as_str()).and_then(|rest| rest.strip_prefix('-')).unwrap_or(number);
    Some(finish_key(&["database", &db, &y, &num(number)?]))
}

fn docket(citation: &Citation, registry: &Registry) -> Option<String> {
    // A dated unreported decision is not the file itself: several decisions
    // can share a docket. Keep a document-local identity until its decision
    // identity can be represented without conflating those decisions.
    if crate::has_reason(citation, "unreported_grammar") { return None; }
    let fields = &citation.fields;
    let court = registry_court(citation, registry)?;
    let docket = fields.docket.as_deref().or(fields.number.as_deref())?;
    let d = nonempty(ident(docket))?;
    Some(finish_key(&["docket", &court, &d]))
}

fn series_parts(citation: &Citation, registry: &Registry) -> (String, String) {
    let written = citation.fields.series.as_deref();
    let known = written.and_then(|s| selected_series(citation, registry, s));
    let series = known.map(|s| s.id().to_owned()).or_else(|| written.and_then(|w| nonempty(fold(w)))).unwrap_or_else(|| "-".into());
    let jurisdiction = known.map(|s| s.jurisdiction().to_owned())
        .or_else(|| citation.jurisdiction.clone()).filter(|v| !v.is_empty()).unwrap_or_else(|| "-".into());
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
    let (jurisdiction, mut series) = series_parts(citation, registry);
    if jurisdiction == "ph" {
        series = match series.as_str() {
            "republicact" | "republicacts" | "repact" => "ra".into(),
            "executiveorder" => "eo".into(), "presidentialdecree" => "pd".into(), _ => series,
        };
    }
    let mut chapter = nonempty(ident(chapter_number(fields.chapter.as_deref()?)))?;
    if series == "cap" && chapter.contains('.') { chapter = chapter.replace('.', "-"); }
    let mut year = fields.year.as_deref().or(fields.regnal.as_deref())
        .and_then(|value| nonempty(ident(value))).unwrap_or_else(|| "-".into());
    if fields.regnal.is_some() && year.ends_with("-will-mar") { year.push('y'); }
    Some(finish_key(&["statute", &jurisdiction, &series, &year, &chapter]))
}

fn regulation(citation: &Citation, registry: &Registry) -> Option<String> {
    let fields = &citation.fields;
    let (jurisdiction, series) = series_parts(citation, registry);
    let written = fields.regulation.as_deref().or(fields.number.as_deref());
    let (year_part, number) = if let Some(chapter) = fields.chapter.as_deref() {
        let mut number = nonempty(ident(chapter_number(chapter)))?;
        if let Some(regulation) = written {
            let regulation = regulation.trim().trim_start_matches(['r', 'R']).trim_start_matches(['.', ' ']);
            number = format!("{number}-r-{}", nonempty(ident(regulation))?);
        }
        ("-".to_owned(), number)
    } else {
        let written = written?.trim();
        let written = written.strip_prefix("Reg").or_else(|| written.strip_prefix("reg"))
            .map_or(written, |rest| rest.trim_start_matches(['.', ' ']));
        let (embedded_year, number) = split_regulation_number(written);
        let year = embedded_year.or(fields.year.as_deref()).and_then(regulation_year).unwrap_or_else(|| "-".into());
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
    let pair_at = |sep, swap: bool| value.split_once(sep).and_then(|(l, r)| digit_pair(l, r))
        .map(|(l, r)| if swap { (r, l) } else { (l, r) }).filter(|(y, _)| matches!(y.len(), 2 | 4))
        .map(|(y, n)| (Some(y), n));
    pair_at('/', true).or_else(|| ['-', '\u{2013}', '\u{2010}', '\u{2011}'].into_iter().find_map(|d| pair_at(d, false)))
        .unwrap_or((None, value))
}

fn regulation_year(value: &str) -> Option<String> {
    let digits: String = value.chars().filter(char::is_ascii_digit).collect();
    match digits.len() {
        4 => Some(digits),
        2 => Some(format!("{}{digits}", if digits.parse::<u32>().ok()? < 50 { "20" } else { "19" })),
        _ => None,
    }
}

fn code(citation: &Citation, registry: &Registry) -> Option<String> {
    let fields = &citation.fields;
    let surface = fields.series.as_deref().or(fields.reporter.as_deref())?;
    let series = selected_series(citation, registry, surface).map(|s| s.id().to_owned()).or_else(|| nonempty(fold(surface)))?;
    let raw = fields.section.as_deref().or(fields.page.as_deref())
        .or_else(|| citation.pinpoints.first().map(|p| p.first.as_str()))?;
    let trimmed = raw.trim().trim_start_matches(['§', ' ', '\u{a0}']);
    let sb = trimmed.as_bytes();
    let simple = sb.first().is_some_and(u8::is_ascii_digit)
        && sb.iter().all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-' | b'_'));
    let sec_str = if simple { trimmed } else { CODE_SECTION.captures(trimmed)?.name("section")?.as_str() };
    let section = nonempty(ident(sec_str))?;
    let title = fields.volume.as_deref().and_then(|v| nonempty(ident(v))).unwrap_or_else(|| "-".into());
    (title != "-" || section != "-").then(|| finish_key(&["code", &series, &title, &section]))
}

fn nonempty(value: String) -> Option<String> { (!value.is_empty()).then_some(value) }

fn ident_slice<T: Copy>(
    items: &[T],
    is_dot: fn(T) -> bool,
    is_digit: fn(T) -> bool,
    is_alnum: fn(T) -> bool,
    to_char: fn(T) -> char,
) -> String {
    let mut output = String::with_capacity(items.len());
    let mut pending_separator = false;
    for (position, &item) in items.iter().enumerate() {
        let keep_dot = is_dot(item) && position > 0 && is_digit(items[position - 1])
            && items.get(position + 1).copied().is_some_and(is_digit);
        if is_alnum(item) || keep_dot {
            if pending_separator && !output.is_empty() { output.push('-'); }
            pending_separator = false;
            output.push(to_char(item));
        } else { pending_separator = true; }
    }
    output
}

/// See the module documentation (`ident`).
pub fn ident(value: &str) -> String {
    if value.is_ascii() {
        ident_slice(value.as_bytes(), |b| b == b'.', |b| b.is_ascii_digit(), |b| b.is_ascii_alphanumeric(),
            |b| b.to_ascii_lowercase() as char)
    } else {
        let characters: Vec<_> = value.nfkc().flat_map(char::to_lowercase).collect();
        ident_slice(&characters, |c| c == '.', |c| c.is_ascii_digit(), char::is_alphanumeric, |c| c)
    }
}

fn num(value: &str) -> Option<String> {
    let value = ident(value);
    if value.is_empty() { return None; }
    Some(if value.bytes().all(|b| b.is_ascii_digit()) { crate::text::plain_number(&value).into() } else { value })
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
    let mut only: Option<(Reporter, &'static str)> = None;
    for (reporter, canonical) in registry.surface_reporter_run(surface) {
        let compat = citation.jurisdiction.as_deref().is_none_or(|jur| {
            reporter.jurisdiction().is_some_and(|c| jur == c || jur.strip_prefix(c).is_some_and(|r| r.starts_with('-')))});
        if compat {
            if only.is_some() { return None; }
            only = Some((reporter, canonical));
        }
    }
    only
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
pub(crate) fn warm() { crate::warm_statics!(CODE_SECTION); }

// ---------------------------------------------------------------------------
// Post-key identity normalization (titled chapters & OCR twin deduplication)
// ---------------------------------------------------------------------------

/// Resolve a titled statute without a chapter using a unique same-doc `(title, series, year)` chapter.
pub(crate) fn titled_chapters(citations: &mut [Citation]) {
    let series = |c: &Citation| c.fields.series.as_deref().map(legal_text::fold);
    let title = |c: &Citation| c.style.as_ref().map(|s| legal_text::fold(&s.text)).filter(|t| !t.is_empty());
    let leg = |c: &Citation| c.form == Form::Full && c.authority.is_legislation();
    if !citations.iter().any(|c| leg(c) && c.fields.chapter.is_none() && c.fields.year.is_some() && c.style.is_some()) { return; }
    let mut chapters = crate::fx::FxMap::default();
    for c in citations.iter().filter(|c| leg(c) && c.fields.year.is_some()) {
        let (Some(chapter), Some(key), Some(title)) = (&c.fields.chapter, &c.key, title(c)) else { continue };
        let value = (chapter.clone(), key.clone());
        chapters.entry((title, series(c), c.fields.year.clone()))
            .and_modify(|k: &mut Option<(String, String)>| { if k.as_ref().is_some_and(|v| *v != value) { *k = None; } })
            .or_insert(Some(value));
    }
    for c in citations.iter_mut().filter(|c| leg(c) && c.fields.chapter.is_none() && c.fields.year.is_some()) {
        let Some(own_title) = title(c) else { continue };
        if let Some(Some((chapter, key))) = chapters.get(&(own_title, series(c), c.fields.year.clone())) {
            (c.fields.chapter, c.key) = (Some(chapter.clone()), Some(key.clone()));
            c.reasons.push("titled_chapter".to_owned());
        }
    }
}

/// Collapse OCR-confused duplicate statute chapters (`G`/`C`, `O`/`Q`/`0`, `l`/`I`/`1`, `S`/`5`, `B`/`8`).
pub(crate) fn ocr_twins(citations: &mut [Citation]) {
    let is_cand = |c: &Citation| c.form == Form::Full && c.authority.is_legislation()
        && c.key.is_some() && c.fields.chapter.is_some();
    if citations.iter().filter(|c| is_cand(c)).take(2).count() < 2 { return; }
    let confused = |ch_s: &str| ch_s.chars().map(|ch| match ch {
        'G' => 'C', 'O' | 'o' | 'Q' => '0', 'l' | 'I' => '1', 'S' => '5', 'B' => '8',
        o => o.to_ascii_uppercase() }).collect::<String>();
    let mut groups = crate::fx::FxMap::<(Option<String>, Option<String>, String), Vec<usize>>::default();
    for (at, c) in citations.iter().enumerate().filter(|(_, c)| is_cand(c)) {
        let k = (c.jurisdiction.clone(), c.fields.year.clone(), confused(c.fields.chapter.as_deref().unwrap()));
        groups.entry(k).or_default().push(at);
    }
    for members in groups.into_values() {
        let mut counts = crate::fx::FxMap::<&str, usize>::default();
        for &at in &members { *counts.entry(citations[at].fields.chapter.as_deref().unwrap()).or_default() += 1; }
        if counts.len() < 2 { continue; }
        let titled = |ch: &str| members.iter().filter(|&&at| citations[at].fields.chapter.as_deref() == Some(ch)
            && citations[at].style.as_ref().is_some_and(|s| !s.text.trim().is_empty())).count();
        let mut ranked: Vec<_> = counts.into_iter().map(|(ch, n)| (ch, n, titled(ch))).collect();
        ranked.sort_by_key(|r| std::cmp::Reverse((r.1, r.2)));
        if (ranked[0].1, ranked[0].2) == (ranked[1].1, ranked[1].2) { continue; }
        let chapter = ranked[0].0.to_owned();
        let Some(&twin) = members.iter().find(|&&at| citations[at].fields.chapter.as_deref() == Some(&chapter)) else { continue };
        let key = citations[twin].key.clone();
        for &at in &members {
            if citations[at].fields.chapter.as_deref() == Some(&chapter) { continue; }
            (citations[at].fields.chapter, citations[at].key) = (Some(chapter.clone()), key.clone());
            citations[at].reasons.push("ocr_twin".to_owned());
        }
    }
}
