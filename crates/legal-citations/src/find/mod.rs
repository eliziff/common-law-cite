//! Discover citation cores and their styled extent: full citations, U.S.
//! short forms, `Ibid`/`Id.`, `supra`/`above n`/`(n 4)`/`précité`, bare
//! case-name references, bare section symbols, and the introductory signal in
//! front of each. Classification and metadata happen in later stages.
//!
//! Full spans can overlap when an explanatory parenthetical contains another
//! citation. Document splitting owns source boundaries independently.

use crate::metadata::{self, TailRules};
use crate::model::{
    Authority, Citation, Fields, Form, NoteDirection, NoteReference, Pinpoint, PinpointKind,
};
use crate::screen::{Screen, Screened};
use crate::text::javascript_whitespace;
use crate::Options;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar, StartGrammar};
use regex::Regex;
use std::ops::Range;

mod post;
mod secondary;
mod style;

use post::{commented_work, join_legislation, join_links};
pub(crate) use post::{
    anchor_titles, authority_list_citations, filter_citations, ocr_twins, titled_chapters,
};
use secondary::{
    contact_line, holds_case, journal_core, link_end_with_closer, link_lead_start, modern_year,
    occurrence_family, online_extent, resolve, secondary_hits, Family,
};
pub(crate) use secondary::linear_form;
use style::{
    antecedent_name, case_style_start, case_style_start_above, matched_style_above, scope_floor,
    signal, statute_style_start, statute_style_start_above, style_span_start, treaty_style_start,
    trim_style_end, work_style_start, work_style_start_above, CaseFloors, StyledFloors,
};
pub(crate) use style::{span, styled_floor, top_level};

pub(crate) type Hit = Range<usize>;

use crate::screen::{backtracking, linear};

crate::screen::grammars! {
    built CROWN: CompiledEcmascriptGrammar = linear("party.crown");
    built GENERIC_PARTY: CompiledEcmascriptGrammar = linear("party.generic");
    built PARTICLE: CompiledEcmascriptGrammar = linear("party.particle");
    built COMPANY_FORM: CompiledEcmascriptGrammar = linear("party.company-form");
    built INSTRUMENT_WORD: CompiledEcmascriptGrammar = linear("title.instrument-word");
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
    built SECONDARY_SCREEN: Screen = Screen::new(&secondary::secondary_screen_ids());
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

/// A back reference: `Ibid` or a supra (`supra note 4`, `above n 4`, `(n 4)`, `précité`), the note it numbers, and
/// whether it is OSCOLA's or French.
struct BackReference {
    form: Form,
    note: Option<u32>,
    oscola: bool,
    french: bool,
}

enum Core {
    Full(Box<Anchor>),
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

fn open_range(start: usize, end: usize, taken: &CitationRanges) -> Option<Hit> {
    let range = start..end;
    (!taken.overlaps(&range)).then_some(range)
}

/// `Ibid`, `Id.`, `supra`, `above n`, `(n 4)`, `précité` and `op. cit.`
/// tokens outside every full citation core.
fn back_reference_cores(text: &str, taken: &CitationRanges) -> Vec<Core> {
    BACK_REFERENCE.captures_all(text).flatten().filter_map(|captures| {
        let whole = captures.get(0).unwrap();
        let range = open_range(whole.start(), whole.end(), taken)?;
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
            let range = open_range(whole.start(), whole.end(), &taken)?;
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
    // A bare comma-page pinpoint follows a reported case or journal (", 153", ", 580", ", 15 [32]").
    let bare_page = matches!(kind, Authority::Case | Authority::Journal)
        && anchor.reading.as_ref().is_some_and(|reading| reading.fields.reporter.is_some());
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
    let mut cores = citation_anchors(text, options, scopes, enrich).into_iter().map(|anchor| Core::Full(Box::new(anchor))).collect::<Vec<_>>();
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
        let mut hits = Vec::new();
        for &start in &self.names[name] {
            if start >= resume && start + name.len() <= to {
                resume = start + name.len();
                hits.push(start..resume);
            }
        }
        hits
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
            if taken.overlaps(&matched) || !crate::text::whole_words(text, start, end) { continue; }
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
            if !crate::text::whole_words(text, start, end) || taken.overlaps(&(start..end)) { continue; }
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
    secondary::warm();
}
