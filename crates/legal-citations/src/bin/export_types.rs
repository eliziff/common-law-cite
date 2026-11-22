//! The TypeScript declarations of the Rust wire types, for the npm package (crates/legal-citations-wasm/build.sh writes them
//! into it): written to the directory given, the package's `js/bindings` by default. Never part of runtime builds.
// The citation engine's data (legal-citations-data): this program runs the citation engine, whose data the program supplies.
use legal_citations_data as _;
use legal_citations::api::*;
use ts_rs::{Config, TS};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::env::args_os().nth(1).map(std::path::PathBuf::from).unwrap_or_else(||
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../legal-citations-wasm/js/bindings"));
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
        SourceFieldsRequest,
        legal_citations::source::SourceSplit,
        legal_citations::source::SourceFields,
        legal_citations::short_forms::InferredShortForm,
        legal_citations::short_forms::ReferenceInfo,
        KeyRequest,
        KeyResponse,
        KeyForTextResponse,
        FormatRequest,
        FormatResponse,
        legal_citations::format::Article,
        legal_citations::format::DocumentCitation,
        legal_citations::format::CaseCitationRequest,
        legal_citations::format::FormattedDocument,
        legal_citations::format::CaseHeading,
        PinpointLayoutsRequest,
        legal_citations::format::PinpointLayout,
        UrlRequest,
        UrlResponse,
        AliasTargetRequest,
        legal_citations::url::AliasTargetInfo,
        AnnotateRequest,
        AnnotateResponse,
        legal_citations::annotate::PreparedAnnotation,
        CleanRequest,
        CleanResponse,
        RegistryRequest,
        HasCitationRequest,
        HasCitationResponse,
        VersionResponse,
        ApiError,
        legal_citations::excerpt::ExcerptClassification,
        legal_citations::url::LegislationLookup
    );
    for entry in std::fs::read_dir(config.out_dir())? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "ts")
            && !path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with(".d.ts")
        {
            std::fs::rename(&path, path.with_extension("d.ts"))?;
        }
    }
    Ok(())
}
