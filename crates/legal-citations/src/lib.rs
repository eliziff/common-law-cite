//! Deterministic legal citation extraction, classification, resolution and
//! formatting for Canadian, Commonwealth and US legal text.
//!
//! The pipeline is:
//!
//! 1. [`find`]: discover citation cores and their styled extent from the shared
//!    grammar corpus ([`legal_grammar`]).
//! 2. [`classify`]: decide [`Authority`], [`Format`] and parse [`Fields`] from
//!    the grammar's named groups.
//! 3. [`metadata`]: pinpoints, parentheticals, subsequent history, parties and court.
//! 4. [`parallel`]: group citations to the same decision printed side by side.
//! 5. [`resolve`]: attach short forms, `supra`, `ibid`/`Id.` and case-name
//!    references to the full citation they refer to.
//! 6. [`key`]: compute the versioned identity key for every authority.
//!
//! [`extract`] runs all of them. [`annotate`], [`format`] and [`url`] operate on
//! its output, and [`registry`] exposes the court, reporter and series data.

// The citation engine's data (legal-citations-data): its tests run the engine.
#[cfg(test)]
use legal_citations_data as _;
pub mod annotate;
pub mod authorities;
pub mod aliases;
pub mod api;
pub mod classify;
pub mod clean;
pub mod cues;
pub mod excerpt;
mod extents;
pub mod find;
pub mod format;
pub mod key;
pub mod metadata;
pub use legal_citations_model as model;
mod linked;
pub mod named;
pub mod parallel;
pub mod reference_names;
pub mod registry;
pub mod resolve;
mod prefilter;
mod grammar_literals;
pub mod short_forms;
pub mod source;
pub mod text;
pub mod url;

pub use legal_grammar as grammar;
pub use extents::register as register_extents;
pub use extents::register_blob as register_extents_blob;

/// Build the named lazily built statics now ([`warm`]): `warm_statics!(A, B; screened C, D)` also compiles
/// each screened grammar.
macro_rules! warm_statics {
    ($($name:path),* $(,)? $(; screened $($screened:path),+ $(,)?)?) => {
        $(std::sync::LazyLock::force(&$name);)*
        $($($screened.warm();)+)?
    };
}
pub(crate) use warm_statics;

/// A short document with notes that cite the common kinds of authority, read by [`warm`]: its
/// first line is the text the notes annotate, each later line one note.
const WARM_SAMPLE: &str = "As the Court held in Oakes and the Act provides, the limit is justified.
R v Oakes, [1986] 1 SCR 103 at para 69, 26 DLR (4th) 200.
Ibid at 138.
Canadian Charter of Rights and Freedoms, s 7, Part I of the Constitution Act, 1982, being Schedule B to the Canada Act 1982 (UK), 1982, c 11.
Criminal Code, RSC 1985, c C-46, s 718.2(e); see also Smith v Jones, 2011 ONCA 123 at paras 4-6, aff'd 2012 SCC 9.
Kent Roach, “The Charter and Criminal Justice” (2010) 48:2 Osgoode Hall LJ 233 at 240.
Peter W Hogg, Constitutional Law of Canada, 5th ed (Toronto: Carswell, 2007) at 36-12.
Oakes, supra note 1 at 140; Haig v Canada (Chief Electoral Officer), [1993] 2 SCR 995.
House of Commons Debates, 41-1, No 12 (15 June 2011) at 1520 (Hon Rob Nicholson).
Brown v Board of Education, 347 US 483 at 495 (1954), online: <https://www.canlii.org/en/ca/scc/doc/1986/1986canlii46/1986canlii46.html>.
Roach, supra note 5 at 241; Hogg, ibid at 36-14; Re Residential Tenancies Act, 1979, [1981] 1 SCR 714.";

/// Build every grammar, automaton and table that extraction, note splitting, resolution, source
/// fields, note references, authorities and quoted titles build the first time they need one, and
/// read a short document through them so that their search caches exist: the first document read
/// afterwards costs about what any other does. The US reporter extractors are the exception: only
/// those whose reporter a text names are compiled, as before.
pub fn warm() {
    for step in warm_steps() { step(); }
}

/// [`warm`]'s steps in order, each a module's statics, the last reading the short document.
fn warm_steps() -> Vec<fn()> {
    let mut steps: Vec<fn()> = vec![grammar_literals::warm, find::warm, classify::warm, metadata::warm, aliases::warm, key::warm, named::warm,
        registry::warm, resolve::warm, short_forms::warm, source::warm];
    steps.extend([text::warm as fn(), clean::warm, url::warm, warm_sample]);
    steps
}

/// One of [`warm`]'s steps, by its place, and how many there are: a host warming while it waits for its first
/// document runs them one at a time and stops when a document arrives, which builds what it needs itself.
pub fn warm_step(step: usize) -> usize {
    let steps = warm_steps();
    if let Some(run) = steps.get(step) { run(); }
    steps.len()
}

fn warm_sample() {
    let mut notes = Vec::new();
    let mut start = WARM_SAMPLE.find('\n').map_or(WARM_SAMPLE.len(), |end| end + 1);
    for (number, line) in WARM_SAMPLE[start..].split('\n').enumerate() {
        notes.push(serde_json::json!({"number": number + 1, "start": start, "end": start + line.len()}));
        start += line.len() + 1;
    }
    let call = |method: &str, request: serde_json::Value| api::call_value(method, request).expect("warm-up call");
    let extracted = call("extract", serde_json::json!({"text": WARM_SAMPLE,
        "options": {"notes": notes, "splitTier": "safe"}}));
    call("authorities", serde_json::json!({"citations": extracted["citations"], "authorities": extracted["authorities"]}));
    source::quoted_titles(WARM_SAMPLE);
}
pub use model::*;

use serde::{Deserialize, Serialize};

/// The unit [`api`] reports offsets in. The Rust API always uses bytes.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum OffsetUnit {
    #[default]
    Byte,
    /// Unicode scalar values (Python string indices).
    Char,
    /// UTF-16 code units (JavaScript string indices).
    Utf16,
}

/// How far a note splitter's references are linked where the evidence is incomplete
/// ([`Options::split_tier`]): `safest` links the fewest references wrongly, `safe` links what a reference's own note and
/// words support, `moderate` also reads a supra by its name where the note it numbers cites another work, and
/// `aggressive` also continues an ibid from the last source of a note that names several. Every tier also splits notes
/// into source rows ([`source::split_notes`]): a semicolon inside brackets or quotes,
/// a sentence that cites nothing with the source after it, a supra with its name, a citation whole.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum SplitTier {
    Safest,
    #[default]
    Safe,
    Moderate,
    Aggressive,
}


/// A citation guide whose forms the finder recognizes and the formatter renders.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum CitationStyle { #[default] Mcgill, Coal, Bluebook, Aglc, Oscola, Nzlsg }

/// Structural role of a document span supplied by an upstream parser (`legal-structure` / `legal-pdf-parser`).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum UnitKind {
    Caption,
    Toc,
    AuthorityList,
    Heading,
    Body,
    Footnote,
    Index,
}

/// One structural unit span in the request's offset unit.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct UnitRange {
    pub start: usize,
    pub end: usize,
    pub kind: UnitKind,
}

/// Options for [`extract`].
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Options {
    /// Omit citations with unresolved registry interpretations.
    pub remove_ambiguous: bool,
    /// Attach short forms, supra, ibid and references to their antecedents.
    pub resolve: bool,
    /// Group parallel citations.
    pub parallel: bool,
    /// Treat each `\n\n`-separated block, or each entry of [`Options::notes`],
    /// as a footnote whose number `supra note N` can refer to.
    pub notes: Option<Vec<NoteRange>>,
    /// Optional structural unit spans (`caption`, `toc`, `authorityList`, `heading`, `body`, `footnote`, `index`)
    /// from an upstream layout/structure parser. When absent, lightweight text heuristics apply.
    pub units: Option<Vec<UnitRange>>,
    /// Ordered jurisdiction preferences for ambiguous abbreviations: `["ca"]` by default, `["us"]` or
    /// `["uk", "ca"]` for another order. An explicit court takes precedence. Empty is neutral.
    pub jurisdiction_priority: Vec<String>,
    /// The jurisdictions whose own citation forms are read (`["ca", "uk"]`); every compiled one when absent. A list
    /// without `us` (or a `us-` place) skips the US reporter and law grammars (eyecite's), which hold no
    /// Commonwealth form the native grammars do not read. A court, reporter, journal or statute series of a
    /// jurisdiction left out is no reading of a citation, so a shared name reads as the listed jurisdiction's ("54 OR
    /// 768" is the Ontario Reports with `["ca"]`, the Oregon Reports with `["us"]`), and a citation the registry places
    /// only in jurisdictions left out is not read, nor looked for by its name. One whose name the registry does not know
    /// is read whatever the list. A jurisdiction left out is not preferred either ([`Options::jurisdiction_priority`]).
    pub jurisdictions: Option<Vec<String>>,
    /// The kinds of authority whose citations are returned (`["case", "statute"]`), of every jurisdiction read; every
    /// kind when absent.
    pub authorities: Option<Vec<Authority>>,
    /// The forms of citation returned (`["full"]` leaves out short forms, supra, ibid and references); every form when
    /// absent. A reference still resolves to a full citation left out.
    pub forms: Option<Vec<Form>>,
    /// Read reports and journal citations by the registry's own rows ("[1989] 2 S.C.R . 418", "49 N .B .R . 144",
    /// "248 Nfld. & P.E.I.R. 64") as well as reporters-db's, in the one scan of the registry's named rows
    /// ([`named`]), and read one written with a space before a period from its text closed up. Off, that scan reads
    /// only reporters-db's rows, those the US forms (eyecite's) read.
    pub reporter_names: bool,
    /// Key each citation by its decision's identity where the alias table knows one ("69 C.R. (3d) 97" is
    /// "[1989] 1 SCR 1296"'s key), its `alias` naming that identity. Off, each is keyed as written, by its own
    /// reporter, volume and page, as a reader of a report's pages needs.
    pub alias_keys: bool,
    /// Rule out a reporter or journal the citation's year contradicts: a reporter edition that had ended by that year
    /// (or had not begun, where the year is the volume, "[1932] AC 562"), or a journal outside its run or the years its
    /// volumes around the cited one appeared. Only years a source states for the registry rule anything out; what it
    /// does not state passes. Off by default.
    pub year_runs: bool,
    /// Read a report's year where OCR garbled it: a bracketed year whose closing bracket was read as a 1 ("[19381 2
    /// All E.R. 602"), or whose leading 1 was read as a letter l or I ("(l915)"), where the registry knows the reporter
    /// and it ran that year. For OCR'd text; off by default.
    pub ocr_repairs: bool,
    /// Read incomplete/non-conformant manuscript citations using `relaxed.json` schemas (`relaxed: true`).
    /// Strict callers and benchmarks can disable this without losing any proper guide forms.
    pub relaxed: bool,
    /// The guides whose own forms are recognized; every guide's when absent.
    pub styles: Option<Vec<CitationStyle>>,
    /// Leave out what a document's own list or table of authorities holds: its entries list the
    /// authorities the document cites elsewhere, and its tab numbers cite nothing.
    pub skip_authority_lists: bool,
    /// Read a case's name with a pinpoint written before the case is first cited in full
    /// ("Oakes at 138" … "R v Oakes, [1986] 1 SCR 103") as a reference to it, which has no
    /// earlier citation. Eyecite reads references only after the full citation.
    pub early_references: bool,
    /// How far references are linked ([`SplitTier`], safe by default). A document's notes are read as their rows: an ibid
    /// continues from the last part that is a source, past prose, a part inside another part's parentheses and a
    /// decision's subsequent history, or from the part its own name names in the note before; a supra whose numbered
    /// note cites another work, or none, is read by its name.
    pub split_tier: SplitTier,
    /// The linking rules a split tier's references resolve with, each its own mechanism ([`Linking`]);
    /// absent, the tier's own.
    pub linking: Option<Linking>,
    /// What the host knows of works' extents ([`Extent`]), which [`Linking::locators`] reads, whichever
    /// mechanisms resolve; a host without them links as before, refusing less.
    pub extents: Vec<Extent>,
}

/// The mechanisms a split tier links references with, each on its own so that tiers compose them:
/// readers and matchers that find what a reference's words name, generators that link where those
/// words alone leave a reference open, and vetoes that refuse a link its locators rule out.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Linking {
    /// A work's short form read without its McGill wording ("[hereinafter “Caron, SCC”]",
    /// "[Lavoie avec renvois aux N.S.R.]", "[Shelf Holdings ABQB cited to CanLII]"), and a short form
    /// written after a decision's subsequent history or a parenthetical held by the citation it ends
    /// ("Rooney v Galloway, 2023 BCCA 1, aff'g … 2021 BCSC 2344 [Rooney]"), unless it names that history's court.
    pub short_forms: bool,
    /// A name matched by whole words, a work's own short form before words that merely occur in
    /// another's text, never by its publication facts ("Allen & Unwin"), and a part of prose no work
    /// a name can name.
    pub name_matching: bool,
    /// A link refused where the reference's pinpoint cannot be in the work: a section of a decision,
    /// a paragraph of an article, a page of a statute, a page before a report's first or after its
    /// last ([`Options::extents`]), a paragraph past a decision's last; and, among a note's works, the
    /// one the pinpoint fits.
    pub locators: bool,
    /// A supra whose words name no work anywhere in the document ("The English statute") names the
    /// one work of the note it numbers.
    pub descriptive_names: bool,
    /// A supra whose numbered note cites another work than its name names the work its name is exactly the short form
    /// of, where the document renumbered its notes: at least three supras name works in other notes than they number.
    pub renumbered_notes: bool,
    /// A supra its notes leave open names the one earlier decision a party of which is its name
    /// (eyecite's antecedent rule).
    pub party_names: bool,
    /// A supra the name tiers leave open names, for a bare "supra note 4", the one work its note cites, else the one work
    /// a name it writes is an inferred short form of (a case's party, a statute's title or acronym, a work's authors).
    pub inferred_short_forms: bool,
    /// A work's short form written alone after the work ("the Charter") refers to it, as one written with a pinpoint
    /// after it ("IBP, at 21") always does.
    pub bare_mentions: bool,
    /// A bare supra whose note holds several works names the one whose short form or party the text says
    /// before the supra's own note marker ("… as the Court held in Vriend.⁹" with "⁹ Supra note 5.").
    pub body_names: bool,
    /// A note part citing a work without its name is also known by the name the text gives before the note's
    /// marker ([`Fields::anchor_title`], or the one style of cause its sentence gives).
    pub body_citation_names: bool,
    /// A supra whose name is found only past the note it writes links there only where the document's supras drift
    /// by that distance (a safe tier's veto on a misnumbered supra).
    pub confirmed_drift: bool,
    /// A reference that names no work continues the work the note cites just before it ("Ibid, s 33(4). … (see s
    /// 33(5))"), or, opening its note, the work the note before ends on: an ibid it does not write.
    pub implied_ibid: bool,
    /// A numbered supra whose name no work of its note bears whole ("Lekcey & Mendelsohn" for Leckey & Mendelsohn,
    /// "Ashley noted that …, supra note 4") names the work of that note holding the most of its words, a word one
    /// letter off or with two letters swapped counting, where no other work holds as many and no work elsewhere
    /// holds them all.
    pub note_best_fit: bool,
    /// A bare locator no other mechanism links ("s. 503") is the statute's the document cites far more than any other
    /// before it, where the locator fits it: a criminal law paper's sections are the Criminal Code's.
    pub principal_statute: bool,
}

impl Linking {
    /// The mechanisms a split tier links with where the host names none: each tier's composition as its promise
    /// sets it. A mechanism joins a tier when it buys enough right links for each wrong one it adds (safest 20,
    /// safe 10, moderate 3, aggressive 1.5) on the reference gold's build documents, read with their body text, and
    /// costs nothing on its evaluation documents. Measured 2026-10-28 on every reference set, terra-fill's among
    /// them (right / wrong links, build; evaluation): safest 15,053 / 198, 3,668 / 78; safe 15,345 / 216, 3,704 / 82;
    /// moderate 15,825 / 357, 3,884 / 96; aggressive 15,910 / 363, 3,892 / 112. The locator veto pays in the safe
    /// tiers only, a body's names, bare mentions, implied ibids, a note's best fit and the principal statute in the
    /// others. What every tier does is no mechanism: a reference's name read without its signals, lead-in words and
    /// quotation marks; the work of a numbered note holding the most of its words, or one letter off; a supra whose name
    /// is exactly one earlier work's short form named by it where its number names no note or one without a work; an
    /// ibid after a note of several works continuing the one its pinpoint fits; a short form written with a pinpoint
    /// after its work, and a locator written outside every citation, a reference; a web address beside another citation
    /// of its part where that work is read.
    pub fn for_tier(tier: SplitTier) -> Self {
        let moderate = Self {
            name_matching: true, short_forms: true, descriptive_names: true, body_names: true, body_citation_names: true,
            bare_mentions: true, implied_ibid: true, note_best_fit: true, principal_statute: true,
            ..Self::default()
        };
        match tier {
            SplitTier::Safest => Self { locators: true, confirmed_drift: true, ..Self::default() },
            SplitTier::Safe => Self { locators: true, ..Self::default() },
            SplitTier::Moderate => Self { renumbered_notes: true, ..moderate },
            SplitTier::Aggressive => Self { party_names: true, inferred_short_forms: true, ..moderate },
        }
    }

    /// The mechanisms a host names, else its tier's.
    pub(crate) fn chosen(linking: Option<&Linking>, tier: SplitTier) -> Self {
        linking.cloned().unwrap_or_else(|| Self::for_tier(tier))
    }
}

/// A work's extent as the host knows it, by the work's citation key ([`crate::key`]): a report's or article's last
/// page (an article's own; a report's the page before the next report its volume prints), a decision's last
/// paragraph, a statute's first and last numbered sections.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Extent {
    pub key: String,
    pub last_page: Option<u64>,
    pub paragraphs: Option<u64>,
    pub sections: Option<[u64; 2]>,
}

/// `read` of each item, in the items' order, read on the engine's reading threads, each taking the next unread item.
/// The threads live as long as the engine, so a grammar keeps one set of search caches per reading thread rather
/// than one per thread an extraction ever started. A reading thread (a nested read) and a target without threads
/// (WebAssembly) read them in turn.
pub(crate) fn read_each<T: Send + Sync + 'static, R: Send + 'static>(
    items: Vec<T>, read: impl Fn(&T) -> R + Send + Sync + 'static) -> Vec<R> {
    #[cfg(not(target_arch = "wasm32"))]
    thread_local!(static READER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    #[cfg(not(target_arch = "wasm32"))]
    if items.len() > 1 && !READER.get() {
        use std::sync::{atomic::{AtomicUsize, Ordering}, mpsc, Arc, Mutex, OnceLock};
        type Job = Box<dyn FnOnce() + Send>;
        static READERS: OnceLock<(Mutex<mpsc::Sender<Job>>, usize)> = OnceLock::new();
        let (jobs, threads) = READERS.get_or_init(|| {
            // Two read as fast as one per core: every thread past the second added a set of caches, not speed.
            let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get).min(2);
            let (jobs, waiting) = mpsc::channel::<Job>();
            let waiting = Arc::new(Mutex::new(waiting));
            for _ in 0..threads {
                let waiting = Arc::clone(&waiting);
                std::thread::spawn(move || loop {
                    READER.set(true);
                    let job = waiting.lock().expect("reading jobs").recv();
                    let Ok(job) = job else { break };
                    job();
                });
            }
            (Mutex::new(jobs), threads)
        });
        let shared = Arc::new((items, read, AtomicUsize::new(0)));
        let (sender, results) = mpsc::channel();
        for _ in 0..(*threads).min(shared.0.len()) {
            let (shared, sender) = (Arc::clone(&shared), sender.clone());
            jobs.lock().expect("reading jobs").send(Box::new(move || loop {
                let index = shared.2.fetch_add(1, Ordering::Relaxed);
                let Some(item) = shared.0.get(index) else { break };
                let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (shared.1)(item)));
                if sender.send((index, read)).is_err() { break }
            })).expect("reading threads");
        }
        drop(sender);
        let mut read_by: Vec<Option<R>> = (0..shared.0.len()).map(|_| None).collect();
        for (index, read) in results {
            read_by[index] = Some(read.unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        }
        return read_by.into_iter().map(|read| read.expect("every item read")).collect();
    }
    items.iter().map(read).collect()
}

impl Default for Options {
    fn default() -> Self {
        Self {
            remove_ambiguous: false,
            resolve: true,
            parallel: true,
            notes: None,
            units: None,
            jurisdiction_priority: source::default_jurisdiction_priority(),
            jurisdictions: None,
            authorities: None,
            forms: None,
            reporter_names: true,
            alias_keys: true,
            year_runs: false,
            ocr_repairs: false,
            relaxed: false,
            styles: None,
            skip_authority_lists: false,
            early_references: false,
            split_tier: SplitTier::Safe,
            linking: None,
            extents: Vec::new(),
        }
    }
}

impl Options {
    /// Specialized US forms belong to the Bluebook guide; jurisdiction choices
    /// can select them explicitly without a separate US-only switch.
    pub(crate) fn us_forms(&self) -> bool {
        self.styles.as_ref().is_none_or(|styles| styles.contains(&CitationStyle::Bluebook))
            || source::us_jurisdiction(&self.jurisdiction_priority)
    }

    /// Whether the US reporter and law grammars run ([`Options::jurisdictions`]).
    pub(crate) fn reads_us(&self) -> bool {
        self.jurisdictions.as_deref().is_none_or(source::us_jurisdiction)
    }

    /// Whether a registry row of `jurisdiction` is read ([`Options::jurisdictions`]): every row when the option is
    /// absent, a row placed in no jurisdiction always, and otherwise one in or within a listed jurisdiction (`ca-on`
    /// within `ca`).
    /// Whether any of `authorities` is read ([`Options::authorities`]).
    pub(crate) fn reads_authority(&self, authorities: &[Authority]) -> bool {
        self.authorities.as_ref().is_none_or(|listed| authorities.iter().any(|authority| listed.contains(authority)))
    }

    pub(crate) fn reads_jurisdiction(&self, jurisdiction: Option<&str>) -> bool {
        listed(self.jurisdictions.as_deref(), jurisdiction)
    }
}

/// Whether `jurisdictions` ([`Options::jurisdictions`]) reads a registry row of `jurisdiction`.
pub(crate) fn listed(jurisdictions: Option<&[String]>, jurisdiction: Option<&str>) -> bool {
    jurisdiction.is_none_or(|jurisdiction| jurisdictions.is_none_or(|listed| listed.iter().any(|place|
        jurisdiction == place || jurisdiction.strip_prefix(place.as_str()).is_some_and(|rest| rest.starts_with('-')))))
}


/// Find, classify and (optionally) resolve every citation in `text`.
///
/// ```
/// # use legal_citations_data as _;
/// let citations = legal_citations::extract("R v Jordan, 2016 SCC 27 at para 5.", &Default::default());
/// assert_eq!(citations[0].span.text, "2016 SCC 27");
/// ```
pub fn extract(text: &str, options: &Options) -> Vec<Citation> {
    extract_with_parts(text, options).0
}

/// Every caller's way in: a text the engine fails on gives no citations rather than stopping its host.
pub(crate) fn extract_with_parts(text: &str, options: &Options)
    -> (Vec<Citation>, Vec<source::SourcePart>, Vec<resolve::Resolution>) {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read_with_parts(text, options))).unwrap_or_default()
}

fn read_with_parts(text: &str, options: &Options) -> (Vec<Citation>, Vec<source::SourcePart>, Vec<resolve::Resolution>) {
    let mut citations = find::filter_citations(find::discover(text, options, true));
    if options.jurisdictions.is_some() && citations.iter().any(|citation| citation.reasons.iter().any(|reason| reason == classify::NOT_READ)) {
        citations.retain(|citation| !citation.reasons.iter().any(|reason| reason == classify::NOT_READ));
        for (index, citation) in citations.iter_mut().enumerate() { citation.index = index; }
    }
    if options.skip_authority_lists {
        let listed = resolve::authority_list_citations(text, &citations, options.notes.as_deref().unwrap_or(&[]));
        citations.retain(|citation| !listed.contains(&citation.index));
        for (index, citation) in citations.iter_mut().enumerate() { citation.index = index; }
    }
    crate::prof::measure(&crate::prof::META_KEY_NS, || {
        metadata::attach(text, &mut citations);
        resolve::anchor_titles(text, &mut citations, options.notes.as_deref().unwrap_or(&[]));
        for citation in &mut citations {
            static CURRENT_YEAR: std::sync::LazyLock<i32> = std::sync::LazyLock::new(|| {
                use chrono::Datelike;
                chrono::Utc::now().year()
            });
            citation.fields.year_number = citation.fields.year.as_deref().and_then(|year| {
                let trimmed = year.trim_matches(crate::text::python_whitespace);
                if trimmed.len() == 4 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
                    trimmed.parse::<i32>().ok()
                } else {
                    crate::text::decimal(trimmed).and_then(|y| y.to_string().parse::<i32>().ok())
                }
            }).filter(|year| (1600..=*CURRENT_YEAR + 1).contains(year));
        }
        for citation in &mut citations {
            key::identify(citation, options.alias_keys);
        }
        if options.parallel {
            parallel::group(text, &mut citations);
            // A member given its group's court, jurisdiction or year is identified with them.
            for citation in citations.iter_mut().filter(|citation| citation.parallel_group.is_some()) {
                key::identify(citation, options.alias_keys);
            }
        }
    });
    key::ocr_twins(&mut citations);
    key::titled_chapters(&mut citations);
    let notes = options.notes.as_deref().unwrap_or(&[]);
    // A jurisdiction not read is not preferred either: the parts read the forms of those that are.
    let priority: Vec<String> = options.jurisdiction_priority.iter()
        .filter(|place| options.reads_jurisdiction(Some(place.split(':').next().unwrap_or(place)))).cloned().collect();
    let parts = crate::prof::measure(&crate::prof::SPLIT_NOTES_NS, || {
        source::split_notes(text, notes, &citations, &priority)
    });
    for mut ibid in find::note_at_ibids(text, notes, &citations) {
        ibid.index = citations.len();
        citations.push(ibid);
    }
    let linking = Linking::chosen(options.linking.as_ref(), options.split_tier);
    let authority_list: std::collections::HashSet<usize> =
        resolve::authority_list_citations(text, &citations, notes).into_iter().collect();
    resolve::demote_repeat_reporter_short_forms(&mut citations, &authority_list);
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
        let short = short_forms::clean_short_form(raw);
        if short.is_empty() {
            return;
        }
        let last_word = short.split_whitespace().last().unwrap_or("").to_ascii_lowercase();
        if matches!(
            last_word.as_str(),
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
        if !in_list && part.text.contains(short_forms::clean_short_form(&part.fields.short_form).as_str()) {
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
            let clean = short_forms::clean_short_form(short);
            let bare = is_distinctive_bare(&clean);
            record_defined(short, earlier_anchor(citation.full_span.end), bare, Some(citation.authority));
        }
    }
    // Unique yearless short statute titles and unambiguous statute acronyms after citing legislation.
    {
        let mut statute_bases: std::collections::HashMap<String, (std::collections::HashSet<String>, usize, Authority)> =
            std::collections::HashMap::new();
        let mut statute_acronyms: std::collections::HashMap<String, (std::collections::HashSet<String>, usize, Authority)> =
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
            let mut head = if let Some(year) = trailing_year {
                let mut h = stripped[..stripped.len() - 4].trim_end_matches(|c: char| c.is_ascii_whitespace() || c == ',');
                if let Some(no_of_idx) = h.rfind(" of") {
                    let before_of = &h[..no_of_idx];
                    let trimmed = before_of.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
                    if trimmed.len() < before_of.len() && (trimmed.ends_with("Act") || trimmed.ends_with("No.") || trimmed.ends_with("No")) {
                        h = trimmed.trim_end_matches(|c: char| c == '.' || c.is_ascii_whitespace())
                            .strip_suffix("No").unwrap_or(trimmed).trim_end();
                    }
                }
                let _ = year;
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
                let entry = statute_bases.entry(head.to_owned()).or_insert_with(|| (std::collections::HashSet::new(), after, citation.authority));
                entry.0.insert(key);
                entry.1 = entry.1.min(after);
            }
            if word_count >= 3 && valid_kind && head.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                let acronym: String = head
                    .split_whitespace()
                    .filter_map(|word| word.chars().next())
                    .filter(|c| c.is_ascii_uppercase())
                    .collect();
                if (2..=6).contains(&acronym.len()) && !find::is_non_statute_acronym(&acronym) {
                    let year_opt = trailing_year.or(citation.fields.year.as_deref());
                    let title_key = year_opt
                        .map_or_else(|| head.to_ascii_lowercase(), |y| format!("{head}:{y}").to_ascii_lowercase());
                    let entry = statute_acronyms
                        .entry(acronym.clone())
                        .or_insert_with(|| (std::collections::HashSet::new(), after, citation.authority));
                    entry.0.insert(title_key.clone());
                    entry.1 = entry.1.min(after);
                    if let Some(year) = year_opt {
                        let dated = format!("{acronym} {year}");
                        let entry = statute_acronyms
                            .entry(dated)
                            .or_insert_with(|| (std::collections::HashSet::new(), after, citation.authority));
                        entry.0.insert(title_key);
                        entry.1 = entry.1.min(after);
                    }
                }
            }
        }
        for (base, (variants, after, auth)) in statute_bases.into_iter().chain(statute_acronyms) {
            if variants.len() == 1 {
                record_defined(&base, after, false, Some(auth));
            }
        }
    }
    let mut defined: Vec<(String, usize, bool, Option<Authority>)> = defined_map
        .into_iter()
        .map(|(name, (after, allow_bare, auth, _))| (name, after, allow_bare, auth))
        .collect();
    defined.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    let short_refs = crate::prof::measure(&crate::prof::SHORT_FORM_REFS_NS, || {
        find::short_form_references(text, &citations, &defined, linking.bare_mentions, options.notes.as_deref())
    });
    for mut reference in short_refs {
        reference.index = citations.len();
        citations.push(reference);
    }
    // A locator a note writes outside every citation, with no work of its own ("s. 503", "ss 31, 31.1 and 213",
    // "(see s 33(5))"), is a reference: to the work it names ("section 12 of the Charter"), else to the work the
    // resolver's other mechanisms find, within the works its locator fits.
    if !notes.is_empty() {
        let mut by_start: Vec<(usize, usize)> = citations
            .iter()
            .map(|c| (c.full_span.start, c.full_span.end))
            .collect();
        by_start.sort_unstable();
        let mut by_end: Vec<(usize, usize)> = by_start.clone();
        by_end.sort_unstable_by_key(|&(_, end)| end);
        let provisions = notes.iter().filter_map(|note| text.get(note.start..note.end).map(|written| (note.start, written)))
            .flat_map(|(offset, written)| short_forms::provision_mentions(written).into_iter()
                .map(move |(range, name)| (offset + range.start..offset + range.end, name)))
            .filter(|(range, _)| {
                let first_after = by_end.partition_point(|&(_, end)| end <= range.start);
                !by_end[first_after..].iter().any(|&(start, _)| start < range.end)
            })
            // One written right after a citation, punctuation or "at" between them, or right before one, is that
            // citation's pinpoint ("Hogg, supra note 5, s 33"; "Section 33.1(4) Criminal Code, supra note 6"), not a
            // locator of its own.
            .filter(|(range, _)| {
                let joined = |gap: &str| matches!(gap.trim_matches(|c: char| c.is_whitespace() || ",;:.".contains(c)), "" | "at");
                let prev_idx = by_end.partition_point(|&(_, end)| end <= range.start);
                let after = prev_idx.checked_sub(1)
                    .and_then(|i| text.get(by_end[i].1..range.start)).is_some_and(joined);
                let next_idx = by_start.partition_point(|&(start, _)| start < range.end);
                let before = by_start.get(next_idx)
                    .and_then(|&(start, _)| text.get(range.end..start)).is_some_and(joined);
                !after && !before
            })
            .map(|(range, name)| find::bare_locator_reference(text, range, name))
            .collect::<Vec<_>>();
        for mut reference in provisions {
            reference.index = citations.len();
            citations.push(reference);
        }
    }
    let resolutions = if options.resolve {
        let resolutions = crate::prof::measure(&crate::prof::RESOLVE_NS, || {
            resolve::resolve_with_sources(&citations, resolve::ResolveInput {
                notes: options.notes.as_deref(),
                links: &[],
                reading_order: None,
                source_parts: &parts,
                linking: &linking,
                extents: &options.extents,
                text: Some(text),
                authority_list: Some(&authority_list),
            })
        });
        resolve::set_antecedents(&mut citations, &resolutions);
        resolutions
    } else { Vec::new() };
    // Document-Era Causality Veto: if the document header states an explicit decision/filing year,
    // reject short/ambiguous reporter collisions whose year exceeds doc_year + 1.
    if let Some(doc_year) = infer_document_header_year(text) {
        citations.retain(|c| {
            if c.form != Form::Full || c.format != Some(crate::model::Format::Reporter) {
                return true;
            }
            let rep_letters = c
                .fields
                .reporter
                .as_deref()
                .map_or(0, |r| r.chars().filter(|ch| ch.is_ascii_alphabetic()).count());
            if rep_letters == 0 || rep_letters > 3 {
                return true;
            }
            c.fields.year_number.is_none_or(|yr| yr <= doc_year + 1)
        });
    }
    if options.resolve && options.split_tier == SplitTier::Safe {
        let resolved_source: std::collections::HashSet<usize> = resolutions
            .iter()
            .filter(|r| r.source_part.is_some())
            .map(|r| r.index)
            .collect();
        citations.retain(|c| {
            if c.form == Form::Reference
                && c.antecedent.is_none()
                && !resolved_source.contains(&c.index)
                && c.reasons.iter().any(|r| r == "author_year_reference")
            {
                return false;
            }
            true
        });
    }
    if let Some(units) = options.units.as_deref() {
        let captions: Vec<(usize, usize)> = units
            .iter()
            .filter(|u| u.kind == UnitKind::Caption)
            .map(|u| (u.start, u.end))
            .collect();
        if !captions.is_empty() {
            citations.retain(|c| {
                !captions
                    .iter()
                    .any(|&(s, e)| s <= c.span.start && c.span.start < e)
            });
        }
    }
    if matches!(options.split_tier, SplitTier::Safest | SplitTier::Safe) {
        citations.retain(|c| {
            // Gate lower-precision (<25:1) discovery rules to Moderate/Aggressive so Safe targets 25:1+.
            let noisy_for_safe = c.reasons.iter().any(|r| {
                matches!(
                    r.as_str(),
                    "court_file_grammar"
                        | "commonwealth_docket_grammar"
                        | "ke_case_grammar"
                        | "in_writ_grammar"
                        | "database_grammar"
                        | "bare_case_style"
                        | "short_form_mention"
                        | "author_year_reference"
                        | "online_grammar"
                        | "report_grammar"
                        | "encyclopedia_grammar"
                        | "paper_grammar"
                        | "parliamentary_grammar"
                        | "constitution_name_grammar"
                        | "law_commission_grammar"
                        | "foreign_court_grammar"
                        | "news_grammar"
                ) || (r == "book_grammar" && c.fields.publisher.is_none())
            });
            !noisy_for_safe
        });
    }
    if options.split_tier == SplitTier::Safest {
        citations.retain(|citation| {
            if citation.is_ambiguous()
                || citation.reasons.iter().any(|r| r == "citation_grammar")
            {
                return false;
            }
            match citation.form {
                Form::Supra | Form::Ibid => true,
                Form::Short => citation.antecedent.is_some(),
                Form::Full => {
                    matches!(
                        citation.format,
                        Some(
                            crate::model::Format::Neutral
                                | crate::model::Format::Reporter
                                | crate::model::Format::CanLii
                        )
                    ) || (citation.authority.is_legislation()
                        && citation.reasons.iter().any(|r| {
                            matches!(
                                r.as_str(),
                                "title_year_statute_grammar"
                                    | "ca_statute_grammar"
                                    | "uk_statute_grammar"
                                    | "statute_grammar"
                                    | "court_rules_grammar"
                            )
                        }))
                        || citation.reasons.iter().any(|r| r == "article_grammar")
                }
                Form::Reference => citation.reasons.iter().any(|r| {
                    matches!(
                        r.as_str(),
                        "pre_of_named_source" | "bare_act_reference" | "case_name_reference"
                    )
                }),
                Form::Unknown => false,
            }
        });
    }
    if options.remove_ambiguous {
        citations.retain(|citation| !citation.is_ambiguous());
    }
    citations.retain(|citation| options.authorities.as_ref().is_none_or(|listed| listed.contains(&citation.authority))
        && options.forms.as_ref().is_none_or(|listed| listed.contains(&citation.form)));
    (citations, parts, resolutions)
}

/// Infer a document's own decision/filing year from explicit header date cues in the first 1,500 chars.
fn infer_document_header_year(text: &str) -> Option<i32> {
    static HEADER_DATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)(?:date[ \t]+of[ \t]+(?:judgment|decision|order)|judgment[ \t]+date|decided|filed)[ \t]*:[ \t]*[^\n]{0,40}\b((?:17|18|19|20)\d{2})\b"
        )
        .expect("header date regex")
    });
    let cap_end = text
        .char_indices()
        .nth(1500)
        .map_or(text.len(), |(i, _)| i);
    let head = &text[..cap_end];
    if let Some(yr) = HEADER_DATE
        .captures(head)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<i32>().ok())
        .filter(|&y| (1700..=2026).contains(&y))
    {
        return Some(yr);
    }
    None
}

pub use find::has_citation;

#[doc(hidden)]
pub mod prof {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::OnceLock;
    use std::time::Instant;

    pub static PRIMARY_NS: AtomicU64 = AtomicU64::new(0);
    pub static REPAIRED_NS: AtomicU64 = AtomicU64::new(0);
    pub static NAMED_REPORTS_NS: AtomicU64 = AtomicU64::new(0);
    pub static NAMED_READING_NS: AtomicU64 = AtomicU64::new(0);
    pub static US_SPANS_NS: AtomicU64 = AtomicU64::new(0);
    pub static US_FIND_NS: AtomicU64 = AtomicU64::new(0);
    pub static SECONDARY_NS: AtomicU64 = AtomicU64::new(0);
    pub static RESOLVE_LOOP_NS: AtomicU64 = AtomicU64::new(0);
    pub static STYLE_CLAIMS_NS: AtomicU64 = AtomicU64::new(0);
    pub static BACK_REFS_NS: AtomicU64 = AtomicU64::new(0);
    pub static DISCOVER_LOOP_NS: AtomicU64 = AtomicU64::new(0);
    pub static CASE_NAME_REFS_NS: AtomicU64 = AtomicU64::new(0);
    pub static META_KEY_NS: AtomicU64 = AtomicU64::new(0);
    pub static SHORT_FORM_REFS_NS: AtomicU64 = AtomicU64::new(0);
    pub static DISCOVER_TAIL_NS: AtomicU64 = AtomicU64::new(0);
    pub static SPLIT_NOTES_NS: AtomicU64 = AtomicU64::new(0);
    pub static RESOLVE_NS: AtomicU64 = AtomicU64::new(0);

    #[inline(always)]
    pub fn enabled() -> bool {
        static EN: OnceLock<bool> = OnceLock::new();
        *EN.get_or_init(|| std::env::var_os("LEGALPDF_PHASE_TIMING").is_some())
    }

    #[inline(always)]
    pub fn measure<T>(slot: &AtomicU64, f: impl FnOnce() -> T) -> T {
        if !enabled() {
            return f();
        }
        let t0 = Instant::now();
        let out = f();
        slot.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
        out
    }

    static SECONDARY_BY_FORM: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<&'static str, u64>>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

    pub fn record_secondary(id: &'static str, ns: u64) {
        if let Ok(mut map) = SECONDARY_BY_FORM.lock() {
            *map.entry(id).or_insert(0) += ns;
        }
    }

    pub fn dump() {
        if let Ok(mut map) = SECONDARY_BY_FORM.lock() {
            if !map.is_empty() {
                let mut rows: Vec<_> = map.drain().collect();
                rows.sort_by(|a, b| b.1.cmp(&a.1));
                for (id, ns) in rows {
                    eprintln!("secform\t{id}\t{}", ns / 1000);
                }
            }
        }
        if !enabled() {
            return;
        }
        let items = [
            ("cite.primary_ranges", PRIMARY_NS.swap(0, Ordering::Relaxed)),
            ("cite.repaired_reports", REPAIRED_NS.swap(0, Ordering::Relaxed)),
            ("cite.named_reports", NAMED_REPORTS_NS.swap(0, Ordering::Relaxed)),
            ("cite.named_reading", NAMED_READING_NS.swap(0, Ordering::Relaxed)),
            ("cite.us_spans", US_SPANS_NS.swap(0, Ordering::Relaxed)),
            ("cite.us_find", US_FIND_NS.swap(0, Ordering::Relaxed)),
            ("cite.secondary_hits", SECONDARY_NS.swap(0, Ordering::Relaxed)),
            ("cite.resolve_loop", RESOLVE_LOOP_NS.swap(0, Ordering::Relaxed)),
            ("cite.style_claims", STYLE_CLAIMS_NS.swap(0, Ordering::Relaxed)),
            ("cite.back_refs", BACK_REFS_NS.swap(0, Ordering::Relaxed)),
            ("cite.discover_loop", DISCOVER_LOOP_NS.swap(0, Ordering::Relaxed)),
            ("cite.case_name_refs", CASE_NAME_REFS_NS.swap(0, Ordering::Relaxed)),
            ("cite.meta_key", META_KEY_NS.swap(0, Ordering::Relaxed)),
            ("cite.short_form_refs", SHORT_FORM_REFS_NS.swap(0, Ordering::Relaxed)),
            ("cite.discover_tail", DISCOVER_TAIL_NS.swap(0, Ordering::Relaxed)),
            ("cite.split_notes", SPLIT_NOTES_NS.swap(0, Ordering::Relaxed)),
            ("cite.resolve", RESOLVE_NS.swap(0, Ordering::Relaxed)),
        ];
        for (name, ns) in items {
            if ns > 0 {
                let us = ns / 1000;
                eprintln!("phase\t{name}\t{us}\t{us}");
            }
        }
    }
}

#[doc(hidden)]
pub fn dump_profile() {
    prof::dump();
}
