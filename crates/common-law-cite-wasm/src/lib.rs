//! WebAssembly entry point for the npm package `common-law-cite`.
//!
//! One export, [`call`], over the shared JSON API; the hand-written ESM
//! wrapper in `js/` turns it into `extract()`, `key()`, `format()`, ... and
//! defaults offsets to UTF-16 code units so spans index JavaScript strings.
//! Passing JSON strings instead of JS objects keeps the module free of
//! serde-wasm-bindgen and the glue code small.

// The citation engine's data (common-law-cite-data): this program runs the citation engine, whose data the program supplies.
use common_law_cite_data as _;
use wasm_bindgen::prelude::*;

/// Dispatch one API call. Returns the response JSON; throws an `Error` whose
/// message is the `{"code", "message"}` error JSON.
#[wasm_bindgen]
pub fn call(method: &str, request_json: &str) -> Result<String, JsError> {
    common_law_cite::api::call(method, request_json).map_err(|error| JsError::new(&error.to_json()))
}
