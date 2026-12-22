use super::super::*;
use super::{canlii_citation_key, is_canlii_url};
use crate::key;
use crate::text::four_digit_year;
use legal_text::fold;
use unicode_normalization::UnicodeNormalization;

/// Parsed CanLII legislation page (`/en/on/laws/stat/rso-1990-c-c43/latest/...`).
#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct CanliiLawPage {
    pub language: String,
    pub jurisdiction: String,
    pub kind: String,
    pub id: String,
}

pub fn canlii_law_page(page_url: &str) -> Option<CanliiLawPage> {
    if !is_canlii_url(page_url) { return None; }
    let url = url::Url::parse(page_url).ok()?;
    let law = crate::text::re_static!(r"^/(en|fr)/([a-z]+)/(?:laws|legis)/([a-z]+)/([^/]+)/").captures(url.path())?;
    // The French interface names the kinds in French (lois, loisa, regl).
    let kind = match &law[3] { "lois" => "stat", "loisa" => "astat", "regl" => "regu", kind => kind };
    // An id as CanLII writes it, not as an address escapes it (`c-c%E2%80%9113.2` is `c-c\u{2011}13.2`).
    let id = law[4].as_bytes();
    let (mut bytes, mut at) = (Vec::with_capacity(id.len()), 0);
    let hex = |i: usize| id.get(i).and_then(|&b| (b as char).to_digit(16));
    while at < id.len() {
        match (id[at], hex(at + 1), hex(at + 2)) {
            (b'%', Some(h), Some(l)) => { bytes.push((h * 16 + l) as u8); at += 3; }
            (b, _, _) => { bytes.push(b); at += 1; }
        }
    }
    Some(CanliiLawPage {
        language: law[1].to_owned(), jurisdiction: law[2].to_owned(), kind: kind.to_owned(),
        id: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

/// CanLII `(jurisdiction, id, path)` for a statute or regulation whose registry series CanLII publishes.
fn canlii_legislation_id(citation: &Citation, french: bool) -> Option<(String, String, &'static str)> {
    let fields = &citation.fields;
    let series = key::selected_series(citation, registry::registry(), fields.series.as_deref()?)?;
    let route = series.canlii()?;
    // A regulation is in CanLII's regulations whatever its series' own database (CQLR c C-26, r 1); a series'
    // database's last letter names its kind (`ons`, `ona`, `onr`, `qch`).
    let path = if citation.format == Some(Format::RegulationSeries) { "regu" } else {
        match route.database().as_bytes().last() {
            Some(b's') => "stat", Some(b'a') => "astat", Some(b'r') => "regu", Some(b'h') => "hstat", _ => return None,
        }
    };
    let year = fields.year.as_deref().unwrap_or("");
    let path = match path {
        // A series CanLII files statutes' schedules among its regulations (Newfoundland and Labrador's).
        _ if fields.schedule.is_some() && route.schedules() == Some("regu") => "regu",
        "astat" if fields.schedule.is_some() || route.as_enacted_from().is_some_and(|from| year < from) => "stat",
        "stat" if route.historical_before().is_some_and(|before| !year.is_empty() && year < before) => "hstat",
        path => path,
    };
    let series_id = match fields.series.as_deref() {
        Some(written) if french => canlii_slug(written),
        _ => canlii_slug(route.series().unwrap_or_else(|| series.abbreviation())),
    };
    let id = match citation.format? {
        Format::StatuteVolume => {
            let mut chapter = chapter_value(fields.chapter.as_deref()?)?;
            if series_id == "rso" && fields.year.as_deref() == Some("1990") { chapter = chapter.replace('-', "."); }
            if let Some(y) = route.numbered_supplement() {
                if fields.year.as_deref() == Some(y) && fields.volume.is_none() && chapter.bytes().all(|b| b.is_ascii_digit()) {
                    chapter.push_str(" (Supp)");
                }
            }
            let mut id = match fields.volume.as_deref().or(fields.year.as_deref()) {
                Some(volume) => format!("{series_id}-{}-c-{}", canlii_slug(volume), canlii_slug(&chapter)),
                None => format!("{series_id}-c-{}", canlii_slug(&chapter)),
            };
            if let Some(schedule) = fields.schedule.as_deref() {
                id.push_str("-sch");
                if !schedule.is_empty() { id.push('-'); id.push_str(&canlii_slug(schedule)); }
            }
            id
        }
        Format::RegulationSeries => {
            let regulation = fields.regulation.as_deref();
            let written_year = fields.year.as_deref().filter(|y| citation.span.text.contains(y));
            if series_id == "goq" {
                format!("{}-goq-{}", fields.year.as_deref()?, canlii_slug(regulation?))
            } else if let Some(chapter) = fields.chapter.as_deref() {
                let chapter = canlii_slug(&chapter_value(chapter)?);
                let year = written_year.map(|y| format!("-{y}")).unwrap_or_default();
                let label = if series_id == "rrs" { "reg" } else { "r" };
                match regulation {
                    Some(reg) => format!("{series_id}{year}-c-{chapter}-{label}-{}", canlii_slug(reg)),
                    None => format!("{series_id}{year}-c-{chapter}"),
                }
            } else if let (Some(year), Some(number)) = (written_year, regulation.filter(|n| !n.contains(['/', '-']))) {
                format!("{series_id}-{year}-reg-{}", canlii_slug(number))
            } else {
                let written = regulation?;
                let written = match written.split_once('/') {
                    Some((number, after)) => {
                        let digits = after.find(|c: char| !c.is_ascii_digit()).unwrap_or(after.len());
                        format!("{number}/{}{}", canlii_year(&after[..digits], route.year())?, &after[digits..])
                    }
                    None => written.to_owned(),
                };
                format!("{series_id}-{}", canlii_slug(&written))
            }
        }
        _ => return None,
    };
    (!id.is_empty() && !id.contains("--")).then(|| (route.jurisdiction().to_owned(), id, path))
}

/// CanLII URL slug for a legislation citation.
pub fn canlii_slug(citation: &str) -> String {
    let characters = citation.nfd().filter(|character| !unicode_normalization::char::is_combining_mark(*character))
        .flat_map(char::to_lowercase).filter(|character| !"()[],'\u{2019}".contains(*character)).collect::<Vec<_>>();
    let mut id = String::with_capacity(characters.len());
    for (at, &character) in characters.iter().enumerate() {
        let closes_letter = character == '.' && at > 0 && characters[at - 1].is_alphabetic();
        if character.is_alphanumeric() || character == '\u{2011}' || character == '.' && !closes_letter {
            id.push(character);
        } else if character.is_whitespace() {
            if !characters[..at].last().is_some_and(|p| p.is_whitespace()) { id.push('-'); }
        } else if !closes_letter { id.push('-'); }
    }
    id.trim_matches(['-', '.']).to_owned()
}

/// Normalize a regulation year (`four`, `two`, `written`, or default two < 2000 / four >= 2000).
pub(super) fn canlii_year(year: &str, form: Option<&str>) -> Option<String> {
    if form == Some("written") { return Some(year.to_owned()); }
    let full = match year.len() {
        2 => format!("{}{year}", if year <= "30" { "20" } else { "19" }),
        4 => year.to_owned(),
        _ => return None,
    };
    Some(if form == Some("two") || (form != Some("four") && full.as_str() < "2000") { full[2..].to_owned() } else { full })
}

/// `(year as written, number)` of a numbered regulation.
fn regulation_parts(citation: &Citation) -> Option<(String, String)> {
    let fields = &citation.fields;
    let written = fields.regulation.as_deref().or(fields.number.as_deref())?.trim();
    let digits = |part: &str| !part.is_empty() && part.chars().all(|character| character.is_ascii_digit());
    let pair = written.split_once('/').map(|(n, y)| (y, n)).or_else(|| written.split_once('-'));
    if let Some((y, n)) = pair.map(|(y, n)| (y.trim(), n.trim())) {
        if digits(y) && digits(n) { return Some((y.to_owned(), n.to_owned())); }
    }
    let year = fields.year.as_deref()?.trim();
    (digits(written) && digits(year)).then(|| (year.to_owned(), written.to_owned()))
}

fn canlii_law_url(citation: &Citation, consolidated: bool) -> Option<String> {
    if citation.form != Form::Full { return None; }
    let (jurisdiction, mut id, mut path, french) = canlii_legislation_page(citation)?;
    if consolidated {
        if path == "astat" { path = "stat"; }
        let after = citation.full_span.text.get(citation.span.end.saturating_sub(citation.full_span.start)..)
            .filter(|_| citation.format == Some(Format::StatuteVolume)).unwrap_or("");
        let sections = canlii_slug(after);
        if !sections.is_empty() { id = format!("{id}-{sections}"); }
    }
    Some(canlii_law_address(&jurisdiction, &id, path, french))
}

/// CanLII page for a statute or regulation.
pub fn canlii_legislation(citation: &Citation) -> Option<String> { canlii_law_url(citation, false) }

/// CanLII consolidated page for a statute citation (including trailing enacted sections).
pub fn canlii_consolidated_legislation(citation: &Citation) -> Option<String> { canlii_law_url(citation, true) }

/// CanLII page for an imperial/constitutional document matched by registry key.
pub fn canlii_constitutional_page(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.fields.series.is_some() { return None; }
    let written = canlii_citation_key(&citation.full_span.text);
    registry::registry().constitutional_documents().find_map(|(document, id)| {
        let key = canlii_citation_key(document);
        written.match_indices(&key).any(|(at, _)| (at == 0 || written[..at].ends_with('-'))
            && written[at + key.len()..].chars().next().is_none_or(|next| next == '-')).then_some(id)
    }).map(|id| canlii_law_address("ca", id, "stat", false))
}

fn canlii_legislation_page(citation: &Citation) -> Option<(String, String, &'static str, bool)> {
    let french = citation.language.as_deref() == Some("fr") && citation.fields.series.as_deref().is_some_and(|written|
        key::selected_series(citation, registry::registry(), written).is_some_and(|series| fold(written) != fold(series.abbreviation())));
    match canlii_legislation_id(citation, french)? {
        (_, _, "hstat") if french => canlii_legislation_id(citation, false).map(|(j, id, path)| (j, id, path, false)),
        (jurisdiction, id, path) => Some((jurisdiction, id, path, french)),
    }
}

pub(super) fn canlii_law_address(jurisdiction: &str, id: &str, path: &str, french: bool) -> String {
    let (lang, seg, kind, ver) = if french {
        ("fr", "legis", match path { "stat" => "lois", "astat" => "loisa", _ => "regl" }, "derniere")
    } else { ("en", "laws", path, "latest") };
    format!("https://www.canlii.org/{lang}/{jurisdiction}/{seg}/{kind}/{id}/{ver}/{id}.html")
}

/// Constitution Act or annual federal statute published by Justice Laws.
pub struct JusticeLawsLaw {
    pub constitution: Option<&'static str>,
    pub citation: String,
    pub url: String,
    pub pdf_url: String,
}

pub fn justice_laws_unconsolidated(key: &str, language: Language) -> Option<JusticeLawsLaw> {
    const BASE: &str = "https://laws-lois.justice.gc.ca";
    let french = language == Language::Fr;
    let key = key.split_once(':').filter(|(version, _)| version.bytes().all(|b| b.is_ascii_digit())).map_or(key, |(_, key)| key);
    let c = match key {
        crate::key::CHARTER_KEY => Some("Constitution Act, 1982"),
        crate::key::CONSTITUTION_1867_KEY => Some("Constitution Act, 1867"),
        _ => None,
    };
    if let Some(t) = c {
        let url = format!("{BASE}/{}/Const/", if french { "fra" } else { "eng" });
        return Some(JusticeLawsLaw { constitution: c, citation: t.into(), url, pdf_url: format!("{BASE}/PDF/Const_TRD.pdf") });
    }
    let ["statute", "ca", "sc", year, chapter] = key.split(':').collect::<Vec<_>>()[..] else { return None };
    let digits = |v: &str, lens: std::ops::RangeInclusive<usize>| lens.contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit());
    let (lang, annual) = if french { ("fra", "LoisAnnuelles") } else { ("eng", "AnnualStatutes") };
    (digits(year, 4..=4) && digits(chapter, 1..=3)).then(|| JusticeLawsLaw {
        constitution: None, citation: format!("SC {year}, c {chapter}"),
        url: format!("{BASE}/{lang}/{annual}/{year}_{chapter}/"), pdf_url: format!("{BASE}/PDF/{year}_{chapter}.pdf"),
    })
}

/// Justice Laws URL for RSC 1985 acts, SOR/SI/CRC regulations, and unconsolidated laws.
pub fn justice_laws(citation: &Citation, language: Language) -> Option<String> {
    if citation.form != Form::Full { return None; }
    if let Some(law) = citation.key.as_deref().and_then(|key| justice_laws_unconsolidated(key, language)) {
        return Some(law.url);
    }
    let fields = &citation.fields;
    let series = key::selected_series(citation, registry::registry(), fields.series.as_deref()?)?.id();
    let base = "https://laws-lois.justice.gc.ca";
    let french = language == Language::Fr;
    let (lang, acts, regs, ch) = if french { ("fra", "lois", "reglements", "ch.") } else { ("eng", "acts", "regulations", "c.") };
    match citation.format? {
        Format::StatuteVolume if series == "rsc" => {
            if four_digit_year(fields.year.as_deref()?)? != "1985" { return None; }
            let chapter = chapter_value(fields.chapter.as_deref()?)?;
            crate::text::re_static!(r"^[A-Za-z]-\d+(?:\.\d+)?$").is_match(&chapter)
                .then(|| format!("{base}/{lang}/{acts}/{}/", chapter.to_uppercase()))
        }
        Format::RegulationSeries => match series {
            "crc" => {
                let chapter = chapter_value(fields.chapter.as_deref().or(fields.regulation.as_deref())?)?;
                chapter.bytes().all(|c| c.is_ascii_digit()).then(|| format!("{base}/{lang}/{regs}/C.R.C.,_{ch}_{chapter}/"))
            }
            "sor" | "si" => {
                let (year, number) = regulation_parts(citation)?;
                if !matches!(year.len(), 2 | 4) { return None; }
                let prefix = match (series == "sor", french) {
                    (true, false) => "SOR", (true, true) => "DORS", (false, false) => "SI", (false, true) => "TR",
                };
                Some(format!("{base}/{lang}/{regs}/{prefix}-{year}-{number}/"))
            }
            _ => None,
        },
        _ => None,
    }
}

