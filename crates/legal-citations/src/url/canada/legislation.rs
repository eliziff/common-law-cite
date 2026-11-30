use super::super::*;
use super::{canlii_citation_key, is_canlii_url};
use crate::key;
use crate::text::four_digit_year;
use legal_text::fold;
use unicode_normalization::UnicodeNormalization;

/// The statute or regulation a CanLII legislation page is of, at any version
/// (`/en/on/laws/stat/rso-1990-c-c43/latest/…`).
#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct CanliiLawPage {
    pub language: String,
    /// CanLII's jurisdiction segment: `ca`, `on`, `bc`, ….
    pub jurisdiction: String,
    /// `stat`, `astat`, `regu`, ….
    pub kind: String,
    /// The statute's or regulation's id: `rso-1990-c-c43`.
    pub id: String,
}

pub fn canlii_law_page(page_url: &str) -> Option<CanliiLawPage> {
    static LAW: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^/(en|fr)/([a-z]+)/(?:laws|legis)/([a-z]+)/([^/]+)/").unwrap());
    if !is_canlii_url(page_url) {
        return None;
    }
    let url = url::Url::parse(page_url).ok()?;
    let law = LAW.captures(url.path())?;
    // The French interface names the kinds in French (lois, loisa, regl).
    let kind = match &law[3] { "lois" => "stat", "loisa" => "astat", "regl" => "regu", kind => kind };
    // An id as CanLII writes it, not as an address escapes it (`c-c%E2%80%9113.2` is `c-c\u{2011}13.2`).
    let id = law[4].as_bytes();
    let mut bytes = Vec::with_capacity(id.len());
    let mut at = 0;
    while at < id.len() {
        let hex = |at: usize| id.get(at).and_then(|byte| (*byte as char).to_digit(16));
        match (id[at], hex(at + 1), hex(at + 2)) {
            (b'%', Some(high), Some(low)) => { bytes.push((high * 16 + low) as u8); at += 3; }
            (byte, _, _) => { bytes.push(byte); at += 1; }
        }
    }
    Some(CanliiLawPage { language: law[1].to_owned(), jurisdiction: law[2].to_owned(), kind: kind.to_owned(),
        id: String::from_utf8_lossy(&bytes).into_owned() })
}

// ---------------------------------------------------------------------------
// Legislation

/// The CanLII id and path segment (`stat`, `astat`, `regu`) of a statute or
/// regulation whose registry series CanLII publishes; its French page's id (the citation written in French slugged,
/// `lrc-1985-c-c-46`) where `french`.
fn canlii_legislation_id(citation: &Citation, french: bool) -> Option<(String, String, &'static str)> {
    let fields = &citation.fields;
    let series = key::selected_series(citation, registry::registry(), fields.series.as_deref()?)?;
    let route = series.canlii()?;
    // A regulation is in CanLII's regulations whatever its series' own database (CQLR c C-26, r 1); a series'
    // database's last letter names its kind (`ons`, `ona`, `onr`, `qch`).
    let path = if citation.format == Some(Format::RegulationSeries) { "regu" } else { match route.database().as_bytes().last() {
        Some(b's') => "stat",
        Some(b'a') => "astat",
        Some(b'r') => "regu",
        Some(b'h') => "hstat",
        _ => return None,
    } };
    let year = fields.year.as_deref().unwrap_or("");
    let path = match path {
        // A series CanLII files statutes' schedules among its regulations (Newfoundland and Labrador's).
        _ if fields.schedule.is_some() && route.schedules() == Some("regu") => "regu",
        "astat" if fields.schedule.is_some() || route.as_enacted_from().is_some_and(|from| year < from) => "stat",
        "stat" if route.historical_before().is_some_and(|before| !year.is_empty() && year < before) => "hstat",
        path => path,
    };
    // CanLII files some series under another's name (SOR (NT) under SOR); a French page by its French name.
    let series_id = match fields.series.as_deref() {
        Some(written) if french => canlii_slug(written),
        _ => canlii_slug(route.series().unwrap_or_else(|| series.abbreviation())),
    };
    let id = match citation.format? {
        Format::StatuteVolume => {
            let chapter = chapter_value(fields.chapter.as_deref()?)?;
            // Ontario's 1990 consolidation numbers a chapter with a dot (c D.16, id d16); it is often written c D-16.
            let chapter = if series_id == "rso" && fields.year.as_deref() == Some("1990") {
                chapter.replace('-', ".")
            } else { chapter };
            // A revision whose own chapters are lettered numbers its one supplement's (RSA 1980, c 1 is its Supp's).
            let chapter = match route.numbered_supplement() {
                Some(year) if fields.year.as_deref() == Some(year) && fields.volume.is_none()
                    && chapter.chars().all(|character| character.is_ascii_digit()) => format!("{chapter} (Supp)"),
                _ => chapter,
            };
            let mut id = match fields.volume.as_deref().or(fields.year.as_deref()) {
                Some(volume) => format!("{series_id}-{}-c-{}", canlii_slug(volume), canlii_slug(&chapter)),
                None => format!("{series_id}-c-{}", canlii_slug(&chapter)),
            };
            if let Some(schedule) = fields.schedule.as_deref() {
                id.push_str("-sch");
                if !schedule.is_empty() {
                    id = format!("{id}-{}", canlii_slug(schedule));
                }
            }
            id
        }
        Format::RegulationSeries => {
            let regulation = fields.regulation.as_deref();
            if series_id == "goq" {
                // A regulation by its Gazette officielle page: 2005 GOQ 2, 1581 [2].
                format!("{}-goq-{}", fields.year.as_deref()?, canlii_slug(regulation?))
            } else if let Some(chapter) = fields.chapter.as_deref() {
                // A chapter's regulation: CQLR c T-15.01, r 4; RRQ 1981, c M-20, r 1; RRS c E-9.1 Reg 2.
                let chapter = canlii_slug(&chapter_value(chapter)?);
                // The revision's year written in the citation (RRQ 1981), never a date after it (CQLR c C-26, r 1 (2015)).
                let year = fields.year.as_deref().filter(|year| citation.span.text.contains(year))
                    .map(|year| format!("-{year}")).unwrap_or_default();
                let label = if series_id == "rrs" { "reg" } else { "r" };
                match regulation {
                    Some(regulation) => format!("{series_id}{year}-c-{chapter}-{label}-{}", canlii_slug(regulation)),
                    None => format!("{series_id}{year}-c-{chapter}"),
                }
            } else if let (Some(year), Some(number)) = (fields.year.as_deref().filter(|year| citation.span.text.contains(year)),
                regulation.filter(|number| !number.contains(['/', '-'])))
            {
                // A revision's regulation: RRO 1990, Reg 194.
                format!("{series_id}-{year}-reg-{}", canlii_slug(number))
            } else {
                // A numbered regulation in its written order (NB Reg 2009-140, NWT Reg 085-95, YOIC 2020/68), the year
                // after a slash written as CanLII writes the series' years (Alta Reg 115/93 -> alta-reg-115-1993).
                let written = regulation?;
                let written = match written.split_once('/') {
                    Some((number, after)) => {
                        let digits = after.find(|character: char| !character.is_ascii_digit()).unwrap_or(after.len());
                        format!("{number}/{}{}", canlii_year(&after[..digits], route.year())?, &after[digits..])
                    }
                    None => written.to_owned(),
                };
                format!("{series_id}-{}", canlii_slug(&written))
            }
        }
        _ => return None,
    };
    if id.is_empty() || id.contains("--") {
        return None;
    }
    Some((route.jurisdiction().to_owned(), id, path))
}

/// CanLII's id for a citation as CanLII writes it: accents folded, lowercased, parentheses, brackets, commas and
/// apostrophes dropped, a dot closing a letter dropped (`c A.1` -> `c-a1`, `Reg.` -> `reg`), a non-breaking hyphen
/// kept, and every other mark a dash, a run of spaces one (`SS 1980-81, c E-0.02` -> `ss-1980-81-c-e-0.02`, `30 & 31
/// Vict` -> `30---31-vict`).
pub fn canlii_slug(citation: &str) -> String {
    let characters = citation.nfd().filter(|character| !unicode_normalization::char::is_combining_mark(*character))
        .flat_map(char::to_lowercase).filter(|character| !"()[],'\u{2019}".contains(*character)).collect::<Vec<_>>();
    let mut id = String::with_capacity(characters.len());
    for (at, &character) in characters.iter().enumerate() {
        let closes_letter = character == '.' && at > 0 && characters[at - 1].is_alphabetic();
        if character.is_alphanumeric() || character == '\u{2011}' || character == '.' && !closes_letter {
            id.push(character);
        } else if character.is_whitespace() {
            // A run of spaces is one separator; each other mark is its own (`30 & 31 Vict` -> `30---31-vict`).
            if !characters[..at].last().is_some_and(|previous| previous.is_whitespace()) {
                id.push('-');
            }
        } else if !closes_letter {
            id.push('-');
        }
    }
    id.trim_matches(['-', '.']).to_owned()
}

/// A regulation's year (`93`, `1993`) as CanLII writes it for a series: `four` digits, `two`, as `written`, or by
/// default two before 2000 and four from 2000.
/// Two digits up to 30 are this century's: CanLII's regulations written so reach back to the 1930s.
pub(super) fn canlii_year(year: &str, form: Option<&str>) -> Option<String> {
    if form == Some("written") {
        return Some(year.to_owned());
    }
    let full = match year.len() {
        2 => format!("{}{year}", if year <= "30" { "20" } else { "19" }),
        4 => year.to_owned(),
        _ => return None,
    };
    Some(match form {
        Some("four") => full,
        Some("two") => full[2..].to_owned(),
        _ if full.as_str() < "2000" => full[2..].to_owned(),
        _ => full,
    })
}

/// `(year as written, number)` of a numbered regulation.
fn regulation_parts(citation: &Citation) -> Option<(String, String)> {
    let fields = &citation.fields;
    let written = fields.regulation.as_deref().or(fields.number.as_deref())?.trim();
    let digits = |part: &str| !part.is_empty() && part.chars().all(|character| character.is_ascii_digit());
    if let Some((number, year)) = written.split_once('/') {
        if digits(number.trim()) && digits(year.trim()) {
            return Some((year.trim().to_owned(), number.trim().to_owned()));
        }
    }
    if let Some((year, number)) = written.split_once('-') {
        if digits(year.trim()) && digits(number.trim()) {
            return Some((year.trim().to_owned(), number.trim().to_owned()));
        }
    }
    let year = fields.year.as_deref()?.trim();
    (digits(written) && digits(year)).then(|| (year.to_owned(), written.to_owned()))
}

/// The CanLII page of a statute or regulation whose series CanLII publishes:
/// `https://www.canlii.org/en/ca/laws/stat/rsc-1985-c-c-46/latest/rsc-1985-c-c-46.html`.
pub fn canlii_legislation(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full {
        return None;
    }
    let (jurisdiction, id, path, french) = canlii_legislation_page(citation)?;
    Some(canlii_law_address(&jurisdiction, &id, path, french))
}

/// The CanLII page of a consolidated statute's own citation, as an A2AJ legislation record carries it: an annual act at
/// its consolidation (`/stat/`), not as enacted, and the sections after its chapter part of what it is (`SC 2018, c 27,
/// s 675` is the act that section enacted, `sc-2018-c-27-s-675`).
pub fn canlii_consolidated_legislation(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full {
        return None;
    }
    let (jurisdiction, id, path, french) = canlii_legislation_page(citation)?;
    let path = if path == "astat" { "stat" } else { path };
    let after = citation.full_span.text.get(citation.span.end.saturating_sub(citation.full_span.start)..)
        .filter(|_| citation.format == Some(Format::StatuteVolume)).unwrap_or("");
    let id = match canlii_slug(after) {
        sections if sections.is_empty() => id,
        sections => format!("{id}-{sections}"),
    };
    Some(canlii_law_address(&jurisdiction, &id, path, french))
}

/// The CanLII page of an imperial statute CanLII's constitutional collection holds, which the citation names by its
/// regnal year or its United Kingdom citation (`30 & 31 Vict, c 3`; `… Schedule B to the Canada Act 1982 (UK), 1982,
/// c 11`).
pub fn canlii_constitutional_page(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || citation.fields.series.is_some() {
        return None;
    }
    let written = canlii_citation_key(&citation.full_span.text);
    registry::registry().constitutional_documents().find_map(|(document, id)| {
        let key = canlii_citation_key(document);
        written.match_indices(&key).any(|(at, _)| (at == 0 || written[..at].ends_with('-'))
            && written[at + key.len()..].chars().next().is_none_or(|next| next == '-')).then_some(id)
    }).map(|id| canlii_law_address("ca", id, "stat", false))
}

/// A citation's CanLII page: its French page where it is written in French (`LRC 1985, c C-46`, `RLRQ c C-12`,
/// `DORS/98-106` are not the series' English names), as a decision cited by its French neutral identifier is; else
/// its English page. CanLII's French interface holds no historical statutes, which stay on the English page.
fn canlii_legislation_page(citation: &Citation) -> Option<(String, String, &'static str, bool)> {
    let french = citation.language.as_deref() == Some("fr") && citation.fields.series.as_deref().is_some_and(|written|
        key::selected_series(citation, registry::registry(), written).is_some_and(|series| fold(written) != fold(series.abbreviation())));
    match canlii_legislation_id(citation, french)? {
        (_, _, "hstat") if french => canlii_legislation_id(citation, false).map(|(j, id, path)| (j, id, path, false)),
        (jurisdiction, id, path) => Some((jurisdiction, id, path, french)),
    }
}

/// CanLII's address of a statute or regulation page: the English interface's (`/en/on/laws/stat/…/latest/`), whatever
/// the reader's language, which CanLII has for every statute; or, for a citation written in French, the French
/// interface's (`/fr/on/legis/lois/lro-1990-c-c43/derniere/`), which names the kinds in French.
pub(super) fn canlii_law_address(jurisdiction: &str, id: &str, path: &str, french: bool) -> String {
    if french {
        let kind = match path { "stat" => "lois", "astat" => "loisa", _ => "regl" };
        format!("https://www.canlii.org/fr/{jurisdiction}/legis/{kind}/{id}/derniere/{id}.html")
    } else {
        format!("https://www.canlii.org/en/{jurisdiction}/laws/{path}/{id}/latest/{id}.html")
    }
}

/// A law Justice Laws publishes that no consolidated act holds, as its key ([`crate::key`]) names it: a Constitution Act
/// (`constitution`, its title) or an annual statute of Canada (`citation`, `SC 2021, c 2`); its page and official PDF.
pub struct JusticeLawsLaw {
    pub constitution: Option<&'static str>,
    pub citation: String,
    pub url: String,
    pub pdf_url: String,
}

pub fn justice_laws_unconsolidated(key: &str, language: Language) -> Option<JusticeLawsLaw> {
    const BASE: &str = "https://laws-lois.justice.gc.ca";
    let french = language == Language::Fr;
    let key = key.split_once(':').filter(|(version, _)| version.bytes().all(|b| b.is_ascii_digit())).map_or(key, |(_, key)| key);
    let constitution = match key {
        crate::key::CHARTER_KEY => Some("Constitution Act, 1982"),
        crate::key::CONSTITUTION_1867_KEY => Some("Constitution Act, 1867"),
        _ => None,
    };
    if let Some(title) = constitution {
        return Some(JusticeLawsLaw { constitution, citation: title.to_owned(), url: format!("{BASE}/{}/Const/", if french { "fra" } else { "eng" }),
            pdf_url: format!("{BASE}/PDF/Const_TRD.pdf") });
    }
    let ["statute", "ca", "sc", year, chapter] = key.split(':').collect::<Vec<_>>()[..] else { return None };
    let digits = |value: &str, lengths: std::ops::RangeInclusive<usize>| lengths.contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit());
    (digits(year, 4..=4) && digits(chapter, 1..=3)).then(|| JusticeLawsLaw { constitution: None, citation: format!("SC {year}, c {chapter}"),
        url: if french { format!("{BASE}/fra/LoisAnnuelles/{year}_{chapter}/") } else { format!("{BASE}/eng/AnnualStatutes/{year}_{chapter}/") },
        pdf_url: format!("{BASE}/PDF/{year}_{chapter}.pdf") })
}

/// Justice Laws for RSC 1985 acts (`/eng/acts/C-46/`), SOR, SI and CRC regulations (`/eng/regulations/SOR-2002-227/`,
/// `/eng/regulations/C.R.C.,_c._870/`), and the laws no consolidated act holds ([`justice_laws_unconsolidated`]).
pub fn justice_laws(citation: &Citation, language: Language) -> Option<String> {
    if citation.form != Form::Full {
        return None;
    }
    if let Some(law) = citation.key.as_deref().and_then(|key| justice_laws_unconsolidated(key, language)) {
        return Some(law.url);
    }
    static ACT_CHAPTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z]-\d+(?:\.\d+)?$").unwrap());
    let fields = &citation.fields;
    let series = key::selected_series(citation, registry::registry(), fields.series.as_deref()?)?.id();
    let base = "https://laws-lois.justice.gc.ca";
    let french = language == Language::Fr;
    match citation.format? {
        Format::StatuteVolume if series == "rsc" => {
            if four_digit_year(fields.year.as_deref()?)? != "1985" {
                return None;
            }
            let chapter = chapter_value(fields.chapter.as_deref()?)?;
            if !ACT_CHAPTER.is_match(&chapter) {
                return None;
            }
            let chapter = chapter.to_uppercase();
            Some(if french {
                format!("{base}/fra/lois/{chapter}/")
            } else {
                format!("{base}/eng/acts/{chapter}/")
            })
        }
        Format::RegulationSeries => match series {
            "crc" => {
                let chapter = chapter_value(fields.chapter.as_deref().or(fields.regulation.as_deref())?)?;
                if !chapter.chars().all(|character| character.is_ascii_digit()) {
                    return None;
                }
                Some(if french {
                    format!("{base}/fra/reglements/C.R.C.,_ch._{chapter}/")
                } else {
                    format!("{base}/eng/regulations/C.R.C.,_c._{chapter}/")
                })
            }
            "sor" | "si" => {
                let (year, number) = regulation_parts(citation)?;
                if !matches!(year.len(), 2 | 4) {
                    return None;
                }
                let prefix = match (series == "sor", french) {
                    (true, false) => "SOR",
                    (true, true) => "DORS",
                    (false, false) => "SI",
                    (false, true) => "TR",
                };
                Some(if french {
                    format!("{base}/fra/reglements/{prefix}-{year}-{number}/")
                } else {
                    format!("{base}/eng/regulations/{prefix}-{year}-{number}/")
                })
            }
            _ => None,
        },
        _ => None,
    }
}

