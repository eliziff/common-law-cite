//! US public sources: CourtListener, Cornell LII, eCFR, Congress.gov, GovInfo.
use super::*;
use crate::key;
fn is_us_full(c: &Citation) -> bool { c.form == Form::Full && !c.is_ambiguous() && c.jurisdiction.as_deref().is_none_or(|j| crate::text::jurisdiction_within(j, "us")) }
/// CourtListener citation lookup (`410 U.S. 113` -> `/c/U.S./410/113/`).
pub fn courtlistener(c: &Citation) -> Option<String> {
    if c.form != Form::Full || c.format != Some(Format::Reporter) || c.is_ambiguous() { return None; }
    let (vol, page) = (c.fields.volume.as_deref()?.trim(), c.fields.page.as_deref()?.trim());
    if !crate::text::is_ascii_digits(vol) || !crate::text::is_ascii_digits(page) { return None; }
    let (rep, canonical) = key::selected_reporter(c, registry::registry())?;
    if rep.source() != "reporters-db" && !rep.jurisdiction().is_some_and(|j| crate::text::jurisdiction_within(j, "us")) { return None; }
    Some(format!("https://www.courtlistener.com/c/{}/{vol}/{page}/", percent_encode(canonical, b"-_.~'&")))
}
/// Cornell LII (`U.S.C.`) or eCFR (`C.F.R.`) URL for a US federal code citation.
pub fn us_code(c: &Citation) -> Option<String> {
    if c.form != Form::Full || c.format != Some(Format::Code) || c.is_ambiguous() { return None; }
    let title: u16 = c.fields.volume.as_deref()?.trim().parse().ok()?;
    let series: String = c.fields.series.as_deref()?.bytes().filter(u8::is_ascii_alphabetic).map(|b| b.to_ascii_lowercase() as char).collect();
    let sec = c.fields.section.as_deref()?.trim().split(['(', ' ', ',', ';', '\n', '\r']).next()?.trim_end_matches('.');
    if !crate::text::starts_digit(sec) || !sec.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')) { return None; }
    match series.as_str() {
        "usc" | "usca" | "uscs" if (1..=54).contains(&title) => Some(format!("https://www.law.cornell.edu/uscode/text/{title}/{sec}")),
        "cfr" if (1..=50).contains(&title) => Some(format!("https://www.ecfr.gov/current/title-{title}/section-{sec}")),
        _ => None,
    }
}
/// Congress.gov Public Law PDF URL (104th Congress / 1995+).
pub(crate) fn us_public_law(c: &Citation) -> Option<String> {
    if !is_us_full(c) { return None; }
    let s = c.core().text.trim();
    for (i, _) in s.match_indices(['p', 'P']) {
        if i > 0 && s.as_bytes()[i - 1].is_ascii_alphanumeric() { continue; }
        let rest = &s[i..];
        let after = ws_after(rest, b"public").and_then(|r| crate::text::strip_prefix_ascii_ci(r, "law"))
            .or_else(|| strip_abbr(rest, b"pub").and_then(|r| strip_abbr(r.trim_start(), b"l")))
            .or_else(|| strip_abbr(rest, b"pl"));
        let Some(after) = after.map(str::trim_start) else { continue };
        let after = strip_abbr(after, b"no").map_or(after, str::trim_start);
        let Some(cs) = leading_digits(after).filter(|d| (2..=3).contains(&d.len())) else { continue };
        let Some(ad) = after[cs.len()..].trim_start().strip_prefix(['-', '\u{2013}']).map(str::trim_start) else { continue };
        let Some(ls) = leading_digits(ad).filter(|d| (1..=4).contains(&d.len())) else { continue };
        if ad.as_bytes().get(ls.len()).is_some_and(u8::is_ascii_alphanumeric) { continue; }
        let (cong, law): (u16, u16) = (cs.parse().ok()?, ls.parse().ok()?);
        return (cong >= 104 && law > 0).then(|| format!("https://www.congress.gov/{cong}/plaws/publ{law}/PLAW-{cong}publ{law}.pdf"));
    }
    None
}
/// GovInfo URL for U.S. Statutes at Large (Vol. 65+).
pub(crate) fn us_statutes_at_large(c: &Citation) -> Option<String> {
    if !is_us_full(c) { return None; }
    let (vol, page) = if c.fields.series.as_deref().is_some_and(|s| matches!(s.trim().trim_end_matches('.'), "Stat" | "stat" | "STAT")) {
        (c.fields.volume.as_deref()?.trim(), c.fields.page.as_deref()?.trim())
    } else {
        let (mut ws, mut prev, mut hit) = (c.core().text.split_whitespace(), "", None);
        while let Some(w) = ws.next() {
            if matches!(w, "Stat" | "Stat.") && (2..=3).contains(&prev.len()) && crate::text::is_ascii_digits(prev) {
                let p = ws.next().map(|n| n.trim_end_matches(|ch: char| !ch.is_ascii_alphanumeric())).unwrap_or("");
                if (1..=5).contains(&p.len()) && crate::text::is_ascii_digits(p) { hit = Some((prev, p)); break; }
            }
            prev = w.trim_start_matches(|ch: char| !ch.is_ascii_alphanumeric());
        }
        hit?
    };
    year_num_url("https://www.govinfo.gov/link/statute", vol, page, 65)
}
/// GovInfo URL for the Federal Register (Vol. 59+).
pub(crate) fn us_federal_register(c: &Citation) -> Option<String> {
    if !is_us_full(c) { return None; }
    let s = c.core().text.trim();
    let vol = leading_digits(s).filter(|d| (2..=3).contains(&d.len()) && s[d.len()..].starts_with(char::is_whitespace))?;
    let rest = s[vol.len()..].trim_start();
    let after = strip_abbr(rest, b"fed").and_then(|r| strip_abbr(r.trim_start(), b"reg")).or_else(|| strip_abbr(rest, b"fr"))?;
    let page = after.starts_with(char::is_whitespace).then(|| after.trim_start())?;
    ((1..=6).contains(&page.len())).then(|| year_num_url("https://www.govinfo.gov/link/fr", vol, page, 59)).flatten()
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Authority, Span};
    #[test]
    fn us_public_law_statutes_and_federal_register_urls() {
        let mk = |t: &str, j: Option<&str>| Citation { form: Form::Full, authority: Authority::Statute,
            extent: Span { start: 0, end: t.len(), text: t.into() }, cite: Some(Span { start: 0, end: t.len(), text: t.into() }),
            jurisdiction: j.map(Into::into), ..Citation::default() };
    let (pl, sal, fr) = (us_public_law as fn(&Citation) -> Option<String>, us_statutes_at_large as fn(&Citation) -> Option<String>, us_federal_register as fn(&Citation) -> Option<String>);
    for (f, t, j, exp) in [
        (pl, "Pub. L. No. 117-328", Some("us"), Some("https://www.congress.gov/117/plaws/publ328/PLAW-117publ328.pdf")), (pl, "Public Law 118-5", None, Some("https://www.congress.gov/118/plaws/publ5/PLAW-118publ5.pdf")),
        (pl, "Pub. L. 92-500", Some("us"), None), (pl, "Pub. L. 117-328", Some("ca"), None),
        (sal, "86 Stat. 3", Some("us"), Some("https://www.govinfo.gov/link/statute/86/3")), (sal, "Pub. L. 92-500, 86 Stat. 816", Some("us"), Some("https://www.govinfo.gov/link/statute/86/816")),
        (sal, "50 Stat. 12", Some("us"), None), (sal, "86 Stat. 3", Some("ca"), None),
        (fr, "86 Fed. Reg. 7619", None, Some("https://www.govinfo.gov/link/fr/86/7619")), (fr, "58 Fed. Reg. 100", Some("us"), None), (fr, "86 Fed. Reg. 7619", Some("uk"), None),
    ] { assert_eq!(f(&mk(t, j)).as_deref(), exp, "{t}"); }
} }
