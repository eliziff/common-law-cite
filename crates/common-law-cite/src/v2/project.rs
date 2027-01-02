//! Thin boundary projection from compact v2 `ParsedCite` IR to public `common_law_cite_model::Citation`.

use crate::model::{Authority, Citation, Fields, Form, Format, InlineReference, Parenthetical, Pinpoint, Span};
use crate::v2::ir::{ByteSpan, CaseCite, CiteKind, LegCite, ParsedCite, RefCite, SecCite};
use crate::v2::parse::ParseOutput;

const DOCKET_PREFIXES: &[&str] = &["Court File No.", "Court File No", "File No.", "File No", "Docket No.", "Docket No"];
pub(crate) const GENERIC_NON_GAZETTE: &[&str] = &["General Comment", "General Assembly", "Resolution", "Circular", "Practice Direction", "Notification", "Proclamation"];

#[inline]
pub(crate) fn reporter_division_court_text(text: &str, div: Option<ByteSpan>) -> Option<&str> {
    div.map(|b| trim_court_text(text, b)).filter(|dt| !dt.is_empty() && !crate::text::starts_ascii_ci(dt, crate::v2::parse::cur::PART_SUPP_KW))
}

#[inline]
pub(crate) fn norm_chap_series(s: &str) -> &str { if crate::text::fold_eq(s, "RCS") { "RSC" } else { s } }

/// Normalize `Order in Council` / `O.C.` to `"OIC"` and split trailing `(NT)`/`(NU)` territory qualifiers on `SOR`/`SI`.
#[inline]
pub(crate) fn norm_subsidiary<'a>(series: &'a str, num: &'a str) -> (&'a str, &'a str, Option<&'static str>) {
    if crate::text::matches_ascii_ci(series.trim_end_matches('.'), &["order in council", "o.c", "oc"]) { return ("OIC", num, None); }
    if crate::text::matches_ascii_ci(series, &["sor", "dors", "si", "tr"]) {
        let tr = num.trim_end();
        for (suf, terr) in [(" (NT)", "NT"), (" (NU)", "NU"), (" (Nu)", "NU"), (" NT", "NT"), (" NU", "NU")] {
            if let Some(base) = tr.strip_suffix(suf) { return (series, base.trim_end(), Some(terr)); }
        }
    }
    (series, num, None)
}

#[inline]
pub(crate) fn sub_has_chapter_label(text: &str, span: ByteSpan, series: ByteSpan, number: ByteSpan) -> bool {
    let between = span.slice(text).get(series.end.saturating_sub(span.start) as usize..number.start.saturating_sub(span.start) as usize).unwrap_or("");
    crate::text::contains_any_ascii_ci(between, &[b"c.", b" c ", b"ch.", b" ch "])
}

#[inline]
pub(crate) fn strip_docket_prefix(raw: &str) -> &str {
    let raw = raw.trim();
    DOCKET_PREFIXES.iter().find_map(|p| crate::text::strip_prefix_ascii_ci(raw, p)).map_or(raw, |t| t.trim_start_matches([':', ' ', '\t']).trim())
}

#[inline]
fn to_span(text: &str, bs: ByteSpan) -> Span {
    Span { start: bs.start as usize, end: bs.end as usize, text: bs.slice(text).to_owned() }
}

#[inline]
fn span_str(text: &str, bs: ByteSpan) -> String { bs.slice(text).to_owned() }

#[inline]
fn opt_str(text: &str, bs: Option<ByteSpan>) -> Option<String> { bs.map(|s| s.slice(text).to_owned()) }

#[inline]
fn trim_court_text(text: &str, bs: ByteSpan) -> &str { bs.slice(text).trim_matches(['(', ')', ' ']) }

#[inline]
fn set_court_text(text: &str, fields: &mut Fields, bs: Option<ByteSpan>) {
    if let Some(b) = bs { fields.court_text = Some(trim_court_text(text, b).to_owned()); }
}

/// Project one compact `ParsedCite` to a public `Citation` DTO on demand.
pub fn project_one_citation(text: &str, parsed: &ParseOutput, index: usize, c: &ParsedCite) -> Citation {
    let mut fields = Fields { year_number: c.year_num, ..Fields::default() };
    let mut reasons = vec![c.diagnostic_reason.to_owned()];

    let (form, format) = match c.kind {
        CiteKind::Case(cc) => project_case(text, cc, &mut fields),
        CiteKind::Leg(lc) => project_leg(text, parsed, c, lc, &mut fields),
        CiteKind::Sec(sc) => project_sec(text, c, sc, &mut fields, &mut reasons),
        CiteKind::Ref(rc) => project_ref(text, c, rc, &mut fields),
    };
    if fields.year.is_none() { fields.year = c.year_num.map(|yr| yr.to_string()); }
    let ps = c.pins_start as usize;
    let pinpoints: Vec<Pinpoint> = parsed.pins[ps..ps + c.pins_len as usize].iter().map(|p| {
        let first = span_str(text, p.first);
        let last = p.last.map(|l| {
            let mut out = String::new();
            crate::v2::link::norm::expand_range_end_into(&first, l.slice(text), &mut out);
            out
        });
        Pinpoint { kind: p.kind, span: to_span(text, p.span), first, last }
    }).collect();
    let is_bare_pin = matches!(c.kind, CiteKind::Ref(RefCite::BareProvision | RefCite::BareLocator))
        || (matches!(c.kind, CiteKind::Ref(RefCite::Ibid))
            && pinpoints.first().is_some_and(|p| (c.span.start as usize) <= p.span.start && p.span.end <= (c.span.end as usize)));
    let pin_bs = c.pin_cite_span.or_else(|| {
        if is_bare_pin {
            Some(c.span)
        } else {
            Some(ByteSpan::new(pinpoints.first()?.span.start, pinpoints.last()?.span.end))
        }
    });
    let pin = pin_bs.map(|sp| to_span(text, sp));
    if pin.is_some() && !pinpoints.is_empty() {
        fields.pin_cite_kind = pinpoints.first().map(|p| p.kind);
        reasons.push("pinpoint_grammar".to_owned());
    }
    let prs = c.parens_start as usize;
    let parentheticals: Vec<Parenthetical> = parsed.parens[prs..prs + c.parens_len as usize].iter()
        .map(|p| Parenthetical { kind: p.kind, span: to_span(text, p.span), content: span_str(text, p.content) }).collect();
    if fields.month.is_none() || fields.day.is_none() || fields.year.is_none() || (c.kind.authority().is_legislation() && fields.publisher.is_none()) {
        fill_paren_date(&mut fields, &parentheticals, c.kind.authority().is_legislation());
    }
    let explicit_short_name = opt_str(text, c.explicit_short);
    let short_def_bs = c.explicit_short.map(|es| {
        reasons.push("short_form_suffix".to_owned());
        enclosing_short_def_span(text, c.full_span, es)
    });
    let short_def = short_def_bs.map(|sp| to_span(text, sp));
    if fields.url.is_none() { fields.url = opt_str(text, c.url_span); }
    if fields.instrument_title.is_none() {
        let sp = c.span.slice(text);
        fields.instrument_title = match c.diagnostic_reason {
            "hk_instrument_grammar" => Some(if crate::text::starts_ascii_ci(sp, &["basic", "bl"]) { "Basic Law" } else { "Hong Kong Bill of Rights" }.to_owned()),
            "nz_rule_grammar" => Some(if crate::text::starts_ascii_ci(sp, &["high", "hcr"]) { "High Court Rules" } else { "District Court Rules" }.to_owned()),
            _ => None,
        };
    }
    let is_name_only = !is_bare_pin && (form == Form::Reference
        || (c.kind.authority().is_legislation() && form == Form::Full && format.is_none()));
    let name_bs = if is_bare_pin { None } else { c.style.or_else(|| is_name_only.then_some(c.span)) };
    let has_separate_cite = !is_bare_pin
        && !(form == Form::Unknown && fields.section.is_some())
        && (!is_name_only || name_bs.is_some_and(|nb| nb != c.span && nb.end <= c.span.start));
    let cite_bs = has_separate_cite.then_some(c.span);
    let mut extent_bs = c.full_span;
    for sp in [name_bs, cite_bs, pin_bs, short_def_bs].into_iter().flatten() { extent_bs = extent_bs.union(sp); }
    for pp in &pinpoints { extent_bs = extent_bs.union(ByteSpan::new(pp.span.start, pp.span.end)); }
    Citation {
        index, form, authority: c.kind.authority(), format,
        extent: to_span(text, extent_bs),
        signal: c.signal.map(|sp| Span { start: sp.start as usize, end: sp.end as usize, text: canonical_signal_text(sp.slice(text)) }),
        name: name_bs.map(|sp| to_span(text, sp)),
        cite: cite_bs.map(|sp| to_span(text, sp)),
        pin,
        short_def,
        fields, pinpoints, parentheticals,
        explicit_short_name, reasons, ..Citation::default()
    }
}

fn project_case(text: &str, cc: CaseCite, fields: &mut Fields) -> (Form, Option<Format>) {
    let format = match cc {
        CaseCite::Neutral { year, court, division, number, .. } => {
            (fields.year, fields.series, fields.number) = (Some(span_str(text, year)), Some(span_str(text, court)), Some(span_str(text, number)));
            set_court_text(text, fields, division);
            Format::Neutral
        }
        CaseCite::Reporter { year, volume, reporter, division, page, .. } => {
            (fields.year, fields.volume, fields.reporter) = (opt_str(text, year), opt_str(text, volume), Some(span_str(text, reporter)));
            if let Some(d) = reporter_division_court_text(text, division) { fields.court_text = Some(d.to_owned()); }
            let pg_raw = page.slice(text);
            if !pg_raw.bytes().all(|b| matches!(b, b'_' | b'-')) { fields.page = Some(pg_raw.to_owned()); }
            Format::Reporter
        }
        CaseCite::CanLii { year, number } => {
            (fields.year, fields.reporter, fields.number) = (Some(span_str(text, year)), Some("CanLII".to_owned()), Some(span_str(text, number)));
            Format::CanLii
        }
        CaseCite::Database { service, year, court, number, .. } => {
            fields.year = opt_str(text, year); set_court_text(text, fields, court);
            let (svc_raw, num_raw) = (service.slice(text), number.slice(text));
            let svc_clean = svc_raw.trim_end_matches('.');
            if svc_clean.eq_ignore_ascii_case("eKLR") { fields.reporter = Some("eKLR".to_owned()); }
            else if matches!(svc_clean, "ECLI" | "EU" | "CE") && num_raw.contains(':') {
                (fields.reporter, fields.number) = (Some("ECLI".to_owned()), Some(crate::text::strip_prefix_ascii_ci(num_raw, "ecli:").unwrap_or(num_raw).to_owned()));
            } else {
                let ph_tag = if crate::text::matches_ascii_ci(svc_clean, &["G.R", "GR"]) { Some("G.R.") }
                    else if crate::text::matches_ascii_ci(svc_clean, &["A.M", "AM"]) { Some("A.M.") } else { None };
                fields.reporter = Some(ph_tag.unwrap_or(svc_raw).to_owned());
                if let Some(tag) = ph_tag { fields.docket = Some(format!("{tag} No. {num_raw}")); }
                fields.number = Some(num_raw.to_owned());
            }
            Format::Database
        }
        CaseCite::Docket { docket, year, month, day, court } => {
            (fields.docket, fields.year, fields.month, fields.day) = (Some(strip_docket_prefix(docket.slice(text)).to_owned()), opt_str(text, year), opt_str(text, month), opt_str(text, day));
            set_court_text(text, fields, court);
            Format::Docket
        }
        CaseCite::Unreported { court, year, month, day } => {
            (fields.year, fields.month, fields.day) = (opt_str(text, year), opt_str(text, month), opt_str(text, day));
            set_court_text(text, fields, court);
            Format::Docket
        }
    };
    (Form::Full, Some(format))
}

fn project_leg(text: &str, parsed: &ParseOutput, c: &ParsedCite, lc: LegCite, fields: &mut Fields) -> (Form, Option<Format>) {
    let fmt = match lc {
        LegCite::Titled { year, .. } => { fields.year = opt_str(text, year); None }
        LegCite::Constitution { year } => {
            fields.year = opt_str(text, year);
            let (sp, ps) = (c.full_span.slice(text), c.pins_start as usize);
            let is_ca_1982 = crate::text::contains_any_ascii_ci(sp, &[b"constitution act, 1982", b"constitution act 1982", b"charter"])
                || (crate::text::contains_ascii_ci(sp, b"canada act 1982") && crate::text::contains_any_ascii_ci(sp, &[b"schedule b", b"part i", b"part 1"]));
            let pin_in_charter = is_ca_1982 && parsed.pins[ps..ps + c.pins_len as usize].iter()
                .any(|p| matches!(p.kind, crate::model::PinpointKind::Section | crate::model::PinpointKind::Subsection)
                    && crate::v2::link::norm::NormalizedPin::leading_u32(p.first.slice(text)).is_some_and(|n| (1..=34).contains(&n)));
            if crate::text::contains_any_ascii_ci(sp, &[b"part i of the constitution act", b"part 1 of the constitution act"])
                || c.explicit_short.is_some_and(|es| es.slice(text).eq_ignore_ascii_case("charter")) || pin_in_charter
            { fields.instrument_title = Some("Canadian Charter of Rights and Freedoms".to_owned()); }
            if crate::text::contains_ascii_ci(sp, b"canada act 1982") && crate::text::contains_any_ascii_ci(sp, &[b"c 11", b"c. 11"]) {
                fields.chapter = Some("11".to_owned()); Some(Format::StatuteVolume)
            } else { None }
        }
        LegCite::Numbered { number, year, authority } => {
            (fields.number, fields.year) = (Some(span_str(text, number)), opt_str(text, year));
            if authority == Authority::Regulation { Some(Format::RegulationSeries) }
            else if authority.is_legislation() { Some(Format::StatuteVolume) }
            else { None }
        }
        LegCite::ChapterSeries { series, year, chapter, schedule, authority } => {
            let ser_s = norm_chap_series(series.slice(text));
            if crate::text::matches_ascii_ci(ser_s, &["Stat", "Stat.", "Fed. Reg.", "Fed Reg", "FR"]) {
                (fields.series, fields.volume, fields.page) = (Some(ser_s.to_owned()), opt_str(text, year), opt_str(text, chapter));
                (!(crate::text::matches_ascii_ci(ser_s, &["Fed. Reg.", "Fed Reg", "FR"]) || authority == Authority::Regulation)).then_some(Format::StatuteVolume)
            } else if crate::v2::identity::is_jur_paren_text(ser_s) {
                (fields.year, fields.chapter) = (opt_str(text, year), opt_str(text, chapter)); None
            } else if authority == Authority::Regulation {
                (fields.series, fields.year, fields.chapter, fields.regulation) = (Some(ser_s.to_owned()), opt_str(text, year), opt_str(text, chapter), opt_str(text, schedule));
                Some(Format::RegulationSeries)
            } else {
                (fields.series, fields.year, fields.chapter, fields.schedule) = (Some(ser_s.to_owned()), opt_str(text, year), opt_str(text, chapter), opt_str(text, schedule));
                Some(Format::StatuteVolume)
            }
        }
        LegCite::Code { volume, series, section, .. } => {
            let ser_raw = series.slice(text);
            let (base, ch) = split_code_chapter(ser_raw).map_or((ser_raw, None), |(b, ch)| (b, Some(ch.to_owned())));
            (fields.series, fields.chapter, fields.volume, fields.section) = (Some(base.to_owned()), ch, opt_str(text, volume), Some(span_str(text, section)));
            Some(Format::Code)
        }
        LegCite::Cap { chapter, year, .. } => {
            let ser = if crate::text::starts_ascii_ci(c.span.slice(text), &["cap "]) { "Cap" } else { "Cap." };
            (fields.series, fields.chapter, fields.year) = (Some(ser.to_owned()), Some(span_str(text, chapter)), opt_str(text, year));
            Some(Format::StatuteVolume)
        }
        LegCite::Subsidiary { series, number, year, authority } => {
            let (ser_s, num_raw, terr) = norm_subsidiary(series.slice(text), number.slice(text));
            let is_non_gazette = crate::text::matches_ascii_ci(ser_s, GENERIC_NON_GAZETTE);
            let is_un = crate::text::matches_ascii_ci(ser_s, &["General Comment", "General Assembly", "General Assembly Resolution", "Resolution", "UN", "UN Doc"]);
            let (ser_out, num_out) = match terr {
                Some(t) => (format!("{ser_s} ({t})"), format!("{num_raw} {t}")),
                None => (ser_s.to_owned(), num_raw.to_owned()),
            };
            if authority == Authority::Regulation && !is_non_gazette && !is_un {
                if terr.is_none() && sub_has_chapter_label(text, c.span, series, number) { fields.chapter = Some(num_out); }
                else { fields.regulation = Some(num_out); }
            } else { fields.number = Some(num_out); }
            (fields.series, fields.year) = (Some(ser_out), opt_str(text, year));
            (authority == Authority::Regulation && !is_non_gazette).then_some(Format::RegulationSeries)
        }
        LegCite::Regnal { regnal, chapter } => { (fields.regnal, fields.chapter) = (Some(span_str(text, regnal)), opt_str(text, chapter)); Some(Format::StatuteVolume) }
        LegCite::Eu { series, number, .. } => { (fields.series, fields.number) = (Some(span_str(text, series)), Some(span_str(text, number))); None }
        LegCite::Treaty { series, volume, number, year } => {
            (fields.series, fields.volume, fields.year) = (opt_str(text, series), opt_str(text, volume), opt_str(text, year));
            if volume.is_some() { fields.page = opt_str(text, number); } else { fields.number = opt_str(text, number); }
            (volume.is_some() || number.is_some()).then_some(Format::Publication)
        }
        LegCite::Bill { bill, session, year } => { (fields.bill, fields.session, fields.year) = (Some(span_str(text, bill)), opt_str(text, session), opt_str(text, year)); None }
    };
    (Form::Full, fmt)
}

fn project_sec(text: &str, c: &ParsedCite, sc: SecCite, fields: &mut Fields, reasons: &mut Vec<String>) -> (Form, Option<Format>) {
    let format = match sc {
        SecCite::Journal { volume, year, journal, issue, page, .. } => {
            (fields.volume, fields.year, fields.reporter, fields.number, fields.page) = (opt_str(text, volume), opt_str(text, year), Some(span_str(text, journal)), opt_str(text, issue), opt_str(text, page));
            Format::Publication
        }
        SecCite::Book { edition, place, publisher, year, page, .. } => {
            (fields.edition, fields.place, fields.publisher, fields.year, fields.page) = (opt_str(text, edition), opt_str(text, place), opt_str(text, publisher), opt_str(text, year), opt_str(text, page));
            Format::Publication
        }
        SecCite::Report { body, number, year, .. } => {
            (fields.body, fields.number, fields.year) = (opt_str(text, body), opt_str(text, number), opt_str(text, year));
            Format::Publication
        }
        SecCite::Url { url, bare } => {
            let raw = url.slice(text);
            fields.url = Some(if raw.contains(['\u{200b}', '\u{00ad}', '\u{feff}']) { raw.replace(['\u{200b}', '\u{00ad}', '\u{feff}'], "") } else { raw.to_owned() });
            if bare && c.style.is_none() { reasons.push("online_bare".to_owned()); }
            Format::Url
        }
    };
    (Form::Full, Some(format))
}

fn project_ref(text: &str, c: &ParsedCite, rc: RefCite, fields: &mut Fields) -> (Form, Option<Format>) {
    match rc {
        RefCite::Ibid => { fields.inline_reference = Some(InlineReference { span: to_span(text, c.span), note: None }); (Form::Ibid, None) }
        RefCite::Supra { note, .. } => {
            fields.note = note;
            fields.inline_reference = Some(InlineReference { span: to_span(text, c.span), note: note.map(|n| n as usize) });
            (Form::Supra, None)
        }
        RefCite::ShortReporter { volume, reporter, page } => {
            (fields.volume, fields.reporter, fields.page) = (opt_str(text, volume), Some(span_str(text, reporter)), Some(span_str(text, page)));
            (Form::Short, Some(Format::Reporter))
        }
        RefCite::BareProvision if c.diagnostic_reason == "section_symbol" => {
            let raw = c.span.slice(text).trim_start_matches('§').trim();
            if !raw.is_empty() { fields.section = Some(raw.to_owned()); }
            (Form::Unknown, None)
        }
        _ => (Form::Reference, None),
    }
}

/// Project v2's compact IR to public `Citation` DTOs (single allocation pass at the boundary).
pub fn project_citations(text: &str, parsed: &ParseOutput) -> Vec<Citation> {
    parsed.cites.iter().enumerate().map(|(i, c)| project_one_citation(text, parsed, i, c)).collect()
}

/// Normalize a surface introductory signal to canonical lowercase text (`"See, e.g.,"` -> `"see eg"`).
pub(crate) fn canonical_signal_text(raw: &str) -> String {
    let (mut out, mut prev_space, bytes, mut i) = (String::with_capacity(raw.len()), true, raw.as_bytes(), 0);
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphabetic() {
            // Keep `e.g.` compact as `eg` (matching `SignalKind::parse_surface` & canonical contract).
            if b.eq_ignore_ascii_case(&b'e') && bytes.get(i + 1) == Some(&b'.') && bytes.get(i + 2).is_some_and(|x| x.eq_ignore_ascii_case(&b'g')) {
                if !out.is_empty() && !prev_space { out.push(' '); }
                out.push_str("eg"); prev_space = false; i += 3 + usize::from(bytes.get(i + 3) == Some(&b'.'));
                continue;
            }
            out.push(b.to_ascii_lowercase() as char); prev_space = false; i += 1;
        } else if b >= 0x80 {
            let ch = raw[i..].chars().next().unwrap();
            for lc in ch.to_lowercase() { out.push(lc); }
            prev_space = false; i += ch.len_utf8();
        } else {
            if !prev_space && !out.is_empty() { out.push(' '); prev_space = true; }
            i += 1;
        }
    }
    while out.ends_with(' ') { out.pop(); }
    out
}

/// Expand `es` to its enclosing `(...)` or `[...]` short-form definition span inside `full_span`.
fn enclosing_short_def_span(text: &str, full_span: ByteSpan, es: ByteSpan) -> ByteSpan {
    let bytes = text.as_bytes();
    let (lo, hi) = ((full_span.start as usize).min(es.start as usize).saturating_sub(2), (full_span.end as usize).max(es.end as usize).saturating_add(2).min(bytes.len()));
    for open in (lo..es.start as usize).rev() {
        if matches!(bytes[open], b'(' | b'[') {
            let close_b = if bytes[open] == b'(' { b')' } else { b']' };
            if let Some(rel) = bytes[es.end as usize..hi].iter().position(|&b| b == close_b) {
                return ByteSpan::new(open, es.end as usize + rel + 1);
            }
            break;
        }
    }
    es
}

/// Extract `(publisher, year, month, day)` from dated `Court`/`Date` parentheticals (`(2d Cir. May 14, 2020)`, `(West Supp. 2019)`).
fn fill_paren_date(fields: &mut Fields, parens: &[Parenthetical], is_leg: bool) {
    fn parse_day(raw: &str) -> Option<&str> {
        let d = raw.trim_end_matches([',', '.']);
        let d = if d.is_ascii() && d.len() >= 3 && crate::text::matches_ascii_ci(&d[d.len() - 2..], &["st", "nd", "rd", "th", "er"]) { &d[..d.len() - 2] } else { d };
        ((1..=2).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit()) && d.parse::<u8>().is_ok_and(|n| (1..=31).contains(&n))).then_some(d)
    }
    fn parse_yr(tok: &str) -> Option<&str> {
        let t = tok.trim_matches(|c: char| !c.is_ascii_digit() && c != '-');
        let head = t.split('-').next().unwrap_or(t);
        (head.len() == 4 && crate::text::is_year_bytes(head.as_bytes())).then_some(head)
    }
    for p in parens {
        if !matches!(p.kind, crate::model::ParentheticalKind::Court | crate::model::ParentheticalKind::Date) || !p.content.bytes().any(|b| b.is_ascii_digit()) { continue; }
        let (mut toks, mut ntoks) = ([""; 16], 0usize);
        for tok in p.content.split_whitespace() { if ntoks < toks.len() { toks[ntoks] = tok; ntoks += 1; } else { break; } }
        let toks = &toks[..ntoks];
        if is_leg && fields.publisher.is_none() && p.kind == crate::model::ParentheticalKind::Date {
            if let Some(&t0) = toks.first() {
                let b0 = t0.trim_end_matches('.');
                let is_pub = b0.len() >= 2 && b0.as_bytes()[0].is_ascii_uppercase() && b0.as_bytes()[1].is_ascii_lowercase()
                    && b0.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-') && !crate::v2::vocab::is_month(b0);
                if is_pub {
                    let (has_supp, rest_i) = if toks.get(1).is_some_and(|t| matches!(*t, "Supp." | "Supp")) { (true, 2) } else { (false, 1) };
                    let rest = &toks[rest_i..];
                    let rest_ok = !rest.is_empty() && rest.iter().all(|&t| crate::v2::vocab::is_month(t.trim_matches([',', '.'])) || parse_day(t).is_some() || parse_yr(t).is_some());
                    if rest_ok {
                        fields.publisher = Some(if has_supp { format!("{t0} {}", toks[1]) } else { t0.to_owned() });
                        if fields.year.is_none() { fields.year = rest.iter().rev().find_map(|&t| parse_yr(t)).map(str::to_owned); }
                    }
                }
            }
        }
        for (i, tok) in toks.iter().enumerate() {
            let mon = tok.trim_matches([',', '.', '(', ')']);
            if !crate::v2::vocab::is_month(mon) { continue; }
            let day = toks.get(i + 1).and_then(|t| parse_day(t)).or_else(|| i.checked_sub(1).and_then(|j| parse_day(toks[j])));
            if fields.month.is_none() { fields.month = Some(tok.trim_end_matches(',').to_owned()); }
            if fields.day.is_none() { fields.day = day.map(str::to_owned); }
            if fields.year.is_none() { fields.year = toks.iter().rev().find_map(|t| parse_yr(t)).map(str::to_owned); }
            return;
        }
    }
}

/// Split `Mass. Gen. Laws ch. 1` into `("Mass. Gen. Laws", "1")`.
pub(crate) fn split_code_chapter(series: &str) -> Option<(&str, &str)> {
    for marker in [" ch. ", " ch ", " chap. ", " chap "] {
        if let Some(at) = series.find(marker) {
            let ch = series[at + marker.len()..].trim().trim_end_matches(',');
            if !ch.is_empty() && ch.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return Some((series[..at].trim(), ch));
            }
        }
    }
    None
}
