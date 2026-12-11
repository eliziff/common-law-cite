//! Short-form inference.
//! Patterns retain their source definitions in the grammar corpus.
//! Canadian/McGill-oriented author and title inference is an aggressive
//! fallback. Exact source identity, note scope and ambiguity are general
//! resolution contracts and do not depend on that inference or on retrieval.

use regex::Regex;
use crate::resolve::Target;
use serde::Serialize;
use std::{borrow::Borrow, collections::HashSet, sync::LazyLock};
use unicode_casefold::UnicodeCaseFold;

macro_rules! pattern {
    ($name:ident, $id:literal) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| legal_grammar::compile_rust_table_entry($id).unwrap());
    };
}
pattern!(EXPLICIT_SKIP, "ref.infer.explicit-skip");
pattern!(EXPLICIT, "ref.infer.explicit");
pattern!(CASE_CITE, "ref.infer.case-cite");
pattern!(ACT, "ref.infer.act");
pattern!(PARTIES, "ref.infer.parties");
pattern!(REFERENCE, "ref.token");
pattern!(AUTHORS, "ref.author-separator");
pattern!(AUTHOR_TOKEN, "ref.author-token");
pattern!(HINT, "ref.infer.hint");
pattern!(REGISTRY_NOTE, "ref.registry.note");
pattern!(BRACKET_SKIP, "ref.registry.bracket-skip");
pattern!(SUPRA, "ref.registry.supra");
pattern!(SUPRA_HINT_START, "ref.registry.hint-start");
pattern!(SUPRA_HINT_ANY, "ref.registry.hint-any");
pattern!(IBID_HINT, "ref.registry.ibid-hint");
pattern!(BARE_PROVISION, "ref.provision.bare");
pattern!(SOURCE_YEAR, "ref.source.year");
pattern!(HEREINAFTER, "ref.registry.hereinafter");
pattern!(ANCHOR_PARAGRAPH, "ref.anchor.paragraph");
pattern!(ANCHOR_PROVISION, "ref.anchor.provision");
pattern!(ANCHOR_SCOPE, "ref.anchor.scope");
pattern!(IBID, "ref.anchor.ibid");
pattern!(READING_SIGNAL, "ref.registry.reading-signal");
pattern!(PUBLICATION_FACTS, "ref.registry.publication-facts");
pattern!(SHORT_FORM_WORDING, "ref.registry.short-form-wording");

/// Text without the signals that open it ("See also", "cf", "citing", "quoted in", "voir notamment", "in"), every one.
pub(crate) fn strip_signals(text: &str) -> &str {
    let mut rest = text;
    while let Some(signal) = READING_SIGNAL.find(rest).filter(|signal| signal.start() == 0 && signal.end() > 0) {
        rest = &rest[signal.end()..];
    }
    rest
}

pub(crate) fn is_reference(text: &str) -> bool {
    REFERENCE.is_match(text)
}

pub(crate) fn reference_ends(text: &str) -> impl Iterator<Item = usize> + '_ {
    REFERENCE.find_iter(text).map(|found| found.end())
}

fn has_explicit(text: &str) -> bool {
    EXPLICIT.captures_iter(text).any(|captures| {
        let value = captures[1].trim();
        value.chars().any(|character| character.is_ascii_alphabetic()) && !EXPLICIT_SKIP.is_match(value)
    })
}

pub(crate) fn surname(name: &str) -> Option<String> {
    AUTHOR_TOKEN.find_iter(name).map(|token| token.as_str()).filter(|token|
            !matches!(token.case_fold().collect::<String>().as_str(), "et" | "al" | "eds" | "ed" | "kc" | "qc"))
            .last().map(|surname| surname.trim_matches('.').to_owned())
}

fn surname_list(prefix: &str) -> Vec<String> {
    AUTHORS.split(prefix).filter_map(surname).collect()
}

fn author_short_form(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [left, right] => format!("{left}, {right}"),
        many => format!("{} & {}", many[..many.len() - 1].join(", "), many.last().unwrap()),
    }
}

/// Uppercase-initial acronym for multi-word statutory titles (>= 3 words, >= 2 initials).
pub(crate) fn statute_acronym(head: &str) -> Option<String> {
    if head.split_whitespace().count() < 3 {
        return None;
    }
    let acronym = crate::resolve::acronym_of(head);
    (acronym.chars().count() >= 2).then_some(acronym)
}

/// The short forms a work's citation implies: a case's style and parties, an act's title and acronym, a work's authors.
pub(crate) fn infer(text: &str, kind: crate::Authority) -> Vec<String> {
    if text.is_empty() || REFERENCE.is_match(text) || has_explicit(text) { return Vec::new(); }
    let clean = strip_signals(text.trim()).trim();
    let mut forms = Vec::new();
    let mut add = |value: &str| forms.push(value.to_owned());
    use crate::Authority;
    if kind == Authority::Case {
        let style = CASE_CITE.find(clean).map_or_else(
            || clean.split(',').next().unwrap_or(clean).trim(),
            |citation| clean[..citation.start()].trim_end_matches([' ', ',', '.', ';']));
        if let Some(parts) = PARTIES.captures(style) {
            let (left, right) = (parts[1].trim(), parts[2].trim());
            add(style);
            if !crate::find::crown(left) { add(left); }
            add(right);
        }
    }
    if kind.is_legislation() {
        if let Some(captures) = ACT.captures(clean) {
            let title = captures[1].trim();
            add(title);
            if let Some(acronym) = statute_acronym(title) {
                add(&acronym);
                let after_title = clean[captures.get(0).unwrap().end()..].trim_start_matches([',', ' ']);
                if after_title.len() >= 4
                    && after_title.as_bytes()[..4].iter().all(u8::is_ascii_digit)
                    && matches!(&after_title.as_bytes()[..2], b"16" | b"17" | b"18" | b"19" | b"20")
                {
                    add(&format!("{acronym} {}", &after_title[..4]));
                }
            }
        }
    }
    if matches!(kind, Authority::Journal | Authority::Book | Authority::BookChapter | Authority::GovernmentDocument | Authority::Webpage) {
        let prefix = clean.find(['"', '\u{201c}']).map_or_else(
            || clean.split(',').next().unwrap_or(clean).trim(),
            |position| clean[..position].trim_matches([' ', ',']));
        let short = author_short_form(&surname_list(prefix));
        if !short.is_empty() { add(&short); }
    }
    let mut seen = HashSet::new();
    forms.retain(|form| !form.is_empty() && seen.insert(legal_text::fold(form)));
    forms
}

pub(crate) fn reference_candidates(text: &str) -> Vec<String> {
    let hint = HINT.captures_iter(text).last().map(|captures|
        captures[1].trim_matches([' ', ',', ';', ':', '.']).to_owned()).unwrap_or_default();
    reference_candidates_for_hint(&hint)
}

pub(crate) fn reference_candidates_for_hint(hint: &str) -> Vec<String> {
    let hint = strip_signals(hint);
    let mut candidates = Vec::new();
    if !hint.is_empty() { candidates.push(hint.to_owned()); }
    candidates.extend(infer(hint, crate::Authority::Case));
    let author = author_short_form(&surname_list(hint));
    if !author.is_empty() { candidates.push(author); }
    let mut seen = HashSet::new();
    candidates.retain(|value| {
        let key = legal_text::fold(value);
        !key.is_empty() && seen.insert(key)
    });
    candidates
}

/// A work a reference can name, as the resolver registered it: a note part, or a full citation read on its own.
#[derive(Clone, Debug, Default)]
pub(crate) struct ReferenceSource {
    /// The number of the note it was registered from.
    pub note: Option<u32>,
    pub sequence: Option<u32>,
    pub verbatim: String,
    pub target: Option<Target>,
    /// Names of the identified source, also inherited by references to it.
    pub names: Vec<String>,
    pub short_form: Option<String>,
    /// The short forms [`infer`] reads from its text, where they link ([`crate::Linking::inferred_short_forms`]).
    pub inferred: Vec<String>,
    /// The source part the entry was registered from.
    pub part: Option<usize>,
    pub(crate) cached_match_text: std::cell::OnceCell<String>,
    pub(crate) cached_work_words: std::cell::OnceCell<HashSet<String>>,
    pub(crate) cached_short_norm: std::cell::OnceCell<String>,
}

impl ReferenceSource {
    /// Whether the entry was registered from the note numbered `number`.
    pub(crate) fn in_note(&self, number: u64) -> bool { self.note.is_some_and(|note| u64::from(note) == number) }

    /// Update `short_form` and invalidate cached normalized representations.
    pub(crate) fn set_short_form(&mut self, short: String) {
        self.short_form = Some(short);
        self.cached_match_text.take();
        self.cached_work_words.take();
        self.cached_short_norm.take();
    }
}

fn ref_normalize(value: &str) -> String {
    crate::text::plain_typography(value).split(crate::text::python_whitespace).filter(|part| !part.is_empty())
        .collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Reference markers: its kind, the note numbers it writes, and its text normalized.
/// Decimal strings let each binding retain Python's unbounded note integers.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct ReferenceInfo {
    pub kind: &'static str,
    pub notes: Vec<String>,
    pub normalized: String,
}

pub fn reference_info(text: &str) -> ReferenceInfo {
    ReferenceInfo { kind: reference_kind(text), notes: note_digits(text).map(str::to_owned).collect(), normalized: ref_normalize(text) }
}

/// Whether a text is an ibid (`Form::Ibid`), a supra (`Form::Supra`), or neither.
pub(crate) fn reference_form(text: &str) -> Option<crate::Form> {
    if IBID.is_match(text) {
        Some(crate::Form::Ibid)
    } else if SUPRA.is_match(text) {
        Some(crate::Form::Supra)
    } else {
        None
    }
}

/// Whether a text is an ibid's ("ibid"), a supra's ("supra") or neither ("").
pub(crate) fn reference_kind(text: &str) -> &'static str {
    match reference_form(text) {
        Some(crate::Form::Ibid) => "ibid",
        Some(crate::Form::Supra) => "supra",
        _ => "",
    }
}

/// The digits of each note number a reference writes ("supra note 4", "above n 6", "supra nn 7"), in the text's order.
fn note_digits(text: &str) -> impl Iterator<Item = &str> {
    REGISTRY_NOTE.captures_iter(text).map(|found| found.get(1).expect("note group").as_str())
}

/// The note numbers a reference writes ([`note_digits`]); one past every note's is read as the largest number.
pub(crate) fn written_notes(text: &str) -> Vec<u64> {
    note_digits(text).map(|digits| crate::text::decimal(digits).and_then(|number| u64::try_from(number).ok())
        .unwrap_or(u64::MAX)).collect()
}

fn ref_tokens(value: &str) -> Vec<String> {
    ref_normalize(value).trim_matches(['[', ']', '(', ')'])
        .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
        .filter(|token| token.len() >= 3 && !REFERENCE_WORDS.contains(token))
        .map(str::to_owned).collect()
}

pub fn supra_hint(text: &str, aggressive: bool) -> String {
    let cleaned = strip_signals(text);
    let trim_hint = |hint: &str| crate::text::normalize_javascript_whitespace(hint
        .trim_start_matches(|c: char| c.is_whitespace() || "([{\"'“”".contains(c))
        .trim_end_matches(|c: char| c.is_whitespace() || ")]}\"'“”".contains(c)));
    if let Some(found) = SUPRA_HINT_START.captures(cleaned) {
        return trim_hint(&found[1]);
    }
    if aggressive {
        if let Some(found) = SUPRA_HINT_ANY.captures(text) {
            let hint = trim_hint(&found[1]);
            if hint.chars().any(|c| c.is_ascii_alphabetic()) { return hint; }
        }
    }
    String::new()
}

/// The name a named ibid writes before it ("Blue, ibid at para 51" names Blue); a bare ibid names none.
pub(crate) fn ibid_hint(text: &str) -> String {
    IBID_HINT.captures(strip_signals(text)).map(|found| crate::text::normalize_javascript_whitespace(&found[1]))
        .unwrap_or_default()
}

/// The provisions of statutes a text writes ("s. 503", "ss 31, 31.1 and 213", "section 12 of the Charter", "(see
/// s 33(5))"): each one's span and the statute it names, if it names one. A letter or apostrophe before the "s" makes
/// it a word's ending ("Canada’s 2020"), no provision.
pub(crate) fn provision_mentions(text: &str) -> Vec<(std::ops::Range<usize>, Option<String>)> {
    BARE_PROVISION.captures_iter(text).filter_map(|found| {
        let whole = found.get(0)?;
        let before = text[..whole.start()].chars().next_back();
        if before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '’' | '\'' | '‘')) { return None; }
        let name = found.name("name").map(|name| name.as_str().trim().trim_end_matches([',', ';']).to_owned());
        Some((whole.range(), name.filter(|name| !name.is_empty())))
    }).collect()
}

/// Whether a part names a year, as a cited work does and plain prose seldom does.
pub(crate) fn names_year(text: &str) -> bool {
    SOURCE_YEAR.is_match(text)
}

/// The source a name names by its short form, a bracketed definition or a party's name; never by words
/// that merely occur in a source's text ("Poirier" in "… which Johanne Poirier described as …").
pub(crate) fn resolve_named<R: Borrow<ReferenceSource>>(hint: &str, registry: &[R]) -> Option<Target> {
    if let (Some(target), "exact_sf" | "token_sf" | "bracket_definition") = resolve_name(hint, registry) {
        return Some(target);
    }
    let name = ref_normalize(hint);
    let name = name.trim_matches(['[', ']', '(', ')', ' ', '.']);
    if name.is_empty() { return None; }
    unique_target(entries(registry).filter(|entry| entry.names.iter()
        .any(|party| ref_normalize(party).trim_matches(['[', ']', '(', ')', ' ', '.']) == name)))
}

pub fn fallback_hint(text: &str) -> String {
    let Some(found) = SUPRA.find(text) else { return String::new(); };
    let prefix = strip_signals(text[..found.start()].trim()).trim_matches([' ', ',', ';', ':', '.']);
    prefix.chars().skip(prefix.chars().count().saturating_sub(80)).collect()
}

pub(crate) fn supra_position(text: &str) -> Option<usize> {
    SUPRA.find(text).map(|found| found.start())
}

fn match_text(entry: &ReferenceSource) -> &str {
    entry.cached_match_text.get_or_init(|| {
        let cap = entry.short_form.as_deref().map_or(0, str::len)
            + entry.names.iter().map(|n| n.len() + 1).sum::<usize>()
            + 200;
        let mut raw = String::with_capacity(cap);
        if let Some(sf) = &entry.short_form {
            raw.push_str(sf);
        }
        for name in &entry.names {
            raw.push(' ');
            raw.push_str(name);
        }
        let v_end = entry
            .verbatim
            .char_indices()
            .nth(200)
            .map_or(entry.verbatim.len(), |(i, _)| i);
        raw.push(' ');
        raw.push_str(&entry.verbatim[..v_end]);
        ref_normalize(&raw)
    }).as_str()
}

/// A registry's entries, whether the caller holds them or refers to them.
fn entries<R: Borrow<ReferenceSource>>(registry: &[R]) -> impl Iterator<Item = &ReferenceSource> + Clone {
    registry.iter().map(Borrow::borrow)
}

#[inline]
fn unique_opt<T: PartialEq>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.all(|item| item == first).then_some(first)
}

/// The one identity entries name, an entry without one counting as another.
fn unique_target<'a>(entries: impl IntoIterator<Item = &'a ReferenceSource>) -> Option<Target> {
    unique_opt(entries.into_iter().map(|entry| entry.target)).flatten()
}

/// The registry's name tiers for a name already read, with no note number.
pub(crate) fn resolve_name<R: Borrow<ReferenceSource>>(hint: &str, registry: &[R]) -> (Option<Target>, &'static str) {
    resolve_hint(None, hint, registry, None, &Matching::default())
}

/// A reference's name as the name tiers compare it: by its whole words ([`Matching::matching`]), else by its ASCII
/// runs of three letters or more within a work's text.
struct Name {
    normalized: String,
    tokens: Vec<String>,
    /// The name as a short form is compared to it.
    wanted: String,
    words: bool,
    /// Short forms read without their McGill wording ([`Matching::short_forms`]).
    clean: bool,
    /// Short forms compared without their quotation marks.
    keyed: bool,
}

impl Name {
    fn new(hint: &str, rules: &Matching) -> Self {
        let normalized = ref_normalize(hint).trim_matches(['[', ']', '(', ')', ' ']).to_owned();
        let (words, keyed) = (rules.matching, rules.short_forms || rules.matching);
        Self { tokens: if words { word_tokens(hint, 3) } else { ref_tokens(hint) },
            wanted: if keyed { name_key(hint) } else { normalized.clone() }, normalized, words, clean: rules.short_forms, keyed }
    }

    fn unnamed(&self) -> bool { self.normalized.is_empty() && self.tokens.is_empty() }

    /// Whether the work holds every token of the name.
    fn named_by(&self, entry: &ReferenceSource) -> bool {
        if self.words {
            let held = work_words(entry);
            self.tokens.iter().all(|token| held.contains(token))
        } else {
            let text = match_text(entry);
            self.tokens.iter().all(|token| text.contains(token.as_str()))
        }
    }

    /// The work's short form as the name is compared to it.
    fn short_of<'a>(&self, entry: &'a ReferenceSource) -> std::borrow::Cow<'a, str> {
        let Some(short) = entry.short_form.as_deref().filter(|s| !s.is_empty()) else {
            return std::borrow::Cow::Borrowed("");
        };
        if !self.clean && !self.keyed {
            let norm = entry.cached_short_norm.get_or_init(|| ref_normalize(short));
            return std::borrow::Cow::Borrowed(norm.trim_matches(['[', ']', '(', ')', ' ']));
        }
        let short = if self.clean { clean_short_form(short) } else { short.to_owned() };
        std::borrow::Cow::Owned(if self.keyed { name_key(&short) } else { ref_normalize(&short).trim_matches(['[', ']', '(', ')', ' ']).to_owned() })
    }

    /// Whether the work's short form holds every token, and can name the article it writes ([`names_article`]).
    fn short_named(&self, entry: &ReferenceSource) -> bool {
        let Some(short) = entry.short_form.as_deref().filter(|short| !short.is_empty() && !self.tokens.is_empty())
        else { return false };
        if self.words {
            let held = word_tokens(short, 1);
            self.tokens.iter().all(|token| held.contains(token)) && names_article(&self.tokens, short, |value| word_tokens(value, 3))
        } else {
            let written = entry.cached_short_norm.get_or_init(|| ref_normalize(short));
            self.tokens.iter().all(|token| written.contains(token.as_str())) && names_article(&self.tokens, short, ref_tokens)
        }
    }

    /// The one identity a pool names: by whole words, entries without one aside ([`unique_identified`]).
    fn pick<'a>(&self, pool: impl IntoIterator<Item = &'a ReferenceSource>) -> Option<Target> {
        if self.words { unique_identified(pool) } else { unique_target(pool) }
    }
}

/// The name tiers: the note `number` names, else the registry's short forms, names and texts, else a bracketed
/// definition. A numbered note that cites another work than the name, or none, leaves the name to the other tiers.
fn resolve_hint<R: Borrow<ReferenceSource>>(number: Option<u64>, hint: &str, registry: &[R], sequence: Option<u32>,
    rules: &Matching) -> (Option<Target>, &'static str) {
    let name = Name::new(hint, rules);
    let numbered = match number.map(|number| note_reading(&name, hint, number, registry, sequence, rules)) {
        Some((target, reason)) if target.is_some() || !matches!(reason, "note_name_conflict" | "note_without_authority") =>
            return (target, reason),
        numbered => numbered.map(|(_, reason)| reason),
    };
    if name.unnamed() { return (None, numbered.unwrap_or("abstain_no_hint")); }
    let mut abstain = "abstain_no_match";
    for (method, ambiguous) in [
        ("exact_sf", "abstain_ambiguous_exact_sf"),
        ("token_sf", "abstain_ambiguous_token_sf"),
        ("token_verb", "abstain_ambiguous_token_verb"),
    ] {
        // A name read past its numbered note is matched to a short form, not to words in a source's text.
        if numbered.is_some() && method == "token_verb" { continue; }
        let pool = entries(registry).filter(|entry| rules.fits.is_none_or(|fits| entry.target.is_none() || fits(entry)))
            .filter(|entry| match method {
                "exact_sf" => !name.wanted.is_empty() && name.short_of(entry) == name.wanted,
                "token_sf" => name.short_named(entry),
                _ => !name.tokens.is_empty() && name.named_by(entry),
            }).collect::<Vec<_>>();
        if pool.is_empty() { continue; }
        if let Some(target) = name.pick(pool) { return (Some(target), method); }
        abstain = ambiguous;
        break;
    }
    if let Some(target) = bracket_definition(&name.normalized, entries(registry), rules.short_forms) {
        return (Some(target), "bracket_definition");
    }
    (None, numbered.unwrap_or(abstain))
}

/// The work of the note `number` names that the name names.
fn note_reading<R: Borrow<ReferenceSource>>(name: &Name, hint: &str, number: u64, registry: &[R], sequence: Option<u32>,
    rules: &Matching) -> (Option<Target>, &'static str) {
    let local = sequence.filter(|&sequence| entries(registry).any(|entry| entry.in_note(number) && entry.sequence == Some(sequence)));
    if local.is_none() && sequence.is_some() {
        let mut seqs = entries(registry)
            .filter(|entry| entry.in_note(number))
            .filter_map(|entry| entry.sequence);
        if let Some(first) = seqs.next() {
            if seqs.any(|s| s != first) {
                return (None, "abstain_ambiguous_note_number_scope");
            }
        }
    }
    let mut note_sources = entries(registry).filter(|entry| entry.in_note(number)
        && local.is_none_or(|sequence| entry.sequence == Some(sequence))).collect::<Vec<_>>();
    if note_sources.is_empty() { return (None, "note_without_authority"); }
    // A work the reference's pinpoint cannot be in is no work it names. A name none of the note's works bears
    // says the note is not the one it means ("Johnson, supra note 243" written for note 242), and the pinpoint
    // then settles nothing.
    let named_here = || note_sources.iter().any(|entry| name.named_by(entry) || name.short_of(entry) == name.wanted);
    if let Some(fits) = rules.fits.filter(|_| name.unnamed() || named_here()) {
        let fitting = note_sources.iter().copied().filter(|entry| entry.target.is_none() || fits(entry)).collect::<Vec<_>>();
        if fitting.iter().all(|entry| entry.target.is_none()) && !note_sources.iter().all(|entry| entry.target.is_none()) {
            return (None, "locator_conflict");
        }
        note_sources = fitting;
    }
    if name.unnamed() {
        if let Some(target) = name.pick(note_sources.iter().copied()) { return (Some(target), "note_only"); }
        if let Some((target, reason)) = rules.body.and_then(|body| body_named(body, &note_sources)) { return (Some(target), reason); }
        // Of a note's several works, the one the pinpoint is likely in.
        if let Some(target) = rules.prefers.and_then(|prefers|
            unique_identified(note_sources.iter().copied().filter(|entry| prefers(entry)))) {
            return (Some(target), "locator_preferred");
        }
        return (None, "ambiguous_note");
    }
    // A work's own short form names it before words that occur in another's text ("Chesler" over a
    // sentence that mentions her; "Renvoi manitobain (C.A.)" over "Renvoi manitobain").
    if name.words {
        let exact = note_sources.iter().copied().filter(|entry| {
            let short = name.short_of(entry);
            !short.is_empty() && short == name.wanted
        });
        if let Some(target) = unique_identified(exact) { return (Some(target), "note_short_form"); }
    }
    let matching = note_sources.iter().copied().filter(|entry| name.named_by(entry)).collect::<Vec<_>>();
    if let Some(target) = name.pick(matching.iter().copied()) { return (Some(target), "note_number"); }
    // Where the name's words fit several works, the one that holds the most of them, its
    // short words and court included ("(C.A.)", "Part 2").
    if matching.len() > 1 {
        let words = word_tokens(hint, 1);
        let scored = matching.iter().filter_map(|entry| entry.target.map(|target| {
            let held = work_words(entry);
            (words.iter().filter(|word| held.contains(*word)).count(), target)
        })).collect::<Vec<_>>();
        let best = scored.iter().map(|(score, _)| *score).max().unwrap_or(0);
        if best > 0 {
            if let Some(target) = unique_opt(scored.iter().filter(|(score, _)| *score == best).map(|(_, target)| *target)) {
                return (Some(target), "distinguishing_words");
            }
        }
    }
    // Of several works the name fits, the one the pinpoint is likely in.
    if let Some(prefers) = rules.prefers.filter(|_| matching.len() > 1) {
        if let Some(target) = unique_identified(matching.iter().copied().filter(|entry| prefers(entry))) {
            return (Some(target), "locator_preferred");
        }
    }
    // A supra names the work its note cites, not a reference in that note to another work.
    if let Some(target) = name.pick(matching.iter().copied().filter(|entry| !REFERENCE.is_match(&entry.verbatim))) {
        return (Some(target), "note_number");
    }
    let suffix = note_sources.iter().copied().filter(|entry| {
        let short = ref_tokens(entry.short_form.as_deref().unwrap_or(""));
        short.len() >= 2 && name.tokens.ends_with(&short)
    }).collect::<Vec<_>>();
    if !matching.is_empty() {
        // "R v Mann & Mann, supra" names the source whose short form it ends with.
        return match bracket_definition(&name.normalized, matching.into_iter(), rules.short_forms)
            .or_else(|| unique_target(suffix.iter().copied())) {
            Some(target) => (Some(target), "bracket_definition"),
            None => (None, "abstain_ambiguous_note_number"),
        };
    }
    if let Some(target) = unique_target(suffix.iter().copied()) { return (Some(target), "note_number_short_form_suffix"); }
    if !suffix.is_empty() { return (None, "abstain_ambiguous_note_number_suffix"); }
    if let Some(target) = bracket_definition(&name.normalized, note_sources.iter().copied(), rules.short_forms) {
        return (Some(target), "bracket_definition");
    }
    // A name one letter off the only work of the note that writes it so ("Campell" for Campbell).
    if let [word] = word_tokens(hint, 5).as_slice() {
        let near = note_sources.iter().copied().filter(|entry| work_words(entry).iter().any(|held| one_letter_apart(word, held)));
        if let Some(target) = unique_identified(near) { return (Some(target), "near_name"); }
    }
    // A name that names no work anywhere ("The English statute") leaves the note to say which: its one work.
    if rules.descriptive && !name.tokens.is_empty() && !rules.document.iter().any(|entry| {
        let held = work_words(entry);
        name.tokens.iter().all(|token| held.contains(token))
    }) {
        if let Some(target) = unique_identified(note_sources.iter().copied()) { return (Some(target), "note_single_work"); }
    }
    // A name half-written ("Lekcey & Mendelsohn", "Ashley noted that …") names the work of its note that holds
    // the most of its words, unless a work elsewhere holds them all: then the number is the slip.
    if rules.best_fit {
        let words = word_tokens(hint, 4);
        // The words a work holds as written and those it holds one slip off.
        let held = |entry: &ReferenceSource| {
            let held = work_words(entry);
            let exact = words.iter().filter(|word| held.contains(*word)).count();
            let near = words.iter().filter(|word| !held.contains(*word) && word.chars().count() >= 5
                && held.iter().any(|other| near_word(word, other))).count();
            (exact, near)
        };
        let elsewhere = || entries(registry).any(|entry| !entry.in_note(number) && entry.target.is_some()
            && !note_sources.iter().any(|own| own.target == entry.target) && held(entry).0 == words.len());
        let scored = note_sources.iter().filter_map(|entry| entry.target.map(|target| (held(entry), target))).collect::<Vec<_>>();
        let best = scored.iter().map(|((exact, near), _)| exact + near).max().unwrap_or(0);
        let leaders = scored.iter().filter(|((exact, near), _)| exact + near == best).collect::<Vec<_>>();
        // One word held as written is what the stricter rules above already read: a slip or a second word says more.
        let telling = leaders.iter().all(|((exact, near), _)| *near > 0 || *exact >= 2);
        if !words.is_empty() && best > 0 && telling && !elsewhere() {
            if let Some(target) = unique_opt(leaders.iter().map(|(_, target)| *target)) {
                return (Some(target), "note_best_fit");
            }
        }
    }
    (None, "note_name_conflict")
}

/// Whether a name's words can name the article a short form writes whole, its authors, a comma and its title ("Catherine
/// Ordway et al, “Human Rights … in Elite Sport …”"): they hold an author's name or open the title, as an article's
/// short form does, not a word from within the title ("Sport, supra note 8"). Any other short form they can.
fn names_article(tokens: &[String], short: &str, words: impl Fn(&str) -> Vec<String>) -> bool {
    let Some(quote) = short.find(['“', '"', '«']).filter(|&quote| short[..quote].trim_end().ends_with(',')) else { return true; };
    let authors = words(&short[..quote]);
    tokens.iter().any(|token| authors.contains(token)) || words(&short[quote..]).starts_with(tokens)
}

/// The work whose bracketed definition is the name; with `clean`, a definition read without its McGill
/// wording ([`clean_short_form`]).
fn bracket_definition<'a>(normalized: &str, entries: impl Iterator<Item = &'a ReferenceSource>, clean: bool) -> Option<Target> {
    if normalized.is_empty() { return None; }
    let mut bases = HashSet::new();
    let mut best = None;
    for entry in entries {
        for bracket in EXPLICIT.captures_iter(&entry.verbatim) {
            if BRACKET_SKIP.is_match(bracket[1].trim()) { continue; }
            for piece in bracket[1].split(';') {
                let piece = if clean { clean_short_form(piece).into() } else { HEREINAFTER.replace(piece, "") };
                if ref_normalize(&piece).trim_matches(['[', ']', '(', ')', ' ']) == normalized {
                    bases.insert(entry.target);
                    best = entry.target;
                }
            }
        }
    }
    if bases.len() == 1 { best } else { None }
}

/// The fallbacks where the name tiers abstain ([`crate::Linking::inferred_short_forms`]), among the works of the notes
/// `notes` names (every work where it names none): for a bare supra ("supra note 4"), the one work its note cites
/// other than through a reference; else the one work a name the supra writes is an inferred short form of.
pub(crate) fn inferred_fallback(text: &str, notes: &[u64], registry: &[&ReferenceSource]) -> Option<(Target, &'static str)> {
    let candidates = reference_candidates(text);
    let registry = registry.iter().copied()
        .filter(|entry| notes.is_empty() || notes.iter().any(|&number| entry.in_note(number))).collect::<Vec<_>>();
    if let Some(&number) = notes.first().filter(|_| candidates.is_empty() && note_digits(text).next().is_some()) {
        let pool = registry.iter().copied().filter(|entry| entry.in_note(number) && !REFERENCE.is_match(&entry.verbatim));
        if let Some(target) = unique_target(pool) { return Some((target, "bare_note_unique_citation")); }
    }
    let keys = candidates.iter().map(|value| legal_text::fold(value)).collect::<HashSet<_>>();
    let inferred = registry.iter().copied()
        .filter(|entry| entry.inferred.iter().any(|form| keys.contains(&legal_text::fold(form)))).collect::<Vec<_>>();
    if inferred.is_empty() { return None; }
    let authoritative = registry.iter().copied()
        .filter(|entry| keys.contains(&legal_text::fold(entry.short_form.as_deref().unwrap_or(""))));
    unique_target(inferred.into_iter().chain(authoritative)).map(|target| (target, "inferred_short_form"))
}

/// Own-scope pinpoints replace inherited fragments;
/// bare supra removes the fragment, while bare ibid retains it verbatim.
pub fn reanchor_reference(origin_link: &str, text: &str) -> String {
    let link = origin_link.split(crate::text::python_whitespace)
        .filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    if link.is_empty() || link.to_lowercase() == "other" || !link.to_lowercase().contains("canlii.org") {
        return link;
    }
    let base = link.split('#').next().unwrap_or("").trim();
    let scope = ANCHOR_SCOPE.split(text).find(|scope| REFERENCE.is_match(scope))
        .unwrap_or_else(|| ANCHOR_SCOPE.split(text).next().unwrap_or(""));
    if base.to_lowercase().contains("/doc/") {
        if let Some(pin) = ANCHOR_PARAGRAPH.captures(scope) { return format!("{base}#par{}", &pin[1]); }
    }
    if base.to_lowercase().contains("/laws/") {
        if let Some(pin) = ANCHOR_PROVISION.captures(scope) {
            if let Some(number) = pin.name("section").or_else(|| pin.name("rule")).or_else(|| pin.name("article")) {
                return format!("{base}#sec{}", number.as_str());
            }
        }
    }
    if !IBID.is_match(text) && SUPRA.is_match(text) { base.to_owned() } else { link }
}

/// What a resolver's linking rules ask of the registry's name tiers ([`crate::Linking`]).
#[derive(Default)]
pub(crate) struct Matching<'a> {
    /// [`crate::Linking::name_matching`]: names compared by their whole words, a work's own short form first.
    pub matching: bool,
    /// [`crate::Linking::descriptive_names`].
    pub descriptive: bool,
    /// Every work the document has cited, whatever note sequence: what "a name that names no work anywhere" reads.
    pub document: &'a [ReferenceSource],
    /// [`crate::Linking::short_forms`]: short forms read without their McGill wording.
    pub short_forms: bool,
    /// [`crate::Linking::locators`]: whether a registered work can hold the reference's pinpoint, to refuse it.
    pub fits: Option<&'a dyn Fn(&ReferenceSource) -> bool>,
    /// [`crate::Linking::locators`]: whether the pinpoint is likely in a registered work, to choose among several.
    pub prefers: Option<&'a dyn Fn(&ReferenceSource) -> bool>,
    /// [`crate::Linking::body_names`]: the text's clause before the reference's own note marker.
    pub body: Option<&'a str>,
    /// [`crate::Linking::note_best_fit`].
    pub best_fit: bool,
}

/// A short form without the McGill wording its brackets hold around it ("hereinafter “Caron, SCC”",
/// "Lavoie avec renvois aux N.S.R.") and the quotation marks it is written in.
pub(crate) fn clean_short_form(value: &str) -> String {
    let value = SHORT_FORM_WORDING.replace_all(value, "");
    value.trim_matches(|c: char| c.is_whitespace() || "\"'“”«»‹›‘’".contains(c)).to_owned()
}

/// A name's words, case-folded, at least `min` letters or digits long, without the words that write a
/// reference rather than name a work.
fn word_tokens(value: &str, min: usize) -> Vec<String> {
    value.split(|c: char| !c.is_alphanumeric()).filter(|word| word.chars().count() >= min)
        .map(|word| word.case_fold().collect::<String>())
        .filter(|word| !REFERENCE_WORDS.contains(&word.as_str())).collect()
}

/// The words that write a reference (its signals, "supra", "note") rather than name a work.
const REFERENCE_WORDS: [&str; 18] = ["see", "also", "but", "and", "the", "note", "supra", "ibid", "generally", "contra",
    "compare", "with", "above", "voir", "aussi", "et", "of", "de"];

fn push_word_tokens(value: &str, min: usize, out: &mut HashSet<String>) {
    for word in value.split(|c: char| !c.is_alphanumeric()) {
        if word.chars().count() < min {
            continue;
        }
        let folded: String = word.case_fold().collect();
        if !REFERENCE_WORDS.contains(&folded.as_str()) {
            out.insert(folded);
        }
    }
}

/// The words a registered work is named by: its short form, names and text, without its publication facts but
/// with their year, which tells editions apart ("Nadeau & Nadeau, 1971").
fn work_words(entry: &ReferenceSource) -> &HashSet<String> {
    entry.cached_work_words.get_or_init(|| {
        let verbatim = entry.verbatim.as_str();
        let mut years = String::new();
        let verbatim = PUBLICATION_FACTS.replace_all(verbatim, |facts: &regex::Captures| {
            for word in facts[0].split(|c: char| !c.is_ascii_digit()).filter(|word| word.len() == 4) {
                years.push(' ');
                years.push_str(word);
            }
            " ".to_owned()
        });
        let v_end = verbatim
            .char_indices()
            .nth(240)
            .map_or(verbatim.len(), |(i, _)| i);
        let mut out = HashSet::new();
        if let Some(sf) = &entry.short_form {
            push_word_tokens(sf, 1, &mut out);
        }
        for name in &entry.names {
            push_word_tokens(name, 1, &mut out);
        }
        push_word_tokens(&verbatim[..v_end], 1, &mut out);
        if !years.is_empty() {
            push_word_tokens(&years, 1, &mut out);
        }
        out
    })
}

/// A name as names are compared: lower case, spaced once, without its quotation marks and outer brackets.
fn name_key(value: &str) -> String {
    crate::text::normalize_javascript_whitespace(ref_normalize(value).chars().filter(|c| !"\"'“”«»‹›‘’".contains(*c)).collect::<String>()
        .trim_matches(|c: char| c.is_whitespace() || "[](),.;:".contains(c)))
}

/// Of a note's several works, the one the text names before the reference's note marker: the one whose short
/// form it writes, else the one a distinctive word of whose name (a party's, a statute's) it writes and no other
/// work's name holds. A bare supra's sentence speaks of its work by a party or the short form the note set.
fn body_named(body: &str, pool: &[&ReferenceSource]) -> Option<(Target, &'static str)> {
    let said = legal_text::folded_words(body);
    let identified = pool.iter().copied().filter(|entry| entry.target.is_some()).collect::<Vec<_>>();
    let short = identified.iter().copied().filter(|entry| {
        let short = legal_text::folded_words(&clean_short_form(entry.short_form.as_deref().unwrap_or("")));
        !short.is_empty() && said.windows(short.len()).any(|w| w == short.as_slice())
    });
    if let Some(target) = unique_identified(short) { return Some((target, "body_short_form")); }
    let words = identified.iter().map(|entry| {
        crate::format::distinctive_party_words(entry.names.first().unwrap_or(&entry.verbatim)).into_iter()
            .filter(|word| word.chars().count() >= 4 && word.chars().all(char::is_alphabetic)).collect::<Vec<_>>()
    }).collect::<Vec<_>>();
    let named = identified.iter().enumerate().filter(|&(at, _)| words[at].iter().any(|word| said.contains(word)
        && !words.iter().enumerate().any(|(other, theirs)| other != at && theirs.contains(word)))).map(|(_, entry)| *entry);
    unique_identified(named).map(|target| (target, "body_name"))
}

/// The one identity entries name, entries with none aside.
fn unique_identified<'a>(entries: impl IntoIterator<Item = &'a ReferenceSource>) -> Option<Target> {
    unique_opt(entries.into_iter().filter_map(|entry| entry.target))
}

/// Whether two words are one letter apart (one added, dropped or changed).
fn one_letter_apart(left: &str, right: &str) -> bool {
    let (left, right) = (left.chars().collect::<Vec<_>>(), right.chars().collect::<Vec<_>>());
    if left == right || left.len().abs_diff(right.len()) > 1 { return false; }
    let (mut i, mut j, mut edits) = (0, 0, 0);
    while i < left.len() && j < right.len() {
        if left[i] == right[j] { i += 1; j += 1; continue; }
        edits += 1;
        if edits > 1 { return false; }
        match left.len().cmp(&right.len()) {
            std::cmp::Ordering::Greater => i += 1,
            std::cmp::Ordering::Less => j += 1,
            std::cmp::Ordering::Equal => { i += 1; j += 1; }
        }
    }
    edits + (left.len() - i) + (right.len() - j) <= 1
}

/// Whether two words are one letter apart or the same with two neighbouring letters swapped ("Hyrniak", "Hryniak").
fn near_word(left: &str, right: &str) -> bool {
    if one_letter_apart(left, right) { return true; }
    let (left, right) = (left.chars().collect::<Vec<_>>(), right.chars().collect::<Vec<_>>());
    let differ = (0..left.len().min(right.len())).filter(|&at| left[at] != right[at]).collect::<Vec<_>>();
    left.len() == right.len() && matches!(differ.as_slice(), [a, b] if *b == a + 1 && left[*a] == right[*b] && left[*b] == right[*a])
}

/// The words a lead-in writes before a name, which are no part of it ("In Lewis v. Bankole",
/// "Both Professor Iacobucci", "C'est … dans Lavoie").
fn lead_in(word: &str) -> bool {
    matches!(word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase().as_str(),
        "in" | "dans" | "both" | "professor" | "prof" | "justice" | "j" | "dr" | "mr" | "ms" | "mrs" | "mme"
        | "m" | "me" | "chief" | "lord" | "lady" | "sir" | "madam" | "honourable" | "the" | "la" | "le" | "les"
        | "see" | "voir" | "also" | "aussi" | "and" | "et" | "of" | "de" | "du" | "des")
}

/// The words a name joins its capitalized words with ("R v Oakes", "Re Ulrike Roth", "Procureur général du Québec").
fn connector(word: &str) -> bool {
    matches!(word.to_lowercase().as_str(), "v" | "v." | "vs" | "vs." | "c" | "c." | "et" | "&" | "and" | "de"
        | "du" | "des" | "la" | "le" | "les" | "l'" | "d'" | "of" | "the" | "for" | "re" | "ex" | "parte"
        | "van" | "von" | "der" | "den" | "da" | "di" | "y" | "en" | "à" | "au" | "aux" | "sur" | "on")
}

/// The name that ends a lead-in ("This assertion stemmed from Sheehy's research, see Froc & Sheehy" ends with
/// "Froc & Sheehy"): the capitalized words and their joiners last in it. None where the words are a title
/// (written in quotation marks or after a colon), or where they are all the hint.
fn tail_name(hint: &str) -> Option<String> {
    if hint.contains(['“', '”', '«', '»', '"', ':']) { return None; }
    let words = hint.split_whitespace().collect::<Vec<_>>();
    let mut start = words.len();
    while start > 0 {
        let word = words[start - 1];
        let first = word.trim_start_matches(|c: char| "([\"'“«".contains(c)).chars().next();
        if first.is_some_and(|c| c.is_uppercase() || c.is_numeric()) || connector(word) { start -= 1; } else { break; }
    }
    if start == 0 || start == words.len() { return None; }
    let mut tail = &words[start..];
    while tail.first().is_some_and(|word| lead_in(word) || connector(word)) { tail = &tail[1..]; }
    (!tail.is_empty()).then(|| tail.join(" ").trim_matches([',', ';', ':', '.', ' ']).to_owned())
        .filter(|tail| !tail.is_empty() && tail.as_str() != hint)
}

/// The words of a reference's own clause before it: after the last semicolon, or within a parenthesis still open
/// before it ("R v Hoy, 2010 ABQB 575 (citing M(A), supra …"; "Brown (SCC), supra" keeps its closed one), without the
/// signals that open it and the quotation marks around it.
fn clause_name(prior: &str) -> String {
    let (mut start, mut open) = (0, Vec::new());
    for (at, c) in prior.char_indices() {
        match c {
            '(' => open.push(at),
            ')' => { open.pop(); }
            ';' if open.is_empty() => start = at + 1,
            _ => {}
        }
    }
    if let Some(&at) = open.last() { start = start.max(at + 1); }
    let rest = strip_signals(prior[start..].trim_start_matches(|c: char| c.is_whitespace() || "[{".contains(c)));
    crate::text::normalize_javascript_whitespace(rest.trim_matches(|c: char| c.is_whitespace() || ",;:.[{]}\"'“”«»‹›".contains(c)))
}

/// The names an ibid written after another citation in its note is given ("…; Tham, “Anti-Assignment Clauses”, ibid
/// at 290", "noted in J.J., ibid"): its clause's words and the name a lead-in ends with, where they run up to it or to
/// a comma before it. None where a colon, closing quote, bracket, or prose sentence break precedes the ibid.
pub(crate) fn ibid_names(prior: &str) -> Vec<String> {
    let prior = prior.trim_end();
    if prior.is_empty()
        || prior.ends_with([':', '(', '[', '.', ';', '"', '”', '’', '\'', ')', ']', '?', '!'])
        || has_prose_sentence_break(prior)
    {
        return Vec::new();
    }
    clause_names(prior, None)
}

fn has_prose_sentence_break(prior: &str) -> bool {
    if prior.trim_start().starts_with('.')
        || [".” ", ".”", "?” ", "! ”", "?\""].iter().any(|break_mark| prior.contains(break_mark))
    {
        return true;
    }
    // Text containing prose words after a closing quote (e.g. a quoted holding followed by "even when ...") is a sentence, not a title.
    if let Some(after_quote) = prior.rsplit(['”', '"', '»']).next().filter(|_| prior.contains(['”', '"', '»'])) {
        if after_quote.chars().any(char::is_alphabetic) {
            return true;
        }
    }
    let bytes = prior.as_bytes();
    for (at, _) in prior.match_indices(". ") {
        let word = prior[..at]
            .rsplit(|c: char| !c.is_alphabetic())
            .next()
            .unwrap_or("");
        if word.chars().count() >= 3 && bytes.get(at + 2).is_some() {
            return true;
        }
    }
    false
}

/// A reference's clause words before it ([`clause_name`]), then `reader`'s name, then the name a lead-in ends with, each once.
fn clause_names(prior: &str, reader: Option<String>) -> Vec<String> {
    let hint = clause_name(prior);
    let tail = tail_name(&hint);
    [Some(hint), reader, tail].into_iter().flatten().filter(|name| !name.is_empty())
        .fold(Vec::new(), |mut names, name| { if !names.contains(&name) { names.push(name); } names })
}

/// A supra's names as a reader reads them: the words of its own clause
/// before it, without the signals that open it and the quotation marks around it, and the name that ends
/// them where they lead in to one. None where the supra opens its own sentence ("… flawed.” Supra note 58").
pub(crate) fn reading_hints(text: &str) -> Vec<String> {
    let Some(found) = SUPRA.find(text) else { return Vec::new(); };
    // A parenthesis the supra opens ("(supra note 6 at 679)") names nothing.
    let prior = text[..found.start()].trim_end().trim_end_matches(['(', '[']).trim_end();
    let opens = text[found.start()..].starts_with(|c: char| c.is_uppercase());
    if prior.is_empty() || (opens && prior.ends_with(['.', '!', '?', '”', '"', ')', ']', '’', '»'])) {
        return Vec::new();
    }
    let reader = supra_hint(text, true);
    clause_names(prior, Some(if reader.is_empty() { fallback_hint(text) } else { reader }))
}

/// A supra read by the registry's name tiers ([`Matching`]): each of the names [`reading_hints`] reads in turn, the
/// first that names a work winning; a bare supra read by its note alone. `number` is the note it writes.
pub(crate) fn resolve_supra(text: &str, number: Option<u64>, registry: &[&ReferenceSource], sequence: Option<u32>,
    rules: &Matching) -> (Option<Target>, &'static str) {
    let hints = reading_hints(text);
    if hints.is_empty() { return resolve_hint(number, "", registry, sequence, rules); }
    let mut first = None;
    for hint in &hints {
        let result = resolve_hint(number, hint, registry, sequence, rules);
        if result.0.is_some() { return result; }
        first.get_or_insert(result);
    }
    first.expect("a hint")
}

/// Build the list of defined explicit short forms, unique yearless statute bases, and
/// unambiguous statute acronyms for downstream short-form reference discovery.
pub(crate) fn collect_defined(
    citations: &[crate::Citation],
    parts: &[crate::source::SourcePart],
    notes: &[crate::NoteRange],
    authority_list: &HashSet<usize>,
) -> Vec<(String, usize, bool, Option<crate::Authority>)> {
    use crate::{metadata, source, Authority, Form};
    let notes_sorted = notes.windows(2).all(|w| w[0].start <= w[1].start);
    let note_anchor_at = |offset: usize| -> usize {
        if notes.is_empty() {
            return offset;
        }
        let found = if notes_sorted {
            let idx = notes.partition_point(|n| n.start <= offset);
            idx.checked_sub(1).and_then(|i| (offset <= notes[i].end).then_some(&notes[i]))
        } else {
            notes.iter().find(|note| note.start <= offset && offset <= note.end)
        };
        found.and_then(|note| note.anchor).unwrap_or(offset)
    };
    let earlier_anchor = |offset: usize| -> usize { offset.min(note_anchor_at(offset)) };
    let is_distinctive_bare = |short: &str| {
        short.split_whitespace().count() >= 2 && short.chars().count() >= 7
    };
    let mut defined_map: std::collections::HashMap<String, (usize, bool, Option<Authority>, bool)> =
        std::collections::HashMap::new();
    let mut record_defined = |raw: &str, after: usize, allow_bare: bool, authority: Option<Authority>| {
        let short = clean_short_form(raw);
        if short.is_empty()
            || crate::find::is_non_statute_acronym(&short.to_ascii_uppercase())
        {
            return;
        }
        let lower = short.to_ascii_lowercase();
        if matches!(lower.as_str(), "supra" | "infra" | "ibid" | "idem" | "id" | "above" | "below") {
            return;
        }
        let single_word = !short.contains(char::is_whitespace);
        let last_word = lower.split_whitespace().last().unwrap_or("");
        if single_word
            && matches!(
                last_word,
                "law" | "act" | "code" | "rule" | "rules" | "order" | "orders" | "case" | "cases"
                    | "court" | "state" | "commission" | "council" | "government" | "tribunal"
            )
        {
            return;
        }
        if matches!(
            last_word,
            "proceeding" | "proceedings" | "amendment" | "amendments" | "application"
                | "applications" | "litigation" | "dispute" | "hearing" | "trial" | "referendum"
        ) {
            return;
        }
        defined_map
            .entry(short)
            .and_modify(|(earliest, bare_flag, existing_auth, conflict)| {
                *earliest = (*earliest).min(after);
                *bare_flag |= allow_bare;
                match (*existing_auth, authority) {
                    (Some(prev), Some(curr)) if prev != curr => {
                        *existing_auth = None;
                        *conflict = true;
                    }
                    (None, Some(curr)) if !*conflict => {
                        *existing_auth = Some(curr);
                    }
                    _ => {}
                }
            })
            .or_insert((after, allow_bare, authority, false));
    };
    for part in parts
        .iter()
        .filter(|part| metadata::explicit_short_form_label(&part.text).is_some())
    {
        let in_list = citations.iter().any(|c| {
            authority_list.contains(&c.index) && part.start <= c.span.start && c.span.end <= part.end
        });
        if !in_list && part.text.contains(clean_short_form(&part.fields.short_form).as_str()) {
            let part_auth = citations
                .iter()
                .find(|c| c.form == Form::Full && part.start <= c.span.start && c.span.end <= part.end)
                .map(|c| c.authority)
                .or_else(|| source::kind_authority(&part.fields.kind));
            record_defined(&part.fields.short_form, earlier_anchor(part.end), false, part_auth);
        }
    }
    for citation in citations
        .iter()
        .filter(|citation| citation.form == Form::Full && !authority_list.contains(&citation.index))
    {
        if let Some(short) = citation.explicit_short_name.as_deref() {
            let clean = clean_short_form(short);
            let bare = is_distinctive_bare(&clean);
            record_defined(short, earlier_anchor(citation.full_span.end), bare, Some(citation.authority));
        }
    }
    let mut statute_bases: std::collections::HashMap<String, (HashSet<String>, usize, Authority)> =
        std::collections::HashMap::new();
    let mut statute_acronyms: std::collections::HashMap<String, (HashSet<String>, usize, Authority)> =
        std::collections::HashMap::new();
    for citation in citations
        .iter()
        .filter(|c| c.form == Form::Full && c.authority.is_legislation() && !authority_list.contains(&c.index))
    {
        let raw_title = citation.style.as_ref().map(|s| s.text.as_str()).unwrap_or(&citation.span.text).trim();
        let mut stripped = raw_title;
        if let Some(idx) = stripped.rfind('(') {
            if stripped.ends_with(')') && idx > 0 {
                let inside = &stripped[idx + 1..stripped.len() - 1];
                if inside.len() <= 12 && !inside.chars().any(|c| c.is_ascii_digit()) {
                    stripped = stripped[..idx].trim_end();
                }
            }
        }
        let bytes = stripped.as_bytes();
        let trailing_year = (bytes.len() >= 6
            && bytes[bytes.len() - 4..].iter().all(u8::is_ascii_digit)
            && matches!(&bytes[bytes.len() - 4..bytes.len() - 2], b"16" | b"17" | b"18" | b"19" | b"20")
            && stripped[..stripped.len() - 4].ends_with(|c: char| c.is_ascii_whitespace() || c == ','))
            .then(|| &stripped[stripped.len() - 4..]);
        let mut head = if trailing_year.is_some() {
            let mut h = stripped[..stripped.len() - 4].trim_end_matches(|c: char| c.is_ascii_whitespace() || c == ',');
            if let Some(no_of_idx) = h.rfind(" of") {
                let before_of = &h[..no_of_idx];
                let trimmed = before_of.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
                if trimmed.len() < before_of.len() && (trimmed.ends_with("Act") || trimmed.ends_with("No.") || trimmed.ends_with("No")) {
                    h = trimmed.trim_end_matches(|c: char| c == '.' || c.is_ascii_whitespace())
                        .strip_suffix("No").unwrap_or(trimmed).trim_end();
                }
            }
            h
        } else {
            stripped
        };
        if let Some(rest) = head.strip_prefix("The ").or_else(|| head.strip_prefix("the ")) {
            head = rest;
        }
        let word_count = head.split_whitespace().count();
        let valid_kind = matches!(
            head.split_whitespace().last(),
            Some("Act" | "Acts" | "Code" | "Codes" | "Law" | "Rules" | "Regulations" | "Charter" | "Convention" | "Treaty" | "Protocol" | "Ordinance")
        );
        let after = earlier_anchor(citation.full_span.end);
        if trailing_year.is_some() && word_count >= 2 && valid_kind && head.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            let year = trailing_year.unwrap();
            let key = format!("{head}:{year}").to_ascii_lowercase();
            let entry = statute_bases.entry(head.to_owned()).or_insert_with(|| (HashSet::new(), after, citation.authority));
            entry.0.insert(key);
            entry.1 = entry.1.min(after);
        }
        if valid_kind && head.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            if let Some(acronym) = statute_acronym(head) {
                if acronym.is_ascii()
                    && (2..=6).contains(&acronym.len())
                    && !crate::find::is_non_statute_acronym(&acronym)
                {
                    let year_opt = trailing_year.or(citation.fields.year.as_deref());
                    let title_key = year_opt
                        .map_or_else(|| head.to_ascii_lowercase(), |y| format!("{head}:{y}").to_ascii_lowercase());
                    let entry = statute_acronyms
                        .entry(acronym.clone())
                        .or_insert_with(|| (HashSet::new(), after, citation.authority));
                    entry.0.insert(title_key.clone());
                    entry.1 = entry.1.min(after);
                    if let Some(year) = year_opt {
                        let dated = format!("{acronym} {year}");
                        let entry = statute_acronyms
                            .entry(dated)
                            .or_insert_with(|| (HashSet::new(), after, citation.authority));
                        entry.0.insert(title_key);
                        entry.1 = entry.1.min(after);
                    }
                }
            }
        }
    }
    for (base, (variants, after, auth)) in statute_bases.into_iter().chain(statute_acronyms) {
        if variants.len() == 1 {
            record_defined(&base, after, false, Some(auth));
        }
    }
    let mut defined: Vec<(String, usize, bool, Option<Authority>)> = defined_map
        .into_iter()
        .map(|(name, (after, allow_bare, auth, _))| (name, after, allow_bare, auth))
        .collect();
    defined.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    defined
}

/// Build this module's lazily built statics now ([`crate::warm`]).
pub(crate) fn warm() {
    crate::warm_statics!(
        EXPLICIT_SKIP, EXPLICIT, CASE_CITE, ACT, PARTIES, REFERENCE, AUTHORS,
        AUTHOR_TOKEN, HINT, REGISTRY_NOTE,
        BRACKET_SKIP, SUPRA, SUPRA_HINT_START, SUPRA_HINT_ANY,
        IBID_HINT, BARE_PROVISION, SOURCE_YEAR, HEREINAFTER, ANCHOR_PARAGRAPH, ANCHOR_PROVISION, ANCHOR_SCOPE,
        IBID, READING_SIGNAL, PUBLICATION_FACTS, SHORT_FORM_WORDING
    );
}
