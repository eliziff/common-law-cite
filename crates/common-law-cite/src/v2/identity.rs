//! Zero-regex case party splitting and jurisdiction-parenthetical recognition for v2.

use crate::model::Parties;

#[inline]
pub(crate) fn is_jur_paren_text(inner: &str) -> bool { jur_from_paren(inner).is_some() }

#[inline]
pub(crate) fn jur_from_paren(inner: &str) -> Option<&'static str> {
    let mut buf = [0u8; 24];
    match crate::text::ascii_lower_buf(inner.trim().trim_end_matches('.'), &mut buf)? {
        "cth" | "austl" | "australia" | "nsw" | "n.s.w" | "vic" | "qld" | "wa" | "sa" | "tas" | "act" | "nt" => Some("au"),
        "uk" | "united kingdom" | "imp" | "england" | "eng" | "wales" => Some("uk"),
        "scotland" | "scot" => Some("uk-sc"),
        "ni" | "northern ireland" | "n ireland" | "nireland" => Some("uk-ni"),
        "ire" | "ireland" => Some("ie"),
        "nz" | "new zealand" => Some("nz"),
        "can" | "ca" | "canada" | "ab" | "alta" | "bc" | "mb" | "man" | "nb" | "nl" | "nfld"
        | "ns" | "nu" | "on" | "ont" | "ontario" | "pe" | "pei" | "qc" | "que" | "sk" | "sask" | "yt" => Some("ca"),
        "us" | "u.s" | "usa" => Some("us"),
        "hk" | "hong kong" => Some("hk"), "sg" | "sing" | "singapore" => Some("sg"), "my" | "malaysia" => Some("my"),
        "in" | "india" => Some("in"), "za" | "south africa" | "s afr" | "safr" => Some("za"),
        "ke" | "kenya" => Some("ke"), "ng" | "nigeria" => Some("ng"), "jam" | "jamaica" => Some("carib"), _ => None,
    }
}

#[inline]
fn dash_len_at(bytes: &[u8], at: usize) -> usize {
    if bytes.get(at) == Some(&b'-') { 1 }
    else if bytes.get(at..at + 3).is_some_and(|w| w[0] == 0xE2 && w[1] == 0x80 && matches!(w[2], 0x93 | 0x94)) { 3 }
    else { 0 }
}

#[inline]
fn has_party_after(style: &str, bytes: &[u8], mut pos: usize) -> bool {
    if !bytes.get(pos).is_some_and(u8::is_ascii_whitespace) { return false; }
    while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) { pos += 1; }
    style.get(pos..).and_then(|s| s.chars().next()).is_some_and(|c| c.is_uppercase() || c.is_numeric())
}

/// Zero-allocation case party slice splitter (`R v Jordan` -> `Some(("R", "Jordan"))`).
pub(crate) fn extract_party_slices(style: &str) -> Option<(&str, &str)> {
    let trimmed = style.trim();
    if crate::text::starts_ascii_ci(trimmed, &["re ", "reference re", "renvoi", "in re ", "in the matter of", "ex parte", "ex p "])
        || crate::text::ends_ascii_ci(trimmed, &["(re)", "(renvoi)"]) { return None; }
    let bytes = style.as_bytes();
    let mut found: Option<(usize, usize, bool)> = None; // (v_start, v_end, is_primary_v)
    for i in 1..bytes.len() {
        let (b, prev_ws) = (bytes[i], bytes[i - 1].is_ascii_whitespace());
        let dash_before = (dash_len_at(bytes, i - 1) == 1).then_some(i - 1)
            .or_else(|| (i >= 3 && dash_len_at(bytes, i - 3) == 3).then(|| i - 3));
        if matches!(b, b'v' | b'V' | b'c' | b'C') && (prev_ws || dash_before.is_some()) {
            let is_primary = matches!(b, b'v' | b'V');
            let is_upper_initial = matches!(b, b'V' | b'C') && bytes.get(i + 1) == Some(&b'.');
            let mut end = i + 1;
            if is_primary {
                if bytes.get(i..i + 6).is_some_and(|w| w.eq_ignore_ascii_case(b"versus")) { end = i + 6; }
                else if bytes.get(i..i + 3).is_some_and(|w| w.eq_ignore_ascii_case(b"vrs")) { end = i + 3; }
                else if bytes.get(end).is_some_and(|&x| matches!(x, b's' | b'S')) { end += 1; }
            }
            if bytes.get(end) == Some(&b'.') { end += 1; }
            if found.is_some_and(|(_, _, prev_p)| prev_p && (!is_primary || is_upper_initial)) { continue; }
            if let Some(d_start) = dash_before {
                let dlen = dash_len_at(bytes, end);
                if dlen > 0 && d_start > 0 && bytes[d_start - 1].is_ascii_whitespace() && has_party_after(style, bytes, end + dlen) {
                    found = Some((d_start, end + dlen, is_primary));
                }
            } else if has_party_after(style, bytes, end) { found = Some((i, end, is_primary)); }
        } else if prev_ws && bytes.get(i..i + 3).is_some_and(|w| w.eq_ignore_ascii_case(b"lwn")) {
            let end = i + 3 + usize::from(bytes.get(i + 3) == Some(&b'.'));
            if has_party_after(style, bytes, end) { found = Some((i, end, true)); }
        }
    }
    let (v_start, v_end, _) = found?;
    fn trim_p(s: &str) -> &str { s.trim_matches(|c: char| crate::text::javascript_whitespace(c) || c == ',') }
    let plaintiff = trim_p(&style[..v_start]);
    let mut def = trim_p(&style[v_end..]);
    if let Some(body) = def.strip_suffix(')') {
        if let Some(open) = body.rfind('(') {
            let inner = &body[open + 1..];
            let has_date = inner.as_bytes().windows(4).any(crate::text::is_year_bytes)
                || inner.as_bytes().windows(5).any(|w| w[0].is_ascii_digit() && w[1] == b'/' && w[2].is_ascii_digit());
            if open > 0 && has_date && !inner.contains('(') { def = trim_p(&body[..open]); }
        }
    }
    for is_page in [true, false] {
        if let Some(cpos) = def.rfind(',') {
            let tail = def[cpos + 1..].trim();
            let strip = if is_page {
                crate::text::starts_ascii_ci(tail, &["p.", "pp."]) && tail.bytes().any(|b| b.is_ascii_digit())
            } else {
                crate::text::starts_ascii_ci(tail, &["no."])
                    || (tail.as_bytes().first().is_some_and(u8::is_ascii_digit) && (tail.contains('-') || tail.contains('\u{2013}')))
            };
            if strip && cpos > 0 { def = trim_p(&def[..cpos]); }
        }
    }
    (!plaintiff.is_empty() && !def.is_empty()).then_some((plaintiff, def))
}

/// Zero-regex case party splitter (`R v Jordan`, `Brown v. Board of Education`, `Esquire, Inc. (S.D.N.Y. 1973)`).
pub(crate) fn extract_parties(style: &str) -> Option<Parties> {
    let (p, d) = extract_party_slices(style)?;
    Some(Parties { plaintiff: Some(p.to_owned()), defendant: Some(d.to_owned()) })
}

/// Explicit national/subnational jurisdiction tag in a legislative title (NEVER includes EC/EU).
pub(crate) fn explicit_title_jur(title: &str) -> Option<&'static str> {
    const PFX: &[(&str, &str)] = &[
        ("australia", "au"), ("bangladesh", "bd"), ("ghana", "gh"), ("kenya", "ke"),
        ("malaysia", "my"), ("malawi", "mw"), ("nigeria", "ng"), ("nepal", "np"),
        ("pakistan", "pk"), ("philippine", "ph"), ("rwanda", "rw"), ("singapore", "sg"),
        ("tanzania", "tz"), ("uganda", "ug"), ("zimbabwe", "zw"),
    ];
    const EQ: &[(&str, &str)] = &[
        ("alberta", "ca-ab"), ("american", "us"), ("botswana", "bw"), ("british", "uk"),
        ("canada", "ca"), ("canadian", "ca"), ("chinese", "cn"), ("dutch", "nl"),
        ("english", "uk"), ("french", "fr"), ("german", "de"), ("india", "in"),
        ("irish", "ie"), ("ireland", "ie"), ("italian", "it"), ("ontario", "ca-on"),
        ("quebec", "ca-qc"), ("qu\u{00e9}bec", "ca-qc"), ("scottish", "uk-sc"), ("spanish", "es"),
        ("uk", "uk"), ("u.k.", "uk"), ("u.k", "uk"), ("us", "us"), ("usa", "us"),
        ("u.s.", "us"), ("u.s.a.", "us"),
    ];
    const BI: &[(&str, &str, &str)] = &[
        ("hong", "kong", "hk"), ("indian", "constitution", "in"), ("indian", "penal", "in"),
        ("united", "kingdom", "uk"), ("sri", "lanka", "lk"), ("united", "states", "us"),
        ("new", "zealand", "nz"), ("south", "africa", "za"), ("south", "african", "za"),
    ];
    let mut prev = "";
    for w in title.split(|ch: char| !ch.is_alphabetic() && ch != '.').filter(|w| !w.is_empty()) {
        if let Some(&(_, c)) = PFX.iter().find(|&&(p, _)| w.len() >= p.len() && w.as_bytes()[..p.len()].eq_ignore_ascii_case(p.as_bytes())) { return Some(c); }
        if let Some(&(_, c)) = EQ.iter().find(|&&(m, _)| w.eq_ignore_ascii_case(m)) {
            if c == "us" && w.eq_ignore_ascii_case("american")
                && (crate::text::matches_ascii_ci(prev, &["inter", "north", "south", "central", "latin", "pan", "native", "african"])
                    || crate::text::contains_any_ascii_ci(title, &[b"convention", b"declaration", b"charter", b"treaty", b"organization of american"]))
            { prev = w; continue; }
            return Some(c);
        }
        if !prev.is_empty() {
            if let Some(&(_, _, c)) = BI.iter().find(|&&(a, b, _)| prev.eq_ignore_ascii_case(a) && w.eq_ignore_ascii_case(b)) { return Some(c); }
        }
        prev = w;
    }
    None
}

#[inline]
pub(crate) fn title_is_foreign_for_doc(title: &str, doc_jur: Option<&str>) -> bool {
    let (Some(tj), Some(dj)) = (explicit_title_jur(title), doc_jur) else { return false };
    let dc = dj.split(':').next().unwrap_or(dj);
    if tj.contains('-') { !dc.eq_ignore_ascii_case(tj) } else { !dc.split('-').next().unwrap_or(dc).eq_ignore_ascii_case(tj) }
}

/// Canonical jurisdiction code for a normalized jurisdiction token/phrase (used by cluster title stripping).
pub(crate) fn canonical_jur_id(raw: &str) -> Option<&'static str> {
    const JUR_CANON: &[(&[&str], &str)] = &[
        (&["nsw", "new south wale", "new south wales"], "au-nsw"), (&["vic", "victoria", "victorian"], "au-vic"),
        (&["qld", "queensland"], "au-qld"), (&["wa", "western australia"], "au-wa"), (&["tas", "tasmania"], "au-tas"),
        (&["act", "australian capital territory"], "au-act"), (&["nt", "northern territory"], "au-nt"),
        (&["cth", "commonwealth", "australia", "australian"], "au"), (&["uk", "united kingdom", "england", "english", "british", "great britain"], "uk"),
        (&["us", "usa", "united state", "united states", "american"], "us"), (&["nz", "new zealand"], "nz"),
        (&["hk", "hong kong"], "hk"), (&["za", "south africa", "south african"], "za"), (&["sg", "singapore", "singaporean"], "sg"),
        (&["ca", "canada", "canadian"], "ca"), (&["ie", "ireland", "irish"], "ie"), (&["in", "india", "indian"], "in"),
        (&["my", "malaysia", "malaysian"], "my"), (&["ng", "nigeria", "nigerian"], "ng"), (&["ke", "kenya", "kenyan"], "ke"),
        (&["bd", "bangladesh", "bangladeshi"], "bd"), (&["pk", "pakistan", "pakistani"], "pk"),
    ];
    JUR_CANON.iter().find_map(|&(ks, v)| crate::text::matches_ascii_ci(raw, ks).then_some(v))
}
