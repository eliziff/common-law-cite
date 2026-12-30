use super::super::*;
use super::{canlii_citation_key, is_canlii_url};
use crate::key;
use crate::text::four_digit_year_str;

/// Parsed CanLII legislation page (`/en/on/laws/stat/rso-1990-c-c43/latest/...`).
#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct CanliiLawPage { pub language: String, pub jurisdiction: String, pub kind: String, pub id: String }

pub fn canlii_law_page(page_url: &str) -> Option<CanliiLawPage> {
    if !is_canlii_url(page_url) { return None; }
    let url = url::Url::parse(page_url).ok()?;
    let law = crate::text::re_static!(r"^/(en|fr)/([a-z]+)/(?:laws|legis)/([a-z]+)/([^/]+)/").captures(url.path())?;
    let kind = match &law[3] { "lois" => "stat", "loisa" => "astat", "regl" => "regu", k => k };
    let (id, mut at) = (law[4].as_bytes(), 0);
    let mut bytes = Vec::with_capacity(id.len());
    let hex = |i: usize| id.get(i).and_then(|&b| (b as char).to_digit(16));
    while at < id.len() {
        match (id[at], hex(at + 1), hex(at + 2)) {
            (b'%', Some(h), Some(l)) => { bytes.push((h * 16 + l) as u8); at += 3; }
            (b, _, _) => { bytes.push(b); at += 1; }
        }
    }
    Some(CanliiLawPage { language: law[1].into(), jurisdiction: law[2].into(), kind: kind.into(), id: String::from_utf8_lossy(&bytes).into_owned() })
}

fn canlii_legislation_id(citation: &Citation, french: bool) -> Option<(String, String, &'static str)> {
    let fields = &citation.fields;
    let series = key::selected_series(citation, registry::registry(), fields.series.as_deref()?)?;
    let route = series.canlii()?;
    let path = if citation.format == Some(Format::RegulationSeries) { "regu" } else {
        match route.database().as_bytes().last() {
            Some(b's') => "stat", Some(b'a') => "astat", Some(b'r') => "regu", Some(b'h') => "hstat", _ => return None,
        }
    };
    let year = fields.year.as_deref().unwrap_or("");
    let path = match path {
        _ if fields.schedule.is_some() && route.schedules() == Some("regu") => "regu",
        "astat" if fields.schedule.is_some() || route.as_enacted_from().is_some_and(|f| year < f) => "stat",
        "stat" if route.historical_before().is_some_and(|b| !year.is_empty() && year < b) => "hstat",
        p => p,
    };
    let sid = match fields.series.as_deref() {
        Some(w) if french => canlii_slug(w),
        _ => canlii_slug(route.series().unwrap_or_else(|| series.abbreviation())),
    };
    let id = match citation.format? {
        Format::StatuteVolume => {
            let mut ch = chapter_value(fields.chapter.as_deref()?)?;
            if sid == "rso" && fields.year.as_deref() == Some("1990") { ch = ch.replace('-', "."); }
            if route.numbered_supplement().is_some_and(|y| fields.year.as_deref() == Some(y))
                && fields.volume.is_none() && crate::text::is_ascii_digits(&ch) { ch.push_str(" (Supp)"); }
            let mut id = match fields.volume.as_deref().or(fields.year.as_deref()) {
                Some(v) => format!("{sid}-{}-c-{}", canlii_slug(v), canlii_slug(&ch)),
                None => format!("{sid}-c-{}", canlii_slug(&ch)),
            };
            if let Some(sch) = fields.schedule.as_deref() {
                id.push_str("-sch");
                if !sch.is_empty() { id.push('-'); id.push_str(&canlii_slug(sch)); }
            }
            id
        }
        Format::RegulationSeries => {
            let (reg, wy) = (fields.regulation.as_deref(), fields.year.as_deref().filter(|y| citation.span.text.contains(y)));
            if sid == "goq" { format!("{}-goq-{}", fields.year.as_deref()?, canlii_slug(reg?)) }
            else if let Some(ch) = fields.chapter.as_deref() {
                let (ch, yr, lbl) = (canlii_slug(&chapter_value(ch)?), wy.map(|y| format!("-{y}")).unwrap_or_default(), if sid == "rrs" { "reg" } else { "r" });
                reg.map_or_else(|| format!("{sid}{yr}-c-{ch}"), |r| format!("{sid}{yr}-c-{ch}-{lbl}-{}", canlii_slug(r)))
            } else if let (Some(y), Some(n)) = (wy, reg.filter(|n| !n.contains(['/', '-']))) {
                format!("{sid}-{y}-reg-{}", canlii_slug(n))
            } else {
                let written = match reg?.split_once('/') {
                    Some((num, after)) => {
                        let d = after.find(|c: char| !c.is_ascii_digit()).unwrap_or(after.len());
                        format!("{num}/{}{}", canlii_year(&after[..d], route.year())?, &after[d..])
                    }
                    None => reg?.to_owned(),
                };
                format!("{sid}-{}", canlii_slug(&written))
            }
        }
        _ => return None,
    };
    (!id.is_empty() && !id.contains("--")).then(|| (route.jurisdiction().to_owned(), id, path))
}

/// CanLII URL slug for a legislation citation.
pub fn canlii_slug(citation: &str) -> String { super::fold_canlii_id(citation, true) }

pub(super) fn canlii_year(year: &str, form: Option<&str>) -> Option<String> {
    if form == Some("written") { return Some(year.to_owned()); }
    let full = match year.len() { 2 => format!("{}{year}", if year <= "30" { "20" } else { "19" }), 4 => year.to_owned(), _ => return None };
    Some(if form == Some("two") || (form != Some("four") && full.as_str() < "2000") { full[2..].to_owned() } else { full })
}

fn canlii_law_url(citation: &Citation, consolidated: bool) -> Option<String> {
    if citation.form != Form::Full { return None; }
    let (jur, mut id, mut path, french) = canlii_legislation_page(citation)?;
    if consolidated {
        if path == "astat" { path = "stat"; }
        let after = citation.full_span.text.get(citation.span.end.saturating_sub(citation.full_span.start)..)
            .filter(|_| citation.format == Some(Format::StatuteVolume)).unwrap_or("");
        let sections = canlii_slug(after);
        if !sections.is_empty() { id = format!("{id}-{sections}"); }
    }
    Some(canlii_law_address(&jur, &id, path, french))
}
pub fn canlii_legislation(citation: &Citation) -> Option<String> { canlii_law_url(citation, false) }
pub fn canlii_consolidated_legislation(citation: &Citation) -> Option<String> { canlii_law_url(citation, true) }

pub fn canlii_constitutional_page(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.fields.series.is_some() { return None; }
    let written = canlii_citation_key(&citation.full_span.text);
    registry::registry().constitutional_documents().find_map(|(doc, id)| {
        let k = canlii_citation_key(doc);
        written.match_indices(&k).any(|(at, _)| (at == 0 || written[..at].ends_with('-'))
            && written[at + k.len()..].chars().next().is_none_or(|n| n == '-')).then_some(id)
    }).map(|id| canlii_law_address("ca", id, "stat", false))
}

fn canlii_legislation_page(citation: &Citation) -> Option<(String, String, &'static str, bool)> {
    let fr = citation.language.as_deref() == Some("fr") && citation.fields.series.as_deref().is_some_and(|w|
        key::selected_series(citation, registry::registry(), w).is_some_and(|s| !crate::text::fold_eq(w, s.abbreviation())));
    match canlii_legislation_id(citation, fr)? {
        (_, _, "hstat") if fr => canlii_legislation_id(citation, false).map(|(j, id, p)| (j, id, p, false)),
        (j, id, p) => Some((j, id, p, fr)),
    }
}

pub(super) fn canlii_law_address(jur: &str, id: &str, path: &str, french: bool) -> String {
    let (lang, seg, kind, ver) = if french { ("fr", "legis", match path { "stat" => "lois", "astat" => "loisa", _ => "regl" }, "derniere") }
        else { ("en", "laws", path, "latest") };
    format!("https://www.canlii.org/{lang}/{jur}/{seg}/{kind}/{id}/{ver}/{id}.html")
}

/// Constitution Act or annual federal statute published by Justice Laws.
pub struct JusticeLawsLaw { pub constitution: Option<&'static str>, pub citation: String, pub url: String, pub pdf_url: String }

pub fn justice_laws_unconsolidated(key: &str, language: Language) -> Option<JusticeLawsLaw> {
    const BASE: &str = "https://laws-lois.justice.gc.ca";
    let fr = language == Language::Fr;
    let key = key.split_once(':').filter(|(v, _)| v.bytes().all(|b| b.is_ascii_digit())).map_or(key, |(_, k)| k);
    let c = match key { crate::key::CHARTER_KEY => Some("Constitution Act, 1982"), crate::key::CONSTITUTION_1867_KEY => Some("Constitution Act, 1867"), _ => None };
    if let Some(t) = c {
        return Some(JusticeLawsLaw { constitution: c, citation: t.into(),
            url: format!("{BASE}/{}/Const/", if fr { "fra" } else { "eng" }), pdf_url: format!("{BASE}/PDF/Const_TRD.pdf") });
    }
    let ["statute", "ca", "sc", yr, ch] = key.split(':').collect::<Vec<_>>()[..] else { return None };
    let (lang, annual) = if fr { ("fra", "LoisAnnuelles") } else { ("eng", "AnnualStatutes") };
    (yr.len() == 4 && crate::text::is_ascii_digits(yr) && (1..=3).contains(&ch.len()) && crate::text::is_ascii_digits(ch))
        .then(|| JusticeLawsLaw { constitution: None, citation: format!("SC {yr}, c {ch}"),
            url: format!("{BASE}/{lang}/{annual}/{yr}_{ch}/"), pdf_url: format!("{BASE}/PDF/{yr}_{ch}.pdf") })
}

fn is_rsc_chapter(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b'-' && match s[2..].split_once('.') {
        Some((a, c)) => crate::text::is_ascii_digits(a) && crate::text::is_ascii_digits(c),
        None => crate::text::is_ascii_digits(&s[2..]),
    }
}

/// Justice Laws URL for RSC 1985 acts, SOR/SI/CRC regulations, and unconsolidated laws.
pub fn justice_laws(citation: &Citation, language: Language) -> Option<String> {
    if citation.form != Form::Full { return None; }
    if let Some(law) = citation.key.as_deref().and_then(|k| justice_laws_unconsolidated(k, language)) { return Some(law.url); }
    let fields = &citation.fields;
    let series = key::selected_series(citation, registry::registry(), fields.series.as_deref()?)?.id();
    let (base, fr) = ("https://laws-lois.justice.gc.ca", language == Language::Fr);
    let (lang, acts, regs, ch_lbl) = if fr { ("fra", "lois", "reglements", "ch.") } else { ("eng", "acts", "regulations", "c.") };
    match citation.format? {
        Format::StatuteVolume if series == "rsc" => {
            let mut ybuf = [0u8; 4];
            if four_digit_year_str(fields.year.as_deref()?, &mut ybuf)? != "1985" { return None; }
            let ch = chapter_value(fields.chapter.as_deref()?)?;
            is_rsc_chapter(&ch).then(|| format!("{base}/{lang}/{acts}/{}/", ch.to_uppercase()))
        }
        Format::RegulationSeries => match series {
            "crc" => {
                let ch = chapter_value(fields.chapter.as_deref().or(fields.regulation.as_deref())?)?;
                crate::text::is_ascii_digits(&ch).then(|| format!("{base}/{lang}/{regs}/C.R.C.,_{ch_lbl}_{ch}/"))
            }
            "sor" | "si" => {
                let (ey, num) = key::split_regulation_number(fields.regulation.as_deref().or(fields.number.as_deref())?.trim(), &['-']);
                let yr = ey.or_else(|| fields.year.as_deref().map(str::trim))?;
                if !(crate::text::is_ascii_digits(num) && crate::text::is_ascii_digits(yr) && matches!(yr.len(), 2 | 4)) { return None; }
                let pfx = match (series == "sor", fr) { (true, false) => "SOR", (true, true) => "DORS", (false, false) => "SI", (false, true) => "TR" };
                Some(format!("{base}/{lang}/{regs}/{pfx}-{yr}-{num}/"))
            }
            _ => None,
        },
        _ => None,
    }
}
