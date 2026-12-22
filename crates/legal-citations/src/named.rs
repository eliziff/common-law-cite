//! Registry-backed reporter, journal, and neutral-court citation discovery (`named.bin`).
use crate::prefilter::CompiledRegex;
use aho_corasick::AhoCorasick;
use legal_grammar::table::{Blob, Rows, Strings, Words};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

const SLOT: &str = "(?P<reporter>$edition)";
const HEAD_WINDOW: usize = 160;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Table { Reporters, Journals, Courts }

/// One registry row as a citation names it (reporter edition, journal, or neutral court).
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub table: Table,
    pub edition: &'static str,
    pub source: &'static str,
    pub jurisdiction: &'static str,
    index: usize,
}

struct Data {
    strings: Strings, conventions: Conventions, shapes: Rows, rows: Rows, str_pool: Words, shape_idx_pool: Words,
}

struct Conventions { year_before: &'static str, issue: &'static str, volume: &'static str }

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
    }});

impl Data {
    fn row(&self, at: usize) -> Row {
        let col = |c| self.rows.get(at, c);
        let table = match col(0) {
            0 => Table::Reporters, 1 => Table::Journals, 2 => Table::Courts,
            other => panic!("unknown named table {other}"),
        };
        Row {
            table, edition: self.strings.get(col(1)), source: self.strings.get(col(2)),
            jurisdiction: self.strings.get(col(3)), index: at,
        }
    }

    fn row_variations(&self, at: usize) -> impl Iterator<Item = &'static str> + '_ {
        self.str_pool.run(self.rows.get(at, 4), self.rows.get(at, 5)).map(|id| self.strings.get(id))
    }

    fn row_shapes(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        self.shape_idx_pool.run(self.rows.get(at, 6), self.rows.get(at, 7)).map(|id| id as usize)
    }

    fn shape(&self, at: usize) -> &'static str { self.strings.get(self.shapes.get(at, 0)) }

    fn whole_literals(&self, at: usize) -> Option<Vec<&'static str>> {
        (self.shapes.get(at, 1) != 0).then(|| {
            self.str_pool.run(self.shapes.get(at, 2), self.shapes.get(at, 3)).map(|id| self.strings.get(id)).collect()
        })
    }
}

/// Which registry rows and citation forms a [`find`] scan enables.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Selection {
    pub jurisdictions: Option<Vec<String>>,
    pub authored: bool,
    pub upstream: bool,
    pub short: bool,
    pub roman_pages: bool,
}

impl Default for Selection {
    fn default() -> Self { Self { jurisdictions: None, authored: true, upstream: true, short: true, roman_pages: false } }
}

impl Selection {
    fn selects(&self, row: &Row) -> bool {
        let source = if row.source == "reporters-db" { self.upstream } else { self.authored };
        source && self.jurisdictions.as_ref().is_none_or(|jurisdictions| jurisdictions.iter().any(|jurisdiction|
            row.jurisdiction == *jurisdiction || row.jurisdiction.strip_prefix(jurisdiction.as_str()).is_some_and(|rest| rest.starts_with('-'))))
    }
}

/// A citation matched by one or more registry rows.
#[derive(Clone, Debug)]
pub struct Named {
    pub span: Range<usize>,
    pub name: Range<usize>,
    pub rows: Vec<Row>,
    pub variations: Vec<Row>,
    pub groups: Vec<(String, Range<usize>)>,
    pub short_at: Option<usize>,
}

impl Named {
    pub fn group<'t>(&self, text: &'t str, name: &str) -> Option<&'t str> {
        self.groups.iter().find(|(key, _)| key == name).map(|(_, range)| &text[range.clone()])
    }
}

enum Shape {
    Slot {
        head: Option<CompiledRegex>, head_needs_digit: bool, head_ends_digit: bool,
        tail_starts_digit: bool, tail_allows_comma: bool, tail: CompiledRegex, short: Option<CompiledRegex>,
    },
    Whole { source: String, pattern: OnceLock<CompiledRegex> },
}

const TRIE_NONE: u32 = u32::MAX;
const TRIE_NODE_MASK: u32 = (1 << 29) - 1;
const TRIE_FLAG_SHIFT: u32 = 29;
const NODE_ALLOWS_NO_DIGIT_HEAD: u8 = 1;
const NODE_ALLOWS_NON_DIGIT_PREV: u8 = 2;

#[inline]
fn node_can_match(flags: u8, has_head_digit: bool, prev_is_digit: bool) -> bool {
    ((flags & NODE_ALLOWS_NO_DIGIT_HEAD) != 0 || has_head_digit)
        && ((flags & NODE_ALLOWS_NON_DIGIT_PREV) != 0 || prev_is_digit)
}

fn tail_starts_digit_str(tail: &str) -> bool {
    let t = tail.strip_prefix(",?").unwrap_or(tail).trim_start();
    t.starts_with(r"(?P<page>\d") || t.starts_with(r"(?P<page>[\d_") || t.starts_with(r"(?P<page>(?:\d")
}

fn shape_tail_starts_digit(shape_idx: usize) -> bool {
    DATA.shape(shape_idx).split_once(SLOT).is_some_and(|(_, tail)| tail_starts_digit_str(tail))
}

/// Return `(head_needs_digit, head_ends_digit)` for a shape's head before `SLOT`.
fn head_digit_reqs(head: &str) -> (bool, bool) {
    let mandatory_year = head.starts_with("(?P<year>") && {
        let (b, mut depth) = (head.as_bytes(), 0usize);
        (0..b.len()).find(|&i| {
            if i == 0 || b[i - 1] != b'\\' {
                depth = match b[i] { b'(' => depth + 1, b')' => depth - 1, _ => depth };
                return depth == 0 && b[i] == b')';
            }
            false
        }).is_some_and(|c| b.get(c + 1) != Some(&b'?'))
    };
    let needs = head.starts_with(DATA.conventions.volume) || mandatory_year
        || [r"\[(?P<year>", r"\((?P<year>", r"[\[(](?P<year>", r"[\[(](?P<volume>"].iter().any(|p| head.starts_with(p));
    (needs, head.strip_prefix(DATA.conventions.volume) == Some(" "))
}

fn shape_head_flags(shape_idx: usize) -> u8 {
    let Some((head, _)) = DATA.shape(shape_idx).split_once(SLOT) else {
        return NODE_ALLOWS_NO_DIGIT_HEAD | NODE_ALLOWS_NON_DIGIT_PREV;
    };
    let (needs, ends) = head_digit_reqs(head);
    (u8::from(!needs) * NODE_ALLOWS_NO_DIGIT_HEAD) | (u8::from(!ends) * NODE_ALLOWS_NON_DIGIT_PREV)
}

#[derive(Clone, Copy)]
struct TrieNode { edge_start: u32, edge_len: u16, pat_start: u32, pat_len: u16, flags: u8 }

struct Index {
    names: Vec<String>,
    is_short: Vec<bool>,
    pat_flags: Vec<u8>,
    pat_tail_starts_digit: Vec<bool>,
    trie_root: [u32; 256],
    root_flags: [u8; 128],
    no_digit_allowed: [bool; 256],
    no_digit_extra: [u8; 4],
    no_digit_extra_len: u8,
    trie_root2: Box<[[u32; 52]; 52]>,
    trie_nodes: Vec<TrieNode>,
    trie_edge_keys: Vec<u8>,
    trie_edge_children: Vec<u32>,
    trie_pats: Vec<u32>,
    endings: Vec<Vec<String>>,
    marks: Vec<String>,
    by_shape: Vec<Vec<ShapeRows>>,
    shapes: Vec<Option<OnceLock<Shape>>>,
    whole: Vec<(usize, Vec<usize>)>,
    whole_ac: Option<AhoCorasick>,
    whole_owners: Vec<Vec<usize>>,
    whole_unscreened: Vec<usize>,
}

type ShapeRows = (usize, Vec<Row>, Vec<Row>);

static INDEXES: LazyLock<Mutex<HashMap<Selection, Arc<Index>>>> = LazyLock::new(Default::default);

fn index(selection: &Selection) -> Arc<Index> {
    let mut indexes = INDEXES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    indexes.entry(selection.clone()).or_insert_with(|| Arc::new(Index::new(selection))).clone()
}

impl Index {
    fn new(selection: &Selection) -> Self {
        let (mut positions, mut names, mut rows, mut endings, mut marks) =
            (HashMap::<String, usize>::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut shapes: Vec<Option<OnceLock<Shape>>> = (0..DATA.shapes.len()).map(|_| None).collect();
        let mut whole: HashMap<usize, Vec<usize>> = HashMap::new();
        for at in 0..DATA.rows.len() {
            let row = DATA.row(at);
            if !selection.selects(&row) { continue; }
            for shape in DATA.row_shapes(at) {
                if !DATA.shape(shape).contains(SLOT) { whole.entry(shape).or_default().push(at); }
                shapes[shape].get_or_insert_with(OnceLock::new);
            }
            if DATA.row_shapes(at).all(|s| !DATA.shape(s).contains(SLOT)) { continue; }
            let surfaces = std::iter::once((row.edition, true)).chain(DATA.row_variations(at).map(|v| (v, false)));
            for (surface, exact) in surfaces {
                let name = compact(surface);
                if name.is_empty() { continue; }
                let pos = *positions.entry(name.clone()).or_insert_with(|| {
                    names.push(name);
                    rows.push(Vec::new());
                    endings.push(Vec::new());
                    marks.push(String::new());
                    rows.len() - 1
                });
                if !rows[pos].contains(&(at, exact)) { rows[pos].push((at, exact)); }
                let inner = surface.trim().trim_matches(|c: char| !c.is_alphanumeric());
                for ch in inner.chars().filter(|c| !c.is_alphanumeric() && !c.is_whitespace() && *c != '.') {
                    if !marks[pos].contains(ch) { marks[pos].push(ch); }
                }
                let e = surface.trim_end().trim_end_matches(['.', ')', ']']);
                let end = e[e.trim_end_matches(|c: char| !c.is_alphanumeric()).len()..].trim();
                if !end.is_empty() && !endings[pos].iter().any(|k| k == end) { endings[pos].push(end.to_owned()); }
            }
        }
        let is_short: Vec<bool> = names.iter().map(|n| n.chars().count() <= 3).collect();
        #[derive(Default)]
        struct BuildNode { edges: Vec<(u8, u32)>, pats: Vec<u32> }
        let (mut trie_root, mut build_nodes) = ([TRIE_NONE; 256], Vec::<BuildNode>::with_capacity(names.len() * 2));
        fn insert_edge(nodes: &mut Vec<BuildNode>, cur: u32, key: u8) -> u32 {
            if let Some(&(_, c)) = nodes[cur as usize].edges.iter().find(|&&(k, _)| k == key) { return c; }
            nodes.push(BuildNode::default());
            let c = nodes.len() as u32 - 1;
            nodes[cur as usize].edges.push((key, c));
            c
        }
        for (pos, name) in names.iter().enumerate() {
            let b = name.as_bytes();
            if b.is_empty() { continue; }
            if trie_root[b[0] as usize] == TRIE_NONE {
                build_nodes.push(BuildNode::default());
                trie_root[b[0] as usize] = build_nodes.len() as u32 - 1;
            }
            let root = trie_root[b[0] as usize];
            if b.len() == 1 { build_nodes[root as usize].pats.push(pos as u32); continue; }
            let keys1 = if !is_short[pos] && b[1].is_ascii_alphabetic() {
                [Some(b[1].to_ascii_lowercase()), Some(b[1].to_ascii_uppercase())]
            } else { [Some(b[1]), None] };
            for k1 in keys1.into_iter().flatten() {
                let cur = b[2..].iter().fold(insert_edge(&mut build_nodes, root, k1),
                    |c, &byte| insert_edge(&mut build_nodes, c, byte.to_ascii_lowercase()));
                build_nodes[cur as usize].pats.push(pos as u32);
            }
        }
        let (mut trie_nodes, mut trie_edge_keys, mut trie_edge_children, mut trie_pats) =
            (Vec::with_capacity(build_nodes.len()), Vec::new(), Vec::new(), Vec::new());
        for mut bn in build_nodes {
            bn.edges.sort_unstable_by_key(|&(k, _)| k);
            let (edge_start, edge_len) = (trie_edge_keys.len() as u32, bn.edges.len() as u16);
            trie_edge_keys.extend(bn.edges.iter().map(|&(k, _)| k));
            trie_edge_children.extend(bn.edges.iter().map(|&(_, c)| c));
            let (pat_start, pat_len) = (trie_pats.len() as u32, bn.pats.len() as u16);
            trie_pats.extend(bn.pats);
            trie_nodes.push(TrieNode { edge_start, edge_len, pat_start, pat_len, flags: 0 });
        }
        let by_shape: Vec<Vec<ShapeRows>> = rows.iter().map(|named| {
            let mut groups: Vec<ShapeRows> = Vec::new();
            for &(at, exact) in named {
                let row = DATA.row(at);
                for shape in DATA.row_shapes(at) {
                    let pos = groups.iter().position(|(o, _, _)| *o == shape).unwrap_or_else(|| {
                        groups.push((shape, Vec::new(), Vec::new()));
                        groups.len() - 1
                    });
                    if exact { groups[pos].1.push(row) } else { groups[pos].2.push(row) }
                }
            }
            groups
        }).collect();
        let pat_flags: Vec<u8> = by_shape.iter()
            .map(|ss| ss.iter().fold(0u8, |acc, &(s, _, _)| acc | shape_head_flags(s))).collect();
        let pat_tail_starts_digit: Vec<bool> = by_shape.iter()
            .map(|ss| !ss.is_empty() && ss.iter().all(|&(s, _, _)| shape_tail_starts_digit(s))).collect();
        for idx in (0..trie_nodes.len()).rev() {
            let n = trie_nodes[idx];
            let mut flags = trie_pats[n.pat_start as usize..n.pat_start as usize + n.pat_len as usize].iter()
                .fold(0u8, |acc, &p| acc | pat_flags[p as usize]);
            flags = trie_edge_children[n.edge_start as usize..n.edge_start as usize + n.edge_len as usize].iter()
                .fold(flags, |acc, &c| acc | trie_nodes[c as usize].flags);
            trie_nodes[idx].flags = flags;
        }
        let (mut root_flags, mut no_digit_allowed) = ([0u8; 128], [false; 256]);
        for b in (b'0'..=b'9').chain(128..=255) { no_digit_allowed[b as usize] = true; }
        for (b, slot) in root_flags.iter_mut().enumerate() {
            if trie_root[b] == TRIE_NONE { continue; }
            *slot = trie_nodes[trie_root[b] as usize].flags;
            if (*slot & NODE_ALLOWS_NO_DIGIT_HEAD) != 0 { no_digit_allowed[b] = true; }
        }
        let (mut no_digit_extra, mut no_digit_extra_len) = ([0u8; 4], 0u8);
        for b in (0u8..128u8).filter(|&b| no_digit_allowed[b as usize] && !b.is_ascii_digit() && !b.is_ascii_uppercase()) {
            if (no_digit_extra_len as usize) >= no_digit_extra.len() { no_digit_extra_len = 5; break; }
            no_digit_extra[no_digit_extra_len as usize] = b;
            no_digit_extra_len += 1;
        }
        assert!(trie_nodes.len() < (TRIE_NODE_MASK as usize));
        let mut trie_root2 = Box::new([[TRIE_NONE; 52]; 52]);
        for (row, b0) in (b'A'..=b'Z').chain(b'a'..=b'z').enumerate() {
            let n1 = trie_root[b0 as usize];
            if n1 == TRIE_NONE { continue; }
            for (col, b1) in (b'A'..=b'Z').chain(b'a'..=b'z').enumerate() {
                let node = trie_step(&trie_nodes, &trie_edge_keys, &trie_edge_children, n1, b1);
                if node != TRIE_NONE {
                    trie_root2[row][col] = (node & TRIE_NODE_MASK) | ((trie_nodes[node as usize].flags as u32) << TRIE_FLAG_SHIFT);
                }
            }
        }
        let mut whole: Vec<_> = whole.into_iter().collect();
        whole.sort();
        let (mut lit_map, mut whole_unscreened) = (std::collections::BTreeMap::<&'static str, Vec<usize>>::new(), Vec::new());
        for (w_idx, &(shape, _)) in whole.iter().enumerate() {
            let Some(lits) = DATA.whole_literals(shape) else { whole_unscreened.push(w_idx); continue };
            for lit in lits {
                let e = lit_map.entry(lit).or_default();
                if !e.contains(&w_idx) { e.push(w_idx); }
            }
        }
        let whole_owners: Vec<Vec<usize>> = lit_map.values().cloned().collect();
        let whole_ac = (!lit_map.is_empty()).then(|| crate::prefilter::dfa_ac(false, lit_map.keys().copied()));
        Self {
            names, is_short, pat_flags, pat_tail_starts_digit, trie_root, root_flags, no_digit_allowed,
            no_digit_extra, no_digit_extra_len, trie_root2, trie_nodes, trie_edge_keys, trie_edge_children,
            trie_pats, endings, marks, by_shape, shapes, whole, whole_ac, whole_owners, whole_unscreened,
        }
    }
}

/// A shape in reporters-db's dialect as a reading reads it: loosely spaced ([`legal_grammar::spaced`]).
fn compile(index: usize, selection: &Selection) -> Shape {
    let shape = DATA.shape(index);
    let Some((head, tail)) = shape.split_once(SLOT) else {
        let pattern = legal_grammar::spaced(shape);
        return Shape::Whole {
            source: format!(r"(?:^|[^A-Za-z0-9])(?P<__core>{pattern})(?:[^A-Za-z0-9]|$)"),
            pattern: OnceLock::new(),
        };
    };
    // A citation by volume that states no year of its own may follow the year its writer gives, and its volume may
    // carry an issue.
    let conventions = &DATA.conventions;
    let (_, head_ends_digit) = head_digit_reqs(head);
    let head_needs_digit = head.starts_with(conventions.volume);
    let (tail_allows_comma, tail_starts_digit) = (tail.starts_with(",?"), tail_starts_digit_str(tail));
    let mut head = head.to_owned();
    if let Some(rest) = head.strip_prefix(conventions.volume) {
        head = format!("{}{}{rest}", conventions.volume, conventions.issue);
        if !head.contains("(?P<year") { head = format!("(?:{})?{head}", conventions.year_before); }
    }
    let (head, tail) = (legal_grammar::spaced(&head), legal_grammar::spaced(tail));
    // Eyecite's short form: "at" (and "p.", "page") before the page.
    let short_tail = tail.replace("(?P<page>", r"(?P<__short_at>at)\s?(?:p(?:\.|age)?)? (?P<page>");
    let tail_of = |tail: &str| CompiledRegex::from_python(&format!(r"^(?P<__tail>{tail})(?:[^A-Za-z0-9]|$)"));
    Shape::Slot {
        // Compile without lookahead when possible; boundary is verified in `read_name`.
        head: (!head.is_empty()).then(|| CompiledRegex::from_python(&format!(r"(?:^|[^A-Za-z0-9])(?P<__head>{head})$"))),
        head_needs_digit, head_ends_digit, tail_starts_digit, tail_allows_comma,
        short: (selection.short && short_tail != tail).then(|| tail_of(&short_tail)),
        tail: tail_of(&tail),
    }
}

/// Compact `text` to alphanumerics (build-time only in `Index::new`).
fn compact(text: &str) -> String { text.chars().filter(|c| c.is_alphanumeric()).collect() }

/// Extend a matched name across closing periods and matched brackets.
fn name_end(text: &str, start: usize, mut end: usize) -> usize {
    loop {
        let rest = &text[end..];
        let trimmed = if rest.as_bytes().first().is_some_and(|&b| b < 0x80 && !b.is_ascii_whitespace()) {
            rest
        } else { rest.trim_start() };
        let space = rest.len() - trimmed.len();
        let open = |opening: u8, closing: u8| text[start..end].bytes()
            .fold(0isize, |d, b| d + isize::from(b == opening) - isize::from(b == closing)) > 0;
        match trimmed.as_bytes().first() {
            Some(b'.') => end += space + 1,
            Some(b')') if open(b'(', b')') => end += space + 1,
            Some(b']') if open(b'[', b']') => end += space + 1,
            _ => return end,
        }
    }
}

#[inline]
fn starts_with_roman_numeral(bytes: &[u8]) -> bool {
    let len = bytes.iter().take(9).take_while(|&&b| matches!(
        b,
        b'i' | b'v' | b'x' | b'l' | b'c' | b'd' | b'm'
            | b'I' | b'V' | b'X' | b'L' | b'C' | b'D' | b'M'
    )).count();
    (1..=8).contains(&len) && !bytes.get(len).is_some_and(u8::is_ascii_alphanumeric)
}

fn arabic<S: AsRef<str>>(text: &str, groups: &[(S, Range<usize>)]) -> bool {
    groups.iter().filter(|(name, _)| name.as_ref() == "page")
        .all(|(_, page)| text[page.clone()].bytes().all(|b| b.is_ascii_digit() || b == b'_'))
}

/// Whether the alphanumeric characters of `span_str` match `name` in exact case.
#[inline]
fn compacted_eq(span_str: &str, name: &str) -> bool {
    if span_str.is_ascii() { return name.is_ascii() && span_str.bytes().filter(u8::is_ascii_alphanumeric).eq(name.bytes()); }
    span_str.chars().filter(|c| c.is_alphanumeric()).eq(name.chars())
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
    } else { keys.binary_search(&byte).map_or(TRIE_NONE, |idx| edge_children[start + idx]) }
}

/// Walk the flat name trie from `(cur_node, start, j)`, emitting every matching citation shape.
#[allow(clippy::too_many_arguments)]
#[inline]
fn walk_trie_from<'a>(
    text: &str, bytes: &[u8], index: &'a Index, selection: &Selection,
    start: usize, mut cur_node: u32, mut j: usize, mut depth1: bool,
    has_head_digit: bool, prev_is_digit: bool,
    tail_read: &mut Vec<(&'a str, Range<usize>)>, head_read: &mut Vec<(&'a str, Range<usize>)>,
    found: &mut Vec<Named>,
) {
    let (nodes, edge_keys, edge_children, pats, len) = (
        index.trie_nodes.as_slice(), index.trie_edge_keys.as_slice(),
        index.trie_edge_children.as_slice(), index.trie_pats.as_slice(), bytes.len());
    while cur_node != TRIE_NONE {
        let node = nodes[cur_node as usize];
        if !node_can_match(node.flags, has_head_digit, prev_is_digit) { break; }
        if node.pat_len > 0 && (j >= len || !bytes[j].is_ascii_alphabetic())
            && (selection.roman_pages || bytes[j..(j + 64).min(len)].iter().any(|&c| c.is_ascii_digit() || c == b'_'))
        {
            let (span_str, mut cached_end) = (&text[start..j], None);
            let span_ascii = span_str.is_ascii();
            let mut k = j;
            while k < len && matches!(bytes[k], b'.' | b')' | b']' | b',' | b' ' | b'\t' | b'\r' | b'\n') { k += 1; }
            let peek_blocks_digit_tail = selection.roman_pages && bytes.get(k).is_some_and(|&b| {
                b.is_ascii_alphabetic()
                    && !matches!(b.to_ascii_lowercase(), b'i' | b'v' | b'x' | b'l' | b'c' | b'd' | b'm' | b'a')});
            for &pat_u32 in &pats[node.pat_start as usize..node.pat_start as usize + node.pat_len as usize] {
                let pat_idx = pat_u32 as usize;
                if !node_can_match(index.pat_flags[pat_idx], has_head_digit, prev_is_digit) { continue; }
                if peek_blocks_digit_tail && index.pat_tail_starts_digit[pat_idx] && index.endings[pat_idx].is_empty() {
                    continue;
                }
                let cased = compacted_eq(span_str, &index.names[pat_idx]);
                if index.is_short[pat_idx] && !cased { continue; }
                let marks = &index.marks[pat_idx];
                let bad_mark = if span_ascii {
                    span_str.as_bytes().iter().any(|&c| !c.is_ascii_alphanumeric() && !c.is_ascii_whitespace()
                        && c != b'.' && !marks.as_bytes().contains(&c) && (!cased || matches!(c, b',' | b';')))
                } else {
                    span_str.chars().any(|c| !c.is_alphanumeric() && !c.is_whitespace()
                        && c != '.' && !marks.contains(c) && (!cased || matches!(c, ',' | ';')))
                };
                if bad_mark { continue; }
                let end = *cached_end.get_or_insert_with(|| name_end(text, start, j));
                let shapes = &index.by_shape[pat_idx];
                read_name(text, start..end, shapes, index, selection, has_head_digit, prev_is_digit, tail_read, head_read, found);
                for ending in &index.endings[pat_idx] {
                    if text[end..].starts_with(ending.as_str()) {
                        read_name(text, start..end + ending.len(), shapes, index, selection, has_head_digit, prev_is_digit, tail_read, head_read, found);
                    }
                }
            }
        }
        if node.edge_len == 0 { break; }
        loop {
            while j < len && bytes[j] < 0x80 && !bytes[j].is_ascii_alphanumeric() {
                if bytes[j] == b';' { cur_node = TRIE_NONE; break; }
                j += 1;
            }
            if cur_node == TRIE_NONE { break; }
            if j >= len { cur_node = TRIE_NONE; break; }
            let nb = bytes[j];
            if nb < 0x80 {
                let key = if depth1 { depth1 = false; nb } else { nb.to_ascii_lowercase() };
                cur_node = trie_step(nodes, edge_keys, edge_children, cur_node, key);
                j += 1;
                break;
            }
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

#[inline]
fn swar_no_digit_mask(chunk: u64, extra: &[u8; 4], extra_len: u8) -> u64 {
    let high = chunk & 0x8080_8080_8080_8080;
    let a = chunk & 0x7F7F_7F7F_7F7F_7F7F;
    let digits = !chunk & a.wrapping_add(0x5050_5050_5050_5050) & !a.wrapping_add(0x4646_4646_4646_4646);
    let upper = !chunk & a.wrapping_add(0x3F3F_3F3F_3F3F_3F3F) & !a.wrapping_add(0x2525_2525_2525_2525);
    let mut mask = high | digits | upper;
    if extra_len >= 1 {
        let x0 = chunk ^ (0x0101_0101_0101_0101u64 * extra[0] as u64);
        mask |= x0.wrapping_sub(0x0101_0101_0101_0101) & !x0;
    }
    if extra_len >= 2 {
        let x1 = chunk ^ (0x0101_0101_0101_0101u64 * extra[1] as u64);
        mask |= x1.wrapping_sub(0x0101_0101_0101_0101) & !x1;
    }
    mask & 0x8080_8080_8080_8080
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn advance_token(
    bytes: &[u8], len: usize, i: &mut usize, is_alpha: bool,
    prev_alpha: &mut bool, last_digit_pos: &mut usize, last_non_ws_is_digit: &mut bool, saw_weird: &mut bool,
) {
    *saw_weird = false;
    if is_alpha {
        *prev_alpha = true;
        *last_non_ws_is_digit = false;
        *i += 1;
        while *i < len && bytes[*i].is_ascii_alphabetic() { *i += 1; }
    } else {
        *prev_alpha = false;
        *last_digit_pos = *i;
        *last_non_ws_is_digit = true;
        *i += 1;
    }
}

fn scan_whole_shape(
    index: &Index, selection: &Selection, text: &str, w_idx: usize, ranges: &[Range<usize>], found: &mut Vec<Named>,
) {
    let (shape, rows) = &index.whole[w_idx];
    let Some(Shape::Whole { source, pattern }) = index.shapes[*shape].as_ref()
        .map(|held| held.get_or_init(|| compile(*shape, selection))) else { return };
    let pattern = pattern.get_or_init(|| CompiledRegex::from_python(source));
    for w in ranges {
        pattern.captures_iter_into(&text[w.start..w.end], w.start, |core, rep, read| {
            if !selection.roman_pages && !arabic(text, &read) { return; }
            let name = rep.unwrap_or_else(|| core.clone());
            found.push(Named {
                span: core, name, rows: rows.iter().map(|&at| DATA.row(at)).collect(),
                variations: Vec::new(), groups: read, short_at: None});
        });
    }
}

/// Every citation the selected rows name in `text`, overlapping ones resolved as [`resolve`] does.
pub fn find(text: &str, selection: &Selection) -> Vec<Named> {
    let index = index(selection);
    let mut found = Vec::new();
    let bytes = text.as_bytes();
    if !index.trie_nodes.is_empty() {
        let (len, root2) = (text.len(), &*index.trie_root2);
        let (mut tail_read, mut head_read) = (Vec::with_capacity(8), Vec::with_capacity(8));
        let (mut prev_alpha, mut i, mut last_digit_pos, mut last_non_ws_is_digit, mut saw_weird) =
            (false, 0usize, usize::MAX, false, false);
        while i < len {
            let b = bytes[i];
            if b < 0x80 {
                let has_head_digit = last_digit_pos != usize::MAX && i - last_digit_pos <= 32;
                if !has_head_digit && !last_non_ws_is_digit && !index.no_digit_allowed[b as usize] {
                    i += 1;
                    if index.no_digit_extra_len <= 2 {
                        let (extra, extra_len) = (&index.no_digit_extra, index.no_digit_extra_len);
                        while i + 8 <= len {
                            let mask = swar_no_digit_mask(u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap()), extra, extra_len);
                            if mask == 0 { i += 8; continue; }
                            i += (mask.trailing_zeros() >> 3) as usize;
                            if index.no_digit_allowed[bytes[i] as usize] { break; }
                            i += 1;
                        }
                    }
                    while i < len && !index.no_digit_allowed[bytes[i] as usize] { i += 1; }
                    if i >= len { break; }
                    let pb = bytes[i - 1];
                    (prev_alpha, last_non_ws_is_digit, saw_weird) = (pb.is_ascii_alphabetic(), false, pb == 0x0b || pb >= 0x80);
                    continue;
                }
                if !b.is_ascii_alphanumeric() {
                    prev_alpha = false;
                    while i < len && bytes[i] < 0x80 && !bytes[i].is_ascii_alphanumeric() {
                        let c = bytes[i];
                        if !c.is_ascii_whitespace() {
                            (last_non_ws_is_digit, saw_weird) = if c == 0x0b { (last_non_ws_is_digit, true) } else { (false, false) };
                        }
                        i += 1;
                    }
                    continue;
                }
                let is_alpha = b.is_ascii_alphabetic();
                let (first_node, root_fl) = (index.trie_root[b as usize], index.root_flags[b as usize]);
                if !prev_alpha && first_node != TRIE_NONE
                    && (has_head_digit || (root_fl & NODE_ALLOWS_NO_DIGIT_HEAD) != 0)
                    && (last_non_ws_is_digit || saw_weird || (root_fl & NODE_ALLOWS_NON_DIGIT_PREV) != 0)
                {
                    let (cur_node, node_flags, j, depth1) = if is_alpha && i + 1 < len && bytes[i + 1].is_ascii_alphabetic() {
                        let idx_az = |c: u8| if c <= b'Z' { (c - b'A') as usize } else { 26 + (c - b'a') as usize };
                        let entry = root2[idx_az(b)][idx_az(bytes[i + 1])];
                        if entry == TRIE_NONE { (TRIE_NONE, 0, i + 2, false) }
                        else { (entry & TRIE_NODE_MASK, (entry >> TRIE_FLAG_SHIFT) as u8, i + 2, false) }
                    } else { (first_node, root_fl, i + 1, true) };
                    if cur_node != TRIE_NONE {
                        let prev_is_digit = if !saw_weird { last_non_ws_is_digit }
                            else { text[..i].trim_end().as_bytes().last().is_some_and(u8::is_ascii_digit) };
                        if node_can_match(node_flags, has_head_digit, prev_is_digit) {
                            walk_trie_from(text, bytes, &index, selection, i, cur_node, j, depth1,
                                has_head_digit, prev_is_digit, &mut tail_read, &mut head_read, &mut found);
                        }
                    }
                }
                advance_token(bytes, len, &mut i, is_alpha, &mut prev_alpha, &mut last_digit_pos, &mut last_non_ws_is_digit, &mut saw_weird);
                continue;
            }
            if !prev_alpha && index.trie_root[b as usize] != TRIE_NONE && text.is_char_boundary(i) {
                let mut cur_node = index.trie_root[b as usize];
                let ch = text[i..].chars().next().unwrap();
                if ch.is_alphanumeric() {
                    let clen = ch.len_utf8();
                    for &cb in &bytes[i + 1..i + clen] {
                        cur_node = trie_step(&index.trie_nodes, &index.trie_edge_keys, &index.trie_edge_children, cur_node, cb.to_ascii_lowercase());
                        if cur_node == TRIE_NONE { break; }
                    }
                    let has_head_digit = last_digit_pos != usize::MAX && i - last_digit_pos <= 32;
                    let prev_is_digit = text[..i].trim_end().as_bytes().last().is_some_and(u8::is_ascii_digit);
                    if cur_node != TRIE_NONE && node_can_match(index.trie_nodes[cur_node as usize].flags, has_head_digit, prev_is_digit) {
                        walk_trie_from(text, bytes, &index, selection, i, cur_node, i + clen, false,
                            has_head_digit, prev_is_digit, &mut tail_read, &mut head_read, &mut found);
                    }
                }
            }
            (prev_alpha, last_non_ws_is_digit, saw_weird, i) = (false, false, true, i + 1);
        }
    }
    if let Some(ac) = &index.whole_ac {
        let mut per_whole: Vec<Vec<Range<usize>>> = vec![Vec::new(); index.whole.len()];
        let mut hit_wholes: Vec<usize> = Vec::new();
        for m in ac.find_overlapping_iter(text) {
            let mut ws = crate::text::window_start(text, m.start(), 192);
            while ws > 0 && (!text.is_char_boundary(ws) || bytes[ws - 1].is_ascii_alphanumeric()) { ws -= 1; }
            let mut we = crate::text::window_end(text, m.end(), 192);
            while we < bytes.len() && (!text.is_char_boundary(we) || bytes[we].is_ascii_alphanumeric()) { we += 1; }
            for &w_idx in &index.whole_owners[m.pattern().as_usize()] {
                let windows = &mut per_whole[w_idx];
                if windows.is_empty() { hit_wholes.push(w_idx); }
                if let Some(last) = windows.last_mut().filter(|w| ws <= w.end) {
                    last.start = last.start.min(ws);
                    last.end = last.end.max(we);
                } else { windows.push(ws..we); }
            }
        }
        for w_idx in hit_wholes { scan_whole_shape(&index, selection, text, w_idx, &per_whole[w_idx], &mut found); }
    }
    let full_range = [0..text.len()];
    for &w_idx in &index.whole_unscreened { scan_whole_shape(&index, selection, text, w_idx, &full_range, &mut found); }
    resolve(found, text)
}

use crate::text::skip_ascii_ws_back;

#[inline]
fn fast_plain_volume_head(text: &str, name_start: usize) -> Option<(usize, Range<usize>)> {
    let bytes = text.as_bytes();
    let mut p = skip_ascii_ws_back(bytes, name_start);
    if p == name_start { return None; }
    let vol_end = p;
    while p > 0 && bytes[p - 1].is_ascii_digit() { p -= 1; }
    let vol_start = p;
    if vol_start == vol_end || bytes[vol_start] == b'0' { return None; }
    if vol_start == 0 { return Some((0, vol_start..vol_end)); }
    let pb = bytes[vol_start - 1];
    if pb >= 0x80 || pb.is_ascii_alphanumeric() || matches!(pb, b':' | b']' | b')') { return None; }
    let pre_ws = skip_ascii_ws_back(bytes, vol_start);
    if pre_ws > 0 {
        let b_pre = bytes[pre_ws - 1];
        if b_pre >= 0x80 || matches!(b_pre, b']' | b')')
            || (matches!(b_pre, b',' | b'.') && pre_ws >= 2 && bytes[pre_ws - 2] == b')')
        { return None; }
    }
    Some((vol_start, vol_start..vol_end))
}

#[inline]
fn match_slot_head<'a>(
    text: &str, name_start: usize, win: usize, head: &'a CompiledRegex, head_read: &mut Vec<(&'a str, Range<usize>)>,
) -> Option<usize> {
    let window_start_pos = crate::text::window_start(text, name_start, win);
    let head_slice = &text[window_start_pos..name_start];
    // Support footnote-digit immediately before bracketed year (`1[1942] 1 D.L.R. 81`).
    let (matched_range, _) = head.capture_into(head_slice, window_start_pos, head_read, "__head").or_else(|| {
        head_read.clear();
        let bp = head_slice.rfind(['[', '(']).filter(|&bp| bp > 0 && head_slice.as_bytes()[bp - 1].is_ascii_digit())?;
        head.capture_into(&head_slice[bp..], window_start_pos + bp, head_read, "__head")
            .map(|(r, s)| (bp + r.start..bp + r.end, s))
    })?;
    if matched_range.start == 0 && text[..window_start_pos].ends_with(|c: char| c.is_ascii_alphanumeric()) { return None; }
    Some(window_start_pos + matched_range.start)
}

/// The citations each shape of a name's rows reads around it.
#[allow(clippy::too_many_arguments)]
fn read_name<'a>(text: &str, name: Range<usize>, by_shape: &[(usize, Vec<Row>, Vec<Row>)], index: &'a Index,
    selection: &Selection, has_head_digit: bool, prev_is_digit: bool,
    tail_read: &mut Vec<(&'a str, Range<usize>)>, head_read: &mut Vec<(&'a str, Range<usize>)>, found: &mut Vec<Named>) {
    let tail_slice = &text[name.end..crate::text::window_end(text, name.end, 128)];
    if !selection.roman_pages && !tail_slice.as_bytes()[..tail_slice.len().min(48)].iter().any(|&b| b.is_ascii_digit() || b == b'_') {
        return;
    }
    let mut rest_cache: Option<(usize, Option<String>)> = None;
    let mut has_short_at_cache: Option<bool> = None;
    for (shape, rows, variations) in by_shape {
        let Some(Shape::Slot { head, head_needs_digit, head_ends_digit, tail_starts_digit, tail_allows_comma, tail, short }) =
            index.shapes[*shape].as_ref().map(|held| held.get_or_init(|| compile(*shape, selection)))
        else { continue };
        if (head.is_none() && text[..name.start].ends_with(|c: char| c.is_ascii_alphanumeric()))
            || (*head_ends_digit && !prev_is_digit) || (*head_needs_digit && !has_head_digit)
        { continue; }
        let (shift, padded) = rest_cache.get_or_insert_with(|| {
            let joined = text[..name.end].ends_with('.')
                && tail_slice.as_bytes().get(..2).is_some_and(|b| b[0].is_ascii_digit() && b[1].is_ascii_digit())
                && text[name.clone()].chars().filter(|c| c.is_alphanumeric()).count() >= 2;
            (usize::from(joined), joined.then(|| format!(" {tail_slice}")))});
        let (shift, rest) = (*shift, padded.as_deref().unwrap_or(tail_slice));
        let has_short_at = |cache: &mut Option<bool>| {
            *cache.get_or_insert_with(|| rest.len() >= 4 && rest.as_bytes()[..rest.len().min(48)].windows(2).any(|w| w == b"at"))
        };
        let mut try_re = |re: &'a CompiledRegex| {
            tail_read.clear();
            re.capture_into(rest, name.end - shift, tail_read, "__tail")
        };
        let matched_tail = if *tail_starts_digit {
            let rest_trimmed = rest.trim_start();
            let rest_after_ws = rest_trimmed.as_bytes();
            let after = if *tail_allows_comma {
                rest_trimmed.strip_prefix(',').map_or(rest_after_ws, |s| s.trim_start().as_bytes())
            } else {
                rest_after_ws
            };
            let hit = if after.first().is_some_and(|&b| b.is_ascii_digit() || b == b'_')
                || (selection.roman_pages && (after.first().is_none_or(|b| !b.is_ascii_alphanumeric()) || starts_with_roman_numeral(after)))
            {
                try_re(tail)
            } else { None };
            hit.or_else(|| {
                (after.starts_with(b"at") && has_short_at(&mut has_short_at_cache)).then(|| try_re(short.as_ref()?)).flatten()
            })
        } else {
            try_re(tail).or_else(|| {
                has_short_at(&mut has_short_at_cache).then(|| try_re(short.as_ref()?)).flatten()
            })
        };
        let Some((tail_range, short_at_rel)) = matched_tail else { continue };
        if !selection.roman_pages && !arabic(text, tail_read) { continue; }
        head_read.clear();
        let start = match head {
            None => name.start,
            Some(head) => match (*head_ends_digit).then(|| fast_plain_volume_head(text, name.start)).flatten() {
                Some((s, vol)) => { head_read.push(("volume", vol)); s }
                None => {
                    let win = if *head_ends_digit { 48 } else { HEAD_WINDOW };
                    let Some(s) = match_slot_head(text, name.start, win, head, head_read) else { continue };
                    s
                }
            },
        };
        if !selection.roman_pages && !arabic(text, head_read) { continue; }
        let mut read = Vec::with_capacity(head_read.len() + tail_read.len() + 1);
        read.extend(head_read.iter().map(|(k, r)| ((*k).to_owned(), r.clone())));
        read.extend(tail_read.iter().map(|(k, r)| ((*k).to_owned(), r.clone())));
        read.push(("reporter".to_owned(), name.clone()));
        let end = name.end + tail_range.end - shift;
        let short_at = short_at_rel.map(|at| name.end + at - shift - start);
        found.push(Named { span: start..end, name: name.clone(), rows: rows.clone(), variations: variations.clone(), groups: read, short_at });
    }
}

/// Merge identical extents and resolve overlaps (yielding digit-only shared tails or keeping longer).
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

pub(crate) fn warm() {
    let selection = Selection::default();
    let index = index(&selection);
    for (shape, slot) in index.shapes.iter().enumerate() {
        if let Some(held) = slot {
            if let Shape::Whole { source, pattern, .. } = held.get_or_init(|| compile(shape, &selection)) {
                pattern.get_or_init(|| CompiledRegex::from_python(source));
            }
        }
    }
}
