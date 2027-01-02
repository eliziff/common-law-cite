//! Deterministic legal citation extraction, classification, resolution and formatting.
//!
//! Pipeline (`v2`): `lex` (AVX2/scalar) -> `parse` -> `link` (`ref_pass` -> `cluster` -> `resolve`) -> `project`.
//! [`extract`] runs all stages; [`extract_into`] / [`parse_stage2_into`] / [`link_units_into`] expose zero-copy views;
//! [`annotate`], [`format`], [`url`] and [`registry`] operate on output.

// The citation engine's data (common-law-cite-data): its tests run the engine.
#[cfg(test)]
use common_law_cite_data as _;
pub mod annotate;
pub mod authorities;
pub(crate) mod fx {
    pub(crate) use rustc_hash::{FxHashMap as FxMap, FxHashSet as FxSet};
}

pub mod aliases;
pub mod api;
pub mod clean;
pub mod cues;
pub mod excerpt;
mod extents;
pub mod find;
pub mod format;
pub mod key;
pub use common_law_cite_model as model;
mod linked;
pub mod parallel;
mod readers;
use readers::read_each;
pub use readers::submit_read;
pub mod registry;
pub mod resolve;
pub mod source;
pub mod text;
pub mod url;
pub mod v2;

/// Reference-marker helpers shared with downstream verifiers (`alr-verifier`, TS declarations).
pub mod short_forms {
    use crate::model::PinpointKind;
    use crate::v2::ir::{CiteKind, RefCite};
    use serde::Serialize;

    /// Reference markers: kind (`"ibid"`, `"supra"`, or `""`), note numbers, and normalized text.
    #[derive(Clone, Debug, Serialize)]
    #[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
    pub struct ReferenceInfo {
        pub kind: &'static str,
        pub notes: Vec<String>,
        pub normalized: String,
    }

    fn with_parsed_refs<R>(text: &str, f: impl FnOnce(&[crate::v2::ir::ParsedCite], &[crate::v2::ir::ParsedPin]) -> R) -> R {
        let opts = crate::Options { resolve: false, ..crate::Options::default() };
        crate::v2::with_tls_scratch(|s| {
            let scan = crate::v2::lex::DocScan::scan_with_bufs(text, crate::v2::lex::SimdMode::Auto, &mut s.scan_bufs);
            crate::v2::parse::parse_all_into(&scan, &opts, &mut s.parsed);
            scan.recycle(&mut s.scan_bufs);
            f(&s.parsed.cites, &s.parsed.pins)
        })
    }

    pub fn reference_info(text: &str) -> ReferenceInfo {
        let kind = with_parsed_refs(text, |cites, _| {
            let mut k = "";
            for c in cites {
                match c.kind {
                    CiteKind::Ref(RefCite::Ibid) => return "ibid",
                    CiteKind::Ref(RefCite::Supra { .. }) if k.is_empty() => k = "supra",
                    _ => {}
                }
            }
            k
        });
        let notes = crate::v2::parse::reference::note_references(text).into_iter().map(|r| r.note.to_string()).collect();
        ReferenceInfo { kind, notes, normalized: crate::text::normalize_javascript_whitespace(text) }
    }

    pub fn supra_hint(text: &str, aggressive: bool) -> String {
        let trim_h = |h: &str| crate::text::normalize_javascript_whitespace(
            h.trim_start_matches(|c: char| c.is_whitespace() || "([{\"'“”".contains(c))
                .trim_end_matches(|c: char| c.is_whitespace() || ")]}\"'“”,".contains(c)),
        );
        with_parsed_refs(text, |cites, _| cites.iter().filter(|c| matches!(c.kind, CiteKind::Ref(RefCite::Supra { .. }))).find_map(|c| {
            c.style.map(|st| trim_h(st.slice(text))).filter(|h| !h.is_empty()).or_else(|| {
                aggressive.then(|| trim_h(crate::v2::link::norm::normalize_ref_name(&text[..c.span.start as usize])))
                    .filter(|h| h.chars().any(|ch| ch.is_ascii_alphabetic()))
            })
        }).unwrap_or_default())
    }

    pub fn fallback_hint(text: &str) -> String {
        with_parsed_refs(text, |cites, _| {
            let Some(c) = cites.iter().find(|c| matches!(c.kind, CiteKind::Ref(RefCite::Supra { .. }))) else { return String::new() };
            let p = crate::v2::link::norm::normalize_ref_name(text[..c.span.start as usize].trim()).trim_matches([' ', ',', ';', ':', '.']);
            p.chars().skip(p.chars().count().saturating_sub(80)).collect()
        })
    }

    /// Own-scope pinpoints replace inherited CanLII fragments; bare supra removes it; bare ibid retains it.
    pub fn reanchor_reference(origin_link: &str, text: &str) -> String {
        let link = origin_link.split(crate::text::python_whitespace).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
        if link.is_empty() || link.eq_ignore_ascii_case("other") || !crate::text::contains_ascii_ci(&link, b"canlii.org") { return link; }
        let base = link.split('#').next().unwrap_or("").trim();
        let (is_doc, is_laws) = (crate::text::contains_ascii_ci(base, b"/doc/"), crate::text::contains_ascii_ci(base, b"/laws/"));
        with_parsed_refs(text, |cites, pins| {
            let (mut saw_ibid, mut saw_supra) = (false, false);
            for c in cites {
                match c.kind {
                    CiteKind::Ref(RefCite::Ibid) => saw_ibid = true,
                    CiteKind::Ref(RefCite::Supra { .. }) => saw_supra = true,
                    _ => continue,
                }
                let ps = c.pins_start as usize;
                for p in &pins[ps..(ps + c.pins_len as usize).min(pins.len())] {
                    let first = p.first.slice(text).trim();
                    if first.is_empty() { continue; }
                    if is_doc && p.kind == PinpointKind::Paragraph { return Some(format!("{base}#par{first}")); }
                    if is_laws && matches!(p.kind, PinpointKind::Section | PinpointKind::Rule | PinpointKind::Article) { return Some(format!("{base}#sec{first}")); }
                }
            }
            (!saw_ibid && saw_supra).then(|| base.to_owned())
        }).unwrap_or(link)
    }
}

pub use legal_grammar as grammar;
pub use extents::{pinpoints_within_extent, register as register_extents, register_blob as register_extents_blob, registered as registered_extent};
pub use resolve::locator_fits_target;

include!(concat!(env!("OUT_DIR"), "/engine_fingerprint.rs"));

pub use v2::ir::{ByteSpan, CiteId};
pub use v2::link::{extract_into, link_units_into, parse_stage2_into, AuthorityCluster, ClusterId, NormalizedPin, ParsedUnit, ResolvedCite, ResolvedView, Scratch, Stage2View};

/// Force lazy statics during [`warm`].
macro_rules! warm_statics { ($($name:path),* $(,)?) => { $(std::sync::LazyLock::force(&$name);)* }; }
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
    v2::warm_v2, aliases::warm, registry::warm, source::warm,
    warm_sample,
];

pub fn warm() { for step in WARM_STEPS { step(); } }

/// Run one [`warm`] step by index and return the total step count.
pub fn warm_step(step: usize) -> usize {
    if let Some(run) = WARM_STEPS.get(step) { run(); }
    WARM_STEPS.len()
}

fn warm_sample() {
    let mut start = WARM_SAMPLE.find('\n').map_or(WARM_SAMPLE.len(), |end| end + 1);
    let notes: Vec<_> = WARM_SAMPLE[start..].split('\n').enumerate().map(|(i, line)| {
        let n = serde_json::json!({"number": i + 1, "start": start, "end": start + line.len()});
        start += line.len() + 1; n
    }).collect();
    let call = |m: &str, r: serde_json::Value| api::call_value(m, r).expect("warm-up call");
    let ext = call("extract", serde_json::json!({"text": WARM_SAMPLE, "options": {"notes": notes, "detectionTier": "safe", "resolutionTier": "safe"}}));
    call("authorities", serde_json::json!({"citations": ext["citations"], "authorities": ext["authorities"]}));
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
pub enum CitationStyle { #[default] Mcgill, Coal, Bluebook, Aglc, Oscola, Nzlsg, Sal, Salj, Ili, Pulp }

impl CitationStyle {
    pub const ALL: &[Self] = &[
        Self::Mcgill, Self::Coal, Self::Oscola, Self::Aglc, Self::Nzlsg,
        Self::Bluebook, Self::Sal, Self::Salj, Self::Ili, Self::Pulp,
    ];

    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Mcgill => "mcgill", Self::Coal => "coal", Self::Oscola => "oscola",
            Self::Aglc => "aglc", Self::Nzlsg => "nzlsg", Self::Bluebook => "bluebook",
            Self::Sal => "sal", Self::Salj => "salj", Self::Ili => "ili", Self::Pulp => "pulp",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "mcgill" => Self::Mcgill, "coal" | "rjal" => Self::Coal, "oscola" => Self::Oscola,
            "aglc" | "aglc4" => Self::Aglc, "nzlsg" => Self::Nzlsg, "bluebook" | "indigo" => Self::Bluebook,
            "sal" => Self::Sal, "salj" => Self::Salj, "ili" => Self::Ili, "pulp" => Self::Pulp,
            _ => return None,
        })
    }
}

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
    /// Footnote ranges; absent infers footnotes automatically, empty disables auto-pairing.
    pub notes: Option<Vec<NoteRange>>,
    pub units: Option<Vec<UnitRange>>,
    /// Ordered jurisdiction tie-breakers (`[]` default).
    pub jurisdiction_priority: Vec<String>,
    pub jurisdictions: Option<Vec<String>>,
    pub authorities: Option<Vec<Authority>>,
    pub forms: Option<Vec<Form>>,
    pub reporter_names: bool,
    pub alias_keys: bool,
    pub year_runs: bool,
    pub ocr_repairs: bool,
    pub relaxed: bool,
    /// Emit `eyecite`-aligned span/fullSpan boundaries and default empty jurisdiction priority to `["us"]`.
    pub eyecite_compat: bool,
    pub styles: Option<Vec<CitationStyle>>,
    pub skip_authority_lists: bool,
    pub early_references: bool,
    pub detection_tier: Tier,
    pub resolution_tier: Tier,
    pub linking: Option<Linking>,
    pub extents: Vec<Extent>,
    /// Optional Pass-2 residual graph resolver (off by default; requires `residual-model` feature).
    #[cfg(feature = "residual-model")]
    pub residual_mode: Option<ResidualMode>,
}

/// Operating mode for the optional Pass-2 residual citation resolver.
#[cfg(feature = "residual-model")]
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub enum ResidualMode {
    /// Highest precision (zero CoreCL false positives on development benchmarks).
    Strict,
    /// High precision with broader recall (~99.9% CoreCL precision).
    Balanced,
    /// Broad recall across explicit and bare references (~99.4% CoreCL precision).
    HighRecall,
    /// Custom probability cutoffs in `[0.0, 1.0]`.
    Custom {
        explicit_min_p: f32,
        bare_min_p: f32,
        verify_switch_min_p: Option<f32>,
    },
}

#[cfg(feature = "residual-model")]
impl ResidualMode {
    pub const fn thresholds(self) -> v2::link::res_kernel::ResidualThresholds {
        match self {
            Self::Strict => v2::link::res_kernel::ResidualThresholds {
                explicit_min_p: 0.86,
                bare_min_p: 0.86,
                verify_switch_min_p: None,
            },
            Self::Balanced => v2::link::res_kernel::ResidualThresholds {
                explicit_min_p: 0.83,
                bare_min_p: 0.83,
                verify_switch_min_p: None,
            },
            Self::HighRecall => v2::link::res_kernel::ResidualThresholds {
                explicit_min_p: 0.78,
                bare_min_p: 0.78,
                verify_switch_min_p: None,
            },
            Self::Custom { explicit_min_p, bare_min_p, verify_switch_min_p } => {
                v2::link::res_kernel::ResidualThresholds { explicit_min_p, bare_min_p, verify_switch_min_p }
            }
        }
    }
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
        let base = |renumbered_notes, party_names, inferred_short_forms| Self {
            name_matching: true, short_forms: true, descriptive_names: true, body_names: true, body_citation_names: true,
            bare_mentions: true, implied_ibid: true, note_best_fit: true, principal_statute: true,
            renumbered_notes, party_names, inferred_short_forms, ..Self::default()
        };
        match tier {
            Tier::Safest => Self { locators: true, confirmed_drift: false, ..Self::default() },
            Tier::Safe => Self { locators: true, ..Self::default() },
            Tier::Moderate => base(true, false, false),
            Tier::Aggressive => base(false, true, true),
        }
    }

    /// The mechanisms a host names, else its tier's.
    pub(crate) fn chosen(linking: Option<&Linking>, tier: Tier) -> Self { linking.cloned().unwrap_or_else(|| Self::for_tier(tier)) }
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
            year_runs: false, ocr_repairs: false, relaxed: false, eyecite_compat: false, styles: None,
            skip_authority_lists: false, early_references: false,
            detection_tier: Tier::Safe, resolution_tier: Tier::Safe, linking: None, extents: Vec::new(),
            #[cfg(feature = "residual-model")]
            residual_mode: None,
        }
    }
}

impl Options {
    pub(crate) fn unresolved() -> Self { Self { resolve: false, parallel: false, ..Self::default() } }
    pub(crate) fn reads_jurisdiction(&self, jurisdiction: Option<&str>) -> bool { listed(self.jurisdictions.as_deref(), jurisdiction) }
}
#[inline] pub(crate) fn has_reason(c: &Citation, tag: &str) -> bool { c.reasons.iter().any(|r| r == tag) }
/// Whether `jurisdictions` includes `jurisdiction` (prefix-matched at `-` boundaries; `None` always passes).
fn listed(jurisdictions: Option<&[String]>, jurisdiction: Option<&str>) -> bool {
    jurisdiction.is_none_or(|j| jurisdictions.is_none_or(|ls| ls.iter().any(|p| crate::text::jurisdiction_within(j, p))))
}

/// Find, classify and (optionally) resolve every citation in `text`.
///
/// ```
/// # use common_law_cite_data as _;
/// let citations = common_law_cite::extract("R v Jordan, 2016 SCC 27 at para 5.", &Default::default());
/// assert_eq!(citations[0].cite.as_ref().unwrap().text, "2016 SCC 27");
/// ```
pub fn extract(text: &str, options: &Options) -> Vec<Citation> { extract_inner(text, options, false).0 }

pub(crate) fn extract_inner(text: &str, options: &Options, include_parts: bool) -> (Vec<Citation>, Vec<source::SourcePart>, Vec<resolve::Resolution>, Vec<Vec<usize>>) {
    v2::with_tls_scratch(|scratch| {
        let v = v2::link::extract_into(text, options, scratch);
        if include_parts { (v.project_citations(), v.project_source_parts(), v.project_resolutions(), v.project_authorities()) }
        else { (v.project_citations(), Vec::new(), Vec::new(), Vec::new()) }
    })
}

/// Align cite/extent boundaries with Free Law Project's `eyecite` conventions.
pub(crate) fn apply_eyecite_compat(citations: &mut [Citation], text: &str) {
    let resize = |span: &mut Span, start: Option<usize>, end: Option<usize>| {
        let (s, e) = (start.unwrap_or(span.start), end.unwrap_or(span.end));
        if let Some(slice) = text.get(s..e) { (span.start, span.end, span.text) = (s, e, slice.to_owned()); }
    };
    let mut group_start: std::collections::HashMap<usize, usize> = citations.iter().map(|c| (c.index, c.extent.start)).collect();
    for c in citations.iter() {
        if let Some(g) = c.parallel_group { group_start.entry(g).and_modify(|s| *s = (*s).min(c.extent.start)).or_insert(c.extent.start); }
    }
    for c in citations.iter_mut() {
        match c.form {
            Form::Full => {
                if c.authority == Authority::Journal {
                    let core_start = c.core().start;
                    if c.extent.start < core_start { resize(&mut c.extent, Some(core_start), None); }
                }
                if let Some(end) = c.parentheticals.iter().filter(|p| p.kind == ParentheticalKind::Explanatory && p.span.end > c.extent.end).map(|p| p.span.end).max() { resize(&mut c.extent, None, Some(end)); }
                if let Some(start) = c.parallel_group.and_then(|g| group_start.get(&g).copied()).filter(|&s| s < c.extent.start) { resize(&mut c.extent, Some(start), None); }
            }
            Form::Short if c.authority == Authority::Case => {
                if let Some(cite) = c.cite.as_mut() {
                    if let Some(end) = c.pinpoints.first().map(|p| p.span.end).filter(|&e| e > cite.end) { resize(cite, None, Some(end)); }
                }
            }
            Form::Ibid | Form::Supra => {
                let base_end = c.cite.as_ref().map_or(c.extent.end, |s| s.end);
                let pin_end = c.pinpoints.iter().map(|p| p.span.end).max().unwrap_or(base_end).max(base_end);
                if let Some(cite) = c.cite.as_mut() { if pin_end != cite.end { resize(cite, None, Some(pin_end)); } }
                if pin_end < c.extent.end { resize(&mut c.extent, None, Some(pin_end)); }
            }
            _ => {}
        }
    }
}

impl Tier {
    /// Safest limits discovery to high-precision forms. Safe still reads explicit citations.
    pub(crate) fn allows_form_reason(self, reason: &str) -> bool {
        self != Self::Safest || !matches!(reason,
            "book_grammar" | "book_treatise_grammar" | "court_file_grammar" | "commonwealth_docket_grammar" | "employment_tribunal_grammar" | "ke_case_grammar"
            | "database_grammar" | "online_grammar" | "report_grammar" | "encyclopedia_grammar"
            | "paper_grammar" | "parliamentary_grammar" | "foreign_parliamentary_grammar" | "constitution_name_grammar"
            | "law_commission_grammar" | "foreign_court_grammar" | "news_grammar")
    }
}

static CURRENT_YEAR: std::sync::LazyLock<i32> = std::sync::LazyLock::new(|| {
    let z = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) / 86_400) as i64 + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097) as u64);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    (yoe as i64 + era * 400 + i64::from(if mp < 10 { mp + 3 } else { mp - 9 } <= 2)) as i32
});

pub(crate) fn current_year() -> i32 { *CURRENT_YEAR }

pub use find::has_citation;

#[cfg(test)]
mod phase2_tests {
    use super::*;

    #[test]
    fn eyecite_compat_aligns_span_conventions_and_us_default() {
        let opts = Options { eyecite_compat: true, ..Options::default() };
        let c = extract("before Foo, supra, at 2 (overruling ...)", &opts);
        assert_eq!(c[0].core().text, "supra, at 2");
        assert_eq!(c[0].extent.text, "Foo, supra, at 2");

        let c = extract("Id. at 2 (overruling ...)", &opts);
        assert_eq!(c[0].core().text, "Id. at 2");
        assert_eq!(c[0].extent.text, "Id. at 2");

        let c = extract("Roe v. Wade, 410 U.S. 113, 93 S. Ct. 705 (1973) (overruling foo)", &opts);
        assert_eq!(c[0].extent.start, 0);
        assert_eq!(c[1].extent.start, 0);
        assert!(c[1].extent.text.ends_with("(overruling foo)"));

        let c = extract("See 1 U. S., at 20-25.", &opts);
        assert_eq!(c[0].core().text, "1 U. S., at 20-25");

        let c = extract("He worked for White Rose. White v. White Rose Food, 237 F.3d 174 (2d Cir. 2001).", &Options::default());
        assert_eq!(c[0].name.as_ref().map(|s| s.text.as_str()), Some("White v. White Rose Food"));
    }
}
