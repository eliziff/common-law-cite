//! Index the literals required by each grammar alternative and the positions
//! used by windowed readers. An alternative survives if every group has a hit.
use super::{CitationForm, FORMS};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, RwLock};

type TrigGuard = fn(&TrigCtx<'_>) -> bool;
struct TrigCtx<'a> { v: &'a str, b: &'a [u8], s: usize, e: usize }
impl<'a> TrigCtx<'a> {
    fn tok(&self) -> &'a [u8] { &self.b[self.s..self.e] }
    fn after(&self, n: usize) -> &'a [u8] { super::slice_after(self.b, self.e, n) }
    fn before(&self, n: usize) -> &'a [u8] { super::slice_before(self.b, self.s, n) }
    fn dig_a(&self, n: usize) -> bool { self.after(n).iter().any(u8::is_ascii_digit) }
    fn dig_b(&self, n: usize) -> bool { self.before(n).iter().any(u8::is_ascii_digit) }
    fn clear_b(&self) -> bool { super::alpha_clear_before(self.b, self.s) }
    fn clear_a(&self) -> bool { super::alpha_clear_after(self.b, self.e) }
}

#[derive(Clone, Copy)]
struct PatMeta { mask: u64, prefilter_bit: u32, req_start: u32, req_len: u16 }
pub(super) struct TriggerDfa {
    ac: aho_corasick::AhoCorasick,
    metas: Vec<PatMeta>,
    req_group_ids: Vec<u16>,
    num_req_groups: usize,
    guards: [Option<TrigGuard>; 64],
    guarded_mask: u64,
    form_prefilter_bit: Vec<u32>,
    form_req_branches: Vec<Vec<Vec<u16>>>,
    pub(super) form_window: Vec<Option<(usize, u16, u16)>>,
    pub(super) active_forms: Vec<&'static CitationForm>,
}

#[derive(Default)]
struct Entry { mask: u64, prefilter_bit: u32, req_groups: Vec<u16> }
type PatternMap = BTreeMap<String, Entry>;

fn add_mask(map: &mut PatternMap, b: usize, word: &str) { map.entry(word.to_owned()).or_default().mask |= 1u64 << b; }
fn prev_non_ws_digit(bytes: &[u8], pos: usize, limit: usize) -> bool {
    bytes[..pos].iter().rev().take(limit).find(|&&b| !b.is_ascii_whitespace()).is_some_and(u8::is_ascii_digit)
}

macro_rules! define_trigs {
    ($($name:ident),+ $(,)?) => {
        #[allow(non_camel_case_types)] #[repr(usize)] #[derive(Clone, Copy)] enum TrigIdx { $($name),+ }
        $(pub(super) const $name: usize = TrigIdx::$name as usize;)+
        const WINDOW_COUNT: usize = 0 $(+ { let _ = TrigIdx::$name; 1 })+;
    };
}
define_trigs!(
    TRIG_US_RULE, TRIG_DATABASE, TRIG_INTL, TRIG_US_CODE, TRIG_UNREP_WORD,
    TRIG_PUB, TRIG_ED_YR, TRIG_BOOK, TRIG_JOURNAL, TRIG_TREATY,
    TRIG_INSTRUMENT, TRIG_DOCKET, TRIG_AUTHOR_YEAR, TRIG_URL,
    TRIG_FED_DOCKET, TRIG_REGNAL, TRIG_UK_INSTR, TRIG_ECHR);

fn bucket_for(id: &str) -> Option<usize> {
    Some(match id {
        "cite.database" => TRIG_DATABASE, "cite.case.international" => TRIG_INTL,
        "cite.us.code-section" => TRIG_US_CODE, "cite.journal.article" => TRIG_JOURNAL,
        "cite.url" => TRIG_URL, "cite.uk.regnal-statute" => TRIG_REGNAL,
        "cite.foreign.uk-instrument" => TRIG_UK_INSTR, "cite.book.imprint" => TRIG_BOOK,
        "cite.us.court-rule" | "cite.us.named-court-rule" => TRIG_US_RULE,
        "cite.int.echr" | "cite.int.echr-app" => TRIG_ECHR,
        _ => return None,
    })
}

const STATIC_TRIGGERS: &[(usize, &[&str])] = &[
    (TRIG_UNREP_WORD, &["unreported", "Unreported", "UNREPORTED"]),
    (TRIG_PUB, &["University Press", "Clarendon Press", "LexisNexis", "Butterworths",
        "Sweet & Maxwell", "Hart Publishing", "Carswell", "Routledge"]),
    (TRIG_ED_YR, &[" ed, ", " ed., ", " ed. ", " ed (", " ed)", " ed.)",
        "Press ", "Publishing ", "Publishers ", "Maxwell ", "Butterworths ", "LexisNexis"])];
pub(super) static TREATY_LITERALS: LazyLock<Option<Vec<&'static str>>> =
    LazyLock::new(|| crate::grammar_literals::entry("cite.treaty").linear());
const FED_DOCKET_TRIGGERS: &[&str] = &[
    "-cv-", "-cr-", "-mc-", "-bk-", "-mj-", "-civ-", "-CV-", "-CR-", "-MC-", "-BK-", "-MJ-", "-CIV-",
    "- CV-", "- CR-", "- cv-", "- cr-"];

fn act_no_tail_ok(bytes: &[u8], s: usize, end: usize) -> bool {
    let tail = super::slice_after(bytes, end, 36);
    if !tail.iter().any(u8::is_ascii_digit) { return false; }
    let lead = matches!(bytes[s], b' ' | b'(' | b'\n' | b'\t' | b'"' | b'/') && !bytes[s..end].starts_with(b" van ");
    let tok = &bytes[s + usize::from(lead)..end];
    if std::str::from_utf8(tok).is_ok_and(|t| crate::text::in_word_list("act_no_always_toks", t))
        || (tok == b"Laws" && tail.starts_with(b" of ")) || (tok == b"Act" && s > 0 && bytes[s - 1] == b'[') { return true; }
    let mut p = super::skip_hws(tail, usize::from(tail.first() == Some(&b')')));
    if tail.get(p) == Some(&b',') { p = super::skip_hws(tail, p + 1); }
    let nl = p == 0 && tail.first().is_some_and(|b| matches!(b, b'\r' | b'\n'));
    if nl { p = super::skip_ws(tail, p); }
    p += usize::from(tail.get(p) == Some(&b'('));
    match tail.get(p) {
        Some(b'N' | b'n') => (matches!(tail.get(p + 1), Some(b'o' | b'O'))
            && matches!(tail.get(p + 2), Some(b'.' | b's' | b'S' | b':' | b' ' | b'\t' | b'0'..=b'9')))
            || (!nl && tail.get(p..p + 6).is_some_and(|w| w.eq_ignore_ascii_case(b"number"))),
        Some(b'A') => !nl && tail.get(p + 1).is_some_and(u8::is_ascii_digit),
        Some(b) if b.is_ascii_digit() => {
            let rest = &tail[p + super::count_digits(tail, p, usize::MAX)..];
            let ac = rest.strip_prefix(b",").unwrap_or(rest);
            let r = &ac[super::skip_hws(ac, 0)..];
            let kw = |k: &[u8]| r.get(..k.len()).is_some_and(|h| h.eq_ignore_ascii_case(k))
                && matches!(r.get(k.len()), Some(b' ' | b'\t'));
            (!nl && (matches!(rest.first(), Some(b'/')) || r.first() == Some(&b'(')
                || (rest.first() == Some(&b'-') && ((s > 0 && bytes[s - 1] == b'(') || &bytes[s..end] == b"Decree"))
                || (rest.first() == Some(&b')') && s > 0 && bytes[s - 1] == b'(')
                || (matches!(rest.first(), Some(b' ' | b'\t'))
                    && (kw(b"of") || kw(b"van") || r.get(..4).is_some_and(super::is_year_bytes)))))
                || (tail.get(p..p + 4).is_some_and(super::is_year_bytes) && r.first() == Some(&b'('))
        }
        Some(b'I' | b'V' | b'X' | b'L' | b'C' | b'D' | b'M') => {
            let r = tail[p..].iter().take_while(|c| matches!(c, b'I' | b'V' | b'X' | b'L' | b'C' | b'D' | b'M')).count();
            matches!(tail.get(p + r), Some(b' ' | b'\t'))
        }
        _ => false,
    }
}

fn guard_for(id: &str) -> Option<TrigGuard> {
    Some(match id {
        "cite.us.code-section" => |c| !matches!(c.tok(), b"Code" | b"Statutes" | b"Laws")
            || c.after(24).windows(3).any(|w| matches!(w, b"sec" | b"Sec" | b"Ann")),
        "cite.statute.numbered" => |c| !(matches!(c.b[c.s], b' ' | b'(' | b'\n' | b'\t' | b'"' | b'/')
            && c.b.get(c.e).is_some_and(u8::is_ascii_alphabetic)) && act_no_tail_ok(c.b, c.s, c.e),
        "cite.ca.court-rules" => |c| match c.tok() {
            b"CPR " => c.dig_a(20),
            b"Rules" => {
                let tail = c.after(120);
                memchr::memchr(b',', tail).is_some_and(|k| tail.get(super::skip_ws(tail, k + 1)).is_some_and(|&x| matches!(x, b'r' | b'R')))
                    || (super::has_year_bytes(tail) && tail[..tail.len().min(8)].windows(2).any(|w| w == b"of"))
                    || c.before(12).ends_with(b"Procedure ") || c.before(8).ends_with(b"Court ")
            }
            _ => true,
        },
        "cite.secondary.law-reform" => |c| {
            let sl = &c.b[super::char_window(c.v, c.s, c.e, 48, 160)];
            let need = matches!(c.b[c.s], b'A' if !matches!(c.b[c.s + 1], b'g' | b's'))
                || matches!((c.b[c.s], c.b[c.s + 1]), (b'S', b'O') | (b'B', b'u') if c.b[c.s] != b'B' || c.b.get(c.s + 2) == Some(&b'd'))
                || (c.b[c.s] == b'R' && (c.b[c.s + 1] != b'e' || c.b.get(c.s + 2) == Some(&b'q')));
            if c.b[c.s] == b'D' { c.dig_a(8) } else if need { sl.iter().any(u8::is_ascii_digit) }
            else { sl.contains(&b'(') && super::has_year_bytes(sl) }
        },
        "cite.uk.regnal-statute" => |c| c.s > 0 && matches!(c.b[c.s - 1], b' ' | b'\t' | b'\r' | b'\n')
            && prev_non_ws_digit(c.b, c.s, usize::MAX)
            && (c.after(32).iter().any(|&x| x == b'c' || x == b'C')
                || c.before(14).contains(&b'S') || (c.tok() == b"Vict" && c.dig_a(12))),
        "cite.foreign.eu" => |c| match c.b[c.s] {
            b'O' => true,
            b'0'..=b'9' | b' ' | b'\t' | b'\n' | b'\r' | 0xC2 => {
                let bb = c.v[..c.e - 1].trim_end().as_bytes();
                bb.len() >= 4 && super::is_19_20_year(bb, bb.len() - 4)
                    && c.v[c.e..].trim_start().as_bytes().first().is_some_and(u8::is_ascii_digit)
            }
            _ => c.after(64).contains(&b'/'),
        },
        "cite.in.numbered-proceeding" => |c| match c.b[c.s] {
            b'/' => c.dig_b(24),
            b'S' | b's' | b'C' | b'c' => (c.s == 0 || matches!(c.b[c.s - 1], b' ' | b'\t' | b'\n' | b'\r' | b'(' | b'[')) && c.dig_a(24),
            b'N' => c.after(20).iter().filter(|x| x.is_ascii_digit()).count() >= 10,
            _ => c.s > 0 && (c.b[c.s - 1].is_ascii_whitespace() || c.b[c.s - 1].is_ascii_digit()) && c.dig_b(24),
        },
        "cite.secondary.correspondence" => |c| { let t = c.after(220); t.contains(&b'(') && crate::text::has_year_bytes(t) },
        "cite.uk.employment-tribunal" => |c| c.s >= 6 && c.b[c.s - 6..c.s].iter().all(u8::is_ascii_digit)
            && c.b.get(c.e..c.e + 2).is_some_and(|d| d.iter().all(u8::is_ascii_digit)),
        "cite.foreign.uk-instrument" => |c| c.tok() != b" No" || (c.clear_a() && c.dig_a(24)),
        "cite.uk.nominate" => |c| c.dig_b(14),
        "cite.intl.resolution" => |c| !matches!(c.tok(), b"Res" | b"res" | b"RES") || (c.clear_b() && c.dig_a(36)),
        "cite.commonwealth.subseries" => |c| match c.tok() {
            m if m.len() == 3 && matches!(m[1], b'F' | b'M') && m[0].is_ascii_whitespace() => c.dig_b(6),
            m if (m.len() == 3 && matches!(&m[..2], b"SC" | b"AC" | b"IR" | b"PD" | b"TC" | b"FC" | b"KB" | b"QB" | b"Ch"))
                || m.starts_with(b"ch") => c.clear_b(),
            _ => true,
        },
        "cite.statute.cap" => |c| !matches!(c.tok(), b" c." | b" c " | b",c") || c.b[c.s.saturating_sub(4)..c.s + 1].contains(&b','),
        "cite.za.reports-compact" => |c|
            !matches!(c.tok(), b"SA" | b"AD" | b"TH" | b"TS" | b"PH" | b"IR" | b"CR" | b"OR" | b"LM" | b"EA") || c.clear_b(),
        "cite.foreign.eu-case-extra" => |c| !matches!(c.tok(), b"Case" | b"case")
            || (c.clear_b() && c.after(32).iter().any(|&x| x == b'/' || x == b'-')),
        "cite.international.communication" => |c| c.tok() != b"Report" || c.after(24).contains(&b'/'),
        "cite.us.reports-compact" => |c| match c.tok() {
            m if m.contains(&b'.') && matches!(m.first(), Some(b'A' | b'F' | b'S' | b'N' | b'P')) =>
                c.s > 0 && c.b[c.s - 1].is_ascii_digit() && c.dig_a(16),
            m if m.first() == Some(&b'U') => c.dig_b(6) && c.after(24).iter().any(|&x| x == b'(' || x == b'['),
            _ => c.dig_b(8) && c.dig_a(24),
        },
        "cite.us.agency-guidance" => |c| match c.tok() {
            b"U.S.C." => c.dig_b(6) && c.after(16).windows(3).any(|w| matches!(w, b"App" | b"Cha")),
            b"Adv." | b"F.3rd" | b"FMSHRC" => c.dig_b(14),
            b"FED." => c.after(6).contains(&b'R'),
            b"Circular" => c.before(32).windows(8).any(|w| w == b"Treasury"),
            _ => true,
        },
        "cite.foreign.us-code" => |c| match c.tok() {
            b"\xc2\xa7" => {
                let raw = c.before(140);
                let pre = &raw[memchr::memrchr2(b'\n', 0x3b, raw).map_or(0, |p| p + 1)..];
                pre.windows(2).any(|w| w == b"UC") || pre.windows(3).any(|w| matches!(w, b"U.C" | b"Act"))
                    || pre.windows(4).any(|w| matches!(w, b"Stat" | b"Code" | b"Laws"))
                    || pre.windows(11).any(|w| w == b"Restatement")
            }
            b"Stat" => c.clear_a() && super::has_digit_or(c.b, c.e, 24, 0xA7),
            b"Acts " | b"Laws " => super::has_digit_or(c.b, c.e, 24, 0xA7),
            b"USC" | b"CFR" | b"Fed Reg" => c.dig_b(8) && c.dig_a(24),
            b"Pub L" | b"PubL" => c.dig_a(16),
            _ => true,
        },
        "cite.us.book-edition" => |c| c.before(8).contains(&b'(') && super::has_year_bytes(c.after(64)),
        "cite.foreign.us-reporter" => |c| match c.tok() {
            b"Rptr" => c.dig_b(16) && c.dig_a(24),
            b"BNA" => c.dig_b(24) && c.dig_a(16),
            _ => {
                let cs = c.s + usize::from(c.e - c.s >= 3 && c.b[c.s].is_ascii_whitespace());
                cs > 0 && c.b[cs - 1].is_ascii_whitespace() && prev_non_ws_digit(c.b, cs, 8) && c.dig_a(24)
            }
        },
        _ => return None,
    })
}

fn build_trigger_dfa(jurisdictions: Option<&[String]>) -> TriggerDfa {
    let active_forms: Vec<&'static CitationForm> = FORMS.iter().filter(|form| {
        form.source.jurisdictions.is_empty() || form.source.jurisdictions.iter().any(|c| crate::listed(jurisdictions, Some(c)))
    }).collect();
    let (mut patterns, mut windows) = (PatternMap::new(), Vec::new());
    let (mut guards, mut guarded_mask, mut next_bucket) = ([None; 64], 0u64, WINDOW_COUNT);
    for &form in &active_forms {
        if form.source.triggers.is_empty() { continue; }
        let bucket = bucket_for(form.id).unwrap_or_else(|| {
            assert!(next_bucket < 64, "too many trigger buckets");
            let b = next_bucket;
            next_bucket += 1;
            b
        });
        for w in &form.source.triggers { add_mask(&mut patterns, bucket, w); }
        if let Some(g) = guard_for(form.id) {
            guards[bucket] = Some(g);
            guarded_mask |= 1u64 << bucket;
        }
        if let Some((pre, post)) = form.source.window { windows.push((form.id, bucket, pre, post)); }
    }
    for &w in crate::text::word_list("instrument_triggers") { add_mask(&mut patterns, TRIG_INSTRUMENT, w); }
    guards[TRIG_INSTRUMENT] = Some(|c| !super::is_word_byte_at(c.b, c.s.wrapping_sub(1), c.s > 0) && !super::is_word_byte_at(c.b, c.e, true));
    guarded_mask |= 1u64 << TRIG_INSTRUMENT;
    for &(b, items) in STATIC_TRIGGERS { for &w in items { add_mask(&mut patterns, b, w); } }
    for &w in FED_DOCKET_TRIGGERS { add_mask(&mut patterns, TRIG_FED_DOCKET, w); }
    if active_forms.iter().any(|f| f.id == "cite.treaty") {
        if let Some(words) = TREATY_LITERALS.as_deref() {
            for &w in words { add_mask(&mut patterns, TRIG_TREATY, w); }
            windows.push(("cite.treaty", TRIG_TREATY, 16, 32));
        }
    }
    let (mut next_pf_bit, mut next_gid) = (0u32, 0u16);
    let (mut form_prefilter_bit, mut form_req_branches) = (Vec::with_capacity(active_forms.len()), Vec::with_capacity(active_forms.len()));
    let mut form_window = Vec::with_capacity(active_forms.len());
    for &form in &active_forms {
        form_window.push(windows.iter().find(|&&(id, ..)| id == form.id).map(|&(_, b, pre, post)| (b, pre, post)));
        let pf_bit = if form.source.prefilter.is_empty() { 0 } else {
            assert!(next_pf_bit < 32, "too many prefilter groups");
            let bit = 1u32 << next_pf_bit;
            next_pf_bit += 1;
            for word in &form.source.prefilter { patterns.entry(word.clone()).or_default().prefilter_bit |= bit; }
            bit
        };
        form_prefilter_bit.push(pf_bit);
        let mut branches: Vec<Vec<u16>> = Vec::new();
        let gated = crate::text::in_word_list("custom_gated_forms", form.id)
            || form.source.window.is_some() || !form.source.triggers.is_empty();
        if !gated {
            let mut group_map = BTreeMap::<(usize, u32), u16>::new();
            for (branch, group, word) in crate::grammar_literals::entry(form.id).requirements() {
                let gid = *group_map.entry((branch, group)).or_insert_with(|| {
                    let g = next_gid;
                    next_gid = next_gid.checked_add(1).expect("req group overflow");
                    g
                });
                if branch >= branches.len() { branches.resize_with(branch + 1, Vec::new); }
                if !branches[branch].contains(&gid) { branches[branch].push(gid); }
                let reqs = &mut patterns.entry(word.to_owned()).or_default().req_groups;
                if !reqs.contains(&gid) { reqs.push(gid); }
            }
        }
        form_req_branches.push(branches);
    }
    let (mut req_group_ids, mut metas) = (Vec::new(), Vec::with_capacity(patterns.len()));
    for entry in patterns.values() {
        let req_start = req_group_ids.len() as u32;
        req_group_ids.extend_from_slice(&entry.req_groups);
        metas.push(PatMeta { mask: entry.mask, prefilter_bit: entry.prefilter_bit, req_start, req_len: entry.req_groups.len() as u16 });
    }
    let ac = crate::prefilter::dfa_ac(false, patterns.keys().map(String::as_str));
    TriggerDfa {
        ac, metas, req_group_ids, num_req_groups: next_gid as usize, guards, guarded_mask,
        form_prefilter_bit, form_req_branches, form_window, active_forms,
    }
}

static FORM_TRIGGERS_DEFAULT: LazyLock<Arc<TriggerDfa>> = LazyLock::new(|| Arc::new(build_trigger_dfa(None)));
static FORM_TRIGGERS_BY_JUR: LazyLock<RwLock<HashMap<Vec<String>, Arc<TriggerDfa>>>> = LazyLock::new(Default::default);
static MODERATE_TRIGGERS: LazyLock<(aho_corasick::AhoCorasick, Vec<u64>)> = LazyLock::new(|| {
    let mut patterns = BTreeMap::<String, u64>::new();
    let mut insert = |bit: usize, words: &[&str]| {
        for &w in words { *patterns.entry(w.to_owned()).or_default() |= 1u64 << bit; }
    };
    insert(TRIG_DOCKET, FED_DOCKET_TRIGGERS);
    insert(TRIG_DOCKET, &["VID ", "NSD ", "QUD ", "WAD ", "SAD ", "ACD ", "TAD ", "NTD ", "C-", "c-"]);
    insert(TRIG_AUTHOR_YEAR, &["(19", "(20", ", 19", ", 20"]);
    (aho_corasick::AhoCorasick::new(patterns.keys().map(String::as_str)).expect("moderate triggers"),
        patterns.into_values().collect())
});

type TriggerHits = [Vec<(usize, usize)>; 64];
pub(super) struct TriggerScan {
    pub(super) buckets: TriggerHits,
    pub(super) prefilter_hits: u32,
    pub(super) req_seen: Vec<bool>,
    pub(super) dfa: Arc<TriggerDfa>,
}

fn trigger_dfa(jurisdictions: Option<&[String]>) -> Arc<TriggerDfa> {
    let Some(jurs) = jurisdictions else { return Arc::clone(&FORM_TRIGGERS_DEFAULT); };
    if let Some(found) = FORM_TRIGGERS_BY_JUR.read().ok().and_then(|m| m.get(jurs).cloned()) { return found; }
    let key = jurs.to_vec();
    let built = Arc::new(build_trigger_dfa(Some(&key)));
    if let Ok(mut map) = FORM_TRIGGERS_BY_JUR.write() { return Arc::clone(map.entry(key).or_insert(built)); }
    built
}

#[inline]
fn push_mask(buckets: &mut TriggerHits, mut mask: u64, s: usize, e: usize) {
    while mask != 0 {
        buckets[mask.trailing_zeros() as usize].push((s, e));
        mask &= mask - 1;
    }
}

pub(super) fn scan(value: &str, moderate: bool, jurisdictions: Option<&[String]>) -> TriggerScan {
    let mut buckets: TriggerHits = std::array::from_fn(|_| Vec::new());
    let (bytes, st, mut prefilter_hits) = (value.as_bytes(), trigger_dfa(jurisdictions), 0u32);
    let mut req_seen = vec![false; st.num_req_groups];
    for m in st.ac.find_overlapping_iter(value) {
        let meta = st.metas[m.pattern().as_usize()];
        prefilter_hits |= meta.prefilter_bit;
        if meta.req_len > 0 {
            let rs = meta.req_start as usize;
            for &gid in &st.req_group_ids[rs..rs + meta.req_len as usize] { req_seen[gid as usize] = true; }
        }
        let mut mask = meta.mask;
        if mask == 0 { continue; }
        let (s, e) = (m.start(), m.end());
        let ctx = TrigCtx { v: value, b: bytes, s, e };
        let mut guarded = mask & st.guarded_mask;
        while guarded != 0 {
            let bit = guarded.trailing_zeros() as usize;
            guarded &= guarded - 1;
            if !st.guards[bit].unwrap()(&ctx) { mask &= !(1 << bit); }
        }
        push_mask(&mut buckets, mask, s, e);
    }
    if moderate {
        let (ac, masks) = &*MODERATE_TRIGGERS;
        for m in ac.find_overlapping_iter(value) {
            push_mask(&mut buckets, masks[m.pattern().as_usize()], m.start(), m.end());
        }
    }
    TriggerScan { buckets, prefilter_hits, req_seen, dfa: st }
}

pub(super) fn form_matches_scan(scan: &TriggerScan, idx: usize) -> bool {
    let pf = scan.dfa.form_prefilter_bit[idx];
    if pf != 0 && (scan.prefilter_hits & pf) == 0 { return false; }
    let branches = &scan.dfa.form_req_branches[idx];
    branches.is_empty() || branches.iter().any(|groups| groups.iter().all(|&gid| scan.req_seen[gid as usize]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tightened_triggers_cover_all_alternations() {
        let dfa = &*FORM_TRIGGERS_DEFAULT;
        let bucket_id = |id: &str| {
            let idx = dfa.active_forms.iter().position(|f| f.id == id).unwrap();
            dfa.form_window[idx].map(|w| w.0).or_else(|| bucket_for(id)).unwrap()
        };
        let cases: &[(&str, &str, &[&str])] = &[
            ("cite.foreign.us-reporter", "US_REP", &["410 US 113", "410 US\t113", "410 US (1 Wall) 113", "500 SCt 123",
                "500 S Ct 123", "500 S\tCt 123", "100 LEd 200", "100 L Ed (2d) 200", "123 F 456", "123 F (2d) 456",
                "123 F2d 456", "123 F3d 456", "123 F4th 456", "123 F Supp (2d) 456", "123 P 456", "123 P (2d) 456",
                "123 A 456", "123 A (3d) 456", "123 NE 456", "123 NW (2d) 456", "123 SE 456", "123 SW (3d) 456",
                "123 So (2d) 456", "123 Cal Rptr (2d) 456", "123 NYS (2d) 456", "123 BR 456", "123 FRD 456",
                "123 Fed Cl 456", "123 FTC 456", "123 Lab Arb Rep (BNA) 456"]),
            ("cite.uk.nominate", "UK_NOM", &["1 Sim. N.S. 1", "1 Ad & E 1", "1 Ad. & E. 1", "1 Ad&E 1", "1 De G & Sm 1",
                "1 Mod. 1", "1 Co. Rep. 1", "1 L.T. N.S. 1", "1 Lib. Ass. 1", "1 Lib Ass 1", "1 M. & S. 1", "1 M&S 1",
                "1 B. & Ad. 1", "1 B&C 1", "1 C.B.N.S. 1", "1 Ves. Jun. 1", "1 Beav. 1", "1 Bing. N.C. 1", "1 Taunt. 1",
                "1 Burr. 1", "1 Cowp. 1", "1 Doug. 1", "1 Salk. 1", "1 Ld. Raym. 1", "1 How. St. Tr. 1", "1 How St Tr 1",
                "1 L.J. Ex. 1", "1 Jur. N.S. 1", "1 Cro. Eliz. 1", "(1880) L.R. 5 App. Cas. 1"]),
            ("cite.commonwealth.subseries", "CW_SUB", &["[2020] 1 Ch. 10", "[2020] Ch at p. 10", "[2020] 1QB 10", "[2020] 1 QB10",
                "[2020] 1KB 10", "[2020] 1AC 10", "[2020] 1IR 10", "[2020] 1SC 10", "(2020) 1PD 10", "10 TC 20",
                "2020 FC12", "2020 FCA12", "2020 SCC12", "SCA Case No 267/98", "2020 Ch. 12", "(1990) P.12",
                "(1890) 5R 12", "12 R (HL) 4", "1895 22 F 10", "1895 22 M 10", "1895 22F 10"]),
            ("cite.foreign.eu", "EU", &["2015 L 123, p. 4", "2015  C 45, p. 2", "2015\u{00a0}L 12, p. 1",
                "OJ 2020 L 1, p. 1", "Regulation (EU) 2016/679"]),
            ("cite.za.reports-compact", "ZA", &["2020 (1) SA 123", "2020(1)SA 123", "1990 AD 1", "1990 (AD) 1", "1980 TH 12",
                "1980 TS 12", "1970 (1) PH A1", "12/OR/Jan 20", "IR12Jan20", "CRP12Jan20", "[2010] EA 5", "[2010] 1EA 5"]),
            ("cite.statute.numbered", "ACT_NO", &["the act No. 5 of 2020", "see (act No. 12)", "under law No. 3 of 2019",
                "by order No. 7 of 2021", "pursuant to resolution No. 4", "see legge No. 10 of 2018"])];
        for &(fid, name, samples) in cases {
            let b = bucket_id(fid);
            for &s in samples { assert!(!scan(s, false, None).buckets[b].is_empty(), "{name} missed {s:?}"); }
        }
        for (fid, s) in [
            ("cite.secondary.intellectual-property", "Can Patent No 12345 (1 Jan 2020)"),
            ("cite.secondary.intellectual-property", "US 123456 (1 Jan 2020)"),
            ("cite.secondary.thesis", "Smith (LLM paper, 2020)"),
            ("cite.secondary.thesis", "Smith (PhD thesis, 2020)"),
            ("cite.secondary.international", "GA Res 123 (I)"),
            ("cite.secondary.international", "UN Doc A/123"),
        ] {
            let pf = &FORMS.iter().find(|f| f.id == fid).unwrap().source.prefilter;
            assert!(pf.iter().any(|w| s.contains(w)), "prefilter {fid} missed {s:?}");
        }
    }
}

pub(super) fn warm() {
    LazyLock::force(&FORM_TRIGGERS_DEFAULT);
    LazyLock::force(&MODERATE_TRIGGERS);
}
