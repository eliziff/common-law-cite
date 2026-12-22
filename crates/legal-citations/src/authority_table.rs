//! Document-wide authority alias table shared by short-form discovery and resolution.

use crate::model::{Authority, Citation, Form};
use crate::resolve::{
    for_each_candidate_name, is_generic_leg_noun, is_leg_amendment,
    is_valid_leg_head, leg_alias_key, strip_leg_title,
};
use crate::short_forms::{clean_short_form, statute_acronym};
use crate::source::SourcePart;
use crate::{metadata, source, NoteRange};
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
pub(crate) enum AliasLookup { Unique(usize), Ambiguous, None }

pub(crate) struct AuthorityTable {
    definitions: Vec<(String, AliasDef)>,
    by_alias: HashMap<String, Vec<AliasBinding>>,
}

impl AuthorityTable {
    pub(crate) fn build(citations: &[Citation], parts: &[SourcePart], notes: &[NoteRange]) -> Self {
        let sorted = notes.windows(2).all(|w| w[0].start <= w[1].start);
        let earlier = |off: usize| -> usize {
            let n = if notes.is_empty() { None } else if sorted {
                notes.partition_point(|n| n.start <= off).checked_sub(1).and_then(|i| (off <= notes[i].end).then_some(&notes[i]))
            } else { notes.iter().find(|n| n.start <= off && off <= n.end) };
            n.and_then(|n| n.anchor).map_or(off, |a| off.min(a))
        };
        let (mut defs, mut by_alias) = (HashMap::<String, AliasDef>::new(), HashMap::<String, Vec<AliasBinding>>::new());
        let mut add_def = |raw: &str, after: usize, explicit: bool, authority: Option<Authority>| {
            let Some(short) = normalize_alias(raw, explicit, authority) else { return };
            let dist = explicit && short.contains(char::is_whitespace) && short.chars().count() >= 7;
            let d = defs.entry(short).or_insert(AliasDef {
                after, authority, distinctive: dist, explicit_instrument: None, conflict: false,
            });
            d.after = d.after.min(after);
            d.distinctive |= dist;
            if explicit && authority.is_some_and(Authority::is_legislation) {
                d.explicit_instrument = Some(d.explicit_instrument.map_or(after, |s| s.min(after)));
            }
            match (d.authority, authority) {
                (Some(p), Some(c)) if p != c => {
                    d.authority = None;
                    d.conflict = true;
                }
                (None, Some(c)) if !d.conflict => d.authority = Some(c),
                _ => {}
            }
        };
        let mut add_bind = |raw: &str, b: AliasBinding| {
            let key = leg_alias_key(&clean_short_form(raw));
            if !key.is_empty() && !crate::text::in_word_list("backref_skip_words", &key) {
                by_alias.entry(key).or_default().push(b);
            }
        };
        for p in parts.iter().filter(|p| {
            p.text.as_bytes().contains(&b'[') && metadata::explicit_short_form_label(&p.text).is_some()
        }) {
            if !p.text.contains(clean_short_form(&p.fields.short_form).as_str()) { continue; }
            let cite = citations.iter().find(|c| c.form == Form::Full && p.start <= c.span.start && c.span.end <= p.end);
            let after = earlier(p.end);
            let auth = cite.map(|c| c.authority).or_else(|| source::kind_authority(&p.fields.kind));
            add_def(&p.fields.short_form, after, false, auth);
            if let Some(c) = cite.filter(|c| c.explicit_short_name.is_none()) {
                add_bind(&p.fields.short_form, AliasBinding {
                    after, citation_index: c.index, authority_kind: c.authority, explicit: false, ambiguous: c.is_ambiguous(),
                });
            }
        }
        let mut inferred: HashMap<String, (HashSet<String>, usize, Authority, Vec<AliasBinding>)> = HashMap::new();
        let mut push_inf = |key: String, var: String, after: usize, auth: Authority, b: AliasBinding| {
            let e = inferred.entry(key).or_insert_with(|| (HashSet::new(), after, auth, Vec::new()));
            e.0.insert(var);
            e.1 = e.1.min(after);
            e.3.push(b);
        };
        for c in citations.iter().filter(|c| c.form == Form::Full || (c.form == Form::Reference
            && c.authority.is_legislation() && c.explicit_short_name.is_some()
            && c.style.as_ref().is_some_and(|s| !is_generic_leg_noun(&s.text))))
        {
            let after = earlier(c.full_span.end);
            let bind = |explicit| AliasBinding {
                after, citation_index: c.index, authority_kind: c.authority, explicit, ambiguous: c.is_ambiguous(),
            };
            if let Some(short) = c.explicit_short_name.as_deref() {
                add_def(short, after, !c.is_ambiguous(), Some(c.authority));
                add_bind(short, bind(true));
            }
            if c.form != Form::Full || !c.authority.is_legislation() { continue; }
            let raw = c.style.as_ref().map(|s| s.text.as_str()).unwrap_or(&c.span.text).trim();
            if is_leg_amendment(raw) { continue; }
            let (head, trail_yr) = strip_leg_title(raw);
            if !is_valid_leg_head(head) { continue; }
            let binding = bind(false);
            if head.split_whitespace().count() >= 2 {
                let var = trail_yr.map(|y| format!("{head}:{y}").to_ascii_lowercase()).or_else(|| {
                    (c.key.is_some() || c.fields.chapter.is_some() || c.fields.number.is_some())
                        .then(|| c.key.as_deref().unwrap_or(&c.span.text).to_ascii_lowercase())
                });
                if let Some(v) = var { push_inf(head.to_owned(), v, after, c.authority, binding.clone()); }
            }
            if c.explicit_short_name.is_none() {
                if let Some(acr) = statute_acronym(head)
                    .filter(|a| a.is_ascii() && (2..=6).contains(&a.len()) && !crate::find::is_non_statute_acronym(a))
                {
                    let yr = trail_yr.or(c.fields.year.as_deref());
                    let tkey = yr.map_or_else(|| head.to_ascii_lowercase(), |y| format!("{head}:{y}").to_ascii_lowercase());
                    for key in std::iter::once(acr.clone()).chain(yr.map(|y| format!("{acr} {y}"))) {
                        push_inf(key, tkey.clone(), after, c.authority, binding.clone());
                    }
                }
            }
        }
        for (base, (vars, after, auth, binds)) in inferred {
            if vars.len() == 1 {
                add_def(&base, after, false, Some(auth));
                for b in binds { add_bind(&base, b); }
            }
        }
        let mut definitions: Vec<_> = defs.into_iter().collect();
        definitions.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
        Self { definitions, by_alias }
    }

    pub(crate) fn definitions(&self) -> &[(String, AliasDef)] { &self.definitions }

    pub(crate) fn resolve_alias_with(
        &self, name: &str, at: usize, leg_only: bool, explicit_only: bool,
        allow: impl Fn(&AliasBinding) -> Option<(usize, bool)>,
    ) -> AliasLookup {
        let Some(binds) = self.by_alias.get(&leg_alias_key(name.trim())) else { return AliasLookup::None };
        let (mut chosen, mut ambig) = (None, false);
        for b in binds {
            if b.after > at || (leg_only && !b.authority_kind.is_legislation()) || (explicit_only && !b.explicit) {
                continue;
            }
            let Some((auth, is_ambig)) = allow(b) else { continue };
            ambig |= is_ambig;
            if *chosen.get_or_insert(auth) != auth { return AliasLookup::Ambiguous; }
        }
        if ambig { AliasLookup::Ambiguous } else { chosen.map_or(AliasLookup::None, AliasLookup::Unique) }
    }
}

fn normalize_alias(raw: &str, explicit: bool, authority: Option<Authority>) -> Option<String> {
    let mut short = clean_short_form(raw);
    let inst = explicit && authority.is_some_and(Authority::is_legislation);
    if inst {
        let name = crate::text::without_article(&short);
        if name.bytes().all(|b| b.is_ascii_uppercase()) { short.drain(..short.len() - name.len()); }
    }
    let lower = short.to_ascii_lowercase();
    let last = lower.split_whitespace().last().unwrap_or("");
    let excluded = short.is_empty() || (!inst && crate::find::is_non_statute_acronym(&short.to_ascii_uppercase()))
        || crate::text::in_word_list("backref_skip_words", &lower)
        || (!short.contains(char::is_whitespace) && crate::text::in_word_list("auth_excluded_single", last))
        || crate::text::in_word_list("auth_excluded_last", last);
    (!excluded).then_some(short)
}

pub(crate) fn has_disqualifying_case_word(name: &str) -> bool {
    let mut buf = [0u8; 12];
    name.split_whitespace().any(|raw| {
        let b = raw.trim_matches(|c: char| !c.is_alphabetic()).as_bytes();
        if !b.is_ascii() || !(2..=12).contains(&b.len()) { return false; }
        for (dst, &src) in buf[..b.len()].iter_mut().zip(b) { *dst = src.to_ascii_lowercase(); }
        std::str::from_utf8(&buf[..b.len()]).is_ok_and(|w| crate::text::in_word_list("disqualifying_case_words", w))
    })
}

fn starts_upper(s: &str) -> bool { s.chars().next().is_some_and(char::is_uppercase) }

/// Case and legislation short-name spellings later text can refer back to.
pub(crate) fn push_case_reference_names(citation: &Citation, mut emit: impl FnMut(String)) {
    let ok = |s: &str| starts_upper(s) && s.len() >= 3 && (s.len() >= 9 || s.chars().count() >= 3) && !crate::find::generic_party(s);
    let emit_name = |name: String, emit: &mut dyn FnMut(String)| {
        if !ok(&name) { return; }
        for (plain, dotted, rest) in [
            ("R v ", "R. v. ", name.strip_prefix("R. v. ").or_else(|| name.strip_prefix("R v "))),
            ("R c ", "R. c. ", name.strip_prefix("R. c. ").or_else(|| name.strip_prefix("R c "))),
        ] {
            if let Some(r) = rest { emit(format!("{plain}{r}")); emit(format!("{dotted}{r}")); }
        }
        if citation.authority == Authority::Case {
            let mut push_clean = |raw: &str, min_chars: usize| {
                let s = raw.trim();
                let enough = s.split_whitespace().count() >= 2
                    || s.len() >= min_chars * 3
                    || s.chars().count() >= min_chars;
                if starts_upper(s) && enough && !crate::find::generic_party(s) && !has_disqualifying_case_word(s) {
                    emit(s.to_owned());
                }
            };
            const SFX: &[&str] = &[
                " Limited", " Ltd.", " Ltd", " Inc.", " Inc", " Corp.", " Corp", " LLP", " LLC", " PLC", " Co.",
            ];
            if let Some(stripped) = SFX.iter().find_map(|sfx| name.strip_suffix(sfx)) {
                push_clean(stripped.trim_end_matches([',', ' ']), 6);
            }
            let re_rest = name.strip_prefix("In re ")
                .or_else(|| name.strip_prefix("In Re "))
                .or_else(|| name.strip_prefix("Re "));
            if let Some(r) = re_rest {
                push_clean(r, 3);
            }
        }
        emit(name);
    };
    let mut emitted_any = false;
    let direct = for_each_candidate_name(citation, |name, is_inf| {
        emitted_any |= is_inf;
        if is_inf || ok(&name) { emit_name(name.into_owned(), &mut emit); }
    });
    if direct == 0 && !emitted_any && ok(&citation.full_span.text) { emit_name(citation.full_span.text.clone(), &mut emit); }
}
