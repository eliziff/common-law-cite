//! United States public sources: CourtListener (cases), Cornell LII (U.S.C.), and eCFR (C.F.R.).

use super::*;
use crate::key;

/// CourtListener's citation lookup for a US reporter citation:
/// `410 U.S. 113` → `https://www.courtlistener.com/c/U.S./410/113/`.
pub fn courtlistener(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.format != Some(Format::Reporter) || citation.is_ambiguous() { return None; }
    let (volume, page) = (citation.fields.volume.as_deref()?.trim(), citation.fields.page.as_deref()?.trim());
    let numeric = |v: &str| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit());
    if !numeric(volume) || !numeric(page) { return None; }
    let (reporter, canonical) = key::selected_reporter(citation, registry::registry())?;
    let american = reporter.source() == "reporters-db"
        || reporter.jurisdiction().is_some_and(|j| j == "us" || j.starts_with("us-"));
    if !american { return None; }
    let reporter = super::percent_encode(canonical, b"-_.~'&");
    Some(format!("https://www.courtlistener.com/c/{reporter}/{volume}/{page}/"))
}

/// Cornell LII (`U.S.C.`) or eCFR (`C.F.R.`) URL for a US federal code citation.
pub fn us_code(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.format != Some(Format::Code) || citation.is_ambiguous() { return None; }
    let title: u16 = citation.fields.volume.as_deref()?.trim().parse().ok()?;
    let series: String = citation.fields.series.as_deref()?.bytes()
        .filter(u8::is_ascii_alphabetic).map(|b| b.to_ascii_lowercase() as char).collect();
    let section = citation.fields.section.as_deref()?.trim()
        .split(['(', ' ', ',', ';']).next()?.trim_end_matches('.');
    if !section.as_bytes().first().is_some_and(u8::is_ascii_digit)
        || !section.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
    { return None; }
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

/// Congress.gov Public Law PDF URL (104th Congress / 1995 and later).
pub fn us_public_law(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.is_ambiguous()
        || citation.jurisdiction.as_deref().is_some_and(|j| j != "us" && !j.starts_with("us-"))
    { return None; }
    let caps = crate::text::re_static!(
        r"(?i)\b(?:Pub\.?\s*L\.?|Public\s+Law|P\.?L\.?)\s*(?:No\.?\s*)?(\d{2,3})\s*[-\u{2013}]\s*(\d{1,4})\b"
    ).captures(citation.span.text.trim())?;
    let (congress, law): (u16, u16) = (caps[1].parse().ok()?, caps[2].parse().ok()?);
    (congress >= 104 && law > 0)
        .then(|| format!("https://www.congress.gov/{congress}/plaws/publ{law}/PLAW-{congress}publ{law}.pdf"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Authority, Span};

    #[test]
    fn us_public_law_builds_verified_urls() {
        for (core, jur, expected) in [
            ("Pub. L. No. 117-328", Some("us"), Some("https://www.congress.gov/117/plaws/publ328/PLAW-117publ328.pdf")),
            ("Public Law 118-5", None, Some("https://www.congress.gov/118/plaws/publ5/PLAW-118publ5.pdf")),
            // Pre-104th Congress or non-US must abstain.
            ("Pub. L. 92-500", Some("us"), None),
            ("Pub. L. 117-328", Some("ca"), None),
        ] {
            let span = Span { start: 0, end: core.len(), text: core.to_owned() };
            let c = Citation {
                form: Form::Full, authority: Authority::Statute, span: span.clone(), full_span: span,
                jurisdiction: jur.map(str::to_owned), ..Citation::default()
            };
            assert_eq!(us_public_law(&c).as_deref(), expected, "{core}");
        }
    }
}
