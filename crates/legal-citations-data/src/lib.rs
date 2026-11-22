//! The citation engine's data, which legal-grammar asks for by name (`legal_grammar::data`): the grammar, compressed,
//! and the registry as build.rs compiles it, with the registry files read as they are. Every program and test binary
//! that runs the engine links this crate (`use legal_citations_data as _;`); none of the engine's crates depend on it.

static JURISDICTIONS: std::sync::OnceLock<String> = std::sync::OnceLock::new();

#[no_mangle]
pub fn __legal_citations_data(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "grammar-corpus.json.gz" => include_bytes!(concat!(env!("OUT_DIR"), "/grammar-corpus.json.gz")),
        "aliases.bin" => include_bytes!(concat!(env!("OUT_DIR"), "/aliases.bin")),
        "statute-titles.txt.gz" => include_bytes!(concat!(env!("OUT_DIR"), "/statute-titles.txt.gz")),
        "grammar-literals.json.gz" => include_bytes!(concat!(env!("OUT_DIR"), "/grammar-literals.json.gz")),
        "named.json.gz" => include_bytes!(concat!(env!("OUT_DIR"), "/named.json.gz")),
        "registry-index.json.gz" => include_bytes!(concat!(env!("OUT_DIR"), "/registry-index.json.gz")),
        "registry-source.json.gz" => include_bytes!(concat!(env!("OUT_DIR"), "/registry-source.json.gz")),
        #[cfg(feature = "us")]
        "us-extractors.bin" => include_bytes!(concat!(env!("OUT_DIR"), "/us-extractors.bin")),
        "upstream/pins.json" => include_bytes!("../../legal-citations/registry/upstream/pins.json"),
        "mcgill-inventory.json" => include_bytes!("../../legal-citations/registry/mcgill-inventory.json"),
        "neutral-translations.json" => include_bytes!("../../legal-citations/registry/neutral-translations.json"),
        "canlii-index.json" => include_bytes!("../../legal-citations/registry/canlii-index.json"),
        "canlii-case-ids.tsv.gz" => include_bytes!("../../legal-citations/registry/canlii-case-ids.tsv.gz"),
        "jurisdictions" => return Some(JURISDICTIONS.get_or_init(|| legal_grammar::compiled_jurisdictions!()).as_bytes()),
        _ => return None,
    })
}
