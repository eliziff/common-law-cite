//! Which of a set of grammars can match a text at all, from one pass over it: a grammar whose every
//! match contains one of a few literal strings ([`legal_grammar::table_entry_literals`]) cannot
//! match a text that holds none of them, so it need not run there.

use aho_corasick::AhoCorasick;
use legal_grammar::{CompiledEcmascriptGrammar, CompiledGrammar};
use std::collections::HashMap;
use std::ops::Deref;
use std::sync::OnceLock;

/// A module's grammar statics, each built the first time it is read, and `warm_grammars`, which builds them all now
/// ([`crate::warm`]): a `screened` grammar ([`Screened`]) is compiled, a `built` static built.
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

/// A grammar with the literals one of which its every match contains, compiled the first time a
/// text that holds one of them is searched.
pub(crate) struct Screened<G> {
    grammar: OnceLock<G>,
    compile: Box<dyn Fn() -> G + Send + Sync>,
    literals: Option<AhoCorasick>,
    /// The named group every match opens with.
    leading: Option<&'static str>,
}

impl<G> Screened<G> {
    pub(crate) fn new<I, P>(compile: impl Fn() -> G + Send + Sync + 'static, literals: Option<I>) -> Self
    where
        I: IntoIterator<Item = P>,
        P: AsRef<[u8]>,
    {
        Self { grammar: OnceLock::new(), compile: Box::new(compile),
            literals: literals.map(|literals| AhoCorasick::new(literals).expect("grammar literals")), leading: None }
    }

    /// The grammar read without its screen: one anchored at the text's start fails within the first words, and its
    /// screen would read the whole text for its literals first.
    pub(crate) fn unscreened(mut self) -> Self {
        self.literals = None;
        self
    }

    /// Whether the grammar can match `text`: false when `text` holds none of its literals.
    pub(crate) fn may_match(&self, text: &str) -> bool {
        self.literals.as_ref().is_none_or(|literals| literals.is_match(text))
    }

    fn grammar(&self) -> &G {
        self.grammar.get_or_init(|| (self.compile)())
    }

    /// Compile the grammar now ([`crate::warm`]).
    pub(crate) fn warm(&self) {
        self.grammar();
    }
}

impl<G> Deref for Screened<G> {
    type Target = G;
    fn deref(&self) -> &G { self.grammar() }
}

fn or_panic<T>(result: legal_grammar::Result<T>) -> T {
    result.unwrap_or_else(|error| panic!("{error}"))
}

/// A table entry compiled as an ECMAScript (linear-time) grammar; a corpus that cannot compile its own entry is a bug.
pub(crate) fn linear(id: &str) -> CompiledEcmascriptGrammar {
    or_panic(legal_grammar::compile_ecmascript_table_entry(id))
}

/// A table entry compiled as a backtracking grammar.
pub(crate) fn backtracking(id: &str) -> CompiledGrammar {
    or_panic(legal_grammar::compile_table_entry(id))
}

impl Screened<CompiledGrammar> {
    /// [`legal_grammar::compile_table_entry`] with its literals.
    pub(crate) fn backtracking(id: &'static str) -> Self {
        Self::new(move || backtracking(id), Dialect::Backtracking.literals(id))
    }

    /// Every match in `text`, as [`fancy_regex::Regex::find_iter`] finds them.
    pub(crate) fn find_all<'t>(&'t self, text: &'t str) -> impl Iterator<Item = fancy_regex::Result<fancy_regex::Match<'t>>> + 't {
        self.may_match(text).then(|| self.grammar().find_iter(text)).into_iter().flatten()
    }

    pub(crate) fn captures_all<'t>(&'t self, text: &'t str) -> impl Iterator<Item = fancy_regex::Result<legal_grammar::GrammarCaptures<'t>>> + 't {
        self.may_match(text).then(|| self.grammar().captures_iter(text)).into_iter().flatten()
    }

    pub(crate) fn find_screened<'t>(&self, text: &'t str) -> fancy_regex::Result<Option<fancy_regex::Match<'t>>> {
        if self.may_match(text) { self.grammar().find(text) } else { Ok(None) }
    }
}

/// A screened grammar asked where a named group starts in its first match in a text.
pub(crate) trait GroupStart {
    fn group_start(&self, group: &str, text: &str) -> Option<usize>;
}

impl GroupStart for Screened<CompiledEcmascriptGrammar> {
    /// A group every match opens with starts where the match does, which needs no capture engine.
    fn group_start(&self, group: &str, text: &str) -> Option<usize> {
        if self.leading.as_deref() == Some(group) {
            self.find_screened(text).map(|found| found.start())
        } else {
            self.captures_screened(text).and_then(|captures| captures.name(group)).map(|found| found.start())
        }
    }
}

impl Screened<legal_grammar::StartGrammar> {
    /// [`legal_grammar::compile_start_table_entry`] with its literals: a grammar read only for where a match starts,
    /// which is where the group its every match opens with does, or, having no such group, for where its groups do.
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

    /// [`Self::linear`] with `bytes` of room for its lazily built automaton
    /// ([`legal_grammar::compile_ecmascript_table_entry_with_dfa_size`]).
    pub(crate) fn linear_with_dfa_size(id: &'static str, bytes: usize) -> Self {
        let mut screened = Self::linear(id);
        screened.compile = Box::new(move || or_panic(legal_grammar::compile_ecmascript_table_entry_with_dfa_size(id, bytes)));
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

    pub(crate) fn is_match_screened(&self, text: &str) -> bool {
        self.may_match(text) && self.grammar().is_match(text)
    }
}

pub(crate) struct Screen {
    automaton: AhoCorasick,
    /// Bitmask of grammar slots each literal belongs to (when `open.len() <= 128`).
    owner_masks: Vec<u128>,
    /// Fallback slot lists when there are more than 128 grammars.
    owners: Vec<Vec<usize>>,
    /// The grammars that have no literals and so may match any text.
    open: Vec<bool>,
}

impl Screen {
    pub(crate) fn new(entries: &[(&str, Dialect)]) -> Self {
        let mut literals = Vec::<&'static str>::new();
        let mut owners = Vec::<Vec<usize>>::new();
        let mut index = HashMap::<&'static str, usize>::new();
        let mut open = Vec::with_capacity(entries.len());
        for (slot, (id, dialect)) in entries.iter().enumerate() {
            let found = dialect.literals(id);
            open.push(found.is_none());
            for literal in found.into_iter().flatten() {
                let at = *index.entry(literal).or_insert_with(|| {
                    literals.push(literal);
                    owners.push(Vec::new());
                    owners.len() - 1
                });
                owners[at].push(slot);
            }
        }
        let owner_masks: Vec<u128> = if entries.len() <= 128 {
            owners
                .iter()
                .map(|slots| slots.iter().fold(0u128, |mask, &slot| mask | (1u128 << slot)))
                .collect()
        } else {
            Vec::new()
        };
        let automaton = aho_corasick::AhoCorasick::builder()
            .kind(Some(aho_corasick::AhoCorasickKind::DFA))
            .build(&literals)
            .expect("grammar literals");
        Self { automaton, owner_masks, owners, open }
    }

    /// For each grammar where `needed[slot]` is true, whether `text` holds one of its
    /// literals (or it has none), stopping early once all active slots are matched.
    pub(crate) fn present_for(&self, text: &str, needed: &[bool]) -> Vec<bool> {
        if !self.owner_masks.is_empty() {
            let mut open_mask = 0u128;
            let mut want_mask = 0u128;
            for (slot, (&open, &need)) in self.open.iter().zip(needed.iter()).enumerate() {
                if need {
                    if open {
                        open_mask |= 1u128 << slot;
                    } else {
                        want_mask |= 1u128 << slot;
                    }
                }
            }
            let mut remaining = want_mask;
            if remaining != 0 {
                let masks = self.owner_masks.as_slice();
                for found in self.automaton.find_overlapping_iter(text) {
                    remaining &= !masks[found.pattern().as_usize()];
                    if remaining == 0 {
                        break;
                    }
                }
            }
            let matched = open_mask | (want_mask & !remaining);
            return (0..self.open.len()).map(|slot| (matched & (1u128 << slot)) != 0).collect();
        }
        let mut present: Vec<bool> = self
            .open
            .iter()
            .zip(needed.iter())
            .map(|(&open, &need)| open && need)
            .collect();
        let mut left = needed
            .iter()
            .zip(self.open.iter())
            .filter(|(&need, &open)| need && !open)
            .count();
        if left == 0 {
            return present;
        }
        for found in self.automaton.find_overlapping_iter(text) {
            for &slot in &self.owners[found.pattern().as_usize()] {
                if needed[slot] && !present[slot] {
                    present[slot] = true;
                    left -= 1;
                }
            }
            if left == 0 {
                break;
            }
        }
        present
    }
}
