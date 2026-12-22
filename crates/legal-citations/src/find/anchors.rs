use super::forms::{ holds_case, journal_core, occurrence_family, resolve, form_anchors, Family };
use super::style::{case_style_start, scope_floor};
use super::{ Hit, JOURNAL_ARTICLE, REPORTER_MONTH, SUPRA_AFTER };
use crate::model::{Authority, Fields};
use crate::text::{is_ascii_word_byte, is_recent_year_bytes, modern_year, skip_js_ws_step, ByteCursor};
use crate::Options;
use std::sync::LazyLock;

static WORD_REP_RE: LazyLock<legal_grammar::CompiledEcmascriptGrammar> = LazyLock::new(|| crate::prefilter::linear("cite.reporter.word"));
static US_LAW_AC: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| crate::prefilter::dfa_ac(
    false, ["USC", "U.S.C", "U. S. C", "U.S. C", "U. S.C", "CFR", "C.F.R", "C. F. R", "C.F. R", "C. F.R"]));
static US_LAW_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(concat!(
    r"(?P<title>\d+)[ \t\r\n\xA0]+(?P<reporter>U\.?[ \t\r\n\xA0]*S\.?[ \t\r\n\xA0]*C\.?(?:[ \t\r\n\xA0]*(?:A\.?|S\.?))?|C\.?[ \t\r\n\xA0]*F\.?[ \t\r\n\xA0]*R\.?)",
    r"(?:[ \t\r\n\xA0]*§+[ \t\r\n\xA0]*|[ \t\r\n\xA0]+)(?P<section>\d(?:[A-Za-z0-9().-]*[A-Za-z0-9)])?)"
)).expect("us law regex"));

/// Discovered authority anchor; unclassified spans are read during materialization.
#[derive(Default)]
pub(super) struct Anchor {
    pub(super) span: Hit,
    pub(super) source_span: Option<Hit>,
    /// True when read from an OCR-repaired copy ([`repaired_reports`]).
    pub(super) repaired: bool,
    pub(super) relaxed: bool,
    pub(super) family: Option<Family>,
    pub(super) reading: Option<Box<crate::classify::Reading>>,
    pub(super) claimed_style: Option<(usize, usize)>,
}

impl Anchor {
    pub(super) fn new(span: Hit, family: Family) -> Self { Self { span, family: Some(family), ..Self::default() } }

    pub(super) fn is_case(&self) -> bool { self.family.is_some_and(|(kind, _)| kind == Authority::Case) }

    fn named_report(&self) -> bool {
        !self.repaired && self.reading.as_ref().is_some_and(|reading| reading.fields.reporter.is_some())
    }

    fn read(&mut self, text: &str) {
        let reason = self.family.map_or("", |(_, r)| r);
        self.reading = crate::classify::read(&text[self.span.clone()], reason).map(Box::new);
    }
}

pub(super) fn citation_anchors(value: &str, options: &Options, scopes: &[usize], enrich: bool) -> Vec<Anchor> {
    let reports = options.reads_authority(&[Authority::Case, Authority::Journal]);
    let reads_us = options.reads_us() && options.reads_authority(&[Authority::Case, Authority::Journal, Authority::Statute]);
    let extended_us = options.us_forms();
    let (mut spans, reporters) = core_ranges(value);
    // Prefer repaired, then named registry reading, then unclassified span on equal extents.
    let mut found = if options.ocr_repairs { repaired_reports(value) } else { Vec::new() };
    if !found.is_empty() {
        let repaired = super::CitationRanges::new(found.iter().map(|a| a.span.clone()));
        spans.retain(|hit| !repaired.overlaps(hit));
    }
    if reports {
        let named = named_reports(value, &named_selection(options.jurisdictions.as_deref(), reads_us, options.reporter_names, extended_us));
        found.extend(named.into_iter().map(|named| Anchor {
            reading: named_reading(value, &named).map(Box::new),
            span: named.span,
            ..Anchor::default()
        }));
    }
    if reads_us {
        found.extend(find_us_law_matches(value).into_iter().filter_map(|(span, title, reporter, section)| {
            let r = crate::classify::us_code_reading_parts(value[title].trim(), value[reporter].trim(), value[section].trim())?;
            let kind = r.authority?;
            Some(Anchor { reading: Some(Box::new(r)), ..Anchor::new(span, (kind, "statute_grammar")) })
        }));
    }
    found.extend(spans.into_iter().map(|span| Anchor { span, ..Anchor::default() }));
    sort_dedup_anchors(&mut found);
    found.retain(|a| !value[..a.span.start].ends_with('/') && !numbered_on(&value[a.span.end..])
        && !no_report(value, a.span.clone())
        && (a.family.is_some_and(|(k, _)| k.is_legislation()) || !crate::text::has_blank_line(&value[a.span.clone()])));
    // Citation forms need all overlapping case ranges, before the longest match wins.
    let mut lr_extended = false;
    for anchor in &mut found {
        anchor.family.get_or_insert_with(|| occurrence_family(&value[anchor.span.clone()]));
        let near_prefix = value.get(anchor.span.start.saturating_sub(6)..anchor.span.start)
            .is_some_and(|s| s.contains('R') || s.ends_with("[1 "));
        if anchor.is_case() || near_prefix || anchor.reading.as_ref().is_some_and(|r| r.family().0 == Authority::Case) {
            lr_extended |= extend_case_prefix(value, anchor, 0);
        }
    }
    if lr_extended { sort_dedup_anchors(&mut found); }
    let mut form_matches = form_anchors(value, &found, options.styles.as_deref(), options.relaxed,
        options.jurisdictions.as_deref(), options.jurisdiction_priority.first().map(String::as_str),
        options.detection_tier, options.authorities.as_deref());
    if form_matches.iter_mut().fold(false, |ext, a| {
        ext | (matches!(a.family, Some((_, "database_grammar"))) && extend_case_prefix(value, a, 0))
    }) { sort_dedup_anchors(&mut form_matches); }
    let cores = select_cores(value, found, &mut form_matches);
    let mut anchors = merge_anchors(value, scopes, cores, form_matches);
    if !enrich { return anchors; }
    for anchor in &mut anchors {
        if anchor.reading.is_none() { anchor.read(value); }
        if anchor.repaired || matches!(anchor.family, None | Some((Authority::Unknown, _))) {
            if let Some(family) = anchor.reading.as_ref().map(|r| r.family()).filter(|f| f.0 != Authority::Unknown) {
                anchor.family = Some(family);
            }
        }
    }
    // Preserve splitter reporter fields when backed by registry or alias evidence.
    let mut additional = Vec::new();
    let registry = crate::registry::registry();
    let known_surface = |s: &str| registry.has_reporter_surface(s) || registry.has_journal_surface(s);
    for span in reporters {
        let next = anchors.partition_point(|anchor| anchor.span.end <= span.start);
        let overlap = anchors.get_mut(next).filter(|anchor| anchor.span.start < span.end);
        if overlap.as_ref().is_some_and(|a| span.start >= a.span.start || a.span.end > span.end) { continue; }
        let span_str = &value[span.clone()];
        let (raw_rep, stripped_rep) = splitter_reporter_surfaces(span_str);
        if !raw_rep.is_empty() && !raw_rep.contains('(') && !known_surface(raw_rep) && !known_surface(stripped_rep)
            && !crate::aliases::observed_form(span_str) && !span_str.contains("CanLII")
        { continue; }
        if no_report(value, span.clone()) || month_reporter(span_str) || numbered_on(&value[span.end..]) { continue; }
        let mut source = Anchor::new(span.clone(), (Authority::Case, "reporter_grammar"));
        source.read(value);
        let registered = source.reading.as_ref().and_then(|r| r.fields.reporter.as_deref()).is_some_and(known_surface);
        if !registered && !crate::aliases::observed_form(span_str) { continue; }
        if let Some(anchor) = overlap {
            // Extend over an unbracketed leading year when the splitter shares the same ending.
            if span.start < anchor.span.start && span.end == anchor.span.end
                && value.get(span.start..anchor.span.start).is_some_and(|lead| {
                    let y = lead.trim();
                    y.len() == 4 && is_recent_year_bytes(y.as_bytes(), 0)
                })
            {
                anchor.span.start = span.start;
                if let Some((fl, st)) = anchor.claimed_style { anchor.claimed_style = Some((fl.min(span.start), st.min(span.start))); }
            }
            anchor.source_span = Some(span);
            if anchor.family.is_none_or(|(a, _)| a == Authority::Unknown) {
                anchor.family = source.reading.as_ref().map(|r| r.family()).or(source.family);
            }
            anchor.reading = source.reading;
        } else {
            let prev_end = anchors[..next].last().map_or(0, |a| a.span.end)
                .max(additional.last().map_or(0, |a: &Anchor| a.span.end));
            extend_case_prefix(value, &mut source, prev_end);
            additional.push(source);
        }
    }
    if !additional.is_empty() {
        anchors.extend(additional);
        anchors.sort_by_key(|anchor| anchor.span.start);
    }
    for idx in 0..anchors.len() {
        let next_start = anchors.get(idx + 1).map_or(value.len(), |a| a.span.start);
        super::forms::extend_cw_court_code(value, &mut anchors[idx], next_start);
    }
    // Align Case/Journal family on exact `JOURNAL_ARTICLE` matches so styling matches the publication.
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

/// Choose the longest unclaimed core; journal blocks may borrow fields from nested named reports.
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
                (holds_case(reason) && (block.span != anchor.span || (reason == "article_grammar" && anchor.named_report())))
                    || (auth == Authority::Case
                        && matches!(reason, "reporter_grammar" | "za_reports_grammar" | "ng_part_reports_grammar" | "in_reports_grammar")
                        && (block.span.start < anchor.span.start || anchor.span.end < block.span.end))
            }) && block.span.start <= anchor.span.start && end <= block.span.end
        }) {
            if matches!(block.family, Some((_, "article_grammar"))) {
                let nested = std::iter::once(&mut anchor).chain(candidates.as_mut_slice())
                    .take_while(|a| a.span.start < block.span.end)
                    .find(|a| a.span.end <= block.span.end && a.named_report());
                if let Some(named) = nested {
                    let mut reading = named.reading.take();
                    if let (Some(src), Some(dst)) = (&mut block.reading, &mut reading) {
                        if src.fields.url.is_some() { dst.fields.url = src.fields.url.take(); }
                    }
                    block.reading = reading;
                } else if block.reading.is_none() { block.read(text); }
                if let Some(kind) = block.reading.as_ref().map(|r| r.family().0).filter(|kind| *kind != Authority::Unknown) {
                    block.family = Some((kind, "article_grammar"));
                }
            }
            continue;
        }
        // A report directly before ", supra" is the short title that supra names.
        if SUPRA_AFTER.is_match_screened(&text[end..crate::text::window_end(text, end, 32)]) { continue; }
        if anchor.repaired || matches!(anchor.family, Some((Authority::Unknown, _))) {
            if let Some(reading) = &anchor.reading { anchor.family = Some(reading.family()); }
        }
        cores.push(anchor);
    }
    cores
}

/// Claim each core's style boundary before moving anchors into the merged output.
fn merge_anchors(text: &str, scopes: &[usize], mut cores: Vec<Anchor>, form_matches: Vec<Anchor>) -> Vec<Anchor> {
    let mut boundaries = form_matches.iter().peekable();
    let (mut any_end, mut style_end, mut floor) = (0, 0, 0);
    for hit in &mut cores {
        while let Some(previous) = boundaries.next_if(|a| a.span.end <= hit.span.start) {
            any_end = previous.span.end;
            if matches!(previous.family, Some((Authority::Case | Authority::Statute | Authority::Regulation | Authority::Treaty | Authority::Book, _)
                | (_, "article_grammar" | "online_grammar"))) { style_end = any_end; }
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

pub(crate) fn citation_hits(value: &str) -> Vec<Hit> {
    let (mut spans, _) = core_ranges(value);
    let reads_us = cfg!(feature = "us");
    spans.extend(named_reports(value, &named_selection(None, reads_us, true, true)).into_iter().map(|named| named.span));
    if reads_us { spans.extend(find_us_law_matches(value).into_iter().map(|(span, ..)| span)); }
    resolve(spans, |span| span)
}

/// Build a [`crate::named::Selection`] matching the active options.
pub(crate) fn named_selection(jurisdictions: Option<&[String]>, reads_us: bool, authored: bool, roman_pages: bool) -> crate::named::Selection {
    crate::named::Selection { jurisdictions: jurisdictions.map(<[String]>::to_vec), authored,
        upstream: cfg!(feature = "us") && reads_us, short: reads_us, roman_pages }
}

/// Classify a report or journal citation matched by [`crate::named`].
fn named_reading(value: &str, named: &crate::named::Named) -> Option<crate::classify::Reading> {
    if named.rows.iter().chain(&named.variations).any(|row| row.table == crate::named::Table::Courts) { return None; }
    let group = |name: &str| named.group(value, name).map(str::to_owned);
    let core = &value[named.span.clone()];
    let open = core.chars().next().filter(|opening| matches!(opening, '[' | '(')).map(String::from);
    let (mut year, mut volume) = (group("year").or_else(|| group("year_parenthesized")), group("volume"));
    if year.is_none() && open.is_some() && volume.as_deref().is_some_and(|volume| core[1..].starts_with(volume)) {
        year = volume.take();
    }
    if year.is_none() && volume.as_deref().is_some_and(|v| {
        v.len() == 4 && (v.starts_with("19") || v.starts_with("20")) && v.bytes().all(|b| b.is_ascii_digit())
            && core.get(v.len()..).is_some_and(|rest| rest.starts_with('-'))
    }) { year.clone_from(&volume); }
    // Close up spaces before periods and prepend any words preceding the volume.
    let head = value[named.span.start..named.name.start].trim_end().trim_end_matches(|character: char| character.is_ascii_digit());
    let head = match head.find([')', ']']) { Some(at) if head.starts_with(['(', '[']) => &head[at + 1..], _ => head };
    let words = head.trim_matches(|character: char| character == ',' || character.is_whitespace());
    let mut reporter = closed_up(named.group(value, "reporter")?);
    // The raw official reporter extends to the opening of the nominative citation.
    if named.group(value, "reporter_nominative").is_some() {
        let rest = &value[named.name.end..named.span.end];
        if let Some((gap, _)) = rest.split_once('(').filter(|(gap, _)| gap.trim().is_empty()) { reporter.push_str(gap); }
    }
    let reporter = if words.chars().any(char::is_alphabetic) { format!("{words} {reporter}") } else { reporter };
    let fields = Fields { year, volume, reporter: Some(reporter), page: group("page"), ..Fields::default() };
    // McGill's unverified list includes report series; require journal shape when sole source.
    let rows = || named.rows.iter().chain(&named.variations);
    let journal = rows().all(|row| row.table == crate::named::Table::Journals)
        && (rows().any(|row| row.source != "mcgill") || journal_core(core));
    Some(crate::classify::reported_fields(fields, journal, group("issue").is_some(), open, named.short_at))
}

/// Find named report/journal citations in `value`, filtering headings, bare names, slashes, and statutes.
fn named_reports(value: &str, selection: &crate::named::Selection) -> Vec<crate::named::Named> {
    crate::named::find(value, selection).into_iter().filter(|named| {
        let head = value[named.span.start..named.name.start].trim_end();
        let core = named.span.start + head.trim_end_matches(|character: char| character.is_ascii_digit()).len();
        // A shape that writes words of the name before its volume ("L.R. 1 Ex. 265") is no volume, word and page.
        let framed = head[..core - named.span.start].chars().any(char::is_alphabetic);
        let gap = &value[core..named.name.start];
        let single_digit_reporter_wrap = gap.contains('\n') && !gap.contains("\n\n")
            && value[named.name.clone()].bytes().any(|b| b.is_ascii_digit())
            && !["No.", "NO.", "no."].iter().any(|p| value[..core].trim_end().ends_with(p));
        (!gap.contains('\n') || single_digit_reporter_wrap)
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
    if !core.as_bytes().windows(2).any(|w| w[1] == b'.' && (w[0].is_ascii_whitespace() || w[0] >= 0x80)) {
        return core.to_owned();
    }
    let mut closed = String::with_capacity(core.len());
    for character in core.chars() {
        if character == '.' { closed.truncate(closed.trim_end().len()); }
        closed.push(character);
    }
    closed
}

/// Repair OCR-garbled years (`[19381`, `(l915)`) in place when backed by a known reporter run.
fn repaired_reports(value: &str) -> Vec<Anchor> {
    let bytes = value.as_bytes();
    let mut repair_edits: Vec<(usize, u8)> = Vec::new();
    for at in memchr::memchr2_iter(b'[', b'(', bytes) {
        if at + 6 > bytes.len() { break; }
        let closer = if bytes[at] == b'[' { b']' } else { b')' };
        if bytes[at] == b'[' && is_recent_year_bytes(bytes, at + 1) && bytes[at + 5] == b'1'
            && bytes.get(at + 6).is_some_and(u8::is_ascii_whitespace)
            && !bytes[at + 1..].iter().take_while(|byte| **byte != b'\n').any(|byte| *byte == b']')
        {
            repair_edits.push((at + 5, b']'));
        } else if matches!(bytes[at + 1], b'l' | b'I') && bytes[at + 5] == closer
            && is_recent_year_bytes(&[b'1', bytes[at + 2], bytes[at + 3], bytes[at + 4]], 0)
        { repair_edits.push((at + 1, b'1')); }
    }
    if repair_edits.is_empty() { return Vec::new(); }
    let mut view = bytes.to_vec();
    for &(pos, replacement) in &repair_edits { view[pos] = replacement; }
    let view = String::from_utf8(view).expect("replacing ASCII bytes with ASCII keeps UTF-8");
    let (mut hits, reporters) = core_ranges(&view);
    hits.extend(reporters);
    let registry = crate::registry::registry();
    let holds = |hit: &Hit| {
        let first = repair_edits.partition_point(|&(at, _)| at < hit.start);
        repair_edits.get(first).is_some_and(|&(at, _)| at < hit.end)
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

#[inline]
fn is_rep_word_char(ch: char) -> bool {
    ch.is_ascii_alphabetic() || matches!(ch, '&' | '.' | '\'' | '\u{2019}' | '\u{201f}' | '-')
}

#[inline(always)]
fn swar_cite_mask(chunk: u64) -> u64 {
    let a = chunk & 0x7F7F_7F7F_7F7F_7F7F;
    let digits = !chunk & a.wrapping_add(0x5050_5050_5050_5050) & !a.wrapping_add(0x4646_4646_4646_4646);
    let xp = chunk ^ 0x2828_2828_2828_2828;
    let parens = xp.wrapping_sub(0x0101_0101_0101_0101) & !xp;
    let xb = chunk ^ 0x5B5B_5B5B_5B5B_5B5B;
    let bracks = xb.wrapping_sub(0x0101_0101_0101_0101) & !xb;
    (digits | parens | bracks) & 0x8080_8080_8080_8080
}

#[inline(always)]
fn next_cite_start(bytes: &[u8], mut pos: usize, limit: usize) -> usize {
    while pos + 8 <= limit {
        let mask = swar_cite_mask(u64::from_le_bytes(bytes[pos..pos + 8].try_into().unwrap()));
        if mask != 0 { return pos + (mask.trailing_zeros() >> 3) as usize; }
        pos += 8;
    }
    pos
}

#[inline]
fn strip_year_vol(s: &str) -> &str {
    let mut rest = if s.starts_with('[') {
        s.find(']').map_or(s, |i| &s[i + 1..]).trim_start()
    } else if s.starts_with('(') {
        let r = s.find(')').map_or(s, |i| &s[i + 1..]);
        r.strip_prefix(',').unwrap_or(r).trim_start()
    } else { s[leading_digits(s)..].trim_start() };
    let d = leading_digits(rest);
    if d > 0 { rest = rest[d..].trim_start(); }
    rest
}

#[inline]
fn scan_rep_word(c: &mut ByteCursor<'_>, max: usize) -> Option<usize> {
    let mut cnt = 0usize;
    while c.p < c.b.len() && cnt < max {
        let b = c.b[c.p];
        if b < 0x80 {
            if !(b.is_ascii_alphabetic() || matches!(b, b'&' | b'.' | b'\'' | b'-')) { break; }
            c.p += 1;
        } else {
            let ch = c.rest().chars().next()?;
            if !is_rep_word_char(ch) { break; }
            c.p += ch.len_utf8();
        }
        cnt += 1;
    }
    Some(cnt)
}

#[inline]
fn match_ns_qual(c: &mut ByteCursor<'_>) -> bool {
    let saved = c.p;
    let ok = c.peek().is_some_and(|b| matches!(b, b'N' | b'n')) && { c.p += 1; c.eat(b'.'); true }
        && c.peek().is_some_and(|b| matches!(b, b'S' | b's')) && { c.p += 1; c.eat(b'.'); true }
        && c.eat(b')');
    if !ok { c.p = saved; }
    ok
}

/// Extract `(raw_reporter, stripped_reporter)` candidates from a `find_reporter_splitter_hits` span.
fn splitter_reporter_surfaces(span_str: &str) -> (&str, &str) {
    let rest = strip_year_vol(span_str);
    let page_digits = rest.bytes().rev().take_while(u8::is_ascii_digit).count();
    let raw = rest[..rest.len() - page_digits].trim_end_matches(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n' | ','));
    let mut rep = raw;
    while let Some(tail_ws) = rep.trim_end_matches('.').rfind(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n')) {
        let last = &rep.trim_end_matches('.')[tail_ws + 1..];
        if !crate::text::matches_ascii_ci(last, &["at", "atp", "p", "page", "no"]) { break; }
        rep = rep[..tail_ws].trim_end();
    }
    (raw, rep)
}

fn match_reporter_body_at(value: &str, start: usize) -> Option<usize> {
    let mut c = ByteCursor::new(value, start);
    if !c.peek().is_some_and(|b| b.is_ascii_uppercase()) { return None; }
    c.p += 1;
    if scan_rep_word(&mut c, 16)? == 0 { return None; }
    for _ in 0..4 {
        let saved = c.p;
        c.skip_ascii_ws();
        if c.p == saved { break; }
        if c.eat(b'&') { continue; }
        if c.peek().is_some_and(|b| b.is_ascii_alphabetic()) { c.p += 1; scan_rep_word(&mut c, 16)?; }
        else { c.p = saved; break; }
    }
    let before_paren = c.p;
    c.skip_ascii_ws();
    if c.eat(b'(') {
        let mut q = c;
        let ok = if q.peek().is_some_and(|b| b.is_ascii_digit()) {
            q.eat_digits(); q.eat_max(3, |b| b.is_ascii_alphabetic()); q.eat(b')')
        } else {
            match_ns_qual(&mut q) || (q.peek().is_some_and(|b| b.is_ascii_uppercase()) && {
                q.p += 1; q.eat_max(10, |b| b.is_ascii_alphabetic() || matches!(b, b'.' | b'&' | b' ')); q.eat(b')')
            })
        };
        c.p = if ok { q.p } else { before_paren };
    } else { c.p = before_paren; }
    let after_word = c.p;
    c.skip_hws();
    if c.eat(b',') { c.skip_ascii_ws(); }
    else { c.p = after_word; c.skip_ascii_ws(); if c.p == after_word { return None; } }
    if c.eat_max(5, |b| b.is_ascii_digit()) == 0 { return None; }
    if c.peek() == Some(b'n') && !c.b.get(c.p + 1).is_some_and(u8::is_ascii_alphanumeric) { c.p += 1; }
    Some(c.p)
}

#[inline]
fn match_opt_vol_body(value: &str, p: usize, max_vol_digits: usize) -> Option<usize> {
    let mut c = ByteCursor::new(value, p);
    let d = c.eat_max(max_vol_digits + 1, |b| b.is_ascii_digit());
    if (1..=max_vol_digits).contains(&d) {
        let after_d = c.p;
        c.skip_ascii_ws();
        if c.p > after_d { if let Some(end) = match_reporter_body_at(value, c.p) { return Some(end); } }
    }
    match_reporter_body_at(value, p)
}

fn match_reporter_splitter_at(value: &str, start: usize) -> Option<usize> {
    let mut c = ByteCursor::new(value, start);
    match c.peek()? {
        b'[' => {
            if !is_recent_year_bytes(c.b, start + 1) { return None; }
            c.p = start + 5;
            if c.eat_dash() && !(2..=4).contains(&c.eat_max(4, |b| b.is_ascii_digit())) { return None; }
            if !c.eat(b']') { return None; }
            c.skip_ascii_ws();
            match_opt_vol_body(value, c.p, 4)
        }
        b'(' => {
            if !is_recent_year_bytes(c.b, start + 1) || c.b.get(start + 5) != Some(&b')') { return None; }
            c.p = start + 6;
            c.eat(b',');
            let pre = c.p;
            c.skip_ascii_ws();
            (c.p > pre).then(|| match_opt_vol_body(value, c.p, 4)).flatten()
        }
        b'0'..=b'9' => {
            let d1 = c.eat_max(5, |b| b.is_ascii_digit());
            let pre = c.p;
            c.skip_ascii_ws();
            if d1 > 4 || c.p == pre { return None; }
            if d1 == 4 && is_recent_year_bytes(c.b, start) { match_opt_vol_body(value, c.p, 3) }
            else { match_reporter_body_at(value, c.p) }
        }
        _ => None,
    }
}

#[inline]
fn skip_digits(bytes: &[u8], mut p: usize) -> usize {
    while p < bytes.len() && bytes[p].is_ascii_digit() { p += 1; }
    p
}
#[inline] fn leading_digits(s: &str) -> usize { skip_digits(s.as_bytes(), 0) }
#[inline] fn first_word(s: &str) -> &str {
    &s[..s.char_indices().find(|&(_, c)| !c.is_alphanumeric() && c != '_').map_or(s.len(), |(i, _)| i)]
}

#[inline]
fn match_opt_paren_tail(c: &mut ByteCursor<'_>) -> Option<usize> {
    let end = c.p;
    if c.skip_js_ws() > 0 && c.eat(b'(') && c.eat_while(|b| b.is_ascii_uppercase() || b == b'.') > 0 && c.eat(b')') {
        return Some(c.p);
    }
    Some(end)
}

#[inline]
fn match_series_qual(c: &mut ByteCursor<'_>) -> bool {
    let saved = c.p;
    if !c.eat(b'(') { return false; }
    let ok = if c.peek().is_some_and(|b| b.is_ascii_digit()) {
        c.p += 1; c.eat_max(2, |b| b.is_ascii_lowercase()); c.eat(b')')
    } else { match_ns_qual(c) };
    if !ok { c.p = saved; }
    ok
}

#[inline]
fn consume_rep_chars(c: &mut ByteCursor<'_>, min: usize, max: usize, allow_quotes: bool) -> bool {
    let mut cnt = 0usize;
    while c.p < c.b.len() && cnt < max {
        let b = c.b[c.p];
        if b < 0x80 && (b.is_ascii_alphabetic() || b == b'.' || (allow_quotes && b == b'\'')) { c.p += 1; }
        else if allow_quotes && b == 0xE2 && matches!(c.b.get(c.p + 1..c.p + 3), Some([0x80, 0x99] | [0x80, 0x9F])) { c.p += 3; }
        else { break; }
        cnt += 1;
    }
    cnt >= min
}

#[inline]
fn match_in_text_at(value: &str, bytes: &[u8], pos: usize) -> Option<usize> {
    match bytes[pos] {
        b'[' => {
            let mut c = ByteCursor::new(value, pos + 1);
            c.skip_js_ws();
            let y_start = c.p;
            let yd = c.eat_digits();
            if yd < 4 { return None; }
            c.p = y_start + 4;
            let after_y = c.p;
            c.skip_js_ws();
            if yd == 4 && c.eat(b']') && c.req_js_ws().is_some()
                && c.peek().is_some_and(|b| b.is_ascii_uppercase())
            {
                let mut q = c;
                q.p += 1;
                let mut dots = 0usize;
                while dots < 4 && q.peek() == Some(b'.') && q.b.get(q.p + 1).is_some_and(u8::is_ascii_uppercase) {
                    q.p += 2;
                    dots += 1;
                }
                if dots >= 1 {
                    q.eat(b'.');
                    if q.req_js_ws().is_some() && q.eat_slice(b"No") {
                        q.eat(b'.');
                        if q.req_js_ws().is_some() && q.req_digits().is_some() {
                            return match_opt_paren_tail(&mut q);
                        }
                    }
                }
            }
            c.p = after_y;
            let saved = c.p;
            if c.eat_dash() && c.eat_max(4, |b| b.is_ascii_digit()) < 2 { c.p = saved; }
            c.skip_js_ws();
            if !c.eat(b']') { return None; }
            c.skip_js_ws();
            let before_vol = c.p;
            if !(c.eat_digits() > 0 && c.skip_js_ws() > 0) { c.p = before_vol; }
            if !c.peek().is_some_and(|b| b.is_ascii_uppercase()) { return None; }
            c.p += 1;
            if !consume_rep_chars(&mut c, 1, 12, true) { return None; }
            for _ in 0..3 {
                let s = c.p;
                if !(c.skip_js_ws() > 0 && c.peek().is_some_and(|b| b.is_ascii_uppercase())) { c.p = s; break; }
                c.p += 1;
                if !consume_rep_chars(&mut c, 0, 12, false) { c.p = s; break; }
            }
            c.req_js_ws()?;
            c.req_digits()?;
            Some(c.p)
        }
        b'(' => {
            let mut c = ByteCursor::new(value, pos + 1);
            if pos + 6 > c.b.len() || c.eat_digits() != 4 || !c.eat(b')') { return None; }
            c.eat(b',');
            c.req_js_ws()?;
            c.req_digits()?;
            c.req_js_ws()?;
            if !c.peek().is_some_and(|b| b.is_ascii_uppercase()) { return None; }
            c.p += 1;
            if !consume_rep_chars(&mut c, 1, 14, false) { return None; }
            let mut end = c.p;
            c.skip_js_ws();
            if match_series_qual(&mut c) { end = c.p; } else { c.p = end; }
            if c.skip_js_ws() > 0 && c.eat_digits() > 0 { end = c.p; }
            Some(end)
        }
        b'0'..=b'9' if pos == 0 || !is_ascii_word_byte(bytes[pos - 1]) => {
            if is_recent_year_bytes(bytes, pos) {
                let mut c = ByteCursor::new(value, pos + 4);
                if c.req_js_ws().is_some() && c.eat_max(8, |b| b.is_ascii_uppercase()) >= 2
                    && c.req_js_ws().is_some() && c.req_digits().is_some()
                    && !c.peek().is_some_and(is_ascii_word_byte)
                { return Some(c.p); }
            }
            let mut c = ByteCursor::new(value, pos);
            c.eat_digits();
            c.req_js_ws()?;
            if !c.peek().is_some_and(|b| b.is_ascii_uppercase()) { return None; }
            c.p += 1;
            if !consume_rep_chars(&mut c, 1, 14, true) { return None; }
            let ws = c.skip_js_ws();
            if match_series_qual(&mut c) { c.req_js_ws()?; } else if ws == 0 { return None; }
            c.req_digits()?;
            if c.peek() == Some(b'n') && !c.b.get(c.p + 1).copied().is_some_and(is_ascii_word_byte) { c.p += 1; }
            (!c.peek().is_some_and(is_ascii_word_byte)).then_some(c.p)
        }
        _ => None,
    }
}

#[inline]
fn splitter_hit_end(value: &str, bytes: &[u8], start: usize) -> Option<usize> {
    let end = match_reporter_splitter_at(value, start)?;
    let prev_ok = start == 0 || if bytes[start - 1] < 0x80 {
        !is_ascii_word_byte(bytes[start - 1]) && bytes[start - 1] != b'.'
    } else { !value[..start].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_') };
    let after = &value[end..];
    let trimmed = after.trim_start();
    let ws_len = after.len() - trimmed.len();
    let next_ok = trimmed.is_empty()
        || matches!(trimmed.as_bytes()[0], b',' | b';' | b'.' | b'(' | b'[' | b')' | b']' | b':')
        || after[..ws_len].contains('\n')
        || (ws_len > 0 && crate::text::matches_ascii_ci(first_word(trimmed), &["at", "and", "with"]));
    (prev_ok && next_ok && !crate::text::matches_ascii_ci(
        first_word(strip_year_vol(&value[start..end])),
        &["at", "and", "in", "para", "paras", "of", "to", "by", "online"])).then_some(end)
}

/// Single-pass 8-byte SWAR scanner producing both `cite.in-text` and `cite.reporter.splitter` hits.
fn scan_cores(value: &str, want_in_text: bool) -> (Vec<Hit>, Vec<Hit>) {
    let (bytes, len) = (value.as_bytes(), value.len());
    let (mut in_hits, mut sp_hits) = (Vec::new(), Vec::new());
    let mut canlii_iter = want_in_text.then(|| memchr::memmem::find_iter(bytes, b"CanLII"));
    let mut next_canlii = canlii_iter.as_mut().and_then(Iterator::next);
    let (mut pos, mut in_next, mut sp_next) = (0usize, 0usize, 0usize);
    while pos < len {
        let lim = next_canlii.unwrap_or(len).min(len);
        pos = next_cite_start(bytes, pos, lim);
        if pos >= len { break; }
        let b = bytes[pos];
        let step_dig = || if b.is_ascii_digit() { skip_digits(bytes, pos + 1) } else { pos + 1 };
        if want_in_text && pos >= in_next {
            if next_canlii == Some(pos) {
                next_canlii = canlii_iter.as_mut().and_then(Iterator::next);
                let ok_prev = pos == 0 || !is_ascii_word_byte(bytes[pos - 1]);
                let ws = skip_js_ws_step(value, bytes, pos + 6, false);
                let end = if ws > pos + 6 { skip_digits(bytes, ws) } else { ws };
                if ok_prev && end > ws && !bytes.get(end).is_some_and(|&c| is_ascii_word_byte(c)) {
                    in_hits.push(pos..end);
                    in_next = end;
                } else { in_next = pos + 1; }
            } else if matches!(b, b'[' | b'(' | b'0'..=b'9') {
                if let Some(end) = match_in_text_at(value, bytes, pos) {
                    in_hits.push(pos..end);
                    in_next = end;
                } else { in_next = step_dig(); }
            } else { in_next = pos + 1; }
        }
        if pos >= sp_next {
            if matches!(b, b'[' | b'(' | b'0'..=b'9') {
                if let Some(end) = splitter_hit_end(value, bytes, pos) {
                    sp_hits.push(pos..end);
                    sp_next = end;
                } else { sp_next = step_dig(); }
            } else { sp_next = pos + 1; }
        }
        pos = if want_in_text { in_next.min(sp_next) } else { sp_next };
        while next_canlii.is_some_and(|c| c < pos) { next_canlii = canlii_iter.as_mut().and_then(Iterator::next); }
    }
    (in_hits, sp_hits)
}

fn find_reporter_splitter_hits(value: &str) -> Vec<Hit> { scan_cores(value, false).1 }

/// AC-windowed regex scanner for `cite.us.law.common`.
pub(crate) fn find_us_law_matches(value: &str) -> Vec<(Hit, Hit, Hit, Hit)> {
    let bytes = value.as_bytes();
    let wins: Vec<Hit> = US_LAW_AC.find_iter(value).map(|m|
        crate::text::window_start(value, m.start(), 16)..crate::text::window_end(value, m.end(), 64)).collect();
    if wins.is_empty() { return Vec::new(); }
    let mut out = Vec::new();
    for w in super::merge_ranges(wins) {
        for c in US_LAW_RE.captures_iter(&value[w.clone()]) {
            let (Some(m), Some(t), Some(r), Some(s)) = (c.get(0), c.name("title"), c.name("reporter"), c.name("section")) else { continue };
            let (ms, me) = (w.start + m.start(), w.start + m.end());
            let rep_end = w.start + r.start() + r.as_str().trim_end().len();
            if (ms == 0 || !bytes[ms - 1].is_ascii_alphanumeric())
                && (me >= bytes.len() || !bytes[me].is_ascii_alphanumeric())
            {
                out.push((ms..me, w.start + t.start()..w.start + t.end(),
                    w.start + r.start()..rep_end, w.start + s.start()..w.start + s.end()));
            }
        }
    }
    out
}

fn core_ranges(value: &str) -> (Vec<Hit>, Vec<Hit>) {
    let (in_hits, reporters) = scan_cores(value, true);
    let mut found: Vec<_> = in_hits.into_iter()
        .filter(|span| !month_reporter(&value[span.clone()]) && !word_reporter(&value[span.clone()])).map(|span| {
            let mut end = span.end;
            if value.as_bytes()[end - 1].is_ascii_digit() && value.as_bytes().get(end) == Some(&b'-') {
                let mut c = ByteCursor::new(value, end + 1);
                let n = c.eat_max(6, |b| b.is_ascii_digit());
                let ok_len = if value.as_bytes().get(end + 1) == Some(&b'0') { (2..=5).contains(&n) } else { (3..=5).contains(&n) };
                if ok_len && !c.peek().is_some_and(is_ascii_word_byte) {
                    let digits = &value[end + 1..c.p];
                    if !(crate::text::is_year_bytes(digits.as_bytes()) && matches!(&digits.as_bytes()[..2], b"19" | b"20")) {
                        end = c.p;
                    }
                }
            }
            span.start..end
        }).collect();
    for matched in &reporters {
        if let Ok(idx) = found.binary_search_by_key(&matched.start, |hit| hit.start) {
            found[idx].end = found[idx].end.max(matched.end);
        }
    }
    (found, reporters)
}

/// Reject transcript line indices (`15:11`) and legal land descriptions (`35-51-27`).
fn numbered_on(after: &str) -> bool {
    if let Some(rest) = after.strip_prefix(':') { return leading_digits(rest) > 0; }
    after.strip_prefix('-').is_some_and(|rest| {
        let first = leading_digits(rest);
        first > 0 && rest[first..].strip_prefix('-').is_some_and(|rest| leading_digits(rest) > 0)
    })
}

/// Reject dates, thousands-separated numbers, dot leaders, EU OJ issues, Cap RE, and ISSN/ISBN/ISMN.
fn no_report(value: &str, hit: Hit) -> bool {
    let before = value[..hit.start].trim_end_matches([' ', '\t']);
    let after = &value[hit.end..];
    let hit_text = &value[hit.clone()];
    let dated = may_have_month_reporter(hit_text)
        && REPORTER_MONTH.captures_screened(hit_text).is_some_and(|captures| captures.name("month").is_some())
        && after.strip_prefix(", ").is_some_and(|rest| modern_year(&rest[..leading_digits(rest)]));
    // Guard against thousands separators without disturbing comma-page pinpoints or adjacent years.
    let trailing_thousands = after.strip_prefix(',').is_some_and(|rest| leading_digits(rest) == 3)
        && !hit_text.starts_with(['[', '(']) && !hit_text.contains('.')
        && !hit_text.split_whitespace().skip(1).take(3).any(written_reporter);
    let thousands = value[..hit.start].strip_suffix(',').is_some_and(|rest| {
            (1..=3).contains(&rest.bytes().rev().take_while(u8::is_ascii_digit).count())
        }) && leading_digits(&value[hit.start..]) == 3 || trailing_thousands;
    let leader = before.ends_with("...") || before.ends_with('\u{2026}');
    let mut parts = hit_text.split_whitespace();
    let eu_oj = matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(year), Some("L" | "C"), Some(issue), None)
            if modern_year(year) && !issue.is_empty() && issue.bytes().all(|b| b.is_ascii_digit())
    ) && after.trim_start().strip_prefix(',').and_then(|r| r.trim_start().strip_prefix('p'))
        .is_some_and(|r| r.strip_prefix('.').unwrap_or(r).trim_start().starts_with(|c: char| c.is_ascii_digit()));
    let cap_re = ["Cap.", "Cap", "CAP.", "CAP"].iter().any(|p| before.ends_with(p))
        && hit_text.split_whitespace().nth(1).is_some_and(|w| matches!(w, "R.E." | "R.E" | "RE"));
    let standard_id = hit_text.split_whitespace().any(|tok| {
        crate::text::matches_ascii_ci(tok.trim_matches(|c: char| !c.is_ascii_alphanumeric()), &["ISSN", "ISBN", "ISMN"])});
    dated || thousands || leader || eu_oj || cap_re || standard_id
}

/// Fast pre-check for `^[\[(]?\d{1,4}[\])]?,?\s+(?<month>{{month_name}})\s+\d`.
#[inline]
fn may_have_month_reporter(hit: &str) -> bool {
    let mut c = ByteCursor::new(hit, usize::from(matches!(hit.as_bytes().first(), Some(b'[' | b'('))));
    if !(1..=4).contains(&c.eat_max(5, |b| b.is_ascii_digit())) { return false; }
    if !c.eat(b']') { c.eat(b')'); }
    c.eat(b',');
    if c.req_js_ws().is_none() { return false; }
    c.peek().is_some_and(|ch| matches!(ch.to_ascii_lowercase(), b'j' | b'f' | b'm' | b'a' | b's' | b'o' | b'n' | b'd'))
}

/// Reject month names unless written exactly as a registered reporter.
fn month_reporter(hit: &str) -> bool {
    may_have_month_reporter(hit)
        && REPORTER_MONTH.captures_screened(hit).and_then(|captures| captures.name("month")).is_some_and(|month| {
            !written_reporter(month.as_str())
        })
}

/// Whether a reporter is registered written exactly so: an edition's abbreviation or a variation.
fn written_reporter(surface: &str) -> bool {
    crate::registry::registry().any_reporter_by_surface(surface, |reporter, _|
        reporter.editions().iter().any(|edition| edition.abbreviation() == surface) || reporter.variations().get(surface).is_some())
}

fn parse_word_reporter(hit: &str) -> Option<(&str, &str, &str)> {
    let c = WORD_REP_RE.captures(hit)?;
    Some((c.name("volume")?.as_str(), c.name("word")?.as_str(), c.name("page")?.as_str()))
}

/// Reject unregistered plain-word collisions (headings, stamps, phones) while keeping neutral courts.
fn word_reporter(hit: &str) -> bool {
    parse_word_reporter(hit).is_some_and(|(volume, word, page)| {
        let year = modern_year(volume);
        let registry = crate::registry::registry();
        // An unregistered court on a line of its own, of two letters, or numbering its decision
        // like a year ("2023 AT 3" from "2023 AT 3:00 PM", "2021 CBC 2021") is no court.
        let page_year = modern_year(page);
        let unnamed = registry.courts_by_surface(word).is_empty() && (hit.contains('\n') || word.len() <= 2 || page_year);
        !(year && word.chars().all(|character| character.is_ascii_uppercase()) && !unnamed) && !written_reporter(word)
    })
}

fn sort_dedup_anchors(anchors: &mut Vec<Anchor>) {
    anchors.sort_by_key(|a| (a.span.start, std::cmp::Reverse(a.span.end)));
    anchors.dedup_by(|a, b| a.span == b.span);
}

fn apply_case_prefix(
    value: &str,
    anchor: &mut Anchor,
    start: usize,
    year: Option<&str>,
    docket: Option<&str>,
    read_first: bool,
) -> bool {
    if read_first && anchor.reading.is_none() { anchor.read(value); }
    if let Some(reading) = anchor.reading.as_deref_mut() {
        if let Some(y) = year.filter(|_| reading.fields.year.is_none()) {
            reading.fields.year = Some(if y.starts_with(['l', 'I']) { format!("1{}", &y[1..]) } else { y.to_owned() });
        }
        if let Some(d) = docket.filter(|_| reading.fields.docket.is_none()) { reading.fields.docket = Some(d.trim().to_owned()); }
        anchor.family = Some(reading.family());
    }
    anchor.span.start = start;
    true
}

/// Extend a case core backward over Law Reports `[(YYYY)] LR`, Indian `[(YYYY)] Supp.`,
/// bracket/angle years, US `WL`/`LEXIS` dockets, or Manupatra headers before `MANU/`.
fn extend_case_prefix(value: &str, anchor: &mut Anchor, floor: usize) -> bool {
    let lr_prefix = crate::text::grammar_re!("anchor.lr-prefix");
    let supp_prefix = crate::text::grammar_re!("anchor.supp-prefix");
    let year_bracket_prefix = crate::text::grammar_re!("anchor.year-bracket-prefix");
    let db_docket_prefix = crate::text::grammar_re!("anchor.db-docket-prefix");
    let manu_prefix = crate::text::grammar_re!("anchor.manu-prefix");
    let core = &value[anchor.span.clone()];
    let before_start = crate::text::line_window_start(value, anchor.span.start, 48).max(floor);
    let prefix = &value[before_start..anchor.span.start];
    if core.starts_with("MANU/") {
        return manu_prefix.captures(prefix).and_then(|c| c.name("tok"))
            .is_some_and(|tok| apply_case_prefix(value, anchor, before_start + tok.start(), None, None, true));
    }
    if !core.starts_with(|c: char| c.is_ascii_digit()) { return false; }
    if core.as_bytes().get(3) == Some(&b'1') && core.as_bytes()[0] == b'9'
        && core.as_bytes()[1..3].iter().all(u8::is_ascii_digit)
        && core.as_bytes().get(4).is_some_and(|b| matches!(b, b' ' | b'\t')) && prefix.ends_with("[1 ")
    {
        anchor.read(value);
        if let Some(reading) = anchor.reading.as_deref_mut() {
            reading.fields.year = Some(format!("19{}", &core[1..3]));
            reading.fields.volume = None;
            anchor.family = Some(reading.family());
        }
        anchor.span.start -= 3;
        return true;
    }
    let no_year = anchor.reading.as_ref().is_none_or(|r| r.fields.year.is_none());
    let mut try_tok = |re: &regex::Regex, yr: &[&str], docket: Option<&str>, read_first: bool| -> bool {
        let Some(caps) = re.captures(prefix) else { return false };
        let Some(tok) = caps.name("tok") else { return false };
        let year = yr.iter().find_map(|k| caps.name(k)).map(|m| m.as_str());
        let d = docket.and_then(|k| caps.name(k)).map(|m| m.as_str());
        apply_case_prefix(value, anchor, before_start + tok.start(), year, d, read_first)
    };
    if (core.contains(" WL ") || core.contains(" LEXIS ") || core.contains("\tWL ") || core.contains(" WL\t"))
        && try_tok(db_docket_prefix, &[], Some("docket"), true)
    { return true; }
    let pb = prefix.as_bytes();
    if pb[pb.len().saturating_sub(12)..].contains(&b'R') {
        if let Some(m) = lr_prefix.find(prefix) {
            let yr = m.as_str().strip_prefix(['(', '[']).and_then(|s| s.get(..4)).filter(|s| s.bytes().all(|b| b.is_ascii_digit()));
            return apply_case_prefix(value, anchor, before_start + m.start(), yr, None, true);
        }
    }
    let has_supp = pb[pb.len().saturating_sub(16)..].windows(4).any(|w| w == b"Supp");
    let ends_bracket = prefix.trim_end_matches([' ', '\t']).as_bytes().last().is_some_and(|&b| matches!(b, b']' | b'>'));
    (has_supp && try_tok(supp_prefix, &["y"], None, false))
        || (no_year && ends_bracket && try_tok(year_bracket_prefix, &["y1", "y2"], None, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reporter_splitter_scanner_and_surfaces() {
        let cases: &[(&str, &[&str])] = &[
            ("See [2016] 1 S.C.R. 631, [2020–21] 2 All ER 12.", &["[2016] 1 S.C.R. 631", "[2020–21] 2 All ER 12"]),
            ("(1994), 117 D.L.R. (4th) 577; 1986 8 EHRR 116.", &["(1994), 117 D.L.R. (4th) 577", "1986 8 EHRR 116"]),
            ("Smith v Jones 410 U.S. 113, 125 at 130.", &["410 U.S. 113"]),
            ("No. 12345 Abc 6; A12 B.C. 5; 12 at 5; 12 para 6.", &[]),
            ("12 Cr. App. R. (S.) 45; 15 W.W.R. (N.S.) 10; 12 King’s Bench 34.", &["12 Cr. App. R. (S.) 45", "15 W.W.R. (N.S.) 10", "12 King’s Bench 34"]),
            ("2020 ONE two three four 99; 2020 ONE two three four five 99; 12 U.S. 123456.", &["2020 ONE two three four 99", "2020 ONE two three four five 99"]),
            ("19 FMSHRC at 1017; [2003] CIRB No. 230; (1999) F.C.J. No. 508; [1938] 2 K.B. atp. 192.", &["19 FMSHRC at 1017", "[2003] CIRB No. 230", "(1999) F.C.J. No. 508", "[1938] 2 K.B. atp. 192"]),
        ];
        for &(s, want) in cases {
            let got: Vec<&str> = find_reporter_splitter_hits(s).into_iter().map(|h| &s[h]).collect();
            assert_eq!(got, want, "mismatch on {s:?}");
        }
        assert_eq!(splitter_reporter_surfaces("19 FMSHRC at 1017").1, "FMSHRC");
        assert_eq!(splitter_reporter_surfaces("[2003] CIRB No. 230").1, "CIRB");
        assert_eq!(splitter_reporter_surfaces("(1999) F.C.J. No. 508").0, "F.C.J. No.");
        assert_eq!(splitter_reporter_surfaces("[1938] 2 K.B. atp. 192").1, "K.B.");
    }

    #[test]
    fn word_reporter_parser_cases() {
        let cases: &[(&str, Option<(&str, &str, &str)>)] = &[
            ("34 Conclusion 35", Some(("34", "Conclusion", "35"))),
            ("59 ARTICLE 9", Some(("59", "ARTICLE", "9"))),
            ("2921 Facsimile 403", Some(("2921", "Facsimile", "403"))),
            ("420 OpCo. 35", Some(("420", "OpCo.", "35"))),
            ("420 OpCo 35", None),
            ("2020 CanLii 123", None),
            ("2015 ABCA 31", Some(("2015", "ABCA", "31"))),
            ("2015 AB. 31", Some(("2015", "AB.", "31"))),
            ("410 U.S. 113", None),
            ("12 F.3d 45", None),
            ("2025\nEDMONTON\n12", Some(("2025", "EDMONTON", "12"))),
            ("12 A 34", None),
            ("12 Ab 34 extra", Some(("12", "Ab", "34"))),
            ("12 Ab. 34", Some(("12", "Ab.", "34"))),
            ("12 AB 34", Some(("12", "AB", "34"))),
            ("12\u{00a0}Word\u{00a0}99", Some(("12", "Word", "99"))),
            ("12 AbCdef. 4", Some(("12", "AbCdef.", "4"))),
            ("12 AbCd 4", None),
            ("not a cite", None),
            ("123 Word", None),
            ("12 Word 34a", Some(("12", "Word", "34")))];
        for &(s, want) in cases { assert_eq!(parse_word_reporter(s), want, "word_reporter mismatch on {s:?}"); }
    }

    #[test]
    fn splitter_swar_mask_matches_all_bytes() {
        for b in 0u8..=255u8 {
            let mask = swar_cite_mask(u64::from_le_bytes([b; 8]));
            assert_eq!(mask != 0, matches!(b, b'[' | b'(' | b'0'..=b'9'), "SWAR mismatch for byte 0x{b:02x}");
        }
    }
}
