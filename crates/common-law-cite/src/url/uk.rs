//! legislation.gov.uk: UK legislation publisher (case law uses [`super::caselaw`]).
use super::*;
use crate::model::Authority;
use crate::text::four_digit_year_str;
use legal_text::fold;

fn is_ni_tag(s: &str) -> bool { strip_abbr(s, b"ni").is_some_and(|t| { let t = t.trim_start(); t.is_empty() || crate::text::is_ascii_digits(t) }) }
fn in_parens(t: &str) -> Option<&str> { t.strip_prefix('(').and_then(|r| r.strip_suffix(')')).map(str::trim) }
fn split_yr_num(s: &str) -> Option<(&str, &str, &str)> {
    if s.len() < 6 || !crate::text::is_ascii_digits(&s[..4]) { return None; }
    let after = s[4..].strip_prefix('/').or_else(|| s[4..].starts_with(char::is_whitespace).then(|| ws_after(s[4..].trim_start(), b"no"))?)?;
    let n = leading_digits(after)?;
    Some((&s[..4], n, after[n.len()..].trim()))
}
fn paren_ch(s: &str) -> Option<&str> {
    let n = strip_abbr(in_parens(s)?, b"c")?.trim();
    (!n.is_empty() && crate::text::is_ascii_digits(n)).then_some(n)
}
fn uk_url(kind: &str, yr: &str, num: &str, min: u32) -> Option<String> { year_num_url(&format!("https://www.legislation.gov.uk/{kind}"), yr, num, min) }

/// legislation.gov.uk URL for UK/devolved Acts and statutory instruments/rules.
pub fn legislation_gov_uk(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || !matches!(citation.authority, Authority::Statute | Authority::Constitution | Authority::Regulation) { return None; }
    let span = in_parens(citation.core().text.trim()).unwrap_or_else(|| citation.core().text.trim());
    let ni_paren = citation.parentheticals.iter().any(|p| is_ni_tag(p.content.trim()));
    let ni = ni_paren || citation.name.as_ref().is_some_and(|s| s.text.contains("(Northern Ireland)"));
    if let Some((y, n, "")) = ws_after(span, b"ssi").and_then(split_yr_num) { return uk_url("ssi", y, n, 1948); }
    if let Some((y, n, tail)) = ws_after(span, b"si").and_then(split_yr_num) {
        if in_parens(tail).is_some_and(|i| is_ni_tag(i) && i.bytes().any(|b| b.is_ascii_digit())) { return uk_url("nisi", y, n, 1972); }
        if tail.is_empty() { return uk_url(if ni_paren { "nisi" } else { "uksi" }, y, n, 1948); }
    } else if let Some(after_sr) = strip_abbr(span, b"sr") {
        let rest = after_sr.trim_start().strip_prefix('(').map_or_else(
            || (after_sr.starts_with(char::is_whitespace) && citation.jurisdiction.as_deref() != Some("nz")).then(|| after_sr.trim_start()),
            |p| p.split_once(')').filter(|(i, r)| is_ni_tag(i.trim()) && !i.bytes().any(|b| b.is_ascii_digit()) && r.starts_with(char::is_whitespace)).map(|(_, r)| r.trim_start()));
        if let Some((y, n, "")) = rest.and_then(split_yr_num) { return uk_url("nisr", y, n, 1974); }
    } else if span.len() >= 6 && crate::text::is_ascii_digits(&span[..4]) && span[4..].starts_with(char::is_whitespace) {
        let (yr, rest) = (&span[..4], span[4..].trim_start());
        if let Some(after_c) = strip_abbr(rest, b"c").map(str::trim_start) {
            if let Some(num) = leading_digits(after_c) {
                let tail = after_c[num.len()..].trim();
                if in_parens(tail).is_some_and(|i| is_ni_tag(i) && !i.bytes().any(|b| b.is_ascii_digit())) || (tail.is_empty() && ni) {
                    return uk_url("nia", yr, num, 2000);
                }
            }
        } else if let Some(num) = paren_ch(rest) { return uk_url(if ni { "nia" } else { "ukpga" }, yr, num, if ni { 2000 } else { 1963 }); }
        else if matches!(citation.jurisdiction.as_deref(), Some("uk" | "uk-sc" | "uk-ni")) {
            if let Some(after_no) = strip_abbr(rest, b"no").map(str::trim_start) {
                if let Some(num) = leading_digits(after_no) {
                    let tail = after_no[num.len()..].trim();
                    if tail.is_empty() || paren_ch(tail).is_some() { return uk_url("uksi", yr, num, 1948); }
                }
            }
        }
        let mut ws = rest.split_whitespace();
        if let (Some(k), Some(n), None) = (ws.next(), ws.next(), ws.next()) {
            if crate::text::matches_ascii_ci(k, &["asp", "asc", "anaw", "nia"]) && crate::text::is_ascii_digits(n) { return uk_url(&k.to_ascii_lowercase(), yr, n, 1999); }
        }
    }
    let ch = chapter_value(citation.fields.chapter.as_deref()?).filter(|c| crate::text::is_ascii_digits(c))?;
    if let Some(regnal) = citation.fields.regnal.as_deref() {
        static REGNAL: LazyLock<Regex> = LazyLock::new(|| crate::text::linear("url.uk-regnal"));
        let c = REGNAL.captures(regnal.trim())?;
        let m = match fold(&c["monarch"]).as_str() { "vict" => "Vict", "edwvii" | "edw7" => "Edw7",
            "edwviii" | "edw8" => "Edw8", "geov" | "geo5" => "Geo5", "geovi" | "geo6" => "Geo6", "elizii" | "eliz2" => "Eliz2", _ => return None };
        let yrs = c.name("second").map_or_else(|| c["first"].to_owned(), |s| format!("{}-{}", &c["first"], s.as_str()));
        return Some(format!("https://www.legislation.gov.uk/ukpga/{m}/{yrs}/{ch}"));
    }
    let mut ybuf = [0u8; 4];
    (citation.jurisdiction.as_deref() == Some("uk")).then_some(())?;
    uk_url("ukpga", four_digit_year_str(citation.fields.year.as_deref()?, &mut ybuf)?, &ch, 1963)
}
