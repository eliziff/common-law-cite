//! Hand-built citations and a small registry for the downstream stage tests
//! (parallel, resolve, key, format, url), independent of find/classify.
#![allow(dead_code)]

use common_law_cite::registry::Registry;
use common_law_cite::{
    Authority, Citation, CourtRef, Fields, Form, Format, Options, Parties, Pinpoint, PinpointKind, Span, Tier,
};

pub fn span(text: &str, start: usize) -> Span { Span { start, end: start + text.len(), text: text.to_owned() } }

/// Offset of the `occurrence`th (0-based) `needle` in `text`.
pub fn at(text: &str, needle: &str, occurrence: usize) -> usize {
    text.match_indices(needle).nth(occurrence).unwrap_or_else(|| panic!("{needle:?} #{occurrence} not in {text:?}")).0
}

pub struct B(pub Citation);
pub fn cite(index: usize, form: Form, authority: Authority, core: &str, start: usize) -> B {
    let s = span(core, start);
    let (name, cite) = if form == Form::Reference { (Some(s.clone()), None) } else { (None, Some(s.clone())) };
    B(Citation { index, form, authority, extent: s, name, cite, ..Citation::default() })
}
pub fn case(index: usize, core: &str, start: usize) -> B { cite(index, Form::Full, Authority::Case, core, start) }

impl B {
    pub fn format(mut self, format: Format) -> Self { self.0.format = Some(format); self }
    pub fn authority(mut self, authority: Authority) -> Self { self.0.authority = authority; self }
    pub fn fields(mut self, edit: impl FnOnce(&mut Fields)) -> Self { edit(&mut self.0.fields); self }
    pub fn neutral(self, year: &str, series: &str, number: &str) -> Self {
        self.format(Format::Neutral).fields(|f| {
            (f.year, f.series, f.number) = (Some(year.into()), Some(series.into()), Some(number.into()));
        })
    }
    pub fn reporter(self, year: Option<&str>, volume: Option<&str>, reporter: &str, page: &str) -> Self {
        self.format(Format::Reporter).fields(|f| {
            (f.year, f.volume) = (year.map(Into::into), volume.map(Into::into));
            (f.reporter, f.page) = (Some(reporter.into()), Some(page.into()));
        })
    }
    pub fn court(mut self, id: &str) -> Self { self.0.court = Some(CourtRef { id: id.into(), text: id.to_uppercase() }); self }
    pub fn jurisdiction(mut self, id: &str) -> Self { self.0.jurisdiction = Some(id.into()); self }
    pub fn style(mut self, style: &str) -> Self {
        let start = self.0.core().start.saturating_sub(style.len() + 2);
        self.0.name = Some(span(style, start));
        self.0.extent = Span { start, end: self.0.extent.end, text: format!("{style}, {}", self.0.extent.text) };
        self.0.short_name = Some(style.into());
        self
    }
    pub fn parties(mut self, plaintiff: &str, defendant: &str) -> Self {
        self.0.parties = Some(Parties { plaintiff: Some(plaintiff.into()), defendant: Some(defendant.into()) });
        self
    }
    pub fn short(mut self, name: &str) -> Self { self.0.short_name = Some(name.into()); self }
    pub fn explicit(mut self, name: &str) -> Self { self.0.explicit_short_name = Some(name.into()); self }
    pub fn note(self, note: u32) -> Self { self.fields(|f| f.note = Some(note)) }
    pub fn pin(mut self, kind: PinpointKind, first: &str, last: Option<&str>) -> Self {
        self.0.pinpoints.push(Pinpoint { kind, span: span(first, 0), first: first.into(), last: last.map(Into::into) });
        self
    }
    pub fn full_to(mut self, text: &str, end: usize) -> Self {
        self.0.extent = span(&text[self.0.extent.start..end], self.0.extent.start);
        self
    }
    pub fn language(mut self, language: &str) -> Self { self.0.language = Some(language.into()); self }
    pub fn build(self) -> Citation { self.0 }
}

pub fn ibid(index: usize, start: usize) -> Citation { cite(index, Form::Ibid, Authority::Unknown, "Ibid", start).build() }
pub fn supra(index: usize, name: Option<&str>, note: Option<u32>, start: usize) -> Citation {
    let text = note.map_or_else(|| "supra".to_owned(), |n| format!("supra note {n}"));
    let mut citation = cite(index, Form::Supra, Authority::Unknown, &text, start).build();
    (citation.fields.note, citation.short_name) = (note, name.map(Into::into));
    citation
}

pub fn registry() -> &'static Registry { common_law_cite::registry::registry() }
pub fn ext(text: &str) -> Vec<Citation> { common_law_cite::extract(text, &Options::default()) }
pub fn ext_one(text: &str) -> Citation {
    let cs = ext(text);
    assert_eq!(cs.len(), 1, "{text}: {cs:#?}");
    cs.into_iter().next().unwrap()
}
pub fn ext_res(text: &str) -> Vec<Citation> { extract_opts(text, Options { resolve: true, ..Options::default() }) }
pub fn ext_jur(jur: &str, text: &str) -> Vec<Citation> {
    extract_opts(text, Options { resolve: true, jurisdiction_priority: vec![jur.to_owned()], ..Options::default() })
}
pub fn ext_mod(text: &str) -> Vec<Citation> {
    extract_opts(text, Options { detection_tier: Tier::Moderate, ..Options::default() })
}
pub fn ext_mod_res(text: &str) -> Vec<Citation> {
    extract_opts(text, Options { resolve: true, detection_tier: Tier::Moderate, resolution_tier: Tier::Moderate, ..Options::default() })
}
pub fn scoped_simple(jur: &str, text: &str) -> Vec<Citation> {
    extract_opts(text, Options { jurisdiction_priority: vec![jur.to_owned()], ..Options::default() })
}
fn extract_opts(text: &str, opts: Options) -> Vec<Citation> { common_law_cite::extract(text, &opts) }

pub fn ext_api(jur: &str, text: &str, tier: Tier, scoped: bool) -> common_law_cite::api::ExtractResponse {
    let opts = Options {
        resolve: true, detection_tier: tier, resolution_tier: tier,
        jurisdiction_priority: vec![jur.to_owned()],
        jurisdictions: scoped.then(|| [jur.to_owned()].into_iter().collect()), ..Options::default()
    };
    let req = common_law_cite::api::ExtractRequest { text: text.to_owned(), options: opts, ..Default::default() };
    common_law_cite::api::extract(&req).unwrap()
}

pub fn cores(citations: &[Citation]) -> Vec<&str> { citations.iter().map(|c| c.core().text.as_str()).collect() }
pub fn pins(c: &Citation) -> Vec<(PinpointKind, String, Option<String>)> {
    c.pinpoints.iter().map(|p| (p.kind, p.first.clone(), p.last.clone())).collect()
}
pub fn pin(kind: PinpointKind, first: &str) -> (PinpointKind, String, Option<String>) { (kind, first.to_owned(), None) }
pub fn range(kind: PinpointKind, first: &str, last: &str) -> (PinpointKind, String, Option<String>) {
    (kind, first.to_owned(), Some(last.to_owned()))
}

pub fn assert_lossless(text: &str, citations: &[Citation]) {
    let (mut rebuilt, mut cursor) = (String::new(), 0);
    for citation in citations {
        let s = &citation.extent;
        assert!(s.start >= cursor, "{text}: overlapping {citations:#?}");
        assert_eq!(&text[s.start..s.end], s.text);
        rebuilt.push_str(&text[cursor..s.start]);
        rebuilt.push_str(&s.text);
        cursor = s.end;
    }
    rebuilt.push_str(&text[cursor..]);
    assert_eq!(rebuilt, text);
}

fn opt(s: &str) -> Option<&str> { (!s.is_empty()).then_some(s) }
pub fn first_form(out: &[Citation], form: Form) -> &Citation {
    out.iter().find(|c| c.form == form).unwrap_or_else(|| panic!("missing {form:?} in {out:#?}"))
}
pub fn first_ant(out: &[Citation], form: Form) -> Option<usize> { first_form(out, form).antecedent }
fn has_match(out: &[Citation], pred: impl Fn(&Citation) -> bool, style: &str, pin: &str, label: &str) {
    let (style, pin) = (opt(style), opt(pin));
    assert!(out.iter().any(|c| {
        pred(c) && style.is_none_or(|s| style_of(c) == Some(s)) && pin.is_none_or(|p| pin_of(c) == Some(p))
    }), "missing {label} style={style:?} pin={pin:?} in {out:#?}");
}
pub fn by_span<'a>(out: &'a [Citation], needle: &str) -> &'a Citation {
    out.iter().find(|c| c.core().text == needle).unwrap_or_else(|| panic!("missing span `{needle}` in {out:#?}"))
}
pub fn by_span_sub<'a>(out: &'a [Citation], needle: &str) -> &'a Citation {
    out.iter().find(|c| c.core().text.contains(needle))
        .or_else(|| out.iter().find(|c| c.extent.text.starts_with(needle)))
        .or_else(|| out.iter().find(|c| c.extent.text.contains(needle)))
        .unwrap_or_else(|| panic!("missing span containing `{needle}` in {out:#?}"))
}
pub fn style_of(c: &Citation) -> Option<&str> { c.name.as_ref().map(|s| s.text.as_str()) }
pub fn pin_of(c: &Citation) -> Option<&str> { c.pin.as_ref().map(|p| p.text.as_str()) }
fn assert_clustered(out: &[Citation], a: &str, b: &str) {
    let (ia, ib) = (by_span_sub(out, a).index, by_span_sub(out, b).index);
    let clusters = common_law_cite::resolve::authorities(out);
    assert!(clusters.iter().any(|cl| cl.contains(&ia) && cl.contains(&ib)),
        "expected `{a}` ({ia}) and `{b}` ({ib}) in same cluster: {clusters:?}");
}

pub fn ext_with_notes(text: &str, jur: Option<&str>, note_texts: &[&str]) -> Vec<Citation> {
    let notes = note_texts.iter().enumerate().map(|(i, s)| {
        let start = text.find(s).unwrap();
        common_law_cite::NoteRange {
            number: (i + 1) as u32, start, end: start + s.len(),
            anchor: Some(text.find(&format!(".{}", i + 1)).unwrap() + 1), sequence: 0,
        }
    }).collect();
    let opts = Options {
        resolve: true, jurisdiction_priority: jur.map_or_else(Vec::new, |j| vec![j.to_owned()]),
        notes: Some(notes), ..Options::default()
    };
    let req = common_law_cite::api::ExtractRequest { text: text.to_owned(), options: opts, ..Default::default() };
    common_law_cite::api::extract(&req).unwrap().citations
}

pub fn statute(core: &str, series: Option<&str>, year: Option<&str>, chapter: &str) -> Citation {
    cite(0, Form::Full, Authority::Statute, core, 0).format(Format::StatuteVolume).fields(|f| {
        (f.series, f.year, f.chapter) = (series.map(Into::into), year.map(Into::into), Some(chapter.into()));
    }).build()
}
pub fn regulation(core: &str, series: &str, year: Option<&str>, number: Option<&str>, chapter: Option<&str>) -> Citation {
    cite(0, Form::Full, Authority::Regulation, core, 0).format(Format::RegulationSeries).fields(|f| {
        (f.series, f.year) = (Some(series.into()), year.map(Into::into));
        (f.regulation, f.chapter) = (number.map(Into::into), chapter.map(Into::into));
    }).build()
}
pub fn annotate(text: &str, annotations: &[common_law_cite::annotate::Annotation]) -> String {
    use common_law_cite::annotate::{prepare, render, Unbalanced};
    render(text, &prepare(text, annotations, Unbalanced::Unchecked, |_, a| Some(a.start..a.end)))
}
pub fn annotate_source(
    source: &str, cleaned: &common_law_cite::clean::Cleaned,
    annotations: &[common_law_cite::annotate::Annotation], unbalanced: common_law_cite::annotate::Unbalanced,
) -> String {
    common_law_cite::annotate::render(source, &common_law_cite::annotate::source_annotations(source, cleaned, annotations, unbalanced))
}

#[derive(serde::Deserialize)]
struct FixtureCase {
    text: Option<String>, samples: Option<Vec<String>>, mode: Option<String>, jur: Option<String>,
    ibid_ant: Option<String>, supra_ant: Option<String>, len: Option<usize>, auths_len: Option<usize>,
    auths_eq: Option<Vec<Vec<usize>>>,
    #[serde(default)] has: Vec<[String; 3]>,
    #[serde(default)] has_sub: Vec<[String; 3]>,
    #[serde(default)] needles: Vec<String>,
    #[serde(default)] spans: Vec<String>,
    #[serde(default)] pins: Vec<String>,
    #[serde(default)] targets: Vec<[String; 2]>,
    #[serde(default)] ants: Vec<[String; 2]>,
    #[serde(default)] ants_exact: Vec<[String; 2]>,
    #[serde(default)] clustered: Vec<[String; 2]>,
    #[serde(default)] parallel: Vec<[String; 2]>,
    #[serde(default)] not_clustered: Vec<[String; 2]>,
    #[serde(default)] no_span_contains: Vec<String>,
    #[serde(default)] no_span_eq: Vec<String>,
    #[serde(default)] jurs: Vec<String>,
    #[serde(default)] explicit_shorts: Vec<[String; 2]>,
    #[serde(default)] has_explicit_short: Vec<String>,
    #[serde(default)] no_explicit_short: Vec<String>,
    #[serde(default)] authorities: Vec<[String; 2]>,
    #[serde(default)] notes: Vec<(String, u32, String)>,
    #[serde(default)] span_count: Vec<(String, usize)>,
    #[serde(default)] style_none: Vec<String>,
    #[serde(default)] style_count: Vec<(String, usize)>,
    #[serde(default)] no_unknown_contains: Vec<String>,
    #[serde(default)] pin_none: Vec<String>,
    #[serde(default)] pin_count_min: Vec<(String, usize)>,
    #[serde(default)] pin_first_has: Vec<[String; 2]>,
    #[serde(default)] span_sub_count: Vec<(String, usize)>,
    #[serde(default)] keys_eq: Vec<String>,
    #[serde(default)] no_reason: Vec<String>,
    #[serde(default)] has_reason: Vec<[String; 2]>,
    #[serde(default)] full_eq: Vec<[String; 2]>,
    #[serde(default)] style_eq: Vec<[String; 2]>,
    #[serde(default)] parties_eq: Vec<[String; 3]>,
    #[serde(default)] pin_eq: Vec<[String; 2]>,
    #[serde(default)] pin_seq: Vec<(String, Vec<[String; 3]>)>,
    #[serde(default)] fields: Vec<[String; 3]>,
    #[serde(default)] hist: Vec<[String; 3]>,
    #[serde(default)] parens: Vec<[String; 3]>,
    #[serde(default)] paren_len: Vec<(String, usize)>,
    #[serde(default)] not_ants: Vec<[String; 2]>,
    #[serde(default)] note_texts: Vec<String>,
    #[serde(default)] pin_spans: Vec<(String, Vec<String>)>,
    #[serde(default)] no_auth: Vec<String>,
    #[serde(default)] no_form: Vec<String>,
    #[serde(default)] no_style_contains: Vec<String>,
    #[serde(default)] any_ant_some: Vec<String>,
    #[serde(default)] opt_ant_some: Vec<String>,
    #[serde(default)] opt_ant_none: Vec<String>,
    #[serde(default)] field_contains: Vec<[String; 3]>,
    #[serde(default)] ref_fulls: Vec<String>,
    #[serde(default)] form_spans: Vec<(String, Vec<String>)>,
    #[serde(default)] form_ants: Vec<(String, Vec<String>)>,
    #[serde(default)] form_count: Vec<(String, usize)>,
    #[serde(default)] form_auth_count: Vec<(String, String, usize)>,
    #[serde(default)] lossless: bool,
    #[serde(default)] slices_ok: bool,
    #[serde(default)] empty: bool,
    #[serde(default)] non_empty: bool,
}

fn check_field(c: &Citation, k: &str, want: &str, contains: bool) {
    let f = &c.fields;
    let (court, court_text) = (c.court.as_ref().map(|x| x.id.as_str()), c.court.as_ref().map(|x| x.text.as_str()));
    let (sig, fmt, form, auth) = (c.signal.as_ref().map(|x| x.text.as_str()), c.format.map(|x| format!("{x:?}")),
        format!("{:?}", c.form), format!("{:?}", c.authority));
    let (yr_num, note) = (f.year_number.map(|x| x.to_string()), f.note.map(|x| x.to_string()));
    let (pin_k, exp_sp) = (f.pin_cite_kind.map(|x| format!("{x:?}")), c.short_def.as_ref().map(|x| x.text.as_str()));
    let got: Option<&str> = match k {
        "year" => f.year.as_deref(), "vol" => f.volume.as_deref(), "rep" => f.reporter.as_deref(),
        "rep_canon" => f.reporter_canonical.as_deref(), "page" => f.page.as_deref(), "series" => f.series.as_deref(),
        "num" => f.number.as_deref(), "chap" => f.chapter.as_deref(), "sec" => f.section.as_deref(),
        "reg" => f.regulation.as_deref(), "sched" => f.schedule.as_deref(), "court" => court,
        "court_text" => court_text, "court_field_text" => f.court_text.as_deref(), "jur" => c.jurisdiction.as_deref(),
        "lang" => c.language.as_deref(), "url" => f.url.as_deref(), "signal" => sig, "format" => fmt.as_deref(),
        "form" => Some(form.as_str()), "auth" => Some(auth.as_str()), "short" => c.short_name.as_deref(),
        "explicit" => c.explicit_short_name.as_deref(), "explicit_span" => exp_sp, "key" => c.key.as_deref(),
        "bill" => f.bill.as_deref(), "session" => f.session.as_deref(), "edition" => f.edition.as_deref(),
        "place" => f.place.as_deref(), "publisher" => f.publisher.as_deref(), "title" => f.instrument_title.as_deref(),
        "year_num" => yr_num.as_deref(), "note" => note.as_deref(), "pin_kind" => pin_k.as_deref(),
        "pin_text" => pin_of(c), "style" => style_of(c), "full" => Some(c.extent.text.as_str()),
        "span" => Some(c.core().text.as_str()), "relaxed" => Some(if c.relaxed { "true" } else { "false" }),
        other => panic!("unknown fixture field {other:?}"),
    };
    if contains {
        assert!(got.is_some_and(|v| v.contains(want)), "field {k}={got:?} missing {want:?} on {:?}", c.core().text);
    } else {
        assert_eq!(got, (want != "<none>").then_some(want), "field {k} on {:?}", c.core().text);
    }
}

fn find_cite<'a>(out: &'a [Citation], key: &str) -> &'a Citation {
    if key.is_empty() { return &out[0]; }
    if let Ok(i) = key.strip_prefix('#').unwrap_or("x").parse::<usize>() { return &out[i]; }
    out.iter().find(|c| c.core().text == key || c.extent.text == key).unwrap_or_else(|| by_span_sub(out, key))
}

pub fn run_fixtures(json: &str) {
    let cases: Vec<FixtureCase> = serde_json::from_str(json).expect("valid fixture json");
    let mut failures: Vec<String> = Vec::new();
    for (case_idx, c) in cases.into_iter().enumerate() {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_one_fixture(c);
        }));
        if let Err(payload) = res {
            let msg = payload.downcast_ref::<String>().map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("<non-string panic>");
            let short = msg.lines().next().unwrap_or(msg);
            failures.push(format!("[{case_idx}] {short}"));
        }
    }
    if !failures.is_empty() {
        panic!("{} fixture failure(s):\n{}", failures.len(), failures.join("\n"));
    }
}

fn run_one_fixture(c: FixtureCase) {
        let text = c.text.unwrap_or_else(|| c.samples.unwrap_or_default().join("\n\n"));
        let jur = c.jur.as_deref().unwrap_or("");
        let out = if !c.note_texts.is_empty() {
            let refs: Vec<&str> = c.note_texts.iter().map(String::as_str).collect();
            ext_with_notes(&text, opt(jur), &refs)
        } else {
            match c.mode.as_deref().unwrap_or("ext") {
                "ext" => ext(&text),
                "res" if c.jurs.is_empty() => ext_res(&text),
                "res" => extract_opts(&text, Options { resolve: true, jurisdiction_priority: c.jurs, ..Default::default() }),
                "mod" => ext_mod(&text),
                "mod_res" if c.jurs.is_empty() => ext_mod_res(&text),
                "mod_res" => extract_opts(&text, Options {
                    resolve: true, detection_tier: Tier::Moderate, jurisdiction_priority: c.jurs, ..Default::default()
                }),
                "mod_relaxed" => extract_opts(&text, Options { detection_tier: Tier::Moderate, relaxed: true, ..Default::default() }),
                "empty_units" => extract_opts(&text, Options { units: Some(vec![]), ..Default::default() }),
                "jur" => ext_jur(jur, &text), "scoped" => scoped_simple(jur, &text),
                "jur_safe" => ext_api(jur, &text, Tier::Safe, false).citations,
                "jur_scoped" => ext_api(jur, &text, Tier::Safe, true).citations,
                "jur_mod" => ext_api(jur, &text, Tier::Moderate, false).citations,
                "only_jur" => extract_opts(&text, Options { jurisdictions: Some(vec![jur.into()]), ..Default::default() }),
                "prio" => extract_opts(&text, Options { jurisdiction_priority: c.jurs, ..Default::default() }),
                "relaxed" => extract_opts(&text, Options { relaxed: true, ..Default::default() }),
                other => panic!("unknown fixture mode {other:?}"),
            }
        };
        if c.empty { assert!(out.is_empty(), "expected empty for {text:?}: {out:#?}"); }
        if c.non_empty { assert!(!out.is_empty(), "expected non-empty for {text:?}"); }
        if let Some(n) = c.len { assert_eq!(out.len(), n, "len for {text:?}: {out:#?}"); }
        if let Some(n) = c.auths_len { assert_eq!(common_law_cite::resolve::authorities(&out).len(), n, "{text:?}"); }
        if let Some(exp) = &c.auths_eq { assert_eq!(common_law_cite::resolve::authorities(&out), *exp, "{text:?}"); }
        if !c.keys_eq.is_empty() {
            let got: Vec<&str> = out.iter().map(|x| x.key.as_deref().unwrap_or("")).collect();
            assert_eq!(got, c.keys_eq.iter().map(String::as_str).collect::<Vec<_>>(), "keys_eq for {text:?}");
        }
        for r in &c.no_reason { assert!(out.iter().all(|x| !x.reasons.iter().any(|y| y == r)), "unexpected {r:?}"); }
        for [s, r] in &c.has_reason {
            let hit = if s.is_empty() { out.iter().any(|x| x.reasons.iter().any(|y| y == r)) }
                else { find_cite(&out, s).reasons.iter().any(|y| y == r) };
            assert!(hit, "missing reason {r:?} on {s:?}");
        }
        for [s, f] in &c.full_eq { assert_eq!(find_cite(&out, s).extent.text, *f, "full_eq {s:?}"); }
        for [s, st] in &c.style_eq { assert_eq!(style_of(find_cite(&out, s)), opt(st), "style_eq {s:?}"); }
        for [s, pl, df] in &c.parties_eq {
            let p = find_cite(&out, s).parties.as_ref().expect("parties");
            assert_eq!((p.plaintiff.as_deref(), p.defendant.as_deref()), (opt(pl), opt(df)), "parties {s:?}");
        }
        for [s, p] in &c.pin_eq { assert_eq!(pin_of(find_cite(&out, s)), opt(p), "pin_eq {s:?}"); }
        for (s, exp) in &c.pin_seq {
            let got: Vec<_> = find_cite(&out, s).pinpoints.iter()
                .map(|p| (format!("{:?}", p.kind), p.first.clone(), p.last.clone())).collect();
            let want: Vec<_> = exp.iter().map(|[k, f, l]| (k.clone(), f.clone(), (!l.is_empty()).then(|| l.clone()))).collect();
            assert_eq!(got, want, "pin_seq {s:?} in {text:?}");
        }
        for (s, exp) in &c.pin_spans {
            let got: Vec<&str> = find_cite(&out, s).pinpoints.iter().map(|p| p.span.text.as_str()).collect();
            assert_eq!(got, exp.iter().map(String::as_str).collect::<Vec<_>>(), "pin_spans {s:?}");
        }
        for [s, k, v] in &c.fields { check_field(find_cite(&out, s), k, v, false); }
        for [s, k, v] in &c.field_contains { check_field(find_cite(&out, s), k, v, true); }
        for [s, rel, tgt] in &c.hist {
            let h = find_cite(&out, s).history.first().expect("history");
            assert_eq!((h.relation.as_str(), h.target), (rel.as_str(), opt(tgt).map(|t| find_cite(&out, t).index)), "{s:?}");
        }
        for [s, kind, content] in &c.parens {
            let hit = find_cite(&out, s).parentheticals.iter()
                .any(|p| format!("{:?}", p.kind) == *kind && (content.is_empty() || p.content == *content));
            assert!(hit, "missing paren ({kind}, {content:?}) on {s:?}");
        }
        for (s, n) in &c.paren_len { assert_eq!(find_cite(&out, s).parentheticals.len(), *n, "paren_len {s:?}"); }
        for [a, b] in &c.clustered { assert_clustered(&out, &find_cite(&out, a).core().text, &find_cite(&out, b).core().text); }
        for [a, b] in &c.parallel {
            let (ca, cb) = (find_cite(&out, a), find_cite(&out, b));
            assert!(ca.parallel_group.is_some() && ca.parallel_group == cb.parallel_group, "{a} / {b}");
        }
        for [a, b] in &c.not_clustered {
            let (ia, ib) = (find_cite(&out, a).index, find_cite(&out, b).index);
            assert!(!common_law_cite::resolve::authorities(&out).iter().any(|cl| cl.contains(&ia) && cl.contains(&ib)), "{a}/{b}");
        }
        for [s, st, p] in &c.has { has_match(&out, |x| x.core().text == *s || x.extent.text == *s, st, p, s); }
        for [s, st, p] in &c.has_sub {
            has_match(&out, |x| s.is_empty() || x.core().text.contains(s.as_str()) || x.extent.text.contains(s.as_str()), st, p, s);
        }
        for needle in &c.needles {
            assert!(out.iter().any(|x| x.core().text.contains(needle.as_str()) || x.extent.text.contains(needle.as_str())),
                "missing `{needle}` in {out:#?}");
        }
        for sp in &c.spans { assert!(out.iter().any(|x| x.core().text == *sp || x.extent.text == *sp), "missing `{sp}` in {out:#?}"); }
        if !c.pins.is_empty() {
            let got: Vec<&str> = out.iter().filter_map(|x| x.pin.as_ref().map(|p| p.text.as_str())).collect();
            for p in &c.pins { assert!(got.contains(&p.as_str()), "missing pin `{p}` in {got:?}"); }
        }
        for [t, p] in &c.targets {
            has_match(&out, |x| x.core().text == *t || style_of(x) == Some(t.as_str()), "", p, t);
        }
        for [n, t] in c.ants.iter().chain(&c.ants_exact) {
            assert_eq!(find_cite(&out, n).antecedent, opt(t).map(|k| find_cite(&out, k).index), "{n}->{t} in {text:?}");
        }
        for [n, t] in &c.not_ants {
            assert_ne!(find_cite(&out, n).antecedent, Some(find_cite(&out, t).index), "{n}!->{t}");
        }
        for s in &c.any_ant_some { assert!(find_cite(&out, s).antecedent.is_some(), "ant expected on {s:?}"); }
        for s in &c.opt_ant_some {
            if let Some(x) = out.iter().find(|x| x.core().text.contains(s.as_str())) {
                assert!(x.antecedent.is_some(), "ant expected on {s:?}");
            }
        }
        for s in &c.opt_ant_none {
            if let Some(x) = out.iter().find(|x| x.core().text == *s) {
                assert_eq!(x.antecedent, None, "ant unexpected on {s:?}");
            }
        }
        for a in &c.no_auth { assert!(out.iter().all(|x| format!("{:?}", x.authority) != *a), "unexpected auth {a}"); }
        for f in &c.no_form { assert!(out.iter().all(|x| format!("{:?}", x.form) != *f), "unexpected form {f}"); }
        for bad in &c.no_style_contains {
            assert!(!out.iter().any(|x| style_of(x).is_some_and(|s| s.contains(bad.as_str()))), "style {bad:?}");
        }
        if !c.ref_fulls.is_empty() {
            let got: Vec<&str> = out.iter().filter(|x| x.form == Form::Reference).map(|x| x.extent.text.as_str()).collect();
            assert_eq!(got, c.ref_fulls.iter().map(String::as_str).collect::<Vec<_>>(), "ref_fulls");
        }
        for (fm, exp) in &c.form_spans {
            let got: Vec<&str> = out.iter().filter(|x| format!("{:?}", x.form) == *fm).map(|x| x.core().text.as_str()).collect();
            assert_eq!(got, exp.iter().map(String::as_str).collect::<Vec<_>>(), "form_spans {fm}");
        }
        for (fm, exp) in &c.form_ants {
            let got: Vec<_> = out.iter().filter(|x| format!("{:?}", x.form) == *fm)
                .map(|x| x.antecedent.and_then(|i| out.iter().find(|p| p.index == i))).collect();
            assert_eq!(got.len(), exp.len(), "form_ants len {fm}");
            for (p, want) in got.iter().zip(exp) {
                assert_eq!(p.map(|x| x.index), opt(want).map(|w| find_cite(&out, w).index), "form_ants {fm}->{want}");
            }
        }
        for (fm, n) in &c.form_count {
            assert_eq!(out.iter().filter(|x| format!("{:?}", x.form) == *fm).count(), *n, "form_count {fm}");
        }
        for (fm, au, n) in &c.form_auth_count {
            let cnt = out.iter().filter(|x| format!("{:?}", x.form) == *fm && format!("{:?}", x.authority) == *au).count();
            assert_eq!(cnt, *n, "form_auth_count {fm}/{au}");
        }
        for bad in &c.no_span_contains {
            assert!(!out.iter().any(|x| x.core().text.contains(bad.as_str())), "unexpected {bad:?}");
        }
        for bad in &c.no_span_eq { assert!(!out.iter().any(|x| x.core().text == bad.as_str()), "unexpected span {bad:?}"); }
        for [s, e] in &c.explicit_shorts { assert_eq!(by_span_sub(&out, s).explicit_short_name.as_deref(), opt(e), "{s}"); }
        for s in &c.has_explicit_short {
            assert!(out.iter().any(|x| x.explicit_short_name.as_deref() == Some(s.as_str())), "missing short {s:?}");
        }
        for s in &c.no_explicit_short {
            assert!(!out.iter().any(|x| x.explicit_short_name.as_deref() == Some(s.as_str())), "unexpected short {s:?}");
        }
        for [s, a] in &c.authorities { assert_eq!(format!("{:?}", by_span_sub(&out, s).authority), *a, "{s}"); }
        for (s, n, p) in &c.notes {
            let x = by_span(&out, s);
            assert_eq!((x.fields.note, pin_of(x)), (Some(*n), opt(p)), "{s}");
        }
        for (s, n) in &c.span_count { assert_eq!(out.iter().filter(|x| x.core().text == s.as_str()).count(), *n, "{s}"); }
        for s in &c.style_none { assert_eq!(find_cite(&out, s).name, None, "{s}"); }
        for (s, n) in &c.style_count { assert_eq!(out.iter().filter(|x| style_of(x) == Some(s.as_str())).count(), *n, "{s}"); }
        for bad in &c.no_unknown_contains {
            assert!(!out.iter().any(|x| x.form == Form::Unknown && x.core().text.contains(bad.as_str())), "{bad:?}");
        }
        for s in &c.pin_none { assert_eq!(by_span(&out, s).pin, None, "{s}"); }
        for (s, n) in &c.pin_count_min {
            assert!(out.iter().any(|x| (x.core().text == *s || style_of(x) == Some(s)) && x.pinpoints.len() >= *n), "{s}");
        }
        for [s, p] in &c.pin_first_has { assert!(by_span(&out, s).pinpoints.iter().any(|x| x.first == *p), "{s}: {p:?}"); }
        for (s, n) in &c.span_sub_count { assert_eq!(out.iter().filter(|x| x.core().text.contains(s.as_str())).count(), *n, "{s}"); }
        if let Some(t) = c.ibid_ant.as_deref() {
            assert_eq!(first_ant(&out, Form::Ibid), opt(t).map(|k| by_span_sub(&out, k).index), "ibid -> {t:?}");
        }
        if let Some(t) = c.supra_ant.as_deref() {
            assert_eq!(first_ant(&out, Form::Supra), opt(t).map(|k| by_span_sub(&out, k).index), "supra -> {t:?}");
        }
        if c.lossless { assert_lossless(&text, &out); }
        if c.slices_ok {
            for x in &out { assert_eq!(x.core().text, &text[x.core().start..x.core().end], "slice mismatch"); }
        }
}
