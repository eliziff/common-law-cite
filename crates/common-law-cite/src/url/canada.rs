//! CanLII, Decisia, Justice Laws and the provinces' statute pages: Canada's publishers.
use super::*;
mod legislation;
pub use legislation::*;
use crate::key;
use crate::model::PinpointKind;
use crate::text::four_digit_year_str;
use unicode_normalization::UnicodeNormalization;

pub(super) fn fold_canlii_id(value: &str, slug: bool) -> String {
    let chars: Vec<char> = if slug {
        value.nfd().filter(|c| !unicode_normalization::char::is_combining_mark(*c))
            .flat_map(char::to_lowercase).filter(|c| !"()[],'\u{2019}".contains(*c)).collect()
    } else {
        value.nfkd().filter(|c| !unicode_normalization::char::is_combining_mark(*c))
            .flat_map(char::to_lowercase).collect()
    };
    let (mut out, mut gap) = (String::with_capacity(chars.len()), false);
    for (i, &c) in chars.iter().enumerate() {
        let prev = (i > 0).then(|| chars[i - 1]);
        let keep_dot = c == '.' && if slug { !prev.is_some_and(char::is_alphabetic) } else { chars.get(i + 1).is_some_and(char::is_ascii_digit) };
        if c == '.' && !keep_dot { continue; }
        let kept = keep_dot || if slug { c.is_alphanumeric() || c == '\u{2011}' } else { c.is_ascii_lowercase() || c.is_ascii_digit() };
        if kept {
            if !slug && gap && !out.is_empty() { out.push('-'); }
            gap = false; out.push(c);
        } else if !slug { gap = true; } else if !c.is_whitespace() || !prev.is_some_and(char::is_whitespace) { out.push('-'); }
    }
    if slug { out.trim_matches(['-', '.']).to_owned() } else { out }
}
/// CanLII's folded citation identity (`"R.S.O. 1990, c. H.8"` -> `"rso-1990-c-h.8"`).
pub fn canlii_citation_key(value: &str) -> String { fold_canlii_id(value, false) }

const FRENCH_CODES: [(&str, &str); 5] = [("scc", "csc"), ("fca", "caf"), ("fc", "cf"), ("tcc", "cci"), ("cmac", "cacm")];
fn canlii_case_url(route: registry::CanLiiRoute, year: &str, code: &str, number: &str, language: Language) -> String {
    page_url(route.jurisdiction(), route.database(), year, &format!("{year}{code}{number}"), language)
}
/// The CanLII decision page for a neutral or CanLII citation.
pub fn canlii_case(citation: &Citation, language: Language) -> Option<String> {
    if citation.form != Form::Full || citation.is_ambiguous() { return None; }
    let (registry, fields, mut ybuf) = (registry::registry(), &citation.fields, [0u8; 4]);
    let canadian = |c: registry::Court| crate::text::jurisdiction_within(c.jurisdiction(), "ca");
    let year = four_digit_year_str(fields.year.as_deref()?, &mut ybuf)?;
    let raw_num = fields.number.as_deref().or(fields.page.as_deref())?.trim();
    if !crate::text::is_ascii_digits(raw_num) { return None; }
    let number = crate::text::plain_number(raw_num);
    match citation.format? {
        Format::Neutral => {
            let written = fields.series.as_deref()?.trim();
            if written.is_empty() || written.contains(char::is_whitespace) { return None; }
            let court = citation.court.as_ref().and_then(|c| registry.court(&c.id)).or_else(|| registry.court_by_surface(written));
            let code: String = written.bytes().filter(|b| b.is_ascii_alphanumeric() || *b == b'-').map(|b| b.to_ascii_lowercase() as char).collect();
            let pos = court.and_then(|c| c.neutral().iter().position(|v| crate::text::fold_eq(v, written)));
            let coded = registry.canlii_code_court(written, court);
            let own_fr = coded.is_some_and(|(found, fr)| fr && court == Some(found));
            let (Some(court), Some(pos), false) = (court, pos, own_fr) else {
                let (court, fr) = coded?;
                if !canadian(court) { return None; }
                let route = if fr { court.canlii_fr().or(court.canlii())? } else { court.canlii()? };
                return Some(canlii_case_url(route, year, &code, number, if fr { Language::Fr } else { language }));
            };
            if !canadian(court) { return None; }
            if pos % 2 == 1 { if let Some(r) = court.canlii_fr() { return Some(canlii_case_url(r, year, &code, number, Language::Fr)); } }
            let (route, code) = (court.canlii()?, court.canlii_id_code().map_or(code, str::to_ascii_lowercase));
            let lang = if court.canlii_french() { Language::Fr } else { language };
            if lang == Language::Fr {
                if let (Some((_, fr_code)), Some(fr)) = (FRENCH_CODES.iter().find(|(en, _)| *en == code), court.canlii_fr()) {
                    return Some(canlii_case_url(fr, year, fr_code, number, Language::Fr));
                }
            }
            Some(canlii_case_url(route, year, &code, number, lang))
        }
        Format::CanLii => {
            let w = citation.court.as_ref()?;
            let court = registry.court(&w.id).or_else(|| registry.court_by_surface(&w.text.replace(' ', "")))?;
            if !canadian(court) { return None; }
            Some(canlii_case_url(court.canlii()?, year, "canlii", number, if court.canlii_french() { Language::Fr } else { language }))
        }
        _ => None,
    }
}
/// CanLII alias-index target info resolved from a citation or `jur/db/caseId`.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct AliasTargetInfo { pub url: String, pub year: String, pub court_id: Option<String> }

fn citation_alias_target_info(citation: &Citation, language: Language) -> Option<AliasTargetInfo> {
    let mut ybuf = [0u8; 4];
    Some(AliasTargetInfo {
        url: canlii_case(citation, language)?,
        year: four_digit_year_str(citation.fields.year.as_deref()?, &mut ybuf)?.to_owned(),
        court_id: citation.court.as_ref().map(|c| c.id.clone()),
    })
}
static CANLII_IDS: LazyLock<std::collections::HashMap<String, String>> = LazyLock::new(|| {
    use std::io::Read;
    let mut text = String::new();
    flate2::read::GzDecoder::new(legal_grammar::data("canlii-case-ids.tsv.gz")).read_to_string(&mut text).expect("CanLII case ids");
    text.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('\t')).map(|(k, t)| (k.to_owned(), t.to_owned())).collect()
});
pub fn canlii_alias_target_info(target: &str, language: Language) -> Option<AliasTargetInfo> {
    let path_re = crate::text::re_static!(r"^(?:([a-z]{2})/)?([A-Za-z0-9-]+)/((\d{4})[a-z0-9]+)$");
    let value = crate::text::normalize_javascript_whitespace(target);
    let Some(path) = path_re.captures(&value) else {
        let options = crate::Options::unresolved();
        return crate::extract(&value, &options).iter().find_map(|c| {
            c.alias.as_ref().and_then(|t| crate::aliases::canonical(t, &options)).and_then(|can| citation_alias_target_info(&can, language))
                .or_else(|| citation_alias_target_info(c, language))
                .or_else(|| CANLII_IDS.get(key::identity(c)?).filter(|t| path_re.is_match(t)).and_then(|t| canlii_alias_target_info(t, language)))
        });
    };
    let jur = path.get(1).map_or("", |p| p.as_str());
    let court = registry::registry().canlii_database_court(jur, &path[2]);
    let route = court.and_then(|c| if language == Language::Fr { c.canlii_fr().or(c.canlii()) } else { c.canlii() });
    let lang = match court { Some(c) if c.canlii_french() => Language::Fr, Some(_) => language, None => Language::En };
    Some(AliasTargetInfo {
        url: page_url(route.map_or(jur, |r| r.jurisdiction()), route.map_or(&path[2], |r| r.database()), &path[4], &path[3], lang),
        year: path[4].to_owned(), court_id: court.map(|c| c.id().to_owned()),
    })
}
fn page_url(jur: &str, db: &str, year: &str, slug: &str, language: Language) -> String {
    let route = if jur.is_empty() { db.to_owned() } else { format!("{jur}/{db}") };
    format!("https://www.canlii.org/{}/{route}/doc/{year}/{slug}/{slug}.html", if language == Language::Fr { "fr" } else { "en" })
}
/// `page_url` anchored at `citation`'s sole pinpoint when supported.
pub fn with_pinpoint(page_url: &str, citation: &Citation) -> String {
    match citation.pinpoints.as_slice() {
        [only] if only.last.is_none() && !page_url.contains('#') => {
            let value = crate::text::normalize_javascript_whitespace(&only.first);
            let anchor = match only.kind {
                PinpointKind::Page => Some(format!(":~:text={}", encode_component(&format!("[page {value}]")))),
                PinpointKind::Paragraph => super::source_anchor_within(page_url, "paragraph", &format!("par{value}"), None),
                k @ (PinpointKind::Section | PinpointKind::Subsection | PinpointKind::Article | PinpointKind::Rule) => {
                    let kind = match k { PinpointKind::Article => "article", PinpointKind::Rule => "rule", _ => "section" };
                    super::source_anchor_within(page_url, kind, &value, Some(1))
                }
                _ => None,
            };
            anchor.map_or_else(|| page_url.to_owned(), |a| format!("{page_url}#{a}"))
        }
        _ => page_url.to_owned(),
    }
}
pub(super) fn on_canlii_org(url: &url::Url) -> bool { on_domain(url, "canlii.org") }
pub fn is_canlii_url(value: &str) -> bool { url::Url::parse(value).is_ok_and(|u| on_domain(&u, "canlii.ca") || on_canlii_org(&u)) }
pub fn canlii_pdf_url(page_url: &str) -> Option<String> {
    let mut parsed = url::Url::parse(page_url).ok()?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("www.canlii.org") || parsed.port().is_some()
        || !parsed.username().is_empty() || !parsed.password().unwrap_or("").is_empty()
        || !parsed.query().unwrap_or("").is_empty() || !parsed.fragment().unwrap_or("").is_empty() { return None; }
    let path = parsed.path();
    let caps = crate::text::re_static!(r"^/(?:en|fr)/(?:[A-Za-z0-9-]+/){1,2}doc/(\d{4})/([a-z0-9-]+)/([a-z0-9-]+)\.html$").captures(path)?;
    if caps[2] != caps[3] || !caps[2].starts_with(&caps[1]) { return None; }
    let pdf = format!("{}.pdf", &path[..path.len() - 5]);
    parsed.set_path(&pdf);
    Some(parsed.into())
}
pub fn publisher_annotates_legal_references(address: &str) -> bool {
    local_url(address).is_ok_and(|u| matches!(u.host_str(), Some("www.bclaws.gov.bc.ca" | "decisions.scc-csc.ca")))
}
pub fn publisher_may_repeat_passages(address: &str) -> bool { local_url(address).is_ok_and(|u| on_canlii_org(&u)) }
pub fn publisher_glues_section_labels(address: &str) -> bool { local_url(address).is_ok_and(|u| matches!(u.host_str(), Some("laws.gnb.ca"))) }
pub fn law_web_document(citation: &str, doc_type: &str) -> String {
    let mut url = url::Url::parse("https://law.a2aj.ca/document").unwrap();
    url.query_pairs_mut().append_pair("citation", citation).append_pair("doc_type", doc_type);
    url.into()
}
/// True for Decisia (Lexum Norma) decision pages (`.../item/N/index.do`).
pub fn is_decisia_document(url: &url::Url) -> bool {
    url.host_str().is_some_and(|h| crate::text::re_static!(r"(?i)^(?:decisions?\.[A-Za-z0-9_-]+\.(?:gc\.)?ca|decisia\.lexum\.com|coadecisions\.ontariocourts\.ca)$").is_match(h))
        && crate::text::re_static!(r"(?i)/item/[0-9]+/index\.do$").is_match(url.path())
}
pub fn decisia_index(address: &str) -> Option<String> {
    let mut url = url::Url::parse(address.trim()).ok()?;
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty() || !is_decisia_document(&url) { return None; }
    url.set_query(None); url.set_fragment(None);
    Some(url.into())
}
/// Decisia decision PDF link (`document.do` on same origin) and whether PDF-only.
pub fn decisia_pdf(markup: &str, index: &str) -> Option<(String, bool)> {
    let base = url::Url::parse(index).ok()?;
    let attr_re = crate::text::re_static!(r#"(?i)\b([a-z:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))"#);
    let attr = |attrs: &str, want: &str| attr_re.captures_iter(attrs).find(|c| c[1].eq_ignore_ascii_case(want))
        .and_then(|c| c.get(2).or(c.get(3)).or(c.get(4))).map(|m| m.as_str().to_owned());
    let (mut pdf_only, mut docs): (Option<String>, Option<String>) = (None, None);
    let mut active: Option<(bool, String, usize)> = None;
    for tag in crate::text::re_static!(r"(?is)<(/?)([a-z][a-z0-9:-]*)\b([^>]*)>").captures_iter(markup) {
        let (closing, name, attrs) = (!tag[1].is_empty(), tag[2].to_ascii_lowercase(), &tag[3]);
        if let Some((only, ref container, ref mut depth)) = active {
            if name == *container {
                if closing { *depth -= 1; if *depth == 0 { active = None; } } else if !attrs.trim_end().ends_with('/') { *depth += 1; }
            }
            if !closing && name == "a" {
                if let Some(u) = attr(attrs, "href").and_then(|h| base.join(&h.trim().replace("&amp;", "&")).ok())
                    .filter(|u| u.origin() == base.origin() && crate::text::ends_ascii_ci(u.path(), &["/document.do"]))
                {
                    let slot = if only { &mut pdf_only } else { &mut docs };
                    if slot.is_none() { *slot = Some(u.to_string()); if only { break; } }
                }
            }
        } else if !closing && !attrs.trim_end().ends_with('/') {
            let has_cls = |w| attr(attrs, "class").is_some_and(|c| c.split_whitespace().any(|t| t == w));
            let only = attr(attrs, "id").as_deref() == Some("decisia-decision-pdf-only") || has_cls("decisia-decision-pdf-only");
            if only || (docs.is_none() && matches!(name.as_str(), "li" | "div") && has_cls("documents")) { active = Some((only, name, 1)); }
        }
    }
    pdf_only.map(|u| (u, true)).or_else(|| docs.map(|u| (u, false)))
}
pub(super) fn statute_page(url: &mut url::Url) {
    let (host, path) = (url.host_str().unwrap_or("").to_ascii_lowercase(), url.path().to_owned());
    if on_domain(url, "bclaws.gov.bc.ca") && path.ends_with("/xml") {
        url.set_path(&path[..path.len() - 4]);
    } else if host == "laws-lois.justice.gc.ca" {
        if let Some(f) = crate::text::re_static!(r"(?i)^/(eng|fra)/XML/([^/]+)\.xml$").captures(&path) {
            let (lang, id) = (f[1].to_ascii_lowercase(), &f[2]);
            let reg = crate::registry::registry().series_candidates(id.split(['-', ',', '_']).next().unwrap_or_default()).iter()
                .any(|s| s.jurisdiction() == "ca" && s.kind() == crate::registry::SeriesKind::Regulations);
            let col = match (lang.as_str(), reg) { ("fra", true) => "reglements", ("fra", false) => "lois", (_, true) => "regulations", _ => "acts" };
            url.set_path(&format!("/{lang}/{col}/{id}/FullText.html"));
        }
    } else if host == "ontario.ca" || host == "www.ontario.ca" {
        if let Some(f) = crate::text::re_static!(r"(?i)^/laws/api/v2/legislation/en/doc-search/(statute|regulation)/([^/]+)$").captures(&path) {
            let _ = url.set_host(Some("www.ontario.ca"));
            url.set_path(&format!("/laws/{}/{}", f[1].to_ascii_lowercase(), &f[2]));
        }
    }
}
pub(super) fn statute_anchor(url: &url::Url, label: &str) -> Option<String> {
    let value = match crate::text::strip_prefix_ascii_ci(label, "sec") {
        Some(r) => r.split_once("subsec").map_or_else(|| r.to_owned(), |(s, ss)| format!("{s}({ss})")),
        None => label.to_owned(),
    };
    let provision = crate::format::parse_locator(&value)?;
    let (root, parts) = (provision.root.as_str(), &provision.suffixes);
    let (host, path) = (url.host_str()?.to_ascii_lowercase(), url.path().to_ascii_lowercase());
    let sub = parts.first().filter(|p| crate::text::starts_digit(p) && p.chars().all(|d| d.is_ascii_digit() || d == '.'));
    match host.as_str() {
        "laws-lois.justice.gc.ca" => (path.starts_with("/eng/") && path.ends_with("/fulltext.html")).then(|| format!("s-{root}")),
        "www.bclaws.gov.bc.ca" => path.starts_with("/civix/document/id/complete/statreg/").then(|| format!("section{root}")),
        "web2.gov.mb.ca" => (path.starts_with("/laws/statutes/") || path.starts_with("/laws/regs/"))
            .then(|| sub.map_or_else(|| root.to_owned(), |p| format!("{root}({p})"))),
        "laws.gnb.ca" => path.starts_with("/en/document/").then(|| {
            let (mut anchor, mut levels) = (format!("se:{}", root.replace('.', "_")), ["p1", "p2", "c1"].into_iter());
            for (i, part) in parts.iter().enumerate() {
                let lvl = if i == 0 && sub.is_some() { Some("ss") } else { levels.next() };
                match lvl {
                    Some(l) if part.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') => anchor.push_str(&format!("-{l}:{}", part.replace('.', "_"))),
                    _ => break,
                }
            }
            anchor
        }),
        "www.assembly.nl.ca" => path.starts_with("/legislation/sr/").then(|| if root.contains('.') { root.replace('.', "_") } else { format!("{root}_") }),
        _ => None,
    }
}
pub fn canlii_pinpoint_url(page_url: &str, pinpoints: &[String]) -> String {
    let first = pinpoints.first().map_or("", String::as_str);
    let Ok(mut url) = url::Url::parse(page_url) else { return page_url.to_owned() };
    if !on_canlii_org(&url) || !url.fragment().unwrap_or("").is_empty() || crate::text::ends_ascii_ci(url.path(), &[".pdf"])
        || !(first.starts_with("par") || first.starts_with("sec")) { return page_url.to_owned(); }
    let Some(a) = source_anchor_within(page_url, if first.starts_with("par") { "paragraph" } else { "section" }, first, None) else { return page_url.to_owned() };
    url.set_fragment(Some(&a)); url.into()
}
pub fn canlii_pdf_page(link: &str) -> String {
    let (base, anchor) = link.split_once('#').map_or((link, None), |(b, a)| (b, Some(a)));
    let canlii = url::Url::parse(base).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && on_canlii_org(&u));
    match html_sibling(base) {
        Some(p) if canlii && !super::pdf_page_anchor(anchor.unwrap_or("")) => format!("{p}{}", anchor.map(|a| format!("#{a}")).unwrap_or_default()),
        _ => link.to_owned(),
    }
}
pub fn passage_anchor(link: &str) -> Option<String> {
    let mut rest = link;
    while let Some((_, after)) = rest.split_once('#') {
        if after.starts_with("par") || after.starts_with("sec") {
            return Some(after[..after.find([':', '&', '#', '?']).unwrap_or(after.len())].to_owned());
        }
        rest = after;
    }
    None
}
pub fn without_text_fragment(link: &str) -> String {
    let ls = link.rfind(['\n', '\r', '\u{2028}', '\u{2029}']).map_or(0, |i| i + link[i..].chars().next().unwrap().len_utf8());
    let Some(rel) = link[ls..].find(":~:text=") else { return link.to_owned() };
    let at = ls + rel;
    link[..if at > 0 && link.as_bytes()[at - 1] == b'#' { at - 1 } else { at }].to_owned()
}
pub fn same_page(left: &str, right: &str) -> bool {
    let id = |link: &str| {
        let link = canlii_pdf_page(link);
        match url::Url::parse(&link) {
            Ok(u) => {
                let s = u.host_str().unwrap_or("").to_lowercase();
                (s.strip_prefix("www.").unwrap_or(&s).to_owned(),
                 canlii_law_page(&link).map_or_else(|| u.path().to_owned(), |l| format!("{}/laws/{}", l.jurisdiction, l.id)))
            }
            Err(_) => (String::new(), link),
        }
    };
    id(left) == id(right)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct CanliiPage {
    pub court: Option<String>, pub legislation: bool,
    pub en: Option<String>, pub fr: Option<String>,
    pub consolidated_en: Option<String>, pub consolidated_fr: Option<String>,
}
impl CanliiPage {
    pub fn page(&self, language: &str, consolidated: bool) -> Option<&str> {
        match (consolidated, language.starts_with("fr")) {
            (false, false) => self.en.as_deref(), (false, true) => self.fr.as_deref(),
            (true, false) => self.consolidated_en.as_deref(), (true, true) => self.consolidated_fr.as_deref(),
        }
    }
}
pub fn canlii_page(citation: &Citation) -> Option<CanliiPage> {
    use crate::model::Authority;
    if citation.form != Form::Full { return None; }
    let (canlii, legislation) = (|l| url(citation, l).filter(|p| is_canlii_url(p)),
        matches!(citation.authority, Authority::Statute | Authority::Regulation | Authority::Constitution));
    let cons = if legislation { canlii_consolidated_legislation(citation) }
        else if matches!(citation.format, Some(Format::Neutral | Format::CanLii)) { None } else { return None };
    let court = (!legislation).then(|| citation.court.as_ref().map(|w| w.text.to_uppercase())).flatten();
    let page = CanliiPage { court, legislation, en: canlii(Language::En), fr: canlii(Language::Fr), consolidated_en: cons.clone(), consolidated_fr: cons };
    (page.en.is_some() || page.fr.is_some() || page.consolidated_en.is_some() || page.consolidated_fr.is_some()).then_some(page)
}
pub fn decision_canlii_page<'a>(pages: impl IntoIterator<Item = &'a CanliiPage>, language: &str, court: Option<&str>) -> Option<String> {
    let court = court.map(|c| c.trim().to_uppercase());
    if court.as_deref().is_some_and(|c| registry::registry().canlii_route(c).is_none()) { return None; }
    pages.into_iter().filter(|p| !p.legislation && (court.is_none() || p.court == court)).find_map(|p| p.page(language, false).map(str::to_owned))
}
pub fn legislation_canlii_page<'a>(pages: impl IntoIterator<Item = &'a CanliiPage>, language: &str, consolidated: bool) -> Option<String> {
    pages.into_iter().filter(|p| p.legislation).find_map(|p| p.page(language, consolidated).map(str::to_owned))
}
pub fn canlii_pages(text: &str) -> Vec<CanliiPage> {
    let pages: Vec<_> = crate::extract(text, &crate::Options::unresolved()).iter().filter_map(canlii_page).collect();
    if !pages.is_empty() { return pages; }
    let key = crate::key::key_for_text(text).unwrap_or_default();
    let doc = match key.split_once(':').map_or(key.as_str(), |(_, k)| k) {
        crate::key::CHARTER_KEY => "Canada Act 1982 (UK), 1982, c 11", crate::key::CONSTITUTION_1867_KEY => "30 & 31 Vict, c 3", _ => return pages,
    };
    let Some(id) = registry::registry().constitutional_document(doc) else { return pages };
    let p = Some(canlii_law_address("ca", id, "stat", false));
    vec![CanliiPage { court: None, legislation: true, en: p.clone(), fr: p.clone(), consolidated_en: p.clone(), consolidated_fr: p }]
}
