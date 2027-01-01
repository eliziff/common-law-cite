//! Render citations, pinpoints, short forms, articles, and case names across 10 legal style guides.
use crate::model::{Authority, Citation, Form, Format, ParentheticalKind, Pinpoint, PinpointKind};
use crate::CitationStyle;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Language { #[default] En, Fr }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Style { pub language: Language, pub range_dash: &'static str, pub guide: CitationStyle }
impl Default for Style {
    fn default() -> Self { Self { language: Language::En, range_dash: "-", guide: CitationStyle::Mcgill } }
}
impl Style {
    /// Default formatting configuration for `guide` (including its official range dash).
    pub const fn for_guide(guide: CitationStyle) -> Self {
        Self { language: Language::En, range_dash: spec(guide).default_dash, guide }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum NameMode { Mcgill, Coal, Commonwealth, Aglc, KeepPeriods }
#[derive(Clone, Copy, Eq, PartialEq)]
enum QuoteMode { Double, Single, None }
#[derive(Clone, Copy)]
struct GuideSpec {
    default_dash: &'static str,
    bracketed_para: bool,
    keep_core_periods: bool,
    parens_after_pins: bool,
    name_mode: NameMode,
    article_quotes: QuoteMode,
    article_author_comma: bool,
    article_year_end: bool,
    article_issue_parens: bool,
    article_and: &'static str,
    article_et_al: &'static str,
    article_title_comma: bool,
}

const fn spec(guide: CitationStyle) -> GuideSpec {
    use {CitationStyle::*, QuoteMode::*};
    match guide {
        Mcgill   => GuideSpec { default_dash: "-",        bracketed_para: false, keep_core_periods: false, parens_after_pins: true,  name_mode: NameMode::Mcgill,       article_quotes: Double, article_author_comma: true,  article_year_end: false, article_issue_parens: false, article_and: " & ",   article_et_al: " et al",      article_title_comma: false },
        Coal     => GuideSpec { default_dash: "-",        bracketed_para: false, keep_core_periods: false, parens_after_pins: true,  name_mode: NameMode::Coal,         article_quotes: Double, article_author_comma: true,  article_year_end: false, article_issue_parens: false, article_and: " & ",   article_et_al: " et al",      article_title_comma: false },
        Oscola   => GuideSpec { default_dash: "\u{2013}", bracketed_para: true,  keep_core_periods: false, parens_after_pins: false, name_mode: NameMode::Commonwealth, article_quotes: Single, article_author_comma: true,  article_year_end: false, article_issue_parens: true,  article_and: " and ", article_et_al: " and others", article_title_comma: false },
        Aglc     => GuideSpec { default_dash: "\u{2013}", bracketed_para: true,  keep_core_periods: false, parens_after_pins: true,  name_mode: NameMode::Aglc,         article_quotes: Single, article_author_comma: true,  article_year_end: false, article_issue_parens: true,  article_and: " and ", article_et_al: " et al",      article_title_comma: false },
        Nzlsg    => GuideSpec { default_dash: "\u{2013}", bracketed_para: true,  keep_core_periods: false, parens_after_pins: false, name_mode: NameMode::Commonwealth, article_quotes: Double, article_author_comma: false, article_year_end: false, article_issue_parens: true,  article_and: " and ", article_et_al: " and others", article_title_comma: false },
        Bluebook => GuideSpec { default_dash: "\u{2013}", bracketed_para: false, keep_core_periods: true,  parens_after_pins: true,  name_mode: NameMode::KeepPeriods,  article_quotes: None,   article_author_comma: true,  article_year_end: true,  article_issue_parens: true,  article_and: " & ",   article_et_al: " et al.",     article_title_comma: true  },
        Sal      => GuideSpec { default_dash: "\u{2013}", bracketed_para: true,  keep_core_periods: false, parens_after_pins: false, name_mode: NameMode::Commonwealth, article_quotes: Double, article_author_comma: true,  article_year_end: false, article_issue_parens: true,  article_and: " & ",   article_et_al: " et al",      article_title_comma: false },
        Salj     => GuideSpec { default_dash: "\u{2013}", bracketed_para: false, keep_core_periods: false, parens_after_pins: false, name_mode: NameMode::Commonwealth, article_quotes: Single, article_author_comma: false, article_year_end: false, article_issue_parens: true,  article_and: " & ",   article_et_al: " et al",      article_title_comma: false },
        Ili      => GuideSpec { default_dash: "-",        bracketed_para: false, keep_core_periods: true,  parens_after_pins: false, name_mode: NameMode::KeepPeriods,  article_quotes: Double, article_author_comma: true,  article_year_end: true,  article_issue_parens: true,  article_and: " & ",   article_et_al: " et al.",     article_title_comma: false },
        Pulp     => GuideSpec { default_dash: "-",        bracketed_para: false, keep_core_periods: false, parens_after_pins: false, name_mode: NameMode::Commonwealth, article_quotes: Single, article_author_comma: false, article_year_end: false, article_issue_parens: true,  article_and: " & ",   article_et_al: " et al",      article_title_comma: false },
    }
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
fn guide_prefix(guide: CitationStyle, kind: PinpointKind, plural: bool) -> Option<&'static str> {
    use {CitationStyle::*, PinpointKind::*};
    let pick = |sg: &'static str, pl: &'static str| Some(if plural { pl } else { sg });
    match (guide, kind) {
        (Coal, Page) => pick("at p ", "at pp "),
        (Coal, Section | Subsection) => pick("at s ", "at ss "),
        (Coal, Article) => pick("at art ", "at arts "),
        (Coal, Chapter) => pick("at ch ", "at chs "),
        (Oscola | Aglc, Paragraph | Page) | (Pulp, Page) => Some(""),
        (Oscola | Aglc | Sal, Subsection) => pick("sub-s ", "sub-ss "),
        (Oscola | Aglc | Nzlsg | Pulp, Schedule) => pick("sch ", "schs "),
        (Oscola, Footnote) => pick("fn ", "fns "),
        (Oscola, Order) => Some("Ord "),
        (Aglc | Nzlsg, Order) => pick("ord ", "ords "),
        (Oscola | Aglc | Sal | Pulp, Chapter) => pick("ch ", "chs "),
        (Aglc, Division) => pick("div ", "divs "),
        (Nzlsg | Sal, Paragraph) => Some("at "),
        (Nzlsg, Subsection) => pick("subs ", "subss "),
        (Bluebook, Paragraph) => pick("\u{b6} ", "\u{b6}\u{b6} "),
        (Bluebook, Section | Subsection) => pick("\u{a7} ", "\u{a7}\u{a7} "),
        (Bluebook, Footnote) => pick("n.", "nn."),
        (Bluebook, Schedule) => pick("sched. ", "scheds. "),
        (Bluebook, Order) => pick("Ord. ", "Ords. "),
        (Bluebook, Regulation) => pick("Reg. ", "Regs. "),
        (Bluebook, Preamble) => Some("pmbl. "),
        (Bluebook | Ili, Article) => pick("art. ", "arts. "),
        (Bluebook | Ili, Rule) => pick("r. ", "rr. "),
        (Bluebook | Ili, Clause) => pick("cl. ", "cls. "),
        (Bluebook | Ili, Part) => pick("pt. ", "pts. "),
        (Bluebook | Ili, Chapter) => pick("ch. ", "chs. "),
        (Bluebook | Ili, Division) => pick("div. ", "divs. "),
        (Sal, Article) => pick("Art ", "Arts "),
        (Sal, Schedule) => pick("Sched ", "Scheds "),
        (Sal, Clause) => pick("cl ", "cll "),
        (Sal, Part) => pick("Pt ", "Pts "),
        (Sal, Division) => pick("Div ", "Divs "),
        (Salj | Pulp, Paragraph) => pick("para ", "paras "),
        (Salj | Pulp, Subsection) => pick("subsec ", "subsecs "),
        (Salj, Chapter) => pick("chap ", "chaps "),
        (Ili, Paragraph) => pick("para. ", "paras. "),
        (Ili, Section) => pick("s. ", "ss. "),
        (Ili, Subsection) => pick("sub-s. ", "sub-ss. "),
        (Ili, Schedule) => pick("sch. ", "schs. "),
        (Ili, Footnote) => pick("n. ", "nn. "),
        (Ili, Order) => Some("O. "),
        (Ili, Regulation) => pick("reg. ", "regs. "),
        (Pulp, Section) => pick("sec ", "secs "),
        _ => None,
    }
}
fn prefix(kind: PinpointKind, plural: bool, style: Style) -> &'static str {
    if style.language == Language::En { if let Some(p) = guide_prefix(style.guide, kind, plural) { return p; } }
    let &(_, en_sg, en_pl, fr_sg, fr_pl) = PREFIX_TABLE.iter().find(|r| r.0 == kind).expect("PinpointKind");
    match (style.language, plural) { (Language::En, false) => en_sg, (Language::En, true) => en_pl, (Language::Fr, false) => fr_sg, (Language::Fr, true) => fr_pl }
}
/// Formatted label for locators of one kind (e.g. `at paras 12-14`).
pub fn pinpoint(kind: PinpointKind, items: &[(&str, Option<&str>)], style: Style) -> String {
    let norm = normalized_items(items);
    if norm.is_empty() { return String::new(); }
    let bracketed = kind == PinpointKind::Paragraph && spec(style.guide).bracketed_para;
    let collapsed = display_groups(&locator_groups(&norm), style.range_dash, bracketed);
    format!("{}{collapsed}", prefix(kind, norm.len() > 1 || norm.iter().any(|(f, l)| f != l), style))
}
fn join_pinpoints_sep(guide: CitationStyle, prev: PinpointKind, next: PinpointKind) -> &'static str {
    use {CitationStyle::*, PinpointKind::*};
    match (guide, prev, next) {
        (Oscola | Aglc | Salj | Pulp, Page, Paragraph)
        | (Bluebook, Page | Paragraph | Section, Footnote)
        | (Oscola | Sal | Aglc, Order, Rule)
        | (Nzlsg | Aglc, Schedule, Clause | Section | Paragraph | Item)
        | (Aglc, Part | Chapter | Division, Division | Part | Section | Clause | Rule | Regulation) => " ",
        _ => ", ",
    }
}
/// Labels for a citation's pinpoints, one per consecutive kind run, joined per guide conventions.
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
        if i > 0 { joined.push_str(join_pinpoints_sep(style.guide, labels[i - 1].0, *kind)); }
        joined.push_str(label);
    }
    joined
}
fn starts_with_at(label: &str) -> bool { ["at ", "au ", "aux ", "\u{e0} la "].iter().any(|p| label.starts_with(p)) }
/// Attach a pinpoint label to an authority in McGill form: `X at para 5`, `X, s 7`.
pub fn attach(authority: &str, label: &str) -> String { attach_in(authority, label, false, Style::default()) }
fn attach_in(authority: &str, label: &str, is_legislation: bool, style: Style) -> String {
    use CitationStyle::*;
    let (auth, lbl) = (authority.trim_end(), label.trim());
    if lbl.is_empty() { return auth.to_owned(); }
    if auth.is_empty() { return lbl.to_owned(); }
    if starts_with_at(lbl) { return format!("{auth} {lbl}"); }
    let space = match style.guide {
        Mcgill | Coal | Nzlsg => lbl.starts_with('['),
        Oscola => lbl.starts_with('[') || lbl.starts_with("fn ") || (lbl.starts_with(|c: char| c.is_ascii_digit()) && auth.ends_with(')')),
        Aglc => auth.ends_with(')') || lbl.starts_with("n "),
        Bluebook => lbl.starts_with("n.") || lbl.starts_with("nn.") || (is_legislation && (lbl.starts_with('\u{a7}') || lbl.starts_with("pt."))),
        Sal => is_legislation || lbl.starts_with('['),
        Salj => is_legislation || lbl.starts_with("para"),
        Ili => false,
        Pulp => is_legislation || lbl.starts_with("para") || (lbl.starts_with(|c: char| c.is_ascii_digit()) && auth.ends_with(')')),
    };
    format!("{auth}{}{lbl}", if space { " " } else { ", " })
}
fn attach_space_or_comma(base: &str, label: &str, space: bool) -> String {
    if label.is_empty() { base.to_owned() } else { format!("{base}{}{label}", if space { " " } else { ", " }) }
}
pub fn ibid(pinpoint_label: Option<&str>) -> String { ibid_in(pinpoint_label, Style::default()) }
pub fn ibid_in(pinpoint_label: Option<&str>, style: Style) -> String {
    use CitationStyle::*;
    let lbl = pinpoint_label.unwrap_or_default().trim();
    match style.guide {
        Mcgill | Coal => attach("Ibid", lbl),
        Oscola => attach_space_or_comma("ibid", lbl, lbl.starts_with('[') || lbl.starts_with(|c: char| c.is_ascii_digit())),
        Aglc => attach_space_or_comma("Ibid", lbl, true),
        Nzlsg => if lbl.is_empty() { "Ibid".into() }
            else if let Some(rest) = lbl.strip_prefix("at ") { format!("At {rest}") } else { lbl.to_owned() },
        Bluebook => attach_space_or_comma("Id.", lbl, starts_with_at(lbl) || lbl.starts_with(['\u{a7}', '\u{b6}'])),
        Sal => if lbl.is_empty() { "Ibid.".into() } else { format!("Id, {lbl}") },
        Salj => if lbl.is_empty() { "Ibid.".into() } else { format!("Ibid {lbl}") },
        Ili => if lbl.is_empty() { "Ibid.".into() } else { attach_space_or_comma("Id.", lbl, starts_with_at(lbl)) },
        Pulp => if lbl.is_empty() { "as above".into() } else { format!("as above, {lbl}") },
    }
}
pub fn supra(short: &str, note: u32, pinpoint_label: Option<&str>) -> String { supra_in(short, note, pinpoint_label, Style::default()) }
pub fn supra_in(short: &str, note: u32, pinpoint_label: Option<&str>, style: Style) -> String {
    use CitationStyle::*;
    let (short, lbl) = (short.trim(), pinpoint_label.unwrap_or_default().trim());
    match style.guide {
        Mcgill => attach(&format!("{short}, supra note {note}"), lbl),
        Coal => attach(short, lbl),
        Oscola => attach_space_or_comma(&format!("{short} (n {note})"), lbl, lbl.starts_with('[') || lbl.starts_with(|c: char| c.is_ascii_digit())),
        Aglc | Pulp => attach_space_or_comma(&format!("{short} (n {note})"), lbl, true),
        Nzlsg => attach_space_or_comma(&format!("{short}, above n {note}"), lbl, false),
        Bluebook => attach_space_or_comma(&format!("{short}, supra note {note}"), lbl, false),
        Sal => attach_space_or_comma(&format!("{short}, supra n {note}"), lbl, false),
        Salj => attach_space_or_comma(&format!("{short} supra note {note}"), lbl, true),
        Ili => attach_space_or_comma(&format!("{short}, supra note {note}"), lbl, starts_with_at(lbl)),
    }
}
fn op_cit_salj(short: &str, note: u32, pinpoint_label: Option<&str>) -> String {
    attach_space_or_comma(&format!("{} op cit note {note}", short.trim()), pinpoint_label.unwrap_or_default().trim(), true)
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
static AGLC_NO_PAREN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\((Nos?\.?\s+\d[^)]*)\)").expect("aglc no regex"));

fn strip_party_dots(value: &str) -> String {
    let strip = |s: &str, re: &legal_grammar::CompiledGrammar| re.replace_all(s, |c: &legal_grammar::GrammarCaptures| c[1].replace('.', "")).into_owned();
    let s = ABBREVIATION.replace_all(&SINGLE_INITIAL.replace_all(&strip(value, &UPPER_INITIALS), "${1}"), "$1").into_owned();
    crate::text::normalize_javascript_whitespace(&strip(&s, &LOWER_INITIALS))
}
fn canadian_ag(value: &str, language: Language) -> String {
    let ag = if language == Language::Fr { "PG" } else { "AG" };
    let rep_lead = |s: &str, re: &Regex, role: &str| re.replace(s, |c: &regex::Captures| format!("{} ({role}){}", c[1].trim(), c.get(2).map_or("", |r| r.as_str()))).into_owned();
    let s = AG_BARE.replace_all(&ET_AL.replace(value, ""), format!("({ag})").as_str()).into_owned();
    let s = rep_lead(&AG_OF.replace_all(&s, |c: &regex::Captures| format!("({ag} {})", &c[1])), &AG_LEAD, ag);
    rep_lead(&PG_PAREN.replace_all(&s, |c: &regex::Captures| match (c.get(1), c.get(2)) {
        (Some(a), Some(p)) => format!("(PG {} {})", a.as_str(), p.as_str()), _ => "(PG)".into(),
    }), &PG_LEAD, "PG")
}
/// One party in McGill form.
pub fn party(value: &str, language: Language) -> String {
    let p = crate::text::normalize_javascript_whitespace(value);
    if crate::text::crown(&p) { return "R".into(); }
    strip_party_dots(&canadian_ag(&p, language))
}
fn party_in(value: &str, mode: NameMode, language: Language, is_respondent: bool) -> String {
    let p = crate::text::normalize_javascript_whitespace(value);
    match mode {
        NameMode::Mcgill => party(&p, language),
        NameMode::Coal => if crate::text::crown(&p) { "R".into() } else { crate::text::normalize_javascript_whitespace(&canadian_ag(&p, language)) },
        NameMode::Commonwealth | NameMode::Aglc => {
            let mut out = if !is_respondent && crate::text::crown(&p) { "R".into() } else { strip_party_dots(&ET_AL.replace(&p, "")) };
            if mode == NameMode::Aglc {
                out = AGLC_NO_PAREN.replace_all(&out, |c: &regex::Captures| format!("[{}]", c[1].replace('.', ""))).into_owned();
            }
            out
        }
        NameMode::KeepPeriods => crate::text::normalize_javascript_whitespace(&ET_AL.replace(&p, "")),
    }
}
/// Style of cause in McGill form (`c` and `(PG)` in French).
pub fn case_name(style: &str, language: Language) -> String { case_name_mode(style, NameMode::Mcgill, Some(language)) }
/// Style of cause formatted according to `style_cfg.guide` and `style_cfg.language`.
pub fn case_name_in(style: &str, style_cfg: Style) -> String { case_name_mode(style, spec(style_cfg.guide).name_mode, Some(style_cfg.language)) }
fn case_name_mode(style: &str, mode: NameMode, language: Option<Language>) -> String {
    let name = COURT_SUFFIX.replace(&crate::text::normalize_javascript_whitespace(style.trim().trim_end_matches([',', ';'])), "").into_owned();
    let lang = language.unwrap_or_default();
    if !VERSUS.is_match(&name) {
        if mode == NameMode::KeepPeriods { return party_in(&name, mode, lang, false); }
        return MATTER_SUFFIX.captures(&name).or_else(|| MATTER_PREFIX.captures(&name))
            .map_or_else(|| party_in(&name, mode, lang, false), |c| format!("Re {}", party_in(&c[1], mode, lang, false)));
    }
    let (mut output, mut start, mut side) = (String::new(), 0, 0usize);
    for sep in VERSUS.find_iter(&name) {
        let vs = match (mode, language) {
            (NameMode::KeepPeriods, _) => "v.",
            (_, Some(Language::Fr)) => "c",
            (_, Some(Language::En)) => "v",
            (_, None) => sep.as_str().trim().trim_end_matches('.'),
        };
        output.push_str(&format!("{} {vs} ", party_in(&name[start..sep.start()], mode, lang, side > 0)));
        start = sep.end(); side += 1;
    }
    output.push_str(&party_in(&name[start..], mode, lang, true));
    output
}

static JURISDICTION_NAMES: LazyLock<crate::fx::FxSet<String>> = LazyLock::new(|| {
    crate::registry::registry().jurisdictions().iter().flat_map(|j| { let n = j.name(); [Some(n.en), n.fr] }).flatten().map(legal_text::fold).collect()
});
/// Folded distinctive party words excluding Crown, offices, jurisdictions, and corporate forms.
fn distinctive_party_words(style: &str) -> Vec<String> {
    let (jurisdictions, name, mut words) = (&*JURISDICTION_NAMES, case_name_mode(style, NameMode::Mcgill, None), Vec::new());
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

/// Short label for back-references or tables (McGill default).
pub fn short_label(citation: &Citation, language: Language) -> String {
    short_label_in(citation, Style { language, ..Style::default() })
}
/// Short label formatted according to `style`.
pub fn short_label_in(citation: &Citation, style: Style) -> String {
    if let Some(e) = citation.explicit_short_name.as_deref().filter(|v| !v.trim().is_empty()) { return e.trim().to_owned(); }
    let mode = spec(style.guide).name_mode;
    if citation.authority == Authority::Case {
        if let Some(ps) = &citation.parties {
            let (p, d) = (ps.plaintiff.as_deref().filter(|n| !n.is_empty()), ps.defendant.as_deref().filter(|n| !n.is_empty()));
            if let Some(chosen) = if p.is_some_and(crate::text::crown) { d } else { p.or(d) } {
                return party_in(chosen, mode, style.language, false);
            }
        }
        if let Some(raw) = citation.name.as_ref().map(|s| s.text.as_str()).or(citation.short_name.as_deref()) {
            let name = case_name_in(raw, style);
            let words: Vec<_> = name.split(' ').collect();
            if let Some(at) = words.iter().position(|w| matches!(*w, "v" | "v." | "c")) {
                let left = words[..at].join(" ");
                return if left == "R" || left == "R." { words[at + 1..].join(" ") } else { left };
            }
            return name;
        }
    }
    citation.short_name.as_deref().or(citation.name.as_ref().map(|s| s.text.as_str()))
        .map(|v| v.trim().trim_end_matches(',').trim().to_owned()).filter(|v| !v.is_empty())
        .unwrap_or_else(|| if spec(style.guide).keep_core_periods { crate::text::normalize_javascript_whitespace(&citation.core().text) } else { normalize_citation(&citation.core().text) })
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
fn name_separator(guide: CitationStyle, is_case: bool, core: &str) -> &'static str {
    use CitationStyle::*;
    let year_start = core.len() >= 4 && core.as_bytes()[..4].iter().all(u8::is_ascii_digit);
    if !is_case {
        return if core.starts_with('(') || core.starts_with(|c: char| c.is_ascii_digit()) { " " } else { ", " };
    }
    match guide {
        Oscola | Nzlsg | Sal | Salj | Pulp => " ",
        Aglc => if core.starts_with(['(', '[']) || year_start { " " } else { ", " },
        Mcgill | Coal => if core.starts_with('(') { " " } else { ", " },
        Ili => if core.starts_with(['(', '[']) { " " } else { ", " },
        Bluebook => ", ",
    }
}
fn db_tag(citation: &Citation, guide: CitationStyle) -> Option<&'static str> {
    if !matches!(guide, CitationStyle::Mcgill | CitationStyle::Coal) { return None; }
    match (citation.format, citation.fields.reporter.as_deref()) {
        (Some(Format::Database), Some(s)) if s.starts_with("Carswell") => Some(if guide == CitationStyle::Coal { "(Westlaw)" } else { "(WL Can)" }),
        (Some(Format::Database), r) if citation.core().text.starts_with('[')
            && !r.is_some_and(|s| s.eq_ignore_ascii_case("eKLR"))
            && citation.jurisdiction.as_deref().is_none_or(|j| crate::text::jurisdiction_within(j, "ca")) => Some(if guide == CitationStyle::Coal { "(Lexis)" } else { "(QL)" }),
        _ => None,
    }
}
fn trailing_meta_parens(citation: &Citation, core: &str, guide: CitationStyle) -> Vec<String> {
    let norm = crate::text::normalize_javascript_whitespace;
    let mut out: Vec<String> = citation.parentheticals.iter()
        .filter(|p| matches!(p.kind, ParentheticalKind::Court | ParentheticalKind::Date))
        .map(|p| norm(&p.span.text))
        .filter(|p| !p.is_empty() && !core.contains(p.as_str())
            && !(citation.format == Some(Format::Neutral) && p.len() <= 10 && core.contains(p.trim_matches(['(', ')']))))
        .collect();
    if guide == CitationStyle::Bluebook && citation.authority == Authority::Case && citation.format == Some(Format::Reporter) && out.is_empty() {
        if let Some(y) = citation.fields.year.as_deref().filter(|y| !y.is_empty() && !core.contains(*y)) {
            out.push(format!("({y})"));
        }
    }
    out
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
    let (norm, cfg) = (crate::text::normalize_javascript_whitespace, spec(style.guide));
    if citation.authority != Authority::Case && !citation.authority.is_legislation() { return norm(&citation.extent.text); }
    let (is_case, is_leg) = (citation.authority == Authority::Case, citation.authority.is_legislation());
    let core_raw = &citation.core().text;
    let mut core = if cfg.keep_core_periods { norm(core_raw) } else { normalize_citation(core_raw) };
    let disp_name = citation.name.as_ref().map(|s| s.text.as_str()).or(citation.short_name.as_deref());
    if is_leg && disp_name.is_some() && !core.starts_with('(') && citation.extent.text.contains(&format!("({core_raw})")) {
        core = format!("({core})");
    }
    let db = db_tag(citation, style.guide);
    if style.guide == CitationStyle::Mcgill { if let Some(tag) = db { core = format!("{core} {tag}"); } }
    let name = disp_name.map(|s| s.trim().trim_end_matches([',', ';']).trim()).filter(|s| !s.is_empty());
    let mut authority = name.map_or_else(|| core.clone(), |raw| {
        let rendered = if is_case { case_name_in(raw, style) } else { norm(raw) };
        if rendered.eq_ignore_ascii_case(&core) || (is_leg && core.starts_with(&rendered)) {
            core.clone()
        } else {
            format!("{rendered}{}{core}", name_separator(style.guide, is_case, &core))
        }
    });
    let parens = trailing_meta_parens(citation, &authority, style.guide);
    let parens_after = cfg.parens_after_pins && (is_case || style.guide == CitationStyle::Bluebook);
    if !parens_after { for p in &parens { authority.push(' '); authority.push_str(p); } }
    let raw_pins = pinpoints(&citation.pinpoints, style);
    let pins = if style.guide == CitationStyle::Bluebook && citation.format != Some(Format::Database) {
        raw_pins.strip_prefix("at ").unwrap_or(&raw_pins)
    } else { &raw_pins };
    let mut out = attach_in(&authority, pins, is_leg, style);
    if style.guide == CitationStyle::Coal { if let Some(tag) = db { out.push(' '); out.push_str(tag); } }
    if parens_after { for p in &parens { out.push(' '); out.push_str(p); } }
    out
}
/// Short-form or name-reference citation rendered in `style.guide` form.
pub fn short(citation: &Citation, antecedent: Option<&Citation>, style: Style) -> Option<String> {
    let pins = pinpoints(&citation.pinpoints, style);
    if style.guide == CitationStyle::Bluebook && citation.format == Some(Format::Reporter) {
        if let (Some(vol), Some(rep)) = (citation.fields.volume.as_deref(), citation.fields.reporter.as_deref()) {
            let core = if pins.is_empty() { crate::text::normalize_javascript_whitespace(&citation.core().text) } else { format!("{vol} {rep} {pins}") };
            let name = citation.name.as_ref().map(|s| case_name_in(&s.text, style)).filter(|s| !s.is_empty());
            return Some(name.map_or(core.clone(), |n| format!("{n}, {core}")));
        }
    }
    let has_name = citation.name.is_some() || citation.short_name.is_some() || citation.explicit_short_name.is_some();
    if !has_name && antecedent.is_none() { return None; }
    let prefer_ant = !has_name || (citation.form == Form::Reference && citation.explicit_short_name.is_none());
    let label = if let Some(ant) = antecedent.filter(|_| prefer_ant) { short_label_in(ant, style) } else { short_label_in(citation, style) };
    if label.is_empty() { return None; }
    let is_leg = citation.authority.is_legislation() || antecedent.is_some_and(|a| a.authority.is_legislation());
    Some(attach_in(&label, &pins, is_leg, style))
}
/// Format any extracted citation (`Full`, `Short`, `Reference`, `Ibid`, `Supra`) in `style`.
pub fn citation(c: &Citation, antecedent: Option<&Citation>, style: Style) -> Option<String> {
    let pins = pinpoints(&c.pinpoints, style);
    let label = (!pins.is_empty()).then_some(pins.as_str());
    match c.form {
        Form::Full => Some(full(c, style)),
        Form::Short | Form::Reference => short(c, antecedent, style),
        Form::Ibid => {
            if style.guide == CitationStyle::Coal {
                if let Some(ant) = antecedent { return Some(attach_in(&short_label_in(ant, style), label.unwrap_or_default(), ant.authority.is_legislation(), style)); }
            }
            Some(ibid_in(label, style))
        }
        Form::Supra => {
            let short = antecedent.map(|a| short_label_in(a, style))
                .or_else(|| c.name.as_ref().map(|s| case_name_in(&s.text, style)).filter(|n| !n.is_empty()))?;
            let secondary = antecedent.is_some_and(|a| matches!(a.authority, Authority::Journal | Authority::Book | Authority::BookChapter | Authority::Webpage));
            if let Some(note) = c.fields.note {
                return Some(if style.guide == CitationStyle::Salj && secondary { op_cit_salj(&short, note, label) } else { supra_in(&short, note, label, style) });
            }
            let is_leg = c.authority.is_legislation() || antecedent.is_some_and(|a| a.authority.is_legislation());
            Some(match style.guide {
                CitationStyle::Coal | CitationStyle::Oscola | CitationStyle::Aglc | CitationStyle::Pulp => attach_in(&short, label.unwrap_or_default(), is_leg, style),
                CitationStyle::Nzlsg => attach_space_or_comma(&format!("{short}, above"), label.unwrap_or_default(), false),
                CitationStyle::Salj => attach_space_or_comma(&format!("{short} (supra)"), label.unwrap_or_default(), true),
                CitationStyle::Bluebook | CitationStyle::Sal => attach_space_or_comma(&format!("{short}, supra"), label.unwrap_or_default(), false),
                CitationStyle::Ili => attach_space_or_comma(&format!("{short}, supra"), label.unwrap_or_default(), label.is_some_and(starts_with_at)),
                CitationStyle::Mcgill => attach(&format!("{short}, supra"), label.unwrap_or_default()),
            })
        }
        Form::Unknown => None,
    }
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
/// McGill 6.1: `Author, “Title” (Year) Volume:Issue Journal FirstPage`.
pub fn article(art: &Article) -> String { article_in(art, Style::default()) }
/// Journal article rendered in `style.guide` form.
pub fn article_in(art: &Article, style: Style) -> String {
    let (norm, cfg) = (crate::text::normalize_javascript_whitespace, spec(style.guide));
    let unit = |val: &Option<String>| val.as_deref().map(norm).filter(|s| !s.is_empty());
    let join_opt = |parts: &[Option<String>], sep: &str| parts.iter().filter_map(|p| p.as_deref()).collect::<Vec<_>>().join(sep);
    let authors: Vec<_> = art.authors.iter().map(|a| norm(a)).filter(|s| !s.is_empty()).collect();
    let byline = match authors.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [head @ .., last] if authors.len() <= 3 => format!("{}{}{last}", head.join(", "), cfg.article_and),
        [first, ..] => format!("{first}{}", cfg.article_et_al),
    };
    let year = unit(&art.year).map(|y| y.chars().take(4).collect::<String>());
    let volume = match (unit(&art.volume), unit(&art.issue)) {
        (Some(v), Some(i)) => if cfg.article_issue_parens { format!("{v}({i})") } else { format!("{v}:{i}") },
        (Some(v), None) => v, (None, Some(i)) => i, (None, None) => String::new(),
    };
    let page = if style.guide == CitationStyle::Coal { None } else { unit(&art.first_page) };
    let tail = if art.journal.as_deref().is_some_and(|j| !j.is_empty()) {
        join_opt(&[Some(volume).filter(|s| !s.is_empty()), unit(&art.journal), page], " ")
    } else { String::new() };
    let located = if !tail.is_empty() {
        if cfg.article_year_end {
            join_opt(&[Some(tail), year.map(|y| format!("({y})"))], " ")
        } else {
            format!("({}) {tail}", year.as_deref().unwrap_or_default())
        }
    } else {
        join_opt(&[year.map(|y| format!("({y})")), art.document.clone().filter(|s| !s.is_empty())], ", ")
    };
    let title = match cfg.article_quotes {
        QuoteMode::Double => format!("\u{201c}{}\u{201d}", norm(&art.title)),
        QuoteMode::Single => format!("\u{2018}{}\u{2019}", norm(&art.title)),
        QuoteMode::None => norm(&art.title),
    };
    let title_sep = if cfg.article_title_comma && !located.is_empty() { ", " } else { " " };
    let rest = format!("{title}{title_sep}{located}").trim().to_owned();
    if byline.is_empty() { rest } else { format!("{byline}{}{rest}", if cfg.article_author_comma { ", " } else { " " }) }
}
