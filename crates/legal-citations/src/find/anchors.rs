use super::secondary::{
    holds_case, journal_core, modern_year, occurrence_family, resolve, secondary_hits, Family,
};
use super::style::{case_style_start, scope_floor};
use super::{
    Hit, CITATION_PATTERN, JOURNAL_ARTICLE, REPORTER_MONTH, REPORTER_WORD,
    SUPRA_AFTER,
};
use crate::model::{Authority, Fields};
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
    pub(super) reading: Option<crate::classify::Reading>,
    pub(super) claimed_style: Option<(usize, usize)>,
}

impl Anchor {
    pub(super) fn new(span: Hit, family: Family) -> Self {
        Self { span, family: Some(family), ..Self::default() }
    }

    pub(super) fn read(&mut self, text: &str) {
        self.reading = crate::classify::read(&text[self.span.clone()], self.family.map_or("", |(_, reason)| reason));
    }
}

#[cfg_attr(not(feature = "us"), allow(unused_variables))]
pub(super) fn citation_anchors(value: &str, options: &Options, scopes: &[usize], enrich: bool) -> Vec<Anchor> {
    // A kind of authority left out is not read: the name scan reads reports and journals, the US grammars those and
    // statutes.
    let reports = options.reads_authority(&[Authority::Case, Authority::Journal]);
    let reads_us = options.reads_us() && options.reads_authority(&[Authority::Case, Authority::Journal, Authority::Statute]);
    let extended_us = options.us_forms();
    let (mut found, reporters) = crate::prof::measure(&crate::prof::PRIMARY_NS, || primary_ranges(value));
    // A report whose year OCR garbled, read repaired, replaces what the grammars read of it unrepaired.
    let mut repaired = crate::prof::measure(&crate::prof::REPAIRED_NS, || {
        if options.ocr_repairs { repaired_reports(value) } else { Vec::new() }
    });
    if !repaired.is_empty() {
        found.retain(|hit| !repaired.iter().any(|(span, _)| hit.start < span.end && span.start < hit.end));
        found.extend(repaired.iter().map(|(span, _)| span.clone()));
    }
    // The registry's named rows read every report, neutral citation and journal citation by a name they give, however
    // the writer spaced it ("248 Nfld. & P.E.I.R. 64", "(1989), 49 N .B .R . 144") ([`named_reports`]). A report or
    // journal citation is read from what they read of it ([`named_reading`]). Without `reports` (no case or journal
    // read) none is read.
    let named = crate::prof::measure(&crate::prof::NAMED_REPORTS_NS, || {
        if reports {
            named_reports(value, &named_selection(options.jurisdictions.as_deref(), reads_us, options.reporter_names, extended_us), reads_us)
        } else { Vec::new() }
    });
    let mut readings: std::collections::HashMap<Hit, crate::classify::Reading> =
        crate::prof::measure(&crate::prof::NAMED_READING_NS, || {
            named
                .iter()
                .filter_map(|named| {
                    named_reading(value, named).map(|reading| (named.span.clone(), reading))
                })
                .collect()
        });
    found.extend(named.iter().map(|named| named.span.clone()));
    // The US forms read their own forms (laws, custom reporters, short forms) and give the reports the named rows read
    // by a name they spell their editions.
    #[cfg(feature = "us")]
    if reads_us {
        crate::prof::measure(&crate::prof::US_SPANS_NS, || {
            found.extend(crate::us::citation_spans(value, extended_us));
        });
    }
    #[cfg(feature = "us")]
    let mut captured = if reads_us && enrich {
        crate::prof::measure(&crate::prof::US_FIND_NS, || crate::us::find(value, extended_us, &named))
    } else {
        Vec::new()
    };
    found.retain(|hit| !value[..hit.start].ends_with('/') && !numbered_on(&value[hit.end..]) && !no_report(value, hit.clone()));
    #[cfg(feature = "us")]
    captured.retain(|matched| !value[..matched.span.start].ends_with('/') && !numbered_on(&value[matched.span.end..]) && !no_report(value, matched.span.clone()));
    // A (year) volume publication page block the citation grammar read only
    // part of is one citation: "(2023) 57:3 RJT 487" is not the issue "3 RJT
    // 487", and "(2021), 25 Can. Crim L Rev 255" is not "(2021), 25 Can.".
    // The block keeps the family its publication names ("(1879), 5 Ex D 264"
    // is a case).
    // Each core's occurrence family, read once however many readings ask it.
    let families = std::cell::RefCell::new(std::collections::HashMap::new());
    let family = |core: &Hit| *families.borrow_mut().entry(core.clone()).or_insert_with(|| occurrence_family(&value[core.clone()], reads_us));
    let mut secondary = crate::prof::measure(&crate::prof::SECONDARY_NS, || {
        secondary_hits(
            value,
            &found,
            &family,
            options.styles.as_deref(),
            options.relaxed,
            options.jurisdictions.as_deref(),
            options.split_tier,
        )
    });
    let mut primary = Vec::new();
    crate::prof::measure(&crate::prof::RESOLVE_LOOP_NS, || {
    for hit in &resolve(found, |hit| hit) {
        // A treaty series block ("Can TS 1994 No 2") holds the number the in-text grammar reads, and a gazette page
        // ("1991 GOQ 2, 1447") the year, capitals and number it reads as a decision. A block of just a report or journal
        // citation the named rows read is that citation, styled as its grammar reads it ("(2031), 25 Can Crim L Rev 255"
        // after the article's title), but where the hit is read from its text repaired.
        let read_repaired = repaired.iter().any(|(span, _)| span == hit);
        // `secondary` is sorted and non-overlapping (`resolve`), so binary search finds the only possible container in O(log S).
        let sec_idx = secondary.partition_point(|whole| whole.span.end <= hit.start);
        let container = secondary.get_mut(sec_idx).filter(|whole| {
            whole.family.is_some_and(|(_, reason)| holds_case(reason))
                && whole.span.start <= hit.start
                && hit.end <= whole.span.end
                && (whole.span != *hit
                    || (!read_repaired
                        && whole.family.is_some_and(|(_, reason)| reason == "article_grammar")
                        && readings.contains_key(hit)))
        });
        match container {
            Some(whole) => if whole.reading.is_none() && whole.family.is_some_and(|(_, reason)| reason == "article_grammar") {
                // A report or journal citation the named rows read is read as they read it, the block styling it.
                let nested_key = readings
                    .keys()
                    .find(|span| whole.span.start <= span.start && span.end <= whole.span.end)
                    .cloned();
                match nested_key.and_then(|k| readings.remove(&k)) {
                    Some(reading) => whole.reading = Some(reading),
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
                    match readings.remove(hit) {
                        Some(reading) => {
                            let family = if family.0 == Authority::Unknown { reading.family() } else { family };
                            primary.push(Anchor { reading: Some(reading), ..Anchor::new(hit.clone(), family) });
                        }
                        None => primary.push(Anchor::new(hit.clone(), family)),
                    }
                }
            },
        }
    }
    });
    // Precompute sorted secondary end positions for O(log S) floor lookups during style claims.
    let mut sec_all_ends: Vec<usize> = secondary.iter().map(|a| a.span.end).collect();
    sec_all_ends.sort_unstable();
    let mut sec_floor_ends: Vec<usize> = secondary
        .iter()
        .filter(|a| {
            a.family.is_some_and(|(kind, reason)| {
                kind == Authority::Statute
                    || kind == Authority::Book
                    || reason == "neutral_grammar"
                    || reason == "database_grammar"
                    || reason == "article_grammar"
                    || reason == "online_grammar"
            })
        })
        .map(|a| a.span.end)
        .collect();
    sec_floor_ends.sort_unstable();
    let mut claimed = Vec::with_capacity(primary.len());
    let mut floor = 0;
    crate::prof::measure(&crate::prof::STYLE_CLAIMS_NS, || {
    for hit in &mut primary {
        let ends = if hit.repaired { &sec_all_ends } else { &sec_floor_ends };
        let idx = ends.partition_point(|&end| end <= hit.span.start);
        let secondary_end = idx.checked_sub(1).map_or(0, |i| ends[i]);
        let style_floor = floor.max(secondary_end).max(scope_floor(scopes, hit.span.start));
        let start = if hit.family.is_some_and(|(kind, _)| kind == Authority::Case) {
            let s = case_style_start(value, hit.span.start, style_floor);
            hit.claimed_style = Some((style_floor, s));
            s
        } else {
            hit.span.start
        };
        claimed.push(start..hit.span.end);
        floor = hit.span.end;
    }
    });
    // The primary hit wins when a secondary span overlaps it (`claimed` is sorted and non-overlapping).
    let mut anchors = secondary
        .into_iter()
        .filter(|anchor| {
            let idx = claimed.partition_point(|hit| hit.end <= anchor.span.start);
            !claimed.get(idx).is_some_and(|hit| hit.start < anchor.span.end)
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
            || anchor.reading.as_ref().is_some_and(crate::classify::Reading::source_captured)) { continue; }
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
        if reporters.is_empty() && !registry.has_journal_surface(surface) { return None; }
        let year = reading.fields.year.as_deref().and_then(|year| year.parse::<u16>().ok())?;
        if !reporters.iter().any(|(reporter, _)| crate::classify::holds_year(*reporter, year)) { return None; }
        Some((span, reading))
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
    let bytes = value.as_bytes();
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
            // Optional secondary volume `\d{1,4}\s+` after `[year]` or `(year)`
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
            let mut next = start + 1;
            while next < bytes.len() && !value.is_char_boundary(next) {
                next += 1;
            }
            pos = next;
        }
    }
    hits
}

fn primary_ranges(value: &str) -> (Vec<Hit>, Vec<Hit>) {
    let mut found = CITATION_PATTERN.find_all(value)
        .filter(|matched| !month_reporter(matched.as_str()) && !word_reporter(matched.as_str()))
        .map(|matched| matched.start()..matched.end())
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
    let thousands = value[..hit.start].strip_suffix(',').is_some_and(|rest| rest.ends_with(|c: char| c.is_ascii_digit()))
            && digits(&value[hit.start..]) == 3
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

