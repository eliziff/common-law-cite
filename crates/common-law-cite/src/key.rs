//! Versioned authority identity keys (`4:{kind}:{component}...`, `-` for absent).
//! Normalizers: `fold` (`legal_text::fold`), `ident` (NFKC lowercase, digit-dots kept),
//! `num` (`ident` stripping leading zeros).

use crate::model::{Authority, Citation, Form, Format};
use crate::registry::{self, Journal, Registry, Reporter, Series};
use crate::text::{
    contains_any_ascii_ci, fold_eq, four_digit_year_str, in_year_range, is_ascii_digits,
    jurisdiction_within, matches_ascii_ci, starts_digit, strip_prefix_ascii_ci,
    strip_suffix_ascii_ci,
};
use crate::v2::link::UniquePicker;
use legal_text::fold;
use std::fmt;
use unicode_normalization::UnicodeNormalization;

pub const KEY_VERSION: &str = "4";
pub(crate) const CHARTER_KEY: &str = "statute:ca:-:1982:11";
pub(crate) const CONSTITUTION_1867_KEY: &str = "statute:-:-:30-31-vict:3";
pub(crate) const REG_DASHES: &[char] = &['-', '\u{2013}', '\u{2010}', '\u{2011}'];

/// Zero-alloc writer into a reusable key buffer.
pub(crate) struct KeyWriter<'a>(pub &'a mut String);
impl<'a> KeyWriter<'a> {
    #[inline] pub fn push(&mut self, s: &str) -> &mut Self { self.0.push_str(s); self }
    #[inline] pub fn sep(&mut self, s: &str) -> &mut Self { self.0.push(':'); self.0.push_str(s); self }
    #[inline] pub fn parts(&mut self, parts: &[&str]) -> &mut Self { for p in parts { self.0.push_str(p); } self }
    #[inline] pub fn hdr(&mut self, tag: &str) -> &mut Self { self.0.push_str(KEY_VERSION); self.0.push_str(tag); self }
    #[inline] pub fn ident(&mut self, raw: &str) -> bool { push_ident(self.0, raw) }
    #[inline] pub fn fold(&mut self, raw: &str) -> bool { push_fold(self.0, raw) }
    #[inline] pub fn num(&mut self, raw: &str) -> bool { push_num(self.0, raw) }
    #[inline] pub fn sep_ident(&mut self, raw: &str) -> bool { self.0.push(':'); push_ident(self.0, raw) }
    #[inline] pub fn sep_num(&mut self, raw: &str) -> bool { self.0.push(':'); push_num(self.0, raw) }
    #[inline] pub fn sep_or_dash(&mut self, opt: Option<&str>, f: fn(&mut String, &str) -> bool) -> bool {
        self.0.push(':');
        let ok = opt.is_some_and(|s| f(self.0, s));
        if !ok { self.0.push('-'); }
        ok
    }
    #[inline] pub fn series_or_fold(&mut self, ser: Option<Series>, fallback: Option<&str>) {
        if let Some(so) = ser { self.push(so.id()); } else if !fallback.is_some_and(|ss| self.fold(ss)) { self.push("-"); }
    }
}

#[inline]
pub(crate) fn has_ascii_word_ci(s: &str, word: &str) -> bool {
    s.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w.eq_ignore_ascii_case(word))
}

/// Borrowed, zero-allocation input shared by `key_in` and v2 `cluster::write_structural_key_inner`.
pub(crate) struct StructuralKeyInput<'a> {
    pub authority: Authority, pub format: Option<Format>, pub span_text: &'a str, pub title_text: &'a str,
    pub year: Option<&'a str>, pub year_u16: Option<u16>, pub volume: Option<&'a str>, pub number: Option<&'a str>,
    pub page: Option<&'a str>, pub reporter_surface: Option<&'a str>, pub reporter_pair: Option<(Reporter, &'a str)>,
    pub has_reporter_id: bool, pub journal_abbr: Option<&'a str>, pub series_obj: Option<Series>,
    pub series_surface: Option<&'a str>, pub jurisdiction: Option<&'a str>, pub court_id: Option<&'a str>,
    pub court_surface: Option<&'a str>, pub court_text: Option<&'a str>, pub docket: Option<&'a str>,
    pub chapter: Option<&'a str>, pub regulation: Option<&'a str>, pub regnal: Option<&'a str>,
    pub section: Option<&'a str>, pub pin_text: Option<&'a str>, pub bracketed: bool, pub dedup_year_vol: bool,
    pub is_unreported_grammar: bool, pub is_canada_act_1982_c11: bool,
    pub db_canonical: Option<&'a str>, pub is_gr: bool,
}
impl Default for StructuralKeyInput<'_> {
    fn default() -> Self {
        Self {
            authority: Authority::Unknown, format: None, span_text: "", title_text: "", year: None, year_u16: None,
            volume: None, number: None, page: None, reporter_surface: None, reporter_pair: None,
            has_reporter_id: false, journal_abbr: None, series_obj: None, series_surface: None, jurisdiction: None,
            court_id: None, court_surface: None, court_text: None, docket: None, chapter: None, regulation: None,
            regnal: None, section: None, pin_text: None, bracketed: false, dedup_year_vol: false,
            is_unreported_grammar: false, is_canada_act_1982_c11: false,
            db_canonical: None, is_gr: false,
        }
    }
}

/// Set `citation.alias` and `citation.key` (using alias target when `alias_keys`).
pub(crate) fn identify(citation: &mut Citation, alias_keys: bool) {
    let structural = key_in(citation, registry::registry());
    citation.alias = crate::aliases::resolve(citation, structural.as_deref());
    citation.key = citation.alias.as_ref().filter(|_| alias_keys).map(|t| t.key.clone()).or(structural);
}

pub(crate) fn identity(citation: &Citation) -> Option<&str> {
    citation.alias.as_ref().map(|t| t.key.as_str()).or(citation.key.as_deref())
}

#[inline]
pub(crate) fn reporter_surface(fields: &crate::model::Fields) -> Option<&str> {
    fields.reporter_canonical.as_deref().or(fields.reporter.as_deref())
}

/// Single source of truth for writing canonical structural keys directly into `dst`.
/// Truncates `dst` back to its entry length on `false`.
pub(crate) fn write_structural_key(dst: &mut String, inp: &StructuralKeyInput<'_>, reg: &Registry, ccj_has: impl Fn(&str) -> bool) -> bool {
    let start = dst.len();
    let ok = write_structural_key_body(dst, inp, reg, ccj_has);
    if !ok { dst.truncate(start); }
    ok
}

fn write_structural_key_body(dst: &mut String, inp: &StructuralKeyInput<'_>, reg: &Registry, ccj_has: impl Fn(&str) -> bool) -> bool {
    #[inline] fn req_yr<'a>(o: Option<&str>, b: &'a mut [u8; 4]) -> Option<&'a str> { o.and_then(|s| four_digit_year_str(s, b)) }
    let (mut kw, mut ybuf) = (KeyWriter(dst), [0u8; 4]);
    // The Constitution Acts and the Charter are known by their names, whatever chapter is written.
    if inp.authority.is_legislation() {
        if let Some(ck) = named_constitution(inp.title_text) { kw.hdr(":").push(ck); return true; }
    }
    let jur_of = || inp.series_obj.map(Series::jurisdiction).or(inp.jurisdiction).filter(|v| !v.is_empty()).unwrap_or("-");
    match inp.format {
        Some(Format::Neutral) => {
            let Some(y) = req_yr(inp.year, &mut ybuf) else { return false };
            kw.hdr(":neutral:").parts(&[y, ":"]);
            let ct_start = kw.0.len();
            if let Some(id) = inp.court_id.filter(|s| !s.is_empty()) { kw.push(id); }
            else if !inp.court_surface.is_some_and(|s| kw.fold(s)) { return false; }
            if &kw.0[ct_start..] == "ccj" {
                let eff = match (ccj_has("aj"), ccj_has("oj")) { (true, false) => "ccj-aj", (false, true) => "ccj-oj", _ => return false };
                kw.0.truncate(ct_start); kw.push(eff);
            }
            // Canada adopted `SCC` neutral citations in 2000 and never parenthesizes the neutral year (`(1979) SCC 612` is Indian SCC).
            if &kw.0[ct_start..] == "scc" && (y < "2000" || inp.span_text.find("SCC").is_some_and(|i| inp.span_text[..i].trim_end().ends_with(')'))) { return false; }
            let is_ohstc = &kw.0[ct_start..] == "ohstc";
            if !inp.number.or(inp.page).is_some_and(|n| kw.sep_num(n)) { return false; }
            if is_ohstc && kw.0.ends_with("-lettre") {
                let n = kw.0.len();
                kw.0.replace_range(n - 6..n, "letter");
            }
            true
        }
        Some(Format::CanLii) => {
            let Some(y) = req_yr(inp.year, &mut ybuf) else { return false };
            kw.hdr(":canlii:").push(y);
            inp.number.or(inp.page).is_some_and(|n| kw.sep_num(n))
        }
        Some(Format::Reporter | Format::Publication) if inp.authority == Authority::Journal => {
            // In "2010 CML Rev. 47, pp. 1658-1660" the first number is the year and the second the volume.
            if inp.volume.and_then(|s| s.parse::<u16>().ok()).is_some_and(|n| (1600..=2099).contains(&n))
                && inp.pin_text.is_some_and(|pt| pt.starts_with("p.") || pt.starts_with("pp."))
            { return false; }
            let Some(pg_s) = inp.page else { return false };
            kw.hdr(":journal:");
            if let Some(j_abbr) = inp.journal_abbr { if !kw.fold(j_abbr) { return false; } }
            else if write_reporter_comp(&mut kw, inp, reg, true).is_none() { return false; }
            kw.push(":");
            if !inp.volume.map(|v| v.split([':', '(']).next().unwrap_or(v)).is_some_and(|vs| kw.num(vs)) {
                let Some(y) = req_yr(inp.year, &mut ybuf) else { return false };
                kw.push(y);
            }
            kw.sep_num(pg_s)
        }
        Some(fmt @ (Format::Reporter | Format::Publication)) if fmt == Format::Reporter || inp.authority == Authority::Case => {
            let Some(pg_s) = inp.page.filter(|p| !p.bytes().all(|b| matches!(b, b'_' | b'-'))) else { return false };
            kw.hdr(":reporter:");
            let Some((year_vol, is_air, is_nwlr)) = write_reporter_comp(&mut kw, inp, reg, false) else { return false };
            if is_air {
                let Some(y) = req_yr(inp.year, &mut ybuf) else { return false };
                kw.sep(y).push(":");
                if !push_air_court(kw.0, inp.court_text, inp.span_text) { return false; }
            } else if is_nwlr {
                let Some(part) = nwlr_part(inp.span_text) else { return false };
                kw.parts(&[":pt-", part]);
            } else if year_vol.unwrap_or(inp.bracketed || inp.span_text.trim_start().starts_with('[')) {
                let (y, v) = match req_yr(inp.year, &mut ybuf) {
                    Some(y) => (y, inp.volume.filter(|&vs| !inp.dedup_year_vol || vs != y)),
                    None => { let Some(y) = req_yr(inp.volume, &mut ybuf) else { return false }; (y, None) }
                };
                kw.sep(y);
                if let Some(vs) = v { if !kw.sep_num(vs) { return false; } }
            } else if !inp.volume.is_some_and(|v| kw.sep_num(v)) { return false; }
            let pg_start = kw.0.len() + 1;
            kw.sep_num(pg_s) && !kw.0[pg_start..].bytes().all(|b| matches!(b, b'i' | b'v' | b'x' | b'l' | b'c' | b'd' | b'm'))
        }
        Some(Format::Database) => {
            let Some(num_s) = inp.number.or(inp.page) else { return false };
            if inp.is_gr { kw.hdr(":database:gr:-:"); return kw.ident(num_s); }
            let Some(surface) = inp.db_canonical.or(inp.reporter_surface).or(inp.series_surface) else { return false };
            let trimmed = surface.trim().trim_end_matches('.');
            kw.hdr(":database:");
            if !kw.fold(strip_suffix_ascii_ci(trimmed, " no").unwrap_or(trimmed)) { return false; }
            // Source reporter grammars capture a database's citation year as its volume.
            let Some(y) = req_yr(inp.volume.or(inp.year), &mut ybuf) else { return false };
            // A SOQUIJ number begins with its year ("EYB 2008-151766"): the number is what follows it.
            kw.sep(y).sep_num(num_s.strip_prefix(y).and_then(|r| r.strip_prefix('-')).unwrap_or(num_s))
        }
        Some(Format::Docket) => {
            if inp.is_unreported_grammar { return false; }
            let (Some(court), Some(d)) = (inp.court_id, inp.docket.or(inp.number)) else { return false };
            kw.hdr(":docket:").push(court).sep_ident(d)
        }
        Some(Format::StatuteVolume) => {
            if inp.is_canada_act_1982_c11 { kw.hdr(":").push(CHARTER_KEY); return true; }
            let jur = jur_of();
            kw.hdr(":statute:").parts(&[jur, ":"]);
            let ser_start = kw.0.len();
            kw.series_or_fold(inp.series_obj, inp.series_surface);
            if jur == "ph" && kw.0.len() - ser_start > 2 {
                if let Some(s) = ph_series_short(&kw.0[ser_start..]) { kw.0.truncate(ser_start); kw.push(s); }
            }
            let is_cap = &kw.0[ser_start..] == "cap";
            kw.sep_or_dash(inp.year.or(inp.regnal), push_ident);
            let ch_start = kw.0.len() + 1;
            if !inp.chapter.is_some_and(|ch| kw.sep_ident(chapter_number(ch))) { return false; }
            if is_cap {
                // SAFETY: replacing ASCII '.' with ASCII '-' preserves UTF-8 validity.
                for b in unsafe { kw.0.as_bytes_mut() }[ch_start..].iter_mut() { if *b == b'.' { *b = b'-'; } }
                let ts = &kw.0.as_bytes()[ch_start..];
                if ts.len() >= 3 && ts[0].is_ascii_alphabetic() && ts[1] == b'-' && ts[2].is_ascii_digit() { kw.0.remove(ch_start + 1); }
            }
            true
        }
        Some(Format::RegulationSeries) => {
            kw.hdr(":regulation:").parts(&[jur_of(), ":"]);
            kw.series_or_fold(inp.series_obj, inp.series_surface);
            fn strip_reg_prefix(s: &str) -> &str {
                let t = s.trim();
                for p in ["rule", "reg", "r"] {
                    if let Some(rest) = crate::text::strip_prefix_ascii_ci(t, p) {
                        if rest.starts_with(['.', ' ', '\t']) { return rest.trim_start_matches(['.', ' ', '\t']); }
                    }
                }
                t
            }
            if let Some(ch) = inp.chapter {
                kw.push(":-:");
                if !kw.ident(chapter_number(ch)) { return false; }
                return inp.regulation.or(inp.number).is_none_or(|reg_s| {
                    kw.push("-r-").ident(strip_reg_prefix(reg_s))
                });
            }
            let Some(written) = inp.regulation.or(inp.number).map(strip_reg_prefix) else { return false };
            let (emb_y, num_part) = split_regulation_number(written, REG_DASHES);
            kw.sep_or_dash(emb_y.or(inp.year), push_regulation_year);
            kw.sep_num(num_part)
        }
        Some(Format::Code) => {
            kw.hdr(":code:");
            if let Some(so) = inp.series_obj { kw.push(so.id()); }
            else if !inp.series_surface.or(inp.reporter_surface).is_some_and(|s| kw.fold(s)) { return false; }
            let has_vol = kw.sep_or_dash(inp.volume, push_ident);
            let Some(raw) = inp.section.or(inp.page) else { return false };
            let trimmed = raw.trim().trim_start_matches(['§', ' ', '\u{a0}']);
            let line = trimmed.split(['\n', '\r']).next().unwrap_or(trimmed).trim_end();
            let Some(sec_str) = parse_code_section(line) else { return false };
            let sec_start = kw.0.len() + 1;
            kw.sep_ident(sec_str) && (has_vol || &kw.0[sec_start..] != "-")
        }
        _ => false,
    }
}

fn write_reporter_comp(kw: &mut KeyWriter<'_>, inp: &StructuralKeyInput<'_>, reg: &Registry, is_journal: bool) -> Option<(Option<bool>, bool, bool)> {
    if let Some((rep, canon)) = inp.reporter_pair {
        let ed = rep.edition_by_abbr(canon)?;
        let (yv, eff_canon) = if ed.numbering().is_empty() { (rep.year_volume(), canon) } else {
            UniquePicker::pick_unique(ed.numbering().iter()
                .filter(|p| inp.year_u16.is_none_or(|y| in_year_range(p.start(), p.end(), y)))
                .map(|p| (p.year_volume(), p.edition().unwrap_or(canon))))?
        };
        kw.parts(&[rep.id(), ":"]);
        let c_start = kw.0.len();
        if !kw.fold(eff_canon) { return None; }
        let (id, fc) = (rep.id(), &kw.0[c_start..]);
        return Some((Some(yv), id == "air-in", id == "nwlr-ng" || fc == "allfwlr" || fc == "fwlr"));
    }
    if inp.has_reporter_id { return None; }
    let written = inp.reporter_surface?;
    if reg.has_reporter_surface(written) { return None; }
    if !is_journal { kw.push("unknown:"); }
    kw.fold(written).then_some((None, false, false))
}

/// Structural key against `registry`, before evidence-backed parallels.
pub fn key_in(citation: &Citation, registry: &Registry) -> Option<String> {
    if citation.form != Form::Full || in_doubt(citation) { return None; }
    let f = &citation.fields;
    let is_journal = citation.authority == Authority::Journal;
    let has_rep_interps = citation.interpretations.iter().any(|r| r.kind == "reporter");
    let db_surface = reporter_surface(f).or(f.series.as_deref());
    let inp = StructuralKeyInput {
        authority: citation.authority, format: citation.format, span_text: &citation.core().text,
        title_text: citation.name.as_ref().map(|s| s.text.as_str()).or(citation.short_name.as_deref()).or(f.instrument_title.as_deref()).unwrap_or(&citation.core().text),
        year: f.year.as_deref(), year_u16: f.year.as_deref().and_then(|y| y.parse::<u16>().ok()),
        volume: f.volume.as_deref(), number: f.number.as_deref(), page: f.page.as_deref(),
        reporter_surface: if citation.format == Some(Format::Code) { f.reporter.as_deref() } else { reporter_surface(f) },
        reporter_pair: selected_reporter_fields(f, citation.jurisdiction.as_deref(), has_rep_interps, registry),
        has_reporter_id: f.reporter_id.is_some(),
        journal_abbr: is_journal.then(|| [f.reporter_canonical.as_deref(), f.reporter.as_deref()].into_iter().flatten()
            .find_map(|s| selected_journal(citation, registry, s).map(Journal::abbreviation))).flatten(),
        series_obj: f.series.as_deref().and_then(|s| selected_series(citation, registry, s)),
        series_surface: f.series.as_deref(), jurisdiction: citation.jurisdiction.as_deref(),
        court_id: registry_court_id(citation, registry), court_surface: f.series.as_deref(), court_text: f.court_text.as_deref(),
        docket: f.docket.as_deref(), chapter: f.chapter.as_deref(), regulation: f.regulation.as_deref(), regnal: f.regnal.as_deref(),
        section: f.section.as_deref().or(f.page.as_deref()).or_else(|| citation.pinpoints.first().map(|p| p.first.as_str())),
        pin_text: citation.pin.as_ref().map(|p| p.text.as_str()),
        is_unreported_grammar: crate::has_reason(citation, "unreported_grammar"),
        db_canonical: db_surface.map(|s| registry.reporter_by_surface(s).map_or(s, |(_, c)| c)),
        is_gr: f.reporter.as_deref().is_some_and(|s| crate::text::matches_ascii_ci(s.trim_end_matches('.'), &["G.R", "GR"])),
        ..Default::default()
    };
    let ccj_has = |t: &str| citation.parentheticals.iter().map(|p| p.content.as_str()).chain(f.court_text.as_deref()).any(|s| has_ascii_word_ci(s, t));
    let mut out = String::with_capacity(48);
    write_structural_key(&mut out, &inp, registry, ccj_has).then_some(out)
}

/// Why [`key_for_text`] could not produce a key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyError { NoCitation, Multiple(usize), NoIdentity }
impl KeyError {
    pub fn reason(&self) -> &'static str {
        match self { Self::NoCitation => "no_citation", Self::Multiple(_) => "multiple_citations", Self::NoIdentity => "no_identity" }
    }
}
impl std::error::Error for KeyError {}
impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCitation => f.write_str("no citation was found"),
            Self::Multiple(n) => write!(f, "citation must identify one citation form; {n} citations were found"),
            Self::NoIdentity => f.write_str("the citation has no stable identity"),
        }
    }
}
/// Key of the single full citation in `text`, reusing `scratch` without projecting DTOs.
pub fn key_for_text_into(text: &str, scratch: &mut crate::Scratch) -> Result<String, KeyError> {
    let view = crate::extract_into(text, &crate::Options::unresolved(), scratch);
    let (mut only, mut count) = (None, 0usize);
    for rc in view.cites().iter().filter(|c| c.form == Form::Full) {
        count += 1;
        only = Some(rc);
    }
    match (count, only) {
        (0, _) if charter_short_name(text) => Ok(format!("{KEY_VERSION}:{CHARTER_KEY}")),
        (0, _) => Err(KeyError::NoCitation),
        (1, Some(rc)) => view.cite_own_key(rc).map(str::to_owned).ok_or(KeyError::NoIdentity),
        (n, _) => Err(KeyError::Multiple(n)),
    }
}
/// Key of the single full citation in `text` (replacing `caselaw_citation_lookup_key`).
/// ```
/// # use common_law_cite_data as _;
/// assert_eq!(common_law_cite::key::key_for_text("R v Jordan, 2016 SCC 27").as_deref(), Ok("4:neutral:2016:scc:27"));
/// ```
pub fn key_for_text(text: &str) -> Result<String, KeyError> {
    key_for_text_into(text, &mut crate::Scratch::new())
}
/// Single full citation's key, or the Charter key for bare Charter + pinpoint mentions.
pub(crate) fn text_key(citations: &[Citation], text: &str) -> Result<String, KeyError> {
    match single_key(citations) {
        Err(KeyError::NoCitation) if charter_short_name(text) => Ok(format!("{KEY_VERSION}:{CHARTER_KEY}")),
        result => result,
    }
}
pub(crate) fn named_constitution(title: &str) -> Option<&'static str> {
    if !contains_any_ascii_ci(title, &[b"charter", b"charte", b"constit", b"am"]) { return None; }
    if title.is_ascii() {
        let (mut buf, mut n, mut ws, mut wn) = ([0u8; 96], 0usize, [""; 12], 0usize);
        for &b in title.as_bytes() {
            if n >= buf.len() { break; }
            if b.is_ascii_alphanumeric() || b == b'\'' { buf[n] = b.to_ascii_lowercase(); n += 1; }
            else if n > 0 && buf[n - 1] != b' ' { buf[n] = b' '; n += 1; }
        }
        for w in std::str::from_utf8(&buf[..n]).ok()?.trim().split(' ') {
            if wn == ws.len() { return None; }
            ws[wn] = w; wn += 1;
        }
        return match_constitution_words(&ws[..wn]);
    }
    let folded = title.nfkc().collect::<String>().to_lowercase().replace('\u{2019}', "'");
    let words: Vec<_> = folded.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    match_constitution_words(&words)
}
fn match_constitution_words(words: &[&str]) -> Option<&'static str> {
    let words = match words { ["the" | "la" | "le", rest @ ..] => rest, all => all };
    match words.strip_suffix(&["uk"][..]).unwrap_or(words) {
        ["canadian", "charter", "of", "rights", "and", "freedoms"]
        | ["charte", "canadienne", "des", "droits", "et", "libert\u{00e9}s" | "libertes"]
        | ["constitution", "act", "1982"] | ["loi", "constitutionnelle", "de", "1982"] => Some(CHARTER_KEY),
        ["constitution", "act", "1867"] | ["british", "north", "america", "act", "1867"]
        | ["loi", "constitutionnelle", "de", "1867"]
        | ["acte", "de", "l'am\u{00e9}rique" | "l'amerique", "du", "nord", "britannique", "1867"] => Some(CONSTITUTION_1867_KEY),
        _ => None,
    }
}
fn charter_short_name(text: &str) -> bool {
    let words: Vec<_> = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    words.iter().any(|w| matches!(*w, "Charter" | "Charte")) && words.iter().all(|w| matches!(*w,
        "Charter" | "Charte" | "s" | "ss" | "art" | "arts" | "section" | "sections" | "article" | "articles"
        | "of" | "the" | "la" | "de" | "and" | "et" | "to" | "à") || starts_digit(w) && w.len() <= 6)
}
fn single_key(citations: &[Citation]) -> Result<String, KeyError> {
    let full: Vec<_> = citations.iter().filter(|c| c.form == Form::Full).collect();
    match full.as_slice() { [] => Err(KeyError::NoCitation), [only] => only.key.clone().ok_or(KeyError::NoIdentity), many => Err(KeyError::Multiple(many.len())) }
}
fn registry_court_id<'a>(citation: &'a Citation, registry: &'a Registry) -> Option<&'a str> {
    citation.court.as_ref().map(|c| c.id.as_str()).filter(|s| !s.is_empty())
        .or_else(|| registry.court_by_surface(citation.fields.series.as_deref()?).map(crate::registry::Court::id))
}
fn push_air_court(dst: &mut String, court_text: Option<&str>, span: &str) -> bool {
    let start = dst.len();
    if let Some(raw) = court_text { if !push_fold(dst, raw) { return false; } } else {
        let (mut toks, mut n) = ([""; 16], 0usize);
        for w in span.split_whitespace() { if n == toks.len() { break; } toks[n] = w; n += 1; }
        let yr_idx = if n >= 6 && fold_eq(toks[0], "a") && fold_eq(toks[1], "i") && fold_eq(toks[2], "r") { 3 }
            else if n >= 4 && fold_eq(toks[0], "air") { 1 } else { return false };
        if toks[yr_idx].len() != 4 || !is_ascii_digits(toks[yr_idx]) { return false; }
        let end = n - 1 - usize::from(n - 1 > yr_idx + 2 && matches_ascii_ci(toks[n - 2], &["page", "p.", "p"]));
        if yr_idx + 1 >= end { return false; }
        for &w in &toks[yr_idx + 1..end] { push_fold(dst, w); }
        if dst.len() == start { return false; }
    }
    if &dst[start..] == "supremecourt" { dst.truncate(start); dst.push_str("sc"); }
    true
}
fn nwlr_part(mut rest: &str) -> Option<&str> {
    while let Some(open) = rest.find('(') {
        rest = &rest[open + 1..];
        let Some(body) = strip_prefix_ascii_ci(rest, "part").or_else(|| strip_prefix_ascii_ci(rest, "pt").map(|r| r.strip_prefix('.').unwrap_or(r))) else { continue };
        let digits = body.trim_start();
        let len = digits.bytes().take_while(u8::is_ascii_digit).count();
        if len > 0 && digits.as_bytes().get(len) == Some(&b')') { return Some(&digits[..len]); }
    }
    None
}
/// Zero-regex US code section parser matching `cite.us.code.section`: preserves internal `(a)-1` suffixes while trimming trailing subdivisions.
fn parse_code_section(line: &str) -> Option<&str> {
    if !starts_digit(line) { return None; }
    let bs = line.as_bytes();
    let mut i = 1usize;
    while i < bs.len() {
        let b = bs[i];
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-') { i += 1; }
        else if bs[i..].starts_with("\u{2013}".as_bytes()) { i += 3; }
        else { break; }
    }
    let skip_parens = |mut pos: usize| -> usize {
        while bs.get(pos) == Some(&b'(') {
            let mut k = pos + 1;
            while k < bs.len() && k < pos + 5 && bs[k].is_ascii_alphanumeric() { k += 1; }
            if k > pos + 1 && bs.get(k) == Some(&b')') { pos = k + 1; } else { break; }
        }
        pos
    };
    let p_end = skip_parens(i);
    let mut sec_end = i;
    let end = if p_end > i {
        let dash_len = if bs.get(p_end) == Some(&b'-') { 1 } else if bs[p_end..].starts_with("\u{2013}".as_bytes()) { 3 } else { 0 };
        if dash_len > 0 && bs.get(p_end + dash_len).is_some_and(u8::is_ascii_digit) {
            let mut k = p_end + dash_len;
            while bs.get(k).is_some_and(u8::is_ascii_digit) { k += 1; }
            if bs.get(k).is_some_and(u8::is_ascii_alphabetic) { k += 1; }
            sec_end = k;
            skip_parens(k)
        } else { p_end }
    } else { p_end };
    (end == bs.len()).then_some(&line[..sec_end])
}

/// A chapter without its label (`c C-46`, `ch. 5`, `chapitre 3`).
pub(crate) fn chapter_number(chapter: &str) -> &str {
    let c = chapter.trim();
    for pfx in ["chapitre", "chapter", "chap", "ch", "c"] {
        if let Some(rest) = strip_prefix_ascii_ci(c, pfx) {
            if let Some(after) = rest.strip_prefix('.') { return after.trim(); }
            if rest.starts_with(char::is_whitespace) { return rest.trim(); }
        }
    }
    c
}
/// `191/11` → (`11`, `191`); `2020/42` → (`2020`, `42`); `2002-227` → (`2002`, `227`); `227` → (None, `227`).
pub(crate) fn split_regulation_number<'a>(value: &'a str, dashes: &[char]) -> (Option<&'a str>, &'a str) {
    let pair_at = |sep, swap: bool| {
        let (l, r) = value.split_once(sep)?;
        let (l, r) = (l.trim(), r.trim());
        if !(is_ascii_digits(l) && is_ascii_digits(r)) { return None; }
        // For `/` forms (`SI 2020/42`, `LI 2016/225` vs `O. Reg. 191/11`, `S.I. No. 234/2019`), a 4-digit year on the left stays the year.
        let (y, n) = if swap && !(l.len() == 4 && l.parse::<u32>().is_ok_and(|yr| (1900..=2100).contains(&yr))) { (r, l) } else { (l, r) };
        matches!(y.len(), 2 | 4).then_some((Some(y), n))
    };
    pair_at('/', true).or_else(|| dashes.iter().copied().find_map(|d| pair_at(d, false))).unwrap_or((None, value))
}

fn ph_series_short(series: &str) -> Option<&'static str> {
    match series { "republicact" | "republicacts" | "repact" => Some("ra"), "executiveorder" => Some("eo"), "presidentialdecree" => Some("pd"), _ => None }
}

#[inline] pub(crate) fn expand_two_digit_year(d0: u8, d1: u8) -> [u8; 4] {
    let v = ((d0 - b'0') as u32) * 10 + (d1 - b'0') as u32;
    let cutoff = u32::try_from(crate::current_year().rem_euclid(100)).unwrap_or(30) + 1;
    if v <= cutoff { [b'2', b'0', d0, d1] } else { [b'1', b'9', d0, d1] }
}
fn push_regulation_year(dst: &mut String, value: &str) -> bool {
    let (mut buf, mut n) = ([0u8; 4], 0usize);
    for b in value.bytes() { if b.is_ascii_digit() { if n == 4 { return false; } buf[n] = b; n += 1; } }
    match n {
        4 => { dst.push_str(std::str::from_utf8(&buf[..4]).unwrap_or("")); true }
        2 => { dst.push_str(std::str::from_utf8(&expand_two_digit_year(buf[0], buf[1])).unwrap_or("")); true }
        _ => false,
    }
}
fn push_ident(dst: &mut String, value: &str) -> bool {
    let (start, mut pending) = (dst.len(), false);
    let mut emit = |ch: char, ok: bool, dot: bool| {
        if ok || dot { if pending && dst.len() > start { dst.push('-'); } pending = false; dst.push(ch); } else { pending = true; }
    };
    if value.is_ascii() {
        let bs = value.as_bytes();
        for (i, &b) in bs.iter().enumerate() {
            let dot = b == b'.' && i > 0 && bs[i - 1].is_ascii_digit() && bs.get(i + 1).is_some_and(u8::is_ascii_digit);
            emit(b.to_ascii_lowercase() as char, b.is_ascii_alphanumeric(), dot);
        }
    } else {
        let chars: Vec<_> = value.nfkc().flat_map(char::to_lowercase).collect();
        for (i, &c) in chars.iter().enumerate() {
            let dot = c == '.' && i > 0 && chars[i - 1].is_ascii_digit() && chars.get(i + 1).is_some_and(char::is_ascii_digit);
            emit(c, c.is_alphanumeric(), dot);
        }
    }
    dst.len() > start
}
fn push_num(dst: &mut String, value: &str) -> bool {
    let start = dst.len();
    if !push_ident(dst, value) { return false; }
    if dst[start..].bytes().all(|b| b.is_ascii_digit()) {
        let z = dst[start..].bytes().take_while(|&b| b == b'0').count();
        if z > 0 { dst.drain(start..start + if z == dst.len() - start { z - 1 } else { z }); }
    }
    true
}
fn push_fold(dst: &mut String, value: &str) -> bool {
    let start = dst.len();
    if value.is_ascii() { for b in value.bytes() { if b.is_ascii_alphanumeric() { dst.push(b.to_ascii_lowercase() as char); } } }
    else { dst.push_str(&fold(value)); }
    dst.len() > start
}
/// See the module documentation (`ident`).
pub fn ident(value: &str) -> String { let mut out = String::with_capacity(value.len()); push_ident(&mut out, value); out }
/// Reuse classification's selected identity in keys, ranking and URLs. Never
/// perform a new first-match lookup that changes a jurisdictional choice.
pub(crate) fn selected_reporter(citation: &Citation, registry: &Registry) -> Option<(Reporter, &'static str)> {
    selected_reporter_fields(&citation.fields, citation.jurisdiction.as_deref(), citation.interpretations.iter().any(|r| r.kind == "reporter"), registry)
}
fn selected_reporter_fields(fields: &crate::model::Fields, jurisdiction: Option<&str>, has_reporter_interps: bool, registry: &Registry) -> Option<(Reporter, &'static str)> {
    if let Some(id) = &fields.reporter_id {
        let reporter = registry.reporter(id)?;
        return Some((reporter, reporter.edition_by_abbr(fields.reporter_canonical.as_deref()?)?.abbreviation()));
    }
    if has_reporter_interps { return None; }
    UniquePicker::pick_unique(registry.surface_reporter_run(reporter_surface(fields)?)
        .filter(|(r, _)| jurisdiction.is_none_or(|jur| r.jurisdiction().is_some_and(|c| jurisdiction_within(jur, c)))))
}
/// Whether a part of the citation's identity is in doubt ([`Citation::is_ambiguous`]): its court only for a neutral
/// citation or a docket, not for a report or law whose parenthetical names several courts ("477 P. 2d 62 (Okl.)").
pub(crate) fn in_doubt(citation: &Citation) -> bool {
    let court_keyed = matches!(citation.format, Some(Format::Neutral | Format::Docket));
    citation.interpretations.iter().any(|r| (court_keyed || r.kind != "court") && !citation.interpretations.iter().any(|c| c.kind == r.kind && c.selected))
}
fn selected<T: Copy>(citation: &Citation, kind: &str, mut rows: impl Iterator<Item = T>, id: fn(T) -> &'static str, by_surface: Option<T>) -> Option<T> {
    if in_doubt(citation) { return None; }
    citation.interpretations.iter().find(|e| e.kind == kind && e.selected).map_or(by_surface, |chosen| rows.find(|row| id(*row) == chosen.id))
}
fn selected_journal(citation: &Citation, registry: &Registry, surface: &str) -> Option<Journal> {
    selected(citation, "journal", registry.journals().iter(), Journal::id, registry.journal_by_surface(surface))
}
pub(crate) fn selected_series(citation: &Citation, registry: &Registry, surface: &str) -> Option<Series> {
    let fallback = citation.jurisdiction.as_deref().map_or_else(
        || registry.series_by_surface(surface),
        |jur| registry.series_candidates(surface).into_iter().find(|s| jurisdiction_within(jur, s.jurisdiction()) || jurisdiction_within(s.jurisdiction(), jur)),
    );
    selected(citation, "series", registry.series().iter(), Series::id, fallback)
}
