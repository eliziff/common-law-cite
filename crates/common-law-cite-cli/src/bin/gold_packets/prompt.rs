use super::types::ManifestRow;

/// The manifest describes the document, not necessarily every authority it cites.
/// Local examples supplement the same field definitions in every annotation pass.
pub(crate) fn instructions(template: &str, row: &ManifestRow) -> String {
    let local = match row.jurisdiction.as_str() {
        "us" => "- In `410 U.S. 113, 153 (1973)`, keep the whole citation in `cite` and mark only `153` as `pin`.\n",
        _ => "",
    };
    template.replace("{local_rules}", local).replace("{doc_id}", &row.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_examples_follow_the_manifest_even_when_the_id_looks_american() {
        let mut row: ManifestRow = serde_json::from_str(
            r#"{"id":"us-collection","corpus_path":"doc.txt"}"#,
        ).unwrap();
        let template = "{local_rules}{doc_id}";
        assert_eq!(instructions(template, &row), row.id);
        for jur in ["hk", "sg", "ca"] {
            row.jurisdiction = jur.into();
            assert_eq!(instructions(template, &row), row.id);
        }
        row.jurisdiction = "us".into();
        let text = instructions(template, &row);
        assert!(text.ends_with(&row.id));
        assert!(text.len() > row.id.len());
        assert!(!text.contains("{local_rules}"));
    }
}
