//! Consolidated integration test binary for `legal-citations` so Cargo links
//! one test executable and warms the embedded grammar/registry tables once.

use legal_citations_data as _;

#[path = "suite/downstream_common/mod.rs"]
mod downstream_common;

#[path = "suite/downstream_clean_annotate.rs"]
mod downstream_clean_annotate;
#[path = "suite/downstream_e2e.rs"]
mod downstream_e2e;
#[path = "suite/downstream_format.rs"]
mod downstream_format;
#[path = "suite/downstream_key.rs"]
mod downstream_key;
#[path = "suite/downstream_parallel.rs"]
mod downstream_parallel;
#[path = "suite/downstream_resolve.rs"]
mod downstream_resolve;
#[path = "suite/downstream_url.rs"]
mod downstream_url;
#[path = "suite/extract.rs"]
mod extract;
#[path = "suite/extract_legislation.rs"]
mod extract_legislation;
#[path = "suite/extract_references.rs"]
mod extract_references;
#[path = "suite/fuzz_safety.rs"]
mod fuzz_safety;
#[path = "suite/registry.rs"]
mod registry;
#[cfg(feature = "registry-source")]
#[path = "suite/registry_sources.rs"]
mod registry_sources;
#[path = "suite/supra_identity.rs"]
mod supra_identity;
