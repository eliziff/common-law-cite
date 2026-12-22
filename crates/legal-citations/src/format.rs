//! Render citations, pinpoints, short forms, and case names in McGill and other guide styles (EN/FR).

use crate::model::{Authority, Citation, Format, Pinpoint, PinpointKind};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Language { #[default] En, Fr }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Style {
    pub language: Language,
    /// Range endpoint joiner: `-` (default) or `\u{2013}`.
    pub range_dash: &'static str,
    pub guide: crate::CitationStyle,
}

impl Default for Style {
    fn default() -> Self { Self { language: Language::En, range_dash: "-", guide: crate::CitationStyle::Mcgill } }
}


pub(crate) struct Locator {
    pub(crate) root: String,
    root_parts: Vec<u64>,
    pub(crate) suffixes: Vec<String>,
}

/// Parse `7(2)(a)` into root `7` and suffixes `["2", "a"]`; roman numerals return `None`.
pub(crate) fn parse_locator(value: &str) -> Option<Locator> {
    let raw = crate::text::normalize_javascript_whitespace(value);
    let root_end = raw.char_indices().find(|&(pos, ch)| !(ch.is_ascii_digit()
        || (ch == '.' && pos > 0 && raw[pos + 1..].starts_with(|n: char| n.is_ascii_digit()))))
        .map_or(raw.len(), |(pos, _)| pos);
    let root = &raw[..root_end];
    if root.is_empty() || !root.starts_with(|c: char| c.is_ascii_digit()) { return None; }
    let mut suffixes = Vec::new();
    let mut tail = &raw[root_end..];
    while !tail.is_empty() {
        let inner = tail.strip_prefix('(')?;
        let close = inner.find(')')?;
        if close == 0 || inner[..close].contains('(') { return None; }
        suffixes.push(inner[..close].to_owned());
        tail = &inner[close + 1..];
    }
    Some(Locator { root: root.to_owned(), root_parts: root.split('.').map(|p| p.parse().unwrap_or(0)).collect(), suffixes })
}

fn roman_number(value: &str) -> Option<u32> {
    let lower = value.to_lowercase();
    if lower.is_empty() || !lower.bytes().all(|b| b"ivxlc".contains(&b)) { return None; }
    let digit = |b: u8| match b { b'i' => 1i64, b'v' => 5, b'x' => 10, b'l' => 50, _ => 100 };
    let bytes = lower.as_bytes();
    let total: i64 = bytes.iter().enumerate().map(|(i, &b)| {
        let cur = digit(b);
        if bytes.get(i + 1).is_some_and(|&n| cur < digit(n)) { -cur } else { cur }
    }).sum();
    u32::try_from(total).ok()
}

fn alphabet_number(value: &str) -> Option<u32> {
    let lower = value.to_lowercase();
    if lower.is_empty() || !lower.bytes().all(|b| b.is_ascii_lowercase()) { return None; }
    lower.bytes().try_fold(0u32, |total, b| total.checked_mul(26)?.checked_add(u32::from(b - b'a' + 1)))
}

fn consecutive_atomic(left: &str, right: &str) -> bool {
    if let (Ok(l), Ok(r)) = (left.parse::<u64>(), right.parse::<u64>()) { return r == l + 1; }
    if let (Some(l), Some(r)) = (roman_number(left), roman_number(right)) {
        if left.len() > 1 || right.len() > 1 { return r == l + 1; }
    }
    matches!((alphabet_number(left), alphabet_number(right)), (Some(l), Some(r)) if r == l + 1)
}

fn is_consecutive(left: &str, right: &str) -> bool {
    let (Some(left), Some(right)) = (parse_locator(left), parse_locator(right)) else { return false };
    if left.suffixes.is_empty() && right.suffixes.is_empty() {
        let n = left.root_parts.len();
        return n == right.root_parts.len() && left.root_parts[..n - 1] == right.root_parts[..n - 1]
            && right.root_parts[n - 1] == left.root_parts[n - 1] + 1;
    }
    let n = left.suffixes.len();
    left.root == right.root && n == right.suffixes.len() && left.suffixes[..n - 1] == right.suffixes[..n - 1]
        && consecutive_atomic(&left.suffixes[n - 1], &right.suffixes[n - 1])
}

/// The end of a range with the shared root dropped: `7(2)`..`7(4)` → `(4)`.
fn shortened_range_end(left: &str, right: &str) -> String {
    let (Some(parsed_left), Some(parsed_right)) = (parse_locator(left), parse_locator(right))
        else { return right.to_owned() };
    if parsed_left.root != parsed_right.root || parsed_right.suffixes.is_empty() { return right.to_owned(); }
    let prefix = parsed_right.suffixes.len() - 1;
    if parsed_left.suffixes.len() < prefix || parsed_left.suffixes[..prefix] != parsed_right.suffixes[..prefix] {
        return right.to_owned();
    }
    format!("({})", parsed_right.suffixes[prefix])
}

/// A list states a shared section number once: `20(a), (b)(i)`.
fn shared_root_display(previous: &str, locator: &str) -> String {
    match (parse_locator(previous), parse_locator(locator)) {
        (Some(l), Some(r)) if !l.suffixes.is_empty() && !r.suffixes.is_empty() && l.root == r.root => {
            locator.trim()[r.root.len()..].to_owned()
        }
        _ => locator.to_owned(),
    }
}


/// Collapse locators into ranges/lists (`12, 13, 14` -> `12-14`; `7(2), 7(3)` -> `7(2)-(3)`).
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct LocatorGroup {
    pub start: usize,
    pub end: usize,
    pub first: String,
    pub first_display: String,
    pub last: String,
    pub last_display: String,
}

fn locator_groups(items: &[(String, String)]) -> Vec<LocatorGroup> {
    let mut groups = Vec::new();
    let mut start = 0;
    while start < items.len() {
        let mut end = start;
        while end + 1 < items.len() && is_consecutive(&items[end].1, &items[end + 1].0) { end += 1; }
        let (first, last) = (&items[start].0, &items[end].1);
        groups.push(LocatorGroup {
            start, end, first: first.clone(), last: last.clone(),
            first_display: if start > 0 { shared_root_display(&items[start - 1].1, first) } else { first.clone() },
            last_display: if first != last { shortened_range_end(first, last) } else { last.clone() }});
        start = end + 1;
    }
    groups
}

fn display_groups(groups: &[LocatorGroup], dash: &str, bracketed: bool) -> String {
    let fmt_one = |s: &str| if bracketed { format!("[{s}]") } else { s.to_owned() };
    groups.iter().map(|group| {
        let first = fmt_one(&group.first_display);
        if group.first == group.last { first } else { format!("{first}{dash}{}", fmt_one(&group.last_display)) }
    }).collect::<Vec<_>>().join(", ")
}

pub fn collapse(items: &[(&str, Option<&str>)], dash: &str) -> String {
    let items = normalized_items(items);
    display_groups(&locator_groups(&items), dash, false)
}

fn normalized_items(items: &[(&str, Option<&str>)]) -> Vec<(String, String)> {
    let mut seen = std::collections::HashSet::new();
    items.iter().filter_map(|(first, last)| {
        let first = crate::text::normalize_javascript_whitespace(first);
        let last = last.map(crate::text::normalize_javascript_whitespace).filter(|last| !last.is_empty() && *last != first);
        if first.is_empty() || !seen.insert((first.clone(), last.clone())) { return None; }
        Some((first.clone(), last.unwrap_or(first)))
    }).collect()
}

fn prefix(kind: PinpointKind, plural: bool, style: Style) -> &'static str {
    use crate::CitationStyle::*;
    use PinpointKind::*;
    if style.language == Language::En {
        return match (style.guide, kind, plural) {
            (Oscola | Aglc, Paragraph | Page, _) => "",
            (Nzlsg, Paragraph, _) => "at ",
            (Bluebook, Paragraph, false) => "¶ ",
            (Bluebook, Paragraph, true) => "¶¶ ",
            (Bluebook, Section | Subsection, false) => "§ ",
            (Bluebook, Section | Subsection, true) => "§§ ",
            _ => prefix_mcgill(kind, plural, style.language),
        };
    }
    prefix_mcgill(kind, plural, style.language)
}

fn prefix_mcgill(kind: PinpointKind, plural: bool, language: Language) -> &'static str {
    use PinpointKind::*;
    use Language::{En, Fr};
    let (sg, pl) = match (language, kind) {
        (En, Paragraph) => ("at para ", "at paras "), (En, Page) => ("at ", "at "),
        (En, Section | Subsection) => ("s ", "ss "), (Fr, Paragraph) => ("au para ", "aux paras "),
        (Fr, Page) => ("\u{e0} la p ", "aux pp "), (Fr, Section | Subsection | Article) | (En, Article) => ("art ", "arts "),
        (_, Rule) => ("r ", "rr "), (En, Schedule) => ("Schedule ", "Schedules "), (Fr, Schedule) => ("annexe ", "annexes "),
        (_, Footnote) => ("n ", "nn "), (En, Clause) => ("cl ", "cls "), (Fr, Clause) => ("al ", "als "),
        (En, Part) => ("pt ", "pts "), (Fr, Part) => ("partie ", "parties "), (_, Chapter) => ("ch ", "ch "),
        (_, Division) => ("div ", "div "), (En, Order) => ("O ", "O "), (Fr, Order) => ("ord ", "ord "),
        (En, Regulation) => ("reg ", "regs "), (Fr, Regulation) => ("r\u{e8}gl ", "r\u{e8}gl "),
        (En, Item) => ("item ", "items "), (Fr, Item) => ("point ", "points "), (_, Preamble) => ("", ""),
        (En, Recital) => ("recital ", "recitals "), (Fr, Recital) => ("consid\u{e9}rant ", "consid\u{e9}rants "),
    };
    if plural { pl } else { sg }
}

/// Formatted label for locators of one kind (e.g. `at paras 12-14`).
pub fn pinpoint(kind: PinpointKind, items: &[(&str, Option<&str>)], style: Style) -> String {
    let normalized = normalized_items(items);
    if normalized.is_empty() { return String::new(); }
    let bracketed = kind == PinpointKind::Paragraph
        && matches!(style.guide, crate::CitationStyle::Oscola | crate::CitationStyle::Aglc | crate::CitationStyle::Nzlsg);
    let collapsed = display_groups(&locator_groups(&normalized), style.range_dash, bracketed);
    let plural = normalized.len() > 1 || normalized.iter().any(|(f, l)| f != l);
    format!("{}{collapsed}", prefix(kind, plural, style))
}

/// Labels for a citation's pinpoints, one per consecutive kind run, joined by `, `.
pub fn pinpoints(pins: &[Pinpoint], style: Style) -> String {
    let (mut labels, mut start): (Vec<(PinpointKind, String)>, usize) = (Vec::new(), 0);
    while start < pins.len() {
        let kind = pins[start].kind;
        let end = pins[start + 1..].iter().position(|p| p.kind != kind).map_or(pins.len(), |d| start + 1 + d);
        let items: Vec<_> = pins[start..end].iter().map(|p| (p.first.as_str(), p.last.as_deref())).collect();
        let label = pinpoint(kind, &items, style);
        if !label.is_empty() { labels.push((kind, label)); }
        start = end;
    }
    let mut joined = String::new();
    for (i, (kind, label)) in labels.iter().enumerate() {
        if i > 0 {
            let space = matches!(style.guide, crate::CitationStyle::Oscola | crate::CitationStyle::Aglc)
                && labels[i - 1].0 == PinpointKind::Page && *kind == PinpointKind::Paragraph;
            joined.push_str(if space { " " } else { ", " });
        }
        joined.push_str(label);
    }
    joined
}

/// Attach a pinpoint label to an authority: `X at para 5`, `X, s 7`.
pub fn attach(authority: &str, label: &str) -> String {
    let label = label.trim();
    if label.is_empty() { return authority.to_owned(); }
    if authority.trim().is_empty() { return label.to_owned(); }
    let sep = if ["at ", "au ", "aux ", "\u{e0} la ", "["].iter().any(|p| label.starts_with(p)) { " " } else { ", " };
    format!("{}{sep}{label}", authority.trim_end())
}

fn attach_oscola(base: &str, label: &str) -> String {
    if label.is_empty() { base.to_owned() }
    else if label.starts_with('[') || label.starts_with(|c: char| c.is_ascii_digit()) { format!("{base} {label}") }
    else { format!("{base}, {label}") }
}

pub fn ibid(pinpoint_label: Option<&str>) -> String { ibid_in(pinpoint_label, Style::default()) }

pub fn ibid_in(pinpoint_label: Option<&str>, style: Style) -> String {
    use crate::CitationStyle::*;
    let label = pinpoint_label.unwrap_or_default().trim();
    match style.guide {
        Oscola => attach_oscola("ibid", label), Aglc => attach_oscola("Ibid", label),
        Bluebook => attach("Id.", label), Mcgill | Coal | Nzlsg => attach("Ibid", label),
    }
}

pub fn supra(short: &str, note: u32, pinpoint_label: Option<&str>) -> String { supra_in(short, note, pinpoint_label, Style::default()) }

pub fn supra_in(short: &str, note: u32, pinpoint_label: Option<&str>, style: Style) -> String {
    use crate::CitationStyle::*;
    let short = short.trim();
    let label = pinpoint_label.unwrap_or_default().trim();
    match style.guide {
        Oscola | Aglc => attach_oscola(&format!("{short} (n {note})"), label),
        Nzlsg => attach(&format!("{short}, above n {note}"), label),
        Mcgill | Coal => attach(&format!("{short}, supra note {note}"), label),
        Bluebook => {
            let base = format!("{short}, supra note {note}");
            if label.is_empty() { base } else { format!("{base}, {label}") }
        }
    }
}

macro_rules! rust_entries {
    ($($name:ident => $entry:expr),* $(,)?) => {
        $(static $name: LazyLock<Regex> =
            LazyLock::new(|| legal_grammar::compile_rust_table_entry($entry).unwrap());)*
    };
}

rust_entries! {
    ET_AL => "format.party.et-al", AG_BARE => "format.party.ag-bare", AG_OF => "format.party.ag-of",
    AG_LEAD => "format.party.ag-lead", PG_PAREN => "format.party.pg-paren", PG_LEAD => "format.party.pg-lead",
    ABBREVIATION => "format.party.abbreviation", MATTER_SUFFIX => "format.party.matter-suffix",
    MATTER_PREFIX => "format.party.matter-prefix", COURT_SUFFIX => "format.party.court-suffix",
}
static UPPER_INITIALS: LazyLock<legal_grammar::CompiledGrammar> = LazyLock::new(|| format_pattern("format.upper-initials"));
static SINGLE_INITIAL: LazyLock<legal_grammar::CompiledGrammar> = LazyLock::new(|| format_pattern("format.single-initial"));
static LOWER_INITIALS: LazyLock<legal_grammar::CompiledGrammar> = LazyLock::new(|| format_pattern("format.lower-initials"));
static VERSUS: LazyLock<Regex> = LazyLock::new(|| crate::prefilter::linear("party.versus"));

/// One party in McGill form.
pub fn party(value: &str, language: Language) -> String {
    let party = crate::text::normalize_javascript_whitespace(value);
    if crate::find::crown(&party) { return "R".into(); }
    let ag = if language == Language::Fr { "PG" } else { "AG" };
    let replace_lead = |s: &str, re: &Regex, role: &str| {
        re.replace(s, |c: &regex::Captures| {
            format!("{} ({role}){}", c[1].trim(), c.get(2).map_or("", |r| r.as_str()))
        }).into_owned()
    };
    let mut party = ET_AL.replace(&party, "").into_owned();
    party = AG_BARE.replace_all(&party, format!("({ag})").as_str()).into_owned();
    party = AG_OF.replace_all(&party, |c: &regex::Captures| format!("({ag} {})", &c[1])).into_owned();
    party = replace_lead(&party, &AG_LEAD, ag);
    party = PG_PAREN.replace_all(&party, |c: &regex::Captures| match (c.get(1), c.get(2)) {
        (Some(article), Some(place)) => format!("(PG {} {})", article.as_str(), place.as_str()),
        _ => "(PG)".into(),
    }).into_owned();
    party = replace_lead(&party, &PG_LEAD, "PG");
    let strip_dots = |s: &str, re: &legal_grammar::CompiledGrammar| {
        re.replace_all(s, |c: &legal_grammar::GrammarCaptures| c[1].replace('.', "")).into_owned()
    };
    party = strip_dots(&party, &UPPER_INITIALS);
    party = SINGLE_INITIAL.replace_all(&party, "${1}").into_owned();
    party = ABBREVIATION.replace_all(&party, "$1").into_owned();
    party = strip_dots(&party, &LOWER_INITIALS);
    crate::text::normalize_javascript_whitespace(&party)
}

/// Style of cause in McGill form (`c` and `(PG)` in French).
pub fn case_name(style: &str, language: Language) -> String { case_name_language(style, Some(language)) }

fn case_name_language(style: &str, language: Option<Language>) -> String {
    let name = crate::text::normalize_javascript_whitespace(style.trim().trim_end_matches([',', ';']));
    let name = COURT_SUFFIX.replace(&name, "").into_owned();
    let has_versus = VERSUS.is_match(&name);
    if !has_versus {
        if let Some(captures) = MATTER_SUFFIX.captures(&name).or_else(|| MATTER_PREFIX.captures(&name)) {
            return format!("Re {}", party(&captures[1], language.unwrap_or_default()));
        }
        return party(&name, language.unwrap_or_default());
    }
    let mut output = String::new();
    let mut start = 0;
    for separator in VERSUS.find_iter(&name) {
        output.push_str(&party(&name[start..separator.start()], language.unwrap_or_default()));
        let versus = match language {
            Some(Language::Fr) => "c",
            Some(Language::En) => "v",
            None => separator.as_str().trim().trim_end_matches('.'),
        };
        output.push_str(&format!(" {versus} "));
        start = separator.end();
    }
    output.push_str(&party(&name[start..], language.unwrap_or_default()));
    output
}

/// Folded distinctive party words excluding Crown, offices, jurisdictions, and corporate forms.
pub(crate) fn distinctive_party_words(style: &str) -> Vec<String> {
    let jurisdictions = crate::registry::registry().jurisdictions().iter()
        .flat_map(|jurisdiction| { let name = jurisdiction.name(); [Some(name.en), name.fr] })
        .flatten().map(legal_text::fold).collect::<std::collections::HashSet<_>>();
    let name = case_name_language(style, None);
    let mut words = Vec::new();
    for party in VERSUS.split(&name) {
        let party = party.trim().trim_start_matches("Re ");
        if crate::find::crown(party) { continue; }
        let mut depth = 0i32;
        let plain = party.chars().map(|character| {
            depth += match character { '(' => 1, ')' => -1, _ => 0 };
            if depth > 0 || character == ')' { ' ' } else { character }
        }).collect::<String>();
        if jurisdictions.contains(&legal_text::fold(&plain)) { continue; }
        let (mut given, mut surname, mut tokens, mut depth) = (String::new(), String::new(), 0, 0i32);
        let initials = party.split_inclusive(|character: char| !character.is_alphanumeric()).all(|piece| {
            let letters = piece.trim_end_matches(|character: char| !character.is_alphanumeric());
            let inside = depth > 0;
            depth += piece.matches('(').count() as i32 - piece.matches(')').count() as i32;
            if letters.is_empty() { return true; }
            tokens += 1;
            if inside { given.push_str(letters) } else { surname.push_str(letters) }
            letters.chars().all(char::is_uppercase)
        }) && (2..=4).contains(&(given.chars().count() + surname.chars().count()))
            && (tokens == 1 || given.chars().count() + surname.chars().count() == tokens);
        if initials {
            for word in [(given + &surname).to_lowercase(), surname.to_lowercase()] {
                if !words.contains(&word) { words.push(word); }
            }
            continue;
        }
        for word in plain.split(|character: char| !character.is_alphanumeric() && character != '\'' && character != '\u{2019}') {
            let word = word.strip_suffix("'s").or_else(|| word.strip_suffix("\u{2019}s")).unwrap_or(word)
                .trim_end_matches(['\'', '\u{2019}']);
            let folded = legal_text::fold(word);
            if folded.is_empty() || !word.starts_with(|character: char| character.is_uppercase() || character.is_ascii_digit())
                || crate::text::in_word_list("distinctive_party_generic", &folded)
                || jurisdictions.contains(&folded) || words.contains(&folded)
            { continue; }
            words.push(folded);
        }
    }
    words
}

/// Whether `written` and `other` share a distinctive party word (allowing minor typos on long words).
pub fn case_names_agree(request: &CaseNamesRequest) -> CaseNamesAgreement {
    let mut written = Vec::new();
    for word in request.written.iter().flat_map(|n| distinctive_party_words(n)) {
        if !written.contains(&word) { written.push(word); }
    }
    let other = distinctive_party_words(&request.other);
    let agrees = written.is_empty() || other.is_empty()
        || written.iter().any(|word| other.iter().any(|name| same_name_word(word, name)));
    CaseNamesAgreement { agrees, written, other }
}

/// Whether two folded words of party names are one name, allowing a misspelling of a long one: one letter
/// in five to seven letters, two from eight ("Gattelero" for "Gattellaro"), with the first letter kept.
fn same_name_word(left: &str, right: &str) -> bool {
    if left == right { return true; }
    let allowed = match left.chars().count().min(right.chars().count()) { 0..=4 => return false, 5..=7 => 1, _ => 2 };
    left.chars().next() == right.chars().next() && crate::text::within_edit_distance(left, right, allowed, false)
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct CaseNamesRequest {
    pub written: Vec<String>,
    pub other: String,
}

#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct CaseNamesAgreement {
    pub agrees: bool,
    /// The distinctive words of the names written, folded.
    pub written: Vec<String>,
    /// The distinctive words of the other name, folded.
    pub other: Vec<String>,
}

/// Short label for back-references or tables (explicit short form, non-Crown party, observed name, or core).
pub fn short_label(citation: &Citation, language: Language) -> String {
    if let Some(explicit) = citation.explicit_short_name.as_deref().filter(|value| !value.trim().is_empty()) {
        return explicit.trim().to_owned();
    }
    if citation.authority == Authority::Case {
        if let Some(parties) = &citation.parties {
            let plaintiff = parties.plaintiff.as_deref().filter(|name| !name.is_empty());
            let defendant = parties.defendant.as_deref().filter(|name| !name.is_empty());
            let chosen = if plaintiff.is_some_and(crate::find::crown) { defendant } else { plaintiff.or(defendant) };
            if let Some(chosen) = chosen { return party(chosen, language); }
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
    citation
        .short_name
        .as_deref()
        .or(citation.style.as_ref().map(|style| style.text.as_str()))
        .map(|value| value.trim().trim_end_matches(',').trim().to_owned()).filter(|value| !value.is_empty())
        .unwrap_or_else(|| normalize_citation(&citation.span.text))
}

fn format_pattern(id: &str) -> legal_grammar::CompiledGrammar {
    legal_grammar::compile_ecmascript_backtracking_table_entry(id).unwrap_or_else(|error| panic!("{error}"))
}

/// Normalize citation core by dropping periods and `(CanLII)`.
pub fn normalize_citation(value: &str) -> String {
    static LABEL: LazyLock<legal_grammar::CompiledGrammar> = LazyLock::new(|| format_pattern("format.citation-canlii-label"));
    static PERIOD: LazyLock<legal_grammar::CompiledGrammar> = LazyLock::new(|| format_pattern("format.citation-period"));
    let spaced = crate::text::normalize_javascript_whitespace(value);
    let without_label = LABEL.replace_all(&spaced, " ");
    crate::text::normalize_javascript_whitespace(&PERIOD.replace_all(&without_label, "${1}"))
}

/// First reference rendered in `style.guide` form (non-case/legislation keeps written text).
///
/// ```
/// # use legal_citations_data as _;
/// use legal_citations::format::{full, Style};
/// let citations = legal_citations::extract("R. v. Jordan, 2016 SCC 27 at para 5", &Default::default());
/// assert_eq!(full(&citations[0], Style::default()), "R v Jordan, 2016 SCC 27 at para 5");
/// ```
pub fn full(citation: &Citation, style: Style) -> String {
    use crate::CitationStyle::*;
    let norm = |s: &str| crate::text::normalize_javascript_whitespace(s);
    let core = if style.guide == Bluebook { norm(&citation.span.text) } else {
        let normalized = normalize_citation(&citation.span.text);
        match (citation.format, citation.fields.reporter.as_deref()) {
            (Some(Format::Database), Some(s)) if s.starts_with("Carswell") => format!("{normalized} (WL Can)"),
            (Some(Format::Database), _) if citation.span.text.starts_with('[') => format!("{normalized} (QL)"),
            _ => normalized,
        }
    };
    let name = citation.style.as_ref().map(|s| s.text.trim().trim_end_matches([',', ';']).trim())
        .filter(|s| !s.is_empty());
    if citation.authority != Authority::Case && !citation.authority.is_legislation() {
        return norm(&citation.full_span.text);
    }
    let authority = match name {
        Some(name) => {
            let is_case = citation.authority == Authority::Case;
            let rendered = if is_case && style.guide != Bluebook { case_name(name, style.language) } else { norm(name) };
            let space_ok = core.starts_with('(') || (is_case && core.starts_with('['));
            let sep = if matches!(style.guide, Oscola | Aglc | Nzlsg) && space_ok { " " } else { ", " };
            format!("{rendered}{sep}{core}")
        }
        None => core,
    };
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
    pub authors: Vec<String>,
    pub title: String,
    pub year: Option<String>,
    pub volume: Option<String>,
    pub issue: Option<String>,
    pub journal: Option<String>,
    pub first_page: Option<String>,
    /// An online paper's own document citation, used when there is no journal.
    #[serde(rename = "docCitation")]
    pub document: Option<String>,
}

/// McGill 6.1: `Author, "Title" (Year) Volume:Issue Journal FirstPage`.
pub fn article(article: &Article) -> String {
    let unit = |val: &Option<String>| val.as_deref().map(crate::text::normalize_javascript_whitespace).filter(|s| !s.is_empty());
    let norm = |s: &str| crate::text::normalize_javascript_whitespace(s);
    let authors: Vec<_> = article.authors.iter().map(|a| norm(a)).filter(|s| !s.is_empty()).collect();
    let byline = match authors.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [head @ .., last] if authors.len() <= 3 => format!("{} & {last}", head.join(", ")),
        [first, ..] => format!("{first} et al"),
    };
    let year = unit(&article.year).map(|y| y.chars().take(4).collect::<String>());
    let volume = [unit(&article.volume), unit(&article.issue)].into_iter().flatten().collect::<Vec<_>>().join(":");
    let tail = if article.journal.as_deref().is_some_and(|j| !j.is_empty()) {
        [Some(volume).filter(|s| !s.is_empty()), unit(&article.journal), unit(&article.first_page)]
            .into_iter().flatten().collect::<Vec<_>>().join(" ")
    } else { String::new() };
    let located = if !tail.is_empty() { format!("({}) {tail}", year.as_deref().unwrap_or_default()) } else {
        [year.map(|y| format!("({y})")), article.document.clone().filter(|s| !s.is_empty())]
            .into_iter().flatten().collect::<Vec<_>>().join(", ")
    };
    let work = format!("\u{201c}{}\u{201d} {located}", norm(&article.title)).trim().to_owned();
    [byline, work].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
}

