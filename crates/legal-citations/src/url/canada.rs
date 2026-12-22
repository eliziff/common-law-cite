//! CanLII, Decisia, Justice Laws and the provinces' statute pages: Canada's publishers.

use super::*;

mod legislation;

pub use legislation::*;
use crate::key;
use crate::model::PinpointKind;
use crate::text::four_digit_year;
use legal_text::fold;
use unicode_normalization::UnicodeNormalization;

/// CanLII's folded citation identity (`"R.S.O. 1990, c. H.8"` -> `"rso-1990-c-h.8"`).
pub fn canlii_citation_key(value: &str) -> String {
    let folded = value.nfkd().filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect::<String>().to_lowercase();
    let mut key = String::with_capacity(folded.len());
    let mut gap = false;
    let mut chars = folded.chars().peekable();
    while let Some(c) = chars.next() {
        let number_point = c == '.' && chars.peek().is_some_and(char::is_ascii_digit);
        if c == '.' && !number_point { continue; }
        if c.is_ascii_lowercase() || c.is_ascii_digit() || number_point {
            if gap && !key.is_empty() { key.push('-'); }
            gap = false;
            key.push(c);
        } else { gap = true; }
    }
    key
}

const FRENCH_CODES: [(&str, &str); 5] = [("scc", "csc"), ("fca", "caf"), ("fc", "cf"), ("tcc", "cci"), ("cmac", "cacm")];

static URL: LazyLock<legal_grammar::CompiledGrammar> = LazyLock::new(||
    legal_grammar::compile_python_table_entry("url.source-candidate").unwrap());
/// Append the first pinpoint fragment (switching CanLII PDFs to their HTML sibling).
pub(crate) fn source_first_pinpoint(link: &str, fragments: &[String]) -> String {
    const PUNCT: &str = ".,;:!?)]}>\"'“”’‘";
    let raw = link.trim_matches(crate::text::python_whitespace);
    let candidate = URL.find(raw).expect("source URL").map(|hit| hit.as_str())
        .unwrap_or_else(|| raw.split(crate::text::python_whitespace).next().unwrap_or(""))
        .trim_end_matches(|c| PUNCT.contains(c));
    let (base, fragment) = candidate.split_once('#').unwrap_or((candidate, ""));
    if base.is_empty() || !fragment.is_empty() || !base.to_lowercase().contains("canlii.org") { return link.to_owned(); }
    let mut base = base.to_owned();
    let path_start = base.find("://").filter(|&colon|
        base[..colon].eq_ignore_ascii_case("http") || base[..colon].eq_ignore_ascii_case("https")).map(|colon| {
            base[..colon].make_ascii_lowercase();
            let authority = colon + 3;
            base[authority..].find(['/', '?']).map_or(base.len(), |at| authority + at)
        }).unwrap_or(0);
    let mut path = base[path_start..].split('?').next().unwrap().to_lowercase();
    if base.find('?') == Some(base.len() - 1) { base.pop(); }
    if let Some(page) = html_sibling(&path) {
        // Substitute at the end of the base, not before a nonempty query.
        let Some(sibling) = html_sibling(&base) else { return link.to_owned() };
        (base, path) = (sibling, page);
    }
    let first = fragments.iter().find_map(|pin| {
        let pin = pin.trim_matches(crate::text::python_whitespace).trim_start_matches('#')
            .trim_matches(|c| PUNCT.contains(c)).chars().filter(|c| !crate::text::python_whitespace(*c)).collect::<String>();
        (!pin.is_empty()).then_some(pin)});
    match first {
        Some(pin) if pin.starts_with("par") && path.contains("/doc/")
            || pin.starts_with("sec") && path.contains("/laws/") => format!("{base}#{pin}"),
        _ => link.to_owned(),
    }
}

static SCR: LazyLock<legal_grammar::CompiledGrammar> = LazyLock::new(||
    legal_grammar::compile_python_table_entry("cite.reporter.scr.source-link").unwrap());
/// A case or unreported part citing the SCR prefers the fallback URL.
pub(crate) fn source_prefers_fallback(kind: &str, text: &str) -> bool {
    matches!(kind, "case" | "unreported") && SCR.is_match(text).expect("source SCR citation")
}

static PARAGRAPH: LazyLock<Regex> = LazyLock::new(|| legal_grammar::compile_rust_table_entry("pinpoint.source-first-paragraph").unwrap());
/// Offline fallback URL for a source part (neutral -> CanLII -> RSC statute).
pub(crate) fn source_fallback(citations: &[&Citation], source: &crate::source::SourceFields, _part: &crate::source::SourcePart)
    -> Option<(usize, String)> {
    let registry = registry::registry();
    if let Some((citation, route)) = citations.iter().filter(|citation| citation.format == Some(Format::Neutral))
        .find_map(|citation| Some((citation, registry.canlii_route(&citation.fields.series.as_deref()?.to_uppercase())?))) {
        let language = if matches!(route.jurisdiction(), "qc" | "nb") { Language::Fr } else { Language::En };
        let mut url = canlii_case(citation, language)?;
        if let Some(pin) = source.pinpoint_fragments.first().filter(|pin| pin.starts_with("par")) {
            url.push_str(&format!("#{pin}"));
        } else if let Some(pin) = PARAGRAPH.captures(&source.citation_with_style) {
            url.push_str(&format!("#par{}", &pin[1]));
        }
        return Some((citation.index, url));
    }
    if let Some(citation) = citations.iter().find(|citation| citation.format == Some(Format::CanLii) && citation.court.is_some()) {
        if let Some(url) = canlii_case(citation, Language::En) { return Some((citation.index, url)); }
    }
    if matches!(source.kind.as_str(), "statute" | "gazette") {
        if let Some(citation) = citations.iter().find(|citation| citation.format == Some(Format::StatuteVolume)
            && citation.fields.series.as_deref().is_some_and(|series| fold(series) == "rsc")) {
            return Some((citation.index, canlii_legislation(citation)?));
        }
    }
    None
}

fn canlii_case_url(route: registry::CanLiiRoute, year: &str, code: &str, number: &str, language: Language) -> String {
    page_url(route.jurisdiction(), route.database(), year, &format!("{year}{code}{number}"), language)
}

/// The CanLII decision page for a neutral or CanLII citation.
pub fn canlii_case(citation: &Citation, language: Language) -> Option<String> {
    if citation.form != Form::Full || citation.is_ambiguous() { return None; }
    let registry = registry::registry();
    let canadian = |court: registry::Court| court.jurisdiction() == "ca" || court.jurisdiction().starts_with("ca-");
    let fields = &citation.fields;
    let year = four_digit_year(fields.year.as_deref()?)?;
    let raw_num = fields.number.as_deref().or(fields.page.as_deref())?.trim();
    if raw_num.is_empty() || !raw_num.bytes().all(|b| b.is_ascii_digit()) { return None; }
    let number = crate::text::plain_number(raw_num);
    match citation.format? {
        Format::Neutral => {
            let written = fields.series.as_deref()?.trim();
            if written.is_empty() || written.contains(char::is_whitespace) { return None; }
            let court = citation.court.as_ref().and_then(|c| registry.court(&c.id))
                .or_else(|| registry.court_by_surface(written));
            let code: String = written.bytes().filter(|b| b.is_ascii_alphanumeric() || *b == b'-')
                .map(|b| b.to_ascii_lowercase() as char).collect();
            let position = court.and_then(|c| c.neutral().iter().position(|v| fold(v) == fold(written)));
            let coded = registry.canlii_code_court(written, court);
            let own_french = coded.is_some_and(|(found, french)| french && court == Some(found));
            let (Some(court), Some(position), false) = (court, position, own_french) else {
                let (court, french) = coded?;
                if !canadian(court) { return None; }
                let route = if french { court.canlii_fr().or(court.canlii())? } else { court.canlii()? };
                return Some(canlii_case_url(route, &year, &code, &number, if french { Language::Fr } else { language }));
            };
            if !canadian(court) { return None; }
            if position % 2 == 1 {
                if let Some(route) = court.canlii_fr() {
                    return Some(canlii_case_url(route, &year, &code, &number, Language::Fr));
                }
            }
            let route = court.canlii()?;
            let code = court.canlii_id_code().map_or(code, str::to_ascii_lowercase);
            let language = if court.canlii_french() { Language::Fr } else { language };
            if language == Language::Fr {
                if let (Some((_, french_code)), Some(french)) =
                    (FRENCH_CODES.iter().find(|(en, _)| *en == code), court.canlii_fr()) {
                    return Some(canlii_case_url(french, &year, french_code, &number, Language::Fr));
                }
            }
            Some(canlii_case_url(route, &year, &code, &number, language))
        }
        Format::CanLii => {
            let written = citation.court.as_ref()?;
            let court = registry.court(&written.id).or_else(|| registry.court_by_surface(&written.text.replace(' ', "")))?;
            if !canadian(court) { return None; }
            Some(canlii_case_url(court.canlii()?, &year, "canlii", &number,
                if court.canlii_french() { Language::Fr } else { language }))
        }
        _ => None,
    }
}

/// CanLII alias-index target info resolved from a citation or `jur/db/caseId`.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct AliasTargetInfo {
    pub url: String,
    pub year: String,
    pub court_id: Option<String>,
}

fn citation_alias_target_info(citation: &Citation, language: Language) -> Option<AliasTargetInfo> {
    Some(AliasTargetInfo {
        url: canlii_case(citation, language)?,
        year: four_digit_year(citation.fields.year.as_deref()?)?,
        court_id: citation.court.as_ref().map(|court| court.id.clone()),
    })
}

static CANLII_IDS: LazyLock<std::collections::HashMap<String, String>> = LazyLock::new(|| {
    use std::io::Read;
    let mut text = String::new();
    flate2::read::GzDecoder::new(legal_grammar::data("canlii-case-ids.tsv.gz"))
        .read_to_string(&mut text).expect("CanLII case ids");
    text.lines().filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('\t')).map(|(key, target)| (key.to_owned(), target.to_owned())).collect()});

pub fn canlii_alias_target_info(target: &str, language: Language) -> Option<AliasTargetInfo> {
    let path_re = crate::text::re_static!(r"^(?:([a-z]{2})/)?([A-Za-z0-9-]+)/((\d{4})[a-z0-9]+)$");
    let value = crate::text::normalize_javascript_whitespace(target);
    let Some(path) = path_re.captures(&value) else {
        // A CanLII alias target carries Canadian source provenance. Resolve an
        // observed parallel to its canonical citation before reading route metadata.
        let options = crate::Options { resolve: false, parallel: false, ..Default::default() };
        return crate::extract(&value, &options).iter().find_map(|citation| {
            let alias = citation.alias.clone();
            if let Some(info) = alias.as_ref().and_then(|target| crate::aliases::canonical(target, &options))
                .and_then(|canonical| citation_alias_target_info(&canonical, language)) { return Some(info); }
            citation_alias_target_info(citation, language).or_else(|| {
                // A decision with no route of its own (a report before neutral citations): its CanLII document by key.
                let key = key::identity(citation)?;
                CANLII_IDS.get(key).filter(|target| path_re.is_match(target))
                    .and_then(|target| canlii_alias_target_info(target, language))
            })});
    };
    let jurisdiction = path.get(1).map_or("", |part| part.as_str());
    let court = registry::registry().canlii_database_court(jurisdiction, &path[2]);
    let route = court.and_then(|court| if language == Language::Fr { court.canlii_fr().or(court.canlii()) } else { court.canlii() });
    Some(AliasTargetInfo {
        url: page_url(route.map_or(jurisdiction, |route| route.jurisdiction()),
        route.map_or(&path[2], |route| route.database()), &path[4], &path[3],
        match court { Some(court) if court.canlii_french() => Language::Fr, Some(_) => language, None => Language::En }),
        year: path[4].to_owned(),
        court_id: court.map(|court| court.id().to_owned()),
    })
}

fn page_url(jurisdiction: &str, database: &str, year: &str, slug: &str, language: Language) -> String {
    let route = if jurisdiction.is_empty() { database.to_owned() } else { format!("{jurisdiction}/{database}") };
    let lang = if language == Language::Fr { "fr" } else { "en" };
    format!("https://www.canlii.org/{lang}/{route}/doc/{year}/{slug}/{slug}.html")
}

/// `page_url` anchored at `citation`'s sole pinpoint when supported.
pub fn with_pinpoint(page_url: &str, citation: &Citation) -> String {
    match citation.pinpoints.as_slice() {
        [only] if only.last.is_none() && !page_url.contains('#') => {
            let value = crate::text::normalize_javascript_whitespace(&only.first);
            let anchor = match only.kind {
                PinpointKind::Page => Some(format!(":~:text={}", encode_component(&format!("[page {value}]")))),
                PinpointKind::Paragraph => super::source_anchor_within(page_url, "paragraph", &format!("par{value}"), None),
                PinpointKind::Section | PinpointKind::Subsection => super::source_anchor_within(page_url, "section", &value, Some(1)),
                PinpointKind::Article => super::source_anchor_within(page_url, "article", &value, Some(1)),
                PinpointKind::Rule => super::source_anchor_within(page_url, "rule", &value, Some(1)),
                _ => None,
            };
            anchor.map_or_else(|| page_url.to_owned(), |anchor| format!("{page_url}#{anchor}"))
        }
        _ => page_url.to_owned(),
    }
}

/// Whether a URL's host, without a trailing root dot, is `domain` or a subdomain of it.
fn on_domain(url: &url::Url, domain: &str) -> bool {
    let host = url.host_str().unwrap_or("").to_lowercase();
    let host = host.trim_end_matches('.');
    host == domain || host.strip_suffix(domain).is_some_and(|sub| sub.ends_with('.'))
}

pub(super) fn on_canlii_org(url: &url::Url) -> bool { on_domain(url, "canlii.org") }

/// Whether `value` is on `canlii.org`, `canlii.ca`, or any subdomain.
pub fn is_canlii_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| on_domain(&url, "canlii.ca") || on_canlii_org(&url))
}

/// The PDF sibling of a canonical CanLII decision page, and nothing else.
pub fn canlii_pdf_url(page_url: &str) -> Option<String> {
    // Parse as a WHATWG URL before these checks.
    let mut parsed = url::Url::parse(page_url).ok()?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("www.canlii.org") || parsed.port().is_some()
        || !parsed.username().is_empty() || !parsed.password().unwrap_or("").is_empty()
        || !parsed.query().unwrap_or("").is_empty() || !parsed.fragment().unwrap_or("").is_empty() { return None; }
    let path = parsed.path();
    let captures = crate::text::re_static!(
        r"^/(?:en|fr)/(?:[A-Za-z0-9-]+/){1,2}doc/(\d{4})/([a-z0-9-]+)/([a-z0-9-]+)\.html$"
    ).captures(path)?;
    if captures[2] != captures[3] || !captures[2].starts_with(&captures[1]) { return None; }
    let path = format!("{}.pdf", &path[..path.len() - ".html".len()]);
    parsed.set_path(&path);
    Some(parsed.into())
}

/// Whether a publisher's page may print a legal reference inside the text it quotes.
pub fn publisher_annotates_legal_references(address: &str) -> bool {
    local_url(address).is_ok_and(|url| matches!(url.host_str(), Some("www.bclaws.gov.bc.ca" | "decisions.scc-csc.ca")))
}

/// Whether a publisher's page may print a passage again where the document holds it once.
pub fn publisher_may_repeat_passages(address: &str) -> bool { local_url(address).is_ok_and(|url| on_canlii_org(&url)) }

/// Whether a publisher's page prints a section's number against its first word with nothing between.
pub fn publisher_glues_section_labels(address: &str) -> bool {
    local_url(address).is_ok_and(|url| matches!(url.host_str(), Some("laws.gnb.ca")))
}

/// A2AJ Law Web's reader of a document (`https://law.a2aj.ca/document?citation=…&doc_type=…`), which draws the
/// A2AJ text itself.
pub fn law_web_document(citation: &str, doc_type: &str) -> String {
    let mut url = url::Url::parse("https://law.a2aj.ca/document").unwrap();
    url.query_pairs_mut().append_pair("citation", citation).append_pair("doc_type", doc_type);
    url.into()
}

/// True for Decisia (Lexum Norma) decision pages (`.../item/N/index.do`).
pub fn is_decisia_document(url: &url::Url) -> bool {
    url.host_str().is_some_and(|host| {
        crate::text::re_static!(r"(?i)^(?:decisions?\.[A-Za-z0-9_-]+\.(?:gc\.)?ca|decisia\.lexum\.com|coadecisions\.ontariocourts\.ca)$").is_match(host)
    }) && crate::text::re_static!(r"(?i)/item/[0-9]+/index\.do$").is_match(url.path())
}

/// A Decisia decision's page as its index (https on its default port), its query and fragment dropped; none for any
/// other address.
pub fn decisia_index(address: &str) -> Option<String> {
    let mut url = url::Url::parse(address.trim()).ok()?;
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty() || !is_decisia_document(&url) {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url.into())
}

/// Decisia decision PDF link (`document.do` on same origin) and whether PDF-only.
pub fn decisia_pdf(markup: &str, index: &str) -> Option<(String, bool)> {
    let base = url::Url::parse(index).ok()?;
    let attr_re = crate::text::re_static!(r#"(?i)\b([a-z:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))"#);
    let attr = |attrs: &str, wanted: &str| -> Option<String> {
        attr_re.captures_iter(attrs).find(|cap| cap[1].eq_ignore_ascii_case(wanted))
            .and_then(|cap| cap.get(2).or(cap.get(3)).or(cap.get(4))).map(|m| m.as_str().to_owned())
    };
    let (mut pdf_only, mut documents) = (None, None);
    let mut active: Option<(bool, String, usize)> = None;
    for tag in crate::text::re_static!(r"(?is)<(/?)([a-z][a-z0-9:-]*)\b([^>]*)>").captures_iter(markup) {
        let (closing, name, attrs) = (!tag[1].is_empty(), tag[2].to_ascii_lowercase(), &tag[3]);
        if let Some((is_pdf_only, ref container, ref mut depth)) = active {
            if name == *container {
                if closing { *depth -= 1; if *depth == 0 { active = None; } }
                else if !attrs.trim_end().ends_with('/') { *depth += 1; }
            }
            if !closing && name == "a" {
                if let Some(url) = attr(attrs, "href").and_then(|h| base.join(&h.trim().replace("&amp;", "&")).ok())
                    .filter(|u| u.origin() == base.origin() && u.path().to_ascii_lowercase().ends_with("/document.do"))
                {
                    let target = if is_pdf_only { &mut pdf_only } else { &mut documents };
                    if target.is_none() { *target = Some(url.to_string()); if is_pdf_only { break; } }
                }
            }
        } else if !closing && !attrs.trim_end().ends_with('/') {
            let has_cls = |want| attr(attrs, "class").is_some_and(|c| c.split_whitespace().any(|t| t == want));
            let is_pdf_only = attr(attrs, "id").as_deref() == Some("decisia-decision-pdf-only") || has_cls("decisia-decision-pdf-only");
            let is_docs = matches!(name.as_str(), "li" | "div") && has_cls("documents");
            if is_pdf_only || (documents.is_none() && is_docs) { active = Some((is_pdf_only, name, 1)); }
        }
    }
    pdf_only.map(|url| (url, true)).or_else(|| documents.map(|url| (url, false)))
}

/// Rewrite machine-readable statute URLs (BC Laws XML, Justice Laws XML, Ontario e-Laws API) to HTML pages.
pub(super) fn statute_page(url: &mut url::Url) {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let path = url.path().to_owned();
    if (host == "bclaws.gov.bc.ca" || host.ends_with(".bclaws.gov.bc.ca")) && path.ends_with("/xml") {
        url.set_path(&path[..path.len() - "/xml".len()]);
    } else if host == "laws-lois.justice.gc.ca" {
        if let Some(found) = crate::text::re_static!(r"(?i)^/(eng|fra)/XML/([^/]+)\.xml$").captures(&path) {
            let language = found[1].to_ascii_lowercase();
            let id = &found[2];
            // A regulation's id opens with its federal series (`SOR-2002-227`, `C.R.C.,_c._870`), an act's with a letter.
            let surface = id.split(['-', ',', '_']).next().unwrap_or_default();
            let regulation = crate::registry::registry().series_candidates(surface).iter()
                .any(|series| series.jurisdiction() == "ca" && series.kind() == crate::registry::SeriesKind::Regulations);
            let collection = match (language.as_str(), regulation) {
                ("fra", true) => "reglements", ("fra", false) => "lois",
                (_, true) => "regulations", (_, false) => "acts",
            };
            url.set_path(&format!("/{language}/{collection}/{id}/FullText.html"));
        }
    } else if host == "ontario.ca" || host == "www.ontario.ca" {
        if let Some(found) = crate::text::re_static!(r"(?i)^/laws/api/v2/legislation/en/doc-search/(statute|regulation)/([^/]+)$").captures(&path) {
            let path = format!("/laws/{}/{}", found[1].to_ascii_lowercase(), &found[2]);
            let _ = url.set_host(Some("www.ontario.ca"));
            url.set_path(&path);
        }
    }
}

/// Provision fragment anchor ID for federal/provincial statute pages.
pub(super) fn statute_anchor(url: &url::Url, label: &str) -> Option<String> {
    let value = match label.get(..3) {
        Some(prefix) if prefix.eq_ignore_ascii_case("sec") => match label[3..].split_once("subsec") {
            Some((section, subsection)) => format!("{section}({subsection})"),
            None => label[3..].to_owned(),
        },
        _ => label.to_owned(),
    };
    let provision = crate::format::parse_locator(&value)?;
    let (root, parts) = (provision.root.as_str(), &provision.suffixes);
    let host = url.host_str()?.to_ascii_lowercase();
    let path = url.path().to_ascii_lowercase();
    let subsection = parts.first().filter(|part| part.starts_with(|digit: char| digit.is_ascii_digit())
        && part.chars().all(|digit| digit.is_ascii_digit() || digit == '.'));
    match host.as_str() {
        "laws-lois.justice.gc.ca" => (path.starts_with("/eng/") && path.ends_with("/fulltext.html"))
            .then(|| format!("s-{root}")),
        "www.bclaws.gov.bc.ca" => path.starts_with("/civix/document/id/complete/statreg/").then(|| format!("section{root}")),
        "web2.gov.mb.ca" => (path.starts_with("/laws/statutes/") || path.starts_with("/laws/regs/"))
            .then(|| subsection.map_or_else(|| root.to_owned(), |part| format!("{root}({part})"))),
        "laws.gnb.ca" => path.starts_with("/en/document/").then(|| {
            let mut anchor = format!("se:{}", root.replace('.', "_"));
            let mut levels = ["p1", "p2", "c1"].into_iter();
            for (index, part) in parts.iter().enumerate() {
                let level = if index == 0 && subsection.is_some() { Some("ss") } else { levels.next() };
                match level {
                    Some(level) if part.chars().all(|character| character.is_ascii_alphanumeric() || character == '.') =>
                        anchor.push_str(&format!("-{level}:{}", part.replace('.', "_"))),
                    _ => break,
                }
            }
            anchor
        }),
        "www.assembly.nl.ca" => path.starts_with("/legislation/sr/")
            .then(|| if root.contains('.') { root.replace('.', "_") } else { format!("{root}_") }),
        _ => None,
    }
}

/// Anchor a CanLII decision/statute URL at its first paragraph or section pinpoint.
pub fn canlii_pinpoint_url(page_url: &str, pinpoints: &[String]) -> String {
    let first = pinpoints.first().map_or("", String::as_str);
    let Ok(mut url) = url::Url::parse(page_url) else { return page_url.to_owned() };
    if !on_canlii_org(&url) || !url.fragment().unwrap_or("").is_empty() || url.path().to_lowercase().ends_with(".pdf")
        || !(first.starts_with("par") || first.starts_with("sec")) { return page_url.to_owned(); }
    let Some(anchor) = source_anchor_within(page_url, if first.starts_with("par") { "paragraph" } else { "section" }, first, None)
        else { return page_url.to_owned() };
    url.set_fragment(Some(&anchor));
    url.into()
}

/// A CanLII PDF link as its page, its anchor kept, unless the anchor names a PDF page (paragraph
/// and section anchors are the page's): alr_quote_verifier.py `_canlii_pdf_to_html_sibling`.
pub fn canlii_pdf_page(link: &str) -> String {
    let (base, anchor) = link.split_once('#').map_or((link, None), |(base, anchor)| (base, Some(anchor)));
    let canlii = url::Url::parse(base).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && on_canlii_org(&url));
    match html_sibling(base) {
        Some(page) if canlii && !super::pdf_page_anchor(anchor.unwrap_or("")) =>
            format!("{page}{}", anchor.map(|anchor| format!("#{anchor}")).unwrap_or_default()),
        _ => link.to_owned(),
    }
}

/// The paragraph or section anchor a link opens at ("par12" of `…#par12`, "sec6subsec1" of `…#sec6subsec1:~:text=…`):
/// the anchor's text up to a text fragment, a query or another anchor. None for a link without one.
pub fn passage_anchor(link: &str) -> Option<String> {
    crate::text::re_static!(r"#((?:par|sec)[^:&#?]*)").captures(link).map(|found| found[1].to_owned())
}

/// A link without its text fragment (`:~:text=…`, with the `#` before it); its paragraph, section or page anchor stays.
pub fn without_text_fragment(link: &str) -> String {
    crate::text::re_static!(r"#?:~:text=[^\n\r\u{2028}\u{2029}]*$").replace(link, "").into_owned()
}

/// True when two links open the same page ignoring anchors (and CanLII law version / PDF sibling).
pub fn same_page(left: &str, right: &str) -> bool {
    let identity = |link: &str| {
        let link = canlii_pdf_page(link);
        match url::Url::parse(&link) {
            Ok(url) => {
                let site = url.host_str().unwrap_or("").to_lowercase();
                let site = site.strip_prefix("www.").unwrap_or(&site).to_owned();
                let page = canlii_law_page(&link).map_or_else(|| url.path().to_owned(),
                    |law| format!("{}/laws/{}", law.jurisdiction, law.id));
                (site, page)
            }
            Err(_) => (String::new(), link),
        }
    };
    identity(left) == identity(right)
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(super) fn warm() { crate::warm_statics!(SCR, URL, PARAGRAPH); }

/// CanLII pages resolved for a full citation (decision or consolidated/enacted legislation).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct CanliiPage {
    pub court: Option<String>,
    pub legislation: bool,
    pub en: Option<String>,
    pub fr: Option<String>,
    pub consolidated_en: Option<String>,
    pub consolidated_fr: Option<String>,
}

impl CanliiPage {
    /// The page in `language` ("en", "fr"); with `consolidated`, a statute's consolidation.
    pub fn page(&self, language: &str, consolidated: bool) -> Option<&str> {
        let french = language.starts_with("fr");
        match (consolidated, french) {
            (false, false) => self.en.as_deref(), (false, true) => self.fr.as_deref(),
            (true, false) => self.consolidated_en.as_deref(), (true, true) => self.consolidated_fr.as_deref(),
        }
    }
}

pub fn canlii_page(citation: &Citation) -> Option<CanliiPage> {
    use crate::model::Authority;
    if citation.form != Form::Full { return None; }
    let (canlii, legislation) = (|language| url(citation, language).filter(|p| is_canlii_url(p)),
        matches!(citation.authority, Authority::Statute | Authority::Regulation | Authority::Constitution));
    let cons = if legislation { canlii_consolidated_legislation(citation) }
        else if matches!(citation.format, Some(Format::Neutral | Format::CanLii)) { None } else { return None };
    let court = (!legislation).then(|| citation.court.as_ref().map(|w| w.text.to_uppercase())).flatten();
    let page = CanliiPage { court, legislation, en: canlii(Language::En), fr: canlii(Language::Fr),
        consolidated_en: cons.clone(), consolidated_fr: cons };
    let any = page.en.is_some() || page.fr.is_some() || page.consolidated_en.is_some() || page.consolidated_fr.is_some();
    any.then_some(page)
}

/// The first of `pages` that is a decision's of `court` (any where none is given, none where the court is not routed
/// to CanLII), in `language`.
pub fn decision_canlii_page<'a>(pages: impl IntoIterator<Item = &'a CanliiPage>, language: &str, court: Option<&str>) -> Option<String> {
    let court = court.map(|court| court.trim().to_uppercase());
    if court.as_deref().is_some_and(|court| registry::registry().canlii_route(court).is_none()) { return None; }
    pages.into_iter().filter(|page| !page.legislation && (court.is_none() || page.court == court))
        .find_map(|page| page.page(language, false).map(str::to_owned))
}

/// The first of `pages` that is a statute's or regulation's, in `language`, as consolidated where `consolidated`.
pub fn legislation_canlii_page<'a>(pages: impl IntoIterator<Item = &'a CanliiPage>, language: &str, consolidated: bool) -> Option<String> {
    pages.into_iter().filter(|page| page.legislation).find_map(|page| page.page(language, consolidated).map(str::to_owned))
}
/// The CanLII pages of the full citations `text` holds, in order ([`canlii_page`]).
pub fn canlii_pages(text: &str) -> Vec<CanliiPage> {
    let opts = crate::Options { resolve: false, parallel: false, ..Default::default() };
    let pages: Vec<_> = crate::extract(text, &opts).iter().filter_map(canlii_page).collect();
    if !pages.is_empty() { return pages; }
    let key = crate::key::key_for_text(text).unwrap_or_default();
    let doc = match key.split_once(':').map_or(key.as_str(), |(_, k)| k) {
        crate::key::CHARTER_KEY => "Canada Act 1982 (UK), 1982, c 11",
        crate::key::CONSTITUTION_1867_KEY => "30 & 31 Vict, c 3",
        _ => return pages,
    };
    let Some(id) = registry::registry().constitutional_document(doc) else { return pages };
    let p = Some(canlii_law_address("ca", id, "stat", false));
    vec![CanliiPage { court: None, legislation: true, en: p.clone(), fr: p.clone(), consolidated_en: p.clone(), consolidated_fr: p }]
}