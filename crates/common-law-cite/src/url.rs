//! Public URL resolution (CanLII, Justice Laws, Find Case Law, legislation.gov.uk, legislation.govt.nz,
//! CourtListener, GovInfo, EUR-Lex, Hong Kong e-Legislation, Irish Statute Book, and regional LIIs).
use crate::format::Language;
use crate::model::{Citation, Form, Format};
use crate::registry;
use regex::Regex;
use std::sync::LazyLock;

#[cfg(feature = "canada")] mod canada;
#[cfg(feature = "canada")] pub use canada::*;
#[cfg(feature = "uk")] mod uk;
#[cfg(feature = "uk")] pub use uk::*;
#[cfg(feature = "us")] mod us;
#[cfg(feature = "us")] pub use us::*;

#[cfg(any(feature = "uk", feature = "us"))]
pub(super) fn year_num_url(prefix: &str, yr: &str, num: &str, min_yr: u32) -> Option<String> {
    let (year, plain) = (yr.parse::<u32>().ok()?, crate::text::plain_number(num));
    (year >= min_yr && crate::text::is_ascii_digits(num) && !plain.is_empty()).then(|| format!("{prefix}/{year}/{plain}"))
}
pub(super) fn strip_abbr<'a>(mut s: &'a str, letters: &[u8]) -> Option<&'a str> {
    for &ch in letters {
        if !s.as_bytes().first().is_some_and(|b| b.eq_ignore_ascii_case(&ch)) { return None; }
        s = s[1..].strip_prefix('.').unwrap_or(&s[1..]);
    }
    Some(s)
}
pub(super) fn ws_after<'a>(s: &'a str, letters: &[u8]) -> Option<&'a str> {
    strip_abbr(s, letters).filter(|r| r.starts_with(char::is_whitespace)).map(str::trim_start)
}
#[inline] fn is_full_unambig(c: &Citation) -> bool { c.form == Form::Full && !c.is_ambiguous() }
fn leading_digits(s: &str) -> Option<&str> {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    (n > 0).then(|| &s[..n])
}
fn parse_numbered(s: &str) -> Option<(&str, Option<&str>)> {
    let bytes = s.as_bytes();
    let mut end = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if end == 0 { return None; }
    while bytes.get(end) == Some(&b'.') {
        let d = bytes[end + 1..].iter().take_while(|b| b.is_ascii_digit()).count();
        if d == 0 { break; }
        end += 1 + d;
    }
    let sub = s[end..].trim_start().strip_prefix('(').and_then(|r| r.split_once(')')).map(|(i, _)| i).filter(|i| !i.is_empty() && !i.contains('('));
    Some((&s[..end], sub))
}
/// Neutral citation page at its court's publisher (including division rows when matched).
pub fn caselaw(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.format != Some(Format::Neutral) { return None; }
    let reg = registry::registry();
    let court = reg.court(&citation.court.as_ref()?.id)?;
    let core_end = citation.core().end;
    let div = citation.parentheticals.iter().find(|i| (core_end..=core_end + 2).contains(&i.span.start)
        && !i.content.is_empty() && i.content.chars().all(char::is_alphabetic));
    let row = div.and_then(|d| {
        let written = format!("{} ({})", court.neutral().first()?, d.content);
        reg.courts().iter().find(|r| r.parent() == Some(court.id()) && r.aliases().iter().any(|a| a.eq_ignore_ascii_case(&written)))
    }).unwrap_or(court);
    let num = crate::text::plain_number(citation.fields.number.as_deref()?);
    let mut out = row.caselaw()?.replace("{year}", citation.fields.year.as_deref()?).replace("{number}", num);
    while let Some(at) = out.find("{number:0") {
        let Some((ws, _)) = out[at + 9..].split_once('}') else { break };
        let Ok(w) = ws.parse::<usize>() else { break };
        out.replace_range(at..at + 10 + ws.len(), &format!("{num:0>w$}"));
    }
    Some(out)
}
#[cfg_attr(not(feature = "canada"), allow(unused_variables))]
fn canadian_page(url: &url::Url) -> (bool, bool) {
    #[cfg(feature = "canada")] return (canada::on_canlii_org(url), canada::is_decisia_document(url));
    #[cfg(not(feature = "canada"))] (false, false)
}
pub(super) fn percent_encode(value: &str, unreserved: &[u8]) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || unreserved.contains(&b) { out.push(char::from(b)); }
        else { out.push_str(&format!("%{b:02X}")); }
    }
    out
}
/// `encodeURIComponent`.
pub fn encode_component(value: &str) -> String { percent_encode(value, b"-_.!~*'()") }
fn local_url(address: &str) -> Result<url::Url, url::ParseError> {
    static LOCAL: LazyLock<url::Url> = LazyLock::new(|| url::Url::parse("http://mike.local").unwrap());
    url::Url::options().base_url(Some(&LOCAL)).parse(address)
}
fn pdf_page_anchor(anchor: &str) -> bool {
    crate::text::strip_prefix_ascii_ci(crate::text::trim_javascript_whitespace(anchor), "page=")
        .map(|r| r.strip_prefix('-').unwrap_or(r)).is_some_and(crate::text::is_ascii_digits)
}
pub(super) fn on_domain(url: &url::Url, domain: &str) -> bool {
    let host = url.host_str().unwrap_or("").trim_end_matches('.');
    host.eq_ignore_ascii_case(domain) || crate::text::strip_suffix_ascii_ci(host, domain).is_some_and(|s| s.ends_with('.'))
}
fn html_sibling(pdf: &str) -> Option<String> { crate::text::strip_suffix_ascii_ci(pdf, ".pdf").map(|s| format!("{s}.html")) }

/// Fragment anchor for a locator on a supported publisher page (`par12`, `page=3`, `sec2subsec1`).
pub fn source_anchor_within(page_url: &str, kind: &str, label: &str, depth: Option<usize>) -> Option<String> {
    let number = crate::text::strip_prefix_ascii_ci(label, "sec").unwrap_or(label);
    let too_deep = depth.is_some_and(|d| crate::format::parse_locator(number).is_some_and(|p| p.suffixes.len() > d));
    let url = url::Url::parse(page_url).ok()?;
    let (canlii, decisia) = canadian_page(&url);
    match kind {
        "paragraph" => leading_digits(crate::text::strip_prefix_ascii_ci(label, "par")?)
            .filter(|_| (canlii && url.path().contains("/doc/")) || decisia).map(|n| format!("par{}", crate::text::plain_number(n))),
        "page" => leading_digits(crate::text::strip_prefix_ascii_ci(label, "page").map_or(label, |r| r.strip_prefix('=').unwrap_or(r)))
            .filter(|_| crate::text::ends_ascii_ci(url.path(), &[".pdf"])).map(|n| format!("page={}", crate::text::plain_number(n))),
        _ if !canlii => { #[cfg(feature = "canada")] return canada::statute_anchor(&url, label); #[cfg(not(feature = "canada"))] None }
        _ if !url.path().contains("/laws/") => None,
        _ if url.path().starts_with("/en/qc/laws/") || url.path().starts_with("/fr/qc/laws/") => parse_numbered(number).map(|(n, _)| format!("se:{}", n.replace('.', "_"))),
        _ if too_deep => None,
        _ => crate::text::strip_prefix_ascii_ci(label, "sec").and_then(|rest| {
            let n = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')).count();
            (n > 0).then(|| label[..3 + n].to_owned())
        }).or_else(|| {
            let pfx = match kind { "article" => "art", "rule" => "rule", _ => "sec" };
            parse_numbered(label).map(|(n, sub)| format!("{pfx}{n}{}", sub.map(|s| format!("subsec{s}")).unwrap_or_default()))
        }),
    }
}
/// Canonical linked URL for a legal source at `anchor`.
pub fn source_url(address: &str, anchor: Option<&str>) -> Option<String> {
    let mut url = url::Url::parse(address).ok()?;
    if on_domain(&url, "getcaselaw.com") || !matches!(url.scheme(), "http" | "https") { return None; }
    #[cfg(feature = "canada")] canada::statute_page(&mut url);
    let existing = url.fragment().unwrap_or("").split(":~:").next().unwrap_or("").to_owned();
    let page = html_sibling(url.path()).filter(|_| canadian_page(&url).0 && !pdf_page_anchor(anchor.unwrap_or(&existing)));
    let converted = page.is_some();
    if let Some(page) = page { url.set_path(&page); }
    let mut resolved = anchor.map_or_else(|| if converted { String::new() } else { existing }, str::to_owned);
    if crate::text::ends_ascii_ci(url.path(), &["/document.do", ".pdf"]) && !pdf_page_anchor(&resolved) { resolved.clear(); }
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
pub struct PinpointLink { pub pinpoint: usize, pub start: usize, pub end: usize, pub text: String, pub url: String }

/// Link each pinpoint locator number (UTF-16 offsets) to its anchor URL on `page_url`.
pub fn pinpoint_links(pinpoints: &[crate::model::Pinpoint], page_url: &str) -> Vec<PinpointLink> {
    use crate::model::PinpointKind as K;
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| legal_grammar::compile_rust_table_entry("url.pinpoint-number").unwrap());
    let mut links = Vec::new();
    for (pinpoint, pp) in pinpoints.iter().enumerate() {
        let kind = match pp.kind { K::Paragraph => "paragraph", K::Page => "page", K::Article => "article", K::Rule => "rule", K::Section | K::Subsection | K::Clause => "section", _ => continue };
        let w = pp.span.text.as_str();
        let nums: Vec<_> = NUMBER.find_iter(w).collect();
        let plain = |m: &regex::Match| m.as_str().replace(char::is_whitespace, "");
        let first = nums.iter().find(|m| pp.first.starts_with(&plain(m))).map(|m| (m, &pp.first));
        let last = pp.last.as_ref().and_then(|l| nums.iter().rev().find(|m| m.start() >= first.map_or(0, |(m, _)| m.end()) && l.ends_with(&plain(m))).map(|m| (m, l)));
        for (m, loc) in first.into_iter().chain(last) {
            let label = if kind == "paragraph" { format!("par{loc}") } else { loc.clone() };
            let Some(url) = source_anchor_within(page_url, kind, &label, None).and_then(|a| source_url(page_url, Some(&a))) else { continue };
            links.push(PinpointLink { pinpoint, start: w[..m.start()].encode_utf16().count(), end: w[..m.end()].encode_utf16().count(), text: m.as_str().to_owned(), url });
        }
    }
    links
}
/// Whether an address opens a PDF document.
pub fn is_pdf_address(address: &str) -> bool {
    let is_pdf_path = |p: &str| crate::text::ends_ascii_ci(p, &[".pdf", "/document.do"]);
    let Ok(url) = local_url(address) else {
        return is_pdf_path(address.split(['?', '#']).next().unwrap_or("")) || address.split_once('#').is_some_and(|(_, f)| crate::text::starts_ascii_ci(f, &["page="]));
    };
    let href = url.as_str().to_lowercase();
    is_pdf_path(url.path()) || url.fragment().is_some_and(|f| crate::text::starts_ascii_ci(f, &["page="]))
        || url.query_pairs().any(|(k, v)| k == "rendition" && v.eq_ignore_ascii_case("pdf"))
        || ["laws.yukon.ca/cms/images/legislation/", "justice.gov.nt.ca/en/files/legislation/", "princeedwardisland.ca/sites/default/files/legislation/"].iter().any(|p| href.contains(p))
        || href.split("publications.saskatchewan.ca/api/v1/products/").skip(1).any(|r| r.split_once('/').is_some_and(|(id, tail)| !id.is_empty() && tail.starts_with("formats/")))
}
/// The paragraph or provision `link`'s anchor opens, and for a provision the part of it a pinpoint names.
pub fn passage_locator(link: &str, pinpoints: &[String]) -> Option<(crate::source::FragmentLocator, Option<String>)> {
    let passage = crate::source::fragment_locator(local_url(link).ok()?.fragment().unwrap_or(""))?;
    let part = (passage.kind == "section").then(|| pinpoints.iter().filter_map(|p| crate::source::fragment_locator(p))
        .find(|p| p.kind == "section" && p.label.starts_with(&format!("{}(", passage.label))).map(|p| p.label)).flatten();
    Some((passage, part))
}
#[cfg(any(feature = "canada", feature = "uk"))]
fn chapter_value(ch: &str) -> Option<String> { Some(crate::key::chapter_number(ch)).filter(|v| !v.is_empty()).map(str::to_owned) }

/// Best public URL for a full citation, or `None` when uncertain.
///
/// ```
/// # use common_law_cite_data as _;
/// use common_law_cite::format::Language;
/// let citations = common_law_cite::extract("R v Jordan, 2016 SCC 27", &Default::default());
/// assert_eq!(common_law_cite::url::url(&citations[0], Language::En).as_deref(),
///     Some("https://www.canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html"));
/// ```
pub fn url(citation: &Citation, language: Language) -> Option<String> {
    let named = matches!(citation.format, Some(Format::Neutral | Format::CanLii));
    #[cfg(feature = "canada")]
    if named { if let Some(page) = canlii_case(citation, language) { return Some(page); } }
    let opts = crate::Options::unresolved();
    citation.alias.as_ref().and_then(|t| crate::aliases::canonical(t, &opts))
        .and_then(|c| publisher_page(&c, language, true)).or_else(|| publisher_page(citation, language, !named))
}
#[cfg_attr(not(all(feature = "canada", feature = "uk", feature = "us")), allow(unused_variables, unused_mut))]
fn publisher_page(citation: &Citation, language: Language, decision: bool) -> Option<String> {
    if !is_full_unambig(citation) { return None; }
    let mut found = None;
    #[cfg(feature = "canada")]
    if matches!(citation.authority, crate::model::Authority::Statute | crate::model::Authority::Constitution)
        || matches!(citation.format, Some(Format::StatuteVolume | Format::RegulationSeries)) {
        if let Some(page) = canlii_constitutional_page(citation) { return Some(page); }
    }
    match citation.format {
        Some(Format::Neutral | Format::CanLii) => { #[cfg(feature = "canada")] if decision { found = canlii_case(citation, language); } found.or_else(|| caselaw(citation)) }
        Some(Format::Reporter) => { #[cfg(feature = "us")] { found = courtlistener(citation); } found }
        Some(Format::Database) => eu_ecli(citation),
        Some(Format::StatuteVolume | Format::RegulationSeries) => {
            #[cfg(feature = "canada")] { found = canlii_legislation(citation).or_else(|| justice_laws(citation, language)); }
            #[cfg(feature = "uk")] { found = found.or_else(|| legislation_gov_uk(citation)); }
            #[cfg(feature = "us")] { found = found.or_else(|| us_public_law(citation)).or_else(|| us_statutes_at_large(citation)); }
            found.or_else(|| eu_eli(citation)).or_else(|| nz_legislation(citation)).or_else(|| hk_elegislation(citation)).or_else(|| irish_statute_book(citation))
        }
        Some(Format::Code) => { #[cfg(feature = "us")] { found = us_code(citation); } found }
        Some(Format::Url) => citation.fields.url.clone().filter(|u| u.starts_with("https://") || u.starts_with("http://")),
        None => {
            #[cfg(feature = "uk")] { found = legislation_gov_uk(citation); }
            #[cfg(feature = "us")] { found = found.or_else(|| us_public_law(citation)).or_else(|| us_statutes_at_large(citation)).or_else(|| us_federal_register(citation)); }
            found.or_else(|| eu_eli(citation)).or_else(|| nz_legislation(citation)).or_else(|| irish_statute_book(citation))
        }
        _ => None,
    }
}
fn eu_eli(citation: &Citation) -> Option<String> {
    if !is_full_unambig(citation) { return None; }
    let src = if citation.extent.text.is_empty() { citation.core().text.trim() } else { citation.extent.text.trim() };
    let caps = crate::text::re_static!(
        r"(?i)\b(?:(?:Council|Commission|Delegated|Implementing)\s+){0,2}(Regulation|Directive|Decision)\s*(?:\(\s*(EU|EC|EEC|Euratom)\s*\))?\s*((?:No\.?|Number)\s*)?(\d{1,4})/(\d{1,4})(?:/(EU|EC|EEC|CFSP))?\b"
    ).captures(src)?;
    if caps.get(2).is_none() && caps.get(6).is_none() { return None; }
    let kind = match caps[1].to_ascii_lowercase().as_str() { "regulation" => "reg", "directive" => "dir", "decision" => "dec", _ => return None };
    let (a, b, eu_yr) = (&caps[4], &caps[5], |s: &str| s.len() == 4 && s.parse::<u32>().is_ok_and(|y| (1958..=2099).contains(&y)));
    let (yr, num) = match (eu_yr(a), eu_yr(b)) {
        (true, true) if caps.get(3).is_some() => (b.to_owned(), crate::text::plain_number(a)),
        (true, _) => (a.to_owned(), crate::text::plain_number(b)),
        (false, true) => (b.to_owned(), crate::text::plain_number(a)),
        (false, false) if a.len() == 2 && a.parse::<u32>().is_ok_and(|y| (58..=99).contains(&y)) => (format!("19{a}"), crate::text::plain_number(b)),
        _ => return None,
    };
    (!num.is_empty()).then(|| format!("https://eur-lex.europa.eu/eli/{kind}/{yr}/{num}/oj"))
}
fn nz_legislation(citation: &Citation) -> Option<String> {
    if !is_full_unambig(citation) { return None; }
    let nz_url = |kind: &str, yr: &str, num: &str, min_yr: u32| -> Option<String> {
        let (y, n): (u32, u32) = (yr.parse().ok()?, num.parse().ok()?);
        (y >= min_yr && n > 0).then(|| format!("https://www.legislation.govt.nz/{kind}/public/{y}/{n:04}/latest/whole.html"))
    };
    fn split_slash(s: &str) -> Option<(&str, &str)> {
        s.split_once('/').filter(|&(y, n)| y.len() == 4 && crate::text::is_ascii_digits(y) && (1..=4).contains(&n.len()) && crate::text::is_ascii_digits(n))
    }
    let span = citation.core().text.trim();
    if let Some((y, n)) = ws_after(span, b"li").and_then(split_slash) { return nz_url("regulation", y, n, 2014); }
    if let Some((y, n)) = ws_after(span, b"sl").and_then(split_slash) { return nz_url("regulation", y, n, 2021); }
    if citation.jurisdiction.as_deref() != Some("nz") { return None; }
    if let Some((y, n)) = ws_after(span, b"sr").and_then(split_slash) { return nz_url("regulation", y, n, 1936); }
    let num = span.get(..4).filter(|y| crate::text::is_ascii_digits(y) && span[4..].starts_with(char::is_whitespace))
        .and_then(|_| strip_abbr(span[4..].trim_start(), b"no").map(str::trim_start))
        .filter(|n| (1..=4).contains(&n.len()) && crate::text::is_ascii_digits(n))?;
    nz_url("act", &span[..4], num, 1841)
}
fn eu_ecli(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.format != Some(Format::Database)
        || !citation.fields.reporter.as_deref().is_some_and(|r| r.eq_ignore_ascii_case("ECLI")) { return None; }
    let raw = citation.fields.number.as_deref()?.trim();
    let mut parts = crate::text::strip_prefix_ascii_ci(raw, "ecli:").unwrap_or(raw).split(':');
    let (Some("EU"), Some(c @ ("C" | "T" | "F")), Some(yr), Some(num), None) = (parts.next(), parts.next(), parts.next(), parts.next(), parts.next()) else { return None };
    (yr.len() == 4 && crate::text::is_ascii_digits(yr) && crate::text::is_ascii_digits(num))
        .then(|| format!("https://eur-lex.europa.eu/legal-content/EN/TXT/?uri=ecli:ECLI:EU:{c}:{yr}:{num}"))
}
fn hk_elegislation(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.jurisdiction.as_deref() != Some("hk")
        || !citation.fields.series.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("Cap") || s.eq_ignore_ascii_case("Cap.")) { return None; }
    let ch = citation.fields.chapter.as_deref()?.trim();
    (!ch.is_empty() && ch.bytes().all(|b| b.is_ascii_alphanumeric()) && ch.as_bytes()[0].is_ascii_digit())
        .then(|| format!("https://www.elegislation.gov.hk/hk/cap{}", ch.to_ascii_lowercase()))
}
fn irish_statute_book(citation: &Citation) -> Option<String> {
    if !is_full_unambig(citation) { return None; }
    fn parse_no_of(s: &str, slash: bool) -> Option<(&str, &str)> {
        let after = strip_abbr(s, b"no")?.trim_start();
        let num = leading_digits(after)?;
        let tail = &after[num.len()..];
        let yr = slash.then(|| tail.trim_start().strip_prefix('/')).flatten()
            .or_else(|| ws_after(tail.starts_with(char::is_whitespace).then(|| tail.trim_start())?, b"of"))?;
        (yr.len() == 4 && crate::text::is_ascii_digits(yr)).then_some((num, yr))
    }
    let span = citation.core().text.trim();
    let ((num_s, yr_s), (kind, stage)) = if let Some(r) = ws_after(span, b"si") { (parse_no_of(r, true)?, ("si", "made")) }
    else if citation.jurisdiction.as_deref() == Some("ie") {
        let found = span.char_indices().find_map(|(i, _)| (i == 0 || !span.as_bytes()[i - 1].is_ascii_alphanumeric()).then(|| parse_no_of(&span[i..], false)).flatten())?;
        (found, ("act", "enacted"))
    } else { return None };
    let (num, year) = (crate::text::plain_number(num_s), yr_s.parse::<u32>().ok()?);
    (year >= 1922 && !num.is_empty()).then(|| format!("https://www.irishstatutebook.ie/eli/{year}/{kind}/{num}/{stage}/en/html"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Authority, CourtRef, Span};
    fn mk_cite(authority: Authority, format: Option<Format>, text: &str, jur: Option<&str>) -> Citation {
        let span = Span { start: 0, end: text.len(), text: text.into() };
        Citation { form: Form::Full, format, authority, jurisdiction: jur.map(Into::into),
            extent: span.clone(), cite: Some(span), ..Citation::default() }
    }
    #[test]
    fn added_caselaw_templates_resolve() {
        const NA: &str = "https://caselaw.nationalarchives.gov.uk/";
        const SG: &str = "https://www.elitigation.sg/gd/s/";
        const KE: &str = "https://kenyalaw.org/akn/ke/judgment/";
        const SCOT: &str = "https://www.bailii.org/scot/cases/ScotSAC/";
        for (court_id, year, num, base, tail) in [
            ("ewcc", "2026", "39", NA, "ewcc/2026/39"), ("ewcr", "2026", "7", NA, "ewcr/2026/7"), ("ukiptrib", "2024", "2", NA, "ukiptrib/2024/2"),
            ("sgdc", "2026", "407", SG, "2026_SGDC_407"), ("sgmc", "2023", "2", SG, "2023_SGMC_2"), ("sgfc", "2026", "164", SG, "2026_SGFC_164"),
            ("kesc", "2023", "1", KE, "kesc/2023/1"), ("kemc", "2024", "37", KE, "kemc/2024/37"),
            ("tzhccomd", "2023", "83", "https://tanzlii.org/akn/tz/judgment/", "tzhccomd/2023/83"),
            ("mwsc", "2023", "1", "https://malawilii.org/akn/mw/judgment/", "mwsc/2023/1"), ("ngsc", "2023", "1", "https://nigerialii.org/akn/ng/judgment/", "ngsc/2023/1"),
            ("jmsc", "2008", "69", "https://www.commonlii.org/jm/cases/JMSC/", "2008/69.html"), ("jmca", "2020", "1", "https://www.commonlii.org/jm/cases/JMCA/", "2020/1.html"),
            ("sac-civ", "2023", "2", SCOT, "Civ/2023/2.html"), ("sac-crim", "2023", "1", SCOT, "Crim/2023/1.html"),
            ("ukait", "2009", "1", "https://www.bailii.org/uk/cases/UKIAT/", "2009/00001.html"),
            ("ut-scot", "2023", "2", "https://www.bailii.org/scot/cases/ScotUT/", "2023/2023ut02.html"), ("ut-scot", "2023", "14", "https://www.bailii.org/scot/cases/ScotUT/", "2023/2023ut14.html"),
        ] {
            let mut c = mk_cite(Authority::Case, Some(Format::Neutral), "x", None);
            c.court = Some(CourtRef { id: court_id.into(), text: court_id.to_uppercase() });
            (c.fields.year, c.fields.number) = (Some(year.into()), Some(num.into()));
            assert_eq!(caselaw(&c).as_deref(), Some(format!("{base}{tail}").as_str()), "caselaw mismatch for {court_id}");
        }
    }
    #[test]
    fn eu_eli_handles_prefixed_and_older_forms() {
        const ELI: &str = "https://eur-lex.europa.eu/eli/";
        for (text, tail) in [
            ("Regulation (EU) 2016/679", "reg/2016/679/oj"), ("Council Directive 95/46/EC", "dir/1995/46/oj"),
            ("Commission Regulation (EC) No 1234/2007", "reg/2007/1234/oj"),
            ("Commission Implementing Regulation (EU) 2019/947", "reg/2019/947/oj"),
            ("Commission Delegated Regulation (EU) 2017/565", "reg/2017/565/oj"),
            ("Directive 2002/22/EC", "dir/2002/22/oj"), ("Council Decision 2011/833/EU", "dec/2011/833/oj"),
            ("Regulation (EC) No 44/2001", "reg/2001/44/oj"),
        ] {
            let cites = crate::extract(text, &crate::Options::default());
            assert_eq!(url(&cites[0], Language::En).as_deref(), Some(format!("{ELI}{tail}").as_str()), "{text}");
        }
        assert_eq!(eu_eli(&mk_cite(Authority::Statute, None, "Directive 2020/1", None)), None);
    }
    #[test]
    fn nz_and_uk_legislation_urls_resolve_without_cross_talk() {
        let opts = |j: &str| crate::Options { jurisdiction_priority: vec![j.into()], ..Default::default() };
        let (nz, uk, def) = (opts("nz"), opts("uk"), crate::Options::default());
        let act = crate::extract("Employment Relations Act 2000 (2000 No 24)", &nz);
        assert!(act.iter().any(|c| url(c, Language::En).as_deref() == Some("https://www.legislation.govt.nz/act/public/2000/0024/latest/whole.html")));
        for (text, o, exp) in [
            ("LI 2016/225", &def, Some("https://www.legislation.govt.nz/regulation/public/2016/0225/latest/whole.html")),
            ("SR 2004/427", &nz, Some("https://www.legislation.govt.nz/regulation/public/2004/0427/latest/whole.html")),
            ("S.I. 1998/1504 (N.I. 9)", &uk, Some("https://www.legislation.gov.uk/nisi/1998/1504")),
            ("Justice Act (Northern Ireland) 2011 (c. 24)", &uk, Some("https://www.legislation.gov.uk/nia/2011/24")),
            ("2019 No 193", &uk, Some("https://www.legislation.gov.uk/uksi/2019/193")), ("2000 No 24", &def, None),
        ] { assert_eq!(url(&crate::extract(text, o)[0], Language::En).as_deref(), exp, "{text}"); }
    }
    #[test]
    fn uk_bare_si_and_french_canlii_legislation_urls() {
        let c = mk_cite(Authority::Regulation, None, "2019 No 193", Some("uk"));
        assert_eq!(uk::legislation_gov_uk(&c).as_deref(), Some("https://www.legislation.gov.uk/uksi/2019/193"));
        #[cfg(feature = "canada")] {
            let cites = crate::extract("Code criminel, L.R.C. (1985), ch. C-46", &crate::Options::default());
            assert_eq!(url(&cites[0], Language::Fr).as_deref(),
                Some("https://www.canlii.org/fr/ca/legis/lois/lrc-1985-c-c-46/derniere/lrc-1985-c-c-46.html"));
        }
    }
}
