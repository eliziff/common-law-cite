//! Discover citation cores and their styled extent: full citations, U.S.
//! short forms, `Ibid`/`Id.`, `supra`/`above n`/`(n 4)`/`précité`, bare
//! case-name references, bare section symbols, and the introductory signal in
//! front of each. Classification and metadata happen in later stages.
//!
//! Full spans can overlap when an explanatory parenthetical contains another
//! citation. Document splitting owns source boundaries independently.

use crate::metadata::{self, TailRules};
use crate::model::{
    Authority, Citation, Fields, Form, NoteDirection, NoteReference, Pinpoint, PinpointKind, Span,
};
use crate::screen::{Dialect, GroupStart, Screen, Screened};
use crate::text::javascript_whitespace;
use crate::{CitationStyle, Options};
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar, StartGrammar};
use regex::Regex;
use std::ops::Range;
use std::sync::{LazyLock, OnceLock};

pub(crate) type Hit = Range<usize>;

use crate::screen::{backtracking, linear};

crate::screen::grammars! {
    built CROWN: CompiledEcmascriptGrammar = linear("party.crown");
    built GENERIC_PARTY: CompiledEcmascriptGrammar = linear("party.generic");
    screened CITATION_PATTERN: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.in-text");
    screened REPORTER_MONTH: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.reporter.month");
    screened REPORTER_WORD: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.reporter.word");
    // These styles use native Unicode regex semantics.
    screened CASE_NAME: Screened<Regex> = Screened::linear("style.case-name");
    screened SIGNAL_PREFIX: Screened<CompiledEcmascriptGrammar> = Screened::linear("signal.prefix.toa").unscreened();
    screened INTRODUCTORY_SIGNAL: Screened<CompiledEcmascriptGrammar> = Screened::linear("signal.introductory");
    screened INTRODUCTORY_PREFIX: Screened<CompiledEcmascriptGrammar> = Screened::linear("signal.introductory.prefix");
    // Précité ends in a non-ASCII letter, so its word boundary needs the Unicode
    // (backtracking) dialect.
    screened BACK_REFERENCE: Screened<CompiledGrammar> = Screened::backtracking("ref.back");
    screened INLINE_REFERENCE: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.inline.toa");
    screened INLINE_NOTE: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.supra-note.linking");
    screened NOTE_CROSS_REFERENCE: Screened<CompiledGrammar> = Screened::backtracking("ref.note-cross");
    screened ANTECEDENT_NAME: Screened<CompiledEcmascriptGrammar> = Screened::linear("ref.antecedent-name");
    screened SECTION_SYMBOL: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.section-symbol");
    // Complete existing cores. The permissive splitter does not discover anchors.
    pub(crate) screened REPORTER_PATTERN: Screened<CompiledGrammar> = Screened::backtracking("cite.reporter.splitter");
    screened JOURNAL_PATTERN: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.journal.toa");
    pub(crate) built REPORTER_PARTS: CompiledGrammar = backtracking("cite.reporter.parts");
    pub(crate) built JOURNAL_CUE: CompiledEcmascriptGrammar = linear("cite.journal.title-cue");
    screened LAW_SUBDIVISION: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.us.law.subdivision");
    // Article without a first page ("… (2020) The Journal of Value Inquiry at 1")
    // needs a lookahead so the pinpoint stays outside the core, which is the
    // backtracking dialect rather than the linear one.
    pub(crate) screened JOURNAL_ARTICLE: Screened<CompiledGrammar> = Screened::backtracking("cite.journal.article");
    screened ONLINE_SOURCE: Screened<CompiledEcmascriptGrammar> = Screened::linear("cite.url");
    // Which of the forms can match a text.
    built SECONDARY_SCREEN: Screen = Screen::new(&SECONDARY_FORMS.iter() .map(|form| (form.id, if form.linear { Dialect::Linear } else { Dialect::Backtracking })).collect::<Vec<_>>());
    screened CHARTER: Screened<CompiledGrammar> = Screened::backtracking("cite.ca.charter");
    screened CASE_FLOOR: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.case-floor");
    // A document's own list or table of authorities: its heading, and the heading that ends it.
    screened AUTHORITY_LIST: Screened<CompiledGrammar> = Screened::backtracking("section.authority-list");
    screened AUTHORITY_LIST_END: Screened<CompiledGrammar> = Screened::backtracking("section.authority-list.end");
    // "In the Matter of ...": a proceeding a court file names when no style of cause does.
    screened MATTER_STYLE: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.matter");
    // ", Order of Madam Justice Ash": which order of which judge the matter before it names.
    screened ORDER_OF: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.order-lead");
    screened ACCESS_DATE: Screened<CompiledGrammar> = Screened::backtracking("attach.access-date");
    screened SUPRA_AFTER: Screened<Regex> = Screened::linear("ref.supra-follows");
    screened GOVERNMENT_AUTHOR: Screened<CompiledGrammar> = Screened::backtracking("style.government-author");
    screened LEGISLATIVE_TITLE: Screened<CompiledGrammar> = Screened::backtracking("style.legislative-title");
    // The parties' own versus grammar (metadata splits a style on it): "v", "v.", "c.", "vs." and "versus".
    pub(crate) screened CASE_VERSUS: Screened<Regex> = Screened::linear("party.versus");
    // A balanced, uppercase-first parenthetical ("Quebec (Attorney General)")
    // counts as one party token; "(1998)", "(2d)" and "(see below)" do not.
    // Its automaton's states outgrow the default room, and rebuilding them on every name costs about
    // eight times what keeping them does.
    screened CASE_LEFT: Screened<Regex> = Screened::linear_with_dfa_size("style.case-left", 8 << 20);
    // What can open a numbered paragraph ahead of its first case: the paragraph's
    // own label ("12.", "[12]", "(a)") and a leading "In". Neither is part of a
    // party name, although the party grammar accepts numbers and capitals.
    screened CASE_LEAD_IN: Screened<Regex> = Screened::linear("style.case-lead-in");
    // The hard delimiters between two authorities in one footnote: a semicolon,
    // or a sentence period that is not an abbreviation or an initial. No styled
    // span reaches back across one, so widening a span can never swallow the
    // boundary the next authority is split on.
    screened STYLED_FLOOR: Screened<Regex> = Screened::linear("style.floor");
    // "Reference re Secession of Quebec" / "Re Residential Tenancies Act" /
    // "Renvoi relatif à la sécession du Québec" / "Moore (Re)": a style of cause
    // with one party instead of two.
    screened CASE_RE_STYLE: Screened<StartGrammar> = Screened::start("style.case-single-party");
    // The title a statute or treaty citation is styled with, ending in the
    // instrument word and optionally carrying its own regnal year and jurisdiction.
    screened STATUTE_TITLE: Screened<StartGrammar> = Screened::start("style.statute-title");
    // The Part or Division of an Act a title names before the Act's own: "Division I of Part III of the".
    screened STATUTE_PART: Screened<Regex> = Screened::linear("style.statute-part");
    screened TRAILING_DATE: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.trailing-date");
    screened BLANK_REPORT: Screened<CompiledEcmascriptGrammar> = Screened::linear("style.blank-report");
    // "Author, \u{201c}Article Title\u{201d}" (and any "in Editor, ed," lead-in):
    // the styled part of a secondary source sitting in front of its publication
    // block.
    screened QUOTED_WORK: Screened<StartGrammar> = Screened::start("style.quoted-work");
    // An unsigned work that opens with its quoted title.
    screened QUOTED_TITLE: Screened<StartGrammar> = Screened::start("style.quoted-title");
    // "Author, Title" when the title is written in sentence case or holds a
    // parenthesis or an identifier.
    screened AUTHORED_WORK: Screened<Regex> = Screened::linear("style.authored-work");
    // The same styled part when the work carries no quoted title: a monograph, a
    // debate record, a dictionary.
    screened PLAIN_WORK: Screened<Regex> = Screened::linear("style.plain-work");
    // "…", Case Comment on <decision>: the words that make a citation the subject
    // of the commentary cited after it.
    screened COMMENTED_SUBJECT: Screened<CompiledEcmascriptGrammar> = Screened::linear("attach.commented-subject");
    screened REPRINT: Screened<CompiledGrammar> = Screened::backtracking("ref.reprint");
    screened REPRINT_LOCATION: Screened<CompiledGrammar> = Screened::backtracking("ref.reprint.location");
    // The words that introduce a work's link: "(June 2006), online: <".
    screened LINK_LEAD: Screened<CompiledGrammar> = Screened::backtracking("attach.link");
}
pub(crate) fn reporter_parts(core: &str) -> Option<legal_grammar::GrammarCaptures<'_>> {
    REPORTER_PARTS.captures(core).ok().flatten()
}
/// A citation form no reporter, journal or imprint the primary grammars read carries, as its corpus entry describes it
/// ([`legal_grammar::SourceForm`]): the authority it cites, the reason it gives and the guides that prescribe it (every
/// guide's form where it names none). Its grammar is compiled, in the dialect its entry gives, the first time a text it
/// can match is read, and only for a reading of a guide that prescribes it.
struct SecondaryForm {
    id: &'static str,
    authority: Authority,
    reason: &'static str,
    guides: Vec<CitationStyle>,
    linear: bool,
    grammar: OnceLock<Grammar>,
}

enum Grammar {
    Linear(CompiledEcmascriptGrammar),
    Backtracking(CompiledGrammar),
}

impl SecondaryForm {
    fn grammar(&self) -> &Grammar {
        self.grammar.get_or_init(|| if self.linear { Grammar::Linear(linear(self.id)) } else { Grammar::Backtracking(backtracking(self.id)) })
    }

    /// Each match in `text`, with the named groups it reads where `groups` asks for them.
    fn matches(&self, text: &str, groups: bool) -> Vec<(Hit, Vec<(&str, Hit)>)> {
        match self.grammar() {
            Grammar::Linear(grammar) if !groups => grammar.find_iter(text).map(|found| (found.range(), Vec::new())).collect(),
            Grammar::Linear(grammar) => grammar.captures_iter(text).map(|captures| (captures.get(0).unwrap().range(),
                grammar.capture_names().flatten().filter_map(|name| captures.name(name).map(|group| (name, group.range()))).collect()))
                .collect(),
            Grammar::Backtracking(grammar) if !groups => grammar.find_iter(text).flatten().map(|found| (found.range(), Vec::new())).collect(),
            Grammar::Backtracking(grammar) => grammar.captures_iter(text).flatten().map(|captures| (captures.get(0).unwrap().range(),
                grammar.capture_names().flatten().filter_map(|name| captures.name(name).map(|group| (name, group.range()))).collect()))
                .collect(),
        }
    }
}

static SECONDARY_FORMS: LazyLock<Vec<SecondaryForm>> = LazyLock::new(|| {
    fn named<T: serde::de::DeserializeOwned>(name: &str) -> T {
        serde_json::from_value(name.into()).unwrap_or_else(|error| panic!("secondary form {name}: {error}"))
    }
    legal_grammar::load_tables().expect("grammar corpus").values().filter_map(|table| {
        let form = table.entry.source.as_ref()?;
        Some(SecondaryForm { id: &table.entry.id, authority: named(&form.authority), reason: &form.reason,
            guides: form.guides.iter().map(|guide| named(guide)).collect(), linear: form.linear, grammar: OnceLock::new() })
    }).collect()
});

/// A linear secondary form's grammar, which classification reads cores by too.
pub(crate) fn linear_form(id: &str) -> &'static CompiledEcmascriptGrammar {
    match SECONDARY_FORMS.iter().find(|form| form.id == id).unwrap_or_else(|| panic!("no secondary form {id}")).grammar() {
        Grammar::Linear(grammar) => grammar,
        Grammar::Backtracking(_) => panic!("{id} is read backtracking"),
    }
}
/// A party that names no case of its own: the Crown, a state or people prosecuting, an attorney general.
pub(crate) fn generic_party(name: &str) -> bool {
    crown(name) || GENERIC_PARTY.is_match(&legal_text::folded_words(name).join(" "))
}

/// The Crown as a party writes it ("R", "Regina", "Her Majesty the Queen in right of Ontario", "Sa Majesté le Roi").
pub(crate) fn crown(name: &str) -> bool {
    CROWN.is_match(&legal_text::folded_words(name).join(" "))
}

/// A discovered authority anchor carries the family and fields recognized by
/// its grammar, and the core the US forms read in it where that differs. Unclassified spans are read when the anchor
/// is materialized.
#[derive(Default)]
struct Anchor {
    span: Hit,
    source_span: Option<Hit>,
    /// Read from a copy of its text other than the text itself: OCR's garbling repaired ([`repaired_reports`]).
    repaired: bool,
    family: Option<Family>,
    reading: Option<crate::classify::Reading>,
}

impl Anchor {
    fn new(span: Hit, family: Family) -> Self {
        Self { span, family: Some(family), ..Self::default() }
    }

    fn read(&mut self, text: &str) {
        self.reading = crate::classify::read(&text[self.span.clone()], self.family.map_or("", |(_, reason)| reason));
    }
}

/// What a name before a citation is not: a letterhead's or counsel block's contact line (a
/// telephone or fax number with its label, "Tel: 613.288.0149", "T: (613) 241-6789"; an address
/// with a suite or a postal code, "Suite 1200 Toronto, Ontario M5G 1Z8") or a lone label ("French:").
fn contact_line(text: &str) -> bool {
    // A label alone ("French:", "URL:") names the link after it, not a work.
    let trimmed = text.trim();
    if trimmed.ends_with(':') && !trimmed[..trimmed.len() - 1].contains(char::is_whitespace) { return true; }
    // An address: a suite and a Canadian postal code ("Suite 1200 Toronto, Ontario M5G 1Z8").
    let characters = trimmed.chars().collect::<Vec<_>>();
    let postal = characters.windows(7).any(|code| code[0].is_ascii_uppercase() && code[1].is_ascii_digit()
        && code[2].is_ascii_uppercase() && code[3] == ' ' && code[4].is_ascii_digit()
        && code[5].is_ascii_uppercase() && code[6].is_ascii_digit());
    if postal || trimmed.split_whitespace().collect::<Vec<_>>().windows(2)
        .any(|pair| pair[0] == "Suite" && pair[1].starts_with(|c: char| c.is_ascii_digit())) { return true; }
    const LABELS: [&str; 6] = ["Tel", "Telephone", "Phone", "Fax", "Facsimile", "Ph"];
    text.match_indices(|character: char| character.is_ascii_uppercase()).any(|(at, _)| {
        let word = text[at..].split(|character: char| !character.is_ascii_alphabetic()).next().unwrap_or("");
        let rest = &text[at + word.len()..];
        // A single letter is a label only with its colon ("T: (613) 241-6789").
        let number = if word.len() == 1 { rest.strip_prefix(": ") } else {
            Some(rest.trim_start_matches(['.', ':', ' '])).filter(|number| number.len() < rest.len())
        };
        (LABELS.contains(&word) || word == "T" || word == "F")
            && !text[..at].chars().next_back().is_some_and(char::is_alphanumeric)
            && number.is_some_and(|number| number.starts_with(|character: char| character.is_ascii_digit() || character == '('))
    })
}

/// One of each run of overlapping hits: the earliest, the longest of those that start there, the first of those as long.
fn resolve<T>(mut found: Vec<T>, span: impl Fn(&T) -> &Hit) -> Vec<T> {
    found.sort_by(|left, right| span(left).start.cmp(&span(right).start).then_with(|| span(right).end.cmp(&span(left).end)));
    let mut resolved: Vec<T> = Vec::new();
    for hit in found {
        if !resolved.last().is_some_and(|previous| span(&hit).start < span(previous).end) { resolved.push(hit); }
    }
    resolved
}

/// Whether a form holds the case citation it opens with or contains: an article, a treaty series block, a gazette page.
fn holds_case(reason: &str) -> bool {
    matches!(reason, "article_grammar" | "treaty_grammar" | "securities_grammar")
}

/// Whether a number is a year of the twentieth or twenty-first century as written ("1987", "2021").
fn modern_year(number: &str) -> bool {
    number.len() == 4 && (number.starts_with("19") || number.starts_with("20")) && number.bytes().all(|byte| byte.is_ascii_digit())
}

/// First references to the authorities that never carry a reporter: statutes
/// and regulations, journal articles, monographs and edited collections,
/// parliamentary papers, treaties, database identifiers and online-only sources.
fn secondary_hits(value: &str, primary: &[Hit], family: &dyn Fn(&Hit) -> Family, styles: Option<&[CitationStyle]>) -> Vec<Anchor> {
    let mut found = Vec::new();
    let floors = CaseFloors::new(value);
    let styled = StyledFloors::new(value);
    // A secondary form that begins inside a report or neutral citation misreads that citation and its date ("2030 BCCA
    // 431 (2032)" is no news item), but an article holds one ("(2023) 57:3 RJT 487"), and so do a treaty series block
    // and a gazette page the year and capitals they open with ("1991 GOQ 2, 1447"). The case citations the primary
    // grammars read, by start, with the furthest end one up to each reaches.
    let cases = std::cell::OnceCell::new();
    let in_case = |at: usize| {
        let (starts, reach) = cases.get_or_init(|| {
            let mut cases: Vec<&Hit> = primary.iter().filter(|core| family(core).0 == Authority::Case).collect();
            cases.sort_by_key(|core| core.start);
            let mut furthest = 0;
            let reach: Vec<usize> = cases.iter().map(|core| { furthest = furthest.max(core.end); furthest }).collect();
            (cases.iter().map(|core| core.start).collect::<Vec<_>>(), reach)
        });
        let before = starts.partition_point(|&start| start <= at);
        before > 0 && reach[before - 1] > at
    };
    let present = SECONDARY_SCREEN.present(value);
    for (_, form) in SECONDARY_FORMS.iter().enumerate().filter(|(slot, form)| present[*slot]
        && (form.guides.is_empty() || styles.is_none_or(|styles| styles.iter().any(|style| form.guides.contains(style))))) {
        let reason = form.reason;
        // What a form's own words leave unread: each filter is pure, so each is asked where its form is found.
        let keep = |hit: &Hit, groups: &[(&str, Hit)]| {
            let (start, matched) = (hit.start, &value[hit.clone()]);
            let read = |name: &str| groups.iter().any(|(group, _)| *group == name);
            match reason {
                // A year and capitals cite a decision only where they are a registered court's.
                "unreported_grammar" => case_style_start_above(value, start, floors.paragraph_floor(start)) != start
                    && (form.id != "cite.neutral.numberless" || crate::classify::read(matched, reason).is_some()),
                // A revised volume and year without a chapter ("RSA 2000") cites nothing unless an Act's title leads it
                // ("Companies' Creditors Arrangement Act, R.S.C. 1985") or it is cited for its appendix ("RSC 1985, App II, No 5").
                "ca_statute_grammar" => !(read("series") && !read("chapter") && !read("schedule_label"))
                    || value[hit.end..].trim_start_matches([',', ' ']).starts_with("App")
                    || statute_style_start_above(value, start, floors.paragraph_floor(start)) != start,
                // A command paper's number and year ("(Cm 3782, 1997)") are its parliamentary series, not an imprint. A
                // court/date tail is no publisher's imprint, and an authored work cannot claim a case core as its title.
                "book_grammar" => !linear_form("cite.parliamentary.commonwealth").captures(matched).is_some_and(|captures|
                        captures.name("command_series").is_some() && captures.get(0).is_some_and(|whole| whole.len() == matched.len()))
                    && (!["publisher_imprint", "oscola_imprint", "aglc_imprint"].into_iter().any(read) || {
                        let authored = matched_style_above(&*AUTHORED_WORK, "work", value, start, styled.floor(start));
                        authored != start && !primary.iter().any(|core|
                            authored <= core.start && core.end <= start && family(core).0 == Authority::Case)
                    }),
                // The Charter's name before its enacting instrument styles that citation; it is no other.
                "constitution_name_grammar" => !CHARTER.captures_all(&value[start..]).flatten().next().is_some_and(|captures|
                    captures.name("title").is_some_and(|title| title.start() == 0) && captures.name("source").is_some()),
                // A file number in parentheses identifies the proceeding a sentence speaks of ("the class proceeding
                // (Court File No. T-402-19) was filed"), and so does one a sentence names after a word of its prose ("a
                // Notice of Discontinuance with the Court of Appeal for Court File No. A-290-21"); neither cites a decision.
                "court_file_grammar" => !(value[..start].ends_with('(') && value[hit.end..].starts_with(')'))
                    && (!matched.starts_with("Court") || !value[..start].strip_suffix(' ').is_some_and(|before| {
                        let word = &before[before.char_indices().rev().find(|(_, c)| !c.is_alphabetic())
                            .map_or(0, |(at, c)| at + c.len_utf8())..];
                        !word.is_empty() && word.chars().all(|c| c.is_lowercase())
                            && before.len() > word.len() && before[..before.len() - word.len()].ends_with(' ')
                    })),
                // An edition and year in parentheses cite a book only after its author and title ("Hill, Remedies § 3.1
                // (2d ed. 1977)").
                "book_edition_grammar" => value[work_style_start_above(value, start, styled.floor(start))..start]
                    .chars().any(char::is_alphabetic),
                _ => true,
            }
        };
        let hits: Vec<Hit> = match form.id {
            // The Charter's enacting instrument is its core; the title before it styles it. Without its title or "Part I
            // of", the instrument is the Constitution Act, 1982 or the Canada Act 1982 itself, not the Charter.
            "cite.ca.charter" => CHARTER.captures_all(value).flatten()
                .filter(|captures| captures.name("title").is_some() || captures.name("source")
                    .is_some_and(|source| source.as_str().starts_with("Part") || source.as_str().starts_with("partie")))
                .filter_map(|captures| captures.name("source").map(|source| source.range())).collect(),
            "cite.journal.article" => JOURNAL_ARTICLE.find_all(value).flatten().map(|matched| matched.range()).collect(),
            // An alternate or archived link written right after another one is that source's, not a source of its own.
            "cite.url" => {
                let mut link_end = None;
                ONLINE_SOURCE.find_all(value).filter_map(|matched| {
                    let link = link_core(value, matched.range());
                    let alternate = link_end.is_some_and(|end| alternate_link(value, end, link.start));
                    link_end = Some(link_end_with_closer(value, &link));
                    (!alternate).then_some(link)
                }).collect()
            }
            _ => form.matches(value, matches!(reason, "ca_statute_grammar" | "book_grammar")).into_iter()
                .filter(|(hit, groups)| keep(hit, groups)).map(|(hit, _)| hit).collect(),
        };
        found.extend(hits.into_iter().filter(|hit| holds_case(reason) || !in_case(hit.start))
            .map(|hit| Anchor::new(hit, (form.authority, reason))));
    }
    // A year in parentheses right after a report and closing its sentence is that report's date ("410 U.S. 113
    // (1973). Roe at 240"), no article's.
    found.retain(|anchor| !anchor.family.is_some_and(|(_, reason)| reason == "article_grammar")
        || !value[anchor.span.clone()].split_once(')').is_some_and(|(_, after)| after.starts_with('.'))
        || !primary.iter().any(|core| core.end <= anchor.span.start && value[core.end..anchor.span.start].trim().is_empty()
            && family(core).0 == Authority::Case));
    // An enactment the reproduced text of another names in its own history ("3 [Repealed, SOR/2009-223,
    // s. 4]", "(e) repealed AR 143/2011 s2 (4)") is that text's note, not a citation.
    found.retain(|anchor| !anchor.family.is_some_and(|(authority, _)| authority == Authority::Statute) || !{
        // Each character lowercases to at least one, whatever precedes it (but for a Greek sigma,
        // no letter of these words), so the thirteen read here come from the last sixteen.
        let before = value[..anchor.span.start].trim_end_matches([' ', ',']);
        let tail = before.char_indices().rev().nth(15).map_or(0, |(at, _)| at);
        let before = before[tail..].to_lowercase();
        before.ends_with("repealed") && !before.ends_with(" not repealed")
    });
    resolve(found, |anchor| &anchor.span)
}

/// A link without the sentence punctuation after it, or a closing bracket
/// that encloses it rather than belonging to it ("<https://example.org/a>.",
/// "[https://example.org/a]").
fn link_core(text: &str, mut link: Hit) -> Hit {
    // A link written without its scheme is found with the bracket that opens it.
    link.start = link.end - text[link.clone()].trim_start_matches(['<', ' ']).len();
    while let Some(last) = text[link.clone()].chars().next_back() {
        let unbalanced = |open: char| text[link.clone()].matches(open).count()
            < text[link.clone()].matches(last).count();
        let trailing = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '\u{2019}' | '\u{201d}' => true,
            ')' => unbalanced('('),
            ']' => unbalanced('['),
            '}' => unbalanced('{'),
            _ => false,
        };
        if !trailing || link.end - last.len_utf8() <= link.start { break; }
        link.end -= last.len_utf8();
    }
    link
}

/// The end of a link and of the bracket that encloses it ("<url>", "[url]").
fn link_end_with_closer(text: &str, link: &Hit) -> usize {
    let closer = match text[..link.start].chars().next_back() {
        Some('<') => '>',
        Some('[') => ']',
        _ => return link.end,
    };
    if text[link.end..].starts_with(closer) { link.end + closer.len_utf8() } else { link.end }
}

/// Only punctuation, brackets and spaces between one link and the next.
fn alternate_link(text: &str, end: usize, start: usize) -> bool {
    end <= start && text[end..start].chars().all(|character| javascript_whitespace(character)
        || ".,;:\\[<(".contains(character))
}

/// Where the words that introduce a link begin ("(June 2006), online: <"),
/// so the work they follow styles it; the link itself when none do.
fn link_lead_start(text: &str, link_start: usize, floor: usize) -> usize {
    let end = link_start - text[..link_start].strip_suffix(['<', '[']).map_or(0, |_| 1);
    let from = floor.max(end.saturating_sub(200)).min(end);
    (from..end).filter(|at| text.is_char_boundary(*at)).find(|&at| LINK_LEAD.find_screened(&text[at..end]).ok()
        .flatten().is_some_and(|found| found.start() == 0 && found.end() == end - at)).unwrap_or(link_start)
}

/// A link citation's extent: its own enclosing bracket and the alternate or
/// archived links written right after it, each with its bracket.
fn online_extent(text: &str, link: &Hit, limit: usize) -> usize {
    let mut end = link_end_with_closer(text, link);
    while let Some(next) = ONLINE_SOURCE.find_all(&text[end..limit.max(end)]).next() {
        let next = link_core(text, end + next.start()..end + next.end());
        if !alternate_link(text, end, next.start) { break; }
        end = link_end_with_closer(text, &next);
    }
    // The date it was visited closes the link: "<...> (last visited 1 July 2024)", and an
    // explanation in parentheses after it belongs to the citation.
    let end = end + ACCESS_DATE.find_screened(&text[end..limit.max(end)]).ok().flatten().map_or(0, |found| found.end());
    metadata::citation_parenthetical(text, end, limit.max(end)).map_or(end, |range| range.end)
}

/// Whether the journal grammar reads all of a core: the one family [`occurrence_family`] names a journal.
fn journal_core(core: &str) -> bool {
    JOURNAL_PATTERN.find_screened(core).is_some_and(|hit| hit.start() == 0 && hit.end() == core.len())
}

/// A family and the reason that names it: (case, "reporter_grammar"). A family is the authority its core is styled
/// and claimed as ([`crate::classify::Reading::family`]).
type Family = (Authority, &'static str);

/// A core's occurrence family, not its registry identity.
fn occurrence_family(core: &str) -> Family {
    if journal_core(core) {
        return (Authority::Journal, "journal_grammar");
    }
    let whole = |span: Hit| span.start == 0 && span.end == core.len();
    #[cfg(feature = "us")]
    if crate::us::is_law(core) { return (Authority::Statute, "statute_grammar"); }
    if let Some(captures) = crate::classify::ROUTING.captures(core) {
        if whole(captures.get(0).unwrap().range()) {
            return if captures.name("ca_statute").is_some() {
                (Authority::Statute, "provider_statute_routing")
            } else { (Authority::Case, "provider_routing") };
        }
    }
    if REPORTER_PATTERN.find_screened(core).ok().flatten().is_some_and(|hit| whole(hit.start()..hit.end())) {
        return (Authority::Case, "reporter_grammar");
    }
    (if core.contains("CanLII") { Authority::Case } else { Authority::Unknown }, "citation_grammar")
}

#[cfg_attr(not(feature = "us"), allow(unused_variables))]
fn citation_anchors(value: &str, options: &Options, scopes: &[usize], enrich: bool) -> Vec<Anchor> {
    // A kind of authority left out is not read: the name scan reads reports and journals, the US grammars those and
    // statutes.
    let reports = options.reads_authority(&[Authority::Case, Authority::Journal]);
    let reads_us = options.reads_us() && options.reads_authority(&[Authority::Case, Authority::Journal, Authority::Statute]);
    let extended_us = options.us_forms();
    let (mut found, reporters) = primary_ranges(value);
    // A report whose year OCR garbled, read repaired, replaces what the grammars read of it unrepaired.
    let mut repaired = if options.ocr_repairs { repaired_reports(value) } else { Vec::new() };
    if !repaired.is_empty() {
        found.retain(|hit| !repaired.iter().any(|(span, _)| hit.start < span.end && span.start < hit.end));
        found.extend(repaired.iter().map(|(span, _)| span.clone()));
    }
    // The registry's named rows read every report, neutral citation and journal citation by a name they give, however
    // the writer spaced it ("248 Nfld. & P.E.I.R. 64", "(1989), 49 N .B .R . 144") ([`named_reports`]). A report or
    // journal citation is read from what they read of it ([`named_reading`]). Without `reports` (no case or journal
    // read) none is read.
    let named = if reports {
        named_reports(value, &named_selection(options.jurisdictions.as_deref(), reads_us, options.reporter_names, extended_us), reads_us)
    } else { Vec::new() };
    let mut readings: Vec<(Hit, crate::classify::Reading)> = named.iter()
        .filter_map(|named| named_reading(value, named).map(|reading| (named.span.clone(), reading))).collect();
    found.extend(named.iter().map(|named| named.span.clone()));
    // The US forms read their own forms (laws, custom reporters, short forms) and give the reports the named rows read
    // by a name they spell their editions.
    #[cfg(feature = "us")]
    if reads_us { found.extend(crate::us::citation_spans(value, extended_us)); }
    #[cfg(feature = "us")]
    let mut captured = if reads_us && enrich { crate::us::find(value, extended_us, &named) } else { Vec::new() };
    found.retain(|hit| !numbered_on(&value[hit.end..]) && !no_report(value, hit.clone()));
    #[cfg(feature = "us")]
    captured.retain(|matched| !numbered_on(&value[matched.span.end..]) && !no_report(value, matched.span.clone()));
    // A (year) volume publication page block the citation grammar read only
    // part of is one citation: "(2023) 57:3 RJT 487" is not the issue "3 RJT
    // 487", and "(2021), 25 Can. Crim L Rev 255" is not "(2021), 25 Can.".
    // The block keeps the family its publication names ("(1879), 5 Ex D 264"
    // is a case).
    // Each core's occurrence family, read once however many readings ask it.
    let families = std::cell::RefCell::new(std::collections::HashMap::new());
    let family = |core: &Hit| *families.borrow_mut().entry(core.clone()).or_insert_with(|| occurrence_family(&value[core.clone()]));
    let mut secondary = secondary_hits(value, &found, &family, options.styles.as_deref());
    let mut primary = Vec::new();
    for hit in &resolve(found, |hit| hit) {
        // A treaty series block ("Can TS 1994 No 2") holds the number the in-text grammar reads, and a gazette page
        // ("1991 GOQ 2, 1447") the year, capitals and number it reads as a decision. A block of just a report or journal
        // citation the named rows read is that citation, styled as its grammar reads it ("(2031), 25 Can Crim L Rev 255"
        // after the article's title), but where the hit is read from its text repaired.
        let read_repaired = repaired.iter().any(|(span, _)| span == hit);
        match secondary.iter_mut().find(|whole| whole.family.is_some_and(|(_, reason)| holds_case(reason))
            && whole.span.start <= hit.start && hit.end <= whole.span.end && (whole.span != *hit || !read_repaired
                && whole.family.is_some_and(|(_, reason)| reason == "article_grammar")
                && readings.iter().any(|(span, _)| span == hit))) {
            Some(whole) => if whole.reading.is_none() && whole.family.is_some_and(|(_, reason)| reason == "article_grammar") {
                // A report or journal citation the named rows read is read as they read it, the block styling it.
                match readings.iter().position(|(span, _)| whole.span.start <= span.start && span.end <= whole.span.end) {
                    Some(at) => whole.reading = Some(readings.swap_remove(at).1),
                    None => whole.read(value),
                }
                if let Some(kind) = whole.reading.as_ref().map(|reading| reading.family().0).filter(|kind| *kind != Authority::Unknown) {
                    whole.family = Some((kind, "article_grammar"));
                }
            },
            // A report written right before ", supra" is the short title a supra names ("Nortel
            // 2014, supra note 15"), never a citation of its own.
            None if SUPRA_AFTER.is_match_screened(&value[hit.end..]) => {}
            None => match repaired.iter().position(|(span, _)| span == hit) {
                Some(at) => {
                    let reading = repaired.swap_remove(at).1;
                    primary.push(Anchor { reading: Some(reading.clone()), repaired: true, ..Anchor::new(hit.clone(), reading.family()) });
                }
                // A report or journal citation the named rows read keeps the family the grammars give its text, which
                // styles it, but where they classify none ("(1853-55), 2 N.S.R. 31"); its reading is the named rows'.
                None => {
                    let family = family(hit);
                    match readings.iter().position(|(span, _)| span == hit) {
                        Some(at) => {
                            let reading = readings.swap_remove(at).1;
                            let family = if family.0 == Authority::Unknown { reading.family() } else { family };
                            primary.push(Anchor { reading: Some(reading), ..Anchor::new(hit.clone(), family) });
                        }
                        None => primary.push(Anchor::new(hit.clone(), family)),
                    }
                }
            },
        }
    }
    // A case claims its style of cause, and a style of cause can read as a
    // statute title ("Re Residential Tenancies Act, 1979, [1981] 1 SCR 714")
    // or as a work title; nothing inside that prefix is a second authority.
    let mut claimed = Vec::with_capacity(primary.len());
    let mut floor = 0;
    for hit in &primary {
        // A style of cause never swallows a statute the secondary grammars found before it, nor a decision they read
        // by a tribunal's identifier or a database's ("Fen v Videotron, 2022 Comp Trib 3, 2022 CanLII 9498"), nor a
        // publication they read by year, volume and page ("Nicholson v StDenis (1974) 4 O.R. (2d) 480, (1974) 48 D.L.R.
        // (3d) 344"), a book by its imprint ("(Deerfield, Ill.: Clark Boardman, 1994)") or a link.
        // A report read from its text repaired displaces no reading before it ("(1842), 10 M. & W. 478, at pp. 481-482,
        // 152 E.R . 558").
        let secondary_end = secondary.iter().filter(|anchor| (hit.repaired || anchor.family.is_some_and(|(kind, reason)|
                kind == Authority::Statute || kind == Authority::Book || reason == "neutral_grammar" || reason == "database_grammar"
                    || reason == "article_grammar" || reason == "online_grammar"))
            && anchor.span.end <= hit.span.start).map(|anchor| anchor.span.end).max().unwrap_or(0);
        let start = if hit.family.is_some_and(|(kind, _)| kind == Authority::Case) {
            case_style_start(value, hit.span.start, floor.max(secondary_end).max(scope_floor(scopes, hit.span.start)))
        } else {
            hit.span.start
        };
        claimed.push(start..hit.span.end);
        floor = hit.span.end;
    }
    // The primary hit wins when a secondary span overlaps it.
    let mut anchors = secondary
        .into_iter()
        .filter(|anchor| {
            !claimed
                .iter()
                .any(|hit| anchor.span.start < hit.end && hit.start < anchor.span.end)
        })
        .collect::<Vec<_>>();
    anchors.extend(primary);
    anchors.sort_by_key(|anchor| anchor.span.start);
    // These are the complete native anchors. Added source discoveries
    // must not truncate their occurrence pinpoints or suppress their references.
    if !enrich { return anchors; }
    // Primary and secondary occurrences are selected before Eyecite attaches
    // source tokens. Source-only discoveries cannot displace native extents.
    #[cfg(feature = "us")]
    {
    let mut additional = Vec::new();
    for matched in captured {
        let index = anchors.partition_point(|anchor| anchor.span.end <= matched.span.start);
        let native = anchors.get_mut(index).filter(|anchor| anchor.span.start < matched.span.end);
        // A source token that opens before a native citation and ends inside it read across that citation's
        // start: a party named like a nominative reporter takes the year of the neutral citation after it as its
        // page ("Smith v Thompson, 2019 SCC 14" is no "Thompson, 2019"). The native citation keeps its reading.
        if native.as_ref().is_some_and(|anchor| matched.span.start < anchor.span.start && matched.span.end < anchor.span.end) {
            continue;
        }
        // A repaired report keeps the reading its registered reporter gives it.
        if native.as_ref().is_some_and(|anchor| anchor.repaired) { continue; }
        let mut reading = crate::classify::extracted(&value[matched.span.clone()], matched.fields, matched.short_at);
        if let Some(anchor) = native {
            if anchor.span.start < matched.span.start && reading.fields.year.is_none() {
                if anchor.reading.is_none() { anchor.read(value); }
                reading.fields.year = anchor.reading.as_mut().and_then(|native| native.fields.year.take());
            }
            anchor.source_span = (anchor.span != matched.span).then_some(matched.span);
            anchor.reading = Some(reading);
        } else {
            additional.push(Anchor { span: matched.span, family: Some(reading.family()), reading: Some(reading), ..Anchor::default() });
        }
    }
    anchors.extend(additional);
    }
    anchors.sort_by_key(|anchor| anchor.span.start);
    // Eyecite's captured fields already supply their reading. Parse only the
    // remaining native families, instead of parsing then replacing those fields.
    for anchor in anchors.iter_mut().filter(|anchor| anchor.reading.is_none()) { anchor.read(value); }
    // Carry the splitter grammar's recognized reporter fields without replacing native extents
    // or pinned Eyecite readings. Its permissive boundary pattern alone does
    // not establish a citation; the registry or direct alias evidence does.
    let mut additional = Vec::new();
    for span in reporters {
        if no_report(value, span.clone()) || numbered_on(&value[span.end..]) { continue; }
        let next = anchors.partition_point(|anchor| anchor.span.end <= span.start);
        let overlap = anchors.get_mut(next).filter(|anchor| anchor.span.start < span.end);
        if overlap.as_ref().is_some_and(|anchor| span.start >= anchor.span.start || anchor.span.end > span.end
            || anchor.reading.as_ref().is_some_and(|reading| reading.source_captured())) { continue; }
        let mut source = Anchor::new(span.clone(), (Authority::Case, "reporter_grammar"));
        source.read(value);
        let registered = source.reading.as_ref().and_then(|reading| reading.fields.reporter.as_deref())
            .is_some_and(|surface| !crate::registry::registry().reporters_by_surface(surface).is_empty()
                || !crate::registry::registry().journals_by_surface(surface).is_empty());
        if !registered && !crate::aliases::observed_form(&value[span.clone()]) { continue; }
        if let Some(anchor) = overlap {
            anchor.source_span = Some(span);
            anchor.reading = source.reading;
        } else {
            additional.push(source);
        }
    }
    anchors.extend(additional);
    anchors.sort_by_key(|anchor| anchor.span.start);
    // A (year) volume publication page block keeps the family its publication
    // names, as one holding a citation core does above, so it is styled as that
    // family is: a law report or a court's identifier by the parties ("Lark v
    // Lark (2003) 2 SCR 118", "Doe (AB) v Roe (CD) (2029) ABQB 812"), a
    // periodical by the author and title in front of it ("…, “Fen Law” (2027),
    // 71 Crim LQ 212").
    for anchor in &mut anchors {
        let read = anchor.reading.as_ref().map(|reading| reading.family().0);
        let family = match (anchor.family, read) {
            (Some((Authority::Journal, reason)), Some(Authority::Case)) => Some((Authority::Case, reason)),
            (Some((Authority::Case, reason)), Some(Authority::Journal)) => Some((Authority::Journal, reason)),
            _ => continue,
        };
        let core = &value[anchor.span.clone()];
        if JOURNAL_ARTICLE.find_screened(core).ok().flatten().is_some_and(|block| block.start() == 0 && block.end() == core.len()) {
            anchor.family = family;
        }
    }
    anchors
}

#[cfg_attr(not(feature = "us"), allow(unused_variables, unused_mut))]
pub(crate) fn citation_hits(value: &str) -> Vec<Hit> {
    let (mut spans, _) = primary_ranges(value);
    let reads_us = cfg!(feature = "us");
    spans.extend(named_reports(value, &named_selection(None, reads_us, true, true), reads_us).into_iter().map(|named| named.span));
    #[cfg(feature = "us")]
    spans.extend(crate::us::citation_spans(value, true));
    resolve(spans, |span| span)
}

/// How the registry's named rows are read ([`crate::named`]) for a reading: the rows of `jurisdictions`, the registry's
/// own with `authored` ([`Options::reporter_names`]) and reporters-db's with the US forms, a short form's "at" with the
/// US forms, and a Roman page with their extended forms. Legislation stays with its own grammars.
pub(crate) fn named_selection(jurisdictions: Option<&[String]>, reads_us: bool, authored: bool, roman_pages: bool) -> crate::named::Selection {
    crate::named::Selection { jurisdictions: jurisdictions.map(<[String]>::to_vec), authored,
        upstream: cfg!(feature = "us") && reads_us, short: reads_us, roman_pages }
}

/// The reading of a report or journal citation the named rows read, from what they read of it: its year, volume, name
/// and page, classified as a reporter grammar's capture is ([`crate::classify::reported_fields`]), its year in brackets
/// or parentheses as the writer opened it. A volume that is the bracketed year itself ("[1956] S.C.R. 3", a year-volume
/// report) is its year, as the reporter grammar captures it. A neutral citation is read as its grammar reads it.
fn named_reading(value: &str, named: &crate::named::Named) -> Option<crate::classify::Reading> {
    if named.rows.iter().chain(&named.variations).any(|row| row.table == crate::named::Table::Courts) { return None; }
    let group = |name: &str| named.group(value, name).map(str::to_owned);
    let core = &value[named.span.clone()];
    let open = core.chars().next().filter(|opening| matches!(opening, '[' | '(')).map(String::from);
    let (mut year, mut volume) = (group("year").or_else(|| group("year_parenthesized")), group("volume"));
    if year.is_none() && open.is_some() && volume.as_deref().is_some_and(|volume| core[1..].starts_with(volume)) {
        year = volume.take();
    }
    // A name written with a space before a period is read closed up ("Harv . L. Rev."), and with the words its shape
    // writes before the volume ("L.R. Ex." of "(1866) L.R. 1 Ex. 265").
    let head = value[named.span.start..named.name.start].trim_end().trim_end_matches(|character: char| character.is_ascii_digit());
    let head = match head.find([')', ']']) { Some(at) if head.starts_with(['(', '[']) => &head[at + 1..], _ => head };
    let words = head.trim_matches(|character: char| character == ',' || character.is_whitespace());
    let reporter = closed_up(named.group(value, "reporter")?);
    let reporter = if words.chars().any(char::is_alphabetic) { format!("{words} {reporter}") } else { reporter };
    let fields = Fields { year, volume, reporter: Some(reporter), page: group("page"), ..Fields::default() };
    // McGill's list of abbreviations, unverified, names report series among its journals ("C.L.A.S."): a citation its
    // rows alone name is a journal's where it is written as one ("(1989) 14 C.L.A.S. 63", not "(1988), 10 C.L.A.S. 97").
    let rows = || named.rows.iter().chain(&named.variations);
    let journal = rows().all(|row| row.table == crate::named::Table::Journals)
        && (rows().any(|row| row.source != "mcgill") || journal_core(core));
    Some(crate::classify::reported_fields(fields, journal, group("issue").is_some(), open, named.short_at))
}

/// The reports, neutral citations and journal citations the named rows read in `value`, screened as the in-text
/// grammar's are: a volume is on its name's line ("NO. 1\nS.C. 1976-77" is a heading's number above a statute), and a
/// month or a plain word is no reporter but where the registry writes it so ("2021 CBC 2021" is no Collier's
/// Bankruptcy Cases), or the US forms read it. A name and page alone, with no volume or year, is a party's name before
/// a citation ("R v Chase, 1987 CanLII 23" is no page of Chase's reports), a page followed by a slash and digits a
/// number and year ("O. Reg. 329/04" is no page of Reg.), and one followed by a chapter a statute's year ("166 SC 1919, c
/// 68", a note's number before the Statutes of Canada).
#[cfg_attr(not(feature = "us"), allow(unused_variables))]
pub(crate) fn named_reports(value: &str, selection: &crate::named::Selection, reads_us: bool) -> Vec<crate::named::Named> {
    crate::named::find(value, selection).into_iter().filter(|named| {
        let head = value[named.span.start..named.name.start].trim_end();
        let core = named.span.start + head.trim_end_matches(|character: char| character.is_ascii_digit()).len();
        // Whether the US forms read it, asked last: the checks are pure, so their order changes nothing.
        #[cfg(feature = "us")]
        let us = || reads_us && crate::us::named_match(value, named).is_some();
        #[cfg(not(feature = "us"))]
        let us = || false;
        // A shape that writes words of the name before its volume ("L.R. 1 Ex. 265") is no volume, word and page.
        let framed = head[..core - named.span.start].chars().any(char::is_alphabetic);
        !value[core..named.name.start].contains('\n')
            && named.groups.iter().any(|(group, _)| matches!(group.as_str(), "volume" | "year" | "year_parenthesized"))
            && !value[named.span.end..].strip_prefix('/').is_some_and(|rest| rest.starts_with(|character: char| character.is_ascii_digit()))
            && !chapter_after(&value[named.span.end..])
            && (framed || !month_reporter(&value[core..named.span.end]) && !word_reporter(&value[core..named.span.end]) || us())
    }).collect()
}

/// Whether a statute's chapter follows: ", c 68", ", ch. C-46", ", chap 5".
fn chapter_after(after: &str) -> bool {
    let rest = after.strip_prefix(',').unwrap_or(after).trim_start();
    ["chap", "ch", "c"].iter().find_map(|label| rest.strip_prefix(label)).is_some_and(|rest| {
        let rest = rest.strip_prefix('.').unwrap_or(rest);
        let spaced = rest.trim_start();
        spaced.len() < rest.len() && spaced.starts_with(|character: char| character.is_alphanumeric())
    })
}

/// A core with the whitespace before each period closed up, as its reading takes it ("49 N.B.R. 144").
fn closed_up(core: &str) -> String {
    let mut closed = String::with_capacity(core.len());
    for character in core.chars() {
        if character == '.' { closed.truncate(closed.trim_end().len()); }
        closed.push(character);
    }
    closed
}

/// Reports whose year OCR garbled ([`Options::ocr_repairs`]), each with its reading: a bracketed year whose closing
/// bracket was read as a 1, the bracket left open on its line ("[19381 2 All E.R. 602" for "[1938] 2 All E.R. 602"),
/// and a year's leading 1 read as a letter l or I ("(l915)", "[I967]"). The citation grammars read a copy of the text
/// with each repair made in place, which keeps every offset; a report found only there counts where the registry knows
/// its reporter or journal and one of its reporters ran that year.
fn repaired_reports(value: &str) -> Vec<(Hit, crate::classify::Reading)> {
    let bytes = value.as_bytes();
    let mut view = bytes.to_vec();
    let mut repairs = Vec::new();
    for at in 0..bytes.len() {
        if !matches!(bytes[at], b'[' | b'(') || at + 6 > bytes.len() { continue; }
        let year = |digits: &[u8]| digits.iter().all(u8::is_ascii_digit) && matches!(&digits[..2], b"17" | b"18" | b"19" | b"20");
        let closer = if bytes[at] == b'[' { b']' } else { b')' };
        if bytes[at] == b'[' && year(&bytes[at + 1..at + 5]) && bytes[at + 5] == b'1'
            && bytes.get(at + 6).is_some_and(u8::is_ascii_whitespace)
            && !bytes[at + 1..].iter().take_while(|byte| **byte != b'\n').any(|byte| *byte == b']') {
            view[at + 5] = b']';
            repairs.push(at + 5);
        } else if matches!(bytes[at + 1], b'l' | b'I') && bytes[at + 5] == closer
            && year(&[b'1', bytes[at + 2], bytes[at + 3], bytes[at + 4]]) {
            view[at + 1] = b'1';
            repairs.push(at + 1);
        }
    }
    if repairs.is_empty() { return Vec::new(); }
    let view = String::from_utf8(view).expect("replacing ASCII bytes with ASCII keeps UTF-8");
    let (mut hits, reporters) = primary_ranges(&view);
    hits.extend(reporters);
    let registry = crate::registry::registry();
    let holds = |hit: &Hit| {
        let first = repairs.partition_point(|&at| at < hit.start);
        repairs.get(first).is_some_and(|&at| at < hit.end)
    };
    resolve(hits.into_iter().filter(|hit| holds(hit)).collect(), |hit| hit).into_iter().filter_map(|span| {
        let reading = crate::classify::read(&view[span.clone()], "reporter_grammar")?;
        let surface = reading.fields.reporter.as_deref().filter(|_| reading.reported())?;
        let reporters = registry.reporters_by_surface(surface);
        if reporters.is_empty() && registry.journals_by_surface(surface).is_empty() { return None; }
        let year = reading.fields.year.as_deref().and_then(|year| year.parse::<u16>().ok())?;
        if !reporters.iter().any(|(reporter, _)| crate::classify::holds_year(reporter, year)) { return None; }
        Some((span, reading))
    }).collect()
}

fn primary_ranges(value: &str) -> (Vec<Hit>, Vec<Hit>) {
    let mut found = CITATION_PATTERN.find_all(value)
        .filter(|matched| !month_reporter(matched.as_str()) && !word_reporter(matched.as_str()))
        .map(|matched| matched.start()..matched.end())
        .collect::<Vec<_>>();
    // Reports are completed only at an already recognized start.
    let reporters = REPORTER_PATTERN.find_all(value).flatten()
        .map(|matched| matched.start()..matched.end()).collect::<Vec<_>>();
    for matched in &reporters {
        if let Some(hit) = found.iter_mut().find(|hit| hit.start == matched.start) {
            hit.end = hit.end.max(matched.end);
        }
    }
    (found, reporters)
}

/// What follows a page that makes it a number in a series of its own: a transcript index's
/// page and line ("15:11 Jordan's 6:6,14" reads "Jordan's" at page 6, line 6) and a legal land
/// description's section, township and range ("39143 NW 35-51-27 W4M"). A report's page is
/// never followed by either.
fn numbered_on(after: &str) -> bool {
    let digits = |text: &str| text.len() - text.trim_start_matches(|character: char| character.is_ascii_digit()).len();
    if let Some(rest) = after.strip_prefix(':') { return digits(rest) > 0; }
    after.strip_prefix('-').is_some_and(|rest| {
        let first = digits(rest);
        first > 0 && rest[first..].strip_prefix('-').is_some_and(|rest| digits(rest) > 0)
    })
}

/// Volume, reporter and page read where there is no report: a date's month and day followed by its
/// year ("2799 Mar 12, 2024 to …"), the halves of numbers written with thousands separators
/// ("Kinship 12,500 Foster 36,700"), and a contents line's page after its dot leader ("……… 8 A.
/// 263 ALBERTA IS ENTITLED").
fn no_report(value: &str, hit: Hit) -> bool {
    let before = value[..hit.start].trim_end_matches([' ', '\t']);
    let after = &value[hit.end..];
    let digits = |text: &str| text.len() - text.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let dated = REPORTER_MONTH.captures_screened(&value[hit.clone()]).is_some_and(|captures| captures.name("month").is_some())
        && after.strip_prefix(", ").is_some_and(|rest| modern_year(&rest[..digits(rest)]));
    // A group after a thousands separator is three digits; a year after a comma with no space is the next citation's
    // ("2007 CarswellNS 470,2007 NSSM 64").
    let thousands = value[..hit.start].strip_suffix(',').is_some_and(|rest| rest.ends_with(|c: char| c.is_ascii_digit()))
            && digits(&value[hit.start..]) == 3
        || after.strip_prefix(',').is_some_and(|rest| digits(rest) == 3);
    let leader = before.ends_with("...") || before.ends_with('\u{2026}');
    dated || thousands || leader
}

/// A date the in-text grammar read as volume, reporter and page ("12 Feb 2030",
/// "[2030] May 5"): a month name is never an unregistered reporter, though one
/// written exactly as a registered reporter is ("12 APR 345").
fn month_reporter(hit: &str) -> bool {
    REPORTER_MONTH.captures_screened(hit).and_then(|captures| captures.name("month")).is_some_and(|month| {
        !written_reporter(month.as_str())
    })
}

/// Whether a reporter is registered written exactly so: an edition's abbreviation or a variation.
fn written_reporter(surface: &str) -> bool {
    crate::registry::registry().reporters_by_surface(surface).iter().any(|(reporter, _)|
        reporter.editions.iter().any(|edition| edition.abbreviation == surface) || reporter.variations.contains_key(surface))
}

/// A paragraph, heading, telephone number or clerk's stamp read as volume, reporter and page
/// around one plain word ("34 Conclusion 35", "59 ARTICLE 9", "2921 Facsimile 403", a stamp's
/// "2025", "EDMONTON" and "12" on lines of their own): an ordinary word is never an unregistered
/// reporter, and an all-capital word after a year is a neutral citation's court unless it names
/// none and reads as a stamp or a date.
fn word_reporter(hit: &str) -> bool {
    REPORTER_WORD.captures_screened(hit).is_some_and(|captures| {
        let word = captures.name("word").unwrap().as_str();
        let year = captures.name("volume").is_some_and(|volume| modern_year(volume.as_str()));
        let registry = crate::registry::registry();
        // An unregistered court on a line of its own, of two letters, or numbering its decision
        // like a year ("2023 AT 3" from "2023 AT 3:00 PM", "2021 CBC 2021") is no court.
        let page_year = captures.name("page").is_some_and(|page| modern_year(page.as_str()));
        let unnamed = registry.courts_by_surface(word).is_empty()
            && (hit.contains('\n') || word.len() <= 2 || page_year);
        !(year && word.chars().all(|character| character.is_ascii_uppercase()) && !unnamed)
            && !written_reporter(word)
    })
}

/// Trim a candidate styled start: drop any leading signal ("See also", "Cf")
/// and reject a span that opens inside a parenthetical.
fn style_span_start(text: &str, mut start: usize, core_start: usize) -> Option<usize> {
    // Extracted PDF notes can put the footnote number on its own line before
    // the authority. A work-style match may otherwise consume that number.
    if start == 0 || text[..start].ends_with('\n') {
        if let Some(line_end) = text[start..core_start].find('\n') {
            let line = text[start..start + line_end].trim_end_matches('\r');
            if !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit()) {
                start += line_end + 1;
            }
        }
    }
    for _ in 0..4 {
        let window = &text[start..core_start];
        let Some(signal) = SIGNAL_PREFIX.find_screened(window).or_else(|| INTRODUCTORY_PREFIX.find_screened(window)) else {
            break;
        };
        start += signal.end();
    }
    // A style of cause must have balanced parentheses: the digit-tolerant
    // name grammar may otherwise start mid-parenthetical ("1998) v. Smith").
    let mut depth = 0i32;
    for character in text[start..core_start].chars() {
        if character == '(' {
            depth += 1;
        } else if character == ')' {
            depth -= 1;
            if depth < 0 {
                return None;
            }
        }
    }
    (depth == 0).then_some(start)
}

/// For every byte of `window`, whether it sits outside quotes, parentheses
/// and brackets (and outside a URL, whose `;` is not a delimiter).
pub(crate) fn top_level(window: &str) -> Vec<bool> {
    let masked = ONLINE_SOURCE.find_all(window)
        .map(|matched| matched.start()..matched.end())
        .collect::<Vec<_>>();
    let mut positions = vec![false; window.len() + 1];
    let (mut round, mut square, mut curly, mut smart, mut straight) = (0u32, 0u32, 0u32, false, false);
    let mut masked_index = 0;
    for (index, character) in window.char_indices() {
        while masked_index < masked.len() && index >= masked[masked_index].end { masked_index += 1; }
        if masked.get(masked_index).is_some_and(|range| range.contains(&index)) {
            continue;
        }
        positions[index] = !smart && !straight && round == 0 && square == 0 && curly == 0;
        let quoted = smart || straight;
        match character {
            '\u{201c}' => smart = true,
            '\u{201d}' => smart = false,
            '"' => straight = !straight,
            '(' if !quoted => round += 1,
            ')' if !quoted => round = round.saturating_sub(1),
            '[' if !quoted => square += 1,
            ']' if !quoted => square = square.saturating_sub(1),
            '{' if !quoted => curly += 1,
            '}' if !quoted => curly = curly.saturating_sub(1),
            _ => {}
        }
    }
    positions[window.len()] = !smart && !straight && round == 0 && square == 0 && curly == 0;
    positions
}

/// Raise `floor` past the last semicolon or sentence end before the
/// anchor, so a styled span never reaches back over the delimiter that
/// separates it from the authority in front of it. A title's own punctuation
/// is no such delimiter: one inside a quotation the window holds whole ("Why
/// Ferns? Notes on …", "Reeds; or, …") is passed over.
pub(crate) fn styled_floor(text: &str, floor: usize, core_start: usize) -> usize {
    let window = &text[floor..core_start];
    let quoted = quotations(window);
    STYLED_FLOOR.find_all(window)
        .filter(|matched| !quoted.iter().any(|quote| quote.start < matched.start() && matched.end() <= quote.end))
        .filter(|matched| !ends_no_sentence(matched.as_str(), &window[matched.end()..], &text[floor + matched.end()..]))
        .last()
        .map_or(floor, |matched| floor + matched.end())
}

/// A floor match that ends no sentence: an abbreviation's period before a parenthesis or a lowercase word the window
/// holds (`after`: "Tacora Resources Inc. (Re)", "Fen Mills Ltd. v Ash"), and a title's own question or exclamation mark
/// before a parenthesis, which may open the core itself (`rest`, the text past the match: "Who's Afraid of Gender? (New
/// York: Knopf, 2024)").
fn ends_no_sentence(matched: &str, after: &str, rest: &str) -> bool {
    let matched = matched.trim_end();
    matched.ends_with('.') && after.starts_with(|character: char| character == '(' || character.is_lowercase())
        || matched.ends_with(['?', '!']) && rest.starts_with('(')
}

/// The quotations `window` holds whole, each from its opening mark to the mark
/// that closes it. Curly quotations nest; straight ones pair in turn.
fn quotations(window: &str) -> Vec<Hit> {
    let mut found = Vec::new();
    let (mut depth, mut opened, mut straight) = (0usize, 0, None);
    for (at, character) in window.char_indices() {
        match character {
            '\u{201c}' => {
                if depth == 0 { opened = at; }
                depth += 1;
            }
            '\u{201d}' if depth > 0 => {
                depth -= 1;
                if depth == 0 { found.push(opened..at); }
            }
            '"' if depth == 0 => match straight.take() {
                Some(start) => found.push(start..at),
                None => straight = Some(at),
            },
            _ => {}
        }
    }
    found
}

fn scope_floor(scopes: &[usize], at: usize) -> usize {
    scopes[..scopes.partition_point(|&start| start <= at)]
        .last()
        .copied()
        .unwrap_or(0)
}

/// A text's `style.floor` matches and the quotations it holds whole, found once for the many styles read back to its
/// start ([`styled_floor`] from 0). The grammar reads nothing past a match's end, so each whole-text match that ends
/// before a core is one `&text[..core]` holds; only the text after the last of them is read again. Quotation marks are
/// read left to right, so the quotations closed before a core are the ones `&text[..core]` holds.
struct StyledFloors<'t> {
    text: &'t str,
    found: OnceLock<(Vec<Hit>, Vec<Hit>)>,
}

impl<'t> StyledFloors<'t> {
    fn new(text: &'t str) -> Self {
        Self { text, found: OnceLock::new() }
    }

    /// [`styled_floor`] from the text's start.
    fn floor(&self, core_start: usize) -> usize {
        let (found, quotes) = self.found.get_or_init(||
            (STYLED_FLOOR.find_all(self.text).map(|found| found.range()).collect(), quotations(self.text)));
        let window = &self.text[..core_start];
        let kept = found.partition_point(|hit| hit.end < core_start);
        let mut matches = found[..kept].to_vec();
        let mut at = matches.last().map_or(0, |hit| hit.end);
        // The grammar matches no empty text (it ends on a space), so each search starts where the last match ended.
        while let Some(next) = STYLED_FLOOR.find_at(window, at) {
            at = next.end();
            matches.push(next.range());
        }
        // Quotations close in order, so those `window` holds are a prefix.
        let quoted = &quotes[..quotes.partition_point(|quote| quote.end < core_start)];
        matches.iter().rev()
            .find(|matched| !quoted.iter().any(|quote| quote.start < matched.start && matched.end <= quote.end)
                && !ends_no_sentence(&window[matched.start..matched.end], &window[matched.end..], &self.text[matched.end..]))
            .map_or(0, |matched| matched.end)
    }
}

fn matched_style(
    pattern: &impl GroupStart,
    group: &str,
    text: &str,
    core_start: usize,
    floor: usize,
) -> usize {
    matched_style_above(pattern, group, text, core_start, styled_floor(text, floor, core_start))
}

/// [`matched_style`] above a styled floor already found ([`styled_floor`]).
fn matched_style_above(pattern: &impl GroupStart, group: &str, text: &str, core_start: usize, floor: usize) -> usize {
    pattern
        .group_start(group, &text[floor..core_start])
        .and_then(|start| style_span_start(text, floor + start, core_start))
        .unwrap_or(core_start)
}

/// The Act title a statute citation is styled with ("Criminal Code, RSC 1985").
/// The Act's title, past the Part or Division of it the text names ("Division I of Part III of the
/// Bankruptcy and Insolvency Act" is the Bankruptcy and Insolvency Act).
fn statute_style_start(text: &str, core_start: usize, floor: usize) -> usize {
    statute_style_start_above(text, core_start, paragraph_floor(text, floor, core_start))
}

/// [`statute_style_start`] above a paragraph floor already found.
fn statute_style_start_above(text: &str, core_start: usize, paragraph: usize) -> usize {
    let start = matched_style(&*STATUTE_TITLE, "title", text, core_start, paragraph);
    let part = STATUTE_PART.find_screened(&text[start..core_start]).filter(|found| found.start() == 0).map_or(0, |found| found.end());
    if part > 0 && text[start + part..core_start].starts_with(char::is_uppercase) { start + part } else { start }
}

/// A treaty's title, read past its signature date ("Convention ..., 4 November
/// 1950, 213 UNTS 221").
fn treaty_style_start(text: &str, core_start: usize, floor: usize) -> usize {
    let title_end = TRAILING_DATE.find_screened(&text[floor..core_start])
        .map_or(core_start, |date| floor + date.start());
    let start = statute_style_start(text, title_end, floor);
    if start < title_end {
        start
    } else {
        core_start
    }
}

/// The author and work title a secondary source is styled with.
fn work_style_start(text: &str, core_start: usize, floor: usize) -> usize {
    work_style_start_above(text, core_start, styled_floor(text, floor, core_start))
}

/// [`work_style_start`] above a styled floor already found ([`styled_floor`]).
fn work_style_start_above(text: &str, core_start: usize, floor: usize) -> usize {
    let quoted = matched_style_above(&*QUOTED_WORK, "work", text, core_start, floor);
    if quoted < core_start {
        return quoted;
    }
    // An unsigned work opens with its quoted title where the work begins: past
    // the floor, a note number and any signal, never in running text.
    let blank = text[floor..core_start].len() - text[floor..core_start].trim_start_matches(javascript_whitespace).len();
    if let Some(opening) = style_span_start(text, floor + blank, core_start) {
        if let Some(work) = QUOTED_TITLE.group_start("work", &text[opening..core_start]) {
            return opening + work;
        }
    }
    // The author's and the plain title's styles are read above the floor found again from this one, whose window
    // reads its quotations from here.
    let floor = styled_floor(text, floor, core_start);
    let authored = matched_style_above(&*AUTHORED_WORK, "work", text, core_start, floor);
    if authored < core_start {
        return authored;
    }
    matched_style_above(&*PLAIN_WORK, "work", text, core_start, floor)
}

/// Past the label of a numbered paragraph and a leading "In" that open the
/// sentence a case is cited in ("In R v Oak-Elm, 2030 BCPC 512", "12. Smith
/// v Jones"): neither is part of its style of cause.
fn past_lead_in(text: &str, start: usize, core_start: usize) -> usize {
    let lead = CASE_LEAD_IN.find_screened(&text[start..core_start]).map_or(0, |matched| matched.end());
    // A number alone is a list's paragraph column where a line begins or the row's citation before
    // it ends ("…, [2035] 2 SCR 91 12 Safilo Canada Inc. v. …"); after a word ("See 40 Days for Life
    // v. Dietrich") it is the name's own.
    let number = text[start..start + lead].chars().all(|character| character.is_ascii_digit()
        || character.is_whitespace() || ",.-–".contains(character));
    let after_word = text[..start].trim_end_matches([' ', '\t']).ends_with(char::is_alphabetic);
    if lead > 0 && !(number && after_word)
        && text[start + lead..].starts_with(|character: char| character.is_uppercase() || character.is_ascii_digit()) {
        start + lead
    } else {
        start
    }
}

/// Where a style of cause or an Act's title can start: after a quotation, within its own
/// paragraph, and under a list of authorities' group heading. A heading word that ends the line
/// before the citation itself ("Food and Drug Regulations ⏎ CRC, c 870") is the title, not a heading.
fn paragraph_floor(text: &str, floor: usize, core_start: usize) -> usize {
    CASE_FLOOR.find_all(&text[floor..core_start])
        .filter_map(|found| floor_after(text, floor, core_start, floor + found.start()..floor + found.end()))
        .last().unwrap_or(floor)
}

/// Where a style can start after `found`, a `style.case-floor` match between `floor` and `core_start`.
fn floor_after(text: &str, floor: usize, core_start: usize, found: Hit) -> Option<usize> {
    let matched = &text[found.clone()];
    let at = if matched.starts_with('\n') { found.start + matched.len() - matched.trim_start().len() } else { found.end };
    // A word a name quotes ("Re Toys “R” Us (Canada) Ltd.") closes no quotation the name follows.
    if matched.starts_with(['\u{201d}', '"']) {
        let before = &text[floor..found.start];
        let quoted = before.rfind(['\u{201c}', '"']).map(|open| (&before[..open], &before[open..]));
        if quoted.is_some_and(|(lead, word)| word.chars().count() <= 13 && !word.contains(char::is_whitespace)
            && lead.strip_suffix(' ').is_some_and(|lead| lead.ends_with(char::is_alphabetic))) { return None; }
    }
    // A paragraph that goes on in lower case ("… Inc." then "v 1905393 …") is one name broken across
    // a page, not a new start.
    (!text[at..core_start].trim().is_empty() && !text[at..].starts_with(char::is_lowercase)).then_some(at)
}

/// A text's `style.case-floor` matches, found once for the many styles read back to its start.
/// A match reads nothing past its end (the grammar asserts nothing there), so each whole-text
/// match that ends before a core is one `&text[..core]` holds too; only the text after the last of
/// them is read again.
struct CaseFloors<'t> {
    text: &'t str,
    found: OnceLock<Vec<Hit>>,
}

impl<'t> CaseFloors<'t> {
    fn new(text: &'t str) -> Self {
        Self { text, found: OnceLock::new() }
    }

    /// [`paragraph_floor`] from the text's start.
    fn paragraph_floor(&self, core_start: usize) -> usize {
        let found = self.found.get_or_init(|| CASE_FLOOR.find_all(self.text).map(|found| found.range()).collect());
        let kept = found.partition_point(|hit| hit.end < core_start);
        let mut at = found[..kept].last().map_or(0, |hit| hit.end);
        let mut after = Vec::new();
        // The grammar matches no empty text, so each search starts where the last match ended.
        while let Some(next) = CASE_FLOOR.find_at(&self.text[..core_start], at).filter(|next| !next.is_empty()) {
            after.push(next.range());
            at = next.end();
        }
        after.into_iter().rev().chain(found[..kept].iter().rev().cloned())
            .find_map(|found| floor_after(self.text, 0, core_start, found)).unwrap_or(0)
    }
}

fn case_style_start(text: &str, core_start: usize, floor: usize) -> usize {
    case_style_start_above(text, core_start, paragraph_floor(text, floor, core_start))
}

/// [`case_style_start`] above a paragraph floor already found.
fn case_style_start_above(text: &str, core_start: usize, floor: usize) -> usize {
    // A style of cause opens after a sentence that ends before its signal ("… on the Crown. See
    // R v Oakes"); an abbreviation's period ("Mar. Overseas Corp.") is no sentence's end, nor is one before a
    // lowercase word ("Mobile Homes Inc. and Howard Geisler").
    // No style of cause runs back over a semicolon, which parts one citation from the next.
    // (The last that does, read from the citation back: each is read to the citation, so reading every one is
    // quadratic in the text before it.)
    let ends: Vec<_> = STYLED_FLOOR.find_all(&text[floor..core_start]).collect();
    let floor = ends.into_iter().rev()
        .find(|matched| matched.as_str().starts_with(';') || matched.as_str().trim_end().ends_with('.')
            && !text[floor + matched.end()..core_start].starts_with(char::is_lowercase)
            && SIGNAL_PREFIX.find_screened(&text[floor + matched.end()..core_start]).is_some())
        .map_or(floor, |matched| floor + matched.end());
    let prefix = text[floor..core_start]
        .trim_end_matches(|character: char| javascript_whitespace(character) || character == ',');
    let Some(versus) = CASE_VERSUS.find_all(prefix).last() else {
        // A style of cause with one party ("Reference re Secession of Quebec")
        // has no versus token to anchor on.
        let mut start = matched_style(&*CASE_RE_STYLE, "name", text, core_start, floor);
        // A list's number set against the name it opens ("3.Re Pacific Exploration") is no part of it.
        let digits = text[start..core_start].len() - text[start..core_start].trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if (1..=4).contains(&digits) && text[start + digits..].starts_with('.')
            && text[start + digits + 1..core_start].starts_with(char::is_uppercase) { start += digits + 1; }
        // A name set in apposition ("WestJet, an Alberta Partnership, Re") starts before the words read.
        let before = text[..start].trim_end();
        if [", an", ", a"].iter().any(|tail| before.ends_with(tail)) { return core_start; }
        // A company form alone before ", Re" ("Partnership, Re") is a name's last word, its line broken off before it.
        let style = text[start..core_start].trim_end_matches(|character: char| character == ',' || character.is_whitespace());
        if style.strip_suffix(", Re").is_some_and(|name| ["Partnership", "Limited", "Ltd", "Ltd.", "Inc", "Inc.", "Corp",
            "Corp.", "Corporation", "LLP", "LLC", "ULC"].contains(&name)) { return core_start; }
        return if start < core_start { past_lead_in(text, start, core_start) } else { start };
    };
    if !prefix[versus.end()..]
        .trim_start_matches(javascript_whitespace)
        .chars()
        .next()
        .is_some_and(|character| character.is_uppercase() || character.is_numeric())
    {
        return core_start;
    }
    let Some(left) = CASE_LEFT.group_start("left", &prefix[..versus.start()]) else {
        return core_start;
    };
    style_span_start(text, floor + left, core_start)
        .map_or(core_start, |start| past_lead_in(text, start, core_start))
}

/// The case name or author written in front of a `supra`, `(n 4)` or U.S.
/// short form ("Jordan, supra note 4", "Roe, 410 U.S. at 153").
fn antecedent_name(text: &str, core_start: usize, floor: usize) -> Option<Hit> {
    let floor = styled_floor(text, floor, core_start);
    let captures = ANTECEDENT_NAME.captures_screened(&text[floor..core_start])?;
    let name = captures.name("name")?;
    let start = past_lead_in(text, style_span_start(text, floor + name.start(), core_start)?, core_start);
    let end = floor + name.end();
    // Removing a signal can consume the entire captured name.
    if start >= end { return None; }
    let end = trim_style_end(text, start, end);
    (start < end).then_some(start..end)
}

/// A style span ends before the comma and spaces that join it to the core.
fn trim_style_end(text: &str, start: usize, end: usize) -> usize {
    start
        + text[start..end]
            .trim_end_matches(|character: char| javascript_whitespace(character) || character == ',')
            .len()
}

pub(crate) fn span(text: &str, range: Hit) -> Span {
    Span {
        text: text[range.clone()].to_owned(),
        start: range.start,
        end: range.end,
    }
}

/// The introductory signal immediately in front of `start`, normalized.
fn signal(text: &str, floor: usize, start: usize) -> Option<Span> {
    let captures = INTRODUCTORY_SIGNAL.captures_screened(text.get(floor..start)?)?;
    let matched = captures.name("signal")?;
    let normalized = crate::text::normalize_javascript_whitespace(&matched.as_str().to_lowercase().chars()
        .map(|character| if character.is_alphanumeric() { character } else { ' ' }).collect::<String>())
        .replace("e g", "eg");
    Some(Span {
        start: floor + matched.start(),
        end: floor + matched.end(),
        text: normalized,
    })
}

/// A back reference: `Ibid` or a supra (`supra note 4`, `above n 4`, `(n 4)`, `précité`), the note it numbers, and
/// whether it is OSCOLA's or French.
struct BackReference {
    form: Form,
    note: Option<u32>,
    oscola: bool,
    french: bool,
}

enum Core {
    Full(Anchor),
    Back(Hit, BackReference),
    /// A bare section symbol and its section.
    Unknown(Hit, String),
}

impl Core {
    fn span(&self) -> &Hit {
        match self {
            Core::Full(anchor) => &anchor.span,
            Core::Back(span, _) | Core::Unknown(span, _) => span,
        }
    }
}

fn blank_citation(text: &str, form: Form, authority: Authority, core: Hit, reason: &str) -> Citation {
    Citation { form, authority, span: span(text, core.clone()), full_span: span(text, core), reasons: vec![reason.to_owned()],
        ..Citation::default() }
}

/// A reference a name written outside every citation makes, styled and named by the name, with what its tail reads.
fn name_reference(text: &str, name: &str, written: Hit, authority: Authority, reason: &str, mut tail: metadata::Tail) -> Citation {
    let mut citation = blank_citation(text, Form::Reference, authority, written.clone(), reason);
    citation.style = Some(span(text, written.clone()));
    citation.short_name = Some(name.to_owned());
    citation.full_span = span(text, written.start..tail.end.max(written.end));
    apply_tail(&mut citation, &mut tail);
    citation
}

/// Puts what a tail read after a core on its citation: its pinpoints (and the reason that it read some), its
/// parentheticals and its pinpoint phrase.
fn apply_tail(citation: &mut Citation, tail: &mut metadata::Tail) {
    if !tail.pinpoints.is_empty() || tail.pin_cite_kind.is_some() {
        citation.reasons.push("pinpoint_grammar".to_owned());
    }
    citation.pinpoints = std::mem::take(&mut tail.pinpoints);
    citation.parentheticals = std::mem::take(&mut tail.parentheticals);
    citation.fields.pin_cite = tail.pin_cite.take();
    citation.fields.pin_cite_kind = tail.pin_cite_kind.take();
}

/// A reference may inspect the same citation boundaries many times.
pub(crate) struct CitationRanges {
    starts: Vec<usize>,
    ends: Vec<usize>,
}

impl CitationRanges {
    pub(crate) fn new(ranges: impl Iterator<Item = Hit>) -> Self {
        let (mut starts, mut ends): (Vec<_>, Vec<_>) = ranges.map(|range| (range.start, range.end)).unzip();
        starts.sort_unstable();
        ends.sort_unstable();
        Self { starts, ends }
    }

    pub(crate) fn overlaps(&self, range: &Hit) -> bool {
        self.starts.partition_point(|start| *start < range.end)
            > self.ends.partition_point(|end| *end <= range.start)
    }

    /// The furthest end of a range that ends by `start`.
    fn previous(&self, start: usize) -> Option<usize> {
        self.ends.partition_point(|end| *end <= start).checked_sub(1).map(|index| self.ends[index])
    }

    fn previous_end(&self, start: usize) -> usize {
        self.previous(start).unwrap_or(0)
    }

    fn next_start(&self, end: usize, text_end: usize) -> usize {
        self.starts.get(self.starts.partition_point(|start| *start < end)).copied().unwrap_or(text_end)
    }

    fn push(&mut self, range: Hit) {
        self.starts.insert(self.starts.partition_point(|start| *start < range.start), range.start);
        self.ends.insert(self.ends.partition_point(|end| *end < range.end), range.end);
    }
}

/// `Ibid`, `Id.`, `supra`, `above n`, `(n 4)`, `précité` and `op. cit.`
/// tokens outside every full citation core.
fn back_reference_cores(text: &str, taken: &CitationRanges) -> Vec<Core> {
    BACK_REFERENCE.captures_all(text).flatten().filter_map(|captures| {
        let whole = captures.get(0).unwrap();
        let range = whole.start()..whole.end();
        if taken.overlaps(&range) { return None; }
        let note = ["supra_note", "above_note", "oscola_note", "precite_note", "opcit_note"]
            .iter()
            .find_map(|name| captures.name(name))
            .and_then(|value| value.as_str().parse().ok());
        Some(Core::Back(range, BackReference {
            form: if captures.name("ibid").is_some() { Form::Ibid } else { Form::Supra },
            note,
            oscola: captures.name("oscola").is_some(),
            french: captures.name("precite").is_some(),
        }))
    }).collect()
}

/// eyecite's unknown citation: a bare `§ 1983` that is neither inside a
/// citation nor the pinpoint of the reference right in front of it.
fn unknown_cores(text: &str, cores: &[Core]) -> Vec<Core> {
    // Eyecite's tokenizer suppresses a section token inside a citation token,
    // even when the native occurrence extent ends earlier than that source token.
    let taken = CitationRanges::new(cores.iter().flat_map(|core| {
        std::iter::once(core.span().clone()).chain(match core {
            Core::Full(anchor) => anchor.source_span.clone(),
            _ => None,
        })
    }));
    SECTION_SYMBOL.captures_all(text)
        .filter_map(|captures| {
            let whole = captures.get(0).unwrap();
            let range = whole.start()..whole.end();
            if taken.overlaps(&range) {
                return None;
            }
            if taken.previous(range.start).is_some_and(|end| {
                let gap = text[end..range.start].trim_start_matches(|character: char| {
                    javascript_whitespace(character) || character == ','
                });
                gap.is_empty() || gap.trim_end_matches(javascript_whitespace) == "at"
            }) {
                return None;
            }
            Some(Core::Unknown(range, captures["section"].to_owned()))
        })
        .collect()
}

fn full_citation(
    text: &str,
    anchor: &Anchor,
    previous_end: usize,
    limit: usize,
    reach: usize,
    options: Option<&Options>,
) -> Citation {
    let mut core = anchor.span.clone();
    let source_core = anchor.source_span.as_ref().unwrap_or(&anchor.span);
    let (kind, kind_reason) = anchor.family.unwrap_or((Authority::Unknown, "citation_grammar"));
    // A treaty series the in-text grammar found first is still styled by the treaty's title.
    let kind = if anchor.reading.as_ref().is_some_and(|reading| reading.family().0 == Authority::Treaty) { Authority::Treaty } else { kind };
    // A year, volume, series and page written after a style of cause with two parties is a report,
    // however its series reads ("Gowan v. Christie (1873) LR 273").
    // An article's quoted title naming a case ("“R v Fir and the Rest” (2032) …", "« Comment on Fen v Ash » (2022) …")
    // is no style of cause, nor is any title before a journal the registry knows and no reporter is named as ("A Comment
    // on Fen Ltd v Ash (1986-87) 12 Can Bus LJ 43").
    let registry = crate::registry::registry();
    let journal_named = anchor.reading.as_ref().and_then(|reading| reading.fields.reporter.as_deref()).is_some_and(|surface|
        registry.journals_by_surface(surface).iter().any(|journal| journal.verified) && registry.reporters_by_surface(surface).is_empty());
    let reported = (kind == Authority::Journal && !journal_named).then(|| case_style_start(text, core.start, previous_end))
        .filter(|start| *start < core.start && CASE_VERSUS.is_match_screened(&text[*start..core.start])
            && !text[*start..core.start].contains(['\u{201c}', '\u{201d}', '"', '\u{ab}', '\u{bb}']));
    let kind = if reported.is_some() { Authority::Case } else { kind };
    let has_section = anchor.reading.as_ref().is_some_and(|reading| reading.has_section());
    // Parentheses inside a section identifier (1.401(a)-1) are not a
    // subdivision: the section's suffix is part of its core and its section.
    // A next citation that begins before this one's core ends leaves nothing to read after it.
    let section_suffix = if has_section {
        LAW_SUBDIVISION.captures_screened(text.get(source_core.end..limit).unwrap_or_default())
            .and_then(|captures| captures.name("section_suffix"))
            .map(|suffix| source_core.end..source_core.end + suffix.end())
    } else { None };
    if let Some(suffix) = &section_suffix {
        core.end = core.end.max(suffix.end);
    }
    // Read actual subdivisions here so `(a)` is never a parenthetical.
    let subdivision_start = section_suffix.as_ref().map_or(source_core.end, |suffix| suffix.end);
    let subdivision = has_section
        .then(|| LAW_SUBDIVISION.find_screened(text.get(subdivision_start..limit).unwrap_or_default()))
        .flatten()
        .map(|matched| subdivision_start..subdivision_start + matched.end());
    let core_text = &text[core.clone()];
    // The Charter's title and the pinpoint written between it and its enacting instrument.
    let charter = (kind_reason == "charter_grammar").then(|| CHARTER.captures_all(&text[previous_end..core.end]).flatten()
        .filter(|captures| captures.name("source").is_some_and(|source| previous_end + source.end() == core.end))
        .last().and_then(|captures| captures.name("title").map(|title| (previous_end + title.start(), previous_end + title.end(),
            captures.name("pin").map(|pin| previous_end + pin.start()..previous_end + pin.end()))))).flatten();
    // An unreported order's style of cause written before its date, place and court: "Fen Mills
    // Inc. (Re) (4 May 2036), Toronto, Ont Sup Ct J [Commercial List] CV-36-00712345-00CL".
    // So is one written before the order it names: "Re Fen Ltd, Order of Madam Justice Ash dated
    // July 21, 2036, Court File No. CV-36-11363-00CL".
    let dated_style = (kind_reason == "court_file_grammar").then(|| {
        let window = &text[previous_end..core.start];
        // The date or the order nearest the file number, in the paragraph that cites it.
        let at = previous_end + window.match_indices(" (").map(|(at, _)| at)
            .filter(|at| window[at + 2..].starts_with(|character: char| character.is_ascii_digit()))
            // An order's words may open the citation itself ("…, Order of Madam Justice Ash dated …, No. S-1").
            .chain(ORDER_OF.find_all(&text[previous_end..core.end]).map(|found| found.start())
                .filter(|at| previous_end + at < core.start)).max()?;
        let floor = text[previous_end..at].rfind("\n\n").map_or(previous_end, |blank| previous_end + blank + 2);
        Some((case_style_start(text, at, floor), at)).filter(|(start, _)| *start < at)
    }).flatten();
    let styled_start = match kind {
        _ if charter.is_some() => charter.as_ref().unwrap().0,
        // An order or endorsement known by its file number is named by the matter its clause
        // opens with when it has no style of cause ("In the Matter of the Compromise or
        // Arrangement of Ash Ltd, Court File No 2601-04417").
        Authority::Case if kind_reason == "court_file_grammar" => dated_style.map(|(start, _)| start)
            .or_else(|| Some(case_style_start(text, core.start, previous_end)).filter(|start| *start < core.start)).or_else(|| {
                let floor = styled_floor(text, previous_end, core.start);
                let blank = text[floor..core.start].len() - text[floor..core.start].trim_start_matches(javascript_whitespace).len();
                style_span_start(text, floor + blank, core.start)
                    .filter(|start| MATTER_STYLE.is_match_screened(&text[*start..core.start]))
            }).unwrap_or(core.start),
        Authority::Case => case_style_start(text, core.start, previous_end),
        Authority::Statute => statute_style_start(text, core.start, previous_end),
        Authority::Treaty => treaty_style_start(text, core.start, previous_end),
        // A dictionary or encyclopedia entry opens with its own title.
        _ if matches!(kind_reason, "dictionary_grammar" | "encyclopedia_grammar") => core.start,
        Authority::Journal | Authority::Book | Authority::ParliamentaryPaper | Authority::GovernmentDocument =>
            work_style_start(text, core.start, previous_end),
        _ if matches!(kind_reason, "correspondence_grammar" | "archival_grammar") => work_style_start(text, core.start, previous_end),
        // An online-only source is styled with the publisher and title in
        // front of the link; every other unclassified span carries no
        // styled prefix.
        _ if kind_reason == "online_grammar" => {
            let lead = link_lead_start(text, core.start, previous_end);
            Some(work_style_start(text, lead, previous_end)).filter(|start| *start < lead).unwrap_or(core.start)
        }
        _ => core.start,
    };
    // A name runs over at most three lines of a page and a few hundred characters: one longer
    // took in a letterhead, an index or a record's prose ("Canada (AG) v. Northrop Grumman
    // Overseas ⏎ ss. 50, 18.2 Rule 398 ⏎ 13, 14, 214, …"), and the citation has no name. So
    // does one that holds a telephone or fax number or an address, which is a letterhead's, and
    // a lone label before a link ("French: https://…").
    // A bill's citation holds its own title ("Bill C-9, An Act to …"): what comes before it is
    // no name of it.
    let styled_start = if charter.is_none() && (text[styled_start..core.start].matches("\n\n").count() > 2
        || text[styled_start..core.start].chars().count() > 250
        || contact_line(&text[styled_start..core.start])
        || core_text.starts_with("Bill ") && core_text.contains(',')) { core.start } else { styled_start };
    let short_pin = anchor.reading.as_ref().and_then(|reading| reading.short_at).map(|at| source_core.start + at);
    let short_form = short_pin.is_some();
    // A Bluebook pinpoint follows a comma with no keyword ("410 U.S. 113, 153").
    let bare_page = matches!(kind, Authority::Case | Authority::Journal)
        && core_text.contains('.')
        && anchor.reading.as_ref().is_some_and(|reading| reading.reported());
    let mut tail = if options.is_none() {
        metadata::native_tail(text, core.end, limit)
    } else { metadata::tail(
        text,
        short_pin.unwrap_or_else(|| subdivision.as_ref().map_or(core.end, |range| range.end)),
        limit,
        TailRules {
            core_end: Some(core.end),
            post_citation: anchor.reading.as_ref().filter(|reading| options.is_some() && reading.source_captured() && !short_form).map(|reading| {
                let source = match reading.family().0 {
                        Authority::Case => metadata::PostCitation::Case,
                        Authority::Journal => metadata::PostCitation::Journal,
                        _ => metadata::PostCitation::Law,
                };
                (source, source_core.end, reach)
            }),
            bare_page,
            oscola: false,
            // An online work's pinpoint precedes its link: "(2022) at 2, 13 online: <...>".
            inner: (kind_reason == "online_grammar").then(|| text[styled_start..core.start]
                .rfind(" at ").map(|at| (styled_start + at + 1, core.start))).flatten(),
        },
    ) };
    if let Some(pin) = charter.as_ref().and_then(|(_, _, pin)| pin.clone()) {
        let written = text[pin.clone()].trim_start_matches(|character: char| character == ',' || javascript_whitespace(character));
        let start = pin.end - written.len();
        let first = written.trim_start_matches(|character: char| !character.is_ascii_digit());
        let first = first.split(|character: char| !(character.is_ascii_alphanumeric() || character == '.')).next().unwrap_or("");
        // The French Charter numbers its articles ("art 7").
        let kind = if written.starts_with("art") { PinpointKind::Article } else { PinpointKind::Section };
        tail.pinpoints.insert(0, Pinpoint { kind, first: first.to_owned(),
            span: span(text, start..pin.end), last: None });
    }
    if let Some(range) = subdivision {
        tail.pinpoints.insert(
            0,
            Pinpoint {
                kind: PinpointKind::Subsection,
                first: text[range.clone()].to_owned(),
                span: span(text, range),
                last: None,
            },
        );
    }
    // An online work's name and title end where the words that introduce its link, or its
    // pinpoint, begin: “Title” (22 October 2024) online: [...], “Title” (2022) at 2, 13 online: <...>.
    let name_end = if let Some((_, title_end, _)) = &charter { *title_end }
        else if let Some(end) = dated_style.filter(|(start, _)| *start == styled_start).map(|(_, end)| end) { end }
        else if kind_reason == "online_grammar" {
        let lead = link_lead_start(text, core.start, styled_start);
        text[styled_start..lead].rfind(" at ").filter(|at| text[styled_start + at + 4..].starts_with(|c: char| c.is_ascii_digit()))
            .map_or(lead, |at| styled_start + at)
    } else { core.start };
    let style_end = trim_style_end(text, styled_start, name_end);
    // A report left blank for a later volume, and the year before it, close a case's style ("Bean v. State, — Nev. —,
    // 398 P.2d 251"); the year is the decision's.
    let blank = (kind == Authority::Case).then(|| BLANK_REPORT.captures_screened(&text[styled_start..style_end])).flatten();
    let blank_year = blank.as_ref().and_then(|captures| captures.name("year")).map(|year| year.as_str().to_owned());
    let style_end = blank.map_or(style_end, |captures| trim_style_end(text, styled_start, styled_start + captures.get(0).unwrap().start()));
    let observed_name = text[styled_start..style_end].trim_matches(|character: char| {
        javascript_whitespace(character) || ",;:.".contains(character)
    });
    let observed_name = if kind == Authority::Treaty {
        TRAILING_DATE.find_screened(observed_name)
            .map_or(observed_name, |date| observed_name[..date.start()].trim())
    } else {
        observed_name
    };
    let short_name = if observed_name.is_empty() {
        tail.short.clone()
    } else {
        Some(observed_name.to_owned())
    };
    let authority = if kind_reason == "online_grammar" { Authority::Webpage } else { kind };
    let mut citation = blank_citation(
        text,
        if short_form { Form::Short } else { Form::Full },
        authority,
        core.clone(),
        kind_reason,
    );
    if styled_start < core.start {
        citation.reasons.push("same_text_style".to_owned());
        let mut style_end = style_end;
        // A treaty's signature date sits between its title and its series.
        if kind == Authority::Treaty {
            if let Some(date) = TRAILING_DATE.find_screened(&text[styled_start..core.start]) {
                style_end = trim_style_end(text, styled_start, styled_start + date.start());
            }
        }
        citation.style = Some(span(text, styled_start..style_end));
    }
    apply_tail(&mut citation, &mut tail);
    if tail.short.is_some() {
        citation.reasons.push("short_form_suffix".to_owned());
    }
    if authority == Authority::Unknown && kind_reason == "citation_grammar" {
        citation.reasons.push("kind_unclassified".to_owned());
    }
    if kind_reason == "online_grammar" {
        citation.reasons.push("webpage".to_owned());
    }
    if short_form {
        citation.reasons.push("short_form".to_owned());
    }
    citation.short_name = short_name;
    let mut full_start = styled_start;
    // A short form's case name written in front of it ("Roe, 410 U.S. at 160").
    if short_form && styled_start == core.start {
        if let Some(name) = antecedent_name(text, core.start, previous_end) {
            citation.short_name = Some(text[name.clone()].to_owned());
            citation.style = Some(span(text, name.clone()));
            full_start = name.start;
        }
    }
    if kind_reason == "online_grammar" {
        tail.end = tail.end.max(online_extent(text, &core, limit));
        // An unstyled link keeps the bracket that encloses it whole.
        if styled_start == core.start && link_end_with_closer(text, &core) > core.end {
            full_start -= 1;
        }
    }
    citation.full_span = span(text, full_start..tail.end);
    citation.explicit_short_name = tail.short;
    citation.fields.explicit_short_span = tail.short_span;
    if let Some(date) = tail.court_date {
        citation.fields.court_text = date.court;
        citation.fields.year = date.year;
        citation.fields.month = date.month;
        citation.fields.day = date.day;
    }
    citation.fields.year = citation.fields.year.take().or(blank_year);
    if let Some((options, reading)) = options.zip(anchor.reading.clone()) {
        crate::classify::apply(&mut citation, reading, options);
        // A work a government body wrote is a government document, and a link whose title
        // names an enactment or a treaty cites that enactment or treaty.
        let style = citation.style.as_ref().map_or("", |style| style.text.as_str());
        citation.authority = match citation.authority {
            Authority::Book | Authority::Journal if GOVERNMENT_AUTHOR.is_match_screened(style).unwrap_or(false) =>
                Authority::GovernmentDocument,
            Authority::Journal if reported.is_some() => Authority::Case,
            Authority::Webpage if LEGISLATIVE_TITLE.is_match_screened(style).unwrap_or(false) =>
                if ["Treaty", "Agreement", "Convention", "Accord", "Covenant", "Protocol"].iter().any(|word| style.contains(word)) {
                    Authority::Treaty
                } else { Authority::Statute },
            authority => authority,
        };
        if let Some(suffix) = section_suffix {
            if let Some(section) = &mut citation.fields.section {
                section.push_str(&text[suffix]);
            }
        }
    }
    // Occurrence-only reading stops at the native occurrence fields.
    // Registry identity and source metadata belong to the full citation API.
    if options.is_none() { return citation; }
    citation.fields.extra = tail.extra;
    citation.fields.publisher = citation.fields.publisher.or(tail.publisher);
    citation.parties = citation.style.as_ref().filter(|_| citation.authority == Authority::Case)
        .and_then(|style| metadata::parties(&style.text));
    // Part I of the Constitution Act, 1982 is the Charter, by the name McGill gives it, whether or
    // not the citation writes that name before it.
    if kind_reason == "charter_grammar" && citation.style.is_none() {
        citation.fields.instrument_title = Some(if core_text.starts_with("partie") {
            "Charte canadienne des droits et libertés" } else { "Canadian Charter of Rights and Freedoms" }.to_owned());
    }
    citation
}

fn back_citation(text: &str, core: &Hit, back: &BackReference, previous_end: usize, limit: usize) -> Citation {
    let inline_reference = INLINE_REFERENCE.find_screened(&text[core.clone()]).map(|matched| crate::InlineReference {
        span: span(text, core.start + matched.start()..core.start + matched.end()),
        note: INLINE_NOTE.captures_screened(matched.as_str()).and_then(|captures|
            captures.name("note").and_then(|note| note.as_str().parse().ok())),
    });
    let mut tail = metadata::tail(text, core.end, limit, TailRules {
        core_end: inline_reference.as_ref().map(|reference| reference.span.end),
        oscola: back.oscola,
        ..TailRules::default()
    });
    let mut citation = blank_citation(text, back.form, Authority::Unknown, core.clone(), "reference_grammar");
    citation.fields.note = back.note;
    citation.fields.inline_reference = inline_reference;
    if back.french {
        citation.language = Some("fr".to_owned());
    }
    let name = (back.form == Form::Supra).then(|| antecedent_name(text, core.start, previous_end)).flatten();
    // A supra that opens a parenthesis opens with it ("(supra note 6 at 679)").
    let opened = back.form == Form::Supra && text[..core.start].ends_with('(');
    let start = name.as_ref().map_or(core.start - usize::from(opened), |name| name.start);
    if let Some(name) = name {
        citation.reasons.push("same_text_style".to_owned());
        citation.short_name = Some(text[name.clone()].to_owned());
        citation.style = Some(span(text, name));
    }
    apply_tail(&mut citation, &mut tail);
    citation.full_span = span(text, start..tail.end);
    citation
}

/// Every core in document order: full anchors, back references, then bare
/// section symbols, never overlapping.
fn cores(text: &str, options: &Options, scopes: &[usize], enrich: bool) -> Vec<Core> {
    let Some(notes) = &options.notes else { return cores_in(text, options, scopes, enrich); };
    // Notes are supplied separately; a joined document must preserve those
    // input boundaries before competing discovery matches suppress each other.
    let mut boundaries = notes.iter().flat_map(|note| [note.start, note.end])
        .chain([0, text.len()]).collect::<Vec<_>>();
    boundaries.sort_unstable();
    boundaries.dedup();
    // Each input is read on its own, so they are read at once.
    let ranges = boundaries.windows(2).map(|range| (range[0], range[1])).collect::<Vec<_>>();
    let (text, options): (std::sync::Arc<str>, Options) = (text.into(), options.clone());
    crate::read_each(ranges, move |&(start, end)| {
        let shift = |range: &mut Hit| *range = range.start + start..range.end + start;
        cores_in(&text[start..end], &options, &[], enrich).into_iter().map(move |mut core| {
            match &mut core {
                Core::Full(anchor) => {
                    shift(&mut anchor.span);
                    if let Some(source) = &mut anchor.source_span { shift(source); }
                }
                Core::Back(span, _) | Core::Unknown(span, _) => shift(span),
            }
            core
        }).collect::<Vec<_>>()
    }).into_iter().flatten().collect()
}

fn cores_in(text: &str, options: &Options, scopes: &[usize], enrich: bool) -> Vec<Core> {
    let mut cores = citation_anchors(text, options, scopes, enrich).into_iter().map(Core::Full).collect::<Vec<_>>();
    if !enrich { return cores; }
    let taken = CitationRanges::new(cores.iter().map(|core| core.span().clone()));
    cores.extend(back_reference_cores(text, &taken));
    cores.sort_by_key(|core| core.span().start);
    let unknown = unknown_cores(text, &cores);
    cores.extend(unknown);
    cores.sort_by_key(|core| core.span().start);
    cores
}

/// Case names later text can refer back to: an explicit short form, the
/// style, and each party that is not the Crown or a state.
fn reference_names(citation: &Citation) -> Vec<String> {
    let mut names = crate::resolve::candidate_names(citation);
    names.retain(|name| name.chars().count() >= 3 && name.chars().next().is_some_and(char::is_uppercase) && !generic_party(name));
    names
}

fn word_boundary(text: &str, start: usize, end: usize) -> bool {
    !text[..start].chars().next_back().is_some_and(char::is_alphanumeric)
        && !text[end..].chars().next().is_some_and(char::is_alphanumeric)
}

/// Where each of a set of names is written in a text, found in one pass.
struct Occurrences {
    names: std::collections::HashMap<String, Vec<usize>>,
}

impl Occurrences {
    fn new<'a>(text: &str, names: impl Iterator<Item = &'a str>) -> Self {
        let mut found = std::collections::HashMap::<String, Vec<usize>>::new();
        for name in names { found.entry(name.to_owned()).or_default(); }
        let patterns = found.keys().cloned().collect::<Vec<_>>();
        let automaton = aho_corasick::AhoCorasick::new(&patterns).expect("name automaton");
        for matched in automaton.find_overlapping_iter(text) {
            found.get_mut(&patterns[matched.pattern().as_usize()]).expect("found name").push(matched.start());
        }
        for starts in found.values_mut() { starts.sort_unstable(); }
        Self { names: found }
    }

    /// The name's occurrences in `text[from..to]`, as `str::match_indices` reads them there: left to right,
    /// each search resuming where the last occurrence ends.
    fn within(&self, name: &str, from: usize, to: usize) -> Vec<Range<usize>> {
        let mut resume = from;
        self.names[name].iter().filter(|&&start| start >= from && start + name.len() <= to).filter_map(|&start| {
            (start >= resume).then(|| { resume = start + name.len(); start..resume })
        }).collect()
    }
}

/// Bare case-name references (`Jordan at para 12`, `Roe at 240`) to a full
/// citation earlier in the text, and a name conjoined to the citation in
/// front of it (`...; see Oakes, supra note 4 and Jordan.`).
fn case_name_references(text: &str, citations: &[Citation], early_references: bool) -> Vec<Citation> {
    let mut names = Vec::new();
    for citation in citations.iter().filter(|citation| citation.form == Form::Full) {
        for name in reference_names(citation) {
            names.push((name, citation.span.end, citation.full_span.start, citation.authority));
        }
    }
    names.sort_by_key(|(name, ..)| std::cmp::Reverse(name.len()));
    names.dedup_by(|left, right| left.0 == right.0);
    let mut taken = CitationRanges::new(citations.iter().map(|citation|
        citation.signal.as_ref().map_or(citation.full_span.start, |signal| signal.start)..citation.full_span.end));
    let occurrences = Occurrences::new(text, names.iter().map(|(name, ..)| name.as_str()));
    let mut found: Vec<Citation> = Vec::new();
    for (name, after, before, authority) in names {
        // A brief may refer to a case by its name and a pinpoint before it first cites it in full
        // ("Oakes at 138" … "R v Oakes, [1986] 1 SCR 103"): such a reference has no earlier citation.
        let early = if early_references { occurrences.within(&name, 0, before) } else { Vec::new() };
        let mut matches: Vec<_> = occurrences.within(&name, after, text.len()).into_iter().chain(early.iter().cloned()).collect();
        matches.sort_by_key(|range| (range.start, range.end));
        matches.dedup();
        for matched in matches {
            let (start, end) = (matched.start, matched.end);
            if taken.overlaps(&matched) || !word_boundary(text, start, end) { continue; }
            let previous_end = taken.previous_end(start);
            let limit = taken.next_start(end, text.len());
            let tail = metadata::tail(text, end, limit, TailRules::default());
            let conjoined = previous_end > 0 && {
                let gap = text[previous_end..start].trim_matches(javascript_whitespace);
                let gap = gap.strip_prefix(',').unwrap_or(gap).trim_start();
                matches!(gap, "and" | "&" | "et")
                    && text[end..limit].trim_start_matches(javascript_whitespace).chars().next()
                        .is_none_or(|character| ".;".contains(character))
            };
            if tail.pinpoints.is_empty() && (!conjoined || early.contains(&matched)) { continue; }
            let mut citation = name_reference(text, &name, matched, authority, "case_name_reference", tail);
            citation.signal = signal(text, previous_end, start);
            taken.push(citation.signal.as_ref().map_or(start, |signal| signal.start)..citation.full_span.end);
            found.push(citation);
        }
    }
    found
}

/// References to a work by the short form a note part defines for it ("… Report (2019) [IBP]" … "IBP, at 21"):
/// the short form written after the part, word for word and outside every citation, with a pinpoint, or, with
/// `bare`, alone ("the Charter"). `defined` holds each short form and where its definition ends.
pub(crate) fn short_form_references(text: &str, citations: &[Citation], defined: &[(String, usize)], bare: bool) -> Vec<Citation> {
    let mut taken = CitationRanges::new(citations.iter().map(|citation| citation.full_span.start..citation.full_span.end));
    let mut found = Vec::new();
    let mut names = defined.iter().filter(|(name, _)| name.chars().count() >= 2 && name.chars().any(char::is_alphabetic))
        .cloned().collect::<Vec<_>>();
    names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    for (name, after) in names {
        let mut from = after;
        while let Some(offset) = text.get(from..).and_then(|rest| rest.find(name.as_str())) {
            let start = from + offset;
            let end = start + name.len();
            from = end;
            if !word_boundary(text, start, end) || taken.overlaps(&(start..end)) { continue; }
            let limit = taken.next_start(end, text.len());
            let tail = metadata::tail(text, end, limit, TailRules::default());
            if tail.pinpoints.is_empty() && !bare { continue; }
            let reason = if tail.pinpoints.is_empty() { "short_form_mention" } else { "short_form_reference" };
            let citation = name_reference(text, &name, start..end, Authority::Unknown, reason, tail);
            taken.push(citation.full_span.start..citation.full_span.end);
            found.push(citation);
        }
    }
    found
}

/// A locator a note writes outside every citation ([`crate::short_forms::provision_mentions`]) as a reference: its
/// pinpoint the first section or article it writes, its short name the work it names (if any).
pub(crate) fn bare_locator_reference(text: &str, written: Hit, name: Option<String>) -> Citation {
    let mut citation = blank_citation(text, Form::Reference, Authority::Unknown, written.clone(), "bare_locator");
    let words = &text[written.clone()];
    let digits = words.find(|c: char| c.is_ascii_digit()).unwrap_or(0);
    let first_len = words[digits..].find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '(' | ')')))
        .unwrap_or(words.len() - digits);
    let first = words[digits..digits + first_len].trim_end_matches('.');
    let kind = if words.trim_start().starts_with(['A', 'a']) { crate::PinpointKind::Article } else { crate::PinpointKind::Section };
    citation.pinpoints = vec![crate::Pinpoint { kind, span: span(text, written.start + digits..written.start + digits + first.len()),
        first: first.to_owned(), last: None }];
    citation.short_name = name;
    citation
}

/// Every citation in document order, numbered by position.
pub fn find(text: &str, options: &Options) -> Vec<Citation> {
    discover(text, options, true)
}

/// Native citation occurrences, without source-only discoveries or identity and
/// name-reference metadata that the occurrence projection does not consume.
pub fn find_occurrences(text: &str, options: &Options) -> Vec<Citation> {
    discover(text, options, false)
}

/// Reference occurrences use the same discovery, written names and pinpoint
/// extents as citation occurrences. The inline marker remains a separate span.
pub fn find_references(text: &str) -> Vec<Citation> {
    discover(text, &Options::default(), true).into_iter()
        .filter(|citation| citation.fields.inline_reference.is_some()).collect()
}

pub(crate) fn discover(text: &str, options: &Options, enrich: bool) -> Vec<Citation> {
    let mut scopes = options.notes.iter().flatten()
        .flat_map(|note| [note.start, note.end]).collect::<Vec<_>>();
    scopes.sort_unstable();
    let cores = cores(text, options, &scopes, enrich);
    if cores.is_empty() { return Vec::new(); }
    // Paragraph tokens inside a recognized citation are suppressed by the
    // source tokenizer's overlap rule; keep those newlines inside its token.
    let source_spans: Vec<_> = cores.iter().filter_map(|core| match core {
        Core::Full(anchor) if anchor.reading.as_ref().is_some_and(|r| r.source_captured()) =>
            Some(anchor.source_span.as_ref().unwrap_or(&anchor.span)),
        _ => None,
    }).collect();
    let paragraphs: Vec<_> = text.match_indices('\n').map(|(at, _)| at).filter(|at| {
        let next = source_spans.partition_point(|span| span.end <= *at);
        source_spans.get(next).is_none_or(|span| *at < span.start)
    }).collect();
    let mut citations = Vec::with_capacity(cores.len());
    let mut floors = Vec::with_capacity(cores.len());
    let mut previous_end = 0;
    // Whether the text between each core and the next is a parallel's gap, read once whatever core reaches past it.
    let gaps: Vec<std::cell::OnceCell<bool>> = (1..cores.len()).map(|_| std::cell::OnceCell::new()).collect();
    let gap = |at: usize| *gaps[at].get_or_init(|| metadata::parallel_gap(text,
        cores[at].span().end.min(cores[at + 1].span().start), cores[at + 1].span().start));
    for (index, core) in cores.iter().enumerate() {
        let core_span = core.span();
        let scope_end = if options.notes.is_some() {
            scopes.get(scopes.partition_point(|at| *at <= core_span.start)).copied().unwrap_or(text.len())
        } else { text.len() };
        let limit = cores.get(index + 1).map_or(text.len(), |next| next.span().start).min(scope_end);
        let floor = previous_end.min(core_span.start).max(scope_floor(&scopes, core_span.start));
        // A full case's trailing court/date may follow its parallels, never
        // a later citation with other text in between ("..., at para 162.
        // The ... R v Fontaine, [2004] 1 SCR 702": that bracketed year is
        // Fontaine's, not Stone's).
        let paragraph_end = paragraphs.get(paragraphs.partition_point(|at| *at < core_span.end)).copied()
            .unwrap_or(text.len()).min(scope_end);
        let reach = (index..cores.len() - 1)
            .find(|&at| cores[at + 1].span().start >= paragraph_end || !gap(at))
            .map_or(paragraph_end, |at| cores[at + 1].span().start.min(paragraph_end));
        let mut citation = match core {
            Core::Full(anchor) => full_citation(text, anchor, floor, limit, reach, enrich.then_some(options)),
            Core::Back(span, back) => back_citation(text, span, back, floor, limit),
            Core::Unknown(span, section) => {
                let mut citation = blank_citation(text, Form::Unknown, Authority::Unknown, span.clone(), "section_symbol");
                citation.fields.section = Some(section.clone());
                citation
            }
        };
        // A short form written right after a supra ("Kaiser Foundation, supra, 13 Cal.App.5th at 1146") is named by it:
        // the supra is the short form's name, no reference of its own.
        if citation.form == Form::Short && citations.last().is_some_and(|supra: &Citation| supra.form == Form::Supra
            && supra.style.is_some() && text[supra.full_span.end.min(core_span.start)..core_span.start]
                .trim_matches(|character: char| character == ',' || javascript_whitespace(character)).is_empty()) {
            let supra = citations.pop().expect("the supra");
            floors.pop();
            citation.full_span = span(text, supra.full_span.start..citation.full_span.end);
            citation.short_name = supra.short_name;
            citation.style = supra.style;
        }
        if enrich {
            if let Some(subject) = commented_work(text, &mut citation, &citations, &floors) {
                citations.truncate(subject);
                floors.truncate(subject);
            }
            citation.signal = signal(text, floor, citation.full_span.start);
        }
        // The style floor follows the native pinpoint/short-form suffix;
        // source parentheticals retain their independent full extent. Every
        // citation is a floor, so a style never reaches back into a preceding
        // supra/ibid pinpoint ("supra note 3 at para 43. R v Lukacs").
        previous_end = citation.fields.explicit_short_span.as_ref().or(citation.fields.pin_cite.as_ref())
            .map_or(core_span.end, |suffix| suffix.end.max(core_span.end));
        citations.push(citation);
        floors.push(floor);
    }
    let mut citations = join_links(text, join_legislation(text, citations));
    if enrich {
        let references = case_name_references(text, &citations, options.early_references);
        citations.extend(references);
    }
    citations.sort_by_key(|citation| citation.span.start);
    for (index, citation) in citations.iter_mut().enumerate() {
        citation.index = index;
    }
    citations
}

/// A commentary on a decision or another work ("Kim Day, “A Missed Turn”, Case
/// Comment on R v Fir, 2030 BCCA 431 (2032) 48:2 Imag Law Rev 233") is one
/// citation: the commented decision, written between the commentary's title
/// and its publication block, is its subject, not an authority of its own. The
/// commentary is styled from its author and title; the position of its subject
/// (and any parallel citation of it) among `previous` is returned, so they can
/// be dropped.
fn commented_work(text: &str, citation: &mut Citation, previous: &[Citation], floors: &[usize]) -> Option<usize> {
    if citation.form != Form::Full || citation.style.is_some()
        || !matches!(citation.authority, Authority::Journal | Authority::Book | Authority::BookChapter) {
        return None;
    }
    let mut end = citation.span.start;
    for (at, subject) in previous.iter().enumerate().rev() {
        if subject.form != Form::Full || subject.full_span.end > end
            || !text[subject.full_span.end..end].chars().all(|character| character == ',' || javascript_whitespace(character)) {
            return None;
        }
        let floor = floors[at].min(subject.full_span.start);
        if let Some(lead) = COMMENTED_SUBJECT.find_screened(&text[floor..subject.full_span.start]) {
            let lead = floor + lead.start();
            let start = work_style_start(text, lead, floor);
            if start >= lead {
                return None;
            }
            let style = span(text, start..trim_style_end(text, start, citation.span.start));
            citation.short_name = Some(style.text.trim_matches(|character: char|
                javascript_whitespace(character) || ",;:.".contains(character)).to_owned());
            citation.style = Some(style);
            citation.full_span = span(text, start..citation.full_span.end);
            citation.reasons.push("same_text_style".to_owned());
            return Some(at);
        }
        end = subject.full_span.start;
    }
    None
}

/// A statute cited by its title and its revision's year without a chapter ("Companies' Creditors
/// Arrangement Act, R.S.C. 1985;") is the chapter the same document cites under that title, series
/// and year, when exactly one chapter is cited so: it takes that citation's chapter and key, and
/// says so in its reasons ("titled_chapter").
pub(crate) fn titled_chapters(citations: &mut [Citation]) {
    let series = |citation: &Citation| citation.fields.series.as_deref().map(legal_text::fold);
    let title = |citation: &Citation| citation.style.as_ref().map(|style| legal_text::fold(&style.text)).filter(|title| !title.is_empty());
    let legislation = |citation: &Citation| citation.form == Form::Full && citation.authority.is_legislation();
    if !citations.iter().any(|citation| legislation(citation) && citation.fields.chapter.is_none()
        && citation.fields.year.is_some() && citation.style.is_some()) { return; }
    let mut chapters = std::collections::HashMap::new();
    for citation in citations.iter().filter(|citation| legislation(citation) && citation.fields.year.is_some()) {
        let (Some(chapter), Some(key), Some(title)) = (&citation.fields.chapter, &citation.key, title(citation)) else { continue };
        let identity = (title, series(citation), citation.fields.year.clone());
        let value = (chapter.clone(), key.clone());
        chapters.entry(identity).and_modify(|known: &mut Option<(String, String)>| {
            if known.as_ref().is_some_and(|known| *known != value) { *known = None; }
        }).or_insert(Some(value));
    }
    for citation in citations.iter_mut() {
        if !legislation(citation) || citation.fields.chapter.is_some() || citation.fields.year.is_none() { continue; }
        let Some(own_title) = title(citation) else { continue };
        let identity = (own_title, series(citation), citation.fields.year.clone());
        if let Some(Some((chapter, key))) = chapters.get(&identity) {
            citation.fields.chapter = Some(chapter.clone());
            citation.key = Some(key.clone());
            citation.reasons.push("titled_chapter".to_owned());
        }
    }
}

/// A statute's chapter read with a recognizer's confusion ("R.S.C. 1985, c. G-36" for "c C-36":
/// G for C, O or Q for 0, l or I for 1, S for 5, B for 8) is the chapter the document cites more
/// often in the same year and jurisdiction whose letters and digits it confuses with, or, cited as
/// often, the one cited with its Act's title. It takes that citation's chapter and key, and says so
/// in its reasons ("ocr_twin"). Chapters cited alike are left as written.
pub(crate) fn ocr_twins(citations: &mut [Citation]) {
    let confused = |chapter: &str| chapter.chars().map(|character| match character {
        'G' => 'C', 'O' | 'o' | 'Q' => '0', 'l' | 'I' => '1', 'S' => '5', 'B' => '8',
        other => other.to_ascii_uppercase() }).collect::<String>();
    let mut groups = std::collections::HashMap::<(Option<String>, Option<String>, String), Vec<usize>>::new();
    for (at, citation) in citations.iter().enumerate() {
        let Some(chapter) = citation.fields.chapter.as_deref() else { continue };
        if citation.form != Form::Full || !citation.authority.is_legislation() || citation.key.is_none() { continue; }
        groups.entry((citation.jurisdiction.clone(), citation.fields.year.clone(), confused(chapter))).or_default().push(at);
    }
    for members in groups.into_values() {
        let mut counts = std::collections::HashMap::<&str, usize>::new();
        for &at in &members { *counts.entry(citations[at].fields.chapter.as_deref().unwrap()).or_default() += 1; }
        if counts.len() < 2 { continue; }
        // The form cited more often is the chapter; between forms cited as often, the one cited with
        // its Act's title is ("Companies' Creditors Arrangement Act, RSC 1985, c C-36" over a
        // heading's "R.S.C. 1985, c. G-36").
        let titled = |chapter: &str| members.iter().filter(|&&at| citations[at].fields.chapter.as_deref() == Some(chapter)
            && citations[at].style.as_ref().is_some_and(|style| !style.text.trim().is_empty())).count();
        let mut ranked = counts.into_iter().map(|(chapter, count)| (chapter, count, titled(chapter))).collect::<Vec<_>>();
        ranked.sort_by(|left, right| (right.1, right.2).cmp(&(left.1, left.2)));
        if (ranked[0].1, ranked[0].2) == (ranked[1].1, ranked[1].2) { continue; }
        let chapter = ranked[0].0.to_owned();
        let Some(twin) = members.iter().find(|&&at| citations[at].fields.chapter.as_deref() == Some(chapter.as_str())).copied() else { continue };
        let key = citations[twin].key.clone();
        for &at in &members {
            if citations[at].fields.chapter.as_deref() == Some(chapter.as_str()) { continue; }
            citations[at].fields.chapter = Some(chapter.clone());
            citations[at].key = key.clone();
            citations[at].reasons.push("ocr_twin".to_owned());
        }
    }
}

/// An untitled legislation citation that opens a note ("¹ SC 2017, c 4.") takes its title from the
/// sentence the note hangs from, when that sentence names one instrument and names it right
/// before the note's marker ("… the federal government enacted the Good Samaritan Drug Overdose
/// Act.¹"). A sentence naming no instrument there, or several, gives none.
pub(crate) fn anchor_titles(text: &str, citations: &mut [Citation], notes: &[crate::NoteRange]) {
    for note in notes {
        let Some(anchor) = note.anchor.filter(|&anchor| anchor <= text.len() && text.is_char_boundary(anchor)
            && (anchor <= note.start || note.end <= anchor)) else { continue };
        // The text the note hangs from: its paragraph's, back to the marker of the note before it at the furthest.
        let bound = notes.iter().filter_map(|other| other.anchor).filter(|&other| other < anchor).max()
            .unwrap_or(0).max(paragraph_start(text, anchor));
        let Some(citation) = citations.iter_mut()
            .filter(|citation| note.start <= citation.full_span.start && citation.full_span.start < note.end)
            .min_by_key(|citation| citation.full_span.start) else { continue };
        if citation.form == Form::Full && citation.authority == Authority::Case
            && citation.style.as_ref().is_none_or(|style| style.text.trim().is_empty()) {
            citation.fields.anchor_title = anchor_case_name(text, anchor, bound, citation.fields.explicit_short_span.as_ref());
            if citation.fields.anchor_title.is_none() { citation.fields.anchor_mention = anchor_case_mention(text, anchor, bound); }
            continue;
        }
        if citation.form != Form::Full || !citation.authority.is_legislation() || citation.style.is_some() {
            continue;
        }
        let end = text[..anchor].trim_end_matches(|character: char| character.is_whitespace()
            || ".,;:)\u{201d}\u{2019}\"'".contains(character)).len();
        let mut floor = end.saturating_sub(600);
        while !text.is_char_boundary(floor) { floor += 1; }
        let floor = floor.max(bound).min(end);
        let start = statute_style_start(text, end, floor);
        let sentence = &text[styled_floor(text, floor, end)..end];
        let instruments = sentence.split(|character: char| !character.is_alphanumeric())
            .filter(|word| matches!(*word, "Act" | "Acts" | "Code" | "Regulation" | "Regulations" | "Rules" | "Charter"))
            .count();
        if start < end && instruments == 1 {
            citation.fields.anchor_title = Some(span(text, start..end));
        }
    }
}

/// Where the paragraph holding `at` opens: past the last blank line before it. The text a note's marker hangs from
/// is its own paragraph's, never the one before ("V. Conclusion 49" in a table of contents is no style of cause), and
/// never past the marker of the note before it.
fn paragraph_start(text: &str, at: usize) -> usize {
    text[..at].rfind("\n\n").map_or(0, |found| found + 2)
}

/// A note that cites a decision without its style of cause, because the text names the decision
/// right before the note's marker (McGill: a style of cause given in the text is not repeated in the
/// note), takes that style of cause: "In R v Mabior,¹" with "¹ 2012 SCC 47 [Mabior]." It is read as
/// a style of cause is read before a citation, past the closing punctuation and an aside in
/// parentheses ("R v Mann and Mann (which affirmed …)²"), and kept only when the note's short form
/// names one of its parties or, the note giving none, it is the only style of cause in its sentence.
fn anchor_case_name(text: &str, anchor: usize, bound: usize, short: Option<&Span>) -> Option<Span> {
    let closing = |value: &str| value.trim_end_matches(|character: char| character.is_whitespace()
        || ".,;:\u{201d}\u{2019}\"'".contains(character)).len();
    let mut end = closing(&text[..anchor]);
    if text[..end].ends_with(')') {
        let mut depth = 0;
        let open = text[..end].char_indices().rev().find(|&(_, character)| {
            depth += match character { ')' => 1, '(' => -1, _ => 0 };
            depth == 0
        })?.0;
        // An aside, not a court or a party's own parenthetical ("Quebec (Attorney General)").
        if !text[open + 1..].starts_with(char::is_lowercase) { return None; }
        end = closing(&text[..open]);
    }
    let mut floor = end.saturating_sub(300);
    while !text.is_char_boundary(floor) { floor += 1; }
    let floor = styled_floor(text, floor.max(bound).min(end), end);
    let start = case_style_start(text, end, floor);
    if start >= end { return None; }
    // The text runs on past a party's name to the marker ("R v Toth in 52,³", "R v Le, the Supreme
    // Court held …⁴"): a word in lower case that no party name takes ends it, and no name is read.
    let parties = CASE_VERSUS.find_all(&text[start..end]).last().map_or(start, |versus| start + versus.end());
    if text[parties..end].split(|character: char| character.is_whitespace() || character == ',').any(|word|
        word.starts_with(char::is_lowercase) && !matches!(word, "and" | "of" | "the" | "de" | "du" | "des" | "la" | "le"
            | "les" | "et" | "for" | "à" | "van" | "von" | "ex" | "rel" | "en")) { return None; }
    let words = |value: &str| value.split(|character: char| !character.is_alphanumeric() && character != '-')
        .filter(|word| word.chars().count() > 2 && word.starts_with(char::is_uppercase))
        .map(str::to_lowercase).collect::<Vec<_>>();
    let name = words(&text[start..end]);
    let agrees = match short {
        Some(short) => words(&short.text).iter().any(|word| name.contains(word)),
        None => CASE_VERSUS.find_all(&text[styled_floor(text, floor, end)..end]).count() == 1,
    };
    agrees.then(|| span(text, start..end))
}

/// The one style of cause the sentence a note hangs from gives, read up to the end of its second
/// party's name ("In R v Le, the Supreme Court held …¹" gives "R v Le"); none where the sentence
/// gives none or several.
fn anchor_case_mention(text: &str, anchor: usize, bound: usize) -> Option<Span> {
    let mut floor = anchor.saturating_sub(400);
    while !text.is_char_boundary(floor) { floor += 1; }
    let floor = styled_floor(text, floor.max(bound).min(anchor), anchor);
    let mut versus = CASE_VERSUS.find_all(&text[floor..anchor]);
    let (Some(only), None) = (versus.next(), versus.next()) else { return None };
    // The second party runs over capitalized words and the particles a name takes, to the first
    // word that is neither or the punctuation that closes the name.
    let mut end = floor + only.end();
    for word in text[end..anchor].split_inclusive(char::is_whitespace) {
        let bare = word.trim_end();
        let name = bare.trim_end_matches([',', '.', ';', ':', ')', '\u{201d}']);
        if name.is_empty() || !(name.starts_with(|character: char| character.is_uppercase() || character.is_ascii_digit())
            || matches!(name, "and" | "of" | "the" | "de" | "du" | "des" | "la" | "le" | "et" | "for")) { break; }
        if name.len() < bare.len() { end += name.len(); break; }
        end += word.len();
    }
    let end = text[..end].trim_end().len();
    let start = case_style_start(text, end, floor);
    (start < end).then(|| span(text, start..end))
}

/// The citations a document's own list or table of authorities holds: after its heading, each
/// one written close after the last (its entries follow one another), up to the next heading of
/// the document's body ("PART I – FACTS", "I. INTRODUCTION") or a schedule after it. The list
/// ends where text runs on without a citation, as the body's prose does, so a line of a table of
/// contents naming the list holds none. A note is never part of the list, and the first note after
/// the heading ends it (a PDF's notes follow its page's text).
pub(crate) fn authority_list_citations(text: &str, citations: &[Citation], notes: &[crate::NoteRange]) -> Vec<usize> {
    const ENTRY_GAP: usize = 320;
    let mut listed = Vec::new();
    for heading in AUTHORITY_LIST.find_all(text).flatten() {
        if notes.iter().any(|note| note.start <= heading.start() && heading.start() < note.end) { continue; }
        let note_start = notes.iter().map(|note| note.start).filter(|&start| start >= heading.end()).min();
        let limit = AUTHORITY_LIST_END.find_all(&text[heading.end()..]).flatten().next()
            .map_or(text.len(), |found| heading.end() + found.start()).min(note_start.unwrap_or(text.len()));
        let mut inside = citations.iter().filter(|citation| heading.end() <= citation.full_span.start
            && citation.full_span.start < limit).collect::<Vec<_>>();
        inside.sort_by_key(|citation| citation.full_span.start);
        let mut cursor = heading.end();
        for citation in inside {
            if citation.full_span.start > cursor + ENTRY_GAP { break; }
            listed.push(citation.index);
            cursor = cursor.max(citation.full_span.end);
        }
    }
    listed
}

/// A link written after a citation and its pinpoint and introduced as where the
/// work is read ("…, s 4, online (pdf): [perma.cc/…]", "… at 12, online:
/// <https://…>") belongs to that citation, not to a source of its own.
fn join_links(text: &str, citations: Vec<Citation>) -> Vec<Citation> {
    let mut joined: Vec<Citation> = Vec::with_capacity(citations.len());
    for citation in citations {
        let link = citation.form == Form::Full && citation.authority == Authority::Webpage && citation.style.is_none();
        // A link written right after a citation, with only a comma between, is where it is read
        // ("Siler (Re), 2018 ABQB 465 (CanLII), <https://canlii.ca/t/hsjtk>").
        let bare = |gap: &str| gap.trim_matches(|character: char| javascript_whitespace(character) || character == ',').is_empty();
        let Some(previous) = joined.last_mut().filter(|previous| link && previous.form == Form::Full
            && previous.full_span.end <= citation.full_span.start
            && (bare(&text[previous.full_span.end..citation.full_span.start])
                || LINK_LEAD.find_screened(&text[previous.full_span.end..citation.full_span.start]).ok().flatten()
                .is_some_and(|lead| lead.start() == 0 && previous.full_span.end + lead.end() == citation.full_span.start))) else {
            joined.push(citation);
            continue;
        };
        previous.full_span = span(text, previous.full_span.start..citation.full_span.end);
        previous.fields.url = previous.fields.url.take().or(citation.fields.url);
    }
    joined
}

/// A statute's title and the chapter citation written right after it are one
/// citation ("Constitution Act, 1867 (UK), 30 & 31 Vict, c 3"), and a reprint
/// written after a statute is part of it ("reprinted in RSC 1985, App II,
/// No 5"), not an authority of its own.
fn join_legislation(text: &str, citations: Vec<Citation>) -> Vec<Citation> {
    let mut joined: Vec<Citation> = Vec::with_capacity(citations.len());
    for mut citation in citations {
        let legislation = |citation: &Citation| citation.form == Form::Full && citation.authority.is_legislation();
        let Some(previous) = joined.last_mut()
            .filter(|previous| legislation(previous) && legislation(&citation)
                && previous.full_span.end <= citation.full_span.start) else {
            joined.push(citation);
            continue;
        };
        let gap = &text[previous.full_span.end..citation.full_span.start];
        if REPRINT.find_screened(gap).ok().flatten().is_some() {
            let end = citation.full_span.end + REPRINT_LOCATION.find_screened(&text[citation.full_span.end..])
                .ok().flatten().map_or(0, |found| found.end());
            previous.full_span = span(text, previous.full_span.start..end);
            continue;
        }
        let titled = previous.fields.chapter.is_none() && previous.fields.series.is_none();
        let title_only = titled && previous.pinpoints.is_empty();
        // What a titled Act is enacted as is its source, not another authority ("Constitution Act,
        // 1982, s 35, being Schedule B to the Canada Act 1982 (UK), 1982, c 11"); the short form and
        // parentheticals written after that source are the Act's ("… c 11 [Charter]").
        let being = gap.trim_matches(javascript_whitespace).strip_prefix(',').map(|rest| rest.trim_start_matches(javascript_whitespace))
            .is_some_and(|rest| matches!(rest, "being" | "constituant" | "soit"));
        if titled && being {
            previous.full_span = span(text, previous.full_span.start..citation.full_span.end);
            previous.explicit_short_name = previous.explicit_short_name.take().or(citation.explicit_short_name);
            previous.parentheticals.append(&mut citation.parentheticals);
            if previous.explicit_short_name.is_some() && !previous.reasons.iter().any(|reason| reason == "short_form_suffix") {
                previous.reasons.push("short_form_suffix".to_owned());
            }
            continue;
        }
        if title_only && citation.style.is_none() && citation.fields.chapter.is_some()
            && gap.trim_matches(javascript_whitespace) == "," {
            // The title as written, with the jurisdiction it names ("Constitution Act, 1867 (UK)").
            citation.style = Some(previous.full_span.clone());
            // The title names the instrument's kind ("Constitution Act, 1867" is a constitution).
            if citation.authority == Authority::Statute {
                citation.authority = previous.authority;
            }
            citation.full_span = span(text, previous.full_span.start..citation.full_span.end);
            citation.signal = citation.signal.take().or_else(|| previous.signal.take());
            let mut parentheticals = std::mem::take(&mut previous.parentheticals);
            parentheticals.append(&mut citation.parentheticals);
            citation.parentheticals = parentheticals;
            citation.short_name = citation.short_name.take().or_else(|| previous.short_name.take());
            if !citation.reasons.iter().any(|reason| reason == "same_text_style") {
                citation.reasons.push("same_text_style".to_owned());
            }
            *previous = citation;
            continue;
        }
        joined.push(citation);
    }
    for citation in &mut joined {
        name_charter(citation);
    }
    joined
}

/// The Charter is sections 1 to 34 of the Constitution Act, 1982: a citation of that Act pinpointed
/// there cites the Charter ("Constitution Act, 1982, s 7, being Schedule B …"), and one pinpointed
/// elsewhere the rest of the Act ("…, s 35, …"). Without a section, the short form the writer gives
/// it says ("Constitution Act, 1982, being Schedule B … c 11 [Charter]").
fn name_charter(citation: &mut Citation) {
    if citation.form != Form::Full || !citation.authority.is_legislation() || citation.fields.instrument_title.is_some() {
        return;
    }
    let title = citation.style.as_ref().map_or(citation.span.text.as_str(), |style| style.text.as_str());
    let words = title.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty())
        .map(str::to_lowercase).collect::<Vec<_>>();
    let french = match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["constitution", "act", "1982"] => false,
        ["loi", "constitutionnelle", "de", "1982"] => true,
        _ => return,
    };
    let number = |locator: &str| locator.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u32>().ok();
    let charter = |locator: &str| number(locator).is_some_and(|section| (1..=34).contains(&section));
    let sections = citation.pinpoints.iter()
        .filter(|pinpoint| matches!(pinpoint.kind, PinpointKind::Section | PinpointKind::Subsection | PinpointKind::Article))
        .collect::<Vec<_>>();
    let named = if sections.is_empty() {
        citation.explicit_short_name.as_deref().is_some_and(|short| matches!(short, "Charter" | "Charte"))
    } else {
        sections.iter().all(|pinpoint| charter(&pinpoint.first) && pinpoint.last.as_deref().is_none_or(charter))
    };
    if named {
        citation.fields.instrument_title = Some(if french { "Charte canadienne des droits et libertés" }
            else { "Canadian Charter of Rights and Freedoms" }.to_owned());
    }
}

/// Eyecite helpers.filter_citations: one citation per core, the last read, in order of full extent; a reference
/// overlapping a citation gives way, and so does a supra overlapping a short form.
/// Native occurrence adapters consume `find` directly, before this projection.
pub(crate) fn filter_citations(citations: Vec<Citation>) -> Vec<Citation> {
    let extent = |citation: &Citation, full| {
        let span = if full { &citation.full_span } else { &citation.span };
        (span.start, span.end)
    };
    let mut by_span = std::collections::HashMap::new();
    let mut ordered = Vec::new();
    for citation in citations {
        let next = ordered.len();
        let index = *by_span.entry(extent(&citation, false)).or_insert(next);
        if index == next { ordered.push(citation); } else { ordered[index] = citation; }
    }
    ordered.sort_by_key(|citation| extent(citation, true));
    let mut filtered: Vec<Citation> = Vec::new();
    for citation in ordered {
        if let Some(previous) = filtered.last() {
            let (start, end) = extent(&citation, true);
            let (prior_start, prior_end) = extent(previous, true);
            if start.max(prior_start) < end.min(prior_end) {
                if previous.form == Form::Reference { filtered.pop(); }
                else if citation.form == Form::Reference
                    || (citation.form == Form::Supra && previous.form == Form::Short) { continue; }
            }
        }
        filtered.push(citation);
    }
    for (index, citation) in filtered.iter_mut().enumerate() { citation.index = index; }
    filtered
}

/// Note cross-references (`supra note 4`, `infra note 12`, `see footnote 7`,
/// `above n 4`, `(n 4)`, `note 4 ci-dessus`) with the direction they point.
pub fn note_references(text: &str) -> Vec<NoteReference> {
    NOTE_CROSS_REFERENCE.captures_all(text)
        .flatten()
        .filter_map(|captures| {
            let whole = captures.get(0)?;
            let (note, direction) = if let Some(note) = captures.name("note") {
                let direction = if captures.name("back").is_some() {
                    NoteDirection::Back
                } else if captures.name("forward").is_some() {
                    NoteDirection::Forward
                } else {
                    NoteDirection::Unspecified
                };
                (note, direction)
            } else if let Some(note) = captures.name("oscola_note") {
                (note, NoteDirection::Back)
            } else {
                let direction = if captures.name("fr_back").is_some() {
                    NoteDirection::Back
                } else {
                    NoteDirection::Forward
                };
                (captures.name("fr_note")?, direction)
            };
            Some(NoteReference {
                span: span(text, whole.start()..whole.end()),
                note: note.as_str().parse().ok()?,
                direction,
            })
        })
        .collect()
}

/// Whether `text` holds a citation core or a two-party case name.
pub fn has_citation(text: &str) -> bool {
    !citation_hits(text).is_empty() || CASE_NAME.is_match_screened(text)
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    warm_grammars();
    LazyLock::force(&SECONDARY_FORMS);
    // The Charter, the journal article and the link are read by their own statics.
    for form in SECONDARY_FORMS.iter().filter(|form| !matches!(form.id, "cite.ca.charter" | "cite.journal.article" | "cite.url")) {
        form.grammar();
    }
}
