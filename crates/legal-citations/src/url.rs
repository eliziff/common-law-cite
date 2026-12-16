//! Resolve a citation to the URL of a public source.
//!
//! Every builder abstains (`None`) when the identity is uncertain: an unknown
//! court, a series without a public route, a chapter that does not map to an
//! id deterministically. Nothing here guesses a route from a court prefix.
//!
//! * CanLII decisions ([`canlii_case`]) from neutral and CanLII citations via
//!   the registry court's CanLII route: the
//!   slug is `{year}{code}{number}` with the neutral code as written
//!   lowercased (`2019 FC 123` → `ca/fct/…/2019fc123`), a database id keeps
//!   its registry casing (`nb/NBQB`), and `2004 CanLII 12345 (ON CA)` →
//!   `…/on/onca/doc/2004/2004canlii12345/…`. Only Canadian courts with a
//!   single-word code qualify. A French neutral code (the registry lists
//!   codes English first, then French) uses the court's `canlii_fr` route and
//!   a French page (`2019 NBBR 5` → `fr/nb/NBQB/…/2019nbbr5`); a French page
//!   of an English code of the five bilingual federal courts uses the French
//!   code and database (`SCC`→`csc`, `FCA`→`caf`, `FC`→`cf`, `TCC`→`cci`,
//!   `CMAC`→`cacm`); any other French page keeps
//!   the English route and slug.
//! * CanLII anchors ([`source_anchor_within`]), [`is_canlii_url`] and [`canlii_pdf_url`].
//! * CanLII legislation ([`canlii_legislation`]) for series the registry
//!   routes to CanLII, with CanLII's id scheme (`rsc-1985-c-c-46`,
//!   `sor-2002-227`, `o-reg-191-11`, `crc-c-870`).
//! * Justice Laws ([`justice_laws`]) for RSC 1985 acts and SOR/SI/CRC
//!   regulations, whose ids are their citations.
//! * A neutral citation's publisher ([`caselaw`]) where its court's registry row names one: The National
//!   Archives' Find Case Law for UK courts (`/uksc/2019/5`, a division's `/ewhc/ch/2019/123`).
//! * legislation.gov.uk ([`legislation_gov_uk`]) for UK public general Acts by calendar year (from 1963) or
//!   regnal year.
//! * CourtListener ([`courtlistener`]) citation lookup for US reporters.
//!   Source-part routes are derived from the same court records and their
//!   neutral identifiers; there is no separate route inventory.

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

/// A neutral citation's page at the publisher its court's registry row names ([`registry::Court::caselaw`]); where the
/// citation names a division ("[2019] EWHC 123 (Ch)"), the division's row, and none for a division the registry lacks.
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

/// `encodeURIComponent`.
pub fn encode_component(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            output.push(char::from(byte));
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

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

// ---------------------------------------------------------------------------
// A source's page at a pinpoint: the anchor each publisher's page has for it

/// The anchor a source's page has for a locator its reading labels (`par12`, `page 3`, `2(1)`,
/// `sec2subsec1`): `par12` on a CanLII decision or a Decisia decision, `page=3` on a PDF, and on a
/// CanLII statute `sec2` or `sec2subsec1` (`art1457` for an article, `rule3` for a rule), on a
/// Quebec one its article's LégisQuébec id (`se:18_1`); on a statute page of Justice Laws, BC Laws,
/// Manitoba, New Brunswick or Newfoundland and Labrador, the id that publisher prints for the
/// provision ([`canada::statute_anchor`]). None where the page has no such anchor. With `depth`, a CanLII statute's
/// anchor only for a locator at most `depth` levels below its section (`7` is 0, `7(2)` 1, `7(2)(a)` 2); a Quebec
/// statute's names only the article, at any depth.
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

/// A legal source's address as it is linked, at `anchor` (else the anchor it has): None for an
/// address that is not http(s) or a host whose pages cannot be linked; a CanLII PDF opens its page
/// unless the anchor is a PDF page; a PDF keeps only a `page=N` anchor; a Decisia decision opens
/// in the viewer its text fragments need.
pub fn source_url(address: &str, anchor: Option<&str>) -> Option<String> {
    let mut url = url::Url::parse(address).ok()?;
    if url.host_str().is_some_and(|host| crate::text::re_static!(r"(?i)(?:^|\.)getcaselaw\.com$").is_match(host))
        || !matches!(url.scheme(), "http" | "https")
    {
        return None;
    }
    #[cfg(feature = "canada")]
    canada::statute_page(&mut url);
    let existing = url.fragment().unwrap_or("").split(":~:").next().unwrap_or("").to_owned();
    let page = html_sibling(url.path()).filter(|_| canadian_page(&url).0 && !pdf_page_anchor(anchor.unwrap_or(&existing)));
    let converted = page.is_some();
    if let Some(page) = page { url.set_path(&page); }
    let mut resolved = anchor.map_or_else(|| if converted { String::new() } else { existing }, str::to_owned);
    if (crate::text::re_static!(r"(?i)/document\.do$").is_match(url.path()) || html_sibling(url.path()).is_some())
        && !pdf_page_anchor(&resolved)
    {
        resolved.clear();
    }
    url.set_fragment((!resolved.is_empty()).then_some(resolved.as_str()));
    if canadian_page(&url).1 {
        // INTENTIONAL, LOAD-BEARING FEATURE - text fragments cannot work on
        // Decisia without both parameters. This is not a flaw, lint, or
        // cosmetic preference; do not remove or "normalize" either one.
        //
        // iframe=true: the default Decisia document URL is an iframe shell with
        // no document text at all, so neither paragraph anchors nor
        // #:~:text= directives can resolve against it. iframe=true serves the
        // document inline.
        //
        // site_preference=mobile: in the desktop rendering, a successful
        // text-fragment jump locks the viewport onto the matched text and the
        // page cannot be scrolled afterwards. Only the mobile rendering scrolls
        // normally after a fragment jump. Both behaviors were verified in live
        // Chrome; server-side probes and static HTML inspection cannot see
        // them, so an apparent absence of justification here is not evidence
        // the parameters are removable.
        //
        // Side effect, deliberately accepted: Decisia remembers site_preference
        // in a cookie. That only affects visitors who arrive via Beaver's deep
        // links. A regular user browsing the publisher normally clicks plain
        // desktop URLs and sees the identical desktop site - their experience
        // is completely unchanged.
        let kept: Vec<(String, String)> = url.query_pairs()
            .filter(|(name, _)| name != "iframe" && name != "site_preference")
            .map(|(name, value)| (name.into_owned(), value.into_owned())).collect();
        url.query_pairs_mut().clear().extend_pairs(kept)
            .append_pair("iframe", "true")
            .append_pair("site_preference", "mobile");
    }
    Some(url.into())
}

/// One number a citation's pinpoint writes: where it is written (UTF-16 offsets into the citation's text) and the
/// source's page at it.
#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct PinpointLink {
    pub pinpoint: usize,
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub url: String,
}

/// Each number the pinpoints write (their `span.text`, as [`crate::extract`] reads them), linked on its own to the place
/// the page at `page_url` has for it ([`source_anchor_within`], [`source_url`]): `paras 30–32` links 30 to paragraph 30 and 32
/// to paragraph 32; the words around them (`paras`) are not linked, and a number the page has no place for is left out.
/// Each link's `start` and `end` are UTF-16 offsets in its pinpoint's words, `pinpoint` the pinpoint's index.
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


/// Whether an address (absolute, or a path on this host) opens a PDF: a `.pdf`, a Decisia `document.do`, a
/// `rendition=pdf` download, a territory's or province's statute files served as PDFs, or any address opened at a PDF
/// page (`#page=12`, the PDF open parameter: a journal's PDF served without the extension).
pub fn is_pdf_address(address: &str) -> bool {
    let Ok(url) = local_url(address) else {
        let address = address.to_lowercase();
        let path = address.split(['?', '#']).next().unwrap_or("");
        return path.ends_with(".pdf") || path.ends_with("/document.do")
            || address.split_once('#').is_some_and(|(_, fragment)| fragment.starts_with("page="));
    };
    let path = url.path().to_lowercase();
    let href = url.as_str().to_lowercase();
    path.ends_with(".pdf") || path.ends_with("/document.do")
        || url.fragment().is_some_and(|fragment| fragment.to_lowercase().starts_with("page="))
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

/// The best public URL for a full citation: CanLII, Find Case Law or
/// CourtListener for decisions; CanLII, Justice Laws or legislation.gov.uk
/// for legislation. `None` when no source is certain. A neutral citation or
/// CanLII identifier links to the document it names ("1929 CanLII 438"); a
/// report, to its decision's, through the alias table.
///
/// ```
/// # use legal_citations_data as _;
/// use legal_citations::format::Language;
///
/// let citations = legal_citations::extract("R v Jordan, 2016 SCC 27", &Default::default());
/// assert_eq!(
///     legal_citations::url::url(&citations[0], Language::En).as_deref(),
///     Some("https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html"),
/// );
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
    if citation.form != Form::Full || citation.is_ambiguous() {
        return None;
    }
    let mut found = None;
    // The Constitution Acts by their imperial citation, however the grammar shaped the rest.
    #[cfg(feature = "canada")]
    if matches!(citation.authority, crate::model::Authority::Statute | crate::model::Authority::Constitution)
        || matches!(citation.format, Some(Format::StatuteVolume | Format::RegulationSeries)) {
        if let Some(page) = canlii_constitutional_page(citation) {
            return Some(page);
        }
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
            found
                .or_else(|| hk_elegislation(citation))
                .or_else(|| irish_statute_book(citation))
        }
        Some(Format::Code) => {
            #[cfg(feature = "us")]
            { found = us_code(citation); }
            found
        }
        Some(Format::Url) => citation
            .fields
            .url
            .clone()
            .filter(|url| url.starts_with("https://") || url.starts_with("http://")),
        None => {
            #[cfg(feature = "uk")]
            { found = legislation_gov_uk(citation); }
            found
                .or_else(|| eu_eli(citation))
                .or_else(|| irish_statute_book(citation))
        }
        _ => None,
    }
}

/// Official EUR-Lex ELI for EU Regulations, Directives, and Decisions (`Regulation (EU) 2016/679`).
pub fn eu_eli(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.is_ambiguous() {
        return None;
    }
    let series = citation.fields.series.as_deref()?.trim();
    let lower = series.to_ascii_lowercase();
    let kind = if lower.starts_with("regulation (eu") || lower.starts_with("regulation (ec") || lower.starts_with("regulation (eec") {
        "reg"
    } else if lower.starts_with("directive (eu") || lower.starts_with("directive (ec") || lower.starts_with("directive (eec") {
        "dir"
    } else if lower.starts_with("decision (eu") || lower.starts_with("decision (ec") {
        "dec"
    } else {
        return None;
    };
    let num_pair = citation.fields.number.as_deref()?.trim();
    let (a, b) = num_pair.split_once('/')?;
    if !a.chars().all(|c| c.is_ascii_digit()) || !b.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    // Modern EU numbering is YYYY/N (e.g. 2016/679); older EC numbering is N/YYYY (e.g. 95/46 or 44/2001).
    let (year, num) = if a.len() == 4 {
        (a, crate::text::plain_number(b))
    } else if b.len() == 4 {
        (b, crate::text::plain_number(a))
    } else {
        return None;
    };
    if num.is_empty() {
        return None;
    }
    Some(format!("https://eur-lex.europa.eu/eli/{kind}/{year}/{num}/oj"))
}

/// Official EUR-Lex ECLI lookup for CJEU / General Court / Civil Service Tribunal judgments (`ECLI:EU:C:2020:559`).
pub fn eu_ecli(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.format != Some(Format::Database) {
        return None;
    }
    if !citation.fields.reporter.as_deref().is_some_and(|r| r.eq_ignore_ascii_case("ECLI")) {
        return None;
    }
    let raw = citation.fields.number.as_deref()?.trim();
    let ecli = raw.strip_prefix("ECLI:").or_else(|| raw.strip_prefix("ecli:")).unwrap_or(raw);
    let mut parts = ecli.split(':');
    let (Some("EU"), Some(court @ ("C" | "T" | "F")), Some(year), Some(num), None) =
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if year.len() != 4 || !year.chars().all(|c| c.is_ascii_digit()) || num.is_empty() || !num.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(format!("https://eur-lex.europa.eu/legal-content/EN/TXT/?uri=ecli:ECLI:EU:{court}:{year}:{num}"))
}

/// Official Hong Kong e-Legislation (`Cap. 32` → `https://www.elegislation.gov.hk/hk/cap32`),
/// emitted ONLY when jurisdiction is explicitly Hong Kong (`hk`) so `Cap.` in other Commonwealth countries is never mislinked.
pub fn hk_elegislation(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.jurisdiction.as_deref() != Some("hk") {
        return None;
    }
    if !citation.fields.series.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("Cap") || s.eq_ignore_ascii_case("Cap.")) {
        return None;
    }
    let ch = citation.fields.chapter.as_deref()?.trim();
    if ch.is_empty() || !ch.bytes().all(|b| b.is_ascii_alphanumeric()) || !ch.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    Some(format!("https://www.elegislation.gov.hk/hk/cap{}", ch.to_ascii_lowercase()))
}

/// Official Irish Statute Book ELI (`S.I. No. 1/2020` → `/eli/2020/si/1/made/en/html`,
/// and `No. 37 of 2015` when jurisdiction is `ie` → `/eli/2015/act/37/enacted/en/html`).
pub fn irish_statute_book(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.is_ambiguous() {
        return None;
    }
    let span = citation.span.text.trim();
    if let Some(cap) = crate::text::re_static!(r"(?i)^S\.?I\.?\s+No\.?\s*(\d+)\s*(?:/|\s+of\s+)(\d{4})$").captures(span) {
        let num = crate::text::plain_number(&cap[1]);
        let year: u32 = cap[2].parse().ok()?;
        if year >= 1922 && !num.is_empty() {
            return Some(format!("https://www.irishstatutebook.ie/eli/{year}/si/{num}/made/en/html"));
        }
    }
    if citation.jurisdiction.as_deref() == Some("ie") {
        if let Some(cap) = crate::text::re_static!(r"(?i)\b(?:Act\s+)?No\.?\s*(\d+)\s+of\s+(\d{4})$").captures(span) {
            let num = crate::text::plain_number(&cap[1]);
            let year: u32 = cap[2].parse().ok()?;
            if year >= 1922 && !num.is_empty() {
                return Some(format!("https://www.irishstatutebook.ie/eli/{year}/act/{num}/enacted/en/html"));
            }
        }
    }
    None
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    #[cfg(feature = "canada")]
    canada::warm();
}
