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
//! Source-part routes are derived from the same court records and their
//! neutral identifiers; there is no separate route inventory.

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
            let written = format!("{} ({})", court.neutral.first()?, division.content);
            registry.courts.iter().find(|row| row.parent.as_deref() == Some(court.id.as_str())
                && row.aliases.iter().any(|alias| alias.eq_ignore_ascii_case(&written)))?
        }
    };
    Some(row.caselaw.as_ref()?.replace("{year}", citation.fields.year.as_deref()?)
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
    static PAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^page=-?[0-9]+$").unwrap());
    PAGE.is_match(crate::text::trim_javascript_whitespace(anchor))
}

/// A PDF's address or path as its HTML sibling's (`….pdf` as `….html`, the extension in any case); none for another.
fn html_sibling(pdf: &str) -> Option<String> {
    let stem = pdf.len().checked_sub(".pdf".len())
        .filter(|&at| pdf.get(at..).is_some_and(|extension| extension.eq_ignore_ascii_case(".pdf")))?;
    Some(format!("{}.html", &pdf[..stem]))
}

#[cfg(any(feature = "canada", feature = "uk"))]
fn four_digit_year(value: &str) -> Option<String> {
    let digits = value.chars().filter(char::is_ascii_digit).collect::<String>();
    (digits.len() == 4).then_some(digits)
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
    static PARAGRAPH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^par([0-9]+)").unwrap());
    static PAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:page=?)?([0-9]+)").unwrap());
    static NUMBERED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([0-9]+(?:\.[0-9]+)*)(?:\s*\(([^()]+)\))?").unwrap());
    static SECTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^sec[A-Za-z0-9_.-]+").unwrap());
    static QUEBEC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/(?:en|fr)/qc/laws/").unwrap());
    let url = url::Url::parse(page_url).ok()?;
    let (canlii, decisia) = canadian_page(&url);
    match kind {
        "paragraph" => {
            let number = PARAGRAPH.captures(label)?;
            ((canlii && url.path().contains("/doc/")) || decisia)
                .then(|| format!("par{}", crate::text::plain_number(&number[1])))
        }
        "page" => {
            let number = PAGE.captures(label)?;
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
        _ if QUEBEC.is_match(url.path()) => {
            NUMBERED.captures(number).map(|numbered| format!("se:{}", numbered[1].replace('.', "_")))
        }
        _ if too_deep => None,
        _ => SECTION.find(label).map(|found| found.as_str().to_owned()).or_else(|| {
            let prefix = match kind { "article" => "art", "rule" => "rule", _ => "sec" };
            NUMBERED.captures(label).map(|numbered| format!("{prefix}{}{}", &numbered[1],
                numbered.get(2).map(|subsection| format!("subsec{}", subsection.as_str())).unwrap_or_default()))
        }),
    }
}

/// A legal source's address as it is linked, at `anchor` (else the anchor it has): None for an
/// address that is not http(s) or a host whose pages cannot be linked; a CanLII PDF opens its page
/// unless the anchor is a PDF page; a PDF keeps only a `page=N` anchor; a Decisia decision opens
/// in the viewer its text fragments need.
pub fn source_url(address: &str, anchor: Option<&str>) -> Option<String> {
    static UNLINKABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:^|\.)getcaselaw\.com$").unwrap());
    static DOCUMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)/document\.do$").unwrap());
    let mut url = url::Url::parse(address).ok()?;
    if url.host_str().is_some_and(|host| UNLINKABLE.is_match(host)) || !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    #[cfg(feature = "canada")]
    canada::statute_page(&mut url);
    let existing = url.fragment().unwrap_or("").split(":~:").next().unwrap_or("").to_owned();
    let page = html_sibling(url.path()).filter(|_| canadian_page(&url).0 && !pdf_page_anchor(anchor.unwrap_or(&existing)));
    let converted = page.is_some();
    if let Some(page) = page { url.set_path(&page); }
    let mut resolved = anchor.map_or_else(|| if converted { String::new() } else { existing }, str::to_owned);
    if (DOCUMENT.is_match(url.path()) || html_sibling(url.path()).is_some()) && !pdf_page_anchor(&resolved) {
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

/// The paragraph or provision a link's anchor opens (`par12`; `sec2subsec1` is provision `2(1)`),
/// and for a provision the part of it the citation pinpoints (`sec2(1)(a)` gives `2(1)(a)`).
#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct PassageLocator {
    /// "paragraph" or "section".
    pub kind: &'static str,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
}

/// Whether an address (absolute, or a path on this host) opens a PDF: a `.pdf`, a Decisia `document.do`, a
/// `rendition=pdf` download, a territory's or province's statute files served as PDFs, or any address opened at a PDF
/// page (`#page=12`, the PDF open parameter: a journal's PDF served without the extension).
pub fn is_pdf_address(address: &str) -> bool {
    static SASKATCHEWAN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"publications\.saskatchewan\.ca/api/v1/products/[^/]+/formats/").unwrap());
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
        || SASKATCHEWAN.is_match(&href)
}

/// [`PassageLocator`] of `link` (absolute, or a path on this host), from its anchor.
pub fn passage_locator(link: &str, pinpoints: &[String]) -> Option<PassageLocator> {
    static PARAGRAPH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^par([0-9]+)$").unwrap());
    static SECTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^sec([A-Za-z0-9_.-]+?)(?:subsec([A-Za-z0-9_]+))?$").unwrap());
    let url = local_url(link).ok()?;
    let anchor = url.fragment().unwrap_or("");
    if let Some(paragraph) = PARAGRAPH.captures(anchor) {
        return Some(PassageLocator { kind: "paragraph", label: paragraph[1].to_owned(), part: None });
    }
    let section = SECTION.captures(anchor)?;
    let label = format!("{}{}", &section[1], section.get(2).map(|sub| format!("({})", sub.as_str())).unwrap_or_default());
    let part = pinpoints.iter().filter_map(|pinpoint| pinpoint.strip_prefix("sec").filter(|rest| !rest.is_empty()))
        .find(|value| value.starts_with(&format!("{label}("))).map(str::to_owned);
    Some(PassageLocator { kind: "section", label, part })
}

#[cfg(any(feature = "canada", feature = "uk"))]
fn chapter_value(chapter: &str) -> Option<String> {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| legal_grammar::compile_rust_table_entry("url.chapter-label").unwrap());
    let value = LABEL.replace(chapter.trim(), "").trim().to_owned();
    (!value.is_empty()).then_some(value)
}

/// The best public URL for a full citation: CanLII, Find Case Law or
/// CourtListener for decisions; CanLII, Justice Laws or legislation.gov.uk
/// for legislation. `None` when no source is certain. A neutral citation or
/// CanLII identifier links to the document it names ("1929 CanLII 438"); a
/// report, to its decision's, through the alias table.
pub fn url(citation: &Citation, language: Language) -> Option<String> {
    let named = matches!(citation.format, Some(Format::Neutral | Format::CanLii));
    #[cfg(feature = "canada")]
    if named {
        if let Some(page) = canlii_case(citation, language) { return Some(page); }
    }
    let options = crate::Options { resolve: false, parallel: false, ..Default::default() };
    crate::aliases::resolve(citation).and_then(|target| crate::aliases::canonical(&target, &options))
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
    match citation.format? {
        Format::Neutral | Format::CanLii => {
            #[cfg(feature = "canada")]
            if decision { found = canlii_case(citation, language); }
            found.or_else(|| caselaw(citation))
        }
        Format::Reporter => {
            #[cfg(feature = "us")]
            { found = courtlistener(citation); }
            found
        }
        Format::StatuteVolume | Format::RegulationSeries => {
            #[cfg(feature = "canada")]
            { found = canlii_legislation(citation).or_else(|| justice_laws(citation, language)); }
            #[cfg(feature = "uk")]
            { found = found.or_else(|| legislation_gov_uk(citation)); }
            found
        }
        Format::Url => citation
            .fields
            .url
            .clone()
            .filter(|url| url.starts_with("https://") || url.starts_with("http://")),
        _ => None,
    }
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    #[cfg(feature = "canada")]
    canada::warm();
}
