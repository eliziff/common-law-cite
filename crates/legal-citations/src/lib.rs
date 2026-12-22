//! Deterministic legal citation extraction, classification, resolution and formatting.
//!
//! Pipeline: [`find`] -> [`classify`] -> [`metadata`] -> [`parallel`] -> [`resolve`] -> [`key`].
//! [`extract`] runs all stages; [`annotate`], [`format`], [`url`] and [`registry`] operate on output.

// The citation engine's data (legal-citations-data): its tests run the engine.
#[cfg(test)]
use legal_citations_data as _;
pub mod annotate;
pub mod authorities;
pub(crate) mod fx {
    pub(crate) use rustc_hash::{FxHashMap as FxMap, FxHashSet as FxSet, FxHasher};
}

pub(crate) mod authority_table;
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
mod readers;
use readers::read_each;
pub use readers::submit_read;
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

/// Force lazy statics (and optional screened grammars) during [`warm`].
macro_rules! warm_statics {
    ($($name:path),* $(,)? $(; screened $($screened:path),+ $(,)?)?) => {
        $(std::sync::LazyLock::force(&$name);)*
        $($($screened.warm();)+)?
    };
}
pub(crate) use warm_statics;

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

/// Ordered warm-up steps; the last runs [`WARM_SAMPLE`] through extraction.
const WARM_STEPS: &[fn()] = &[
    grammar_literals::warm, find::warm, classify::warm, metadata::warm, aliases::warm, key::warm,
    named::warm, registry::warm, resolve::warm, short_forms::warm, source::warm, text::warm,
    clean::warm, url::warm, warm_sample];

pub fn warm() { for step in WARM_STEPS { step(); } }

/// Run one [`warm`] step by index and return the total step count.
pub fn warm_step(step: usize) -> usize {
    if let Some(run) = WARM_STEPS.get(step) { run(); }
    WARM_STEPS.len()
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
        "options": {"notes": notes, "detectionTier": "safe", "resolutionTier": "safe"}}));
    call("authorities", serde_json::json!({"citations": extracted["citations"], "authorities": extracted["authorities"]}));
    source::quoted_titles(WARM_SAMPLE);
}
pub use model::*;

use serde::{Deserialize, Serialize};

/// The unit [`api`] reports offsets in. The Rust API always uses bytes.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum OffsetUnit { #[default] Byte, Char, Utf16 }

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum Tier { Safest, #[default] Safe, Moderate, Aggressive }

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum CitationStyle { #[default] Mcgill, Coal, Bluebook, Aglc, Oscola, Nzlsg }

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum UnitKind { Caption, Toc, AuthorityList, Heading, Body, Footnote, Index }

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct UnitRange { pub start: usize, pub end: usize, pub kind: UnitKind }

/// Options for [`extract`].
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Options {
    pub remove_ambiguous: bool,
    pub resolve: bool,
    pub parallel: bool,
    /// Footnote ranges; absent uses `legal-structure`, empty disables auto-pairing.
    pub notes: Option<Vec<NoteRange>>,
    pub units: Option<Vec<UnitRange>>,
    /// Ordered jurisdiction tie-breakers (`["ca"]` default).
    pub jurisdiction_priority: Vec<String>,
    pub jurisdictions: Option<Vec<String>>,
    pub authorities: Option<Vec<Authority>>,
    pub forms: Option<Vec<Form>>,
    pub reporter_names: bool,
    pub alias_keys: bool,
    pub year_runs: bool,
    pub ocr_repairs: bool,
    pub relaxed: bool,
    pub styles: Option<Vec<CitationStyle>>,
    pub skip_authority_lists: bool,
    pub early_references: bool,
    pub detection_tier: Tier,
    pub resolution_tier: Tier,
    pub linking: Option<Linking>,
    pub extents: Vec<Extent>,
}

/// Toggleable mechanisms composing a resolution tier.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Linking {
    pub short_forms: bool,
    pub name_matching: bool,
    pub locators: bool,
    pub descriptive_names: bool,
    pub renumbered_notes: bool,
    pub party_names: bool,
    pub inferred_short_forms: bool,
    pub bare_mentions: bool,
    pub body_names: bool,
    pub body_citation_names: bool,
    pub confirmed_drift: bool,
    pub implied_ibid: bool,
    pub note_best_fit: bool,
    pub principal_statute: bool,
}

impl Linking {
    /// Default linking mechanisms for `tier`.
    pub fn for_tier(tier: Tier) -> Self {
        let moderate = Self {
            name_matching: true, short_forms: true, descriptive_names: true, body_names: true, body_citation_names: true,
            bare_mentions: true, implied_ibid: true, note_best_fit: true, principal_statute: true,
            ..Self::default()
        };
        match tier {
            Tier::Safest => Self { locators: true, confirmed_drift: true, ..Self::default() },
            Tier::Safe => Self { locators: true, ..Self::default() },
            Tier::Moderate => Self { renumbered_notes: true, ..moderate },
            Tier::Aggressive => Self { party_names: true, inferred_short_forms: true, ..moderate },
        }
    }

    /// The mechanisms a host names, else its tier's.
    pub(crate) fn chosen(linking: Option<&Linking>, tier: Tier) -> Self {
        linking.cloned().unwrap_or_else(|| Self::for_tier(tier))
    }
}

/// Known extent of a work keyed by [`crate::key`].
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct Extent {
    pub key: String,
    pub last_page: Option<u64>,
    pub paragraphs: Option<u64>,
    pub sections: Option<[u64; 2]>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            remove_ambiguous: false, resolve: true, parallel: true, notes: None, units: None,
            jurisdiction_priority: source::default_jurisdiction_priority(), jurisdictions: None,
            authorities: None, forms: None, reporter_names: true, alias_keys: true,
            year_runs: false, ocr_repairs: false, relaxed: false, styles: None,
            skip_authority_lists: false, early_references: false,
            detection_tier: Tier::Safe, resolution_tier: Tier::Safe, linking: None, extents: Vec::new(),
        }
    }
}

impl Options {
    pub(crate) fn us_forms(&self) -> bool {
        self.styles.as_ref().is_none_or(|styles| styles.contains(&CitationStyle::Bluebook))
            || source::us_jurisdiction(&self.jurisdiction_priority)
    }
    pub(crate) fn reads_us(&self) -> bool { self.jurisdictions.as_deref().is_none_or(source::us_jurisdiction) }
    pub(crate) fn reads_authority(&self, authorities: &[Authority]) -> bool {
        self.authorities.as_ref().is_none_or(|listed| authorities.iter().any(|a| listed.contains(a)))
    }
    pub(crate) fn reads_jurisdiction(&self, jurisdiction: Option<&str>) -> bool {
        listed(self.jurisdictions.as_deref(), jurisdiction)
    }
}

#[inline]
pub(crate) fn has_reason(c: &Citation, tag: &str) -> bool { c.reasons.iter().any(|r| r == tag) }

/// Whether `jurisdictions` includes `jurisdiction` (prefix-matched at `-` boundaries; `None` always passes).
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
pub fn extract(text: &str, options: &Options) -> Vec<Citation> { extract_inner(text, options, false).0 }

/// Keep engine failures visible to Rust callers and benchmarks. The JSON boundary
/// reports an error for the affected request so a batch can continue.
pub(crate) fn extract_with_parts(text: &str, options: &Options)
    -> (Vec<Citation>, Vec<source::SourcePart>, Vec<resolve::Resolution>) { extract_inner(text, options, true) }

fn extract_inner(text: &str, options: &Options, include_parts_and_urls: bool)
    -> (Vec<Citation>, Vec<source::SourcePart>, Vec<resolve::Resolution>) {
    let (mut citations, paired) = find::discover(text, options, true);
    let captions: Vec<_> = match &options.units {
        Some(units) => units.iter().filter(|u| u.kind == UnitKind::Caption).map(|u| u.start..u.end).collect(),
        None => legal_structure::caption_citation_ranges(text, &citations),
    };
    let outside_caption = |c: &Citation| !captions.iter().any(|span| span.contains(&c.span.start));
    if !captions.is_empty() || options.jurisdictions.is_some() {
        citations.retain(|citation| outside_caption(citation)
            && (options.jurisdictions.is_none() || !has_reason(citation, classify::NOT_READ)));
    }
    let mut citations = find::filter_citations(citations);
    let note_ranges = options.notes.as_deref().or_else(|| (!paired.is_empty()).then_some(paired.as_slice()));
    let notes = note_ranges.unwrap_or_default();
    let mut authority_list: Vec<_> = options.units.iter().flatten().filter(|unit| unit.kind == UnitKind::AuthorityList)
        .map(|unit| unit.start..unit.end).collect();
    if authority_list.is_empty() { authority_list = legal_structure::authority_list_ranges(text, &citations, notes); }
    if options.skip_authority_lists {
        citations.retain(|c| outside_caption(c) && !authority_list.iter().any(|range| range.contains(&c.span.start)));
        for (index, citation) in citations.iter_mut().enumerate() { citation.index = index; }
    }
    let keep = |c: &Citation| outside_caption(c) && (!options.skip_authority_lists
        || !authority_list.iter().any(|range| range.contains(&c.span.start)));
    metadata::attach(text, &mut citations);
    resolve::anchor_titles(text, &mut citations, notes);
    for citation in &mut citations {
        static CURRENT_YEAR: std::sync::LazyLock<i32> = std::sync::LazyLock::new(|| {
            use chrono::Datelike;
            chrono::Utc::now().year()});
        citation.fields.year_number = citation.fields.year.as_deref().and_then(|year| {
            let trimmed = year.trim_matches(crate::text::python_whitespace);
            if trimmed.len() == 4 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
                trimmed.parse::<i32>().ok()
            } else { crate::text::decimal(trimmed).and_then(|y| y.to_string().parse::<i32>().ok()) }
        }).filter(|year| (1600..=*CURRENT_YEAR + 1).contains(year));
        key::identify(citation, options.alias_keys);
    }
    if options.parallel {
        parallel::group(text, &mut citations);
        // A member given its group's court, jurisdiction or year is identified with them.
        for citation in citations.iter_mut().filter(|citation| citation.parallel_group.is_some()) {
            key::identify(citation, options.alias_keys);
        }
    }
    key::ocr_twins(&mut citations);
    key::titled_chapters(&mut citations);
    // A jurisdiction not read is not preferred either: the parts read the forms of those that are.
    let full_only = options.forms.as_deref() == Some(&[Form::Full]) && !options.resolve;
    let priority: Vec<String> = options.jurisdiction_priority.iter()
        .filter(|place| options.reads_jurisdiction(Some(place.split(':').next().unwrap_or(place)))).cloned().collect();
    let parts = if full_only && !include_parts_and_urls {
        Vec::new()
    } else {
        source::split_notes_inner(text, notes, &citations, &priority, include_parts_and_urls)
    };
    let linking = Linking::chosen(options.linking.as_ref(), options.resolution_tier);
    let push_kept = |dst: &mut Vec<Citation>, items: Vec<Citation>| {
        for mut item in items.into_iter().filter(keep) {
            item.index = dst.len();
            dst.push(item);
        }
    };
    let resolutions = if full_only {
        Vec::new()
    } else {
        let ibids = find::note_at_ibids(text, notes, &citations);
        push_kept(&mut citations, ibids);
        resolve::classify_repeated_citations(&mut citations, &authority_list);
        let authority_table = authority_table::AuthorityTable::build(&citations, &parts, notes);
        let short_refs = find::short_form_references(
            text, &citations, &authority_table, linking.bare_mentions, note_ranges, options.detection_tier);
        push_kept(&mut citations, short_refs);
        // A locator a note writes outside every citation, with no work of its own ("s. 503", "ss 31, 31.1 and 213",
        // "(see s 33(5))"), is a reference: to the work it names ("section 12 of the Charter"), else to the work the
        // resolver's other mechanisms find, within the works its locator fits.
        if !notes.is_empty() && options.detection_tier != Tier::Safest {
            let ranges = find::CitationRanges::new(citations.iter().map(|c| c.written_start()..c.full_span.end));
            let joined = |gap: &str| matches!(gap.trim_matches(|c: char| c.is_whitespace() || ",;:.".contains(c)), "" | "at");
            let provisions: Vec<_> = notes.iter().filter_map(|n| text.get(n.start..n.end).map(|w| (n.start, w)))
                .flat_map(|(off, w)| short_forms::provision_mentions(w).into_iter().map(move |(r, name)| (off + r.start..off + r.end, name)))
                .filter(|(r, _)| !ranges.overlaps(r))
                // One written right after or before a citation is that citation's pinpoint, not a standalone locator.
                .filter(|(r, _)| {
                    let after = ranges.previous(r.start).and_then(|e| text.get(e..r.start)).is_some_and(joined);
                    let next = ranges.next_start(r.end, text.len());
                    let before = (next < text.len()).then(|| text.get(r.end..next)).flatten().is_some_and(joined);
                    !after && !before
                }).map(|(r, name)| find::bare_locator_reference(text, r, name))
                .collect();
            push_kept(&mut citations, provisions);
        }
        if options.resolve {
            let input = resolve::ResolveInput {
                notes: note_ranges, links: &[], reading_order: None, source_parts: &parts, linking: &linking,
                extents: &options.extents, text: Some(text), authority_list: Some(&authority_list),
                authority_table: Some(&authority_table), need_urls: include_parts_and_urls,
            };
            let resolutions = resolve::resolve_with_sources(&citations, input);
            resolve::set_antecedents(&mut citations, &resolutions);
            resolutions
        } else { Vec::new() }
    };
    apply_post_extract_filters(&mut citations, text, options);
    (citations, parts, resolutions)
}

impl Tier {
    /// Safest limits discovery to high-precision forms. Safe still reads explicit citations.
    pub(crate) fn allows_form_reason(self, reason: &str) -> bool {
        if self != Self::Safest { return true; }
        !matches!(reason,
            "book_grammar" | "court_file_grammar" | "commonwealth_docket_grammar" | "ke_case_grammar"
            | "database_grammar" | "online_grammar" | "report_grammar" | "encyclopedia_grammar"
            | "paper_grammar" | "parliamentary_grammar" | "constitution_name_grammar"
            | "law_commission_grammar" | "foreign_court_grammar" | "news_grammar")
    }
}

/// Apply the document year, confidence tier and output filters.
fn apply_post_extract_filters(citations: &mut Vec<Citation>, text: &str, options: &Options) {
    // Document-Era Causality Veto: reject short/ambiguous reporter collisions whose year exceeds doc_year + 1.
    if let Some(doc_year) = infer_document_header_year(text) {
        citations.retain(|c| {
            if c.form != Form::Full || c.format != Some(crate::model::Format::Reporter) { return true; }
            let rep_letters = c.fields.reporter.as_deref()
                .map_or(0, |r| r.bytes().filter(u8::is_ascii_alphabetic).count());
            !(1..=3).contains(&rep_letters) || c.fields.year_number.is_none_or(|yr| yr <= doc_year + 1)});
    }
    if matches!(options.detection_tier, Tier::Safest | Tier::Safe) {
        // Keep books identified by a resolved reference even when publisher is absent.
        let targets: std::collections::HashSet<_> = citations.iter().filter_map(|c| c.antecedent).collect();
        let mut bare_url_counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for c in citations.iter().filter(|c| has_reason(c, "online_bare")) {
            *bare_url_counts.entry(c.span.text.clone()).or_default() += 1;
        }
        let is_pathless_url = |url: &str| {
            let trimmed = url.trim_end_matches('/');
            !trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest).contains('/')
        };
        citations.retain(|c| !c.reasons.iter().any(|r| {
            !options.detection_tier.allows_form_reason(r)
                || matches!(r.as_str(), "bare_case_style" | "short_form_mention" | "author_year_reference")
                || (r == "online_bare" && !c.span.text.contains("doi.org/") && !targets.contains(&c.index)
                    && (is_pathless_url(&c.span.text) || bare_url_counts.get(c.span.text.as_str()).copied().unwrap_or(0) >= 3))
                || (r == "book_grammar" && c.fields.publisher.is_none() && !targets.contains(&c.index))
        }));
    }
    if options.detection_tier == Tier::Safest {
        citations.retain(|citation| {
            if citation.is_ambiguous() || has_reason(citation, "citation_grammar") { return false; }
            match citation.form {
                Form::Supra | Form::Ibid => true,
                Form::Short => citation.antecedent.is_some(),
                Form::Full => matches!(citation.format, Some(Format::Neutral | Format::Reporter | Format::CanLii))
                    || (citation.authority.is_legislation() && citation.reasons.iter().any(|r| matches!(r.as_str(),
                        "title_year_statute_grammar" | "ca_statute_grammar" | "uk_statute_grammar"
                        | "statute_grammar" | "court_rules_grammar"))) || has_reason(citation, "article_grammar"),
                Form::Reference => citation.reasons.iter().any(|r| matches!(r.as_str(),
                    "pre_of_named_source" | "bare_act_reference" | "case_name_reference")),
                Form::Unknown => false,
            }});
    }
    if options.remove_ambiguous { citations.retain(|c| !c.is_ambiguous()); }
    citations.retain(|c| options.authorities.as_ref().is_none_or(|l| l.contains(&c.authority))
        && options.forms.as_ref().is_none_or(|l| l.contains(&c.form)));
}

/// Infer a document's own decision/filing year from explicit header date cues in the first 1,500 chars.
fn infer_document_header_year(text: &str) -> Option<i32> {
    let cap_end = text.char_indices().nth(1500).map_or(text.len(), |(i, _)| i);
    crate::text::grammar_re!("find.header-date").captures(&text[..cap_end])
        .and_then(|c| c.get(1)?.as_str().parse::<i32>().ok())
        .filter(|&y| (1700..=2026).contains(&y))
}

pub use find::has_citation;

#[cfg(test)]
mod phase2_tests {
    use super::*;

    #[test]
    fn ibid_names_in_guards() {
        assert!(resolve::ibid_names_in("123.\n\n52 ").is_empty());
        assert!(resolve::ibid_names_in("see R v Smith, [2020] 1 SCR 1.\n\n52 ").is_empty());
    }
}
