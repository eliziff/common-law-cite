use super::{
    full_match, matches, SourceFields, AUTHORS, EMBEDDED, ESSAY, IBID, ONLINE_ADDRESS, PAGE,
    PARAGRAPH, PIN_NUMBER, PIN_SEPARATOR, PROVISION_VALUE, PURE_REFERENCE, SECTION, SIGNAL, URL,
};
use crate::text;
use std::borrow::Cow;

fn strip_signals(s: &str) -> Cow<'_, str> {
    let t = s.trim();
    let n = t.bytes().take_while(u8::is_ascii_alphabetic).count();
    if n == 0 || !text::matches_ascii_ci(&t[..n], text::word_list("signal_lead")) || SIGNAL.find(t).is_none() { return Cow::Borrowed(t); }
    let mut val = t.to_owned();
    for _ in 0..3 { let next = SIGNAL.replace_all(&val, ""); if next == val { break; } val = next.trim().to_owned(); }
    Cow::Owned(val)
}

fn short_form(text: &str, kind: &str) -> String {
    if let Some(v) = text.as_bytes().contains(&b'[').then(|| text::explicit_short_form_label(text)).flatten()
        .or_else(|| text.as_bytes().contains(&b')').then(|| text::defined_short_form_suffix(text)).flatten())
        .filter(|v| !v.chars().all(char::is_numeric) && !text::is_date_bracket(v) && !text::is_editorial(v))
    { return v.into(); }
    if super::is_reference(text) {
        return if matches(&IBID, text) { "Ibid".into() }
            else { text[..super::supra_position(text).unwrap_or(text.len())].trim_matches([' ', ',', ';', ':', '.']).into() };
    }
    if matches!(kind, "journal" | "book" | "essay_collection" | "report") {
        let (prefix, from_colon) = text.find(['"', '“']).map_or_else(
            || (text.split(',').next().unwrap_or(text).trim(), false),
            |pos| { let p = text[..pos].trim_matches([' ', ',']); p.rsplit_once(':').map_or((p, false), |(_, t)| (t.trim(), true)) },
        );
        let prefix = if from_colon { strip_signals(prefix) } else { Cow::Borrowed(prefix) };
        return AUTHORS.split(&prefix).filter_map(super::surname).collect::<Vec<_>>().join(" and ");
    }
    String::new()
}

fn pin_values(value: &str, expand: bool) -> Vec<String> {
    let mut out = Vec::new();
    for item in PIN_SEPARATOR.split(value) {
        let nums: Vec<_> = PIN_NUMBER.find_iter(item).map(|m| m.as_str()).collect();
        let Some(&first) = nums.first() else { continue };
        out.push(first.to_owned());
        if expand && nums.len() > 1 && !first.contains('.') && !nums[1].contains('.') {
            if let (Ok(start), Ok(mut end)) = (first.parse::<u128>(), nums[1].parse::<u128>()) {
                if nums[1].len() < first.len() {
                    if let Some(mag) = 10u128.checked_pow(nums[1].len() as u32) {
                        end = end.saturating_add(start - (start % mag));
                        if end < start { end = end.saturating_add(mag); }
                    }
                }
                if end > start && end - start <= 100 { out.extend(((start + 1)..=end).map(|n| n.to_string())); }
            }
        }
    }
    out
}

fn pinpoints(text: &str, kind: &str, citations: &[&crate::Citation]) -> (Vec<String>, Vec<String>) {
    if !text.bytes().any(|b| b.is_ascii_digit()) { return (Vec::new(), Vec::new()); }
    let (case, law, open) = (matches!(kind, "case" | "unreported"), matches!(kind, "statute" | "regulation" | "legislation"), matches!(kind, "" | "other"));
    if let Some(f) = PARAGRAPH.captures(text).filter(|_| case || open) {
        return (pin_values(&f["values"], false).into_iter().map(|v| format!("par{v}")).collect(), Vec::new());
    }
    if law || open {
        let reps: Vec<_> = citations.iter().filter(|c| c.authority == crate::Authority::Case).flat_map(|c| {
            let core = spaced(&c.core().text);
            text.match_indices(core.as_ref()).map(|(s, _)| s..s + core.len()).collect::<Vec<_>>()
        }).collect();
        if let Some(p) = SECTION.captures_iter(text).find(|f| !reps.iter().any(|sp| sp.contains(&f.get(0).unwrap().start()))) {
            return (PIN_SEPARATOR.split(&p["values"]).filter_map(|item| {
                Some(format!("sec{}", PROVISION_VALUE.find(item)?.as_str().chars().filter(|c| !c.is_whitespace()).collect::<String>().replace('–', "-")))
            }).collect(), Vec::new());
        }
    }
    if let Some(f) = PAGE.captures(text).filter(|_| !law) {
        return (Vec::new(), pin_values(&f["values"], true).into_iter().filter(|v| text::is_ascii_digits(v)).map(|v| text::plain_number(&v).to_owned()).collect());
    }
    (Vec::new(), Vec::new())
}

fn kind(s: &str, anchors: &[String]) -> &'static str {
    if anchors.is_empty() || ((text::contains_ascii_ci(s, b"ibid") || text::contains_ascii_ci(s, b"supra")) && full_match(&PURE_REFERENCE, s)) { return "other"; }
    let has = |k: &str| anchors.iter().any(|a| a == k);
    if has("book") { return if (s.contains('"') || s.contains('\u{201c}')) && s.contains("in") && matches(&ESSAY, s) { "essay_collection" } else { "book" }; }
    if has("journal") && s.contains(['"', '“']) { "journal" }
    else if has("statute") { "statute" }
    else if has("neutral") || has("reporter") { "case" }
    else if has("journal") { "journal" } else { "other" }
}

pub(crate) fn kind_authority(kind: &str) -> Option<crate::Authority> {
    use crate::Authority as A;
    match kind { "case" => Some(A::Case), "statute" => Some(A::Statute), "journal" => Some(A::Journal), "book" | "essay_collection" => Some(A::Book), _ => None }
}

fn bare_citation(text: &str, kind: &str, citations: &[&crate::Citation]) -> String {
    let stripped = text::strip_short_form(text);
    let value = stripped.trim().trim_end_matches(['.', ',', ';', ':']).trim();
    if super::is_reference(value) { return value.into(); }
    let start = citations.iter().filter(|c| c.form == crate::Form::Full && match kind {
        "case" => c.authority == crate::Authority::Case,
        "statute" => matches!(c.authority, crate::Authority::Statute | crate::Authority::Regulation | crate::Authority::Constitution),
        "journal" => c.authority == crate::Authority::Journal && c.fields.volume.is_some(),
        _ => false,
    }).filter_map(|c| value.find(spaced(&c.core().text).as_ref())).min();
    value[start.unwrap_or(0)..].into()
}

fn embedded_source(s: &str, citations: &[&crate::Citation]) -> bool {
    EMBEDDED.find_iter(s).any(|sig| s[..sig.start()].chars().count() >= 3 && {
        let tail = &s[sig.end()..text::window_end(s, sig.end(), 320)];
        super::is_reference(tail) || citations.iter().any(|c| c.form == crate::Form::Full
            && c.authority != crate::Authority::Webpage && tail.contains(spaced(&c.core().text).as_ref()))
    })
}

pub(super) fn bare_link(found: &str) -> &str { found.trim_matches(['<', '>', '[', ']', '.', ',', ';', ' ']) }
fn typeset_space(ch: char) -> bool { ch != ' ' && ch.is_whitespace() && !ch.is_control() }
fn spaced(text: &str) -> Cow<'_, str> {
    if !text.is_ascii() && text.chars().any(typeset_space) { Cow::Owned(text.replace(typeset_space, " ")) } else { Cow::Borrowed(text) }
}

fn extract_link(s: &str) -> String {
    let may = s.contains("://") || s.contains('<') || text::contains_ascii_ci(s, b"www.")
        || text::contains_ascii_ci(s, b"doi") || text::contains_ascii_ci(s, b"perma.cc");
    let found = may.then(|| URL.find(s)).flatten().map(|f| (f.as_str(), f.end(), false)).or_else(|| {
        text::contains_ascii_ci(s, b"online").then(|| ONLINE_ADDRESS.captures(s)).flatten()
            .map(|f| { let a = f.name("address").unwrap(); (a.as_str(), a.end(), true) })
    });
    let Some((raw, end, unbracketed)) = found else { return "other".to_owned() };
    let site = |l: &str| l.split_once("://").map_or(l, |(_, r)| r).trim_start_matches("www.").to_owned();
    let domain = site(bare_link(raw));
    let (raw, end, unbracketed) = (!domain.contains('/')).then(|| URL.find(&s[end..])).flatten()
        .filter(|n| site(bare_link(n.as_str())).strip_prefix(domain.as_str()).is_some_and(|p| p.starts_with('/')))
        .map_or((raw, end, unbracketed), |n| (n.as_str(), end + n.end(), false));
    let link = bare_link(raw);
    let tail = raw.ends_with(|c: char| c.is_ascii_alphanumeric()).then(|| s[end..].strip_prefix(' ')).flatten()
        .filter(|r| r.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()))
        .map(|r| r.split(char::is_whitespace).next().unwrap_or("").trim_end_matches(['.', ',', ';', ':', ')', ']', '>']))
        .filter(|w| w.contains('/'));
    let rejoins = |t: &str| link.rsplit('/').next().is_some_and(|x| x.contains('-'))
        && t.split('/').next().is_some_and(|x| x.contains('-'))
        && t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-/_%.#?=&~".contains(c));
    match tail { Some(t) if rejoins(t) => format!("{link}{t}"), Some(_) if unbracketed => "other".to_owned(), _ => link.to_owned() }
}

pub(super) fn extract_fields(raw: &str, anchors: &[String], citations: &[&crate::Citation]) -> SourceFields {
    let s = spaced(raw.trim());
    let (kind, styled) = (kind(&s, anchors), strip_signals(&s));
    let (sf, (fragments, pages), link, bare) = (short_form(&styled, kind), pinpoints(&styled, kind, citations), extract_link(&s), bare_citation(&styled, kind, citations));
    let mut reasons = Vec::new();
    if embedded_source(&styled, citations) { reasons.push("embedded_second_source"); }
    if styled.is_empty() { reasons.push("missing_citation_surface"); }
    if bare.is_empty() { reasons.push("missing_bare_citation"); }
    let styled_owned = styled.into_owned();
    SourceFields {
        status: if reasons.is_empty() { "complete" } else { "partial" }.into(),
        corrected: s.into_owned(), kind: kind.into(), link_candidate: link,
        pinpoint_fragments: fragments, page_pinpoints: pages, bare_citation: bare,
        short_form: sf, citation_with_style: styled_owned,
        reasons: reasons.into_iter().map(String::from).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typeset_space_is_never_ascii() { assert!((0u8..=127).all(|b| !typeset_space(b as char))); }
}
