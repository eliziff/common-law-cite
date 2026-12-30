//! Render citations, pinpoints, short forms, and case names in McGill and other guide styles (EN/FR).
use crate::model::{Authority, Citation, Format, Pinpoint, PinpointKind};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Language { #[default] En, Fr }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Style { pub language: Language, pub range_dash: &'static str, pub guide: crate::CitationStyle }
impl Default for Style {
    fn default() -> Self { Self { language: Language::En, range_dash: "-", guide: crate::CitationStyle::Mcgill } }
}
pub(crate) struct Locator { pub(crate) root: String, root_parts: Vec<u64>, pub(crate) suffixes: Vec<String> }
/// Parse `7(2)(a)` into root `7` and suffixes `["2", "a"]`; roman numerals return `None`.
pub(crate) fn parse_locator(value: &str) -> Option<Locator> {
    let raw = crate::text::normalize_javascript_whitespace(value);
    let root_end = raw.char_indices().find(|&(pos, ch)| !(ch.is_ascii_digit()
        || (ch == '.' && pos > 0 && raw[pos + 1..].starts_with(|n: char| n.is_ascii_digit())))).map_or(raw.len(), |(p, _)| p);
    let root = &raw[..root_end];
    if root.is_empty() || !root.starts_with(|c: char| c.is_ascii_digit()) { return None; }
    let (mut suffixes, mut tail) = (Vec::new(), &raw[root_end..]);
    while !tail.is_empty() {
        let inner = tail.strip_prefix('(')?; let close = inner.find(')')?;
        if close == 0 || inner[..close].contains('(') { return None; }
        suffixes.push(inner[..close].to_owned()); tail = &inner[close + 1..];
    }
    Some(Locator { root: root.to_owned(), root_parts: root.split('.').map(|p| p.parse().unwrap_or(0)).collect(), suffixes })
}
fn roman_number(value: &str) -> Option<u32> {
    let lower = value.to_lowercase();
    if lower.is_empty() || !lower.bytes().all(|b| b"ivxlc".contains(&b)) { return None; }
    let d = |b: u8| match b { b'i' => 1i64, b'v' => 5, b'x' => 10, b'l' => 50, _ => 100 };
    let b = lower.as_bytes();
    u32::try_from(b.iter().enumerate().map(|(i, &c)| if b.get(i + 1).is_some_and(|&n| d(c) < d(n)) { -d(c) } else { d(c) }).sum::<i64>()).ok()
}
fn alphabet_number(value: &str) -> Option<u32> {
    let lower = value.to_lowercase();
    if lower.is_empty() || !lower.bytes().all(|b| b.is_ascii_lowercase()) { return None; }
    lower.bytes().try_fold(0u32, |t, b| t.checked_mul(26)?.checked_add(u32::from(b - b'a' + 1)))
}
fn consecutive_atomic(l: &str, r: &str) -> bool {
    if let (Ok(a), Ok(b)) = (l.parse::<u64>(), r.parse::<u64>()) { return b == a + 1; }
    if let (Some(a), Some(b)) = (roman_number(l), roman_number(r)) { if l.len() > 1 || r.len() > 1 { return b == a + 1; } }
    matches!((alphabet_number(l), alphabet_number(r)), (Some(a), Some(b)) if b == a + 1)
}
fn is_consecutive(left: &str, right: &str) -> bool {
    let (Some(l), Some(r)) = (parse_locator(left), parse_locator(right)) else { return false };
    if l.suffixes.is_empty() && r.suffixes.is_empty() {
        let n = l.root_parts.len();
        return n == r.root_parts.len() && l.root_parts[..n - 1] == r.root_parts[..n - 1] && r.root_parts[n - 1] == l.root_parts[n - 1] + 1;
    }
    let n = l.suffixes.len();
    l.root == r.root && n == r.suffixes.len() && l.suffixes[..n - 1] == r.suffixes[..n - 1] && consecutive_atomic(&l.suffixes[n - 1], &r.suffixes[n - 1])
}
fn shortened_range_end(left: &str, right: &str) -> String {
    let (Some(l), Some(r)) = (parse_locator(left), parse_locator(right)) else { return right.to_owned() };
    let Some(p) = r.suffixes.len().checked_sub(1).filter(|&p| l.root == r.root && l.suffixes.len() >= p && l.suffixes[..p] == r.suffixes[..p]) else { return right.to_owned() };
    format!("({})", r.suffixes[p])
}
fn shared_root_display(prev: &str, loc: &str) -> String {
    match (parse_locator(prev), parse_locator(loc)) {
        (Some(l), Some(r)) if !l.suffixes.is_empty() && !r.suffixes.is_empty() && l.root == r.root => loc.trim()[r.root.len()..].to_owned(),
        _ => loc.to_owned(),
    }
}
struct LocatorGroup { first: String, first_display: String, last: String, last_display: String }
fn locator_groups(items: &[(String, String)]) -> Vec<LocatorGroup> {
    let (mut groups, mut start) = (Vec::new(), 0);
    while start < items.len() {
        let mut end = start;
        while end + 1 < items.len() && is_consecutive(&items[end].1, &items[end + 1].0) { end += 1; }
        let (first, last) = (&items[start].0, &items[end].1);
        groups.push(LocatorGroup {
            first: first.clone(), last: last.clone(),
            first_display: if start > 0 { shared_root_display(&items[start - 1].1, first) } else { first.clone() },
            last_display: if first != last { shortened_range_end(first, last) } else { last.clone() },
        });
        start = end + 1;
    }
    groups
}
fn display_groups(groups: &[LocatorGroup], dash: &str, bracketed: bool) -> String {
    let fmt = |s: &str| if bracketed { format!("[{s}]") } else { s.to_owned() };
    groups.iter().map(|g| { let f = fmt(&g.first_display); if g.first == g.last { f } else { format!("{f}{dash}{}", fmt(&g.last_display)) } }).collect::<Vec<_>>().join(", ")
}
pub fn collapse(items: &[(&str, Option<&str>)], dash: &str) -> String { display_groups(&locator_groups(&normalized_items(items)), dash, false) }
fn normalized_items(items: &[(&str, Option<&str>)]) -> Vec<(String, String)> {
    let mut seen = std::collections::HashSet::new();
    items.iter().filter_map(|(first, last)| {
        let first = crate::text::normalize_javascript_whitespace(first);
        let last = last.map(crate::text::normalize_javascript_whitespace).filter(|l| !l.is_empty() && *l != first);
        (!first.is_empty() && seen.insert((first.clone(), last.clone()))).then(|| (first.clone(), last.unwrap_or(first)))
    }).collect()
}
const PREFIX_TABLE: &[(PinpointKind, &str, &str, &str, &str)] = {
    use PinpointKind::*;
    &[
        (Paragraph, "at para ", "at paras ", "au para ", "aux paras "), (Page, "at ", "at ", "\u{e0} la p ", "aux pp "),
        (Section, "s ", "ss ", "art ", "arts "), (Subsection, "s ", "ss ", "art ", "arts "), (Article, "art ", "arts ", "art ", "arts "),
        (Rule, "r ", "rr ", "r ", "rr "), (Schedule, "Schedule ", "Schedules ", "annexe ", "annexes "), (Footnote, "n ", "nn ", "n ", "nn "),
        (Clause, "cl ", "cls ", "al ", "als "), (Part, "pt ", "pts ", "partie ", "parties "), (Chapter, "ch ", "ch ", "ch ", "ch "),
        (Division, "div ", "div ", "div ", "div "), (Order, "O ", "O ", "ord ", "ord "), (Regulation, "reg ", "regs ", "r\u{e8}gl ", "r\u{e8}gl "),
        (Item, "item ", "items ", "point ", "points "), (Preamble, "", "", "", ""), (Recital, "recital ", "recitals ", "consid\u{e9}rant ", "consid\u{e9}rants "),
    ]
};
fn prefix(kind: PinpointKind, plural: bool, style: Style) -> &'static str {
    use {crate::CitationStyle::*, PinpointKind::*};
    if style.language == Language::En {
        match (style.guide, kind, plural) {
            (Oscola | Aglc, Paragraph | Page, _) => return "", (Nzlsg, Paragraph, _) => return "at ",
            (Bluebook, Paragraph, false) => return "¶ ", (Bluebook, Paragraph, true) => return "¶¶ ",
            (Bluebook, Section | Subsection, false) => return "§ ", (Bluebook, Section | Subsection, true) => return "§§ ", _ => {}
        }
    }
    let &(_, en_sg, en_pl, fr_sg, fr_pl) = PREFIX_TABLE.iter().find(|r| r.0 == kind).expect("PinpointKind");
    match (style.language, plural) { (Language::En, false) => en_sg, (Language::En, true) => en_pl, (Language::Fr, false) => fr_sg, (Language::Fr, true) => fr_pl }
}
/// Formatted label for locators of one kind (e.g. `at paras 12-14`).
pub fn pinpoint(kind: PinpointKind, items: &[(&str, Option<&str>)], style: Style) -> String {
    let norm = normalized_items(items);
    if norm.is_empty() { return String::new(); }
    let bracketed = kind == PinpointKind::Paragraph && matches!(style.guide, crate::CitationStyle::Oscola | crate::CitationStyle::Aglc | crate::CitationStyle::Nzlsg);
    let collapsed = display_groups(&locator_groups(&norm), style.range_dash, bracketed);
    format!("{}{collapsed}", prefix(kind, norm.len() > 1 || norm.iter().any(|(f, l)| f != l), style))
}
/// Labels for a citation's pinpoints, one per consecutive kind run, joined by `, `.
pub fn pinpoints(pins: &[Pinpoint], style: Style) -> String {
    let (mut labels, mut start): (Vec<(PinpointKind, String)>, usize) = (Vec::new(), 0);
    while start < pins.len() {
        let kind = pins[start].kind;
        let end = pins[start + 1..].iter().position(|p| p.kind != kind).map_or(pins.len(), |d| start + 1 + d);
        let label = pinpoint(kind, &pins[start..end].iter().map(|p| (p.first.as_str(), p.last.as_deref())).collect::<Vec<_>>(), style);
        if !label.is_empty() { labels.push((kind, label)); }
        start = end;
    }
    let mut joined = String::new();
    for (i, (kind, label)) in labels.iter().enumerate() {
        if i > 0 { joined.push_str(if matches!(style.guide, crate::CitationStyle::Oscola | crate::CitationStyle::Aglc) && labels[i - 1].0 == PinpointKind::Page && *kind == PinpointKind::Paragraph { " " } else { ", " }); }
        joined.push_str(label);
    }
    joined
}
/// Attach a pinpoint label to an authority: `X at para 5`, `X, s 7`.
pub fn attach(authority: &str, label: &str) -> String {
    let label = label.trim();
    if label.is_empty() { return authority.to_owned(); }
    if authority.trim().is_empty() { return label.to_owned(); }
    format!("{}{}{label}", authority.trim_end(), if ["at ", "au ", "aux ", "\u{e0} la ", "["].iter().any(|p| label.starts_with(p)) { " " } else { ", " })
}
fn attach_oscola(base: &str, label: &str) -> String {
    if label.is_empty() { base.to_owned() } else { format!("{base}{}{label}", if label.starts_with('[') || label.starts_with(|c: char| c.is_ascii_digit()) { " " } else { ", " }) }
}
pub fn ibid(pinpoint_label: Option<&str>) -> String { ibid_in(pinpoint_label, Style::default()) }
pub fn ibid_in(pinpoint_label: Option<&str>, style: Style) -> String {
    use crate::CitationStyle::*; let label = pinpoint_label.unwrap_or_default().trim();
    match style.guide { Oscola => attach_oscola("ibid", label), Aglc => attach_oscola("Ibid", label), Bluebook => attach("Id.", label), Mcgill | Coal | Nzlsg => attach("Ibid", label) }
}
pub fn supra(short: &str, note: u32, pinpoint_label: Option<&str>) -> String { supra_in(short, note, pinpoint_label, Style::default()) }
pub fn supra_in(short: &str, note: u32, pinpoint_label: Option<&str>, style: Style) -> String {
    use crate::CitationStyle::*; let (short, label) = (short.trim(), pinpoint_label.unwrap_or_default().trim());
    match style.guide {
        Oscola | Aglc => attach_oscola(&format!("{short} (n {note})"), label), Nzlsg => attach(&format!("{short}, above n {note}"), label),
        Mcgill | Coal => attach(&format!("{short}, supra note {note}"), label),
        Bluebook => if label.is_empty() { format!("{short}, supra note {note}") } else { format!("{short}, supra note {note}, {label}") },
    }
}
crate::text::rust_entries! {
    ET_AL => "format.party.et-al", AG_BARE => "format.party.ag-bare", AG_OF => "format.party.ag-of",
    AG_LEAD => "format.party.ag-lead", PG_PAREN => "format.party.pg-paren", PG_LEAD => "format.party.pg-lead",
    ABBREVIATION => "format.party.abbreviation", MATTER_SUFFIX => "format.party.matter-suffix",
    MATTER_PREFIX => "format.party.matter-prefix", COURT_SUFFIX => "format.party.court-suffix",
}
static UPPER_INITIALS: LazyLock<legal_grammar::CompiledGrammar> = LazyLock::new(|| format_pattern("format.upper-initials"));
static SINGLE_INITIAL: LazyLock<legal_grammar::CompiledGrammar> = LazyLock::new(|| format_pattern("format.single-initial"));
static LOWER_INITIALS: LazyLock<legal_grammar::CompiledGrammar> = LazyLock::new(|| format_pattern("format.lower-initials"));
static VERSUS: LazyLock<Regex> = LazyLock::new(|| crate::text::linear("party.versus"));
/// One party in McGill form.
pub fn party(value: &str, language: Language) -> String {
    let party = crate::text::normalize_javascript_whitespace(value);
    if crate::text::crown(&party) { return "R".into(); }
    let ag = if language == Language::Fr { "PG" } else { "AG" };
    let rep_lead = |s: &str, re: &Regex, role: &str| re.replace(s, |c: &regex::Captures| format!("{} ({role}){}", c[1].trim(), c.get(2).map_or("", |r| r.as_str()))).into_owned();
    let strip_dots = |s: &str, re: &legal_grammar::CompiledGrammar| re.replace_all(s, |c: &legal_grammar::GrammarCaptures| c[1].replace('.', "")).into_owned();
    let mut party = AG_BARE.replace_all(&ET_AL.replace(&party, ""), format!("({ag})").as_str()).into_owned();
    party = rep_lead(&AG_OF.replace_all(&party, |c: &regex::Captures| format!("({ag} {})", &c[1])), &AG_LEAD, ag);
    party = rep_lead(&PG_PAREN.replace_all(&party, |c: &regex::Captures| match (c.get(1), c.get(2)) {
        (Some(a), Some(p)) => format!("(PG {} {})", a.as_str(), p.as_str()), _ => "(PG)".into(),
    }), &PG_LEAD, "PG");
    party = ABBREVIATION.replace_all(&SINGLE_INITIAL.replace_all(&strip_dots(&party, &UPPER_INITIALS), "${1}"), "$1").into_owned();
    crate::text::normalize_javascript_whitespace(&strip_dots(&party, &LOWER_INITIALS))
}
/// Style of cause in McGill form (`c` and `(PG)` in French).
pub fn case_name(style: &str, language: Language) -> String { case_name_language(style, Some(language)) }
fn case_name_language(style: &str, language: Option<Language>) -> String {
    let name = COURT_SUFFIX.replace(&crate::text::normalize_javascript_whitespace(style.trim().trim_end_matches([',', ';'])), "").into_owned();
    let lang = language.unwrap_or_default();
    if !VERSUS.is_match(&name) {
        return MATTER_SUFFIX.captures(&name).or_else(|| MATTER_PREFIX.captures(&name)).map_or_else(|| party(&name, lang), |c| format!("Re {}", party(&c[1], lang)));
    }
    let (mut output, mut start) = (String::new(), 0);
    for sep in VERSUS.find_iter(&name) {
        let vs = match language { Some(Language::Fr) => "c", Some(Language::En) => "v", None => sep.as_str().trim().trim_end_matches('.') };
        output.push_str(&format!("{} {vs} ", party(&name[start..sep.start()], lang))); start = sep.end();
    }
    output.push_str(&party(&name[start..], lang)); output
}
static JURISDICTION_NAMES: LazyLock<crate::fx::FxSet<String>> = LazyLock::new(|| {
    crate::registry::registry().jurisdictions().iter().flat_map(|j| { let n = j.name(); [Some(n.en), n.fr] }).flatten().map(legal_text::fold).collect()
});
/// Folded distinctive party words excluding Crown, offices, jurisdictions, and corporate forms.
fn distinctive_party_words(style: &str) -> Vec<String> {
    let (jurisdictions, name, mut words) = (&*JURISDICTION_NAMES, case_name_language(style, None), Vec::new());
    for party in VERSUS.split(&name) {
        let party = party.trim().trim_start_matches("Re ");
        if crate::text::crown(party) { continue; }
        let (mut plain, mut given, mut surname) = (String::with_capacity(party.len()), String::new(), String::new());
        let (mut depth, mut tokens, mut in_tok, mut all_upper) = (0i32, 0usize, false, true);
        for ch in party.chars() {
            let inside = depth > 0;
            match ch { '(' => depth += 1, ')' => depth -= 1, _ => {} }
            plain.push(if inside || ch == '(' || ch == ')' { ' ' } else { ch });
            if ch.is_alphanumeric() {
                if !in_tok { tokens += 1; in_tok = true; }
                all_upper &= ch.is_uppercase(); if inside { given.push(ch) } else { surname.push(ch) }
            } else { in_tok = false; }
        }
        if jurisdictions.contains(&legal_text::fold(&plain)) { continue; }
        let n_letters = given.chars().count() + surname.chars().count();
        if all_upper && (2..=4).contains(&n_letters) && (tokens == 1 || n_letters == tokens) {
            for word in [(given + &surname).to_lowercase(), surname.to_lowercase()] { if !words.contains(&word) { words.push(word); } }
            continue;
        }
        for word in plain.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}') {
            let word = word.strip_suffix("'s").or_else(|| word.strip_suffix("\u{2019}s")).unwrap_or(word).trim_end_matches(['\'', '\u{2019}']);
            let folded = legal_text::fold(word);
            if folded.is_empty() || !word.starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit())
                || crate::text::in_word_list("distinctive_party_generic", &folded) || jurisdictions.contains(&folded) || words.contains(&folded) { continue; }
            words.push(folded);
        }
    }
    words
}
/// Whether `written` and `other` share a distinctive party word (allowing minor typos on long words).
pub fn case_names_agree(request: &CaseNamesRequest) -> CaseNamesAgreement {
    let mut written = Vec::new();
    for w in request.written.iter().flat_map(|n| distinctive_party_words(n)) { if !written.contains(&w) { written.push(w); } }
    let other = distinctive_party_words(&request.other);
    let agrees = written.is_empty() || other.is_empty() || written.iter().any(|w| other.iter().any(|n| same_name_word(w, n)));
    CaseNamesAgreement { agrees, written, other }
}
fn same_name_word(l: &str, r: &str) -> bool {
    if l == r { return true; }
    let allowed = match l.chars().count().min(r.chars().count()) { 0..=4 => return false, 5..=7 => 1, _ => 2 };
    l.chars().next() == r.chars().next() && crate::text::within_edit_distance(l, r, allowed, false)
}
#[derive(Clone, Debug, serde::Deserialize)]
pub struct CaseNamesRequest { pub written: Vec<String>, pub other: String }
#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct CaseNamesAgreement { pub agrees: bool, pub written: Vec<String>, pub other: Vec<String> }
/// Short label for back-references or tables (explicit short form, non-Crown party, observed name, or core).
pub fn short_label(citation: &Citation, language: Language) -> String {
    if let Some(e) = citation.explicit_short_name.as_deref().filter(|v| !v.trim().is_empty()) { return e.trim().to_owned(); }
    if citation.authority == Authority::Case {
        if let Some(ps) = &citation.parties {
            let (p, d) = (ps.plaintiff.as_deref().filter(|n| !n.is_empty()), ps.defendant.as_deref().filter(|n| !n.is_empty()));
            if let Some(chosen) = if p.is_some_and(crate::text::crown) { d } else { p.or(d) } { return party(chosen, language); }
        }
        if let Some(style) = citation.style.as_ref().map(|s| s.text.as_str()) {
            let name = case_name(style, language);
            let words: Vec<_> = name.split(' ').collect();
            if let Some(at) = words.iter().position(|w| matches!(*w, "v" | "c")) {
                let left = words[..at].join(" ");
                return if left == "R" { words[at + 1..].join(" ") } else { left };
            }
            return name;
        }
    }
    citation.short_name.as_deref().or(citation.style.as_ref().map(|s| s.text.as_str()))
        .map(|v| v.trim().trim_end_matches(',').trim().to_owned()).filter(|v| !v.is_empty())
        .unwrap_or_else(|| normalize_citation(&citation.span.text))
}
fn format_pattern(id: &str) -> legal_grammar::CompiledGrammar {
    legal_grammar::compile_ecmascript_backtracking_table_entry(id).unwrap_or_else(|e| panic!("{e}"))
}
/// Normalize citation core by dropping periods and `(CanLII)`.
pub fn normalize_citation(value: &str) -> String {
    static LABEL: LazyLock<legal_grammar::CompiledGrammar> = LazyLock::new(|| format_pattern("format.citation-canlii-label"));
    static PERIOD: LazyLock<legal_grammar::CompiledGrammar> = LazyLock::new(|| format_pattern("format.citation-period"));
    let norm = crate::text::normalize_javascript_whitespace(value);
    let without_label = LABEL.replace_all(&norm, " ");
    crate::text::normalize_javascript_whitespace(&PERIOD.replace_all(&without_label, "${1}"))
}
/// First reference rendered in `style.guide` form (non-case/legislation keeps written text).
///
/// ```
/// # use common_law_cite_data as _;
/// use common_law_cite::format::{full, Style};
/// let citations = common_law_cite::extract("R. v. Jordan, 2016 SCC 27 at para 5", &Default::default());
/// assert_eq!(full(&citations[0], Style::default()), "R v Jordan, 2016 SCC 27 at para 5");
/// ```
pub fn full(citation: &Citation, style: Style) -> String {
    use crate::CitationStyle::*; let norm = crate::text::normalize_javascript_whitespace;
    if citation.authority != Authority::Case && !citation.authority.is_legislation() { return norm(&citation.full_span.text); }
    let core = if style.guide == Bluebook { norm(&citation.span.text) } else {
        let normalized = normalize_citation(&citation.span.text);
        match (citation.format, citation.fields.reporter.as_deref()) {
            (Some(Format::Database), Some(s)) if s.starts_with("Carswell") => format!("{normalized} (WL Can)"),
            (Some(Format::Database), r) if citation.span.text.starts_with('[')
                && !r.is_some_and(|s| s.eq_ignore_ascii_case("eKLR"))
                && citation.jurisdiction.as_deref().is_none_or(|j| crate::text::jurisdiction_within(j, "ca")) => format!("{normalized} (QL)"),
            _ => normalized,
        }
    };
    let name = citation.style.as_ref().map(|s| s.text.trim().trim_end_matches([',', ';']).trim()).filter(|s| !s.is_empty());
    let authority = name.map_or_else(|| core.clone(), |name| {
        let is_case = citation.authority == Authority::Case;
        let rendered = if is_case && style.guide != Bluebook { case_name(name, style.language) } else { norm(name) };
        let sep = if matches!(style.guide, Oscola | Aglc | Nzlsg) && (core.starts_with('(') || (is_case && core.starts_with('['))) { " " } else { ", " };
        format!("{rendered}{sep}{core}")
    });
    let pins = pinpoints(&citation.pinpoints, style);
    if style.guide == Bluebook {
        let pins = pins.strip_prefix("at ").unwrap_or(&pins);
        return if pins.is_empty() { authority } else { format!("{authority}, {pins}") };
    }
    attach(&authority, &pins)
}
/// A journal article's parts.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
#[cfg_attr(feature = "binding-types", ts(optional_fields = nullable))]
pub struct Article {
    pub authors: Vec<String>, pub title: String, pub year: Option<String>, pub volume: Option<String>,
    pub issue: Option<String>, pub journal: Option<String>, pub first_page: Option<String>,
    #[serde(rename = "docCitation")] pub document: Option<String>,
}
/// McGill 6.1: `Author, "Title" (Year) Volume:Issue Journal FirstPage`.
pub fn article(article: &Article) -> String {
    let norm = crate::text::normalize_javascript_whitespace;
    let unit = |val: &Option<String>| val.as_deref().map(norm).filter(|s| !s.is_empty());
    let join_opt = |parts: &[Option<String>], sep: &str| parts.iter().filter_map(|p| p.as_deref()).collect::<Vec<_>>().join(sep);
    let authors: Vec<_> = article.authors.iter().map(|a| norm(a)).filter(|s| !s.is_empty()).collect();
    let byline = match authors.as_slice() {
        [] => String::new(), [one] => one.clone(), [head @ .., last] if authors.len() <= 3 => format!("{} & {last}", head.join(", ")), [first, ..] => format!("{first} et al"),
    };
    let year = unit(&article.year).map(|y| y.chars().take(4).collect::<String>());
    let volume = join_opt(&[unit(&article.volume), unit(&article.issue)], ":");
    let tail = if article.journal.as_deref().is_some_and(|j| !j.is_empty()) {
        join_opt(&[Some(volume).filter(|s| !s.is_empty()), unit(&article.journal), unit(&article.first_page)], " ")
    } else { String::new() };
    let located = if !tail.is_empty() { format!("({}) {tail}", year.as_deref().unwrap_or_default()) }
        else { join_opt(&[year.map(|y| format!("({y})")), article.document.clone().filter(|s| !s.is_empty())], ", ") };
    [byline, format!("\u{201c}{}\u{201d} {located}", norm(&article.title)).trim().to_owned()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
}
