//! Short-form inference and surface parsing for back-references (`supra`, `ibid`, notes).

use crate::fx::FxSet;
use regex::Regex;
use serde::Serialize;
use std::borrow::Cow;
use std::sync::LazyLock;

macro_rules! pattern {
    ($($name:ident => $id:literal),+ $(,)?) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| legal_grammar::compile_rust_table_entry($id).unwrap());)+
    };
}
pattern! {
    EXPLICIT_SKIP => "ref.infer.explicit-skip", EXPLICIT => "ref.infer.explicit",
    CASE_CITE => "ref.infer.case-cite", ACT => "ref.infer.act", PARTIES => "ref.infer.parties",
    REFERENCE => "ref.token", AUTHORS => "ref.author-separator", AUTHOR_TOKEN => "ref.author-token",
    HINT => "ref.infer.hint", REGISTRY_NOTE => "ref.registry.note",
    BRACKET_SKIP => "ref.registry.bracket-skip", SUPRA => "ref.registry.supra",
    SUPRA_HINT_START => "ref.registry.hint-start", SUPRA_HINT_ANY => "ref.registry.hint-any",
    BARE_PROVISION => "ref.provision.bare", HEREINAFTER => "ref.registry.hereinafter",
    ANCHOR_PARAGRAPH => "ref.anchor.paragraph", ANCHOR_PROVISION => "ref.anchor.provision",
    ANCHOR_SCOPE => "ref.anchor.scope", IBID => "ref.anchor.ibid",
    READING_SIGNAL => "ref.registry.reading-signal", PUBLICATION_FACTS => "ref.registry.publication-facts",
    SHORT_FORM_WORDING => "ref.registry.short-form-wording",
}

pub(crate) const REFERENCE_WORDS: [&str; 18] = [
    "see", "also", "but", "and", "the", "note", "supra", "ibid", "generally", "contra",
    "compare", "with", "above", "voir", "aussi", "et", "of", "de",
];

/// Strip leading citation signals ("See also", "cf", "citing", "voir notamment", "in").
pub(crate) fn strip_signals(mut rest: &str) -> &str {
    const SIGNALS: &[&str] = &[
        "see", "voir", "also", "but", "cf", "compare", "comparer", "contra", "accord",
        "e", "eg", "i", "ie", "for", "par", "notamment", "citing", "quoting",
        "as", "cited", "quoted", "cit", "citant", "and", "et", "aussi", "in", "dans",
    ];
    loop {
        let trimmed = rest.trim_start();
        let len = trimmed.bytes().take_while(u8::is_ascii_alphabetic).count();
        if len == 0 || !crate::text::matches_ascii_ci(&trimmed[..len], SIGNALS) { break; }
        let Some(sig) = READING_SIGNAL.find(rest).filter(|s| s.start() == 0 && s.end() > 0) else { break };
        rest = &rest[sig.end()..];
    }
    rest
}

#[inline]
fn has_ref_cue(text: &str) -> bool {
    crate::text::contains_ascii_ci(text, b"supra") || crate::text::contains_ascii_ci(text, b"ibid")
}

pub(crate) fn is_reference(text: &str) -> bool { has_ref_cue(text) && REFERENCE.is_match(text) }

#[inline]
pub(crate) fn is_reference_raw(text: &str) -> bool { REFERENCE.is_match(text) }

pub(crate) fn reference_ends(text: &str) -> impl Iterator<Item = usize> + '_ {
    has_ref_cue(text).then(|| REFERENCE.find_iter(text).map(|f| f.end())).into_iter().flatten()
}

fn has_explicit(text: &str) -> bool {
    text.as_bytes().contains(&b'[') && EXPLICIT.captures_iter(text).any(|c| {
        let v = c[1].trim();
        v.chars().any(|ch| ch.is_ascii_alphabetic()) && !EXPLICIT_SKIP.is_match(v)
    })
}

pub(crate) fn extract_brackets(verbatim: &str, clean: bool) -> Vec<String> {
    if !verbatim.contains('[') { return Vec::new(); }
    EXPLICIT.captures_iter(verbatim).filter(|b| !BRACKET_SKIP.is_match(b[1].trim())).flat_map(|b| {
        b[1].split(';').filter_map(|p| {
            let p: Cow<'_, str> = if clean { clean_short_form(p).into() } else { HEREINAFTER.replace(p, "") };
            let norm = ref_normalize(&p);
            let t = norm.trim_matches(['[', ']', '(', ')', ' ']);
            (!t.is_empty()).then(|| t.to_owned())
        }).collect::<Vec<_>>()
    }).collect()
}

pub(crate) fn strip_publication_facts(verbatim: &str, years: &mut String) -> String {
    PUBLICATION_FACTS.replace_all(verbatim, |facts: &regex::Captures| {
        for w in facts[0].split(|c: char| !c.is_ascii_digit()).filter(|w| w.len() == 4) {
            years.push(' ');
            years.push_str(w);
        }
        " ".to_owned()
    }).into_owned()
}

pub(crate) fn surname(name: &str) -> Option<String> {
    const SKIP: &[&str] = &["et", "al", "eds", "ed", "kc", "qc"];
    AUTHOR_TOKEN.find_iter(name).map(|t| t.as_str()).filter(|t| !crate::text::matches_ascii_ci(t, SKIP))
        .last().map(|s| s.trim_matches('.').to_owned())
}

fn surname_list(prefix: &str) -> Vec<String> {
    if !prefix.as_bytes().contains(&b'&') && !crate::text::contains_ascii_ci(prefix, b"and") {
        return surname(prefix).into_iter().collect();
    }
    AUTHORS.split(prefix).filter_map(surname).collect()
}

fn author_short_form(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [l, r] => format!("{l}, {r}"),
        many => format!("{} & {}", many[..many.len() - 1].join(", "), many.last().unwrap()),
    }
}

/// Uppercase-initial acronym for multi-word statutory titles (>= 3 words, >= 2 initials).
pub(crate) fn statute_acronym(head: &str) -> Option<String> {
    (head.split_whitespace().count() >= 3).then(|| crate::resolve::acronym_of(head)).filter(|a| a.chars().count() >= 2)
}

fn dedup_folded(values: &mut Vec<String>) {
    if values.len() <= 1 {
        if values.first().is_some_and(|v| legal_text::fold(v).is_empty()) { values.clear(); }
        return;
    }
    let mut seen: FxSet<String> = FxSet::with_capacity_and_hasher(values.len(), Default::default());
    values.retain(|v| {
        let k = legal_text::fold(v);
        !k.is_empty() && seen.insert(k)
    });
}

static ACT_PRE: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
    aho_corasick::AhoCorasick::new([
        "Act", "Code", "Regulation", "Charter", "Constitution", "Rule", "Loi", "Règlement", "Charte",
    ]).expect("act infer prefilter")
});

#[inline]
pub(crate) fn has_act_keyword(text: &str) -> bool { ACT_PRE.is_match(text) }

#[inline]
pub(crate) fn has_party_vs_cue(s: &str) -> bool {
    if !s.is_ascii() { return true; }
    let b = s.as_bytes();
    b.len() >= 4 && (1..b.len() - 1).any(|i| {
        matches!(b[i], b'v' | b'V' | b'c' | b'C') && b[i - 1].is_ascii_whitespace()
            && (b[i + 1].is_ascii_whitespace() || (b[i + 1] == b'.' && b.get(i + 2).is_some_and(u8::is_ascii_whitespace)))
    })
}

/// Short forms implied by a citation: case style/parties, act title/acronym, or work authors.
pub(crate) fn infer(text: &str, kind: crate::Authority) -> Vec<String> {
    use crate::Authority;
    let is_sec = matches!(kind, Authority::Journal | Authority::Book | Authority::BookChapter
        | Authority::GovernmentDocument | Authority::Webpage);
    if text.is_empty() || (kind == Authority::Case && !has_party_vs_cue(text))
        || (kind.is_legislation() && !ACT_PRE.is_match(text))
        || (kind == Authority::Webpage && crate::text::starts_ascii_ci(text.trim_start(), &["http", "www."]))
        || (!is_sec && kind != Authority::Case && !kind.is_legislation()) || is_reference(text) || has_explicit(text)
    { return Vec::new(); }
    let clean = strip_signals(text.trim()).trim();
    let mut forms = Vec::new();
    if kind == Authority::Case && has_party_vs_cue(clean) {
        let style = CASE_CITE.find(clean).map_or_else(
            || clean.split(',').next().unwrap_or(clean).trim(),
            |c| clean[..c.start()].trim_end_matches([' ', ',', '.', ';']),
        );
        if let Some(parts) = has_party_vs_cue(style).then(|| PARTIES.captures(style)).flatten() {
            let (left, right) = (parts[1].trim(), parts[2].trim());
            forms.push(style.to_owned());
            if !crate::find::crown(left) { forms.push(left.to_owned()); }
            forms.push(right.to_owned());
        }
    }
    if kind.is_legislation() {
        if let Some(cap) = ACT.captures(clean) {
            let title = cap[1].trim();
            forms.push(title.to_owned());
            if let Some(acr) = statute_acronym(title) {
                forms.push(acr.clone());
                let after = clean[cap.get(0).unwrap().end()..].trim_start_matches([',', ' ']);
                if after.get(..4).is_some_and(|y| crate::text::is_year_bytes(y.as_bytes())) {
                    forms.push(format!("{acr} {}", &after[..4]));
                }
            }
        }
    }
    if is_sec {
        let prefix = clean.find(['"', '\u{201c}']).map_or_else(
            || clean.split(',').next().unwrap_or(clean).trim(),
            |pos| clean[..pos].trim_matches([' ', ',']),
        );
        let short = author_short_form(&surname_list(prefix));
        if !short.is_empty() { forms.push(short); }
    }
    dedup_folded(&mut forms);
    forms
}

pub(crate) fn reference_candidates(text: &str) -> Vec<String> {
    let raw = HINT.captures_iter(text).last()
        .map(|c| c[1].trim_matches([' ', ',', ';', ':', '.']).to_owned()).unwrap_or_default();
    let hint = strip_signals(&raw);
    let mut out = Vec::new();
    if !hint.is_empty() { out.push(hint.to_owned()); }
    out.extend(infer(hint, crate::Authority::Case));
    let author = author_short_form(&surname_list(hint));
    if !author.is_empty() { out.push(author); }
    dedup_folded(&mut out);
    out
}

pub(crate) fn ref_normalize(value: &str) -> String {
    if value.is_ascii() {
        let (mut out, mut need_sp) = (String::with_capacity(value.len()), false);
        for &b in value.as_bytes() {
            if b.is_ascii_whitespace() || (0x1c..=0x1f).contains(&b) || b == 0x0b {
                need_sp = !out.is_empty();
            } else {
                if need_sp { (out.push(' '), need_sp = false); }
                out.push(b.to_ascii_lowercase() as char);
            }
        }
        return out;
    }
    let plain = crate::text::plain_typography(value);
    let mut out = String::with_capacity(plain.len());
    for part in plain.split(crate::text::python_whitespace).filter(|p| !p.is_empty()) {
        if !out.is_empty() { out.push(' '); }
        out.extend(part.chars().flat_map(char::to_lowercase));
    }
    out
}

/// Reference markers: kind, note numbers, and normalized text (unbounded note ints as strings).
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "binding-types", derive(ts_rs::TS))]
pub struct ReferenceInfo {
    pub kind: &'static str,
    pub notes: Vec<String>,
    pub normalized: String,
}

pub fn reference_info(text: &str) -> ReferenceInfo {
    let kind = match reference_form(text) {
        Some(crate::Form::Ibid) => "ibid",
        Some(crate::Form::Supra) => "supra",
        _ => "",
    };
    ReferenceInfo { kind, notes: note_digits(text).map(str::to_owned).collect(), normalized: ref_normalize(text) }
}

static REF_FORM_AC: LazyLock<aho_corasick::AhoCorasick> = LazyLock::new(|| {
    crate::prefilter::dfa_ac(true, [
        "ibid", "idem", "supra", "above", "(n", "(f", "precit", "pr\u{00e9}cit", "pr\u{00c9}cit",
        "op.", "op ", "op\t", "op\n", "op\r", "op\u{00a0}", "opcit",
        "loc.", "loc ", "loc\t", "loc\n", "loc\r", "loc\u{00a0}", "loccit",
    ])
});

#[inline]
fn supra_cue_matches(b: &[u8], i: usize, pat: usize) -> bool {
    match pat {
        3 => b.get(i + 5) == Some(&b'-')
            || b[i.saturating_sub(32)..(i + 32).min(b.len())].iter().any(u8::is_ascii_digit)
            || b[i.saturating_sub(20)..i].windows(3).any(|w| w.eq_ignore_ascii_case(b"cit")),
        4 | 5 => b[i + 2..(i + 24).min(b.len())].iter().any(u8::is_ascii_digit),
        6..=8 => true,
        9..=22 => (i == 0 || !b[i - 1].is_ascii_alphanumeric())
            && b[i + 2..(i + 16).min(b.len())].windows(3).any(|w| w.eq_ignore_ascii_case(b"cit")),
        _ => false,
    }
}

/// Whether a text is an ibid (`Form::Ibid`), a supra (`Form::Supra`), or neither.
pub(crate) fn reference_form(text: &str) -> Option<crate::Form> {
    let is_word = |b: u8| crate::text::is_ascii_word_byte(b) || b >= 0x80;
    let (bytes, mut may_ibid, mut may_supra, mut sure_supra) = (text.as_bytes(), false, false, false);
    for m in REF_FORM_AC.find_iter(bytes) {
        let (i, pat) = (m.start(), m.pattern().as_usize());
        match pat {
            0 | 1 if !may_ibid => {
                if (i == 0 || !is_word(bytes[i - 1])) && (i + 4 == bytes.len() || !is_word(bytes[i + 4])) {
                    return Some(crate::Form::Ibid);
                }
                may_ibid = true;
            }
            2 if !sure_supra => {
                may_supra = true;
                sure_supra = (i == 0 || !is_word(bytes[i - 1])) && (i + 5 == bytes.len() || !is_word(bytes[i + 5]));
            }
            _ if !sure_supra && !may_supra && supra_cue_matches(bytes, i, pat) => may_supra = true,
            _ => {}
        }
        if may_ibid && sure_supra { break; }
    }
    if may_ibid && IBID.is_match(text) { return Some(crate::Form::Ibid); }
    (sure_supra || (may_supra && SUPRA.is_match(text))).then_some(crate::Form::Supra)
}

pub(crate) fn note_digits(text: &str) -> impl Iterator<Item = &str> {
    REGISTRY_NOTE.captures_iter(text).map(|f| f.get(1).or_else(|| f.get(2)).expect("note group").as_str())
}

pub(crate) fn written_notes(text: &str) -> Vec<u64> {
    let b = text.as_bytes();
    if !b.iter().any(u8::is_ascii_digit) { return Vec::new(); }
    let sep = |c: u8| c.is_ascii_whitespace() || c == b'.' || c >= 0x80;
    let cue = (0..b.len()).any(|i| match b[i].to_ascii_lowercase() {
        b'n' => b.get(i + 1).is_some_and(|&n| sep(n)
            || (n.to_ascii_lowercase() == b'n' && b.get(i + 2).is_some_and(|&m| sep(m)))
            || b.get(i..i + 4).is_some_and(|w| w.eq_ignore_ascii_case(b"note"))),
        b'f' => b.get(i + 1).is_some_and(|n| n.to_ascii_lowercase() == b'n'),
        _ => false,
    });
    if !cue { return Vec::new(); }
    note_digits(text).map(|d| crate::text::decimal(d).and_then(|n| u64::try_from(n).ok()).unwrap_or(u64::MAX)).collect()
}

pub fn supra_hint(text: &str, aggressive: bool) -> String {
    let trim_h = |h: &str| crate::text::normalize_javascript_whitespace(
        h.trim_start_matches(|c: char| c.is_whitespace() || "([{\"'“”".contains(c))
            .trim_end_matches(|c: char| c.is_whitespace() || ")]}\"'“”".contains(c)),
    );
    if let Some(f) = SUPRA_HINT_START.captures(strip_signals(text)) { return trim_h(&f[1]); }
    if aggressive {
        if let Some(h) = SUPRA_HINT_ANY.captures(text).map(|f| trim_h(&f[1])).filter(|h| h.chars().any(|c| c.is_ascii_alphabetic())) {
            return h;
        }
    }
    String::new()
}

pub(crate) fn ibid_hint(text: &str) -> String {
    let s = strip_signals(text).trim_start();
    let Some(sep) = memchr::memchr2(b',', b';', s.as_bytes()).filter(|&i| s.as_bytes()[i] == b',') else { return String::new() };
    let left = s[..sep].trim_end();
    if left.is_empty() { return String::new(); }
    let after = s[sep + 1..].trim_start();
    let ab = after.as_bytes();
    let len = if ab.get(..4).is_some_and(|w| w.eq_ignore_ascii_case(b"ibid") || w.eq_ignore_ascii_case(b"idem")) { 4 }
        else if ab.get(..2).is_some_and(|w| w.eq_ignore_ascii_case(b"id")) { 2 } else { return String::new() };
    if after[len..].chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_') { return String::new(); }
    crate::text::normalize_javascript_whitespace(left)
}

pub(crate) fn provision_mentions(text: &str) -> Vec<(std::ops::Range<usize>, Option<String>)> {
    let b = text.as_bytes();
    let (mut i, mut hit) = (0, false);
    while i < b.len() {
        if !b[i].is_ascii_digit() { i += 1; continue; }
        let mut p = crate::text::skip_ws_bytes_back(b, i);
        if p > 0 && b[p - 1] == b'.' { p -= 1; }
        if p > 0 && matches!(b[p - 1], b's' | b'S' | b'n' | b'N' | b't' | b'T' | b'e' | b'E') {
            hit = true;
            break;
        }
        i += crate::text::count_digits(b, i, b.len());
    }
    if !hit { return Vec::new(); }
    BARE_PROVISION.captures_iter(text).filter_map(|f| {
        let whole = f.get(0)?;
        if text[..whole.start()].chars().next_back().is_some_and(|c| c.is_alphanumeric() || matches!(c, '’' | '\'' | '‘' | '-')) {
            return None;
        }
        let name = f.name("name").map(|n| n.as_str().trim().trim_end_matches([',', ';']).to_owned());
        Some((whole.range(), name.filter(|n| !n.is_empty())))
    }).collect()
}

/// Whether a part names a year, as a cited work does and plain prose seldom does.
pub(crate) fn names_year(text: &str) -> bool {
    let b = text.as_bytes();
    b.windows(4).enumerate().any(|(i, w)| crate::text::is_year_bytes(w)
        && (i == 0 || !b[i - 1].is_ascii_digit()) && b.get(i + 4).is_none_or(|c| !c.is_ascii_digit()))
}

pub fn fallback_hint(text: &str) -> String {
    let Some(f) = SUPRA.find(text) else { return String::new() };
    let p = strip_signals(text[..f.start()].trim()).trim_matches([' ', ',', ';', ':', '.']);
    p.chars().skip(p.chars().count().saturating_sub(80)).collect()
}

pub(crate) fn supra_position(text: &str) -> Option<usize> {
    let b = text.as_bytes();
    let may = REF_FORM_AC.find_iter(b).any(|m| m.pattern().as_usize() == 2 || supra_cue_matches(b, m.start(), m.pattern().as_usize()));
    may.then(|| SUPRA.find(text).map(|f| f.start())).flatten()
}

/// Own-scope pinpoints replace inherited fragments; bare supra removes it; bare ibid retains it.
pub fn reanchor_reference(origin_link: &str, text: &str) -> String {
    let link = origin_link.split(crate::text::python_whitespace).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    if link.is_empty() || link.eq_ignore_ascii_case("other") || !crate::text::contains_ascii_ci(&link, b"canlii.org") {
        return link;
    }
    let base = link.split('#').next().unwrap_or("").trim();
    let mut scopes = ANCHOR_SCOPE.split(text);
    let first = scopes.next().unwrap_or("");
    let scope = std::iter::once(first).chain(scopes).find(|s| REFERENCE.is_match(s)).unwrap_or(first);
    if crate::text::contains_ascii_ci(base, b"/doc/") {
        if let Some(pin) = ANCHOR_PARAGRAPH.captures(scope) { return format!("{base}#par{}", &pin[1]); }
    }
    if crate::text::contains_ascii_ci(base, b"/laws/") {
        if let Some(pin) = ANCHOR_PROVISION.captures(scope) {
            if let Some(num) = pin.name("section").or_else(|| pin.name("rule")).or_else(|| pin.name("article")) {
                return format!("{base}#sec{}", num.as_str());
            }
        }
    }
    if !IBID.is_match(text) && SUPRA.is_match(text) { base.to_owned() } else { link }
}

/// Strip McGill wording ("hereinafter …") and outer quotes around a short form.
pub(crate) fn clean_short_form(value: &str) -> String {
    SHORT_FORM_WORDING.replace_all(value, "")
        .trim_matches(|c: char| c.is_whitespace() || "\"'“”«»‹›‘’".contains(c)).to_owned()
}

fn tail_name(hint: &str) -> Option<String> {
    if hint.contains(['“', '”', '«', '»', '"', ':']) { return None; }
    let lead_in = |w: &str| crate::text::matches_ascii_ci(
        w.trim_matches(|c: char| !c.is_alphanumeric()), crate::text::word_list("short_form_lead_in"));
    let conn = |w: &str| w == "à" || w == "À" || crate::text::matches_ascii_ci(w, crate::text::word_list("short_form_connector"));
    let words: Vec<_> = hint.split_whitespace().collect();
    let mut start = words.len();
    while start > 0 {
        let w = words[start - 1];
        let first = w.trim_start_matches(|c: char| "([\"'“«".contains(c)).chars().next();
        if first.is_some_and(|c| c.is_uppercase() || c.is_numeric()) || conn(w) { start -= 1; } else { break; }
    }
    if start == 0 || start == words.len() { return None; }
    let mut tail = &words[start..];
    while tail.first().is_some_and(|w| lead_in(w) || conn(w)) { tail = &tail[1..]; }
    (!tail.is_empty()).then(|| tail.join(" ").trim_matches([',', ';', ':', '.', ' ']).to_owned())
        .filter(|t| !t.is_empty() && t.as_str() != hint)
}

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

pub(crate) fn ibid_names(prior: &str) -> Vec<String> {
    let signal_only = prior.rsplit_once(',').is_some_and(|(_, c)| !c.trim().is_empty() && strip_signals(c).trim().is_empty());
    let prior = prior.trim_end();
    if signal_only || prior.is_empty()
        || prior.ends_with([':', '(', '[', '.', ';', '"', '”', '’', '\'', ')', ']', '?', '!'])
        || has_prose_sentence_break(prior)
    { return Vec::new(); }
    clause_names(prior, None)
}

fn has_prose_sentence_break(prior: &str) -> bool {
    if prior.trim_start().starts_with('.')
        || [".” ", ".”", "?” ", "! ”", "?\""].iter().any(|m| prior.contains(m))
        || (prior.contains(['”', '"', '»'])
            && prior.rsplit(['”', '"', '»']).next().is_some_and(|a| a.chars().any(char::is_alphabetic)))
    { return true; }
    prior.match_indices('.').any(|(at, _)| {
        prior[at + 1..].chars().next().is_some_and(|c| matches!(c, ' ' | '\n' | '\r' | '\t' | '\u{00a0}'))
            && prior[..at].rsplit(|c: char| !c.is_alphabetic()).next().is_some_and(|w| w.chars().count() >= 3)
    })
}

fn clause_names(prior: &str, reader: Option<String>) -> Vec<String> {
    let mut hint = clause_name(prior);
    if hint.starts_with(char::is_uppercase) && hint.len() >= 5 && hint.split(' ').all(|w| w.trim_end_matches(',').len() == 1)
        && hint.bytes().filter(u8::is_ascii_lowercase).take(2).count() == 2
    {
        let mut name = String::with_capacity(hint.len());
        for w in hint.split(' ') {
            if !name.is_empty() && w.starts_with(char::is_uppercase) { name.push(' '); }
            name.push_str(w);
        }
        hint = name;
    }
    let tail = tail_name(&hint);
    let mut names = Vec::new();
    for n in [Some(hint), reader, tail].into_iter().flatten() {
        if !n.is_empty() && !names.contains(&n) { names.push(n); }
    }
    names
}

pub(crate) fn reading_hints(text: &str) -> Vec<String> {
    if let Some((f, reader)) = SUPRA.find(text).map(|f| (f, supra_hint(text, true))) {
        let prior = text[..f.start()].trim_end().trim_end_matches(['(', '[']).trim_end();
        let opens = text[f.start()..].starts_with(|c: char| c.is_uppercase());
        if !prior.is_empty() && !(opens && prior.ends_with(['.', '!', '?', '”', '"', ')', ']', '’', '»'])) {
            return clause_names(prior, Some(if reader.is_empty() { fallback_hint(text) } else { reader }));
        }
    }
    Vec::new()
}

/// Build the `legal-grammar` automata this module relies on now (`crate::warm`).
pub(crate) fn warm() {
    crate::warm_statics!(
        EXPLICIT_SKIP, EXPLICIT, CASE_CITE, ACT, PARTIES, REFERENCE, AUTHORS, AUTHOR_TOKEN, HINT, REGISTRY_NOTE,
        BRACKET_SKIP, SUPRA, SUPRA_HINT_START, SUPRA_HINT_ANY, BARE_PROVISION, HEREINAFTER, ANCHOR_PARAGRAPH,
        ANCHOR_PROVISION, ANCHOR_SCOPE, IBID, READING_SIGNAL, PUBLICATION_FACTS, SHORT_FORM_WORDING,
    );
}
