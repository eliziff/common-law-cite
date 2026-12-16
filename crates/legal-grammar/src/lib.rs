// The citation engine's data (legal-citations-data): its tests run the grammar.
#[cfg(test)]
use legal_citations_data as _;
use fancy_regex::{Regex as FancyRegex, RegexBuilder};
use regex::{Regex, RegexBuilder as LinearRegexBuilder};
use regex_automata::nfa::thompson::{self, backtrack::{self, BoundedBacktracker}, pikevm::{self, PikeVM}, WhichCaptures};
use regex_automata::util::{captures::Captures, pool::Pool, primitives::PatternID};
use regex_automata::{hybrid, Input};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock};

mod grammar_word;
mod literals;
pub use literals::LiteralBranch;
pub mod table;

use grammar_word::SOURCE_WORD;

#[derive(Clone, Debug)]
pub enum Error {
    Message(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Message(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
pub type CompiledGrammar = FancyRegex;
/// The named-group captures of a [`CompiledGrammar`] match.
pub type GrammarCaptures<'t> = fancy_regex::Captures<'t, str>;
pub type CompiledEcmascriptGrammar = Regex;

pub struct AsciiBoundedGrammar {
    regex: Regex,
}

impl AsciiBoundedGrammar {
    /// Read the named fields of a previously isolated core.
    pub fn captures<'t>(&self, core: &'t str) -> Option<regex::Captures<'t>> {
        self.regex.captures(core).filter(|c| c.name("__legal_grammar_span").is_some_and(|m| m.range() == (0..core.len())))
    }

    /// Keep the boundary outside the core. Adjacent matches can share a delimiter.
    pub fn matches<'t>(&'t self, text: &'t str) -> impl Iterator<Item = (Range<usize>, regex::Captures<'t>)> + 't {
        let mut cursor = 0;
        std::iter::from_fn(move || {
            let captures = self.regex.captures_at(text, cursor)?;
            let span = captures.name("__legal_grammar_span").expect("bounded grammar span").range();
            cursor = span.end;
            Some((span, captures))
        })
    }
}

pub const ENTRY_WIDTH: usize = 19;
pub const GRAMMAR_CORPUS_FORMAT: &str = "legal-grammar-corpus:v1";

extern "Rust" {
    /// Defined by legal-citations-data, which every program running the engine links (its src/lib.rs).
    fn __legal_citations_data(name: &str) -> Option<&'static [u8]>;
}

/// An embedded data file if compiled into `legal-citations-data`.
pub fn try_data(name: &str) -> Option<&'static [u8]> {
    // SAFETY: the symbol is defined once, by legal-citations-data, with this signature; a program without it fails to link.
    unsafe { __legal_citations_data(name) }
}

/// One of the engine's data files by name ("grammar-corpus.bin", "aliases.bin", ...), as
/// legal-citations-data holds them. Its data is not this crate's, so an edit to it recompiles no crate of the engine.
pub fn data(name: &str) -> &'static [u8] {
    try_data(name).unwrap_or_else(|| panic!("legal-citations-data holds no {name}"))
}

/// SHA-256 hex digest of the compiled grammar corpus, computed at build time.
pub fn grammar_corpus_sha256() -> &'static str {
    static DIGEST: OnceLock<&'static str> = OnceLock::new();
    DIGEST.get_or_init(|| {
        let blob = table::Blob::new(data("grammar-corpus.bin"));
        let strings = blob.strings(0);
        let meta = blob.words(2);
        strings.get(meta.get(1))
    })
}
pub const SOURCE_WHITESPACE: &str = concat!(
    r" \t\n\r\f\v\x1c-\x1f\x85\u00a0\u1680",
    r"\u2000-\u200a\u2028\u2029\u202f\u205f\u3000"
);
pub const ECMASCRIPT_WHITESPACE: &str = concat!(
    r" \t\n\r\f\v\u00a0\u1680\u2000-\u200a",
    r"\u2028\u2029\u202f\u205f\u3000\ufeff"
);
pub const ECMASCRIPT_WORD: &str = "0-9A-Z_a-z";

/// One input of an entry's evidence and the groups it matches with (none for an input it must not match).
#[derive(Debug, Clone, Default)]
pub struct CanonicalRules {
    pub lowercase: Vec<String>,
    pub strip: HashMap<String, String>,
    pub map: HashMap<String, HashMap<String, String>>,
}

#[derive(Debug, Clone, Default)]
pub struct GrammarEntry {
    pub id: String,
    pub pattern: String,
    pub flags: String,
    /// A frozen Rust regex: retain its native Unicode classes and boundaries.
    pub rust: bool,
    /// The rules (lowercase, strip, map) that give its named groups' values their canonical form ([`canonical_group`]).
    canonical: CanonicalRules,
    /// What the finder reads it as, where it is a citation form of its own beside the primary grammars.
    pub source: Option<SourceForm>,
}

/// Prefix requirement enforced before a citation form anchor is kept.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PrefixGuard {
    #[default]
    None,
    Authored,
    Quoted,
    Work,
}

/// A citation form: the authority it cites (`journal`, `parliamentary_paper`, ...), the reason the finder
/// gives for it, the citation guides that prescribe it (every guide's form where it names none), whether it is read
/// in the linear dialect rather than the backtracking one, whether it belongs to the relaxed manuscript schema, and
/// any required preceding work prefix.
#[derive(Debug, Clone, Default)]
pub struct SourceForm {
    pub authority: String,
    pub reason: String,
    pub guides: Vec<String>,
    /// An empty list means the form is independent of jurisdiction.
    pub jurisdictions: Vec<String>,
    /// The reader uses named fields in addition to the whole matched span.
    pub captures: bool,
    pub linear: bool,
    pub relaxed: bool,
    pub prefix: PrefixGuard,
}

/// An entry of no table, compiled from its pattern alone.
fn bare_entry(id: &str, pattern: &str, flags: &str) -> GrammarEntry {
    GrammarEntry { id: id.to_owned(), pattern: pattern.to_owned(), flags: flags.to_owned(), ..GrammarEntry::default() }
}

#[derive(Debug, Clone)]
pub struct TableEntry {
    pub entry: GrammarEntry,
    pub defs: Arc<HashMap<String, String>>,
}

fn load_static_tables() -> std::result::Result<BTreeMap<String, TableEntry>, String> {
    let blob = table::Blob::new(data("grammar-corpus.bin"));
    let strings = blob.strings(0);
    let meta = blob.words(2);
    let format = strings.get(meta.get(0));
    if format != GRAMMAR_CORPUS_FORMAT {
        return Err(format!("unexpected grammar corpus format {:?}", format));
    }
    let table_rows = blob.rows(3, 3);
    let def_rows = blob.rows(4, 2);
    let entry_rows = blob.rows(5, ENTRY_WIDTH);
    let str_pool = blob.words(6);
    let strip_pool = blob.rows(7, 2);
    let map_pool = blob.rows(8, 3);

    let table_defs: Vec<Arc<HashMap<String, String>>> = (0..table_rows.len())
        .map(|row| {
            let start = table_rows.get(row, 1) as usize;
            let len = table_rows.get(row, 2) as usize;
            let mut defs = HashMap::with_capacity(len);
            for d in start..start + len {
                defs.insert(
                    strings.get(def_rows.get(d, 0)).to_owned(),
                    strings.get(def_rows.get(d, 1)).to_owned(),
                );
            }
            Arc::new(defs)
        })
        .collect();

    let mut result = BTreeMap::new();
    for row in 0..entry_rows.len() {
        let id = strings.get(entry_rows.get(row, 0)).to_owned();
        let table_idx = entry_rows.get(row, 1) as usize;
        let pattern = strings.get(entry_rows.get(row, 2)).to_owned();
        let flags = strings.get(entry_rows.get(row, 3)).to_owned();
        let rust = entry_rows.get(row, 4) != 0;
        let has_source = entry_rows.get(row, 5) != 0;
        let source_flags = entry_rows.get(row, 10);
        let source = has_source.then(|| SourceForm {
            authority: strings.get(entry_rows.get(row, 6)).to_owned(),
            reason: strings.get(entry_rows.get(row, 7)).to_owned(),
            guides: str_pool
                .run(entry_rows.get(row, 8), entry_rows.get(row, 9))
                .map(|sid| strings.get(sid).to_owned())
                .collect(),
            jurisdictions: str_pool
                .run(entry_rows.get(row, 17), entry_rows.get(row, 18))
                .map(|sid| strings.get(sid).to_owned())
                .collect(),
            captures: (source_flags & 16) != 0,
            linear: (source_flags & 1) != 0,
            relaxed: (source_flags & 2) != 0,
            prefix: match (source_flags >> 2) & 3 {
                1 => PrefixGuard::Authored,
                2 => PrefixGuard::Quoted,
                3 => PrefixGuard::Work,
                _ => PrefixGuard::None,
            },
        });
        let lowercase = str_pool
            .run(entry_rows.get(row, 11), entry_rows.get(row, 12))
            .map(|sid| strings.get(sid).to_owned())
            .collect();
        let strip_start = entry_rows.get(row, 13) as usize;
        let strip_len = entry_rows.get(row, 14) as usize;
        let mut strip = HashMap::with_capacity(strip_len);
        for s in strip_start..strip_start + strip_len {
            strip.insert(
                strings.get(strip_pool.get(s, 0)).to_owned(),
                strings.get(strip_pool.get(s, 1)).to_owned(),
            );
        }
        let map_start = entry_rows.get(row, 15) as usize;
        let map_len = entry_rows.get(row, 16) as usize;
        let mut map: HashMap<String, HashMap<String, String>> = HashMap::new();
        for m in map_start..map_start + map_len {
            map.entry(strings.get(map_pool.get(m, 0)).to_owned())
                .or_default()
                .insert(
                    strings.get(map_pool.get(m, 1)).to_owned(),
                    strings.get(map_pool.get(m, 2)).to_owned(),
                );
        }
        let entry = GrammarEntry {
            id: id.clone(),
            pattern,
            flags,
            rust,
            canonical: CanonicalRules { lowercase, strip, map },
            source,
        };
        if result
            .insert(
                id.clone(),
                TableEntry {
                    entry,
                    defs: Arc::clone(&table_defs[table_idx]),
                },
            )
            .is_some()
        {
            return Err(format!("duplicate grammar entry id {id:?}"));
        }
    }
    Ok(result)
}

pub fn load_tables() -> Result<&'static BTreeMap<String, TableEntry>> {
    static TABLES: OnceLock<std::result::Result<BTreeMap<String, TableEntry>, String>> =
        OnceLock::new();
    TABLES
        .get_or_init(load_static_tables)
        .as_ref()
        .map_err(|message| Error::Message(message.clone()))
}

fn def_reference() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"\{\{([A-Za-z_][A-Za-z0-9_]*)\}\}").unwrap())
}

pub fn expand_pattern(source: &str, defs: &HashMap<String, String>) -> Result<String> {
    if !source.contains("{{") {
        return Ok(source.to_owned());
    }
    let mut output = source.to_owned();
    for _ in 0..11 {
        let mut cursor = 0;
        let mut next: Option<String> = None;
        for captures in def_reference().captures_iter(&output) {
            let matched = captures.get(0).expect("whole def reference");
            let name = captures.get(1).expect("def name").as_str();
            let replacement = defs.get(name).ok_or_else(|| {
                Error::Message(format!("grammar def {{{{{name}}}}} is not defined"))
            })?;
            let buf = next.get_or_insert_with(|| String::with_capacity(output.len()));
            buf.push_str(&output[cursor..matched.start()]);
            buf.push_str(replacement);
            cursor = matched.end();
        }
        let Some(mut next) = next else {
            return Ok(output);
        };
        next.push_str(&output[cursor..]);
        if next == output {
            return Ok(output);
        }
        output = next;
    }
    Err(Error::Message(
        "grammar defs reference each other in a cycle".to_owned(),
    ))
}

fn push_word_boundary(output: &mut String, word: &str) {
    output.push_str("(?:(?<![");
    output.push_str(word);
    output.push_str("])(?=[");
    output.push_str(word);
    output.push_str("])|(?<=[");
    output.push_str(word);
    output.push_str("])(?![");
    output.push_str(word);
    output.push_str("]))");
}

#[cfg(test)]
fn word_boundary() -> &'static str {
    static VALUE: OnceLock<String> = OnceLock::new();
    VALUE.get_or_init(|| {
        let mut s = String::new();
        push_word_boundary(&mut s, SOURCE_WORD);
        s
    })
}

fn push_word_nonboundary(output: &mut String, word: &str) {
    output.push_str("(?:(?<=[");
    output.push_str(word);
    output.push_str("])(?=[");
    output.push_str(word);
    output.push_str("])|(?<![");
    output.push_str(word);
    output.push_str("])(?![");
    output.push_str(word);
    output.push_str("]))");
}

fn expand_portable_with_boundaries(
    source: &str,
    whitespace: &str,
    word: &str,
    digits: &str,
    fixed_boundaries: Option<(&str, &str)>,
) -> Result<String> {
    let bytes = source.as_bytes();
    let mut output = String::with_capacity(source.len());
    let mut in_class = false;
    let mut index = 0usize;
    let mut copy_from = 0usize;
    while index < bytes.len() {
        let b = bytes[index];
        if b == b'\\' && index + 1 < bytes.len() {
            let next = bytes[index + 1];
            if next < 0x80 {
                match next {
                    b's' | b'w' | b'd' => {
                        let fragment = match next {
                            b's' => whitespace,
                            b'w' => word,
                            _ => digits,
                        };
                        output.push_str(&source[copy_from..index]);
                        if !in_class { output.push('['); }
                        output.push_str(fragment);
                        if !in_class { output.push(']'); }
                        index += 2;
                        copy_from = index;
                        continue;
                    }
                    b'S' | b'W' | b'D' => {
                        if in_class {
                            return Err(Error::Message(format!(
                                "\\{} inside a character class cannot be expanded portably",
                                next as char
                            )));
                        }
                        output.push_str(&source[copy_from..index]);
                        let fragment = match next {
                            b'S' => whitespace,
                            b'W' => word,
                            _ => digits,
                        };
                        output.push_str("[^");
                        output.push_str(fragment);
                        output.push(']');
                        index += 2;
                        copy_from = index;
                        continue;
                    }
                    b'b' if !in_class => {
                        output.push_str(&source[copy_from..index]);
                        if let Some((wb, _)) = fixed_boundaries {
                            output.push_str(wb);
                        } else {
                            push_word_boundary(&mut output, word);
                        }
                        index += 2;
                        copy_from = index;
                        continue;
                    }
                    b'B' => {
                        if in_class {
                            return Err(Error::Message(
                                "\\B inside a character class cannot be expanded portably".to_owned(),
                            ));
                        }
                        output.push_str(&source[copy_from..index]);
                        if let Some((_, wnb)) = fixed_boundaries {
                            output.push_str(wnb);
                        } else {
                            push_word_nonboundary(&mut output, word);
                        }
                        index += 2;
                        copy_from = index;
                        continue;
                    }
                    _ => {
                        index += 2;
                        continue;
                    }
                }
            } else {
                let ch_len = source[index + 1..].chars().next().map_or(1, char::len_utf8);
                index += 1 + ch_len;
                continue;
            }
        }
        if b == b'[' && !in_class {
            in_class = true;
        } else if b == b']' && in_class {
            in_class = false;
        }
        index += if b < 0x80 {
            1
        } else {
            source[index..].chars().next().map_or(1, char::len_utf8)
        };
    }
    output.push_str(&source[copy_from..]);
    Ok(output)
}

fn expand_portable_with(source: &str, whitespace: &str, word: &str, digits: &str) -> Result<String> {
    expand_portable_with_boundaries(source, whitespace, word, digits, None)
}

pub fn expand_portable(source: &str) -> Result<String> {
    expand_portable_with(source, SOURCE_WHITESPACE, SOURCE_WORD, "0-9")
}

pub fn expand_ecmascript_portable(source: &str) -> Result<String> {
    expand_portable_with_boundaries(
        source,
        ECMASCRIPT_WHITESPACE,
        ECMASCRIPT_WORD,
        "0-9",
        Some((r"(?-u:\b)", r"(?-u:\B)")),
    )
}

fn opposite_ascii_byte(b: u8) -> u8 {
    if b.is_ascii_lowercase() {
        b.to_ascii_uppercase()
    } else {
        b.to_ascii_lowercase()
    }
}

#[inline]
fn escape_byte_end(source: &str, bytes: &[u8], index: usize) -> usize {
    let next = bytes[index + 1];
    if next < 0x80 && next != b'u' && next != b'x' {
        return index + 2;
    }
    let char_count = match next {
        b'u' if source[index..].chars().nth(5).is_some() => 6,
        b'x' if source[index..].chars().nth(3).is_some() => 4,
        _ => 2,
    };
    source[index..]
        .char_indices()
        .nth(char_count)
        .map_or(source.len(), |(rel, _)| index + rel)
}

fn casefold_class(source: &str, bytes: &[u8], index: &mut usize, output: &mut String) {
    output.push('[');
    *index += 1;
    while *index < bytes.len() {
        let b = bytes[*index];
        if b == b']' {
            output.push(']');
            *index += 1;
            return;
        }
        if b == b'\\' && *index + 1 < bytes.len() {
            let end = escape_byte_end(source, bytes, *index);
            output.push_str(&source[*index..end]);
            *index = end;
            continue;
        }
        if b.is_ascii_alphabetic()
            && *index + 2 < bytes.len()
            && bytes[*index + 1] == b'-'
            && bytes[*index + 2].is_ascii_alphabetic()
        {
            let end = bytes[*index + 2];
            output.push(b as char);
            output.push('-');
            output.push(end as char);
            output.push(opposite_ascii_byte(b) as char);
            output.push('-');
            output.push(opposite_ascii_byte(end) as char);
            *index += 3;
            continue;
        }
        if b < 0x80 {
            output.push(b as char);
            if b.is_ascii_alphabetic() {
                output.push(opposite_ascii_byte(b) as char);
            }
            *index += 1;
        } else {
            let start = *index;
            *index += 1;
            while *index < bytes.len() && bytes[*index] >= 0x80 {
                *index += 1;
            }
            output.push_str(&source[start..*index]);
        }
    }
}

fn expand_ascii_case_insensitive(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut output = String::with_capacity(source.len() * 2);
    let mut index = 0usize;
    while index < bytes.len() {
        let b = bytes[index];
        if b == b'[' {
            casefold_class(source, bytes, &mut index, &mut output);
            continue;
        }
        if b == b'\\' && index + 1 < bytes.len() {
            let end = escape_byte_end(source, bytes, index);
            output.push_str(&source[index..end]);
            index = end;
            continue;
        }
        if b == b'('
            && bytes.get(index + 1) == Some(&b'?')
            && bytes.get(index + 2) == Some(&b'<')
            && bytes
                .get(index + 3)
                .is_some_and(|value| value.is_ascii_alphabetic() || *value == b'_')
        {
            let end = source[index..]
                .find('>')
                .map_or(bytes.len(), |rel| index + rel + 1);
            output.push_str(&source[index..end]);
            index = end;
            continue;
        }
        if b.is_ascii_alphabetic() {
            output.push('[');
            output.push(b as char);
            output.push(opposite_ascii_byte(b) as char);
            output.push(']');
            index += 1;
        } else if b < 0x80 {
            output.push(b as char);
            index += 1;
        } else {
            let start = index;
            index += 1;
            while index < bytes.len() && bytes[index] >= 0x80 {
                index += 1;
            }
            output.push_str(&source[start..index]);
        }
    }
    output
}

/// A source as it is compiled: each Unicode property (`\p{L}`, `\P{Lu}`) read by its table outside the other scripts
/// ([`grammar_word::OTHER_SCRIPTS`]), whose characters are letters (`\p{L}`) and of no other property.
fn within_scripts(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find('\\') {
        let escape = &rest[at..];
        let property = (escape.starts_with(r"\p{") || escape.starts_with(r"\P{")).then(|| escape.find('}')).flatten();
        output.push_str(&rest[..at]);
        match property {
            Some(end) => {
                output.push_str(if escape.starts_with(r"\P") { "[^[" } else { "[[" });
                output.push_str(r"\p");
                output.push_str(&escape[2..=end]);
                output.push_str("&&[^");
                output.push_str(grammar_word::OTHER_SCRIPTS);
                output.push_str("]]");
                if matches!(&escape[3..end], "L" | "Letter") { output.push_str(grammar_word::OTHER_SCRIPTS); }
                output.push(']');
                rest = &escape[end + 1..];
            }
            // Any other escape, whole: an escaped backslash before a `p` is no property.
            None => {
                let end = escape.char_indices().nth(2).map_or(escape.len(), |(index, _)| index);
                output.push_str(&escape[..end]);
                rest = &escape[end..];
            }
        }
    }
    output.push_str(rest);
    output
}

fn unicode_class_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\\[pP]\{").unwrap())
}

fn inline_flags_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\(\?([a-zA-Z-]+)[:)]").unwrap())
}

fn conditional_group_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:^|[^\\])\(\?\(").unwrap())
}

fn collect_pattern_violations(source: &str, first_only: bool) -> Vec<String> {
    let mut violations = Vec::new();
    if source.contains("(?P") {
        violations.push("(?P named-group syntax: author JS-style (?<name>...)".to_owned());
        if first_only { return violations; }
    }
    if unicode_class_regex().is_match(source) {
        violations.push("\\p{...} classes: unsupported in re".to_owned());
        if first_only { return violations; }
    }
    for captures in inline_flags_regex().captures_iter(source) {
        violations.push(format!(
            "inline flags (?{}...: banned",
            captures.get(1).expect("flags").as_str()
        ));
        if first_only { return violations; }
    }
    if conditional_group_regex().is_match(source) {
        violations.push("conditional groups: not portable".to_owned());
        if first_only { return violations; }
    }
    if source.contains(r"\u{") {
        violations.push("braced \\u{...} escape: JS-only; use \\uXXXX or the literal".to_owned());
    }
    violations
}

pub fn validate_pattern(source: &str) -> Vec<String> {
    collect_pattern_violations(source, false)
}

fn first_pattern_violation(source: &str) -> Option<String> {
    collect_pattern_violations(source, true).into_iter().next()
}

fn expanded_entry(entry: &GrammarEntry, defs: &HashMap<String, String>) -> Result<String> {
    if !entry
        .flags
        .chars()
        .all(|flag| matches!(flag, 'i' | 'm' | 's'))
    {
        return Err(Error::Message(format!(
            "{}: flags must be a subset of \"ims\"",
            entry.id
        )));
    }
    let expanded = expand_pattern(&entry.pattern, defs)?;
    if !entry.rust {
        if let Some(violation) = first_pattern_violation(&expanded) {
            return Err(Error::Message(format!("{}: {violation}", entry.id)));
        }
    }
    Ok(expanded)
}

fn backtracking_source(entry: &GrammarEntry, defs: &HashMap<String, String>, ecmascript: bool) -> Result<String> {
    let expanded = expanded_entry(entry, defs)?;
    let source = if entry.flags.contains('i') && !entry.rust {
        expand_ascii_case_insensitive(&expanded)
    } else {
        expanded
    };
    if entry.rust { Ok(source) } else if ecmascript {
        expand_portable_with(&source, ECMASCRIPT_WHITESPACE, ECMASCRIPT_WORD, "0-9")
    } else { expand_portable(&source) }
}

fn build_fancy_regex(label: &str, source: &str, flags: &str, case_insensitive: bool, seek: bool) -> Result<FancyRegex> {
    let mut builder = RegexBuilder::new(source);
    builder
        .unicode_mode(true)
        .case_insensitive(case_insensitive)
        .multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s'))
        .backtrack_limit(10_000_000)
        .seek(seek);
    builder
        .build()
        .map_err(|error| Error::Message(format!("{label}: {error}")))
}

fn compile_backtracking_entry(entry: &GrammarEntry, defs: &HashMap<String, String>, ecmascript: bool) -> Result<FancyRegex> {
    let portable = within_scripts(&backtracking_source(entry, defs, ecmascript)?);
    build_fancy_regex(
        &format!("{}: does not compile in Rust", entry.id),
        &portable,
        &entry.flags,
        entry.rust && entry.flags.contains('i'),
        true,
    )
}

fn ecmascript_source(entry: &GrammarEntry, defs: &HashMap<String, String>) -> Result<String> {
    let expanded = expanded_entry(entry, defs)?;
    let source = if entry.flags.contains('i') && !entry.rust {
        expand_ascii_case_insensitive(&expanded)
    } else {
        expanded
    };
    if entry.rust { Ok(source) } else { expand_ecmascript_portable(&source) }
}

fn compile_ecmascript_entry_with(
    entry: &GrammarEntry,
    defs: &HashMap<String, String>,
    dfa_size_limit: Option<usize>,
    anchored: bool,
) -> Result<CompiledEcmascriptGrammar> {
    let portable = within_scripts(&ecmascript_source(entry, defs)?);
    let portable = if anchored { format!(r"\A(?:{portable})") } else { portable };
    let mut builder = LinearRegexBuilder::new(&portable);
    builder
        .case_insensitive(entry.rust && entry.flags.contains('i'))
        .multi_line(entry.flags.contains('m'))
        .dot_matches_new_line(entry.flags.contains('s'));
    if let Some(limit) = dfa_size_limit { builder.dfa_size_limit(limit); }
    builder
        .build()
        .map_err(|error| Error::Message(format!("{}: does not compile in Rust: {error}", entry.id)))
}

fn build_forward_dfa(nfa: &thompson::NFA) -> Option<hybrid::dfa::DFA> {
    hybrid::dfa::DFA::builder()
        .configure(
            hybrid::dfa::Config::new()
                .unicode_word_boundary(true)
                .cache_capacity(2 << 20)
                .minimum_cache_clear_count(Some(3))
                .minimum_bytes_per_state(Some(10)),
        )
        .build_from_nfa(nfa.clone())
        .ok()
}

/// A linear grammar read only for where its first match, or a group of it, starts, on its forward automaton alone.
/// Compiled as a [`Regex`], a pattern also has a reverse automaton, by which a lazily built table finds a match's start; a name
/// style's (a few bounded runs of Unicode classes) is 2.5 times its forward one and too large for that table, so it
/// was built, kept and never read, and the style was searched as it is here (2026-11-17: 8.9 MB of reverse automata
/// for three styles and 2.1 MB for a fourth, of 24 MB for all the linear grammars).
pub struct StartGrammar {
    table: Option<hybrid::dfa::DFA>,
    backtracker: BoundedBacktracker,
    pikevm: PikeVM,
    caches: Pool<StartCaches>,
}

#[derive(Default)]
struct StartCaches {
    table: Option<hybrid::dfa::Cache>,
    backtrack: Option<backtrack::Cache>,
    pikevm: Option<pikevm::Cache>,
    all_captures: Option<Captures>,
    match_captures: Option<Captures>,
}

impl StartGrammar {
    /// Where the first match in `text` starts, or where its group `group` does, as a [`Regex`] finds it: by the
    /// backtracker where `text` is within its reach, as the regex crate chooses.
    pub fn start(&self, group: Option<&str>, text: &str) -> Option<usize> {
        let mut caches = self.caches.get();
        let StartCaches { table, backtrack, pikevm, all_captures, match_captures } = &mut *caches;
        debug_assert!(group.is_none_or(|name| self.pikevm.get_nfa().group_info().to_index(PatternID::ZERO, name).is_some()),
            "a group this grammar was compiled to read");
        if let Some(dfa) = &self.table {
            let input = Input::new(text).earliest(true);
            if let Ok(None) = dfa.try_search_fwd(table.get_or_insert_with(|| dfa.create_cache()), &input) {
                return None;
            }
        }
        // A match's own start is read without its groups, which is quicker.
        let captures = match group {
            Some(_) => all_captures.get_or_insert_with(|| self.pikevm.create_captures()),
            None => match_captures.get_or_insert_with(|| Captures::matches(self.pikevm.get_nfa().group_info().clone())),
        };
        captures.clear();
        if text.len() <= self.backtracker.max_haystack_len() {
            self.backtracker.try_captures(backtrack.get_or_insert_with(|| self.backtracker.create_cache()), text, captures)
                .expect("a text within the backtracker's reach");
        } else {
            self.pikevm.captures(pikevm.get_or_insert_with(|| self.pikevm.create_cache()), text, captures);
        }
        match group {
            Some(name) => captures.get_group_by_name(name),
            None => captures.get_match().map(|found| found.span()),
        }.map(|span| span.start)
    }
}

/// A pattern asked only whether a text holds a match, on its forward automaton alone and the table built lazily from
/// it. A [`Regex`] also builds and keeps the reverse automaton by which it finds where a match starts, and that one's
/// table (2026-11-17: about half of the 5 MB a document's reporter-inventory patterns held, and of their 4 MB of tables).
pub struct MatchGrammar {
    table: Option<hybrid::dfa::DFA>,
    pikevm: PikeVM,
    caches: Pool<(Option<hybrid::dfa::Cache>, Option<pikevm::Cache>)>,
}

impl MatchGrammar {
    /// `pattern` as [`Regex::new`] reads it, its table as the regex crate sets one up (without one where the automaton
    /// is too large for it).
    pub fn new(pattern: &str) -> Result<Self> {
        let failed = |error: &dyn std::fmt::Display| Error::Message(format!("grammar does not compile in Rust: {error}"));
        let nfa = thompson::Compiler::new().configure(thompson::Config::new().which_captures(WhichCaptures::Implicit))
            .build(pattern).map_err(|error| failed(&error))?;
        let table = build_forward_dfa(&nfa);
        Ok(Self { table, pikevm: PikeVM::new_from_nfa(nfa).map_err(|error| failed(&error))?, caches: Pool::new(|| (None, None)) })
    }

    pub fn is_match(&self, text: &str) -> bool {
        let mut caches = self.caches.get();
        let (table, pikevm) = &mut *caches;
        let input = Input::new(text).earliest(true);
        // The table gives up where it is rebuilt too often, and at a word boundary beside a character outside ASCII: the
        // automaton itself is read then, as the regex crate reads it.
        if let Some(dfa) = &self.table {
            if let Ok(found) = dfa.try_search_fwd(table.get_or_insert_with(|| dfa.create_cache()), &input) {
                return found.is_some();
            }
        }
        self.pikevm.is_match(pikevm.get_or_insert_with(|| self.pikevm.create_cache()), input)
    }
}

/// [`compile_ecmascript_table_entry`]'s grammar as a [`StartGrammar`]; with `groups`, one whose groups' starts are read
/// (each search then keeps every group's place for every state of the automaton).
pub fn compile_start_table_entry(entry_id: &str, groups: bool) -> Result<StartGrammar> {
    let TableEntry { entry, defs } = table_entry(entry_id)?;
    let failed = |error: &dyn std::fmt::Display| Error::Message(format!("{}: does not compile in Rust: {error}", entry.id));
    let nfa = thompson::Compiler::new()
        .syntax(regex_automata::util::syntax::Config::new().case_insensitive(entry.flags.contains('i'))
            .multi_line(entry.flags.contains('m')).dot_matches_new_line(entry.flags.contains('s')))
        .configure(thompson::Config::new().which_captures(if groups { WhichCaptures::All } else { WhichCaptures::Implicit }))
        .build(&within_scripts(&ecmascript_source(entry, defs)?)).map_err(|error| failed(&error))?;
    let table = build_forward_dfa(&nfa);
    let backtracker = BoundedBacktracker::new_from_nfa(nfa.clone()).map_err(|error| failed(&error))?;
    let pikevm = PikeVM::new_from_nfa(nfa).map_err(|error| failed(&error))?;
    Ok(StartGrammar {
        table,
        backtracker,
        pikevm,
        caches: Pool::new(StartCaches::default),
    })
}

pub fn compile_ecmascript_pattern(id: &str, pattern: &str, flags: &str) -> Result<CompiledEcmascriptGrammar> {
    compile_ecmascript_entry_with(&bare_entry(id, pattern, flags), &HashMap::new(), None, false)
}

/// Whether `pattern` (expanded with `defs`) compiles as an O(n) linear ECMAScript grammar.
pub fn can_compile_linear(pattern: &str, flags: &str, defs: &HashMap<String, String>) -> bool {
    compile_ecmascript_entry_with(&bare_entry("probe", pattern, flags), defs, None, false).is_ok()
}

pub fn compile_ecmascript_backtracking_pattern(id: &str, pattern: &str, flags: &str) -> Result<FancyRegex> {
    compile_backtracking_entry(&bare_entry(id, pattern, flags), &HashMap::new(), true)
}

pub fn compile_table_entry(entry_id: &str) -> Result<FancyRegex> {
    let value = table_entry(entry_id)?;
    compile_backtracking_entry(&value.entry, &value.defs, false)
}

/// Python Unicode character classes for source routines that do not use re.ASCII.
pub fn compile_python_table_entry(entry_id: &str) -> Result<FancyRegex> {
    let value = table_entry(entry_id)?;
    if value.entry.rust { return compile_backtracking_entry(&value.entry, &value.defs, false); }
    let source = expanded_entry(&value.entry, &value.defs)?;
    compile_python_pattern(&source, &value.entry.flags)
}

/// Compile source-owned Python grammar, including generated reporter extractors.
fn python_source(source: &str) -> Result<String> {
    expand_portable_with(source, SOURCE_WHITESPACE, r"\p{L}\p{N}_", r"\p{Nd}")
}

pub fn compile_python_pattern(source: &str, flags: &str) -> Result<FancyRegex> {
    let source = within_scripts(&python_source(source)?);
    build_fancy_regex(
        "Python source grammar does not compile in Rust",
        &source,
        flags,
        flags.contains('i'),
        false,
    )
}

/// Python source patterns compiled together as one linear set: which of them match a text, in one pass. Python's
/// `{,n}` (none to n) is written `{0,n}`.
pub fn compile_python_pattern_set<'a>(sources: impl IntoIterator<Item = &'a str>) -> Result<regex::RegexSet> {
    let sources = sources.into_iter().map(|source| python_source(&source.replace("{,", "{0,")).map(|source| within_scripts(&source))).collect::<Result<Vec<_>>>()?;
    regex::RegexSetBuilder::new(sources).size_limit(64 << 20).dfa_size_limit(16 << 20).build()
        .map_err(|error| Error::Message(format!("Python source grammars do not compile as a linear set: {error}")))
}

/// ECMAScript word/whitespace rules for source patterns that require lookarounds.
pub fn compile_ecmascript_backtracking_table_entry(entry_id: &str) -> Result<FancyRegex> {
    let value = table_entry(entry_id)?;
    compile_backtracking_entry(&value.entry, &value.defs, true)
}

/// A table entry's pattern with its table's defs, compiled as a [`regex::Regex`] (Rust syntax, Unicode, its `i`, `m` and
/// `s` flags): the entries the engine's own routines read in that dialect.
pub fn compile_rust_table_entry(entry_id: &str) -> Result<regex::Regex> {
    let value = table_entry(entry_id)?;
    let flags = &value.entry.flags;
    regex::RegexBuilder::new(&expand_pattern(&value.entry.pattern, &value.defs)?)
        .case_insensitive(flags.contains('i')).multi_line(flags.contains('m')).dot_matches_new_line(flags.contains('s'))
        .size_limit(64 << 20).build()
        .map_err(|error| Error::Message(format!("{entry_id}: {error}")))
}

/// An abbreviated name (a reporter's, a statute series') as a pattern every dialect reads, matching it as it is written
/// with or without its periods and spaces: each capital with the lower-case letters after it, each lower-case run and each
/// number may be followed by a period and is apart from the next by any white space or none; a written period may be left
/// out, a parenthesis holds any white space inside it, `&`, `-` and `/` any around them, and an apostrophe is either.
pub fn abbreviation_pattern(name: &str) -> String {
    const SPECIAL: &str = "\\^$.|?*+()[]{}/";
    let characters = name.chars().collect::<Vec<_>>();
    let mut output = String::new();
    let mut at = 0;
    while at < characters.len() {
        let character = characters[at];
        let start = at;
        at += 1;
        if character.is_alphanumeric() {
            let keep: fn(char) -> bool = if character.is_numeric() { char::is_numeric } else { |c| c.is_lowercase() };
            while at < characters.len() && keep(characters[at]) { at += 1; }
            if !output.is_empty() && !output.ends_with(r"\s*") && !output.ends_with('(') { output.push_str(r"\s*"); }
            output.extend(&characters[start..at]);
            output.push_str(r"\.?");
            continue;
        }
        let piece = match character {
            '.' => continue,
            '(' => r"\(\s*".to_owned(),
            ')' => r"\s*\)".to_owned(),
            '&' => r"\s*&\s*".to_owned(),
            '-' | '/' => r"\s*[-/]\s*".to_owned(),
            '\'' | '\u{2019}' => "['\u{2019}]".to_owned(),
            _ if character.is_whitespace() => {
                while at < characters.len() && characters[at].is_whitespace() { at += 1; }
                if !output.ends_with(r"\s*") { output.push_str(r"\s*"); }
                continue;
            }
            _ if SPECIAL.contains(character) => format!("\\{character}"),
            _ => character.to_string(),
        };
        output.push_str(&piece);
    }
    output
}

/// Python's `re.escape`: each character of its special set behind a backslash, for a literal in a Python-dialect pattern.
pub fn python_escape(literal: &str) -> String {
    literal.chars().fold(String::new(), |mut escaped, character| {
        if "()[]{}?*+-|^$\\.&~# \t\n\r\x0b\x0c".contains(character) { escaped.push('\\'); }
        escaped.push(character);
        escaped
    })
}

/// A table entry's pattern with its defs, compiled as a forward [`MatchGrammar`].
pub fn compile_match_table_entry(entry_id: &str) -> Result<MatchGrammar> {
    let value = table_entry(entry_id)?;
    MatchGrammar::new(&expand_pattern(&value.entry.pattern, &value.defs)?)
}

fn table_entry(entry_id: &str) -> Result<&'static TableEntry> {
    load_tables()?.get(entry_id).ok_or_else(|| Error::Message(format!("unknown grammar entry: {entry_id}")))
}

/// Literal strings one of which every match of [`compile_table_entry`]'s grammar contains, when
/// they can be read from it: a text that holds none of them holds no match.
pub fn table_entry_literals(entry_id: &str) -> Result<Option<Vec<String>>> {
    let value = table_entry(entry_id)?;
    // Only a frozen Rust regex folds case in the compiler; the others spell both cases out.
    Ok(literals::backtracking(&backtracking_source(&value.entry, &value.defs, false)?,
        value.entry.rust && value.entry.flags.contains('i')))
}

/// Required literals for the independent alternatives of a source form.
/// No requirements means the caller must always try the grammar.
pub fn source_branches(id: &str) -> Result<Vec<LiteralBranch>> {
    let value = table_entry(id)?;
    let entry = &value.entry;
    let Some(source) = &entry.source else { return Ok(Vec::new()) };
    let branches = if source.linear {
        literals::linear_branches(&ecmascript_source(entry, &value.defs)?, &entry.flags)
    } else {
        literals::backtracking_branches(&backtracking_source(entry, &value.defs, false)?,
            entry.rust && entry.flags.contains('i'))
    };
    Ok(branches.unwrap_or_default())
}

/// The named group every match of [`compile_ecmascript_table_entry`]'s grammar opens with, when
/// there is one: that group starts where the match does.
pub fn ecmascript_table_entry_leading_group(entry_id: &str) -> Result<Option<String>> {
    let value = table_entry(entry_id)?;
    let flags = &value.entry.flags;
    Ok(literals::leading_group(&ecmascript_source(&value.entry, &value.defs)?,
        flags.contains('i'), flags.contains('m'), flags.contains('s')))
}

/// Literal strings one of which every match of [`compile_python_table_entry`]'s grammar contains,
/// when they can be read from it.
pub fn python_table_entry_literals(entry_id: &str) -> Result<Option<Vec<String>>> {
    let value = table_entry(entry_id)?;
    if value.entry.rust { return table_entry_literals(entry_id); }
    let source = python_source(&expanded_entry(&value.entry, &value.defs)?)?;
    Ok(literals::backtracking(&source, value.entry.flags.contains('i')))
}

/// Literal strings one of which every match of [`compile_ascii_bounded_table_entry`]'s grammar
/// contains, when they can be read from it.
pub fn ascii_bounded_table_entry_literals(entry_id: &str) -> Result<Option<Vec<String>>> {
    let (source, flags) = ascii_bounded_source(entry_id)?;
    Ok(literals::linear(&source, flags.contains('i'), flags.contains('m'), flags.contains('s')))
}

/// Literal strings one of which every match of [`compile_python_pattern`]'s grammar contains, when
/// they can be read from it.
pub fn python_pattern_literals(source: &str, flags: &str) -> Result<Option<Vec<String>>> {
    Ok(literals::backtracking(&python_source(source)?, flags.contains('i')))
}

/// Literal strings one of which every match of [`compile_ecmascript_backtracking_pattern`]'s grammar
/// contains, when they can be read from it.
pub fn ecmascript_backtracking_pattern_literals(pattern: &str, flags: &str) -> Result<Option<Vec<String>>> {
    Ok(literals::backtracking(&backtracking_source(&bare_entry("", pattern, flags), &HashMap::new(), true)?, false))
}

/// Literal strings one of which every match of `source`, compiled as a [`regex::Regex`] with its
/// default options, contains, when they can be read from it.
/// A pattern in reporters-db's dialect read with its spacing loose: each space outside a character class is
/// whitespace, a run of it where the space is not itself quantified (`" ?"` is any whitespace or none).
pub fn spaced(pattern: &str) -> String {
    let mut output = String::with_capacity(pattern.len());
    let (mut class, mut characters) = (false, pattern.chars().peekable());
    while let Some(character) = characters.next() {
        match character {
            '\\' => { output.push(character); output.extend(characters.next()); }
            '[' if !class => { class = true; output.push(character); }
            ']' if class => { class = false; output.push(character); }
            ' ' if !class => match characters.peek() {
                Some('?' | '*') => { characters.next(); output.push_str(r"\s*"); }
                Some('+' | '{') => output.push_str(r"\s"),
                _ => output.push_str(r"\s+"),
            },
            _ => output.push(character),
        }
    }
    output
}

/// Literal strings one of which every match of [`compile_ecmascript_table_entry`]'s grammar
/// contains, when they can be read from it.
pub fn ecmascript_table_entry_literals(entry_id: &str) -> Result<Option<Vec<String>>> {
    let value = table_entry(entry_id)?;
    let flags = &value.entry.flags;
    Ok(literals::linear(&ecmascript_source(&value.entry, &value.defs)?,
        flags.contains('i'), flags.contains('m'), flags.contains('s')))
}

/// [`compile_ecmascript_table_entry`] with room for `bytes` of lazily built automaton states in
/// each search's cache, for a grammar whose states are costly to rebuild once the default room
/// runs out. What the grammar matches is the same.
pub fn compile_ecmascript_table_entry_with_dfa_size(entry_id: &str, bytes: usize) -> Result<CompiledEcmascriptGrammar> {
    compiled_ecmascript_table_entry(entry_id, Some(bytes), false)
}

/// [`compile_ecmascript_table_entry`]'s grammar matched only where the haystack begins: a search that fails there
/// reads no further.
pub fn compile_ecmascript_table_entry_anchored(entry_id: &str) -> Result<CompiledEcmascriptGrammar> {
    compiled_ecmascript_table_entry(entry_id, None, true)
}

pub fn compile_ecmascript_table_entry(entry_id: &str) -> Result<CompiledEcmascriptGrammar> {
    compiled_ecmascript_table_entry(entry_id, None, false)
}

/// An entry's automata are built once for each way it is compiled, however many of its readers compile it (ten entries
/// have two, 2026-11-17): each has a clone, which shares them.
fn compiled_ecmascript_table_entry(entry_id: &str, dfa_size_limit: Option<usize>, anchored: bool)
    -> Result<CompiledEcmascriptGrammar> {
    type Compiled = BTreeMap<(String, Option<usize>, bool), CompiledEcmascriptGrammar>;
    static COMPILED: Mutex<Compiled> = Mutex::new(BTreeMap::new());
    let key = (entry_id.to_owned(), dfa_size_limit, anchored);
    if let Some(grammar) = COMPILED.lock().unwrap().get(&key).cloned() { return Ok(grammar); }
    let value = table_entry(entry_id)?;
    let grammar = compile_ecmascript_entry_with(&value.entry, &value.defs, dfa_size_limit, anchored)?;
    Ok(COMPILED.lock().unwrap().entry(key).or_insert(grammar).clone())
}

fn ascii_bounded_source(entry_id: &str) -> Result<(String, String)> {
    const LEFT: &str = "(?<![A-Za-z0-9])";
    const RIGHT: &str = "(?![A-Za-z0-9])";

    let value = table_entry(entry_id)?;
    let expanded = expanded_entry(&value.entry, &value.defs)?;
    let inner = expanded
        .strip_prefix(LEFT)
        .and_then(|pattern| pattern.strip_suffix(RIGHT))
        .ok_or_else(|| {
            Error::Message(format!(
                "{entry_id}: expected outer ASCII alphanumeric boundaries"
            ))
        })?
        .replace("(?:(?!)|", "(?:");
    let portable = expand_ecmascript_portable(&inner)?;
    let source =
        format!(r"(?:\A|[^A-Za-z0-9])(?<__legal_grammar_span>{portable})(?:\z|[^A-Za-z0-9])");
    Ok((source, value.entry.flags.clone()))
}

pub fn compile_ascii_bounded_table_entry(entry_id: &str) -> Result<AsciiBoundedGrammar> {
    let (source, flags) = ascii_bounded_source(entry_id)?;
    let regex = LinearRegexBuilder::new(&source).case_insensitive(flags.contains('i')).multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s')).build()
        .map_err(|error| Error::Message(format!("{entry_id}: does not compile as an ASCII-bounded linear grammar: {error}")))?;
    Ok(AsciiBoundedGrammar { regex })
}


#[cfg(test)]
fn canonicalize(groups: &mut HashMap<String, Option<String>>, rules: &CanonicalRules) -> Result<()> {
    for name in &rules.lowercase {
        if let Some(Some(value)) = groups.get_mut(name) {
            *value = value.to_lowercase();
        }
    }
    for (name, characters) in &rules.strip {
        if let Some(Some(value)) = groups.get_mut(name) {
            value.retain(|character| !characters.contains(character));
        }
    }
    for (name, mapping) in &rules.map {
        if let Some(Some(value)) = groups.get_mut(name) {
            if let Some(replacement) = mapping.get(value.as_str()) {
                *value = replacement.clone();
            }
        }
    }
    Ok(())
}

/// Apply an entry's `canonical` rules (lowercase, strip, map) to one named
/// group's value: `canonical_group("cite.neutral", "court", "CSC")` is `scc`.
/// `None` when the entry is unknown.
pub fn canonical_group(entry_id: &str, group: &str, value: &str) -> Option<String> {
    let rules = &table_entry(entry_id).ok()?.entry.canonical;
    let mut current = if rules.lowercase.iter().any(|name| name == group) {
        value.to_lowercase()
    } else {
        value.to_owned()
    };
    if let Some(characters) = rules.strip.get(group) {
        current.retain(|character| !characters.contains(character));
    }
    if let Some(replacement) = rules.map.get(group).and_then(|mapping| mapping.get(current.as_str())) {
        current = replacement.clone();
    }
    Some(current)
}

#[cfg(test)]
pub fn run_vectors() -> Result<Vec<String>> {
    use serde::Deserialize;
    use serde_json::Value;

    #[derive(Deserialize)]
    struct JsonVector {
        input: String,
        groups: Value,
        #[serde(default)]
        canonical: Option<Value>,
    }

    #[derive(Deserialize)]
    struct JsonEntry {
        id: String,
        pattern: String,
        #[serde(default)]
        flags: String,
        #[serde(default)]
        rust: bool,
        #[serde(default)]
        vectors: Vec<JsonVector>,
    }

    #[derive(Deserialize)]
    struct JsonTable {
        #[serde(default)]
        entries: Vec<JsonEntry>,
    }

    let tables = load_tables()?;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/tables");
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .map_err(|error| Error::Message(format!("read {}: {error}", dir.display())))?
        .filter_map(|e| {
            let p = e.ok()?.path();
            (p.extension().and_then(|s| s.to_str()) == Some("json")).then_some(p)
        })
        .collect();
    paths.sort();

    let mut failures = Vec::new();
    for path in paths {
        let bytes = std::fs::read(&path)
            .map_err(|error| Error::Message(format!("read {}: {error}", path.display())))?;
        let table: JsonTable = serde_json::from_slice(&bytes)
            .map_err(|error| Error::Message(format!("{}: {error}", path.display())))?;
        for json_entry in table.entries {
            let entry_id = &json_entry.id;
            let Some(table_entry) = tables.get(entry_id.as_str()) else {
                failures.push(format!("{entry_id}: missing from compiled grammar-corpus.bin"));
                continue;
            };
            if table_entry.entry.pattern != json_entry.pattern
                || table_entry.entry.flags != json_entry.flags
                || table_entry.entry.rust != json_entry.rust
            {
                failures.push(format!("{entry_id}: compiled binary entry differs from source JSON"));
                continue;
            }
            let pattern = match compile_backtracking_entry(&table_entry.entry, &table_entry.defs, false) {
                Ok(pattern) => pattern,
                Err(error) => {
                    failures.push(error.to_string());
                    continue;
                }
            };
            let branches = source_branches(entry_id)?;
            for vector in &json_entry.vectors {
                let captures = pattern.captures(&vector.input).map_err(|error| {
                    Error::Message(format!("{entry_id}: matching vector failed: {error}"))
                })?;
                let Some(expected) = vector.groups.as_object() else {
                    if captures.is_some() {
                        failures.push(format!(
                            "{entry_id}: {:?} expected no match, got one",
                            vector.input
                        ));
                    }
                    continue;
                };
                if !branches.is_empty() && !branches.iter().any(|branch| branch.required.iter()
                    .all(|group| group.iter().any(|word| vector.input.contains(word)))) {
                    failures.push(format!("{entry_id}: literal index rejected positive vector {:?}", vector.input));
                }
                let Some(captures) = captures else {
                    failures.push(format!(
                        "{entry_id}: {:?} expected a match, got none",
                        vector.input
                    ));
                    continue;
                };
                let mut groups = HashMap::new();
                for name in expected.keys() {
                    groups.insert(
                        name.clone(),
                        captures
                            .name(name)
                            .map(|matched| matched.as_str().to_owned()),
                    );
                }
                for (name, expected_value) in expected {
                    let expected_value = expected_value.as_str().map(str::to_owned);
                    if groups.get(name).cloned().flatten() != expected_value {
                        failures.push(format!(
                            "{entry_id}: {:?} group {name}: expected {:?}, got {:?}",
                            vector.input,
                            expected_value,
                            groups.get(name).cloned().flatten()
                        ));
                    }
                }
                if let Some(expected_canonical) = vector.canonical.as_ref().and_then(Value::as_object) {
                    canonicalize(&mut groups, &table_entry.entry.canonical)?;
                    for (name, expected_value) in expected_canonical {
                        let expected_value = expected_value.as_str().map(str::to_owned);
                        if groups.get(name).cloned().flatten() != expected_value {
                            failures.push(format!(
                                "{entry_id}: {:?} canonical {name}: expected {:?}, got {:?}",
                                vector.input,
                                expected_value,
                                groups.get(name).cloned().flatten()
                            ));
                        }
                    }
                }
            }
        }
    }
    Ok(failures)
}

/// The jurisdictions the calling crate was compiled for, comma-separated in a fixed order: legal-citations-data's and the
/// engine's must agree, or the registry holds others' courts and reporters.
#[macro_export]
macro_rules! compiled_jurisdictions { () => {
    [
        ("canada", cfg!(feature = "canada")),
        ("uk", cfg!(feature = "uk")),
        ("us", cfg!(feature = "us")),
        ("australia", cfg!(feature = "australia")),
        ("new-zealand", cfg!(feature = "new-zealand")),
        ("ireland", cfg!(feature = "ireland")),
        ("hong-kong", cfg!(feature = "hong-kong")),
        ("singapore", cfg!(feature = "singapore")),
        ("south-africa", cfg!(feature = "south-africa")),
        ("india", cfg!(feature = "india")),
        ("malaysia", cfg!(feature = "malaysia")),
        ("kenya", cfg!(feature = "kenya")),
        ("nigeria", cfg!(feature = "nigeria")),
        ("philippines", cfg!(feature = "philippines")),
        ("caribbean", cfg!(feature = "caribbean")),
    ].iter().filter(|(_, on)| *on).map(|(name, _)| *name).collect::<Vec<_>>().join(",")
} }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_tables_compile_and_pass_every_oracle_vector() {
        let failures = run_vectors().unwrap();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn canonical_group_applies_the_entry_rules() {
        assert_eq!(canonical_group("cite.neutral", "court", "CSC").as_deref(), Some("scc"));
        assert_eq!(
            canonical_group("cite.neutral.bracketed", "court", "EWCA Civ").as_deref(),
            Some("ewcaciv")
        );
        assert_eq!(canonical_group("no.such.entry", "court", "SCC"), None);
    }

    #[test]
    fn portable_expansion_matches_the_frozen_boundary_contract() {
        assert_eq!(
            expand_portable(r"[\s\w]\b\S\W").unwrap(),
            format!(
                "[{SOURCE_WHITESPACE}{SOURCE_WORD}]{}[^{SOURCE_WHITESPACE}][^{SOURCE_WORD}]",
                word_boundary(),
            )
        );
        assert!(expand_portable(r"[\S]").is_err());
    }

    #[test]
    fn ascii_ignorecase_does_not_add_unicode_casefolds() {
        let pattern = compile_table_entry("ref.token").unwrap();
        assert!(pattern.is_match("SUPRA").unwrap());
        assert!(!pattern.is_match("ſupra").unwrap());
        assert!(!pattern.is_match("İBID").unwrap());
    }

    #[test]
    fn ecmascript_mode_keeps_javascript_word_and_whitespace_semantics() {
        let roman = compile_ecmascript_table_entry("provision.reference.roman").unwrap();
        assert!(roman.is_match("ARTICLES DÉFINIS"));
        let whitespace = compile_ecmascript_pattern("test.ecmascript-space", r"^\s$", "").unwrap();
        assert!(whitespace.is_match("\u{feff}"));
        assert!(!whitespace.is_match("\u{85}"));
    }

    #[test]
    fn cite_grammars_have_unique_ids_and_avoid_greedy_trailing_dots() {
        let tables = load_tables().unwrap();
        let mut seen = std::collections::HashSet::new();
        for (id, entry) in tables {
            assert!(seen.insert(id.as_str()), "duplicate grammar id `{id}`");
            if id.starts_with("cite.") {
                assert!(
                    !entry.entry.pattern.trim_end().ends_with(r"[\w.]+"),
                    "{id} ends in greedy `[\\w.]+` which can swallow trailing sentence periods"
                );
            }
        }
    }

    #[test]
    fn grammar_discipline_and_anti_bloat_lints() {
        use serde::Deserialize;
        use serde_json::Value;

        #[derive(Deserialize)]
        struct LintVector { groups: Value }
        #[derive(Deserialize)]
        struct LintSource {
            #[serde(default)]
            linear: Option<bool>,
        }
        #[derive(Deserialize)]
        struct LintEntry {
            id: String,
            pattern: String,
            #[serde(default)]
            flags: String,
            #[serde(default)]
            source: Option<LintSource>,
            #[serde(default)]
            vectors: Vec<LintVector>,
        }
        #[derive(Deserialize)]
        struct LintTable { #[serde(default)] entries: Vec<LintEntry> }

        // Frozen cap on existing large regexes: any change may shrink them, never grow them, and no new giant may enter.
        const LEGACY_RATCHET: &[(&str, usize, usize)] = &[
            ("cite.provider-routing", 721, 23),
            ("cite.reporter.splitter", 536, 41),
            ("cite.secondary.dated", 573, 41),
            ("cite.parliamentary.record", 719, 27),
            ("cite.secondary.periodical", 643, 38),
            ("cite.secondary.intellectual-property", 570, 39),
            ("cite.case.international", 925, 47),
            ("cite.foreign.titled-statute", 626, 62),
            ("cite.foreign.us-code", 722, 33),
            ("cite.foreign.us-legislative", 1083, 71),
            ("cite.foreign.civil-court", 643, 47),
            ("cite.foreign.french-instrument", 631, 42),
            ("cite.foreign.commonwealth-parliament", 1182, 81),
            ("cite.statute.title-year", 354, 35),
            ("cite.us.code-section", 940, 60),
            ("cite.us.court-rule", 817, 64),
            ("cite.secondary.law-reform", 1179, 69),
            ("cite.foreign.french-parliament", 827, 34),
            ("cite.secondary.report", 1119, 70),
            ("cite.ca.statute.first", 2507, 95),
            ("cite.statute.titled", 681, 39),
            ("cite.journal.article", 1882, 40),
            ("cite.book.imprint", 1152, 44),
            ("cite.parliamentary.paper", 1600, 73),
            ("cite.reporter.parts", 574, 35),
            ("cite.database", 857, 59),
            ("cite.parliamentary.commonwealth", 918, 35),
            ("cite.journal.title-cue", 313, 42),
            ("cue.citation", 332, 42),
            ("cue.signal.folded", 865, 42),
            ("cue.counter-noun", 253, 31),
            ("cite.ca.court-file", 1233, 42),
            ("cite.case.unreported", 1166, 40),
            ("pinpoint.locator", 1361, 87),
            ("signal.aggressive", 442, 32),
            ("ref.history", 781, 52),
            ("format.party.abbreviation", 169, 37),
            ("source.pure-reference-clause", 821, 30),
            ("parenthetical.court", 592, 36),
            ("style.trailing-date", 415, 31),
            ("title.instrument-kind", 993, 47),
            ("ref.registry.reading-signal", 410, 39),
            ("style.case-single-party", 1282, 70),
            ("style.statute-title", 1012, 83),
            ("style.government-author", 461, 34),
            ("parenthetical.us.post-full", 1217, 82),
        ];

        let corpus = load_tables().unwrap();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/tables");
        let mut paths: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| {
            let p = e.ok()?.path();
            (p.extension().and_then(|s| s.to_str()) == Some("json")).then_some(p)
        }).collect();
        paths.sort();

        for path in paths {
            let is_relaxed = path.file_stem().and_then(|s| s.to_str()) == Some("relaxed");
            let table: LintTable = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            for entry in table.entries {
                let compiled = corpus.get(entry.id.as_str())
                    .unwrap_or_else(|| panic!("{}: missing from grammar-corpus.bin", entry.id));
                let pat = &entry.pattern;
                let char_len = pat.chars().count();
                let alts = pat.matches('|').count();

                // 1. Pattern bloat ratchet: linear rules compile in O(n) so only cap total length for readability;
                //    backtracking rules keep both length and alternation limits.
                let is_linear = can_compile_linear(&compiled.entry.pattern, &entry.flags, &compiled.defs);
                if let Some(&(_, max_len, max_alts)) = LEGACY_RATCHET.iter().find(|(id, _, _)| *id == entry.id) {
                    assert!(char_len <= max_len && alts <= max_alts,
                        "{} grew past legacy ratchet: len {} (max {max_len}), alts {alts} (max {max_alts})", entry.id, char_len);
                } else if is_linear {
                    assert!(char_len <= 1_600,
                        "{} exceeds linear pattern length budget (len={char_len}; limit len<=1600)", entry.id);
                } else {
                    assert!(char_len <= 1_200 && alts <= 50,
                        "{} exceeds backtracking bloat budget (len={char_len}, alts={alts}; limit len<=1200, alts<=50)", entry.id);
                }

                // 2. Physical schema separation + vector/linearity discipline on relaxed.json
                if is_relaxed {
                    let src = compiled.entry.source.as_ref()
                        .unwrap_or_else(|| panic!("relaxed entry {} missing source", entry.id));
                    assert!(src.relaxed, "relaxed entry {} must have source.relaxed = true", entry.id);
                    assert!(src.linear, "relaxed entry {} must compile linearly", entry.id);
                    assert_ne!(src.prefix, PrefixGuard::None, "relaxed entry {} must require a work/quote prefix", entry.id);
                    assert!(!["(?=", "(?!", "(?<=", "(?<!"].iter().any(|tok| pat.contains(tok)),
                        "relaxed entry {} must not use lookarounds", entry.id);
                    assert!(entry.vectors.iter().any(|v| v.groups.is_object()),
                        "relaxed entry {} must have at least one positive vector", entry.id);
                    assert!(entry.vectors.iter().any(|v| v.groups.is_null()),
                        "relaxed entry {} must have at least one negative vector", entry.id);
                } else if let Some(src) = &compiled.entry.source {
                    assert!(!src.relaxed, "non-relaxed table {} entry {} cannot set relaxed = true", path.display(), entry.id);
                    if entry.source.as_ref().and_then(|s| s.linear) != Some(false)
                        && can_compile_linear(&compiled.entry.pattern, &entry.flags, &compiled.defs)
                    {
                        assert!(src.linear, "lookaround-free source entry {} should be compiled linearly", entry.id);
                    }
                }
            }
        }
    }

    #[test]
    fn start_grammar_and_expansion_parity_and_bench() {
        let sample_patterns = [
            r"(?<party>[a-z]+)[\s\w]+\b\d+\b(?<tail>\S+)",
            r"[A-Za-z0-9_]+\s+(?:v\.|vs\.?)\s+\w+",
            r"\u00A7\s*\d+\x20[\w\d\-]",
            r"(?P<bad>foo)\p{L}(?i:bar)(?(1)a|b)\u{1234}",
        ];
        for &p in &sample_patterns {
            assert_eq!(validate_pattern(p).into_iter().next(), first_pattern_violation(p));
        }

        let quoted = compile_start_table_entry("style.quoted-title", false).unwrap();
        let probes = [
            "plain ASCII paragraph with no quotation marks or citation titles anywhere at all in this sentence",
            "another miss with Unicode dashes — and café without title delimiter",
            "See \u{201C}Title of Work\u{201D} at page 12.",
            "Compare «Title» and \"Quoted Title\" here.",
        ];
        for &text in &probes {
            let got = quoted.start(None, text);
            let mut caps = quoted.pikevm.create_captures();
            let mut cache = quoted.pikevm.create_cache();
            quoted.pikevm.captures(&mut cache, text, &mut caps);
            let expected = caps.get_match().map(|m| m.start());
            assert_eq!(got, expected, "StartGrammar parity mismatch on `{text}`");
        }

        let long_miss = "Plain legal discussion about procedural matters without quoted works. ".repeat(40);
        let iters = 200;
        let t0 = std::time::Instant::now();
        let mut pike_cache = quoted.pikevm.create_cache();
        for _ in 0..iters {
            let mut c = quoted.pikevm.create_captures();
            quoted.pikevm.captures(&mut pike_cache, &long_miss, &mut c);
            std::hint::black_box(c.get_match());
        }
        let pike_ms = t0.elapsed().as_secs_f64() * 1e3;

        let t1 = std::time::Instant::now();
        for _ in 0..iters {
            std::hint::black_box(quoted.start(None, &long_miss));
        }
        let start_ms = t1.elapsed().as_secs_f64() * 1e3;
        eprintln!(
            "[bench] StartGrammar miss x{iters} ({}B): pikevm+alloc={pike_ms:.2}ms opt={start_ms:.2}ms speedup={:.2}x",
            long_miss.len(),
            pike_ms / start_ms.max(1e-6)
        );
    }

}
