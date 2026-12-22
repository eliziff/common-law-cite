//! Public URL resolution (CanLII, Justice Laws, Find Case Law, legislation.gov.uk, CourtListener, EUR-Lex, HK, IE).

use crate::format::Language;
use crate::model::{Citation, Form, Format};
use crate::registry;
use regex::Regex;
use std::sync::LazyLock;

// Each jurisdiction's publishers, compiled with its feature.
#[cfg(feature = "canada")]
mod canada;
#[cfg(feature = "canada")]
pub use canada::*;
#[cfg(feature = "canada")]
pub(crate) use canada::{source_fallback, source_first_pinpoint, source_prefers_fallback};
#[cfg(feature = "uk")]
mod uk;
#[cfg(feature = "uk")]
pub use uk::*;
#[cfg(feature = "us")]
mod us;
#[cfg(feature = "us")]
pub use us::*;

/// Neutral citation page at its court's publisher (including division rows when matched).
pub fn caselaw(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.format != Some(Format::Neutral) { return None; }
    let registry = registry::registry();
    let court = registry.court(&citation.court.as_ref()?.id)?;
    // A one-word parenthetical right after the core, whatever it was read as: the parent court's division rows say
    // whether it names one.
    let division = citation.parentheticals.iter().find(|item| (citation.span.end..=citation.span.end + 2).contains(&item.span.start)
        && !item.content.is_empty() && item.content.chars().all(char::is_alphabetic));
    let row = match division {
        None => court,
        Some(division) => {
            let written = format!("{} ({})", court.neutral().first()?, division.content);
            registry.courts().iter().find(|row| row.parent() == Some(court.id())
                && row.aliases().iter().any(|alias| alias.eq_ignore_ascii_case(&written)))?
        }
    };
    Some(row.caselaw()?.replace("{year}", citation.fields.year.as_deref()?)
        .replace("{number}", crate::text::plain_number(citation.fields.number.as_deref()?)))
}

/// Whether a page is on CanLII and whether it is a Decisia decision (neither without the `canada` feature).
#[cfg_attr(not(feature = "canada"), allow(unused_variables))]
fn canadian_page(url: &url::Url) -> (bool, bool) {
    #[cfg(feature = "canada")]
    return (canada::on_canlii_org(url), canada::is_decisia_document(url));
    #[cfg(not(feature = "canada"))]
    (false, false)
}

pub(super) fn percent_encode(value: &str, unreserved: &[u8]) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || unreserved.contains(&byte) {
            output.push(char::from(byte));
        } else { output.push_str(&format!("%{byte:02X}")); }
    }
    output
}

/// `encodeURIComponent`.
pub fn encode_component(value: &str) -> String { percent_encode(value, b"-_.!~*'()") }

/// An address read as a link on a page of this host reads it: absolute, or a path on it.
fn local_url(address: &str) -> Result<url::Url, url::ParseError> {
    static LOCAL: LazyLock<url::Url> = LazyLock::new(|| url::Url::parse("http://mike.local").unwrap());
    url::Url::options().base_url(Some(&LOCAL)).parse(address)
}

/// Whether an anchor names a PDF's page (`page=5`), which a PDF keeps and its HTML sibling has not.
fn pdf_page_anchor(anchor: &str) -> bool {
    crate::text::re_static!(r"(?i)^page=-?[0-9]+$").is_match(crate::text::trim_javascript_whitespace(anchor))
}

/// A PDF's address or path as its HTML sibling's (`….pdf` as `….html`, the extension in any case); none for another.
fn html_sibling(pdf: &str) -> Option<String> {
    let stem = pdf.len().checked_sub(".pdf".len())
        .filter(|&at| pdf.get(at..).is_some_and(|extension| extension.eq_ignore_ascii_case(".pdf")))?;
    Some(format!("{}.html", &pdf[..stem]))
}

/// Fragment anchor for a locator on a supported publisher page (`par12`, `page=3`, `sec2subsec1`).
pub fn source_anchor_within(page_url: &str, kind: &str, label: &str, depth: Option<usize>) -> Option<String> {
    let number = label.get(..3).filter(|prefix| prefix.eq_ignore_ascii_case("sec")).map_or(label, |_| &label[3..]);
    let too_deep = depth.is_some_and(|depth| crate::format::parse_locator(number).is_some_and(|parsed| parsed.suffixes.len() > depth));
    let numbered_re = crate::text::re_static!(r"^([0-9]+(?:\.[0-9]+)*)(?:\s*\(([^()]+)\))?");
    let url = url::Url::parse(page_url).ok()?;
    let (canlii, decisia) = canadian_page(&url);
    match kind {
        "paragraph" => {
            let number = crate::text::re_static!(r"(?i)^par([0-9]+)").captures(label)?;
            ((canlii && url.path().contains("/doc/")) || decisia)
                .then(|| format!("par{}", crate::text::plain_number(&number[1])))
        }
        "page" => {
            let number = crate::text::re_static!(r"(?i)^(?:page=?)?([0-9]+)").captures(label)?;
            url.path().to_lowercase().ends_with(".pdf").then(|| format!("page={}", crate::text::plain_number(&number[1])))
        }
        // CanLII anchors a section as sec2 and a subsection as sec2subsec1.
        _ if !canlii => {
            #[cfg(feature = "canada")]
            return canada::statute_anchor(&url, label);
            #[cfg(not(feature = "canada"))]
            None
        }
        _ if !url.path().contains("/laws/") => None,
        _ if crate::text::re_static!(r"^/(?:en|fr)/qc/laws/").is_match(url.path()) => {
            numbered_re.captures(number).map(|numbered| format!("se:{}", numbered[1].replace('.', "_")))
        }
        _ if too_deep => None,
        _ => crate::text::re_static!(r"(?i)^sec[A-Za-z0-9_.-]+").find(label).map(|found| found.as_str().to_owned()).or_else(|| {
            let prefix = match kind { "article" => "art", "rule" => "rule", _ => "sec" };
            numbered_re.captures(label).map(|numbered| format!("{prefix}{}{}", &numbered[1],
                numbered.get(2).map(|subsection| format!("subsec{}", subsection.as_str())).unwrap_or_default()))
        }),
    }
}

/// Canonical linked URL for a legal source at `anchor`.
pub fn source_url(address: &str, anchor: Option<&str>) -> Option<String> {
    let mut url = url::Url::parse(address).ok()?;
    if url.host_str().is_some_and(|host| crate::text::re_static!(r"(?i)(?:^|\.)getcaselaw\.com$").is_match(host))
        || !matches!(url.scheme(), "http" | "https")
    { return None; }
    #[cfg(feature = "canada")]
    canada::statute_page(&mut url);
    let existing = url.fragment().unwrap_or("").split(":~:").next().unwrap_or("").to_owned();
    let page = html_sibling(url.path()).filter(|_| canadian_page(&url).0 && !pdf_page_anchor(anchor.unwrap_or(&existing)));
    let converted = page.is_some();
    if let Some(page) = page { url.set_path(&page); }
    let mut resolved = anchor.map_or_else(|| if converted { String::new() } else { existing }, str::to_owned);
    if (crate::text::re_static!(r"(?i)/document\.do$").is_match(url.path()) || html_sibling(url.path()).is_some())
        && !pdf_page_anchor(&resolved)
    { resolved.clear(); }
    url.set_fragment((!resolved.is_empty()).then_some(resolved.as_str()));
    if canadian_page(&url).1 {
        // INTENTIONAL: Decisia requires both params for inline text-fragment jumps & scrolling. Do not remove.
        let kept: Vec<(String, String)> = url.query_pairs().filter(|(name, _)| name != "iframe" && name != "site_preference")
            .map(|(name, value)| (name.into_owned(), value.into_owned())).collect();
        url.query_pairs_mut().clear().extend_pairs(kept)
            .append_pair("iframe", "true")
            .append_pair("site_preference", "mobile");
    }
    Some(url.into())
}

/// UTF-16 span within a pinpoint text linked to its anchor URL on `page_url`.
#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct PinpointLink {
    pub pinpoint: usize,
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub url: String,
}

/// Link each pinpoint locator number (UTF-16 offsets) to its anchor URL on `page_url`.
pub fn pinpoint_links(pinpoints: &[crate::model::Pinpoint], page_url: &str) -> Vec<PinpointLink> {
    use crate::model::PinpointKind;
    static NUMBER: LazyLock<Regex> =
        LazyLock::new(|| legal_grammar::compile_rust_table_entry("url.pinpoint-number").unwrap());
    let mut links = Vec::new();
    for (index, pinpoint) in pinpoints.iter().enumerate() {
        let kind = match pinpoint.kind {
            PinpointKind::Paragraph => "paragraph",
            PinpointKind::Page => "page",
            PinpointKind::Section | PinpointKind::Subsection | PinpointKind::Rule | PinpointKind::Article
                | PinpointKind::Clause => "section",
            _ => continue,
        };
        let written = pinpoint.span.text.as_str();
        let utf16 = |byte: usize| written[..byte].encode_utf16().count();
        let numbers = NUMBER.find_iter(written).collect::<Vec<_>>();
        let plain = |found: &regex::Match| found.as_str().replace(char::is_whitespace, "");
        // The range's first number where its first locator starts ("132(m)" of 132(m)(i.1)), its last where its last
        // locator ends (the "6" of paras 105–6, the "(e)" of 63(1)(d)–(e)).
        let first = numbers.iter().find(|found| pinpoint.first.starts_with(&plain(found))).map(|found| (found, &pinpoint.first));
        let after = first.map_or(0, |(found, _)| found.end());
        let last = pinpoint.last.as_ref().and_then(|last| numbers.iter().rev()
            .find(|found| found.start() >= after && last.ends_with(&plain(found))).map(|found| (found, last)));
        for (found, locator) in first.into_iter().chain(last) {
            let label = if kind == "paragraph" { format!("par{locator}") } else { locator.clone() };
            let Some(url) = source_anchor_within(page_url, kind, &label, None).and_then(|anchor| source_url(page_url, Some(&anchor))) else { continue };
            links.push(PinpointLink { pinpoint: index, start: utf16(found.start()), end: utf16(found.end()),
                text: found.as_str().to_owned(), url });
        }
    }
    links
}


/// Whether an address opens a PDF document.
pub fn is_pdf_address(address: &str) -> bool {
    let is_pdf_path = |p: &str| p.ends_with(".pdf") || p.ends_with("/document.do");
    let Ok(url) = local_url(address) else {
        let lower = address.to_lowercase();
        let path = lower.split(['?', '#']).next().unwrap_or("");
        return is_pdf_path(path) || lower.split_once('#').is_some_and(|(_, f)| f.starts_with("page="));
    };
    let (path, href) = (url.path().to_lowercase(), url.as_str().to_lowercase());
    is_pdf_path(&path) || url.fragment().is_some_and(|f| f.to_lowercase().starts_with("page="))
        || url.query_pairs().any(|(name, value)| name == "rendition" && value.eq_ignore_ascii_case("pdf"))
        || ["laws.yukon.ca/cms/images/legislation/", "justice.gov.nt.ca/en/files/legislation/",
            "princeedwardisland.ca/sites/default/files/legislation/"].iter().any(|part| href.contains(part))
        || crate::text::re_static!(r"publications\.saskatchewan\.ca/api/v1/products/[^/]+/formats/").is_match(&href)
}

/// The paragraph or provision `link`'s anchor opens (`link` absolute, or a path on this host), and for a provision the part
/// of it a pinpoint names (pinpoint `sec2(1)(a)` of `…#sec2subsec1` gives `2(1)(a)`).
pub fn passage_locator(link: &str, pinpoints: &[String]) -> Option<(crate::source::FragmentLocator, Option<String>)> {
    let passage = crate::source::fragment_locator(local_url(link).ok()?.fragment().unwrap_or(""))?;
    let part = (passage.kind == "section").then(|| pinpoints.iter().filter_map(|pinpoint| crate::source::fragment_locator(pinpoint))
        .find(|pinpoint| pinpoint.kind == "section" && pinpoint.label.starts_with(&format!("{}(", passage.label))).map(|pinpoint| pinpoint.label)).flatten();
    Some((passage, part))
}

#[cfg(any(feature = "canada", feature = "uk"))]
fn chapter_value(chapter: &str) -> Option<String> {
    Some(crate::key::chapter_number(chapter)).filter(|value| !value.is_empty()).map(str::to_owned)
}

/// Best public URL for a full citation, or `None` when uncertain.
///
/// ```
/// # use legal_citations_data as _;
/// use legal_citations::format::Language;
/// let citations = legal_citations::extract("R v Jordan, 2016 SCC 27", &Default::default());
/// assert_eq!(legal_citations::url::url(&citations[0], Language::En).as_deref(),
///     Some("https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html"));
/// ```
pub fn url(citation: &Citation, language: Language) -> Option<String> {
    let named = matches!(citation.format, Some(Format::Neutral | Format::CanLii));
    #[cfg(feature = "canada")]
    if named {
        if let Some(page) = canlii_case(citation, language) { return Some(page); }
    }
    let options = crate::Options { resolve: false, parallel: false, ..Default::default() };
    citation.alias.as_ref().and_then(|target| crate::aliases::canonical(target, &options))
        .and_then(|canonical| publisher_page(&canonical, language, true))
        .or_else(|| publisher_page(citation, language, !named))
}

/// A full citation's page at each enabled jurisdiction's publisher, in order; a decision's CanLII page only where
/// `decision` (not where the caller read it already).
#[cfg_attr(not(all(feature = "canada", feature = "uk", feature = "us")), allow(unused_variables, unused_mut))]
fn publisher_page(citation: &Citation, language: Language, decision: bool) -> Option<String> {
    if citation.form != Form::Full || citation.is_ambiguous() { return None; }
    let mut found = None;
    // The Constitution Acts by their imperial citation, however the grammar shaped the rest.
    #[cfg(feature = "canada")]
    if matches!(citation.authority, crate::model::Authority::Statute | crate::model::Authority::Constitution)
        || matches!(citation.format, Some(Format::StatuteVolume | Format::RegulationSeries)) {
        if let Some(page) = canlii_constitutional_page(citation) { return Some(page); }
    }
    match citation.format {
        Some(Format::Neutral | Format::CanLii) => {
            #[cfg(feature = "canada")]
            if decision { found = canlii_case(citation, language); }
            found.or_else(|| caselaw(citation))
        }
        Some(Format::Reporter) => {
            #[cfg(feature = "us")]
            { found = courtlistener(citation); }
            found
        }
        Some(Format::Database) => eu_ecli(citation),
        Some(Format::StatuteVolume | Format::RegulationSeries) => {
            #[cfg(feature = "canada")]
            { found = canlii_legislation(citation).or_else(|| justice_laws(citation, language)); }
            #[cfg(feature = "uk")]
            { found = found.or_else(|| legislation_gov_uk(citation)); }
            #[cfg(feature = "us")]
            { found = found.or_else(|| us_public_law(citation)); }
            found.or_else(|| hk_elegislation(citation))
                .or_else(|| irish_statute_book(citation))
        }
        Some(Format::Code) => {
            #[cfg(feature = "us")]
            { found = us_code(citation); }
            found
        }
        Some(Format::Url) => citation.fields.url.clone().filter(|u| u.starts_with("https://") || u.starts_with("http://")),
        None => {
            #[cfg(feature = "uk")]
            { found = legislation_gov_uk(citation); }
            #[cfg(feature = "us")]
            { found = found.or_else(|| us_public_law(citation)); }
            found.or_else(|| eu_eli(citation))
                .or_else(|| irish_statute_book(citation))
        }
        _ => None,
    }
}

/// Official EUR-Lex ELI for EU Regulations, Directives, and Decisions (`Regulation (EU) 2016/679`).
pub fn eu_eli(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.is_ambiguous() { return None; }
    let series = citation.fields.series.as_deref()?.trim().to_ascii_lowercase();
    let kind = [("regulation", "reg"), ("directive", "dir"), ("decision", "dec")].into_iter()
        .find_map(|(noun, code)| [" (eu", " (ec", " (eec"].iter().take(if code == "dec" { 2 } else { 3 })
            .any(|sub| series.starts_with(noun) && series[noun.len()..].starts_with(sub)).then_some(code))?;
    let (a, b) = citation.fields.number.as_deref()?.trim().split_once('/')?;
    if !a.bytes().all(|c| c.is_ascii_digit()) || !b.bytes().all(|c| c.is_ascii_digit()) { return None; }
    // Modern EU numbering is YYYY/N (e.g. 2016/679); older EC numbering is N/YYYY (e.g. 95/46 or 44/2001).
    let (year, num) = if a.len() == 4 { (a, crate::text::plain_number(b)) }
        else if b.len() == 4 { (b, crate::text::plain_number(a)) } else { return None; };
    (!num.is_empty()).then(|| format!("https://eur-lex.europa.eu/eli/{kind}/{year}/{num}/oj"))
}

/// Official EUR-Lex ECLI lookup for CJEU / General Court / Civil Service Tribunal judgments (`ECLI:EU:C:2020:559`).
pub fn eu_ecli(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.format != Some(Format::Database)
        || !citation.fields.reporter.as_deref().is_some_and(|r| r.eq_ignore_ascii_case("ECLI")) { return None; }
    let raw = citation.fields.number.as_deref()?.trim();
    let ecli = raw.strip_prefix("ECLI:").or_else(|| raw.strip_prefix("ecli:")).unwrap_or(raw);
    let mut parts = ecli.split(':');
    let (Some("EU"), Some(court @ ("C" | "T" | "F")), Some(year), Some(num), None) =
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next()) else { return None };
    (year.len() == 4 && year.bytes().all(|c| c.is_ascii_digit()) && !num.is_empty() && num.bytes().all(|c| c.is_ascii_digit()))
        .then(|| format!("https://eur-lex.europa.eu/legal-content/EN/TXT/?uri=ecli:ECLI:EU:{court}:{year}:{num}"))
}

/// Official Hong Kong e-Legislation (`Cap. 32` → `https://www.elegislation.gov.hk/hk/cap32`),
/// emitted ONLY when jurisdiction is explicitly Hong Kong (`hk`) so `Cap.` in other Commonwealth countries is never mislinked.
pub fn hk_elegislation(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.jurisdiction.as_deref() != Some("hk")
        || !citation.fields.series.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("Cap") || s.eq_ignore_ascii_case("Cap."))
    { return None; }
    let ch = citation.fields.chapter.as_deref()?.trim();
    (!ch.is_empty() && ch.bytes().all(|b| b.is_ascii_alphanumeric()) && ch.as_bytes()[0].is_ascii_digit())
        .then(|| format!("https://www.elegislation.gov.hk/hk/cap{}", ch.to_ascii_lowercase()))
}

/// Official Irish Statute Book ELI (`S.I. No. 1/2020` → `/eli/2020/si/1/made/en/html`,
/// and `No. 37 of 2015` when jurisdiction is `ie` → `/eli/2015/act/37/enacted/en/html`).
pub fn irish_statute_book(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.is_ambiguous() { return None; }
    let span = citation.span.text.trim();
    let (cap, (kind, stage)) = if let Some(c) =
        crate::text::re_static!(r"(?i)^S\.?I\.?\s+No\.?\s*(\d+)\s*(?:/|\s+of\s+)(\d{4})$").captures(span)
    {
        (c, ("si", "made"))
    } else if citation.jurisdiction.as_deref() == Some("ie") {
        (crate::text::re_static!(r"(?i)\b(?:Act\s+)?No\.?\s*(\d+)\s+of\s+(\d{4})$").captures(span)?, ("act", "enacted"))
    } else { return None };
    let (num, year) = (crate::text::plain_number(&cap[1]), cap[2].parse::<u32>().ok()?);
    (year >= 1922 && !num.is_empty())
        .then(|| format!("https://www.irishstatutebook.ie/eli/{year}/{kind}/{num}/{stage}/en/html"))
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    #[cfg(feature = "canada")]
    canada::warm();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Authority, CourtRef, Span};

    #[test]
    fn added_caselaw_templates_resolve() {
        for (court_id, year, num, expected) in [
            ("ewcc", "2026", "39", "https://caselaw.nationalarchives.gov.uk/ewcc/2026/39"),
            ("ewcr", "2026", "7", "https://caselaw.nationalarchives.gov.uk/ewcr/2026/7"),
            ("ukiptrib", "2024", "2", "https://caselaw.nationalarchives.gov.uk/ukiptrib/2024/2"),
            ("sgdc", "2026", "407", "https://www.elitigation.sg/gd/s/2026_SGDC_407"),
            ("sgmc", "2023", "2", "https://www.elitigation.sg/gd/s/2023_SGMC_2"),
            ("sgfc", "2026", "164", "https://www.elitigation.sg/gd/s/2026_SGFC_164"),
        ] {
            let mut c = Citation {
                form: Form::Full, format: Some(Format::Neutral), authority: Authority::Case,
                court: Some(CourtRef { id: court_id.into(), text: court_id.to_uppercase() }),
                span: Span { start: 0, end: 1, text: "x".into() },
                full_span: Span { start: 0, end: 1, text: "x".into() }, ..Citation::default()
            };
            (c.fields.year, c.fields.number) = (Some(year.into()), Some(num.into()));
            assert_eq!(caselaw(&c).as_deref(), Some(expected), "caselaw mismatch for {court_id}");
        }
    }
}
