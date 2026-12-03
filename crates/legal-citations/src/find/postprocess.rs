//! Post-discovery passes: commented works, titled/OCR legislation cleanup, anchor titles, link/statute joining, and filtering.

use super::{
    apply_tail, blank_citation, case_style_start, ditto_reporter_id, span, statute_style_start,
    styled_floor, trim_style_end, work_style_start, CitationRanges, AUTHORITY_LIST,
    AUTHORITY_LIST_END, CASE_VERSUS, COMMENTED_SUBJECT, INSTRUMENT_WORD, LINK_LEAD, PARTICLE,
    REPRINT, REPRINT_LOCATION,
};
use crate::metadata::{self, TailRules};
use crate::model::{Authority, Citation, Form, PinpointKind, Span};
use crate::text::javascript_whitespace;

/// A case note or comment on the work cited right before it (`"...", Case
/// Comment on ...`). Returns the subject's position so its commentary won't
/// be dropped.
pub(super) fn commented_work(
    text: &str,
    citation: &mut Citation,
    previous: &[Citation],
    floors: &[usize],
) -> Option<usize> {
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
        ranked.sort_by_key(|left| std::cmp::Reverse((left.1, left.2)));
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
    let mut anchors: Vec<usize> = notes.iter().filter_map(|other| other.anchor).collect();
    anchors.sort_unstable();
    let mut cit_order: Vec<(usize, usize)> = citations
        .iter()
        .enumerate()
        .map(|(i, citation)| (citation.full_span.start, i))
        .collect();
    cit_order.sort_unstable();
    for note in notes {
        let Some(anchor) = note.anchor.filter(|&anchor| anchor <= text.len() && text.is_char_boundary(anchor)
            && (anchor <= note.start || note.end <= anchor)) else { continue };
        // The text the note hangs from: its paragraph's, back to the marker of the note before it at the furthest.
        let bound = anchors
            .partition_point(|&other| other < anchor)
            .checked_sub(1)
            .map_or(0, |idx| anchors[idx])
            .max(paragraph_start(text, anchor));
        let pos = cit_order.partition_point(|&(start, _)| start < note.start);
        let Some(&(_, cit_idx)) = cit_order.get(pos).filter(|&&(start, _)| start < note.end) else { continue };
        let citation = &mut citations[cit_idx];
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
        let floor = crate::text::window_start(text, end, 600).max(bound).min(end);
        let start = statute_style_start(text, end, floor);
        let sentence = &text[styled_floor(text, floor, end)..end];
        let instruments = sentence.split(|character: char| !character.is_alphanumeric())
            .filter(|word| INSTRUMENT_WORD.is_match(word))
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
    let floor = styled_floor(text, crate::text::window_start(text, end, 300).max(bound).min(end), end);
    let start = case_style_start(text, end, floor);
    if start >= end { return None; }
    // The text runs on past a party's name to the marker ("R v Toth in 52,³", "R v Le, the Supreme
    // Court held …⁴"): a word in lower case that no party name takes ends it, and no name is read.
    let parties = CASE_VERSUS.find_all(&text[start..end]).last().map_or(start, |versus| start + versus.end());
    if text[parties..end].split(|character: char| character.is_whitespace() || character == ',').any(|word|
        word.starts_with(char::is_lowercase) && !PARTICLE.is_match(word)) { return None; }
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
    let floor = styled_floor(text, crate::text::window_start(text, anchor, 400).max(bound).min(anchor), anchor);
    let mut versus = CASE_VERSUS.find_all(&text[floor..anchor]);
    let (Some(only), None) = (versus.next(), versus.next()) else { return None };
    // The second party runs over capitalized words and the particles a name takes, to the first
    // word that is neither or the punctuation that closes the name.
    let mut end = floor + only.end();
    for word in text[end..anchor].split_inclusive(char::is_whitespace) {
        let bare = word.trim_end();
        let name = bare.trim_end_matches([',', '.', ';', ':', ')', '\u{201d}']);
        if name.is_empty() || !(name.starts_with(|character: char| character.is_uppercase() || character.is_ascii_digit())
            || PARTICLE.is_match(name)) { break; }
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
    const BOUNDED_ENTRY_GAP: usize = 1200;
    let mut listed = Vec::new();
    for heading in AUTHORITY_LIST.find_all(text).flatten() {
        let heading_text = text.get(heading.start()..heading.end()).unwrap_or("");
        if heading_text.len() < 120 && (heading_text.contains("...") || heading_text.contains('\u{2026}')) {
            continue;
        }
        if notes.iter().any(|note| note.start <= heading.start() && heading.start() < note.end) { continue; }
        let note_start = notes.iter().map(|note| note.start).filter(|&start| start >= heading.end()).min();
        let end_heading = AUTHORITY_LIST_END.find_all(&text[heading.end()..]).flatten().next();
        let limit = end_heading
            .map_or(text.len(), |found| heading.end() + found.start())
            .min(note_start.unwrap_or(text.len()));
        let max_gap = if end_heading.is_some() { BOUNDED_ENTRY_GAP } else { ENTRY_GAP };
        let mut inside = citations.iter().filter(|citation| heading.start() <= citation.full_span.start
            && citation.full_span.start < limit).collect::<Vec<_>>();
        inside.sort_by_key(|citation| citation.full_span.start);
        let mut cursor = heading.start();
        for citation in inside {
            if citation.full_span.start > cursor + max_gap { break; }
            listed.push(citation.index);
            cursor = cursor.max(citation.full_span.end);
        }
    }
    listed
}

/// A link written after a citation and its pinpoint and introduced as where the
/// work is read ("…, s 4, online (pdf): [perma.cc/…]", "… at 12, online:
/// <https://…>") belongs to that citation, not to a source of its own.
pub(super) fn join_links(text: &str, citations: Vec<Citation>) -> Vec<Citation> {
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
pub(super) fn join_legislation(text: &str, citations: Vec<Citation>) -> Vec<Citation> {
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
        // Drop TOC dot-leader artifacts, broken cross-paragraph ("\n\n") core spans, and vehicle-model collisions ("2016 RAM 1500").
        if citation.span.text.contains("....")
            || citation.full_span.text.contains("....")
            || (citation.span.text.contains("\n\n")
                && !citation.reasons.iter().any(|r| r == "court_file_grammar"))
            || citation.span.text.contains(" RAM 1500")
            || citation.span.text.contains(" RAM 2500")
            || citation.span.text.contains(" RAM 3500")
        {
            continue;
        }
        if citation.reasons.iter().any(|r| r == "court_rules_grammar") {
            let t = citation.span.text.as_str();
            if t.contains("\n\n")
                || ["Making Rule", "Taking Rule", "Giving Rule", "Using Rule"]
                    .iter()
                    .any(|p| t.starts_with(p))
            {
                continue;
            }
        }
        // Exchequer Reports ("Ex.") only ever had 11 volumes (1847-1856); higher volumes are
        // court-record exhibit references ("298 Ex. 803", "137 Ex. 411").
        if citation.form == Form::Full
            && citation
                .fields
                .reporter
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case("Ex") || r.eq_ignore_ascii_case("Ex."))
            && citation
                .fields
                .volume
                .as_deref()
                .and_then(|v| v.parse::<u32>().ok())
                .is_some_and(|v| v > 11)
        {
            continue;
        }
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

/// Drop identical bare URLs that repeat across running page headers or footers
/// (e.g. `47 ● http://tlp.law.pitt.edu`, or repeated short footer prefixes `>= 3` times),
/// while preserving substantive authored/titled webpage citations.
pub(super) fn drop_repeated_bare_urls(citations: &mut Vec<Citation>) {
    let mut bare_counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut footer_counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let is_url_cand = |c: &Citation| {
        let lower_full = c.full_span.text.to_ascii_lowercase();
        c.form == Form::Full
            && c.authority == Authority::Webpage
            && !c.full_span.text.contains('<')
            && !c.full_span.text.contains('"')
            && !c.full_span.text.contains('“')
            && !c.full_span.text.contains(" v. ")
            && !lower_full.contains("online:")
            && !lower_full.contains("retrieved from")
    };
    let is_pure_bare = |c: &Citation| {
        is_url_cand(c)
            && c.style.is_none()
            && c.full_span
                .text
                .trim_end_matches(|ch: char| ".,;:) ".contains(ch))
                .ends_with(c.span.text.trim_end_matches(|ch: char| ".,;:) ".contains(ch)))
    };
    let is_noise_homepage = |c: &Citation, raw: &str| {
        let lower = raw.to_ascii_lowercase();
        let has_scheme = lower.starts_with("http://") || lower.starts_with("https://");
        let host = lower
            .strip_prefix("https://")
            .or_else(|| lower.strip_prefix("http://"))
            .unwrap_or(&lower)
            .trim_end_matches('/');
        let bare_host = host.strip_prefix("www.").unwrap_or(host);
        let is_homepage = !host.contains('/') && !host.contains('?') && !host.contains('#') && host.contains('.');
        let is_social = matches!(
            bare_host,
            "facebook.com" | "twitter.com" | "x.com" | "instagram.com" | "linkedin.com" | "youtube.com"
        );
        let unstyled_or_bare_lead = c.style.is_none() || !c.full_span.text.contains(',');
        is_homepage && unstyled_or_bare_lead && (has_scheme || is_social)
    };
    for c in citations.iter() {
        let key = c.span.text.trim_end_matches(|ch: char| ".,;:) ".contains(ch)).to_ascii_lowercase();
        if is_pure_bare(c) {
            *bare_counts.entry(key.clone()).or_default() += 1;
        }
        if is_url_cand(c) && c.style.is_none() {
            *footer_counts.entry(key).or_default() += 1;
        }
    }
    citations.retain(|c| {
        let raw = c.span.text.trim_end_matches(|ch: char| ".,;:) ".contains(ch));
        if is_url_cand(c) && is_noise_homepage(c, raw) {
            return false;
        }
        let key = raw.to_ascii_lowercase();
        if is_pure_bare(c) && bare_counts.get(&key).copied().unwrap_or(0) >= 2 {
            return false;
        }
        if is_url_cand(c) && c.style.is_none() && footer_counts.get(&key).copied().unwrap_or(0) >= 3 {
            return false;
        }
        true
    });
}

/// Drop unstyled judgment self-citations (neutral, database, or docket numbers) that open in the
/// document header (`span.start < 350`) and repeat unstyled `>= 3` times as running page headers.
pub(super) fn drop_running_header_self_citations(citations: &mut Vec<Citation>) {
    let mut header_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut unstyled_counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let is_unstyled_header_cand = |c: &Citation| {
        c.form == Form::Full
            && c.authority == Authority::Case
            && c.style.is_none()
            && matches!(
                c.format,
                Some(
                    crate::model::Format::Neutral
                        | crate::model::Format::Database
                        | crate::model::Format::Docket
                )
            )
    };
    for c in citations.iter().filter(|c| is_unstyled_header_cand(c)) {
        let key = c.span.text.to_ascii_lowercase();
        if c.span.start < 350 {
            header_keys.insert(key.clone());
        }
        *unstyled_counts.entry(key).or_default() += 1;
    }
    if header_keys.is_empty() {
        return;
    }
    citations.retain(|c| {
        if !is_unstyled_header_cand(c) {
            return true;
        }
        let key = c.span.text.to_ascii_lowercase();
        !(header_keys.contains(&key) && unstyled_counts.get(&key).copied().unwrap_or(0) >= 3)
    });
}

/// Discover `<vol> id. <page>` reporter ditto citations (`Vrooman v. Turner, 69 id. 280`), inheriting
/// the reporter from the preceding reported case citation and classifying repeat mentions as short forms.
pub(super) fn expand_ditto_reporter_id(text: &str, mut citations: Vec<Citation>) -> Vec<Citation> {
    if !text.contains("id.") && !text.contains("Id.") {
        return citations;
    }
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let mut extra = Vec::new();
    let mut taken = CitationRanges::new(citations.iter().map(|c| c.span.start..c.span.end));
    let leading_party = |s: &str| -> Option<String> {
        let lower = s.to_ascii_lowercase();
        let idx = lower.find(" v. ")?;
        let tok: String = lower[..idx]
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        (tok.len() >= 3).then_some(tok)
    };
    while let Some(rel) = [text[pos..].find("id."), text[pos..].find("Id.")]
        .into_iter()
        .flatten()
        .min()
    {
        let id_start = pos + rel;
        let id_end = id_start + 3;
        pos = id_end;
        if !ditto_reporter_id(text, id_start, id_end) {
            continue;
        }
        let ws_before = text[..id_start].trim_end_matches([' ', '\t']);
        let vol_start = ws_before.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let after = &text[id_end..];
        let page_rel_start = after.len() - after.trim_start_matches([' ', '\t']).len();
        let page_start = id_end + page_rel_start;
        let page_end = page_start + (text[page_start..].len() - text[page_start..].trim_start_matches(|c: char| c.is_ascii_digit()).len());
        let span_range = vol_start..page_end;
        if taken.overlaps(&span_range) {
            continue;
        }
        let Some(prev_case) = citations
            .iter()
            .chain(extra.iter())
            .filter(|c| {
                c.form == Form::Full
                    && c.authority == Authority::Case
                    && c.format == Some(crate::model::Format::Reporter)
                    && c.fields.reporter.is_some()
                    && c.full_span.end <= vol_start
            })
            .max_by_key(|c| c.span.start)
        else {
            continue;
        };
        let prev_end = taken.previous_end(vol_start);
        let next_start = taken.next_start(page_end, text.len());
        let styled_start = case_style_start(text, vol_start, prev_end);
        let has_style = styled_start < vol_start
            && text[styled_start..vol_start].chars().any(char::is_alphabetic);
        let style_range = has_style.then_some(styled_start..trim_style_end(text, styled_start, vol_start));
        let st_text = style_range
            .as_ref()
            .map(|sr| text[sr.clone()].trim_matches(|c: char| javascript_whitespace(c) || ",;:.".contains(c)))
            .filter(|s| !s.is_empty());
        let party_key = st_text.and_then(leading_party);
        let line_end = text[page_end..].find('\n').map_or(bytes.len(), |n| page_end + n);
        let limit = next_start.min(line_end);
        let mut tail = metadata::tail(text, page_end, limit, TailRules::default());
        let vol = text[vol_start..ws_before.len()].to_owned();
        let mut page = text[page_start..page_end].to_owned();
        let rep_canon = prev_case
            .fields
            .reporter_canonical
            .as_deref()
            .or(prev_case.fields.reporter.as_deref())
            .map(str::to_ascii_lowercase);
        let earlier_match = citations.iter().chain(extra.iter()).find(|c| {
            c.form == Form::Full
                && c.authority == Authority::Case
                && c.span.start < vol_start
                && c.fields.volume.as_deref() == Some(vol.as_str())
                && c.fields
                    .reporter_canonical
                    .as_deref()
                    .or(c.fields.reporter.as_deref())
                    .map(str::to_ascii_lowercase)
                    == rep_canon
                && (c.fields.page.as_deref() == Some(page.as_str())
                    || party_key.as_ref().is_some_and(|pk| {
                        c.style
                            .as_ref()
                            .map(|sp| sp.text.as_str())
                            .or(c.short_name.as_deref())
                            .and_then(leading_party)
                            .as_ref()
                            == Some(pk)
                    }))
        });
        let form = if let Some(earlier) = earlier_match {
            if let (Ok(pin), Some(Ok(head_page))) = (
                page.parse::<u64>(),
                earlier.fields.page.as_deref().map(str::parse::<u64>),
            ) {
                if pin < head_page {
                    if let Some(ep) = &earlier.fields.page {
                        page = ep.clone();
                    }
                }
            }
            Form::Short
        } else {
            Form::Full
        };
        let mut citation = blank_citation(text, form, Authority::Case, span_range.clone(), "ditto_reporter_id");
        citation.format = Some(crate::model::Format::Reporter);
        citation.jurisdiction = prev_case.jurisdiction.clone();
        citation.fields.volume = Some(vol);
        citation.fields.page = Some(page);
        citation.fields.reporter = prev_case.fields.reporter.clone();
        citation.fields.reporter_canonical = prev_case.fields.reporter_canonical.clone();
        citation.fields.reporter_id = prev_case.fields.reporter_id.clone();
        citation.fields.exact_editions = prev_case.fields.exact_editions.clone();
        citation.fields.variation_editions = prev_case.fields.variation_editions.clone();
        citation.fields.source_edition = prev_case.fields.source_edition.clone();
        if let Some(sr) = style_range {
            if let Some(st) = st_text {
                citation.parties = metadata::parties(st);
                citation.short_name = Some(if form == Form::Short {
                    citation
                        .parties
                        .as_ref()
                        .and_then(|p| p.plaintiff.clone())
                        .unwrap_or_else(|| st.to_owned())
                } else {
                    st.to_owned()
                });
            }
            citation.style = Some(span(text, sr.clone()));
            citation.full_span = span(text, sr.start..tail.end);
        } else {
            citation.full_span = span(text, vol_start..tail.end);
        }
        apply_tail(&mut citation, &mut tail);
        taken.push(span_range);
        extra.push(citation);
    }
    citations.extend(extra);
    citations
}

/// Demote unstyled repeat reporter/neutral citations carrying a pinpoint (`347 U.S. 186, 189`,
/// `(1968) 118 CLR 271 at 279`, `[2016] NZSC 102 at [59]`) to `Form::Short` when an earlier
/// non-authority-list `Form::Full` case citation shares the same core identity.
pub(crate) fn demote_repeat_reporter_short_forms(
    citations: &mut [Citation],
    authority_list: &std::collections::HashSet<usize>,
) {
    let mut seen: std::collections::HashSet<(String, String, String)> = std::collections::HashSet::new();
    for c in citations.iter_mut() {
        if c.form != Form::Full
            || c.authority != Authority::Case
            || authority_list.contains(&c.index)
        {
            continue;
        }
        let key = match c.format {
            Some(crate::model::Format::Reporter) => {
                let (Some(vol), Some(rep), Some(page)) = (
                    c.fields.volume.as_deref(),
                    c.fields.reporter_canonical.as_deref().or(c.fields.reporter.as_deref()),
                    c.fields.page.as_deref(),
                ) else {
                    continue;
                };
                (vol.to_owned(), rep.to_ascii_lowercase(), page.to_owned())
            }
            Some(crate::model::Format::Neutral) => {
                let (Some(year), Some(court), Some(num)) = (
                    c.fields.year.as_deref(),
                    c.court
                        .as_ref()
                        .map(|court| court.id.as_str())
                        .or(c.fields.reporter.as_deref()),
                    c.fields.number.as_deref().or(c.fields.page.as_deref()),
                ) else {
                    continue;
                };
                (year.to_owned(), court.to_ascii_lowercase(), num.to_owned())
            }
            _ => continue,
        };
        let explicit_at = c
            .fields
            .pin_cite
            .as_ref()
            .is_some_and(|pin| pin.text.trim_start().to_ascii_lowercase().starts_with("at "));
        if c.style.is_none() && !c.pinpoints.is_empty() && !explicit_at && seen.contains(&key) {
            c.form = Form::Short;
        } else {
            seen.insert(key);
        }
    }
}

/// Strip leading/trailing whitespace from `span` and `full_span` so downstream
/// consumers never receive dirty boundary offsets (e.g. `"18 U.S.C. § 924(c) "`).
pub(super) fn trim_outer_whitespace(text: &str, citations: &mut [Citation]) {
    fn trim_span(text: &str, s: &mut Span) {
        let trimmed = s.text.trim();
        if trimmed.is_empty() || trimmed.len() == s.text.len() {
            return;
        }
        let lead = s.text.len() - s.text.trim_start().len();
        let trail = s.text.len() - s.text.trim_end().len();
        let start = s.start + lead;
        let end = s.end.saturating_sub(trail);
        if start < end && end <= text.len() && text.is_char_boundary(start) && text.is_char_boundary(end) {
            *s = span(text, start..end);
        }
    }
    for c in citations.iter_mut() {
        trim_span(text, &mut c.span);
        trim_span(text, &mut c.full_span);
    }
}
