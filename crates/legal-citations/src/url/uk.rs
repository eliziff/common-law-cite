//! legislation.gov.uk: the United Kingdom's legislation publisher (its case law is the registry's [`super::caselaw`]).

use super::*;
use crate::model::Authority;
use crate::text::four_digit_year;
use legal_text::fold;

/// legislation.gov.uk URL for UK/devolved Acts (`ukpga`, `asp`, `asc`, `anaw`, `nia`)
/// and statutory instruments/rules (`uksi`, `ssi`, `nisr`, `nisi`).
pub fn legislation_gov_uk(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full
        || !matches!(citation.authority, Authority::Statute | Authority::Constitution | Authority::Regulation)
    { return None; }
    let span = citation.span.text.trim();
    let has_ni_paren = citation.parentheticals.iter()
        .any(|p| crate::text::re_static!(r"(?i)^N\.?I\.?(?:\s*\d+)?$").is_match(p.content.trim()));
    let uk_url = |kind: &str, year_s: &str, num_s: &str, min_year: u32| -> Option<String> {
        let (year, num) = (year_s.parse::<u32>().ok()?, crate::text::plain_number(num_s));
        (year >= min_year && !num.is_empty()).then(|| format!("https://www.legislation.gov.uk/{kind}/{year}/{num}"))
    };
    let rules = [
        (true, crate::text::re_static!(r"(?i)^S\.?I\.?\s+(\d{4})/(\d+)\s*\(N\.?I\.?\s*\d+\)$"), "nisi", 1972),
        (true, crate::text::re_static!(r"(?i)^S\.?R\.?(?:\s*\(N\.?I\.?\))?\s+(\d{4})/(\d+)$"), "nisr", 1974),
        (true, crate::text::re_static!(r"(?i)^(\d{4})\s+c\.?\s*(\d+)\s*\(N\.?I\.?\)$"), "nia", 2000),
        (has_ni_paren, crate::text::re_static!(r"(?i)^(\d{4})\s+c\.?\s*(\d+)$"), "nia", 2000)];
    if let Some(url) = rules.into_iter().filter_map(|(on, re, kind, min_y)| {
        let cap = on.then(|| re.captures(span)).flatten()?;
        uk_url(kind, &cap[1], &cap[2], min_y)
    }).next() { return Some(url); }
    if let Some(cap) = crate::text::re_static!(r"(?i)^(SI|SSI)\s+(\d{4})/(\d+)$").captures(span) {
        let path = if cap[1].eq_ignore_ascii_case("ssi") { "ssi" } else if has_ni_paren { "nisi" } else { "uksi" };
        if let Some(url) = uk_url(path, &cap[2], &cap[3], 1948) { return Some(url); }
    }
    if let Some(cap) = crate::text::re_static!(r"(?i)^(\d{4})\s+(asp|asc|anaw|nia)\s+(\d+)$").captures(span) {
        if let Some(url) = uk_url(&cap[2].to_ascii_lowercase(), &cap[1], &cap[3], 1999) { return Some(url); }
    }
    if citation.jurisdiction.as_deref()? != "uk" { return None; }
    let fields = &citation.fields;
    let chapter = chapter_value(fields.chapter.as_deref()?)?;
    if !chapter.bytes().all(|b| b.is_ascii_digit()) { return None; }
    if let Some(regnal) = fields.regnal.as_deref() {
        static REGNAL: LazyLock<Regex> = LazyLock::new(|| crate::prefilter::linear("url.uk-regnal"));
        let c = REGNAL.captures(regnal.trim())?;
        let monarch = match fold(&c["monarch"]).as_str() {
            "vict" => "Vict", "edwvii" | "edw7" => "Edw7", "edwviii" | "edw8" => "Edw8",
            "geov" | "geo5" => "Geo5", "geovi" | "geo6" => "Geo6", "elizii" | "eliz2" => "Eliz2",
            _ => return None,
        };
        let years = c.name("second").map_or_else(|| c["first"].to_owned(), |s| format!("{}-{}", &c["first"], s.as_str()));
        return Some(format!("https://www.legislation.gov.uk/ukpga/{monarch}/{years}/{chapter}"));
    }
    uk_url("ukpga", &four_digit_year(fields.year.as_deref()?)?, &chapter, 1963)
}
