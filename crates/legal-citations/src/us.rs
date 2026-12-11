//! eyecite's reporter extractors and their whitespace-insensitive prefilter.
use crate::model::{Fields, SourceEdition, SourceReporter};
use aho_corasick::AhoCorasick;
use chrono::Datelike;
use legal_grammar::CompiledGrammar;
use crate::us_extractors::extractors;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use crate::prefilter::Screened;
use std::sync::{LazyLock, OnceLock};

/// Linear `regex::Regex` when an extractor has no lookaround/backreference; `fancy_regex` fallback otherwise.
enum UsRegex {
    Linear(regex::Regex),
    Backtracking(Box<CompiledGrammar>),
}

impl UsRegex {
    fn compile(index: usize, pattern: &str, ecmascript: bool) -> Self {
        let rust_pat = if ecmascript {
            pattern.to_owned()
        } else {
            pattern.replace("(?P<", "(?<").replace("{,", "{0,")
        };
        if let Ok(re) = regex::RegexBuilder::new(&rust_pat)
            .size_limit(4 << 20)
            .dfa_size_limit(4 << 20)
            .build()
        {
            return Self::Linear(re);
        }
        let compiled = if ecmascript {
            legal_grammar::compile_ecmascript_backtracking_pattern("source extractor", pattern, "")
        } else {
            legal_grammar::compile_python_pattern(pattern, "")
        };
        Self::Backtracking(Box::new(
            compiled.unwrap_or_else(|error| panic!("reporter extractor {index}: {error}")),
        ))
    }
}

/// What an extractor builds the first time a text names its reporter: the literals one of which every
/// match of its pattern contains, the compiled pattern, and the editions it reads exactly and (the others) by variation.
#[derive(Default)]
struct Compiled {
    literals: OnceLock<Option<AhoCorasick>>,
    pattern: OnceLock<UsRegex>,
    editions: OnceLock<(Vec<SourceEdition>, Vec<SourceEdition>)>,
}

static COMPILED: LazyLock<Box<[Compiled]>> = LazyLock::new(||
    (0..extractors().len()).map(|_| Compiled::default()).collect());

fn edition(index: usize) -> SourceEdition {
    let edition = extractors().edition(index);
    SourceEdition {
        short_name: edition.short_name.to_owned(),
        reporter: SourceReporter {
            short_name: edition.reporter_short_name.to_owned(),
            name: edition.reporter_name.to_owned(),
            cite_type: edition.cite_type.to_owned(),
            source: edition.source.to_owned(),
        },
        start: edition.start.map(str::to_owned),
        end: edition.end.map(str::to_owned),
    }
}

/// `exact`'s editions, then `variations`' that are not exact, each once.
fn editions(exact: impl Iterator<Item = usize>, variations: impl Iterator<Item = usize>) -> (Vec<SourceEdition>, Vec<SourceEdition>) {
    let (mut exact_editions, mut variation_editions) = (Vec::new(), Vec::new());
    join(&mut exact_editions, exact.map(edition));
    join(&mut variation_editions, variations.map(edition).filter(|edition| !exact_editions.contains(edition)));
    (exact_editions, variation_editions)
}

fn join(into: &mut Vec<SourceEdition>, editions: impl IntoIterator<Item = SourceEdition>) {
    for edition in editions { if !into.contains(&edition) { into.push(edition); } }
}

fn compact(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            if !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c | 0x1c..=0x1f) {
                out.push(b as char);
            }
            i += 1;
        } else {
            let c = text[i..].chars().next().unwrap();
            if !crate::text::python_whitespace(c) {
                out.push(c);
            }
            i += c.len_utf8();
        }
    }
    out
}

/// The extractors the standard scan ([`crate::named`]) does not read (laws, custom forms, journals' own forms, the
/// always-on U.S.C. form), found by the reporter names a text writes (read without whitespace): an automaton of their
/// names, the extractors each name selects, and those that need no name.
struct Filter {
    automaton: AhoCorasick,
    indices: Vec<Vec<usize>>,
    unfiltered: Vec<usize>,
}

impl Filter {
    fn new() -> Self {
        let mut strings: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut unfiltered = Vec::new();
        for index in (0..extractors().len()).filter(|&index| !extractors().get(index).standard() || extractors().get(index).ecmascript()) {
            let extractor = extractors().get(index);
            if extractor.strings().next().is_none() { unfiltered.push(index); }
            for string in extractor.strings() {
                strings.entry(compact(string)).or_default().push(index);
            }
        }
        let automaton = AhoCorasick::builder()
            .kind(Some(aho_corasick::AhoCorasickKind::DFA))
            .build(strings.keys())
            .expect("reporter prefilter");
        Filter { automaton, indices: strings.into_values().collect(), unfiltered }
    }

    /// The extractors a text may match, each once however often the text writes its name.
    fn selected(&self, text: &str) -> Vec<usize> {
        let mut selected = self.unfiltered.clone();
        let mut seen = vec![false; self.indices.len()];
        for matched in self.automaton.find_overlapping_iter(&compact(text)) {
            let pat = matched.pattern().as_usize();
            if !seen[pat] {
                seen[pat] = true;
                selected.extend_from_slice(&self.indices[pat]);
            }
        }
        selected.sort_unstable();
        selected.dedup();
        selected
    }
}

static FILTER: LazyLock<Filter> = LazyLock::new(Filter::new);

pub(crate) struct Match {
    pub span: Range<usize>,
    pub fields: Fields,
    pub short_at: Option<usize>,
    short: bool,
    ecmascript: bool,
}

// Eyecite token_is_from_nominative_reporter: source tagging is incomplete.
fn nominative(fields: &Fields) -> bool {
    fields.exact_editions.first().or(fields.variation_editions.first())
        .is_some_and(|edition| matches!(edition.reporter.short_name.as_str(),
            "Thompson" | "Cooke" | "Holmes" | "Olcott" | "Chase" |
            "Gilmer" | "Bee" | "Deady" | "Taney"))
}

impl Match {
    fn merge(&mut self, other: &Self) -> bool {
        if self.span != other.span || self.short != other.short
            || self.fields.source_groups != other.fields.source_groups { return false; }
        join(&mut self.fields.exact_editions, other.fields.exact_editions.iter().cloned());
        join(&mut self.fields.variation_editions, other.fields.variation_editions.iter().cloned());
        self.fields.variation_editions.retain(|edition| !self.fields.exact_editions.contains(edition));
        true
    }
}

static CANDIDATE: LazyLock<regex::Regex> = LazyLock::new(||
    legal_grammar::compile_ecmascript_table_entry("cite.us.reporter.candidate").unwrap());
/// A core reporters-db names as a journal's, by a name it gives no reporter of its own (a shared spelling is a report's).
pub(crate) fn is_journal(core: &str) -> bool {
    CANDIDATE.captures(core).is_some_and(|captures| {
        let citation = captures.name("citation").unwrap();
        let surface = captures["reporter"].chars().filter(|c| !crate::text::javascript_whitespace(*c)).collect::<String>();
        let registry = crate::registry::registry();
        citation.start() == 0 && citation.end() == core.len()
            && registry.any_journal_by_surface(&surface, |journal| journal.source() == "reporters-db")
            && !registry.any_reporter_by_surface(&surface, |reporter, _| reporter.source() == "reporters-db")
    })
}

type EditionSet = (bool, BTreeSet<usize>, BTreeSet<usize>);

/// Each reporter name, without whitespace, the extractors read: whether a standard (`$volume $reporter,? $page`) one
/// reads it, and the report and journal editions the extractors reading it read exactly and by variation.
static EDITIONS: LazyLock<BTreeMap<String, EditionSet>> = LazyLock::new(|| {
    let reported = |index: &usize| matches!(extractors().edition(*index).source, "reporters" | "journals");
    let mut map = BTreeMap::<String, EditionSet>::new();
    for index in 0..extractors().len() {
        let extractor = extractors().get(index);
        for surface in extractor.strings() {
            let entry = map.entry(compact(surface)).or_default();
            entry.0 |= extractor.standard() && !extractor.ecmascript();
            entry.1.extend(extractor.exact().filter(reported));
            entry.2.extend(extractor.variations().filter(reported));
        }
    }
    map
});

/// The US forms' reading of a report the named scan read ([`crate::named`]), as the standard extractor of its reporter
/// would read it: where it is that extractor's template, a volume, one space and the name (not a year in brackets
/// before the name, "[1956] S.C.R. 3"), and its name, its whitespace dropped, is a standard extractor's surface, from
/// its volume, with that extractor's editions.
pub(crate) fn named_match(text: &str, named: &crate::named::Named) -> Option<Match> {
    let Some((true, exact, variations)) = EDITIONS.get(&compact(&text[named.name.clone()])) else { return None };
    let head = text[named.span.start..named.name.start].strip_suffix(' ')?;
    let digits = head.len() - head.trim_end_matches(|character: char| character.is_ascii_digit()).len();
    // Before the volume, the report's head holds only the year its writer gives ("(1981), 401 U.S. 424"), not words of
    // its own name ("L.R. 1 Ex. 265" is no report of the Exchequer by its volume).
    let before = head[..head.len() - digits].trim_end();
    if digits == 0 || !(before.is_empty() || before.ends_with([')', ']', ','])) { return None; }
    let start = named.span.start + head.len() - digits;
    let (exact_editions, variation_editions) = editions(exact.iter().copied(), variations.iter().copied());
    let fields = Fields {
        source_groups: ["volume", "reporter", "page"].into_iter().map(|name| (name.to_owned(), named.group(text, name).map(str::to_owned))).collect(),
        exact_editions, variation_editions,
        ..Fields::default()
    };
    let short_at = named.short_at.map(|at| named.span.start + at - start);
    Some(Match { span: start..named.span.end, fields, short_at, short: short_at.is_some(), ecmascript: true })
}

static CUE: LazyLock<Screened<regex::Regex>> = LazyLock::new(|| Screened::linear("cite.us.fallback-cue"));
fn fallback_ranges(text: &str) -> BTreeSet<(usize, usize)> {
    CUE.find_all(text).map(|cue| (
        text[..cue.start()].rfind('\n').map_or(0, |at| at + 1),
        text[cue.end()..].find('\n').map_or(text.len(), |at| cue.end() + at),
    )).collect()
}

static COMMON: LazyLock<Screened<legal_grammar::AsciiBoundedGrammar>> = LazyLock::new(|| Screened::new(
        || legal_grammar::compile_ascii_bounded_table_entry("cite.us.law.common").unwrap(),
        crate::grammar_literals::entry("cite.us.law.common").ascii()));

/// An extractor compiled the first time a text holds its literals, or none when the text holds none of them.
fn compiled(index: usize, text: &str) -> Option<&'static UsRegex> {
    let extractor = extractors().get(index);
    let compiled = &COMPILED[index];
    let literals = compiled.literals.get_or_init(|| crate::grammar_literals::extractor(index)
        .map(|literals| AhoCorasick::new(literals).expect("reporter extractor literals")));
    if literals.as_ref().is_some_and(|literals| !literals.is_match(text)) { return None; }
    Some(compiled.pattern.get_or_init(|| UsRegex::compile(index, extractor.pattern(), extractor.ecmascript())))
}

/// The reporters-db table (`reporters`, `laws` or `journals`) an extractor's editions come from.
fn source(index: usize) -> &'static str {
    let extractor = extractors().get(index);
    extractor.exact().chain(extractor.variations()).next().map_or("", |edition| extractors().edition(edition).source)
}

/// A law's or custom reporter's extractor: one reading a citation by a form of its own, not the standard one.
fn extended_form(index: usize) -> bool {
    let extractor = extractors().get(index);
    !extractor.ecmascript() && !extractor.standard() && source(index) != "journals"
}

/// Each citation an extractor reads in a text, every one from where the one before it ends, so that one boundary
/// character between two is read as both's.
fn extractor_spans(index: usize, text: &str) -> Vec<Range<usize>> {
    let Some(pattern) = compiled(index, text) else { return Vec::new() };
    let mut spans = Vec::new();
    let mut from = 0;
    match pattern {
        UsRegex::Linear(re) => {
            while let Some(m) = re.find_at(text, from) {
                let slice = &text[m.start()..m.end()];
                let core = re
                    .captures(slice)
                    .and_then(|caps| caps.name("__citation"))
                    .map(|c| m.start() + c.start()..m.start() + c.end())
                    .unwrap_or_else(|| m.range());
                let end = core.end;
                spans.push(core);
                from = if end > from { end } else { from + text[from..].chars().next().map_or(1, char::len_utf8) };
                if from > text.len() { break; }
            }
        }
        UsRegex::Backtracking(re) => {
            while let Ok(Some(captures)) = re.captures_from_pos(text, from) {
                let core = captures.name("__citation").expect("source citation span");
                spans.push(core.start()..core.end());
                from = if core.end() > from { core.end() } else { from + text[from..].chars().next().map_or(1, char::len_utf8) };
                if from > text.len() { break; }
            }
        }
    }
    spans
}

/// Whether a core is all one law citation: the common law grammar's, or a law extractor's.
pub(crate) fn is_law(core: &str) -> bool {
    let whole = |span: &Range<usize>| span.start == 0 && span.end == core.len();
    common_law_spans(core).iter().any(whole) || FILTER.selected(core).into_iter()
        .any(|index| extended_form(index) && source(index) == "laws" && extractor_spans(index, core).iter().any(whole))
}

pub(crate) fn common_law_spans(text: &str) -> Vec<Range<usize>> {
    if COMMON.may_match(text) { COMMON.find_spans(text) } else { Vec::new() }
}

/// Citation-hit evidence for excerpt scoring, before identity or metadata.
/// Its four extended grammars only run on the original cue-selected lines. The standard reports are the named rows'
/// ([`crate::find::named_reports`]).
pub(crate) fn citation_spans(text: &str, extended: bool) -> Vec<Range<usize>> {
    let mut spans = common_law_spans(text);
    if extended {
        for (start, end) in fallback_ranges(text) {
            let candidate = &text[start..end];
            for index in FILTER.selected(candidate).into_iter().filter(|&index| extended_form(index)) {
                if extractors().get(index).short() && !candidate.contains(" at") { continue; }
                spans.extend(extractor_spans(index, candidate).into_iter().map(|hit| start + hit.start..start + hit.end));
            }
        }
    }
    spans
}

/// `reports`: the reports the named rows read in `text` ([`crate::find::named_reports`]), which the standard extractors'
/// readings ([`named_match`]) join.
pub(crate) fn find(text: &str, extended: bool, reports: &[crate::named::Named]) -> Vec<Match> {
    let mut found = Vec::new();
    // Each reporter name selects its extractors once, however often the text writes it; one whose pattern's literals
    // the text does not hold cannot match it.
    for index in FILTER.selected(text) {
        let extractor = extractors().get(index);
        if !extended && !extractor.standard() { continue; }
        let Some(pattern) = compiled(index, text) else { continue };
        let (exact_editions, variation_editions) = COMPILED[index].editions.get_or_init(|| editions(extractor.exact(), extractor.variations()));
        match pattern {
            UsRegex::Linear(re) => {
                for m in re.find_iter(text) {
                    let Some(captures) = re.captures(&text[m.start()..m.end()]) else { continue };
                    if !extended && captures.name("page").is_some_and(|page|
                        !page.as_str().chars().all(|c| c.is_ascii_digit() || c == '_')) { continue; }
                    let core = captures.name("__citation").expect("source citation span");
                    let fields = Fields {
                        source_groups: re.capture_names().flatten()
                            .filter(|name| !name.starts_with("__"))
                            .map(|name| (name.to_owned(), captures.name(name).map(|g| g.as_str().to_owned())))
                            .collect(),
                        exact_editions: exact_editions.clone(),
                        variation_editions: variation_editions.clone(),
                        ..Fields::default()
                    };
                    found.push(Match {
                        span: m.start() + core.start()..m.start() + core.end(),
                        fields,
                        short: extractor.short(),
                        ecmascript: extractor.ecmascript(),
                        short_at: captures.name("__short_at").map(|at| at.start() - core.start()),
                    });
                }
            }
            UsRegex::Backtracking(re) => {
                for captures in re.captures_iter(text).flatten() {
                    if !extended && captures.name("page").is_some_and(|page|
                        !page.as_str().chars().all(|c| c.is_ascii_digit() || c == '_')) { continue; }
                    let core = captures.name("__citation").expect("source citation span");
                    let fields = Fields {
                        source_groups: re.capture_names().flatten()
                            .filter(|name| !name.starts_with("__"))
                            .map(|name| (name.to_owned(), captures.name(name).map(|m| m.as_str().to_owned())))
                            .collect(),
                        exact_editions: exact_editions.clone(),
                        variation_editions: variation_editions.clone(),
                        ..Fields::default()
                    };
                    found.push(Match { span: core.start()..core.end(), fields, short: extractor.short(), ecmascript: extractor.ecmascript(),
                        short_at: captures.name("__short_at").map(|at| at.start() - core.start()) });
                }
            }
        }
    }
    found.extend(reports.iter().filter_map(|report| named_match(text, report)));
    // Preserve the pinned source token when a broader standard form also matches.
    found.sort_by_key(|m| (m.span.start, m.ecmascript, std::cmp::Reverse(m.span.end)));
    let mut kept: Vec<Match> = Vec::new();
    for candidate in found {
        if let Some(previous) = kept.last_mut() {
            if previous.merge(&candidate) { continue; }
            if previous.span.end > candidate.span.start {
                // Tokenizer.tokenize pops the nominative token where another overlaps it.
                if nominative(&previous.fields) { kept.pop(); } else { continue; }
            }
        }
        kept.push(candidate);
    }
    kept
}

/// Eyecite ResourceCitation.guess_edition, after contextual registry resolution.
pub(crate) fn finish(citation: &mut crate::Citation) {
    static CURRENT_YEAR: LazyLock<i32> = LazyLock::new(|| chrono::Utc::now().year());
    let current_year = *CURRENT_YEAR;
    citation.fields.year_number = citation.fields.year.as_deref().and_then(|year| {
        let trimmed = year.trim_matches(crate::text::python_whitespace);
        if trimmed.len() == 4 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
            trimmed.parse::<i32>().ok()
        } else {
            crate::text::decimal(trimmed).and_then(|y| y.to_string().parse::<i32>().ok())
        }
    }).filter(|year| (1600..=current_year + 1).contains(year));
    if citation.is_ambiguous()
        || (citation.fields.exact_editions.is_empty() && citation.fields.variation_editions.is_empty())
    {
        return;
    }
    static REPORTER_NAME_BY_ID: LazyLock<std::collections::HashMap<&'static str, &'static str>> =
        LazyLock::new(|| {
            crate::registry::registry()
                .reporters()
                .iter()
                .map(|reporter| (reporter.id(), reporter.name().en))
                .collect()
        });
    let registry = crate::registry::registry();
    let selected_name = citation.fields.reporter_id.as_deref()
        .and_then(|id| REPORTER_NAME_BY_ID.get(id).copied())
        .or_else(|| {
            if citation.authority != crate::Authority::Journal { return None; }
            let surface = citation.fields.reporter_canonical.as_deref().or(citation.fields.reporter.as_deref())?;
            crate::key::selected_journal(citation, registry, surface)?.name()
        });
    let fields = &mut citation.fields;
    let selected_edition = |edition: &&SourceEdition| {
        fields.reporter_canonical.as_deref().is_none_or(|canonical| canonical == edition.short_name)
            && selected_name.is_none_or(|name| name == edition.reporter.name)
    };
    let mut editions: Vec<_> = fields.exact_editions.iter().filter(selected_edition).collect();
    if editions.is_empty() {
        editions = fields.variation_editions.iter().filter(selected_edition).collect();
    }
    if editions.is_empty() { return; }
    let year = fields.year_number;
    let includes_year = |edition: &SourceEdition| {
        if let Some(year) = year.filter(|_| editions.len() > 1) {
            let bound = |value: &Option<String>| value.as_deref().and_then(|v| v.get(..4))
                .and_then(|v| v.parse::<i32>().ok());
            year <= current_year && bound(&edition.start).is_none_or(|start| start <= year)
                && bound(&edition.end).is_none_or(|end| year <= end)
        } else { true }
    };
    let viable: Vec<_> = editions.iter().copied().filter(|edition| includes_year(edition)).collect();
    if let [edition] = viable.as_slice() {
        fields.source_edition = Some((*edition).clone());
    } else {
        // Preserve the original candidates when date filtering yields no
        // unique edition. The ordinary ambiguity guard then applies equally
        // to keys, URLs, parallel grouping and short-reference resolution.
        citation.interpretations.extend(editions.iter().map(|edition| crate::Interpretation {
            kind: "source_edition".into(),
            id: format!("{}:{}:{}:{}:{}", edition.reporter.source, edition.reporter.name,
                edition.short_name, edition.start.as_deref().unwrap_or(""), edition.end.as_deref().unwrap_or("")),
            canonical: edition.short_name.clone(),
            jurisdiction: citation.jurisdiction.clone(),
            selected: false,
            reason: if includes_year(edition) { "alternative" } else { "reporter_period_conflict" }.into(),
        }));
        citation.reasons.push("ambiguous_source_edition".into());
    }
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    crate::warm_statics!(COMPILED, FILTER, CANDIDATE, EDITIONS; screened COMMON, CUE);
}
