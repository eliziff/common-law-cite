//! legislation.gov.uk: the United Kingdom's legislation publisher (its case law is the registry's [`super::caselaw`]).

use super::*;
use crate::model::Authority;
use crate::registry::fold;

/// legislation.gov.uk for a UK public general Act: `/ukpga/1998/42` by
/// calendar year (1963 on) or `/ukpga/Vict/30-31/3` by regnal year.
pub fn legislation_gov_uk(citation: &Citation) -> Option<String> {
    if citation.form != Form::Full || !matches!(citation.authority, Authority::Statute | Authority::Constitution) {
        return None;
    }
    let jurisdiction = citation.jurisdiction.as_deref()?;
    if jurisdiction != "uk" {
        return None;
    }
    let fields = &citation.fields;
    let chapter = chapter_value(fields.chapter.as_deref()?)?;
    if !chapter.chars().all(|character| character.is_ascii_digit()) {
        return None;
    }
    if let Some(regnal) = fields.regnal.as_deref() {
        static REGNAL: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(\d+)(?:\s*(?:&|and)\s*(\d+))?\s+(Vict|Edw\.?\s*(?:VII|VIII|7|8)|Geo\.?\s*(?:V|VI|5|6)|Eliz\.?\s*(?:II|2))\.?$").unwrap()
        });
        let captures = REGNAL.captures(regnal.trim())?;
        let monarch = fold(&captures[3]);
        let monarch = match monarch.as_str() {
            "vict" => "Vict",
            "edwvii" | "edw7" => "Edw7",
            "edwviii" | "edw8" => "Edw8",
            "geov" | "geo5" => "Geo5",
            "geovi" | "geo6" => "Geo6",
            "elizii" | "eliz2" => "Eliz2",
            _ => return None,
        };
        let years = match captures.get(2) {
            Some(second) => format!("{}-{}", &captures[1], second.as_str()),
            None => captures[1].to_owned(),
        };
        return Some(format!("https://www.legislation.gov.uk/ukpga/{monarch}/{years}/{chapter}"));
    }
    let year = four_digit_year(fields.year.as_deref()?)?;
    if year.parse::<u32>().ok()? < 1963 {
        return None;
    }
    Some(format!("https://www.legislation.gov.uk/ukpga/{year}/{chapter}"))
}
