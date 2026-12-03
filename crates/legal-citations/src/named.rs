//! Citations that name a registry row: a reporter, a journal, a court's neutral citation (laws are read by the
//! legislation grammars and the US extractors, [`crate::us`]). Each row
//! carries the shapes its citations take, written in reporters-db's template language: its own `regexes`, or its
//! kind's (`build_registry.rs`), over reporters-db's variables and the authored ones beside them
//! (`registry/regexes.json`). A row an upstream sync adds is read with no change here.
//!
//! One scan finds every name the selected rows give in the text. Each shape is read around a name in two parts:
//! what precedes the name (its head, anchored where the name starts) and what follows it (its tail, anchored where it
//! ends). A shape that writes no `$reporter` has no slot for a name, and is read whole where the text holds the
//! literals every match of it contains.
use aho_corasick::{AhoCorasick, MatchKind};
use fancy_regex::Regex;
use legal_grammar::table::{Blob, Rows, Strings, Words};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

/// Where the row's names go in an expanded shape: reporters-db's `$reporter`, whose `$edition` is left for them.
const SLOT: &str = "(?P<reporter>$edition)";
/// How far before a name its head is looked for.
const HEAD_WINDOW: usize = 160;

/// The registry table a named row comes from.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Table {
    Reporters,
    Journals,
    /// A court a neutral citation names.
    Courts,
}

/// A registry row as a citation names it: one edition of a reporter, a journal, a court's neutral citation.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub table: Table,
    /// The edition's or series' own name (`F.3d`, `RSC`, `U.S.C.`).
    pub edition: &'static str,
    /// `authored`, `mcgill` or `reporters-db`.
    pub source: &'static str,
    pub jurisdiction: &'static str,
    index: usize,
}

struct Data {
    strings: Strings,
    conventions: Conventions,
    shapes: Rows,
    rows: Rows,
    str_pool: Words,
    shape_idx_pool: Words,
}

/// What a writer adds around a volume, expanded: the year before it (`commonwealth_year_before`) and the issue after
/// it (`commonwealth_issue`), and the volume they are read around (reporters-db's `volume`).
struct Conventions {
    year_before: &'static str,
    issue: &'static str,
    volume: &'static str,
}

static DATA: LazyLock<Data> = LazyLock::new(|| {
    let blob = Blob::new(legal_grammar::data("named.bin"));
    let strings = blob.strings(0);
    let conv = blob.words(2);
    Data {
        strings,
        conventions: Conventions {
            year_before: strings.get(conv.get(0)),
            issue: strings.get(conv.get(1)),
            volume: strings.get(conv.get(2)),
        },
        shapes: blob.rows(3, 4),
        rows: blob.rows(4, 8),
        str_pool: blob.words(5),
        shape_idx_pool: blob.words(6),
    }
});

impl Data {
    fn row(&self, at: usize) -> Row {
        let table = match self.rows.get(at, 0) {
            0 => Table::Reporters,
            1 => Table::Journals,
            2 => Table::Courts,
            other => panic!("unknown named table {other}"),
        };
        Row {
            table,
            edition: self.strings.get(self.rows.get(at, 1)),
            source: self.strings.get(self.rows.get(at, 2)),
            jurisdiction: self.strings.get(self.rows.get(at, 3)),
            index: at,
        }
    }

    fn row_variations(&self, at: usize) -> impl Iterator<Item = &'static str> + '_ {
        self.str_pool
            .run(self.rows.get(at, 4), self.rows.get(at, 5))
            .map(|id| self.strings.get(id))
    }

    fn row_shapes(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        self.shape_idx_pool
            .run(self.rows.get(at, 6), self.rows.get(at, 7))
            .map(|id| id as usize)
    }

    fn shape(&self, at: usize) -> &'static str {
        self.strings.get(self.shapes.get(at, 0))
    }

    fn whole_literals(&self, at: usize) -> Option<Vec<&'static str>> {
        (self.shapes.get(at, 1) != 0).then(|| {
            self.str_pool
                .run(self.shapes.get(at, 2), self.shapes.get(at, 3))
                .map(|id| self.strings.get(id))
                .collect()
        })
    }
}

/// Which rows a reading loads. Rows left out are never scanned for. Every reading reads whitespace anywhere inside a
/// name ("S C R", "S.C.R .", "Wis. L.\nRev.") and any run of whitespace where a shape writes one space; never requires
/// punctuation inside a name (a name matches where its letters and digits do, as the registry folds it: "C.R.N.S." for
/// CR (NS)); reads a name of more than three letters and digits in either case after its first ("FCJ no", "EWCA CIV");
/// and reads the year a writer puts before any volume ("[1987] 36 CCC (3d) 417", "(1989), 49 NBR 144") and the issue
/// after it ("43:2 McGill LJ 287").
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Selection {
    /// The jurisdictions whose rows are read: a row whose jurisdiction is one of these, or within one (`ca-on` within
    /// `ca`). Every row when `None`.
    pub jurisdictions: Option<Vec<String>>,
    /// Rows written for this engine (`authored`, `mcgill`).
    pub authored: bool,
    /// Rows from reporters-db.
    pub upstream: bool,
    /// The short form's "at" before its page ("123 F.3d at 456").
    pub short: bool,
    /// A Roman page ("1 S.C.R. ix", "5 P. xi"). An Arabic page and a slip opinion's blank ("556 U.S. ____") are always read.
    pub roman_pages: bool,
}

impl Default for Selection {
    fn default() -> Self {
        Self { jurisdictions: None, authored: true, upstream: true, short: true, roman_pages: false }
    }
}

impl Selection {
    fn selects(&self, row: &Row) -> bool {
        let source = if row.source == "reporters-db" { self.upstream } else { self.authored };
        source && self.jurisdictions.as_ref().is_none_or(|jurisdictions| jurisdictions.iter().any(|jurisdiction|
            row.jurisdiction == *jurisdiction || row.jurisdiction.strip_prefix(jurisdiction.as_str()).is_some_and(|rest| rest.starts_with('-'))))
    }
}

/// A citation one shape of one or more rows reads.
#[derive(Clone, Debug)]
pub struct Named {
    /// The citation core.
    pub span: Range<usize>,
    /// The name inside it.
    pub name: Range<usize>,
    /// The rows it names by a name of theirs, then those it names by a variation.
    pub rows: Vec<Row>,
    pub variations: Vec<Row>,
    /// Each named group the shape reads, where it reads it, `reporter` being the name as written.
    pub groups: Vec<(String, Range<usize>)>,
    /// Where the short form's "at" starts, from the core's start.
    pub short_at: Option<usize>,
}

impl Named {
    /// What the shape reads as the group `name` in `text`.
    pub fn group<'t>(&self, text: &'t str, name: &str) -> Option<&'t str> {
        self.groups.iter().find(|(key, _)| key == name).map(|(_, range)| &text[range.clone()])
    }
}

/// One shape compiled for a reading: around a name (what precedes it, read as
/// `(?:^|[^A-Za-z0-9]|(?=[\[(]))(?P<__head>H)$` over the window before it, and what follows), or whole.
enum Shape {
    Slot { head: Option<Regex>, tail: Regex, short: Option<Regex> },
    Whole { source: String, pattern: OnceLock<Regex>, literals: Option<AhoCorasick> },
}

/// A selection's rows, ready to scan for.
struct Index {
    /// Every name and variation, compacted ([`compact`]), and the automaton finding them.
    names: Vec<String>,
    automaton: Option<AhoCorasick>,
    /// For each name, the punctuation its surfaces end with past what [`name_end`] reads ("," of "Chase,").
    endings: Vec<Vec<String>>,
    /// For each name, the marks other than a period its surfaces hold within them ("," of "Holt, Eq", "&" of "Nfld &
    /// PEIR"): no name is read across another's comma, nor across another mark in another case ("Act, SC" and "Act
    /// (S.C." are no ACTSC).
    marks: Vec<String>,
    /// For each name, the rows it names by the shapes they use, in the order the rows give them: each shape with the
    /// rows naming it by a name of theirs, then by a variation.
    by_shape: Vec<Vec<ShapeRows>>,
    /// The shapes the selected rows use, by position in [`shapes`].
    shapes: HashMap<usize, OnceLock<Shape>>,
    /// For each whole shape, the rows giving it.
    whole: Vec<(usize, Vec<usize>)>,
}

type ShapeRows = (usize, Vec<Row>, Vec<Row>);

static INDEXES: LazyLock<Mutex<HashMap<Selection, Arc<Index>>>> = LazyLock::new(Default::default);

fn index(selection: &Selection) -> Arc<Index> {
    let mut indexes = INDEXES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    indexes.entry(selection.clone()).or_insert_with(|| Arc::new(Index::new(selection))).clone()
}

impl Index {
    fn new(selection: &Selection) -> Self {
        let mut positions: HashMap<String, usize> = HashMap::new();
        let mut names: Vec<String> = Vec::new();
        let mut rows: Vec<Vec<(usize, bool)>> = Vec::new();
        let mut endings: Vec<Vec<String>> = Vec::new();
        let mut marks: Vec<String> = Vec::new();
        let mut shapes = HashMap::new();
        let mut whole: HashMap<usize, Vec<usize>> = HashMap::new();
        for at in 0..DATA.rows.len() {
            let row = DATA.row(at);
            if !selection.selects(&row) { continue; }
            for shape in DATA.row_shapes(at) {
                if !DATA.shape(shape).contains(SLOT) { whole.entry(shape).or_default().push(at); }
                shapes.entry(shape).or_insert_with(OnceLock::new);
            }
            if DATA.row_shapes(at).all(|shape| !DATA.shape(shape).contains(SLOT)) { continue; }
            for (surface, exact) in std::iter::once((row.edition, true)).chain(DATA.row_variations(at).map(|variation| (variation, false))) {
                let name = compact(surface).0;
                if name.is_empty() { continue; }
                let position = *positions.entry(name.clone()).or_insert_with(|| {
                    names.push(name);
                    rows.push(Vec::new());
                    endings.push(Vec::new());
                    marks.push(String::new());
                    rows.len() - 1
                });
                if !rows[position].contains(&(at, exact)) { rows[position].push((at, exact)); }
                let inner = surface.trim().trim_start_matches(|character: char| !character.is_alphanumeric())
                    .trim_end_matches(|character: char| !character.is_alphanumeric());
                for mark in inner.chars().filter(|character| !character.is_alphanumeric() && !character.is_whitespace() && *character != '.') {
                    if !marks[position].contains(mark) { marks[position].push(mark); }
                }
                let ending = surface.trim_end().trim_end_matches(['.', ')', ']']);
                let ending = &ending[ending.trim_end_matches(|character: char| !character.is_alphanumeric()).len()..];
                if !ending.trim().is_empty() && !endings[position].iter().any(|known| known == ending.trim()) {
                    endings[position].push(ending.trim().to_owned());
                }
            }
        }
        // The contiguous NFA finds the same overlapping matches without building a large DFA on a cold reading.
        let automaton = (!names.is_empty()).then(|| AhoCorasick::builder().match_kind(MatchKind::Standard)
            .kind(Some(aho_corasick::AhoCorasickKind::ContiguousNFA))
            .ascii_case_insensitive(true).build(&names).expect("named row names"));
        let mut whole: Vec<_> = whole.into_iter().collect();
        whole.sort();
        let by_shape = rows.iter().map(|named| {
            let mut by_shape: Vec<(usize, Vec<Row>, Vec<Row>)> = Vec::new();
            for &(at, exact) in named {
                let row = DATA.row(at);
                for shape in DATA.row_shapes(at) {
                    let position = by_shape.iter().position(|(other, _, _)| *other == shape).unwrap_or_else(|| {
                        by_shape.push((shape, Vec::new(), Vec::new()));
                        by_shape.len() - 1
                    });
                    let (_, rows, variations) = &mut by_shape[position];
                    if exact { rows.push(row) } else { variations.push(row) }
                }
            }
            by_shape
        }).collect();
        Self { names, automaton, endings, marks, by_shape, shapes, whole }
    }
}

fn python(pattern: &str) -> Regex {
    legal_grammar::compile_python_pattern(pattern, "").unwrap_or_else(|error| panic!("named shape {pattern}: {error}"))
}

/// A shape in reporters-db's dialect as a reading reads it: loosely spaced ([`legal_grammar::spaced`]).
fn compile(index: usize, selection: &Selection) -> Shape {
    let shape = DATA.shape(index);
    let Some((head, tail)) = shape.split_once(SLOT) else {
        let pattern = legal_grammar::spaced(shape);
        let literals = DATA.whole_literals(index)
            .map(|literals| AhoCorasick::new(&literals).expect("named shape literals"));
        return Shape::Whole { source: format!(r"(?:^|[^A-Za-z0-9])(?P<__core>{pattern})(?:[^A-Za-z0-9]|$)"),
            pattern: OnceLock::new(), literals };
    };
    // A citation by volume that states no year of its own may follow the year its writer gives, and its volume may
    // carry an issue.
    let conventions = &DATA.conventions;
    let mut head = head.to_owned();
    if let Some(rest) = head.strip_prefix(conventions.volume) {
        head = format!("{}{}{rest}", conventions.volume, conventions.issue);
        if !head.contains("(?P<year") { head = format!("(?:{})?{head}", conventions.year_before); }
    }
    let (head, tail) = (legal_grammar::spaced(&head), legal_grammar::spaced(tail));
    // Eyecite's short form: "at" (and "p.", "page") before the page.
    let short_tail = tail.replace("(?P<page>", r"(?P<__short_at>at)\s?(?:p(?:\.|age)?)? (?P<page>");
    let tail_of = |tail: &str| python(&format!(r"^(?P<__tail>{tail})(?:[^A-Za-z0-9]|$)"));
    Shape::Slot {
        // A head that opens with a bracket opens at it whatever precedes it ("1[1942] 1 D.L.R. 81", a note's number).
        head: (!head.is_empty()).then(|| python(&format!(r"(?:^|[^A-Za-z0-9]|(?=[\[(]))(?P<__head>{head})$"))),
        short: (selection.short && short_tail != tail).then(|| tail_of(&short_tail)),
        tail: tail_of(&tail),
    }
}

/// The text a name is matched in: its letters and digits, as the registry folds a surface, and where each of its
/// bytes' characters starts in `text` (each ends where that character does).
fn compact(text: &str) -> (String, Vec<usize>) {
    let (mut compacted, mut starts) = (String::with_capacity(text.len()), Vec::with_capacity(text.len()));
    for (at, character) in text.char_indices().filter(|(_, character)| character.is_alphanumeric()) {
        starts.extend(std::iter::repeat_n(at, character.len_utf8()));
        compacted.push(character);
    }
    (compacted, starts)
}

/// Where a name a scan found ends: after its last letter or digit, and the periods that close it ("S.C.R.", "S.C.R ."),
/// and the bracket closing one it opened ("D.L.R. (4th)", "Empl Prac Dec [CCH]").
fn name_end(text: &str, start: usize, mut end: usize) -> usize {
    loop {
        let rest = &text[end..];
        let space = rest.len() - rest.trim_start().len();
        let open = |opening: char, closing: char| text[start..end].matches(opening).count() > text[start..end].matches(closing).count();
        match rest[space..].chars().next() {
            Some('.') => end += space + 1,
            Some(')') if open('(', ')') => end += space + 1,
            Some(']') if open('[', ']') => end += space + 1,
            _ => return end,
        }
    }
}

/// Each named group a pattern read, where it reads it in a text its captures start at `offset` of.
fn groups(pattern: &Regex, captures: &fancy_regex::Captures<'_, str>, offset: usize, into: &mut Vec<(String, Range<usize>)>) {
    for name in pattern.capture_names().flatten().filter(|name| !name.starts_with("__")) {
        if let Some(value) = captures.name(name) { into.push((name.to_owned(), offset + value.start()..offset + value.end())); }
    }
}

fn arabic(text: &str, groups: &[(String, Range<usize>)]) -> bool {
    groups.iter().filter(|(name, _)| name == "page").all(|(_, page)| text[page.clone()].chars().all(|character| character.is_ascii_digit() || character == '_'))
}

/// Every citation the selected rows name in `text`, overlapping ones resolved as [`resolve`] does.
pub fn find(text: &str, selection: &Selection) -> Vec<Named> {
    let index = index(selection);
    let mut found = Vec::new();
    if let Some(automaton) = &index.automaton {
        let (compacted, starts) = compact(text);
        // Where the character a compacted byte comes from ends in `text`.
        let ends = |at: usize| starts[at] + text[starts[at]..].chars().next().map_or(0, char::len_utf8);
        for hit in automaton.find_overlapping_iter(&compacted) {
            let name = &index.names[hit.pattern().as_usize()];
            // Only a name of more than three letters and digits may differ in case, and only after its first: "FCJ no",
            // "EWCA CIV", but not "Le" for L.E., "In" for I.N. or "so" for So.
            if compacted[hit.start()..].chars().next() != name.chars().next()
                || name.chars().count() <= 3 && compacted[hit.start()..hit.end()] != *name { continue; }
            let start = starts[hit.start()];
            // A comma or semicolon parts two names; any other mark does too where the name is read in another case.
            let (marks, cased) = (&index.marks[hit.pattern().as_usize()], compacted[hit.start()..hit.end()] == *name);
            if text[start..ends(hit.end() - 1)].chars().any(|character| !character.is_alphanumeric() && !character.is_whitespace()
                && character != '.' && !marks.contains(character) && (!cased || matches!(character, ',' | ';'))) { continue; }
            let end = name_end(text, start, ends(hit.end() - 1));
            let shapes = &index.by_shape[hit.pattern().as_usize()];
            read_name(text, start..end, shapes, &index, selection, &mut found);
            for ending in &index.endings[hit.pattern().as_usize()] {
                if text[end..].starts_with(ending.as_str()) {
                    read_name(text, start..end + ending.len(), shapes, &index, selection, &mut found);
                }
            }
        }
    }
    for (shape, rows) in &index.whole {
        let Some(Shape::Whole { source, pattern, literals }) = index.shapes.get(shape)
            .map(|held| held.get_or_init(|| compile(*shape, selection))) else { continue };
        if literals.as_ref().is_some_and(|literals| !literals.is_match(text)) { continue; }
        let pattern = pattern.get_or_init(|| python(source));
        for captures in pattern.captures_iter(text).flatten() {
            let core = captures.name("__core").unwrap();
            let mut read = Vec::new();
            groups(pattern, &captures, 0, &mut read);
            if !selection.roman_pages && !arabic(text, &read) { continue; }
            let name = captures.name("reporter").map_or(core.start()..core.end(), |name| name.start()..name.end());
            found.push(Named { span: core.start()..core.end(), name, rows: rows.iter().map(|&at| DATA.row(at)).collect(),
                variations: Vec::new(), groups: read, short_at: None });
        }
    }
    resolve(found, text)
}

/// The citations each shape of a name's rows reads around it.
fn read_name(text: &str, name: Range<usize>, by_shape: &[(usize, Vec<Row>, Vec<Row>)], index: &Index,
    selection: &Selection, found: &mut Vec<Named>) {
    // Hoist name-level properties out of `by_shape` and initialize joined padding lazily.
    let tail_slice = &text[name.end..];
    let two_digits = tail_slice.as_bytes().get(..2).is_some_and(|b| b[0].is_ascii_digit() && b[1].is_ascii_digit());
    let joined = text[..name.end].ends_with('.')
        && two_digits
        && text[name.clone()].chars().filter(|character| character.is_alphanumeric()).count() >= 2;
    let shift = usize::from(joined);
    let mut padded: Option<String> = None;

    for (shape, rows, variations) in by_shape {
        let Some(Shape::Slot { head, tail, short }) = index.shapes.get(shape)
            .map(|held| held.get_or_init(|| compile(*shape, selection))) else { continue };
        // A citation that opens with its name opens at a boundary, as a head does.
        if head.is_none() && text[..name.start].ends_with(|character: char| character.is_ascii_alphanumeric()) { continue; }
        // Check bounded 160-byte head prefix BEFORE running full-remainder tail/short regexes or padding.
        let mut read = Vec::new();
        let start = match head {
            None => name.start,
            Some(head) => {
                let window = crate::text::window_start(text, name.start, HEAD_WINDOW);
                let Some(captures) = head.captures(&text[window..name.start]).ok().flatten() else { continue };
                let matched = captures.name("__head").unwrap().start();
                // A head the window's edge, not a boundary, opens.
                if matched == 0 && text[..window].ends_with(|character: char| character.is_ascii_alphanumeric()) { continue; }
                groups(head, &captures, window, &mut read);
                window + matched
            }
        };
        let rest = if joined {
            padded.get_or_insert_with(|| format!(" {tail_slice}")).as_str()
        } else {
            tail_slice
        };
        let (tail_captures, tail) = match tail.captures(rest).ok().flatten() {
            Some(captures) => (captures, tail),
            None => match short.as_ref().and_then(|short| short.captures(rest).ok().flatten().map(|captures| (captures, short))) {
                Some(found) => found,
                None => continue,
            },
        };
        read.push(("reporter".to_owned(), name.clone()));
        // A joined page's captures count the space read before it.
        groups(tail, &tail_captures, name.end - shift, &mut read);
        if !selection.roman_pages && !arabic(text, &read) { continue; }
        let end = name.end + tail_captures.name("__tail").unwrap().end() - shift;
        let short_at = tail_captures.name("__short_at").map(|at| name.end + at.start() - shift - start);
        found.push(Named { span: start..end, name: name.clone(), rows: rows.clone(), variations: variations.clone(), groups: read, short_at });
    }
}

/// One reading per extent, the rows read by the same extent merged. Of two that overlap, one whose end the other
/// begins with nothing but its digits gives way (its page is the next citation's volume or year: "S.A., 2016 ONSC
/// 2810"); otherwise the longer is kept, the earlier of two as long.
fn resolve(mut found: Vec<Named>, text: &str) -> Vec<Named> {
    found.sort_by_key(|named| (named.span.start, std::cmp::Reverse(named.span.end)));
    let mut merged: Vec<Named> = Vec::new();
    for named in found {
        match merged.last_mut() {
            Some(previous) if previous.span == named.span => {
                for row in named.rows { if !previous.rows.iter().any(|kept| kept.index == row.index) { previous.rows.push(row); } }
                for row in named.variations {
                    if !previous.rows.iter().chain(&previous.variations).any(|kept| kept.index == row.index) { previous.variations.push(row); }
                }
            }
            _ => merged.push(named),
        }
    }
    let mut kept: Vec<Named> = Vec::new();
    for named in merged {
        match kept.last() {
            Some(previous) if named.span.start < previous.span.end => {
                let shared = &text[named.span.start..previous.span.end.min(named.span.end)];
                let yields = named.span.start > previous.span.start && previous.span.end <= named.span.end
                    && shared.bytes().all(|byte| byte.is_ascii_digit());
                if yields || named.span.len() > previous.span.len() {
                    kept.pop();
                    kept.push(named);
                }
            }
            _ => kept.push(named),
        }
    }
    kept
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    let selection = Selection::default();
    let index = index(&selection);
    for (&shape, held) in &index.shapes {
        if let Shape::Whole { source, pattern, .. } = held.get_or_init(|| compile(shape, &selection)) {
            pattern.get_or_init(|| python(source));
        }
    }
}
