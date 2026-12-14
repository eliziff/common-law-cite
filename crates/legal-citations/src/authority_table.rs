//! Document-wide authority alias table shared by short-form discovery and resolution.

use crate::model::{Authority, Citation, Form};
use crate::short_forms::{clean_short_form, statute_acronym};
use crate::source::SourcePart;
use crate::{metadata, source, NoteRange};
use legal_text::fold;
use std::collections::{HashMap, HashSet};

pub(crate) struct AliasDef {
    pub after: usize,
    pub authority: Option<Authority>,
    pub distinctive: bool,
    pub explicit_instrument: Option<usize>,
    conflict: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct AliasBinding {
    pub after: usize,
    pub citation_index: usize,
    pub authority_kind: Authority,
    pub explicit: bool,
    pub ambiguous: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AliasLookup {
    Unique(usize),
    Ambiguous,
    None,
}

pub(crate) struct AuthorityTable {
    definitions: Vec<(String, AliasDef)>,
    by_alias: HashMap<String, Vec<AliasBinding>>,
}

impl AuthorityTable {
    pub(crate) fn build(citations: &[Citation], parts: &[SourcePart], notes: &[NoteRange]) -> Self {
        let notes_sorted = notes.windows(2).all(|w| w[0].start <= w[1].start);
        let earlier_anchor = |offset: usize| -> usize {
            let found = if notes.is_empty() {
                None
            } else if notes_sorted {
                let idx = notes.partition_point(|n| n.start <= offset);
                idx.checked_sub(1).and_then(|i| (offset <= notes[i].end).then_some(&notes[i]))
            } else {
                notes.iter().find(|n| n.start <= offset && offset <= n.end)
            };
            found.and_then(|n| n.anchor).map_or(offset, |a| offset.min(a))
        };

        let mut defined_map: HashMap<String, AliasDef> = HashMap::new();
        let mut by_alias: HashMap<String, Vec<AliasBinding>> = HashMap::new();

        let mut record_defined = |raw: &str, after: usize, explicit: bool, authority: Option<Authority>| {
            let Some(short) = normalize_discoverable_alias(raw, explicit, authority) else { return };
            let distinctive = explicit && short.contains(char::is_whitespace) && short.chars().count() >= 7;
            let def = defined_map.entry(short).or_insert(AliasDef {
                after, authority, distinctive, explicit_instrument: None, conflict: false,
            });
            def.after = def.after.min(after);
            def.distinctive |= distinctive;
            if explicit && authority.is_some_and(Authority::is_legislation) {
                def.explicit_instrument = Some(def.explicit_instrument.map_or(after, |s| s.min(after)));
            }
            match (def.authority, authority) {
                (Some(prev), Some(curr)) if prev != curr => { def.authority = None; def.conflict = true; }
                (None, Some(curr)) if !def.conflict => def.authority = Some(curr),
                _ => {}
            }
        };

        let mut record_binding = |raw: &str, binding: AliasBinding| {
            let key = alias_key(&clean_short_form(raw));
            if !key.is_empty() && !matches!(key.as_str(), "supra" | "infra" | "ibid" | "idem" | "id" | "above" | "below") {
                by_alias.entry(key).or_default().push(binding);
            }
        };

        for part in parts.iter().filter(|p| metadata::explicit_short_form_label(&p.text).is_some()) {
            if part.text.contains(clean_short_form(&part.fields.short_form).as_str()) {
                let cite = citations.iter().find(|c| c.form == Form::Full && part.start <= c.span.start && c.span.end <= part.end);
                let auth = cite.map(|c| c.authority).or_else(|| source::kind_authority(&part.fields.kind));
                let after = earlier_anchor(part.end);
                record_defined(&part.fields.short_form, after, false, auth);
                if let Some(c) = cite.filter(|c| c.explicit_short_name.is_none()) {
                    record_binding(&part.fields.short_form, AliasBinding {
                        after, citation_index: c.index, authority_kind: c.authority, explicit: false, ambiguous: c.is_ambiguous(),
                    });
                }
            }
        }

        let mut statute_bases: HashMap<String, (HashSet<String>, usize, Authority, Vec<AliasBinding>)> = HashMap::new();
        let mut statute_acronyms: HashMap<String, (HashSet<String>, usize, Authority, Vec<AliasBinding>)> = HashMap::new();

        for c in citations.iter().filter(|c| c.form == Form::Full) {
            let after = earlier_anchor(c.full_span.end);
            if let Some(short) = c.explicit_short_name.as_deref() {
                record_defined(short, after, !c.is_ambiguous(), Some(c.authority));
                record_binding(short, AliasBinding {
                    after, citation_index: c.index, authority_kind: c.authority, explicit: true, ambiguous: c.is_ambiguous(),
                });
            }
            if !c.authority.is_legislation() { continue; }
            let raw_title = c.style.as_ref().map(|s| s.text.as_str()).unwrap_or(&c.span.text).trim();
            let mut stripped = raw_title;
            if let Some(idx) = stripped.rfind('(').filter(|&i| i > 0 && stripped.ends_with(')')) {
                let inside = &stripped[idx + 1..stripped.len() - 1];
                if inside.len() <= 12 && !inside.chars().any(|ch| ch.is_ascii_digit()) {
                    stripped = stripped[..idx].trim_end();
                }
            }
            let bytes = stripped.as_bytes();
            let trailing_year = (bytes.len() >= 6 && bytes[bytes.len() - 4..].iter().all(u8::is_ascii_digit)
                && matches!(&bytes[bytes.len() - 4..bytes.len() - 2], b"16" | b"17" | b"18" | b"19" | b"20")
                && stripped[..stripped.len() - 4].ends_with(|ch: char| ch.is_ascii_whitespace() || ch == ','))
                .then(|| &stripped[stripped.len() - 4..]);
            let mut head = if trailing_year.is_some() {
                let mut h = stripped[..stripped.len() - 4].trim_end_matches(|ch: char| ch.is_ascii_whitespace() || ch == ',');
                if let Some(idx) = h.rfind(" of") {
                    let trimmed = h[..idx].trim_end_matches(|ch: char| ch.is_ascii_digit()).trim_end();
                    if trimmed.len() < idx && (trimmed.ends_with("Act") || trimmed.ends_with("No.") || trimmed.ends_with("No")) {
                        h = trimmed.trim_end_matches(|ch: char| ch == '.' || ch.is_ascii_whitespace()).strip_suffix("No").unwrap_or(trimmed).trim_end();
                    }
                }
                h
            } else { stripped };
            head = crate::text::without_article(head);
            let valid_kind = matches!(head.split_whitespace().last(),
                Some("Act" | "Acts" | "Code" | "Codes" | "Law" | "Rules" | "Regulations" | "Charter" | "Convention" | "Treaty" | "Protocol" | "Ordinance"));
            let binding = AliasBinding { after, citation_index: c.index, authority_kind: c.authority, explicit: false, ambiguous: c.is_ambiguous() };
            if let Some(year) = trailing_year.filter(|_| valid_kind && head.split_whitespace().count() >= 2 && head.starts_with(|ch: char| ch.is_ascii_uppercase())) {
                let e = statute_bases.entry(head.to_owned()).or_insert_with(|| (HashSet::new(), after, c.authority, Vec::new()));
                e.0.insert(format!("{head}:{year}").to_ascii_lowercase());
                e.1 = e.1.min(after);
                e.3.push(binding.clone());
            }
            if valid_kind && c.explicit_short_name.is_none() && head.starts_with(|ch: char| ch.is_ascii_uppercase()) {
                if let Some(acr) = statute_acronym(head).filter(|a| a.is_ascii() && (2..=6).contains(&a.len()) && !crate::find::is_non_statute_acronym(a)) {
                    let year_opt = trailing_year.or(c.fields.year.as_deref());
                    let title_key = year_opt.map_or_else(|| head.to_ascii_lowercase(), |y| format!("{head}:{y}").to_ascii_lowercase());
                    for key in std::iter::once(acr.clone()).chain(year_opt.map(|y| format!("{acr} {y}"))) {
                        let e = statute_acronyms.entry(key).or_insert_with(|| (HashSet::new(), after, c.authority, Vec::new()));
                        e.0.insert(title_key.clone());
                        e.1 = e.1.min(after);
                        e.3.push(binding.clone());
                    }
                }
            }
        }

        for (base, (variants, after, auth, bindings)) in statute_bases.into_iter().chain(statute_acronyms) {
            if variants.len() == 1 {
                record_defined(&base, after, false, Some(auth));
                for b in bindings { record_binding(&base, b); }
            }
        }

        let mut definitions: Vec<_> = defined_map.into_iter().collect();
        definitions.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
        Self { definitions, by_alias }
    }

    pub(crate) fn definitions(&self) -> &[(String, AliasDef)] { &self.definitions }

    pub(crate) fn resolve_alias_with(
        &self, name: &str, at: usize, legislation_only: bool, explicit_only: bool,
        allow: impl Fn(&AliasBinding) -> Option<(usize, bool)>,
    ) -> AliasLookup {
        let Some(bindings) = self.by_alias.get(&alias_key(name.trim())) else { return AliasLookup::None };
        let (mut chosen, mut ambiguous) = (None, false);
        for b in bindings {
            if b.after > at || (legislation_only && !b.authority_kind.is_legislation()) || (explicit_only && !b.explicit) { continue; }
            let Some((auth, is_ambig)) = allow(b) else { continue };
            ambiguous |= is_ambig;
            match chosen {
                None => chosen = Some(auth),
                Some(prev) if prev != auth => return AliasLookup::Ambiguous,
                Some(_) => {}
            }
        }
        if ambiguous { AliasLookup::Ambiguous } else { chosen.map_or(AliasLookup::None, AliasLookup::Unique) }
    }
}

fn alias_key(raw: &str) -> String {
    let s = crate::text::without_article(raw.trim());
    let low = s.to_ascii_lowercase();
    let rest = if let Some(r) = ["la ", "le ", "les "].iter().find_map(|p| low.strip_prefix(p).map(|_| &s[p.len()..])) {
        r.trim_start()
    } else if low.starts_with("l'") {
        s[2..].trim_start()
    } else if let Some(after) = s.strip_prefix("l\u{2019}").or_else(|| s.strip_prefix("L\u{2019}")) {
        after.trim_start()
    } else { s };
    fold(rest)
}

fn normalize_discoverable_alias(raw: &str, explicit: bool, authority: Option<Authority>) -> Option<String> {
    let mut short = clean_short_form(raw);
    let instrument = explicit && authority.is_some_and(Authority::is_legislation);
    if instrument {
        let name = crate::text::without_article(&short);
        if name.bytes().all(|b| b.is_ascii_uppercase()) { short.drain(..short.len() - name.len()); }
    }
    let lower = short.to_ascii_lowercase();
    let single_word = !short.contains(char::is_whitespace);
    let last_word = lower.split_whitespace().last().unwrap_or("");
    let excluded = short.is_empty()
        || (!instrument && crate::find::is_non_statute_acronym(&short.to_ascii_uppercase()))
        || matches!(lower.as_str(), "supra" | "infra" | "ibid" | "idem" | "id" | "above" | "below")
        || (single_word && matches!(last_word, "law" | "act" | "akta" | "code" | "rule" | "rules" | "order"
            | "orders" | "case" | "cases" | "court" | "state" | "commission" | "council" | "government" | "tribunal"))
        || matches!(last_word, "proceeding" | "proceedings" | "amendment" | "amendments" | "application"
            | "applications" | "litigation" | "dispute" | "hearing" | "trial" | "referendum");
    (!excluded).then_some(short)
}

pub(crate) fn has_disqualifying_case_word(name: &str) -> bool {
    const DISQUALIFYING: &[&str] = &[
        "justice", "chief", "judge", "judges", "justices", "lord", "lady", "sir", "madam", "dr", "prof",
        "plaintiff", "plaintiffs", "defendant", "defendants", "appellant", "appellants", "respondent", "respondents",
        "applicant", "applicants", "claimant", "claimants", "intervener", "interveners", "crown", "court", "courts",
        "tribunal", "tribunals", "board", "panel", "commission", "committee", "government", "minister", "parliament",
        "majority", "dissent", "note", "notes", "footnote", "footnotes", "section", "sections", "article", "articles",
        "chapter", "part", "table", "figure", "appendix", "schedule", "page", "pages", "para", "paras", "paragraph",
        "rule", "order", "report", "act", "code", "statute", "regulation", "regulations", "charter", "constitution",
        "convention", "treaty", "directive", "ordinance", "bylaw", "protocol", "agreement", "contract", "bill",
        "notice", "motion", "affidavit", "affidavits", "aeic", "brief", "exhibit", "record", "transcript", "evidence",
        "trial", "appeal", "review", "summary", "discussion", "submission", "submissions", "defence", "defense",
        "reply", "statement", "analysis", "introduction", "conclusion", "background", "facts", "issue", "issues",
        "reasons", "holding", "decision", "judgment", "ibid", "id", "supra", "infra", "above", "below", "op",
    ];
    name.split_whitespace().any(|raw| {
        let w = raw.trim_matches(|c: char| !c.is_alphabetic());
        DISQUALIFYING.iter().any(|d| w.eq_ignore_ascii_case(d))
    })
}

/// Case and legislation short-name spellings later text can refer back to: explicit short forms,
/// styles, dotted/undotted Crown forms, stripped corporate suffixes, and party names.
pub(crate) fn case_reference_names(citation: &Citation) -> Vec<String> {
    let mut names = Vec::new();
    for name in crate::resolve::candidate_names(citation) {
        if name.chars().count() < 3
            || !name.chars().next().is_some_and(char::is_uppercase)
            || crate::find::generic_party(&name)
        {
            continue;
        }
        if let Some(rest) = name.strip_prefix("R. v. ").or_else(|| name.strip_prefix("R v ")) {
            names.extend([format!("R v {rest}"), format!("R. v. {rest}")]);
        } else if let Some(rest) = name.strip_prefix("R. c. ").or_else(|| name.strip_prefix("R c ")) {
            names.extend([format!("R c {rest}"), format!("R. c. {rest}")]);
        }
        if citation.authority == Authority::Case {
            let push_clean = |raw: &str, min_chars: usize, out: &mut Vec<String>| {
                let s = raw.trim();
                let ok = (s.split_whitespace().count() >= 2 || s.chars().count() >= min_chars)
                    && s.chars().next().is_some_and(char::is_uppercase)
                    && !crate::find::generic_party(s)
                    && !has_disqualifying_case_word(s);
                if ok { out.push(s.to_owned()); }
            };
            if let Some(stripped) = [" Limited", " Ltd.", " Ltd", " Inc.", " Inc", " Corp.", " Corp", " LLP", " LLC", " PLC", " Co."]
                .iter().find_map(|sfx| name.strip_suffix(sfx))
            {
                push_clean(stripped.trim_end_matches([',', ' ']), 6, &mut names);
            }
            if let Some(rest) = name.strip_prefix("In re ").or_else(|| name.strip_prefix("In Re ")).or_else(|| name.strip_prefix("Re ")) {
                push_clean(rest, 3, &mut names);
            }
        }
        names.push(name);
    }
    names
}
