//! The `common_law_cite._native` extension module.
//!
//! Exposes `call(method, request_json)` for the single JSON API surface plus
//! native `Citator` bindings over `common-law-cite-citator` (GIL released).

// The citation engine's data (common-law-cite-data): this program runs the citation engine, whose data the program supplies.
use common_law_cite_data as _;
use common_law_cite::Authority;
use common_law_cite_citator::{
    ingest::stream_inputs, AliasDiscoverer, AliasLedger, AliasOptions, BuildOptions, Citator,
    CitatorBuilder, DocInput, ExtentMode, ExtentOptions, ExtentsHarvester, NoteUpQuery,
};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use std::path::PathBuf;

/// `call(method, request_json) -> (ok, response_json)`.
#[pyfunction]
fn call(py: Python<'_>, method: &str, request_json: &str) -> (bool, String) {
    let (method, request_json) = (method.to_owned(), request_json.to_owned());
    py.detach(
        move || match common_law_cite::api::call(&method, &request_json) {
            Ok(response) => (true, response),
            Err(error) => (false, error.to_json()),
        },
    )
}

fn parse_auth_opt(authority: Option<String>) -> PyResult<Option<Authority>> {
    authority.map(|s| {
        serde_json::from_value(serde_json::Value::String(s.to_ascii_lowercase()))
            .map_err(|_| PyValueError::new_err(format!("unknown authority {s:?}")))
    }).transpose()
}

/// Native zero-dependency `.cites` citator index handle.
#[pyclass(name = "Citator")]
struct PyCitator {
    inner: Citator,
}

#[pymethods]
impl PyCitator {
    #[staticmethod]
    fn open(py: Python<'_>, path: &str) -> PyResult<Self> {
        let p = PathBuf::from(path);
        let inner = py.detach(move || Citator::open(&p))
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        Ok(Self { inner })
    }

    #[staticmethod]
    #[pyo3(signature = (docs_json, output_path, threads=0, resolve=true, cases_only=false))]
    fn build_json(py: Python<'_>, docs_json: &str, output_path: &str, threads: usize, resolve: bool, cases_only: bool) -> PyResult<String> {
        let docs: Vec<DocInput> = serde_json::from_str(docs_json)
            .map_err(|e| PyValueError::new_err(format!("invalid docs JSON: {e}")))?;
        let out = PathBuf::from(output_path);
        let opts = BuildOptions {
            threads,
            resolve,
            authorities: cases_only.then(|| vec![Authority::Case]),
            ..BuildOptions::default()
        };
        let stats = py.detach(move || CitatorBuilder::build_to_path(&out, &opts, docs, |_, _, _| {}))
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        serde_json::to_string(&stats).map_err(|e| PyValueError::new_err(e.to_string()))
    }

    #[staticmethod]
    #[pyo3(signature = (paths, output_path, jsonl=false, threads=0, resolve=true, cases_only=false))]
    fn build_from_paths(py: Python<'_>, paths: Vec<String>, output_path: &str, jsonl: bool, threads: usize, resolve: bool, cases_only: bool) -> PyResult<String> {
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        let out = PathBuf::from(output_path);
        let opts = BuildOptions {
            threads,
            resolve,
            authorities: cases_only.then(|| vec![Authority::Case]),
            ..BuildOptions::default()
        };
        let stats = py.detach(move || {
            let docs = stream_inputs(paths, jsonl)?;
            CitatorBuilder::build_to_path(&out, &opts, docs, |_, _, _| {})
        }).map_err(|e| PyValueError::new_err(e.to_string()))?;
        serde_json::to_string(&stats).map_err(|e| PyValueError::new_err(e.to_string()))
    }

    fn noteup_json(&self, py: Python<'_>, citation: &str, query_json: &str) -> PyResult<String> {
        let query: NoteUpQuery = serde_json::from_str(query_json)
            .map_err(|e| PyValueError::new_err(format!("invalid query JSON: {e}")))?;
        let citation = citation.to_owned();
        let res = py.detach(|| self.inner.noteup(&citation, &query));
        serde_json::to_string(&res).map_err(|e| PyValueError::new_err(e.to_string()))
    }

    #[pyo3(signature = (citation, include_parallels=true))]
    fn metrics_json(&self, py: Python<'_>, citation: &str, include_parallels: bool) -> PyResult<String> {
        let citation = citation.to_owned();
        let res = py.detach(|| self.inner.metrics(&citation, include_parallels));
        serde_json::to_string(&res).map_err(|e| PyValueError::new_err(e.to_string()))
    }

    fn parallels(&self, py: Python<'_>, citation: &str) -> Vec<String> {
        let citation = citation.to_owned();
        py.detach(|| self.inner.parallels(&citation))
    }

    #[pyo3(signature = (citation, authority=None, limit=20))]
    fn co_cited_json(&self, py: Python<'_>, citation: &str, authority: Option<String>, limit: usize) -> PyResult<String> {
        let auth = parse_auth_opt(authority)?;
        let citation = citation.to_owned();
        let res = py.detach(|| self.inner.co_cited(&citation, auth, limit));
        serde_json::to_string(&res).map_err(|e| PyValueError::new_err(e.to_string()))
    }

    #[pyo3(signature = (authority=None, limit=25))]
    fn top_authorities_json(&self, py: Python<'_>, authority: Option<String>, limit: usize) -> PyResult<String> {
        let auth = parse_auth_opt(authority)?;
        let res = py.detach(|| self.inner.top_authorities(auth, limit));
        serde_json::to_string(&res).map_err(|e| PyValueError::new_err(e.to_string()))
    }

    fn doc_citations_json(&self, py: Python<'_>, doc_id: &str) -> PyResult<String> {
        let doc_id = doc_id.to_owned();
        let res = py.detach(|| self.inner.doc_citations(&doc_id));
        serde_json::to_string(&res).map_err(|e| PyValueError::new_err(e.to_string()))
    }

    fn stats_json(&self, py: Python<'_>) -> PyResult<String> {
        let res = py.detach(|| self.inner.stats());
        serde_json::to_string(&res).map_err(|e| PyValueError::new_err(e.to_string()))
    }
}

fn parse_extent_mode(mode: &str) -> PyResult<ExtentMode> {
    match mode.to_ascii_lowercase().as_str() {
        "commonwealth" | "ca" => Ok(ExtentMode::Commonwealth),
        "us" => Ok(ExtentMode::Us),
        other => Err(PyValueError::new_err(format!("unknown extent mode {other:?} (use 'commonwealth' or 'us')"))),
    }
}

#[pyfunction]
#[allow(clippy::too_many_arguments)]
#[pyo3(signature = (docs_json, min_docs=2, require_non_ocr=true, require_journal_agreement=false, kept_apart=None, extents_path=None, threads=0))]
fn discover_aliases_json(
    py: Python<'_>,
    docs_json: &str,
    min_docs: u32,
    require_non_ocr: bool,
    require_journal_agreement: bool,
    kept_apart: Option<Vec<(String, String)>>,
    extents_path: Option<String>,
    threads: usize,
) -> PyResult<String> {
    let docs: Vec<DocInput> = serde_json::from_str(docs_json)
        .map_err(|e| PyValueError::new_err(format!("invalid docs JSON: {e}")))?;
    let mut ledger = AliasLedger::builtin();
    if let Some(extra) = kept_apart {
        ledger.kept_apart.extend(extra);
    }
    let opts = AliasOptions {
        threads,
        min_docs,
        require_non_ocr,
        require_journal_agreement,
        ledger,
        extents_path: extents_path.map(PathBuf::from),
        ..AliasOptions::default()
    };
    let report = py.detach(move || AliasDiscoverer::discover(&opts, docs, |_, _| {}))
        .map_err(|e| PyValueError::new_err(e.to_string()))?;
    serde_json::to_string(&report).map_err(|e| PyValueError::new_err(e.to_string()))
}

#[pyfunction]
#[allow(clippy::too_many_arguments)]
#[pyo3(signature = (paths, jsonl=false, min_docs=2, require_non_ocr=true, require_journal_agreement=false, ledger_path=None, extents_path=None, threads=0))]
fn discover_aliases_from_paths(
    py: Python<'_>,
    paths: Vec<String>,
    jsonl: bool,
    min_docs: u32,
    require_non_ocr: bool,
    require_journal_agreement: bool,
    ledger_path: Option<String>,
    extents_path: Option<String>,
    threads: usize,
) -> PyResult<String> {
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let mut ledger = AliasLedger::builtin();
    if let Some(p) = ledger_path {
        ledger.extend(
            AliasLedger::load_tsv(&PathBuf::from(p))
                .map_err(|e| PyValueError::new_err(e.to_string()))?,
        );
    }
    let opts = AliasOptions {
        threads,
        min_docs,
        require_non_ocr,
        require_journal_agreement,
        ledger,
        extents_path: extents_path.map(PathBuf::from),
        ..AliasOptions::default()
    };
    let report = py.detach(move || {
        let docs = stream_inputs(paths, jsonl)?;
        AliasDiscoverer::discover(&opts, docs, |_, _| {})
    }).map_err(|e| PyValueError::new_err(e.to_string()))?;
    serde_json::to_string(&report).map_err(|e| PyValueError::new_err(e.to_string()))
}

#[pyfunction]
#[pyo3(signature = (docs_json, mode="commonwealth", min_citers=2, threads=0))]
fn harvest_extents_json(
    py: Python<'_>,
    docs_json: &str,
    mode: &str,
    min_citers: u32,
    threads: usize,
) -> PyResult<String> {
    let docs: Vec<DocInput> = serde_json::from_str(docs_json)
        .map_err(|e| PyValueError::new_err(format!("invalid docs JSON: {e}")))?;
    let opts = ExtentOptions { threads, mode: parse_extent_mode(mode)?, min_citers, ..ExtentOptions::default() };
    let report = py.detach(move || ExtentsHarvester::harvest(&opts, docs, |_, _| {}))
        .map_err(|e| PyValueError::new_err(e.to_string()))?;
    serde_json::to_string(&report).map_err(|e| PyValueError::new_err(e.to_string()))
}

#[pyfunction]
#[pyo3(signature = (paths, jsonl=false, mode="commonwealth", min_citers=2, threads=0))]
fn harvest_extents_from_paths(
    py: Python<'_>,
    paths: Vec<String>,
    jsonl: bool,
    mode: &str,
    min_citers: u32,
    threads: usize,
) -> PyResult<String> {
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let opts = ExtentOptions { threads, mode: parse_extent_mode(mode)?, min_citers, ..ExtentOptions::default() };
    let report = py.detach(move || {
        let docs = stream_inputs(paths, jsonl)?;
        ExtentsHarvester::harvest(&opts, docs, |_, _| {})
    }).map_err(|e| PyValueError::new_err(e.to_string()))?;
    serde_json::to_string(&report).map_err(|e| PyValueError::new_err(e.to_string()))
}

#[pymodule]
#[pyo3(name = "_native")]
fn native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_function(wrap_pyfunction!(call, module)?)?;
    module.add_function(wrap_pyfunction!(discover_aliases_json, module)?)?;
    module.add_function(wrap_pyfunction!(discover_aliases_from_paths, module)?)?;
    module.add_function(wrap_pyfunction!(harvest_extents_json, module)?)?;
    module.add_function(wrap_pyfunction!(harvest_extents_from_paths, module)?)?;
    module.add_class::<PyCitator>()?;
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    Ok(())
}
