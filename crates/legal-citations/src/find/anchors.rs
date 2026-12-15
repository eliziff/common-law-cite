use super::forms::{
    holds_case, journal_core, occurrence_family, resolve, form_anchors, Family,
};
use super::style::{case_style_start, scope_floor};
use super::{
    Hit, CITATION_PATTERN, JOURNAL_ARTICLE, REPORTER_MONTH, REPORTER_WORD,
    SUPRA_AFTER,
};
use crate::model::{Authority, Fields};
use crate::text::modern_year;
use crate::Options;

/// A discovered authority anchor carries the family and fields recognized by
/// its grammar, and the core the US forms read in it where that differs. Unclassified spans are read when the anchor
/// is materialized.
#[derive(Default)]
pub(super) struct Anchor {
    pub(super) span: Hit,
    pub(super) source_span: Option<Hit>,
    /// Read from a copy of its text other than the text itself: OCR's garbling repaired ([`repaired_reports`]).
    pub(super) repaired: bool,
    pub(super) relaxed: bool,
    pub(super) family: Option<Family>,
    pub(super) reading: Option<Box<crate::classify::Reading>>,
    pub(super) claimed_style: Option<(usize, usize)>,
}

impl Anchor {
    pub(super) fn new(span: Hit, family: Family) -> Self {
        Self { span, family: Some(family), ..Self::default() }
    }

    pub(super) fn is_case(&self) -> bool {
        self.family.is_some_and(|(kind, _)| kind == Authority::Case)
    }

    fn named_report(&self) -> bool {
        !self.repaired && self.reading.as_ref().is_some_and(|reading| reading.fields.reporter.is_some())
    }

    fn read(&mut self, text: &str) {
        self.reading = crate::classify::read(&text[self.span.clone()], self.family.map_or("", |(_, reason)| reason)).map(Box::new);
    }
}

pub(super) fn citation_anchors(value: &str, options: &Options, scopes: &[usize], enrich: bool) -> Vec<Anchor> {
    // A kind of authority left out is not read: the name scan reads reports and journals, the US grammars those and
    // statutes.
    let reports = options.reads_authority(&[Authority::Case, Authority::Journal]);
    let reads_us = options.reads_us() && options.reads_authority(&[Authority::Case, Authority::Journal, Authority::Statute]);
    let extended_us = options.us_forms();
    let (mut spans, reporters) = crate::prof::measure(&crate::prof::CORE_RANGES_NS, || core_ranges(value));
    // On equal extents prefer a repaired reading, then the registry's named reading,
    // then a span that still needs classification. Stable sorting preserves this order.
    let mut found = crate::prof::measure(&crate::prof::REPAIRED_NS, || {
        if options.ocr_repairs { repaired_reports(value) } else { Vec::new() }
    });
    if !found.is_empty() {
        let repaired = super::CitationRanges::new(found.iter().map(|a| a.span.clone()));
        spans.retain(|hit| !repaired.overlaps(hit));
    }
    if reports {
        let named = crate::prof::measure(&crate::prof::NAMED_REPORTS_NS, || {
            named_reports(value, &named_selection(options.jurisdictions.as_deref(), reads_us, options.reporter_names, extended_us))
        });
        crate::prof::measure(&crate::prof::NAMED_READING_NS, || {
            found.extend(named.into_iter().map(|named| Anchor {
                reading: named_reading(value, &named).map(Box::new),
                span: named.span,
                ..Anchor::default()
            }));
        });
    }
    if reads_us && US_LAW.may_match(value) {
        found.extend(US_LAW.matches(value).filter_map(|(span, groups)| {
            let reading = crate::classify::us_code_fields(&groups)?;
            let kind = reading.authority?;
            Some(Anchor { reading: Some(Box::new(reading)), ..Anchor::new(span, (kind, "statute_grammar")) })
        }));
    }
    found.extend(spans.into_iter().map(|span| Anchor { span, ..Anchor::default() }));
    found.sort_by_key(|a| (a.span.start, std::cmp::Reverse(a.span.end)));
    found.dedup_by(|a, b| a.span == b.span);
    found.retain(|a| !value[..a.span.start].ends_with('/') && !numbered_on(&value[a.span.end..])
        && !no_report(value, a.span.clone()));
    // Citation forms need all overlapping case ranges, before the longest match wins.
    for anchor in &mut found {
        anchor.family.get_or_insert_with(|| occurrence_family(&value[anchor.span.clone()]));
    }
    // English Law Reports written `[(YYYY)] LR <vol> <Series> <page>`, Indian Supreme Court
    // `Supp.` (`(1995) Supp. 3 SCC 161`), and US/Indian database prefixes (`No. 12-CV-1369,
    // 2014 WL 4954618`, `(05.03.2004 - GUHC) : MANU/GH/0331/2004`) sit right before the core;
    // extend `span.start` so `cite` stays whole and prefixes do not leak into the case style.
    let mut lr_extended = false;
    for anchor in &mut found {
        if anchor.is_case() || anchor.reading.as_ref().is_some_and(|r| r.family().0 == Authority::Case) {
            lr_extended |= extend_case_prefix(value, anchor, 0);
        }
    }
    if lr_extended {
        found.sort_by_key(|a| (a.span.start, std::cmp::Reverse(a.span.end)));
        found.dedup_by(|a, b| a.span == b.span);
    }
    let mut form_matches = crate::prof::measure(&crate::prof::FORM_SCAN_NS, || {
        form_anchors(value, &found, options.styles.as_deref(), options.relaxed,
            options.jurisdictions.as_deref(), options.detection_tier)
    });
    let mut form_extended = false;
    for anchor in &mut form_matches {
        if matches!(anchor.family, Some((_, "database_grammar"))) {
            form_extended |= extend_case_prefix(value, anchor, 0);
        }
    }
    if form_extended {
        form_matches.sort_by_key(|a| (a.span.start, std::cmp::Reverse(a.span.end)));
        form_matches.dedup_by(|a, b| a.span == b.span);
    }
    let cores = crate::prof::measure(&crate::prof::RESOLVE_LOOP_NS, || {
        select_cores(value, found, &mut form_matches)
    });
    let mut anchors = crate::prof::measure(&crate::prof::STYLE_CLAIMS_NS, || {
        merge_anchors(value, scopes, cores, form_matches)
    });
    if !enrich { return anchors; }
    for anchor in anchors.iter_mut().filter(|anchor| anchor.reading.is_none()) { anchor.read(value); }
    // Carry the splitter grammar's recognized reporter fields without replacing native extents
    // or pinned Eyecite readings. Its permissive boundary pattern alone does
    // not establish a citation; the registry or direct alias evidence does.
    let mut additional = Vec::new();
    for span in reporters {
        if no_report(value, span.clone()) || numbered_on(&value[span.end..]) { continue; }
        let next = anchors.partition_point(|anchor| anchor.span.end <= span.start);
        let overlap = anchors.get_mut(next).filter(|anchor| anchor.span.start < span.end);
        if overlap.as_ref().is_some_and(|anchor| span.start >= anchor.span.start || anchor.span.end > span.end) { continue; }
        let mut source = Anchor::new(span.clone(), (Authority::Case, "reporter_grammar"));
        source.read(value);
        let registered = source.reading.as_ref().and_then(|reading| reading.fields.reporter.as_deref())
            .is_some_and(|surface| crate::registry::registry().has_reporter_surface(surface)
                || crate::registry::registry().has_journal_surface(surface));
        if !registered && !crate::aliases::observed_form(&value[span.clone()]) { continue; }
        if let Some(anchor) = overlap {
            anchor.source_span = Some(span);
            anchor.reading = source.reading;
        } else {
            let prev_end = anchors[..next]
                .last()
                .map_or(0, |a| a.span.end)
                .max(additional.last().map_or(0, |a: &Anchor| a.span.end));
            extend_case_prefix(value, &mut source, prev_end);
            additional.push(source);
        }
    }
    if !additional.is_empty() {
        anchors.extend(additional);
        anchors.sort_by_key(|anchor| anchor.span.start);
    }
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
        if JOURNAL_ARTICLE.find(core).ok().flatten().is_some_and(|block| block.start() == 0 && block.end() == core.len()) {
            anchor.family = family;
        }
    }
    anchors
}

/// Choose the longest core at each unclaimed start. A journal block can supply the
/// extent while the named reporter inside it supplies the fields, even if that
/// reporter would otherwise lose to a longer core starting at the same position.
fn select_cores(text: &str, found: Vec<Anchor>, form_matches: &mut [Anchor]) -> Vec<Anchor> {
    let mut cores = Vec::with_capacity(found.len());
    let mut candidates = found.into_iter();
    let mut blocks = form_matches.iter_mut().peekable();
    let mut end = 0;
    while let Some(mut anchor) = candidates.next() {
        if anchor.span.start < end { continue; }
        end = anchor.span.end;
        while blocks.next_if(|block| block.span.end <= anchor.span.start).is_some() {}
        if let Some(block) = blocks.peek_mut().filter(|block| {
            block.family.is_some_and(|(auth, reason)| {
                (holds_case(reason)
                    && (block.span != anchor.span || (reason == "article_grammar" && anchor.named_report())))
                    || (auth == Authority::Case
                        && matches!(reason, "reporter_grammar" | "za_reports_grammar")
                        && block.span.start < anchor.span.start)
            }) && block.span.start <= anchor.span.start && end <= block.span.end
        }) {
            if matches!(block.family, Some((_, "article_grammar"))) {
                let nested = std::iter::once(&mut anchor).chain(candidates.as_mut_slice())
                    .take_while(|a| a.span.start < block.span.end)
                    .find(|a| a.span.end <= block.span.end && a.named_report());
                if let Some(named) = nested {
                    let mut reading = named.reading.take();
                    if let (Some(src), Some(dst)) = (&mut block.reading, &mut reading) {
                        if src.fields.url.is_some() {
                            dst.fields.url = src.fields.url.take();
                        }
                    }
                    block.reading = reading;
                } else if block.reading.is_none() {
                    block.read(text);
                }
                if let Some(kind) = block.reading.as_ref().map(|r| r.family().0).filter(|kind| *kind != Authority::Unknown) {
                    block.family = Some((kind, "article_grammar"));
                }
            }
            continue;
        }
        // A report directly before ", supra" is the short title that supra names.
        if SUPRA_AFTER.is_match_screened(&text[end..]) { continue; }
        if anchor.repaired || matches!(anchor.family, Some((Authority::Unknown, _))) {
            if let Some(reading) = &anchor.reading { anchor.family = Some(reading.family()); }
        }
        cores.push(anchor);
    }
    cores
}

/// Each core claims its style as well as its span. Scan the form
/// boundaries before moving the anchors so even a discarded span can bound a style.
fn merge_anchors(text: &str, scopes: &[usize], mut cores: Vec<Anchor>, form_matches: Vec<Anchor>) -> Vec<Anchor> {
    let mut boundaries = form_matches.iter().peekable();
    let (mut any_end, mut style_end, mut floor) = (0, 0, 0);
    for hit in &mut cores {
        while let Some(previous) = boundaries.next_if(|a| a.span.end <= hit.span.start) {
            any_end = previous.span.end;
            if matches!(previous.family, Some((Authority::Statute | Authority::Book, _)
                | (_, "neutral_grammar" | "database_grammar" | "article_grammar" | "online_grammar"))) {
                style_end = any_end;
            }
        }
        if hit.is_case() {
            let boundary = if hit.repaired { any_end } else { style_end };
            let start = floor.max(boundary).max(scope_floor(scopes, hit.span.start));
            hit.claimed_style = Some((start, case_style_start(text, hit.span.start, start)));
        }
        floor = hit.span.end;
    }

    let mut anchors = Vec::with_capacity(cores.len() + form_matches.len());
    let mut remaining = form_matches.into_iter().peekable();
    for hit in cores {
        let start = hit.claimed_style.map_or(hit.span.start, |(_, style)| style);
        while let Some(other) = remaining.next_if(|a| a.span.start < hit.span.end) {
            if other.span.end <= start { anchors.push(other); }
        }
        anchors.push(hit);
    }
    anchors.extend(remaining);
    anchors
}

pub(crate) static US_LAW: std::sync::LazyLock<crate::prefilter::Screened<legal_grammar::AsciiBoundedGrammar>> =
    std::sync::LazyLock::new(|| {
        crate::prefilter::Screened::new(
            || legal_grammar::compile_ascii_bounded_table_entry("cite.us.law.common").unwrap(),
            crate::grammar_literals::entry("cite.us.law.common").ascii(),
        )
    });

pub(crate) fn citation_hits(value: &str) -> Vec<Hit> {
    let (mut spans, _) = core_ranges(value);
    let reads_us = cfg!(feature = "us");
    spans.extend(named_reports(value, &named_selection(None, reads_us, true, true)).into_iter().map(|named| named.span));
    if reads_us && US_LAW.may_match(value) {
        spans.extend(US_LAW.matches(value).map(|(span, _)| span));
    }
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
    if year.is_none()
        && volume.as_deref().is_some_and(|v| {
            v.len() == 4
                && (v.starts_with("19") || v.starts_with("20"))
                && v.bytes().all(|b| b.is_ascii_digit())
                && core.get(v.len()..).is_some_and(|rest| rest.starts_with('-'))
        })
    {
        year.clone_from(&volume);
    }
    // A name written with a space before a period is read closed up ("Harv . L. Rev."), and with the words its shape
    // writes before the volume ("L.R. Ex." of "(1866) L.R. 1 Ex. 265").
    let head = value[named.span.start..named.name.start].trim_end().trim_end_matches(|character: char| character.is_ascii_digit());
    let head = match head.find([')', ']']) { Some(at) if head.starts_with(['(', '[']) => &head[at + 1..], _ => head };
    let words = head.trim_matches(|character: char| character == ',' || character.is_whitespace());
    let mut reporter = closed_up(named.group(value, "reporter")?);
    // The raw official reporter extends to the opening of the nominative citation.
    if named.group(value, "reporter_nominative").is_some() {
        let rest = &value[named.name.end..named.span.end];
        if let Some((gap, _)) = rest.split_once('(').filter(|(gap, _)| gap.trim().is_empty()) {
            reporter.push_str(gap);
        }
    }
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
fn named_reports(value: &str, selection: &crate::named::Selection) -> Vec<crate::named::Named> {
    crate::named::find(value, selection).into_iter().filter(|named| {
        let head = value[named.span.start..named.name.start].trim_end();
        let core = named.span.start + head.trim_end_matches(|character: char| character.is_ascii_digit()).len();
        // A shape that writes words of the name before its volume ("L.R. 1 Ex. 265") is no volume, word and page.
        let framed = head[..core - named.span.start].chars().any(char::is_alphabetic);
        !value[core..named.name.start].contains('\n')
            && (named.groups.iter().any(|(group, _)| matches!(group.as_str(), "volume" | "year" | "year_parenthesized"))
                || named.group(value, "page").is_some_and(|page| page.contains(',')))
            && !value[named.span.end..].strip_prefix('/').is_some_and(|rest| rest.starts_with(|character: char| character.is_ascii_digit()))
            && !chapter_after(&value[named.span.end..])
            && (framed || !month_reporter(&value[core..named.span.end]) && !word_reporter(&value[core..named.span.end]))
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
fn repaired_reports(value: &str) -> Vec<Anchor> {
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
    let (mut hits, reporters) = core_ranges(&view);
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
        if reporters.is_empty() && !registry.has_journal_surface(surface) { return None; }
        let year = reading.fields.year.as_deref().and_then(|year| year.parse::<u16>().ok())?;
        if !reporters.iter().any(|(reporter, _)| crate::classify::holds_year(*reporter, year)) { return None; }
        Some(Anchor { span, reading: Some(Box::new(reading)), repaired: true, ..Anchor::default() })
    }).collect()
}

/// Whether `core` matches `cite.reporter.splitter` as a whole string (linear lazy-DFA).
pub(super) fn is_reporter_splitter_whole(core: &str) -> bool {
    let hits = find_reporter_splitter_hits(core);
    hits.first().is_some_and(|hit| hit.start == 0 && hit.end == core.len())
}

/// Linear lazy-DFA equivalent of `cite.reporter.splitter` with O(1) Rust boundary checks
/// (avoids running `fancy_regex` backtracking across every digit in the document).
fn find_reporter_splitter_hits(value: &str) -> Vec<Hit> {
    static LINEAR_SPLITTER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)(?:\[(?:17|18|19|20)\d{2}(?:-\d{2,4})?\]\s+(?:\d{1,4}\s+)?|\((?:17|18|19|20)\d{2}\),?\s+(?:\d{1,4}\s+)?|\d{1,4}\s+)[A-Z][A-Za-z&.'’-]{1,16}(?:\s+[A-Z][A-Za-z&.'’-]{1,16}){0,4}(?:\s+\((?:\d+[A-Za-z]{0,3}|[Nn]\.?[Ss]\.?)\))?\s+\d{1,5}"
        )
        .expect("linear reporter splitter")
    });
    let mut hits = Vec::new();
    let mut pos = 0usize;
    while pos < value.len() {
        let Some(m) = LINEAR_SPLITTER.find_at(value, pos) else {
            break;
        };
        let start = m.start();
        let end = m.end();
        // 1. Negative lookbehind `(?<![\w.])`
        let prev_ok = value[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '.');
        // 2. Positive lookahead `(?=\s*(?:[,;.]|\bat\b|\band\b|\bwith\b|\(|\[|$))`
        let after = &value[end..];
        let trimmed = after.trim_start();
        let next_ok = if trimmed.is_empty() {
            true
        } else {
            match trimmed.as_bytes()[0] {
                b',' | b';' | b'.' | b'(' | b'[' => true,
                _ if trimmed.len() < after.len() => {
                    let word_end = trimmed
                        .char_indices()
                        .find(|&(_, c)| !c.is_alphanumeric() && c != '_')
                        .map_or(trimmed.len(), |(i, _)| i);
                    let w = &trimmed[..word_end];
                    w.eq_ignore_ascii_case("at")
                        || w.eq_ignore_ascii_case("and")
                        || w.eq_ignore_ascii_case("with")
                }
                _ => false,
            }
        };
        // 3. Negative lookahead `(?!(?:at|and|in|para|paras|of|to|by|online)\b)` on first reporter word
        let rep_ok = if prev_ok && next_ok {
            let s = &value[start..end];
            let mut rest = if s.starts_with('[') {
                s.find(']').map_or(s, |i| &s[i + 1..]).trim_start()
            } else if s.starts_with('(') {
                let r = s.find(')').map_or(s, |i| &s[i + 1..]);
                r.strip_prefix(',').unwrap_or(r).trim_start()
            } else {
                let d = s.bytes().take_while(u8::is_ascii_digit).count();
                s[d..].trim_start()
            };
            // Optional second volume `\d{1,4}\s+` after `[year]` or `(year)`
            if s.starts_with('[') || s.starts_with('(') {
                let d = rest.bytes().take_while(u8::is_ascii_digit).count();
                if d > 0 {
                    rest = rest[d..].trim_start();
                }
            }
            let word_end = rest
                .char_indices()
                .find(|&(_, c)| !c.is_alphanumeric() && c != '_')
                .map_or(rest.len(), |(i, _)| i);
            let w = &rest[..word_end];
            !(w.eq_ignore_ascii_case("at")
                || w.eq_ignore_ascii_case("and")
                || w.eq_ignore_ascii_case("in")
                || w.eq_ignore_ascii_case("para")
                || w.eq_ignore_ascii_case("paras")
                || w.eq_ignore_ascii_case("of")
                || w.eq_ignore_ascii_case("to")
                || w.eq_ignore_ascii_case("by")
                || w.eq_ignore_ascii_case("online"))
        } else {
            false
        };
        if prev_ok && next_ok && rep_ok {
            hits.push(start..end);
            pos = end;
        } else {
            pos = crate::text::window_end(value, start, 1);
        }
    }
    hits
}

fn core_ranges(value: &str) -> (Vec<Hit>, Vec<Hit>) {
    static LOOSELEAF_SUFFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?:-0\d{1,4}|-\d{3,5})\b").expect("looseleaf page suffix")
    });
    let mut found = CITATION_PATTERN.find_all(value)
        .filter(|matched| !month_reporter(matched.as_str()) && !word_reporter(matched.as_str()))
        .map(|matched| {
            let mut end = matched.end();
            if matched.as_str().ends_with(|c: char| c.is_ascii_digit()) {
                if let Some(m) = LOOSELEAF_SUFFIX.find(&value[end..]) {
                    let digits = &m.as_str()[1..];
                    if !(digits.len() == 4 && (digits.starts_with("19") || digits.starts_with("20"))) {
                        end += m.end();
                    }
                }
            }
            matched.start()..end
        })
        .collect::<Vec<_>>();
    // Reports are completed only at an already recognized start.
    let reporters = find_reporter_splitter_hits(value);
    for matched in &reporters {
        if let Ok(idx) = found.binary_search_by_key(&matched.start, |hit| hit.start) {
            found[idx].end = found[idx].end.max(matched.end);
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
    let thousands = value[..hit.start].strip_suffix(',').is_some_and(|rest| {
            (1..=3).contains(&rest.bytes().rev().take_while(u8::is_ascii_digit).count())
        }) && digits(&value[hit.start..]) == 3
        || after.strip_prefix(',').is_some_and(|rest| digits(rest) == 3);
    let leader = before.ends_with("...") || before.ends_with('\u{2026}');
    let mut parts = value[hit.clone()].split_whitespace();
    let eu_oj = matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(year), Some("L" | "C"), Some(issue), None)
            if modern_year(year)
                && !issue.is_empty()
                && issue.bytes().all(|b| b.is_ascii_digit())
    ) && after
        .trim_start()
        .strip_prefix(',')
        .and_then(|rest| rest.trim_start().strip_prefix('p'))
        .is_some_and(|rest| {
            rest.strip_prefix('.')
                .unwrap_or(rest)
                .trim_start()
                .starts_with(|c: char| c.is_ascii_digit())
        });
    let standard_id = value[hit].split_whitespace().any(|tok| {
        let trimmed = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        trimmed.eq_ignore_ascii_case("ISSN")
            || trimmed.eq_ignore_ascii_case("ISBN")
            || trimmed.eq_ignore_ascii_case("ISMN")
    });
    dated || thousands || leader || eu_oj || standard_id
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
    crate::registry::registry().any_reporter_by_surface(surface, |reporter, _|
        reporter.editions().iter().any(|edition| edition.abbreviation() == surface) || reporter.variations().get(surface).is_some())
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

/// Extend a case core backward over an English Law Reports `[(YYYY)] LR` prefix, an Indian
/// `[(YYYY)] Supp.` prefix (`[1994] Supp. 4 SCR 67`, `(1995) Supp. 3 SCC 161`), an adjacent
/// year bracket/angle prefix (`[2020]1`, `[l850] 1 DEN 565`, `< 1996 > 3`), a US docket number
/// before `WL`/`LEXIS` (`No. 12-CV-1369, 2014 WL 4954618`), or a Manupatra header before `MANU/`.
fn extend_case_prefix(value: &str, anchor: &mut Anchor, floor: usize) -> bool {
    static LR_PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?:\((?:18|19)\d{2}\)[ \t]+|\b)L\.?[ \t]*R\.?,?[ \t]+$").expect("lr prefix")
    });
    static SUPP_PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?:^|[\s(;,])(?P<tok>(?:\(|\[)(?P<y>(?:1[89]|20)\d{2})(?:\)|\])[ \t]+Supp\.?[ \t]+)$")
            .expect("supp prefix")
    });
    static YEAR_BRACKET_PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?:^|[\s(;,])(?P<tok>\[(?P<y1>(?:[1lI][789]|20)\d{2})(?:[-\u{2013}]\d{2,4})?\][ \t]*|<\s*(?P<y2>(?:1[89]|20)\d{2})\s*>[ \t]+)$")
            .expect("year bracket prefix")
    });
    static DB_DOCKET_PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?:^|[\s(;,])(?P<tok>(?:(?:Case|Civ(?:il)?\.?(?:[ \t]+A\.?)?|Crim(?:inal)?\.?|Docket|App(?:eal)?\.?)[ \t]+)?Nos?\.?[ \t]+(?P<docket>[A-Za-z0-9:./-]*\d[A-Za-z0-9:./-]*(?:[ \t]*(?:,|&)?[ \t]*(?:[A-Z]{1,6}|[A-Za-z0-9().:/-]*\d[A-Za-z0-9().:/-]*)){0,4})[ \t]*,[ \t]+)$"
        )
        .expect("db docket prefix")
    });
    static MANU_PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?P<tok>\(\d{2}\.\d{2}\.\d{4}[ \t]*-[ \t]*[A-Z]{2,10}\)[ \t]*:[ \t]*)$")
            .expect("manu prefix")
    });
    let core = &value[anchor.span.clone()];
    let before_start = crate::text::line_window_start(value, anchor.span.start, 48).max(floor);
    let prefix_slice = &value[before_start..anchor.span.start];
    if core.starts_with("MANU/") {
        if let Some(caps) = MANU_PREFIX.captures(prefix_slice) {
            if let Some(tok) = caps.name("tok") {
                if anchor.reading.is_none() {
                    anchor.read(value);
                }
                anchor.span.start = before_start + tok.start();
                return true;
            }
        }
        return false;
    }
    if !core.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    if core.contains(" WL ") || core.contains(" LEXIS ") || core.contains("\tWL ") || core.contains(" WL\t") {
        if let Some(caps) = DB_DOCKET_PREFIX.captures(prefix_slice) {
            if let Some(tok) = caps.name("tok") {
                if anchor.reading.is_none() {
                    anchor.read(value);
                }
                if let Some(reading) = anchor.reading.as_deref_mut() {
                    if reading.fields.docket.is_none() {
                        reading.fields.docket = caps.name("docket").map(|m| m.as_str().trim().to_owned());
                    }
                }
                anchor.span.start = before_start + tok.start();
                return true;
            }
        }
    }
    if let Some(m) = LR_PREFIX.find(prefix_slice) {
        if let Some(reading) = anchor.reading.as_deref_mut() {
            if reading.fields.year.is_none() {
                if let Some(y) = m
                    .as_str()
                    .strip_prefix('(')
                    .and_then(|s| s.get(..4))
                    .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                {
                    reading.fields.year = Some(y.to_owned());
                }
            }
        }
        anchor.span.start = before_start + m.start();
        return true;
    }
    if let Some(caps) = SUPP_PREFIX.captures(prefix_slice) {
        if let Some(tok) = caps.name("tok") {
            if let Some(reading) = anchor.reading.as_deref_mut() {
                if reading.fields.year.is_none() {
                    reading.fields.year = caps.name("y").map(|m| m.as_str().to_owned());
                }
            }
            anchor.span.start = before_start + tok.start();
            return true;
        }
    }
    let no_year_yet = anchor.reading.as_ref().is_none_or(|r| r.fields.year.is_none());
    if no_year_yet {
        if let Some(caps) = YEAR_BRACKET_PREFIX.captures(prefix_slice) {
            if let Some(tok) = caps.name("tok") {
                if let Some(reading) = anchor.reading.as_deref_mut() {
                    reading.fields.year = caps.name("y1").or_else(|| caps.name("y2")).map(|m| {
                        let s = m.as_str();
                        if s.starts_with(['l', 'I']) {
                            format!("1{}", &s[1..])
                        } else {
                            s.to_owned()
                        }
                    });
                }
                anchor.span.start = before_start + tok.start();
                return true;
            }
        }
    }
    false
}

