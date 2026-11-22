//! Post-discovery passes: commented works, titled/OCR legislation cleanup, anchor titles, link/statute joining, and filtering.

use super::{
    case_style_start, span, statute_style_start, styled_floor, trim_style_end, work_style_start,
    AUTHORITY_LIST, AUTHORITY_LIST_END, CASE_VERSUS, COMMENTED_SUBJECT, INSTRUMENT_WORD,
    LINK_LEAD, PARTICLE, REPRINT, REPRINT_LOCATION,
};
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
