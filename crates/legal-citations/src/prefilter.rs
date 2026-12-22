//! Literal prefilter screening: skip grammars whose required literals are absent from the text.

use aho_corasick::AhoCorasick;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use std::ops::Deref;
use std::sync::OnceLock;

/// Declare lazily initialized grammar statics plus a `warm_grammars` helper.
macro_rules! grammars {
    (@warm screened $name:ident) => { $name.warm() };
    (@warm built $name:ident) => { std::sync::LazyLock::force(&$name); };
    ($($vis:vis $kind:ident $name:ident: $ty:ty = $init:expr;)*) => {
        $($vis static $name: std::sync::LazyLock<$ty> = std::sync::LazyLock::new(|| $init);)*
        fn warm_grammars() { $(crate::prefilter::grammars!(@warm $kind $name);)* }
    };
}
pub(crate) use grammars;

#[derive(Clone, Copy)]
pub(crate) enum Dialect {
    /// [`legal_grammar::compile_ecmascript_table_entry`].
    Linear,
    /// [`legal_grammar::compile_table_entry`].
    Backtracking,
}

impl Dialect {
    fn literals(self, id: &str) -> Option<Vec<&'static str>> {
        let entry = crate::grammar_literals::entry(id);
        match self {
            Self::Linear => entry.linear(),
            Self::Backtracking => entry.backtracking(),
        }
    }
}

/// Lazily compiled grammar gated by required literal Aho-Corasick screening.
pub(crate) struct Screened<G> {
    grammar: OnceLock<G>,
    compile: Box<dyn Fn() -> G + Send + Sync>,
    literals: Option<AhoCorasick>,
    /// The named group every match opens with.
    leading: Option<&'static str>,
}

impl<G> Screened<G> {
    fn new<I, P>(compile: impl Fn() -> G + Send + Sync + 'static, literals: Option<I>) -> Self
    where I: IntoIterator<Item = P>, P: AsRef<[u8]> {
        Self { grammar: OnceLock::new(), compile: Box::new(compile),
            literals: literals.map(|literals| AhoCorasick::new(literals).expect("grammar literals")), leading: None }
    }

    /// Bypass literal screening (for start-anchored grammars that fail immediately).
    pub(crate) fn unscreened(mut self) -> Self {
        self.literals = None;
        self
    }

    /// Whether the grammar can match `text`: false when `text` holds none of its literals.
    pub(crate) fn may_match(&self, text: &str) -> bool {
        self.literals.as_ref().is_none_or(|literals| literals.is_match(text))
    }

    fn grammar(&self) -> &G { self.grammar.get_or_init(|| (self.compile)()) }

    /// Compile the grammar now ([`crate::warm`]).
    pub(crate) fn warm(&self) { self.grammar(); }
}

impl<G> Deref for Screened<G> {
    type Target = G;
    fn deref(&self) -> &G { self.grammar() }
}

fn or_panic<T>(result: legal_grammar::Result<T>) -> T { result.unwrap_or_else(|error| panic!("{error}")) }

/// A table entry compiled as an ECMAScript (linear-time) grammar; a corpus that cannot compile its own entry is a bug.
pub(crate) fn linear(id: &str) -> CompiledEcmascriptGrammar { or_panic(legal_grammar::compile_ecmascript_table_entry(id)) }

/// A table entry compiled as a backtracking grammar.
pub(crate) fn backtracking(id: &str) -> CompiledGrammar { or_panic(legal_grammar::compile_table_entry(id)) }

impl Screened<CompiledGrammar> {
    /// [`legal_grammar::compile_table_entry`] with its literals.
    pub(crate) fn backtracking(id: &'static str) -> Self {
        Self::new(move || backtracking(id), Dialect::Backtracking.literals(id))
    }

    pub(crate) fn captures_all<'t>(&'t self, text: &'t str) -> impl Iterator<Item = fancy_regex::Result<legal_grammar::GrammarCaptures<'t>>> + 't {
        self.may_match(text).then(|| self.grammar().captures_iter(text)).into_iter().flatten()
    }
}

/// A screened grammar asked where a named group starts in its first match in a text.
pub(crate) trait GroupStart {
    fn group_start(&self, group: &str, text: &str) -> Option<usize>;
}

impl GroupStart for Screened<CompiledEcmascriptGrammar> {
    /// A group every match opens with starts where the match does, which needs no capture engine.
    fn group_start(&self, group: &str, text: &str) -> Option<usize> {
        if self.leading == Some(group) {
            self.find_screened(text).map(|found| found.start())
        } else { self.captures_screened(text).and_then(|captures| captures.name(group)).map(|found| found.start()) }
    }
}

impl Screened<legal_grammar::StartGrammar> {
    /// [`legal_grammar::compile_start_table_entry`] with literal screening.
    pub(crate) fn start(id: &'static str) -> Self {
        let leading = crate::grammar_literals::entry(id).leading();
        let groups = leading.is_none();
        let mut screened = Self::new(move || or_panic(legal_grammar::compile_start_table_entry(id, groups)), Dialect::Linear.literals(id));
        screened.leading = leading;
        screened
    }
}

impl GroupStart for Screened<legal_grammar::StartGrammar> {
    fn group_start(&self, group: &str, text: &str) -> Option<usize> {
        if !self.may_match(text) { return None; }
        self.grammar().start((self.leading != Some(group)).then_some(group), text)
    }
}

impl Screened<CompiledEcmascriptGrammar> {
    /// [`legal_grammar::compile_ecmascript_table_entry`] with its literals.
    pub(crate) fn linear(id: &'static str) -> Self {
        let mut screened = Self::new(move || linear(id),
            Dialect::Linear.literals(id));
        screened.leading = crate::grammar_literals::entry(id).leading();
        screened
    }

    pub(crate) fn find_all<'t>(&'t self, text: &'t str) -> impl Iterator<Item = regex::Match<'t>> + 't {
        self.may_match(text).then(|| self.grammar().find_iter(text)).into_iter().flatten()
    }

    pub(crate) fn captures_all<'t>(&'t self, text: &'t str) -> impl Iterator<Item = regex::Captures<'t>> + 't {
        self.may_match(text).then(|| self.grammar().captures_iter(text)).into_iter().flatten()
    }

    pub(crate) fn captures_screened<'t>(&self, text: &'t str) -> Option<regex::Captures<'t>> {
        if self.may_match(text) { self.grammar().captures(text) } else { None }
    }

    pub(crate) fn find_screened<'t>(&self, text: &'t str) -> Option<regex::Match<'t>> {
        if self.may_match(text) { self.grammar().find(text) } else { None }
    }

    pub(crate) fn is_match_screened(&self, text: &str) -> bool { self.may_match(text) && self.grammar().is_match(text) }
}

/// Build a DFA-backed Aho-Corasick automaton.
pub(crate) fn dfa_ac<I, P>(ci: bool, pats: I) -> AhoCorasick
where I: IntoIterator<Item = P>, P: AsRef<[u8]> {
    AhoCorasick::builder().ascii_case_insensitive(ci)
        .kind(Some(aho_corasick::AhoCorasickKind::DFA)).build(pats).expect("dfa automaton")
}

/// Shared linear-with-backtracking fallback regex wrapper (`named.rs`, `find/forms.rs`).
pub(crate) enum CompiledRegex {
    Linear(CompiledEcmascriptGrammar),
    Backtracking(CompiledGrammar),
}

impl CompiledRegex {
    pub(crate) fn from_python(pattern: &str) -> Self {
        let rust_pat = pattern.replace("(?P<", "(?<");
        regex::RegexBuilder::new(&rust_pat).size_limit(4 << 20).dfa_size_limit(4 << 20).build().map(Self::Linear)
            .unwrap_or_else(|_| Self::Backtracking(legal_grammar::compile_python_pattern(pattern, "")
                .unwrap_or_else(|error| panic!("shape {pattern}: {error}"))))
    }

    pub(crate) fn capture_into<'r>(
        &'r self, text: &str, offset: usize, into: &mut Vec<(&'r str, std::ops::Range<usize>)>, marker: &str,
    ) -> Option<(std::ops::Range<usize>, Option<usize>)> {
        macro_rules! read_caps {
            ($re:expr, $caps:expr) => {{
                let caps = $caps?;
                let found = caps.name(marker)?.range();
                let short_at = caps.name("__short_at").map(|m| m.start());
                for name in $re.capture_names().flatten().filter(|n| !n.starts_with("__")) {
                    if let Some(m) = caps.name(name) { into.push((name, offset + m.start()..offset + m.end())); }
                }
                Some((found, short_at))
            }};
        }
        match self {
            Self::Linear(re) => read_caps!(re, re.captures(text)),
            Self::Backtracking(re) => read_caps!(re, re.captures(text).ok().flatten()),
        }
    }

    pub(crate) fn captures_iter_into(
        &self, text: &str, offset: usize,
        mut on_match: impl FnMut(std::ops::Range<usize>, Option<std::ops::Range<usize>>, Vec<(String, std::ops::Range<usize>)>),
    ) {
        macro_rules! scan_caps {
            ($re:expr, $iter:expr) => {
                for caps in $iter {
                    let cm = caps.name("__core").unwrap();
                    let rep = caps.name("reporter").map(|m| offset + m.start()..offset + m.end());
                    let read = $re.capture_names().flatten().filter(|n| !n.starts_with("__"))
                        .filter_map(|n| caps.name(n).map(|m| (n.to_owned(), offset + m.start()..offset + m.end()))).collect();
                    on_match(offset + cm.start()..offset + cm.end(), rep, read);
                }
            };
        }
        match self {
            Self::Linear(re) => scan_caps!(re, re.captures_iter(text)),
            Self::Backtracking(re) => scan_caps!(re, re.captures_iter(text).flatten()),
        }
    }

    pub(crate) fn form_matches(&'static self, text: &str, captures: bool)
        -> Vec<(std::ops::Range<usize>, Vec<(&'static str, std::ops::Range<usize>)>)>
    {
        macro_rules! read_hits {
            ($g:expr, $finds:expr, $caps:expr) => {{
                if !captures {
                    $finds.map(|f| (f.range(), Vec::new())).collect()
                } else {
                    $caps.map(|c| {
                        let gs = $g.capture_names().flatten().filter_map(|n| c.name(n).map(|m| (n, m.range())));
                        (c.get(0).unwrap().range(), gs.collect())
                    }).collect()
                }
            }};
        }
        match self {
            Self::Linear(g) => read_hits!(g, g.find_iter(text), g.captures_iter(text)),
            Self::Backtracking(g) => read_hits!(g, g.find_iter(text).flatten(), g.captures_iter(text).flatten()),
        }
    }
}
