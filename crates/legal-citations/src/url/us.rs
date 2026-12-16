//! United States public sources: CourtListener (cases), Cornell LII (U.S.C.), and eCFR (C.F.R.).

use super::*;
use crate::key;

/// CourtListener's citation lookup for a US reporter citation:
/// `410 U.S. 113` → `https://www.courtlistener.com/c/U.S./410/113/`.
pub fn courtlistener(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.format != Some(Format::Reporter) || citation.is_ambiguous() {
        return None;
    }
    let fields = &citation.fields;
    let volume = fields.volume.as_deref()?.trim();
    let page = fields.page.as_deref()?.trim();
    let numeric = |value: &str| !value.is_empty() && value.chars().all(|character| character.is_ascii_digit());
    if !numeric(volume) || !numeric(page) {
        return None;
    }
    let (reporter, canonical) = key::selected_reporter(citation, registry::registry())?;
    let american = reporter.source() == "reporters-db"
        || reporter
            .jurisdiction()
            .is_some_and(|jurisdiction| jurisdiction == "us" || jurisdiction.starts_with("us-"));
    if !american {
        return None;
    }
    let reporter = canonical
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-_.~'&".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect::<String>();
    Some(format!("https://www.courtlistener.com/c/{reporter}/{volume}/{page}/"))
}

/// Deterministic public URL for a US federal code citation:
/// `42 U.S.C. § 1983(a)` → `https://www.law.cornell.edu/uscode/text/42/1983`,
/// `29 C.F.R. § 1910.1200` → `https://www.ecfr.gov/current/title-29/section-1910.1200`.
pub fn us_code(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.format != Some(Format::Code) || citation.is_ambiguous() {
        return None;
    }
    let fields = &citation.fields;
    let title: u16 = fields.volume.as_deref()?.trim().parse().ok()?;
    let series: String = fields
        .series
        .as_deref()?
        .bytes()
        .filter(u8::is_ascii_alphabetic)
        .map(|b| b.to_ascii_lowercase() as char)
        .collect();
    let raw_section = fields.section.as_deref()?.trim();
    let section = raw_section
        .split(['(', ' ', ',', ';'])
        .next()?
        .trim_end_matches('.');
    if section.is_empty()
        || !section.as_bytes()[0].is_ascii_digit()
        || !section
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
    {
        return None;
    }
    match series.as_str() {
        "usc" | "usca" | "uscs" if (1..=54).contains(&title) => {
            Some(format!("https://www.law.cornell.edu/uscode/text/{title}/{section}"))
        }
        "cfr" if (1..=50).contains(&title) => {
            Some(format!("https://www.ecfr.gov/current/title-{title}/section-{section}"))
        }
        _ => None,
    }
}
