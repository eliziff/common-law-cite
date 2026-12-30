//! The TypeScript declarations of the Rust wire types, for the npm package (crates/common-law-cite-wasm/build.sh writes them
//! into it): written to the directory given, the package's `js/bindings` by default. Never part of runtime builds.
// The citation engine's data (common-law-cite-data): this program runs the citation engine, whose data the program supplies.
use common_law_cite_data as _;
use common_law_cite::api::*;
use ts_rs::{Config, TS};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::env::args_os().nth(1).map(std::path::PathBuf::from).unwrap_or_else(||
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../common-law-cite-wasm/js/bindings"));
    // Written afresh, so a type that is gone leaves no declaration behind.
    let _ = std::fs::remove_dir_all(&out);
    let config = Config::new().with_out_dir(&out).with_large_int("number");
    macro_rules! export { ($($type:ty),+ $(,)?) => { $(<$type>::export_all(&config)?;)+ }; }
    export!(
        ExtractRequest,
        ExtractResponse,
        ResolveRequest,
        ResolveResponse,
        SplitSourcesRequest,
        common_law_cite::source::SourceSplit,
        common_law_cite::source::SourceFields,
        common_law_cite::short_forms::ReferenceInfo,
        KeyRequest,
        KeyResponse,
        KeyForTextResponse,
        FormatRequest,
        FormatResponse,
        UrlRequest,
        UrlResponse,
        common_law_cite::url::AliasTargetInfo,
        AnnotateRequest,
        AnnotateResponse,
        common_law_cite::annotate::PreparedAnnotation,
        CleanRequest,
        CleanResponse,
        RegistryRequest,
        HasCitationRequest,
        HasCitationResponse,
        VersionResponse,
        ApiError,
        common_law_cite::excerpt::ExcerptClassification);
    for entry in std::fs::read_dir(config.out_dir())? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "ts") && !path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with(".d.ts")
        { std::fs::rename(&path, path.with_extension("d.ts"))?; }
    }
    Ok(())
}
