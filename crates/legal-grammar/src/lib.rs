// The citation engine's data (common-law-cite-data): its tests run the grammar.
#[cfg(test)]
use common_law_cite_data as _;
use fancy_regex::{Regex as FancyRegex, RegexBuilder};
use regex::{CaptureLocations, Regex, RegexBuilder as LinearRegexBuilder};
use regex_automata::util::pool::Pool;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

mod grammar_word;
pub mod table;

use grammar_word::SOURCE_WORD;

#[derive(Clone, Debug)]
pub enum Error { Message(String) }

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { Self::Message(message) => f.write_str(message) }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
pub type CompiledGrammar = FancyRegex;
/// The named-group captures of a [`CompiledGrammar`] match.
pub type GrammarCaptures<'t> = fancy_regex::Captures<'t, str>;
pub type CompiledEcmascriptGrammar = Regex;

pub const ENTRY_WIDTH: usize = 11;
pub const GRAMMAR_CORPUS_FORMAT: &str = "legal-grammar-corpus:v1";
const LINEAR_LIMITS: (usize, usize) = (16 << 20, 64 << 20);

extern "Rust" {
    /// Defined by common-law-cite-data, which every program running the engine links (its src/lib.rs).
    fn __common_law_cite_data(name: &str) -> Option<&'static [u8]>;
}

/// An embedded data file from `common-law-cite-data`.
pub fn try_data(name: &str) -> Option<&'static [u8]> { unsafe { __common_law_cite_data(name) } }
pub fn data(name: &str) -> &'static [u8] { try_data(name).unwrap_or_else(|| panic!("common-law-cite-data holds no {name}")) }
fn corpus_blob() -> table::Blob { table::Blob::new(data("grammar-corpus.bin")) }

/// SHA-256 hex digest of the compiled grammar corpus, computed at build time.
pub fn grammar_corpus_sha256() -> &'static str {
    static DIGEST: OnceLock<&'static str> = OnceLock::new();
    DIGEST.get_or_init(|| { let blob = corpus_blob(); blob.strings(0).get(blob.words(2).get(1)) })
}

pub const SOURCE_WHITESPACE: &str = concat!(
    r" \t\n\r\f\v\x1c-\x1f\x85\u00a0\u1680",
    r"\u2000-\u200a\u2028\u2029\u202f\u205f\u3000");
const ECMASCRIPT_WHITESPACE: &str = concat!(
    r" \t\n\r\f\v\u00a0\u1680\u2000-\u200a",
    r"\u2028\u2029\u202f\u205f\u3000\ufeff");
const ECMASCRIPT_WORD: &str = "0-9A-Z_a-z";

#[cfg(test)]
impl CanonicalRules {
    fn apply(&self, group: &str, value: &str) -> String {
        let mut current = if self.lowercase.iter().any(|n| n == group) { value.to_lowercase() } else { value.to_owned() };
        if let Some(chars) = self.strip.get(group) { current.retain(|c| !chars.contains(c)); }
        if let Some(rep) = self.map.get(group).and_then(|m| m.get(current.as_str())) { current = rep.clone(); }
        current
    }
}

fn flags_ims(flags: &str) -> (bool, bool, bool) { (flags.contains('i'), flags.contains('m'), flags.contains('s')) }

/// One row of a `grammar-corpus.bin` table.
#[derive(Debug, Clone, Default)]
pub struct CanonicalRules { pub lowercase: Vec<String>, pub strip: HashMap<String, String>, pub map: HashMap<String, HashMap<String, String>> }

#[derive(Debug, Clone, Default)]
pub struct GrammarEntry {
    pub id: String, pub pattern: String, pub flags: String, pub rust: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    canonical: CanonicalRules,
}

fn bare_entry(id: &str, pattern: &str, flags: &str) -> GrammarEntry {
    GrammarEntry { id: id.to_owned(), pattern: pattern.to_owned(), flags: flags.to_owned(), ..GrammarEntry::default() }
}

#[derive(Debug, Clone)]
pub struct TableEntry { pub entry: GrammarEntry, pub defs: Arc<HashMap<String, String>> }

fn load_static_tables() -> std::result::Result<BTreeMap<String, TableEntry>, String> {
    let blob = corpus_blob();
    let (strings, meta) = (blob.strings(0), blob.words(2));
    let format = strings.get(meta.get(0));
    if format != GRAMMAR_CORPUS_FORMAT { return Err(format!("unexpected grammar corpus format {format:?}")); }
    let (table_rows, def_rows, entry_rows) = (blob.rows(3, 3), blob.rows(4, 2), blob.rows(5, ENTRY_WIDTH));
    let (str_pool, strip_pool, map_pool) = (blob.words(6), blob.rows(7, 2), blob.rows(8, 3));
    let str_run = |s, l| str_pool.run(s, l).map(|sid| strings.get(sid).to_owned()).collect::<Vec<_>>();
    let pair_map = |rows: &table::Rows, s: u32, l: u32| -> HashMap<String, String> {
        (s as usize..(s + l) as usize).map(|i| (strings.get(rows.get(i, 0)).to_owned(), strings.get(rows.get(i, 1)).to_owned())).collect()
    };
    let table_defs: Vec<_> = (0..table_rows.len()).map(|r| Arc::new(pair_map(&def_rows, table_rows.get(r, 1), table_rows.get(r, 2)))).collect();
    let mut result = BTreeMap::new();
    for row in 0..entry_rows.len() {
        let g = |col| entry_rows.get(row, col);
        let gs = |col| strings.get(g(col)).to_owned();
        let id = gs(0);
        let mut map: HashMap<String, HashMap<String, String>> = HashMap::new();
        for m in g(9) as usize..(g(9) + g(10)) as usize {
            map.entry(strings.get(map_pool.get(m, 0)).to_owned()).or_default()
                .insert(strings.get(map_pool.get(m, 1)).to_owned(), strings.get(map_pool.get(m, 2)).to_owned());
        }
        let entry = GrammarEntry {
            id: id.clone(), pattern: gs(2), flags: gs(3), rust: g(4) != 0,
            canonical: CanonicalRules { lowercase: str_run(g(5), g(6)), strip: pair_map(&strip_pool, g(7), g(8)), map },
        };
        if result.insert(id.clone(), TableEntry { entry, defs: Arc::clone(&table_defs[g(1) as usize]) }).is_some() {
            return Err(format!("duplicate grammar entry id {id:?}"));
        }
    }
    Ok(result)
}

pub fn load_tables() -> Result<&'static BTreeMap<String, TableEntry>> {
    static TABLES: OnceLock<std::result::Result<BTreeMap<String, TableEntry>, String>> = OnceLock::new();
    TABLES.get_or_init(load_static_tables).as_ref().map_err(|m| Error::Message(m.clone()))
}

static DEF_REFERENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{([A-Za-z_][A-Za-z0-9_]*)\}\}").unwrap());

pub fn expand_pattern(source: &str, defs: &HashMap<String, String>) -> Result<String> {
    if !source.contains("{{") { return Ok(source.to_owned()); }
    let mut output = source.to_owned();
    for _ in 0..11 {
        let (mut cursor, mut next) = (0, None::<String>);
        for captures in DEF_REFERENCE.captures_iter(&output) {
            let (matched, name) = (captures.get(0).expect("whole def reference"), captures.get(1).expect("def name").as_str());
            let replacement = defs.get(name).ok_or_else(|| Error::Message(format!("grammar def {{{{{name}}}}} is not defined")))?;
            let buf = next.get_or_insert_with(|| String::with_capacity(output.len()));
            buf.push_str(&output[cursor..matched.start()]);
            buf.push_str(replacement);
            cursor = matched.end();
        }
        let Some(mut next) = next else { return Ok(output); };
        next.push_str(&output[cursor..]);
        if next == output { return Ok(output); }
        output = next;
    }
    Err(Error::Message("grammar defs reference each other in a cycle".to_owned()))
}

fn push_boundary(output: &mut String, word: &str, negate: bool) {
    let ((a, b), (c, d)) = if negate { (("(?<=[", "(?=["), ("(?<![", "(?![")) } else { (("(?<![", "(?=["), ("(?<=[", "(?![")) };
    for part in ["(?:", a, word, "])", b, word, "])|", c, word, "])", d, word, "]))"] { output.push_str(part); }
}

fn expand_portable_with_boundaries(
    source: &str, whitespace: &str, word: &str, digits: &str, fixed_boundaries: Option<(&str, &str)>,
) -> Result<String> {
    let bytes = source.as_bytes();
    let mut output = String::with_capacity(source.len());
    let (mut in_class, mut index, mut copy_from) = (false, 0usize, 0usize);
    while index < bytes.len() {
        let b = bytes[index];
        if b == b'\\' && index + 1 < bytes.len() {
            let next = bytes[index + 1];
            if next < 0x80 {
                let class_frag = match next {
                    b's' | b'S' => Some((whitespace, next == b'S')),
                    b'w' | b'W' => Some((word, next == b'W')),
                    b'd' | b'D' => Some((digits, next == b'D')),
                    _ => None,
                };
                if let Some((fragment, neg)) = class_frag {
                    if neg && in_class {
                        return Err(Error::Message(format!("\\{} inside a character class cannot be expanded portably", next as char)));
                    }
                    output.push_str(&source[copy_from..index]);
                    output.push_str(if neg { "[^" } else if !in_class { "[" } else { "" });
                    output.push_str(fragment);
                    if neg || !in_class { output.push(']'); }
                    index += 2; copy_from = index; continue;
                }
                if next == b'B' && in_class {
                    return Err(Error::Message("\\B inside a character class cannot be expanded portably".to_owned()));
                }
                if matches!(next, b'b' | b'B') && !in_class {
                    let neg = next == b'B';
                    output.push_str(&source[copy_from..index]);
                    if let Some((wb, wnb)) = fixed_boundaries { output.push_str(if neg { wnb } else { wb }); }
                    else { push_boundary(&mut output, word, neg); }
                    index += 2; copy_from = index; continue;
                }
                index += 2; continue;
            }
            index += 1 + source[index + 1..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        if b == b'[' && !in_class { in_class = true; } else if b == b']' && in_class { in_class = false; }
        index += if b < 0x80 { 1 } else { source[index..].chars().next().map_or(1, char::len_utf8) };
    }
    output.push_str(&source[copy_from..]);
    Ok(output)
}

pub fn expand_portable(source: &str) -> Result<String> {
    expand_portable_with_boundaries(source, SOURCE_WHITESPACE, SOURCE_WORD, "0-9", None)
}

#[inline]
fn opposite_ascii_byte(b: u8) -> u8 { if b.is_ascii_lowercase() { b.to_ascii_uppercase() } else { b.to_ascii_lowercase() } }

#[inline]
fn escape_byte_end(source: &str, bytes: &[u8], index: usize) -> usize {
    let next = bytes[index + 1];
    if next < 0x80 && next != b'u' && next != b'x' { return index + 2; }
    let n = match next {
        b'u' if source[index..].chars().nth(5).is_some() => 6,
        b'x' if source[index..].chars().nth(3).is_some() => 4,
        _ => 2,
    };
    source[index..].char_indices().nth(n).map_or(source.len(), |(rel, _)| index + rel)
}

fn push_escape_or_non_ascii(source: &str, bytes: &[u8], index: &mut usize, output: &mut String) -> bool {
    let b = bytes[*index];
    if b == b'\\' && *index + 1 < bytes.len() {
        let end = escape_byte_end(source, bytes, *index);
        output.push_str(&source[*index..end]); *index = end; return true;
    }
    if b >= 0x80 {
        let start = *index;
        *index += 1;
        while *index < bytes.len() && bytes[*index] >= 0x80 { *index += 1; }
        output.push_str(&source[start..*index]); return true;
    }
    false
}

fn casefold_class(source: &str, bytes: &[u8], index: &mut usize, output: &mut String) {
    output.push('['); *index += 1;
    while *index < bytes.len() {
        let b = bytes[*index];
        if b == b']' { output.push(']'); *index += 1; return; }
        if push_escape_or_non_ascii(source, bytes, index, output) { continue; }
        if b.is_ascii_alphabetic() && *index + 2 < bytes.len() && bytes[*index + 1] == b'-' && bytes[*index + 2].is_ascii_alphabetic() {
            let end = bytes[*index + 2];
            for ch in [b, b'-', end, opposite_ascii_byte(b), b'-', opposite_ascii_byte(end)] { output.push(ch as char); }
            *index += 3; continue;
        }
        output.push(b as char);
        if b.is_ascii_alphabetic() { output.push(opposite_ascii_byte(b) as char); }
        *index += 1;
    }
}

fn expand_ascii_case_insensitive(source: &str) -> String {
    let (bytes, mut output, mut index) = (source.as_bytes(), String::with_capacity(source.len() * 2), 0usize);
    while index < bytes.len() {
        let b = bytes[index];
        if b == b'[' { casefold_class(source, bytes, &mut index, &mut output); continue; }
        if push_escape_or_non_ascii(source, bytes, &mut index, &mut output) { continue; }
        if b == b'(' && bytes.get(index + 1) == Some(&b'?') && bytes.get(index + 2) == Some(&b'<')
            && bytes.get(index + 3).is_some_and(|v| v.is_ascii_alphabetic() || *v == b'_')
        {
            let end = source[index..].find('>').map_or(bytes.len(), |rel| index + rel + 1);
            output.push_str(&source[index..end]); index = end; continue;
        }
        if b.is_ascii_alphabetic() { for ch in [b'[', b, opposite_ascii_byte(b), b']'] { output.push(ch as char); } }
        else { output.push(b as char); }
        index += 1;
    }
    output
}

/// Replaces `\p{...}`/`\P{...}` escapes so they exclude `OTHER_SCRIPTS` (while `\p{L}` includes them).
fn within_scripts(source: &str) -> String {
    let (mut output, mut rest) = (String::with_capacity(source.len()), source);
    while let Some(at) = rest.find('\\') {
        let escape = &rest[at..];
        let property = (escape.starts_with(r"\p{") || escape.starts_with(r"\P{")).then(|| escape.find('}')).flatten();
        output.push_str(&rest[..at]);
        match property {
            Some(end) => {
                let open = if escape.starts_with(r"\P") { "[^[" } else { "[[" };
                let extra = if matches!(&escape[3..end], "L" | "Letter") { grammar_word::OTHER_SCRIPTS } else { "" };
                for p in [open, r"\p", &escape[2..=end], "&&[^", grammar_word::OTHER_SCRIPTS, "]]", extra, "]"] { output.push_str(p); }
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

static UNICODE_CLASS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\[pP]\{").unwrap());
static INLINE_FLAGS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(\?([a-zA-Z-]+)[:)]").unwrap());
static CONDITIONAL_GROUP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[^\\])\(\?\(").unwrap());

fn collect_pattern_violations(source: &str, first_only: bool) -> Vec<String> {
    let mut violations = Vec::new();
    let mut push = |msg: &str| { violations.push(msg.to_owned()); first_only };
    if source.contains("(?P") && push("(?P named-group syntax: author JS-style (?<name>...)") { return violations; }
    if UNICODE_CLASS_RE.is_match(source) && push("\\p{...} classes: unsupported in re") { return violations; }
    for captures in INLINE_FLAGS_RE.captures_iter(source) {
        if push(&format!("inline flags (?{}...: banned", &captures[1])) { return violations; }
    }
    if CONDITIONAL_GROUP_RE.is_match(source) && push("conditional groups: not portable") { return violations; }
    if source.contains(r"\u{") { push("braced \\u{...} escape: JS-only; use \\uXXXX or the literal"); }
    violations
}

fn entry_source(entry: &GrammarEntry, defs: &HashMap<String, String>, ecmascript: bool, fixed_bounds: bool) -> Result<String> {
    if !entry.flags.chars().all(|flag| matches!(flag, 'i' | 'm' | 's')) {
        return Err(Error::Message(format!("{}: flags must be a subset of \"ims\"", entry.id)));
    }
    let expanded = expand_pattern(&entry.pattern, defs)?;
    if entry.rust { return Ok(expanded); }
    if let Some(violation) = collect_pattern_violations(&expanded, true).into_iter().next() {
        return Err(Error::Message(format!("{}: {violation}", entry.id)));
    }
    let source = if entry.flags.contains('i') { expand_ascii_case_insensitive(&expanded) } else { expanded };
    let (ws, word) = if ecmascript { (ECMASCRIPT_WHITESPACE, ECMASCRIPT_WORD) } else { (SOURCE_WHITESPACE, SOURCE_WORD) };
    expand_portable_with_boundaries(&source, ws, word, "0-9", fixed_bounds.then_some((r"(?-u:\b)", r"(?-u:\B)")))
}

fn build_linear(
    label: &str, pattern: &str, flags: &str, case_insensitive: bool, unicode: bool, limits: Option<(usize, usize)>,
) -> Result<Regex> {
    let (_, m, s) = flags_ims(flags);
    let mut b = LinearRegexBuilder::new(pattern);
    b.case_insensitive(case_insensitive).multi_line(m).dot_matches_new_line(s).unicode(unicode);
    if let Some((dfa, size)) = limits { b.dfa_size_limit(dfa).size_limit(size); }
    b.build().map_err(|e| Error::Message(format!("{label}: {e}")))
}

fn compile_backtracking_entry(entry: &GrammarEntry, defs: &HashMap<String, String>, ecmascript: bool) -> Result<FancyRegex> {
    let portable = within_scripts(&entry_source(entry, defs, ecmascript, false)?);
    let (ci, m, s) = flags_ims(&entry.flags);
    RegexBuilder::new(&portable).unicode_mode(true).case_insensitive(entry.rust && ci).multi_line(m).dot_matches_new_line(s)
        .backtrack_limit(10_000_000).seek(true).build()
        .map_err(|e| Error::Message(format!("{}: does not compile in Rust: {e}", entry.id)))
}

fn compile_ecmascript_entry(entry: &GrammarEntry, defs: &HashMap<String, String>, limits: Option<(usize, usize)>) -> Result<CompiledEcmascriptGrammar> {
    let portable = within_scripts(&entry_source(entry, defs, true, true)?);
    build_linear(&format!("{}: does not compile in Rust", entry.id), &portable, &entry.flags, entry.rust && entry.flags.contains('i'), true, limits)
}

/// Linear grammar queried for its first match/group start or match existence via `regex::Regex`.
pub struct StartGrammar { regex: Regex, groups: Vec<(Box<str>, usize)>, locs: Pool<Option<CaptureLocations>> }

impl StartGrammar {
    fn from_regex(regex: Regex) -> Self {
        let groups = regex.capture_names().enumerate().filter_map(|(i, n)| n.map(|n| (n.into(), i))).collect();
        Self { regex, groups, locs: Pool::new(|| None) }
    }
    pub fn is_match(&self, text: &str) -> bool { self.regex.is_match(text) }
    /// Start byte offset of the first match or `group`.
    pub fn start(&self, group: Option<&str>, text: &str) -> Option<usize> {
        let Some(name) = group else { return self.regex.find(text).map(|m| m.start()); };
        let idx = self.groups.iter().find(|(n, _)| &**n == name).expect("a group this grammar was compiled to read").1;
        let mut slot = self.locs.get();
        let locs = slot.get_or_insert_with(|| self.regex.capture_locations());
        self.regex.captures_read(locs, text)?;
        locs.get(idx).map(|(start, _)| start)
    }
}

/// Compile an ECMAScript table entry as a [`StartGrammar`]; `groups` enables named-group capture slots.
pub fn compile_start_table_entry(entry_id: &str, _groups: bool) -> Result<StartGrammar> {
    let v = table_entry(entry_id)?;
    Ok(StartGrammar::from_regex(compile_ecmascript_entry(&v.entry, &v.defs, Some(LINEAR_LIMITS))?))
}
pub fn compile_ecmascript_pattern(id: &str, pattern: &str, flags: &str) -> Result<CompiledEcmascriptGrammar> {
    compile_ecmascript_entry(&bare_entry(id, pattern, flags), &HashMap::new(), None)
}
pub fn compile_table_entry(entry_id: &str) -> Result<FancyRegex> { let v = table_entry(entry_id)?; compile_backtracking_entry(&v.entry, &v.defs, false) }
/// ECMAScript word/whitespace rules for source patterns that require lookarounds.
pub fn compile_ecmascript_backtracking_table_entry(entry_id: &str) -> Result<FancyRegex> { let v = table_entry(entry_id)?; compile_backtracking_entry(&v.entry, &v.defs, true) }
/// Expanded pattern (and flags) for a Rust-syntax table entry.
pub fn rust_table_entry_source(entry_id: &str) -> Result<(String, String)> { let v = table_entry(entry_id)?; Ok((expand_pattern(&v.entry.pattern, &v.defs)?, v.entry.flags.clone())) }
pub fn compile_rust_table_entry(entry_id: &str) -> Result<regex::Regex> {
    let (pat, flags) = rust_table_entry_source(entry_id)?;
    build_linear(entry_id, &pat, &flags, flags_ims(&flags).0, true, Some(LINEAR_LIMITS))
}

/// An abbreviated name as a dialect-neutral pattern allowing optional periods and whitespace.
pub fn abbreviation_pattern(name: &str) -> String {
    const SPECIAL: &str = "\\^$.|?*+()[]{}/";
    let (characters, mut output, mut at) = (name.chars().collect::<Vec<_>>(), String::new(), 0);
    while at < characters.len() {
        let (character, start) = (characters[at], at);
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
            '.' => continue, '(' => r"\(\s*".to_owned(), ')' => r"\s*\)".to_owned(),
            '&' => r"\s*&\s*".to_owned(), '-' | '/' => r"\s*[-/]\s*".to_owned(), '\'' | '\u{2019}' => "['\u{2019}]".to_owned(),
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

/// A table entry's pattern with its defs, compiled as a forward match-only [`StartGrammar`].
pub fn compile_match_table_entry(entry_id: &str) -> Result<StartGrammar> {
    let v = table_entry(entry_id)?;
    let pat = expand_pattern(&v.entry.pattern, &v.defs)?;
    Ok(StartGrammar::from_regex(build_linear("grammar does not compile in Rust", &pat, "", false, true, Some(LINEAR_LIMITS))?))
}

fn table_entry(entry_id: &str) -> Result<&'static TableEntry> {
    load_tables()?.get(entry_id).ok_or_else(|| Error::Message(format!("unknown grammar entry: {entry_id}")))
}

/// Converts a reporters-db pattern to loose spacing outside character classes.
pub fn spaced(pattern: &str) -> String {
    let (mut output, mut class, mut characters) = (String::with_capacity(pattern.len()), false, pattern.chars().peekable());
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

/// An entry's automata are built once, however many of its readers compile it: each has a clone, which shares them.
pub fn compile_ecmascript_table_entry(entry_id: &str) -> Result<CompiledEcmascriptGrammar> {
    static COMPILED: Mutex<BTreeMap<String, CompiledEcmascriptGrammar>> = Mutex::new(BTreeMap::new());
    if let Some(grammar) = COMPILED.lock().unwrap().get(entry_id).cloned() { return Ok(grammar); }
    let value = table_entry(entry_id)?;
    let grammar = compile_ecmascript_entry(&value.entry, &value.defs, None)?;
    Ok(COMPILED.lock().unwrap().entry(entry_id.to_owned()).or_insert(grammar).clone())
}

/// Comma-separated enabled jurisdictions in fixed order.
#[macro_export]
macro_rules! compiled_jurisdictions { () => {
    [("canada", cfg!(feature = "canada")), ("uk", cfg!(feature = "uk")), ("us", cfg!(feature = "us")),
     ("australia", cfg!(feature = "australia")), ("new-zealand", cfg!(feature = "new-zealand")),
     ("ireland", cfg!(feature = "ireland")), ("hong-kong", cfg!(feature = "hong-kong")),
     ("singapore", cfg!(feature = "singapore")), ("south-africa", cfg!(feature = "south-africa")),
     ("india", cfg!(feature = "india")), ("malaysia", cfg!(feature = "malaysia")), ("kenya", cfg!(feature = "kenya")),
     ("nigeria", cfg!(feature = "nigeria")), ("philippines", cfg!(feature = "philippines")),
     ("caribbean", cfg!(feature = "caribbean"))
    ].iter().filter(|(_, on)| *on).map(|(name, _)| *name).collect::<Vec<_>>().join(",")
} }

#[cfg(test)]
mod tests {
    use super::*;

    fn validate_pattern(source: &str) -> Vec<String> { collect_pattern_violations(source, false) }
    fn first_pattern_violation(source: &str) -> Option<String> { collect_pattern_violations(source, true).into_iter().next() }
    fn canonical_group(entry_id: &str, group: &str, value: &str) -> Option<String> {
        Some(table_entry(entry_id).ok()?.entry.canonical.apply(group, value))
    }
    fn word_boundary() -> &'static str {
        static VALUE: LazyLock<String> = LazyLock::new(|| { let mut s = String::new(); push_boundary(&mut s, SOURCE_WORD, false); s });
        &VALUE
    }

    fn load_source_tables<T: serde::de::DeserializeOwned>() -> Result<Vec<(std::path::PathBuf, T)>> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/tables");
        let mut paths: Vec<_> = std::fs::read_dir(&dir)
            .map_err(|e| Error::Message(format!("read {}: {e}", dir.display())))?
            .filter_map(|e| e.ok().map(|e| e.path()).filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json")))
            .collect();
        paths.sort();
        paths.into_iter().map(|path| {
            let bytes = std::fs::read(&path).map_err(|e| Error::Message(format!("read {}: {e}", path.display())))?;
            Ok((path.clone(), serde_json::from_slice(&bytes).map_err(|e| Error::Message(format!("{}: {e}", path.display())))?))
        }).collect()
    }

    #[derive(serde::Deserialize)]
    struct SourceVector { input: String, groups: serde_json::Value, #[serde(default)] canonical: Option<serde_json::Value> }
    #[derive(serde::Deserialize)]
    struct SourceEntry {
        id: String, pattern: String, #[serde(default)] flags: String, #[serde(default)] rust: bool,
        #[serde(default)] vectors: Vec<SourceVector>,
    }
    #[derive(serde::Deserialize)]
    struct SourceTable { #[serde(default)] entries: Vec<SourceEntry> }

    enum Compiled { Rust(Regex), Fancy(FancyRegex) }
    impl Compiled {
        fn captures(&self, input: &str, id: &str, expected: Option<&serde_json::Map<String, serde_json::Value>>)
            -> Option<HashMap<String, Option<String>>>
        {
            let keys = || expected.into_iter().flat_map(|o| o.keys());
            match self {
                Self::Rust(p) => p.captures(input).map(|c| keys().map(|n| (n.clone(), c.name(n).map(|m| m.as_str().to_owned()))).collect()),
                Self::Fancy(p) => p.captures(input).unwrap_or_else(|e| panic!("{id}: vector failed: {e}"))
                    .map(|c| keys().map(|n| (n.clone(), c.name(n).map(|m| m.as_str().to_owned()))).collect()),
            }
        }
    }

    fn check_groups(
        failures: &mut Vec<String>, entry_id: &str, input: &str, label: &str,
        expected: &serde_json::Map<String, serde_json::Value>, actual: &HashMap<String, Option<String>>,
    ) {
        for (name, val) in expected {
            let (exp, got) = (val.as_str().map(str::to_owned), actual.get(name).cloned().flatten());
            if got != exp { failures.push(format!("{entry_id}: {input:?} {label}{name}: expected {exp:?}, got {got:?}")); }
        }
    }

    #[test]
    fn frozen_tables_vectors_and_anti_bloat_lints() {
        let tables = load_tables().unwrap();
        let mut seen = std::collections::HashSet::new();
        for (id, entry) in tables {
            assert!(seen.insert(id.as_str()), "duplicate grammar id `{id}`");
            if id.starts_with("cite.") {
                assert!(!entry.entry.pattern.trim_end().ends_with(r"[\w.]+"), "{id} ends in greedy `[\\w.]+`");
            }
        }
        let mut failures = Vec::new();
        for (_, table) in load_source_tables::<SourceTable>().unwrap() {
            for entry in table.entries {
                let id = &entry.id;
                let Some(te) = tables.get(id.as_str()) else {
                    failures.push(format!("{id}: missing from compiled grammar-corpus.bin")); continue;
                };
                if (te.entry.pattern.as_str(), te.entry.flags.as_str(), te.entry.rust)
                    != (entry.pattern.as_str(), entry.flags.as_str(), entry.rust)
                { failures.push(format!("{id}: compiled binary entry differs from source JSON")); continue; }
                let compiled = if te.entry.rust { compile_rust_table_entry(id).map(Compiled::Rust) }
                    else { compile_backtracking_entry(&te.entry, &te.defs, false).map(Compiled::Fancy) };
                let compiled = match compiled { Ok(c) => c, Err(e) => { failures.push(e.to_string()); continue; } };
                for v in &entry.vectors {
                    let matched = compiled.captures(&v.input, id, v.groups.as_object());
                    let Some(exp) = v.groups.as_object() else {
                        if matched.is_some() { failures.push(format!("{id}: {:?} expected no match", v.input)); }
                        continue;
                    };
                    let Some(mut groups) = matched else {
                        failures.push(format!("{id}: {:?} expected a match, got none", v.input)); continue;
                    };
                    check_groups(&mut failures, id, &v.input, "group ", exp, &groups);
                    if let Some(exp_c) = v.canonical.as_ref().and_then(serde_json::Value::as_object) {
                        for (n, slot) in &mut groups { if let Some(val) = slot { *val = te.entry.canonical.apply(n, val); } }
                        check_groups(&mut failures, id, &v.input, "canonical ", exp_c, &groups);
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn canonical_boundaries_modes_and_start_grammar() {
        assert_eq!(
            (canonical_group("cite.neutral", "court", "CSC").as_deref(),
             canonical_group("cite.neutral.bracketed", "court", "EWCA Civ").as_deref(),
             canonical_group("no.such.entry", "court", "SCC")),
            (Some("scc"), Some("ewcaciv"), None));
        let exp = format!("[{SOURCE_WHITESPACE}{SOURCE_WORD}]{}[^{SOURCE_WHITESPACE}][^{SOURCE_WORD}]", word_boundary());
        assert!(expand_portable(r"[\s\w]\b\S\W").unwrap() == exp && expand_portable(r"[\S]").is_err());
        let pat = compile_table_entry("ref.token").unwrap();
        assert!(pat.is_match("SUPRA").unwrap() && !pat.is_match("ſupra").unwrap() && !pat.is_match("İBID").unwrap());
        let roman = compile_ecmascript_table_entry("provision.reference.roman").unwrap();
        let ws = compile_ecmascript_pattern("test.ecmascript-space", r"^\s$", "").unwrap();
        assert!(roman.is_match("ARTICLES DÉFINIS") && ws.is_match("\u{feff}") && !ws.is_match("\u{85}"));
        for p in [
            r"(?<party>[a-z]+)[\s\w]+\b\d+\b(?<tail>\S+)", r"[A-Za-z0-9_]+\s+(?:v\.|vs\.?)\s+\w+",
            r"\u00A7\s*\d+\x20[\w\d\-]", r"(?P<bad>foo)\p{L}(?i:bar)(?(1)a|b)\u{1234}",
        ] { assert_eq!(validate_pattern(p).into_iter().next(), first_pattern_violation(p)); }
        let quoted = compile_start_table_entry("style.quoted-title", true).unwrap();
        let ref_re = compile_ecmascript_table_entry("style.quoted-title").unwrap();
        for text in [
            "plain ASCII paragraph with no quotation marks or citation titles anywhere at all in this sentence",
            "another miss with Unicode dashes — and café without title delimiter",
            "See \u{201C}Title of Work\u{201D} at page 12.", "Compare «Title» and \"Quoted Title\" here.",
        ] {
            assert_eq!(quoted.start(None, text), ref_re.find(text).map(|m| m.start()), "{text}");
            assert_eq!(quoted.start(Some("work"), text), ref_re.captures(text).and_then(|c| c.name("work")).map(|m| m.start()), "{text}");
        }
    }
}
