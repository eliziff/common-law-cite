//! An offline check of what can be read from an explicit attribution.
//! This neither attaches a credit to a source nor supplies labels to the grader.
use super::corpus::{jurisdiction_files, read_jsonl, sha256_hex};
use super::types::{AuthorityType, CharText, DocGold};
use super::Result;
use regex::Regex;
use std::{fs, path::Path, sync::OnceLock};

/// Both slices are literal. An unrecognised qualifier leaves the whole
/// attribution for review. No opinion label is implied by a judge's name.
fn split(credit: &str) -> Option<(Option<&str>, &str)> {
    static SIMPLE: OnceLock<Regex> = OnceLock::new();
    let re = SIMPLE.get_or_init(|| {
        Regex::new(
            r"(?x)\A
            (?:(?:per\s+)?
               (?P<judge>
                   (?:Justice|Judge|Lord|Lady|(?:C\.)?J\.)\s+\p{Lu}[\p{L}’'-]*
                 | \p{Lu}[\p{L}’'-]*(?:\s+\p{Lu}[\p{L}’'-]*){0,2},?\s+(?:C\.?J|J\.?A|L\.?J|JSC|J)\.?
               ),?\s+
            )?
            (?P<label>
                (?:dissenting|concurring)(?:\s+in\s+part)?
                (?:\s+and\s+(?:dissenting|concurring)(?:\s+in\s+part)?)?(?:\s+opinion)?
              | (?:separate|plurality|majority)\s+opinion
              | per\s+curiam
            )\z",
        )
        .unwrap()
    });
    let parts = re.captures(credit)?;
    Some((
        parts.name("judge").map(|m| m.as_str()),
        parts.name("label")?.as_str(),
    ))
}

// Sample only the immediately following parenthesis, so this survey can
// measure the simple style without assigning nearby prose to a citation.
pub(super) fn survey(public: &Path) -> Result<()> {
    for (j, path) in jurisdiction_files(&public.join("gold/version2"))? {
        for g in read_jsonl::<DocGold>(&path)? {
            let text = CharText::new(fs::read_to_string(
                public.join("text").join(format!("{}.txt", g.doc)),
            )?);
            g.check_source(&text, &sha256_hex(text.text.as_bytes()))?;
            for (i, m) in g.mentions.iter().enumerate() {
                if m.auth.and_then(|a| g.authorities.get(&a)) != Some(&AuthorityType::Case) {
                    continue;
                }
                let end = text.char_bytes[m.primary_envelope().1];
                let Some(inside) = text.text[end..].trim_start().strip_prefix('(') else {
                    continue;
                };
                let Some((credit, _)) = inside.split_once(')') else {
                    continue;
                };
                if let Some((judge, label)) = split(credit.trim()) {
                    println!(
                        "{}",
                        serde_json::json!({
                            "j": j, "doc": g.doc, "index": i, "judge": judge, "label": label
                        })
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn preserve_the_words_and_abstain_on_qualifications() {
    for (printed, by, label) in [
        (
            "J. Lazaro-Javier, dissenting opinion",
            Some("J. Lazaro-Javier"),
            "dissenting opinion",
        ),
        (
            "per Dickson C.J., dissenting",
            Some("Dickson C.J."),
            "dissenting",
        ),
        (
            "Hatchett, C.J., dissenting in part",
            Some("Hatchett, C.J."),
            "dissenting in part",
        ),
        (
            "Breyer, J., concurring in part and dissenting in part",
            Some("Breyer, J."),
            "concurring in part and dissenting in part",
        ),
        ("plurality opinion", None, "plurality opinion"),
        ("per curiam", None, "per curiam"),
        ("per\ncuriam", None, "per\ncuriam"),
    ] {
        assert_eq!(split(printed), Some((by, label)));
    }
    for credit in [
        "Exhibit J",
        "Justice Puttaswamy",
        "Edelman J",
        "Gummow and Hayne JJ",
        "dissenting, but not on this point",
        "Gageler J dissenting on this point",
        "White, J., dissenting, joined by Brennan, J.",
        "Hancox JA (as he then was) with Nyarangi & Platt Ag JJA (as they then were) concurring",
        // Follows Gosselin ¶83, but the attribution concerns a different pinpoint.
        "LeBel J., in dissent, agreed in part with the majority’s reasons on s. 7, ¶414",
    ] {
        assert_eq!(split(credit), None, "{credit}");
    }
}
