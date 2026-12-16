//! legislation.gov.uk: the United Kingdom's legislation publisher (its case law is the registry's [`super::caselaw`]).

use super::*;
use crate::model::Authority;
use crate::text::four_digit_year;
use legal_text::fold;

/// legislation.gov.uk for UK & devolved legislation:
/// - UK public general Acts: `/ukpga/1998/42` (1963+) or `/ukpga/Vict/30-31/3`
/// - UK, Scottish & NI Statutory Instruments/Rules: `SI 2020/1` → `/uksi/2020/1`, `SSI 2020/1` → `/ssi/2020/1`,
///   `SR 2020/1` / `S.R. 2020/1` → `/nisr/2020/1`, `SI 1996/1919 (N.I. 16)` → `/nisi/1996/1919`
/// - Devolved Acts: `2020 asp 1` → `/asp/2020/1`, `2020 asc 1` → `/asc/2020/1`, `2016 anaw 1` → `/anaw/2016/1`,
///   `2022 c. 1 (N.I.)` / `2022 nia 1` → `/nia/2022/1`
pub fn legislation_gov_uk(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full
        || !matches!(
            citation.authority,
            Authority::Statute | Authority::Constitution | Authority::Regulation
        )
    {
        return None;
    }
    let span = citation.span.text.trim();
    let has_ni_paren = citation
        .parentheticals
        .iter()
        .any(|p| crate::text::re_static!(r"(?i)^N\.?I\.?(?:\s*\d+)?$").is_match(p.content.trim()));
    if let Some(cap) = crate::text::re_static!(r"(?i)^S\.?I\.?\s+(\d{4})/(\d+)\s*\(N\.?I\.?\s*\d+\)$").captures(span) {
        let year: u32 = cap[1].parse().ok()?;
        let num = crate::text::plain_number(&cap[2]);
        if year >= 1972 && !num.is_empty() {
            return Some(format!("https://www.legislation.gov.uk/nisi/{year}/{num}"));
        }
    }
    if let Some(cap) = crate::text::re_static!(r"(?i)^S\.?R\.?(?:\s*\(N\.?I\.?\))?\s+(\d{4})/(\d+)$").captures(span) {
        let year: u32 = cap[1].parse().ok()?;
        let num = crate::text::plain_number(&cap[2]);
        if year >= 1974 && !num.is_empty() {
            return Some(format!("https://www.legislation.gov.uk/nisr/{year}/{num}"));
        }
    }
    if let Some(cap) = crate::text::re_static!(r"(?i)^(SI|SSI)\s+(\d{4})/(\d+)$").captures(span) {
        let path = if cap[1].eq_ignore_ascii_case("ssi") {
            "ssi"
        } else if has_ni_paren {
            "nisi"
        } else {
            "uksi"
        };
        let year: u32 = cap[2].parse().ok()?;
        let num = crate::text::plain_number(&cap[3]);
        if year >= 1948 && !num.is_empty() {
            return Some(format!("https://www.legislation.gov.uk/{path}/{year}/{num}"));
        }
    }
    if let Some(cap) = crate::text::re_static!(r"(?i)^(\d{4})\s+(asp|asc|anaw|nia)\s+(\d+)$").captures(span) {
        let year: u32 = cap[1].parse().ok()?;
        let kind = cap[2].to_ascii_lowercase();
        let num = crate::text::plain_number(&cap[3]);
        if year >= 1999 && !num.is_empty() {
            return Some(format!("https://www.legislation.gov.uk/{kind}/{year}/{num}"));
        }
    }
    if let Some(cap) = crate::text::re_static!(r"(?i)^(\d{4})\s+c\.?\s*(\d+)\s*\(N\.?I\.?\)$").captures(span) {
        let year: u32 = cap[1].parse().ok()?;
        let num = crate::text::plain_number(&cap[2]);
        if year >= 2000 && !num.is_empty() {
            return Some(format!("https://www.legislation.gov.uk/nia/{year}/{num}"));
        }
    }
    if has_ni_paren {
        if let Some(cap) = crate::text::re_static!(r"(?i)^(\d{4})\s+c\.?\s*(\d+)$").captures(span) {
            let year: u32 = cap[1].parse().ok()?;
            let num = crate::text::plain_number(&cap[2]);
            if year >= 2000 && !num.is_empty() {
                return Some(format!("https://www.legislation.gov.uk/nia/{year}/{num}"));
            }
        }
    }
    let jurisdiction = citation.jurisdiction.as_deref()?;
    if jurisdiction != "uk" {
        return None;
    }
    let fields = &citation.fields;
    let chapter = chapter_value(fields.chapter.as_deref()?)?;
    if !chapter.chars().all(|character| character.is_ascii_digit()) {
        return None;
    }
    if let Some(regnal) = fields.regnal.as_deref() {
        static REGNAL: LazyLock<Regex> = LazyLock::new(|| crate::prefilter::linear("url.uk-regnal"));
        let captures = REGNAL.captures(regnal.trim())?;
        let monarch = fold(&captures["monarch"]);
        let monarch = match monarch.as_str() {
            "vict" => "Vict",
            "edwvii" | "edw7" => "Edw7",
            "edwviii" | "edw8" => "Edw8",
            "geov" | "geo5" => "Geo5",
            "geovi" | "geo6" => "Geo6",
            "elizii" | "eliz2" => "Eliz2",
            _ => return None,
        };
        let years = match captures.name("second") {
            Some(second) => format!("{}-{}", &captures["first"], second.as_str()),
            None => captures["first"].to_owned(),
        };
        return Some(format!("https://www.legislation.gov.uk/ukpga/{monarch}/{years}/{chapter}"));
    }
    let year = four_digit_year(fields.year.as_deref()?)?;
    if year.parse::<u32>().ok()? < 1963 {
        return None;
    }
    Some(format!("https://www.legislation.gov.uk/ukpga/{year}/{chapter}"))
}
