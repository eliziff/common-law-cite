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
use aho_corasick::AhoCorasick;
use legal_grammar::table::{Blob, Rows, Strings, Words};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

/// Linear `regex::Regex` when the shape has no lookaround/backreference; `fancy_regex::Regex` fallback otherwise.
enum FastRegex {
    Linear(regex::Regex),
    Backtracking(fancy_regex::Regex),
}

impl FastRegex {
    fn compile(pattern: &str) -> Self {
        // Convert Python named groups `(?P<name>...)` to Rust `(?<name>...)` for linear `regex::Regex`.
        let rust_pat = pattern.replace("(?P<", "(?<");
        if let Ok(re) = regex::RegexBuilder::new(&rust_pat)
            .size_limit(4 << 20)
            .dfa_size_limit(4 << 20)
            .build()
        {
            return Self::Linear(re);
        }
        Self::Backtracking(
            legal_grammar::compile_python_pattern(pattern, "")
                .unwrap_or_else(|error| panic!("named shape {pattern}: {error}")),
        )
    }

    fn capture_into(
        &self,
        text: &str,
        offset: usize,
        into: &mut Vec<(String, Range<usize>)>,
        marker_name: &str,
    ) -> Option<(Range<usize>, Option<usize>)> {
        macro_rules! read_caps {
            ($re:expr, $caps:expr) => {{
                let caps = $caps?;
                let marker = caps.name(marker_name)?.range();
                let short_at = caps.name("__short_at").map(|m| m.start());
                for name in $re.capture_names().flatten().filter(|n| !n.starts_with("__")) {
                    if let Some(m) = caps.name(name) {
                        into.push((name.to_owned(), offset + m.start()..offset + m.end()));
                    }
                }
                Some((marker, short_at))
            }};
        }
        match self {
            Self::Linear(re) => read_caps!(re, re.captures(text)),
            Self::Backtracking(re) => read_caps!(re, re.captures(text).ok().flatten()),
        }
    }

    fn captures_iter_into(
        &self,
        text: &str,
        mut on_match: impl FnMut(Range<usize>, Option<Range<usize>>, Vec<(String, Range<usize>)>),
    ) {
        macro_rules! scan_caps {
            ($re:expr, $iter:expr) => {
                for caps in $iter {
                    let core = caps.name("__core").unwrap().range();
                    let rep = caps.name("reporter").map(|m| m.range());
                    let read = $re.capture_names().flatten().filter(|n| !n.starts_with("__"))
                        .filter_map(|name| caps.name(name).map(|m| (name.to_owned(), m.start()..m.end())))
                        .collect();
                    on_match(core, rep, read);
                }
            };
        }
        match self {
            Self::Linear(re) => scan_caps!(re, re.captures_iter(text)),
            Self::Backtracking(re) => scan_caps!(re, re.captures_iter(text).flatten()),
        }
    }
}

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
    Slot {
        head: Option<FastRegex>,
        head_needs_digit: bool,
        tail: FastRegex,
        short: Option<FastRegex>,
    },
    Whole {
        source: String,
        pattern: OnceLock<FastRegex>,
        literals: Option<AhoCorasick>,
    },
}

const TRIE_NONE: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct TrieNode {
    edge_start: u32,
    edge_len: u16,
    pat_start: u32,
    pat_len: u16,
}

/// A selection's rows, ready to scan for.
struct Index {
    /// Every name and variation, compacted ([`compact`]).
    names: Vec<String>,
    /// Whether `names[i].chars().count() <= 3` (requires exact case).
    is_short: Vec<bool>,
    /// Flat word-start byte trie over `names`: byte 0 is matched case-sensitively
    /// via `trie_root`, subsequent bytes ASCII-case-insensitively via `trie_edges`.
    trie_root: [u32; 256],
    /// L1-cached 2-byte exact-case jump table (`[A-Za-z][A-Za-z]` -> depth-2 node) so
    /// 2-3 letter capitalized prose words ("In", "At", "Or", "No") never hit uppercase
    /// short reporters ("IN", "AT", "OR", "NO").
    trie_root2: Box<[[u32; 52]; 52]>,
    trie_nodes: Vec<TrieNode>,
    trie_edge_keys: Vec<u8>,
    trie_edge_children: Vec<u32>,
    trie_pats: Vec<u32>,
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
        let is_short: Vec<bool> = names.iter().map(|n| n.chars().count() <= 3).collect();
        // Build a compact flat trie: byte 0 exact-case via `trie_root`, byte 1 exact-case
        // for `is_short` (both cases for long names), remaining bytes ASCII-lowercased.
        #[derive(Default)]
        struct BuildNode {
            edges: Vec<(u8, u32)>,
            pats: Vec<u32>,
        }
        let mut trie_root = [TRIE_NONE; 256];
        let mut build_nodes: Vec<BuildNode> = Vec::with_capacity(names.len() * 2);
        let insert_edge = |build_nodes: &mut Vec<BuildNode>, cur: u32, key: u8| -> u32 {
            if let Some(&(_, child)) = build_nodes[cur as usize].edges.iter().find(|&&(k, _)| k == key) {
                child
            } else {
                let child = build_nodes.len() as u32;
                build_nodes[cur as usize].edges.push((key, child));
                build_nodes.push(BuildNode::default());
                child
            }
        };
        for (pos, name) in names.iter().enumerate() {
            let b = name.as_bytes();
            if b.is_empty() { continue; }
            let mut root = trie_root[b[0] as usize];
            if root == TRIE_NONE {
                root = build_nodes.len() as u32;
                trie_root[b[0] as usize] = root;
                build_nodes.push(BuildNode::default());
            }
            if b.len() == 1 {
                build_nodes[root as usize].pats.push(pos as u32);
                continue;
            }
            let b1 = b[1];
            let keys1: [Option<u8>; 2] = if !is_short[pos] && b1.is_ascii_alphabetic() {
                [Some(b1.to_ascii_lowercase()), Some(b1.to_ascii_uppercase())]
            } else {
                [Some(b1), None]
            };
            for key1 in keys1.into_iter().flatten() {
                let mut cur = insert_edge(&mut build_nodes, root, key1);
                for &byte in &b[2..] {
                    cur = insert_edge(&mut build_nodes, cur, byte.to_ascii_lowercase());
                }
                build_nodes[cur as usize].pats.push(pos as u32);
            }
        }
        let mut trie_nodes = Vec::with_capacity(build_nodes.len());
        let mut trie_edge_keys = Vec::new();
        let mut trie_edge_children = Vec::new();
        let mut trie_pats = Vec::new();
        for mut bn in build_nodes {
            bn.edges.sort_unstable_by_key(|&(k, _)| k);
            let edge_start = trie_edge_keys.len() as u32;
            let edge_len = bn.edges.len() as u16;
            for (k, c) in bn.edges {
                trie_edge_keys.push(k);
                trie_edge_children.push(c);
            }
            let pat_start = trie_pats.len() as u32;
            let pat_len = bn.pats.len() as u16;
            trie_pats.extend(bn.pats);
            trie_nodes.push(TrieNode { edge_start, edge_len, pat_start, pat_len });
        }
        let mut trie_root2 = Box::new([[TRIE_NONE; 52]; 52]);
        for (row, b0) in (b'A'..=b'Z').chain(b'a'..=b'z').enumerate() {
            let n1 = trie_root[b0 as usize];
            if n1 != TRIE_NONE {
                for (col, b1) in (b'A'..=b'Z').chain(b'a'..=b'z').enumerate() {
                    trie_root2[row][col] = trie_step(&trie_nodes, &trie_edge_keys, &trie_edge_children, n1, b1);
                }
            }
        }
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
        Self { names, is_short, trie_root, trie_root2, trie_nodes, trie_edge_keys, trie_edge_children, trie_pats, endings, marks, by_shape, shapes, whole }
    }
}

/// A shape in reporters-db's dialect as a reading reads it: loosely spaced ([`legal_grammar::spaced`]).
fn compile(index: usize, selection: &Selection) -> Shape {
    let shape = DATA.shape(index);
    let Some((head, tail)) = shape.split_once(SLOT) else {
        let pattern = legal_grammar::spaced(shape);
        let literals = DATA.whole_literals(index)
            .map(|literals| AhoCorasick::new(&literals).expect("named shape literals"));
        return Shape::Whole {
            source: format!(r"(?:^|[^A-Za-z0-9])(?P<__core>{pattern})(?:[^A-Za-z0-9]|$)"),
            pattern: OnceLock::new(),
            literals,
        };
    };
    // A citation by volume that states no year of its own may follow the year its writer gives, and its volume may
    // carry an issue.
    let conventions = &DATA.conventions;
    // Paragraph reports may put an optional volume before the name.
    let head_needs_digit = head.starts_with(conventions.volume);
    let mut head = head.to_owned();
    if let Some(rest) = head.strip_prefix(conventions.volume) {
        head = format!("{}{}{rest}", conventions.volume, conventions.issue);
        if !head.contains("(?P<year") { head = format!("(?:{})?{head}", conventions.year_before); }
    }
    let (head, tail) = (legal_grammar::spaced(&head), legal_grammar::spaced(tail));
    // Eyecite's short form: "at" (and "p.", "page") before the page.
    let short_tail = tail.replace("(?P<page>", r"(?P<__short_at>at)\s?(?:p(?:\.|age)?)? (?P<page>");
    let tail_of = |tail: &str| FastRegex::compile(&format!(r"^(?P<__tail>{tail})(?:[^A-Za-z0-9]|$)"));
    Shape::Slot {
        // A head that opens with a bracket opens at it whatever precedes it ("1[1942] 1 D.L.R. 81", a note's number).
        // Compile without lookahead when possible; boundary is verified in `read_name`.
        head: (!head.is_empty()).then(|| FastRegex::compile(&format!(r"(?:^|[^A-Za-z0-9])(?P<__head>{head})$"))),
        head_needs_digit,
        short: (selection.short && short_tail != tail).then(|| tail_of(&short_tail)),
        tail: tail_of(&tail),
    }
}

/// The text a name is matched in: its letters and digits, as the registry folds a surface, and where each of its
/// bytes' characters starts in `text` (each ends where that character does).
fn compact(text: &str) -> (String, Vec<u32>) {
    let bytes = text.as_bytes();
    if text.is_ascii() {
        let mut compacted = Vec::with_capacity(bytes.len());
        let mut starts = Vec::with_capacity(bytes.len());
        for (i, &b) in bytes.iter().enumerate() {
            if b.is_ascii_alphanumeric() {
                compacted.push(b);
                starts.push(i as u32);
            }
        }
        // Every byte pushed passed `is_ascii_alphanumeric()`, so the buffer is valid ASCII/UTF-8.
        let compacted = unsafe { String::from_utf8_unchecked(compacted) };
        return (compacted, starts);
    }
    let (mut compacted, mut starts) = (String::with_capacity(bytes.len()), Vec::with_capacity(bytes.len()));
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            if b.is_ascii_alphanumeric() {
                compacted.push(b as char);
                starts.push(i as u32);
            }
            i += 1;
        } else {
            let ch = text[i..].chars().next().unwrap();
            let len = ch.len_utf8();
            if ch.is_alphanumeric() {
                starts.extend(std::iter::repeat_n(i as u32, len));
                compacted.push(ch);
            }
            i += len;
        }
    }
    (compacted, starts)
}

/// Where a name a scan found ends: after its last letter or digit, and the periods that close it ("S.C.R.", "S.C.R ."),
/// and the bracket closing one it opened ("D.L.R. (4th)", "Empl Prac Dec [CCH]").
fn name_end(text: &str, start: usize, mut end: usize) -> usize {
    loop {
        let rest = &text[end..];
        let trimmed = if rest.as_bytes().first().is_some_and(|&b| b < 0x80 && !b.is_ascii_whitespace()) {
            rest
        } else {
            rest.trim_start()
        };
        let space = rest.len() - trimmed.len();
        let open = |opening: u8, closing: u8| {
            let mut depth = 0isize;
            for &b in text[start..end].as_bytes() {
                if b == opening { depth += 1; }
                else if b == closing { depth -= 1; }
            }
            depth > 0
        };
        match trimmed.as_bytes().first() {
            Some(b'.') => end += space + 1,
            Some(b')') if open(b'(', b')') => end += space + 1,
            Some(b']') if open(b'[', b']') => end += space + 1,
            _ => return end,
        }
    }
}

fn arabic(text: &str, groups: &[(String, Range<usize>)]) -> bool {
    groups.iter().filter(|(name, _)| name == "page").all(|(_, page)| text[page.clone()].chars().all(|character| character.is_ascii_digit() || character == '_'))
}

/// Whether the alphanumeric characters of `span_str` match `name` in exact case.
#[inline]
fn compacted_eq(span_str: &str, name: &str) -> bool {
    let nb = name.as_bytes();
    if span_str.is_ascii() {
        let mut k = 0usize;
        for &b in span_str.as_bytes() {
            if b.is_ascii_alphanumeric() {
                if k >= nb.len() || nb[k] != b {
                    return false;
                }
                k += 1;
            }
        }
        k == nb.len()
    } else {
        let mut ni = name.chars();
        for ch in span_str.chars() {
            if ch.is_alphanumeric() {
                if ni.next() != Some(ch) {
                    return false;
                }
            }
        }
        ni.next().is_none()
    }
}

#[inline]
fn trie_step(nodes: &[TrieNode], edge_keys: &[u8], edge_children: &[u32], node: u32, byte: u8) -> u32 {
    let n = nodes[node as usize];
    let start = n.edge_start as usize;
    let keys = &edge_keys[start..start + n.edge_len as usize];
    if keys.len() <= 16 {
        for (idx, &k) in keys.iter().enumerate() {
            if k == byte { return edge_children[start + idx]; }
            if k > byte { return TRIE_NONE; }
        }
        TRIE_NONE
    } else {
        keys.binary_search(&byte).map_or(TRIE_NONE, |idx| edge_children[start + idx])
    }
}

/// Every citation the selected rows name in `text`, overlapping ones resolved as [`resolve`] does.
pub fn find(text: &str, selection: &Selection) -> Vec<Named> {
    let index = index(selection);
    let mut found = Vec::new();
    if !index.trie_nodes.is_empty() {
        let bytes = text.as_bytes();
        let nodes = index.trie_nodes.as_slice();
        let edge_keys = index.trie_edge_keys.as_slice();
        let edge_children = index.trie_edge_children.as_slice();
        let pats = index.trie_pats.as_slice();
        let mut tail_read = Vec::with_capacity(8);
        let mut head_read = Vec::with_capacity(8);
        let mut prev_alpha = false;
        let len = bytes.len();
        let mut i = 0usize;
        let root2 = &*index.trie_root2;
        while i < len {
            let b = bytes[i];
            if b < 0x80 {
                if !b.is_ascii_alphanumeric() {
                    prev_alpha = false;
                    i += 1;
                    while i < len && bytes[i] < 0x80 && !bytes[i].is_ascii_alphanumeric() {
                        i += 1;
                    }
                    continue;
                }
                if prev_alpha {
                    if b.is_ascii_alphabetic() {
                        i += 1;
                        while i < len && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                    } else {
                        prev_alpha = false;
                        i += 1;
                    }
                    continue;
                }
                let is_alpha = b.is_ascii_alphabetic();
                let first_node = index.trie_root[b as usize];
                let (mut cur_node, mut j, mut depth1) = if first_node == TRIE_NONE {
                    (TRIE_NONE, i + 1, false)
                } else if is_alpha && i + 1 < len && bytes[i + 1].is_ascii_alphabetic() {
                    let b1 = bytes[i + 1];
                    let row = if b <= b'Z' { (b - b'A') as usize } else { 26 + (b - b'a') as usize };
                    let col = if b1 <= b'Z' { (b1 - b'A') as usize } else { 26 + (b1 - b'a') as usize };
                    (root2[row][col], i + 2, false)
                } else {
                    (first_node, i + 1, true)
                };
                if cur_node != TRIE_NONE {
                    let start = i;
                    while cur_node != TRIE_NONE {
                        let node = nodes[cur_node as usize];
                        if node.pat_len > 0 {
                            let raw_end = j;
                            if (raw_end >= len || !bytes[raw_end].is_ascii_alphabetic())
                                && (selection.roman_pages
                                    || bytes[raw_end..(raw_end + 64).min(len)]
                                        .iter()
                                        .any(|&c| c.is_ascii_digit() || c == b'_'))
                            {
                                let span_str = &text[start..raw_end];
                                let span_ascii = span_str.is_ascii();
                                let pat_slice = &pats[node.pat_start as usize..node.pat_start as usize + node.pat_len as usize];
                                let mut cached_end: Option<usize> = None;
                                for &pat_u32 in pat_slice {
                                    let pat_idx = pat_u32 as usize;
                                    let name = &index.names[pat_idx];
                                    let cased = compacted_eq(span_str, name);
                                    if index.is_short[pat_idx] && !cased {
                                        continue;
                                    }
                                    let marks = &index.marks[pat_idx];
                                    let has_bad_mark = if span_ascii {
                                        span_str.as_bytes().iter().any(|&c| {
                                            !c.is_ascii_alphanumeric()
                                                && !c.is_ascii_whitespace()
                                                && c != b'.'
                                                && !marks.as_bytes().contains(&c)
                                                && (!cased || matches!(c, b',' | b';'))
                                        })
                                    } else {
                                        span_str.chars().any(|character| {
                                            !character.is_alphanumeric()
                                                && !character.is_whitespace()
                                                && character != '.'
                                                && !marks.contains(character)
                                                && (!cased || matches!(character, ',' | ';'))
                                        })
                                    };
                                    if has_bad_mark { continue; }
                                    let end = *cached_end.get_or_insert_with(|| name_end(text, start, raw_end));
                                    let shapes = &index.by_shape[pat_idx];
                                    read_name(text, start..end, shapes, &index, selection, &mut tail_read, &mut head_read, &mut found);
                                    for ending in &index.endings[pat_idx] {
                                        if text[end..].starts_with(ending.as_str()) {
                                            read_name(text, start..end + ending.len(), shapes, &index, selection, &mut tail_read, &mut head_read, &mut found);
                                        }
                                    }
                                }
                            }
                        }
                        if node.edge_len == 0 { break; }
                        // Advance `j` past non-alphanumeric separators to the next alphanumeric character.
                        loop {
                            while j < len && bytes[j] < 0x80 && !bytes[j].is_ascii_alphanumeric() {
                                j += 1;
                            }
                            if j >= len {
                                cur_node = TRIE_NONE;
                                break;
                            }
                            let nb = bytes[j];
                            if nb < 0x80 {
                                let key = if depth1 { depth1 = false; nb } else { nb.to_ascii_lowercase() };
                                cur_node = trie_step(nodes, edge_keys, edge_children, cur_node, key);
                                j += 1;
                                break;
                            } else {
                                let ch = text[j..].chars().next().unwrap();
                                let clen = ch.len_utf8();
                                if ch.is_alphanumeric() {
                                    depth1 = false;
                                    for &cb in &bytes[j..j + clen] {
                                        cur_node = trie_step(nodes, edge_keys, edge_children, cur_node, cb.to_ascii_lowercase());
                                        if cur_node == TRIE_NONE { break; }
                                    }
                                    j += clen;
                                    break;
                                }
                                j += clen;
                            }
                        }
                    }
                }
                if is_alpha {
                    prev_alpha = true;
                    i += 1;
                    while i < len && bytes[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                } else {
                    prev_alpha = false;
                    i += 1;
                }
                continue;
            }
            if !prev_alpha {
                let first_node = index.trie_root[b as usize];
                if first_node != TRIE_NONE && text.is_char_boundary(i) {
                    let start = i;
                    let mut cur_node = first_node;
                    let ch = text[i..].chars().next().unwrap();
                    let mut j = if ch.is_alphanumeric() {
                        let clen = ch.len_utf8();
                        for &cb in &bytes[i + 1..i + clen] {
                            cur_node = trie_step(nodes, edge_keys, edge_children, cur_node, cb.to_ascii_lowercase());
                            if cur_node == TRIE_NONE { break; }
                        }
                        i + clen
                    } else {
                        cur_node = TRIE_NONE;
                        i + 1
                    };
                    while cur_node != TRIE_NONE {
                        let node = nodes[cur_node as usize];
                        if node.pat_len > 0 {
                            let raw_end = j;
                            if (raw_end >= len || !bytes[raw_end].is_ascii_alphabetic())
                                && (selection.roman_pages
                                    || bytes[raw_end..(raw_end + 64).min(len)]
                                        .iter()
                                        .any(|&c| c.is_ascii_digit() || c == b'_'))
                            {
                                let span_str = &text[start..raw_end];
                                let pat_slice = &pats[node.pat_start as usize..node.pat_start as usize + node.pat_len as usize];
                                let mut cached_end: Option<usize> = None;
                                for &pat_u32 in pat_slice {
                                    let pat_idx = pat_u32 as usize;
                                    let name = &index.names[pat_idx];
                                    let cased = compacted_eq(span_str, name);
                                    if index.is_short[pat_idx] && !cased { continue; }
                                    let marks = &index.marks[pat_idx];
                                    let has_bad_mark = span_str.chars().any(|character| {
                                        !character.is_alphanumeric()
                                            && !character.is_whitespace()
                                            && character != '.'
                                            && !marks.contains(character)
                                            && (!cased || matches!(character, ',' | ';'))
                                    });
                                    if has_bad_mark { continue; }
                                    let end = *cached_end.get_or_insert_with(|| name_end(text, start, raw_end));
                                    let shapes = &index.by_shape[pat_idx];
                                    read_name(text, start..end, shapes, &index, selection, &mut tail_read, &mut head_read, &mut found);
                                    for ending in &index.endings[pat_idx] {
                                        if text[end..].starts_with(ending.as_str()) {
                                            read_name(text, start..end + ending.len(), shapes, &index, selection, &mut tail_read, &mut head_read, &mut found);
                                        }
                                    }
                                }
                            }
                        }
                        if node.edge_len == 0 { break; }
                        loop {
                            while j < len && bytes[j] < 0x80 && !bytes[j].is_ascii_alphanumeric() {
                                j += 1;
                            }
                            if j >= len { cur_node = TRIE_NONE; break; }
                            let nb = bytes[j];
                            if nb < 0x80 {
                                cur_node = trie_step(nodes, edge_keys, edge_children, cur_node, nb.to_ascii_lowercase());
                                j += 1;
                                break;
                            } else {
                                let ch = text[j..].chars().next().unwrap();
                                let clen = ch.len_utf8();
                                if ch.is_alphanumeric() {
                                    for &cb in &bytes[j..j + clen] {
                                        cur_node = trie_step(nodes, edge_keys, edge_children, cur_node, cb.to_ascii_lowercase());
                                        if cur_node == TRIE_NONE { break; }
                                    }
                                    j += clen;
                                    break;
                                }
                                j += clen;
                            }
                        }
                    }
                }
            }
            prev_alpha = false;
            i += 1;
        }
    }
    for (shape, rows) in &index.whole {
        let Some(Shape::Whole { source, pattern, literals }) = index.shapes.get(shape)
            .map(|held| held.get_or_init(|| compile(*shape, selection))) else { continue };
        if literals.as_ref().is_some_and(|literals| !literals.is_match(text)) { continue; }
        let pattern = pattern.get_or_init(|| FastRegex::compile(source));
        pattern.captures_iter_into(text, |core, rep, read| {
            if !selection.roman_pages && !arabic(text, &read) { return; }
            let name = rep.unwrap_or_else(|| core.clone());
            found.push(Named {
                span: core,
                name,
                rows: rows.iter().map(|&at| DATA.row(at)).collect(),
                variations: Vec::new(),
                groups: read,
                short_at: None,
            });
        });
    }
    resolve(found, text)
}

/// The citations each shape of a name's rows reads around it.
#[allow(clippy::too_many_arguments)]
fn read_name(text: &str, name: Range<usize>, by_shape: &[(usize, Vec<Row>, Vec<Row>)], index: &Index,
    selection: &Selection, tail_read: &mut Vec<(String, Range<usize>)>, head_read: &mut Vec<(String, Range<usize>)>, found: &mut Vec<Named>) {
    // Hoist name-level properties out of `by_shape` and bound the trailing slice to 128 bytes.
    let tail_end = crate::text::window_end(text, name.end, 128);
    let tail_slice = &text[name.end..tail_end];
    if !selection.roman_pages
        && !tail_slice.as_bytes()[..tail_slice.len().min(48)]
            .iter()
            .any(|&b| b.is_ascii_digit() || b == b'_')
    {
        return;
    }
    let two_digits = tail_slice.as_bytes().get(..2).is_some_and(|b| b[0].is_ascii_digit() && b[1].is_ascii_digit());
    let joined = text[..name.end].ends_with('.')
        && two_digits
        && text[name.clone()].chars().filter(|character| character.is_alphanumeric()).count() >= 2;
    let shift = usize::from(joined);
    let padded = joined.then(|| format!(" {tail_slice}"));
    let rest = padded.as_deref().unwrap_or(tail_slice);

    let window_start_pos = crate::text::window_start(text, name.start, HEAD_WINDOW);
    let head_slice = &text[window_start_pos..name.start];
    let head_has_digit = head_slice
        .as_bytes()
        .iter()
        .rev()
        .take(32)
        .any(u8::is_ascii_digit);

    for (shape, rows, variations) in by_shape {
        let Some(Shape::Slot { head, head_needs_digit, tail, short }) = index.shapes.get(shape)
            .map(|held| held.get_or_init(|| compile(*shape, selection))) else { continue };
        // A citation that opens with its name opens at a boundary, as a head does.
        if head.is_none() && text[..name.start].ends_with(|character: char| character.is_ascii_alphanumeric()) { continue; }
        // Fast O(1) digit pre-check before invoking head regex.
        if *head_needs_digit && !head_has_digit { continue; }
        // Anchored `tail` at byte 0 of `rest` rejects non-citations in O(1) before scanning the 160-byte `head` slice.
        tail_read.clear();
        let Some((tail_range, short_at_rel)) = tail
            .capture_into(rest, name.end - shift, tail_read, "__tail")
            .or_else(|| {
                tail_read.clear();
                short
                    .as_ref()
                    .and_then(|short| short.capture_into(rest, name.end - shift, tail_read, "__tail"))
            })
        else {
            continue;
        };
        if !selection.roman_pages && !arabic(text, tail_read) { continue; }
        head_read.clear();
        let start = match head {
            None => name.start,
            Some(head) => {
                // Support footnote-digit immediately before bracketed year (`1[1942] 1 D.L.R. 81`).
                let (matched_range, _) = match head.capture_into(head_slice, window_start_pos, head_read, "__head") {
                    Some(found) => found,
                    None => {
                        head_read.clear();
                        // Retry from the last `[` or `(` if a digit sits right before it (e.g. `1[1942]`).
                        let bracket_pos = head_slice.rfind(['[', '(']).filter(|&bp| {
                            bp > 0 && head_slice.as_bytes()[bp - 1].is_ascii_digit()
                        });
                        match bracket_pos.and_then(|bp| {
                            head.capture_into(&head_slice[bp..], window_start_pos + bp, head_read, "__head")
                                .map(|(r, s)| (bp + r.start..bp + r.end, s))
                        }) {
                            Some(found) => found,
                            None => continue,
                        }
                    }
                };
                let matched = matched_range.start;
                // A head the window's edge, not a boundary, opens.
                if matched == 0 && text[..window_start_pos].ends_with(|character: char| character.is_ascii_alphanumeric()) { continue; }
                window_start_pos + matched
            }
        };
        if !selection.roman_pages && (!arabic(text, head_read) || !arabic(text, tail_read)) { continue; }
        let mut read = Vec::with_capacity(head_read.len() + tail_read.len() + 1);
        read.extend(head_read.iter().cloned());
        read.extend(tail_read.iter().cloned());
        read.push(("reporter".to_owned(), name.clone()));
        let end = name.end + tail_range.end - shift;
        let short_at = short_at_rel.map(|at| name.end + at - shift - start);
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
            pattern.get_or_init(|| FastRegex::compile(source));
        }
    }
}
